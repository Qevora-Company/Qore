//! Qore Studio is a Qore program. Build it and use it the way its window does.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Studio(Child, u16);

impl Drop for Studio {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Studio {
    fn send(&self, request: &str) -> String {
        let start = Instant::now();
        let mut stream = loop {
            match TcpStream::connect(("127.0.0.1", self.1)) {
                Ok(s) => break s,
                Err(e) if start.elapsed() > Duration::from_secs(20) => panic!("Studio does not answer: {e}"),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        stream.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    fn get(&self, path: &str, host: &str) -> String {
        self.send(&format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"))
    }

    fn ask(&self, name: &str, body: &str) -> String {
        self.with_token(name, body, "secret")
    }

    fn with_token(&self, name: &str, body: &str, token: &str) -> String {
        let (port, n) = (self.1, body.len());
        self.send(&format!(
            "POST /api/{name} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Studio: {token}\r\nContent-Length: {n}\r\nConnection: close\r\n\r\n{body}"
        ))
    }
}

#[test]
fn studio_opens_checks_repairs_and_runs_a_project() {
    let qore = env!("CARGO_BIN_EXE_qore");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../studio");
    let temp = qorec::TempDir::new().unwrap();
    let program = temp.path().join(format!("studio{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new(qore).arg("build").arg(root.join("main.qore")).arg("-o").arg(&program).output().unwrap();
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let child = Command::new(&program)
        .current_dir(&root)
        .env("QORE", qore)
        .env("QORE_STUDIO_TOKEN", "secret")
        .env("QORE_STUDIO_PORT", port.to_string())
        .env("QORE_STUDIO_NO_WINDOW", "1")
        .env("QORE_STUDIO_HOME", temp.path().join("home"))
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let studio = Studio(child, port);
    let here = format!("127.0.0.1:{port}");

    // Only the window that Studio opened may talk to it.
    assert!(studio.get("/?t=secret", &here).contains("content=\"secret\""));
    assert!(studio.get("/", &here).starts_with("HTTP/1.1 403"));
    assert!(studio.get("/?t=secret", "example.com").starts_with("HTTP/1.1 403"));
    assert!(studio.with_token("state", "{}", "guess").starts_with("HTTP/1.1 403"));
    assert!(studio.get("/app.js", &here).contains("Qore Studio"));
    assert!(studio.ask("state", "{}").contains(env!("CARGO_PKG_VERSION")));

    let place = temp.path().to_str().unwrap().replace('\\', "/");
    let made = studio.ask("new", &format!(r#"{{"kind":"program","folder":"{place}","name":"first"}}"#));
    assert!(made.contains(r#""ok":true"#), "{made}");
    assert!(studio.ask("tree", "{}").contains("main.qore"));
    let outside = studio.ask("read", r#"{"path":"../home/studio.db"}"#);
    assert!(outside.contains(r#""ok":false"#), "{outside}");

    // Extension is never a condition for editing or searching text.
    let project = temp.path().join("first");
    std::fs::write(project.join("custom.unknown"), "QoreUniversal \u{0639}\n").unwrap();
    std::fs::write(project.join("Dockerfile"), "QoreUniversal FROM scratch\n").unwrap();
    std::fs::write(project.join("binary.txt"), b"\xff\x00QoreUniversal").unwrap();
    std::fs::write(project.join("invalid.txt"), b"\xffQoreUniversal").unwrap();
    for path in ["custom.unknown", "Dockerfile"] {
        let body = format!(r#"{{"path":"{path}"}}"#);
        assert!(studio.ask("read", &body).contains(r#""ok":true"#));
    }
    for path in ["binary.txt", "invalid.txt"] {
        let body = format!(r#"{{"path":"{path}"}}"#);
        assert!(studio.ask("read", &body).contains(r#""ok":false"#));
    }
    let found = studio.ask("search", r#"{"words":"QoreUniversal"}"#);
    assert!(found.contains("custom.unknown") && found.contains("Dockerfile"), "{found}");
    assert!(!found.contains("binary.txt") && !found.contains("invalid.txt"), "{found}");
    assert!(studio.ask("save", r#"{"path":"binary.txt","content":"overwrite"}"#).contains(r#""ok":false"#));
    assert_eq!(std::fs::read(project.join("binary.txt")).unwrap(), b"\xff\x00QoreUniversal");
    assert!(studio.ask("save", r#"{"path":"custom.unknown","content":"changed"}"#).contains(r#""ok":true"#));

    let sources = studio.ask("sources", "{}");
    assert!(sources.contains(r#""path":"main.qore""#) && sources.contains("fn main()"), "{sources}");
    // Studio's own address stands for a program that the person is working on.
    let tried = studio.ask("request", &format!(r#"{{"method":"GET","url":"http://{here}/logo.svg","headers":"","body":""}}"#));
    assert!(tried.contains("\"job\":"), "{tried}");

    assert!(studio.ask("developer", r#"{"action":"doc","file":"main.qore"}"#).contains("Qore source reference"));
    assert!(studio.ask("developer", r#"{"action":"lint","file":"main.qore"}"#).contains(r#""status":0"#));
    assert!(studio.ask("save", r#"{"path":"main.qore","content":"fn main(){\nprint(\"hello\")\n}\n"}"#).contains(r#""ok":true"#));
    assert!(studio.ask("developer", r#"{"action":"fmt","file":"main.qore"}"#).contains(r#""status":0"#));
    assert!(std::fs::read_to_string(temp.path().join("first/main.qore")).unwrap().contains("fn main() {\n    print"));
    assert!(studio.ask("developer", r#"{"action":"fmt","file":"../outside.qore"}"#).contains(r#""status":1"#));

    let broken = r#"{"path":"main.qore","content":"fn main() {\n    let total = 40\n    print(totl + 2)\n}\n"}"#;
    assert!(studio.ask("save", broken).contains(r#""ok":true"#));
    let errors = studio.ask("check", r#"{"file":"main.qore"}"#);
    assert!(errors.contains("E0228") && errors.contains("\"replacement\":\"total\""), "{errors}");
    let fixed = studio.ask("fix", r#"{"file":"main.qore","guess":true}"#);
    assert!(fixed.contains("fixed "), "{fixed}");
    assert!(studio.ask("check", r#"{"file":"main.qore"}"#).contains(r#""errors":[]"#));
    let source = std::fs::read_to_string(temp.path().join("first/main.qore")).unwrap();
    assert!(source.contains("print(total + 2)"), "{source}");
    assert!(studio.ask("search", r#"{"words":"total"}"#).contains(r#""line":2"#));

    assert!(studio.ask("run", r#"{"mode":"run","file":"main.qore","port":"8080"}"#).contains(r#""ok":true"#));
    let start = Instant::now();
    while studio.ask("state", "{}").contains(r#""running":true"#) {
        assert!(start.elapsed() < Duration::from_secs(60), "the program does not end");
        std::thread::sleep(Duration::from_millis(100));
    }
}
