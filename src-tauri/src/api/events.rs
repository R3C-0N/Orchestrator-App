//! Événements `CoreEvent` poussés vers l'interface (section 1.5 du plan).
//!
//! Chaque événement porte `seq` (ordre, détection de trou), `t` (ms depuis
//! l'epoch à la lecture de la ligne) et `session`. Le corps est une union
//! étiquetée par `kind`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::types::{BridgeState, SessionKey};

/// `"main"` ou l'id du `tool_use` Agent (`parent_tool_use_id`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ThreadId(pub String);

impl ThreadId {
    pub fn main() -> Self {
        ThreadId("main".into())
    }
}

/// `message.id` de l'API (`msg_…`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MsgKey(pub String);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CoreEvent {
    #[ts(type = "number")]
    pub seq: u64,
    #[ts(type = "number")]
    pub t: u64,
    pub session: SessionKey,
    #[serde(flatten)]
    #[ts(flatten)]
    pub body: EventBody,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum EventBody {
    Starting {
        pid: u32,
        cwd: String,
        args: Vec<String>,
    },
    Ready {
        version: String,
        capabilities: Vec<String>,
        commands: Vec<CommandInfo>,
        agents: Vec<AgentInfo>,
        models: Vec<ModelInfo>,
        permission_mode: Option<String>,
        /// J18 : `remote_control_available` de la réponse à `initialize`
        /// (`None` : drapeau absent, CLI trop ancien ou autre).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        remote_control_available: Option<bool>,
    },
    Init {
        session_id: String,
        model: String,
        permission_mode: String,
        capabilities: Vec<String>,
        tools: Vec<String>,
        mcp_servers: Vec<McpServer>,
        skills: Vec<String>,
        slash_commands: Vec<String>,
        version: Option<String>,
    },
    Status {
        state: SessionState,
    },
    UserMessage {
        thread: ThreadId,
        uuid: Option<String>,
        text: String,
        origin: UserOrigin,
    },
    BlockStart {
        thread: ThreadId,
        msg: MsgKey,
        index: u32,
        block: BlockStartKind,
    },
    TextDelta {
        thread: ThreadId,
        msg: MsgKey,
        index: u32,
        text: String,
    },
    BlockDone {
        thread: ThreadId,
        msg: MsgKey,
        index: u32,
        block: BlockDoneKind,
    },
    ToolResult {
        thread: ThreadId,
        tool_use_id: String,
        content: Vec<ResultPart>,
        is_error: bool,
        meta: Option<Value>,
    },
    Agent(AgentEvent),
    Question {
        request_id: String,
        tool_use_id: Option<String>,
        /// Fil qui pose la question : `"main"`, ou le `tool_use_id` de l'appel
        /// Agent quand un sous-agent attend la réponse (colonne des agents,
        /// groupe « en attente »). Retrouvé par `agent_id` du `can_use_tool`
        /// (= `task_id` de l'agent) ou par le fil de l'appel `AskUserQuestion`.
        thread: ThreadId,
        questions: Vec<QuestionItem>,
        can_skip: bool,
    },
    QuestionClosed {
        request_id: String,
        reason: QuestionCloseReason,
    },
    TurnResult {
        subtype: String,
        is_error: bool,
        terminal_reason: Option<String>,
        #[ts(type = "number")]
        duration_ms: u64,
        cost_usd: f64,
        num_turns: u32,
        #[ts(type = "number | null")]
        context_used: Option<u64>,
        #[ts(type = "number | null")]
        context_window: Option<u64>,
        permission_denials: Vec<Value>,
        result: Option<String>,
    },
    RateLimit {
        status: String,
        #[ts(type = "number | null")]
        resets_at: Option<u64>,
        limit_kind: Option<String>,
        utilization: Option<f64>,
    },
    Notice {
        level: NoticeLevel,
        code: String,
        message: String,
        detail: Option<Value>,
    },
    Stderr {
        line: String,
    },
    /// J18 : état du pont Remote Control de la session (réponse à
    /// `remote_control`, `system/bridge_state`). Dans le journal de
    /// l'`Outlet` : rejoué au rattachement.
    Bridge {
        state: BridgeState,
        /// `https://claude.ai/code/session_…`, quand il est connu.
        session_url: Option<String>,
        /// `cse_…`, pour la reconnexion (`reattach_session_id`).
        bridge_session_id: Option<String>,
        #[ts(type = "number | null")]
        epoch: Option<u64>,
        /// Raison d'un refus ou d'un échec (`Failed`), texte du CLI.
        error: Option<String>,
    },
    Exited {
        code: Option<i32>,
        during_turn: bool,
        stderr_tail: Vec<String>,
    },
    /// J19 : formulaire ouvert par un agent (`formulaire_ouvrir`), état
    /// complet. L'interface le rend à la place du bloc de l'appel
    /// (`form.tool_use_id`).
    FormOpened {
        form: FormView,
    },
    /// J19 : `formulaire_modifier` : questions ajoutées ou remplacées
    /// entières (même `id`), questions retirées, accusés de lecture et notes
    /// de l'agent, titre changé.
    FormChanged {
        form_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        titre: Option<String>,
        questions: Vec<FormQuestion>,
        removed: Vec<String>,
        acks: Vec<FormAck>,
        notes: Vec<FormNote>,
    },
    /// J19 : message de l'utilisateur pour l'agent (`[CHOIX] … ·m:<mid>`),
    /// encore à remettre (`delivered: false`) ou remis tout de suite.
    FormMessage {
        form_id: String,
        message: FormMessageView,
    },
    /// J19 : messages remis à l'agent (réponse à `formulaire_attendre`, ou
    /// message utilisateur envoyé au repos, étape B).
    FormDelivered {
        form_id: String,
        mids: Vec<String>,
    },
    /// J19 : appel `formulaire_attendre` d'un sous-agent : en attente, puis
    /// répondu, annulé par le CLI ou abandonné (fin de l'agent ou du
    /// processus).
    FormCall {
        form_id: String,
        tool_use_id: Option<String>,
        thread: ThreadId,
        state: FormCallState,
    },
    /// J19 : messages remis à un appel `formulaire_attendre` que le CLI a
    /// annulé dans la même fenêtre (`notifications/cancelled` lu après
    /// l'envoi de la réponse) : la réponse est perdue pour l'agent, les
    /// messages repassent « non remis » et repartiront (appel suivant, ou
    /// fil principal au repos).
    FormRequeued {
        form_id: String,
        mids: Vec<String>,
    },
    /// J19 : formulaire d'un processus précédent de la même conversation,
    /// relu sur disque à la reprise (`--resume`) : état complet, réponses
    /// comprises. **Interrompu** : l'agent qui l'a ouvert n'existe plus, les
    /// réponses ne sont plus acceptées (`form_answer` refusé) ; la commande
    /// `form_resend` les renvoie au fil principal.
    FormRestored {
        form: FormView,
        messages: Vec<FormMessageView>,
        acks: Vec<FormAck>,
        notes: Vec<FormNote>,
        /// `[FIN]` envoyé avant l'interruption.
        finished: bool,
    },
}

