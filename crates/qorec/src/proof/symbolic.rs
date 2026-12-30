//! Exact bounded-resource ROBDD bit-vector model checker for checked HIR.
//! Every supported operation is bit-blasted with explicit signed trap flags.
//! Unsupported syntax or exhausted resources never produce a proof.
use super::{execute, scalar, Failure, Fuel};
use crate::Error;
use qore_diag::SourceMap;
use qore_sema::ast_ops::{BinOp, UnOp};
use qore_sema::hir::{Block, Builtin, Expr, ExprKind, Function, LocalKind, Program, Stmt, Type};
use serde_json::{json, Value};
use std::collections::HashMap;

type Id = usize;
type Bits = [Id; 64];
type Eval<T> = Result<T, &'static str>;
const ZERO: Id = 0;
const ONE: Id = 1;
const MAX_NODES: usize = 200_000;
const MAX_STEPS: usize = 2_000_000;
const MAX_DEPTH: usize = 96;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Node {
    var: usize,
    lo: Id,
    hi: Id,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Op {
    And,
    Or,
    Xor,
}

struct Bdd {
    nodes: Vec<Node>,
    unique: HashMap<Node, Id>,
    memo: HashMap<(Op, Id, Id), Id>,
    steps: usize,
}

impl Bdd {
    fn new() -> Self {
        let terminal = Node { var: usize::MAX, lo: 0, hi: 0 };
        Self { nodes: vec![terminal; 2], unique: HashMap::new(), memo: HashMap::new(), steps: 0 }
    }

    fn charge(&mut self) -> Eval<()> {
        if self.steps >= MAX_STEPS {
            return Err("symbolic operation budget exhausted");
        }
        self.steps += 1;
        Ok(())
    }

    fn make(&mut self, var: usize, lo: Id, hi: Id) -> Eval<Id> {
        if lo == hi {
            return Ok(lo);
        }
        let node = Node { var, lo, hi };
        if let Some(&id) = self.unique.get(&node) {
            return Ok(id);
        }
        if self.nodes.len() >= MAX_NODES {
            return Err("BDD node budget exhausted");
        }
        let id = self.nodes.len();
        self.nodes.push(node);
        self.unique.insert(node, id);
        Ok(id)
    }

    fn variable(&mut self, var: usize) -> Eval<Id> {
        self.make(var, ZERO, ONE)
    }

    // Canonical, reduced ordered decision-diagram apply. Commutative operands
    // are normalized so equivalent subexpressions reuse the exact same node.
    fn apply(&mut self, op: Op, a: Id, b: Id) -> Eval<Id> {
        self.charge()?;
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        match (op, a, b) {
            (Op::And, ZERO, _) => return Ok(ZERO),
            (Op::And, ONE, b) => return Ok(b),
            (Op::Or, ZERO, b) | (Op::Xor, ZERO, b) => return Ok(b),
            (Op::Or, ONE, _) => return Ok(ONE),
            (Op::Xor, a, b) if a == b => return Ok(ZERO),
            (Op::And | Op::Or, a, b) if a == b => return Ok(a),
            _ => {}
        }
        if let Some(&id) = self.memo.get(&(op, a, b)) {
            return Ok(id);
        }
        let x = self.nodes[a];
        let y = self.nodes[b];
        let var = x.var.min(y.var);
        let (al, ah) = if x.var == var { (x.lo, x.hi) } else { (a, a) };
        let (bl, bh) = if y.var == var { (y.lo, y.hi) } else { (b, b) };
        let lo = self.apply(op, al, bl)?;
        let hi = self.apply(op, ah, bh)?;
        let id = self.make(var, lo, hi)?;
        self.memo.insert((op, a, b), id);
        Ok(id)
    }

    fn not(&mut self, x: Id) -> Eval<Id> {
        self.apply(Op::Xor, ONE, x)
    }

    fn select(&mut self, c: Id, yes: Id, no: Id) -> Eval<Id> {
        if yes == no {
            return Ok(yes);
        }
        let left = self.apply(Op::And, c, yes)?;
        let nc = self.not(c)?;
        let right = self.apply(Op::And, nc, no)?;
        self.apply(Op::Or, left, right)
    }

    fn any(&mut self, bits: &[Id]) -> Eval<Id> {
        bits.iter().try_fold(ZERO, |acc, &bit| self.apply(Op::Or, acc, bit))
    }

    fn eq(&mut self, a: &Bits, b: &Bits) -> Eval<Id> {
        let diff = self.words(Op::Xor, a, b)?;
        let any = self.any(&diff)?;
        self.not(any)
    }

    fn words(&mut self, op: Op, a: &Bits, b: &Bits) -> Eval<Bits> {
        let mut out = [ZERO; 64];
        for i in 0..64 {
            out[i] = self.apply(op, a[i], b[i])?;
        }
        Ok(out)
    }

    // Signed two's-complement comparison: the sign bit is biased, all other
    // bits compare unsigned. Fold LSB to MSB, giving later bits precedence.
    fn lt(&mut self, a: &Bits, b: &Bits) -> Eval<Id> {
        let mut less = ZERO;
        for i in 0..64 {
            let (x, y) = if i == 63 { (self.not(a[i])?, self.not(b[i])?) } else { (a[i], b[i]) };
            let nx = self.not(x)?;
            let here = self.apply(Op::And, nx, y)?;
            let diff = self.apply(Op::Xor, x, y)?;
            let eq = self.not(diff)?;
            let tail = self.apply(Op::And, eq, less)?;
            less = self.apply(Op::Or, here, tail)?;
        }
        Ok(less)
    }

    // Ripple carry with exact checked signed overflow. Subtraction uses
    // a + ~b + 1; comparison uses the original (not complemented) signs.
    fn add(&mut self, a: &Bits, b: &Bits, sub: bool) -> Eval<(Bits, Id)> {
        let mut carry = usize::from(sub);
        let mut out = [ZERO; 64];
        for i in 0..64 {
            let y = if sub { self.not(b[i])? } else { b[i] };
            let pair = self.apply(Op::Xor, a[i], y)?;
            out[i] = self.apply(Op::Xor, pair, carry)?;
            let both = self.apply(Op::And, a[i], y)?;
            let propagated = self.apply(Op::And, pair, carry)?;
            carry = self.apply(Op::Or, both, propagated)?;
        }
        let different = self.apply(Op::Xor, a[63], b[63])?;
        let signs = if sub { different } else { self.not(different)? };
        let changed = self.apply(Op::Xor, a[63], out[63])?;
        Ok((out, self.apply(Op::And, signs, changed)?))
    }

    // Six conditional stages implement the full 0..63 barrel shift. Any
    // higher bit (including a negative count's sign) means a runtime trap.
    fn shift(&mut self, a: &Bits, b: &Bits, right: bool) -> Eval<(Bits, Id)> {
        let mut out = *a;
        for (stage, &select) in b[..6].iter().enumerate() {
            let amount = 1 << stage;
            let old = out;
            for (i, value) in out.iter_mut().enumerate() {
                let shifted = if right {
                    if i + amount < 64 {
                        old[i + amount]
                    } else {
                        old[63]
                    }
                } else if i >= amount {
                    old[i - amount]
                } else {
                    ZERO
                };
                *value = self.select(select, shifted, old[i])?;
            }
        }
        Ok((out, self.any(&b[6..])?))
    }

    fn witness(&self, mut root: Id, variables: usize) -> Vec<bool> {
        let mut values = vec![false; variables];
        while root > ONE {
            let node = self.nodes[root];
            if node.lo != ZERO {
                root = node.lo;
            } else {
                values[node.var] = true;
                root = node.hi;
            }
        }
        values
    }
}

#[derive(Clone, Copy)]
struct Word {
    bits: Bits,
    trap: Id,
}

fn literal(n: i64) -> Bits {
    std::array::from_fn(|i| ((n as u64 >> i) & 1) as usize)
}

fn boolean(x: Id) -> Bits {
    let mut bits = [ZERO; 64];
    bits[0] = x;
    bits
}

struct Checker<'a> {
    bdd: Bdd,
    function: &'a Function,
}

