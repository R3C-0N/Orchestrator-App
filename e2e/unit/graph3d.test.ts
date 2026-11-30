// Orbe 3D des fichiers vus (`src/lib/graph3d`) : disposition par forces,
// état animé (lueurs, trajets d'agents) et faux flux de démonstration.
// Le rendu WebGL n'est pas testé ici (vérifié par captures).
import { describe, expect, it } from "vitest";
import type { GraphEvent } from "../../src/lib/graph/feed";
import { AGENT_COLORS, buildUniverse, FakeFeed } from "../../src/lib/graph3d/fakeFeed";
import { ForceLayout } from "../../src/lib/graph3d/layout";
import { ARC_BEND, arcControl, bezier } from "../../src/lib/graph3d/curve";
import { DECAY, decayFactor, ease, editLevel, heatLevel, hexToRgb, OrbState } from "../../src/lib/graph3d/state";

const node = (id: string, group = "src/lib/state", kind: "file" | "search" = "file") => ({
  id,
  path: id.slice(2),
  label: id.slice(2),
  group,
  kind,
});

describe("utilitaires d'état", () => {
  it("hexToRgb : formes longue et courte, repli si illisible", () => {
    expect(hexToRgb("#4a90d9")).toEqual([0x4a / 255, 0x90 / 255, 0xd9 / 255]);
    expect(hexToRgb("#fff")).toEqual([1, 1, 1]);
    expect(hexToRgb("pas une couleur")).toEqual(hexToRgb("#b9a8ff"));
  });

  it("déclin exponentiel : moitié à la demi-vie, rien pour dt ≤ 0", () => {
    expect(decayFactor(900, 900)).toBeCloseTo(0.5);
    expect(decayFactor(0, 900)).toBe(1);
    expect(decayFactor(-5, 900)).toBe(1);
  });

  it("heatLevel croît et sature sous 1 ; ease borne et lisse", () => {
    expect(heatLevel(0)).toBe(0);
    expect(heatLevel(3)).toBeLessThan(heatLevel(10));
    expect(heatLevel(100)).toBeLessThanOrEqual(1);
    expect(ease(-1)).toBe(0);
    expect(ease(2)).toBe(1);
    expect(ease(0.5)).toBeCloseTo(0.5);
  });
});

