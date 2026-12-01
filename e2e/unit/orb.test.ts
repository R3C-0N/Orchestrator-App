// Orbe des fichiers vus dans l'app (J20 étape B, décision 29) : cycle de vie
// des flux par magasin (`state/orb.ts`), reprise et rattachement, journal
// des visites (`graph/record.ts`), règle de portée de l'onglet « Orbe »,
// fiche d'un fichier, rendu des visites `replay` / `probable` (`OrbState`).
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type { CoreEvent } from "../../src/lib/core/bindings/CoreEvent";
import type { SessionResync } from "../../src/lib/core/bindings/SessionResync";
import type { GraphEvent, GraphFeed, GraphNode } from "../../src/lib/graph/feed";
import { RecordedFeed } from "../../src/lib/graph/record";
import { OrbState, PROBABLE_WEIGHT } from "../../src/lib/graph3d/state";
import { SessionStore } from "../../src/lib/state/session.svelte";
import { SessionRouter, applyHistory } from "../../src/lib/state/sessions.svelte";
import {
  attachGraph,
  canOpenInEditor,
  EDITOR_EXTENSIONS,
  copyablePath,
  countsText,
  disposeGraph,
  fileCard,
  graphOf,
  orbFit,
  orbInterruptTarget,
  orbScope,
  setGraphCwd,
} from "../../src/lib/state/orb";

const CWD = "C:\\work\\demo";
let seq = 0;
function call(name: string, input: unknown, result: string, o: { thread?: string; t?: number } = {}): CoreEvent[] {
  const id = `toolu_${name}_${seq++}`;
  const thread = o.thread ?? "main";
  const t = o.t ?? 1_000 + seq;
  return [
    { seq: seq++, t, session: "s", kind: "block_done", thread, msg: "m", index: 0, block: { type: "ToolUse", tool_use_id: id, name, input } },
    { seq: seq++, t: t + 5, session: "s", kind: "tool_result", thread, tool_use_id: id, content: [{ type: "Text", text: result }], is_error: false, meta: null },
  ] as unknown as CoreEvent[];
}
const sync = () => new SessionStore((cb) => cb());
const history = (events: CoreEvent[]) => ({ events, omitted_lines: 0, dropped_events: 0 }) as never;

describe("flux du graphe par magasin", () => {
  it("branché à la création, avant l'historique : visites rejouées, chemins absolus", () => {
    const store = sync();
    const g = attachGraph(store);
    expect(graphOf(store)).toBe(g);
    expect(attachGraph(store)).toBe(g); // idempotent
    setGraphCwd(store, CWD);
    applyHistory(store, history(call("Read", { file_path: "src\\a.ts" }, "x")));
    const snap = g.log.snapshot();
    expect(snap.nodes.map((n) => [n.path, n.abs])).toEqual([["src/a.ts", "c:/work/demo/src/a.ts"]]);
    const v = g.log.visitsOf(snap.nodes[0].id);
    expect(v).toHaveLength(1);
    expect(v[0].replay).toBe(true);
    // Direct : visite vivante (non `replay`).
    store.apply(call("Edit", { file_path: `${CWD}\\src\\a.ts`, old_string: "a", new_string: "b" }, "ok", { t: Date.now() + 10_000 }));
    const all = g.log.visitsOf(snap.nodes[0].id);
    expect(all.map((x) => [x.action, x.replay === true])).toEqual([
      ["read", true],
      ["edit", false],
    ]);
  });

  it("débranché à la fermeture : l'accroche du magasin est rétablie, plus rien n'est reçu", () => {
    const store = sync();
    const g = attachGraph(store);
    expect(store.onEvents).not.toBeNull();
    disposeGraph(store);
    expect(store.onEvents).toBeNull();
    expect(graphOf(store)).toBeNull();
    store.apply(call("Read", { file_path: `${CWD}\\b.ts` }, "x"));
    expect(g.log.snapshot().nodes).toHaveLength(0);
    disposeGraph(store); // sans effet
  });

  it("reprise : magasin neuf, flux neuf ; l'ancien ne grandit plus", () => {
    const a = sync();
    const ga = attachGraph(a, CWD);
    a.apply(call("Read", { file_path: `${CWD}\\a.ts` }, "x"));
    disposeGraph(a);
    const b = sync();
    const gb = attachGraph(b, CWD);
    applyHistory(b, history(call("Read", { file_path: `${CWD}\\a.ts` }, "x")));
    expect(gb).not.toBe(ga);
    expect(gb.log.snapshot().nodes).toHaveLength(1);
    a.apply(call("Read", { file_path: `${CWD}\\z.ts` }, "x"));
    expect(ga.log.snapshot().nodes).toHaveLength(1);
  });

  it("rechargement (J14) : le routeur passe le cwd ; journal rejoué en `replay`", () => {
    const made: { cwd: string | null | undefined }[] = [];
    const r = new SessionRouter((_key, role, cwd) => {
      if (role !== "main") return null;
      const s = sync();
      attachGraph(s);
      setGraphCwd(s, cwd);
      made.push({ cwd });
      return s;
    });
    const events = call("Read", { file_path: "src\\c.ts" }, "x", { t: 5 }).map((e, i) => ({ ...e, seq: i, session: "k" })) as CoreEvent[];
    r.resync([{ session: "k", role: "main", cwd: CWD, pid: 1, resumed_from: null, history: null, events, running: true } as SessionResync]);
    expect(made).toEqual([{ cwd: CWD }]);
    const g = graphOf(r.get("k")!)!;
    const n = g.log.snapshot().nodes[0];
    expect(n.abs).toBe("c:/work/demo/src/c.ts");
    expect(g.log.visitsOf(n.id)[0].replay).toBe(true);
  });
});

