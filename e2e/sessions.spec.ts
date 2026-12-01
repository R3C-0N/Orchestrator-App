/// <reference types="node" />
// J11 : sélecteurs de projets et de sessions, et enchaînement de la reprise,
// en mode simulé (IPC Tauri simulé par `mockIPC`, sans cœur Rust). Les
// composants sont montés seuls par `sessions.harness.ts` : leur branchement
// dans `App.svelte` est hors de ce jalon.
import { expect, test, type Page } from "@playwright/test";
import type { Harness } from "./sessions.harness";
import type { HistoryLoaded } from "../src/lib/core/bindings/HistoryLoaded";

const HARNESS = "/__sessions-harness.html";

async function open(page: Page) {
  await page.route(`**${HARNESS}`, (route) =>
    route.fulfill({
      contentType: "text/html",
      body: `<!doctype html><html><head><meta charset="utf-8"></head>
        <body><div id="app" style="height:100vh;display:flex;flex-direction:column"></div>
        <script type="module" src="/e2e/sessions.harness.ts"></script></body></html>`,
    }),
  );
  await page.goto(HARNESS);
  await page.waitForFunction(() => "__sessions" in window);
}


const PROJECTS = [
  { encoded: "C--Users--user--Code-demo", path: "C:\\Users\\<user>\\Code\\demo", exists: true, exists_checked: true, last_used: Date.now() - 60_000, session_count: 4 },
  { encoded: "D--disparu-a-b", path: "D:\\disparu\\a-b", exists: false, exists_checked: true, last_used: Date.now() - 3_600_000, session_count: 1 },
  { encoded: "C--Users--user--Code-autre", path: "C:\\Users\\<user>\\Code\\autre", exists: true, exists_checked: true, last_used: Date.now() - 86_400_000 * 3, session_count: 1 },
  { encoded: "--serveur-partage-projet", path: "\\\\serveur\\partage\\projet", exists: true, exists_checked: false, last_used: Date.now() - 86_400_000 * 5, session_count: 2 },
];

function sessions(n: number) {
  return Array.from({ length: n }, (_, i) => ({
    id: `00000000-0000-4000-8000-${String(i).padStart(12, "0")}`,
    title: i === 1 ? null : `Titre ${i}`,
    last_prompt: `dernier prompt ${i}`,
    modified: Date.now() - i * 60_000,
    size_bytes: 1024 * (i + 1),
    entrypoint: i === 1 ? "sdk-cli" : "cli",
  }));
}

test.describe("sélecteur de projets", () => {
  test("liste les vrais chemins, grise les dossiers disparus, Entrée ouvre", async ({ page }) => {
    await open(page);
    await page.evaluate((p) => (window as unknown as { __sessions: Harness }).__sessions.mountProjects(p), PROJECTS);
    const rows = page.getByTestId("project-row");
    await expect(rows).toHaveCount(4);
    // Chemin réseau : existence non testée, choisissable, « non vérifié ».
    await expect(rows.nth(3)).toContainText("non vérifié");
    await expect(rows.nth(3)).toHaveAttribute("aria-disabled", "false");
    await expect(rows.nth(0)).toContainText("C:\\Users\\<user>\\Code\\demo");
    await expect(rows.nth(0)).toContainText("4 sessions");
    await expect(rows.nth(1)).toHaveAttribute("aria-disabled", "true");
    await expect(rows.nth(1)).toContainText("introuvable");
    await expect(rows.nth(0)).toHaveAttribute("aria-selected", "true");

    // ↓ saute le dossier disparu.
    await page.keyboard.press("ArrowDown");
    await expect(rows.nth(2)).toHaveAttribute("aria-selected", "true");
    await expect(rows.nth(1)).toHaveAttribute("aria-selected", "false");
    await page.keyboard.press("Enter");
    const picked = await page.evaluate(() => (window as unknown as { __sessions: Harness }).__sessions.picked);
    expect(picked).toEqual(["C:\\Users\\<user>\\Code\\autre"]);

    // Clic sur un dossier disparu : rien.
    await rows.nth(1).click({ force: true });
    expect(await page.evaluate(() => (window as unknown as { __sessions: Harness }).__sessions.picked.length)).toBe(1);
    // Le chemin réseau s'ouvre.
    await rows.nth(3).click();
    expect(await page.evaluate(() => (window as unknown as { __sessions: Harness }).__sessions.picked.at(-1))).toBe(
      "\\\\serveur\\partage\\projet",
    );

    // Filtre, puis Échap annule.
    await page.getByLabel("Filtrer les projets").fill("autre");
    await expect(rows).toHaveCount(1);
    await page.keyboard.press("Escape");
    expect(await page.evaluate(() => (window as unknown as { __sessions: Harness }).__sessions.cancelled)).toBe(1);
  });

  test("erreur de lecture affichée", async ({ page }) => {
    await open(page);
    await page.evaluate(() =>
      (window as unknown as { __sessions: Harness }).__sessions.mountProjects({
        error: { kind: "Io", message: "dossier personnel introuvable" },
      }),
    );
    await expect(page.getByTestId("picker-error")).toContainText("Io : dossier personnel introuvable");
  });
});

