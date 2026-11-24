// Tests du magasin de session (plan 1.10, point 5), sur des événements
// écrits à la main conformes au contrat, en attendant `fixtures/ui-events/`.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CoreEvent } from "../../src/lib/core/bindings/CoreEvent";
import type { EventBody } from "../../src/lib/core/bindings/EventBody";
import { EventFactory, MockCore, buildHistory } from "../../src/lib/core/mock";
import { REMOTE_MARK_TEXT, SessionStore } from "../../src/lib/state/session.svelte";
import { REMOTE_KEY, forgetRemote, loadRemoteTable } from "../../src/lib/state/remoteControl";
import { applyHistory, historyCutText } from "../../src/lib/state/sessions.svelte";

function setup() {
  const f = new EventFactory();
  const s = new SessionStore(() => {
    throw new Error("planificateur non attendu");
  });
  const ev = (...bodies: EventBody[]): CoreEvent[] => bodies.map((b) => f.make(b));
  return { f, s, ev };
}

const text = (msg: string, index = 0, thread = "main") => ({ thread, msg, index });

describe("SessionStore", () => {
  it("compte exactement une ligne par Row de l'historique synthétique", () => {
    const { f, s } = setup();
    const { events, stats } = buildHistory(f, 3000);
    s.apply(events);
    expect(stats.rows).toBe(3000);
    // J5 : chaque agent d'arrière-plan qui finit ajoute sa ligne « Agent … finished » (capture 06).
    expect(s.rows.length).toBe(3000 + stats.agents);
    expect(s.gaps).toBe(0);
    expect(s.live).toBeNull();
  });

  it("accumule les text_delta dans la ligne vivante sans remplacer le tableau", () => {
    const { s, ev } = setup();
    s.apply(ev({ kind: "block_start", ...text("m1"), block: { type: "Text" } }));
    const rowsAfterStart = s.rows;
    expect(s.rows).toHaveLength(1);
    s.apply(ev({ kind: "text_delta", ...text("m1"), text: "Bon" }, { kind: "text_delta", ...text("m1"), text: "jour" }));
    expect(s.live?.text).toBe("Bonjour");
    // Même tableau : les deltas ne coûtent pas une copie de `rows`.
    expect(s.rows).toBe(rowsAfterStart);
    const r0 = s.rows[0];
    expect(r0.kind === "assistant" && r0.text).toBe("Bonjour");
  });

  it("block_done fait foi et remplace le texte accumulé", () => {
    const { s, ev } = setup();
    s.apply(
      ev(
        { kind: "block_start", ...text("m1"), block: { type: "Text" } },
        { kind: "text_delta", ...text("m1"), text: "brouillon" },
        { kind: "block_done", ...text("m1"), block: { type: "Text", text: "texte final" } },
      ),
    );
    expect(s.live).toBeNull();
    expect(s.rows).toHaveLength(1);
    expect(s.rows[0]).toMatchObject({ kind: "assistant", text: "texte final", done: true });
  });

  it("applique plusieurs lots reçus dans la même image en une seule fois", () => {
    const f = new EventFactory();
    const frames: Array<() => void> = [];
    const s = new SessionStore((cb) => frames.push(cb));
    let applied = 0;
    s.onApplied = () => applied++;
    s.push([f.make({ kind: "block_start", ...text("m1"), block: { type: "Text" } })]);
    s.push([f.make({ kind: "text_delta", ...text("m1"), text: "a" })]);
    s.push([f.make({ kind: "text_delta", ...text("m1"), text: "b" })]);
    expect(frames).toHaveLength(1);
    expect(s.rows).toHaveLength(0);
    expect(s.pending).toBe(3);
    frames[0]();
    expect(applied).toBe(1);
    expect(s.live?.text).toBe("ab");
  });

  it("rattache tool_result à l'appel et garde une ligne par outil", () => {
    const { s, ev } = setup();
    s.apply(
      ev(
        { kind: "block_start", ...text("m1"), block: { type: "ToolUse", tool_use_id: "tu1", name: "Read" } },
        {
          kind: "block_done",
          ...text("m1"),
          block: { type: "ToolUse", tool_use_id: "tu1", name: "Read", input: { file_path: "a.ts" } },
        },
        { kind: "tool_result", thread: "main", tool_use_id: "tu1", content: [{ type: "Text", text: "ok" }], is_error: false, meta: null },
      ),
    );
    expect(s.rows).toHaveLength(1);
    expect(s.rows[0]).toMatchObject({ kind: "tool", name: "Read", input: { file_path: "a.ts" }, result: { text: "ok", isError: false } });
  });

  it("met à jour l'appel Agent sur une seule ligne et range le sous-agent dans threads", () => {
    const { s, ev } = setup();
    const agent = {
      tool_use_id: "ta",
      task_id: null,
      agent_type: "Explore",
      color: "blue",
      description: "chercher",
      status: "Running" as const,
      background: true,
      started_at: 1,
      ended_at: null,
      last_tool: null,
      tokens: null,
      tool_uses: null,
      summary: null,
    };
    s.apply(
      ev(
        { kind: "block_start", ...text("m1"), block: { type: "ToolUse", tool_use_id: "ta", name: "Agent" } },
        { kind: "agent", ...agent },
        { kind: "block_start", ...text("s1", 0, "ta"), block: { type: "Text" } },
        { kind: "text_delta", ...text("s1", 0, "ta"), text: "sous" },
        { kind: "block_done", ...text("s1", 0, "ta"), block: { type: "Text", text: "sous-agent" } },
        { kind: "agent", ...agent, status: "Completed" },
      ),
    );
    // L'appel reste une seule ligne ; J5 ajoute la ligne de fin de l'agent d'arrière-plan (06).
    expect(s.rows).toHaveLength(2);
    expect(s.rows[0]).toMatchObject({ kind: "agent", agent: { status: "Completed" } });
    expect(s.rows[1]).toMatchObject({ kind: "agentDone", toolUseId: "ta" });
    expect(s.agents).toHaveLength(1);
    expect(s.live).toBeNull();
    expect(s.threads.get("ta")?.[0]).toMatchObject({ kind: "assistant", text: "sous-agent", done: true });
  });

  it("ignore les Replay, affiche les interruptions et fige le bloc ouvert à la fin du tour", () => {
    const { s, ev } = setup();
    s.apply(
      ev(
        { kind: "user_message", thread: "main", uuid: null, text: "salut", origin: "Typed" },
        { kind: "user_message", thread: "main", uuid: "u", text: "salut", origin: "Replay" },
        { kind: "block_start", ...text("m1"), block: { type: "Text" } },
        { kind: "text_delta", ...text("m1"), text: "coupé" },
        { kind: "user_message", thread: "main", uuid: null, text: "[Request interrupted by user]", origin: "Interrupted" },
        {
          kind: "turn_result",
          subtype: "error_during_execution",
          is_error: true,
          terminal_reason: "aborted_streaming",
          duration_ms: 1000,
          cost_usd: 0,
          num_turns: 1,
          context_used: null,
          context_window: null,
          permission_denials: [],
          result: null,
        },
      ),
    );
    expect(s.rows.map((r) => r.kind)).toEqual(["user", "assistant", "interrupted", "turn"]);
    expect(s.rows[1]).toMatchObject({ text: "coupé", done: true });
    expect(s.live).toBeNull();
  });

  it("met les notices Warn en bandeau, Info hors du fil, et signale un trou de seq", () => {
    const { f, s } = setup();
    s.apply([f.make({ kind: "notice", level: "Info", code: "auto_allow", message: "Bash", detail: null })]);
    f.seq += 3;
    s.apply([f.make({ kind: "notice", level: "Warn", code: "unexpected_version", message: "v", detail: null })]);
    expect(s.infos).toHaveLength(1);
    expect(s.banners).toHaveLength(1);
    expect(s.rows).toHaveLength(0);
    expect(s.gaps).toBe(1);
  });

  it("le faux cœur regroupe les événements en lots ≤ 256 avec seq continu", () => {
    const m = new MockCore({ rows: 500 });
    const batches: CoreEvent[][] = [];
    m.start((b) => batches.push(b));
    expect(Math.max(...batches.map((b) => b.length))).toBeLessThanOrEqual(256);
    const all = batches.flat();
    expect(all.every((e, i) => e.seq === i)).toBe(true);
    const s = new SessionStore();
    s.apply(all);
    expect(s.rows.length).toBe(500 + (m.stats?.agents ?? 0));
    expect(s.status).toBe("Idle");
  });

  it("B2 : deux bandeaux identiques ont des id distincts", () => {
    const { s } = setup();
    s.addBanner("Error", "send", "échec");
    s.addBanner("Error", "send", "échec");
    expect(new Set(s.banners.map((b) => b.id)).size).toBe(2);
  });

  it("B3 : un événement qui lève une exception est ignoré sans désaligner les index", () => {
    const { s, ev } = setup();
    const errors: unknown[] = [];
    const orig = console.error;
    console.error = (...a: unknown[]) => errors.push(a);
    try {
      s.apply(
        ev(
          { kind: "block_start", ...text("m1"), block: { type: "ToolUse", tool_use_id: "tu1", name: "Read" } },
          // `content` invalide : l'application de cet événement lève une exception.
          { kind: "tool_result", thread: "main", tool_use_id: "tu1", content: null as never, is_error: false, meta: null },
          { kind: "user_message", thread: "main", uuid: null, text: "après", origin: "Typed" },
          { kind: "tool_result", thread: "main", tool_use_id: "tu1", content: [{ type: "Text", text: "ok" }], is_error: false, meta: null },
        ),
      );
    } finally {
      console.error = orig;
    }
    expect(s.failed).toBe(1);
    expect(errors).toHaveLength(1);
    // Le lot est publié : les lignes créées avant et après l'erreur sont là.
    expect(s.rows.map((r) => r.kind)).toEqual(["tool", "user"]);
    expect(s.byToolUse.get("tu1")).toBe(0);
    expect(s.rows[0]).toMatchObject({ kind: "tool", result: { text: "ok" } });
  });

  it("B3 : un événement agent n'écrase jamais une ligne d'un autre genre", () => {
    const { s, ev } = setup();
    s.apply(ev({ kind: "user_message", thread: "main", uuid: null, text: "u", origin: "Typed" }));
    // Index corrompu volontairement : tu9 pointe sur la ligne utilisateur.
    s.byToolUse.set("tu9", 0);
    s.apply(
      ev({
        kind: "agent",
        tool_use_id: "tu9",
        task_id: null,
        agent_type: "Explore",
        color: null,
        description: "d",
        status: "Running",
        background: true,
        started_at: null,
        ended_at: null,
        last_tool: null,
        tokens: null,
        tool_uses: null,
        summary: null,
      }),
    );
    expect(s.rows[0]).toMatchObject({ kind: "user", text: "u" });
  });

  it("transmet le t de chaque text_delta du lot (latence par delta)", () => {
    const { f, s } = setup();
    let ts: number[] = [];
    s.onApplied = (i) => (ts = i.deltaTs);
    s.apply([
      f.make({ kind: "block_start", ...text("m1"), block: { type: "Text" } }, 1),
      f.make({ kind: "text_delta", ...text("m1"), text: "a" }, 10),
      f.make({ kind: "text_delta", ...text("m1"), text: "b" }, 20),
    ]);
    expect(ts).toEqual([10, 20]);
  });
});

