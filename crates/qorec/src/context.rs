//! Bounded, model-independent context and symbol lookup over checked HIR.

use crate::semantic::{graph, Graph, Parameter};
use crate::{parse_program, Error, Sources};
use qore_diag::{SourceMap, Span};
use qore_syntax::ast::{Item, ItemKind};
use serde::Serialize;
use std::collections::VecDeque;
use std::path::Path;

pub const CONTEXT_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_BUDGET_BYTES: usize = 8192;
pub const MAX_BUDGET_BYTES: usize = 65_536;
pub const DEFAULT_SEARCH_LIMIT: usize = 20;
pub const MAX_SEARCH_LIMIT: usize = 100;

#[derive(Serialize)]
struct Symbol<'a> {
    name: &'a str,
    file: &'a str,
    name_span: Span,
    params: &'a [Parameter],
    return_type: &'a str,
    calls: Vec<&'a str>,
}

fn summary(graph: &Graph, id: usize) -> Symbol<'_> {
    let f = &graph.functions[id];
    let mut calls: Vec<_> = f.calls.iter().map(|&i| graph.functions[i].name.as_str()).collect();
    calls.sort_unstable();
    Symbol {
        name: &f.name,
        file: &graph.files[f.name_span.file as usize],
        name_span: f.name_span,
        params: &f.params,
        return_type: &f.return_type,
        calls,
    }
}

fn encode<T: Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|e| Error::Other(e.to_string()))
}

/// Ranked symbol lookup, not vector/embedding search. Only names, parameter
/// names and resolved types are searched; function bodies are not exposed.
pub fn search_json(root: &Path, query: &str, limit: usize) -> Result<String, Error> {
    let g = graph(root)?;
    search_graph(&g, query, limit)
}

pub(crate) fn search_graph(g: &Graph, query: &str, limit: usize) -> Result<String, Error> {
    let query = query.trim().to_lowercase();
    if query.is_empty() || !(1..=MAX_SEARCH_LIMIT).contains(&limit) {
        return Err(Error::Other(format!("search needs a nonempty query and a limit from 1 to {MAX_SEARCH_LIMIT}")));
    }
    let mut matches = Vec::new();
    for (id, f) in g.functions.iter().enumerate() {
        let full = f.name.to_lowercase();
        let short = full.rsplit("::").next().unwrap_or(&full);
        let rank = if full == query {
            0
        } else if short == query {
            1
        } else if short.starts_with(query.as_str()) || full.starts_with(query.as_str()) {
            2
        } else if full.contains(query.as_str()) {
            3
        } else if f.return_type.to_lowercase().contains(query.as_str())
            || f.params.iter().any(|p| p.name.to_lowercase().contains(query.as_str()) || p.ty.to_lowercase().contains(query.as_str()))
        {
            4
        } else {
            continue;
        };
        matches.push((rank, id));
    }
    matches.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| g.functions[a.1].name.cmp(&g.functions[b.1].name)));
    let total = matches.len();
    let matches: Vec<_> = matches.into_iter().take(limit).map(|(_, id)| summary(g, id)).collect();
    encode(&serde_json::json!({"schema": CONTEXT_SCHEMA_VERSION, "query": query, "total": total, "matches": matches}))
}

#[derive(Serialize)]
struct Excerpt<'a> {
    span: Span,
    text: &'a str,
}

#[derive(Serialize)]
struct Header<'a> {
    schema: u32,
    focus: &'a str,
    budget_bytes: usize,
    /// Number of functions connected to the focus, including itself.
    reachable: usize,
    source_state: &'static str,
    body: Option<Excerpt<'a>>,
}

#[derive(Serialize)]
struct Entry<'a> {
    distance: usize,
    #[serde(flatten)]
    symbol: Symbol<'a>,
}

/// Breadth-first walk over calls in both directions. Neighbors are name-sorted;
/// cycles and repeated calls cannot produce duplicate entries.
fn related(g: &Graph, target: usize) -> Vec<(usize, usize)> {
    let mut edges = vec![Vec::new(); g.functions.len()];
    for (caller, f) in g.functions.iter().enumerate() {
        for &callee in &f.calls {
            edges[caller].push(callee);
            edges[callee].push(caller);
        }
    }
    for neighbors in &mut edges {
        neighbors.sort_unstable_by(|&a, &b| g.functions[a].name.cmp(&g.functions[b].name));
        neighbors.dedup();
    }
    let mut seen = vec![false; g.functions.len()];
    seen[target] = true;
    let mut pending = VecDeque::from([(target, 0)]);
    let mut order = Vec::new();
    while let Some((id, distance)) = pending.pop_front() {
        order.push((id, distance));
        for &next in &edges[id] {
            if !seen[next] {
                seen[next] = true;
                pending.push_back((next, distance + 1));
            }
        }
    }
    order
}