test.describe("sélecteur de sessions", () => {
  test("200 sessions affichées en moins de 300 ms, nouvelle session en tête", async ({ page }) => {
    await open(page);
    const list = sessions(200);
    const t0 = await page.evaluate(
      (l) => (window as unknown as { __sessions: Harness }).__sessions.mountSessions("C:\\demo", l),
      list,
    );
    await page.waitForFunction(() => document.querySelectorAll('[data-testid="session-row"]').length === 200);
    const ms = await page.evaluate((t) => performance.now() - t, t0);
    console.log(`SessionPicker : 200 sessions affichées en ${ms.toFixed(0)} ms`);
    expect(ms).toBeLessThan(300);

    const calls = await page.evaluate(() => (window as unknown as { __sessions: Harness }).__sessions.calls);
    // J21 : tailles demandées après la liste (refusées ici : le cœur simulé ne les a pas).
    expect(calls).toEqual([
      { cmd: "list_sessions", args: { cwd: "C:\\demo" } },
      { cmd: "session_footprint", args: { cwd: "C:\\demo", openSessions: [] } },
    ]);
    await expect(page.getByTestId("archivable-badge")).toHaveCount(0);
    await expect(page.getByTestId("session-footprint")).toHaveCount(0);

    await expect(page.getByTestId("session-new")).toHaveAttribute("aria-selected", "true");
    const rows = page.getByTestId("session-row");
    await expect(rows.nth(0)).toContainText("Titre 0");
    // Session `-p` sans titre : le dernier prompt sert de libellé.
    await expect(rows.nth(1)).toContainText("dernier prompt 1");
    await expect(rows.nth(1)).toContainText("sdk-cli");
  });

  test("clavier : ↓ puis Entrée reprend la session, Entrée en tête démarre une nouvelle session", async ({ page }) => {
    await open(page);
    await page.evaluate(
      (l) => (window as unknown as { __sessions: Harness }).__sessions.mountSessions("C:\\demo", l),
      sessions(5),
    );
    await expect(page.getByTestId("session-row")).toHaveCount(5);
    await page.keyboard.press("Enter");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowDown");
    await expect(page.getByTestId("session-row").nth(1)).toHaveAttribute("aria-selected", "true");
    await page.keyboard.press("Enter");
    const picked = await page.evaluate(() => (window as unknown as { __sessions: Harness }).__sessions.picked);
    expect(picked).toEqual(["new", "00000000-0000-4000-8000-000000000001"]);

    // Filtre : la ligne « nouvelle session » disparaît, la première trouvée est choisie.
    await page.getByLabel("Filtrer les sessions").fill("Titre 3");
    await expect(page.getByTestId("session-new")).toHaveCount(0);
    await expect(page.getByTestId("session-row")).toHaveCount(1);
    await page.keyboard.press("Enter");
    expect(await page.evaluate(() => (window as unknown as { __sessions: Harness }).__sessions.picked.at(-1))).toBe(
      "00000000-0000-4000-8000-000000000003",
    );
  });

  test("chargement lent : message d'attente, puis la liste", async ({ page }) => {
    await open(page);
    await page.evaluate(
      (l) => (window as unknown as { __sessions: Harness }).__sessions.mountSessions("C:\\demo", l, { delayMs: 300 }),
      sessions(3),
    );
    await expect(page.getByText("Lecture des transcripts…")).toBeVisible();
    await expect(page.getByTestId("session-row")).toHaveCount(3);
  });
});

