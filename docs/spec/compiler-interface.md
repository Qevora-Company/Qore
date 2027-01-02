# Compiler interfaces

The contract between the compiler (`qore/core-compiler`) and tools built on it
(`qore/intelligence-engine`). Pre-1.0: shapes may change, and every incompatible
change bumps the relevant schema number.

## Rules for tool authors

1. Depend on the crates or JSON below. Do not parse human-readable output.
2. Do not edit `qore_diag`, `qore_syntax`, `qore_sema`, `qore_ir`,
   `qore_codegen`, `qorec` or `qore` from another branch. Ask for an API here.
3. Put new functionality in new crates under `crates/`.

## Rust API

| Function | Result |
|---|---|
| `qorec::parse_program(path)` | `Sources { map, items }` with all modules loaded |
| `qorec::check(path)` | `(hir::Program, SourceMap)` |
| `qorec::check_source(name, text)` | same, from memory, without file modules |
| `qorec::lower(path)` | `qore_ir::Module` |
| `qorec::object(path)` / `qorec::build(path, out)` | object bytes / executable |
| `qore_codegen::Backend` | trait to implement for another backend |

The compiler recurses over the syntax tree. Run it through
`qorec::with_compiler_stack`, or on a thread with `qorec::STACK_BYTES` of stack.

## JSON

