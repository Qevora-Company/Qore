//! Generic functions and aggregates lowered to ordinary monomorphic AST items.
//! Resolve type arguments in the caller, retain the template's lexical scope,
//! and check the resulting functions using the ordinary ownership/type checker.

use crate::consteval::{Consts, Value};
use crate::hir::MAX_TYPE_WORDS;
use crate::items::{Items, SymbolKind, RESERVED};
use qore_diag::{Diagnostic, Span};
use qore_syntax::ast::*;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

const MAX_INSTANCES: usize = 1024;
const MAX_TYPE_DEPTH: usize = 16;
const MAX_TYPE_PARAMS: usize = 8;
const MAX_KEY_BYTES: usize = 4096;
const MAX_GENERATED_BYTES: usize = 8 * 1024 * 1024;

type R<T> = Result<T, Diagnostic>;
type Subst = HashMap<String, TypeExpr>;

/// Type arguments worked out by the checker for a use that does not write
/// them: the function containing the use, the use, and its type arguments.
pub type Inferred = HashMap<(String, Span), Vec<TypeExpr>>;

/// What a generated item was made from.
pub struct Instance {
    /// Qualified name of the generic item.
    pub template: String,
    pub args: Vec<TypeExpr>,
}

pub struct Expansion {
    pub items: Vec<Item>,
    pub instances: HashMap<String, Instance>,
}

fn error(span: Span, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("E0250", span, message)
}

fn params(item: &Item) -> &[Ident] {
    match &item.kind {
        ItemKind::Function(f) => &f.type_params,
        ItemKind::Struct { type_params, .. } | ItemKind::Enum { type_params, .. } => type_params,
        _ => &[],
    }
}

pub fn generic(item: &Item) -> bool {
    !params(item).is_empty()
}

fn contains_templates(items: &[Item]) -> bool {
    items.iter().any(|i| generic(i) || matches!(&i.kind, ItemKind::Module { items: Some(body) } if contains_templates(body)))
}