impl Checker<'_> {
    fn block(&mut self, block: &Block, locals: &[Option<Bits>], depth: usize) -> Eval<Word> {
        if depth > MAX_DEPTH {
            return Err("symbolic expression depth limit exhausted");
        }
        let mut locals = locals.to_vec();
        let mut trap = ZERO;
        for stmt in &block.stmts {
            self.bdd.charge()?;
            match stmt {
                Stmt::Let(id, value) if self.function.locals[*id].kind == LocalKind::Let => {
                    let value = self.expr(value, &locals, depth + 1)?;
                    locals[*id] = Some(value.bits);
                    trap = self.bdd.apply(Op::Or, trap, value.trap)?;
                }
                Stmt::Expr(Expr { kind: ExprKind::Builtin(Builtin::Assert, args), .. }) if args.len() == 1 => {
                    let cond = self.expr(&args[0], &locals, depth + 1)?;
                    let fail = self.bdd.not(cond.bits[0])?;
                    let assertion = self.bdd.apply(Op::Or, fail, cond.trap)?;
                    trap = self.bdd.apply(Op::Or, trap, assertion)?;
                }
                _ => return Err("only immutable scalar bindings and assertions are supported"),
            }
        }
        let value = self.expr(block.tail.as_deref().ok_or("scalar block needs a tail expression")?, &locals, depth + 1)?;
        Ok(Word { bits: value.bits, trap: self.bdd.apply(Op::Or, trap, value.trap)? })
    }

    fn expr(&mut self, e: &Expr, locals: &[Option<Bits>], depth: usize) -> Eval<Word> {
        if depth > MAX_DEPTH {
            return Err("symbolic expression depth limit exhausted");
        }
        self.bdd.charge()?;
        if !scalar(&e.ty) {
            return Err("only int and bool expressions are supported");
        }
        let depth = depth + 1;
        let bits = match &e.kind {
            ExprKind::Int(n) => literal(*n),
            ExprKind::Bool(n) => literal(i64::from(*n)),
            ExprKind::Local(id) => locals.get(*id).copied().flatten().ok_or("unknown symbolic binding")?,
            ExprKind::Block(block) => return self.block(block, locals, depth),
            ExprKind::Unary(op, value) => {
                let mut value = self.expr(value, locals, depth)?;
                let bdd = &mut self.bdd;
                match op {
                    UnOp::Not => value.bits = boolean(bdd.not(value.bits[0])?),
                    UnOp::BitNot => {
                        for bit in &mut value.bits {
                            *bit = bdd.not(*bit)?;
                        }
                    }
                    UnOp::Neg => {
                        let (bits, overflow) = bdd.add(&[ZERO; 64], &value.bits, true)?;
                        value.bits = bits;
                        value.trap = bdd.apply(Op::Or, value.trap, overflow)?;
                    }
                }
                return Ok(value);
            }
            ExprKind::Binary(op, lhs, rhs) => {
                let a = self.expr(lhs, locals, depth)?;
                let b = self.expr(rhs, locals, depth)?;
                return self.binary(*op, a, b);
            }
            ExprKind::If { cond, then, otherwise: Some(otherwise) } => {
                let cond = self.expr(cond, locals, depth)?;
                let a = self.block(then, locals, depth)?;
                let b = self.expr(otherwise, locals, depth)?;
                let bdd = &mut self.bdd;
                let mut bits = [ZERO; 64];
                for (i, out) in bits.iter_mut().enumerate() {
                    *out = bdd.select(cond.bits[0], a.bits[i], b.bits[i])?;
                }
                let branch_trap = bdd.select(cond.bits[0], a.trap, b.trap)?;
                return Ok(Word { bits, trap: bdd.apply(Op::Or, cond.trap, branch_trap)? });
            }
            _ => return Err("unsupported symbolic expression (calls, effects or non-scalar values)"),
        };
        Ok(Word { bits, trap: ZERO })
    }

    fn binary(&mut self, op: BinOp, a: Word, b: Word) -> Eval<Word> {
        let bdd = &mut self.bdd;
        if matches!(op, BinOp::And | BinOp::Or) {
            let (logic, gate) = if op == BinOp::And { (Op::And, a.bits[0]) } else { (Op::Or, bdd.not(a.bits[0])?) };
            let bits = boolean(bdd.apply(logic, a.bits[0], b.bits[0])?);
            let right_trap = bdd.apply(Op::And, gate, b.trap)?;
            return Ok(Word { bits, trap: bdd.apply(Op::Or, a.trap, right_trap)? });
        }
        let mut trap = bdd.apply(Op::Or, a.trap, b.trap)?;
        let (bits, extra) = match op {
            BinOp::Add | BinOp::Sub => bdd.add(&a.bits, &b.bits, op == BinOp::Sub)?,
            BinOp::Shl | BinOp::Shr => bdd.shift(&a.bits, &b.bits, op == BinOp::Shr)?,
            BinOp::BitAnd => (bdd.words(Op::And, &a.bits, &b.bits)?, ZERO),
            BinOp::BitOr => (bdd.words(Op::Or, &a.bits, &b.bits)?, ZERO),
            BinOp::BitXor => (bdd.words(Op::Xor, &a.bits, &b.bits)?, ZERO),
            BinOp::Eq | BinOp::Ne => {
                let eq = bdd.eq(&a.bits, &b.bits)?;
                (boolean(if op == BinOp::Eq { eq } else { bdd.not(eq)? }), ZERO)
            }
            BinOp::Lt | BinOp::Ge => {
                let lt = bdd.lt(&a.bits, &b.bits)?;
                (boolean(if op == BinOp::Lt { lt } else { bdd.not(lt)? }), ZERO)
            }
            BinOp::Gt | BinOp::Le => {
                let gt = bdd.lt(&b.bits, &a.bits)?;
                (boolean(if op == BinOp::Gt { gt } else { bdd.not(gt)? }), ZERO)
            }
            _ => return Err("symbolic multiplication, division and remainder are not supported"),
        };
        trap = bdd.apply(Op::Or, trap, extra)?;
        Ok(Word { bits, trap })
    }
}

