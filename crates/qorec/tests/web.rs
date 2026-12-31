//! The web server, tested over real connections in quick and release builds.

use qorec::Mode;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::Duration;

fn folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/web")
}

struct Server {
    child: Child,
    out: BufReader<ChildStdout>,
    port: u16,
    _dir: qorec::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Answer {
    status: u16,
    head: String,
    body: Vec<u8>,
}

/// A connection that keeps what it read too much.
struct Client(TcpStream, Vec<u8>);

impl Client {
    fn fill(&mut self) -> bool {
        let mut buffer = vec![0; 65536];
        let n = self.0.read(&mut buffer).expect("an answer in time");
        self.1.extend_from_slice(&buffer[..n]);
        n > 0
    }

    fn take(&mut self, n: usize) -> Vec<u8> {
        while self.1.len() < n {
            assert!(self.fill(), "closed too early");
        }
        self.1.drain(..n).collect()
    }

    fn send(&mut self, data: impl AsRef<[u8]>) {
        self.0.write_all(data.as_ref()).unwrap();
    }

    fn answer(&mut self) -> Answer {
        let end = loop {
            if let Some(i) = self.1.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            assert!(self.fill(), "closed without an answer");
        };
        let head = String::from_utf8(self.take(end)).unwrap();
        let length = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).map_or(0, |n| n.parse().unwrap());
        Answer { status: head[9..12].parse().unwrap(), body: self.take(length), head }
    }

    /// Send a masked frame, as clients must.
    fn frame(&mut self, first: u8, data: &[u8]) {
        let mask = [7, 200, 33, 91];
        let mut out = vec![first];
        match data.len() {
            n @ 0..126 => out.push(0x80 | n as u8),
            n @ 126..65536 => {
                out.push(0x80 | 126);
                out.extend((n as u16).to_be_bytes());
            }
            n => {
                out.push(0x80 | 127);
                out.extend((n as u64).to_be_bytes());
            }
        }
        out.extend(mask);
        out.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.send(out);
    }

    fn message(&mut self) -> (u8, Vec<u8>) {
        let head = self.take(2);
        let n = match head[1] {
            126 => u16::from_be_bytes(self.take(2).try_into().unwrap()) as usize,
            127 => u64::from_be_bytes(self.take(8).try_into().unwrap()) as usize,
            n => usize::from(n),
        };
        (head[0] & 15, self.take(n))
    }
}

impl Server {
    fn start(mode: Mode) -> Self {
        let dir = qorec::TempDir::new().unwrap();
        let exe = dir.path().join(if cfg!(windows) { "server.exe" } else { "server" });
        if let Err(e) = qorec::build_with(&folder().join("server.qore"), &exe, mode) {
            e.report(qorec::MessageFormat::Human);
            panic!("the server failed to build");
        }
        let mut child = Command::new(exe)
            .env("PUBLIC", folder().join("public"))
            .env_remove("HOST")
            .env("PORT", "0")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let port = line.trim().parse().unwrap();
        Server { child, out, port, _dir: dir }
    }

    fn connect(&self) -> Client {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        Client(stream, Vec::new())
    }

