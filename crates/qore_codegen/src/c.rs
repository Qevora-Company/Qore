//! C backend for release builds.
//!
//! The output is one self-contained translation unit, runtime included, so that
//! an optimizing C compiler sees the whole program. It must behave exactly like
//! the Cranelift backend: the same checks, the same panics, the same results.
//!
//! Aliasing rules the output relies on (`-fstrict-aliasing`):
//! - Slots and list elements are only accessed as `word` (`long long`), as
//!   `_Bool` for `vec[bool]`, or through `memcpy`. A float is stored as its bits.
//! - `qore_heap` headers use `size_t` and pointer fields. Where `size_t` is
//!   `unsigned long`, the compiler knows that writing an element cannot change
//!   the length of a list.
//! - Memory holding a `qore_heap *` is only accessed as such, so writing an
//!   element cannot change which list a reference leads to either.

use crate::counted::{self, Counted, Fixed, Linear};
use crate::cranelift::{constant_ints, mersenne_mask, width, Check, MAX_FRAME_BYTES};
use crate::{slots, steady};
use qore_ir::{BinaryOp, Block, Element, Function, Inst, Kind, Module, Reg, RegType, RuntimeFn, Scalar, Terminator, UnaryOp};
use std::fmt::Write;

/// Flags the generated code needs. Contracting `a * b + c` into one operation
/// would make results depend on the processor.
pub const C_FLAGS: &[&str] = &["-std=gnu11", "-O3", "-w", "-fno-math-errno", "-fno-trapping-math", "-ffp-contract=off"];

const PRELUDE: &str = r#"
typedef long long word;
typedef unsigned long long uword;
_Static_assert(sizeof(word) == 8 && sizeof(double) == 8, "words are 8 bytes");

#define UNLIKELY(x) __builtin_expect(!!(x), 0)
#define LIKELY(x) __builtin_expect(!!(x), 1)
/* Keep the compiler from using what it knows about a variable. */
#define HIDE(x) __asm__("" : "+r"(x))
#ifdef __clang__
#define PICK(c, a, b) (__builtin_unpredictable(c) ? (a) : (b))
#else
#define PICK(c, a, b) ((c) ? (a) : (b))
#endif
#define CHECK(bad, code, site) \
    do { if (UNLIKELY(bad)) { qore_trap((code), (site)); __builtin_unreachable(); } } while (0)
/* GCC makes worse loops when it knows more about indexes. */
#ifdef __clang__
#define KNOWN(x) __builtin_assume(x)
#else
#define KNOWN(x) ((void)0)
#endif
#define PTR(v) ((word *)(intptr_t)(v))
#define STR(v) ((const qore_str *)(intptr_t)(v))
#define VAL(p) ((word)(intptr_t)(p))

static inline double as_float(uword bits) { double v; memcpy(&v, &bits, 8); return v; }
static inline word as_word(double v) { word bits; memcpy(&bits, &v, 8); return bits; }

static inline void fill(word *dst, word value, word count) {
    for (word i = 0; i < count; i++) dst[i] = value;
}

/* As qore_text_append, but always copied into the program. */
QORE_INLINE void append_str(qore_heap *h, const qore_str *s, const qore_str *at) {
    append_chars(h, s->data, (size_t)s->len, at);
}

static inline word divide(word a, word b, const qore_str *at) {
    CHECK(b == 0, 1, at);
#if defined(__x86_64__) && !defined(__clang__)
    /* 64-bit division is slow; clang makes this test by itself. */
    if (!__builtin_constant_p(b) && (((uword)a | (uword)b) >> 32) == 0) return (uint32_t)a / (uint32_t)b;
#endif
    CHECK(b == -1 && a == INT64_MIN, 0, at);
    return a / b;
}

static inline word remainder_of(word a, word b, const qore_str *at) {
    CHECK(b == 0, 1, at);
#if defined(__x86_64__) && !defined(__clang__)
    if (!__builtin_constant_p(b) && (((uword)a | (uword)b) >> 32) == 0) return (uint32_t)a % (uint32_t)b;
#endif
    CHECK(b == -1 && a == INT64_MIN, 0, at);
    return a % b;
}

/* a % mask for mask = 2^k - 1 and k >= 31, as in the Cranelift backend. */
static inline word mersenne(word a, uword mask, int shift) {
    uword m = a < 0 ? 0 - (uword)a : (uword)a;
    m = (m & mask) + (m >> shift);
    m = (m & mask) + (m >> shift);
    m = m >= mask ? m - mask : m;
    return (word)(a < 0 ? 0 - m : m);
}

static inline word to_int(double v, const qore_str *at) {
    CHECK(!(v >= -9223372036854775808.0 && v < 9223372036854775808.0), 3, at);
    return (word)v;
}

static inline word *element(unsigned char *data, word index, word words) {
    return (word *)data + index * words;
}

static inline void check_index(size_t len, word index, const qore_str *at) {
    CHECK((uword)index >= len, 5, at);
    /* The runtime refuses larger lists. Saying so proves that arithmetic on an
       index that passed this check does not overflow. */
    KNOWN((uword)index < QORE_OBJECT_LIMIT);
}

static inline word list_len(size_t len) {
    KNOWN(len <= QORE_OBJECT_LIMIT);
    return (word)len;
}

/* Index for the new last element. */
static inline word push_index(qore_heap *h, const qore_str *at) {
    if (UNLIKELY(h->len == h->cap)) qore_vec_grow(h, at);
    return (word)h->len;
}

/* The same for a list whose header is a local variable. Only a copy of the
   header leaves the function, so the original can stay in registers, and the
   length is known not to change. */
QORE_INLINE word push_index_local(qore_heap *h, const qore_str *at) {
    if (UNLIKELY(h->len == h->cap)) {
        qore_heap copy = *h;
        qore_vec_grow(&copy, at);
        h->cap = copy.cap;
        h->data = copy.data;
    }
    return (word)h->len;
}

QORE_INLINE void reserve_local(qore_heap *h, word count, const qore_str *at) {
    qore_heap copy = *h;
    qore_heap_reserve(&copy, count, at);
    h->cap = copy.cap;
    h->data = copy.data;
}

/* A width of zero marks a local header without a list. */
QORE_INLINE void drop_local(qore_heap *h) {
    if (!h->width) return;
    heap_bytes -= (word)(sizeof *h + h->cap * h->width);
    storage_free(h->data, h->cap * h->width);
}

static inline word pop_index(qore_heap *h, const qore_str *at) {
    CHECK(h->len == 0, 6, at);
    return (word)--h->len;
}
"#;

fn c_type(t: RegType) -> &'static str {
    match t {
        RegType::I64 => "word",
        RegType::F64 => "double",
        RegType::Heap => "qore_heap *",
    }
}

fn string_literal(out: &mut String, s: &str) {
    out.push('"');
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b == b' ' {
            out.push(char::from(b));
        } else {
            // Three octal digits never run into the next character.
            let _ = write!(out, "\\{b:03o}");
        }
    }
    out.push('"');
}

/// Translate a module to C source, to be compiled with `C_FLAGS`.
pub fn emit(ir: &Module) -> Result<String, String> {
    emit_with(ir, &crate::runtime_c(ir))
}

/// The same for the WebAssembly target of Clang.
pub fn emit_wasm(ir: &Module) -> Result<String, String> {
    emit_with(ir, &crate::wasm_runtime_c(ir)?)
}

