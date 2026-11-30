// Extraction du graphe des fichiers vus (J20, décision 29) à partir des
// `CoreEvent` d'une session : déterministe (mêmes événements → mêmes
// `GraphEvent`), sans effet de bord, rien n'est lu sur disque ni exécuté.
//
// Sources :
// - `block_done` ToolUse : entrée de l'outil, gardée jusqu'à son résultat ;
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
import { parseBash, parseLsOutput } from "./bash";
import type { AgentRef, GraphEvent, GraphLink, GraphNode, GraphVisit } from "./feed";
import { findImports, stripReadNumbers, type ImportRef } from "./imports";
import { basename, dirname, extname, normalizePath, pathContext, toPosix, type NormPath, type PathContext } from "./paths";

export type ExtractOptions = {
  /** cwd de la session si aucun `starting` n'est vu (historique, fixtures). */
  cwd?: string | null;
  /** Liens `sequence` (fichier visité juste avant par le même agent). Défaut : oui. */
  sequence?: boolean;
  /** Liens `import` tirés du contenu des Read. Défaut : oui. */
  imports?: boolean;
  /** Nœuds au-delà desquels les nouveaux fichiers sont regroupés par dossier. Défaut : 5 000. */
  maxNodes?: number;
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

/** Palette stable des sous-agents sans couleur connue (même teintes que `colors.ts`). */
const FALLBACK = ["#8FB8E8", "#9BD17F", "#F2A96B", "#C4A6EF", "#F29CC4", "#88D3DC", "#E8CF7C", "#FF7F86"];

function hash(s: string): number {
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

/** Couleur d'un sous-agent : pastille de l'app, sinon palette stable par id. */
export function subAgentColor(id: string, color: string | null | undefined, agentType: string | null | undefined): string {
  const c = agentColor(color, agentType);
  return c !== AGENT_NEUTRAL ? c : FALLBACK[hash(id) % FALLBACK.length];
}

export type ExtractStats = {
  toolUses: number;
  visits: number;
  /** Fichiers regroupés dans un nœud de dossier (borne `maxNodes`). */
  aggregated: number;
  droppedLinks: number;
  /** Résultats d'outils sans appel connu (début d'historique omis…). */
  orphanResults: number;
};

type Pending = { name: string; input: JsonValue; thread: string; t: number };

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
 * Chemins de fichiers d'une sortie de recherche (Glob, Grep, rg, grep) : une
 * ligne par fichier, ou `chemin:ligne:texte` / `chemin:nombre`. Borné.
 */
export function searchOutputPaths(text: string, max = 200): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const raw of text.split(/\r?\n/)) {
    if (out.length >= max) break;
    const line = raw.trim();
    if (!line || line.length > 1000 || NOISE.test(line)) continue;
    let p: string | null = null;
    const m = /^((?:[a-zA-Z]:)?[^:\t]+?):(\d+)(?:[:-]|$)/.exec(line);
    if (m) p = m[1];
    else if (!/[\t]/.test(line) && !/:/.test(line.replace(/^[a-zA-Z]:/, "")) && /[./\\]/.test(line) && !/^--$/.test(line)) p = line;
    if (p && !/^\d+$/.test(p) && !seen.has(p)) {
      seen.add(p);
      out.push(p);
    }
  }
  return out;
}

