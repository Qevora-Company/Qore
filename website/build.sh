#!/bin/sh
# Rebuilds the generated files in public/: qore.wasm from the compiler in this
# repository, core.js from src/, and copies of two demo programs.
set -e
cd "$(dirname "$0")"
(cd playground && cargo build --locked --release --target wasm32-unknown-unknown)
cp playground/target/wasm32-unknown-unknown/release/qore_playground.wasm public/qore.wasm
cp ../examples/video/tour.qore ../examples/video/mistakes.qore public/examples/
npm ci --silent
npx esbuild src/core.js --bundle --minify --format=esm --target=es2020 --legal-comments=eof --outfile=public/core.js
