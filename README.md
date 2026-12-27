<div align="center">
  <img src="assets/logo.jpg" alt="Qore by Qevora" width="220" />
  <h1>Qore</h1>
  <p><strong>The Next Core of Computing.</strong></p>
  <p>Human-friendly. Agent-native. Hardware-aware.</p>
  <p><strong>By Qevora · Pre-alpha · Target version 0.1.0</strong></p>
</div>

## Vision

Qore is a proposed general-purpose compiled programming language designed for humans, AI models and autonomous coding agents. It aims to combine native performance, memory safety, expressive syntax, fast incremental feedback and verifiable software development. Qore is intended to remain usable offline without AI or paid APIs.

Qore draws inspiration from Rust, Blood, Rattle, Zig, Python and Mojo. It is an independent language project, not a claim of compatibility with or superiority over those languages.

## Project status

**Pre-alpha planning.** The features and examples below are design targets, not implemented capabilities. No performance or security guarantees have been established. The first milestone is a tested compiler producing native executables.

## Design principles

- Native execution with predictable resource use and no mandatory garbage collector.
- Explicit ownership and borrowing, with inference where sound.
- Static typing, useful diagnostics, deterministic builds and incremental compilation.
- Machine-readable compiler feedback and semantic project context for AI tools.
- Capability-based security and optional contract verification.
- Hardware-aware computation and interoperable libraries.
- Measured performance, reproducible tests and honest feature reporting.

## Proposed syntax

```rust
fn main() {
    let name = "Qore";
    print("Hello, {name}!");
}
```

```rust
fn divide(a: f64, b: f64) -> f64
    requires b != 0.0
{
    return a / b;
}
```

These examples are illustrative; the language specification will determine final syntax and semantics.

## Architecture

```mermaid
flowchart TD
    A[Qore source] --> B[Lexer and parser]
    B --> C[Typed semantic IR]
    C --> D[Ownership and effect checks]
    D --> E[Compiler IR]
    E --> F[Cranelift native backend]
    E -. Future .-> G[LLVM backend]
    E -. Future .-> H[MLIR compute backend]
    C --> I[Synapse semantic tools]
    F --> J[Native executable]
```

The initial compiler is planned in Rust. Cranelift is the proposed first native backend; LLVM and MLIR are later candidates. Each backend requires its own validation.

## Ecosystem roadmap

| Component | Intended role | Status |
|---|---|---|
| Qore Core | Compiler, type system, ownership, standard library | Planned |
| Synapse / Cortex | Semantic code graph, context budgets, structured diagnostics, project memory | Planned |
| Agent SDK / Swarm | Permissioned tools, MCP integration and agent collaboration | Planned |
| Omega / Vision | Profiling, safe optimization, autotuning and build profiles | Planned |
| HyperEngine | Model inference, batching, KV caches, quantization and optimized kernels | Planned |
| Genesis / Tensor | Tokenization, autodiff, model training and evaluation | Planned |
| Titan / Fusion / Edge | CPU, GPU and accelerator computing; low-resource and distributed execution | Planned |
| Nexus / Bridge | Rust, C, C++, Python and other language interoperability | Planned |
| Sentinel / Guardian | Capability security, sandboxing and dependency integrity | Planned |
| Verify | Contracts and formal verification | Planned |
| Phoenix / Repair | Tested, approval-gated code repair | Planned |
| Replay / TimeMachine | Deterministic debugging and supported state recovery | Planned |
| Forge / Pulse | Application development and validated hot reload | Planned |
| Hub / Studio | Package registry and editor tooling | Planned |

## Veyra integration

Qore is intended to improve Qevora's Veyra Nano, Kestrel, Kestrel Plus and future models through structured code context, constrained generation, compiler feedback, coding datasets, targeted tests and efficient inference. Ordinary language models and autonomous agents should both benefit. Qore alone cannot improve model intelligence; training, evaluation and runtime optimization remain necessary. Existing Veyra implementations should not be replaced until compatibility and performance are demonstrated.

## Roadmap

| Milestone | Exit criteria |
|---|---|
| 0.1 | Lexer, parser, typed subset, native executable, CLI and tests |
| 0.2 | Sound ownership subset, structs, modules and diagnostics |
| 0.3 | Standard library, C ABI, package tooling and editor support |
| 0.4 | Semantic graph, structured diagnostics, affected-test selection |
| 0.5 | Contracts, verification, sandboxed agent tools |
| 0.6 | Profiling, optimization and initial accelerator support |
| 0.7 | Tensor operations, inference and training integrations |
| 0.8 | Expanded platforms, interoperability and application frameworks |
| 0.9 | Security review, compatibility tests and reproducible benchmarks |
| 1.0 | Stable specification and supported production toolchain |

## Proposed CLI

```sh
qore new hello
qore check
qore build
qore run
qore test
qore inspect --format json
qore verify --changed
qore bench
```

These commands are proposed, not installation instructions. Working commands and supported platforms will be documented as they are implemented.

## Development workflow

Use separate feature branches, a versioned language specification and shared IR contracts. Require passing CI before merging. Start with Rust formatting, linting, unit tests, integration tests and native executable smoke tests on supported platforms. Add parser fuzzing, compile-fail tests and differential tests as the compiler matures. Benchmark compilation latency, execution time, memory use, inference throughput and agent task success/token cost against clearly identified baselines.

Never report planned features as implemented. Never fabricate benchmark results. Preserve third-party license notices and document dependencies. Do not claim memory safety before the relevant semantics and checks are implemented and validated.

## License

Proposed license: MIT. The repository LICENSE file governs actual licensing.

---

**Qore · Developed by Qevora**
