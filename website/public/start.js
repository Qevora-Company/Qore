import { $, Compiler, Editor, calm, copied, el, plural, seconds } from "/qore.js";

const all = (query, from = document) => [...from.querySelectorAll(query)];

// ---- The logo, in ten pieces ----
// Each piece knows which way it flies from the middle of the logo.
for (const group of all(".burst, .build g, .whole")) {
  all("path", group).forEach((path, i) => {
    const box = path.getBBox(), x = box.x + box.width / 2 - 768 || 1, y = box.y + box.height / 2 - 590 || 1, far = Math.hypot(x, y);
    // The one in the middle has nowhere to go but up.
    path.style.setProperty("--x", far < 40 ? 0.15 : x / far);
    path.style.setProperty("--y", far < 40 ? -1 : y / far);
    path.style.setProperty("--turn", `${((i * 7) % 5) - 2}deg`);
    path.style.setProperty("--i", i);
  });
}
const burst = document.querySelector(".burst"), pieces = all("path", burst);
let pointer = 0, drifting = false;
function drift(now) {
  drifting = !calm.matches && scrollY < innerHeight;
  // Scrolling pulls the pieces further apart.
  const spread = 34 + 220 * Math.max(0, scrollY / innerHeight);
  pieces.forEach((p, i) => p.style.setProperty("--far", `${(spread + 26 * Math.sin(now / 1300 + i * 1.7) + pointer * ((i % 3) + 1) * 16).toFixed(1)}`));
  if (drifting) requestAnimationFrame(drift);
}
addEventListener("pointermove", (e) => { pointer = e.clientX / innerWidth - 0.5; }, { passive: true });

// ---- How far the reader is ----
const chapters = all(".chapter"), links = all("aside li"), parts = all(".build g + g path");
const wide = matchMedia("(min-width:821px)");
let current = -1, reached = 0;
function follow() {
  if (!drifting && !calm.matches && scrollY < innerHeight) requestAnimationFrame(drift);
  const line = innerHeight * 0.45;
  const now = chapters.findLastIndex((c) => c.getBoundingClientRect().top < line);
  const done = chapters.filter((c) => c.getBoundingClientRect().bottom < innerHeight * 0.8).length;
  if (done > reached) {
    reached = done;
    parts.forEach((p, i) => p.classList.toggle("in", i < reached));
    links.forEach((l, i) => l.classList.toggle("in", i < reached));
  }
  if (now !== current) {
    current = now;
    links.forEach((l, i) => (i === now ? l.firstChild.setAttribute("aria-current", "step") : l.firstChild.removeAttribute("aria-current")));
    $("where").textContent = links[Math.max(now, 0)].textContent;
  }
}
let asked = false;
addEventListener("scroll", () => { if (!asked) { asked = true; requestAnimationFrame(() => { asked = false; follow(); }); } }, { passive: true });
// The list of steps is always there on a wide screen, and folded on a phone.
const fold = () => { $("steps").open = wide.matches; };
wide.addEventListener("change", fold);
fold();
$("steps").addEventListener("click", (e) => { if (!wide.matches && e.target.closest("li a")) $("steps").open = false; });
addEventListener("click", (e) => { if (!wide.matches && !e.target.closest("#steps")) $("steps").open = false; });
new IntersectionObserver(([e], me) => { if (e.isIntersecting) { e.target.classList.add("in"); me.disconnect(); } }, { threshold: 0.35 }).observe(document.querySelector(".whole"));

// ---- Windows, Mac or Linux ----
function system(name) {
  for (const b of all("[data-pick]")) b.setAttribute("aria-pressed", b.dataset.pick === name);
  for (const part of all("[data-os]")) part.hidden = !part.dataset.os.split(" ").includes(name);
}
system(/Mac OS X/.test(navigator.userAgent) ? "mac" : /Linux|X11/.test(navigator.userAgent) && !/Android/.test(navigator.userAgent) ? "linux" : "windows");
for (const b of all("[data-pick]")) {
  b.addEventListener("click", () => {
    // What is above may change its height; the button must stay under the finger.
    const before = b.getBoundingClientRect().top;
    system(b.dataset.pick);
    scrollBy({ top: b.getBoundingClientRect().top - before, behavior: "instant" });
  });
}

// ---- Commands ----
const seen = new IntersectionObserver((entries) => {
  for (const { isIntersecting, target } of entries) if (isIntersecting) { seen.unobserve(target); target.classList.replace("wait", "play"); }
}, { threshold: 0.6 });
for (const tape of all(".tape")) {
  const pre = tape.firstElementChild, commands = all(".cmd1", pre);
  const text = commands.map((c) => c.textContent).join("\n");
  tape.querySelector("button").addEventListener("click", (e) => copied(e.currentTarget, text));
  let at = 150;
  for (const node of [...pre.childNodes]) {
    if (node.nodeType === Node.TEXT_NODE) {
      if (!node.data.trim()) continue;
      const line = el("span", "said", node.data);
      line.style.setProperty("--at", at);
      node.replaceWith(line);
      at += 400;
    } else {
      node.style.setProperty("--at", at);
      node.style.setProperty("--n", node.textContent.length + 2);
      at += (node.textContent.length + 2) * 28 + 350;
    }
  }
  tape.classList.add("wait");
  seen.observe(tape);
}

