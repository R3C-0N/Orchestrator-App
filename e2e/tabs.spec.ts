/// <reference types="node" />
// Onglets de conversation (`TabBar.svelte`, spec décision 21) : « + » ouvre
// un onglet sur le sélecteur des projets, la nouvelle conversation démarre à
// côté de la première sans l'arrêter, chaque onglet garde sa saisie et sa
// session, et fermer un onglet arrête sa session. J18 : un onglet exposé
// (accès mobile) coupe le pont avant l'arrêt, la reprise d'une conversation
// exposée se reconnecte (`reattach_session_id`), et fermer un onglet dont le
// pont est déconnecté efface l'entrée de reconnexion. `App.svelte` est monté tel
// quel, l'IPC Tauri est simulé (`startup.harness.ts`).
import { expect, test, type Page } from "@playwright/test";

const HARNESS = "/__startup-harness.html";
const PROMPT = 'textarea[aria-label="Message"]';

async function open(page: Page, cfg: Record<string, unknown>) {
  await page.route(`**${HARNESS}`, (route) =>
    route.fulfill({
      contentType: "text/html",
      body: `<!doctype html><html><head><meta charset="utf-8"></head><body><div id="app"></div>
        <script>window.__cfg=${JSON.stringify(cfg)}</script>
        <script type="module" src="/e2e/startup.harness.ts"></script></body></html>`,
    }),
  );
  await page.goto(HARNESS);
}

type Call = { cmd: string; args: Record<string, unknown> };
const calls = (p: Page) => p.evaluate(() => (window as unknown as { __calls: Call[] }).__calls);
const of = async (p: Page, cmd: string) => (await calls(p)).filter((c) => c.cmd === cmd).map((c) => c.args);

test("« + », deux conversations côte à côte, saisie gardée par onglet, fermeture", async ({ page }) => {
  await open(page, { fromArgs: true, launchError: null });
  const tabs = page.getByTestId("tab");
  await expect(page.locator(PROMPT)).toBeEnabled();
  await expect(tabs).toHaveCount(1);
  // Un seul onglet : pas de croix.
  await expect(page.getByTestId("tab-close")).toHaveCount(0);
  await page.locator(PROMPT).fill("brouillon du premier");

  // « + » : nouvel onglet sur le sélecteur des projets.
  await page.getByTestId("tab-new").click();
  await expect(tabs).toHaveCount(2);
  await expect(tabs.nth(1)).toContainText("Nouvel onglet");
  await expect(tabs.nth(1).getByRole("tab")).toHaveAttribute("aria-selected", "true");
  await expect(page.getByTestId("project-picker")).toContainText("proj");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("session-picker")).toContainText("Ma session");
  await expect(tabs.nth(1)).toContainText("proj");
  await page.keyboard.press("Enter");
  await expect(page.locator(PROMPT)).toBeEnabled();
  await expect(page.locator(PROMPT)).toHaveValue("");
  expect((await of(page, "start_session")).length).toBe(2);
  // La première conversation n'est pas arrêtée.
  expect(await of(page, "stop_session")).toEqual([]);

  // Retour au premier onglet : sa saisie, et ses envois vont à sa session.
  await tabs.nth(0).getByRole("tab").click();
  await expect(page.locator(PROMPT)).toHaveValue("brouillon du premier");
  await page.locator(PROMPT).press("Enter");
  await expect.poll(async () => (await of(page, "send_message")).map((a) => a.session)).toEqual(["k1"]);

  // Fermer le deuxième onglet arrête sa session ; le premier reste affiché.
  await tabs.nth(1).getByTestId("tab-close").click();
  await expect(tabs).toHaveCount(1);
  await expect.poll(async () => (await of(page, "stop_session")).map((a) => a.session)).toEqual(["k2"]);
  await expect(page.locator(PROMPT)).toBeEnabled();
});

// --- J18 : accès mobile par onglet ---------------------------------------------

const TOGGLE = '[data-testid="remote-toggle"]';
const ANTENNA = '[data-testid="tab-remote"]';

