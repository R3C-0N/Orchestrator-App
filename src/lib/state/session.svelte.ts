// Magasin d'une session côté interface (plan 1.6).
//
// Il consomme les `CoreEvent` du cœur (ou du mode simulé) et tient le fil
// principal à plat, une `Row` par ligne virtualisée :
// - `rows` est en `$state.raw` : on remplace le tableau (une copie par image
//   au plus), on ne rend jamais réactif chaque objet. Le coût reste constant
//   sur une longue session.
// - `live` est la seule ligne réactive en profondeur : le bloc de texte en
//   cours de streaming. Elle est aussi dans `rows` (même objet), donc ses
//   `text_delta` ne touchent ni le tableau ni les autres lignes.
// - Les lots reçus sont mis en file et appliqués dans un seul
//   `requestAnimationFrame` par image (`push`). `apply` applique tout de suite
//   (tests, historique).
// - Les messages d'un sous-agent (`thread !== "main"`) vont dans `threads`,
//   jamais dans `rows`.

import type { AgentEvent } from "../core/bindings/AgentEvent";
import type { CommandInfo } from "../core/bindings/CommandInfo";
import type { CoreEvent } from "../core/bindings/CoreEvent";
import type { JsonValue } from "../core/bindings/serde_json/JsonValue";
import type { McpServer } from "../core/bindings/McpServer";
import type { ModelInfo } from "../core/bindings/ModelInfo";
import type { NoticeLevel } from "../core/bindings/NoticeLevel";
import type { QuestionItem } from "../core/bindings/QuestionItem";
import type { ResultPart } from "../core/bindings/ResultPart";
import type { SessionState } from "../core/bindings/SessionState";
import type { UserOrigin } from "../core/bindings/UserOrigin";
import { FormsStore } from "./forms.svelte";
import { IMPROVE_TURN_END, IMPROVE_UNMERGED, improvePromptLine, isImproveNotice } from "./improve";
import { forgetRemote, migrateRemote, rememberRemote, remoteEntry, type BridgeView } from "./remoteControl";
import { emptyUsage, isWeekly, type UsageView } from "./usage";

/** `at` : horodatage `t` de l'événement source (ms epoch), pour le rendu (heure, durée). */
export type UserRow = { kind: "user"; id: string; text: string; origin: UserOrigin; at: number };
export type AssistantTextRow = {
  kind: "assistant";
  id: string;
  /** `thread/msg/index` : clé du bloc dans le flux. */
  block: string;
  text: string;
  done: boolean;
  at: number;
};
export type ToolResult = { text: string; isError: boolean; meta: JsonValue | null };
export type ToolCallRow = {
  kind: "tool";
  id: string;
  toolUseId: string;
  name: string;
  input: JsonValue | null;
  result: ToolResult | null;
  at: number;
};
export type AgentCallRow = { kind: "agent"; id: string; toolUseId: string; agent: AgentEvent };
/** Fin d'un agent lancé en arrière-plan : ligne ajoutée au moment où il finit (`06`). */
export type AgentDoneRow = { kind: "agentDone"; id: string; toolUseId: string; agent: AgentEvent; at: number };
export type TurnResultRow = {
  kind: "turn";
  id: string;
  subtype: string;
  isError: boolean;
  durationMs: number;
  result: string | null;
  at: number;
  /** Agents d'arrière-plan encore en cours à la fin du tour (« Waiting for N background agents », `05`). */
  waiting: number;
};
export type NoticeRow = { kind: "notice"; id: string; level: NoticeLevel; code: string; message: string };
export type InterruptedRow = { kind: "interrupted"; id: string; text: string };
/**
 * Ligne grise de l'app dans le fil, sans puce : « ⎿  Début de l'historique
 * omis (N lignes) » en tête d'un historique repris tronqué. Elle défile avec
 * le reste du fil.
 */
export type PlainTextRow = { kind: "plain"; id: string; text: string };
/**
 * J19 : encart d'un formulaire dynamique (décision 27). Fil principal : il
 * remplace la ligne de l'appel `formulaire_ouvrir` (même `id`) ; sous-agent :
 * ajouté à la suite du fil à l'ouverture.
 */
export type FormRow = { kind: "form"; id: string; formId: string; toolUseId: string | null; thread: string };

export type Row =
  | UserRow
  | AssistantTextRow
  | ToolCallRow
  | AgentCallRow
  | AgentDoneRow
  | TurnResultRow
  | NoticeRow
  | InterruptedRow
  | PlainTextRow
  | FormRow;

