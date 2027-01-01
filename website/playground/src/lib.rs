//! The Qore compiler's own front end, with an interpreter in place of the
//! native backends, for running Qore on a web page.

pub mod interp;
pub mod library;

use interp::{Machine, Output, Panic, State};
use library::Request;
use qore_diag::{Diagnostic, SourceMap, Span};
use qore_sema::hir::Program;
use qore_syntax::ast::{Block, Function, Ident, Item, ItemKind, TEST_PREFIX};
use serde_json::{json, Value};
use std::collections::HashSet;

const FILE: &str = "main.qore";

type Checked = Result<(Program, SourceMap), (Vec<Diagnostic>, SourceMap)>;

fn check(text: &str, tests: bool) -> Checked {
    let mut map = SourceMap::default();
    let id = map.add(FILE, text);
    let program = qore_syntax::parse(id, text).and_then(|mut items| {
        if tests {
            add_main(&mut items);
        } else {
            qore_syntax::ast::strip_tests(&mut items);
        }
        qore_sema::analyze(&items)
    });
    match program {
        Ok(p) => Ok((p, map)),
        Err(d) => Err((d, map)),
    }
}

/// Tests work in files without a `main`.
fn add_main(items: &mut Vec<Item>) {
    let tests = items.iter().any(|i| i.name.name.starts_with(TEST_PREFIX));
    if tests && !items.iter().any(|i| i.name.name == "main") {
        let span = Span::default();
        let body = Block { stmts: Vec::new(), tail: None, span };
        let kind = ItemKind::Function(Function { type_params: Vec::new(), params: Vec::new(), ret: None, body });
        items.push(Item { public: false, name: Ident { name: "main".into(), span }, kind });
    }
}

fn errors(diagnostics: &[Diagnostic], map: &SourceMap) -> Value {
    let list: Vec<Value> = diagnostics
        .iter()
        .map(|d| {
            let ((line, column), (end_line, end_column)) = (map.line_col(0, d.span.start), map.line_col(0, d.span.end));
            json!({
                "code": d.code, "message": d.message, "text": d.render(map), "fixable": d.fix.as_ref().is_some_and(|f| f.certain),
                "line": line, "column": column, "endLine": end_line, "endColumn": end_column,
            })
        })
        .collect();
    json!({ "errors": list })
}

/// Every error in the program and its tests, as `qore check` finds them.
pub fn check_json(text: &str) -> Value {
    match check(text, true) {
        Ok(_) => json!({ "errors": [] }),
        Err((d, map)) => errors(&d, &map),
    }
}

pub fn run_json(text: &str, out: &mut impl Output) -> Value {
    let (program, map) = match check(text, false) {
        Ok(checked) => checked,
        Err((d, map)) => return errors(&d, &map),
    };
    let module = qore_ir::lower(&program, &map);
    outcome(Machine::new(&module, module.main, out).and_then(|mut m| m.run()))
}

fn outcome(state: Result<State, Panic>) -> Value {
    match state {
        Ok(State::Finished) => json!({ "errors": [] }),
        Ok(State::Waiting(port)) => json!({ "errors": [], "port": port }),
        Err(Panic(message)) => json!({ "errors": [], "panic": message }),
    }
}

/// Run a program that may be a server, and keep it for `visit_json`.
pub fn start_json<O: Output>(text: &str, out: O) -> (Value, Option<Machine<'static, O>>) {
    let (program, map) = match check(text, false) {
        Ok(checked) => checked,
        Err((d, map)) => return (errors(&d, &map), None),
    };
    // The page throws all of this away together with the instance.
    let module: &'static qore_ir::Module = Box::leak(Box::new(qore_ir::lower(&program, &map)));
    match Machine::new(module, module.main, out) {
        Ok(mut m) => {
            let state = m.run();
            let keep = matches!(state, Ok(State::Waiting(_)));
            (outcome(state), keep.then_some(m))
        }
        Err(panic) => (outcome(Err(panic)), None),
    }
}

/// Send a request, as `{"method", "url", "body"}`, to a running server.
pub fn visit_json<O: Output>(server: &mut Machine<'static, O>, request: &str) -> Value {
    let request: Value = serde_json::from_str(request).unwrap_or_default();
    let get = |name: &str| request[name].as_str().unwrap_or_default().to_string();
    match server.visit(Request { method: get("method"), url: get("url"), body: get("body") }) {
        Ok((state, answer)) => {
            let mut result = outcome(Ok(state));
            if let Some(a) = answer {
                result["answer"] = json!({ "status": a.status, "type": a.kind, "headers": a.headers, "body": a.body });
            }
            result
        }
        Err(panic) => outcome(Err(panic)),
    }
}

/// The clock and random numbers.
mod host {
    #[cfg(target_arch = "wasm32")]
    #[link(wasm_import_module = "page")]
    extern "C" {
        #[link_name = "now"]
        fn page_now() -> f64;
        #[link_name = "random"]
        fn page_random(at: *mut u8, len: usize);
    }

    #[cfg(target_arch = "wasm32")]
    pub fn now() -> i64 {
        // SAFETY: the page only returns a number.
        unsafe { page_now() as i64 }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn random(out: &mut [u8]) {
        // SAFETY: the page writes exactly these bytes.
        unsafe { page_random(out.as_mut_ptr(), out.len()) }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
    }

    /// Good enough for the tests, which are all that runs outside a page.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn random(out: &mut [u8]) {
        use std::hash::{BuildHasher, Hasher};
        for chunk in out.chunks_mut(8) {
            let n = std::collections::hash_map::RandomState::new().build_hasher().finish();
            chunk.copy_from_slice(&n.to_le_bytes()[..chunk.len()]);
        }
    }
}

