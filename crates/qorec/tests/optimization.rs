#[test]
fn report_counts_promoted_and_addressed_locals() {
    let dir = qorec::TempDir::new().unwrap();
    let source = dir.path().join("opt.qore");
    std::fs::write(
        &source,
        r#"
fn bump(x: &mut int) { x += 1 }
fn main() {
    var i = 0
    var loop_sum = 0
    while i < 10 {
        loop_sum += i
        i += 1
    }
    var borrowed = 7
    bump(&mut borrowed)
    print(loop_sum + borrowed)
}
"#,
    )
    .unwrap();
    let report: serde_json::Value = serde_json::from_str(&qorec::optimization_report(&source).unwrap()).unwrap();
    assert!(report["promoted_slots"].as_u64().unwrap() >= 2);
    assert!(report["stack_slots"].as_u64().unwrap() >= 1);
    assert_eq!(report["checked_arithmetic"], "preserved");
}
