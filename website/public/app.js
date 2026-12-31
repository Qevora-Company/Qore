import "/core.js";

import { $, Compiler, Editor, calm, copied, el, paint, plural, seconds } from "/qore.js";

const compiler = new Compiler();
// ---- The editor ----
const health = $("health");
const editor = new Editor(document.querySelector(".sheet"), compiler, "Qore program.", { report, run: () => running || run() });
function show(source) {
  editor.text = source;
  document.querySelector(".scroller").scrollTo(0, 0);
}
function report({ errors, broken }) {
  health.className = errors.length || broken ? "bad" : "";
  health.textContent = broken ?? (errors.length ? `${plural(errors.length, "error")}. Line ${errors[0].line}: ${errors[0].message}` : "No errors");
  $("repair").disabled = !errors.some((e) => e.fixable);
}

// ---- Output ----
const out = $("out"), time = $("time");
const LIMIT = 400_000, HOME = "\x1b[H";
let reel, player, screen;
function clear() {
  clearInterval(player);
  player = reel = undefined;
  screen = { text: "", tail: "", styles: "", row: 0, widest: 0, size: 0, decoder: new TextDecoder() };
  out.textContent = "";
  out.className = "";
  out.style.fontSize = "";
  time.textContent = "";
}
/** Make the widest line fit, within reason. */
function fit(columns) {
  const room = out.clientWidth - (reel ? 16 : 48);
  const most = reel ? Math.min(22, (out.clientHeight - 16) / (reel.rows * 1.32)) : 14;
  out.style.fontSize = Math.max(reel ? 4 : 5, Math.min(most, room / (Math.min(columns, 120) * 0.601))) + "px";
}
const color = (n) => {
  if (n > 231) { const v = 8 + (n - 232) * 10; return `rgb(${v},${v},${v})`; }
  if (n < 16) return ["#000", "#c33", "#3b3", "#b93", "#36c", "#a3a", "#3aa", "#bbb", "#666", "#f55", "#5e5", "#fe5", "#59f", "#f5f", "#5ff", "#fff"][n];
  const step = (v) => (v ? 55 + v * 40 : 0);
  n -= 16;
  return `rgb(${step(Math.floor(n / 36))},${step(Math.floor(n / 6) % 6)},${step(n % 6)})`;
};
function style(codes) {
  const list = codes.split(";").map(Number);
  for (let i = 0; i < list.length; i++) {
    const c = list[i];
    if ((c === 38 || c === 48) && list[i + 1] === 5) { screen.styles += `${c === 38 ? "color" : "background"}:${color(list[i + 2] & 255)};`; i += 2; }
    else if (c === 0) screen.styles = "";
    else if (c === 1) screen.styles += "font-weight:700;";
    else if (c >= 30 && c < 38) screen.styles += `color:${color(c - 30)};`;
    else if (c >= 40 && c < 48) screen.styles += `background:${color(c - 40)};`;
    else if (c >= 90 && c < 98) screen.styles += `color:${color(c - 82)};`;
  }
}
function printed(chunk) {
  if (screen.size > LIMIT) return;
  screen.size += chunk.length;
  let text = screen.tail + screen.decoder.decode(chunk, { stream: true });
  screen.tail = "";
  // "Cursor home" means the program draws one picture over another.
  if (reel || text.startsWith(HOME)) return film(text);
  const cut = text.lastIndexOf("\x1b");
  if (cut >= 0 && !/^\x1b\[[\d;]*[A-Za-z]/.test(text.slice(cut)) && text.length - cut < 24) { screen.tail = text.slice(cut); text = text.slice(0, cut); }
  const piece = document.createDocumentFragment();
  for (const part of text.split(/(\x1b\[[\d;]*[A-Za-z])/)) {
    if (part.startsWith("\x1b[")) { if (part.endsWith("m")) style(part.slice(2, -1) || "0"); continue; }
    if (!part) continue;
    if (screen.styles) { const span = el("span", "", part); span.style.cssText = screen.styles; piece.append(span); } else piece.append(part);
    const lines = part.split("\n");
    lines.forEach((l, i) => { screen.row = (i ? 0 : screen.row) + l.length; screen.widest = Math.max(screen.widest, screen.row); });
  }
  out.append(piece);
  if (screen.size > LIMIT) out.append(el("span", "e", "\nOutput stopped here: the page shows the first 400 KB."));
  fit(screen.widest);
}
function film(text) {
  if (!reel) {
    reel = { frames: [], rows: 1, at: 0 };
    out.className = "reel";
    player = setInterval(turn, 55);
  }
  const parts = (reel.rest ?? "").concat(text).split(HOME);
  reel.rest = parts.pop();
  for (const frame of parts) if (frame) addFrame(frame);
}
function addFrame(frame) {
  frame = frame.replace(/\x1b\[[\d;]*[A-Za-z]/g, "").replace(/\n$/, "");
  const lines = frame.split("\n");
  reel.frames.push(frame);
  if (reel.frames.length === 1) {
    reel.rows = lines.length;
    reel.columns = Math.max(...lines.map((l) => l.length));
    out.textContent = frame;
    fit(reel.columns);
  }
}
function turn() {
  if (calm.matches || document.hidden || !reel.frames.length) return;
  // Wait at the end of what is drawn so far, then go round.
  if (reel.at + 1 >= reel.frames.length && !reel.finished) return;
  reel.at = (reel.at + 1) % reel.frames.length;
  out.textContent = reel.frames[reel.at];
}
new ResizeObserver(() => { if (reel?.columns) fit(reel.columns); else if (screen?.widest) fit(screen.widest); }).observe(out);

// ---- Buttons ----
let running = false;
function busy(on) {
  running = on;
  $("run").firstElementChild.textContent = on ? "Stop" : "Run";
  $("test").disabled = on;
}
function failed({ errors, broken }) {
  if (broken) out.append(el("span", "e", broken));
  if (errors.length) {
    out.style.fontSize = "";
    out.append(el("span", "e", errors.map((e) => e.text).join("\n")));
    time.textContent = `${plural(errors.length, "error")}, so nothing ran`;
  }
  return broken || errors.length;
}
async function run() {
  clear();
  busy(true);
  time.textContent = "Running";
  const { result, took, halted } = await compiler.ask("run", editor.text, printed);
  busy(false);
  if (reel) { if (reel.rest) addFrame(reel.rest); reel.rest = ""; reel.finished = true; }
  if (halted) { time.textContent = "Stopped"; return; }
  if (failed(result)) return;
  if (result.port) out.append(el("span", "c", `\nA server started on port ${result.port}. Nobody can visit it on this page, but you can in the guide.`));
  if (result.panic) {
    if (reel) { clearInterval(player); reel = undefined; out.className = ""; out.append("\n"); }
    out.append(el("span", "e", result.panic));
  } else if (!screen.size) out.append(el("span", "c", "The program finished without printing anything."));
  time.textContent = reel ? `${reel.frames.length} pictures drawn in ${seconds(took)}` : `${result.panic ? "Stopped by an error" : "Finished"} after ${seconds(took)}`;
}
$("run").addEventListener("click", () => (running ? compiler.halt() : run()));
$("test").addEventListener("click", async () => {
  clear();
  busy(true);
  time.textContent = "Testing";
  const { result, took, halted } = await compiler.ask("test", editor.text);
  busy(false);
  if (halted) { time.textContent = "Stopped"; return; }
  time.textContent = "";
  if (failed(result)) return;
  if (!result.tests.length) {
    out.style.whiteSpace = "";
    out.append('This program has no tests yet. Add one:\n\ntest "two and two" {\n    assert(2 + 2 == 4)\n}');
    return;
  }
  for (const t of result.tests) {
    out.append(el("span", t.passed ? "g" : "e", t.passed ? "pass  " : "FAIL  "), `${t.name}\n`);
    if (t.output) out.append(el("span", "e", t.output.replace(/^/gm, "      ").trimEnd() + "\n"));
  }
  const passed = result.tests.filter((t) => t.passed).length;
  time.textContent = `${passed} of ${result.tests.length} passed in ${seconds(took)}`;
});
$("repair").addEventListener("click", async () => {
  const { result, halted } = await compiler.ask("fix", editor.text);
  if (halted) return;
  clear();
  if (result.broken) return void failed(result);
  editor.text = result.text;
  for (const a of result.applied) out.append(el("span", "g", "fixed "), `line ${a.line}: ${a.message}\n`);
  out.append(result.errors.length ? `\n${result.errors.length} left to fix by hand.` : "\nNo errors left. Press Run.");
});
$("share").addEventListener("click", (e) => {
  const packed = btoa(String.fromCharCode(...new TextEncoder().encode(editor.text))).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
  copied(e.currentTarget, `${location.origin}${location.pathname}#code=${packed}`);
});
$("copy").addEventListener("click", (e) => copied(e.currentTarget, $("cmd").textContent));

const tabs = [...document.querySelectorAll("[data-example]")];
const example = async (name) => {
  const reply = await fetch(`/examples/${name}.qore`);
  if (!reply.ok) throw new Error(`${name}: ${reply.status}`);
  return reply.text();
};
let chosen = 0;
async function choose(name) {
  const mine = ++chosen;
  tabs.forEach((t) => t.setAttribute("aria-pressed", t.dataset.example === name));
  if (running) compiler.halt();
  let source;
  try { source = await example(name); } catch { /* Reported below. */ }
  if (mine !== chosen) return;
  if (source === undefined) { health.textContent = "This program could not be loaded. Check your connection."; return; }
  show(source);
  run();
}
tabs.forEach((t) => t.addEventListener("click", () => choose(t.dataset.example)));

function shared() {
  const packed = location.hash.match(/^#code=([\w-]+)$/)?.[1];
  if (!packed) return;
  try { return new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(atob(packed.replaceAll("-", "+").replaceAll("_", "/")), (c) => c.charCodeAt(0))); } catch { return; }
}
/** Someone else's program is shown, but runs only when asked to. */
function open(source) {
  chosen++;
  tabs.forEach((t) => t.setAttribute("aria-pressed", false));
  if (running) compiler.halt();
  clear();
  show(source);
  time.textContent = "Press Run to start this program";
  $("play").scrollIntoView();
}
clear();
const given = shared();
if (given !== undefined) open(given);
else {
  // The compiler loads when the playground is near.
  const near = new IntersectionObserver(([e]) => { if (e.isIntersecting) { near.disconnect(); if (!chosen) choose("donut"); } }, { rootMargin: "400px" });
  near.observe($("play"));
}
addEventListener("hashchange", () => { const source = shared(); if (source !== undefined) open(source); });

// ---- Errors that repair themselves ----
const before = $("before"), faults = $("faults"), mend = $("mend");
const firstFaults = [...faults.children].map((li) => li.cloneNode(true));
let wrong = "";
function sheet(source, marked, name) {
  before.textContent = "";
  let i = 0;
  source.trimEnd().split("\n").forEach((line, n) => {
    const row = el("span", "l");
    row.dataset.n = n + 1;
    if (marked(line, n)) { row.classList.add(name); row.style.setProperty("--i", i++); }
    paint(line || " ", row);
    before.append(row);
  });
}
const showWrong = () => sheet(wrong, (_, n) => [13, 14, 16].includes(n + 1), "bad");
example("mistakes").then((source) => { wrong = source; showWrong(); }, () => { mend.disabled = true; before.textContent = "This program could not be loaded."; });
let mended = false;
mend.addEventListener("click", async () => {
  if (mended) {
    showWrong();
    faults.replaceChildren(...firstFaults.map((li) => li.cloneNode(true)));
    mend.textContent = "Run qore fix";
    mended = false;
    return;
  }
  mend.disabled = true;
  const { result, halted } = await compiler.ask("fix", wrong);
  mend.disabled = false;
  if (halted) return;
  if (result.broken) { faults.replaceChildren(el("li", "", result.broken)); return; }
  const old = wrong.split("\n");
  sheet(result.text, (line, n) => line !== old[n], "ok");
  faults.replaceChildren(...result.applied.map((a) => {
    const li = el("li");
    li.append(el("b", "", `Line ${a.line}`), a.message.replaceAll("`", ""));
    return li;
  }));
  mend.textContent = "Bring the mistakes back";
  mended = true;
});

// ---- Speed ----
const RUNS = [
  ["Comparing two long lists", 213, 864, 668],
  ["Joining text 20 million times", 33, 118, 118],
  ["Writing 6 million numbers as text", 94, 289, 287],
  ["Recursive calls", 181, 284, 373],
  ["Heat spreading on a plate", 143, 191, 192],
  ["Finding primes", 235, 306, 315],
  ["Sorting 2 million numbers", 510, 540, 652],
  ["Multiplying matrices", 165, 173, 707],
  ["Greatest common divisors", 767, 769, 770],
  ["Longest number sequence", 352, 347, 975],
  ["Mandelbrot step counts", 275, 264, 274],
  ["Planets in motion", 290, 268, 269],
];
const bars = $("bars");
const axis = el("div", "axis");
axis.append(el("b", "", "Rust, 1.00"));
bars.append(axis);
const lanes = RUNS.map(([name]) => {
  const row = el("div", "row"), lane = el("div", "lane"), bar = el("i"), value = el("b");
  lane.append(bar, value);
  row.append(el("span", "", name), lane);
  bars.append(row);
  return { bar, value };
});
const picks = [...document.querySelectorAll("[data-against]")];
function compare(against) {
  picks.forEach((p) => p.setAttribute("aria-pressed", p.dataset.against === against));
  RUNS.forEach(([, qore, plain, checked], i) => {
    const ratio = (qore / (against === "plain" ? plain : checked)).toFixed(2);
    lanes[i].bar.style.setProperty("--v", ratio);
    lanes[i].bar.className = ratio < 0.95 ? "fast" : "";
    lanes[i].value.textContent = ratio;
  });
}
picks.forEach((p) => p.addEventListener("click", () => compare(p.dataset.against)));
compare("plain");
