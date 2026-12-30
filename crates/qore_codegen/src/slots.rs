//! Conservative promotion of non-escaping, single-word stack locals.
//!
//! The analysis is deliberately independent of Cranelift. A candidate must
//! have only direct, zero-offset typed loads/stores; its address cannot be
//! used as an ordinary value. A path check then proves a store precedes
//! every reachable load. Anything else retains the original memory path.
use qore_ir::{Function, Inst, Reg, RegType, Terminator};

#[derive(Clone, Copy, Default)]
struct Access {
    read_before_store: bool,
    stored: bool,
}

pub(crate) struct Plan {
    pub(crate) types: Vec<Option<RegType>>,
    pub(crate) addresses: Vec<Option<usize>>,
}

pub(crate) fn analyze(f: &Function) -> Plan {
    let mut addresses = vec![None; f.regs.len()];
    let mut types = vec![None; f.slots.len()];
    // Bound analysis work/memory for enormous generated functions. This
    // limit affects optimization only, never supported program semantics.
    if f.slots.len().saturating_mul(f.blocks.len()) > 1_000_000 {
        return Plan { types, addresses };
    }
    let mut eligible: Vec<bool> = f.slots.iter().map(|&size| size == 1).collect();
    for block in &f.blocks {
        for inst in &block.insts {
            if let Inst::SlotAddr { dst, slot } = *inst {
                addresses[dst as usize] = Some(slot as usize);
            }
        }
    }

    // Indexed by slot then block; access sequences reduce to first-use and
    // whether a store exists anywhere in the block.
    let mut access = vec![vec![Access::default(); f.blocks.len()]; f.slots.len()];
    let escape = |reg: Reg, eligible: &mut [bool]| {
        if let Some(slot) = addresses[reg as usize] {
            eligible[slot] = false;
        }
    };

    for (b, block) in f.blocks.iter().enumerate() {
        for inst in &block.insts {
            match *inst {
                Inst::Load { dst, addr, offset } => {
                    if let Some(slot) = addresses[addr as usize] {
                        let ty = f.regs[dst as usize];
                        if offset != 0 || types[slot].is_some_and(|t| t != ty) {
                            eligible[slot] = false;
                        }
                        types[slot] = Some(ty);
                        let x = &mut access[slot][b];
                        if !x.stored {
                            x.read_before_store = true;
                        }
                    }
                }
                Inst::Store { addr, offset, value } => {
                    // Storing a slot address into any location escapes it.
                    escape(value, &mut eligible);
                    if let Some(slot) = addresses[addr as usize] {
                        let ty = f.regs[value as usize];
                        if offset != 0 || types[slot].is_some_and(|t| t != ty) {
                            eligible[slot] = false;
                        }
                        types[slot] = Some(ty);
                        access[slot][b].stored = true;
                    }
                }
                Inst::Offset { base, .. } => escape(base, &mut eligible),
                Inst::ElemAddr { base, index, .. } => {
                    escape(base, &mut eligible);
                    escape(index, &mut eligible);
                }
                Inst::Copy { dst, src, .. } => {
                    escape(dst, &mut eligible);
                    escape(src, &mut eligible);
                }
                Inst::Fill { dst, value, .. } => {
                    escape(dst, &mut eligible);
                    escape(value, &mut eligible);
                }
                Inst::Binary { lhs, rhs, .. } => {
                    escape(lhs, &mut eligible);
                    escape(rhs, &mut eligible);
                }
                Inst::Unary { src, .. } => escape(src, &mut eligible),
                Inst::Call { ref args, .. } | Inst::Runtime { ref args, .. } => {
                    for &reg in args {
                        escape(reg, &mut eligible);
                    }
                }
                Inst::ConstInt { .. } | Inst::ConstFloat { .. } | Inst::ConstStr { .. } | Inst::SlotAddr { .. } => {}
            }
        }
        match block.terminator {
            Terminator::Branch { cond, .. } | Terminator::Return(Some(cond)) => escape(cond, &mut eligible),
            _ => {}
        }
    }
    for (slot, ty) in types.iter_mut().enumerate() {
        if !eligible[slot] || ty.is_none() || !initialized(f, &access[slot]) {
            *ty = None;
        }
    }
    Plan { types, addresses }
}

