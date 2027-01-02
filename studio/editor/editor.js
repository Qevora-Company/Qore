// The editor of Qore Studio: CodeMirror 6 with the Qore language.
import { EditorView, basicSetup } from "codemirror";
import { EditorState, Compartment, StateField, StateEffect, Prec } from "@codemirror/state";
import { keymap, hoverTooltip, showTooltip, Decoration, WidgetType, gutter, GutterMarker } from "@codemirror/view";
import { indentWithTab } from "@codemirror/commands";
import { StreamLanguage, HighlightStyle, syntaxHighlighting, indentUnit } from "@codemirror/language";
import { setDiagnostics } from "@codemirror/lint";
import { autocompletion, snippetCompletion } from "@codemirror/autocomplete";
import { unifiedMergeView } from "@codemirror/merge";
import { openSearchPanel } from "@codemirror/search";
import { tags as t } from "@lezer/highlight";
import { html } from "@codemirror/lang-html";
import { css } from "@codemirror/lang-css";
import { javascript } from "@codemirror/lang-javascript";
import { json } from "@codemirror/lang-json";
import { markdown } from "@codemirror/lang-markdown";

const KEYWORDS = "fn let var const if else while for in loop match return break continue struct enum impl mod pub test spawn".split(" ");
const TYPES = "int float bool str text vec task Option Result".split(" ");
const BUILTINS = "print write len clone panic assert float int text_new".split(" ");
const METHODS = "push pop get set len is_empty clear reserve clone to_text to_json append trim lower upper replace parts part contains starts_with ends_with find slice to_int to_float html json_get json_int wait done min max abs sqrt".split(" ");

const qoreParser = {
  startState: () => ({ strings: [], braces: 0 }),
  copyState: (s) => ({ strings: s.strings.map((x) => ({ ...x })), braces: s.braces }),
  // Strings hold `{code}`, which can hold strings again.
  token(stream, state) {
    const top = state.strings.at(-1);
    if (top && !top.code) {
      while (!stream.eol()) {
        const c = stream.next();
        if (c === "\\") stream.next();
        else if (c === '"') { state.strings.pop(); return "string"; }
        else if (c === "{") {
          if (stream.peek() === "{") { stream.next(); continue; }
          if (stream.current().length > 1) { stream.backUp(1); return "string"; }
          top.code = true; top.depth = 0;
          return "brace";
        }
      }
      return "string";
    }
    if (stream.eatSpace()) return null;
    if (stream.match("//")) { stream.skipToEnd(); return "comment"; }
    const c = stream.next();
    if (c === '"') { state.strings.push({ code: false, depth: 0 }); return "string"; }
    if (top) {
      if (c === "{") top.depth++;
      if (c === "}" && top.depth-- === 0) { top.code = false; return "brace"; }
    }
    if (/\d/.test(c)) { stream.match(/^[\d_]*(\.\d+)?([eE][+-]?\d+)?|^x[\da-fA-F_]+/); return "number"; }
    if (/[A-Za-z_]/.test(c)) {
      stream.eatWhile(/\w/);
      const word = stream.current();
      if (word === "true" || word === "false") return "atom";
      if (word === "fn") { state.name = true; return "keyword"; }
      if (state.name) { state.name = false; return "def"; }
      if (stream.match("::", false)) return "namespace";
      const call = stream.match(/^\s*\(/, false);
      if (KEYWORDS.includes(word) && !(call && word === "spawn")) return "keyword";
      if (TYPES.includes(word) && !call) return "typeName";
      if (call) return "variableName.function";
      return /^[A-Z]/.test(word) ? "typeName" : "variableName";
    }
    if (/[+\-*\/%=<>!&|^~?]/.test(c)) return "operator";
    return null;
  },
  tokenTable: { def: t.definition(t.function(t.variableName)), brace: t.special(t.brace), namespace: t.namespace },
  indent(state, after, context) {
    const line = context.lineAt(context.pos, -1);
    const base = /^\s*/.exec(line.text)[0].length;
    const closes = /^\s*[}\])]/.test(after);
    const opens = /[{(\[]\s*(\/\/.*)?$/.test(line.text);
    return Math.max(0, base + (opens ? 4 : 0) - (closes ? 4 : 0));
  },
  languageData: { commentTokens: { line: "//" }, closeBrackets: { brackets: ["(", "[", "{", '"'] }, indentOnInput: /^\s*[}\])]$/ },
};

