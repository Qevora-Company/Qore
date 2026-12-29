//! CPU grouped-query decode attention over an existing projected K/V cache.
//! Layout is [kv head][position][head dimension]. One query per query head.
//! This is a real decoder-layer kernel, not an end-to-end language model.

use crate::{kernels::Kernel, Result};

#[derive(Debug, Clone, Copy)]
pub struct Shape {
    pub query_heads: usize,
    pub kv_heads: usize,
    pub context: usize,
    pub head_dim: usize,
}

impl Shape {
    fn count(self) -> Result<usize> {
        if !(1..=128).contains(&self.query_heads)
            || !(1..=self.query_heads).contains(&self.kv_heads)
            || !self.query_heads.is_multiple_of(self.kv_heads)
            || !(1..=16384).contains(&self.context)
            || !(1..=256).contains(&self.head_dim)
        {
            return Err("invalid attention shape".into());
        }
        let n = self.kv_heads * self.context * self.head_dim;
        if n > 32 * 1024 * 1024 {
            return Err("combined K/V cache exceeds 256 MiB".into());
        }
        Ok(n)
    }
}

pub struct Cache {
    shape: Shape,
    keys: Vec<f32>,
    values: Vec<f32>,
}

impl Cache {
    pub fn new(shape: Shape, keys: Vec<f32>, values: Vec<f32>) -> Result<Self> {
        let n = shape.count()?;
        if keys.len() != n || values.len() != n || keys.iter().chain(&values).any(|x| !x.is_finite()) {
            return Err("invalid or nonfinite K/V cache".into());
        }
        Ok(Self { shape, keys, values })
    }

    pub fn quantize(&self) -> crate::quantized::Cache {
        crate::quantized::Cache::new(self.shape, &self.keys, &self.values)
    }

    /// Upload this validated cache to an explicitly selected Titan CUDA backend.
    ///
    /// # Safety
    /// The shared library must be trusted native code implementing Titan ABI 1.
    #[cfg(target_os = "linux")]
    pub unsafe fn cuda(&self, library: &std::path::Path, device: i32, q8: bool) -> Result<crate::cuda::CudaCache> {
        if q8 {
            unsafe { self.quantize().cuda(library, device) }
        } else {
            unsafe { crate::cuda::CudaCache::upload(library, self.shape, crate::cuda::Storage::F32(&self.keys, &self.values), device) }
        }
    }

    pub fn shape(&self) -> Shape {
        self.shape
    }

    pub fn kv_bytes(&self) -> usize {
        (self.keys.len() + self.values.len()) * std::mem::size_of::<f32>()
    }

    fn validate_query(&self, query: &[f32]) -> Result<()> {
        if query.len() != self.shape.query_heads * self.shape.head_dim || query.iter().any(|x| !x.is_finite()) {
            return Err("invalid or nonfinite query".into());
        }
        Ok(())
    }

    fn kv(&self, query_head: usize) -> (&[f32], &[f32]) {
        let group = self.shape.query_heads / self.shape.kv_heads;
        let stride = self.shape.context * self.shape.head_dim;
        let start = (query_head / group) * stride;
        (&self.keys[start..start + stride], &self.values[start..start + stride])
    }

    fn head(&self, head: usize, query: &[f32], output: &mut [f32]) -> Result<()> {
        let d = self.shape.head_dim;
        let scale = (d as f32).sqrt().recip();
        let kernel = Kernel::detect();
        let (keys, values) = self.kv(head);
        let mut scores: Vec<f32> = keys.chunks_exact(d).map(|k| kernel.dot(query, k) * scale).collect();
        if scores.iter().any(|x| !x.is_finite()) {
            return Err("nonfinite attention score".into());
        }
        let max = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let mut denom = 0.0_f32;
        for s in &mut scores {
            *s = (*s - max).exp();
            denom += *s;
        }
        for (v, score) in values.chunks_exact(d).zip(scores) {
            let weight = score / denom;
            kernel.add(output, v, weight);
        }
        if output.iter().any(|x| !x.is_finite()) {
            return Err("nonfinite attention output".into());
        }
        Ok(())
    }

