"""Three-way exploratory native runtime benchmark on identical checked i64 algorithms.

Required binaries: qore (built from pinned source), rustc, blood. Records
compiler failures instead of importing or substituting a different compiler.
All runtime checks use independent Python reference checksums.
"""
import argparse
import json
import math
import pathlib
import platform
import random
import shutil
import statistics
import subprocess
import time


def run(args, cwd=None):
    start = time.perf_counter_ns()
    process = subprocess.run([str(x) for x in args], cwd=cwd, text=True, capture_output=True, timeout=300)
    ms = (time.perf_counter_ns() - start) / 1e6
    if process.returncode:
        raise RuntimeError(f"{args[0]} exit {process.returncode}: {process.stderr[-2500:]} {process.stdout[-1000:]}")
    return process.stdout.strip(), ms


def summary(samples):
    return {"median_ms":statistics.median(samples), "min_ms":min(samples), "max_ms":max(samples), "samples_ms":samples}


def source(language, workload, n):
    if workload == "lcg":
        body = """INIT x = 7
    INIT i = 0
    WHILE i < N {
        x = (x * 48271 + 1) % 2147483647
        i += 1
    }
    RETURN x"""
    else:
        body = """INIT x = 7
    INIT total = 0
    INIT i = 0
    WHILE i < N {
        x = (x * 48271 + 1) % 2147483647
        INIT a = x
        INIT b = i + 1
        WHILE b != 0 {
            INIT r = a % b
            a = b
            b = r
        }
        total += a
        i += 1
    }
    RETURN total"""
    body = body.replace(" < N ", f" < {n} ")
    import re
    if language == "qore":
        body = body.replace("INIT ", "var ").replace("WHILE ", "while ").replace("RETURN ", "")
        return f"fn work() -> int {{\n    {body}\n}}\nfn main() {{ print(work()) }}\n"
    if language == "rust":
        body = re.sub(r"INIT (\w+) =", r"let mut \1: i64 =", body)
        body = body.replace("WHILE ", "while ").replace("RETURN ", "").replace("let mut r: i64", "let r: i64")
        lines = []
        for line in body.splitlines():
            if re.match(r"\s*(let|[a-z]+ =|[a-z]+ \+=)", line):
                line += ";"
            lines.append(line)
        return "fn work() -> i64 {\n    " + "\n".join(lines) + '\n}\nfn main() { println!("{}",work()); }\n'
    body = re.sub(r"INIT (\w+) =", r"let \1: i64 =", body)
    body = re.sub(r"WHILE ([^\n{]+) \{", r"while (\1) {", body).replace("RETURN ", "")
    return (
        f"priv fn work() -> i64 {{\n    {body}\n}}\n"
        'pub fn main() fails { std.sys.IoError } {\n    provide { std.sys.Host } {\n'
        '        let result = work()\n        std.sys.Stdio.write_out("$result\\n")?\n    }\n}\n'
    )


def oracle(workload, n):
    x = 7
    total = 0
    for i in range(n):
        x = (x * 48271 + 1) % 2147483647
        if workload == "gcd":
            total += math.gcd(x, i+1)
    return x if workload == "lcg" else total


def benchmark(args):
    root = args.output.resolve().parent / "language-work"
    root.mkdir(parents=True, exist_ok=True)
    tools = {"qore":str(args.qore.resolve()), "rust":shutil.which("rustc"), "blood":shutil.which("blood")}
    if args.baseline_qore:
        tools["qore_baseline"] = str(args.baseline_qore.resolve())
    reports = []
    versions = {}
    for lang, exe in tools.items():
        try:
            versions[lang] = run([exe, "--version"])[0] if exe else "unavailable"
        except Exception as exc:
            versions[lang] = str(exc)
    for workload, n in [("lcg", args.lcg_iters), ("gcd", args.gcd_iters)]:
        expected = str(oracle(workload, n))
        binaries = {}
        builds = {}
        errors = {}
        for language, exe in tools.items():
            path = root / workload / language
            path.mkdir(parents=True, exist_ok=True)
            binary = path / "bench"
            if not exe:
                errors[language] = "compiler unavailable"
                continue
            try:
                if language in ("qore", "qore_baseline"):
                    src = path / "main.qore"
                    src.write_text(source("qore", workload, n))
                    cmd = [exe, "build", src, "-o", binary]
                elif language == "rust":
                    src = path / "main.rs"
                    src.write_text(source(language, workload, n))
                    cmd = [exe, "-C", "opt-level=3", "-C", "overflow-checks=yes", src, "-o", binary]
                else:
                    (path / "src").mkdir(exist_ok=True)
                    src = path / "src" / "main.blood"
                    src.write_text(source(language, workload, n))
                    (path / "package.blood").write_text('Package {\n    name: "bench"\n    version: "0.1.0"\n    src: "src"\n    entry: "main"\n}\n')
                    cmd = [exe, "build", "--release", ".", "-o", binary]
                # First application build (excludes installation and compiling Qore itself).
                _, first_ms = run(cmd, path)
                output, _ = run([binary], path)
                if output != expected:
                    raise RuntimeError(f"checksum {output!r} != {expected!r}")
                builds[language] = {"first_application_build_ms":first_ms, "bytes":binary.stat().st_size}
                binaries[language] = (path, binary)
            except Exception as exc:
                errors[language] = str(exc)
        timings = {lang:[] for lang in binaries}
        rng = random.Random(42)
        for _ in range(args.reps):
            order = list(binaries)
            rng.shuffle(order)
            for lang in order:
                path, binary = binaries[lang]
                output, ms = run([binary], path)
                if output != expected:
                    raise RuntimeError(f"{lang} checksum changed")
                timings[lang].append(ms)
        result = {"workload":workload,"iterations":n,"expected_checksum":expected,
                  "builds":builds,"runtimes":{lang:summary(samples) for lang,samples in timings.items()},"errors":errors}
        reports.append(result)
        print("QORE_LANGUAGE_CASE="+json.dumps(result), flush=True)
    return {"schema":1,"measurement":"exploratory process wall-time incl startup, shared CPU VM",
            "host":platform.platform(),"cpu":run(["lscpu"])[0],"compilers":versions,"repetitions":args.reps,
            "results":reports,"note":"Rust checks integer overflow, Blood and Qore use their checked defaults. No compiler installation time included; no claim about entire languages."}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--qore",type=pathlib.Path,required=True)
    parser.add_argument("--output",type=pathlib.Path,required=True)
    parser.add_argument("--baseline-qore",type=pathlib.Path,help="optional previous Qore binary; same source and checked semantics")
    parser.add_argument("--lcg-iters",type=int,default=8000000)
    parser.add_argument("--gcd-iters",type=int,default=1500000)
    parser.add_argument("--reps",type=int,default=9)
    args = parser.parse_args()
    if not all(1 <= n <= 100_000_000 for n in (args.lcg_iters,args.gcd_iters)) or not 1 <= args.reps <= 100:
        parser.error("invalid iteration count")
    args.output.parent.mkdir(parents=True,exist_ok=True)
    report = benchmark(args)
    args.output.write_text(json.dumps(report,indent=2))
    print("QORE_LANGUAGE_REPORT="+json.dumps(report),flush=True)


if __name__=="__main__":
    main()
