//! Type checking with local inference, producing HIR.

use crate::consteval::{Consts, Value};
use crate::hir::*;
use crate::items::{self, Items, SymbolKind, RESERVED};
use crate::library::{self, Lib};
use crate::specialize::{Inferred, Instance};
use qore_diag::{closest, Diagnostic, Span};
use qore_syntax::ast::{self, BinOp, UnOp};
use std::collections::{HashMap, HashSet};

mod closure;
mod generic;
mod method;
mod show;

/// Why checking did not produce a program.
pub enum Failure {
    Errors(Vec<Diagnostic>),
    /// Some uses of generic items did not write their type arguments. Expand
    /// the program again with these and check the result.
    Inferred(Inferred),
}

struct Signature {
    params: Vec<(Type, LocalKind)>,
    ret: Type,
}

struct Checker<'a> {
    items: Items<'a>,
    consts: Consts,
    program: Program,
    signatures: Vec<Signature>,
    errors: Vec<Diagnostic>,
    /// The program as written, with its generic items.
    templates: &'a Items<'a>,
    /// Generic types that exist so far: their type, template and arguments.
    instances: Vec<(Type, String, Vec<Type>)>,
    requests: Inferred,
    // Per-function state.
    function: String,
    module: String,
    /// The `let` keyword of each local declared with one.
    declared_at: HashMap<usize, Span>,
    locals: Vec<Local>,
    scopes: Vec<HashMap<String, usize>>,
    ret: Type,
    /// One entry per enclosing loop: whether it has a `break`.
    loops: Vec<bool>,
    /// The functions around the closure being checked, outermost first.
    frames: Vec<closure::Frame>,
    /// What the closure being checked captured.
    captures: Vec<closure::Capture>,
    /// Set in a closure whose result is not known yet.
    open_ret: bool,
    /// Closures, and one function for each type of them that calls the right
    /// one. They follow the functions of the program.
    extra: Vec<closure::Extra>,
    /// Divisions of two `int`s: the whole, the left and the right side.
    divisions: Vec<[Span; 3]>,
}

pub fn check_program<'a>(
    root: &'a [ast::Item],
    templates: &'a Items<'a>,
    instances: Option<&HashMap<String, Instance>>,
) -> Result<Program, Failure> {
    let mut errors = Vec::new();
    let mut items = Items::default();
    items.collect("", root, &mut errors);
    let mut c = Checker {
        items,
        consts: Consts::default(),
        program: Program { structs: Vec::new(), enums: Vec::new(), functions: Vec::new(), main: 0 },
        signatures: Vec::new(),
        errors,
        templates,
        instances: Vec::new(),
        requests: Inferred::new(),
        function: String::new(),
        module: String::new(),
        declared_at: HashMap::new(),
        locals: Vec::new(),
        scopes: Vec::new(),
        ret: Type::Unit,
        loops: Vec::new(),
        frames: Vec::new(),
        captures: Vec::new(),
        open_ret: false,
        extra: Vec::new(),
        divisions: Vec::new(),
    };
    c.types();
    if !c.errors.is_empty() {
        return Err(Failure::Errors(c.errors));
    }
    if let Some(instances) = instances {
        c.generic_types(instances);
    }
    c.constants();
    c.signatures();
    if !c.errors.is_empty() {
        return Err(Failure::Errors(c.errors));
    }
    for id in 0..c.items.functions.len() {
        let f = c.function(id);
        c.program.functions.push(f);
    }
    c.finish_closures();
    // Code that depends on these is not checked properly yet, so its errors
    // may be wrong. They come back once the types are known if they are real.
    if !c.requests.is_empty() {
        return Err(Failure::Inferred(c.requests));
    }
    match c.items.symbols.get("main").map(|s| s.kind) {
        Some(SymbolKind::Function(id)) => {
            let sig = &c.signatures[id];
            if !sig.params.is_empty() || !matches!(sig.ret, Type::Unit | Type::Int) {
                c.errors.push(Diagnostic::new(
                    "E0207",
                    c.items.functions[id].item.name.span,
                    "`main` must take no parameters and return nothing or `int`",
                ));
            }
            c.program.main = id;
        }
        _ => {
            let error = Diagnostic::new("E0208", Span::default(), "no `fn main` in the root module");
            // A function without parameters whose name is close, such as `mian`.
            let near = c.items.functions.iter().map(|f| f.item).find(|item| {
                let plain = matches!(&item.kind, ast::ItemKind::Function(f) if f.params.is_empty());
                plain && closest(&item.name.name, ["main"]).is_some()
            });
            c.errors.push(match near {
                Some(item) => Diagnostic { span: item.name.span, ..error }.did_you_mean(item.name.span, Some("main")),
                None => error,
            });
        }
    }
    if c.errors.is_empty() {
        Ok(c.program)
    } else {
        Err(Failure::Errors(c.errors))
    }
}

fn compatible(expected: &Type, actual: &Type) -> bool {
    expected == actual || matches!(actual, Type::Never | Type::Error) || *expected == Type::Error
}

/// Suggest `function(..)` around the code that `d` points at.
fn wrap(d: Diagnostic, message: &str, function: &str) -> Diagnostic {
    let (before, after) = (Span { end: d.span.start, ..d.span }, Span { start: d.span.end, ..d.span });
    d.with_fix(message, vec![(before, format!("{function}(")), (after, ")".into())])
}

/// Arguments of a heap operation besides its receiver.
fn operand_count(b: Builtin) -> usize {
    match b {
        Builtin::VecPop | Builtin::HeapClear | Builtin::HeapCapacity => 0,
        Builtin::VecSet => 2,
        _ => 1,
    }
}

fn is_place(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Local(_) => true,
        ExprKind::Field(base, _) | ExprKind::Index(base, _) => is_place(base),
        _ => false,
    }
}

/// The local a place is part of.
pub fn root_local(e: &Expr) -> Option<usize> {
    match &e.kind {
        ExprKind::Local(id) | ExprKind::Move(id) => Some(*id),
        ExprKind::Field(base, _) | ExprKind::Index(base, _) => root_local(base),
        _ => None,
    }
}

impl<'a> Checker<'a> {
    fn error(&mut self, code: &'static str, span: Span, message: impl Into<String>) -> Expr {
        self.errors.push(Diagnostic::new(code, span, message));
        Expr { ty: Type::Error, span, kind: ExprKind::Unit }
    }

    fn report(&mut self, d: Diagnostic) -> Expr {
        let span = d.span;
        self.errors.push(d);
        Expr { ty: Type::Error, span, kind: ExprKind::Unit }
    }

    fn name(&self, ty: &Type) -> String {
        self.program.type_name(ty)
    }

    fn expect_type(&mut self, expected: &Type, actual: &Type, span: Span) {
        if !compatible(expected, actual) {
            let m = format!("expected `{}`, found `{}`", self.name(expected), self.name(actual));
            let d = Diagnostic::new("E0210", span, m);
            self.errors.push(match (expected, actual) {
                (Type::Float, Type::Int) => self.to_float(d),
                (Type::Text, Type::Str) => wrap(d, "make a `text` from it", "text_new"),
                (Type::Int, Type::Float) => d.with_note("`int(x)` drops the part after the point"),
                (Type::Str, Type::Text) => d.with_note("`str` is fixed text from the source; take a `&text` to accept built text"),
                _ => d,
            });
        }
    }

    /// Suggest a conversion that keeps the digits after the point: both sides
    /// of a division, not its result.
    fn to_float(&self, d: Diagnostic) -> Diagnostic {
        let inside = |s: &Span| s.file == d.span.file && s.start >= d.span.start && s.end <= d.span.end;
        if let Some([_, l, r]) = self.divisions.iter().find(|[whole, ..]| *whole == d.span) {
            let around = |s: &Span| [(Span { end: s.start, ..*s }, "float(".to_string()), (Span { start: s.end, ..*s }, ")".to_string())];
            let edits = around(l).into_iter().chain(around(r)).collect();
            return d.with_fix("dividing two `int`s drops the part after the point; convert both sides with `float`", edits);
        }
        if self.divisions.iter().any(|[whole, ..]| inside(whole)) {
            return d.with_note("dividing two `int`s drops the part after the point; convert the values with `float` before dividing");
        }
        wrap(d, "convert it with `float`", "float")
    }

    // ----- declarations -----

