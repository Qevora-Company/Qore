// The editor of Qore Studio: CodeMirror 6 with the Qore language.
import { EditorView, basicSetup } from "codemirror";
import { EditorState, Compartment } from "@codemirror/state";
import { keymap, hoverTooltip } from "@codemirror/view";
import { indentWithTab } from "@codemirror/commands";
import { StreamLanguage, HighlightStyle, syntaxHighlighting, indentUnit } from "@codemirror/language";
import { setDiagnostics, lintGutter } from "@codemirror/lint";
import { autocompletion } from "@codemirror/autocomplete";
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

const about = (item) => {
  const box = document.createElement("div");
  box.className = "tip";
  const code = box.appendChild(document.createElement("code"));
  code.textContent = item.signature;
  box.appendChild(document.createElement("p")).textContent = item.about.replaceAll("`", "");
  return box;
};

function complete(context) {
  const word = context.matchBefore(/[\w:]*\.?\w*$/);
  if (!word || (word.from === word.to && !context.explicit)) return null;
  const dot = word.text.lastIndexOf(".");
  if (dot >= 0) {
    const known = library.filter((l) => l.method).map((l) => ({ label: l.name, type: "method", info: () => about(l) }));
    const names = new Set(known.map((k) => k.label));
    return { from: word.from + dot + 1, options: [...known, ...METHODS.filter((m) => !names.has(m)).map((label) => ({ label, type: "method" }))], validFor: /^\w*$/ };
  }
  const seen = new Set([...KEYWORDS, ...TYPES, ...BUILTINS]);
  const words = [];
  for (const [w] of context.state.doc.sliceString(0, 200000).matchAll(/\b[A-Za-z_]\w{2,}\b/g)) {
    if (!seen.has(w)) { seen.add(w); words.push({ label: w, type: "variable", boost: -1 }); }
  }
  return {
    from: word.from,
    options: [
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
    const method = m[0].startsWith(".");
    const item = library.find((l) => l.method === method && l.name === m[0].replace(".", ""));
    return item ? { pos: from, end: from + m[0].length, above: true, create: () => ({ dom: about(item) }) } : null;
  }
  return null;
});

const languages = {
  qore: () => [StreamLanguage.define(qoreParser), autocompletion({ override: [complete] }), hover],
  html: () => html(), css: () => css(), js: () => javascript(), json: () => json(), md: () => markdown(), svg: () => html(), lock: () => json(),
};
const look = EditorView.theme({
  "&": { height: "100%", backgroundColor: "transparent", color: "var(--ink)", fontSize: "var(--code-size)" },
  ".cm-scroller": { fontFamily: "var(--mono)", lineHeight: "1.65" },
  ".cm-gutters": { backgroundColor: "transparent", color: "var(--faint)", border: "none" },
  ".cm-activeLine, .cm-activeLineGutter": { backgroundColor: "var(--line)" },
  ".cm-cursor": { borderLeftColor: "var(--red)", borderLeftWidth: "2px" },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "var(--select) !important" },
  "&.cm-focused": { outline: "none" },
});
const readOnly = new Compartment();

/** One editor that shows one of many files. Each keeps its own history. */
export function createEditor(parent, { onChange, onMove, onSave }) {
  const files = new Map();
  let current = null;
  let quiet = false;
  const common = [
    basicSetup, lintGutter(), indentUnit.of("    "), EditorState.tabSize.of(4), syntaxHighlighting(colors), look,
    keymap.of([{ key: "Mod-s", run: () => (onSave(), true) }, indentWithTab]),
    EditorView.updateListener.of((u) => {
      if (u.docChanged && !quiet) onChange(current);
      if (u.selectionSet || u.docChanged) { const p = u.state.selection.main.head, l = u.state.doc.lineAt(p); onMove(l.number, p - l.from + 1); }
    }),
  ];
  const make = (path, doc, extra = []) => EditorState.create({ doc, extensions: [common, languages[path.split(".").pop()]?.() ?? [], extra] });
  const view = new EditorView({ parent });
  const show = (path) => {
    if (current !== null && files.has(current)) files.set(current, view.state);
    current = path;
    quiet = true;
    view.setState(files.get(path));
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
    problems(list) { view.dispatch(setDiagnostics(view.state, list)); },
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
