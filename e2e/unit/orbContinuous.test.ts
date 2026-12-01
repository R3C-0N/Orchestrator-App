// Orbe de la colonne : dessin continu de la grande orbe (demande du
// 2026-12-01 : « l'orbe se fige au bout de quelques secondes, il faut
// repasser la souris dessus pour la relancer »).
import { describe, expect, it } from "vitest";
import { COLUMN_IDLE_PACE, idleDelay } from "../../src/lib/graph3d/pace";
import { orbContinuous, orbFit } from "../../src/lib/state/orb";

describe("orbe de la colonne : dessin continu", () => {
  it("grande orbe : continue, sans se figer entre deux événements", () => {
    expect(orbContinuous(orbFit(430, 300))).toBe(true);
    expect(orbContinuous(96)).toBe(true);
  });
  it("petite orbe du pied (null) : seulement après un événement", () => {
    expect(orbContinuous(orbFit(430, 143))).toBe(false);
    expect(orbContinuous(null)).toBe(false);
  });
});

describe("orbe de la colonne : dessin continu discret (idleDelay)", () => {
  const pace = COLUMN_IDLE_PACE;
  it("au repos : 24 images par seconde au plus, pas l'écran entier", () => {
    expect(pace.fps).toBeGreaterThanOrEqual(15);
    expect(pace.fps).toBeLessThanOrEqual(30);
    expect(idleDelay(1000, 1000, -Infinity, true, false, pace)).toBeCloseTo(1000 / 24, 5);
    // Image en retard : tout de suite.
    expect(idleDelay(1100, 1000, -Infinity, true, false, pace)).toBe(0);
  });
  it("cède à la saisie : rien pendant 1,5 s après une frappe, une molette ou un défilement", () => {
    expect(idleDelay(10_000, 9_990, 9_900, true, false, pace)).toBe(1400);
    expect(idleDelay(11_500, 11_400, 9_900, true, false, pace)).toBe(0);
  });
  it("fenêtre sans focus ou mouvement réduit : plus rien jusqu'au prochain réveil", () => {
    expect(idleDelay(1000, 1000, -Infinity, false, false, pace)).toBeNull();
    expect(idleDelay(1000, 1000, -Infinity, true, true, pace)).toBeNull();
  });
});
