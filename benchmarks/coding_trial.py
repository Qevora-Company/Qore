"""Functional Qore coding trials for people and models, using independent oracles.

Run only code you trust, or run this entire evaluator inside an isolated VM.
Process timeouts are not a sandbox. Task generation and scoring use no AI.
"""
import argparse
import hashlib
import json
import math
import os
import pathlib
import random
import subprocess
import tempfile
import time

TASKS = {
    "clamp": "Implement pub fn clamp(value: int, low: int, high: int) -> int. Assume low <= high. Return low if value is below low, high if above high, otherwise value. All inputs fit signed 64-bit.",
    "gcd": "Implement pub fn gcd(a: int, b: int) -> int. Both inputs are nonnegative and at most 4294967295. Return their greatest common divisor, with gcd(0, 0) = 0.",
    "longest_run": "Implement pub fn longest_run(xs: &[int; 8]) -> int. Return the longest contiguous run of equal values in the eight-element array. Do not mutate it.",
    "digit_sum": "Implement pub fn digit_sum(n: int) -> int. Return the sum of decimal digits of a nonnegative integer (0 through 9223372036854775807). digit_sum(0) = 0. Avoid overflow.",
    "is_prime": "Implement pub fn is_prime(n: int) -> bool. Return true only for prime integers. Inputs range from -100 to 1000000. Avoid unnecessary work.",
    "rotate": "Implement pub fn rotate(xs: &mut [int; 5], k: int). Rotate the array in place to the left by k positions; k is nonnegative and may be much larger than 5. Do not change the multiset of values.",
}


def oracle_prime(n):
    return n >= 2 and all(n % i for i in range(2, math.isqrt(n) + 1))


def longest(xs):
    best = count = 1
    for a, b in zip(xs, xs[1:]):
        count = count + 1 if a == b else 1
        best = max(best, count)
    return best


def case_set(task, seed, random_cases):
    rng = random.Random(seed)
    if task == "clamp":
        cases = [(-(2**63), -10, 10), (2**63-1, -10, 10), (0, 0, 0), (-4, -4, 4), (4, -4, 4)]
        for _ in range(random_cases):
            a, b = sorted(rng.randint(-10**12, 10**12) for _ in range(2))
            cases.append((rng.randint(-10**12, 10**12), a, b))
        return [(f"print(solution::clamp({v}, {a}, {b}))", [str(max(a, min(v, b)))]) for v, a, b in cases]
    if task == "gcd":
        cases = [(0, 0), (0, 12), (12, 0), (4294967295, 4294967294), (7, 7), (12, 18)]
        cases += [(rng.getrandbits(32), rng.getrandbits(32)) for _ in range(random_cases)]
        return [(f"print(solution::gcd({a}, {b}))", [str(math.gcd(a, b))]) for a, b in cases]
    if task == "longest_run":
        cases = [[0]*8, list(range(8)), [1, 2, 2, 2, 3, 3, 3, 3], [1, 1, 1, 2, 3, 4, 5, 6]]
        cases += [[rng.randint(-2, 2) for _ in range(8)] for _ in range(random_cases)]
        return [(f"let xs{i} = {xs}\n    print(solution::longest_run(&xs{i}))", [str(longest(xs))]) for i, xs in enumerate(cases)]
    if task == "digit_sum":
        cases = [0, 1, 10, 1000, 999999999, 2**63-1]
        cases += [rng.getrandbits(63) for _ in range(random_cases)]
        return [(f"print(solution::digit_sum({n}))", [str(sum(map(int, str(n))))]) for n in cases]
    if task == "is_prime":
        cases = [-100, -1, 0, 1, 2, 3, 4, 49, 9973, 999983, 1000000]
        cases += [rng.randint(-100, 1000000) for _ in range(random_cases)]
        return [(f"print(solution::is_prime({n}))", ["true" if oracle_prime(n) else "false"]) for n in cases]
    if task == "rotate":
        cases = [(list(range(5)), k) for k in (0, 1, 4, 5, 6, 2**63-1)]
        cases += [([rng.randint(-100, 100) for _ in range(5)], rng.getrandbits(63)) for _ in range(random_cases)]
        result = []
        for i, (xs, k) in enumerate(cases):
            shift = k % len(xs)
            expected = xs[shift:] + xs[:shift]
            lines = [f"var xs{i} = {xs}", f"solution::rotate(&mut xs{i}, {k})"]
            lines += [f"print(xs{i}[{j}])" for j in range(5)]
            result.append(("\n    ".join(lines), list(map(str, expected))))
        return result
    raise ValueError(task)


def wrapper(cases):
    return "mod solution\nfn main() {\n    " + "\n    ".join(code for code, _ in cases) + "\n}\n"


