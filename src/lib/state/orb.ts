// Orbe des fichiers vus dans l'app (J20 étape B, décision 29).
//
// - Un flux du graphe par conversation : `attachGraph` branche un
//   `SessionGraphFeed` (et son journal de visites `RecordedFeed`) sur le
//   magasin d'une session **dès sa création** (`newStore` de l'app), donc
//   avant tout historique (`applyHistory`) ou journal de rattachement
//   (`resyncStore`) : une reprise et un rechargement d'interface (J14)
//   reconstruisent le graphe en rejouant ces lots, marqués `replay`. Le cwd,
//   connu plus tard (dossier choisi, reprise, session rattachée), est posé
//   par `setGraphCwd` avant l'historique. Une reprise crée un magasin neuf,
//   donc un flux neuf. La conversation d'une amélioration (J16) n'a pas de
//   flux (décision : l'orbe montre le travail de l'utilisateur, pas celui du
//   pipeline d'auto-amélioration).
// - `disposeGraph` débranche le flux d'un magasin quitté (onglet fermé,
//   magasin remplacé) ; sans appel, il part avec le magasin (WeakMap).
// - Portée de l'onglet « Orbe » : `orbScope` (voir sa documentation).
// - Fiche d'un fichier : `fileCard`, et `canOpenInEditor` (extensions de
//   texte/code ouvertes avec l'application associée ; même liste côté Rust,
//   `src-tauri/src/api/files.rs`).
// Fonctions pures (hors registre), testées dans `e2e/unit/orb.test.ts`.

import type { AgentRef, GraphLink, GraphNode, GraphVisit } from "../graph/feed";
import { RecordedFeed, type VisitCounts } from "../graph/record";
import { SessionGraphFeed, type EventSource } from "../graph/sessionFeed";
import { snapshotTab, type TabKind } from "./tabs";

export type StoreGraph = {
  /** Flux brut de la session. */
  feed: SessionGraphFeed;
  /** Même flux avec le journal des visites : à donner à la vue et à la fiche. */
  log: RecordedFeed;
  detach: () => void;
};

const graphs = new WeakMap<object, StoreGraph>();

/**
 * Branche un flux du graphe sur le magasin (idempotent : rend celui qui
 * existe déjà). À appeler avant tout lot appliqué au magasin.
 */
export function attachGraph(store: EventSource, cwd: string | null = null): StoreGraph {
  const have = graphs.get(store);
  if (have) {
    if (cwd) have.feed.setCwd(cwd);
    return have;
  }
  const feed = new SessionGraphFeed({ cwd });
  const unhook = feed.attach(store);
  const log = new RecordedFeed(feed);
  const g: StoreGraph = {
    feed,
    log,
    detach: () => {
      unhook();
      log.dispose();
    },
  };
  graphs.set(store, g);
  return g;
}

/** Flux du magasin, ou `null` (conversation d'amélioration, magasin sans flux). */
export function graphOf(store: object | null | undefined): StoreGraph | null {
  return store ? (graphs.get(store) ?? null) : null;
}

/** cwd connu après la création du magasin : à poser avant l'historique. */
export function setGraphCwd(store: object, cwd: string | null | undefined): void {
  if (cwd) graphs.get(store)?.feed.setCwd(cwd);
}

/** Débranche et oublie le flux d'un magasin quitté. */
export function disposeGraph(store: object): void {
  const g = graphs.get(store);
  if (!g) return;
  g.detach();
  graphs.delete(store);
}

// --- portée de l'onglet « Orbe » ------------------------------------------------

/**
 * Conversation suivie par l'orbe. Règle (décision 29, étape B) :
 * - l'onglet « Orbe » n'est pas un onglet de conversation : l'afficher ne
 *   change pas l'onglet de conversation courant de l'app (`active`) ;
 * - l'orbe suit donc la conversation de l'onglet **actif avant** d'aller sur
 *   l'orbe ; si c'est un onglet d'amélioration (sans flux), la dernière
 *   conversation affichée (`lastConversation`), à défaut la première de la
 *   barre (même règle que `snapshotTab`) ;
 * - aller sur un autre onglet puis revenir sur l'orbe la fait suivre ce
 *   nouvel onglet ; fermer l'onglet suivi pendant que l'orbe est affichée la
 *   fait passer à l'onglet que l'app active à sa place.
 * `null` : aucune conversation (l'orbe affiche un état vide).
 */
export function orbScope<T extends { id: number; kind: TabKind }>(
  tabs: readonly T[],
  active: number,
  lastConversation: number | null,
): T | null {
  return snapshotTab(tabs, active, lastConversation);
}

