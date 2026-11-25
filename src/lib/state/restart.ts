// J17 : redémarrage pour mise à jour du cœur (étape E, interface). Modèle
// pur, testé sans le DOM (`e2e/unit/restart.test.ts`) :
// - libellés de la compilation du cœur et du bouton de redémarrage
//   (`coreUpdateView`, affichés par `RestartControl.svelte` dans la ligne
//   d'état) ;
// - construction et bornage de `RestartState` (`buildRestartState`,
//   `capRestartState` : 1 Mo comme `capUiSnapshot`) ;
// - application de `LaunchInfo.restored` au lancement suivant
//   (`planRestore` : ordre des onglets, onglet actif, saisies, historique ↑↓) ;
// - bandeaux de l'hôte : arrêté, incompatible, injoignable, remplacé
//   (`hostBanner`, `hostStateBanner` d'après `UiInfo.host`) ;
// - envoi au résultat inconnu (`isSendUncertain`, `sendUncertainText`).

import type { CoreUpdateStatus } from "../core/bindings/CoreUpdateStatus";
import type { HostState } from "../core/bindings/HostState";
import type { RestartState } from "../core/bindings/RestartState";
import type { RestartTab } from "../core/bindings/RestartTab";
import type { SessionKey } from "../core/bindings/SessionKey";
import type { SessionResync } from "../core/bindings/SessionResync";
import type { TabKind } from "./tabs";

// --- libellés -------------------------------------------------------------------

/** Durée lisible : « 8 s », « 2 min 05 s », « 1 h 03 min ». */
export function formatDuration(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} min ${String(s % 60).padStart(2, "0")} s`;
  return `${Math.floor(m / 60)} h ${String(m % 60).padStart(2, "0")} min`;
}

const short = (c: string) => c.slice(0, 7);

/** Action du bouton de la ligne d'état. */
export type RestartAction = "restart" | "restart_idle" | "force" | "retry";

export type CoreUpdateView = {
  /** Couleur : en cours, prêt, attente, échec. */
  tone: "run" | "ok" | "wait" | "err";
  text: string;
  /** Infobulle (commit complet, explication). */
  title: string;
  action: { kind: RestartAction; label: string } | null;
};

export const RESTART_LABEL = "Redémarrer";
export const RESTART_IDLE_LABEL = "Redémarrer au repos";
export const FORCE_LABEL = "Redémarrer quand même (les tours en cours seront perdus)";
export const RETRY_LABEL = "Réessayer";

/** « 1 session », « 3 sessions ». */
export function sessionsText(n: number): string {
  return `${n} session${n > 1 ? "s" : ""}`;
}

/**
 * Ce que la ligne d'état montre de `UiInfo.core_update` ; `null` au repos
 * (`idle`). `busy` : sessions pas encore au repos (attente du repli),
 * comptées par l'interface ; `now` en ms depuis l'epoch.
 */
export function coreUpdateView(s: CoreUpdateStatus | null | undefined, now: number, busy = 0): CoreUpdateView | null {
  if (!s) return null;
  switch (s.state) {
    case "idle":
      return null;
    case "building":
      return {
        tone: "run",
        text: `⟳ Compilation du cœur… ${formatDuration(now - s.since)}`,
        title: `Compilation en arrière-plan du commit ${s.commit} ; l'app reste utilisable.`,
        action: null,
      };
    case "ready":
      return s.reattach
        ? {
            tone: "ok",
            text: `✓ Nouveau cœur prêt (${short(s.commit)})`,
            title: `Redémarrer l'app sur le commit ${s.commit} : les sessions continuent (même processus claude.exe).`,
            action: { kind: "restart", label: RESTART_LABEL },
          }
        : {
            tone: "ok",
            text: `✓ Nouveau cœur prêt (${short(s.commit)}), hôte des sessions modifié`,
            title:
              `Le commit ${s.commit} change l'hôte des sessions : le redémarrage attend que toutes les ` +
              `sessions soient au repos, puis chaque onglet est repris par --resume.`,
            action: { kind: "restart_idle", label: RESTART_IDLE_LABEL },
          };
    case "waiting_idle": {
      const waited = now - s.since;
      const canForce = waited >= s.force_after_ms;
      const who = busy > 0 ? `du repos de ${sessionsText(busy)}` : "du repos des sessions";
      return {
        tone: "wait",
        text: `⏸ Redémarrage en attente ${who} · ${formatDuration(waited)}`,
        title: canForce
          ? `Commit ${s.commit} : le redémarrage peut être forcé ; les tours en cours seront perdus.`
          : `Commit ${s.commit} : forçage possible dans ${formatDuration(s.force_after_ms - waited)}.`,
        action: canForce ? { kind: "force", label: FORCE_LABEL } : null,
      };
    }
    case "installing":
      return {
        tone: "run",
        text: `⟳ Redémarrage sur le nouveau cœur (${short(s.commit)})…`,
        title: `Remplacement de l'exe et relance (commit ${s.commit}).`,
        action: null,
      };
    case "failed":
      return {
        tone: "err",
        text: `✗ Compilation du cœur en échec : ${s.reason}`,
        title: `Commit ${s.commit} : l'app actuelle continue. « Réessayer » relance la compilation.`,
        action: { kind: "retry", label: RETRY_LABEL },
      };
  }
}

