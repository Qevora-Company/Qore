//! Exhaustive bounded model checking of the lowered integer/boolean subset.
//! No native execution, external solver, assumptions about unchecked paths,
//! or claim about the correctness of the compiler itself.

use crate::{check, Error};
use qore_diag::SourceMap;
use qore_ir::{BinaryOp, Inst, Module, Reg, RuntimeFn, Terminator, UnaryOp};
use qore_sema::hir::{LocalKind, Program, Type};
use serde_json::{json, Value};
use std::path::Path;

pub const DEFAULT_MIN: i64 = -8;
pub const DEFAULT_MAX: i64 = 8;
const MAX_CASES: usize = 10_000;
const MAX_CASE_STEPS: usize = 10_000;
const MAX_TOTAL_STEPS: usize = 2_000_000;
const MAX_DEPTH: usize = 64;
const MAX_FRAME_ITEMS: usize = 8192;

#[derive(Debug)]
enum Failure {
    Counterexample(String),
    Unknown(String),
}

type Eval<T> = Result<T, Failure>;

fn unknown(message: &str) -> Failure {
    Failure::Unknown(message.into())
}

fn counterexample(message: &str) -> Failure {
    Failure::Counterexample(message.into())
}

#[derive(Clone, Copy)]
enum Cell {
    Int(i64),
    Slot(usize),
    String(usize),
}

impl Cell {
    fn int(self) -> Eval<i64> {
        match self {
            Self::Int(n) => Ok(n),
            _ => Err(unknown("noninteger operand")),
        }
    }

    fn slot(self, offset: u32) -> Eval<usize> {
        match self {
            Self::Slot(n) if offset == 0 => Ok(n),
            _ => Err(unknown("only scalar stack slots are supported")),
        }
    }
}

struct Fuel {
    case: usize,
    total: usize,
}

impl Fuel {
    fn charge(&mut self) -> Eval<()> {
        if self.case >= MAX_CASE_STEPS || self.total >= MAX_TOTAL_STEPS {
            return Err(unknown("execution step limit exhausted"));
        }
        self.case += 1;
        self.total += 1;
        Ok(())
    }
}

fn read(regs: &[Option<Cell>], r: Reg) -> Eval<Cell> {
    regs.get(r as usize).copied().flatten().ok_or_else(|| unknown("undefined IR register"))
}

fn write(regs: &mut [Option<Cell>], r: Reg, value: Cell) -> Eval<()> {
    *regs.get_mut(r as usize).ok_or_else(|| unknown("unknown IR register"))? = Some(value);
    Ok(())
}

fn binary(op: BinaryOp, a: i64, b: i64) -> Eval<i64> {
    use BinaryOp::*;
    let checked = |v: Option<i64>| v.ok_or_else(|| counterexample("integer overflow"));
    let shift = || u32::try_from(b).ok().filter(|&n| n < 64).ok_or_else(|| counterexample("shift count must be 0..63"));
    Ok(match op {
        AddI => checked(a.checked_add(b))?,
        SubI => checked(a.checked_sub(b))?,
        MulI => checked(a.checked_mul(b))?,
        DivI | RemI => {
            if b == 0 {
                return Err(counterexample("division by zero"));
            }
            checked(if op == DivI { a.checked_div(b) } else { a.checked_rem(b) })?
        }
        BitAndI => a & b,
        BitOrI => a | b,
        BitXorI => a ^ b,
        ShlI => a << shift()?,
        ShrI => a >> shift()?,
        EqI => i64::from(a == b),
        NeI => i64::from(a != b),
        LtI => i64::from(a < b),
        LeI => i64::from(a <= b),
        GtI => i64::from(a > b),
        GeI => i64::from(a >= b),
        _ => return Err(unknown("floating-point instructions are unsupported")),
    })
}

fn scalar(ty: &Type) -> bool {
    matches!(ty, Type::Int | Type::Bool)
}

