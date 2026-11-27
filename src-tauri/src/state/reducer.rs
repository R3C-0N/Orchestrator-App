//! Réducteur : un message du CLI -> actions (événements pour l'interface,
//! lignes à écrire sur stdin, réponses à nos requêtes de contrôle).
//!
//! Pur et synchrone (plan 1.6) : aucune E/S, l'heure est passée en argument
//! (`handle_inbound_at`), ce qui permet de rejouer les fixtures sans
//! processus et d'en tirer des instantanés stables (`state::replay`).
//! Tolérant : un champ manquant ou un type inconnu ne fait jamais paniquer.
//!
//! Décodage par `protocol::inbound` et `protocol::control` (J2). Corrélation
//! (J4) : fils et index de blocs (`threads`), sous-agents (`agents`),
//! questions et `initialize` en attente (`pending`).
//!
//! Choix documentés :
//! - **Thinking** : `block_done` porte `Thinking { empty }`. `empty` vaut
//!   `true` quand il n'y a rien à afficher : bloc `thinking` sans texte
//!   (signature seule, spec 4.8) et **toujours** pour `redacted_thinking`,
//!   dont le contenu est chiffré (`data`) : un éventuel champ `thinking` sur
//!   ce type n'est pas lu (il n'existe pas dans l'API ; le décodeur ne le
//!   garde pas). J0 lisait ce champ et pouvait donner `false` : c'était un
//!   texte non affichable présenté comme affichable.
//! - **Inconnus** (plan 1.9) : chaque élément non reconnu d'un message
//!   (`Inbound::unknown_kinds` : type, sous-type `system/*`, événement de
//!   flux, delta, bloc, requête de contrôle) est compté dans `unknown_count`
//!   et par nom dans `unknown_kinds` ; aucune notice.
//! - **Accès mobile** (J18) : les `request_id` de `remote_control` sont gardés
//!   (comme ceux d'`initialize`) : la réponse produit `bridge` même arrivée
//!   après le délai du superviseur. `system/bridge_state` produit `bridge`
//!   (`Ready`, `Connected`, sinon `Disconnected`). Les messages envoyés par
//!   l'app portent un `uuid` (128 derniers gardés) : un écho `isReplay` de
//!   ce `uuid` est `Replay` (ignoré par l'interface) ; un écho `isReplay`
//!   d'un `uuid` inconnu, marqué `origin.kind = "human"` ou annoncé par un
//!   `command_lifecycle` d'un `command_uuid` inconnu, est `Remote` (tapé sur
//!   claude.ai/code) et fait passer la session en `Requesting` hors tour ;
//!   tout autre écho reste `Replay` (sortie d'une commande locale `t5`,
//!   message envoyé sans `uuid` `t1`). `command_lifecycle` `started` d'un
//!   `command_uuid` inconnu passe aussi en `Requesting` (le tour du mobile
//!   commence avant l'écho).
//! - **Formulaires** (J19) : le réducteur sert le serveur MCP « sdk »
//!   `orchestrator` (`mcp_message`, `protocol::mcp`) quand il est déclaré
//!   ([`Reducer::enable_forms`]) : poignée de main, `tools/list`, appels
//!   `formulaire_*` (état dans `state::forms`), `notifications/cancelled`.
//!   Le fil d'un appel vient du `tool_use` de même id, noté au passage.
//!   Un écho de nos `control_response` (`--replay-user-messages`) porte un
//!   `request_id` du CLI, inconnu : il ne produit rien.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::api::events::FormCallState;
use crate::api::events::{
    AgentEvent, AgentInfo, BlockDoneKind, BlockStartKind, CommandInfo, EventBody, McpServer,
    ModelInfo, MsgKey, NoticeLevel, QuestionCloseReason, ResultPart, SessionState, ThreadId,
    UserOrigin,
};
use crate::api::types::{BridgeState, FormAnswer};
use crate::process::locate::EXPECTED_CLAUDE_VERSION;
use crate::protocol::control::{
    InControlRequest, InControlRequestBody, InControlResponse, InitializeResponse, McpMessage,
    RemoteControlResponse,
};
use crate::protocol::inbound::{
    AssistantMessage, BridgeStateMessage, CommandLifecycle, ContentBlock, Delta, Inbound,
    RateLimitEvent, ResultMessage, ResultPart as InPart, StreamEventKind, StreamEventMessage,
    SystemMessage, ToolResultContent, UserContent, UserMessage,
};
use crate::protocol::mcp::{self, RpcRequest, ToolCall};
use crate::protocol::outbound;

use super::agents::AgentRegistry;
use super::forms::{
    away_text, CallRef, CancelOutcome, FormChange, FormRecord, Forms, MainBatch, WaitOutcome,
    WaitingCall, NOTHING_YET,
};
use super::threads::{thread_of, BlockCounters};

pub use super::pending::{parse_questions, CAP_UNANSWERED};

pub const INTERRUPTED_TEXT: &str = "[Request interrupted by user]";

/// `uuid` des messages envoyés (et `command_uuid` étrangers) gardés.
pub const KEEP_UUIDS: usize = 128;
/// Textes envoyés sans `uuid` (rejeu des captures du pilote) gardés.
const KEEP_TEXTS: usize = 16;

/// Dernier état connu du pont Remote Control (J18).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BridgeView {
    pub state: Option<BridgeState>,
    pub session_url: Option<String>,
    pub bridge_session_id: Option<String>,
    pub epoch: Option<u64>,
}

fn push_bounded(q: &mut VecDeque<String>, v: String, cap: usize) {
    if q.len() == cap {
        q.pop_front();
    }
    q.push_back(v);
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Emit(EventBody),
    /// Ligne à écrire sur stdin.
    Write(String),
    /// Réponse du CLI à l'une de nos requêtes de contrôle.
    Resolve {
        request_id: String,
        result: Result<Value, String>,
    },
    /// J19 : ligne à écrire sur stdin qui remet des messages d'un
    /// formulaire (réponse à `formulaire_attendre`). Une fois la ligne
    /// partie, l'exécutant appelle [`Reducer::form_delivered`] (messages
    /// marqués remis, `form_delivered`) ; si elle ne part pas, les messages
    /// restent en file.
    Deliver {
        line: String,
        form_id: String,
        mids: Vec<String>,
        call: Option<CallRef>,
    },
}

