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
                let result: Result<Value> = (|| match (req.op.as_str(), req.tokens, req.count) {
                    ("append", Some(tokens), None) => {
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
                        Ok(json!({}))
                    }
                    ("close", None, None) => {
                        close = true;
                        Ok(json!({}))
                    }
                    _ => Err("unknown operation or invalid arguments; use append, generate, stats, reset, close".into()),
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
