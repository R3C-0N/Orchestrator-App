/// <reference types="node" />
// Ligne grise sans puce (`PlainRow`, « ⎿  … ») : le texte occupe toute la
// largeur de la ligne, et non la colonne du glyphe (2ch), où il se cassait à
// chaque caractère (étapes de l'agent d'amélioration). Même harnais que
// `startup.spec.ts`.
import { expect, test, type Page } from "@playwright/test";

const HARNESS = "/__startup-harness.html";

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

test("ligne grise : texte sur une seule ligne, sur toute la largeur", async ({ page }) => {
  await open(page, { fromArgs: false, launchError: null, omitted: 1200 });
  await expect(page.getByTestId("project-picker")).toContainText("proj");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("session-picker")).toContainText("Ma session");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  const row = page.getByTestId("plain-row");
  await expect(row).toHaveText("  ⎿  Début de l'historique omis (1200 lignes)");
  const m = await row.evaluate((e) => {
    const x = e.querySelector(".x") as HTMLElement;
    const lh = parseFloat(getComputedStyle(x).lineHeight);
    return { rowW: e.getBoundingClientRect().width, xW: x.getBoundingClientRect().width, h: x.getBoundingClientRect().height, lh };
  });
  expect(m.xW).toBeGreaterThan(m.rowW * 0.9);
  expect(m.h).toBeLessThan(m.lh * 1.5);
});
