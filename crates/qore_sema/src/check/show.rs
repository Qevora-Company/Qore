//! Turning values into text: `print`, strings with `{..}` parts, and
//! comparisons inside `assert`. Values are taken apart here, so the backend
//! only prints and appends scalars.

use super::method::{block, int, sequence};
use super::*;
use qore_syntax::ast::TemplatePart;

/// Statements that one value may expand to.
const MAX_PIECES: usize = 2000;

/// Where text goes.
#[derive(Clone)]
enum Sink {
    Output,
    /// A local of type `text`.
    Text(Expr),
}

enum Piece {
    Text(String),
    Value(Expr, Option<u8>),
    Json(Expr),
}

struct Writer {
    sink: Sink,
    stmts: Vec<Stmt>,
    /// Pieces written so far, including those in nested blocks.
    pieces: usize,
    /// Write JSON, which spells names and strings differently.
    json: bool,
}

impl Writer {
    fn put(&mut self, value: Expr, decimals: Option<u8>) {
        self.pieces += 1;
        let span = value.span;
        let ty = value.ty.clone();
        let mut args = vec![value];
        args.extend(decimals.map(|d| int(i64::from(d), span)));
        let builtin = match &self.sink {
            Sink::Text(text) if self.json && matches!(ty, Type::Str | Type::Text | Type::Float) => {
                args.push(text.clone());
                let name = if ty == Type::Float { "_json::float" } else { "_json::text" };
                Builtin::Lib(Lib::find(name).expect("the library has it"))
            }
            Sink::Output => Builtin::Write,
            Sink::Text(text) => {
                args.push(text.clone());
                match ty {
                    Type::Str => Builtin::TextAppend,
                    Type::Text => Builtin::TextAppendText,
                    _ => Builtin::Append,
                }
            }
        };
        self.stmts.push(Stmt::Expr(Expr { ty: Type::Unit, span, kind: ExprKind::Builtin(builtin, args) }));
    }

    /// Adjacent fixed text becomes one piece.
    fn put_str(&mut self, s: &str, span: Span) {
        if let Some(Stmt::Expr(Expr { kind: ExprKind::Builtin(Builtin::Write | Builtin::TextAppend, args), .. })) = self.stmts.last_mut() {
            if let Some(ExprKind::Str(last)) = args.first_mut().map(|a| &mut a.kind) {
                last.push_str(s);
                return;
            }
        }
        if !s.is_empty() {
            let json = std::mem::take(&mut self.json);
            self.put(Expr { ty: Type::Str, span, kind: ExprKind::Str(s.to_string()) }, None);
            self.json = json;
        }
    }
}

/// `geometry::Pair[int,str]` is written as `Pair`.
fn short_name(name: &str) -> &str {
    let base = name.split('[').next().unwrap_or(name);
    base.rsplit("::").next().unwrap_or(base)
}

/// Add fixed text, joined with fixed text before it.
fn add_text(pieces: &mut Vec<Piece>, s: &str) {
    match pieces.last_mut() {
        Some(Piece::Text(last)) => last.push_str(s),
        _ => pieces.push(Piece::Text(s.to_string())),
    }
}