// ---- Programs to try ----
const compiler = new Compiler();
let stop;
function wrong(out, { errors, broken }) {
  if (broken || errors.length) out.append(el("span", "e", broken ?? errors.map((e) => e.text).join("\n")));
  return broken || errors.length;
}
function attempt(box) {
  const start = box.firstElementChild.textContent, label = box.dataset.label;
  const scroller = el("div", "scroller"), sheet = el("div", "sheet"), bar = el("div", "bar"), out = el("pre", "answer"), note = el("p");
  note.role = "status";
  out.tabIndex = 0;
  out.ariaLabel = "Output";
  scroller.append(sheet);
  box.replaceChildren(scroller, bar, out);
  const actions = { run, test, fix };
  const [main] = box.dataset.do.split(" ");
  const editor = new Editor(sheet, compiler, `${label}.`, { run: actions[main] });
  editor.quiet(start);
  const buttons = box.dataset.do.split(" ").map((what) => {
    const b = el("button", `btn ${what === main ? "red" : "dim"}`, { run: "Run", test: "Test", fix: "Fix" }[what]);
    b.addEventListener("click", () => (stop ? compiler.halt() : actions[what]()));
    return b;
  });
  const reset = el("button", "btn dim", "Reset");
  reset.addEventListener("click", () => { editor.quiet(start); out.textContent = note.textContent = ""; press(); });
  bar.append(...buttons, reset, note);

  const tweaks = box.nextElementSibling?.matches(".tweaks") ? all("button", box.nextElementSibling) : [];
  const press = (one) => tweaks.forEach((t) => t.setAttribute("aria-pressed", t === one));
  for (const t of tweaks) {
    t.setAttribute("aria-pressed", false);
    t.addEventListener("click", () => {
      editor.quiet(start.replace(t.dataset.from, () => t.dataset.to));
      press(t);
      actions[main]();
    });
  }

  async function work(what, chunk) {
    if (stop) return;
    stop = true;
    buttons[0].textContent = "Stop";
    out.textContent = "";
    note.textContent = "Working";
    const reply = await compiler.ask(what, editor.text, chunk);
    stop = false;
    buttons[0].textContent = { run: "Run", test: "Test" }[main];
    note.textContent = reply.halted ? "Stopped" : "";
    if (reply.result) editor.report(reply.result);
    return reply.result && !wrong(out, reply.result) ? reply : undefined;
  }
  async function run() {
    const decoder = new TextDecoder();
    let size = 0;
    const reply = await work("run", (chunk) => { if ((size += chunk.length) < 100_000) out.append(decoder.decode(chunk, { stream: true })); });
    if (!reply) return;
    const { result, took } = reply;
    if (result.panic) out.append(el("span", "e", result.panic));
    else if (result.port) out.append(el("span", "c", "This server has no visitors here. “Put up a website” has a browser for it."));
    else if (!size) out.append(el("span", "c", "It ran, and printed nothing."));
    note.textContent = `${result.panic ? "Stopped by an error" : "Done"} after ${seconds(took)}`;
  }
  async function test() {
    const reply = await work("test");
    if (!reply) return;
    const { tests } = reply.result;
    for (const t of tests) {
      out.append(el("span", t.passed ? "g" : "e", t.passed ? "pass  " : "FAIL  "), `${t.name}\n`);
      if (t.output) out.append(el("span", "e", t.output.replace(/^/gm, "      ").trimEnd() + "\n"));
    }
    note.textContent = tests.length ? `${tests.filter((t) => t.passed).length} of ${tests.length} passed` : "There are no tests";
  }
  async function fix() {
    if (stop) return;
    const { result } = await compiler.ask("fix", editor.text);
    if (!result) return;
    out.textContent = note.textContent = "";
    if (result.broken) return void wrong(out, result);
    editor.text = result.text;
    for (const a of result.applied) out.append(el("span", "g", "fixed "), `line ${a.line}: ${a.message}\n`);
    if (result.errors.length) { out.append("\n"); wrong(out, result); note.textContent = `${plural(result.errors.length, "error")} left for you`; }
    else note.textContent = "No errors left";
  }
}
all(".try").forEach(attempt);

