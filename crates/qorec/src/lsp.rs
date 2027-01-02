//! Bounded stdio Language Server Protocol preview for in-memory Qore files.
//! Supports full-document synchronization, compiler diagnostics and syntax
//! document symbols, open-buffer symbol search and compiler quick fixes.
//! It never writes files, launches commands or uses a URI
//! as a filesystem path. Multi-file workspace checking is not implemented.
use crate::Error;
use qore_diag::Span;
use qore_syntax::ast::{Item, ItemKind};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};

const MAX_FRAME: usize = 2 * 1024 * 1024;
const MAX_HEADER: usize = 8192;
const MAX_DOCUMENT: usize = 512 * 1024;
const MAX_DOCUMENTS: usize = 32;
const MAX_TOTAL: usize = 4 * 1024 * 1024;
const MAX_DIAGNOSTICS: usize = 256;
const MAX_SYMBOLS: usize = 2048;
const MAX_WORKSPACE_RESULTS: usize = 256;
const MAX_ACTIONS: usize = 32;
const MAX_FIX_BYTES: usize = 16 * 1024;

type Result<T> = std::result::Result<T, Error>;

fn err(message: impl Into<String>) -> Error {
    Error::Other(message.into())
}

/// Consume a single framed message; malformed framing is fatal because
/// synchronization cannot be recovered safely from an unknown length.
fn read_frame(input: &mut impl BufRead) -> Result<Option<Vec<u8>>> {
    let mut header = Vec::new();
    let mut length = None;
    let mut consumed = 0usize;
    loop {
        header.clear();
        let limit = MAX_HEADER - consumed;
        // Take caps the actual allocation by the remaining header budget.
        let n = (&mut *input).take((limit + 1) as u64).read_until(b'\n', &mut header).map_err(|e| err(e.to_string()))?;
        if n == 0 && consumed == 0 {
            return Ok(None);
        }
        if n == 0 || n > limit || !header.ends_with(b"\r\n") {
            return Err(err("invalid or oversized LSP header"));
        }
        consumed += n;
        if header == b"\r\n" {
            break;
        }
        let text = std::str::from_utf8(&header[..header.len() - 2]).map_err(|_| err("invalid LSP header encoding"))?;
        if !text.is_ascii() {
            return Err(err("non-ASCII LSP header"));
        }
        let (name, value) = text.split_once(':').ok_or_else(|| err("invalid LSP header field"))?;
        if name.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() {
                return Err(err("duplicate Content-Length"));
            }
            length = Some(value.trim().parse::<usize>().map_err(|_| err("invalid Content-Length"))?);
        }
    }
    let length = length.filter(|n| (1..=MAX_FRAME).contains(n)).ok_or_else(|| err("missing or oversized Content-Length"))?;
    let mut data = vec![0; length];
    input.read_exact(&mut data).map_err(|e| err(e.to_string()))?;
    Ok(Some(data))
}

fn send(output: &mut impl Write, value: &Value) -> Result<()> {
    let data = serde_json::to_vec(value).map_err(|e| err(e.to_string()))?;
    write!(output, "Content-Length: {}\r\n\r\n", data.len()).map_err(|e| err(e.to_string()))?;
    output.write_all(&data).map_err(|e| err(e.to_string()))?;
    output.flush().map_err(|e| err(e.to_string()))
}

