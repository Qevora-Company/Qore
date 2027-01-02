//! `ai::` against a pretend language model that runs in this test.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static BUSY: AtomicUsize = AtomicUsize::new(0);

fn call(name: &str, arguments: Value) -> Value {
    json!({"id": format!("id-{name}"), "type": "function", "function": {"name": name, "arguments": arguments}})
}

/// The message that the pretend model gives to a request, or a status and why.
fn think(request: &Value) -> Result<Value, (u16, Value)> {
    assert_eq!((&request["model"], &request["stream"]), (&json!("pretend"), &json!(false)));
    let messages = request["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    let words = last["content"].as_str().unwrap();
    let say = |words: &str| Ok(json!({"role": "assistant", "content": words}));
    let want = |calls: Value| Ok(json!({"role": "assistant", "content": null, "tool_calls": calls}));
    if last["role"] == "tool" {
        let question = messages.iter().rfind(|m| m["role"] == "user").unwrap()["content"].as_str().unwrap();
        if question == "forever" {
            return want(json!([call("weather", json!("{\"city\":\"Rome\"}"))]));
        }
        // Every call has its result, in order.
        let turn = messages.iter().rposition(|m| m["role"] == "assistant").unwrap();
        let ids: Vec<_> = messages[turn]["tool_calls"].as_array().unwrap().iter().map(|c| &c["id"]).collect();
        assert_eq!(ids, messages[turn + 1..].iter().map(|m| &m["tool_call_id"]).collect::<Vec<_>>());
        let results: Vec<_> = messages[turn + 1..].iter().map(|m| m["content"].as_str().unwrap()).collect();
        return say(&results.join("; "));
    }
    match words {
        "Say \"hi\"\n" => say("hi \"there\" \u{1F600}"),
        "role" => say(messages[0]["content"].as_str().unwrap()),
        "broken" => Err((400, json!({"error": {"message": "no such thing"}}))),
        "busy" if BUSY.fetch_add(1, Ordering::Relaxed) == 0 => Err((429, json!({}))),
        "busy" => say("done"),
        "What is the weather?" => {
            let fields = &request["tools"][0]["function"]["parameters"];
            assert_eq!(fields["properties"], json!({"city": {"type": "string"}, "days": {"type": "integer"}}));
            assert_eq!(fields["required"], json!(["city"]));
            want(json!([call("weather", json!("{\"city\": \"Cairo\", \"days\": 3}")), call("weather", json!({"city": "Oslo"}))]))
        }
        "And again?" => want(json!([
            call("weather", json!("{\"days\": 3}")),
            call("weather", json!("{\"city\": 7}")),
            call("weather", json!("oops")),
            call("delete_everything", json!("{}"))
        ])),
        "count" => say(&format!("{} messages", messages.len())),
        "lazy" => want(json!([call("lazy", json!(""))])),
        "forever" => want(json!([call("weather", json!("{\"city\":\"Rome\"}"))])),
        "task" => {
            assert!(messages.len() == 1 && request["tools"].is_null(), "a task starts without role and tools");
            say("from a task")
        }
        _ => match messages[messages.len() - 2]["content"].as_str().unwrap() {
            "never" => say("I will not."),
            "Ada is 36" if words.contains("An earlier answer was wrong: the field `age` must be of type integer") => {
                say("Sure!\n```json\n{\"name\": \"Ada\", \"age\": 36, \"city\": null}\n```")
            }
            "Ada is 36" => say("{\"name\": \"Ada\", \"age\": \"36\"}"),
            other => panic!("unexpected question: {other}"),
        },
    }
}

fn answer(stream: TcpStream) {
    let mut reader = BufReader::new(&stream);
    let (mut line, mut length, mut key) = (String::new(), 0, false);
    reader.read_line(&mut line).unwrap();
    assert!(line.starts_with("POST /v1/chat/completions "), "{line}");
    while line.trim() != "" {
        line.clear();
        reader.read_line(&mut line).unwrap();
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse().unwrap();
        }
        key |= line.trim() == "Authorization: Bearer secret";
    }
    assert!(key);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let (status, body) = match think(&serde_json::from_slice(&body).unwrap()) {
        Ok(message) => (200, json!({"choices": [{"index": 0, "message": message}], "usage": {"total_tokens": 10}})),
        Err(problem) => problem,
    };
    let body = body.to_string();
    write!(&stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
}

const EXPECTED: &str = r#"hi "there" 😀
You are a test.
[] the AI answered with status 400: no such thing
[done] []
Ada 36 {"name": "Ada", "age": 36, "city": null}
[] the AI did not fill the fields: this is not a JSON object
weather Cairo 3
weather Oslo 1
[sunny in Cairo; sunny in Oslo] []
[Error: the field `city` is missing; it has the type string; Error: the field `city` must be of type string; Error: this is not a JSON object; Error: there is no such tool] []
[14 messages] []
lazy
[Error: the program has nothing for this tool] []
weather Rome 1
weather Rome 1
weather Rome 1
[] [the AI did not finish within the steps it may take]
[] [the AI answered with status 400: no such thing]
from a task|10
[] a key is only sent over https://
"#;

#[test]
fn programs_ask_talk_and_offer_tools() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || listener.incoming().for_each(|s| answer(s.unwrap())));
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ai/agent.qore");
    let dir = qorec::TempDir::new().unwrap();
    let exe = dir.path().join(if cfg!(windows) { "agent.exe" } else { "agent" });
    for mode in [qorec::Mode::Quick, qorec::Mode::Release] {
        BUSY.store(0, Ordering::Relaxed);
        qorec::build_with(&source, &exe, mode).unwrap_or_else(|e| {
            e.report(qorec::MessageFormat::Human);
            panic!("the agent failed to build");
        });
        // A proxy of the system is not for this computer.
        let out = Command::new(&exe).env("SERVER", &server).env("NO_PROXY", "127.0.0.1").env("no_proxy", "127.0.0.1").output().unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"), EXPECTED, "{error}");
        assert!(out.status.success(), "{error}");
    }
}