describe("journal des visites", () => {
  function fakeFeed() {
    const subs = new Set<(e: GraphEvent) => void>();
    const feed: GraphFeed = {
      snapshot: () => ({ agents: [{ id: "main", label: "Agent principal", color: "#D77757" }], nodes: [], links: [] }),
      subscribe: (fn) => (subs.add(fn), () => subs.delete(fn)),
    };
    return { feed, emit: (e: GraphEvent) => subs.forEach((f) => f(e)) };
  }

  it("borné par nœud et au total, compteurs justes, agents terminés", () => {
    const { feed, emit } = fakeFeed();
    const log = new RecordedFeed(feed, { maxPerNode: 3, maxTotal: 4 });
    let changes = 0;
    log.onChange(() => changes++);
    for (let i = 0; i < 5; i++) emit({ type: "visit", visit: { agent: "main", node: "f:a", action: "read", t: i } });
    expect(log.visitsOf("f:a").map((v) => v.t)).toEqual([2, 3, 4]);
    expect(log.countsOf("f:a").read).toBe(5);
    emit({ type: "visit", visit: { agent: "main", node: "f:b", action: "edit", t: 9 } });
    emit({ type: "visit", visit: { agent: "main", node: "f:c", action: "edit", t: 10 } }); // au-delà du total
    expect(log.visitsOf("f:b")).toHaveLength(1);
    expect(log.visitsOf("f:c")).toHaveLength(0);
    expect(log.countsOf("f:c").edit).toBe(1);
    expect(changes).toBe(7);
    expect(log.agent("main")?.label).toBe("Agent principal");
    emit({ type: "agent", agent: { id: "x", label: "Sous", color: "#9BD17F" } });
    emit({ type: "agent_end", agent: "x" });
    expect(log.isEnded("x")).toBe(true);
    log.dispose();
    emit({ type: "visit", visit: { agent: "main", node: "f:b", action: "read", t: 11 } });
    expect(log.countsOf("f:b").read).toBe(0);
  });
});

describe("portée de l'onglet « Orbe »", () => {
  const tabs = [
    { id: 0, kind: "conversation" as const },
    { id: 1, kind: "conversation" as const },
    { id: 2, kind: "improve" as const },
  ];
  it("suit l'onglet de conversation actif", () => {
    expect(orbScope(tabs, 1, 0)?.id).toBe(1);
    expect(orbScope(tabs, 0, 1)?.id).toBe(0);
  });
  it("onglet d'amélioration actif : la dernière conversation affichée, sinon la première", () => {
    expect(orbScope(tabs, 2, 1)?.id).toBe(1);
    expect(orbScope(tabs, 2, null)?.id).toBe(0);
    expect(orbScope(tabs, 2, 7)?.id).toBe(0);
  });
  it("aucune conversation : rien", () => {
    expect(orbScope([{ id: 2, kind: "improve" as const }], 2, null)).toBeNull();
  });
});

