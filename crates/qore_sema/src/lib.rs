//! Name resolution, type checking and ownership checking.
//! Input: a fully loaded AST. Output: a typed program (`hir::Program`).

pub use qore_syntax::ast as ast_ops;

mod check;
mod consteval;
pub mod hir;
mod items;
mod moveck;
mod specialize;

use qore_diag::Diagnostic;
use qore_syntax::ast::Item;

/// Check a whole program. `items` are the root module's items with every
/// `mod name` already loaded.
pub fn analyze(items: &[Item]) -> Result<hir::Program, Vec<Diagnostic>> {
    let expanded = specialize::expand(items)?;
    let mut program = check::check_program(expanded.as_deref().unwrap_or(items))?;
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
