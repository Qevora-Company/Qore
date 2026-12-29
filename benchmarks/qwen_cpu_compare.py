#!/usr/bin/env python3
"""Reproduce native storage/persistent worker improvements on one CPU VM.

The old and new binaries are separately built from pinned commits. All native
cold-process trials share a checkpoint, prompt, worker count, and token count.
Model load and prefill/decode are reported separately; the warmed new path is
also timed separately. Exact native-vs-expanded logits are required.
"""
import argparse
import json
import os
import platform
import random
import statistics
import subprocess
import time
from pathlib import Path

import numpy as np
import torch
from huggingface_hub import snapshot_download
from transformers import AutoModelForCausalLM, AutoTokenizer

from qwen_full import MODEL, REVISION


def stats(samples):
    return {"median_ms": statistics.median(samples), "samples_ms": samples,
            "min_ms": min(samples), "max_ms": max(samples)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--old", required=True, help="legacy qore-ai binary")
    parser.add_argument("--new", default="target/release/qore-ai")
    parser.add_argument("--old-commit", required=True)
    parser.add_argument("--new-commit", required=True)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--repetitions", type=int, default=3)
    parser.add_argument("--output", type=Path, default=Path("qwen-cpu-compare.json"))
    args = parser.parse_args()
    if not 1 <= args.workers <= 32 or not 3 <= args.repetitions <= 10:
        parser.error("workers 1..32; repetitions 3..10")
    torch.set_num_threads(args.workers)
    directory = snapshot_download(
        MODEL, revision=REVISION,
        allow_patterns=["config.json", "model.safetensors", "tokenizer.json",
                        "tokenizer_config.json", "merges.txt", "vocab.json"],
    )
    tokenizer = AutoTokenizer.from_pretrained(directory, trust_remote_code=False)
    model = AutoModelForCausalLM.from_pretrained(
        directory, dtype=torch.float32, attn_implementation="sdpa", trust_remote_code=False,
    ).eval()
    prompts = ["The capital of Egypt is", "def fibonacci(n):"]
    ids = [tokenizer.encode(p, add_special_tokens=False) for p in prompts]
    cases = []
    reference = []
    count = 8
    native_names = ("legacy_f32", "pooled_f32", "pooled_native")

    def qore(name, command, tokens, extra=()):
        binary = args.old if name == "legacy_f32" else args.new
        storage = [] if name == "legacy_f32" else ["native" if name == "pooled_native" else "f32"]
        return json.loads(subprocess.check_output([
            binary, command, directory, ",".join(map(str, tokens)),
            *map(str, extra), str(args.workers), *storage,
        ], text=True, timeout=1800))

    def torch_pass():
        start = time.perf_counter()
        out = model(torch.tensor([ids[0]]), use_cache=True)
        generated = [int(out.logits[0, -1].argmax())]
        p_ms = (time.perf_counter()-start)*1000
        start = time.perf_counter()
        for _ in range(1, count):
            out = model(torch.tensor([[generated[-1]]]), past_key_values=out.past_key_values, use_cache=True)
            generated.append(int(out.logits[0, -1].argmax()))
        return p_ms, (time.perf_counter()-start)*1000, generated

    with torch.inference_mode():
        for token_ids in ids:
            reference.append(model(torch.tensor([token_ids]), use_cache=True).logits[0, -1].numpy().copy())
        # Warm the Torch reference once, excluding model load.
        _, _, expected = torch_pass()
        torch_samples = [torch_pass() for _ in range(args.repetitions)]
        if any(gen != expected for _, _, gen in torch_samples):
            raise RuntimeError("non-deterministic Torch reference")
    del model
    for prompt, token_ids, ref in zip(prompts, ids, reference):
        logits = {}
        measurements = {}
        for name in native_names:
            result = qore(name, "qwen-logits", token_ids)
            actual = np.asarray(result.pop("logits"), dtype=np.float32)
            if actual.shape != ref.shape or not np.isfinite(actual).all():
                raise RuntimeError(f"{name}: invalid logit shape or values")
            top_ref = np.argsort(ref)[-5:][::-1].tolist()
            top_actual = np.argsort(actual)[-5:][::-1].tolist()
            difference = actual-ref
            measurements[name] = {
                "max_abs": float(np.max(np.abs(difference))),
                "rmse": float(np.sqrt(np.mean(difference**2))),
                "top5_equal": top_actual == top_ref,
                "allclose": bool(np.allclose(actual, ref, atol=0.015, rtol=0.003)),
                "top1_equal": top_actual[0] == top_ref[0],
                "metadata": result,
            }
            logits[name] = actual
        exact = bool(np.array_equal(logits["pooled_f32"], logits["pooled_native"]))
        cases.append({"prompt": prompt, "tokens": token_ids, "results": measurements,
                      "native_f32_exact": exact})
        if not exact or any(not m["allclose"] or not m["top1_equal"] for m in measurements.values()):
            raise RuntimeError("full Qwen parity failed")
    runs = {name: [] for name in native_names}
    rng = random.Random(20261230)
    for _ in range(args.repetitions):
        order = list(native_names)
        rng.shuffle(order)
        for name in order:
            out = qore(name, "infer-qwen", ids[0], (count,))
            if out["generated"] != expected:
                raise RuntimeError(f"generation mismatch: {name}")
            runs[name].append(out)
    comparison = {}
    for name, samples in runs.items():
        comparison[name] = {key: stats([s[key] for s in samples])
                            for key in ["load_ms", "prefill_ms", "decode_ms"]}
        comparison[name]["decode_tokens_per_second"] = (count-1)*1000/comparison[name]["decode_ms"]["median_ms"]
        # Legacy implementation always expanded all parameters to f32.
        comparison[name]["parameter_bytes"] = samples[0].get("parameter_bytes", samples[0]["parameters"]*4)
        comparison[name]["generated"] = expected
    warm = json.loads(subprocess.check_output([
        args.new, "bench-qwen", directory, ",".join(map(str, ids[0])),
        str(count), str(args.workers), "native", str(args.repetitions),
    ], text=True, timeout=1800))
    if warm["generated"] != expected:
        raise RuntimeError("warm native benchmark generation mismatch")
    report = {
        "schema": 1, "model": MODEL, "model_revision": REVISION,
        "old_commit": args.old_commit, "new_commit": args.new_commit,
        "host": platform.platform(), "cpu_count": os.cpu_count(), "torch": torch.__version__,
        "workers": args.workers, "repetitions": args.repetitions, "generated_count": count,
        "qore_cold_process": comparison,
        "torch_warmed": {"prefill_ms": stats([p for p, _, _ in torch_samples]),
                         "decode_ms": stats([d for _, d, _ in torch_samples]),
                         "decode_tokens_per_second": (count-1)*1000/statistics.median(d for _, d, _ in torch_samples)},
        "qore_warmed": warm, "parity": cases,
        "generated_text": tokenizer.decode(expected),
        "passed": True,
        "scope": "Native cold-process trials randomized within rounds; Torch warm and new warm reported separately. Parameter bytes exclude allocator, runtime and KV memory. One shared CPU VM, short prompts, no universal speed claim.",
    }
    args.output.write_text(json.dumps(report, indent=2)+"\n")
    print("QORE_CPU_COMPARE_REPORT="+json.dumps(report), flush=True)


if __name__ == "__main__":
    main()
