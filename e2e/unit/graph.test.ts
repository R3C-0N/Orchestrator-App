// Graphe des fichiers vus (J20, décision 29) : extraction sur les fixtures
// réelles (`fixtures/ui-events`), chemins, commandes Bash, imports,
// idempotence de la reconstruction, bornes, branchement sur le magasin.
import { describe, expect, it } from "vitest";
import t13 from "../../fixtures/ui-events/t13.json";
import t14 from "../../fixtures/ui-events/t14.json";
import t21 from "../../fixtures/ui-events/t21.json";
import t3 from "../../fixtures/ui-events/t3.json";
import t4 from "../../fixtures/ui-events/t4.json";
import t5 from "../../fixtures/ui-events/t5.json";
import t9 from "../../fixtures/ui-events/t9.json";
import type { CoreEvent } from "../../src/lib/core/bindings/CoreEvent";
import { parseBash, parseLsOutput, splitShell } from "../../src/lib/graph/bash";
import { MAIN_COLOR, extractGraph, searchOutputPaths, subAgentColor } from "../../src/lib/graph/extract";
import type { GraphEvent } from "../../src/lib/graph/feed";
import { findImports, stripReadNumbers } from "../../src/lib/graph/imports";
import { normalizePath, pathContext } from "../../src/lib/graph/paths";
import { MultiSessionGraphFeed, SessionGraphFeed } from "../../src/lib/graph/sessionFeed";
import { agentColor } from "../../src/lib/render/colors";
import { SessionStore } from "../../src/lib/state/session.svelte";
import { applyHistory } from "../../src/lib/state/sessions.svelte";

const ev = (x: unknown) => x as CoreEvent[];
const CWD13 = "H:\\<user>\\Code\\orchestrator\\.claude-work\\j1\\sandbox\\t13";
const CWD3 = "C:\\Users\\<user>\\AppData\\Local\\Temp\\claude\\<session>\\scratchpad\\proto";
const CWD = "C:\\work\\demo";

const of = <K extends GraphEvent["type"]>(evs: GraphEvent[], k: K) =>
  evs.filter((e): e is Extract<GraphEvent, { type: K }> => e.type === k);

// --- fabrique d'événements synthétiques (chemins neutres) --------------------
let seq = 0;
function call(name: string, input: unknown, result: string, o: { thread?: string; id?: string; meta?: unknown; error?: boolean; t?: number } = {}): CoreEvent[] {
  const id = o.id ?? `toolu_${name}_${seq++}`;
  const thread = o.thread ?? "main";
  const t = o.t ?? 1_000 + seq;
  return ev([
    { seq: seq++, t, session: "s", kind: "block_done", thread, msg: "m", index: 0, block: { type: "ToolUse", tool_use_id: id, name, input } },
    {
      seq: seq++,
      t: t + 5,
      session: "s",
      kind: "tool_result",
      thread,
      tool_use_id: id,
      content: [{ type: "Text", text: result }],
      is_error: o.error ?? false,
      meta: o.meta ?? null,
    },
  ]);
}

describe("chemins", () => {
  const ctx = pathContext(CWD);
  it("Windows : séparateurs, lecteur, casse, relatif au cwd", () => {
    const a = normalizePath("C:\\work\\demo\\src\\Lib\\A.ts", ctx)!;
    expect(a.display).toBe("src/Lib/A.ts");
    expect(a.group).toBe("src/Lib");
    expect(a.label).toBe("A.ts");
    expect(a.abs).toBe("c:/work/demo/src/Lib/A.ts");
    expect(a.key).toBe("c:/work/demo/src/lib/a.ts");
    // Même fichier, autres écritures : même clé.
    for (const p of ["c:/WORK/demo/src/lib/a.ts", "src\\lib\\a.ts", "./src/./x/../lib/A.ts", "/c/work/demo/src/lib/a.ts", '"C:\\work\\demo\\src\\lib\\a.ts"'])
      expect(normalizePath(p, ctx)!.key).toBe(a.key);
  });
  it("hors du cwd : absolu ; racine : groupe vide", () => {
    expect(normalizePath("D:\\autre\\b.rs", ctx)!.display).toBe("d:/autre/b.rs");
    const r = normalizePath("README.md", ctx)!;
    expect(r.display).toBe("README.md");
    expect(r.group).toBe("");
  });
  it("posix sans Windows : casse conservée, /c/ non converti", () => {
    const p = pathContext("/home/u/proj");
    const n = normalizePath("/c/x/Y.ts", p)!;
    expect(n.key).toBe("/c/x/Y.ts");
    expect(normalizePath("src/Y.ts", p)!.key).toBe("/home/u/proj/src/Y.ts");
  });
  it("cwd inconnu : relatif conservé", () => {
    const n = normalizePath("src\\a.ts", pathContext(null))!;
    expect(n.display).toBe("src/a.ts");
    expect(n.abs).toBeNull();
  });
});

