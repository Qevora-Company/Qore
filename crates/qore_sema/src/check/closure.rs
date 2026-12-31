//! Functions as values.
//!
//! A value of type `fn(A) -> B` is a number that says which function it is,
//! followed by copies of what a closure captured. Each closure becomes a
//! function that takes this value and then its parameters. A call goes through
//! one function for each type, which picks the closure by its number. So the
//! passes after this one only see structs, numbers and calls.

use super::method::{block, int};
use super::*;

/// The state of a function while a closure inside it is checked.
pub(super) struct Frame {
    locals: Vec<Local>,
    scopes: Vec<HashMap<String, usize>>,
    loops: Vec<bool>,
    ret: Type,
    declared_at: HashMap<usize, Span>,
    captures: Vec<Capture>,
    open_ret: bool,
}

/// A copy of the local `from` outside, in the local `to`.
pub(super) struct Capture {
    from: usize,
    to: usize,
    offset: u32,
}

pub(super) enum Extra {
    /// A closure or a named function, with the type of its value.
    Closure { ty: Type, number: i64, function: Function },
    /// Calls the closure with the right number.
    Dispatch(Type),
}

/// What is known about a parameter before the closure is checked.
type Hint = (Option<Type>, Option<bool>);

fn local(id: usize, ty: &Type, span: Span) -> Expr {
    Expr { ty: ty.clone(), span, kind: ExprKind::Local(id) }
}

