// Cadence du dessin continu discret (grande orbe de la colonne des agents,
// demande du 2026-12-01 : « l'orbe se fige au bout de quelques secondes ») :
// elle tourne au repos, mais à cadence réduite, et cède la place à la saisie
// (frappe, molette, défilement), à une fenêtre sans focus et au mouvement
// réduit. Module pur (sans `three`), testé par `e2e/unit/orbContinuous.test.ts`.

/** Dessin continu discret : images par seconde au repos, et silence (ms) après une saisie. */
export interface IdlePace {
  fps: number;
  yieldMs: number;
}

/** Réglage de la grande orbe de la colonne : 24 i/s, silence de 1,5 s après une frappe, une molette ou un défilement. */
export const COLUMN_IDLE_PACE: IdlePace = { fps: 24, yieldMs: 1500 };

/**
 * Attente (ms) avant la prochaine image du dessin continu au repos, ou `null`
 * pour ne plus dessiner jusqu'à un réveil (fenêtre sans focus : reprise au
 * retour du focus ; mouvement réduit : rien ne tourne).
 */
export function idleDelay(
  now: number,
  lastFrame: number,
  lastInput: number,
  focused: boolean,
  reduced: boolean,
  pace: IdlePace,
): number | null {
  if (!focused || reduced) return null;
  const frame = pace.fps > 0 ? lastFrame + 1000 / pace.fps : now;
  const input = lastInput + pace.yieldMs;
  return Math.max(0, frame - now, input - now);
}
