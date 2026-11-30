// Extraction du graphe des fichiers vus (J20, décision 29) à partir des
// `CoreEvent` d'une session : déterministe (mêmes événements → mêmes
// `GraphEvent`), sans effet de bord, rien n'est lu sur disque ni exécuté.
//
// Sources :
// - `block_done` ToolUse : entrée de l'outil (réduite à ce qui sert : chemin,
//   motif, commande), gardée jusqu'à son résultat ;
// - `tool_result` (non en erreur) : la visite est émise à ce moment, avec
//   l'heure `t` de l'appel. Un outil en erreur (fichier absent, Bash refusé)
//   ne crée rien ;
// - `agent` (AgentEvent) : sous-agents, libellé = description, couleur de la
//   pastille (`agentColor`), `agent_end` à l'état final ;
// - `starting` : cwd de la session (sinon `ExtractOptions.cwd`).
//
// Le fil `thread` d'un événement désigne l'agent : `"main"` ou le
// `tool_use_id` de l'appel Agent (= `parent_tool_use_id`).

import type { AgentEvent } from "../core/bindings/AgentEvent";
import type { CoreEvent } from "../core/bindings/CoreEvent";
import type { JsonValue } from "../core/bindings/serde_json/JsonValue";
import type { ResultPart } from "../core/bindings/ResultPart";
import { AGENT_NEUTRAL, agentColor, agentName } from "../render/colors";
import { parseBash, parseLsOutput, readFailed } from "./bash";
import type { AgentRef, GraphEvent, GraphLink, GraphNode, GraphVisit } from "./feed";
import { findImports, stripReadNumbers, type ImportRef } from "./imports";
import { dirname, extname, normalizePath, pathContext, toPosix, type NormPath, type PathContext } from "./paths";

export type ExtractOptions = {
  /**
   * cwd de la session. À passer quand il est connu avant les événements
   * (reprise : `resumeSession` connaît `args.cwd`) : sans lui, l'historique
   * appliqué avant `starting` donne des nœuds relatifs, rattachés ensuite.
   */
  cwd?: string | null;
  /** Liens `sequence` (fichier visité juste avant par le même agent). Défaut : oui. */
  sequence?: boolean;
  /** Liens `import` tirés du contenu des Read. Défaut : oui. */
  imports?: boolean;
  /** Nœuds de fichiers au-delà desquels les nouveaux fichiers sont regroupés par dossier. Défaut : 5 000. */
  maxNodes?: number;
  /** Nœuds de recherche au-delà desquels les nouvelles recherches vont dans un nœud « … ». Défaut : 1 000. */
  maxSearchNodes?: number;
  /** Liens au-delà desquels les nouveaux liens sont ignorés. Défaut : 20 000. */
  maxLinks?: number;
  /** Fichiers retenus par résultat de recherche. Défaut : 200. */
  maxSearchResults?: number;
  /** Libellé et couleur de l'agent principal. */
  mainLabel?: string;
  mainColor?: string;
};

export const MAIN_AGENT = "main";
/** Couleur de l'agent principal : orange Claude du TUI (`PALETTE.spinner`). */
export const MAIN_COLOR = "#D77757";
/** Longueur maximale d'un motif de recherche gardé dans `id` et `path`. */
export const MAX_PATTERN = 200;

/** Palette stable des sous-agents sans couleur connue (mêmes teintes que `colors.ts`). */
const FALLBACK = ["#8FB8E8", "#9BD17F", "#F2A96B", "#C4A6EF", "#F29CC4", "#88D3DC", "#E8CF7C", "#FF7F86"];

export function hash(s: string): string {
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0).toString(16).padStart(8, "0");
}

/**
 * Couleur d'un sous-agent : **celle de la colonne des agents** (`agentColor`)
 * dès qu'elle est définie ; pour un agent que la colonne montre en gris
 * (`AGENT_NEUTRAL`), une teinte de la palette, stable par id (l'orbe a besoin
 * de distinguer les agents).
 */
export function subAgentColor(id: string, color: string | null | undefined, agentType: string | null | undefined): string {
  const c = agentColor(color, agentType);
  return c !== AGENT_NEUTRAL ? c : FALLBACK[parseInt(hash(id), 16) % FALLBACK.length];
}