/**
 * IPC du banc complété pour l'accès mobile (avant le chargement de l'app) :
 * `ready` annonce `remote_control_available`, et `remote_control` (gardé
 * dans `__calls` par le banc) répond comme le cœur : `bridge` `connecting`,
 * réponse, `ready` puis `connected` dans le flux de la session (le
 * `reattach_session_id` reçu est rendu tel quel) ; coupure : réponse vide et
 * `off`.
 */
async function withRemote(page: Page) {
  await page.addInitScript(() => {
    type Ch = { onmessage: (b: unknown[]) => void };
    type Invoke = (cmd: string, args: Record<string, unknown>, o?: unknown) => Promise<unknown>;
    const chans = new Map<string, Ch>();
    let seq = 100;
    let inner: Invoke | null = null;
    const emit = (key: string, body: Record<string, unknown>) =>
      chans.get(key)?.onmessage([{ seq: seq++, t: Date.now(), session: key, ...body }]);
    const bridge = (key: string, state: string, id: string | null) =>
      emit(key, {
        kind: "bridge",
        state,
        session_url: id ? `https://claude.ai/code/session_${id.slice(4)}` : null,
        bridge_session_id: id,
        epoch: id ? 1 : null,
        error: null,
      });
    const wrapped: Invoke = async (cmd, args, o) => {
      if (cmd === "start_session") {
        const ch = args.events as Ch;
        const h = ch.onmessage;
        ch.onmessage = (b) =>
          h(b.map((e) => ((e as { kind: string }).kind === "ready" ? { ...(e as object), remote_control_available: true } : e)));
        const r = (await inner!(cmd, args, o)) as { session: string };
        chans.set(r.session, ch);
        return r;
      }
      const out = await inner!(cmd, args, o);
      if (cmd !== "remote_control") return out;
      const key = args.session as string;
      const req = args.req as { enabled: boolean; reattach_session_id: string | null };
      if (!req.enabled) {
        setTimeout(() => bridge(key, "off", null), 0);
        return { session_url: null, connect_url: null, environment_id: null, bridge_session_id: null, bridge_epoch: null };
      }
      const id = req.reattach_session_id ?? `cse_e2e${key}`;
      bridge(key, "connecting", null);
      setTimeout(() => bridge(key, "ready", id), 0);
      setTimeout(() => bridge(key, "connected", id), 50);
      return {
        session_url: `https://claude.ai/code/session_${id.slice(4)}`,
        connect_url: "https://claude.ai/code?environment=",
        environment_id: "",
        bridge_session_id: id,
        bridge_epoch: 1,
      };
    };
    // État du pont poussé à la main par un test (`disconnected`…).
    (window as unknown as { __bridge: typeof bridge }).__bridge = bridge;
    const internals: Record<string, unknown> = {};
    Object.defineProperty(internals, "invoke", {
      configurable: true,
      enumerable: true,
      get: () => wrapped,
      set: (f: Invoke) => {
        inner = f;
      },
    });
    (window as unknown as { __TAURI_INTERNALS__: unknown }).__TAURI_INTERNALS__ = internals;
  });
}

/** Deuxième onglet sur « Ma session » du projet `proj` (reprise `--resume` ; en tête : « nouvelle session »). */
async function openSecondTab(page: Page) {
  const tabs = page.getByTestId("tab");
  await page.getByTestId("tab-new").click();
  await expect(tabs).toHaveCount(2);
  await expect(page.getByTestId("project-picker")).toContainText("proj");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("session-picker")).toContainText("Ma session");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(page.locator(PROMPT)).toBeEnabled();
  await expect
    .poll(async () => (await of(page, "start_session")).map((a) => a.resume))
    .toEqual([null, "00000000-0000-4000-8000-000000000001"]);
}

