# Qevora Qore for VS Code

A dependency-free, declarative syntax-highlighting extension for `.qore` source files. This is Qevora's compiled language, not the unrelated Qore scripting language.

## Try locally

Open this directory in VS Code, then package the extension with `npx @vscode/vsce package`, or load the directory using VS Code's `--extensionDevelopmentPath` option. Install the resulting VSIX locally if desired.

Supports comments, literals, operators, primitive types, control flow, interpolation and bracket pairs. Highlighting is approximate; the actual compiler is authoritative. This extension does not currently start the LSP or provide type-aware completions. The `source.qevora-qore` TextMate grammar is also a starting point for future GitHub Linguist support, not a Linguist registration.

See [editor integration](../../docs/editor.md) for Qore's existing language server.
