// Aperçu global (`src/lib/state/overview.ts`) et réorganisation des onglets
// (`moveTab`, `dropIndex` de `src/lib/state/tabs.ts`), demande du 2026-11-30.
import { describe, expect, it } from "vitest";
import type { AgentEvent } from "../../src/lib/core/bindings/AgentEvent";
import { lastPrompt, overviewActivity, overviewCard, overviewSummary, type OverviewInput } from "../../src/lib/state/overview";
import type { Row } from "../../src/lib/state/session.svelte";
import { dropIndex, moveTab } from "../../src/lib/state/tabs";

function agent(over: Partial<AgentEvent>): AgentEvent {
  return {
    tool_use_id: "t1",
    task_id: null,
    agent_type: "agent-bleu",
    color: "blue",
    description: "Tri de la colonne",
    status: "Running",
    background: false,
    started_at: 0,
    ended_at: null,
    last_tool: null,
    tokens: null,
    tool_uses: null,
    summary: null,
    ...over,
  };
}

const user = (id: string, text: string): Row => ({ kind: "user", id, text, origin: "Typed", at: 0 }) as Row;
const tool = (id: string, name: string): Row =>
  ({ kind: "tool", id, toolUseId: id, name, input: null, result: null, at: 0 }) as Row;
const turn = (id: string, isError = false): Row =>
  ({ kind: "turn", id, subtype: "success", isError, durationMs: 1, result: null, at: 0 }) as unknown as Row;

function input(over: Partial<OverviewInput>): OverviewInput {
  return {
    id: 1,
    label: "orchestrator",
    title: "H:\\Code\\orchestrator",
    busy: false,
    phase: "start",
    rows: [],
    agents: [],
    questions: [],
    ...over,
  };
}

describe("overviewCard", () => {
  it("onglet au repos : dernière demande, tour terminé, lignes", () => {
    const c = overviewCard(input({ rows: [user("u1", "Première"), user("u2", "Ajoute l'export\nsur deux lignes"), turn("r1")] }));
    expect(c.state).toBe("idle");
    expect(c.stateLabel).toBe("au repos");
    expect(c.prompt).toBe("Ajoute l'export");
    expect(c.activity).toBe("Tour terminé");
    expect(c.lines).toBe("3 l.");
    expect(c.name).toBe("orchestrator");
    expect(c.path).toBe("H:\\Code\\orchestrator");
  });

  it("tour en cours : le dernier outil du tour", () => {
    const c = overviewCard(input({ busy: true, rows: [user("u1", "Go"), tool("x", "Bash")] }));
    expect(c.state).toBe("running");
    expect(c.stateLabel).toBe("en cours");
    expect(c.activity).toBe("Bash…");
  });

  it("tour en cours sans outil : « Réflexion… »", () => {
    expect(overviewActivity(input({ busy: true, rows: [tool("x", "Bash"), user("u1", "Go")] }))).toBe("Réflexion…");
  });

  it("question en attente : passe avant le tour en cours", () => {
    const c = overviewCard(
      input({
        busy: true,
        questions: [{ thread: "main", questions: [{ header: "Base", question: "Quelle base ?" }] }],
      }),
    );
    expect(c.state).toBe("waiting");
    expect(c.stateLabel).toBe("en attente");
    expect(c.activity).toBe("Question en attente · Base");
  });

  it("agents : en attente puis en cours ; les finis sont comptés", () => {
    const c = overviewCard(
      input({
        agents: [
          agent({ tool_use_id: "a", status: "Running", last_tool: "Bash" }),
          agent({ tool_use_id: "b", status: "Completed", agent_type: "agent-vert", color: "green" }),
          agent({ tool_use_id: "c", status: "Running", agent_type: "agent-rose", color: "pink", description: "Schéma" }),
          agent({ tool_use_id: "d", status: "Failed" }),
        ],
        questions: [{ thread: "c", questions: [{ header: "", question: "Ok ?" }] }],
      }),
    );
    expect(c.active.map((a) => [a.key, a.waiting])).toEqual([
      ["c", true],
      ["a", false],
    ]);
    expect(c.active[0].name).toBe("agent-rose");
    expect(c.active[0].title).toBe("Schéma");
    expect(c.active[0].color).toBe("#F29CC4");
    expect(c.active[1].doing).toBe("Bash…");
    expect(c.done).toBe(2);
  });

  it("sélecteurs : le choix à faire", () => {
    expect(overviewActivity(input({ phase: "projects" }))).toBe("Choix du projet");
    expect(overviewActivity(input({ phase: "sessions" }))).toBe("Choix de la session");
  });

  it("lastPrompt : vide sans message", () => {
    expect(lastPrompt([tool("x", "Read")])).toBe("");
  });
});

describe("overviewSummary", () => {
  it("compte les onglets, en cours et en attente", () => {
    expect(overviewSummary([{ state: "idle" }, { state: "running" }, { state: "waiting" }, { state: "running" }])).toBe(
      "4 onglets · 2 en cours · 1 en attente",
    );
    expect(overviewSummary([{ state: "idle" }])).toBe("1 onglet · 0 en cours · 0 en attente");
  });
});

describe("moveTab", () => {
  const tabs = [{ id: 1 }, { id: 2 }, { id: 3 }, { id: 4 }];
  const ids = (t: readonly { id: number }[]) => t.map((x) => x.id);

  it("déplace vers la droite et vers la gauche", () => {
    expect(ids(moveTab(tabs, 1, 2))).toEqual([2, 3, 1, 4]);
    expect(ids(moveTab(tabs, 4, 0))).toEqual([4, 1, 2, 3]);
  });

  it("borne la position ; même tableau si rien ne change", () => {
    expect(ids(moveTab(tabs, 2, 99))).toEqual([1, 3, 4, 2]);
    expect(ids(moveTab(tabs, 2, -5))).toEqual([2, 1, 3, 4]);
    expect(moveTab(tabs, 3, 2)).toBe(tabs);
    expect(moveTab(tabs, 42, 0)).toBe(tabs);
  });
});

describe("dropIndex", () => {
  // Quatre onglets de 100 px : milieux à 50, 150, 250, 350.
  const mids = [50, 150, 250, 350];

  it("sans dépasser un milieu voisin : même place", () => {
    expect(dropIndex(mids, 1, 140)).toBe(1);
    expect(dropIndex(mids, 1, 240)).toBe(1);
  });

  it("au-delà du milieu d'un voisin : sa place", () => {
    expect(dropIndex(mids, 1, 260)).toBe(2);
    expect(dropIndex(mids, 1, 40)).toBe(0);
    expect(dropIndex(mids, 0, 400)).toBe(3);
    expect(dropIndex(mids, 3, 0)).toBe(0);
  });
});
