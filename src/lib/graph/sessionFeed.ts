// Flux du graphe des fichiers vus (J20, décision 29) : implémentations de
// `GraphFeed` pour une session et pour une vue agrégée de plusieurs sessions.
//
// Persistance : aucune. Le graphe se reconstruit en rejouant les événements
// déjà reçus par le magasin de la session (historique `load_history` d'une
// reprise, journal de `attach_sessions` après un rechargement) : le
// transcript est la seule source. L'extraction est idempotente (un
// `tool_result` déjà vu ne produit rien), donc un lot rejoué deux fois ne
// double rien.

import type { CoreEvent } from "../core/bindings/CoreEvent";
import { GraphExtractor, MAIN_AGENT, type ExtractOptions, type ExtractStats } from "./extract";
import type { AgentRef, GraphEvent, GraphFeed, GraphLink, GraphNode } from "./feed";

type Listener = (ev: GraphEvent) => void;

function emitTo(subs: Set<Listener>, ev: GraphEvent): void {
  for (const fn of [...subs]) {
    try {
      fn(ev);
    } catch (err) {
      console.error("graphe : abonné en erreur", err);
    }
  }
}

/** Ce qu'il faut d'un `SessionStore` pour s'y brancher (accroche `onEvents`). */
export type EventSource = { onEvents: ((events: CoreEvent[]) => void) | null };

export type PushOptions = {
  /** Visites marquées `replay` (historique, pas du direct). */
  replay?: boolean;
  /** Visites d'heure `t` antérieure marquées `replay` (rattachement : journal déjà passé). */
  liveSince?: number;
};

export class SessionGraphFeed implements GraphFeed {
  #x: GraphExtractor;
  readonly #opts: ExtractOptions;
  readonly #subs = new Set<Listener>();

  constructor(opts: ExtractOptions = {}) {
    this.#opts = opts;
    this.#x = new GraphExtractor(opts);
  }

  /** Flux déjà reconstruit à partir d'événements passés (aucun abonné notifié). */
  static fromEvents(events: readonly CoreEvent[], opts: ExtractOptions = {}): SessionGraphFeed {
    const f = new SessionGraphFeed(opts);
    f.push(events, { replay: true });
    return f;
  }

  get stats(): Readonly<ExtractStats> {
    return this.#x.stats;
  }

  get cwd(): string | null {
    return this.#x.cwd;
  }

