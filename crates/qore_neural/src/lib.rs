//! Genesis/HyperEngine CPU reference: one trainable causal attention block,
//! learned positions, residual tanh FFN and a next-token vocabulary head.
//! This is an independent small research model, not a Veyra checkpoint loader.
//! Optional Titan CUDA inference uses the same schema-1 checkpoint weights.

pub mod attention;
#[cfg(target_os = "linux")]
pub mod cuda;
mod kernels;
pub mod quantized;
pub mod qwen;
pub mod qwen_session;
mod safetensors;

/// CPU kernel selected at runtime for both f32 and Q8 attention.
pub fn attention_kernel() -> &'static str {
    kernels::Kernel::detect().name()
}

use serde::{Deserialize, Serialize};
use std::ops::Range;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Config {
    pub vocab: usize,
    pub width: usize,
    pub context: usize,
}

struct Layout {
    emb: Range<usize>,
    pos: Range<usize>,
    q: Range<usize>,
    k: Range<usize>,
    v: Range<usize>,
    o: Range<usize>,
    ff1: Range<usize>,
    ff2: Range<usize>,
    head: Range<usize>,
    len: usize,
}

impl Config {
    fn layout(self) -> Result<Layout> {
        if !(2..=512).contains(&self.vocab) || !(2..=128).contains(&self.width) || !(2..=256).contains(&self.context) {
            return Err("vocab must be 2..=512, width 2..=128, context 2..=256".into());
        }
        let d = self.width;
        let mut cursor = 0;
        let mut take = |n| {
            let start = cursor;
            cursor += n;
            start..cursor
        };
        Ok(Layout {
            emb: take(self.vocab * d),
            pos: take(self.context * d),
            q: take(d * d),
            k: take(d * d),
            v: take(d * d),
            o: take(d * d),
            ff1: take(d * d),
            ff2: take(d * d),
            head: take(d * self.vocab),
            len: cursor,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    schema: u32,
    config: Config,
    weights: Vec<f32>,
}

pub struct Model {
    config: Config,
    layout: Layout,
    weights: Vec<f32>,
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// Row-vector times a row-major matrix. Iterate contiguous matrix rows.
fn linear(x: &[f32], matrix: &[f32], n: usize) -> Vec<f32> {
    let mut y = vec![0.0; n];
    for (&value, row) in x.iter().zip(matrix.chunks_exact(n)) {
        for (out, weight) in y.iter_mut().zip(row) {
            *out += value * weight;
        }
    }
    y
}

fn back_linear(x: &[f32], matrix: &[f32], dy: &[f32], dw: &mut [f32], dx: &mut [f32]) {
    let n = dy.len();
    for (i, (row, grad_row)) in matrix.chunks_exact(n).zip(dw.chunks_exact_mut(n)).enumerate() {
        dx[i] += dot(row, dy);
        for (g, &d) in grad_row.iter_mut().zip(dy) {
            *g += x[i] * d;
        }
    }
}

fn softmax(values: &[f32]) -> Result<Vec<f32>> {
    if values.is_empty() || values.iter().any(|x| !x.is_finite()) {
        return Err("invalid softmax input".into());
    }
    let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut p: Vec<_> = values.iter().map(|x| (x - max).exp()).collect();
    let sum: f32 = p.iter().sum();
    for x in &mut p {
        *x /= sum;
    }
    Ok(p)
}

fn add(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(a, b)| a + b).collect()
}

type Projection = (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>);

struct Trace {
    x: Vec<Vec<f32>>,
    q: Vec<f32>,
    k: Vec<Vec<f32>>,
    v: Vec<Vec<f32>>,
    attention: Vec<f32>,
    z: Vec<f32>,
    residual: Vec<f32>,
    ff: Vec<f32>,
    hidden: Vec<f32>,
    logits: Vec<f32>,
}

impl Model {
    pub fn new(config: Config, seed: u64) -> Result<Self> {
        let layout = config.layout()?;
        let mut rng = seed.max(1);
        let scale = (1.0 / config.width as f32).sqrt();
        let weights = (0..layout.len)
            .map(|_| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                (((rng >> 40) as f32 / 16_777_216.0) * 2.0 - 1.0) * scale
            })
            .collect();
        Ok(Self { config, layout, weights })
    }

    pub fn config(&self) -> Config {
        self.config
    }

    pub fn parameters(&self) -> usize {
        self.weights.len()
    }

    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string(&Checkpoint { schema: 1, config: self.config, weights: self.weights.clone() }).map_err(|e| e.to_string())
    }

    pub fn from_json(text: &str) -> Result<Self> {
        let checkpoint: Checkpoint = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let layout = checkpoint.config.layout()?;
        if checkpoint.schema != 1 || checkpoint.weights.len() != layout.len || checkpoint.weights.iter().any(|x| !x.is_finite()) {
            return Err("invalid checkpoint schema, shape or nonfinite weights".into());
        }
        Ok(Self { config: checkpoint.config, layout, weights: checkpoint.weights })
    }

    fn embedding(&self, id: usize, position: usize) -> Vec<f32> {
        let d = self.config.width;
        let emb = self.layout.emb.start + id * d;
        let pos = self.layout.pos.start + position * d;
        add(&self.weights[emb..emb + d], &self.weights[pos..pos + d])
    }

    fn attend(&self, q: &[f32], keys: &[Vec<f32>], values: &[Vec<f32>]) -> Result<(Vec<f32>, Vec<f32>)> {
        let d = self.config.width;
        let scale = 1.0 / (d as f32).sqrt();
        let scores: Vec<_> = keys.iter().map(|k| dot(q, k) * scale).collect();
        let attention = softmax(&scores)?;
        let mut z = vec![0.0; d];
        for (&a, v) in attention.iter().zip(values) {
            for (out, &value) in z.iter_mut().zip(v) {
                *out += a * value;
            }
        }
        Ok((attention, z))
    }

    fn project(&self, x: &[f32], z: &[f32]) -> Projection {
        let d = self.config.width;
        let l = &self.layout;
        let residual = add(x, &linear(z, &self.weights[l.o.clone()], d));
        let ff: Vec<_> = linear(&residual, &self.weights[l.ff1.clone()], d).into_iter().map(f32::tanh).collect();
        let hidden = add(&residual, &linear(&ff, &self.weights[l.ff2.clone()], d));
        let logits = linear(&hidden, &self.weights[l.head.clone()], self.config.vocab);
        (residual, ff, hidden, logits)
    }

    fn trace(&self, tokens: &[usize]) -> Result<Trace> {
        self.validate_tokens(tokens)?;
        let d = self.config.width;
        let l = &self.layout;
        let x: Vec<_> = tokens.iter().enumerate().map(|(i, &t)| self.embedding(t, i)).collect();
        let q = linear(x.last().unwrap(), &self.weights[l.q.clone()], d);
        let k: Vec<_> = x.iter().map(|x| linear(x, &self.weights[l.k.clone()], d)).collect();
        let v: Vec<_> = x.iter().map(|x| linear(x, &self.weights[l.v.clone()], d)).collect();
        let (attention, z) = self.attend(&q, &k, &v)?;
        let (residual, ff, hidden, logits) = self.project(x.last().unwrap(), &z);
        Ok(Trace { x, q, k, v, attention, z, residual, ff, hidden, logits })
    }

    fn validate_tokens(&self, tokens: &[usize]) -> Result<()> {
        if tokens.is_empty() || tokens.len() > self.config.context || tokens.iter().any(|&t| t >= self.config.vocab) {
            return Err("token IDs or context length outside model bounds".into());
        }
        Ok(())
    }

    pub fn predict(&self, tokens: &[usize]) -> Result<Vec<f32>> {
        let logits = self.trace(tokens)?.logits;
        if logits.iter().any(|x| !x.is_finite()) {
            return Err("nonfinite logits".into());
        }
        Ok(logits)
    }

    fn loss_and_gradient(&self, tokens: &[usize], target: usize) -> Result<(f32, Vec<f32>)> {
        if target >= self.config.vocab {
            return Err("target outside vocabulary".into());
        }
        let t = self.trace(tokens)?;
        let d = self.config.width;
        let l = &self.layout;
        let w = &self.weights;
        let last = tokens.len() - 1;
        let mut p = softmax(&t.logits)?;
        // Stable log-sum-exp cross entropy (rather than log of rounded probability).
        let max = t.logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let loss = (t.logits.iter().map(|x| (x - max).exp()).sum::<f32>()).ln() + max - t.logits[target];
        p[target] -= 1.0;
        let mut g = vec![0.0; l.len];

        let mut dh = vec![0.0; d];
        back_linear(&t.hidden, &w[l.head.clone()], &p, &mut g[l.head.clone()], &mut dh);
        let mut dr = dh.clone();
        let mut df = vec![0.0; d];
        back_linear(&t.ff, &w[l.ff2.clone()], &dh, &mut g[l.ff2.clone()], &mut df);
        for (grad, &value) in df.iter_mut().zip(&t.ff) {
            *grad *= 1.0 - value * value;
        }
        back_linear(&t.residual, &w[l.ff1.clone()], &df, &mut g[l.ff1.clone()], &mut dr);
        let mut dx = vec![vec![0.0; d]; tokens.len()];
        dx[last].copy_from_slice(&dr);
        let mut dz = vec![0.0; d];
        back_linear(&t.z, &w[l.o.clone()], &dr, &mut g[l.o.clone()], &mut dz);

        let da: Vec<_> = t.v.iter().map(|v| dot(&dz, v)).collect();
        let mean = dot(&da, &t.attention);
        let scale = 1.0 / (d as f32).sqrt();
        let mut dq = vec![0.0; d];
        for (i, dx_i) in dx.iter_mut().enumerate() {
            let a = t.attention[i];
            let ds = a * (da[i] - mean) * scale;
            let dk: Vec<_> = t.q.iter().map(|x| x * ds).collect();
            let dv: Vec<_> = dz.iter().map(|x| x * a).collect();
            for (out, &key) in dq.iter_mut().zip(&t.k[i]) {
                *out += ds * key;
            }
            back_linear(&t.x[i], &w[l.k.clone()], &dk, &mut g[l.k.clone()], dx_i);
            back_linear(&t.x[i], &w[l.v.clone()], &dv, &mut g[l.v.clone()], dx_i);
        }
        back_linear(&t.x[last], &w[l.q.clone()], &dq, &mut g[l.q.clone()], &mut dx[last]);
        for (i, (&token, grad)) in tokens.iter().zip(&dx).enumerate() {
            let emb = l.emb.start + token * d;
            let pos = l.pos.start + i * d;
            for (j, &value) in grad.iter().enumerate() {
                g[emb + j] += value;
                g[pos + j] += value;
            }
        }
        if !loss.is_finite() || g.iter().any(|x| !x.is_finite()) {
            return Err("nonfinite training loss or gradient".into());
        }
        Ok((loss, g))
    }

    pub fn loss(&self, tokens: &[usize], target: usize) -> Result<f32> {
        if target >= self.config.vocab {
            return Err("target outside vocabulary".into());
        }
        let logits = self.predict(tokens)?;
        let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        Ok(logits.iter().map(|x| (x - max).exp()).sum::<f32>().ln() + max - logits[target])
    }

    pub fn trainer(&mut self) -> Trainer<'_> {
        let n = self.weights.len();
        Trainer { model: self, m: vec![0.0; n], v: vec![0.0; n], step: 0 }
    }

