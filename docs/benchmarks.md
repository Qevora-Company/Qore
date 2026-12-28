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
