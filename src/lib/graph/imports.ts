// Imports repérés dans le contenu d'un fichier lu (J20, décision 29) :
// fonctions pures. On ne lit jamais le disque : chaque import donne une liste
// de chemins **candidats** (ordre de préférence), et le flux ne tire un lien
// que vers un candidat déjà présent dans le graphe (ou qui y arrive plus
// tard). Un import non résolu est ignoré.
//
// Langages : TS/JS/Svelte/Vue (`import … from`, `export … from`, `import "x"`,
// `require("x")`, `import("x")`, chemins relatifs seulement) ; Rust (`mod x;`,
// `use crate::…`, `use super::…`, `use self::…`) ; C# (`using A.B.C;` :
// rapproché des fichiers `.cs` dont le dossier finit par `B/C`).

import { basename, dirname, extname, joinPath } from "./paths";

/** Bornes : taille du texte examiné, nombre d'imports par fichier. */
export const IMPORT_SCAN_BYTES = 128 * 1024;
export const IMPORT_SCAN_LINES = 600;
export const MAX_IMPORTS_PER_FILE = 64;

export type ImportRef =
  /** Candidats exacts (chemins posix, même forme que le fichier importeur). */
  | { kind: "path"; spec: string; candidates: string[] }
  /** C# : dossier dont la fin vaut `suffix` (minuscules, `a/b`). */
  | { kind: "dirSuffix"; spec: string; suffix: string };