fn emit_with(ir: &Module, runtime: &str) -> Result<String, String> {
    let mut out = String::with_capacity(runtime.len() + 64 * 1024);
    out.push_str(runtime);
    out.push_str(PRELUDE);
    for (n, s) in ir.strings.iter().enumerate() {
        let _ = write!(out, "static const qore_str str{n} = {{{}, ", s.len());
        string_literal(&mut out, s);
        out.push_str("};\n");
    }
    for (n, f) in ir.functions.iter().enumerate() {
        out.push_str("static ");
        prototype(&mut out, &format!("f{n}"), f);
        out.push_str(";\n");
    }
    for (n, (f, lists)) in ir.functions.iter().zip(steady::analyze(&ir.functions)).enumerate() {
        // Copies of the function that its calls to itself expand into.
        let copies = unrolling(n, f);
        for level in (0..=copies).rev() {
            let name = |level| if level == 0 { format!("f{n}") } else { format!("f{n}_{level}") };
            if level > 0 {
                out.push_str("QORE_INLINE ");
            } else {
                out.push_str("static ");
            }
            let next = name(if level == copies { 0 } else { level + 1 });
            FunctionWriter::new(f, lists.clone(), &mut out).write(&name(level), (n, next))?;
        }
    }
    let main = ir.main;
    if ir.functions[main].ret.is_some() {
        let _ = writeln!(out, "int64_t qore_main(void) {{ return f{main}(); }}");
    } else {
        let _ = writeln!(out, "int64_t qore_main(void) {{ f{main}(); return 0; }}");
    }
    Ok(out)
}

/// How many levels of a small function's calls to itself to expand in place,
/// which saves most of the calls. C compilers rarely do this on their own.
fn unrolling(index: usize, f: &Function) -> u32 {
    const MAX_LEVELS: u32 = 3;
    const MAX_INSTS: usize = 500;
    const MAX_FRAME_WORDS: u32 = 32;
    let insts = || f.blocks.iter().flat_map(|b| &b.insts);
    let calls = insts().filter(|i| matches!(i, Inst::Call { function, .. } if *function == index)).count();
    if calls == 0 || f.slots.iter().sum::<u32>() > MAX_FRAME_WORDS {
        return 0;
    }
    let (mut levels, mut copies, mut total) = (0, 1, insts().count());
    while levels < MAX_LEVELS {
        copies *= calls;
        total += copies * insts().count();
        if total > MAX_INSTS {
            break;
        }
        levels += 1;
    }
    levels
}

/// Whether neither the variable `slot` nor the length of its list changes in
/// the blocks of `body`.
fn keeps_length(f: &Function, plan: &slots::Plan, local: &LocalLists, slot: usize, body: &[usize]) -> bool {
    use RuntimeFn::*;
    let insts = || body.iter().flat_map(|&n| &f.blocks[n].insts);
    insts().all(|inst| match *inst {
        Inst::Store { addr, .. } => plan.addresses[addr as usize] != Some(slot),
        Inst::Call { .. } => local.slots[slot].is_some(),
        Inst::Runtime { function: HeapLen | HeapCapacity | VecGet(_) | VecSet(_) | VecAddr(_) | HeapBytes, .. } => true,
        // Other names for the list exist only if it can leave the function.
        Inst::Runtime { ref args, .. } => local.slots[slot].is_some() && !args.iter().any(|&a| local.regs[a as usize] == Some(slot as u32)),
        _ => true,
    })
}

/// By register: the variable that a list was read from.
fn heap_variables(f: &Function, plan: &slots::Plan) -> Vec<Option<usize>> {
    let mut variables = vec![None; f.regs.len()];
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Inst::Load { dst, addr, .. } = *inst {
            variables[dst as usize] = plan.addresses[addr as usize].filter(|&slot| plan.types[slot] == Some(RegType::Heap));
        }
    }
    variables
}

fn prototype(out: &mut String, name: &str, f: &Function) {
    let _ = write!(out, "{} {name}(", f.ret.map_or("void", c_type));
    for (i, &t) in f.params.iter().enumerate() {
        let _ = write!(out, "{}{} r{i}", if i > 0 { ", " } else { "" }, c_type(t));
    }
    out.push_str(if f.params.is_empty() { "void)" } else { ")" });
}

struct FunctionWriter<'a> {
    ir: &'a Function,
    out: &'a mut String,
    plan: slots::Plan,
    constants: Vec<Option<i64>>,
    /// Registers with an address inside a known slot: (slot, words).
    places: Vec<Option<(u32, u32)>>,
    /// Registers declared as `word *`.
    pointers: Vec<bool>,
    /// Parameter of the steady list that a register owns.
    lists: Vec<Option<Reg>>,
    /// Steady lists that this function does not pass on.
    unshared: Vec<bool>,
    local: LocalLists,
    /// By register: the variable that a list was read from.
    variables: Vec<Option<usize>>,
    counted: Counted,
    /// The loop whose test up front covers the instruction being written.
    covered: Option<usize>,
    /// By result: a division that leaves no remainder, by two to this power.
    exact: Vec<Option<u32>>,
    /// By result: a step of a counter that cannot overflow in a human lifetime.
    steps: Vec<bool>,
    own: (usize, String),
}

/// Counters like `rounds += 1` in a loop that nobody knows the length of. If the
/// variable only ever starts from a small constant and moves by one, it takes
/// 2^62 steps to overflow, which is decades at one step per nanosecond. This
/// holds only if every step is really made, so `binary` keeps the C compiler
/// from working out many at once. That costs more than the check where the
/// variable is also an index or a limit, so it must have no other use in the loop.
fn slow_counters(ir: &Function, plan: &slots::Plan, constants: &[Option<i64>], counted: &Counted) -> Vec<bool> {
    const MAX_BLOCKS: usize = 200;
    let mut steps = vec![false; ir.regs.len()];
    if ir.blocks.len() > MAX_BLOCKS {
        return steps;
    }
    let next = |block: usize| match ir.blocks[block].terminator {
        Terminator::Jump(to) => vec![to as usize],
        Terminator::Branch { then, otherwise, .. } => vec![then as usize, otherwise as usize],
        _ => Vec::new(),
    };
    let reaches = |from: usize, to: usize| {
        let mut seen = vec![false; ir.blocks.len()];
        let mut open = next(from);
        while let Some(block) = open.pop() {
            if block == to {
                return true;
            }
            if !std::mem::replace(&mut seen[block], true) {
                open.extend(next(block));
            }
        }
        false
    };
    for slot in (0..ir.slots.len()).filter(|&slot| plan.types[slot] == Some(RegType::I64)) {
        let here = |addr: Reg| plan.addresses[addr as usize] == Some(slot);
        // Registers that hold the variable, with their blocks.
        let mut loads = Vec::new();
        for (n, block) in ir.blocks.iter().enumerate() {
            loads.extend(block.insts.iter().filter_map(|i| match *i {
                Inst::Load { dst, addr, .. } if here(addr) => Some((dst, n)),
                _ => None,
            }));
        }
        let step = |value: Reg, block: usize| {
            ir.blocks[block].insts.iter().any(|i| match *i {
                Inst::Binary { dst, op: BinaryOp::AddI | BinaryOp::SubI, lhs, rhs, .. } => {
                    let by_one = matches!(constants[rhs as usize], Some(1 | -1));
                    dst == value && by_one && loads.contains(&(lhs, block)) && counted.sums[dst as usize].is_none()
                }
                _ => false,
            })
        };
        let mut found = Vec::new();
        let mut fits = true;
        for (n, block) in ir.blocks.iter().enumerate() {
            for inst in &block.insts {
                match *inst {
                    Inst::Store { addr, value, .. } if here(addr) => match constants[value as usize] {
                        Some(start) => fits &= i32::try_from(start).is_ok(),
                        None if step(value, n) => found.push((value, n)),
                        None => fits = false,
                    },
                    _ => {}
                }
            }
        }
        if !fits || found.is_empty() || found.len() > 4 {
            continue;
        }
        let used_in_loop = ir.blocks.iter().enumerate().any(|(n, block)| {
            let mut other = false;
            for inst in &block.insts {
                let own = matches!(*inst, Inst::Binary { dst, .. } if found.iter().any(|f| f.0 == dst));
                steady::uses(inst, &mut |r, _| other |= !own && loads.iter().any(|l| l.0 == r));
            }
            other && found.iter().any(|f| f.1 == n || (reaches(f.1, n) && reaches(n, f.1)))
        });
        if !used_in_loop && found.iter().all(|f| reaches(f.1, f.1)) {
            found.iter().for_each(|f| steps[f.0 as usize] = true);
        }
    }
    steps
}