const colors = HighlightStyle.define([
  { tag: t.keyword, color: "var(--c-key)" },
  { tag: [t.string, t.attributeValue], color: "var(--c-text)" },
  { tag: [t.number, t.bool, t.atom], color: "var(--c-number)" },
  { tag: t.comment, color: "var(--c-note)", fontStyle: "italic" },
  { tag: [t.typeName, t.className], color: "var(--c-type)" },
  { tag: t.namespace, color: "var(--c-space)" },
  { tag: [t.function(t.variableName), t.function(t.propertyName)], color: "var(--c-call)" },
  { tag: t.definition(t.function(t.variableName)), color: "var(--c-call)", fontWeight: "700" },
  { tag: [t.tagName, t.heading], color: "var(--c-key)" },
  { tag: [t.attributeName, t.propertyName], color: "var(--c-call)" },
  { tag: [t.operator, t.punctuation, t.angleBracket], color: "var(--c-mark)" },
  { tag: t.special(t.brace), color: "var(--c-key)", fontWeight: "700" },
  { tag: t.link, color: "var(--c-space)", textDecoration: "underline" },
]);

let library = [];
/** Lines of `qore library`: - `web::get(path: str) -> bool`: About. */
export function setLibrary(markdownText) {
  library = [...markdownText.matchAll(/^- `(\.?)([\w:]+)(\([^`]*)`: (.*)$/gm)].map(([, dot, name, rest, about]) => ({ method: !!dot, name, signature: name + rest, about }));
}

// What the project itself declares, from `setProject`.
let project = [];
let here = "";
/** Names of the project: { kind, name, module, path, line, signature, about, params, type }. */
export function setProject(list) { project = list; }
/** How the open file writes a name of another file. */
const written = (s) => (s.path === here || !s.module ? s.name : `${s.module}::${s.name}`);
const methodsOf = () => project.filter((s) => s.type && s.kind === "fn");
/** The declaration behind a word such as `tools::home`, `.trim` or `total`. */
export function lookUp(word) {
  const method = word.startsWith("."), plain = word.replace(/^\./, "");
  if (method) return methodsOf().find((s) => s.name === plain) ?? project.find((s) => s.kind === "field" && s.name === plain) ?? library.find((l) => l.method && l.name === plain);
  return project.find((s) => !s.type && s.kind !== "field" && written(s) === plain) ?? project.find((s) => s.type && `${s.type}::${s.name}` === plain) ?? library.find((l) => !l.method && l.name === plain);
}

const SNIPPETS = [
  ["fn", "fn ${name}(${}) {\n    ${}\n}", "a function"], ["if", "if ${condition} {\n    ${}\n}", "a choice"], ["for", "for ${i} in 0..${10} {\n    ${}\n}", "count"],
  ["while", "while ${condition} {\n    ${}\n}", "repeat"], ["match", "match ${value} {\n    ${pattern} => ${},\n}", "one of many"], ["struct", "struct ${Name} {\n    ${field}: ${int},\n}", "a type with fields"],
  ["test", "test \"${what it shows}\" {\n    assert(${})\n}", "a test"], ["route", "if web::get(\"${/path}\") {\n    web::html(${page})\n}", "a page of a website"],
  ["server", "web::listen(env::get(\"PORT\", \"8080\").to_int(8080))\nprint(\"Running on http://localhost:{web::port()}\")\nwhile web::next() {\n    if web::get(\"/\") { web::text(\"${Hello}\") }\n}", "a web server"],
].map(([label, template, detail]) => snippetCompletion(template, { label, detail, type: "snippet", boost: 2 }));

const about = (item) => {
  const box = document.createElement("div");
  box.className = "tip";
  const code = box.appendChild(document.createElement("code"));
  code.textContent = item.signature;
  if (item.about) box.appendChild(document.createElement("p")).textContent = item.about.replaceAll("`", "");
  if (item.path) box.appendChild(document.createElement("small")).textContent = `${item.path}, line ${item.line}`;
  return box;
};

