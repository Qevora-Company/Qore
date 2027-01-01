// Checks that the committed files in public/ fit together: every example runs
// in the committed qore.wasm, and every local link leads somewhere.
import assert from "node:assert/strict";
import { webcrypto } from "node:crypto";
import { existsSync, readFileSync, readdirSync } from "node:fs";

const file = (name) => new URL("public/" + name, import.meta.url);
let printed = "";
const memory = (at, length) => new Uint8Array(qore.memory.buffer, at, length);
const page = {
  output(at, length) { printed += new TextDecoder().decode(memory(at, length)); },
  random(at, length) { webcrypto.getRandomValues(memory(at, length)); },
  now: Date.now,
};
const { instance: { exports: qore } } = await WebAssembly.instantiate(readFileSync(file("qore.wasm")), { page });
function call(what, text) {
  const source = new TextEncoder().encode(text), at = qore.room(source.length);
  memory(at, source.length).set(source);
  const reply = qore.call(["check", "run", "test", "fix", "visit"].indexOf(what), at, source.length) >>> 0;
  return JSON.parse(new TextDecoder().decode(memory(reply + 4, new DataView(qore.memory.buffer).getUint32(reply, true))));
}
function run(text) { printed = ""; return { ...call("run", text), printed }; }

for (const name of readdirSync(file("examples"))) {
  let text = readFileSync(file("examples/" + name), "utf8");
  if (name === "mistakes.qore") {
    assert.deepEqual(call("check", text).errors.map((e) => e.line), [13, 13, 13, 14, 16], "the errors listed in index.html");
    const fixed = call("fix", text);
    assert.equal(fixed.applied.length, 6);
    text = fixed.text;
  }
  const result = run(text);
  assert.deepEqual(result.errors, [], name);
  assert.ok(result.printed && !result.panic, name);
  assert.ok(call("test", text).tests.every((t) => t.passed), name);
}

// The guide.
const plain = (html) => html.replaceAll("&lt;", "<").replaceAll("&gt;", ">").replaceAll("&quot;", '"').replaceAll("&#x27;", "'").replaceAll("&amp;", "&");
const guide = readFileSync(file("start.html"), "utf8");
const tried = [...guide.matchAll(/<div class="try" data-do="([^"]+)" data-label="([^"]+)"><pre[^>]*>([^]*?)<\/pre><\/div>(<div class="tweaks"[^]*?<\/div>)?/g)];
assert.equal(tried.length, guide.split('class="try"').length - 1);
const outcome = {};
for (const [, , label, html, tweaks = ""] of tried) {
  const text = plain(html), result = run(text);
  if (label === "A broken program") {
    assert.equal(result.errors.length, 2);
    const fixed = call("fix", text);
    assert.deepEqual([fixed.applied.length, fixed.errors.length], [1, 1]);
    assert.equal(run(fixed.text.replace("pritn", "print")).printed, "You pay 25\n");
  } else assert.ok(!result.errors.length && !result.panic && result.printed, label);
  assert.ok(result.errors.length || call("test", text).tests.every((t) => t.passed), label);
  for (const [, from, to, name] of tweaks.matchAll(/data-from="([^"]*)" data-to="([^"]*)">([^<]*)</g)) {
    assert.equal(text.split(plain(from)).length, 2, name);
    const changed = text.replace(plain(from), () => plain(to));
    const { errors, panic } = run(changed);
    outcome[name] = errors.length ? "error" : panic ? "panic" : call("test", changed).tests.every((t) => t.passed) ? "fine" : "failed test";
  }
}
assert.deepEqual(outcome, {
  "Swap var for let": "error", "Swap Sara for Omar": "fine", "Add far too much": "panic", "Make the test easier": "fine", "Count down from 10": "fine",
  "Add a third pet": "fine", "Play harder": "fine", "Forget the dot": "error", "Break the rule": "failed test",
});
const visit = (method, url, body = "") => call("visit", JSON.stringify({ method, url, body }));
assert.equal(run(plain(guide.match(/<div class="sheet"><pre[^>]*>([^]*?)<\/pre>/)[1])).port, 8080);
assert.equal(visit("GET", "/api/square/12").answer.body, '{"n":12,"square":144}');
assert.equal(visit("POST", "/sign", "name=%3Cb%3EAl").answer.status, 303);
assert.match(visit("GET", "/").answer.body, /<li>&lt;b&gt;Al<\/li>/);
assert.deepEqual([visit("GET", "/nothing").answer.status, visit("GET", "/sign").answer.status], [404, 405]);

const pages = Object.fromEntries(["index", "start", "download"].map((name) => [name === "index" ? "/" : "/" + name, readFileSync(file(name + ".html"), "utf8")]));
const ids = (html) => new Set([...html.matchAll(/ id="([^"]+)"/g)].map((m) => m[1]));
for (const [at, html] of Object.entries(pages)) {
  for (const [, link] of html.matchAll(/ (?:href|src)="([#/][^"]*)"/g)) {
    const [path, id] = link.split("#"), to = pages[path || at];
    assert.ok(to ? !id || ids(to).has(id) : existsSync(file(path.slice(1))), `${at}: ${link}`);
  }
  for (const [, name] of html.matchAll(/data-example="(\w+)"/g)) assert.ok(existsSync(file(`examples/${name}.qore`)), name);
}
console.log("ok");
