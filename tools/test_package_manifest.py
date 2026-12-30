import tempfile
import unittest
from pathlib import Path

from package_manifest import create, verify


class ManifestTests(unittest.TestCase):
    def fixture(self, root):
        paths = ["README.md", "LICENSE", "docs/spec/language.md", "docs/public-release.md",
                 "examples/hello.qore", "qore", "qorec", "qore-ai"]
        for name in paths:
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(name, encoding="utf-8")

    def test_roundtrip_and_tampering(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root)
            create(root)
            verify(root)
            (root / "qore").write_text("tampered", encoding="utf-8")
            with self.assertRaises(ValueError):
                verify(root)

    def test_extra_and_missing_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root)
            create(root)
            (root / "unexpected").touch()
            with self.assertRaises(ValueError):
                verify(root)
            (root / "unexpected").unlink()
            (root / "qorec").unlink()
            with self.assertRaises(ValueError):
                verify(root)


if __name__ == "__main__":
    unittest.main()
