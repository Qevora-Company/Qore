//! Runs a lowered Qore program without a native backend.
//!
//! Every check, message and result matches the C runtime in
//! `crates/qore_codegen/runtime/qore_rt.c`. The one difference is the memory
//! limit, which is smaller so that a program cannot exhaust a browser tab.

use crate::library::{Answer, Arg, Library, Request, Stop, Value};
use qore_ir::{BinaryOp, Element, Inst, Kind, Lib, Module, RuntimeFn, Scalar, Terminator, UnaryOp};
use std::fmt::Write;

const STACK_WORDS: usize = 4 << 20;
const MAX_CALLS: usize = 100_000;
/// The object of string literals, whose only readable word is their length.
const LITERALS: u64 = u32::MAX as u64;
const HEADER_BYTES: usize = 32;
const HEAP_LIMIT: usize = 256 << 20;
const OBJECT_LIMIT: usize = 256 << 20;

/// Where a program's output goes.
pub trait Output {
    fn out(&mut self, bytes: &[u8]);
}

impl<O: Output> Output for &mut O {
    fn out(&mut self, bytes: &[u8]) {
        (**self).out(bytes);
    }
}

impl Output for Vec<u8> {
    fn out(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

/// Why a program stopped early, as the native program would print it.
#[derive(Debug)]
pub struct Panic(pub String);

/// A `text` or `vec`. `words` holds anything but bytes and never shrinks, since
/// a popped struct is read after the pop.
struct Heap {
    len: usize,
    cap: usize,
    width: usize,
    bytes: Vec<u8>,
    words: Vec<u64>,
}

struct Frame {
    function: usize,
    block: usize,
    at: usize,
    regs: usize,
    slots: usize,
}

enum Note {
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(Vec<u8>),
}

/// A program that is running, or waiting for a request.
pub struct Machine<'a, O> {
    ir: &'a Module,
    pub out: O,
    /// Where each slot starts in its function's part of the stack.
    starts: Vec<Vec<usize>>,
    regs: Vec<u64>,
    calls: Vec<Frame>,
    library: Library,
    /// Addresses are an object in the upper half (0 is the stack) and a word
    /// inside it in the lower half.
    stack: Vec<u64>,
    heaps: Vec<Option<Box<Heap>>>,
    free: Vec<usize>,
    heap_bytes: usize,
    notes: [Option<Note>; 2],
}

/// How a program got to where it is.
pub enum State {
    Finished,
    /// A server that waits for a request on this port.
    Waiting(i64),
}

pub fn format_float(v: f64) -> String {
    if !v.is_finite() {
        return if v.is_nan() {
            "nan"
        } else if v > 0.0 {
            "inf"
        } else {
            "-inf"
        }
        .into();
    }
    let mut decimals = 0;
    let mut text = format!("{v:.0e}");
    while decimals < 17 && text.parse() != Ok(v) {
        decimals += 1;
        text = format!("{v:.decimals$e}");
    }
    let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if (-5..16).contains(&exponent) {
        let decimals = (decimals as i32 - exponent).max(0) as usize;
        let mut text = format!("{v:.decimals$}");
        if decimals == 0 {
            text.push_str(".0");
        }
        text
    } else {
        format!("{digits}e{}{:02}", if exponent < 0 { '-' } else { '+' }, exponent.abs())
    }
}

fn format_fixed(v: f64, decimals: usize) -> String {
    if v.is_finite() {
        format!("{v:.decimals$}")
    } else {
        format_float(v)
    }
}

fn words(e: Element) -> usize {
    match e {
        Element::Words(n) => n.max(1) as usize,
        _ => 1,
    }
}

fn width(e: Element) -> usize {
    match e {
        Element::Byte => 1,
        _ => words(e) * 8,
    }
}

impl<'a, O: Output> Machine<'a, O> {
    /// Ready to run function `entry`, which takes no arguments.
    pub fn new(ir: &'a Module, entry: usize, out: O) -> Result<Self, Panic> {
        let places = |f: &qore_ir::Function| {
            let mut at = 0;
            let place = |&words: &u32| {
                at += words.max(1) as usize;
                at - words.max(1) as usize
            };
            f.slots.iter().map(place).collect()
        };
        let mut m = Machine {
            ir,
            out,
            starts: ir.functions.iter().map(places).collect(),
            regs: Vec::with_capacity(1 << 12),
            calls: Vec::new(),
            library: Library::default(),
            stack: Vec::with_capacity(1 << 16),
            heaps: vec![None],
            free: Vec::new(),
            heap_bytes: 0,
            notes: [None, None],
        };
        let mut regs = std::mem::take(&mut m.regs);
        let first = m.enter(&mut regs, entry)?;
        m.regs = regs;
        m.calls.push(first);
        Ok(m)
    }