describe("orbe de la colonne : taille", () => {
  it("plus grand cercle qui tient, marge déduite, pair, borné", () => {
    expect(orbFit(430, 300)).toBe(252); // 300 - 2 × 24
    expect(orbFit(321, 900)).toBe(272); // 321 - 48 = 273 → pair
    expect(orbFit(1200, 1200)).toBe(420);
  });
  it("trop petit, ou mesure absurde : petite orbe (null)", () => {
    expect(orbFit(430, 143)).toBeNull(); // 95 < 96
    expect(orbFit(430, 144)).toBe(96);
    expect(orbFit(0, 0)).toBeNull();
    expect(orbFit(Number.NaN, 400)).toBeNull();
  });
});

describe("Ctrl+C dans l'onglet « Orbe »", () => {
  const tab = (id: number, kind: "conversation" | "improve", session: string | null, status: string) => ({ id, kind, session, status });

  it("onglet courant = conversation suivie : chemin ordinaire", () => {
    const tabs = [tab(1, "conversation", "s1", "Streaming"), tab(2, "conversation", "s2", "Idle")];
    expect(orbInterruptTarget(tabs, 1, null)).toEqual({ kind: "active" });
  });

  it("onglet courant = amélioration : la session de la conversation suivie, nommée (jamais celle de l'amélioration)", () => {
    const tabs = [tab(1, "conversation", "s1", "Idle"), tab(2, "conversation", "s2", "Streaming"), tab(3, "improve", "imp", "Streaming")];
    expect(orbInterruptTarget(tabs, 3, 2)).toEqual({ kind: "tab", id: 2, session: "s2" });
    // Sans dernière conversation connue : la première de la barre, ici au repos.
    expect(orbInterruptTarget(tabs, 3, null)).toBeNull();
  });

  it("rien : au repos, déjà en interruption, session inconnue, aucune conversation", () => {
    expect(orbInterruptTarget([tab(1, "conversation", "s1", "Idle")], 1, null)).toBeNull();
    expect(orbInterruptTarget([tab(1, "conversation", "s1", "Interrupting")], 1, null)).toBeNull();
    expect(orbInterruptTarget([tab(1, "conversation", null, "Streaming"), tab(2, "improve", "imp", "Streaming")], 2, 1)).toBeNull();
    expect(orbInterruptTarget([tab(2, "improve", "imp", "Streaming")], 2, null)).toBeNull();
  });
});

