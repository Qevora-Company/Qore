#!/usr/bin/env python3
"""Validate reusable Qwen inference sessions with real checkpoint weights."""
import argparse
import json
import subprocess
import time
from pathlib import Path

from huggingface_hub import snapshot_download
from transformers import AutoTokenizer

from qwen_full import MODEL, REVISION


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="target/release/qore-ai")
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--output", type=Path, default=Path("qwen-session.json"))
    args = parser.parse_args()
    directory = snapshot_download(
        MODEL, revision=REVISION,
        allow_patterns=["config.json", "model.safetensors", "tokenizer.json",
                        "tokenizer_config.json", "merges.txt", "vocab.json"],
    )
    tokenizer = AutoTokenizer.from_pretrained(directory, trust_remote_code=False)
    prompt = tokenizer.encode("The capital of Egypt is", add_special_tokens=False)
    baseline = json.loads(subprocess.check_output([
        args.binary, "infer-qwen", directory, ",".join(map(str, prompt)),
        "8", str(args.workers), "native",
    ], text=True, timeout=1800))
    started = time.perf_counter()
    with subprocess.Popen(
        [args.binary, "qwen-session", directory, "64", str(args.workers), "native"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
    ) as process:
        counter = 0

        def send(op, expected_ok=True, **fields):
            nonlocal counter
            counter += 1
            request = {"id": counter, "op": op, **fields}
            begin = time.perf_counter()
            process.stdin.write(json.dumps(request)+"\n")
            process.stdin.flush()
            reply = json.loads(process.stdout.readline())
            if reply["id"] != counter or reply["ok"] != expected_ok:
                raise RuntimeError(f"unexpected protocol reply: {reply}")
            return reply, (time.perf_counter()-begin)*1000

        initial, _ = send("stats")
        startup_ms = (time.perf_counter()-started)*1000
        first, first_ms = send("append", tokens=prompt[:2])
        second, second_ms = send("append", tokens=prompt[2:])
        part1, decode1_ms = send("generate", count=4)
        invalid, _ = send("append", False, tokens=[2**31])
        part2, decode2_ms = send("generate", count=4)
        generated = part1["result"]["generated"]+part2["result"]["generated"]
        if generated != baseline["generated"]:
            raise RuntimeError("split session generation differs from one-shot")
        if (first["position"] != 2 or second["position"] != len(prompt)
                or invalid["position"] != len(prompt)+4
                or part2["position"] != len(prompt)+8):
            raise RuntimeError("unexpected cache position")
        reset, _ = send("reset")
        if reset["position"] != 0:
            raise RuntimeError("reset did not clear cache")
        send("generate", False, count=1)
        send("append", tokens=prompt)
        again, again_ms = send("generate", count=8)
        if again["result"]["generated"] != generated:
            raise RuntimeError("generation after reset changed")
        send("close")
        if process.wait(timeout=20) != 0:
            raise RuntimeError("session failed to exit cleanly")
    report = {
        "model": MODEL, "revision": REVISION, "passed": True,
        "storage": initial["result"]["storage"], "parameter_bytes": initial["result"]["parameter_bytes"],
        "session_startup_ms": startup_ms, "append_ms": [first_ms, second_ms],
        "generation_ms": [decode1_ms, decode2_ms], "after_reset_generation_ms": again_ms,
        "baseline": baseline, "session_generated": generated,
        "decoded": tokenizer.decode(generated), "invalid_preserved_position": invalid["position"],
        "reset_reproduced": True,
        "scope": "Real single-process JSONL session smoke; timing includes local pipe round trips.",
    }
    args.output.write_text(json.dumps(report, indent=2)+"\n")
    print("QORE_SESSION_REPORT="+json.dumps(report), flush=True)


if __name__ == "__main__":
    main()
