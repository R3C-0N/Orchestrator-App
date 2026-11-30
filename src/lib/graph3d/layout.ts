// Disposition 3D par forces, contrainte dans une boule (implémentation maison,
// sans dépendance : ~300 nœuds, répulsion en O(n²) = 45 000 paires par pas,
// bien moins d'une milliseconde). Au-delà de `EXACT_MAX` nœuds (une longue
// session en compte des milliers, jusqu'à 5 000), la répulsion passe par une
// grille et ne s'exerce qu'en deçà d'une portée qui diminue avec le nombre de
// nœuds : de l'ordre de quelques dizaines de voisins par nœud, au lieu de n².
//
// Forces : répulsion entre nœuds, ressorts sur les liens, attraction vers
// l'« ancre » du dossier (amas par dossier), confinement dans la boule.
// Les ancres sont hiérarchiques : un dossier se place près de son parent,
// donc `src/lib/state` et `src/lib/core` forment des amas voisins.

import { hashString, hashUnit, rng } from "./random";

export type Vec3 = [number, number, number];

export interface LayoutOptions {
  /** Rayon de la boule où vivent les nœuds (la sphère de verre fait 1). */
  radius?: number;
  /** Longueur de repos des liens. */
  linkLength?: number;
}

/** Directions des dossiers de premier niveau, dans l'ordre d'apparition. */
const TOP_DIRS: Vec3[] = (
  [
    [-0.8, 0.35, 0.3],
    [0.8, -0.3, 0.3],
    [0.15, -0.8, -0.4],
    [0.1, 0.8, -0.45],
    [-0.45, -0.5, 0.6],
    [0.5, 0.45, 0.6],
    [-0.5, 0.0, -0.8],
    [0.55, 0.1, -0.8],
  ] as Vec3[]
).map(norm);

/** Nœuds jusqu'auxquels la répulsion est calculée paire par paire. */
export const EXACT_MAX = 400;

export class ForceLayout {
  readonly radius: number;
  readonly linkLength: number;
  private ids: string[] = [];
  private index = new Map<string, number>();
  private groupOf: (string | null)[] = [];
  private pos = new Float32Array(0);
  private vel = new Float32Array(0);
  private links: { a: number; b: number; k: number }[] = [];
  private linkKeys = new Set<string>();
  private anchors = new Map<string, Vec3>();
  private topOrder: string[] = [];
  private alpha = 1;
  private readonly alphaMin = 0.015;

  constructor(opts: LayoutOptions = {}) {
    this.radius = opts.radius ?? 0.8;
    this.linkLength = opts.linkLength ?? 0.13;
  }

  get size(): number {
    return this.ids.length;
  }

  get energy(): number {
    return this.alpha;
  }

  has(id: string): boolean {
    return this.index.has(id);
  }

  indexOf(id: string): number {
    return this.index.get(id) ?? -1;
  }

  /** Positions brutes (x, y, z par nœud, dans l'ordre d'ajout). */
  get positions(): Float32Array {
    return this.pos;
  }

  position(id: string): Vec3 | null {
    const i = this.index.get(id);
    if (i === undefined) return null;
    return [this.pos[i * 3], this.pos[i * 3 + 1], this.pos[i * 3 + 2]];
  }

  /**
   * Ancre d'un dossier : direction hiérarchique (premier niveau réparti en
   * spirale de Fibonacci, sous-dossiers décalés de leur parent), distance au
   * centre croissante avec la profondeur.
   */
  anchor(group: string): Vec3 {
    const known = this.anchors.get(group);
    if (known) return known;
    const parts = group.split("/").filter(Boolean);
    let dir: Vec3;
    if (parts.length === 0) {
      dir = [0, 0, 0];
    } else {
      const top = parts[0];
      let slot = this.topOrder.indexOf(top);
      if (slot < 0) {
        this.topOrder.push(top);
        slot = this.topOrder.length - 1;
      }
      // Premières directions choisies pour bien se répartir face à la caméra
      // (gauche/droite, haut/bas, avant/arrière), puis directions tirées du nom.
      dir = slot < TOP_DIRS.length ? TOP_DIRS[slot] : hashUnit(top);
      for (let d = 1; d < parts.length; d++) {
        const j = hashUnit(parts.slice(0, d + 1).join("/"));
        const spread = 0.55 / d;
        dir = norm([dir[0] + j[0] * spread, dir[1] + j[1] * spread, dir[2] + j[2] * spread]);
      }
    }
    const depth = parts.length;
    const r = depth === 0 ? 0 : this.radius * Math.min(0.5 + 0.12 * depth, 0.85);
    const a: Vec3 = [dir[0] * r, dir[1] * r, dir[2] * r];
    this.anchors.set(group, a);
    return a;
  }

