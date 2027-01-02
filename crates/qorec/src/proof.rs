//! Exhaustive bounded model checking of the lowered integer/boolean subset.
//! No native execution, external solver, assumptions about unchecked paths,
//! or claim about the correctness of the compiler itself.

use crate::{check, Error};
use qore_diag::SourceMap;
use qore_ir::{BinaryOp, Inst, Module, Reg, RuntimeFn, Terminator, UnaryOp};
use qore_sema::ast_ops::{BinOp, UnOp};
use qore_sema::hir::{Expr, ExprKind, LocalKind, Program, Stmt, Type};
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
                // Values shown by a failing `assert`; the panic that follows decides.
                Inst::Runtime { function: RuntimeFn::Note(_), .. } => continue,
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

// Every supported operation acts independently on each of the 64 bit
// positions. For each position, enumerate every assignment to the input
// bits. If both sides are equal for all assignments and positions, the
// full I64 equality follows for every combination of complete input words.
fn bit_value(expr: &Expr, locals: &[Option<bool>], bit: u32, nodes: &mut usize) -> Result<bool, &'static str> {
    if *nodes >= 5_000_000 {
        return Err("bitwise proof expression limit exhausted");
    }
    *nodes += 1;
    if expr.ty != Type::Int {
        return Err("only integer bitwise expressions are supported");
    }
    match &expr.kind {
        ExprKind::Int(n) => Ok(((*n as u64 >> bit) & 1) != 0),
        ExprKind::Local(id) => locals.get(*id).copied().flatten().ok_or("unbound bitwise local"),
        ExprKind::Unary(UnOp::BitNot, value) => Ok(!bit_value(value, locals, bit, nodes)?),
        ExprKind::Binary(op, lhs, rhs) => {
            let a = bit_value(lhs, locals, bit, nodes)?;
            let b = bit_value(rhs, locals, bit, nodes)?;
            match op {
                BinOp::BitAnd => Ok(a & b),
                BinOp::BitOr => Ok(a | b),
                BinOp::BitXor => Ok(a ^ b),
                _ => Err("only &, |, ^, ~ and integer literals are supported"),
            }
        }
        _ => Err("unsupported bitwise expression"),
    }
}

pub fn prove_all_bits(root: &Path, symbol: &str) -> Result<Value, Error> {
    let (program, _) = check(root)?;
    prove_all_bits_program(&program, symbol)
}

