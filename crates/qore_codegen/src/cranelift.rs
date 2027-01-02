//! Cranelift backend.

use crate::{inline, slots, steady, Backend};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    self as clif, types, AbiParam, InstBuilder, MemFlagsData, Signature, StackSlotData, StackSlotKind, TrapCode, Value,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{default_libcall_names, DataDescription, DataId, FuncId, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};
use qore_ir::{BinaryOp, Element, Inst, Kind, RegType, RuntimeFn, Scalar, Terminator, UnaryOp};

#[derive(Default)]
pub struct CraneliftBackend;

pub(crate) const MAX_FRAME_BYTES: u64 = 4 * 1024 * 1024;

/// Keep in step with `qore_trap` in the runtime.
#[derive(Clone, Copy)]
pub(crate) enum Check {
    Overflow = 0,
    DivideByZero = 1,
    Bounds = 2,
    FloatRange = 3,
    ShiftRange = 4,
    VectorBounds = 5,
    EmptyPop = 6,
}

/// Header offsets of `qore_heap` in the runtime, which asserts them.
mod heap {
    pub const LEN: i32 = 0;
    pub const CAPACITY: i32 = 8;
    pub const DATA: i32 = 24;
}

/// Alias region of heap headers. Qore never exposes their addresses, so no
/// other write can change a length or a buffer pointer. Elements have no region
/// of their own, because `&mut list[i]` is an ordinary address.
const HEADER_REGION: u32 = 1;
/// Alias region of the places that hold an owner of a list or text.
const OWNER_REGION: u32 = 2;

fn clif_type(t: RegType) -> types::Type {
    match t {
        RegType::I64 | RegType::Heap => types::I64,
        RegType::F64 => types::F64,
    }
}

/// Bytes from one vector element to the next. An empty struct still takes
/// space, so that a length never outgrows its buffer.
pub(crate) fn width(element: Element) -> u32 {
    match element {
        Element::Byte => 1,
        Element::Word => 8,
        Element::Words(n) => n.max(1) * 8,
    }
}

struct Runtime {
    print_int: FuncId,
    print_float: FuncId,
    print_bool: FuncId,
    print_str: FuncId,
    str_eq: FuncId,
    print_fixed: FuncId,
    panic: FuncId,
    panic_text: FuncId,
    /// Indexed by `Scalar`.
    notes: [FuncId; 5],
    trap: FuncId,
    copy: FuncId,
    fill: FuncId,
    vec_new: FuncId,
    heap_drop: FuncId,
    heap_clone: FuncId,
    heap_bytes: FuncId,
    heap_reserve: FuncId,
    vec_grow: FuncId,
    text_new: FuncId,
    text_append: FuncId,
    text_append_text: FuncId,
    text_append_int: FuncId,
    text_append_float: FuncId,
    text_append_bool: FuncId,
    text_append_fixed: FuncId,
    text_eq: FuncId,
    text_eq_text: FuncId,
    print_text: FuncId,
    test_index: FuncId,
    /// Only in programs with tasks. Microsoft's linker wants every imported name, used or not.
    tasks: Option<Tasks>,
}

struct Tasks {
    new: FuncId,
    start: FuncId,
    wait: FuncId,
    free: FuncId,
    done: FuncId,
}

fn signature(module: &ObjectModule, params: &[types::Type], ret: Option<types::Type>) -> Signature {
    let mut s = module.make_signature();
    s.params.extend(params.iter().map(|&t| AbiParam::new(t)));
    s.returns.extend(ret.map(AbiParam::new));
    s
}

fn err(e: impl std::fmt::Display) -> String {
    format!("code generation failed: {e}")
}

