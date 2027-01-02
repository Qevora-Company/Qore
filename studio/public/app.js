// The window of Qore Studio. The program behind it is written in Qore.
import { createEditor, setLibrary, setProject, lookUp } from "/editor.js";
import icons from "/icons.js";
import blocks from "/blocks.js";
import { declared, routes } from "/names.js";
import { logo, alive, welcome } from "/welcome.js";

const $ = (id) => document.getElementById(id);
const token = document.querySelector("meta[name=studio]").content;
history.replaceState(null, "", "/?t=" + token);

// ----- small helpers -----
const icon = (name) => `<svg class="i" viewBox="0 0 24 24" aria-hidden="true">${icons[name] ?? ""}</svg>`;
const safe = (text) => String(text).replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
const drawIcons = (root) => root.querySelectorAll("i[data-icon]").forEach((i) => (i.outerHTML = icon(i.dataset.icon)));
/** el("button.go", {onclick}, "text", child): text is never read as HTML. */
function el(kind, props = {}, ...inner) {
  const [tag, ...classes] = kind.split(".");
  const node = Object.assign(document.createElement(tag), props);
  if (classes.length) node.className = classes.join(" ");
  node.append(...inner.filter((x) => x !== null && x !== undefined && x !== false && x !== 0));
  return node;
}
const glyph = (name) => { const t = document.createElement("template"); t.innerHTML = icon(name); return t.content.firstChild; };
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const later = (fn, ms) => { let t; return (...a) => { clearTimeout(t); t = setTimeout(() => fn(...a), ms); }; };
const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
const base = (path) => path.split("/").pop();
async function api(name, body = {}) {
  const r = await fetch("/api/" + name, { method: "POST", headers: { "x-studio": token, "content-type": "application/json" }, body: JSON.stringify(body) });
  if (!r.ok) throw new Error(await r.text());
  return r.json();
}
const waiting = new Map();
/** For work that takes a while: the answer comes over the socket. */
async function job(name, body) {
  const early = {};
  const { job: id } = await api(name, body);
  return new Promise((done) => { if (results.has(id)) { done(results.get(id)); results.delete(id); } else waiting.set(id, done); });
}
const results = new Map();
function toast(text, good = false) {
  const t = el("div.toast" + (good ? ".good" : ""), {}, text);
  $("toasts").append(t);
  setTimeout(() => t.remove(), 5000);
}

// ----- state -----
const S = { sources: new Map(), names: [], routes: [], tests: new Map(), project: "", isProject: false, files: [], all: true, tabs: [], active: null, errors: [], running: false, mode: "", site: "", panel: "files", github: "", veyra: false, git: null, log: "", unsaved: new Set(), closed: new Set(["public"]), plugins: [], commands: [] };
const defaults = { theme: "obsidian", size: 14, ask: true, live: true, github: true, off: [], model: "veyra-kestrel", hello: true, animations: true, compact: false, autoCheck: true, qhtml: true, fastRun: false };
let settings = { ...defaults };
const keep = later(() => api("settings", settings), 250);
const editor = createEditor($("editor"), {
  onChange: (path) => { S.unsaved.add(path); drawTabs(); saveSoon(); readSoon(); },
  onMove: (line, column) => { $("s-place").textContent = `Line ${line}, column ${column}`; S.line = line; drawPath(); },
  onSave: () => save(),
  onPlay: (name) => (name === "" ? run() : run("test", undefined, name)),
  onOffer: (what) => offer(what),
  onGo: (word) => goTo(word),
});

function applySettings() {
  document.documentElement.dataset.theme = settings.theme;
  document.documentElement.dataset.motion = settings.animations ? "full" : "off";
  document.documentElement.dataset.density = settings.compact ? "compact" : "comfortable";
  document.documentElement.style.setProperty("--code-size", settings.size + "px");
  $("model").value = settings.model;
  editor.measure();
}

// ----- what the project declares -----
async function loadSources() {
  S.sources = new Map((await api("sources")).files.map((f) => [f.path, f.content]));
  readNames();
}
function readNames() {
  for (const path of S.tabs) if (path.endsWith(".qore") && !path.startsWith("changes:")) S.sources.set(path, editor.text(path) ?? "");
  const files = [...S.sources].map(([path, content]) => ({ path, content }));
  S.names = declared(files); S.routes = routes(files);
  setProject(S.names);
  $("pages").replaceChildren(...S.routes.filter((r) => r.method === "GET" && !/[:*]/.test(r.address)).map((r) => el("option", { value: (S.site || "http://localhost:8080") + r.address })));
  drawPath();
  if (!$("requests").hidden) drawRequests();
}
const readSoon = later(readNames, 300);
function goTo(word) {
  const found = word && lookUp(word);
  if (found?.path) open(found.path, found.line);
  else if (found) dialog(found.name, el("p", {}, el("code", {}, found.signature)), el("p", {}, found.about.replaceAll("`", "")));
  else toast(word ? `${word} is not declared in this project.` : "Put the cursor on a name first.");
}
/** Where the cursor is: folders, file, and the function around it. */
function drawPath() {
  const path = S.active?.replace("changes:", "");
  $("path").hidden = !path;
  if (!path) return;
  const mine = S.names.filter((n) => n.path === path && n.kind !== "field");
  const now = mine.filter((n) => n.line <= (S.line ?? 1)).pop(), parts = path.split("/"), out = [];
  parts.forEach((p, i) => { if (i) out.push(glyph("chevron-right")); out.push(el("span", {}, p)); });
  if (mine.length) out.push(glyph("chevron-right"), el("button", { title: "Everything in this file (Ctrl Shift O)", onclick: (e) => { const r = e.currentTarget.getBoundingClientRect(); menu(r.left, r.bottom + 4, mine.map((n) => [markOf(n), n.type ? `${n.type}.${n.name}` : n.name, () => open(path, n.line)])); } }, glyph(now ? markOf(now) : "list-tree"), now ? (now.type ? `${now.type}.${now.name}` : now.name) : "Everything here"));
  $("path").replaceChildren(...out);
}
const markOf = (n) => ({ fn: "braces", test: "flask-conical", struct: "package", enum: "package", const: "lock", field: "corner-down-right" })[n.kind];

// ----- files and tabs -----
const kindOf = (path) => path.split(".").pop().toLowerCase();
const fileIcon = (path) => ({ qore: "file-code", qhtml: "globe", html: "globe", css: "palette", js: "braces", json: "braces", md: "file-text" })[kindOf(path)] ?? (/\.(png|jpe?g|gif|webp|svg|ico)$/i.test(path) ? "image" : "file");
async function loadTree() {
  const t = await api("tree");
  S.files = t.files; S.all = t.all;
  loadSources();
  if (S.panel === "files") drawSide();
}
async function open(path, line, column) {
  if (!editor.has(path)) {
    const f = await api("read", { path });
    if (!f.ok) return toast(f.error);
    if (!editor.has(path)) editor.open(path, f.content);
  } else editor.open(path);
  if (!S.tabs.includes(path)) S.tabs.push(path);
  S.active = path;
  drawStage(); showProblems(); editor.tests(S.tests);
  if (line) editor.goTo(line, column);
  else editor.focus();
  return true;
}
function close(path) {
  if (S.unsaved.has(path)) save();
  const at = S.tabs.indexOf(path);
  if (at < 0) return;
  S.tabs.splice(at, 1);
  editor.close(path);
  if (S.active === path) {
    S.active = null;
    const next = S.tabs[Math.min(at, S.tabs.length - 1)];
    if (next) return open(next);
  }
  drawStage();
}
function drawTabs() {
  $("tabs").replaceChildren(...S.tabs.map((path) => {
    const bad = S.errors.some((e) => e.file === path);
    const changes = path.startsWith("changes:");
    const tab = el("div" + (path === S.active ? ".on" : "") + (bad ? ".bad" : "") + (S.unsaved.has(path) ? ".wet" : ""), { title: path, role: "tab", tabIndex: 0, onclick: () => open(path), onauxclick: (e) => e.button === 1 && close(path) },
      glyph(changes ? "eye" : fileIcon(path)), el("span", {}, (changes ? "Changes in " : "") + base(path.replace("changes:", ""))),
      el("button.icon", { title: "Close (Ctrl W)", onclick: (e) => { e.stopPropagation(); close(path); } }, glyph("x")));
    tab.onkeydown = (e) => e.key === "Enter" && open(path);
    return tab;
  }));
}
function drawStage() {
  drawTabs();
  const start = !S.active;
  $("editor").hidden = start; $("view").hidden = !start; $("tabs").hidden = !S.tabs.length; $("center").classList.toggle("bare", !S.tabs.length); drawPath();
  $("s-place").hidden = start;
  $("s-kind").textContent = start ? "" : { qore: "Qore", qhtml: "QHTML · mixed source", html: "HTML", css: "CSS", js: "JavaScript", json: "JSON", md: "Markdown" }[kindOf(S.active)] ?? "Text";
  if (start) drawStart();
  document.querySelectorAll(".row[data-path]").forEach((r) => r.classList.toggle("on", r.dataset.path === S.active));
  drawChips();
}
async function save() {
  const list = [...S.unsaved].filter((p) => !p.startsWith("changes:"));
  S.unsaved.clear();
  for (const path of list) {
    const r = await api("save", { path, content: editor.text(path) }).catch(() => ({ ok: false }));
    if (!r.ok) { S.unsaved.add(path); toast(`${path} could not be saved.`); }
  }
  drawTabs();
  if (!list.length) return;
  if (list.some((p) => /\.(qore|qhtml)$/.test(p))) {
    await check();
    if (settings.autoCheck && S.running && settings.live && S.site && !S.errors.length) restart();
  }
  else if (settings.live && S.site) setTimeout(reloadPage, 120);
  gitSoon();
}
const saveSoon = later(save, 450);
/** Take over what a program changed on the disk. */
async function refresh() {
  for (const path of S.tabs) {
    if (path.startsWith("changes:") || S.unsaved.has(path)) continue;
    const f = await api("read", { path });
    if (f.ok) editor.replace(path, f.content);
  }
}