describe("ForceLayout", () => {
  function sample(): ForceLayout {
    const l = new ForceLayout();
    const groups = ["src/lib/state", "src/lib/core", "src-tauri/src", "docs", "docs/jalons"];
    for (const g of groups) for (let i = 0; i < 20; i++) l.addNode(`f:${g}/${i}`, g);
    for (const g of groups) for (let i = 1; i < 20; i++) l.addLink(`f:${g}/${i - 1}`, `f:${g}/${i}`);
    l.addNode("s:todo", null);
    l.addLink("s:todo", "f:docs/3", "search");
    l.settle(400);
    return l;
  }

  it("tous les nœuds restent dans la boule", () => {
    const l = sample();
    const P = l.positions;
    for (let i = 0; i < l.size; i++) {
      expect(Math.hypot(P[i * 3], P[i * 3 + 1], P[i * 3 + 2])).toBeLessThanOrEqual(l.radius + 1e-6);
    }
  });

  it("amas par dossier : un nœud est plus près de son ancre que des autres", () => {
    const l = sample();
    for (const g of ["src/lib/state", "src-tauri/src", "docs"]) {
      const own = l.anchor(g);
      let ok = 0;
      for (let i = 0; i < 20; i++) {
        const p = l.position(`f:${g}/${i}`)!;
        const dOwn = Math.hypot(p[0] - own[0], p[1] - own[1], p[2] - own[2]);
        const others = ["src/lib/state", "src-tauri/src", "docs"].filter((x) => x !== g).map((x) => l.anchor(x));
        if (others.every((o) => Math.hypot(p[0] - o[0], p[1] - o[1], p[2] - o[2]) > dOwn)) ok++;
      }
      expect(ok).toBeGreaterThanOrEqual(18);
    }
  });

  it("sous-dossier plus proche de son parent que d'un dossier sans rapport", () => {
    const l = new ForceLayout();
    l.anchor("src");
    l.anchor("docs");
    const d = (a: number[], b: number[]) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    const sub = l.anchor("docs/jalons");
    expect(d(sub, l.anchor("docs"))).toBeLessThan(d(sub, l.anchor("src")));
  });

  it("déterministe, liens dédoublonnés, au repos après convergence", () => {
    const a = sample();
    const b = sample();
    expect(Array.from(a.positions.subarray(0, a.size * 3))).toEqual(Array.from(b.positions.subarray(0, b.size * 3)));
    expect(a.addLink("f:docs/1", "f:docs/0")).toBe(false);
    expect(a.addLink("f:docs/0", "f:inconnu")).toBe(false);
    a.settle(2000);
    expect(a.step()).toBe(false);
  });

  it("place : une recherche rejoint son premier résultat", () => {
    const l = sample();
    l.place("s:todo", "f:docs/7");
    const s = l.position("s:todo")!;
    const t = l.position("f:docs/7")!;
    expect(Math.hypot(s[0] - t[0], s[1] - t[1], s[2] - t[2])).toBeLessThan(0.08);
  });

  it("au-delà de 400 nœuds (grille de répulsion) : pas de NaN, dans la boule, au repos et stable", () => {
    function big(): ForceLayout {
      const l = new ForceLayout();
      const files = buildUniverse(1200);
      for (const f of files) l.addNode(`f:${f.path}`, f.group);
      for (const f of files) for (const i of f.imports) l.addLink(`f:${f.path}`, `f:${i}`);
      // Recherches sans dossier, et nœuds placés au même point (distance nulle).
      for (let i = 0; i < 30; i++) l.addNode(`s:q${i}`, null);
      // Tampon de positions interne : 30 nœuds exactement au même point.
      const P = l.positions;
      const first = l.indexOf("s:q0");
      for (let i = 1; i < 30; i++) {
        const k = l.indexOf(`s:q${i}`);
        for (let c = 0; c < 3; c++) P[k * 3 + c] = P[first * 3 + c];
      }
      return l;
    }
    const l = big();
    expect(l.size).toBeGreaterThan(400);
    const P = l.positions;
    const check = () => {
      for (let i = 0; i < l.size * 3; i++) expect(Number.isFinite(P[i])).toBe(true);
      for (let i = 0; i < l.size; i++) expect(Math.hypot(P[i * 3], P[i * 3 + 1], P[i * 3 + 2])).toBeLessThanOrEqual(l.radius + 1e-5);
    };
    l.settle(50);
    check();
    l.settle(5000);
    check();
    expect(Number.isFinite(l.energy)).toBe(true);
    // Au repos : un pas de plus ne bouge plus rien.
    expect(l.step()).toBe(false);
    const before = Array.from(P.subarray(0, l.size * 3));
    l.settle(100);
    expect(Array.from(l.positions.subarray(0, l.size * 3))).toEqual(before);
    // Déterministe.
    const m = big();
    m.settle(5000);
    expect(Array.from(m.positions.subarray(0, m.size * 3))).toEqual(before);
    // Les nœuds superposés se sont écartés.
    const s0 = l.position("s:q0")!;
    const s1 = l.position("s:q1")!;
    expect(Math.hypot(s0[0] - s1[0], s0[1] - s1[1], s0[2] - s1[2])).toBeGreaterThan(0);
  });

  it("300 nœuds : un pas reste rapide", () => {
    const l = new ForceLayout();
    const files = buildUniverse(300);
    for (const f of files) l.addNode(`f:${f.path}`, f.group);
    for (const f of files) for (const i of f.imports) l.addLink(`f:${f.path}`, `f:${i}`);
    const t0 = performance.now();
    for (let i = 0; i < 20; i++) l.step();
    const per = (performance.now() - t0) / 20;
    expect(l.size).toBeGreaterThanOrEqual(300);
    expect(per).toBeLessThan(8);
  });
});