/// Divisions behind a test like `n % 2 == 0`. They only need a shift: rounding
/// towards zero, which costs more steps, makes no difference there.
fn exact_divisions(ir: &Function, plan: &slots::Plan, constants: &[Option<i64>]) -> Vec<Option<u32>> {
    let mut exact = vec![None; ir.regs.len()];
    let mut ways_in = vec![0; ir.blocks.len()];
    let mut enter = |block: u32| ways_in[block as usize] += 1;
    for block in &ir.blocks {
        match block.terminator {
            Terminator::Jump(to) => enter(to),
            Terminator::Branch { then, otherwise, .. } => {
                enter(then);
                enter(otherwise);
            }
            _ => {}
        }
    }
    let variable = |addr: Reg| plan.addresses[addr as usize].filter(|&slot| plan.types[slot] == Some(RegType::I64));
    for block in &ir.blocks {
        let Terminator::Branch { cond, then, otherwise } = block.terminator else { continue };
        let made = |r: Reg| block.insts.iter().position(|i| matches!(*i, Inst::Binary { dst, .. } | Inst::Load { dst, .. } if dst == r));
        let binary = |r: Reg| match block.insts[made(r)?] {
            Inst::Binary { op, lhs, rhs, .. } => Some((op, lhs, rhs)),
            _ => None,
        };
        // `variable % by == 0`, or `!=` for the other way.
        let test = || {
            let (op, rest, zero) = binary(cond)?;
            let target = match op {
                BinaryOp::EqI => then,
                BinaryOp::NeI => otherwise,
                _ => return None,
            };
            let (BinaryOp::RemI, value, by) = binary(rest)? else { return None };
            let by = constants[by as usize].filter(|&by| by > 1 && constants[zero as usize] == Some(0))?;
            let at = made(value)?;
            let Inst::Load { addr, .. } = block.insts[at] else { return None };
            let slot = variable(addr)?;
            let changed = |i: &Inst| matches!(*i, Inst::Store { addr, .. } if variable(addr) == Some(slot));
            (!block.insts[at..].iter().any(changed)).then_some((target, slot, by))
        };
        let Some((target, slot, by)) = test().filter(|t| ways_in[t.0 as usize] == 1 && t.0 != 0) else { continue };
        let mut same = Vec::new();
        for inst in &ir.blocks[target as usize].insts {
            match *inst {
                Inst::Load { dst, addr, .. } if variable(addr) == Some(slot) => same.push(dst),
                Inst::Store { addr, .. } if variable(addr) == Some(slot) => break,
                Inst::Binary { dst, op: BinaryOp::DivI, lhs, rhs, .. } if same.contains(&lhs) => {
                    let part = constants[rhs as usize].filter(|&p| p > 0 && p.count_ones() == 1 && by % p == 0);
                    exact[dst as usize] = part.map(|p| p.trailing_zeros());
                }
                _ => {}
            }
        }
    }
    exact
}

/// One side of a choice between two values.
struct Arm {
    slot: usize,
    value: Reg,
    next: u32,
    /// A variable, and the lowest and highest value for which nothing overflows.
    range: Option<(usize, i64, i64)>,
}

/// Nested choices that all end in setting the same list element, or in leaving it
/// as it is.
enum Outcome {
    /// Nothing but the value to store, if any.
    Leaf(usize, Option<Reg>),
    Fork(usize, Reg, Box<Outcome>, Box<Outcome>),
}

/// What the outcomes of one choice have in common.
struct Common {
    /// The loop whose test up front covers every index.
    id: usize,
    /// The elements of the list, and the index as a variable and what is added.
    place: Option<(Reg, String, usize, i64)>,
    next: Option<usize>,
    operations: usize,
    stores: usize,
}

/// Lists that never leave the function that creates them need no separate
/// header on the heap, and loops can keep their length in a register.
struct LocalLists {
    /// By slot: the element type, if the slot itself is the header.
    slots: Vec<Option<Element>>,
    /// By register: the slot it was loaded from.
    regs: Vec<Option<u32>>,
    /// By register: a new list that goes straight into such a slot.
    new: Vec<bool>,
}

fn local_lists(f: &Function, plan: &slots::Plan) -> LocalLists {
    use RuntimeFn::*;
    let mut element: Vec<Option<Element>> = vec![None; f.slots.len()];
    let mut good: Vec<bool> = plan.types.iter().map(|t| *t == Some(RegType::Heap)).collect();
    let mut source: Vec<Option<u32>> = vec![None; f.regs.len()];
    let mut made: Vec<Option<Element>> = vec![None; f.regs.len()];
    let mut null = vec![false; f.regs.len()];
    let mut uses = vec![0; f.regs.len()];
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        steady::uses(inst, &mut |r, _| uses[r as usize] += 1);
        match *inst {
            Inst::ConstInt { dst, value: 0 } => null[dst as usize] = true,
            Inst::Runtime { dst: Some(dst), function: VecNew(e), .. } => made[dst as usize] = Some(e),
            Inst::Load { dst, addr, .. } => {
                source[dst as usize] = plan.addresses[addr as usize].filter(|&s| good[s]).map(|s| s as u32);
            }
            _ => {}
        }
    }
    let mut stores = Vec::new();
    for block in &f.blocks {
        // Owners loaded in this block from a slot that has not changed since.
        let mut fresh: Vec<Reg> = Vec::new();
        for inst in &block.insts {
            match *inst {
                Inst::Load { dst, .. } => fresh.push(dst),
                Inst::Store { addr, value, .. } => {
                    if let Some(from) = source[value as usize] {
                        good[from as usize] = false;
                    }
                    if let Some(slot) = plan.addresses[addr as usize] {
                        fresh.retain(|&r| source[r as usize] != Some(slot as u32));
                        match made[value as usize].filter(|_| uses[value as usize] == 1) {
                            Some(e) if element[slot].is_none_or(|old| old == e) => {
                                element[slot] = Some(e);
                                stores.push((slot, value));
                            }
                            _ => good[slot] &= null[value as usize],
                        }
                    }
                }
                _ => steady::uses(inst, &mut |r, usage| {
                    if let Some(slot) = source[r as usize] {
                        let known = matches!(
                            usage,
                            steady::Use::Runtime(
                                HeapLen
                                    | HeapCapacity
                                    | HeapClear
                                    | HeapReserve
                                    | HeapDrop
                                    | VecPush(_)
                                    | VecAddr(_)
                                    | VecGet(_)
                                    | VecSet(_)
                                    | VecPop(_),
                                0
                            )
                        );
                        good[slot as usize] &= known && fresh.contains(&r);
                    }
                }),
            }
        }
        if let Terminator::Return(Some(r)) | Terminator::Branch { cond: r, .. } = block.terminator {
            if let Some(slot) = source[r as usize] {
                good[slot as usize] = false;
            }
        }
    }
    let slots: Vec<_> = element.into_iter().zip(good).map(|(e, good)| e.filter(|_| good)).collect();
    let regs = source.into_iter().map(|s| s.filter(|&s| slots[s as usize].is_some())).collect();
    let mut new = vec![false; f.regs.len()];
    stores.into_iter().filter(|&(slot, _)| slots[slot].is_some()).for_each(|(_, r)| new[r as usize] = true);
    LocalLists { slots, regs, new }
}

impl<'a> FunctionWriter<'a> {
    fn new(ir: &'a Function, lists: Vec<Option<Reg>>, out: &'a mut String) -> Self {
        let mut places = vec![None; ir.regs.len()];
        let mut pointers = vec![false; ir.regs.len()];
        // `Offset` may come before the block that defines its base in the list
        // of blocks; such a register is simply not resolved.
        for inst in ir.blocks.iter().flat_map(|b| &b.insts) {
            match *inst {
                Inst::SlotAddr { dst, slot } => places[dst as usize] = Some((slot, 0)),
                Inst::Offset { dst, base, words } => {
                    places[dst as usize] = places[base as usize].map(|(slot, at)| (slot, at + words));
                    pointers[dst as usize] = places[dst as usize].is_none();
                }
                Inst::ElemAddr { dst, .. }
                | Inst::Runtime {
                    dst: Some(dst),
                    function: RuntimeFn::VecAddr(_) | RuntimeFn::VecGet(Element::Words(_)) | RuntimeFn::VecPop(Element::Words(_)),
                    ..
                } => pointers[dst as usize] = true,
                _ => {}
            }
        }
        let plan = slots::analyze(ir);
        let mut unshared = vec![true; ir.params.len()];
        for inst in ir.blocks.iter().flat_map(|b| &b.insts) {
            if let Inst::Call { args, .. } = inst {
                args.iter().filter(|&&a| (a as usize) < ir.params.len()).for_each(|&a| unshared[a as usize] = false);
            }
        }
        let constants = constant_ints(ir);
        let local = local_lists(ir, &plan);
        let variables = heap_variables(ir, &plan);
        let counted = counted::analyze(ir, &plan, &constants, |list, body| {
            lists[list as usize].is_some() || variables[list as usize].is_some_and(|slot| keeps_length(ir, &plan, &local, slot, body))
        });
        let exact = exact_divisions(ir, &plan, &constants);
        let steps = slow_counters(ir, &plan, &constants, &counted);
        FunctionWriter {
            steps,
            exact,
            ir,
            out,
            local,
            variables,
            counted,
            covered: None,
            unshared,
            plan,
            constants,
            places,
            pointers,
            lists,
            own: (usize::MAX, String::new()),
        }
    }

