"""Paired Qore-only benchmark; release binaries must already exist.

Runs native builds (including link) and independently checked runtime
workloads in randomized orders. Unlike language_compare.py this deliberately
does not report Rust or Blood. The wide signed workload detects regressions
on inputs that cannot take a narrow division fast path.
"""
import argparse
import hashlib
import json
import os
import pathlib
import platform
import random
import statistics
import subprocess
import tempfile
import time

from language_compare import oracle, source


def measure(command, env=None):
    begin = time.perf_counter_ns()
    result = subprocess.run([str(x) for x in command], capture_output=True, timeout=300, check=True, env=env)
    return result.stdout.decode("utf-8").strip(), (time.perf_counter_ns()-begin)/1e6


def summarize(values):
    return {"median_ms": statistics.median(values), "min_ms": min(values), "max_ms": max(values), "samples_ms": values}


def wide_case(n):
    return f"""fn work() -> int {{
    var i = 0
    var total = 0
    while i < {n} {{
        let a = -9223372036854775808 + i
        let b = (i % 100000) + 1
        total += a % b
        i += 1
    }}
    total
}}
fn main() {{ print(work()) }}
""", str(-sum((2**63-i) % ((i % 100000)+1) for i in range(n)))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--baseline", type=pathlib.Path, required=True)
    p.add_argument("--candidate", type=pathlib.Path, required=True)
    p.add_argument("--baseline-commit", required=True)
    p.add_argument("--candidate-commit", required=True)
    p.add_argument("--reps", type=int, default=9)
    p.add_argument("--output", type=pathlib.Path, required=True)
    args = p.parse_args()
    if not 1 <= args.reps <= 100:
        p.error("reps must be 1 through 100")
    binaries = {"baseline": args.baseline.resolve(), "candidate": args.candidate.resolve()}
    env = os.environ.copy()
    env.pop("QORE_CC", None)
    env.pop("QORE_RUNTIME_SOURCE", None)
    rng = random.Random(441970)
    report = {"schema": 1, "host": platform.platform(), "cpu": platform.processor(),
              "reps": args.reps, "measurement": "paired process wall time including startup; default linker, warm filesystem cache",
              "compilers": {key: {"sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                                  "version": measure([path, "--version"], env)[0],
                                  "commit": args.baseline_commit if key == "baseline" else args.candidate_commit}
                            for key, path in binaries.items()}, "runtime": {}}
    with tempfile.TemporaryDirectory(prefix="qore-latency-") as tmp:
        root = pathlib.Path(tmp)
        src = root/"main.qore"
        ext = ".exe" if os.name == "nt" else ""
        build_variants = {"baseline": (binaries["baseline"], env), "candidate": (binaries["candidate"], env),
                          "candidate_source": (binaries["candidate"], {**env, "QORE_RUNTIME_SOURCE": "1"})}
        src.write_text("fn main() { print(42) }\n")
        samples = {k: [] for k in build_variants}
        for _ in range(args.reps):
            order = list(build_variants)
            rng.shuffle(order)
            for key in order:
                compiler, settings = build_variants[key]
                exe = root/(key+ext)
                exe.unlink(missing_ok=True)
                _, ms = measure([compiler, "build", src, "-o", exe], settings)
                assert measure([exe], env)[0] == "42"
                samples[key].append(ms)
        report["build"] = {k: summarize(v) for k, v in samples.items()}
        for name, n in (("lcg", 8000000), ("gcd", 1500000), ("wide_signed", 4000000)):
            text, expected = wide_case(n) if name == "wide_signed" else (source("qore",name,n), str(oracle(name,n)))
            src.write_text(text)
            targets = {}
            for key, compiler in binaries.items():
                exe = root/(key+ext)
                exe.unlink(missing_ok=True)
                measure([compiler, "build", src, "-o", exe], env)
                assert measure([exe], env)[0] == expected
                targets[key] = exe
            samples = {k: [] for k in targets}
            for _ in range(args.reps):
                order = list(targets)
                rng.shuffle(order)
                for key in order:
                    result, ms = measure([targets[key]], env)
                    assert result == expected
                    samples[key].append(ms)
            report["runtime"][name] = {"iterations": n, "checksum": expected, "variants": {k: summarize(v) for k, v in samples.items()}}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report,indent=2)+"\n")
    print(json.dumps(report,indent=2))


if __name__ == "__main__":
    main()
