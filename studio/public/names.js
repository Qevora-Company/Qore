// What the files of a project declare. Read from the text, so that it also
// works while there are errors.
/** `files` is a list of { path, content }. */
export function declared(files) {
  const out = [];
  for (const { path, content } of files) {
    const module = path === "main.qore" ? "" : path.replace(/\.qore$/, "").split("/").pop();
    const lines = content.split("\n");
    let type = "", inside = "", notes = [];
    lines.forEach((text, i) => {
      const at = { path, line: i + 1, module };
      if (/^\s*\/\//.test(text)) { notes.push(text.replace(/^\s*\/\/ ?/, "")); return; }
      const about = notes.join(" ").trim();
      notes = [];
      let m;
      if (/^}/.test(text)) { type = ""; inside = ""; }
      else if ((m = /^(\s*)(pub )?fn (\w+)(.*?)\s*\{?\s*.*$/.exec(text)) && (m[1] === "" || type)) {
        const head = /^(\s*)(?:pub )?fn (\w+)((?:\[[^\]]*\])?\(.*\)(?:\s*->\s*[^{]+)?)/.exec(text);
        out.push({ ...at, kind: "fn", name: m[3], open: !!m[2] || !!type, type, about, signature: (type ? "." : "") + m[3] + (head ? head[3].trim() : "(") });
      } else if ((m = /^(pub )?(struct|enum) (\w+)/.exec(text))) { inside = /\{\s*$/.test(text) ? m[3] : ""; out.push({ ...at, kind: m[2], name: m[3], open: !!m[1], about, signature: `${m[2]} ${m[3]}` }); }
      else if ((m = /^impl(?:\[[^\]]*\])? (\w+)/.exec(text))) type = m[1];
      else if ((m = /^(pub )?const (\w+)([^=]*)/.exec(text))) out.push({ ...at, kind: "const", name: m[2], open: !!m[1], about, signature: `const ${m[2]}${m[3].trim()}` });
      else if ((m = /^test "((?:[^"\\]|\\.)*)"/.exec(text))) out.push({ ...at, kind: "test", name: m[1], about, signature: `test "${m[1]}"` });
      else if (inside && (m = /^\s+(\w+)\s*:\s*([^,]+),?/.exec(text))) out.push({ ...at, kind: "field", name: m[1], type: inside, about, signature: `${m[1]}: ${m[2].trim()}` });
    });
  }
  return out;
}
/** The addresses that a server answers. */
export function routes(files) {
  const out = new Map();
  for (const { path, content } of files) content.split("\n").forEach((text, i) => {
    for (const [, how, where] of text.matchAll(/web::(get|post|put|patch|delete)\("([^"{]+)"\)/g)) out.set(how + where, { method: how.toUpperCase(), address: where, path, line: i + 1 });
  });
  return [...out.values()];
}
