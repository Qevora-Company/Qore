//! HIR to IR.
//!
//! Calling convention: aggregates are passed as the address of a private copy,
//! references as the address of the borrowed place, and aggregate results are
//! written through a hidden first parameter.
//!
//! `into` requires a destination that no Qore expression can observe while it
//! is being written, so assignments always build in a temporary first.

use crate::*;
use qore_diag::{SourceMap, Span};
use qore_sema::ast_ops::{BinOp, UnOp};
use qore_sema::hir::{self, Builtin, ExprKind, LocalKind, Pattern, Stmt, Type};
use qore_sema::library::Kind;
use std::collections::HashMap;

#[derive(Clone, Copy)]
enum Home {
    Slot(SlotId),
    Pointer(Reg),
}

#[derive(Clone)]
enum Owner {
    Local(usize),
    // An argument evaluated before the rest of a call, or a struct that is
    // being filled. What follows can return, break, continue or propagate an
    // error before ownership transfers.
    Pending(Reg, Type),
}

/// Functions that the compiler adds. They come after those of the program.
#[derive(Clone, PartialEq)]
enum Extra {
    /// The entry point of a task that runs this function.
    Task(usize),
    /// Free what a value owns. Takes the handle of a list, and the address of
    /// anything else, where nothing is left.
    Drop(Type),
    /// The same for the elements of a list, which is empty afterwards.
    Clear(Type),
    /// Takes the handle of a list and returns a copy, or the address of a
    /// value that was copied word by word, and copies what its handles own.
    Clone(Type),
}

/// Where a value is that a call borrows and nothing else owns.
type Temporary = (Reg, Type);

#[derive(Default)]
struct Strings {
    list: Vec<String>,
    index: HashMap<String, usize>,
    extra: Vec<Extra>,
}

impl Strings {
    fn intern(&mut self, s: &str) -> usize {
        if let Some(&i) = self.index.get(s) {
            return i;
        }
        self.list.push(s.to_string());
        self.index.insert(s.to_string(), self.list.len() - 1);
        self.list.len() - 1
    }
}

pub fn lower(program: &hir::Program, sources: &SourceMap) -> Module {
    let mut strings = Strings::default();
    let mut functions: Vec<_> = program.functions.iter().map(|f| Builder::function(program, sources, &mut strings, f)).collect();
    // Each may ask for more.
    let mut next = 0;
    while let Some(extra) = strings.extra.get(next).cloned() {
        next += 1;
        functions.push(match extra {
            Extra::Task(id) => Builder::task(program, sources, &mut strings, id),
            Extra::Drop(ty) => Builder::drop_function(program, sources, &mut strings, &ty),
            Extra::Clear(ty) => Builder::clear_function(program, sources, &mut strings, &ty),
            Extra::Clone(ty) => Builder::clone_function(program, sources, &mut strings, &ty),
        });
    }
    let parts = program.structs.iter().flat_map(|s| &s.fields).map(|f| &f.ty);
    let parts = parts.chain(program.enums.iter().flat_map(|e| &e.variants).flat_map(|v| &v.fields).map(|f| &f.0));
    let locals = program.functions.iter().flat_map(|f| f.locals.iter().map(|l| &l.ty).chain([&f.ret]));
    let added = strings.extra.iter().any(|e| !matches!(e, Extra::Task(_)));
    let nested_owners = added || parts.clone().any(|t| program.owns(t)) || locals.clone().any(|t| holds_owners(program, t));
    Module { functions, strings: strings.list, main: program.main, nested_owners }
}

/// Whether a list or array has elements that own memory.
fn holds_owners(program: &hir::Program, ty: &Type) -> bool {
    match ty {
        Type::Vec(t) | Type::Array(t, _) => program.owns(t),
        _ => false,
    }
}

struct Builder<'a> {
    program: &'a hir::Program,
    sources: &'a SourceMap,
    strings: &'a mut Strings,
    out: Function,
    current: BlockId,
    homes: Vec<Home>,
    /// (break target, continue target, enclosing scope depth)
    loops: Vec<(BlockId, BlockId, usize)>,
    owned: Vec<bool>,
    types: Vec<Type>,
    /// Locals that stand for a place elsewhere.
    borrowed: Vec<bool>,
    /// Ways out of a scope in the middle of it, so far.
    exits: usize,
    scopes: Vec<Vec<Owner>>,
    result_pointer: Option<Reg>,
}

/// How `vec[T]` stores `T`, given the type of the vector.
fn element(program: &hir::Program, vector: &Type) -> Element {
    match vector {
        Type::Vec(t) if **t == Type::Bool => Element::Byte,
        Type::Vec(t) if program.is_aggregate(t) => Element::Words(program.words(t)),
        _ => Element::Word,
    }
}

fn scalar(ty: &Type) -> Scalar {
    match ty {
        Type::Float => Scalar::Float,
        Type::Bool => Scalar::Bool,
        Type::Str => Scalar::Str,
        Type::Text => Scalar::Text,
        _ => Scalar::Int,
    }
}

fn reg_type(program: &hir::Program, ty: &Type) -> RegType {
    if *ty == Type::Float && !program.is_aggregate(ty) {
        RegType::F64
    } else if ty.is_heap() {
        RegType::Heap
    } else {
        RegType::I64
    }
}

impl<'a> Builder<'a> {
    fn new(program: &'a hir::Program, sources: &'a SourceMap, strings: &'a mut Strings, name: String) -> Self {
        let out = Function { name, params: Vec::new(), ret: None, regs: Vec::new(), slots: Vec::new(), blocks: Vec::new() };
        let mut b = Builder {
            program,
            sources,
            strings,
            out,
            current: 0,
            homes: Vec::new(),
            loops: Vec::new(),
            owned: Vec::new(),
            types: Vec::new(),
            borrowed: Vec::new(),
            exits: 0,
            scopes: Vec::new(),
            result_pointer: None,
        };
        b.current = b.block();
        b
    }

    /// Where a task running function `id` starts. Its parameter is the address
    /// of the arguments, which the results follow.
    fn task(program: &'a hir::Program, sources: &'a SourceMap, strings: &'a mut Strings, id: usize) -> Function {
        let f = &program.functions[id];
        let mut b = Builder::new(program, sources, strings, format!("task of {}", f.name));
        let block = b.param(RegType::I64);
        let mut at = 0;
        let mut args = Vec::new();
        for local in &f.locals[..f.params] {
            args.push(if program.is_aggregate(&local.ty) { b.offset(block, at) } else { b.load(block, at, reg_type(program, &local.ty)) });
            at += program.words(&local.ty);
        }
        if program.is_aggregate(&f.ret) {
            args.insert(0, b.offset(block, at));
            b.emit(Inst::Call { dst: None, function: id, args });
        } else if matches!(f.ret, Type::Unit) {
            b.emit(Inst::Call { dst: None, function: id, args });
        } else {
            let value = b.reg(reg_type(program, &f.ret));
            b.emit(Inst::Call { dst: Some(value), function: id, args });
            b.emit(Inst::Store { addr: block, offset: at, value });
        }
        b.terminate(Terminator::Return(None));
        b.out
    }

    fn spawn(&mut self, id: usize, args: &[hir::Arg], span: Span) -> Option<Reg> {
        let (regs, _) = self.arguments(args)?;
        let f = &self.program.functions[id];
        let sizes: Vec<u32> = f.locals[..f.params].iter().map(|l| self.program.words(&l.ty)).collect();
        let words = self.int(sizes.iter().map(|&n| i64::from(n)).sum());
        let results = self.int(i64::from(self.program.words(&f.ret)));
        let block = self.runtime(RuntimeFn::TaskNew, vec![words, results], true)?;
        let mut at = 0;
        for ((value, local), words) in regs.into_iter().zip(&f.locals).zip(sizes) {
            if self.program.is_aggregate(&local.ty) {
                let dst = self.offset(block, at);
                self.emit(Inst::Copy { dst, src: value, words });
            } else if words > 0 {
                self.emit(Inst::Store { addr: block, offset: at, value });
            }
            at += words;
        }
        let entry = self.extra(Extra::Task(id));
        let site = self.location(span);
        self.runtime(RuntimeFn::TaskStart(entry), vec![block, site], true)
    }

