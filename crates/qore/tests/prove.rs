use std::path::Path;
use std::process::Command;
use qore_client::Client;
use serde_json::json;

#[test]
fn cli_and_session_report_proof_status() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/properties.qore");
    let exe = Path::new(env!("CARGO_BIN_EXE_qore"));
    let output = Command::new(exe).arg("prove").arg(&root).args(["--symbol", "parity", "--min", "-16", "--max", "16"]).output().unwrap();
    assert!(output.status.success(), "{:?}", output);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["checked_cases"], 66);
    let bad = Command::new(exe).arg("prove").arg(&root).args(["--symbol", "false_property", "--min", "0", "--max", "4"]).output().unwrap();
    assert_eq!(bad.status.code(), Some(1));
    let mut client = Client::start(exe, &root, false).unwrap();
    let response = client.request("prove", json!({"symbol":"parity","min":-16,"max":16})).unwrap();
    assert_eq!(response["result"]["status"], "proved", "{response}");
}
