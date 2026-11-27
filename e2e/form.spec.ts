/// <reference types="node" />
// Formulaire dynamique natif (J19, étape C), en mode simulé (`?form=`) :
// encart à la place de l'appel `formulaire_ouvrir`, rappel au-dessus de la
// saisie, moteur (unique, multiple, classement, échelle, `si`, combinaison,
// « choisis pour moi », « plus tard », demande, synthèse, `[FIN]`), accusés,
// sous-agent qui attend (colonne des agents), mise à jour en direct sans
// perdre la saisie, annulation, agrandir et superposition, et isolation des
// visuels (iframe sandbox : ni IPC, ni réseau, ni navigation du parent).
import { expect, test, type Frame, type Page } from "@playwright/test";

type Call = { cmd: string; args: { form_id: string; answer: Record<string, unknown> } };
type W = Window & {
  __orch: {
    calls: Call[];
    mock: { formUpdate(id?: string, qid?: string): void; formRequeue(id?: string): void; formCancel(id?: string): void; formScenario(s: string): string[] };
    store: { forms: { list: { id: string; messages: { text: string }[] }[] } };
  };
};

const ENC = '[data-testid="form-encart"]';
const Q = '[data-testid="form-question"]';

async function open(page: Page, form: string, extra = "") {
  await page.goto(`/?mock=demo&rows=0&form=${form}&formMs=80${extra}`);
  await expect(page.locator(ENC).first()).toBeVisible();
}

const answers = (page: Page) =>
  page.evaluate(() => (window as unknown as W).__orch.calls.filter((c) => c.cmd === "answer_form").map((c) => c.args));

const texts = (page: Page, id = "f1") =>
  page.evaluate((id) => (window as unknown as W).__orch.store.forms.list.find((f) => f.id === id)!.messages.map((m) => m.text), id);

async function frameOf(page: Page, selector: string): Promise<Frame> {
  const el = page.locator(selector).first();
  await expect(el).toHaveAttribute("data-ready", "true");
  const f = await (await el.elementHandle())!.contentFrame();
  return f!;
}

test("fil principal : encart à la place de l'appel, réponse au clavier, accusé, question suivante", async ({ page }) => {
  await open(page, "main");
  // L'appel `formulaire_ouvrir` n'a pas de ligne à lui : l'encart le remplace.
  await expect(page.locator('[data-row-kind="tool"]')).toHaveCount(0);
  await expect(page.locator('[data-row-kind="form"]')).toHaveCount(1);
  await expect(page.locator('[data-testid="form-reminder-item"]')).toContainText("Interface de l'encart");
  await expect(page.locator(Q)).toHaveAttribute("data-q", "disposition");
  await expect(page.locator('[data-testid="form-progress"]')).toHaveText("0 / 4 réponses");
  // Visuels rendus dans leurs iframes (hauteur posée par la coquille).
  const fa = await frameOf(page, '[data-testid="form-option"][data-cle="A"] iframe');
  await expect(fa.locator(".maquette")).toBeVisible();
  // Touche 1 dans l'encart : choisir A ; la saisie de l'app n'en reçoit rien.
  await page.locator(ENC).focus();
  await page.keyboard.press("1");
  await expect.poll(() => answers(page)).toEqual([{ form_id: "f1", answer: { mode: "choix", q: "disposition", version: 1, cle: "A" } }]);
  await expect(page.locator('[data-testid="prompt"] textarea')).toHaveValue("");
  await expect.poll(() => texts(page)).toEqual(["[CHOIX] disposition : A (Encart dans le fil (recommandé)) ·m:m1"]);
  await expect(page.locator(Q)).toHaveAttribute("data-q", "fonctions", { timeout: 5000 });
  await expect(page.locator('[data-testid="form-progress"]')).toHaveText("1 / 4 réponses");
  // Retour : réponse actuelle, accusé de lecture et réponse de Claude dans le fil de la question.
  await page.keyboard.press("ArrowLeft");
  await expect(page.locator('[data-testid="form-current"]')).toContainText("A (Encart dans le fil (recommandé))");
  await expect(page.locator('[data-testid="form-read"]')).toContainText("✓ pris en compte");
  await expect(page.locator('[data-testid="form-reply"]')).toContainText("Noté");
});

