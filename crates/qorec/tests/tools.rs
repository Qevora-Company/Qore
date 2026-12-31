//! `qore fix`, `qore test`, and the wording of error messages.

use qorec::testing::{self, Options};
use qorec::{fix, Error, TempDir};
use std::path::PathBuf;

fn write(dir: &TempDir, name: &str, text: &str) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, text).unwrap();
    path
}

/// Fix `text` and return the result, with the codes of any errors left.
fn fixed(text: &str, guesses: bool) -> (String, Vec<&'static str>) {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "main.qore", text);
    let outcome = fix::fix(&path, guesses).unwrap();
    let left = match outcome.remaining {
        Some(Error::Source(diagnostics, _)) => diagnostics.iter().map(|d| d.code).collect(),
        _ => Vec::new(),
    };
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "nothing else may be left behind");
    (std::fs::read_to_string(path).unwrap(), left)
}

#[test]
fn fix_repairs_common_mistakes() {
    let prelude = "struct P { x: int }\nfn eat(p: P) { }\nfn read(p: &P) { }\nfn change(p: &mut P) { p.x += 1 }\nfn half(x: float) { }\n";
    for (wrong, right) in [
        ("let n = 1\n n += 1", "var n = 1\n n += 1"),
        ("let mut n = 1\n n += 1", "var n = 1\n n += 1"),
        ("let p = P { x: 1 }\n read(p)", "let p = P { x: 1 }\n read(&p)"),
        ("let p = P { x: 1 }\n change(p)", "var p = P { x: 1 }\n change(&mut p)"),
        ("var p = P { x: 1 }\n change(&p)", "var p = P { x: 1 }\n change(&mut p)"),
        ("let p = P { x: 1 }\n eat(p)\n eat(p)", "let p = P { x: 1 }\n eat(clone(p))\n eat(p)"),
        ("let a = [P { x: 1 }]\n eat(a[0])", "let a = [P { x: 1 }]\n eat(clone(a[0]))"),
        ("half(3)", "half(float(3))"),
        ("let a = 7\n half(a / 2)", "let a = 7\n half(float(a) / float(2))"),
        ("for i in 3 { print(i) }", "for i in 0..3 { print(i) }"),
        ("print(\"{\")", "print(\"{{\")"),
        ("var t = text_new(\"n\")\n t.append(5)", "var t = text_new(\"n\")\n t.append(\"{5}\")"),
        ("let s = \"n\"\n let t: text = s", "let s = \"n\"\n let t: text = text_new(s)"),
    ] {
        let program = |body: &str| format!("{prelude}fn main() {{\n {body}\n}}\n");
        assert_eq!(fixed(&program(wrong), false), (program(right), vec![]), "{wrong}");
    }
}

#[test]
fn fix_only_guesses_when_asked() {
    let text = "struct Point { width: int }\nfn main() {\n let p: Piont = Point { widht: 1 }\n prnt(p.widh)\n}\n";
    let (same, left) = fixed(text, false);
    assert_eq!((same.as_str(), left.is_empty()), (text, false));
    let (text, left) = fixed(text, true);
    assert_eq!(text, "struct Point { width: int }\nfn main() {\n let p: Point = Point { width: 1 }\n print(p.width)\n}\n");
    assert!(left.is_empty());
}

#[test]
fn fix_knows_keywords_and_swapped_letters() {
    let wrong = "fn mian() {\n vur n = 0\n wihle n < 9 {\n  n += 1\n  if n == 5 {\n   brek\n  }\n }\n prnit(n)\n}\n";
    let right = "fn main() {\n var n = 0\n while n < 9 {\n  n += 1\n  if n == 5 {\n   break\n  }\n }\n print(n)\n}\n";
    assert_eq!(fixed(wrong, true), (right.to_string(), vec![]));
    // A wrong guess here would stop the program.
    let (same, left) = fixed("fn main() { panc(\"x\") }\n", true);
    assert_eq!((same.as_str(), left), ("fn main() { panc(\"x\") }\n", vec!["E0228"]));
    let deep = "fn half(x: float) { }\nfn main() { half(7 / 2 + 1) }\n";
    assert_eq!(fixed(deep, true), (deep.to_string(), vec!["E0210"]));
}

#[test]
fn fix_edits_the_module_with_the_error() {
    let dir = TempDir::new().unwrap();
    let main = write(&dir, "main.qore", "mod a;\nfn main() { print(a::f()) }\n");
    let module = write(&dir, "a.qore", "pub fn f() -> int {\n let n = 1\n n = 2\n n\n}\n");
    assert!(fix::fix(&main, false).unwrap().remaining.is_none());
    assert_eq!(std::fs::read_to_string(module).unwrap(), "pub fn f() -> int {\n var n = 1\n n = 2\n n\n}\n");
}

