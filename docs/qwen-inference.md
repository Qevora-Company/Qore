# Native Qwen3 CPU inference

Qore's `qore-ai` includes a separate dense Qwen3 checkpoint decoder, not the
small Genesis research model. It reads a local Hugging Face `config.json`
and a single `model.safetensors` file with BF16/F32 weights and performs
f32 inference. No Python, Transformers, network, or model-supplied code is
used during native execution.

```sh
cargo build --locked --release -p qore_neural
target/release/qore-ai qwen-logits /path/to/model 151,42 4
target/release/qore-ai infer-qwen /path/to/model 151,42 8 4 native
target/release/qore-ai bench-qwen /path/to/model 151,42 8 4 native 5
```

The CLI expects pre-tokenized IDs and returns JSON; use the model's matching
tokenizer externally. Generation is greedy for a fixed token count (no
sampling, chat template, or automatic EOS stopping). BF16 matrices remain in their original lossless representation by default;
F32 tensors and all arithmetic remain f32. Use `f32` to expand all weights
for a reference comparison. The decoder supports standard dense Qwen3, grouped-query
attention, per-head Q/K RMSNorm, rotary positions, persistent layer KV
caches, SwiGLU, and tied or untied output projections. CPU matrix-vector
operations select the existing runtime-dispatched scalar or AVX2 kernel;
persistent workers divide matrix rows and the calling thread computes one chunk.

Supported scope: up to 4 billion parameters, 4096 positions (also limited by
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

## Verified real-model run

[December 29 report](../benchmarks/results/qwen3-0.6b-full-cpu-20261229.json)
and [Kaggle notebook](https://www.kaggle.com/code/qevora/qore-full-qwen3-0-6b-native-cpu-parity).
The original f32 engine loaded 596,049,920 real parameters. Both prefixes
matched reference top five logits and passed the full-vector tolerance;
maximum absolute logit error was 2.8611e-5. Four greedy continuation
IDs matched exactly. These were single-shot CPU measurements, not a
production speed claim.

### CPU optimization experiment

`native` keeps BF16 checkpoint bits directly in matrix storage and expands
only each vector lane when computing FP32 dot products. This is not lossy
quantization. `f32` retains the expanded representation for comparison.
Norms remain f32. The persistent worker pool sends immutable shared
matrices to workers, reuses workers across tokens, and owns returned chunks.

`bench-qwen` reports resident parameter-buffer bytes (not total process
memory), one warm-up, repeated prefill times and steady decode times.
`benchmarks/qwen_cpu_compare.py` accepts separately built old/new binaries,
checks real-model parity across both storage modes and compares randomized
fresh-process trials on the same machine.

## Persistent agent and application sessions

Start a local token-ID session that loads the model once:

```sh
target/release/qore-ai qwen-session /path/to/model 2048 4 native
```

Send one JSON object per line to standard input. Responses are flushed as
one JSON object per line on standard output; the request ID is echoed.
For example:

```json
{"id":1,"op":"stats"}
{"id":2,"op":"append","tokens":[785,6722,315,14867,374]}
{"id":3,"op":"generate","count":8}
{"id":4,"op":"append","tokens":[13,198]}
{"id":5,"op":"reset"}
{"id":6,"op":"close"}
```

Append validates the entire token prefix before committing it. Generation
uses greedy decoding, commits every generated token to the cache, and
returns the next predicted token. Invalid input or exhausted context
returns an error without changing previously committed tokens. Reset
clears the context but retains weights and worker threads. Stats reports
remaining positions, storage and resident parameter bytes. Request lines
are bounded to 64 KiB and unknown operations/fields are rejected. Sessions
are independent processes; there is no network listener, chat template,
external tool execution, model training, or multi-user scheduling.
Use the matching model tokenizer in the client to encode/decode text.

### Measured optimization result

The [December 30 same-host benchmark](../benchmarks/results/qwen3-0.6b-native-bf16-cpu-20261230.json)
measured 1.97x faster median fresh-process decode versus the previous Qore
engine (4.87 to 9.56 tokens/s), approximately 50% less parameter buffer memory,
and exactly equal native/expanded logits on both real prompts. The warmed
native decoder reached 12.76 tokens/s on that shared CPU VM. See
[benchmark methodology and limitations](benchmarks.md).

The [real-checkpoint session report](../benchmarks/results/qwen3-0.6b-persistent-session-20261230.json)
verified that split prompt append and two four-token generation requests
produced the exact same eight IDs as one-shot inference. Invalid token
append preserved the cache position, and reset followed by replay
reproduced the continuation. The session plus neural unit tests passed
on the Kaggle CPU runner.

## Low-memory int8 and chat sampling

`int8` storage (the last argument, as in `qwen-session <model> 4096 4 int8`) keeps each
matrix in int8 with one f32 scale for every 64 values, reading one row at a time while
loading. Measured on 4 cores of a 2.6 GHz Xeon with Qwen3-1.7B (2.03B parameters):

| Storage | Model memory | Tokens a second (4 workers) | (2 workers) |
| --- | --- | --- | --- |
| `native` (BF16) | 3.44 GB | 6 | |
| `int8` | 1.83 GB | 7 | 4 |

On Qwen3-0.6B, greedy `native` answers matched PyTorch f32 token for token on four
prompts over 40 tokens; `int8` matched on two and drifted to other wording later in two.

`qwen-session` also has `sample`: `{"op":"sample","count":4,"temperature":0.7,"top_k":20,
"top_p":0.8,"penalty":1.1,"stop":[151645]}` continues the reply with top-k/top-p sampling
and a repetition penalty over the reply's own tokens, and stops after a stop token,
which stays in the context. `temperature` 0 is greedy. Configs that give `rope_theta`
inside `rope_parameters` (newer Transformers) load too.