test("J18 : fermer un onglet exposé coupe l'accès mobile avant d'arrêter sa session", async ({ page }) => {
  const dialogs: string[] = [];
  page.on("dialog", (d) => {
    dialogs.push(d.type());
    void d.dismiss();
  });
  await withRemote(page);
  await open(page, { fromArgs: true, launchError: null });
  await expect(page.locator(PROMPT)).toBeEnabled();
  await openSecondTab(page);
  const tabs = page.getByTestId("tab");

  await page.locator(TOGGLE).click();
  await expect(tabs.nth(1).locator(ANTENNA)).toHaveAttribute("data-tone", "connected");
  await expect(tabs.nth(0).locator(ANTENNA)).toHaveCount(0);
  expect(await of(page, "remote_control")).toEqual([
    { session: "k2", req: expect.objectContaining({ enabled: true, reattach_session_id: null }) },
  ]);

  await tabs.nth(1).getByTestId("tab-close").click();
  await expect(tabs).toHaveCount(1);
  await expect.poll(async () => (await of(page, "stop_session")).map((a) => a.session)).toEqual(["k2"]);
  // La coupure part avant l'arrêt, pour la session de l'onglet fermé seulement.
  const all = await calls(page);
  const cut = all.findIndex((c) => c.cmd === "remote_control" && (c.args.req as { enabled: boolean }).enabled === false);
  const stop = all.findIndex((c) => c.cmd === "stop_session");
  expect(cut).toBeGreaterThan(-1);
  expect(all[cut].args.session).toBe("k2");
  expect(cut).toBeLessThan(stop);
  expect((await of(page, "remote_control")).filter((a) => a.session === "k1")).toEqual([]);
  expect(dialogs).toEqual([]);
});

test("J18 : reprise d'une conversation exposée : reconnexion avec le `reattach_session_id` mémorisé", async ({ page }) => {
  const SID = "00000000-0000-4000-8000-000000000001";
  await page.addInitScript((sid) => {
    localStorage.setItem(
      "orchestrator.remoteControl",
      JSON.stringify({ [sid]: { bridgeSessionId: "cse_e2eprev", name: "proj · Ma session", at: Date.now() } }),
    );
  }, SID);
  await withRemote(page);
  await open(page, { fromArgs: true, launchError: null });
  await expect(page.locator(PROMPT)).toBeEnabled();
  // La conversation de démarrage (pas une reprise de `SID`) n'est pas reconnectée.
  expect(await of(page, "remote_control")).toEqual([]);

  await openSecondTab(page);
  await expect
    .poll(() => of(page, "remote_control"))
    .toEqual([{ session: "k2", req: { enabled: true, name: "proj · Ma session", reattach_session_id: "cse_e2eprev" } }]);
  await expect(page.getByTestId("tab").nth(1).locator(ANTENNA)).toHaveAttribute("data-tone", "connected");
});

test("J18 : fermer un onglet dont le pont est déconnecté efface l'entrée de reconnexion", async ({ page }) => {
  await withRemote(page);
  await open(page, { fromArgs: true, launchError: null });
  await expect(page.locator(PROMPT)).toBeEnabled();
  await openSecondTab(page);
  const tabs = page.getByTestId("tab");
  await page.locator(TOGGLE).click();
  await expect(tabs.nth(1).locator(ANTENNA)).toHaveAttribute("data-tone", "connected");
  const stored = () =>
    page.evaluate(() => Object.keys(JSON.parse(localStorage.getItem("orchestrator.remoteControl") ?? "{}")));
  await expect.poll(stored).toHaveLength(1);

  // Pont perdu (processus du pont tombé) : l'entrée reste, pour se reconnecter.
  await page.evaluate(() =>
    (window as unknown as { __bridge: (k: string, s: string, id: string | null) => void }).__bridge("k2", "disconnected", "cse_e2ek2"),
  );
  await expect(tabs.nth(1).locator(ANTENNA)).toHaveAttribute("data-tone", "error");
  expect(await stored()).toHaveLength(1);

  // Fermeture de l'onglet : l'utilisateur ne veut plus de cette exposition.
  await tabs.nth(1).getByTestId("tab-close").click();
  await expect(tabs).toHaveCount(1);
  await expect.poll(stored).toEqual([]);
  await expect.poll(async () => (await of(page, "stop_session")).map((a) => a.session)).toEqual(["k2"]);
});