test("moteur : multiple, classement, échelle, combinaison, plus tard, si, synthèse et FIN", async ({ page }) => {
  await open(page, "main");
  const q = page.locator(Q);
  // Combinaison sur la réponse unique.
  await page.getByTestId("form-combine").click();
  await page.locator('[data-testid="form-comb-text"][data-cle="A"]').fill("l'emplacement");
  await page.locator('[data-testid="form-comb-text"][data-cle="B"]').fill("l'animation");
  await page.getByTestId("form-comb-send").click();
  await expect(q).toHaveAttribute("data-q", "fonctions", { timeout: 5000 });
  // Multiple : bornes 2 à 3.
  await page.locator('[data-testid="form-option"][data-cle="A"] [data-testid="form-toggle"]').click();
  await page.getByTestId("form-validate").click();
  await expect(page.getByTestId("form-status")).toContainText("Il en faut entre 2 et 3.");
  await page.locator(ENC).focus();
  await page.keyboard.press("3");
  await expect(page.getByTestId("form-count")).toHaveText("2 retenues.");
  await page.getByTestId("form-validate").click();
  await expect(q).toHaveAttribute("data-q", "priorites", { timeout: 5000 });
  // Classement : C monte en tête.
  await page.locator('[data-testid="form-rank-item"][data-cle="C"] [data-testid="form-up"]').click();
  await page.locator('[data-testid="form-rank-item"][data-cle="C"] [data-testid="form-up"]').click();
  await page.getByTestId("form-validate").click();
  await expect(q).toHaveAttribute("data-q", "taille", { timeout: 5000 });
  // Échelle : visuel fonction de la valeur.
  await page.getByTestId("form-scale").fill("20");
  await expect(page.getByTestId("form-scale-value")).toHaveText("20");
  const fq = await frameOf(page, `${Q} iframe`);
  await expect(fq.locator(".boite")).toHaveText("Texte à 20 px");
  await page.getByTestId("form-validate").click();
  // La combinaison A + B ne satisfait pas `si: {disposition: B}`… si : B est dans les clés de la combinaison.
  await expect(q).toHaveAttribute("data-q", "vitesse", { timeout: 5000 });
  await page.getByTestId("form-later").click();
  await expect(page.getByTestId("form-synthesis")).toBeVisible();
  await expect(page.locator('[data-testid="form-synth-row"][data-q="vitesse"]')).toContainText("passée");
  await page.getByTestId("form-final-remark").fill("merci");
  await page.getByTestId("form-finish").click();
  await expect(page.getByTestId("form-status")).toContainText("✓ L'agent a pris en compte", { timeout: 5000 });
  expect(await texts(page)).toEqual([
    "[COMBINAISON] disposition : A + B. Détail : A → l'emplacement ; B → l'animation ·m:m1",
    "[CHOIX] fonctions : A (Superposition), C (Ralenti ×4) ·m:m2",
    "[CHOIX] priorites : classement C (Persistance) > A (Isolation des visuels) > B (Moteur complet) ·m:m3",
    "[CHOIX] taille : 20 px ·m:m4",
    "[FIN] 4/5 décisions validées. Remarque finale : merci ·m:m5",
  ]);
  // Rappel retiré : plus rien n'attend.
  await expect(page.locator('[data-testid="form-reminder-item"]')).toHaveCount(0);
  // Modifier depuis la synthèse : DÉCIDE-MODIFIÉ.
  await page.locator('[data-testid="form-synth-row"][data-q="fonctions"] [data-testid="form-goto"]').click();
  await page.getByTestId("form-decide").click();
  await expect.poll(() => texts(page).then((t) => t[5])).toBe(
    "[DÉCIDE-MODIFIÉ] fonctions : choisis pour moi (au lieu de : A (Superposition), C (Ralenti ×4)) ·m:m6",
  );
});

