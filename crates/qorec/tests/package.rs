use qorec::{package, TempDir};
use std::fs;
use std::path::Path;
use std::process::Command;

fn put(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn locked_transitive_dependency_and_standard_library() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    put(root, "qore.json", r#"{"schema":1,"name":"app","version":"0.1.0","entry":"main.qore","dependencies":{"calc":"1.0.0"}}"#);
    put(root, "main.qore", "mod calc\nmod std\nfn main() {\n print(calc::answer())\n print(std::gcd(24,18))\n print(std::pow(2,10))\n var xs: vec[int] = vec_new()\n vec_push(xs, 7)\n vec_push(xs, 9)\n print(std::vector_sum(&xs))\n print(std::vector_contains(&xs, 9))\n}\n");
    put(
        root,
        "vendor/calc/qore.json",
        r#"{"schema":1,"name":"calc","version":"1.0.0","entry":"lib.qore","dependencies":{"base":"1.0.0"}}"#,
    );
    put(root, "vendor/calc/lib.qore", "mod base\npub fn answer() -> int { base::value() + 2 }\n");
    put(root, "vendor/calc/vendor/base/qore.json", r#"{"schema":1,"name":"base","version":"1.0.0","entry":"lib.qore"}"#);
    put(root, "vendor/calc/vendor/base/lib.qore", "pub fn value() -> int { 40 }\n");
    assert!(package::check(root).is_err());
    package::lock(root).unwrap();
    let first = fs::read(root.join("qore.lock")).unwrap();
    package::lock(root).unwrap();
    assert_eq!(first, fs::read(root.join("qore.lock")).unwrap());
    package::check(root).unwrap();
    let binary = package::build(root).unwrap();
    let out = Command::new(binary).output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"), "42\n6\n1024\n16\ntrue\n");
    put(root, "vendor/calc/vendor/base/lib.qore", "pub fn value() -> int { 70 }\n");
    assert!(package::check(root).is_err());
    assert_eq!(first, fs::read(root.join("qore.lock")).unwrap());
    package::lock(root).unwrap();
    package::check(root).unwrap();
}

#[test]
fn rejects_path_traversal_and_reserved_modules() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    put(root, "qore.json", r#"{"schema":1,"name":"app","version":"0.1.0","entry":"../main.qore"}"#);
    assert!(package::lock(root).is_err());
    put(root, "qore.json", r#"{"schema":1,"name":"app","version":"0.1.0","entry":"main.qore"}"#);
    put(root, "main.qore", "fn main() {}\n");
    put(root, "std.qore", "pub fn bad() {}\n");
    assert!(package::lock(root).is_err());
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_package_file() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    put(root, "qore.json", r#"{"schema":1,"name":"app","version":"0.1.0","entry":"main.qore"}"#);
    put(root, "main.qore", "fn main() {}\n");
    std::os::unix::fs::symlink(root.join("main.qore"), root.join("other.qore")).unwrap();
    assert!(package::lock(root).is_err());
}
