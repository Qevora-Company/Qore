//! Native dense Qwen3 inference using the official checkpoint layout.
//! CPU f32 arithmetic, single-file weights, causal token-by-token decoding.
use crate::{kernels::Kernel, safetensors::Reader, Result};
use serde::Deserialize;
use std::{fs::File, io::Read, path::Path};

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
    rope_theta: f32,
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
        if n > 1_000_000_000 {
            return Err("Qwen3 CPU loader supports at most 1B parameters".into());
        }
        Ok(n)
    }
}

struct Matrix {
    rows: usize,
    cols: usize,
    values: Vec<f32>,
}
impl Matrix {
    fn load(r: &mut Reader, name: &str, rows: usize, cols: usize) -> Result<Self> {
        Ok(Self { rows, cols, values: r.tensor(name, &[rows, cols])? })
    }
    fn apply(&self, x: &[f32], kernel: Kernel, workers: usize) -> Vec<f32> {
        let mut out = vec![0.0; self.rows];
        let run = |offset: usize, target: &mut [f32]| {
            for (index, value) in target.iter_mut().enumerate() {
                let start = (offset + index) * self.cols;
                *value = kernel.dot(x, &self.values[start..start + self.cols]);
            }
        };
        if workers == 1 || self.rows * self.cols < 65_536 {
            run(0, &mut out);
        } else {
            let chunk = self.rows.div_ceil(workers);
            std::thread::scope(|scope| {
                for (i, target) in out.chunks_mut(chunk).enumerate() {
                    let run = &run;
                    scope.spawn(move || run(i * chunk, target));
                }
            });
        }
        out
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
    embedding: Matrix,
    layers: Vec<Layer>,
    norm: Vec<f32>,
    head: Option<Matrix>,
    inv_freq: Vec<f32>,
}

impl Model {
    /// Loads a local, single-file model. Does not execute model-provided code.
    pub fn load(directory: &Path) -> Result<Self> {
        let mut raw = Vec::new();
        File::open(directory.join("config.json"))
            .map_err(|e| e.to_string())?
            .take(1_048_577)
            .read_to_end(&mut raw)
            .map_err(|e| e.to_string())?;
        if raw.len() > 1_048_576 {
            return Err("config exceeds 1 MiB".into());
        }
        let c: Config = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        let parameters = c.validate()?;
        let h = c.hidden_size;
        let d = c.head_dim;
        let q = c.num_attention_heads * d;
        let k = c.num_key_value_heads * d;
        let i = c.intermediate_size;
        let mut r = Reader::open(&directory.join("model.safetensors"))?;
        let embedding = Matrix::load(&mut r, "model.embed_tokens.weight", c.vocab_size, h)?;
        let mut layers = Vec::with_capacity(c.num_hidden_layers);
        for index in 0..c.num_hidden_layers {
            let name = |suffix: &str| format!("model.layers.{index}.{suffix}.weight");
            layers.push(Layer {
                input_norm: r.tensor(&name("input_layernorm"), &[h])?,
                post_norm: r.tensor(&name("post_attention_layernorm"), &[h])?,
                q_norm: r.tensor(&name("self_attn.q_norm"), &[d])?,
                k_norm: r.tensor(&name("self_attn.k_norm"), &[d])?,
                q: Matrix::load(&mut r, &name("self_attn.q_proj"), q, h)?,
                k: Matrix::load(&mut r, &name("self_attn.k_proj"), k, h)?,
                v: Matrix::load(&mut r, &name("self_attn.v_proj"), k, h)?,
                o: Matrix::load(&mut r, &name("self_attn.o_proj"), h, q)?,
                gate: Matrix::load(&mut r, &name("mlp.gate_proj"), i, h)?,
                up: Matrix::load(&mut r, &name("mlp.up_proj"), i, h)?,
                down: Matrix::load(&mut r, &name("mlp.down_proj"), h, i)?,
            });
        }
        let norm = r.tensor("model.norm.weight", &[h])?;
        let head = if c.tie_word_embeddings { None } else { Some(Matrix::load(&mut r, "lm_head.weight", c.vocab_size, h)?) };
        let inv_freq = (0..d / 2).map(|i| c.rope_theta.powf(-((2 * i) as f32 / d as f32))).collect();
        Ok(Self { config: c, parameters, embedding, layers, norm, head, inv_freq })
    }

    pub fn parameters(&self) -> u64 {
        self.parameters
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
        Ok(Decoder { model: self, workers, context, position: 0, cache, kernel: Kernel::detect() })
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
    workers: usize,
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
        let apply = |w: &Matrix, x: &[f32]| w.apply(x, kernel, self.workers);
        let cos_sin: Vec<_> = m.inv_freq.iter().map(|f| (f * self.position as f32).sin_cos()).collect();
        let mut x = m.embedding.values[token * h..(token + 1) * h].to_vec();
        for (layer, cache) in m.layers.iter().zip(&mut self.cache) {
            let mut z = x.clone();
            rms(&mut z, &layer.input_norm, c.rms_norm_eps, kernel);
            let mut q = apply(&layer.q, &z);
            let mut k = apply(&layer.k, &z);
            let v = apply(&layer.v, &z);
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
            kernel.add(&mut x, &apply(&layer.o, &attention), 1.0);
            let mut z = x.clone();
            rms(&mut z, &layer.post_norm, c.rms_norm_eps, kernel);
            let mut gate = apply(&layer.gate, &z);
            let up = apply(&layer.up, &z);
            for (g, u) in gate.iter_mut().zip(up) {
                *g = (*g / (1.0 + (-*g).exp())) * u;
            }
            kernel.add(&mut x, &apply(&layer.down, &gate), 1.0);
            if x.iter().any(|x| !x.is_finite()) {
                return Err("non-finite decoder activation".into());
            }
        }
        let result = if logits {
            rms(&mut x, &m.norm, c.rms_norm_eps, kernel);
            let out = apply(m.head.as_ref().unwrap_or(&m.embedding), &x);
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
