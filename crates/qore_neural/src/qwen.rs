//! Native dense Qwen3 inference using the official checkpoint layout.
//! CPU f32 arithmetic, single-file weights, causal token-by-token decoding.
use crate::{
    kernels::Kernel,
    safetensors::{Reader, Weights},
    Result,
};
use serde::Deserialize;
use std::{
    fs::File,
    io::Read,
    path::Path,
    sync::{mpsc, Arc},
    thread,
};

#[derive(Deserialize)]
struct Config {
    model_type: String,
    hidden_act: String,
    hidden_size: usize,
    intermediate_size: usize,
    num_hidden_layers: usize,
    num_attention_heads: usize,
    num_key_value_heads: usize,
    head_dim: usize,
    vocab_size: usize,
    max_position_embeddings: usize,
    rms_norm_eps: f32,
    /// Older configs name it here; newer Transformers write `rope_parameters`.
    #[serde(default)]
    rope_theta: f32,
    #[serde(default)]
    rope_parameters: Option<serde_json::Value>,
    tie_word_embeddings: bool,
    #[serde(default)]
    attention_bias: bool,
    #[serde(default)]
    use_sliding_window: bool,
    #[serde(default)]
    sliding_window: Option<usize>,
    #[serde(default)]
    rope_scaling: Option<serde_json::Value>,
    #[serde(default)]
    layer_types: Option<Vec<String>>,
}

impl Config {
    /// Fill `rope_theta` from `rope_parameters` when only the newer form is present.
    fn normalize(&mut self) -> Result<()> {
        if let Some(p) = &self.rope_parameters {
            if p.get("rope_type").and_then(|t| t.as_str()).is_some_and(|t| t != "default") {
                return Err("unsupported dense Qwen3 configuration (rope type)".into());
            }
            if self.rope_theta == 0.0 {
                self.rope_theta = p.get("rope_theta").and_then(|t| t.as_f64()).ok_or("config has no rope_theta")? as f32;
            }
        }
        Ok(())
    }

    fn validate(&self) -> Result<u64> {
        let (h, i, l, q, k, d, v) = (
            self.hidden_size,
            self.intermediate_size,
            self.num_hidden_layers,
            self.num_attention_heads,
            self.num_key_value_heads,
            self.head_dim,
            self.vocab_size,
        );
        if self.model_type != "qwen3"
            || self.hidden_act != "silu"
            || self.attention_bias
            || self.use_sliding_window
            || self.sliding_window.is_some()
            || self.rope_scaling.is_some()
            || self.layer_types.as_ref().is_some_and(|layers| layers.len() != l || layers.iter().any(|x| x != "full_attention"))
            || !(1..=4096).contains(&h)
            || !(1..=16384).contains(&i)
            || !(1..=64).contains(&l)
            || !(1..=128).contains(&q)
            || k == 0
            || k > q
            || !q.is_multiple_of(k)
            || !(2..=256).contains(&d)
            || !d.is_multiple_of(2)
            || !(2..=262144).contains(&v)
            || self.max_position_embeddings == 0
            || !self.rms_norm_eps.is_finite()
            || self.rms_norm_eps <= 0.0
            || !self.rope_theta.is_finite()
            || self.rope_theta <= 1.0
        {
            return Err("unsupported dense Qwen3 configuration".into());
        }
        let (h, i, l, q, k, d, v) = (h as u64, i as u64, l as u64, q as u64, k as u64, d as u64, v as u64);
        let n = v * h * (if self.tie_word_embeddings { 1 } else { 2 }) + h + l * (2 * h + 2 * d + 2 * (q + k) * d * h + 3 * i * h);
        if n > 4_000_000_000 {
            return Err("Qwen3 CPU loader supports at most 4B parameters".into());
        }
        Ok(n)
    }
}

/// Native preserves BF16 checkpoint bits; F32 expands them for comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    Native,
    F32,
    /// Int8 matrices with one scale per row, for computers with little memory.
    Int8,
}

impl Storage {
    pub fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::F32 => "f32",
            Self::Int8 => "int8",
        }
    }
}

