// J14, étape 0 : commandes d'auto-amélioration simulées (`MockSelfUpdate`),
// conformes au contrat, pour travailler sur l'interface sans le cœur.
// J17 : compilation du cœur, redémarrage, restauration et envoi de `main` simulés.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ImproveStatus } from "../../src/lib/core/bindings/ImproveStatus";
import {
  MOCK_FAIL_DETAIL,
  MOCK_IMPROVE_STEPS,
  MOCK_PUSH_FAIL,
  MockSelfUpdate,
  mockImproveSteps,
  mockSelfUpdateFromUrl,
} from "../../src/lib/core/mock";

afterEach(() => {
  vi.useRealTimers();
});

describe("MockSelfUpdate", () => {
  it("répond neutre : interface embarquée, aucune session à rattacher", async () => {
    const m = new MockSelfUpdate();
    expect(await m.attachSessions()).toEqual([]);
    const info = await m.getUiInfo();
    expect(info.source).toBe("embedded");
    expect(info.active_hash).toBeNull();
    expect(await m.uiReady(null)).toBe(false);
    expect(m.readyCalls).toEqual([null]);
  });

  it("déroule toutes les étapes d'un cycle, jusqu'à la fusion", async () => {
    vi.useFakeTimers();
    const seen: ImproveStatus[] = [];
    const m = new MockSelfUpdate((s) => seen.push(s), 100);
    const first = await m.improveStart("Bandeau plus discret");
    expect(first.step).toBe("preparing");
    expect(first.branch).toMatch(/^auto\/\d{8}-\d{4}-bandeau-plus-discret$/);
    vi.advanceTimersByTime(100 * MOCK_IMPROVE_STEPS.length);
    expect([first, ...seen].map((s) => s.step)).toEqual(MOCK_IMPROVE_STEPS);
    const info = await m.getUiInfo();
    expect(info.source).toBe("disk");
    expect(info.active_hash).toBe(seen.at(-1)?.commit);
    const back = await m.uiRollback();
    expect(back.source).toBe("embedded");
  });

  it("annule un cycle en cours et refuse un clone indisponible", async () => {
    vi.useFakeTimers();
    const seen: ImproveStatus[] = [];
    const m = new MockSelfUpdate((s) => seen.push(s), 100);
    const first = await m.improveStart("x");
    await m.improveCancel(first.id);
    vi.advanceTimersByTime(10_000);
    expect(seen.map((s) => s.step)).toEqual(["cancelled"]);
    m.info.repo = { state: "disabled", reason: "git absent" };
    await expect(m.improveStart("y")).rejects.toMatchObject({ kind: "unsupported" });
  });

  it("relance requise : ni build ni bascule, commit marqué dans UiInfo", async () => {
    vi.useFakeTimers();
    const seen: ImproveStatus[] = [];
    const m = new MockSelfUpdate(() => {}, 100, { outcome: "restart_required" });
    await m.onImproveStatus((s) => seen.push(s));
    await m.improveStart("cœur");
    vi.advanceTimersByTime(1000);
    expect(seen.map((s) => s.step)).toEqual(mockImproveSteps("restart_required").slice(1));
    const info = await m.getUiInfo();
    expect(info.restart_required).toBe(seen.at(-1)?.commit);
    expect(info.source).toBe("embedded");
  });

  it("échec avec détail ; retour arrière émis comme `rolled_back`", async () => {
    vi.useFakeTimers();
    const seen: ImproveStatus[] = [];
    const m = new MockSelfUpdate((s) => seen.push(s), 100, { outcome: "failed" });
    await m.improveStart("x");
    vi.advanceTimersByTime(1000);
    expect(seen.at(-1)).toMatchObject({ step: "failed", detail: MOCK_FAIL_DETAIL });
    await m.uiRollback();
    expect(seen.at(-1)?.step).toBe("rolled_back");
  });

  it("dépôt désactivé : la raison remonte ; options lues dans l'URL", async () => {
    const o = mockSelfUpdateFromUrl("?mock=demo&improve=restart&repo=disabled&attach=12&step=50");
    expect(o.outcome).toBe("restart_required");
    expect(o.stepMs).toBe(50);
    expect(o.live?.map((r) => r.role)).toEqual(["main", "improve"]);
    const m = new MockSelfUpdate(() => {}, 100, o);
    await expect(m.improveStart("y")).rejects.toMatchObject({ kind: "unsupported", message: expect.stringContaining("git") });
    const live = await m.attachSessions(() => {});
    expect(live[0].events[0].kind).toBe("starting");
    expect(live[0].events.every((e, i) => e.seq === i)).toBe(true);
    expect(mockSelfUpdateFromUrl("?mock=demo")).toEqual({});
  });
});

