//! WebAssembly builds do the same as native ones. Node.js stands in for the
//! browser.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// Without these there is nothing to test, except where CI must have them.
fn tools() -> bool {
    let has = |program: &str, argument: &str, what: &str| {
        let out = Command::new(program).arg(argument).output();
        out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(what))
    };
    let linker = Command::new("clang").arg("--print-prog-name=wasm-ld").output();
    let linker = linker.is_ok_and(|o| {
        let name = String::from_utf8_lossy(&o.stdout).trim().to_string();
        Command::new(name).arg("--version").stdout(Stdio::null()).status().is_ok_and(|s| s.success())
    });
    linker && has("clang", "--print-targets", "wasm32") && has("node", "--version", "v")
}

fn run(source: &Path, dir: &Path) -> Output {
    let name = source.file_stem().unwrap().to_str().unwrap();
    let bytes = qorec::wasm(source).unwrap_or_else(|e| {
        e.report(qorec::MessageFormat::Human);
        panic!("{} failed to build", source.display());
    });
    let (wasm, script) = (dir.join(format!("{name}.wasm")), dir.join(format!("{name}.js")));
    std::fs::write(&wasm, bytes).unwrap();
    // Writes at once, so that nothing is lost at the end.
    let end = "const fs = require('fs');\n\
        qoreRun(fs.readFileSync(process.argv[2]), (s, bad) => fs.writeSync(bad ? 2 : 1, s)).then((status) => { process.exitCode = status; });\n";
    std::fs::write(&script, [qore_codegen::WASM_JS, end].concat()).unwrap();
    Command::new("node").arg(script).arg(wasm).output().unwrap()
}

#[test]
fn programs_do_the_same_in_webassembly() {
    if !tools() {
        eprintln!("skipped: needs clang with WebAssembly, and node");
        return;
    }
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let list = |dir: &str| std::fs::read_dir(tests.join(dir)).unwrap().map(|e| e.unwrap().path());
    let sources: Vec<PathBuf> = list("programs")
        .filter(|p| p.extension().is_some_and(|x| x == "qore") && p.with_extension("out").exists())
        .chain(list("panics").filter(|p| p.extension().is_some_and(|x| x == "qore")))
        .collect();
    let dir = qorec::TempDir::new().unwrap();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let refused = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(1, usize::from).min(4) {
            scope.spawn(|| {
                while let Some(source) = sources.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let module = qorec::lower(source).unwrap();
                    if let Err(why) = qore_codegen::c::emit_wasm(&module) {
                        assert!(why.contains("does not work in WebAssembly"), "{why}");
                        refused.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        continue;
                    }
                    let out = run(source, dir.path());
                    let (shown, error) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                    let text = std::fs::read_to_string(source).unwrap();
                    if let Ok(expected) = std::fs::read_to_string(source.with_extension("out")) {
                        assert_eq!(shown, expected.replace("\r\n", "\n"), "{}: {error}", source.display());
                        let status = if source.ends_with("semantics.qore") { 3 } else { 0 };
                        assert_eq!(out.status.code(), Some(status), "{}: {error}", source.display());
                    } else {
                        let message = text.lines().next().unwrap().strip_prefix("// expect: ").unwrap().trim();
                        assert!(error.starts_with(&format!("qore panic: {message} at ")), "{}: {error}", source.display());
                        assert_eq!(out.status.code(), Some(101), "{}", source.display());
                    }
                }
            });
        }
    });
    let refused = refused.into_inner();
    assert!(refused * 4 < sources.len(), "{refused} of {} programs were refused", sources.len());
}