  /** Événements de la session (direct ou rejoués) ; renvoie les `GraphEvent` émis. */
  push(events: readonly CoreEvent[], o: PushOptions = {}): GraphEvent[] {
    const all: GraphEvent[] = [];
    for (const ev of events) {
      let out: GraphEvent[];
      try {
        out = this.#x.feed(ev);
      } catch (err) {
        console.error("graphe : événement ignoré", ev.kind, err);
        continue;
      }
      for (const g of out) {
        if (g.type === "visit" && (o.replay || (o.liveSince !== undefined && g.visit.t < o.liveSince))) g.visit.replay = true;
        all.push(g);
        emitTo(this.#subs, g);
      }
    }
    return all;
  }

  /**
   * Reconstruit le graphe depuis zéro avec `events` (sans notifier) ; les
   * abonnés doivent relire `snapshot()`. Rarement utile : chaque reprise a un
   * magasin, donc un flux, neuf.
   */
  rebuild(events: readonly CoreEvent[]): void {
    this.#x = new GraphExtractor(this.#opts);
    const subs = [...this.#subs];
    this.#subs.clear();
    try {
      this.push(events, { replay: true });
    } finally {
      for (const s of subs) this.#subs.add(s);
    }
  }

  /**
   * Se branche sur un magasin de session (`SessionStore.onEvents`) : chaque
   * lot appliqué (direct, historique, rattachement) alimente le graphe.
   * Les visites d'avant le branchement sont marquées `replay`. Renvoie le
   * débranchement (l'accroche précédente est rétablie).
   */
  attach(store: EventSource, liveSince: number = Date.now()): () => void {
    const prev = store.onEvents;
    const hook = (events: CoreEvent[]) => {
      prev?.(events);
      this.push(events, { liveSince });
    };
    store.onEvents = hook;
    return () => {
      if (store.onEvents === hook) store.onEvents = prev;
    };
  }

  snapshot(): { agents: AgentRef[]; nodes: GraphNode[]; links: GraphLink[] } {
    return {
      agents: [...this.#x.agents.values()].map((a) => ({ ...a })),
      nodes: [...this.#x.nodes.values()].map((n) => ({ ...n })),
      links: [...this.#x.links.values()].map((l) => ({ ...l })),
    };
  }

  subscribe(fn: Listener): () => void {
    this.#subs.add(fn);
    return () => {
      this.#subs.delete(fn);
    };
  }
}

/**
 * Vue agrégée de plusieurs sessions. Les nœuds sont partagés (leur `id` est
 * fondé sur le chemin absolu quand le cwd est connu : deux sessions du même
 * dépôt tombent sur les mêmes nœuds) ; les agents sont préfixés par la clé de
 * session (`<clé>/main`, `<clé>/<tool_use_id>`). Retirer une session termine
 * ses agents (`agent_end`, y compris son agent principal) ; ses nœuds restent.
 */
export class MultiSessionGraphFeed implements GraphFeed {
  readonly #subs = new Set<Listener>();
  readonly #sessions = new Map<string, { feed: SessionGraphFeed; label: string; off: () => void }>();
  readonly #agents = new Map<string, AgentRef>();
  readonly #nodes = new Map<string, GraphNode>();
  readonly #links = new Map<string, GraphLink>();
  readonly #ended = new Set<string>();

  /** Ajoute une session (son état courant est fusionné tout de suite, sans visites). */
  add(key: string, feed: SessionGraphFeed, label: string = key): void {
    this.remove(key);
    const snap = feed.snapshot();
    for (const a of snap.agents) this.#onEvent(key, label, { type: "agent", agent: a });
    for (const n of snap.nodes) this.#onEvent(key, label, { type: "node", node: n });
    for (const l of snap.links) this.#onEvent(key, label, { type: "link", link: l });
    const off = feed.subscribe((ev) => this.#onEvent(key, label, ev));
    this.#sessions.set(key, { feed, label, off });
  }

  remove(key: string): void {
    const s = this.#sessions.get(key);
    if (!s) return;
    s.off();
    this.#sessions.delete(key);
    for (const id of this.#agents.keys()) {
      if (id.startsWith(key + "/") && !this.#ended.has(id)) {
        this.#ended.add(id);
        emitTo(this.#subs, { type: "agent_end", agent: id });
      }
    }
  }

  #onEvent(key: string, label: string, ev: GraphEvent): void {
    const aid = (id: string) => `${key}/${id}`;
    switch (ev.type) {
      case "agent": {
        const ref: AgentRef = {
          ...ev.agent,
          id: aid(ev.agent.id),
          label: ev.agent.id === MAIN_AGENT ? `${label} · ${ev.agent.label}` : ev.agent.label,
        };
        const cur = this.#agents.get(ref.id);
        if (cur && cur.label === ref.label && cur.color === ref.color) return;
        this.#agents.set(ref.id, ref);
        emitTo(this.#subs, { type: "agent", agent: ref });
        return;
      }
      case "agent_end":
        if (this.#ended.has(aid(ev.agent))) return;
        this.#ended.add(aid(ev.agent));
        emitTo(this.#subs, { type: "agent_end", agent: aid(ev.agent) });
        return;
      case "node":
        if (this.#nodes.has(ev.node.id)) return;
        this.#nodes.set(ev.node.id, ev.node);
        emitTo(this.#subs, ev);
        return;
      case "link": {
        const id = `${ev.link.kind}|${ev.link.source}|${ev.link.target}`;
        if (this.#links.has(id)) return;
        this.#links.set(id, ev.link);
        emitTo(this.#subs, ev);
        return;
      }
      case "visit":
        emitTo(this.#subs, { type: "visit", visit: { ...ev.visit, agent: aid(ev.visit.agent) } });
        return;
    }
  }

  snapshot(): { agents: AgentRef[]; nodes: GraphNode[]; links: GraphLink[] } {
    return {
      agents: [...this.#agents.values()].map((a) => ({ ...a })),
      nodes: [...this.#nodes.values()].map((n) => ({ ...n })),
      links: [...this.#links.values()].map((l) => ({ ...l })),
    };
  }

  subscribe(fn: Listener): () => void {
    this.#subs.add(fn);
    return () => {
      this.#subs.delete(fn);
    };
  }
}
