# Neural and full-model benchmarking

## Realistic attention layer

`qore-ai bench-attention <context> [repetitions] [workers]` benchmarks
one decode-token grouped-query attention layer with 32 query heads, 8 KV
heads, 128 dimensions/head and float32 projected Q/K/V values. Synthetic
inputs are reproducible (seed 42), context capacity is up to 16384 tokens.
The head-parallel kernel uses immutable shared KV data and writes disjoint
outputs. An independent f64 oracle verifies output accuracy before
measurement. One warm-up is excluded; every measured sample includes query
validation, allocation, computation and thread creation when applicable.

```sh
qore-ai bench-attention 1024 10 1
qore-ai bench-attention 4096 10 4
qore-ai bench-attention 16384 10 4
```

A 16K cache occupies 128 MiB of K/V data for one layer. Reported latency is
for that layer only, not a trained model, end-to-end token throughput,
memory usage of all layers or a GPU comparison.

## End-to-end model harness

Run against an authorized installed or hosted OpenAI-compatible inference
endpoint. Python 3 standard library only; the benchmark does not fetch
weights, run model-generated programs or assume token counts. Example:

```sh
python benchmarks/model_bench.py --endpoint http://127.0.0.1:8080/v1/chat/completions \
  --model my-local-model --compiler ./qore --repeats 5 --concurrency 4 \
  --output results.json
```

Optionally set `QORE_BENCH_API_KEY` in the environment. The tool measures
request wall latency, median/p95, status counts and aggregate completion
tokens/second where the endpoint actually returns token usage. Overall wall
throughput includes local evaluation overhead; request latency excludes it.
No streaming/TTFT metric is claimed. A custom JSONL dataset supports up to
10,000 requests, with task kinds `exact` (expected text) and `qore_check`
(type/ownership-check only; no execution or functional correctness claim).
Bundled tasks are a tiny smoke-test set, not a recognized coding leaderboard.
Use a held-out representative workload for comparing real models, recording
checkpoint, hardware, backend configuration, context and sampling settings.

The test suite validates the harness against a local mock HTTP server; mock
latency is not model latency. A full checkpoint/runtime must be supplied by
the operator for genuine production model measurements. The reference Qore
toy neural model is not compatible with Veyra/Burn checkpoints.


## Quantized K/V decode (Q8)

```sh
qore-ai bench-q8 16384 5 4
```

The same seeded f32 cache and query are used for both implementations.
Q8 stores one signed 8-bit value per component and one f32 scale per
head/position row, separately for keys and values. At dimension 128 the
logical payload is 33/128 of the f32 payload (about 3.88x smaller), excluding
allocator overhead. It decodes directly without reconstructing a full f32
cache. Quantization cost, alternating-order decode timings, median, absolute
error and RMSE versus independent f64 attention are reported. The benchmark
rejects excessive numerical error; its limits apply to this synthetic workload,
not all models. The benchmark temporarily stores both representations for the
comparison and does not measure process peak memory. Q8 may be slower than f32
on a CPU; memory savings are not a latency guarantee. This is not model-weight
quantization or a full-model benchmark.

Both attention formats dispatch to explicit AVX2 kernels when supported on
x86-64, otherwise use the scalar implementation. The selected kernel is
reported in JSON; scalar/AVX2 differential tests exercise non-multiple-of-eight
lengths and the end-to-end f64 oracle checks numerical error.

## Titan CUDA preview

Build the Linux shared library with NVIDIA's installed CUDA toolkit:

```sh
nvcc -O3 -std=c++17 -shared -Xcompiler -fPIC crates/qore_neural/cuda/titan.cu -o libqore_titan.so
qore-ai bench-cuda ./libqore_titan.so 16384 15 0
OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 python benchmarks/titan_cuda.py --library ./libqore_titan.so
QORE_TITAN_TEST_LIBRARY="$PWD/libqore_titan.so" cargo test --locked -p qore_neural actual_gpu_oracle_if_configured
```

The Rust CLI loads an explicitly selected trusted native shared library on
Linux (ABI 1); no silent CPU fallback. CUDA owns the uploaded immutable
K/V buffers and reusable scratch allocations. Two kernels compute stable
per-tile softmax numerators and merge partials across positions. FP32 and
Q8 use the same layout as the CPU kernels. The Python wrapper provides an
independent NumPy f64 oracle, tests odd dimensions, partial tiles, one-token
contexts and extreme scores, and reports both quantization error and
CUDA numerical error. Kernel event timing excludes host transfers; host
round-trip includes query upload, execution, result download and wrapper
overhead. Creation time includes setup/allocation/upload and Q8 preprocessing.

