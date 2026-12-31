//! Hand-written recursive descent parser. Grammar: docs/spec/grammar.ebnf.

use crate::ast::*;
use crate::lexer::{lex, Part, Token, TokenKind};
use qore_diag::{closest, Diagnostic, Span};

/// Bounds recursion so hostile input cannot overflow the compiler's stack,
/// here or in later passes that walk the tree. Embedders should run the
/// compiler on a thread with at least `qorec::STACK_BYTES` of stack.
const MAX_DEPTH: u32 = 256;

type PResult<T> = Result<T, Diagnostic>;

/// Reported per file, so that one mistake cannot bury the reader.
const MAX_ERRORS: usize = 20;

const STATEMENTS: &[&str] = &["let", "var", "if", "while", "for", "loop", "return", "match", "break", "continue"];

/// Digits after the point that `{x:.N}` accepts.
const MAX_DECIMALS: u64 = 17;

/// Parse one source file. Reports at most one syntax error per item.
pub fn parse(file: u32, src: &str) -> Result<Vec<Item>, Vec<Diagnostic>> {
    let tokens = lex(file, src)?;
    let mut p = Parser { tokens, pos: 0, depth: 0, nested: 0, no_struct: false, self_type: None, errors: Vec::new() };
    let mut items = Vec::new();
    if let Err(e) = p.items(&mut items, false) {
        p.errors.push(e);
    }
    if p.errors.is_empty() {
        Ok(items)
    } else {
        Err(p.errors)
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: u32,
    /// Depth of enclosing `(` / `[`, inside which newlines are insignificant.
    nested: u32,
    /// Set while parsing `if`/`while`/`for`/`match` heads, where `{` starts the body.
    no_struct: bool,
    /// What `Self` means: the type of the enclosing `impl` and its parameters.
    self_type: Option<(Ident, Vec<Ident>)>,
    errors: Vec<Diagnostic>,
}

impl Parser {
    fn tok(&self) -> &Token {
        &self.tokens[self.pos]
    }

    fn peek(&self) -> &TokenKind {
        &self.tok().kind
    }

    fn peek_at(&self, n: usize) -> &TokenKind {
        &self.tokens[(self.pos + n).min(self.tokens.len() - 1)].kind
    }

    fn span(&self) -> Span {
        self.tok().span
    }

    fn prev_span(&self) -> Span {
        self.tokens[self.pos.saturating_sub(1)].span
    }

    fn bump(&mut self) -> Token {
        let t = self.tok().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    fn is(&self, p: &str) -> bool {
        matches!(self.peek(), TokenKind::Punct(q) | TokenKind::Keyword(q) if *q == p)
    }

    fn eat(&mut self, p: &str) -> bool {
        if self.is(p) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// An operator may continue an expression only on the same line, unless bracketed.
    fn continues(&self) -> bool {
        self.nested > 0 || !self.tok().newline_before
    }

    fn error(&self, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new("E0100", self.span(), message)
    }

    fn expect(&mut self, p: &str) -> PResult<Span> {
        if self.is(p) {
            Ok(self.bump().span)
        } else {
            let found = match self.peek() {
                TokenKind::Ident(name) if p.starts_with(char::is_alphabetic) => closest(name, [p]),
                _ => None,
            };
            Err(self.error(format!("expected `{p}`")).did_you_mean(self.span(), found))
        }
    }

    /// Explain `error` by a misspelled keyword just before it, as in `vur x = 1`.
    fn misspelled(&self, error: Diagnostic) -> Diagnostic {
        match &self.tokens[self.pos.saturating_sub(1)].kind {
            TokenKind::Ident(name) => error.did_you_mean(self.prev_span(), closest(name, STATEMENTS.iter().copied())),
            _ => error,
        }
    }

    fn ident(&mut self) -> PResult<Ident> {
        match self.peek().clone() {
            TokenKind::Ident(name) => Ok(Ident { name, span: self.bump().span }),
            _ => Err(self.error("expected a name")),
        }
    }

    fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Diagnostic::new("E0101", self.span(), "code is nested too deeply"));
        }
        Ok(())
    }

    fn path(&mut self) -> PResult<Path> {
        let mut segments = vec![self.ident()?];
        while self.is("::") && self.peek_at(1) != &TokenKind::Punct("[") {
            self.bump();
            segments.push(self.ident()?);
        }
        let span = segments[0].span.to(self.prev_span());
        Ok(Path { segments, span })
    }

    /// Replace a leading `Self` and return the type parameters it stands for.
    fn expand_self(&self, path: &mut Path) -> Vec<TypeExpr> {
        let first = &mut path.segments[0];
        let Some((name, params)) = self.self_type.as_ref().filter(|_| first.name == "Self") else {
            return Vec::new();
        };
        first.name.clone_from(&name.name);
        let span = first.span;
        params.iter().map(|p| named_type(&p.name, span)).collect()
    }

    /// Items up to the end of the file, or up to `}`. After a syntax error,
    /// parsing resumes at the next line that starts an item.
    fn items(&mut self, out: &mut Vec<Item>, nested: bool) -> PResult<()> {
        loop {
            if self.peek() == &TokenKind::Eof {
                if nested && self.errors.is_empty() {
                    return Err(self.error("expected `}`"));
                }
                return Ok(());
            }
            if self.is("}") && (nested || !self.errors.is_empty()) {
                self.bump();
                if nested {
                    return Ok(());
                }
                continue;
            }
            let state = (self.depth, self.nested, self.no_struct, self.self_type.clone());
            let Err(e) = self.item(out) else { continue };
            (self.depth, self.nested, self.no_struct, self.self_type) = state;
            self.recover(e)?;
        }
    }

    /// Record `e` and skip to the next line that starts an item.
    fn recover(&mut self, e: Diagnostic) -> PResult<()> {
        if e.code == "E0101" || self.errors.len() + 1 >= MAX_ERRORS {
            return Err(e);
        }
        self.errors.push(e);
        while self.peek() != &TokenKind::Eof {
            self.bump();
            if self.tok().newline_before && self.starts_item() {
                break;
            }
        }
        Ok(())
    }

    fn starts_item(&self) -> bool {
        match self.peek() {
            TokenKind::Keyword(k) => ["fn", "pub", "struct", "enum", "const", "mod"].contains(k),
            TokenKind::Ident(w) if w == "impl" => matches!(self.peek_at(1), TokenKind::Ident(_)),
            TokenKind::Ident(w) if w == "test" => matches!(self.peek_at(1), TokenKind::Str(_)),
            _ => false,
        }
    }

    /// Comma-separated list up to `close`, allowing a trailing comma.
    fn list<T>(&mut self, close: &str, mut f: impl FnMut(&mut Self) -> PResult<T>) -> PResult<Vec<T>> {
        let saved = (self.nested, self.no_struct);
        self.nested += 1;
        self.no_struct = false;
        let mut out = Vec::new();
        while !self.is(close) {
            out.push(f(self)?);
            if !self.eat(",") {
                break;
            }
        }
        (self.nested, self.no_struct) = saved;
        self.expect(close)?;
        Ok(out)
    }

    fn function(&mut self) -> PResult<(Ident, Function)> {
        self.expect("fn")?;
        let name = self.ident()?;
        let type_params = self.type_params()?;
        self.expect("(")?;
        let mut first = true;
        let params = self.list(")", |p| {
            let receiver = if std::mem::take(&mut first) { p.receiver() } else { None };
            receiver.map_or_else(|| p.field(), Ok)
        })?;
        let ret = if self.eat("->") { Some(self.type_expr()?) } else { None };
        let body = self.block()?;
        Ok((name, Function { type_params, params, ret, body }))
    }

    /// `self`, `&self` or `&mut self`, short for `self: Self` and so on.
    fn receiver(&mut self) -> Option<Field> {
        let is_word = |t: &TokenKind, w: &str| matches!(t, TokenKind::Ident(s) if s == w);
        let start = self.span();
        let borrowed = self.is("&");
        let mutable = borrowed && is_word(self.peek_at(1), "mut");
        let at = usize::from(borrowed) + usize::from(mutable);
        let typed = matches!(self.peek_at(at + 1), TokenKind::Punct(":"));
        let (name, params) = self.self_type.clone()?;
        if !is_word(self.peek_at(at), "self") || typed {
            return None;
        }
        for _ in 0..=at {
            self.bump();
        }
        let span = start.to(self.prev_span());
        let path = Path { segments: vec![Ident { name: name.name, span }], span };
        let mut ty = match params.is_empty() {
            true => TypeExpr::Path(path),
            false => TypeExpr::Apply { path, args: params.iter().map(|p| named_type(&p.name, span)).collect(), span },
        };
        if borrowed {
            ty = TypeExpr::Ref { mutable, inner: Box::new(ty), span };
        }
        Some(Field { name: Ident { name: "self".into(), span: self.prev_span() }, ty })
    }

    /// `impl Point { fn length(&self) .. }` declares the function `Point::length`.
    fn implementation(&mut self, out: &mut Vec<Item>) -> PResult<()> {
        self.bump();
        let target = self.ident()?;
        let params = self.type_params()?;
        self.expect("{")?;
        self.self_type = Some((target.clone(), params.clone()));
        while !self.eat("}") {
            let state = (self.depth, self.nested, self.no_struct);
            let public = self.eat("pub");
            if !self.is("fn") {
                return Err(self.error("expected a method, `fn name(self) { .. }`"));
            }
            let (name, mut f) = match self.function() {
                Ok(method) => method,
                Err(e) => {
                    (self.depth, self.nested, self.no_struct) = state;
                    self.recover(e)?;
                    if !self.is("fn") && !self.is("pub") {
                        break;
                    }
                    continue;
                }
            };
            f.type_params.splice(0..0, params.iter().cloned());
            let name = Ident { name: format!("{}::{}", target.name, name.name), span: name.span };
            out.push(Item { public, name, kind: ItemKind::Function(f) });
        }
        self.self_type = None;
        Ok(())
    }

    fn item(&mut self, out: &mut Vec<Item>) -> PResult<()> {
        self.enter()?;
        let word = if self.starts_item() { self.peek().clone() } else { TokenKind::Eof };
        if matches!(&word, TokenKind::Ident(w) if w == "impl") {
            self.implementation(out)?;
            self.depth -= 1;
            return Ok(());
        }
        if matches!(&word, TokenKind::Ident(_)) {
            self.bump();
            let Token { kind: TokenKind::Str(title), span, .. } = self.bump() else {
                return Err(self.error("expected the name of the test"));
            };
            let name = Ident { name: format!("{TEST_PREFIX}{title}"), span };
            let f = Function { type_params: Vec::new(), params: Vec::new(), ret: None, body: self.block()? };
            out.push(Item { public: false, name, kind: ItemKind::Function(f) });
            self.depth -= 1;
            return Ok(());
        }
        let public = self.eat("pub");
        let item = if self.is("fn") {
            let (name, f) = self.function()?;
            Item { public, name, kind: ItemKind::Function(f) }
        } else if self.eat("struct") {
            let name = self.ident()?;
            let type_params = self.type_params()?;
            self.expect("{")?;
            let fields = self.list("}", |p| p.field())?;
            Item { public, name, kind: ItemKind::Struct { type_params, fields } }
        } else if self.eat("enum") {
            let name = self.ident()?;
            let type_params = self.type_params()?;
            self.expect("{")?;
            let variants = self.list("}", |p| {
                let name = p.ident()?;
                let fields = if p.eat("(") { p.list(")", |p| p.type_expr())? } else { Vec::new() };
                Ok(Variant { name, fields })
            })?;
            Item { public, name, kind: ItemKind::Enum { type_params, variants } }
        } else if self.eat("const") {
            let name = self.ident()?;
            self.expect(":")?;
            let ty = self.type_expr()?;
            self.expect("=")?;
            let value = self.expr()?;
            self.terminator()?;
            Item { public, name, kind: ItemKind::Const { ty, value } }
        } else if self.eat("mod") {
            let name = self.ident()?;
            let items = if self.is("{") {
                self.bump();
                let mut items = Vec::new();
                self.items(&mut items, true)?;
                Some(items)
            } else {
                self.terminator()?;
                None
            };
            Item { public, name, kind: ItemKind::Module { items } }
        } else {
            let error = self.error("expected `fn`, `struct`, `enum`, `impl`, `const`, `mod` or `test`");
            let found = match self.peek() {
                TokenKind::Ident(name) => closest(name, ["fn", "struct", "enum", "impl", "const", "mod", "pub", "test"]),
                _ => None,
            };
            return Err(error.did_you_mean(self.span(), found));
        };
        out.push(item);
        self.depth -= 1;
        Ok(())
    }

    fn type_params(&mut self) -> PResult<Vec<Ident>> {
        if !self.eat("[") {
            return Ok(Vec::new());
        }
        let params = self.list("]", |p| p.ident())?;
        if params.is_empty() {
            return Err(self.error("expected at least one type parameter"));
        }
        Ok(params)
    }

    // Explicit expression arguments follow a path; a generic enum may then
    // select its variant. Preserve both until specialization.
    fn expression_type_args(&mut self, path: &mut Path) -> PResult<Vec<TypeExpr>> {
        let implied = self.expand_self(path);
        if !self.eat("::") {
            return Ok(implied);
        }
        self.expect("[")?;
        let args = self.list("]", |p| p.type_expr())?;
        if args.is_empty() {
            return Err(self.error("expected type arguments"));
        }
        if self.eat("::") {
            path.segments.push(self.ident()?);
            path.span = path.span.to(self.prev_span());
        }
        Ok(args)
    }

    fn field(&mut self) -> PResult<Field> {
        let name = self.ident()?;
        self.expect(":")?;
        let ty = self.type_expr()?;
        Ok(Field { name, ty })
    }

    fn type_expr(&mut self) -> PResult<TypeExpr> {
        self.enter()?;
        let start = self.span();
        let ty = if self.eat("&") {
            let mutable = self.mut_marker();
            let inner = Box::new(self.type_expr()?);
            TypeExpr::Ref { mutable, inner, span: start.to(self.prev_span()) }
        } else if self.eat("fn") {
            self.expect("(")?;
            let params = self.list(")", |p| p.type_expr())?;
            let ret = if self.eat("->") { Some(Box::new(self.type_expr()?)) } else { None };
            TypeExpr::Fn { params, ret, span: start.to(self.prev_span()) }
        } else if self.eat("[") {
            self.nested += 1;
            let elem = Box::new(self.type_expr()?);
            self.expect(";")?;
            let len = Box::new(self.expr()?);
            self.nested -= 1;
            self.expect("]")?;
            TypeExpr::Array { elem, len, span: start.to(self.prev_span()) }
        } else {
            let mut path = self.path()?;
            let implied = self.expand_self(&mut path);
            if path.text() == "task" && self.eat("[") {
                let elem = Box::new(self.type_expr()?);
                self.expect("]")?;
                TypeExpr::Task { elem, span: start.to(self.prev_span()) }
            } else if path.text() == "vec" && self.eat("[") {
                let elem = Box::new(self.type_expr()?);
                self.expect("]")?;
                TypeExpr::Vec { elem, span: start.to(self.prev_span()) }
            } else if self.eat("[") {
                let args = self.list("]", |p| p.type_expr())?;
                if args.is_empty() {
                    return Err(self.error("expected type arguments"));
                }
                TypeExpr::Apply { path, args, span: start.to(self.prev_span()) }
            } else if !implied.is_empty() {
                TypeExpr::Apply { path, args: implied, span: start.to(self.prev_span()) }
            } else {
                TypeExpr::Path(path)
            }
        };
        self.depth -= 1;
        Ok(ty)
    }

    /// `mut` is contextual: it is only special directly after `&`.
    fn mut_marker(&mut self) -> bool {
        let is_mut = matches!(self.peek(), TokenKind::Ident(s) if s == "mut")
            && matches!(self.peek_at(1), TokenKind::Ident(_) | TokenKind::Punct("[") | TokenKind::Punct("&"));
        if is_mut {
            self.bump();
        }
        is_mut
    }

    fn block(&mut self) -> PResult<Block> {
        self.enter()?;
        let start = self.expect("{")?;
        let saved = (self.nested, self.no_struct);
        (self.nested, self.no_struct) = (0, false);
        let mut stmts = Vec::new();
        let mut tail = None;
        loop {
            while self.eat(";") {}
            if self.is("}") {
                break;
            }
            let at = self.span();
            let kind = if self.is("let") || self.is("var") {
                let mutable = self.bump().kind == TokenKind::Keyword("var");
                if matches!((self.peek(), self.peek_at(1)), (TokenKind::Ident(m), TokenKind::Ident(_)) if m == "mut") {
                    let span = at.to(self.span());
                    let error = Diagnostic::new("E0100", span, "variables that change are declared with `var`");
                    return Err(error.with_fix("write `var`", vec![(span, "var".into())]));
                }
                let name = self.ident()?;
                let ty = if self.eat(":") { Some(self.type_expr()?) } else { None };
                self.expect("=")?;
                let init = self.expr()?;
                self.terminator()?;
                StmtKind::Let { mutable, name, ty, init }
            } else if self.eat("while") {
                let cond = self.head_expr()?;
                StmtKind::While { cond, body: self.block()? }
            } else if self.eat("loop") {
                StmtKind::Loop { body: self.block()? }
            } else if self.eat("for") {
                let var = self.ident()?;
                self.expect("in")?;
                let start = self.head_expr()?;
                let inclusive = self.is("..=");
                if self.eat("..=") || self.eat("..") {
                    let end = self.head_expr()?;
                    StmtKind::For { var, start, end, inclusive, body: self.block()? }
                } else {
                    StmtKind::ForEach { var, iter: start, body: self.block()? }
                }
            } else if self.eat("break") {
                self.terminator()?;
                StmtKind::Break
            } else if self.eat("continue") {
                self.terminator()?;
                StmtKind::Continue
            } else if self.eat("return") {
                let value = if self.tok().newline_before || self.is(";") || self.is("}") { None } else { Some(self.expr()?) };
                self.terminator()?;
                StmtKind::Return(value)
            } else {
                let block_like = self.is("if") || self.is("match") || self.is("{");
                // A block-like expression in statement position ends at its `}`.
                let expr = if block_like { self.primary()? } else { self.expr()? };
                let assign = [
                    ("=", None),
                    ("+=", Some(BinOp::Add)),
                    ("-=", Some(BinOp::Sub)),
                    ("*=", Some(BinOp::Mul)),
                    ("/=", Some(BinOp::Div)),
                    ("%=", Some(BinOp::Rem)),
                    ("&=", Some(BinOp::BitAnd)),
                    ("|=", Some(BinOp::BitOr)),
                    ("^=", Some(BinOp::BitXor)),
                    ("<<=", Some(BinOp::Shl)),
                    (">>=", Some(BinOp::Shr)),
                ]
                .into_iter()
                .find(|(p, _)| self.is(p));
                if let (false, Some((_, op))) = (block_like, assign) {
                    self.bump();
                    let value = self.expr()?;
                    self.terminator()?;
                    StmtKind::Assign { target: expr, op, value }
                } else if self.is("}") {
                    tail = Some(Box::new(expr));
                    break;
                } else {
                    if !block_like {
                        self.terminator()?;
                    }
                    StmtKind::Expr(expr)
                }
            };
            stmts.push(Stmt { kind, span: at.to(self.prev_span()) });
        }
        let end = self.expect("}")?;
        (self.nested, self.no_struct) = saved;
        self.depth -= 1;
        Ok(Block { stmts, tail, span: start.to(end) })
    }

    /// A statement ends at `;`, at a line break, or before `}`.
    fn terminator(&mut self) -> PResult<()> {
        if self.eat(";") || self.is("}") || self.tok().newline_before {
            Ok(())
        } else {
            Err(self.misspelled(self.error("expected `;` or a new line")))
        }
    }

    fn head_expr(&mut self) -> PResult<Expr> {
        let saved = self.no_struct;
        self.no_struct = true;
        let e = self.expr();
        self.no_struct = saved;
        e
    }

    fn expr(&mut self) -> PResult<Expr> {
        self.binary(0)
    }

    fn binary(&mut self, min: u8) -> PResult<Expr> {
        self.enter()?;
        let entry = self.depth;
        let mut lhs = self.unary()?;
        while let TokenKind::Punct(p) = self.peek() {
            let (op, prec) = match *p {
                "||" => (BinOp::Or, 1),
                "&&" => (BinOp::And, 2),
                "==" => (BinOp::Eq, 3),
                "!=" => (BinOp::Ne, 3),
                "<" => (BinOp::Lt, 4),
                "<=" => (BinOp::Le, 4),
                ">" => (BinOp::Gt, 4),
                ">=" => (BinOp::Ge, 4),
                "|" => (BinOp::BitOr, 5),
                "^" => (BinOp::BitXor, 6),
                "&" => (BinOp::BitAnd, 7),
                "<<" => (BinOp::Shl, 8),
                ">>" => (BinOp::Shr, 8),
                "+" => (BinOp::Add, 9),
                "-" => (BinOp::Sub, 9),
                "*" => (BinOp::Mul, 10),
                "/" => (BinOp::Div, 10),
                "%" => (BinOp::Rem, 10),
                _ => break,
            };
            if prec <= min || !self.continues() {
                break;
            }
            self.bump();
            // Each link of an operator chain deepens the tree by one level.
            self.enter()?;
            let rhs = self.binary(prec)?;
            let span = lhs.span.to(rhs.span);
            lhs = Expr { kind: ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), span };
        }
        self.depth = entry - 1;
        Ok(lhs)
    }

    fn unary(&mut self) -> PResult<Expr> {
        let start = self.span();
        let op = match self.peek() {
            TokenKind::Punct("-") => Some(UnOp::Neg),
            TokenKind::Punct("!") => Some(UnOp::Not),
            TokenKind::Punct("~") => Some(UnOp::BitNot),
            _ => None,
        };
        if op.is_some() || self.is("&") {
            self.enter()?;
            self.bump();
            let mutable = op.is_none() && self.mut_marker();
            let inner = Box::new(self.unary()?);
            let span = start.to(inner.span);
            self.depth -= 1;
            let kind = match op {
                Some(op) => ExprKind::Unary(op, inner),
                None => ExprKind::Borrow { mutable, expr: inner },
            };
            return Ok(Expr { kind, span });
        }
        self.postfix()
    }

    fn postfix(&mut self) -> PResult<Expr> {
        let mut e = self.primary()?;
        let entry = self.depth;
        loop {
            let start = e.span;
            // `.field` may start a new line; `(`, `[` and `?` may not.
            let kind = if self.is(".") {
                self.bump();
                let name = self.ident()?;
                if self.is("(") && self.continues() {
                    self.bump();
                    let args = self.list(")", |p| p.expr())?;
                    ExprKind::Method { receiver: Box::new(e), name, args, target: None }
                } else {
                    ExprKind::Field(Box::new(e), name)
                }
            } else if self.is("[") && self.continues() {
                self.bump();
                self.nested += 1;
                let saved = self.no_struct;
                self.no_struct = false;
                let index = self.expr()?;
                self.no_struct = saved;
                self.nested -= 1;
                self.expect("]")?;
                ExprKind::Index(Box::new(e), Box::new(index))
            } else if self.is("?") && self.continues() {
                self.bump();
                ExprKind::Try(Box::new(e))
            } else {
                break;
            };
            self.enter()?;
            e = Expr { kind, span: start.to(self.prev_span()) };
        }
        self.depth = entry;
        Ok(e)
    }

    /// Parse the code between the braces of a string.
    fn template(&mut self, parts: Vec<Part>) -> PResult<Vec<TemplatePart>> {
        self.enter()?;
        let parts = parts.into_iter().map(|part| {
            let tokens = match part {
                Part::Text(text) => return Ok(TemplatePart::Text(text)),
                Part::Code(tokens) => tokens,
            };
            let mut p = Parser {
                tokens,
                pos: 0,
                depth: self.depth,
                nested: 1,
                no_struct: false,
                self_type: self.self_type.clone(),
                errors: Vec::new(),
            };
            let expr = p.expr()?;
            let mut decimals = None;
            if p.eat(":") {
                p.expect(".")?;
                match p.bump().kind {
                    TokenKind::Int(n) if n <= MAX_DECIMALS => decimals = Some(n as u8),
                    _ => return Err(p.error(format!("expected a number of decimals up to {MAX_DECIMALS}, as in `{{x:.2}}`"))),
                }
            }
            if p.peek() != &TokenKind::Eof {
                return Err(p.error("expected `}`"));
            }
            Ok(TemplatePart::Value { expr, decimals })
        });
        let parts = parts.collect::<PResult<Vec<_>>>()?;
        self.depth -= 1;
        Ok(parts)
    }

    /// Whether a name follows on the same line.
    fn spawns(&self) -> bool {
        let next = &self.tokens[(self.pos + 1).min(self.tokens.len() - 1)];
        matches!(next.kind, TokenKind::Ident(_)) && !next.newline_before
    }

    fn primary(&mut self) -> PResult<Expr> {
        let start = self.span();
        let kind = match self.peek().clone() {
            TokenKind::Int(v) => {
                self.bump();
                ExprKind::Int(v)
            }
            TokenKind::Float(v) => {
                self.bump();
                ExprKind::Float(v)
            }
            TokenKind::Str(v) => {
                self.bump();
                ExprKind::Str(v)
            }
            TokenKind::Template(parts) => {
                self.bump();
                ExprKind::Template(self.template(parts)?)
            }
            TokenKind::Keyword("true") => {
                self.bump();
                ExprKind::Bool(true)
            }
            TokenKind::Keyword("false") => {
                self.bump();
                ExprKind::Bool(false)
            }
            TokenKind::Keyword("if") => return self.if_expr(),
            TokenKind::Keyword("match") => return self.match_expr(),
            TokenKind::Punct("{") => ExprKind::Block(self.block()?),
            TokenKind::Punct("(") => {
                self.bump();
                let saved = self.no_struct;
                self.no_struct = false;
                self.nested += 1;
                let inner = self.expr()?;
                self.nested -= 1;
                self.no_struct = saved;
                self.expect(")")?;
                return Ok(inner);
            }
            TokenKind::Punct("[") => {
                self.bump();
                let saved = self.no_struct;
                self.no_struct = false;
                self.nested += 1;
                let mut elems = Vec::new();
                let mut repeat = None;
                while !self.is("]") {
                    elems.push(self.expr()?);
                    if elems.len() == 1 && self.eat(";") {
                        repeat = Some(self.expr()?);
                        break;
                    }
                    if !self.eat(",") {
                        break;
                    }
                }
                self.nested -= 1;
                self.no_struct = saved;
                self.expect("]")?;
                match (repeat, elems.pop()) {
                    (Some(len), Some(value)) => ExprKind::Repeat { value: Box::new(value), len: Box::new(len) },
                    (_, last) => {
                        elems.extend(last);
                        ExprKind::Array(elems)
                    }
                }
            }
            TokenKind::Punct("|" | "||") => ExprKind::Closure(Box::new(self.closure()?)),
            // `spawn` is contextual: it is only special before a name.
            TokenKind::Ident(word) if word == "spawn" && self.spawns() => {
                self.bump();
                let call = self.primary()?;
                if !matches!(call.kind, ExprKind::Call { .. }) {
                    return Err(Diagnostic::new("E0100", call.span, "`spawn` needs a call of a function, as in `spawn work(5)`"));
                }
                ExprKind::Spawn(Box::new(call))
            }
            TokenKind::Ident(_) => {
                let mut path = self.path()?;
                let type_args = self.expression_type_args(&mut path)?;
                if self.is("(") && self.continues() {
                    self.bump();
                    let args = self.list(")", |p| p.expr())?;
                    ExprKind::Call { callee: path, type_args, args }
                } else if self.is("{") && !self.no_struct && self.continues() {
                    self.bump();
                    let fields = self.list("}", |p| {
                        let name = p.ident()?;
                        p.expect(":")?;
                        Ok((name, p.expr()?))
                    })?;
                    ExprKind::Struct { path, type_args, fields }
                } else if !type_args.is_empty() && path.segments.len() == 1 {
                    return Err(self.error("expected a call or struct literal after type arguments"));
                } else {
                    ExprKind::Path(path)
                }
            }
            _ => return Err(self.error("expected an expression")),
        };
        Ok(Expr { kind, span: start.to(self.prev_span()) })
    }

    /// `|a, b: int| a + b`, or `|a| -> int { .. }`.
    fn closure(&mut self) -> PResult<Closure> {
        self.enter()?;
        let mut params = Vec::new();
        if !self.eat("||") {
            self.expect("|")?;
            params = self.list("|", |p| {
                let name = p.ident()?;
                let ty = if p.eat(":") { Some(p.type_expr()?) } else { None };
                Ok((name, ty))
            })?;
        }
        let ret = if self.eat("->") { Some(self.type_expr()?) } else { None };
        let body = if ret.is_some() {
            let b = self.block()?;
            let span = b.span;
            Expr { kind: ExprKind::Block(b), span }
        } else {
            self.expr()?
        };
        self.depth -= 1;
        Ok(Closure { params, ret, body })
    }

    fn if_expr(&mut self) -> PResult<Expr> {
        self.enter()?;
        let start = self.expect("if")?;
        let cond = Box::new(self.head_expr()?);
        let then = self.block()?;
        let otherwise = if self.eat("else") {
            Some(Box::new(if self.is("if") {
                self.if_expr()?
            } else {
                let b = self.block()?;
                let span = b.span;
                Expr { kind: ExprKind::Block(b), span }
            }))
        } else {
            None
        };
        self.depth -= 1;
        Ok(Expr { kind: ExprKind::If { cond, then, otherwise }, span: start.to(self.prev_span()) })
    }

    fn match_expr(&mut self) -> PResult<Expr> {
        self.enter()?;
        let start = self.expect("match")?;
        let scrutinee = Box::new(self.head_expr()?);
        self.expect("{")?;
        let saved = (self.nested, self.no_struct);
        (self.nested, self.no_struct) = (0, false);
        let mut arms = Vec::new();
        while !self.is("}") {
            let pattern = self.pattern()?;
            self.expect("=>")?;
            let block_like = self.is("{");
            let body = if block_like { self.primary()? } else { self.expr()? };
            arms.push(Arm { pattern, body });
            if !self.eat(",") && !block_like && !self.is("}") && !self.tok().newline_before {
                return Err(self.error("expected `,` or a new line after a match arm"));
            }
        }
        (self.nested, self.no_struct) = saved;
        let end = self.expect("}")?;
        self.depth -= 1;
        Ok(Expr { kind: ExprKind::Match { scrutinee, arms }, span: start.to(end) })
    }

    fn pattern(&mut self) -> PResult<Pattern> {
        self.enter()?;
        let start = self.span();
        let kind = match self.peek().clone() {
            TokenKind::Ident(s) if s == "_" => {
                self.bump();
                PatternKind::Wildcard
            }
            TokenKind::Ident(_) => {
                let mut path = self.path()?;
                let type_args = self.expression_type_args(&mut path)?;
                if self.eat("(") {
                    let fields = self.list(")", |p| p.pattern())?;
                    PatternKind::Variant { path, type_args, fields }
                } else if path.segments.len() > 1 || !type_args.is_empty() {
                    PatternKind::Variant { path, type_args, fields: Vec::new() }
                } else {
                    PatternKind::Binding(path.segments[0].clone())
                }
            }
            TokenKind::Int(v) => {
                self.bump();
                PatternKind::Int { negative: false, magnitude: v }
            }
            TokenKind::Punct("-") => {
                self.bump();
                match self.bump().kind {
                    TokenKind::Int(v) => PatternKind::Int { negative: true, magnitude: v },
                    _ => return Err(self.error("expected a number after `-`")),
                }
            }
            TokenKind::Str(s) => {
                self.bump();
                PatternKind::Str(s)
            }
            TokenKind::Keyword("true") => {
                self.bump();
                PatternKind::Bool(true)
            }
            TokenKind::Keyword("false") => {
                self.bump();
                PatternKind::Bool(false)
            }
            _ => return Err(self.error("expected a pattern")),
        };
        self.depth -= 1;
        Ok(Pattern { kind, span: start.to(self.prev_span()) })
    }
}