    fn length(&self, r: Reg) -> String {
        self.lists[r as usize].map_or_else(|| format!("{}->len", self.value(r)), |p| format!("len{p}"))
    }

    fn data(&self, r: Reg) -> String {
        self.lists[r as usize].map_or_else(|| format!("{}->data", self.value(r)), |p| format!("data{p}"))
    }

    /// A register as a value of its own type.
    fn value(&self, r: Reg) -> String {
        if let Some(p) = self.lists[r as usize] {
            return format!("list{p}");
        }
        if let Some(slot) = self.local.regs[r as usize] {
            return format!("(&s{slot})");
        }
        if let Some((slot, at)) = self.places[r as usize] {
            format!("VAL(s{slot} + {at})")
        } else if self.pointers[r as usize] {
            format!("VAL(r{r})")
        } else if let Some(v) = self.constants[r as usize] {
            if v == 0 && self.ir.regs[r as usize] == RegType::Heap {
                return "((qore_heap *)0)".into();
            }
            int_literal(v)
        } else {
            format!("r{r}")
        }
    }

    /// A register as a `word *`.
    fn pointer(&self, r: Reg) -> String {
        if let Some((slot, at)) = self.places[r as usize] {
            format!("(s{slot} + {at})")
        } else if self.pointers[r as usize] {
            format!("r{r}")
        } else {
            format!("PTR(r{r})")
        }
    }

    /// A register as the `word` to keep in memory.
    fn bits(&self, r: Reg) -> String {
        match self.ir.regs[r as usize] {
            RegType::I64 | RegType::Heap => self.value(r),
            RegType::F64 => format!("as_word(r{r})"),
        }
    }

    /// The memory word `text` as the type of `r`.
    fn typed(&self, r: Reg, text: String) -> String {
        match self.ir.regs[r as usize] {
            RegType::I64 | RegType::Heap => text,
            RegType::F64 => format!("as_float((uword){text})"),
        }
    }

    /// The memory at `addr`, which holds a value like that of register `r`.
    fn memory(&self, addr: Reg, offset: u32, r: Reg) -> String {
        let pointer = self.pointer(addr);
        match self.ir.regs[r as usize] {
            RegType::Heap => format!("((qore_heap **){pointer})[{offset}]"),
            _ => format!("{pointer}[{offset}]"),
        }
    }

    fn promoted(&self, addr: Reg) -> Option<usize> {
        self.plan.addresses[addr as usize].filter(|&slot| self.plan.types[slot].is_some())
    }

    /// `own.1` is what to call instead of function `own.0`, the function itself.
    fn write(mut self, name: &str, own: (usize, String)) -> Result<(), String> {
        let frame: u64 = self.ir.slots.iter().map(|&w| u64::from(w.max(1)) * 8).sum();
        if frame > MAX_FRAME_BYTES {
            return Err(format!("`{}` needs a {frame}-byte stack frame; the limit is {MAX_FRAME_BYTES}", self.ir.name));
        }
        self.own = own;
        prototype(self.out, name, self.ir);
        self.out.push_str(" {\n");
        for (r, &ty) in self.ir.regs.iter().enumerate().skip(self.ir.params.len()) {
            if self.pointers[r] {
                let _ = writeln!(self.out, "word *r{r};");
            } else if self.places[r].is_none()
                && self.constants[r].is_none()
                && self.lists[r].is_none()
                && self.local.regs[r].is_none()
                && !self.local.new[r]
            {
                let _ = writeln!(self.out, "{} r{r};", c_type(ty));
            }
        }
        for (slot, &words) in self.ir.slots.iter().enumerate() {
            let _ = match self.plan.types[slot] {
                Some(_) if self.local.slots[slot].is_some() => writeln!(self.out, "qore_heap s{slot} = {{0}};"),
                Some(ty) => writeln!(self.out, "{} s{slot};", c_type(ty)),
                None => writeln!(self.out, "word s{slot}[{}];", words.max(1)),
            };
        }
        let ir = self.ir;
        for p in (0..ir.params.len() as Reg).filter(|&p| self.lists.contains(&Some(p))) {
            let _ = writeln!(self.out, "qore_heap *const list{p} = *(qore_heap **)PTR(r{p});");
            let _ = writeln!(self.out, "const size_t len{p} = list{p}->len;");
            // The borrow checker rules out another way to a list that this
            // function writes to, unless a callee gets the same reference.
            let restrict = if self.unshared[p as usize] { "restrict " } else { "" };
            let _ = writeln!(self.out, "unsigned char *const {restrict}data{p} = list{p}->data;");
        }
        for n in 0..self.counted.loops.len() {
            let _ = writeln!(self.out, "_Bool fast{n};");
        }
        self.out.push_str("goto b0;\n");
        for (n, block) in ir.blocks.iter().enumerate() {
            let _ = writeln!(self.out, "b{n}:;");
            for (at, inst) in block.insts.iter().enumerate() {
                self.covered = self.counted.accesses.get(&(n, at)).copied();
                self.inst(inst);
            }
            if let Some(&id) = self.counted.entries.get(&n) {
                let test = self.loop_test(id);
                self.line(&test);
            }
            let line = match block.terminator {
                Terminator::Jump(t) => format!("goto b{t};"),
                Terminator::Branch { cond, then, otherwise } => {
                    self.choice(n, cond, then as usize, otherwise as usize);
                    self.stored_choice(cond, then as usize, otherwise as usize);
                    format!("if ({}) goto b{then}; else goto b{otherwise};", self.value(cond))
                }
                Terminator::Return(Some(v)) => format!("return {};", self.value(v)),
                Terminator::Return(None) if ir.ret.is_none() => "return;".into(),
                Terminator::Return(None) | Terminator::Unreachable => "__builtin_trap();".into(),
            };
            self.line(&line);
        }
        self.out.push_str("}\n");
        Ok(())
    }