/**
 * Faut-il relire `get_ui_info` régulièrement ? Le cœur n'émet pas
 * d'événement pour `core_update` : l'interface le relit pendant une
 * compilation, une attente ou une installation, et tant qu'une relance est
 * requise sans compilation encore annoncée.
 */
export function shouldPollCore(s: CoreUpdateStatus | null | undefined, restartRequired: string | null): boolean {
  if (!s) return restartRequired !== null;
  if (s.state === "building" || s.state === "waiting_idle" || s.state === "installing") return true;
  return s.state === "idle" && restartRequired !== null;
}

/** Relecture rapide (compilation, attente, installation, début d'une relance requise). */
export const CORE_POLL_MS = 2000;
/** Relance requise sans compilation annoncée : relecture rapide pendant 60 s… */
export const CORE_IDLE_FAST_MS = 60_000;
/** …puis toutes les 15 s… */
export const CORE_IDLE_SLOW_POLL_MS = 15_000;
/** …et arrêt après 10 min : la compilation n'a pas démarré. */
export const CORE_IDLE_GIVE_UP_MS = 600_000;

/**
 * Délai avant la prochaine relecture de `get_ui_info`, ou `null` : plus de
 * relecture. `idleWaitedMs` : temps passé avec une relance requise sans
 * compilation annoncée (`idle`).
 */
export function corePollDelay(
  s: CoreUpdateStatus | null | undefined,
  restartRequired: string | null,
  idleWaitedMs: number,
): number | null {
  if (!shouldPollCore(s, restartRequired)) return null;
  if (s && s.state !== "idle") return CORE_POLL_MS;
  if (idleWaitedMs < CORE_IDLE_FAST_MS) return CORE_POLL_MS;
  if (idleWaitedMs < CORE_IDLE_GIVE_UP_MS) return CORE_IDLE_SLOW_POLL_MS;
  return null;
}

/** Relance requise, compilation jamais annoncée après `CORE_IDLE_GIVE_UP_MS`. */
export function coreStalledView(): CoreUpdateView {
  return {
    tone: "err",
    text: "✗ Compilation du cœur non démarrée, voir le journal",
    title: "Une relance est requise mais aucune compilation n'a été annoncée en 10 min ; la relecture est arrêtée.",
    action: null,
  };
}

/** Durée affichée qui avance : horloge à la seconde utile. */
export function needsClock(s: CoreUpdateStatus | null | undefined): boolean {
  return s?.state === "building" || s?.state === "waiting_idle";
}

/** `restart_now(force)` pour une action ; `null` : l'action n'est pas un redémarrage. */
export function forceOf(kind: RestartAction): boolean | null {
  if (kind === "retry") return null;
  return kind === "force";
}

// --- repos des sessions ----------------------------------------------------------

/** Ce qu'il faut d'un magasin pour savoir s'il est au repos. */
export type IdleProbe = {
  status: string;
  questions: readonly unknown[];
  agents: readonly { status: string }[];
};