    fn resolve_type(&mut self, module: &str, t: &ast::TypeExpr) -> Type {
        match t {
            ast::TypeExpr::Path(p) => {
                if let [only] = p.segments.as_slice() {
                    match only.name.as_str() {
                        "int" => return Type::Int,
                        "float" => return Type::Float,
                        "bool" => return Type::Bool,
                        "str" => return Type::Str,
                        "text" => return Type::Text,
                        _ => {}
                    }
                }
                if let Some(names) = self.type_params(module, p) {
                    let m = format!("`{0}` is generic; write its types, as in `{0}[{1}]`", p.text(), names.join(", "));
                    self.error("E0250", p.span, m);
                    return Type::Error;
                }
                match self.items.resolve(module, &p.segments) {
                    Ok(Some(SymbolKind::Struct(id))) => Type::Struct(id),
                    Ok(Some(SymbolKind::Enum(id))) => Type::Enum(id),
                    Ok(_) => {
                        let d = Diagnostic::new("E0211", p.span, format!("unknown type `{}`", p.text()));
                        let d = d.did_you_mean(p.span, self.similar_type(module, p).as_deref());
                        self.errors.push(d);
                        Type::Error
                    }
                    Err(d) => {
                        self.report(d);
                        Type::Error
                    }
                }
            }
            ast::TypeExpr::Apply { span, .. } => {
                self.error("E0250", *span, "type arguments require a generic struct or enum");
                Type::Error
            }
            ast::TypeExpr::Vec { elem, span } => {
                let elem = self.resolve_type(module, elem);
                if elem.is_heap() {
                    self.error("E0260", *span, "a `vec` cannot hold `vec` or `text` yet");
                    return Type::Error;
                }
                Type::Vec(Box::new(elem))
            }
            ast::TypeExpr::Task { elem, .. } => match self.resolve_type(module, elem) {
                Type::Error => Type::Error,
                elem => Type::Task(Box::new(elem)),
            },
            ast::TypeExpr::Fn { params, ret, .. } => {
                let mut out = Vec::new();
                for p in params {
                    let by = generic::by_reference(p);
                    let ty = self.resolve_type(module, if let ast::TypeExpr::Ref { inner, .. } = p { inner } else { p });
                    out.push((ty, by));
                }
                let ret = ret.as_ref().map_or(Type::Unit, |t| self.resolve_type(module, t));
                if ret == Type::Error || out.iter().any(|p| p.0 == Type::Error) {
                    return Type::Error;
                }
                Type::function(out, ret)
            }
            ast::TypeExpr::Array { elem, len, .. } => {
                let elem = self.resolve_type(module, elem);
                if elem.is_heap() {
                    self.error("E0260", t.span(), "heap owners cannot be stored in arrays");
                    return Type::Error;
                }
                let n = match self.consts.eval(&self.items, module, len) {
                    Ok(Value::Int(n)) if (0..=i64::from(MAX_TYPE_WORDS)).contains(&n) => n as u32,
                    Ok(_) => {
                        self.error("E0212", len.span, format!("array length must be an integer from 0 to {MAX_TYPE_WORDS}"));
                        0
                    }
                    Err(d) => {
                        self.report(d);
                        0
                    }
                };
                Type::Array(Box::new(elem), n)
            }
            ast::TypeExpr::Ref { span, .. } => {
                self.errors.push(
                    Diagnostic::new("E0213", *span, "references are only allowed as parameter types")
                        .with_note("Qore 0.1 references cannot be stored or returned"),
                );
                Type::Error
            }
        }
    }

    fn types(&mut self) {
        let mut spans = Vec::new();
        for id in 0..self.items.structs.len() {
            let (module, name, item) = {
                let d = &self.items.structs[id];
                (d.module.clone(), d.name.clone(), d.item)
            };
            let ast::ItemKind::Struct { fields, .. } = &item.kind else { continue };
            let mut seen = HashSet::new();
            let mut defs = Vec::new();
            for f in fields {
                if !seen.insert(&f.name.name) {
                    self.error("E0202", f.name.span, format!("duplicate field `{}`", f.name.name));
                }
                let ty = self.resolve_type(&module, &f.ty);
                if ty.is_heap() {
                    self.error("E0260", f.ty.span(), "heap owners cannot be stored in structs");
                }
                defs.push(FieldDef { name: f.name.name.clone(), public: true, ty, offset: 0 });
            }
            self.program.structs.push(StructDef { name, fields: defs, words: 0 });
            spans.push((Type::Struct(id), item.name.span));
        }
        for id in 0..self.items.enums.len() {
            let (module, name, item) = {
                let d = &self.items.enums[id];
                (d.module.clone(), d.name.clone(), d.item)
            };
            let ast::ItemKind::Enum { variants, .. } = &item.kind else { continue };
            let mut seen = HashSet::new();
            let mut defs = Vec::new();
            for v in variants {
                if !seen.insert(&v.name.name) {
                    self.error("E0202", v.name.span, format!("duplicate variant `{}`", v.name.name));
                }
                let fields = v
                    .fields
                    .iter()
                    .map(|t| {
                        let ty = self.resolve_type(&module, t);
                        if ty.is_heap() {
                            self.error("E0260", t.span(), "heap owners cannot be stored in enums");
                        }
                        (ty, 0)
                    })
                    .collect();
                defs.push(VariantDef { name: v.name.name.clone(), fields });
            }
            if defs.is_empty() {
                self.error("E0214", item.name.span, "an enum needs at least one variant");
            }
            self.program.enums.push(EnumDef { name, variants: defs, words: 0 });
            spans.push((Type::Enum(id), item.name.span));
        }
        if self.errors.is_empty() {
            items::layout(&mut self.program.structs, &mut self.program.enums, &spans, &mut self.errors);
        }
    }

    fn constants(&mut self) {
        for id in 0..self.items.consts.len() {
            let (module, item) = (self.items.consts[id].module.clone(), self.items.consts[id].item);
            let ast::ItemKind::Const { ty, value } = &item.kind else { continue };
            let declared = self.resolve_type(&module, ty);
            match self.consts.item(&self.items, id) {
                Ok(Some(v)) => {
                    let actual = const_type(&v);
                    self.expect_type(&declared, &actual, value.span);
                }
                Ok(None) => {}
                Err(d) => {
                    self.report(d);
                }
            }
        }
    }

    fn signatures(&mut self) {
        for id in 0..self.items.functions.len() {
            let (module, item) = (self.items.functions[id].module.clone(), self.items.functions[id].item);
            let ast::ItemKind::Function(f) = &item.kind else { continue };
            let mut params = Vec::new();
            for p in &f.params {
                let (ty, kind) = match &p.ty {
                    ast::TypeExpr::Ref { mutable, inner, .. } => (self.resolve_type(&module, inner), LocalKind::Ref { mutable: *mutable }),
                    other => (self.resolve_type(&module, other), LocalKind::Let),
                };
                params.push((ty, kind));
            }
            let ret = f.ret.as_ref().map_or(Type::Unit, |t| self.resolve_type(&module, t));
            // Array types built from large elements bypass `layout`.
            for ty in params.iter().map(|p| &p.0).chain([&ret]) {
                self.check_size(ty, item.name.span);
            }
            self.signatures.push(Signature { params, ret });
        }
    }

    fn check_size(&mut self, ty: &Type, span: Span) {
        if self.program.words(ty) > MAX_TYPE_WORDS {
            self.error("E0205", span, "type is larger than 512 KiB");
        }
    }

    fn declare(&mut self, name: &ast::Ident, ty: Type, kind: LocalKind) -> usize {
        if RESERVED.contains(&name.name.as_str()) && name.name != "_" {
            self.error("E0201", name.span, format!("`{}` is a reserved name", name.name));
        }
        let id = self.locals.len();
        self.locals.push(Local { name: name.name.clone(), ty, kind, span: name.span });
        if name.name != "_" {
            if let Some(scope) = self.scopes.last_mut() {
                scope.insert(name.name.clone(), id);
            }
        }
        id
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }

