/// <reference types="node" />
// Orbe des fichiers vus (J20 étape B, décision 29), en mode simulé avec le
// scénario `?orb=basic` (`MockCore.orbScenario`) : petite orbe au pied de la
// colonne des agents, clic → onglet « Orbe » (un seul), fiche d'un fichier
// (sélection par le crochet `__orch.orb().select`, sans dépendre de WebGL),
// Échap ferme la fiche, actions de la fiche, fermeture de l'onglet.
import { expect, test, type Page } from "@playwright/test";

const URL = "/?mock=demo&rows=6&orb=basic";

type OrbHook = {
  open: boolean;
  active: boolean;
  selected: string | null;
  nodes: { id: string; path: string }[];
  select: (q: string) => boolean;
};

const hook = (page: Page) =>
  page.evaluate(() => {
    const o = (window as unknown as { __orch: { orb: () => OrbHook } }).__orch.orb();
    return { open: o.open, active: o.active, selected: o.selected, paths: o.nodes.map((n) => n.path) };
  });

async function select(page: Page, path: string): Promise<boolean> {
  return page.evaluate((p) => (window as unknown as { __orch: { orb: () => OrbHook } }).__orch.orb().select(p), path);
}

async function ready(page: Page) {
  await page.goto(URL);
  await expect(page.getByTestId("mini-orb")).toBeVisible();
  await expect.poll(async () => (await hook(page)).paths).toContain("src/App.svelte");
}

test("petite orbe au pied de la colonne des agents", async ({ page }) => {
  await ready(page);
  const col = page.getByTestId("agent-column");
  const orb = col.getByTestId("mini-orb");
  await expect(orb).toBeVisible();
  await expect(orb).not.toHaveAttribute("data-nodes", "0");
  // En bas de la colonne : sous les groupes, sur la ligne du résumé.
  const c = (await col.boundingBox())!;
  const o = (await orb.boundingBox())!;
  const g = (await col.locator(".groups").boundingBox())!;
  expect(o.y).toBeGreaterThanOrEqual(g.y + g.height - 1);
  expect(c.y + c.height - (o.y + o.height)).toBeLessThan(24);
  const summary = (await col.getByTestId("agent-count").boundingBox())!;
  expect(Math.abs(summary.y + summary.height / 2 - (o.y + o.height / 2))).toBeLessThan(6);
});

test("clic → onglet « Orbe » ; fiche d'un fichier ; Échap ; un seul onglet ; fermeture", async ({ page }) => {
  await ready(page);
  await page.getByTestId("mini-orb").click();
  const orbTab = page.locator('[data-testid="tab"][data-kind="orb"]');
  await expect(orbTab).toHaveCount(1);
  await expect(orbTab.getByRole("tab")).toHaveAttribute("aria-selected", "true");
  const view = page.getByTestId("orb-tab");
  await expect(view).toBeVisible();
  await expect(page.getByTestId("orb-title")).toHaveText("simulé : demo");
  // Légende : l'agent principal et le sous-agent du scénario.
  await expect(page.getByTestId("orb-legend")).toContainText("Agent principal");
  await expect(page.getByTestId("orb-legend")).toContainText("Explorer le moteur de l'orbe");

  // Fiche d'un fichier modifié.
  expect(await select(page, "src/App.svelte")).toBe(true);
  const card = page.getByTestId("orb-card");
  await expect(card).toBeVisible();
  await expect(page.getByTestId("orb-card-path")).toHaveText("C:\\projet\\src\\App.svelte");
  await expect(card.locator('[data-testid="orb-visit"][data-action="edit"]')).toHaveCount(1);
  await expect(page.getByTestId("orb-open")).toBeEnabled();

  // Action : « Ouvrir dans l'éditeur » (simulée), notée par le faux cœur.
  await page.getByTestId("orb-open").click();
  await expect(page.getByTestId("orb-notice")).toContainText("simulé");
  const calls = await page.evaluate(() => (window as unknown as { __orch: { calls: { cmd: string; args: unknown }[] } }).__orch.calls);
  expect(calls.filter((c) => c.cmd === "open_path")).toEqual([{ cmd: "open_path", args: { path: "c:/projet/src/App.svelte", mode: "open" } }]);

  // Visite déduite d'une commande (`cat README.md`) : signalée « probable ».
  expect(await select(page, "README.md")).toBe(true);
  await expect(card.locator('[data-testid="orb-visit"][data-probable="true"]')).toHaveCount(1);
  await expect(card).toContainText("probable");

  // Échap ferme la fiche, l'onglet reste.
  await page.keyboard.press("Escape");
  await expect(card).toHaveCount(0);
  await expect(view).toBeVisible();

  // Retour à la conversation : l'onglet « Orbe » reste ouvert, caché.
  await page.locator('[data-testid="tab"][data-kind="conversation"]').getByRole("tab").click();
  await expect(view).toBeHidden();
  await expect(orbTab).toHaveCount(1);
  await expect(page.locator('textarea[aria-label="Message"]')).toBeVisible();

  // Rouvrir : le même onglet passe au premier plan (jamais deux).
  await page.getByTestId("mini-orb").click();
  await expect(orbTab).toHaveCount(1);
  await expect(view).toBeVisible();
  expect((await hook(page)).active).toBe(true);

  // Fermeture par sa croix : retour à la conversation.
  await orbTab.getByTestId("tab-close").click();
  await expect(orbTab).toHaveCount(0);
  await expect(page.getByTestId("orb-tab")).toHaveCount(0);
  expect((await hook(page)).open).toBe(false);
});

test("onglet neuf sans conversation : l'orbe suit l'onglet actif (vide)", async ({ page }) => {
  await ready(page);
  await page.getByTestId("mini-orb").click();
  await expect(page.getByTestId("orb-tab")).toBeVisible();
  // Nouvel onglet (sélecteur des projets) : pas de petite orbe ; l'orbe le suit, vide.
  await page.getByTestId("tab-new").click();
  await expect(page.getByTestId("project-picker")).toBeVisible();
  await expect(page.getByTestId("mini-orb")).toHaveCount(0);
  await page.locator('[data-testid="tab"][data-kind="orb"]').getByRole("tab").click();
  await expect(page.getByTestId("orb-empty")).toBeVisible();
  await expect(page.getByTestId("orb-title")).toHaveText("Nouvel onglet");
  // Retour sur la conversation, puis sur l'orbe : elle la suit de nouveau.
  await page.locator('[data-testid="tab"][data-kind="conversation"]').first().getByRole("tab").click();
  await page.locator('[data-testid="tab"][data-kind="orb"]').getByRole("tab").click();
  await expect(page.getByTestId("orb-title")).toHaveText("simulé : demo");
  await expect.poll(async () => (await hook(page)).paths).toContain("README.md");
});

test("conversation sans visite en direct : sphère CSS, `three` pas chargé", async ({ page }) => {
  const loaded: string[] = [];
  page.on("request", (r) => {
    if (/graph3d\/(Orb\.svelte|engine\.ts)|node_modules\/.vite\/deps\/three/.test(r.url())) loaded.push(r.url());
  });
  await page.goto("/?mock=demo&rows=40");
  await expect(page.getByTestId("mini-orb")).toBeVisible();
  // L'historique simulé contient des appels d'outils (visites rejouées) : des nœuds, pas de rendu 3D.
  await expect(page.getByTestId("mini-orb")).not.toHaveAttribute("data-nodes", "0");
  await page.waitForTimeout(2500);
  await expect(page.getByTestId("mini-orb").locator("canvas")).toHaveCount(0);
  expect(loaded).toEqual([]);
});
