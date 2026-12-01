// Client du cœur Rust : appels typés des commandes Tauri (plan 1.5).
// Les types viennent de ./bindings, générés depuis Rust par ts-rs
// (`npm run bindings`) : ne pas les éditer à la main.

import { Channel, invoke } from "@tauri-apps/api/core";
import type { Answer } from "./bindings/Answer";
import type { BridgeInfo } from "./bindings/BridgeInfo";
import type { BridgeState } from "./bindings/BridgeState";
import type { CoreError } from "./bindings/CoreError";
import type { CoreEvent } from "./bindings/CoreEvent";
import type { CoreUpdateStatus } from "./bindings/CoreUpdateStatus";
import type { Diagnostics } from "./bindings/Diagnostics";
import type { ExitInfo } from "./bindings/ExitInfo";
import type { FormAnswer } from "./bindings/FormAnswer";
import type { HistoryLoaded } from "./bindings/HistoryLoaded";
import type { ImproveStatus } from "./bindings/ImproveStatus";
import type { ImproveWaiting } from "./bindings/ImproveWaiting";
import type { InterruptAck } from "./bindings/InterruptAck";
import type { LaunchInfo } from "./bindings/LaunchInfo";
import type { MainPushResult } from "./bindings/MainPushResult";
import type { RemoteControlRequest } from "./bindings/RemoteControlRequest";
import type { RestartState } from "./bindings/RestartState";
import type { RestartTab } from "./bindings/RestartTab";
import type { SessionKey } from "./bindings/SessionKey";
import type { SessionResync } from "./bindings/SessionResync";
import type { SessionStarted } from "./bindings/SessionStarted";
import type { SessionSummary } from "./bindings/SessionSummary";
import type { SkipReason } from "./bindings/SkipReason";
import type { UiInfo } from "./bindings/UiInfo";

export type {
  Answer,
  BridgeInfo,
  BridgeState,
  CoreError,
  CoreEvent,
  CoreUpdateStatus,
  Diagnostics,
  ExitInfo,
  FormAnswer,
  HistoryLoaded,
  ImproveStatus,
  ImproveWaiting,
  InterruptAck,
  LaunchInfo,
  MainPushResult,
  RemoteControlRequest,
  RestartState,
  RestartTab,
  SessionKey,
  SessionResync,
  SessionStarted,
  SessionSummary,
  SkipReason,
  UiInfo,
};

/** Erreur d'une commande : `{ kind, message? }` (CoreError côté Rust). */
export function describeError(e: unknown): string {
  if (e && typeof e === "object" && "kind" in e) {
    const ce = e as CoreError;
    return "message" in ce && ce.message ? `${ce.kind} : ${ce.message}` : ce.kind;
  }
  return String(e);
}

/**
 * Début du message `spawn_failed` d'un démarrage abandonné pour délai
 * (`INIT_TIMEOUT_PREFIX`, `src-tauri/src/process/startwatch.rs`) : claude.exe
 * n'a pas répondu à `initialize` à temps (silence trop long ou limite
 * globale). L'écran d'échec propose alors « Réessayer avec plus de temps ».
 */
export const INIT_TIMEOUT_PREFIX = "pas de réponse à initialize (délai dépassé)";

/** Vrai si l'erreur de `start_session` est un abandon pour délai d'`initialize`. */
export function isStartTimeout(e: unknown): boolean {
  if (!e || typeof e !== "object" || !("kind" in e)) return false;
  const ce = e as { kind: string; message?: unknown };
  return ce.kind === "spawn_failed" && typeof ce.message === "string" && ce.message.startsWith(INIT_TIMEOUT_PREFIX);
}

/** Facteur de patience maximal (`MAX_START_PATIENCE` du cœur). */
export const MAX_START_PATIENCE = 8;

export const getLaunchInfo = () => invoke<LaunchInfo>("get_launch_info");

/**
 * `start_session`. `patience` : facteur de l'attente de la réponse à
 * `initialize` (30 s de silence, 3 min en tout, multipliés ; 1 par défaut,
 * 8 au plus) ; « Réessayer avec plus de temps » le double.
 */