pub(super) fn prove(program: &Program, map: &SourceMap, symbol: &str, assumption: Option<&str>) -> Result<Value, Error> {
    let (id, function) = program
        .functions
        .iter()
        .enumerate()
        .find(|(_, f)| f.name == symbol)
        .ok_or_else(|| Error::Other(format!("unknown property `{symbol}`")))?;
    let params = &function.locals[..function.params];
    if function.ret != Type::Bool || params.iter().any(|l| !scalar(&l.ty) || matches!(l.kind, LocalKind::Ref { .. })) {
        return Err(Error::Other("symbolic property must return bool and take only by-value int/bool parameters".into()));
    }
    if params.len() > 8 || function.locals.len() > 128 {
        return Err(Error::Other("symbolic proof supports at most 8 parameters and 128 local bindings".into()));
    }
    let precondition = if let Some(name) = assumption {
        let (index, pre) = program
            .functions
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == name)
            .ok_or_else(|| Error::Other(format!("unknown precondition {name}")))?;
        let inputs = &pre.locals[..pre.params];
        if pre.ret != Type::Bool
            || inputs.len() != params.len()
            || pre.locals.len() > 128
            || inputs.iter().zip(params).any(|(a, b)| a.ty != b.ty || matches!(a.kind, LocalKind::Ref { .. }))
        {
            return Err(Error::Other("precondition must have the same scalar parameter types and bool return as the property".into()));
        }
        Some((index, pre))
    } else {
        None
    };
    let exponent: usize = params.iter().map(|p| if p.ty == Type::Bool { 1 } else { 64 }).sum();
    let mut checker = Checker { bdd: Bdd::new(), function };
    let mut report = json!({"schema":1,"method":"symbolic_robdd_hir","symbol":symbol,"status":"unknown",
        "domain":"all_signed_64_bit_values_and_booleans","input_space_exponent":exponent,"assumption":assumption,"assumption_nonempty":null,
        "bdd_nodes":0,"operations":0,"counterexample":null,"reason":null,"ir_replay":null});
    // Interleave integer inputs by bit position (carry circuits stay compact).
    // Boolean variables occupy the first bit layer alongside the integer LSBs.
    let mut variables = vec![[None; 64]; params.len()];
    let mut next = 0;
    for bit in 0..64 {
        for (p, row) in params.iter().zip(&mut variables) {
            if p.ty == Type::Int || bit == 0 {
                row[bit] = Some(next);
                next += 1;
            }
        }
    }
    let result = (|| -> Eval<(Id, Id)> {
        let mut inputs = Vec::new();
        for row in &variables {
            let mut bits = [ZERO; 64];
            for (bit, var) in row.iter().enumerate() {
                if let Some(var) = var {
                    bits[bit] = checker.bdd.variable(*var)?;
                }
            }
            inputs.push(Some(bits));
        }
        let mut trap = ZERO;
        let mut domain = ONE;
        if let Some((_, pre)) = precondition {
            checker.function = pre;
            let mut locals = inputs.clone();
            locals.resize(pre.locals.len(), None);
            let output = checker.block(&pre.body, &locals, 0)?;
            trap = output.trap;
            let valid = checker.bdd.not(trap)?;
            domain = checker.bdd.apply(Op::And, output.bits[0], valid)?;
        }
        checker.function = function;
        let mut locals = inputs;
        locals.resize(function.locals.len(), None);
        let output = checker.block(&function.body, &locals, 0)?;
        let false_value = checker.bdd.not(output.bits[0])?;
        let failure = checker.bdd.apply(Op::Or, output.trap, false_value)?;
        let within = checker.bdd.apply(Op::And, domain, failure)?;
        let root = checker.bdd.apply(Op::Or, trap, within)?;
        Ok((root, domain))
    })();
    report["bdd_nodes"] = json!(checker.bdd.nodes.len());
    report["operations"] = json!(checker.bdd.steps);
    if let Ok((_, domain)) = &result {
        report["assumption_nonempty"] = json!(*domain != ZERO);
    }
    match result {
        Err(reason) => report["reason"] = json!(reason),
        Ok((ZERO, ZERO)) => report["reason"] = json!("precondition has an empty domain; refusing vacuous proof"),
        Ok((ZERO, _)) => report["status"] = json!("proved"),
        Ok((root, _)) => {
            let assignment = checker.bdd.witness(root, next);
            let args: Vec<i64> = variables
                .iter()
                .map(|row| {
                    row.iter().enumerate().fold(0_u64, |acc, (bit, var)| acc | (u64::from(var.is_some_and(|n| assignment[n])) << bit))
                        as i64
                })
                .collect();
            let ir = qore_ir::lower(program, map);
            let mut fuel = Fuel { case: 0, total: 0 };
            let allowed =
                if let Some((pre_id, _)) = precondition { execute(program, &ir, pre_id, &args, &mut fuel, 0) } else { Ok(Some(1)) };
            let reason = match allowed {
                Err(Failure::Counterexample(reason)) => Some(format!("precondition trapped: {reason}")),
                Ok(Some(1)) => match execute(program, &ir, id, &args, &mut fuel, 0) {
                    Ok(Some(0)) => Some("property returned false".to_string()),
                    Err(Failure::Counterexample(reason)) => Some(reason),
                    _ => None,
                },
                _ => None,
            };
            if let Some(reason) = reason {
                report["status"] = json!("disproved");
                report["reason"] = json!(reason);
                report["ir_replay"] = json!("confirmed");
                report["counterexample"] = Value::Object(
                    params
                        .iter()
                        .zip(args)
                        .map(|(p, n)| (p.name.clone(), if p.ty == Type::Bool { json!(n != 0) } else { json!(n) }))
                        .collect(),
                );
            } else {
                report["reason"] = json!("symbolic witness could not be confirmed by the lowered IR");
                report["ir_replay"] = json!("inconclusive");
            }
        }
    }
    Ok(report)
}