/** `id` : unique dans la session (clé d'affichage), `seq` : événement source ou -1. */
export type Notice = { id: number; level: NoticeLevel; code: string; message: string; seq: number; detail?: unknown };
export type Question = {
  requestId: string;
  toolUseId: string | null;
  /**
   * Fil qui attend la réponse : `"main"`, ou le `tool_use_id` de l'agent dont
   * le fil pose la question (groupe « en attente » de la colonne des agents).
   */
  thread: string;
  questions: QuestionItem[];
  canSkip: boolean;
};
export type SessionMeta = {
  /** Dossier de travail (`starting.cwd`) : chemins relatifs du rendu. */
  cwd: string | null;
  version: string | null;
  model: string | null;
  sessionId: string | null;
  permissionMode: string | null;
  models: ModelInfo[];
  commands: CommandInfo[];
  capabilities: string[];
  mcp: McpServer[];
};

/** Planificateur d'image ; remplaçable en test. */
export type FrameScheduler = (cb: () => void) => void;

/**
 * Rôle du magasin : `improve` pour la conversation d'une amélioration (J16,
 * onglet d'amélioration) : les `notice` `improve.*` (étapes du pipeline) sont
 * des lignes du fil, et la sortie du processus entre deux tours est attendue
 * (pas de bandeau `exited`).
 */
export type StoreRole = "main" | "improve";

const defaultScheduler: FrameScheduler = (cb) =>
  typeof requestAnimationFrame === "function" ? requestAnimationFrame(() => cb()) : setTimeout(cb, 16);

function blockKey(thread: string, msg: string, index: number): string {
  return `${thread}/${msg}/${index}`;
}

function resultText(parts: ResultPart[]): string {
  return parts
    .map((p) => (p.type === "Text" ? p.text : p.type === "Image" ? "[image]" : "[contenu]"))
    .join("\n");
}

/** États finaux d'un agent. */
const AGENT_OVER = new Set<AgentEvent["status"]>(["Completed", "Failed", "Stopped"]);

const INTERRUPTED_TEXT = "Interrupted · What should Claude do instead?";

/** J18 : marque d'un message tapé sur le téléphone (ligne grise sous le message). */
export const REMOTE_MARK_TEXT = "depuis le mobile";

export class SessionStore {
  /** Fil principal à plat (une ligne virtualisée par `Row`). */
  rows: Row[] = $state.raw([]);
  /** Bloc de texte en cours de streaming, réactif en profondeur. */
  live: AssistantTextRow | null = $state(null);
  agents: AgentEvent[] = $state([]);
  /**
   * Questions en attente, dans l'ordre d'arrivée (une par `request_id`) :
   * le fil principal et des sous-agents peuvent attendre en même temps. La
   * carte affiche la plus ancienne ; la suivante paraît quand elle est fermée.
   */
  questions: Question[] = $state.raw([]);

  /** Question affichée : la plus ancienne en attente. */
  get question(): Question | null {
    return this.questions[0] ?? null;
  }

  /**
   * Remplace la question de même `request_id` (carte remise à zéro après une
   * erreur d'envoi : nouvel objet, même requête) ou l'ajoute en fin de file.
   */
  putQuestion(q: Question): void {
    const i = this.questions.findIndex((x) => x.requestId === q.requestId);
    this.questions = i < 0 ? [...this.questions, q] : this.questions.map((x, k) => (k === i ? q : x));
  }

  /**
   * Retire la question `requestId`, qu'elle soit affichée ou non ; rien si
   * elle n'est pas (ou plus) en attente. Jamais « la question affichée » :
   * une autre a pu arriver entre-temps.
   */
  removeQuestion(requestId: string): void {
    if (this.questions.some((q) => q.requestId === requestId))
      this.questions = this.questions.filter((q) => q.requestId !== requestId);
  }
  meta: SessionMeta = $state({
    cwd: null,
    version: null,
    model: null,
    sessionId: null,
    permissionMode: null,
    models: [],
    commands: [],
    capabilities: [],
    mcp: [],
  });
  status: SessionState | "Starting" = $state("Starting");
  /**
   * J18 : `remote_control_available` de `ready` (`null` : drapeau absent ou
   * `ready` pas encore reçu ; le bouton « Accès mobile » reste grisé).
   */
  remoteAvailable: boolean | null = $state(null);
  /** J18 : état du pont (`bridge`), `null` tant qu'il n'a jamais été activé. */
  bridge: BridgeView | null = $state(null);
  /** Jauges d'usage de la barre d'état (limite du forfait, contexte, coût). */
  usage: UsageView = $state(emptyUsage());
  /**
   * J18 : nom donné à l'activation (« <projet> · <titre> »), gardé avec le
   * `bridge_session_id` pour la reconnexion (`remoteControl.ts`).
   */
  remoteName: string | null = null;
  /**
   * J18 : conversation reprise (`--resume <id>`) : son `session_id` du CLI,
   * connu avant le premier `init` (qui n'arrive qu'au premier tour).
   */
  resumedFrom: string | null = null;
  /**
   * J18 : exposition voulue par l'utilisateur. `true` : activée (ou
   * reconnexion) dans cet onglet ; `false` : coupée, onglet fermé ou
   * conversation quittée : plus rien n'écrit l'entrée de reconnexion, même
   * une réponse ou un `bridge` arrivé après ; `null` (rattachement après un
   * rechargement) : seule une entrée déjà présente est rafraîchie.
   */
  remoteWanted: boolean | null = null;

