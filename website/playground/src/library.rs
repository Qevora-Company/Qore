//! Qore's library, for programs that run in a web page. The rules are those of
//! `crates/qore_codegen/runtime/qore_lib.c` and `qore_web.c`.
//!
//! A server has no network here: it waits until the page hands it a request.
//! Files and `db::` are kept in memory and gone when the program stops.

use crate::interp::format_float;
use std::collections::HashMap;

pub enum Arg {
    Str(Vec<u8>),
    Int(i64),
    Float(f64),
}

pub enum Value {
    Unit,
    Int(i64),
    Float(f64),
    Text(Vec<u8>),
}

/// Why a call did not return.
pub enum Stop {
    Panic(String),
    /// `web::next` has nothing to do until the next request.
    Wait,
}

#[derive(Default, Clone)]
pub struct Request {
    pub method: String,
    /// With what follows `?`.
    pub url: String,
    pub body: String,
}

pub struct Answer {
    pub status: i64,
    pub kind: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

#[derive(Default)]
pub struct Library {
    db: Vec<(Vec<u8>, Vec<u8>)>,
    files: HashMap<Vec<u8>, Vec<u8>>,
    pub port: Option<i64>,
    stopping: bool,
    /// The request to handle next.
    pub waiting: Option<Request>,
    /// The one being handled.
    current: Option<Request>,
    params: Vec<(Vec<u8>, Vec<u8>)>,
    status: i64,
    headers: Vec<(String, String)>,
    other_method: bool,
    pub answer: Option<Answer>,
}

fn lossy(v: &[u8]) -> String {
    String::from_utf8_lossy(v).into_owned()
}

fn find(text: &[u8], what: &[u8]) -> Option<usize> {
    if what.is_empty() {
        return Some(0);
    }
    text.windows(what.len()).position(|w| w == what)
}

fn trim(v: &[u8]) -> &[u8] {
    let space = |c: &u8| *c == b' ' || (9..=13).contains(c);
    let start = v.iter().position(|c| !space(c)).unwrap_or(v.len());
    let end = v.iter().rposition(|c| !space(c)).map_or(start, |i| i + 1);
    &v[start..end]
}

fn split<'a>(mut v: &'a [u8], by: &[u8]) -> Vec<&'a [u8]> {
    let mut parts = Vec::new();
    while let Some(at) = find(v, by) {
        parts.push(&v[..at]);
        v = &v[at + by.len()..];
    }
    parts.push(v);
    parts
}

fn parse_int(v: &[u8]) -> Option<i64> {
    std::str::from_utf8(v).ok()?.parse().ok()
}

fn parse_float(v: &[u8]) -> Option<f64> {
    if v.is_empty() || v.len() >= 400 || !v.iter().all(|c| b"0123456789+-.eE".contains(c)) {
        return None;
    }
    std::str::from_utf8(v).ok()?.parse().ok().filter(|x: &f64| x.is_finite())
}

fn hex(c: u8) -> Option<u32> {
    char::from(c).to_digit(16)
}

fn url_decode(s: &[u8], plus: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let digits = (s.get(i + 1).copied().and_then(hex), s.get(i + 2).copied().and_then(hex));
        match (s[i], digits) {
            (b'%', (Some(a), Some(b))) => {
                out.push((a * 16 + b) as u8);
                i += 2;
            }
            (b'+', _) if plus => out.push(b' '),
            (c, _) => out.push(c),
        }
        i += 1;
    }
    out
}

/// A value in `a=1&b=2`, or nothing.
fn field(s: &[u8], name: &[u8]) -> Vec<u8> {
    for pair in s.split(|&c| c == b'&') {
        let equals = pair.iter().position(|&c| c == b'=').unwrap_or(pair.len());
        if url_decode(&pair[..equals], true) == name {
            return url_decode(pair.get(equals + 1..).unwrap_or_default(), true);
        }
    }
    Vec::new()
}

fn json_text(s: &[u8]) -> Vec<u8> {
    let mut out = vec![b'"'];
    for &c in s {
        match c {
            b'"' | b'\\' => out.extend([b'\\', c]),
            b'\n' => out.extend(b"\\n"),
            b'\r' => out.extend(b"\\r"),
            b'\t' => out.extend(b"\\t"),
            0..=31 => out.extend(format!("\\u{c:04x}").bytes()),
            _ => out.push(c),
        }
    }
    out.push(b'"');
    out
}

/// A place in a JSON document that is being read.
struct Json<'a> {
    all: &'a [u8],
    at: usize,
}

/// Where a value is, and how many values it has if it is a list or an object.
type Found = Option<(usize, usize, i64)>;

