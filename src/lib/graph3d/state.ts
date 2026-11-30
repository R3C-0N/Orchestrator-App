// État animé de l'orbe, sans rendu (testable sans WebGL) : nœuds avec leur
// lueur, agents qui se déplacent de nœud en nœud, étincelles des recherches.
//
// Le temps est une horloge fournie par l'appelant (millisecondes), qui ne
// tourne que quand la vue est animée : une pause gèle tout.

import type { AgentRef, GraphEvent, GraphLink, GraphNode, GraphVisit } from "../graph/feed";

export type Rgb = [number, number, number];

/** Constantes de déclin (millisecondes). */
export const DECAY = {
  /** Éclat d'une visite (lueur qui retombe). */
  glowHalfLife: 900,
  /** Chaleur de fond d'un fichier souvent lu. */
  heatHalfLife: 240_000,
  /** Trace d'une modification : vive puis durable. */
  editHalfLife: 40_000,
  /** Plancher de la trace d'une modification (ne s'éteint jamais tout à fait). */
  editFloor: 0.28,
  /** Disparition d'un agent terminé. */
  agentFade: 1600,
  /** Durée de vie d'une étincelle de recherche. */
  sparkLife: 650,
} as const;

export interface NodeState {
  node: GraphNode;
  /** Rang d'ajout (même ordre que la disposition). */
  index: number;
  reads: number;
  edits: number;
  /** Accumulateur à déclin lent (lectures). */
  heat: number;
  /** Éclat courant 0..~1,5. */
  glow: number;
  glowColor: Rgb;
  /** Trace de modification 0..1 (déclin lent, plancher `editFloor`). */
  edit: number;
  editColor: Rgb;
  lastAgent: string | null;
  /** Visites `probable` seulement (déduites d'une commande) : nœud atténué. */
  probableOnly: boolean;
}

export type Action = GraphVisit["action"];

export interface AgentState {
  ref: AgentRef;
  rgb: Rgb;
  /** Nœud atteint (ou en cours d'atteinte : `to`). */
  at: string | null;
  from: string | null;
  to: string | null;
  action: Action;
  moveStart: number;
  moveDur: number;
  queue: { node: string; action: Action; weight: number }[];
  /** Poids de la visite en cours de trajet. */
  weight: number;
  endedAt: number | null;
  /** Instant d'apparition (pour un fondu d'entrée). */
  bornAt: number;
}

export interface Spark {
  from: string;
  to: string;
  start: number;
  rgb: Rgb;
}

export interface OrbStateOptions {
  /** Durée d'un déplacement d'agent (0 : saut immédiat, mouvement réduit). */
  moveMs?: number;
  /** Nombre de visites en attente au-delà duquel on saute les trajets. */
  maxQueue?: number;
}

const FALLBACK = "#b9a8ff";

