import { readFileSync, readdirSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const read = (...p) => readFileSync(join(root, ...p), "utf8");
const failures = [];
const fail = (file, message) => failures.push(`${relative(root, file)}: ${message}`);

// A spinner may turn while its action runs, and a reward butterfly beats its wings while it flies. Nothing else loops.
const ENDLESS_ALLOWED = ["ud-spin", "vr-beat-l", "vr-beat-r", "vr-glide-l", "vr-glide-r"];
const MAC_ONLY_WINDOW_KEYS = ["hiddenTitle", "titleBarStyle", "trafficLightPosition"];
const DARK = ':root[data-theme="dark"]';
const SYSTEM_DARK = ':root:not([data-theme="light"])';

function cssFiles(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
    e.isDirectory() ? cssFiles(join(dir, e.name)) : e.name.endsWith(".css") ? [join(dir, e.name)] : []);
}

// Rules as { selector, media, decls: Map }, with every at-rule block but keyframes flattened into its context.
function parse(css, media = "") {
  const rules = [];
  let i = 0;
  while (i < css.length) {
    const open = css.indexOf("{", i);
    if (open < 0) break;
    const prelude = css.slice(i, open).replace(/^[^{}]*;/s, "").trim().replace(/\s+/g, " ");
    let depth = 1, j = open + 1;
    while (depth && j < css.length) depth += css[j] === "{" ? 1 : css[j] === "}" ? -1 : 0, j++;
    const body = css.slice(open + 1, j - 1);
    if (prelude.startsWith("@")) {
      if (!prelude.startsWith("@keyframes")) rules.push(...parse(body, `${media} ${prelude}`.trim()));
    } else {
      const decls = new Map();
      for (const d of body.split(";")) {
        const k = d.indexOf(":");
        if (k > 0) decls.set(d.slice(0, k).trim(), d.slice(k + 1).trim().replace(/\s+/g, " "));
      }
      rules.push({ selector: prelude, media, decls });
    }
    i = j;
  }
  return rules;
}

const px = (v) => [...v.matchAll(/(\d+(?:\.\d+)?)px/g)].map((m) => Number(m[1]));
const merge = (map, key, decls) => map.set(key, new Map([...(map.get(key) ?? []), ...decls]));

for (const file of cssFiles(join(root, "src"))) {
  const rules = parse(readFileSync(file, "utf8").replace(/\/\*[\s\S]*?\*\//g, ""));
  const dark = new Map(), systemDark = new Map();
  for (const { selector, media, decls } of rules) {
    const size = decls.get("font-size") ?? (decls.has("font") ? `${px(decls.get("font"))[0] ?? ""}px` : "");
    if (px(size).some((n) => n < 11)) fail(file, `${selector} sets font-size ${size}; 11px (--t-xs) is the floor`);
    const loops = (decls.get("animation") ?? "").split(/,(?![^(]*\))/).filter((a) => /\binfinite\b/.test(a))
      .concat(/\binfinite\b/.test(decls.get("animation-iteration-count") ?? "") ? [decls.get("animation-name") ?? ""] : []);
    for (const a of loops) if (!a.trim().split(" ").some((t) => ENDLESS_ALLOWED.includes(t)))
      fail(file, `${selector} loops forever (${a.trim()}); nothing moves unless state changes, so no pulses, breathing or shimmer`);
    if (!media && selector.includes(DARK)) merge(dark, selector.replaceAll(DARK, ":root"), decls);
    if (/^@media \(prefers-color-scheme:\s*dark\)$/.test(media) && selector.includes(SYSTEM_DARK)) merge(systemDark, selector.replaceAll(SYSTEM_DARK, ":root"), decls);
  }
  for (const [sel, decls] of dark) {
    const twin = systemDark.get(sel);
    const diff = twin ? [...new Set([...decls.keys(), ...twin.keys()])].filter((k) => decls.get(k) !== twin.get(k)) : null;
    if (!twin) fail(file, `${sel.replace(":root", DARK)} has no twin under @media (prefers-color-scheme: dark) ${SYSTEM_DARK}`);
    else if (diff.length) fail(file, `${sel.replace(":root", DARK)} and its prefers-color-scheme twin differ on ${diff.join(", ")}`);
  }
  for (const sel of systemDark.keys()) if (!dark.has(sel)) fail(file, `${sel.replace(":root", SYSTEM_DARK)} has no ${DARK} twin`);

  if (file.endsWith(join("design", "tokens.css"))) {
    // Employee pages get tokens.css: the show tool tells employees these names, and the page wrapper uses its own.
    const told = read("src-tauri", "src", "mcp.rs").match(/"name": "show",\s*"description": "(.*)"/)?.[1] ?? "";
    const soft = told.match(/([^()]*)\(each with a -soft/)?.[1].match(/--[\w-]+/g) ?? [];
    if (!told.match(/--[\w-]+/) || !soft.length) fail(file, "found no tokens (or no -soft group) in the show tool's description in src-tauri/src/mcp.rs, so employee pages' tokens went unchecked; update this script's patterns");
    const used = [...read("src-tauri", "src", "office", "visuals.rs").matchAll(/var\((--[\w-]+)\)/g)].map((m) => m[1]);
    const light = rules.find((r) => r.selector === ":root" && !r.media)?.decls ?? new Map();
    const darkRoot = dark.get(":root") ?? new Map();
    for (const t of new Set([...(told.match(/--[\w-]+/g) ?? []), ...soft.map((t) => `${t}-soft`), ...used])) {
      if (!light.has(t)) fail(file, `:root lost ${t}, which employee pages use`);
      else if (/#|rgb|hsl|oklch|color-mix/.test(light.get(t)) && !darkRoot.has(t)) fail(file, `${DARK} lost ${t}, which employee pages use`);
    }
  }
}

const conf = (name) => join(root, "src-tauri", name);
const main = JSON.parse(read("src-tauri", "tauri.conf.json")).app.windows;
const mac = JSON.parse(read("src-tauri", "tauri.macos.conf.json")).app.windows;
const merged = "Tauri replaces the windows array whole on macOS, so tauri.macos.conf.json repeats every field";
if (main.length !== mac.length) fail(conf("tauri.macos.conf.json"), `has ${mac.length} windows, tauri.conf.json has ${main.length}; ${merged}`);
main.forEach((w, n) => {
  const m = mac[n] ?? {};
  for (const k of new Set([...Object.keys(w), ...Object.keys(m)]))
    if (!MAC_ONLY_WINDOW_KEYS.includes(k) && JSON.stringify(w[k]) !== JSON.stringify(m[k]))
      fail(conf("tauri.macos.conf.json"), `window ${w.label}: ${k} is ${JSON.stringify(m[k])}, tauri.conf.json has ${JSON.stringify(w[k])}; ${merged}`);
});

for (const f of failures) console.error(f);
process.exit(failures.length ? 1 : 0);
