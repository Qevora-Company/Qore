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
const LIBRARY_C: [&str; 5] = [
    include_str!("../runtime/qore_lib.c"),
    include_str!("../runtime/qore_web.c"),
    include_str!("../runtime/qore_os.c"),
    include_str!("../runtime/qore_window.c"),
    include_str!("../runtime/qore_ai.c"),
];

/// C source for programs that `spawn`. It comes last.
const TASKS_C: &str = include_str!("../runtime/qore_task.c");

/// Comes first in programs that `spawn`.
const THREADS_C: &str = "#define QORE_THREADS 1\n";

/// Whether the program calls the library.
pub fn uses_library(ir: &qore_ir::Module) -> bool {
    let insts = || ir.functions.iter().flat_map(|f| &f.blocks).flat_map(|b| &b.insts);
    insts().any(|i| matches!(i, qore_ir::Inst::Runtime { function: qore_ir::RuntimeFn::Lib(_), .. }))
}

/// Whether the program has tasks, which run on threads.
pub fn uses_tasks(ir: &qore_ir::Module) -> bool {
    let insts = || ir.functions.iter().flat_map(|f| &f.blocks).flat_map(|b| &b.insts);
    insts().any(|i| {
        use qore_ir::RuntimeFn::{TaskDone, TaskFree, TaskNew, TaskStart, TaskWait};
        let qore_ir::Inst::Runtime { function, .. } = i else { return false };
        matches!(function, TaskNew | TaskStart(_) | TaskWait | TaskFree | TaskDone)
    })
}

/// C source of everything that the program needs at run time.
pub fn runtime_c(ir: &qore_ir::Module) -> String {
    let tasks = uses_tasks(ir);
    let mut out = String::from(if tasks { THREADS_C } else { "" });
    out.push_str(RUNTIME_C);
    if uses_library(ir) {
        LIBRARY_C.iter().for_each(|part| out.push_str(part));
    }
    out.push_str(if tasks { TASKS_C } else { "" });
    out
}

pub trait Backend {
    /// Emit a relocatable object file for the host target.
    fn emit_object(&self, module: &qore_ir::Module) -> Result<Vec<u8>, String>;
}