    /// Hand a waiting server a request, and run it until it waits again.
    pub fn visit(&mut self, request: Request) -> Result<(State, Option<Answer>), Panic> {
        self.library.waiting = Some(request);
        let state = self.run()?;
        Ok((state, self.library.answer.take()))
    }

    fn library(&mut self, function: Lib, a: &[u64]) -> Result<u64, Stop> {
        let declared = function.get();
        let mut words = a.iter().copied();
        let mut next = || words.next().unwrap_or(0);
        let mut args = Vec::with_capacity(declared.params.len());
        let mut out = 0;
        for kind in &declared.params {
            match kind {
                Kind::Str => {
                    let (value, is_text) = (next(), next() != 0);
                    args.push(Arg::Str(if is_text {
                        self.heap(value).bytes.clone()
                    } else {
                        self.ir.strings[value as u32 as usize].clone().into_bytes()
                    }));
                }
                Kind::Float => args.push(Arg::Float(f64::from_bits(next()))),
                Kind::Out => out = next(),
                Kind::Int | Kind::Bool => args.push(Arg::Int(next() as i64)),
            }
        }
        let site = next() as u32 as usize;
        let memory = |Panic(message)| Stop::Panic(message);
        Ok(
            match self.library.call(declared.name, &args).map_err(|stop| match stop {
                Stop::Panic(message) => match self.fail::<()>(&message, site) {
                    Err(Panic(text)) => Stop::Panic(text),
                    Ok(()) => Stop::Wait,
                },
                wait => wait,
            })? {
                Value::Unit => 0,
                Value::Int(v) => v as u64,
                Value::Float(v) => v.to_bits(),
                Value::Text(v) => {
                    let to = if out == 0 { self.create(1, site).map_err(memory)? } else { out };
                    self.append(to, &v, site).map_err(memory)?;
                    to
                }
            },
        )
    }

    fn fail<T>(&self, message: &str, site: usize) -> Result<T, Panic> {
        let mut text = format!("qore panic: {message} at {}\n", self.ir.strings[site]);
        for (side, note) in ["  left:  ", "  right: "].iter().zip(&self.notes) {
            let _ = match note {
                None => Ok(()),
                Some(Note::Int(v)) => writeln!(text, "{side}{v}"),
                Some(Note::Float(v)) => writeln!(text, "{side}{}", format_float(*v)),
                Some(Note::Bool(v)) => writeln!(text, "{side}{v}"),
                Some(Note::Text(v)) => writeln!(text, "{side}\"{}\"", String::from_utf8_lossy(v)),
            };
        }
        Err(Panic(text))
    }

    fn heap(&self, handle: u64) -> &Heap {
        self.heaps[handle as usize].as_ref().expect("a live owner")
    }

    fn heap_mut(&mut self, handle: u64) -> &mut Heap {
        self.heaps[handle as usize].as_mut().expect("a live owner")
    }

    #[inline(always)]
    fn load(&self, addr: u64) -> u64 {
        let at = addr as u32 as usize;
        match addr >> 32 {
            0 => self.stack[at],
            LITERALS => self.ir.strings[at].len() as u64,
            object => self.heap(object).words[at],
        }
    }

    #[inline(always)]
    fn store(&mut self, addr: u64, value: u64) {
        let at = addr as u32 as usize;
        match addr >> 32 {
            0 => self.stack[at] = value,
            object => self.heap_mut(object).words[at] = value,
        }
    }

    fn copy(&mut self, dst: u64, src: u64, count: usize) {
        let (d, s) = (dst as u32 as usize, src as u32 as usize);
        if dst >> 32 == src >> 32 {
            let all = if dst >> 32 == 0 { &mut self.stack } else { &mut self.heap_mut(dst >> 32).words };
            all.copy_within(s..s + count, d);
        } else {
            for i in 0..count as u64 {
                let value = self.load(src + i);
                self.store(dst + i, value);
            }
        }
    }