// ----- checking and Veyra's eyes -----
let checking = 0;
async function check(force = false) {
  const mine = ++checking;
  const active = S.active?.replace("changes:", "") ?? "";
  const mixed = active.endsWith(".qhtml");
  S.checkPaused = !force && !settings.autoCheck;
  if (S.checkPaused || !S.project || !(S.isProject || /\.(qore|qhtml)$/.test(active))) { S.errors = []; return showProblems(); }
  if (mixed && !settings.qhtml) {
    S.errors = [{ message: "QHTML is disabled in Studio settings.", file: "", line: 0 }];
    return showProblems();
  }
  const r = await api("check", { file: active });
  if (mine !== checking) return;
  // Generated QHTML spans must not be used to edit or underline original markup.
  S.errors = mixed ? r.errors.map((e) => ({ ...e, file: "", line: 0, column: 0, fix: null, note: "Generated Qore diagnostic. Use qore page to inspect the generated source." })) : r.errors;
  if (!r.errors.length && r.status !== 0) S.errors = [{ message: r.other.trim() || "Qore could not check this.", file: "", line: 0, column: 0 }];
  showProblems();
  watch();
}
const places = (text) => { const bytes = new TextEncoder().encode(text), d = new TextDecoder(); return (b) => d.decode(bytes.subarray(0, b)).length; };
function showProblems() {
  const n = S.errors.length;
  $("problem-count").textContent = n || "";
  $("s-problems").innerHTML = S.checkPaused ? icon("check") + "Live checks off" : n ? icon("circle-x") + plural(n, "error") : icon("check") + "No errors";
  $("s-problems").classList.toggle("bad", n > 0);
  $("s-problems").hidden = !S.project;
  $("problems").replaceChildren(...(n ? S.errors.map((e) => el("button.problem", { onclick: () => e.file && open(e.file, e.line, e.column) }, glyph("circle-x"),
    el("div", {}, e.message.replaceAll("`", ""), el("small", {}, e.file ? `${e.file}, line ${e.line}  ${e.code ?? ""}` : "", e.note ? "  " + e.note : "")),
    e.fix && el("span.plain", { role: "button", title: e.fix.message, onclick: (x) => { x.stopPropagation(); quickFix(e); } }, glyph("wrench"), "Repair")))
    : [el("div.fine", {}, glyph("check"), S.checkPaused ? "Live diagnostics are disabled. Run still checks your code." : S.project ? "No errors in this project." : "Open a project to see its errors here.")]));
  drawTabs();
  document.querySelectorAll(".row[data-path]").forEach((r) => r.classList.toggle("bad", S.errors.some((e) => e.file === r.dataset.path)));
  if (!S.active || S.active.startsWith("changes:")) return;
  const text = editor.text(S.active) ?? "", at = places(text), end = text.length;
  editor.problems(S.errors.filter((e) => e.file === S.active).map((e) => {
    const from = Math.min(at(e.byte_start), end), to = Math.min(Math.max(at(e.byte_end), from), end);
    return { from, to: to === from ? Math.min(from + 1, end) : to, severity: "error", source: e.code, repair: e.fix ? "Repair" : "", act: () => quickFix(e), message: e.message + (e.note ? "\n" + e.note : ""),
      actions: e.fix ? [{ name: `Repair: ${e.fix.message.replaceAll("`", "")}`, apply: () => quickFix(e) }] : [] };
  }));
}
/** Apply the change that one error suggests. */
async function quickFix(e) {
  await save();
  const byFile = Map.groupBy(e.fix.edits, (x) => x.at.file);
  for (const [path, edits] of byFile) {
    if (!(await open(path))) return;
    let text = editor.text(path);
    const at = places(text);
    const list = edits.map((x) => [at(x.at.byte_start), at(x.at.byte_end), x.replacement]);
    for (const [from, to, words] of list.reverse()) text = text.slice(0, from) + words + text.slice(to);
    editor.replace(path, text);
    S.unsaved.add(path);
  }
  await save();
}

/** Veyra looks at new errors once the person has stopped typing, and asks. */
let seen = "", card = null;
const signature = () => S.errors.map((e) => e.file + e.code + e.message).join("|");
const watch = later(() => {
  if (!settings.ask || S.checkPaused || settings.off.includes("veyra")) return;
  const now = signature();
  if (!now) {
    asked?.remove();
    if (card) { finish(card, "Solved", "There are no errors left."); card = null; }
    seen = "";
    return;
  }
  if (now === seen || S.unsaved.size) return;
  seen = now;
  card?.remove();
  const able = S.errors.filter((e) => e.fix), sure = able.filter((e) => e.fix.certain).length, n = S.errors.length;
  const words = !able.length ? "The fixer has no repair for " + (n === 1 ? "this one." : "these.") + " I can look at the code myself."
    : `The fixer has a repair for ${able.length === n ? (n === 1 ? "it" : "all of them") : `${able.length} of them`}. ${sure === able.length ? "The change is certain." : "Some of it is a guess from the names you use."} Should I run it?`;
  card = say(el("div.card", {}, el("h3", {}, glyph("triangle-alert"), `I see ${plural(n, "error")}`),
    el("ul", {}, ...S.errors.slice(0, 4).map((e) => el("li", {}, e.file && el("button", { onclick: () => open(e.file, e.line, e.column) }, `${e.file}:${e.line}`), e.message.replaceAll("`", ""))), n > 4 && el("li", {}, `and ${n - 4} more`)),
    el("p", {}, words),
    el("footer", {}, able.length && el("button.go", { onclick: runFixer }, "Run the fixer"),
      el("button.plain", { onclick: () => askRepair() }, "Ask Veyra to repair it"),
      el("button.plain", { onclick: () => { finish(card, "Left as it is", "I will not ask again about these errors."); card = null; } }, "No, leave it"))));
  if ($("main").classList.contains("no-right") || $("veyra").hidden) toastAsk(`Veyra sees ${plural(n, "error")}.` + (able.length ? " Run the fixer?" : ""), able.length && el("button.go", { onclick: runFixer }, "Run it"));
}, 900);
let asked = null;
function toastAsk(text, act) {
  asked?.remove();
  const t = (asked = el("div.toast.asks", {}, el("p", {}, text), act, el("button.plain", { onclick: () => showRight("veyra") }, "Look"), el("button.icon", { title: "Close" }, glyph("x"))));
  t.onclick = (e) => e.target.closest("button") && t.remove();
  $("toasts").append(t);
  setTimeout(() => t.remove(), 20000);
}
function finish(node, title, words) {
  node.classList.add("done");
  node.replaceChildren(el("h3", {}, glyph("check"), title), el("p", {}, words));
}
async function runFixer() {
  const mine = card; card = null;
  mine?.querySelectorAll("button").forEach((b) => (b.disabled = true));
  await save();
  const before = S.errors.length, guess = S.errors.some((e) => e.fix && !e.fix.certain);
  const r = await api("fix", { file: S.active?.replace("changes:", "") ?? "", guess });
  await refresh();
  await check();
  const done = r.output.split("\n").filter((l) => l.startsWith("fixed "));
  const list = el("ul", {}, ...done.map((l) => { const [, file, line, what] = /^fixed (.*?):(\d+):\d+: (.*)$/.exec(l) ?? [, "", 0, l]; return el("li", {}, file && el("button", { onclick: () => open(file, +line) }, `${file}:${line}`), what.replaceAll("`", "")); }));
  const node = el("div.card.done", {}, el("h3", {}, glyph("check"), done.length ? `${plural(done.length, "repair")} made` : "Nothing to repair"), list,
    el("p", {}, S.errors.length ? `${plural(S.errors.length, "error")} left of ${before}.` : "No errors are left. Ctrl Z takes a repair back."));
  if (mine) mine.replaceWith(node); else say(node);
  if (S.errors.length) { seen = ""; watch(); } else seen = signature();
}

// ----- Veyra -----
const talk = [];
function say(node) {
  $("talk").append(node);
  $("talk").scrollTop = $("talk").scrollHeight;
  return node;
}
function inline(text) {
  return safe(text).replace(/`([^`]+)`/g, "<code>$1</code>").replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>");
}
/** Veyra's words. Files in the answer become changes to look at. */
function render(text) {
  const out = el("div.say"), files = [];
  for (const part of text.split(/(^```[^\n]*\n[\s\S]*?^```$|^```[^\n]*\n[\s\S]*$)/m)) {
    const m = /^```([^\n]*)\n([\s\S]*?)(?:^```$|$(?![\s\S]))/m.exec(part);
    if (part.startsWith("```") && m) {
      const file = /(?:file=|^\w*\s+)([\w./-]+\.\w+)/.exec(m[1])?.[1], code = m[2];
      // A file without its end would break the project.
      if (file && S.project && /\n?```$/.test(part)) { files.push({ path: file, text: code }); continue; }
      out.append(el("div.code", {}, el("header", {}, el("b", {}, file ?? (m[1] || "Code")),
        el("button", { onclick: () => navigator.clipboard.writeText(code).then(() => toast("Copied", true)) }, "Copy"),
        S.project && el("button", { onclick: () => S.active && editor.insert(code) }, "Insert")), el("pre", {}, code)));
      continue;
    }
    let list = null;
    for (const line of part.split("\n")) {
      if (!line.trim()) { list = null; continue; }
      const item = /^\s*(?:[-*]|\d+\.)\s+(.*)/.exec(line), head = /^#+\s+(.*)/.exec(line);
      if (item) { if (!list) out.append((list = el("ul"))); list.append(el("li", { innerHTML: inline(item[1]) })); continue; }
      list = null;
      out.append(el(head ? "h3" : "p", { innerHTML: inline(head ? head[1] : line) }));
    }
  }
  if (files.length) propose(files);
  return out;
}
const known = (path) => S.files.some((f) => f.path === path);
/** How many lines are new, and how many go away. */
function count(old, now) {
  const left = new Map();
  for (const l of old.split("\n")) left.set(l, (left.get(l) ?? 0) + 1);
  let plus = 0;
  for (const l of now.split("\n")) { if (left.get(l)) left.set(l, left.get(l) - 1); else plus++; }
  return [plus, old ? [...left.values()].reduce((a, b) => a + b, 0) : 0];
}
/** Show what Veyra would change. Nothing is written before the person agrees. */
async function propose(files) {
  await null; // Her words come first.
  const set = [...new Map(files.map((f) => [f.path, f])).values()];
  for (const f of set) {
    f.old = null;
    if (!known(f.path)) continue;
    const r = await api("read", { path: f.path });
    if (!r.ok) return toast(r.error);
    f.old = r.content;
  }
  const look = (f) => {
    const name = "changes:" + f.path;
    editor.compare(name, f.old ?? "", f.text);
    if (!S.tabs.includes(name)) S.tabs.push(name);
    S.active = name;
    drawStage();
  };
  const away = () => set.forEach((f) => S.tabs.includes("changes:" + f.path) && close("changes:" + f.path));
  const words = set.length === 1 ? set[0].path : plural(set.length, "file");
  const node = say(el("div.card", {}, el("h3", {}, glyph("eye"), `Changes in ${words}`),
    el("ul", {}, ...set.map((f) => { const [plus, minus] = count(f.old ?? "", f.text); return el("li", {}, el("button", { title: "Show the changes", onclick: () => look(f) }, f.path), f.old === null && "new", el("i", {}, `+${plus}`), minus > 0 && el("i", {}, `−${minus}`)); })),
    el("p", {}, "Should I write them?"),
    el("footer", {}, el("button.go", { onclick: write }, "Write them"), el("button.plain", { onclick: () => { away(); finish(node, "Not written", "Everything is as it was."); } }, "No"))));
  look(set[0]);
  async function put(f, text) {
    if (!known(f.path)) return api("create", { path: f.path, content: text });
    if (editor.has(f.path)) editor.replace(f.path, text);
    return api("save", { path: f.path, content: text });
  }
  async function write() {
    node.querySelectorAll("button").forEach((b) => (b.disabled = true));
    away();
    const failed = [];
    for (const f of set) if (!(await put(f, f.text)).ok) failed.push(f.path);
    await loadTree(); await open(set[0].path); await check(); gitSoon(); reloadPage();
    finish(node, failed.length ? "Not everything is written" : "Written", failed.length ? `These could not be written: ${failed.join(", ")}.` : S.errors.length ? `There are ${plural(S.errors.length, "error")} now.` : "Qore finds no errors.");
    node.append(el("footer", {}, S.errors.length ? el("button.go", { onclick: () => askRepair() }, "Let Veyra continue") : !S.running && el("button.go", { onclick: () => run() }, "Run it"), el("button.plain", { onclick: undo }, "Undo")));
    if (S.running && settings.live && !S.errors.length) restart();
  }
  async function undo() {
    for (const f of set) {
      if (f.old !== null) { await put(f, f.old); continue; }
      if (S.tabs.includes(f.path)) { S.unsaved.delete(f.path); close(f.path); }
      await api("remove", { path: f.path });
    }
    await loadTree(); await check(); gitSoon(); reloadPage();
    finish(node, "Taken back", "Everything is as it was before.");
  }
}
/** Something to do with the selected code, or at the cursor. */
async function offer(what) {
  if (!S.active || S.active.startsWith("changes:")) return;
  const place = `${S.active}, line ${S.line}`;
  if (what === "explain") return ask("Explain the selected code in a few short sentences.");
  if (what === "test") return ask("Write a good test for the selected code, in the same file.");
  const words = await askText(editor.selection() ? "Change the selected code" : "Write or change something here", place, "", "What should it do?");
  if (words) ask(`${words}\n(At ${place}.)`);
}
/** First things to ask, which fit the project. */
function ideas() {
  const web = S.routes.length > 0 || S.sources.get("main.qore")?.includes("web::listen(");
  const list = web ? ["Explain how this project works", "Add a page with a contact form that stores messages", "Make the design bolder and nicer on phones", "Write tests for the routes"] : ["Explain how this program works", "Write tests for the functions", "Find what is slow and make it faster", "Look for mistakes that the compiler cannot see"];
  return el("div.ideas", {}, ...list.map((t) => el("button", { onclick: () => ask(t) }, glyph("wand-sparkles"), t)));
}
const askRepair = () => ask("Repair the errors that Qore reports. Say in one sentence what was wrong.");
/** `more` and `others`, files that matter too, go along without being shown. */
async function ask(words, more = "", others = []) {
  if (!words.trim()) return;
  showRight("veyra");
  if (!S.veyra) { S.asking = [words, more, others]; return askSignin("veyra"); }
  S.asking = null;
  $("talk").querySelector(".ideas")?.remove();
  await save();
  say(el("div.say.me", {}, words));
  const active = S.active?.replace("changes:", ""), pieces = [words + (more && "\n\n" + more)];
  // Files with errors come first, then the one that is open.
  const wanted = [...new Set([active, ...S.errors.map((e) => e.file)])].filter((p) => p && !p.startsWith("changes:")).slice(0, 3);
  for (const path of others) if (!wanted.includes(path)) wanted.push(path);
  let room = 40000;
  for (const path of wanted) {
    const text = editor.has(path) ? editor.text(path) : (await api("read", { path })).content ?? "";
    if (text.length < room) { pieces.push(`File ${path}:\n\`\`\`\n${text}\n\`\`\``); room -= text.length; }
  }
  const chosen = S.active ? editor.selection() : "";
  if (chosen) pieces.push("Selected:\n" + chosen.slice(0, 4000));
  if (S.errors.length) pieces.push("Errors from Qore:\n" + S.errors.slice(0, 12).map((e) => `${e.file}:${e.line}:${e.column} ${e.message}${e.note ? " (" + e.note + ")" : ""}`).join("\n"));
  const names = S.names.filter((n) => n.kind !== "test" && n.kind !== "field" && !wanted.includes(n.path)).slice(0, 80);
  if (names.length) pieces.push("Declared in other files:\n" + names.map((n) => `${n.path}:${n.line} ${n.open ? "pub " : ""}${n.signature}`).join("\n"));
  if (S.active) pieces.push(`The cursor is in ${active}, line ${S.line ?? 1}.`);
  if (S.log) pieces.push("End of the program's output:\n" + S.log.slice(-1500));
  const dots = say(el("div.think", { ariaLabel: "Veyra is thinking" }, el("b"), el("b"), el("b")));
  $("ask").querySelector(".go").disabled = true;
  const r = await job("veyra", { model: settings.model, talk: [...talk.slice(-6), { role: "user", content: pieces.join("\n\n") }] }).catch((e) => ({ ok: false, error: e.message }));
  $("ask").querySelector(".go").disabled = false;
  dots.remove();
  if (!r.ok) {
    if (r.status === 401) { S.veyra = false; }
    return say(el("div.card", {}, el("h3", {}, glyph("triangle-alert"), "Veyra did not answer"), el("p", {}, r.error), el("footer", {}, r.status === 401 ? el("button.go", { onclick: () => signIn("veyra") }, "Connect again") : el("button.plain", { onclick: () => ask(words, more, others) }, "Try again"))));
  }
  talk.push({ role: "user", content: words }, { role: "assistant", content: r.content.slice(0, 6000) });
  const answer = render(r.content);
  if (answer.childNodes.length) say(answer);
  if (r.cut) say(el("div.card", {}, el("h3", {}, glyph("triangle-alert"), "The answer was too long"), el("p", {}, "Its end is missing, so the last file is left out."), el("footer", {}, el("button.go", { onclick: () => ask("Go on with what is missing.", "Give only the files that were left out or cut off, whole.", others) }, "Go on"))));
}
function askSignin(want) {
  const input = el("input", { placeholder: "qv_…", type: "password", autocomplete: "off" });
  $("talk").querySelector(".signin")?.remove();
  say(el("div.card.signin", {}, el("h3", {}, glyph("sparkles"), "Connect Veyra"), el("p", {}, "Sign in on the Veyra site, and Studio gets its own key. It stays on this computer. Repairs by the fixer work without it."),
    el("footer", {}, el("button.go", { onclick: () => signIn(want) }, "Connect"), el("button.plain", { onclick: (e) => { e.target.hidden = true; e.target.parentNode.append(input, el("button.plain", { onclick: async () => { if (!input.value.trim()) return; await api("veyra-key", { key: input.value }); S.veyra = true; toast("Veyra is connected", true); input.closest(".card").remove(); if (S.asking) ask(...S.asking); } }, "Save key")); input.focus(); } }, "Use an API key"))));
}
const letters = (bytes) => btoa(String.fromCharCode(...bytes)).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
async function signIn(want) {
  const verifier = letters(crypto.getRandomValues(new Uint8Array(32)));
  const challenge = letters(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier))));
  const state = [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");
  const r = await api("signin", { verifier, challenge, state, want });
  if (r.ok) toast("Go on in your browser, then come back."); else dialog("Open this address", el("p", {}, "Copy it into a browser where you use Veyra."), el("input", { value: r.url, readOnly: true }));
}
function drawChips() {
  const now = S.active?.replace("changes:", "");
  $("chips").replaceChildren(...[now && base(now), S.errors.length && plural(S.errors.length, "error")].filter(Boolean).map((t) => el("span", {}, t)));
}