test("demande, aucune, remarque : messages sans réponse et réponse de l'agent", async ({ page }) => {
  await open(page, "main");
  await page.getByTestId("form-ask").click();
  await page.getByTestId("form-panel-text").fill("et une version repliée ?");
  await page.getByTestId("form-panel-send").click();
  await expect(page.getByTestId("form-status")).toContainText("✓ L'agent a pris en compte ton message.", { timeout: 5000 });
  await expect(page.getByTestId("form-status")).toContainText("j'ajoute une option D");
  await page.getByTestId("form-note").click();
  await page.getByTestId("form-panel-text").fill("garder le style terminal");
  await page.getByTestId("form-panel-send").click();
  await expect.poll(() => texts(page)).toEqual([
    "[DEMANDE] disposition : et une version repliée ? ·m:m1",
    "[NOTE] disposition : garder le style terminal ·m:m2",
  ]);
  await expect(page.locator(Q)).toHaveAttribute("data-q", "disposition");
  await expect(page.locator('[data-testid="form-message"]')).toHaveCount(2);
});

test("mise à jour en direct : la saisie reste, nouvelle version affichée à la demande, réponse redemandée", async ({ page }) => {
  await open(page, "main");
  await page.locator(ENC).focus();
  await page.keyboard.press("2");
  await expect(page.locator(Q)).toHaveAttribute("data-q", "fonctions", { timeout: 5000 });
  await page.getByTestId("form-prev").click();
  await page.getByTestId("form-ask").click();
  await page.getByTestId("form-panel-text").fill("brouillon en cours");
  await page.evaluate(() => (window as unknown as W).__orch.mock.formUpdate("f1"));
  await expect(page.getByTestId("form-update")).toBeVisible();
  await expect(page.locator(Q)).toHaveAttribute("data-version", "1");
  await expect(page.getByTestId("form-panel-text")).toHaveValue("brouillon en cours");
  await expect(page.getByTestId("form-annonce")).toContainText("option D");
  await expect(page.getByTestId("form-notice")).toContainText("Thème des visuels");
  await page.getByTestId("form-update-show").click();
  await expect(page.locator(Q)).toHaveAttribute("data-version", "2");
  await expect(page.getByTestId("form-panel-text")).toHaveValue("brouillon en cours");
  await expect(page.locator('[data-testid="form-option"]')).toHaveCount(4);
  await expect(page.getByTestId("form-obsolete")).toContainText("B (Panneau qui glisse)");
  await page.locator('[data-testid="form-option"][data-cle="D"] [data-testid="form-choose"]').click();
  await expect.poll(() => texts(page).then((t) => t[1])).toBe("[CHOIX] disposition (v2) : D (Encart replié) ·m:m2");
});

test("mise à jour en direct : une sélection multiple non validée compte comme saisie", async ({ page }) => {
  await open(page, "main");
  await page.locator(ENC).focus();
  await page.keyboard.press("1");
  await expect(page.locator(Q)).toHaveAttribute("data-q", "fonctions", { timeout: 5000 });
  await page.locator('[data-testid="form-option"][data-cle="A"] [data-testid="form-toggle"]').click();
  await expect(page.getByTestId("form-count")).toHaveText("1 retenue.");
  await page.evaluate(() => (window as unknown as W).__orch.mock.formUpdate("f1", "fonctions"));
  // Ancienne version gardée avec sa sélection, bandeau proposé.
  await expect(page.getByTestId("form-update")).toBeVisible();
  await expect(page.locator(Q)).toHaveAttribute("data-version", "1");
  await expect(page.getByTestId("form-count")).toHaveText("1 retenue.");
  await page.getByTestId("form-update-show").click();
  await expect(page.locator(Q)).toHaveAttribute("data-version", "2");
});

