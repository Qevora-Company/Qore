//! Bounded JSONL process protocol for persistent, local Qwen3 inference.
//! A model is loaded once; requests share a single explicit decoder context.
//! No network, tool invocation, or model-supplied executable code.
use crate::{greedy, qwen::Model, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

const MAX_REQUEST_BYTES: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: Value,
    op: String,
    tokens: Option<Vec<usize>>,
    count: Option<usize>,
    /// For `sample`: 0 means greedy.
    temperature: Option<f32>,
    top_k: Option<usize>,
    top_p: Option<f32>,
    /// Divides positive (multiplies negative) logits of tokens already in this reply.
    penalty: Option<f32>,
    /// Tokens that end the reply; the stop token is kept in the context.
    stop: Option<Vec<usize>>,
    seed: Option<u64>,
}

/// xorshift64*: small, seedable, and plenty for choosing the next word.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u64 << 24) as f32
    }
}

struct Sampling {
    temperature: f32,
    top_k: usize,
    top_p: f32,
    penalty: f32,
}

fn choose(logits: &[f32], reply: &[usize], s: &Sampling, rng: &mut Rng) -> Result<usize> {
    let mut z = logits.to_vec();
    if s.penalty != 1.0 {
        let mut seen = reply.to_vec();
        seen.sort_unstable();
        seen.dedup();
        for t in seen {
            if let Some(v) = z.get_mut(t) {
                *v = if *v > 0.0 { *v / s.penalty } else { *v * s.penalty };
            }
        }
    }
    if s.temperature <= 0.0 {
        return greedy(&z);
    }
    let mut order: Vec<usize> = (0..z.len()).collect();
    let k = s.top_k.clamp(1, z.len());
    order.select_nth_unstable_by(k - 1, |&a, &b| z[b].total_cmp(&z[a]));
    order.truncate(k);
    order.sort_unstable_by(|&a, &b| z[b].total_cmp(&z[a]));
    let top = z[order[0]];
    let weights: Vec<f32> = order.iter().map(|&t| ((z[t] - top) / s.temperature).exp()).collect();
    let total: f32 = weights.iter().sum();
    let (mut kept, mut mass) = (0, 0.0);
    while kept < order.len() && (kept == 0 || mass < s.top_p * total) {
        mass += weights[kept];
        kept += 1;
    }
    let mut r = rng.next() * mass;
    for (i, w) in weights[..kept].iter().enumerate() {
        r -= w;
        if r <= 0.0 {
            return Ok(order[i]);
        }
    }
    Ok(order[kept - 1])
}

fn valid_id(id: &Value) -> bool {
    id.is_null() || id.as_str().is_some_and(|s| s.len() <= 128) || id.as_i64().is_some() || id.as_u64().is_some()
}

/// Reads one physical line, discarding oversized lines without retaining
/// input beyond the request cap. EOF after a partial final line is supported.
fn read_line(input: &mut impl BufRead, line: &mut Vec<u8>) -> std::io::Result<Option<bool>> {
    line.clear();
    let mut seen = false;
    let mut oversized = false;
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return Ok(seen.then_some(!oversized));
        }
        seen = true;
        let newline = available.iter().position(|&b| b == b'\n');
        let take = newline.map_or(available.len(), |n| n + 1);
        if !oversized {
            if take > MAX_REQUEST_BYTES - line.len() {
                oversized = true;
                line.clear();
            } else {
                line.extend_from_slice(&available[..take]);
            }
        }
        input.consume(take);
        if newline.is_some() {
            return Ok(Some(!oversized));
        }
    }
}

