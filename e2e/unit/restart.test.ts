// J17, étape E : modèle du redémarrage pour mise à jour du cœur
// (`src/lib/state/restart.ts`) : libellés, construction et bornage de
// `RestartState`, plan de restauration, bandeaux de l'hôte ; ligne de
// l'envoi de `main` (`state/improve.ts`).
import { describe, expect, it } from "vitest";
import type { ImproveStatus } from "../../src/lib/core/bindings/ImproveStatus";
import type { RestartState } from "../../src/lib/core/bindings/RestartState";
import type { SessionResync } from "../../src/lib/core/bindings/SessionResync";
import { mainPushLine, mainPushText, pushText } from "../../src/lib/state/improve";
import {
  FORCE_LABEL,
  RESTART_IDLE_LABEL,
  RESTART_LABEL,
  RETRY_LABEL,
  CORE_IDLE_SLOW_POLL_MS,
  CORE_POLL_MS,
  buildRestartState,
  corePollDelay,
  coreStalledView,
  cutCodePoints,
  hostResumeTargets,
  capRestartState,
  coreUpdateView,
  forceOf,
  formatDuration,
  hostBanner,
  hostNoticeKind,
  hostStateBanner,
  isBusy,
  isHostNotice,
  isSendUncertain,
  sendUncertainText,
  SEND_UNCERTAIN,
  jsonBytes,
  needsClock,
  parseRestartUi,
  planRestore,
  restartUiJson,
  shouldPollCore,
  type RestartTabInput,
} from "../../src/lib/state/restart";

const T = 1_800_000_000_000;

describe("libellés de la compilation du cœur", () => {
  it("durées", () => {
    expect(formatDuration(0)).toBe("0 s");
    expect(formatDuration(8_400)).toBe("8 s");
    expect(formatDuration(125_000)).toBe("2 min 05 s");
    expect(formatDuration(3_780_000)).toBe("1 h 03 min");
    expect(formatDuration(-5)).toBe("0 s");
  });

  it("au repos : rien ; compilation : indicateur avec durée, sans bouton", () => {
    expect(coreUpdateView({ state: "idle" }, T)).toBeNull();
    expect(coreUpdateView(null, T)).toBeNull();
    const v = coreUpdateView({ state: "building", commit: "abcdef1234", since: T - 65_000 }, T)!;
    expect(v.text).toBe("⟳ Compilation du cœur… 1 min 05 s");
    expect(v.action).toBeNull();
    expect(v.tone).toBe("run");
  });

  it("prête : « Redémarrer » (rattachement) ou « Redémarrer au repos » (hôte modifié)", () => {
    const a = coreUpdateView({ state: "ready", commit: "abcdef1234", reattach: true }, T)!;
    expect(a.text).toContain("abcdef1");
    expect(a.action).toEqual({ kind: "restart", label: RESTART_LABEL });
    const b = coreUpdateView({ state: "ready", commit: "abcdef1234", reattach: false }, T)!;
    expect(b.action).toEqual({ kind: "restart_idle", label: RESTART_IDLE_LABEL });
    expect(b.title).toContain("--resume");
  });

  it("attente du repos : nombre de sessions, forçage seulement après le délai", () => {
    const s = { state: "waiting_idle" as const, commit: "c", since: T - 60_000, force_after_ms: 600_000 };
    const early = coreUpdateView(s, T, 2)!;
    expect(early.text).toContain("en attente du repos de 2 sessions");
    expect(early.text).toContain("1 min 00 s");
    expect(early.action).toBeNull();
    expect(early.title).toContain("9 min 00 s");
    expect(coreUpdateView(s, T, 1)!.text).toContain("1 session ·");
    expect(coreUpdateView(s, T, 0)!.text).toContain("du repos des sessions");
    const late = coreUpdateView(s, T - 60_000 + 600_000, 1)!;
    expect(late.action).toEqual({ kind: "force", label: FORCE_LABEL });
    expect(FORCE_LABEL).toBe("Redémarrer quand même (les tours en cours seront perdus)");
  });

  it("installation, échec avec raison et « Réessayer »", () => {
    expect(coreUpdateView({ state: "installing", commit: "abcdef1234" }, T)!.action).toBeNull();
    const f = coreUpdateView({ state: "failed", commit: "c", reason: "cargo : erreur" }, T)!;
    expect(f.text).toBe("✗ Compilation du cœur en échec : cargo : erreur");
    expect(f.action).toEqual({ kind: "retry", label: RETRY_LABEL });
    expect(f.tone).toBe("err");
  });

  it("relecture, horloge, `force` de `restart_now`", () => {
    expect(shouldPollCore({ state: "building", commit: "c", since: 0 }, null)).toBe(true);
    expect(shouldPollCore({ state: "waiting_idle", commit: "c", since: 0, force_after_ms: 1 }, null)).toBe(true);
    expect(shouldPollCore({ state: "installing", commit: "c" }, null)).toBe(true);
    expect(shouldPollCore({ state: "ready", commit: "c", reattach: true }, "c")).toBe(false);
    expect(shouldPollCore({ state: "failed", commit: "c", reason: "x" }, "c")).toBe(false);
    expect(shouldPollCore({ state: "idle" }, null)).toBe(false);
    expect(shouldPollCore({ state: "idle" }, "c")).toBe(true);
    expect(needsClock({ state: "building", commit: "c", since: 0 })).toBe(true);
    expect(needsClock({ state: "ready", commit: "c", reattach: true })).toBe(false);
    expect([forceOf("restart"), forceOf("restart_idle"), forceOf("force"), forceOf("retry")]).toEqual([
      false,
      false,
      true,
      null,
    ]);
  });

  it("repos d'une session : tour, question ou agent en cours", () => {
    expect(isBusy({ status: "Idle", questions: [], agents: [] })).toBe(false);
    expect(isBusy({ status: "Exited", questions: [], agents: [{ status: "Completed" }] })).toBe(false);
    expect(isBusy({ status: "Streaming", questions: [], agents: [] })).toBe(true);
    expect(isBusy({ status: "Idle", questions: [{}], agents: [] })).toBe(true);
    expect(isBusy({ status: "Idle", questions: [], agents: [{ status: "Running" }] })).toBe(true);
  });
});