/**
 * Session pas au repos (au sens de `AllIdle` du cœur) : tour en cours,
 * question en attente, ou agent encore en cours. Approximation affichée ;
 * c'est le cœur qui décide.
 */
export function isBusy(s: IdleProbe): boolean {
  if (s.status === "Requesting" || s.status === "Streaming" || s.status === "Interrupting") return true;
  if (s.questions.length > 0) return true;
  return s.agents.some((a) => a.status === "Running" || a.status === "Starting");
}

/** Onglet vu par « Reprendre » (bandeau « hôte arrêté »). */
export type ResumeProbe = {
  id: number;
  kind: TabKind;
  /** `session_id` du CLI et dossier : sans eux, rien à reprendre. */
  sessionId: string | null;
  cwd: string | null;
  status: string;
  /** Arrêt demandé par l'interface (session arrêtée exprès) : pas une victime de l'hôte. */
  stoppedByUser: boolean;
  /** Reprise déjà lancée pour cet onglet (double clic). */
  resuming: boolean;
};

/**
 * Onglets à reprendre après l'arrêt de l'hôte : conversations dont le magasin
 * n'est plus vivant (`Exited`), sauf arrêt voulu, avec un `session_id` et
 * un dossier, et pas déjà en reprise. Les conversations fermées ne sont plus
 * dans la barre ; celles encore vivantes ne sont pas touchées.
 */
export function hostResumeTargets(tabs: readonly ResumeProbe[]): { id: number; cwd: string; sessionId: string }[] {
  return tabs
    .filter((t) => t.kind === "conversation" && t.status === "Exited" && !t.stoppedByUser && !t.resuming)
    .filter((t) => !!t.sessionId && !!t.cwd)
    .map((t) => ({ id: t.id, cwd: t.cwd!, sessionId: t.sessionId! }));
}

// --- construction de RestartState ----------------------------------------------

/**
 * Coupe `s` à `n` unités UTF-16 au plus, sur une frontière de point de code :
 * jamais de surrogate isolé (`serde_json` le refuserait dans `prepare_restart`).
 */
export function cutCodePoints(s: string, n: number): string {
  if (s.length <= n) return s;
  let end = Math.max(0, n);
  const c = s.charCodeAt(end - 1);
  if (end > 0 && c >= 0xd800 && c <= 0xdbff) end--;
  return s.slice(0, end);
}

/** Onglet tel que l'interface le connaît au clic sur « Redémarrer ». */
export type RestartTabInput = {
  id: number;
  kind: TabKind;
  session: SessionKey | null;
  /** `session_id` du CLI (`init`), pour `--resume` en repli. */
  cliSessionId: string | null;
  cwd: string | null;
  draft: string;
  sent: readonly string[];
};

/** Plafond de `RestartState` (octets UTF-8 du JSON), comme le cœur. */
export const RESTART_STATE_MAX_BYTES = 1_000_000;
/** Plafond d'un texte (saisie, envoi), en caractères, comme `UI_SNAPSHOT_LIMITS.entry`. */
export const RESTART_ENTRY_MAX = 100_000;
/** Envois gardés par onglet au plus (comme `UiSnapshot`). */
export const RESTART_SENT_MAX = 500;

export type RestartLimits = { bytes: number; entry: number };
export const RESTART_LIMITS: Readonly<RestartLimits> = { bytes: RESTART_STATE_MAX_BYTES, entry: RESTART_ENTRY_MAX };

/** Taille en octets UTF-8 du JSON de `v`. */
export function jsonBytes(v: unknown): number {
  return new TextEncoder().encode(JSON.stringify(v)).length;
}

/**
 * `RestartState` de la barre d'onglets : seules les conversations
 * (l'onglet d'un cycle d'amélioration n'est pas rouvert), dans l'ordre ;
 * l'onglet actif, ou s'il n'est pas une conversation la dernière affichée
 * (`lastConversation`), à défaut la première. Une conversation sans session
 * (sélecteur) garde son dossier. Plafonné par `capRestartState`.
 */
