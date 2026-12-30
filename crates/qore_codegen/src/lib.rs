//! Code generation backends. A backend turns an IR module into a native object
//! file; LLVM or MLIR backends would implement the same trait.

mod cranelift;
mod slots;

pub use cranelift::CraneliftBackend;

/// C source of the runtime that must be linked with every object file.
pub const RUNTIME_C: &str = include_str!("../runtime/qore_rt.c");

pub trait Backend {
    /// Emit a relocatable object file for the host target.
    fn emit_object(&self, module: &qore_ir::Module) -> Result<Vec<u8>, String>;
}