impl Checker<'_> {
    fn extra_id(&self, index: usize) -> usize {
        self.items.functions.len() + index
    }

    fn swap_frame(&mut self, f: &mut Frame) {
        std::mem::swap(&mut self.locals, &mut f.locals);
        std::mem::swap(&mut self.scopes, &mut f.scopes);
        std::mem::swap(&mut self.loops, &mut f.loops);
        std::mem::swap(&mut self.ret, &mut f.ret);
        std::mem::swap(&mut self.declared_at, &mut f.declared_at);
        std::mem::swap(&mut self.captures, &mut f.captures);
        std::mem::swap(&mut self.open_ret, &mut f.open_ret);
    }

    /// Whether `name` is a variable with a function in it.
    pub(super) fn holds_function(&self, name: &str) -> bool {
        let here = self.lookup(name).map(|id| &self.locals[id]);
        let outside = || self.frames.iter().rev().find_map(|f| Some(&f.locals[f.scopes.iter().rev().find_map(|s| s.get(name).copied())?]));
        here.or_else(outside).is_some_and(|l| matches!(l.ty, Type::Fn(..)))
    }

    /// The local that holds a copy of the outside variable `name`.
    pub(super) fn capture(&mut self, name: &str, span: Span) -> Option<usize> {
        let mut outer = self.frames.pop()?;
        // Look in the function around this one, which may capture it as well.
        self.swap_frame(&mut outer);
        let found = self.lookup(name).or_else(|| self.capture(name, span)).map(|id| (id, self.locals[id].clone()));
        self.swap_frame(&mut outer);
        self.frames.push(outer);
        let (from, source) = found?;
        let words = self.program.words(&source.ty);
        let offset = 1 + self.captures.iter().map(|c| self.program.words(&self.locals[c.to].ty)).sum::<u32>();
        let id = self.locals.len();
        let mut ty = source.ty.clone();
        if matches!(ty, Type::Fn(..)) {
            let d = Diagnostic::new("E0236", span, format!("a closure cannot capture another function, `{name}`"));
            self.errors.push(d.with_related(source.span, "declared here").with_note("pass it as a parameter"));
            ty = Type::Error;
        } else if ty.is_heap() {
            let m = format!("a closure cannot capture `{name}`, a `{}`", self.name(&ty));
            let d = Diagnostic::new("E0236", span, m).with_related(source.span, "declared here");
            self.errors
                .push(d.with_note("a closure keeps copies of numbers, `bool`, `str` and small structs; pass the rest as a parameter"));
            ty = Type::Error;
        } else if offset + words > 1 + CAPTURE_WORDS {
            let m = format!("this closure captures too much: `{name}` does not fit");
            let d = Diagnostic::new("E0236", span, m).with_related(source.span, "declared here");
            let limit = CAPTURE_WORDS;
            self.errors.push(d.with_note(format!("a closure has room for {limit} numbers; pass the rest as parameters")));
            ty = Type::Error;
        }
        self.locals.push(Local { ty, kind: LocalKind::Let, ..source });
        self.scopes[0].insert(name.to_string(), id);
        self.captures.push(Capture { from, to: id, offset });
        Some(id)
    }

    /// Check `|a, b| ..`. `ret` is the result that its user needs, if known.
    pub(super) fn closure(&mut self, c: &ast::Closure, hints: &[Hint], ret: Option<&Type>, span: Span) -> Expr {
        if !hints.is_empty() && hints.len() != c.params.len() {
            let m = format!("this closure gets {} value(s), but takes {}", hints.len(), c.params.len());
            return self.error("E0229", span, m);
        }
        let module = self.module.clone();
        let mut params = Vec::new();
        for (i, (name, written)) in c.params.iter().enumerate() {
            let hint = hints.get(i).cloned().unwrap_or((None, None));
            let param = match written {
                Some(ast::TypeExpr::Ref { mutable, inner, .. }) => (self.resolve_type(&module, inner), Some(*mutable)),
                Some(t) => (self.resolve_type(&module, t), None),
                None => match hint {
                    (Some(ty), by) => (ty, by),
                    (None, _) => {
                        let d = Diagnostic::new("E0236", name.span, format!("write the type of `{}`", name.name));
                        self.errors.push(d.with_note(format!("as in `|{}: int| ..`, because nothing here says what it is", name.name)));
                        (Type::Error, None)
                    }
                },
            };
            params.push(param);
        }
        let ret = match &c.ret {
            Some(t) => Some(self.resolve_type(&module, t)),
            None => ret.cloned(),
        };
        let mut frame = Frame {
            locals: Vec::new(),
            scopes: vec![HashMap::new()],
            loops: Vec::new(),
            ret: ret.clone().unwrap_or(Type::Error),
            declared_at: HashMap::new(),
            captures: Vec::new(),
            open_ret: ret.is_none(),
        };
        self.swap_frame(&mut frame);
        self.frames.push(frame);

        // Its own value comes first. Its type is filled in below.
        let me = self.temp(Type::Error, LocalKind::Ref { mutable: false }, span);
        for ((name, _), (ty, by)) in c.params.iter().zip(&params) {
            if self.lookup(&name.name).is_some() {
                self.error("E0202", name.span, format!("duplicate parameter `{}`", name.name));
            }
            let kind = by.map_or(LocalKind::Let, |mutable| LocalKind::Ref { mutable });
            self.declare(name, ty.clone(), kind);
        }
        let discard = ret == Some(Type::Unit);
        let body = if discard { self.expr(&c.body, Some(&Type::Unit)) } else { self.value(&c.body, ret.as_ref()) };
        let result = match &ret {
            Some(t) if discard || body.ty == Type::Never => t.clone(),
            Some(t) => {
                self.expect_type(t, &body.ty, body.span);
                t.clone()
            }
            None if body.ty == Type::Never => Type::Unit,
            None => body.ty.clone(),
        };

        let failed = result == Type::Error || params.iter().any(|p| p.0 == Type::Error);
        let ty = Type::function(params, result.clone());
        self.locals[me].ty = ty.clone();
        let mut frame = self.frames.pop().expect("the function around the closure");
        self.swap_frame(&mut frame);
        let Frame { locals, captures, .. } = frame;

        let mut stmts = Vec::new();
        let mut kept = Vec::new();
        for c in &captures {
            let kept_ty = locals[c.to].ty.clone();
            let copy = |e: Expr, aggregate: bool| {
                if aggregate {
                    Expr { ty: e.ty.clone(), span, kind: ExprKind::Builtin(Builtin::Clone, vec![e]) }
                } else {
                    e
                }
            };
            let aggregate = self.program.is_move(&kept_ty);
            let inside = Expr { ty: kept_ty.clone(), span, kind: ExprKind::Field(Box::new(local(me, &ty, span)), c.offset) };
            stmts.push(Stmt::Let(c.to, copy(inside, aggregate)));
            kept.push((c.offset, copy(local(c.from, &kept_ty, span), aggregate)));
        }
        let value = result != Type::Unit;
        let body_ty = if value { body.ty.clone() } else { Type::Unit };
        let body = if value {
            Block { stmts, tail: Some(Box::new(body)), ty: body_ty }
        } else {
            stmts.push(Stmt::Expr(body));
            Block { stmts, tail: None, ty: Type::Unit }
        };
        if failed {
            return Expr { ty: Type::Error, span, kind: ExprKind::Unit };
        }
        let name = format!("{}::closure {}", self.function, self.extra.len());
        let function = Function { name, locals, params: 1 + c.params.len(), ret: result, body, span };
        self.function_made(ty, function, kept, span)
    }

    /// The value of a new closure.
    fn function_made(&mut self, ty: Type, function: Function, mut kept: Vec<(u32, Expr)>, span: Span) -> Expr {
        let number = self.extra.len() as i64;
        self.extra.push(Extra::Closure { ty: ty.clone(), number, function });
        // The rest is zero, so that equal programs do equal things.
        let used = kept.iter().map(|(offset, e)| offset + self.program.words(&e.ty)).max().unwrap_or(1);
        kept.insert(0, (0, int(number, span)));
        kept.extend((used..=CAPTURE_WORDS).map(|offset| (offset, int(0, span))));
        Expr { ty, span, kind: ExprKind::StructLit(kept) }
    }

    /// The name of a function, used as a value.
    pub(super) fn function_value(&mut self, id: usize, span: Span) -> Expr {
        let params = self.signatures[id].params.clone();
        let ret = self.signatures[id].ret.clone();
        let types: Vec<_> = params.iter().map(|(t, kind)| (t.clone(), reference(kind))).collect();
        if ret == Type::Error || types.iter().any(|t| t.0 == Type::Error) {
            return Expr { ty: Type::Error, span, kind: ExprKind::Unit };
        }
        let ty = Type::function(types.clone(), ret.clone());
        let name = format!("{} as a value", self.items.functions[id].name);
        let known = self.extra.iter().find_map(|e| match e {
            Extra::Closure { number, function, .. } if function.name == name => Some(*number),
            _ => None,
        });
        if let Some(number) = known {
            let kept = (0..=CAPTURE_WORDS).map(|offset| (offset, int(if offset == 0 { number } else { 0 }, span))).collect();
            return Expr { ty, span, kind: ExprKind::StructLit(kept) };
        }
        let (locals, args) = self.pass_on(&ty, &types, span);
        let call = Expr { ty: ret.clone(), span, kind: ExprKind::Call(id, args) };
        let function = Function { name, params: locals.len(), locals, body: body_of(call, &ret), ret, span };
        self.function_made(ty, function, Vec::new(), span)
    }

    /// Parameters of a function that hands them to another one.
    fn pass_on(&self, ty: &Type, types: &[(Type, Option<bool>)], span: Span) -> (Vec<Local>, Vec<Arg>) {
        let mut locals = vec![Local { name: "_".into(), ty: ty.clone(), kind: LocalKind::Ref { mutable: false }, span }];
        let mut args = Vec::new();
        for (t, by) in types {
            let id = locals.len();
            let kind = by.map_or(LocalKind::Let, |mutable| LocalKind::Ref { mutable });
            locals.push(Local { name: "_".into(), ty: t.clone(), kind, span });
            let mut value = local(id, t, span);
            args.push(match by {
                Some(mutable) => Arg::Ref { mutable: *mutable, place: value },
                None => {
                    if self.program.is_move(t) {
                        value.kind = ExprKind::Move(id);
                    }
                    Arg::Value(value)
                }
            });
        }
        (locals, args)
    }

    /// The function that calls values of type `ty`.
    fn dispatch(&mut self, ty: &Type) -> usize {
        let known = self.extra.iter().position(|e| matches!(e, Extra::Dispatch(t) if t == ty));
        let index = known.unwrap_or_else(|| {
            self.extra.push(Extra::Dispatch(ty.clone()));
            self.extra.len() - 1
        });
        self.extra_id(index)
    }

    pub(super) fn call_value(&mut self, f: Expr, name: &str, args: &[ast::Expr], span: Span) -> Expr {
        let Type::Fn(signature) = f.ty.clone() else { return Expr { ty: Type::Error, span, kind: ExprKind::Unit } };
        let FnType { params, ret } = *signature;
        if params.len() != args.len() {
            let m = format!("`{name}` takes {} argument(s), found {}", params.len(), args.len());
            return self.report(Diagnostic::new("E0229", span, m).with_note(format!("its type is `{}`", self.name(&f.ty))));
        }
        let id = self.dispatch(&f.ty);
        let mut out = vec![Arg::Ref { mutable: false, place: f }];
        for (a, (ty, by)) in args.iter().zip(params) {
            out.push(match by {
                Some(mutable) => self.ref_arg(a, &ty, mutable),
                None => {
                    let v = self.value(a, Some(&ty));
                    self.expect_type(&ty, &v.ty, v.span);
                    Arg::Value(v)
                }
            });
        }
        Expr { ty: ret, span, kind: ExprKind::Call(id, out) }
    }

    /// `list.map(f)` and `list.filter(f)`.
    pub(super) fn each_through(&mut self, list: Expr, map: bool, f: &ast::Expr, span: Span) -> Expr {
        let Type::Vec(elem) = list.ty.clone() else { unreachable!("only lists have these methods") };
        let mut stmts = Vec::new();
        let list = self.stable(list, &mut stmts);
        // Structs are borrowed from the list, as in a `for` loop.
        let aggregate = self.program.is_move(&elem);
        let by = aggregate.then_some(false);
        let want = if map { None } else { Some(Type::Bool) };
        let f = match &f.kind {
            ast::ExprKind::Closure(c) => self.closure(c, &[(Some((*elem).clone()), by)], want.as_ref(), f.span),
            _ => self.value(f, None),
        };
        let name = if map { "map" } else { "filter" };
        let (by, result) = match &f.ty {
            Type::Fn(s) if matches!(s.params.as_slice(), [(t, by)] if *t == *elem && *by != Some(true)) => (s.params[0].1, s.ret.clone()),
            Type::Error | Type::Never => return Expr { ty: Type::Error, span, kind: ExprKind::Unit },
            other => {
                let mark = if aggregate { "&" } else { "" };
                let m = format!("`{name}` needs a function that takes one `{mark}{}`, found `{}`", self.name(&elem), self.name(other));
                return self.error("E0210", f.span, m);
            }
        };
        if !map {
            self.expect_type(&Type::Bool, &result, f.span);
        }
        let made = if map { result } else { (*elem).clone() };
        if made.is_heap() || made == Type::Unit {
            let m = format!("a `vec` cannot hold `{}`", self.name(&made));
            return self
                .report(Diagnostic::new("E0260", f.span, m).with_note("use a `for` loop, and append to one `text` or print each value"));
        }
        let id = self.dispatch(&f.ty);
        let f = self.bind_temp(f, &mut stmts);
        let out_ty = Type::Vec(Box::new(made.clone()));
        let out = self.bind_temp(Expr { ty: out_ty.clone(), span, kind: ExprKind::Builtin(Builtin::VecNew, Vec::new()) }, &mut stmts);
        let index = self.temp(Type::Int, LocalKind::Let, span);
        let is_ref = self.program.is_aggregate(&elem);
        let item = self.temp((*elem).clone(), if is_ref { LocalKind::Ref { mutable: false } } else { LocalKind::Let }, span);
        let at = |e: &Type| local(item, e, span);
        let copy = |e: Expr| if aggregate { Expr { ty: e.ty.clone(), span, kind: ExprKind::Builtin(Builtin::Clone, vec![e]) } } else { e };
        let arg = if by.is_some() { Arg::Ref { mutable: false, place: at(&elem) } } else { Arg::Value(copy(at(&elem))) };
        let ret = if map { made.clone() } else { Type::Bool };
        let call = Expr { ty: ret, span, kind: ExprKind::Call(id, vec![Arg::Ref { mutable: false, place: f }, arg]) };
        let push =
            |value: Expr| Stmt::Expr(Expr { ty: Type::Unit, span, kind: ExprKind::Builtin(Builtin::VecPush, vec![value, out.clone()]) });
        let step = if map {
            push(call)
        } else {
            let then = Block { stmts: vec![push(copy(at(&elem)))], tail: None, ty: Type::Unit };
            Stmt::Expr(Expr { ty: Type::Unit, span, kind: ExprKind::If { cond: Box::new(call), then, otherwise: None } })
        };
        let end = Expr { ty: Type::Int, span, kind: ExprKind::Builtin(Builtin::Len, vec![list.clone()]) };
        let element = Expr { ty: (*elem).clone(), span, kind: ExprKind::Index(Box::new(list), Box::new(local(index, &Type::Int, span))) };
        let body = Block { stmts: vec![step], tail: None, ty: Type::Unit };
        stmts.push(Stmt::For { var: index, start: int(0, span), end, inclusive: false, body, each: Some((item, element)) });
        let ExprKind::Local(id) = out.kind else { unreachable!("a new list is a local") };
        block(stmts, Expr { ty: out_ty, span, kind: ExprKind::Move(id) })
    }

    /// Add closures, and what calls them, to the program.
    pub(super) fn finish_closures(&mut self) {
        let extra = std::mem::take(&mut self.extra);
        let base = self.items.functions.len();
        let mut out = Vec::new();
        for (n, e) in extra.iter().enumerate() {
            let ty = match e {
                Extra::Closure { function, .. } => {
                    out.push(function.clone());
                    continue;
                }
                Extra::Dispatch(ty) => ty,
            };
            let Type::Fn(signature) = ty else { unreachable!("only functions are called") };
            let FnType { params: types, ret } = signature.as_ref();
            let span = Span::default();
            let (locals, args) = self.pass_on(ty, types, span);
            let me = local(0, ty, span);
            let mut arms = Vec::new();
            for (index, other) in extra.iter().enumerate() {
                let Extra::Closure { ty: t, number, .. } = other else { continue };
                if t == ty {
                    let mut all = vec![Arg::Ref { mutable: false, place: me.clone() }];
                    all.extend(args.iter().cloned());
                    let call = Expr { ty: ret.clone(), span, kind: ExprKind::Call(base + index, all) };
                    arms.push(Arm { pattern: Pattern::Int(*number), body: call });
                }
            }
            // Every value has one of the numbers, so the last needs no test.
            match arms.last_mut() {
                Some(last) => last.pattern = Pattern::Any,
                None => {
                    let why = Expr { ty: Type::Str, span, kind: ExprKind::Str("no function of this type exists".into()) };
                    let stop = Expr { ty: Type::Never, span, kind: ExprKind::Builtin(Builtin::Panic, vec![why]) };
                    arms.push(Arm { pattern: Pattern::Any, body: stop });
                }
            }
            let number = Expr { ty: Type::Int, span, kind: ExprKind::Field(Box::new(me), 0) };
            let pick = Expr { ty: ret.clone(), span, kind: ExprKind::Match { scrutinee: Box::new(number), arms } };
            let name = format!("call {} {n}", self.name(ty));
            out.push(Function { name, params: locals.len(), locals, body: body_of(pick, ret), ret: ret.clone(), span });
        }
        self.program.functions.extend(out);
    }
}

fn reference(kind: &LocalKind) -> Option<bool> {
    match kind {
        LocalKind::Ref { mutable } => Some(*mutable),
        _ => None,
    }
}

fn body_of(e: Expr, ret: &Type) -> Block {
    if *ret == Type::Unit {
        Block { stmts: vec![Stmt::Expr(e)], tail: None, ty: Type::Unit }
    } else {
        Block { stmts: Vec::new(), ty: e.ty.clone(), tail: Some(Box::new(e)) }
    }
}