pub fn test_json(text: &str) -> Value {
    let (program, map) = match check(text, true) {
        Ok(checked) => checked,
        Err((d, map)) => return errors(&d, &map),
    };
    let module = qore_ir::lower(&program, &map);
    let mut results = Vec::new();
    for (id, f) in program.functions.iter().enumerate() {
        let Some(name) = f.name.strip_prefix(TEST_PREFIX) else { continue };
        let mut log = Vec::new();
        let failure = Machine::new(&module, id, &mut log).and_then(|mut m| m.run()).err();
        let output = failure.as_ref().map(|Panic(why)| format!("{}{why}", String::from_utf8_lossy(&log)));
        results.push(json!({ "name": name, "passed": failure.is_none(), "output": output }));
    }
    json!({ "errors": [], "tests": results })
}

/// `qore fix` on text instead of a file; see `crates/qorec/src/fix.rs`.
pub fn fix_json(text: &str) -> Value {
    let mut text = text.to_string();
    let mut applied = Vec::new();
    let mut seen = HashSet::new();
    let mut left = json!({ "errors": [] });
    for _ in 0..100 {
        let Err((diagnostics, map)) = check(&text, true) else {
            left = json!({ "errors": [] });
            break;
        };
        left = errors(&diagnostics, &map);
        let mut edits: Vec<(Span, &str)> = Vec::new();
        for d in &diagnostics {
            let Some(fix) = d.fix.as_ref().filter(|f| f.certain) else { continue };
            let clash = |s: &Span| {
                edits.iter().any(|(t, _)| (s.start < t.end && t.start < s.end) || (s.start <= t.start && t.start <= s.end) || s == t)
            };
            if fix.edits.iter().any(|(span, _)| clash(span)) {
                continue;
            }
            edits.extend(fix.edits.iter().map(|(span, new)| (*span, new.as_str())));
            applied.push(json!({ "line": map.line_col(0, d.span.start).0, "message": fix.message }));
        }
        // A stable sort keeps insertions at the same place in order.
        edits.sort_by_key(|(span, _)| span.start);
        let mut next = String::with_capacity(text.len() + 16);
        let mut at = 0;
        for (span, new) in &edits {
            next.push_str(&text[at..span.start as usize]);
            next.push_str(new);
            at = span.end as usize;
        }
        next.push_str(&text[at..]);
        if edits.is_empty() || !seen.insert(next.clone()) {
            break;
        }
        text = next;
    }
    left["text"] = text.into();
    left["applied"] = applied.into();
    left
}

/// The interface to the page: plain memory and one imported function.
#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;

    #[link(wasm_import_module = "page")]
    extern "C" {
        /// Receives printed bytes while the program runs.
        fn output(at: *const u8, len: usize);
    }

    struct Page(Vec<u8>);

    impl Output for Page {
        fn out(&mut self, bytes: &[u8]) {
            self.0.extend_from_slice(bytes);
            if self.0.len() > 1024 {
                self.flush();
            }
        }
    }

    /// The server that the page can visit.
    static mut SERVER: Option<Machine<'static, Page>> = None;

    /// What is printed last must not get lost.
    impl Drop for Page {
        fn drop(&mut self) {
            self.flush();
        }
    }

    impl Page {
        fn flush(&mut self) {
            // SAFETY: the page only reads these bytes during the call.
            unsafe { output(self.0.as_ptr(), self.0.len()) };
            self.0.clear();
        }
    }

    /// Room for `len` bytes of source, which the next `call` takes over.
    #[no_mangle]
    pub extern "C" fn room(len: usize) -> *mut u8 {
        Box::into_raw(vec![0u8; len].into_boxed_slice()).cast()
    }

    /// Returns the address of a length and that many bytes of JSON.
    ///
    /// # Safety
    /// `at` must come from `room(len)` and not have been used before.
    #[no_mangle]
    pub unsafe extern "C" fn call(what: u32, at: *mut u8, len: usize) -> *const u8 {
        let bytes = Box::from_raw(std::ptr::slice_from_raw_parts_mut(at, len));
        let text = String::from_utf8_lossy(&bytes);
        let result = match what {
            0 => check_json(&text),
            1 => {
                let (result, server) = start_json(&text, Page(Vec::new()));
                let server = server.map(|mut s| {
                    s.out.flush();
                    s
                });
                // SAFETY: a page has one thread, and nothing else holds a reference.
                SERVER = server;
                result
            }
            4 => match &mut *std::ptr::addr_of_mut!(SERVER) {
                Some(server) => {
                    let result = visit_json(server, &text);
                    server.out.flush();
                    if result["port"].is_null() {
                        SERVER = None;
                    }
                    result
                }
                None => json!({ "errors": [] }),
            },
            2 => test_json(&text),
            _ => fix_json(&text),
        };
        let json = result.to_string();
        let mut reply = (json.len() as u32).to_le_bytes().to_vec();
        reply.extend_from_slice(json.as_bytes());
        // The page starts a new instance often enough that this never adds up.
        Vec::leak(reply).as_ptr()
    }
}