/// Explore the CFG only while the slot can still be uninitialized. Once a
/// store is executed, every subsequent path has an initialized value.
fn initialized(f: &Function, access: &[Access]) -> bool {
    let mut seen = vec![false; f.blocks.len()];
    let mut pending = vec![0usize];
    while let Some(b) = pending.pop() {
        if seen[b] {
            continue;
        }
        seen[b] = true;
        if access[b].read_before_store {
            return false;
        }
        if access[b].stored {
            continue;
        }
        match f.blocks[b].terminator {
            Terminator::Jump(t) => pending.push(t as usize),
            Terminator::Branch { then, otherwise, .. } => {
                pending.push(then as usize);
                pending.push(otherwise as usize);
            }
            _ => {}
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use qore_ir::Block;

    fn fixture(blocks: Vec<Block>) -> Function {
        Function { name: "fixture".into(), params: vec![], ret: None, regs: vec![RegType::I64; 8], slots: vec![1, 2, 1], blocks }
    }
    fn block(insts: Vec<Inst>, terminator: Terminator) -> Block {
        Block { insts, terminator }
    }
    fn addr(dst: Reg, slot: u32) -> Inst {
        Inst::SlotAddr { dst, slot }
    }
    fn store(addr: Reg) -> Inst {
        Inst::Store { addr, offset: 0, value: 7 }
    }
    fn load(addr: Reg) -> Inst {
        Inst::Load { dst: 6, addr, offset: 0 }
    }

    #[test]
    fn loop_and_branch_join_are_promotable_when_initialized() {
        let f = fixture(vec![
            block(vec![addr(0, 0), store(0)], Terminator::Jump(1)),
            block(vec![load(0)], Terminator::Branch { cond: 7, then: 2, otherwise: 3 }),
            block(vec![store(0)], Terminator::Jump(1)),
            block(vec![load(0)], Terminator::Return(None)),
        ]);
        assert_eq!(analyze(&f).types[0], Some(RegType::I64));
    }

    #[test]
    fn rejects_initialization_on_only_one_predecessor() {
        let f = fixture(vec![
            block(vec![addr(0, 0)], Terminator::Branch { cond: 7, then: 1, otherwise: 2 }),
            block(vec![store(0)], Terminator::Jump(2)),
            block(vec![load(0)], Terminator::Return(None)),
        ]);
        assert_eq!(analyze(&f).types[0], None);
    }

    #[test]
    fn rejects_aliases_calls_mixed_width_and_aggregate_slots() {
        let mut f = fixture(vec![block(
            vec![
                addr(0, 0),
                store(0),
                load(0),
                addr(1, 1),
                store(1),
                load(1),
                addr(2, 2),
                store(2),
                Inst::Offset { dst: 3, base: 2, words: 0 },
                Inst::Call { dst: None, function: 0, args: vec![0] },
            ],
            Terminator::Return(None),
        )]);
        assert_eq!(analyze(&f).types, vec![None, None, None]);
        f.blocks[0].insts = vec![addr(0, 0), store(0), load(0)];
        f.regs[6] = RegType::F64;
        assert_eq!(analyze(&f).types[0], None);
    }

    #[test]
    fn distinct_address_registers_share_the_same_slot() {
        let f = fixture(vec![
            block(vec![addr(0, 0), store(0)], Terminator::Jump(1)),
            block(vec![addr(1, 0), load(1)], Terminator::Return(None)),
        ]);
        let p = analyze(&f);
        assert_eq!(p.types[0], Some(RegType::I64));
        assert_eq!(p.addresses[0], p.addresses[1]);
    }
}
