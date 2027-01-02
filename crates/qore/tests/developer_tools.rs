//! End-to-end tests of the native toolchain's developer commands.
use std::path::Path;
use std::process::{Command, Output};

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_qore")).args(args).current_dir(dir).output().unwrap()
}

fn good(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn formatting_keeps_tokens_literals_and_program_behavior() {
    let temp = qorec::TempDir::new().unwrap();
    let dir = temp.path();
    let file = dir.join("main.qore");
    let source = "fn main(){\n\tlet number=4   \nprint(\"x {number} {{ literal }}\") // keep this\n}\n";
    std::fs::write(&file, source).unwrap();
    let before = good(dir, &["run", "main.qore"]);
    assert!(!run(dir, &["fmt", "main.qore", "--check"]).status.success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), source);
    good(dir, &["fmt", "main.qore"]);
    let formatted = std::fs::read_to_string(&file).unwrap();
    assert!(formatted.contains("fn main() {\n    let number = 4\n    print(\"x {number} {{ literal }}\") // keep this"));
    assert_eq!(good(dir, &["run", "main.qore"]), before);
    good(dir, &["fmt", "main.qore", "--check"]);
    good(dir, &["fmt", "main.qore"]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), formatted);
    std::fs::write(&file, "fn main() { let").unwrap();
    assert!(!run(dir, &["fmt", "main.qore"]).status.success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "fn main() { let");
}

#[test]
fn lint_uses_checked_bindings_and_docs_use_real_declarations() {
    let temp = qorec::TempDir::new().unwrap();
    let dir = temp.path();
    std::fs::write(
        dir.join("main.qore"),
        "/// Adds two numbers.\npub fn sum(a: int, b: int) -> int { a + b }\nfn main() {\n    let unused = 7\n    let _ignored = 8\n    let live = sum(1, 2)\n    print(live)\n}\n",
    )
    .unwrap();
    let report: serde_json::Value = serde_json::from_str(&good(dir, &["lint", "main.qore", "--message-format", "json"])).unwrap();
    let warnings = report["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{report}");
    assert_eq!(warnings[0]["code"], "W0001");
    assert!(warnings[0]["message"].as_str().unwrap().contains("unused"));
    assert!(!run(dir, &["lint", "main.qore", "--deny-warnings"]).status.success());
    let doc = good(dir, &["doc", "main.qore"]);
    assert!(doc.contains("pub fn sum(a: int, b: int) -> int"));
    assert!(doc.contains("Adds two numbers."));
    let json: serde_json::Value = serde_json::from_str(&good(dir, &["doc", "main.qore", "--message-format", "json"])).unwrap();
    assert_eq!(json["schema"], 1);
}

#[test]
fn local_registry_publish_install_lock_and_reject_overwrite() {
    let temp = qorec::TempDir::new().unwrap();
    let dir = temp.path();
    std::fs::create_dir(dir.join("registry")).unwrap();
    std::fs::create_dir(dir.join("numbers")).unwrap();
    std::fs::write(
        dir.join("numbers/qore.json"),
        r#"{"schema":1,"name":"numbers","version":"1.2.3","entry":"lib.qore","dependencies":{}}"#,
    )
    .unwrap();
    std::fs::write(dir.join("numbers/lib.qore"), "pub fn answer() -> int { 42 }\n").unwrap();
    good(dir, &["lock", "numbers"]);
    good(dir, &["publish", "numbers", "registry"]);
    assert!(dir.join("registry/numbers/1.2.3/lib.qore").is_file());
    assert!(!run(dir, &["publish", "numbers", "registry"]).status.success());

    good(dir, &["new", "app", "--program"]);
    good(dir, &["add", "app", "registry/numbers/1.2.3"]);
    let lock = good(dir, &["deps", "app"]);
    assert!(lock.contains("1.2.3") && lock.contains("numbers"));
    std::fs::write(dir.join("app/main.qore"), "mod numbers\nfn main() { print(numbers::answer()) }\n").unwrap();
    assert_eq!(good(dir, &["run", "app"]).trim(), "42");
    assert!(!run(dir, &["add", "app", "registry/numbers/1.2.3"]).status.success());
    let original = std::fs::read(dir.join("app/vendor/numbers/lib.qore")).unwrap();
    good(dir, &["fmt", "app"]);
    assert_eq!(std::fs::read(dir.join("app/vendor/numbers/lib.qore")).unwrap(), original);
    std::fs::write(dir.join("app/vendor/numbers/lib.qore"), "pub fn answer() -> int { 99 }\n").unwrap();
    assert!(!run(dir, &["check", "app"]).status.success());
}

#[test]
fn seeded_property_sampling_is_reproducible_and_not_a_proof() {
    let temp = qorec::TempDir::new().unwrap();
    let dir = temp.path();
    std::fs::write(
        dir.join("main.qore"),
        "fn identity(n: int) -> bool { (n ^ n) == 0 }\nfn limit(n: int) -> bool { n < 100 }\nfn main() {}\n",
    )
    .unwrap();
    let opts = ["sample", "main.qore", "--symbol", "identity", "--cases", "64", "--seed", "42"];
    let first = good(dir, &opts);
    assert_eq!(first, good(dir, &opts));
    let report: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert_eq!(report["status"], "passed");
    assert_eq!(report["proof"], false);
    assert_eq!(report["checked_cases"], 64);
    let bad = run(dir, &["sample", "main.qore", "--symbol", "limit", "--cases", "64", "--seed", "42"]);
    assert!(!bad.status.success());
    let report: serde_json::Value = serde_json::from_slice(&bad.stdout).unwrap();
    assert_eq!(report["status"], "failed");
    assert!(report["shrink_attempts"].as_u64().unwrap() > 0);
    let witness = report["counterexample"][0]["value"].as_i64().unwrap();
    assert!((100..i64::MAX).contains(&witness));
}