struct Matrix {
    rows: usize,
    cols: usize,
    values: Arc<Weights>,
}
impl Matrix {
    fn load(r: &mut Reader, name: &str, rows: usize, cols: usize, storage: Storage) -> Result<Self> {
        let values = match storage {
            Storage::Int8 => r.weights_q8(name, &[rows, cols])?,
            _ => r.weights(name, &[rows, cols], storage == Storage::Native)?,
        };
        Ok(Self { rows, cols, values: Arc::new(values) })
    }
    fn bytes(&self) -> u64 {
        self.values.bytes()
    }
}

fn rows(weights: &Weights, input: &[f32], cols: usize, start: usize, end: usize, kernel: Kernel) -> Vec<f32> {
    (start..end).map(|i| weights.dot_row(i * cols, input, kernel)).collect()
}

struct Job {
    weights: Arc<Weights>,
    input: Arc<[f32]>,
    cols: usize,
    start: usize,
    end: usize,
    reply: mpsc::Sender<(usize, Vec<f32>)>,
}

/// Workers share immutable matrix storage and return independently owned
/// row chunks. The calling thread computes one chunk. No raw pointers,
/// shared writable output, or per-projection thread creation.
struct Pool {
    senders: Vec<mpsc::Sender<Job>>,
    handles: Vec<thread::JoinHandle<()>>,
    kernel: Kernel,
}

