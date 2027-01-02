---
name: qore
description: Build, inspect, test and repair Qevora Qore programs with the native compiler and its semantic tools. Use when editing .qore code, qore.json packages or QHTML templates.
---

# Qore development

## Start

- Run qore --version and qore --help. Use only commands the installed build supports.
- Read the nearest qore.json, source files and the relevant docs/spec/language.md.
- Use qore library or qore library <term> to find actual bundled functions rather than guessing APIs.
- Create a command-line example with qore new demo --program. Website and API templates are also available.
- A .qore file normally has fn main() for an executable. Package libraries may use lib.qore as their entry.

## Language essentials

Use let for immutable bindings and var for mutable bindings. Function parameters and return types are explicit where the compiler cannot infer them. Use & for shared and &mut for mutable call-scoped borrows. A by-value use may move an owning value. Use clone deliberately, not to silence every ownership error. Use real Qore syntax rather than Rust syntax invented by analogy.

Example:

    fn add(a: int, b: int) -> int { a + b }

    fn main() {
        print(add(20, 22))
    }

    test "addition" {
        assert(add(20, 22) == 42)
    }

## Feedback loop

1. Run qore check <project-or-file> --message-format json after edits.
2. Inspect actual error spans and certain repair suggestions. qore fix <file> modifies source; don't use --guess without reviewing the proposed changes.
3. Use qore inspect <file> and qore context <file> --symbol <name> --budget-bytes 2048 to get resolved semantic context. Source bodies are opt-in.
4. Use qore test <project-or-file> and, when suitable, --affected-by <symbol>. Run the complete suite before delivery.
5. On builds advertising the developer tools, run qore fmt <project-or-file> --check, qore lint <project-or-file> --deny-warnings and qore doc <project-or-file> for reference.
6. On builds advertising sample, use qore sample <file> --symbol <property> --cases 256 --seed 42; passing sampling is not a proof. qore prove checks documented exhaustive or symbolic subsets.
7. Measure qore profile or native --release builds rather than promising superiority from unmeasured claims.

## Dependencies and safety

Keep qore.lock reviewed and reproducible. Existing commands support exact vendored packages; local publish/add commands are available only on toolchains that advertise them. No remote registry or arbitrary VS Code extension compatibility should be assumed. Treat downloaded packages and native programs as trusted-only inputs. Do not execute model-generated commands or untrusted binaries without explicit authorization. Never bypass memory checks, silently change language semantics, or claim whole-program verification when the result is unknown.

For mixed templates use .qhtml only on toolchains that advertise qore page. Generated diagnostic positions are not original markup positions. Qore Studio uses no Electron; the current desktop shell is a Qore backend with a native Windows WebView2 window or browser app-mode fallback.
