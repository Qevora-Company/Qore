"""Time equivalent Qore, Rust and, if asked, Blood programs from benchmarks/native.

Qore is built both ways, and Rust with and without overflow checks: `rust` is
its release default, `rust_checked` makes the same checks as Qore. `native`
variants may use every feature of this processor. Blood's own default needs
AVX2; `blood_generic` does not. Every binary must print the same result.
Samples are process wall time and include startup; results are exploratory and
depend on the machine.
"""
import argparse
import json
import os
import pathlib
import platform
import statistics
import subprocess
import tempfile
import time

PROGRAMS = pathlib.Path(__file__).parent / "native"


def timed(args):
    start = time.perf_counter_ns()
    output = subprocess.run([str(a) for a in args], check=True, capture_output=True, text=True).stdout
    return output, (time.perf_counter_ns() - start) / 1e6


def same_form(name, output):
    """Blood prints floats with other digits and the two results of `sort` as one."""
    values = output.split()
    if name == "sort" and len(values) == 2:
        return str(int(values[0]) * 10**9 + int(values[1]))
    digits = {"heat": 3, "matrix": 3, "nbody": 7}.get(name)
    return " ".join(values) if digits is None else f"{float(values[0]):.{digits}f}"


def build_blood(blood, source, cpu, work, output):
    package = work / f"{source.stem}-package"
    (package / "src").mkdir(parents=True, exist_ok=True)
    (package / "src/main.blood").write_text(source.with_suffix(".blood").read_text())
    (package / "package.blood").write_text(
        'Package {\n    name: "bench"\n    version: "0.1.0"\n    src: "src"\n    entry: "main"\n}\n'
    )
    env = {**os.environ, **({"BLOOD_CPU": cpu} if cpu else {})}
    start = time.perf_counter_ns()
    command = [blood, "build", "--release", ".", "-o", str(output)]
    subprocess.run(command, cwd=package, env=env, check=True, capture_output=True)
    return (time.perf_counter_ns() - start) / 1e6


def compare(compilers, repeat, work, blood=None):
    report = {}
    for source in sorted(PROGRAMS.glob("*.qore")):
        binaries, builds = {}, {}
        for name, compiler in compilers.items():
            binaries[name] = work / f"{source.stem}-{name}"
            _, builds[name] = timed([*compiler, source, "-o", binaries[name]])
        checked, native = ["-C", "overflow-checks=on"], ["-C", "target-cpu=native"]
        for name, flags in (
            ("rust", []),
            ("rust_native", native),
            ("rust_checked", checked),
            ("rust_checked_native", checked + native),
        ):
            binaries[name] = work / f"{source.stem}-{name}"
            _, builds[name] = timed(["rustc", "-O", *flags, source.with_suffix(".rs"), "-o", binaries[name]])
        for name, cpu in (("blood", None), ("blood_generic", "generic")) if blood else ():
            binaries[name] = work / f"{source.stem}-{name}"
            builds[name] = build_blood(blood, source, cpu, work, binaries[name])
        samples = {name: [] for name in binaries}
        outputs = set()
        # Interleave variants so machine noise affects all of them.
        for _ in range(repeat):
            for name, binary in binaries.items():
                output, ms = timed([binary])
                outputs.add(same_form(source.stem, output))
                samples[name].append(ms)
        if len(outputs) != 1:
            raise RuntimeError(f"{source.stem}: outputs differ: {outputs}")
        report[source.stem] = {
            name: {"median_ms": statistics.median(ms), "first_build_ms": builds[name], "samples_ms": ms}
            for name, ms in samples.items()
        }
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--qore", required=True)
    parser.add_argument("--baseline-qore", help="an older compiler to compare against")
    parser.add_argument("--blood", help="the Blood compiler, to include it")
    parser.add_argument("--repeat", type=int, default=9)
    parser.add_argument("--output", type=pathlib.Path)
    args = parser.parse_args()
    qore = pathlib.Path(args.qore).resolve()
    compilers = {
        "qore": [qore, "build"],
        "qore_release": [qore, "build", "--release"],
        "qore_native": [qore, "build", "--native"],
    }
    if args.baseline_qore:
        compilers["qore_baseline"] = [pathlib.Path(args.baseline_qore).resolve(), "build"]
    with tempfile.TemporaryDirectory() as work:
        results = compare(compilers, args.repeat, pathlib.Path(work), args.blood)
    rustc = subprocess.run(["rustc", "--version"], check=True, capture_output=True, text=True).stdout.strip()
    report = {"schema": 3, "host": platform.platform(), "rust": rustc, "repeat": args.repeat, "results": results}
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n")
    for name, row in results.items():
        times = "  ".join(f"{k} {v['median_ms']:.1f} ms" for k, v in row.items())
        print(f"{name:6} {times}  release/rust {row['qore_release']['median_ms'] / row['rust']['median_ms']:.2f}")


if __name__ == "__main__":
    main()
