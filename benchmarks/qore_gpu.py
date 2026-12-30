"""Optional CUDA backend for real Hugging Face causal LMs.

Uses PyTorch/Transformers/PEFT, not Qore native GPU kernels.
Requires a CUDA-capable machine and explicitly supplied checkpoint.
"""
import argparse
import json
from pathlib import Path
import time


def records(path, key):
    values = []
    with Path(path).open(encoding="utf-8") as stream:
        for i, line in enumerate(stream, 1):
            if not line.strip():
                continue
            value = json.loads(line).get(key)
            if not isinstance(value, str) or not value.strip():
                raise ValueError(f"{path}:{i} requires nonempty {key}")
            values.append(value)
    if not values:
        raise ValueError(f"empty dataset: {path}")
    return values


def gpu():
    import torch
    if not torch.cuda.is_available():
        raise RuntimeError("CUDA unavailable; no silent CPU fallback")
    return torch


def load(args, training=False):
    torch = gpu()
    from transformers import AutoModelForCausalLM, AutoTokenizer
    kwargs = {"trust_remote_code": False, "revision": args.revision}
    dtype = torch.bfloat16 if torch.cuda.is_bf16_supported() else torch.float16
    tok = AutoTokenizer.from_pretrained(args.model, **kwargs)
    if tok.pad_token_id is None:
        tok.pad_token = tok.eos_token
    tok.padding_side = "right" if training else "left"
    model = AutoModelForCausalLM.from_pretrained(
        args.model, torch_dtype=dtype, attn_implementation="sdpa", use_safetensors=True, **kwargs
    ).to("cuda")
    return torch, model, tok, dtype


def header(torch, args, dtype):
    return {"schema": 1, "engine": "qore-optional-pytorch-cuda", "native_qore": False,
            "model": args.model, "revision": args.revision, "device": torch.cuda.get_device_name(),
            "torch": torch.__version__, "dtype": str(dtype)}


def emit(args, report):
    if args.report:
        path = Path(args.report)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(report, indent=2)+"\n", encoding="utf-8")
    print("QORE_GPU_REPORT="+json.dumps(report), flush=True)


def inference(args):
    torch, base, tok, dtype = load(args)
    model = base
    if args.adapter:
        from peft import PeftModel
        model = PeftModel.from_pretrained(base, args.adapter, is_trainable=False)
    model.eval()
    prompts = records(args.prompts, "prompt")
    torch.cuda.reset_peak_memory_stats()
    results = []
    with torch.inference_mode():
        for offset in range(0, len(prompts), args.batch):
            batch = prompts[offset:offset+args.batch]
            encoded = tok(batch, padding=True, truncation=False, return_tensors="pt").to("cuda")
            if encoded["input_ids"].shape[1]+args.tokens > model.config.max_position_embeddings:
                raise ValueError("prompt plus continuation exceeds context limit")
            torch.cuda.synchronize()
            start = time.perf_counter_ns()
            output = model.generate(**encoded, max_new_tokens=args.tokens, do_sample=False,
                                    pad_token_id=tok.pad_token_id)
            torch.cuda.synchronize()
            ms = (time.perf_counter_ns()-start)/1e6
            continuation = output[:, encoded["input_ids"].shape[1]:].cpu().tolist()
            eos = model.generation_config.eos_token_id
            eos_set = set(eos if isinstance(eos, list) else [eos])
            counts = [next((i+1 for i,t in enumerate(seq) if t in eos_set),len(seq)) for seq in continuation]
            results.append({"batch_size": len(batch), "prompt_lengths": encoded["attention_mask"].sum(1).cpu().tolist(),
                            "generated_tokens": sum(counts), "elapsed_ms": ms,
                            "tokens_per_second": sum(counts)/(ms/1000), 
                            "continuations": [tok.decode(seq[:count], skip_special_tokens=True) for seq,count in zip(continuation,counts)]})
    emit(args, {**header(torch,args,dtype), "operation": "inference", "batches": results,
                "peak_cuda_allocated_bytes": torch.cuda.max_memory_allocated()})


