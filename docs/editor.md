# Qore editor integration (preview)

Build or install the Qore CLI, then configure an LSP-compatible editor to
start `qore lsp` over standard input/output. The server uses the actual Qore
parser and semantic checker, not regular expressions or an AI service.

Supported capabilities:

- Open, full-text change and close notifications for in-memory documents.
- Compiler error diagnostics with source ranges, codes and UTF-16 positions.
- Declaration symbols (functions, structs, enums, constants and modules),
  including syntax symbols when semantic checking fails.
- Case-insensitive workspace symbol search across open documents (up to 256 results).
- Compiler-certified quick fixes via `textDocument/codeAction`, with versioned edits. Guesses are excluded and stale diagnostic contexts do not produce edits.
- JSON-RPC initialize, shutdown and exit lifecycle.

Semantic checking remains single-file. Workspace symbol search only sees open buffers; it does not resolve external module files or project overlays. Completion, hover, rename and go-to-definition are not yet supported. Quick fixes require a client that supports versioned `documentChanges`. It never reads or writes a URI's path.
For full multi-file checking, continue to use `qore check main.qore`.

The server accepts up to 32 documents, 512 KiB per document, 4 MiB total
source text and 2 MiB per protocol message. Changes must contain the whole
text with increasing versions. Reopen a document after exceeding its limit.

For an editor with configurable LSP, set the command to `["qore", "lsp"]`
and associate `.qore` files with the Qore file type. For example, in Neovim
with native LSP configuration available, add this to your Lua configuration:

```lua
vim.filetype.add({ extension = { qore = "qore" } })
vim.api.nvim_create_autocmd("FileType", {
  pattern = "qore",
  callback = function(args)
    vim.lsp.start({
      name = "qore",
      cmd = { "qore", "lsp" },
      root_dir = vim.fn.getcwd(),
    }, { bufnr = args.buf })
  end,
})
```

The repository also includes a [local VS Code syntax extension](../editors/vscode) with a standalone TextMate grammar for `.qore` files. It is not marketplace-published and does not start the language server yet. The Neovim configuration above is an example. The protocol implementation is tested with framed JSON-RPC messages.

The server constructs a single bounded UTF-16 byte-position index per
source snapshot. Symbol/diagnostic ranges no longer require whole-document
rescans; lookups use binary search and a short UTF-8 segment. CRLF and LF
positions and surrogate pairs are tested. This is not yet measured
end-to-end editor latency or workspace-level incremental checking.

### Measured full-snapshot responsiveness (2026-12-30)

[Raw report](../benchmarks/results/qore-lsp-indexed-20261230.json) compares
two verified Linux CI release binaries over nine interleaved runs of a
session with 1,801 function declarations and 197,609 UTF-8 document bytes.
The full session includes startup, initialize, document open, full-text
edit, two document-symbol requests, and shutdown. The decoded JSON replies
were exactly equal for all trials and both revisions.

| Previous full-snapshot LSP | Indexed LSP |
|---:|---:|
| 804.690 ms | 117.479 ms |

Median session wall time fell by 85.4% (6.85x). This is a large generated
single-file workload, not per-keystroke latency or a workspace-wide
benchmark. Reproduce from the repository:

    python tools/lsp_latency.py --baseline /path/to/old/qore --candidate /path/to/new/qore --baseline-commit OLD_SHA --candidate-commit NEW_SHA --output editor-latency.json