fn execute(program: &Program, ir: &Module, id: usize, args: &[i64], fuel: &mut Fuel, depth: usize) -> Eval<Option<i64>> {
    if depth >= MAX_DEPTH {
        return Err(unknown("call depth limit exhausted"));
    }
    let source = program.functions.get(id).ok_or_else(|| unknown("unknown HIR function"))?;
    let f = ir.functions.get(id).ok_or_else(|| unknown("unknown IR function"))?;
    if source.params != args.len()
        || f.params.len() != args.len()
        || source.locals.iter().any(|l| !scalar(&l.ty) || matches!(l.kind, LocalKind::Ref { .. }))
        || !(scalar(&source.ret) || source.ret == Type::Unit)
        || f.slots.iter().any(|&n| n != 1)
        || f.regs.len() > MAX_FRAME_ITEMS
        || f.slots.len() > MAX_FRAME_ITEMS
    {
        return Err(unknown("unsupported function signature, local type, or frame size"));
    }
    let mut regs = vec![None; f.regs.len()];
    let mut slots = vec![None; f.slots.len()];
    for (i, &arg) in args.iter().enumerate() {
        if source.locals[i].ty == Type::Bool && !matches!(arg, 0 | 1) {
            return Err(unknown("invalid boolean argument"));
        }
        write(&mut regs, i as Reg, Cell::Int(arg))?;
    }
    let mut block = 0;
    loop {
        let b = f.blocks.get(block).ok_or_else(|| unknown("invalid block target"))?;
        for inst in &b.insts {
            fuel.charge()?;
            let (dst, cell) = match inst {
                Inst::ConstInt { dst, value } => (*dst, Cell::Int(*value)),
                Inst::ConstStr { dst, index } => (*dst, Cell::String(*index)),
                Inst::SlotAddr { dst, slot } => (*dst, Cell::Slot(*slot as usize)),
                Inst::Load { dst, addr, offset } => {
                    let slot = read(&regs, *addr)?.slot(*offset)?;
                    (*dst, slots.get(slot).copied().flatten().ok_or_else(|| unknown("uninitialized or invalid scalar slot"))?)
                }
                Inst::Store { addr, offset, value } => {
                    let slot = read(&regs, *addr)?.slot(*offset)?;
                    let value = read(&regs, *value)?;
                    *slots.get_mut(slot).ok_or_else(|| unknown("invalid scalar slot"))? = Some(value);
                    continue;
                }
                Inst::Binary { dst, op, lhs, rhs, .. } => {
                    (*dst, Cell::Int(binary(*op, read(&regs, *lhs)?.int()?, read(&regs, *rhs)?.int()?)?))
                }
                Inst::Unary { dst, op, src, .. } => {
                    let n = read(&regs, *src)?.int()?;
                    let result = match op {
                        UnaryOp::NegI => n.checked_neg().ok_or_else(|| counterexample("integer overflow"))?,
                        UnaryOp::Not => n ^ 1,
                        UnaryOp::BitNot => !n,
                        _ => return Err(unknown("unsupported unary instruction")),
                    };
                    (*dst, Cell::Int(result))
                }
                Inst::Call { dst, function, args } => {
                    let args = args.iter().map(|&r| read(&regs, r)?.int()).collect::<Eval<Vec<_>>>()?;
                    let returned = execute(program, ir, *function, &args, fuel, depth + 1)?;
                    match (dst, returned) {
                        (Some(r), Some(value)) => (*r, Cell::Int(value)),
                        (None, None) => continue,
                        _ => return Err(unknown("call result does not match destination")),
                    }
                }
                Inst::Runtime { function: RuntimeFn::Panic, args, .. } => {
                    let message = args
                        .first()
                        .and_then(|&r| read(&regs, r).ok())
                        .and_then(|v| match v {
                            Cell::String(i) => ir.strings.get(i).map(String::as_str),
                            _ => None,
                        })
                        .unwrap_or("panic");
                    return Err(counterexample(message));
                }
                _ => return Err(unknown("unsupported IR instruction or external effect")),
            };
            write(&mut regs, dst, cell)?;
        }
        fuel.charge()?;
        match b.terminator {
            Terminator::Jump(next) => block = next as usize,
            Terminator::Branch { cond, then, otherwise } => {
                block = match read(&regs, cond)?.int()? {
                    0 => otherwise as usize,
                    1 => then as usize,
                    _ => return Err(unknown("non-boolean branch condition")),
                };
            }
            Terminator::Return(result) => return result.map(|r| read(&regs, r)?.int()).transpose(),
            Terminator::Unreachable => return Err(unknown("unreachable terminator executed")),
        }
    }
}

