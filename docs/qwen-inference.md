# Native Qwen3 CPU inference

Qore's `qore-ai` includes a separate dense Qwen3 checkpoint decoder, not the
small Genesis research model. It reads a local Hugging Face `config.json`
and a single `model.safetensors` file with BF16/F32 weights and performs
f32 inference. No Python, Transformers, network, or model-supplied code is
used during native execution.

```sh
cargo build --locked --release -p qore_neural
target/release/qore-ai qwen-logits /path/to/model 151,42 4
target/release/qore-ai infer-qwen /path/to/model 151,42 8 4
```

The CLI expects pre-tokenized IDs and returns JSON; use the model's matching
tokenizer externally. Generation is greedy for a fixed token count (no
sampling, chat template, or automatic EOS stopping). Model weights are
resident in f32. The decoder supports standard dense Qwen3, grouped-query
attention, per-head Q/K RMSNorm, rotary positions, persistent layer KV
caches, SwiGLU, and tied or untied output projections. CPU matrix-vector
operations select the existing runtime-dispatched scalar or AVX2 kernel;
worker threads divide matrix rows.

Supported scope: up to 1 billion parameters, 4096 positions (also limited by
the checkpoint), 1 GiB KV cache and 32 workers. Sharded, quantized, MoE,
sliding-window, biased-attention and custom RoPE checkpoints are rejected or
not supported. CUDA for Genesis does not imply CUDA support for Qwen3.

## Reproducible validation

```sh
pip install "transformers==4.57.1" torch numpy huggingface_hub
python benchmarks/qwen_full.py --workers 4 --output qwen-full.json
```

This validator downloads the pinned public Qwen3-0.6B checkpoint, runs both
engines using FP32 on CPU, compares every last-position vocabulary logit
on two prefixes, checks top-1 and compares four greedy continuation IDs.
It reports timings and errors separately. It fails if the stated parity
criteria are unmet. Unit tests exercise a synthetic two-layer checkpoint
against independently computed logits, invalid inputs, reset and prefill.
Do not interpret the presence of this test as a successful real-model
benchmark; inspect its actual report.