describe("OrbState", () => {
  function setup(moveMs = 600) {
    const s = new OrbState({ moveMs });
    s.load(
      {
        agents: [{ id: "main", label: "Principal", color: "#4a90d9" }],
        nodes: [node("f:a"), node("f:b"), node("f:c")],
        links: [{ source: "f:a", target: "f:b", kind: "import" }],
      },
      0,
    );
    return s;
  }
  const visit = (agent: string, n: string, action: "read" | "edit" | "write" | "search", t = 0): GraphEvent => ({
    type: "visit",
    visit: { agent, node: n, action, t },
  });

  it("première visite : l'agent apparaît sur le nœud qui brille aussitôt", () => {
    const s = setup();
    s.apply(visit("main", "f:a", "read"), 0);
    const a = s.agents.get("main")!;
    expect(a.at).toBe("f:a");
    expect(a.to).toBeNull();
    expect(s.nodes.get("f:a")!.glow).toBe(1);
    expect(s.nodes.get("f:a")!.reads).toBe(1);
    expect(s.nodes.get("f:a")!.glowColor).toEqual(hexToRgb("#4a90d9"));
  });

  it("visite suivante : trajet puis éclat à l'arrivée, qui retombe", () => {
    const s = setup(600);
    s.apply(visit("main", "f:a", "read"), 0);
    s.apply(visit("main", "f:b", "read"), 100);
    const a = s.agents.get("main")!;
    expect(a.from).toBe("f:a");
    expect(a.to).toBe("f:b");
    s.update(450);
    expect(s.progress(a, 450).t).toBeGreaterThan(0.5);
    expect(s.nodes.get("f:b")!.glow).toBe(0);
    s.update(701);
    expect(a.at).toBe("f:b");
    expect(s.nodes.get("f:b")!.glow).toBe(1);
    s.update(701 + DECAY.glowHalfLife);
    expect(s.nodes.get("f:b")!.glow).toBeCloseTo(0.5, 2);
  });

  it("modification : trace vive puis durable (plancher), chaleur conservée", () => {
    const s = setup(0);
    s.apply(visit("main", "f:c", "edit"), 0);
    const n = s.nodes.get("f:c")!;
    expect(n.edits).toBe(1);
    expect(editLevel(n)).toBe(1);
    expect(n.glow).toBe(1.5);
    s.update(10 * 60_000);
    expect(editLevel(n)).toBe(DECAY.editFloor);
    expect(n.glow).toBe(0);
    expect(editLevel(s.nodes.get("f:a")!)).toBe(0);
  });

  it("fichier souvent lu : lueur de fond qui grandit avec les lectures", () => {
    const s = setup(0);
    for (let i = 0; i < 12; i++) s.apply(visit("main", i % 2 ? "f:a" : "f:b", "read"), i * 100);
    s.update(1300);
    expect(heatLevel(s.nodes.get("f:a")!.heat)).toBeGreaterThan(0.5);
    expect(s.nodes.get("f:c")!.heat).toBe(0);
  });

  it("recherche : étincelles vers chaque résultat, qui éclairent la cible", () => {
    const s = setup(0);
    s.apply({ type: "node", node: node("s:todo#1", "search", "search") }, 0);
    s.apply({ type: "link", link: { source: "s:todo#1", target: "f:a", kind: "search" } }, 0);
    s.apply({ type: "link", link: { source: "s:todo#1", target: "f:c", kind: "search" } }, 0);
    s.apply(visit("main", "s:todo#1", "search"), 0);
    expect(s.sparks.map((x) => x.to).sort()).toEqual(["f:a", "f:c"]);
    s.update(DECAY.sparkLife + 1);
    expect(s.sparks).toHaveLength(0);
    expect(s.nodes.get("f:c")!.glow).toBeGreaterThan(0.3);
  });

  it("retard : au-delà de la file maximale, les visites anciennes arrivent sans trajet", () => {
    const s = new OrbState({ moveMs: 1000, maxQueue: 2 });
    s.load({ agents: [], nodes: [node("f:a"), node("f:b"), node("f:c"), node("f:d"), node("f:e")], links: [] }, 0);
    s.apply(visit("x", "f:a", "read"), 0);
    for (const n of ["f:b", "f:c", "f:d", "f:e"]) s.apply(visit("x", n, "read"), 10);
    const a = s.agents.get("x")!;
    expect(a.queue.length).toBeLessThanOrEqual(2);
    // Agent inconnu : créé avec une couleur de repli.
    expect(a.rgb).toEqual(hexToRgb("#b9a8ff"));
    expect(s.visits).toBe(5);
  });

  it("visite d'un nœud inconnu ignorée ; agent terminé retiré après le fondu", () => {
    const s = setup(0);
    s.apply(visit("main", "f:zzz", "read"), 0);
    expect(s.visits).toBe(0);
    s.apply({ type: "agent_end", agent: "main" }, 100);
    const a = s.agents.get("main")!;
    expect(s.presence(a, 100 + DECAY.agentFade / 2)).toBeCloseTo(0.5, 1);
    s.update(100 + DECAY.agentFade + 1);
    expect(s.agents.has("main")).toBe(false);
  });

  it("liens : dédoublonnés, ignorés si un bout manque", () => {
    const s = setup();
    s.apply({ type: "link", link: { source: "f:a", target: "f:b", kind: "import" } }, 0);
    s.apply({ type: "link", link: { source: "f:a", target: "f:nope", kind: "import" } }, 0);
    expect(s.links).toHaveLength(1);
    expect(s.targets("f:a")).toEqual(["f:b"]);
  });
});

