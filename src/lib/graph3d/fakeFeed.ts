// Faux flux de démonstration : de faux agents se promènent dans une
// arborescence factice (mais plausible) d'application Tauri + Svelte,
// lisent des fichiers voisins, en découvrent de nouveaux, font des
// recherches et quelques modifications. Respecte le contrat
// `src/lib/graph/feed.ts`.
//
// Déterministe (graine) : `step(dt)` fait avancer l'horloge du flux ;
// `start()` l'anime en temps réel (minuterie) à la vitesse choisie.

import type { AgentRef, GraphEvent, GraphFeed, GraphLink, GraphNode, GraphVisit } from "../graph/feed";
import { hashString, pick, rng } from "./random";

/** Couleurs des pastilles d'agents (bleu, vert, orange, violet, rose, cyan). */
export const AGENT_COLORS = ["#4a90d9", "#3ccf7a", "#f0973c", "#a46cf0", "#f062b0", "#33d1d6"] as const;

const AGENT_NAMES = ["Principal", "Explorateur", "Relecteur", "Testeur", "Rédacteur", "Architecte", "Enquêteur", "Bâtisseur"];

const SEARCH_PATTERNS = [
  "onMount",
  "GraphFeed",
  "invoke(",
  "fn spawn",
  "TODO",
  "session_id",
  "$state",
  "tool_use",
  "resync",
  "**/*.svelte",
  "src-tauri/**/*.rs",
  "prefers-reduced-motion",
  "export function",
  "impl Drop",
  "pending",
];

/** Arborescence factice : dossier → fichiers. */
const TREE: Record<string, string[]> = {
  "": ["package.json", "vite.config.ts", "tsconfig.json", "index.html", "README.md"],
  src: ["App.svelte", "main.ts", "app.css", "vite-env.d.ts"],
  "src/lib/components": [
    "AgentCard.svelte",
    "TabBar.svelte",
    "Composer.svelte",
    "MessageList.svelte",
    "ToolCall.svelte",
    "Palette.svelte",
    "Overview.svelte",
    "QuestionCard.svelte",
    "DiffView.svelte",
    "StatusBar.svelte",
    "Settings.svelte",
    "TitleBar.svelte",
    "Attachments.svelte",
    "VersionNotice.svelte",
  ],
  "src/lib/state": ["session.ts", "tabs.ts", "agents.ts", "palette.ts", "theme.ts", "keys.ts", "openTabs.ts", "restart.ts"],
  "src/lib/core": ["ipc.ts", "events.ts", "protocol.ts", "bindings.ts", "resync.ts", "remote.ts"],
  "src/lib/render": ["markdown.ts", "highlight.ts", "toolArgs.ts", "diff.ts", "sanitize.ts"],
  "src/lib/forms": ["forms.ts", "FormView.svelte", "schema.ts", "answers.ts"],
  "src/lib/graph": ["feed.ts", "collect.ts", "normalize.ts"],
  "src/lib/graph3d": ["engine.ts", "layout.ts", "state.ts", "Orb.svelte"],
  "src-tauri": ["Cargo.toml", "tauri.conf.json", "build.rs"],
  "src-tauri/src": ["main.rs", "lib.rs", "session.rs", "host.rs", "pty.rs", "protocol.rs", "paths.rs", "logging.rs"],
  "src-tauri/src/commands": ["mod.rs", "sessions.rs", "files.rs", "forms.rs", "update.rs", "window.rs"],
  "src-tauri/src/update": ["mod.rs", "download.rs", "verify.rs", "swap.rs"],
  "src-tauri/src/claude": ["mod.rs", "stream.rs", "events.rs", "spawn.rs", "transcript.rs"],
  docs: ["plan.md", "spec.md", "decisions.md", "architecture.md", "glossaire.md"],
  "docs/jalons": Array.from({ length: 20 }, (_, i) => `J${String(i + 1).padStart(2, "0")}.md`),
  "e2e/unit": [
    "session.test.ts",
    "tabs.test.ts",
    "agents.test.ts",
    "palette.test.ts",
    "render.test.ts",
    "forms.test.ts",
    "resync.test.ts",
    "keys.test.ts",
  ],
  e2e: ["playwright.config.ts", "scenarios.ts", "tabs.spec.ts", "sessions.spec.ts", "form.spec.ts", "overview.spec.ts"],
  tools: ["contract-fingerprint.mjs", "release.mjs"],
  "tools/manager-db": ["db.mjs", "schema.sql"],
};