    /// The index of a function that the compiler adds.
    fn extra(&mut self, wanted: Extra) -> usize {
        let known = self.strings.extra.iter().position(|e| *e == wanted);
        let index = known.unwrap_or_else(|| {
            self.strings.extra.push(wanted);
            self.strings.extra.len() - 1
        });
        self.program.functions.len() + index
    }

    // ----- freeing and copying what a value owns -----

    /// Run `body` with the address of each element of a list.
    fn each_element(&mut self, list: Reg, ty: &Type, body: impl FnOnce(&mut Self, Reg)) {
        let end = self.runtime(RuntimeFn::HeapLen, vec![list], true).expect("a length");
        let site = self.string("");
        let element = element(self.program, ty);
        self.count(end, |b, i| {
            let at = b.runtime(RuntimeFn::VecAddr(element), vec![list, i, site], true).expect("an address");
            body(b, at);
        });
    }

    /// Run `body` with every number below `end`.
    fn count(&mut self, end: Reg, body: impl FnOnce(&mut Self, Reg)) {
        let span = Span::default();
        let slot = self.slot(1);
        let counter = self.slot_addr(slot);
        let zero = self.int(0);
        self.emit(Inst::Store { addr: counter, offset: 0, value: zero });
        let head = self.block();
        self.jump_to(head);
        let i = self.load(counter, 0, RegType::I64);
        let more = self.binary(BinaryOp::LtI, i, end, RegType::I64, span);
        let (inner, exit) = self.branch(more);
        self.current = inner;
        body(self, i);
        let one = self.int(1);
        let next = self.binary(BinaryOp::AddI, i, one, RegType::I64, span);
        self.emit(Inst::Store { addr: counter, offset: 0, value: next });
        self.terminate(Terminator::Jump(head));
        self.current = exit;
    }

    /// Run `body` with the address and type of each part of the value at
    /// `addr` that owns memory. Fields of an enum share their memory with
    /// those of other variants, so they are copied to a place of their own, and
    /// back if `back` is set.
    fn each_part(&mut self, addr: Reg, ty: &Type, back: bool, mut body: impl FnMut(&mut Self, Reg, &Type)) {
        let program = self.program;
        match ty {
            Type::Struct(id) => {
                for f in program.structs[*id].fields.iter().filter(|f| program.owns(&f.ty)) {
                    let at = self.offset(addr, f.offset);
                    body(self, at, &f.ty);
                }
            }
            Type::Array(elem, len) => {
                let end = self.int(i64::from(*len));
                let site = self.strings.intern("");
                let (len, elem_words) = (*len, program.words(elem));
                self.count(end, |b, index| {
                    let at = b.reg(RegType::I64);
                    b.emit(Inst::ElemAddr { dst: at, base: addr, index, len, elem_words, site });
                    body(b, at, elem);
                });
            }
            Type::Enum(id) => {
                let tag = self.load(addr, 0, RegType::I64);
                let done = self.block();
                for (n, variant) in program.enums[*id].variants.iter().enumerate() {
                    if !variant.fields.iter().any(|f| program.owns(&f.0)) {
                        continue;
                    }
                    let expected = self.int(n as i64);
                    let same = self.binary(BinaryOp::EqI, tag, expected, RegType::I64, Span::default());
                    let (yes, no) = self.branch(same);
                    self.current = yes;
                    for (ty, offset) in variant.fields.iter().filter(|f| program.owns(&f.0)) {
                        let words = program.words(ty);
                        let at = self.offset(addr, *offset);
                        let own = self.temp(words);
                        self.emit(Inst::Copy { dst: own, src: at, words });
                        body(self, own, ty);
                        if back {
                            self.emit(Inst::Copy { dst: at, src: own, words });
                        }
                    }
                    self.terminate(Terminator::Jump(done));
                    self.current = no;
                }
                self.jump_to(done);
            }
            _ => {}
        }
    }

    fn drop_function(program: &'a hir::Program, sources: &'a SourceMap, strings: &'a mut Strings, ty: &Type) -> Function {
        let mut b = Builder::new(program, sources, strings, format!("drop {}", program.type_name(ty)));
        if let Type::Vec(elem) = ty {
            let list = b.param(RegType::Heap);
            // Nothing is left where the list was moved away.
            let (some, none) = b.branch(list);
            b.current = some;
            b.each_element(list, ty, |b, at| b.drop_element(at, elem));
            b.runtime(RuntimeFn::HeapDrop, vec![list], false);
            b.jump_to(none);
        } else {
            let addr = b.param(RegType::I64);
            b.each_part(addr, ty, false, |b, at, ty| b.drop_addr(at, ty));
            if matches!(ty, Type::Enum(_)) {
                b.zero(addr, program.words(ty));
            }
        }
        b.terminate(Terminator::Return(None));
        b.out
    }

    fn clear_function(program: &'a hir::Program, sources: &'a SourceMap, strings: &'a mut Strings, ty: &Type) -> Function {
        let mut b = Builder::new(program, sources, strings, format!("clear {}", program.type_name(ty)));
        let list = b.param(RegType::Heap);
        if let Type::Vec(elem) = ty {
            b.each_element(list, ty, |b, at| b.drop_element(at, elem));
        }
        b.runtime(RuntimeFn::HeapClear, vec![list], false);
        b.terminate(Terminator::Return(None));
        b.out
    }

    fn clone_function(program: &'a hir::Program, sources: &'a SourceMap, strings: &'a mut Strings, ty: &Type) -> Function {
        let mut b = Builder::new(program, sources, strings, format!("clone {}", program.type_name(ty)));
        if let Type::Vec(elem) = ty {
            b.out.ret = Some(RegType::Heap);
            let (list, site) = (b.param(RegType::Heap), b.param(RegType::I64));
            let copy = b.runtime(RuntimeFn::HeapClone, vec![list, site], true);
            b.each_element(copy.expect("a list"), ty, |b, at| b.clone_addr(at, elem, site));
            b.terminate(Terminator::Return(copy));
        } else {
            let (addr, site) = (b.param(RegType::I64), b.param(RegType::I64));
            b.each_part(addr, ty, true, |b, at, ty| b.clone_addr(at, ty, site));
            b.terminate(Terminator::Return(None));
        }
        b.out
    }

    fn zero(&mut self, addr: Reg, words: u32) {
        let value = self.int(0);
        self.emit(Inst::Fill { dst: addr, value, count: words });
    }

    /// Free a list or text.
    fn drop_value(&mut self, handle: Reg, ty: &Type) {
        if holds_owners(self.program, ty) {
            let function = self.extra(Extra::Drop(ty.clone()));
            self.emit(Inst::Call { dst: None, function, args: vec![handle] });
        } else {
            self.runtime(RuntimeFn::HeapDrop, vec![handle], false);
        }
    }

    /// Free what the value at `addr` owns, and leave nothing there.
    fn drop_addr(&mut self, addr: Reg, ty: &Type) {
        if ty.is_heap() {
            let handle = self.load(addr, 0, RegType::Heap);
            self.drop_value(handle, ty);
            let zero = self.null();
            self.emit(Inst::Store { addr, offset: 0, value: zero });
        } else if self.program.owns(ty) {
            let function = self.extra(Extra::Drop(ty.clone()));
            self.emit(Inst::Call { dst: None, function, args: vec![addr] });
        }
    }

    /// The same for an element whose list ends with it.
    fn drop_element(&mut self, addr: Reg, ty: &Type) {
        if ty.is_heap() {
            let handle = self.load(addr, 0, RegType::Heap);
            self.drop_value(handle, ty);
        } else {
            self.drop_addr(addr, ty);
        }
    }

