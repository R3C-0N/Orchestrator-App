// Aperçu global (maquette « Orchestrator — aperçu A (cartes) », demande de
// l'utilisateur, 2026-11-30) : une carte par onglet ouvert, dans l'ordre de
// la barre. Le bouton à quatre carrés, à gauche des onglets, ouvre et ferme
// l'aperçu ; un clic sur une carte affiche son onglet. Chaque carte donne
// l'état de l'onglet (en cours, en attente, au repos), la dernière demande,
// l'activité du moment, les agents actifs (carrés de couleur, détaillés au
// survol) et le nombre d'agents terminés.
// Fonctions pures, testées dans `e2e/unit/overview.test.ts`.

import type { AgentEvent } from "../core/bindings/AgentEvent";
import { agentDetail, groupAgents, waitingIds } from "../components/agents/agentView";
import { agentColor, agentName } from "../render/colors";
import { toolTitle } from "../render/tools";
import type { Row } from "./session.svelte";

export type OverviewState = "running" | "waiting" | "idle";

/** Ce qu'il faut d'un onglet pour sa carte. */
export type OverviewInput = {
  id: number;
  label: string;
  title: string;
  busy: boolean;
  /** Phase de l'onglet : un sélecteur ouvert n'a pas encore de conversation. */
  phase: "start" | "projects" | "sessions";
  rows: readonly Row[];
  agents: readonly AgentEvent[];
  questions: readonly { thread: string; questions: readonly { header: string; question: string }[] }[];
};

export type OverviewAgent = {
  key: string;
  name: string;
  title: string;
  color: string;
  waiting: boolean;
  doing: string;
};

export type OverviewCard = {
  id: number;
  name: string;
  path: string;
  state: OverviewState;
  stateLabel: string;
  prompt: string;
  activity: string;
  lines: string;
  active: OverviewAgent[];
  done: number;
};

const STATE_LABEL: Record<OverviewState, string> = {
  running: "en cours",
  waiting: "en attente",
  idle: "au repos",
};

function firstLine(s: string): string {
  return s.trim().split(/\r?\n/, 1)[0] ?? "";
}

/** Dernier message de l'utilisateur, sur une ligne. */
export function lastPrompt(rows: readonly Row[]): string {
  for (let i = rows.length - 1; i >= 0; i--) {
    const r = rows[i];
    if (r.kind === "user") return firstLine(r.text);
  }
  return "";
}

/**
 * Activité de l'onglet : la question en attente, sinon pendant un tour le
 * dernier outil appelé (« Bash… ») ou « Réflexion… », sinon le résultat du
 * dernier tour ; un sélecteur ouvert : le choix à faire.
 */
export function overviewActivity(t: OverviewInput): string {
  if (t.phase === "projects") return "Choix du projet";
  if (t.phase === "sessions") return "Choix de la session";
  const q = t.questions[0];
  if (q) {
    const item = q.questions[0];
    const text = item ? firstLine(item.header || item.question) : "";
    return text ? `Question en attente · ${text}` : "Question en attente";
  }
  if (t.busy) {
    for (let i = t.rows.length - 1; i >= 0; i--) {
      const r = t.rows[i];
      if (r.kind === "user") break;
      if (r.kind === "tool") return `${toolTitle(r.name, r.input)}…`;
    }
    return "Réflexion…";
  }
  for (let i = t.rows.length - 1; i >= 0; i--) {
    const r = t.rows[i];
    if (r.kind === "turn") return r.isError ? "Dernier tour en erreur" : "Tour terminé";
    if (r.kind === "user") break;
  }
  return "Au repos";
}

export function overviewCard(t: OverviewInput): OverviewCard {
  const waitSet = waitingIds(t.questions);
  const groups = groupAgents(t.agents, waitSet);
  const state: OverviewState = t.questions.length > 0 ? "waiting" : t.busy ? "running" : "idle";
  const mk = (a: AgentEvent, waiting: boolean): OverviewAgent => ({
    key: a.tool_use_id,
    name: agentName(a.agent_type),
    title: a.description,
    color: agentColor(a.color, a.agent_type),
    waiting,
    doing: agentDetail(a, waiting).text,
  });
  return {
    id: t.id,
    name: t.label,
    path: t.title,
    state,
    stateLabel: STATE_LABEL[state],
    prompt: lastPrompt(t.rows),
    activity: overviewActivity(t),
    lines: `${t.rows.length} l.`,
    active: [...groups.waiting.map((a) => mk(a, true)), ...groups.running.map((a) => mk(a, false))],
    done: groups.over.length,
  };
}

/** En-tête : « 4 onglets · 1 en cours · 1 en attente ». */
export function overviewSummary(cards: readonly Pick<OverviewCard, "state">[]): string {
  const n = cards.length;
  const run = cards.filter((c) => c.state === "running").length;
  const wait = cards.filter((c) => c.state === "waiting").length;
  return `${n} onglet${n > 1 ? "s" : ""} · ${run} en cours · ${wait} en attente`;
}
