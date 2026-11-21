/// <reference types="node" />
// J17, étape E : compilation du cœur en arrière-plan et redémarrage, en mode
// simulé (`MockSelfUpdate`, `?core=…`, `?restored=…`). Indicateur
// « Compilation du cœur… » dans la ligne d'état, bouton « Redémarrer »,
// repli « Redémarrer au repos » avec attente puis « Redémarrer quand même »,
// échec avec raison et « Réessayer », restauration de l'ordre des onglets,
// de l'onglet actif et des saisies (aller-retour complet : le redémarrage
// simulé recharge la page avec l'état confié par `prepare_restart`), ligne
// de l'envoi de `main`, bandeaux de l'hôte. Aucune boîte `dialog`.
import { expect, test, type Page } from "@playwright/test";

const PROMPT = '[data-testid="prompt"] textarea[aria-label="Message"]';
const TAB = '[data-testid="tab"]';
const PALETTE = '[data-testid="palette"]';

type Call = { cmd: string; args: Record<string, unknown> };
type W = {
  __orch?: { store: { status: string }; calls: Call[]; restartState: () => unknown };
  __orchSelfUpdate?: { calls: Call[]; onRestart: ((s: unknown) => void) | null };
};

/** Ouvre l'app simulée ; compte les `dialog` du navigateur (il ne doit y en avoir aucun). */
async function open(page: Page, query: string, status = "Idle") {
  const dialogs: string[] = [];
  page.on("dialog", (d) => {
    dialogs.push(d.type());
    void d.dismiss();
  });
  await page.goto(`/?mock=demo&rows=0&rate=400&step=80${query}`);
  await page.waitForFunction((st) => (window as unknown as W).__orch?.store.status === st, status);
  return dialogs;
}

/**
 * Garde les commandes du cœur simulé à travers le redémarrage (la page est
 * rechargée) : `sessionStorage` `e2e.calls`, écrit juste avant la relance.
 */
async function keepCallsAcrossRestart(page: Page) {
  await page.evaluate(() => {
    const ms = (window as unknown as W).__orchSelfUpdate!;
    const orig = ms.onRestart;
    ms.onRestart = (s) => {
      sessionStorage.setItem("e2e.calls", JSON.stringify(ms.calls));
      orig?.(s);
    };
  });
}
const callsBeforeRestart = (page: Page) =>
  page.evaluate(() => JSON.parse(sessionStorage.getItem("e2e.calls") ?? "[]") as Call[]);

const core = (page: Page) => page.getByTestId("core-update");
const button = (page: Page) => page.getByTestId("restart-button");

test("compilation : petit indicateur avec durée, puis « Redémarrer » ; la saisie survit au redémarrage", async ({ page }) => {
  const dialogs = await open(page, "&core=building&coreMs=2500");
  await expect(core(page)).toContainText(/⟳ Compilation du cœur… 1 min 0\d s/);
  await expect(core(page)).toHaveAttribute("data-state", "run");
  await expect(button(page)).toHaveCount(0);
  // L'indicateur est dans la ligne d'état, la saisie reste utilisable.
  await expect(page.getByTestId("status-line").getByTestId("core-update")).toBeVisible();
  await page.locator(PROMPT).fill("à garder");
  await expect(page.locator(PROMPT)).toBeEnabled();
  // Prête (relue par `get_ui_info`) : bouton « Redémarrer ».
  await expect(button(page)).toHaveText("Redémarrer", { timeout: 10_000 });
  await expect(core(page)).toContainText("Nouveau cœur prêt (c0ffee1)");
  await keepCallsAcrossRestart(page);
  const reloaded = page.waitForEvent("load");
  await button(page).click();
  // Nouvelle page : plus d'indicateur, la saisie est rendue.
  await reloaded;
  await page.waitForFunction(() => (window as unknown as W).__orch?.store.status === "Idle");
  await expect(page.locator(PROMPT)).toHaveValue("à garder");
  await expect(core(page)).toHaveCount(0);
  const calls = (await callsBeforeRestart(page)).filter((c) => c.cmd === "prepare_restart" || c.cmd === "restart_now");
  expect(calls.map((c) => c.cmd)).toEqual(["prepare_restart", "restart_now"]);
  expect(calls[1].args).toEqual({ force: false });
  const st = calls[0].args.state as { tabs: { session: string; draft: string }[]; active: number; ui: string };
  expect(st.tabs).toEqual([expect.objectContaining({ session: "mock-1", draft: "à garder" })]);
  expect(st.active).toBe(0);
  expect(JSON.parse(st.ui)).toMatchObject({ v: 1 });
  expect(dialogs).toEqual([]);
});