    fn clone_value(&mut self, handle: Reg, ty: &Type, site: Reg) -> Reg {
        if holds_owners(self.program, ty) {
            let function = self.extra(Extra::Clone(ty.clone()));
            let dst = self.reg(RegType::Heap);
            self.emit(Inst::Call { dst: Some(dst), function, args: vec![handle, site] });
            dst
        } else {
            self.runtime(RuntimeFn::HeapClone, vec![handle, site], true).expect("a list")
        }
    }

    /// Turn the copied words at `addr` into a value of its own.
    fn clone_addr(&mut self, addr: Reg, ty: &Type, site: Reg) {
        if ty.is_heap() {
            let handle = self.load(addr, 0, RegType::Heap);
            let value = self.clone_value(handle, ty, site);
            self.emit(Inst::Store { addr, offset: 0, value });
        } else if self.program.owns(ty) {
            let function = self.extra(Extra::Clone(ty.clone()));
            self.emit(Inst::Call { dst: None, function, args: vec![addr, site] });
        }
    }

    /// Fill the memory at `dst` in several steps. If one of them leaves the
    /// function or loop, what is there by then is freed.
    fn fill(&mut self, dst: Reg, ty: &Type, steps: impl FnOnce(&mut Self)) {
        if !self.program.owns(ty) {
            return steps(self);
        }
        let (block, at, exits) = (self.current as usize, self.out.blocks[self.current as usize].insts.len(), self.exits);
        self.scopes.push(vec![Owner::Pending(dst, ty.clone())]);
        steps(self);
        self.scopes.pop();
        if self.exits != exits {
            let value = self.reg(RegType::I64);
            let count = self.program.words(ty);
            let empty = [Inst::ConstInt { dst: value, value: 0 }, Inst::Fill { dst, value, count }];
            self.out.blocks[block].insts.splice(at..at, empty);
        }
    }

    /// Wait for a task and put its result into `dst`, or return it.
    fn wait(&mut self, task: &hir::Expr, e: &hir::Expr, dst: Option<Reg>) -> Option<Reg> {
        let task = self.eval(task)?;
        let site = self.location(e.span);
        let src = self.runtime(RuntimeFn::TaskWait, vec![task, site], true)?;
        let value = match dst {
            Some(dst) => {
                let words = self.program.words(&e.ty);
                self.emit(Inst::Copy { dst, src, words });
                None
            }
            None if e.ty == Type::Unit => None,
            None => Some(self.load(src, 0, reg_type(self.program, &e.ty))),
        };
        self.runtime(RuntimeFn::TaskFree, vec![task], false);
        value
    }

    fn function(program: &'a hir::Program, sources: &'a SourceMap, strings: &'a mut Strings, f: &hir::Function) -> Function {
        let mut b = Builder::new(program, sources, strings, f.name.clone());
        if program.is_aggregate(&f.ret) {
            let r = b.param(RegType::I64);
            b.result_pointer = Some(r);
        } else if !matches!(f.ret, Type::Unit) {
            b.out.ret = Some(reg_type(program, &f.ret));
        }
        let mut scalar_params = Vec::new();
        for (i, local) in f.locals.iter().enumerate() {
            let is_param = i < f.params;
            let by_ref = matches!(local.kind, LocalKind::Ref { .. });
            let home = if is_param && (by_ref || program.is_aggregate(&local.ty)) {
                Home::Pointer(b.param(RegType::I64))
            } else if by_ref {
                // The loop that declares it points it at each element.
                Home::Slot(b.slot(0))
            } else {
                let slot = b.slot(program.words(&local.ty));
                if is_param {
                    let r = b.param(reg_type(program, &local.ty));
                    scalar_params.push((slot, r));
                }
                Home::Slot(slot)
            };
            b.homes.push(home);
            b.owned.push(program.owns(&local.ty) && !by_ref);
            b.types.push(local.ty.clone());
            b.borrowed.push(by_ref);
        }
        for (slot, value) in scalar_params {
            let addr = b.slot_addr(slot);
            b.emit(Inst::Store { addr, offset: 0, value });
        }
        // Nullable owner slots are initialized once, even when their lexical
        // declarations lie in an untaken branch. Moving clears the source slot.
        // Structs become owners when their declaration is reached.
        for id in f.params..b.owned.len() {
            if b.owned[id] && f.locals[id].ty.is_heap() {
                let addr = b.local_addr(id);
                let zero = b.null();
                b.emit(Inst::Store { addr, offset: 0, value: zero });
            }
        }
        // By-value parameters arrived initialized; their callee-owned slots
        // outlive the function body and must also be dropped on every exit.
        b.scopes.push((0..f.params).filter(|&id| b.owned[id]).map(Owner::Local).collect());
        // The function body behaves like `return <body>`.
        match b.result_pointer {
            Some(dst) => {
                b.block_into(&f.body, Some(dst));
                b.drop_scopes(0);
                b.terminate(Terminator::Return(None));
            }
            None => {
                let value = if b.out.ret.is_some() {
                    let slot = b.slot(1);
                    let dst = b.slot_addr(slot);
                    b.block_into(&f.body, Some(dst));
                    Some(b.load(dst, 0, b.out.ret.unwrap_or(RegType::I64)))
                } else {
                    b.block_into(&f.body, None);
                    None
                };
                b.drop_scopes(0);
                b.terminate(Terminator::Return(value));
            }
        }
        b.out
    }

    // ----- primitives -----

    fn reg(&mut self, ty: RegType) -> Reg {
        self.out.regs.push(ty);
        (self.out.regs.len() - 1) as Reg
    }

    fn param(&mut self, ty: RegType) -> Reg {
        self.out.params.push(ty);
        self.reg(ty)
    }

    fn slot(&mut self, words: u32) -> SlotId {
        self.out.slots.push(words);
        (self.out.slots.len() - 1) as SlotId
    }

    fn block(&mut self) -> BlockId {
        self.out.blocks.push(Block { insts: Vec::new(), terminator: Terminator::Unreachable });
        (self.out.blocks.len() - 1) as BlockId
    }

    fn emit(&mut self, inst: Inst) {
        self.out.blocks[self.current as usize].insts.push(inst);
    }

    fn terminate(&mut self, t: Terminator) {
        self.out.blocks[self.current as usize].terminator = t;
    }

    /// End the block with `t`; anything lowered afterwards is unreachable.
    fn leave(&mut self, t: Terminator) {
        self.terminate(t);
        self.current = self.block();
    }

    fn jump_to(&mut self, next: BlockId) {
        self.terminate(Terminator::Jump(next));
        self.current = next;
    }

    fn branch(&mut self, cond: Reg) -> (BlockId, BlockId) {
        let then = self.block();
        let otherwise = self.block();
        self.terminate(Terminator::Branch { cond, then, otherwise });
        (then, otherwise)
    }

    fn int(&mut self, value: i64) -> Reg {
        let dst = self.reg(RegType::I64);
        self.emit(Inst::ConstInt { dst, value });
        dst
    }

    /// An empty owner, which `HeapDrop` ignores.
    fn null(&mut self) -> Reg {
        let dst = self.reg(RegType::Heap);
        self.emit(Inst::ConstInt { dst, value: 0 });
        dst
    }

    fn string(&mut self, s: &str) -> Reg {
        let index = self.strings.intern(s);
        let dst = self.reg(RegType::I64);
        self.emit(Inst::ConstStr { dst, index });
        dst
    }

    fn site(&mut self, span: Span) -> usize {
        let location = self.sources.location(span);
        self.strings.intern(&location)
    }

    fn slot_addr(&mut self, slot: SlotId) -> Reg {
        let dst = self.reg(RegType::I64);
        self.emit(Inst::SlotAddr { dst, slot });
        dst
    }

    fn temp(&mut self, words: u32) -> Reg {
        let slot = self.slot(words);
        self.slot_addr(slot)
    }

