// Pièces jointes de la saisie (maquette « Orchestrator », 2026-11-20) :
// seuils du collage, marqueurs, libellés uniques, texte envoyé, pastilles.
import { describe, expect, it } from "vitest";
import {
  type Attachment,
  expand,
  fileContentAttachment,
  isLongPaste,
  lineCount,
  marker,
  pathAttachment,
  present,
  preview,
  segments,
  textAttachment,
} from "../../src/lib/components/attachments";

const LOG = Array.from({ length: 14 }, (_, i) => `ligne ${i + 1}`).join("\n");

describe("seuils du collage", () => {
  it("court : collé tel quel ; 10 lignes ou 1000 caractères : pièce jointe", () => {
    expect(isLongPaste("\ncollé A\ncollé B")).toBe(false);
    expect(isLongPaste("x".repeat(999))).toBe(false);
    expect(isLongPaste("x".repeat(1000))).toBe(true);
    expect(isLongPaste(Array(9).fill("a").join("\n"))).toBe(false);
    expect(isLongPaste(Array(10).fill("a").join("\n"))).toBe(true);
  });
  it("lignes comptées sans le saut final", () => {
    expect(lineCount("")).toBe(0);
    expect(lineCount("a\nb\n")).toBe(2);
    expect(lineCount("a\r\nb\r\nc")).toBe(3);
  });
});

describe("pièces", () => {
  it("texte collé : carte « Texte collé », 14 lignes, pastille ¶", () => {
    const a = textAttachment(LOG, []);
    expect(a.meta).toBe("texte collé · 14 lignes");
    expect(a.name).toBe("Texte collé · texte-collé-1");
    expect(marker(a)).toBe("[¶\u00a0texte-collé-1]");
    expect(preview(a).split("\n")).toHaveLength(6);
  });
  it("libellés uniques, numéros qui suivent", () => {
    const a = textAttachment(LOG, []);
    const b = textAttachment(LOG, [a]);
    expect(b.label).toBe("texte-collé-2");
    expect(b.id).not.toBe(a.id);
    const f1 = fileContentAttachment("App.svelte", "x", [a, b]);
    const f2 = fileContentAttachment("App.svelte", "y", [a, b, f1]);
    expect([f1.label, f2.label]).toEqual(["App.svelte", "App.svelte (2)"]);
    expect(marker(f1)).toBe("[{}\u00a0App.svelte]");
  });
  it("fichier déposé : nom tiré du chemin, image reconnue", () => {
    const img = pathAttachment("C:\\Users\\moi\\capture.png", []);
    expect(img.kind).toBe("image");
    expect(img.label).toBe("capture.png");
    expect(marker(img)).toBe("[▣\u00a0capture.png]");
    const src = pathAttachment("H:/code/src/main.rs", [img]);
    expect(src.kind).toBe("file");
    expect(marker(src)).toBe("[▤\u00a0main.rs]");
  });
});

describe("message envoyé", () => {
  it("texte collé remplacé par son contenu, sur ses propres lignes", () => {
    const a = textAttachment("e1\ne2", []);
    expect(expand(`Corrige ${marker(a)} vite`, [a])).toBe("Corrige \ne1\ne2\n vite");
    expect(expand(`${marker(a)} `, [a])).toBe("e1\ne2\n ");
  });
  it("fichier collé : bloc de code nommé, clôture plus longue que son contenu", () => {
    const f = fileContentAttachment("notes.md", "a\n```js\nb\n```\n", []);
    expect(expand(`voir ${marker(f)}`, [f])).toBe("voir \nnotes.md :\n````\na\n```js\nb\n```\n````\n");
  });
  it("fichier déposé : son chemin", () => {
    const p = pathAttachment("C:\\tmp\\capture.png", []);
    expect(expand(`rendu sur ${marker(p)}`, [p])).toBe("rendu sur C:\\tmp\\capture.png");
  });
  it("texte sans pièce : inchangé", () => {
    expect(expand("bonjour [¶\u00a0rien]", [])).toBe("bonjour [¶\u00a0rien]");
  });
});

describe("pastilles", () => {
  const a = textAttachment(LOG, []);
  const b = pathAttachment("C:\\x\\capture.png", [a]);
  const both: Attachment[] = [a, b];
  it("une pièce dont la pastille a disparu de la saisie est retirée", () => {
    expect(present(`x ${marker(a)} ${marker(b)}`, both)).toEqual(both);
    expect(present(`x ${marker(b)}`, both)).toEqual([b]);
    expect(present("", both)).toEqual([]);
  });
  it("découpage de la saisie dans l'ordre du texte", () => {
    const s = segments(`A ${marker(b)} B ${marker(a)}`, both);
    expect(s.map((x) => (x.att ? `<${x.att.label}>` : x.text))).toEqual([
      "A ",
      "<capture.png>",
      " B ",
      "<texte-collé-1>",
    ]);
    expect(s.map((x) => x.text).join("")).toBe(`A ${marker(b)} B ${marker(a)}`);
  });
});