describe("extraction sur les fixtures réelles", () => {
  it("t13 : Glob, Read, Edit, Write du fil principal", () => {
    const g = extractGraph(ev(t13), { cwd: CWD13 });
    const nodes = of(g, "node").map((e) => e.node);
    expect(nodes.map((n) => [n.kind, n.path])).toEqual([
      ["search", "**/config.py"],
      ["file", "config.py"],
      ["file", "notes2.txt"],
    ]);
    expect(of(g, "visit").map((e) => [e.visit.agent, e.visit.action, e.visit.node])).toEqual([
      ["main", "search", "s:glob:**/config.py@"],
      ["main", "read", "f:h:/<user>/code/orchestrator/.claude-work/j1/sandbox/t13/config.py"],
      ["main", "edit", "f:h:/<user>/code/orchestrator/.claude-work/j1/sandbox/t13/config.py"],
      ["main", "write", "f:h:/<user>/code/orchestrator/.claude-work/j1/sandbox/t13/notes2.txt"],
    ]);
    // Heure de l'appel (block_done), pas du résultat.
    expect(of(g, "visit")[1].visit.t).toBe(1794823200760);
    expect(of(g, "link").map((e) => e.link.kind)).toEqual(["search", "sequence"]);
    expect(of(g, "agent").map((e) => e.agent)).toEqual([{ id: "main", label: "Agent principal", color: MAIN_COLOR }]);
    // Un nœud est émis avant toute visite qui le cite.
    const firstVisit = g.findIndex((e) => e.type === "visit" && e.visit.action === "read");
    expect(g.findIndex((e) => e.type === "node" && e.node.path === "config.py")).toBeLessThan(firstVisit);
  });

  it("t3 : sous-agents, libellé = description, couleur de pastille, agent_end", () => {
    const g = extractGraph(ev(t3), { cwd: CWD3 });
    const blue = "toolu_01Fvzn2k9s2bVaPNYQBYGJJG";
    const red = "toolu_01SDmyAGx26yC6ZqWR52vuwR";
    const agents = new Map(of(g, "agent").map((e) => [e.agent.id, e.agent]));
    expect(agents.get(blue)).toEqual({ id: blue, label: "Lecture a.txt en 3 mots", color: agentColor("blue", "agent-bleu") });
    expect(agents.get(red)!.color).toBe(agentColor("red"));
    const visits = of(g, "visit");
    expect(visits).toHaveLength(1);
    expect(visits[0].visit).toMatchObject({ agent: blue, action: "read", tool: "Read" });
    expect(of(g, "node")[0].node).toMatchObject({ path: "a.txt", group: "", label: "a.txt" });
    expect(of(g, "agent_end").map((e) => e.agent).sort()).toEqual([blue, red].sort());
    // L'agent du fil est déclaré avant sa visite.
    expect(g.findIndex((e) => e.type === "agent" && e.agent.id === blue)).toBeLessThan(g.findIndex((e) => e.type === "visit"));
  });

  it("t21 : sous-agents sans lecture de fichier, fin unique", () => {
    const g = extractGraph(ev(t21), { cwd: CWD });
    expect(of(g, "node")).toHaveLength(0);
    const ends = of(g, "agent_end").map((e) => e.agent);
    expect(ends.length).toBe(2);
    expect(new Set(ends).size).toBe(ends.length);
  });

  it("Bash réels (t4, t5, t9, t14) : echo, sleep, ls en erreur, Read absent → rien", () => {
    for (const f of [t4, t5, t9, t14]) {
      const g = extractGraph(ev(f), { cwd: CWD });
      expect(of(g, "node")).toHaveLength(0);
      expect(of(g, "visit")).toHaveLength(0);
    }
  });
});