export function startSession(
  cwd: string,
  onEvents: (batch: CoreEvent[]) => void,
  opts: { resume?: string | null; model?: string | null; patience?: number | null } = {},
): Promise<SessionStarted> {
  const events = new Channel<CoreEvent[]>();
  events.onmessage = onEvents;
  return invoke<SessionStarted>("start_session", {
    cwd,
    resume: opts.resume ?? null,
    model: opts.model ?? null,
    patience: opts.patience ?? null,
    events,
  });
}

export const sendMessage = (session: SessionKey, text: string) =>
  invoke<void>("send_message", { session, text });

export const interrupt = (session: SessionKey, cancel_queued = false) =>
  invoke<InterruptAck>("interrupt", { session, cancel_queued });

export const setModel = (session: SessionKey, model: string) =>
  invoke<string>("set_model", { session, model });

// --- J18 : accès mobile (Remote Control de claude.ai/code) --------------------

/**
 * Active, reconnecte (`reattach_session_id`) ou coupe l'accès mobile d'une
 * session. L'état suit dans le flux de la session (`kind: "bridge"`).
 */
export const remoteControl = (session: SessionKey, req: RemoteControlRequest) =>
  invoke<BridgeInfo>("remote_control", { session, req });

/** Ouvre une adresse `https://claude.ai/…` dans le navigateur par défaut. */
export const openUrl = (url: string) => invoke<void>("open_url", { url });

/**
 * J20 : fichier vu par un agent, ouvert avec l'application associée
 * (`open` : extensions de texte/code seulement) ou montré dans l'Explorateur
 * (`reveal`). Chemin absolu d'un fichier existant ; rien n'est exécuté.
 */
export const openPath = (path: string, mode: "open" | "reveal") => invoke<void>("open_path", { path, mode });

export const answerQuestion = (
  session: SessionKey,
  request_id: string,
  answers: Record<string, Answer>,
  response: string | null = null,
) => invoke<void>("answer_question", { session, request_id, answers, response });

export const skipQuestion = (session: SessionKey, request_id: string, reason: SkipReason) =>
  invoke<void>("skip_question", { session, request_id, reason });

/**
 * J19 : réponse de l'utilisateur à un formulaire dynamique (décision 27),
 * avec la version de la question affichée. Le message fabriqué par le cœur
 * revient par `form_message`, puis part à l'agent qui attend
 * (`form_delivered`) ou au fil principal au repos (`user_message` d'origine
 * `Form`). Refusée (`invalid_argument`, rien n'est changé) si la question a
 * changé de version, est masquée, ou si le formulaire est interrompu.
 */
export const answerForm = (session: SessionKey, form_id: string, answer: FormAnswer) =>
  invoke<void>("form_answer", { session, form_id, answer });

/**
 * J19 : renvoie au fil principal les réponses d'un formulaire interrompu
 * (`form_restored`, relu à la reprise), en un message utilisateur d'origine
 * `Form`, au repos.
 */
export const resendForm = (session: SessionKey, form_id: string) =>
  invoke<void>("form_resend", { session, form_id });

export const listSessions = (cwd: string) => invoke<SessionSummary[]>("list_sessions", { cwd });

/** Historique relu dans le transcript (J11) : `CoreEvent` déjà réduits et compteurs. */
export const loadHistory = (session: SessionKey, session_id: string) =>
  invoke<HistoryLoaded>("load_history", { session, session_id });

export const stopSession = (session: SessionKey) => invoke<ExitInfo>("stop_session", { session });

export const getDiagnostics = () => invoke<Diagnostics>("get_diagnostics");

// --- J14 : auto-amélioration (spec, décisions 15 à 19) ------------------------

/**
 * Rattache l'interface (re)chargée aux sessions vivantes du cœur : `onEvents`
 * reçoit ensuite les lots de **toutes** les sessions (chaque `CoreEvent`
 * porte sa `session`), y compris la session d'amélioration. La réponse donne
 * de quoi reconstruire chaque session (historique repris, puis journal).
 */
export function attachSessions(onEvents: (batch: CoreEvent[]) => void): Promise<SessionResync[]> {
  const events = new Channel<CoreEvent[]>();
  events.onmessage = onEvents;
  return invoke<SessionResync[]>("attach_sessions", { events });
}