/** Fichiers d'un résultat Glob/Grep : `meta.filenames` si présent, sinon le texte. */
function searchResultPaths(content: ResultPart[], meta: JsonValue | null, max: number): string[] {
  const m = obj(meta);
  const names = m?.filenames;
  if (Array.isArray(names) && names.length > 0) return names.filter((x): x is string => typeof x === "string").slice(0, max);
  const text = m && typeof m.content === "string" ? m.content : resultText(content);
  return searchOutputPaths(text, max);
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
  readonly stats: ExtractStats = { toolUses: 0, visits: 0, aggregated: 0, droppedLinks: 0, orphanResults: 0 };

  #ctx: PathContext;
  #cwdFixed: boolean;
  #opts: Required<Omit<ExtractOptions, "cwd">>;
  #pending = new Map<string, Pending>();
  #done = new Set<string>();
  #ended = new Set<string>();
  #lastFile = new Map<string, string>();
  /** Clé de fichier → id du nœud (lui-même ou son dossier regroupé). */
  #fileIds = new Map<string, string>();
  /** Candidat d'import (clé) → importeurs en attente. */
  #waitPath = new Map<string, { source: string; spec: string }[]>();
  #waitSuffix: { source: string; spec: string; suffix: string }[] = [];
  #waitCount = 0;
  #resolved = new Set<string>();
  #nodeKeys = new Map<string, NormPath>();

  constructor(opts: ExtractOptions = {}) {
    this.#ctx = pathContext(opts.cwd ?? null);
    this.#cwdFixed = false;
    this.#opts = {
      sequence: opts.sequence ?? true,
      imports: opts.imports ?? true,
      maxNodes: opts.maxNodes ?? 5_000,
      maxLinks: opts.maxLinks ?? 20_000,
      maxSearchResults: opts.maxSearchResults ?? 200,
      mainLabel: opts.mainLabel ?? "Agent principal",
      mainColor: opts.mainColor ?? MAIN_COLOR,
    };
  }

  get cwd(): string | null {
    return this.#ctx.cwd;
  }

  feed(ev: CoreEvent): GraphEvent[] {
    const out: GraphEvent[] = [];
    switch (ev.kind) {
      case "starting":
        if (!this.#cwdFixed && ev.cwd) {
          this.#ctx = pathContext(ev.cwd);
          this.#cwdFixed = true;
        }
        break;
      case "agent":
        this.#agentEvent(ev as unknown as AgentEvent, out);
        break;
      case "block_done": {
        if (ev.block.type !== "ToolUse") break;
        const b = ev.block;
        if (this.#done.has(b.tool_use_id) || this.#pending.has(b.tool_use_id)) break;
        this.#pending.set(b.tool_use_id, { name: b.name, input: b.input, thread: ev.thread, t: ev.t });
        if (this.#pending.size > MAX_PENDING) this.#pending.delete(this.#pending.keys().next().value as string);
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
    const inp = obj(p.input);
    const action = FILE_TOOLS[p.name];
    if (action) {
      const raw = str(inp?.file_path) ?? str(inp?.notebook_path) ?? str(obj(obj(meta)?.file)?.filePath) ?? str(obj(meta)?.filePath);
      if (!raw) return;
      const agent = this.#agentFor(p.thread, out);
      const id = this.#fileNode(raw, null, out);
      if (!id) return;
      this.#visit(agent, id, action, p, out);
      this.#sequence(agent, id, out);
      if (action === "read" && this.#opts.imports) {
        const m = obj(meta);
        const fileContent = str(obj(m?.file)?.content);
        const text = fileContent ?? stripReadNumbers(resultText(content));
        this.#imports(id, text, out);
      }
      return;
    }
    if (p.name === "Grep" || p.name === "Glob") {
      const pattern = str(inp?.pattern);
      if (!pattern) return;
      const scope = str(inp?.path) ?? "";
      const extra = p.name === "Glob" ? "" : [str(inp?.glob), str(inp?.type)].filter(Boolean).join(" ");
      const agent = this.#agentFor(p.thread, out);
      const sid = this.#searchNode(p.name.toLowerCase(), pattern + (extra ? ` [${extra}]` : ""), scope, out);
      this.#visit(agent, sid, "search", p, out);
      const base = scope ? normalizePath(scope, this.#ctx)?.abs ?? null : null;
      for (const f of searchResultPaths(content, meta, this.#opts.maxSearchResults)) {
        // Les chemins relatifs de Grep/Glob sont relatifs au cwd ; repli sur `path`.
        const fid = this.#fileNode(f, null, out) ?? (base ? this.#fileNode(f, base, out) : null);
        if (fid) this.#link(sid, fid, "search", out);
      }
      return;
    }
    if (p.name === "Bash" || p.name === "PowerShell") {
      const cmd = str(inp?.command);
      if (!cmd) return;
      const findings = parseBash(cmd, this.#ctx.cwd);
      if (findings.length === 0) return;
      const agent = this.#agentFor(p.thread, out);
      const text = resultText(content);
      for (const f of findings) {
        const base = f.base ? normalizePath(f.base, this.#ctx)?.abs ?? null : null;
        if (f.kind === "read") {
          const id = this.#fileNode(f.path, base, out);
          if (!id) continue;
          this.#visit(agent, id, "read", p, out, f.via);
          this.#sequence(agent, id, out);
          continue;
        }
        // `ls` : le motif est déjà le(s) dossier(s) listé(s), pas de portée en plus.
        const sid = this.#searchNode(f.tool, f.pattern, f.tool === "ls" ? "" : f.targets.join(" "), out, base);
        this.#visit(agent, sid, "search", p, out, f.tool);
        if (f.tool === "ls") {
          for (const e of parseLsOutput(text, f.targets).slice(0, this.#opts.maxSearchResults)) {
            const rel = e.dir ? `${toPosix(e.dir, this.#ctx.win)}/${e.name}` : e.name;
            // Entrée sans extension (sans doute un dossier) : seulement si le fichier est déjà connu.
            if (!extname(e.name) && !this.#fileIds.has(this.#keyOf(rel, base))) continue;
            const id = this.#fileNode(rel, base, out);
            if (id) this.#link(sid, id, "search", out);
          }
        } else {
          const files = new Set(searchOutputPaths(text, this.#opts.maxSearchResults));
          // Cible unique qui ressemble à un fichier : la sortie n'a pas de préfixe de chemin.
          if (f.targets.length === 1 && extname(f.targets[0])) files.add(f.targets[0]);
          for (const path of files) {
            const id = this.#fileNode(path, base, out);
            if (id) this.#link(sid, id, "search", out);
          }
        }
      }
    }
  }

  #visit(agent: string, node: string, action: GraphVisit["action"], p: Pending, out: GraphEvent[], via?: string): void {
    this.stats.visits++;
    const visit: GraphVisit = { agent, node, action, t: p.t, tool: via ?? p.name };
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

  #keyOf(raw: string, base: string | null): string {
    return normalizePath(raw, this.#ctx, base)?.key ?? raw;
  }

  #searchNode(tool: string, pattern: string, scope: string, out: GraphEvent[], base?: string | null): string {
    const sc = scope ? normalizePath(scope.split(" ")[0], this.#ctx, base ?? null) : null;
    const scopeKey = scope ? (sc && scope.indexOf(" ") < 0 ? sc.key : scope) : "";
    const id = `s:${tool}:${pattern}@${scopeKey}`;
    if (!this.nodes.has(id)) {
      const shown = pattern.length > 48 ? pattern.slice(0, 47) + "…" : pattern;
      const node: GraphNode = {
        id,
        path: pattern,
        label: `${tool} ${shown}`,
        group: "search",
        kind: "search",
        ...(scope ? { scope: sc && scope.indexOf(" ") < 0 ? sc.display : scope } : {}),
      };
      this.nodes.set(id, node);
      out.push({ type: "node", node: { ...node } });
    }
    return id;
  }

  /** Id du nœud du fichier (créé au besoin), ou du dossier regroupé au-delà de `maxNodes`. */
  #fileNode(raw: string, base: string | null, out: GraphEvent[]): string | null {
    const np = normalizePath(raw, this.#ctx, base);
    if (!np || np.display === "." || np.label === "") return null;
    const known = this.#fileIds.get(np.key);
    if (known) return known;
    if (this.nodes.size >= this.#opts.maxNodes) {
      const gid = this.#groupNode(np, out);
      this.#fileIds.set(np.key, gid);
      this.stats.aggregated++;
      return gid;
    }
    const id = `f:${np.key}`;
    const node: GraphNode = { id, path: np.display, label: np.label, group: np.group, kind: "file", ...(np.abs ? { abs: np.abs } : {}) };
    this.nodes.set(id, node);
    this.#fileIds.set(np.key, id);
    this.#nodeKeys.set(id, np);
    out.push({ type: "node", node: { ...node } });
    this.#resolveWaiting(id, np, out);
    return id;
  }

  /** Nœud « dossier » qui regroupe les fichiers au-delà de la borne (un seul « … » au-delà de 110 %). */
  #groupNode(np: NormPath, out: GraphEvent[]): string {
    const overflow = this.nodes.size >= Math.ceil(this.#opts.maxNodes * 1.1);
    const dirKey = overflow ? "*" : dirname(np.key);
    const id = `g:${dirKey}`;
    if (!this.nodes.has(id)) {
      const dir = overflow ? "…" : np.group || ".";
      const node: GraphNode = {
        id,
        path: overflow ? "…" : `${dir}/`,
        label: overflow ? "…" : `${basename(dir) || dir}/…`,
        group: overflow ? "" : dirname(np.group),
        kind: "file",
        aggregate: true,
      };
      this.nodes.set(id, node);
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

  #importRef(source: string, ref: ImportRef, lower: (s: string) => string, out: GraphEvent[]): void {
    const done = `${source}|${ref.spec}`;
    if (this.#resolved.has(done)) return;
    if (ref.kind === "path") {
      for (const c of ref.candidates) {
        const id = this.#fileIds.get(lower(c));
        if (id && id !== source) {
          this.#resolved.add(done);
          this.#link(source, id, "import", out);
          return;
        }
      }
      for (const c of ref.candidates) {
        if (this.#waitCount >= MAX_IMPORT_WAIT) return;
        const k = lower(c);
        const list = this.#waitPath.get(k) ?? [];
        list.push({ source, spec: ref.spec });
        this.#waitPath.set(k, list);
        this.#waitCount++;
      }
      return;
    }
    for (const [id, np] of this.#nodeKeys) {
      if (id !== source && this.#suffixMatch(np, ref.suffix)) this.#link(source, id, "import", out);
    }
    if (this.#waitSuffix.length < MAX_IMPORT_WAIT) this.#waitSuffix.push({ source, spec: ref.spec, suffix: ref.suffix });
  }

  #suffixMatch(np: NormPath, suffix: string): boolean {
    if (extname(np.key) !== ".cs") return false;
    const dir = dirname(np.key).toLowerCase();
    return dir === suffix || dir.endsWith("/" + suffix);
  }

  #resolveWaiting(id: string, np: NormPath, out: GraphEvent[]): void {
    const list = this.#waitPath.get(np.key);
    if (list) {
      this.#waitPath.delete(np.key);
      for (const w of list) {
        const done = `${w.source}|${w.spec}`;
        if (this.#resolved.has(done) || w.source === id) continue;
        this.#resolved.add(done);
        this.#link(w.source, id, "import", out);
      }
    }
    if (this.#waitSuffix.length > 0 && extname(np.key) === ".cs")
      for (const w of this.#waitSuffix) if (w.source !== id && this.#suffixMatch(np, w.suffix)) this.#link(w.source, id, "import", out);
  }
}

/** Extraction complète d'une liste d'événements (extracteur neuf). */
export function extractGraph(events: readonly CoreEvent[], opts: ExtractOptions = {}): GraphEvent[] {
  const x = new GraphExtractor(opts);
  const out: GraphEvent[] = [];
  for (const ev of events) out.push(...x.feed(ev));
  return out;
}
