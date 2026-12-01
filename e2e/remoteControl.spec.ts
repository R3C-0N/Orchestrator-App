/// <reference types="node" />
// J18 : accès mobile (Remote Control de claude.ai/code) en mode simulé
// (`MockCore.remoteControl`, scénarios `?rc=`). Bouton « accès mobile » de la
// ligne d'état et `/rc` : bulle (lien, QR code, Copier, Ouvrir, Couper) et
// antenne dans l'onglet ; nouveau clic, `/rc` ou « Couper » : « déconnectée
// sur claude.ai » ; bouton grisé si le CLI ne propose pas le pont et dans
// l'onglet d'amélioration ; refus lisible ; message tapé « sur le mobile »
// affiché une fois avec sa marque, écho des messages de l'app non dupliqué ;
// conversation déjà exposée : `reattach_session_id` renvoyé. Aucune boîte de
// dialogue du navigateur. Fermeture d'un onglet exposé et reconnexion après
// une reprise `--resume` : `tabs.spec.ts` (IPC simulé, vraies commandes).
import { expect, test, type Page } from "@playwright/test";

const PROMPT = '[data-testid="prompt"] textarea[aria-label="Message"]';
const PALETTE = '[data-testid="palette"]';
const TOGGLE = '[data-testid="remote-toggle"]';
const BUBBLE = '[data-testid="remote-access"]';
const ANTENNA = '[data-testid="tab-remote"]';
const URL_RE = /^https:\/\/claude\.ai\/code\/session_mock\d{4}$/;
const MOBILE_TEXT = "Message envoyé depuis le téléphone (simulé)";
const REMOTE_MARK = "depuis le mobile";

type Req = { enabled: boolean; name: string | null; reattach_session_id: string | null };
type Call = { cmd: string; args: Record<string, unknown> };
type Row = { kind: string; text?: string; origin?: string };
type Orch = {
  store: { status: string; rows: Row[]; bridge: { state: string; sessionUrl: string | null } | null };
  calls: Call[];
  mock: { remoteControlCalls: Req[]; bridge: string | null; streaming: boolean };
  remote: () => { bridge: unknown; open: boolean; available: boolean | null; table: Record<string, { bridgeSessionId: string; name: string }> };
};

/** Table de reconnexion lue par l'app (`localStorage`). */
const table = (page: Page) => page.evaluate(() => (window as unknown as { __orch: Orch }).__orch.remote().table);
/** Requêtes `remote_control` reçues par le cœur simulé, dans l'ordre. */
const rcCalls = (page: Page) =>
  page.evaluate(() => (window as unknown as { __orch: Orch }).__orch.mock.remoteControlCalls);
const appCalls = (page: Page, cmd: string) =>
  page.evaluate((c) => (window as unknown as { __orch: Orch }).__orch.calls.filter((x) => x.cmd === c).map((x) => x.args), cmd);
const rows = (page: Page) =>
  page.evaluate(() =>
    (window as unknown as { __orch: Orch }).__orch.store.rows.map((r) => ({ kind: r.kind, text: r.text ?? "", origin: r.origin ?? null })),
  );

/** Ouvre l'app simulée (scénario `rc`) et compte les `dialog` du navigateur. */
async function open(page: Page, query = "") {
  const dialogs: string[] = [];
  page.on("dialog", (d) => {
    dialogs.push(d.type());
    void d.dismiss();
  });
  await page.goto(`/?mock=demo&rows=0&rate=400${query}`);
  await page.waitForFunction(() => (window as unknown as { __orch?: Orch }).__orch?.store.status === "Idle");
  await expect(page.locator(PROMPT)).toBeFocused();
  return dialogs;
}

/** Pont actif et téléphone « connecté » : bulle avec le lien, QR code, antenne verte. */
async function expectConnected(page: Page) {
  await expect(page.locator(BUBBLE)).toBeVisible();
  await expect(page.getByTestId("remote-url")).toHaveValue(URL_RE);
  await expect(page.getByTestId("remote-qr")).toBeVisible();
  await expect(page.locator(ANTENNA)).toHaveAttribute("data-tone", "connected");
  await expect(page.locator(TOGGLE)).toHaveAttribute("data-state", "connected");
}

