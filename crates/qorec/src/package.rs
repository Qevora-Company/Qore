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
    let p = prepare(dir)?;
    let target = dir.join("build");
    match fs::create_dir(&target) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => plain_dir(&target)?,
        Err(e) => return Err(io(e)),
    }
    let output = target.join(if cfg!(windows) { format!("{}.exe", p.name) } else { p.name });
    if let Ok(m) = fs::symlink_metadata(&output) {
        if !m.is_file() || m.file_type().is_symlink() {
            return Err(err("package output must be a plain file"));
        }
    }
    crate::build_as(&p.entry, &output, mode, look)?;
    Ok(output)
}

/// The root package's own text files, excluding vendored packages and builds.
pub(crate) fn source_files(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    manifest(dir)?;
    let mut files = BTreeMap::new();
    collect(dir, "", &mut files, &mut Budget::default(), 0)?;
    Ok(files.keys().map(|name| dir.join(name)).collect())
}

/// Run a compiler-only operation on a verified, temporary package snapshot.
pub(crate) fn with_entry<T>(dir: &Path, operation: impl FnOnce(&Path) -> Result<T, Error>) -> Result<T, Error> {
    let p = prepare(dir)?;
    operation(&p.entry)
}

// Local registries use <registry>/<package>/<exact-version>. Each entry is a
// source snapshot; publication does not run code or download dependencies.
fn ensure_dir(path: &Path) -> Result<(), Error> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => plain_dir(path),
        Err(e) => Err(io(e)),
    }
}

fn json_bytes<T: Serialize>(data: &T) -> Result<Vec<u8>, Error> {
    let mut bytes = serde_json::to_vec_pretty(data).map_err(|e| err(e.to_string()))?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn verify_lock(dir: &Path, package: &Snapshot) -> Result<Vec<u8>, Error> {
    let bytes = bounded_read(&dir.join(LOCK), MAX_BYTES)?;
    let lock: Lock = serde_json::from_slice(&bytes).map_err(|e| err(format!("invalid lockfile; run qore lock: {e}")))?;
    if lock != package.lock() {
        return Err(err("dependency, manifest or stdlib changed; review and run qore lock explicitly"));
    }
    Ok(bytes)
}

fn vendor_snapshot(package: &Snapshot, dir: &Path) -> Result<(), Error> {
    write_file(&dir.join(MANIFEST), &json_bytes(&package.manifest)?)?;
    write_file(&dir.join(LOCK), &json_bytes(&package.lock())?)?;
    for (name, bytes) in &package.files {
        write_file(&dir.join(name), bytes)?;
    }
    for (name, dependency) in &package.dependencies {
        vendor_snapshot(dependency, &dir.join("vendor").join(name))?;
    }
    Ok(())
}

fn absent(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(e)),
        Ok(_) => Err(err(format!("already exists: {}", path.display()))),
    }
}

/// Publish a validated snapshot to an explicitly selected local registry.
/// Versions are immutable; publish a new version instead of replacing one.
pub fn publish_local(dir: &Path, registry: &Path) -> Result<PathBuf, Error> {
    let package = snapshot(dir, 0, &mut Budget::default())?;
    verify_lock(dir, &package)?;
    plain_dir(registry)?;
    let family = registry.join(&package.manifest.name);
    ensure_dir(&family)?;
    let destination = family.join(&package.manifest.version);
    absent(&destination)?;
    let temp = TempDir::new_in(&family)?;
    let staged = temp.path().join("package");
    vendor_snapshot(&package, &staged)?;
    absent(&destination)?;
    fs::rename(staged, &destination).map_err(io)?;
    Ok(destination)
}

/// Add an exact-version local package, preserving its transitive sources.
/// Existing locked dependencies cannot be silently updated.
pub fn add_local(dir: &Path, dependency: &Path) -> Result<(), Error> {
    let mut budget = Budget::default();
    let mut root = snapshot(dir, 0, &mut budget)?;
    let original_lock = verify_lock(dir, &root)?;
    let original_manifest = bounded_read(&dir.join(MANIFEST), 65536)?;
    let dep = snapshot(dependency, 1, &mut budget)?;
    verify_lock(dependency, &dep)?;
    let name = dep.manifest.name.clone();
    if root.manifest.name == name || root.manifest.dependencies.contains_key(&name) {
        return Err(err(format!("package {name} is already present or is the project itself")));
    }
    if root.files.keys().any(|file| file == &format!("{name}.qore") || file.starts_with(&format!("{name}/"))) {
        return Err(err(format!("dependency {name} collides with a source module")));
    }
    root.manifest.dependencies.insert(name.clone(), dep.manifest.version.clone());
    root.dependencies.insert(name.clone(), dep);

    let vendor = dir.join("vendor");
    ensure_dir(&vendor)?;
    let destination = vendor.join(&name);
    absent(&destination)?;
    let temp = TempDir::new_in(dir)?;
    let staged_dep = temp.path().join("dependency");
    vendor_snapshot(&root.dependencies[&name], &staged_dep)?;
    let manifest_path = dir.join(MANIFEST);
    let lock_path = dir.join(LOCK);
    let staged_manifest = temp.path().join(MANIFEST);
    let staged_lock = temp.path().join(LOCK);
    let backup = temp.path().join("manifest.backup");
    fs::write(&staged_manifest, json_bytes(&root.manifest)?).map_err(io)?;
    fs::write(&staged_lock, json_bytes(&root.lock())?).map_err(io)?;
    fs::write(&backup, &original_manifest).map_err(io)?;

    // Fail closed on an intervening edit, and do not replace existing vendor
    // data. The project should not be edited concurrently with this command.
    if bounded_read(&manifest_path, 65536)? != original_manifest || bounded_read(&lock_path, MAX_BYTES)? != original_lock {
        return Err(err("project changed during dependency installation"));
    }
    absent(&destination)?;
    fs::rename(&staged_dep, &destination).map_err(io)?;
    if let Err(e) = crate::publish(&staged_manifest, &manifest_path) {
        let _ = fs::remove_dir_all(&destination);
        return Err(e);
    }
    if let Err(e) = crate::publish(&staged_lock, &lock_path) {
        crate::publish(&backup, &manifest_path)?;
        fs::remove_dir_all(&destination).map_err(io)?;
        return Err(e);
    }
    Ok(())
}

/// Print the verified exact dependency tree in its versioned lock format.
pub fn dependencies(dir: &Path) -> Result<String, Error> {
    let package = snapshot(dir, 0, &mut Budget::default())?;
    verify_lock(dir, &package)?;
    serde_json::to_string_pretty(&package.lock()).map_err(|e| err(e.to_string()))
}