describe("textes de l'amélioration (state/improve.ts, ex-bandeau)", () => {
  it("demande sur plusieurs lignes : une seule ligne, tronquée", async () => {
    const { oneLine } = await import("../../src/lib/state/improve");
    expect(oneLine("Bandeau\n  plus\r\ndiscret\t")).toBe("Bandeau plus discret");
    expect(oneLine("x".repeat(300), 10)).toBe(`${"x".repeat(9)}…`);
  });

  it("envoi : rien pour les autres utilisateurs ; « poussé » ou « envoi échoué » pour le propriétaire", async () => {
    const { pushText, bannerText } = await import("../../src/lib/state/improve");
    const base: ImproveStatus = {
      id: "i",
      branch: "auto/20261117-1200-x",
      request: "x",
      step: "merged",
      session: null,
      commit: "abc1234",
      detail: null,
      push: null,
      t: 1,
      attempt: 0,
      max_attempts: 3,
      turn: 0,
      waiting: null,
    };
    expect(pushText(base)).toBeNull();
    expect(pushText({ ...base, push: { state: "pushing", branch: base.branch } })).toContain("envoi sur GitHub");
    expect(pushText({ ...base, push: { state: "pushed", branch: base.branch, main: null } })).toBe(
      "poussé sur GitHub : auto/20261117-1200-x",
    );
    const failed = pushText({ ...base, push: { state: "failed", branch: base.branch, reason: "délai dépassé" } });
    expect(failed).toContain("fusionné localement, envoi échoué : délai dépassé");
    // Le texte principal ne change pas.
    expect(bannerText({ ...base, push: { state: "pushed", branch: base.branch, main: null } }, null)).toBe(bannerText(base, null));
  });

  it("envoi simulé : désactivé par défaut, sinon « en cours » puis son issue après la fusion", async () => {
    vi.useFakeTimers();
    const off = new MockSelfUpdate(() => {}, 100);
    expect((await off.getUiInfo()).push).toEqual({ state: "off" });
    const seenOff: ImproveStatus[] = [];
    await off.onImproveStatus((s) => seenOff.push(s));
    await off.improveStart("x");
    vi.advanceTimersByTime(2000);
    expect(seenOff.every((s) => s.push === null)).toBe(true);

    for (const outcome of ["pushed", "failed"] as const) {
      const o = mockSelfUpdateFromUrl(`?push=${outcome}`);
      expect(o.push).toBe(outcome);
      const m = new MockSelfUpdate(() => {}, 100, o);
      expect((await m.getUiInfo()).push.state).toBe("enabled");
      const seen: ImproveStatus[] = [];
      await m.onImproveStatus((s) => seen.push(s));
      const first = await m.improveStart("y");
      vi.advanceTimersByTime(2000);
      const last = seen.at(-1)!;
      expect(last.step).toBe("merged");
      expect(seen.at(-2)?.push).toEqual({ state: "pushing", branch: first.branch });
      expect(last.push).toEqual(
        outcome === "pushed"
          ? { state: "pushed", branch: first.branch, main: null }
          : { state: "failed", branch: first.branch, reason: MOCK_PUSH_FAIL },
      );
    }
  });

  it("attachFail : les n premiers rattachements échouent", async () => {
    const m = new MockSelfUpdate(() => {}, 300, mockSelfUpdateFromUrl("?attachFail=2"));
    await expect(m.attachSessions()).rejects.toMatchObject({ kind: "internal" });
    await expect(m.attachSessions()).rejects.toMatchObject({ kind: "internal" });
    expect(await m.attachSessions()).toEqual([]);
  });
});

