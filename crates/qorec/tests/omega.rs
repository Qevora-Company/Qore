use qorec::{
    omega::{serve, Session},
    TempDir,
};
use serde_json::{json, Value};
use std::fs;
use std::io::Cursor;

#[test]
fn session_reuses_checked_graph_and_invalidates_module_edit() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("main.qore");
    let module = dir.path().join("math.qore");
    fs::write(&root, "mod math;\nfn main() {}\n").unwrap();
    fs::write(&module, "fn answer() -> int { 42 }\n").unwrap();
    let mut session = Session::new(root, true);
    let check = json!({"id":1,"op":"check"});
    let first = session.request(&check);
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(first["cache_hit"], false);
    assert_eq!(session.request(&check)["cache_hit"], true);
    let verify = json!({"id":2,"op":"verify"});
    let v = session.request(&verify);
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["result"]["object_cache_hit"], false);
    assert_eq!(session.request(&verify)["result"]["object_cache_hit"], true);
    fs::write(&module, "fn answer() -> int { 43 }\n").unwrap();
    let changed = session.request(&check);
    assert_eq!(changed["revision"], 2);
    assert_eq!(changed["cache_hit"], false);
    assert_eq!(session.request(&verify)["result"]["object_cache_hit"], false);
    fs::write(&module, "fn answer() -> int { bad }\n").unwrap();
    assert_eq!(session.request(&check)["ok"], false);
    fs::write(&module, "fn answer() -> int { 43 }\n").unwrap();
    assert_eq!(session.request(&check)["revision"], 3);
}

#[test]
fn jsonl_handles_bad_requests_and_source_permission() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("main.qore");
    fs::write(&root, "fn main() {}\n").unwrap();
    let input = b"bad json\n{\"id\":7,\"op\":\"context\",\"symbol\":\"main\",\"source\":true}\n{\"id\":8,\"op\":\"check\"}\n";
    let mut output = Vec::new();
    serve(root.clone(), false, Cursor::new(input), &mut output).unwrap();
    let messages: Vec<Value> = String::from_utf8(output).unwrap().lines().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["ok"], false);
    assert_eq!(messages[1]["ok"], false);
    assert_eq!(messages[2]["id"], 8);
    assert_eq!(messages[2]["ok"], true);
    let mut output = Vec::new();
    serve(root, false, Cursor::new(vec![b'x'; 65537]), &mut output).unwrap();
    assert!(String::from_utf8(output).unwrap().contains("request exceeds"));
}
