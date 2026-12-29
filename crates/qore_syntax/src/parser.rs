//! Hand-written recursive descent parser. Grammar: docs/spec/grammar.ebnf.

use crate::ast::*;
use crate::lexer::{lex, Token, TokenKind};
use qore_diag::{Diagnostic, Span};

/// Bounds recursion so hostile input cannot overflow the compiler's stack,
/// here or in later passes that walk the tree. Embedders should run the
/// compiler on a thread with at least `qorec::STACK_BYTES` of stack.
const MAX_DEPTH: u32 = 256;

type PResult<T> = Result<T, Diagnostic>;

/// Parse one source file. Stops at the first syntax error.
pub fn parse(file: u32, src: &str) -> Result<Vec<Item>, Vec<Diagnostic>> {
    let tokens = lex(file, src)?;
    let mut p = Parser { tokens, pos: 0, depth: 0, nested: 0, no_struct: false };
    let mut items = Vec::new();
    while p.peek() != &TokenKind::Eof {
        items.push(p.item().map_err(|e| vec![e])?);
    }
    Ok(items)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: u32,
    /// Depth of enclosing `(` / `[`, inside which newlines are insignificant.
    nested: u32,
    /// Set while parsing `if`/`while`/`for`/`match` heads, where `{` starts the body.
    no_struct: bool,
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
            Err(self.error(format!("expected `{p}`")))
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

    fn item(&mut self) -> PResult<Item> {
        self.enter()?;
        let public = self.eat("pub");
        let item = if self.eat("fn") {
            let name = self.ident()?;
            let type_params = self.type_params()?;
            self.expect("(")?;
            let params = self.list(")", |p| p.field())?;
            let ret = if self.eat("->") { Some(self.type_expr()?) } else { None };
            let body = self.block()?;
            Item { public, name, kind: ItemKind::Function(Function { type_params, params, ret, body }) }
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
                while !self.eat("}") {
                    items.push(self.item()?);
                }
                Some(items)
            } else {
                self.terminator()?;
                None
            };
            Item { public, name, kind: ItemKind::Module { items } }
        } else {
            return Err(self.error("expected `fn`, `struct`, `enum`, `const` or `mod`"));
        };
        self.depth -= 1;
        Ok(item)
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
        if !self.eat("::") {
            return Ok(Vec::new());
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
        } else if self.eat("[") {
            self.nested += 1;
            let elem = Box::new(self.type_expr()?);
            self.expect(";")?;
            let len = Box::new(self.expr()?);
            self.nested -= 1;
            self.expect("]")?;
            TypeExpr::Array { elem, len, span: start.to(self.prev_span()) }
        } else {
            let path = self.path()?;
            if path.text() == "vec" && self.eat("[") {
                let elem = Box::new(self.type_expr()?);
                self.expect("]")?;
                TypeExpr::Vec { elem, span: start.to(self.prev_span()) }
            } else if self.eat("[") {
                let args = self.list("]", |p| p.type_expr())?;
                if args.is_empty() {
                    return Err(self.error("expected type arguments"));
                }
                TypeExpr::Apply { path, args, span: start.to(self.prev_span()) }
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
                if !self.eat("..=") {
                    self.expect("..")?;
                }
                let end = self.head_expr()?;
                StmtKind::For { var, start, end, inclusive, body: self.block()? }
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
            Err(self.error("expected `;` or a new line"))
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
            // `.field` may start a new line; `[` and `?` may not.
            let kind = if self.is(".") {
                self.bump();
                let name = self.ident()?;
                ExprKind::Field(Box::new(e.clone()), name)
            } else if self.is("[") && self.continues() {
                self.bump();
                self.nested += 1;
                let saved = self.no_struct;
                self.no_struct = false;
                let index = self.expr()?;
                self.no_struct = saved;
                self.nested -= 1;
                self.expect("]")?;
                ExprKind::Index(Box::new(e.clone()), Box::new(index))
            } else if self.is("?") && self.continues() {
                self.bump();
                ExprKind::Try(Box::new(e.clone()))
            } else {
                break;
            };
            self.enter()?;
            e = Expr { kind, span: e.span.to(self.prev_span()) };
        }
        self.depth = entry;
        Ok(e)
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
                } else if !type_args.is_empty() {
                    return Err(self.error("expected a call or struct literal after type arguments"));
                } else {
                    ExprKind::Path(path)
                }
            }
            _ => return Err(self.error("expected an expression")),
        };
        Ok(Expr { kind, span: start.to(self.prev_span()) })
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

#[cfg(test)]
mod tests {
    use super::*;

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