export type ExtractStats = {
  toolUses: number;
  visits: number;
  /** Fichiers regroupés dans un nœud de dossier (borne `maxNodes`). */
  aggregated: number;
  /** Recherches envoyées dans le nœud « … » (borne `maxSearchNodes`). */
  searchOverflow: number;
  droppedLinks: number;
  /** Résultats d'outils sans appel connu (début d'historique omis…). */
  orphanResults: number;
  /** Imports en attente de leur fichier (`source|spec` distincts). */
  waitingImports: number;
};

/** Appel en attente de son résultat : seulement ce qui sert à l'extraction. */
type Pending = {
  name: string;
  thread: string;
  t: number;
  path?: string;
  pattern?: string;
  scope?: string;
  extra?: string;
  mode?: string;
  command?: string;
};

const FILE_TOOLS: Record<string, GraphVisit["action"]> = {
  Read: "read",
  Edit: "edit",
  MultiEdit: "edit",
  NotebookEdit: "edit",
  Write: "write",
};

const MAX_PENDING = 5_000;
const MAX_DONE = 200_000;
const MAX_IMPORT_WAIT = 20_000;
const MAX_COMMAND = 20_000;
/** Texte de sortie examiné au plus par recherche. */
const MAX_SEARCH_TEXT = 256 * 1024;

function obj(v: JsonValue | null | undefined): Record<string, JsonValue> | null {
  return v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, JsonValue>) : null;
}

function str(v: JsonValue | undefined | null): string | null {
  return typeof v === "string" && v.length > 0 ? v : null;
}

function resultText(content: ResultPart[]): string {
  let s = "";
  for (const p of content) if (p.type === "Text") s += (s ? "\n" : "") + p.text;
  return s;
}

