// Jauges d'usage : la barre d'état est dans `.term`, dont les règles globales
// d'app.css (`.term .g` = cellule de 1ch pour un glyphe, `.term .ok`…) ne
// doivent pas s'appliquer aux classes de `UsageMeter` — sinon les jauges se
// superposent et deviennent illisibles.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync("src/app.css", "utf8");
const meter = readFileSync("src/lib/components/UsageMeter.svelte", "utf8");

/** Classes posées par le gabarit (`class="a {expr} b"` → a, b). */
function templateClasses(src: string): Set<string> {
  const markup = src.replace(/<script[\s\S]*?<\/script>/, "").replace(/<style[\s\S]*?<\/style>/, "");
  const out = new Set<string>();
  for (const m of markup.matchAll(/class="([^"]*)"/g)) {
    for (const c of m[1].replace(/\{[^}]*\}/g, " ").split(/\s+/)) if (c) out.add(c);
  }
  return out;
}

/** Classes visées par une règle globale `.term .x` d'app.css. */
function termClasses(src: string): Set<string> {
  return new Set([...src.matchAll(/\.term\s+\.([\w-]+)/g)].map((m) => m[1]));
}

describe("UsageMeter", () => {
  it("n'emploie aucune classe stylée globalement sous .term", () => {
    const mine = templateClasses(meter);
    expect(mine.has("usage")).toBe(true);
    expect(termClasses(css).has("g")).toBe(true);
    const clash = [...mine].filter((c) => termClasses(css).has(c));
    expect(clash).toEqual([]);
  });

  it("les jauges et le coût ne rétrécissent pas", () => {
    expect(meter).toMatch(/\.gauge,\s*\.cost\s*\{\s*flex:\s*none;/);
  });
});
