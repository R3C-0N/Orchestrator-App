// Décision 25 : onglets rouverts au lancement suivant (`src/lib/state/openTabs.ts`) :
// enregistrement (`localStorage`), relecture tolérante, choix entre l'état
// d'un redémarrage J17 et celui de la fermeture, plan de reprise.
import { describe, expect, it } from "vitest";
import type { RestartState } from "../../src/lib/core/bindings/RestartState";
import {
  OPEN_TABS_KEY,
  chooseLaunchRestore,
  loadOpenTabs,
  mayOverwriteKept,
  parseOpenTabs,
  resumesDead,
  saveOpenTabs,
  serializeOpenTabs,
  worthReopening,
} from "../../src/lib/state/openTabs";
import { buildRestartState, planRestore, type RestartTabInput } from "../../src/lib/state/restart";

const A = "11111111-1111-4111-8111-111111111111";
const B = "22222222-2222-4222-8222-222222222222";

function memStorage(init: Record<string, string> = {}) {
  const m = new Map(Object.entries(init));
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
    map: m,
  };
}

const tab = (o: Partial<RestartTabInput> & { id: number }): RestartTabInput => ({
  kind: "conversation",
  session: null,
  cliSessionId: null,
  cwd: null,
  draft: "",
  sent: [],
  ...o,
});

/** Barre : conversation A, onglet d'amélioration, sélecteur vide, conversation B (active). */
function sampleState(): RestartState {
  return buildRestartState(
    [
      tab({ id: 1, session: "k-a", cliSessionId: A, cwd: "C:\\projet-a", draft: "brouillon", sent: ["un", "deux"] }),
      tab({ id: 2, kind: "improve", session: "k-imp", cliSessionId: "imp", cwd: "C:\\clone" }),
      tab({ id: 3 }),
      tab({ id: 4, session: "k-b", cliSessionId: B, cwd: "C:\\projet-b" }),
    ],
    4,
    4,
    "{}",
  );
}

describe("enregistrement et relecture", () => {
  it("aller-retour par le stockage : ordre, onglet actif, saisies ; l'onglet d'amélioration n'est pas gardé", () => {
    const st = memStorage();
    const state = sampleState();
    expect(saveOpenTabs(serializeOpenTabs(state), st)).toBe(true);
    expect(st.map.has(OPEN_TABS_KEY)).toBe(true);
    const back = loadOpenTabs(st)!;
    expect(back).toEqual(state);
    expect(back.tabs.map((t) => t.cli_session_id)).toEqual([A, null, B]);
    expect(back.active).toBe(2);
    expect(back.tabs[0].draft).toBe("brouillon");
    expect(back.tabs[0].sent).toEqual(["un", "deux"]);
  });

  it("illisible, autre version ou stockage absent : null, jamais d'exception", () => {
    expect(parseOpenTabs(null)).toBeNull();
    expect(parseOpenTabs("")).toBeNull();
    expect(parseOpenTabs("{pas du json")).toBeNull();
    expect(parseOpenTabs(JSON.stringify({ v: 2, state: sampleState() }))).toBeNull();
    expect(parseOpenTabs(JSON.stringify({ v: 1, state: { tabs: "x" } }))).toBeNull();
    expect(loadOpenTabs(null)).toBeNull();
    const throwing = {
      getItem: () => {
        throw new Error("refusé");
      },
      setItem: () => {
        throw new Error("plein");
      },
    };
    expect(loadOpenTabs(throwing)).toBeNull();
    expect(saveOpenTabs("{}", throwing)).toBe(false);
    expect(saveOpenTabs("{}", null)).toBe(false);
  });

  it("onglets illisibles écartés, onglet actif suivi ou ramené au premier", () => {
    const json = JSON.stringify({
      v: 1,
      state: {
        tabs: [
          { session: 3, cli_session_id: A, cwd: "C:\\x", draft: "", sent: [] },
          { session: null, cli_session_id: B, cwd: "C:\\y", draft: 7, sent: ["a", 1] },
          { session: "", cli_session_id: "", cwd: "  ", draft: "", sent: [] },
        ],
        active: 1,
        ui: 5,
      },
    });
    const s = parseOpenTabs(json)!;
    expect(s.tabs).toEqual([
      { session: null, cli_session_id: B, cwd: "C:\\y", draft: "", sent: ["a"] },
      { session: null, cli_session_id: null, cwd: null, draft: "", sent: [] },
    ]);
    expect(s.active).toBe(0);
    expect(s.ui).toBe("{}");
    const gone = parseOpenTabs(JSON.stringify({ v: 1, state: { tabs: [{ session: 1 }, sampleState().tabs[0]], active: 0, ui: "{}" } }))!;
    expect(gone.active).toBe(0);
  });
});