  /** `session_id` du CLI de la conversation (`init`, sinon celui de la reprise), ou `null`. */
  get cliSessionId(): string | null {
    return this.meta.sessionId ?? this.resumedFrom;
  }
  banners: Notice[] = $state([]);
  /** Durée de réflexion (blocs Thinking) du tour en cours, en ms : « thought for Ns » (`k1`). */
  thinkingMs = $state(0);
  /** Dernier `seq` appliqué (détection de trou). */
  lastSeq = $state(-1);
  gaps = $state(0);
  /** Événements rejetés parce que leur application a levé une exception. */
  failed = $state(0);

  /**
   * Fils des sous-agents, par `tool_use_id` de l'appel Agent. Non réactifs
   * (les lignes sont mutées sur place) : `threadsRev` avance à chaque lot
   * qui touche un fil, pour que la colonne des agents (J9, bonus) relise.
   */
  readonly threads = new Map<string, Row[]>();
  /** Révision des fils des sous-agents (+1 par lot qui en modifie un). */
  threadsRev = $state(0);
  /** Notices Info (auto-allow…) : hors du fil, gardées pour les diagnostics. */
  readonly infos: Notice[] = [];
  /** J19 : formulaires dynamiques de la session (encarts, rappel, agents en attente). */
  readonly forms = new FormsStore();
  /** `tool_use_id` → index dans `rows` (outil ou appel Agent). */
  readonly byToolUse = new Map<string, number>();

  /** Appelé après chaque application, avec le `t` de chaque `text_delta` du fil principal. */
  onApplied: ((info: { deltaTs: number[]; count: number }) => void) | null = null;
  /**
   * J20 : reçoit chaque lot appliqué (direct, historique, rattachement), après
   * son application : source du graphe des fichiers vus (`graph/sessionFeed.ts`).
   */
  onEvents: ((events: CoreEvent[]) => void) | null = null;

  #queue: CoreEvent[] = [];
  #scheduled = false;
  #schedule: FrameScheduler;
  /** Lignes du bloc vivant : index dans `rows`, par clé de bloc. */
  #blockIndex = new Map<string, number>();
  /**
   * J19 : encarts de formulaires restaurés (`form_restored`) ajoutés en fin
   * de fil faute de l'appel dans l'historique : `tool_use_id` d'ancrage →
   * `id` de la ligne.
   */
  #floating = new Map<string, string>();
  /** Copie de travail de `rows` pendant une application (copie paresseuse). */
  #next: Row[] | null = null;
  #idn = 0;
  #thinkStart: number | null = null;
  #noticeId = 0;
  /** Conversation d'amélioration : `improve.turn_end` reçu depuis le dernier `starting` (arrêt voulu). */
  #turnEnded = false;
  /** Conversation d'amélioration : premier message (prompt du pipeline) déjà replié. */
  #promptSeen = false;
  /** Prompt complet du premier tour d'une amélioration (le fil n'en montre qu'une ligne). */
  improvePrompt: string | null = null;

  /** `improve` : conversation d'une amélioration (voir `StoreRole`). */
  readonly role: StoreRole;

  constructor(schedule: FrameScheduler = defaultScheduler, role: StoreRole = "main") {
    this.#schedule = schedule;
    this.role = role;
  }

  /** Reçoit un lot du canal ; il sera appliqué à la prochaine image. */
  push = (batch: CoreEvent[]): void => {
    for (const ev of batch) this.#queue.push(ev);
    if (!this.#scheduled) {
      this.#scheduled = true;
      this.#schedule(this.flush);
    }
  };

