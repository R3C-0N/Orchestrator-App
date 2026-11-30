// Onglets de conversation (barre fine sous la barre de titre) : une
// conversation ouverte par onglet, chacune avec son orchestrateur
// (`claude.exe`) ; « + » ouvre un onglet sur le sélecteur des projets.
// Fonctions pures, testées dans `e2e/unit/tabs.test.ts`.
// J16 : onglet d'amélioration (`/ameliorer`), modèle dans `improve.ts`.

import type { ImproveStep } from "../core/bindings/ImproveStep";
import type { ImproveStatus } from "../core/bindings/ImproveStatus";
import { isFinal, type ImproveBadge } from "./improve";
import { antennaTone, bridgeLabel, translateRemoteError, type AntennaTone, type BridgeView } from "./remoteControl";

/** Ce qu'il faut d'un onglet pour le nommer. */
export type TabNaming = {
  phase: "start" | "projects" | "sessions";
  cwd: string;
  projectPath: string | null;
};

export const NEW_TAB_LABEL = "Nouvel onglet";

/** Dernier segment d'un chemin Windows ou POSIX (`C:\a\b\` → `b`). */
export function baseName(path: string): string {
  const parts = path.split(/[\\/]+/).filter((p) => p !== "");
  return parts.at(-1) ?? path;
}

/** Libellé d'un onglet : le dossier du projet, sinon « Nouvel onglet ». */
export function tabLabel(t: TabNaming): string {
  const path = t.phase === "projects" ? null : t.phase === "sessions" ? t.projectPath : t.cwd;
  const name = path ? baseName(path.trim()) : "";
  return name || NEW_TAB_LABEL;
}

/** Infobulle d'un onglet : le chemin complet quand il y en a un. */
export function tabTitle(t: TabNaming): string {
  const path = t.phase === "projects" ? null : t.phase === "sessions" ? t.projectPath : t.cwd;
  return path?.trim() || NEW_TAB_LABEL;
}

/**
 * Onglet à afficher après la fermeture de `closing` : inchangé si ce n'est
 * pas l'onglet actif, sinon son voisin de droite, à défaut celui de gauche ;
 * `null` s'il ne reste aucun onglet.
 */
export function afterClose<T>(ids: readonly T[], active: T, closing: T): T | null {
  const i = ids.indexOf(closing);
  const rest = ids.filter((x) => x !== closing);
  if (rest.length === 0) return null;
  if (closing !== active && rest.includes(active)) return active;
  if (i < 0) return rest[0];
  return rest[Math.min(i, rest.length - 1)];
}

/**
 * Onglet tel que la barre l'affiche (`TabBar.svelte`). `improve` : onglet
 * d'amélioration (J16), avec le badge d'étape de son cycle (`null` : état
 * pas encore connu).
 */
export type TabView = {
  id: number;
  label: string;
  title: string;
  busy: boolean;
  waiting: boolean;
  improve?: { badge: ImproveBadge | null; step: ImproveStep | null } | null;
  /** J18 : antenne de l'accès mobile (`null` : pont jamais activé, ou coupé). */
  remote?: TabAntenna | null;
  /** J20 : onglet « Orbe » des fichiers vus (hors des onglets de conversation). */
  orb?: boolean;
};

/** Antenne de l'accès mobile dans l'onglet : couleur et infobulle. */
export type TabAntenna = { tone: AntennaTone; title: string };

/**
 * Antenne d'un onglet d'après l'état du pont : gris pendant l'activation,
 * accent quand le lien est prêt, vert quand le téléphone est connecté, rouge
 * en échec ou déconnecté ; rien quand le pont est coupé ou jamais activé.
 */
export function tabAntenna(bridge: BridgeView | null): TabAntenna | null {
  const tone = antennaTone(bridge);
  if (!tone || !bridge) return null;
  const why = bridge.error ? ` : ${translateRemoteError(bridge.error)}` : "";
  return { tone, title: bridgeLabel(bridge.state) + why };
}

/** Genre d'onglet : conversation de l'utilisateur, ou conversation d'une amélioration. */
export type TabKind = "conversation" | "improve";

/**
 * Onglet à activer pour un `/ameliorer` : l'onglet d'amélioration qui tient
 * déjà un cycle en cours (un seul cycle à la fois), sinon `null`.
 */
export function runningImproveTab(
  tabs: readonly { id: number; kind: TabKind; improve: Pick<ImproveStatus, "step"> | null }[],
): number | null {
  return tabs.find((t) => t.kind === "improve" && (t.improve === null || !isFinal(t.improve.step)))?.id ?? null;
}

/**
 * Onglet dont l'état est gardé à travers un rechargement (`UiSnapshot` :
 * session principale, brouillon, historique ↑↓) : l'onglet actif si c'est
 * une conversation ; sinon (onglet d'amélioration actif, J16) la dernière
 * conversation affichée (`lastConversation`), à défaut la première
 * conversation de la barre ; `null` s'il n'y en a aucune.
 */
export function snapshotTab<T extends { id: number; kind: TabKind }>(
  tabs: readonly T[],
  active: number,
  lastConversation: number | null,
): T | null {
  const conv = tabs.filter((t) => t.kind === "conversation");
  return (
    conv.find((t) => t.id === active) ??
    conv.find((t) => t.id === lastConversation) ??
    conv[0] ??
    null
  );
}

/**
 * Réorganisation des onglets (demande de l'utilisateur, 2026-11-30) : la
 * liste avec l'onglet `id` déplacé à la position `to` (bornée), les autres
 * dans le même ordre. Liste inchangée (même tableau) si `id` est absent ou
 * déjà à cette place.
 */
export function moveTab<T extends { id: number }>(tabs: readonly T[], id: number, to: number): readonly T[] {
  const from = tabs.findIndex((t) => t.id === id);
  if (from < 0) return tabs;
  const dest = Math.max(0, Math.min(tabs.length - 1, to));
  if (dest === from) return tabs;
  const out = tabs.slice();
  const [moved] = out.splice(from, 1);
  out.splice(dest, 0, moved);
  return out;
}

/**
 * Place visée pendant un glisser : le nombre d'autres onglets dont le
 * milieu est à gauche du pointeur. `mids` : milieux des onglets dans l'ordre
 * de la barre, l'onglet glissé (à l'index `from`) compris.
 */
export function dropIndex(mids: readonly number[], from: number, x: number): number {
  let to = 0;
  for (let i = 0; i < mids.length; i++) if (i !== from && mids[i] < x) to++;
  return to;
}
