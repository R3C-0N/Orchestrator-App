// Accès mobile (J18, décision 26) : le pont « Remote Control » de
// claude.ai/code, activé par onglet. Fonctions pures (nom de la session,
// stockage pour la reconnexion, grisage, traduction des refus, plan de
// reconnexion, QR code), testées dans `e2e/unit/remoteControl.test.ts`.
//
// Reconnexion : `localStorage` `orchestrator.remoteControl` =
// `{ <session_id du CLI>: { bridgeSessionId, name, at } }`, écrit à
// l'activation (ou à `init` si le `session_id` arrive après), effacé à la
// coupure. Après chaque reprise `--resume` d'une conversation qui y figure,
// `remote_control` avec `reattach_session_id` : même session claude.ai.
// Stockage absent ou en erreur : pas de reconnexion, jamais d'exception.

import qrcode from "qrcode-generator";
import type { BridgeState } from "../core/bindings/BridgeState";
import type { RemoteControlRequest } from "../core/bindings/RemoteControlRequest";
import type { SessionState } from "../core/bindings/SessionState";
import type { TabKind } from "./tabs";

/** Clé du `localStorage` : conversations exposées, pour la reconnexion. */
export const REMOTE_KEY = "orchestrator.remoteControl";

/** Entrée de la table, par `session_id` du CLI. */
export type RemoteEntry = { bridgeSessionId: string; name: string; at: number };
export type RemoteTable = Record<string, RemoteEntry>;

type Store = Pick<Storage, "getItem" | "setItem">;

/** `localStorage` s'il est accessible (son simple accès peut lever). */
function defaultStorage(): Store | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

function isEntry(v: unknown): v is RemoteEntry {
  if (!v || typeof v !== "object") return false;
  const e = v as Record<string, unknown>;
  return typeof e.bridgeSessionId === "string" && e.bridgeSessionId !== "" && typeof e.name === "string" && typeof e.at === "number";
}

/** Durée de vie d'une entrée (champ `at`) : au-delà, ignorée et purgée. */
export const REMOTE_TTL_MS = 7 * 24 * 3600 * 1000;

/**
 * Table lue : entrées invalides ou de plus de 7 jours écartées (et purgées
 * du stockage) ; vide si le stockage est absent, illisible ou en erreur.
 */
export function loadRemoteTable(storage: Store | null = defaultStorage(), now: number = Date.now()): RemoteTable {
  if (!storage) return {};
  try {
    const raw = storage.getItem(REMOTE_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const out: RemoteTable = {};
    let dropped = false;
    for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
      if (isEntry(v) && now - v.at <= REMOTE_TTL_MS) out[k] = v;
      else dropped = true;
    }
    if (dropped) saveTable(out, storage);
    return out;
  } catch {
    return {};
  }
}

function saveTable(t: RemoteTable, storage: Store | null): boolean {
  if (!storage) return false;
  try {
    storage.setItem(REMOTE_KEY, JSON.stringify(t));
    return true;
  } catch {
    return false;
  }
}

/** Entrée de la conversation `cliSessionId`, ou `null`. */
export function remoteEntry(cliSessionId: string | null, storage: Store | null = defaultStorage()): RemoteEntry | null {
  if (!cliSessionId) return null;
  return loadRemoteTable(storage)[cliSessionId] ?? null;
}

/** Mémorise l'exposition de `cliSessionId` ; rend faux si le stockage a échoué. */
export function rememberRemote(
  cliSessionId: string,
  entry: RemoteEntry,
  storage: Store | null = defaultStorage(),
): boolean {
  const t = loadRemoteTable(storage, entry.at);
  t[cliSessionId] = entry;
  return saveTable(t, storage);
}

/**
 * `--resume` a donné un autre `session_id` du CLI : l'entrée de `oldId`
 * passe sous `newId` (pas d'entrée orpheline). Rend vrai si une entrée a
 * été déplacée.
 */
export function migrateRemote(
  oldId: string | null,
  newId: string | null,
  storage: Store | null = defaultStorage(),
  now: number = Date.now(),
): boolean {
  if (!oldId || !newId || oldId === newId) return false;
  const t = loadRemoteTable(storage, now);
  const e = t[oldId];
  if (!e) return false;
  delete t[oldId];
  t[newId] = { ...e, at: now };
  return saveTable(t, storage);
}

/** Efface l'entrée de `cliSessionId` (coupure) ; rend faux si le stockage a échoué. */
export function forgetRemote(cliSessionId: string | null, storage: Store | null = defaultStorage()): boolean {
  if (!cliSessionId) return false;
  const t = loadRemoteTable(storage);
  if (!(cliSessionId in t)) return true;
  delete t[cliSessionId];
  return saveTable(t, storage);
}

