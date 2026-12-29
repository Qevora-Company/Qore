//! Process-local, exact-source compiler cache for an operator-selected project.
//! No persistent executable cache and no model-controlled filesystem writes.

use crate::{context, parse_program_cached, proof, semantic::Graph, Error, ParseCache, ParseStats, Sources};
use qore_codegen::{Backend, CraneliftBackend};
use qore_diag::SourceMap;
use qore_sema::hir::Program;
use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};

const MAX_REQUEST_BYTES: u64 = 65536;

struct Snapshot {
    sources: Sources,
    identities: Vec<PathBuf>,
    program: Program,
    graph: Graph,
    object: Option<Vec<u8>>,
    parse_stats: ParseStats,
}

impl Snapshot {
    fn current(&self) -> bool {
        (0..).map_while(|id| self.sources.map.file(id)).zip(&self.identities).all(|(file, identity)| {
            let path = Path::new(&file.name);
            path.canonicalize().is_ok_and(|p| p == *identity) && std::fs::read_to_string(path).is_ok_and(|s| s == file.text)
        })
    }

    fn load(root: &Path, cache: &mut ParseCache) -> Result<Self, Error> {
        let (sources, parse_stats) = parse_program_cached(root, cache)?;
        let identities = (0..)
            .map_while(|id| sources.map.file(id))
            .map(|f| Path::new(&f.name).canonicalize().map_err(|e| Error::Other(e.to_string())))
            .collect::<Result<Vec<_>, _>>()?;
        let program = match qore_sema::analyze(&sources.items) {
            Ok(p) => p,
            Err(d) => return Err(Error::Source(d, sources.map)),
        };
        let graph = Graph::from_program(&program, &sources.map);
        Ok(Self { sources, identities, program, graph, object: None, parse_stats })
    }
}

pub struct Session {
    root: PathBuf,
    allow_source: bool,
    snapshot: Option<Snapshot>,
    parse_cache: ParseCache,
    revision: u64,
}

impl Session {
    pub fn new(root: PathBuf, allow_source: bool) -> Self {
        Self { root, allow_source, snapshot: None, parse_cache: ParseCache::default(), revision: 0 }
    }

    fn refresh(&mut self) -> Result<bool, Error> {
        if self.snapshot.as_ref().is_some_and(Snapshot::current) {
            return Ok(true);
        }
        // Invalidate before attempting a rebuild: invalid edits never serve stale results.
        self.snapshot = None;
        let snapshot = Snapshot::load(&self.root, &mut self.parse_cache)?;
        self.revision += 1;
        self.snapshot = Some(snapshot);
        Ok(false)
    }

    /// Dispatch a read-only request against the fixed root. Source excerpts
    /// need explicit permission at session startup. No arbitrary paths or shell.
    pub fn request(&mut self, request: &Value) -> Value {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let result = self.dispatch(request);
        match result {
            Ok((hit, value)) => json!({"schema":1,"id":id,"ok":true,"revision":self.revision,"cache_hit":hit,"result":value}),
            Err(error) => json!({"schema":1,"id":id,"ok":false,"errors":diagnostics(error)}),
        }
    }