    fn function(&mut self, id: usize) -> Function {
        let decl = &self.items.functions[id];
        let (module, name, item) = (decl.module.clone(), decl.name.clone(), decl.item);
        let ast::ItemKind::Function(f) = &item.kind else { unreachable!("function table holds functions") };
        self.module = module;
        self.function.clone_from(&name);
        self.declared_at.clear();
        self.locals = Vec::new();
        self.scopes = vec![HashMap::new()];
        self.loops = Vec::new();
        self.divisions.clear();
        self.ret = self.signatures[id].ret.clone();
        let params = self.signatures[id].params.clone();
        for (p, (ty, kind)) in f.params.iter().zip(params) {
            if self.lookup(&p.name.name).is_some() {
                self.error("E0202", p.name.span, format!("duplicate parameter `{}`", p.name.name));
            }
            let id = self.declare(&p.name, ty, kind);
            if let ast::TypeExpr::Ref { span, .. } = &p.ty {
                self.declared_at.insert(id, *span);
            }
        }
        let ret = self.ret.clone();
        let body = self.block(&f.body, Some(&ret));
        if ret != Type::Unit && !compatible(&ret, &body.ty) {
            let m = format!("`{}` must return `{}` on every path", item.name.name, self.name(&ret));
            self.error("E0215", item.name.span, m);
        }
        Function { name, locals: std::mem::take(&mut self.locals), params: f.params.len(), ret, body, span: item.name.span }
    }

    // ----- statements -----

    /// `expected == Some(Unit)` discards the tail value.
    fn block(&mut self, b: &ast::Block, expected: Option<&Type>) -> Block {
        self.scopes.push(HashMap::new());
        let mut stmts = Vec::new();
        let mut diverges = false;
        for s in &b.stmts {
            let (stmt, never) = self.stmt(s);
            diverges |= never;
            stmts.push(stmt);
        }
        let mut tail = None;
        let mut ty = Type::Unit;
        if let Some(e) = &b.tail {
            // An `if` without `else` has no value, so it is a statement even here.
            let no_value = matches!(e.kind, ast::ExprKind::If { otherwise: None, .. });
            if expected == Some(&Type::Unit) || no_value {
                let checked = self.expr(e, None);
                diverges |= checked.ty == Type::Never;
                stmts.push(Stmt::Expr(checked));
                if let (true, false, Some(expected)) = (no_value, diverges, expected) {
                    if *expected != Type::Unit {
                        ty = Type::Unit;
                    }
                }
            } else {
                let checked = self.value(e, expected);
                ty = checked.ty.clone();
                tail = Some(Box::new(checked));
            }
        }
        if diverges {
            ty = Type::Never;
        } else if let Some(expected) = expected {
            // A missing value for a function body is reported by the caller.
            if tail.is_some() {
                let span = tail.as_ref().map_or(b.span, |t| t.span);
                self.expect_type(expected, &ty, span);
            }
        }
        self.scopes.pop();
        Block { stmts, tail, ty }
    }

    fn stmt(&mut self, s: &ast::Stmt) -> (Stmt, bool) {
        match &s.kind {
            ast::StmtKind::Let { mutable, name, ty, init } => {
                let declared = ty.as_ref().map(|t| {
                    let module = self.module.clone();
                    let t = self.resolve_type(&module, t);
                    self.check_size(&t, name.span);
                    t
                });
                let init = self.value(init, declared.as_ref());
                if let Some(d) = &declared {
                    self.expect_type(d, &init.ty, init.span);
                }
                let never = init.ty == Type::Never;
                let ty = declared.unwrap_or_else(|| init.ty.clone());
                if ty == Type::Unit {
                    self.error("E0216", name.span, "cannot bind a value of type `()`");
                }
                let kind = if *mutable { LocalKind::Var } else { LocalKind::Let };
                let id = self.declare(name, ty, kind);
                self.declared_at.insert(id, Span { end: s.span.start + 3, ..s.span });
                (Stmt::Let(id, init), never)
            }
            ast::StmtKind::Assign { target, op, value } => {
                let target = self.expr(target, None);
                if target.ty != Type::Error {
                    self.require_mutable(&target, "assign to");
                }
                if target.ty.is_heap()
                    && !matches!(target.kind, ExprKind::Local(id) if !matches!(self.locals[id].kind, LocalKind::Ref { .. }))
                {
                    self.error("E0260", target.span, "a borrowed heap owner cannot be rebound; mutate its contents instead");
                }
                let value = self.value(value, Some(&target.ty));
                self.expect_type(&target.ty, &value.ty, value.span);
                if let Some(op) = op {
                    let int_only = matches!(op, BinOp::Rem | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr);
                    let numeric = matches!(target.ty, Type::Int | Type::Error) || (!int_only && target.ty == Type::Float);
                    if !numeric {
                        self.error("E0217", s.span, "this compound assignment needs numeric operands");
                    }
                }
                let never = value.ty == Type::Never;
                (Stmt::Assign { target, op: *op, value }, never)
            }
            ast::StmtKind::Expr(e) => {
                let block_like = matches!(e.kind, ast::ExprKind::If { .. } | ast::ExprKind::Match { .. } | ast::ExprKind::Block(_));
                let e = self.expr(e, block_like.then_some(&Type::Unit));
                let never = e.ty == Type::Never;
                (Stmt::Expr(e), never)
            }
            ast::StmtKind::While { cond, body } => {
                let cond = self.expr(cond, Some(&Type::Bool));
                self.expect_type(&Type::Bool, &cond.ty, cond.span);
                self.loops.push(false);
                let body = self.block(body, Some(&Type::Unit));
                self.loops.pop();
                (Stmt::While { cond, body }, false)
            }
            ast::StmtKind::Loop { body } => {
                self.loops.push(false);
                let body = self.block(body, Some(&Type::Unit));
                let broke = self.loops.pop().unwrap_or(false);
                (Stmt::Loop(body), !broke)
            }
            ast::StmtKind::For { var, start, end, inclusive, body } => {
                let start = self.expr(start, Some(&Type::Int));
                self.expect_type(&Type::Int, &start.ty, start.span);
                let end = self.expr(end, Some(&Type::Int));
                self.expect_type(&Type::Int, &end.ty, end.span);
                self.scopes.push(HashMap::new());
                let var = self.declare(var, Type::Int, LocalKind::Let);
                self.loops.push(false);
                let body = self.block(body, Some(&Type::Unit));
                self.loops.pop();
                self.scopes.pop();
                (Stmt::For { var, start, end, inclusive: *inclusive, body, each: None }, false)
            }
            ast::StmtKind::ForEach { var, iter, body } => (self.for_each(var, iter, body), false),
            ast::StmtKind::Break | ast::StmtKind::Continue => {
                let is_break = matches!(s.kind, ast::StmtKind::Break);
                match self.loops.last_mut() {
                    Some(broke) => *broke |= is_break,
                    None => {
                        self.error("E0218", s.span, "`break` and `continue` are only valid inside a loop");
                    }
                }
                (if is_break { Stmt::Break } else { Stmt::Continue }, true)
            }
            ast::StmtKind::Return(value) => {
                if self.open_ret {
                    self.error("E0236", s.span, "write what the closure returns, as in `|x| -> int { .. }`, to use `return` in it");
                }
                let ret = self.ret.clone();
                let value = value.as_ref().map(|v| self.value(v, Some(&ret)));
                let actual = value.as_ref().map_or(Type::Unit, |v| v.ty.clone());
                self.expect_type(&ret, &actual, value.as_ref().map_or(s.span, |v| v.span));
                (Stmt::Return(value), true)
            }
        }
    }

    fn require_mutable(&mut self, place: &Expr, action: &str) {
        match root_local(place).filter(|_| is_place(place)) {
            Some(id) => {
                let local = &self.locals[id];
                if !matches!(local.kind, LocalKind::Var | LocalKind::Ref { mutable: true }) {
                    let d = Diagnostic::new("E0219", place.span, format!("cannot {action} immutable `{}`", local.name));
                    let d = match (local.kind, self.declared_at.get(&id)) {
                        (LocalKind::Ref { .. }, Some(&and)) => {
                            let after = Span { start: and.start + 1, end: and.start + 1, ..and };
                            d.with_fix("declare the parameter as `&mut` to allow changes", vec![(after, "mut ".into())])
                        }
                        (LocalKind::Ref { .. }, None) => d.with_note("an element of a list being looped over cannot be changed"),
                        (_, Some(&at)) => d.with_fix("declare it with `var` to allow changes", vec![(at, "var".into())]),
                        (_, None) => d.with_note("copy it into a `var` first to allow changes"),
                    };
                    self.errors.push(d);
                }
            }
            None => {
                self.error("E0220", place.span, format!("cannot {action} a temporary value"));
            }
        }
    }

