// Image collée depuis le presse-papiers (demande de l'utilisateur,
// 2026-11-20) : pas de chemin dans la page ; elle part en jeton que le cœur
// écrit dans un dossier temporaire (`src-tauri/src/api/pasted.rs`).
import { describe, expect, it } from "vitest";
import {
  GLYPH_IMAGE,
  expand,
  imageToken,
  marker,
  pastedImageAttachment,
  preview,
} from "../../src/lib/components/attachments";

const PNG = "data:image/png;base64,iVBORw0KGgo=";

describe("image collée", () => {
  it("devient une pièce image numérotée, sans chemin", () => {
    const a = pastedImageAttachment("image.png", PNG, 2048, []);
    expect(a.kind).toBe("image");
    expect(a.glyph).toBe(GLYPH_IMAGE);
    expect(a.name).toBe("image-collée-1.png");
    expect(a.path).toBeNull();
    expect(a.meta).toBe("image · collée · 2 Ko");
    expect(preview(a)).toBe("image collée");
    const b = pastedImageAttachment("image.png", "data:image/jpeg;base64,/9j/", 10, [a]);
    expect(b.name).toBe("image-collée-2.jpg");
    expect(b.id).not.toBe(a.id);
  });

  it("garde le nom d'un fichier image copié", () => {
    expect(pastedImageAttachment("schéma.webp", "data:image/webp;base64,UklG", 10, []).name).toBe("schéma.webp");
  });

  it("part en jeton à l'envoi, que le cœur remplace par le chemin", () => {
    const a = pastedImageAttachment("image.png", PNG, 8, []);
    expect(expand(`regarde ${marker(a)} ici`, [a])).toBe(`regarde ⟦orchestrator:${PNG}⟧ ici`);
    expect(imageToken(PNG)).toBe(`⟦orchestrator:${PNG}⟧`);
  });
});
