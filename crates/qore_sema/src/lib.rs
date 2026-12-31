//! Name resolution, type checking and ownership checking.
//! Input: a fully loaded AST. Output: a typed program (`hir::Program`).

pub use qore_syntax::ast as ast_ops;

mod check;
mod consteval;
pub mod hir;
mod items;
pub mod library;
mod moveck;
mod specialize;

use qore_diag::{Diagnostic, Span};
use qore_syntax::ast::Item;

/// Rounds of working out type arguments before giving up. Each round settles
/// at least one use, and nearly always every use it can reach.
const MAX_ROUNDS: usize = 200;

/// Check a whole program. `items` are the root module's items with every
/// `mod name` already loaded.
pub fn analyze(items: &[Item]) -> Result<hir::Program, Vec<Diagnostic>> {
    let mut templates = items::Items::default();
    let mut errors = Vec::new();
    templates.collect("", items, &mut errors);
    items::check_methods(&templates, &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut inferred = specialize::Inferred::new();
    let mut rounds = 0;
    let mut program = loop {
        let expanded = specialize::expand(items, &inferred)?;
        let (items, instances) = match &expanded {
            Some(e) => (e.items.as_slice(), Some(&e.instances)),
            None => (items, None),
        };
        match check::check_program(items, &templates, instances) {
            Ok(program) => break program,
            Err(check::Failure::Errors(errors)) => return Err(errors),
            Err(check::Failure::Inferred(more)) => inferred.extend(more),
        }
        rounds += 1;
        if rounds == MAX_ROUNDS {
            return Err(vec![Diagnostic::new("E0250", Span::default(), "type arguments take too long to work out; write some of them")]);
        }
    };
    let mut errors = moveck::check(&program);
    if errors.is_empty() {
        program.functions.shrink_to_fit();
        Ok(program)
    } else {
        errors.sort_by_key(|d| (d.span.file, d.span.start, d.code));
        errors.dedup();
        Err(errors)
    }
}