function complete(context) {
  const word = context.matchBefore(/[\w:]*\.?\w*$/);
  if (!word || (word.from === word.to && !context.explicit)) return null;
  const dot = word.text.lastIndexOf(".");
  if (dot >= 0) {
    const known = library.filter((l) => l.method).map((l) => ({ label: l.name, type: "method", info: () => about(l) }));
    const own = project.filter((s) => s.kind === "field" || (s.type && s.kind === "fn")).map((s) => ({ label: s.name, type: s.kind === "field" ? "property" : "method", detail: s.type, boost: 3, info: () => about(s) }));
    const names = new Set([...known, ...own].map((k) => k.label));
    return { from: word.from + dot + 1, options: [...own, ...known, ...METHODS.filter((m) => !names.has(m)).map((label) => ({ label, type: "method" }))], validFor: /^\w*$/ };
  }
  const own = project.filter((s) => !s.type && s.kind !== "field" && s.kind !== "test" && (s.path === here || s.open)).map((s) => ({
    label: written(s), type: s.kind === "fn" ? "function" : s.kind === "const" ? "constant" : "type", detail: s.path === here ? "" : s.path, boost: 3, info: () => about(s), apply: s.kind === "fn" ? written(s) + "(" : undefined }));
  const seen = new Set([...KEYWORDS, ...TYPES, ...BUILTINS, ...project.map((s) => s.name)]);
  const words = [];
  for (const [w] of context.state.doc.sliceString(0, 200000).matchAll(/\b[A-Za-z_]\w{2,}\b/g)) {
    if (w === word.text) continue; // What is being written.
    if (!seen.has(w)) { seen.add(w); words.push({ label: w, type: "variable", boost: -1 }); }
  }
  return {
    from: word.from,
    options: [
      ...SNIPPETS, ...own,
      ...library.filter((l) => !l.method).map((l) => ({ label: l.name, type: "function", apply: l.name + "(", info: () => about(l) })),
      ...KEYWORDS.map((label) => ({ label, type: "keyword" })),
      ...TYPES.map((label) => ({ label, type: "type" })),
      ...BUILTINS.map((label) => ({ label, type: "function" })),
      ...words,
    ],
    validFor: /^[\w:]*$/,
  };
}

const hover = hoverTooltip((view, pos) => {
  const line = view.state.doc.lineAt(pos);
  for (const m of line.text.matchAll(/\.?[A-Za-z_][\w:]*/g)) {
    const from = line.from + m.index;
    if (pos < from || pos > from + m[0].length) continue;
    const item = lookUp(m[0]);
    return item ? { pos: from, end: from + m[0].length, above: true, create: () => ({ dom: about(item) }) } : null;
  }
  return null;
});

// ----- help while a call is written -----
/** The call around the cursor: its name, and which argument the cursor is in. */
function callAt(state) {
  const pos = state.selection.main.head, text = state.sliceDoc(Math.max(0, pos - 800), pos);
  let depth = 0, commas = 0, quoted = false;
  for (let i = text.length - 1; i >= 0; i--) {
    const c = text[i];
    if (c === '"' && text[i - 1] !== "\\") { quoted = !quoted; continue; }
    if (quoted) continue;
    if (c === "{" || c === "}" || c === ";") return null;
    if (c === ")" || c === "]") depth++;
    else if (c === "[") { if (depth-- === 0) return null; }
    else if (c === "(") {
      if (depth-- > 0) continue;
      const before = text.slice(0, i), name = /(?:\.|\b)[A-Za-z_][\w:]*$/.exec(before)?.[0];
      return !name || /\b(fn|test)\s+$/.test(before.slice(0, -name.length)) ? null : { name, index: commas, from: pos - text.length + i };
    } else if (c === "," && depth === 0) commas++;
  }
  return null;
}
const signature = StateField.define({
  create: () => null,
  update(old, tr) {
    if (!tr.docChanged && !tr.selection) return old;
    const call = tr.state.selection.main.empty ? callAt(tr.state) : null, item = call && lookUp(call.name);
    if (!item?.signature?.includes("(")) return null;
    if (old?.item === item && old.index === call.index && old.pos === call.from) return old;
    return { item, index: call.index, pos: call.from, above: true, strictSide: false, create: () => ({ dom: signatureDom(item, call.index) }) };
  },
  provide: (f) => showTooltip.from(f),
});
function signatureDom(item, index) {
  const box = document.createElement("div"), code = document.createElement("code");
  box.className = "tip call";
  const open = item.signature.indexOf("("), close = item.signature.lastIndexOf(")");
  const params = item.signature.slice(open + 1, close).split(/,\s*(?![^(]*\))/).filter((p) => p && !/^self\b/.test(p));
  code.append(item.signature.slice(0, open + 1));
  params.forEach((p, i) => { const part = document.createElement(i === index ? "b" : "span"); part.textContent = p; code.append(i ? ", " : "", part); });
  code.append(item.signature.slice(close));
  box.append(code);
  return box;
}

