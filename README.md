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
cargo build --release
./target/release/qore run examples/hello.qore
./target/release/qorec examples/tour.qore -o tour && ./tour
```

`qore build | run | check <file.qore>`; `qorec --help` lists the emit options.
The compiler needs no network or AI service.

## What works

Functions, recursion, constants, `let`/`var`, checked arithmetic, `if`, `while`,
`loop`, `for`, exhaustive `match`, structs, enums with payloads, fixed arrays,
string literals, modules, `?` error propagation, move checking, `&`/`&mut`
parameters, and JSON diagnostics, AST, HIR and IR.

## Documentation

* [Language specification](docs/spec/language.md), including current limits
* [Grammar](docs/spec/grammar.ebnf)
* [Compiler interfaces](docs/spec/compiler-interface.md)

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
