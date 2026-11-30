// Mode simulé (plan 1.3, `npm run dev:mock`) : rejoue des `CoreEvent`
// conformes au contrat (src/lib/core/bindings) sans le cœur Rust.
//
// - `buildHistory` fabrique une session longue déterministe (graine fixe)
//   d'environ N lignes de rendu : messages, réponses markdown avec code,
//   appels d'outils avec résultat, sous-agents, fins de tour.
// - `MockCore` imite le canal du cœur : lots envoyés dès 16 ms
//   d'accumulation ou 256 événements, et tout de suite quand le flux est
//   calme (plan 1.5) ; `t` = horodatage d'émission (équivalent de la
//   lecture de la ligne par Rust, sans le coût de l'IPC).
// - Débit des `text_delta` réglable (`rate`, par seconde).
//
// En attendant l'outil `replay` (J4), aucune fixture `fixtures/ui-events/`
// n'existe : `?mock=tN` se replie sur la session synthétique.

import type { AgentEvent } from "./bindings/AgentEvent";
import type { BridgeInfo } from "./bindings/BridgeInfo";
import type { BridgeState } from "./bindings/BridgeState";
import type { RemoteControlRequest } from "./bindings/RemoteControlRequest";
import type { CoreEvent } from "./bindings/CoreEvent";
import type { CoreUpdateStatus } from "./bindings/CoreUpdateStatus";
import type { EventBody } from "./bindings/EventBody";
import type { HistoryLoaded } from "./bindings/HistoryLoaded";
import type { HostState } from "./bindings/HostState";
import type { ImproveStatus } from "./bindings/ImproveStatus";
import type { ImproveStep } from "./bindings/ImproveStep";
import type { ImproveWaiting } from "./bindings/ImproveWaiting";
import type { MainPushResult } from "./bindings/MainPushResult";
import type { PushResult } from "./bindings/PushResult";
import type { QuestionItem } from "./bindings/QuestionItem";
import type { RestartState } from "./bindings/RestartState";
import type { RepoStatus } from "./bindings/RepoStatus";
import type { SessionResync } from "./bindings/SessionResync";
import type { UiInfo } from "./bindings/UiInfo";
import type { FormAnswer } from "./bindings/FormAnswer";
import type { FormMessageView } from "./bindings/FormMessageView";
import type { FormQuestion } from "./bindings/FormQuestion";
import { FORM_OPEN_TOOL, FORM_TOOL_PREFIX, answersFrom, messageFor } from "../forms/model";
import { DEMO_ADDED, MOCK_FORM_SCENARIOS, demoQuestions, demoUpdate, evilQuestions, type MockFormScenario } from "./mockForms";

const SESSION = "mock-1";

/** PRNG déterministe (mulberry32). */
export function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const WORDS = (
  "le la les un une des du de et ou mais donc car ce cette ces qui que dont où " +
  "fichier fonction module composant session flux événement ligne bloc outil agent " +
  "réducteur état interface cœur canal lot image rendu liste texte message tour " +
  "test mesure seuil latence mémoire défilement collage streaming delta modèle " +
  "the a of to in is it for on with as this that by from read write update parse " +
  "render store event batch frame scroll virtual list row height measure value"
).split(" ");

const CODE_SNIPPETS = [
  "```ts\nexport function sum(xs: number[]): number {\n  let s = 0;\n  for (const x of xs) s += x;\n  return s;\n}\n```",
  "```rust\nfn reduce(s: &mut Session, ev: Inbound) -> Vec<CoreEvent> {\n    match ev {\n        Inbound::Stream(e) => s.on_stream(e),\n        _ => vec![],\n    }\n}\n```",
  "```bash\nnpm run check && npm run build\ncargo test --manifest-path src-tauri/Cargo.toml\n```",
  "```json\n{ \"kind\": \"text_delta\", \"thread\": \"main\", \"index\": 0, \"text\": \"…\" }\n```",
];

const TOOLS = ["Read", "Bash", "Grep", "Glob", "Edit", "Write"];
const AGENT_COLORS = ["blue", "red", "green", "yellow", "purple", "orange", "pink", "cyan"];

function pick<T>(r: () => number, xs: readonly T[]): T {
  return xs[Math.floor(r() * xs.length)];
}

function sentence(r: () => number, min = 6, max = 22): string {
  const n = min + Math.floor(r() * (max - min));
  const w: string[] = [];
  for (let i = 0; i < n; i++) w.push(pick(r, WORDS));
  const s = w.join(" ");
  return s.charAt(0).toUpperCase() + s.slice(1) + ".";
}

function paragraph(r: () => number): string {
  const n = 2 + Math.floor(r() * 5);
  const s: string[] = [];
  for (let i = 0; i < n; i++) s.push(sentence(r));
  return s.join(" ");
}

/** Réponse markdown d'environ 0,5 à 6 ko (titres, listes, `code`, blocs). */
export function assistantText(r: () => number): string {
  const parts: string[] = [];
  const blocks = 2 + Math.floor(r() * 7);
  for (let b = 0; b < blocks; b++) {
    const k = r();
    if (k < 0.15) parts.push(`## ${sentence(r, 2, 5).slice(0, -1)}`);
    else if (k < 0.3)
      parts.push(
        Array.from({ length: 2 + Math.floor(r() * 4) }, () => `- ${sentence(r, 3, 10)} \`${pick(r, WORDS)}\``).join(
          "\n",
        ),
      );
    else if (k < 0.42) parts.push(pick(r, CODE_SNIPPETS));
    else parts.push(paragraph(r));
  }
  return parts.join("\n\n");
}

function toolInput(r: () => number, name: string): Record<string, string> {
  const path = `src/lib/${pick(r, ["core", "state", "components"])}/${pick(r, WORDS)}.ts`;
  switch (name) {
    case "Bash":
      return { command: `npm run ${pick(r, ["check", "build", "test"])}`, description: sentence(r, 2, 5) };
    case "Grep":
      return { pattern: pick(r, WORDS), path: "src" };
    case "Glob":
      return { pattern: "**/*.svelte" };
    case "Edit":
      return { file_path: path, old_string: sentence(r), new_string: sentence(r) };
    case "Write":
      return { file_path: path, content: paragraph(r) };
    default:
      return { file_path: path };
  }
}

function toolOutput(r: () => number): string {
  const n = 1 + Math.floor(r() * 60);
  return Array.from({ length: n }, (_, i) => `${String(i + 1).padStart(4)}  ${sentence(r, 3, 12)}`).join("\n");
}

/** Fabrique d'événements numérotés (`seq` continu, `t` à l'émission). */
export class EventFactory {
  seq = 0;
  make(body: EventBody, t = Date.now()): CoreEvent {
    return { seq: this.seq++, t, session: SESSION, ...body } as CoreEvent;
  }
}

export type HistoryStats = { rows: number; events: number; textBytes: number; tools: number; agents: number };

/**
 * Session longue synthétique : produit des tours jusqu'à atteindre `targetRows`
 * lignes du fil principal (comptées comme le magasin les crée).
 */
export function buildHistory(
  f: EventFactory,
  targetRows: number,
  seed = 15,
): { events: CoreEvent[]; stats: HistoryStats } {
  const r = rng(seed);
  const ev: CoreEvent[] = [];
  const stats: HistoryStats = { rows: 0, events: 0, textBytes: 0, tools: 0, agents: 0 };
  let turn = 0;
  const T0 = Date.UTC(2026, 10, 16, 8, 0, 0);
  while (stats.rows < targetRows) {
    const t = T0 + turn * 60_000;
    const msg = `msg_mock_${turn}`;
    const user = sentence(r, 4, 30);
    ev.push(f.make({ kind: "user_message", thread: "main", uuid: null, text: user, origin: "History" }, t));
    stats.rows++;
    stats.textBytes += user.length;
    // Plus de place pour une fin de tour : le dernier message reste seul.
    if (stats.rows >= targetRows) break;
    let index = 0;
    const steps = 1 + Math.floor(r() * 4);
    for (let s = 0; s < steps && stats.rows < targetRows - 1; s++) {
      const k = r();
      if (k < 0.5) {
        const text = assistantText(r);
        ev.push(f.make({ kind: "block_start", thread: "main", msg, index, block: { type: "Text" } }, t));
        ev.push(f.make({ kind: "block_done", thread: "main", msg, index, block: { type: "Text", text } }, t));
        stats.textBytes += text.length;
      } else if (k < 0.93) {
        const name = pick(r, TOOLS);
        const id = `toolu_mock_${turn}_${index}`;
        const input = toolInput(r, name);
        const out = toolOutput(r);
        const isError = r() < 0.05;
        ev.push(
          f.make({ kind: "block_start", thread: "main", msg, index, block: { type: "ToolUse", tool_use_id: id, name } }, t),
        );
        ev.push(
          f.make(
            { kind: "block_done", thread: "main", msg, index, block: { type: "ToolUse", tool_use_id: id, name, input } },
            t,
          ),
        );
        ev.push(
          f.make(
            {
              kind: "tool_result",
              thread: "main",
              tool_use_id: id,
              content: [{ type: "Text", text: out }],
              is_error: isError,
              meta: null,
            },
            t,
          ),
        );
        stats.tools++;
        stats.textBytes += out.length;
      } else {
        const id = `toolu_agent_${turn}_${index}`;
        const agent: AgentEvent = {
          tool_use_id: id,
          task_id: `task_${turn}_${index}`,
          agent_type: pick(r, ["general-purpose", "Explore", "Plan"]),
          color: pick(r, AGENT_COLORS),
          description: sentence(r, 2, 6).slice(0, -1),
          status: "Starting",
          background: true,
          started_at: t,
          ended_at: null,
          last_tool: null,
          tokens: null,
          tool_uses: null,
          summary: null,
        };
        ev.push(
          f.make(
            { kind: "block_start", thread: "main", msg, index, block: { type: "ToolUse", tool_use_id: id, name: "Agent" } },
            t,
          ),
        );
        ev.push(f.make({ kind: "agent", ...agent }, t));
        // Un message du sous-agent : il va dans `threads`, pas dans le fil.
        ev.push(
          f.make({ kind: "block_start", thread: id, msg: `${msg}_sub`, index: 0, block: { type: "Text" } }, t),
        );
        ev.push(
          f.make(
            { kind: "block_done", thread: id, msg: `${msg}_sub`, index: 0, block: { type: "Text", text: paragraph(r) } },
            t,
          ),
        );
        ev.push(
          f.make(
            {
              kind: "agent",
              ...agent,
              status: "Completed",
              ended_at: t + 42_000,
              tokens: 1000 + Math.floor(r() * 20000),
              tool_uses: Math.floor(r() * 20),
            },
            t,
          ),
        );
        stats.agents++;
      }
      stats.rows++;
      index++;
    }
    const d = 2000 + Math.floor(r() * 90_000);
    ev.push(
      f.make(
        {
          kind: "turn_result",
          subtype: "success",
          is_error: false,
          terminal_reason: null,
          duration_ms: d,
          cost_usd: 0.01,
          num_turns: index,
          context_used: null,
          context_window: null,
          permission_denials: [],
          result: null,
        },
        t + d,
      ),
    );
    stats.rows++;
    turn++;
  }
  stats.events = ev.length;
  return { events: ev, stats };
}

/**
 * J18 : scénarios de l'accès mobile simulé (`?rc=`) :
 * - `ok` : activation acceptée (`connecting`, réponse, `ready`, puis
 *   `connected` 50 ms après) ; coupure : réponse vide, `off` ;
 * - `refuse` : refus du CLI (`MOCK_RC_REFUSED`), état `failed` ;
 * - `unavailable` : `remote_control_available: false` dans `ready` (bouton
 *   grisé) ; une requête quand même envoyée est refusée ;
 * - `slow` : réponse après `rcMs` (6 s par défaut : plus que le délai de
 *   contrôle ordinaire, moins que celui du pont) ;
 * - `failed` : pas de réponse dans le délai du pont : erreur `timeout`
 *   (`MOCK_RC_TIMEOUT`), état `failed` ;
 * - `drop` : comme `ok`, puis `disconnected` 1 s après `connected` ;
 * - `mobile` : comme `ok`, puis un message tapé « sur le mobile »
 *   (`MOCK_RC_MOBILE_TEXT`) 300 ms après `connected`, et sa réponse.
 * - `badurl` : comme `ok`, mais une `session_url` hors de `https://claude.ai/`
 *   (`MOCK_RC_BAD_URL_PREFIX`) : la bulle ne doit ni la montrer en QR ni l'ouvrir.
 * Sans `?rc=` : comme `ok`, sans écho `Replay` des messages envoyés.
 */
export type MockRcScenario = "ok" | "refuse" | "unavailable" | "slow" | "failed" | "drop" | "mobile" | "badurl";

/** Refus simulé (texte du CLI 2.1.330, relevé dans le binaire). */
export const MOCK_RC_REFUSED = "Remote Control cannot be enabled from inside a remote session";
/** Délai dépassé simulé (`REMOTE_CONTROL_TIMEOUT` du cœur : 30 s). */
export const MOCK_RC_TIMEOUT = "remote_control : pas de réponse du CLI en 30 s (simulé)";
/** Refus simulé quand le compte ne propose pas le pont (`?rc=unavailable`, requête envoyée quand même). */
export const MOCK_RC_UNAVAILABLE = "Remote control isn't available in this environment yet (simulé)";
/** Message simulé tapé sur le mobile (`?rc=mobile`). */
export const MOCK_RC_MOBILE_TEXT = "Message envoyé depuis le téléphone (simulé)";
/** Préfixes des identifiants simulés (`session_url`, `bridge_session_id`). */
export const MOCK_RC_URL_PREFIX = "https://claude.ai/code/session_";
export const MOCK_RC_ID_PREFIX = "cse_mock";
/** `session_url` hors de claude.ai (`?rc=badurl`). */
export const MOCK_RC_BAD_URL_PREFIX = "https://example.invalid/code/session_";

