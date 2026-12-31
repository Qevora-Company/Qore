"""Race the web servers in benchmarks/web: Qore, Rust (axum), C# (ASP.NET Core)
and, if asked, Blood (its http package).

    python benchmarks/web_compare.py --qore target/release/qore --out result.json

Needs Linux, cargo, dotnet and a C compiler. Every server gets the same
processor cores, and the load generator gets the others. Before a server is
timed, its answers are compared with the expected ones. Rounds alternate
between the servers, and the median counts. Results depend on the machine and
its network stack.
"""
import argparse
import json
import os
import pathlib
import platform
import shutil
import socket
import statistics
import subprocess
import tempfile
import time
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent / "web"
NUMBERS = json.dumps({"name": "numbers", "values": [1, 2, 3, 4, 5, 6, 7, 8, 9, 1000]}).replace("1000", "1###")
# The load generator writes a changing digit for each `#`.
# name: method, path, status, body, expected answer
CASES = {
    "plaintext": ("GET", "/plaintext", "200", "", "Hello, World!"),
    "json": ("GET", "/users/42", "200", "", {"id": 42, "name": "Ada Lovelace", "score": 99.5, "active": True}),
    "post": ("POST", "/sum", "200", NUMBERS, {"name": "numbers", "total": 1045}),
    "websocket": ("GET", "/echo", "101", "Hello over a WebSocket", None),
}


def build(qore, work, blood):
    run = lambda *a, **k: subprocess.run([str(x) for x in a], check=True, capture_output=True, **k)
    run("cc", "-O2", "-pthread", HERE / "load.c", "-o", work / "load")
    run(qore, "build", HERE / "server.qore", "--native", "-o", work / "qore")
    env = {**os.environ, "RUSTFLAGS": "-C target-cpu=native", "CARGO_TARGET_DIR": str(work / "target")}
    run("cargo", "build", "--release", "--manifest-path", shutil.copytree(HERE / "rust", work / "rust-src") / "Cargo.toml", env=env)
    run("dotnet", "publish", "-c", "Release", "-o", work / "cs", shutil.copytree(HERE / "csharp", work / "cs-src"))
    servers = {"qore": [work / "qore"], "rust": [work / "target/release/server"], "csharp": [work / "cs/server"]}
    if blood:
        source = shutil.copytree(HERE / "blood", work / "blood-src")
        run(blood, "pkg", "lock", cwd=source)
        run(blood, "build", "--release", ".", "-o", work / "blood", cwd=source)
        # One process for each core, all on one port, as Qore's workers are.
        copies = f"trap 'kill $(jobs -p)' TERM; for n in $(seq $WORKERS); do {work / 'blood'} & done; wait"
        servers["blood"] = ["bash", "-c", copies]
    return servers


def ask(port, case):
    method, path, _, body, _ = CASES[case]
    request = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=body.replace("#", "0").encode() or None, method=method)
    if body:
        request.add_header("Content-Type", "application/json")
    with urllib.request.urlopen(request, timeout=5) as answer:
        return answer.read().decode()


def usage(pid):
    """Processor seconds and memory of a process and its children."""
    ticks, memory = 0, 0
    children = subprocess.run(["pgrep", "-P", str(pid)], capture_output=True, text=True).stdout.split()
    for p in [str(pid), *children]:
        fields = pathlib.Path(f"/proc/{p}/stat").read_text().rsplit(")", 1)[1].split()
        ticks += int(fields[11]) + int(fields[12])
        memory += int(fields[21]) * os.sysconf("SC_PAGE_SIZE")
    return ticks / os.sysconf("SC_CLK_TCK"), memory


def measure(command, load, cores, clients, connections, seconds, warm, skip=()):
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    pin = lambda cpus: ["taskset", "-c", ",".join(map(str, cpus))]
    dotnet = os.path.dirname(os.path.realpath(shutil.which("dotnet") or ""))
    env = {"DOTNET_ROOT": dotnet, **os.environ, "PORT": str(port), "WORKERS": str(len(cores))}
    server = subprocess.Popen([*pin(cores), *map(str, command)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    results = {}
    try:
        for _ in range(200):
            try:
                ask(port, "plaintext")
                break
            except OSError:
                time.sleep(0.05)
        else:
            raise SystemExit(f"{command[0]} did not start")

        def fire(case, duration):
            method, path, status, body, _ = CASES[case]
            extra = [body, *(["websocket"] if case == "websocket" else [])]
            target = [port, connections, len(clients), duration, method, path, status, *extra]
            out = subprocess.run([*pin(clients), str(load), *map(str, target)], capture_output=True, text=True)
            if out.returncode:
                raise SystemExit(f"{command[0]} failed {case}: {out.stdout}{out.stderr}")
            return json.loads(out.stdout)

        cases = {c: v for c, v in CASES.items() if c not in skip}
        # C# compiles its busiest code again while it runs, so let it.
        for case in cases:
            fire(case, warm)
        for case, (*_, expected) in cases.items():
            if expected is not None:
                answer = ask(port, case)
                if (json.loads(answer) if isinstance(expected, dict) else answer) != expected:
                    raise SystemExit(f"{command[0]} answered {case} with {answer}")
            before, _ = usage(server.pid)
            result = fire(case, seconds)
            after, memory = usage(server.pid)
            results[case] = {**result, "cpu_seconds": round(after - before, 2), "memory_mb": round(memory / 1e6, 1)}
    finally:
        server.terminate()
        server.wait()
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--qore", required=True, type=pathlib.Path)
    parser.add_argument("--seconds", type=float, default=3)
    parser.add_argument("--warm", type=float, default=3, help="seconds of each case before the clock starts")
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--connections", type=int, default=120)
    parser.add_argument("--blood", help="the Blood compiler, to include it, without WebSockets")
    parser.add_argument("--out", type=pathlib.Path)
    args = parser.parse_args()
    cpus = sorted(os.sched_getaffinity(0))
    if len(cpus) < 4:
        raise SystemExit("needs 4 processor cores")
    setups = {"1 core": (cpus[:1], cpus[-3:]), "2 cores": (cpus[:2], cpus[-2:])}
    with tempfile.TemporaryDirectory() as folder:
        work = pathlib.Path(folder)
        servers = build(args.qore.resolve(), work, args.blood)
        report = {}
        for setup, (cores, clients) in setups.items():
            samples = {}
            for n in range(args.rounds):
                order = list(servers.items())
                for name, command in order if n % 2 else order[::-1]:
                    skip = ["websocket"] if name == "blood" else []
                    timed = measure(command, work / "load", cores, clients, args.connections, args.seconds, args.warm, skip)
                    for case, result in timed.items():
                        samples.setdefault(case, {}).setdefault(name, []).append(result)
            report[setup] = {
                case: {
                    name: {**{k: statistics.median(r[k] for r in runs) for k in runs[0]}, "samples": [r["requests_per_second"] for r in runs]}
                    for name, runs in by_name.items()
                }
                for case, by_name in samples.items()
            }
            for case, by_name in report[setup].items():
                rates = "  ".join(f"{n} {r['requests_per_second']:.0f}/s p99 {r['p99_us']}us {r['memory_mb']:.0f}MB" for n, r in by_name.items())
                print(f"{setup:8} {case:10} {rates}", flush=True)
    model = next((l.split(":")[1].strip() for l in open("/proc/cpuinfo") if l.startswith("model name")), "unknown")
    document = {"schema": 1, "cpu": model, "host": platform.platform(), "connections": args.connections, "seconds": args.seconds, "results": report}
    if args.out:
        args.out.write_text(json.dumps(document, indent=1) + "\n")


if __name__ == "__main__":
    main()