  /**
   * Ajoute un nœud. `group` null : pas d'ancre (nœud de recherche, tenu par
   * ses liens). `near` : nœud existant près duquel naître.
   */
  addNode(id: string, group: string | null, near?: string | null): number {
    const existing = this.index.get(id);
    if (existing !== undefined) return existing;
    const i = this.ids.length;
    this.grow(i + 1);
    this.ids.push(id);
    this.index.set(id, i);
    this.groupOf.push(group);
    const r = rng(hashString(id));
    const jit = 0.06;
    let base: Vec3 = group !== null ? this.anchor(group) : [0, 0, 0];
    const n = near ? this.position(near) : null;
    if (n) base = n;
    this.pos[i * 3] = base[0] + (r() - 0.5) * jit;
    this.pos[i * 3 + 1] = base[1] + (r() - 0.5) * jit;
    this.pos[i * 3 + 2] = base[2] + (r() - 0.5) * jit;
    this.contain(i);
    this.alpha = Math.max(this.alpha, 0.35);
    return i;
  }

  /** Ajoute un lien (non orienté pour la disposition) ; ignoré si un bout manque. */
  addLink(source: string, target: string, kind: "import" | "search" | "sequence" = "import"): boolean {
    const a = this.index.get(source);
    const b = this.index.get(target);
    if (a === undefined || b === undefined || a === b) return false;
    const key = a < b ? `${a}:${b}` : `${b}:${a}`;
    if (this.linkKeys.has(key)) return false;
    this.linkKeys.add(key);
    const k = kind === "search" ? 0.06 : kind === "import" ? 0.035 : 0.012;
    this.links.push({ a, b, k });
    this.alpha = Math.max(this.alpha, 0.2);
    return true;
  }

  /** Replace un nœud tout près d'un autre (ex. une recherche près de son premier résultat). */
  place(id: string, near: string): void {
    const i = this.index.get(id);
    const p = this.position(near);
    if (i === undefined || !p) return;
    const r = rng(hashString(id + near));
    for (let k = 0; k < 3; k++) {
      this.pos[i * 3 + k] = p[k] + (r() - 0.5) * 0.08;
      this.vel[i * 3 + k] = 0;
    }
    this.contain(i);
  }

  /** Relance la simulation (après un changement de taille, par exemple). */
  reheat(a = 0.5): void {
    this.alpha = Math.max(this.alpha, a);
  }

  /** Un pas de simulation ; renvoie faux si la disposition est au repos. */
  step(): boolean {
    if (this.alpha < this.alphaMin) return false;
    const n = this.ids.length;
    const p = this.pos;
    const v = this.vel;
    const alpha = this.alpha;
    // Répulsion (inverse du carré, bornée).
    if (n <= EXACT_MAX) {
      for (let i = 0; i < n; i++) for (let j = i + 1; j < n; j++) this.repel(i, j, 0.25, alpha);
    } else {
      this.repelGrid(n, alpha);
    }
    // Ressorts.
    for (const l of this.links) {
      const ax = l.a * 3;
      const bx = l.b * 3;
      const dx = p[bx] - p[ax];
      const dy = p[bx + 1] - p[ax + 1];
      const dz = p[bx + 2] - p[ax + 2];
      const d = Math.sqrt(dx * dx + dy * dy + dz * dz) || 1e-6;
      const f = ((d - this.linkLength) / d) * l.k * alpha;
      v[ax] += dx * f;
      v[ax + 1] += dy * f;
      v[ax + 2] += dz * f;
      v[bx] -= dx * f;
      v[bx + 1] -= dy * f;
      v[bx + 2] -= dz * f;
    }
    // Ancres des dossiers.
    const kg = 0.05 * alpha;
    for (let i = 0; i < n; i++) {
      const g = this.groupOf[i];
      if (g === null) continue;
      const a = this.anchor(g);
      v[i * 3] += (a[0] - p[i * 3]) * kg;
      v[i * 3 + 1] += (a[1] - p[i * 3 + 1]) * kg;
      v[i * 3 + 2] += (a[2] - p[i * 3 + 2]) * kg;
    }
    // Intégration, amortissement, confinement.
    for (let i = 0; i < n * 3; i++) {
      v[i] *= 0.6;
      p[i] += v[i];
    }
    for (let i = 0; i < n; i++) this.contain(i);
    this.alpha *= 0.985;
    return true;
  }