#[derive(Debug, Default)]
pub struct Reducer {
    pub state: Option<SessionState>,
    /// Index des blocs des messages `assistant` complets.
    blocks: BlockCounters,
    /// Questions en attente : request_id -> input brut de l'outil.
    pub questions: HashMap<String, Value>,
    /// Questions en attente : request_id -> `tool_use_id` de l'appel
    /// `AskUserQuestion` (purge de la table des agents à la fermeture).
    question_tools: HashMap<String, String>,
    /// request_id de nos requêtes `initialize`.
    initialize_ids: Vec<String>,
    pub capabilities: Vec<String>,
    pub version: Option<String>,
    version_warned: bool,
    /// Éléments non reconnus (plan 1.9 : comptés, pas de notice).
    pub unknown_count: u64,
    /// Même compte, par nom (`system/xyz`, `assistant/bloc/xyz`…).
    pub unknown_kinds: BTreeMap<String, u64>,
    /// Sous-agents.
    agents: AgentRegistry,
    /// Rejeu d'un transcript (`load_history`, J11) : les messages
    /// utilisateur prennent l'origine `History`.
    pub history: bool,
    /// Heure de la ligne en cours (ms depuis l'epoch).
    now: u64,
    /// J18 : `uuid` des messages envoyés par l'app ([`KEEP_UUIDS`] derniers).
    sent_uuids: VecDeque<String>,
    /// J18 : textes envoyés sans `uuid` (rejeu des captures), reconnus à
    /// l'écho par leur texte.
    sent_texts: VecDeque<String>,
    /// J18 : `command_uuid` de `command_lifecycle` qui ne sont pas à nous
    /// (messages du mobile).
    foreign_commands: VecDeque<String>,
    /// J18 : commandes étrangères en file ou en cours (`queued`/`started`,
    /// pas encore `completed`) : la session n'est pas au repos.
    foreign_open: VecDeque<String>,
    /// J18 : commande étrangère qui a fait passer la session en
    /// `Requesting` ; son `completed` la ramène au repos si aucun tour ne
    /// s'est ouvert (commande locale du mobile, sans `result`).
    foreign_turn: Option<String>,
    /// J18 : `request_id` de nos `remote_control` -> (`enabled`, numéro
    /// d'ordre de la requête).
    remote_control_ids: HashMap<String, (bool, u64)>,
    /// J18 : numéro de la dernière requête `remote_control`.
    rc_gen: u64,
    /// J18 : numéro de la dernière coupure demandée : une réponse
    /// d'activation plus ancienne ne change plus l'état.
    rc_cut_gen: u64,
    /// J18 : état du pont.
    bridge: BridgeView,
    /// J19 : formulaires et serveur MCP `orchestrator`.
    forms: Forms,
    /// J19 : `session_id` du CLI (`system/init`, ou celui de `--resume`
    /// avant) : dossier des formulaires écrits sur disque.
    cli_session: Option<String>,
}