test("réponse faite sur une version remplacée : refusée, nouvelle version affichée, brouillon gardé", async ({ page }) => {
  await open(page, "main");
  await page.getByTestId("form-ask").click();
  await page.getByTestId("form-panel-text").fill("brouillon en cours");
  await page.evaluate(() => (window as unknown as W).__orch.mock.formUpdate("f1"));
  await expect(page.getByTestId("form-update")).toBeVisible();
  await expect(page.locator(Q)).toHaveAttribute("data-version", "1");
  // Choix sur la version 1 affichée : le cœur répond « réponse à redonner ».
  await page.locator('[data-testid="form-option"][data-cle="A"] [data-testid="form-choose"]').click();
  await expect(page.getByTestId("form-status")).toContainText("voici la nouvelle version");
  await expect(page.getByTestId("form-status")).toContainText("réponse à redonner");
  await expect(page.getByTestId("form-update")).toHaveCount(0);
  await expect(page.locator(Q)).toHaveAttribute("data-version", "2");
  await expect(page.locator('[data-testid="form-option"]')).toHaveCount(4);
  await expect(page.getByTestId("form-panel-text")).toHaveValue("brouillon en cours");
  expect(await texts(page)).toEqual([]);
});

test("sous-agent : en attente dans la colonne, réponse remise, annulation", async ({ page }) => {
  await open(page, "agent");
  await expect(page.getByTestId("form-call")).toHaveAttribute("data-state", "waiting");
  await expect(page.locator('[data-waiting="true"]')).toHaveCount(1);
  await expect(page.locator('[data-testid="form-reminder-item"]')).toContainText("l'agent attend ta réponse");
  await page.locator('[data-testid="form-option"][data-cle="C"] [data-testid="form-choose"]').click();
  // Remise : l'appel répond, puis l'agent rappelle `formulaire_attendre`.
  await expect(page.locator('[data-testid="form-read"]').first()).toBeHidden();
  await page.getByTestId("form-prev").click();
  await expect(page.locator('[data-testid="form-read"]')).toContainText("✓ pris en compte", { timeout: 5000 });
  await expect(page.getByTestId("form-call")).toHaveAttribute("data-state", "waiting");
  await page.evaluate(() => (window as unknown as W).__orch.mock.formCancel("f1"));
  await expect(page.getByTestId("form-call")).toHaveAttribute("data-state", "cancelled");
  await expect(page.locator('[data-waiting="true"]')).toHaveCount(0);
});

test("rappel au-dessus de la saisie : ramène à l'encart", async ({ page }) => {
  await page.goto(`/?mock=demo&rows=200&form=both&formMs=80`);
  await expect(page.locator('[data-testid="form-reminder-item"]')).toHaveCount(2);
  await page.locator('[data-testid="form-reminder-item"][data-form="f1"]').click();
  await expect(page.locator('[data-form-encart="f1"]')).toBeFocused();
  await expect(page.locator('[data-form-encart="f1"]')).toBeInViewport();
});