// J21 (décision 30) : tailles réelles, badge « N Mo archivables », archivage
// volontaire avec confirmation, restauration, « Vider les archives ».
test.describe("archivage des fils d'agents", () => {
  const MB = 1024 * 1024;
  const DAY = 86_400_000;
  const id = (i: number) => `00000000-0000-4000-8000-${String(i).padStart(12, "0")}`;
  const fp = (i: number, o: Record<string, unknown> = {}) => ({
    session_id: id(i),
    main_bytes: 2 * MB,
    subagents_bytes: 40 * MB,
    agents: 12,
    tool_results_bytes: 1 * MB,
    archivable_bytes: 0,
    archivable_agents: 0,
    archived_bytes: 0,
    archived_agents: 0,
    archive_bytes: 0,
    archives: 0,
    pending_archives: 0,
    purge_at: Date.now() + 20 * DAY,
    blocked: null,
    ...o,
  });
  const footprint = () => ({
    sessions: [
      fp(0, { archivable_bytes: 38 * MB, archivable_agents: 9 }),
      // Bloquée parce qu'ouverte dans un onglet : calculé par le faux cœur d'après `openSessions`.
      fp(1, { archivable_bytes: 5 * MB, archivable_agents: 2, purge_at: Date.now() + 2 * DAY }),
      fp(2),
      // Session purgée par Claude Code : absente de la liste, son archive reste.
      fp(9, { main_bytes: 0, subagents_bytes: 0, tool_results_bytes: 0, archives: 1, archived_agents: 4, archived_bytes: 8 * MB, archive_bytes: 2 * MB, purge_at: null }),
    ],
    cleanup_period_days: 30,
    cleanup_from_settings: false,
    project_archive_bytes: 2 * MB,
    all_archive_bytes: 2 * MB,
    pending_archive_bytes: 0,
  });
  type Calls = { cmd: string; args: unknown }[];
  const calls = (page: Page) =>
    page.evaluate(() => (window as unknown as { __sessions: Harness }).__sessions.calls) as Promise<Calls>;
  const cmds = async (page: Page) => (await calls(page)).map((c) => c.cmd);

  async function mount(page: Page) {
    await open(page);
    await page.evaluate(
      ([l, f]) =>
        (window as unknown as { __sessions: Harness }).__sessions.mountSessions("C:\\demo", l, {
          footprint: f,
          openSessions: ["00000000-0000-4000-8000-000000000001"],
        }),
      [sessions(3), footprint()] as const,
    );
    await expect(page.getByTestId("session-row")).toHaveCount(3);
  }

  test("taille réelle, badge, confirmation qui dit ce qu'on perd, archiver puis restaurer", async ({ page }) => {
    await mount(page);
    const rows = page.getByTestId("session-row");
    // Taille réelle : fil principal + agents + résultats d'outils (43 Mo), pas le seul fil.
    await expect(rows.nth(0).getByTestId("session-size")).toContainText("43.0 Mo");
    await expect(rows.nth(0).getByTestId("archivable-badge")).toHaveText("· 38 Mo archivables");
    await expect(rows.nth(1).getByTestId("archivable-badge")).toHaveText("· 5,0 Mo archivables");
    await expect(rows.nth(2).getByTestId("archivable-badge")).toHaveCount(0);
    // Onglets ouverts transmis au cœur.
    expect((await calls(page)).find((c) => c.cmd === "session_footprint")?.args).toEqual({
      cwd: "C:\\demo",
      openSessions: ["00000000-0000-4000-8000-000000000001"],
    });

    // Détail de la session sélectionnée : tailles et purge estimée.
    await page.keyboard.press("ArrowDown");
    const detail = page.getByTestId("session-footprint");
    await expect(detail).toContainText("agents 40.0 Mo (12)");
    await expect(page.getByTestId("purge-date")).toContainText("purge par Claude Code vers le");
    await expect(page.getByTestId("purge-date")).toContainText("30 j sans activité");

    // Confirmation : rien n'est appelé avant « Archiver » ; Annuler ferme.
    await page.getByTestId("archive-button").click();
    const confirm = page.getByTestId("archive-confirm");
    // Focus par défaut sur « Annuler » : Entrée n'archive pas.
    await expect(page.getByTestId("archive-confirm-cancel")).toBeFocused();
    await expect(confirm).toContainText("autre instance de l'app ne sont pas détectées");
    await page.keyboard.press("Enter");
    await expect(confirm).toHaveCount(0);
    expect(await cmds(page)).not.toContain("archive_subagents");
    await page.getByTestId("archive-button").click();
    await expect(confirm).toContainText("9 fils d'agents");
    await expect(confirm).toContainText("SendMessage vers ces agents échoue");
    await expect(confirm).toContainText("claude.ai");
    await page.getByTestId("archive-confirm-cancel").click();
    await expect(confirm).toHaveCount(0);
    expect(await cmds(page)).not.toContain("archive_subagents");

    await page.getByTestId("archive-button").click();
    await page.getByTestId("archive-confirm-ok").click();
    await expect(page.getByTestId("archive-message")).toContainText("9 fils d'agent archivés");
    expect((await calls(page)).find((c) => c.cmd === "archive_subagents")?.args).toEqual({
      cwd: "C:\\demo",
      sessionId: id(0),
      openSessions: ["00000000-0000-4000-8000-000000000001"],
    });
    await expect(rows.nth(0).getByTestId("archivable-badge")).toHaveCount(0);
    await expect(rows.nth(0).getByTestId("archived-mark")).toBeVisible();
    await expect(detail).toContainText("archivé : 9 agents, 38 Mo");
    await expect(page.getByTestId("clear-archives")).toBeVisible();

    // Restaurer : badge revenu, marque partie.
    await page.getByTestId("restore-button").click();
    await expect(page.getByTestId("archive-message")).toContainText("9 fichiers restaurés");
    expect((await calls(page)).find((c) => c.cmd === "restore_archive")?.args).toEqual({ cwd: "C:\\demo", sessionId: id(0) });
    await expect(rows.nth(0).getByTestId("archivable-badge")).toHaveText("· 38 Mo archivables");
    await expect(rows.nth(0).getByTestId("archived-mark")).toHaveCount(0);
    await expect(page.getByTestId("restore-button")).toHaveCount(0);
  });

  test("session ouverte : bouton désactivé avec la raison, purge proche signalée", async ({ page }) => {
    await mount(page);
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowDown");
    await expect(page.getByTestId("archive-button")).toBeDisabled();
    await expect(page.getByTestId("archive-blocked")).toHaveText("(session ouverte dans un onglet)");
    // Badge atténué, raison au survol.
    const badge = page.getByTestId("session-row").nth(1).getByTestId("archivable-badge");
    await expect(badge).toHaveClass(/muted/);
    await expect(badge).toHaveAttribute("title", "session ouverte dans un onglet");
    await expect(page.getByTestId("session-row").nth(0).getByTestId("archivable-badge")).not.toHaveClass(/muted/);
    await expect(page.getByTestId("purge-date")).toHaveClass(/soon/);
    // Sans rien d'archivable : pas de bouton.
    await page.keyboard.press("ArrowDown");
    await expect(page.getByTestId("session-footprint")).toBeVisible();
    await expect(page.getByTestId("archive-button")).toHaveCount(0);
  });

  test("vider les archives : confirmation, puis suppression", async ({ page }) => {
    await mount(page);
    await page.keyboard.press("ArrowDown");
    await page.getByTestId("archive-button").click();
    await page.getByTestId("archive-confirm-ok").click();
    await expect(page.getByTestId("archived-mark")).toHaveCount(1);
    await expect(page.getByTestId("purged-archives")).toContainText("1 archive de sessions purgées par Claude Code (2,0 Mo)");
    await page.getByTestId("clear-archives").click();
    await expect(page.getByTestId("archive-confirm")).toContainText("ne pourront plus être restaurés");
    await expect(page.getByTestId("archive-confirm-cancel")).toBeFocused();
    // Échap annule.
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("archive-confirm")).toHaveCount(0);
    expect(await cmds(page)).not.toContain("clear_archives");
    await page.getByTestId("clear-archives").click();
    await page.getByTestId("archive-confirm-ok").click();
    await expect(page.getByTestId("archive-message")).toContainText("2 archives supprimées");
    expect((await calls(page)).find((c) => c.cmd === "clear_archives")?.args).toEqual({ cwd: "C:\\demo" });
    await expect(page.getByTestId("archived-mark")).toHaveCount(0);
    await expect(page.getByTestId("clear-archives")).toHaveCount(0);
  });
});

