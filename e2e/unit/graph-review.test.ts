// Graphe des fichiers vus (J20) : corrections de la relecture indépendante
// de c401426 / 0b71303 / b5a4237 (points 1 à 11).
import { describe, expect, it } from "vitest";
import t13 from "../../fixtures/ui-events/t13.json";
import t3 from "../../fixtures/ui-events/t3.json";
import type { CoreEvent } from "../../src/lib/core/bindings/CoreEvent";
import { parseBash } from "../../src/lib/graph/bash";
import { GraphExtractor, extractGraph, searchOutputPaths, subAgentColor } from "../../src/lib/graph/extract";
import type { GraphEvent } from "../../src/lib/graph/feed";
import { normalizePath, pathContext } from "../../src/lib/graph/paths";
import { MultiSessionGraphFeed, SessionGraphFeed } from "../../src/lib/graph/sessionFeed";
import { AGENT_NEUTRAL, agentColor } from "../../src/lib/render/colors";
import { SessionStore } from "../../src/lib/state/session.svelte";

const ev = (x: unknown) => x as CoreEvent[];
const CWD13 = "H:\\<user>\\Code\\orchestrator\\.claude-work\\j1\\sandbox\\t13";
const CWD3 = "C:\\Users\\<user>\\AppData\\Local\\Temp\\claude\\<session>\\scratchpad\\proto";
const CWD = "C:\\work\\demo";

const of = <K extends GraphEvent["type"]>(evs: GraphEvent[], k: K) =>
  evs.filter((e): e is Extract<GraphEvent, { type: K }> => e.type === k);

let seq = 0;
function call(name: string, input: unknown, result: string, o: { thread?: string; error?: boolean } = {}): CoreEvent[] {
  const id = `toolu_${name}_${seq++}`;
  const thread = o.thread ?? "main";
  const t = 1_000 + seq;
  return ev([
    { seq: seq++, t, session: "s", kind: "block_done", thread, msg: "m", index: 0, block: { type: "ToolUse", tool_use_id: id, name, input } },
    { seq: seq++, t: t + 5, session: "s", kind: "tool_result", thread, tool_use_id: id, content: [{ type: "Text", text: result }], is_error: o.error ?? false, meta: null },
  ]);
}
const starting = (cwd: string) => ev([{ seq: 0, t: 1, session: "s", kind: "starting", pid: 1, cwd, args: [] }]);

describe("1. vue agrégée : clé retirée puis rajoutée", () => {
  it("réémet ses agents avant ses visites, et les termine de nouveau au retrait", () => {
    const m = new MultiSessionGraphFeed();
    const seen: GraphEvent[] = [];
    m.subscribe((e) => seen.push(e));
    const a = new SessionGraphFeed({ cwd: CWD });
    a.push(call("Read", { file_path: "a.ts" }, "x"));
    m.add("s1", a);
    m.remove("s1");
    expect(m.snapshot().agents).toEqual([]);
    const b = new SessionGraphFeed({ cwd: CWD });
    m.add("s1", b);
    seen.length = 0;
    b.push(call("Read", { file_path: "b.ts" }, "x"));
    const iAgent = seen.findIndex((e) => e.type === "agent" && e.agent.id === "s1/main");
    const iVisit = seen.findIndex((e) => e.type === "visit");
    expect(iAgent).toBeGreaterThanOrEqual(0);
    expect(iAgent).toBeLessThan(iVisit);
    m.remove("s1");
    expect(of(seen, "agent_end").map((e) => e.agent)).toEqual(["s1/main"]);
  });
});

