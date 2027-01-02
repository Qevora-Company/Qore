//! Method calls, lists, and suggestions for misspelled names.

use super::*;
use crate::library::{self, Kind};

/// Methods of the built-in types, for suggestions.
const NUMBER: &[&str] = &["abs", "min", "max", "to_text"];
const VEC: &[&str] = &[
    "push", "pop", "get", "set", "len", "is_empty", "clear", "reserve", "capacity", "clone", "map", "filter", "sort", "join", "to_text",
    "to_json",
];
const TEXT: &[&str] = &["append", "len", "is_empty", "clear", "reserve", "capacity", "clone", "to_text", "to_json"];

/// Names that other languages use for Qore's types and functions.
const FOREIGN_TYPES: &[(&str, &str)] = &[
    ("i8", "int"),
    ("i16", "int"),
    ("i32", "int"),
    ("i64", "int"),
    ("u8", "int"),
    ("u16", "int"),
    ("u32", "int"),
    ("u64", "int"),
    ("usize", "int"),
    ("isize", "int"),
    ("long", "int"),
    ("integer", "int"),
    ("number", "float"),
    ("f32", "float"),
    ("f64", "float"),
    ("double", "float"),
    ("boolean", "bool"),
    ("string", "text"),
    ("String", "text"),
    ("Vec", "vec"),
    ("list", "vec"),
];
const FUNCTIONS: &[&str] = &["print", "write", "len", "clone", "panic", "assert", "float", "int", "text_new"];
/// Words that a lone name can be a misspelling of.
const WORDS: &[&str] = &["break", "continue", "return", "true", "false"];

pub(super) fn block(stmts: Vec<Stmt>, tail: Expr) -> Expr {
    let (ty, span) = (tail.ty.clone(), tail.span);
    let block = Block { stmts, tail: Some(Box::new(tail)), ty: ty.clone() };
    Expr { ty, span, kind: ExprKind::Block(block) }
}

pub(super) fn sequence(stmts: Vec<Stmt>, span: Span) -> Expr {
    Expr { ty: Type::Unit, span, kind: ExprKind::Block(Block { stmts, tail: None, ty: Type::Unit }) }
}

pub(super) fn int(n: i64, span: Span) -> Expr {
    Expr { ty: Type::Int, span, kind: ExprKind::Int(n) }
}