impl Pool {
    fn new(workers: usize, kernel: Kernel) -> Result<Self> {
        let mut pool = Self { senders: Vec::new(), handles: Vec::new(), kernel };
        for index in 1..workers {
            let (tx, rx) = mpsc::channel::<Job>();
            let handle = thread::Builder::new()
                .name(format!("qore-matvec-{index}"))
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        let output = rows(&job.weights, &job.input, job.cols, job.start, job.end, kernel);
                        // A caller that abandoned an operation must not poison
                        // the worker; the next job is independent.
                        let _ = job.reply.send((job.start, output));
                    }
                })
                .map_err(|e| format!("cannot start Qwen worker: {e}"))?;
            pool.senders.push(tx);
            pool.handles.push(handle);
        }
        Ok(pool)
    }

    fn apply(&self, matrix: &Matrix, x: &[f32]) -> Result<Vec<f32>> {
        let workers = self.senders.len() + 1;
        if workers == 1 || matrix.rows * matrix.cols < 65_536 {
            return Ok(rows(&matrix.values, x, matrix.cols, 0, matrix.rows, self.kernel));
        }
        let input: Arc<[f32]> = Arc::from(x);
        let chunk = matrix.rows.div_ceil(workers);
        let (reply, results) = mpsc::channel();
        let mut jobs = 0;
        for (worker, start) in self.senders.iter().zip((chunk..matrix.rows).step_by(chunk)) {
            worker
                .send(Job {
                    weights: Arc::clone(&matrix.values),
                    input: Arc::clone(&input),
                    cols: matrix.cols,
                    start,
                    end: (start + chunk).min(matrix.rows),
                    reply: reply.clone(),
                })
                .map_err(|_| "Qwen matrix worker stopped")?;
            jobs += 1;
        }
        drop(reply);
        let mut out = rows(&matrix.values, x, matrix.cols, 0, chunk, self.kernel);
        out.resize(matrix.rows, 0.0);
        for _ in 0..jobs {
            let (start, part) = results.recv().map_err(|_| "Qwen matrix worker returned no result")?;
            out[start..start + part.len()].copy_from_slice(&part);
        }
        Ok(out)
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.senders.clear();
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

struct Layer {
    input_norm: Vec<f32>,
    post_norm: Vec<f32>,
    q_norm: Vec<f32>,
    k_norm: Vec<f32>,
    q: Matrix,
    k: Matrix,
    v: Matrix,
    o: Matrix,
    gate: Matrix,
    up: Matrix,
    down: Matrix,
}
pub struct Model {
    config: Config,
    parameters: u64,
    storage: Storage,
    embedding: Matrix,
    layers: Vec<Layer>,
    norm: Vec<f32>,
    head: Option<Matrix>,
    inv_freq: Vec<f32>,
}

impl Model {
    /// Loads a local, single-file model. Does not execute model-provided code.
    pub fn load(directory: &Path) -> Result<Self> {
        Self::load_with_storage(directory, Storage::Native)
    }

    pub fn load_with_storage(directory: &Path, storage: Storage) -> Result<Self> {
        let mut raw = Vec::new();
        File::open(directory.join("config.json"))
            .map_err(|e| e.to_string())?
            .take(1_048_577)
            .read_to_end(&mut raw)
            .map_err(|e| e.to_string())?;
        if raw.len() > 1_048_576 {
            return Err("config exceeds 1 MiB".into());
        }
        let mut c: Config = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        c.normalize()?;
        let parameters = c.validate()?;
        let h = c.hidden_size;
        let d = c.head_dim;
        let q = c.num_attention_heads * d;
        let k = c.num_key_value_heads * d;
        let i = c.intermediate_size;
        let mut r = Reader::open(&directory.join("model.safetensors"))?;
        let embedding = Matrix::load(&mut r, "model.embed_tokens.weight", c.vocab_size, h, storage)?;
        let mut layers = Vec::with_capacity(c.num_hidden_layers);
        for index in 0..c.num_hidden_layers {
            let name = |suffix: &str| format!("model.layers.{index}.{suffix}.weight");
            layers.push(Layer {
                input_norm: r.tensor(&name("input_layernorm"), &[h])?,
                post_norm: r.tensor(&name("post_attention_layernorm"), &[h])?,
                q_norm: r.tensor(&name("self_attn.q_norm"), &[d])?,
                k_norm: r.tensor(&name("self_attn.k_norm"), &[d])?,
                q: Matrix::load(&mut r, &name("self_attn.q_proj"), q, h, storage)?,
                k: Matrix::load(&mut r, &name("self_attn.k_proj"), k, h, storage)?,
                v: Matrix::load(&mut r, &name("self_attn.v_proj"), k, h, storage)?,
                o: Matrix::load(&mut r, &name("self_attn.o_proj"), h, q, storage)?,
                gate: Matrix::load(&mut r, &name("mlp.gate_proj"), i, h, storage)?,
                up: Matrix::load(&mut r, &name("mlp.up_proj"), i, h, storage)?,
                down: Matrix::load(&mut r, &name("mlp.down_proj"), h, i, storage)?,
            });
        }
        let norm = r.tensor("model.norm.weight", &[h])?;
        let head = if c.tie_word_embeddings { None } else { Some(Matrix::load(&mut r, "lm_head.weight", c.vocab_size, h, storage)?) };
        let inv_freq = (0..d / 2).map(|i| c.rope_theta.powf(-((2 * i) as f32 / d as f32))).collect();
        Ok(Self { config: c, parameters, storage, embedding, layers, norm, head, inv_freq })
    }

    pub fn parameters(&self) -> u64 {
        self.parameters
    }
    pub fn storage(&self) -> Storage {
        self.storage
    }

    /// Resident parameter buffers, excluding Vec/Arc metadata and KV cache.
    pub fn parameter_bytes(&self) -> u64 {
        let norm_bytes = |v: &[f32]| v.len() as u64 * 4;
        let mut bytes = self.embedding.bytes() + norm_bytes(&self.norm) + self.head.as_ref().map_or(0, Matrix::bytes);
        for l in &self.layers {
            bytes += [&l.q, &l.k, &l.v, &l.o, &l.gate, &l.up, &l.down].iter().map(|m| m.bytes()).sum::<u64>();
            bytes += norm_bytes(&l.input_norm) + norm_bytes(&l.post_norm) + norm_bytes(&l.q_norm) + norm_bytes(&l.k_norm);
        }
        bytes
    }

    pub fn vocab_size(&self) -> usize {
        self.config.vocab_size
    }
    pub fn decoder(&self, workers: usize, context: usize) -> Result<Decoder<'_>> {
        let c = &self.config;
        if !(1..=32).contains(&workers) || context == 0 || context > 4096 || context > c.max_position_embeddings {
            return Err("workers must be 1..=32 and context within trained range and 4096".into());
        }
        let stride = c.num_key_value_heads * c.head_dim;
        let cache_bytes = context as u64 * stride as u64 * c.num_hidden_layers as u64 * 8;
        if cache_bytes > 1024 * 1024 * 1024 {
            return Err("KV cache exceeds 1 GiB".into());
        }
        let mut cache = Vec::new();
        for _ in &self.layers {
            let mut keys = Vec::new();
            let mut values = Vec::new();
            keys.try_reserve_exact(context * stride).map_err(|e| e.to_string())?;
            values.try_reserve_exact(context * stride).map_err(|e| e.to_string())?;
            cache.push(Cache { keys, values });
        }
        let kernel = Kernel::detect();
        let pool = Pool::new(workers, kernel)?;
        Ok(Decoder { model: self, pool, context, position: 0, cache, kernel })
    }
}