/** Dossiers « dépendances » : un composant importe l'état, l'état importe le cœur… */
const LAYERS: Record<string, string[]> = {
  src: ["src/lib/components", "src/lib/state"],
  "src/lib/components": ["src/lib/state", "src/lib/render", "src/lib/forms", "src/lib/core"],
  "src/lib/state": ["src/lib/core"],
  "src/lib/forms": ["src/lib/state", "src/lib/render"],
  "src/lib/graph3d": ["src/lib/graph"],
  "src/lib/graph": ["src/lib/core"],
  "src-tauri/src": ["src-tauri/src/commands", "src-tauri/src/claude"],
  "src-tauri/src/commands": ["src-tauri/src", "src-tauri/src/update", "src-tauri/src/claude"],
  "src-tauri/src/update": ["src-tauri/src"],
  "src-tauri/src/claude": ["src-tauri/src"],
  "e2e/unit": ["src/lib/state", "src/lib/core", "src/lib/render", "src/lib/forms"],
  e2e: ["e2e/unit", "src"],
  "docs/jalons": ["docs"],
  docs: ["docs/jalons"],
};

interface FakeFile {
  path: string;
  group: string;
  imports: string[];
}

/** Univers des fichiers (au moins `min` fichiers : complété par des fichiers numérotés). */
export function buildUniverse(min = 0, seed = 1): FakeFile[] {
  const r = rng(seed ^ 0x5eed);
  const files: FakeFile[] = [];
  for (const [dir, names] of Object.entries(TREE)) {
    for (const name of names) files.push({ path: dir ? `${dir}/${name}` : name, group: dir, imports: [] });
  }
  const extraDirs = [
    ["src/lib/components/widgets", "Widget", ".svelte"],
    ["src/lib/state/stores", "store", ".ts"],
    ["src-tauri/src/claude/parsers", "parser", ".rs"],
    ["docs/notes", "note", ".md"],
    ["e2e/unit/graph", "case", ".test.ts"],
  ] as const;
  let k = 0;
  while (files.length < min) {
    const [dir, stem, ext] = extraDirs[k % extraDirs.length];
    files.push({ path: `${dir}/${stem}${String(Math.floor(k / extraDirs.length) + 1).padStart(2, "0")}${ext}`, group: dir, imports: [] });
    k++;
  }
  const byDir = new Map<string, FakeFile[]>();
  for (const f of files) {
    const l = byDir.get(f.group);
    if (l) l.push(f);
    else byDir.set(f.group, [f]);
  }
  for (const f of files) {
    const n = 1 + Math.floor(r() * 3);
    for (let i = 0; i < n; i++) {
      const parent = f.group.includes("/") ? f.group.slice(0, f.group.lastIndexOf("/")) : "";
      const layers = LAYERS[f.group] ?? LAYERS[parent] ?? [parent];
      const dir = r() < 0.55 ? f.group : pick(r, layers);
      const pool = byDir.get(dir);
      if (!pool || pool.length === 0) continue;
      const t = pick(r, pool);
      if (t !== f && !f.imports.includes(t.path)) f.imports.push(t.path);
    }
  }
  return files;
}

export function fileId(path: string): string {
  return `f:${path.toLowerCase()}`;
}

function fileNode(f: FakeFile): GraphNode {
  const slash = f.path.lastIndexOf("/");
  return { id: fileId(f.path), path: f.path, label: slash >= 0 ? f.path.slice(slash + 1) : f.path, group: f.group, kind: "file" };
}

interface FakeAgent {
  ref: AgentRef;
  at: string | null; // chemin
  nextAt: number;
  left: number; // actions restantes avant la fin
  results: string[]; // résultats de recherche à lire
}

export interface FakeFeedOptions {
  seed?: number;
  /** Nombre d'agents simultanés visés (1..6). */
  agents?: number;
  /** Multiplicateur de vitesse (1 = une action toutes les ~0,8 s par agent). */
  speed?: number;
  /** Nombre de fichiers déjà connus au départ. */
  initialNodes?: number;
  /** Taille minimale de l'univers de fichiers (pour les mesures, ex. 300). */
  universe?: number;
}

export class FakeFeed implements GraphFeed {
  private r: () => number;
  private files: FakeFile[];
  private byPath = new Map<string, FakeFile>();
  private known = new Set<string>(); // chemins connus
  private nodes: GraphNode[] = [];
  private links: GraphLink[] = [];
  private linkKeys = new Set<string>();
  private agents = new Map<string, FakeAgent>();
  private listeners = new Set<(ev: GraphEvent) => void>();
  private clock = 0;
  private readonly epoch = Date.UTC(2026, 10, 30, 9, 0, 0);
  private nextSpawnAt = 0;
  private agentSeq = 0;
  private searchSeq = 0;
  private timer: ReturnType<typeof setInterval> | null = null;
  private lastReal = 0;
  target: number;
  speed: number;

