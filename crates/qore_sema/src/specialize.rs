//! Explicit generic functions lowered to ordinary monomorphic AST functions.
//! Resolve type arguments in the caller, retain the template's lexical scope,
//! and check the resulting functions using the ordinary ownership/type checker.

use crate::consteval::{Consts, Value};
use crate::hir::MAX_TYPE_WORDS;
use crate::items::{Items, SymbolKind, RESERVED};
use qore_diag::{Diagnostic, Span};
use qore_syntax::ast::*;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

const MAX_INSTANCES: usize = 256;
const MAX_TYPE_DEPTH: usize = 16;
const MAX_TYPE_PARAMS: usize = 8;
const MAX_KEY_BYTES: usize = 4096;
const MAX_GENERATED_BYTES: usize = 8 * 1024 * 1024;

type R<T> = Result<T, Diagnostic>;
type Subst = HashMap<String, TypeExpr>;

fn error(span: Span, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("E0250", span, message)
}

fn generic(item: &Item) -> bool {
    matches!(&item.kind, ItemKind::Function(f) if !f.type_params.is_empty())
}

fn contains_templates(items: &[Item]) -> bool {
    items.iter().any(|i| generic(i) || matches!(&i.kind, ItemKind::Module { items: Some(body) } if contains_templates(body)))
}

pub fn expand(root: &[Item]) -> Result<Option<Vec<Item>>, Vec<Diagnostic>> {
    if !contains_templates(root) {
        return Ok(None);
    }
    let mut items = Items::default();
    let mut errors = Vec::new();
    items.collect("", root, &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    for decl in &items.functions {
        let ItemKind::Function(f) = &decl.item.kind else { unreachable!() };
        if f.type_params.is_empty() {
            continue;
        }
        if decl.name == "main" || f.type_params.len() > MAX_TYPE_PARAMS {
            return Err(vec![error(
                decl.item.name.span,
                "main cannot be generic; generic functions support at most eight type parameters",
            )]);
        }
        let mut seen = HashSet::new();
        for param in &f.type_params {
            if RESERVED.contains(&param.name.as_str()) || !seen.insert(&param.name) {
                return Err(vec![error(param.span, "reserved or duplicate type parameter")]);
            }
        }
    }
    let mut expander = Expander {
        items,
        consts: Consts::default(),
        seen: HashSet::new(),
        queue: VecDeque::new(),
        generated: BTreeMap::new(),
        generated_bytes: 0,
    };
    let mut out = root.to_vec();
    expander.rewrite_items("", &mut out).map_err(|d| vec![d])?;
    while let Some((module, mut item, subst)) = expander.queue.pop_front() {
        let ItemKind::Function(f) = &mut item.kind else { unreachable!() };
        expander.function(&module, f, &subst).map_err(|d| vec![d])?;
        expander.generated.entry(module).or_default().push(item);
    }
    attach("", &mut out, &mut expander.generated);
    Ok(Some(out))
}

fn attach(module: &str, items: &mut Vec<Item>, generated: &mut BTreeMap<String, Vec<Item>>) {
    for item in items.iter_mut() {
        if let ItemKind::Module { items: Some(body) } = &mut item.kind {
            attach(&crate::items::qualify(module, &item.name.name), body, generated);
        }
    }
    if let Some(mut instances) = generated.remove(module) {
        items.append(&mut instances);
    }
}

// The empty segment cannot be written by the lexer. Only paths whose original
// visibility has already been checked are made absolute by this pass.
fn absolute(module: &str, name: &str, span: Span) -> Path {
    let mut segments = vec![Ident { name: String::new(), span }];
    if !module.is_empty() {
        segments.extend(module.split("::").map(|s| Ident { name: s.to_string(), span }));
    }
    segments.push(Ident { name: name.to_string(), span });
    Path { segments, span }
}

struct Expander<'a> {
    items: Items<'a>,
    consts: Consts,
    seen: HashSet<(usize, Vec<String>)>,
    queue: VecDeque<(String, Item, Subst)>,
    generated: BTreeMap<String, Vec<Item>>,
    generated_bytes: usize,
}

