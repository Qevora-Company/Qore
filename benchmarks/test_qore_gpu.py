import pathlib
import tempfile
import unittest
from qore_gpu import records


class GpuDatasetTests(unittest.TestCase):
    def test_jsonl_records(self):
        with tempfile.TemporaryDirectory() as temp:
            path = pathlib.Path(temp)/"data.jsonl"
            path.write_text('{"text":"hello"}\n\n{"text":"goodbye"}\n', encoding="utf-8")
            self.assertEqual(records(path,"text"), ["hello","goodbye"])
            with self.assertRaises(ValueError):
                records(path,"prompt")
            path.write_text('{"text":"  "}\n', encoding="utf-8")
            with self.assertRaises(ValueError):
                records(path,"text")