#[test]
fn a_moved_value_points_back_to_the_move() {
    let source = "struct P { x: int }\nfn eat(p: P) { }\nfn main() {\n let p = P { x: 1 }\n eat(p)\n eat(p)\n}\n";
    let Err(Error::Source(diagnostics, map)) = qorec::check_source("x.qore", source) else { panic!("expected an error") };
    let json: serde_json::Value = serde_json::from_str(&diagnostics[0].to_json(&map)).unwrap();
    assert_eq!(json["related"]["at"]["line"], 5);
    assert_eq!(json["fix"]["edits"].as_array().unwrap().len(), 2);
    assert_eq!(json["fix"]["certain"], true);
    assert!(diagnostics[0].render(&map).contains("moved here"));
}

const TESTED: &str = r#"
struct Cart { total: int }
impl Cart { fn add(&mut self, n: int) { self.total += n } }
fn tax(n: int) -> int { n / 10 }
mod shop {
    pub fn two() -> int { 2 }
    test "two" { assert(two() == 2) }
}
test "cart adds" {
    var c = Cart { total: 0 }
    c.add(5)
    assert(c.total == 5)
}
test "tax rounds down" {
    print("checking")
    assert(tax(19) == 2)
}
test "greeting" {
    let name = "Ada"
    assert("Hi {name}" == "Hi Bob")
}
test "stack overflow does not stop the others" { print(forever(1)) }
fn forever(n: int) -> int { let a = [n; 4096]
    forever(n + 1) + a[0] }
"#;

#[test]
fn tests_run_separately_and_show_what_failed() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "tested.qore", TESTED);
    let report = testing::run(&path, &Options::default()).unwrap();
    let passed: Vec<_> = report.results.iter().map(|r| (r.name.as_str(), r.passed)).collect();
    let expected = [
        ("shop::two", true),
        ("cart adds", true),
        ("tax rounds down", false),
        ("greeting", false),
        ("stack overflow does not stop the others", false),
    ];
    assert_eq!(passed, expected);
    let output = |n: usize| report.results[n].output.replace("\r\n", "\n");
    assert!(output(2).starts_with("checking\nqore panic: assertion failed at "), "{}", output(2));
    assert!(output(2).ends_with("  left:  1\n  right: 2\n"), "{}", output(2));
    assert!(output(3).ends_with("  left:  \"Hi Ada\"\n  right: \"Hi Bob\"\n"), "{}", output(3));
    assert!(output(4).contains("crashed"), "{}", output(4));
    assert_eq!(report.skipped, 0);
}

#[test]
fn tests_can_be_chosen_by_name_or_by_what_they_reach() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "tested.qore", TESTED);
    let names = |options: Options| {
        let report = testing::run(&path, &options).unwrap();
        (report.results.into_iter().map(|r| r.name).collect::<Vec<_>>(), report.skipped)
    };
    assert_eq!(names(Options { filter: Some("tax".into()), affected_by: None }), (vec!["tax rounds down".into()], 4));
    for symbol in ["Cart", "Cart::add"] {
        assert_eq!(names(Options { filter: None, affected_by: Some(symbol.into()) }), (vec!["cart adds".into()], 4));
    }
    assert_eq!(names(Options { filter: Some("nothing".into()), affected_by: None }), (vec![], 5));
    assert!(testing::run(&path, &Options { filter: None, affected_by: Some("missing".into()) }).is_err());
}

#[test]
fn tests_are_checked_but_not_built_into_the_program() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "main.qore", "fn main() { }\ntest \"a\" { assert(1 < 2) }\n");
    assert_eq!(qorec::check(&path).unwrap().0.functions.len(), 2);
    assert_eq!(qorec::lower(&path).unwrap().functions.len(), 1);
    let path = write(&dir, "wrong.qore", "fn main() { }\ntest \"a\" { assert(1) }\n");
    assert!(qorec::check(&path).is_err());
    let path = write(&dir, "library.qore", "test \"a\" { assert(true) }\n");
    assert!(qorec::check(&path).is_ok());
}

#[test]
fn the_video_examples_work() {
    let examples = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/video");
    let report = testing::run(&examples.join("tour.qore"), &Options::default()).unwrap();
    assert!(report.results.len() >= 3 && report.results.iter().all(|r| r.passed));
    qorec::object(&examples.join("mandelbrot.qore")).unwrap();
    let mistakes = std::fs::read_to_string(examples.join("mistakes.qore")).unwrap();
    let Err(Error::Source(diagnostics, _)) = qorec::check_source("mistakes.qore", &mistakes) else { panic!("expected errors") };
    assert!(diagnostics.len() >= 5);
    assert!(fixed(&mistakes, false).1.is_empty());
}
