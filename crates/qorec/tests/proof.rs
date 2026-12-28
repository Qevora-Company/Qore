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
