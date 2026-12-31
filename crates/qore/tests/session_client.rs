use qore_client::Client;
use qorec::TempDir;
use serde_json::json;
use std::path::Path;

#[test]
fn model_client_uses_real_compiler_subprocess() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("main.qore");
    std::fs::write(&root, "fn main() {}\n").unwrap();
    let mut client = Client::start(Path::new(env!("CARGO_BIN_EXE_qore")), &root, false).unwrap();
    let first = client.request("check", json!({})).unwrap();
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(first["cache_hit"], false);
    let search = client.request("search", json!({"query":"main"})).unwrap();
    assert_eq!(search["cache_hit"], true);
    assert_eq!(search["result"]["matches"][0]["name"], "main");
    assert!(client.request("check", json!({"id":42})).is_err());
    assert_eq!(client.request("run", json!({})).unwrap()["ok"], false);
}
