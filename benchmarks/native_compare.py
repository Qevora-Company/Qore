"""Time equivalent Qore and Rust programs from benchmarks/native.

Qore is built both ways, and Rust with and without overflow checks: `rust` is
its release default, `rust_checked` makes the same checks as Qore. Every binary must print the same output. Samples are process wall time and include
startup; results are exploratory and depend on the machine.
"""
import argparse
import json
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


def compare(compilers, repeat, work):
    report = {}
    for source in sorted(PROGRAMS.glob("*.qore")):
        binaries, builds = {}, {}
        for name, compiler in compilers.items():
            binaries[name] = work / f"{source.stem}-{name}"
            _, builds[name] = timed([*compiler, source, "-o", binaries[name]])
        for name, flags in (("rust", []), ("rust_checked", ["-C", "overflow-checks=on"])):
            binaries[name] = work / f"{source.stem}-{name}"
            _, builds[name] = timed(["rustc", "-O", *flags, source.with_suffix(".rs"), "-o", binaries[name]])
        samples = {name: [] for name in binaries}
        outputs = set()
        # Interleave variants so machine noise affects all of them.
        for _ in range(repeat):
            for name, binary in binaries.items():
                output, ms = timed([binary])
                outputs.add(output)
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
    parser.add_argument("--repeat", type=int, default=9)
    parser.add_argument("--output", type=pathlib.Path)
    args = parser.parse_args()
    qore = pathlib.Path(args.qore).resolve()
    compilers = {"qore": [qore, "build"], "qore_release": [qore, "build", "--release"]}
    if args.baseline_qore:
        compilers["qore_baseline"] = [pathlib.Path(args.baseline_qore).resolve(), "build"]
    with tempfile.TemporaryDirectory() as work:
        results = compare(compilers, args.repeat, pathlib.Path(work))
    rustc = subprocess.run(["rustc", "--version"], check=True, capture_output=True, text=True).stdout.strip()
    report = {"schema": 2, "host": platform.platform(), "rust": rustc, "repeat": args.repeat, "results": results}
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n")
    for name, row in results.items():
        times = "  ".join(f"{k} {v['median_ms']:.1f} ms" for k, v in row.items())
        print(f"{name:6} {times}  release/rust {row['qore_release']['median_ms'] / row['rust']['median_ms']:.2f}")


if __name__ == "__main__":
    main()
