// Libellé compact des appels d'outils : l'appel `AskUserQuestion` (et tout
// outil sans rendu dédié dont l'entrée contient des objets) ne doit pas
// déverser son JSON complet dans le fil (demande de l'utilisateur, 2026-11-19).
import { describe, expect, it } from "vitest";
import { toolArg } from "../../src/lib/render/tools";
import type { ToolCallRow } from "../../src/lib/state/session.svelte";

function row(name: string, input: unknown): ToolCallRow {
  return { kind: "tool", id: "r1", toolUseId: "t1", name, input: input as ToolCallRow["input"], result: null, at: 0 };
}

const opts = Array.from({ length: 4 }, (_, i) => ({ label: `Option ${i}`, description: "x".repeat(200) }));

describe("toolArg : entrées volumineuses compactées", () => {
  it("AskUserQuestion : le texte des questions seulement, sans options ni JSON", () => {
    const r = row("AskUserQuestion", {
      questions: [
        { question: "Quel langage ?", header: "Langage", options: opts, multiSelect: false },
        { question: "Quel thème ?", header: "Thème", options: opts, multiSelect: true },
      ],
    });
    expect(toolArg(r, null, false)).toBe("Quel langage ? · Quel thème ?");
    expect(toolArg(r, null, true)).toBe("Quel langage ? · Quel thème ?");
  });

  it("AskUserQuestion : question longue coupée, sans retour à la ligne", () => {
    const long = "Une question\nsur plusieurs lignes " + "très ".repeat(60);
    const a = toolArg(row("AskUserQuestion", { questions: [{ question: long, header: "H", options: [] }] }), null, false);
    expect(a.length).toBeLessThanOrEqual(121);
    expect(a.endsWith("…")).toBe(true);
    expect(a).not.toContain("\n");
  });

  it("AskUserQuestion sans questions : pas d'argument", () => {
    expect(toolArg(row("AskUserQuestion", { questions: [] }), null, false)).toBe("");
  });

  it("outil inconnu : valeur objet ou tableau coupée à 80 caractères", () => {
    const a = toolArg(row("Autre", { items: opts }), null, false);
    expect(a.startsWith('items: [{"label":"Option 0"')).toBe(true);
    expect(a.length).toBeLessThanOrEqual("items: ".length + 81);
    expect(toolArg(row("Autre", { n: 3, ok: true }), null, false)).toBe("n: 3, ok: true");
  });
});