// --- Décision 25 : onglets rouverts au lancement suivant -------------------------

const OPEN_TABS = "orchestrator.openTabs.v1";
const SID1 = "00000000-0000-4000-8000-000000000001";
const SID2 = "00000000-0000-4000-8000-000000000002";

/** État laissé par la fermeture précédente : A, un sélecteur vide, B (active, exposée). */
async function seedClosedApp(page: Page) {
  await page.addInitScript(
    ([key, a, b]) => {
      // Une fois par onglet du navigateur : un rechargement trouve l'état écrit par la page.
      if (sessionStorage.getItem("e2e.seeded")) return;
      sessionStorage.setItem("e2e.seeded", "1");
      localStorage.setItem(
        key,
        JSON.stringify({
          v: 1,
          state: {
            tabs: [
              { session: "old-1", cli_session_id: a, cwd: "C:\\proj", draft: "brouillon A", sent: ["envoi a"] },
              { session: null, cli_session_id: null, cwd: null, draft: "", sent: [] },
              { session: "old-2", cli_session_id: b, cwd: "C:\\proj", draft: "", sent: [] },
            ],
            active: 2,
            ui: "{}",
          },
        }),
      );
      localStorage.setItem(
        "orchestrator.remoteControl",
        JSON.stringify({ [b]: { bridgeSessionId: "cse_e2eclosed", name: "proj · Autre session", at: Date.now() } }),
      );
    },
    [OPEN_TABS, SID1, SID2],
  );
}

test("décision 25 : les onglets de la fermeture précédente sont rouverts, chaque conversation reprise par --resume", async ({ page }) => {
  const dialogs: string[] = [];
  page.on("dialog", (d) => {
    dialogs.push(d.type());
    void d.dismiss();
  });
  await seedClosedApp(page);
  await withRemote(page);
  await open(page, { fromArgs: false, launchError: null });
  const tabs = page.getByTestId("tab");
  await expect(tabs).toHaveCount(3);
  // Ordre de la barre et onglet actif gardés ; aucune session sans `--resume`.
  await expect
    .poll(async () => (await of(page, "start_session")).map((a) => [a.cwd, a.resume]))
    .toEqual([
      ["C:\\proj", SID1],
      ["C:\\proj", SID2],
    ]);
  await expect(tabs.nth(2).getByRole("tab")).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(PROMPT)).toBeEnabled();
  // La conversation exposée se reconnecte à la même session claude.ai.
  await expect
    .poll(() => of(page, "remote_control"))
    .toEqual([{ session: "k2", req: { enabled: true, name: "proj · Autre session", reattach_session_id: "cse_e2eclosed" } }]);
  // Saisie et historique ↑↓ gardés ; l'onglet vide rouvre le sélecteur des projets.
  await tabs.nth(0).getByRole("tab").click();
  await expect(page.locator(PROMPT)).toHaveValue("brouillon A");
  await tabs.nth(1).getByRole("tab").click();
  await expect(page.getByTestId("project-picker")).toBeVisible();
  await expect(tabs.nth(1)).toContainText("Nouvel onglet");

  // Un rechargement de l'interface (bascule) ne relance aucune reprise : la
  // barre est reconstituée depuis l'état gardé ; les conversations que
  // l'hôte simulé ne rend pas vivantes gardent « Réessayer ».
  await page.reload();
  await expect(tabs).toHaveCount(3);
  await expect(tabs.nth(1).getByRole("tab")).toHaveAttribute("aria-selected", "true");
  await expect(page.getByTestId("project-picker")).toBeVisible();
  await tabs.nth(0).getByRole("tab").click();
  await expect(page.locator(PROMPT)).toHaveValue("brouillon A");
  await expect(page.getByTestId("start-retry")).toBeVisible();
  expect(await of(page, "start_session")).toEqual([]);
  expect(dialogs).toEqual([]);
});

