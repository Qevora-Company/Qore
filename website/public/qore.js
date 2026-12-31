// What both pages share: Qore source in color, the compiler, and an editor.
export const $ = (id) => document.getElementById(id);
export const el = (tag, name, text) => {
  const node = document.createElement(tag);
  if (name) node.className = name;
  if (text !== undefined) node.textContent = text;
  return node;
};
export const calm = matchMedia("(prefers-reduced-motion:reduce)");
export const seconds = (ms) => (ms < 1000 ? `${Math.max(1, Math.round(ms))} ms` : `${(ms / 1000).toFixed(1)} s`);
export const plural = (n, word) => `${n} ${n === 1 ? word : word + "s"}`;
export async function copied(button, text) {
  const was = button.textContent;
  try { await navigator.clipboard.writeText(text); button.textContent = "Copied"; } catch { button.textContent = "Could not copy"; }
  setTimeout(() => { button.textContent = was; }, 1600);
}

// ---- Color for Qore source ----
const WORDS = /^(?:fn|let|var|const|struct|enum|impl|match|if|else|for|in|while|loop|return|break|continue|mod|pub|use|test|true|false|self|Self|mut)$/;
const TYPES = /^(?:int|float|bool|str|text|vec|[A-Z]\w*)$/;
// A string may hold `{values}`, and those may hold strings.
const TOKEN = /\/\/.*|"(?:\\.|\{(?:[^{}"]|"[^"]*")*\}|[^"\\])*"?|\b(?:0[xob][\w]+|\d[\d_]*(?:\.\d+)?(?:e[+-]?\d+)?)\b|[A-Za-z_]\w*|\s+|./g;
export function paint(line, target) {
  for (const { 0: token, index } of line.matchAll(TOKEN)) {
    const kind = token.startsWith("//") ? "c" : token[0] === '"' ? "s" : /^\d/.test(token) ? "n" : WORDS.test(token) ? "k" : TYPES.test(token) ? "t"
      : /^\w/.test(token) && line[index + token.length] === "(" ? "f" : "";
    target.append(kind ? el("span", kind, token) : token);
  }
}
for (const pre of document.querySelectorAll("[data-qore]")) {
  const lines = pre.textContent.split("\n");
  pre.textContent = "";
  lines.forEach((line, i) => { if (i) pre.append("\n"); paint(line, pre); });
}

// ---- The compiler, in a worker ----
export class Compiler {
  #worker;
  #next = 0;
  #jobs = new Map();
  #begin() {
    this.#worker = new Worker("/worker.js");
    this.#worker.onmessage = ({ data }) => {
      const job = this.#jobs.get(data.job);
      if (!job) return;
      if (data.chunk) return job.chunk?.(data.chunk);
      this.#jobs.delete(data.job);
      job.done(data);
    };
    this.#worker.onerror = () => {
      for (const [id, job] of this.#jobs) { this.#jobs.delete(id); job.done({ result: { errors: [], broken: "The compiler stopped. Reload the page to try again." }, took: 0 }); }
    };
  }
  /** `what` is check, run, test, fix, or visit for a request to the server that runs. */
  ask(what, source, chunk) {
    if (!this.#worker) this.#begin();
    return new Promise((done) => {
      this.#jobs.set(++this.#next, { chunk, done });
      this.#worker.postMessage({ job: this.#next, what, source });
    });
  }
  halt() {
    this.#worker?.terminate();
    this.#worker = undefined;
    const waiting = [...this.#jobs.values()];
    this.#jobs.clear();
    for (const job of waiting) job.done({ halted: true });
  }
}

// ---- The editor ----
/** Puts an editor into `sheet`. It checks the program a moment after each change. */
export class Editor {
  #paint = el("pre");
  #marks = el("div", "marks");
  #timer = 0;
  #version = 0;
  #leave = false;
  /** `on.report` gets what the check found, and `on.run` is for Ctrl+Enter. */
  constructor(sheet, compiler, label, on) {
    this.compiler = compiler;
    this.on = on;
    this.#paint.ariaHidden = this.#marks.ariaHidden = "true";
    const area = this.area = el("textarea");
    for (const [name, value] of Object.entries({ "aria-label": `${label} Press Escape, then Tab, to leave the editor.`, spellcheck: "false", autocapitalize: "off", autocomplete: "off", autocorrect: "off", wrap: "off" })) area.setAttribute(name, value);
    sheet.replaceChildren(this.#paint, this.#marks, area);
    area.addEventListener("input", () => this.#edited(350));
    area.addEventListener("keydown", (e) => this.#key(e));
  }
  get text() { return this.area.value; }
  set text(source) { this.area.value = source; this.#edited(0); }
  /** Show a program without starting the compiler. */
  quiet(source) { this.area.value = source; this.#draw(); }
  #draw() {
    this.#version++;
    this.#paint.textContent = "";
    this.text.split("\n").forEach((line, i) => {
      if (i) this.#paint.append("\n");
      const row = el("span", "l");
      paint(line, row);
      this.#paint.append(row);
    });
    this.#paint.append("\n");
    this.#marks.textContent = "";
    clearTimeout(this.#timer);
  }
  #edited(wait) {
    this.#draw();
    this.#timer = setTimeout(() => this.check(), wait);
  }
  async check() {
    const mine = this.#version;
    const { result } = await this.compiler.ask("check", this.text);
    if (result && mine === this.#version) this.report(result);
  }
  report(result) {
    const lines = this.text.split("\n");
    this.#marks.textContent = "";
    for (const e of result.errors.slice(0, 100)) {
      const line = [...(lines[e.line - 1] ?? "")];
      // Columns count characters, and a tab is as wide as the next stop.
      const width = (count) => line.slice(0, count).reduce((w, c) => (c === "\t" ? w + 4 - (w % 4) : w + 1), 0);
      const from = width(e.column - 1), to = e.endLine === e.line ? width(e.endColumn - 1) : width(line.length);
      const mark = el("span");
      mark.style.cssText = `left:calc(var(--pad) + ${from}ch);width:${Math.max(to - from, 1)}ch;top:calc(18px + ${e.line - 1}*var(--lh))`;
      this.#marks.append(mark);
    }
    this.on.report?.(result);
  }
  #key(e) {
    const { area } = this;
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); this.on.run(); return; }
    if (e.key === "Escape") { this.#leave = true; return; }
    const plain = !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey;
    if (e.key === "Tab" && plain && !this.#leave) { e.preventDefault(); this.#insert("    "); }
    if (e.key === "Enter" && plain && !e.isComposing) {
      const before = area.value.slice(0, area.selectionStart), line = before.slice(before.lastIndexOf("\n") + 1);
      e.preventDefault();
      this.#insert("\n" + line.match(/^\s*/)[0] + (/[{[(]\s*$/.test(line) ? "    " : ""));
    }
    if (e.key === "}" && area.selectionStart === area.selectionEnd) {
      const at = area.selectionStart, line = area.value.slice(area.value.lastIndexOf("\n", at - 1) + 1, at);
      if (/^\s*    $/.test(line)) area.setSelectionRange(at - 4, at);
    }
    if (e.key !== "Shift") this.#leave = false;
  }
  // Keeps the browser's own undo working, which setting `value` would not.
  #insert(text) {
    const { area } = this;
    if (!document.execCommand("insertText", false, text)) {
      area.setRangeText(text, area.selectionStart, area.selectionEnd, "end");
      this.#edited(350);
    }
  }
}
