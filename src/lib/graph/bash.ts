// Lecture prudente des commandes Bash / PowerShell (J20, décision 29) :
// fonctions pures, rien n'est jamais exécuté. Seules quelques commandes de
// lecture sont reconnues (`cat`, `type`, `Get-Content`, `head`, `tail`,
// `sed -n`, `rg`, `grep`, `git show <rev>:<chemin>`, `git ls-files`, `ls`) ;
// tout le reste est ignoré.
//
// - Un `cd <dossier>` change le dossier des segments suivants ; après `cd -`,
//   `cd ~…`, `cd $X` ou `cd` seul, le dossier est inconnu et les chemins
//   relatifs suivants sont ignorés.
// - Rien n'est lu après un `<<` (heredoc, here-string) : le corps n'est pas
//   une commande.
// - Les jetons de sous-shell ou de substitution (`(`, `)`, `` ` ``, `$(`, `$`)
//   ne sont jamais pris pour des chemins ; une commande qui commence par l'un
//   d'eux est ignorée.
// - Une commande après `&&`, `||` ou `;` peut ne pas avoir tourné : les
//   visites tirées de Bash sont marquées `probable` par l'extraction, et un
//   fichier signalé absent dans la sortie (`readFailed`) est écarté.

export type BashFinding =
  /** Fichier lu (chemin brut, relatif à `base` s'il est relatif). */
  | { kind: "read"; path: string; base: string | null; via: string }
  /**
   * Recherche (`rg`, `grep`, `ls`, `git ls-files`) : motif, cibles
   * explicites, et façon de lire la sortie pour retrouver les fichiers.
   */
  | {
      kind: "search";
      tool: "rg" | "grep" | "ls" | "git";
      pattern: string;
      targets: string[];
      base: string | null;
      /** La sortie liste des fichiers, une ligne nue par fichier (`rg -l`, `rg --files`, `ls`, `git ls-files`). */
      listFiles: boolean;
    };

