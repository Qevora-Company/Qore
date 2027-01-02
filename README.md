<div align="center">
  <img src="logo.jpg" alt="Qore by Qevora" width="220" />
  <h1>Qore</h1>
  <p><strong>The Next Core of Computing.</strong></p>
  <p>Human-friendly. Agent-native. Hardware-aware.</p>
  <p><strong>By Qevora · Version 1.1.0</strong></p>
</div>

A compiled programming language by Qevora.

It builds small native programs through [Cranelift](https://cranelift.dev/), or through C
for release builds, and it has a web server built in. Version 1.0 is new: it has
not been used in production yet. [What 1.0 has and lacks](CHANGELOG.md).

```qore
struct Player { name: str, wins: int, games: int }

impl Player {
    fn rate(&self) -> float { 100.0 * float(self.wins) / float(self.games) }
}

fn main() {
    var players: vec[Player] = [Player { name: "Ada", wins: 3, games: 4 }]
    players.push(Player { name: "Grace", wins: 1, games: 2 })
    for p in players { print("{p.name} won {p.rate():.1}%") }
}

test "half the games won" {
    assert(Player { name: "Ada", wins: 1, games: 2 }.rate() == 50.0)
}
```

## Qore Studio

![Qore Studio with a website, its code and its live preview](docs/studio.png)

An editor for Qore, written in Qore. It makes programs, websites and APIs, shows a
website while you edit it, and works with your repositories on GitHub. Veyra watches
for errors, and asks before it runs the fixer or changes a file.

On Windows, `qore-setup.exe` from the [releases](https://github.com/Qevora-Company/Qore/releases)
installs it with the language, a C compiler and Git, in a folder of your choice.
[Guide to Qore Studio](docs/studio.md)

## Websites and APIs

```qore
fn main() {
    web::listen(8080)
    while web::next() {
        if web::get("/") {
            web::html("<h1>Hello!</h1>")
        } else if web::get("/api/square/:n") {
            let n = web::param("n").to_int(0)
            web::json(json { n: n, square: n * n })
        } else if web::opened("/chat") {
            web::reply("Welcome")
        } else if web::message("/chat") {
            web::broadcast("/chat", web::body())
        }
    }
}
```

That is a whole server: pages, a JSON API and a realtime chat, in one executable of
about 100 KB that needs nothing installed. `qore new` starts you with a choice of four
projects: a program, a website, an API or an AI agent. [Guide](docs/web.md), [library](docs/library.md)
and [the race against C#, Rust and Blood](docs/benchmarks.md#web-servers-2026-12-31).

## AI inside

```qore
fn main() {
    ai::tool("price", "The price of a product in dollars", "product: str")
    ai::say("What does tea cost?")
    while ai::next() {
        if ai::wants("price") { ai::give(if ai::input().json_get("product") == "tea" { "4" } else { "unknown" }) }
    }
    print(ai::answer())
}
```

That is an agent: an AI that uses functions of your program, and only those. It works
with a free model on your own computer, with Veyra, or with any server that has the
common `/chat/completions` interface. `ai::teach` and `ai::guess` learn from examples
with no model, key or internet at all. [Guide](docs/ai.md)

## Games and WebAssembly

`qore build examples/stars.qore --wasm` makes one page with a game in it that runs in any
current browser. It needs Clang from LLVM. [Guide](docs/games.md)

## Build and run

Requirements: a current stable Rust toolchain, and a C compiler for linking
(`cc` on Linux; `clang` or `gcc` on Windows, or set `QORE_CC`).
Native x86-64 GNU/Linux builds can reuse an embedded runtime object; set
`QORE_RUNTIME_SOURCE=1` to force the C source path.
See the [human and AI coding trial](docs/coding-trial.md) for functional evaluation.
The [paired native-build benchmark](benchmarks/results/qore-low-latency-build-20261230.json)
measured 32.57 ms versus 184.40 ms baseline on one CPU VM (9 repetitions);
[three-way results](benchmarks/results/qore-low-latency-rust-blood-20261230.json)
show Rust and Blood still ahead in the tested runtime workloads.
Newer [release builds](docs/benchmarks.md#qore-rust-blood-and-c-2026-12-31) change that. On
twelve small programs, Qore was faster than Blood on nine and tied on three, faster than
C# on eleven and tied on one, and faster than Rust's default on seven, tied on four and
8% slower on one. Its web server answered the most requests in all eight cases.
A [newer race](docs/benchmarks.md#qore-and-rust-with-lists-inside-lists-2027-01-01) against
Rust adds three programs with lists and text inside structs: of fifteen, Qore was faster
on eight, tied on six and 12% slower on one.

`qore run` and `qore build` compile in a fraction of a second. Add `--release` for the
fastest program: it goes through the C compiler's optimizer, and drops a safety check
only where it cannot fail in practice.
`qore build --native` also uses everything this machine's processor offers.

```sh
cargo build --locked --release
./target/release/qore new hello-project          # asks: program, website, api or agent
./target/release/qore run hello-project
./target/release/qore new my-api --api && ./target/release/qore run my-api
./target/release/qore run examples/hello.qore
./target/release/qore run --release examples/video/mandelbrot.qore
./target/release/qorec examples/tour.qore -o tour && ./tour
```

`qore build | run | check | test | fix <file.qore>`; `qorec --help` lists the emit options.
Project directories now support [offline locked packages and a bundled standard library](docs/packages.md).
For optional real-model CUDA integration via PyTorch/PEFT see [GPU backend](docs/gpu-backend.md).
The native compiler needs no network or AI service. Native build and object output are
staged before publication, and loaded source files cannot be used as output
paths. An existing artifact stays intact if a build fails.

Or download Qore for Linux or Windows from
[Releases](https://github.com/Qevora-Company/Qore/releases) and unpack it; `qore` is at
the top. Each package passed the platform tests and a smoke test of its own. It does not
need Rust, but it does need a C compiler to link programs, as above.

## Errors that repair themselves

```text
error[E0219]: cannot assign to immutable `count`
  --> main.qore:14:5
     |
  14 |     count += 1
     |     ^^^^^
     = help: declare it with `var` to allow changes (`qore fix` can do this)
```

`qore fix main.qore` applies every suggestion the compiler is sure of, and
`--guess` adds likely spellings of unknown names. With `--message-format json`,
each error carries its exact edits, so an agent can apply them without asking a
model. `qore test main.qore --affected-by Player` runs only the tests that reach
the thing you changed. Try both on the [demo programs](examples/video/README.md).

## What works

Closures and functions as values, tasks that run at the same time, methods, text with values inside, lists of structs, generic functions that need
no written types, built-in tests, functions, recursion, constants, `let`/`var`, checked arithmetic, `if`, `while`,
`loop`, `for`, exhaustive `match`, structs, enums with payloads, fixed arrays,
string literals, modules, `?` error propagation, move checking, `&`/`&mut`
parameters, generic functions, structs and enums with native monomorphization, and JSON diagnostics, AST, HIR, IR and a semantic call/type dependency graph.

The scoped heap preview supports typed growable vectors and mutable UTF-8
text, automatic lexical cleanup and explicit cloning. Run
`qore run examples/heap.qore` for a native demonstration. Owners may be borrowed, transferred across function calls and returned by
value, and structs, enums, arrays and other lists can hold them. Run
`qore run examples/heap_transfer.qore` to exercise ownership transfer and
early-exit cleanup.

## AI-assisted development (Synapse foundation)

Qore can expose resolved function signatures and call dependencies directly
from the compiler, without sending function bodies to an AI model:

```sh
qore inspect examples/tour.qore
qore impact examples/tour.qore --symbol digit
qorec examples/tour.qore --emit graph
qore search examples/tour.qore --query digit
qore context examples/tour.qore --symbol digit --budget-bytes 2048
qore profile examples/tour.qore --iterations 3
```

Use the JSON for focused code context and conservative call-based change
analysis. The tools work offline with any model or without AI. This is an
initial foundation for Veyra and agent tooling. Context output has a strict
UTF-8 byte budget; source bodies are opt-in with `--source`. Profiling reports
actual compiler stage timings and graph/HIR JSON sizes. These are not model
token counts or inference benchmarks. Full dependency analysis and function-level incremental compilation remain future work.

## Persistent compiler sessions (Omega)

`qore session examples/tour.qore` accepts newline-delimited JSON over stdin.
For example, send `{"id":1,"op":"check"}`, followed by
`{"id":2,"op":"context","symbol":"digit","budget_bytes":2048}`.
Unchanged source snapshots reuse the parsed program, checked HIR, function
graph and, on `verify`, the emitted native object. Every request checks exact
source contents and canonical file identities; an invalid edit cannot return
a previously valid snapshot. After a file edit, unchanged file ASTs can be reused while the entire program
is checked again. This is process-local file-level incremental parsing, not
function-level incremental type checking or code generation. The `qore_client` Rust crate provides a subprocess
client for models and agents; it never executes model-generated shell commands.
`qore verify` checks a program and emits a native object in memory, not a formal
proof. See the [protocol](docs/spec/compiler-interface.md).

## Experimental neural engine

`qore-ai` is an independent CPU reference implementation of next-token learning:
learned token and positional embeddings, causal self-attention, residual
feed-forward layers, exact backpropagation, AdamW, and incremental KV caching.

```sh
qore-ai train examples/neural-toy.json toy-checkpoint.json 200
qore-ai infer toy-checkpoint.json 0,1,2 3
qore-ai bench toy-checkpoint.json 0,1,2,3,0
```

The toy dataset uses integer token IDs, not natural language. Training reports
separate training and validation loss, shuffles examples reproducibly each epoch,
and accepts an optional learning rate after the step count (default 0.003); the benchmark compares cached and
uncached logits and reports timings. The optional Q8 K/V cache stores signed int8 rows with per-row scales and
performs direct quantized grouped-query attention with runtime-detected AVX2
and portable scalar fallback. Titan also supports an opt-in native CUDA
grouped-query decode kernel and full FP32 inference extension for the small
Genesis checkpoint model. Training remains CPU-only; no production language
model or Veyra checkpoint compatibility is claimed.

## Bounded property verification and systems operators

```sh
qore prove examples/properties.qore --symbol parity --min -128 --max 127
qore prove examples/properties.qore --symbol triangular --min 0 --max 32
qore prove examples/properties.qore --symbol xor_identity --all-bits
qore prove examples/properties.qore --symbol checked_increment --symbolic
```

The verifier exhaustively checks a finite domain of int/bool arguments using
the checked lowered IR. It returns a proof, counterexample, or an explicit
unknown if a safety/resource/feature limit is reached. This is not a proof
of the whole compiler. The all-bits mode also proves supported bitwise
equalities over every 64-bit input using independent bit-position truth tables.
The symbolic mode uses reduced ordered binary decision diagrams (ROBDDs) to
prove supported checked arithmetic, signed comparisons, bitwise and shift
expressions, boolean short-circuiting, branches and assertions across every
64-bit input. Any counterexample is independently replayed in the lowered IR;
unsupported syntax and resource exhaustion return unknown.
Qore now supports native bitwise operations, signed
checked-count shifts, compound bitwise assignments, and radix literals.

## Titan CUDA accelerator preview

Linux with an NVIDIA GPU and CUDA toolkit can build the native accelerator
and invoke it through the ordinary Qore Rust CLI, without making CUDA a
dependency of the default compiler or CPU runtime:

```sh
nvcc -O3 -std=c++17 -shared -Xcompiler -fPIC crates/qore_neural/cuda/titan.cu -o libqore_titan.so
cargo build --locked --release -p qore_neural
./target/release/qore-ai bench-cuda ./libqore_titan.so 16384 15 0
```

Load only a trusted library built from the supplied source. Cache upload,
host round-trip and CUDA-event kernel timings are separate. Qore's first
[Kaggle GPU run](https://www.kaggle.com/code/qevora/qore-titan-cuda-validation)
validated six shapes on a Tesla T4; see the [raw measured results](benchmarks/results/titan-t4-20261229.json).
A [second Kaggle run](https://www.kaggle.com/code/qevora/qore-titan-rust-integration)
verified the Rust CLI on hardware, with identical synthetic inputs on CPU
and GPU; [raw results](benchmarks/results/titan-rust-t4-20261229.json).
These measured results are a single decode-layer experiment, not a complete model benchmark.

The optional Genesis inference extension uploads a schema-1 checkpoint once,
keeps its full weights and growing KV cache on GPU, and executes embedding,
Q/K/V projection, attention, output projection, residual FFN and vocabulary
projection on the device. It is FP32 only and bounded by the current research
model configuration (up to 512 vocabulary IDs, width 128, context 256).

```sh
./target/release/qore-ai train examples/neural-toy.json toy.json 200
./target/release/qore-ai infer-cuda ./libqore_titan.so toy.json 0,1,2 3 0
./target/release/qore-ai bench-model-cuda ./libqore_titan.so toy.json 0,1,2,3 10 0
```

The full-model command reports CPU cached versus GPU end-to-end token latency,
all-logit numerical agreement and GPU-event timing. It is not an LLM-scale
benchmark; only the toy model's inference is implemented on CUDA.

## Model benchmarking

The CPU grouped-query decode kernel supports realistic LLM layer dimensions
and context lengths up to 16K, with an independent f64 correctness oracle.
`qore-ai bench-attention 16384 5 4` measures a synthetic single-layer workload.
`qore-ai bench-q8 16384 5 4` compares actual CPU f32 and Q8 storage, latency
and numerical error against an f64 oracle on identical synthetic data. The Python benchmark harness runs against an operator-selected real model
endpoint and reports measured latency, token usage when supplied, and
compile-only/exact-task accuracy. See [benchmark documentation](docs/benchmarks.md).

## Documentation

* [Qore Studio](docs/studio.md)
* [Websites and APIs](docs/web.md) and the [library](docs/library.md)
* [AI](docs/ai.md), and [games and WebAssembly](docs/games.md)
* [Language specification](docs/spec/language.md), including current limits
* [Grammar](docs/spec/grammar.ebnf)
* [Compiler interfaces](docs/spec/compiler-interface.md)
* [Long-term vision](docs/vision.md)
* [Development roadmap and release gates](docs/roadmap.md)
* [Public release checklist](docs/public-release.md)
* [Editor language server preview](docs/editor.md)
* [Public launch plan](docs/launch-plan.md)
* [Contributing](CONTRIBUTING.md) and [security reporting](SECURITY.md)

## Layout

| Crate | Role |
|---|---|
| `qore_diag` | spans and diagnostics |
| `qore_syntax` | lexer, parser, AST |
| `qore_sema` | names, types, ownership |
| `qore_ir` | intermediate representation and lowering |
| `qore_codegen` | backend trait, Cranelift, C output for release builds, C runtime |
| `qorec`, `qore` | compiler driver and CLI |
| `studio/` | Qore Studio: `*.qore` is the program, `public/` its window, `editor/` the text editor in it |
| `qore_client` | local persistent compiler protocol client |
| `qore_neural` | experimental neural engine, optional CUDA attention and Genesis inference, `qore-ai` CLI |

## Testing

```sh
cargo test                     # unit, native, panic, compile-fail, mutation tests
QORE_FUZZ_ITERATIONS=200000 cargo test --release -p qorec --test robustness
cargo clippy --all-targets -- -D warnings
cargo deny check
```

## License

MIT. Copyright © 2026–2027 Qevora (QevoraAI / Qevora-Company), for its original contributions. See [COPYRIGHT.md](COPYRIGHT.md) and [LICENSE](LICENSE). Dependencies keep their own licenses; see `deny.toml`.

### Native Qwen3 checkpoint inference

The experimental dense Qwen3 CPU decoder loads real local BF16/F32
Safetensors checkpoints and runs complete transformer inference, with
persistent KV caches, lossless native BF16 matrix storage, reusable CPU
worker threads and AVX2/scalar matrix-vector kernels.
A persistent local JSONL inference session lets applications reuse weights
and KV state across requests ([verified real checkpoint test](benchmarks/results/qwen3-0.6b-persistent-session-20261230.json)). See [supported model scope and validation instructions](docs/qwen-inference.md).
The [full Qwen3-0.6B CPU report](benchmarks/results/qwen3-0.6b-full-cpu-20261229.json)
records real checkpoint parity with PyTorch. The [native BF16 CPU optimization report](benchmarks/results/qwen3-0.6b-native-bf16-cpu-20261230.json)
measured 1.97x faster decode versus previous Qore and about half the
parameter-buffer memory, with exact native/expanded logit parity on two prompts. This is not a claim of
production-scale speed or GPU Qwen3 support.