    fn create(&mut self, width: usize, site: usize) -> Result<u64, Panic> {
        if self.heap_bytes > HEAP_LIMIT - HEADER_BYTES {
            return self.fail("heap allocation limit exceeded", site);
        }
        self.heap_bytes += HEADER_BYTES;
        let heap = Some(Box::new(Heap { len: 0, cap: 0, width, bytes: Vec::new(), words: Vec::new() }));
        Ok(match self.free.pop() {
            Some(at) => {
                self.heaps[at] = heap;
                at as u64
            }
            None => {
                self.heaps.push(heap);
                self.heaps.len() as u64 - 1
            }
        })
    }

    /// The same growth as the native runtime, because `capacity()` shows it.
    fn reserve(&mut self, handle: u64, need: usize, site: usize) -> Result<(), Panic> {
        let Heap { cap: old, width, .. } = *self.heap(handle);
        if need <= old {
            return Ok(());
        }
        let max = OBJECT_LIMIT / width;
        if need > max {
            return self.fail("heap object capacity limit exceeded", site);
        }
        let mut cap = if old == 0 { 8 } else { old };
        while cap < need {
            if cap > max / 2 {
                cap = max;
                break;
            }
            cap *= 2;
        }
        if (cap - old) * width > HEAP_LIMIT - self.heap_bytes {
            cap = need;
            if (cap - old) * width > HEAP_LIMIT - self.heap_bytes {
                return self.fail("heap allocation limit exceeded", site);
            }
        }
        self.heap_bytes += (cap - old) * width;
        self.heap_mut(handle).cap = cap;
        Ok(())
    }

    fn append(&mut self, handle: u64, bytes: &[u8], site: usize) -> Result<(), Panic> {
        let need = self.heap(handle).len + bytes.len();
        self.reserve(handle, need, site)?;
        let h = self.heap_mut(handle);
        h.bytes.extend_from_slice(bytes);
        h.len = need;
        Ok(())
    }

    fn print(&mut self, bytes: &[u8], newline: u64) {
        self.out.out(bytes);
        if newline != 0 {
            self.out.out(b"\n");
        }
    }

    /// Element `index` as a register: its value, or its address if larger.
    fn element(&self, handle: u64, index: usize, e: Element) -> u64 {
        match e {
            Element::Byte => u64::from(self.heap(handle).bytes[index]),
            Element::Word => self.heap(handle).words[index],
            Element::Words(_) => handle << 32 | (index * words(e)) as u64,
        }
    }

    fn set_element(&mut self, handle: u64, index: usize, e: Element, value: u64) {
        match e {
            Element::Byte => self.heap_mut(handle).bytes[index] = value as u8,
            Element::Word => self.heap_mut(handle).words[index] = value,
            Element::Words(n) => self.copy(handle << 32 | (index * words(e)) as u64, value, n as usize),
        }
    }

    fn index(&self, handle: u64, index: u64, site: usize) -> Result<usize, Panic> {
        if index >= self.heap(handle).len as u64 {
            return self.fail("vector index out of bounds", site);
        }
        Ok(index as usize)
    }