fn rms(x: &mut [f32], w: &[f32], eps: f32, kernel: Kernel) {
    let scale = (kernel.dot(x, x) / x.len() as f32 + eps).sqrt().recip();
    for (x, w) in x.iter_mut().zip(w) {
        *x = *x * scale * w;
    }
}
fn rotate(x: &mut [f32], cos_sin: &[(f32, f32)]) {
    let (a, b) = x.split_at_mut(x.len() / 2);
    for ((a, b), (sin, cos)) in a.iter_mut().zip(b).zip(cos_sin) {
        (*a, *b) = (*a * cos - *b * sin, *b * cos + *a * sin);
    }
}

struct Cache {
    keys: Vec<f32>,
    values: Vec<f32>,
}
pub struct Decoder<'a> {
    model: &'a Model,
    pool: Pool,
    context: usize,
    position: usize,
    cache: Vec<Cache>,
    kernel: Kernel,
}
impl Decoder<'_> {
    pub fn position(&self) -> usize {
        self.position
    }
    pub fn reset(&mut self) {
        self.position = 0;
        for cache in &mut self.cache {
            cache.keys.clear();
            cache.values.clear();
        }
    }
    /// Appends an entire prefix, skipping unused vocabulary projections.
    /// Rejects invalid input before appending and rolls back failed prefixes.
    pub fn prefill(&mut self, tokens: &[usize]) -> Result<Vec<f32>> {
        if tokens.is_empty() || tokens.len() > self.context - self.position || tokens.iter().any(|&t| t >= self.model.vocab_size()) {
            return Err("empty/invalid token sequence or context exhausted".into());
        }
        let initial = self.position;
        let mut result = Vec::new();
        for (i, &token) in tokens.iter().enumerate() {
            match self.advance(token, i + 1 == tokens.len()) {
                Ok(out) => result = out,
                Err(e) => {
                    self.truncate(initial);
                    return Err(e);
                }
            }
        }
        Ok(result)
    }
    pub fn push(&mut self, token: usize) -> Result<Vec<f32>> {
        self.prefill(&[token])
    }
    /// Generate tokens and retain every generated token in the KV cache.
    /// A failed generation restores the original cache position.
    pub fn generate_greedy(&mut self, next_logits: &[f32], count: usize) -> Result<(Vec<usize>, Vec<f32>)> {
        if count == 0
            || count > 128
            || count > self.context - self.position
            || next_logits.len() != self.model.vocab_size()
            || next_logits.iter().any(|x| !x.is_finite())
        {
            return Err("generation count, context, or logits invalid".into());
        }
        let initial = self.position;
        let result = (|| {
            let mut token = crate::greedy(next_logits)?;
            let mut generated = Vec::with_capacity(count);
            let mut next = Vec::new();
            for _ in 0..count {
                generated.push(token);
                next = self.push(token)?;
                token = crate::greedy(&next)?;
            }
            Ok((generated, next))
        })();
        if result.is_err() {
            self.truncate(initial);
        }
        result
    }

    fn truncate(&mut self, position: usize) {
        let stride = self.model.config.num_key_value_heads * self.model.config.head_dim;
        for cache in &mut self.cache {
            cache.keys.truncate(position * stride);
            cache.values.truncate(position * stride);
        }
        self.position = position;
    }
    fn advance(&mut self, token: usize, logits: bool) -> Result<Vec<f32>> {
        let m = self.model;
        let c = &m.config;
        let h = c.hidden_size;
        let d = c.head_dim;
        let stride = c.num_key_value_heads * d;
        let group = c.num_attention_heads / c.num_key_value_heads;
        let kernel = self.kernel;
        let apply = |w: &Matrix, x: &[f32]| self.pool.apply(w, x);
        let cos_sin: Vec<_> = m.inv_freq.iter().map(|f| (f * self.position as f32).sin_cos()).collect();
        let mut x = m.embedding.values.row(token * h, h);
        for (layer, cache) in m.layers.iter().zip(&mut self.cache) {
            let mut z = x.clone();
            rms(&mut z, &layer.input_norm, c.rms_norm_eps, kernel);
            let mut q = apply(&layer.q, &z)?;
            let mut k = apply(&layer.k, &z)?;
            let v = apply(&layer.v, &z)?;
            for qh in q.chunks_exact_mut(d) {
                rms(qh, &layer.q_norm, c.rms_norm_eps, kernel);
                rotate(qh, &cos_sin);
            }
            for kh in k.chunks_exact_mut(d) {
                rms(kh, &layer.k_norm, c.rms_norm_eps, kernel);
                rotate(kh, &cos_sin);
            }
            if q.iter().chain(&k).chain(&v).any(|x| !x.is_finite()) {
                return Err("non-finite QKV activation".into());
            }
            cache.keys.extend(k);
            cache.values.extend(v);
            let length = self.position + 1;
            let mut attention = vec![0.0; q.len()];
            let mut scores = vec![0.0; length];
            let scale = (d as f32).sqrt().recip();
            for (head, (query, output)) in q.chunks_exact(d).zip(attention.chunks_exact_mut(d)).enumerate() {
                let offset = head / group * d;
                for (pos, score) in scores.iter_mut().enumerate() {
                    let start = pos * stride + offset;
                    *score = kernel.dot(query, &cache.keys[start..start + d]) * scale;
                }
                let max = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let mut sum = 0.0;
                for s in &mut scores {
                    *s = (*s - max).exp();
                    sum += *s;
                }
                for (pos, score) in scores.iter().enumerate() {
                    let start = pos * stride + offset;
                    kernel.add(output, &cache.values[start..start + d], *score / sum);
                }
            }
            kernel.add(&mut x, &apply(&layer.o, &attention)?, 1.0);
            let mut z = x.clone();
            rms(&mut z, &layer.post_norm, c.rms_norm_eps, kernel);
            let mut gate = apply(&layer.gate, &z)?;
            let up = apply(&layer.up, &z)?;
            for (g, u) in gate.iter_mut().zip(up) {
                *g = (*g / (1.0 + (-*g).exp())) * u;
            }
            kernel.add(&mut x, &apply(&layer.down, &gate)?, 1.0);
            if x.iter().any(|x| !x.is_finite()) {
                return Err("non-finite decoder activation".into());
            }
        }
        let result = if logits {
            rms(&mut x, &m.norm, c.rms_norm_eps, kernel);
            let out = apply(m.head.as_ref().unwrap_or(&m.embedding), &x)?;
            if out.iter().any(|x| !x.is_finite()) {
                return Err("non-finite vocabulary logits".into());
            }
            out
        } else {
            Vec::new()
        };
        self.position += 1;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn persistent_pool_matches_serial_on_uneven_chunks_and_repeated_jobs() {
        let kernel = Kernel::detect();
        let pool = Pool::new(4, kernel).unwrap();
        let serial = Pool::new(1, kernel).unwrap();
        for (r, c) in [(257, 257), (259, 263)] {
            let bits: Vec<u16> = (0..r * c).map(|i| [0x3f00, 0xbf80, 0x3e00][i % 3]).collect();
            let f32s: Vec<f32> = bits.iter().map(|&x| crate::safetensors::bf16(x)).collect();
            let matrix = Matrix { rows: r, cols: c, values: Arc::new(Weights::Bf16(bits)) };
            let expanded = Matrix { rows: r, cols: c, values: Arc::new(Weights::F32(f32s)) };
            for iteration in 0..5 {
                let x: Vec<f32> = (0..c).map(|i| ((i + iteration) % 13) as f32 / 16.0 - 0.25).collect();
                let expected = serial.apply(&expanded, &x).unwrap();
                assert_eq!(pool.apply(&matrix, &x).unwrap(), expected);
                assert_eq!(pool.apply(&expanded, &x).unwrap(), expected);
            }
        }
    }

    #[test]
    fn int8_rows_follow_f32_rows_across_groups() {
        let kernel = Kernel::detect();
        let (r, c) = (5, 150); // 150 columns: two full groups of 64 and a short one
        let f: Vec<f32> = (0..r * c).map(|i| ((i * 37 % 101) as f32 - 50.0) / (1.0 + (i % 7) as f32)).collect();
        let mut values = Vec::new();
        let mut scales = Vec::new();
        for row in f.chunks(c) {
            for g in row.chunks(crate::safetensors::Q8_GROUP) {
                let s = g.iter().fold(0f32, |m, x| m.max(x.abs())) / 127.0;
                values.extend(g.iter().map(|x| (x / s).round() as i8));
                scales.push(s);
            }
        }
        let q = Weights::Q8 { values, scales, cols: c };
        let x: Vec<f32> = (0..c).map(|i| (i % 11) as f32 / 10.0 - 0.5).collect();
        for row in 0..r {
            let exact: f32 = f[row * c..(row + 1) * c].iter().zip(&x).map(|(a, b)| a * b).sum();
            let got = q.dot_row(row * c, &x, kernel);
            // Each value is off by at most half its group's scale.
            let Weights::Q8 { scales, .. } = &q else { unreachable!() };
            let groups = c.div_ceil(crate::safetensors::Q8_GROUP);
            let bound: f32 =
                x.iter().enumerate().map(|(i, v)| v.abs() * scales[row * groups + i / crate::safetensors::Q8_GROUP] / 2.0).sum();
            assert!((got - exact).abs() <= bound + 1e-4, "row {row}: {got} vs {exact}, bound {bound}");
            let back = q.row(row * c, c);
            assert!(back.iter().zip(&f[row * c..]).all(|(a, b)| (a - b).abs() <= 0.5));
        }
    }

    #[test]
    fn newer_configs_give_rope_theta_in_rope_parameters() {
        let mut c: Config = serde_json::from_value(json!({"model_type":"qwen3","hidden_act":"silu","hidden_size":4,
            "intermediate_size":8,"num_hidden_layers":2,"num_attention_heads":2,"num_key_value_heads":1,"head_dim":2,
            "vocab_size":7,"max_position_embeddings":32,"rms_norm_eps":1e-6,"tie_word_embeddings":true,
            "rope_parameters":{"rope_theta":1000000.0,"rope_type":"default"}}))
        .unwrap();
        c.normalize().unwrap();
        assert_eq!(c.rope_theta, 1_000_000.0);
        assert!(c.validate().is_ok());
    }

    #[test]
    fn tiny_checkpoint_matches_independent_reference_and_cache() {
        let dir = std::env::temp_dir().join(format!("qore-qwen-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = json!({"model_type":"qwen3","hidden_act":"silu","hidden_size":4,
            "intermediate_size":8,"num_hidden_layers":2,"num_attention_heads":2,
            "num_key_value_heads":1,"head_dim":2,"vocab_size":7,
            "max_position_embeddings":32,"rms_norm_eps":1e-6,"rope_theta":10000.0,
            "tie_word_embeddings":true});
        std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        let mut header = serde_json::Map::new();
        let mut bytes = Vec::new();
        let mut tensor = |name: &str, shape: &[usize], norm: bool| {
            let start = bytes.len();
            for j in 0..shape.iter().product::<usize>() {
                let x = if norm { 1.0 } else { (((j * 7 + 3) % 19) as f32 - 9.0) / 32.0 };
                bytes.extend(x.to_le_bytes());
            }
            header.insert(name.to_owned(), json!({"dtype":"F32","shape":shape,"data_offsets":[start,bytes.len()]}));
        };
        tensor("model.embed_tokens.weight", &[7, 4], false);
        tensor("model.norm.weight", &[4], true);
        for layer in 0..2 {
            for (suffix, shape, norm) in [
                ("input_layernorm", &[4][..], true),
                ("post_attention_layernorm", &[4][..], true),
                ("self_attn.q_norm", &[2][..], true),
                ("self_attn.k_norm", &[2][..], true),
                ("self_attn.q_proj", &[4, 4][..], false),
                ("self_attn.k_proj", &[2, 4][..], false),
                ("self_attn.v_proj", &[2, 4][..], false),
                ("self_attn.o_proj", &[4, 4][..], false),
                ("mlp.gate_proj", &[8, 4][..], false),
                ("mlp.up_proj", &[8, 4][..], false),
                ("mlp.down_proj", &[4, 8][..], false),
            ] {
                tensor(&format!("model.layers.{layer}.{suffix}.weight"), shape, norm);
            }
        }
        crate::safetensors::fixture(&dir.join("model.safetensors"), &serde_json::Value::Object(header).to_string(), &bytes);
        let model = Model::load(&dir).unwrap();
        assert_eq!(model.parameters() * 4, bytes.len() as u64);
        assert_eq!(model.parameter_bytes(), bytes.len() as u64);
        // Convert every exact binary fixture value to BF16. Rebuild ranges
        // and verify native storage and expanded storage yield identical logits.
        // Read the original header from the fixture; it contains no metadata.
        let raw = std::fs::read(dir.join("model.safetensors")).unwrap();
        let length = u64::from_le_bytes(raw[..8].try_into().unwrap()) as usize;
        let mut packed_header: serde_json::Value = serde_json::from_slice(&raw[8..8 + length]).unwrap();
        for info in packed_header.as_object_mut().unwrap().values_mut() {
            info["dtype"] = json!("BF16");
            for offset in info["data_offsets"].as_array_mut().unwrap() {
                *offset = json!(offset.as_u64().unwrap() / 2);
            }
        }
        let packed: Vec<u8> = bytes.as_chunks::<4>().0.iter().flat_map(|&v| ((u32::from_le_bytes(v) >> 16) as u16).to_le_bytes()).collect();
        crate::safetensors::fixture(&dir.join("model.safetensors"), &packed_header.to_string(), &packed);
        let native = Model::load(&dir).unwrap();
        let expanded = Model::load_with_storage(&dir, Storage::F32).unwrap();
        assert!(native.parameter_bytes() < expanded.parameter_bytes());
        assert_eq!(expanded.parameter_bytes(), model.parameter_bytes());
        for prefix in [&[1][..], &[1, 4][..], &[1, 4, 2][..]] {
            let expected = model.decoder(1, 3).unwrap().prefill(prefix).unwrap();
            assert_eq!(native.decoder(2, 3).unwrap().prefill(prefix).unwrap(), expected);
            assert_eq!(expanded.decoder(2, 3).unwrap().prefill(prefix).unwrap(), expected);
        }
        let requests = r#"{"id":1,"op":"stats"}
{"id":2,"op":"generate","count":1}
{"id":3,"op":"append","tokens":[1,4]}
{"id":4,"op":"generate","count":1}
{"id":5,"op":"append","tokens":[7]}
{"id":6,"op":"generate","count":2}
{"id":7,"op":"stats"}
{"id":8,"op":"reset"}
not JSON
{"id":9,"op":"append","tokens":[1]}
{"id":10,"op":"close"}
{"id":11,"op":"stats"}
"#;
        let mut responses = Vec::new();
        crate::qwen_session::serve(&native, 2, 4, requests.as_bytes(), &mut responses).unwrap();
        let replies: Vec<serde_json::Value> =
            std::str::from_utf8(&responses).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(replies.len(), 11);
        assert_eq!(replies[0]["position"], 0);
        assert_eq!(replies[1]["ok"], false);
        assert_eq!(replies[2]["result"]["next_token"], 6);
        assert_eq!(replies[3]["result"]["generated"], json!([6]));
        assert_eq!(replies[3]["position"], 3);
        assert_eq!(replies[4]["ok"], false);
        assert_eq!(replies[4]["position"], 3);
        assert_eq!(replies[5]["ok"], false);
        assert_eq!(replies[6]["result"]["remaining"], 1);
        assert_eq!(replies[7]["position"], 0);
        assert_eq!(replies[8]["ok"], false);
        assert_eq!(replies[9]["position"], 1);
        assert_eq!(replies[10]["id"], 10);
        std::fs::remove_dir_all(dir).unwrap();
        let expected = [
            [-0.373137, 0.576721, -0.360908, -0.061153, -0.348680, -0.048924, -0.336451],
            [0.469852, -0.407280, 0.521081, -0.278461, 0.572311, -0.227232, 0.623540],
            [0.506168, -0.420917, 0.561426, -0.279526, 0.616684, -0.224269, 0.671942],
        ];
        let mut decoder = model.decoder(2, 3).unwrap();
        for (token, expected) in [1, 4, 2].into_iter().zip(expected) {
            let actual = decoder.push(token).unwrap();
            for (a, b) in actual.iter().zip(expected) {
                assert!((a - b).abs() < 2e-5, "{a} != {b}");
            }
        }
        assert!(decoder.push(0).is_err());
        assert_eq!(decoder.position(), 3);
        decoder.reset();
        assert!(decoder.prefill(&[1, 7]).is_err());
        assert_eq!(decoder.position(), 0);
        let actual = decoder.prefill(&[1, 4, 2]).unwrap();
        for (a, b) in actual.iter().zip(expected[2]) {
            assert!((a - b).abs() < 2e-5);
        }
    }
}
