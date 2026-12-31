//! Inlining of small Qore functions.
//!
//! Each round copies the bodies that small functions had when the round began,
//! so recursion unrolls a bounded number of levels and never loops.

use cranelift_codegen::inline::{Inline, InlineCommand};
use cranelift_codegen::ir::{self, ExternalName, FuncRef, Function, Inst, Opcode, Value};
use cranelift_codegen::{CodegenResult, Context};
use cranelift_module::FuncId;
use std::borrow::Cow;
use std::collections::HashMap;

const ROUNDS: usize = 2;
/// Largest body copied into a caller, in instructions outside panic paths.
const MAX_CALLEE: usize = 60;
/// A caller this large stops growing.
const MAX_CALLER: usize = 4000;
/// Large frames would multiply the stack that callers use.
const MAX_CALLEE_FRAME: u32 = 256;

fn size(f: &Function) -> usize {
    f.layout.blocks().filter(|&b| !f.layout.is_cold(b)).map(|b| f.layout.block_insts(b).count()).sum()
}

fn frame(f: &Function) -> u32 {
    f.sized_stack_slots.values().map(|s| s.size).sum()
}

struct Policy<'a> {
    small: &'a HashMap<u32, (Function, usize)>,
    budget: usize,
}

impl Inline for Policy<'_> {
    fn inline(&mut self, caller: &Function, inst: Inst, _: Opcode, callee: FuncRef, _: &[Value]) -> InlineCommand<'_> {
        let ExternalName::User(name) = caller.dfg.ext_funcs[callee].name else { return InlineCommand::KeepCall };
        let name = &caller.params.user_named_funcs()[name];
        // Panic paths are cold; growing them only costs code size.
        let cold = caller.layout.inst_block(inst).is_some_and(|b| caller.layout.is_cold(b));
        match self.small.get(&name.index) {
            Some((body, size)) if !cold && *size <= self.budget => {
                self.budget -= size;
                InlineCommand::Inline { callee: Cow::Borrowed(body), visit_callee: false }
            }
            _ => InlineCommand::KeepCall,
        }
    }
}

/// `ids[n]` is the module's name for `bodies[n]`.
pub(crate) fn small_calls(bodies: &mut [ir::Function], ids: &[FuncId]) -> CodegenResult<()> {
    for _ in 0..ROUNDS {
        let small: HashMap<u32, (Function, usize)> = bodies
            .iter()
            .zip(ids)
            .filter_map(|(f, id)| {
                let size = size(f);
                (size <= MAX_CALLEE && frame(f) <= MAX_CALLEE_FRAME).then(|| (id.as_u32(), (f.clone(), size)))
            })
            .collect();
        let mut changed = false;
        for body in bodies.iter_mut() {
            let budget = MAX_CALLER.saturating_sub(size(body));
            let mut context = Context::for_function(std::mem::replace(body, Function::new()));
            changed |= context.inline(Policy { small: &small, budget })?;
            *body = context.func;
        }
        if !changed {
            break;
        }
    }
    Ok(())
}