const JS_LIKE = new Set([".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".svelte", ".vue", ".astro"]);
const JS_EXTS = [".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".mts", ".svelte", ".vue", ".d.ts", ".json"];

/**
 * Texte d'un `tool_result` de Read sans les numéros de ligne (`   12\t…`,
 * format `cat -n` du CLI), borné.
 */
export function stripReadNumbers(text: string): string {
  const head = text.length > IMPORT_SCAN_BYTES ? text.slice(0, IMPORT_SCAN_BYTES) : text;
  const lines = head.split("\n", IMPORT_SCAN_LINES);
  const numbered = lines.slice(0, 5).filter((l) => l.length > 0);
  if (numbered.length === 0 || !numbered.every((l) => /^\s*\d+(\t|→)/.test(l))) return lines.join("\n");
  return lines.map((l) => l.replace(/^\s*\d+(\t|→)/, "")).join("\n");
}

function bounded(text: string): string {
  const head = text.length > IMPORT_SCAN_BYTES ? text.slice(0, IMPORT_SCAN_BYTES) : text;
  return head.split("\n", IMPORT_SCAN_LINES).join("\n");
}

function jsCandidates(base: string): string[] {
  const out = [base];
  const ext = extname(base);
  if (ext === ".js" || ext === ".jsx" || ext === ".mjs" || ext === ".cjs") {
    const stem = base.slice(0, -ext.length);
    out.push(stem + ".ts", stem + ".tsx", stem + ".mts", stem + ".cts");
  }
  for (const e of JS_EXTS) out.push(base + e);
  for (const e of [".ts", ".js", ".tsx", ".jsx", ".svelte"]) out.push(base + "/index" + e);
  return [...new Set(out)];
}

function jsImports(text: string, file: string): ImportRef[] {
  const specs: string[] = [];
  // Motifs linéaires (pas de quantificateur paresseux sur une longue plage) :
  // `… from "x"` (import ou export, multi-lignes compris), `import "x"` (effet
  // de bord), `require("x")` / `import("x")`. Seuls les chemins relatifs
  // servent : un `from "./x"` dans une chaîne coûte au pire un lien en trop
  // vers un fichier déjà vu.
  const reFrom = /\bfrom\s*["']([^"'\n]+)["']/g;
  const reSide = /(?:^|[;\s])import\s*["']([^"'\n]+)["']/g;
  const reCall = /\b(?:require|import)\s*\(\s*["']([^"'\n]+)["']\s*\)/g;
  for (const re of [reFrom, reSide, reCall]) {
    let m: RegExpExecArray | null;
    while ((m = re.exec(text)) && specs.length < MAX_IMPORTS_PER_FILE * 2) specs.push(m[1]);
  }
  const dir = dirname(file);
  const out: ImportRef[] = [];
  for (const spec of new Set(specs)) {
    if (!spec.startsWith("./") && !spec.startsWith("../") && spec !== "." && spec !== "..") continue;
    const clean = spec.replace(/[?#].*$/, "");
    out.push({ kind: "path", spec, candidates: jsCandidates(joinPath(dir, clean)) });
  }
  return out;
}

/** Dossier des sous-modules d'un fichier Rust (`a/b.rs` → `a/b`, `a/mod.rs` → `a`). */
function rustModDir(file: string): string {
  const stem = basename(file).replace(/\.rs$/, "");
  const dir = dirname(file);
  return stem === "mod" || stem === "lib" || stem === "main" ? dir : joinPath(dir, stem);
}

function rustModFiles(dir: string, segs: string[]): string[] {
  const out: string[] = [];
  for (let k = segs.length; k >= 1; k--) {
    const p = joinPath(dir, segs.slice(0, k).join("/"));
    out.push(p + ".rs", p + "/mod.rs");
  }
  return out;
}

function rustImports(text: string, file: string): ImportRef[] {
  const out: ImportRef[] = [];
  const modDir = rustModDir(file);
  const reMod = /^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_]\w*)\s*;/gm;
  let m: RegExpExecArray | null;
  while ((m = reMod.exec(text)) && out.length < MAX_IMPORTS_PER_FILE)
    out.push({ kind: "path", spec: `mod ${m[1]}`, candidates: [joinPath(modDir, m[1] + ".rs"), joinPath(modDir, m[1] + "/mod.rs")] });
  // Racine du crate : dernier `src` du chemin.
  const parts = file.split("/");
  const srcIdx = parts.lastIndexOf("src");
  const root = srcIdx >= 0 ? parts.slice(0, srcIdx + 1).join("/") : null;
  const reUse = /\buse\s+(crate|super|self)::([A-Za-z_][\w:]*)/g;
  while ((m = reUse.exec(text)) && out.length < MAX_IMPORTS_PER_FILE) {
    const segs = m[2].split("::").filter((s) => s && /^[a-z_][a-z0-9_]*$/.test(s));
    if (segs.length === 0) continue;
    let dir: string | null;
    if (m[1] === "crate") dir = root;
    else if (m[1] === "self") dir = modDir;
    else dir = dirname(modDir) || null;
    if (!dir) continue;
    out.push({ kind: "path", spec: `${m[1]}::${m[2]}`, candidates: rustModFiles(dir, segs) });
  }
  return out;
}

function csImports(text: string): ImportRef[] {
  const out: ImportRef[] = [];
  const re = /^\s*(?:global\s+)?using\s+(?:static\s+)?(?:[A-Za-z_]\w*\s*=\s*)?([A-Za-z_][\w.]*)\s*;/gm;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text)) && out.length < MAX_IMPORTS_PER_FILE) {
    const segs = m[1].split(".");
    // Un seul segment (`using Foo;`) : trop vague. `System.*`, `Microsoft.*` : hors dépôt.
    if (segs.length < 2 || segs[0] === "System" || segs[0] === "Microsoft") continue;
    out.push({ kind: "dirSuffix", spec: m[1], suffix: segs.slice(-2).join("/").toLowerCase() });
  }
  return out;
}

/**
 * Imports d'un fichier d'après son contenu. `file` : chemin posix du fichier
 * (relatif ou absolu ; les candidats ont la même forme).
 */
export function findImports(content: string, file: string): ImportRef[] {
  const ext = extname(file);
  const text = bounded(content);
  if (JS_LIKE.has(ext)) return jsImports(text, file).slice(0, MAX_IMPORTS_PER_FILE);
  if (ext === ".rs") return rustImports(text, file);
  if (ext === ".cs") return csImports(text);
  return [];
}