def score_lines(cases, stdout):
    lines = stdout.splitlines()
    if len(lines) != sum(len(expected) for _, expected in cases):
        return 0
    offset = passed = 0
    for _, expected in cases:
        end = offset + len(expected)
        passed += lines[offset:end] == expected
        offset = end
    return passed


def timed(args, cwd, timeout):
    start = time.perf_counter_ns()
    result = subprocess.run([str(a) for a in args], cwd=cwd, capture_output=True, timeout=timeout)
    return result, (time.perf_counter_ns()-start)/1e6


def evaluate_task(qore, submission, cases, timeout):
    report = {"cases": len(cases), "passed": 0, "status": "missing"}
    if not submission.is_file():
        return report
    if submission.stat().st_size > 256*1024:
        return {**report, "status": "source_too_large"}
    with tempfile.TemporaryDirectory(prefix="qore-trial-") as tmp:
        folder = pathlib.Path(tmp)
        (folder/"solution.qore").write_bytes(submission.read_bytes())
        (folder/"main.qore").write_text(wrapper(cases), encoding="utf-8")
        binary = folder/("trial.exe" if os.name == "nt" else "trial")
        try:
            built, ms = timed([qore, "build", folder/"main.qore", "-o", binary], folder, timeout)
            report["compile_ms"] = ms
            if built.returncode:
                return {**report, "status": "compile_error", "diagnostic": (built.stderr+built.stdout).decode("utf-8","replace")[-2000:]}
            ran, ms = timed([binary], folder, timeout)
            report["run_ms"] = ms
            if ran.returncode:
                return {**report, "status": "runtime_error", "diagnostic": ran.stderr.decode("utf-8","replace")[-2000:]}
            passed = score_lines(cases, ran.stdout.decode("utf-8","replace"))
            return {**report, "status": "pass" if passed == len(cases) else "wrong_output", "passed": passed}
        except subprocess.TimeoutExpired:
            return {**report, "status": "timeout"}
        except OSError as exc:
            return {**report, "status": "tool_error", "diagnostic": str(exc)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prompts", action="store_true", help="print participant task sheet")
    parser.add_argument("--qore", type=pathlib.Path)
    parser.add_argument("--submissions", type=pathlib.Path)
    parser.add_argument("--participant", default="anonymous")
    parser.add_argument("--compiler-commit", help="record the source revision used to build the compiler")
    parser.add_argument("--authoring-seconds", type=float, help="externally measured authoring time, or omit")
    parser.add_argument("--attempt", type=int, default=1)
    parser.add_argument("--seed", type=int, default=20261230)
    parser.add_argument("--random-cases", type=int, default=32)
    parser.add_argument("--timeout", type=int, default=30)
    parser.add_argument("--output", type=pathlib.Path)
    args = parser.parse_args()
    if args.prompts:
        print("Write one Qore source file per task, with the specified public function. Do not add main or print. No test answers, imports or external modules. Use the documented Qore language subset.")
        for task, prompt in TASKS.items():
            print(f"\n{task}.qore: {prompt}")
        return
    if not (args.qore and args.submissions and args.output):
        parser.error("evaluation requires --qore --submissions --output")
    if (not args.qore.is_file() or not 1 <= args.random_cases <= 128 or not 1 <= args.timeout <= 300
            or args.attempt < 1 or (args.authoring_seconds is not None and (not math.isfinite(args.authoring_seconds) or args.authoring_seconds < 0))):
        parser.error("invalid executable, random-case count or timeout")
    qore = args.qore.resolve()
    version = subprocess.run([str(qore), "--version"], capture_output=True, text=True, timeout=args.timeout, check=True).stdout.strip()
    results = {task: evaluate_task(qore, args.submissions/(task+".qore"), case_set(task, args.seed, args.random_cases), args.timeout)
               for task in TASKS}
    hasher = hashlib.sha256()
    with qore.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024*1024), b""):
            hasher.update(chunk)
    digest = hasher.hexdigest()
    report = {"schema": 1, "participant": args.participant, "compiler_version": version, "compiler_sha256": digest,
              "compiler_commit": args.compiler_commit, "authoring_seconds": args.authoring_seconds, "attempt": args.attempt, "seed": args.seed,
              "random_cases": args.random_cases, "tasks_passed": sum(r["status"] == "pass" for r in results.values()),
              "tasks_total": len(TASKS), "cases_passed": sum(r["passed"] for r in results.values()),
              "cases_total": sum(r["cases"] for r in results.values()), "results": results,
              "note": "Compilation and native execution only; authoring time must be recorded separately. Not a sandbox."}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2)+"\n", encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0 if report["tasks_passed"] == report["tasks_total"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