    fn request(&self, method: &str, path: &str, headers: &str, body: &[u8]) -> Answer {
        let mut c = self.connect();
        let length = if body.is_empty() { String::new() } else { format!("Content-Length: {}\r\n", body.len()) };
        c.send([format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n{headers}{length}\r\n").as_bytes(), body].concat());
        c.answer()
    }

    fn get(&self, path: &str) -> (u16, String) {
        let a = self.request("GET", path, "", b"");
        (a.status, String::from_utf8(a.body).unwrap())
    }

    fn raw(&self, data: &str) -> u16 {
        let mut c = self.connect();
        c.send(data);
        c.answer().status
    }

    fn socket(&self, path: &str, headers: &str) -> (Client, Answer) {
        let mut c = self.connect();
        c.send(format!(
            "GET {path} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: keep-alive, Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{headers}\r\n"
        ));
        let answer = c.answer();
        (c, answer)
    }
}

fn ok(body: &str) -> (u16, String) {
    (200, body.to_string())
}

fn requests(s: &Server) {
    assert_eq!(s.get("/"), ok("hi"));
    assert_eq!(s.get("/u/a%20b/p/x%2Fy?q=1+2%263&z"), ok("a b|x/y|1 2&3|"));
    assert_eq!(s.get("/deep/a/b"), ok("a/b"));
    assert_eq!(s.get("/nope").0, 404);
    assert_eq!(s.get("/echo").0, 405);
    let head = "HEAD / HTTP/1.0\r\n\r\n";
    let mut c = s.connect();
    c.send(head);
    let mut all = String::new();
    c.0.read_to_string(&mut all).unwrap();
    assert!(all.starts_with("HTTP/1.1 200 OK\r\n") && all.contains("Content-Length: 2\r\n") && all.ends_with("\r\n\r\n"), "{all}");

    let body: Vec<u8> = (0..2_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    assert!(s.request("POST", "/echo", "", &body).body == body);
    assert_eq!(s.request("POST", "/form", "", b"a=1%202&b+c=%C3%BC").body, "1 2/ü".as_bytes());
    let a = s.request("GET", "/cookie", "Cookie: x=1; sid=he%20y; z=2\r\n", b"");
    assert_eq!((a.status, a.body.as_slice()), (201, &b"he y"[..]));
    assert!(a.head.contains("\r\nSet-Cookie: sid=a%20b%3Bc; Path=/; HttpOnly; SameSite=Lax; Max-Age=60\r\n"), "{}", a.head);
    assert!(a.head.contains("\r\nX-Y: z\r\n"));
    let a = s.request("GET", "/go", "", b"");
    assert!(a.status == 303 && a.head.contains("\r\nLocation: /\r\n"));
    assert_eq!(s.request("GET", "/hdr", "x-tEST:   v v  \r\n", b"").body, b"v v");
}

fn connections(s: &Server) {
    // Many requests at once, answered in order.
    let mut c = s.connect();
    c.send("GET / HTTP/1.1\r\nHost: x\r\n\r\nGET /u/1/p/2 HTTP/1.1\r\nHost: x\r\n\r\n".repeat(100));
    for _ in 0..100 {
        assert_eq!(c.answer().body, b"hi");
        assert_eq!(c.answer().body, b"1|2||");
    }
    // One byte at a time, with a chunked body.
    c.0.set_nodelay(true).unwrap();
    for b in
        "POST /echo HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n5;a=b\r\nhello\r\n6\r\n world\r\n0\r\nT: x\r\n\r\n".bytes()
    {
        c.send([b]);
    }
    assert_eq!(c.answer().body, b"hello world");
    // A client that does not read must not stop the others.
    let mut slow = s.connect();
    slow.send("GET /big HTTP/1.1\r\nHost: x\r\n\r\n".repeat(10));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.get("/"), ok("hi"));
    for _ in 0..10 {
        assert_eq!(slow.answer().body.len(), 3_000_000);
    }
    // A client may stop sending before it reads.
    let mut c = s.connect();
    c.send("GET / HTTP/1.1\r\nHost: x\r\n\r\n");
    c.0.shutdown(Shutdown::Write).unwrap();
    assert_eq!(c.answer().body, b"hi");
}

fn broken_requests(s: &Server) {
    let host = "Host: x\r\n";
    for (data, status) in [
        ("GET / HTTP/1.1\r\n\r\n".to_string(), 400),
        ("GET / HTTP/1.0\r\n\r\n".into(), 200),
        (format!("G@T / HTTP/1.1\r\n{host}\r\n"), 400),
        (format!("GET / HTTP/2.0\r\n{host}\r\n"), 505),
        (format!("GET x HTTP/1.1\r\n{host}\r\n"), 400),
        (format!("GET / HTTP/1.1\r\n{host}{host}\r\n"), 400),
        (format!("GET / HTTP/1.1\r\n{host} folded: x\r\n\r\n"), 400),
        (format!("GET / HTTP/1.1\r\n{host}a : x\r\n\r\n"), 400),
        (format!("GET / HTTP/1.1\r\n{host}a: {}\r\n\r\n", "x".repeat(70_000)), 431),
        (format!("GET / HTTP/1.1\r\n{host}{}\r\n", "a: b\r\n".repeat(200)), 431),
        // Requests that two servers could cut apart in different places.
        (format!("POST / HTTP/1.1\r\n{host}Content-Length: 3\r\nContent-Length: 4\r\n\r\nabcd"), 400),
        (format!("POST / HTTP/1.1\r\n{host}Content-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\n"), 400),
        (format!("POST / HTTP/1.1\r\n{host}Content-Length: +3\r\n\r\n"), 400),
        (format!("POST / HTTP/1.1\r\n{host}Content-Length: 99999999999\r\n\r\n"), 413),
        (format!("POST / HTTP/1.1\r\n{host}Transfer-Encoding: chunked\r\n\r\nzz\r\n"), 400),
        (format!("POST / HTTP/1.1\r\n{host}Transfer-Encoding: gzip\r\n\r\n"), 501),
    ] {
        assert_eq!(s.raw(&data), status, "{}", &data[..data.len().min(90)]);
    }
}

fn files(s: &Server) {
    assert_eq!(s.get("/about").1.trim_end(), "about");
    assert_eq!(s.get("/sub/").1.trim_end(), "<p>index");
    assert_eq!(s.get("/sub").0, 308);
    for path in
        ["/../server.qore", "/..%2fserver.qore", "/%2e%2e/server.qore", "/.hidden", "/sub/..%5c..%5cserver.qore", "//etc/passwd", "/a%00b"]
    {
        assert_eq!(s.get(path).0, 404, "{path}");
    }
    let whole = s.request("GET", "/about.html", "", b"");
    let tag = whole.head.lines().find_map(|l| l.strip_prefix("ETag: ")).unwrap();
    assert!(whole.head.contains("Content-Type: text/html; charset=utf-8\r\n"));
    assert_eq!(s.request("GET", "/about.html", &format!("If-None-Match: {tag}\r\n"), b"").status, 304);
    let part = s.request("GET", "/about.html", "Range: bytes=1-3\r\n", b"");
    assert_eq!((part.status, part.body.as_slice()), (206, &b"bou"[..]));
}

fn other_sites(s: &Server) {
    let good = "Origin: https://ok.example\r\n";
    let allowed = |headers: &str| s.request("GET", "/", headers, b"").head.contains("Access-Control-Allow-Origin: https://ok.example\r\n");
    assert!(allowed(good) && !allowed("Origin: https://bad.example\r\n"));
    let ask = format!("{good}Access-Control-Request-Method: PUT\r\n");
    assert_eq!(s.request("OPTIONS", "/echo", &ask, b"").status, 204);
    assert_eq!(s.socket("/ws/x", good).1.status, 101);
    assert_eq!(s.socket("/ws/x", "Origin: http://localhost\r\n").1.status, 101);
    assert_eq!(s.socket("/ws/x", "Origin: https://bad.example\r\n").1.status, 403);
}

fn sockets(s: &Server) {
    assert_eq!(s.socket("/private", "").1.status, 401);
    assert_eq!(s.socket("/nowhere", "").1.status, 404);
    let open = |room: &str| {
        let (mut c, answer) = s.socket(&format!("/ws/{room}"), "");
        // The key and answer of RFC 6455.
        assert!(answer.status == 101 && answer.head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"));
        assert_eq!(c.message(), (1, format!("welcome {room}").into_bytes()));
        c
    };
    let (mut a, mut b, mut other) = (open("one"), open("one"), open("two"));
    a.frame(0x81, b"hey");
    assert_eq!(a.message(), (1, b"one: hey".to_vec()));
    assert_eq!(b.message(), (1, b"one: hey".to_vec()));
    let long = "é".repeat(40_000);
    a.frame(0x81, long.as_bytes());
    assert!(b.message() == (1, format!("one: {long}").into_bytes()));
    a.message();
    // A message in three parts, with a ping in between.
    a.frame(0x01, b"x");
    a.frame(0x89, b"ping");
    a.frame(0x00, b"y");
    a.frame(0x80, b"z");
    assert_eq!(a.message(), (10, b"ping".to_vec()));
    assert_eq!(a.message(), (1, b"one: xyz".to_vec()));
    b.message();
    a.frame(0x81, b"quit");
    assert_eq!(a.message(), (8, 1000u16.to_be_bytes().to_vec()));
    assert_eq!(b.message(), (1, b"left".to_vec()));
    // The other room heard none of this, and broken text ends the connection.
    other.frame(0x81, b"\xff");
    assert_eq!(other.message(), (8, 1007u16.to_be_bytes().to_vec()));
    let mut unmasked = open("three");
    unmasked.send(b"\x81\x01x");
    assert_eq!(unmasked.message(), (8, 1002u16.to_be_bytes().to_vec()));
}

fn serve(mode: Mode) {
    let mut s = Server::start(mode);
    requests(&s);
    connections(&s);
    broken_requests(&s);
    files(&s);
    other_sites(&s);
    sockets(&s);
    std::thread::sleep(Duration::from_millis(250));
    assert!(s.get("/ticks").1.parse::<u32>().unwrap() > 0);
    assert_eq!(s.get("/stop"), ok("bye"));
    let mut rest = String::new();
    s.out.read_to_string(&mut rest).unwrap();
    assert_eq!(rest.trim_end(), "stopped");
    assert!(s.child.wait().unwrap().success());
}

#[test]
fn quick_server() {
    serve(Mode::Quick);
}

#[test]
fn release_server() {
    serve(Mode::Release);
}

#[test]
fn a_panic_is_answered() {
    let mut s = Server::start(Mode::Quick);
    assert_eq!(s.get("/panic").0, 500);
    assert_eq!(s.child.wait().unwrap().code(), Some(101));
}

/// Workers that panic are replaced, and all of them stop together.
#[cfg(unix)]
#[test]
fn workers() {
    let dir = qorec::TempDir::new().unwrap();
    let source = dir.path().join("workers.qore");
    std::fs::write(
        &source,
        "fn main() {\n    web::workers(2)\n    web::listen(env::get(\"PORT\", \"\").to_int(0))\n    print(\"up\")\n    while web::next() {\n        if web::get(\"/panic\") { panic(\"no\") } else if web::get(\"/slow\") {\n            time::sleep(200)\n            web::text(\"{web::worker()}\") } else if web::get(\"/\") { web::text(\"{web::worker()}\") }\n    }\n}\n",
    )
    .unwrap();
    let exe = dir.path().join("workers");
    qorec::build(&source, &exe).unwrap();
    // Workers share a port, so it cannot be 0. Take one that was free.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut child = Command::new(&exe).env("PORT", port.to_string()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut wait = |n| (0..n).for_each(|_| assert_eq!(out.by_ref().lines().next().unwrap().unwrap(), "up"));
    wait(2);
    let mut s = Server { child, out: BufReader::new(empty()), port, _dir: dir };
    let mut seen = [false; 2];
    for _ in 0..100 {
        // While one worker is busy, the other one answers.
        let mut slow = s.connect();
        slow.send("GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n");
        std::thread::sleep(Duration::from_millis(50));
        seen[s.get("/").1.parse::<usize>().unwrap()] = true;
        seen[String::from_utf8(slow.answer().body).unwrap().parse::<usize>().unwrap()] = true;
        if seen == [true; 2] {
            break;
        }
    }
    assert_eq!(seen, [true; 2]);
    assert_eq!(s.get("/panic").0, 500);
    wait(1);
    assert_eq!(s.get("/").0, 200);
    assert!(Command::new("kill").arg(s.child.id().to_string()).status().unwrap().success());
    assert!(s.child.wait().unwrap().success());
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
}

#[cfg(unix)]
fn empty() -> ChildStdout {
    let mut done = Command::new("true").stdout(Stdio::piped()).spawn().unwrap();
    done.wait().unwrap();
    done.stdout.take().unwrap()
}

#[test]
fn the_store_survives_a_restart_and_a_torn_write() {
    let dir = qorec::TempDir::new().unwrap();
    let exe = dir.path().join(if cfg!(windows) { "store.exe" } else { "store" });
    qorec::build(&folder().join("store.qore"), &exe).unwrap();
    let file = dir.path().join("store.db");
    let run = || {
        let out = Command::new(&exe).env("STORE", &file).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
    };
    assert_eq!(run(), "0 [] [] false\n");
    assert_eq!(run(), "2 [x\n= 1 1\n] [ünï] false\n");
    // The end of the last change never reached the disk.
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, &bytes[..bytes.len() - 3]).unwrap();
    assert_eq!(run(), "3 [x\n= 1 1\nx\n= 1 1\n] [ünï] true\n");
    assert_eq!(run(), "2 [x\n= 1 1\nx\n= 1 1\nx\n= 1 1\n] [ünï] false\n");
    // Something else is never overwritten.
    std::fs::write(&file, "my notes").unwrap();
    let out = Command::new(&exe).env("STORE", &file).output().unwrap();
    assert_eq!(out.status.code(), Some(101));
    assert_eq!(std::fs::read(&file).unwrap(), b"my notes");
}
