//! Typed, name-resolved program.
//!
//! Every value occupies a whole number of 8-byte words. Offsets and sizes here
//! are in words.

use crate::library::Lib;
use qore_diag::Span;
use qore_syntax::ast::{BinOp, UnOp};
use serde::Serialize;

/// Largest permitted value of any type, in words (512 KiB).
pub const MAX_TYPE_WORDS: u32 = 65_536;
/// What a closure can capture, in words.
pub const CAPTURE_WORDS: u32 = 8;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Type {
    Int,
    Float,
    Bool,
    Str,
    /// The owner of a list. Whatever holds one frees it.
    Vec(Box<Type>),
    Text,
    /// A call that runs in another thread. Copies stand for the same one.
    Task(Box<Type>),
    Unit,
    /// The type of expressions that never produce a value.
    Never,
    Struct(usize),
    Enum(usize),
    Array(Box<Type>, u32),
    /// A function as a value: which one, then copies of what it captured.
    /// A parameter is a value, or a reference that may be mutable.
    Fn(Box<FnType>),
    /// Placeholder after a reported error; compatible with everything.
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FnType {
    pub params: Vec<(Type, Option<bool>)>,
    pub ret: Type,
}

impl Type {
    pub fn function(params: Vec<(Type, Option<bool>)>, ret: Type) -> Self {
        Self::Fn(Box::new(FnType { params, ret }))
    }

    pub fn is_heap(&self) -> bool {
        matches!(self, Self::Vec(_) | Self::Text)
    }
}

#[derive(Debug, Serialize)]
pub struct Program {
    pub structs: Vec<StructDef>,
    pub enums: Vec<EnumDef>,
    pub functions: Vec<Function>,
    pub main: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StructDef {
    pub name: String,
    pub fields: Vec<FieldDef>,
    pub words: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct FieldDef {
    pub name: String,
    pub public: bool,
    pub ty: Type,
    pub offset: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct EnumDef {
    pub name: String,
    pub variants: Vec<VariantDef>,
    /// Tag word plus the largest payload.
    pub words: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct VariantDef {
    pub name: String,
    pub fields: Vec<(Type, u32)>,
}

impl Program {
    pub fn words(&self, ty: &Type) -> u32 {
        match ty {
            Type::Unit | Type::Never | Type::Error => 0,
            Type::Int | Type::Float | Type::Bool | Type::Str | Type::Vec(_) | Type::Text | Type::Task(_) => 1,
            Type::Struct(id) => self.structs[*id].words,
            Type::Enum(id) => self.enums[*id].words,
            Type::Fn(..) => 1 + CAPTURE_WORDS,
            Type::Array(elem, n) => self.words(elem).saturating_mul(*n),
        }
    }

    /// Aggregates live in memory and are handled by address.
    pub fn is_aggregate(&self, ty: &Type) -> bool {
        match ty {
            Type::Struct(_) | Type::Array(..) | Type::Fn(..) => true,
            Type::Enum(id) => !self.is_fieldless(*id),
            _ => false,
        }
    }

    pub fn is_fieldless(&self, id: usize) -> bool {
        self.enums[id].variants.iter().all(|v| v.fields.is_empty())
    }

    /// Move types are invalidated when used by value.
    pub fn is_move(&self, ty: &Type) -> bool {
        (self.is_aggregate(ty) && !matches!(ty, Type::Fn(..))) || ty.is_heap()
    }

    /// Whether a value leads to heap memory that must be freed with it. All
    /// words zero is a valid value of such a type, which owns nothing.
    pub fn owns(&self, ty: &Type) -> bool {
        match ty {
            Type::Vec(_) | Type::Text => true,
            Type::Struct(id) => self.structs[*id].fields.iter().any(|f| self.owns(&f.ty)),
            Type::Enum(id) => self.enums[*id].variants.iter().flat_map(|v| &v.fields).any(|f| self.owns(&f.0)),
            Type::Array(elem, _) => self.owns(elem),
            _ => false,
        }
    }

    pub fn type_name(&self, ty: &Type) -> String {
        match ty {
            Type::Int => "int".into(),
            Type::Float => "float".into(),
            Type::Bool => "bool".into(),
            Type::Str => "str".into(),
            Type::Vec(e) => format!("vec[{}]", self.type_name(e)),
            Type::Text => "text".into(),
            Type::Task(e) => format!("task[{}]", self.type_name(e)),
            Type::Unit => "()".into(),
            Type::Never => "never".into(),
            Type::Struct(id) => self.structs[*id].name.clone(),
            Type::Enum(id) => self.enums[*id].name.clone(),
            Type::Array(e, n) => format!("[{}; {n}]", self.type_name(e)),
            Type::Fn(f) => {
                let params: Vec<_> = f
                    .params
                    .iter()
                    .map(|(t, by)| {
                        let mark = by.map_or("", |mutable| if mutable { "&mut " } else { "&" });
                        format!("{mark}{}", self.type_name(t))
                    })
                    .collect();
                let ret = if f.ret == Type::Unit { String::new() } else { format!(" -> {}", self.type_name(&f.ret)) };
                format!("fn({}){ret}", params.join(", "))
            }
            Type::Error => "<error>".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum LocalKind {
    Let,
    Var,
    /// A borrowed parameter, or a part of a value that a `for` loop or
    /// `match` borrows.
    Ref {
        mutable: bool,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Local {
    pub name: String,
    pub ty: Type,
    pub kind: LocalKind,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize)]
pub struct Function {
    pub name: String,
    pub locals: Vec<Local>,
    /// The first `params` locals are the parameters.
    pub params: usize,
    pub ret: Type,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub ty: Type,
}

#[derive(Debug, Clone, Serialize)]
pub enum Stmt {
    Let(usize, Expr),
    /// The value is evaluated before the target place.
    Assign {
        target: Expr,
        op: Option<BinOp>,
        value: Expr,
    },
    Expr(Expr),
    While {
        cond: Expr,
        body: Block,
    },
    For {
        var: usize,
        start: Expr,
        end: Expr,
        inclusive: bool,
        body: Block,
        /// `for x in list`: `var` counts elements, and this local holds the
        /// given element. The list cannot change while the loop runs.
        each: Option<(usize, Expr)>,
    },
    Loop(Block),
    Break,
    Continue,
    Return(Option<Expr>),
}

#[derive(Debug, Clone, Serialize)]
pub struct Expr {
    pub ty: Type,
    pub span: Span,
    pub kind: ExprKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Builtin {
    Print,
    Write,
    Len,
    Clone,
    ToFloat,
    ToInt,
    Sqrt,
    Panic,
    /// The condition, then optionally the two values it compared.
    Assert,
    VecNew,
    HeapBytes,
    VecPush,
    VecGet,
    VecSet,
    VecPop,
    HeapReserve,
    HeapClear,
    HeapCapacity,
    TextNew,
    TextAppend,
    TextAppendText,
    /// `(int, float or bool, [decimals], text)`.
    Append,
    /// `(str or text, text)`.
    TextEq,
    /// `(task)`: its result.
    TaskWait,
    /// `(task)`: whether it has finished.
    TaskDone,
    /// A library function. Its arguments match the declared parameters.
    Lib(Lib),
}

#[derive(Debug, Clone, Serialize)]
pub enum Arg {
    Value(Expr),
    Ref { mutable: bool, place: Expr },
}

#[derive(Debug, Clone, Serialize)]
pub enum ExprKind {
    Unit,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Local(usize),
    /// A by-value use that invalidates the local.
    Move(usize),
    /// The same for a field of a local. Nothing is left there.
    /// The compiler also moves elements out of temporaries.
    Take(Box<Expr>),
    Field(Box<Expr>, u32),
    Index(Box<Expr>, Box<Expr>),
    StructLit(Vec<(u32, Expr)>),
    Variant(usize, Vec<(u32, Expr)>),
    Array(Vec<Expr>),
    Repeat(Box<Expr>, u32),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call(usize, Vec<Arg>),
    /// A call in another thread. Every argument is a value.
    Spawn(usize, Vec<Arg>),
    Builtin(Builtin, Vec<Expr>),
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
    /// `value?`: yield the `Ok` payload or return `Err` from the function.
    Try {
        value: Box<Expr>,
        ok_tag: usize,
        err_tag: usize,
        ret_enum: usize,
        ret_err_tag: usize,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Arm {
    pub pattern: Pattern,
    pub body: Expr,
}

#[derive(Debug, Clone, Serialize)]
pub enum Pattern {
    Any,
    Bind(usize),
    Int(i64),
    Bool(bool),
    Str(String),
    /// Fields are `(offset, local)`; ignored fields are omitted.
    Variant(usize, Vec<(u32, usize)>),
}