test("agrandir, comparer en superposition, rejouer et ralenti", async ({ page }) => {
  await open(page, "main");
  const b = page.locator('[data-testid="form-option"][data-cle="B"]');
  await expect(b.getByTestId("form-replay")).toBeVisible();
  await b.getByTestId("form-slow").click();
  await expect(b.getByTestId("form-slow")).toHaveClass(/sel/);
  const fb = await frameOf(page, '[data-testid="form-option"][data-cle="B"] iframe');
  await expect.poll(() => fb.evaluate(() => document.getAnimations().map((a) => a.playbackRate))).toEqual([0.25]);
  await b.getByTestId("form-zoom").click();
  const ov = page.getByTestId("form-overlay");
  await expect(ov).toBeVisible();
  await page.getByTestId("form-ov-compare").selectOption({ label: "A — Encart dans le fil (recommandé)" });
  await expect(page.getByTestId("form-ov-under")).toBeVisible();
  await page.getByTestId("form-ov-x").fill("30");
  await expect(page.locator('[data-testid="form-overlay"] .pile')).toHaveAttribute("style", /--x: 30%/);
  const under = await frameOf(page, '[data-testid="form-ov-under"] iframe');
  await expect(under.locator(".maquette")).toBeVisible();
  // Dialogue modal : Tab et Maj+Tab bouclent sans sortir de l'agrandissement.
  const inOverlay = () => page.evaluate(() => !!document.activeElement?.closest('[data-testid="form-overlay"]'));
  await page.getByTestId("form-ov-close").focus();
  for (let i = 0; i < 20; i++) {
    await page.keyboard.press("Tab");
    expect(await inOverlay()).toBe(true);
  }
  await page.getByTestId("form-ov-prev").focus();
  await page.keyboard.press("Shift+Tab");
  await expect(page.getByTestId("form-ov-x")).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(page.getByTestId("form-ov-prev")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(ov).toHaveCount(0);
  // Échap a fermé l'agrandissement, pas interrompu la session ; le focus revient au bouton d'origine.
  await expect(page.locator(ENC)).toBeVisible();
  await expect(b.getByTestId("form-zoom")).toBeFocused();
});

test("isolation des visuels : ni IPC, ni réseau, ni navigation du parent", async ({ page }) => {
  // Chromium signale les chargements refusés par la CSP (`requestfailed`,
  // raison `csp`) : aucun ne doit recevoir de réponse.
  const responses: string[] = [];
  const blocked: string[] = [];
  page.on("response", (r) => responses.push(r.url()));
  page.on("requestfailed", (r) => blocked.push(`${r.failure()?.errorText} ${r.url()}`));
  await open(page, "evil");
  // IPC simulé sur la page : jamais visible depuis l'iframe.
  await page.evaluate(() => {
    (window as unknown as Record<string, unknown>).__TAURI__ = { core: { invoke: () => "ipc" } };
    (window as unknown as Record<string, unknown>).__parentSecret = "secret";
  });
  const fa = await frameOf(page, '[data-testid="form-option"][data-cle="A"] iframe');
  const fb = await frameOf(page, '[data-testid="form-option"][data-cle="B"] iframe');
  await expect(fa.locator("#evil-a")).toHaveText("option A");
  await expect(fb.locator("#evil-b")).toHaveText("option B");
  const sandbox = await page.locator('[data-testid="form-option"] iframe').first().getAttribute("sandbox");
  expect(sandbox).toBe("allow-scripts");

  const probe = await fa.evaluate(async () => {
    const w = window as unknown as Record<string, unknown>;
    const out: Record<string, unknown> = {
      evil: w.__evil ?? null,
      tauri: typeof w.__TAURI__,
      internals: typeof w.__TAURI_INTERNALS__,
      origin: window.origin,
      // Scripts de l'agent : retirés (seul celui de la coquille existe).
      scripts: document.querySelectorAll("#root script").length,
    };
    try {
      out.parent = String((window.parent as unknown as Record<string, unknown>).__parentSecret);
    } catch (e) {
      out.parent = (e as Error).name;
    }
    try {
      out.parentTauri = typeof (window.parent as unknown as Record<string, unknown>).__TAURI__;
    } catch (e) {
      out.parentTauri = (e as Error).name;
    }
    // Refus du réseau attribué à la CSP (et non à une autre cause) : la
    // violation est signalée au document de l'iframe.
    const violations: string[] = [];
    document.addEventListener("securitypolicyviolation", (e) => violations.push(`${e.effectiveDirective} ${e.blockedURI}`));
    try {
      await fetch(`${location.protocol === "blob:" ? new URL(location.href.slice(5)).origin : ""}/evil-fetch`);
      out.fetch = "ok";
    } catch (e) {
      out.fetch = (e as Error).name;
    }
    await new Promise((r) => setTimeout(r, 200));
    out.fetchCsp = violations.filter((v) => v.includes("/evil-fetch"));
    try {
      window.top!.location.href = "about:blank#evil";
      out.topNav = "ok";
    } catch (e) {
      out.topNav = (e as Error).name;
    }
    return out;
  });
  expect(probe).toMatchObject({
    evil: null,
    tauri: "undefined",
    internals: "undefined",
    origin: "null",
    scripts: 0,
    parent: "SecurityError",
    parentTauri: "SecurityError",
    fetch: "TypeError",
    fetchCsp: [expect.stringMatching(/^connect-src \S*\/evil-fetch$/)],
    topNav: "SecurityError",
  });
  // Gestionnaires `on*` et URL `javascript:` retirés par la coquille (la CSP les bloque déjà).
  const leftovers = (f: Frame) =>
    f.evaluate(() =>
      [...document.querySelectorAll("#root *")]
        .flatMap((el) => [...el.attributes].map((a) => `${a.name}=${a.value}`))
        .filter((s) => /^on|script:/i.test(s.replace(/\s/g, ""))),
    );
  expect(await leftovers(fa)).toEqual([]);
  expect(await leftovers(fb)).toEqual([]);
  await expect(fb.locator("#evil-js")).not.toHaveAttribute("href");
  await fb.locator("#evil-js").click();
  await fb.locator("#evil-btn").click();
  await fb.locator("svg a rect").click({ force: true });
  // Clic du milieu (`auxclick`) sur un lien : rien ne s'ouvre ni ne navigue.
  await fb.locator("#evil-link").click({ button: "middle" });
  // Lien vers le parent et `meta refresh` : ni la page ni l'iframe ne naviguent.
  await fb.locator("#evil-link").click();
  await page.waitForTimeout(300);
  expect(page.url()).toContain("form=evil");
  expect(fb.url()).toMatch(/^blob:/);
  expect(await fb.evaluate(() => (window as unknown as Record<string, unknown>).__evil ?? null)).toBeNull();
  expect(page.context().pages()).toHaveLength(1);
  // La hauteur demandée (99999) par un script injecté n'est jamais reçue.
  const h = await page.locator('[data-testid="form-option"][data-cle="A"] iframe').evaluate((el) => el.getBoundingClientRect().height);
  expect(h).toBeLessThan(1000);
  expect(await page.evaluate(() => (window as unknown as Record<string, unknown>).__evil ?? null)).toBeNull();
  expect(responses.filter((u) => u.includes("/evil"))).toEqual([]);
  for (const b of blocked.filter((u) => u.includes("/evil"))) expect(b).toMatch(/^csp /);
});

test("réponses du fil principal : message d'origine Form replié en une ligne dépliable", async ({ page }) => {
  await open(page, "main");
  await page.locator(ENC).focus();
  await page.keyboard.press("1");
  const m = page.getByTestId("form-user-message");
  await expect(m).toHaveCount(1, { timeout: 5000 });
  await expect(m).toContainText("Formulaire f1 « Interface de l'encart »");
  await expect(m).toContainText("1 réponse envoyée à Claude");
  await expect(page.getByTestId("form-user-lines")).toHaveCount(0);
  await page.getByTestId("form-user-toggle").click();
  await expect(page.getByTestId("form-user-lines")).toHaveText("[CHOIX] disposition : A (Encart dans le fil (recommandé))");
  // Remise annulée par le CLI : le message repasse « en file ».
  await page.getByTestId("form-prev").click();
  await expect(page.getByTestId("form-read")).toContainText("✓ pris en compte");
  await page.evaluate(() => (window as unknown as W).__orch.mock.formRequeue("f1"));
  await expect
    .poll(() =>
      page.evaluate(() => (window as unknown as W).__orch.store.forms.list[0].messages.map((m) => (m as unknown as { delivered: boolean }).delivered)),
    )
    .toEqual([false]);
});

test("formulaire interrompu (reprise) : lecture seule à la place de son appel, renvoi des réponses à Claude", async ({ page }) => {
  await open(page, "restored");
  const enc = page.locator(ENC);
  await expect(enc).toHaveAttribute("data-interrupted", "true");
  // L'encart prend la place de l'appel repris dans l'historique, après le message d'origine.
  await expect(page.locator('[data-row-kind="tool"]')).toHaveCount(0);
  const kinds = await page.locator("[data-row-kind]").evaluateAll((els) => els.map((e) => e.getAttribute("data-row-kind")));
  expect(kinds.indexOf("user")).toBeLessThan(kinds.indexOf("form"));
  await expect(page.getByTestId("form-interrupted")).toContainText("Formulaire interrompu");
  await expect(page.getByTestId("form-interrupted")).toContainText("2 réponses enregistrées, 1 remise");
  await expect(page.locator('[data-testid="form-synth-row"][data-q="disposition"]')).toContainText("A (Encart dans le fil (recommandé))");
  await expect(page.getByTestId("form-question")).toHaveCount(0);
  await expect(page.getByTestId("form-choose")).toHaveCount(0);
  // Pas de rappel au-dessus de la saisie : rien n'attend de réponse.
  await expect(page.locator('[data-testid="form-reminder-item"]')).toHaveCount(0);
  await page.getByTestId("form-resend").click();
  await expect(page.getByTestId("form-status")).toContainText("partiront à Claude");
  await expect(page.getByTestId("form-user-message")).toContainText("Formulaire f1 « Interface de l'encart » (interrompu : session précédente), réponses renvoyées");
  await expect(page.getByTestId("form-user-message")).toContainText("2 réponses envoyées à Claude");
  expect(await page.evaluate(() => (window as unknown as { __orch: { calls: { cmd: string }[] } }).__orch.calls.filter((c) => c.cmd === "form_resend").length)).toBe(1);
  await expect(page.getByTestId("form-interrupted")).toContainText("2 remises");
});

test("formulaire interrompu : refus du renvoi lisible", async ({ page }) => {
  await open(page, "restored");
  // Formulaire inconnu du cœur simulé : le refus s'affiche sous le bouton.
  await page.evaluate(() => {
    const m = (window as unknown as { __orch: { mock: { resendForm(id: string): void } } }).__orch.mock;
    m.resendForm = () => {
      throw { kind: "invalid_argument", message: "formulaire f1 : aucune réponse à renvoyer" };
    };
  });
  await page.getByTestId("form-resend").click();
  await expect(page.getByTestId("form-status")).toHaveAttribute("data-kind", "err");
  await expect(page.getByTestId("form-status")).toContainText("Renvoi impossible : formulaire f1 : aucune réponse à renvoyer");
});

test("sous-agent prévenu que l'utilisateur n'est pas devant l'app (away)", async ({ page }) => {
  await open(page, "away");
  await expect(page.getByTestId("form-call")).toHaveAttribute("data-state", "away", { timeout: 5000 });
  await expect(page.getByTestId("form-call")).toContainText("pas devant l'app");
  await expect(page.locator('[data-waiting="true"]')).toHaveCount(0);
  // Toujours sans réponse : le rappel reste au-dessus de la saisie.
  await expect(page.locator('[data-testid="form-reminder-item"]')).toHaveCount(1);
});

test("accès mobile : le nom de la conversation ignore les réponses de formulaire (origine Form)", async ({ page }) => {
  await page.goto(`/?mock=demo&rows=0&form=main&formMs=80&rc=ok`);
  await expect(page.locator(ENC)).toBeVisible();
  const prompt = page.locator('[data-testid="prompt"] textarea[aria-label="Message"]');
  await prompt.fill("Choisir la forme de l'encart");
  await prompt.press("Enter");
  await page.waitForFunction(() => (window as unknown as { __orch: { store: { status: string } } }).__orch.store.status === "Idle");
  await page.locator(ENC).focus();
  await page.keyboard.press("1");
  await expect(page.getByTestId("form-user-message")).toHaveCount(1, { timeout: 5000 });
  await page.locator('[data-testid="remote-toggle"]').click();
  await expect
    .poll(() => page.evaluate(() => (window as unknown as { __orch: { mock: { remoteControlCalls: { name: string | null }[] } } }).__orch.mock.remoteControlCalls[0]?.name ?? null))
    .toMatch(/ · Choisir la forme de l'encart$/);
});