describe("Grep / Glob synthétiques", () => {
  it("Grep files_with_matches : meta.filenames, liens search", () => {
    const g = extractGraph(
      call("Grep", { pattern: "agentColor", path: "src" }, "Found 2 files\nsrc\\lib\\a.ts\nsrc\\lib\\b.ts", {
        meta: { mode: "files_with_matches", filenames: ["src\\lib\\a.ts", "src\\lib\\b.ts"], numFiles: 2 },
      }),
      { cwd: CWD },
    );
    const nodes = of(g, "node").map((e) => e.node);
    expect(nodes[0]).toMatchObject({ kind: "search", label: "grep agentColor", scope: "src", group: "search" });
    expect(nodes.slice(1).map((n) => n.path)).toEqual(["src/lib/a.ts", "src/lib/b.ts"]);
    expect(of(g, "link").map((e) => e.link.kind)).toEqual(["search", "search"]);
    expect(of(g, "visit").map((e) => e.visit.action)).toEqual(["search"]);
  });
  it("Grep content sans meta : texte chemin:ligne:…", () => {
    const g = extractGraph(call("Grep", { pattern: "x", output_mode: "content" }, "src/a.ts:12:  x()\nC:\\work\\demo\\b.ts:3:x\nsrc/a.ts:40:x"), { cwd: CWD });
    expect(of(g, "node").filter((e) => e.node.kind === "file").map((e) => e.node.path)).toEqual(["src/a.ts", "b.ts"]);
  });
  it("même recherche deux fois : un seul nœud, deux visites", () => {
    const g = extractGraph([...call("Glob", { pattern: "**/*.md" }, "README.md"), ...call("Glob", { pattern: "**/*.md" }, "README.md")], { cwd: CWD });
    expect(of(g, "node")).toHaveLength(2);
    expect(of(g, "visit")).toHaveLength(2);
  });
  it("sortie de recherche : bruit ignoré", () => {
    expect(searchOutputPaths("Found 3 files\nNo files found\na/b.ts\n12:texte\n--\nc.rs:4")).toEqual(["a/b.ts", "c.rs"]);
  });
});

describe("Bash", () => {
  it("découpe : opérateurs, guillemets, redirections", () => {
    expect(splitShell(`cd "C:\\a b" && cat x.ts | head -n 5; echo "a;b" 2>&1`)).toEqual([
      ["cd", "C:\\a b"],
      ["cat", "x.ts"],
      ["head", "-n", "5"],
      ["echo", "a;b", "2>&1"],
    ]);
  });
  it("commandes reconnues", () => {
    const r = (c: string) => parseBash(c, "c:/work/demo").map((f) => (f.kind === "read" ? `read:${f.path}@${f.base}` : `search:${f.tool}:${f.pattern}:${f.targets.join(",")}`));
    expect(r("cat src/a.ts > /dev/null")).toEqual(["read:src/a.ts@c:/work/demo"]);
    expect(r("head -n 20 a.ts && tail -5 b.ts")).toEqual(["read:a.ts@c:/work/demo", "read:b.ts@c:/work/demo"]);
    expect(r("Get-Content -Path .\\x.cs -TotalCount 10")).toEqual(["read:.\\x.cs@c:/work/demo"]);
    expect(r("gc y.cs -Tail 3")).toEqual(["read:y.cs@c:/work/demo"]);
    expect(r("type c.txt")).toEqual(["read:c.txt@c:/work/demo"]);
    expect(r("sed -n '1,40p' src/m.rs")).toEqual(["read:src/m.rs@c:/work/demo"]);
    expect(r("sed -i 's/a/b/' src/m.rs")).toEqual([]);
    expect(r("sed 's/a/b/' src/m.rs")).toEqual([]);
    expect(r("git show HEAD~1:src/lib/a.ts")).toEqual(["read:src/lib/a.ts@c:/work/demo"]);
    expect(r("git log --oneline")).toEqual([]);
    expect(r('rg -n "fn main" src -g "*.rs"')).toEqual(["search:rg:fn main:src"]);
    expect(r("grep -rn -e foo -e bar lib")).toEqual(["search:grep:foo|bar:lib"]);
    expect(r("cd sub && cat k.ts")).toEqual(["read:k.ts@c:/work/demo/sub"]);
    expect(r("ls -la src")).toEqual(["search:ls:src:src"]);
    expect(r("npm run test && rm -rf build && echo $(cat secret.txt)")).toEqual([]);
    expect(r("cat *.ts $HOME/x")).toEqual([]);
  });
  it("extraction : cat, rg (sortie), git show, ls", () => {
    const evs = [
      ...call("Bash", { command: "cat src/a.ts" }, "contenu"),
      ...call("Bash", { command: "rg -l useState src" }, "src/b.tsx\nsrc/c.tsx\n"),
      ...call("Bash", { command: "rg foo src/one.ts" }, "12: foo()"),
      ...call("PowerShell", { command: "git show main:docs/spec.md" }, "# Spec"),
      ...call("Bash", { command: "ls -la src" }, "total 8\ndrwxr-xr-x 1 u g 0 Nov 30 10:00 lib\n-rw-r--r-- 1 u g 10 Nov 30 10:00 main.ts\n"),
      ...call("Bash", { command: "cat absent.ts" }, "No such file", { error: true }),
    ];
    const g = extractGraph(evs, { cwd: CWD });
    const files = of(g, "node").filter((e) => e.node.kind === "file").map((e) => e.node.path);
    expect(files).toEqual(["src/a.ts", "src/b.tsx", "src/c.tsx", "src/one.ts", "docs/spec.md", "src/main.ts"]);
    expect(of(g, "visit").map((e) => `${e.visit.action}:${e.visit.tool}`)).toEqual(["read:cat", "search:rg", "search:rg", "read:git show", "search:ls"]);
  });
  it("ls : format long et blocs de dossiers", () => {
    expect(parseLsOutput("a:\nx.ts\n\nb:\ny.rs\n", ["a", "b"])).toEqual([
      { dir: "a", name: "x.ts" },
      { dir: "b", name: "y.rs" },
    ]);
  });
});

