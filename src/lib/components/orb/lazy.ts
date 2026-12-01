// Chargement différé du rendu 3D de l'orbe (J20 étape B) : `three` et le
// moteur ne sont pas dans le bundle principal (démarrage, recette J12) ; ils
// sont chargés au premier besoin (orbe de la colonne qui a des fichiers à
// montrer, ou onglet « Orbe » ouvert), une seule fois.
//
// Fin du démarrage : l'app appelle `markStartupDone` après `ui_ready`.
// L'orbe de la colonne attend ce signal (`afterStartup`) avant de charger le
// rendu : le morceau `Orb-*.js` n'est jamais demandé pendant le démarrage.
// `orbLoadTimes` (crochet de test) donne les deux instants.
//
// Moment calme (`whenQuiet`) : aucune frappe, clic, mouvement du pointeur,
// molette ni défilement depuis
// `ms`. La grande orbe sans visite en direct l'attend en plus (chargement
// et premières images du rendu 3D hors de la frappe de l'utilisateur).

export type OrbModule = typeof import("../../graph3d/Orb.svelte");

let p: Promise<OrbModule> | null = null;
/** Module déjà chargé (synchrone) : une orbe remontée l'affiche tout de suite. */
let loaded: OrbModule | null = null;
let startupAt: number | null = null;
let requestedAt: number | null = null;
let resolveStartup: () => void = () => {};
const startup = new Promise<void>((r) => (resolveStartup = r));

export function loadOrb(): Promise<OrbModule> {
  if (!p) {
    requestedAt ??= performance.now();
    const q = import("../../graph3d/Orb.svelte");
    p = q;
    q.then((m) => (loaded = m)).catch(() => {});
    // Échec (serveur de développement arrêté, par exemple) : un nouvel essai reste possible.
    q.catch(() => {
      if (p === q) p = null;
    });
  }
  return p;
}

/** Rendu 3D déjà chargé, ou `null` (sans attendre). */
export function loadedOrb(): OrbModule | null {
  return loaded;
}

/** Démarrage de l'app terminé (après `ui_ready`). Idempotent. */
export function markStartupDone(): void {
  startupAt ??= performance.now();
  resolveStartup();
}

/** Résolue à la fin du démarrage. */
export function afterStartup(): Promise<void> {
  return startup;
}

let lastInput = typeof performance !== "undefined" ? performance.now() : 0;
if (typeof window !== "undefined") {
  const mark = () => (lastInput = performance.now());
  for (const t of ["keydown", "pointerdown", "pointermove", "wheel", "scroll"] as const) window.addEventListener(t, mark, { capture: true, passive: true });
}

/** Résolue après `ms` sans frappe, clic, pointeur, molette ni défilement (vérifié par pas de 250 ms). */
export function whenQuiet(ms: number, signal?: { cancelled: boolean }): Promise<void> {
  return new Promise((resolve) => {
    const check = () => {
      if (signal?.cancelled) return;
      const left = lastInput + ms - performance.now();
      if (left <= 0) resolve();
      else setTimeout(check, Math.max(250, left));
    };
    check();
  });
}

/** Instants (ms, `performance.now()`) de la fin du démarrage et de la première demande du rendu 3D. */
export function orbLoadTimes(): { startupAt: number | null; requestedAt: number | null } {
  return { startupAt, requestedAt };
}