pub fn expand(root: &[Item], inferred: &Inferred) -> Result<Option<Expansion>, Vec<Diagnostic>> {
    if !contains_templates(root) {
        return Ok(None);
    }
    let mut items = Items::default();
    let mut errors = Vec::new();
    items.collect("", root, &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    for decl in items.functions.iter().chain(&items.structs).chain(&items.enums) {
        let type_params = params(decl.item);
        if type_params.is_empty() {
            continue;
        }
        if (decl.name == "main" && matches!(&decl.item.kind, ItemKind::Function(_))) || type_params.len() > MAX_TYPE_PARAMS {
            return Err(vec![error(
                decl.item.name.span,
                "main cannot be generic; generic declarations support at most eight type parameters",
            )]);
        }
        let mut seen = HashSet::new();
        for param in type_params {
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
        inferred,
        current: String::new(),
        instances: HashMap::new(),
    };
    let mut out = root.to_vec();
    expander.rewrite_items("", &mut out).map_err(|d| vec![d])?;
    while let Some((module, mut item, subst)) = expander.queue.pop_front() {
        expander.rewrite_item(&module, &mut item, &subst).map_err(|d| vec![d])?;
        expander.generated.entry(module).or_default().push(item);
    }
    attach("", &mut out, &mut expander.generated);
    Ok(Some(Expansion { items: out, instances: expander.instances }))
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
pub fn absolute(module: &str, name: &str, span: Span) -> Path {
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
    seen: HashSet<String>,
    queue: VecDeque<(String, Item, Subst)>,
    generated: BTreeMap<String, Vec<Item>>,
    generated_bytes: usize,
    inferred: &'a Inferred,
    /// The function being rewritten.
    current: String,
    instances: HashMap<String, Instance>,
}

impl<'a> Expander<'a> {
    fn rewrite_items(&mut self, module: &str, items: &mut Vec<Item>) -> R<()> {
        items.retain(|i| !generic(i));
        for item in items {
            self.rewrite_item(module, item, &Subst::new())?;
        }
        Ok(())
    }

    fn rewrite_item(&mut self, module: &str, item: &mut Item, subst: &Subst) -> R<()> {
        match &mut item.kind {
            ItemKind::Function(f) => {
                self.current = crate::items::qualify(module, &item.name.name);
                for p in &mut f.params {
                    self.rewrite_type(module, &mut p.ty, subst)?;
                }
                if let Some(t) = &mut f.ret {
                    self.rewrite_type(module, t, subst)?;
                }
                self.block(module, &mut f.body, subst)?;
            }
            ItemKind::Struct { fields, .. } => {
                for f in fields {
                    self.rewrite_type(module, &mut f.ty, subst)?;
                }
            }
            ItemKind::Enum { variants, .. } => {
                for v in variants {
                    for t in &mut v.fields {
                        self.rewrite_type(module, t, subst)?;
                    }
                }
            }
            ItemKind::Const { ty, value } => {
                self.rewrite_type(module, ty, subst)?;
                self.expr(module, value, subst)?;
            }
            ItemKind::Module { items: Some(body) } => self.rewrite_items(&crate::items::qualify(module, &item.name.name), body)?,
            ItemKind::Module { items: None } => {}
        }
        Ok(())
    }

    fn rewrite_type(&mut self, module: &str, ty: &mut TypeExpr, subst: &Subst) -> R<()> {
        substitute(ty, subst);
        self.normalize_type(module, ty)
    }

    fn normalize_type(&mut self, module: &str, ty: &mut TypeExpr) -> R<()> {
        match ty {
            TypeExpr::Fn { params, ret, .. } => {
                for t in params.iter_mut().chain(ret.as_deref_mut()) {
                    self.normalize_type(module, t)?;
                }
            }
            TypeExpr::Apply { .. } => *ty = self.concrete(module, ty, 0)?.0,
            TypeExpr::Array { elem, .. } | TypeExpr::Vec { elem, .. } | TypeExpr::Task { elem, .. } | TypeExpr::Ref { inner: elem, .. } => {
                self.normalize_type(module, elem)?
            }
            TypeExpr::Path(_) => {}
        }
        Ok(())
    }

    // Normalize concrete type arguments at their call site and evaluate array
    // lengths there. Equivalent array-length expressions share a specialization.
    fn concrete(&mut self, module: &str, t: &TypeExpr, depth: usize) -> R<(TypeExpr, String)> {
        if depth > MAX_TYPE_DEPTH {
            return Err(error(t.span(), "generic type argument nesting limit exceeded"));
        }
        match t {
            TypeExpr::Path(p) => {
                if p.segments.first().is_some_and(|seg| seg.name.is_empty()) && self.seen.contains(&p.text()) {
                    return Ok((t.clone(), p.text()));
                }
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
                if generic(decl.item) {
                    return Err(error(p.span, "generic type requires explicit arguments"));
                }
                Ok((TypeExpr::Path(absolute(&decl.module, &decl.item.name.name, p.span)), decl.name.clone()))
            }
            TypeExpr::Apply { path, args, .. } => {
                let symbol = self.items.resolve(module, &path.segments)?;
                let (template, owner) = match symbol {
                    Some(SymbolKind::Struct(id)) => (self.items.structs[id].item, self.items.structs[id].module.clone()),
                    Some(SymbolKind::Enum(id)) => (self.items.enums[id].item, self.items.enums[id].module.clone()),
                    _ => return Err(error(path.span, "type arguments require a generic struct or enum")),
                };
                let (path, key) = self.instantiate(module, template, &owner, args.clone(), &Subst::new(), depth + 1, path.span)?;
                Ok((TypeExpr::Path(path), key))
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
            TypeExpr::Task { elem, span } => {
                let (elem, key) = self.concrete(module, elem, depth + 1)?;
                Ok((TypeExpr::Task { elem: Box::new(elem), span: *span }, format!("task[{key}]")))
            }
            TypeExpr::Fn { params, ret, span } => {
                let mut out = Vec::new();
                let mut keys = Vec::new();
                for p in params {
                    // A function value can take references.
                    let (inner, mark) = match p {
                        TypeExpr::Ref { inner, mutable, .. } => (inner.as_ref(), if *mutable { "&mut " } else { "&" }),
                        _ => (p, ""),
                    };
                    let (ty, key) = self.concrete(module, inner, depth + 1)?;
                    keys.push(format!("{mark}{key}"));
                    out.push(match p {
                        TypeExpr::Ref { mutable, span, .. } => TypeExpr::Ref { mutable: *mutable, inner: Box::new(ty), span: *span },
                        _ => ty,
                    });
                }
                let mut key = format!("fn({})", keys.join(","));
                let ret = match ret {
                    Some(t) => {
                        let (ty, of) = self.concrete(module, t, depth + 1)?;
                        key.push_str(&format!("->{of}"));
                        Some(Box::new(ty))
                    }
                    None => None,
                };
                Ok((TypeExpr::Fn { params: out, ret, span: *span }, key))
            }
            TypeExpr::Ref { .. } => Err(error(t.span(), "reference type arguments are not supported; use a reference to a type parameter")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn instantiate(
        &mut self,
        module: &str,
        template: &Item,
        owner: &str,
        args: Vec<TypeExpr>,
        subst: &Subst,
        depth: usize,
        span: Span,
    ) -> R<(Path, String)> {
        let type_params = params(template);
        if type_params.len() != args.len() || args.is_empty() {
            return Err(error(span, format!("`{}` needs {} explicit type argument(s)", template.name.name, type_params.len())));
        }
        let mut bindings = Subst::new();
        let mut keys = Vec::new();
        let mut concrete = Vec::new();
        for (param, mut ty) in type_params.iter().zip(args) {
            substitute(&mut ty, subst);
            let (ty, key) = self.concrete(module, &ty, depth)?;
            bindings.insert(param.name.clone(), ty.clone());
            concrete.push(ty);
            keys.push(key);
        }
        let name = format!("{}[{}]", template.name.name, keys.join(","));
        let key = crate::items::qualify(owner, &name);
        if key.len() > MAX_KEY_BYTES {
            return Err(error(span, "generic specialization name exceeds size limit"));
        }
        if self.seen.insert(key.clone()) {
            if self.seen.len() > MAX_INSTANCES {
                return Err(error(span, "generic specialization limit exceeded"));
            }
            let end = match &template.kind {
                ItemKind::Function(f) => f.body.span.end,
                ItemKind::Struct { fields, .. } => fields.last().map_or(template.name.span.end, |f| f.ty.span().end),
                ItemKind::Enum { variants, .. } => {
                    variants.last().map_or(template.name.span.end, |v| v.fields.last().map_or(v.name.span.end, |t| t.span().end))
                }
                _ => unreachable!(),
            };
            self.generated_bytes = self.generated_bytes.saturating_add(end.saturating_sub(template.name.span.start) as usize);
            if self.generated_bytes > MAX_GENERATED_BYTES {
                return Err(error(span, "generic expansion exceeds source-size budget"));
            }
            let instance = Instance { template: crate::items::qualify(owner, &template.name.name), args: concrete };
            self.instances.insert(key.clone(), instance);
            let mut item = template.clone();
            item.name.name = name.clone();
            match &mut item.kind {
                ItemKind::Function(f) => f.type_params.clear(),
                ItemKind::Struct { type_params, .. } | ItemKind::Enum { type_params, .. } => type_params.clear(),
                _ => unreachable!(),
            }
            self.queue.push_back((owner.to_string(), item, bindings));
        }
        Ok((absolute(owner, &name, span), key))
    }

    fn variant_path(&mut self, module: &str, path: &mut Path, type_args: &mut Vec<TypeExpr>, subst: &Subst) -> R<()> {
        let Some((variant, prefix)) = path.segments.split_last() else { unreachable!() };
        let Some(SymbolKind::Enum(id)) = self.items.resolve(module, prefix)? else {
            return Err(error(path.span, "type arguments require a generic enum variant"));
        };
        let variant = variant.clone();
        let decl = &self.items.enums[id];
        let (template, owner) = (decl.item, decl.module.clone());
        let (mut specialized, _) = self.instantiate(module, template, &owner, std::mem::take(type_args), subst, 0, path.span)?;
        specialized.segments.push(variant);
        *path = specialized;
        Ok(())
    }

    fn call(&mut self, module: &str, callee: &mut Path, type_args: &mut Vec<TypeExpr>, subst: &Subst) -> R<()> {
        if let Some(SymbolKind::Function(id)) = self.items.resolve(module, &callee.segments)? {
            let decl = &self.items.functions[id];
            let (template, owner) = (decl.item, decl.module.clone());
            if !self.complete(module, callee.span, params(template).len(), type_args, subst)? {
                return Ok(());
            }
            *callee = self.instantiate(module, template, &owner, std::mem::take(type_args), subst, 0, callee.span)?.0;
        } else {
            self.variant(module, callee, type_args, subst)?;
        }
        Ok(())
    }

    fn known(&self, span: Span) -> Option<&'a Vec<TypeExpr>> {
        if self.inferred.is_empty() {
            return None;
        }
        self.inferred.get(&(self.current.clone(), span))
    }

    /// Fill in type arguments that the checker worked out. False means that
    /// there are none, or that the checker has yet to work them out.
    fn complete(&mut self, module: &str, span: Span, needed: usize, type_args: &mut Vec<TypeExpr>, subst: &Subst) -> R<bool> {
        if !type_args.is_empty() && type_args.len() >= needed {
            return Ok(true);
        }
        if let Some(args) = self.known(span) {
            type_args.clone_from(args);
            return Ok(true);
        }
        for t in type_args.iter_mut() {
            self.rewrite_type(module, t, subst)?;
        }
        Ok(false)
    }

    fn variant(&mut self, module: &str, path: &mut Path, type_args: &mut Vec<TypeExpr>, subst: &Subst) -> R<()> {
        if let Some(args) = self.known(path.span).filter(|_| type_args.is_empty()) {
            type_args.clone_from(args);
        }
        if !type_args.is_empty() {
            self.variant_path(module, path, type_args, subst)?;
        }
        Ok(())
    }

    fn pattern(&mut self, module: &str, p: &mut Pattern, subst: &Subst) -> R<()> {
        if let PatternKind::Variant { path, type_args, fields } = &mut p.kind {
            if !type_args.is_empty() {
                self.variant_path(module, path, type_args, subst)?;
            }
            for f in fields {
                self.pattern(module, f, subst)?;
            }
        }
        Ok(())
    }

    fn block(&mut self, module: &str, block: &mut Block, subst: &Subst) -> R<()> {
        for s in &mut block.stmts {
            match &mut s.kind {
                StmtKind::Let { ty, init, .. } => {
                    if let Some(t) = ty {
                        self.rewrite_type(module, t, subst)?;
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
                StmtKind::ForEach { iter, body, .. } => {
                    self.expr(module, iter, subst)?;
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
            ExprKind::Unary(_, a) | ExprKind::Field(a, _) | ExprKind::Borrow { expr: a, .. } | ExprKind::Try(a) | ExprKind::Spawn(a) => {
                self.expr(module, a, subst)?;
            }
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::Repeat { value: a, len: b } => {
                self.expr(module, a, subst)?;
                self.expr(module, b, subst)?;
            }
            ExprKind::Method { receiver, name, args, target } => {
                if let Some(type_args) = self.known(name.span) {
                    // The last type argument names the method itself.
                    let Some((TypeExpr::Path(method), type_args)) = type_args.split_last() else { unreachable!() };
                    let (mut method, mut type_args) = (method.clone(), type_args.to_vec());
                    self.call(module, &mut method, &mut type_args, subst)?;
                    *target = Some(method);
                }
                self.expr(module, receiver, subst)?;
                for arg in args {
                    self.expr(module, arg, subst)?;
                }
            }
            ExprKind::Template(parts) => {
                for part in parts {
                    if let TemplatePart::Value { expr, .. } = part {
                        self.expr(module, expr, subst)?;
                    }
                }
            }
            ExprKind::Path(path) => self.variant(module, path, &mut Vec::new(), subst)?,
            ExprKind::Struct { path, type_args, fields } => {
                let id = match self.items.resolve(module, &path.segments)? {
                    Some(SymbolKind::Struct(id)) => Some(id),
                    _ if !type_args.is_empty() => return Err(error(path.span, "type arguments require a generic struct")),
                    _ => None,
                };
                let needed = id.map_or(0, |id| params(self.items.structs[id].item).len());
                if let (Some(id), true) = (id, self.complete(module, path.span, needed, type_args, subst)?) {
                    let decl = &self.items.structs[id];
                    let (template, owner) = (decl.item, decl.module.clone());
                    *path = self.instantiate(module, template, &owner, std::mem::take(type_args), subst, 0, path.span)?.0;
                }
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
                    self.pattern(module, &mut arm.pattern, subst)?;
                    self.expr(module, &mut arm.body, subst)?;
                }
            }
            ExprKind::Block(b) => self.block(module, b, subst)?,
            ExprKind::Closure(c) => {
                for t in c.params.iter_mut().filter_map(|p| p.1.as_mut()).chain(&mut c.ret) {
                    self.rewrite_type(module, t, subst)?;
                }
                self.expr(module, &mut c.body, subst)?;
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => {}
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
        TypeExpr::Array { elem, .. } | TypeExpr::Vec { elem, .. } | TypeExpr::Task { elem, .. } | TypeExpr::Ref { inner: elem, .. } => {
            substitute(elem, subst)
        }
        TypeExpr::Apply { args, .. } => {
            for t in args {
                substitute(t, subst);
            }
        }
        TypeExpr::Fn { params, ret, .. } => {
            for t in params.iter_mut().chain(ret.as_deref_mut()) {
                substitute(t, subst);
            }
        }
    }
}