    /// `if c { x = a } else { x = b }` with only a little arithmetic in `a` and
    /// `b`. C compilers like to compute both and pick one, which avoids
    /// mispredicted branches, but the overflow checks stop them. Do it here, and
    /// go through the branches after all if any of it could overflow.
    fn choice(&mut self, block: usize, cond: Reg, then: usize, otherwise: usize) {
        let (Some(a), Some(b)) = (self.arm(then), self.arm(otherwise)) else { return };
        if a.slot != b.slot || a.next != b.next || then == otherwise || self.constants[cond as usize].is_some() {
            return;
        }
        let ranges: Vec<_> = [a.range, b.range].into_iter().flatten().collect();
        // One comparison covers the numbers from zero on, which are the usual
        // ones, and two operations cover the negative ones as well.
        let near = ranges.iter().map(|&(slot, _, high)| format!("(uword)s{slot} <= {high}ULL")).collect();
        let all = |&(slot, low, high): &(usize, i64, i64)| {
            format!("(uword)s{slot} - (uword){} <= {}ULL", int_literal(low), high.wrapping_sub(low) as u64)
        };
        let mut tests: Vec<Vec<String>> = vec![near];
        if !ranges.is_empty() {
            tests.push(ranges.iter().map(all).collect());
        }
        let again = self.condition(block, cond);
        let mut hidden: Vec<usize> = ranges.iter().map(|r| r.0).collect();
        hidden.sort_unstable();
        hidden.dedup();
        for (n, test) in tests.iter().enumerate() {
            let test = if test.is_empty() { "1".into() } else { test.join(" && ") };
            self.out.push_str("{ ");
            if n > 0 {
                // Or the compiler makes one test of the two. Making the condition
                // again saves the usual way from keeping it for the other one.
                for slot in &hidden {
                    let _ = write!(self.out, "HIDE(s{slot}); ");
                }
                for &inst in &again {
                    self.inst(inst);
                }
            }
            let _ = writeln!(self.out, "if (LIKELY({test})) {{");
            for inst in [then, otherwise].iter().flat_map(|&n| &self.ir.blocks[n].insts) {
                match *inst {
                    Inst::Binary { dst, op: op @ (BinaryOp::AddI | BinaryOp::SubI | BinaryOp::MulI), lhs, rhs, .. } => {
                        let sign = match op {
                            BinaryOp::SubI => "-",
                            BinaryOp::MulI => "*",
                            _ => "+",
                        };
                        let _ = writeln!(self.out, "r{dst} = (word)((uword){} {sign} (uword){});", self.value(lhs), self.value(rhs));
                    }
                    Inst::Store { .. } => {}
                    _ => self.inst(inst),
                }
            }
            let (c, x, y) = (self.value(cond), self.value(a.value), self.value(b.value));
            let _ = writeln!(self.out, "s{} = PICK({c}, {x}, {y}); goto b{}; }} }}", a.slot, a.next);
        }
        let c = self.value(cond);
        // Without this, the compiler merges both ways and branches again.
        let _ = writeln!(self.out, "HIDE({c});");
    }

    /// `if a { v[i] = x } else if b { v[i] = y }`, the heart of many tables that are
    /// filled step by step. Which way it goes is often hard to predict, so compute
    /// every value, pick one, and store it. Leaving the element alone becomes
    /// storing what it already holds. As in `choice`, go through the branches if
    /// anything could overflow. It has to be known that the index is in range,
    /// so this only happens in loops that are tested up front.
    fn stored_choice(&mut self, cond: Reg, then: usize, otherwise: usize) {
        let Some(id) = self.stored_loop(then).or_else(|| self.stored_loop(otherwise)) else { return };
        let mut common = Common { id, place: None, next: None, operations: 0, stores: 0 };
        let Some(a) = self.outcome(then, &mut common, 0) else { return };
        let Some(b) = self.outcome(otherwise, &mut common, 0) else { return };
        let nested = [&a, &b].iter().any(|o| matches!(o, Outcome::Fork(..)));
        let (Some((_, data, slot, plus)), Some(next)) = (common.place, common.next) else { return };
        if !nested || common.stores < 2 || self.constants[cond as usize].is_some() {
            return;
        }
        let element = format!("*element({data}, s{slot} + ({plus}), 1)");
        let _ = writeln!(self.out, "if (fast{id}) {{ _Bool bad = 0;");
        let covered = self.covered.replace(id);
        let (x, y) = (self.write_outcome(&a, &element), self.write_outcome(&b, &element));
        self.covered = covered;
        let _ = writeln!(self.out, "if (LIKELY(!bad)) {{ {element} = PICK({}, {x}, {y}); goto b{next}; }} }}", self.value(cond));
        let _ = writeln!(self.out, "HIDE({});", self.value(cond));
    }

    /// The loop that covers the last instruction of a block, if that sets an element.
    fn stored_loop(&self, block: usize) -> Option<usize> {
        let last = self.ir.blocks[block].insts.len().checked_sub(1)?;
        let Inst::Runtime { function: RuntimeFn::VecSet(Element::Word), .. } = self.ir.blocks[block].insts[last] else { return None };
        self.counted.accesses.get(&(block, last)).copied()
    }

    /// Where a block leads if it does nothing itself.
    fn behind(&self, mut block: usize) -> usize {
        for _ in 0..4 {
            match self.ir.blocks[block].terminator {
                Terminator::Jump(to) if self.ir.blocks[block].insts.is_empty() => block = to as usize,
                _ => break,
            }
        }
        block
    }

    fn outcome(&self, mut block: usize, common: &mut Common, depth: usize) -> Option<Outcome> {
        const MAX_DEPTH: usize = 3;
        const MAX_OPERATIONS: usize = 8;
        block = self.behind(block);
        let Block { insts, terminator, .. } = &self.ir.blocks[block];
        let mut meet = |next: usize| *common.next.get_or_insert(next) == next;
        let (insts, store) = match *terminator {
            Terminator::Jump(next) if self.stored_loop(block) == Some(common.id) => {
                let (Inst::Runtime { args, .. }, insts) = insts.split_last()? else { return None };
                let (slot, plus) = self.position(insts, args[1], common.id)?;
                let place = (args[0], self.data(args[0]), slot, plus);
                let known = common.place.get_or_insert_with(|| place.clone());
                let same = (&known.1, known.2, known.3) == (&place.1, slot, plus);
                if !same || !meet(self.behind(next as usize)) || self.ir.regs[args[2] as usize] != RegType::I64 {
                    return None;
                }
                common.stores += 1;
                (insts, Some(args[2]))
            }
            Terminator::Branch { .. } if depth < MAX_DEPTH && self.harmless(block, insts, common.id).is_some() => (&insts[..], None),
            _ => return meet(block).then_some(Outcome::Leaf(block, None)),
        };
        common.operations += self.harmless(block, insts, common.id)?;
        if common.operations > MAX_OPERATIONS {
            return None;
        }
        match *terminator {
            Terminator::Branch { cond, then, otherwise } => {
                let a = self.outcome(then as usize, common, depth + 1)?;
                let b = self.outcome(otherwise as usize, common, depth + 1)?;
                Some(Outcome::Fork(block, cond, a.into(), b.into()))
            }
            _ => Some(Outcome::Leaf(block, store)),
        }
    }

    /// An index as a variable plus a constant.
    fn position(&self, insts: &[Inst], index: Reg, id: usize) -> Option<(usize, i64)> {
        insts.iter().find_map(|inst| match *inst {
            Inst::Load { dst, addr, .. } if dst == index => Some((self.promoted(addr)?, 0)),
            Inst::Binary { dst, op, lhs, rhs, .. } if dst == index && self.counted.sums[dst as usize] == Some(id) => {
                let by = self.constants[rhs as usize]?;
                let (slot, plus) = self.position(insts, lhs, id)?;
                match op {
                    BinaryOp::AddI => Some((slot, plus.checked_add(by)?)),
                    BinaryOp::SubI => Some((slot, plus.checked_sub(by)?)),
                    _ => None,
                }
            }
            _ => None,
        })
    }

    /// How many operations the first instructions of a block are, if they are cheap and can run without need.
    fn harmless(&self, block: usize, insts: &[Inst], id: usize) -> Option<usize> {
        use BinaryOp::*;
        let mut operations = 0;
        for (at, inst) in insts.iter().enumerate() {
            match *inst {
                Inst::ConstInt { .. } | Inst::ConstStr { .. } | Inst::SlotAddr { .. } => {}
                Inst::Load { dst, addr, .. } if self.promoted(addr).is_some() || self.lists[dst as usize].is_some() => {}
                Inst::Binary { op: AddI | SubI | MulI | BitAndI | BitOrI | BitXorI | EqI | NeI | LtI | LeI | GtI | GeI, .. } => {
                    operations += 1;
                }
                Inst::Runtime { function: RuntimeFn::VecGet(Element::Word), ref args, dst: Some(_) }
                    if self.counted.accesses.get(&(block, at)) == Some(&id) && self.ir.regs[args[1] as usize] == RegType::I64 =>
                {
                    operations += 1;
                }
                _ => return None,
            }
        }
        Some(operations)
    }

