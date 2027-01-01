"""Puts together what goes to Cloudflare: gather.py <folder with the release files> <new folder>

Files over 24 MiB are cut into parts, which worker.js joins again."""
import hashlib, json, pathlib, shutil, sys

release, out = map(pathlib.Path, sys.argv[1:])
shutil.copytree(pathlib.Path(__file__).parent / "public", out)
(out / "get").mkdir()
(out / "parts").mkdir()
for line in (release / "SHA256SUMS.txt").read_text().splitlines():
    want, name = line.split("  ")
    data = (release / name).read_bytes()
    if hashlib.sha256(data).hexdigest() != want:
        sys.exit(f"{name} does not match its checksum")
    step = 24 << 20
    if len(data) <= step:
        (out / "get" / name).write_bytes(data)
        continue
    parts = [data[i : i + step] for i in range(0, len(data), step)]
    for i, part in enumerate(parts):
        (out / "parts" / f"{name}.{i}").write_bytes(part)
    about = {"size": len(data), "parts": len(parts), "sha256": want}
    (out / "parts" / f"{name}.json").write_text(json.dumps(about))
shutil.copy(release / "SHA256SUMS.txt", out / "get")
