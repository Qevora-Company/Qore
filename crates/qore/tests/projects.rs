//! `qore new` makes projects that pass their own checks.

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn qore(args: &[&str], dir: &Path) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_qore")).args(args).current_dir(dir).stdin(Stdio::null()).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    out
}

#[test]
fn every_kind_of_project_works() {
    let dir = qorec::TempDir::new().unwrap();
    let dir = dir.path();
    for (name, option) in [("plain", None), ("program", Some("--program")), ("site", Some("--website")), ("notes", Some("--api"))] {
        qore(&[&["new", name][..], option.as_slice()].concat(), dir);
        qore(&["check", name], dir);
        qore(&["build", name], dir);
        if name == "site" || name == "notes" {
            let tests = qore(&["test", name], dir);
            assert!(String::from_utf8_lossy(&tests.stdout).contains("1 passed, 0 failed"));
        }
    }
    assert!(dir.join("site/public/style.css").is_file() && dir.join("site/pages/layout.html").is_file());
    let hello = qore(&["run", "plain"], dir);
    assert_eq!(String::from_utf8_lossy(&hello.stdout).trim_end(), "Hello from Qore!");
    // Nothing is ever overwritten, and options are not mixed up.
    for args in [&["new", "plain", "--api"][..], &["new", "x", "--api", "--website"], &["new", "x", "--shop"], &["build", "plain", "--api"]]
    {
        let out = Command::new(env!("CARGO_BIN_EXE_qore")).args(args).current_dir(dir).output().unwrap();
        assert!(!out.status.success(), "{args:?}");
    }
    assert!(!dir.join("x").exists());
}

#[test]
fn the_library_document_is_up_to_date() {
    let shown = qore(&["library"], Path::new("."));
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/library.md");
    let kept = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    assert!(String::from_utf8_lossy(&shown.stdout) == kept, "run: qore library > docs/library.md");
    let some = qore(&["library", "db::get"], Path::new("."));
    assert_eq!(String::from_utf8_lossy(&some.stdout).lines().count(), 1);
}


#[test]
fn mixed_qhtml_pages_compile_and_render_natively() {
    let temp = qorec::TempDir::new().unwrap();
    let dir = temp.path();
    let page = concat!(
        r#"<?qore let name = "<Qore>" ?><style>.a { color: red }</style><h1><?= name ?></h1>"#,
        r#"<?qore for n in 0..3 { ?><b><?= n ?></b><?qore } ?><script>const x = {a: 1};</script>"#
    );
    std::fs::write(dir.join("home.qhtml"), page).unwrap();
    qore(&["check", "home.qhtml"], dir);
    let expected = concat!(
        "<style>.a { color: red }</style><h1>&lt;Qore&gt;</h1>",
        "<b>0</b><b>1</b><b>2</b><script>const x = {a: 1};</script>"
    );
    for args in [&["run", "home.qhtml"][..], &["run", "home.qhtml", "--release"]] {
        let output = qore(args, dir);
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    }
    let generated = qore(&["page", "home.qhtml"], dir);
    assert!(String::from_utf8_lossy(&generated.stdout).contains("pub fn render() -> text"));
    assert!(!String::from_utf8_lossy(&generated.stdout).contains("fn main()"));
    let disabled = Command::new(env!("CARGO_BIN_EXE_qore"))
        .args(["check", "home.qhtml"])
        .env("QORE_QHTML", "0")
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(!disabled.status.success());
    let fix = Command::new(env!("CARGO_BIN_EXE_qore")).args(["fix", "home.qhtml"]).current_dir(dir).output().unwrap();
    assert!(!fix.status.success());
    assert_eq!(std::fs::read_to_string(dir.join("home.qhtml")).unwrap(), page);
}