describe("imports", () => {
  it("TS / Svelte : relatifs seulement, candidats", () => {
    const src = `import { a } from "./a";\nimport type {\n  B,\n} from '../lib/b.js';\nimport "./side.css";\nconst c = require("./c");\nimport x from "svelte";\nexport { d } from "./d.svelte";`;
    const refs = findImports(src, "src/x/main.ts");
    expect(refs.map((r) => r.spec)).toEqual(["./a", "../lib/b.js", "./side.css", "./d.svelte", "./c"]);
    const b = refs.find((r) => r.spec === "../lib/b.js")!;
    expect(b.kind === "path" && b.candidates.slice(0, 2)).toEqual(["src/lib/b.js", "src/lib/b.ts"]);
  });
  it("Rust : mod, use crate::, use super::", () => {
    const refs = findImports("mod paths;\npub mod bash;\nuse crate::state::replay::Thing;\nuse super::colors;\nmod inline { }", "src-tauri/src/graph/mod.rs");
    const c = Object.fromEntries(refs.map((r) => [r.spec, r.kind === "path" ? r.candidates : []]));
    expect(c["mod paths"]).toEqual(["src-tauri/src/graph/paths.rs", "src-tauri/src/graph/paths/mod.rs"]);
    expect(c["crate::state::replay::Thing"]).toContain("src-tauri/src/state/replay.rs");
    expect(c["super::colors"]).toContain("src-tauri/src/colors.rs");
    expect(Object.keys(c)).not.toContain("mod inline");
  });
  it("C# : using A.B.C → suffixe de dossier ; System ignoré", () => {
    const refs = findImports("using System.Linq;\nusing Demo.Core.Models;\nusing static Demo.Util;\nnamespace X;", "a.cs");
    expect(refs).toEqual([
      { kind: "dirSuffix", spec: "Demo.Core.Models", suffix: "core/models" },
      { kind: "dirSuffix", spec: "Demo.Util", suffix: "demo/util" },
    ]);
  });
  it("numéros de ligne du Read retirés", () => {
    expect(stripReadNumbers("     1\timport a from './a';\n     2\t")).toBe("import a from './a';\n");
  });
  it("liens import : résolus vers un nœud présent, ou à son arrivée", () => {
    const evs = [
      ...call("Read", { file_path: "C:\\work\\demo\\src\\main.ts" }, "1\timport { b } from './b';\n2\timport { c } from \"./lib/c.js\";\n3\timport z from 'zod';"),
      ...call("Read", { file_path: "C:\\work\\demo\\src\\b.ts" }, "1\texport const b = 1;"),
      ...call("Glob", { pattern: "src/lib/*" }, "src/lib/c.ts"),
      ...call("Read", { file_path: "C:\\work\\demo\\Svc\\Core\\Models\\User.cs" }, "1\tnamespace Demo.Core.Models;"),
      ...call("Read", { file_path: "C:\\work\\demo\\App\\Program.cs" }, "1\tusing Demo.Core.Models;\n2\tusing System;"),
    ];
    const g = extractGraph(evs, { cwd: CWD, sequence: false });
    const imports = of(g, "link")
      .filter((e) => e.link.kind === "import")
      .map((e) => `${e.link.source.split("/").pop()}->${e.link.target.split("/").pop()}`);
    expect(imports).toEqual(["main.ts->b.ts", "main.ts->c.ts", "program.cs->user.cs"]);
    expect(of(g, "link").some((e) => e.link.kind === "sequence")).toBe(false);
  });
});

