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
const LIBRARY_C: [&str; 7] = [
    include_str!("../runtime/qore_lib.c"),
    include_str!("../runtime/qore_web.c"),
    include_str!("../runtime/qore_os.c"),
    include_str!("../runtime/qore_window.c"),
    include_str!("../runtime/qore_learn.c"),
    include_str!("../runtime/qore_ai.c"),
    include_str!("../runtime/qore_game.c"),
];

/// C source for programs that `spawn`. It comes last.
const TASKS_C: &str = include_str!("../runtime/qore_task.c");

/// Comes first in programs that `spawn`.
const THREADS_C: &str = "#define QORE_THREADS 1\n";

/// The library of programs for the browser, where there are no files, other
/// programs or sockets. `WASM_C` stands in for the C library.
pub const WASM_C: &str = include_str!("../runtime/qore_wasm.c");
const WASM_LIBRARY_C: [&str; 3] =
    [include_str!("../runtime/qore_lib.c"), include_str!("../runtime/qore_learn.c"), include_str!("../runtime/qore_game.c")];

/// What starts such a program, in a page or elsewhere.
pub const WASM_JS: &str = include_str!("../runtime/qore_wasm.js");

/// The page around it.
pub const WASM_HTML: &str = include_str!("../runtime/qore_wasm.html");

/// C source of the runtime of a program for the browser, or what it uses that
/// does not work there.
pub(crate) fn wasm_runtime_c(ir: &qore_ir::Module) -> Result<String, String> {
    if uses_tasks(ir) {
        return Err("`spawn` does not work in WebAssembly".into());
    }
    const WORKS: [&str; 12] =
        ["text::", "_list::", "_json::", "json::", "math::", "random::", "game::", "time::", "ai::teach", "ai::guess", "ai::sure", "db::"];
    for inst in ir.functions.iter().flat_map(|f| &f.blocks).flat_map(|b| &b.insts) {
        let qore_ir::Inst::Runtime { function: qore_ir::RuntimeFn::Lib(f), .. } = inst else { continue };
        let name = f.get().name;
        if name == "db::open" || !WORKS.iter().any(|w| name.starts_with(w)) {
            return Err(format!("`{name}` does not work in WebAssembly, which has no files, programs or servers"));
        }
    }
    let mut out = [WASM_C, RUNTIME_C].concat();
    if uses_library(ir) {
        WASM_LIBRARY_C.iter().for_each(|part| out.push_str(part));
    }
    Ok(out)
}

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