/** Coupure acceptée : antenne retirée, « déconnectée sur claude.ai », entrée de reconnexion effacée. */
async function expectCut(page: Page) {
  await expect(page.locator(ANTENNA)).toHaveCount(0);
  await expect(page.getByText(/déconnectée/).first()).toBeVisible();
  await expect(page.locator(TOGGLE)).toHaveText("accès mobile");
  expect((await table(page))).toEqual({});
}

/** `/rc` par la palette (Entrée sur une entrée sans argument l'exécute). */
async function slashRc(page: Page) {
  await page.locator(PROMPT).focus();
  await page.keyboard.type("/rc");
  await expect(page.locator(`${PALETTE} [data-name="rc"]`)).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(page.locator(PROMPT)).toHaveValue("");
}

test.beforeEach(async ({ page }) => {
  // Chaque test part sans conversation exposée (table de reconnexion vide).
  await page.addInitScript(() => {
    if (!sessionStorage.getItem("rc-e2e-keep")) localStorage.removeItem("orchestrator.remoteControl");
  });
});

test("bouton : activation, bulle (lien, QR, Copier, Ouvrir), antenne, re-clic : déconnectée", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  const dialogs = await open(page, "&rc=ok");
  await expect(page.locator(TOGGLE)).toBeEnabled();
  await expect(page.locator(ANTENNA)).toHaveCount(0);

  await page.locator(TOGGLE).click();
  await expectConnected(page);
  const url = await page.getByTestId("remote-url").inputValue();
  // Nom « <projet> · <titre> », activation sans reconnexion.
  const [req] = await rcCalls(page);
  expect(req.enabled).toBe(true);
  expect(req.reattach_session_id).toBeNull();
  expect(req.name).toMatch(/ · /);
  expect(await appCalls(page, "remote_control")).toHaveLength(1);
  // Entrée de reconnexion mémorisée (`session_id` du CLI → `cse_…`).
  const before = await table(page);
  expect(Object.values(before).map((e) => e.bridgeSessionId)).toEqual(["cse_mock0001"]);

  // Copier : le lien dans le presse-papiers.
  await page.getByTestId("remote-copy").click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(url);
  // Ouvrir : journalisé, rien n'est ouvert.
  await page.getByTestId("remote-open").click();
  expect(await appCalls(page, "open_url")).toEqual([{ url }]);

  // Échap ferme la bulle sans couper ; « lien » la rouvre.
  await page.locator(BUBBLE).press("Escape");
  await expect(page.locator(BUBBLE)).toHaveCount(0);
  await expect(page.locator(ANTENNA)).toHaveAttribute("data-tone", "connected");
  await page.getByTestId("remote-show").click();
  await expect(page.getByTestId("remote-url")).toHaveValue(url);

  // Re-clic sur le bouton : coupure.
  await expect(page.locator(TOGGLE)).toHaveText("couper l'accès mobile");
  await page.locator(TOGGLE).click();
  await expectCut(page);
  expect((await rcCalls(page)).map((r) => r.enabled)).toEqual([true, false]);
  expect(dialogs).toEqual([]);
});

test("/rc active puis coupe ; « Couper » de la bulle coupe aussi", async ({ page }) => {
  const dialogs = await open(page, "&rc=ok");
  await slashRc(page);
  await expectConnected(page);
  // `/rc` est local : jamais envoyé au CLI.
  expect(await appCalls(page, "send_message")).toEqual([]);
  await slashRc(page);
  await expectCut(page);

  await page.locator(TOGGLE).click();
  await expectConnected(page);
  await page.getByTestId("remote-cut").click();
  await expectCut(page);
  expect((await rcCalls(page)).map((r) => r.enabled)).toEqual([true, false, true, false]);
  expect(dialogs).toEqual([]);
});

test("bouton grisé si le CLI ne propose pas le pont, avec la raison", async ({ page }) => {
  const dialogs = await open(page, "&rc=unavailable");
  await expect(page.locator(TOGGLE)).toBeDisabled();
  await expect(page.locator(TOGGLE)).toHaveAttribute("title", /.+/);
  expect(await page.locator(TOGGLE).getAttribute("title")).not.toMatch(/^Piloter/);
  // `/rc` grisé dans la palette ; rien n'est envoyé.
  await page.keyboard.type("/rc");
  await expect(page.locator(`${PALETTE} [data-name="rc"]`)).toHaveAttribute("aria-disabled", "true");
  await page.keyboard.press("Enter");
  expect(await rcCalls(page)).toEqual([]);
  expect(dialogs).toEqual([]);
});

