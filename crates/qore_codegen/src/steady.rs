//! Lists that keep their length and buffer for the whole call.
//!
//! A function that receives a `vec` or `text` by reference and never pushes,
//! pops, clears, reserves or replaces it can read the length and the buffer
//! address once, when it starts. The borrow checker has already ruled out any
//! other way to change the list during the call.

use qore_ir::{Function, Inst, Reg, RegType, RuntimeFn, Terminator};

/// Whether `function` leaves the list in argument `position` as long, and at
/// the same address, as it was. Unknown functions must return false.
fn keeps(function: RuntimeFn, position: usize) -> bool {
    match function {
        RuntimeFn::HeapLen
        | RuntimeFn::HeapCapacity
        | RuntimeFn::HeapClone
        | RuntimeFn::VecGet(_)
        | RuntimeFn::VecSet(_)
        | RuntimeFn::VecAddr(_)
        | RuntimeFn::TextEq
        | RuntimeFn::TextEqText
        | RuntimeFn::PrintText
        | RuntimeFn::PanicText
        | RuntimeFn::Note(_) => true,
        RuntimeFn::TextAppendText => position == 1,
        RuntimeFn::Lib(f) => !f.appends(),
        _ => false,
    }
}

/// For each function, the parameter that each register reads its list from, if
/// the function leaves that list steady.
pub(crate) fn analyze(functions: &[Function]) -> Vec<Vec<Option<Reg>>> {
    // Parameter behind each owner register, before looking at its uses.
    let sources: Vec<Vec<Option<Reg>>> = functions
        .iter()
        .map(|f| {
            let mut source = vec![None; f.regs.len()];
            for inst in f.blocks.iter().flat_map(|b| &b.insts) {
                if let Inst::Load { dst, addr, offset: 0 } = *inst {
                    if f.regs[dst as usize] == RegType::Heap && (addr as usize) < f.params.len() {
                        source[dst as usize] = Some(addr);
                    }
                }
            }
            source
        })
        .collect();
    let mut steady: Vec<Vec<bool>> = functions.iter().map(|f| f.params.iter().map(|&t| t == RegType::I64).collect()).collect();
    // Start by assuming the best and withdraw until nothing changes, so that
    // recursive functions can be steady too.
    loop {
        let mut changed = false;
        for (n, f) in functions.iter().enumerate() {
            let mut broken = Vec::new();
            for block in &f.blocks {
                for inst in &block.insts {
                    uses(inst, &mut |r, allowed| {
                        let parameter = sources[n][r as usize].or_else(|| ((r as usize) < f.params.len()).then_some(r));
                        let Some(p) = parameter.filter(|&p| steady[n][p as usize]) else { return };
                        let through_owner = sources[n][r as usize].is_some();
                        let fine = match allowed {
                            Use::Address => {
                                !through_owner && matches!(*inst, Inst::Load { dst, offset: 0, .. } if sources[n][dst as usize].is_some())
                            }
                            Use::Argument(function, position) => !through_owner && steady[function][position],
                            Use::Runtime(function, position) => through_owner && keeps(function, position),
                            Use::Other => false,
                        };
                        if !fine {
                            broken.push(p);
                        }
                    });
                }
                if let Terminator::Return(Some(r)) | Terminator::Branch { cond: r, .. } = block.terminator {
                    broken.extend(sources[n][r as usize].or_else(|| ((r as usize) < f.params.len()).then_some(r)));
                }
            }
            for p in broken {
                changed |= std::mem::replace(&mut steady[n][p as usize], false);
            }
        }
        if !changed {
            break;
        }
    }
    sources.into_iter().zip(steady).map(|(s, steady)| s.into_iter().map(|p| p.filter(|&p| steady[p as usize])).collect()).collect()
}

pub(crate) enum Use {
    /// The address of a load.
    Address,
    Argument(usize, usize),
    Runtime(RuntimeFn, usize),
    Other,
}

pub(crate) fn uses(inst: &Inst, visit: &mut dyn FnMut(Reg, Use)) {
    match *inst {
        Inst::ConstInt { .. } | Inst::ConstFloat { .. } | Inst::ConstStr { .. } | Inst::SlotAddr { .. } => {}
        Inst::Load { addr, .. } => visit(addr, Use::Address),
        Inst::Offset { base, .. } => visit(base, Use::Other),
        Inst::ElemAddr { base: a, index: b, .. }
        | Inst::Store { addr: a, value: b, .. }
        | Inst::Copy { dst: a, src: b, .. }
        | Inst::Fill { dst: a, value: b, .. }
        | Inst::Binary { lhs: a, rhs: b, .. } => {
            visit(a, Use::Other);
            visit(b, Use::Other);
        }
        Inst::Unary { src, .. } => visit(src, Use::Other),
        Inst::Call { function, ref args, .. } => args.iter().enumerate().for_each(|(n, &r)| visit(r, Use::Argument(function, n))),
        Inst::Runtime { function, ref args, .. } => args.iter().enumerate().for_each(|(n, &r)| visit(r, Use::Runtime(function, n))),
    }
}
