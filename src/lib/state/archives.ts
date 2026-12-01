// J21 (décision 30) : textes et calculs de l'archivage des fils d'agents,
// sans état (testés par `e2e/unit/archives.test.ts`).

import type { SessionFootprint } from "../core/bindings/SessionFootprint";

/** Taille en Mo arrondie pour le badge (« 38 Mo archivables »), au moins « < 1 Mo ». */
export function megabytes(bytes: number): string {
  const mb = bytes / 1024 / 1024;
  if (mb < 1) return "< 1 Mo";
  return `${mb < 10 ? mb.toFixed(1).replace(".", ",") : Math.round(mb)} Mo`;
}

/** Taille réelle d'une session sur le disque : fil principal, fils d'agents, résultats d'outils. */
export const diskBytes = (f: SessionFootprint) => f.main_bytes + f.subagents_bytes + f.tool_results_bytes;

/** Badge de la ligne : `null` s'il n'y a rien à archiver. */
export function archivableBadge(f: SessionFootprint | undefined): string | null {
  if (!f || f.archivable_agents === 0) return null;
  return `${megabytes(f.archivable_bytes)} archivables`;
}

const MONTHS = ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."];

/** Date courte en français : « 31 déc. 2026 ». */
export function shortDate(ms: number): string {
  const d = new Date(ms);
  return `${d.getDate()} ${MONTHS[d.getMonth()]} ${d.getFullYear()}`;
}

/**
 * Purge estimée par Claude Code (`cleanupPeriodDays`, jamais modifié par
 * l'app) : `soon` si elle tombe dans les 7 jours (ou est passée).
 */
export function purgeText(purgeAt: number | null, days: number, now = Date.now()): { text: string; soon: boolean } | null {
  if (purgeAt === null) return null;
  if (days === 0) return { text: "conservation désactivée par cleanupPeriodDays = 0", soon: true };
  const soon = purgeAt - now < 7 * 86_400_000;
  const when = purgeAt <= now ? "dès le prochain démarrage de Claude Code" : `vers le ${shortDate(purgeAt)}`;
  return { text: `purge par Claude Code ${when} (${days} j sans activité)`, soon };
}

/** Texte de confirmation de l'archivage : ce qu'on gagne et ce qu'on perd. */
export function archiveConfirmText(f: SessionFootprint): string[] {
  const n = f.archivable_agents;
  if (n === 0 && f.pending_archives > 0)
    return [
      `Terminer l'archivage en attente (${f.pending_archives} archive${f.pending_archives > 1 ? "s" : ""} déjà écrite${f.pending_archives > 1 ? "s" : ""} et vérifiée${f.pending_archives > 1 ? "s" : ""}) : supprimer les originaux encore identiques à leur contenu archivé.`,
      "Un original modifié depuis est gardé.",
      "Ensuite, SendMessage vers ces agents échoue et leur détail n'est plus visible sur claude.ai, jusqu'à « Restaurer ».",
      "Les sessions ouvertes dans une autre fenêtre ou une autre instance de l'app ne sont pas détectées (seulement si elles ont écrit depuis 10 min) : fermez-les avant.",
    ];
  return [
    `Archiver ${n} fil${n > 1 ? "s" : ""} d'agent${n > 1 ? "s" : ""} terminé${n > 1 ? "s" : ""} depuis plus de 7 jours (${megabytes(f.archivable_bytes)}), et les résultats d'outils qu'eux seuls citent, dans une archive zip de l'app.`,
    "La session se reprend normalement : le fil principal et la liste des agents restent.",
    "Tant que l'archive n'est pas restaurée : SendMessage vers ces agents échoue, et leur détail n'est plus visible sur claude.ai.",
    "« Restaurer » remet les fichiers à l'identique.",
    "Les sessions ouvertes dans une autre fenêtre ou une autre instance de l'app ne sont pas détectées (seulement si elles ont écrit depuis 10 min) : fermez-les avant.",
  ];
}

/** Texte de confirmation de « Vider les archives ». */
export function clearConfirmText(bytes: number, all: boolean, pendingBytes = 0): string {
  const kept = pendingBytes > 0 ? ` Les archives « à terminer » (${megabytes(pendingBytes)}) sont gardées.` : "";
  return `Supprimer définitivement ${all ? "toutes les archives terminées (tous les projets)" : "les archives terminées de ce projet"} (${megabytes(bytes)}) ? Les fils d'agents archivés ne pourront plus être restaurés.${kept}`;
}