/// Heure système en ms depuis l'epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Reducer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sous-agents connus, dans l'ordre d'apparition.
    pub fn agents(&self) -> &[AgentEvent] {
        self.agents.all()
    }

    /// Appels `AskUserQuestion` de sous-agents encore notés (tests : la table
    /// est purgée à la fermeture de la question et à la fin de l'agent).
    pub fn ask_entries(&self) -> usize {
        self.agents.ask_entries()
    }

    /// J19 : sert le serveur MCP `orchestrator` (déclaré dans `initialize` :
    /// toutes les sessions sauf celle d'amélioration). Sans cet appel, un
    /// `mcp_message` reçoit une erreur.
    pub fn enable_forms(&mut self) {
        self.forms.set_enabled(true);
    }

    /// J19 : formulaires de la session.
    pub fn forms(&self) -> &Forms {
        &self.forms
    }

    /// J19 : réponse de l'utilisateur à un formulaire. Émet `form_message` ;
    /// si un sous-agent attend sur ce formulaire, lui remet les messages en
    /// file ([`Action::Deliver`] de sa `mcp_response`, puis `form_call`
    /// `Answered`). Rien n'est changé en cas d'erreur.
    pub fn form_answer(
        &mut self,
        form_id: &str,
        answer: &FormAnswer,
        t: u64,
    ) -> Result<Vec<Action>, String> {
        if self.state == Some(SessionState::Exited) {
            return Err("session arrêtée".into());
        }
        // Réponse identique à la précédente (commande relancée) : déjà
        // comptée, rien de neuf.
        let Some(message) = self.forms.answer(form_id, answer, t)? else {
            return Ok(vec![]);
        };
        let mut out = vec![Action::Emit(EventBody::FormMessage {
            form_id: form_id.to_string(),
            message,
        })];
        if let Some((call, d)) = self.forms.resolve_wait(form_id) {
            out.push(Action::Deliver {
                line: outbound::mcp_response(
                    &call.request_id,
                    mcp::rpc_result(&call.rpc_id, mcp::tool_text(&d.text, false)),
                ),
                form_id: d.form_id,
                mids: d.mids,
                call: Some(call.call_ref()),
            });
            push_form_call(&mut out, &call, FormCallState::Answered);
        }
        Ok(out)
    }

    /// J19 : une [`Action::Deliver`] est partie : messages marqués remis,
    /// `form_delivered` émis (rien si tous l'étaient déjà).
    pub fn form_delivered(
        &mut self,
        form_id: &str,
        mids: &[String],
        call: Option<CallRef>,
    ) -> Vec<Action> {
        let mids = self.forms.delivered(form_id, mids, call);
        if mids.is_empty() {
            return vec![];
        }
        vec![Action::Emit(EventBody::FormDelivered {
            form_id: form_id.to_string(),
            mids,
        })]
    }

    /// Rejeu (fixtures, tests) : chaque [`Action::Deliver`] est tenue pour
    /// écrite, remplacée par son `Write` suivi de ses événements.
    pub fn settle(&mut self, actions: Vec<Action>) -> Vec<Action> {
        let mut out = Vec::with_capacity(actions.len());
        for a in actions {
            match a {
                Action::Deliver {
                    line,
                    form_id,
                    mids,
                    call,
                } => {
                    out.push(Action::Write(line));
                    out.extend(self.form_delivered(&form_id, &mids, call));
                }
                a => out.push(a),
            }
        }
        out
    }

    /// J19 : conversation du CLI connue avant `system/init` (`--resume`).
    pub fn set_cli_session(&mut self, id: &str) {
        self.cli_session = Some(id.to_string());
        self.forms.set_cli_session(id);
    }

    /// J19 : `session_id` du CLI, s'il est connu.
    pub fn cli_session(&self) -> Option<&str> {
        self.cli_session.as_deref()
    }

    /// J19 : moment d'envoyer au fil principal les messages en file (choix
    /// 2) : session prête et au repos, sans question ni commande du mobile
    /// en cours. Un appel `formulaire_attendre` en attente garde les
    /// messages de son formulaire ([`Forms::take_for_main`]) sans bloquer
    /// les autres.
    pub fn ready_for_form_flush(&self) -> bool {
        self.state == Some(SessionState::Idle)
            && self.questions.is_empty()
            && !self.has_foreign_pending()
    }

    /// J19 : message des formulaires écrit sur stdin (uuid `uuid`) :
    /// `user_message` `Form`, puis `status` `Requesting`.
    pub fn form_user_sent(&mut self, text: &str, uuid: &str) -> Vec<Action> {
        if self.state == Some(SessionState::Exited) {
            return vec![];
        }
        push_bounded(&mut self.sent_uuids, uuid.to_string(), KEEP_UUIDS);
        self.foreign_turn = None;
        let mut out = vec![Action::Emit(EventBody::UserMessage {
            thread: ThreadId::main(),
            uuid: Some(uuid.to_string()),
            text: text.to_string(),
            origin: UserOrigin::Form,
        })];
        self.set_state(SessionState::Requesting, &mut out);
        out
    }

    /// J19 : `form_resend` : les réponses du formulaire interrompu
    /// `form_id` partiront au fil principal au prochain repos.
    pub fn form_resend(&mut self, form_id: &str) -> Result<(), String> {
        if self.state == Some(SessionState::Exited) {
            return Err("session arrêtée".into());
        }
        self.forms.resend(form_id)
    }

    /// J19 : reprise : formulaires d'un processus précédent relus sur
    /// disque, ajoutés interrompus ; `form_restored` pour chacun.
    pub fn restore_forms(&mut self, records: Vec<FormRecord>) -> Vec<Action> {
        self.forms
            .restore(records)
            .into_iter()
            .map(|f| {
                Action::Emit(EventBody::FormRestored {
                    form: f.view.clone(),
                    messages: f.messages.clone(),
                    acks: f.acks.clone(),
                    notes: f.notes.clone(),
                    finished: f.finished,
                })
            })
            .collect()
    }

    /// J19 : battement du superviseur. Pont `connected` (session suivie
    /// sur mobile) : chaque appel qui attend depuis `away_ms` reçoit
    /// « l'utilisateur n'est pas devant l'app » (`form_call` `Away`).
    pub fn forms_tick(&mut self, now: u64, away_ms: u64) -> Vec<Action> {
        if self.state == Some(SessionState::Exited)
            || self.bridge.state != Some(BridgeState::Connected)
        {
            return vec![];
        }
        let mut out = Vec::new();
        for w in self.forms.take_away(now, away_ms) {
            let text = away_text(&w.form_id, away_ms / 60_000);
            out.push(Action::Write(outbound::mcp_response(
                &w.request_id,
                mcp::rpc_result(&w.rpc_id, mcp::tool_text(&text, false)),
            )));
            push_form_call(&mut out, &w, FormCallState::Away);
        }
        out
    }

    /// J19 : formulaires changés, à écrire sur disque (`saved_at` = `now`).
    /// Sans `session_id` connu, ils restent à écrire.
    pub fn take_form_records(&mut self, now: u64) -> Vec<FormRecord> {
        let ids = self.forms.take_dirty();
        let Some(current) = self.cli_session.clone() else {
            self.forms.keep_dirty(ids);
            return vec![];
        };
        ids.iter()
            .filter_map(|id| self.forms.get(id))
            .map(|f| f.record(f.cli_session.as_deref().unwrap_or(&current), now))
            .collect()
    }

    /// J19 : messages en file pour le fil principal (ses formulaires, et
    /// ceux d'un sous-agent terminé), à envoyer en **un** message
    /// utilisateur au repos ; rien n'est marqué avant
    /// [`Reducer::form_messages_sent_to_main`]. `None` si rien n'attend.
    pub fn take_form_messages_for_main(&self) -> Option<MainBatch> {
        self.forms.take_for_main()
    }

    /// J19 : des messages attendent le fil principal (pas encore partis,
    /// par exemple écriture sur stdin impossible) : pas au repos
    /// (`Session::is_idle`). Faux une fois la session arrêtée.
    pub fn has_form_messages_for_main(&self) -> bool {
        self.state != Some(SessionState::Exited) && self.forms.has_for_main()
    }

    /// J19 : message utilisateur de `batch` écrit : messages marqués remis,
    /// `form_delivered` pour chaque formulaire.
    pub fn form_messages_sent_to_main(&mut self, batch: &MainBatch) -> Vec<Action> {
        self.forms
            .main_delivered(&batch.per_form)
            .into_iter()
            .map(|(form_id, mids)| Action::Emit(EventBody::FormDelivered { form_id, mids }))
            .collect()
    }

    /// Déclare un `request_id` d'`initialize` envoyé par nous : sa réponse
    /// produira l'événement `ready`.
    pub fn expect_initialize(&mut self, request_id: &str) {
        self.initialize_ids.push(request_id.to_string());
    }

    /// Change d'état et émet `status` si l'état change. `Exited` est terminal :
    /// plus aucun changement d'état n'est émis ensuite.
    pub fn set_state(&mut self, st: SessionState, out: &mut Vec<Action>) {
        if self.state == Some(SessionState::Exited) {
            return;
        }
        if self.state != Some(st) {
            self.state = Some(st);
            out.push(Action::Emit(EventBody::Status { state: st }));
        }
    }

    pub fn in_turn(&self) -> bool {
        matches!(
            self.state,
            Some(SessionState::Requesting | SessionState::Streaming | SessionState::Interrupting)
        )
    }

    /// Début d'une interruption : passe en `Interrupting` seulement pendant un
    /// tour (`Requesting` ou `Streaming`). Renvoie l'état quitté, à restaurer si
    /// l'interruption échoue ; `None` si l'état n'a pas changé.
    pub fn begin_interrupt(&mut self, out: &mut Vec<Action>) -> Option<SessionState> {
        match self.state {
            Some(prev @ (SessionState::Requesting | SessionState::Streaming)) => {
                self.set_state(SessionState::Interrupting, out);
                Some(prev)
            }
            _ => None,
        }
    }

    /// Échec ou délai de l'interruption : revient à `prev` si l'état est
    /// toujours `Interrupting` (un `result` arrivé entre-temps l'emporte).
    pub fn abort_interrupt(&mut self, prev: SessionState, out: &mut Vec<Action>) {
        if self.state == Some(SessionState::Interrupting) {
            self.set_state(prev, out);
        }
    }

    /// Message tapé par l'utilisateur et écrit sur stdin : `user_message`
    /// `Typed` puis `status` `Requesting` (ce que fait `send_message`).
    pub fn user_sent(&mut self, text: &str) -> Vec<Action> {
        self.user_sent_with_uuid(text, None)
    }

    /// Comme [`Reducer::user_sent`], pour un message envoyé avec un `uuid`
    /// de premier niveau (J18) : son écho `isReplay` sera reconnu comme le
    /// nôtre (`Replay`). Sans `uuid`, l'écho est reconnu par son texte.
    pub fn user_sent_with_uuid(&mut self, text: &str, uuid: Option<&str>) -> Vec<Action> {
        // Rien après `Exited` (relecture J6, N6).
        if self.state == Some(SessionState::Exited) {
            return vec![];
        }
        match uuid {
            Some(u) => push_bounded(&mut self.sent_uuids, u.to_string(), KEEP_UUIDS),
            None => push_bounded(&mut self.sent_texts, text.to_string(), KEEP_TEXTS),
        }
        self.foreign_turn = None;
        let mut out = vec![Action::Emit(EventBody::UserMessage {
            thread: ThreadId::main(),
            uuid: uuid.map(str::to_string),
            text: text.to_string(),
            origin: UserOrigin::Typed,
        })];
        self.set_state(SessionState::Requesting, &mut out);
        out
    }

    /// J18 : une commande du mobile est en file ou en cours (`queued` ou
    /// `started` sans `completed`) : la session n'est pas au repos.
    pub fn has_foreign_pending(&self) -> bool {
        !self.foreign_open.is_empty()
    }

    /// Dernier état connu du pont Remote Control (J18).
    pub fn bridge(&self) -> &BridgeView {
        &self.bridge
    }

    /// Déclare une requête `remote_control` envoyée par nous (J18) : sa
    /// réponse produira `bridge`, même après le délai. L'activation émet
    /// `bridge` `Connecting` tout de suite. Rien après `Exited`.
    pub fn expect_remote_control(
        &mut self,
        request_id: &str,
        enabled: bool,
        out: &mut Vec<Action>,
    ) {
        if self.state == Some(SessionState::Exited) {
            return;
        }
        self.rc_gen += 1;
        self.remote_control_ids
            .insert(request_id.to_string(), (enabled, self.rc_gen));
        if !enabled {
            self.rc_cut_gen = self.rc_gen;
        }
        if enabled {
            self.bridge = BridgeView {
                state: Some(BridgeState::Connecting),
                ..BridgeView::default()
            };
            self.emit_bridge(None, out);
        }
    }

    /// Pas de réponse à `remote_control` dans le délai : `bridge` `Failed`
    /// avec `error`. La requête reste attendue : une réponse tardive
    /// produira encore `bridge`. Rien si la réponse est déjà arrivée.
    pub fn remote_control_timed_out(
        &mut self,
        request_id: &str,
        error: &str,
        out: &mut Vec<Action>,
    ) {
        if self.state == Some(SessionState::Exited) {
            return;
        }
        match self.remote_control_ids.get(request_id) {
            Some(&(true, gen)) if gen > self.rc_cut_gen => {}
            _ => return,
        }
        self.bridge.state = Some(BridgeState::Failed);
        self.emit_bridge(Some(error.to_string()), out);
    }

    /// Requête `remote_control` qui n'a pas pu partir (stdin fermé) : elle
    /// n'est plus attendue ; l'activation passe en `Failed`.
    pub fn remote_control_not_sent(
        &mut self,
        request_id: &str,
        error: &str,
        out: &mut Vec<Action>,
    ) {
        if matches!(self.remote_control_ids.remove(request_id), Some((true, gen)) if gen > self.rc_cut_gen)
            && self.state != Some(SessionState::Exited)
        {
            self.bridge.state = Some(BridgeState::Failed);
            self.emit_bridge(Some(error.to_string()), out);
        }
    }

    fn emit_bridge(&self, error: Option<String>, out: &mut Vec<Action>) {
        let Some(state) = self.bridge.state else {
            return;
        };
        out.push(Action::Emit(EventBody::Bridge {
            state,
            session_url: self.bridge.session_url.clone(),
            bridge_session_id: self.bridge.bridge_session_id.clone(),
            epoch: self.bridge.epoch,
            error,
        }));
    }

    /// Réponse à l'une de nos requêtes `remote_control`.
    fn on_remote_control_response(
        &mut self,
        enabled: bool,
        gen: u64,
        result: &Result<Value, String>,
        out: &mut Vec<Action>,
    ) {
        // Activation dépassée par une coupure demandée depuis : sa réponse
        // (tardive) ne remet pas le pont en route dans l'interface.
        if enabled && gen < self.rc_cut_gen {
            return;
        }
        match (enabled, result) {
            (true, Ok(v)) => {
                let r = RemoteControlResponse::from_value(v);
                self.bridge.session_url = r.session_url.or(self.bridge.session_url.take());
                self.bridge.bridge_session_id =
                    r.bridge_session_id.or(self.bridge.bridge_session_id.take());
                self.bridge.epoch = r.bridge_epoch.or(self.bridge.epoch);
                // `bridge_state` peut être déjà arrivé (`Ready`, `Connected`).
                if !matches!(
                    self.bridge.state,
                    Some(BridgeState::Ready | BridgeState::Connected)
                ) {
                    self.bridge.state = Some(BridgeState::Connecting);
                }
                self.emit_bridge(None, out);
            }
            (true, Err(e)) => {
                self.bridge.state = Some(BridgeState::Failed);
                self.emit_bridge(Some(e.clone()), out);
            }
            // Coupure acceptée : la session reste listée sur claude.ai,
            // « déconnectée » (plan J18, essai 2).
            (false, Ok(_)) => {
                self.bridge = BridgeView {
                    state: Some(BridgeState::Off),
                    ..BridgeView::default()
                };
                self.emit_bridge(None, out);
            }
            // Coupure refusée : l'état ne change pas, l'erreur est jointe.
            (false, Err(e)) => {
                if self.bridge.state.is_none() {
                    self.bridge.state = Some(BridgeState::Off);
                }
                self.emit_bridge(Some(e.clone()), out);
            }
        }
    }

    fn on_bridge_state(&mut self, b: &BridgeStateMessage, out: &mut Vec<Action>) {
        // État inconnu : l'état gardé ne change pas (journalisé par le
        // superviseur).
        let Some(state) = b.state.as_deref().and_then(bridge_state_of) else {
            return;
        };
        self.bridge.state = Some(state);
        if b.bridge_epoch.is_some() {
            self.bridge.epoch = b.bridge_epoch;
        }
        let error = match state {
            BridgeState::Disconnected => b
                .error
                .clone()
                .or_else(|| b.reason.clone())
                .or_else(|| b.state.as_ref().map(|s| format!("bridge_state {s}"))),
            _ => None,
        };
        self.emit_bridge(error, out);
    }

    fn on_command_lifecycle(&mut self, c: &CommandLifecycle, out: &mut Vec<Action>) {
        let Some(id) = &c.command_uuid else { return };
        if self.sent_uuids.contains(id) {
            return;
        }
        let state = c.state.as_deref();
        if matches!(state, Some("queued" | "started")) {
            if !self.foreign_commands.contains(id) {
                push_bounded(&mut self.foreign_commands, id.clone(), KEEP_UUIDS);
            }
            if !self.foreign_open.contains(id) {
                push_bounded(&mut self.foreign_open, id.clone(), KEEP_UUIDS);
            }
        }
        // Tour lancé depuis le mobile : il commence avant l'écho du message.
        if state == Some("started") && !self.in_turn() {
            self.foreign_turn = Some(id.clone());
            self.set_state(SessionState::Requesting, out);
        }
        if state == Some("completed") {
            self.foreign_open.retain(|x| x != id);
            // Commande sans tour (commande locale du mobile) : pas de
            // `result`, le `completed` ramène au repos.
            if self.foreign_turn.as_deref() == Some(id.as_str())
                && self.state == Some(SessionState::Requesting)
            {
                self.set_state(SessionState::Idle, out);
            }
            if self.foreign_turn.as_deref() == Some(id.as_str()) {
                self.foreign_turn = None;
            }
        }
    }

    /// Origine d'un écho `isReplay` du fil principal (voir l'en-tête).
    fn replay_origin(&mut self, m: &UserMessage, text: &str) -> UserOrigin {
        if let Some(u) = &m.uuid {
            if self.sent_uuids.contains(u) {
                return UserOrigin::Replay;
            }
        }
        if let Some(pos) = self.sent_texts.iter().position(|t| t == text) {
            self.sent_texts.remove(pos);
            return UserOrigin::Replay;
        }
        let human = m
            .origin
            .as_ref()
            .and_then(|o| o.kind.as_deref())
            .is_some_and(|k| k == "human");
        let announced = m
            .uuid
            .as_ref()
            .is_some_and(|u| self.foreign_commands.contains(u));
        if human || announced {
            UserOrigin::Remote
        } else {
            UserOrigin::Replay
        }
    }

    /// Ferme une question en attente (réponse envoyée, `Answered` ou
    /// `Skipped`) : la retire de la table et émet `question_closed`. Rien si
    /// la question n'est pas (ou plus) en attente.
    pub fn close_question(&mut self, request_id: &str, reason: QuestionCloseReason) -> Vec<Action> {
        if let Some(tool) = self.question_tools.remove(request_id) {
            self.agents.forget_ask(&tool);
        }
        if self.questions.remove(request_id).is_none() {
            return vec![];
        }
        vec![Action::Emit(EventBody::QuestionClosed {
            request_id: request_id.to_string(),
            reason,
        })]
    }

    /// Fin du processus : les questions en attente sont fermées
    /// (`question_closed` `Cancelled`, par `request_id` croissant : y
    /// répondre ne mènerait qu'à `NotRunning`), les agents non terminés
    /// passent en `Stopped`, puis `exited` (avec `during_turn`), puis
    /// `status` `Exited`, terminal. Rien la seconde fois. L'heure de fin des agents est celle de la dernière
    /// ligne lue (rejeu déterministe) ; [`Reducer::exited_at`] la précise.
    pub fn exited(&mut self, code: Option<i32>, stderr_tail: Vec<String>) -> Vec<Action> {
        self.exited_at(code, stderr_tail, self.now)
    }

    /// Comme [`Reducer::exited`], à l'heure `t` (ms depuis l'epoch).
    pub fn exited_at(
        &mut self,
        code: Option<i32>,
        stderr_tail: Vec<String>,
        t: u64,
    ) -> Vec<Action> {
        if self.state == Some(SessionState::Exited) {
            return vec![];
        }
        self.now = t;
        let mut out = Vec::new();
        let mut open: Vec<String> = self.questions.keys().cloned().collect();
        open.sort();
        for id in open {
            out.extend(self.close_question(&id, QuestionCloseReason::Cancelled));
        }
        self.question_tools.clear();
        for w in self.forms.abandon_all() {
            push_form_call(&mut out, &w, FormCallState::Abandoned);
        }
        for a in self.agents.stop_unfinished(t) {
            out.push(Action::Emit(EventBody::Agent(a)));
        }
        // J18 : le pont meurt avec le processus (la session claude.ai reste,
        // « déconnectée » : `keep_session_on_exit`).
        self.remote_control_ids.clear();
        self.foreign_open.clear();
        self.foreign_turn = None;
        if matches!(
            self.bridge.state,
            Some(BridgeState::Connecting | BridgeState::Ready | BridgeState::Connected)
        ) {
            self.bridge.state = Some(BridgeState::Disconnected);
            self.emit_bridge(None, &mut out);
        }
        out.push(Action::Emit(EventBody::Exited {
            code,
            during_turn: self.in_turn(),
            stderr_tail,
        }));
        self.set_state(SessionState::Exited, &mut out);
        out
    }

    fn check_version(&mut self, version: &str, out: &mut Vec<Action>) {
        self.version = Some(version.to_string());
        if version != EXPECTED_CLAUDE_VERSION && !self.version_warned {
            self.version_warned = true;
            out.push(Action::Emit(EventBody::Notice {
                level: NoticeLevel::Warn,
                code: "unexpected_version".into(),
                message: format!(
                    "claude.exe {version} n'est pas la version testée ({EXPECTED_CLAUDE_VERSION}) ; l'app continue."
                ),
                detail: Some(json!({"found": version, "expected": EXPECTED_CLAUDE_VERSION})),
            }));
        }
    }

    /// Traite une ligne de stdout déjà désérialisée, à l'heure système.
    pub fn handle(&mut self, v: &Value) -> Vec<Action> {
        self.handle_at(v, now_ms())
    }

    /// Traite une ligne de stdout déjà désérialisée, lue à l'heure `t`.
    pub fn handle_at(&mut self, v: &Value, t: u64) -> Vec<Action> {
        self.handle_inbound_at(&Inbound::from_value(v), t)
    }

    /// Traite un message déjà décodé, à l'heure système.
    pub fn handle_inbound(&mut self, m: &Inbound) -> Vec<Action> {
        self.handle_inbound_at(m, now_ms())
    }

    /// Traite un message déjà décodé (`protocol::inbound`), lu à l'heure `t`
    /// (ms depuis l'epoch ; sert à `started_at` / `ended_at` des agents).
    pub fn handle_inbound_at(&mut self, m: &Inbound, t: u64) -> Vec<Action> {
        self.now = t;
        for k in m.unknown_kinds() {
            self.unknown_count += 1;
            *self.unknown_kinds.entry(k).or_insert(0) += 1;
        }
        let mut out = Vec::new();
        match m {
            Inbound::System(sys) => self.on_system(sys, &mut out),
            Inbound::StreamEvent(e) => self.on_stream_event(e, &mut out),
            Inbound::Assistant(a) => self.on_assistant(a, &mut out),
            Inbound::User(u_) => self.on_user(u_, &mut out),
            Inbound::Result(r) => self.on_result(r, &mut out),
            Inbound::RateLimitEvent(e) => self.on_rate_limit(e, &mut out),
            Inbound::ControlRequest(r) => self.on_control_request(r, &mut out),
            Inbound::ControlResponse(r) => self.on_control_response(r, &mut out),
            Inbound::ControlCancelRequest(c) => {
                if let Some(id) = &c.request_id {
                    out.extend(self.close_question(id, QuestionCloseReason::Cancelled));
                }
            }
            Inbound::ToolProgress(p) => {
                emit_agent(&mut out, self.agents.on_tool_progress(p));
            }
            Inbound::CommandLifecycle(c) => self.on_command_lifecycle(c, &mut out),
            // Types de `sdk.d.ts` connus et sans effet ; inconnus déjà comptés.
            Inbound::Ignored(_) | Inbound::Unknown(_) => {}
        }
        out
    }

    fn on_system(&mut self, sys: &SystemMessage, out: &mut Vec<Action>) {
        let now = self.now;
        match sys {
            SystemMessage::Init(i) => {
                self.capabilities = i.capabilities.clone();
                if let Some(id) = i.session_id.as_deref().filter(|s| !s.is_empty()) {
                    // Reprise : le CLI 2.1.332 garde l'id repris (vérifié le
                    // 2026-11-27). S'il en changeait, les formulaires relus
                    // suivent la nouvelle conversation (réécrits dans son
                    // dossier).
                    if let Some(old) = self.cli_session.as_deref().filter(|o| *o != id) {
                        tracing::warn!(
                            resumed = %old,
                            init = %id,
                            "system/init d'une autre conversation que celle reprise : formulaires déplacés"
                        );
                        self.forms.move_to_session(id);
                    }
                    self.cli_session = Some(id.to_string());
                    self.forms.set_cli_session(id);
                }
                let version = i.claude_code_version.clone();
                if let Some(ver) = &version {
                    self.check_version(ver, out);
                }
                let mcp = i
                    .mcp_servers
                    .iter()
                    .map(|m| McpServer {
                        name: m.name.clone().unwrap_or_default(),
                        status: m.status.clone().unwrap_or_default(),
                    })
                    .collect();
                out.push(Action::Emit(EventBody::Init {
                    session_id: i.session_id.clone().unwrap_or_default(),
                    model: i.model.clone().unwrap_or_default(),
                    permission_mode: i.permission_mode.clone().unwrap_or_default(),
                    capabilities: self.capabilities.clone(),
                    tools: i.tools.clone(),
                    mcp_servers: mcp,
                    skills: i.skills.clone(),
                    slash_commands: i.slash_commands.clone(),
                    version,
                }));
            }
            SystemMessage::Status(st) => {
                if st.status.as_deref() == Some("requesting") {
                    self.set_state(SessionState::Requesting, out);
                }
            }
            SystemMessage::TaskStarted(t) => emit_agent(out, self.agents.on_task_started(t, now)),
            SystemMessage::TaskProgress(p) => emit_agent(out, self.agents.on_task_progress(p)),
            SystemMessage::TaskUpdated(u) => {
                let a = self.agents.on_task_updated(u, now);
                self.forget_finished(a.as_ref(), out);
                emit_agent(out, a);
            }
            SystemMessage::TaskNotification(n) => {
                let a = self.agents.on_task_notification(n, now);
                self.forget_finished(a.as_ref(), out);
                emit_agent(out, a);
            }
            SystemMessage::BackgroundTasksChanged(b) => {
                for a in self.agents.on_background_tasks(b.tasks.as_ref()) {
                    out.push(Action::Emit(EventBody::Agent(a)));
                }
            }
            SystemMessage::BridgeState(b) => self.on_bridge_state(b, out),
            // Connus et sans effet : hook_*, thinking_tokens, sous-types ignorés.
            SystemMessage::Hook(_)
            | SystemMessage::ThinkingTokens(_)
            | SystemMessage::Ignored(_)
            | SystemMessage::Unknown(_) => {}
        }
    }

    /// Un agent fini n'aura plus de message : ses compteurs de blocs partent.
    fn forget_finished(&mut self, a: Option<&AgentEvent>, out: &mut Vec<Action>) {
        if let Some(a) = a.filter(|a| a.ended_at.is_some()) {
            self.blocks.clear_thread(&a.tool_use_id);
            // J19 : ses appels `formulaire_attendre` ne recevront plus de
            // réponse (le CLI envoie normalement `notifications/cancelled`
            // avant, `t21`).
            // Ses formulaires n'ont plus de destinataire : leurs messages
            // iront au fil principal, avec la mention de l'agent.
            let mention = if a.description.trim().is_empty() {
                a.agent_type.clone()
            } else {
                format!("{} « {} »", a.agent_type, a.description.trim())
            };
            for w in self
                .forms
                .abandon_thread(&ThreadId(a.tool_use_id.clone()), &mention)
            {
                push_form_call(out, &w, FormCallState::Abandoned);
            }
        }
    }

    fn on_stream_event(&mut self, m: &StreamEventMessage, out: &mut Vec<Action>) {
        let Some(ev) = &m.event else { return };
        let thread = thread_of(m.parent_tool_use_id.as_deref());
        let msg_id = m
            .api_message_id
            .clone()
            .or_else(|| ev.message.as_ref().and_then(|x| x.id.clone()))
            .unwrap_or_default();
        let index = ev.index.unwrap_or(0) as u32;
        match ev.kind {
            StreamEventKind::MessageStart => self.set_state(SessionState::Streaming, out),
            StreamEventKind::ContentBlockStart => {
                let block = match &ev.content_block {
                    Some(ContentBlock::Text { .. }) => BlockStartKind::Text,
                    Some(ContentBlock::Thinking { .. } | ContentBlock::RedactedThinking) => {
                        BlockStartKind::Thinking
                    }
                    Some(ContentBlock::ToolUse(t) | ContentBlock::ServerToolUse(t)) => {
                        self.note_form_tool(t.id.as_deref(), t.name.as_deref(), &thread);
                        BlockStartKind::ToolUse {
                            tool_use_id: t.id.clone().unwrap_or_default(),
                            name: t.name.clone().unwrap_or_default(),
                        }
                    }
                    _ => return,
                };
                out.push(Action::Emit(EventBody::BlockStart {
                    thread,
                    msg: MsgKey(msg_id),
                    index,
                    block,
                }));
            }
            StreamEventKind::ContentBlockDelta => {
                // Les `input_json_delta` restent dans le cœur (plan 1.5) :
                // l'`input` complet arrive avec le message `assistant`.
                if let Some(Delta::TextDelta { text: Some(text) }) = &ev.delta {
                    out.push(Action::Emit(EventBody::TextDelta {
                        thread,
                        msg: MsgKey(msg_id),
                        index,
                        text: text.clone(),
                    }));
                }
            }
            _ => {}
        }
    }

    fn on_assistant(&mut self, a: &AssistantMessage, out: &mut Vec<Action>) {
        let Some(m) = &a.message else { return };
        let msg_id = m.id.clone().unwrap_or_default();
        let thread = thread_of(a.parent_tool_use_id.as_deref());
        let Some(content) = &m.content else {
            return;
        };
        for b in content {
            // Tout bloc compte, même inconnu : l'index suit celui de l'API.
            let index = self.blocks.next_index(&thread, &msg_id);
            let block = match b {
                ContentBlock::Text { text } => BlockDoneKind::Text {
                    text: text.clone().unwrap_or_default(),
                },
                ContentBlock::Thinking { thinking } => BlockDoneKind::Thinking {
                    empty: thinking.as_deref().is_none_or(str::is_empty),
                },
                // Contenu chiffré : jamais affichable (voir l'en-tête).
                ContentBlock::RedactedThinking => BlockDoneKind::Thinking { empty: true },
                ContentBlock::ToolUse(t) | ContentBlock::ServerToolUse(t) => {
                    self.note_form_tool(t.id.as_deref(), t.name.as_deref(), &thread);
                    BlockDoneKind::ToolUse {
                        tool_use_id: t.id.clone().unwrap_or_default(),
                        name: t.name.clone().unwrap_or_default(),
                        input: t.input.clone().unwrap_or(Value::Null),
                    }
                }
                // Bloc inconnu (compté) ou inattendu ici : rien à émettre.
                _ => continue,
            };
            let agent_events = match &block {
                BlockDoneKind::ToolUse {
                    tool_use_id,
                    name,
                    input,
                } => {
                    let parent = (thread != ThreadId::main()).then_some(thread.0.as_str());
                    self.agents
                        .on_tool_use(tool_use_id, name, input, parent, self.now)
                }
                _ => vec![],
            };
            out.push(Action::Emit(EventBody::BlockDone {
                thread: thread.clone(),
                msg: MsgKey(msg_id.clone()),
                index,
                block,
            }));
            // Après `block_done` : l'interface crée la ligne de l'outil, puis
            // la transforme en ligne d'agent.
            for ev in agent_events {
                out.push(Action::Emit(EventBody::Agent(ev)));
            }
        }
    }

    fn on_user(&mut self, m: &UserMessage, out: &mut Vec<Action>) {
        let thread = thread_of(m.parent_tool_use_id.as_deref());
        let uuid = m.uuid.clone();
        let Some(content) = m.message.as_ref().and_then(|b| b.content.as_ref()) else {
            return;
        };
        let mut texts = Vec::new();
        match content {
            UserContent::Text(t) => texts.push(t.clone()),
            UserContent::Blocks(parts) => {
                for p in parts {
                    match p {
                        ContentBlock::Text { text } => texts.push(text.clone().unwrap_or_default()),
                        ContentBlock::ToolResult(tr) => {
                            let tool_use_id = tr.tool_use_id.clone().unwrap_or_default();
                            let is_error = tr.is_error.unwrap_or(false);
                            out.push(Action::Emit(EventBody::ToolResult {
                                thread: thread.clone(),
                                tool_use_id: tool_use_id.clone(),
                                content: result_parts(tr.content.as_ref()),
                                is_error,
                                meta: m.tool_use_result.clone(),
                            }));
                            let a = self.agents.on_tool_result(&tool_use_id, is_error, self.now);
                            self.forget_finished(a.as_ref(), out);
                            emit_agent(out, a);
                        }
                        _ => {}
                    }
                }
            }
            UserContent::Other(_) => {}
        }
        if texts.is_empty() {
            return;
        }
        let text = texts.join("\n");
        let origin = if text.trim() == INTERRUPTED_TEXT {
            UserOrigin::Interrupted
        } else if self.history {
            UserOrigin::History
        } else if m.is_replay == Some(true) && thread == ThreadId::main() {
            self.replay_origin(m, &text)
        } else {
            UserOrigin::Replay
        };
        out.push(Action::Emit(EventBody::UserMessage {
            thread,
            uuid,
            text,
            origin,
        }));
        // Message du mobile hors tour : la session passe « en cours ».
        if origin == UserOrigin::Remote && !self.in_turn() {
            self.foreign_turn = m.uuid.clone();
            self.set_state(SessionState::Requesting, out);
        }
    }

    fn on_result(&mut self, r: &ResultMessage, out: &mut Vec<Action>) {
        let context_used = r.usage.as_ref().map(|u_| {
            u_.input_tokens.unwrap_or(0)
                + u_.cache_creation_input_tokens.unwrap_or(0)
                + u_.cache_read_input_tokens.unwrap_or(0)
        });
        let context_window = r
            .model_usage
            .iter()
            .filter_map(|(_, m)| m.context_window)
            .max();
        out.push(Action::Emit(EventBody::TurnResult {
            subtype: r.subtype.clone().unwrap_or_default(),
            is_error: r.is_error.unwrap_or(false),
            terminal_reason: r.terminal_reason.clone(),
            duration_ms: r.duration_ms.unwrap_or(0),
            cost_usd: r.total_cost_usd.unwrap_or(0.0),
            num_turns: r.num_turns.unwrap_or(0) as u32,
            context_used,
            context_window,
            permission_denials: r.permission_denials.clone().unwrap_or_default(),
            result: r.result.clone(),
        }));
        // Un message du fil principal ne chevauche pas deux tours.
        self.blocks.clear_thread("main");
        self.foreign_turn = None;
        self.set_state(SessionState::Idle, out);
    }

    fn on_rate_limit(&mut self, e: &RateLimitEvent, out: &mut Vec<Action>) {
        let Some(info) = &e.rate_limit_info else {
            return;
        };
        out.push(Action::Emit(EventBody::RateLimit {
            status: info.status.clone().unwrap_or_default(),
            resets_at: info.resets_at,
            limit_kind: info.rate_limit_type.clone(),
            utilization: info.utilization(),
        }));
    }

    fn on_control_request(&mut self, r: &InControlRequest, out: &mut Vec<Action>) {
        let request_id = r.request_id.clone().unwrap_or_default();
        match &r.request {
            InControlRequestBody::CanUseTool(c) => {
                let tool = c.tool_name.clone().unwrap_or_default();
                let input = c.input.clone().unwrap_or(json!({}));
                if tool == "AskUserQuestion" {
                    let questions = parse_questions(&input);
                    self.questions.insert(request_id.clone(), input);
                    if let Some(tool) = &c.tool_use_id {
                        self.question_tools.insert(request_id.clone(), tool.clone());
                    }
                    let thread = self
                        .agents
                        .asking_agent(c.agent_id.as_deref(), c.tool_use_id.as_deref())
                        .map_or_else(ThreadId::main, |id| ThreadId(id.to_string()));
                    out.push(Action::Emit(EventBody::Question {
                        request_id,
                        tool_use_id: c.tool_use_id.clone(),
                        thread,
                        questions,
                        can_skip: self.capabilities.iter().any(|c| c == CAP_UNANSWERED),
                    }));
                } else {
                    // Décision 7 : allow par défaut, sans passer par l'interface.
                    out.push(Action::Write(outbound::allow(&request_id, &input)));
                    out.push(Action::Emit(EventBody::Notice {
                        level: NoticeLevel::Info,
                        code: "auto_allow".into(),
                        message: format!("Outil {tool} autorisé automatiquement."),
                        detail: Some(
                            json!({"tool_name": tool, "tool_use_id": c.tool_use_id.clone()}),
                        ),
                    }));
                }
            }
            InControlRequestBody::McpMessage(m) => self.on_mcp_message(&request_id, m, out),
            InControlRequestBody::Other { subtype, raw } => {
                let sub = subtype.clone().unwrap_or_else(|| "?".into());
                out.push(Action::Write(outbound::control_error(
                    &request_id,
                    &format!("unsupported control request: {sub}"),
                )));
                out.push(Action::Emit(EventBody::Notice {
                    level: NoticeLevel::Warn,
                    code: "unsupported_control_request".into(),
                    message: format!("Requête de contrôle non gérée : {sub}"),
                    detail: Some(raw.clone()),
                }));
            }
        }
    }

    /// J19 : `tool_use` d'un outil du serveur `orchestrator` : son fil, pour
    /// classer le `tools/call` qui suit.
    fn note_form_tool(&mut self, id: Option<&str>, name: Option<&str>, thread: &ThreadId) {
        if let (Some(id), Some(name)) = (id, name) {
            if name.starts_with(mcp::TOOL_PREFIX) {
                self.forms.note_tool_use(id, thread);
            }
        }
    }

    /// J19 : `mcp_message` du CLI (spec 4.7ter). Chaque message reçoit une
    /// `control_response`, sauf un `tools/call` qui attend (sous-agent) : sa
    /// réponse part à l'arrivée d'une réponse de l'utilisateur, et rien ne
    /// part s'il est annulé (`notifications/cancelled`).
    fn on_mcp_message(&mut self, request_id: &str, m: &McpMessage, out: &mut Vec<Action>) {
        let server = m.server_name.as_deref().unwrap_or("?");
        if !self.forms.enabled() || server != mcp::SERVER_NAME {
            out.push(Action::Write(outbound::control_error(
                request_id,
                &format!("unknown MCP server: {server}"),
            )));
            out.push(Action::Emit(EventBody::Notice {
                level: NoticeLevel::Warn,
                code: "unknown_mcp_server".into(),
                message: format!("Message pour un serveur MCP non déclaré : {server}"),
                detail: Some(json!({"server_name": server})),
            }));
            return;
        }
        let req = RpcRequest::from_value(&m.message);
        let Some(id) = req.id.clone() else {
            // Notification : `initialized`, `cancelled`, autres.
            if req.method == "notifications/cancelled" {
                if let Some(rpc) = mcp::cancelled_request_id(&req.params) {
                    match self.forms.cancel(&rpc) {
                        CancelOutcome::Cancelled(w) => {
                            push_form_call(out, &w, FormCallState::Cancelled);
                        }
                        // Réponse déjà envoyée, jetée par le CLI : messages
                        // de nouveau en file.
                        CancelOutcome::Requeued { form_id, mids } => {
                            out.push(Action::Emit(EventBody::FormRequeued { form_id, mids }));
                        }
                        CancelOutcome::Unknown => {}
                    }
                }
            }
            out.push(Action::Write(outbound::mcp_response(
                request_id,
                mcp::notification_ack(),
            )));
            return;
        };
        let msg = match req.method.as_str() {
            "initialize" => {
                // Nouvelle poignée de main : les ids JSON-RPC repartent de
                // zéro ; les appels d'avant n'auront plus de réponse.
                for w in self.forms.mcp_initialized() {
                    push_form_call(out, &w, FormCallState::Abandoned);
                }
                mcp::rpc_result(
                    &id,
                    mcp::initialize_result(
                        req.params.get("protocolVersion").and_then(Value::as_str),
                    ),
                )
            }
            "ping" => mcp::rpc_result(&id, json!({})),
            "tools/list" => mcp::rpc_result(&id, mcp::tools_list()),
            "tools/call" => {
                let call = ToolCall::from_params(&req.params);
                match self.on_tool_call(request_id, &id, &call, out) {
                    Some(msg) => msg,
                    None => return,
                }
            }
            other => mcp::rpc_error(
                &id,
                mcp::METHOD_NOT_FOUND,
                &format!("Method not found: {other}"),
            ),
        };
        out.push(Action::Write(outbound::mcp_response(request_id, msg)));
    }

    /// Un `tools/call` : réponse JSON-RPC à renvoyer, ou `None` si la
    /// réponse part autrement : appel qui attend une réponse de
    /// l'utilisateur (sous-agent), ou remise ([`Action::Deliver`]).
    fn on_tool_call(
        &mut self,
        request_id: &str,
        rpc_id: &Value,
        call: &ToolCall,
        out: &mut Vec<Action>,
    ) -> Option<Value> {
        // Pas d'identifiant d'agent dans l'appel : fil du `tool_use` de même
        // id ; inconnu (ordre des lignes changé) : fil principal, qui
        // n'attend pas.
        let thread = match self.forms.thread_of(call.tool_use_id.as_deref()) {
            Some(t) => t,
            None => {
                tracing::warn!(
                    tool = %call.name,
                    tool_use_id = call.tool_use_id.as_deref().unwrap_or("?"),
                    "tools/call sans tool_use vu avant : traité comme du fil principal"
                );
                ThreadId::main()
            }
        };
        let refused = |tool: &str, e: String| mcp::tool_text(&format!("{tool} refusé : {e}"), true);
        let result = match call.name.as_str() {
            mcp::TOOL_OPEN => match self.forms.open(
                &call.arguments,
                thread.clone(),
                call.tool_use_id.clone(),
                self.now,
            ) {
                Ok(form) => {
                    let text = format!(
                        "Formulaire {id} ouvert ({n} question(s)). Réponses : formulaire_attendre avec l'id {id}{main}.",
                        id = form.id,
                        n = form.questions.len(),
                        main = if thread == ThreadId::main() {
                            " (fil principal : retour immédiat ; la suite arrive en message utilisateur au repos)"
                        } else {
                            ""
                        }
                    );
                    out.push(Action::Emit(EventBody::FormOpened { form }));
                    mcp::tool_text(&text, false)
                }
                Err(e) => refused(mcp::TOOL_OPEN, e),
            },
            mcp::TOOL_MODIFY => match self.forms.modify(&call.arguments) {
                Ok(ch) => {
                    let text = change_summary(&ch);
                    out.push(Action::Emit(EventBody::FormChanged {
                        form_id: ch.form_id,
                        titre: ch.titre,
                        questions: ch.questions,
                        removed: ch.removed,
                        acks: ch.acks,
                        notes: ch.notes,
                    }));
                    mcp::tool_text(&text, false)
                }
                Err(e) => refused(mcp::TOOL_MODIFY, e),
            },
            mcp::TOOL_WAIT => {
                let w = WaitingCall {
                    request_id: request_id.to_string(),
                    rpc_id: rpc_id.clone(),
                    gen: self.forms.gen(),
                    form_id: String::new(),
                    tool_use_id: call.tool_use_id.clone(),
                    thread,
                    since: self.now,
                };
                let gen = w.gen;
                match self.forms.wait(&call.arguments, w) {
                    Ok(WaitOutcome::Ready(d)) => {
                        // Marqués remis une fois la réponse écrite.
                        let msg = mcp::rpc_result(rpc_id, mcp::tool_text(&d.text, false));
                        out.push(Action::Deliver {
                            line: outbound::mcp_response(request_id, msg),
                            form_id: d.form_id,
                            mids: d.mids,
                            call: Some(CallRef {
                                gen,
                                rpc_id: rpc_id.clone(),
                            }),
                        });
                        return None;
                    }
                    Ok(WaitOutcome::Nothing) => mcp::tool_text(NOTHING_YET, false),
                    Ok(WaitOutcome::Pending) => {
                        if let Some(p) = self.forms.waiting().last() {
                            push_form_call(out, p, FormCallState::Waiting);
                        }
                        return None;
                    }
                    Err(e) => refused(mcp::TOOL_WAIT, e),
                }
            }
            // Outil inconnu : erreur de protocole (MCP, `tools/call`).
            other => {
                return Some(mcp::rpc_error(
                    rpc_id,
                    mcp::INVALID_PARAMS,
                    &format!("Unknown tool: {other}"),
                ))
            }
        };
        Some(mcp::rpc_result(rpc_id, result))
    }

    fn on_control_response(&mut self, c: &InControlResponse, out: &mut Vec<Action>) {
        let Some(r) = &c.response else { return };
        let request_id = r.request_id.clone().unwrap_or_default();
        let result = r.result();
        if let Some(pos) = self.initialize_ids.iter().position(|x| *x == request_id) {
            self.initialize_ids.remove(pos);
            if let Ok(resp) = &result {
                let ready = ready_from_initialize(resp);
                if let EventBody::Ready {
                    version,
                    capabilities,
                    ..
                } = &ready
                {
                    if !version.is_empty() {
                        let ver = version.clone();
                        self.check_version(&ver, out);
                    }
                    if self.capabilities.is_empty() {
                        self.capabilities = capabilities.clone();
                    }
                }
                out.push(Action::Emit(ready));
                self.set_state(SessionState::Idle, out);
            }
        }
        if let Some((enabled, gen)) = self.remote_control_ids.remove(&request_id) {
            self.on_remote_control_response(enabled, gen, &result, out);
        }
        out.push(Action::Resolve { request_id, result });
    }
}

