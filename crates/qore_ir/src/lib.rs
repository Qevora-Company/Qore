//! Qore's backend-independent intermediate representation: a control-flow graph
//! over virtual registers and stack slots. See docs/spec/compiler-interface.md.
//!
//! Invariants: each register is assigned exactly once, and its definition
//! dominates every use. Offsets and sizes are in 8-byte words.

mod lower;

pub use lower::lower;

pub use qore_sema::library::{Kind, Lib};
use serde::Serialize;

pub const IR_SCHEMA_VERSION: u32 = 7;

pub type Reg = u32;
pub type BlockId = u32;
pub type SlotId = u32;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum RegType {
    I64,
    F64,
    /// The owner of a `text` or `vec`, or null. Memory that holds one never
    /// holds anything else, except that `Copy` moves it and `Fill` with zero
    /// makes it null.
    Heap,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum BinaryOp {
    /// Integer arithmetic traps on overflow and on division by zero.
    AddI,
    SubI,
    MulI,
    DivI,
    RemI,
    BitAndI,
    BitOrI,
    BitXorI,
    ShlI,
    ShrI,
    AddF,
    SubF,
    MulF,
    DivF,
    EqI,
    NeI,
    LtI,
    LeI,
    GtI,
    GeI,
    EqF,
    NeF,
    LtF,
    LeF,
    GtF,
    GeF,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum UnaryOp {
    NegI,
    NegF,
    Not,
    BitNot,
    IntToFloat,
    /// Traps if the value is NaN or outside the range of `int`.
    FloatToInt,
    SqrtF,
}

/// Storage of one vector element. Registers hold a scalar element as a full
/// word, and a larger element as its address.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Element {
    /// `bool`, stored as 0 or 1.
    Byte,
    Word,
    /// A struct, array or enum of this many words.
    Words(u32),
}

/// Values the runtime can print and append.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Scalar {
    Int,
    Float,
    Bool,
    Str,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum RuntimeFn {
    PrintInt,
    PrintFloat,
    PrintBool,
    PrintStr,
    /// `(float, decimals)`.
    PrintFixed,
    StrEq,
    Panic,
    /// `(text, site)`.
    PanicText,
    /// `(value, side)`: a value to show if the program panics next. Side 0 is
    /// the left of a comparison, 1 the right.
    Note(Scalar),
    /// `(site) -> vector`.
    VecNew(Element),
    HeapDrop,
    HeapClone,
    HeapLen,
    HeapCapacity,
    HeapBytes,
    HeapReserve,
    HeapClear,
    /// `(vector, value, site)`. The element is passed directly.
    VecPush(Element),
    /// `(vector, index, site) -> address`, valid until the vector changes.
    VecAddr(Element),
    /// `(vector, index, site) -> element`, typed by the destination register.
    VecGet(Element),
    /// `(vector, index, value, site)`.
    VecSet(Element),
    /// `(vector, site) -> element`. The address of a larger element is valid
    /// until the vector changes.
    VecPop(Element),
    TextNew,
    TextAppend,
    TextAppendText,
    /// `(text, value, site)`.
    TextAppendInt,
    TextAppendFloat,
    TextAppendBool,
    /// `(text, float, decimals, site)`.
    TextAppendFixed,
    /// `(text, str)`.
    TextEq,
    /// `(text, text)`.
    TextEqText,
    PrintText,
    /// A library function. A `str` parameter is two arguments: the `str` or
    /// `text`, and 1 if it is a `text`. The last argument is the site.
    Lib(Lib),
    /// `(words, results) -> address`: memory for the arguments of a task, and
    /// after them its results.
    TaskNew,
    /// `(address, site) -> task`: run function `.0`, which takes the address,
    /// in another thread.
    TaskStart(usize),
    /// `(task, site) -> address` of the results, once it has finished.
    TaskWait,
    /// `(task)`: free the memory of a task that was waited for.
    TaskFree,
    /// `(task) -> bool`.
    TaskDone,
    /// `() -> int`: which test to run, or -1.
    TestIndex,
}

#[derive(Debug, Clone, Serialize)]
pub enum Inst {
    ConstInt {
        dst: Reg,
        value: i64,
    },
    ConstFloat {
        dst: Reg,
        value: f64,
    },
    /// Address of string literal `index`.
    ConstStr {
        dst: Reg,
        index: usize,
    },
    SlotAddr {
        dst: Reg,
        slot: SlotId,
    },
    Offset {
        dst: Reg,
        base: Reg,
        words: u32,
    },
    /// Bounds-checked element address. `site` indexes a location string.
    ElemAddr {
        dst: Reg,
        base: Reg,
        index: Reg,
        len: u32,
        elem_words: u32,
        site: usize,
    },
    Load {
        dst: Reg,
        addr: Reg,
        offset: u32,
    },
    Store {
        addr: Reg,
        offset: u32,
        value: Reg,
    },
    Copy {
        dst: Reg,
        src: Reg,
        words: u32,
    },
    Fill {
        dst: Reg,
        value: Reg,
        count: u32,
    },
    Binary {
        dst: Reg,
        op: BinaryOp,
        lhs: Reg,
        rhs: Reg,
        site: usize,
    },
    Unary {
        dst: Reg,
        op: UnaryOp,
        src: Reg,
        site: usize,
    },
    Call {
        dst: Option<Reg>,
        function: usize,
        args: Vec<Reg>,
    },
    Runtime {
        dst: Option<Reg>,
        function: RuntimeFn,
        args: Vec<Reg>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub enum Terminator {
    Jump(BlockId),
    Branch { cond: Reg, then: BlockId, otherwise: BlockId },
    Return(Option<Reg>),
    Unreachable,
}

#[derive(Debug, Clone, Serialize)]
pub struct Block {
    pub insts: Vec<Inst>,
    pub terminator: Terminator,
}

#[derive(Debug, Clone, Serialize)]
pub struct Function {
    pub name: String,
    /// Parameters are registers `0..params.len()`.
    pub params: Vec<RegType>,
    pub ret: Option<RegType>,
    pub regs: Vec<RegType>,
    /// Size of each stack slot.
    pub slots: Vec<u32>,
    /// Block 0 is the entry.
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Module {
    pub functions: Vec<Function>,
    pub strings: Vec<String>,
    pub main: usize,
    /// Whether structs, enums, arrays or lists hold owners of other lists.
    pub nested_owners: bool,
}
