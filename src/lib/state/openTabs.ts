// Onglets rouverts au lancement suivant (décision 25, demande de
// l'utilisateur, 2026-11-25). À la fermeture normale de l'app, les
// `claude.exe` s'arrêtent toujours ; au lancement suivant, chaque onglet de
// conversation qui était ouvert est rouvert sur sa conversation, reprise par
// `--resume` (le plan et l'application sont ceux du redémarrage J17 :
// `planRestore`, `applyRestored`).
//
// L'état des onglets (un `RestartState`, le même que celui confié au cœur
// avant un redémarrage) est écrit dans le `localStorage` du webview
// (`orchestrator.openTabs.v1`) **au fil de l'eau** (300 ms après chaque
// changement, et au `pagehide`) : un plantage ou une fermeture forcée garde
// le dernier état écrit, pas seulement une fermeture propre. Aucune
// commande ni fichier du cœur : le protocole de l'hôte n'est pas touché.
//
// Une seule reprise par processus (`RESTORED_APPLIED_KEY` du
// `sessionStorage`, marqué au premier montage même s'il n'y avait rien) :
// l'état d'un redémarrage J17 (`LaunchInfo.restored`) passe avant celui-ci ;
// une page rechargée (bascule) reconstitue la barre depuis l'état gardé sans
// relancer de `--resume` (`reload`). L'état gardé n'est réécrit que par une
// barre issue d'une restauration complète ou d'un démarrage vierge
// (`mayOverwriteKept`). Données en clair dans le profil WebView2.
// Fonctions pures testées dans `e2e/unit/openTabs.test.ts`. Stockage absent
// ou en erreur : rien n'est rouvert, jamais d'exception.

import type { RestartState } from "../core/bindings/RestartState";
import type { RestartTab } from "../core/bindings/RestartTab";

/** Clé du `localStorage` : onglets ouverts, pour le lancement suivant. */
export const OPEN_TABS_KEY = "orchestrator.openTabs.v1";

/** Délai d'écriture après le dernier changement (comme `saveUi`). */
export const OPEN_TABS_SAVE_DELAY_MS = 300;

type Store = Pick<Storage, "getItem" | "setItem">;

/** `localStorage` s'il est accessible (son simple accès peut lever). */
function defaultStorage(): Store | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

const strOrNull = (v: unknown): v is string | null => v === null || typeof v === "string";

/** Onglet relu, ou `null` s'il est illisible (champ manquant ou de mauvais type). */
function parseTab(v: unknown): RestartTab | null {
  if (!v || typeof v !== "object") return null;
  const t = v as Record<string, unknown>;
  if (!strOrNull(t.session) || !strOrNull(t.cli_session_id) || !strOrNull(t.cwd)) return null;
  const draft = typeof t.draft === "string" ? t.draft : "";
  const sent = Array.isArray(t.sent) ? t.sent.filter((x): x is string => typeof x === "string") : [];
  return {
    session: t.session === "" ? null : t.session,
    cli_session_id: t.cli_session_id === "" ? null : t.cli_session_id,
    cwd: t.cwd !== null && t.cwd.trim() === "" ? null : t.cwd,
    draft,
    sent,
  };
}

/**
 * Relit l'état gardé : `{ v: 1, state }`. Onglets illisibles écartés ;
 * onglet actif ramené dans les bornes (l'onglet actif écarté : le premier).
 * `null` : rien de lisible.
 */
export function parseOpenTabs(json: string | null | undefined): RestartState | null {
  if (!json) return null;
  try {
    const v = JSON.parse(json) as { v?: unknown; state?: unknown } | null;
    if (!v || typeof v !== "object" || v.v !== 1 || !v.state || typeof v.state !== "object") return null;
    const s = v.state as Record<string, unknown>;
    if (!Array.isArray(s.tabs)) return null;
    const raw = s.tabs as unknown[];
    const want = typeof s.active === "number" && Number.isFinite(s.active) ? Math.trunc(s.active) : 0;
    const tabs: RestartTab[] = [];
    let active = 0;
    raw.forEach((x, i) => {
      const t = parseTab(x);
      if (!t) return;
      if (i === want) active = tabs.length;
      tabs.push(t);
    });
    return { tabs, active, ui: typeof s.ui === "string" ? s.ui : "{}" };
  } catch {
    return null;
  }
}

