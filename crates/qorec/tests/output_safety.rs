use qorec::TempDir;
use std::process::Command;

#[test]
fn cannot_overwrite_root_or_module() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("main.qore");
    let module = dir.path().join("util.qore");
    let main_source = "mod util\nfn main() { print(util::answer()) }\n";
    let module_source = "pub fn answer() -> int { 42 }\n";
    std::fs::write(&root, main_source).unwrap();
    std::fs::write(&module, module_source).unwrap();
    for path in [&root, &module] {
        assert!(qorec::build(&root, path).is_err());
        assert!(qorec::write_object(&root, path).is_err());
    }
    assert_eq!(std::fs::read_to_string(&root).unwrap(), main_source);
    assert_eq!(std::fs::read_to_string(&module).unwrap(), module_source);
}

#[test]
fn failed_link_preserves_existing_output_and_success_replaces_it() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("main.qore");
    let output = dir.path().join(if cfg!(windows) { "test.exe" } else { "test" });
    std::fs::write(&root, "fn main() { print(42) }\n").unwrap();
    std::fs::write(&output, b"previous artifact").unwrap();

    let status = Command::new(env!("CARGO_BIN_EXE_qorec"))
        .arg(&root)
        .arg("-o")
        .arg(&output)
        .env("QORE_CC", dir.path().join("nonexistent-cc"))
        .output()
        .unwrap();
    assert!(!status.status.success());
    assert_eq!(std::fs::read(&output).unwrap(), b"previous artifact");

    qorec::build(&root, &output).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success());
    assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "42");

    let object = dir.path().join("test.o");
    qorec::write_object(&root, &object).unwrap();
    assert!(std::fs::metadata(&object).unwrap().len() > 0);
}

#[cfg(unix)]
#[test]
fn symlink_to_source_is_rejected() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("main.qore");
    let alias = dir.path().join("out");
    let source = "fn main() {}\n";
    std::fs::write(&root, source).unwrap();
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    assert!(qorec::write_object(&root, &alias).is_err());
    assert_eq!(std::fs::read_to_string(&root).unwrap(), source);
}

#[test]
fn native_runtime_and_source_fallback_produce_the_same_result() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("main.qore");
    let program = "fn main() { print(42)\n print(\"runtime parity\") }\n";
    std::fs::write(&root, program).unwrap();
    for source_mode in [false, true] {
        let executable = dir.path().join(if cfg!(windows) { "runtime.exe" } else { "runtime" });
        let mut compiler = Command::new(env!("CARGO_BIN_EXE_qorec"));
        compiler.arg(&root).arg("-o").arg(&executable);
        if source_mode {
            compiler.env("QORE_RUNTIME_SOURCE", "1");
        } else {
            compiler.env_remove("QORE_RUNTIME_SOURCE");
        }
        assert!(compiler.status().unwrap().success());
        let output = Command::new(executable).output().unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"), "42\nruntime parity\n");
    }
}