    fn offset(&mut self, base: Reg, words: u32) -> Reg {
        if words == 0 {
            return base;
        }
        let dst = self.reg(RegType::I64);
        self.emit(Inst::Offset { dst, base, words });
        dst
    }

    fn load(&mut self, addr: Reg, offset: u32, ty: RegType) -> Reg {
        let dst = self.reg(ty);
        self.emit(Inst::Load { dst, addr, offset });
        dst
    }

    fn binary(&mut self, op: BinaryOp, lhs: Reg, rhs: Reg, ty: RegType, span: Span) -> Reg {
        let site = self.site(span);
        let dst = self.reg(ty);
        self.emit(Inst::Binary { dst, op, lhs, rhs, site });
        dst
    }

    fn runtime(&mut self, function: RuntimeFn, args: Vec<Reg>, returns: bool) -> Option<Reg> {
        let ty = match function {
            RuntimeFn::VecNew(_) | RuntimeFn::TextNew | RuntimeFn::HeapClone => RegType::Heap,
            RuntimeFn::Lib(f) if f.get().ret.is_heap() => RegType::Heap,
            RuntimeFn::Lib(f) if f.get().ret == Type::Float => RegType::F64,
            _ => RegType::I64,
        };
        let dst = returns.then(|| self.reg(ty));
        self.emit(Inst::Runtime { dst, function, args });
        dst
    }

    fn panic(&mut self, message: Reg, span: Span) {
        let location = self.sources.location(span);
        let location = self.string(&location);
        self.runtime(RuntimeFn::Panic, vec![message, location], false);
        self.leave(Terminator::Unreachable);
    }

    // ----- statements -----

    fn block_into(&mut self, b: &hir::Block, dst: Option<Reg>) {
        let owners = b
            .stmts
            .iter()
            .filter_map(|s| match s {
                Stmt::Let(id, _) if self.owned[*id] && self.types[*id].is_heap() => Some(Owner::Local(*id)),
                _ => None,
            })
            .collect();
        self.scopes.push(owners);
        for s in &b.stmts {
            self.stmt(s);
        }
        if let Some(tail) = &b.tail {
            match dst {
                Some(dst) => self.into(tail, dst),
                None => {
                    self.discard(tail);
                }
            }
        }
        self.drop_scopes(self.scopes.len() - 1);
        self.scopes.pop();
    }

    fn drop_scopes(&mut self, depth: usize) {
        let owners: Vec<_> = self.scopes[depth..].iter().rev().flat_map(|scope| scope.iter().rev().cloned()).collect();
        for owner in owners {
            match owner {
                Owner::Local(id) => {
                    let addr = self.local_addr(id);
                    self.drop_addr(addr, &self.types[id].clone());
                }
                Owner::Pending(addr, ty) => self.drop_addr(addr, &ty),
            }
        }
    }

    /// Leave all scopes from `depth` on, in the middle of them.
    fn exit_scopes(&mut self, depth: usize) {
        self.exits += 1;
        self.drop_scopes(depth);
    }

    fn discard(&mut self, e: &hir::Expr) {
        if let Some(value) = self.eval(e) {
            if is_place(e) {
                // Still where it was.
            } else if e.ty.is_heap() {
                self.drop_value(value, &e.ty);
            } else {
                self.drop_addr(value, &e.ty);
            }
        }
    }

    fn local_addr(&mut self, id: usize) -> Reg {
        match self.homes[id] {
            Home::Slot(s) => self.slot_addr(s),
            Home::Pointer(r) => r,
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let(id, init) => {
                let dst = self.local_addr(*id);
                if self.owned[*id] && init.ty.is_heap() {
                    if let Some(value) = self.eval(init) {
                        self.drop_addr(dst, &init.ty);
                        self.emit(Inst::Store { addr: dst, offset: 0, value });
                    }
                } else {
                    self.into(init, dst);
                    if self.owned[*id] {
                        self.scopes.last_mut().expect("a block").push(Owner::Local(*id));
                    }
                }
            }
            Stmt::Assign { target, op, value } => {
                let source = self.eval(value);
                if let (ExprKind::Index(vector, index), None) = (&target.kind, op) {
                    let element = element(self.program, &vector.ty);
                    if matches!(vector.ty, Type::Vec(_)) && !matches!(element, Element::Words(_)) && !target.ty.is_heap() {
                        let Some(index) = self.eval(index) else { return };
                        let site = self.location(target.span);
                        let Some(handle) = self.eval(vector) else { return };
                        let Some(value) = source else { return };
                        self.runtime(RuntimeFn::VecSet(element), vec![handle, index, value, site], false);
                        return;
                    }
                }
                let Some(mut source) = source else { return };
                let owns = self.program.owns(&target.ty);
                // Finding the place can leave the function.
                let waits = owns && !matches!(target.kind, ExprKind::Local(_));
                if waits {
                    self.hold(source, &target.ty);
                }
                let addr = self.place(target);
                if waits {
                    self.scopes.pop();
                }
                if let Some(op) = op {
                    let ty = reg_type(self.program, &target.ty);
                    let old = self.load(addr, 0, ty);
                    source = self.binary(arithmetic(*op, ty), old, source, ty, value.span);
                }
                if owns {
                    self.drop_addr(addr, &target.ty);
                }
                if self.program.is_aggregate(&target.ty) {
                    let words = self.program.words(&target.ty);
                    self.emit(Inst::Copy { dst: addr, src: source, words });
                } else {
                    self.emit(Inst::Store { addr, offset: 0, value: source });
                }
            }
            Stmt::Expr(e) => {
                self.discard(e);
            }
            Stmt::While { cond, body } => {
                let head = self.block();
                self.jump_to(head);
                let Some(c) = self.eval(cond) else { return };
                let (inner, exit) = self.branch(c);
                self.current = inner;
                self.loops.push((exit, head, self.scopes.len()));
                self.block_into(body, None);
                self.loops.pop();
                self.terminate(Terminator::Jump(head));
                self.current = exit;
            }
            Stmt::Loop(body) => {
                let head = self.block();
                let exit = self.block();
                self.jump_to(head);
                self.loops.push((exit, head, self.scopes.len()));
                self.block_into(body, None);
                self.loops.pop();
                self.terminate(Terminator::Jump(head));
                self.current = exit;
            }
            Stmt::For { var, start, end, inclusive, body, each } => {
                let var_addr = self.local_addr(*var);
                self.into(start, var_addr);
                let Some(end) = self.eval(end) else { return };
                let head = self.block();
                let latch = self.block();
                let exit = self.block();
                self.jump_to(head);
                let i = self.load(var_addr, 0, RegType::I64);
                let op = if *inclusive { BinaryOp::LeI } else { BinaryOp::LtI };
                let more = self.binary(op, i, end, RegType::I64, body_span(body));
                let inner = self.block();
                self.terminate(Terminator::Branch { cond: more, then: inner, otherwise: exit });
                self.current = inner;
                if let Some((item, element)) = each {
                    if self.program.is_aggregate(&element.ty) || element.ty.is_heap() {
                        let at = self.place(element);
                        self.homes[*item] = Home::Pointer(at);
                    } else {
                        let at = self.local_addr(*item);
                        self.into(element, at);
                    }
                }
                self.loops.push((exit, latch, self.scopes.len()));
                self.block_into(body, None);
                self.loops.pop();
                self.jump_to(latch);
                let i = self.load(var_addr, 0, RegType::I64);
                if *inclusive {
                    // Stop before incrementing, so `..=` the largest int cannot overflow.
                    let last = self.binary(BinaryOp::EqI, i, end, RegType::I64, body_span(body));
                    let step = self.block();
                    self.terminate(Terminator::Branch { cond: last, then: exit, otherwise: step });
                    self.current = step;
                }
                let one = self.int(1);
                let next = self.binary(BinaryOp::AddI, i, one, RegType::I64, body_span(body));
                self.emit(Inst::Store { addr: var_addr, offset: 0, value: next });
                self.terminate(Terminator::Jump(head));
                self.current = exit;
            }
            Stmt::Break => {
                if let Some(&(exit, _, depth)) = self.loops.last() {
                    self.exit_scopes(depth);
                    self.leave(Terminator::Jump(exit));
                }
            }
            Stmt::Continue => {
                if let Some(&(_, next, depth)) = self.loops.last() {
                    self.exit_scopes(depth);
                    self.leave(Terminator::Jump(next));
                }
            }
            Stmt::Return(value) => {
                match (value, self.result_pointer) {
                    (Some(v), Some(out)) => {
                        let words = self.program.words(&v.ty);
                        let temp = self.temp(words);
                        self.into(v, temp);
                        // A part of another result may be there, so free that first.
                        self.exit_scopes(0);
                        self.emit(Inst::Copy { dst: out, src: temp, words });
                        self.leave(Terminator::Return(None));
                    }
                    (v, _) => {
                        let result = v.as_ref().and_then(|v| self.eval(v));
                        self.exit_scopes(0);
                        self.leave(Terminator::Return(result));
                    }
                }
            }
        }
    }

