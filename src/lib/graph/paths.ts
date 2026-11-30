// Normalisation des chemins du graphe (J20, décision 29) : fonctions pures.
//
// - séparateur `/` partout ; `C:\a\b` → `c:/a/b` (lettre de lecteur en
//   minuscule) ; chemins Git Bash `/c/a` → `c:/a` quand la session est sous
//   Windows ; `.` et `..` résolus ;
// - `display` : relatif au cwd quand le fichier est dedans, absolu sinon ;
// - `key` : clé d'identité, absolue quand elle peut l'être (stable d'une
//   session à l'autre, utile à la vue agrégée), en minuscules sous Windows
//   (systèmes de fichiers insensibles à la casse).

export type NormPath = {
  /** Chemin affiché : relatif au cwd (`src/a.ts`) ou absolu (`c:/x/a.ts`). */
  display: string;
  /** Chemin absolu normalisé, ou `null` si le chemin est relatif et le cwd inconnu. */
  abs: string | null;
  /** Clé d'identité (absolue si possible, minuscules sous Windows). */
  key: string;
  /** Dossier parent de `display` (`""` à la racine du cwd). */
  group: string;
  /** Nom de fichier. */
  label: string;
};

const DRIVE = /^[a-zA-Z]:\//;

/** Le cwd (ou un chemin) est-il un chemin Windows ? */
export function isWindowsPath(p: string | null | undefined): boolean {
  if (!p) return false;
  return /^[a-zA-Z]:[\\/]/.test(p.trim()) || p.trim().startsWith("\\\\");
}

/** `\` → `/`, guillemets retirés, lecteur en minuscule, `/c/…` → `c:/…` si `win`. */
export function toPosix(raw: string, win: boolean): string {
  let s = raw.trim();
  if (s.length >= 2 && (s[0] === '"' || s[0] === "'") && s[s.length - 1] === s[0]) s = s.slice(1, -1);
  s = s.replace(/\\/g, "/");
  // Préfixe long Windows `\\?\C:\…`.
  s = s.replace(/^\/\/\?\/UNC\//i, "//"); // `\\?\UNC\srv\share` → `//srv/share`
  s = s.replace(/^\/\/[?.]\//, "");
  if (win) {
    const m = /^\/([a-zA-Z])(\/|$)/.exec(s);
    if (m) s = m[1] + ":/" + s.slice(3);
  }
  if (/^[a-zA-Z]:/.test(s)) s = s[0].toLowerCase() + s.slice(1);
  if (/^[a-z]:$/.test(s)) s += "/";
  return s;
}

function splitRoot(p: string): [string, string] {
  if (DRIVE.test(p)) return [p.slice(0, 3), p.slice(3)];
  if (p.startsWith("//")) return ["//", p.slice(2)];
  if (p.startsWith("/")) return ["/", p.slice(1)];
  return ["", p];
}

export function isAbsolute(p: string): boolean {
  return splitRoot(p)[0] !== "";
}

/** Résout `.` / `..` et les `/` multiples (chemin déjà en `/`). */
export function collapse(p: string): string {
  const [root, rest] = splitRoot(p);
  const out: string[] = [];
  for (const seg of rest.split("/")) {
    if (seg === "" || seg === ".") continue;
    if (seg === "..") {
      if (out.length > 0 && out[out.length - 1] !== "..") out.pop();
      else if (!root) out.push("..");
      continue;
    }
    out.push(seg);
  }
  return root + out.join("/");
}

/** Jointure posix puis `collapse` (`rel` absolu : renvoyé tel quel). */
export function joinPath(base: string, rel: string): string {
  if (isAbsolute(rel) || !base) return collapse(rel);
  return collapse(base.replace(/\/+$/, "") + "/" + rel);
}

export function dirname(p: string): string {
  const i = p.lastIndexOf("/");
  if (i < 0) return "";
  if (i === 0) return "/";
  const d = p.slice(0, i);
  return /^[a-z]:$/i.test(d) ? d + "/" : d;
}

export function basename(p: string): string {
  const i = p.lastIndexOf("/");
  return i < 0 ? p : p.slice(i + 1);
}

/** Extension en minuscules, point compris (`.ts`), ou `""`. */
export function extname(p: string): string {
  const b = basename(p);
  const i = b.lastIndexOf(".");
  return i <= 0 ? "" : b.slice(i).toLowerCase();
}

/** Contexte de normalisation d'une session : cwd posix et sensibilité à la casse. */
export type PathContext = { cwd: string | null; win: boolean };

export function pathContext(cwd: string | null | undefined): PathContext {
  const win = isWindowsPath(cwd ?? null);
  const c = cwd ? collapse(toPosix(cwd, win)) : null;
  return { cwd: c && c.length > 0 ? c : null, win };
}

/**
 * Normalise un chemin vu dans un outil. `base` : dossier de résolution des
 * chemins relatifs (cwd par défaut, ou dossier d'un `cd` dans une commande).
 */
export function normalizePath(raw: string, ctx: PathContext, base?: string | null): NormPath | null {
  if (!raw || !raw.trim()) return null;
  // `~` n'est pas développé (dossier personnel inconnu ici) : ignoré.
  if (/^["']?~/.test(raw.trim())) return null;
  const win = ctx.win || isWindowsPath(raw);
  const p = toPosix(raw, win);
  const from = base ?? ctx.cwd;
  let abs: string | null = null;
  let rel: string;
  if (isAbsolute(p)) abs = collapse(p);
  else if (from) abs = joinPath(from, p);
  if (abs) {
    rel = abs;
    if (ctx.cwd) {
      const cmp = (s: string) => (win ? s.toLowerCase() : s);
      const c = ctx.cwd.endsWith("/") ? ctx.cwd : ctx.cwd + "/";
      if (cmp(abs).startsWith(cmp(c))) rel = abs.slice(c.length);
      else if (cmp(abs) === cmp(ctx.cwd)) rel = ".";
    }
  } else {
    rel = collapse(p);
  }
  if (!rel) return null;
  const keyBase = abs ?? rel;
  return {
    display: rel,
    abs,
    key: win ? keyBase.toLowerCase() : keyBase,
    group: dirname(rel) === "/" ? "/" : dirname(rel),
    label: basename(rel) || rel,
  };
}
