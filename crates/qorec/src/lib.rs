//! The compiler driver: load modules, check, lower, generate and link.

use qore_codegen::{Backend, CraneliftBackend};
use qore_diag::{Diagnostic, SourceMap};
use qore_syntax::ast::{Item, ItemKind};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

pub mod context;
pub mod fix;
pub mod lsp;
pub mod omega;
pub mod package;
pub mod profile;
pub mod proof;
pub mod semantic;
pub mod testing;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// Empty on unsupported targets or if a host C compiler was unavailable.
const RUNTIME_OBJECT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/qore-runtime.o"));
/// The same with the library.
const TASKS_OBJECT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/qore-tasks.o"));
const LIBRARY_OBJECT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/qore-library.o"));

/// Stack needed to compile the most deeply nested program the parser accepts.
pub const STACK_BYTES: usize = 32 << 20;

/// Run `f` on a thread with `STACK_BYTES` of stack. The command line tools use
/// this because default stacks differ widely (1 MiB on Windows).
pub fn with_compiler_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Error> {
    std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(f)
        .map_err(|e| Error::Other(format!("cannot start compiler thread: {e}")))?
        .join()
        .map_err(|_| Error::Other("internal compiler error".into()))
}

#[derive(Debug)]
pub enum Error {
    /// Errors in the Qore program.
    Source(Vec<Diagnostic>, SourceMap),
    /// Failures of the environment: files, linker, code generator.
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum MessageFormat {
    #[default]
    Human,
    Json,
}

impl Error {
    pub fn report(&self, format: MessageFormat) {
        match (self, format) {
            (Error::Source(diagnostics, map), MessageFormat::Human) => {
                for d in diagnostics {
                    eprintln!("{}", d.render(map));
                }
                eprintln!("error: {} error(s)", diagnostics.len());
            }
            (Error::Source(diagnostics, map), MessageFormat::Json) => {
                for d in diagnostics {
                    println!("{}", d.to_json(map));
                }
            }
            (Error::Other(m), MessageFormat::Human) => eprintln!("error: {m}"),
            (Error::Other(m), MessageFormat::Json) => {
                println!("{}", serde_json::json!({"schema": 1, "severity": "error", "code": "E0000", "message": m}))
            }
        }
    }
}

/// A parsed program with every module loaded.
pub struct Sources {
    pub map: SourceMap,
    pub items: Vec<Item>,
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))
}

// Raw per-file ASTs (before module expansion). IDs are included in the key
// because spans refer to the current SourceMap's file order.
const PARSE_CACHE_BYTES: usize = 16 * 1024 * 1024;

struct ParsedFile {
    id: u32,
    text: String,
    items: Vec<Item>,
}