    /// Compute one outcome, and return the value to store.
    fn write_outcome(&mut self, outcome: &Outcome, element: &str) -> String {
        let (block, store) = match *outcome {
            Outcome::Leaf(_, None) => return element.into(),
            Outcome::Leaf(block, store) => (block, store),
            Outcome::Fork(block, ..) => (block, None),
        };
        let ir = self.ir;
        let insts = &ir.blocks[block].insts;
        for inst in &insts[..insts.len() - usize::from(store.is_some())] {
            match *inst {
                Inst::Binary { dst, op: op @ (BinaryOp::AddI | BinaryOp::SubI | BinaryOp::MulI), lhs, rhs, .. }
                    if self.counted.sums[dst as usize] != self.covered =>
                {
                    let name = match op {
                        BinaryOp::SubI => "sub",
                        BinaryOp::MulI => "mul",
                        _ => "add",
                    };
                    let _ = writeln!(self.out, "bad |= __builtin_{name}_overflow({}, {}, &r{dst});", self.value(lhs), self.value(rhs));
                }
                _ => self.inst(inst),
            }
        }
        match outcome {
            Outcome::Fork(_, cond, a, b) => {
                let (x, y) = (self.write_outcome(a, element), self.write_outcome(b, element));
                // Hidden, or the compiler branches again.
                let _ = writeln!(self.out, "word pick{block} = PICK({}, {x}, {y}); HIDE(pick{block});", self.value(*cond));
                format!("pick{block}")
            }
            Outcome::Leaf(..) => store.map_or_else(String::new, |r| self.value(r)),
        }
    }