def train(args):
    torch, base, tok, dtype = load(args, training=True)
    from peft import LoraConfig, get_peft_model
    torch.manual_seed(args.seed)
    training = records(args.train, "text")
    validation = records(args.validation, "text")
    if set(training) & set(validation):
        raise ValueError("training and validation texts overlap")
    base_parameters = sum(p.numel() for p in base.parameters())
    config = LoraConfig(r=args.rank, lora_alpha=args.rank*2, lora_dropout=0.0,
                        target_modules=["q_proj","v_proj"], task_type="CAUSAL_LM")
    model = get_peft_model(base, config)
    model.config.use_cache = False
    params = [p for p in model.parameters() if p.requires_grad]
    if not params:
        raise RuntimeError("no trainable adapter parameters")
    optimizer = torch.optim.AdamW(params, lr=args.lr)
    scaler = torch.amp.GradScaler("cuda", enabled=dtype == torch.float16)
    def batch(texts):
        inputs = tok(texts, truncation=True, max_length=args.context, padding=True, return_tensors="pt").to("cuda")
        labels = inputs["input_ids"].masked_fill(inputs["attention_mask"] == 0, -100)
        if (inputs["attention_mask"].sum(1) < 2).any():
            raise ValueError("each example must contain at least two tokens")
        return inputs, labels
    def loss(texts):
        inputs, labels = batch(texts)
        with torch.autocast("cuda", dtype=dtype):
            out = model(**inputs, labels=labels, use_cache=False)
        return out.loss
    def evaluate(texts):
        model.eval()
        losses = []
        with torch.no_grad():
            for i in range(0,len(texts),args.batch):
                inputs, labels = batch(texts[i:i+args.batch])
                with torch.autocast("cuda", dtype=dtype):
                    out = model(**inputs, labels=labels, use_cache=False)
                tokens = int((labels[:, 1:] != -100).sum())
                losses.append((float(out.loss), tokens))
        return sum(v*n for v,n in losses)/sum(n for _,n in losses)
    initial_train, initial_eval = evaluate(training), evaluate(validation)
    torch.cuda.reset_peak_memory_stats()
    torch.cuda.synchronize()
    started = time.perf_counter_ns()
    values = []
    updates = 0
    model.train()
    for step in range(args.steps):
        chunk = [training[(step*args.batch+i)%len(training)] for i in range(args.batch)]
        optimizer.zero_grad(set_to_none=True)
        value = loss(chunk)
        if not torch.isfinite(value):
            raise RuntimeError("nonfinite training loss")
        scaler.scale(value).backward()
        scaler.unscale_(optimizer)
        norm = torch.nn.utils.clip_grad_norm_(params, 1.0)
        if not scaler.is_enabled() and not torch.isfinite(norm):
            raise RuntimeError("nonfinite gradient")
        previous_scale = scaler.get_scale()
        scaler.step(optimizer)
        scaler.update()
        updates += int(scaler.get_scale() >= previous_scale)
        values.append(float(value.detach()))
    torch.cuda.synchronize()
    elapsed = (time.perf_counter_ns()-started)/1e6
    peak = torch.cuda.max_memory_allocated()
    if updates == 0:
        raise RuntimeError("all optimizer updates were skipped")
    final_train, final_eval = evaluate(training), evaluate(validation)
    destination = Path(args.adapter_out)
    destination.mkdir(parents=True, exist_ok=False)
    model.save_pretrained(destination, safe_serialization=True)
    tok.save_pretrained(destination)
    # Compare freshly loaded adapter against in-memory weights at one held-out input.
    model.eval()
    inputs,_ = batch(validation[:1])
    with torch.no_grad():
        before = model(**inputs, use_cache=False).logits[:, -1].float().cpu()
    model.load_adapter(destination, adapter_name="reloaded", is_trainable=False)
    model.set_adapter("reloaded")
    model.eval()
    with torch.no_grad():
        after = model(**inputs,use_cache=False).logits[:, -1].float().cpu()
    delta = float((before-after).abs().max())
    if not torch.allclose(before, after, atol=0.02, rtol=0.003):
        raise RuntimeError(f"adapter reload mismatch: {delta}")
    emit(args, {**header(torch,args,dtype), "operation":"lora_training", "steps": args.steps,
                "base_parameters": base_parameters, "optimizer_updates":updates,"skipped_updates":args.steps-updates,
                "trainable_parameters": sum(p.numel() for p in params), "training_examples":len(training),
                "validation_examples":len(validation), "initial_train_loss":initial_train,
                "final_train_loss":final_train, "initial_validation_loss":initial_eval,
                "final_validation_loss":final_eval, "step_losses":values,"training_ms":elapsed,
                "peak_cuda_allocated_bytes":peak,"adapter_reload_max_abs":delta,"adapter":str(destination)})


def main():
    p=argparse.ArgumentParser(description=__doc__)
    sub=p.add_subparsers(dest="command",required=True)
    for name in ("infer","train-lora"):
        q=sub.add_parser(name)
        q.add_argument("--model",required=True); q.add_argument("--revision")
        q.add_argument("--report"); q.add_argument("--batch",type=int,default=1)
        if name=="infer":
            q.add_argument("--prompts",required=True); q.add_argument("--tokens",type=int,default=32); q.add_argument("--adapter")
        else:
            q.add_argument("--train",required=True); q.add_argument("--validation",required=True)
            q.add_argument("--adapter-out",required=True); q.add_argument("--steps",type=int,default=20)
            q.add_argument("--context",type=int,default=256); q.add_argument("--rank",type=int,default=8)
            q.add_argument("--lr",type=float,default=0.0002); q.add_argument("--seed",type=int,default=42)
    args=p.parse_args()
    if not 1 <= args.batch <= 64:
        p.error("batch must be 1..64")
    if args.command=="infer":
        if not 1 <= args.tokens <= 4096:
            p.error("tokens must be 1..4096")
        inference(args)
    else:
        if not (1 <= args.steps <= 100000 and 2 <= args.context <= 4096 and 1 <= args.rank <= 128 and 0 < args.lr <= 0.01):
            p.error("invalid training arguments")
        train(args)


if __name__=="__main__":
    main()