#[derive(Default)]
pub(crate) struct ParseCache {
    entries: HashMap<PathBuf, ParsedFile>,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct ParseStats {
    pub parsed: usize,
    pub reused: usize,
}

#[derive(Default)]
struct ParsePass {
    previous: ParseCache,
    next: ParseCache,
    bytes: usize,
    stats: ParseStats,
    enabled: bool,
}

impl ParsePass {
    fn parse(&mut self, path: &Path, id: u32, text: &str) -> Result<Vec<Item>, Vec<Diagnostic>> {
        let items = if let Some(entry) = self.previous.entries.remove(path).filter(|e| e.id == id && e.text == text) {
            self.stats.reused += 1;
            entry.items
        } else {
            self.stats.parsed += 1;
            qore_syntax::parse(id, text)?
        };
        if self.enabled && self.bytes.saturating_add(text.len()) <= PARSE_CACHE_BYTES {
            self.bytes += text.len();
            self.next.entries.insert(path.to_path_buf(), ParsedFile { id, text: text.to_string(), items: items.clone() });
        }
        Ok(items)
    }
}

/// Replace each `mod name;` with the contents of `name.qore` next to the file
/// that declares it. Nested modules of `a.qore` live in the directory `a/`.
fn load(
    map: &mut SourceMap,
    path: &Path,
    dir: PathBuf,
    text: String,
    seen: &mut HashSet<PathBuf>,
    pass: &mut ParsePass,
) -> Result<Vec<Item>, Vec<Diagnostic>> {
    let id = map.add(path.display().to_string(), text.clone());
    let mut items = pass.parse(path, id, &text)?;
    resolve(map, &mut items, &dir, seen, pass)?;
    Ok(items)
}

fn resolve(
    map: &mut SourceMap,
    items: &mut [Item],
    dir: &Path,
    seen: &mut HashSet<PathBuf>,
    pass: &mut ParsePass,
) -> Result<(), Vec<Diagnostic>> {
    for item in items {
        let name = item.name.name.clone();
        let span = item.name.span;
        let ItemKind::Module { items: body } = &mut item.kind else { continue };
        match body {
            Some(body) => resolve(map, body, &dir.join(&name), seen, pass)?,
            None => {
                let path = dir.join(format!("{name}.qore"));
                let fail = |m: String| vec![Diagnostic::new("E0203", span, m)];
                let text = read(&path).map_err(fail)?;
                let identity = path.canonicalize().map_err(|e| fail(e.to_string()))?;
                if !seen.insert(identity) || seen.len() > 1000 {
                    return Err(fail(format!("`{}` is included more than once", path.display())));
                }
                *body = Some(load(map, &path, dir.join(&name), text, seen, pass)?);
            }
        }
    }
    Ok(())
}

pub fn parse_program(root: &Path) -> Result<Sources, Error> {
    parse_with(root, &mut ParsePass::default())
}

pub(crate) fn parse_program_cached(root: &Path, cache: &mut ParseCache) -> Result<(Sources, ParseStats), Error> {
    let mut pass = ParsePass { previous: std::mem::take(cache), enabled: true, ..ParsePass::default() };
    let result = parse_with(root, &mut pass);
    // Store only raw ASTs visited in this refresh, even when an edit fails.
    *cache = pass.next;
    result.map(|sources| (sources, pass.stats))
}

fn parse_with(root: &Path, pass: &mut ParsePass) -> Result<Sources, Error> {
    let text = read(root).map_err(Error::Other)?;
    let mut map = SourceMap::default();
    let dir = root.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut seen = HashSet::new();
    seen.extend(root.canonicalize());
    match load(&mut map, root, dir, text, &mut seen, pass) {
        Ok(items) => Ok(Sources { map, items }),
        Err(d) => Err(Error::Source(d, map)),
    }
}

/// Check a program together with its tests.
pub fn check(root: &Path) -> Result<(qore_sema::hir::Program, SourceMap), Error> {
    let mut sources = parse_program(root)?;
    let main = |item: &qore_syntax::ast::Item| item.name.name == "main" && matches!(item.kind, qore_syntax::ast::ItemKind::Function(_));
    if root.file_name().is_some_and(|name| name == "main.qore") && !sources.items.iter().any(main) {
        // Tests alone do not make a program out of it. This says what is missing.
        return check_without_tests(root);
    }
    if testing::any(&sources.items) {
        testing::add_main(&mut sources.items);
    }
    analyze(sources)
}

/// Check only what goes into the finished program.
fn check_without_tests(root: &Path) -> Result<(qore_sema::hir::Program, SourceMap), Error> {
    let mut sources = parse_program(root)?;
    qore_syntax::ast::strip_tests(&mut sources.items);
    analyze(sources)
}

fn analyze(Sources { map, items }: Sources) -> Result<(qore_sema::hir::Program, SourceMap), Error> {
    match qore_sema::analyze(&items) {
        Ok(program) => Ok((program, map)),
        Err(d) => Err(Error::Source(d, map)),
    }
}

/// Check a program held in memory, with no file modules. For tools and tests.
pub fn check_source(name: &str, text: &str) -> Result<(qore_sema::hir::Program, SourceMap), Error> {
    let mut map = SourceMap::default();
    let id = map.add(name, text);
    let program = qore_syntax::parse(id, text).and_then(|items| qore_sema::analyze(&items));
    match program {
        Ok(p) => Ok((p, map)),
        Err(d) => Err(Error::Source(d, map)),
    }
}

pub fn lower(root: &Path) -> Result<qore_ir::Module, Error> {
    let (program, map) = check_without_tests(root)?;
    Ok(qore_ir::lower(&program, &map))
}

/// Deterministic report from the actual backend's scalar slot proof pass.
pub fn optimization_report(root: &Path) -> Result<String, Error> {
    let module = lower(root)?;
    let mut total = 0;
    let mut promoted = 0;
    let functions: Vec<_> = module
        .functions
        .iter()
        .map(|f| {
            let stats = qore_codegen::slot_promotion_stats(f);
            total += stats.slots;
            promoted += stats.promoted;
            serde_json::json!({"name":f.name,"slots":stats.slots,"promoted":stats.promoted,"stack":stats.stack})
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({
        "schema":1,"pass":"scalar_ssa_promotion","total_slots":total,"promoted_slots":promoted,
        "stack_slots":total-promoted,"functions":functions,"checked_arithmetic":"preserved",
    }))
    .map_err(|e| Error::Other(e.to_string()))
}

pub fn object(root: &Path) -> Result<Vec<u8>, Error> {
    CraneliftBackend.emit_object(&lower(root)?).map_err(Error::Other)
}

/// A private directory removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Result<TempDir, Error> {
        Self::new_in(&std::env::temp_dir())
    }