  /** Applique la file maintenant (appelé par l'image planifiée). */
  flush = (): void => {
    this.#scheduled = false;
    if (this.#queue.length === 0) return;
    const q = this.#queue;
    this.#queue = [];
    this.apply(q);
  };

  /**
   * Applique des événements tout de suite. Un événement qui lève une
   * exception est compté (`failed`) et ignoré ; les autres du lot sont
   * appliqués et la copie de travail est toujours publiée, pour que
   * `byToolUse` et les index de blocs restent alignés sur `rows`.
   */
  apply(events: CoreEvent[]): void {
    const deltaTs: number[] = [];
    let threadTouched = false;
    this.#next = null;
    try {
      for (const ev of events) {
        if (this.lastSeq >= 0 && ev.seq !== this.lastSeq + 1) this.gaps++;
        this.lastSeq = ev.seq;
        if (ev.kind === "text_delta" && ev.thread === "main") deltaTs.push(ev.t);
        if ("thread" in ev && ev.thread !== "main") threadTouched = true;
        try {
          this.#reduce(ev);
        } catch (err) {
          this.failed++;
          console.error("événement rejeté", ev.kind, ev.seq, err);
        }
      }
    } finally {
      if (this.#next) {
        this.rows = this.#next;
        this.#next = null;
      }
      if (threadTouched) this.threadsRev++;
    }
    this.onApplied?.({ deltaTs, count: events.length });
    try {
      this.onEvents?.(events);
    } catch (err) {
      // Le graphe des fichiers vus ne doit jamais gêner l'application d'un lot.
      console.error("onEvents en erreur", err);
    }
  }

  /** Ligne grise de l'app à la suite du fil (`PlainTextRow`), hors application d'un lot. */
  addPlain(text: string): void {
    this.rows = [...this.rows, { kind: "plain", id: `p${this.#idn++}`, text }];
  }

  /** Bandeau en tête de la conversation (erreur locale de l'interface, par exemple). */
  addBanner(level: NoticeLevel, code: string, message: string, seq = -1, detail: unknown = null): void {
    this.banners.push({ id: this.#noticeId++, level, code, message, seq, detail });
  }

  /** Nombre d'événements en attente de la prochaine image. */
  get pending(): number {
    return this.#queue.length;
  }

  // --- interne -------------------------------------------------------------

  #work(): Row[] {
    if (!this.#next) this.#next = this.rows.slice();
    return this.#next;
  }

  #append(row: Row): number {
    const w = this.#work();
    w.push(row);
    return w.length - 1;
  }

  #replace(i: number, row: Row): void {
    this.#work()[i] = row;
  }

  #current(): Row[] {
    return this.#next ?? this.rows;
  }

  /** Insère une ligne à l'index `i` ; les index mémorisés au-delà avancent d'un cran. */
  #insertAt(i: number, row: Row): void {
    const w = this.#work();
    w.splice(i, 0, row);
    for (const m of [this.byToolUse, this.#blockIndex]) for (const [k, v] of m) if (v >= i) m.set(k, v + 1);
  }

  /** Retire la ligne `i` ; les index mémorisés au-delà reculent d'un cran. */
  #removeAt(i: number): Row {
    const w = this.#work();
    const [row] = w.splice(i, 1);
    for (const m of [this.byToolUse, this.#blockIndex]) for (const [k, v] of m) if (v > i) m.set(k, v - 1);
    return row;
  }

  /**
   * J19 : l'historique repris apporte l'appel (`tool_use_id`) d'un
   * formulaire restauré ajouté en attente : l'encart quitte la fin du fil
   * et prend sa place (fil principal : à la place de l'appel ; sous-agent :
   * sous l'appel `Agent`). Rend `true` si l'appel est celui d'un encart du
   * fil principal (il n'a alors pas de ligne à lui).
   */
  #anchorRestored(toolUseId: string): boolean {
    const id = this.#floating.get(toolUseId);
    if (id === undefined) return false;
    this.#floating.delete(toolUseId);
    const w = this.#current();
    const k = w.findIndex((r) => r.id === id);
    if (k < 0) return false;
    const row = this.#removeAt(k);
    if (row.kind === "form" && row.thread === "main") {
      if (this.byToolUse.get(toolUseId) === k) this.byToolUse.delete(toolUseId);
      this.byToolUse.set(toolUseId, this.#append(row));
      return true;
    }
    // Sous-agent : sous la ligne de l'appel `Agent`, déjà là ou ajoutée par l'appelant.
    const j = this.byToolUse.get(toolUseId);
    if (j !== undefined) this.#insertAt(j + 1, row);
    else this.#afterAnchor.push(row);
    return false;
  }

  /** Encarts de sous-agent à replacer juste après la ligne de leur appel `Agent`. */
  #afterAnchor: Row[] = [];

  #flushAfterAnchor(): void {
    for (const r of this.#afterAnchor.splice(0)) this.#append(r);
  }

  #id(prefix: string, seq: number): string {
    return `${prefix}${seq}-${this.#idn++}`;
  }

  #threadRows(thread: string): Row[] {
    let t = this.threads.get(thread);
    if (!t) {
      t = [];
      this.threads.set(thread, t);
    }
    return t;
  }

