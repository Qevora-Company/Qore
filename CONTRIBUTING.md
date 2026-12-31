# Contributing to Qore

Qore is a pre-alpha native language and AI-oriented toolchain. Contributions
should preserve checked arithmetic, memory safety and reproducibility.
Please open an issue describing the use case, expected behavior and a small
reproduction before proposing a large language or runtime change.

## Build and test

Install a supported Rust toolchain and a native C linker/compiler. From a checkout:

```sh
cargo build --locked --release -p qore -p qorec -p qore_neural
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
python -m unittest discover -s benchmarks
python -m unittest discover -s tools
```

Compiler changes must add valid-program, compile-fail or runtime-panic
regressions as appropriate. Optimization changes must preserve exit codes,
observable output and checked trap behavior. Prefer bounded algorithms and
test malformed inputs, ownership and control-flow joins.

For benchmark contributions use pinned commits, same workload semantics,
hardware, compiler options and independent output checks. Include raw runs,
not just a best result. Clearly distinguish inference-kernel, full-model and
language-runtime performance.

Submit focused pull requests against the current development branch. Do not
commit credentials, proprietary weights, large datasets, generated binaries
or secrets. The maintainer controls stable releases and tags.

See [language specification](docs/spec/language.md),
[engineering roadmap](docs/roadmap.md), [editor preview](docs/editor.md) and
[release requirements](docs/public-release.md).