// ----- errors at the end of their line -----
class Lens extends WidgetType {
  constructor(problem) { super(); this.problem = problem; }
  eq(other) { return other.problem.message === this.problem.message && other.problem.repair === this.problem.repair; }
  toDOM() {
    const box = document.createElement("span");
    box.className = "lens";
    box.append(this.problem.message.split("\n")[0].replaceAll("`", ""));
    if (this.problem.repair) {
      const act = document.createElement("button");
      act.textContent = this.problem.repair;
      act.onmousedown = (e) => { e.preventDefault(); this.problem.act(); };
      box.append(act);
    }
    return box;
  }
  ignoreEvent() { return true; }
}
const setLenses = StateEffect.define();
const lenses = StateField.define({
  create: () => Decoration.none,
  update(old, tr) {
    let out = old.map(tr.changes);
    for (const e of tr.effects) if (e.is(setLenses)) {
      const lines = new Map();
      for (const p of e.value) { const end = tr.state.doc.lineAt(Math.min(p.from, tr.state.doc.length)).to; if (!lines.has(end)) lines.set(end, p); }
      out = Decoration.set([...lines].sort((a, b) => a[0] - b[0]).flatMap(([end, p]) => [Decoration.line({ class: "bad-line" }).range(tr.state.doc.lineAt(end).from), Decoration.widget({ widget: new Lens(p), side: 1 }).range(end)]));
    }
    return out;
  },
  provide: (f) => EditorView.decorations.from(f),
});

// ----- play buttons next to `main` and tests -----
let passed = new Map();
const setPassed = StateEffect.define();
class Play extends GutterMarker {
  constructor(name, state) { super(); this.name = name; this.state = state; }
  eq(other) { return other.name === this.name && other.state === this.state; }
  toDOM() {
    const b = document.createElement("span");
    b.className = "play" + (this.state === undefined ? "" : this.state ? " good" : " bad");
    b.title = this.name === "" ? "Run this program" : `Run this test${this.state === undefined ? "" : this.state ? ". It passed." : ". It failed."}`;
    return b;
  }
}
const starts = (line) => { const m = /^(?:fn (main)\(\)|test "((?:[^"\\]|\\.)*)")/.exec(line); return m ? m[2] ?? "" : null; };
const plays = (onPlay) => gutter({
  class: "plays",
  lineMarker(view, block) { const name = starts(view.state.doc.lineAt(block.from).text); return name === null ? null : new Play(name, name === "" ? undefined : passed.get(name)); },
  lineMarkerChange: (u) => u.transactions.some((t) => t.effects.some((e) => e.is(setPassed))),
  initialSpacer: () => new Play(""),
  domEventHandlers: { mousedown(view, block) { const name = starts(view.state.doc.lineAt(block.from).text); if (name !== null) onPlay(name); return name !== null; } },
});

// ----- what Veyra can do with selected code -----
const offers = (onOffer) => StateField.define({
  create: () => null,
  update(old, tr) {
    if (!tr.docChanged && !tr.selection) return old;
    const { from, to, empty } = tr.state.selection.main;
    if (empty || to - from < 3 || !tr.state.sliceDoc(from, to).trim()) return null;
    return { pos: from, above: true, create: () => {
      const box = document.createElement("div");
      box.className = "offers";
      for (const [id, text] of [["explain", "Explain"], ["change", "Change…"], ["test", "Write a test"]]) {
        const b = box.appendChild(document.createElement("button"));
        b.textContent = text;
        b.onmousedown = (e) => { e.preventDefault(); onOffer(id); };
      }
      return { dom: box };
    } };
  },
  provide: (f) => showTooltip.from(f),
});
const wordAt = (view, pos) => {
  const line = view.state.doc.lineAt(pos);
  for (const m of line.text.matchAll(/\.?[A-Za-z_][\w:]*/g)) if (pos >= line.from + m.index && pos <= line.from + m.index + m[0].length) return m[0];
  return "";
};