`qorec <file> --emit ast|hir|ir` prints one object: `{"schema": 7, "items": [...]}`,
`{"schema": 4, "program": {...}}` or `{"schema": 7, "module": {...}}`. Field
names follow the Rust definitions in `qore_syntax::ast`, `qore_sema::hir` and
`qore_ir`. Enums are externally tagged (serde's default).

Spans are `{"file": n, "start": byte, "end": byte}`; `file` indexes the source
map in load order (0 is the root file).

## Diagnostics

`--message-format json` (both `qorec` and `qore`) prints one object per line on
stdout:

```json
{"schema":1,"severity":"error","code":"E0228","message":"cannot find `y`","note":null,
 "file":"e.qore","byte_start":13,"byte_end":14,"line":2,"column":2,"end_line":2,"end_column":3}
```

Lines and columns are 1-based; columns count characters. Failures outside the
source program use code `E0000` and have no position. Parsing stops at the first
syntax error per run; semantic errors are collected. `code` is stable, `message`
is not.

| Codes | Area |
|---|---|
| E0001–E0005 | lexing |
| E0100, E0101 | syntax, nesting limit |
| E0201–E0208 | names, modules, visibility, type size, constants, `main` |
| E0210–E0233 | types, mutability, calls, fields |
| E0301–E0303 | move out, use after move, borrow conflict |
| E0401–E0404 | patterns and `?` |

## IR

A control-flow graph per function: typed virtual registers (`I64`, `F64`,
and `Heap` for the owner of a `text` or `vec`),
stack slots measured in 8-byte words, basic blocks with one terminator. Each
register is assigned once and its definition dominates its uses. Block 0 is the
entry. See `crates/qore_ir/src/lib.rs`.

`qorec <file> --emit c` prints the C source that release builds compile. It is an implementation detail and has no schema.

HIR schema 4 adds `Take`, a move out of a field, and lets `match` bind parts of a place as references. IR schema 7 lets `Copy` move owners and `Fill` with zero make them null, which it does in memory of structs and elements; `nested_owners` says whether a module does that. Functions named `drop T`, `clear T` and `clone T` free and copy what a `T` owns. AST schema 7 adds `Closure` expressions and `Fn` types. In HIR a function value is a struct literal of type `Fn`, whose first word is the number of the function, and calls go through a function named `call fn(..)`. AST and IR schema 6 add tasks: `Spawn` and `Task` in the AST, `TaskNew`, `TaskStart`, `TaskWait`, `TaskDone` and `TaskFree` in the IR. IR schema 5 adds the `Heap` register type. Memory that holds an owner is only read and written through registers of that type. AST schema 5 adds `Template` and `Method` expressions, `ForEach` statements, methods as functions named `Type::method` and tests as functions named `test <name>`. HIR schema 3 adds `For.each`, vector elements as `Index` places, `Sqrt` and `Append`, and lets `Assert` carry the values it compared. IR schema 4 adds `Element::Words` for structs in vectors, `VecAddr`, `SqrtF`, formatting calls, and `Note`, which records a value to show if the next instruction panics. IR schema 3 passes vector elements to `VecPush`/`VecSet` and returns them from `VecGet`/`VecPop` as registers instead of through a stack slot, and gives vector operations an element size (`Byte` for `bool`, otherwise `Word`). AST schema 4 adds generic aggregate type parameters, applied type expressions and explicit type arguments on struct literals and enum patterns. AST schema 3 added vector type expressions; HIR and IR schema 2 add owned heap types and runtime operations. AST schema 2 introduced `Function.type_params` and `Call.type_args` arrays.
AST output shows the source templates; HIR/IR and function graph show concrete
instances, with names such as `math::identity[int]`. Multiple instances share
the original template source span; context source excerpts point to the template.
Unused generic function and aggregate templates are not in checked HIR. Clients should use resolved
instance names exactly rather than splitting on punctuation inside type arguments.

## Synapse: function/type graph and change impact (schema 2)

For a successfully checked project:

```sh
qorec examples/tour.qore --emit graph
qore inspect examples/tour.qore
qore impact examples/tour.qore --symbol digit
qore impact examples/tour.qore --symbol Point
```

Both graph commands emit a single compact JSON object with `schema: 2` and a
`graph` field. It includes:

- `files`: source paths indexed by span file ID.
- `entry`: the function index of `main`.
- `functions`: function declarations with fully qualified names, name spans
  (half-open UTF-8 byte offsets), named parameter types and passing modes
  (`value`, `shared`, `mutable`), return types, and sorted distinct
  `calls` indices into the same array, plus `uses_types` indices into `types`.
- `types`: concrete struct/enum names, kind, size in 8-byte words and
  `uses_types` edges for nominal field or variant-payload types.

The graph tracks nominal type uses in function signatures, locals, block
results and typed intermediate expressions, including types nested in arrays.
Generic aggregate instances use their concrete names.

Edges are extracted from checked HIR, including calls nested in expressions,
branches, loops, argument places and recursive functions. Built-ins are not
function nodes. There are no function bodies or literal contents in the graph.
Indices are valid for a single graph snapshot only; use fully qualified names
to identify functions between snapshots.

`qore impact` emits `{"schema":2,"impact":{...}}` with `changed`,
`changed_kind` (`function`, `struct` or `enum`), `direct_callers`,
`direct_type_users` and `affected`. The last list includes the changed symbol
and all transitively dependent functions and aggregate layouts. Lists are
sorted by name. Recursive cycles terminate without duplicates. Unknown
function or type names are errors. The Rust interfaces are
`qorec::semantic::graph` and `Graph::impact`.

This is a conservative **resolved call and type-use** index, not a complete
source-level dependency graph. Constants are folded before HIR; unused
generic templates, phantom type arguments and module/public-interface changes
are not fully tracked. It does not establish runtime reachability or prove
that a test can safely be skipped. These commands run the full checker and
require a valid program; they do not yet support incremental type checking.
Use `--message-format json` for structured errors.

## Synapse: symbol search and bounded context (schema 1)

```sh
qore search examples/tour.qore --query digit --limit 10
qore context examples/tour.qore --symbol digit --budget-bytes 2048
qore context examples/tour.qore --symbol digit --budget-bytes 4096 --source
```

Search ranks case-insensitive exact qualified names first, then exact
unqualified names, prefixes, name substrings and parameter/return type or
parameter-name matches. Equal ranks are ordered by fully qualified name.
The JSON contains `schema`, the normalized `query`, `total` matches before
limiting, and the `matches` array. The default result limit is 20 (max 100).
This is resolved-symbol search, not neural embedding search.

Context emits one JSON object with `schema`, `focus`, `budget_bytes`,
`reachable` (all connected functions including the focus), `source_state`,
`body`, `functions` and `omitted`. Function entries contain their qualified
name, file, name span, typed signature, call names and graph distance. The
focus is mandatory. Other candidates are visited breadth-first over caller
and callee edges, with neighbors sorted by name. Complete entries that fit
are included; the omitted count is explicit. The output uses UTF-8 bytes
including the trailing CLI newline, not model tokens. The default budget is
8192 bytes, maximum 65536. Too small a budget returns a diagnostic rather
than malformed JSON. A selected function's call names can refer to omitted
functions.

Source is never included unless `--source` is explicitly requested. In that
case only the focus function's complete original body (including braces) is
eligible, with the UTF-8 byte span. `source_state` is `not_requested`,
`included` or `omitted_budget`; body is null when absent. No external model,
network access, embeddings or secret storage is needed. Invalid programs
still produce the compiler's structured errors, not a partial index.

Rust APIs: `qorec::context::search_json` and `context_json`. As with other
compiler APIs, use the compiler stack for deeply nested source.

## Compiler profiling (schema 1)

```sh
qore profile examples/tour.qore --iterations 5
```

This command runs the real frontend, semantic graph, IR lowering and
Cranelift object emission once per sample. It reports per-stage elapsed
microseconds (`parse_us`, `check_us`, `graph_us`, `lower_us`,
`codegen_us`), source size, HIR and graph JSON byte sizes, object size and
function count. The compiler version, OS, architecture and debug-assertions
flag are included. It does not link or execute the generated program; JSON
serialization timing is excluded. No warm-up is hidden. Use release builds
and identical source/hardware for comparisons. The default is three samples
(max 30); these measurements do not establish actual model token use or
inference speed.

## Session protocol (schema 1)

Start `qore session <root.qore> [--source]` once and exchange compact JSON
lines over stdin/stdout. Each request has an `id` and `op`. Supported read-only
operations are `check`, `inspect`, `impact` (symbol), `search` (query, optional
limit), `context` (symbol, optional budget_bytes and source), and `verify`.
Success returns `schema`, `id`, `ok: true`, `revision`, `cache_hit` and `result`.
The check result includes `last_refresh.parsed_files` and
`last_refresh.reused_parse_files`, from the last successful refresh. Cache hits
retain those revision metrics. Unchanged raw ASTs are reused only for exact
text and matching SourceMap file IDs, under a 16 MiB source-text cache budget.
Reordered modules with changed file IDs are reparsed. Full semantic checking
and native object invalidation still occur on edited snapshots.

Failure returns `schema`, `id`, `ok: false` and `errors`. Invalid JSON gets a null
ID. Requests exceeding 65536 bytes terminate the session after an error.
Context's byte budget applies to the result, not the response envelope.

Cache hits skip parsing, checking, graph construction and already completed
object generation; all requests still read source files and compare their
exact text and canonical identities. A changed file causes a full recheck.
Revision increments on a successful rebuild. `verify` additionally reports
object size and object_cache_hit, and explicitly sets formal_proof to false.
The root and source-excerpt permission are operator-selected. No arbitrary
path, shell, edit or execution operations are offered by the protocol.
Diagnostics may expose identifiers and paths. This is not an OS sandbox;
only use trusted local project trees and avoid concurrent source changes
during a request. The client is synchronous and limits responses to 1 MiB.

Rust integration: `qore_client::Client::start(executable, root, false)` and
`client.request("context", serde_json::json!({"symbol":"main"}))`.
For Veyra, supply the actual installed compiler and operator-selected root;
adapt the returned structured result to the model's context and evaluation
pipeline. This does not change Veyra's neural weights or inference backend.

## Bounded property verification (schema 1)

```sh
qore prove examples/properties.qore --symbol parity --min -128 --max 127
qore prove examples/properties.qore --symbol triangular --min 0 --max 32
```

A property is a checked Qore function returning `bool` with by-value int or
bool parameters. Each int ranges over the same inclusive signed bounds
(default -8 through 8); each bool ranges over both values. The verifier
enumerates the full Cartesian product and interprets the actual lowered IR,
including checked integer arithmetic, bit operations, scalar locals, calls,
conditionals, loops, and traps. It never runs native generated code.

JSON reports `status` (`proved`, `disproved`, or `unknown`), bounds,
`domain_cases`, `checked_cases` (attempted cases), `execution_steps`, reason,
and a counterexample assignment or incomplete input when applicable. Status
`proved` means every input in that explicit domain terminated with true.
A false result or reachable arithmetic/assertion/panic trap is a
counterexample. Unsupported IR, external effects, float/aggregate/borrowed
locals, depth or fuel exhaustion produce unknown, never a proof.

Limits: 10,000 cases, 10,000 IR instructions/terminators per case, 2,000,000
total, 64 nested calls, 8192 scalar slots/registers per frame. Out-of-bounds
domain size and invalid signature are errors. CLI exit codes: 0 proved,
1 disproved or invalid request, 2 unknown. Session operation `prove` accepts
`symbol`, optional signed `min` and `max`; inspect the result status even
when the protocol envelope says ok. No source excerpts are needed.

For a second proof mode, use `qore prove examples/properties.qore --symbol xor_identity --all-bits`.
This checks straight-line immutable integer bitwise expressions involving
literals, int parameters, &, |, ^ and ~ and ending in equality. These operators
act independently per bit. Enumerating all assignments to each of the 64
positions therefore proves the equality for every complete signed 64-bit
input combination. A differing bit yields a concrete full-word input assignment.
The method is `bitwise_decomposition`, `input_space_exponent` is the exponent
of 2 for the covered input space, and `checked_bit_assignments` is the number
of actual checked bit assignments. At most 10 int parameters, 128 locals and five million expression visits.
No arithmetic, shifts, control flow or calls in this mode; such expressions
return unknown. Session requests can set `all_bits:true` instead of bounds.
This theorem is relative to checked HIR rather than a backend equivalence proof.

The bounded mode is finite exhaustive model checking relative to the lowered IR and
its interpreter. It is not an unbounded theorem prover, verification of
compiler/backend equivalence, or a proof of all memory safety. Native
codegen checking remains a separate operation (`qore verify`).

## Not yet provided

Type and constant dependency tracking, incremental or partial checking,
parse-error recovery, grammar export for constrained decoding, and a language
server. Request these here before building around their absence.


### Full-width symbolic scalar verification

`qore prove <file> --symbol <property> --symbolic` selects an exact reduced
ordered binary decision diagram (ROBDD) model checker over all signed
64-bit integer and boolean inputs. It is mutually exclusive with bounded
ranges and `--all-bits`. The selected function must take by-value int/bool
parameters and return bool. JSON schema 1 reports
`method: "symbolic_robdd_hir"`, `domain`, `input_space_exponent`,
`bdd_nodes`, `operations`, `status`, `counterexample`, `reason`, and
`ir_replay`.

The supported HIR fragment is immutable scalar bindings, scalar block/tail
expressions, checked addition/subtraction/negation, bitwise operators, signed
comparisons, left and arithmetic right shifts (including symbolic counts),
boolean negation, short-circuit conjunction/disjunction, scalar if/else,
and assertions in scalar blocks. Each symbolic word carries a trap predicate;
the solver asks whether a false result **or** a reachable trap is satisfiable.
Short-circuit and conditional evaluation mask traps in untaken expressions.
A reduced zero root means no counterexample in the whole specified domain.
A nonzero root yields a concrete witness, replayed by the independent
bounded lowered-IR interpreter before returning `disproved`. If replay
cannot confirm it, the result is `unknown`.

Limits: 8 parameters, 128 local bindings, 200,000 BDD nodes, 2,000,000 charged
operations, and expression depth 96. Parameter or local limits are input
errors; exhausted search resources and unsupported syntax produce
`unknown`, never a proof. Multiplication, division, remainder, calls,
loops, mutation, heap operations, and foreign effects are not covered.
This is relative to checked HIR semantics, not a machine-code or
whole-compiler correctness theorem.