    fn runtime(&mut self, function: RuntimeFn, a: &[u64]) -> Result<u64, Panic> {
        let ir = self.ir;
        let str = |n: usize| ir.strings[a[n] as u32 as usize].as_bytes();
        let real = |n: usize| f64::from_bits(a[n]);
        let site = |n: usize| a[n] as u32 as usize;
        Ok(match function {
            RuntimeFn::PrintInt => {
                self.print((a[0] as i64).to_string().as_bytes(), a[1]);
                0
            }
            RuntimeFn::PrintFloat => {
                self.print(format_float(real(0)).as_bytes(), a[1]);
                0
            }
            RuntimeFn::PrintBool => {
                self.print(if a[0] != 0 { b"true" } else { b"false" }, a[1]);
                0
            }
            RuntimeFn::PrintStr => {
                self.print(str(0), a[1]);
                0
            }
            RuntimeFn::PrintText => {
                let h = self.heaps[a[0] as usize].take().expect("a live owner");
                self.print(&h.bytes, a[1]);
                self.heaps[a[0] as usize] = Some(h);
                0
            }
            RuntimeFn::PrintFixed => {
                self.print(format_fixed(real(0), a[1] as usize).as_bytes(), 0);
                0
            }
            RuntimeFn::StrEq => u64::from(str(0) == str(1)),
            RuntimeFn::Panic => return self.fail(&ir.strings[site(0)], site(1)),
            RuntimeFn::PanicText => return self.fail(&String::from_utf8_lossy(&self.heap(a[0]).bytes), site(1)),
            RuntimeFn::Note(kind) => {
                self.notes[site(1)] = Some(match kind {
                    Scalar::Int => Note::Int(a[0] as i64),
                    Scalar::Float => Note::Float(real(0)),
                    Scalar::Bool => Note::Bool(a[0] != 0),
                    Scalar::Str => Note::Text(str(0).to_vec()),
                    Scalar::Text => Note::Text(self.heap(a[0]).bytes.clone()),
                });
                0
            }
            RuntimeFn::VecNew(e) => self.create(width(e), site(0))?,
            RuntimeFn::HeapDrop => {
                if a[0] != 0 {
                    if let Some(h) = self.heaps[a[0] as usize].take() {
                        self.heap_bytes -= HEADER_BYTES + h.cap * h.width;
                        self.free.push(a[0] as usize);
                    }
                }
                0
            }
            RuntimeFn::HeapClone => {
                let copy = self.create(self.heap(a[0]).width, site(1))?;
                let h = self.heap(a[0]);
                let (len, bytes, data) = (h.len, h.bytes.clone(), h.words[..(h.len * h.width / 8).min(h.words.len())].to_vec());
                self.reserve(copy, len, site(1))?;
                let c = self.heap_mut(copy);
                (c.len, c.bytes, c.words) = (len, bytes, data);
                copy
            }
            RuntimeFn::HeapLen => self.heap(a[0]).len as u64,
            RuntimeFn::HeapCapacity => self.heap(a[0]).cap as u64,
            RuntimeFn::HeapBytes => self.heap_bytes as u64,
            RuntimeFn::HeapReserve => {
                if a[1] > (OBJECT_LIMIT / self.heap(a[0]).width) as u64 {
                    return self.fail("heap object capacity limit exceeded", site(2));
                }
                self.reserve(a[0], a[1] as usize, site(2))?;
                0
            }
            RuntimeFn::HeapClear => {
                let h = self.heap_mut(a[0]);
                h.len = 0;
                h.bytes.clear();
                0
            }
            RuntimeFn::VecPush(e) => {
                let at = self.heap(a[0]).len;
                self.reserve(a[0], at + 1, site(2))?;
                let h = self.heap_mut(a[0]);
                h.len = at + 1;
                if e == Element::Byte {
                    h.bytes.push(a[1] as u8);
                } else {
                    let need = (at + 1) * words(e);
                    if h.words.len() < need {
                        h.words.resize(need, 0);
                    }
                    self.set_element(a[0], at, e, a[1]);
                }
                0
            }
            RuntimeFn::VecAddr(Element::Word) => a[0] << 32 | self.index(a[0], a[1], site(2))? as u64,
            RuntimeFn::VecAddr(e) | RuntimeFn::VecGet(e) => {
                let at = self.index(a[0], a[1], site(2))?;
                self.element(a[0], at, e)
            }
            RuntimeFn::VecSet(e) => {
                let at = self.index(a[0], a[1], site(3))?;
                self.set_element(a[0], at, e, a[2]);
                0
            }
            RuntimeFn::VecPop(e) => {
                let len = self.heap(a[0]).len;
                if len == 0 {
                    return self.fail("pop from empty vector", site(1));
                }
                let value = self.element(a[0], len - 1, e);
                let h = self.heap_mut(a[0]);
                h.len = len - 1;
                h.bytes.truncate(len - 1);
                value
            }
            RuntimeFn::TextNew => {
                let h = self.create(1, site(1))?;
                self.append(h, str(0), site(1))?;
                h
            }
            RuntimeFn::TextAppend => {
                self.append(a[0], str(1), site(2))?;
                0
            }
            RuntimeFn::TextAppendText => {
                let other = self.heap(a[1]).bytes.clone();
                self.append(a[0], &other, site(2))?;
                0
            }
            RuntimeFn::TextAppendInt => {
                self.append(a[0], (a[1] as i64).to_string().as_bytes(), site(2))?;
                0
            }
            RuntimeFn::TextAppendFloat => {
                self.append(a[0], format_float(real(1)).as_bytes(), site(2))?;
                0
            }
            RuntimeFn::TextAppendBool => {
                self.append(a[0], if a[1] != 0 { b"true" } else { b"false" }, site(2))?;
                0
            }
            RuntimeFn::TextAppendFixed => {
                self.append(a[0], format_fixed(real(1), a[2] as usize).as_bytes(), site(3))?;
                0
            }
            RuntimeFn::TextEq => u64::from(self.heap(a[0]).bytes == str(1)),
            RuntimeFn::TextEqText => u64::from(self.heap(a[0]).bytes == self.heap(a[1]).bytes),
            RuntimeFn::TestIndex => -1i64 as u64,
            // The page has one thread.
            RuntimeFn::TaskNew => 0,
            RuntimeFn::TaskStart(_) => return self.fail("tasks work only in a program on your own computer", site(1)),
            RuntimeFn::TaskWait | RuntimeFn::TaskFree | RuntimeFn::TaskDone => unreachable!("no task starts in the page"),
            RuntimeFn::Lib(_) => 0, // see `library`
        })
    }