  #reduce(ev: CoreEvent): void {
    switch (ev.kind) {
      case "starting":
        // Conversation d'amélioration : un processus par tour, dans le même fil.
        this.#turnEnded = false;
        this.status = "Starting";
        this.meta.cwd = ev.cwd;
        break;
      case "ready":
        this.meta.version = ev.version;
        this.meta.capabilities = ev.capabilities;
        this.meta.commands = ev.commands;
        this.meta.models = ev.models;
        if (ev.permission_mode) this.meta.permissionMode = ev.permission_mode;
        // Absent (CLI ancien, ou rejeu d'un journal d'avant J18) : inconnu, pas « faux ».
        this.remoteAvailable = ev.remote_control_available ?? null;
        break;
      case "init":
        // Arrive à chaque tour : on fusionne, on ne réinitialise pas (spec 4.8).
        // J18 : `--resume` a donné un autre `session_id` : l'entrée de reconnexion suit.
        if (this.role === "main" && this.remoteWanted !== false && this.resumedFrom && ev.session_id !== this.resumedFrom) {
          migrateRemote(this.resumedFrom, ev.session_id);
          this.resumedFrom = ev.session_id;
        }
        this.meta.sessionId = ev.session_id;
        this.meta.model = ev.model;
        this.meta.permissionMode = ev.permission_mode;
        if (ev.version) this.meta.version = ev.version;
        this.meta.capabilities = [...new Set([...this.meta.capabilities, ...ev.capabilities])];
        this.meta.mcp = ev.mcp_servers;
        // `session_id` connu après l'activation : l'entrée de reconnexion est écrite maintenant.
        this.#syncRemote();
        break;
      case "status":
        this.status = ev.state;
        break;
      case "user_message": {
        // `Replay` = ré-émission d'un message déjà affiché à l'envoi. Dans le
        // fil d'un sous-agent, c'est sa consigne (jamais affichée ailleurs) :
        // on la garde pour le fil déroulé de la colonne des agents (J9).
        if (ev.origin === "Replay" && ev.thread === "main") break;
        // Nouveau tour (tapé dans l'app, sur le téléphone, ou réponses d'un formulaire) : la durée de réflexion repart de zéro.
        if ((ev.origin === "Typed" || ev.origin === "Remote" || ev.origin === "Form") && ev.thread === "main") this.thinkingMs = 0;
        // Premier message d'une amélioration : le prompt complet du pipeline,
        // replié en une ligne (« Consigne d'amélioration · <demande> »).
        if (this.role === "improve" && ev.thread === "main" && !this.#promptSeen && ev.origin !== "Interrupted") {
          this.#promptSeen = true;
          this.improvePrompt = ev.text;
          this.#append({ kind: "user", id: this.#id("u", ev.seq), text: improvePromptLine(ev.text), origin: ev.origin, at: ev.t });
          break;
        }
        const row: Row =
          ev.origin === "Interrupted"
            ? { kind: "interrupted", id: this.#id("i", ev.seq), text: INTERRUPTED_TEXT }
            : { kind: "user", id: this.#id("u", ev.seq), text: ev.text, origin: ev.origin, at: ev.t };
        if (ev.thread === "main") {
          this.#append(row);
          // J18 : message venu du téléphone, marqué sous la ligne.
          if (ev.origin === "Remote") this.#append({ kind: "plain", id: this.#id("m", ev.seq), text: REMOTE_MARK_TEXT });
        } else this.#threadRows(ev.thread).push(row);
        break;
      }
      case "block_start": {
        const key = blockKey(ev.thread, ev.msg, ev.index);
        if (ev.block.type === "Text") {
          if (ev.thread !== "main") {
            this.#threadRows(ev.thread).push({
              kind: "assistant",
              id: this.#id("a", ev.seq),
              block: key,
              text: "",
              done: false,
              at: ev.t,
            });
            break;
          }
          // La ligne vivante : un proxy réactif, placé tel quel dans `rows`.
          this.live = {
            kind: "assistant",
            id: this.#id("a", ev.seq),
            block: key,
            text: "",
            done: false,
            at: ev.t,
          };
          this.#blockIndex.set(key, this.#append(this.live));
        } else if (ev.block.type === "ToolUse") {
          const row: ToolCallRow = {
            kind: "tool",
            id: this.#id("t", ev.seq),
            toolUseId: ev.block.tool_use_id,
            name: ev.block.name,
            input: null,
            result: null,
            at: ev.t,
          };
          if (ev.thread !== "main") {
            this.#threadRows(ev.thread).push(row);
            break;
          }
          // J19 : appel d'un formulaire restauré (historique repris) : l'encart prend sa place.
          if (this.#anchorRestored(row.toolUseId)) break;
          // L'appel Agent est une seule ligne, mise à jour par les `agent`.
          if (!this.byToolUse.has(row.toolUseId)) this.byToolUse.set(row.toolUseId, this.#append(row));
          this.#flushAfterAnchor();
        }
        // Thinking : rien dans le fil (plan 1.7) ; seule sa durée est gardée.
        else if (ev.block.type === "Thinking" && ev.thread === "main") this.#thinkStart = ev.t;
        break;
      }
      case "text_delta": {
        if (ev.thread !== "main") {
          const rows = this.threads.get(ev.thread);
          const last = rows?.[rows.length - 1];
          if (last && last.kind === "assistant" && !last.done) last.text += ev.text;
          break;
        }
        const live = this.live;
        if (live && live.block === blockKey(ev.thread, ev.msg, ev.index)) {
          live.text += ev.text;
        }
        break;
      }
      case "block_done": {
        const key = blockKey(ev.thread, ev.msg, ev.index);
        if (ev.block.type === "Thinking" && ev.thread === "main" && this.#thinkStart !== null) {
          this.thinkingMs += Math.max(0, ev.t - this.#thinkStart);
          this.#thinkStart = null;
        }
        if (ev.thread !== "main") {
          this.#threadDone(ev.thread, key, ev);
          break;
        }
        if (ev.block.type === "Text") {
          // Le message complet fait foi et remplace le texte accumulé.
          const i = this.#blockIndex.get(key);
          const prev = i === undefined ? undefined : this.#current()[i];
          if (i !== undefined && prev && prev.kind === "assistant" && prev.block === key) {
            this.#replace(i, { kind: "assistant", id: prev.id, block: key, text: ev.block.text, done: true, at: prev.at });
            this.#blockIndex.delete(key);
          } else if (ev.block.text.length > 0) {
            this.#append({
              kind: "assistant",
              id: this.#id("a", ev.seq),
              block: key,
              text: ev.block.text,
              done: true,
              at: ev.t,
            });
          }
          if (this.live?.block === key) this.live = null;
        } else if (ev.block.type === "ToolUse") {
          const id = ev.block.tool_use_id;
          this.#anchorRestored(id);
          const i = this.byToolUse.get(id);
          const prev = i === undefined ? undefined : this.#current()[i];
          if (i !== undefined && prev && prev.kind === "tool" && prev.toolUseId === id) {
            this.#replace(i, { ...prev, name: ev.block.name, input: ev.block.input });
          } else if (i === undefined) {
            this.byToolUse.set(
              id,
              this.#append({
                kind: "tool",
                id: this.#id("t", ev.seq),
                toolUseId: id,
                name: ev.block.name,
                input: ev.block.input,
                result: null,
                at: ev.t,
              }),
            );
          }
          this.#flushAfterAnchor();
        }
        break;
      }
      case "tool_result": {
        const result: ToolResult = { text: resultText(ev.content), isError: ev.is_error, meta: ev.meta };
        if (ev.thread !== "main") {
          const rows = this.threads.get(ev.thread);
          const row = rows?.find((r) => r.kind === "tool" && r.toolUseId === ev.tool_use_id);
          if (row && row.kind === "tool") row.result = result;
          break;
        }
        const i = this.byToolUse.get(ev.tool_use_id);
        const prev = i === undefined ? undefined : this.#current()[i];
        if (i !== undefined && prev && prev.kind === "tool" && prev.toolUseId === ev.tool_use_id) {
          this.#replace(i, { ...prev, result });
        }
        break;
      }
      case "agent": {
        const { kind: _k, seq: _s, t: _t, session: _se, ...agent } = ev;
        const a = agent as AgentEvent;
        const k = this.agents.findIndex((x) => x.tool_use_id === a.tool_use_id);
        const wasOver = k >= 0 && AGENT_OVER.has(this.agents[k].status);
        if (k >= 0) this.agents[k] = a;
        else this.agents.push(a);
        this.#anchorRestored(a.tool_use_id);
        const i = this.byToolUse.get(a.tool_use_id);
        const prev = i === undefined ? undefined : this.#current()[i];
        // L'appel Agent (ligne `tool` puis `agent`) devient une ligne `agent` ;
        // jamais une autre ligne, même si l'index était faux.
        if (i !== undefined && prev && (prev.kind === "tool" || prev.kind === "agent") && prev.toolUseId === a.tool_use_id) {
          this.#replace(i, { kind: "agent", id: prev.id, toolUseId: a.tool_use_id, agent: a });
        } else if (i === undefined) {
          this.byToolUse.set(
            a.tool_use_id,
            this.#append({ kind: "agent", id: this.#id("g", ev.seq), toolUseId: a.tool_use_id, agent: a }),
          );
        }
        this.#flushAfterAnchor();
        // Agent d'arrière-plan qui finit : sa propre ligne, à la suite du fil (`06`).
        if (a.background && AGENT_OVER.has(a.status) && !wasOver) {
          this.#append({ kind: "agentDone", id: this.#id("d", ev.seq), toolUseId: a.tool_use_id, agent: a, at: ev.t });
        }
        break;
      }
      case "question":
        // Même `request_id` : remplacée ; sinon en fin de file.
        this.putQuestion({
          requestId: ev.request_id,
          toolUseId: ev.tool_use_id,
          thread: ev.thread,
          questions: ev.questions,
          canSkip: ev.can_skip,
        });
        break;
      case "question_closed":
        this.removeQuestion(ev.request_id);
        break;
      case "turn_result":
        // Un bloc resté ouvert (tour interrompu) est figé tel quel.
        this.#closeLive();
        this.usage = {
          ...this.usage,
          contextUsed: ev.context_used ?? this.usage.contextUsed,
          contextWindow: ev.context_window ?? this.usage.contextWindow,
          costUsd: ev.cost_usd > 0 ? ev.cost_usd : this.usage.costUsd,
        };
        this.#append({
          kind: "turn",
          id: this.#id("r", ev.seq),
          subtype: ev.subtype,
          isError: ev.is_error,
          durationMs: ev.duration_ms,
          result: ev.result,
          at: ev.t,
          waiting: this.agents.filter((x) => x.background && !AGENT_OVER.has(x.status)).length,
        });
        break;
      case "notice": {
        // J16 : étapes du pipeline, lignes d'état grises dans l'ordre du fil
        // (conservées au rechargement) ; le message porte son glyphe (✻, ✗).
        // Avertissements (worktrees non fusionnés, tour trop long…) : ligne
        // colorée « ! <libellé> : <message> ».
        if (this.role === "improve" && isImproveNotice(ev.code)) {
          if (ev.code === IMPROVE_TURN_END) this.#turnEnded = true;
          if (ev.level === "Info") this.#append({ kind: "plain", id: this.#id("p", ev.seq), text: ev.message });
          else
            this.#append({
              kind: "notice",
              id: this.#id("n", ev.seq),
              level: ev.level,
              code: ev.code === IMPROVE_UNMERGED ? "branches non fusionnées" : "amélioration",
              message: ev.message,
            });
          break;
        }
        if (ev.level === "Info") {
          this.infos.push({ id: this.#noticeId++, level: ev.level, code: ev.code, message: ev.message, seq: ev.seq });
        } else this.addBanner(ev.level, ev.code, ev.message, ev.seq, ev.detail);
        break;
      }
      case "bridge":
        // Un état sans lien (`ready` après la réponse) garde le lien connu ; `off` l'oublie.
        this.bridge = {
          state: ev.state,
          sessionUrl: ev.session_url ?? (ev.state === "off" ? null : (this.bridge?.sessionUrl ?? null)),
          bridgeSessionId: ev.bridge_session_id ?? (ev.state === "off" ? null : (this.bridge?.bridgeSessionId ?? null)),
          epoch: ev.epoch ?? this.bridge?.epoch ?? null,
          error: ev.error,
        };
        this.#syncRemote();
        break;
      case "form_opened": {
        const f = this.forms.apply(ev, ev.t);
        if (!f) break;
        // Fil principal : l'encart prend la place de l'appel `formulaire_ouvrir`.
        const i = f.toolUseId === null ? undefined : this.byToolUse.get(f.toolUseId);
        const prev = i === undefined ? undefined : this.#current()[i];
        if (f.thread === "main" && i !== undefined && prev?.kind === "tool" && prev.toolUseId === f.toolUseId) {
          this.#replace(i, { kind: "form", id: prev.id, formId: f.id, toolUseId: f.toolUseId, thread: f.thread });
        } else {
          const at = this.#append({ kind: "form", id: this.#id("f", ev.seq), formId: f.id, toolUseId: f.toolUseId, thread: f.thread });
          if (f.thread === "main" && f.toolUseId !== null && i === undefined) this.byToolUse.set(f.toolUseId, at);
        }
        break;
      }
      case "form_restored": {
        // Formulaire d'un processus précédent (reprise) : interrompu, lecture
        // seule. Ancré sur la ligne de son appel si l'historique repris l'a
        // déjà (appel `formulaire_ouvrir`, ou appel `Agent` pour un
        // sous-agent) ; sinon ajouté en attente de cet appel, déplacé à sa
        // place quand l'historique arrive (`#anchorRestored`).
        const f = this.forms.apply(ev, ev.t);
        if (!f) break;
        const anchor = f.thread === "main" ? f.toolUseId : f.thread;
        const i = anchor === null ? undefined : this.byToolUse.get(anchor);
        const prev = i === undefined ? undefined : this.#current()[i];
        const row: FormRow = { kind: "form", id: this.#id("f", ev.seq), formId: f.id, toolUseId: f.toolUseId, thread: f.thread };
        if (f.thread === "main" && i !== undefined && prev?.kind === "tool" && prev.toolUseId === anchor) {
          this.#replace(i, { ...row, id: prev.id });
        } else if (f.thread !== "main" && i !== undefined) {
          this.#insertAt(i + 1, row);
        } else {
          const at = this.#append(row);
          if (anchor !== null) {
            this.#floating.set(anchor, row.id);
            if (f.thread === "main") this.byToolUse.set(anchor, at);
          }
        }
        break;
      }
      case "form_changed":
      case "form_message":
      case "form_delivered":
      case "form_requeued":
      case "form_call":
        this.forms.apply(ev, ev.t);
        break;
      case "rate_limit": {
        const limit = { kind: ev.limit_kind, status: ev.status, utilization: ev.utilization, resetsAt: ev.resets_at };
        this.usage = { ...this.usage, limit, ...(isWeekly(limit.kind) ? { weekly: limit } : {}) };
        break;
      }
      case "stderr":
        break;
      case "exited":
        this.#closeLive();
        this.status = "Exited";
        // Conversation d'amélioration : un processus par tour, arrêté exprès
        // après `improve.turn_end` : sortie attendue, ni bandeau ni ligne.
        // Sans `improve.turn_end` avant : vraie erreur (bandeau).
        if (this.role === "improve" && this.#turnEnded) break;
        this.addBanner("Error", "exited", `claude.exe s'est arrêté (code ${ev.code ?? "?"})`, ev.seq);
        break;
    }
  }

  /**
   * J18 : réponse de `remote_control` (lien, `bridge_session_id`) reçue avant
   * ou sans l'événement `bridge` : complète l'état du pont.
   */
  noteBridgeInfo(info: { session_url: string | null; bridge_session_id: string | null; bridge_epoch: number | null }): void {
    if (!info.session_url && !info.bridge_session_id) return;
    const b = this.bridge;
    this.bridge = {
      state: b && b.state !== "off" && b.state !== "failed" && b.state !== "disconnected" ? b.state : "connecting",
      sessionUrl: info.session_url ?? b?.sessionUrl ?? null,
      bridgeSessionId: info.bridge_session_id ?? b?.bridgeSessionId ?? null,
      epoch: info.bridge_epoch ?? b?.epoch ?? null,
      error: null,
    };
    this.#syncRemote();
  }

  /**
   * Table de reconnexion (`localStorage`) : entrée écrite quand le pont est
   * actif et que `session_id` et `bridge_session_id` sont connus ; effacée à
   * la coupure (`off`). Ni `disconnected` (processus perdu : on se
   * reconnectera) ni `failed` n'y touchent. Après un rechargement (journal
   * rejoué), le nom est celui de l'entrée existante.
   */
  #syncRemote(): void {
    const b = this.bridge;
    const id = this.cliSessionId;
    if (!b || !id || this.role !== "main") return;
    if (b.state === "off" || this.remoteWanted === false) {
      if (b.state === "off") forgetRemote(id);
      return;
    }
    if ((b.state === "connecting" || b.state === "ready" || b.state === "connected") && b.bridgeSessionId) {
      const known = remoteEntry(id);
      // Rattachement sans activation dans cet onglet : seulement rafraîchir une entrée existante.
      if (this.remoteWanted !== true && !known) return;
      const name = this.remoteName ?? known?.name ?? null;
      if (name) rememberRemote(id, { bridgeSessionId: b.bridgeSessionId, name, at: Date.now() });
    }
  }

  #closeLive(): void {
    const live = this.live;
    if (!live) return;
    const i = this.#blockIndex.get(live.block);
    const prev = i === undefined ? undefined : this.#current()[i];
    if (i !== undefined && prev?.kind === "assistant" && prev.block === live.block) {
      this.#replace(i, { kind: "assistant", id: live.id, block: live.block, text: live.text, done: true, at: live.at });
      this.#blockIndex.delete(live.block);
    }
    this.live = null;
  }

  #threadDone(thread: string, key: string, ev: Extract<CoreEvent, { kind: "block_done" }>): void {
    const rows = this.#threadRows(thread);
    if (ev.block.type === "Text") {
      let r: Row | undefined;
      for (let i = rows.length - 1; i >= 0 && !r; i--) {
        const x = rows[i];
        if (x.kind === "assistant" && x.block === key) r = x;
      }
      if (r && r.kind === "assistant") {
        r.text = ev.block.text;
        r.done = true;
      } else {
        rows.push({
          kind: "assistant",
          id: this.#id("a", ev.seq),
          block: key,
          text: ev.block.text,
          done: true,
          at: ev.t,
        });
      }
    } else if (ev.block.type === "ToolUse") {
      const id = ev.block.tool_use_id;
      const r = rows.find((x) => x.kind === "tool" && x.toolUseId === id);
      if (r && r.kind === "tool") r.input = ev.block.input;
      else
        rows.push({
          kind: "tool",
          id: this.#id("t", ev.seq),
          toolUseId: id,
          name: ev.block.name,
          input: ev.block.input,
          result: null,
          at: ev.t,
        });
    }
  }
}
