//! Loops whose checks can be made once, before the loop starts.
//!
//! Take `while k < end { .. k += step }`. An index like `row * width + k - 1` is
//! linear in `k`, and so is every step of computing it. If none of the steps
//! overflows for the first and the last `k`, and both results are inside the
//! list, then the same holds for every `k` in between. A counter that grows by a
//! constant cannot overflow if there is room for all rounds.
//!
//! These tests run in front of the loop. If they succeed, the loop runs without
//! the checks, and the C compiler can often use vector instructions. If not, the
//! loop keeps every check, so a program that panics does so at the same point.

use std::collections::HashMap;

use qore_ir::{BinaryOp, Function, Inst, Reg, RegType, RuntimeFn, Terminator};

use crate::slots::Plan;

/// A value that does not change while the loop runs.
#[derive(Clone, Copy)]
pub(crate) enum Fixed {
    Reg(Reg),
    Slot(usize),
}

/// A value that depends on `k` in a straight line, or not at all.
#[derive(Clone, Copy)]
pub(crate) enum Linear {
    Index,
    Fixed(Fixed),
    /// The result of an operation in `Loop::nodes`.
    Node(usize),
}

#[derive(Clone, Copy)]
pub(crate) struct Node {
    pub(crate) op: BinaryOp,
    pub(crate) lhs: Linear,
    pub(crate) rhs: Linear,
    dst: Reg,
    /// Whether the result depends on `k`.
    varies: bool,
}

pub(crate) struct Loop {
    /// The slot of `k`.
    pub(crate) index: usize,
    pub(crate) step: Fixed,
    pub(crate) end: Fixed,
    /// Whether the condition is `k <= end`.
    pub(crate) inclusive: bool,
    /// Counters, with the most that one round can add to each.
    pub(crate) counters: Vec<(usize, i64)>,
    /// Operations behind the list indexes, operands first.
    pub(crate) nodes: Vec<Node>,
    /// Registers holding a list, and an index into it.
    pub(crate) accesses: Vec<(Reg, Linear)>,
}

#[derive(Default)]
pub(crate) struct Counted {
    pub(crate) loops: Vec<Loop>,
    /// By register: the loop that makes its overflow check unnecessary.
    pub(crate) sums: Vec<Option<usize>>,
    /// By block and instruction: the same for a bounds check.
    pub(crate) accesses: HashMap<(usize, usize), usize>,
    /// By block: the loop that it enters. No other block does, and this one
    /// always goes there.
    pub(crate) entries: HashMap<usize, usize>,
}

/// Larger loops gain little, and this bounds the work for generated programs.
/// The blocks of a loop also have to fit the bits of `Body::dominators`.
const MAX_BLOCKS: usize = 64;
const MAX_INSTS: usize = 2000;
const MAX_NODES: usize = 48;

