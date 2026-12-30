"""Extract real Qwen3 projected Q/K/V tensors and validate Qore attention.

This is a single attention-layer benchmark, not full Qwen inference on Qore.
Requires torch, transformers (Qwen3 support), huggingface_hub and NumPy.
"""
import argparse
import json
import pathlib
import statistics
import subprocess
import time


def benchmark(probe, output_dir, contexts, workers, reps, model_id):
    import numpy as np
    import torch
    from huggingface_hub import model_info
    from transformers import AutoTokenizer, AutoModelForCausalLM
    from transformers.models.qwen3.modeling_qwen3 import apply_rotary_pos_emb

    torch.set_num_threads(workers)
    revision = model_info(model_id).sha
    tokenizer = AutoTokenizer.from_pretrained(model_id, revision=revision, trust_remote_code=False)
    model = AutoModelForCausalLM.from_pretrained(
        model_id, revision=revision, torch_dtype=torch.float32,
        attn_implementation="sdpa", trust_remote_code=False,
    ).eval()
    layer = model.model.layers[0].self_attn
    results = []
    captured = {}

    def pre_hook(attn, args, kwargs):
        hidden = kwargs.get("hidden_states")
        if hidden is None:
            hidden = args[0]
        cos, sin = kwargs["position_embeddings"]
        batch, length, _ = hidden.shape
        project = lambda proj: proj(hidden).view(batch, length, -1, attn.head_dim)
        q = attn.q_norm(project(attn.q_proj)).transpose(1, 2)
        k = attn.k_norm(project(attn.k_proj)).transpose(1, 2)
        v = project(attn.v_proj).transpose(1, 2)
        q, k = apply_rotary_pos_emb(q, k, cos, sin)
        captured.update(q=q[0, :, -1, :].contiguous(), k=k[0].contiguous(), v=v[0].contiguous())

    def post_hook(_attn, _args, output):
        tensor = output[0] if isinstance(output, tuple) else output
        captured["layer_output"] = tensor[0, -1].detach().contiguous()

    handles = [layer.register_forward_pre_hook(pre_hook, with_kwargs=True), layer.register_forward_hook(post_hook)]
    base_ids = tokenizer.encode(
        "A developer tests a compiler by checking its output against a reference. "
        "Write a function that finds the greatest common divisor and explain its complexity.\n",
        add_special_tokens=False,
    )
    output_dir.mkdir(parents=True, exist_ok=True)
    try:
        with torch.inference_mode():
            for n in contexts:
                captured.clear()
                ids = (base_ids * ((n + len(base_ids) - 1) // len(base_ids)))[:n]
                model(input_ids=torch.tensor([ids]), use_cache=False)
                q, k, v = (captured[t] for t in ("q", "k", "v"))
                qh, dim = q.shape
                kh = k.shape[0]
                assert k.shape == v.shape == (kh, n, dim)
                path = output_dir / f"qwen3-layer0-{n}.f32"
                with path.open("wb") as handle:
                    for tensor in (q, k, v):
                        handle.write(tensor.cpu().numpy().astype("<f4", copy=False).tobytes())
                result = json.loads(subprocess.check_output(
                    [str(probe), str(path), str(qh), str(kh), str(n), str(dim), str(workers), str(reps)],
                    text=True,
                ))

                def eager():
                    return torch.nn.functional.scaled_dot_product_attention(
                        q[None, :, None, :], k[None], v[None], enable_gqa=True, dropout_p=0.0
                    )[0, :, 0, :]

                expected = eager()
                f32 = torch.tensor(result.pop("f32_output")).reshape(qh, dim)
                q8 = torch.tensor(result.pop("q8_output")).reshape(qh, dim)
                projected = layer.o_proj(f32.flatten())
                oracle_projected = layer.o_proj(expected.flatten())
                reference_error = (oracle_projected - captured["layer_output"]).abs().max().item()
                error = (f32 - expected).abs().max().item()
                q8_error = (q8 - expected).abs().max().item()
                assert torch.isfinite(projected).all() and torch.isfinite(q8).all()
                assert torch.allclose(f32, expected, atol=5e-4, rtol=5e-4), f"Qore attention mismatch: {error}"
                assert torch.allclose(oracle_projected, captured["layer_output"], atol=5e-4, rtol=5e-4)
                assert torch.allclose(projected, captured["layer_output"], atol=1e-3, rtol=1e-3)
                samples = []
                for _ in range(reps):
                    start = time.perf_counter_ns()
                    eager()
                    samples.append((time.perf_counter_ns() - start) / 1e6)
                result["torch_sdpa"] = {"median_ms":statistics.median(samples), "samples_ms":samples}
                result["max_abs_vs_torch"] = error
                result["q8_max_abs_vs_torch"] = q8_error
                result["projection_max_abs_vs_model"] = (projected - captured["layer_output"]).abs().max().item()
                result["torch_projection_max_abs_vs_model"] = reference_error
                results.append(result)
                print(json.dumps({"context": n, "result": result}), flush=True)
    finally:
        for h in handles:
            h.remove()
    return {"schema":1,"model":model_id,"revision":revision,"layer":0,"dtype":"float32",
            "torch":torch.__version__,"workers":workers,"results":results,"full_model":False,
            "scope":"last-token attention over real Qwen3-0.6B activation tensors plus output projection parity"}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--probe", type=pathlib.Path, required=True)
    parser.add_argument("--output", type=pathlib.Path, required=True)
    parser.add_argument("--contexts", type=int, nargs="+", default=[128, 512])
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--reps", type=int, default=15)
    parser.add_argument("--model", default="Qwen/Qwen3-0.6B")
    args = parser.parse_args()
    if not all(1 <= n <= 16384 for n in args.contexts) or not 1 <= args.reps <= 100 or not 1 <= args.workers <= 32:
        parser.error("invalid context, workers or repetition count")
    report = benchmark(args.probe.resolve(), args.output.parent / "qwen-activations", args.contexts, args.workers, args.reps, args.model)
    args.output.write_text(json.dumps(report, indent=2))
    print("QORE_QWEN_REPORT=" + json.dumps(report), flush=True)


if __name__ == "__main__":
    main()
