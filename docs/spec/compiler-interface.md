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

`qorec <file> --emit ast|hir|ir` prints one object: `{"schema": 1, "items": [...]}`,
`{"schema": 1, "program": {...}}` or `{"schema": 1, "module": {...}}`. Field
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

A control-flow graph per function: typed virtual registers (`I64`, `F64`),
stack slots measured in 8-byte words, basic blocks with one terminator. Each
register is assigned once and its definition dominates its uses. Block 0 is the
entry. See `crates/qore_ir/src/lib.rs`.

## Synapse: function graph and change impact (schema 1)

For a successfully checked project:

```sh
qorec examples/tour.qore --emit graph
qore inspect examples/tour.qore
qore impact examples/tour.qore --symbol digit
```

Both graph commands emit a single compact JSON object with `schema: 1` and a
`graph` field. It includes:

- `files`: source paths indexed by span file ID.
- `entry`: the function index of `main`.
- `functions`: function declarations with fully qualified names, name spans
  (half-open UTF-8 byte offsets), named parameter types and passing modes
  (`value`, `shared`, `mutable`), return types, and sorted distinct
  `calls` indices into the same array.

Edges are extracted from checked HIR, including calls nested in expressions,
branches, loops, argument places and recursive functions. Built-ins are not
function nodes. There are no function bodies or literal contents in the graph.
Indices are valid for a single graph snapshot only; use fully qualified names
to identify functions between snapshots.

`qore impact` emits `{"schema":1,"impact":{...}}` with `changed`,
`direct_callers` and `affected`. The latter contains the changed function
itself and its transitive callers; lists are sorted by name. Recursive cycles
terminate without duplicates. Unknown function names are errors. The Rust
interfaces are `qorec::semantic::graph` and `Graph::impact`.

This is a conservative **function-call** dependency index, not a full
dependency graph. Changes to types, constants, modules or public interfaces
may affect other functions not listed. It does not establish reachability or
prove that a test can safely be skipped. These commands run the full checker
and require a valid program; they do not yet support incremental checking.
Use `--message-format json` for structured errors.

## Not yet provided

Type and constant dependency tracking, incremental or partial checking,
parse-error recovery, grammar export for constrained decoding, and a language
server. Request these here before building around their absence.