// --- J19 : formulaire dynamique natif (spec, décision 27) ---------------------

/// Formulaire complet (`form_opened`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FormView {
    /// `f1`, `f2`… dans l'ordre d'ouverture de la session.
    pub id: String,
    pub titre: String,
    /// Fil de l'agent qui l'a ouvert (`"main"` ou l'appel `Agent`).
    pub thread: ThreadId,
    /// `tool_use` de l'appel `formulaire_ouvrir` (`_meta`
    /// `claudecode/toolUseId`).
    pub tool_use_id: Option<String>,
    #[ts(type = "number")]
    pub opened_at: u64,
    pub questions: Vec<FormQuestion>,
}

/// Type d'une question (`type` du skill, `unique` par défaut).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FormQuestionKind {
    #[default]
    Unique,
    Multiple,
    Classement,
    Echelle,
}

/// Question, forme du skill `formulaire-dynamique` (`questions.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FormQuestion {
    pub id: String,
    pub titre: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub contexte: Option<String>,
    #[serde(rename = "type", default)]
    pub kind: FormQuestionKind,
    #[serde(default)]
    pub options: Vec<FormOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub si: Option<FormCondition>,
    /// 1 par défaut ; incrémentée quand les options d'une question déjà
    /// répondue changent (la réponse est redemandée).
    #[serde(default = "version_one")]
    pub version: u32,
    /// HTML de la question (échelle : `{{v}}` remplacé par la valeur).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub visuel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub echelle: Option<FormScale>,
    /// Réponse multiple : nombre d'options à retenir.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub min: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max: Option<u32>,
    /// Position (les questions sans `ordre` vont à la fin).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ordre: Option<f64>,
}

fn version_one() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FormOption {
    /// `A`, `B`, `C`, `D`.
    pub cle: String,
    pub titre: String,
    #[serde(default)]
    pub points: Vec<String>,
    /// HTML rendu en grand, isolé (décision 27, choix 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub visuel: Option<String>,
    /// Force les boutons « Rejouer » et « Ralenti ».
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub anime: Option<bool>,
}

/// `si` : la question n'apparaît que si la question `q` a reçu l'une des
/// clés `cle` (lettre ou liste ; un classement vise la première place), ou
/// une valeur d'échelle entre `min` et `max`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FormCondition {
    pub q: String,
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub cle: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max: Option<f64>,
}

/// Lettre seule ou liste de lettres.
fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Option::<OneOrMany>::deserialize(d)? {
        None => Vec::new(),
        Some(OneOrMany::One(s)) => vec![s],
        Some(OneOrMany::Many(v)) => v,
    })
}

/// Curseur d'une question `echelle`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FormScale {
    pub min: f64,
    pub max: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pas: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub defaut: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unite: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub libelles: Option<FormScaleLabels>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FormScaleLabels {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub min: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max: Option<String>,
}