    // ----- expressions -----

    /// Check an expression whose value is consumed.
    fn value(&mut self, e: &ast::Expr, expected: Option<&Type>) -> Expr {
        let out = self.expr(e, expected);
        self.consume(out)
    }

    fn consume(&mut self, mut out: Expr) -> Expr {
        if self.program.is_move(&out.ty) && is_place(&out) {
            match out.kind {
                ExprKind::Local(id) if !matches!(self.locals[id].kind, LocalKind::Ref { .. }) => out.kind = ExprKind::Move(id),
                _ => {
                    let m = format!("cannot move a `{}` out of a borrow, field or element", self.name(&out.ty));
                    self.errors.push(wrap(Diagnostic::new("E0301", out.span, m), "copy it with `clone`", "clone"));
                }
            }
        }
        if out.ty.is_heap()
            && !matches!(
                out.kind,
                ExprKind::Move(_)
                    | ExprKind::Call(..)
                    | ExprKind::If { .. }
                    | ExprKind::Match { .. }
                    | ExprKind::Block(_)
                    | ExprKind::Builtin(Builtin::VecNew | Builtin::TextNew | Builtin::Clone | Builtin::TaskWait | Builtin::Lib(_), _)
            )
        {
            return self.error("E0260", out.span, "heap values must be moved, constructed or returned as owned values");
        }
        out
    }

    fn expr(&mut self, e: &ast::Expr, expected: Option<&Type>) -> Expr {
        let span = e.span;
        let done = |ty: Type, kind: ExprKind| Expr { ty, span, kind };
        match &e.kind {
            ast::ExprKind::Int(v) => match i64::try_from(*v) {
                Ok(v) => done(Type::Int, ExprKind::Int(v)),
                Err(_) => self.error("E0221", span, "integer literal is out of range"),
            },
            ast::ExprKind::Float(v) => done(Type::Float, ExprKind::Float(*v)),
            ast::ExprKind::Bool(v) => done(Type::Bool, ExprKind::Bool(*v)),
            ast::ExprKind::Str(v) => {
                let literal = done(Type::Str, ExprKind::Str(v.clone()));
                match expected {
                    Some(Type::Text) => done(Type::Text, ExprKind::Builtin(Builtin::TextNew, vec![literal])),
                    _ => literal,
                }
            }
            ast::ExprKind::Template(parts) => self.template(parts, span),
            ast::ExprKind::Path(p) => self.path(p, expected),
            ast::ExprKind::Unary(op, inner) => {
                if let (UnOp::Neg, ast::ExprKind::Int(v)) = (op, &inner.kind) {
                    return match 0i64.checked_sub_unsigned(*v) {
                        Some(v) => done(Type::Int, ExprKind::Int(v)),
                        None => self.error("E0221", span, "integer literal is out of range"),
                    };
                }
                let inner = self.expr(inner, expected);
                let ok = match op {
                    UnOp::Neg => matches!(inner.ty, Type::Int | Type::Float),
                    UnOp::Not => inner.ty == Type::Bool,
                    UnOp::BitNot => inner.ty == Type::Int,
                };
                if !ok && !matches!(inner.ty, Type::Error | Type::Never) {
                    let m = format!("invalid operand of type `{}`", self.name(&inner.ty));
                    return self.error("E0217", span, m);
                }
                done(inner.ty.clone(), ExprKind::Unary(*op, Box::new(inner)))
            }
            ast::ExprKind::Binary(op, l, r) => self.binary(*op, l, r, span),
            ast::ExprKind::Call { callee, type_args, args } => self.call(callee, type_args, args, expected, span),
            ast::ExprKind::Spawn(call) => self.spawn(call, span),
            ast::ExprKind::Method { receiver, name, args, target } => self.method(receiver, name, args, target.as_ref(), expected, span),
            ast::ExprKind::Struct { path, type_args, fields } => {
                if !type_args.is_empty() {
                    return self.error("E0250", span, "a generic struct needs all or none of its type arguments");
                }
                self.struct_lit(path, fields, expected, span)
            }
            ast::ExprKind::Array(elems) => {
                if let Some(Type::Vec(elem)) = expected {
                    return self.vec_literal(elem, elems, span);
                }
                let mut elem_ty = match expected {
                    Some(Type::Array(t, _)) => Some((**t).clone()),
                    _ => None,
                };
                let mut out = Vec::new();
                for x in elems {
                    let v = self.value(x, elem_ty.as_ref());
                    match &elem_ty {
                        Some(t) => self.expect_type(t, &v.ty, v.span),
                        None => elem_ty = Some(v.ty.clone()),
                    }
                    out.push(v);
                }
                let Some(elem) = elem_ty else {
                    return self.error("E0222", span, "cannot infer the element type of an empty array");
                };
                if elem.is_heap() {
                    return self.error("E0260", span, "heap owners cannot be stored in arrays");
                }
                if elem == Type::Unit {
                    return self.error("E0216", span, "cannot make an array of `()`");
                }
                let ty = Type::Array(Box::new(elem), out.len() as u32);
                self.check_size(&ty, span);
                done(ty, ExprKind::Array(out))
            }
            ast::ExprKind::Repeat { value, len } => {
                if let Some(Type::Vec(elem)) = expected {
                    return self.vec_repeat(elem, value, len, span);
                }
                let elem_ty = match expected {
                    Some(Type::Array(t, _)) => Some((**t).clone()),
                    _ => None,
                };
                let value = self.value(value, elem_ty.as_ref());
                let module = self.module.clone();
                let n = match self.consts.eval(&self.items, &module, len) {
                    Ok(Value::Int(n)) if (0..=i64::from(MAX_TYPE_WORDS)).contains(&n) => n as u32,
                    Ok(_) => return self.error("E0212", len.span, format!("array length must be an integer from 0 to {MAX_TYPE_WORDS}")),
                    Err(d) => return self.report(d),
                };
                if self.program.is_aggregate(&value.ty) || value.ty.is_heap() {
                    return self.error("E0223", value.span, "only copyable values can be repeated");
                }
                if value.ty == Type::Unit {
                    return self.error("E0216", span, "cannot make an array of `()`");
                }
                let ty = Type::Array(Box::new(value.ty.clone()), n);
                self.check_size(&ty, span);
                done(ty, ExprKind::Repeat(Box::new(value), n))
            }
            ast::ExprKind::Field(base, field) => {
                let base = self.expr(base, None);
                match &base.ty {
                    Type::Struct(id) => match self.program.structs[*id].fields.iter().find(|f| f.name == field.name) {
                        Some(f) => done(f.ty.clone(), ExprKind::Field(Box::new(base.clone()), f.offset)),
                        None => {
                            let m = format!("`{}` has no field `{}`", self.name(&base.ty), field.name);
                            let fields = self.program.structs[*id].fields.iter().map(|f| f.name.as_str());
                            let d = Diagnostic::new("E0224", field.span, m).did_you_mean(field.span, closest(&field.name, fields));
                            self.report(d)
                        }
                    },
                    Type::Error => done(Type::Error, ExprKind::Unit),
                    other => {
                        let m = format!("`{}` has no fields", self.name(other));
                        self.error("E0224", field.span, m)
                    }
                }
            }
            ast::ExprKind::Index(base, index) => {
                let base = self.expr(base, None);
                let index = self.expr(index, Some(&Type::Int));
                self.expect_type(&Type::Int, &index.ty, index.span);
                match &base.ty {
                    Type::Vec(elem) => {
                        let elem = (**elem).clone();
                        self.with_owner(base, elem, |_, base, ty| Expr { ty, span, kind: ExprKind::Index(Box::new(base), Box::new(index)) })
                    }
                    Type::Array(elem, _) => done((**elem).clone(), ExprKind::Index(Box::new(base.clone()), Box::new(index))),
                    Type::Error => done(Type::Error, ExprKind::Unit),
                    other => {
                        let m = format!("cannot index `{}`", self.name(other));
                        self.error("E0225", base.span, m)
                    }
                }
            }
            ast::ExprKind::Borrow { .. } => self.error("E0213", span, "`&` is only allowed on an argument for a reference parameter"),
            ast::ExprKind::If { cond, then, otherwise } => {
                let cond = self.expr(cond, Some(&Type::Bool));
                self.expect_type(&Type::Bool, &cond.ty, cond.span);
                match otherwise {
                    None => {
                        let then = self.block(then, Some(&Type::Unit));
                        if let Some(t) = expected.filter(|t| **t != Type::Unit) {
                            self.expect_type(t, &Type::Unit, span);
                        }
                        done(Type::Unit, ExprKind::If { cond: Box::new(cond), then, otherwise: None })
                    }
                    Some(other) => {
                        let then = self.block(then, expected);
                        let mut ty = then.ty.clone();
                        let want = expected.cloned().or_else(|| (ty != Type::Never).then(|| ty.clone()));
                        let other = self.value(other, want.as_ref());
                        if let Some(want) = &want {
                            self.expect_type(want, &other.ty, other.span);
                        }
                        if ty == Type::Never {
                            ty = other.ty.clone();
                        }
                        if expected == Some(&Type::Unit) && ty != Type::Never {
                            ty = Type::Unit;
                        }
                        done(ty, ExprKind::If { cond: Box::new(cond), then, otherwise: Some(Box::new(other)) })
                    }
                }
            }
            ast::ExprKind::Match { scrutinee, arms } => self.match_expr(scrutinee, arms, expected, span),
            ast::ExprKind::Block(b) => {
                let b = self.block(b, expected);
                done(b.ty.clone(), ExprKind::Block(b))
            }
            ast::ExprKind::Try(inner) => self.try_expr(inner, span),
            ast::ExprKind::Closure(c) => match expected {
                Some(Type::Fn(f)) => {
                    let hints: Vec<_> = f.params.iter().map(|(t, by)| (Some(t.clone()), *by)).collect();
                    self.closure(c, &hints, Some(&f.ret), span)
                }
                _ => self.closure(c, &[], None, span),
            },
        }
    }