impl Checker<'_> {
    // ----- compiler-made locals -----

    /// Keep `value` in a local that the program cannot name.
    pub(super) fn bind_temp(&mut self, value: Expr, stmts: &mut Vec<Stmt>) -> Expr {
        let (ty, span) = (value.ty.clone(), value.span);
        let id = self.temp(ty.clone(), LocalKind::Let, span);
        stmts.push(Stmt::Let(id, value));
        Expr { ty, span, kind: ExprKind::Local(id) }
    }

    pub(super) fn temp(&mut self, ty: Type, kind: LocalKind, span: Span) -> usize {
        self.locals.push(Local { name: "_".into(), ty, kind, span });
        self.locals.len() - 1
    }

    /// A part of `base`. If that is a temporary which owns memory, it gets a
    /// name, so that what is left of it is freed.
    pub(super) fn part(&mut self, base: Expr, ty: Type, span: Span, part: impl FnOnce(Expr) -> ExprKind) -> Expr {
        if is_place(&base) || !self.program.owns(&base.ty) {
            return Expr { ty, span, kind: part(base) };
        }
        let mut stmts = Vec::new();
        let base = self.bind_temp(base, &mut stmts);
        let mut out = Expr { ty, span, kind: part(base) };
        if self.program.owns(&out.ty) {
            out = Expr { ty: out.ty.clone(), span, kind: ExprKind::Take(Box::new(out)) };
        }
        block(stmts, out)
    }

    /// Operations need an owner with a place. Give temporaries one, which
    /// also frees them when the operation is done.
    pub(super) fn with_owner(&mut self, owner: Expr, ty: Type, build: impl FnOnce(&mut Self, Expr, Type) -> Expr) -> Expr {
        if !self.program.owns(&owner.ty) || is_place(&owner) {
            return build(self, owner, ty);
        }
        let mut stmts = Vec::new();
        let owner = self.bind_temp(owner, &mut stmts);
        let tail = build(self, owner, ty);
        block(stmts, tail)
    }

    /// Make a place cheap and safe to mention repeatedly: compute its indexes
    /// once, and store it if it is not a place.
    pub(super) fn stable(&mut self, e: Expr, stmts: &mut Vec<Stmt>) -> Expr {
        if !is_place(&e) {
            return self.bind_temp(e, stmts);
        }
        let kind = match e.kind {
            ExprKind::Field(base, offset) => ExprKind::Field(Box::new(self.stable(*base, stmts)), offset),
            ExprKind::Index(base, index) => {
                let base = self.stable(*base, stmts);
                let index = if matches!(index.kind, ExprKind::Int(_)) { *index } else { self.bind_temp(*index, stmts) };
                ExprKind::Index(Box::new(base), Box::new(index))
            }
            other => other,
        };
        Expr { kind, ..e }
    }

    // ----- lists -----

    fn fill_vec(&mut self, elem: &Type, stmts: &mut Vec<Stmt>, span: Span) -> Expr {
        let ty = Type::Vec(Box::new(elem.clone()));
        self.bind_temp(Expr { ty, span, kind: ExprKind::Builtin(Builtin::VecNew, Vec::new()) }, stmts)
    }

    fn finish_vec(stmts: Vec<Stmt>, list: Expr) -> Expr {
        let kind = match list.kind {
            ExprKind::Local(id) => ExprKind::Move(id),
            other => other,
        };
        block(stmts, Expr { kind, ..list })
    }

    /// `[a, b]` where a `vec` is expected.
    pub(super) fn vec_literal(&mut self, elem: &Type, values: &[ast::Expr], span: Span) -> Expr {
        if values.is_empty() {
            // The same as `vec_new()`: there is nothing to build in a temporary.
            let ty = Type::Vec(Box::new(elem.clone()));
            return Expr { ty, span, kind: ExprKind::Builtin(Builtin::VecNew, Vec::new()) };
        }
        let mut stmts = Vec::new();
        let list = self.fill_vec(elem, &mut stmts, span);
        for v in values {
            let v = self.value(v, Some(elem));
            self.expect_type(elem, &v.ty, v.span);
            stmts.push(push(&list, v, span));
        }
        Self::finish_vec(stmts, list)
    }

    /// `[value; count]` where a `vec` is expected. The count may be computed.
    pub(super) fn vec_repeat(&mut self, elem: &Type, value: &ast::Expr, count: &ast::Expr, span: Span) -> Expr {
        let value = self.value(value, Some(elem));
        self.expect_type(elem, &value.ty, value.span);
        let count = self.expr(count, Some(&Type::Int));
        self.expect_type(&Type::Int, &count.ty, count.span);
        let mut stmts = Vec::new();
        let value = self.bind_temp(value, &mut stmts);
        let count = self.bind_temp(count, &mut stmts);
        let list = self.fill_vec(elem, &mut stmts, span);
        let reserve = ExprKind::Builtin(Builtin::HeapReserve, vec![count.clone(), list.clone()]);
        stmts.push(Stmt::Expr(Expr { ty: Type::Unit, span, kind: reserve }));
        let value = if self.program.is_move(elem) {
            Expr { ty: elem.clone(), span, kind: ExprKind::Builtin(Builtin::Clone, vec![value]) }
        } else {
            value
        };
        let body = Block { stmts: vec![push(&list, value, span)], tail: None, ty: Type::Unit };
        let var = self.temp(Type::Int, LocalKind::Let, span);
        stmts.push(Stmt::For { var, start: int(0, span), end: count, inclusive: false, body, each: None });
        Self::finish_vec(stmts, list)
    }

    /// `for x in list`. Structs, lists and texts are borrowed from the list; other elements
    /// are copied.
    pub(super) fn for_each(&mut self, var: &ast::Ident, iter: &ast::Expr, body: &ast::Block) -> Stmt {
        let list = self.expr(iter, None);
        let span = list.span;
        let elem = match &list.ty {
            Type::Vec(elem) | Type::Array(elem, _) => (**elem).clone(),
            Type::Error | Type::Never => Type::Error,
            other => {
                let d = Diagnostic::new("E0225", span, format!("cannot loop over `{}`", self.name(other)));
                let before = Span { end: span.start, ..span };
                self.errors.push(match other {
                    Type::Int => d.with_fix("count from 0", vec![(before, "0..".into())]),
                    _ => d.with_note("`for` goes through a range such as `0..10`, an array or a `vec`"),
                });
                Type::Error
            }
        };
        let mut stmts = Vec::new();
        let list = self.stable(list, &mut stmts);
        let end = Expr { ty: Type::Int, span, kind: ExprKind::Builtin(Builtin::Len, vec![list.clone()]) };
        let index = self.temp(Type::Int, LocalKind::Let, span);
        let at = Expr { ty: Type::Int, span, kind: ExprKind::Local(index) };
        let kind = if self.program.is_aggregate(&elem) || elem.is_heap() { LocalKind::Ref { mutable: false } } else { LocalKind::Let };
        self.scopes.push(HashMap::new());
        let item = self.declare(var, elem.clone(), kind);
        self.loops.push(false);
        let body = self.block(body, Some(&Type::Unit));
        self.loops.pop();
        self.scopes.pop();
        let element = Expr { ty: elem, span, kind: ExprKind::Index(Box::new(list), Box::new(at)) };
        let each = Some((item, element));
        stmts.push(Stmt::For { var: index, start: int(0, span), end, inclusive: false, body, each });
        Stmt::Expr(sequence(stmts, span))
    }

    // ----- methods -----

    pub(super) fn method(
        &mut self,
        receiver: &ast::Expr,
        name: &ast::Ident,
        args: &[ast::Expr],
        target: Option<&ast::Path>,
        expected: Option<&Type>,
        span: Span,
    ) -> Expr {
        let receiver = self.expr(receiver, None);
        if matches!(receiver.ty, Type::Error | Type::Never) {
            return Expr { ty: Type::Error, span, kind: ExprKind::Unit };
        }
        if let Some(path) = target {
            if let Ok(Some(SymbolKind::Function(id))) = self.items.resolve(&self.module, &path.segments) {
                return self.invoke(id, &name.name, Some(receiver), args, span);
            }
        }
        let owner = match (&receiver.ty, self.instance(&receiver.ty)) {
            (_, Some((template, args))) => Some((template.clone(), args.clone())),
            (Type::Struct(id), _) => Some((self.program.structs[*id].name.clone(), Vec::new())),
            (Type::Enum(id), _) => Some((self.program.enums[*id].name.clone(), Vec::new())),
            _ => None,
        };
        if let Some((owner, given)) = &owner {
            let full = items::qualify(owner, &name.name);
            let templates = self.templates;
            if let Some(items::Symbol { kind: SymbolKind::Function(id), public }) = templates.symbols.get(&full).copied() {
                let decl = &templates.functions[id];
                if !public && !items::within(&self.module, &decl.module) {
                    return self.report(items::private(name));
                }
                let ast::ItemKind::Function(f) = &decl.item.kind else { unreachable!("function table holds functions") };
                if f.params.first().is_none_or(|p| p.name.name != "self") {
                    let m = format!("`{full}` does not take `self`; call it as `{full}(..)`");
                    return self.error("E0231", name.span, m);
                }
                if crate::specialize::generic(decl.item) {
                    return self.infer_call(id, given.clone(), Some(receiver), args, expected, (name.span, span));
                }
                if let Some(items::Symbol { kind: SymbolKind::Function(id), .. }) = self.items.symbols.get(&full).copied() {
                    return self.invoke(id, &name.name, Some(receiver), args, span);
                }
            }
        }
        let is_text = matches!(receiver.ty, Type::Text | Type::Str);
        if let Some(f) = Lib::find(&format!("text::{}", name.name)).filter(|_| is_text) {
            return self.library(f, Some(receiver), args, span);
        }
        let builtins = match &receiver.ty {
            Type::Vec(_) => VEC,
            Type::Text => TEXT,
            Type::Str => &["len", "is_empty", "to_text", "to_json"],
            Type::Array(..) => &["len", "is_empty", "clone", "to_text", "to_json"],
            Type::Int => &["abs", "min", "max", "to_float", "to_text"],
            Type::Float => &["sqrt", "abs", "min", "max", "to_int", "to_text"],
            Type::Unit => &[][..],
            Type::Task(_) => &["wait", "done"],
            _ => &["clone", "to_text", "to_json"],
        };
        if let (Type::Struct(id), None) = (&receiver.ty, builtins.iter().find(|b| **b == name.name)) {
            let field = self.program.structs[*id].fields.iter().find(|f| f.name == name.name && matches!(f.ty, Type::Fn(..)));
            if let Some(f) = field.cloned() {
                let value = Expr { ty: f.ty, span: name.span, kind: ExprKind::Field(Box::new(receiver), f.offset) };
                return self.call_value(value, &name.name, args, span);
            }
        }
        if builtins.contains(&name.name.as_str()) {
            let count = match name.name.as_str() {
                "set" => 2,
                "push" | "get" | "reserve" | "append" | "min" | "max" | "map" | "filter" | "join" => 1,
                _ => 0,
            };
            if args.len() != count {
                return self.error("E0229", span, format!("`{}` takes {count} argument(s), found {}", name.name, args.len()));
            }
            return self.builtin_method(receiver, &name.name, args, span);
        }
        let d = Diagnostic::new("E0234", name.span, format!("`{}` has no method `{}`", self.name(&receiver.ty), name.name));
        let is_field = matches!(&receiver.ty, Type::Struct(id) if self.program.structs[*id].fields.iter().any(|f| f.name == name.name));
        if is_field {
            return self.report(d.with_note(format!("`{0}` is a field; read it without `()`", name.name)));
        }
        let templates = self.templates;
        let prefix = owner.map(|(o, _)| format!("{o}::"));
        let own = templates.functions.iter().filter_map(|f| prefix.as_ref().and_then(|p| f.name.strip_prefix(p.as_str())));
        let library = library::public().filter_map(|f| f.name.strip_prefix("text::")).filter(|_| is_text);
        self.report(d.did_you_mean(name.span, closest(&name.name, own.chain(builtins.iter().copied()).chain(library))))
    }

    fn builtin_method(&mut self, receiver: Expr, name: &str, args: &[ast::Expr], span: Span) -> Expr {
        if let Type::Task(result) = &receiver.ty {
            let (b, ty) = if name == "wait" { (Builtin::TaskWait, (**result).clone()) } else { (Builtin::TaskDone, Type::Bool) };
            return Expr { ty, span, kind: ExprKind::Builtin(b, vec![receiver]) };
        }
        if matches!(name, "map" | "filter") {
            return self.each_through(receiver, name == "map", &args[0], span);
        }
        match (name, &receiver.ty) {
            ("sort", Type::Vec(elem)) => {
                let function = match **elem {
                    Type::Int => "_list::sort_int",
                    Type::Float => "_list::sort_float",
                    Type::Text => "_list::sort_text",
                    _ => {
                        let m = format!("only lists of `int`, `float` or `text` can be sorted, not `{}`", self.name(&receiver.ty));
                        return self.error("E0210", span, m);
                    }
                };
                if !is_place(&receiver) {
                    return self.error("E0260", receiver.span, "this sorts the list where it is, so put it into a variable first");
                }
                self.require_mutable(&receiver, "sort");
                let f = Lib::find(function).expect("the library has it");
                return Expr { ty: Type::Unit, span, kind: ExprKind::Builtin(Builtin::Lib(f), vec![receiver]) };
            }
            ("join", Type::Vec(elem)) => {
                if **elem != Type::Text {
                    let m = format!("only a `vec[text]` can be joined, not `{}`", self.name(&receiver.ty));
                    return self.error("E0210", span, m);
                }
                let f = Lib::find("_list::join").expect("the library has it");
                return self.library(f, Some(receiver), args, span);
            }
            _ => {}
        }
        let b = match name {
            "len" => Builtin::Len,
            "clone" => Builtin::Clone,
            "to_float" => Builtin::ToFloat,
            "to_int" => Builtin::ToInt,
            "sqrt" => Builtin::Sqrt,
            "push" => return self.heap_operation(Builtin::VecPush, receiver, args, span),
            "pop" => return self.heap_operation(Builtin::VecPop, receiver, args, span),
            "get" => return self.heap_operation(Builtin::VecGet, receiver, args, span),
            "set" => return self.heap_operation(Builtin::VecSet, receiver, args, span),
            "append" => return self.heap_operation(Builtin::TextAppend, receiver, args, span),
            "clear" => return self.heap_operation(Builtin::HeapClear, receiver, args, span),
            "reserve" => return self.heap_operation(Builtin::HeapReserve, receiver, args, span),
            "capacity" => return self.heap_operation(Builtin::HeapCapacity, receiver, args, span),
            "is_empty" => {
                let len = self.unary_builtin(Builtin::Len, receiver, span);
                let kind = ExprKind::Binary(BinOp::Eq, Box::new(len), Box::new(int(0, span)));
                return Expr { ty: Type::Bool, span, kind };
            }
            "to_json" => return self.json_of(receiver, span),
            "to_text" if receiver.ty != Type::Text => return self.text_of(receiver, span),
            "to_text" => Builtin::Clone,
            _ => return self.number_method(receiver, name, args, span),
        };
        self.unary_builtin(b, receiver, span)
    }

    /// `abs`, `min` and `max`.
    fn number_method(&mut self, receiver: Expr, name: &str, args: &[ast::Expr], span: Span) -> Expr {
        debug_assert!(NUMBER.contains(&name));
        let ty = receiver.ty.clone();
        let mut stmts = Vec::new();
        let a = self.bind_temp(receiver, &mut stmts);
        let (cond, then) = match args.first() {
            Some(other) => {
                let b = self.expr(other, Some(&ty));
                self.expect_type(&ty, &b.ty, b.span);
                let b = self.bind_temp(b, &mut stmts);
                let op = if name == "min" { BinOp::Lt } else { BinOp::Gt };
                (ExprKind::Binary(op, Box::new(b.clone()), Box::new(a.clone())), b)
            }
            None => {
                let zero = match ty {
                    Type::Float => Expr { ty: Type::Float, span, kind: ExprKind::Float(0.0) },
                    _ => int(0, span),
                };
                let negated = ExprKind::Unary(UnOp::Neg, Box::new(a.clone()));
                (ExprKind::Binary(BinOp::Lt, Box::new(a.clone()), Box::new(zero)), Expr { ty: ty.clone(), span, kind: negated })
            }
        };
        let cond = Box::new(Expr { ty: Type::Bool, span, kind: cond });
        let then = Block { stmts: Vec::new(), tail: Some(Box::new(then)), ty: ty.clone() };
        block(stmts, Expr { ty, span, kind: ExprKind::If { cond, then, otherwise: Some(Box::new(a)) } })
    }

    /// Call a library function. A method call passes its receiver separately.
    pub(super) fn library(&mut self, f: Lib, receiver: Option<Expr>, args: &[ast::Expr], span: Span) -> Expr {
        let def = f.get();
        let implied = usize::from(receiver.is_some());
        if def.params.len() != args.len() + implied {
            let name = def.name.trim_start_matches("text::");
            let m = format!("`{name}` takes {} argument(s), found {}", def.params.len() - implied, args.len());
            return self.report(Diagnostic::new("E0229", span, m).with_note(format!("declared as `{}`", def.signature)));
        }
        let mut stmts = Vec::new();
        let mut out = Vec::new();
        out.extend(receiver.map(|r| self.hold(r, &mut stmts)));
        for (arg, kind) in args.iter().zip(&def.params[implied..]) {
            let expected = match kind {
                Kind::Int => Type::Int,
                Kind::Float => Type::Float,
                Kind::Bool => Type::Bool,
                Kind::Words | Kind::List => Type::Vec(Box::new(Type::Text)),
                Kind::Str | Kind::Out => Type::Str,
            };
            // Without a hint a text literal stays a constant.
            let value = self.expr(arg, Some(&expected).filter(|t| **t != Type::Str));
            if *kind == Kind::Str {
                if !matches!(value.ty, Type::Str | Type::Text | Type::Error | Type::Never) {
                    let m = format!("expected `str` or `text`, found `{}`", self.name(&value.ty));
                    let (before, after) = (Span { end: value.span.start, ..value.span }, Span { start: value.span.end, ..value.span });
                    let fix = vec![(before, "\"{".into()), (after, "}\"".into())];
                    self.report(Diagnostic::new("E0210", value.span, m).with_fix("put it in a string", fix));
                }
            } else {
                self.expect_type(&expected, &value.ty, value.span);
            }
            out.push(self.hold(value, &mut stmts));
        }
        let call = Expr { ty: def.ret.clone(), span, kind: ExprKind::Builtin(Builtin::Lib(f), out) };
        if stmts.is_empty() {
            call
        } else {
            block(stmts, call)
        }
    }

    // ----- suggestions -----

    /// Replace the last part of `p` by a similar name from the same module.
    fn similar(&self, module: &str, p: &ast::Path, wanted: impl Fn(SymbolKind) -> bool, extra: &[&str]) -> Option<String> {
        let (last, prefix) = p.segments.split_last()?;
        let mut written: Vec<&str> = prefix.iter().map(|s| s.name.as_str()).collect();
        let scopes: Vec<String> = if prefix.is_empty() {
            vec![module.to_string(), String::new()]
        } else {
            vec![items::qualify(module, &p.text()), p.text()]
                .into_iter()
                .filter_map(|full| full.rsplit_once("::").map(|(scope, _)| scope.to_string()))
                .collect()
        };
        let templates = self.templates;
        let mut names: Vec<&str> = templates
            .symbols
            .iter()
            .filter(|(_, s)| wanted(s.kind))
            .filter_map(|(name, _)| {
                let (scope, short) = name.rsplit_once("::").unwrap_or(("", name));
                scopes.iter().any(|s| s == scope).then_some(short)
            })
            .collect();
        for decl in &templates.enums {
            if let ast::ItemKind::Enum { variants, .. } = &decl.item.kind {
                if !prefix.is_empty() && scopes.contains(&decl.name) && wanted(SymbolKind::Function(0)) {
                    names.extend(variants.iter().map(|v| v.name.name.as_str()));
                }
            }
        }
        if prefix.is_empty() {
            names.extend(extra);
        }
        names.sort_unstable();
        written.push(closest(&last.name, names)?);
        Some(written.join("::"))
    }

    pub(super) fn similar_type(&self, module: &str, p: &ast::Path) -> Option<String> {
        if let [only] = p.segments.as_slice() {
            if let Some((_, ours)) = FOREIGN_TYPES.iter().find(|(theirs, _)| *theirs == only.name) {
                return Some((*ours).to_string());
            }
        }
        let wanted = |k| matches!(k, SymbolKind::Struct(_) | SymbolKind::Enum(_));
        self.similar(module, p, wanted, &["int", "float", "bool", "str", "text"])
    }

    pub(super) fn similar_value(&self, p: &ast::Path) -> Option<String> {
        if let [only] = p.segments.as_slice() {
            let locals = self.scopes.iter().flat_map(|s| s.keys()).map(String::as_str);
            let mut locals: Vec<_> = locals.collect();
            locals.sort_unstable();
            if let Some(name) = closest(&only.name, locals) {
                return Some(name.to_string());
            }
        }
        let known: Vec<&str> = FUNCTIONS.iter().chain(WORDS).copied().collect();
        self.similar(&self.module, p, |k| matches!(k, SymbolKind::Function(_) | SymbolKind::Const(_)), &known)
    }
}

fn push(list: &Expr, value: Expr, span: Span) -> Stmt {
    let kind = ExprKind::Builtin(Builtin::VecPush, vec![value, list.clone()]);
    Stmt::Expr(Expr { ty: Type::Unit, span, kind })
}