const tab = (over: Partial<RestartTabInput> & { id: number }): RestartTabInput => ({
  kind: "conversation",
  session: `k${over.id}`,
  cliSessionId: `cli-${over.id}`,
  cwd: `C:\\p${over.id}`,
  draft: "",
  sent: [],
  ...over,
});

describe("construction de RestartState", () => {
  it("ordre de la barre, sans l'onglet d'amélioration ; onglet actif ; sélecteur gardé", () => {
    const st = buildRestartState(
      [
        tab({ id: 3, draft: "trois" }),
        tab({ id: 0, sent: ["a", "b"] }),
        tab({ id: 7, kind: "improve", session: "improve-1" }),
        tab({ id: 4, session: null, cliSessionId: null, cwd: "  " }),
      ],
      0,
      null,
      "{}",
    );
    expect(st.tabs.map((t) => t.session)).toEqual(["k3", "k0", null]);
    expect(st.tabs[0]).toEqual({ session: "k3", cli_session_id: "cli-3", cwd: "C:\\p3", draft: "trois", sent: [] });
    expect(st.tabs[1].sent).toEqual(["a", "b"]);
    expect(st.tabs[2].cwd).toBeNull();
    expect(st.active).toBe(1);
    expect(st.ui).toBe("{}");
  });

  it("onglet d'amélioration actif : la dernière conversation affichée, sinon la première", () => {
    const tabs = [tab({ id: 1 }), tab({ id: 2 }), tab({ id: 9, kind: "improve" })];
    expect(buildRestartState(tabs, 9, 2, "{}").active).toBe(1);
    expect(buildRestartState(tabs, 9, null, "{}").active).toBe(0);
    expect(buildRestartState([tab({ id: 9, kind: "improve" })], 9, null, "{}")).toMatchObject({ tabs: [], active: 0 });
  });

  it("historique ↑↓ limité à 500 envois par onglet", () => {
    const sent = Array.from({ length: 600 }, (_, i) => `m${i}`);
    const st = buildRestartState([tab({ id: 1, sent })], 1, null, "{}");
    expect(st.tabs[0].sent).toHaveLength(500);
    expect(st.tabs[0].sent[0]).toBe("m100");
  });

  it("plafond de 1 Mo : envois les plus anciens d'abord, puis `ui`, puis les saisies ; ordre et sessions gardés", () => {
    const big = "é".repeat(90_000); // 180 000 octets en UTF-8
    const tabs = [
      tab({ id: 1, draft: "court", sent: [big, big, big, "récent"] }),
      tab({ id: 2, draft: "x".repeat(150_000), sent: [big, big, big] }),
    ];
    const st = buildRestartState(tabs, 2, null, JSON.stringify({ v: 1, pad: "u".repeat(50_000) }));
    expect(jsonBytes(st)).toBeLessThanOrEqual(1_000_000);
    expect(st.tabs.map((t) => t.session)).toEqual(["k1", "k2"]);
    expect(st.active).toBe(1);
    // Saisie coupée à 100 000 caractères ; l'envoi le plus récent survit.
    expect(st.tabs[1].draft).toHaveLength(100_000);
    expect(st.tabs[0].sent.at(-1)).toBe("récent");
    expect(st.tabs[0].draft).toBe("court");
  });

  it("plafond : `ui` puis les saisies sacrifiés quand les envois ne suffisent pas", () => {
    const st: RestartState = {
      tabs: [
        { session: "a", cli_session_id: null, cwd: null, draft: "d".repeat(900), sent: [] },
        { session: "b", cli_session_id: null, cwd: null, draft: "e".repeat(300), sent: [] },
      ],
      active: 0,
      ui: "u".repeat(500),
    };
    const capped = capRestartState(st, { bytes: 1000, entry: 100_000 });
    expect(jsonBytes(capped)).toBeLessThanOrEqual(1000);
    expect(capped.ui).toBe("{}");
    expect(capped.tabs.map((t) => t.session)).toEqual(["a", "b"]);
    expect(capped.tabs[0].draft.length).toBeLessThan(900);
  });

  it("état d'interface opaque : aller-retour, valeurs illisibles ignorées", () => {
    const json = restartUiJson({
      verbose: true,
      agentsDoneOpen: true,
      agentsWaitingOpen: false,
      agentsRunningOpen: true,
      agentsOpen: ["t1"],
      improveDismissed: "imp-2",
    });
    expect(parseRestartUi(json)).toEqual({
      v: 1,
      verbose: true,
      agentsDoneOpen: true,
      agentsWaitingOpen: false,
      agentsRunningOpen: true,
      agentsOpen: ["t1"],
      improveDismissed: "imp-2",
    });
    expect(parseRestartUi("{}")).toBeNull();
    expect(parseRestartUi("pas du json")).toBeNull();
    expect(parseRestartUi(null)).toBeNull();
    expect(parseRestartUi('{"v":1,"agentsOpen":[1,"a"],"verbose":"oui"}')).toMatchObject({ agentsOpen: ["a"], verbose: false });
  });
});

