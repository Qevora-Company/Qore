//! Symmetric signed 8-bit K/V storage with one scale per head/position row.
//! No training-weight format or model compatibility is implied.

use crate::{attention::Shape, kernels::Kernel, Result};

struct Rows {
    values: Vec<i8>,
    scales: Vec<f32>,
}

impl Rows {
    fn new(values: &[f32], width: usize) -> Self {
        let mut out = Self { values: Vec::with_capacity(values.len()), scales: Vec::with_capacity(values.len() / width) };
        for row in values.chunks_exact(width) {
            let max = row.iter().map(|x| x.abs()).fold(0.0, f32::max);
            // A zero or subnormal scale cannot be used to divide a row.
            let candidate = max / 127.0;
            let scale = if max == 0.0 {
                1.0
            } else if candidate == 0.0 {
                max
            } else {
                candidate
            };
            out.scales.push(scale);
            out.values.extend(row.iter().map(|&x| (x / scale).round().clamp(-127.0, 127.0) as i8));
        }
        out
    }

    fn row(&self, index: usize, width: usize) -> (&[i8], f32) {
        (&self.values[index * width..(index + 1) * width], self.scales[index])
    }

    fn bytes(&self) -> usize {
        self.values.len() + self.scales.len() * std::mem::size_of::<f32>()
    }
}

pub struct Cache {
    shape: Shape,
    keys: Rows,
    values: Rows,
}

impl Cache {
    pub(crate) fn new(shape: Shape, keys: &[f32], values: &[f32]) -> Self {
        Self { shape, keys: Rows::new(keys, shape.head_dim), values: Rows::new(values, shape.head_dim) }
    }

    /// Upload a prequantized cache without reconstructing its full FP32 rows.
    ///
    /// # Safety
    /// The shared library must be trusted native code implementing Titan ABI 1.
    #[cfg(target_os = "linux")]
    pub unsafe fn cuda(&self, library: &std::path::Path, device: i32) -> Result<crate::cuda::CudaCache> {
        unsafe {
            crate::cuda::CudaCache::upload(
                library,
                self.shape,
                crate::cuda::Storage::Q8 {
                    keys: &self.keys.values,
                    values: &self.values.values,
                    key_scales: &self.keys.scales,
                    value_scales: &self.values.scales,
                },
                device,
            )
        }
    }

    pub fn kv_bytes(&self) -> usize {
        self.keys.bytes() + self.values.bytes()
    }

    fn head(&self, head: usize, query: &[f32], output: &mut [f32]) -> Result<()> {
        let s = self.shape;
        let offset = (head / (s.query_heads / s.kv_heads)) * s.context;
        let mut scores = Vec::with_capacity(s.context);
        let inv_sqrt = (s.head_dim as f32).sqrt().recip();
        let kernel = Kernel::detect();
        for pos in 0..s.context {
            let (key, scale) = self.keys.row(offset + pos, s.head_dim);
            let dot = kernel.dot_q8(query, key, scale);
            let score = dot * inv_sqrt;
            if !score.is_finite() {
                return Err("nonfinite quantized attention score".into());
            }
            scores.push(score);
        }
        let max = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let mut denom = 0.0;
        for score in &mut scores {
            *score = (*score - max).exp();
            denom += *score;
        }
        for (pos, score) in scores.into_iter().enumerate() {
            let (value, scale) = self.values.row(offset + pos, s.head_dim);
            let weight = score / denom;
            kernel.add_q8(output, value, scale, weight);
        }
        if output.iter().any(|x| !x.is_finite()) {
            return Err("nonfinite quantized attention output".into());
        }
        Ok(())
    }

    /// The stored int8 rows are read directly; the full f32 cache is never
    /// reconstructed. Head partitions write disjoint output ranges.
    pub fn decode(&self, query: &[f32], workers: usize) -> Result<Vec<f32>> {
        let s = self.shape;
        if query.len() != s.query_heads * s.head_dim || query.iter().any(|x| !x.is_finite()) {
            return Err("invalid or nonfinite query".into());
        }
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
                let mut jobs = Vec::new();
                for (i, (qs, ys)) in query.chunks(chunk).zip(out.chunks_mut(chunk)).enumerate() {
                    jobs.push(scope.spawn(move || -> Result<()> {
                        for (j, (q, y)) in qs.chunks_exact(s.head_dim).zip(ys.chunks_exact_mut(s.head_dim)).enumerate() {
                            self.head(i * chunk_heads + j, q, y)?;
                        }
                        Ok(())
                    }));
                }
                for job in jobs {
                    job.join().map_err(|_| "quantized attention worker failed".to_string())??;
                }
                Ok(())
            })?;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attention;

    #[test]
    fn q8_matches_oracle_with_bounded_error_and_reduces_storage() {
        let shape = Shape { query_heads: 8, kv_heads: 2, context: 127, head_dim: 128 };
        let (fp, query) = attention::synthetic(shape, 2027).unwrap();
        let q8 = fp.quantize();
        assert_eq!(q8.kv_bytes(), 2 * shape.kv_heads * shape.context * (shape.head_dim + 4));
        assert!(q8.kv_bytes() * 3 < fp.kv_bytes());
        let result = q8.decode(&query, 1).unwrap();
        assert_eq!(result, q8.decode(&query, 3).unwrap());
        let oracle = fp.reference(&query).unwrap();
        assert!(result.iter().zip(oracle).all(|(a, b)| (a - b).abs() < 0.01));
        assert!(q8.decode(&query, 0).is_err());
        assert!(q8.decode(&[f32::NAN], 1).is_err());
    }

    #[test]
    fn zero_and_subnormal_rows_do_not_produce_nan() {
        let shape = Shape { query_heads: 2, kv_heads: 1, context: 2, head_dim: 2 };
        let fp = attention::Cache::new(shape, vec![0.; 4], vec![0., 0., f32::from_bits(1), -f32::from_bits(1)]).unwrap();
        let q8 = fp.quantize();
        assert!(q8.decode(&[1.; 4], 2).unwrap().iter().all(|x| x.is_finite()));
    }
}
