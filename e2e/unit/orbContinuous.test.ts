// Orbe de la colonne : dessin continu de la grande orbe (demande du
// 2026-12-01 : « l'orbe se fige au bout de quelques secondes, il faut
// repasser la souris dessus pour la relancer »).
import { describe, expect, it } from "vitest";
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
