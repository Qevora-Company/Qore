use std::path::Path;
use std::process::Command;

#[test]
fn inspect_and_impact_commands() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/tour.qore");
    let run = |command: &str, args: &[&str]| Command::new(env!("CARGO_BIN_EXE_qore")).arg(command).arg(&root).args(args).output().unwrap();
    let out = run("inspect", &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"graph\""));

    let out = run("impact", &["--symbol", "digit"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"affected\":[\"digit\",\"main\",\"two_digits\"]"));

    let out = run("impact", &["--symbol", "missing", "--message-format", "json"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"code\":\"E0000\""));
    assert!(!run("impact", &[]).status.success());
    assert!(!run("inspect", &["--symbol", "digit"]).status.success());
}

#[test]
fn search_context_profile_and_project_cli() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/tour.qore");
    let run = |command: &str, args: &[&str]| Command::new(env!("CARGO_BIN_EXE_qore")).arg(command).arg(&root).args(args).output().unwrap();
    let search = run("search", &["--query", "digit", "--limit", "1"]);
    assert!(search.status.success());
    assert!(String::from_utf8_lossy(&search.stdout).contains("\"name\":\"digit\""));
    let context = run("context", &["--symbol", "digit", "--budget-bytes", "1024"]);
    assert!(context.status.success());
    assert!(context.stdout.len() <= 1024);
    assert!(String::from_utf8_lossy(&context.stdout).contains("\"focus\":\"digit\""));
    let profile = run("profile", &["--iterations", "1"]);
    assert!(profile.status.success());
    assert!(String::from_utf8_lossy(&profile.stdout).contains("\"codegen_us\""));
    assert!(!run("inspect", &["--source"]).status.success());
    assert!(!run("context", &["--symbol", "digit", "--budget-bytes", "0"]).status.success());

    let temp = qorec::TempDir::new().unwrap();
    let project = temp.path().join("project");
    let create = || Command::new(env!("CARGO_BIN_EXE_qore")).arg("new").arg(&project).output().unwrap();
    assert!(create().status.success());
    let source = project.join("main.qore");
    let text = std::fs::read_to_string(&source).unwrap();
    assert!(!create().status.success());
    assert_eq!(std::fs::read_to_string(&source).unwrap(), text);
    let out = Command::new(env!("CARGO_BIN_EXE_qore")).arg("run").arg(source).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "Hello from Qore!");
}