impl Backend for CraneliftBackend {
    fn emit_object(&self, ir: &qore_ir::Module) -> Result<Vec<u8>, String> {
        let mut flags = settings::builder();
        for (name, value) in [
            ("opt_level", "speed"),
            ("is_pic", "true"),
            // Large frames must touch every page so overflow hits the guard page.
            ("enable_probestack", "true"),
            ("probestack_strategy", "inline"),
        ] {
            flags.set(name, value).map_err(err)?;
        }
        let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
            .map_err(err)?
            .finish(settings::Flags::new(flags))
            .map_err(err)?;
        let builder = ObjectBuilder::new(isa, "qore", default_libcall_names()).map_err(err)?;
        let mut module = ObjectModule::new(builder);

        let i = types::I64;
        let mut import = |name: &str, params: &[types::Type], ret: Option<types::Type>| {
            let s = signature(&module, params, ret);
            module.declare_function(name, Linkage::Import, &s).map_err(err)
        };
        let runtime = Runtime {
            print_int: import("qore_print_int", &[i, i], None)?,
            print_float: import("qore_print_float", &[types::F64, i], None)?,
            print_bool: import("qore_print_bool", &[i, i], None)?,
            print_str: import("qore_print_str", &[i, i], None)?,
            str_eq: import("qore_str_eq", &[i, i], Some(i))?,
            print_fixed: import("qore_print_fixed", &[types::F64, i], None)?,
            panic: import("qore_panic", &[i, i], None)?,
            panic_text: import("qore_panic_text", &[i, i], None)?,
            notes: {
                debug_assert!(Scalar::Int as usize == 0 && Scalar::Text as usize == 4);
                [
                    import("qore_note_int", &[i, i], None)?,
                    import("qore_note_float", &[types::F64, i], None)?,
                    import("qore_note_bool", &[i, i], None)?,
                    import("qore_note_str", &[i, i], None)?,
                    import("qore_note_text", &[i, i], None)?,
                ]
            },
            trap: import("qore_trap", &[i, i], None)?,
            copy: import("qore_copy", &[i, i, i], None)?,
            fill: import("qore_fill", &[i, i, i], None)?,
            vec_new: import("qore_vec_new", &[i, i], Some(i))?,
            heap_drop: import("qore_heap_drop", &[i], None)?,
            heap_clone: import("qore_heap_clone", &[i, i], Some(i))?,
            heap_bytes: import("qore_heap_bytes", &[], Some(i))?,
            heap_reserve: import("qore_heap_reserve", &[i, i, i], None)?,
            vec_grow: import("qore_vec_grow", &[i, i], None)?,
            text_new: import("qore_text_new", &[i, i], Some(i))?,
            text_append: import("qore_text_append", &[i, i, i], None)?,
            text_append_text: import("qore_text_append_text", &[i, i, i], None)?,
            text_append_int: import("qore_text_append_int", &[i, i, i], None)?,
            text_append_float: import("qore_text_append_float", &[i, types::F64, i], None)?,
            text_append_bool: import("qore_text_append_bool", &[i, i, i], None)?,
            text_append_fixed: import("qore_text_append_fixed", &[i, types::F64, i, i], None)?,
            text_eq: import("qore_text_eq", &[i, i], Some(i))?,
            text_eq_text: import("qore_text_eq_text", &[i, i], Some(i))?,
            print_text: import("qore_print_text", &[i, i], None)?,
            test_index: import("qore_test_index", &[], Some(i))?,
            tasks: if crate::uses_tasks(ir) {
                Some(Tasks {
                    new: import("qore_task_new", &[i, i], Some(i))?,
                    start: import("qore_task_start", &[i, i, i], Some(i))?,
                    wait: import("qore_task_wait", &[i, i], Some(i))?,
                    free: import("qore_task_free", &[i], None)?,
                    done: import("qore_task_done", &[i], Some(i))?,
                })
            } else {
                None
            },
        };

        let mut strings = Vec::new();
        for (n, s) in ir.strings.iter().enumerate() {
            let id = module.declare_data(&format!("qore.str.{n}"), Linkage::Local, false, false).map_err(err)?;
            let mut data = DataDescription::new();
            let mut bytes = (s.len() as u64).to_le_bytes().to_vec();
            bytes.extend_from_slice(s.as_bytes());
            data.define(bytes.into_boxed_slice());
            data.set_align(8);
            module.define_data(id, &data).map_err(err)?;
            strings.push(id);
        }

        let mut functions = Vec::new();
        for (n, f) in ir.functions.iter().enumerate() {
            let params: Vec<_> = f.params.iter().map(|&t| clif_type(t)).collect();
            let s = signature(&module, &params, f.ret.map(clif_type));
            // The index keeps names unique and clear of runtime symbols.
            let name = format!("qore.fn{n}.{}", f.name.replace("::", "."));
            functions.push(module.declare_function(&name, Linkage::Local, &s).map_err(err)?);
        }

        let mut bodies = Vec::with_capacity(ir.functions.len());
        let mut context = module.make_context();
        let mut builder_context = FunctionBuilderContext::new();
        for (f, lists) in ir.functions.iter().zip(steady::analyze(&ir.functions)) {
            let params: Vec<_> = f.params.iter().map(|&t| clif_type(t)).collect();
            context.func.signature = signature(&module, &params, f.ret.map(clif_type));
            let builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
            Translator {
                module: &mut module,
                builder,
                ir: f,
                runtime: &runtime,
                functions: &functions,
                strings: &strings,
                regs: vec![None; f.regs.len()],
                slots: Vec::new(),
                slot_plan: slots::analyze(f),
                constant_ints: constant_ints(f),
                headers: vec![None; f.params.len()],
                lists,
                nested_owners: ir.nested_owners,
            }
            .run()?;
            bodies.push(std::mem::replace(&mut context.func, clif::Function::new()));
            module.clear_context(&mut context);
        }
        inline::small_calls(&mut bodies, &functions).map_err(err)?;
        for ((f, &id), body) in ir.functions.iter().zip(&functions).zip(bodies) {
            context.func = body;
            module.define_function(id, &mut context).map_err(|e| format!("code generation failed in `{}`: {e:?}", f.name))?;
            module.clear_context(&mut context);
        }

        // `qore_main`, called by the runtime's `main`.
        let entry_signature = signature(&module, &[], Some(types::I64));
        let entry = module.declare_function("qore_main", Linkage::Export, &entry_signature).map_err(err)?;
        context.func.signature = entry_signature;
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let block = builder.create_block();
        builder.switch_to_block(block);
        let main = module.declare_func_in_func(functions[ir.main], builder.func);
        let call = builder.ins().call(main, &[]);
        let status = match builder.inst_results(call).first() {
            Some(&v) => v,
            None => builder.ins().iconst(types::I64, 0),
        };
        builder.ins().return_(&[status]);
        builder.seal_all_blocks();
        builder.finalize(module.target_config());
        module.define_function(entry, &mut context).map_err(err)?;

        module.finish().emit().map_err(err)
    }
}

