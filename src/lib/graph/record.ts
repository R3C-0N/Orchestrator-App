// Journal des visites d'un flux du graphe (J20 étape B, décision 29) :
// enveloppe un `GraphFeed` et garde, par nœud, les visites reçues (qui, quoi,
// quand), pour la fiche d'un fichier et pour l'état de fond d'une vue
// branchée après coup (`GraphFeed.visits`).
//
// Bornes : `maxPerNode` visites détaillées par nœud (les plus anciennes
// tombent, les compteurs restent justes) et `maxTotal` au total (au-delà,
// seuls les compteurs avancent). Une reconstruction du flux (`onRebuild`)
// vide le journal : les visites ne sont pas dans `snapshot()`.

import type { AgentRef, GraphEvent, GraphFeed, GraphLink, GraphNode, GraphVisit } from "./feed";

export type RecordOptions = {
  /** Visites détaillées gardées par nœud. Défaut : 200. */
  maxPerNode?: number;
  /** Visites détaillées gardées au total. Défaut : 100 000. */
  maxTotal?: number;
};

/** Compteurs d'un nœud, par action (toutes les visites, même celles qui ne sont plus détaillées). */
export type VisitCounts = { read: number; edit: number; write: number; search: number };

type Rebuildable = { onRebuild?(fn: () => void): () => void };

export class RecordedFeed implements GraphFeed {
  readonly #inner: GraphFeed;
  readonly #maxPerNode: number;
  readonly #maxTotal: number;
  readonly #byNode = new Map<string, GraphVisit[]>();
  readonly #counts = new Map<string, VisitCounts>();
  readonly #agents = new Map<string, AgentRef>();
  readonly #ended = new Set<string>();
  readonly #listeners = new Set<() => void>();
  #total = 0;
  #off: (() => void)[] = [];
  /** Avance à chaque visite reçue (ou reconstruction) : relire la fiche. */
  revision = 0;
  /** Au moins une visite vécue en direct (non `replay`) a été reçue. */
  hasLive = false;

  constructor(inner: GraphFeed, opts: RecordOptions = {}) {
    this.#inner = inner;
    this.#maxPerNode = Math.max(1, opts.maxPerNode ?? 200);
    this.#maxTotal = Math.max(0, opts.maxTotal ?? 100_000);
    for (const a of inner.snapshot().agents) this.#agents.set(a.id, a);
    this.#off.push(inner.subscribe(this.#onEvent));
    const rb = (inner as Rebuildable).onRebuild;
    if (typeof rb === "function") {
      this.#off.push(
        rb.call(inner, () => {
          this.#byNode.clear();
          this.#counts.clear();
          this.#total = 0;
          for (const a of inner.snapshot().agents) this.#agents.set(a.id, a);
          this.#changed();
        }),
      );
    }
  }

  /** Débranche le journal du flux (fermeture de l'onglet). */
  dispose(): void {
    for (const off of this.#off) off();
    this.#off = [];
    this.#listeners.clear();
  }

  snapshot(): { agents: AgentRef[]; nodes: GraphNode[]; links: GraphLink[] } {
    return this.#inner.snapshot();
  }

  subscribe(fn: (ev: GraphEvent) => void): () => void {
    return this.#inner.subscribe(fn);
  }

  /** Toutes les visites détaillées gardées (par nœud, dans l'ordre d'arrivée de chaque nœud). */
  visits(): readonly GraphVisit[] {
    const out: GraphVisit[] = [];
    for (const list of this.#byNode.values()) for (const v of list) out.push(v);
    return out;
  }

  /** Visites détaillées d'un nœud, dans l'ordre d'arrivée. */
  visitsOf(node: string): readonly GraphVisit[] {
    return this.#byNode.get(node) ?? [];
  }

  /** Compteurs d'un nœud (toutes les visites reçues). */
  countsOf(node: string): VisitCounts {
    return this.#counts.get(node) ?? { read: 0, edit: 0, write: 0, search: 0 };
  }

  /** Agent connu (dernier libellé et dernière couleur reçus). */
  agent(id: string): AgentRef | undefined {
    return this.#agents.get(id);
  }

  /** Prévenu à chaque visite reçue (et à chaque reconstruction). */
  onChange(fn: () => void): () => void {
    this.#listeners.add(fn);
    return () => {
      this.#listeners.delete(fn);
    };
  }

  /**
   * Prévenu après une reconstruction du flux enveloppé (relire
   * `snapshot()`), une fois le journal vidé. Sans effet si le flux ne se
   * reconstruit jamais.
   */
  onRebuild(fn: () => void): () => void {
    const rb = (this.#inner as Rebuildable).onRebuild;
    return typeof rb === "function" ? rb.call(this.#inner, fn) : () => {};
  }

  /** Agent terminé (`agent_end` reçu, pas réémis depuis). */
  isEnded(id: string): boolean {
    return this.#ended.has(id);
  }

  #onEvent = (ev: GraphEvent): void => {
    if (ev.type === "agent") {
      this.#agents.set(ev.agent.id, ev.agent);
      this.#ended.delete(ev.agent.id);
      return;
    }
    if (ev.type === "agent_end") {
      this.#ended.add(ev.agent);
      this.#changed();
      return;
    }
    if (ev.type !== "visit") return;
    const v = ev.visit;
    if (!v.replay) this.hasLive = true;
    const c = this.#counts.get(v.node) ?? { read: 0, edit: 0, write: 0, search: 0 };
    c[v.action]++;
    this.#counts.set(v.node, c);
    let list = this.#byNode.get(v.node);
    if (!list) {
      list = [];
      this.#byNode.set(v.node, list);
    }
    if (list.length >= this.#maxPerNode) {
      list.shift();
      list.push({ ...v });
    } else if (this.#total < this.#maxTotal) {
      list.push({ ...v });
      this.#total++;
    }
    this.#changed();
  };

  #changed(): void {
    this.revision++;
    for (const fn of [...this.#listeners]) {
      try {
        fn();
      } catch (err) {
        console.error("journal du graphe : abonné en erreur", err);
      }
    }
  }
}
