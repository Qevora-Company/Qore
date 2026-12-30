//! Compile-time evaluation of `const` initializers and array lengths.

use crate::items::{Items, SymbolKind};
use qore_diag::Diagnostic;
use qore_syntax::ast::{self, BinOp, ExprKind, UnOp};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
}

#[derive(Default)]
pub struct Consts {
    cache: HashMap<usize, Option<Value>>,
    depth: u32,
}

impl Consts {
    pub fn eval(&mut self, items: &Items, module: &str, e: &ast::Expr) -> Result<Value, Diagnostic> {
        let fail = |m: &str| Diagnostic::new("E0206", e.span, m.to_string());
        Ok(match &e.kind {
            ExprKind::Int(v) => Value::Int(i64::try_from(*v).map_err(|_| fail("integer is out of range"))?),
            ExprKind::Float(v) => Value::Float(*v),
            ExprKind::Bool(v) => Value::Bool(*v),
            ExprKind::Str(v) => Value::Str(v.clone()),
            ExprKind::Path(p) => match items.resolve(module, &p.segments)? {
                Some(SymbolKind::Const(id)) => self.item(items, id)?.ok_or_else(|| fail("constant could not be evaluated"))?,
                _ => return Err(fail("only constants can be used here")),
            },
            ExprKind::Unary(op, inner) => {
                if let (UnOp::Neg, ExprKind::Int(v)) = (op, &inner.kind) {
                    return 0i64.checked_sub_unsigned(*v).map(Value::Int).ok_or_else(|| fail("integer is out of range"));
                }
                match (op, self.eval(items, module, inner)?) {
                    (UnOp::Neg, Value::Int(v)) => Value::Int(v.checked_neg().ok_or_else(|| fail("overflow in constant"))?),
                    (UnOp::Neg, Value::Float(v)) => Value::Float(-v),
                    (UnOp::Not, Value::Bool(v)) => Value::Bool(!v),
                    (UnOp::BitNot, Value::Int(v)) => Value::Int(!v),
                    _ => return Err(fail("invalid operand in constant")),
                }
            }
            ExprKind::Binary(op, l, r) => {
                let l = self.eval(items, module, l)?;
                let r = self.eval(items, module, r)?;
                match (l, r) {
                    (Value::Int(a), Value::Int(b)) => {
                        let arith = |v: Option<i64>| v.map(Value::Int).ok_or_else(|| fail("overflow or division by zero in constant"));
                        match op {
                            BinOp::Add => arith(a.checked_add(b))?,
                            BinOp::Sub => arith(a.checked_sub(b))?,
                            BinOp::Mul => arith(a.checked_mul(b))?,
                            BinOp::Div => arith(a.checked_div(b))?,
                            BinOp::Rem => arith(a.checked_rem(b))?,
                            BinOp::BitAnd => Value::Int(a & b),
                            BinOp::BitOr => Value::Int(a | b),
                            BinOp::BitXor => Value::Int(a ^ b),
                            BinOp::Shl | BinOp::Shr => {
                                let count = u32::try_from(b).ok().filter(|&n| n < 64).ok_or_else(|| fail("shift count must be 0..63"))?;
                                Value::Int(if *op == BinOp::Shl { a << count } else { a >> count })
                            }
                            BinOp::Eq => Value::Bool(a == b),
                            BinOp::Ne => Value::Bool(a != b),
                            BinOp::Lt => Value::Bool(a < b),
                            BinOp::Le => Value::Bool(a <= b),
                            BinOp::Gt => Value::Bool(a > b),
                            BinOp::Ge => Value::Bool(a >= b),
                            _ => return Err(fail("invalid operator for int")),
                        }
                    }
                    (Value::Float(a), Value::Float(b)) => match op {
                        BinOp::Add => Value::Float(a + b),
                        BinOp::Sub => Value::Float(a - b),
                        BinOp::Mul => Value::Float(a * b),
                        BinOp::Div => Value::Float(a / b),
                        _ => return Err(fail("invalid operator for float constant")),
                    },
                    (Value::Bool(a), Value::Bool(b)) => match op {
                        BinOp::And => Value::Bool(a && b),
                        BinOp::Or => Value::Bool(a || b),
                        BinOp::Eq => Value::Bool(a == b),
                        BinOp::Ne => Value::Bool(a != b),
                        _ => return Err(fail("invalid operator for bool")),
                    },
                    _ => return Err(fail("mismatched types in constant")),
                }
            }
            _ => return Err(fail("this expression is not allowed in a constant")),
        })
    }

    /// Value of the `id`th constant. `None` after its error has been reported.
    pub fn item(&mut self, items: &Items, id: usize) -> Result<Option<Value>, Diagnostic> {
        if let Some(v) = self.cache.get(&id) {
            return Ok(v.clone());
        }
        let decl = &items.consts[id];
        let ast::ItemKind::Const { value, .. } = &decl.item.kind else { return Ok(None) };
        self.depth += 1;
        if self.depth > 100 {
            return Err(Diagnostic::new("E0206", decl.item.name.span, "constant definitions are too deeply chained"));
        }
        // Marks the constant as in progress, which makes cycles fail.
        self.cache.insert(id, None);
        let result = self.eval(items, &decl.module, value);
        self.depth -= 1;
        let v = result?;
        self.cache.insert(id, Some(v.clone()));
        Ok(Some(v))
    }
}
