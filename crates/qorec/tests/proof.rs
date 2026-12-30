use qorec::{check_source, proof};

fn prove(source: &str, name: &str, min: i64, max: i64) -> serde_json::Value {
    let (p, map) = check_source("test.qore", source).unwrap();
    proof::prove_program(&p, &map, name, min, max).unwrap()
}

#[test]
fn exhaustive_integer_and_boolean_domain() {
    let source = "fn property(x: int, b: bool) -> bool { if b { (x ^ x) == 0 } else { (x & ~x) == 0 } }\nfn main() {}";
    let report = prove(source, "property", -16, 16);
    assert_eq!(report["status"], "proved", "{report}");
    assert_eq!(report["checked_cases"], 66);
}

#[test]
fn reports_false_property_and_trap_as_counterexamples() {
    let report = prove("fn p(x: int) -> bool { x * x == x }\nfn main() {}", "p", 0, 5);
    assert_eq!(report["status"], "disproved");
    assert_eq!(report["counterexample"]["x"], 2);
    let report = prove("fn p(x: int) -> bool { 1 / x == 1 }\nfn main() {}", "p", 0, 1);
    assert_eq!(report["status"], "disproved");
    assert_eq!(report["reason"], "division by zero");
    let report = prove("fn p(x: int) -> bool { assert(x != 0)\n true }\nfn main() {}", "p", 0, 1);
    assert_eq!(report["status"], "disproved", "{report}");
    let report = prove("fn p(x: int) -> bool { x + 1 > x }\nfn main() {}", "p", i64::MAX, i64::MAX);
    assert_eq!(report["reason"], "integer overflow");
}

#[test]
fn loops_calls_short_circuit_and_incomplete_proofs() {
    let report = prove(include_str!("../../../examples/properties.qore"), "triangular", -4, 20);
    assert_eq!(report["status"], "proved", "{report}");
    let report = prove("fn p(x: int) -> bool { x == 0 || 1 / x == 1 }\nfn main() {}", "p", 0, 1);
    assert_eq!(report["status"], "proved");
    let report = prove("fn p(x: int) -> bool { print(x)\n true }\nfn main() {}", "p", 0, 1);
    assert_eq!(report["status"], "unknown");
    let report = prove("fn p(x: int) -> bool { var n = x\n while n >= 0 { n += 1 }\n true }\nfn main() {}", "p", 0, 1);
    assert_eq!(report["status"], "unknown");
    let (p, map) = check_source("test.qore", "fn p(x: int, y: int) -> bool { x == y }\nfn main() {}").unwrap();
    assert!(proof::prove_program(&p, &map, "p", -100, 100).is_err());
}

#[test]
fn universally_proves_bitwise_identity_and_rejects_unsupported_theorems() {
    let (p, _) = check_source("test.qore", include_str!("../../../examples/properties.qore")).unwrap();
    let report = proof::prove_all_bits_program(&p, "xor_identity").unwrap();
    assert_eq!(report["status"], "proved", "{report}");
    assert_eq!(report["input_space_exponent"], 128);
    assert_eq!(report["checked_bit_assignments"], 256);

    let source = "fn bad(x: int) -> bool { x == ~x }\nfn other(x: int) -> bool { x + 1 == x }\nfn main() {}";
    let (p, _) = check_source("test.qore", source).unwrap();
    assert_eq!(proof::prove_all_bits_program(&p, "bad").unwrap()["status"], "disproved");
    assert_eq!(proof::prove_all_bits_program(&p, "other").unwrap()["status"], "unknown");
}

fn symbolic(source: &str, name: &str) -> serde_json::Value {
    let (p, map) = check_source("symbolic.qore", source).unwrap();
    proof::prove_symbolic_program(&p, &map, name).unwrap()
}