// --- Nom affiché sur claude.ai ------------------------------------------------

export const REMOTE_NAME_MAX = 100;
export const REMOTE_TITLE_MAX = 40;
export const NEW_CONVERSATION = "nouvelle conversation";

/**
 * Une ligne, sans caractère de contrôle, espaces resserrés, sans caractère de
 * format Unicode (`Cf` : inversion de sens U+202E, espace sans chasse U+200B,
 * U+FEFF…), invisibles que l'hôte refuse aussi (`is_format_char`).
 */
function oneLine(s: string): string {
  return (
    s
      // eslint-disable-next-line no-control-regex
      .replace(/[\u0000-\u001f\u007f-\u009f]+/g, " ")
      .replace(/\p{Cf}+/gu, "")
      .replace(/\s+/g, " ")
      .trim()
  );
}

function cut(s: string, max: number): string {
  const chars = [...s];
  return chars.length <= max ? s : `${chars.slice(0, max - 1).join("").trimEnd()}…`;
}

/**
 * « <projet> · <titre> » : titre = `SessionSummary.title`, sinon dernier
 * prompt (40 caractères au plus), sinon « nouvelle conversation ». Une ligne,
 * 100 caractères au plus (l'hôte refuse au-delà, et les caractères de contrôle
 * ou de format).
 */
export function remoteName(project: string, title: string | null, lastPrompt: string | null): string {
  const p = oneLine(project) || "orchestrator";
  const t = title ? oneLine(title) : "";
  const lp = lastPrompt ? oneLine(lastPrompt) : "";
  const name = t || (lp ? cut(lp, REMOTE_TITLE_MAX) : NEW_CONVERSATION);
  return cut(`${p} · ${name}`, REMOTE_NAME_MAX);
}

// --- État du pont ---------------------------------------------------------------

/** État du pont d'une session, tel que le magasin le garde. */
export type BridgeView = {
  state: BridgeState;
  sessionUrl: string | null;
  bridgeSessionId: string | null;
  epoch: number | null;
  error: string | null;
};

/** Pont actif (ou en cours d'activation) : un nouveau clic, `/rc` ou la fermeture coupent. */
export function isExposed(b: Pick<BridgeView, "state"> | null): boolean {
  return b !== null && (b.state === "connecting" || b.state === "ready" || b.state === "connected");
}

/** Couleur de l'antenne de l'onglet ; `null` : pas d'antenne (jamais activé, ou coupé). */
export type AntennaTone = "pending" | "ready" | "connected" | "error";

export function antennaTone(b: Pick<BridgeView, "state"> | null): AntennaTone | null {
  switch (b?.state) {
    case "connecting":
      return "pending";
    case "ready":
      return "ready";
    case "connected":
      return "connected";
    case "failed":
    case "disconnected":
      return "error";
    default:
      return null;
  }
}

/** Libellé court de l'état (infobulle de l'antenne, bulle). */
export function bridgeLabel(state: BridgeState): string {
  switch (state) {
    case "connecting":
      return "accès mobile : activation…";
    case "ready":
      return "accès mobile : prêt (en attente du téléphone)";
    case "connected":
      return "accès mobile : téléphone connecté";
    case "disconnected":
      return "accès mobile : pont déconnecté";
    case "failed":
      return "accès mobile : échec";
    case "off":
      return "accès mobile coupé : déconnectée sur claude.ai";
  }
}

/** Texte affiché après une coupure acceptée. */
export const CUT_TEXT = "Accès mobile coupé : la session reste listée sur claude.ai, déconnectée";

// --- Grisage --------------------------------------------------------------------

/**
 * Raison pour laquelle le bouton « Accès mobile » est grisé, ou `null`.
 * Couper reste toujours possible tant que le pont est actif.
 */
export function remoteDisabled(x: {
  kind: TabKind;
  available: boolean | null | undefined;
  hasSession: boolean;
  status: SessionState | "Starting";
  exposed: boolean;
}): string | null {
  if (x.kind === "improve") return "pas d'accès mobile dans l'onglet d'amélioration";
  if (x.exposed) return null;
  if (!x.hasSession || x.status === "Exited") return "session arrêtée";
  if (x.available !== true)
    return x.available === false
      ? "Remote Control indisponible pour ce compte (compte claude.ai requis, pas de clé d'API)"
      : "Remote Control non annoncé par claude.exe (version trop ancienne, ou session pas encore prête)";
  return null;
}

