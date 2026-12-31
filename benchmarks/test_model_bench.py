import argparse
import json
from pathlib import Path
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest.mock import patch

import model_bench


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        answer = data["messages"][0]["content"]
        payload = json.dumps({"choices": [{"message": {"content": answer}}],
                              "usage": {"prompt_tokens": 5, "completion_tokens": 2}}).encode()
        self.send_response(200)
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *args):
        pass


class BenchTests(unittest.TestCase):
    def test_endpoint_measurement_and_scoring(self):
        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            try:
                with tempfile.TemporaryDirectory() as path:
                    file = Path(path) / "tasks.jsonl"
                    file.write_text(json.dumps({"id": "one", "kind": "exact", "prompt": "42", "expected": "42"}))
                    opts = argparse.Namespace(endpoint=f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                                              model="mock", dataset=file, compiler=None, repeats=3, concurrency=2,
                                              max_tokens=16, timeout=5)
                    with patch.dict("os.environ", {"QORE_BENCH_API_KEY": ""}):
                        report = model_bench.run(opts)
                    self.assertEqual(report["summary"]["successful"], 3)
                    self.assertEqual(report["summary"]["scores"]["exact"]["passed"], 3)
                    self.assertEqual(report["summary"]["completion_tokens"], 6)
            finally:
                server.shutdown()
                worker.join()

    def test_missing_token_count_is_not_estimated(self):
        rows = [{"ok": True, "kind": "exact", "passed": True, "latency_ms": 5, "completion_tokens": None}]
        self.assertIsNone(model_bench.summarize(rows, 1)["aggregate_completion_tokens_per_second"])

    def test_fence_handling(self):
        self.assertEqual(model_bench.source_code("```qore\nfn main() {}\n```"), "fn main() {}")


if __name__ == "__main__":
    unittest.main()