    fn new_in(dir: &Path) -> Result<TempDir, Error> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let path = dir.join(format!("qore-{}-{}-{time}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // Fails if the path already exists, so nobody else can have planted it.
        builder.create(&path).map_err(|e| Error::Other(format!("cannot create temporary directory: {e}")))?;
        Ok(TempDir(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The C compiler used to build the runtime and link. `QORE_CC` overrides.
fn linker() -> Result<std::ffi::OsString, Error> {
    find_cc(if cfg!(windows) { &["clang", "gcc"] } else { &["cc", "clang", "gcc"] })
}

/// The C compiler for release builds. Clang makes faster programs of Qore's
/// output than GCC in most benchmarks, so it comes first.
fn optimizer() -> Result<std::ffi::OsString, Error> {
    find_cc(if cfg!(windows) { &["clang", "gcc"] } else { &["clang", "cc", "gcc"] })
}

fn find_cc(candidates: &[&str]) -> Result<std::ffi::OsString, Error> {
    if let Some(cc) = std::env::var_os("QORE_CC") {
        return Ok(cc);
    }
    // The Windows setup puts a compiler next to `qore`.
    let bundled = std::env::current_exe().ok().and_then(|exe| {
        let clang = exe.parent()?.join("cc").join("bin").join(if cfg!(windows) { "clang.exe" } else { "clang" });
        clang.is_file().then(|| clang.into_os_string())
    });
    if let Some(cc) = bundled {
        return Ok(cc);
    }
    candidates
        .iter()
        .find(|c| Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success()))
        .map(std::ffi::OsString::from)
        .ok_or_else(|| Error::Other(format!("no C toolchain found (tried {}); set QORE_CC", candidates.join(", "))))
}

/// How much work goes into making the program fast.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Mode {
    /// Built-in code generator: ready in a fraction of a second.
    #[default]
    Quick,
    /// Translated to C and optimized as a whole by the C compiler.
    Release,
    /// A release build that may use every feature of this machine's processor,
    /// and so may not start on an older one.
    Native,
}

/// Check an output path against every loaded source, including file modules.
fn module_for_output(root: &Path, output: &Path) -> Result<qore_ir::Module, Error> {
    let (program, map) = check_without_tests(root)?;
    let destination = match output.canonicalize() {
        Ok(path) => Some(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(Error::Other(format!("cannot resolve output: {e}"))),
    };
    if let Some(destination) = destination {
        for file in (0..).map_while(|id| map.file(id)) {
            let source = Path::new(&file.name).canonicalize().map_err(|e| Error::Other(format!("cannot resolve source: {e}")))?;
            if source == destination {
                return Err(Error::Other(format!("refusing to overwrite source file `{}`", output.display())));
            }
        }
    }
    Ok(qore_ir::lower(&program, &map))
}

/// Stage artifacts in the destination directory, so publishing is a single
/// rename on the same filesystem. A failed compilation/link leaves existing
/// output files intact; replacing a symlink does not truncate its target.
fn output_temp(output: &Path) -> Result<TempDir, Error> {
    let parent = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    TempDir::new_in(parent)
}

fn publish(staged: &Path, output: &Path) -> Result<(), Error> {
    std::fs::rename(staged, output).map_err(|e| Error::Other(format!("cannot publish `{}`: {e}", output.display())))
}

/// Compile a Qore program to an object file without clobbering source files.
pub fn write_object(root: &Path, output: &Path) -> Result<(), Error> {
    let object = CraneliftBackend.emit_object(&module_for_output(root, output)?).map_err(Error::Other)?;
    let temp = output_temp(output)?;
    let staged = temp.path().join("program.o");
    std::fs::write(&staged, object).map_err(|e| Error::Other(e.to_string()))?;
    publish(&staged, output)
}

/// How a program for Windows looks to the person who starts it. Other systems
/// have nothing like it, and ignore it.
#[derive(Debug, Clone, Default)]
pub struct Look {
    /// No console window. The program makes its own, or shows a web page.
    pub window: bool,
    /// An `.ico` file.
    pub icon: Option<PathBuf>,
}

impl Look {
    /// What to add to the command that links.
    fn arguments(&self, cc: &std::ffi::OsStr, temp: &TempDir) -> Result<Vec<std::ffi::OsString>, Error> {
        let mut out = Vec::new();
        if !cfg!(windows) {
            return Ok(out);
        }
        let ask = |argument: &str| Command::new(cc).arg(argument).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        let microsoft = ask("-dumpmachine").is_ok_and(|target| target.contains("msvc"));
        if self.window {
            out.extend(if microsoft { vec!["-Wl,/SUBSYSTEM:WINDOWS,/ENTRY:mainCRTStartup".into()] } else { vec!["-mwindows".into()] });
        }
        if let Some(icon) = &self.icon {
            let icon = icon.canonicalize().map_err(|e| Error::Other(format!("cannot open icon `{}`: {e}", icon.display())))?;
            std::fs::copy(&icon, temp.path().join("icon.ico")).map_err(|e| Error::Other(e.to_string()))?;
            std::fs::write(temp.path().join("icon.rc"), "1 ICON \"icon.ico\"\n").map_err(|e| Error::Other(e.to_string()))?;
            // `windres` comes with GCC and with the Clang that the setup installs.
            let beside = Path::new(cc).with_file_name("windres.exe");
            let windres = if beside.is_file() { beside.into_os_string() } else { "windres".into() };
            let made = Command::new(windres).current_dir(temp.path()).args(["icon.rc", "-O", "coff", "-o", "icon.o"]).output();
            match made {
                Ok(o) if o.status.success() => out.push(temp.path().join("icon.o").into_os_string()),
                Ok(o) => return Err(Error::Other(format!("cannot add the icon:\n{}", String::from_utf8_lossy(&o.stderr)))),
                Err(e) => return Err(Error::Other(format!("cannot run `windres` to add the icon: {e}"))),
            }
        }
        Ok(out)
    }
}

/// Compile `root` to a native executable at `output`.
pub fn build(root: &Path, output: &Path) -> Result<(), Error> {
    build_with(root, output, Mode::Quick)
}

pub fn build_with(root: &Path, output: &Path, mode: Mode) -> Result<(), Error> {
    build_as(root, output, mode, &Look::default())
}

pub fn build_as(root: &Path, output: &Path, mode: Mode, look: &Look) -> Result<(), Error> {
    let module = module_for_output(root, output)?;
    match mode {
        Mode::Quick => {
            let object = CraneliftBackend.emit_object(&module).map_err(Error::Other)?;
            let temp = output_temp(output)?;
            publish(&link(&object, &module, &temp, look)?, output)
        }
        Mode::Release | Mode::Native => {
            let source = qore_codegen::c::emit(&module).map_err(Error::Other)?;
            let temp = output_temp(output)?;
            publish(&compile_c(&source, &temp, mode, look, libraries(&module))?, output)
        }
    }
}

/// Names that the C runtime includes. In WebAssembly they are empty files:
/// `WASM_C` comes before them and has what they would declare.
const WASM_HEADERS: [&str; 12] = [
    "errno.h",
    "fcntl.h",
    "math.h",
    "stdio.h",
    "stdlib.h",
    "string.h",
    "sys/mman.h",
    "sys/random.h",
    "sys/stat.h",
    "time.h",
    "unistd.h",
    "limits.h",
];

/// Compile `root` to a WebAssembly module. `qore_codegen::WASM_JS` runs it.
pub fn wasm(root: &Path) -> Result<Vec<u8>, Error> {
    compile_wasm(&lower(root)?)
}

fn compile_wasm(module: &qore_ir::Module) -> Result<Vec<u8>, Error> {
    let source = qore_codegen::c::emit_wasm(module).map_err(Error::Other)?;
    let temp = TempDir::new()?;
    let io = |e: std::io::Error| Error::Other(e.to_string());
    let (include, path, output) = (temp.path().join("include"), temp.path().join("program.c"), temp.path().join("program.wasm"));
    std::fs::create_dir_all(include.join("sys")).map_err(io)?;
    for name in WASM_HEADERS {
        std::fs::write(include.join(name), "").map_err(io)?;
    }
    std::fs::write(&path, source).map_err(io)?;
    let cc = find_wasm_cc()?;
    let result = Command::new(&cc)
        .args(["--target=wasm32-unknown-unknown", "-nostdlib", "-nostdlibinc", "-mbulk-memory", "-isystem"])
        .arg(&include)
        .args(qore_codegen::c::C_FLAGS)
        // The stack lies first, so that overflow stops the program.
        .args(["-Wl,--no-entry,--stack-first,-z,stack-size=8388608,--strip-all,--max-memory=2147483648"])
        .arg(&path)
        .arg("-o")
        .arg(&output)
        .output()
        .map_err(|e| Error::Other(format!("cannot run `{}`: {e}", cc.to_string_lossy())))?;
    if !result.status.success() {
        return Err(Error::Other(format!("the C compiler failed:\n{}", String::from_utf8_lossy(&result.stderr))));
    }
    std::fs::read(&output).map_err(io)
}

/// A clang that can make WebAssembly, which not every one can.
fn find_wasm_cc() -> Result<std::ffi::OsString, Error> {
    let mut candidates: Vec<std::ffi::OsString> = vec!["clang".into()];
    if cfg!(windows) {
        candidates.push("C:\\Program Files\\LLVM\\bin\\clang.exe".into());
    } else {
        candidates.extend(["/opt/homebrew/opt/llvm/bin/clang".into(), "/usr/local/opt/llvm/bin/clang".into()]);
    }
    if let Some(cc) = std::env::var_os("QORE_WASM_CC") {
        candidates = vec![cc];
    }
    let able = |cc: &std::ffi::OsString| {
        let targets = Command::new(cc).arg("--print-targets").output();
        targets.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("wasm32"))
    };
    candidates.into_iter().find(able).ok_or_else(|| {
        let help =
            "WebAssembly needs Clang from https://llvm.org with its linker `wasm-ld`; the C compiler of the Qore setup cannot make it. \
                    Install it, or set QORE_WASM_CC to its path";
        Error::Other(help.into())
    })
}

/// Compile `root` to one page that runs the program in a browser.
pub fn build_page(root: &Path, output: &Path, title: &str) -> Result<(), Error> {
    let module = module_for_output(root, output)?;
    let program = base64(&compile_wasm(&module)?);
    let title = title.replace('&', "&amp;").replace('<', "&lt;");
    let page = qore_codegen::WASM_HTML.replacen("{{loader}}", qore_codegen::WASM_JS, 1);
    let page = page.replacen("{{program}}", &program, 1).replacen("{{title}}", &title, 1);
    let temp = output_temp(output)?;
    let staged = temp.path().join("page.html");
    std::fs::write(&staged, page).map_err(|e| Error::Other(e.to_string()))?;
    publish(&staged, output)
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let n = three.iter().fold(0, |n, &b| n << 8 | u32::from(b)) << (8 * (3 - three.len()));
        for i in 0..4 {
            out.push(if i <= three.len() { char::from(LETTERS[(n >> (18 - 6 * i) & 63) as usize]) } else { '=' });
        }
    }
    out
}

/// C source equivalent to the program, as release builds compile it.
pub fn c_source(root: &Path) -> Result<String, Error> {
    qore_codegen::c::emit(&lower(root)?).map_err(Error::Other)
}

/// Declarations of the library, as Markdown, or only the lines with `wanted`.
pub fn library(wanted: Option<&str>) -> String {
    let all = qore_sema::library::markdown();
    match wanted {
        Some(text) => all.lines().filter(|l| l.starts_with("- ") && l.contains(text)).fold(String::new(), |out, l| out + l + "\n"),
        None => all,
    }
}

/// System libraries that the program needs besides the C library.
fn libraries(module: &qore_ir::Module) -> &'static [&'static str] {
    if cfg!(windows) && qore_codegen::uses_library(module) {
        &["-lkernel32", "-lws2_32", "-lshell32", "-luser32", "-lgdi32", "-lole32", "-ladvapi32"]
    } else if cfg!(windows) {
        &["-lkernel32"]
    } else if !cfg!(windows) && qore_codegen::uses_library(module) {
        &["-pthread", "-lm"]
    } else if !cfg!(windows) && qore_codegen::uses_tasks(module) {
        &["-pthread"]
    } else {
        &[]
    }
}

/// The main version, if this is clang.
fn clang_version(cc: &std::ffi::OsStr) -> Option<u32> {
    let out = Command::new(cc).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let version = text.split("clang version ").nth(1)?;
    version.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// Compile generated C. The executable is inside `temp`.
fn compile_c(source: &str, temp: &TempDir, mode: Mode, look: &Look, libraries: &[&str]) -> Result<PathBuf, Error> {
    let path = temp.path().join("program.c");
    let executable = temp.path().join(if cfg!(windows) { "program.exe" } else { "program" });
    std::fs::write(&path, source).map_err(|e| Error::Other(e.to_string()))?;
    let cc = optimizer()?;
    let mut command = Command::new(&cc);
    command.args(qore_codegen::c::C_FLAGS);
    if cfg!(target_os = "linux") {
        // Large frames must touch every page so overflow hits the guard page.
        command.arg("-fstack-clash-protection");
    }
    if cfg!(target_arch = "x86_64") && cc.to_string_lossy().contains("clang") {
        // Many Intel processors run loops much slower when a branch crosses a
        // 32-byte boundary.
        command.arg("-mbranches-within-32B-boundaries");
    }
    if mode == Mode::Native {
        command.arg(if cfg!(target_arch = "x86_64") { "-march=native" } else { "-mcpu=native" });
        if clang_version(&cc).is_some_and(|version| version < 20) {
            // Clang 18 reads the wrong elements in loops like `if i & 1 == 1
            // { v[i] = 5 } else { v[i] = v[i + 1] }` when it may use masked loads.
            command.args(["-mllvm", "-enable-if-conversion=0"]);
        }
    }
    let result = command
        .arg(&path)
        .arg("-o")
        .arg(&executable)
        .args(look.arguments(&cc, temp)?)
        .args(libraries)
        .output()
        .map_err(|e| Error::Other(format!("cannot run `{}`: {e}", cc.to_string_lossy())))?;
    if !result.status.success() {
        return Err(Error::Other(format!(
            "the C compiler failed:\n{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        )));
    }
    Ok(executable)
}

/// Link an object file with the runtime. The executable is inside `temp`.
fn link(object: &[u8], module: &qore_ir::Module, temp: &TempDir, look: &Look) -> Result<PathBuf, Error> {
    let object_path = temp.path().join(if cfg!(windows) { "program.obj" } else { "program.o" });
    let executable = temp.path().join(if cfg!(windows) { "program.exe" } else { "program" });
    let io = |e: std::io::Error| Error::Other(e.to_string());
    std::fs::write(&object_path, object).map_err(io)?;
    let cc = linker()?;
    let look = look.arguments(&cc, temp)?;
    let link = |runtime_path: &Path| {
        Command::new(&cc)
            .arg("-O2")
            .arg(&object_path)
            .arg(runtime_path)
            .arg("-o")
            .arg(&executable)
            .args(&look)
            .args(libraries(module))
            .output()
            .map_err(|e| Error::Other(format!("cannot run `{}`: {e}", cc.to_string_lossy())))
    };
    let embedded = match (qore_codegen::uses_tasks(module), qore_codegen::uses_library(module)) {
        (true, _) => TASKS_OBJECT,
        (false, true) => LIBRARY_OBJECT,
        (false, false) => RUNTIME_OBJECT,
    };
    // Custom wrappers (for example sanitizers), cross targets and explicit
    // source mode must compile the C runtime with the requested toolchain.
    if !embedded.is_empty() && std::env::var_os("QORE_CC").is_none() && std::env::var_os("QORE_RUNTIME_SOURCE").is_none() {
        let runtime_path = temp.path().join("qore-runtime.o");
        std::fs::write(&runtime_path, embedded).map_err(io)?;
        if link(&runtime_path).is_ok_and(|result| result.status.success()) {
            return Ok(executable);
        }
        // A different host distribution/linker may not accept the embedded
        // object. Retry from C source instead of requiring a cached ABI.
    }
    let runtime_path = temp.path().join("qore_rt.c");
    std::fs::write(&runtime_path, qore_codegen::runtime_c(module)).map_err(io)?;
    let result = link(&runtime_path)?;
    if !result.status.success() {
        return Err(Error::Other(format!(
            "linking failed:\n{}{}",
            // Microsoft's linker explains itself here.
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        )));
    }
    Ok(executable)
}

/// `foo.qore` -> `foo` (`foo.exe` on Windows), in the current directory.
pub fn default_output(root: &Path) -> PathBuf {
    let stem = root.file_stem().map_or_else(|| "a.out".into(), |s| s.to_os_string());
    let mut out = PathBuf::from(stem);
    if cfg!(windows) {
        out.set_extension("exe");
    } else if out == root {
        out.set_extension("out");
    }
    out
}