describe("FakeFeed", () => {
  function record(f: FakeFeed, ms: number): GraphEvent[] {
    const evs: GraphEvent[] = [];
    const off = f.subscribe((e) => evs.push(e));
    f.step(ms);
    off();
    return evs;
  }

  it("instantané initial cohérent (contrat feed.ts)", () => {
    const f = new FakeFeed({ seed: 3, agents: 4, initialNodes: 30 });
    const s = f.snapshot();
    expect(s.nodes).toHaveLength(30);
    expect(s.agents).toHaveLength(4);
    const ids = new Set(s.nodes.map((n) => n.id));
    for (const n of s.nodes) {
      expect(n.id).toBe(`f:${n.path.toLowerCase()}`);
      expect(n.kind).toBe("file");
      expect(n.path.startsWith(n.group ? `${n.group}/` : "")).toBe(true);
      expect(n.label).toBe(n.path.split("/").pop());
    }
    for (const l of s.links) {
      expect(ids.has(l.source) && ids.has(l.target)).toBe(true);
    }
    expect(new Set(s.agents.map((a) => a.color)).size).toBe(4);
    for (const a of s.agents) expect(AGENT_COLORS).toContain(a.color);
    expect(s.agents[0].color).toBe("#4a90d9");
  });

  it("déterministe à graine égale", () => {
    const a = record(new FakeFeed({ seed: 11 }), 20_000);
    const b = record(new FakeFeed({ seed: 11 }), 20_000);
    expect(a).toEqual(b);
    expect(record(new FakeFeed({ seed: 12 }), 20_000)).not.toEqual(a);
  });

  it("flux plausible : visites sur des nœuds connus, découvertes, recherches, modifications", () => {
    const f = new FakeFeed({ seed: 5, agents: 5, initialNodes: 25 });
    const known = new Set(f.snapshot().nodes.map((n) => n.id));
    const agents = new Set(f.snapshot().agents.map((a) => a.id));
    const evs = record(f, 120_000);
    const count = { read: 0, edit: 0, write: 0, search: 0, node: 0, searchNode: 0, end: 0, spawn: 0 };
    for (const e of evs) {
      if (e.type === "node") {
        known.add(e.node.id);
        count.node++;
        if (e.node.kind === "search") {
          count.searchNode++;
          expect(e.node.group).toBe("search");
          expect(e.node.id.startsWith("s:")).toBe(true);
        }
      } else if (e.type === "link") {
        expect(known.has(e.link.source) && known.has(e.link.target)).toBe(true);
      } else if (e.type === "visit") {
        expect(known.has(e.visit.node)).toBe(true);
        expect(agents.has(e.visit.agent)).toBe(true);
        count[e.visit.action]++;
      } else if (e.type === "agent") {
        agents.add(e.agent.id);
        count.spawn++;
      } else if (e.type === "agent_end") {
        expect(agents.has(e.agent)).toBe(true);
        count.end++;
      }
    }
    expect(count.read).toBeGreaterThan(100);
    expect(count.edit + count.write).toBeGreaterThan(5);
    expect(count.search).toBeGreaterThan(5);
    expect(count.searchNode).toBe(count.search);
    expect(count.node - count.searchNode).toBeGreaterThan(5);
    expect(count.end).toBeGreaterThan(0);
    expect(count.spawn).toBeGreaterThan(0);
  });

  it("recherche reliée à plusieurs fichiers ; horodatage croissant", () => {
    const evs = record(new FakeFeed({ seed: 9, agents: 6 }), 60_000);
    const searchLinks = new Map<string, number>();
    let lastT = 0;
    for (const e of evs) {
      if (e.type === "link" && e.link.kind === "search") searchLinks.set(e.link.source, (searchLinks.get(e.link.source) ?? 0) + 1);
      if (e.type === "visit") {
        expect(e.visit.t).toBeGreaterThanOrEqual(lastT);
        lastT = e.visit.t;
      }
    }
    expect(searchLinks.size).toBeGreaterThan(0);
    for (const n of searchLinks.values()) expect(n).toBeGreaterThanOrEqual(3);
  });

  it("nombre d'agents borné et réglable ; couleurs distinctes à tout instant", () => {
    const f = new FakeFeed({ seed: 2, agents: 6 });
    for (let i = 0; i < 40; i++) {
      f.step(1000);
      const act = f.activeAgents();
      expect(act.length).toBeLessThanOrEqual(6);
      expect(new Set(act.map((a) => a.color)).size).toBe(act.length);
    }
    f.setAgentCount(2);
    f.step(30_000);
    expect(f.activeAgents().length).toBeLessThanOrEqual(2);
    f.setAgentCount(99);
    expect(f.target).toBe(6);
  });

  it("vitesse : bornée par le bas ; univers étendu pour les mesures", () => {
    const f = new FakeFeed({ seed: 1 });
    f.setSpeed(0);
    expect(f.speed).toBeGreaterThan(0);
    const big = new FakeFeed({ seed: 1, initialNodes: 300, universe: 360 });
    expect(big.nodeCount).toBe(300);
    expect(new Set(buildUniverse(360).map((x) => x.path)).size).toBeGreaterThanOrEqual(360);
  });

  it("le faux flux nourrit l'état sans incohérence", () => {
    const f = new FakeFeed({ seed: 4, agents: 5 });
    const s = new OrbState({ moveMs: 500 });
    s.load(f.snapshot(), 0);
    let now = 0;
    f.subscribe((e) => s.apply(e, now));
    for (let i = 0; i < 600; i++) {
      now += 100;
      f.step(100);
      s.update(now);
    }
    expect(s.visits).toBeGreaterThan(100);
    expect(s.nodes.size).toBe(f.nodeCount);
    for (const a of s.agents.values()) expect(a.queue.length).toBeLessThanOrEqual(3);
    const glowing = [...s.nodes.values()].filter((n) => n.heat > 0).length;
    expect(glowing).toBeGreaterThan(10);
  });
});

