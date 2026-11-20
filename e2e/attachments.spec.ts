/// <reference types="node" />
// Pièces jointes de la saisie (maquette « Orchestrator », 2026-11-20), en
// mode simulé : un long texte collé ou déposé devient une carte et une
// pastille ; ✕ la retire ; la carte s'ouvre en grand ; à l'envoi, la
// pastille est remplacée par le texte.
import { expect, test, type Page } from "@playwright/test";

type Call = { cmd: string; args: Record<string, unknown> };
type W = Window & { __orch: { store: { status: string }; calls: Call[] } };

const PROMPT = '[data-testid="prompt"] textarea[aria-label="Message"]';
const LOG = Array.from({ length: 14 }, (_, i) => `error ligne ${i + 1}`).join("\n");

async function open(page: Page) {
  await page.goto(`/?mock=demo&rows=6&rate=200`);
  await page.waitForFunction(() => (window as unknown as W).__orch?.store.status === "Idle");
  await expect(page.locator(PROMPT)).toBeFocused();
}

const draft = (page: Page) => page.locator(PROMPT).inputValue();
const sent = (page: Page) =>
  page.evaluate(() => (window as unknown as W).__orch.calls.filter((c) => c.cmd === "send_message"));

/** Collage simulé (le presse-papiers de Chromium n'a pas toujours la permission). */
async function paste(page: Page, text: string) {
  await page.locator(PROMPT).evaluate((ta, text) => {
    const dt = new DataTransfer();
    dt.setData("text/plain", text);
    ta.dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
  }, text);
}

test("long texte collé : carte, pastille, visionneuse, envoi du texte complet", async ({ page }) => {
  await open(page);
  await page.keyboard.type("Corrige");
  await paste(page, LOG);
  await expect(page.getByTestId("attachments").getByRole("listitem")).toHaveCount(1);
  await expect(page.getByTestId("attachments")).toContainText("texte collé · 14 lignes");
  expect(await draft(page)).toBe("Corrige [¶\u00a0texte-collé-1] ");
  await expect(page.getByTestId("chip")).toHaveText("[¶\u00a0texte-collé-1]");

  await page.getByRole("button", { name: "Ouvrir Texte collé · texte-collé-1 en grand" }).click();
  const viewer = page.getByTestId("attachment-viewer");
  await expect(viewer).toBeVisible();
  await expect(viewer).toContainText("error ligne 14");
  await page.keyboard.press("Escape");
  await expect(viewer).toHaveCount(0);
  expect(await draft(page)).toBe("Corrige [¶\u00a0texte-collé-1] ");

  await page.locator(PROMPT).focus();
  await page.keyboard.press("End");
  await page.keyboard.type("vite");
  await page.keyboard.press("Enter");
  expect(await draft(page)).toBe("");
  await expect(page.getByTestId("attachments")).toHaveCount(0);
  expect(await sent(page)).toEqual([{ cmd: "send_message", args: { text: `Corrige \n${LOG}\n vite` } }]);
});

test("court texte collé : inchangé ; ✕ et retour arrière retirent la pièce", async ({ page }) => {
  await open(page);
  await paste(page, "court");
  await expect(page.getByTestId("attachments")).toHaveCount(0);
  await paste(page, LOG);
  await paste(page, LOG);
  await expect(page.getByTestId("attachments").getByRole("listitem")).toHaveCount(2);
  await page.getByRole("button", { name: "Retirer Texte collé · texte-collé-1" }).click();
  await expect(page.getByTestId("attachments").getByRole("listitem")).toHaveCount(1);
  expect(await draft(page)).toBe("[¶\u00a0texte-collé-2] ");
  // Retour arrière juste après la pastille : elle part entière.
  await page.locator(PROMPT).focus();
  await page.keyboard.press("End");
  await page.keyboard.press("Backspace");
  await page.keyboard.press("Backspace");
  expect(await draft(page)).toBe("");
  await expect(page.getByTestId("attachments")).toHaveCount(0);
});

test("long texte déposé : carte comme au collage", async ({ page }) => {
  await open(page);
  await page.getByTestId("prompt").evaluate((el, text) => {
    const dt = new DataTransfer();
    dt.setData("text/plain", text);
    el.dispatchEvent(new DragEvent("dragover", { dataTransfer: dt, bubbles: true, cancelable: true }));
    el.dispatchEvent(new DragEvent("drop", { dataTransfer: dt, bubbles: true, cancelable: true }));
  }, LOG);
  await expect(page.getByTestId("attachments").getByRole("listitem")).toHaveCount(1);
  expect(await draft(page)).toBe("[¶\u00a0texte-collé-1] ");
});

test("fichier texte collé : carte au nom du fichier, contenu dans un bloc de code", async ({ page }) => {
  await open(page);
  await page.locator(PROMPT).evaluate((ta) => {
    const dt = new DataTransfer();
    dt.items.add(new File(["fn main() {}\n"], "main.rs", { type: "text/plain" }));
    ta.dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
  });
  await expect(page.getByTestId("attachments")).toContainText("main.rs");
  expect(await draft(page)).toBe("[{}\u00a0main.rs] ");
  await page.locator(PROMPT).focus();
  await page.keyboard.press("Enter");
  // Le message part sans les blancs de fin (comme tout message).
  expect(await sent(page)).toEqual([{ cmd: "send_message", args: { text: "main.rs :\n```\nfn main() {}\n```" } }]);
});