impl Checker<'_> {
    /// Check the values of a template, and hold on to them so that each is
    /// computed once, in order, before any text is written.
    fn pieces(&mut self, parts: &[TemplatePart], stmts: &mut Vec<Stmt>) -> Vec<Piece> {
        let mut out = Vec::new();
        for part in parts {
            match part {
                TemplatePart::Text(text) => out.push(Piece::Text(text.clone())),
                TemplatePart::Value { expr, decimals } => {
                    let value = self.expr(expr, None);
                    if decimals.is_some() && !matches!(value.ty, Type::Float | Type::Error | Type::Never) {
                        let m = format!("only a `float` can be written with decimals, not `{}`", self.name(&value.ty));
                        self.error("E0230", value.span, m);
                    }
                    if value.ty == Type::Unit {
                        self.error("E0230", value.span, "this has no value to write");
                    }
                    out.push(Piece::Value(self.hold(value, stmts), *decimals));
                }
            }
        }
        out
    }

    pub(super) fn hold(&mut self, value: Expr, stmts: &mut Vec<Stmt>) -> Expr {
        let constant = matches!(value.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_));
        let fixed = matches!(value.kind, ExprKind::Local(id) if self.locals[id].kind == LocalKind::Let || value.ty.is_heap());
        if constant || fixed {
            value
        } else if self.program.is_move(&value.ty) {
            self.stable(value, stmts)
        } else {
            self.bind_temp(value, stmts)
        }
    }

    fn write_pieces(&mut self, pieces: Vec<Piece>, w: &mut Writer, span: Span) {
        for piece in pieces {
            match piece {
                Piece::Text(text) => w.put_str(&text, span),
                Piece::Value(value, decimals) => self.show(value, decimals, false, w, 0),
                Piece::Json(value) => {
                    w.json = true;
                    self.show(value, None, true, w, 0);
                    w.json = false;
                }
            }
        }
    }

    /// Write `value`, which must be a place unless it is a scalar.
    fn show(&mut self, value: Expr, decimals: Option<u8>, quoted: bool, w: &mut Writer, depth: usize) {
        let span = value.span;
        if depth > 8 || w.pieces > MAX_PIECES {
            if w.pieces <= MAX_PIECES || !self.errors.last().is_some_and(|d| d.span == span) {
                let m = format!("`{}` has too many parts to write", self.name(&value.ty));
                self.error("E0230", span, m);
            }
            return;
        }
        let ty = value.ty.clone();
        match &ty {
            Type::Str | Type::Text if quoted && !w.json => {
                w.put_str("\"", span);
                w.put(value, None);
                w.put_str("\"", span);
            }
            Type::Int | Type::Float | Type::Bool | Type::Str | Type::Text => w.put(value, decimals),
            Type::Task(_) => {
                self.error("E0230", span, "a task cannot be written; write what `.wait()` returns");
            }
            Type::Fn(..) => {
                self.error("E0230", span, "a function cannot be written; call it and write the result");
            }
            Type::Struct(id) => {
                let def = self.program.structs[*id].clone();
                let json = w.json;
                if !json {
                    w.put_str(short_name(&def.name), span);
                    w.put_str(" ", span);
                }
                w.put_str("{", span);
                for (i, field) in def.fields.iter().enumerate() {
                    if json {
                        w.put_str(if i == 0 { "\"" } else { ",\"" }, span);
                        w.put_str(&format!("{}\":", field.name), span);
                    } else {
                        w.put_str(if i == 0 { " " } else { ", " }, span);
                        w.put_str(&format!("{}: ", field.name), span);
                    }
                    let kind = ExprKind::Field(Box::new(value.clone()), field.offset);
                    self.show(Expr { ty: field.ty.clone(), span, kind }, decimals, true, w, depth + 1);
                }
                w.put_str(if def.fields.is_empty() || json { "}" } else { " }" }, span);
            }
            Type::Enum(id) => {
                let def = self.program.enums[*id].clone();
                let mut arms = Vec::new();
                for (tag, variant) in def.variants.iter().enumerate() {
                    let mut inner = Writer { sink: w.sink.clone(), stmts: Vec::new(), pieces: w.pieces, json: w.json };
                    let mut binds = Vec::new();
                    // As JSON, `Red` is "Red", `Circle(2)` is {"Circle":2} and
                    // `Box(1, 2)` is {"Box":[1,2]}.
                    let many = variant.fields.len() > 1;
                    let (open, comma, close) = match (w.json, variant.fields.is_empty()) {
                        (false, true) => ("", "", ""),
                        (false, false) => ("(", ", ", ")"),
                        (true, true) => ("\"", "", ""),
                        (true, false) if many => ("\":[", ",", "]}"),
                        (true, false) => ("\":", "", "}"),
                    };
                    if w.json {
                        inner.put_str(if variant.fields.is_empty() { "\"" } else { "{\"" }, span);
                    }
                    inner.put_str(&variant.name, span);
                    if variant.fields.is_empty() {
                        inner.put_str(open, span);
                    }
                    for (i, (ty, offset)) in variant.fields.iter().enumerate() {
                        inner.put_str(if i == 0 { open } else { comma }, span);
                        let kind = if self.program.is_move(ty) { LocalKind::Ref { mutable: false } } else { LocalKind::Let };
                        let local = self.temp(ty.clone(), kind, span);
                        binds.push((*offset, local));
                        self.show(Expr { ty: ty.clone(), span, kind: ExprKind::Local(local) }, decimals, true, &mut inner, depth + 1);
                    }
                    if !variant.fields.is_empty() {
                        inner.put_str(close, span);
                    }
                    w.pieces = inner.pieces;
                    arms.push(Arm { pattern: Pattern::Variant(tag, binds), body: sequence(inner.stmts, span) });
                }
                let kind = ExprKind::Match { scrutinee: Box::new(value), arms };
                w.stmts.push(Stmt::Expr(Expr { ty: Type::Unit, span, kind }));
            }
            Type::Array(elem, _) | Type::Vec(elem) => {
                w.put_str("[", span);
                let end = Expr { ty: Type::Int, span, kind: ExprKind::Builtin(Builtin::Len, vec![value.clone()]) };
                let var = self.temp(Type::Int, LocalKind::Let, span);
                let index = Expr { ty: Type::Int, span, kind: ExprKind::Local(var) };
                let mut comma = Writer { sink: w.sink.clone(), stmts: Vec::new(), pieces: w.pieces, json: w.json };
                comma.put_str(if w.json { "," } else { ", " }, span);
                let first = ExprKind::Binary(BinOp::Gt, Box::new(index.clone()), Box::new(int(0, span)));
                let cond = Box::new(Expr { ty: Type::Bool, span, kind: first });
                let then = Block { stmts: std::mem::take(&mut comma.stmts), tail: None, ty: Type::Unit };
                let comma_if = ExprKind::If { cond, then, otherwise: None };
                let mut inner = Writer { stmts: vec![Stmt::Expr(Expr { ty: Type::Unit, span, kind: comma_if })], ..comma };
                let kind = ExprKind::Index(Box::new(value), Box::new(index));
                self.show(Expr { ty: (**elem).clone(), span, kind }, decimals, true, &mut inner, depth + 1);
                w.pieces = inner.pieces;
                let body = Block { stmts: inner.stmts, tail: None, ty: Type::Unit };
                w.stmts.push(Stmt::For { var, start: int(0, span), end, inclusive: false, body, each: None });
                w.put_str("]", span);
            }
            Type::Unit | Type::Never | Type::Error => {}
        }
    }

    pub(super) fn print(&mut self, b: Builtin, arg: &ast::Expr, span: Span) -> Expr {
        let mut stmts = Vec::new();
        let pieces = match &arg.kind {
            ast::ExprKind::Template(parts) => self.pieces(parts, &mut stmts),
            _ => {
                let arg = self.expr(arg, None);
                if matches!(arg.ty, Type::Int | Type::Float | Type::Bool | Type::Str | Type::Text | Type::Error | Type::Never) {
                    return self.with_owner(arg, Type::Unit, |_, arg, ty| Expr { ty, span, kind: ExprKind::Builtin(b, vec![arg]) });
                }
                if arg.ty == Type::Unit {
                    return self.error("E0230", arg.span, "this has no value to write");
                }
                vec![Piece::Value(self.hold(arg, &mut stmts), None)]
            }
        };
        let mut w = Writer { sink: Sink::Output, stmts, pieces: 0, json: false };
        self.write_pieces(pieces, &mut w, span);
        if b == Builtin::Print {
            w.put_str("\n", span);
        }
        sequence(w.stmts, span)
    }

    fn build_text(&mut self, pieces: Vec<Piece>, mut stmts: Vec<Stmt>, span: Span) -> Expr {
        let mut pieces = pieces.into_iter().peekable();
        let start = match pieces.next_if(|p| matches!(p, Piece::Text(_))) {
            Some(Piece::Text(text)) => text,
            _ => String::new(),
        };
        let start = Expr { ty: Type::Str, span, kind: ExprKind::Str(start) };
        let new = Expr { ty: Type::Text, span, kind: ExprKind::Builtin(Builtin::TextNew, vec![start]) };
        let text = self.bind_temp(new, &mut stmts);
        let mut w = Writer { sink: Sink::Text(text.clone()), stmts, pieces: 0, json: false };
        self.write_pieces(pieces.collect(), &mut w, span);
        let kind = match text.kind {
            ExprKind::Local(id) => ExprKind::Move(id),
            other => other,
        };
        block(w.stmts, Expr { kind, ..text })
    }

    pub(super) fn template(&mut self, parts: &[TemplatePart], span: Span) -> Expr {
        let mut stmts = Vec::new();
        let pieces = self.pieces(parts, &mut stmts);
        self.build_text(pieces, stmts, span)
    }

    pub(super) fn text_of(&mut self, value: Expr, span: Span) -> Expr {
        let mut stmts = Vec::new();
        let value = self.hold(value, &mut stmts);
        self.build_text(vec![Piece::Value(value, None)], stmts, span)
    }

    pub(super) fn json_of(&mut self, value: Expr, span: Span) -> Expr {
        let mut stmts = Vec::new();
        let value = self.hold(value, &mut stmts);
        self.build_text(vec![Piece::Json(value)], stmts, span)
    }

    /// `json { name: value, .. }`: the text of a JSON object.
    pub(super) fn json_literal(&mut self, fields: &[(ast::Ident, ast::Expr)], span: Span) -> Expr {
        let mut stmts = Vec::new();
        let mut pieces = Vec::new();
        self.json_fields(fields, &mut stmts, &mut pieces);
        self.build_text(pieces, stmts, span)
    }

    fn json_fields(&mut self, fields: &[(ast::Ident, ast::Expr)], stmts: &mut Vec<Stmt>, pieces: &mut Vec<Piece>) {
        let mut open = "{".to_string();
        let mut given = HashSet::new();
        for (name, value) in fields {
            if !given.insert(&name.name) {
                self.error("E0202", name.span, format!("field `{}` is given twice", name.name));
            }
            add_text(pieces, &format!("{open}\"{}\":", name.name));
            self.json_field(value, stmts, pieces);
            open = ",".into();
        }
        add_text(pieces, if fields.is_empty() { "{}" } else { "}" });
    }

    /// A value inside `json { .. }`, where lists may mix types and more JSON
    /// can be written in place.
    fn json_field(&mut self, value: &ast::Expr, stmts: &mut Vec<Stmt>, pieces: &mut Vec<Piece>) {
        match &value.kind {
            ast::ExprKind::Struct { path, fields, .. }
                if path.text() == "json" && matches!(self.items.resolve(&self.module, &path.segments), Ok(None)) =>
            {
                self.json_fields(fields, stmts, pieces);
            }
            ast::ExprKind::Array(values) => {
                let mut open = "[";
                for v in values {
                    add_text(pieces, open);
                    self.json_field(v, stmts, pieces);
                    open = ",";
                }
                add_text(pieces, if values.is_empty() { "[]" } else { "]" });
            }
            ast::ExprKind::Call { callee, args, .. } if callee.text() == "json::raw" && args.len() == 1 => {
                let v = self.expr(&args[0], None);
                if !matches!(v.ty, Type::Str | Type::Text | Type::Error | Type::Never) {
                    self.expect_type(&Type::Text, &v.ty, v.span);
                }
                pieces.push(Piece::Value(self.hold(v, stmts), None));
            }
            _ => {
                let v = self.expr(value, None);
                if v.ty == Type::Unit {
                    self.error("E0230", v.span, "this has no value to write");
                }
                pieces.push(Piece::Json(self.hold(v, stmts)));
            }
        }
    }

    /// Add to the end of the named `text` local `receiver`.
    pub(super) fn append(&mut self, receiver: Expr, arg: &ast::Expr, span: Span) -> Expr {
        let mut stmts = Vec::new();
        let pieces = match &arg.kind {
            ast::ExprKind::Template(parts) => self.pieces(parts, &mut stmts),
            _ => {
                let value = self.expr(arg, None);
                if !matches!(value.ty, Type::Str | Type::Text | Type::Error | Type::Never) {
                    let d = Diagnostic::new("E0210", value.span, format!("expected `str` or `text`, found `{}`", self.name(&value.ty)));
                    let (before, after) = (Span { end: value.span.start, ..value.span }, Span { start: value.span.end, ..value.span });
                    return self.report(d.with_fix("put it in a string", vec![(before, "\"{".into()), (after, "}\"".into())]));
                }
                vec![Piece::Value(self.hold(value, &mut stmts), None)]
            }
        };
        let mut w = Writer { sink: Sink::Text(receiver), stmts, pieces: 0, json: false };
        self.write_pieces(pieces, &mut w, span);
        match (w.stmts.len(), w.stmts.pop()) {
            (1, Some(Stmt::Expr(only))) => Expr { span, ..only },
            (_, last) => {
                w.stmts.extend(last);
                sequence(w.stmts, span)
            }
        }
    }

    /// `==` and `!=` where at least one side is a `text`.
    pub(super) fn text_equal(&mut self, op: BinOp, l: Expr, r: Expr, span: Span) -> Expr {
        for side in [&l, &r] {
            if !matches!(side.ty, Type::Str | Type::Text | Type::Error | Type::Never) {
                self.expect_type(&Type::Text, &side.ty, side.span);
                return Expr { ty: Type::Bool, span, kind: ExprKind::Unit };
            }
        }
        let mut stmts = Vec::new();
        let l = self.hold(l, &mut stmts);
        let r = self.hold(r, &mut stmts);
        let (text, other) = if l.ty == Type::Text { (l, r) } else { (r, l) };
        let equal = Expr { ty: Type::Bool, span, kind: ExprKind::Builtin(Builtin::TextEq, vec![other, text]) };
        let result = match op {
            BinOp::Ne => Expr { ty: Type::Bool, span, kind: ExprKind::Unary(UnOp::Not, Box::new(equal)) },
            _ => equal,
        };
        if stmts.is_empty() {
            result
        } else {
            block(stmts, result)
        }
    }

    /// A failed comparison shows both of its sides.
    pub(super) fn assert(&mut self, arg: &ast::Expr, span: Span) -> Expr {
        let done = |args| Expr { ty: Type::Unit, span, kind: ExprKind::Builtin(Builtin::Assert, args) };
        let sides = match &arg.kind {
            ast::ExprKind::Binary(op, l, r) if matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) => {
                Some((*op, l, r))
            }
            _ => None,
        };
        let Some((op, l, r)) = sides else {
            let cond = self.expr(arg, Some(&Type::Bool));
            self.expect_type(&Type::Bool, &cond.ty, cond.span);
            return done(vec![cond]);
        };
        let l = self.expr(l, None);
        let r = self.expr(r, Some(&l.ty).filter(|t| **t != Type::Text));
        let mut stmts = Vec::new();
        let printable = |ty: &Type| matches!(ty, Type::Int | Type::Float | Type::Bool | Type::Str | Type::Text);
        let shown = printable(&l.ty) && printable(&r.ty);
        let (l, r) = if shown { (self.hold(l, &mut stmts), self.hold(r, &mut stmts)) } else { (l, r) };
        let cond = self.apply(op, l.clone(), r.clone(), arg.span);
        let result = done(if shown { vec![cond, l, r] } else { vec![cond] });
        if stmts.is_empty() {
            return result;
        }
        stmts.push(Stmt::Expr(result));
        sequence(stmts, span)
    }
}
