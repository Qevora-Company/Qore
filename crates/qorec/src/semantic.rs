//! Compact, deterministic semantic analysis for developer tools and models.
//!
//! The call and nominal-type graph is derived from name-resolved HIR, not text matching.

use crate::{check, Error};
use qore_diag::{SourceMap, Span};
use qore_sema::hir::{Arg, Block, Expr, ExprKind, LocalKind, Program, Stmt, Type};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;

pub const GRAPH_SCHEMA_VERSION: u32 = 2;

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
    /// Direct nominal type dependencies (indices into Graph::types).
    pub uses_types: Vec<usize>,
}

#[derive(Debug, Serialize)]
pub struct TypeNode {
    pub name: String,
    pub kind: &'static str,
    pub words: u32,
    /// Nominal types contained in fields (indices into Graph::types).
    pub uses_types: Vec<usize>,
}

#[derive(Debug, Serialize)]
pub struct Graph {
    /// Source paths indexed by Span::file.
    pub files: Vec<String>,
    pub entry: usize,
    pub functions: Vec<FunctionNode>,
    pub types: Vec<TypeNode>,
}

#[derive(Debug, Serialize)]
pub struct Impact {
    pub changed: String,
    pub changed_kind: &'static str,
    pub direct_callers: Vec<String>,
    pub direct_type_users: Vec<String>,
    /// Changed symbol and all transitive dependents, in name order.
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
                let mut edges = Edges::new(program.structs.len());
                for local in &f.locals {
                    edges.ty(&local.ty);
                }
                edges.ty(&f.ret);
                visit_block(&f.body, &mut edges);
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
                    calls: edges.calls.into_iter().collect(),
                    uses_types: edges.types.into_iter().collect(),
                }
            })
            .collect();
        let mut types = Vec::new();
        for def in &program.structs {
            let mut edges = Edges::new(program.structs.len());
            for field in &def.fields {
                edges.ty(&field.ty);
            }
            types.push(TypeNode {
                name: def.name.clone(),
                kind: "struct",
                words: def.words,
                uses_types: edges.types.into_iter().collect(),
            });
        }
        for def in &program.enums {
            let mut edges = Edges::new(program.structs.len());
            for field in def.variants.iter().flat_map(|v| &v.fields) {
                edges.ty(&field.0);
            }
            types.push(TypeNode { name: def.name.clone(), kind: "enum", words: def.words, uses_types: edges.types.into_iter().collect() });
        }
        Self { files, entry: program.main, functions, types }
    }

    /// Conservative call/type impact, including transitive layout dependencies
    /// and recursive call cycles. Constants are folded before HIR; this does
    /// not track them or establish runtime reachability.
    pub fn impact(&self, symbol: &str) -> Option<Impact> {
        let offset = self.functions.len();
        let (target, changed_kind) = if let Some(id) = self.functions.iter().position(|f| f.name == symbol) {
            (id, "function")
        } else {
            let id = self.types.iter().position(|t| t.name == symbol)?;
            (offset + id, self.types[id].kind)
        };
        let mut reverse = vec![Vec::new(); offset + self.types.len()];
        for (caller, f) in self.functions.iter().enumerate() {
            for &callee in &f.calls {
                reverse[callee].push(caller);
            }
            for &ty in &f.uses_types {
                reverse[offset + ty].push(caller);
            }
        }
        for (user, t) in self.types.iter().enumerate() {
            for &ty in &t.uses_types {
                reverse[offset + ty].push(offset + user);
            }
        }

        let names = |ids: &[usize]| {
            let mut result: Vec<_> = ids
                .iter()
                .map(|&id| if id < offset { self.functions[id].name.clone() } else { self.types[id - offset].name.clone() })
                .collect();
            result.sort_unstable();
            result
        };
        let (direct_callers, direct_type_users) =
            if target < offset { (names(&reverse[target]), Vec::new()) } else { (Vec::new(), names(&reverse[target])) };
        let mut seen = vec![false; reverse.len()];
        let mut pending = vec![target];
        seen[target] = true;
        let mut affected = Vec::new();
        while let Some(id) = pending.pop() {
            affected.push(id);
            for &user in &reverse[id] {
                if !seen[user] {
                    seen[user] = true;
                    pending.push(user);
                }
            }
        }
        Some(Impact { changed: symbol.to_string(), changed_kind, direct_callers, direct_type_users, affected: names(&affected) })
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
    let impact = g.impact(symbol).ok_or_else(|| Error::Other(format!("unknown function or type `{symbol}`")))?;
    serde_json::to_string(&serde_json::json!({"schema": GRAPH_SCHEMA_VERSION, "impact": impact})).map_err(|e| Error::Other(e.to_string()))
}