export type MockOptions = {
  /** Lignes d'historique chargées au démarrage. */
  rows?: number;
  /** `text_delta` par seconde pendant le streaming. */
  rate?: number;
  seed?: number;
  /** J18 : scénario de l'accès mobile (`?rc=`), `null` : comme `ok`, sans écho `Replay`. */
  rc?: MockRcScenario | null;
  /** J18 : délai (ms) de la réponse à `remote_control` (`rcMs=`) ; `slow` : 6000 par défaut, sinon 60. */
  rcMs?: number;
  /** J19 : formulaire ouvert au démarrage (`?form=`, `MockFormScenario`). */
  form?: MockFormScenario | null;
  /** J19 : délai (ms) des remises et accusés simulés (`formMs=`, 300 par défaut). */
  formMs?: number;
  /** J20 : scénario de l'orbe des fichiers vus (`?orb=`, `MockOrbScenario`). */
  orb?: MockOrbScenario | null;
  /** J20 : intervalle (ms) des visites de `?orb=live` (`orbMs=`, 700 par défaut). */
  orbMs?: number;
};

/**
 * J20 : scénarios de l'orbe (`?orb=`) :
 * - `basic` : au démarrage, en direct, une suite fixe d'appels d'outils
 *   (`MOCK_ORB_FILES`) : Read, Grep (deux fichiers trouvés), Edit, un
 *   sous-agent (Read, Glob) puis terminé, et un `cat` en Bash (visite
 *   `probable`) ;
 * - `live` : `basic`, puis une lecture ou une modification toutes les
 *   `orbMs` (40 visites, tour en cours pendant ce temps).
 */
export type MockOrbScenario = "basic" | "live";
export const MOCK_ORB_SCENARIOS: readonly MockOrbScenario[] = ["basic", "live"];
/** Fichiers du scénario `basic` (relatifs au cwd simulé `C:\projet`). */
export const MOCK_ORB_FILES = {
  read: "src/lib/graph/feed.ts",
  found: "src/lib/graph3d/engine.ts",
  edited: "src/App.svelte",
  agentRead: "src/lib/graph3d/state.ts",
  probable: "README.md",
} as const;
/** Sous-agent du scénario `basic`. */
export const MOCK_ORB_AGENT = { id: "toolu_orb_agent", label: "Explorer le moteur de l'orbe", color: "green" } as const;

/** Faux cœur : même forme d'API que `client.ts` côté événements. */
export class MockCore {
  readonly factory = new EventFactory();
  readonly opts: Required<MockOptions>;
  stats: HistoryStats | null = null;

  #onEvents: ((batch: CoreEvent[]) => void) | null = null;
  #pending: CoreEvent[] = [];
  #flushTimer: ReturnType<typeof setTimeout> | null = null;
  #lastSent = 0;
  /**
   * Instant du dernier événement émis, quel qu'il soit : mis à jour à chaque
   * `#emit`, comme `last_event` du cœur l'est pour chaque événement reçu, y
   * compris ceux vidés avec le bord avant (`state/batcher.rs`).
   */
  #lastEvent = -Infinity;
  #streamTimer: ReturnType<typeof setTimeout> | null = null;
  #turn = 0;
  #r: () => number;
  /** Bloc de texte ouvert par le flux en cours. */
  #open: { msg: string; text: string } | null = null;
  /** Capacités annoncées par `init` (`can_skip` des questions). */
  #caps: string[] = [];
  /** Questions en attente de réponse (comme `pending_in` du cœur). */
  #questions = new Map<string, { toolUseId: string; thread: string; questions: QuestionItem[]; canSkip: boolean }>();
  #asked = 0;

  constructor(opts: MockOptions = {}) {
    const rc = opts.rc ?? null;
    this.opts = {
      rows: opts.rows ?? 3000,
      rate: opts.rate ?? 100,
      seed: opts.seed ?? 15,
      rc,
      rcMs: opts.rcMs ?? (rc === "slow" ? 6000 : 60),
      form: opts.form ?? null,
      formMs: opts.formMs ?? 300,
      orb: opts.orb ?? null,
      orbMs: opts.orbMs ?? 700,
    };
    this.#r = rng(this.opts.seed + 1);
  }

  /** J18 : `remote_control_available` annoncé par `ready` (faux seulement pour `?rc=unavailable`). */
  get remoteControlAvailable(): boolean {
    return this.opts.rc !== "unavailable";
  }

  /** Démarre : `starting`, `ready`, `init`, puis l'historique par lots de 256. */
  start(onEvents: (batch: CoreEvent[]) => void): void {
    this.#onEvents = onEvents;
    const f = this.factory;
    const boot: CoreEvent[] = [
      f.make({ kind: "starting", pid: 4242, cwd: "C:\\projet", args: [] }),
      f.make({
        kind: "ready",
        version: "2.1.325",
        capabilities: [],
        commands: [{ name: "review", description: "Relire le diff", argument_hint: null }],
        agents: [],
        models: [],
        permission_mode: "bypassPermissions",
        remote_control_available: this.remoteControlAvailable,
      } as EventBody),
      f.make({
        kind: "init",
        session_id: "11111111-2222-4333-8444-555555555555",
        model: "claude-opus-5-5",
        permission_mode: "bypassPermissions",
        capabilities: ["ask_user_question_unanswered_v1"],
        tools: [],
        mcp_servers: [],
        skills: [],
        slash_commands: [],
        version: "2.1.325",
      }),
    ];
    onEvents(boot);
    const init = boot[2];
    if (init.kind === "init") this.#caps = init.capabilities;
    if (this.opts.rows > 0) {
      const { events, stats } = buildHistory(f, this.opts.rows, this.opts.seed);
      this.stats = stats;
      for (let i = 0; i < events.length; i += 256) onEvents(events.slice(i, i + 256));
    }
    onEvents([f.make({ kind: "status", state: "Idle" })]);
    if (this.opts.form) this.formScenario(this.opts.form);
    if (this.opts.orb) this.orbScenario(this.opts.orb);
  }

  // --- J20 : orbe des fichiers vus ---------------------------------------------

  #orbN = 0;
  #orbTimer: ReturnType<typeof setTimeout> | null = null;