test.describe("reprise", () => {
  const history: HistoryLoaded = {
    session_id: "0b8f3c2e-1111-4a6b-9c1d-000000000001",
    events: [
      { seq: 0, t: 10, session: "k-1", kind: "user_message", thread: "main", uuid: "u1", text: "Bonjour", origin: "History" },
      { seq: 1, t: 11, session: "k-1", kind: "block_done", thread: "main", msg: "msg_1", index: 0, block: { type: "Text", text: "Salut" } },
      { seq: 2, t: 12, session: "k-1", kind: "turn_result", subtype: "success", is_error: false, terminal_reason: null, duration_ms: 3000, cost_usd: 0, num_turns: 0, context_used: null, context_window: null, permission_denials: [], result: null },
    ],
    lines: 3, used: 3, ignored: 0, unknown: 0, unknown_elements: 0, bad: 0, sidechain: 0, truncated: false, subagent_threads: 0,
    omitted_lines: 0, omitted_bytes: 0, clipped: 0, dropped_events: 0,
  };

  test("stop, start --resume, load_history : historique affiché sans trou de seq", async ({ page }) => {
    await open(page);
    // Passé en JSON : le type récursif `JsonValue` est trop profond pour `evaluate`.
    const r = await page.evaluate(
      (h) => (window as unknown as { __sessions: Harness }).__sessions.resume(JSON.parse(h)),
      JSON.stringify(history),
    );
    expect(r.calls).toEqual([
      "stop_session",
      "start_session:0b8f3c2e-1111-4a6b-9c1d-000000000001",
      "load_history:0b8f3c2e-1111-4a6b-9c1d-000000000001",
    ]);
    expect(r.rows.map((x) => x.kind)).toEqual(["user", "assistant", "turn"]);
    expect(r.rows[0]).toMatchObject({ text: "Bonjour", origin: "History" });
    expect(r.gaps).toBe(0);
    expect(r.lastSeq).toBe(1);
    expect(r.banners).toEqual([]);
  });

  test("historique illisible : reprise quand même, avec un avertissement", async ({ page }) => {
    await open(page);
    const r = await page.evaluate(
      () =>
        (window as unknown as { __sessions: Harness }).__sessions.resume({
          error: { kind: "TranscriptFormat", message: "aucune ligne JSON lisible" },
        }),
    );
    expect(r.calls).toHaveLength(3);
    expect(r.rows).toEqual([]);
    expect(r.banners).toEqual([{ code: "history_unavailable" }]);
  });
});
