//! Reproducible compiler stage measurements. No synthetic speed claims.

use crate::semantic::Graph;
use crate::{parse_program, Error, Sources, VERSION};
use qore_codegen::{Backend, CraneliftBackend};
use serde::Serialize;
use std::path::Path;
use std::time::Instant;

pub const DEFAULT_ITERATIONS: usize = 3;
pub const MAX_ITERATIONS: usize = 30;

#[derive(Serialize)]
struct Sample {
    parse_us: u64,
    check_us: u64,
    graph_us: u64,
    lower_us: u64,
    codegen_us: u64,
    source_bytes: usize,
    hir_json_bytes: usize,
    graph_json_bytes: usize,
    object_bytes: usize,
    functions: usize,
}

fn micros(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
}

fn json_bytes(value: &impl Serialize) -> Result<usize, Error> {
    serde_json::to_vec(value).map(|v| v.len()).map_err(|e| Error::Other(e.to_string()))
}

pub fn profile_json(root: &Path, iterations: usize) -> Result<String, Error> {
    if !(1..=MAX_ITERATIONS).contains(&iterations) {
        return Err(Error::Other(format!("profile iterations must be from 1 to {MAX_ITERATIONS}")));
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        let Sources { map, items } = parse_program(root)?;
        let parse_us = micros(start);

        let start = Instant::now();
        let program = match qore_sema::analyze(&items) {
            Ok(p) => p,
            Err(d) => return Err(Error::Source(d, map)),
        };
        let check_us = micros(start);

        let start = Instant::now();
        let graph = Graph::from_program(&program, &map);
        let graph_us = micros(start);

        let start = Instant::now();
        let ir = qore_ir::lower(&program, &map);
        let lower_us = micros(start);

        let start = Instant::now();
        let object = CraneliftBackend.emit_object(&ir).map_err(Error::Other)?;
        let codegen_us = micros(start);
        let source_bytes = (0..).map_while(|id| map.file(id).map(|f| f.text.len())).sum();
        samples.push(Sample {
            parse_us,
            check_us,
            graph_us,
            lower_us,
            codegen_us,
            source_bytes,
            hir_json_bytes: json_bytes(&program)?,
            graph_json_bytes: json_bytes(&graph)?,
            object_bytes: object.len(),
            functions: graph.functions.len(),
        });
    }
    serde_json::to_string(&serde_json::json!({
        "schema": 1,
        "compiler": VERSION,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "debug_assertions": cfg!(debug_assertions),
        "samples": samples,
    }))
    .map_err(|e| Error::Other(e.to_string()))
}