const live = (session: string, over: Partial<SessionResync> = {}) => ({
  session,
  role: "main" as const,
  resumed_from: null,
  running: true,
  ...over,
});

describe("restauration (`LaunchInfo.restored`)", () => {
  const restored: RestartState = {
    tabs: [
      { session: "k2", cli_session_id: "s2", cwd: "C:\\b", draft: "B", sent: ["b1"] },
      { session: "k1", cli_session_id: "s1", cwd: "C:\\a", draft: "A", sent: [] },
      { session: "k9", cli_session_id: "s9", cwd: "C:\\c", draft: "C", sent: ["c1", "c2"] },
      { session: null, cli_session_id: null, cwd: "C:\\d", draft: "D", sent: [] },
      { session: "k8", cli_session_id: null, cwd: null, draft: "", sent: [] },
    ],
    active: 2,
    ui: "{}",
  };

  it("rattachement par clé, reprise du nouvel hôte par `session_id`, `--resume` sinon, sélecteur en dernier recours", () => {
    const plan = planRestore(restored, [
      live("k1"),
      live("k2"),
      // Repli (hôte modifié) : nouvelle clé, même conversation reprise par `--resume`.
      live("n3", { resumed_from: "s9" }),
      live("k5"),
      live("imp", { role: "improve" }),
      live("k6", { running: false }),
    ]);
    expect(plan.tabs.map((t) => t.live)).toEqual(["k2", "k1", "n3", null, null]);
    expect(plan.tabs.map((t) => t.draft)).toEqual(["B", "A", "C", "D", ""]);
    expect(plan.tabs[2].sent).toEqual(["c1", "c2"]);
    expect(plan.tabs[3]).toMatchObject({ live: null, resume: null, cwd: "C:\\d" });
    expect(plan.tabs[4]).toMatchObject({ live: null, resume: null, cwd: null });
    expect(plan.active).toBe(2);
    // Sessions vivantes absentes de l'état : à la fin (pas l'amélioration, pas une session sortie).
    expect(plan.extra).toEqual(["k5"]);
  });

  it("session sortie rendue par l'hôte (`running: false`) : jamais rattachée, reprise par `--resume`", () => {
    const plan = planRestore(restored, [live("k2", { running: false }), live("k1")]);
    expect(plan.tabs[0]).toMatchObject({ live: null, resume: { cwd: "C:\\b", sessionId: "s2" } });
    expect(plan.tabs[1].live).toBe("k1");
    expect(plan.extra).toEqual([]);
  });

  it("session absente de l'hôte : reprise `--resume` par l'interface", () => {
    const plan = planRestore(restored, []);
    expect(plan.tabs[0].resume).toEqual({ cwd: "C:\\b", sessionId: "s2" });
    expect(plan.tabs[2].resume).toEqual({ cwd: "C:\\c", sessionId: "s9" });
    expect(plan.extra).toEqual([]);
  });

  it("une session vivante ne sert qu'à un onglet ; onglet actif borné", () => {
    const dup: RestartState = {
      tabs: [
        { session: "k1", cli_session_id: "s1", cwd: "C:\\a", draft: "", sent: [] },
        { session: "k1", cli_session_id: "s1", cwd: "C:\\a", draft: "", sent: [] },
      ],
      active: 9,
      ui: "",
    };
    const plan = planRestore(dup, [live("k1")]);
    expect(plan.tabs.map((t) => t.live)).toEqual(["k1", null]);
    expect(plan.tabs[1].resume).toEqual({ cwd: "C:\\a", sessionId: "s1" });
    expect(plan.active).toBe(1);
    expect(planRestore({ ...dup, active: -3 }, []).active).toBe(0);
  });
});