test("hôte modifié : « Redémarrer au repos », attente, puis « Redémarrer quand même »", async ({ page }) => {
  const dialogs = await open(page, "&core=ready_fallback&force=2500");
  await expect(button(page)).toHaveText("Redémarrer au repos");
  await expect(core(page)).toHaveAttribute("title", /--resume/);
  await keepCallsAcrossRestart(page);
  await button(page).click();
  await expect(core(page)).toContainText("⏸ Redémarrage en attente du repos des sessions");
  await expect(core(page)).toHaveAttribute("data-state", "wait");
  // Pas de forçage avant le délai.
  await expect(button(page)).toHaveCount(0);
  await expect(button(page)).toHaveText("Redémarrer quand même (les tours en cours seront perdus)", { timeout: 10_000 });
  const reloaded = page.waitForEvent("load");
  await button(page).click();
  await reloaded;
  await page.waitForFunction(() => (window as unknown as W).__orch?.store.status === "Idle");
  const calls = (await callsBeforeRestart(page)).filter((c) => c.cmd === "restart_now").map((c) => c.args);
  expect(calls).toEqual([{ force: false }, { force: true }]);
  expect(dialogs).toEqual([]);
});

test("attente du repos : le nombre de sessions qui travaillent est affiché", async ({ page }) => {
  await open(page, "&core=waiting&force=600000&rate=20");
  await expect(core(page)).toContainText("en attente du repos des sessions");
  // Un tour en cours dans la conversation : « 1 session ».
  await page.locator(PROMPT).fill("un long tour");
  await page.locator(PROMPT).press("Enter");
  await expect(core(page)).toContainText("en attente du repos de 1 session");
  await expect(button(page)).toHaveCount(0);
});

test("échec : raison, « Réessayer », nouvelle compilation puis prête", async ({ page }) => {
  const dialogs = await open(page, "&core=failed&coreMs=1500");
  await expect(core(page)).toContainText("✗ Compilation du cœur en échec : cargo build : error[E0425]");
  await expect(core(page)).toHaveAttribute("data-state", "err");
  await expect(button(page)).toHaveText("Réessayer");
  await button(page).click();
  await expect(core(page)).toContainText("⟳ Compilation du cœur… 0 s");
  await expect(button(page)).toHaveCount(0);
  await expect(button(page)).toHaveText("Redémarrer", { timeout: 10_000 });
  const cmds = await page.evaluate(() => (window as unknown as W).__orchSelfUpdate!.calls.map((c) => c.cmd));
  expect(cmds.filter((c) => c === "core_build_retry")).toHaveLength(1);
  expect(dialogs).toEqual([]);
});