/// Exact universal I64 proof for straight-line immutable bitwise equalities.
/// This proof is relative to checked HIR, not a backend equivalence proof.
pub fn prove_all_bits_program(program: &Program, symbol: &str) -> Result<Value, Error> {
    let f = program.functions.iter().find(|f| f.name == symbol).ok_or_else(|| Error::Other(format!("unknown property `{symbol}`")))?;
    let params = &f.locals[..f.params];
    if f.ret != Type::Bool || params.iter().any(|l| l.ty != Type::Int || matches!(l.kind, LocalKind::Ref { .. })) {
        return Err(Error::Other("all-bits property must return bool and take only by-value int parameters".into()));
    }
    if params.len() > 10 || f.locals.len() > 128 {
        return Err(Error::Other("all-bits proof supports at most 10 parameters and 128 local bindings".into()));
    }
    let mut report = json!({"schema":1,"method":"bitwise_decomposition","symbol":symbol,"status":"unknown",
        "domain":"all_signed_64_bit_values","input_space_exponent":64*params.len(),
        "checked_bit_assignments":0,"expression_visits":0,"counterexample":null,"reason":null});
    let Some(Expr { kind: ExprKind::Binary(BinOp::Eq, left, right), .. }) = f.body.tail.as_deref() else {
        report["reason"] = json!("property must end in an integer bitwise equality");
        return Ok(report);
    };
    // Validate and evaluate every statement; no branches, mutation or effects.
    if f.body.stmts.iter().any(|stmt| !matches!(stmt, Stmt::Let(..))) {
        report["reason"] = json!("only immutable integer bindings are supported");
        return Ok(report);
    }
    let mut checked = 0;
    let mut nodes = 0;
    for bit in 0..64_u32 {
        for assignment in 0..(1_usize << params.len()) {
            let mut locals = vec![None; f.locals.len()];
            for (i, local) in locals.iter_mut().take(params.len()).enumerate() {
                *local = Some((assignment >> i) & 1 != 0);
            }
            let mut evaluate = |locals: &mut [Option<bool>]| -> Result<bool, &'static str> {
                for stmt in &f.body.stmts {
                    let Stmt::Let(id, init) = stmt else { return Err("unsupported statement") };
                    let local = f.locals.get(*id).ok_or("unknown local")?;
                    if local.ty != Type::Int || local.kind != LocalKind::Let {
                        return Err("only immutable integer bindings are supported");
                    }
                    let value = bit_value(init, locals, bit, &mut nodes)?;
                    locals[*id] = Some(value);
                }
                Ok(bit_value(left, locals, bit, &mut nodes)? == bit_value(right, locals, bit, &mut nodes)?)
            };
            checked += 1;
            let equal = match evaluate(&mut locals) {
                Ok(equal) => equal,
                Err(reason) => {
                    report["reason"] = json!(reason);
                    report["checked_bit_assignments"] = json!(checked);
                    report["expression_visits"] = json!(nodes);
                    return Ok(report);
                }
            };
            if !equal {
                let witness = params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let value = if (assignment >> i) & 1 != 0 { (1_u64 << bit) as i64 } else { 0 };
                        (p.name.clone(), json!(value))
                    })
                    .collect::<serde_json::Map<_, _>>();
                report["status"] = json!("disproved");
                report["reason"] = json!("bitwise equality is false");
                report["counterexample"] = Value::Object(witness);
                report["checked_bit_assignments"] = json!(checked);
                report["expression_visits"] = json!(nodes);
                return Ok(report);
            }
        }
    }
    report["status"] = json!("proved");
    report["checked_bit_assignments"] = json!(checked);
    report["expression_visits"] = json!(nodes);
    Ok(report)
}

mod symbolic;

/// Exact full-width scalar verification using reduced ordered BDDs.
/// The solver proves its documented checked-HIR fragment, not backend equivalence.
pub fn prove_symbolic(root: &Path, symbol: &str) -> Result<Value, Error> {
    let (program, map) = check(root)?;
    prove_symbolic_program(&program, &map, symbol)
}

pub fn prove_symbolic_program(program: &Program, map: &SourceMap, symbol: &str) -> Result<Value, Error> {
    symbolic::prove(program, map, symbol, None)
}

/// Full-width symbolic verification under a separately named checked predicate.
/// A trapping or empty precondition is never accepted as a successful proof.
pub fn prove_contract(root: &Path, symbol: &str, assumption: &str) -> Result<Value, Error> {
    let (program, map) = check(root)?;
    symbolic::prove(&program, &map, symbol, Some(assumption))
}

/// Reproducible generated property cases. Unlike prove(), a passing sample
/// never establishes correctness over the entire input domain.
pub const DEFAULT_SAMPLE_CASES: usize = 256;
pub const DEFAULT_SAMPLE_SEED: u64 = 0x716f_7265;

