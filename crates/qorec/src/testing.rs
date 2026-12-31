//! `qore test`: run the `test "..." { .. }` blocks of a program.
//!
//! All tests are compiled into one executable. Each runs in its own process,
//! so a panic or crash in one cannot affect another.

use crate::semantic::Graph;
use crate::{link, parse_program, Error, Sources, TempDir};
use qore_codegen::{Backend, CraneliftBackend};
use qore_ir::{BinaryOp, Block, Function, Inst, RegType, RuntimeFn, Terminator};
use qore_syntax::ast::{Function as AstFunction, Ident, Item, ItemKind, TEST_PREFIX};
use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Read by the test program to choose which test to run.
const SELECT: &str = "QORE_TEST";
/// A test that runs longer than this is stopped and fails.
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Options {
    /// Only tests whose name contains this text.
    pub filter: Option<String>,
    /// Only tests that reach this function or type.
    pub affected_by: Option<String>,
}

pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub seconds: f64,
    /// What a failed test printed, and why it failed.
    pub output: String,
}

pub struct Report {
    pub results: Vec<TestResult>,
    /// Tests left out by the options.
    pub skipped: usize,
}

/// `geometry::test adds` is shown as `geometry::adds`.
fn title(function: &str) -> Option<String> {
    let at = if function.starts_with(TEST_PREFIX) { 0 } else { function.find(&format!("::{TEST_PREFIX}"))? + 2 };
    Some(format!("{}{}", &function[..at], &function[at + TEST_PREFIX.len()..]))
}

pub(crate) fn any(items: &[Item]) -> bool {
    items.iter().any(|i| i.name.name.starts_with(TEST_PREFIX) || matches!(&i.kind, ItemKind::Module { items: Some(body) } if any(body)))
}

/// Tests work in files without a `main`.
pub(crate) fn add_main(items: &mut Vec<Item>) {
    if !items.iter().any(|i| i.name.name == "main") {
        let span = Default::default();
        let body = qore_syntax::ast::Block { stmts: Vec::new(), tail: None, span };
        let f = AstFunction { type_params: Vec::new(), params: Vec::new(), ret: None, body };
        items.push(Item { public: false, name: Ident { name: "main".into(), span }, kind: ItemKind::Function(f) });
    }
}

/// An entry point that calls the test chosen by the environment.
fn dispatcher(tests: &[usize]) -> Function {
    let mut f = Function {
        name: "run tests".into(),
        params: Vec::new(),
        ret: None,
        regs: vec![RegType::I64],
        slots: Vec::new(),
        blocks: Vec::new(),
    };
    let mut insts = vec![Inst::Runtime { dst: Some(0), function: RuntimeFn::TestIndex, args: Vec::new() }];
    for (n, &function) in tests.iter().enumerate() {
        let (expected, matched) = (f.regs.len() as u32, f.regs.len() as u32 + 1);
        f.regs.extend([RegType::I64; 2]);
        insts.push(Inst::ConstInt { dst: expected, value: n as i64 });
        insts.push(Inst::Binary { dst: matched, op: BinaryOp::EqI, lhs: 0, rhs: expected, site: 0 });
        let next = f.blocks.len() as u32 + 1;
        f.blocks.push(Block {
            insts: std::mem::take(&mut insts),
            terminator: Terminator::Branch { cond: matched, then: next, otherwise: next + 1 },
        });
        let call = Inst::Call { dst: None, function, args: Vec::new() };
        f.blocks.push(Block { insts: vec![call], terminator: Terminator::Return(None) });
    }
    f.blocks.push(Block { insts, terminator: Terminator::Return(None) });
    f
}

pub fn run(root: &Path, options: &Options) -> Result<Report, Error> {
    let Sources { map, mut items } = parse_program(root)?;
    add_main(&mut items);
    let program = match qore_sema::analyze(&items) {
        Ok(program) => program,
        Err(d) => return Err(Error::Source(d, map)),
    };
    let affected: Option<HashSet<String>> = match &options.affected_by {
        Some(symbol) => {
            let impact = Graph::from_program(&program, &map).impact(symbol);
            let impact = impact.ok_or_else(|| Error::Other(format!("unknown function or type `{symbol}`")))?;
            Some(impact.affected.into_iter().collect())
        }
        None => None,
    };
    let mut names = Vec::new();
    let mut functions = Vec::new();
    let mut skipped = 0;
    for (id, f) in program.functions.iter().enumerate() {
        let Some(name) = title(&f.name) else { continue };
        let wanted = options.filter.as_ref().is_none_or(|text| name.contains(text.as_str()))
            && affected.as_ref().is_none_or(|set| set.contains(&f.name));
        if wanted {
            names.push(name);
            functions.push(id);
        } else {
            skipped += 1;
        }
    }
    if names.is_empty() {
        return Ok(Report { results: Vec::new(), skipped });
    }
    let mut module = qore_ir::lower(&program, &map);
    module.main = module.functions.len();
    module.functions.push(dispatcher(&functions));
    if module.strings.is_empty() {
        // The dispatcher's comparisons name a source location.
        module.strings.push(String::new());
    }
    let object = CraneliftBackend.emit_object(&module).map_err(Error::Other)?;
    let temp = TempDir::new()?;
    let executable = link(&object, &module, &temp, &crate::Look::default())?;

    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(1, usize::from).min(names.len());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let n = next.fetch_add(1, Ordering::Relaxed);
                let Some(name) = names.get(n) else { break };
                let result = run_one(&executable, n, name, temp.path());
                results.lock().expect("no worker panics").push((n, result));
            });
        }
    });
    let mut results = results.into_inner().expect("no worker panics");
    results.sort_by_key(|(n, _)| *n);
    Ok(Report { results: results.into_iter().map(|(_, r)| r).collect(), skipped })
}

fn run_one(executable: &Path, index: usize, name: &str, dir: &Path) -> TestResult {
    let start = Instant::now();
    // Files, unlike pipes, cannot fill up and stop the test.
    let log = dir.join(format!("{index}.log"));
    let outcome = (|| -> std::io::Result<Result<(), String>> {
        let out = std::fs::File::create(&log)?;
        let mut child =
            Command::new(executable).env(SELECT, index.to_string()).stdin(Stdio::null()).stderr(out.try_clone()?).stdout(out).spawn()?;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(match status.code() {
                    Some(0) => Ok(()),
                    // The panic message is already in the output.
                    Some(101) => Err(String::new()),
                    _ => Err(format!("the test crashed ({status})\n")),
                });
            }
            if start.elapsed() > TIMEOUT {
                child.kill()?;
                child.wait()?;
                return Ok(Err(format!("stopped after {} seconds\n", TIMEOUT.as_secs())));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    })();
    let failure = match outcome {
        Ok(result) => result.err(),
        Err(e) => Some(format!("cannot run the test: {e}\n")),
    };
    let output = match &failure {
        Some(reason) => format!("{}{reason}", String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default())),
        None => String::new(),
    };
    TestResult { name: name.to_string(), passed: failure.is_none(), seconds: start.elapsed().as_secs_f64(), output }
}