describe("choix au lancement", () => {
  const reopen = sampleState();
  const restart: RestartState = { tabs: [{ session: "k-x", cli_session_id: B, cwd: "C:\\b", draft: "", sent: [] }], active: 0, ui: "{}" };
  const empty: RestartState = { tabs: [{ session: null, cli_session_id: null, cwd: null, draft: "", sent: [] }], active: 0, ui: "{}" };

  it("le redémarrage J17 passe avant les onglets de la fermeture, jamais les deux", () => {
    expect(chooseLaunchRestore(false, restart, reopen)).toEqual({ source: "restart", state: restart });
  });

  it("sans redémarrage : onglets de la fermeture", () => {
    expect(chooseLaunchRestore(false, null, reopen)).toEqual({ source: "reopen", state: reopen });
    expect(chooseLaunchRestore(false, { tabs: [], active: 0, ui: "{}" }, reopen).source).toBe("reopen");
  });

  it("page rechargée dans le même processus : barre reconstituée depuis l'état gardé, sans reprise ; jamais le redémarrage une seconde fois", () => {
    expect(chooseLaunchRestore(true, restart, reopen)).toEqual({ source: "reload", state: reopen });
    expect(chooseLaunchRestore(true, restart, null)).toEqual({ source: null, state: null });
    expect(resumesDead("reload")).toBe(false);
    expect(resumesDead("reopen")).toBe(true);
    expect(resumesDead("restart")).toBe(true);
    expect(resumesDead(null)).toBe(false);
  });

  it("l'état gardé n'est réécrit qu'après une restauration complète ou un démarrage vierge", () => {
    // Restauration faite.
    expect(mayOverwriteKept(true, reopen, false)).toBe(true);
    // Rien de gardé qui vaille d'être rouvert : démarrage vierge.
    expect(mayOverwriteKept(false, null, false)).toBe(true);
    expect(mayOverwriteKept(false, empty, false)).toBe(true);
    // Des onglets gardés, mais pas rouverts (échec, mode simulé sans `?reopen`…) : jamais écrasés.
    expect(mayOverwriteKept(false, reopen, false)).toBe(false);
    expect(mayOverwriteKept(true, reopen, true)).toBe(false);
    expect(mayOverwriteKept(false, null, true)).toBe(false);
  });

  it("rien à rouvrir : sélecteurs vides seulement, ou rien de gardé", () => {
    expect(worthReopening(empty)).toBe(false);
    expect(worthReopening(null)).toBe(false);
    expect(chooseLaunchRestore(false, null, empty)).toEqual({ source: null, state: null });
    expect(chooseLaunchRestore(false, null, null)).toEqual({ source: null, state: null });
    // Un dossier sans conversation suffit (sélecteur des sessions du projet).
    expect(worthReopening({ ...empty, tabs: [{ ...empty.tabs[0], cwd: "C:\\p" }] })).toBe(true);
  });
});

describe("plan de reprise après une fermeture normale", () => {
  it("aucune session vivante : chaque conversation reprise par --resume, l'onglet vide garde son sélecteur", () => {
    const plan = planRestore(sampleState(), []);
    expect(plan.tabs.map((t) => t.resume)).toEqual([{ cwd: "C:\\projet-a", sessionId: A }, null, { cwd: "C:\\projet-b", sessionId: B }]);
    expect(plan.tabs[1]).toMatchObject({ live: null, resume: null, cwd: null });
    expect(plan.active).toBe(2);
    expect(plan.extra).toEqual([]);
  });

  it("app plantée, hôte resté en vie : la session vivante est rattachée, jamais reprise une seconde fois", () => {
    const plan = planRestore(sampleState(), [
      { session: "k-b", role: "main", resumed_from: null, running: true },
    ]);
    expect(plan.tabs[2]).toMatchObject({ live: "k-b", resume: null });
    expect(plan.tabs[0].resume).toEqual({ cwd: "C:\\projet-a", sessionId: A });
  });
});