    /// Static head partitioning; each worker writes a disjoint output slice.
    /// Workers=1 avoids thread creation. Cache is immutable between calls.
    pub fn decode(&self, query: &[f32], workers: usize) -> Result<Vec<f32>> {
        self.validate_query(query)?;
        let s = self.shape;
        if !(1..=s.query_heads).contains(&workers) {
            return Err("worker count outside query-head bounds".into());
        }
        let mut out = vec![0.0; query.len()];
        if workers == 1 {
            for (head, (q, y)) in query.chunks_exact(s.head_dim).zip(out.chunks_exact_mut(s.head_dim)).enumerate() {
                self.head(head, q, y)?;
            }
        } else {
            let chunk_heads = s.query_heads.div_ceil(workers);
            let chunk = chunk_heads * s.head_dim;
            std::thread::scope(|scope| -> Result<()> {
                let mut handles = Vec::new();
                for (i, (qs, ys)) in query.chunks(chunk).zip(out.chunks_mut(chunk)).enumerate() {
                    handles.push(scope.spawn(move || -> Result<()> {
                        for (j, (q, y)) in qs.chunks_exact(s.head_dim).zip(ys.chunks_exact_mut(s.head_dim)).enumerate() {
                            self.head(i * chunk_heads + j, q, y)?;
                        }
                        Ok(())
                    }));
                }
                for h in handles {
                    h.join().map_err(|_| "attention worker failed".to_string())??;
                }
                Ok(())
            })?;
        }
        Ok(out)
    }

    /// Independent f64 oracle for correctness tests and benchmark validation.
    pub fn reference(&self, query: &[f32]) -> Result<Vec<f32>> {
        self.validate_query(query)?;
        let d = self.shape.head_dim;
        let mut output = Vec::with_capacity(query.len());
        for (head, q) in query.chunks_exact(d).enumerate() {
            let (keys, values) = self.kv(head);
            let scores: Vec<f64> = keys
                .chunks_exact(d)
                .map(|k| q.iter().zip(k).map(|(&a, &b)| f64::from(a) * f64::from(b)).sum::<f64>() / (d as f64).sqrt())
                .collect();
            let max = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let weights: Vec<_> = scores.iter().map(|s| (s - max).exp()).collect();
            let denom: f64 = weights.iter().sum();
            for j in 0..d {
                output.push((values.chunks_exact(d).zip(&weights).map(|(v, w)| f64::from(v[j]) * w).sum::<f64>() / denom) as f32);
            }
        }
        if output.iter().any(|x| !x.is_finite()) {
            return Err("nonfinite reference output".into());
        }
        Ok(output)
    }
}

pub fn synthetic(shape: Shape, seed: u64) -> Result<(Cache, Vec<f32>)> {
    let n = shape.count()?;
    let mut rng = seed.max(1);
    let mut sample = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng >> 40) as f32 / 8_388_608.0 - 1.0
    };
    let keys = (0..n).map(|_| sample()).collect();
    let values = (0..n).map(|_| sample()).collect();
    let query = (0..shape.query_heads * shape.head_dim).map(|_| sample()).collect();
    Ok((Cache::new(shape, keys, values)?, query))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_heads_and_parallel_match_oracle() {
        let (cache, query) = synthetic(Shape { query_heads: 6, kv_heads: 2, context: 37, head_dim: 16 }, 91).unwrap();
        let reference = cache.reference(&query).unwrap();
        let serial = cache.decode(&query, 1).unwrap();
        assert!(serial.iter().zip(&reference).all(|(a, b)| (a - b).abs() < 1e-5));
        assert_eq!(serial, cache.decode(&query, 4).unwrap());
        assert!(cache.decode(&query, 0).is_err());
        assert!(cache.decode(&query[..3], 1).is_err());
        assert!(synthetic(Shape { query_heads: 6, kv_heads: 4, context: 37, head_dim: 16 }, 91).is_err());
    }

    #[test]
    fn groups_reuse_correct_value_heads() {
        let shape = Shape { query_heads: 4, kv_heads: 2, context: 2, head_dim: 1 };
        let cache = Cache::new(shape, vec![0.; 4], vec![1., 3., 10., 14.]).unwrap();
        assert_eq!(cache.decode(&[0.; 4], 2).unwrap(), vec![2., 2., 12., 12.]);
    }
}
