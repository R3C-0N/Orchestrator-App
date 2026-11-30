/// <reference types="node" />
// Aperçu global (`Overview.svelte`) et réorganisation des onglets
// (`TabBar.svelte`), demande du 2026-11-30 : le bouton à quatre carrés ouvre
// une carte par onglet, un clic sur une carte affiche son onglet, Échap
// revient ; un onglet se glisse à une autre place, ou se déplace par
// Ctrl+Maj+← / →. `App.svelte` est monté tel quel, l'IPC Tauri est simulé
// (`startup.harness.ts`, comme `tabs.spec.ts`).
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

/** Deux onglets : la conversation de départ, puis un onglet neuf (sélecteur des projets). */
async function twoTabs(page: Page) {
  await open(page, { fromArgs: true, launchError: null });
  await expect(page.locator(PROMPT)).toBeEnabled();
  await page.getByTestId("tab-new").click();
  await expect(page.getByTestId("tab")).toHaveCount(2);
  await expect(page.getByTestId("project-picker")).toBeVisible();
}

const labels = (p: Page) => p.getByTestId("tab").locator(".label").allTextContents();

test("aperçu global : une carte par onglet, clic pour ouvrir, Échap pour revenir", async ({ page }) => {
  await twoTabs(page);
  const first = (await labels(page))[0];
  const button = page.getByTestId("tab-overview");
  await expect(button).toHaveAttribute("aria-pressed", "false");

  await button.click();
  await expect(button).toHaveAttribute("aria-pressed", "true");
  const cards = page.getByTestId("overview-card");
  await expect(cards).toHaveCount(2);
  await expect(page.getByTestId("overview-summary")).toContainText("2 onglets");
  await expect(cards.nth(0)).toContainText(first);
  await expect(cards.nth(1)).toContainText("Nouvel onglet");
  await expect(cards.nth(1)).toContainText("Choix du projet");
  // Aucun onglet n'est marqué actif pendant l'aperçu.
  await expect(page.getByRole("tab", { selected: true })).toHaveCount(0);

  // Clic sur la première carte : son onglet s'affiche, l'aperçu se ferme.
  await cards.nth(0).click();
  await expect(page.getByTestId("overview")).toHaveCount(0);
  await expect(page.getByTestId("tab").nth(0).getByRole("tab")).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(PROMPT)).toBeVisible();

  // Échap ferme l'aperçu sans changer d'onglet.
  await button.click();
  await expect(page.getByTestId("overview")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("overview")).toHaveCount(0);
  await expect(page.getByTestId("tab").nth(0).getByRole("tab")).toHaveAttribute("aria-selected", "true");
});

test("réorganisation des onglets : glisser, puis Ctrl+Maj+← / →", async ({ page }) => {
  await twoTabs(page);
  const before = await labels(page);
  expect(before[1]).toBe("Nouvel onglet");

  // Glisser le second onglet à gauche du premier.
  const tabs = page.getByTestId("tab");
  const a = (await tabs.nth(0).boundingBox())!;
  const b = (await tabs.nth(1).boundingBox())!;
  await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2);
  await page.mouse.down();
  await page.mouse.move(b.x + b.width / 2 - 20, b.y + b.height / 2, { steps: 4 });
  await page.mouse.move(a.x + 4, a.y + a.height / 2, { steps: 8 });
  await page.mouse.up();
  await expect.poll(() => labels(page)).toEqual([before[1], before[0]]);
  // Le glisser ne change pas l'onglet affiché (le nouveau reste actif).
  await expect(tabs.nth(0).getByRole("tab")).toHaveAttribute("aria-selected", "true");

  // Au clavier : Ctrl+Maj+→ sur l'onglet le ramène à droite.
  await tabs.nth(0).getByRole("tab").focus();
  await page.keyboard.press("Control+Shift+ArrowRight");
  await expect.poll(() => labels(page)).toEqual(before);
  await page.keyboard.press("Control+Shift+ArrowLeft");
  await expect.poll(() => labels(page)).toEqual([before[1], before[0]]);
});