describe("applyHistory : ligne « Début de l'historique omis »", () => {
  const base = {
    session_id: "s",
    lines: 1, used: 1, ignored: 0, unknown: 0, unknown_elements: 0, bad: 0, sidechain: 0,
    truncated: true, subagent_threads: 0, omitted_bytes: 0, clipped: 0,
  };
  const ev = { seq: 0, t: 1, session: "k", kind: "user_message", thread: "main", uuid: null, text: "bonjour", origin: "History" };

  it("historique tronqué : ligne grise dans le fil, avant l'historique (elle défile avec lui)", () => {
    const s = new SessionStore(() => {});
    applyHistory(s, { ...base, omitted_lines: 1200, dropped_events: 0, events: [ev] } as never);
    expect(s.rows.map((r) => r.kind)).toEqual(["plain", "user"]);
    expect(s.rows[0].kind === "plain" && s.rows[0].text).toBe("Début de l'historique omis (1200 lignes)");
  });

  it("événements écartés seulement : compte en événements", () => {
    expect(historyCutText({ omitted_lines: 0, dropped_events: 40 })).toBe("Début de l'historique omis (40 événements)");
  });

  it("historique complet : aucune ligne ajoutée", () => {
    const s = new SessionStore(() => {});
    applyHistory(s, { ...base, omitted_lines: 0, dropped_events: 0, events: [ev] } as never);
    expect(s.rows.map((r) => r.kind)).toEqual(["user"]);
  });
});