/// État du pont d'un `system/bridge_state` : `ready`, `connected`, ou un
/// état qui dit la perte du pont (`Disconnected`) ; `None` pour un état
/// inconnu (l'état gardé ne change pas).
pub fn bridge_state_of(state: &str) -> Option<BridgeState> {
    match state {
        "ready" => Some(BridgeState::Ready),
        "connected" => Some(BridgeState::Connected),
        "disconnected" | "reconnecting" | "failed" | "error" | "closed" | "lost" | "expired" => {
            Some(BridgeState::Disconnected)
        }
        _ => None,
    }
}

fn push_form_call(out: &mut Vec<Action>, w: &WaitingCall, state: FormCallState) {
    out.push(Action::Emit(EventBody::FormCall {
        form_id: w.form_id.clone(),
        tool_use_id: w.tool_use_id.clone(),
        thread: w.thread.clone(),
        state,
    }));
}

/// Texte rendu à l'agent après `formulaire_modifier`.
fn change_summary(ch: &FormChange) -> String {
    let mut parts = Vec::new();
    if !ch.questions.is_empty() {
        parts.push(format!(
            "{} question(s) ajoutée(s) ou remplacée(s)",
            ch.questions.len()
        ));
    }
    if !ch.removed.is_empty() {
        parts.push(format!("{} retirée(s)", ch.removed.len()));
    }
    if !ch.acks.is_empty() {
        parts.push(format!("{} accusé(s)", ch.acks.len()));
    }
    if !ch.notes.is_empty() {
        parts.push(format!("{} note(s)", ch.notes.len()));
    }
    if ch.titre.is_some() {
        parts.push("titre changé".into());
    }
    if parts.is_empty() {
        format!("Formulaire {} : rien à changer.", ch.form_id)
    } else {
        format!("Formulaire {} modifié : {}.", ch.form_id, parts.join(", "))
    }
}