test("restauration : ordre des onglets, onglet actif, saisies ; aller-retour par le redémarrage", async ({ page }) => {
  const dialogs = await open(page, "&restored=demo&core=ready");
  const tabs = page.locator(TAB);
  const labels = () => tabs.locator(".label").allTextContents();
  await expect(tabs).toHaveCount(3);
  expect(await labels()).toEqual(["projet-b", "projet", "projet-c"]);
  await expect(tabs.nth(2).getByRole("tab")).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(PROMPT)).toHaveValue("brouillon C");
  await tabs.nth(0).getByRole("tab").click();
  await expect(page.locator(PROMPT)).toHaveValue("brouillon B");
  await tabs.nth(1).getByRole("tab").click();
  await expect(page.locator(PROMPT)).toHaveValue("brouillon A");

  // Changements avant le redémarrage : saisie modifiée, autre onglet actif.
  await page.locator(PROMPT).fill("A modifié");
  await tabs.nth(0).getByRole("tab").click();
  await expect(page.locator(PROMPT)).toHaveValue("brouillon B");
  const st = (await page.evaluate(() => (window as unknown as W).__orch!.restartState())) as {
    tabs: { session: string; draft: string; sent: string[]; cli_session_id: string }[];
    active: number;
  };
  expect(st.tabs.map((t) => [t.session, t.draft])).toEqual([
    ["mock-2", "brouillon B"],
    ["mock-1", "A modifié"],
    ["mock-3", "brouillon C"],
  ]);
  expect(st.tabs[0].sent).toEqual(["envoi b1", "envoi b2"]);
  expect(st.tabs[2].cli_session_id).toBe("33333333-3333-4333-8333-333333333333");
  expect(st.active).toBe(0);

  const reloaded = page.waitForEvent("load");
  await button(page).click();
  await reloaded;
  // Nouvelle page : même ordre, même onglet actif, mêmes saisies.
  await expect(core(page)).toHaveCount(0, { timeout: 10_000 });
  await page.waitForFunction(() => (window as unknown as W).__orch?.store.status === "Idle");
  await expect(tabs).toHaveCount(3);
  expect(await labels()).toEqual(["projet-b", "projet", "projet-c"]);
  await expect(tabs.nth(0).getByRole("tab")).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(PROMPT)).toHaveValue("brouillon B");
  await tabs.nth(1).getByRole("tab").click();
  await expect(page.locator(PROMPT)).toHaveValue("A modifié");
  await tabs.nth(2).getByRole("tab").click();
  await expect(page.locator(PROMPT)).toHaveValue("brouillon C");

  // Un rechargement de l'interface ne rejoue pas la restauration : le
  // rattachement habituel reprend (en mode simulé, la seule conversation
  // animée, `mock-1`, sans rouvrir les trois onglets ni leurs saisies).
  await page.reload();
  await page.waitForFunction(() => (window as unknown as W).__orch?.store.status === "Idle");
  await expect(tabs).toHaveCount(1);
  await expect(page.locator(PROMPT)).not.toHaveValue("brouillon B");
  expect(dialogs).toEqual([]);
});

test("envoi de `main` : une ligne du fil à côté de celle de la branche", async ({ page }) => {
  await open(page, "&push=pushed&main=rejected");
  await page.locator(PROMPT).focus();
  await page.keyboard.type("/amel");
  await expect(page.locator(`${PALETTE} [data-name="ameliorer"]`)).toBeVisible();
  await page.keyboard.press("Tab");
  await page.keyboard.type("Pousser main");
  await page.keyboard.press("Enter");
  const rows = page.locator('[data-row-kind="plain"]');
  await expect(rows.filter({ hasText: "main non poussé : main distant a divergé" })).toHaveCount(1, { timeout: 15_000 });
  const texts = await rows.allTextContents();
  const branch = texts.findIndex((t) => t.includes("poussé sur GitHub : auto/"));
  const main = texts.findIndex((t) => t.includes("main non poussé"));
  expect(branch).toBeGreaterThanOrEqual(0);
  expect(main).toBe(branch + 1);
});