struct Edges {
    structs: usize,
    calls: BTreeSet<usize>,
    types: BTreeSet<usize>,
}

impl Edges {
    fn new(structs: usize) -> Self {
        Self { structs, calls: BTreeSet::new(), types: BTreeSet::new() }
    }

    fn ty(&mut self, ty: &Type) {
        match ty {
            Type::Struct(id) => {
                self.types.insert(*id);
            }
            Type::Enum(id) => {
                self.types.insert(self.structs + id);
            }
            Type::Array(elem, _) | Type::Vec(elem) | Type::Task(elem) => self.ty(elem),
            Type::Fn(f) => {
                f.params.iter().for_each(|p| self.ty(&p.0));
                self.ty(&f.ret);
            }
            _ => {}
        }
    }
}

fn visit_block(block: &Block, edges: &mut Edges) {
    edges.ty(&block.ty);
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let(_, e) | Stmt::Expr(e) | Stmt::Return(Some(e)) => visit_expr(e, edges),
            Stmt::Assign { target, value, .. } => {
                visit_expr(target, edges);
                visit_expr(value, edges);
            }
            Stmt::While { cond, body } => {
                visit_expr(cond, edges);
                visit_block(body, edges);
            }
            Stmt::For { start, end, body, .. } => {
                visit_expr(start, edges);
                visit_expr(end, edges);
                visit_block(body, edges);
            }
            Stmt::Loop(body) => visit_block(body, edges),
            Stmt::Break | Stmt::Continue | Stmt::Return(None) => {}
        }
    }
    if let Some(tail) = &block.tail {
        visit_expr(tail, edges);
    }
}

fn visit_expr(expr: &Expr, edges: &mut Edges) {
    edges.ty(&expr.ty);
    match &expr.kind {
        ExprKind::Call(id, args) | ExprKind::Spawn(id, args) => {
            edges.calls.insert(*id);
            for arg in args {
                match arg {
                    Arg::Value(e) | Arg::Ref { place: e, .. } => visit_expr(e, edges),
                }
            }
        }
        ExprKind::Field(base, _)
        | ExprKind::Take(base)
        | ExprKind::Repeat(base, _)
        | ExprKind::Unary(_, base)
        | ExprKind::Try { value: base, .. } => {
            visit_expr(base, edges);
        }
        ExprKind::Index(left, right) | ExprKind::Binary(_, left, right) => {
            visit_expr(left, edges);
            visit_expr(right, edges);
        }
        ExprKind::StructLit(fields) | ExprKind::Variant(_, fields) => {
            for (_, value) in fields {
                visit_expr(value, edges);
            }
        }
        ExprKind::Array(values) | ExprKind::Builtin(_, values) => {
            for value in values {
                visit_expr(value, edges);
            }
        }
        ExprKind::If { cond, then, otherwise } => {
            visit_expr(cond, edges);
            visit_block(then, edges);
            if let Some(e) = otherwise {
                visit_expr(e, edges);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            visit_expr(scrutinee, edges);
            for arm in arms {
                visit_expr(&arm.body, edges);
            }
        }
        ExprKind::Block(block) => visit_block(block, edges),
        ExprKind::Unit
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Local(_)
        | ExprKind::Move(_) => {}
    }
}
