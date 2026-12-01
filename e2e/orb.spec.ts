/// <reference types="node" />
// Orbe des fichiers vus (J20 étape B, décision 29), en mode simulé avec le
// scénario `?orb=basic` (`MockCore.orbScenario`) : grande orbe dans la place
// libre de la colonne des agents (petite orbe au pied si elle manque), rendu
// 3D chargé après le démarrage, clic → onglet « Orbe » (un seul), fiche d'un fichier
// (sélection par le crochet `__orch.orb().select`, sans dépendre de WebGL),
// Échap ferme la fiche, actions de la fiche, fermeture de l'onglet.
import { mkdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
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
  // Crochet de test posé au montage : l'attendre (l'orbe peut être visible avant).
  await page.waitForFunction(() => typeof (window as unknown as { __orch?: { orb?: unknown } }).__orch?.orb === "function");
  await expect(page.getByTestId("mini-orb")).toBeVisible();
  await expect.poll(async () => (await hook(page)).paths).toContain("src/App.svelte");
}

test("grande orbe : la place libre sous les groupes, suit la fenêtre ; petite orbe au pied si la place manque", async ({ page }) => {
  await ready(page);
  const col = page.getByTestId("agent-column");
  const slot = col.getByTestId("orb-slot");
  const orb = col.getByTestId("mini-orb");
  await expect(orb).toHaveAttribute("data-size", "large");
  const fits = async () => {
    const s = (await slot.boundingBox())!;
    const o = (await orb.boundingBox())!;
    const g = (await col.locator(".groups").boundingBox())!;
    const f = (await col.locator(".foot").boundingBox())!;
    return { s, o, g, f };
  };
  let { s, o, g, f } = await fits();
  // Le plus grand cercle qui tient (marge de 24 px), borné à 420.
  const want = Math.floor(Math.min(Math.min(s.width, s.height) - 48, 420) / 2) * 2;
  expect(Math.abs(o.width - want)).toBeLessThanOrEqual(1);
  expect(o.width).toBe(o.height);
  // Entre les groupes et le pied, centrée ; le résumé reste au pied, seul.
  expect(o.y).toBeGreaterThanOrEqual(g.y + g.height - 1);
  expect(o.y + o.height).toBeLessThanOrEqual(f.y + 1);
  expect(Math.abs(o.x + o.width / 2 - (s.x + s.width / 2))).toBeLessThan(2);
  await expect(col.locator(".foot").getByTestId("mini-orb")).toHaveCount(0);
  await expect(col.getByTestId("agent-count")).toBeVisible();

  // Fenêtre moins haute : l'orbe rapetisse avec la place.
  const before = o.width;
  await page.setViewportSize({ width: 1100, height: 600 });
  await expect.poll(async () => (await orb.boundingBox())!.width).toBeLessThan(before);
  ({ s, o } = await fits());
  expect(Math.abs(o.width - Math.floor(Math.min(Math.min(s.width, s.height) - 48, 420) / 2) * 2)).toBeLessThanOrEqual(1);

  // Plus de place : petite orbe au pied, sur la ligne du résumé.
  await page.setViewportSize({ width: 1100, height: 330 });
  await expect(col.locator(".foot").getByTestId("mini-orb")).toHaveAttribute("data-size", "small");
  await expect(slot.getByTestId("mini-orb")).toHaveCount(0);
  const small = (await col.locator(".foot").getByTestId("mini-orb").boundingBox())!;
  const summary = (await col.getByTestId("agent-count").boundingBox())!;
  expect(small.width).toBe(56);
  expect(Math.abs(summary.y + summary.height / 2 - (small.y + small.height / 2))).toBeLessThan(6);

  // La place revient : la grande orbe aussi.
  await page.setViewportSize({ width: 1100, height: 760 });
  await expect(col.getByTestId("orb-slot").getByTestId("mini-orb")).toHaveAttribute("data-size", "large");
});

test("grande orbe : glisser la fait tourner sans ouvrir l'onglet ; un clic l'ouvre", async ({ page }) => {
  await ready(page);
  const orb = page.getByTestId("orb-slot").getByTestId("mini-orb");
  await expect(orb.locator("canvas")).toHaveCount(1, { timeout: 15_000 });
  const b = (await orb.boundingBox())!;
  await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2);
  await page.mouse.down();
  await page.mouse.move(b.x + b.width / 2 + 40, b.y + b.height / 2 + 10, { steps: 6 });
  await page.mouse.up();
  await page.waitForTimeout(200);
  expect((await hook(page)).open).toBe(false);
  await orb.click();
  await expect(page.getByTestId("orb-tab")).toBeVisible();
});