    fn path(&mut self, p: &ast::Path, expected: Option<&Type>) -> Expr {
        let span = p.span;
        if let [only] = p.segments.as_slice() {
            if let Some(id) = self.lookup(&only.name).or_else(|| self.capture(&only.name, span)) {
                return Expr { ty: self.locals[id].ty.clone(), span, kind: ExprKind::Local(id) };
            }
        }
        match self.items.resolve(&self.module, &p.segments) {
            Ok(Some(SymbolKind::Const(id))) => match self.consts.item(&self.items, id) {
                Ok(Some(v)) => {
                    let ty = const_type(&v);
                    let kind = match v {
                        Value::Int(v) => ExprKind::Int(v),
                        Value::Float(v) => ExprKind::Float(v),
                        Value::Bool(v) => ExprKind::Bool(v),
                        Value::Str(v) => ExprKind::Str(v),
                    };
                    Expr { ty, span, kind }
                }
                Ok(None) => self.error("E0206", span, "constant could not be evaluated"),
                Err(d) => self.report(d),
            },
            Ok(Some(SymbolKind::Function(id))) => self.function_value(id, span),
            Ok(Some(_)) => self.error("E0226", span, format!("`{}` is not a value", p.text())),
            Ok(None) => match self.variant(p, expected) {
                Some((id, tag)) => {
                    if !self.program.enums[id].variants[tag].fields.is_empty() {
                        return self.error("E0227", span, format!("`{}` needs arguments", p.text()));
                    }
                    Expr { ty: Type::Enum(id), span, kind: ExprKind::Variant(tag, Vec::new()) }
                }
                None => {
                    if let Some(id) = self.generic_enum(p) {
                        return self.infer_variant(id, p, &[], expected, span);
                    }
                    let d = Diagnostic::new("E0228", span, format!("cannot find `{}`", p.text()));
                    let d = d.did_you_mean(span, self.similar_value(p).as_deref());
                    self.report(d)
                }
            },
            Err(d) => self.report(d),
        }
    }

    /// Resolve `Enum::Variant`. If the enum is generic, `expected` may say
    /// which instance is meant.
    fn variant(&mut self, p: &ast::Path, expected: Option<&Type>) -> Option<(usize, usize)> {
        let (last, prefix) = p.segments.split_last()?;
        if let Some(id) = self.generic_enum(p) {
            let Some(Type::Enum(instance)) =
                expected.filter(|t| self.instance(t).is_some_and(|(name, _)| *name == self.templates.enums[id].name))
            else {
                return None;
            };
            let tag = self.program.enums[*instance].variants.iter().position(|v| v.name == last.name)?;
            return Some((*instance, tag));
        }
        match self.items.resolve(&self.module, prefix) {
            Ok(Some(SymbolKind::Enum(id))) => {
                let tag = self.program.enums[id].variants.iter().position(|v| v.name == last.name)?;
                Some((id, tag))
            }
            Ok(_) => None,
            Err(d) => {
                self.report(d);
                None
            }
        }
    }

    fn binary(&mut self, op: BinOp, l: &ast::Expr, r: &ast::Expr, span: Span) -> Expr {
        let l = self.expr(l, None);
        let r = self.expr(r, Some(&l.ty).filter(|t| **t != Type::Text));
        self.apply(op, l, r, span)
    }