export function buildRestartState(
  tabs: readonly RestartTabInput[],
  active: number,
  lastConversation: number | null,
  ui: string,
  limits: RestartLimits = RESTART_LIMITS,
): RestartState {
  const conv = tabs.filter((t) => t.kind === "conversation");
  let i = conv.findIndex((t) => t.id === active);
  if (i < 0) i = conv.findIndex((t) => t.id === lastConversation);
  const state: RestartState = {
    tabs: conv.map(
      (t): RestartTab => ({
        session: t.session,
        cli_session_id: t.cliSessionId,
        cwd: t.cwd && t.cwd.trim() !== "" ? t.cwd : null,
        draft: t.draft,
        sent: t.sent.slice(-RESTART_SENT_MAX),
      }),
    ),
    active: Math.max(0, i),
    ui,
  };
  return capRestartState(state, limits);
}

/**
 * Plafonne `RestartState` à `limits.bytes` : chaque texte coupé à
 * `limits.entry` caractères ; puis, tant que c'est trop gros, les envois les
 * plus anciens de l'onglet qui en garde le plus ; puis l'état opaque `ui`
 * (remplacé par `{}`) ; enfin les saisies, la plus longue d'abord, coupées
 * de moitié. Ordre, onglet actif, sessions et dossiers ne sont jamais
 * retirés.
 */
export function capRestartState(s: RestartState, limits: RestartLimits = RESTART_LIMITS): RestartState {
  const cut = (x: string) => cutCodePoints(x, limits.entry);
  const out: RestartState = {
    ...s,
    tabs: s.tabs.map((t) => ({ ...t, draft: cut(t.draft), sent: t.sent.map(cut) })),
  };
  let size = jsonBytes(out);
  const bytes = (x: string) => jsonBytes(x) + 1;
  while (size > limits.bytes) {
    // L'onglet dont l'historique pèse le plus perd son envoi le plus ancien.
    let k = -1;
    let most = 0;
    out.tabs.forEach((t, j) => {
      const w = t.sent.reduce((a, x) => a + x.length, 0);
      if (t.sent.length > 0 && w >= most) {
        most = w;
        k = j;
      }
    });
    if (k < 0) break;
    const t = out.tabs[k];
    size -= bytes(t.sent[0]);
    out.tabs[k] = { ...t, sent: t.sent.slice(1) };
  }
  size = jsonBytes(out);
  if (size > limits.bytes && out.ui !== "{}") {
    out.ui = "{}";
    size = jsonBytes(out);
  }
  while (size > limits.bytes) {
    let k = -1;
    out.tabs.forEach((t, j) => {
      if (t.draft.length > 0 && (k < 0 || t.draft.length > out.tabs[k].draft.length)) k = j;
    });
    if (k < 0) break;
    const t = out.tabs[k];
    out.tabs[k] = { ...t, draft: cutCodePoints(t.draft, Math.floor(t.draft.length / 2)) };
    size = jsonBytes(out);
  }
  return out;
}

// --- état d'interface opaque (`RestartState.ui`) ---------------------------------

/** Ce que l'interface range dans `RestartState.ui` (JSON opaque pour le cœur). */
export type RestartUi = {
  v: 1;
  verbose: boolean;
  agentsDoneOpen: boolean;
  agentsWaitingOpen: boolean;
  agentsRunningOpen: boolean;
  /** Agents dépliés de l'onglet actif. */
  agentsOpen: string[];
  improveDismissed: string | null;
};

export function restartUiJson(u: Omit<RestartUi, "v">): string {
  return JSON.stringify({ v: 1, ...u, agentsOpen: u.agentsOpen.slice(-200) } satisfies RestartUi);
}

/** Relit `RestartState.ui`, champ par champ ; `null` s'il est illisible ou vide. */
export function parseRestartUi(json: string | null | undefined): RestartUi | null {
  if (!json) return null;
  try {
    const v = JSON.parse(json) as Partial<RestartUi> | null;
    if (!v || typeof v !== "object" || v.v !== 1) return null;
    return {
      v: 1,
      verbose: v.verbose === true,
      agentsDoneOpen: v.agentsDoneOpen === true,
      agentsWaitingOpen: v.agentsWaitingOpen !== false,
      agentsRunningOpen: v.agentsRunningOpen !== false,
      agentsOpen: Array.isArray(v.agentsOpen) ? v.agentsOpen.filter((x): x is string => typeof x === "string") : [],
      improveDismissed: typeof v.improveDismissed === "string" ? v.improveDismissed : null,
    };
  } catch {
    return null;
  }
}

