"""Compare LSP full-snapshot session latency, with exact reply parity."""
import argparse
import hashlib
import json
import pathlib
import random
import statistics
import subprocess
import time

from lsp_smoke import encode, frames


def payload(functions):
    uri = "file:///generated.qore"
    text = "".join(f"fn f{i}() -> int {{ {i} }} // " + "x"*80 + "\n" for i in range(functions))
    text += f"fn main() {{ print(f{functions-1}()) }}\n"
    def request(method, **extra):
        return {"jsonrpc": "2.0", "method": method, **extra}
    commands = [request("initialize", id=1, params={}),
                request("textDocument/didOpen", params={"textDocument": {"uri": uri, "version": 1, "text": text}}),
                request("textDocument/documentSymbol", id=2, params={"textDocument": {"uri": uri}}),
                request("textDocument/didChange", params={"textDocument": {"uri": uri, "version": 2},
                                                         "contentChanges": [{"text": text.replace("x"*80, "y"*80)}]}),
                request("textDocument/documentSymbol", id=3, params={"textDocument": {"uri": uri}}),
                request("shutdown", id=4), request("exit")]
    return b"".join(map(encode, commands)), len(text.encode("utf-8"))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--baseline", type=pathlib.Path, required=True)
    p.add_argument("--candidate", type=pathlib.Path, required=True)
    p.add_argument("--baseline-commit", required=True)
    p.add_argument("--candidate-commit", required=True)
    p.add_argument("--functions", type=int, default=1800)
    p.add_argument("--reps", type=int, default=9)
    p.add_argument("--output", type=pathlib.Path, required=True)
    args = p.parse_args()
    if not 1 <= args.functions <= 2000 or not 1 <= args.reps <= 100:
        p.error("functions 1..2000 and reps 1..100")
    commands, document_bytes = payload(args.functions)
    binaries = {"baseline": args.baseline.resolve(), "candidate": args.candidate.resolve()}
    samples = {k: [] for k in binaries}
    expected = None
    rng = random.Random(61230)
    for _ in range(args.reps):
        order = list(binaries)
        rng.shuffle(order)
        for key in order:
            start = time.perf_counter_ns()
            result = subprocess.run([str(binaries[key]), "lsp"], input=commands, capture_output=True, check=True, timeout=60)
            elapsed = (time.perf_counter_ns()-start)/1e6
            replies = list(frames(result.stdout))
            assert len(replies) == 6
            assert replies[1]["params"]["diagnostics"] == replies[3]["params"]["diagnostics"] == []
            assert len(replies[2]["result"]) == len(replies[4]["result"]) == args.functions+1
            if expected is None:
                expected = replies
            assert replies == expected, "LSP reply mismatch"
            samples[key].append(elapsed)
    report = {"schema": 1, "measurement": "fresh-process wall time for LSP initialize, open, full-text edit, two symbol requests, shutdown; includes JSON and output",
              "functions": args.functions+1, "document_bytes": document_bytes, "reps": args.reps,
              "reply_parity": "exact decoded JSON responses across all runs",
              "compilers": {k: {"commit": args.baseline_commit if k == "baseline" else args.candidate_commit,
                                "sha256": hashlib.sha256(v.read_bytes()).hexdigest()} for k,v in binaries.items()},
              "variants": {k: {"median_ms": statistics.median(v), "min_ms": min(v), "max_ms": max(v), "samples_ms": v} for k,v in samples.items()}}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2)+"\n")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