/// Message de l'utilisateur pour l'agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FormMessageView {
    /// `m1`, `m2`… : identifiant de l'accusé de lecture.
    pub mid: String,
    /// Question visée ; `None` pour `[FIN]`.
    pub q: Option<String>,
    /// `CHOIX`, `CHOIX-MODIFIÉ`, `COMBINAISON`, `DÉCIDE`, `AUCUNE`,
    /// `DEMANDE`, `NOTE`, `FIN`…
    pub tag: String,
    /// Texte complet tel que l'agent le reçoit, `·m:<mid>` compris.
    pub text: String,
    #[ts(type = "number")]
    pub at: u64,
    pub delivered: bool,
}

/// Accusé de lecture de l'agent, avec sa réponse facultative.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FormAck {
    pub mid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub texte: Option<String>,
}

/// Note spontanée de l'agent, liée à une question ou générale.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FormNote {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub q: Option<String>,
    pub texte: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FormCallState {
    /// Le sous-agent attend une réponse.
    Waiting,
    /// Réponse envoyée.
    Answered,
    /// `notifications/cancelled` du CLI (`stop_task`, `interrupt`).
    Cancelled,
    /// Fin de l'agent ou du processus sans réponse.
    Abandoned,
    /// Session exposée sur mobile (pont `connected`) et appel sans réponse
    /// depuis `form_away_after` (5 min) : l'agent reçoit « l'utilisateur
    /// n'est pas devant l'app » (décision 27, choix 6). Le formulaire reste
    /// ouvert ; les réponses suivantes restent en file.
    Away,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CommandInfo {
    pub name: String,
    pub description: String,
    pub argument_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentInfo {
    /// Nom après `trim()` (le flux l'entoure parfois de U+00A0, spec 4.8).
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelInfo {
    pub value: String,
    pub resolved: Option<String>,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpServer {
    pub name: String,
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub enum SessionState {
    Idle,
    Requesting,
    Streaming,
    Interrupting,
    Exited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub enum UserOrigin {
    Typed,
    /// Écho (`isReplay`) d'un message envoyé par l'app sur stdin.
    Replay,
    Interrupted,
    History,
    /// J18 : message tapé ailleurs (claude.ai/code, mobile), reçu en écho
    /// `isReplay` sans être parti de l'app (`--replay-user-messages`).
    Remote,
    /// J19 : message envoyé par l'app au fil principal, au repos : réponses
    /// de formulaires en attente (`[CHOIX] … ·m:<mid>`, un en-tête par
    /// formulaire), ou réponses d'un formulaire interrompu renvoyées
    /// (`form_resend`).
    Form,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type")]
#[ts(export)]
pub enum BlockStartKind {
    Text,
    Thinking,
    ToolUse { tool_use_id: String, name: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type")]
#[ts(export)]
pub enum BlockDoneKind {
    Text {
        text: String,
    },
    /// `empty` : rien à afficher. Vrai pour un bloc `thinking` sans texte
    /// (signature seule, spec 4.8) et toujours pour `redacted_thinking`
    /// (contenu chiffré).
    Thinking {
        empty: bool,
    },
    ToolUse {
        tool_use_id: String,
        name: String,
        input: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type")]
#[ts(export)]
pub enum ResultPart {
    Text { text: String },
    Image { media_type: Option<String> },
    Other { raw: Value },
}

/// État **complet** d'un sous-agent, renvoyé à chaque changement :
/// l'interface remplace sa copie, elle ne fusionne pas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentEvent {
    pub tool_use_id: String,
    pub task_id: Option<String>,
    /// `subagent_type` après `trim()` (U+00A0 retiré, spec 4.8).
    pub agent_type: String,
    /// `blue`, `green`, `orange`, `purple`, `pink`, `cyan`, `yellow`, `red`
    /// (`colors::agent_color`) ; `None` pour un agent inconnu (gris).
    pub color: Option<String>,
    pub description: String,
    pub status: AgentStatus,
    pub background: bool,
    /// Heure (ms, horloge des `CoreEvent`) de l'appel `Agent` ou du
    /// `task_started`.
    #[ts(type = "number | null")]
    pub started_at: Option<u64>,
    /// Heure de la ligne qui a terminé l'agent.
    #[ts(type = "number | null")]
    pub ended_at: Option<u64>,
    /// Outil en cours ou dernier outil (`task_progress.last_tool_name`,
    /// `tool_progress`, `tool_use` du fil de l'agent).
    pub last_tool: Option<String>,
    #[ts(type = "number | null")]
    pub tokens: Option<u64>,
    pub tool_uses: Option<u32>,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub enum AgentStatus {
    Starting,
    Running,
    Completed,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct QuestionItem {
    pub question: String,
    pub header: String,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub enum QuestionCloseReason {
    /// Réponse envoyée par `answer_question`.
    Answered,
    /// Requête retirée par le CLI (`control_cancel_request`).
    Cancelled,
    /// Question ignorée par `skip_question` (`annotations[q].unanswered`,
    /// raisons `skipped`, `replied_in_chat` et `dismissed`, `t10`).
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub enum NoticeLevel {
    Info,
    Warn,
    Error,
}