fn named_type(name: &str, span: Span) -> TypeExpr {
    TypeExpr::Path(Path { segments: vec![Ident { name: name.into(), span }], span })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn methods_are_functions_named_after_the_type() {
        let source = "impl Pair[T, U] {\n fn first(&self) -> T { self.a }\n fn make[V](a: T) -> Self { Self { a: a } }\n}";
        let items = parse(0, source).unwrap();
        assert_eq!(items[0].name.name, "Pair::first");
        let ItemKind::Function(f) = &items[1].kind else { panic!() };
        assert_eq!(f.type_params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["T", "U", "V"]);
        assert!(matches!(&f.ret, Some(TypeExpr::Apply { path, args, .. }) if path.text() == "Pair" && args.len() == 2));
    }

    #[test]
    fn every_broken_item_is_reported() {
        let source = "fn a() { let = 1 }\nfn ok() { }\nstruct B { x }\nimpl C {\n fn d(self) { 1 + }\n fn e(self) { }\n}\nfn f( { }\n";
        let errors = parse(0, source).unwrap_err();
        let at: Vec<_> = errors.iter().map(|e| &source[e.span.start as usize..e.span.end as usize]).collect();
        assert_eq!(at, ["=", "}", "}", "{"], "{errors:?}");
    }

    #[test]
    fn code_in_strings_is_parsed() {
        for good in ["{a}", "{a:.3}", "{a + b[1]} {f(\"{x}\")}", "{P { x: 1 }}"] {
            parse(0, &format!("fn f() {{ \"{good}\" }}")).unwrap();
        }
        for bad in ["{a b}", "{a:}", "{a:.99}", "{let}", "{a:x}"] {
            assert_eq!(parse(0, &format!("fn f() {{ \"{bad}\" }}")).unwrap_err()[0].code, "E0100", "{bad}");
        }
    }

    #[test]
    fn hello_world_without_semicolons() {
        let items = parse(0, "fn main() {\nprint(\"Hello from Qore!\")\n}").unwrap();
        assert_eq!(items[0].name.name, "main");
    }

    #[test]
    fn new_line_ends_a_statement() {
        let items = parse(0, "fn f() {\n let a = b\n -c\n}").unwrap();
        let ItemKind::Function(f) = &items[0].kind else { panic!() };
        assert_eq!(f.body.stmts.len(), 1);
        assert!(f.body.tail.is_some());
    }

    #[test]
    fn precedence() {
        let items = parse(0, "const X: int = 1 + 2 * 3").unwrap();
        let ItemKind::Const { value, .. } = &items[0].kind else { panic!() };
        assert!(matches!(&value.kind, ExprKind::Binary(BinOp::Add, _, r) if matches!(r.kind, ExprKind::Binary(BinOp::Mul, ..))));
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_crash() {
        let thread = std::thread::Builder::new().stack_size(32 << 20);
        thread.spawn(deep_nesting).unwrap().join().unwrap();
    }

    fn deep_nesting() {
        for src in [
            format!("fn f() {{ {}1{} }}", "(".repeat(100_000), ")".repeat(100_000)),
            format!("fn f() {{ 1{} }}", " + 1".repeat(100_000)),
            format!("fn f() {{ a{} }}", "[0]".repeat(100_000)),
            format!("fn f() {{ {}true }}", "!".repeat(100_000)),
            "mod a {".repeat(100_000),
        ] {
            assert_eq!(parse(0, &src).unwrap_err()[0].code, "E0101");
        }
    }
}
