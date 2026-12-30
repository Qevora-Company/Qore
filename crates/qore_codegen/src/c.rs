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

use crate::cranelift::{constant_ints, mersenne_mask, width, Check, MAX_FRAME_BYTES};
use crate::{slots, steady, RUNTIME_C};
use qore_ir::{BinaryOp, Element, Function, Inst, Module, Reg, RegType, RuntimeFn, Scalar, Terminator, UnaryOp};
use std::fmt::Write;

/// Flags the generated code needs. Contracting `a * b + c` into one operation
/// would make results depend on the processor.
pub const C_FLAGS: &[&str] = &["-std=gnu11", "-O3", "-w", "-fno-math-errno", "-fno-trapping-math", "-ffp-contract=off"];

const PRELUDE: &str = r#"
typedef long long word;
typedef unsigned long long uword;
_Static_assert(sizeof(word) == 8 && sizeof(double) == 8, "words are 8 bytes");

#define UNLIKELY(x) __builtin_expect(!!(x), 0)
#define CHECK(bad, code, site) \
    do { if (UNLIKELY(bad)) { qore_trap((code), (site)); __builtin_unreachable(); } } while (0)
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
    if ((uword)index >= QORE_OBJECT_LIMIT) __builtin_unreachable();
}

static inline word list_len(size_t len) {
    if (len > QORE_OBJECT_LIMIT) __builtin_unreachable();
    return (word)len;
}

/* Index for the new last element. */
static inline word push_index(qore_heap *h, const qore_str *at) {
    if (UNLIKELY(h->len == h->cap)) qore_vec_grow(h, at);
    return (word)h->len;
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
    let mut out = String::with_capacity(RUNTIME_C.len() + 64 * 1024);
    out.push_str(RUNTIME_C);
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
    own: (usize, String),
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
        FunctionWriter {
            ir,
            out,
            plan: slots::analyze(ir),
            constants: constant_ints(ir),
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
            } else if self.places[r].is_none() && self.constants[r].is_none() && self.lists[r].is_none() {
                let _ = writeln!(self.out, "{} r{r};", c_type(ty));
            }
        }
        for (slot, &words) in self.ir.slots.iter().enumerate() {
            let _ = match self.plan.types[slot] {
                Some(ty) => writeln!(self.out, "{} s{slot};", c_type(ty)),
                None => writeln!(self.out, "word s{slot}[{}];", words.max(1)),
            };
        }
        let ir = self.ir;
        for p in (0..ir.params.len() as Reg).filter(|&p| self.lists.contains(&Some(p))) {
            let _ = writeln!(self.out, "qore_heap *const list{p} = *(qore_heap **)PTR(r{p});");
            let _ = writeln!(self.out, "const size_t len{p} = list{p}->len;");
            let _ = writeln!(self.out, "unsigned char *const data{p} = list{p}->data;");
        }
        self.out.push_str("goto b0;\n");
        for (n, block) in ir.blocks.iter().enumerate() {
            let _ = writeln!(self.out, "b{n}:;");
            for inst in &block.insts {
                self.inst(inst);
            }
            let line = match block.terminator {
                Terminator::Jump(t) => format!("goto b{t};"),
                Terminator::Branch { cond, then, otherwise } => {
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
            Inst::Load { dst, addr, offset } => {
                let text = match self.promoted(addr) {
                    Some(slot) => format!("s{slot}"),
                    None => self.typed(dst, self.memory(addr, offset, dst)),
                };
                let _ = writeln!(self.out, "r{dst} = {text};");
            }
            Inst::Store { addr, offset, value } => {
                let line = match self.promoted(addr) {
                    Some(slot) => format!("s{slot} = {};", self.value(value)),
                    None => format!("{} = {};", self.memory(addr, offset, value), self.bits(value)),
                };
                self.line(&line);
            }
            Inst::Copy { dst, src, words } => self.copy(&self.pointer(dst), &self.pointer(src), words),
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
        self.line(&line);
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
            Element::Word => self.typed(dst, at),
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
                let _ = writeln!(self.out, "{at} = {};", self.bits(value));
            }
            Element::Words(words) => self.copy(&at, &self.pointer(value), words),
        }
    }

    fn runtime(&mut self, dst: Option<Reg>, function: RuntimeFn, args: &[Reg]) {
        let values: Vec<String> = args.iter().map(|&a| self.value(a)).collect();
        let heap = |n: usize| values[n].clone();
        let text = |n: usize| format!("STR({})", values[n]);
        let result = dst.map_or(String::new(), |r| format!("r{r} = "));
        let line = match function {
            RuntimeFn::HeapLen => format!("{result}list_len({});", self.length(args[0])),
            RuntimeFn::HeapCapacity => format!("{result}(word){}->cap;", heap(0)),
            RuntimeFn::HeapClear => format!("{}->len = 0;", heap(0)),
            RuntimeFn::VecAddr(e) | RuntimeFn::VecGet(e) => {
                let _ = writeln!(self.out, "check_index({}, {}, {});", self.length(args[0]), values[1], text(2));
                let Some(dst) = dst else { return };
                let mut at = self.load_element(dst, args[0], &values[1], e);
                if function == RuntimeFn::VecAddr(Element::Word) {
                    at = format!("element({}, {}, 1)", self.data(args[0]), values[1]);
                }
                format!("{result}{at};")
            }
            RuntimeFn::VecSet(e) => {
                let _ = writeln!(self.out, "check_index({}, {}, {});", self.length(args[0]), values[1], text(3));
                self.store_element(args[0], &values[1], e, args[2]);
                return;
            }
            RuntimeFn::VecPush(e) => {
                let _ = writeln!(self.out, "{{ word at = push_index({}, {});", heap(0), text(2));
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
            RuntimeFn::TestIndex => format!("{result}qore_test_index();"),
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