  /** Répulsion entre `i` et `j` si leur distance au carré est sous `cut2`. */
  private repel(i: number, j: number, cut2: number, alpha: number): void {
    const p = this.pos;
    const v = this.vel;
    const ix = i * 3;
    const jx = j * 3;
    let dx = p[ix] - p[jx];
    let dy = p[ix + 1] - p[jx + 1];
    let dz = p[ix + 2] - p[jx + 2];
    let d2 = dx * dx + dy * dy + dz * dz;
    if (d2 < 1e-8) {
      dx = (((i * 7 + j * 13) % 11) - 5) * 1e-3;
      dy = (((i * 3 + j * 5) % 7) - 3) * 1e-3;
      dz = 1e-3;
      d2 = dx * dx + dy * dy + dz * dz;
    }
    if (d2 > cut2) return; // au-delà de la portée : négligeable
    const f = (0.0004 * alpha) / Math.max(d2, 0.0009);
    const inv = 1 / Math.sqrt(d2);
    dx *= f * inv;
    dy *= f * inv;
    dz *= f * inv;
    v[ix] += dx;
    v[ix + 1] += dy;
    v[ix + 2] += dz;
    v[jx] -= dx;
    v[jx + 1] -= dy;
    v[jx + 2] -= dz;
  }

  /**
   * Répulsion d'un grand graphe : grille de cellules de la taille de la
   * portée (0,5 × √(EXACT_MAX / n), au moins 0,08), chaque paire vue une fois
   * (cellules voisines « en avant » seulement).
   */
  private repelGrid(n: number, alpha: number): void {
    const p = this.pos;
    const cut = Math.max(0.08, 0.5 * Math.sqrt(EXACT_MAX / n));
    const side = Math.max(1, Math.ceil((2 * this.radius + 1e-3) / cut));
    const cellOf = (x: number) => Math.min(side - 1, Math.max(0, Math.floor((x + this.radius) / cut)));
    const head = new Int32Array(side * side * side).fill(-1);
    const next = new Int32Array(n);
    const cell = new Int32Array(n);
    for (let i = 0; i < n; i++) {
      const c = (cellOf(p[i * 3]) * side + cellOf(p[i * 3 + 1])) * side + cellOf(p[i * 3 + 2]);
      cell[i] = c;
      next[i] = head[c];
      head[c] = i;
    }
    const cut2 = cut * cut;
    for (let i = 0; i < n; i++) {
      const c = cell[i];
      const cz = c % side;
      const cy = Math.floor(c / side) % side;
      const cx = Math.floor(c / (side * side));
      for (let ox = -1; ox <= 1; ox++) {
        const x = cx + ox;
        if (x < 0 || x >= side) continue;
        for (let oy = -1; oy <= 1; oy++) {
          const y = cy + oy;
          if (y < 0 || y >= side) continue;
          for (let oz = -1; oz <= 1; oz++) {
            const z = cz + oz;
            if (z < 0 || z >= side) continue;
            const d = (x * side + y) * side + z;
            // Chaque paire une fois : dans la même cellule, j > i ; sinon, cellule d'indice plus grand.
            if (d < c) continue;
            for (let j = head[d]; j >= 0; j = next[j]) if (d !== c || j > i) this.repel(i, j, cut2, alpha);
          }
        }
      }
    }
  }

  /**
   * Fait tourner la simulation jusqu'au repos, ou `max` pas, ou `budgetMs`
   * millisecondes (le reste se fait image par image).
   */
  settle(max = 400, budgetMs = Infinity): number {
    let k = 0;
    const t0 = performance.now();
    while (k < max && this.step()) {
      k++;
      if (performance.now() - t0 > budgetMs) break;
    }
    return k;
  }

  private contain(i: number): void {
    const p = this.pos;
    const x = p[i * 3];
    const y = p[i * 3 + 1];
    const z = p[i * 3 + 2];
    const d = Math.sqrt(x * x + y * y + z * z);
    if (d > this.radius) {
      const k = this.radius / d;
      p[i * 3] = x * k;
      p[i * 3 + 1] = y * k;
      p[i * 3 + 2] = z * k;
      // Composante radiale de la vitesse annulée.
      const v = this.vel;
      const ux = x / d;
      const uy = y / d;
      const uz = z / d;
      const vr = v[i * 3] * ux + v[i * 3 + 1] * uy + v[i * 3 + 2] * uz;
      if (vr > 0) {
        v[i * 3] -= vr * ux;
        v[i * 3 + 1] -= vr * uy;
        v[i * 3 + 2] -= vr * uz;
      }
    }
  }

  private grow(n: number): void {
    if (n * 3 <= this.pos.length) return;
    const cap = Math.max(64, this.pos.length / 3) * 2;
    const p = new Float32Array(Math.max(cap, n) * 3);
    const v = new Float32Array(p.length);
    p.set(this.pos);
    v.set(this.vel);
    this.pos = p;
    this.vel = v;
  }
}

function norm(v: Vec3): Vec3 {
  const d = Math.hypot(v[0], v[1], v[2]) || 1;
  return [v[0] / d, v[1] / d, v[2] / d];
}