  constructor(opts: FakeFeedOptions = {}) {
    const seed = opts.seed ?? 7;
    this.r = rng(seed);
    this.target = clampAgents(opts.agents ?? 4);
    this.speed = opts.speed ?? 1;
    this.files = buildUniverse(opts.universe ?? 0, seed);
    for (const f of this.files) this.byPath.set(f.path, f);
    // Fichiers déjà vus : on part de points d'entrée et on suit les imports.
    const want = Math.min(opts.initialNodes ?? 30, this.files.length);
    const entries = ["src/App.svelte", "src-tauri/src/lib.rs", "docs/plan.md", "package.json"];
    const queue = entries.filter((p) => this.byPath.has(p));
    while (this.known.size < want) {
      const p = queue.shift() ?? pick(this.r, this.files).path;
      if (this.known.has(p)) continue;
      this.discover(p, false);
      for (const i of this.byPath.get(p)!.imports) queue.push(i);
    }
    for (let i = 0; i < this.target; i++) this.spawn(false);
  }

  snapshot(): { agents: AgentRef[]; nodes: GraphNode[]; links: GraphLink[] } {
    return {
      agents: [...this.agents.values()].map((a) => a.ref),
      nodes: [...this.nodes],
      links: [...this.links],
    };
  }

  subscribe(fn: (ev: GraphEvent) => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  /** Agents actifs (légende). */
  activeAgents(): AgentRef[] {
    return [...this.agents.values()].map((a) => a.ref);
  }

  get nodeCount(): number {
    return this.nodes.length;
  }

  get time(): number {
    return this.clock;
  }

  setSpeed(s: number): void {
    this.speed = Math.max(0.05, s);
  }

  setAgentCount(n: number): void {
    this.target = clampAgents(n);
    // Trop d'agents : les plus anciens finissent bientôt.
    const extra = this.agents.size - this.target;
    if (extra > 0) [...this.agents.values()].slice(0, extra).forEach((a) => (a.left = Math.min(a.left, 1)));
  }

  /** Avance l'horloge du flux de `dt` millisecondes (déjà multipliées par la vitesse). */
  step(dt: number): void {
    const end = this.clock + dt;
    // Pas internes de 50 ms au plus, pour garder l'ordre des actions.
    while (this.clock < end) {
      this.clock = Math.min(end, this.clock + 50);
      if (this.agents.size < this.target && this.clock >= this.nextSpawnAt) this.spawn(true);
      for (const a of [...this.agents.values()]) {
        if (this.clock >= a.nextAt) this.act(a);
      }
    }
  }

  /** Animation en temps réel. */
  start(): void {
    if (this.timer) return;
    this.lastReal = performance.now();
    this.timer = setInterval(() => {
      const now = performance.now();
      const dt = Math.min(now - this.lastReal, 250);
      this.lastReal = now;
      this.step(dt * this.speed);
    }, 50);
  }

  stop(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }

  get running(): boolean {
    return this.timer !== null;
  }

  private emit(ev: GraphEvent): void {
    for (const fn of this.listeners) fn(ev);
  }

  private visit(agent: string, path: string, action: GraphVisit["action"], id = fileId(path)): void {
    this.emit({ type: "visit", visit: { agent, node: id, action, t: this.epoch + Math.round(this.clock) } });
  }

  private addLink(source: string, target: string, kind: GraphLink["kind"], emit: boolean): void {
    if (source === target) return;
    const key = `${source}>${target}`;
    if (this.linkKeys.has(key)) return;
    this.linkKeys.add(key);
    const link = { source, target, kind };
    this.links.push(link);
    if (emit) this.emit({ type: "link", link });
  }

  /** Rend un fichier connu (nœud + liens d'import vers/depuis les fichiers connus). */
  private discover(path: string, emit: boolean): void {
    if (this.known.has(path)) return;
    const f = this.byPath.get(path);
    if (!f) return;
    this.known.add(path);
    const node = fileNode(f);
    this.nodes.push(node);
    if (emit) this.emit({ type: "node", node });
    for (const i of f.imports) if (this.known.has(i)) this.addLink(node.id, fileId(i), "import", emit);
    for (const g of this.files) {
      if (g !== f && this.known.has(g.path) && g.imports.includes(path)) this.addLink(fileId(g.path), node.id, "import", emit);
    }
  }

  private spawn(emit: boolean): void {
    const used = new Set([...this.agents.values()].map((a) => a.ref.color));
    const color = AGENT_COLORS.find((c) => !used.has(c)) ?? AGENT_COLORS[this.agentSeq % AGENT_COLORS.length];
    const seq = this.agentSeq++;
    const ref: AgentRef = {
      id: seq === 0 ? "main" : `toolu_fake_${String(seq).padStart(3, "0")}`,
      label: seq === 0 ? AGENT_NAMES[0] : `${AGENT_NAMES[1 + ((seq - 1) % (AGENT_NAMES.length - 1))]} ${seq}`,
      color,
    };
    const a: FakeAgent = {
      ref,
      at: null,
      nextAt: this.clock + 200 + this.r() * 600,
      left: 25 + Math.floor(this.r() * 60),
      results: [],
    };
    this.agents.set(ref.id, a);
    this.nextSpawnAt = this.clock + 1000 + this.r() * 3000;
    if (emit) this.emit({ type: "agent", agent: ref });
  }

  private act(a: FakeAgent): void {
    a.nextAt = this.clock + 350 + this.r() * 900;
    if (a.left-- <= 0) {
      this.agents.delete(a.ref.id);
      this.nextSpawnAt = this.clock + 800 + this.r() * 2500;
      this.emit({ type: "agent_end", agent: a.ref.id });
      return;
    }
    const knownList = [...this.known];
    if (a.at === null) {
      a.at = pick(this.r, knownList);
      this.visit(a.ref.id, a.at, "read");
      return;
    }
    const x = this.r();
    if (a.results.length > 0 && x < 0.75) {
      const p = a.results.shift()!;
      this.read(a, p);
      return;
    }
    if (x < 0.1) {
      // Découverte : un import du fichier courant pas encore vu, sinon un voisin de dossier.
      const here = this.byPath.get(a.at)!;
      const fresh = here.imports.filter((p) => !this.known.has(p));
      const sameDir = this.files.filter((f) => f.group === here.group && !this.known.has(f.path)).map((f) => f.path);
      const anyFresh = fresh.length ? fresh : sameDir.length ? sameDir : this.files.filter((f) => !this.known.has(f.path)).map((f) => f.path);
      if (anyFresh.length) {
        const p = pick(this.r, anyFresh);
        this.discover(p, true);
        this.read(a, p);
        return;
      }
    }
    if (x < 0.17) {
      this.search(a);
      return;
    }
    if (x < 0.24) {
      this.visit(a.ref.id, a.at, this.r() < 0.8 ? "edit" : "write");
      return;
    }
    // Lecture d'un voisin : import connu, puis même dossier, puis n'importe où.
    const here = this.byPath.get(a.at)!;
    const imports = here.imports.filter((p) => this.known.has(p));
    const importers = this.files.filter((f) => this.known.has(f.path) && f.imports.includes(here.path)).map((f) => f.path);
    const neigh = [...imports, ...importers];
    const sameDir = knownList.filter((p) => this.byPath.get(p)!.group === here.group && p !== here.path);
    const y = this.r();
    const p = y < 0.65 && neigh.length ? pick(this.r, neigh) : y < 0.9 && sameDir.length ? pick(this.r, sameDir) : pick(this.r, knownList);
    this.read(a, p);
  }

  private read(a: FakeAgent, p: string): void {
    const from = a.at;
    a.at = p;
    if (from && from !== p && this.r() < 0.12) this.addLink(fileId(from), fileId(p), "sequence", true);
    this.visit(a.ref.id, p, "read");
  }

  private search(a: FakeAgent): void {
    const pattern = pick(this.r, SEARCH_PATTERNS);
    const seq = ++this.searchSeq;
    const id = `s:${pattern.toLowerCase()}#${seq}`;
    const node: GraphNode = { id, path: pattern, label: pattern.length > 18 ? pattern.slice(0, 17) + "…" : pattern, group: "search", kind: "search" };
    this.nodes.push(node);
    this.emit({ type: "node", node });
    // Résultats : fichiers connus, de préférence du même grand dossier.
    const top = a.at!.split("/")[0];
    const known = [...this.known];
    const near = known.filter((p) => p.split("/")[0] === top);
    const pool = near.length >= 3 ? near : known;
    const n = Math.min(pool.length, 3 + Math.floor(this.r() * 4));
    const res = new Set<string>();
    const h = rng(hashString(id));
    while (res.size < n) res.add(pick(h, pool));
    for (const p of res) this.addLink(id, fileId(p), "search", true);
    this.visit(a.ref.id, pattern, "search", id);
    a.results = [...res];
  }
}

function clampAgents(n: number): number {
  return Math.max(1, Math.min(AGENT_COLORS.length, Math.round(n)));
}