pub fn prove(root: &Path, symbol: &str, min: i64, max: i64) -> Result<Value, Error> {
    let (program, map) = check(root)?;
    prove_program(&program, &map, symbol, min, max)
}

/// A proof is complete only if every input in the Cartesian product returned
/// true without executing a trap, unsupported instruction or resource limit.
pub fn prove_program(program: &Program, map: &SourceMap, symbol: &str, min: i64, max: i64) -> Result<Value, Error> {
    let (id, f) = program
        .functions
        .iter()
        .enumerate()
        .find(|(_, f)| f.name == symbol)
        .ok_or_else(|| Error::Other(format!("unknown property `{symbol}`")))?;
    if f.ret != Type::Bool || f.locals[..f.params].iter().any(|l| !scalar(&l.ty) || matches!(l.kind, LocalKind::Ref { .. })) {
        return Err(Error::Other("property must return bool and take only by-value int/bool parameters".into()));
    }
    if min > max {
        return Err(Error::Other("proof minimum exceeds maximum".into()));
    }
    let parameters = &f.locals[..f.params];
    let width = i128::from(max) - i128::from(min) + 1;
    let mut domains = Vec::new();
    let mut cases = 1usize;
    for p in parameters {
        let size = if p.ty == Type::Bool { 2 } else { usize::try_from(width).unwrap_or(usize::MAX) };
        cases = cases
            .checked_mul(size)
            .filter(|&n| n <= MAX_CASES)
            .ok_or_else(|| Error::Other(format!("property domain exceeds {MAX_CASES} cases")))?;
        domains.push(size);
    }
    let ir = qore_ir::lower(program, map);
    let mut fuel = Fuel { case: 0, total: 0 };
    let mut report = json!({"schema":1,"method":"exhaustive_bounded_ir","symbol":symbol,"status":"proved",
        "integer_min":min,"integer_max":max,"boolean_domain":[false,true],"domain_cases":cases,"checked_cases":0,
        "execution_steps":0,"counterexample":null,"reason":null});
    for case in 0..cases {
        let mut index = case;
        let mut args = Vec::new();
        for (p, &size) in parameters.iter().zip(&domains) {
            let digit = index % size;
            index /= size;
            args.push(if p.ty == Type::Bool { digit as i64 } else { min + digit as i64 });
        }
        fuel.case = 0;
        let result = match execute(program, &ir, id, &args, &mut fuel, 0) {
            Ok(Some(1)) => Ok(()),
            Ok(Some(0)) => Err(counterexample("property returned false")),
            Ok(_) => Err(unknown("property did not return a valid boolean")),
            Err(e) => Err(e),
        };
        report["checked_cases"] = json!(case + 1);
        report["execution_steps"] = json!(fuel.total);
        if let Err(failure) = result {
            let (status, reason) = match failure {
                Failure::Counterexample(reason) => ("disproved", reason),
                Failure::Unknown(reason) => ("unknown", reason),
            };
            report["status"] = json!(status);
            report["reason"] = json!(reason);
            let witness = parameters
                .iter()
                .zip(args)
                .map(|(p, n)| {
                    let value = if p.ty == Type::Bool { json!(n != 0) } else { json!(n) };
                    (p.name.clone(), value)
                })
                .collect::<serde_json::Map<_, _>>();
            report[if status == "disproved" { "counterexample" } else { "incomplete_input" }] = Value::Object(witness);
            return Ok(report);
        }
    }
    Ok(report)
}
