// Chargement différé du rendu 3D de l'orbe (J20 étape B) : `three` et le
// moteur ne sont pas dans le bundle principal (démarrage, recette J12) ; ils
// sont chargés au premier besoin (petite orbe qui a des fichiers à montrer,
// ou onglet « Orbe » ouvert), une seule fois.

export type OrbModule = typeof import("../../graph3d/Orb.svelte");

let p: Promise<OrbModule> | null = null;

export function loadOrb(): Promise<OrbModule> {
  if (!p) {
    const q = import("../../graph3d/Orb.svelte");
    p = q;
    // Échec (serveur de développement arrêté, par exemple) : un nouvel essai reste possible.
    q.catch(() => {
      if (p === q) p = null;
    });
  }
  return p;
}