const NOISE = /^(Found \d+ (files?|matches?|lines?)|No (files|matches) found|\(Results are truncated|\[Showing results|Shell cwd was reset)/i;

/**
 * Chemins de fichiers d'une sortie de recherche, bornés : `chemin:ligne:texte`
 * et `chemin:nombre` toujours ; une **ligne nue** (`src/a.ts`) seulement si
 * `bare` (Glob, `ls`, `git ls-files`, `rg -l`, Grep en mode fichiers) : sans
 * préfixe, une ligne de `grep` est du contenu, pas un chemin.
 */
export function searchOutputPaths(text: string, max = 200, bare = true): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  const head = text.length > MAX_SEARCH_TEXT ? text.slice(0, MAX_SEARCH_TEXT) : text;
  for (const raw of head.split(/\r?\n/, max * 20)) {
    if (out.length >= max) break;
    const line = raw.trim();
    if (!line || line.length > 1000 || NOISE.test(line)) continue;
    let p: string | null = null;
    const m = /^((?:[a-zA-Z]:)?[^:\t]+?):(\d+)(?:[:-]|$)/.exec(line);
    if (m) p = m[1];
    else if (bare && !/\t/.test(line) && !/:/.test(line.replace(/^[a-zA-Z]:/, "")) && /[./\\]/.test(line) && line !== "--") p = line;
    if (p && !/^\d+$/.test(p) && !seen.has(p)) {
      seen.add(p);
      out.push(p);
    }
  }
  return out;
}

function lastTwo(dir: string): string {
  return dir.split("/").filter(Boolean).slice(-2).join("/");
}

/**
 * État de l'extraction d'une session. `feed(ev)` renvoie les `GraphEvent`
 * nouveaux qu'apporte `ev` ; le même événement (ou le même `tool_result`)
 * repassé ne produit rien : la reconstruction est idempotente.
 */
export class GraphExtractor {
  readonly agents = new Map<string, AgentRef>();
  readonly nodes = new Map<string, GraphNode>();
  readonly links = new Map<string, GraphLink>();
  readonly stats: ExtractStats = {
    toolUses: 0,
    visits: 0,
    aggregated: 0,
    searchOverflow: 0,
    droppedLinks: 0,
    orphanResults: 0,
    waitingImports: 0,
  };

  #ctx: PathContext;
  #opts: Required<Omit<ExtractOptions, "cwd">>;
  #pending = new Map<string, Pending>();
  #done = new Set<string>();
  #ended = new Set<string>();
  #lastFile = new Map<string, string>();
  /** Nœuds de fichiers (y compris dossiers regroupés) et de recherche. */
  #fileCount = 0;
  #searchCount = 0;
  /** Clé de fichier → id du nœud (lui-même ou son dossier regroupé). Borné. */
  #fileIds = new Map<string, string>();
  #maxFileIds: number;
  /** Nœuds de fichiers réels : id → chemin normalisé. */
  #nodeKeys = new Map<string, NormPath>();
  /** C# : deux derniers segments du dossier → ids des `.cs`. */
  #csByDir = new Map<string, string[]>();
  /** Candidat d'import (clé) → importeurs en attente. */
  #waitPath = new Map<string, { source: string; spec: string }[]>();
  /** C# : suffixe de dossier → importeurs en attente. */
  #waitSuffix = new Map<string, Set<string>>();
  /** `source|spec` déjà en attente ou résolus (pas de réinscription à chaque relecture). */
  #waiting = new Set<string>();
  #resolved = new Set<string>();
  #waitCount = 0;

  constructor(opts: ExtractOptions = {}) {
    this.#ctx = pathContext(opts.cwd ?? null);
    this.#opts = {
      sequence: opts.sequence ?? true,
      imports: opts.imports ?? true,
      maxNodes: opts.maxNodes ?? 5_000,
      maxSearchNodes: opts.maxSearchNodes ?? 1_000,
      maxLinks: opts.maxLinks ?? 20_000,
      maxSearchResults: opts.maxSearchResults ?? 200,
      mainLabel: opts.mainLabel ?? "Agent principal",
      mainColor: opts.mainColor ?? MAIN_COLOR,
    };
    this.#maxFileIds = Math.max(20_000, this.#opts.maxNodes * 4);
  }

  get cwd(): string | null {
    return this.#ctx.cwd;
  }

  /**
   * cwd connu après la création (onglet dont le dossier est choisi plus
   * tard) : même effet qu'un événement `starting` (nœuds relatifs rattachés).
   */
  setCwd(cwd: string): void {
    if (cwd.trim()) this.#setCwd(cwd);
  }

  feed(ev: CoreEvent): GraphEvent[] {
    const out: GraphEvent[] = [];
    switch (ev.kind) {
      case "starting":
        if (ev.cwd) this.#setCwd(ev.cwd);
        break;
      case "agent":
        this.#agentEvent(ev as unknown as AgentEvent, out);
        break;
      case "block_done": {
        if (ev.block.type !== "ToolUse") break;
        const b = ev.block;
        if (this.#done.has(b.tool_use_id) || this.#pending.has(b.tool_use_id)) break;
        const slim = this.#slim(b.name, b.input, ev.thread, ev.t);
        if (slim) {
          this.#pending.set(b.tool_use_id, slim);
          if (this.#pending.size > MAX_PENDING) this.#pending.delete(this.#pending.keys().next().value as string);
        }
        if (b.name === "Agent" || b.name === "Task") {
          const inp = obj(b.input);
          const type = str(inp?.subagent_type) ?? "";
          this.#upsertAgent(
            { id: b.tool_use_id, label: str(inp?.description) ?? (agentName(type) || "Sous-agent"), color: subAgentColor(b.tool_use_id, null, type) },
            out,
            false,
          );
        }
        break;
      }
      case "tool_result": {
        if (this.#done.has(ev.tool_use_id)) break;
        const p = this.#pending.get(ev.tool_use_id);
        if (!p) {
          this.stats.orphanResults++;
          break;
        }
        this.#pending.delete(ev.tool_use_id);
        this.#markDone(ev.tool_use_id);
        this.stats.toolUses++;
        if ((p.name === "Agent" || p.name === "Task") && !ev.is_error) {
          const m = obj(ev.meta);
          if (!(m && (m.isAsync === true || m.status === "async_launched"))) this.#end(ev.tool_use_id, out);
        }
        if (ev.is_error) break;
        this.#toolResult(p, ev.content, ev.meta, out);
        break;
      }
      default:
        break;
    }
    return out;
  }

  /** Entrée réduite d'un appel (le contenu d'un Write ou d'un Edit n'est pas gardé). */
  #slim(name: string, input: JsonValue, thread: string, t: number): Pending | null {
    const inp = obj(input);
    const base = { name, thread, t };
    if (FILE_TOOLS[name]) {
      const path = str(inp?.file_path) ?? str(inp?.notebook_path) ?? undefined;
      return { ...base, path };
    }
    if (name === "Grep" || name === "Glob") {
      const extra = name === "Glob" ? "" : [str(inp?.glob), str(inp?.type)].filter(Boolean).join(" ");
      return {
        ...base,
        pattern: str(inp?.pattern) ?? undefined,
        scope: str(inp?.path) ?? "",
        extra,
        mode: str(inp?.output_mode) ?? undefined,
      };
    }
    if (name === "Bash" || name === "PowerShell") {
      const c = str(inp?.command);
      return c && c.length <= MAX_COMMAND ? { ...base, command: c } : null;
    }
    if (name === "Agent" || name === "Task") return base;
    return null;
  }

  // --- cwd ------------------------------------------------------------------

  /**
   * Nouveau cwd : les nœuds déjà créés en relatif (cwd inconnu) gardent leur
   * id et reçoivent leur chemin absolu ; leur clé absolue devient un alias,
   * pour qu'une visite ultérieure en absolu tombe sur le même nœud.
   */
  #setCwd(cwd: string): void {
    const ctx = pathContext(cwd);
    if (ctx.cwd === this.#ctx.cwd) return;
    this.#ctx = ctx;
    for (const [id, np] of this.#nodeKeys) {
      if (np.abs) continue;
      const n = normalizePath(np.display, ctx);
      if (!n?.abs) continue;
      if (!this.#fileIds.has(n.key)) this.#fileIds.set(n.key, id);
      this.#nodeKeys.set(id, { ...n, display: np.display, group: np.group, label: np.label });
      const node = this.nodes.get(id);
      if (node) node.abs = n.abs;
    }
  }

  // --- agents ---------------------------------------------------------------

  #agentEvent(a: AgentEvent, out: GraphEvent[]): void {
    const label = a.description?.trim() || agentName(a.agent_type) || "Sous-agent";
    // Couleur précise (AgentEvent.color) : elle remplace une estimation antérieure.
    this.#upsertAgent({ id: a.tool_use_id, label, color: subAgentColor(a.tool_use_id, a.color, a.agent_type) }, out, true);
    if (a.status === "Completed" || a.status === "Failed" || a.status === "Stopped") this.#end(a.tool_use_id, out);
  }

  #upsertAgent(ref: AgentRef, out: GraphEvent[], authoritative: boolean): void {
    const cur = this.agents.get(ref.id);
    if (cur && (!authoritative || (cur.label === ref.label && cur.color === ref.color))) return;
    this.agents.set(ref.id, ref);
    out.push({ type: "agent", agent: { ...ref } });
  }

  #end(id: string, out: GraphEvent[]): void {
    if (this.#ended.has(id) || !this.agents.has(id)) return;
    this.#ended.add(id);
    out.push({ type: "agent_end", agent: id });
  }

  #agentFor(thread: string, out: GraphEvent[]): string {
    const id = thread === "main" ? MAIN_AGENT : thread;
    if (!this.agents.has(id)) {
      const ref: AgentRef =
        id === MAIN_AGENT
          ? { id, label: this.#opts.mainLabel, color: this.#opts.mainColor }
          : { id, label: "Sous-agent", color: subAgentColor(id, null, null) };
      this.#upsertAgent(ref, out, false);
    }
    return id;
  }

  #markDone(id: string): void {
    this.#done.add(id);
    if (this.#done.size > MAX_DONE) this.#done.delete(this.#done.values().next().value as string);
  }

  // --- outils ---------------------------------------------------------------

  #toolResult(p: Pending, content: ResultPart[], meta: JsonValue | null, out: GraphEvent[]): void {
    const action = FILE_TOOLS[p.name];
    if (action) {
      const m = obj(meta);
      const raw = p.path ?? str(obj(m?.file)?.filePath) ?? str(m?.filePath);
      if (!raw) return;
      const agent = this.#agentFor(p.thread, out);
      const nid = this.#fileNode(raw, null, out);
      if (!nid) return;
      this.#visit(agent, nid, action, p, out);
      this.#sequence(agent, nid, out);
      if (action === "read" && this.#opts.imports) {
        const fileContent = str(obj(m?.file)?.content);
        this.#imports(nid, fileContent ?? stripReadNumbers(resultText(content)), out);
      }
      return;
    }
    if (p.name === "Grep" || p.name === "Glob") {
      if (!p.pattern) return;
      const agent = this.#agentFor(p.thread, out);
      const sid = this.#searchNode(p.name.toLowerCase(), p.pattern + (p.extra ? ` [${p.extra}]` : ""), p.scope ?? "", out);
      this.#visit(agent, sid, "search", p, out);
      // Grep en mode contenu : lignes `chemin:ligne:texte` seulement.
      const bare = p.name === "Glob" || p.mode !== "content";
      const m = obj(meta);
      const names = m?.filenames;
      const files =
        Array.isArray(names) && names.length > 0
          ? names.filter((x): x is string => typeof x === "string").slice(0, this.#opts.maxSearchResults)
          : searchOutputPaths(m && typeof m.content === "string" ? m.content : resultText(content), this.#opts.maxSearchResults, bare);
      // Les chemins relatifs de Grep/Glob sont relatifs au cwd.
      for (const f of files) {
        const fid = this.#fileNode(f, null, out);
        if (fid) this.#link(sid, fid, "search", out);
      }
      return;
    }
    if (p.command) this.#bash(p, resultText(content), out);
  }

  #bash(p: Pending, text: string, out: GraphEvent[]): void {
    const findings = parseBash(p.command!, this.#ctx.cwd);
    if (findings.length === 0) return;
    let agent: string | null = null;
    for (const f of findings) {
      const base = f.base ? normalizePath(f.base, this.#ctx)?.abs ?? null : null;
      if (f.kind === "read") {
        // Fichier signalé absent dans la sortie (`cat x; echo ok` réussit quand même).
        if (readFailed(text, f.path)) continue;
        agent ??= this.#agentFor(p.thread, out);
        const id = this.#fileNode(f.path, base, out);
        if (!id) continue;
        this.#visit(agent, id, "read", p, out, f.via, true);
        this.#sequence(agent, id, out);
        continue;
      }
      agent ??= this.#agentFor(p.thread, out);
      const sid = this.#searchNode(f.tool, f.pattern, f.tool === "ls" ? "" : f.targets.join(" "), out, base);
      this.#visit(agent, sid, "search", p, out, f.tool === "git" ? "git ls-files" : f.tool, true);
      if (f.tool === "ls") {
        for (const e of parseLsOutput(text, f.targets).slice(0, this.#opts.maxSearchResults)) {
          const rel = e.dir ? `${toPosix(e.dir, this.#ctx.win)}/${e.name}` : e.name;
          // Entrée sans extension (sans doute un dossier) : seulement si le fichier est déjà connu.
          if (!extname(e.name) && !this.#fileIds.has(normalizePath(rel, this.#ctx, base)?.key ?? rel)) continue;
          const id = this.#fileNode(rel, base, out);
          if (id) this.#link(sid, id, "search", out);
        }
        continue;
      }
      const files = new Set(searchOutputPaths(text, this.#opts.maxSearchResults, f.listFiles));
      // Cible unique qui ressemble à un fichier : la sortie n'a pas de préfixe de chemin.
      if (f.targets.length === 1 && extname(f.targets[0]) && text.trim() !== "") files.add(f.targets[0]);
      for (const path of files) {
        const id = this.#fileNode(path, base, out);
        if (id) this.#link(sid, id, "search", out);
      }
    }
  }

  #visit(agent: string, node: string, action: GraphVisit["action"], p: Pending, out: GraphEvent[], via?: string, probable?: boolean): void {
    this.stats.visits++;
    const visit: GraphVisit = { agent, node, action, t: p.t, tool: via ?? p.name, ...(probable ? { probable: true } : {}) };
    out.push({ type: "visit", visit });
  }

  #sequence(agent: string, node: string, out: GraphEvent[]): void {
    const prev = this.#lastFile.get(agent);
    this.#lastFile.set(agent, node);
    if (this.#opts.sequence && prev && prev !== node) this.#link(prev, node, "sequence", out);
  }

  #link(source: string, target: string, kind: GraphLink["kind"], out: GraphEvent[]): void {
    if (source === target) return;
    const id = `${kind}|${source}|${target}`;
    if (this.links.has(id)) return;
    if (this.links.size >= this.#opts.maxLinks) {
      this.stats.droppedLinks++;
      return;
    }
    const link: GraphLink = { source, target, kind };
    this.links.set(id, link);
    out.push({ type: "link", link: { ...link } });
  }

  // --- nœuds ----------------------------------------------------------------

  #searchNode(tool: string, pattern: string, scope: string, out: GraphEvent[], base?: string | null): string {
    const sc = scope && scope.indexOf(" ") < 0 ? normalizePath(scope, this.#ctx, base ?? null) : null;
    const scopeKey = sc ? sc.key : scope;
    const long = pattern.length > MAX_PATTERN || scopeKey.length > MAX_PATTERN;
    const shortPat = pattern.length > MAX_PATTERN ? pattern.slice(0, MAX_PATTERN) + "…" : pattern;
    const shortScope = scopeKey.length > MAX_PATTERN ? scopeKey.slice(0, MAX_PATTERN) + "…" : scopeKey;
    let id = `s:${tool}:${shortPat}@${shortScope}${long ? "#" + hash(pattern + "@" + scopeKey) : ""}`;
    if (this.nodes.has(id)) return id;
    if (this.#searchCount >= this.#opts.maxSearchNodes) {
      this.stats.searchOverflow++;
      id = "s:*";
      if (this.nodes.has(id)) return id;
      const node: GraphNode = { id, path: "…", label: "recherches …", group: "search", kind: "search", aggregate: true };
      this.nodes.set(id, node);
      out.push({ type: "node", node: { ...node } });
      return id;
    }
    this.#searchCount++;
    const shown = pattern.length > 48 ? pattern.slice(0, 47) + "…" : pattern;
    const node: GraphNode = {
      id,
      path: shortPat,
      label: `${tool} ${shown}`,
      group: "search",
      kind: "search",
      ...(scope ? { scope: sc ? sc.display : scope.slice(0, MAX_PATTERN) } : {}),
    };
    this.nodes.set(id, node);
    out.push({ type: "node", node: { ...node } });
    return id;
  }

  /** Id du nœud du fichier (créé au besoin), ou du dossier regroupé au-delà de `maxNodes`. */
  #fileNode(raw: string, base: string | null, out: GraphEvent[]): string | null {
    const np = normalizePath(raw, this.#ctx, base);
    if (!np || np.display === "." || np.label === "") return null;
    const known = this.#fileIds.get(np.key);
    if (known) return known;
    if (this.#fileCount >= this.#opts.maxNodes) {
      const gid = this.#groupNode(np, out);
      if (this.#fileIds.size < this.#maxFileIds) this.#fileIds.set(np.key, gid);
      this.stats.aggregated++;
      return gid;
    }
    const id = `f:${np.key}`;
    const node: GraphNode = { id, path: np.display, label: np.label, group: np.group, kind: "file", ...(np.abs ? { abs: np.abs } : {}) };
    this.nodes.set(id, node);
    this.#fileCount++;
    this.#fileIds.set(np.key, id);
    this.#nodeKeys.set(id, np);
    if (extname(np.key) === ".cs") {
      const k = lastTwo(dirname(np.key).toLowerCase());
      this.#csByDir.set(k, [...(this.#csByDir.get(k) ?? []), id]);
    }
    out.push({ type: "node", node: { ...node } });
    this.#resolveWaiting(id, np, out);
    return id;
  }

  /** Nœud « dossier » qui regroupe les fichiers au-delà de la borne (un seul « … » au-delà de 110 %). */
  #groupNode(np: NormPath, out: GraphEvent[]): string {
    const overflow = this.#fileCount >= Math.ceil(this.#opts.maxNodes * 1.1);
    const dirKey = overflow ? "*" : dirname(np.key);
    const id = `g:${dirKey}`;
    if (!this.nodes.has(id)) {
      const dir = overflow ? "…" : np.group || ".";
      const base = dir.split("/").filter(Boolean).pop() ?? dir;
      const node: GraphNode = {
        id,
        path: overflow ? "…" : `${dir}/`,
        label: overflow ? "…" : `${base}/…`,
        group: overflow ? "" : dirname(np.group),
        kind: "file",
        aggregate: true,
      };
      this.nodes.set(id, node);
      this.#fileCount++;
      out.push({ type: "node", node: { ...node } });
    }
    return id;
  }

  // --- imports ----------------------------------------------------------------

  #imports(source: string, text: string, out: GraphEvent[]): void {
    const np = this.#nodeKeys.get(source);
    if (!np || !text) return;
    const file = np.abs ?? np.display;
    const lower = (s: string) => (this.#ctx.win || /^[a-z]:\//.test(file) ? s.toLowerCase() : s);
    for (const ref of findImports(text, file)) this.#importRef(source, ref, lower, out);
  }

  /** Lien `import` : jamais vers un nœud regroupé (`g:`), qui n'est pas le fichier importé. */
  #importRef(source: string, ref: ImportRef, lower: (s: string) => string, out: GraphEvent[]): void {
    const key = `${source}|${ref.spec}`;
    if (this.#resolved.has(key) || this.#waiting.has(key)) return;
    if (ref.kind === "path") {
      for (const c of ref.candidates) {
        const id = this.#fileIds.get(lower(c));
        if (id && id !== source && !id.startsWith("g:")) {
          this.#resolved.add(key);
          this.#link(source, id, "import", out);
          return;
        }
      }
      if (this.#waitCount + ref.candidates.length > MAX_IMPORT_WAIT) return;
      this.#waiting.add(key);
      this.stats.waitingImports = this.#waiting.size;
      for (const c of ref.candidates) {
        const k = lower(c);
        const list = this.#waitPath.get(k) ?? [];
        list.push({ source, spec: ref.spec });
        this.#waitPath.set(k, list);
        this.#waitCount++;
      }
      return;
    }
    for (const id of this.#csByDir.get(ref.suffix) ?? []) if (id !== source) this.#link(source, id, "import", out);
    if (this.#waitCount >= MAX_IMPORT_WAIT) return;
    this.#waiting.add(key);
    this.stats.waitingImports = this.#waiting.size;
    const set = this.#waitSuffix.get(ref.suffix) ?? new Set<string>();
    set.add(source);
    this.#waitSuffix.set(ref.suffix, set);
    this.#waitCount++;
  }

  #resolveWaiting(id: string, np: NormPath, out: GraphEvent[]): void {
    const list = this.#waitPath.get(np.key);
    if (list) {
      this.#waitPath.delete(np.key);
      for (const w of list) {
        const key = `${w.source}|${w.spec}`;
        if (this.#resolved.has(key) || w.source === id) continue;
        this.#resolved.add(key);
        this.#waiting.delete(key);
        this.#link(w.source, id, "import", out);
      }
      this.stats.waitingImports = this.#waiting.size;
    }
    if (this.#waitSuffix.size > 0 && extname(np.key) === ".cs") {
      const set = this.#waitSuffix.get(lastTwo(dirname(np.key).toLowerCase()));
      if (set) for (const s of set) if (s !== id) this.#link(s, id, "import", out);
    }
  }
}

/** Extraction complète d'une liste d'événements (extracteur neuf). */
export function extractGraph(events: readonly CoreEvent[], opts: ExtractOptions = {}): GraphEvent[] {
  const x = new GraphExtractor(opts);
  const out: GraphEvent[] = [];
  for (const ev of events) out.push(...x.feed(ev));
  return out;
}