impl Json<'_> {
    fn space(&mut self) {
        while matches!(self.all.get(self.at), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
    }

    fn take(&mut self, wanted: u8) -> bool {
        self.space();
        let found = self.all.get(self.at) == Some(&wanted);
        self.at += usize::from(found);
        found
    }

    fn string(&mut self) -> Option<(usize, usize)> {
        if !self.take(b'"') {
            return None;
        }
        let start = self.at;
        loop {
            let c = *self.all.get(self.at)?;
            self.at += 1;
            match c {
                b'"' => return Some((start, self.at - 1)),
                0..=31 => return None,
                b'\\' => {
                    let e = *self.all.get(self.at)?;
                    self.at += 1;
                    if e == b'u' {
                        for _ in 0..4 {
                            hex(*self.all.get(self.at)?)?;
                            self.at += 1;
                        }
                    } else if !b"\"\\/bfnrt".contains(&e) {
                        return None;
                    }
                }
                _ => {}
            }
        }
    }

    fn digits(&mut self) -> Option<()> {
        let start = self.at;
        while self.all.get(self.at).is_some_and(u8::is_ascii_digit) {
            self.at += 1;
        }
        (self.at > start).then_some(())
    }

    fn number(&mut self) -> Option<()> {
        self.at += usize::from(self.all.get(self.at) == Some(&b'-'));
        let first = self.at;
        self.digits()?;
        if self.all[first] == b'0' && self.at - first > 1 {
            return None;
        }
        if self.all.get(self.at) == Some(&b'.') {
            self.at += 1;
            self.digits()?;
        }
        if matches!(self.all.get(self.at), Some(b'e' | b'E')) {
            self.at += 1;
            self.at += usize::from(matches!(self.all.get(self.at), Some(b'+' | b'-')));
            self.digits()?;
        }
        Some(())
    }

    /// Read one value, checking it, and find what `path` names inside it.
    /// Nothing if the document is broken.
    fn value(&mut self, path: Option<&[u8]>, depth: u32) -> Option<Found> {
        self.space();
        if depth > 200 {
            return None;
        }
        let start = self.at;
        let mut count = -1;
        let mut found = None;
        let deeper = path.filter(|p| !p.is_empty()).map(|p| match p.iter().position(|&c| c == b'.') {
            Some(dot) => (&p[..dot], &p[dot + 1..]),
            None => (p, &p[p.len()..]),
        });
        match *self.all.get(self.at)? {
            open @ (b'{' | b'[') => {
                let close = open + 2;
                self.at += 1;
                count = 0;
                if !self.take(close) {
                    loop {
                        let name = if open == b'{' {
                            let (from, to) = self.string()?;
                            if !self.take(b':') {
                                return None;
                            }
                            unescape(&self.all[from..to])
                        } else {
                            count.to_string().into_bytes()
                        };
                        // As in JavaScript, the last of equal keys wins.
                        let inside = deeper.filter(|(wanted, _)| *wanted == name).map(|(_, rest)| rest);
                        let got = self.value(inside, depth + 1)?;
                        if inside.is_some() {
                            found = got;
                        }
                        count += 1;
                        if self.take(close) {
                            break;
                        }
                        if !self.take(b',') {
                            return None;
                        }
                    }
                }
            }
            b'"' => {
                self.string()?;
            }
            b'-' | b'0'..=b'9' => self.number()?,
            _ => {
                let word = ["true", "false", "null"].iter().find(|w| self.all[self.at..].starts_with(w.as_bytes()))?;
                self.at += word.len();
            }
        }
        Some(if path.is_some_and(<[u8]>::is_empty) { Some((start, self.at, count)) } else { found })
    }
}

fn unescape(s: &[u8]) -> Vec<u8> {
    let code = |at: usize| s.get(at..at + 4).and_then(|d| d.iter().try_fold(0, |n, &c| Some(n * 16 + hex(c)?)));
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] != b'\\' {
            out.push(s[i]);
            i += 1;
            continue;
        }
        let c = s.get(i + 1).copied().unwrap_or(b'\\');
        i += 2;
        out.push(match c {
            b'b' => 8,
            b'f' => 12,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'u' => {
                let mut n = code(i).unwrap_or(0xFFFD);
                i += 4;
                if (0xD800..0xDC00).contains(&n) && s.get(i..i + 2) == Some(b"\\u") {
                    if let Some(low) = code(i + 2).filter(|l| (0xDC00..0xE000).contains(l)) {
                        n = 0x10000 + ((n - 0xD800) << 10) + (low - 0xDC00);
                        i += 6;
                    }
                }
                out.extend(char::from_u32(n).unwrap_or('\u{FFFD}').to_string().bytes());
                continue;
            }
            c => c,
        });
    }
    out
}

