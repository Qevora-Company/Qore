#!/usr/bin/env python3
"""Generate or verify a versioned SHA-256 manifest for a Qore preview package."""
import argparse
import hashlib
import json
from pathlib import Path

MANIFEST = "manifest.json"


def inventory(root: Path) -> dict:
    files = {}
    for path in sorted(root.rglob("*")):
        if path.is_symlink():
            raise ValueError(f"symlink not allowed: {path}")
        if not path.is_file():
            continue
        name = path.relative_to(root).as_posix()
        if name == MANIFEST:
            continue
        with path.open("rb") as stream:
            hasher = hashlib.sha256()
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                hasher.update(chunk)
            digest = hasher.hexdigest()
        files[name] = {"sha256": digest, "bytes": path.stat().st_size}
    platform = "windows" if "qore.exe" in files else "unix"
    suffix = ".exe" if platform == "windows" else ""
    required = {"README.md", "LICENSE", "docs/spec/language.md", "docs/public-release.md", "examples/hello.qore"}
    required.update(f"{name}{suffix}" for name in ("qore", "qorec", "qore-ai"))
    missing = sorted(required - files.keys())
    if missing:
        raise ValueError(f"missing files: {', '.join(missing)}")
    return {"schema": 1, "platform": platform, "files": files}


def create(root: Path) -> None:
    data = inventory(root)
    with (root / MANIFEST).open("x", encoding="utf-8", newline="\n") as stream:
        json.dump(data, stream, indent=2, sort_keys=True)
        stream.write("\n")


def verify(root: Path) -> None:
    manifest = root / MANIFEST
    if manifest.is_symlink():
        raise ValueError("manifest is not a regular package file")
    expected = json.loads(manifest.read_text(encoding="utf-8"))
    if expected != inventory(root):
        raise ValueError("package manifest mismatch")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("create", "verify"))
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        (create if args.action == "create" else verify)(args.directory)
    except (OSError, ValueError) as exc:
        parser.exit(1, f"package integrity error: {exc}\n")
    print(f"package manifest {args.action}: OK")


if __name__ == "__main__":
    main()