#[test]
fn symbolic_proves_full_width_checked_arithmetic_and_boolean_guards() {
    let source = r#"
fn ordered(x: int) -> bool { x == 9223372036854775807 || x + 1 > x }
fn inverse(x: int) -> bool { if x != 9223372036854775807 { let y = x + 1; y - 1 == x } else { true } }
fn comparison(x: int, y: int) -> bool { (x < y) == !(x >= y) }
fn bitwise(x: int, y: int) -> bool { ((x & y) | (x & ~y)) == x }
fn signed_shift(x: int) -> bool { if x < 0 { x >> 63 == -1 } else { x >> 63 == 0 } }
fn guard(x: int, b: bool) -> bool { !b || x == 9223372036854775807 || (x + 1 > x) }
fn main() {}
"#;
    for name in ["ordered", "inverse", "comparison", "bitwise", "signed_shift", "guard"] {
        let report = symbolic(source, name);
        assert_eq!(report["status"], "proved", "{name}: {report}");
    }
    assert_eq!(symbolic(source, "comparison")["input_space_exponent"], 128);
    assert_eq!(symbolic(source, "guard")["input_space_exponent"], 65);
}

#[test]
fn symbolic_replays_counterexamples_in_lowered_ir() {
    let source = r#"
fn overflow(x: int) -> bool { x + 1 > x }
fn negation(x: int) -> bool { -x <= 9223372036854775807 }
fn false_equality(x: int, y: int) -> bool { x == y }
fn bad_shift(n: int) -> bool { 1 << n != 0 }
fn assert_failure(b: bool) -> bool { assert(b); true }
fn main() {}
"#;
    for name in ["overflow", "negation", "false_equality", "bad_shift", "assert_failure"] {
        let report = symbolic(source, name);
        assert_eq!(report["status"], "disproved", "{name}: {report}");
        assert_eq!(report["ir_replay"], "confirmed");
    }
    let overflow = symbolic(source, "overflow");
    assert_eq!(overflow["counterexample"]["x"], i64::MAX);
    assert_eq!(overflow["reason"], "integer overflow");
    assert_eq!(symbolic(source, "negation")["counterexample"]["x"], i64::MIN);
}

#[test]
fn symbolic_never_proves_unsupported_syntax() {
    let source = r#"
fn product(x: int) -> bool { x * x >= 0 }
fn looped(x: int) -> bool { var n = x; while n > 0 { n -= 1 } true }
fn effect(x: int) -> bool { print(x); true }
fn main() {}
"#;
    for name in ["product", "looped", "effect"] {
        let report = symbolic(source, name);
        assert_eq!(report["status"], "unknown", "{name}: {report}");
        assert!(report["reason"].is_string());
    }
}

#[test]
fn full_width_contracts_are_nonvacuous_and_replay_failures() {
    let temp = qorec::TempDir::new().unwrap();
    let root = temp.path().join("contract.qore");
    std::fs::write(
        &root,
        r#"
fn safe(x: int) -> bool { x < 9223372036854775807 }
fn impossible(x: int) -> bool { x != x }
fn unsafe_pre(x: int) -> bool { x + 1 > x }
fn increment(x: int) -> bool { x + 1 > x }
fn bad(x: int) -> bool { x == 0 }
fn main() {}
"#,
    )
    .unwrap();
    let good = qorec::proof::prove_contract(&root, "increment", "safe").unwrap();
    assert_eq!(good["status"], "proved");
    assert_eq!(good["assumption_nonempty"], true);
    let empty = qorec::proof::prove_contract(&root, "increment", "impossible").unwrap();
    assert_eq!(empty["status"], "unknown");
    assert_eq!(empty["assumption_nonempty"], false);
    let bad = qorec::proof::prove_contract(&root, "bad", "safe").unwrap();
    assert_eq!(bad["status"], "disproved");
    assert_eq!(bad["ir_replay"], "confirmed");
    let trap = qorec::proof::prove_contract(&root, "increment", "unsafe_pre").unwrap();
    assert_eq!(trap["status"], "disproved");
    assert!(trap["reason"].as_str().unwrap().contains("precondition trapped"));
}
