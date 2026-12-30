// Checks that the committed files in public/ fit together: every example runs
// in the committed qore.wasm, and every local link leads somewhere.
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";

const file = (name) => new URL("public/" + name, import.meta.url);
let printed = 0;
const { instance: { exports: qore } } = await WebAssembly.instantiate(readFileSync(file("qore.wasm")), { page: { output: (_, length) => { printed += length; } } });
function call(what, text) {
  const source = new TextEncoder().encode(text), at = qore.room(source.length);
  new Uint8Array(qore.memory.buffer, at, source.length).set(source);
  const reply = qore.call(what, at, source.length) >>> 0;
  return JSON.parse(new TextDecoder().decode(new Uint8Array(qore.memory.buffer, reply + 4, new DataView(qore.memory.buffer).getUint32(reply, true))));
}
for (const name of readdirSync(file("examples"))) {
  let text = readFileSync(file("examples/" + name), "utf8");
  if (name === "mistakes.qore") {
    assert.deepEqual(call(0, text).errors.map((e) => e.line), [13, 13, 13, 14, 16], "the errors listed in index.html");
    const fixed = call(3, text);
    assert.equal(fixed.applied.length, 6);
    text = fixed.text;
  }
  printed = 0;
  assert.deepEqual(call(1, text), { errors: [] }, name);
  assert.ok(printed > 0, name);
  assert.ok(call(2, text).tests.every((t) => t.passed), name);
}
const html = readFileSync(file("index.html"), "utf8");
const ids = new Set([...html.matchAll(/ id="([^"]+)"/g)].map((m) => m[1]));
for (const [, link] of html.matchAll(/ (?:href|src)="([#/][^"]*)"/g)) {
  assert.ok(link[0] === "#" ? ids.has(link.slice(1)) : existsSync(file(link.slice(1))), link);
}
for (const [, name] of html.matchAll(/data-example="(\w+)"/g)) assert.ok(existsSync(file(`examples/${name}.qore`)), name);
console.log("ok");