/** Signal « prêt » (watchdog de 5 s) ; `hash` : `__UI_HASH__`, `null` pour l'interface embarquée. */
export const uiReady = (hash: string | null) => invoke<boolean>("ui_ready", { hash });

export const getUiInfo = () => invoke<UiInfo>("get_ui_info");

/** `/ameliorer <request>` ; l'avancement arrive par l'événement global `IMPROVE_EVENT`. */
export const improveStart = (request: string) => invoke<ImproveStatus>("improve_start", { request });

export const improveCancel = (id: string) => invoke<void>("improve_cancel", { id });

/** J16 : message de l'utilisateur à la session de l'amélioration `id` (onglet d'amélioration). */
export const improveSend = (id: string, text: string) => invoke<void>("improve_send", { id, text });

/** J16 : « Valider » : contrôles et tests relancés pour l'amélioration `id` en attente. */
export const improveValidate = (id: string) => invoke<void>("improve_validate", { id });

/** J16 : interrompt le tour en cours de la session de l'amélioration `id` (Échap). */
export const improveInterrupt = (id: string) => invoke<void>("improve_interrupt", { id });

/** J16 : onglet de l'amélioration `id` (terminée) fermé : le cœur libère son journal. */
export const improveDismiss = (id: string) => invoke<void>("improve_dismiss", { id });

/** Revient à la version précédente de l'interface. */
export const uiRollback = () => invoke<UiInfo>("ui_rollback");

/** J17 : état de l'interface confié au cœur avant un redémarrage (rendu par `LaunchInfo.restored`). */
export const prepareRestart = (state: RestartState) => invoke<void>("prepare_restart", { state });

/** J17 : redémarrer sur l'exe compilé ; `force` : sans attendre le repos (repli, après 10 min). */
export const restartNow = (force: boolean) => invoke<CoreUpdateStatus>("restart_now", { force });

/** J17 : relancer une compilation du cœur en échec. */
export const coreBuildRetry = () => invoke<CoreUpdateStatus>("core_build_retry");

/** Nom de l'événement global Tauri qui porte un `ImproveStatus` (`IMPROVE_EVENT` côté Rust). */
export const IMPROVE_EVENT = "improve_status";

/**
 * Commandes d'auto-amélioration vues par l'interface : réelles (`tauriSelfUpdate`)
 * ou simulées (`MockSelfUpdate`, `mock.ts`), même forme. `onImproveStatus`
 * abonne à l'avancement (`IMPROVE_EVENT`) et rend de quoi se désabonner.
 */
export type SelfUpdateApi = {
  attachSessions(onEvents: (batch: CoreEvent[]) => void): Promise<SessionResync[]>;
  uiReady(hash: string | null): Promise<boolean>;
  getUiInfo(): Promise<UiInfo>;
  improveStart(request: string): Promise<ImproveStatus>;
  improveCancel(id: string): Promise<void>;
  improveSend(id: string, text: string): Promise<void>;
  improveValidate(id: string): Promise<void>;
  improveInterrupt(id: string): Promise<void>;
  improveDismiss(id: string): Promise<void>;
  uiRollback(): Promise<UiInfo>;
  /** J17 : redémarrage pour mise à jour du cœur (étape 0 : commandes provisoires du cœur). */
  prepareRestart(state: RestartState): Promise<void>;
  restartNow(force: boolean): Promise<CoreUpdateStatus>;
  coreBuildRetry(): Promise<CoreUpdateStatus>;
  onImproveStatus(cb: (s: ImproveStatus) => void): Promise<() => void>;
};

export const tauriSelfUpdate: SelfUpdateApi = {
  attachSessions,
  uiReady,
  getUiInfo,
  improveStart,
  improveCancel,
  improveSend,
  improveValidate,
  improveInterrupt,
  improveDismiss,
  uiRollback,
  prepareRestart,
  restartNow,
  coreBuildRetry,
  async onImproveStatus(cb) {
    const { listen } = await import("@tauri-apps/api/event");
    const un = await listen<ImproveStatus>(IMPROVE_EVENT, (e) => cb(e.payload));
    return () => {
      try {
        un?.();
      } catch {
        // Déjà désabonné (page déchargée).
      }
    };
  },
};