impl Expander<'_> {
    fn rewrite_items(&mut self, module: &str, items: &mut Vec<Item>) -> R<()> {
        items.retain(|i| !generic(i));
        for item in items {
            match &mut item.kind {
                ItemKind::Function(f) => self.function(module, f, &Subst::new())?,
                ItemKind::Module { items: Some(body) } => self.rewrite_items(&crate::items::qualify(module, &item.name.name), body)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn function(&mut self, module: &str, f: &mut Function, subst: &Subst) -> R<()> {
        for p in &mut f.params {
            substitute(&mut p.ty, subst);
        }
        if let Some(t) = &mut f.ret {
            substitute(t, subst);
        }
        self.block(module, &mut f.body, subst)
    }

    // Normalize concrete type arguments at their call site and evaluate array
    // lengths there. Equivalent array-length expressions share a specialization.
    fn concrete(&mut self, module: &str, t: &TypeExpr, depth: usize) -> R<(TypeExpr, String)> {
        if depth > MAX_TYPE_DEPTH {
            return Err(error(t.span(), "generic type argument nesting limit exceeded"));
        }
        match t {
            TypeExpr::Path(p) => {
                if let [only] = p.segments.as_slice() {
                    if matches!(only.name.as_str(), "int" | "float" | "bool" | "str" | "text") {
                        return Ok((t.clone(), only.name.clone()));
                    }
                }
                let decl = match self.items.resolve(module, &p.segments)? {
                    Some(SymbolKind::Struct(id)) => &self.items.structs[id],
                    Some(SymbolKind::Enum(id)) => &self.items.enums[id],
                    _ => return Err(error(p.span, format!("unknown generic type argument `{}`", p.text()))),
                };
                Ok((TypeExpr::Path(absolute(&decl.module, &decl.item.name.name, p.span)), decl.name.clone()))
            }
            TypeExpr::Array { elem, len, span } => {
                let (elem, key) = self.concrete(module, elem, depth + 1)?;
                let n = match self.consts.eval(&self.items, module, len)? {
                    Value::Int(n) if (0..=i64::from(MAX_TYPE_WORDS)).contains(&n) => n as u64,
                    _ => return Err(error(len.span, "generic array length outside supported range")),
                };
                let len = Box::new(Expr { kind: ExprKind::Int(n), span: len.span });
                Ok((TypeExpr::Array { elem: Box::new(elem), len, span: *span }, format!("[{key};{n}]")))
            }
            TypeExpr::Vec { elem, span } => {
                let (elem, key) = self.concrete(module, elem, depth + 1)?;
                Ok((TypeExpr::Vec { elem: Box::new(elem), span: *span }, format!("vec[{key}]")))
            }
            TypeExpr::Ref { .. } => Err(error(t.span(), "reference type arguments are not supported; use a reference to a type parameter")),
        }
    }

    fn call(&mut self, module: &str, callee: &mut Path, type_args: &mut Vec<TypeExpr>, subst: &Subst) -> R<()> {
        let Some(SymbolKind::Function(id)) = self.items.resolve(module, &callee.segments)? else {
            if type_args.is_empty() {
                return Ok(());
            }
            return Err(error(callee.span, "type arguments require a generic function"));
        };
        let decl = &self.items.functions[id];
        let template = decl.item;
        let ItemKind::Function(f) = &template.kind else { unreachable!() };
        if f.type_params.is_empty() && type_args.is_empty() {
            return Ok(());
        }
        if f.type_params.len() != type_args.len() || type_args.is_empty() {
            return Err(error(callee.span, format!("`{}` needs {} explicit type argument(s)", decl.name, f.type_params.len())));
        }
        let owner = decl.module.clone();
        let mut bindings = Subst::new();
        let mut keys = Vec::new();
        for (param, mut ty) in f.type_params.iter().zip(std::mem::take(type_args)) {
            substitute(&mut ty, subst);
            let (ty, key) = self.concrete(module, &ty, 0)?;
            bindings.insert(param.name.clone(), ty);
            keys.push(key);
        }
        let name = format!("{}[{}]", template.name.name, keys.join(","));
        if name.len() > MAX_KEY_BYTES {
            return Err(error(callee.span, "generic specialization name exceeds size limit"));
        }
        if self.seen.insert((id, keys)) {
            if self.seen.len() > MAX_INSTANCES {
                return Err(error(callee.span, "generic specialization limit exceeded"));
            }
            self.generated_bytes = self.generated_bytes.saturating_add(f.body.span.end.saturating_sub(template.name.span.start) as usize);
            if self.generated_bytes > MAX_GENERATED_BYTES {
                return Err(error(callee.span, "generic expansion exceeds source-size budget"));
            }
            let mut item = template.clone();
            item.name.name = name.clone();
            let ItemKind::Function(f) = &mut item.kind else { unreachable!() };
            f.type_params.clear();
            self.queue.push_back((owner.clone(), item, bindings));
        }
        *callee = absolute(&owner, &name, callee.span);
        Ok(())
    }

    fn block(&mut self, module: &str, block: &mut Block, subst: &Subst) -> R<()> {
        for s in &mut block.stmts {
            match &mut s.kind {
                StmtKind::Let { ty, init, .. } => {
                    if let Some(t) = ty {
                        substitute(t, subst);
                    }
                    self.expr(module, init, subst)?;
                }
                StmtKind::Assign { target, value, .. } => {
                    self.expr(module, target, subst)?;
                    self.expr(module, value, subst)?;
                }
                StmtKind::Expr(e) | StmtKind::Return(Some(e)) => self.expr(module, e, subst)?,
                StmtKind::While { cond, body } => {
                    self.expr(module, cond, subst)?;
                    self.block(module, body, subst)?;
                }
                StmtKind::For { start, end, body, .. } => {
                    self.expr(module, start, subst)?;
                    self.expr(module, end, subst)?;
                    self.block(module, body, subst)?;
                }
                StmtKind::Loop { body } => self.block(module, body, subst)?,
                StmtKind::Break | StmtKind::Continue | StmtKind::Return(None) => {}
            }
        }
        if let Some(tail) = &mut block.tail {
            self.expr(module, tail, subst)?;
        }
        Ok(())
    }

    fn expr(&mut self, module: &str, e: &mut Expr, subst: &Subst) -> R<()> {
        match &mut e.kind {
            ExprKind::Call { callee, type_args, args } => {
                self.call(module, callee, type_args, subst)?;
                for arg in args {
                    self.expr(module, arg, subst)?;
                }
            }
            ExprKind::Unary(_, a) | ExprKind::Field(a, _) | ExprKind::Borrow { expr: a, .. } | ExprKind::Try(a) => {
                self.expr(module, a, subst)?;
            }
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::Repeat { value: a, len: b } => {
                self.expr(module, a, subst)?;
                self.expr(module, b, subst)?;
            }
            ExprKind::Struct { fields, .. } => {
                for (_, v) in fields {
                    self.expr(module, v, subst)?;
                }
            }
            ExprKind::Array(values) => {
                for v in values {
                    self.expr(module, v, subst)?;
                }
            }
            ExprKind::If { cond, then, otherwise } => {
                self.expr(module, cond, subst)?;
                self.block(module, then, subst)?;
                if let Some(b) = otherwise {
                    self.expr(module, b, subst)?;
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(module, scrutinee, subst)?;
                for arm in arms {
                    self.expr(module, &mut arm.body, subst)?;
                }
            }
            ExprKind::Block(b) => self.block(module, b, subst)?,
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Path(_) => {}
        }
        Ok(())
    }
}

fn substitute(ty: &mut TypeExpr, subst: &Subst) {
    match ty {
        TypeExpr::Path(p) => {
            if let [only] = p.segments.as_slice() {
                if let Some(t) = subst.get(&only.name) {
                    *ty = t.clone();
                }
            }
        }
        TypeExpr::Array { elem, .. } | TypeExpr::Vec { elem, .. } | TypeExpr::Ref { inner: elem, .. } => substitute(elem, subst),
    }
}