#[derive(Clone, Copy)]
enum LocalStorage {
    Stack(clif::StackSlot),
    Ssa(Variable),
}

struct Translator<'a, 'b> {
    module: &'a mut ObjectModule,
    builder: FunctionBuilder<'b>,
    ir: &'a qore_ir::Function,
    runtime: &'a Runtime,
    functions: &'a [FuncId],
    strings: &'a [DataId],
    regs: Vec<Option<Value>>,
    slots: Vec<LocalStorage>,
    slot_plan: slots::Plan,
    constant_ints: Vec<Option<i64>>,
    /// Parameter of the steady list that a register owns.
    lists: Vec<Option<u32>>,
    /// The list behind each parameter, if it is steady.
    headers: Vec<Option<List>>,
    /// Whether copies of structs and elements move owners. They name no
    /// region, so then owners cannot have one of their own.
    nested_owners: bool,
}

/// A list and what is known about it, or must be read from its header.
#[derive(Clone, Copy)]
struct List {
    owner: Value,
    len: Option<Value>,
    data: Option<Value>,
}

/// IR registers are single-assignment. Do not add a dynamic-width guard to
/// literal divisors: the backend can strength-reduce constants directly.
pub(crate) fn constant_ints(f: &qore_ir::Function) -> Vec<Option<i64>> {
    let mut constants = vec![None; f.regs.len()];
    for block in &f.blocks {
        for inst in &block.insts {
            if let Inst::ConstInt { dst, value } = *inst {
                constants[dst as usize] = Some(value);
            }
        }
    }
    constants
}

/// The divisor, if it is 2^k - 1 with k >= 31, which needs no division.
pub(crate) fn mersenne_mask(divisor: i64) -> Option<i64> {
    (divisor >= i64::from(i32::MAX) && (divisor as u64 + 1).is_power_of_two()).then_some(divisor)
}

/// Blocks reachable from the entry, in reverse postorder, so that every
/// register definition is translated before its uses.
fn reverse_postorder(f: &qore_ir::Function) -> Vec<usize> {
    let successors = |b: usize| match f.blocks[b].terminator {
        Terminator::Jump(t) => vec![t as usize],
        Terminator::Branch { then, otherwise, .. } => vec![then as usize, otherwise as usize],
        _ => Vec::new(),
    };
    let mut seen = vec![false; f.blocks.len()];
    let mut order = Vec::new();
    let mut stack = vec![(0, successors(0))];
    seen[0] = true;
    while let Some((block, pending)) = stack.last_mut() {
        match pending.pop() {
            Some(next) if !seen[next] => {
                seen[next] = true;
                stack.push((next, successors(next)));
            }
            Some(_) => {}
            None => {
                order.push(*block);
                stack.pop();
            }
        }
    }
    order.reverse();
    order
}

impl Translator<'_, '_> {
    fn get(&self, r: u32) -> Result<Value, String> {
        self.regs[r as usize].ok_or_else(|| format!("internal error: register {r} used before definition in `{}`", self.ir.name))
    }