/// `fixed_length(list, body)` tells whether the list in a register keeps its
/// length while the given blocks run.
pub(crate) fn analyze(f: &Function, plan: &Plan, constants: &[Option<i64>], fixed_length: impl Fn(Reg, &[usize]) -> bool) -> Counted {
    let mut found = Counted { sums: vec![None; f.regs.len()], ..Counted::default() };
    let mut before = vec![Vec::new(); f.blocks.len()];
    // Blocks behind a `break` or `return` are never reached, so they do not count.
    let mut seen = vec![false; f.blocks.len()];
    let mut open = vec![0];
    while let Some(n) = open.pop() {
        if !std::mem::replace(&mut seen[n], true) {
            for next in after(f, n) {
                before[next].push(n);
                open.push(next);
            }
        }
    }
    let slot_of = |addr: Reg| plan.addresses[addr as usize].filter(|&s| plan.types[s].is_some());
    let mut definition = vec![None; f.regs.len()];
    // By register: the block and position of its definition.
    let mut home = vec![(usize::MAX, 0); f.regs.len()];
    for (n, block) in f.blocks.iter().enumerate() {
        for (at, inst) in block.insts.iter().enumerate() {
            let dst = match *inst {
                Inst::Load { dst, .. } | Inst::Binary { dst, .. } | Inst::Unary { dst, .. } => dst,
                Inst::Runtime { dst: Some(dst), .. } => dst,
                _ => continue,
            };
            definition[dst as usize] = Some(inst);
            home[dst as usize] = (n, at);
        }
    }
    let loaded = |r: Reg| match definition[r as usize] {
        Some(&Inst::Load { addr, .. }) => slot_of(addr),
        _ => None,
    };

    for header in 0..f.blocks.len() {
        let &[a, b] = &before[header][..] else { continue };
        let Terminator::Branch { cond, .. } = f.blocks[header].terminator else { continue };
        let Some((entry, last, Body { blocks: body, dominators })) =
            find_body(header, a, &before, f).map(|x| (b, a, x)).or_else(|| find_body(header, b, &before, f).map(|x| (a, b, x)))
        else {
            continue;
        };
        if body.iter().map(|&n| f.blocks[n].insts.len()).sum::<usize>() > MAX_INSTS
            || body.contains(&entry)
            || !matches!(f.blocks[entry].terminator, Terminator::Jump(_))
        {
            continue;
        }
        let Some(&Inst::Binary { op: op @ (BinaryOp::LtI | BinaryOp::LeI), lhs, rhs, .. }) = definition[cond as usize] else {
            continue;
        };
        if home[cond as usize].0 != header || home[lhs as usize].0 != header {
            continue;
        }
        let Some(index) = loaded(lhs) else { continue };
        // Every store to a slot in the loop, as block, position and value.
        let stores = |slot: usize| {
            body.iter().flat_map(move |&n| f.blocks[n].insts.iter().enumerate().map(move |(at, i)| (n, at, i))).filter_map(
                move |(n, at, inst)| match *inst {
                    Inst::Store { addr, value, .. } if slot_of(addr) == Some(slot) => Some((n, at, value)),
                    _ => None,
                },
            )
        };
        let fixed = |r: Reg| {
            if constants[r as usize].is_some() {
                return Some(Fixed::Reg(r));
            }
            let inside = body.contains(&home[r as usize].0);
            match loaded(r) {
                Some(slot) if inside => stores(slot).next().is_none().then_some(Fixed::Slot(slot)),
                _ => {
                    let known = (r as usize) < f.params.len() || definition[r as usize].is_some();
                    (!inside && known && f.regs[r as usize] == RegType::I64).then_some(Fixed::Reg(r))
                }
            }
        };
        // `x + amount` stored back to the slot that `x` was just read from.
        let growth = |slot: usize, (n, at, value): (usize, usize, Reg)| {
            let Some(&Inst::Binary { op: BinaryOp::AddI, lhs, rhs, .. }) = definition[value as usize] else { return None };
            let (old, amount) = if loaded(lhs) == Some(slot) { (lhs, rhs) } else { (rhs, lhs) };
            let (from, read) = home[old as usize];
            if loaded(old) != Some(slot) || from != n || home[value as usize].0 != n || read >= at {
                return None;
            }
            let changed = |i: &Inst| matches!(*i, Inst::Store { addr, .. } if slot_of(addr) == Some(slot));
            (!f.blocks[n].insts[read..at].iter().any(changed)).then_some(amount)
        };
        let mut steps = stores(index);
        let (Some(step_store), None) = (steps.next(), steps.next()) else { continue };
        if step_store.0 != last {
            continue;
        }
        let Some(step) = growth(index, step_store).and_then(fixed) else { continue };
        let Some(end) = fixed(rhs) else { continue };

        // Whether a register holds a `k` that passed the condition. The first block
        // also runs one last time, when the condition fails.
        let current = |r: Reg| {
            let (n, at) = home[r as usize];
            n != header && body.contains(&n) && (n != step_store.0 || at < step_store.1)
        };
        // The only value that the variable read by `r` can have there.
        let only = |r: Reg, slot: usize| {
            let (n, at) = home[r as usize];
            let mut all = stores(slot);
            let ((from, stored, value), None) = (all.next()?, all.next()) else { return None };
            let position = |block: usize| body.iter().position(|&x| x == block);
            let (a, b) = (position(from)?, position(n)?);
            (if from == n { stored < at } else { dominators[b] >> a & 1 == 1 }).then_some(value)
        };
        let resolver = Resolver { index, definition: &definition, fixed: &fixed, loaded: &loaded, current: &current, only: &only };

        let id = found.loops.len();
        let mut this =
            Loop { index, step, end, inclusive: op == BinaryOp::LeI, counters: Vec::new(), nodes: Vec::new(), accesses: Vec::new() };
        let mut candidates: Vec<usize> = Vec::new();
        for &n in &body {
            for (at, inst) in f.blocks[n].insts.iter().enumerate() {
                match *inst {
                    Inst::Store { addr, .. } => {
                        if let Some(slot) = slot_of(addr).filter(|&s| s != index && !candidates.contains(&s)) {
                            candidates.push(slot);
                        }
                    }
                    Inst::Runtime { function: RuntimeFn::VecGet(_) | RuntimeFn::VecSet(_) | RuntimeFn::VecAddr(_), ref args, .. }
                        if fixed_length(args[0], &body) =>
                    {
                        let nodes = this.nodes.len();
                        if let Some((position, _)) = resolver.resolve(args[1], &mut this.nodes, 0) {
                            this.accesses.push((args[0], position));
                            found.accesses.insert((n, at), id);
                        } else {
                            this.nodes.truncate(nodes);
                        }
                    }
                    _ => {}
                }
            }
        }
        for slot in candidates {
            let mut total = 0i64;
            let mut sums = Vec::new();
            let good = stores(slot).all(|store| {
                sums.push(store.2);
                let amount = growth(slot, store).and_then(|r| constants[r as usize]);
                amount.filter(|a| store.0 != header && (0..=i64::from(i32::MAX)).contains(a)).is_some_and(|a| {
                    total += a;
                    true
                })
            });
            if good && total > 0 {
                this.counters.push((slot, total));
                sums.into_iter().for_each(|r| found.sums[r as usize] = Some(id));
            }
        }
        if this.counters.is_empty() && this.accesses.is_empty() {
            continue;
        }
        this.nodes.iter().for_each(|node| found.sums[node.dst as usize] = Some(id));
        let one = matches!(step, Fixed::Reg(r) if constants[r as usize].is_some());
        if !one || this.inclusive {
            found.sums[step_store.2 as usize] = Some(id);
        }
        found.entries.insert(entry, id);
        found.loops.push(this);
    }
    found
}