test("grande orbe au clavier : Tab jusqu'à elle, Entrée ouvre l'onglet « Orbe »", async ({ page }) => {
  await ready(page);
  const orb = page.getByTestId("orb-slot").getByTestId("mini-orb");
  await expect(orb).toHaveAttribute("data-size", "large");
  const focused = () => orb.evaluate((el) => el === document.activeElement);
  let reached = false;
  for (let i = 0; i < 60 && !reached; i++) {
    await page.keyboard.press("Tab");
    reached = await focused();
  }
  expect(reached).toBe(true);
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("orb-tab")).toBeVisible();
  expect((await hook(page)).active).toBe(true);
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

/**
 * Requêtes du rendu 3D : modules du serveur de développement
 * (`graph3d/Orb.svelte`, `engine.ts`, `three` pré-optimisé) **et** morceau du
 * build de production (`assets/Orb-<empreinte>.js`, qui contient `three`).
 */
const ORB_3D_REQUEST = /graph3d\/(Orb\.svelte|engine\.ts)|node_modules\/\.vite\/deps\/three|\/assets\/(Orb|engine|three)-[^/]*\.js/;

test("petite orbe sans visite en direct : sphère CSS, `three` pas chargé", async ({ page }) => {
  const loaded: string[] = [];
  const all: string[] = [];
  page.on("request", (r) => {
    all.push(r.url());
    if (ORB_3D_REQUEST.test(r.url())) loaded.push(r.url());
  });
  // Fenêtre basse : pas de place pour la grande orbe.
  await page.setViewportSize({ width: 1100, height: 330 });
  await page.goto("/?mock=demo&rows=40");
  const orb = page.getByTestId("mini-orb");
  await expect(orb).toHaveAttribute("data-size", "small");
  // L'historique simulé contient des appels d'outils (visites rejouées) : des nœuds, pas de rendu 3D.
  await expect(orb).not.toHaveAttribute("data-nodes", "0");
  await page.waitForTimeout(2500);
  await expect(orb.locator("canvas")).toHaveCount(0);
  // L'écoute a bien vu le démarrage (sinon la liste vide ne prouverait rien).
  expect(all.some((u) => /\/src\/main\.ts|\/assets\/index-[^/]*\.js/.test(u))).toBe(true);
  expect(loaded).toEqual([]);
});

test("grande orbe sans visite en direct : rendu 3D chargé après le démarrage, nœuds rejoués visibles", async ({ page }) => {
  const loaded: string[] = [];
  page.on("request", (r) => {
    if (ORB_3D_REQUEST.test(r.url())) loaded.push(r.url());
  });
  await page.goto("/?mock=demo&rows=40");
  const orb = page.getByTestId("orb-slot").getByTestId("mini-orb");
  await expect(orb).toHaveAttribute("data-size", "large");
  await expect(orb).not.toHaveAttribute("data-nodes", "0");
  await expect(orb.locator("canvas")).toHaveCount(1, { timeout: 15_000 });
  await expect(orb.getByTestId("mini-orb-gl")).toHaveAttribute("data-active", "true");
  expect(loaded.length).toBeGreaterThan(0);
  // Demandé après la fin du démarrage (`ui_ready`), jamais pendant.
  const t = await page.evaluate(
    () => (window as unknown as { __orch: { orb: () => { loadTimes: { startupAt: number | null; requestedAt: number | null } } } }).__orch.orb().loadTimes,
  );
  expect(t.startupAt).not.toBeNull();
  expect(t.requestedAt).not.toBeNull();
  expect(t.requestedAt!).toBeGreaterThanOrEqual(t.startupAt!);
});

test("grande orbe : dessin continu discret, sans se figer ; silence pendant la frappe", async ({ page }) => {
  // Demande du 2026-12-01 : « l'orbe a tendance à se figer au bout de quelques
  // secondes, il faut repasser la souris dessus pour la relancer ».
  await page.goto("/?mock=demo&rows=40&orbMs=100"); // `orbScenario("live")` : 40 visites en 4 s
  const orb = page.getByTestId("orb-slot").getByTestId("mini-orb");
  await expect(orb).toHaveAttribute("data-size", "large");
  await expect(orb.getByTestId("mini-orb-gl")).toHaveAttribute("data-active", "true", { timeout: 15_000 });
  const view = orb.locator(".orb");
  const frames = async () => Number((await view.getAttribute("data-frames")) ?? "0");
  // Bien après les 3,5 s d'un réveil : elle dessine toujours, mais pas à la cadence de l'écran.
  await page.waitForTimeout(5000);
  const a = await frames();
  await page.waitForTimeout(3000);
  const b = await frames();
  expect(b - a).toBeGreaterThan(15);
  expect(b - a).toBeLessThan(3 * 32);
  // Frappe dans la saisie : plus aucune image tant qu'on tape.
  const prompt = page.locator('[data-testid="prompt"] textarea[aria-label="Message"]');
  await prompt.click();
  await page.keyboard.type("a");
  await page.waitForTimeout(1100);
  const c = await frames();
  for (let i = 0; i < 12; i++) {
    await page.keyboard.type("b");
    await page.waitForTimeout(150);
  }
  expect(await frames()).toBe(c);
  // Afflux d'événements du flux pendant la frappe : la lueur attend la fin de la frappe.
  await page.evaluate(() => (window as unknown as { __orch: { mock: { orbScenario: (s: string) => void } } }).__orch.mock.orbScenario("live"));
  const d = await frames();
  for (let i = 0; i < 12; i++) {
    await page.keyboard.type("c");
    await page.waitForTimeout(150);
  }
  expect(await frames()).toBe(d);
  // Puis elle reprend (réveil reporté à la fin du silence).
  await expect.poll(frames, { timeout: 5000 }).toBeGreaterThan(d + 10);
  // Fenêtre qui perd le focus : plus d'image au repos ; reprise au retour du focus.
  await page.waitForTimeout(6000); // fin du flux et des réveils
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await page.waitForTimeout(1200);
  const e = await frames();
  await page.waitForTimeout(2500);
  expect(await frames()).toBe(e);
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect.poll(frames, { timeout: 5000 }).toBeGreaterThan(e + 10);
});

test("grande orbe : tourne au lancement même si `document.hasFocus()` est faux (WebView2 sans clic)", async ({ page }) => {
  await page.addInitScript(() => {
    Document.prototype.hasFocus = () => false;
  });
  await page.goto("/?mock=demo&rows=40");
  const orb = page.getByTestId("orb-slot").getByTestId("mini-orb");
  await expect(orb.getByTestId("mini-orb-gl")).toHaveAttribute("data-active", "true", { timeout: 15_000 });
  expect(await page.evaluate(() => document.hasFocus())).toBe(false);
  const view = orb.locator(".orb");
  const frames = async () => Number((await view.getAttribute("data-frames")) ?? "0");
  await page.waitForTimeout(5000);
  const a = await frames();
  await page.waitForTimeout(3000);
  expect((await frames()) - a).toBeGreaterThan(15);
});

test("motif des requêtes du rendu 3D : développement et build de production", () => {
  for (const u of [
    "http://localhost:1430/src/lib/graph3d/Orb.svelte",
    "http://localhost:1430/src/lib/graph3d/engine.ts?t=1",
    "http://localhost:1430/node_modules/.vite/deps/three.js?v=abc",
    "http://tauri.localhost/assets/Orb-3zOBpG7t.js",
  ])
    expect(ORB_3D_REQUEST.test(u), u).toBe(true);
  for (const u of ["http://tauri.localhost/assets/index-CM0254AU.js", "http://tauri.localhost/assets/Orb-CdhHzDDR.css", "http://localhost:1430/src/lib/components/orb/MiniOrb.svelte"])
    expect(ORB_3D_REQUEST.test(u), u).toBe(false);
});

type Busy = {
  store: { status: string };
  mock: { send(text: string, replyChars?: number): void };
  calls: { cmd: string }[];
};
const orch = (page: Page) => page.evaluate(() => {
  const o = (window as unknown as { __orch: Busy }).__orch;
  return { status: o.store.status, interrupts: o.calls.filter((c) => c.cmd === "interrupt").length };
});

test("onglet « Orbe » : Échap ne coupe pas le tour, Ctrl+C l'interrompt, Ctrl+K ouvre la palette", async ({ page }) => {
  await ready(page);
  await page.getByTestId("mini-orb").click();
  await expect(page.getByTestId("orb-tab")).toBeVisible();
  await page.evaluate(() => (window as unknown as { __orch: Busy }).__orch.mock.send("tour long", Infinity));
  await expect.poll(async () => (await orch(page)).status).toBe("Streaming");

  // Échap sans fiche : rien (ni interruption ni changement d'onglet).
  await page.keyboard.press("Escape");
  await page.waitForTimeout(200);
  expect(await orch(page)).toEqual({ status: "Streaming", interrupts: 0 });
  expect((await hook(page)).active).toBe(true);

  // Échap avec la fiche ouverte : la ferme seulement.
  expect(await select(page, "src/App.svelte")).toBe(true);
  await expect(page.getByTestId("orb-card")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("orb-card")).toHaveCount(0);
  expect((await orch(page)).interrupts).toBe(0);

  // Ctrl+C : interrompt la conversation suivie, l'orbe reste affichée.
  await page.keyboard.press("Control+c");
  await expect.poll(async () => (await orch(page)).status, { timeout: 3000 }).toBe("Idle");
  expect((await orch(page)).interrupts).toBe(1);
  expect((await hook(page)).active).toBe(true);

  // Ctrl+K : retour à la conversation, palette ouverte ; l'onglet « Orbe » reste ouvert.
  await page.keyboard.press("Control+k");
  await expect(page.getByTestId("palette")).toBeVisible();
  expect(await hook(page)).toMatchObject({ open: true, active: false });
});

test("glisser un onglet sur l'onglet « Orbe » : il passe en dernière place, l'orbe reste en fin de barre", async ({ page }) => {
  await ready(page);
  await page.getByTestId("tab-new").click();
  await page.locator('[data-testid="tab"][data-kind="conversation"]').first().getByRole("tab").click();
  await page.getByTestId("mini-orb").click();
  const tabs = page.getByTestId("tab");
  await expect(tabs).toHaveCount(3);
  const ids = () => tabs.evaluateAll((els) => els.map((e) => `${e.getAttribute("data-kind")}:${e.getAttribute("data-tab-id")}`));
  const before = await ids();
  expect(before[2]).toMatch(/^orb:/);

  const a = (await tabs.nth(0).boundingBox())!;
  const o = (await tabs.nth(2).boundingBox())!;
  await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2);
  await page.mouse.down();
  await page.mouse.move(a.x + a.width / 2 + 20, a.y + a.height / 2, { steps: 4 });
  await page.mouse.move(o.x + o.width - 4, o.y + o.height / 2, { steps: 8 });
  // L'indication de dépôt est sur le dernier onglet de conversation, pas sur l'orbe.
  await expect(tabs.nth(1)).toHaveClass(/drop-after/);
  await expect(tabs.nth(2)).not.toHaveClass(/drop-after/);
  await page.mouse.up();
  await expect.poll(ids).toEqual([before[1], before[0], before[2]]);

  // L'onglet « Orbe » lui-même ne se glisse pas.
  const o2 = (await tabs.nth(2).boundingBox())!;
  const first = (await tabs.nth(0).boundingBox())!;
  await page.mouse.move(o2.x + o2.width / 2, o2.y + o2.height / 2);
  await page.mouse.down();
  await page.mouse.move(first.x + 4, first.y + first.height / 2, { steps: 8 });
  await page.mouse.up();
  await expect.poll(ids).toEqual([before[1], before[0], before[2]]);
});

