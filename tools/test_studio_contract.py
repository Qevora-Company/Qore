"""Keep the packaged Studio Electron-free and the editor modes in sync."""
import json
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]


class StudioContract(unittest.TestCase):
    def test_native_window_no_electron(self):
        backend = (ROOT / "studio/main.qore").read_text(encoding="utf-8")
        self.assertIn("window::open(", backend)
        lock = json.loads((ROOT / "studio/editor/package-lock.json").read_text(encoding="utf-8"))
        for path, entry in lock["packages"].items():
            self.assertNotRegex(path, r"(?:^|/)(?:electron|@electron)(?:/|$)")
            self.assertNotIn("electron", entry.get("dependencies", {}))
        manifest = json.loads((ROOT / "studio/editor/package.json").read_text(encoding="utf-8"))
        for group in ("dependencies", "devDependencies", "optionalDependencies"):
            self.assertNotIn("electron", manifest.get(group, {}))

    def test_all_file_paths_have_a_mode_or_plain_text(self):
        for filename in ("studio/editor/editor.js", "studio/public/editor.js"):
            code = (ROOT / filename).read_text(encoding="utf-8")
            mode = code[code.index("const modeFor ="):].split("return [];", 1)[0]
            self.assertIn("Object.hasOwn(", mode)
            for ext in ("qhtml", "tsx", "rs", "py", "php", "cpp", "dockerfile", "sql"):
                self.assertIn(f'"{ext}"', mode)
        frontend = (ROOT / "studio/public/app.js").read_text(encoding="utf-8")
        opened = re.search(r"async function open\(.*?\n\}", frontend, re.S).group()
        self.assertNotIn("This kind of file cannot be edited", opened)


if __name__ == "__main__":
    unittest.main()