// --- orbe de la colonne des agents -----------------------------------------------

/** Diamètre en dessous duquel l'orbe de la colonne redevient la petite orbe du pied. */
export const ORB_FIT_MIN = 96;
/** Diamètre au-delà duquel rien ne grandit plus (coût de dessin). */
export const ORB_FIT_MAX = 420;
/** Diamètre à partir duquel les libellés au survol sont permis. */
export const ORB_LABELS_MIN = 240;
/** Marge autour de l'orbe dans son emplacement : halo CSS (flou de 30 px) et anneau de focus. */
export const ORB_FIT_PAD = 24;

/**
 * Orbe de la colonne (décision 29) : diamètre du plus grand cercle qui tient
 * dans l'emplacement libre `w × h` (px) sous les groupes, marge déduite,
 * borné à `ORB_FIT_MAX`, arrondi au pixel pair (canvas net). `null` : trop
 * petit (sous `ORB_FIT_MIN`), la petite orbe du pied revient.
 */
export function orbFit(w: number, h: number): number | null {
  if (!Number.isFinite(w) || !Number.isFinite(h)) return null;
  const d = Math.min(w, h) - 2 * ORB_FIT_PAD;
  if (d < ORB_FIT_MIN) return null;
  return Math.floor(Math.min(d, ORB_FIT_MAX) / 2) * 2;
}

/**
 * Dessin continu de l'orbe de la colonne (demande du 2026-12-01 : « l'orbe se
 * fige au bout de quelques secondes ») : la grande orbe (`diameter` non nul)
 * tourne en continu comme la vue de l'onglet « Orbe » ; la petite orbe du
 * pied (56 px) ne dessine que quelques secondes après un événement.
 */
export function orbContinuous(diameter: number | null): boolean {
  return diameter !== null;
}

/** Cible de Ctrl+C dans l'onglet « Orbe ». */
export type OrbInterruptTarget =
  /** La conversation suivie est l'onglet courant : chemin ordinaire de Ctrl+C. */
  | { kind: "active" }
  /** Autre onglet (l'onglet courant est une amélioration) : sa session, nommée explicitement. */
  | { kind: "tab"; id: number; session: string };

/**
 * Ctrl+C dans l'onglet « Orbe » (décision 29) : la conversation suivie
 * (`orbScope`) si un tour y est en cours. Pour un autre onglet que le
 * courant, la session est rendue **explicitement** : le backend d'un onglet
 * non courant viserait la session de l'onglet courant (une amélioration).
 * `null` : rien à interrompre (aucune conversation, au repos, déjà en cours
 * d'interruption, session inconnue).
 */
export function orbInterruptTarget<T extends { id: number; kind: TabKind; session: string | null; status: string }>(
  tabs: readonly T[],
  active: number,
  lastConversation: number | null,
): OrbInterruptTarget | null {
  const t = orbScope(tabs, active, lastConversation);
  if (!t || (t.status !== "Requesting" && t.status !== "Streaming")) return null;
  if (t.id === active) return { kind: "active" };
  return t.session ? { kind: "tab", id: t.id, session: t.session } : null;
}

// --- fiche d'un fichier --------------------------------------------------------

/**
 * Extensions ouvertes avec l'application associée (texte et code, jamais
 * exécutées par Windows ; ni `csv`/`tsv`, ouverts par Excel : formules, DDE ;
 * ni `xml`/`xsd`). Doit rester identique à `EDITOR_EXTENSIONS` de
 * `src-tauri/src/api/files.rs` (vérifié par `e2e/unit/orb.test.ts`).
 */
export const EDITOR_EXTENSIONS: readonly string[] = [
  "txt", "md", "markdown", "rst", "adoc", "log",
  "json", "jsonc", "json5", "yaml", "yml", "toml", "ini", "cfg", "conf", "properties", "env", "lock",
  "ts", "tsx", "mts", "cts", "jsx", "svelte", "vue", "astro", "css", "scss", "sass", "less",
  "rs", "go", "java", "kt", "scala", "c", "h", "cc", "cpp", "cxx", "hpp", "hh", "cs", "fs", "swift", "m", "mm",
  "sql", "graphql", "gql", "proto", "gradle", "cmake", "mk", "dockerfile", "tf", "hcl",
  "diff", "patch", "gitignore", "gitattributes", "editorconfig",
];

/** Extension (minuscules, sans point) du dernier segment ; nom sans extension : le nom (`Dockerfile`). */
export function extensionOf(path: string): string {
  const name = path.split(/[\\/]/).pop() ?? "";
  const dot = name.lastIndexOf(".");
  return (dot >= 0 ? name.slice(dot + 1) : name).toLowerCase();
}