fn sample_random(seed: &mut u64) -> u64 {
    *seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *seed;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn sampled_case(program: &Program, ir: &Module, id: usize, args: &[i64], fuel: &mut Fuel) -> Eval<()> {
    fuel.case = 0;
    match execute(program, ir, id, args, fuel, 0) {
        Ok(Some(1)) => Ok(()),
        Ok(Some(0)) => Err(counterexample("property returned false")),
        Ok(_) => Err(unknown("property did not return a valid boolean")),
        Err(e) => Err(e),
    }
}

/// Reduce a failing input towards zero, preserving the original failure
/// reason. It is a bounded greedy shrinker, not a globally minimal witness.
fn shrink_sample(program: &Program, ir: &Module, id: usize, witness: &mut [i64], reason: &str, fuel: &mut Fuel) -> usize {
    let mut attempts = 0;
    let mut progress = true;
    while progress && attempts < 256 {
        progress = false;
        for index in 0..witness.len() {
            let old = witness[index];
            for candidate in [0, old.signum(), old / 2] {
                if candidate.unsigned_abs() >= old.unsigned_abs() || attempts >= 256 {
                    continue;
                }
                witness[index] = candidate;
                attempts += 1;
                if matches!(sampled_case(program, ir, id, witness, fuel), Err(Failure::Counterexample(ref r)) if r == reason) {
                    progress = true;
                    break;
                }
                witness[index] = old;
            }
            if fuel.total >= MAX_TOTAL_STEPS {
                return attempts;
            }
        }
    }
    attempts
}

fn sample_program(program: &Program, map: &SourceMap, symbol: &str, cases: usize, seed: u64) -> Result<Value, Error> {
    let (id, f) = program
        .functions
        .iter()
        .enumerate()
        .find(|(_, f)| f.name == symbol)
        .ok_or_else(|| Error::Other(format!("unknown property '{symbol}'")))?;
    if f.ret != Type::Bool || f.locals[..f.params].iter().any(|l| !scalar(&l.ty) || matches!(l.kind, LocalKind::Ref { .. })) {
        return Err(Error::Other("property must return bool and take only by-value int/bool parameters".into()));
    }
    if cases == 0 || cases > MAX_CASES || f.params > 64 {
        return Err(Error::Other(format!("sampling requires 1..={MAX_CASES} cases and at most 64 parameters")));
    }
    let parameters = &f.locals[..f.params];
    let edges = [0, 1, -1, 2, -2, i64::MIN, i64::MAX, 63, 64, -64];
    let mut rng = seed;
    let ir = qore_ir::lower(program, map);
    let mut fuel = Fuel { case: 0, total: 0 };
    let mut report = json!({"schema":1,"method":"seeded_ir_sampling","symbol":symbol,"seed":seed,
        "status":"passed","proof":false,"requested_cases":cases,"checked_cases":0,"execution_steps":0,
        "shrink_attempts":0,"original_counterexample":null,"counterexample":null,"reason":null});
    let witness = |args: &[i64]| -> Vec<Value> {
        parameters
            .iter()
            .zip(args)
            .map(|(p, n)| json!({"name":p.name,"value":if p.ty == Type::Bool {json!(*n != 0)} else {json!(n)}}))
            .collect()
    };
    for case in 0..cases {
        let mut args: Vec<i64> = parameters
            .iter()
            .enumerate()
            .map(|(index, p)| {
                if p.ty == Type::Bool {
                    if case < 2 {
                        case as i64
                    } else {
                        (sample_random(&mut rng) & 1) as i64
                    }
                } else if case < edges.len() {
                    edges[(case + index) % edges.len()]
                } else {
                    sample_random(&mut rng) as i64
                }
            })
            .collect();
        let result = sampled_case(program, &ir, id, &args, &mut fuel);
        report["checked_cases"] = json!(case + 1);
        if let Err(failure) = result {
            match failure {
                Failure::Counterexample(reason) => {
                    report["status"] = json!("failed");
                    report["original_counterexample"] = json!(witness(&args));
                    report["shrink_attempts"] = json!(shrink_sample(program, &ir, id, &mut args, &reason, &mut fuel));
                    report["counterexample"] = json!(witness(&args));
                    report["reason"] = json!(reason);
                }
                Failure::Unknown(reason) => {
                    report["status"] = json!("unknown");
                    report["reason"] = json!(reason);
                }
            }
            break;
        }
    }
    report["execution_steps"] = json!(fuel.total);
    Ok(report)
}

pub fn sample(root: &Path, symbol: &str, cases: usize, seed: u64) -> Result<Value, Error> {
    let run = |path: &Path| {
        let (program, map) = check(path)?;
        sample_program(&program, &map, symbol, cases, seed)
    };
    if root.is_dir() {
        crate::package::with_entry(root, run)
    } else {
        run(root)
    }
}
