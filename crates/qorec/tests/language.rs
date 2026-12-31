//! End-to-end tests: every program is compiled to a native executable and run.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn cases(dir: &str) -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(dir);
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "qore")).collect();
    files.sort();
    assert!(!files.is_empty());
    files
}

fn run(source: &Path) -> Output {
    run_with(source, qorec::Mode::Quick)
}

fn run_with(source: &Path, mode: qorec::Mode) -> Output {
    let dir = qorec::TempDir::new().unwrap();
    let exe = dir.path().join(if cfg!(windows) { "t.exe" } else { "t" });
    if let Err(e) = qorec::build_with(source, &exe, mode) {
        e.report(qorec::MessageFormat::Human);
        panic!("{} failed to build", source.display());
    }
    Command::new(exe).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn expectation(path: &Path) -> String {
    let source = std::fs::read_to_string(path).unwrap();
    source.lines().next().unwrap().strip_prefix("// expect: ").unwrap().trim().to_string()
}

#[test]
fn native_programs_print_expected_output() {
    for source in cases("programs") {
        let expected_file = source.with_extension("out");
        // Files without `.out` are modules of another program.
        let Ok(expected) = std::fs::read_to_string(&expected_file) else { continue };
        let out = run(&source);
        assert_eq!(text(&out.stdout), expected.replace("\r\n", "\n"), "{}", source.display());
        let status = if source.ends_with("semantics.qore") { 3 } else { 0 };
        assert_eq!(out.status.code(), Some(status), "{}", source.display());
    }
}

#[test]
fn runtime_checks_stop_the_program() {
    for source in cases("panics") {
        let message = expectation(&source);
        let out = run(&source);
        let stderr = text(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{}: {stderr}", source.display());
        assert!(stderr.starts_with(&format!("qore panic: {message} at ")), "{}: {stderr}", source.display());
        if source.ends_with("add_overflow.qore") {
            assert_eq!(text(&out.stdout), "before\n", "output before a panic must not be lost");
        }
    }
}

/// Release builds use another code generator, which must agree in every way.
#[test]
fn release_builds_behave_the_same() {
    let sources: Vec<PathBuf> = cases("programs").into_iter().filter(|p| p.with_extension("out").exists()).chain(cases("panics")).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(1, usize::from).min(4) {
            scope.spawn(|| {
                while let Some(source) = sources.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let expected = run(source);
                    assert_eq!(run_with(source, qorec::Mode::Release), expected, "{}", source.display());
                    assert_eq!(run_with(source, qorec::Mode::Native), expected, "{}", source.display());
                }
            });
        }
    });
}

#[test]
fn invalid_programs_are_rejected_with_the_expected_code() {
    for source in cases("compile_fail") {
        let code = expectation(&source);
        match qorec::check(&source) {
            Err(qorec::Error::Source(diagnostics, _)) => {
                assert!(diagnostics.iter().any(|d| d.code == code), "{}: expected {code}, got {diagnostics:?}", source.display());
            }
            other => panic!("{}: expected {code}, got {:?}", source.display(), other.map(|_| "success")),
        }
    }
}

#[test]
fn unbounded_recursion_crashes_instead_of_corrupting_memory() {
    let dir = qorec::TempDir::new().unwrap();
    let source = dir.path().join("r.qore");
    std::fs::write(&source, "fn f(n: int) -> int { let a = [n; 4096]\n f(n + 1) + a[0] }\nfn main() { print(f(0)) }\n").unwrap();
    for mode in [qorec::Mode::Quick, qorec::Mode::Release] {
        let out = run_with(&source, mode);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn deeply_nested_programs_compile_or_fail_cleanly() {
    let dir = qorec::TempDir::new().unwrap();
    let source = dir.path().join("d.qore");
    for (depth, ok) in [(60, true), (100_000, false)] {
        let text = format!("fn main() {{ print({}1{}) }}\n", "(1 + ".repeat(depth), ")".repeat(depth));
        std::fs::write(&source, text).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_qorec")).arg(&source).args(["--emit", "check"]).output().unwrap();
        assert_eq!(out.status.code(), Some(if ok { 0 } else { 1 }), "depth {depth}: {}", text_of(&out.stderr));
    }
}

fn text_of(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn json_diagnostics_have_positions() {
    let Err(qorec::Error::Source(diagnostics, map)) = qorec::check_source("x.qore", "fn main() {\n    y\n}") else {
        panic!("expected an error")
    };
    let json: serde_json::Value = serde_json::from_str(&diagnostics[0].to_json(&map)).unwrap();
    assert_eq!((json["code"].as_str(), json["line"].as_u64(), json["column"].as_u64()), (Some("E0228"), Some(2), Some(5)));
}