    fn run(mut self) -> Result<(), String> {
        let frame: u64 = self.ir.slots.iter().map(|&w| u64::from(w.max(1)) * 8).sum();
        if frame > MAX_FRAME_BYTES {
            return Err(format!("`{}` needs a {frame}-byte stack frame; the limit is {MAX_FRAME_BYTES}", self.ir.name));
        }
        for (index, &words) in self.ir.slots.iter().enumerate() {
            let storage = if let Some(ty) = self.slot_plan.types[index] {
                LocalStorage::Ssa(self.builder.declare_var(clif_type(ty)))
            } else {
                let size = words.max(1) * 8;
                LocalStorage::Stack(self.builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, 3)))
            };
            self.slots.push(storage);
        }
        let order = reverse_postorder(self.ir);
        let blocks: Vec<clif::Block> = self.ir.blocks.iter().map(|_| self.builder.create_block()).collect();
        self.builder.append_block_params_for_function_params(blocks[0]);
        for (i, &v) in self.builder.block_params(blocks[0]).iter().enumerate() {
            self.regs[i] = Some(v);
        }
        let ir = self.ir;
        for &n in &order {
            self.builder.switch_to_block(blocks[n]);
            if n == 0 {
                self.read_steady_lists();
            }
            for inst in &ir.blocks[n].insts {
                self.inst(inst)?;
            }
            match ir.blocks[n].terminator {
                Terminator::Jump(t) => {
                    self.builder.ins().jump(blocks[t as usize], &[]);
                }
                Terminator::Branch { cond, then, otherwise } => {
                    let c = self.get(cond)?;
                    self.builder.ins().brif(c, blocks[then as usize], &[], blocks[otherwise as usize], &[]);
                }
                Terminator::Return(v) => {
                    let values = match v {
                        Some(v) => vec![self.get(v)?],
                        // A path that the front end proved cannot be taken.
                        None if ir.ret.is_some() => {
                            self.builder.ins().trap(TrapCode::unwrap_user(1));
                            continue;
                        }
                        None => Vec::new(),
                    };
                    self.builder.ins().return_(&values);
                }
                Terminator::Unreachable => {
                    self.builder.ins().trap(TrapCode::unwrap_user(1));
                }
            }
        }
        self.builder.seal_all_blocks();
        let config = self.module.target_config();
        self.builder.finalize(config);
        Ok(())
    }

    fn read_steady_lists(&mut self) {
        for p in 0..self.headers.len() {
            if self.lists.contains(&Some(p as u32)) {
                let address = self.regs[p].expect("a parameter has a value");
                let flags = self.owner();
                let owner = self.builder.ins().load(types::I64, flags, address, 0);
                let header = self.header();
                let len = self.builder.ins().load(types::I64, header, owner, heap::LEN);
                let data = self.builder.ins().load(types::I64, header, owner, heap::DATA);
                self.headers[p] = Some(List { owner, len: Some(len), data: Some(data) });
            }
        }
    }

    fn tasks(&self) -> &Tasks {
        self.runtime.tasks.as_ref().expect("a program with tasks imports them")
    }

    fn call(&mut self, id: FuncId, args: &[Value]) -> Option<Value> {
        let f = self.module.declare_func_in_func(id, self.builder.func);
        let call = self.builder.ins().call(f, args);
        self.builder.inst_results(call).first().copied()
    }

    fn string(&mut self, index: usize) -> Value {
        let data = self.module.declare_data_in_func(self.strings[index], self.builder.func);
        self.builder.ins().symbol_value(types::I64, data)
    }

    fn int(&mut self, v: i64) -> Value {
        self.builder.ins().iconst(types::I64, v)
    }

    /// Panic at `site` when `failed` is non-zero.
    fn check(&mut self, failed: Value, check: Check, site: usize) {
        self.check_at(failed, check, |t| t.string(site));
    }

    fn check_at(&mut self, failed: Value, check: Check, site: impl FnOnce(&mut Self) -> Value) {
        let bad = self.builder.create_block();
        let good = self.builder.create_block();
        self.builder.set_cold_block(bad);
        self.builder.ins().brif(failed, bad, &[], good, &[]);
        self.builder.switch_to_block(bad);
        let code = self.int(check as i64);
        let location = site(self);
        self.call(self.runtime.trap, &[code, location]);
        self.builder.ins().trap(TrapCode::unwrap_user(1));
        self.builder.switch_to_block(good);
    }

    fn address(&mut self, base: Value, words: u32) -> Value {
        self.builder.ins().iadd_imm_u(base, i64::from(words) * 8)
    }

    fn region(&mut self, user_id: u32, description: &'static str) -> MemFlagsData {
        let data = clif::AliasRegionData { user_id, description: description.into() };
        MemFlagsData::trusted().with_alias_region(Some(self.builder.func.dfg.alias_regions.insert(data)))
    }

    fn header(&mut self) -> MemFlagsData {
        self.region(HEADER_REGION, "heap header")
    }

    fn owner(&mut self) -> MemFlagsData {
        if self.nested_owners {
            return MemFlagsData::trusted();
        }
        self.region(OWNER_REGION, "heap owner")
    }

    /// Flags to load or store the value of register `r`.
    fn memory(&mut self, r: u32) -> MemFlagsData {
        match self.ir.regs[r as usize] {
            RegType::Heap => self.owner(),
            _ => MemFlagsData::trusted(),
        }
    }

    /// Address of vector element `index`, which the caller has checked.
    fn element(&mut self, list: List, index: Value, element: Element) -> Value {
        let header = self.header();
        let data = list.data.unwrap_or_else(|| self.builder.ins().load(types::I64, header, list.owner, heap::DATA));
        let offset = match element {
            Element::Byte => index,
            Element::Word => self.builder.ins().ishl_imm_u(index, 3),
            Element::Words(_) => {
                let width = self.int(i64::from(width(element)));
                self.builder.ins().imul(index, width)
            }
        };
        self.builder.ins().iadd(data, offset)
    }

    fn load_element(&mut self, at: Value, element: Element, ty: types::Type) -> Value {
        let flags = MemFlagsData::trusted();
        match element {
            Element::Byte => self.builder.ins().uload8(types::I64, flags, at, 0),
            Element::Word => self.builder.ins().load(ty, flags, at, 0),
            Element::Words(_) => at,
        }
    }

    fn store_element(&mut self, value: Value, at: Value, element: Element) {
        let flags = MemFlagsData::trusted();
        match element {
            Element::Byte => {
                self.builder.ins().istore8(flags, value, at, 0);
            }
            Element::Word => {
                self.builder.ins().store(flags, value, at, 0);
            }
            Element::Words(words) => self.copy(at, value, words),
        }
    }

    /// Heap operations compiled inline. Only growth calls the runtime.
    fn heap_access(&mut self, function: RuntimeFn, list: List, args: &[Value], ty: types::Type) -> Option<Value> {
        let header = self.header();
        let vector = list.owner;
        if function == RuntimeFn::HeapCapacity {
            return Some(self.builder.ins().load(types::I64, header, vector, heap::CAPACITY));
        }
        if function == RuntimeFn::HeapClear {
            let zero = self.int(0);
            self.builder.ins().store(header, zero, vector, heap::LEN);
            return None;
        }
        let len = list.len.unwrap_or_else(|| self.builder.ins().load(types::I64, header, vector, heap::LEN));
        match function {
            RuntimeFn::HeapLen => Some(len),
            RuntimeFn::VecAddr(element) | RuntimeFn::VecGet(element) | RuntimeFn::VecSet(element) => {
                let index = args[1];
                let site = args[args.len() - 1];
                // Unsigned comparison also rejects negative indexes.
                let outside = self.builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, index, len);
                self.check_at(outside, Check::VectorBounds, |_| site);
                let at = self.element(list, index, element);
                if matches!(function, RuntimeFn::VecAddr(_)) {
                    return Some(at);
                }
                if args.len() == 3 {
                    return Some(self.load_element(at, element, ty));
                }
                self.store_element(args[2], at, element);
                None
            }
            RuntimeFn::VecPush(element) => {
                let capacity = self.builder.ins().load(types::I64, header, vector, heap::CAPACITY);
                let full = self.builder.ins().icmp(IntCC::Equal, len, capacity);
                let grow = self.builder.create_block();
                let store = self.builder.create_block();
                self.builder.set_cold_block(grow);
                self.builder.ins().brif(full, grow, &[], store, &[]);
                self.builder.switch_to_block(grow);
                self.call(self.runtime.vec_grow, &[vector, args[2]]);
                self.builder.ins().jump(store, &[]);
                self.builder.switch_to_block(store);
                let at = self.element(list, len, element);
                self.store_element(args[1], at, element);
                let next = self.builder.ins().iadd_imm_u(len, 1);
                self.builder.ins().store(header, next, vector, heap::LEN);
                None
            }
            RuntimeFn::VecPop(element) => {
                let empty = self.builder.ins().icmp_imm_s(IntCC::Equal, len, 0);
                self.check_at(empty, Check::EmptyPop, |_| args[1]);
                let last = self.builder.ins().iadd_imm_s(len, -1);
                self.builder.ins().store(header, last, vector, heap::LEN);
                let at = self.element(list, last, element);
                Some(self.load_element(at, element, ty))
            }
            _ => unreachable!("not a heap access"),
        }
    }

    fn promoted(&self, addr: u32) -> Option<Variable> {
        let slot = self.slot_plan.addresses[addr as usize]?;
        match self.slots[slot] {
            LocalStorage::Ssa(var) => Some(var),
            LocalStorage::Stack(_) => None,
        }
    }

    fn copy(&mut self, dst: Value, src: Value, words: u32) {
        let flags = MemFlagsData::trusted();
        if words <= 8 {
            // Load everything first in case the ranges overlap.
            let values: Vec<Value> = (0..words)
                .map(|w| {
                    let at = self.address(src, w);
                    self.builder.ins().load(types::I64, flags, at, 0)
                })
                .collect();
            for (w, v) in (0..words).zip(values) {
                let at = self.address(dst, w);
                self.builder.ins().store(flags, v, at, 0);
            }
        } else {
            let n = self.int(i64::from(words));
            self.call(self.runtime.copy, &[dst, src, n]);
        }
    }

    fn inst(&mut self, inst: &Inst) -> Result<(), String> {
        match *inst {
            Inst::ConstInt { dst, value } => self.regs[dst as usize] = Some(self.int(value)),
            Inst::ConstFloat { dst, value } => self.regs[dst as usize] = Some(self.builder.ins().f64const(value)),
            Inst::ConstStr { dst, index } => self.regs[dst as usize] = Some(self.string(index)),
            Inst::SlotAddr { dst, slot } => {
                if let LocalStorage::Stack(slot) = self.slots[slot as usize] {
                    self.regs[dst as usize] = Some(self.builder.ins().stack_addr(types::I64, slot, 0));
                }
                // A promoted address is never materialized. The analysis
                // proved only direct loads/stores can reference it.
            }
            Inst::Offset { dst, base, words } => {
                let base = self.get(base)?;
                self.regs[dst as usize] = Some(self.address(base, words));
            }
            Inst::ElemAddr { dst, base, index, len, elem_words, site } => {
                let base = self.get(base)?;
                let index = self.get(index)?;
                let length = self.int(i64::from(len));
                // Unsigned comparison also rejects negative indexes.
                let outside = self.builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, index, length);
                self.check(outside, Check::Bounds, site);
                let scale = self.int(i64::from(elem_words) * 8);
                let offset = self.builder.ins().imul(index, scale);
                self.regs[dst as usize] = Some(self.builder.ins().iadd(base, offset));
            }
            Inst::Load { dst, .. } if self.lists[dst as usize].is_some() => {
                let list = self.lists[dst as usize].and_then(|p| self.headers[p as usize]);
                self.regs[dst as usize] = list.map(|l| l.owner);
            }
            Inst::Load { dst, addr, offset } => {
                let result = if let Some(var) = self.promoted(addr) {
                    debug_assert_eq!(offset, 0);
                    self.builder.use_var(var)
                } else {
                    let addr = self.get(addr)?;
                    let at = self.address(addr, offset);
                    let ty = clif_type(self.ir.regs[dst as usize]);
                    let flags = self.memory(dst);
                    self.builder.ins().load(ty, flags, at, 0)
                };
                self.regs[dst as usize] = Some(result);
            }
            Inst::Store { addr, offset, value } => {
                let flags = self.memory(value);
                let value = self.get(value)?;
                if let Some(var) = self.promoted(addr) {
                    debug_assert_eq!(offset, 0);
                    self.builder.def_var(var, value);
                } else {
                    let addr = self.get(addr)?;
                    let at = self.address(addr, offset);
                    self.builder.ins().store(flags, value, at, 0);
                }
            }
            Inst::Copy { dst, src, words } => {
                let dst = self.get(dst)?;
                let src = self.get(src)?;
                self.copy(dst, src, words);
            }
            Inst::Fill { dst, value, count } => {
                let dst = self.get(dst)?;
                let mut value_bits = self.get(value)?;
                if self.ir.regs[value as usize] == RegType::F64 {
                    value_bits = self.builder.ins().bitcast(types::I64, MemFlagsData::new(), value_bits);
                }
                if count <= 8 {
                    for word in 0..count {
                        let at = self.address(dst, word);
                        self.builder.ins().store(MemFlagsData::trusted(), value_bits, at, 0);
                    }
                    return Ok(());
                }
                let n = self.int(i64::from(count));
                self.call(self.runtime.fill, &[dst, value_bits, n]);
            }
            Inst::Binary { dst, op, lhs, rhs, site } => {
                let a = self.get(lhs)?;
                let b = self.get(rhs)?;
                let constant = self.constant_ints[rhs as usize];
                self.regs[dst as usize] = Some(self.binary(op, a, b, site, constant));
            }
            Inst::Unary { dst, op, src, site } => {
                let v = self.get(src)?;
                let result = match op {
                    UnaryOp::NegI => {
                        let min = self.int(i64::MIN);
                        let overflow = self.builder.ins().icmp(IntCC::Equal, v, min);
                        self.check(overflow, Check::Overflow, site);
                        self.builder.ins().ineg(v)
                    }
                    UnaryOp::NegF => self.builder.ins().fneg(v),
                    UnaryOp::Not => {
                        let one = self.int(1);
                        self.builder.ins().bxor(v, one)
                    }
                    UnaryOp::BitNot => {
                        let mask = self.int(-1);
                        self.builder.ins().bxor(v, mask)
                    }
                    UnaryOp::SqrtF => self.builder.ins().sqrt(v),
                    UnaryOp::IntToFloat => self.builder.ins().fcvt_from_sint(types::F64, v),
                    UnaryOp::FloatToInt => {
                        let low = self.builder.ins().f64const(-9_223_372_036_854_775_808.0);
                        let high = self.builder.ins().f64const(9_223_372_036_854_775_808.0);
                        // Unordered comparisons are true for NaN.
                        let below = self.builder.ins().fcmp(FloatCC::UnorderedOrLessThan, v, low);
                        let above = self.builder.ins().fcmp(FloatCC::UnorderedOrGreaterThanOrEqual, v, high);
                        let bad = self.builder.ins().bor(below, above);
                        self.check(bad, Check::FloatRange, site);
                        self.builder.ins().fcvt_to_sint(types::I64, v)
                    }
                };
                self.regs[dst as usize] = Some(result);
            }
            Inst::Call { dst, function, ref args } => {
                let args = args.iter().map(|&a| self.get(a)).collect::<Result<Vec<_>, _>>()?;
                let result = self.call(self.functions[function], &args);
                if let Some(dst) = dst {
                    self.regs[dst as usize] = result;
                }
            }
            Inst::Runtime { dst, function, ref args } => {
                let list = args.first().and_then(|&r| self.lists[r as usize]).and_then(|p| self.headers[p as usize]);
                let args = args.iter().map(|&a| self.get(a)).collect::<Result<Vec<_>, _>>()?;
                let id = match function {
                    RuntimeFn::HeapLen
                    | RuntimeFn::HeapCapacity
                    | RuntimeFn::HeapClear
                    | RuntimeFn::VecPush(_)
                    | RuntimeFn::VecAddr(_)
                    | RuntimeFn::VecGet(_)
                    | RuntimeFn::VecSet(_)
                    | RuntimeFn::VecPop(_) => {
                        let ty = dst.map_or(types::I64, |r| clif_type(self.ir.regs[r as usize]));
                        let list = list.unwrap_or(List { owner: args[0], len: None, data: None });
                        let result = self.heap_access(function, list, &args, ty);
                        if let Some(dst) = dst {
                            self.regs[dst as usize] = result;
                        }
                        return Ok(());
                    }
                    RuntimeFn::PrintInt => self.runtime.print_int,
                    RuntimeFn::PrintFloat => self.runtime.print_float,
                    RuntimeFn::PrintBool => self.runtime.print_bool,
                    RuntimeFn::PrintStr => self.runtime.print_str,
                    RuntimeFn::PrintFixed => self.runtime.print_fixed,
                    RuntimeFn::StrEq => self.runtime.str_eq,
                    RuntimeFn::Panic => self.runtime.panic,
                    RuntimeFn::PanicText => self.runtime.panic_text,
                    RuntimeFn::Note(kind) => self.runtime.notes[kind as usize],
                    RuntimeFn::VecNew(element) => {
                        let width = self.int(i64::from(width(element)));
                        self.regs[dst.expect("a new vector is a value") as usize] = self.call(self.runtime.vec_new, &[width, args[0]]);
                        return Ok(());
                    }
                    RuntimeFn::HeapDrop => self.runtime.heap_drop,
                    RuntimeFn::HeapClone => self.runtime.heap_clone,
                    RuntimeFn::HeapBytes => self.runtime.heap_bytes,
                    RuntimeFn::HeapReserve => self.runtime.heap_reserve,
                    RuntimeFn::TextNew => self.runtime.text_new,
                    RuntimeFn::TextAppend => self.runtime.text_append,
                    RuntimeFn::TextAppendText => self.runtime.text_append_text,
                    RuntimeFn::TextAppendInt => self.runtime.text_append_int,
                    RuntimeFn::TextAppendFloat => self.runtime.text_append_float,
                    RuntimeFn::TextAppendBool => self.runtime.text_append_bool,
                    RuntimeFn::TextAppendFixed => self.runtime.text_append_fixed,
                    RuntimeFn::TextEq => self.runtime.text_eq,
                    RuntimeFn::TextEqText => self.runtime.text_eq_text,
                    RuntimeFn::PrintText => self.runtime.print_text,
                    RuntimeFn::TestIndex => self.runtime.test_index,
                    RuntimeFn::TaskNew => self.tasks().new,
                    RuntimeFn::TaskWait => self.tasks().wait,
                    RuntimeFn::TaskFree => self.tasks().free,
                    RuntimeFn::TaskDone => self.tasks().done,
                    RuntimeFn::TaskStart(entry) => {
                        let entry = self.module.declare_func_in_func(self.functions[entry], self.builder.func);
                        let entry = self.builder.ins().func_addr(types::I64, entry);
                        let result = self.call(self.tasks().start, &[entry, args[0], args[1]]);
                        if let Some(dst) = dst {
                            self.regs[dst as usize] = result;
                        }
                        return Ok(());
                    }
                    RuntimeFn::Lib(f) => {
                        let f = f.get();
                        let mut params = Vec::new();
                        for kind in &f.params {
                            params.push(if *kind == Kind::Float { types::F64 } else { types::I64 });
                            params.extend((*kind == Kind::Str).then_some(types::I64));
                        }
                        params.push(types::I64);
                        let ret = dst.map(|r| clif_type(self.ir.regs[r as usize]));
                        let signature = signature(self.module, &params, ret);
                        self.module.declare_function(&f.symbol, Linkage::Import, &signature).map_err(err)?
                    }
                };
                let result = self.call(id, &args);
                if let Some(dst) = dst {
                    self.regs[dst as usize] = result;
                }
            }
        }
        Ok(())
    }

    /// On x86-64, 32-bit unsigned division can be much faster than 64-bit
    /// signed division. A single unsigned range check proves both values fit
    /// u32, not merely that their low bits fit. Negative and wide operands
    /// always take the original checked path. Never change the zero/overflow
    /// trap contract or narrow a literal divisor.
    fn checked_division(&mut self, divide: bool, a: Value, b: Value, site: usize, dynamic_divisor: bool) -> Value {
        let by_zero = self.builder.ins().icmp_imm_s(IntCC::Equal, b, 0);
        self.check(by_zero, Check::DivideByZero, site);
        if !cfg!(target_arch = "x86_64") || !dynamic_divisor {
            return self.wide_division(divide, a, b, site);
        }

        let combined = self.builder.ins().bor(a, b);
        let bound = self.int(i64::from(u32::MAX));
        let small = self.builder.ins().icmp(IntCC::UnsignedLessThanOrEqual, combined, bound);
        let narrow = self.builder.create_block();
        let wide = self.builder.create_block();
        let join = self.builder.create_block();
        self.builder.append_block_param(join, types::I64);
        self.builder.ins().brif(small, narrow, &[], wide, &[]);

        self.builder.switch_to_block(narrow);
        let low_a = self.builder.ins().ireduce(types::I32, a);
        let low_b = self.builder.ins().ireduce(types::I32, b);
        let low_result = if divide { self.builder.ins().udiv(low_a, low_b) } else { self.builder.ins().urem(low_a, low_b) };
        let result = self.builder.ins().uextend(types::I64, low_result);
        self.builder.ins().jump(join, &[result.into()]);

        self.builder.switch_to_block(wide);
        let result = self.wide_division(divide, a, b, site);
        self.builder.ins().jump(join, &[result.into()]);
        self.builder.switch_to_block(join);
        self.builder.block_params(join)[0]
    }

    /// For d=2^k-1, k>=31, two unsigned folds reduce any magnitude in
    /// 0..=2^63 to at most d+2, then one subtraction yields [0,d).
    /// Restore the signed remainder's sign. INT_MIN is represented by its
    /// unsigned magnitude; internal wrapping negation is intentional.
    fn mersenne_remainder(&mut self, a: Value, mask: i64) -> Value {
        let negative = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, a, 0);
        let negated = self.builder.ins().ineg(a);
        let mut magnitude = self.builder.ins().select(negative, negated, a);
        let shift = self.int((mask as u64 + 1).trailing_zeros().into());
        let divisor = self.int(mask);
        for _ in 0..2 {
            let low = self.builder.ins().band(magnitude, divisor);
            let high = self.builder.ins().ushr(magnitude, shift);
            magnitude = self.builder.ins().iadd(low, high);
        }
        let reduce = self.builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, magnitude, divisor);
        let reduced = self.builder.ins().isub(magnitude, divisor);
        let result = self.builder.ins().select(reduce, reduced, magnitude);
        let negated = self.builder.ins().ineg(result);
        self.builder.ins().select(negative, negated, result)
    }

    /// Called only after the original divisor was checked for zero.
    fn wide_division(&mut self, divide: bool, a: Value, b: Value, site: usize) -> Value {
        let is_min = self.builder.ins().icmp_imm_s(IntCC::Equal, a, i64::MIN);
        let is_minus_one = self.builder.ins().icmp_imm_s(IntCC::Equal, b, -1);
        let overflow = self.builder.ins().band(is_min, is_minus_one);
        self.check(overflow, Check::Overflow, site);
        if divide {
            self.builder.ins().sdiv(a, b)
        } else {
            self.builder.ins().srem(a, b)
        }
    }

    fn binary(&mut self, op: BinaryOp, a: Value, b: Value, site: usize, rhs: Option<i64>) -> Value {
        use BinaryOp::*;
        let int_cc = match op {
            EqI => Some(IntCC::Equal),
            NeI => Some(IntCC::NotEqual),
            LtI => Some(IntCC::SignedLessThan),
            LeI => Some(IntCC::SignedLessThanOrEqual),
            GtI => Some(IntCC::SignedGreaterThan),
            GeI => Some(IntCC::SignedGreaterThanOrEqual),
            _ => None,
        };
        let float_cc = match op {
            EqF => Some(FloatCC::Equal),
            NeF => Some(FloatCC::NotEqual),
            LtF => Some(FloatCC::LessThan),
            LeF => Some(FloatCC::LessThanOrEqual),
            GtF => Some(FloatCC::GreaterThan),
            GeF => Some(FloatCC::GreaterThanOrEqual),
            _ => None,
        };
        if let Some(cc) = int_cc {
            let r = self.builder.ins().icmp(cc, a, b);
            return self.builder.ins().uextend(types::I64, r);
        }
        if let Some(cc) = float_cc {
            let r = self.builder.ins().fcmp(cc, a, b);
            return self.builder.ins().uextend(types::I64, r);
        }
        match op {
            // Doubling overflows exactly when adding the value to itself does.
            MulI if rhs == Some(2) => self.binary(AddI, a, a, site, None),
            AddI | SubI | MulI => {
                let (value, overflow) = match op {
                    AddI => self.builder.ins().sadd_overflow(a, b),
                    SubI => self.builder.ins().ssub_overflow(a, b),
                    _ => self.builder.ins().smul_overflow(a, b),
                };
                self.check(overflow, Check::Overflow, site);
                value
            }
            DivI | RemI => {
                if op == RemI {
                    if let Some(mask) = rhs.and_then(mersenne_mask) {
                        return self.mersenne_remainder(a, mask);
                    }
                }
                self.checked_division(op == DivI, a, b, site, rhs.is_none())
            }
            BitAndI => self.builder.ins().band(a, b),
            BitOrI => self.builder.ins().bor(a, b),
            BitXorI => self.builder.ins().bxor(a, b),
            ShlI | ShrI => {
                let bound = self.int(64);
                let invalid = self.builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, b, bound);
                self.check(invalid, Check::ShiftRange, site);
                if op == ShlI {
                    self.builder.ins().ishl(a, b)
                } else {
                    self.builder.ins().sshr(a, b)
                }
            }
            AddF => self.builder.ins().fadd(a, b),
            SubF => self.builder.ins().fsub(a, b),
            MulF => self.builder.ins().fmul(a, b),
            _ => self.builder.ins().fdiv(a, b),
        }
    }
}