/**
 * Captures de la colonne avec la grande orbe, thèmes clair et sombre (dossier
 * non versionné `.claude-work/graph3d/`, à regarder à la main).
 */
test("captures : colonne avec la grande orbe, clair et sombre", async ({ page }) => {
  const out = fileURLToPath(new globalThis.URL("../.claude-work/graph3d/", import.meta.url));
  mkdirSync(out, { recursive: true });
  for (const [name, url] of [
    ["direct", URL],
    ["reprise", "/?mock=demo&rows=40"],
  ] as const) {
    await page.goto(url);
    const col = page.getByTestId("agent-column");
    const orb = col.getByTestId("orb-slot").getByTestId("mini-orb");
    await expect(orb.locator("canvas")).toHaveCount(1, { timeout: 15_000 });
    await page.waitForTimeout(1500);
    for (const theme of ["sombre", "clair"] as const) {
      const now = await page.evaluate(() => document.documentElement.dataset.theme);
      if ((theme === "clair") !== (now === "light")) await page.getByTestId("theme-toggle").click();
      await page.waitForTimeout(300);
      await col.screenshot({ path: `${out}colonne-${name}-${theme}.png` });
    }
    // Taille moyenne (≈ 170 px) : fenêtre plus basse.
    await page.setViewportSize({ width: 1100, height: 520 });
    await page.waitForTimeout(800);
    await col.screenshot({ path: `${out}colonne-${name}-moyenne-clair.png` });
    await page.setViewportSize({ width: 1100, height: 760 });
    if ((await page.evaluate(() => document.documentElement.dataset.theme)) === "light") await page.getByTestId("theme-toggle").click();
  }
});