fn json_at<'a>(all: &'a [u8], path: &[u8]) -> Option<(&'a [u8], i64)> {
    let mut json = Json { all, at: 0 };
    let found = json.value(Some(path), 0)?;
    json.space();
    let (from, to, count) = found.filter(|_| json.at == all.len())?;
    Some((&all[from..to], count))
}

fn format_time(ms: i64) -> String {
    let (days, rest) = (ms / 86_400_000, ms % 86_400_000);
    // Days since 1 March of the year 0, in 400-year eras.
    let z = days + 719_468;
    let (era, day) = (z / 146_097, z % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let m = (5 * day + 2) / 153;
    let (day, month) = (day - (153 * m + 2) / 5 + 1, if m < 10 { m + 3 } else { m - 9 });
    let year = year + era * 400 + i64::from(month <= 2);
    let (h, min, s) = (rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{min:02}:{s:02}.{:03}Z", rest % 1000)
}

fn random() -> u64 {
    let mut bytes = [0; 8];
    crate::host::random(&mut bytes);
    u64::from_le_bytes(bytes)
}

fn reason(status: i64) -> &'static str {
    match status {
        405 => "Method Not Allowed",
        _ => "Not Found",
    }
}

impl Library {
    /// Answer what the program left without an answer.
    fn finish(&mut self) {
        if self.current.take().is_some() && self.answer.is_none() {
            let status = if self.other_method { 405 } else { 404 };
            self.answer =
                Some(Answer { status, kind: "text/plain; charset=utf-8".into(), headers: Vec::new(), body: reason(status).into() });
        }
    }

    fn respond(&mut self, kind: &str, body: &[u8]) -> Result<Value, Stop> {
        if self.current.is_none() {
            return Err(Stop::Panic("there is no request to answer".into()));
        }
        if self.answer.is_some() {
            return Err(Stop::Panic("this request was already answered".into()));
        }
        let headers = std::mem::take(&mut self.headers);
        self.answer = Some(Answer { status: self.status, kind: kind.into(), headers, body: lossy(body) });
        Ok(Value::Unit)
    }

    fn route(&mut self, method: &[u8], pattern: &[u8]) -> bool {
        let Some(request) = self.current.as_ref().filter(|_| self.answer.is_none()) else { return false };
        let path = request.url.split('?').next().unwrap_or("").as_bytes();
        let same = method == request.method.as_bytes();
        let mut params = Vec::new();
        if pattern != path {
            let (mut want, mut have) = (pattern.split(|&c| c == b'/'), path);
            if want.next() != Some(b"") {
                return false;
            }
            for part in want {
                let Some(rest) = have.strip_prefix(b"/") else { return false };
                let end = rest.iter().position(|&c| c == b'/').unwrap_or(rest.len());
                match part.first() {
                    Some(b'*') => {
                        params.push((part[1..].to_vec(), rest.to_vec()));
                        have = b"";
                        break;
                    }
                    Some(b':') if end > 0 => params.push((part[1..].to_vec(), rest[..end].to_vec())),
                    Some(b':') => return false,
                    _ if url_decode(&rest[..end], false) == part => {}
                    _ => return false,
                }
                have = &rest[end..];
            }
            if !have.is_empty() {
                return false;
            }
        }
        self.params = params;
        self.other_method |= !same;
        same
    }

    pub fn call(&mut self, name: &str, args: &[Arg]) -> Result<Value, Stop> {
        let s = |n: usize| match &args[n] {
            Arg::Str(v) => v.as_slice(),
            _ => b"",
        };
        let int = |n: usize| if let Arg::Int(v) = args[n] { v } else { 0 };
        let float = |n: usize| if let Arg::Float(v) = args[n] { v } else { 0.0 };
        let fail = |message: &str| Err(Stop::Panic(message.into()));
        let yes = |b: bool| Ok(Value::Int(i64::from(b)));
        let text = |v: &[u8]| Ok(Value::Text(v.to_vec()));
        let request = self.current.clone().unwrap_or_default();
        let (path, query) = request.url.split_once('?').unwrap_or((&request.url, ""));
        match name {
            "_json::text" => Ok(Value::Text(json_text(s(0)))),
            "_json::float" => Ok(Value::Text(if float(0).is_finite() { format_float(float(0)) } else { "null".into() }.into_bytes())),
            "text::contains" => yes(find(s(0), s(1)).is_some()),
            "text::starts_with" => yes(s(0).starts_with(s(1))),
            "text::ends_with" => yes(s(0).ends_with(s(1))),
            "text::find" => Ok(Value::Int(find(s(0), s(1)).map_or(-1, |i| i as i64))),
            "text::byte" => match usize::try_from(int(1)).ok().and_then(|i| s(0).get(i)) {
                Some(&b) => Ok(Value::Int(b.into())),
                None => fail("text index out of bounds"),
            },
            "text::slice" => match (usize::try_from(int(1)), usize::try_from(int(2))) {
                (Ok(from), Ok(to)) if from <= to && to <= s(0).len() => text(&s(0)[from..to]),
                _ => fail("text slice out of bounds"),
            },
            "text::trim" => text(trim(s(0))),
            "text::lower" => text(&s(0).to_ascii_lowercase()),
            "text::upper" => text(&s(0).to_ascii_uppercase()),
            "text::replace" if s(1).is_empty() => text(s(0)),
            "text::replace" => text(&split(s(0), s(1)).join(s(2))),
            "text::parts" | "text::part" if s(1).is_empty() => fail("the separator is empty"),
            "text::parts" => Ok(Value::Int(split(s(0), s(1)).len() as i64)),
            "text::part" => text(usize::try_from(int(2)).ok().and_then(|i| split(s(0), s(1)).get(i).copied()).unwrap_or_default()),
            "text::to_int" => Ok(Value::Int(parse_int(trim(s(0))).unwrap_or(int(1)))),
            "text::to_float" => Ok(Value::Float(parse_float(trim(s(0))).unwrap_or(float(1)))),
            "text::is_int" => yes(parse_int(trim(s(0))).is_some()),
            "text::html" => {
                let mut out = Vec::new();
                for &c in s(0) {
                    match c {
                        b'&' => out.extend(b"&amp;"),
                        b'<' => out.extend(b"&lt;"),
                        b'>' => out.extend(b"&gt;"),
                        b'"' => out.extend(b"&quot;"),
                        b'\'' => out.extend(b"&#39;"),
                        _ => out.push(c),
                    }
                }
                Ok(Value::Text(out))
            }
            "text::url_encode" => {
                let mut out = Vec::new();
                for &c in s(0) {
                    if c.is_ascii_alphanumeric() || b"-_.~".contains(&c) {
                        out.push(c);
                    } else {
                        out.extend(format!("%{c:02X}").bytes());
                    }
                }
                Ok(Value::Text(out))
            }
            "text::url_decode" => Ok(Value::Text(url_decode(s(0), true))),
            "text::is_json" => yes(json_at(s(0), b"").is_some()),
            "text::json_has" => yes(json_at(s(0), s(1)).is_some()),
            "text::json_get" => match json_at(s(0), s(1)) {
                Some((v, _)) if v[0] == b'"' => Ok(Value::Text(unescape(&v[1..v.len() - 1]))),
                found => text(found.map_or(b"", |(v, _)| v)),
            },
            "text::json_int" => Ok(Value::Int(json_at(s(0), s(1)).and_then(|(v, _)| parse_int(v)).unwrap_or(int(2)))),
            "text::json_float" => Ok(Value::Float(json_at(s(0), s(1)).and_then(|(v, _)| parse_float(v)).unwrap_or(float(2)))),
            "text::json_bool" => match json_at(s(0), s(1)) {
                Some((b"true", _)) => yes(true),
                Some((b"false", _)) => yes(false),
                _ => Ok(Value::Int(int(2))),
            },
            "text::json_len" => Ok(Value::Int(json_at(s(0), s(1)).map_or(-1, |(_, n)| n))),
            "json::raw" => text(s(0)),

            "web::listen" if self.port.is_some() => fail("web::listen was already called"),
            "web::listen" if !(0..=65535).contains(&int(0)) => fail("a port is a number from 0 to 65535"),
            "web::listen" => {
                self.port = Some(if int(0) == 0 { 8080 } else { int(0) });
                Ok(Value::Unit)
            }
            "web::port" => Ok(Value::Int(self.port.unwrap_or(0))),
            "web::next" if self.port.is_none() => fail("call web::listen before web::next"),
            "web::next" => {
                self.finish();
                if self.stopping {
                    return yes(false);
                }
                let Some(next) = self.waiting.take() else { return Err(Stop::Wait) };
                (self.current, self.status, self.other_method) = (Some(next), 200, false);
                self.params.clear();
                self.headers.clear();
                self.answer = None;
                yes(true)
            }
            "web::get" | "web::post" | "web::put" | "web::patch" | "web::delete" => {
                yes(self.route(name[5..].to_uppercase().as_bytes(), s(0)))
            }
            "web::route" => yes(self.route(s(0), s(1))),
            "web::param" => match self.params.iter().find(|(name, _)| name == s(0)) {
                Some((_, value)) => Ok(Value::Text(url_decode(value, false))),
                None => fail(&format!("the route has no parameter `{}`", lossy(s(0)))),
            },
            "web::query" => Ok(Value::Text(field(query.as_bytes(), s(0)))),
            "web::form" => Ok(Value::Text(field(request.body.as_bytes(), s(0)))),
            "web::body" => text(request.body.as_bytes()),
            "web::header" | "web::cookie" => text(b""),
            "web::method" => text(request.method.as_bytes()),
            "web::path" => text(path.as_bytes()),
            "web::ip" => text(b"127.0.0.1"),
            "web::status" if !(200..=599).contains(&int(0)) => fail("an HTTP status is a number from 200 to 599"),
            "web::status" => {
                self.status = int(0);
                Ok(Value::Unit)
            }
            "web::set_header" => {
                self.headers.push((lossy(s(0)), lossy(s(1))));
                Ok(Value::Unit)
            }
            "web::set_cookie" => Ok(Value::Unit),
            "web::text" => self.respond("text/plain; charset=utf-8", s(0)),
            "web::html" => self.respond("text/html; charset=utf-8", s(0)),
            "web::json" => self.respond("application/json", s(0)),
            "web::answer" => self.respond(&lossy(s(0)), s(1)),
            "web::redirect" => {
                self.headers.push(("Location".into(), lossy(s(0))));
                if self.status == 200 {
                    self.status = 303;
                }
                self.respond("", b"")
            }
            // Nothing opens a WebSocket or serves a folder in the page.
            "web::opened" | "web::message" | "web::closed" | "web::send" | "web::tick" | "web::file" | "web::files" => yes(false),
            "web::client" | "web::clients" | "web::broadcast" | "web::worker" => Ok(Value::Int(0)),
            "web::reply" => fail("web::reply answers a WebSocket; answer a request with web::text, web::json or web::html"),
            "web::allow" | "web::close" | "web::every" | "web::workers" | "db::open" => Ok(Value::Unit),
            "web::stop" => {
                self.stopping = true;
                Ok(Value::Unit)
            }

            "db::set" => {
                match self.db.iter_mut().find(|(k, _)| k == s(0)) {
                    Some(entry) => entry.1 = s(1).to_vec(),
                    None => self.db.push((s(0).to_vec(), s(1).to_vec())),
                }
                Ok(Value::Unit)
            }
            "db::get" => text(self.db.iter().find(|(k, _)| k == s(0)).map_or(b"", |(_, v)| v)),
            "db::has" => yes(self.db.iter().any(|(k, _)| k == s(0))),
            "db::remove" => {
                let before = self.db.len();
                self.db.retain(|(k, _)| k != s(0));
                yes(self.db.len() < before)
            }
            "db::len" => Ok(Value::Int(self.db.len() as i64)),
            "db::key" => match usize::try_from(int(0)).ok().and_then(|i| self.db.get(i)) {
                Some((key, _)) => text(key),
                None => fail("db::key index out of bounds"),
            },
            "file::read" => match self.files.get(s(0)) {
                Some(content) => text(content),
                None => fail(&format!("cannot read file `{}`: No such file or directory", lossy(s(0)))),
            },
            "file::exists" => yes(self.files.contains_key(s(0))),
            "file::write" => {
                self.files.insert(s(0).to_vec(), s(1).to_vec());
                yes(true)
            }
            "file::append" => {
                self.files.entry(s(0).to_vec()).or_default().extend_from_slice(s(1));
                yes(true)
            }
            "env::get" => text(s(1)),
            "time::now" => Ok(Value::Int(crate::host::now())),
            "time::format" if !(0..=253_402_300_799_999).contains(&int(0)) => fail("time out of range"),
            "time::format" => Ok(Value::Text(format_time(int(0)).into_bytes())),
            "random::int" if int(0) >= int(1) => fail("random::int needs low < high"),
            "random::int" => {
                let span = int(1).wrapping_sub(int(0)) as u64;
                Ok(Value::Int(int(0).wrapping_add((random() % span) as i64)))
            }
            "random::token" => Ok(Value::Text(format!("{:016x}{:016x}", random(), random()).into_bytes())),
            _ => fail(&format!("`{name}` works only in a program on your own computer")),
        }
    }
}