/** JSON écrit dans le `localStorage`. */
export function serializeOpenTabs(state: RestartState): string {
  return JSON.stringify({ v: 1, state });
}

/**
 * Faut-il rouvrir cet état ? Il faut au moins un onglet qui porte une
 * conversation (`session_id` du CLI) ou un dossier : une barre réduite à
 * des sélecteurs de projets vides vaut un démarrage habituel (qui garde
 * l'ouverture d'un dossier passé en argument).
 */
export function worthReopening(state: RestartState | null): state is RestartState {
  return !!state && state.tabs.some((t) => t.cli_session_id !== null || t.cwd !== null);
}

/** Lit l'état gardé (`null` : rien, illisible, ou stockage inaccessible). */
export function loadOpenTabs(storage: Store | null = defaultStorage()): RestartState | null {
  if (!storage) return null;
  try {
    return parseOpenTabs(storage.getItem(OPEN_TABS_KEY));
  } catch {
    return null;
  }
}

/** Écrit `json` (déjà sérialisé par `serializeOpenTabs`) ; faux si le stockage refuse. */
export function saveOpenTabs(json: string, storage: Store | null = defaultStorage()): boolean {
  if (!storage) return false;
  try {
    storage.setItem(OPEN_TABS_KEY, json);
    return true;
  } catch {
    return false;
  }
}

/**
 * Origine des onglets à rouvrir au montage :
 * - `restart` : état d'un redémarrage J17 ; conversations absentes de l'hôte
 *   reprises par `--resume` ;
 * - `reopen` : onglets de la fermeture précédente, même traitement ;
 * - `reload` : page rechargée dans le même processus (bascule de l'interface) :
 *   la barre est reconstituée depuis l'état gardé (ordre, brouillons, onglets
 *   en échec, sélecteurs), les sessions vivantes rattachées, et **aucune
 *   reprise automatique** : une conversation morte garde « Réessayer ».
 */
export type LaunchRestore =
  | { source: "restart" | "reopen" | "reload"; state: RestartState }
  | { source: null; state: null };

/**
 * Choix de la restauration au montage. Premier montage du processus
 * (`applied` faux) : l'état d'un redémarrage J17 s'il y en a un (plus récent,
 * confié au cœur juste avant la relance), sinon les onglets gardés (`reopen`).
 * Page rechargée (`applied` vrai) : les onglets gardés, sans reprise
 * (`reload`). Rien à rouvrir (sélecteurs vides seulement, ou rien) : `null`.
 */
export function chooseLaunchRestore(
  applied: boolean,
  restarted: RestartState | null,
  kept: RestartState | null,
): LaunchRestore {
  if (!applied && restarted && restarted.tabs.length > 0) return { source: "restart", state: restarted };
  if (worthReopening(kept)) return { source: applied ? "reload" : "reopen", state: kept };
  return { source: null, state: null };
}

/** Une restauration de cette origine relance-t-elle les conversations mortes par `--resume` ? */
export function resumesDead(source: LaunchRestore["source"]): boolean {
  return source === "restart" || source === "reopen";
}

/**
 * L'état gardé peut-il être réécrit par la barre de cette page ? Oui si elle
 * vient d'une restauration complète (`restored`), ou si rien n'était gardé
 * qui vaille d'être rouvert (démarrage vierge). Non si la lecture ou la
 * restauration a échoué : une barre dégradée n'écrase jamais l'état gardé.
 */
export function mayOverwriteKept(restored: boolean, kept: RestartState | null, failed: boolean): boolean {
  if (failed) return false;
  return restored || !worthReopening(kept);
}
