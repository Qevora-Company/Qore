#!/usr/bin/env python3
"""Measure an operator-selected OpenAI-compatible chat endpoint.

No generated program is executed. Qore source tasks use compiler check only;
exact tasks compare normalized text. The endpoint must report usage for
completion-token throughput; character counts are not converted to tokens.
"""
import argparse
import concurrent.futures
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

MAX_RESPONSE = 4 * 1024 * 1024


def dataset(path):
    tasks = []
    with open(path, encoding="utf-8") as stream:
        for line in stream:
            if not line.strip():
                continue
            task = json.loads(line)
            if (not isinstance(task, dict) or not isinstance(task.get("id"), str)
                    or not isinstance(task.get("prompt"), str)
                    or task.get("kind") not in {"exact", "qore_check"}
                    or (task["kind"] == "exact" and not isinstance(task.get("expected"), str))):
                raise ValueError("invalid task")
            tasks.append(task)
            if len(tasks) > 10000:
                raise ValueError("dataset exceeds 10000 tasks")
    if not tasks or len({t["id"] for t in tasks}) != len(tasks):
        raise ValueError("dataset must be nonempty with unique task IDs")
    return tasks


def source_code(text):
    text = text.strip()
    lines = text.splitlines()
    if len(lines) >= 3 and lines[0] in {"```qore", "```"} and lines[-1] == "```":
        return "\n".join(lines[1:-1])
    return text


def evaluate(task, text, compiler):
    if task["kind"] == "exact":
        return text.strip() == task["expected"].strip()
    if compiler is None:
        return None
    # Never execute unknown model-generated code. Only compiler type checking
    # in a new empty temporary project, with a subprocess timeout.
    with tempfile.TemporaryDirectory(prefix="qore-model-bench-") as directory:
        root = Path(directory) / "main.qore"
        root.write_text(source_code(text), encoding="utf-8")
        try:
            result = subprocess.run([compiler, "check", str(root)], cwd=directory,
                                    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                    stderr=subprocess.DEVNULL, timeout=15, check=False)
            return result.returncode == 0
        except subprocess.TimeoutExpired:
            return False


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def request(task, repeat, opts, key):
    payload = json.dumps({"model": opts.model, "messages": [{"role": "user", "content": task["prompt"]}],
                          "temperature": 0, "max_tokens": opts.max_tokens, "stream": False}).encode()
    headers = {"Content-Type": "application/json", "Accept": "application/json"}
    if key:
        headers["Authorization"] = "Bearer " + key
    req = urllib.request.Request(opts.endpoint, data=payload, headers=headers, method="POST")
    start = time.perf_counter()
    try:
        with urllib.request.build_opener(NoRedirect()).open(req, timeout=opts.timeout) as response:
            raw = response.read(MAX_RESPONSE + 1)
        elapsed = time.perf_counter() - start
        if len(raw) > MAX_RESPONSE:
            raise ValueError("response too large")
        result = json.loads(raw)
        text = result["choices"][0]["message"]["content"]
        if not isinstance(text, str):
            raise ValueError("response content is not text")
        usage = result.get("usage") or {}
        completion = usage.get("completion_tokens")
        prompt = usage.get("prompt_tokens")
        def count(value):
            return value if type(value) is int and value >= 0 else None
        score = evaluate(task, text, opts.compiler)
        return {"id": task["id"], "repeat": repeat, "kind": task["kind"], "ok": True,
                "latency_ms": elapsed * 1000, "prompt_tokens": count(prompt),
                "completion_tokens": count(completion), "passed": score}
    except (OSError, ValueError, KeyError, IndexError, TypeError, AttributeError) as error:
        # Do not emit credentials, prompts, model responses or HTTP error bodies.
        return {"id": task["id"], "repeat": repeat, "kind": task["kind"], "ok": False,
                "latency_ms": (time.perf_counter() - start) * 1000, "error_type": type(error).__name__}


def summarize(rows, elapsed):
    successes = [r for r in rows if r["ok"]]
    latencies = sorted(r["latency_ms"] for r in successes)
    tokens = [r["completion_tokens"] for r in successes]
    measured = [r for r in successes if r["passed"] is not None]
    by_kind = {}
    for kind in {r["kind"] for r in rows}:
        valid = [r for r in measured if r["kind"] == kind]
        by_kind[kind] = {"evaluated": len(valid), "passed": sum(r["passed"] for r in valid)}
    return {"requests": len(rows), "successful": len(successes), "failed": len(rows) - len(successes),
            "wall_seconds": elapsed,
            "median_latency_ms": statistics.median(latencies) if latencies else None,
            "p95_latency_ms": latencies[math.ceil(0.95 * len(latencies)) - 1] if latencies else None,
            "completion_tokens": sum(tokens) if tokens and all(t is not None for t in tokens) else None,
            "aggregate_completion_tokens_per_second": sum(tokens) / elapsed if tokens and all(t is not None for t in tokens) and elapsed > 0 else None,
            "scores": by_kind}


def run(opts):
    parsed = urllib.parse.urlsplit(opts.endpoint)
    if parsed.scheme not in {"http", "https"} or not parsed.hostname or parsed.username or parsed.password or parsed.fragment or parsed.query:
        raise ValueError("endpoint must be an HTTP(S) URL without credentials, query or fragment")
    if not 1 <= opts.repeats <= 100 or not 1 <= opts.concurrency <= 32 or not 1 <= opts.max_tokens <= 32768 or not 1 <= opts.timeout <= 600:
        raise ValueError("invalid benchmark limits")
    tasks = dataset(opts.dataset)
    if len(tasks) * opts.repeats > 10000:
        raise ValueError("benchmark exceeds 10000 requests")
    key = os.environ.get("QORE_BENCH_API_KEY")
    if key and parsed.scheme != "https" and parsed.hostname not in {"localhost", "127.0.0.1", "::1"}:
        raise ValueError("API keys require HTTPS except on loopback")
    if opts.compiler:
        opts.compiler = str(Path(opts.compiler).resolve(strict=True))
    start = time.perf_counter()
    jobs = [(t, r) for r in range(opts.repeats) for t in tasks]
    with concurrent.futures.ThreadPoolExecutor(max_workers=opts.concurrency) as pool:
        rows = list(pool.map(lambda j: request(j[0], j[1], opts, key), jobs))
    elapsed = time.perf_counter() - start
    return {"schema": 1, "model": opts.model, "dataset": Path(opts.dataset).name, "concurrency": opts.concurrency,
            "max_tokens": opts.max_tokens, "repeats": opts.repeats, "streaming": False,
            "summary": summarize(rows, elapsed), "requests": rows}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--endpoint", required=True, help="full chat completions endpoint")
    p.add_argument("--model", required=True)
    p.add_argument("--dataset", default=str(Path(__file__).with_name("tasks.jsonl")))
    p.add_argument("--compiler", help="optional installed qore compiler executable")
    p.add_argument("--repeats", type=int, default=1)
    p.add_argument("--concurrency", type=int, default=1)
    p.add_argument("--max-tokens", type=int, default=512)
    p.add_argument("--timeout", type=int, default=120)
    p.add_argument("--output", type=Path, help="new output file only; otherwise stdout")
    opts = p.parse_args()
    try:
        report = run(opts)
        text = json.dumps(report, indent=2)
        if opts.output:
            with opts.output.open("x", encoding="utf-8") as stream:
                stream.write(text + "\n")
        else:
            print(text)
        return 0 if report["summary"]["failed"] == 0 else 1
    except (ValueError, OSError) as error:
        p.error(str(error))


if __name__ == "__main__":
    raise SystemExit(main())