describe("fiche d'un fichier", () => {
  it("visites de la plus récente à la plus ancienne, agents, probable, recherches liées", () => {
    const store = sync();
    const g = attachGraph(store, CWD);
    const now = Date.now() + 60_000;
    store.apply([
      ...call("Grep", { pattern: "foo", path: "src" }, "Found 1 file\nsrc/a.ts", { t: now }),
      ...call("Read", { file_path: `${CWD}\\src\\a.ts` }, "x", { t: now + 100 }),
      ...call("Bash", { command: "cat src/a.ts" }, "x", { t: now + 200 }),
    ]);
    const snap = g.log.snapshot();
    const nodes = new Map(snap.nodes.map((n) => [n.id, n]));
    const file = snap.nodes.find((n) => n.kind === "file")!;
    const card = fileCard(file, g.log, snap.links, nodes);
    expect(card.path).toBe("src/a.ts");
    expect(card.visits.map((v) => [v.action, v.tool, v.probable])).toEqual([
      ["read", "cat", true],
      ["read", "Read", false],
    ]);
    expect(card.visits[0].agent.label).toBe("Agent principal");
    expect(card.related).toEqual(["foo"]);
    expect(card.openable).toBe(true);
    expect(card.revealable).toBe(true);
    expect(countsText(card.counts)).toBe("2 lectures");
    expect(copyablePath(card)).toBe("C:\\work\\demo\\src\\a.ts");
    const search = snap.nodes.find((n) => n.kind === "search")!;
    const sc = fileCard(search, g.log, snap.links, nodes);
    expect(sc.related).toEqual(["src/a.ts"]);
    expect(sc.openable).toBe(false);
    expect(sc.revealable).toBe(false);
  });

  it("ouverture dans l'éditeur : texte et code seulement", () => {
    for (const ok of ["c:/a/b.ts", "C:\\x\\README.md", "c:/a/Dockerfile", "c:/a/x.svelte"]) expect(canOpenInEditor(ok)).toBe(true);
    for (const bad of ["c:/a/b.js", "c:/a/b.ps1", "c:/a/b.bat", "c:/a/b.exe", "c:/a/b.py", "c:/a/b.html", "c:/a/b.lnk", "c:/a/noext", "c:/a/b.csv", "c:/a/b.tsv", "c:/a/b.xml", "c:/a/b.xsd"])
      expect(canOpenInEditor(bad)).toBe(false);
    const rel: GraphNode = { id: "f:src/a.ts", path: "src/a.ts", label: "a.ts", group: "src", kind: "file" };
    const empty = { visitsOf: () => [], countsOf: () => ({ read: 0, edit: 0, write: 0, search: 0 }), agent: () => undefined };
    const c = fileCard(rel, empty, [], new Map());
    expect(c.openable).toBe(false); // chemin absolu inconnu
    expect(fileCard({ ...rel, abs: "c:/x/src/a.ts", aggregate: true }, empty, [], new Map()).revealable).toBe(false);
  });

  it("liste des extensions identique à celle de la commande Rust `open_path`", () => {
    const rs = readFileSync(new URL("../../src-tauri/src/api/files.rs", import.meta.url), "utf8");
    const block = /pub const EDITOR_EXTENSIONS: &\[&str\] = &\[([\s\S]*?)\];/.exec(rs);
    expect(block).not.toBeNull();
    const fromRust = [...block![1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
    expect(fromRust.length).toBeGreaterThan(20);
    expect([...EDITOR_EXTENSIONS].sort()).toEqual([...fromRust].sort());
    expect(new Set(fromRust).size).toBe(fromRust.length);
  });
});

describe("rendu : visites rejouées et probables", () => {
  const node = (id: string): GraphNode => ({ id, path: id, label: id, group: "", kind: "file" });
  const agent = { id: "main", label: "Agent principal", color: "#D77757" };

  it("`replay` : état de fond, ni éclat ni trajet ni activité", () => {
    const s = new OrbState({ moveMs: 0 });
    s.load({ agents: [agent], nodes: [node("a")], links: [] }, 0);
    s.apply({ type: "visit", visit: { agent: "main", node: "a", action: "edit", t: 0, replay: true } }, 0);
    const n = s.nodes.get("a")!;
    expect(n.glow).toBe(0);
    expect(n.edits).toBe(1);
    expect(n.heat).toBeGreaterThan(0);
    expect(s.visits).toBe(0);
    expect(s.agents.get("main")!.at).toBeNull();
  });

  it("`probable` : éclat et chaleur atténués, nœud marqué tant qu'aucune vraie visite", () => {
    const s = new OrbState({ moveMs: 0 });
    s.load({ agents: [agent], nodes: [node("a"), node("b")], links: [] }, 0);
    s.apply({ type: "visit", visit: { agent: "main", node: "a", action: "read", t: 0, probable: true } }, 0);
    const a = s.nodes.get("a")!;
    expect(a.glow).toBeCloseTo(PROBABLE_WEIGHT);
    expect(a.heat).toBeCloseTo(PROBABLE_WEIGHT);
    expect(a.probableOnly).toBe(true);
    s.apply({ type: "visit", visit: { agent: "main", node: "b", action: "read", t: 1 } }, 1);
    s.apply({ type: "visit", visit: { agent: "main", node: "a", action: "read", t: 2 } }, 2);
    expect(a.probableOnly).toBe(false);
    expect(s.nodes.get("b")!.glow).toBe(1);
  });
});
