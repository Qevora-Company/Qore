//! Offline version-pinned vendored packages. A locked snapshot is copied
//! into a private temporary tree before compilation. No package scripts/network.
mod sha256;
use crate::{Error, TempDir};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const MANIFEST: &str = "qore.json";
const LOCK: &str = "qore.lock";
const STD: &str = include_str!("../stdlib/std.qore");
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILE: usize = 512 * 1024;
const MAX_FILES: usize = 1000;

fn err(message: impl Into<String>) -> Error {
    Error::Other(message.into())
}
fn io(e: std::io::Error) -> Error {
    err(e.to_string())
}
fn identifier(s: &str) -> bool {
    let mut chars = s.bytes();
    s.len() <= 64
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
fn version(s: &str) -> bool {
    let parts: Vec<_> = s.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()) && p.parse::<u32>().is_ok())
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    name: String,
    version: String,
    entry: String,
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct LockedPackage {
    manifest: Manifest,
    sha256: BTreeMap<String, String>,
    dependencies: BTreeMap<String, LockedPackage>,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Lock {
    schema: u32,
    project: Manifest,
    std_sha256: String,
    dependencies: BTreeMap<String, LockedPackage>,
}
struct Snapshot {
    manifest: Manifest,
    files: BTreeMap<String, Vec<u8>>,
    dependencies: BTreeMap<String, Snapshot>,
}
#[derive(Default)]
struct Budget {
    bytes: usize,
    files: usize,
    packages: usize,
    directories: usize,
}
fn plain_dir(path: &Path) -> Result<(), Error> {
    let m = fs::symlink_metadata(path).map_err(io)?;
    if !m.is_dir() || m.file_type().is_symlink() {
        return Err(err(format!("not a plain directory: {}", path.display())));
    }
    Ok(())
}
fn bounded_read(path: &Path, limit: usize) -> Result<Vec<u8>, Error> {
    let m = fs::symlink_metadata(path).map_err(io)?;
    if !m.is_file() || m.file_type().is_symlink() || m.len() > limit as u64 {
        return Err(err(format!("invalid or oversized package file: {}", path.display())));
    }
    let mut bytes = Vec::new();
    fs::File::open(path).map_err(io)?.take(limit as u64 + 1).read_to_end(&mut bytes).map_err(io)?;
    if bytes.len() > limit {
        return Err(err("package file exceeds byte limit"));
    }
    Ok(bytes)
}
fn manifest(dir: &Path) -> Result<Manifest, Error> {
    let manifest: Manifest =
        serde_json::from_slice(&bounded_read(&dir.join(MANIFEST), 65536)?).map_err(|e| err(format!("invalid package manifest: {e}")))?;
    if manifest.schema != 1
        || !identifier(&manifest.name)
        || manifest.name == "std"
        || !version(&manifest.version)
        || !manifest.entry.strip_suffix(".qore").is_some_and(identifier)
        || manifest.dependencies.iter().any(|(name, ver)| !identifier(name) || name == "std" || !version(ver))
    {
        return Err(err("manifest requires schema 1, identifier names, exact major.minor.patch versions and a root .qore entry"));
    }
    Ok(manifest)
}
fn collect(dir: &Path, prefix: &str, files: &mut BTreeMap<String, Vec<u8>>, budget: &mut Budget, depth: usize) -> Result<(), Error> {
    plain_dir(dir)?;
    budget.directories += 1;
    if depth > 32 || budget.directories > MAX_FILES {
        return Err(err("package source directory limit exceeded"));
    }
    for entry in fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let name = entry.file_name().into_string().map_err(|_| err("non-UTF8 package filename"))?;
        if name.starts_with('.') || matches!(name.as_str(), "vendor" | "build" | "target") {
            continue;
        }
        let ty = entry.file_type().map_err(io)?;
        if ty.is_symlink() {
            return Err(err("package source symlinks are not allowed"));
        }
        let relative = format!("{prefix}{name}");
        if ty.is_dir() {
            if identifier(&name) {
                collect(&entry.path(), &format!("{relative}/"), files, budget, depth + 1)?;
            }
        } else if name.ends_with(".qore") {
            if !name.strip_suffix(".qore").is_some_and(identifier) {
                return Err(err("source module names must be identifiers"));
            }
            let bytes = bounded_read(&entry.path(), MAX_FILE)?;
            std::str::from_utf8(&bytes).map_err(|_| err("package source is not UTF-8"))?;
            budget.bytes += bytes.len();
            budget.files += 1;
            if budget.bytes > MAX_BYTES || budget.files > MAX_FILES {
                return Err(err("package source size limit exceeded"));
            }
            files.insert(relative, bytes);
        }
    }
    Ok(())
}
fn snapshot(dir: &Path, depth: usize, budget: &mut Budget) -> Result<Snapshot, Error> {
    plain_dir(dir)?;
    budget.packages += 1;
    if depth > 8 || budget.packages > 64 {
        return Err(err("package dependency depth/count limit exceeded"));
    }
    let manifest = manifest(dir)?;
    let mut files = BTreeMap::new();
    collect(dir, "", &mut files, budget, 0)?;
    if !files.contains_key(&manifest.entry) {
        return Err(err("package entry source is missing"));
    }
    let mut dependencies = BTreeMap::new();
    for name in manifest.dependencies.keys().map(String::as_str).chain(std::iter::once("std")) {
        if files.keys().any(|f| f == &format!("{name}.qore") || f.starts_with(&format!("{name}/"))) {
            return Err(err(format!("reserved or dependency module {name} collides with a source file")));
        }
    }
    for (name, required) in &manifest.dependencies {
        let vendor = dir.join("vendor");
        plain_dir(&vendor)?;
        let dep = snapshot(&vendor.join(name), depth + 1, budget)?;
        if &dep.manifest.name != name || &dep.manifest.version != required {
            return Err(err(format!("vendored package {name} must match exact version {required}")));
        }
        dependencies.insert(name.clone(), dep);
    }
    Ok(Snapshot { manifest, files, dependencies })
}
impl Snapshot {
    fn locked(&self) -> LockedPackage {
        LockedPackage {
            manifest: self.manifest.clone(),
            sha256: self.files.iter().map(|(name, data)| (name.clone(), sha256::hex(data))).collect(),
            dependencies: self.dependencies.iter().map(|(name, dep)| (name.clone(), dep.locked())).collect(),
        }
    }
    fn lock(&self) -> Lock {
        Lock {
            schema: 1,
            project: self.manifest.clone(),
            std_sha256: sha256::hex(STD.as_bytes()),
            dependencies: self.dependencies.iter().map(|(name, dep)| (name.clone(), dep.locked())).collect(),
        }
    }
}
pub fn init(dir: &Path) -> Result<(), Error> {
    let original = dir.file_name().and_then(|s| s.to_str()).unwrap_or("project");
    let mut name: String = original.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).take(60).collect();
    if !identifier(&name) || name == "std" {
        name = "qore_project".into();
    }
    let manifest = Manifest { schema: 1, name, version: "0.1.0".into(), entry: "main.qore".into(), dependencies: BTreeMap::new() };
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| err(e.to_string()))?;
    fs::OpenOptions::new().write(true).create_new(true).open(dir.join(MANIFEST)).map_err(io)?.write_all(&bytes).map_err(io)?;
    lock(dir)
}
/// Explicitly replace lockfile using a verified snapshot.
pub fn lock(dir: &Path) -> Result<(), Error> {
    let package = snapshot(dir, 0, &mut Budget::default())?;
    let output = dir.join(LOCK);
    if let Ok(m) = fs::symlink_metadata(&output) {
        if !m.is_file() || m.file_type().is_symlink() {
            return Err(err("lockfile must be a plain file"));
        }
    }
    let text = serde_json::to_string_pretty(&package.lock()).map_err(|e| err(e.to_string()))?;
    let temp = TempDir::new_in(dir)?;
    let staged = temp.path().join(LOCK);
    fs::write(&staged, format!("{text}\n")).map_err(io)?;
    crate::publish(&staged, &output)
}
fn write_file(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    fs::create_dir_all(path.parent().ok_or_else(|| err("invalid package path"))?).map_err(io)?;
    fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(io)?.write_all(bytes).map_err(io)
}
fn materialize(s: &Snapshot, dir: &Path, entry: &Path) -> Result<(), Error> {
    write_file(entry, &s.files[&s.manifest.entry])?;
    for (path, bytes) in &s.files {
        if path != &s.manifest.entry {
            write_file(&dir.join(path), bytes)?;
        }
    }
    write_file(&dir.join("std.qore"), STD.as_bytes())?;
    for (name, dep) in &s.dependencies {
        materialize(dep, &dir.join(name), &dir.join(format!("{name}.qore")))?;
    }
    Ok(())
}
struct Prepared {
    _temp: TempDir,
    entry: PathBuf,
    name: String,
}
fn prepare(dir: &Path) -> Result<Prepared, Error> {
    let package = snapshot(dir, 0, &mut Budget::default())?;
    let locked: Lock = serde_json::from_slice(&bounded_read(&dir.join(LOCK), MAX_BYTES)?)
        .map_err(|e| err(format!("invalid lockfile; run qore lock: {e}")))?;
    if locked != package.lock() {
        return Err(err("dependency, manifest or stdlib changed; review and run qore lock explicitly"));
    }
    let temp = TempDir::new()?;
    let entry = temp.path().join(&package.manifest.entry);
    materialize(&package, temp.path(), &entry)?;
    Ok(Prepared { _temp: temp, entry, name: package.manifest.name })
}
pub fn check(dir: &Path) -> Result<(), Error> {
    let p = prepare(dir)?;
    crate::check(&p.entry).map(|_| ())
}
pub fn test(dir: &Path, options: &crate::testing::Options) -> Result<crate::testing::Report, Error> {
    let p = prepare(dir)?;
    crate::testing::run(&p.entry, options)
}
pub fn build(dir: &Path) -> Result<PathBuf, Error> {
    build_as(dir, crate::Mode::Quick, &crate::Look::default())
}

pub fn build_as(dir: &Path, mode: crate::Mode, look: &crate::Look) -> Result<PathBuf, Error> {
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    build_to(dir, suffix, |p, output| crate::build_as(&p.entry, output, mode, look))
}

/// Build one page that runs the project in a browser.
pub fn build_page(dir: &Path) -> Result<PathBuf, Error> {
    build_to(dir, ".html", |p, output| crate::build_page(&p.entry, output, &p.name))
}

fn build_to(dir: &Path, suffix: &str, build: impl Fn(&Prepared, &Path) -> Result<(), Error>) -> Result<PathBuf, Error> {
    let p = prepare(dir)?;
    let target = dir.join("build");
    match fs::create_dir(&target) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => plain_dir(&target)?,
        Err(e) => return Err(io(e)),
    }
    let output = target.join(format!("{}{suffix}", p.name));
    if let Ok(m) = fs::symlink_metadata(&output) {
        if !m.is_file() || m.file_type().is_symlink() {
            return Err(err("package output must be a plain file"));
        }
    }
    build(&p, &output)?;
    Ok(output)
}
