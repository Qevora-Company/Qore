# Offline packages and bundled standard-library preview

`qore new demo` asks what to make and creates a project directory:

| Choice | Option | What you get |
|---|---|---|
| program | `--program` | a program for the command line |
| website | `--website` | pages, a form that stores entries, and a `public` folder |
| api | `--api` | a JSON API with storage and realtime updates over WebSocket |

Without a terminal, as in scripts and agents, it makes a program unless an
option says otherwise. Then use `qore run demo` (or `qore check demo`,
`qore test demo`, `qore build demo`). `qore run` starts the program inside the
project, so that it finds its files. The executable is `demo/build/demo` or
`demo.exe`; start it from the project directory too.
Standalone source files are still supported unchanged.

## Manifest and lock

A package root has a schema-1 JSON manifest, for example:

    {"schema":1,"name":"demo","version":"0.1.0","entry":"main.qore",
     "dependencies":{"calclib":"1.0.0"}}

Place each dependency in `vendor/<name>/` with its own qore.json and root
entry, conventionally lib.qore. Include it with `mod calclib` and call
public functions through `calclib::name()`. Each dependency may have its
own vendored dependencies, resolved recursively at exact versions. Then:

    qore lock examples/package-demo
    qore check examples/package-demo
    qore run examples/package-demo

Expected output: 42, then 6. The lock records manifest identities, the
SHA-256 of the bundled standard library and every vendored Qore source,
including transitive dependencies. Root source edits do not require a
new lock. Changes to a manifest, dependency or bundled standard-library
version require an explicit review and `qore lock`; builds never update it.
Locking is deterministic and local; no registry, network, install scripts
or remote downloads occur. Lockfiles provide integrity relative to the
trusted lock, not signatures, authorship, or protection against someone
changing both the lock and source. Source is first read to a bounded
snapshot and staged in an isolated temporary directory; diagnostics can
show those staged paths. This is not a malicious-code sandbox or a
registry/semver solver. Packages are ordinary modules and do not yet
enforce module-level capability isolation. Use trusted dependencies.

The resolver rejects symlinked sources, version mismatches, collisions
with dependency/stdlib module names, invalid root entry names and package
size/depth limits. The output goes to a dedicated build directory.

## Standard library

In a package, declare `mod std` and call these checked functions:

| Function | Contract |
|---|---|
| min, max | signed integer extrema |
| clamp | inclusive bounds, invalid bounds trap |
| abs | signed absolute value, MIN traps |
| gcd | nonnegative operands, gcd(0,0)=0 |
| is_power_of_two | positive signed powers of two |
| pow | checked integer exponentiation, nonnegative exponent |
| vector_sum | checked sum of a borrowed vec[int] |
| vector_contains | membership in a borrowed vec[int] |
| vector_sort | in-place O(n log n) heapsort on vec[int] |
| vector_lower_bound | first index >= target in ascending vec[int] |
| vector_binary_search | first matching index, or -1; input must be sorted |

The bundled module can also be used by vendored libraries with `mod std`.
This is a standard-library foundation, not a complete Rust-sized stdlib;
filesystem, networking, concurrency, serialization and broader collections
remain future work. Registry fetching, public package publication and
version-range solving are intentionally not claimed.