// --- restauration au lancement ----------------------------------------------------

/** Onglet à rouvrir : session rattachée, reprise `--resume`, ou sélecteur. */
export type RestoredTab = {
  /** Session vivante rendue par `attach_sessions` (rattachement ou reprise par l'hôte). */
  live: SessionKey | null;
  /** Pas de session vivante : reprise par l'interface (`--resume`). */
  resume: { cwd: string; sessionId: string } | null;
  /** Ni l'un ni l'autre : sélecteur (des sessions du dossier s'il est connu). */
  cwd: string | null;
  draft: string;
  sent: string[];
};

export type RestorePlan = {
  tabs: RestoredTab[];
  /** Indice de l'onglet actif dans `tabs`. */
  active: number;
  /** Sessions principales vivantes absentes de l'état rendu : onglets ajoutés à la fin. */
  extra: SessionKey[];
};

/**
 * Plan de restauration : chaque onglet de `restored` retrouve sa session
 * vivante (même clé de l'hôte : rattachement ; sinon même `session_id` du CLI
 * dans `resumed_from` : reprise faite par le nouvel hôte), chacune au plus
 * une fois ; à défaut, reprise par `--resume` s'il a un `session_id` et un
 * dossier, sinon sélecteur. Seules les sessions `main` vivantes (`running`)
 * comptent.
 */
export function planRestore(
  restored: RestartState,
  live: readonly Pick<SessionResync, "session" | "role" | "resumed_from" | "running">[],
): RestorePlan {
  // Une session sortie (rendue une fois par l'hôte avec son `exited`) n'est
  // jamais rattachée : son onglet est repris comme si elle était absente.
  const mains = live.filter((r) => r.role === "main" && r.running);
  const used = new Set<SessionKey>();
  const tabs = restored.tabs.map((t): RestoredTab => {
    const byKey = t.session !== null ? mains.find((r) => r.session === t.session && !used.has(r.session)) : undefined;
    const byId =
      byKey ??
      (t.cli_session_id !== null
        ? mains.find((r) => r.resumed_from === t.cli_session_id && !used.has(r.session))
        : undefined);
    const base = { draft: t.draft, sent: [...t.sent].slice(-RESTART_SENT_MAX), cwd: t.cwd };
    if (byId) {
      used.add(byId.session);
      return { ...base, live: byId.session, resume: null };
    }
    if (t.cli_session_id !== null && t.cwd) return { ...base, live: null, resume: { cwd: t.cwd, sessionId: t.cli_session_id } };
    return { ...base, live: null, resume: null };
  });
  const extra = mains.filter((r) => !used.has(r.session)).map((r) => r.session);
  const active = tabs.length === 0 ? 0 : Math.min(Math.max(0, Math.trunc(restored.active) || 0), tabs.length - 1);
  return { tabs, active, extra };
}

/**
 * Clé du `sessionStorage` : `LaunchInfo.restored` déjà appliqué dans ce
 * processus. Un rechargement de l'interface (bascule) le relirait sinon une
 * seconde fois ; le `sessionStorage` ne survit pas au redémarrage.
 */
export const RESTORED_APPLIED_KEY = "orchestrator.restored.applied.v1";

// --- bandeaux de l'hôte -----------------------------------------------------------

/**
 * Signaux du cœur sur une session : `notice` de code `host.stopped` (hôte des
 * sessions arrêté ou planté : les `claude.exe` sont morts), `host.incompatible`
 * (hôte d'un autre `PROTOCOL_VERSION` : aucune commande ne lui passe, sessions
 * dans l'app) ou `host.unavailable` (hôte injoignable ou non reconnu au
 * démarrage : sessions dans l'app). Sans session ouverte, le même état vient
 * de `UiInfo.host` (`hostStateBanner`).
 */
export const HOST_STOPPED_CODE = "host.stopped";
export const HOST_INCOMPATIBLE_CODE = "host.incompatible";
export const HOST_UNAVAILABLE_CODE = "host.unavailable";

export type HostBannerKind = "stopped" | "incompatible" | "unavailable" | "replaced";
export type HostBanner = { kind: HostBannerKind; text: string };