const languages = {
  qore: () => [StreamLanguage.define(qoreParser), autocompletion({ override: [complete] }), hover, signature],
  html: () => html(), css: () => css(), js: () => javascript(), json: () => json(), md: () => markdown(), svg: () => html(), lock: () => json(),
};

// Lightweight modes for non-Qore projects, without extra runtime packages.
// These are lexical highlighting, not compilers or language servers.
const sourceWords = new Set("abstract as async await break case catch class const continue def defer delete do else elif enum except export extends false fn for foreach from func function go if impl import in include interface let match mod namespace new null package private protected pub public raise return select static struct super switch this throw trait true try type typeof use using var void where while with yield".split(" "));
const fallback = (hash, dash, block) => StreamLanguage.define({
  startState: () => ({ comment: false }),
  token(stream, state) {
    if (state.comment) {
      while (!stream.eol()) {
        if (stream.match("*/")) { state.comment = false; break; }
        stream.next();
      }
      return "comment";
    }
    if (stream.eatSpace()) return null;
    if ((hash && stream.match("#")) || (dash && stream.match("--")) || stream.match("//")) {
      stream.skipToEnd(); return "comment";
    }
    if (block && stream.match("/*")) { state.comment = true; return "comment"; }
    const c = stream.next();
    if (c === '"' || c === "'" || c === "\x60") {
      while (!stream.eol()) {
        const x = stream.next();
        if (x === "\\") stream.next(); else if (x === c) break;
      }
      return "string";
    }
    if (/\d/.test(c)) { stream.eatWhile(/[\w.]/); return "number"; }
    if (/[A-Za-z_$]/.test(c)) {
      stream.eatWhile(/[\w$]/);
      const word = stream.current();
      return sourceWords.has(word) ? "keyword" : /^[A-Z]/.test(word) ? "typeName" : "variableName";
    }
    return /[+\-*/%=<>!&|^~?]/.test(c) ? "operator" : null;
  },
  languageData: { commentTokens: { line: hash ? "#" : dash ? "--" : "//" } },
});
const cLike = fallback(false, false, true);
const hashLike = fallback(true, false, false);
const sqlLike = fallback(false, true, true);
const modeFor = path => {
  const name = path.split(/[\\/]/).pop().toLowerCase();
  const ext = name.split(".").pop();
  if (Object.hasOwn(languages, ext)) return languages[ext]();
  if (["htm", "xhtml", "qhtml", "xml", "vue", "svelte"].includes(ext)) return html();
  if (["mjs", "cjs"].includes(ext)) return javascript();
  if (ext === "jsx") return javascript({ jsx: true });
  if (["ts", "mts", "cts", "tsx"].includes(ext)) return javascript({ typescript: true, jsx: ext === "tsx" });
  if (["markdown", "mdx"].includes(ext)) return markdown();
  if (["jsonc", "webmanifest"].includes(ext)) return json();
  if (["scss", "less"].includes(ext)) return css();
  if (["rs", "c", "h", "cc", "cpp", "cxx", "hpp", "cs", "java", "kt", "kts", "go", "swift", "php", "dart", "zig", "scala", "glsl", "wgsl", "hlsl"].includes(ext)) return cLike;
  if (["py", "pyi", "rb", "sh", "bash", "zsh", "ps1", "toml", "yaml", "yml", "ini", "cfg", "conf", "env", "r", "pl", "ex", "exs"].includes(ext) || ["dockerfile", "makefile", "gemfile", "rakefile", ".gitignore", ".editorconfig"].includes(name)) return hashLike;
  if (["sql", "lua", "hs"].includes(ext)) return sqlLike;
  return [];
};

const look = EditorView.theme({
  "&": { height: "100%", backgroundColor: "transparent", color: "var(--ink)", fontSize: "var(--code-size)" },
  ".cm-scroller": { fontFamily: "var(--mono)", lineHeight: "1.65" },
  ".cm-gutters": { backgroundColor: "var(--deck)", color: "var(--faint)", border: "none" },
  ".cm-activeLine, .cm-activeLineGutter": { backgroundColor: "var(--line)" },
  ".cm-cursor": { borderLeftColor: "var(--red)", borderLeftWidth: "2px" },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "var(--select) !important" },
  "&.cm-focused": { outline: "none" },
});
const readOnly = new Compartment();