test("décision 25 : reprise impossible (session effacée, dossier supprimé) : erreur lisible dans l'onglet, sans boîte", async ({ page }) => {
  const dialogs: string[] = [];
  page.on("dialog", (d) => {
    dialogs.push(d.type());
    void d.dismiss();
  });
  await seedClosedApp(page);
  // La reprise de A échoue (conversation introuvable), quel que soit l'ordre des démarrages.
  await open(page, { fromArgs: false, launchError: null, failResumes: [SID1] });
  const tabs = page.getByTestId("tab");
  await expect(tabs).toHaveCount(3);
  await expect(page.locator(PROMPT)).toBeEnabled();
  await tabs.nth(0).getByRole("tab").click();
  await expect(page.locator(".banner.error")).toContainText(`No conversation found with session ID: ${SID1}`);
  await expect(page.getByTestId("start-retry")).toBeVisible();
  // L'onglet en échec reste gardé avec sa conversation pour le lancement suivant.
  await expect
    .poll(() => page.evaluate((k) => JSON.parse(localStorage.getItem(k) ?? "null")?.state?.tabs?.[0]?.cli_session_id, OPEN_TABS))
    .toBe(SID1);
  expect(dialogs).toEqual([]);
});

test("décision 25 : l'état est écrit au fil de l'eau ; un nouveau lancement rouvre l'onglet (sans fermeture propre)", async ({ page }) => {
  await open(page, { fromArgs: true, launchError: null });
  await expect(page.locator(PROMPT)).toBeEnabled();
  await page.locator(PROMPT).fill("à garder");
  await expect
    .poll(() => page.evaluate((k) => JSON.parse(localStorage.getItem(k) ?? "null")?.state?.tabs, OPEN_TABS))
    .toEqual([{ session: "k1", cli_session_id: "s", cwd: "C:\\cwd", draft: "à garder", sent: [] }]);

  // Nouveau « processus » : même `localStorage`, `sessionStorage` neuf ; la
  // page d'avant n'a jamais été fermée (plantage).
  const next = await page.context().newPage();
  await open(next, { fromArgs: false, launchError: null });
  await expect(next.getByTestId("tab")).toHaveCount(1);
  await expect.poll(async () => (await of(next, "start_session")).map((a) => [a.cwd, a.resume])).toEqual([["C:\\cwd", "s"]]);
  await expect(next.locator(PROMPT)).toHaveValue("à garder");
});

test("décision 25 : un dossier passé en argument s'ouvre dans un onglet de plus, après les onglets rouverts", async ({ page }) => {
  await seedClosedApp(page);
  await open(page, { fromArgs: true, launchError: "avertissement de lancement" });
  const tabs = page.getByTestId("tab");
  await expect(tabs).toHaveCount(4);
  await expect(tabs.nth(3).getByRole("tab")).toHaveAttribute("aria-selected", "true");
  await expect
    .poll(async () => (await of(page, "start_session")).map((a) => [a.cwd, a.resume]))
    .toEqual([
      ["C:\\proj", SID1],
      ["C:\\proj", SID2],
      ["C:\\cwd", null],
    ]);
  await expect(page.getByTestId("launch-error")).toContainText("avertissement de lancement");
});

/** État gardé : A (vivante dans l'hôte, clé `k-live`), B (reprise en échec), un sélecteur vide. */
async function seedCrashedApp(page: Page) {
  await page.addInitScript(
    ([key, a, b]) => {
      if (sessionStorage.getItem("e2e.seeded")) return;
      sessionStorage.setItem("e2e.seeded", "1");
      localStorage.setItem(
        key,
        JSON.stringify({
          v: 1,
          state: {
            tabs: [
              { session: "k-live", cli_session_id: a, cwd: "C:\\proj", draft: "brouillon A", sent: [] },
              { session: null, cli_session_id: b, cwd: "C:\\proj", draft: "brouillon B", sent: [] },
              { session: null, cli_session_id: null, cwd: null, draft: "", sent: [] },
            ],
            active: 0,
            ui: "{}",
          },
        }),
      );
    },
    [OPEN_TABS, SID1, SID2],
  );
}

const keptState = (p: Page) => p.evaluate((k) => JSON.parse(localStorage.getItem(k) ?? "null")?.state, OPEN_TABS);

