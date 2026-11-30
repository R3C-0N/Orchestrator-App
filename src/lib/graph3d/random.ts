// Hasard déterministe (graine) et hachage de chaînes : la disposition et le
// faux flux doivent être reproductibles (tests, captures).

/** Générateur mulberry32 : renvoie une fonction `() => [0, 1)`. */
export function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** Hachage FNV-1a 32 bits d'une chaîne. */
export function hashString(s: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return h >>> 0;
}

/** Vecteur unitaire pseudo-aléatoire (uniforme sur la sphère) tiré d'une chaîne. */
export function hashUnit(s: string): [number, number, number] {
  const r = rng(hashString(s));
  const z = r() * 2 - 1;
  const a = r() * Math.PI * 2;
  const k = Math.sqrt(1 - z * z);
  return [k * Math.cos(a), k * Math.sin(a), z];
}

/** Élément au hasard d'un tableau non vide. */
export function pick<T>(r: () => number, list: readonly T[]): T {
  return list[Math.floor(r() * list.length) % list.length];
}