// --- J18 : accès mobile ---------------------------------------------------------

describe("SessionStore, accès mobile (J18)", () => {
  /** `localStorage` en mémoire, remplacé à chaque test. */
  let mem: Map<string, string>;
  beforeEach(() => {
    mem = new Map();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => mem.get(k) ?? null,
      setItem: (k: string, v: string) => void mem.set(k, v),
    });
  });
  afterEach(() => vi.unstubAllGlobals());

  const ready = (available?: boolean): EventBody => ({
    kind: "ready",
    version: "2.1.330",
    capabilities: [],
    commands: [],
    agents: [],
    models: [],
    permission_mode: "bypassPermissions",
    ...(available === undefined ? {} : { remote_control_available: available }),
  });
  const init = (id: string): EventBody => ({
    kind: "init",
    session_id: id,
    model: "m",
    permission_mode: "bypassPermissions",
    capabilities: [],
    tools: [],
    mcp_servers: [],
    skills: [],
    slash_commands: [],
    version: null,
  });
  const bridge = (
    state: "connecting" | "ready" | "connected" | "disconnected" | "off" | "failed",
    url: string | null = null,
    id: string | null = null,
    error: string | null = null,
  ): EventBody => ({ kind: "bridge", state, session_url: url, bridge_session_id: id, epoch: id ? 1 : null, error });

  it("lit remote_control_available de ready (absent : inconnu)", () => {
    const { s, ev } = setup();
    expect(s.remoteAvailable).toBeNull();
    s.apply(ev(ready(true)));
    expect(s.remoteAvailable).toBe(true);
    s.apply(ev(ready(false)));
    expect(s.remoteAvailable).toBe(false);
    s.apply(ev(ready()));
    expect(s.remoteAvailable).toBeNull();
  });

  it("suit les transitions du pont et garde le lien connu", () => {
    const { s, ev } = setup();
    expect(s.bridge).toBeNull();
    s.apply(ev(bridge("connecting")));
    expect(s.bridge?.state).toBe("connecting");
    s.apply(ev(bridge("ready", "https://claude.ai/code/session_1", "cse_1")));
    expect(s.bridge).toMatchObject({ state: "ready", sessionUrl: "https://claude.ai/code/session_1", bridgeSessionId: "cse_1" });
    s.apply(ev(bridge("connected")));
    expect(s.bridge).toMatchObject({ state: "connected", sessionUrl: "https://claude.ai/code/session_1", bridgeSessionId: "cse_1" });
    s.apply(ev(bridge("disconnected")));
    expect(s.bridge).toMatchObject({ state: "disconnected", bridgeSessionId: "cse_1" });
    s.apply(ev(bridge("off")));
    expect(s.bridge).toMatchObject({ state: "off", sessionUrl: null, bridgeSessionId: null });
    s.apply(ev(bridge("failed", null, null, "Remote Control cannot be enabled from inside a remote session")));
    expect(s.bridge?.state).toBe("failed");
    expect(s.bridge?.error).toMatch(/remote session/);
    // Aucun événement du pont ne touche au fil.
    expect(s.rows).toHaveLength(0);
  });

  it("noteBridgeInfo complète le pont avant l'événement bridge", () => {
    const { s } = setup();
    s.noteBridgeInfo({ session_url: "https://claude.ai/code/session_2", bridge_session_id: "cse_2", bridge_epoch: 1 });
    expect(s.bridge).toMatchObject({ state: "connecting", sessionUrl: "https://claude.ai/code/session_2", bridgeSessionId: "cse_2" });
    // Réponse vide (coupure) : rien.
    const before = s.bridge;
    s.noteBridgeInfo({ session_url: null, bridge_session_id: null, bridge_epoch: null });
    expect(s.bridge).toBe(before);
  });

  it("table de reconnexion : écrite quand session_id arrive après l'activation, effacée à off", () => {
    const { s, ev } = setup();
    s.remoteName = "app · titre";
    s.remoteWanted = true; // activé dans cet onglet
    s.apply(ev(bridge("ready", "https://claude.ai/code/session_3", "cse_3")));
    // `session_id` encore inconnu (pas de tour) : rien d'écrit.
    expect(mem.get(REMOTE_KEY)).toBeUndefined();
    s.apply(ev(init("sess-3")));
    expect(loadRemoteTable()["sess-3"]).toMatchObject({ bridgeSessionId: "cse_3", name: "app · titre" });
    // Processus perdu : l'entrée reste (reconnexion à la reprise).
    s.apply(ev(bridge("disconnected")));
    expect(loadRemoteTable()["sess-3"]).toBeDefined();
    s.apply(ev(bridge("off")));
    expect(loadRemoteTable()["sess-3"]).toBeUndefined();
  });

  it("conversation reprise : session_id de la reprise avant init ; nom de l'entrée gardée au rejeu", () => {
    mem.set(REMOTE_KEY, JSON.stringify({ "sess-4": { bridgeSessionId: "cse_old", name: "app · gardé", at: Date.now() } }));
    const { s, ev } = setup();
    s.resumedFrom = "sess-4";
    expect(s.cliSessionId).toBe("sess-4");
    s.apply(ev(bridge("ready", "https://claude.ai/code/session_4", "cse_old")));
    expect(loadRemoteTable()["sess-4"]).toMatchObject({ bridgeSessionId: "cse_old", name: "app · gardé" });
  });

  it("stockage en erreur : le pont suit quand même, sans exception", () => {
    vi.stubGlobal("localStorage", {
      getItem: () => {
        throw new Error("refusé");
      },
      setItem: () => {
        throw new Error("refusé");
      },
    });
    const { s, ev } = setup();
    s.remoteName = "x · y";
    s.apply(ev(init("sess-5"), bridge("ready", "https://claude.ai/code/session_5", "cse_5"), bridge("off")));
    expect(s.failed).toBe(0);
    expect(s.bridge?.state).toBe("off");
  });

  it("affiche un message venu du mobile (marqué) et ignore les échos Replay", () => {
    const { s, ev } = setup();
    s.apply(
      ev(
        { kind: "user_message", thread: "main", uuid: "a", text: "tapé dans l'app", origin: "Typed" },
        // Écho de --replay-user-messages du message tapé : déjà affiché.
        { kind: "user_message", thread: "main", uuid: "a", text: "tapé dans l'app", origin: "Replay" },
        { kind: "user_message", thread: "main", uuid: "b", text: "depuis le téléphone", origin: "Remote" },
        { kind: "status", state: "Requesting" },
      ),
    );
    expect(s.rows.map((r) => r.kind)).toEqual(["user", "user", "plain"]);
    expect(s.rows.filter((r) => r.kind === "user").map((r) => (r.kind === "user" ? [r.text, r.origin] : null))).toEqual([
      ["tapé dans l'app", "Typed"],
      ["depuis le téléphone", "Remote"],
    ]);
    const mark = s.rows[2];
    expect(mark.kind === "plain" && mark.text).toBe(REMOTE_MARK_TEXT);
    // Tour lancé du mobile : l'onglet passe « en cours » (statut du cœur).
    expect(s.status).toBe("Requesting");
  });
});