    /// Upload an immutable snapshot of this checkpoint and allocate its GPU KV cache.
    ///
    /// # Safety
    /// The explicitly selected native library must be trusted and implement
    /// Titan ABI 1 with the Genesis model inference extension.
    #[cfg(target_os = "linux")]
    pub unsafe fn cuda_cache(&self, path: &std::path::Path, device: i32) -> Result<cuda::CudaDecoder> {
        unsafe { cuda::CudaDecoder::upload(path, self, device) }
    }

    pub fn cache(&self) -> Decoder<'_> {
        Decoder { model: self, keys: Vec::new(), values: Vec::new() }
    }
}

/// AdamW with global gradient-norm clipping; all parameter groups are updated.
pub struct Trainer<'a> {
    model: &'a mut Model,
    m: Vec<f32>,
    v: Vec<f32>,
    step: u32,
}

impl Trainer<'_> {
    pub fn train(&mut self, tokens: &[usize], target: usize, lr: f32) -> Result<f32> {
        if !(0.0..=0.1).contains(&lr) || lr == 0.0 || self.step == u32::MAX {
            return Err("learning rate must be positive and <= 0.1".into());
        }
        let (loss, mut gradient) = self.model.loss_and_gradient(tokens, target)?;
        let norm = gradient.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>().sqrt();
        if norm > 1.0 {
            for g in &mut gradient {
                *g = (f64::from(*g) / norm) as f32;
            }
        }
        self.step += 1;
        let b1 = 1.0 - 0.9_f32.powf(self.step as f32);
        let b2 = 1.0 - 0.999_f32.powf(self.step as f32);
        for (((w, m), v), g) in self.model.weights.iter_mut().zip(&mut self.m).zip(&mut self.v).zip(gradient) {
            *m = 0.9 * *m + 0.1 * g;
            *v = 0.999 * *v + 0.001 * g * g;
            let update = (*m / b1) / ((*v / b2).sqrt() + 1e-8) + 0.01 * *w;
            *w -= lr * update;
        }
        Ok(loss)
    }
}

