# Qore engineering roadmap

Qore is a general-purpose language and toolchain for humans, AI
models and autonomous coding agents. The compiler emits real native binaries
via Cranelift. No feature is considered complete until implemented and tested;
no claim of model or language superiority is made without a reproducible
benchmark.

## 0.1 toolchain acceptance

- Native compiler for the documented language subset.
- Windows and Linux CI: formatting, Clippy, unit/integration/compile-fail tests,
  execution smoke tests, deterministic mutation testing and license audit.
- Offline CLI: new, build, run, check, inspect, impact, search, context, profile, session, verify.
- Versioned compiler JSON and resolved function call and nominal type dependency graph.
- Bounded AI context with optional whole-function body, explicit omissions and
  no model dependency.
- Non-destructive output staging and source collision protection.
- Downloadable tested platform artifacts with docs and examples.

Release packages require a C toolchain for linking; the release
owner must approve any stable release or merge once the checks are green.

## Experimental foundations

- HyperCompiler: conservative SSA promotion for proved initialized, non-escaping, single-word locals. Checked arithmetic and address-dependent values retain their existing semantics.
- Editor preview: bounded stdio LSP, full-text single-file diagnostics and declaration symbols; workspace overlays, completion and navigation remain future work.
- Omega: exact-source whole-project in-memory session cache with native object reuse and file-level parse reuse on edited snapshots.
- Model integration: local Rust JSONL client, no shell execution or network dependency.
- Genesis/HyperEngine: independent one-block CPU next-token model, AdamW training, KV cache and numerical tests. Optional full FP32 CUDA inference for schema-1 toy checkpoints; training remains CPU-only. No Veyra checkpoint compatibility yet.

- Bounded verification: exhaustive finite-domain IR property checking; full-width symbolic ROBDD proofs for checked scalar HIR with independently replayed counterexamples and unknown results.
- Native monomorphization of explicit generic functions and aggregate types (primitive/nominal/fixed-array arguments), with per-instance ownership checks.
- Systems operators: bitwise operations, checked shift counts, radix literals.
- Dense Qwen3 native CPU inference: real 596M-parameter checkpoint parity verified against PyTorch on two prefixes and four continuation IDs; native BF16 storage and persistent worker pool measured 1.97x faster median decode than legacy Qore with about half the parameter-buffer memory. A bounded persistent JSONL session passed split-request and reset checks on the real checkpoint.
- Neural benchmarking: real CPU GQA kernel with up to 16K cached positions and f64 oracle; full-model endpoint benchmark harness (requires actual model). Q8 per-row quantized K/V storage with direct CPU decode and paired numerical/latency measurement. Titan CUDA preview adds resident FP32/Q8 split-position decode, a Linux C ABI and a measured T4 benchmark.

## Subsequent milestones

| Milestone | Deliverable and acceptance |
|---|---|
| 0.2 | Sound expanded ownership model, heap-backed collections, generic types, constant dependency edges and incremental checking; compile-fail and memory-safety regressions |
| 0.3 | C ABI interop, package manifests, lockfiles, reproducible dependency resolution, editor language server; end-to-end fixture projects |
| 0.4 | Synapse incremental indexing/checking and affected-test tooling; compare to full checking and whole-suite test results |
| 0.5 | Sentinel capability model, sandboxed tools, verification/contracts and approval-gated Phoenix repairs |
| 0.6 | Omega incremental compilation, caching and optimization; cache invalidation, deterministic output and measured performance |
| 0.7 | Titan accelerator backends and Tensor/Genesis/HyperEngine integrations; real inference and training evaluation against known baselines |
| 0.8 | Broader platform support, Nexus interoperability and Forge application tooling |
| 0.9 | Fuzzing, security review, compatibility testing and reproducible benchmarks |
| 1.0 | Stable language specification, supported toolchain and documented compatibility guarantees. Released on 2026-12-31; [CHANGELOG](../CHANGELOG.md) lists what it has and what it lacks |

## Veyra integration

Use Qore's checked semantic context, JSON diagnostics and compiler feedback
to improve coding tools for both non-agent models and agents. Evaluate on
held-out coding tasks: compile success, functional tests, context tokens
using the actual model tokenizer, latency and resource usage. Do not equate
byte counts with tokens. Model training, inference and coding quality must be
measured independently. Veyra remains independent of experimental Qore
features until the integration is validated.

## Scope

The current compiler does not yet provide nested heap ownership (scoped vectors, owned text and by-value function transfers are implemented),
trait bounds, traits, concurrency, a full dependency graph,
a remote package registry/version solver, whole-language/compiler formal verification or production-scale native GPU training/inference. Offline exact-version vendored package management and a bundled stdlib preview exist; the optional PyTorch/PEFT CUDA integration is separate from native Qore. The small Genesis model supports full FP32 CUDA inference but not GPU training. Dense Qwen3 support is CPU-only, token-ID based and limited to 1B parameters.
Disjoint call-scoped projection borrows and nonvacuous symbolic preconditions extend the checked subsets. The finite-domain and full-width bitwise property provers cover only their documented subsets. See the language and interface
specifications for what is supported today.

## Professional developer tooling and Blood comparison

The native toolchain now includes preview commands for safe source formatting,
compiler-resolved unused bindings, source-reference documentation and immutable
local package publication and installation. See [developer tools](developer-tools.md).
The local registry uses the existing exact-version digest lock; it is not a public
registry, remote version solver or package-signature system.

Blood demonstrates the value of reused type-checking results, replaceable service
dependencies, generated property cases, bounded state exploration, structured
concurrency and integrated libraries. Qore's existing Omega session reuses exact
snapshots and file-level parses; the next milestone is persistent, dependency-aware
semantic invalidation and comparable agent feedback-loop measurements. Qore now also offers seeded scalar property sampling with bounded witness
shrinking. Qore's
formal scalar proofs are not a general state-space model checker. Native AI,
aggregate ownership and WebAssembly work in a separate development PR; integrate
only after safety tests and compatibility review. Traits, a native C ABI,
async/structured task scopes, remote registry authentication and resolution,
native debugger and broader stdlib remain separate implementation milestones.
No universal speed or production-safety claim follows from microbenchmarks.