    /// The instructions of a block that make its condition, if they are few, can
    /// run twice, and need nothing else from the block.
    fn condition(&self, block: usize, cond: Reg) -> Vec<&'a Inst> {
        let mut wanted = vec![cond];
        let mut found = Vec::new();
        let mut stored = false;
        for inst in self.ir.blocks[block].insts.iter().rev() {
            match *inst {
                Inst::Binary { dst, op, lhs, rhs, .. } if wanted.contains(&dst) => {
                    let divides = matches!(op, BinaryOp::RemI) && self.constants[rhs as usize].is_some_and(|by| by > 0);
                    if !divides
                        && !matches!(op, BinaryOp::EqI | BinaryOp::NeI | BinaryOp::LtI | BinaryOp::LeI | BinaryOp::GtI | BinaryOp::GeI)
                    {
                        return Vec::new();
                    }
                    wanted.extend([lhs, rhs]);
                    found.push(inst);
                }
                Inst::Load { dst, addr, .. } if wanted.contains(&dst) => {
                    // The variable may not hold the same value any more.
                    if stored || self.promoted(addr).is_none() {
                        return Vec::new();
                    }
                    found.push(inst);
                }
                Inst::Store { .. } => stored = true,
                _ => {}
            }
        }
        found.reverse();
        found
    }

    /// What a block does, if it only sets a variable to the result of a little
    /// arithmetic that has no side effects.
    fn arm(&self, block: usize) -> Option<Arm> {
        const MAX_OPERATIONS: usize = 3;
        let Terminator::Jump(next) = self.ir.blocks[block].terminator else { return None };
        let (last, insts) = self.ir.blocks[block].insts.split_last()?;
        let Inst::Store { addr, value, .. } = *last else { return None };
        let slot = self.promoted(addr).filter(|&slot| self.plan.types[slot] == Some(RegType::I64))?;
        // Registers with the value `scale * variable + offset`.
        let mut lines: Vec<(Reg, i128, i128)> = Vec::new();
        let mut range: Option<(usize, i64, i64)> = None;
        let mut operations = 0;
        for inst in insts {
            match *inst {
                Inst::ConstInt { .. } | Inst::SlotAddr { .. } => {}
                Inst::Load { dst, addr, .. } => {
                    let from = self.promoted(addr).filter(|&from| self.plan.types[from] == Some(RegType::I64))?;
                    if range.get_or_insert((from, i64::MIN, i64::MAX)).0 != from {
                        return None;
                    }
                    lines.push((dst, 1, 0));
                }
                Inst::Binary { dst, op, lhs, rhs, .. } => {
                    operations += 1;
                    let line = |r: Reg| match self.constants[r as usize] {
                        Some(v) => Some((0, i128::from(v))),
                        None => lines.iter().find(|l| l.0 == r).map(|l| (l.1, l.2)),
                    };
                    let (scale, offset) = match op {
                        // Cheap, and without a check.
                        BinaryOp::DivI if self.constants[rhs as usize].is_some_and(|by| by > 0 && by.count_ones() == 1) => continue,
                        BinaryOp::BitAndI | BinaryOp::BitOrI | BinaryOp::BitXorI => continue,
                        BinaryOp::AddI => (line(lhs)?.0 + line(rhs)?.0, line(lhs)?.1 + line(rhs)?.1),
                        BinaryOp::SubI => (line(lhs)?.0 - line(rhs)?.0, line(lhs)?.1 - line(rhs)?.1),
                        BinaryOp::MulI => match (line(lhs)?, line(rhs)?) {
                            ((0, by), (scale, offset)) | ((scale, offset), (0, by)) => (scale.checked_mul(by)?, offset.checked_mul(by)?),
                            _ => return None,
                        },
                        _ => return None,
                    };
                    // Which values of the variable keep this in range?
                    let small = i128::from(i32::MAX);
                    if !(1..=small).contains(&scale) || !(-small..=small).contains(&offset) {
                        return None;
                    }
                    let (_, low, high) = range.as_mut()?;
                    let (min, max) = (i128::from(i64::MIN) - offset, i128::from(i64::MAX) - offset);
                    // Rounded towards zero, which is towards the inside.
                    *low = (*low).max(i64::try_from(min / scale).unwrap_or(i64::MIN));
                    *high = (*high).min(i64::try_from(max / scale).unwrap_or(i64::MAX));
                    lines.push((dst, scale, offset));
                }
                _ => return None,
            }
        }
        let range = range.filter(|r| (r.1, r.2) != (i64::MIN, i64::MAX));
        (1..=MAX_OPERATIONS).contains(&operations).then_some(Arm { slot, value, next, range })
    }

    /// Decide in front of a loop whether it can run without some checks.
    fn loop_test(&self, id: usize) -> String {
        let this = &self.counted.loops[id];
        let fixed = |v: Fixed| match v {
            Fixed::Reg(r) => self.value(r),
            Fixed::Slot(s) => format!("s{s}"),
        };
        let (k, step, end) = (format!("s{}", this.index), fixed(this.step), fixed(this.end));
        let less = if this.inclusive { "<=" } else { "<" };
        let mut test = format!("fast{id} = {step} >= 1 && {k} {less} {end} && {end} <= INT64_MAX - {step};\n");
        if !this.accesses.is_empty() {
            // Every value for the first `k` and for the last one possible.
            let _ = write!(test, "if (fast{id}) {{ word first = {k}, last = {end} - {}; ", u8::from(!this.inclusive));
            let value = |v: Linear, side: &str| match v {
                Linear::Index => side.to_string(),
                Linear::Fixed(v) => fixed(v),
                Linear::Node(n) => format!("{side}{n}"),
            };
            for (n, node) in this.nodes.iter().enumerate() {
                let op = match node.op {
                    BinaryOp::SubI => "sub",
                    BinaryOp::MulI => "mul",
                    _ => "add",
                };
                let _ = write!(test, "word first{n}, last{n}; ");
                for side in ["first", "last"] {
                    let (a, b) = (value(node.lhs, side), value(node.rhs, side));
                    let _ = write!(test, "fast{id} &= !__builtin_{op}_overflow({a}, {b}, &{side}{n}); ");
                }
            }
            let mut tested = std::collections::HashSet::new();
            for &(list, index) in &this.accesses {
                let length = match (self.lists[list as usize], self.variables[list as usize]) {
                    (Some(p), _) => format!("len{p}"),
                    (None, Some(slot)) if self.local.slots[slot].is_some() => format!("s{slot}.len"),
                    (None, Some(slot)) => format!("(s{slot} ? s{slot}->len : 0)"),
                    (None, None) => "0".into(),
                };
                for side in ["first", "last"] {
                    let line = format!("fast{id} &= (uword){} < {length}; ", value(index, side));
                    if !tested.contains(&line) {
                        test.push_str(&line);
                        tested.insert(line);
                    }
                }
            }
            test.push_str("}\n");
        }
        for &(slot, most) in &this.counters {
            let rounds = format!("(uword){end} - (uword){k} + {}", u8::from(this.inclusive));
            let _ = writeln!(test, "fast{id} = fast{id} && {rounds} <= ((uword)INT64_MAX - (uword)s{slot}) / {most};");
        }
        test
    }

    fn line(&mut self, text: &str) {
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn copy(&mut self, dst: &str, src: &str, words: u32) {
        // The ranges may overlap.
        let _ = writeln!(self.out, "__builtin_memmove({dst}, {src}, {});", u64::from(words) * 8);
    }

    fn inst(&mut self, inst: &Inst) {
        match *inst {
            // Written where they are used.
            Inst::ConstInt { .. } | Inst::SlotAddr { .. } => {}
            Inst::ConstFloat { dst, value } => {
                let _ = writeln!(self.out, "r{dst} = as_float({}ULL);", value.to_bits());
            }
            Inst::ConstStr { dst, index } => {
                let _ = writeln!(self.out, "r{dst} = VAL(&str{index});");
            }
            Inst::Offset { dst, base, words } => {
                if self.places[dst as usize].is_none() {
                    let base = self.pointer(base);
                    let _ = writeln!(self.out, "r{dst} = {base} + {words};");
                }
            }
            Inst::ElemAddr { dst, base, index, len, elem_words, site } => {
                let (base, index) = (self.pointer(base), self.value(index));
                let code = Check::Bounds as i32;
                let _ = writeln!(self.out, "CHECK((uword){index} >= {len}ULL, {code}, &str{site});");
                let _ = writeln!(self.out, "r{dst} = {base} + {index} * {elem_words};");
            }
            // Read when the function starts.
            Inst::Load { dst, .. } if self.lists[dst as usize].is_some() => {}
            Inst::Load { dst, .. } if self.local.regs[dst as usize].is_some() => {}
            Inst::Load { dst, addr, offset } => {
                let text = match self.promoted(addr) {
                    Some(slot) => format!("s{slot}"),
                    None => self.typed(dst, self.memory(addr, offset, dst)),
                };
                let _ = writeln!(self.out, "r{dst} = {text};");
            }
            Inst::Store { addr, offset, value } => {
                let line = match self.promoted(addr) {
                    Some(slot) if self.local.slots[slot].is_some() => {
                        let element = self.local.slots[slot].filter(|_| self.local.new[value as usize]);
                        format!("s{slot} = (qore_heap){{.width = {}}};", element.map_or(0, width))
                    }
                    Some(slot) => format!("s{slot} = {};", self.value(value)),
                    None => format!("{} = {};", self.memory(addr, offset, value), self.bits(value)),
                };
                self.line(&line);
            }
            Inst::Copy { dst, src, words } => self.copy(&self.pointer(dst), &self.pointer(src), words),
            // May be the owner of a list later on.
            Inst::Fill { dst, value, count } if self.constants[value as usize] == Some(0) => {
                let _ = writeln!(self.out, "__builtin_memset({}, 0, {});", self.pointer(dst), u64::from(count) * 8);
            }
            Inst::Fill { dst, value, count } => {
                let line = format!("fill({}, {}, {count});", self.pointer(dst), self.bits(value));
                self.line(&line);
            }
            Inst::Binary { dst, op, lhs, rhs, site } => self.binary(dst, op, lhs, rhs, site),
            Inst::Unary { dst, op, src, site } => {
                let v = self.value(src);
                let line = match op {
                    UnaryOp::NegI => format!("CHECK(__builtin_sub_overflow(0LL, {v}, &r{dst}), {}, &str{site});", Check::Overflow as i32),
                    UnaryOp::NegF => format!("r{dst} = -{v};"),
                    UnaryOp::Not => format!("r{dst} = {v} ^ 1;"),
                    UnaryOp::BitNot => format!("r{dst} = ~{v};"),
                    UnaryOp::SqrtF => format!("r{dst} = __builtin_sqrt({v});"),
                    UnaryOp::IntToFloat => format!("r{dst} = (double){v};"),
                    UnaryOp::FloatToInt => format!("r{dst} = to_int({v}, &str{site});"),
                };
                self.line(&line);
            }
            Inst::Call { dst, function, ref args } => {
                let args: Vec<String> = args.iter().map(|&a| self.value(a)).collect();
                let result = dst.map_or(String::new(), |r| format!("r{r} = "));
                let callee = if function == self.own.0 { self.own.1.clone() } else { format!("f{function}") };
                let _ = writeln!(self.out, "{result}{callee}({});", args.join(", "));
            }
            Inst::Runtime { dst, function, ref args } => self.runtime(dst, function, args),
        }
    }

    fn binary(&mut self, dst: Reg, op: BinaryOp, lhs: Reg, rhs: Reg, site: usize) {
        use BinaryOp::*;
        let (a, b) = (self.value(lhs), self.value(rhs));
        let simple = |op: &str| format!("r{dst} = {a} {op} {b};");
        let overflow = |name: &str| format!("CHECK(__builtin_{name}_overflow({a}, {b}, &r{dst}), {}, &str{site});", Check::Overflow as i32);
        let shift = |text: String| format!("CHECK((uword){b} >= 64, {}, &str{site}); r{dst} = {text};", Check::ShiftRange as i32);
        let line = match op {
            AddI => overflow("add"),
            SubI => overflow("sub"),
            // Doubling overflows exactly when adding the value to itself does.
            MulI if self.constants[rhs as usize] == Some(2) => {
                format!("CHECK(__builtin_add_overflow({a}, {a}, &r{dst}), {}, &str{site});", Check::Overflow as i32)
            }
            MulI => overflow("mul"),
            DivI if self.exact[dst as usize].is_some() => format!("r{dst} = {a} >> {};", self.exact[dst as usize].unwrap_or(0)),
            DivI => format!("r{dst} = divide({a}, {b}, &str{site});"),
            RemI => match self.constants[rhs as usize].and_then(mersenne_mask) {
                Some(mask) => format!("r{dst} = mersenne({a}, {mask}ULL, {});", (mask as u64 + 1).trailing_zeros()),
                None => format!("r{dst} = remainder_of({a}, {b}, &str{site});"),
            },
            ShlI => shift(format!("(word)((uword){a} << {b})")),
            ShrI => shift(format!("{a} >> {b}")),
            BitAndI => simple("&"),
            BitOrI => simple("|"),
            BitXorI => simple("^"),
            AddF => simple("+"),
            SubF => simple("-"),
            MulF => simple("*"),
            DivF => simple("/"),
            EqI | EqF => simple("=="),
            NeI | NeF => simple("!="),
            LtI | LtF => simple("<"),
            LeI | LeF => simple("<="),
            GtI | GtF => simple(">"),
            GeI | GeF => simple(">="),
        };
        if self.steps[dst as usize] {
            let sign = if op == SubI { "-" } else { "+" };
            let _ = writeln!(self.out, "r{dst} = (word)((uword){a} {sign} (uword){b}); HIDE(r{dst});");
            return;
        }
        if let Some(id) = self.counted.sums[dst as usize] {
            // Signed overflow is undefined in C, but the test has ruled it out.
            let sign = match op {
                SubI => "-",
                MulI => "*",
                _ => "+",
            };
            let _ = writeln!(self.out, "if (fast{id}) r{dst} = {a} {sign} {b}; else {{ {line} }}");
            return;
        }
        self.line(&line);
    }

    /// The same for an element that is a word of memory, like register `r`.
    fn word_element(&self, heap: Reg, index: &str, r: Reg) -> String {
        match self.ir.regs[r as usize] {
            RegType::Heap => format!("*(qore_heap **)element({}, {index}, 1)", self.data(heap)),
            _ => self.element(heap, index, Element::Word),
        }
    }

    /// Where element `index` of `heap` lives, as an lvalue or an address.
    fn element(&self, heap: Reg, index: &str, element: Element) -> String {
        let data = self.data(heap);
        match element {
            Element::Byte => format!("((_Bool *){data})[{index}]"),
            Element::Word => format!("*element({data}, {index}, 1)"),
            Element::Words(_) => format!("element({data}, {index}, {})", width(element) / 8),
        }
    }

    fn load_element(&self, dst: Reg, heap: Reg, index: &str, element: Element) -> String {
        let at = self.element(heap, index, element);
        match element {
            Element::Word => self.typed(dst, self.word_element(heap, index, dst)),
            _ => at,
        }
    }

    fn store_element(&mut self, heap: Reg, index: &str, element: Element, value: Reg) {
        let at = self.element(heap, index, element);
        match element {
            Element::Byte => {
                let _ = writeln!(self.out, "{at} = {};", self.value(value));
            }
            Element::Word => {
                let at = self.word_element(heap, index, value);
                let _ = writeln!(self.out, "{at} = {};", self.bits(value));
            }
            Element::Words(words) => self.copy(&at, &self.pointer(value), words),
        }
    }

    fn check_index(&mut self, list: Reg, index: &str, at: &str) {
        let unless = self.covered.map_or(String::new(), |id| format!("if (!fast{id}) "));
        let length = self.length(list);
        let _ = writeln!(self.out, "{unless}check_index({length}, {index}, {at});");
    }

    fn runtime(&mut self, dst: Option<Reg>, function: RuntimeFn, args: &[Reg]) {
        let values: Vec<String> = args.iter().map(|&a| self.value(a)).collect();
        let heap = |n: usize| values[n].clone();
        let text = |n: usize| format!("STR({})", values[n]);
        let result = dst.map_or(String::new(), |r| format!("r{r} = "));
        let is_local = args.first().is_some_and(|&r| self.local.regs[r as usize].is_some());
        let line = match function {
            RuntimeFn::HeapDrop if is_local => format!("drop_local({});", heap(0)),
            RuntimeFn::HeapReserve if is_local => format!("reserve_local({}, {}, {});", heap(0), values[1], text(2)),
            RuntimeFn::HeapLen => format!("{result}list_len({});", self.length(args[0])),
            RuntimeFn::HeapCapacity => format!("{result}(word){}->cap;", heap(0)),
            RuntimeFn::HeapClear => format!("{}->len = 0;", heap(0)),
            RuntimeFn::VecAddr(e) | RuntimeFn::VecGet(e) => {
                self.check_index(args[0], &values[1], &text(2));
                let Some(dst) = dst else { return };
                let mut at = self.load_element(dst, args[0], &values[1], e);
                if function == RuntimeFn::VecAddr(Element::Word) {
                    at = format!("element({}, {}, 1)", self.data(args[0]), values[1]);
                }
                format!("{result}{at};")
            }
            RuntimeFn::VecSet(e) => {
                self.check_index(args[0], &values[1], &text(3));
                self.store_element(args[0], &values[1], e, args[2]);
                return;
            }
            RuntimeFn::VecPush(e) => {
                let _ = writeln!(self.out, "{{ word at = push_index{}({}, {});", if is_local { "_local" } else { "" }, heap(0), text(2));
                self.store_element(args[0], "at", e, args[1]);
                format!("{}->len = (size_t)at + 1; }}", heap(0))
            }
            RuntimeFn::VecPop(e) => {
                let _ = writeln!(self.out, "{{ word at = pop_index({}, {});", heap(0), text(1));
                match dst {
                    Some(dst) => format!("{result}{}; }}", self.load_element(dst, args[0], "at", e)),
                    None => "}".into(),
                }
            }
            RuntimeFn::VecNew(_) if dst.is_some_and(|r| self.local.new[r as usize]) => format!("count_header({});", text(0)),
            RuntimeFn::VecNew(e) => format!("{result}qore_vec_new({}, {});", width(e), text(0)),
            RuntimeFn::HeapDrop => format!("qore_heap_drop({});", heap(0)),
            RuntimeFn::HeapClone => format!("{result}qore_heap_clone({}, {});", heap(0), text(1)),
            RuntimeFn::HeapBytes => format!("{result}qore_heap_bytes();"),
            RuntimeFn::HeapReserve => format!("qore_heap_reserve({}, {}, {});", heap(0), values[1], text(2)),
            RuntimeFn::PrintInt => format!("qore_print_int({}, {});", values[0], values[1]),
            RuntimeFn::PrintFloat => format!("qore_print_float({}, {});", values[0], values[1]),
            RuntimeFn::PrintBool => format!("qore_print_bool({}, {});", values[0], values[1]),
            RuntimeFn::PrintStr => format!("qore_print_str({}, {});", text(0), values[1]),
            RuntimeFn::PrintText => format!("qore_print_text({}, {});", heap(0), values[1]),
            RuntimeFn::PrintFixed => format!("qore_print_fixed({}, {});", values[0], values[1]),
            RuntimeFn::StrEq => format!("{result}qore_str_eq({}, {});", text(0), text(1)),
            RuntimeFn::Panic => format!("qore_panic({}, {});", text(0), text(1)),
            RuntimeFn::PanicText => format!("qore_panic_text({}, {});", heap(0), text(1)),
            RuntimeFn::Note(kind) => match kind {
                Scalar::Int => format!("qore_note_int({}, {});", values[0], values[1]),
                Scalar::Float => format!("qore_note_float({}, {});", values[0], values[1]),
                Scalar::Bool => format!("qore_note_bool({}, {});", values[0], values[1]),
                Scalar::Str => format!("qore_note_str({}, {});", text(0), values[1]),
                Scalar::Text => format!("qore_note_text({}, {});", heap(0), values[1]),
            },
            RuntimeFn::TextNew => format!("{result}qore_text_new({}, {});", text(0), text(1)),
            RuntimeFn::TextAppend => format!("append_str({}, {}, {});", heap(0), text(1), text(2)),
            RuntimeFn::TextAppendText => format!("qore_text_append_text({}, {}, {});", heap(0), heap(1), text(2)),
            RuntimeFn::TextAppendInt => format!("qore_text_append_int({}, {}, {});", heap(0), values[1], text(2)),
            RuntimeFn::TextAppendFloat => format!("qore_text_append_float({}, {}, {});", heap(0), values[1], text(2)),
            RuntimeFn::TextAppendBool => format!("qore_text_append_bool({}, {}, {});", heap(0), values[1], text(2)),
            RuntimeFn::TextAppendFixed => {
                format!("qore_text_append_fixed({}, {}, {}, {});", heap(0), values[1], values[2], text(3))
            }
            RuntimeFn::TextEq => format!("{result}qore_text_eq({}, {});", heap(0), text(1)),
            RuntimeFn::TextEqText => format!("{result}qore_text_eq_text({}, {});", heap(0), heap(1)),
            RuntimeFn::TaskNew => format!("{result}(word)qore_task_new({}, {});", values[0], values[1]),
            RuntimeFn::TaskStart(entry) => {
                format!("{result}qore_task_start((void (*)(int64_t *))f{entry}, (int64_t *){}, {});", values[0], text(1))
            }
            RuntimeFn::TaskWait => format!("{result}(word)qore_task_wait({}, {});", values[0], text(1)),
            RuntimeFn::TaskFree => format!("qore_task_free({});", values[0]),
            RuntimeFn::TaskDone => format!("{result}qore_task_done({});", values[0]),
            RuntimeFn::TestIndex => format!("{result}qore_test_index();"),
            RuntimeFn::Lib(f) => {
                let f = f.get();
                let mut parts = Vec::new();
                for kind in &f.params {
                    let n = parts.len();
                    match kind {
                        Kind::Int | Kind::Float | Kind::Bool => parts.push(values[n].clone()),
                        Kind::Out | Kind::Words | Kind::List => parts.push(heap(n)),
                        Kind::Str => {
                            parts.push(format!("(const void *)({})", values[n]));
                            parts.push(values[n + 1].clone());
                        }
                    }
                }
                parts.push(text(parts.len()));
                format!("{result}{}({});", f.symbol, parts.join(", "))
            }
        };
        self.line(&line);
    }
}

fn int_literal(v: i64) -> String {
    if v == i64::MIN {
        // The literal without its sign does not fit.
        "(-9223372036854775807LL - 1)".into()
    } else if v < 0 {
        format!("({v}LL)")
    } else {
        format!("{v}LL")
    }
}
