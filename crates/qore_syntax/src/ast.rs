//! The abstract syntax tree. Serializable for external tools; see docs/spec/compiler-interface.md.

use qore_diag::Span;
use serde::Serialize;

pub const AST_SCHEMA_VERSION: u32 = 7;

#[derive(Debug, Clone, Serialize)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize)]
pub struct Path {
    pub segments: Vec<Ident>,
    pub span: Span,
}

impl Path {
    pub fn text(&self) -> String {
        self.segments.iter().filter(|s| !s.name.is_empty()).map(|s| s.name.as_str()).collect::<Vec<_>>().join("::")
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub public: bool,
    pub name: Ident,
    pub kind: ItemKind,
}

/// Test functions are named `test <description>`, which no source name can be.
pub const TEST_PREFIX: &str = "test ";

/// Remove tests, which are only compiled by `qore test`.
pub fn strip_tests(items: &mut Vec<Item>) {
    items.retain(|i| !i.name.name.starts_with(TEST_PREFIX));
    for item in items {
        if let ItemKind::Module { items: Some(body) } = &mut item.kind {
            strip_tests(body);
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub enum ItemKind {
    /// A method of `T` is the function `T::name`, declared next to `T`.
    Function(Function),
    Struct {
        type_params: Vec<Ident>,
        fields: Vec<Field>,
    },
    Enum {
        type_params: Vec<Ident>,
        variants: Vec<Variant>,
    },
    Const {
        ty: TypeExpr,
        value: Expr,
    },
    /// `items` is `None` for `mod name` until the driver loads `name.qore`.
    Module {
        items: Option<Vec<Item>>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Function {
    pub type_params: Vec<Ident>,
    pub params: Vec<Field>,
    pub ret: Option<TypeExpr>,
    pub body: Block,
}

#[derive(Debug, Clone, Serialize)]
pub struct Field {
    pub name: Ident,
    pub ty: TypeExpr,
}

#[derive(Debug, Clone, Serialize)]
pub struct Variant {
    pub name: Ident,
    pub fields: Vec<TypeExpr>,
}

#[derive(Debug, Clone, Serialize)]
pub enum TypeExpr {
    Path(Path),
    Array {
        elem: Box<TypeExpr>,
        len: Box<Expr>,
        span: Span,
    },
    Ref {
        mutable: bool,
        inner: Box<TypeExpr>,
        span: Span,
    },
    Vec {
        elem: Box<TypeExpr>,
        span: Span,
    },
    /// `task[T]`.
    Task {
        elem: Box<TypeExpr>,
        span: Span,
    },
    Apply {
        path: Path,
        args: Vec<TypeExpr>,
        span: Span,
    },
    /// `fn(A, &B) -> R`.
    Fn {
        params: Vec<TypeExpr>,
        ret: Option<Box<TypeExpr>>,
        span: Span,
    },
}

impl TypeExpr {
    pub fn span(&self) -> Span {
        match self {
            TypeExpr::Path(p) => p.span,
            TypeExpr::Array { span, .. }
            | TypeExpr::Ref { span, .. }
            | TypeExpr::Vec { span, .. }
            | TypeExpr::Task { span, .. }
            | TypeExpr::Fn { span, .. }
            | TypeExpr::Apply { span, .. } => *span,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// Trailing expression without `;`, which is the value of the block.
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize)]
pub enum StmtKind {
    Let { mutable: bool, name: Ident, ty: Option<TypeExpr>, init: Expr },
    Assign { target: Expr, op: Option<BinOp>, value: Expr },
    Expr(Expr),
    While { cond: Expr, body: Block },
    For { var: Ident, start: Expr, end: Expr, inclusive: bool, body: Block },
    ForEach { var: Ident, iter: Expr, body: Block },
    Loop { body: Block },
    Break,
    Continue,
    Return(Option<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Debug, Clone, Serialize)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize)]
pub enum ExprKind {
    Int(u64),
    Float(f64),
    Bool(bool),
    Str(String),
    /// `"a {b}"`.
    Template(Vec<TemplatePart>),
    Path(Path),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call {
        callee: Path,
        type_args: Vec<TypeExpr>,
        args: Vec<Expr>,
    },
    /// `target` is filled in when a generic method has been specialized.
    Method {
        receiver: Box<Expr>,
        name: Ident,
        args: Vec<Expr>,
        target: Option<Path>,
    },
    Struct {
        path: Path,
        type_args: Vec<TypeExpr>,
        fields: Vec<(Ident, Expr)>,
    },
    Array(Vec<Expr>),
    Repeat {
        value: Box<Expr>,
        len: Box<Expr>,
    },
    Field(Box<Expr>, Ident),
    Index(Box<Expr>, Box<Expr>),
    Borrow {
        mutable: bool,
        expr: Box<Expr>,
    },
    If {
        cond: Box<Expr>,
        then: Block,
        otherwise: Option<Box<Expr>>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<Arm>,
    },
    Block(Block),
    Try(Box<Expr>),
    /// `spawn f(..)`: run the call at the same time as the rest.
    Spawn(Box<Expr>),
    /// `|a, b: int| a + b`.
    Closure(Box<Closure>),
}

#[derive(Debug, Clone, Serialize)]
pub struct Closure {
    /// The types may be left out if the place that takes it says them.
    pub params: Vec<(Ident, Option<TypeExpr>)>,
    pub ret: Option<TypeExpr>,
    pub body: Expr,
}

#[derive(Debug, Clone, Serialize)]
pub enum TemplatePart {
    Text(String),
    /// `{value}` or `{value:.2}`, which prints a float with two decimals.
    Value {
        expr: Expr,
        decimals: Option<u8>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Arm {
    pub pattern: Pattern,
    pub body: Expr,
}

#[derive(Debug, Clone, Serialize)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize)]
pub enum PatternKind {
    Wildcard,
    Int {
        negative: bool,
        magnitude: u64,
    },
    Bool(bool),
    Str(String),
    /// A single identifier without arguments is a binding; `A::B` or `A(..)` is a variant.
    Binding(Ident),
    Variant {
        path: Path,
        type_args: Vec<TypeExpr>,
        fields: Vec<Pattern>,
    },
}