describe("arcs (liens et trajets)", () => {
  const dist = (a: ArrayLike<number>, b: ArrayLike<number>) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
  const ctl = (a: number[], b: number[]) => {
    const c = [0, 0, 0];
    arcControl(a, b, c);
    return c;
  };

  it("extrémités exactes, courbe tirée vers le centre", () => {
    const a = [0.6, 0.2, 0.1];
    const b = [0.1, 0.6, -0.2];
    const c = ctl(a, b);
    const p = [0, 0, 0];
    bezier(a, c, b, 0, p);
    expect(dist(p, a)).toBeLessThan(1e-9);
    bezier(a, c, b, 1, p);
    expect(dist(p, b)).toBeLessThan(1e-9);
    bezier(a, c, b, 0.5, p);
    const mid = [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2, (a[2] + b[2]) / 2];
    expect(Math.hypot(p[0], p[1], p[2])).toBeLessThan(Math.hypot(mid[0], mid[1], mid[2]));
  });

  it("courbure proportionnelle à la longueur : lien court presque droit", () => {
    const a = [0.5, 0, 0];
    const near = [0.5, 0.05, 0];
    const far = [-0.1, 0.6, 0.3];
    const mNear = [0.5, 0.025, 0];
    expect(dist(ctl(a, near), mNear)).toBeCloseTo(0.05 * ARC_BEND, 6);
    const mFar = [(a[0] + far[0]) / 2, (a[1] + far[1]) / 2, (a[2] + far[2]) / 2];
    expect(dist(ctl(a, far), mFar)).toBeGreaterThan(0.2);
  });

  it("stable et symétrique (a→b = b→a), y compris par le centre", () => {
    const pairs = [
      [[0.6, 0.2, 0.1], [0.1, 0.6, -0.2]],
      [[0.5, 0, 0], [-0.5, 0.01, 0]],
      [[0, 0.7, 0], [0, -0.7, 0]],
    ];
    for (const [a, b] of pairs) {
      const c1 = ctl(a, b);
      const c2 = ctl(b, a);
      expect(dist(c1, c2)).toBeLessThan(1e-9);
      expect(dist(c1, ctl(a, b))).toBe(0);
    }
  });

  it("l'arc reste dans la boule de la disposition", () => {
    const l = new ForceLayout();
    const R = l.radius;
    for (let i = 0; i < 200; i++) {
      const u = (k: number) => Math.sin(i * 12.9898 + k * 78.233) * 0.5;
      const sa = R / Math.max(R, Math.hypot(u(1), u(2), u(3)));
      const sb = R / Math.max(R, Math.hypot(u(4), u(5), u(6)));
      const a = [u(1) * sa, u(2) * sa, u(3) * sa];
      const b = [u(4) * sb, u(5) * sb, u(6) * sb];
      const c = ctl(a, b);
      const p = [0, 0, 0];
      for (let t = 0; t <= 1; t += 0.125) {
        bezier(a, c, b, t, p);
        expect(Math.hypot(p[0], p[1], p[2])).toBeLessThanOrEqual(R + 1e-6);
      }
    }
  });
});