describe("2. couleurs", () => {
  it("non neutre : identique à la colonne ; neutre : palette stable, jamais grise", () => {
    for (const c of ["blue", "red", "green", "yellow", "purple", "orange", "pink", "cyan"]) {
      expect(subAgentColor("toolu_1", c, null)).toBe(agentColor(c));
      expect(subAgentColor("toolu_1", null, `agent-${c}`)).toBe(agentColor(null, `agent-${c}`));
    }
    for (const t of ["agent-bleu", "agent-rouge", "agent-vert", "agent-violet", "agent-rose", "agent-jaune"])
      expect(subAgentColor("toolu_1", null, t)).toBe(agentColor(null, t));
    expect(agentColor(null, "Explore")).toBe(AGENT_NEUTRAL);
    const fb = subAgentColor("toolu_1", null, "Explore");
    expect(fb).not.toBe(AGENT_NEUTRAL);
    expect(subAgentColor("toolu_1", null, "Explore")).toBe(fb);
  });
  it("fixture t3 : couleur finale de chaque agent = celle de la colonne", () => {
    const ag = of(extractGraph(ev(t3), { cwd: CWD3 }), "agent").map((e) => e.agent);
    const real = (t3 as unknown as { kind: string; tool_use_id: string; color: string | null; agent_type: string }[]).filter((e) => e.kind === "agent");
    expect(real.length).toBeGreaterThan(0);
    for (const a of real) expect(ag.filter((x) => x.id === a.tool_use_id).pop()!.color).toBe(agentColor(a.color, a.agent_type));
  });
});

describe("3. cwd inconnu pendant l'historique", () => {
  it("nœud relatif rattaché à l'absolu quand le cwd arrive, sans doublon ni changement d'id", () => {
    const x = new GraphExtractor();
    for (const e of call("Read", { file_path: "src\\a.ts" }, "x")) x.feed(e);
    x.feed(starting(CWD)[0]);
    const out: GraphEvent[] = [];
    for (const e of call("Read", { file_path: "C:\\work\\demo\\src\\A.ts" }, "x")) out.push(...x.feed(e));
    expect(of(out, "node")).toHaveLength(0);
    expect(of(out, "visit")[0].visit.node).toBe("f:src/a.ts");
    expect([...x.nodes.values()]).toEqual([{ id: "f:src/a.ts", path: "src/a.ts", label: "a.ts", group: "src", kind: "file", abs: "c:/work/demo/src/a.ts" }]);
  });
  it("cwd passé en option (reprise) : ids absolus d'emblée", () => {
    const g = extractGraph(call("Read", { file_path: "src/a.ts" }, "x"), { cwd: CWD });
    expect(of(g, "node")[0].node.id).toBe("f:c:/work/demo/src/a.ts");
  });
});

describe("4. bornes", () => {
  it("recherches bornées à part : le regroupement des fichiers n'est pas déclenché par elles", () => {
    const evs: CoreEvent[] = [];
    for (let i = 0; i < 100; i++) evs.push(...call("Grep", { pattern: `motif${i}` }, "No files found"));
    evs.push(...call("Read", { file_path: "a.ts" }, "x"));
    const f = SessionGraphFeed.fromEvents(evs, { cwd: CWD, maxNodes: 10, maxSearchNodes: 5 });
    const nodes = f.snapshot().nodes;
    expect(nodes.filter((n) => n.kind === "search")).toHaveLength(6);
    expect(nodes.find((n) => n.id === "s:*")?.aggregate).toBe(true);
    expect(f.stats.searchOverflow).toBe(95);
    expect(nodes.find((n) => n.kind === "file")?.aggregate).toBeUndefined();
    expect(f.stats.aggregated).toBe(0);
  });
  it("motif long : id et path tronqués, empreinte qui distingue", () => {
    const long = "x".repeat(5000);
    const g = extractGraph([...call("Grep", { pattern: long + "a" }, ""), ...call("Grep", { pattern: long + "b" }, "")], { cwd: CWD });
    const ln = of(g, "node").map((e) => e.node);
    expect(ln).toHaveLength(2);
    expect(ln[0].id).not.toBe(ln[1].id);
    for (const n of ln) {
      expect(n.id.length).toBeLessThan(260);
      expect(n.path.length).toBeLessThanOrEqual(201);
    }
  });
  it("union de la vue agrégée bornée ; liens et visites vers un nœud écarté ignorés", () => {
    const a = new SessionGraphFeed({ cwd: CWD });
    const m = new MultiSessionGraphFeed({ maxNodes: 2 });
    const seen: GraphEvent[] = [];
    m.subscribe((e) => seen.push(e));
    m.add("s", a);
    for (const p of ["a.ts", "b.ts", "c.ts"]) a.push(call("Read", { file_path: p }, "x"));
    expect(m.snapshot().nodes).toHaveLength(2);
    expect(m.dropped.nodes).toBe(1);
    expect(of(seen, "visit")).toHaveLength(2);
    expect(m.snapshot().links.every((l) => l.target !== "f:c:/work/demo/c.ts")).toBe(true);
    expect(m.dropped.links).toBe(1);
  });
  it("au-delà de la borne, les clés de fichiers mémorisées restent bornées", () => {
    const evs: CoreEvent[] = [];
    for (let i = 0; i < 300; i++) evs.push(...call("Read", { file_path: `d${i % 5}/f${i}.txt` }, "x"));
    const f = SessionGraphFeed.fromEvents(evs, { cwd: CWD, maxNodes: 10, sequence: false });
    expect(f.snapshot().nodes.length).toBeLessThanOrEqual(12);
    expect(f.stats.aggregated).toBe(290);
  });
});