    /// Apply an operator to checked operands.
    fn apply(&mut self, op: BinOp, l: Expr, r: Expr, span: Span) -> Expr {
        if matches!(op, BinOp::Eq | BinOp::Ne) && (l.ty == Type::Text || r.ty == Type::Text) {
            return self.text_equal(op, l, r, span);
        }
        let operand = if matches!(l.ty, Type::Never | Type::Error) { r.ty.clone() } else { l.ty.clone() };
        self.expect_type(&operand, &r.ty, r.span);
        let numeric = matches!(operand, Type::Int | Type::Float);
        let (ok, result) = match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => (numeric, operand.clone()),
            BinOp::Rem | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => (operand == Type::Int, Type::Int),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => (numeric, Type::Bool),
            BinOp::Eq | BinOp::Ne => {
                let fieldless = matches!(operand, Type::Enum(id) if self.program.is_fieldless(id));
                (numeric || fieldless || matches!(operand, Type::Bool | Type::Str), Type::Bool)
            }
            BinOp::And | BinOp::Or => (operand == Type::Bool, Type::Bool),
        };
        if !ok && !matches!(operand, Type::Error | Type::Never) {
            let m = format!("operator is not defined for `{}`", self.name(&operand));
            let d = Diagnostic::new("E0217", span, m);
            return self.report(match operand {
                Type::Str | Type::Text if op == BinOp::Add => d.with_note("join text by putting values inside a string: `\"{a}{b}\"`"),
                _ => d,
            });
        }
        if op == BinOp::Div && operand == Type::Int {
            self.divisions.push([span, l.span, r.span]);
        }
        Expr { ty: result, span, kind: ExprKind::Binary(op, Box::new(l), Box::new(r)) }
    }

    fn builtin(&mut self, b: Builtin, name: &str, args: &[ast::Expr], expected: Option<&Type>, span: Span) -> Expr {
        if matches!(
            b,
            Builtin::VecNew
                | Builtin::HeapBytes
                | Builtin::VecPush
                | Builtin::VecGet
                | Builtin::VecSet
                | Builtin::VecPop
                | Builtin::HeapReserve
                | Builtin::HeapClear
                | Builtin::HeapCapacity
                | Builtin::TextNew
                | Builtin::TextAppend
                | Builtin::TextAppendText
                | Builtin::TextEq
        ) {
            return self.heap_builtin(b, name, args, expected, span);
        }
        if args.len() != 1 {
            let d = Diagnostic::new("E0229", span, format!("`{name}` takes exactly one argument"));
            return self.report(match b {
                Builtin::Print | Builtin::Write => d.with_note("put several values inside one string: `print(\"{a} {b}\")`"),
                _ => d,
            });
        }
        if matches!(b, Builtin::Print | Builtin::Write) {
            return self.print(b, &args[0], span);
        }
        if b == Builtin::Assert {
            return self.assert(&args[0], span);
        }
        let want = match b {
            Builtin::Panic => Some(&Type::Str),
            Builtin::ToFloat => Some(&Type::Int),
            Builtin::ToInt => Some(&Type::Float),
            Builtin::Clone => expected,
            _ => None,
        };
        let arg = self.expr(&args[0], want);
        self.unary_builtin(b, arg, span)
    }

    /// A builtin with one argument that has already been checked.
    fn unary_builtin(&mut self, b: Builtin, arg: Expr, span: Span) -> Expr {
        let ty = match b {
            Builtin::Len => {
                if !matches!(arg.ty, Type::Str | Type::Array(..) | Type::Vec(_) | Type::Text | Type::Error) {
                    let m = format!("`len` needs an array or `str`, found `{}`", self.name(&arg.ty));
                    self.error("E0230", arg.span, m);
                }
                Type::Int
            }
            Builtin::Clone => arg.ty.clone(),
            Builtin::Panic if arg.ty == Type::Text => Type::Never,
            _ => {
                let (want, ty) = match b {
                    Builtin::ToFloat => (Type::Int, Type::Float),
                    Builtin::ToInt => (Type::Float, Type::Int),
                    Builtin::Sqrt => (Type::Float, Type::Float),
                    _ => (Type::Str, Type::Never),
                };
                self.expect_type(&want, &arg.ty, arg.span);
                ty
            }
        };
        self.with_owner(arg, ty, |_, arg, ty| Expr { ty, span, kind: ExprKind::Builtin(b, vec![arg]) })
    }

    /// Builtins on `vec` and `text`, called as functions.
    fn heap_builtin(&mut self, b: Builtin, name: &str, args: &[ast::Expr], expected: Option<&Type>, span: Span) -> Expr {
        let arity = match b {
            Builtin::VecNew | Builtin::HeapBytes => 0,
            Builtin::TextNew => 1,
            _ => 1 + operand_count(b),
        };
        if args.len() != arity {
            return self.error("E0229", span, format!("`{name}` takes {arity} argument(s), found {}", args.len()));
        }
        match b {
            Builtin::VecNew => match expected {
                Some(ty @ Type::Vec(_)) => Expr { ty: ty.clone(), span, kind: ExprKind::Builtin(b, Vec::new()) },
                _ => self.error("E0260", span, "vec_new() needs a declared vec[T] type"),
            },
            Builtin::HeapBytes => Expr { ty: Type::Int, span, kind: ExprKind::Builtin(b, Vec::new()) },
            Builtin::TextNew => {
                let arg = self.expr(&args[0], Some(&Type::Str));
                if arg.ty == Type::Text {
                    return self.consume(arg);
                }
                self.expect_type(&Type::Str, &arg.ty, arg.span);
                Expr { ty: Type::Text, span, kind: ExprKind::Builtin(b, vec![arg]) }
            }
            _ => {
                let receiver = self.expr(&args[0], None);
                self.heap_operation(b, receiver, &args[1..], span)
            }
        }
    }

    /// Heap receivers must be stable named slots, never raw addresses into a
    /// vector. Operands are evaluated before the handle is read, so they
    /// cannot leave a stale pointer after a reallocation or owner move.
    fn heap_operation(&mut self, b: Builtin, receiver: Expr, args: &[ast::Expr], span: Span) -> Expr {
        use Builtin::*;
        if matches!(receiver.ty, Type::Error | Type::Never) {
            return Expr { ty: Type::Error, ..receiver };
        }
        let mutates = matches!(b, VecPush | VecSet | VecPop | HeapReserve | HeapClear | TextAppend | TextAppendText);
        if !receiver.ty.is_heap() || (mutates && !matches!(receiver.kind, ExprKind::Local(_))) {
            return self.error("E0260", receiver.span, "heap operation needs a named vector or text owner");
        }
        if mutates {
            self.require_mutable(&receiver, "mutate");
        }
        let elem = match &receiver.ty {
            Type::Vec(elem) => Some((**elem).clone()),
            _ => None,
        };
        if matches!(b, VecPush | VecGet | VecSet | VecPop) && elem.is_none() {
            return self.error("E0260", receiver.span, "vector operation needs vec[T]");
        }
        if matches!(b, TextAppend | TextAppendText | TextEq) && receiver.ty != Type::Text {
            return self.error("E0260", receiver.span, "text operation needs text");
        }
        match b {
            TextAppend | TextAppendText => return self.append(receiver, &args[0], span),
            TextEq => {
                let other = self.expr(&args[0], None);
                return self.text_equal(BinOp::Eq, receiver, other, span);
            }
            _ => {}
        }
        let mut operands = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let want = match (b, i) {
                (VecPush, _) | (VecSet, 1) => elem.clone().unwrap_or(Type::Error),
                _ => Type::Int,
            };
            let checked = self.value(arg, Some(&want));
            self.expect_type(&want, &checked.ty, checked.span);
            operands.push(checked);
        }
        let ty = match b {
            VecGet | VecPop => elem.unwrap_or(Type::Error),
            HeapCapacity => Type::Int,
            _ => Type::Unit,
        };
        self.with_owner(receiver, ty, |c, receiver, ty| {
            // Like `v[i]`: a struct stays in the vector until it is cloned.
            let kind = match operands.pop() {
                Some(index) if b == VecGet && c.program.is_aggregate(&ty) => ExprKind::Index(Box::new(receiver), Box::new(index)),
                last => {
                    operands.extend(last);
                    operands.push(receiver);
                    ExprKind::Builtin(b, operands)
                }
            };
            Expr { ty, span, kind }
        })
    }

    fn call(&mut self, callee: &ast::Path, type_args: &[ast::TypeExpr], args: &[ast::Expr], expected: Option<&Type>, span: Span) -> Expr {
        if let [only] = callee.segments.as_slice() {
            // A variable that holds a function hides a function of that name.
            if self.holds_function(&only.name) {
                let f = self.path(callee, None);
                return self.call_value(f, &only.name, args, span);
            }
            if self.lookup(&only.name).is_some_and(|id| self.locals[id].ty == Type::Error) {
                return Expr { ty: Type::Error, span, kind: ExprKind::Unit };
            }
            let builtin = match only.name.as_str() {
                "print" => Some(Builtin::Print),
                "write" => Some(Builtin::Write),
                "len" => Some(Builtin::Len),
                "clone" => Some(Builtin::Clone),
                "float" => Some(Builtin::ToFloat),
                "int" => Some(Builtin::ToInt),
                "panic" => Some(Builtin::Panic),
                "assert" => Some(Builtin::Assert),
                "vec_new" => Some(Builtin::VecNew),
                "vec_push" => Some(Builtin::VecPush),
                "vec_get" => Some(Builtin::VecGet),
                "vec_set" => Some(Builtin::VecSet),
                "vec_pop" => Some(Builtin::VecPop),
                "heap_reserve" => Some(Builtin::HeapReserve),
                "heap_clear" => Some(Builtin::HeapClear),
                "heap_capacity" => Some(Builtin::HeapCapacity),
                "heap_bytes" => Some(Builtin::HeapBytes),
                "text_new" => Some(Builtin::TextNew),
                "text_append" => Some(Builtin::TextAppend),
                "text_append_text" => Some(Builtin::TextAppendText),
                "text_eq" => Some(Builtin::TextEq),
                _ => None,
            };
            if let Some(b) = builtin.filter(|_| type_args.is_empty()) {
                return self.builtin(b, &only.name, args, expected, span);
            }
        }
        match self.generic_function(callee) {
            Ok(Some(id)) => {
                let module = self.module.clone();
                let given = type_args.iter().map(|t| self.resolve_type(&module, t)).collect();
                return self.infer_call(id, given, None, args, expected, (callee.span, span));
            }
            Ok(None) if !type_args.is_empty() => return self.error("E0250", span, "type arguments require a generic function"),
            Ok(None) => {}
            Err(d) => return self.report(d),
        }
        match self.items.resolve(&self.module, &callee.segments) {
            Ok(Some(SymbolKind::Function(id))) => self.invoke(id, &callee.text(), None, args, span),
            Ok(Some(_)) => self.error("E0231", callee.span, format!("`{}` is not a function", callee.text())),
            Ok(None) => {
                let Some((id, tag)) = self.variant(callee, expected) else {
                    if let Some(id) = self.generic_enum(callee) {
                        return self.infer_variant(id, callee, args, expected, span);
                    }
                    let name = callee.text();
                    if let Some(f) = Lib::find(&name).filter(|_| !name.starts_with('_') && !name.starts_with("text::")) {
                        return self.library(f, None, args, span);
                    }
                    let d = Diagnostic::new("E0228", callee.span, format!("cannot find function `{name}`"));
                    let module = name.split_once("::").map(|(m, _)| format!("{m}::"));
                    let names = library::public().map(|f| f.name).filter(|n| module.as_ref().is_some_and(|m| n.starts_with(m.as_str())));
                    let similar = closest(&name, names).map(str::to_string).or_else(|| self.similar_value(callee));
                    let d = d.did_you_mean(callee.span, similar.as_deref());
                    return self.report(d);
                };
                let fields = self.program.enums[id].variants[tag].fields.clone();
                if fields.len() != args.len() {
                    let m = format!("`{}` takes {} value(s), found {}", callee.text(), fields.len(), args.len());
                    return self.error("E0229", span, m);
                }
                let mut out = Vec::new();
                for (a, (ty, offset)) in args.iter().zip(fields) {
                    let v = self.value(a, Some(&ty));
                    self.expect_type(&ty, &v.ty, v.span);
                    out.push((offset, v));
                }
                Expr { ty: Type::Enum(id), span, kind: ExprKind::Variant(tag, out) }
            }
            Err(d) => self.report(d),
        }
    }

    /// Run a call in another thread, which must not share memory with this one.
    fn spawn(&mut self, call: &ast::Expr, span: Span) -> Expr {
        let ast::ExprKind::Call { callee, type_args, args } = &call.kind else {
            return self.error("E0235", span, "`spawn` needs a call of a function");
        };
        let call = self.call(callee, type_args, args, None, call.span);
        match call.kind {
            _ if call.ty == Type::Error => call,
            ExprKind::Call(id, args) => {
                if id >= self.items.functions.len() {
                    let d = Diagnostic::new("E0235", callee.span, "`spawn` needs a function with a name, not a closure");
                    return self.report(d.with_note("put the call into a function and `spawn` that"));
                }
                if args.iter().any(|a| matches!(a, Arg::Ref { .. })) {
                    let at = self.items.functions[id].item.name.span;
                    let m = format!("`{}` borrows an argument, so it cannot run in another thread", callee.text());
                    let d = Diagnostic::new("E0235", callee.span, m).with_related(at, "declared here");
                    return self.report(d.with_note("take the parameter by value, and pass `clone(..)` to keep the original"));
                }
                let ty = Type::Task(Box::new(if call.ty == Type::Never { Type::Unit } else { call.ty }));
                Expr { ty, span, kind: ExprKind::Spawn(id, args) }
            }
            _ => {
                let d = Diagnostic::new("E0235", callee.span, format!("`{}` is not a function of this program", callee.text()));
                self.report(d.with_note("put it into a function and `spawn` that"))
            }
        }
    }

    /// Call function `id`. A method call passes its receiver separately.
    fn invoke(&mut self, id: usize, name: &str, receiver: Option<Expr>, args: &[ast::Expr], span: Span) -> Expr {
        let params = self.signatures[id].params.clone();
        let ret = self.signatures[id].ret.clone();
        let implied = usize::from(receiver.is_some());
        if params.len() != args.len() + implied {
            let m = format!("`{name}` takes {} argument(s), found {}", params.len() - implied, args.len());
            let at = self.items.functions[id].item.name.span;
            let d = Diagnostic::new("E0229", span, m).with_related(at, "declared here");
            return self.report(d);
        }
        let mut params = params.into_iter();
        let mut out = Vec::new();
        if let (Some(place), Some((ty, kind))) = (receiver, params.clone().next()) {
            params.next();
            out.push(match kind {
                LocalKind::Ref { mutable } => self.borrow(place, &ty, mutable),
                _ => {
                    let v = self.consume(place);
                    self.expect_type(&ty, &v.ty, v.span);
                    Arg::Value(v)
                }
            });
        }
        for (a, (ty, kind)) in args.iter().zip(params) {
            out.push(match kind {
                LocalKind::Ref { mutable } => self.ref_arg(a, &ty, mutable),
                _ => {
                    let v = self.value(a, Some(&ty));
                    self.expect_type(&ty, &v.ty, v.span);
                    Arg::Value(v)
                }
            });
        }
        Expr { ty: ret, span, kind: ExprKind::Call(id, out) }
    }

    fn ref_arg(&mut self, a: &ast::Expr, ty: &Type, mutable: bool) -> Arg {
        let (inner, explicit) = match &a.kind {
            ast::ExprKind::Borrow { mutable: m, expr } => (expr.as_ref(), Some(*m)),
            _ => (a, None),
        };
        let place = self.expr(inner, Some(ty));
        if place.ty != Type::Error {
            let before = |text: &str| vec![(Span { end: a.span.start, ..a.span }, text.to_string())];
            match explicit {
                Some(m) if mutable && !m => {
                    let and = Span { end: a.span.start + 1, ..a.span };
                    let d = Diagnostic::new("E0232", a.span, "this parameter needs `&mut`");
                    self.errors.push(d.with_fix("borrow it with `&mut`", vec![(and, "&mut ".into())]));
                }
                Some(_) => {}
                // A reference parameter can be passed on without `&`.
                // So can a temporary, which lives until the call returns.
                None if !mutable && !is_place(&place) => {}
                None => {
                    let is_ref = matches!(place.kind, ExprKind::Local(id) if matches!(self.locals[id].kind, LocalKind::Ref { .. }));
                    if !is_ref {
                        let (m, and) = if mutable { ("pass a mutable borrow: `&mut ..`", "&mut ") } else { ("pass a borrow: `&..`", "&") };
                        let fix = format!("borrow it with `{}`", and.trim_end());
                        self.errors.push(Diagnostic::new("E0232", a.span, m).with_fix(fix, before(and)));
                    }
                }
            }
        }
        self.borrow(place, ty, mutable)
    }

    fn borrow(&mut self, place: Expr, ty: &Type, mutable: bool) -> Arg {
        self.expect_type(ty, &place.ty, place.span);
        if place.ty != Type::Error {
            if matches!(&place.kind, ExprKind::Index(base, _) if base.ty == Type::Vec(Box::new(Type::Bool))) {
                self.error("E0260", place.span, "an element of a `vec[bool]` cannot be borrowed; copy it into a variable");
            } else if !is_place(&place) {
                if mutable {
                    self.error("E0220", place.span, "cannot change a temporary value");
                }
            } else if mutable {
                self.require_mutable(&place, "mutably borrow");
            }
        }
        Arg::Ref { mutable, place }
    }

    fn struct_lit(&mut self, path: &ast::Path, fields: &[(ast::Ident, ast::Expr)], expected: Option<&Type>, span: Span) -> Expr {
        let id = match self.items.resolve(&self.module, &path.segments) {
            Ok(Some(SymbolKind::Struct(id))) => id,
            Ok(None) if path.text() == "json" => return self.json_literal(fields, span),
            Ok(_) => match self.generic_struct(path) {
                Some(template) => match self.infer_struct(template, path, fields, expected, span) {
                    Ok(id) => id,
                    Err(e) => return e,
                },
                None => {
                    let d = Diagnostic::new("E0211", path.span, format!("`{}` is not a struct", path.text()));
                    let module = self.module.clone();
                    let d = d.did_you_mean(path.span, self.similar_type(&module, path).as_deref());
                    return self.report(d);
                }
            },
            Err(d) => return self.report(d),
        };
        let defs = self.program.structs[id].fields.clone();
        let mut given = HashSet::new();
        let mut out = Vec::new();
        for (name, value) in fields {
            let def = defs.iter().find(|f| f.name == name.name);
            let v = self.value(value, def.map(|f| &f.ty));
            match def {
                Some(f) => {
                    self.expect_type(&f.ty, &v.ty, v.span);
                    if !given.insert(&name.name) {
                        self.error("E0202", name.span, format!("field `{}` is given twice", name.name));
                    }
                    out.push((f.offset, v));
                }
                None => {
                    self.unknown_field(path, name, fields, defs.iter().map(|f| f.name.as_str()));
                }
            }
        }
        let missing: Vec<_> = defs.iter().filter(|f| !given.contains(&f.name)).map(|f| format!("`{}`", f.name)).collect();
        let misspelled = fields.iter().any(|(n, _)| !defs.iter().any(|f| f.name == n.name));
        if !missing.is_empty() && !misspelled {
            let s = if missing.len() == 1 { "" } else { "s" };
            self.error("E0233", span, format!("missing field{s} {}", missing.join(", ")));
        }
        Expr { ty: Type::Struct(id), span, kind: ExprKind::StructLit(out) }
    }

    fn unknown_field<'n>(
        &mut self,
        path: &ast::Path,
        name: &ast::Ident,
        given: &[(ast::Ident, ast::Expr)],
        declared: impl Iterator<Item = &'n str>,
    ) {
        let unset = declared.filter(|f| !given.iter().any(|(n, _)| n.name == *f));
        let d = Diagnostic::new("E0224", name.span, format!("`{}` has no field `{}`", path.text(), name.name));
        self.errors.push(d.did_you_mean(name.span, closest(&name.name, unset)));
    }

    fn match_expr(&mut self, scrutinee: &ast::Expr, arms: &[ast::Arm], expected: Option<&Type>, span: Span) -> Expr {
        let mut scrutinee = self.expr(scrutinee, None);
        let ty = scrutinee.ty.clone();
        if ty.is_heap() {
            return self.error("E0260", span, "match on heap owners is not supported");
        }
        let mut result: Option<Type> = expected.cloned();
        let mut out = Vec::new();
        let mut catch_all = false;
        let mut seen: Vec<Pattern> = Vec::new();
        let mut binds_move = false;
        for arm in arms {
            self.scopes.push(HashMap::new());
            let pattern = self.pattern(&arm.pattern, &ty, &mut binds_move);
            let duplicate = seen.iter().any(|p| match (p, &pattern) {
                (Pattern::Int(a), Pattern::Int(b)) => a == b,
                (Pattern::Bool(a), Pattern::Bool(b)) => a == b,
                (Pattern::Str(a), Pattern::Str(b)) => a == b,
                (Pattern::Variant(a, _), Pattern::Variant(b, _)) => a == b,
                _ => false,
            });
            if catch_all || duplicate {
                self.error("E0403", arm.pattern.span, "this pattern can never match");
            }
            catch_all |=
                matches!(pattern, Pattern::Bind(_) | Pattern::Any) && !matches!(arm.pattern.kind, ast::PatternKind::Variant { .. });
            seen.push(pattern.clone());
            let body = if expected == Some(&Type::Unit) { self.expr(&arm.body, expected) } else { self.value(&arm.body, result.as_ref()) };
            match &result {
                Some(t) if expected != Some(&Type::Unit) => self.expect_type(t, &body.ty, body.span),
                Some(_) => {}
                None if body.ty != Type::Never => result = Some(body.ty.clone()),
                None => {}
            }
            self.scopes.pop();
            out.push(Arm { pattern, body });
        }
        let exhaustive = catch_all
            || match &ty {
                Type::Enum(id) => {
                    let missing: Vec<String> = self.program.enums[*id]
                        .variants
                        .iter()
                        .enumerate()
                        .filter(|(tag, _)| !seen.iter().any(|p| matches!(p, Pattern::Variant(t, _) if t == tag)))
                        .map(|(_, v)| v.name.clone())
                        .collect();
                    if !missing.is_empty() {
                        let m = format!("match does not cover: {}", missing.join(", "));
                        self.error("E0401", span, m);
                    }
                    true
                }
                Type::Bool => {
                    seen.iter().any(|p| matches!(p, Pattern::Bool(true))) && seen.iter().any(|p| matches!(p, Pattern::Bool(false)))
                }
                Type::Error => true,
                _ => false,
            };
        if !exhaustive {
            self.error("E0401", span, "match is not exhaustive; add a `_` arm");
        }
        // Binding a move-type payload consumes the scrutinee.
        if binds_move && is_place(&scrutinee) {
            match scrutinee.kind {
                ExprKind::Local(id) if !matches!(self.locals[id].kind, LocalKind::Ref { .. }) => scrutinee.kind = ExprKind::Move(id),
                _ => {
                    let d = Diagnostic::new("E0301", scrutinee.span, "cannot move out of a borrow, field or element in `match`")
                        .with_note("match on `clone(..)` instead");
                    self.errors.push(d);
                }
            }
        }
        let all_never = !out.is_empty() && out.iter().all(|a| a.body.ty == Type::Never);
        let ty = if all_never { Type::Never } else { result.unwrap_or(Type::Unit) };
        Expr { ty, span, kind: ExprKind::Match { scrutinee: Box::new(scrutinee), arms: out } }
    }

    fn pattern(&mut self, p: &ast::Pattern, ty: &Type, binds_move: &mut bool) -> Pattern {
        let mismatch = |c: &mut Self| {
            if *ty != Type::Error {
                let m = format!("pattern does not match `{}`", c.name(ty));
                c.error("E0402", p.span, m);
            }
            Pattern::Any
        };
        match &p.kind {
            ast::PatternKind::Wildcard => Pattern::Any,
            ast::PatternKind::Binding(name) => {
                *binds_move |= self.program.is_move(ty);
                Pattern::Bind(self.declare(name, ty.clone(), LocalKind::Let))
            }
            ast::PatternKind::Int { negative, magnitude } => {
                let v = if *negative { 0i64.checked_sub_unsigned(*magnitude) } else { i64::try_from(*magnitude).ok() };
                match v {
                    Some(v) if *ty == Type::Int => Pattern::Int(v),
                    _ => mismatch(self),
                }
            }
            ast::PatternKind::Bool(v) if *ty == Type::Bool => Pattern::Bool(*v),
            ast::PatternKind::Str(v) if *ty == Type::Str => Pattern::Str(v.clone()),
            ast::PatternKind::Bool(_) | ast::PatternKind::Str(_) => mismatch(self),
            ast::PatternKind::Variant { path, type_args, fields } => {
                if !type_args.is_empty() {
                    self.error("E0250", p.span, "type arguments require a generic enum");
                    return Pattern::Any;
                }
                let Some((id, tag)) = self.variant(path, Some(ty)) else { return mismatch(self) };
                if *ty != Type::Enum(id) {
                    return mismatch(self);
                }
                let defs = self.program.enums[id].variants[tag].fields.clone();
                if defs.len() != fields.len() {
                    self.error("E0229", p.span, format!("`{}` has {} field(s)", path.text(), defs.len()));
                    return Pattern::Variant(tag, Vec::new());
                }
                let mut binds = Vec::new();
                let mut names = HashSet::new();
                for (sub, (fty, offset)) in fields.iter().zip(defs) {
                    match &sub.kind {
                        ast::PatternKind::Wildcard => {}
                        ast::PatternKind::Binding(name) => {
                            if !names.insert(&name.name) {
                                self.error("E0202", name.span, format!("`{}` is bound twice", name.name));
                            }
                            *binds_move |= self.program.is_move(&fty);
                            binds.push((offset, self.declare(name, fty, LocalKind::Let)));
                        }
                        _ => {
                            self.error("E0402", sub.span, "nested patterns are not supported yet; bind a name or use `_`");
                        }
                    }
                }
                Pattern::Variant(tag, binds)
            }
        }
    }

    fn try_expr(&mut self, inner: &ast::Expr, span: Span) -> Expr {
        let value = self.value(inner, None);
        if value.ty == Type::Error {
            return value;
        }
        let shape = |p: &Program, ty: &Type| {
            let Type::Enum(id) = ty else { return None };
            let variants = &p.enums[*id].variants;
            let ok = variants.iter().position(|v| v.name == "Ok" && v.fields.len() == 1)?;
            let err = variants.iter().position(|v| v.name == "Err" && v.fields.len() == 1)?;
            (variants.len() == 2).then_some((*id, ok, err))
        };
        let (Some((id, ok_tag, err_tag)), Some((ret_enum, _, ret_err_tag))) =
            (shape(&self.program, &value.ty), shape(&self.program, &self.ret))
        else {
            return self.error("E0404", span, "`?` needs an `enum { Ok(T), Err(E) }` value in a function that returns such an enum");
        };
        let err_ty = self.program.enums[id].variants[err_tag].fields[0].0.clone();
        let ret_err_ty = self.program.enums[ret_enum].variants[ret_err_tag].fields[0].0.clone();
        self.expect_type(&ret_err_ty, &err_ty, span);
        let ty = self.program.enums[id].variants[ok_tag].fields[0].0.clone();
        Expr { ty, span, kind: ExprKind::Try { value: Box::new(value), ok_tag, err_tag, ret_enum, ret_err_tag } }
    }
}

fn const_type(v: &Value) -> Type {
    match v {
        Value::Int(_) => Type::Int,
        Value::Float(_) => Type::Float,
        Value::Bool(_) => Type::Bool,
        Value::Str(_) => Type::Str,
    }
}
