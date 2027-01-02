# Developer tools (preview)

All commands are built into the native Qore CLI. They do not add a dependency
to generated applications, execute project code, require Electron, or contact
an AI model.

## Format, lint and document

    qore fmt main.qore
    qore fmt my_project --check
    qore lint my_project --deny-warnings
    qore lint main.qore --message-format json
    qore doc my_project > reference.md
    qore doc main.qore --message-format json

The formatter normalizes block indentation and selected token spacing, removes
horizontal trailing whitespace, and adds a final newline. Every file is parsed
before and after; the original raw tokens and significant line breaks must match.
Template strings and multiline token contents are preserved. A project's own
sources are formatted, never the vendor tree or QHTML. Each file replacement is
staged, but multiple files are not one filesystem transaction. Commit or back up
work before formatting.

Lint first completes type/ownership checking. W0001 reports explicit unused
local bindings in supported HIR blocks; names beginning with an underscore are
intentional. It is conservative: assignments count as references, generated
temporaries, parameters and pattern bindings are not reported, and this is not
yet a full Clippy-style ruleset. JSON schema 1 contains warning codes, file,
line, column and message. Warnings fail CI only with --deny-warnings.

Documentation lists original declarations and preceding triple-slash comments
from parsed, checked code, including private declarations and dependency modules.
Markdown or schema-1 JSON is written to stdout. No documentation code is
executed. These commands reject QHTML until source position mapping is available.

## Local package registry

    mkdir registry
    qore lock my_library
    qore publish my_library registry
    qore add my_project registry/my_library/1.2.3
    qore deps my_project
    qore check my_project

Use the name and exact version of your library's qore.json. A library's entry
may be lib.qore. A registry must be an existing plain directory. Publication
stores an immutable source snapshot under name/version, including transitive
dependencies; a second publication of the same version fails. Source code only
is packaged. Installation validates the input package's lock, rejects existing
and colliding names, vendors that exact snapshot and updates the project's
manifest and digest lock. Do not edit the project concurrently with installation.
On failure, the tool attempts to roll back the manifest and new vendor folder.
Never run concurrent package operations on the same project.

No network downloads, dependency scripts, credentials, archive extraction,
remote registry, SemVer range solving or untrusted-code sandbox are included.
Integrity is relative to the trusted source and lockfile, not a publisher
signature. Use only trusted libraries.

## Next

Remote signed package registry and version resolution; richer lints; full
incremental semantic checking; stable C ABI; a native debugger; service
substitution and structured tasks; property-based testing and shrinking.

## Seeded property testing

    qore sample main.qore --symbol invariant --cases 256 --seed 42

A property returns bool and accepts only by-value int/bool inputs. The compiler
evaluates lowered IR with boundary values and reproducible pseudo-random
inputs. Counterexamples are greedily reduced towards zero while preserving
the failure reason, within a fixed attempt/step budget. Unsupported effects and
resource limits return unknown (exit 2); an actual failure exits 1. Passing
means only that the sampled inputs passed, never a formal proof. Use qore prove
for the existing exhaustive or symbolic subsets. Sampling does not run the
native program or contact a model.