describe("5. imports en attente", () => {
  it("400 relectures n'inscrivent l'import qu'une fois ; le lien vient à l'arrivée du fichier", () => {
    const x = new GraphExtractor({ cwd: CWD, sequence: false });
    const read = (p: string, text: string) => {
      const out: GraphEvent[] = [];
      for (const e of call("Read", { file_path: p }, text)) out.push(...x.feed(e));
      return out;
    };
    read("src/main.ts", "1\timport { b } from './b';");
    expect(x.stats.waitingImports).toBe(1);
    for (let i = 0; i < 400; i++) read("src/main.ts", "1\timport { b } from './b';");
    expect(x.stats.waitingImports).toBe(1);
    const out = read("src/b.ts", "1\texport const b = 1;");
    expect(of(out, "link").filter((e) => e.link.kind === "import")).toHaveLength(1);
    expect(x.stats.waitingImports).toBe(0);
  });
});

describe("6. sorties de grep / rg", () => {
  it("ligne nue refusée sans `bare`, préfixe `chemin:` accepté", () => {
    expect(searchOutputPaths("voir src/autre.ts pour plus\n./notes.md", 200, false)).toEqual([]);
    expect(searchOutputPaths("src/x.ts:3:foo", 200, false)).toEqual(["src/x.ts"]);
  });
  it("Bash : grep sans préfixe → rien ; -n, -l, git ls-files → fichiers", () => {
    const files = (cmd: string, out: string) =>
      of(extractGraph(call("Bash", { command: cmd }, out), { cwd: CWD }), "node")
        .filter((e) => e.node.kind === "file")
        .map((e) => e.node.path);
    expect(files("grep foo a.ts b.ts", "docs/readme.md\nfoo.bar")).toEqual([]);
    expect(files("rg -n foo", "src/x.ts:3:foo")).toEqual(["src/x.ts"]);
    expect(files("rg -l foo", "src/y.ts\nsrc/z.ts")).toEqual(["src/y.ts", "src/z.ts"]);
    expect(files("git ls-files src", "src/k.ts")).toEqual(["src/k.ts"]);
  });
  it("Grep (outil) en mode contenu : ligne nue ignorée", () => {
    const g = extractGraph(call("Grep", { pattern: "x", output_mode: "content" }, "voir ./autre.md\nsrc/a.ts:1:x"), { cwd: CWD });
    expect(of(g, "node").filter((e) => e.node.kind === "file").map((e) => e.node.path)).toEqual(["src/a.ts"]);
  });
});

describe("7. Bash", () => {
  const r = (c: string) => parseBash(c, "c:/work/demo").map((f) => (f.kind === "read" ? f.path : `search:${f.pattern}`));
  it("fichier signalé absent dans la sortie : écarté", () => {
    const g = extractGraph(call("Bash", { command: "cat missing.ts; echo ok" }, "cat: missing.ts: No such file or directory\nok"), { cwd: CWD });
    expect(of(g, "node")).toEqual([]);
  });
  it("visite tirée de Bash marquée probable ; Read jamais", () => {
    const v = of(extractGraph(call("Bash", { command: "false && cat a.ts" }, "contenu"), { cwd: CWD }), "visit");
    expect(v.map((e) => [e.visit.tool, e.visit.probable])).toEqual([["cat", true]]);
    expect(of(extractGraph(call("Read", { file_path: "a.ts" }, "x"), { cwd: CWD }), "visit")[0].visit.probable).toBeUndefined();
  });
  it("substitutions et sous-shells ignorés", () => {
    expect(r("echo $(cat secret.txt)")).toEqual([]);
    expect(r("echo `cat secret.txt`")).toEqual([]);
    expect(r("(cd sub && cat a.ts)")).toEqual([]);
  });
  it("heredoc : rien n'est lu dans le corps", () => {
    expect(r("cat <<EOF > out.txt\nsrc/a.ts\ncat b.ts\nEOF")).toEqual([]);
    expect(r("cat a.ts && python - <<'PY'\nopen('b.ts')\ncat c.ts\nPY")).toEqual(["a.ts"]);
  });
  it("cd inconnu : chemins relatifs suivants ignorés, absolus gardés", () => {
    expect(r("cd - && cat a.ts")).toEqual([]);
    expect(r("cd ~/x && cat a.ts && cat C:/abs/b.ts")).toEqual(["C:/abs/b.ts"]);
    expect(r("cd $DIR && ls")).toEqual([]);
    expect(r("cd && cat a.ts")).toEqual([]);
    expect(r("cd /tmp && cat a.ts")).toEqual(["a.ts"]);
  });
});