// --- Refus du CLI ---------------------------------------------------------------

/** Refus connus traduits ; sinon le texte du CLI tel quel. */
export function translateRemoteError(raw: string): string {
  const text = raw.trim();
  if (/inside a remote session/i.test(text)) return "Accès mobile impossible depuis une session distante";
  const notYet = /isn['’]t available in (.+?) yet/i.exec(text);
  if (notYet) return `Accès mobile pas encore disponible dans ${notYet[1]}`;
  if (/api[ _-]?key|claude\.ai (account|subscription)|not logged in|log ?in to claude\.ai|subscription required/i.test(text))
    return "Accès mobile réservé aux comptes claude.ai (pas avec une clé d'API)";
  return text;
}

// --- Requêtes -------------------------------------------------------------------

export function enableRequest(name: string, reattach: string | null = null): RemoteControlRequest {
  return { enabled: true, name, reattach_session_id: reattach };
}

export const DISABLE_REQUEST: RemoteControlRequest = { enabled: false, name: null, reattach_session_id: null };

/** Délai de la coupure « au mieux » avant l'arrêt d'une session (fermeture d'onglet, changement de conversation). */
export const CUT_TIMEOUT_MS = 2000;

/**
 * Plan de reconnexion après une reprise `--resume` de `cliSessionId` :
 * la requête à envoyer si la conversation était exposée, sinon `null`.
 */
export function reattachPlan(cliSessionId: string | null, table: RemoteTable): RemoteControlRequest | null {
  if (!cliSessionId) return null;
  const e = table[cliSessionId];
  return e ? enableRequest(e.name, e.bridgeSessionId) : null;
}

/** `p`, ou rien après `ms` (rend `true` si `p` a fini à temps, sans lever). */
export async function withinMs(p: Promise<unknown>, ms: number): Promise<boolean> {
  let timer: ReturnType<typeof setTimeout> | null = null;
  const late = new Promise<false>((res) => (timer = setTimeout(() => res(false), ms)));
  try {
    return await Promise.race([p.then(() => true, () => false), late]);
  } finally {
    if (timer !== null) clearTimeout(timer);
  }
}

// --- Lien et QR code ------------------------------------------------------------

/** Lien ouvrable par `open_url` (le cœur n'accepte que `https://claude.ai/…`). */
export function isClaudeUrl(url: string | null): url is string {
  return !!url && /^https:\/\/claude\.ai\//.test(url);
}

/**
 * Lien à montrer dans la bulle : seulement `https://claude.ai/…` (affiché,
 * copiable, encodé en QR) ; une autre adresse donne `unknown` (« lien non
 * reconnu ») et n'est jamais montrée.
 */
export function shownUrl(url: string | null | undefined): { url: string | null; unknown: boolean } {
  if (!url) return { url: null, unknown: false };
  return isClaudeUrl(url) ? { url, unknown: false } : { url: null, unknown: true };
}

export const UNKNOWN_URL_TEXT = "lien non reconnu";

/**
 * Une seule opération à la fois par clé (onglet, magasin) : `begin` rend
 * faux si une opération est déjà en cours pour cette clé (double clic, deux
 * `/rc`, second changement de conversation concurrent).
 */
export class OnceAtATime<K> {
  readonly #running = new Set<K>();
  begin(key: K): boolean {
    if (this.#running.has(key)) return false;
    this.#running.add(key);
    return true;
  }
  end(key: K): void {
    this.#running.delete(key);
  }
  has(key: K): boolean {
    return this.#running.has(key);
  }
  /** `fn` si rien n'est en cours pour `key` (sinon `null`, rien n'est lancé). */
  async run<T>(key: K, fn: () => Promise<T>): Promise<T | null> {
    if (!this.begin(key)) return null;
    try {
      return await fn();
    } finally {
      this.end(key);
    }
  }
}

/** QR code d'une URL : taille en modules et tracé SVG (un carré par module sombre). */
export type QrPath = { size: number; d: string };

export function qrPath(text: string): QrPath {
  const qr = qrcode(0, "M");
  qr.addData(text, "Byte");
  qr.make();
  const n = qr.getModuleCount();
  let d = "";
  for (let r = 0; r < n; r++) {
    // Modules sombres consécutifs d'une ligne : un seul rectangle.
    let c = 0;
    while (c < n) {
      if (!qr.isDark(r, c)) {
        c++;
        continue;
      }
      const start = c;
      while (c < n && qr.isDark(r, c)) c++;
      d += `M${start} ${r}h${c - start}v1h${start - c}z`;
    }
  }
  return { size: n, d };
}
