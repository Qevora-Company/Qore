//! The interpreter must behave like the compiled program. These are the
//! compiler's own test programs, with the output it is tested against.

use qore_playground::{check_json, fix_json, run_json, test_json};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn programs(dir: &str) -> Vec<PathBuf> {
    let files = std::fs::read_dir(root().join(dir)).expect("test programs").map(|f| f.expect("file").path());
    let mut files: Vec<_> = files.filter(|f| f.extension().is_some_and(|e| e == "qore")).collect();
    files.sort();
    assert!(!files.is_empty());
    files
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("readable file")
}

#[test]
fn programs_print_what_native_programs_print() {
    let mut ran = 0;
    for path in programs("crates/qorec/tests/programs") {
        let text = read(&path);
        let expected = path.with_extension("out");
        // The page has one file, so programs with file modules do not apply.
        if !expected.exists() || check_json(&text).to_string().contains("was not loaded") {
            continue;
        }
        let mut out = Vec::new();
        let result = run_json(&text, &mut out);
        // Tasks, and what asks the computer itself, cannot run in the page.
        if path.ends_with("tasks.qore") || path.ends_with("system.qore") {
            assert!(
                result["panic"].as_str().is_some_and(|p| p.contains("only in a program on your own computer")),
                "{}: {result}",
                path.display()
            );
            continue;
        }
        assert!(result["errors"].as_array().is_some_and(Vec::is_empty) && result["panic"].is_null(), "{}: {result}", path.display());
        assert_eq!(String::from_utf8_lossy(&out), read(&expected).replace("\r\n", "\n"), "{}", path.display());
        ran += 1;
    }
    assert!(ran >= 15, "only {ran} programs ran");
}

#[test]
fn panics_are_panics() {
    for path in programs("crates/qorec/tests/panics") {
        let result = run_json(&read(&path), &mut Vec::new());
        assert!(result["panic"].as_str().is_some_and(|p| p.starts_with("qore panic: ")), "{}: {result}", path.display());
    }
}

#[test]
fn invalid_programs_are_rejected() {
    for path in programs("crates/qorec/tests/compile_fail") {
        let result = run_json(&read(&path), &mut Vec::new());
        assert!(!result["errors"].as_array().expect("errors").is_empty(), "{}", path.display());
    }
}

#[test]
fn demo_programs_work() {
    let tour = read(&root().join("examples/video/tour.qore"));
    let tests = test_json(&tour);
    let tests = tests["tests"].as_array().expect("tests");
    assert!(tests.len() == 3 && tests.iter().all(|t| t["passed"] == true));
    let failing = test_json(&tour.replace("== 0.5", "== 0.6"));
    assert!(failing.to_string().contains("left:  0.5"), "{failing}");

    let mistakes = read(&root().join("examples/video/mistakes.qore"));
    assert!(!check_json(&mistakes)["errors"].as_array().expect("errors").is_empty());
    let fixed = fix_json(&mistakes);
    assert!(fixed["errors"].as_array().expect("errors").is_empty(), "{fixed}");
    assert!(run_json(fixed["text"].as_str().expect("text"), &mut Vec::new())["panic"].is_null());
}