// --- Relecture de c5ff84b : entrée de reconnexion jamais réécrite après fermeture -----

describe("SessionStore, exposition voulue (J18)", () => {
  let mem: Map<string, string>;
  beforeEach(() => {
    mem = new Map();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => mem.get(k) ?? null,
      setItem: (k: string, v: string) => void mem.set(k, v),
    });
  });
  afterEach(() => vi.unstubAllGlobals());

  const init = (id: string): EventBody => ({
    kind: "init",
    session_id: id,
    model: "m",
    permission_mode: "bypassPermissions",
    capabilities: [],
    tools: [],
    mcp_servers: [],
    skills: [],
    slash_commands: [],
    version: null,
  });
  const bridge = (state: "ready" | "connected" | "disconnected", id: string | null = "cse_9"): EventBody => ({
    kind: "bridge",
    state,
    session_url: id ? "https://claude.ai/code/session_9" : null,
    bridge_session_id: id,
    epoch: 1,
    error: null,
  });

  it("onglet fermé avec le pont disconnected : entrée effacée, jamais réécrite ensuite", () => {
    const { s, ev } = setup();
    s.remoteWanted = true;
    s.remoteName = "app · x";
    s.apply(ev(init("sess-9"), bridge("ready"), bridge("disconnected")));
    expect(loadRemoteTable()["sess-9"]).toBeDefined();
    // Fermeture de l'onglet (App : `unwantRemote` puis coupure au mieux).
    s.remoteWanted = false;
    forgetRemote(s.cliSessionId);
    expect(loadRemoteTable()["sess-9"]).toBeUndefined();
    // Réponse ou événements arrivés après la fermeture : rien n'est réécrit.
    s.noteBridgeInfo({ session_url: "https://claude.ai/code/session_9", bridge_session_id: "cse_9", bridge_epoch: 1 });
    s.apply(ev(bridge("ready"), bridge("connected"), init("sess-9")));
    expect(loadRemoteTable()["sess-9"]).toBeUndefined();
  });

  it("rattachement sans activation dans l'onglet : n'écrit pas d'entrée nouvelle, rafraîchit une existante", () => {
    const { s, ev } = setup();
    s.remoteName = "app · x";
    s.apply(ev(init("sess-10"), bridge("ready", "cse_10")));
    expect(loadRemoteTable()["sess-10"]).toBeUndefined();
    mem.set(REMOTE_KEY, JSON.stringify({ "sess-11": { bridgeSessionId: "cse_11", name: "app · y", at: Date.now() - 1000 } }));
    const t = setup();
    t.s.apply(t.ev(init("sess-11"), bridge("connected", "cse_11")));
    expect(loadRemoteTable()["sess-11"]?.name).toBe("app · y");
  });

  it("init avec un autre session_id après --resume : l'entrée migre", () => {
    mem.set(REMOTE_KEY, JSON.stringify({ ancien: { bridgeSessionId: "cse_12", name: "app · z", at: Date.now() } }));
    const { s, ev } = setup();
    s.resumedFrom = "ancien";
    s.remoteWanted = true;
    s.apply(ev(init("nouveau")));
    const t = loadRemoteTable();
    expect(Object.keys(t)).toEqual(["nouveau"]);
    expect(t.nouveau.bridgeSessionId).toBe("cse_12");
    expect(s.cliSessionId).toBe("nouveau");
  });
});
