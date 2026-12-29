#!/usr/bin/env python3
"""Full native Qwen3 checkpoint validation against Hugging Face FP32."""
import argparse
import json
import os
import platform
from pathlib import Path
import subprocess
import time

import numpy as np
import torch
from huggingface_hub import snapshot_download
from transformers import AutoModelForCausalLM, AutoTokenizer

MODEL = "Qwen/Qwen3-0.6B"
REVISION = "c1899de289a04d12100db370d81485cdf75e47ca"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="target/release/qore-ai")
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--storage", choices=["native", "f32"], default="native")
    parser.add_argument("--output", type=Path, default=Path("qwen-full.json"))
    args = parser.parse_args()
    if not 1 <= args.workers <= 32:
        parser.error("workers must be 1..32")
    torch.set_num_threads(args.workers)
    directory = snapshot_download(
        MODEL, revision=REVISION,
        allow_patterns=["config.json", "model.safetensors", "tokenizer.json",
                        "tokenizer_config.json", "merges.txt", "vocab.json"],
    )
    tokenizer = AutoTokenizer.from_pretrained(directory, trust_remote_code=False)
    started = time.perf_counter()
    model = AutoModelForCausalLM.from_pretrained(
        directory, dtype=torch.float32, attn_implementation="sdpa",
        trust_remote_code=False,
    ).eval()
    torch_load_ms = (time.perf_counter()-started)*1000

    def qore(command, ids, extra=()):
        return json.loads(subprocess.check_output([
            args.binary, command, directory, ",".join(map(str, ids)),
            *map(str, extra), str(args.workers), args.storage
        ], text=True, timeout=1800))

    results = []
    with torch.inference_mode():
        for prompt in ["The capital of Egypt is", "def fibonacci(n):"]:
            ids = tokenizer.encode(prompt, add_special_tokens=False)
            start = time.perf_counter()
            ref = model(torch.tensor([ids]), use_cache=True).logits[0, -1].numpy()
            ref_ms = (time.perf_counter()-start)*1000
            result = qore("qwen-logits", ids)
            actual = np.asarray(result.pop("logits"), dtype=np.float32)
            if actual.shape != ref.shape or not np.isfinite(actual).all():
                raise RuntimeError("Qore logits have invalid shape or non-finite values")
            delta = actual-ref
            top_ref = np.argsort(ref)[-5:][::-1].tolist()
            top_qore = np.argsort(actual)[-5:][::-1].tolist()
            results.append({
                "prompt": prompt, "tokens": ids, "qore": result,
                "torch_prefill_ms": ref_ms, "max_abs": float(np.max(np.abs(delta))),
                "rmse": float(np.sqrt(np.mean(delta**2))),
                "allclose": bool(np.allclose(actual, ref, atol=0.015, rtol=0.003)),
                "top5_qore": top_qore, "top5_torch": top_ref,
                "top1_equal": top_ref[0] == top_qore[0],
            })
        ids = tokenizer.encode("The capital of Egypt is", add_special_tokens=False)
        n = 4
        seq = torch.tensor([ids])
        start = time.perf_counter()
        ref_generated = []
        past = None
        for _ in range(n):
            out = model(seq, past_key_values=past, use_cache=True)
            token = int(out.logits[0, -1].argmax())
            ref_generated.append(token)
            past = out.past_key_values
            seq = torch.tensor([[token]])
        ref_generation_ms = (time.perf_counter()-start)*1000
        generated = qore("infer-qwen", ids, (n,))
    report = {
        "model": MODEL, "revision": REVISION, "device": "cpu",
        "dtype": "float32", "torch": torch.__version__, "platform": platform.platform(),
        "cpu_count": os.cpu_count(), "workers": args.workers,
        "torch_load_ms": torch_load_ms, "logit_cases": results,
        "generation": {"qore": generated, "torch_tokens": ref_generated,
                       "torch_ms": ref_generation_ms,
                       "qore_text": tokenizer.decode(generated["generated"]),
                       "torch_text": tokenizer.decode(ref_generated),
                       "equal": generated["generated"] == ref_generated},
        "passed": all(r["allclose"] and r["top1_equal"] for r in results)
                  and generated["generated"] == ref_generated,
        "note": "Single-shot CPU timings; not a production throughput benchmark.",
    }
    args.output.write_text(json.dumps(report, indent=2)+"\n")
    print("QORE_QWEN_FULL_REPORT="+json.dumps(report), flush=True)
    if not report["passed"]:
        raise SystemExit("Full Qwen3 parity criteria failed")


if __name__ == "__main__":
    main()