test("décision 25 : plantage avec hôte vivant : la session vivante est rattachée, aucun start_session pour elle", async ({ page }) => {
  await seedCrashedApp(page);
  await open(page, {
    fromArgs: false,
    launchError: null,
    failResumes: [SID2],
    live: [{ session: "k-live", cwd: "C:\\proj", sessionId: SID1 }],
  });
  const tabs = page.getByTestId("tab");
  await expect(tabs).toHaveCount(3);
  await expect(page.locator(PROMPT)).toHaveValue("brouillon A");
  // Seule B (absente de l'hôte) est reprise ; A n'est ni relancée ni reprise.
  await expect.poll(async () => (await of(page, "start_session")).map((a) => [a.cwd, a.resume])).toEqual([["C:\\proj", SID2]]);
  await tabs.nth(1).getByRole("tab").click();
  await expect(page.getByTestId("start-retry")).toBeVisible();
  await expect(page.locator(PROMPT)).toHaveValue("brouillon B");
  expect(await of(page, "stop_session")).toEqual([]);
});

test("décision 25 : rechargement avec sessions vivantes : état gardé intact (ordre, onglet en échec, brouillons)", async ({ page }) => {
  await seedCrashedApp(page);
  const cfg = {
    fromArgs: false,
    launchError: null,
    failResumes: [SID2],
    live: [{ session: "k-live", cwd: "C:\\proj", sessionId: SID1 }],
  };
  await open(page, cfg);
  const tabs = page.getByTestId("tab");
  await expect(tabs).toHaveCount(3);
  await tabs.nth(1).getByRole("tab").click();
  await expect(page.getByTestId("start-retry")).toBeVisible();
  // État écrit par la page, stable.
  await expect.poll(async () => (await keptState(page))?.active).toBe(1);
  const before = await keptState(page);
  expect(before.tabs.map((t: { session: string | null; cli_session_id: string | null; draft: string }) => [t.session, t.cli_session_id, t.draft])).toEqual([
    ["k-live", SID1, "brouillon A"],
    [null, SID2, "brouillon B"],
    [null, null, ""],
  ]);

  // Bascule de l'interface : page rechargée, même processus, hôte inchangé.
  await page.reload();
  await expect(tabs).toHaveCount(3);
  await expect(tabs.nth(1).getByRole("tab")).toHaveAttribute("aria-selected", "true");
  await expect(page.getByTestId("start-retry")).toBeVisible();
  await expect(page.locator(PROMPT)).toHaveValue("brouillon B");
  await tabs.nth(0).getByRole("tab").click();
  await expect(page.locator(PROMPT)).toHaveValue("brouillon A");
  await tabs.nth(1).getByRole("tab").click();
  // Aucune reprise relancée par le rechargement, et l'état gardé n'est pas dégradé.
  await page.waitForTimeout(800);
  expect(await of(page, "start_session")).toEqual([]);
  expect(await keptState(page)).toEqual(before);
});

test("décision 25 : `pagehide` écrit tout de suite ce qui n'est pas encore écrit", async ({ page }) => {
  await open(page, { fromArgs: true, launchError: null });
  await expect(page.locator(PROMPT)).toBeEnabled();
  await expect.poll(async () => (await keptState(page))?.tabs?.length).toBe(1);
  const draft = await page.evaluate(
    ([sel, k]) => {
      const ta = document.querySelector(sel) as HTMLTextAreaElement;
      ta.value = "tapé juste avant la fermeture";
      ta.dispatchEvent(new Event("input", { bubbles: true }));
      // Avant la temporisation de 300 ms : rien n'est encore écrit…
      const early = JSON.parse(localStorage.getItem(k) ?? "null")?.state?.tabs?.[0]?.draft;
      window.dispatchEvent(new Event("pagehide"));
      // …`pagehide` l'écrit sur-le-champ.
      return [early, JSON.parse(localStorage.getItem(k) ?? "null")?.state?.tabs?.[0]?.draft];
    },
    [PROMPT, OPEN_TABS],
  );
  expect(draft).toEqual(["", "tapé juste avant la fermeture"]);
});
