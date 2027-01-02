# Qore website

The site at https://qore.boykamel8989.workers.dev: plain files in `public/`,
served by Cloudflare. `index.html` is the home page, `start.html` the guide,
at `/start`, and `download.html` the downloads, at `/download`; they share `qore.js`.
The files themselves are on the Worker `qore-download`, and `public/shots/` holds real
screenshots of Qore Studio 1.1. A new release needs its version, sizes and checksums
in `download.html`. `playground/` compiles Qore's own parser, checker and
lowering to WebAssembly and adds an interpreter, so programs run in the page.

| Task | Command (in this directory) |
|---|---|
| Compare the interpreter with native output | `cd playground && cargo test --release` |
| Rebuild `public/qore.wasm`, `public/core.js` and the demos | `npm run build` (needs `rustup target add wasm32-unknown-unknown`) |
| Check examples and links | `npm test` |
| Publish | `npx wrangler deploy` |

After a change to the language, rebuild and publish, or the page keeps running
the old compiler. The interpreter must follow changes to `qore_ir` and to
the C files in `crates/qore_codegen/runtime/`; its tests run the compiler's own test
programs. Its memory limit is 256 MiB instead of 1 GiB.

In the page, a Qore web server gets its requests from the page itself, files and
`db::` live in memory, and WebSockets do not open. Tasks, `http::` and `process::`
end the program with a message that says they work only on a computer.

The benchmark numbers are in `public/app.js` and come from
[docs/benchmarks.md](../docs/benchmarks.md).