/** One editor that shows one of many files. Each keeps its own history. */
export function createEditor(parent, { onChange, onMove, onSave, onPlay, onOffer, onGo }) {
  const files = new Map();
  let current = null;
  let quiet = false;
  const common = [
    basicSetup, lenses, plays(onPlay), offers(onOffer), indentUnit.of("    "), EditorState.tabSize.of(4), syntaxHighlighting(colors), look,
    Prec.highest(keymap.of([{ key: "Mod-i", run: () => (onOffer("change"), true) }, { key: "F12", run: (v) => (onGo(wordAt(v, v.state.selection.main.head)), true) }])),
    EditorView.domEventHandlers({ mousedown(e, v) { if (!(e.ctrlKey || e.metaKey) || e.button) return false; const pos = v.posAtCoords({ x: e.clientX, y: e.clientY }); const word = pos === null ? "" : wordAt(v, pos); if (!word || !lookUp(word)?.path) return false; e.preventDefault(); onGo(word); return true; } }),
    keymap.of([{ key: "Mod-s", run: () => (onSave(), true) }, indentWithTab]),
    EditorView.updateListener.of((u) => {
      if (u.docChanged && !quiet) onChange(current);
      if (u.selectionSet || u.docChanged) { const p = u.state.selection.main.head, l = u.state.doc.lineAt(p); onMove(l.number, p - l.from + 1); }
    }),
  ];
  const make = (path, doc, extra = []) => EditorState.create({ doc, extensions: [common, modeFor(path), extra] });
  const view = new EditorView({ parent });
  const show = (path) => {
    if (current !== null && files.has(current)) files.set(current, view.state);
    current = path;
    here = path.replace(/^changes:/, "");
    quiet = true;
    view.setState(files.get(path));
    view.scrollDOM.scrollTo(0, 0);
    quiet = false;
  };
  const stateOf = (path) => (path === current ? view.state : files.get(path));
  return {
    view,
    has: (path) => files.has(path),
    open(path, text) { if (!files.has(path)) files.set(path, make(path, text)); show(path); },
    /** Changes next to `original`. `text` is what is proposed. */
    compare(path, original, text) {
      files.set(path, make(path.replace(/^changes:/, ""), text, [unifiedMergeView({ original, mergeControls: false }), readOnly.of(EditorState.readOnly.of(true))]));
      show(path);
    },
    text: (path) => stateOf(path)?.doc.toString(),
    /** Replace the content as one step that Ctrl+Z takes back. */
    replace(path, text) {
      const state = stateOf(path);
      if (!state) return;
      const old = state.doc.toString();
      if (old === text) return;
      let a = 0, b = 0;
      while (a < old.length && old[a] === text[a]) a++;
      while (b < old.length - a && b < text.length - a && old[old.length - 1 - b] === text[text.length - 1 - b]) b++;
      const changes = { from: a, to: old.length - b, insert: text.slice(a, text.length - b) };
      if (path === current) { quiet = true; view.dispatch({ changes }); quiet = false; } else files.set(path, state.update({ changes }).state);
    },
    insert(text) { view.dispatch(view.state.replaceSelection(text)); view.focus(); },
    selection: () => view.state.sliceDoc(view.state.selection.main.from, view.state.selection.main.to),
    close(path) { files.delete(path); if (current === path) current = null; },
    rename(from, to) { const s = stateOf(from); if (s) { files.delete(from); files.set(to, make(to, s.doc.toString())); if (current === from) show(to); } },
    problems(list) { view.dispatch(setDiagnostics(view.state, list)); view.dispatch({ effects: setLenses.of(list) }); },
    /** Which tests passed: a map from name to true or false. */
    tests(map) { passed = map; view.dispatch({ effects: setPassed.of(null) }); },
    goTo(line, column = 1) {
      const l = view.state.doc.line(Math.min(Math.max(1, line), view.state.doc.lines));
      const at = Math.min(l.from + column - 1, l.to);
      view.dispatch({ selection: { anchor: at }, effects: EditorView.scrollIntoView(at, { y: "center" }) });
      view.focus();
    },
    find() { openSearchPanel(view); },
    focus: () => view.focus(),
    measure: () => view.requestMeasure(),
  };
}