Verified run: [Kaggle notebook, version 1](https://www.kaggle.com/code/qevora/qore-titan-cuda-validation),
NVIDIA Tesla T4 device 0, CUDA 13.0.88, 15 samples per shape, single-threaded
NumPy f32 baseline. [Raw results](../benchmarks/results/titan-t4-20261229.json)
include all six cases, SHA-256 of source files, latencies, KV bytes and errors.

| Context | NumPy CPU f32 median | GPU f32 host round-trip | GPU Q8 host round-trip |
|---:|---:|---:|---:|
| 512 | 0.864 ms | 0.114 ms | 0.115 ms |
| 4096 | 9.055 ms | 0.409 ms | 0.475 ms |
| 16384 | 36.945 ms | 1.437 ms | 1.640 ms |

At 16K, the GPU fp32 round-trip was 25.7x faster than that specific NumPy
CPU baseline; Q8 used 33 MiB instead of 128 MiB for the KV payload, excluding
scratch, CUDA context and allocator overhead. The longest-context Q8
quantization error against the original f64 attention was about 0.0000774.
The extreme-score stress case showed much larger Q8 quantization error
(~0.169), despite correct CUDA math against the dequantized f64 oracle.
Q8 is not universally faster or accurate enough for all models.
This is not a comparison with optimized Rust or PyTorch and does not establish
end-to-end model throughput, model quality, GPU training, or multi-GPU scaling.

### Rust integration benchmark

A separate [hardware notebook](https://www.kaggle.com/code/qevora/qore-titan-rust-integration),
version 1, built pinned commit `380563beb95cf43081825cd905ff75a755f09e7a`,
passed the opt-in Rust GPU oracle test and ran the Rust CLI on the same seeded
Qore inputs on CPU and GPU. [Full raw results](../benchmarks/results/titan-rust-t4-20261229.json)
include hardware, compiler, CPU AVX2 dispatch, 15 samples per workload,
f64 correctness error, and Q8 storage and latency.

| Context | CPU FP32 (1 worker) | CPU FP32 (4 workers) | GPU FP32 round-trip | GPU Q8 round-trip |
|---:|---:|---:|---:|---:|
| 512 | 0.798 ms | 0.627 ms | 0.071 ms | 0.076 ms |
| 4096 | 10.270 ms | 4.852 ms | 0.233 ms | 0.242 ms |
| 16384 | 49.893 ms | 22.529 ms | 1.074 ms | 1.303 ms |

At 16K, FP32 GPU decode took about 21x less time than the four-worker
Qore CPU implementation on this machine. Q8 reduced K/V payload storage
by 74.2%, but its GPU round-trip was slower than FP32. Device 0 is a Tesla
T4; no multi-GPU scaling is claimed. These are single-layer synthetic
decode benchmarks with resident K/V caches, not complete-model throughput.


### Full Genesis checkpoint inference (FP32)

`qore-ai infer-cuda <trusted-library> <checkpoint> <token-ids> [steps] [device]`
uses the actual schema-1 weights trained by Qore. The optional extension to
Titan ABI 1 has its own symbols; older libraries still support attention but
explicitly fail when asked for model inference. The GPU decoder keeps the
weights, intermediate buffers and growing K/V rows resident. Each push
transfers only the token ID as a kernel argument and returns final logits.
Reset invalidates the prefix while retaining allocations.

`qore-ai bench-model-cuda <trusted-library> <checkpoint> <token-ids> [repetitions] [device]`
compares the same checkpoint and supplied IDs with the CPU incremental
decoder. It runs one warmup for each backend, checks every logit against
the CPU baseline (scaled absolute error <= 0.0005), reports top-1 agreement,
alternates measurement order, and reports sample arrays and median/p95 times.
GPU event time omits the logits download and Rust wrapper; upload time is
reported separately. It measures sequential decoding, not parallel prefill
or production serving. The optional GPU regression test
`actual_gpu_model_logits_if_configured` covers odd widths, tile crossings,
trained checkpoints, maximum model size, capacity errors and reset.

This model is a single attention block with learned positions, tanh FFN
and a small vocabulary, not a production LLM. Training and checkpoint
creation are CPU-only. Q8 applies to the separate attention kernel, not
this full-model forward path. No speed advantage is assumed without
measured end-to-end results.

### Real Qwen activations and three-language native workload comparison

The independent `attention_file` Rust example accepts little-endian FP32
Q/K/V buffers in head-major layout. It checks input sizes, computes both
FP32 and Q8 Qore outputs, compares against an independent f64 oracle, and
reports per-call timing samples. The optional `benchmarks/qwen_attention.py`
tool loads real Qwen3 weights through Transformers, captures layer-zero
projected and rotary-embedded Q/K/V, and checks both Qore's last-token
attention output and its projected output against the original PyTorch
model path. It records the exact model revision and tensor dimensions:

```sh
cargo build --locked --release -p qore_neural --example attention_file
python benchmarks/qwen_attention.py --probe target/release/examples/attention_file \
  --output qwen-report.json --contexts 128 512 --workers 4
```

This validates a single attention layer of a real model, not end-to-end Qwen
execution in Qore. Q8 error is measured, not assumed acceptable. Installing
PyTorch, Transformers with Qwen3 support, huggingface_hub and NumPy is required.

For a distinct language comparison, install Blood from its official project
and Rust, then run:

```sh
cargo build --locked --release -p qore
python benchmarks/language_compare.py --qore target/release/qore --output comparison.json
```

Two checked 64-bit integer workloads use independent Python checksum oracles.
Reports include each installed compiler's observed version, first application
build time, output bytes and randomized repeated process wall-time samples.
Compiler installation, inter-language feature differences and language-wide
speed are not inferred from these two small workloads. Failed compiler runs
are reported explicitly, never replaced by another language.

### Archived exploratory runs (2026-12-29)

* [Qore/Rust/Blood CPU comparison](../benchmarks/results/qore-rust-blood-20261229.json):
  Rust was faster on both checked workloads; Blood installation succeeded but its
  required clang executable was unavailable, so no Blood timing was produced.
* [Real Qwen3 layer-0 activation comparison](../benchmarks/results/qwen-real-activations-20261229.json):
  FP32 attention max absolute error below 3e-7 against the reference;
  Q8 has substantially higher error. These are attention-only results.
* [Full checkpoint validator](qwen-inference.md): a separate test for complete
  Qwen3 inference, not a result from the layer-0 test.

Original run: [Kaggle notebook](https://www.kaggle.com/code/qevora/qore-rust-blood-and-real-qwen-benchmarks).

### Blood retry with Clang installed

[Archived report](../benchmarks/results/qore-rust-blood-clang-20261229.json)
and [Kaggle notebook](https://www.kaggle.com/code/qevora/qore-rust-blood-native-retry).
All three compilers built and returned the expected checksums.

| Workload | Qore median ms | Rust median ms | Blood median ms |
|---|---:|---:|---:|
| LCG, 8M | 57.653 | 43.731 | 41.393 |
| GCD, 1.5M | 358.195 | 204.106 | 204.627 |

These are two exploratory integer workloads on one shared CPU VM, not a
claim about language-wide performance. Linker defaults differ across
compilers, so executable file sizes are not an equivalent strip/link test.

### Full Qwen3-0.6B CPU checkpoint validation

[Report](../benchmarks/results/qwen3-0.6b-full-cpu-20261229.json) and
[Kaggle](https://www.kaggle.com/code/qevora/qore-full-qwen3-0-6b-native-cpu-parity).
Two full-vocabulary logit comparisons passed and four greedy continuation
tokens matched PyTorch. CPU prefill was slower than PyTorch in the original
FP32 engine. The optimized native BF16/persistent-worker path is evaluated
separately with the new same-host repeatable benchmark.

### Native BF16 and persistent-worker CPU optimization (2026-12-30)

[Raw report](../benchmarks/results/qwen3-0.6b-native-bf16-cpu-20261230.json),
[Kaggle notebook version 2](https://www.kaggle.com/code/qevora/qore-qwen3-bf16-native-cpu-optimization).
Real Qwen3-0.6B, 4 CPU workers, three randomized fresh-process trials per
native variant and a separate warmed measurement.

| Engine | Parameter bytes | Median prefill (ms) | Median decode (ms, 7 steps) | Decode tokens/s |
|---|---:|---:|---:|---:|
| Legacy Qore FP32 | 2,384,199,680 | 911.23 | 1438.73 | 4.87 |
| Pooled Qore FP32 | 2,384,199,680 | 727.06 | 1234.41 | 5.67 |
| Pooled Qore native BF16 | 1,192,230,912 | 465.04 | 731.85 | 9.56 |
| Pooled Qore native BF16, warmed | 1,192,230,912 | 319.92 | 548.71 | 12.76 |
| PyTorch FP32, warmed | — | 263.78 | 1034.32 | 6.77 |

Eight continuation IDs matched across all variants. Native BF16 storage
and expanded FP32 produced exactly equal full-vocabulary logits for both
tested prompts, and all variants passed the PyTorch parity tolerance.
Native parameter buffers use approximately half the bytes; this is not a
measurement of total RSS. Warmed PyTorch and Qore were measured in separate
blocks, not randomized against each other. These are short-prompt,
single-session measurements on one shared CPU VM, not production throughput.

### Persistent session smoke (2026-12-30)

[Raw report](../benchmarks/results/qwen3-0.6b-persistent-session-20261230.json)
and [Kaggle notebook](https://www.kaggle.com/code/qevora/qore-real-qwen3-persistent-agent-session).
On the real Qwen3-0.6B checkpoint, eight continuation IDs matched one-shot
inference when generated across two independent JSONL requests. An invalid
token append preserved the KV state; reset reproduced the same tokens.
Session startup included model loading (1.532 s in this single run).
This validates local process reuse, not concurrent serving or multi-user
throughput.

### Scalar SSA optimization: before/after on the same CPU VM (2026-12-30)

[Raw samples and exact source commits](../benchmarks/results/qore-ssa-rust-blood-20261230.json)
and [Kaggle notebook](https://www.kaggle.com/code/qevora/qore-hypercompiler-ssa-vs-rust-and-blood).
Nine randomized repetitions per binary; native program startup included.
All four binaries matched the independent checksums and the optimized
compiler passed the notebook's codegen and native language tests.

| Workload | Baseline Qore ms | SSA Qore ms | Rust ms | Blood ms |
|---|---:|---:|---:|---:|
| LCG, 8M | 60.012 | 51.455 | 45.448 | 43.001 |
| GCD, 1.5M | 372.501 | 321.213 | 212.178 | 212.771 |

Qore latency decreased by 14.3% and 13.8%, respectively. Rust and Blood
remain faster on both measured workloads. This is not a general language
ranking. Scalar locals proven nonescaping and initialized are represented
as SSA variables; addressable locals retain stack storage and checked
arithmetic is unchanged. Inspect the same analysis without code generation:

    qore optimize-report examples/tour.qore

The JSON report counts promoted and retained slots, per function and in total.
It is an analysis report, not a timing prediction.

### Low-latency native builds and guarded division

Qore's x86-64 backend can use 32-bit unsigned division and remainder after
a runtime proof that both original signed operands are nonnegative and
fit in u32. Zero and signed overflow traps are preserved, wide and negative
operands use the original signed path, and literal divisors remain on the
backend's normal path. The application-build fast path embeds a
host-built C runtime object for x86-64 GNU/Linux; Windows, cross-builds,
custom `QORE_CC` wrappers and `QORE_RUNTIME_SOURCE` use C source, and
a failed embedded-object link retries from source. No writable shared
runtime cache is trusted. Benchmark results are evaluated separately.

For functional assessment by humans and AI models, see
[the reproducible coding trial](coding-trial.md).

#### Measured low-latency results (2026-12-30)

[Kaggle notebook](https://www.kaggle.com/code/qevora/qore-low-latency-native-compiler),
[three-way raw results](../benchmarks/results/qore-low-latency-rust-blood-20261230.json),
[paired build samples](../benchmarks/results/qore-low-latency-build-20261230.json).
Nine randomized fresh process builds of a trivial program (compiler already built)
on the same Kaggle CPU VM:

| Variant | Median build ms |
|---|---:|
| Baseline Qore | 184.402 |
| Candidate Qore, embedded runtime | 32.575 |
| Candidate Qore, forced C source | 184.192 |

82.3% lower median application-build latency, not compiler installation time.
The forced-source control identifies the runtime-object elimination as the
main build win. All produced the expected output.

| Workload | Qore baseline runtime ms | Candidate Qore runtime ms | Rust runtime ms | Blood runtime ms |
|---|---:|---:|---:|---:|
| LCG | 52.148 | 51.949 | 46.677 | 43.900 |
| GCD | 226.622 | 226.414 | 213.206 | 213.985 |

First application build times on LCG were 34.753 ms candidate Qore,
97.392 ms Rust and 1365.176 ms Blood; on GCD 36.394, 100.855 and
673.737 ms respectively. These are single application-build observations,
not independently repeated Rust/Blood build medians. Runtime changed very
little on this VM; the older notebook used another VM, so do not infer
speedup by comparing medians across notebooks.

[Independent workspace VM comparison using verified CI artifacts](../benchmarks/results/qore-low-latency-local-20261230.json):
nine randomized repetitions per variant, including a wide signed regression
workload and forced-source control.

| Workload | Baseline Qore ms | Candidate Qore ms |
|---|---:|---:|
| Hello build | 458.037 | 100.043 |
| Hello build, candidate forced source | — | 455.710 |
| LCG | 74.614 | 78.189 |
| GCD | 189.903 | 144.034 |
| Wide signed remainder | 33.769 | 23.093 |

LCG was 4.8% slower in the workspace run. GCD and wide signed remainder
were faster there, but CPU environments differ. All checksums matched.
The data does not establish a universal runtime speed advantage.

Reproduce the artifact comparison with:

    python benchmarks/latency_compare.py --baseline /path/to/old/qore --candidate /path/to/new/qore --baseline-commit OLD_SHA --candidate-commit NEW_SHA --output latency.json

The [CI functional coding trial](../benchmarks/results/qore-coding-trial-reference-20261230.json)
passed all 6 tasks and all 230 cases with known reference submissions.
This demonstrates the evaluator and compiler work together, not a score
for a human, Claude, Veyra, or any other model.

#### Mersenne remainder native optimization (2026-12-30)

Paired, randomized runs using verified Linux CI binaries, baseline
`4b26afc88e456fef68cf7e409a552e82427120bc`, candidate
`4a05657a642fc9e1d687f22a57eda19d35b2fd1e`. All build outputs and
runtime checksums matched independent references. Both runs used the
same shared Intel Xeon Platinum 8370C workspace VM.

| Workload | First baseline ms (9) | First candidate ms (9) | Repeat baseline ms (15) | Repeat candidate ms (15) |
|---|---:|---:|---:|---:|
| Hello build | 52.282 | 71.354 | 50.696 | 54.717 |
| LCG | 78.321 | 74.838 | 85.363 | 80.502 |
| GCD | 257.996 | 196.506 | 196.389 | 210.190 |
| Wide signed remainder | 28.693 | 28.944 | 27.951 | 28.016 |

LCG median latency decreased 4.4% and 5.7%; the GCD results conflict,
wide signed remainder was nearly unchanged, and build latency increased.
The shared VM is noisy; neither universal speedup nor statistical
significance is established. The narrow native lowering avoids integer
remainder division for the applicable literal divisors and preserves
signed semantics, including the minimum i64 value.

Raw data: [first run](../benchmarks/results/qore-mersenne-local-first-20261230.json),
[repeat](../benchmarks/results/qore-mersenne-local-repeat-20261230.json).
The [Kaggle three-language rerun](https://www.kaggle.com/code/qevora/qore-mersenne-native-performance)
completed with nine repetitions, all checksums matched, and no workload errors.
Same-VM median native runtime (ms):

| Workload | Qore baseline | Qore candidate | Rust | Blood |
|---|---:|---:|---:|---:|
| LCG | 47.504 | 47.658 | 46.271 | 43.914 |
| GCD | 228.757 | 227.588 | 215.107 | 215.465 |

The candidate did not beat Rust or Blood on these runtime workloads, and
its LCG runtime was nearly unchanged from the baseline. Single application
build observations were 34.275/33.815 ms for Qore, 99.154/106.576 ms for
Rust and 1297.055/674.557 ms for Blood (LCG/GCD). These are not repeated
build medians. [Raw report](../benchmarks/results/qore-mersenne-rust-blood-20261230.json).

### Inline list access and small-function inlining (2026-12-30)

List reads, writes, pushes and pops compile to direct memory access instead of
C runtime calls; only growth calls the runtime. `vec[bool]` stores one byte per
element instead of eight. Short text appends avoid a division and a `memcpy`
call. Functions of up to 60 instructions are inlined, at most two levels deep.
All bounds, overflow and empty-pop checks remain.

Medians of nine interleaved runs on one shared 4-core cloud VM. Rust uses `-O`
with overflow checks on, and all outputs matched:

| Workload | Qore before | Qore now | Rust | Qore / Rust |
|---|---:|---:|---:|---:|
| fib: recursive calls | 818.6 ms | 408.2 ms | 523.9 ms | 0.78 |
| sieve: 20M-element `vec[bool]` | 735.8 ms | 314.8 ms | 285.5 ms | 1.10 |
| text: 20M two-byte appends | 125.9 ms | 84.0 ms | 63.7 ms | 1.32 |
| sort: heapsort of 2M integers | 1247.0 ms | 718.7 ms | 496.5 ms | 1.45 |

Qore is ahead on one workload and behind on three. Four small programs are not
a language ranking. [Raw report](../benchmarks/results/qore-inline-heap-20261230.json).
Reproduce with:

    python benchmarks/native_compare.py --qore target/release/qore

### Release builds (2026-12-30)

`--release` translates the whole program and its runtime to C and optimizes them
together with clang, or GCC if clang is missing. Every overflow, division,
bounds and range check stays, unless the compiler proves that it cannot fail:

- A function that never resizes a borrowed list reads its length and address once.
- Lists cannot exceed 256 MiB, so arithmetic on an index that passed its bounds
  check often needs no overflow check.
- Small recursive functions are expanded up to three levels deep.
- A list that stays inside one function keeps its length and address in registers.
- Numbers are written into text without `printf`. This helps normal builds too.

`--native` also uses every feature of this machine's processor, so the program may
not start on an older one. `qore run --release` on a file does this by itself, because
the program runs right here. Results do not change.

Medians of eleven interleaved runs on one shared 4-core cloud VM, clang 18.1.3
and rustc 1.100.1. "Rust, checked" makes the same overflow checks as Qore.
"Rust" is its release default, where overflow goes unnoticed. Below 1.00 means
that Qore was faster. All outputs matched.

| Workload | Qore | Qore `--release` | Rust, checked | Rust | vs checked | vs Rust |
|---|---:|---:|---:|---:|---:|---:|
| fib: recursive calls | 239.0 ms | 185.1 ms | 299.8 ms | 188.1 ms | 0.62 | 0.98 |
| gcd: 5M greatest common divisors | 376.4 ms | 341.0 ms | 342.4 ms | 343.3 ms | 1.00 | 0.99 |
| matrix: 700 by 700 `float` matrix product | 666.9 ms | 136.5 ms | 350.8 ms | 120.2 ms | 0.39 | 1.14 |
| nbody: 5M steps of five bodies | 396.7 ms | 209.7 ms | 208.9 ms | 208.3 ms | 1.00 | 1.01 |
| report: text with 6M numbers written in it | 85.7 ms | 57.9 ms | 154.2 ms | 153.7 ms | 0.38 | 0.38 |
| sieve: 20M-element `vec[bool]` | 288.4 ms | 232.1 ms | 236.1 ms | 218.3 ms | 0.98 | 1.06 |
| sort: heapsort of 2M integers | 639.0 ms | 472.7 ms | 486.8 ms | 468.1 ms | 0.97 | 1.01 |
| text: 20M two-byte appends | 76.0 ms | 24.4 ms | 62.2 ms | 61.9 ms | 0.39 | 0.39 |

Differences under about 5% are within the noise of this machine. Building took
30 ms on average, 268 ms with `--release`, and 187 ms for `rustc -O`. These are eight small
programs, not a language ranking. These times are from before the changes that the
next section measures.
[Raw report](../benchmarks/results/qore-release-native-20261230.json).

Both kinds of build give the same output and the same panics. The exception is a
program that recurses without end: it runs out of stack in a normal build, while
a release build may turn the calls into a loop.

GCC (`QORE_CC=gcc`) notices that `fib` repeats its own work and finishes it in
about 2 ms, but it is slower than clang on `matrix` and `nbody`.

### Qore, Rust and Blood (2026-12-30)

Twelve programs, written the same way in Qore, Rust and Blood 0.0.28, on a Kaggle
CPU notebook: Xeon at 2.20 GHz, 4 CPUs, clang 18.1.3, rustc 1.101.0. Medians of eleven
interleaved runs. Blood's default needs a processor with AVX2, as `--native` does
here, so those two are compared. `--release` and Blood's generic build run on any
x86-64 processor. "Rust" is its release default, which skips the overflow checks
that Qore and Blood make. Below 1.00 means that Qore was faster. All results matched.

| Workload | `--release` | `--native` | Blood | Blood, generic | Rust | Rust, checked | native vs Blood | native vs Rust |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| collatz: longest sequence below 2M | 465.5 ms | 481.8 ms | 817.4 ms | 869.0 ms | 345.7 ms | 969.3 ms | 0.59 | 1.39 |
| escape: Mandelbrot step counts | 271.0 ms | 268.6 ms | 261.1 ms | 262.1 ms | 264.6 ms | 273.1 ms | 1.03 | 1.02 |
| fib: recursive calls | 180.5 ms | 173.3 ms | 368.3 ms | 368.9 ms | 280.7 ms | 369.0 ms | 0.47 | 0.62 |
| gcd: 5M greatest common divisors | 759.1 ms | 762.0 ms | 764.3 ms | 757.5 ms | 764.2 ms | 764.4 ms | 1.00 | 1.00 |
| heat: 400 steps on a 600 by 600 grid | 139.4 ms | 114.5 ms | 120.4 ms | 149.9 ms | 181.9 ms | 181.7 ms | 0.95 | 0.63 |
| lcs: longest common subsequence of 12,000 items | 713.8 ms | 716.9 ms | 698.0 ms | 671.2 ms | 847.4 ms | 656.0 ms | 1.03 | 0.85 |
| matrix: 700 by 700 `float` matrix product | 158.3 ms | 134.2 ms | 136.4 ms | 194.3 ms | 167.7 ms | 685.0 ms | 0.98 | 0.80 |
| nbody: 5M steps of five bodies | 282.9 ms | 263.8 ms | 268.8 ms | 278.5 ms | 262.8 ms | 263.4 ms | 0.98 | 1.00 |
| report: text with 6M numbers written in it | 102.4 ms | 103.9 ms | 216.5 ms | 184.4 ms | 296.6 ms | 289.7 ms | 0.48 | 0.35 |
| sieve: 20M-element `vec[bool]` | 195.0 ms | 168.6 ms | 237.8 ms | 240.4 ms | 258.3 ms | 276.0 ms | 0.71 | 0.65 |
| sort: heapsort of 2M integers | 466.3 ms | 445.3 ms | 537.1 ms | 533.7 ms | 493.4 ms | 604.9 ms | 0.83 | 0.90 |
| text: 20M two-byte appends | 31.9 ms | 33.6 ms | 96.3 ms | 118.2 ms | 116.4 ms | 119.0 ms | 0.35 | 0.29 |

Counting anything within 5% as a tie, Qore was faster than Blood on six and tied on
six. It was faster than Rust on eight, tied on three, and 39% slower on `collatz`,
where Rust saves the most by not checking for overflow.

Keep in mind:

- The compiler was improved with these programs in view. The last four to be added,
  `collatz`, `escape`, `heat` and `lcs`, were written as a fresh test. At first `heat`
  took over four times as long as Rust on another machine, and `collatz` took 2.5
  times as long here. Both led to general improvements. Other programs may still hit
  cases like these.
- The Blood versions were written by a newcomer to Blood.
- Rust can also be built for one processor; the raw report has those times.

What made the difference since the [first race](../benchmarks/results/qore-rust-blood-kaggle-20261230.json),
which Qore lost to Blood on `sieve`:

- Loops over lists test their bounds and counters once, before they start, and keep
  every check if that test fails.
- Lists of 2 MiB and more use huge memory pages and grow without copying.
- A choice between two small results no longer needs a branch.

[Raw report](../benchmarks/results/qore-rust-blood-kaggle-12-20261230.json).
Reproduce with Blood on the path:

    python benchmarks/native_compare.py --qore target/release/qore --blood blood