test("onglet d'amélioration : bouton grisé, jamais exposé", async ({ page }) => {
  const dialogs = await open(page, "&rc=ok&step=400");
  await page.keyboard.type("/amel");
  await expect(page.locator(`${PALETTE} [data-name="ameliorer"]`)).toBeVisible();
  await page.keyboard.press("Tab");
  await page.keyboard.type("essai accès mobile");
  await page.keyboard.press("Enter");
  await expect(page.locator('[data-testid="tab"][data-kind="improve"] [role="tab"]')).toHaveAttribute("aria-selected", "true");
  const toggle = page.locator(TOGGLE);
  if ((await toggle.count()) > 0) await expect(toggle).toBeDisabled();
  await page.locator(PROMPT).focus();
  await page.keyboard.type("/rc");
  const entry = page.locator(`${PALETTE} [data-name="rc"]`);
  if ((await entry.count()) > 0) await expect(entry).toHaveAttribute("aria-disabled", "true");
  await page.keyboard.press("Escape");
  expect(await rcCalls(page)).toEqual([]);
  expect(dialogs).toEqual([]);
});

test("refus du CLI : erreur lisible, antenne rouge, pas de boîte de dialogue", async ({ page }) => {
  const dialogs = await open(page, "&rc=refuse");
  await page.locator(TOGGLE).click();
  await expect(page.getByTestId("remote-error")).toHaveText("Accès mobile impossible depuis une session distante");
  await expect(page.locator(ANTENNA)).toHaveAttribute("data-tone", "error");
  await expect(page.getByTestId("remote-url")).toHaveCount(0);
  // Rien de mémorisé pour la reconnexion.
  expect((await table(page))).toEqual({});
  // Le bouton reste utilisable (nouvel essai).
  await expect(page.locator(TOGGLE)).toBeEnabled();
  expect(dialogs).toEqual([]);
});

test("délai dépassé : erreur lisible ; réponse lente : bouton occupé puis pont prêt", async ({ page }) => {
  await open(page, "&rc=failed");
  await page.locator(TOGGLE).click();
  await expect(page.getByTestId("remote-error")).toContainText("pas de réponse du CLI en 30 s");
  await expect(page.locator(ANTENNA)).toHaveAttribute("data-tone", "error");

  const dialogs = await open(page, "&rc=slow&rcMs=1500");
  await page.locator(TOGGLE).click();
  await expect(page.locator(ANTENNA)).toHaveAttribute("data-tone", "pending");
  await expect(page.locator(TOGGLE)).toBeDisabled();
  await expectConnected(page);
  await expect(page.locator(TOGGLE)).toBeEnabled();
  expect(dialogs).toEqual([]);
});

test("pont perdu : antenne rouge, état `disconnected`", async ({ page }) => {
  await open(page, "&rc=drop");
  await page.locator(TOGGLE).click();
  await expectConnected(page);
  await expect(page.locator(ANTENNA)).toHaveAttribute("data-tone", "error");
  await expect(page.locator(TOGGLE)).toHaveAttribute("data-state", "disconnected");
});

