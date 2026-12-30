//! Code generation backends. A backend turns an IR module into a native object
//! file; LLVM or MLIR backends would implement the same trait.

pub mod c;
mod counted;
mod cranelift;
mod inline;
mod slots;
mod steady;

pub use cranelift::CraneliftBackend;

/// Counts from the exact same proof pass used by the native backend.
#[derive(Debug, Clone, Copy)]
pub struct SlotPromotionStats {
    pub slots: usize,
    pub promoted: usize,
    pub stack: usize,
}

/// Inspect one function without generating or executing machine code.
pub fn slot_promotion_stats(function: &qore_ir::Function) -> SlotPromotionStats {
    let plan = slots::analyze(function);
    let slots = function.slots.len();
    let promoted = plan.types.iter().filter(|ty| ty.is_some()).count();
    SlotPromotionStats { slots, promoted, stack: slots - promoted }
}

/// C source of the runtime that must be linked with every object file.
pub const RUNTIME_C: &str = include_str!("../runtime/qore_rt.c");

pub trait Backend {
    /// Emit a relocatable object file for the host target.
    fn emit_object(&self, module: &qore_ir::Module) -> Result<Vec<u8>, String>;
}