/** `#rrggbb` (ou `#rgb`) → composantes 0..1 (sRGB). Couleur de repli si illisible. */
export function hexToRgb(hex: string): Rgb {
  let h = hex.trim().replace(/^#/, "");
  if (/^[0-9a-f]{3}$/i.test(h)) h = h.replace(/./g, (c) => c + c);
  if (!/^[0-9a-f]{6}$/i.test(h)) return hexToRgb(FALLBACK);
  const n = parseInt(h, 16);
  return [((n >> 16) & 255) / 255, ((n >> 8) & 255) / 255, (n & 255) / 255];
}

/** Facteur de déclin exponentiel pour `dt` millisecondes. */
export function decayFactor(dt: number, halfLife: number): number {
  if (dt <= 0) return 1;
  return Math.pow(0.5, dt / halfLife);
}

/** Niveau 0..1 de lueur de fond pour une chaleur donnée (saturation douce). */
export function heatLevel(heat: number): number {
  return 1 - Math.exp(-heat / 6);
}

/** Niveau 0..1 de la trace de modification affichée. */
export function editLevel(n: NodeState): number {
  if (n.edits === 0) return 0;
  return Math.max(n.edit, DECAY.editFloor);
}

/**
 * Poids d'une visite vécue en direct : 1, ou `PROBABLE_WEIGHT` pour une
 * visite déduite d'une commande Bash/PowerShell (la commande a pu ne pas
 * tourner) : éclat et chaleur atténués.
 */
export const PROBABLE_WEIGHT = 0.35;

/** Lissage d'un déplacement (accélère puis freine). */
export function ease(t: number): number {
  const c = Math.min(Math.max(t, 0), 1);
  return c < 0.5 ? 4 * c * c * c : 1 - Math.pow(-2 * c + 2, 3) / 2;
}

export class OrbState {
  readonly nodes = new Map<string, NodeState>();
  readonly agents = new Map<string, AgentState>();
  readonly links: GraphLink[] = [];
  readonly sparks: Spark[] = [];
  private linkKeys = new Set<string>();
  private out = new Map<string, string[]>();
  private moveMs: number;
  private maxQueue: number;
  private last = 0;
  /** Nombre total de visites reçues. */
  visits = 0;

  constructor(opts: OrbStateOptions = {}) {
    this.moveMs = opts.moveMs ?? 650;
    this.maxQueue = opts.maxQueue ?? 3;
  }

  setMoveMs(ms: number): void {
    this.moveMs = Math.max(0, ms);
  }

  load(snap: { agents: AgentRef[]; nodes: GraphNode[]; links: GraphLink[] }, now: number): void {
    for (const n of snap.nodes) this.addNode(n);
    for (const l of snap.links) this.addLink(l);
    for (const a of snap.agents) this.addAgent(a, now);
    this.last = now;
  }

  /** Applique un événement du flux à l'instant `now`. */
  apply(ev: GraphEvent, now: number): void {
    switch (ev.type) {
      case "agent":
        this.addAgent(ev.agent, now);
        break;
      case "agent_end": {
        const a = this.agents.get(ev.agent);
        if (a && a.endedAt === null) a.endedAt = now;
        break;
      }
      case "node":
        this.addNode(ev.node);
        break;
      case "link":
        this.addLink(ev.link);
        break;
      case "visit": {
        const v = ev.visit;
        const n = this.nodes.get(v.node);
        if (!n) return;
        const weight = v.probable ? PROBABLE_WEIGHT : 1;
        if (!v.probable) n.probableOnly = false;
        else if (n.reads + n.edits === 0) n.probableOnly = true;
        // Visite rejouée (historique, rattachement) : état de fond seulement,
        // ni éclat, ni trajet d'agent, ni activité du cœur.
        if (v.replay) {
          this.background(n, v, weight);
          return;
        }
        this.visits++;
        let a = this.agents.get(v.agent);
        if (!a) a = this.addAgent({ id: v.agent, label: v.agent, color: FALLBACK }, now);
        a.queue.push({ node: v.node, action: v.action, weight });
        // Trop de retard : les visites les plus anciennes arrivent sans trajet.
        while (a.queue.length > this.maxQueue) {
          const q = a.queue.shift()!;
          this.arrive(a, q.node, q.action, now, q.weight);
          a.at = q.node;
        }
        if (a.to === null) this.startNext(a, now);
        break;
      }
    }
  }

  /** Visite passée : chaleur et trace de modification, sans éclat. */
  private background(n: NodeState, v: GraphVisit, weight: number): void {
    const a = this.agents.get(v.agent);
    const rgb = a ? a.rgb : hexToRgb(FALLBACK);
    if (v.action === "edit" || v.action === "write") {
      n.edits++;
      n.edit = Math.max(n.edit, DECAY.editFloor);
      n.editColor = rgb;
      n.heat += weight;
    } else {
      n.reads++;
      if (v.action !== "search") n.heat += weight;
    }
    n.lastAgent = v.agent;
  }

  /** Avance l'animation jusqu'à `now`. */
  update(now: number): void {
    const dt = Math.max(0, now - this.last);
    this.last = now;
    const g = decayFactor(dt, DECAY.glowHalfLife);
    const h = decayFactor(dt, DECAY.heatHalfLife);
    const e = decayFactor(dt, DECAY.editHalfLife);
    for (const n of this.nodes.values()) {
      n.glow *= g;
      if (n.glow < 1e-3) n.glow = 0;
      n.heat *= h;
      n.edit *= e;
    }
    for (const [id, a] of this.agents) {
      if (a.to !== null && now >= a.moveStart + a.moveDur) {
        const to = a.to;
        a.at = to;
        a.from = null;
        a.to = null;
        this.arrive(a, to, a.action, now, a.weight);
        this.startNext(a, now);
      }
      if (a.endedAt !== null && now - a.endedAt > DECAY.agentFade && a.to === null) {
        this.agents.delete(id);
      }
    }
    for (let i = this.sparks.length - 1; i >= 0; i--) {
      const s = this.sparks[i];
      if (now - s.start >= DECAY.sparkLife) {
        const t = this.nodes.get(s.to);
        if (t) {
          t.glow = Math.max(t.glow, 0.45);
          t.glowColor = s.rgb;
        }
        this.sparks.splice(i, 1);
      }
    }
  }

  /**
   * Progression d'un agent : nœuds de départ/arrivée et avancement lissé 0..1.
   * `from` null : l'agent est posé sur `to` (ou sur `at`).
   */
  progress(a: AgentState, now: number): { from: string | null; to: string | null; t: number } {
    if (a.to === null) return { from: null, to: a.at, t: 1 };
    if (a.moveDur <= 0) return { from: null, to: a.to, t: 1 };
    return { from: a.from, to: a.to, t: ease((now - a.moveStart) / a.moveDur) };
  }

  /** Opacité d'un agent (fondu d'entrée et de sortie). */
  presence(a: AgentState, now: number): number {
    const born = Math.min(1, (now - a.bornAt) / 400);
    if (a.endedAt === null) return born;
    return born * Math.max(0, 1 - (now - a.endedAt) / DECAY.agentFade);
  }

  /** Cibles des liens sortants d'un nœud. */
  targets(id: string): readonly string[] {
    return this.out.get(id) ?? [];
  }

  private addNode(node: GraphNode): NodeState {
    const known = this.nodes.get(node.id);
    if (known) return known;
    const s: NodeState = {
      node,
      index: this.nodes.size,
      reads: 0,
      edits: 0,
      heat: 0,
      glow: 0,
      glowColor: [1, 1, 1],
      edit: 0,
      editColor: [1, 1, 1],
      lastAgent: null,
      probableOnly: false,
    };
    this.nodes.set(node.id, s);
    return s;
  }

  private addLink(l: GraphLink): boolean {
    if (!this.nodes.has(l.source) || !this.nodes.has(l.target) || l.source === l.target) return false;
    const key = `${l.source}>${l.target}`;
    if (this.linkKeys.has(key)) return false;
    this.linkKeys.add(key);
    this.links.push(l);
    const o = this.out.get(l.source);
    if (o) o.push(l.target);
    else this.out.set(l.source, [l.target]);
    return true;
  }

  private addAgent(ref: AgentRef, now: number): AgentState {
    const known = this.agents.get(ref.id);
    if (known) {
      known.ref = ref;
      known.rgb = hexToRgb(ref.color);
      known.endedAt = null;
      return known;
    }
    const a: AgentState = {
      ref,
      rgb: hexToRgb(ref.color),
      at: null,
      from: null,
      to: null,
      action: "read",
      moveStart: now,
      moveDur: 0,
      queue: [],
      endedAt: null,
      bornAt: now,
      weight: 1,
    };
    this.agents.set(ref.id, a);
    return a;
  }

  private startNext(a: AgentState, now: number): void {
    const q = a.queue.shift();
    if (!q) return;
    a.from = a.at;
    a.to = q.node;
    a.action = q.action;
    a.weight = q.weight;
    a.moveStart = now;
    // Premier nœud (pas de départ) ou même nœud : pas de trajet.
    a.moveDur = a.at === null || a.at === q.node ? 0 : this.moveMs / (1 + a.queue.length);
    if (a.moveDur === 0) {
      a.at = q.node;
      a.from = null;
      a.to = null;
      this.arrive(a, q.node, q.action, now, q.weight);
      this.startNext(a, now);
    }
  }

  private arrive(a: AgentState, id: string, action: Action, now: number, weight = 1): void {
    const n = this.nodes.get(id);
    if (!n) return;
    n.lastAgent = a.ref.id;
    n.glowColor = a.rgb;
    if (action === "edit" || action === "write") {
      n.glow = Math.max(n.glow, 1.5 * weight);
      n.edit = Math.max(n.edit, weight);
      n.edits++;
      n.editColor = a.rgb;
      n.heat += weight;
    } else if (action === "search") {
      n.glow = Math.max(n.glow, 1.1 * weight);
      n.reads++;
      if (weight >= 1) for (const t of this.targets(id)) this.sparks.push({ from: id, to: t, start: now, rgb: a.rgb });
    } else {
      n.glow = Math.max(n.glow, weight);
      n.reads++;
      n.heat += weight;
    }
  }
}
