// Arcs entre deux points de l'orbe : courbe de Bézier quadratique dont le
// point de contrôle est tiré vers le centre de la sphère, proportionnellement
// à la longueur du segment (un lien court s'incurve à peine, un lien long
// plonge vers le cœur). Partagée par les liens et les trajets des agents,
// qui suivent donc exactement les mêmes courbes.

/** Courbure : déplacement du contrôle vers le centre, en fraction de la longueur. */
export const ARC_BEND = 0.32;

/**
 * Point de contrôle de l'arc `a → b`, écrit dans `out` (x, y, z).
 * Stable (ne dépend que des extrémités) et symétrique : l'arc `b → a` est le même.
 * Si le milieu est presque au centre, décalage perpendiculaire déterministe.
 */
export function arcControl(a: ArrayLike<number>, b: ArrayLike<number>, out: Float32Array | number[], bend = ARC_BEND): void {
  const mx = (a[0] + b[0]) * 0.5;
  const my = (a[1] + b[1]) * 0.5;
  const mz = (a[2] + b[2]) * 0.5;
  const dx = b[0] - a[0];
  const dy = b[1] - a[1];
  const dz = b[2] - a[2];
  const len = Math.sqrt(dx * dx + dy * dy + dz * dz);
  const ml = Math.sqrt(mx * mx + my * my + mz * mz);
  let ux: number;
  let uy: number;
  let uz: number;
  if (ml > 0.05) {
    ux = -mx / ml;
    uy = -my / ml;
    uz = -mz / ml;
  } else {
    // Perpendiculaire au segment (produit vectoriel avec un axe non colinéaire).
    const ax = Math.abs(dy) < 0.9 * len ? 0 : 1;
    const ay = ax === 0 ? 1 : 0;
    ux = -dz * ay;
    uy = dz * ax;
    uz = dx * ay - dy * ax;
    const ul = Math.sqrt(ux * ux + uy * uy + uz * uz) || 1;
    ux /= ul;
    uy /= ul;
    uz /= ul;
    // Orientation indépendante du sens du lien.
    if (ux + uy * 0.31 + uz * 0.17 < 0) {
      ux = -ux;
      uy = -uy;
      uz = -uz;
    }
  }
  // Pas au-delà du centre : la courbe reste dans la boule (enveloppe convexe).
  const k = Math.min(len * bend, ml > 0.05 ? ml : len * bend);
  out[0] = mx + ux * k;
  out[1] = my + uy * k;
  out[2] = mz + uz * k;
}

/** Point de la courbe de Bézier quadratique (a, c, b) au paramètre `t`, écrit dans `out` à l'indice `o`. */
export function bezier(a: ArrayLike<number>, c: ArrayLike<number>, b: ArrayLike<number>, t: number, out: Float32Array | number[], o = 0): void {
  const u = 1 - t;
  const w0 = u * u;
  const w1 = 2 * u * t;
  const w2 = t * t;
  out[o] = w0 * a[0] + w1 * c[0] + w2 * b[0];
  out[o + 1] = w0 * a[1] + w1 * c[1] + w2 * b[1];
  out[o + 2] = w0 * a[2] + w1 * c[2] + w2 * b[2];
}