describe("flux de session", () => {
  it("reconstruction idempotente : même lot rejoué deux fois", () => {
    const f = new SessionGraphFeed({ cwd: CWD13 });
    const first = f.push(ev(t13));
    const again = f.push(ev(t13));
    expect(first.length).toBeGreaterThan(0);
    expect(again).toEqual([]);
    const g = SessionGraphFeed.fromEvents(ev(t13), { cwd: CWD13 });
    expect(g.snapshot()).toEqual(f.snapshot());
    f.rebuild(ev(t13));
    expect(f.snapshot()).toEqual(g.snapshot());
  });

  it("abonnés : direct, désabonnement, visites rejouées marquées", () => {
    const f = new SessionGraphFeed({ cwd: CWD3 });
    const seen: GraphEvent[] = [];
    const off = f.subscribe((e) => seen.push(e));
    f.push(ev(t3), { replay: true });
    expect(of(seen, "visit")[0].visit.replay).toBe(true);
    off();
    f.push(call("Read", { file_path: "z.ts" }, "x"));
    expect(seen.filter((e) => e.type === "node").length).toBe(1);
  });

  it("branché sur un SessionStore : historique puis direct", () => {
    const store = new SessionStore((cb) => cb());
    const f = new SessionGraphFeed();
    const seen: GraphEvent[] = [];
    f.subscribe((e) => seen.push(e));
    const off = f.attach(store, 1794823201000);
    const starting = ev([{ seq: 0, t: 1, session: "t13", kind: "starting", pid: 1, cwd: CWD13, args: [] }]);
    store.apply(starting);
    applyHistory(store, { events: ev(t13).slice(0, 12) } as never);
    store.apply(ev(t13).slice(12));
    const visits = of(seen, "visit").map((e) => [e.visit.action, e.visit.replay ?? false]);
    expect(visits).toEqual([
      ["search", true],
      ["read", true],
      ["edit", false],
      ["write", false],
    ]);
    expect(f.snapshot().nodes.map((n) => n.path)).toContain("config.py");
    off();
    expect(store.onEvents).toBeNull();
  });

  it("borne de nœuds : regroupement par dossier, puis « … »", () => {
    const evs: CoreEvent[] = [];
    for (let i = 0; i < 30; i++) evs.push(...call("Read", { file_path: `C:\\work\\demo\\d${i % 3}\\f${i}.txt` }, "x"));
    const f = SessionGraphFeed.fromEvents(evs, { cwd: CWD, maxNodes: 10 });
    const snap = f.snapshot();
    const agg = snap.nodes.filter((n) => n.aggregate);
    expect(snap.nodes.length).toBeLessThanOrEqual(12);
    expect(agg.length).toBeGreaterThan(0);
    expect(f.stats.aggregated).toBe(20);
    expect(f.stats.visits).toBe(30);
  });

  it("borne de liens", () => {
    const evs: CoreEvent[] = [];
    for (let i = 0; i < 20; i++) evs.push(...call("Read", { file_path: `f${i}.txt` }, "x"));
    const f = SessionGraphFeed.fromEvents(evs, { cwd: CWD, maxLinks: 5 });
    expect(f.snapshot().links).toHaveLength(5);
    expect(f.stats.droppedLinks).toBe(14);
  });

  it("couleur de repli stable pour un agent inconnu", () => {
    expect(subAgentColor("toolu_x", null, "explore")).toBe(subAgentColor("toolu_x", null, "explore"));
    expect(subAgentColor("toolu_x", "green", null)).toBe(agentColor("green"));
  });

  it("vue agrégée : agents préfixés, nœuds partagés, fin à la sortie", () => {
    const a = new SessionGraphFeed({ cwd: CWD });
    const b = new SessionGraphFeed({ cwd: CWD });
    const m = new MultiSessionGraphFeed();
    const seen: GraphEvent[] = [];
    m.subscribe((e) => seen.push(e));
    m.add("s1", a, "Onglet 1");
    m.add("s2", b, "Onglet 2");
    a.push(call("Read", { file_path: "src/a.ts" }, "x"));
    b.push(call("Read", { file_path: "C:\\work\\demo\\src\\A.ts" }, "x"));
    expect(m.snapshot().nodes).toHaveLength(1);
    expect(m.snapshot().agents.map((x) => [x.id, x.label])).toEqual([
      ["s1/main", "Onglet 1 · Agent principal"],
      ["s2/main", "Onglet 2 · Agent principal"],
    ]);
    expect(of(seen, "visit").map((e) => e.visit.agent)).toEqual(["s1/main", "s2/main"]);
    m.remove("s1");
    expect(of(seen, "agent_end").map((e) => e.agent)).toEqual(["s1/main"]);
  });
});