/** Le fichier peut-il être ouvert dans l'éditeur associé (sinon : afficher dans l'Explorateur) ? */
export function canOpenInEditor(path: string): boolean {
  return EDITOR_EXTENSIONS.includes(extensionOf(path));
}

export const ACTION_LABEL: Record<GraphVisit["action"], string> = {
  read: "lu",
  edit: "modifié",
  write: "écrit",
  search: "cherché",
};

export type FileCardVisit = {
  t: number;
  /** Heure locale `HH:MM:SS`. */
  time: string;
  agent: { id: string; label: string; color: string };
  action: GraphVisit["action"];
  actionLabel: string;
  tool: string | null;
  probable: boolean;
  replay: boolean;
};

export type FileCard = {
  id: string;
  kind: GraphNode["kind"];
  label: string;
  path: string;
  abs: string | null;
  group: string;
  aggregate: boolean;
  scope: string | null;
  counts: VisitCounts;
  /** Plus récente d'abord, au plus `limit`. */
  visits: FileCardVisit[];
  /** Visites détaillées non montrées (au-delà de `limit`). */
  more: number;
  /** Recherche : fichiers trouvés (chemins) ; fichier : recherches qui l'ont trouvé (motifs). */
  related: string[];
  /** Ouverture dans l'éditeur possible (chemin absolu connu, extension de texte/code). */
  openable: boolean;
  /** Affichage dans l'Explorateur possible (chemin absolu connu, fichier). */
  revealable: boolean;
};

export function clockTime(t: number): string {
  const d = new Date(t);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

/** Ce qu'il faut pour une fiche : le nœud, ses visites, les agents, les liens. */
export type FileCardSource = {
  visitsOf(node: string): readonly GraphVisit[];
  countsOf(node: string): VisitCounts;
  agent(id: string): AgentRef | undefined;
};

/** Fiche d'un nœud (fichier ou recherche) : chemin, visites (qui, quoi, quand), liens de recherche. */
export function fileCard(
  node: GraphNode,
  src: FileCardSource,
  links: readonly GraphLink[],
  nodes: ReadonlyMap<string, GraphNode>,
  limit = 100,
): FileCard {
  const all = src.visitsOf(node.id);
  const recent = all.slice(-limit).reverse();
  const visits = recent.map((v): FileCardVisit => {
    const a = src.agent(v.agent);
    return {
      t: v.t,
      time: clockTime(v.t),
      agent: { id: v.agent, label: a?.label ?? v.agent, color: a?.color ?? "#b9a8ff" },
      action: v.action,
      actionLabel: ACTION_LABEL[v.action],
      tool: v.tool ?? null,
      probable: v.probable === true,
      replay: v.replay === true,
    };
  });
  const related: string[] = [];
  const seen = new Set<string>();
  for (const l of links) {
    if (l.kind !== "search") continue;
    const other = node.kind === "search" ? (l.source === node.id ? l.target : null) : l.target === node.id ? l.source : null;
    if (!other || seen.has(other)) continue;
    seen.add(other);
    const n = nodes.get(other);
    if (n) related.push(n.path);
    if (related.length >= 50) break;
  }
  const file = node.kind === "file" && !node.aggregate;
  const abs = node.abs ?? null;
  return {
    id: node.id,
    kind: node.kind,
    label: node.label,
    path: node.path,
    abs,
    group: node.group,
    aggregate: node.aggregate === true,
    scope: node.scope ?? null,
    counts: src.countsOf(node.id),
    visits,
    more: Math.max(0, all.length - recent.length),
    related,
    openable: file && abs !== null && canOpenInEditor(abs),
    revealable: file && abs !== null,
  };
}

/** Chemin à copier : l'absolu sous la forme du système (`C:\…` sous Windows), sinon le chemin affiché. */
export function copyablePath(card: Pick<FileCard, "abs" | "path">): string {
  const p = card.abs ?? card.path;
  return /^[a-z]:\//i.test(p) ? p[0].toUpperCase() + p.slice(1).replace(/\//g, "\\") : p;
}

/** Résumé des compteurs d'une fiche (« 3 lectures · 1 modification »). */
export function countsText(c: VisitCounts): string {
  const parts: string[] = [];
  const n = (k: number, one: string, many: string) => k > 0 && parts.push(`${k} ${k > 1 ? many : one}`);
  n(c.read, "lecture", "lectures");
  n(c.edit, "modification", "modifications");
  n(c.write, "écriture", "écritures");
  n(c.search, "recherche", "recherches");
  return parts.join(" · ") || "aucune visite";
}