test("hôte arrêté : bandeau et « Reprendre » ; hôte incompatible : bandeau", async ({ page }) => {
  // La conversation meurt avec l'hôte (`exited`).
  const dialogs = await open(page, "&host=stopped", "Exited");
  await expect(page.getByTestId("host-banner")).toContainText("Hôte des sessions arrêté");
  await expect(page.getByTestId("host-banner")).toHaveAttribute("data-kind", "stopped");
  await expect(page.getByTestId("host-banner")).toHaveAttribute("role", "alert");
  // Double clic : une seule reprise, et seulement de la conversation morte avec l'hôte.
  await page.getByTestId("host-resume").dblclick();
  await expect(page.getByTestId("host-banner")).toHaveCount(0);
  const calls = await page.evaluate(() => (window as unknown as W).__orch!.calls.filter((c) => c.cmd === "host_resume"));
  expect(calls).toHaveLength(1);
  expect(dialogs).toEqual([]);

  await page.goto("/?mock=demo&rows=0&host=incompatible");
  await expect(page.getByTestId("host-banner")).toContainText("Hôte des sessions incompatible");
  await page.getByTestId("host-dismiss").click();
  await expect(page.getByTestId("host-banner")).toHaveCount(0);
});

test("J17, étape F : bandeau de l'hôte sans session (UiInfo.host) et fermeture", async ({ page }) => {
  await page.goto("/?mock=demo&rows=0&host=unavailable");
  const banner = page.getByTestId("host-banner");
  await expect(banner).toContainText("Hôte des sessions injoignable");
  await expect(banner).toHaveAttribute("data-kind", "unavailable");
  await page.getByTestId("host-dismiss").click();
  await expect(banner).toHaveCount(0);

  await page.goto("/?mock=demo&rows=0&host=refused");
  await expect(banner).toContainText("non reconnu");
  await page.goto("/?mock=demo&rows=0&host=replaced");
  await expect(banner).toHaveAttribute("data-kind", "replaced");
  // Connexion en cours : aucun bandeau.
  await page.goto("/?mock=demo&rows=0&host=connecting");
  await expect(page.getByTestId("prompt")).toBeVisible();
  await expect(banner).toHaveCount(0);
});

test("sondage : un échec de get_ui_info ne l'arrête pas", async ({ page }) => {
  await open(page, "&core=building&coreMs=3000");
  await expect(core(page).getByTestId("core-update-text")).toHaveAttribute("role", "status");
  await expect(core(page).getByTestId("core-update-text")).toHaveAttribute("aria-live", "polite");
  await page.evaluate(() => {
    const ms = (window as unknown as { __orchSelfUpdate: { getUiInfo: () => Promise<unknown> } }).__orchSelfUpdate;
    const orig = ms.getUiInfo.bind(ms);
    let fails = 1;
    (window as unknown as { __fails: number }).__fails = 0;
    ms.getUiInfo = () => {
      if (fails-- > 0) {
        (window as unknown as { __fails: number }).__fails++;
        return Promise.reject({ kind: "internal", message: "get_ui_info refusé (simulé)" });
      }
      return orig();
    };
  });
  await expect.poll(() => page.evaluate(() => (window as unknown as { __fails: number }).__fails), { timeout: 6000 }).toBe(1);
  // La relecture reprend : la compilation finie est vue.
  await expect(button(page)).toHaveText("Redémarrer", { timeout: 10_000 });
});

test("bouton tronqué : libellé complet en infobulle", async ({ page }) => {
  await open(page, "&core=waiting&force=0");
  const label = "Redémarrer quand même (les tours en cours seront perdus)";
  await expect(button(page)).toHaveAttribute("title", label);
});

test("attente du repos après un rechargement : la saisie modifiée est renvoyée à prepare_restart", async ({ page }) => {
  await open(page, "&core=waiting&force=600000");
  await page.reload();
  await page.waitForFunction(() => (window as unknown as W).__orch?.store.status === "Idle");
  await expect(core(page)).toContainText("en attente du repos");
  // Première relecture : référence ; puis la saisie change.
  await page.waitForTimeout(2600);
  await page.locator(PROMPT).fill("tapé après le rechargement");
  await expect
    .poll(
      () =>
        page.evaluate(() =>
          (window as unknown as W).__orchSelfUpdate!.calls
            .filter((c) => c.cmd === "prepare_restart")
            .map((c) => (c.args.state as { tabs: { draft: string }[] }).tabs[0].draft),
        ),
      { timeout: 8000 },
    )
    .toContain("tapé après le rechargement");
});