describe("J17 : compilation du cœur et redémarrage simulés", () => {
  const state = {
    tabs: [{ session: "mock-1", cli_session_id: "s1", cwd: "C:\projet", draft: "d", sent: [] }],
    active: 0,
    ui: "{}",
  };

  it("scénarios lus dans l'URL ; `restored=demo` donne les sessions vivantes de ses onglets", async () => {
    const { mockRestored } = await import("../../src/lib/core/mock");
    const o = mockSelfUpdateFromUrl("?mock=demo&core=ready_fallback&coreMs=50&force=10&restored=demo&main=rejected&host=stopped");
    expect(o).toMatchObject({ core: "ready_fallback", coreBuildMs: 50, forceAfterMs: 10, mainPush: "rejected", host: "stopped" });
    expect(o.restored).toEqual(mockRestored("demo"));
    // `mock-1` (animée par `MockCore`) en dernier : c'est elle que l'app affiche d'abord.
    expect(o.live?.map((r) => r.session)).toEqual(["mock-2", "mock-3", "mock-1"]);
    expect(o.live?.every((r) => r.events.every((e) => e.session === r.session))).toBe(true);
    expect(mockSelfUpdateFromUrl(`?restored=${encodeURIComponent(JSON.stringify(state))}`).restored).toEqual(state);
    expect(mockSelfUpdateFromUrl("?restored=%7Bpas").restored).toBeUndefined();
    expect(mockSelfUpdateFromUrl("?core=autre").core).toBeUndefined();
  });

  it("compilation, puis « Redémarrer » : `prepare_restart` exigé, puis `installing` et relance", async () => {
    vi.useFakeTimers();
    const m = new MockSelfUpdate(() => {}, 100, { core: "building", coreBuildMs: 1000 });
    const relaunched: unknown[] = [];
    m.onRestart = (s) => relaunched.push(s);
    expect((await m.getUiInfo()).core_update.state).toBe("building");
    await expect(m.restartNow(false)).rejects.toMatchObject({ kind: "invalid_state" });
    vi.advanceTimersByTime(1000);
    expect((await m.getUiInfo()).core_update).toMatchObject({ state: "ready", reattach: true });
    await expect(m.restartNow(false)).rejects.toMatchObject({ message: expect.stringContaining("prepare_restart") });
    await m.prepareRestart(state);
    expect(await m.restartNow(false)).toMatchObject({ state: "installing" });
    vi.advanceTimersByTime(500);
    expect(relaunched).toEqual([state]);
    expect(m.calls.map((c) => c.cmd)).toEqual(["restart_now", "restart_now", "prepare_restart", "restart_now"]);
  });

  it("hôte modifié : attente du repos, forçage refusé avant le délai, accepté après", async () => {
    vi.useFakeTimers();
    const m = new MockSelfUpdate(() => {}, 100, { core: "ready_fallback", forceAfterMs: 5000 });
    await m.prepareRestart(state);
    const w = await m.restartNow(false);
    expect(w).toMatchObject({ state: "waiting_idle", force_after_ms: 5000 });
    expect(await m.restartNow(false)).toMatchObject({ state: "waiting_idle" });
    await expect(m.restartNow(true)).rejects.toMatchObject({ kind: "invalid_state" });
    vi.advanceTimersByTime(5000);
    expect(await m.restartNow(true)).toMatchObject({ state: "installing" });
  });

  it("échec : « Réessayer » relance une compilation ; refusé hors échec", async () => {
    vi.useFakeTimers();
    const { MOCK_CORE_FAIL } = await import("../../src/lib/core/mock");
    const m = new MockSelfUpdate(() => {}, 100, { core: "failed", coreBuildMs: 200 });
    expect((await m.getUiInfo()).core_update).toMatchObject({ state: "failed", reason: MOCK_CORE_FAIL });
    expect(await m.coreBuildRetry()).toMatchObject({ state: "building" });
    await expect(m.coreBuildRetry()).rejects.toMatchObject({ kind: "invalid_state" });
    vi.advanceTimersByTime(200);
    expect((await m.getUiInfo()).core_update.state).toBe("ready");
  });

  it("`prepare_restart` : plafond de 1 Mo et onglet actif vérifiés", async () => {
    const m = new MockSelfUpdate();
    await expect(m.prepareRestart({ ...state, ui: "x".repeat(1_000_001) })).rejects.toMatchObject({ kind: "invalid_argument" });
    await expect(m.prepareRestart({ ...state, active: 3 })).rejects.toMatchObject({ kind: "invalid_argument" });
    await m.prepareRestart(state);
    expect(m.restartState).toEqual(state);
  });

  it("relance requise : le cœur est compilé en arrière-plan, puis prêt", async () => {
    vi.useFakeTimers();
    const m = new MockSelfUpdate(() => {}, 100, { outcome: "restart_required", coreBuildMs: 5000 });
    await m.improveStart("cœur");
    vi.advanceTimersByTime(1000);
    const info = await m.getUiInfo();
    expect(info.restart_required).not.toBeNull();
    expect(info.core_update).toMatchObject({ state: "building", commit: info.restart_required });
    vi.advanceTimersByTime(5000);
    expect((await m.getUiInfo()).core_update).toMatchObject({ state: "ready", reattach: true });
  });

  it("envoi de `main` après la branche (`main=`)", async () => {
    vi.useFakeTimers();
    for (const [main, expected] of [
      ["pushed", { state: "pushed" }],
      ["rejected", { state: "rejected", reason: "main distant a divergé" }],
      ["failed", { state: "failed", reason: MOCK_PUSH_FAIL }],
    ] as const) {
      const m = new MockSelfUpdate(() => {}, 100, mockSelfUpdateFromUrl(`?push=pushed&main=${main}`));
      const seen: ImproveStatus[] = [];
      await m.onImproveStatus((s) => seen.push(s));
      await m.improveStart("y");
      vi.advanceTimersByTime(2000);
      const p = seen.at(-1)!.push;
      expect(p?.state).toBe("pushed");
      expect(p && p.state === "pushed" ? p.main : null).toMatchObject(expected);
    }
  });
});