describe("bandeaux de l'hôte", () => {
  it("codes attendus du cœur et textes", () => {
    expect(isHostNotice("host.stopped")).toBe(true);
    expect(isHostNotice("host.incompatible")).toBe(true);
    expect(isHostNotice("improve.merged")).toBe(false);
    expect(hostBanner("stopped").text).toContain("Hôte des sessions arrêté");
    expect(hostBanner("incompatible", "proto 2 ≠ 1").text).toContain("incompatible (proto 2 ≠ 1)");
  });

  it("J17, étape F : host.unavailable et genres de bandeau", () => {
    expect(isHostNotice("host.unavailable")).toBe(true);
    expect(hostNoticeKind("host.stopped")).toBe("stopped");
    expect(hostNoticeKind("host.incompatible")).toBe("incompatible");
    expect(hostNoticeKind("host.unavailable")).toBe("unavailable");
    expect(hostNoticeKind("send")).toBeNull();
    expect(hostBanner("unavailable", "pipe absent").text).toContain("injoignable (pipe absent)");
    expect(hostBanner("unavailable", "image", true).text).toContain("non reconnu (image)");
    expect(hostBanner("replaced").text).toContain("autre fenêtre");
  });

  it("J17, étape F : bandeau tiré de UiInfo.host, même sans session", () => {
    expect(hostStateBanner(null)).toBeNull();
    expect(hostStateBanner(undefined)).toBeNull();
    expect(hostStateBanner({ state: "connecting" })).toBeNull();
    expect(hostStateBanner({ state: "connected", pid: 12 })).toBeNull();
    const lost = hostStateBanner({ state: "lost", reason: "pipe coupé" })!;
    expect(lost.kind).toBe("stopped");
    expect(lost.text).toContain("arrêté (pipe coupé)");
    const inc = hostStateBanner({ state: "incompatible", pid: 3, proto: 2, reason: null })!;
    expect(inc.kind).toBe("incompatible");
    expect(inc.text).toContain("protocole 2");
    expect(hostStateBanner({ state: "replaced" })!.kind).toBe("replaced");
    const un = hostStateBanner({ state: "unavailable", reason: "délai", refused: false })!;
    expect(un.kind).toBe("unavailable");
    expect(un.key).toBe("info:unavailable:délai");
    expect(hostStateBanner({ state: "unavailable", reason: "x", refused: true })!.text).toContain("non reconnu");
  });
});