test("message du mobile : affiché une fois avec sa marque ; écho de l'app non dupliqué", async ({ page }) => {
  const dialogs = await open(page, "&rc=mobile");
  await page.locator(TOGGLE).click();
  await expectConnected(page);
  // Message tapé sur le téléphone : une ligne `user` d'origine `Remote`, suivie de la marque.
  await expect.poll(async () => (await rows(page)).filter((r) => r.text === MOBILE_TEXT).length).toBe(1);
  const all = await rows(page);
  const i = all.findIndex((r) => r.text === MOBILE_TEXT);
  expect(all[i]).toMatchObject({ kind: "user", origin: "Remote" });
  expect(all[i + 1]).toMatchObject({ kind: "plain", text: REMOTE_MARK });
  await expect(page.getByText(MOBILE_TEXT)).toHaveCount(1);
  await expect(page.getByText(REMOTE_MARK)).toHaveCount(1);
  await page.waitForFunction(() => (window as unknown as { __orch: Orch }).__orch.store.status === "Idle");

  // Message tapé dans l'app : écho `Replay` du CLI (même `uuid`) ignoré.
  await page.locator(PROMPT).focus();
  await page.locator(PROMPT).fill("message tapé dans l'app");
  await page.locator(PROMPT).press("Enter");
  // Attendre que le message soit dans le fil, puis le repos : `Idle` seul
  // pouvait se lire avant même le début du tour (course, ligne vide ; même
  // piège que `turnDone` de `input.spec.ts`).
  await expect.poll(async () => (await rows(page)).some((r) => r.text === "message tapé dans l'app")).toBe(true);
  await page.waitForFunction(() => (window as unknown as { __orch: Orch }).__orch.store.status === "Idle");
  const after = await rows(page);
  expect(after.filter((r) => r.text === "message tapé dans l'app")).toEqual([
    { kind: "user", text: "message tapé dans l'app", origin: "Typed" },
  ]);
  expect(after.filter((r) => r.text === MOBILE_TEXT)).toHaveLength(1);
  expect(after.filter((r) => r.text === REMOTE_MARK)).toHaveLength(1);
  expect(dialogs).toEqual([]);
});

test("conversation déjà exposée : la réactivation renvoie le même `cse_…` (même lien)", async ({ page }) => {
  await open(page, "&rc=ok");
  await page.locator(TOGGLE).click();
  await expectConnected(page);
  const url = await page.getByTestId("remote-url").inputValue();
  const before = await table(page);
  expect(Object.values(before)).toHaveLength(1);

  // Rechargement (app fermée puis rouverte, sans coupure) : l'entrée est gardée.
  await page.evaluate(() => sessionStorage.setItem("rc-e2e-keep", "1"));
  const dialogs = await open(page, "&rc=ok");
  expect(await table(page)).toEqual(before);
  await page.locator(TOGGLE).click();
  await expectConnected(page);
  const [req] = await rcCalls(page);
  expect(req).toMatchObject({ enabled: true, reattach_session_id: "cse_mock0001" });
  await expect(page.getByTestId("remote-url")).toHaveValue(url);
  await page.evaluate(() => sessionStorage.removeItem("rc-e2e-keep"));
  expect(dialogs).toEqual([]);
});

test("double clic sur le bouton : une seule activation envoyée", async ({ page }) => {
  // Réponse retardée : le second clic arrive pendant la requête.
  const dialogs = await open(page, "&rc=ok&rcMs=400");
  await page.locator(TOGGLE).dblclick();
  await expectConnected(page);
  // Deux clics dans la même tâche, avant tout rendu (bouton pas encore grisé).
  await page.locator(TOGGLE).evaluate((b: HTMLButtonElement) => {
    b.click();
    b.click();
  });
  await expectCut(page);
  const sent = (await appCalls(page, "remote_control")).map((a) => (a.req as Req).enabled);
  expect(sent).toEqual([true, false]);
  expect((await rcCalls(page)).map((r) => r.enabled)).toEqual([true, false]);
  expect(dialogs).toEqual([]);
});

test("lien hors de claude.ai : signalé, ni QR code ni « Ouvrir »", async ({ page }) => {
  const dialogs = await open(page, "&rc=badurl");
  await page.locator(TOGGLE).click();
  await expect(page.locator(ANTENNA)).toHaveAttribute("data-tone", "connected");
  await expect(page.getByTestId("remote-url-unknown")).toBeVisible();
  await expect(page.getByTestId("remote-qr")).toHaveCount(0);
  const openBtn = page.getByTestId("remote-open");
  if ((await openBtn.count()) > 0) await expect(openBtn).toBeDisabled();
  await expect(page.getByTestId("remote-url")).toHaveCount(0);
  expect(await appCalls(page, "open_url")).toEqual([]);
  // Coupure toujours possible.
  await page.getByTestId("remote-cut").click();
  await expectCut(page);
  expect(dialogs).toEqual([]);
});
