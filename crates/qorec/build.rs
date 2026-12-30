//! Embed a host-native runtime object where supported. This moves the costly
//! C compilation out of every application build without a writable cache.
//! Other targets and custom C toolchains retain the source-link path.
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let source = PathBuf::from("../qore_codegen/runtime/qore_rt.c");
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PATH");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR")).join("qore-runtime.o");
    // Always replace the artifact, including when an earlier build succeeded.
    fs::write(&out, []).expect("create runtime placeholder");
    let host = env::var("HOST").expect("Cargo HOST");
    let target = env::var("TARGET").expect("Cargo TARGET");
    if host != target || target != "x86_64-unknown-linux-gnu" {
        return;
    }
    for cc in ["cc", "clang", "gcc"] {
        let result = Command::new(cc).args(["-O2", "-fPIC", "-c"]).arg(&source).arg("-o").arg(&out).output();
        if result.is_ok_and(|r| r.status.success()) && fs::metadata(&out).is_ok_and(|m| m.len() > 0) {
            return;
        }
        fs::write(&out, []).expect("reset runtime placeholder");
    }
    println!("cargo:warning=Qore runtime embedding unavailable; application builds will compile C source");
}