describe("envoi incertain (J17, étape F)", () => {
  it("reconnaît l'erreur Io au texte exact du cœur", () => {
    expect(isSendUncertain({ kind: "io", message: SEND_UNCERTAIN })).toBe(true);
    expect(isSendUncertain({ kind: "io", message: "autre" })).toBe(false);
    expect(isSendUncertain({ kind: "timeout", message: SEND_UNCERTAIN })).toBe(false);
    expect(isSendUncertain(null)).toBe(false);
    expect(isSendUncertain("envoi incertain")).toBe(false);
    expect(sendUncertainText("message")).toContain("ce message");
    expect(sendUncertainText("réponse")).toContain("cette réponse");
  });
});

describe("envoi de `main` (ligne du fil)", () => {
  const base: ImproveStatus = {
    id: "i",
    branch: "auto/20261120-1200-x",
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
  const pushed = (main: NonNullable<Extract<ImproveStatus["push"], { state: "pushed" }>>["main"]): ImproveStatus => ({
    ...base,
    push: { state: "pushed", branch: base.branch, main },
  });

  it("poussé, refusé avec la raison, échec ; rien sans issue", () => {
    expect(mainPushText(base)).toBeNull();
    expect(mainPushText(pushed(null))).toBeNull();
    expect(mainPushText({ ...base, push: { state: "pushing", branch: base.branch } })).toBeNull();
    expect(mainPushText(pushed({ state: "pushed", commit: "0123456789abcdef" }))).toBe("main poussé sur GitHub : 0123456");
    const rej = mainPushText(pushed({ state: "rejected", reason: "main distant a divergé" }))!;
    expect(rej).toContain("main non poussé : main distant a divergé");
    expect(rej).toContain(base.branch);
    expect(mainPushText(pushed({ state: "failed", reason: "réseau" }))).toContain("main : envoi échoué : réseau");
    // La ligne de la branche ne change pas.
    expect(pushText(pushed({ state: "pushed", commit: "c" }))).toBe(`poussé sur GitHub : ${base.branch}`);
  });

  it("une seule ligne par issue", () => {
    const s = pushed({ state: "pushed", commit: "0123456789" });
    const l = mainPushLine(s, null);
    expect(l).not.toBeNull();
    expect(mainPushLine(s, l)).toBeNull();
  });
});

const LONE = /[�-�](?![�-�])|(?<![�-�])[�-�]/;

describe("coupe sur une frontière de point de code", () => {
  it("emoji à la frontière : jamais de surrogate isolé", () => {
    expect(cutCodePoints("ab😀cd", 3)).toBe("ab");
    expect(cutCodePoints("ab😀cd", 4)).toBe("ab😀");
    expect(cutCodePoints("abc", 9)).toBe("abc");
    // Saisie et envoi coupés au plafond par caractère, au milieu d'un emoji.
    const s = "x".repeat(9) + "😀" + "y";
    const st = capRestartState(
      { tabs: [{ session: "a", cli_session_id: null, cwd: null, draft: s, sent: [s] }], active: 0, ui: "{}" },
      { bytes: 1_000_000, entry: 10 },
    );
    expect(st.tabs[0].draft).toBe("x".repeat(9));
    expect(st.tabs[0].sent[0]).toBe("x".repeat(9));
    expect(LONE.test(JSON.stringify(st.tabs[0]))).toBe(false);
  });

  it("un texte unique de plus de 1 Mo : sous le plafond, sans surrogate isolé", () => {
    const huge = "a" + "😀".repeat(400_000); // ≈ 1,6 Mo en UTF-8
    const st = capRestartState(
      { tabs: [{ session: "a", cli_session_id: "s", cwd: "C:\a", draft: huge, sent: [] }], active: 0, ui: "{}" },
      { bytes: 1_000_000, entry: 2_000_000 },
    );
    expect(jsonBytes(st)).toBeLessThanOrEqual(1_000_000);
    expect(st.tabs[0].draft.length).toBeGreaterThan(100_000);
    expect(LONE.test(st.tabs[0].draft)).toBe(false);
    // Le plafond par défaut aussi : coupé à 100 000 unités, frontière respectée.
    const d = buildRestartState([{ id: 1, kind: "conversation", session: "k", cliSessionId: null, cwd: null, draft: huge, sent: [] }], 1, null, "{}");
    expect(LONE.test(d.tabs[0].draft)).toBe(false);
    expect(jsonBytes(d)).toBeLessThanOrEqual(1_000_000);
  });
});

describe("relecture de core_update", () => {
  const idle = { state: "idle" as const };
  it("relance requise sans compilation : 2 s pendant 60 s, puis 15 s, puis arrêt après 10 min", () => {
    expect(corePollDelay(idle, "c", 0)).toBe(CORE_POLL_MS);
    expect(corePollDelay(idle, "c", 59_999)).toBe(CORE_POLL_MS);
    expect(corePollDelay(idle, "c", 60_000)).toBe(CORE_IDLE_SLOW_POLL_MS);
    expect(corePollDelay(idle, "c", 599_999)).toBe(CORE_IDLE_SLOW_POLL_MS);
    expect(corePollDelay(idle, "c", 600_000)).toBeNull();
    expect(coreStalledView().text).toBe("✗ Compilation du cœur non démarrée, voir le journal");
  });
  it("compilation, attente, installation : 2 s quel que soit le temps passé ; rien au repos", () => {
    expect(corePollDelay({ state: "building", commit: "c", since: 0 }, "c", 9e9)).toBe(CORE_POLL_MS);
    expect(corePollDelay({ state: "waiting_idle", commit: "c", since: 0, force_after_ms: 1 }, null, 9e9)).toBe(CORE_POLL_MS);
    expect(corePollDelay(idle, null, 0)).toBeNull();
    expect(corePollDelay({ state: "ready", commit: "c", reattach: true }, "c", 0)).toBeNull();
  });
});

describe("« Reprendre » après l'arrêt de l'hôte", () => {
  const probe = (over: Partial<Parameters<typeof hostResumeTargets>[0][number]> & { id: number }) => ({
    kind: "conversation" as const,
    sessionId: "s" + over.id,
    cwd: "C:\p",
    status: "Exited",
    stoppedByUser: false,
    resuming: false,
    ...over,
  });
  it("seulement les conversations mortes, sauf arrêt voulu, reprise en cours ou sans session_id", () => {
    const t = hostResumeTargets([
      probe({ id: 1 }),
      probe({ id: 2, status: "Idle" }),
      probe({ id: 3, stoppedByUser: true }),
      probe({ id: 4, resuming: true }),
      probe({ id: 5, sessionId: null }),
      probe({ id: 6, kind: "improve" }),
      probe({ id: 7, cwd: null }),
    ]);
    expect(t).toEqual([{ id: 1, cwd: "C:\p", sessionId: "s1" }]);
  });
});