    // ----- expressions -----

    /// Free `value` if the function or loop is left before the next
    /// `scopes.pop()`.
    fn hold(&mut self, value: Reg, ty: &Type) {
        let mut addr = value;
        if ty.is_heap() {
            addr = self.temp(1);
            self.emit(Inst::Store { addr, offset: 0, value });
        }
        self.scopes.push(vec![Owner::Pending(addr, ty.clone())]);
    }

    /// Address of a place. Non-places are materialized into a temporary.
    fn place(&mut self, e: &hir::Expr) -> Reg {
        match &e.kind {
            ExprKind::Local(id) | ExprKind::Move(id) => self.local_addr(*id),
            ExprKind::Field(base, offset) => {
                let base = self.place(base);
                self.offset(base, *offset)
            }
            ExprKind::Index(vector, index) if matches!(vector.ty, Type::Vec(_)) => {
                self.vector_access(vector, index, e.span, RuntimeFn::VecAddr, RegType::I64)
            }
            ExprKind::Index(base, index) => {
                let len = match &base.ty {
                    Type::Array(_, n) => *n,
                    _ => 0,
                };
                let base_addr = self.place(base);
                let Some(index_reg) = self.eval(index) else { return base_addr };
                let site = self.site(e.span);
                let dst = self.reg(RegType::I64);
                let elem_words = self.program.words(&e.ty);
                self.emit(Inst::ElemAddr { dst, base: base_addr, index: index_reg, len, elem_words, site });
                dst
            }
            _ => {
                let temp = self.temp(self.program.words(&e.ty));
                self.into(e, temp);
                temp
            }
        }
    }

    /// Read or point at `vector[index]`. The handle is loaded last, because
    /// computing the index may call code that replaces the vector.
    fn vector_access(&mut self, vector: &hir::Expr, index: &hir::Expr, span: Span, function: fn(Element) -> RuntimeFn, ty: RegType) -> Reg {
        let index = self.eval(index).unwrap_or(0);
        let site = self.location(span);
        let handle = self.eval(vector).unwrap_or(0);
        let dst = self.reg(ty);
        let function = function(element(self.program, &vector.ty));
        self.emit(Inst::Runtime { dst: Some(dst), function, args: vec![handle, index, site] });
        dst
    }

