// Makes ../public/editor.js and ../public/icons.js. Run with `npm run build`.
import { build } from "esbuild";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";

const names = "files search puzzle settings play square zap flask-conical package sparkles folder folder-open file file-code file-text image palette braces x plus refresh-cw external-link chevron-right chevron-down download upload git-branch git-commit-horizontal lock globe server terminal circle-x triangle-alert info check wrench send monitor smartphone panel-right panel-bottom log-out key-round layout-template trash-2 pencil folder-plus file-plus copy undo-2 eye arrow-left command house book-open wand-sparkles rocket route list-tree history corner-down-right message-square".split(" ");
const icons = Object.fromEntries(names.map((n) => {
  const svg = readFileSync(`node_modules/lucide-static/icons/${n}.svg`, "utf8");
  return [n, svg.slice(svg.indexOf(">", svg.indexOf("<svg")) + 1, svg.lastIndexOf("</svg>")).replace(/\s+/g, " ").trim()];
}));
icons.github = '<path d="M15 22v-4a4.8 4.8 0 0 0-1-3.5c3 0 6-2 6-5.5.08-1.25-.27-2.48-1-3.5.28-1.15.28-2.35 0-3.5 0 0-1 0-3 1.5-2.64-.5-5.36-.5-8 0C6 2 5 2 5 2c-.3 1.15-.3 2.35 0 3.5A5.403 5.403 0 0 0 4 9c0 3.5 3 5.5 6 5.5-.39.49-.68 1.05-.85 1.65-.17.6-.22 1.23-.15 1.85v4"/><path d="M9 18c-4.51 2-5-2-7-2"/>';
writeFileSync("../public/icons.js", `// Lucide icons (ISC license, lucide.dev). Made by editor/build.mjs.\nexport default ${JSON.stringify(icons, null, 1)};\n`);
await build({ entryPoints: ["editor.js"], bundle: true, minify: true, format: "esm", outfile: "../public/editor.js", legalComments: "none", logLevel: "info" });

// The licenses of everything that ships in `public`. Packages with the same text share it.
const texts = new Map();
for (const at of readdirSync("node_modules", { recursive: true }).map(String).sort()) {
  const [name] = at.split(/[\\/]LICENSE$/);
  if (name === at || name === "esbuild") continue;
  const text = readFileSync(`node_modules/${at}`, "utf8").trim();
  texts.set(text, [...(texts.get(text) ?? []), name.replaceAll("\\", "/")]);
}
writeFileSync("../public/LICENSES.txt", "Qore Studio includes these parts.\n" +
  [...texts].map(([text, names]) => `\n${"=".repeat(72)}\n${names.join(", ")}\n\n${text}\n`).join(""));