fn emit_agent(out: &mut Vec<Action>, a: Option<AgentEvent>) {
    if let Some(a) = a {
        out.push(Action::Emit(EventBody::Agent(a)));
    }
}

fn result_parts(content: Option<&ToolResultContent>) -> Vec<ResultPart> {
    match content {
        None | Some(ToolResultContent::Null) => vec![],
        Some(ToolResultContent::Text(t)) => vec![ResultPart::Text { text: t.clone() }],
        Some(ToolResultContent::Parts(parts)) => parts
            .iter()
            .map(|p| match p {
                InPart::Text { text } => ResultPart::Text {
                    text: text.clone().unwrap_or_default(),
                },
                InPart::Image { media_type } => ResultPart::Image {
                    media_type: media_type.clone(),
                },
                InPart::Other(raw) => ResultPart::Other { raw: raw.clone() },
            })
            .collect(),
        Some(ToolResultContent::Other(other)) => vec![ResultPart::Other { raw: other.clone() }],
    }
}

/// Construit `ready` depuis la réponse à `initialize` (`t11`).
pub fn ready_from_initialize(resp: &Value) -> EventBody {
    let r = InitializeResponse::from_value(resp);
    EventBody::Ready {
        version: r.claude_code_version.unwrap_or_default(),
        capabilities: r.capabilities,
        commands: r
            .commands
            .into_iter()
            .map(|c| CommandInfo {
                name: c.name.unwrap_or_default(),
                description: c.description.unwrap_or_default(),
                argument_hint: c.argument_hint.filter(|h| !h.is_empty()),
            })
            .collect(),
        agents: r
            .agents
            .into_iter()
            .map(|a| AgentInfo {
                name: a.name.unwrap_or_default().trim().to_string(),
                description: a.description,
            })
            .collect(),
        models: r
            .models
            .into_iter()
            .map(|m| ModelInfo {
                value: m.value.unwrap_or_default(),
                resolved: m.resolved_model,
                display_name: m.display_name,
            })
            .collect(),
        permission_mode: r.current_permission_mode,
        remote_control_available: r.remote_control_available,
    }
}