/// Incremental causal inference. Cached keys and values belong to this exact
/// immutable model; each push projects only the newly appended token.
pub struct Decoder<'a> {
    model: &'a Model,
    keys: Vec<Vec<f32>>,
    values: Vec<Vec<f32>>,
}

impl Decoder<'_> {
    pub fn push(&mut self, token: usize) -> Result<Vec<f32>> {
        let m = self.model;
        if token >= m.config.vocab || self.keys.len() >= m.config.context {
            return Err("token or cache capacity outside model bounds".into());
        }
        let d = m.config.width;
        let l = &m.layout;
        let x = m.embedding(token, self.keys.len());
        let q = linear(&x, &m.weights[l.q.clone()], d);
        self.keys.push(linear(&x, &m.weights[l.k.clone()], d));
        self.values.push(linear(&x, &m.weights[l.v.clone()], d));
        let result = m.attend(&q, &self.keys, &self.values).and_then(|(_, z)| {
            let logits = m.project(&x, &z).3;
            if logits.iter().any(|x| !x.is_finite()) {
                Err("nonfinite logits".into())
            } else {
                Ok(logits)
            }
        });
        if result.is_err() {
            let _ = self.keys.pop();
            let _ = self.values.pop();
        }
        result
    }
}

pub fn greedy(logits: &[f32]) -> Result<usize> {
    if logits.is_empty() || logits.iter().any(|x| !x.is_finite()) {
        return Err("invalid logits".into());
    }
    Ok(logits.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradient_matches_finite_difference_in_every_parameter_group() {
        let mut m = Model::new(Config { vocab: 4, width: 4, context: 4 }, 17).unwrap();
        let (_, gradient) = m.loss_and_gradient(&[0, 1, 2], 3).unwrap();
        let groups = [
            &m.layout.emb,
            &m.layout.pos,
            &m.layout.q,
            &m.layout.k,
            &m.layout.v,
            &m.layout.o,
            &m.layout.ff1,
            &m.layout.ff2,
            &m.layout.head,
        ];
        let indices: Vec<_> =
            groups.into_iter().map(|r| (*r).clone().max_by(|&a, &b| gradient[a].abs().total_cmp(&gradient[b].abs())).unwrap()).collect();
        let eps = 0.001;
        for i in indices {
            let old = m.weights[i];
            m.weights[i] = old + eps;
            let plus = m.loss(&[0, 1, 2], 3).unwrap();
            m.weights[i] = old - eps;
            let minus = m.loss(&[0, 1, 2], 3).unwrap();
            m.weights[i] = old;
            let numeric = (plus - minus) / (2.0 * eps);
            assert!((gradient[i] - numeric).abs() < 0.002, "index {i}: {} != {numeric}", gradient[i]);
        }
    }

    #[test]
    fn training_reduces_loss_and_cached_logits_match() {
        let mut m = Model::new(Config { vocab: 4, width: 8, context: 8 }, 42).unwrap();
        let initial = m.loss(&[0, 1, 2], 3).unwrap();
        {
            let mut trainer = m.trainer();
            for _ in 0..150 {
                trainer.train(&[0, 1, 2], 3, 0.01).unwrap();
            }
        }
        assert!(m.loss(&[0, 1, 2], 3).unwrap() < initial * 0.1);
        assert_eq!(greedy(&m.predict(&[0, 1, 2]).unwrap()).unwrap(), 3);
        let m = Model::from_json(&m.to_json().unwrap()).unwrap();
        let tokens = [0, 1, 2, 3, 0];
        let mut decoder = m.cache();
        for (i, &token) in tokens.iter().enumerate() {
            let cached = decoder.push(token).unwrap();
            let full = m.predict(&tokens[..=i]).unwrap();
            assert!(cached.iter().zip(full).all(|(a, b)| (a - b).abs() <= 1e-6));
        }
        assert!(decoder.push(99).is_err());
        assert!(m.predict(&[]).is_err());
    }
}