describe("8. accroches protégées", () => {
  it("une accroche précédente en erreur ne casse ni le magasin ni le graphe", () => {
    const store = new SessionStore((cb) => cb());
    store.onEvents = () => {
      throw new Error("accroche cassée");
    };
    const f = new SessionGraphFeed({ cwd: CWD13 });
    f.attach(store);
    const err = console.error;
    console.error = () => {};
    try {
      expect(() => store.apply(ev(t13))).not.toThrow();
    } finally {
      console.error = err;
    }
    expect(store.rows.length).toBeGreaterThan(0);
    expect(f.snapshot().nodes).toHaveLength(3);
  });
  it("onEvents qui lève : apply ne lève pas", () => {
    const store = new SessionStore((cb) => cb());
    store.onEvents = () => {
      throw new Error("x");
    };
    const err = console.error;
    console.error = () => {};
    try {
      expect(() => store.apply(ev(t13))).not.toThrow();
    } finally {
      console.error = err;
    }
  });
});

describe("9. coût", () => {
  it("sortie de recherche énorme : bornée", () => {
    const big = Array.from({ length: 100_000 }, (_, i) => `src/f${i}.ts`).join("\n");
    expect(searchOutputPaths(big, 200)).toHaveLength(200);
  });
  it("import sur une ligne géante sans `from` : rapide", () => {
    const text = "import " + "a".repeat(200_000);
    const t0 = Date.now();
    extractGraph(call("Read", { file_path: "big.ts" }, text), { cwd: CWD });
    expect(Date.now() - t0).toBeLessThan(500);
  });
});

describe("10. chemins", () => {
  const ctx = pathContext(CWD);
  it("UNC, préfixe long, tilde, guillemets", () => {
    expect(normalizePath("\\\\?\\UNC\\srv\\share\\a.ts", ctx)!.key).toBe("//srv/share/a.ts");
    expect(normalizePath("\\\\?\\C:\\work\\demo\\b.ts", ctx)!.display).toBe("b.ts");
    expect(normalizePath('"\\\\srv\\share\\c.ts"', ctx)!.key).toBe("//srv/share/c.ts");
    expect(normalizePath("~/x.ts", ctx)).toBeNull();
  });
  it("Bash : `\\\\` gardé entre guillemets (chemin UNC)", () => {
    expect(parseBash('cat "\\\\srv\\share\\c.ts"', null)).toEqual([{ kind: "read", path: "\\\\srv\\share\\c.ts", base: null, via: "cat" }]);
  });
});

describe("11. divers", () => {
  it("pas de lien import vers un nœud regroupé", () => {
    const g = extractGraph(
      [...call("Read", { file_path: "src/main.ts" }, "1\timport { b } from './x/b';"), ...call("Read", { file_path: "src/x/b.ts" }, "x")],
      { cwd: CWD, maxNodes: 1 },
    );
    expect(of(g, "node").map((e) => e.node.id)).toEqual(["f:c:/work/demo/src/main.ts", "g:c:/work/demo/src/x"]);
    expect(of(g, "link").filter((e) => e.link.kind === "import")).toEqual([]);
  });
  it("rebuild prévient ses abonnés", () => {
    const f = new SessionGraphFeed({ cwd: CWD13 });
    let n = 0;
    f.onRebuild(() => n++);
    f.rebuild(ev(t13));
    expect(n).toBe(1);
    expect(f.snapshot().nodes).toHaveLength(3);
  });
});