fn failure(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
fn success(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

// Build once per document snapshot, then resolve byte offsets in logarithmic
// time plus at most one short UTF-8 segment. This avoids rescanning a large
// file for every symbol or diagnostic (especially long generated lines).
const POSITION_STRIDE: usize = 128;

#[derive(Clone, Copy, Default)]
struct Position {
    line: usize,
    character: usize,
    after_cr: bool,
}

impl Position {
    fn advance(&mut self, ch: char) {
        match ch {
            '\r' => {
                self.line += 1;
                self.character = 0;
                self.after_cr = true;
            }
            '\n' => {
                if !self.after_cr {
                    self.line += 1;
                }
                self.character = 0;
                self.after_cr = false;
            }
            _ => {
                self.character += ch.len_utf16();
                self.after_cr = false;
            }
        }
    }
}

struct PositionIndex<'a> {
    text: &'a str,
    checkpoints: Vec<(usize, Position)>,
}

impl<'a> PositionIndex<'a> {
    fn new(text: &'a str) -> Self {
        let mut position = Position::default();
        let mut checkpoints = vec![(0, position)];
        let mut last = 0;
        for (offset, ch) in text.char_indices() {
            if offset - last >= POSITION_STRIDE {
                checkpoints.push((offset, position));
                last = offset;
            }
            position.advance(ch);
        }
        Self { text, checkpoints }
    }

    fn at(&self, offset: u32) -> Value {
        let mut end = (offset as usize).min(self.text.len());
        while !self.text.is_char_boundary(end) {
            end -= 1;
        }
        let checkpoint = self.checkpoints.partition_point(|&(offset, _)| offset <= end) - 1;
        let (start, mut pos) = self.checkpoints[checkpoint];
        for ch in self.text[start..end].chars() {
            pos.advance(ch);
        }
        json!({"line":pos.line,"character":pos.character})
    }

    fn range(&self, span: Span) -> Value {
        json!({"start":self.at(span.start),"end":self.at(span.end.max(span.start))})
    }
}

struct Document {
    text: String,
    version: i64,
    diagnostics: Vec<Value>,
    symbols: Vec<Value>,
    actions: Vec<Value>,
}

fn collect_symbols(items: &[Item], positions: &PositionIndex<'_>, uri: &str, container: Option<&str>, out: &mut Vec<Value>) {
    for item in items {
        if out.len() >= MAX_SYMBOLS {
            return;
        }
        let kind = match item.kind {
            ItemKind::Function(_) => 12,
            ItemKind::Struct { .. } => 23,
            ItemKind::Enum { .. } => 10,
            ItemKind::Const { .. } => 14,
            ItemKind::Module { .. } => 2,
        };
        let mut symbol = json!({"name":item.name.name,"kind":kind,"location":{"uri":uri,"range":positions.range(item.name.span)}});
        if let Some(name) = container {
            symbol["containerName"] = json!(name);
        }
        out.push(symbol);
        if let ItemKind::Module { items: Some(children) } = &item.kind {
            let name = container.map_or_else(|| item.name.name.clone(), |p| format!("{p}::{}", item.name.name));
            collect_symbols(children, positions, uri, Some(&name), out);
        }
    }
}

impl Document {
    fn new(uri: &str, text: String, version: i64) -> Self {
        // Parse once. Syntax symbols remain available when semantic checking
        // fails, while diagnostics are from the same compiler frontend.
        let positions = PositionIndex::new(&text);
        let mut symbols = Vec::new();
        let errors = match qore_syntax::parse(0, &text) {
            Ok(items) => {
                collect_symbols(&items, &positions, uri, None, &mut symbols);
                qore_sema::analyze(&items).err().unwrap_or_default()
            }
            Err(errors) => errors,
        };
        let mut actions = Vec::new();
        let diagnostics = errors
            .into_iter()
            .take(MAX_DIAGNOSTICS)
            .map(|d| {
                let message = match d.note {
                    Some(note) => format!("{}\n{}", d.message, note),
                    None => d.message,
                };
                let diagnostic = json!({"range":positions.range(d.span),"severity":1,"code":d.code,"source":"qore","message":message});
                // Only compiler-certified repairs in this exact buffer may be proposed.
                // Never accept edits supplied by the client, or speculative fixes.
                if let Some(fix) = d.fix.filter(|fix| fix.certain && !fix.edits.is_empty()) {
                    let valid = fix.edits.iter().all(|(span, _)| {
                        span.file == 0
                            && span.start <= span.end
                            && span.end as usize <= text.len()
                            && text.is_char_boundary(span.start as usize)
                            && text.is_char_boundary(span.end as usize)
                    });
                    let bytes = fix.edits.iter().map(|(_, replacement)| replacement.len()).sum::<usize>();
                    if valid && bytes <= MAX_FIX_BYTES && fix.edits.len() <= MAX_ACTIONS && actions.len() < MAX_ACTIONS {
                        let edits: Vec<_> = fix
                            .edits
                            .iter()
                            .map(|(span, replacement)| json!({"range":positions.range(*span),"newText":replacement}))
                            .collect();
                        actions.push(json!({
                            "title":fix.message,"kind":"quickfix","isPreferred":true,"diagnostics":[diagnostic.clone()],
                            "edit":{"documentChanges":[{"textDocument":{"uri":uri,"version":version},"edits":edits}]}
                        }));
                    }
                }
                diagnostic
            })
            .collect();
        Self { text, version, diagnostics, symbols, actions }
    }
}

// Open documents only: deterministic iteration and a hard result limit.
fn workspace_symbols(documents: &HashMap<String, Document>, query: &str) -> Vec<Value> {
    let query = query.to_lowercase();
    let mut entries: Vec<_> = documents.iter().collect();
    entries.sort_unstable_by_key(|(uri, _)| *uri);
    entries
        .into_iter()
        .flat_map(|(_, doc)| doc.symbols.iter())
        .filter(|symbol| symbol["name"].as_str().is_some_and(|name| name.to_lowercase().contains(&query)))
        .take(MAX_WORKSPACE_RESULTS)
        .cloned()
        .collect()
}

// Match current diagnostics, not stale client-provided edit data.
fn code_actions(doc: &Document, context: &Value) -> Vec<Value> {
    let Some(diagnostics) = context["diagnostics"].as_array() else { return Vec::new() };
    if let Some(only) = context["only"].as_array() {
        if !only.iter().any(|kind| kind.as_str() == Some("quickfix") || kind.as_str() == Some("")) {
            return Vec::new();
        }
    }
    doc.actions
        .iter()
        .filter(|action| {
            let current = &action["diagnostics"][0];
            diagnostics.iter().any(|d| d["code"] == current["code"] && d["range"] == current["range"] && d["message"] == current["message"])
        })
        .cloned()
        .collect()
}

fn publish(output: &mut impl Write, uri: &str, version: Option<i64>, diagnostics: &[Value]) -> Result<()> {
    let mut params = json!({"uri":uri,"diagnostics":diagnostics});
    if let Some(version) = version {
        params["version"] = json!(version);
    }
    send(output, &json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":params}))
}
fn valid_uri(uri: &str) -> bool {
    !uri.is_empty() && uri.len() <= 4096 && !uri.chars().any(char::is_control)
}
fn valid_id(id: &Value) -> bool {
    id.is_null() || id.as_str().is_some_and(|s| s.len() <= 128) || id.is_i64() || id.is_u64()
}

/// Start a local LSP session. Uses full-text edits (no disk reads or writes).
/// Unknown requests receive JSON-RPC errors, and notifications receive no
/// response other than the appropriate diagnostics notification.
pub fn serve(mut input: impl BufRead, mut output: impl Write) -> Result<()> {
    let mut documents: HashMap<String, Document> = HashMap::new();
    let mut initialized = false;
    let mut shutdown = false;
    while let Some(data) = read_frame(&mut input)? {
        let msg: Value = match serde_json::from_slice(&data) {
            Ok(msg) => msg,
            Err(_) => {
                send(&mut output, &failure(&Value::Null, -32700, "parse error"))?;
                continue;
            }
        };
        let id = msg.get("id");
        let method = msg.get("method").and_then(Value::as_str);
        if msg.get("jsonrpc").and_then(Value::as_str) != Some("2.0") || method.is_none() || id.is_some_and(|v| !valid_id(v)) {
            send(&mut output, &failure(&Value::Null, -32600, "invalid request"))?;
            continue;
        }
        let method = method.unwrap_or("");
        let params = &msg["params"];
        if method == "exit" && id.is_none() {
            return if shutdown { Ok(()) } else { Err(err("LSP exit before shutdown")) };
        }
        if let Some(id) = id {
            let response = match method {
                "initialize" if !initialized && !shutdown => {
                    initialized = true;
                    success(
                        id,
                        json!({"capabilities":{"positionEncoding":"utf-16","textDocumentSync":{"openClose":true,"change":1},"documentSymbolProvider":true,"workspaceSymbolProvider":true,"codeActionProvider":{"codeActionKinds":["quickfix"]}},"serverInfo":{"name":"Qore Language Server","version":crate::VERSION}}),
                    )
                }
                _ if !initialized => failure(id, -32002, "server not initialized"),
                _ if shutdown => failure(id, -32600, "server is shut down"),
                "shutdown" => {
                    shutdown = true;
                    success(id, Value::Null)
                }
                "textDocument/documentSymbol" => {
                    let uri = params["textDocument"]["uri"].as_str();
                    match uri.and_then(|uri| documents.get(uri)) {
                        Some(doc) => success(id, json!(doc.symbols)),
                        None => failure(id, -32602, "document not open"),
                    }
                }
                "workspace/symbol" => match params["query"].as_str().filter(|q| q.len() <= 4096) {
                    Some(query) => success(id, json!(workspace_symbols(&documents, query))),
                    None => failure(id, -32602, "invalid symbol query"),
                },
                "textDocument/codeAction" => {
                    let uri = params["textDocument"]["uri"].as_str();
                    match uri.and_then(|uri| documents.get(uri)) {
                        Some(doc) => success(id, json!(code_actions(doc, &params["context"]))),
                        None => failure(id, -32602, "document not open"),
                    }
                }
                _ => failure(id, -32601, "method not supported"),
            };
            send(&mut output, &response)?;
            continue;
        }
        if !initialized || shutdown {
            continue;
        }
        let Some(uri) = params["textDocument"]["uri"].as_str().filter(|u| valid_uri(u)) else {
            continue;
        };
        if method == "textDocument/didClose" {
            if documents.remove(uri).is_some() {
                publish(&mut output, uri, None, &[])?;
            }
            continue;
        }
        let (text, version) = match method {
            "textDocument/didOpen" if !documents.contains_key(uri) && documents.len() < MAX_DOCUMENTS => {
                (params["textDocument"]["text"].as_str(), params["textDocument"]["version"].as_i64())
            }
            "textDocument/didChange" if documents.contains_key(uri) => {
                let changes = params["contentChanges"].as_array();
                let change = changes
                    .filter(|c| c.len() == 1)
                    .and_then(|c| c.first())
                    .filter(|c| c.get("range").is_none() && c.get("rangeLength").is_none());
                (change.and_then(|c| c["text"].as_str()), params["textDocument"]["version"].as_i64())
            }
            _ => continue,
        };
        let (Some(text), Some(version)) = (text, version) else {
            continue;
        };
        if documents.get(uri).is_some_and(|d| version <= d.version) {
            continue;
        }
        let occupied: usize = documents.values().map(|d| d.text.len()).sum();
        let replaced = documents.get(uri).map_or(0, |d| d.text.len());
        if text.len() > MAX_DOCUMENT || occupied - replaced + text.len() > MAX_TOTAL {
            // Discard stale analysis so an oversized edit cannot report old
            // symbols/diagnostics as if they described the current buffer.
            documents.remove(uri);
            let message = json!({"range":PositionIndex::new("").range(Span::default()),"severity":1,"source":"qore","message":"Qore LSP document memory limit exceeded; close and reopen after reducing size"});
            publish(&mut output, uri, Some(version), &[message])?;
            continue;
        }
        let doc = Document::new(uri, text.to_owned(), version);
        publish(&mut output, uri, Some(version), &doc.diagnostics)?;
        documents.insert(uri.to_owned(), doc);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn utf16_offsets_use_code_units_not_bytes() {
        assert_eq!(PositionIndex::new("a😀b\nλ").at(5), json!({"line":0,"character":3}));
        assert_eq!(PositionIndex::new("a😀b\nλ").at(9), json!({"line":1,"character":1}));
    }
    #[test]
    fn position_index_matches_sequential_utf16_oracle_at_boundaries() {
        let text = format!("{}\r\n😀{}\rλ\n{}", "a".repeat(127), "😀".repeat(90), "z".repeat(260));
        let index = PositionIndex::new(&text);
        let (mut line, mut column, mut previous_cr) = (0, 0, false);
        for (offset, ch) in text.char_indices() {
            assert_eq!(index.at(offset as u32), json!({"line":line,"character":column}));
            for middle in 1..ch.len_utf8() {
                assert_eq!(index.at((offset + middle) as u32), json!({"line":line,"character":column}));
            }
            if ch == '\r' || ch == '\n' {
                if ch == '\r' || !previous_cr {
                    line += 1;
                }
                column = 0;
            } else {
                column += ch.len_utf16();
            }
            previous_cr = ch == '\r';
        }
        assert_eq!(index.at(u32::MAX), json!({"line":line,"character":column}));
        assert!(index.checkpoints.windows(2).all(|w| w[1].0 - w[0].0 <= POSITION_STRIDE + 3));
    }
    #[test]
    fn framing_and_lifecycle_with_unsaved_edits() {
        let uri = "file:///unsaved.qore";
        let requests = [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":"fn main() { print(unknown) }"}}}),
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":"fn main() { print(42) }"}]}}),
            json!({"jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol","params":{"textDocument":{"uri":uri}}}),
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":1},"contentChanges":[{"text":"bad"}]}}),
            json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
            json!({"jsonrpc":"2.0","method":"exit"}),
        ];
        let mut input = Vec::new();
        for req in requests {
            send(&mut input, &req).unwrap();
        }
        let mut output = Vec::new();
        serve(input.as_slice(), &mut output).unwrap();
        let mut input = output.as_slice();
        let mut replies = Vec::new();
        while let Some(frame) = read_frame(&mut input).unwrap() {
            replies.push(serde_json::from_slice::<Value>(&frame).unwrap());
        }
        assert_eq!(replies.len(), 6);
        assert_eq!(replies[0]["result"]["capabilities"]["textDocumentSync"]["change"], 1);
        assert!(!replies[1]["params"]["diagnostics"].as_array().unwrap().is_empty());
        assert_eq!(replies[2]["params"]["diagnostics"], json!([]));
        assert_eq!(replies[3]["result"][0]["name"], "main");
        assert_eq!(replies[4]["params"]["diagnostics"], json!([]));
        assert_eq!(replies[5]["result"], Value::Null);
    }
    #[test]
    fn compiler_quick_fixes_are_versioned_and_ignore_stale_diagnostics() {
        let uri = "file:///fix.qore";
        let doc = Document::new(uri, "fn main() { print(\"😀}\") }".into(), 7);
        let context = json!({"diagnostics":doc.diagnostics});
        let actions = code_actions(&doc, &context);
        assert_eq!(actions.len(), 1);
        let change = &actions[0]["edit"]["documentChanges"][0];
        assert_eq!(change["textDocument"], json!({"uri":uri,"version":7}));
        assert_eq!(change["edits"][0]["newText"], "}}");
        assert_eq!(change["edits"][0]["range"]["start"]["character"], 21);
        let stale = json!({"diagnostics":[{"code":"E0006","range":{},"message":"old"}]});
        assert!(code_actions(&doc, &stale).is_empty());
        let unrelated = json!({"diagnostics":doc.diagnostics,"only":["refactor"]});
        assert!(code_actions(&doc, &unrelated).is_empty());
    }

    #[test]
    fn workspace_search_only_uses_current_open_buffers() {
        let mut documents = HashMap::new();
        for uri in ["file:///b.qore", "file:///a.qore"] {
            documents.insert(uri.into(), Document::new(uri, "fn main() { print(1) }".into(), 1));
        }
        let results = workspace_symbols(&documents, "MAIN");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["location"]["uri"], "file:///a.qore");
        documents.remove("file:///a.qore");
        assert_eq!(workspace_symbols(&documents, "main").len(), 1);
        assert!(workspace_symbols(&documents, "unknown").is_empty());
    }

    #[test]
    fn rejects_duplicate_and_unbounded_headers() {
        assert!(read_frame(&mut std::io::Cursor::new(b"Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}")).is_err());
        assert!(read_frame(&mut std::io::Cursor::new(b"Content-Length: 999999999999\r\n\r\n")).is_err());
        let bad = vec![b'x'; MAX_HEADER + 1];
        assert!(read_frame(&mut bad.as_slice()).is_err());
    }
}