    fn binary(&self, op: BinaryOp, a: u64, b: u64, site: usize) -> Result<u64, Panic> {
        use BinaryOp::*;
        let (x, y) = (a as i64, b as i64);
        let (p, q) = (f64::from_bits(a), f64::from_bits(b));
        let checked = |v: Option<i64>| match v {
            Some(v) => Ok(v as u64),
            None => self.fail(if matches!(op, DivI | RemI) && y == 0 { "division by zero" } else { "integer overflow" }, site),
        };
        Ok(match op {
            AddI => return checked(x.checked_add(y)),
            SubI => return checked(x.checked_sub(y)),
            MulI => return checked(x.checked_mul(y)),
            DivI => return checked(x.checked_div(y)),
            RemI => return checked(x.checked_rem(y)),
            ShlI | ShrI if b >= 64 => return self.fail("shift count must be 0..63", site),
            ShlI => a << b,
            ShrI => (x >> b) as u64,
            BitAndI => a & b,
            BitOrI => a | b,
            BitXorI => a ^ b,
            AddF => (p + q).to_bits(),
            SubF => (p - q).to_bits(),
            MulF => (p * q).to_bits(),
            DivF => (p / q).to_bits(),
            EqI => u64::from(x == y),
            NeI => u64::from(x != y),
            LtI => u64::from(x < y),
            LeI => u64::from(x <= y),
            GtI => u64::from(x > y),
            GeI => u64::from(x >= y),
            EqF => u64::from(p == q),
            NeF => u64::from(p != q),
            LtF => u64::from(p < q),
            LeF => u64::from(p <= q),
            GtF => u64::from(p > q),
            GeF => u64::from(p >= q),
        })
    }

    fn enter(&mut self, regs: &mut Vec<u64>, function: usize) -> Result<Frame, Panic> {
        let f = &self.ir.functions[function];
        let frame = Frame { function, block: 0, at: 0, regs: regs.len(), slots: self.stack.len() };
        let size: usize = f.slots.iter().map(|&w| w.max(1) as usize).sum();
        if self.stack.len() + size > STACK_WORDS {
            return Err(Panic("the program ran out of stack\n".into()));
        }
        self.stack.resize(self.stack.len() + size, 0);
        regs.resize(regs.len() + f.regs.len(), 0);
        Ok(frame)
    }