fn body_span(items: &[Item], name: Span) -> Option<Span> {
    for item in items {
        match &item.kind {
            ItemKind::Function(f) if item.name.span == name => return Some(f.body.span),
            ItemKind::Module { items: Some(children) } => {
                if let Some(span) = body_span(children, name) {
                    return Some(span);
                }
            }
            _ => {}
        }
    }
    None
}

fn prefix(header: &Header<'_>) -> Result<String, Error> {
    let mut encoded = encode(header)?;
    // Header is a JSON object; only the closing brace is removed.
    encoded.truncate(encoded.len() - 1);
    encoded.push_str(",\"functions\":[");
    Ok(encoded)
}

fn suffix(omitted: usize) -> String {
    format!("],\"omitted\":{omitted}}}")
}

/// Produce complete JSON within the specified UTF-8 byte budget, including the
/// CLI newline. The focus is mandatory; only complete neighbors are included.
/// An explicitly requested body is included whole or marked omitted.
pub fn context_json(root: &Path, symbol: &str, budget: usize, include_source: bool) -> Result<String, Error> {
    let Sources { map, items } = parse_program(root)?;
    let program = match qore_sema::analyze(&items) {
        Ok(p) => p,
        Err(d) => return Err(Error::Source(d, map)),
    };
    let g = Graph::from_program(&program, &map);
    context_graph(&g, &map, &items, symbol, budget, include_source)
}

pub(crate) fn context_graph(
    g: &Graph,
    map: &SourceMap,
    items: &[Item],
    symbol: &str,
    budget: usize,
    include_source: bool,
) -> Result<String, Error> {
    if !(1..=MAX_BUDGET_BYTES).contains(&budget) {
        return Err(Error::Other(format!("context budget must be from 1 to {MAX_BUDGET_BYTES} bytes")));
    }
    let target = g.functions.iter().position(|f| f.name == symbol).ok_or_else(|| Error::Other(format!("unknown function `{symbol}`")))?;
    let order = related(g, target);
    let total = order.len();
    let entry = |id, distance| encode(&Entry { distance, symbol: summary(g, id) });
    let first = entry(target, 0)?;
    let mut header = Header {
        schema: CONTEXT_SCHEMA_VERSION,
        focus: symbol,
        budget_bytes: budget,
        reachable: total,
        source_state: "not_requested",
        body: None,
    };
    if include_source {
        let span = body_span(items, g.functions[target].name_span).ok_or_else(|| Error::Other("missing function body span".into()))?;
        let text = map
            .file(span.file)
            .and_then(|f| f.text.get(span.start as usize..span.end as usize))
            .ok_or_else(|| Error::Other("invalid function body span".into()))?;
        // Avoid serializing potentially huge source text when it cannot fit.
        if text.len() <= budget {
            header.body = Some(Excerpt { span, text });
            header.source_state = "included";
        } else {
            header.source_state = "omitted_budget";
        }
    }
    let mut output = prefix(&header)?;
    // Include the actual suffix and trailing newline in the byte budget.
    let reserve = suffix(total - 1).len() + 1;
    if output.len() + first.len() + reserve > budget && header.body.is_some() {
        header.body = None;
        header.source_state = "omitted_budget";
        output = prefix(&header)?;
    }
    if output.len() + first.len() + reserve > budget {
        return Err(Error::Other("context budget is too small for the focus signature".into()));
    }
    output.push_str(&first);
    let mut included = 1;
    for (id, distance) in order.into_iter().skip(1) {
        let next = entry(id, distance)?;
        let reserve = suffix(total - included - 1).len() + 1;
        if output.len() + 1 + next.len() + reserve <= budget {
            output.push(',');
            output.push_str(&next);
            included += 1;
        }
    }
    output.push_str(&suffix(total - included));
    Ok(output)
}