  /** Un appel d'outil terminé (bloc, puis résultat) dans le fil `thread`. */
  #orbTool(name: string, input: Record<string, unknown>, result: string, thread = "main"): void {
    const id = `toolu_orb_${this.#orbN++}`;
    const msg = `msg_orb_${thread}`;
    this.#emit({ kind: "block_start", thread, msg, index: 0, block: { type: "ToolUse", tool_use_id: id, name } });
    this.#emit({ kind: "block_done", thread, msg, index: 0, block: { type: "ToolUse", tool_use_id: id, name, input } as never });
    this.#emit({ kind: "tool_result", thread, tool_use_id: id, content: [{ type: "Text", text: result }], is_error: false, meta: null });
  }

  /** Lance un scénario de `?orb=` (aussi appelé par les e2e). */
  orbScenario(sc: MockOrbScenario): void {
    const F = MOCK_ORB_FILES;
    const win = (p: string) => "C:\\projet\\" + p.replace(/\//g, "\\");
    this.#orbTool("Read", { file_path: win(F.read) }, "     1\texport type GraphEvent = {};\n");
    this.#orbTool("Grep", { pattern: "GraphFeed", path: "src" }, `Found 2 files\n${F.read}\n${F.found}`);
    this.#orbTool("Edit", { file_path: win(F.edited), old_string: "a", new_string: "b" }, `The file ${win(F.edited)} has been updated successfully.`);
    const agent: AgentEvent = {
      tool_use_id: MOCK_ORB_AGENT.id,
      task_id: "task_orb",
      agent_type: "Explore",
      color: MOCK_ORB_AGENT.color,
      description: MOCK_ORB_AGENT.label,
      status: "Running",
      background: false,
      started_at: Date.now(),
      ended_at: null,
      last_tool: null,
      tokens: null,
      tool_uses: null,
      summary: null,
    };
    this.#emit({ kind: "agent", ...agent });
    this.#orbTool("Read", { file_path: win(F.agentRead) }, '     1\timport type { GraphEvent } from "../graph/feed";\n', MOCK_ORB_AGENT.id);
    this.#orbTool("Glob", { pattern: "src/lib/graph3d/*.ts" }, `${F.found}\n${F.agentRead}`, MOCK_ORB_AGENT.id);
    this.#emit({ kind: "agent", ...agent, status: "Completed", ended_at: Date.now(), tokens: 1200, tool_uses: 2 });
    this.#orbTool("Bash", { command: `cat ${F.probable}`, description: "Lire le README" }, "# Projet\n");
    if (sc !== "live") return;
    const files = [
      F.read,
      F.found,
      F.edited,
      F.agentRead,
      "src/lib/graph/extract.ts",
      "src/lib/graph/sessionFeed.ts",
      "src/lib/state/orb.ts",
      "src/lib/components/orb/OrbTab.svelte",
    ];
    let left = 40;
    this.#emit({ kind: "status", state: "Requesting" });
    const step = () => {
      if (left-- <= 0) {
        this.#orbTimer = null;
        this.#emit({ kind: "status", state: "Idle" });
        return;
      }
      const f = files[Math.floor(this.#r() * files.length)];
      if (this.#r() < 0.2) this.#orbTool("Edit", { file_path: win(f), old_string: "a", new_string: "b" }, "ok");
      else this.#orbTool("Read", { file_path: win(f) }, "     1\t// …\n");
      this.#orbTimer = setTimeout(step, this.opts.orbMs);
    };
    this.#orbTimer = setTimeout(step, this.opts.orbMs);
  }

  /**
   * Rattachement (J14) : reprend une session déjà en cours (son journal est
   * rejoué par l'interface) sans rien réémettre ; la suite va à `onEvents`.
   */
  attach(onEvents: (batch: CoreEvent[]) => void): void {
    this.#onEvents = onEvents;
    this.#caps = ["ask_user_question_unanswered_v1"];
  }

  /** Comme `send_message` : écho `user_message`, puis une réponse en streaming. */
  send(text: string, replyChars = 1200): void {
    this.stopStream();
    const uuid = this.opts.rc ? this.#uuid() : null;
    this.#emit({ kind: "user_message", thread: "main", uuid, text, origin: "Typed" });
    // J18 (`?rc=` seulement) : `--replay-user-messages` renvoie le message
    // avec le même `uuid` ; le cœur le marque `Replay` et l'interface l'ignore.
    if (uuid) this.#emit({ kind: "user_message", thread: "main", uuid, text, origin: "Replay" });
    this.streamReply(replyChars);
  }

  /**
   * Réponse en streaming au débit `rate` (deltas/s) ; `chars = Infinity`
   * donne un flux continu jusqu'à `stopStream()`.
   */
  streamReply(chars = 1200): void {
    this.stopStream();
    const r = this.#r;
    const msg = `msg_live_${this.#turn++}`;
    let full = "";
    while (full.length < Math.min(chars, 200_000)) full += (full ? "\n\n" : "") + assistantText(r);
    this.#emit({ kind: "status", state: "Requesting" });
    this.#emit({ kind: "status", state: "Streaming" });
    this.#emit({ kind: "block_start", thread: "main", msg, index: 0, block: { type: "Text" } });
    let pos = 0;
    const open = { msg, text: "" };
    this.#open = open;
    const start = performance.now();
    let emitted = 0;
    const period = 1000 / this.opts.rate;
    const tick = () => {
      const due = Math.floor((performance.now() - start) / period) + 1;
      while (emitted < due) {
        if (pos >= full.length && Number.isFinite(chars)) {
          this.#finishReply(msg, open.text);
          return;
        }
        if (pos >= full.length) {
          full += "\n\n" + assistantText(r);
        }
        const n = 2 + Math.floor(r() * 10);
        const piece = full.slice(pos, pos + n);
        pos += n;
        open.text += piece;
        this.#emit({ kind: "text_delta", thread: "main", msg, index: 0, text: piece });
        emitted++;
      }
      this.#streamTimer = setTimeout(tick, Math.max(1, Math.min(period, 8)));
    };
    tick();
  }

  /** Arrête le flux en cours ; le bloc ouvert est clos avec le texte déjà envoyé. */
  stopStream(): void {
    if (this.#streamTimer) clearTimeout(this.#streamTimer);
    this.#streamTimer = null;
    const open = this.#open;
    if (open) this.#finishReply(open.msg, open.text);
  }

  /** Vrai pendant un flux. */
  get streaming(): boolean {
    return this.#open !== null;
  }

  #finishReply(msg: string, text: string): void {
    this.#streamTimer = null;
    this.#open = null;
    this.#emit({ kind: "block_done", thread: "main", msg, index: 0, block: { type: "Text", text } });
    this.#emit({
      kind: "turn_result",
      subtype: "success",
      is_error: false,
      terminal_reason: null,
      duration_ms: 3000,
      cost_usd: 0.01,
      num_turns: 1,
      context_used: null,
      context_window: null,
      permission_denials: [],
      result: text,
    });
    this.#emit({ kind: "status", state: "Idle" });
  }

  // --- AskUserQuestion (J8) ---------------------------------------------------
  //
  // Imite le cœur sur `t4` (réponse) et `t10` (« ignorer ») : appel
  // AskUserQuestion dans le fil, `question` en attente, puis, à la réponse,
  // `question_closed` (`Answered` ou `Skipped`), `tool_result` du CLI et une
  // courte réponse de Claude. Erreurs du cœur : `UnknownRequest` pour une
  // requête inconnue, `Unsupported` pour « ignorer » sans la capacité.

  /**
   * Claude pose une question ; renvoie le `request_id`. `thread` : le
   * `tool_use_id` d'un sous-agent qui pose la question (il passe alors dans
   * le groupe « en attente » de la colonne des agents), `"main"` par défaut.
   */
  ask(questions: QuestionItem[], opts: { canSkip?: boolean; thread?: string } = {}): string {
    const n = this.#asked++;
    const requestId = `req_mock_q${n}`;
    const toolUseId = `toolu_mock_ask_${n}`;
    const canSkip = opts.canSkip ?? this.#caps.includes("ask_user_question_unanswered_v1");
    const msg = `msg_ask_${n}`;
    const input = {
      questions: questions.map((q) => ({
        question: q.question,
        header: q.header,
        options: q.options,
        multiSelect: q.multi_select,
      })),
    };
    const thread = opts.thread ?? "main";
    this.#questions.set(requestId, { toolUseId, thread, questions, canSkip });
    this.#emit({ kind: "status", state: "Requesting" });
    this.#emit({
      kind: "block_done",
      thread,
      msg,
      index: 0,
      block: { type: "ToolUse", tool_use_id: toolUseId, name: "AskUserQuestion", input },
    });
    this.#emit({ kind: "question", request_id: requestId, tool_use_id: toolUseId, thread, questions, can_skip: canSkip });
    return requestId;
  }

  /**
   * Comme `answer_question` (`t4`). Un tableau (multi-sélection) devient
   * dans le texte les labels joints par `,` sans espace, comme le CLI
   * 2.1.325 (`t16`).
   */
  answerQuestion(requestId: string, answers: Record<string, string | string[]>): void {
    const q = this.#takeQuestion(requestId);
    this.#emit({ kind: "question_closed", request_id: requestId, reason: "Answered" });
    const parts = Object.entries(answers).map(([k, v]) => `"${k}"="${String(v)}"`);
    this.#questionResult(
      q,
      `Your questions have been answered: ${parts.join(", ")}. You can now continue with these answers in mind.`,
    );
  }

  /** Comme `skip_question` (`t10`). */
  skipQuestion(requestId: string, _reason: "skipped" | "replied_in_chat" | "dismissed"): void {
    const q = this.#questions.get(requestId);
    if (q && !q.canSkip) throw { kind: "unsupported", message: "ask_user_question_unanswered_v1" };
    this.#takeQuestion(requestId);
    this.#emit({ kind: "question_closed", request_id: requestId, reason: "Skipped" });
    this.#questionResult(q!, "The user did not answer the questions.");
  }

  #takeQuestion(requestId: string): { toolUseId: string; thread: string; questions: QuestionItem[]; canSkip: boolean } {
    const q = this.#questions.get(requestId);
    if (!q) throw { kind: "unknown_request", message: requestId };
    this.#questions.delete(requestId);
    return q;
  }

  #questionResult(q: { toolUseId: string; thread: string }, text: string): void {
    this.#emit({
      kind: "tool_result",
      thread: q.thread,
      tool_use_id: q.toolUseId,
      content: [{ type: "Text", text }],
      is_error: false,
      meta: null,
    });
    this.streamReply(160);
  }

  // --- J18 : accès mobile (Remote Control) ------------------------------------
  //
  // Imite `Session::remote_control` et le réducteur (plan J18) : `bridge`
  // `connecting` dès la requête, puis, selon le scénario (`?rc=`), réponse
  // `BridgeInfo` et `bridge` `ready` puis `connected`, ou refus (`failed`
  // avec l'erreur). La coupure (`enabled: false`) répond un succès vide et
  // `off` (le CLI n'envoie pas de `bridge_state` : c'est le cœur qui le
  // déduit). La reconnexion (`reattach_session_id`) rend le même
  // `bridge_session_id` et la même `session_url`.

  /** Requêtes `remote_control` reçues, dans l'ordre (vérifiées par les e2e). */
  readonly remoteControlCalls: RemoteControlRequest[] = [];
  /** Adresses passées à `openUrl` : journalisées, jamais ouvertes. */
  readonly openedUrls: string[] = [];
  #bridges = 0;
  #rcTimers: ReturnType<typeof setTimeout>[] = [];
  /** Pont actif (`bridge_session_id`), `null` : coupé ou jamais activé. */
  #bridge: string | null = null;

  /** Comme la commande `remote_control` (session `mock-1`). */
  remoteControl(req: RemoteControlRequest): Promise<BridgeInfo> {
    this.remoteControlCalls.push(structuredClone(req));
    const sc = this.opts.rc ?? "ok";
    if (!req.enabled) {
      this.#clearRc();
      this.#bridge = null;
      this.#bridgeEvent("off", null, null, null);
      return Promise.resolve({
        session_url: null,
        connect_url: null,
        environment_id: null,
        bridge_session_id: null,
        bridge_epoch: null,
      });
    }
    if (req.reattach_session_id !== null && !/^cse_[A-Za-z0-9_-]{1,100}$/.test(req.reattach_session_id))
      return Promise.reject({ kind: "invalid_argument", message: `reattach_session_id invalide : ${req.reattach_session_id}` });
    this.#clearRc();
    this.#bridgeEvent("connecting", null, null, null);
    return new Promise((resolve, reject) => {
      const fail = (err: { kind: "rejected" | "timeout"; message: string }) => {
        this.#bridgeEvent("failed", null, null, err.message);
        reject(err);
      };
      this.#rcAfter(sc === "failed" ? 0 : this.opts.rcMs, () => {
        if (sc === "refuse") return fail({ kind: "rejected", message: MOCK_RC_REFUSED });
        if (sc === "unavailable") return fail({ kind: "rejected", message: MOCK_RC_UNAVAILABLE });
        if (sc === "failed") return fail({ kind: "timeout", message: MOCK_RC_TIMEOUT });
        const id = req.reattach_session_id ?? `${MOCK_RC_ID_PREFIX}${String(++this.#bridges).padStart(4, "0")}`;
        const url = sc === "badurl" ? `${MOCK_RC_BAD_URL_PREFIX}${id.slice(4)}` : `${MOCK_RC_URL_PREFIX}${id.slice(4)}`;
        this.#bridge = id;
        const info: BridgeInfo = {
          session_url: url,
          connect_url: "https://claude.ai/code?environment=",
          environment_id: "",
          bridge_session_id: id,
          bridge_epoch: 1,
        };
        resolve(info);
        this.#bridgeEvent("ready", url, id, null);
        this.#rcAfter(50, () => {
          this.#bridgeEvent("connected", url, id, null);
          if (sc === "drop") this.#rcAfter(1000, () => this.#bridgeEvent("disconnected", url, id, null));
          if (sc === "mobile") this.#rcAfter(300, () => this.remoteMessage());
        });
      });
    });
  }

  /** Pont actif (`bridge_session_id`), pour les tests. */
  get bridge(): string | null {
    return this.#bridge;
  }

  /**
   * Message tapé sur le mobile : le tour commence (`command_lifecycle`
   * `started` d'un `command_uuid` inconnu : `Requesting`), puis l'écho
   * `isReplay` d'un `uuid` inconnu (`user_message` d'origine `Remote`),
   * puis la réponse.
   */
  remoteMessage(text = MOCK_RC_MOBILE_TEXT, replyChars = 300): void {
    this.stopStream();
    this.#emit({ kind: "status", state: "Requesting" });
    this.#emit({ kind: "user_message", thread: "main", uuid: this.#uuid(), text, origin: "Remote" });
    this.streamReply(replyChars);
  }

  // --- J19 : formulaires dynamiques (décision 27) ------------------------------
  //
  // Imite le cœur (étape A, `state/forms.rs`) : `formulaire_ouvrir` dans le
  // fil de l'agent, `form_opened`, puis à chaque réponse `form_message` (texte
  // fabriqué par `messageFor`, comme le cœur). Remise hybride : un
  // sous-agent attend dans `formulaire_attendre` (`form_call` `waiting`),
  // reçoit les messages (`tool_result`, `form_delivered`, `answered`) et
  // rappelle l'outil ; le fil principal ne bloque pas (remise simulée tout
  // de suite, l'envoi au repos est l'étape B). Puis accusé de lecture
  // (`form_changed.acks`).

  #forms = new Map<
    string,
    {
      titre: string;
      thread: string;
      questions: FormQuestion[];
      messages: FormMessageView[];
      waitCall: string | null;
      live: boolean;
      /** `form_restored` : plus de réponse, `form_resend` seulement. */
      interrupted?: boolean;
    }
  >();
  #formN = 0;
  #formMid = 0;
  #formCallN = 0;

  /** Lance un scénario de `?form=` (aussi appelé par les e2e) ; rend les ids ouverts. */
  formScenario(sc: MockFormScenario): string[] {
    const origin = typeof location !== "undefined" ? location.origin : "http://localhost";
    switch (sc) {
      case "main":
        return [this.formOpen("Interface de l'encart", demoQuestions())];
      case "live": {
        const id = this.formOpen("Interface de l'encart", demoQuestions(), "main", true);
        setTimeout(() => this.formUpdate(id), 4000);
        return [id];
      }
      case "agent":
        return [this.formOpen("Choix d'un sous-agent", demoQuestions(), this.formAgent())];
      case "cancel": {
        const id = this.formOpen("Choix d'un sous-agent", demoQuestions(), this.formAgent());
        setTimeout(() => this.formCancel(id), this.opts.formMs * 10);
        return [id];
      }
      case "evil":
        return [this.formOpen("Isolation", evilQuestions(origin))];
      case "both":
        return [
          this.formOpen("Interface de l'encart", demoQuestions()),
          this.formOpen("Choix d'un sous-agent", demoQuestions(), this.formAgent()),
        ];
      case "restored":
        return [this.formRestored()];
      case "away": {
        const id = this.formOpen("Choix d'un sous-agent", demoQuestions(), this.formAgent());
        setTimeout(() => this.formAway(id), this.opts.formMs * 2);
        return [id];
      }
    }
  }

  /**
   * Reprise d'une conversation (`--resume`) : `form_restored` d'abord (le
   * cœur le relit sur disque au démarrage), puis l'historique repris, dont
   * l'appel `formulaire_ouvrir` d'origine ; le formulaire est interrompu.
   */
  formRestored(titre = "Interface de l'encart"): string {
    const id = `f${this.#forms.size + 1}`;
    const n = ++this.#formN;
    const toolUseId = `toolu_mock_form_${n}`;
    const questions = demoQuestions();
    const at = Date.now() - 3_600_000;
    const texts = [
      "[CHOIX] disposition : A (Encart dans le fil (recommandé)) ·m:m1",
      "[CHOIX] fonctions : A (Superposition), C (Ralenti ×4) ·m:m2",
    ];
    const messages: FormMessageView[] = texts.map((text, i) => ({
      mid: `m${i + 1}`,
      q: i === 0 ? "disposition" : "fonctions",
      tag: "CHOIX",
      text,
      at: at + i * 1000,
      delivered: i === 0,
    }));
    this.#forms.set(id, { titre, thread: "main", questions, messages: structuredClone(messages), waitCall: null, live: false, interrupted: true });
    this.#emit({
      kind: "form_restored",
      form: { id, titre, thread: "main", tool_use_id: toolUseId, opened_at: at, questions },
      messages,
      acks: [{ mid: "m1", texte: "Noté : encart dans le fil." }],
      notes: [],
      finished: false,
    });
    // Historique repris : message de l'utilisateur, puis l'appel d'origine.
    this.#emit({ kind: "user_message", thread: "main", uuid: null, text: "Aide-moi à choisir la forme de l'encart.", origin: "History" } as EventBody);
    this.#emit({
      kind: "block_done",
      thread: "main",
      msg: `msg_form_${n}`,
      index: 0,
      block: { type: "ToolUse", tool_use_id: toolUseId, name: FORM_OPEN_TOOL, input: { titre, questions } as never },
    });
    this.#emit({
      kind: "tool_result",
      thread: "main",
      tool_use_id: toolUseId,
      content: [{ type: "Text", text: `Formulaire ${id} ouvert.` }],
      is_error: false,
      meta: null,
    });
    return id;
  }

  /** Pont `connected` + délai : l'appel qui attend reçoit « pas devant l'app » (`form_call` `away`). */
  formAway(formId = "f1"): void {
    const f = this.#forms.get(formId);
    if (!f || !f.waitCall) return;
    const call = f.waitCall;
    f.waitCall = null;
    const text =
      `L'utilisateur n'est pas devant l'app (session suivie sur mobile) : aucune réponse au formulaire ${formId} depuis 5 min. ` +
      "Pose ta question en texte dans la conversation, ou rappelle formulaire_attendre plus tard (le formulaire reste ouvert).";
    this.#emit({ kind: "tool_result", thread: f.thread, tool_use_id: call, content: [{ type: "Text", text }], is_error: false, meta: null });
    this.#emit({ kind: "form_call", form_id: formId, tool_use_id: call, thread: f.thread, state: "away" });
  }

  /** Remise annulée par le CLI (`notifications/cancelled` après la réponse) : `form_requeued`. */
  formRequeue(formId = "f1"): void {
    const f = this.#forms.get(formId);
    if (!f) return;
    const mids = f.messages.filter((m) => m.delivered).map((m) => m.mid);
    for (const m of f.messages) m.delivered = false;
    if (mids.length) this.#emit({ kind: "form_requeued", form_id: formId, mids });
  }

  /** Comme la commande `form_resend` : réponses d'un formulaire interrompu au fil principal (`user_message` `Form`). */
  resendForm(formId: string): void {
    const f = this.#forms.get(formId);
    if (!f) throw { kind: "invalid_argument", message: `formulaire inconnu : ${formId}` };
    if (!f.interrupted) throw { kind: "invalid_argument", message: `formulaire ${formId} en cours : ses réponses partent déjà à l'agent` };
    if (!f.messages.length) throw { kind: "invalid_argument", message: `formulaire ${formId} : aucune réponse à renvoyer` };
    setTimeout(() => {
      const text = `Formulaire ${formId} « ${f.titre} » (interrompu : session précédente), réponses renvoyées :\n${f.messages.map((m) => m.text).join("\n")}`;
      this.#emit({ kind: "user_message", thread: "main", uuid: null, text, origin: "Form" } as EventBody);
      for (const m of f.messages) m.delivered = true;
      this.#emit({ kind: "form_delivered", form_id: formId, mids: f.messages.map((m) => m.mid) });
    }, this.opts.formMs);
  }

  /** Sous-agent d'avant-plan (appel `Agent`, `agent` `Running`) ; rend son `tool_use_id`. */
  formAgent(description = "Choisir la forme de l'encart"): string {
    const n = ++this.#formN;
    const id = `toolu_mock_formagent_${n}`;
    this.#emit({
      kind: "block_done",
      thread: "main",
      msg: `msg_formagent_${n}`,
      index: 0,
      block: {
        type: "ToolUse",
        tool_use_id: id,
        name: "Agent",
        input: { description, subagent_type: "general-purpose", prompt: description },
      },
    });
    this.#emit({
      kind: "agent",
      tool_use_id: id,
      task_id: `task_${n}`,
      agent_type: "general-purpose",
      color: "green",
      description,
      status: "Running",
      background: false,
      started_at: Date.now(),
      ended_at: null,
      last_tool: FORM_OPEN_TOOL,
      tokens: null,
      tool_uses: 1,
      summary: null,
    });
    return id;
  }

  /** `formulaire_ouvrir` dans le fil `thread` ; rend l'id du formulaire (`f1`…). */
  formOpen(titre: string, questions: FormQuestion[], thread = "main", live = false): string {
    const id = `f${this.#forms.size + 1}`;
    const n = ++this.#formN;
    const toolUseId = `toolu_mock_form_${n}`;
    const msg = `msg_form_${n}`;
    this.#emit({ kind: "block_start", thread, msg, index: 0, block: { type: "ToolUse", tool_use_id: toolUseId, name: FORM_OPEN_TOOL } });
    this.#emit({
      kind: "block_done",
      thread,
      msg,
      index: 0,
      block: { type: "ToolUse", tool_use_id: toolUseId, name: FORM_OPEN_TOOL, input: { titre, questions } as never },
    });
    this.#forms.set(id, { titre, thread, questions: structuredClone(questions), messages: [], waitCall: null, live });
    this.#emit({ kind: "form_opened", form: { id, titre, thread, tool_use_id: toolUseId, opened_at: Date.now(), questions } });
    const text =
      thread === "main" ? `Formulaire ${id} ouvert. Les réponses arriveront plus tard comme message utilisateur.` : `Formulaire ${id} ouvert.`;
    this.#emit({ kind: "tool_result", thread, tool_use_id: toolUseId, content: [{ type: "Text", text }], is_error: false, meta: null });
    if (thread !== "main") this.#formWait(id);
    return id;
  }

  /** Comme la commande `answer_form` : message fabriqué, remis puis accusé après `formMs`. */
  answerForm(formId: string, answer: FormAnswer): void {
    const f = this.#forms.get(formId);
    if (!f) throw { kind: "unknown_form", message: formId };
    if (f.interrupted)
      throw {
        kind: "invalid_argument",
        message: `formulaire ${formId} interrompu (session précédente) : plus de réponse ; renvoyer ses réponses au fil principal (form_resend)`,
      };
    let built;
    try {
      built = messageFor(f.questions, answersFrom(f.questions, f.messages), answer);
    } catch (e) {
      throw { kind: "invalid_argument", message: e instanceof Error ? e.message : String(e) };
    }
    const mid = `m${++this.#formMid}`;
    const m: FormMessageView = { mid, q: built.q, tag: built.tag, text: `${built.text} ·m:${mid}`, at: Date.now(), delivered: false };
    f.messages.push(m);
    this.#emit({ kind: "form_message", form_id: formId, message: { ...m } });
    setTimeout(() => this.#formDeliver(formId), this.opts.formMs);
  }

  /**
   * Mise à jour en direct : la question `qid` (`disposition` par défaut)
   * passe à la version suivante (option D), une question et une note s'ajoutent.
   */
  formUpdate(formId = "f1", qid = "disposition"): void {
    const f = this.#forms.get(formId);
    if (!f) return;
    const q = f.questions.find((x) => x.id === qid);
    const changed = q ? [demoUpdate(q)] : [];
    if (!f.questions.some((x) => x.id === DEMO_ADDED.id)) changed.push(DEMO_ADDED);
    f.questions = [...f.questions.filter((x) => !changed.some((c) => c.id === x.id)), ...changed];
    this.#emit({
      kind: "form_changed",
      form_id: formId,
      questions: changed,
      removed: [],
      acks: [],
      notes: [{ texte: "J'ai ajouté une option D et une question sur le thème." }],
    });
  }

  /** Arrêt du sous-agent pendant son attente (`notifications/cancelled`, `t21`). */
  formCancel(formId = "f1"): void {
    const f = this.#forms.get(formId);
    if (!f || !f.waitCall) return;
    const call = f.waitCall;
    f.waitCall = null;
    this.#emit({ kind: "form_call", form_id: formId, tool_use_id: call, thread: f.thread, state: "cancelled" });
    this.#emit({
      kind: "tool_result",
      thread: f.thread,
      tool_use_id: call,
      content: [{ type: "Text", text: "[Request interrupted by user for tool use]" }],
      is_error: true,
      meta: null,
    });
  }

  #formWait(formId: string): void {
    const f = this.#forms.get(formId);
    if (!f) return;
    const call = `toolu_mock_formwait_${++this.#formCallN}`;
    f.waitCall = call;
    this.#emit({
      kind: "block_done",
      thread: f.thread,
      msg: `msg_formwait_${this.#formCallN}`,
      index: 0,
      block: { type: "ToolUse", tool_use_id: call, name: `${FORM_TOOL_PREFIX}attendre`, input: { id: formId } },
    });
    this.#emit({ kind: "form_call", form_id: formId, tool_use_id: call, thread: f.thread, state: "waiting" });
  }

  #formDeliver(formId: string): void {
    const f = this.#forms.get(formId);
    if (!f) return;
    const pending = f.messages.filter((m) => !m.delivered);
    // Sous-agent : la file attend son prochain `formulaire_attendre`.
    if (!pending.length || (f.thread !== "main" && !f.waitCall)) return;
    for (const m of pending) m.delivered = true;
    // Fil principal : un message utilisateur d'origine `Form` au repos (en-tête du formulaire).
    if (f.thread === "main")
      this.#emit({
        kind: "user_message",
        thread: "main",
        uuid: null,
        text: `Formulaire ${formId} « ${f.titre} » :\n${pending.map((m) => m.text).join("\n")}`,
        origin: "Form",
      } as EventBody);
    this.#emit({ kind: "form_delivered", form_id: formId, mids: pending.map((m) => m.mid) });
    if (f.thread !== "main" && f.waitCall) {
      const call = f.waitCall;
      f.waitCall = null;
      this.#emit({
        kind: "tool_result",
        thread: f.thread,
        tool_use_id: call,
        content: [{ type: "Text", text: pending.map((m) => m.text).join("\n") }],
        is_error: false,
        meta: null,
      });
      this.#emit({ kind: "form_call", form_id: formId, tool_use_id: call, thread: f.thread, state: "answered" });
    }
    setTimeout(() => {
      const acks = pending.map((m) => ({ mid: m.mid, texte: this.#ackText(m) }));
      // `live` : une demande sur `disposition` la fait reposer avec une option D.
      const asked = f.live && pending.some((m) => m.tag === "DEMANDE" && m.q === "disposition");
      const q = f.questions.find((x) => x.id === "disposition");
      const questions = asked && q ? [demoUpdate(q)] : [];
      if (questions.length) f.questions = f.questions.map((x) => (x.id === "disposition" ? questions[0] : x));
      this.#emit({ kind: "form_changed", form_id: formId, questions, removed: [], acks, notes: [] });
      if (f.thread !== "main" && !pending.some((m) => m.tag === "FIN")) this.#formWait(formId);
    }, this.opts.formMs);
  }

  #ackText(m: FormMessageView): string {
    switch (m.tag) {
      case "DEMANDE":
        return "Bonne question : j'ajoute une option D pour y répondre.";
      case "AUCUNE":
        return "D'accord, je prépare d'autres options.";
      case "FIN":
        return "Synthèse reçue ; je consigne les décisions dans la spec.";
      case "NOTE":
        return "Noté.";
      default:
        return `Noté : ${m.text.replace(/^\[[^\]]+\]\s*\S+(?: \(v\d+\))? : /, "").replace(/ ·m:\S+$/, "")}.`;
    }
  }

  /** Comme la commande `open_url` : journalisée, n'ouvre rien ; seules les adresses `https://claude.ai/` passent. */
  openUrl(url: string): Promise<void> {
    this.openedUrls.push(url);
    if (!url.startsWith("https://claude.ai/"))
      return Promise.reject({ kind: "invalid_argument", message: `adresse refusée : ${url}` });
    return Promise.resolve();
  }

  #bridgeEvent(state: BridgeState, url: string | null, id: string | null, error: string | null): void {
    this.#emit({
      kind: "bridge",
      state,
      session_url: url,
      bridge_session_id: id,
      epoch: id ? 1 : null,
      error,
    } as EventBody);
  }

  #rcAfter(ms: number, fn: () => void): void {
    this.#rcTimers.push(setTimeout(fn, ms));
  }

  #clearRc(): void {
    this.#rcTimers.forEach(clearTimeout);
    this.#rcTimers = [];
  }

  /** `uuid` v4 déterministe (tiré du générateur de la session). */
  #uuid(): string {
    const h = () => Math.floor(this.#r() * 0x10000).toString(16).padStart(4, "0");
    return `${h()}${h()}-${h()}-4${h().slice(1)}-a${h().slice(1)}-${h()}${h()}${h()}`;
  }

  /**
   * Regroupement du cœur (`state/batcher.rs`) : 256 événements, ou échéance
   * 16 ms après le dernier lot ; immédiat au bord avant d'une rafale (aucun
   * lot depuis 16 ms, ou événement précédent à 5 ms ou plus) et pour l'écho
   * d'un message tapé.
   */
  #emit(body: EventBody): void {
    const now = performance.now();
    const ev = this.factory.make(body, performance.timeOrigin + now);
    // Écho d'un message tapé : jamais retenu (comme `urgent` du cœur).
    const typed = body.kind === "user_message" && body.origin === "Typed";
    const leadingEdge = now - this.#lastSent >= 16 || now - this.#lastEvent >= 5 || typed;
    this.#lastEvent = now;
    if (this.#pending.length === 0 && leadingEdge) {
      this.#lastSent = now;
      this.#onEvents?.([ev]);
      return;
    }
    this.#pending.push(ev);
    if (this.#pending.length >= 256 || typed) this.#flush();
    else if (!this.#flushTimer)
      this.#flushTimer = setTimeout(() => this.#flush(), Math.max(0, this.#lastSent + 16 - now));
  }

  #flush(): void {
    if (this.#flushTimer) clearTimeout(this.#flushTimer);
    this.#flushTimer = null;
    if (this.#pending.length === 0) return;
    const b = this.#pending;
    this.#pending = [];
    this.#lastSent = performance.now();
    this.#onEvents?.(b);
  }
}

/**
 * Paramètres du mode simulé lus dans l'URL : `?mock=long&rows=3000&rate=100`.
 * J18 : `rc=ok|refuse|unavailable|slow|failed|drop|mobile|badurl` (accès mobile,
 * `MockRcScenario`), `rcMs=<ms>` (délai de la réponse à `remote_control`).
 */
export function mockOptionsFromUrl(search: string): (MockOptions & { name: string }) | null {
  const p = new URLSearchParams(search);
  const name = p.get("mock");
  if (name === null) return null;
  const num = (k: string) => {
    const v = p.get(k);
    return v === null || v === "" || Number.isNaN(Number(v)) ? undefined : Number(v);
  };
  const rc = p.get("rc");
  const scenarios: readonly string[] = ["ok", "refuse", "unavailable", "slow", "failed", "drop", "mobile", "badurl"];
  // J19 : `form=main|agent|live|cancel|evil|both`, `formMs=<ms>`.
  const form = p.get("form");
  // J20 : `orb=basic|live`, `orbMs=<ms>`.
  const orb = p.get("orb");
  return {
    name: name || "long",
    rows: num("rows") ?? (name === "demo" ? 60 : 3000),
    rate: num("rate"),
    seed: num("seed"),
    rc: rc !== null && scenarios.includes(rc) ? (rc as MockRcScenario) : null,
    rcMs: num("rcMs"),
    form: form !== null && (MOCK_FORM_SCENARIOS as readonly string[]).includes(form) ? (form as MockFormScenario) : null,
    formMs: num("formMs"),
    orb: orb !== null && (MOCK_ORB_SCENARIOS as readonly string[]).includes(orb) ? (orb as MockOrbScenario) : null,
    orbMs: num("orbMs"),
  };
}

// --- J14 : auto-amélioration simulée ------------------------------------------

/** Étapes d'un cycle réussi, dans l'ordre (décision 17 de la spec). */
export const MOCK_IMPROVE_STEPS: ImproveStep[] = [
  "preparing",
  "working",
  "checking",
  "testing",
  "building",
  "waiting_idle",
  "switching",
  "merged",
];

/**
 * Issue simulée d'un cycle (`?improve=` en mode simulé, J14 et J16) :
 * - `merged` : un tour, contrôles et tests verts, fusion ;
 * - `restart_required` : idem, mais relance requise (décision 18) ;
 * - `failed` : échec définitif après les tests (`MOCK_FAIL_DETAIL`) ;
 * - `fix` : tests en échec au premier passage, retour à la session, un tour
 *   de correction (`fixing`, tentative 1/3), puis fusion ;
 * - `exhausted` : 4 échecs de suite, donc 3 tours de correction puis
 *   `awaiting_user` (`attempts_exhausted`) ; un message de l'utilisateur
 *   relance un tour qui passe ;
 * - `no_commit` : le premier tour pose une question sans commiter, puis
 *   `awaiting_user` (`no_new_commit`) ;
 * - `violation` : la garde échoue après le premier tour, `failed` sans
 *   retour à la session ;
 * - `session_stopped` : le processus du premier tour s'arrête seul, sans
 *   `improve.turn_end` avant `exited` (vraie erreur : bandeau), puis
 *   `awaiting_user` (`session_stopped`) ;
 * - `resume_fallback` : comme `fix`, mais le tour de correction ne trouve
 *   pas le transcript de la session : notice `warn` `improve.resume_fallback`,
 *   relance par `--session-id` avec la consigne redonnée.
 */
export type MockImproveOutcome =
  | "merged"
  | "restart_required"
  | "failed"
  | "fix"
  | "exhausted"
  | "no_commit"
  | "violation"
  | "session_stopped"
  | "resume_fallback";

/**
 * Étapes simulées pour chaque issue, sans intervention de l'utilisateur
 * (relance requise : pas de build ni de bascule, décision 18).
 */
export function mockImproveSteps(outcome: MockImproveOutcome): ImproveStep[] {
  const checks: ImproveStep[] = ["checking", "testing"];
  const fix: ImproveStep[] = ["checking", "testing", "fixing"];
  switch (outcome) {
    case "merged":
      return MOCK_IMPROVE_STEPS;
    case "restart_required":
    case "failed":
      return ["preparing", "working", ...checks, outcome];
    case "fix":
    case "resume_fallback":
      return ["preparing", "working", ...fix, ...MOCK_IMPROVE_STEPS.slice(2)];
    case "exhausted":
      return ["preparing", "working", ...fix, ...fix, ...fix, ...checks, "awaiting_user"];
    case "no_commit":
      return ["preparing", "working", "awaiting_user"];
    case "violation":
      return ["preparing", "working", "failed"];
    case "session_stopped":
      return ["preparing", "working", "awaiting_user"];
  }
}

/** Envoi simulé de la branche après la fusion (`?push=` ; propriétaire de l'app seulement). */
export type MockPushOutcome = "pushed" | "failed";

/** Raison d'un envoi simulé en échec. */
export const MOCK_PUSH_FAIL = "ssh: connect to host github.com port 22: Connection timed out";

export type MockSelfUpdateOptions = {
  outcome?: MockImproveOutcome;
  /** Envoi activé (propriétaire) et son issue ; absent : envoi désactivé (`off`), comme pour tout autre utilisateur. */
  push?: MockPushOutcome;
  /** État du clone (`disabled` : `/ameliorer` grisé avec la raison). */
  repo?: RepoStatus;
  /** Sessions vivantes rendues par `attachSessions` (rattachement après un rechargement). */
  live?: SessionResync[];
  /** Nombre d'appels à `attachSessions` rejetés d'abord (`attachFail=<n>`). */
  attachFail?: number;
  /** Délai (ms) entre `improve_cancel` et l'état `cancelled` (`cancel=<ms>`) ; 0 par défaut : immédiat. */
  cancelDelayMs?: number;
  /** Worktrees `auto/…` non fusionnés trouvés au démarrage (`unmerged=<n>`) : notice en tête du premier cycle. */
  unmerged?: string[];
  /** J17 : état de départ de la compilation du cœur (`core=…`, voir `MockCoreScenario`). */
  core?: MockCoreScenario;
  /** J17 : durée d'une compilation simulée (`coreMs=<ms>`, 3000 par défaut). */
  coreBuildMs?: number;
  /** J17 : délai avant « Redémarrer quand même » (`force=<ms>`, 10 min par défaut comme le cœur). */
  forceAfterMs?: number;
  /** J17 : état rendu par un redémarrage (`restored=…`, `LaunchInfo.restored`). */
  restored?: RestartState;
  /** J17 : issue de l'envoi de `main` après celui de la branche (`main=pushed|rejected|failed`). */
  mainPush?: MockMainPushOutcome;
  /** J17 : signal de l'hôte des sessions à afficher (`host=stopped|incompatible`). */
  host?: "stopped" | "incompatible";
  /** J17 : état de l'hôte rendu par `get_ui_info` (`host=unavailable|refused|replaced|connecting`). */
  hostState?: HostState;
};

/**
 * J17 : scénarios de la compilation du cœur (`?core=`) :
 * - `building` : compilation en cours (depuis 65 s), prête après `coreBuildMs`
 *   (rattachement possible) ;
 * - `ready` : prête, rattachement (`reattach: true`) ;
 * - `ready_fallback` : prête, hôte modifié (`reattach: false`) : « Redémarrer
 *   au repos » passe par `waiting_idle` ;
 * - `waiting` : déjà en attente du repos (depuis maintenant) ;
 * - `failed` : échec (`MOCK_CORE_FAIL`) ; « Réessayer » relance une compilation.
 */
export type MockCoreScenario = "building" | "ready" | "ready_fallback" | "waiting" | "failed";

export type MockMainPushOutcome = "pushed" | "rejected" | "failed";

/** Raison d'une compilation du cœur simulée en échec. */
/** J17 : raison simulée d'un hôte injoignable (`host=unavailable`). */
export const MOCK_HOST_UNAVAILABLE = "pipe absent après 10 s (simulé)";

export const MOCK_CORE_FAIL = "cargo build : error[E0425] dans src-tauri/src/host/client.rs (simulé)";
/** Commit du cœur simulé. */
export const MOCK_CORE_COMMIT = "c0ffee1234567890";
/** Raison d'un envoi de `main` refusé (simulé). */
export const MOCK_MAIN_REJECTED = "main distant a divergé";

/**
 * Session principale vivante simulée de clé `key` (comme `mockLiveSessions`,
 * renommée), pour la restauration des onglets (`restored=`).
 */
export function mockMainSession(key: string, cwd: string, rows: number, sessionId: string | null, seed = 15): SessionResync {
  const base = mockLiveSessions(rows, 0, seed)[0];
  const events = base.events.map((e) => {
    const x = { ...e, session: key } as CoreEvent;
    if (x.kind === "starting") return { ...x, cwd } as CoreEvent;
    if (x.kind === "init" && sessionId) return { ...x, session_id: sessionId } as CoreEvent;
    return x;
  });
  return { ...base, session: key, cwd, resumed_from: sessionId, events };
}

/**
 * État rendu par un redémarrage simulé (`?restored=`) : `demo` (ou `1`) donne
 * trois conversations dans l'ordre `mock-2`, `mock-1`, `mock-3`, la troisième
 * active, chacune avec sa saisie et son historique ↑↓ ; sinon un
 * `RestartState` en JSON.
 */
export function mockRestored(spec: string): RestartState | null {
  if (spec === "" || spec === "1" || spec === "demo") {
    return {
      tabs: [
        { session: "mock-2", cli_session_id: "22222222-2222-4222-8222-222222222222", cwd: "C:\\projet-b", draft: "brouillon B", sent: ["envoi b1", "envoi b2"] },
        { session: "mock-1", cli_session_id: "11111111-2222-4333-8444-555555555555", cwd: "C:\\projet", draft: "brouillon A", sent: ["envoi a1"] },
        { session: "mock-3", cli_session_id: "33333333-3333-4333-8333-333333333333", cwd: "C:\\projet-c", draft: "brouillon C", sent: [] },
      ],
      active: 2,
      ui: JSON.stringify({ v: 1, verbose: false, agentsDoneOpen: true, agentsWaitingOpen: true, agentsRunningOpen: true, agentsOpen: [], improveDismissed: null }),
    };
  }
  try {
    const v = JSON.parse(spec) as RestartState;
    return v && Array.isArray(v.tabs) ? v : null;
  } catch {
    return null;
  }
}

/** Sessions vivantes d'un état rendu : une par onglet qui a une clé (`mock-1` en dernier : c'est elle que `MockCore` anime). */
export function mockRestoredLive(state: RestartState, rows = 8): SessionResync[] {
  const out = state.tabs
    .filter((t) => t.session !== null)
    .map((t, i) => mockMainSession(t.session!, t.cwd ?? "C:\\projet", rows, t.cli_session_id, 15 + i));
  return [...out.filter((r) => r.session !== SESSION), ...out.filter((r) => r.session === SESSION)];
}

/** Détail d'un échec définitif simulé (issue `failed`, après les tests ; rien n'est renvoyé à la session). */
export const MOCK_FAIL_DETAIL = "npm ci : registre npm injoignable (simulé)";

/** Raison d'un échec de tests simulé, corrigible : renvoyée à la session (issues `fix`, `exhausted`). */
export const MOCK_TEST_FAIL = "npm test : 2 tests en échec (e2e/unit/resync.test.ts)";

/** Raison d'un contrôle simulé en échec quand la branche n'a aucun commit (« Valider » après un tour sans commit). */
export const MOCK_NO_COMMIT_FAIL = "aucun commit sur la branche";

/** Violation de la garde simulée (issue `violation`) : visible par l'utilisateur, jamais renvoyée à la session. */
export const MOCK_VIOLATION = "garde : .git/config modifié pendant le tour";

/**
 * Premier message d'un cycle : le prompt complet du pipeline
 * (`tools/self-improve/prompt.md`), avec la demande dans sa section
 * « ## Demande de l'utilisateur » (l'onglet le replie en une ligne).
 */
export function mockImprovePrompt(request: string): string {
  return [
    "# Amélioration de l'app (prompt simulé)",
    "",
    "Tu travailles dans un worktree de l'app. Modifie, puis commite ; les contrôles et les tests sont faits par l'app.",
    "",
    "## Demande de l'utilisateur",
    request,
    "",
    "## Règles",
    "- Ne pousse jamais.",
  ].join("\n");
}

/** Plafond des tours de correction automatique (`MAX_AUTO_ATTEMPTS` côté Rust, J16). */
export const MOCK_MAX_ATTEMPTS = 3;

/**
 * Retour d'erreur simulé envoyé à la session (format de
 * `selfupdate/feedback.rs` : en-tête, étape, raison, extrait).
 */
export function mockFeedback(attempt: number, max: number, step: string, reason: string): string {
  return [
    `[Contrôle automatique — tentative ${attempt}/${max}]`,
    `Étape : ${step}`,
    `Raison : ${reason}`,
    "",
    "```",
    " FAIL  e2e/unit/resync.test.ts > rattachement > rejoue le journal",
    "AssertionError: expected 41 to be 40",
    " ❯ e2e/unit/resync.test.ts:88:24",
    "```",
    "Corrige puis commite ; les contrôles et les tests repartent à la fin du tour.",
  ].join("\n");
}

/**
 * Sessions vivantes simulées pour `attachSessions` : la session principale
 * (`mock-1`, historique repris de `historyRows` lignes puis journal d'environ
 * `rows` lignes) et une session d'amélioration `improve-0` (rôle `improve`).
 */
export function mockLiveSessions(rows: number, historyRows = 0, seed = 15): SessionResync[] {
  const hf = new EventFactory();
  const history: HistoryLoaded | null =
    historyRows > 0
      ? {
          session_id: "11111111-2222-4333-8444-555555555555",
          events: buildHistory(hf, historyRows, seed + 7).events,
          lines: historyRows,
          used: historyRows,
          ignored: 0,
          unknown: 0,
          unknown_elements: 0,
          bad: 0,
          sidechain: 0,
          truncated: false,
          subagent_threads: 0,
          omitted_lines: 0,
          omitted_bytes: 0,
          clipped: 0,
          dropped_events: 0,
        }
      : null;
  const f = new EventFactory();
  const T0 = Date.UTC(2026, 10, 17, 9, 0, 0);
  const events: CoreEvent[] = [
    f.make({ kind: "starting", pid: 4242, cwd: "C:\\projet", args: [] }, T0),
    f.make(
      {
        kind: "ready",
        version: "2.1.325",
        capabilities: [],
        commands: [{ name: "review", description: "Relire le diff", argument_hint: null }],
        agents: [],
        models: [],
        permission_mode: "bypassPermissions",
        remote_control_available: true,
      } as EventBody,
      T0,
    ),
    f.make(
      {
        kind: "init",
        session_id: "11111111-2222-4333-8444-555555555555",
        model: "claude-opus-5-5",
        permission_mode: "bypassPermissions",
        capabilities: ["ask_user_question_unanswered_v1"],
        tools: [],
        mcp_servers: [],
        skills: [],
        slash_commands: [],
        version: "2.1.325",
      },
      T0,
    ),
  ];
  // Messages tapés dans cette session (pas relus d'un transcript).
  for (const e of buildHistory(f, rows, seed).events)
    events.push(e.kind === "user_message" ? { ...e, origin: "Typed" } : e);
  events.push(f.make({ kind: "status", state: "Idle" }, T0));
  const g = new EventFactory();
  const improve: CoreEvent[] = [
    { ...g.make({ kind: "starting", pid: 5151, cwd: "C:\\mock\\work\\auto", args: [] }, T0), session: "improve-0" },
    { ...g.make({ kind: "status", state: "Idle" }, T0), session: "improve-0" },
  ];
  return [
    {
      session: "mock-1",
      role: "main",
      cwd: "C:\\projet",
      pid: 4242,
      resumed_from: history?.session_id ?? null,
      history,
      events,
      running: true,
    },
    {
      session: "improve-0",
      role: "improve",
      cwd: "C:\\mock\\work\\auto",
      pid: 5151,
      resumed_from: null,
      history: null,
      events: improve,
      running: true,
    },
  ];
}

/**
 * Paramètres J14 et J16 du mode simulé lus dans l'URL :
 * `improve=merged|restart|failed|fix|exhausted|nocommit|violation|crash|resumefallback` (issue du
 * cycle, voir `MockImproveOutcome`), `push=pushed|failed` (envoi de la branche
 * après la fusion, propriétaire), `repo=disabled|cloning`, `attach=<lignes>`
 * (sessions vivantes au montage), `attachFail=<n>` (les n premiers
 * rattachements échouent), `step=<ms>` (durée d'une étape et d'un tour),
 * `cancel=<ms>` (délai entre `improve_cancel` et l'état `cancelled`),
 * `unmerged=<n>` (worktrees `auto/…` non fusionnés signalés au premier cycle).
 * J17 : `core=building|ready|ready_fallback|waiting|failed` (compilation du
 * cœur, `MockCoreScenario`), `coreMs=<ms>` (durée d'une compilation),
 * `force=<ms>` (délai avant « Redémarrer quand même »), `restored=demo|<json>`
 * (`LaunchInfo.restored`, avec les sessions vivantes de ses onglets),
 * `main=pushed|rejected|failed` (envoi de `main`, avec `push=pushed`),
 * `host=stopped|incompatible` (bandeau de l'hôte tiré d'une `notice`),
 * `host=unavailable|refused|replaced|connecting` (`UiInfo.host`, bandeau sans session).
 */
export function mockSelfUpdateFromUrl(search: string): MockSelfUpdateOptions & { stepMs?: number } {
  const p = new URLSearchParams(search);
  const out: MockSelfUpdateOptions & { stepMs?: number } = {};
  const imp = p.get("improve");
  if (imp === "restart" || imp === "restart_required") out.outcome = "restart_required";
  else if (imp === "failed" || imp === "fail") out.outcome = "failed";
  else if (imp === "fix" || imp === "fixing") out.outcome = "fix";
  else if (imp === "exhausted" || imp === "attempts_exhausted") out.outcome = "exhausted";
  else if (imp === "nocommit" || imp === "no_commit" || imp === "no_new_commit") out.outcome = "no_commit";
  else if (imp === "violation" || imp === "guard") out.outcome = "violation";
  else if (imp === "crash" || imp === "session_stopped") out.outcome = "session_stopped";
  else if (imp === "resumefallback" || imp === "resume_fallback") out.outcome = "resume_fallback";
  const unmerged = Number(p.get("unmerged"));
  if (Number.isInteger(unmerged) && unmerged > 0)
    out.unmerged = Array.from({ length: unmerged }, (_, i) => `auto/20261116-0900-essai-${i + 1}`);
  const push = p.get("push");
  if (push === "pushed" || push === "ok") out.push = "pushed";
  else if (push === "failed" || push === "fail") out.push = "failed";
  const repo = p.get("repo");
  if (repo === "disabled") out.repo = { state: "disabled", reason: "git introuvable dans le PATH (simulé)" };
  else if (repo === "cloning") out.repo = { state: "cloning", path: "C:\\mock\\repo" };
  const attach = p.get("attach");
  if (attach !== null) out.live = mockLiveSessions(Number(attach) || 40);
  const attachFail = Number(p.get("attachFail"));
  if (Number.isInteger(attachFail) && attachFail > 0) out.attachFail = attachFail;
  const cancel = Number(p.get("cancel"));
  if (Number.isFinite(cancel) && cancel > 0) out.cancelDelayMs = cancel;
  const step = p.get("step");
  if (step !== null && step !== "" && Number.isFinite(Number(step))) out.stepMs = Number(step);
  // J17 : compilation du cœur, redémarrage, restauration, envoi de `main`, hôte.
  const core = p.get("core");
  if (core === "building" || core === "ready" || core === "ready_fallback" || core === "waiting" || core === "failed")
    out.core = core;
  const coreMs = Number(p.get("coreMs"));
  if (p.get("coreMs") !== null && Number.isFinite(coreMs) && coreMs >= 0) out.coreBuildMs = coreMs;
  const force = Number(p.get("force"));
  if (p.get("force") !== null && Number.isFinite(force) && force >= 0) out.forceAfterMs = force;
  const restored = p.get("restored");
  if (restored !== null) {
    const r = mockRestored(restored);
    if (r) {
      out.restored = r;
      out.live = [...mockRestoredLive(r), ...(out.live ?? []).filter((x) => x.role !== "main")];
    }
  }
  const main = p.get("main");
  if (main === "pushed" || main === "rejected" || main === "failed") out.mainPush = main;
  const host = p.get("host");
  if (host === "stopped" || host === "incompatible") out.host = host;
  if (host === "unavailable" || host === "refused")
    out.hostState = { state: "unavailable", reason: MOCK_HOST_UNAVAILABLE, refused: host === "refused" };
  if (host === "replaced") out.hostState = { state: "replaced" };
  if (host === "connecting") out.hostState = { state: "connecting" };
  return out;
}

/**
 * Clé du `sessionStorage` où le redémarrage simulé laisse l'état préparé
 * (`prepare_restart`) à la page suivante, comme `restart.json` du cœur.
 */
export const MOCK_RESTART_KEY = "orchestrator.mock.restart.v1";

/** Étapes finales d'un cycle (plus de tour ni de contrôle ; `improve_dismiss` permis). */
const FINAL_STEPS: ReadonlySet<ImproveStep> = new Set([
  "merged",
  "restart_required",
  "failed",
  "cancelled",
  "rolled_back",
]);

/** Cycle simulé : ce que le pipeline (`selfupdate/pipeline.rs`) tient en mémoire. */
export type MockCycle = {
  n: number;
  id: string;
  session: string;
  branch: string;
  request: string;
  step: ImproveStep;
  attempt: number;
  turn: number;
  waiting: ImproveWaiting | null;
  commit: string | null;
  commits: number;
  detail: string | null;
  push: PushResult | null;
  /** Journal de la conversation du cycle (un `Outlet` pour tous les tours, `seq` continu). */
  journal: CoreEvent[];
  seq: number;
  /** Messages reçus pendant un tour, livrés au tour suivant. */
  queued: string[];
  /** Tour en cours, et s'il commitera. */
  inTurn: boolean;
  turnCommits: boolean;
  /** Échecs de tests encore à simuler, tours sans commit encore à simuler. */
  failsLeft: number;
  noCommitLeft: number;
  violation: boolean;
  end: "merged" | "restart_required" | "failed";
  /** Onglet fermé après un état final (`improve_dismiss`) : plus rendu par `attachSessions`. */
  dismissed: boolean;
  /** Annulation demandée, état `cancelled` pas encore publié (`cancelDelayMs`). */
  cancelling?: boolean;
  /** Le processus du premier tour s'arrête seul (issue `session_stopped`). */
  crash?: boolean;
  /** Le prochain tour en reprise ne trouve pas de transcript (issue `resume_fallback`). */
  noTranscript?: boolean;
};

/** Clé du `sessionStorage` où le cœur simulé garde son état à travers un rechargement. */
export const MOCK_SELFUPDATE_KEY = "orchestrator.mock.selfupdate.v1";

/**
 * Stockage du cœur simulé : seulement dans la page de l'app en mode simulé
 * (`?mock=` dans l'URL), jamais dans les tests unitaires. Le vrai cœur survit
 * au rechargement de l'interface ; le simulé, qui vit dans la page, garde son
 * état ici pour le reprendre.
 */
function mockStorage(): Storage | null {
  try {
    if (typeof sessionStorage === "undefined" || typeof location === "undefined") return null;
    return new URLSearchParams(location.search).has("mock") ? sessionStorage : null;
  } catch {
    return null;
  }
}

/**
 * Commandes J14 et J16 simulées (`attach_sessions`, `ui_ready`, `get_ui_info`,
 * `improve_start`, `improve_cancel`, `improve_send`, `improve_validate`,
 * `improve_interrupt`, `improve_dismiss`, `ui_rollback`) : réponses conformes
 * au contrat.
 *
 * Le cycle suit le pipeline itératif (décision 17) : `preparing`, puis des
 * tours (`working`, ou `fixing` pour une correction automatique) suivis de la
 * garde, puis, si le tour a commité, `checking` et `testing` ; un échec
 * corrigible renvoie l'erreur à la session (message `[Contrôle automatique —
 * tentative n/3]`) et relance un tour `fixing`, au plus `MOCK_MAX_ATTEMPTS`
 * fois, puis `awaiting_user`. Chaque étape dure `stepMs` ms, un tour aussi.
 *
 * La conversation du cycle est une vraie session (rôle `improve`, clé
 * `improve-<n>`) : ses événements (`starting`, message, texte, outils,
 * `turn_result`, `exited` attendu entre deux tours, et les lignes d'état
 * `notice` de code `improve.*`) partent sur le canal de `attachSessions`, et
 * `attachSessions` la rend tant que l'onglet n'est pas fermé
 * (`improveDismiss`). Chaque `ImproveStatus` est passé à `onStatus` et aux
 * abonnés de `onImproveStatus` (l'événement global `improve_status`).
 */
export class MockSelfUpdate {
  info: UiInfo = {
    source: "embedded",
    active_hash: null,
    previous_hash: null,
    build_commit: "mock000",
    contract: "0000000000000000",
    restart_required: null,
    repo: { state: "ready", path: "C:\\mock\\repo", url: "git@example.invalid:mock.git", head: "mock000" },
    improve: null,
    push: { state: "off" },
    core_update: { state: "idle" },
    host: null,
  };
  readyCalls: (string | null)[] = [];
  /** Commandes reçues, dans l'ordre (vérifiées par les tests e2e). */
  calls: { cmd: string; args: unknown }[] = [];
  /** Passages de la garde (un après chaque tour, avec ou sans commit). */
  guardRuns = 0;
  outcome: MockImproveOutcome;
  pushOutcome: MockPushOutcome | null;
  live: SessionResync[];
  attachFail: number;
  cancelDelayMs: number;
  unmerged: string[] | null;
  /** J17 : `LaunchInfo.restored` de ce lancement simulé (`restored=`, ou état laissé par `restartNow`). */
  restored: RestartState | null;
  /** J17 : dernier état confié par `prepareRestart`. */
  restartState: RestartState | null = null;
  /** J17 : signal de l'hôte des sessions (`host=`), lu par l'app au montage. */
  host: "stopped" | "incompatible" | null;
  mainPush: MockMainPushOutcome | null;
  coreBuildMs: number;
  forceAfterMs: number;
  /**
   * J17 : relance simulée, appelée par `restartNow` une fois l'état
   * `installing` publié (l'app y recharge la page avec l'état préparé) ;
   * `null` : rien (tests unitaires).
   */
  onRestart: ((state: RestartState | null) => void) | null = null;
  #coreTimers: ReturnType<typeof setTimeout>[] = [];
  #timers: ReturnType<typeof setTimeout>[] = [];
  #n = 0;
  #cycle: MockCycle | null = null;
  #onStatus: (s: ImproveStatus) => void;
  #listeners = new Set<(s: ImproveStatus) => void>();
  #attached: ((batch: CoreEvent[]) => void) | null = null;
  #stepMs: number;
  #storage: Storage | null;

  constructor(onStatus: (s: ImproveStatus) => void = () => {}, stepMs = 300, opts: MockSelfUpdateOptions = {}) {
    this.#onStatus = onStatus;
    this.#stepMs = stepMs;
    this.outcome = opts.outcome ?? "merged";
    this.pushOutcome = opts.push ?? null;
    if (this.pushOutcome) this.info.push = { state: "enabled", url: "git@example.invalid:mock.git" };
    this.live = opts.live ?? [];
    this.attachFail = opts.attachFail ?? 0;
    this.cancelDelayMs = opts.cancelDelayMs ?? 0;
    this.unmerged = opts.unmerged ?? null;
    if (opts.repo) this.info.repo = opts.repo;
    this.restored = opts.restored ?? null;
    this.host = opts.host ?? null;
    if (opts.hostState) this.info.host = opts.hostState;
    this.mainPush = opts.mainPush ?? null;
    this.coreBuildMs = opts.coreBuildMs ?? 3000;
    this.forceAfterMs = opts.forceAfterMs ?? 600_000;
    this.#storage = mockStorage();
    this.#restore();
    // Page relancée par un redémarrage simulé : l'état préparé remplace
    // `restored=` et la compilation est finie (le nouveau cœur tourne).
    const relaunched = this.#takeRestart();
    if (relaunched) {
      this.restored = relaunched;
      this.info.restart_required = null;
      this.live = [...mockRestoredLive(relaunched), ...this.live.filter((x) => x.role !== "main")];
    } else if (opts.core) this.#coreScenario(opts.core);
  }

  // --- J17 : compilation du cœur et redémarrage simulés ------------------------

  #core(s: CoreUpdateStatus): CoreUpdateStatus {
    this.info.core_update = s;
    return structuredClone(s);
  }

  #coreAfter(ms: number, fn: () => void): void {
    this.#coreTimers.push(setTimeout(fn, ms));
  }

  #coreScenario(sc: MockCoreScenario): void {
    const commit = MOCK_CORE_COMMIT;
    const now = Date.now();
    switch (sc) {
      case "building":
        this.#core({ state: "building", commit, since: now - 65_000 });
        this.#coreAfter(this.coreBuildMs, () => this.#core({ state: "ready", commit, reattach: true }));
        break;
      case "ready":
        this.#core({ state: "ready", commit, reattach: true });
        break;
      case "ready_fallback":
        this.#core({ state: "ready", commit, reattach: false });
        break;
      case "waiting":
        this.#core({ state: "waiting_idle", commit, since: now, force_after_ms: this.forceAfterMs });
        break;
      case "failed":
        this.#core({ state: "failed", commit, reason: MOCK_CORE_FAIL });
        break;
    }
  }

  /** Compilation lancée après une « relance requise » : prête après `coreBuildMs`. */
  #coreBuild(commit: string, reattach = true): CoreUpdateStatus {
    const s = this.#core({ state: "building", commit, since: Date.now() });
    this.#coreAfter(this.coreBuildMs, () => {
      if (this.info.core_update.state === "building") this.#core({ state: "ready", commit, reattach });
    });
    return s;
  }

  #takeRestart(): RestartState | null {
    const st = this.#storage;
    if (!st) return null;
    try {
      const raw = st.getItem(MOCK_RESTART_KEY);
      if (raw === null) return null;
      st.removeItem(MOCK_RESTART_KEY);
      return JSON.parse(raw) as RestartState;
    } catch {
      return null;
    }
  }

  /** Relance : `installing`, puis `onRestart` (la page suivante relit l'état par `MOCK_RESTART_KEY`). */
  #install(commit: string): CoreUpdateStatus {
    const s = this.#core({ state: "installing", commit });
    const state = this.restartState;
    this.#coreAfter(200, () => {
      try {
        this.#storage?.setItem(MOCK_RESTART_KEY, JSON.stringify(state));
      } catch {
        // Stockage refusé : la page suivante n'aura pas d'état rendu.
      }
      this.onRestart?.(state);
    });
    return s;
  }

  /** Cycle en cours ou dernier cycle (lecture seule, pour les tests). */
  get cycle(): Readonly<MockCycle> | null {
    return this.#cycle;
  }

  attachSessions(onEvents?: (batch: CoreEvent[]) => void): Promise<SessionResync[]> {
    this.calls.push({ cmd: "attach_sessions", args: {} });
    if (this.attachFail > 0) {
      this.attachFail--;
      return Promise.reject({ kind: "internal", message: "canal de rattachement refusé (simulé)" });
    }
    this.#attached = onEvents ?? null;
    const c = this.#cycle;
    const own: SessionResync[] =
      c && !c.dismissed && c.journal.length > 0
        ? [
            {
              session: c.session,
              role: "improve",
              cwd: this.#cwd(),
              pid: this.#pid(),
              resumed_from: null,
              history: null,
              events: c.journal,
              running: c.inTurn,
            },
          ]
        : [];
    return Promise.resolve(structuredClone([...this.live, ...own]));
  }

  uiReady(hash: string | null): Promise<boolean> {
    this.calls.push({ cmd: "ui_ready", args: { hash } });
    this.readyCalls.push(hash);
    return Promise.resolve(false);
  }

  getUiInfo(): Promise<UiInfo> {
    return Promise.resolve(structuredClone(this.info));
  }

  onImproveStatus(cb: (s: ImproveStatus) => void): Promise<() => void> {
    this.#listeners.add(cb);
    return Promise.resolve(() => {
      this.#listeners.delete(cb);
    });
  }

  improveStart(request: string): Promise<ImproveStatus> {
    this.calls.push({ cmd: "improve_start", args: { request } });
    const repo = this.info.repo;
    if (repo.state !== "ready") {
      const why = repo.state === "disabled" ? repo.reason : "clone indisponible";
      return Promise.reject({ kind: "unsupported", message: why });
    }
    const cur = this.#cycle;
    if (cur && !FINAL_STEPS.has(cur.step))
      return Promise.reject({ kind: "rejected", message: "une amélioration est déjà en cours" });
    const n = ++this.#n;
    const slug = request.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 32) || "demande";
    const o = this.outcome;
    // Un seul cycle à la fois : le précédent (final) est remplacé.
    this.#cycle = {
      n,
      id: `improve-${n}`,
      session: `improve-${n}`,
      branch: `auto/20261117-1200-${slug}`,
      request,
      step: "preparing",
      attempt: 0,
      turn: 0,
      waiting: null,
      commit: null,
      commits: 0,
      detail: null,
      push: null,
      journal: [],
      seq: 0,
      queued: [],
      inTurn: false,
      turnCommits: false,
      noTranscript: o === "resume_fallback",
      failsLeft: o === "fix" || o === "resume_fallback" ? 1 : o === "exhausted" ? MOCK_MAX_ATTEMPTS + 1 : 0,
      noCommitLeft: o === "no_commit" ? 1 : 0,
      violation: o === "violation",
      crash: o === "session_stopped",
      end: o === "restart_required" || o === "failed" ? o : "merged",
      dismissed: false,
    };
    const first = this.#status();
    this.info.improve = first;
    if (this.unmerged) {
      const branches = this.unmerged;
      this.unmerged = null;
      this.#events([
        {
          kind: "notice",
          level: "Warn",
          code: "improve.unmerged_worktrees",
          message: `amélioration(s) précédente(s) non fusionnée(s), gardée(s) pour inspection (pas de reprise) : ${branches.join(", ")}`,
          detail: { branches },
        },
      ]);
    }
    this.#note("Info", "improve.preparing", `✻ Préparation de la branche ${this.#cycle.branch}`);
    this.#after(this.#stepMs, () => this.#startTurn("working", mockImprovePrompt(request)));
    return Promise.resolve(first);
  }

  /**
   * Message de l'utilisateur à la session du cycle. Pendant un tour (ou la
   * préparation) : mis en file, livré comme tour suivant (garde entre les
   * deux, pas de tests). Pendant les contrôles ou les tests : ceux-ci sont
   * abandonnés et un tour part. En attente : un tour part. Chaque message
   * remet `attempt` à 0 (au départ du tour qui le porte).
   */
  improveSend(id: string, text: string): Promise<void> {
    this.calls.push({ cmd: "improve_send", args: { id, text } });
    const c = this.#cycle;
    if (!c || c.id !== id) return Promise.reject({ kind: "invalid_argument", message: id });
    if (c.cancelling) return Promise.reject({ kind: "rejected", message: "amélioration en cours d'annulation" });
    const msg = text.trim();
    if (!msg) return Promise.reject({ kind: "invalid_argument", message: "message vide" });
    switch (c.step) {
      case "preparing":
      case "working":
      case "fixing":
        c.queued.push(msg);
        return Promise.resolve();
      case "checking":
      case "testing":
        this.#clearTimers();
        this.#note("Info", "improve.aborted", "✻ Contrôles abandonnés : nouveau message");
        this.#startTurn("working", msg);
        return Promise.resolve();
      case "awaiting_user":
        this.#startTurn("working", msg);
        return Promise.resolve();
      default:
        return Promise.reject({ kind: "rejected", message: `pas de message à l'étape ${c.step}` });
    }
  }

  /** « Valider » : seulement en attente ; garde, contrôles et tests ; `attempt` inchangé. */
  improveValidate(id: string): Promise<void> {
    this.calls.push({ cmd: "improve_validate", args: { id } });
    const c = this.#cycle;
    if (!c || c.id !== id) return Promise.reject({ kind: "invalid_argument", message: id });
    if (c.cancelling) return Promise.reject({ kind: "rejected", message: "amélioration en cours d'annulation" });
    if (c.step !== "awaiting_user")
      return Promise.reject({ kind: "rejected", message: `rien à valider à l'étape ${c.step}` });
    this.#checks();
    return Promise.resolve();
  }

  /** Échap dans l'onglet : le tour en cours s'arrête, le cycle attend (`interrupted`), sans tests. */
  improveInterrupt(id: string): Promise<void> {
    this.calls.push({ cmd: "improve_interrupt", args: { id } });
    const c = this.#cycle;
    if (!c || c.id !== id) return Promise.reject({ kind: "invalid_argument", message: id });
    if (c.cancelling) return Promise.reject({ kind: "rejected", message: "amélioration en cours d'annulation" });
    if (!c.inTurn) return Promise.reject({ kind: "rejected", message: "aucun tour en cours" });
    this.#clearTimers();
    this.#endTurn(true);
    return Promise.resolve();
  }

  /** Fermeture de l'onglet après un état final : la conversation du cycle n'est plus rattachée. */
  improveDismiss(id: string): Promise<void> {
    this.calls.push({ cmd: "improve_dismiss", args: { id } });
    const c = this.#cycle;
    if (!c || c.id !== id) return Promise.resolve();
    if (!FINAL_STEPS.has(c.step))
      return Promise.reject({ kind: "rejected", message: "amélioration en cours : l'annuler d'abord" });
    c.dismissed = true;
    this.#save();
    return Promise.resolve();
  }

  /** Annulation (bouton ou fermeture de l'onglet) : branche gardée non fusionnée ; impossible à partir de `switching`. */
  improveCancel(id: string): Promise<void> {
    this.calls.push({ cmd: "improve_cancel", args: { id } });
    const c = this.#cycle;
    if (!c || c.id !== id) return Promise.reject({ kind: "invalid_argument", message: id });
    if (c.step === "switching" || FINAL_STEPS.has(c.step))
      return Promise.reject({ kind: "rejected", message: `annulation impossible à l'étape ${c.step}` });
    this.#clearTimers();
    if (c.inTurn) {
      c.inTurn = false;
      this.#events([
        this.#turnEnd("cancelled"),
        { kind: "status", state: "Idle" },
        { kind: "exited", code: 1, during_turn: true, stderr_tail: [] },
      ]);
    }
    const done = () => this.#cancelled();
    if (c.cancelling) return Promise.resolve();
    if (this.cancelDelayMs > 0) {
      // Comme le cœur : la commande répond, l'état final suit l'arrêt effectif de la session.
      c.cancelling = true;
      this.#after(this.cancelDelayMs, done);
    } else done();
    return Promise.resolve();
  }

  /** État final d'une annulation. */
  #cancelled(): void {
    const c = this.#cycle!;
    c.cancelling = false;
    this.#note("Warn", "improve.cancelled", `✗ Amélioration annulée : branche ${c.branch} gardée non fusionnée`);
    this.#set({ step: "cancelled", waiting: null });
  }

  uiRollback(): Promise<UiInfo> {
    this.calls.push({ cmd: "ui_rollback", args: {} });
    const from = this.info.active_hash;
    this.info.active_hash = this.info.previous_hash;
    this.info.previous_hash = null;
    this.info.source = this.info.active_hash ? "disk" : "embedded";
    const c = this.#cycle;
    if (c) this.#set({ step: "rolled_back", commit: from ?? c.commit, detail: null, push: null, waiting: null });
    return this.getUiInfo();
  }

  // --- J17 : redémarrage pour mise à jour du cœur ------------------------------

  /** Plafond du cœur : 1 Mo de JSON (`restart.json`). */
  static readonly RESTART_MAX_BYTES = 1_000_000;

  prepareRestart(state: RestartState): Promise<void> {
    this.calls.push({ cmd: "prepare_restart", args: { state } });
    const size = new TextEncoder().encode(JSON.stringify(state)).length;
    if (size > MockSelfUpdate.RESTART_MAX_BYTES)
      return Promise.reject({ kind: "invalid_argument", message: `état de redémarrage trop gros (${size} octets)` });
    if (state.active < 0 || (state.tabs.length > 0 && state.active >= state.tabs.length))
      return Promise.reject({ kind: "invalid_argument", message: "onglet actif hors de la liste" });
    this.restartState = structuredClone(state);
    return Promise.resolve();
  }

  /**
   * `ready` avec rattachement, ou `force` : relance (`installing`). `ready`
   * sans rattachement : attente du repos (`waiting_idle`, le simulé n'y
   * arrive jamais seul : seul `force` après `forceAfterMs` relance).
   * Refus si rien n'est prêt, si `force` arrive trop tôt, ou sans
   * `prepareRestart` préalable.
   */
  restartNow(force: boolean): Promise<CoreUpdateStatus> {
    this.calls.push({ cmd: "restart_now", args: { force } });
    const s = this.info.core_update;
    if (!this.restartState) return Promise.reject({ kind: "invalid_state", message: "prepare_restart n'a pas été appelé" });
    if (s.state === "ready") {
      if (s.reattach || force) return Promise.resolve(this.#install(s.commit));
      return Promise.resolve(
        this.#core({ state: "waiting_idle", commit: s.commit, since: Date.now(), force_after_ms: this.forceAfterMs }),
      );
    }
    if (s.state === "waiting_idle") {
      if (!force) return Promise.resolve(structuredClone(s));
      if (Date.now() - s.since < s.force_after_ms)
        return Promise.reject({ kind: "invalid_state", message: "forçage avant le délai de 10 min" });
      return Promise.resolve(this.#install(s.commit));
    }
    return Promise.reject({ kind: "invalid_state", message: `aucun cœur prêt (${s.state})` });
  }

  coreBuildRetry(): Promise<CoreUpdateStatus> {
    this.calls.push({ cmd: "core_build_retry", args: {} });
    const s = this.info.core_update;
    if (s.state !== "failed") return Promise.reject({ kind: "invalid_state", message: `rien à relancer (${s.state})` });
    return Promise.resolve(this.#coreBuild(s.commit));
  }

  dispose(): void {
    this.#clearTimers();
    this.#coreTimers.forEach(clearTimeout);
    this.#coreTimers = [];
    this.#listeners.clear();
  }

  // --- déroulement du cycle --------------------------------------------------

  #after(ms: number, fn: () => void): void {
    this.#timers.push(setTimeout(fn, ms));
  }

  #clearTimers(): void {
    this.#timers.forEach(clearTimeout);
    this.#timers = [];
  }

  #pid(): number {
    const c = this.#cycle;
    return c ? 6000 + c.n * 10 + c.turn : 6000;
  }

  #cwd(): string {
    return `C:\\mock\\work\\${this.#cycle!.branch.replace("/", "-")}`;
  }

  #status(): ImproveStatus {
    const c = this.#cycle!;
    return {
      id: c.id,
      branch: c.branch,
      request: c.request,
      step: c.step,
      // La conversation du cycle existe dès `improve_start` (clé = `id`, comme le cœur).
      session: c.session,
      commit: c.commit,
      detail: c.detail,
      push: c.push,
      t: Date.now(),
      attempt: c.attempt,
      max_attempts: MOCK_MAX_ATTEMPTS,
      turn: c.turn,
      waiting: c.step === "awaiting_user" ? c.waiting : null,
    };
  }

  /** Nouvel état du cycle, publié comme `improve_status`. */
  #set(patch: Partial<MockCycle>): void {
    const c = this.#cycle!;
    Object.assign(c, patch);
    const s = this.#status();
    this.info.improve = s;
    this.#save();
    this.#onStatus(s);
    for (const l of this.#listeners) l(s);
  }

  /** Événements de la conversation du cycle : journal, puis canal du rattachement. */
  #events(bodies: EventBody[]): void {
    const c = this.#cycle!;
    const evs = bodies.map((b) => ({ ...b, seq: c.seq++, t: Date.now(), session: c.session }) as CoreEvent);
    c.journal.push(...evs);
    this.#save();
    this.#attached?.(evs);
  }

  /** Ligne d'état dans le fil (`PipelineHost::note` : `notice` de code `improve.*`). */
  #note(level: "Info" | "Warn" | "Error", code: string, message: string): void {
    this.#events([{ kind: "notice", level, code, message, detail: null }]);
  }

  /**
   * `improve.turn_end` (format du superviseur) juste avant l'arrêt voulu du
   * processus d'un tour : sans elle, `exited` est une vraie erreur.
   */
  #turnEnd(end: "done" | "interrupted" | "cancelled", turn = this.#cycle!.turn): EventBody {
    const message =
      end === "done"
        ? "tour terminé : session en pause"
        : end === "interrupted"
          ? "tour interrompu : session en pause"
          : "session arrêtée";
    return { kind: "notice", level: "Info", code: "improve.turn_end", message, detail: { turn, end, pid: this.#pid() } };
  }

  /** Processus du tour arrêté seul (issue `session_stopped`) : `exited` sans `improve.turn_end`, puis attente. */
  #crashTurn(): void {
    const c = this.#cycle!;
    c.crash = false;
    c.inTurn = false;
    this.#events([{ kind: "exited", code: 3221225477, during_turn: true, stderr_tail: ["panique simulée"] }]);
    c.turn++;
    this.#note("Info", "improve.guard", `✓ Garde de sécurité (tour ${c.turn})`);
    this.#set({
      step: "awaiting_user",
      waiting: "session_stopped",
      detail: "la session s'est arrêtée avant la fin de son tour",
    });
    this.#note("Info", "improve.awaiting", "⏸ La session s'est arrêtée avant la fin de son tour : en attente de votre message");
  }

  /** Un tour de la session : premier lancement (`--session-id`), puis `--resume` du même identifiant. */
  #startTurn(kind: "working" | "fixing", message: string): void {
    const c = this.#cycle!;
    const commits = kind === "fixing" || c.noCommitLeft <= 0;
    if (!commits) c.noCommitLeft--;
    c.inTurn = true;
    c.turnCommits = commits;
    const msg = `msg_improve_${c.n}_${c.turn}`;
    // Reprise sans transcript (`improve.resume_fallback`, cœur `3fed92c`) : nouvelle session, consigne redonnée.
    const fallback = c.turn > 0 && c.noTranscript === true;
    this.#set({ step: kind, waiting: null, detail: null, ...(kind === "working" ? { attempt: 0 } : {}) });
    if (kind === "fixing")
      this.#note("Info", "improve.fixing", `✻ Correction automatique (tentative ${c.attempt}/${MOCK_MAX_ATTEMPTS})`);
    if (fallback) {
      c.noTranscript = false;
      this.#note(
        "Warn",
        "improve.resume_fallback",
        "historique de la session introuvable : nouvelle session, consigne redonnée",
      );
      message = `${mockImprovePrompt(c.request)}\n\n${message}`;
    }
    this.#events([
      {
        kind: "starting",
        pid: this.#pid(),
        cwd: this.#cwd(),
        args: c.turn === 0 || fallback ? ["--session-id", c.id] : ["--resume", c.id],
      },
      { kind: "user_message", thread: "main", uuid: null, text: message, origin: "Typed" },
      { kind: "status", state: "Streaming" },
    ]);
    if (c.crash) {
      this.#after(this.#stepMs, () => this.#crashTurn());
      return;
    }
    this.#after(this.#stepMs / 2, () => this.#turnBody(kind, commits, msg));
    this.#after(this.#stepMs, () => this.#endTurn(false));
  }

  /** Milieu du tour : une question en texte (sans commit), ou une modification commitée. */
  #turnBody(kind: "working" | "fixing", commits: boolean, msg: string): void {
    const c = this.#cycle!;
    const text = (index: number, t: string): EventBody[] => [
      { kind: "block_start", thread: "main", msg, index, block: { type: "Text" } },
      { kind: "block_done", thread: "main", msg, index, block: { type: "Text", text: t } },
    ];
    const tool = (index: number, id: string, name: string, input: Record<string, string>, out: string): EventBody[] => [
      { kind: "block_start", thread: "main", msg, index, block: { type: "ToolUse", tool_use_id: id, name } },
      { kind: "block_done", thread: "main", msg, index, block: { type: "ToolUse", tool_use_id: id, name, input } },
      { kind: "tool_result", thread: "main", tool_use_id: id, content: [{ type: "Text", text: out }], is_error: false, meta: null },
    ];
    if (!commits) {
      this.#events(
        text(
          0,
          "Avant de modifier quoi que ce soit : faut-il garder l'ancien comportement derrière un réglage, " +
            "ou le remplacer partout ? Je ne commite rien tant que je n'ai pas ta réponse.",
        ),
      );
      return;
    }
    const base = `toolu_improve_${c.n}_${c.turn}`;
    this.#events([
      ...text(
        0,
        kind === "fixing"
          ? "Le contrôle automatique signale des tests en échec : je corrige `src/App.svelte`, puis je commite."
          : "Je modifie `src/App.svelte`, puis je commite.",
      ),
      ...tool(1, `${base}_e`, "Edit", { file_path: "src/App.svelte" }, "The file src/App.svelte has been updated."),
      ...tool(
        2,
        `${base}_g`,
        "Bash",
        { command: "git commit -F .git/MSG -- src/App.svelte" },
        `[${c.branch} ${this.#nextCommit()}] ${c.request}`,
      ),
    ]);
  }

  #nextCommit(): string {
    const c = this.#cycle!;
    const k = c.commits + 1;
    return (`mock${c.n}` + (k > 1 ? String.fromCharCode(96 + k) : "")).padEnd(7, "0");
  }

  /** Fin d'un tour : arrêt du processus (`exited` attendu), garde, puis suite selon le tour. */
  #endTurn(interrupted: boolean): void {
    const c = this.#cycle!;
    const committed = c.turnCommits && !interrupted;
    if (committed) {
      c.commit = this.#nextCommit();
      c.commits++;
    }
    c.inTurn = false;
    c.turn++;
    this.#events([
      {
        kind: "turn_result",
        subtype: interrupted ? "error_during_execution" : "success",
        is_error: false,
        terminal_reason: interrupted ? "interrupted" : null,
        duration_ms: this.#stepMs,
        cost_usd: 0.01,
        num_turns: 1,
        context_used: null,
        context_window: null,
        permission_denials: [],
        result: null,
      },
      { kind: "status", state: "Idle" },
      this.#turnEnd(interrupted ? "interrupted" : "done", c.turn),
      { kind: "exited", code: 0, during_turn: false, stderr_tail: [] },
    ]);
    // Garde après chaque tour, avec ou sans commit ; une violation n'est jamais renvoyée à la session.
    this.guardRuns++;
    if (c.violation && c.turn === 1) {
      this.#set({ step: "failed", detail: MOCK_VIOLATION });
      this.#note("Error", "improve.failed", `✗ Échec (Checking) : ${MOCK_VIOLATION} ; branche ${c.branch} gardée non fusionnée`);
      return;
    }
    this.#note("Info", "improve.guard", `✓ Garde de sécurité (tour ${c.turn})`);
    if (c.queued.length > 0) {
      this.#startTurn("working", c.queued.splice(0).join("\n\n"));
      return;
    }
    if (interrupted) {
      this.#set({ step: "awaiting_user", waiting: "interrupted", detail: "tour interrompu" });
      this.#note("Info", "improve.awaiting", "⏸ Tour interrompu : en attente de votre message");
      return;
    }
    if (!committed) {
      this.#set({
        step: "awaiting_user",
        waiting: "no_new_commit",
        detail: "tour terminé sans nouveau commit : rien à tester",
      });
      this.#note("Info", "improve.awaiting", "⏸ Tour terminé sans nouveau commit : répondez, ou « Valider »");
      return;
    }
    this.#checks();
  }

  /** Contrôles déterministes puis tests ; un échec corrigible repart vers la session. */
  #checks(): void {
    const S = this.#stepMs;
    const c = this.#cycle!;
    this.#set({ step: "checking", waiting: null, detail: null });
    this.#note("Info", "improve.checking", "✻ Contrôles…");
    this.#after(S, () => {
      if (c.commit === null) {
        this.#failed("checking", "contrôles", MOCK_NO_COMMIT_FAIL);
        return;
      }
      this.#set({ step: "testing" });
      this.#note("Info", "improve.testing", "✻ Tests…");
      this.#after(S, () => {
        if (c.failsLeft > 0) {
          c.failsLeft--;
          this.#failed("testing", "tests", MOCK_TEST_FAIL);
          return;
        }
        this.#passed();
      });
    });
  }

  /** Échec corrigible : retour à la session (tour `fixing`), ou attente une fois les tentatives épuisées. */
  #failed(step: "checking" | "testing", label: string, reason: string): void {
    const c = this.#cycle!;
    const head = step === "testing" ? "Tests en échec" : "Contrôles en échec";
    if (c.attempt < MOCK_MAX_ATTEMPTS) {
      const attempt = c.attempt + 1;
      this.#note("Warn", "improve.fault", `✗ ${head} (tentative ${attempt}/${MOCK_MAX_ATTEMPTS}) : erreur renvoyée à la session`);
      c.attempt = attempt;
      this.#startTurn("fixing", mockFeedback(attempt, MOCK_MAX_ATTEMPTS, label, reason));
      return;
    }
    this.#note(
      "Warn",
      "improve.fault",
      `✗ ${head} : ${MOCK_MAX_ATTEMPTS} corrections automatiques sans succès, à vous de reprendre`,
    );
    this.#set({ step: "awaiting_user", waiting: "attempts_exhausted", detail: reason });
    this.#note("Info", "improve.awaiting", "⏸ Corrections automatiques épuisées : en attente de votre message");
  }

  /** Contrôles et tests verts : fusion (build, attente du repos, bascule), relance requise, ou échec définitif. */
  #passed(): void {
    const S = this.#stepMs;
    const c = this.#cycle!;
    if (c.end === "failed") {
      this.#set({ step: "failed", detail: MOCK_FAIL_DETAIL });
      this.#note("Error", "improve.failed", `✗ Échec (Testing) : ${MOCK_FAIL_DETAIL} ; branche ${c.branch} gardée non fusionnée`);
      return;
    }
    if (c.end === "restart_required") {
      this.info.restart_required = c.commit;
      this.#set({ step: "restart_required", detail: null });
      this.#note("Info", "improve.restart_required", `✓ Fusionné ${c.commit} : relance requise (src-tauri/ modifié)`);
      this.#push();
      // J17 : compilation du cœur en arrière-plan, prête après `coreBuildMs`.
      if (c.commit) this.#coreBuild(c.commit);
      return;
    }
    this.#set({ step: "building", detail: null });
    this.#note("Info", "improve.building", "✻ Construction de l'interface…");
    this.#after(S, () => {
      this.#set({ step: "waiting_idle" });
      this.#note("Info", "improve.waiting_idle", "✻ Attente du repos de la session principale…");
      this.#after(S, () => {
        this.#set({ step: "switching" });
        this.#note("Info", "improve.switching", "✻ Bascule vers la nouvelle interface…");
        this.#after(S, () => this.#merged());
      });
    });
  }

  /** Après la bascule (« prêt » reçu) : fusion fast-forward, puis envoi éventuel. */
  #merged(): void {
    const c = this.#cycle!;
    this.info.previous_hash = this.info.active_hash;
    this.info.active_hash = c.commit;
    this.info.source = "disk";
    this.#set({ step: "merged" });
    this.#note("Info", "improve.merged", `✓ Fusionné ${c.commit}`);
    this.#push();
  }

  /** Envoi simulé de la branche après la fusion (propriétaire) : « en cours », puis son issue une étape plus tard. */
  #push(): void {
    const outcome = this.pushOutcome;
    const c = this.#cycle!;
    if (!outcome) return;
    const branch = c.branch;
    this.#set({ push: { state: "pushing", branch } });
    this.#after(this.#stepMs, () => {
      if (this.#cycle !== c) return;
      this.#set({
        push:
          outcome === "pushed"
            ? { state: "pushed", branch, main: this.#mainResult(c.commit) }
            : { state: "failed", branch, reason: MOCK_PUSH_FAIL },
      });
    });
  }

  /** J17 : envoi de `main` après la branche (`main=` ; absent : `null`, comme avant J17). */
  #mainResult(commit: string | null): MainPushResult | null {
    switch (this.mainPush) {
      case "pushed":
        return { state: "pushed", commit: commit ?? "mock000" };
      case "rejected":
        return { state: "rejected", reason: MOCK_MAIN_REJECTED };
      case "failed":
        return { state: "failed", reason: MOCK_PUSH_FAIL };
      default:
        return null;
    }
  }

  // --- état gardé à travers un rechargement (mode simulé seulement) ----------

  #save(): void {
    if (!this.#storage) return;
    const { source, active_hash, previous_hash, restart_required } = this.info;
    try {
      this.#storage.setItem(
        MOCK_SELFUPDATE_KEY,
        JSON.stringify({
          n: this.#n,
          guardRuns: this.guardRuns,
          info: { source, active_hash, previous_hash, restart_required },
          cycle: this.#cycle,
        }),
      );
    } catch {
      // Stockage plein ou refusé : l'état ne survivra pas au rechargement.
    }
  }

  /**
   * Reprise après un rechargement de la page : un état final ou une attente
   * restent tels quels ; une étape en cours reprend au début de sa phase
   * (fin du tour, contrôles, ou suite de la fusion), une étape plus tard.
   */
  #restore(): void {
    if (!this.#storage) return;
    type Saved = { n?: number; guardRuns?: number; info?: Partial<UiInfo>; cycle?: MockCycle | null };
    let saved: Saved | null = null;
    try {
      saved = JSON.parse(this.#storage.getItem(MOCK_SELFUPDATE_KEY) ?? "null") as Saved | null;
    } catch {
      saved = null;
    }
    if (!saved || typeof saved !== "object") return;
    this.#n = saved.n ?? 0;
    this.guardRuns = saved.guardRuns ?? 0;
    Object.assign(this.info, saved.info ?? {});
    const c = saved.cycle;
    if (!c) return;
    this.#cycle = c;
    this.info.improve = this.#status();
    const S = this.#stepMs;
    if (c.cancelling) {
      this.#after(Math.max(this.cancelDelayMs, S), () => this.#cancelled());
      return;
    }
    switch (c.step) {
      case "preparing":
        this.#after(S, () => this.#startTurn("working", mockImprovePrompt(c.request)));
        break;
      case "working":
      case "fixing":
        this.#after(S, () => this.#endTurn(false));
        break;
      case "checking":
      case "testing":
        this.#after(S, () => this.#checks());
        break;
      case "building":
      case "waiting_idle":
        this.#after(S, () => this.#passed());
        break;
      case "switching":
        // La bascule recharge l'interface : la nouvelle page voit la fusion.
        this.#after(S, () => this.#merged());
        break;
      default:
        break;
    }
  }
}
