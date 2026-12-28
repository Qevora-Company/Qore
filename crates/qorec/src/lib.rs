//! The compiler driver: load modules, check, lower, generate and link.

use qore_codegen::{Backend, CraneliftBackend, RUNTIME_C};
use qore_diag::{Diagnostic, SourceMap};
use qore_syntax::ast::{Item, ItemKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

pub mod context;
pub mod omega;
pub mod profile;
pub mod proof;
pub mod semantic;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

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

/// Replace each `mod name;` with the contents of `name.qore` next to the file
/// that declares it. Nested modules of `a.qore` live in the directory `a/`.
fn load(map: &mut SourceMap, path: &Path, dir: PathBuf, text: String, seen: &mut HashSet<PathBuf>) -> Result<Vec<Item>, Vec<Diagnostic>> {
    let id = map.add(path.display().to_string(), text.clone());
    let mut items = qore_syntax::parse(id, &text)?;
    resolve(map, &mut items, &dir, seen)?;
    Ok(items)
}

fn resolve(map: &mut SourceMap, items: &mut [Item], dir: &Path, seen: &mut HashSet<PathBuf>) -> Result<(), Vec<Diagnostic>> {
    for item in items {
        let name = item.name.name.clone();
        let span = item.name.span;
        let ItemKind::Module { items: body } = &mut item.kind else { continue };
        match body {
            Some(body) => resolve(map, body, &dir.join(&name), seen)?,
            None => {
                let path = dir.join(format!("{name}.qore"));
                let fail = |m: String| vec![Diagnostic::new("E0203", span, m)];
                let text = read(&path).map_err(fail)?;
                let identity = path.canonicalize().map_err(|e| fail(e.to_string()))?;
                if !seen.insert(identity) || seen.len() > 1000 {
                    return Err(fail(format!("`{}` is included more than once", path.display())));
                }
                *body = Some(load(map, &path, dir.join(&name), text, seen)?);
            }
        }
    }
    Ok(())
}

pub fn parse_program(root: &Path) -> Result<Sources, Error> {
    let text = read(root).map_err(Error::Other)?;
    let mut map = SourceMap::default();
    let dir = root.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut seen = HashSet::new();
    seen.extend(root.canonicalize());
    match load(&mut map, root, dir, text, &mut seen) {
        Ok(items) => Ok(Sources { map, items }),
        Err(d) => Err(Error::Source(d, map)),
    }
}

pub fn check(root: &Path) -> Result<(qore_sema::hir::Program, SourceMap), Error> {
    let Sources { map, items } = parse_program(root)?;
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
    let (program, map) = check(root)?;
    Ok(qore_ir::lower(&program, &map))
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
    if let Some(cc) = std::env::var_os("QORE_CC") {
        return Ok(cc);
    }
    let candidates: &[&str] = if cfg!(windows) { &["clang", "gcc"] } else { &["cc", "clang", "gcc"] };
    candidates
        .iter()
        .find(|c| Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success()))
        .map(std::ffi::OsString::from)
        .ok_or_else(|| Error::Other(format!("no C toolchain found (tried {}); set QORE_CC", candidates.join(", "))))
}

/// Check an output path against every loaded source, including file modules.
fn object_for_output(root: &Path, output: &Path) -> Result<Vec<u8>, Error> {
    let (program, map) = check(root)?;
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
    CraneliftBackend.emit_object(&qore_ir::lower(&program, &map)).map_err(Error::Other)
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
    let object = object_for_output(root, output)?;
    let temp = output_temp(output)?;
    let staged = temp.path().join("program.o");
    std::fs::write(&staged, object).map_err(|e| Error::Other(e.to_string()))?;
    publish(&staged, output)
}

/// Compile `root` to a native executable at `output`.
pub fn build(root: &Path, output: &Path) -> Result<(), Error> {
    let object = object_for_output(root, output)?;
    let temp = output_temp(output)?;
    let object_path = temp.path().join(if cfg!(windows) { "program.obj" } else { "program.o" });
    let runtime_path = temp.path().join("qore_rt.c");
    let executable = temp.path().join(if cfg!(windows) { "program.exe" } else { "program" });
    let io = |e: std::io::Error| Error::Other(e.to_string());
    std::fs::write(&object_path, object).map_err(io)?;
    std::fs::write(&runtime_path, RUNTIME_C).map_err(io)?;
    let cc = linker()?;
    let result = Command::new(&cc)
        .arg("-O2")
        .arg(&object_path)
        .arg(&runtime_path)
        .arg("-o")
        .arg(&executable)
        .output()
        .map_err(|e| Error::Other(format!("cannot run `{}`: {e}", cc.to_string_lossy())))?;
    if !result.status.success() {
        return Err(Error::Other(format!("linking failed:\n{}", String::from_utf8_lossy(&result.stderr))));
    }
    publish(&executable, output)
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