/// Finds out how the values in a loop depend on `k`.
struct Resolver<'a> {
    index: usize,
    definition: &'a [Option<&'a Inst>],
    fixed: &'a dyn Fn(Reg) -> Option<Fixed>,
    loaded: &'a dyn Fn(Reg) -> Option<usize>,
    current: &'a dyn Fn(Reg) -> bool,
    only: &'a dyn Fn(Reg, usize) -> Option<Reg>,
}

impl Resolver<'_> {
    /// The value of a register, and whether it depends on `k`.
    fn resolve(&self, r: Reg, nodes: &mut Vec<Node>, depth: u32) -> Option<(Linear, bool)> {
        if depth > 16 {
            return None;
        }
        if let Some(at) = nodes.iter().position(|n| n.dst == r) {
            return Some((Linear::Node(at), nodes[at].varies));
        }
        if let Some(value) = (self.fixed)(r) {
            return Some((Linear::Fixed(value), false));
        }
        if let Some(slot) = (self.loaded)(r) {
            if slot == self.index {
                return (self.current)(r).then_some((Linear::Index, true));
            }
            return self.resolve((self.only)(r, slot)?, nodes, depth + 1);
        }
        let Some(&Inst::Binary { op, lhs, rhs, .. }) = self.definition[r as usize] else { return None };
        if !matches!(op, BinaryOp::AddI | BinaryOp::SubI | BinaryOp::MulI) {
            return None;
        }
        let (lhs, a) = self.resolve(lhs, nodes, depth + 1)?;
        let (rhs, b) = self.resolve(rhs, nodes, depth + 1)?;
        if nodes.len() >= MAX_NODES || (op == BinaryOp::MulI && a && b) {
            return None;
        }
        nodes.push(Node { op, lhs, rhs, dst: r, varies: a || b });
        Some((Linear::Node(nodes.len() - 1), a || b))
    }
}

struct Body {
    blocks: Vec<usize>,
    /// By position in `blocks`: the positions that every path from the start of
    /// the loop passes, as bits.
    dominators: Vec<u64>,
}

/// The blocks of an innermost loop that jumps back from `last` to `header`.
fn find_body(header: usize, last: usize, before: &[Vec<usize>], f: &Function) -> Option<Body> {
    let mut body = vec![header];
    let mut open = vec![last];
    while let Some(n) = open.pop() {
        if body.contains(&n) {
            continue;
        }
        if n == 0 || body.len() == MAX_BLOCKS {
            return None;
        }
        body.push(n);
        open.extend(&before[n]);
    }
    // Every block must run at most once per round: no loops inside.
    let mut left: Vec<usize> = body.iter().map(|&n| if n == header { 0 } else { before[n].len() }).collect();
    let mut dominators = vec![u64::MAX; body.len()];
    let mut ready = vec![0];
    let mut done = 0;
    while let Some(here) = ready.pop() {
        done += 1;
        dominators[here] = if here == 0 { 1 } else { dominators[here] | 1 << here };
        for t in after(f, body[here]).filter(|&t| t != header) {
            if let Some(at) = body.iter().position(|&n| n == t) {
                dominators[at] &= dominators[here];
                left[at] -= 1;
                if left[at] == 0 {
                    ready.push(at);
                }
            }
        }
    }
    (done == body.len()).then_some(Body { blocks: body, dominators })
}

fn after(f: &Function, block: usize) -> impl Iterator<Item = usize> {
    let next = match f.blocks[block].terminator {
        Terminator::Jump(t) => [Some(t), None],
        Terminator::Branch { then, otherwise, .. } => [Some(then), Some(otherwise)],
        _ => [None, None],
    };
    next.into_iter().flatten().map(|t| t as usize)
}