    /// Scalars yield their value, aggregates the address of a fresh copy, and
    /// `()` yields nothing.
    fn eval(&mut self, e: &hir::Expr) -> Option<Reg> {
        if self.program.is_aggregate(&e.ty) {
            let temp = self.temp(self.program.words(&e.ty));
            self.into(e, temp);
            return Some(temp);
        }
        let ty = reg_type(self.program, &e.ty);
        match &e.kind {
            ExprKind::Unit => None,
            ExprKind::Int(v) => Some(self.int(*v)),
            ExprKind::Float(value) => {
                let dst = self.reg(RegType::F64);
                self.emit(Inst::ConstFloat { dst, value: *value });
                Some(dst)
            }
            ExprKind::Bool(v) => Some(self.int(i64::from(*v))),
            ExprKind::Str(s) => Some(self.string(s)),
            ExprKind::Variant(tag, _) => Some(self.int(*tag as i64)),
            ExprKind::Index(vector, index) if matches!(vector.ty, Type::Vec(_)) => {
                Some(self.vector_access(vector, index, e.span, RuntimeFn::VecGet, ty))
            }
            ExprKind::Local(_) | ExprKind::Move(_) | ExprKind::Take(_) | ExprKind::Field(..) | ExprKind::Index(..) => {
                let addr = self.place(if let ExprKind::Take(part) = &e.kind { part } else { e });
                if e.ty.is_heap() && matches!(e.kind, ExprKind::Move(_) | ExprKind::Take(_)) {
                    let value = self.load(addr, 0, ty);
                    let zero = self.null();
                    self.emit(Inst::Store { addr, offset: 0, value: zero });
                    Some(value)
                } else {
                    (!matches!(e.ty, Type::Unit)).then(|| self.load(addr, 0, ty))
                }
            }
            ExprKind::Unary(op, inner) => {
                let src = self.eval(inner)?;
                let op = match (op, &inner.ty) {
                    (UnOp::Not, _) => UnaryOp::Not,
                    (UnOp::BitNot, _) => UnaryOp::BitNot,
                    (UnOp::Neg, Type::Float) => UnaryOp::NegF,
                    (UnOp::Neg, _) => UnaryOp::NegI,
                };
                let site = self.site(e.span);
                let dst = self.reg(ty);
                self.emit(Inst::Unary { dst, op, src, site });
                Some(dst)
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => {
                let result = self.temp(1);
                let lhs = self.eval(l)?;
                self.emit(Inst::Store { addr: result, offset: 0, value: lhs });
                let (then, otherwise) = self.branch(lhs);
                let (rhs_block, done) = if *op == BinOp::And { (then, otherwise) } else { (otherwise, then) };
                self.current = rhs_block;
                if let Some(rhs) = self.eval(r) {
                    self.emit(Inst::Store { addr: result, offset: 0, value: rhs });
                }
                self.terminate(Terminator::Jump(done));
                self.current = done;
                Some(self.load(result, 0, RegType::I64))
            }
            ExprKind::Binary(op, l, r) => {
                let lhs = self.eval(l);
                let rhs = self.eval(r);
                let (lhs, rhs) = (lhs?, rhs?);
                if l.ty == Type::Str {
                    let equal = self.runtime(RuntimeFn::StrEq, vec![lhs, rhs], true)?;
                    return Some(if *op == BinOp::Ne {
                        let zero = self.int(0);
                        self.binary(BinaryOp::EqI, equal, zero, RegType::I64, e.span)
                    } else {
                        equal
                    });
                }
                let operand = if l.ty == Type::Float { RegType::F64 } else { RegType::I64 };
                let op = match op {
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => comparison(*op, operand),
                    _ => arithmetic(*op, operand),
                };
                Some(self.binary(op, lhs, rhs, ty, e.span))
            }
            ExprKind::Call(function, args) => {
                let (regs, borrowed) = self.arguments(args)?;
                let dst = (!matches!(e.ty, Type::Unit | Type::Never)).then(|| self.reg(ty));
                self.emit(Inst::Call { dst, function: *function, args: regs });
                borrowed.into_iter().for_each(|(addr, ty)| self.drop_addr(addr, &ty));
                dst
            }
            ExprKind::Spawn(function, args) => self.spawn(*function, args, e.span),
            ExprKind::Builtin(builtin, args) => self.builtin(*builtin, args, e),
            ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Block(_) => {
                if matches!(e.ty, Type::Unit | Type::Never) {
                    self.control(e, None);
                    None
                } else {
                    let temp = self.temp(1);
                    self.control(e, Some(temp));
                    Some(self.load(temp, 0, ty))
                }
            }
            ExprKind::Try { .. } => self.try_expr(e, None),
            ExprKind::StructLit(_) | ExprKind::Array(_) | ExprKind::Repeat(..) => {
                // Only reachable for unit-sized aggregates, which are handled above.
                None
            }
        }
    }

    /// Evaluate `e` into `dst`.
    fn into(&mut self, e: &hir::Expr, dst: Reg) {
        let aggregate = self.program.is_aggregate(&e.ty);
        match &e.kind {
            ExprKind::StructLit(fields) => {
                self.fill(dst, &e.ty, |b| {
                    for (offset, value) in fields {
                        let at = b.offset(dst, *offset);
                        b.into(value, at);
                    }
                });
            }
            ExprKind::Variant(tag, fields) if aggregate => self.fill(dst, &e.ty, |b| {
                let tag = b.int(*tag as i64);
                b.emit(Inst::Store { addr: dst, offset: 0, value: tag });
                let shared = b.program.owns(&e.ty);
                for (offset, value) in fields {
                    let at = b.offset(dst, *offset);
                    if shared {
                        // Other variants keep other types of values here.
                        let words = b.program.words(&value.ty);
                        let own = b.temp(words);
                        b.into(value, own);
                        b.emit(Inst::Copy { dst: at, src: own, words });
                    } else {
                        b.into(value, at);
                    }
                }
            }),
            ExprKind::Array(elems) => self.fill(dst, &e.ty, |b| {
                let mut at = 0;
                for value in elems {
                    let addr = b.offset(dst, at);
                    b.into(value, addr);
                    at += b.program.words(&value.ty);
                }
            }),
            ExprKind::Repeat(value, count) => {
                if let Some(value) = self.eval(value) {
                    self.emit(Inst::Fill { dst, value, count: *count });
                }
            }
            ExprKind::Call(function, args) if aggregate => {
                let mut regs = vec![dst];
                let Some((args, borrowed)) = self.arguments(args) else { return };
                regs.extend(args);
                self.emit(Inst::Call { dst: None, function: *function, args: regs });
                borrowed.into_iter().for_each(|(addr, ty)| self.drop_addr(addr, &ty));
            }
            ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Block(_) => self.control(e, Some(dst)),
            ExprKind::Try { .. } if aggregate => {
                self.try_expr(e, Some(dst));
            }
            ExprKind::Builtin(Builtin::Clone, args) if aggregate => {
                self.into(&args[0], dst);
                // A temporary is its own already.
                if is_place(&args[0]) && self.program.owns(&e.ty) {
                    let site = self.location(e.span);
                    self.clone_addr(dst, &e.ty, site);
                }
            }
            ExprKind::Builtin(Builtin::TaskWait, args) if aggregate => {
                self.wait(&args[0], e, Some(dst));
            }
            ExprKind::Builtin(builtin, args) if aggregate => {
                // Only `pop` is left. Its result is still inside the vector.
                if let Some(src) = self.heap_builtin(*builtin, args, e) {
                    let words = self.program.words(&e.ty);
                    self.emit(Inst::Copy { dst, src, words });
                }
            }
            _ if aggregate => {
                let src = self.place(if let ExprKind::Take(part) = &e.kind { part } else { e });
                let words = self.program.words(&e.ty);
                self.emit(Inst::Copy { dst, src, words });
                if matches!(e.kind, ExprKind::Move(_) | ExprKind::Take(_)) && self.program.owns(&e.ty) {
                    self.zero(src, words);
                }
            }
            _ => {
                if let Some(value) = self.eval(e) {
                    self.emit(Inst::Store { addr: dst, offset: 0, value });
                }
            }
        }
    }

    /// Also returns where borrowed temporaries that own memory are. The caller frees
    /// them after the call.
    fn arguments(&mut self, args: &[hir::Arg]) -> Option<(Vec<Reg>, Vec<Temporary>)> {
        let mut out = Vec::new();
        let mut pending = Vec::new();
        let mut borrowed = Vec::new();
        self.scopes.push(Vec::new());
        for a in args {
            match a {
                hir::Arg::Value(v) | hir::Arg::Ref { place: v, .. } if v.ty.is_heap() && !is_place(v) => {
                    let addr = self.temp(1);
                    let zero = self.null();
                    self.emit(Inst::Store { addr, offset: 0, value: zero });
                    self.scopes.last_mut().expect("argument scope").push(Owner::Pending(addr, v.ty.clone()));
                    let Some(value) = self.eval(v) else {
                        self.scopes.pop();
                        return None;
                    };
                    self.emit(Inst::Store { addr, offset: 0, value });
                    if matches!(a, hir::Arg::Ref { .. }) {
                        out.push(addr);
                        borrowed.push((addr, v.ty.clone()));
                    } else {
                        out.push(value);
                        pending.push(addr);
                    }
                }
                hir::Arg::Value(v) | hir::Arg::Ref { place: v, .. } if self.program.owns(&v.ty) && !is_place(v) => {
                    let addr = self.temp(self.program.words(&v.ty));
                    self.into(v, addr);
                    self.scopes.last_mut().expect("argument scope").push(Owner::Pending(addr, v.ty.clone()));
                    out.push(addr);
                    if matches!(a, hir::Arg::Ref { .. }) {
                        borrowed.push((addr, v.ty.clone()));
                    }
                }
                // Function values are copied, not moved, so the callee gets its own.
                hir::Arg::Value(v) if matches!(v.ty, Type::Fn(..)) => {
                    let addr = self.temp(self.program.words(&v.ty));
                    self.into(v, addr);
                    out.push(addr);
                }
                hir::Arg::Value(v) => {
                    let Some(value) = self.eval(v) else {
                        self.scopes.pop();
                        return None;
                    };
                    out.push(value);
                }
                hir::Arg::Ref { place, .. } => out.push(self.place(place)),
            }
        }
        // The callee becomes the sole owner at the call boundary. Clearing
        // pending slots transfers handles instead of dropping them.
        for addr in pending {
            let zero = self.null();
            self.emit(Inst::Store { addr, offset: 0, value: zero });
        }
        self.scopes.pop();
        Some((out, borrowed))
    }

    fn builtin(&mut self, builtin: Builtin, args: &[hir::Expr], e: &hir::Expr) -> Option<Reg> {
        match builtin {
            Builtin::VecNew
            | Builtin::HeapBytes
            | Builtin::VecPush
            | Builtin::VecGet
            | Builtin::VecSet
            | Builtin::VecPop
            | Builtin::HeapReserve
            | Builtin::HeapClear
            | Builtin::HeapCapacity
            | Builtin::TextNew
            | Builtin::TextAppend
            | Builtin::TextAppendText
            | Builtin::Append
            | Builtin::TextEq => return self.heap_builtin(builtin, args, e),
            Builtin::Lib(function) => {
                let mut values = Vec::new();
                for (arg, kind) in args.iter().zip(&function.get().params) {
                    values.push(self.eval(arg)?);
                    if *kind == Kind::Str {
                        values.push(self.int(i64::from(arg.ty == Type::Text)));
                    }
                }
                values.push(self.location(e.span));
                return self.runtime(RuntimeFn::Lib(function), values, function.get().ret != Type::Unit);
            }
            _ => {}
        }
        let arg = &args[0];
        match builtin {
            Builtin::TaskWait => self.wait(arg, e, None),
            Builtin::TaskDone => {
                let task = self.eval(arg)?;
                self.runtime(RuntimeFn::TaskDone, vec![task], true)
            }
            Builtin::Print | Builtin::Write => {
                let value = self.eval(arg)?;
                if let Some(decimals) = args.get(1) {
                    let decimals = self.eval(decimals)?;
                    return self.runtime(RuntimeFn::PrintFixed, vec![value, decimals], false);
                }
                let newline = self.int(i64::from(builtin == Builtin::Print));
                let function = match arg.ty {
                    Type::Float => RuntimeFn::PrintFloat,
                    Type::Bool => RuntimeFn::PrintBool,
                    Type::Str => RuntimeFn::PrintStr,
                    Type::Text => RuntimeFn::PrintText,
                    _ => RuntimeFn::PrintInt,
                };
                self.runtime(function, vec![value, newline], false);
                None
            }
            Builtin::Len => match &arg.ty {
                Type::Array(_, n) => {
                    let n = i64::from(*n);
                    // Evaluate for side effects such as bounds checks or calls.
                    self.place(arg);
                    Some(self.int(n))
                }
                Type::Vec(_) | Type::Text => {
                    let handle = self.eval(arg)?;
                    self.runtime(RuntimeFn::HeapLen, vec![handle], true)
                }
                _ => {
                    let s = self.eval(arg)?;
                    Some(self.load(s, 0, RegType::I64))
                }
            },
            Builtin::Clone => {
                let value = self.eval(arg)?;
                if arg.ty.is_heap() {
                    let site = self.location(e.span);
                    Some(self.clone_value(value, &arg.ty, site))
                } else {
                    Some(value)
                }
            }
            Builtin::ToFloat | Builtin::ToInt | Builtin::Sqrt => {
                let src = self.eval(arg)?;
                let (op, ty) = match builtin {
                    Builtin::ToFloat => (UnaryOp::IntToFloat, RegType::F64),
                    Builtin::Sqrt => (UnaryOp::SqrtF, RegType::F64),
                    _ => (UnaryOp::FloatToInt, RegType::I64),
                };
                let site = self.site(e.span);
                let dst = self.reg(ty);
                self.emit(Inst::Unary { dst, op, src, site });
                Some(dst)
            }
            Builtin::Panic => {
                let message = self.eval(arg)?;
                if arg.ty == Type::Text {
                    let location = self.location(e.span);
                    self.runtime(RuntimeFn::PanicText, vec![message, location], false);
                    self.leave(Terminator::Unreachable);
                } else {
                    self.panic(message, e.span);
                }
                None
            }
            Builtin::Assert => {
                let cond = self.eval(arg)?;
                let (ok, failed) = self.branch(cond);
                self.current = failed;
                for (side, value) in args[1..].iter().enumerate() {
                    // The checker made these places or constants, so reading
                    // them again is safe.
                    let shown = self.eval(value)?;
                    let side = self.int(side as i64);
                    self.runtime(RuntimeFn::Note(scalar(&value.ty)), vec![shown, side], false);
                }
                let message = self.string("assertion failed");
                self.panic(message, e.span);
                self.current = ok;
                None
            }
            _ => unreachable!("heap builtins dispatched separately"),
        }
    }

    fn location(&mut self, span: Span) -> Reg {
        self.string(&self.sources.location(span))
    }

    fn heap_builtin(&mut self, builtin: Builtin, args: &[hir::Expr], e: &hir::Expr) -> Option<Reg> {
        use Builtin::*;
        if builtin == HeapBytes {
            return self.runtime(RuntimeFn::HeapBytes, vec![], true);
        }
        let site = self.location(e.span);
        if builtin == VecNew {
            return self.runtime(RuntimeFn::VecNew(element(self.program, &e.ty)), vec![site], true);
        }
        if builtin == TextNew {
            let source = self.eval(&args[0])?;
            return self.runtime(RuntimeFn::TextNew, vec![source, site], true);
        }
        // Scalar arguments first, then handle load from the named slot.
        let mut values = Vec::new();
        for arg in &args[..args.len() - 1] {
            values.push(self.eval(arg)?);
        }
        let list = args.last()?;
        let element = element(self.program, &list.ty);
        // Finding the list can leave the function.
        let given = args.len().checked_sub(2).map(|n| &args[n]).filter(|a| self.program.owns(&a.ty) && !is_place(a));
        let waits = given.filter(|_| matches!(builtin, VecPush | VecSet) && !matches!(list.kind, ExprKind::Local(_)));
        if let Some(given) = waits {
            self.hold(*values.last()?, &given.ty);
        }
        let handle = self.eval(list)?;
        if waits.is_some() {
            self.scopes.pop();
        }
        let owned = holds_owners(self.program, &list.ty).then(|| match &list.ty {
            Type::Vec(t) | Type::Array(t, _) => (**t).clone(),
            _ => Type::Error,
        });
        match builtin {
            VecPush | VecSet => {
                let value = values.pop()?;
                let (function, operands) = if builtin == VecPush {
                    (RuntimeFn::VecPush(element), vec![handle, value, site])
                } else if let Element::Words(words) = element {
                    let dst = self.runtime(RuntimeFn::VecAddr(element), vec![handle, values[0], site], true)?;
                    if let Some(ty) = owned {
                        self.drop_addr(dst, &ty);
                    }
                    self.emit(Inst::Copy { dst, src: value, words });
                    return None;
                } else if let Some(ty) = owned {
                    let addr = self.runtime(RuntimeFn::VecAddr(element), vec![handle, values[0], site], true)?;
                    self.drop_addr(addr, &ty);
                    self.emit(Inst::Store { addr, offset: 0, value });
                    return None;
                } else {
                    (RuntimeFn::VecSet(element), vec![handle, values[0], value, site])
                };
                self.runtime(function, operands, false)
            }
            VecGet | VecPop => {
                let (function, args) = if builtin == VecGet {
                    (RuntimeFn::VecGet(element), vec![handle, values[0], site])
                } else {
                    (RuntimeFn::VecPop(element), vec![handle, site])
                };
                let dst = self.reg(reg_type(self.program, &e.ty));
                self.emit(Inst::Runtime { dst: Some(dst), function, args });
                Some(dst)
            }
            HeapReserve => self.runtime(RuntimeFn::HeapReserve, vec![handle, values[0], site], false),
            HeapClear if owned.is_some() => {
                let function = self.extra(Extra::Clear(list.ty.clone()));
                self.emit(Inst::Call { dst: None, function, args: vec![handle] });
                None
            }
            HeapClear => self.runtime(RuntimeFn::HeapClear, vec![handle], false),
            HeapCapacity => self.runtime(RuntimeFn::HeapCapacity, vec![handle], true),
            TextAppend => self.runtime(RuntimeFn::TextAppend, vec![handle, values[0], site], false),
            TextAppendText => self.runtime(RuntimeFn::TextAppendText, vec![handle, values[0], site], false),
            Append => {
                let function = match args[0].ty {
                    _ if values.len() == 2 => RuntimeFn::TextAppendFixed,
                    Type::Float => RuntimeFn::TextAppendFloat,
                    Type::Bool => RuntimeFn::TextAppendBool,
                    _ => RuntimeFn::TextAppendInt,
                };
                let mut operands = vec![handle];
                operands.extend(values);
                operands.push(site);
                self.runtime(function, operands, false)
            }
            TextEq => {
                let function = if args[0].ty == Type::Text { RuntimeFn::TextEqText } else { RuntimeFn::TextEq };
                self.runtime(function, vec![handle, values[0]], true)
            }
            _ => unreachable!(),
        }
    }

    fn control(&mut self, e: &hir::Expr, dst: Option<Reg>) {
        let dst = dst.filter(|_| !matches!(e.ty, Type::Unit));
        match &e.kind {
            ExprKind::Block(b) => self.block_into(b, dst),
            ExprKind::If { cond, then, otherwise } => {
                let Some(c) = self.eval(cond) else { return };
                let (yes, no) = self.branch(c);
                let done = self.block();
                self.current = yes;
                self.block_into(then, dst);
                self.terminate(Terminator::Jump(done));
                self.current = no;
                if let Some(other) = otherwise {
                    match dst {
                        Some(dst) => self.into(other, dst),
                        None => {
                            self.discard(other);
                        }
                    }
                }
                self.jump_to(done);
            }
            ExprKind::Match { scrutinee, arms } => self.match_expr(scrutinee, arms, dst),
            _ => {}
        }
    }

    fn match_expr(&mut self, scrutinee: &hir::Expr, arms: &[hir::Arm], dst: Option<Reg>) {
        let aggregate = self.program.is_aggregate(&scrutinee.ty);
        // What an arm does not take out of an owned value is freed at once.
        let owned = self.program.owns(&scrutinee.ty) && !is_place(scrutinee);
        let value = if aggregate && is_place(scrutinee) { Some(self.place(scrutinee)) } else { self.eval(scrutinee) };
        let Some(value) = value else { return };
        let tag = if aggregate && matches!(scrutinee.ty, Type::Enum(_)) { self.load(value, 0, RegType::I64) } else { value };
        let done = self.block();
        for arm in arms {
            let test = match &arm.pattern {
                Pattern::Any | Pattern::Bind(_) => None,
                Pattern::Int(v) => Some(self.int(*v)),
                Pattern::Bool(v) => Some(self.int(i64::from(*v))),
                Pattern::Str(s) => Some(self.string(s)),
                Pattern::Variant(t, _) => Some(self.int(*t as i64)),
            };
            let next = test.map(|expected| {
                let matched = match arm.pattern {
                    Pattern::Str(_) => self.runtime(RuntimeFn::StrEq, vec![tag, expected], true).unwrap_or(expected),
                    _ => self.binary(BinaryOp::EqI, tag, expected, RegType::I64, arm.body.span),
                };
                let (body, next) = self.branch(matched);
                self.current = body;
                next
            });
            let mut owners = Vec::new();
            match &arm.pattern {
                Pattern::Bind(local) if self.borrowed[*local] => self.homes[*local] = Home::Pointer(value),
                Pattern::Bind(local) => {
                    owners.extend(self.owned[*local].then_some(Owner::Local(*local)));
                    let at = self.local_addr(*local);
                    if aggregate {
                        let words = self.program.words(&scrutinee.ty);
                        self.emit(Inst::Copy { dst: at, src: value, words });
                    } else {
                        self.emit(Inst::Store { addr: at, offset: 0, value });
                    }
                }
                Pattern::Variant(tag, binds) => {
                    if let (true, Type::Enum(id)) = (owned, &scrutinee.ty) {
                        for (ty, offset) in &self.program.enums[*id].variants[*tag].fields {
                            if self.program.owns(ty) && !binds.iter().any(|b| b.0 == *offset) {
                                let words = self.program.words(ty);
                                let own = self.temp(words);
                                let src = self.offset(value, *offset);
                                self.emit(Inst::Copy { dst: own, src, words });
                                self.drop_addr(own, ty);
                            }
                        }
                    }
                    for &(offset, local) in binds {
                        let src = self.offset(value, offset);
                        if self.borrowed[local] {
                            self.homes[local] = Home::Pointer(src);
                            continue;
                        }
                        owners.extend(self.owned[local].then_some(Owner::Local(local)));
                        let at = self.local_addr(local);
                        // The local's type is that of the payload field.
                        let words = self.local_words(local);
                        self.emit(Inst::Copy { dst: at, src, words });
                    }
                }
                _ if owned && aggregate => self.drop_addr(value, &scrutinee.ty),
                _ => {}
            }
            self.scopes.push(owners);
            match dst {
                Some(dst) => self.into(&arm.body, dst),
                None => {
                    self.discard(&arm.body);
                }
            }
            self.drop_scopes(self.scopes.len() - 1);
            self.scopes.pop();
            self.terminate(Terminator::Jump(done));
            // Exhaustiveness guarantees that nothing falls past the last arm.
            self.current = match next {
                Some(next) => next,
                None => self.block(),
            };
        }
        self.terminate(Terminator::Unreachable);
        self.current = done;
    }

    fn local_words(&self, local: usize) -> u32 {
        match self.homes[local] {
            Home::Slot(s) => self.out.slots[s as usize],
            Home::Pointer(_) => 1,
        }
    }

    fn try_expr(&mut self, e: &hir::Expr, dst: Option<Reg>) -> Option<Reg> {
        let ExprKind::Try { value, ok_tag, err_tag, ret_enum, ret_err_tag } = &e.kind else { return None };
        let source = self.eval(value)?;
        let tag = self.load(source, 0, RegType::I64);
        let expected = self.int(*ok_tag as i64);
        let is_ok = self.binary(BinaryOp::EqI, tag, expected, RegType::I64, e.span);
        let (ok, failed) = self.branch(is_ok);
        let Type::Enum(source_enum) = value.ty else { return None };

        self.current = failed;
        let (err_ty, from) = self.program.enums[source_enum].variants[*err_tag].fields[0].clone();
        let to = self.program.enums[*ret_enum].variants[*ret_err_tag].fields[0].1;
        // A part of another result may be there, so free that first.
        self.exit_scopes(0);
        if let Some(out) = self.result_pointer {
            let new_tag = self.int(*ret_err_tag as i64);
            self.emit(Inst::Store { addr: out, offset: 0, value: new_tag });
            let src = self.offset(source, from);
            let dst = self.offset(out, to);
            let words = self.program.words(&err_ty);
            self.emit(Inst::Copy { dst, src, words });
        }
        self.terminate(Terminator::Return(None));

        self.current = ok;
        let offset = self.program.enums[source_enum].variants[*ok_tag].fields[0].1;
        match dst {
            Some(dst) => {
                let src = self.offset(source, offset);
                let words = self.program.words(&e.ty);
                self.emit(Inst::Copy { dst, src, words });
                None
            }
            None => Some(self.load(source, offset, reg_type(self.program, &e.ty))),
        }
    }
}

/// Whether a value stays where it is when it is read.
fn is_place(e: &hir::Expr) -> bool {
    match &e.kind {
        ExprKind::Local(_) => true,
        ExprKind::Field(base, _) | ExprKind::Index(base, _) => is_place(base),
        _ => false,
    }
}

fn body_span(b: &hir::Block) -> Span {
    b.stmts
        .iter()
        .find_map(|s| match s {
            Stmt::Expr(e) | Stmt::Let(_, e) | Stmt::Assign { value: e, .. } => Some(e.span),
            _ => None,
        })
        .unwrap_or_default()
}

fn arithmetic(op: BinOp, ty: RegType) -> BinaryOp {
    let float = ty == RegType::F64;
    match op {
        BinOp::Add if float => BinaryOp::AddF,
        BinOp::Add => BinaryOp::AddI,
        BinOp::Sub if float => BinaryOp::SubF,
        BinOp::Sub => BinaryOp::SubI,
        BinOp::Mul if float => BinaryOp::MulF,
        BinOp::Mul => BinaryOp::MulI,
        BinOp::Div if float => BinaryOp::DivF,
        BinOp::Div => BinaryOp::DivI,
        BinOp::BitAnd => BinaryOp::BitAndI,
        BinOp::BitOr => BinaryOp::BitOrI,
        BinOp::BitXor => BinaryOp::BitXorI,
        BinOp::Shl => BinaryOp::ShlI,
        BinOp::Shr => BinaryOp::ShrI,
        _ => BinaryOp::RemI,
    }
}

fn comparison(op: BinOp, ty: RegType) -> BinaryOp {
    let float = ty == RegType::F64;
    match op {
        BinOp::Eq if float => BinaryOp::EqF,
        BinOp::Eq => BinaryOp::EqI,
        BinOp::Ne if float => BinaryOp::NeF,
        BinOp::Ne => BinaryOp::NeI,
        BinOp::Lt if float => BinaryOp::LtF,
        BinOp::Lt => BinaryOp::LtI,
        BinOp::Le if float => BinaryOp::LeF,
        BinOp::Le => BinaryOp::LeI,
        BinOp::Gt if float => BinaryOp::GtF,
        BinOp::Gt => BinaryOp::GtI,
        _ if float => BinaryOp::GeF,
        _ => BinaryOp::GeI,
    }
}