/// Serve requests from a reader, flushing one JSON response per request.
/// The caller supplies the already-loaded model and is responsible for
/// isolating separate conversations into separate sessions.
pub fn serve(model: &Model, workers: usize, context: usize, mut input: impl BufRead, mut output: impl Write) -> Result<()> {
    let mut decoder = model.decoder(workers, context)?;
    let mut logits: Option<Vec<f32>> = None;
    let mut reply: Vec<usize> = Vec::new();
    let mut rng =
        Rng(0x9E37_79B9_7F4A_7C15 ^ std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64));
    let mut line = Vec::with_capacity(MAX_REQUEST_BYTES);
    while let Some(valid) = read_line(&mut input, &mut line).map_err(|e| e.to_string())? {
        let request: Result<Request> = if valid {
            serde_json::from_slice(&line).map_err(|e| format!("invalid request: {e}"))
        } else {
            Err("request exceeds 64 KiB".into())
        };
        let mut close = false;
        let response = match request {
            Err(error) => json!({"id":null,"ok":false,"error":error,"position":decoder.position()}),
            Ok(req) if !valid_id(&req.id) => json!({"id":null,"ok":false,"error":"invalid request ID","position":decoder.position()}),
            Ok(req) => {
                let sampling = Sampling {
                    temperature: req.temperature.unwrap_or(0.0),
                    top_k: req.top_k.unwrap_or(40),
                    top_p: req.top_p.unwrap_or(1.0).clamp(0.0, 1.0),
                    penalty: req.penalty.unwrap_or(1.0),
                };
                let stop = req.stop.unwrap_or_default();
                if let Some(seed) = req.seed {
                    rng = Rng(seed | 1);
                }
                let result: Result<Value> = (|| match (req.op.as_str(), req.tokens, req.count) {
                    ("sample", None, Some(count)) => {
                        if count == 0 || count > 256 || !sampling.temperature.is_finite() || !(0.5..=2.0).contains(&sampling.penalty) {
                            return Err("sample needs count 1..=256, a finite temperature and penalty 0.5..=2".into());
                        }
                        let mut generated = Vec::new();
                        let mut stopped = false;
                        for _ in 0..count {
                            let current = logits.as_deref().ok_or("append prompt tokens first")?;
                            let token = choose(current, &reply, &sampling, &mut rng)?;
                            if decoder.position() >= context {
                                break;
                            }
                            logits = Some(decoder.push(token)?);
                            generated.push(token);
                            reply.push(token);
                            if stop.contains(&token) {
                                stopped = true;
                                break;
                            }
                        }
                        Ok(json!({"generated":generated,"stopped":stopped,"full":decoder.position() >= context}))
                    }
                    ("append", Some(tokens), None) => {
                        reply.clear();
                        let next = decoder.prefill(&tokens)?;
                        let token = greedy(&next)?;
                        logits = Some(next);
                        Ok(json!({"next_token":token}))
                    }
                    ("generate", None, Some(count)) => {
                        let current = logits.as_deref().ok_or("append prompt tokens first")?;
                        let (generated, next) = decoder.generate_greedy(current, count)?;
                        let token = greedy(&next)?;
                        logits = Some(next);
                        Ok(json!({"generated":generated,"next_token":token}))
                    }
                    ("stats", None, None) => Ok(json!({
                        "parameters":model.parameters(),"parameter_bytes":model.parameter_bytes(),
                        "storage":model.storage().name(),"context":context,
                        "remaining":context-decoder.position(),"workers":workers,
                        "kernel":crate::attention_kernel(),"has_logits":logits.is_some(),
                    })),
                    ("reset", None, None) => {
                        decoder.reset();
                        logits = None;
                        reply.clear();
                        Ok(json!({}))
                    }
                    ("close", None, None) => {
                        close = true;
                        Ok(json!({}))
                    }
                    _ => Err("unknown operation or invalid arguments; use append, generate, sample, stats, reset, close".into()),
                })();
                match result {
                    Ok(value) => json!({"id":req.id,"ok":true,"position":decoder.position(),"result":value}),
                    Err(error) => json!({"id":req.id,"ok":false,"position":decoder.position(),"error":error}),
                }
            }
        };
        serde_json::to_writer(&mut output, &response).map_err(|e| e.to_string())?;
        output.write_all(b"\n").map_err(|e| e.to_string())?;
        output.flush().map_err(|e| e.to_string())?;
        if close {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_reader_recovers_after_oversize_and_partial_final_line() {
        let mut data = vec![b'a'; MAX_REQUEST_BYTES + 1];
        data.extend_from_slice(b"\n{}\nlast");
        let mut input = std::io::BufReader::with_capacity(31, &data[..]);
        let mut line = Vec::new();
        assert_eq!(read_line(&mut input, &mut line).unwrap(), Some(false));
        assert!(line.is_empty());
        assert_eq!(read_line(&mut input, &mut line).unwrap(), Some(true));
        assert_eq!(line, b"{}\n");
        assert_eq!(read_line(&mut input, &mut line).unwrap(), Some(true));
        assert_eq!(line, b"last");
        assert_eq!(read_line(&mut input, &mut line).unwrap(), None);
    }
}
