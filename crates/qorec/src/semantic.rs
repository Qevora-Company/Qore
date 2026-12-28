//! Compact, deterministic semantic analysis for developer tools and models.
//!
//! The call graph is derived from name-resolved HIR, not text matching.

use crate::{check, Error};
use qore_diag::{SourceMap, Span};
use qore_sema::hir::{Arg, Block, Expr, ExprKind, LocalKind, Program, Stmt};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;

pub const GRAPH_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Serialize)]
pub struct Parameter {
    pub name: String,
    pub ty: String,
    pub mode: &'static str,
}

#[derive(Debug, Serialize)]
pub struct FunctionNode {
    pub name: String,
    pub name_span: Span,
    pub params: Vec<Parameter>,
    pub return_type: String,
    /// Indices into Graph::functions, sorted and deduplicated.
    pub calls: Vec<usize>,
}

#[derive(Debug, Serialize)]
pub struct Graph {
    /// Source paths indexed by Span::file.
    pub files: Vec<String>,
    pub entry: usize,
    pub functions: Vec<FunctionNode>,
}

#[derive(Debug, Serialize)]
pub struct Impact {
    pub changed: String,
    pub direct_callers: Vec<String>,
    /// The changed function and all transitive callers, in name order.
    pub affected: Vec<String>,
}

impl Graph {
    /// Build a graph from successfully checked compiler HIR.
    pub fn from_program(program: &Program, map: &SourceMap) -> Self {
        let files = (0..).map_while(|id| map.file(id).map(|f| f.name.clone())).collect();
        let functions = program
            .functions
            .iter()
            .map(|f| {
                let mut calls = BTreeSet::new();
                visit_block(&f.body, &mut calls);
                let params = f.locals[..f.params]
                    .iter()
                    .map(|p| Parameter {
                        name: p.name.clone(),
                        ty: program.type_name(&p.ty),
                        mode: match p.kind {
                            LocalKind::Let | LocalKind::Var => "value",
                            LocalKind::Ref { mutable: false } => "shared",
                            LocalKind::Ref { mutable: true } => "mutable",
                        },
                    })
                    .collect();
                FunctionNode {
                    name: f.name.clone(),
                    name_span: f.span,
                    params,
                    return_type: program.type_name(&f.ret),
                    calls: calls.into_iter().collect(),
                }
            })
            .collect();
        Self { files, entry: program.main, functions }
    }

    /// Conservative function-call impact, including recursive call cycles.
    ///
    /// This does not track types/constants or establish runtime reachability.
    /// Names must be fully qualified (e.g. "math::add").
    pub fn impact(&self, symbol: &str) -> Option<Impact> {
        let target = self.functions.iter().position(|f| f.name == symbol)?;
        let mut reverse = vec![Vec::new(); self.functions.len()];
        for (caller, f) in self.functions.iter().enumerate() {
            for &callee in &f.calls {
                reverse[callee].push(caller);
            }
        }

        let names = |ids: &[usize]| {
            let mut result: Vec<_> = ids.iter().map(|&id| self.functions[id].name.clone()).collect();
            result.sort_unstable();
            result
        };
        let direct_callers = names(&reverse[target]);
        let mut seen = vec![false; self.functions.len()];
        let mut pending = vec![target];
        seen[target] = true;
        let mut affected = Vec::new();
        while let Some(id) = pending.pop() {
            affected.push(id);
            for &caller in &reverse[id] {
                if !seen[caller] {
                    seen[caller] = true;
                    pending.push(caller);
                }
            }
        }
        Some(Impact { changed: symbol.to_string(), direct_callers, affected: names(&affected) })
    }
}

pub fn graph(root: &Path) -> Result<Graph, Error> {
    let (program, map) = check(root)?;
    Ok(Graph::from_program(&program, &map))
}

pub fn graph_json(root: &Path) -> Result<String, Error> {
    let g = graph(root)?;
    serde_json::to_string(&serde_json::json!({"schema": GRAPH_SCHEMA_VERSION, "graph": g})).map_err(|e| Error::Other(e.to_string()))
}

pub fn impact_json(root: &Path, symbol: &str) -> Result<String, Error> {
    let g = graph(root)?;
    let impact = g.impact(symbol).ok_or_else(|| Error::Other(format!("unknown function `{symbol}`")))?;
    serde_json::to_string(&serde_json::json!({"schema": GRAPH_SCHEMA_VERSION, "impact": impact})).map_err(|e| Error::Other(e.to_string()))
}

fn visit_block(block: &Block, calls: &mut BTreeSet<usize>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let(_, e) | Stmt::Expr(e) | Stmt::Return(Some(e)) => visit_expr(e, calls),
            Stmt::Assign { target, value, .. } => {
                visit_expr(target, calls);
                visit_expr(value, calls);
            }
            Stmt::While { cond, body } => {
                visit_expr(cond, calls);
                visit_block(body, calls);
            }
            Stmt::For { start, end, body, .. } => {
                visit_expr(start, calls);
                visit_expr(end, calls);
                visit_block(body, calls);
            }
            Stmt::Loop(body) => visit_block(body, calls),
            Stmt::Break | Stmt::Continue | Stmt::Return(None) => {}
        }
    }
    if let Some(tail) = &block.tail {
        visit_expr(tail, calls);
    }
}

fn visit_expr(expr: &Expr, calls: &mut BTreeSet<usize>) {
    match &expr.kind {
        ExprKind::Call(id, args) => {
            calls.insert(*id);
            for arg in args {
                match arg {
                    Arg::Value(e) | Arg::Ref { place: e, .. } => visit_expr(e, calls),
                }
            }
        }
        ExprKind::Field(base, _) | ExprKind::Repeat(base, _) | ExprKind::Unary(_, base) | ExprKind::Try { value: base, .. } => {
            visit_expr(base, calls);
        }
        ExprKind::Index(left, right) | ExprKind::Binary(_, left, right) => {
            visit_expr(left, calls);
            visit_expr(right, calls);
        }
        ExprKind::StructLit(fields) | ExprKind::Variant(_, fields) => {
            for (_, value) in fields {
                visit_expr(value, calls);
            }
        }
        ExprKind::Array(values) | ExprKind::Builtin(_, values) => {
            for value in values {
                visit_expr(value, calls);
            }
        }
        ExprKind::If { cond, then, otherwise } => {
            visit_expr(cond, calls);
            visit_block(then, calls);
            if let Some(e) = otherwise {
                visit_expr(e, calls);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            visit_expr(scrutinee, calls);
            for arm in arms {
                visit_expr(&arm.body, calls);
            }
        }
        ExprKind::Block(block) => visit_block(block, calls),
        ExprKind::Unit
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Local(_)
        | ExprKind::Move(_) => {}
    }
}
