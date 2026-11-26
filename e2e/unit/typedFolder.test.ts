// Dossier tapé dans le sélecteur de projets : ouvrir une conversation dans
// un dossier qui n'en a encore eu aucune (absent de `~/.claude/projects`).
import { describe, expect, it } from "vitest";
import { typedFolder } from "../../src/lib/state/sessions.svelte";

describe("typedFolder", () => {
  it("reconnaît les chemins absolus Windows, réseau et Unix", () => {
    expect(typedFolder("C:\\dev\\nouveau")).toBe("C:\\dev\\nouveau");
    expect(typedFolder("d:/dev/nouveau")).toBe("d:/dev/nouveau");
    expect(typedFolder("\\\\serveur\\partage\\projet")).toBe("\\\\serveur\\partage\\projet");
    expect(typedFolder("/home/moi/projet")).toBe("/home/moi/projet");
  });

  it("retire les espaces et les guillemets d'un « copier le chemin »", () => {
    expect(typedFolder('  "C:\\Mes documents\\projet"  ')).toBe("C:\\Mes documents\\projet");
  });

  it("laisse un simple filtre tel quel (null)", () => {
    expect(typedFolder("")).toBeNull();
    expect(typedFolder("proj")).toBeNull();
    expect(typedFolder("dev\\proj")).toBeNull();
    expect(typedFolder("C:")).toBeNull();
    expect(typedFolder("\\\\")).toBeNull();
  });
});