    fn dispatch(&mut self, request: &Value) -> Result<(bool, Value), Error> {
        let op = text(request, "op")?;
        if !matches!(op, "check" | "inspect" | "impact" | "search" | "context" | "verify" | "prove") {
            return Err(Error::Other("unsupported session operation".into()));
        }
        let include = request.get("source").and_then(Value::as_bool).unwrap_or(false);
        if include && (!self.allow_source || op != "context") {
            return Err(Error::Other("source excerpts are not enabled for this session operation".into()));
        }
        let hit = self.refresh()?;
        let s = self.snapshot.as_mut().ok_or_else(|| Error::Other("missing checked snapshot".into()))?;
        let result = match op {
            "check" => json!({"functions":s.program.functions.len(),"files":s.identities.len(),
                "last_refresh":{"parsed_files":s.parse_stats.parsed,"reused_parse_files":s.parse_stats.reused}}),
            "inspect" => json!({"schema":crate::semantic::GRAPH_SCHEMA_VERSION,"graph":s.graph}),
            "impact" => {
                let symbol = text(request, "symbol")?;
                let impact = s.graph.impact(symbol).ok_or_else(|| Error::Other(format!("unknown function or type `{symbol}`")))?;
                json!({"schema":crate::semantic::GRAPH_SCHEMA_VERSION,"impact":impact})
            }
            "search" => decode(context::search_graph(&s.graph, text(request, "query")?, number(request, "limit", 20)?)?)?,
            "context" => decode(context::context_graph(
                &s.graph,
                &s.sources.map,
                &s.sources.items,
                text(request, "symbol")?,
                number(request, "budget_bytes", context::DEFAULT_BUDGET_BYTES)?,
                include,
            )?)?,
            "prove" => {
                let symbol = text(request, "symbol")?;
                if request.get("all_bits").and_then(Value::as_bool).unwrap_or(false) {
                    if request.get("min").is_some() || request.get("max").is_some() {
                        return Err(Error::Other("all-bits proof cannot include integer bounds".into()));
                    }
                    proof::prove_all_bits_program(&s.program, symbol)?
                } else {
                    proof::prove_program(
                        &s.program,
                        &s.sources.map,
                        symbol,
                        signed(request, "min", proof::DEFAULT_MIN)?,
                        signed(request, "max", proof::DEFAULT_MAX)?,
                    )?
                }
            }
            "verify" => {
                let object_hit = s.object.is_some();
                if !object_hit {
                    let ir = qore_ir::lower(&s.program, &s.sources.map);
                    s.object = Some(CraneliftBackend.emit_object(&ir).map_err(Error::Other)?);
                }
                json!({"checked":true,"native_object_bytes":s.object.as_ref().map_or(0, Vec::len),
                    "object_cache_hit":object_hit,"formal_proof":false})
            }
            _ => unreachable!(),
        };
        Ok((hit, result))
    }
}

fn text<'a>(request: &'a Value, key: &str) -> Result<&'a str, Error> {
    request.get(key).and_then(Value::as_str).ok_or_else(|| Error::Other(format!("missing string `{key}`")))
}

fn number(request: &Value, key: &str, default: usize) -> Result<usize, Error> {
    match request.get(key) {
        None => Ok(default),
        Some(value) => value.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| Error::Other(format!("invalid number `{key}`"))),
    }
}

fn signed(request: &Value, key: &str, default: i64) -> Result<i64, Error> {
    match request.get(key) {
        None => Ok(default),
        Some(value) => value.as_i64().ok_or_else(|| Error::Other(format!("invalid signed integer `{key}`"))),
    }
}

fn decode(text: String) -> Result<Value, Error> {
    serde_json::from_str(&text).map_err(|e| Error::Other(e.to_string()))
}

fn diagnostics(error: Error) -> Vec<Value> {
    match error {
        Error::Source(d, map) => source_diagnostics(&d, &map),
        Error::Other(m) => vec![json!({"schema":1,"severity":"error","code":"E0000","message":m})],
    }
}

fn source_diagnostics(d: &[qore_diag::Diagnostic], map: &SourceMap) -> Vec<Value> {
    d.iter()
        .map(|d| serde_json::from_str(&d.to_json(map)).unwrap_or_else(|_| json!({"code":"E0000","message":"diagnostic encoding failed"})))
        .collect()
}

/// Newline-delimited JSON; every accepted request produces exactly one response.
/// An oversized line gets an error and terminates the session.
pub fn serve(root: PathBuf, allow_source: bool, mut input: impl BufRead, mut output: impl Write) -> Result<(), Error> {
    let mut session = Session::new(root, allow_source);
    let io = |e: std::io::Error| Error::Other(e.to_string());
    loop {
        let mut line = Vec::new();
        let size = (&mut input).take(MAX_REQUEST_BYTES + 1).read_until(b'\n', &mut line).map_err(io)?;
        if size == 0 {
            return Ok(());
        }
        let oversized = size as u64 > MAX_REQUEST_BYTES;
        let response = if oversized {
            json!({"schema":1,"id":null,"ok":false,"errors":[{"code":"E0000","message":"request exceeds 65536 bytes"}]})
        } else {
            match serde_json::from_slice(&line) {
                Ok(request) => session.request(&request),
                Err(e) => json!({"schema":1,"id":null,"ok":false,"errors":[{"code":"E0000","message":e.to_string()}]}),
            }
        };
        writeln!(output, "{response}").map_err(io)?;
        output.flush().map_err(io)?;
        if oversized {
            return Ok(());
        }
    }
}
