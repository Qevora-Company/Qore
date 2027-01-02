//! Embed host-native runtime objects where supported. This moves the costly
//! C compilation out of every application build without a writable cache.
//! Other targets and custom C toolchains retain the source-link path.
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let folder = Path::new("../qore_codegen/runtime");
    println!("cargo:rerun-if-changed={}", folder.display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PATH");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let host = env::var("HOST").expect("Cargo HOST");
    let target = env::var("TARGET").expect("Cargo TARGET");
    let supported = host == target && target == "x86_64-unknown-linux-gnu";
    let read = |name: &str| fs::read_to_string(folder.join(name)).expect("read the runtime");
    let runtime = read("qore_rt.c");
    let parts = ["lib", "web", "os", "window", "learn", "ai", "game"].map(|part| read(&format!("qore_{part}.c")));
    let library = [runtime.as_str(), &parts.concat()].concat();
    let tasks = ["#define QORE_THREADS 1\n", &library, &read("qore_task.c")].concat();
    for (name, source) in [("qore-runtime", &runtime), ("qore-library", &library), ("qore-tasks", &tasks)] {
        let object = out.join(format!("{name}.o"));
        // Always replace the artifact, including when an earlier build succeeded.
        fs::write(&object, []).expect("create runtime placeholder");
        let path = out.join(format!("{name}.c"));
        fs::write(&path, source).expect("write the runtime");
        if supported && !compile(&path, &object) {
            println!("cargo:warning=Qore runtime embedding unavailable; application builds will compile C source");
        }
    }
}

fn compile(source: &Path, object: &Path) -> bool {
    ["cc", "clang", "gcc"].iter().any(|cc| {
        let result = Command::new(cc).args(["-O2", "-fPIC", "-c"]).arg(source).arg("-o").arg(object).output();
        let fine = result.is_ok_and(|r| r.status.success()) && fs::metadata(object).is_ok_and(|m| m.len() > 0);
        if !fine {
            fs::write(object, []).expect("reset runtime placeholder");
        }
        fine
    })
}