export function isHostNotice(code: string): boolean {
  return code === HOST_STOPPED_CODE || code === HOST_INCOMPATIBLE_CODE || code === HOST_UNAVAILABLE_CODE;
}

/** Genre de bandeau d'une `notice` `host.*` (`null` : autre code). */
export function hostNoticeKind(code: string): HostBannerKind | null {
  if (code === HOST_STOPPED_CODE) return "stopped";
  if (code === HOST_INCOMPATIBLE_CODE) return "incompatible";
  if (code === HOST_UNAVAILABLE_CODE) return "unavailable";
  return null;
}

const NOT_KEPT = "les sessions tournent dans l'app et ne survivront pas à un redémarrage pour mise à jour";

/**
 * Texte du bandeau pour un signal de l'hôte (`detail` : précision du cœur,
 * facultative ; `refused` : hôte injoignable parce que son image n'est pas
 * reconnue).
 */
export function hostBanner(kind: HostBannerKind, detail: string | null = null, refused = false): HostBanner {
  const more = detail ? ` (${detail})` : "";
  switch (kind) {
    case "stopped":
      return {
        kind,
        text: `Hôte des sessions arrêté${more} : les tours en cours sont perdus. « Reprendre » relance chaque conversation par --resume.`,
      };
    case "incompatible":
      return {
        kind,
        text: `Hôte des sessions incompatible${more} : aucune commande ne lui est envoyée, ${NOT_KEPT}. Il s'arrêtera quand ses sessions seront finies ; relancer l'app ensuite.`,
      };
    case "unavailable":
      return {
        kind,
        text: refused
          ? `Hôte des sessions non reconnu${more} : il n'est pas utilisé, ${NOT_KEPT}.`
          : `Hôte des sessions injoignable${more} : ${NOT_KEPT}.`,
      };
    case "replaced":
      return {
        kind,
        text: "Une autre fenêtre de l'app a pris la main sur l'hôte des sessions : cette fenêtre ne reçoit plus ses conversations.",
      };
  }
}

/**
 * Bandeau de l'hôte d'après `UiInfo.host` (même sans session ouverte), avec
 * une clé stable par état et raison ; `null` : connecté, connexion en cours
 * ou sessions dans l'app par choix.
 */
export function hostStateBanner(h: HostState | null | undefined): (HostBanner & { key: string }) | null {
  if (!h) return null;
  switch (h.state) {
    case "connecting":
    case "connected":
      return null;
    case "incompatible":
      return { ...hostBanner("incompatible", `protocole ${h.proto}`), key: `info:incompatible:${h.pid}:${h.proto}` };
    case "lost":
      return { ...hostBanner("stopped", h.reason), key: `info:lost:${h.reason}` };
    case "replaced":
      return { ...hostBanner("replaced"), key: "info:replaced" };
    case "unavailable":
      return { ...hostBanner("unavailable", h.reason, h.refused), key: `info:unavailable:${h.reason}` };
  }
}

// --- envoi incertain ---------------------------------------------------------------

/**
 * Message exact de l'erreur `Io` d'un envoi (message, réponse à une question)
 * dont la remise est inconnue : pipe de l'hôte coupé ou délai dépassé après
 * l'écriture (`api::remote::SEND_UNCERTAIN` côté cœur).
 */
export const SEND_UNCERTAIN = "envoi incertain : vérifiez la conversation avant de renvoyer";

/** Vrai si `err` est l'erreur « envoi incertain » du cœur. */
export function isSendUncertain(err: unknown): boolean {
  return (
    !!err &&
    typeof err === "object" &&
    (err as { kind?: unknown }).kind === "io" &&
    (err as { message?: unknown }).message === SEND_UNCERTAIN
  );
}

/** Texte du bandeau d'un envoi au résultat inconnu (`what` : « message », « réponse »). */
export function sendUncertainText(what: "message" | "réponse"): string {
  return `Envoi incertain : l'hôte des sessions n'a pas confirmé la remise de ${what === "message" ? "ce message" : "cette réponse"}. Vérifiez la conversation avant de renvoyer, pour ne pas l'envoyer deux fois.`;
}