// ---- A server and a browser ----
const site = document.querySelector(".site"), frame = $("page"), address = $("address"), log = $("log"), served = $("served");
// The server has the compiler to itself, so other programs do not stop it.
const host = new Compiler();
const sheet = site.querySelector(".sheet"), first = sheet.textContent;
const shop = new Editor(sheet, host, "The website’s program.", { run: serve, report({ errors }) { if (errors.length && !up) served.textContent = `Line ${errors[0].line}: ${errors[0].message}`; } });
shop.quiet(first);
let up = false, trail = [], place = "/", turn = 0;
shop.area.addEventListener("input", () => { if (up) { $("serve").textContent = "Restart"; served.textContent = "Restart to use your changes"; } });

function screen(html, type = "text/html") {
  if (!type.startsWith("text/html")) {
    const pre = el("pre", "", html);
    pre.style.cssText = "font:16px/1.5 monospace;margin:20px;white-space:pre-wrap;overflow-wrap:anywhere";
    html = pre.outerHTML;
  }
  frame.srcdoc = `<!doctype html><meta name="color-scheme" content="light">${html}`;
}
function away(message) { screen(message, "text/plain"); }
async function serve() {
  const mine = ++turn;
  host.halt();
  up = false;
  $("serve").textContent = "Restart";
  served.textContent = "Starting";
  log.textContent = "";
  trail = [];
  let said = "";
  const decoder = new TextDecoder();
  // A program that never waits for a visitor would run for ever.
  const late = setTimeout(() => { if (mine === turn && !up) { host.halt(); served.textContent = "It did not wait for visitors, so it was stopped"; } }, 5000);
  const { result } = await host.ask("run", shop.text, (chunk) => { if (said.length < 200) said += decoder.decode(chunk, { stream: true }); });
  clearTimeout(late);
  if (!result || mine !== turn) return;
  shop.report(result);
  if (!result.port) {
    away("This site cannot be reached. The server is not running.");
    served.textContent = result.broken ?? result.panic ?? (result.errors.length ? `Line ${result.errors[0].line}: ${result.errors[0].message}` : "The program ended without waiting for visitors");
    return;
  }
  up = true;
  served.textContent = said.trim().split("\n").pop() || `Running on port ${result.port}`;
  visit("GET", place, "", true);
}
async function visit(method, url, body = "", stay = false) {
  if (!up) { away("This site cannot be reached. Start the server first."); return; }
  const mine = turn, from = place;
  for (let hops = 0; hops < 8; hops++) {
    const { result, took } = await host.ask("visit", JSON.stringify({ method, url, body }));
    if (!result || mine !== turn) return;
    const { answer } = result;
    const row = el("li", "", `${method} ${url} `);
    row.append(el("b", !answer || answer.status >= 400 ? "e" : "", String(answer?.status ?? 500)), ` in ${took < 1 ? "under 1 ms" : seconds(took)}`);
    log.append(row);
    if (log.childElementCount > 60) log.firstChild.remove();
    log.scrollTop = log.scrollHeight;
    if (!result.port) { up = false; served.textContent = result.panic ?? result.broken ?? "The server stopped"; }
    if (!answer) { away("Internal Server Error"); return; }
    const next = answer.headers.find(([name]) => name.toLowerCase() === "location")?.[1];
    if (answer.status >= 300 && answer.status < 400 && next) {
      const to = local(next);
      if (!to) { away(`The server sent you to ${next}, which is outside this page.`); return; }
      if (answer.status < 307) { method = "GET"; body = ""; }
      url = to;
      continue;
    }
    place = url;
    if (!stay && from !== url) trail.push(from);
    $("back").disabled = !trail.length;
    address.value = url;
    screen(answer.body, answer.type);
    return;
  }
  away("This page keeps sending you somewhere else.");
}
/** The path of a link on this site, or nothing for a link that leads away. */
function local(link) {
  try {
    const to = new URL(link, `http://localhost:8080${place}`);
    return to.host === "localhost:8080" ? to.pathname + to.search : undefined;
  } catch { return; }
}
frame.addEventListener("load", () => {
  const page = frame.contentDocument;
  page.addEventListener("click", (e) => {
    const link = e.target.closest?.("a[href]");
    if (!link) return;
    e.preventDefault();
    const to = local(link.getAttribute("href"));
    if (to) visit("GET", to);
  });
  page.addEventListener("submit", (e) => {
    e.preventDefault();
    const to = local(e.target.getAttribute("action") ?? place), fields = new URLSearchParams(new FormData(e.target, e.submitter)).toString();
    if (!to) return;
    if (e.target.method === "post") visit("POST", to, fields);
    else visit("GET", `${to.split("?")[0]}?${fields}`);
  });
});
$("go").addEventListener("submit", (e) => { e.preventDefault(); visit("GET", local(address.value.trim() || "/") ?? "/"); });
$("back").addEventListener("click", () => { const to = trail.pop(); if (to) visit("GET", to, "", true); });
$("back").disabled = true;
$("serve").addEventListener("click", serve);
new IntersectionObserver(([e], me) => { if (e.isIntersecting) { me.disconnect(); if (!turn) serve(); } }, { rootMargin: "200px" }).observe(site);

follow();
