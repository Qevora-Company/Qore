# Qore

**The Next Core of Computing.** A compiled programming language by Qevora.

Qore 0.1.0 is an early compiler: it builds small native programs through
[Cranelift](https://cranelift.dev/). It is not production ready, and it has not
been benchmarked against other languages.

```qore
fn main() {
    print("Hello from Qore!")
}
```

## Build and run

Requirements: a current stable Rust toolchain, and a C compiler for linking
(`cc` on Linux; `clang` or `gcc` on Windows, or set `QORE_CC`).

```sh
cargo build --locked --release
./target/release/qore new hello-project
./target/release/qore run hello-project/main.qore
./target/release/qore run examples/hello.qore
./target/release/qorec examples/tour.qore -o tour && ./tour
```

`qore build | run | check <file.qore>`; `qorec --help` lists the emit options.
The compiler needs no network or AI service. Native build and object output are
staged before publication, and loaded source files cannot be used as output
paths. An existing artifact stays intact if a build fails.

Pre-alpha Windows and Linux packages are produced by the CI workflow after
platform tests and a packaged-toolchain smoke test. Download the matching
artifact from [Actions](https://github.com/Qevora-Company/Qore/actions).
Rust is not required to run the packaged compiler, but a local C toolchain
is still needed to link executables. They are CI artifacts, not stable releases.

## What works

Functions, recursion, constants, `let`/`var`, checked arithmetic, `if`, `while`,
`loop`, `for`, exhaustive `match`, structs, enums with payloads, fixed arrays,
string literals, modules, `?` error propagation, move checking, `&`/`&mut`
parameters, and JSON diagnostics, AST, HIR, IR and a semantic function graph.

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
token counts or inference benchmarks. Incremental compilation, full dependency
analysis and AI inference acceleration remain future work.

## Documentation

* [Language specification](docs/spec/language.md), including current limits
* [Grammar](docs/spec/grammar.ebnf)
* [Compiler interfaces](docs/spec/compiler-interface.md)
* [Development roadmap and release gates](docs/roadmap.md)

## Layout

| Crate | Role |
|---|---|
| `qore_diag` | spans and diagnostics |
| `qore_syntax` | lexer, parser, AST |
| `qore_sema` | names, types, ownership |
| `qore_ir` | intermediate representation and lowering |
| `qore_codegen` | backend trait, Cranelift, C runtime |
| `qorec`, `qore` | compiler driver and CLI |

## Testing

```sh
cargo test                     # unit, native, panic, compile-fail, mutation tests
QORE_FUZZ_ITERATIONS=200000 cargo test --release -p qorec --test robustness
cargo clippy --all-targets -- -D warnings
cargo deny check
```

## License

MIT. Dependencies keep their own licenses; see `deny.toml`.