// ----- running -----
function write(text, kind) {
  S.log = (S.log + text).slice(-200000);
  const log = $("log"), low = log.scrollHeight - log.scrollTop - log.clientHeight < 40;
  for (const piece of text.split(/(https?:\/\/[^\s"'<>]+|^qore panic: .*$|[\w./-]+\.qore:\d+:\d+)/m)) {
    if (!piece) continue;
    const at = /^([\w./-]+\.qore):(\d+):(\d+)$/.exec(piece);
    log.append(at ? el("a", { href: "#", onclick: (e) => { e.preventDefault(); open(at[1], +at[2], +at[3]); } }, piece)
      : /^https?:/.test(piece) ? el("a", { href: piece, onclick: (e) => { e.preventDefault(); showPage(piece); } }, piece) : el("span" + (/^qore panic/.test(piece) ? ".bad" : kind ? "." + kind : ""), {}, piece));
  }
  while (log.childNodes.length > 6000) log.firstChild.remove();
  if (low) log.scrollTop = log.scrollHeight;
}
let port = "8080", started = "";
async function run(mode = "run", command, only = "") {
  await save();
  if (mode === "run" && settings.fastRun) mode = "release";
  const mixed = S.active?.endsWith(".qhtml");
  if (mixed && mode !== "command" && !settings.qhtml) return toast("Enable mixed QHTML pages in Settings first.");
  if (mixed && mode === "test") return toast("Run the QHTML page to render it. Page tests are not supported yet.");
  if (mode !== "command") {
    if (!S.project) return;
    await check(true);
    if (S.errors.length && mode !== "test") { showBottom("problems"); watch(); return toast(`Repair ${plural(S.errors.length, "error")} first.`); }
  }
  showBottom("output");
  started = "";
  S.only = only;
  if (mode === "test") { if (only) S.tests.delete(only); else S.tests.clear(); editor.tests(S.tests); }
  write(`${S.log && !S.log.endsWith("\n") ? "\n" : ""}› ${{ run: "Run", release: "Run at full speed", test: only ? `Test "${only}"` : "Test", build: "Build", command }[mode]}\n`, "me");
  const r = await api("run", { mode, file: S.active?.replace("changes:", "") ?? "main.qore", command, port, only });
  if (!r.ok) return write(mode === "command" ? "The command could not start.\n" : "`qore` could not start. Is Qore installed next to Studio?\n", "bad");
  S.mode = mode; setRunning(true);
}
/** Marks next to each test, from what the test run printed. */
function readTests() {
  let good = 0, bad = 0;
  for (const [, how, name] of started.matchAll(/^(ok    |FAILED) (.*)$/gm)) { const fine = how !== "FAILED"; S.tests.set(name.trimEnd(), fine); fine ? good++ : bad++; }
  editor.tests(S.tests);
  if (bad) toast(`${plural(bad, "test")} failed.`); else if (good) toast(good === 1 ? "The test passed" : `All ${good} tests passed`, true);
}
const stop = () => api("stop");
async function restart() { if (!S.running || S.mode === "command") return; S.again = S.mode; await stop(); }
function setRunning(on) {
  S.running = on;
  $("stop").hidden = !on; $("runs").hidden = on || !S.project;
  $("s-run").textContent = on ? (S.site ? "Live at " + S.site.replace(/^https?:\/\//, "") : "Running") : "";
  $("s-run").classList.toggle("on", on);
  $("line").placeholder = on ? "Type something for the program" : "Type a command for this folder";
}
function onOutput(text) {
  started += text;
  write(text);
  const url = /https?:\/\/(?:localhost|127\.0\.0\.1):(\d+)/.exec(started);
  if (url && !S.site && S.mode !== "command") { S.site = url[0]; setRunning(true); readNames(); if (S.routes.some((r) => r.address === "/") || !S.routes.length) showPage(S.site, true); else showRight("requests"); }
}
function onEnded(status) {
  const mode = S.mode, busy = /cannot listen on port \d+: /.test(started);
  S.site = ""; setRunning(false);
  if (S.again) { const again = S.again; S.again = ""; return run(again); }
  if (busy && port !== "0") { port = "0"; write("The port is taken, so another one is used.\n", "me"); return run(mode); }
  write(status === 0 ? "Done.\n" : status === -1 ? "Stopped.\n" : `Ended with status ${status}.\n`, status === 0 ? "good" : "me");
  if (mode === "test") readTests();
  loadTree(); drawNoPage(); if (!$("requests").hidden) drawRequests();
  const panic = /qore panic: (.*) at ([\w./-]+\.qore):(\d+):(\d+)/.exec(started);
  if (panic && settings.ask && !settings.off.includes("veyra")) {
    const [, why, file, line, column] = panic;
    say(el("div.card", {}, el("h3", {}, glyph("triangle-alert"), "The program stopped"), el("p", {}, `${why}, in ${file} line ${line}.`),
      el("footer", {}, el("button.go", { onclick: () => open(file, +line, +column) }, "Go there"), el("button.plain", { onclick: () => ask(`The program stopped with "${why}" at ${file}:${line}. Repair it and say why it happened.`) }, "Ask Veyra to repair it"))));
    if ($("main").classList.contains("no-right") || $("veyra").hidden) toastAsk("Veyra saw the program stop");
  }
}

// ----- preview -----
function showPage(url, own = false) {
  if (!own && !/^https?:\/\/(localhost|127\.0\.0\.1)[:/]/.test(url)) return api("show", { url });
  $("url").value = url;
  $("page").src = url; $("no-page").hidden = true;
  showRight("preview");
}
const reloadPage = () => { if (S.site && $("page").src && $("page").src !== "about:blank") $("page").src = $("url").value; };
function drawNoPage() {
  if (S.site) return;
  $("no-page").hidden = false;
  $("no-page").replaceChildren(glyph("globe"), el("p", {}, "Run a website or API and it shows up here. It loads again while you edit."), S.project ? el("button.go", { onclick: () => run() }, "Run") : "");
}

// ----- requests: try an API without leaving -----
const R = { method: "GET", address: "/", body: "", answer: null };
function drawRequests() {
  const method = el("select", { ariaLabel: "Method", onchange: (e) => { R.method = e.target.value; drawRequests(); } }, ...["GET", "POST", "PUT", "PATCH", "DELETE"].map((m) => el("option", { value: m, selected: m === R.method }, m)));
  const address = el("input", { value: R.address, spellcheck: false, ariaLabel: "Path", oninput: (e) => (R.address = e.target.value) });
  const body = el("textarea", { rows: 5, value: R.body, spellcheck: false, placeholder: '{ "name": "Ann" }', ariaLabel: "Body", oninput: (e) => (R.body = e.target.value) });
  const send = el("button.go", {}, glyph("send"), "Send"), a = R.answer;
  const form = el("form", { onsubmit: (e) => { e.preventDefault(); request(send); } }, el("div.pair", {}, method, address), R.method !== "GET" && body, S.site ? send : el("button.go", { type: "button", onclick: () => run() }, glyph("play"), "Run the program first"));
  let shown = a?.body ?? "";
  try { shown = JSON.stringify(JSON.parse(shown), null, 2); } catch { /* Not JSON. */ }
  $("requests").replaceChildren(S.routes.length ? el("div.ways2", {}, ...S.routes.map((r) => el("button", { title: `${r.path}, line ${r.line}. Right click goes there.`, onclick: () => { Object.assign(R, { method: r.method, address: r.address, answer: null }); drawRequests(); $("requests").querySelector("input").focus(); }, oncontextmenu: (e) => { e.preventDefault(); open(r.path, r.line); } }, el("b", {}, r.method), r.address))) : el("p.fine", {}, "This project answers no addresses yet."),
    form, a && el("div.answer" + (a.ok && a.status < 400 ? "" : ".bad"), {}, el("header", {}, el("b", {}, a.ok ? String(a.status) : "No answer"), el("span", {}, `${a.ms ?? 0} ms`)), el("pre", {}, a.ok ? shown || "(empty)" : a.error)));
}
async function request(button) {
  button.disabled = true;
  const path = R.address.startsWith("/") ? R.address : "/" + R.address, json = /^\s*[[{]/.test(R.body);
  R.answer = await job("request", { method: R.method, url: S.site + path, headers: R.method === "GET" ? "" : `Content-Type: ${json ? "application/json" : "application/x-www-form-urlencoded"}`, body: R.method === "GET" ? "" : R.body }).catch((e) => ({ ok: false, error: e.message }));
  drawRequests();
}

// ----- panels -----
const rails = () => [["files", "files", "Files"], ["search", "search", "Search"], settings.github && ["github", "github", "GitHub"], ["blocks", "layout-template", "Website parts"], ["plugins", "puzzle", "Plugins"], null, ["settings", "settings", "Settings"]];
function drawRail() {
  $("rail").replaceChildren(...rails().filter((r) => r !== false).map((r) => {
    if (!r) return el("span.room");
    const n = r[0] === "github" ? changes().length : 0;
    return el("button" + (S.panel === r[0] && !$("main").classList.contains("no-side") ? ".on" : ""), { title: r[2], onclick: () => panel(r[0], true) }, glyph(r[1]), el("em", {}, n ? String(n) : ""));
  }));
}
function panel(name, toggle) {
  const hidden = $("main").classList.contains("no-side");
  $("main").classList.toggle("no-side", !!toggle && S.panel === name && !hidden);
  S.panel = name;
  drawRail(); drawSide();
}
const tool = (name, title, onclick) => el("button.icon", { title, onclick }, glyph(name));
function drawSide() {
  const [, , title] = rails().filter(Boolean).find((r) => r[0] === S.panel) ?? [, , ""];
  $("side-title").textContent = S.panel === "files" && S.project ? base(S.project) : title;
  $("side-tools").replaceChildren(...(S.panel === "files" && S.project ? [tool("file-plus", "New file", () => create(false)), tool("folder-plus", "New folder", () => create(true)), tool("external-link", "Show in the file manager", () => api("reveal"))] : S.panel === "github" && S.git?.repository ? [tool("refresh-cw", "Look again", () => gitRefresh(true))] : []));
  ({ files: sideFiles, search: sideSearch, github: sideGithub, blocks: sideBlocks, plugins: sidePlugins, settings: sideSettings })[S.panel]($("side-body"));
}
function sideFiles(body) {
  if (!S.project) return body.replaceChildren(el("div.empty", {}, "No project is open.", el("button.go", { onclick: () => newProject() }, "New project"), el("button.plain", { onclick: openFolder }, "Open a folder")));
  const status = new Map(changes().map((c) => [c.path, c.mark]));
  const rows = [];
  for (const f of S.files) {
    const parts = f.path.split("/");
    if (parts.slice(0, -1).some((_, i) => S.closed.has(parts.slice(0, i + 1).join("/")))) continue;
    const shut = S.closed.has(f.path);
    const row = el("button.row" + (kindOf(f.path) === "qore" ? ".qore" : ""), { onclick: () => { if (!f.folder) return open(f.path); shut ? S.closed.delete(f.path) : S.closed.add(f.path); drawSide(); }, oncontextmenu: (e) => { e.preventDefault(); fileMenu(e, f); } },
      glyph(f.folder ? (shut ? "folder" : "folder-open") : fileIcon(f.path)), el("span", {}, base(f.path)), status.has(f.path) && el("b.m", {}, status.get(f.path)));
    row.style.setProperty("--deep", parts.length - 1);
    if (!f.folder) row.dataset.path = f.path;
    row.classList.toggle("on", f.path === S.active);
    row.classList.toggle("bad", S.errors.some((e) => e.file === f.path));
    rows.push(row);
  }
  if (!S.all) rows.push(el("p.label", {}, "Only the first 3,000 files are shown."));
  body.replaceChildren(...rows);
}
function fileMenu(e, f) {
  menu(e.clientX, e.clientY, [
    f.folder && ["file-plus", "New file here", () => create(false, f.path + "/")],
    ["pencil", "Rename", async () => { const to = await askText(`Rename ${base(f.path)}`, "New name", f.path); if (!to || to === f.path) return; const r = await api("rename", { path: f.path, to }); if (!r.ok) return toast(r.error); S.tabs = S.tabs.map((t) => (t === f.path ? to : t)); if (S.active === f.path) S.active = to; editor.rename(f.path, to); await loadTree(); drawStage(); check(); }],
    ["copy", "Copy path", () => navigator.clipboard.writeText(f.path)],
    ["trash-2", "Delete", async () => { if (!(await confirmBox(`Delete ${base(f.path)}?`, f.folder ? "The folder and everything in it are deleted for good." : "The file is deleted for good.", "Delete"))) return; const r = await api("remove", { path: f.path }); if (!r.ok) return toast(r.error); S.tabs.filter((t) => t === f.path || t.startsWith(f.path + "/")).forEach((t) => { S.unsaved.delete(t); close(t); }); await loadTree(); check(); }],
  ]);
}
async function create(folder, start = "") {
  const path = await askText(folder ? "New folder" : "New file", folder ? "Name" : "Name, such as shop.qore or home.qhtml", start);
  if (!path) return;
  const r = await api("create", { path, folder, content: !folder && path.endsWith(".qhtml") ? '<?qore let title = "Qore" ?>\n<h1><?= title ?></h1>\n' : path.endsWith(".html") && path.startsWith("pages/") ? `<h1>${safe(base(path).replace(".html", ""))}</h1>\n` : "" });
  if (!r.ok) return toast(r.error);
  await loadTree();
  if (!folder) open(path);
}
function sideSearch(body) {
  const input = el("input", { placeholder: "Search in all files", value: S.words ?? "" }), found = el("div");
  const go = later(async () => {
    S.words = input.value;
    const r = await api("search", { words: input.value });
    const groups = Map.groupBy(r.found, (f) => f.path);
    found.replaceChildren(...(r.found.length ? [...groups].flatMap(([path, list]) => [el("p.label", {}, `${path}  ${list.length}`), ...list.map((f) => el("button.hit", { title: f.text, onclick: () => open(path, f.line) }, `${f.line}  ${f.text}`))]) : [el("p.empty", {}, input.value ? "Nothing found." : "")]));
  }, 200);
  input.oninput = go;
  body.replaceChildren(el("div.pad", {}, input), found);
  input.focus();
  if (input.value) go();
}
function sideBlocks(body) {
  body.replaceChildren(el("p.empty", {}, "Click a part to put it into the page that is open."), ...(S.project ? [el("div.pad", {}, el("button.plain", { onclick: newPage }, glyph("file-plus"), "Add a page to the website"))] : []),
    ...blocks.map((b) => { const n = el("button.block", { onclick: () => { if (!S.active?.endsWith(".html") || S.active.startsWith("changes:")) return toast("Open an .html file first."); editor.insert(b.html + "\n"); } }); n.innerHTML = `<svg class="art" viewBox="0 0 220 66" preserveAspectRatio="xMidYMid meet">${b.art}</svg><span>${b.name}</span>`; return n; }));
}
/** A page file and the lines in main.qore that show it. */
async function newPage() {
  const name = await askText("New page", "Address of the page, such as about", "");
  const slug = name?.trim().toLowerCase().replace(/[^a-z0-9-]+/g, "-").replace(/^-|-$/g, "");
  if (!slug) return;
  const title = slug[0].toUpperCase() + slug.slice(1).replaceAll("-", " ");
  const r = await api("create", { path: `pages/${slug}.html`, content: `<h1>${title}</h1>\n<p>Write something here.</p>\n` });
  if (!r.ok) return toast(r.error);
  await loadTree();
  if (await open("main.qore")) {
    const code = editor.text("main.qore"), known = /\} else if web::files\(/.exec(code), frame = /fn page\(title: str, content: text\)/.test(code);
    if (known) {
      const answer = frame ? `page("${title}", file::read("pages/${slug}.html"))` : `web::html(file::read("pages/${slug}.html"))`;
      editor.replace("main.qore", code.slice(0, known.index) + `} else if web::get("/${slug}") {\n        ${answer}\n    ` + code.slice(known.index));
      S.unsaved.add("main.qore"); await save();
      toast(`The page is at /${slug}`, true);
    } else toast("The page is made. Add a route for it to main.qore.");
  }
  open(`pages/${slug}.html`, 3);
}
function sideSettings(body) {
  const themes = { obsidian: ["Obsidian", "#111317", "#f1f2f5", "#ed4058"], ink: ["Ink", "#11141b", "#eceff6", "#f5243d"], paper: ["Paper", "#fbfcfe", "#11141b", "#d8112b"], night: ["Night", "#000", "#eceff6", "#f5243d"], reef: ["Reef", "#08202a", "#eceff6", "#6fe3d1"], plum: ["Plum", "#1b1126", "#eceff6", "#ff4f7b"], moss: ["Moss", "#121a14", "#eceff6", "#57d38c"] };
  const change = (key, value) => { settings[key] = value; applySettings(); keep(); drawSide(); if (key === "autoCheck" || key === "qhtml") check(); };
  const flip = (key, label) => el("label.set", {}, el("span", {}, label), el("input.switch", { type: "checkbox", checked: settings[key], onchange: (e) => change(key, e.target.checked) }));
  body.replaceChildren(el("p.label", {}, "Colors"), el("div.themes", {}, ...Object.entries(themes).map(([id, [name, back, ink, dot]]) => { const b = el("button" + (settings.theme === id ? ".on" : ""), { onclick: () => change("theme", id) }, name); b.style.cssText = `background:${back};color:${ink};--dot:${dot}`; return b; })),
    el("p.label", {}, "Editor"), el("label.set", {}, el("span", {}, "Size of code"), el("input", { type: "number", min: 10, max: 28, value: settings.size, onchange: (e) => change("size", Math.min(28, Math.max(10, +e.target.value || 14))) })),
    flip("compact", "Compact workspace"), flip("animations", "Interface animations"), flip("hello", "Play the welcome when Studio opens"),
    el("p.label", {}, "Qore compiler"), flip("autoCheck", "Live compiler diagnostics"), flip("fastRun", "Run in optimized mode"), flip("qhtml", "Enable mixed Qore / HTML pages"),
    flip("live", "Load websites again while I edit"), flip("ask", "Veyra asks when it sees errors"),
    el("p.label", {}, "Connections"),
    el("div.set", {}, el("span", {}, S.veyra ? "Veyra is connected" : "Veyra is not connected"), S.veyra ? el("button.plain", { onclick: async () => { await api("signout", { want: "veyra" }); S.veyra = false; drawSide(); } }, "Remove") : el("button.plain", { onclick: () => signIn("veyra") }, "Connect")),
    el("div.set", {}, el("span", {}, S.github ? `GitHub: ${S.github}` : "GitHub is not connected"), S.github ? el("button.plain", { onclick: async () => { await api("signout", { want: "github" }); S.github = ""; drawSide(); } }, "Remove") : el("button.plain", { onclick: () => signIn("github") }, "Connect")));
}

// ----- plugins -----
async function loadPlugins() {
  S.plugins = (await api("plugins")).plugins; S.commands = [];
  for (const p of S.plugins) {
    if (settings.off.includes(p.folder)) continue;
    try {
      const url = URL.createObjectURL(new Blob([p.code], { type: "text/javascript" }));
      const start = (await import(url)).default;
      URL.revokeObjectURL(url);
      start({
        command: (name, act) => S.commands.push(["puzzle", name, act]),
        block: (b) => blocks.push(b),
        theme: (values) => Object.entries(values).forEach(([k, v]) => document.documentElement.style.setProperty(k, v)),
        text: () => (S.active ? editor.text(S.active) : ""), selection: () => editor.selection(), insert: (t) => editor.insert(t),
        file: () => S.active, open, run, toast: (t) => toast(t, true), ask,
      });
    } catch (e) { toast(`The plugin ${p.name} did not start: ${e.message}`); }
  }
}
function sidePlugins(body) {
  const row = (id, name, about, on, flip, more) => el("div.plug", {}, el("header", {}, glyph(id), el("b", {}, name), el("input.switch", { type: "checkbox", checked: on, ariaLabel: name, onchange: (e) => flip(e.target.checked) })), el("p", {}, about), more);
  const off = (id) => (on) => { settings.off = settings.off.filter((x) => x !== id); if (!on) settings.off.push(id); keep(); drawSide(); if (id !== "veyra") toast("Changes after Studio starts again."); };
  body.replaceChildren(
    row("github", "GitHub", "Clone, commit, pull and push, to any repository of yours.", settings.github, (on) => { settings.github = on; keep(); drawRail(); }),
    row("sparkles", "Veyra", "Sees errors, asks before it runs the fixer, and writes code with you.", !settings.off.includes("veyra"), off("veyra")),
    ...S.plugins.map((p) => row("puzzle", p.name || p.folder, p.about + (p.by ? ` By ${p.by}.` : ""), !settings.off.includes(p.folder), off(p.folder), el("button.plain", { onclick: async () => { if (await confirmBox(`Remove ${p.name}?`, "Its folder is deleted.", "Remove")) { await api("plugin-remove", { name: p.folder }); await loadPlugins(); drawSide(); } } }, "Remove"))),
    el("div.pad", {}, el("p.label", {}, "More plugins"), el("button.plain", { onclick: addPlugin }, glyph("github"), "Add one from GitHub"), el("button.plain", { onclick: () => dialog("Make a plugin", el("p", {}, "A plugin is a repository with two files. plugin.json names it, and its script adds commands, website parts or colors."), el("pre.code", { textContent: '{ "name": "Hello", "about": "Says hello.",\n  "by": "You", "script": "main.js" }' }), el("pre.code", { textContent: 'export default (studio) => {\n  studio.command("Say hello", () =>\n    studio.toast("Hello from " + studio.file()));\n};' })) }, glyph("book-open"), "How to make one")));
}
async function addPlugin() {
  const url = await askText("Add a plugin from GitHub", "Address, such as https://github.com/name/plugin", "");
  if (!url) return;
  if (!(await confirmBox("Do you trust this plugin?", "A plugin can read and change your projects. Add only what you or people you trust made.", "Add it"))) return;
  const r = await job("git-plugin", { url: url.trim(), name: base(url.trim().replace(/\/$/, "").replace(/\.git$/, "")) });
  if (!r.ok) return toast(r.missing ? "Git is not installed." : r.output.trim().split("\n").pop());
  await loadPlugins(); drawSide(); toast("The plugin is added", true);
}

// ----- GitHub -----
function changes() {
  return (S.git?.status ?? "").split("\n").filter((l) => l && !l.startsWith("##")).map((l) => ({ mark: l.slice(0, 2).trim().replace("??", "new"), path: l.slice(3).split(" -> ").pop().replace(/^"|"$/g, "") }));
}
async function gitRefresh(fetchFirst) {
  if (!settings.github || !S.project) { S.git = null; return drawStatus(); }
  if (fetchFirst && S.git?.remote) await job("git-fetch", {});
  S.git = await api("git-state");
  drawStatus(); drawRail();
  if (S.panel === "github" || S.panel === "files") drawSide();
}
const gitSoon = later(() => gitRefresh(), 700);
function drawStatus() {
  $("s-branch").hidden = !S.git?.repository;
  const [, ahead] = /ahead (\d+)/.exec(S.git?.status ?? "") ?? [], [, behind] = /behind (\d+)/.exec(S.git?.status ?? "") ?? [];
  $("s-branch").innerHTML = icon("git-branch") + safe(S.git?.branch ?? "") + (ahead ? ` ↑${ahead}` : "") + (behind ? ` ↓${behind}` : "");
}
async function step(name, body, good) {
  $("side-body").querySelectorAll("button").forEach((b) => (b.disabled = true));
  const r = await job(name, body);
  if (r.ok) { if (good) toast(good, true); } else { write(r.output + "\n", "bad"); toast(r.missing ? "Git is not installed." : explain(r.output)); }
  if (name === "git-pull" || name === "git-branch") { await loadTree(); await refresh(); check(); }
  await gitRefresh();
  return r.ok;
}
function explain(out) {
  if (/could not read Username|Authentication failed|403|Permission/i.test(out)) return S.github ? "GitHub does not let this account do that." : "Connect GitHub first.";
  if (/fetch first|non-fast-forward/i.test(out)) return "GitHub has newer work. Pull first, then push.";
  if (/CONFLICT/.test(out)) return "Both sides changed the same lines. Repair the files marked UU, then commit.";
  if (/nothing to commit/.test(out)) return "There is nothing new to commit.";
  if (/couldn't find remote ref/i.test(out)) return "The repository is still empty. Push first.";
  return out.trim().split("\n").filter((l) => /fatal|error/.test(l)).pop() ?? out.trim().split("\n").pop();
}
function sideGithub(body) {
  const me = S.github ? el("div.who", {}, glyph("github"), el("b", {}, S.github)) : el("button.go", { onclick: () => signIn("github") }, glyph("github"), "Connect GitHub");
  if (!S.project) return body.replaceChildren(el("div.pad", {}, me, el("button.plain", { onclick: cloneRepo }, glyph("download"), "Clone a repository")));
  if (S.git && !S.git.git) return body.replaceChildren(el("p.empty", {}, "Git is not installed. The Qore setup for Windows brings it along."));
  if (!S.git?.repository) return body.replaceChildren(el("div.pad", {}, me, el("p", {}, "This project has no history yet."), el("button.go", { onclick: sendSomewhere }, glyph("upload"), "Put it on GitHub"), el("button.plain", { onclick: () => step("git-init", {}, "History is on") }, "Only keep history here"), el("button.plain", { onclick: cloneRepo }, glyph("download"), "Clone a repository")));
  const list = changes(), words = el("textarea", { rows: 2, placeholder: "What did you change?" });
  const remote = S.git.remote.replace(/^https:\/\/github\.com\//, "").replace(/\.git$/, "");
  const commit = async (push) => { if (!words.value.trim()) return words.focus(); await save(); if (await step("git-commit", { message: words.value }, push ? "" : "Committed")) { if (push) await step("git-push", {}, "Pushed to " + remote); } };
  const branch = el("select", { ariaLabel: "Branch", onchange: async (e) => { if (e.target.value === "+") { const name = await askText("New branch", "Name", ""); if (name) await step("git-branch", { name, create: true }); else drawSide(); } else step("git-branch", { name: e.target.value }); } },
    ...S.git.branches.split("\n").filter(Boolean).map((b) => el("option", { value: b, selected: b === S.git.branch }, b)), el("option", { value: "+" }, "New branch…"));
  if (!S.git.branches) branch.prepend(el("option", { value: S.git.branch, selected: true }, S.git.branch));
  body.replaceChildren(el("div.pad", {}, me, el("div.who", {}, glyph("lock"), el("b", { title: S.git.remote }, remote || "Not on GitHub yet"), el("button.plain", { onclick: sendSomewhere }, remote ? "Change" : "Choose")), branch,
    remote && el("div.pair", {}, el("button.plain", { onclick: async () => { await save(); step("git-pull", {}, "Up to date with " + remote); } }, glyph("download"), "Pull"), el("button.plain", { onclick: () => step("git-push", {}, "Pushed to " + remote) }, glyph("upload"), "Push")),
    words, el("div.pair", {}, el("button.plain", { onclick: () => commit(false), disabled: !list.length }, "Commit"), remote && el("button.go", { onclick: () => commit(true), disabled: !list.length }, "Commit and push"))),
    el("p.label", {}, list.length ? plural(list.length, "change") : "No changes"), ...list.map((c) => el("button.row", { onclick: () => compare(c) }, glyph(fileIcon(c.path)), el("span", {}, c.path), el("b.m", {}, c.mark))),
    ...(S.git.log ? [el("p.label", {}, "History"), ...S.git.log.split("\n").map((l) => l.split("\t")).map(([, who, when, what]) => el("div.row", { title: who }, glyph("git-commit-horizontal"), el("span", {}, what), el("small", {}, when.replace(" ago", ""))))] : []));
}
async function compare(c) {
  await save();
  const now = await api("read", { path: c.path }), old = await api("git-old", { path: c.path });
  const name = "changes:" + c.path;
  editor.compare(name, old.content, now.ok ? now.content : "");
  if (!S.tabs.includes(name)) S.tabs.push(name);
  S.active = name; drawStage();
}
async function chooseRepo(title, extra) {
  return new Promise((done) => {
    const list = el("div.list", {}, el("p.empty", {}, S.github ? "Loading your repositories…" : "Connect GitHub to see your repositories, or paste an address.")), input = el("input", { placeholder: "Search, or paste https://github.com/…" });
    let repos = [];
    const draw = () => list.replaceChildren(...repos.filter((r) => r.name.toLowerCase().includes(input.value.toLowerCase())).slice(0, 60).map((r) => el("button.row", { type: "button", onclick: () => { box.close(); done(r); } }, glyph(r.private ? "lock" : "github"), el("span", {}, r.name), el("small", {}, r.pushed.slice(0, 10)))));
    input.oninput = draw;
    const box = dialog(title, input, list, el("footer", {}, !S.github && el("button.plain", { type: "button", onclick: () => signIn("github") }, "Connect GitHub"), extra?.(done), el("button.go", { type: "button", onclick: () => { const url = input.value.trim(); if (!/^https:\/\//.test(url)) return toast("Paste an address that starts with https://"); box.close(); done({ url, name: base(url.replace(/\/$/, "").replace(/\.git$/, "")) }); } }, "Use this address")));
    box.addEventListener("close", () => done(null), { once: true });
    if (S.github) job("git-repos", {}).then((r) => { if (r.ok) { repos = r.repos; draw(); } else list.replaceChildren(el("p.empty", {}, r.error)); });
  });
}
async function cloneRepo() {
  const repo = await chooseRepo("Clone a repository");
  if (!repo) return;
  toast(`Cloning ${repo.name}…`);
  const r = await job("git-clone", { url: repo.url, name: base(repo.name) });
  if (!r.ok) return toast(r.missing ? "Git is not installed." : explain(r.output));
  openProject(r.path);
}
async function sendSomewhere() {
  const repo = await chooseRepo("Where should this project go?", (done) => S.github && el("button.plain", { type: "button", onclick: async () => {
    $("dialog").close();
    const name = await askText("New repository", "Name. It is private, and you can change that on GitHub.", base(S.project));
    if (!name) return;
    const r = await job("git-create", { name, private: true });
    if (!r.ok) return toast(r.error);
    connect(r);
  } }, "New private repository"));
  if (repo) connect(repo);
}
async function connect(repo) {
  if (await step("git-connect", { url: repo.url }, "")) { toast(`This project now belongs to ${repo.name}. Commit and push to send it.`, true); panel("github"); }
}

// ----- menus and dialogs -----
function menu(x, y, items) {
  const m = $("menu");
  m.replaceChildren(...items.filter(Boolean).map(([name, text, act, key]) => el("button", { role: "menuitem", onclick: () => { m.hidden = true; act(); } }, glyph(name), text, key && el("kbd", {}, key))));
  m.hidden = false;
  m.style.left = Math.min(x, innerWidth - m.offsetWidth - 8) + "px";
  m.style.top = Math.min(y, innerHeight - m.offsetHeight - 8) + "px";
  m.firstChild.focus({ focusVisible: false });
}
addEventListener("pointerdown", (e) => { if (!$("menu").contains(e.target)) $("menu").hidden = true; });
$("page").addEventListener("load", () => ($("menu").hidden = true));
function dialog(title, ...inner) {
  const box = $("dialog");
  if (box.open) box.close();
  box.className = "";
  const last = inner.at(-1);
  const form = el("form", { method: "dialog" }, el("h2", {}, title), ...inner, !(last instanceof HTMLElement && last.tagName === "FOOTER") && el("footer", {}, el("button.go", {}, "Close")));
  box.replaceChildren(form);
  box.showModal();
  return box;
}
const askText = (title, label, value, hint = "") => new Promise((done) => {
  const input = el("input", { value, spellcheck: false, placeholder: hint }); let result = null;
  const box = dialog(title, el("label", {}, label, input), el("footer", {}, el("button.plain", { type: "button", onclick: () => box.close() }, "Cancel"), el("button.go", {}, "OK")));
  box.querySelector("form").onsubmit = () => { result = input.value.trim(); };
  box.addEventListener("close", () => done(result), { once: true });
  input.focus(); input.setSelectionRange(value.lastIndexOf("/") + 1, value.includes(".") ? value.lastIndexOf(".") : value.length);
});
const confirmBox = (title, words, yes) => new Promise((done) => {
  let result = false;
  const box = dialog(title, el("p", {}, words), el("footer", {}, el("button.plain", { type: "button", onclick: () => box.close() }, "Cancel"), el("button.go", { onclick: () => (result = true) }, yes)));
  box.addEventListener("close", () => done(result), { once: true });
});
function chooseFolder(title, start) {
  return new Promise((done) => {
    let here = start, result = null;
    const path = el("input", { value: start ?? "", spellcheck: false }), list = el("div.list"), drives = el("select", { hidden: true, ariaLabel: "Drive", onchange: (e) => go(e.target.value) });
    const go = async (to) => {
      const f = await api("folders", { path: to ?? "" });
      here = f.path; path.value = f.path;
      drives.hidden = f.drives.length < 2; drives.replaceChildren(...f.drives.map((d) => el("option", { value: d, selected: f.path.startsWith(d.slice(0, 2)) }, d)));
      list.replaceChildren(el("button.row", { type: "button", onclick: () => go(f.up) }, glyph("arrow-left"), el("span", {}, "Up")), ...f.folders.map((x) => el("button.row" + (x.project ? ".qore" : ""), { type: "button", onclick: () => go(x.path) }, glyph(x.project ? "package" : "folder"), el("span", {}, x.name), x.project && el("small", {}, "Qore project"))));
    };
    const box = dialog(title, el("div.pair", {}, path, drives), list, el("footer", {}, el("button.plain", { type: "button", onclick: () => box.close() }, "Cancel"), el("button.go", { type: "button", onclick: () => { result = path.value.trim(); box.close(); } }, "Choose this folder")));
    path.onkeydown = (e) => { if (e.key === "Enter") { e.preventDefault(); go(path.value); } };
    box.addEventListener("close", () => done(result), { once: true });
    go(start);
  });
}
const KINDS = [["website", "globe", "Website", "Pages and forms, with a live preview."], ["api", "server", "API", "JSON for apps, and live updates."], ["program", "terminal", "Program", "Runs by itself, very fast."]];
async function newProject(kind = "website") {
  const place = { value: S.places };
  const name = el("input", { value: "my-" + kind, spellcheck: false, pattern: "[A-Za-z_][A-Za-z0-9_\\-]*", required: true }), folder = el("input", { value: place.value, spellcheck: false }), error = el("p.error");
  const kinds = el("div.radio", {}, ...KINDS.map(([id, pic, title]) => el("label", {}, el("input", { type: "radio", name: "kind", value: id, checked: id === kind, onchange: () => { if (/^my-/.test(name.value)) name.value = "my-" + id; } }), glyph(pic), title)));
  const go = el("button.go", { type: "submit" }, "Make it");
  const box = dialog("New project", kinds, el("label", {}, "Name", name), el("label", {}, "Folder", el("div.pair", {}, folder)), error, el("footer", {}, el("button.plain", { type: "button", onclick: () => box.close() }, "Cancel"), go));
  name.select();
  box.querySelector("form").onsubmit = async (e) => {
    e.preventDefault(); go.disabled = true;
    const r = await api("new", { kind: box.querySelector("[name=kind]:checked").value, name: name.value, folder: folder.value });
    go.disabled = false;
    if (!r.ok) return (error.textContent = r.output.replace(/^error: /, "").trim() || "Qore could not start.");
    box.close(); await start(); toast("Your project is ready", true);
  };
}
async function openFolder() { const path = await chooseFolder("Open a folder", S.places); if (path) openProject(path); }
async function openProject(path) {
  await save();
  if (S.running) await stop();
  const r = await api("open", { path });
  if (!r.ok) return toast("This folder is gone.");
  await start();
}
async function closeProject() { await save(); if (S.running) await stop(); await api("close"); await start(); }
const TRIES = ["A portfolio with a contact form", "A todo list API", "A page that shows the time in five cities"];
/** A project from one sentence: Studio makes it, and Veyra fills it. */
async function wish(words) {
  words = words.trim();
  if (!words) return;
  const kind = /\b(api|json|backend|endpoint|server)\b/i.test(words) ? "api" : /\b(game|console|terminal|command line|calculator|script|program)\b/i.test(words) ? "program" : "website";
  const plain = words.toLowerCase().replace(/^(make|build|create|write)( me)?\b/, "").replace(/[^a-z0-9 ]+/g, " ").split(/\s+/).filter((w) => w && !/^(a|an|the|with|that|for|and|of|my|me|in|to|i|want|shows?)$/.test(w)).slice(0, 3).join("-") || "my-" + kind;
  const name = /^[a-z]/.test(plain) ? plain : "my-" + plain;
  for (let n = 1; n < 30; n++) {
    const r = await api("new", { kind, name: n === 1 ? name : `${name}-${n}`, folder: S.places });
    if (r.ok) { await start(); return ask(words, `This ${kind} project is new, so replace the example that is in it.`, S.files.map((f) => f.path).filter((p) => /\.(html|css)$/.test(p)).slice(0, 8)); }
    if (!/exist|not empty/i.test(r.output)) return toast(r.output.replace(/^error: /, "").trim() || "Qore could not start.");
  }
}
function drawStart() {
  const view = $("view"), mark = alive(logo("mark"), view);
  if (S.project) {
    return view.replaceChildren(el("div.start", {}, el("div.hero", {}, el("div", {}, el("h1", {}, base(S.project)), el("p", {}, S.files.length ? "Open a file on the left, or run the project." : "This folder is empty. Make a file to begin.")), mark),
      el("div.ways", {}, el("button.plain", { onclick: () => open("main.qore"), hidden: !S.files.some((f) => f.path === "main.qore") }, glyph("file-code"), "Open main.qore"), el("button.plain", { onclick: () => run() }, glyph("play"), "Run"), el("button.plain", { onclick: closeProject }, glyph("house"), "Close this project"))));
  }
  const input = el("input", { placeholder: "Say what you want, and Veyra builds it", ariaLabel: "What do you want to make?" });
  const recent = S.recent.length ? el("div.olds", {}, ...S.recent.slice(0, 8).map((r) => el("button.old", { title: r.path, onclick: () => openProject(r.path), oncontextmenu: (e) => { e.preventDefault(); menu(e.clientX, e.clientY, [["x", "Take off this list", async () => { S.recent = await api("forget", { path: r.path }); drawStart(); }]]); } }, glyph({ website: "globe", api: "server", program: "terminal" }[r.kind] ?? "folder"), el("div", {}, el("b", {}, base(r.path)), el("small", {}, r.path))))) : el("p", {}, "Projects you open show up here.");
  view.replaceChildren(el("div.start", {}, el("div.hero", {}, el("div", {}, el("h1", {}, "What do you want to make?"), el("p", {}, "Websites, APIs and programs that run at full speed."),
    el("form.wish", { onsubmit: (e) => { e.preventDefault(); wish(input.value); } }, glyph("wand-sparkles"), input, el("button.go", {}, "Build it")),
    el("div.tries", {}, ...TRIES.map((t) => el("button", { type: "button", onclick: () => { input.value = t; input.focus(); } }, t)))), mark),
    el("div.kinds", {}, ...KINDS.map(([id, pic, title, about]) => el("button.kind", { onclick: () => newProject(id) }, glyph(pic), el("b", {}, title), el("span", {}, about)))),
    el("div.two", {}, el("section", {}, el("h2", {}, "Your projects"), recent), el("section.ways", {}, el("h2", {}, "Bring one"), el("button.plain", { onclick: openFolder }, glyph("folder-open"), "Open a folder"), el("button.plain", { onclick: cloneRepo }, glyph("github"), "Clone from GitHub")))));
}
async function developerTool(action) {
  if (!S.project) return;
  const file = S.active || "";
  if (action === "fmt" && !file.endsWith(".qore")) return toast("Open a Qore source file first.");
  await save();
  if (S.unsaved.size) return toast("Save all changes before using the compiler tool.");
  const result = await api("developer", { action, file });
  showBottom("output");
  write("\n$ qore " + action + "\n", "me");
  write((result.output || "") + "\n", result.status === 0 ? "" : "bad");
  if (result.status !== 0) return toast("The compiler tool could not finish.");
  if (action === "fmt") { await refresh(); await check(true); gitSoon(); }
  toast(action === "fmt" ? "File formatted." : action === "lint" ? "Lint complete." : "Reference generated.", true);
}
const commands = () => [
  S.project && ["play", "Run", () => run(), "F5"], S.project && ["zap", "Run at full speed", () => run("release"), "Ctrl F5"], S.project && ["flask-conical", "Run the tests", () => run("test")], S.project && ["package", "Build a program to share", build],
  S.running && ["square", "Stop", stop, "Shift F5"], S.errors.length && ["wrench", "Run the fixer", runFixer], S.project && ["sparkles", "Ask Veyra", () => { showRight("veyra"); $("words").focus(); }],
  S.project && S.active?.endsWith(".qore") && ["file-code", "Format Qore file", () => developerTool("fmt")],
  S.project && ["check", "Lint Qore project", () => developerTool("lint")], S.project && ["book-open", "Generate Qore reference", () => developerTool("doc")],
  S.project && ["file-plus", "New file", () => create(false)], S.project && ["layout-template", "Add a page to the website", newPage], ["folder-plus", "New project", () => newProject()], ["folder-open", "Open a folder", openFolder], ["github", "Clone a repository", cloneRepo],
  S.git?.repository && ["upload", "Push to GitHub", () => step("git-push", {}, "Pushed")], S.git?.repository && ["download", "Pull from GitHub", () => step("git-pull", {}, "Up to date")],
  ["palette", "Colors and settings", () => panel("settings")], ["puzzle", "Plugins", () => panel("plugins")], ["book-open", "Qore library", showLibrary], S.project && ["house", "Close the project", closeProject], ...S.commands,
].filter(Boolean);
async function build() { await run("build"); }
let libraryText = "";
function showLibrary() {
  const input = el("input", { placeholder: "Search the library" }), list = el("div.list");
  const draw = () => list.replaceChildren(...libraryText.split("\n").filter((l) => l.startsWith("- ") && l.toLowerCase().includes(input.value.toLowerCase())).map((l) => el("p.empty", { innerHTML: inline(l.slice(2)) })));
  input.oninput = draw; draw();
  dialog("Qore library", input, list); input.focus();
}
function palette(first = "") {
  const input = el("input", { placeholder: "A file, a name, a command, or something to ask Veyra", spellcheck: false, value: first }), list = el("div.list");
  let at = 0, now = [];
  const draw = () => {
    const words = input.value.toLowerCase().split(/\s+/).filter(Boolean), fits = (t) => words.every((w) => t.toLowerCase().includes(w));
    now = [...commands().filter((c) => fits(c[1])).slice(0, words.length ? 8 : 30), ...S.files.filter((f) => !f.folder && fits(f.path)).slice(0, 40).map((f) => [fileIcon(f.path), f.path, () => open(f.path)]),
      ...(words.length ? S.names.filter((n) => fits(`${n.type}.${n.name} ${n.path}`)).slice(0, 30).map((n) => [markOf(n), n.type ? `${n.type}.${n.name}` : n.name, () => open(n.path, n.line), `${n.path}:${n.line}`]) : []),
      ...(words.length > 1 && S.project ? [["wand-sparkles", `Ask Veyra: ${input.value.trim()}`, () => ask(input.value.trim())]] : [])];
    at = Math.min(at, Math.max(0, now.length - 1));
    list.replaceChildren(...(now.length ? now.map(([pic, text, act, key], i) => el("button.row" + (i === at ? ".on" : ""), { type: "button", onclick: () => { $("dialog").close(); act(); } }, glyph(pic), el("span", {}, text), key && el("kbd", {}, key))) : [el("p.empty", {}, "Nothing fits.")]));
    list.children[at]?.scrollIntoView({ block: "nearest" });
  };
  input.oninput = () => { at = 0; draw(); };
  input.onkeydown = (e) => { if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); at = (at + (e.key === "ArrowDown" ? 1 : -1) + now.length) % now.length; draw(); } if (e.key === "Enter") { e.preventDefault(); const pick = now[at]; if (pick) { $("dialog").close(); pick[2](); } } };
  const box = $("dialog"); if (box.open) box.close();
  box.className = "palette"; box.replaceChildren(el("form", { method: "dialog" }, input, list)); box.showModal(); draw(); input.focus();
}
function showRight(name) {
  $("main").classList.remove("no-right");
  $("veyra").hidden = name !== "veyra"; $("preview").hidden = name !== "preview"; $("requests").hidden = name !== "requests";
  if (name === "requests") drawRequests();
  document.querySelectorAll("[data-right]").forEach((b) => b.classList.toggle("on", b.dataset.right === name));
  $("toggle-right").classList.add("on");
}
function showBottom(name) {
  $("main").classList.remove("no-bottom"); $("center").classList.remove("no-bottom");
  $("problems").hidden = name !== "problems"; $("output").hidden = name !== "output";
  document.querySelectorAll("[data-bottom]").forEach((b) => b.classList.toggle("on", b.dataset.bottom === name));
}

// ----- wiring -----
$("home").onclick = () => { S.active = null; drawStage(); };
$("project").onclick = (e) => { const r = $("project").getBoundingClientRect(); menu(r.left, r.bottom + 4, [["folder-plus", "New project", () => newProject()], ["folder-open", "Open a folder", openFolder], ["github", "Clone from GitHub", cloneRepo], ["house", "Close this project", closeProject], ...S.recent.filter((x) => x.path !== S.project).slice(0, 5).map((x) => ["package", base(x.path), () => openProject(x.path)])]); };
$("find").onclick = palette;
$("run").onclick = () => run();
$("run-more").onclick = () => { const r = $("run-more").getBoundingClientRect(); menu(r.right - 230, r.bottom + 4, [["play", "Run", () => run(), "F5"], ["zap", "Run at full speed", () => run("release"), "Ctrl F5"], ["flask-conical", "Run the tests", () => run("test")], ["package", "Build a program to share", build]]); };
$("stop").onclick = stop;
$("toggle-right").onclick = $("close-right").onclick = () => $("toggle-right").classList.toggle("on", !$("main").classList.toggle("no-right"));
$("toggle-bottom").onclick = () => $("center").classList.toggle("no-bottom");
$("clear").onclick = () => { S.log = ""; $("log").replaceChildren(); };
$("s-problems").onclick = () => showBottom("problems");
$("s-branch").onclick = () => panel("github");
document.querySelectorAll("[data-right]").forEach((b) => (b.onclick = () => showRight(b.dataset.right)));
document.querySelectorAll("[data-bottom]").forEach((b) => (b.onclick = () => showBottom(b.dataset.bottom)));
$("reload").onclick = () => { $("page").src = $("url").value; };
$("url").onkeydown = (e) => { if (e.key === "Enter") showPage(/^https?:/.test(e.target.value) ? e.target.value : S.site + "/" + e.target.value.replace(/^\//, "")); };
$("phone").onclick = () => $("phone").classList.toggle("on", $("screen").classList.toggle("phone"));
$("outside").onclick = () => $("url").value && api("show", { url: $("url").value });
$("model").onchange = (e) => { settings.model = e.target.value; keep(); };
$("ask").onsubmit = (e) => { e.preventDefault(); const words = $("words").value; if ($("ask").querySelector(".go").disabled || !words.trim()) return; $("words").value = ""; ask(words); };
$("words").onkeydown = (e) => { if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); $("ask").requestSubmit(); } };
const typed = []; let typedAt = 0;
$("shell").onsubmit = async (e) => { e.preventDefault(); const text = $("line").value; $("line").value = ""; if (text) typed.push(text); typedAt = typed.length; if (S.running) { write(text + "\n", "me"); await api("type", { text: text + "\n" }); } else if (text && S.project) run("command", text); };
$("line").onkeydown = (e) => { if (e.key === "ArrowUp" || e.key === "ArrowDown") { e.preventDefault(); typedAt = Math.min(typed.length, Math.max(0, typedAt + (e.key === "ArrowUp" ? -1 : 1))); $("line").value = typed[typedAt] ?? ""; } };
addEventListener("keydown", (e) => {
  const mod = e.ctrlKey || e.metaKey, key = e.key.toLowerCase();
  const act = key === "f5" ? (e.shiftKey ? stop : mod ? () => run("release") : () => (S.running ? restart() : run())) : mod && key === "p" ? palette : mod && key === "s" ? save : mod && key === "j" ? () => $("toggle-bottom").click() : mod && key === "b" ? () => $("toggle-right").click() : mod && key === "w" ? () => S.active && close(S.active) : mod && e.shiftKey && key === "o" ? () => $("path").querySelector("button")?.click() : mod && e.shiftKey && key === "f" ? () => panel("search") : null;
  if (act) { e.preventDefault(); e.stopPropagation(); act(); }
}, true);
for (const [id, name, sign, low] of [["grip-side", "--side", 1, 170], ["grip-right", "--right", -1, 260], ["grip-bottom", "--bottom", -1, 90]]) {
  const grip = $(id), flat = id === "grip-bottom", target = $({ "grip-side": "side", "grip-right": "right", "grip-bottom": "bottom" }[id]);
  grip.onpointerdown = (e) => {
    const from = flat ? e.clientY : e.clientX, size = flat ? target.offsetHeight : target.offsetWidth;
    grip.setPointerCapture(e.pointerId); grip.classList.add("on");
    grip.onpointermove = (m) => $("main").style.setProperty(name, Math.min(flat ? innerHeight - 200 : innerWidth - 420, Math.max(low, size + sign * ((flat ? m.clientY : m.clientX) - from))) + "px");
    grip.onpointerup = () => { grip.onpointermove = null; grip.classList.remove("on"); };
  };
}
function listen() {
  const socket = new WebSocket(`ws://${location.host}/events?t=${token}`);
  let up = false;
  socket.onopen = () => { up = true; S.lost = 0; };
  socket.onmessage = async ({ data }) => {
    const m = JSON.parse(data);
    if (m.event === "output") onOutput(m.text);
    else if (m.event === "ended") onEnded(m.status);
    else if (m.event === "job") { if (waiting.has(m.id)) { waiting.get(m.id)(m.result); waiting.delete(m.id); } else results.set(m.id, m.result); }
    else if (m.event === "signin") {
      if (!m.ok) return toast(m.error || "Signing in did not work.");
      if (m.want === "github") S.github = m.login; else S.veyra = true;
      if (m.want !== "github" && S.asking) { $("talk").querySelector(".signin")?.remove(); ask(...S.asking); }
      toast(m.want === "github" ? `GitHub is connected as ${m.login}` : "Veyra is connected", true);
      drawSide();
    }
  };
  socket.onclose = () => { S.lost = (S.lost ?? 0) + 1; if (S.lost === 8) toast("Qore Studio has stopped. Start it again."); setTimeout(listen, Math.min(400 * S.lost, 4000)); };
}
async function start() {
  const s = await api("state");
  S.tabs.slice().forEach((t) => editor.close(t));
  Object.assign(S, { project: s.project, isProject: s.is_project, recent: s.recent, places: s.places, github: s.github, veyra: s.veyra, tabs: [], active: null, errors: [], git: null, site: "", log: "", again: "" });
  settings = { ...defaults, ...s.settings };
  S.sources = new Map(); S.names = []; S.routes = []; S.tests = new Map(); Object.assign(R, { method: "GET", address: "/", body: "", answer: null });
  seen = ""; card = null; talk.length = 0; port = "8080";
  $("log").replaceChildren(); $("talk").replaceChildren(); $("page").removeAttribute("src");
  applySettings(); setRunning(s.running);
  document.title = s.project ? `${base(s.project)} · Qore Studio` : "Qore Studio";
  $("project").hidden = !s.project; $("project").replaceChildren(el("span", {}, s.project ? base(s.project) : ""), glyph("chevron-down"));
  S.version = s.version; $("s-qore").textContent = s.version ? "Qore " + s.version : "Qore was not found";
  $("center").classList.toggle("no-bottom", !s.project); $("main").classList.toggle("no-side", !s.project); $("main").classList.toggle("no-right", !s.project); $("toggle-right").classList.toggle("on", !!s.project);
  drawRail(); drawNoPage(); showProblems(); drawStatus();
    if (s.project) { await loadTree(); const first = S.files.find((f) => f.path === "main.qore") ?? S.files.find((f) => /\.(qore|qhtml)$/.test(f.path)); if (first) await open(first.path); else drawStage(); check(); gitRefresh(); } else { S.files = []; drawStage(); }
  drawSide();
  if (s.project && !$("talk").children.length) { await loadSources(); say(render("Hi, I am Veyra. I watch this project while you write. When something breaks I tell you, and I ask before I change anything.")); say(ideas()); }
}
drawIcons(document);
$("home").prepend(logo("mini"));
$("welcome").firstChild.append(logo("mark"));
// Leaving the window could mean closing it, so nothing waits to be saved.
document.addEventListener("pointerleave", () => S.unsaved.size && save());
addEventListener("blur", () => S.unsaved.size && save());
listen();
await start();
if (settings.hello && settings.animations && !matchMedia("(prefers-reduced-motion: reduce)").matches && !sessionStorage.welcomed) {
  sessionStorage.welcomed = "1";
  // The window shows the page once it has loaded.
  if (document.readyState !== "complete") await new Promise((go) => addEventListener("load", go, { once: true }));
  welcome(S.version, () => $("view").querySelector(".mark")?.getClientRects().length && !$("view").hidden ? $("view").querySelector(".mark") : $("home").querySelector("svg"));
} else $("welcome").remove();
loadPlugins();
api("library").then((l) => { libraryText = l.text; setLibrary(l.text); });
