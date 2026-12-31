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

/// C source of the library, which needs `RUNTIME_C` before it.
const LIBRARY_C: [&str; 2] = [include_str!("../runtime/qore_lib.c"), include_str!("../runtime/qore_web.c")];

/// Whether the program calls the library.
pub fn uses_library(ir: &qore_ir::Module) -> bool {
    let insts = || ir.functions.iter().flat_map(|f| &f.blocks).flat_map(|b| &b.insts);
    insts().any(|i| matches!(i, qore_ir::Inst::Runtime { function: qore_ir::RuntimeFn::Lib(_), .. }))
}

/// C source of everything that the program needs at run time.
pub fn runtime_c(ir: &qore_ir::Module) -> String {
    if uses_library(ir) {
        [RUNTIME_C, LIBRARY_C[0], LIBRARY_C[1]].concat()
    } else {
        RUNTIME_C.to_string()
    }
}

pub trait Backend {
    /// Emit a relocatable object file for the host target.
    fn emit_object(&self, module: &qore_ir::Module) -> Result<Vec<u8>, String>;
}