/** Découpe une ligne de commande en commandes simples (jetons) : `&& || ; | &`, retours à la ligne ; arrêt au premier `<<`. */
export function splitShell(cmd: string): string[][] {
  const out: string[][] = [];
  let cur: string[] = [];
  let tok = "";
  let has = false;
  const endTok = () => {
    if (has) cur.push(tok);
    tok = "";
    has = false;
  };
  const endCmd = () => {
    endTok();
    if (cur.length) out.push(cur);
    cur = [];
  };
  for (let i = 0; i < cmd.length; i++) {
    const c = cmd[i];
    if (c === "'") {
      const j = cmd.indexOf("'", i + 1);
      const end = j < 0 ? cmd.length : j;
      tok += cmd.slice(i + 1, end);
      has = true;
      i = end;
    } else if (c === '"') {
      let j = i + 1;
      while (j < cmd.length && cmd[j] !== '"') {
        // `\"` et `\$` seulement : `\\` reste tel quel (chemins Windows, UNC).
        if (cmd[j] === "\\" && (cmd[j + 1] === '"' || cmd[j + 1] === "$")) {
          tok += cmd[j + 1];
          j += 2;
          continue;
        }
        tok += cmd[j];
        j++;
      }
      has = true;
      i = j;
    } else if (c === "\\" && i + 1 < cmd.length && /[\s'"|&;]/.test(cmd[i + 1])) {
      // Échappement bash ; ailleurs `\` est littéral (chemins Windows).
      if (cmd[i + 1] === "\n") {
        i++;
        continue;
      }
      tok += cmd[i + 1];
      has = true;
      i++;
    } else if (c === "<" && cmd[i + 1] === "<") {
      // Heredoc : la suite (corps, délimiteur) n'est pas lue.
      endCmd();
      return out;
    } else if (c === "\n" || c === ";" || c === "|" || c === "&") {
      // `2>&1` : le `&` d'une redirection ne coupe pas la commande.
      if (c === "&" && (tok.endsWith(">") || cmd[i - 1] === ">")) {
        tok += c;
        has = true;
        continue;
      }
      endCmd();
      if ((c === "|" || c === "&") && cmd[i + 1] === c) i++;
    } else if (/\s/.test(c)) {
      endTok();
    } else {
      tok += c;
      has = true;
    }
  }
  endCmd();
  return out;
}

/** Retire les redirections (`> f`, `2>&1`, `< f`) et les affectations `X=y` de tête. */
function clean(tokens: string[]): string[] {
  const out: string[] = [];
  let i = 0;
  while (i < tokens.length && /^[A-Za-z_][A-Za-z0-9_]*=/.test(tokens[i])) i++;
  for (; i < tokens.length; i++) {
    const t = tokens[i];
    const m = /^(\d*)(>>?|<)(&\d+)?(.*)$/.exec(t);
    if (m) {
      if (!m[3] && m[4] === "") i++; // cible dans le jeton suivant
      continue;
    }
    out.push(t);
  }
  return out;
}

/** Jeton de sous-shell, de substitution ou de variable : jamais un chemin. */
const SHELLY = /[()`$]/;

/** Jeton utilisable comme chemin. */
function pathLike(p: string): boolean {
  return p !== "-" && p !== "" && !SHELLY.test(p) && !p.includes("*") && !p.includes("?") && !p.startsWith("~");
}

function isAbs(p: string): boolean {
  return /^([a-zA-Z]:[\\/]|[\\/])/.test(p);
}

function cmdName(t: string): string {
  const b = t.replace(/\\/g, "/").split("/").pop() ?? t;
  return b.toLowerCase().replace(/\.exe$/, "");
}

/** Options qui prennent une valeur, par commande (forme courte et longue). */
const VALUE_OPTS: Record<string, Set<string>> = {
  head: new Set(["-n", "-c", "--lines", "--bytes"]),
  tail: new Set(["-n", "-c", "--lines", "--bytes", "-s", "--sleep-interval", "--pid"]),
  rg: new Set([
    "-e", "--regexp", "-f", "--file", "-g", "--glob", "--iglob", "-t", "--type", "-T", "--type-not",
    "-A", "-B", "-C", "--after-context", "--before-context", "--context", "-m", "--max-count", "-j",
    "--threads", "-M", "--max-columns", "--max-depth", "-d", "-E", "--encoding", "-r", "--replace",
    "--sort", "--sortr", "--type-add", "--color", "--colors", "--max-filesize", "--path-separator",
  ]),
  grep: new Set([
    "-e", "--regexp", "-f", "--file", "-A", "-B", "-C", "--after-context", "--before-context", "--context",
    "-m", "--max-count", "--include", "--exclude", "--exclude-dir", "--color", "--colour", "-d", "-D",
    "--label",
  ]),
  sed: new Set(["-e", "--expression", "-f", "--file", "-l", "--line-length"]),
};

const PS_VALUE = new Set([
  "-totalcount", "-head", "-first", "-tail", "-last", "-encoding", "-delimiter", "-readcount",
  "-stream", "-filter", "-include", "-exclude",
]);

/** Positionnels (hors options et valeurs d'options) ; `-e X` est rangé dans `optVals`. */
function positionals(args: string[], valueOpts: Set<string>): { pos: string[]; opts: string[]; optVals: Map<string, string[]> } {
  const pos: string[] = [];
  const opts: string[] = [];
  const optVals = new Map<string, string[]>();
  let rest = false;
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (rest || a === "-" || !a.startsWith("-")) {
      pos.push(a);
      continue;
    }
    if (a === "--") {
      rest = true;
      continue;
    }
    opts.push(a);
    const eq = a.indexOf("=");
    if (a.startsWith("--") && eq > 0) {
      const k = a.slice(0, eq);
      optVals.set(k, [...(optVals.get(k) ?? []), a.slice(eq + 1)]);
      continue;
    }
    if (valueOpts.has(a) && i + 1 < args.length) {
      optVals.set(a, [...(optVals.get(a) ?? []), args[i + 1]]);
      i++;
    }
  }
  return { pos, opts, optVals };
}

/**
 * Fichiers et recherches d'une commande Bash (ou PowerShell). `cwd` : dossier
 * de départ (`null` : inconnu, les chemins relatifs restent relatifs).
 */
export function parseBash(command: string, cwd: string | null): BashFinding[] {
  if (!command || command.length > 20_000) return [];
  const found: BashFinding[] = [];
  let base = cwd;
  /** Dossier courant inconnu (`cd -`, `cd ~`, `cd $X`, `cd` seul). */
  let lost = false;
  const read = (p: string, via: string) => {
    if (!pathLike(p) || (lost && !isAbs(p))) return;
    found.push({ kind: "read", path: p, base, via });
  };
  for (const raw of splitShell(command)) {
    const tokens = clean(raw);
    if (tokens.length === 0 || SHELLY.test(tokens[0])) continue;
    const name = cmdName(tokens[0]);
    const args = tokens.slice(1);
    switch (name) {
      case "cd":
      case "set-location":
      case "pushd": {
        const target = args.find((a) => !a.startsWith("-") || a === "-");
        if (!target || target === "-" || !pathLike(target)) {
          lost = true;
          break;
        }
        const t = target.replace(/\\/g, "/");
        if (isAbs(t)) {
          base = t;
          lost = false;
        } else if (!lost) base = base ? base.replace(/\/+$/, "") + "/" + t : t;
        break;
      }
      case "cat":
      case "type":
      case "head":
      case "tail":
      case "less":
      case "more":
      case "bat":
      case "nl": {
        const { pos } = positionals(args, VALUE_OPTS[name] ?? new Set());
        for (const p of pos) read(p, name);
        break;
      }
      case "get-content":
      case "gc": {
        for (let i = 0; i < args.length; i++) {
          const a = args[i];
          const lower = a.toLowerCase();
          if (lower === "-path" || lower === "-literalpath") {
            if (args[i + 1]) for (const p of args[i + 1].split(",")) read(p, "Get-Content");
            i++;
          } else if (PS_VALUE.has(lower)) i++;
          else if (!a.startsWith("-")) for (const p of a.split(",")) read(p, "Get-Content");
        }
        break;
      }
      case "sed": {
        const { pos, opts, optVals } = positionals(args, VALUE_OPTS.sed);
        const quiet = opts.some((o) => o === "--quiet" || o === "--silent" || /^-[a-zA-Z]*n[a-zA-Z]*$/.test(o));
        const inPlace = opts.some((o) => /^-[a-zA-Z]*i/.test(o) || o.startsWith("--in-place"));
        if (!quiet || inPlace) break;
        const files = optVals.has("-e") || optVals.has("--expression") ? pos : pos.slice(1);
        for (const p of files) read(p, "sed");
        break;
      }
      case "rg":
      case "grep":
      case "egrep":
      case "fgrep": {
        const tool = name === "rg" ? "rg" : "grep";
        const { pos, opts, optVals } = positionals(args, VALUE_OPTS[tool]);
        const filesMode = tool === "rg" && opts.includes("--files");
        const listFiles = filesMode || opts.some((o) => o === "--files-with-matches" || o === "-L" || /^-[a-zA-Z]*l[a-zA-Z]*$/.test(o));
        const e = optVals.get("-e") ?? optVals.get("--regexp");
        const pattern = filesMode ? "--files" : e ? e.join("|") : (pos[0] ?? "");
        const targets = (filesMode || e ? pos : pos.slice(1)).filter((p) => pathLike(p) && !(lost && !isAbs(p)));
        if (pattern) found.push({ kind: "search", tool, pattern, targets, base, listFiles });
        break;
      }
      case "git": {
        const sub = args.findIndex((a) => !a.startsWith("-"));
        if (sub < 0) break;
        const verb = args[sub];
        if (verb === "ls-files") {
          const targets = args.slice(sub + 1).filter((a) => !a.startsWith("-") && pathLike(a));
          if (!lost) found.push({ kind: "search", tool: "git", pattern: ["ls-files", ...targets].join(" "), targets, base, listFiles: true });
          break;
        }
        if (verb !== "show" && verb !== "cat-file") break;
        for (const a of args.slice(sub + 1)) {
          if (a.startsWith("-")) continue;
          const m = /^[^:\s]*:(.+)$/.exec(a);
          // `rev:chemin`, chemin relatif à la racine du dépôt (supposée = cwd) ;
          // `rev:./chemin` est relatif au dossier courant.
          if (m && !/^[a-zA-Z]:[\\/]/.test(a) && pathLike(m[1])) {
            const rel = m[1].startsWith("./");
            if (rel && lost) continue;
            found.push({ kind: "read", path: m[1], base: rel ? base : cwd, via: "git show" });
          }
        }
        break;
      }
      case "ls":
      case "dir": {
        const { pos } = positionals(args, new Set(["-w", "--width", "-I", "--ignore", "--sort", "--format", "--time-style"]));
        if (pos.some((p) => !pathLike(p))) break;
        if (lost && (pos.length === 0 || pos.some((p) => !isAbs(p)))) break;
        found.push({ kind: "search", tool: "ls", pattern: pos.join(" ") || ".", targets: pos, base, listFiles: true });
        break;
      }
      default:
        break;
    }
  }
  return found;
}

/**
 * La sortie dit-elle que `path` n'a pas pu être lu ? (`cat x; echo ok` réussit
 * quand même.) Messages de `cat`/`head`/`tail`/`sed`, de PowerShell et de git.
 */
export function readFailed(text: string, path: string): boolean {
  if (!text) return false;
  const name = path.replace(/\\/g, "/").split("/").pop() ?? path;
  const head = text.length > 64 * 1024 ? text.slice(0, 64 * 1024) : text;
  for (const line of head.split(/\r?\n/, 2000)) {
    if (!line.includes(name)) continue;
    if (/No such file|cannot open|Cannot find path|does not exist|Is a directory|not found|fatal:|cannot access/i.test(line)) return true;
  }
  return false;
}

const LS_LONG = /^[-dlcbps][-rwxsStT@+.]{9}/;

/** Entrées d'une sortie `ls` (une par ligne, format long accepté), avec le dossier de chaque bloc. */
export function parseLsOutput(text: string, dirs: string[]): { dir: string | null; name: string }[] {
  const out: { dir: string | null; name: string }[] = [];
  let dir: string | null = dirs.length === 1 ? dirs[0] : null;
  const head = text.length > 256 * 1024 ? text.slice(0, 256 * 1024) : text;
  for (const raw of head.split(/\r?\n/, 5000)) {
    const line = raw.trimEnd();
    if (!line || /^total \d+/.test(line)) continue;
    if (line.endsWith(":") && !line.includes(" ")) {
      dir = line.slice(0, -1);
      continue;
    }
    let name = line.trim();
    if (LS_LONG.test(line)) {
      const parts = line.split(/\s+/);
      if (parts.length < 9) continue;
      name = parts.slice(8).join(" ").replace(/ -> .*$/, "");
    } else if (/\s{2,}|\t/.test(name)) {
      continue; // plusieurs colonnes : ambigu, ignoré
    }
    if (!name || name === "." || name === ".." || name.endsWith("/")) continue;
    out.push({ dir, name: name.replace(/[*@=|]$/, "") });
  }
  return out;
}