    /// Run until the program ends or a server waits for a request.
    pub fn run(&mut self) -> Result<State, Panic> {
        let ir = self.ir;
        let mut regs = std::mem::take(&mut self.regs);
        let mut calls = std::mem::take(&mut self.calls);
        let Some(mut frame) = calls.pop() else { return Ok(State::Finished) };
        loop {
            let f = &ir.functions[frame.function];
            let block = &f.blocks[frame.block];
            let base = frame.regs;
            macro_rules! r {
                ($r:expr) => {
                    regs[base + $r as usize]
                };
            }
            let mut called = None;
            for (n, inst) in block.insts.iter().enumerate().skip(frame.at) {
                match *inst {
                    Inst::ConstInt { dst, value } => r!(dst) = value as u64,
                    Inst::ConstFloat { dst, value } => r!(dst) = value.to_bits(),
                    Inst::ConstStr { dst, index } => r!(dst) = LITERALS << 32 | index as u64,
                    Inst::SlotAddr { dst, slot } => r!(dst) = (frame.slots + self.starts[frame.function][slot as usize]) as u64,
                    Inst::Offset { dst, base: from, words } => r!(dst) = r!(from) + u64::from(words),
                    Inst::ElemAddr { dst, base: from, index, len, elem_words, site } => {
                        let index = r!(index);
                        if index >= u64::from(len) {
                            return self.fail("array index out of bounds", site);
                        }
                        r!(dst) = r!(from) + index * u64::from(elem_words);
                    }
                    Inst::Load { dst, addr, offset } => r!(dst) = self.load(r!(addr) + u64::from(offset)),
                    Inst::Store { addr, offset, value } => self.store(r!(addr) + u64::from(offset), r!(value)),
                    Inst::Copy { dst, src, words } => self.copy(r!(dst), r!(src), words as usize),
                    Inst::Fill { dst, value, count } => {
                        for i in 0..u64::from(count) {
                            self.store(r!(dst) + i, r!(value));
                        }
                    }
                    Inst::Binary { dst, op, lhs, rhs, site } => r!(dst) = self.binary(op, r!(lhs), r!(rhs), site)?,
                    Inst::Unary { dst, op, src, site } => {
                        let v = r!(src);
                        r!(dst) = match op {
                            UnaryOp::NegI => match (v as i64).checked_neg() {
                                Some(v) => v as u64,
                                None => return self.fail("integer overflow", site),
                            },
                            UnaryOp::NegF => (-f64::from_bits(v)).to_bits(),
                            UnaryOp::Not => v ^ 1,
                            UnaryOp::BitNot => !v,
                            UnaryOp::IntToFloat => (v as i64 as f64).to_bits(),
                            UnaryOp::SqrtF => f64::from_bits(v).sqrt().to_bits(),
                            UnaryOp::FloatToInt => {
                                let v = f64::from_bits(v);
                                if !(-9223372036854775808.0..9223372036854775808.0).contains(&v) {
                                    return self.fail("float cannot be converted to int", site);
                                }
                                v as i64 as u64
                            }
                        };
                    }
                    Inst::Call { function, ref args, .. } => {
                        called = Some((n, function, args));
                        break;
                    }
                    Inst::Runtime { dst, function, ref args } => {
                        let mut values = [0; 8];
                        for (value, &a) in values.iter_mut().zip(args) {
                            *value = r!(a);
                        }
                        let values = &values[..args.len()];
                        let result = if let RuntimeFn::Lib(f) = function {
                            match self.library(f, values) {
                                Ok(result) => result,
                                Err(Stop::Panic(message)) => return Err(Panic(message)),
                                Err(Stop::Wait) => {
                                    // The same call goes on when there is a request.
                                    frame.at = n;
                                    calls.push(frame);
                                    (self.regs, self.calls) = (regs, calls);
                                    return Ok(State::Waiting(self.library.port.unwrap_or(0)));
                                }
                            }
                        } else {
                            self.runtime(function, values)?
                        };
                        if let Some(dst) = dst {
                            r!(dst) = result;
                        }
                    }
                }
            }
            if let Some((n, function, args)) = called {
                if calls.len() >= MAX_CALLS {
                    return Err(Panic("the program ran out of stack\n".into()));
                }
                let next = self.enter(&mut regs, function)?;
                for (i, &a) in args.iter().enumerate() {
                    regs[next.regs + i] = regs[base + a as usize];
                }
                frame.at = n;
                calls.push(std::mem::replace(&mut frame, next));
                continue;
            }
            frame.at = 0;
            match block.terminator {
                Terminator::Jump(to) => frame.block = to as usize,
                Terminator::Branch { cond, then, otherwise } => frame.block = if r!(cond) != 0 { then } else { otherwise } as usize,
                Terminator::Return(value) => {
                    let value = value.map(|v| r!(v));
                    self.stack.truncate(frame.slots);
                    regs.truncate(base);
                    let Some(caller) = calls.pop() else { return Ok(State::Finished) };
                    frame = caller;
                    if let Inst::Call { dst: Some(dst), .. } = ir.functions[frame.function].blocks[frame.block].insts[frame.at] {
                        regs[frame.regs + dst as usize] = value.unwrap_or(0);
                    }
                    frame.at += 1;
                }
                Terminator::Unreachable => return Err(Panic("the program reached code that cannot run\n".into())),
            }
        }
    }
}
