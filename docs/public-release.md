# Public release readiness

## Proposed first public release: 0.1.x developer preview

Do not represent a preview as a complete production language. Qore is an MIT
licensed research toolchain intended for AI-assisted programming and native
execution. Use the development branch for integration and only tag a commit
after the following release checklist is satisfied and the maintainer approves.

- [ ] Exact release commit has passing Linux and Windows CI, including Clippy,
  native integration tests, compile-fail tests, mutation fuzzing and dependency audit.
- [ ] Download both matching packages and independently run the packaged compiler;
  confirm checksum manifest, version, code execution, context/proof and neural demo.
- [ ] Test a clean-machine installation and document linking requirements,
  paths, uninstall and supported OS/CPU architecture.
- [ ] Review public repository contents for credentials, private assets and
  license/attribution obligations; confirm the Qore name and public branding.
- [ ] Publish accurate release notes, supported grammar, known limits,
  [contribution instructions](../CONTRIBUTING.md) and a [security-reporting channel](../SECURITY.md).
- [ ] Review [launch plan](launch-plan.md), [editor preview](editor.md) and benchmark claims.
- [ ] Maintainer reviews branch diff and explicitly approves merge/tag/publication.

The CI package contains `manifest.json` with SHA-256 hashes and lengths for
all package files, and a verification script. Run
`python package_manifest.py verify .` in the extracted package. This detects
modifications or missing/extra files relative to the manifest; it is not a
signature and does not establish provenance if the manifest itself is replaced.

Previews may ship with the documented limitations below; production/stable
1.0 must not ship until acceptance criteria are met.

## Production launch blockers

| Area | Evidence required before stable release |
|---|---|
| Language/type system | Generic aggregate types, trait constraints/dispatch, closures/methods/imports and reliable diagnostics; test valid and adversarial programs. |
| Ownership/runtime | Heap-backed vectors, dynamic strings and deterministic destruction; prove or systematically test lifetime/alias/drop rules, including panic paths. |
| Ecosystem | Reproducible package manager with locked integrity, standard library, documentation, editor language server and debugger integration. |
| Incremental engine | Type/constant/function dependency invalidation, function-level recompilation and correctness against full rebuilds; measured edit latency. |
| Interoperability | Documented C ABI, Rust/Python adapters, portable platform targets and compatibility tests. |
| Concurrency/effects | Structured cancellation, race-free synchronization and effect/capability checks; fail closed on unauthorized actions. |
| Verification/security | Symbolic contracts and broader verification; compiler/runtime audits, fuzzing, sanitizer runs and independent review. |
| Neural acceleration | GPU backends with validated kernels, optimized SIMD/matmul, model-weight quantization and batched decoding, error/quality measures. |
| Real AI evaluation | Actual Veyra or another authorized full model; measure tokens/sec, TTFT, p95, memory, energy and functional coding success versus equivalent baselines. |
| Distribution | Signed, versioned platform packages, SBOMs, reproducible builds or documented nondeterminism, upgrade path and security maintenance. |

## Benchmark rules

Compare equivalent implementations, versions, parameters, data, hardware and
output quality. Preserve raw results and report regressions, including cases
where Qore is slower. A single kernel benchmark is not whole-model throughput;
compiler-context savings are not measured model tokens until evaluated with
the actual tokenizer. No "fastest language" or "best AI" claim is accepted
without reproducible evidence.
