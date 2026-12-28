use std::path::Path;
use std::process::Command;

#[test]
fn inspect_and_impact_commands() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/tour.qore");
    let run = |command: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_qore")).arg(command).arg(&root).args(args).output().unwrap()
    };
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
