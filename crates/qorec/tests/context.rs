use qorec::{context, profile, TempDir};
use serde_json::Value;
use std::path::Path;

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/programs").join(name)
}

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn searches_resolved_names_and_types() {
    let root = fixture("tour.qore");
    let result = json(&context::search_json(&root, "DIGIT", 1).unwrap());
    assert_eq!(result["total"], 2);
    assert_eq!(result["matches"].as_array().unwrap().len(), 1);
    assert_eq!(result["matches"][0]["name"], "digit");
    let result = json(&context::search_json(&root, "Counter", 20).unwrap());
    assert!(result["matches"].as_array().unwrap().iter().any(|f| f["name"] == "bump"));
    assert!(context::search_json(&root, " ", 20).is_err());
    assert!(context::search_json(&root, "digit", 0).is_err());
    let modules = fixture("modules.qore");
    let result = json(&context::search_json(&modules, "geometry::area", 20).unwrap());
    assert_eq!(result["matches"][0]["name"], "geometry::area");
}

#[test]
fn context_is_bounded_and_deterministic() {
    let root = fixture("tour.qore");
    let full = context::context_json(&root, "digit", 8192, false).unwrap();
    assert_eq!(full, context::context_json(&root, "digit", 8192, false).unwrap());
    let value = json(&full);
    assert_eq!(value["focus"], "digit");
    assert_eq!(value["source_state"], "not_requested");
    assert!(value["body"].is_null());
    assert_eq!(value["functions"][0]["name"], "digit");
    assert_eq!(value["functions"][0]["distance"], 0);
    assert_eq!(value["functions"][1]["name"], "two_digits");

    let mut limited = false;
    for budget in [256, 512, 768, 1024, 2048, 4096] {
        if let Ok(text) = context::context_json(&root, "digit", budget, false) {
            assert!(text.len() < budget, "budget {budget}: {} bytes plus newline", text.len());
            let value = json(&text);
            let len = value["functions"].as_array().unwrap().len() as u64;
            assert_eq!(value["reachable"].as_u64().unwrap(), len + value["omitted"].as_u64().unwrap());
            limited |= value["omitted"].as_u64().unwrap() > 0;
        }
    }
    assert!(limited);
    assert!(context::context_json(&root, "digit", 1, false).is_err());
    assert!(context::context_json(&root, "missing", 8192, false).is_err());
    assert!(context::context_json(&root, "digit", context::MAX_BUDGET_BYTES + 1, false).is_err());
}

#[test]
fn excerpts_are_opt_in_complete_and_utf8_safe() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("main.qore");
    let module = dir.path().join("util.qore");
    let body = format!("{{\n{} }}", "    print(\"café 雪\")\n".repeat(100));
    std::fs::write(&root, "mod util\nfn main() { util::display() }\n").unwrap();
    std::fs::write(&module, format!("pub fn display() {body}\n")).unwrap();

    let absent = context::context_json(&root, "util::display", 8192, false).unwrap();
    assert!(!absent.contains("café"));
    let large = context::context_json(&root, "util::display", 8192, true).unwrap();
    let value = json(&large);
    assert_eq!(value["source_state"], "included");
    assert_eq!(value["body"]["text"], body);
    assert!(large.len() < 8192);

    let small = context::context_json(&root, "util::display", 1024, true).unwrap();
    assert!(small.len() < 1024);
    assert_eq!(json(&small)["source_state"], "omitted_budget");
    assert!(json(&small)["body"].is_null());
    assert!(!small.contains("café"));
}

#[test]
fn profile_executes_real_compiler_stages() {
    let root = fixture("hello.qore");
    let report = json(&profile::profile_json(&root, 2).unwrap());
    let samples = report["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 2);
    for sample in samples {
        assert_eq!(sample["functions"], 1);
        assert!(sample["object_bytes"].as_u64().unwrap() > 0);
        assert!(sample["source_bytes"].as_u64().unwrap() > 0);
        assert!(sample["hir_json_bytes"].as_u64().unwrap() > 0);
        assert!(sample["graph_json_bytes"].as_u64().unwrap() > 0);
        for stage in ["parse_us", "check_us", "graph_us", "lower_us", "codegen_us"] {
            assert!(sample[stage].as_u64().is_some());
        }
    }
    assert!(profile::profile_json(&root, 0).is_err());
}
