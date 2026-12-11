// Jauges d'usage de la barre d'état : limite du forfait (`rate_limit`),
// fenêtre de contexte et coût (`turn_result`). Mis à jour à chaque
// événement ; rien n'est inventé : une jauge sans donnée n'est pas affichée.

/** Un `rate_limit` reçu. */
export interface LimitView {
  kind: string | null;
  status: string;
  utilization: number | null;
  resetsAt: number | null;
}

/** Ce que la barre d'état montre de l'usage d'une session. */
export interface UsageView {
  /** Dernier `rate_limit` : fenêtre la plus contraignante selon le CLI. */
  limit: LimitView | null;
  /**
   * Dernier `rate_limit` d'une fenêtre hebdomadaire (`seven_day*`), gardé
   * quand le CLI repasse à la fenêtre de 5 h : le cœur ne transmet que la
   * fenêtre la plus contraignante. Absent tant qu'aucune n'a été reçue.
   */
  weekly?: LimitView;
  /** Contexte du dernier tour (tokens), `null` si inconnu. */
  contextUsed: number | null;
  contextWindow: number | null;
  /** `total_cost_usd` du dernier tour (cumulé par le CLI pour son processus). */
  costUsd: number | null;
}

export function emptyUsage(): UsageView {
  return { limit: null, contextUsed: null, contextWindow: null, costUsd: null };
}

/** Fenêtre hebdomadaire (`seven_day`, `seven_day_opus`…) ? */
export function isWeekly(kind: string | null): boolean {
  return kind?.startsWith("seven_day") ?? false;
}

/** Libellé court de la fenêtre de limite (`five_hour` → « 5h »). */
export function limitLabel(kind: string | null): string {
  switch (kind) {
    case "five_hour":
      return "5h";
    case "seven_day":
      return "7j";
    case "seven_day_opus":
      return "7j opus";
    case "seven_day_sonnet":
      return "7j sonnet";
    case null:
      return "forfait";
    default:
      return kind.replace(/_/g, " ");
  }
}

/** Fraction bornée à [0, 1], ou `null`. */
export function contextFraction(u: UsageView): number | null {
  if (u.contextUsed === null || !u.contextWindow) return null;
  return Math.min(1, Math.max(0, u.contextUsed / u.contextWindow));
}

/** Barre texte de `width` cases : « ▰▰▰▱▱ ». */
export function bar(frac: number, width = 8): string {
  const f = Math.min(1, Math.max(0, frac));
  const n = Math.round(f * width);
  return "▰".repeat(n) + "▱".repeat(width - n);
}

/** Niveau de couleur : `ok` sous 70 %, `warn` sous 90 %, `high` au-delà. */
export function level(frac: number, status?: string): "ok" | "warn" | "high" {
  if (status && status !== "allowed" && status !== "allowed_warning") return "high";
  if (frac >= 0.9) return "high";
  if (frac >= 0.7 || status === "allowed_warning") return "warn";
  return "ok";
}

/** Temps restant avant `resetsAt` (secondes epoch) : « 2h05 », « 12 min », « 3j 4h ». */
export function resetIn(resetsAt: number, nowMs: number): string {
  const s = Math.max(0, Math.round(resetsAt - nowMs / 1000));
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h${String(m % 60).padStart(2, "0")}`;
  return `${Math.floor(h / 24)}j ${h % 24}h`;
}

/** « 0,42 $ » (deux décimales, trois sous 0,10 $). */
export function cost(usd: number): string {
  return `${usd.toFixed(usd < 0.1 ? 3 : 2).replace(".", ",")} $`;
}
