//! Formulaires dynamiques natifs (jalon J19, spec décision 27) : état pur
//! des formulaires d'une session, tenu par le réducteur.
//!
//! - **Formulaires** ouverts par un agent (`formulaire_ouvrir`), modifiés
//!   (`formulaire_modifier`) : questions au format du skill
//!   `formulaire-dynamique`, validées et plafonnées ([`MAX_QUESTIONS`],
//!   [`MAX_OPTIONS`], [`MAX_VISUAL_BYTES`], [`MAX_FORM_BYTES`]) ; par
//!   session, [`MAX_OPEN_FORMS`] formulaires ouverts et [`MAX_TOTAL_BYTES`]
//!   en tout.
//! - **Réponses** de l'utilisateur ([`FormAnswer`], avec la `version` de la
//!   question vue) : chacune devient un message pour l'agent, au format du
//!   skill (`[CHOIX] id : A (titre). Détail : … ·m:<mid>`, `-MODIFIÉ (au lieu
//!   de : …)`, ` (vN)`), gardé dans la file du formulaire jusqu'à sa remise.
//! - **Remise hybride** (choix 2) : un sous-agent qui appelle
//!   `formulaire_attendre` sans message en file **attend** ([`WaitingCall`]) ;
//!   le fil principal reçoit aussitôt ce qui est arrivé, ou [`NOTHING_YET`].
//!   Les messages restés en file pour le fil principal, et ceux d'un
//!   sous-agent terminé (sans destinataire), partent en message utilisateur
//!   au repos ([`Forms::take_for_main`]).
//! - **Remise en deux temps** : une remise ([`Delivery`]) n'est marquée
//!   « remise » qu'une fois l'écriture faite ([`Forms::delivered`],
//!   [`Forms::main_delivered`]). Si le CLI annule un appel déjà répondu dans
//!   la même fenêtre (`notifications/cancelled` lu après l'envoi), ses
//!   messages repassent en file ([`CancelOutcome::Requeued`]).
//! - **Persistance** (étape B) : chaque formulaire changé est noté
//!   ([`Forms::take_dirty`]) et écrit par le superviseur en [`FormRecord`]
//!   (`sessions::forms_store`) ; à la reprise, les formulaires relus sont
//!   **interrompus** ([`Forms::restore`]) : plus de réponse, mais leurs
//!   réponses peuvent être renvoyées au fil principal ([`Forms::resend`]).
//! - **Fil d'un appel** : `tools/call` ne porte pas d'identifiant d'agent ;
//!   le fil se déduit du `tool_use` de même id (`_meta`
//!   `claudecode/toolUseId`), lu juste avant sur stdout
//!   ([`Forms::note_tool_use`]).
//!
//! Déterministe : ids `f1`, `f2`… et `m1`, `m2`… par session, heure passée
//! en argument (rejeu des fixtures, instantanés).

use std::collections::{BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::events::{
    FormAck, FormMessageView, FormNote, FormQuestion, FormQuestionKind, FormView, ThreadId,
};
use crate::api::types::FormAnswer;

/// Questions par formulaire.
pub const MAX_QUESTIONS: usize = 50;
/// Options par question.
pub const MAX_OPTIONS: usize = 4;
/// Taille d'un visuel (HTML de la question ou d'une option).
pub const MAX_VISUAL_BYTES: usize = 256 * 1024;
/// Taille d'un formulaire (questions sérialisées).
pub const MAX_FORM_BYTES: usize = 4 * 1024 * 1024;
/// Longueur d'un id de question.
pub const MAX_ID_CHARS: usize = 64;
/// Formulaires ouverts (sans `[FIN]`, hors formulaires interrompus) par
/// session.
pub const MAX_OPEN_FORMS: usize = 20;
/// Mémoire des formulaires d'une session (questions, messages, accusés,
/// notes), hors formulaires interrompus (plafonds à part ci-dessous).
pub const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// Formulaires interrompus relus à la reprise : les plus récents, au plus.
pub const MAX_RESTORED_FORMS: usize = 100;
/// Mémoire des formulaires interrompus relus à la reprise, au plus.
pub const MAX_RESTORED_BYTES: usize = 32 * 1024 * 1024;
/// Texte libre d'une réponse de l'utilisateur (`note`, `detail`, `texte`,
/// `remarque`), en octets.
pub const MAX_FREE_TEXT: usize = 64 * 1024;
/// Réponse strictement identique à la précédente du même formulaire dans
/// ce délai : tenue pour la même (commande relancée par l'hôte après un
/// envoi incertain), pas de second message.
pub const SAME_ANSWER_WITHIN_MS: u64 = 10_000;
/// Messages de l'utilisateur par formulaire.
pub const MAX_MESSAGES: usize = 500;
/// Notes de l'agent par formulaire.
pub const MAX_NOTES: usize = 200;
/// Accusés de lecture par formulaire (un par message au plus).
pub const MAX_ACKS: usize = MAX_MESSAGES;
/// `tool_use` d'outils du serveur gardés pour retrouver leur fil.
const KEEP_TOOL_THREADS: usize = 256;
/// Appels répondus gardés pour une annulation tardive.
const KEEP_ANSWERED_CALLS: usize = 32;

/// Version du format de [`FormRecord`].
pub const RECORD_FORMAT: u32 = 1;

/// Réponse de `formulaire_attendre` au fil principal quand rien n'est arrivé.
pub const NOTHING_YET: &str = "Rien pour l'instant. Les réponses arriveront en message \
utilisateur quand la session sera au repos ; inutile de rappeler formulaire_attendre.";

/// Réponse de `formulaire_attendre` quand la session est suivie sur mobile
/// et que personne n'a répondu dans le délai (décision 27, choix 6).
pub fn away_text(form_id: &str, minutes: u64) -> String {
    format!(
        "L'utilisateur n'est pas devant l'app (session suivie sur mobile) : aucune réponse au \
         formulaire {form_id} depuis {minutes} min. Pose ta question en texte dans la conversation, \
         ou rappelle formulaire_attendre plus tard (le formulaire reste ouvert)."
    )
}

/// `mid` remis, par formulaire : `(form_id, mids)`.
pub type PerForm = Vec<(String, Vec<String>)>;

/// Un appel `tools/call` : génération de la poignée de main MCP (remise à
/// zéro des ids JSON-RPC à chaque `initialize`) et id JSON-RPC.
#[derive(Debug, Clone, PartialEq)]
pub struct CallRef {
    pub gen: u64,
    pub rpc_id: Value,
}

/// Appel `formulaire_attendre` d'un sous-agent en attente d'une réponse.
#[derive(Debug, Clone, PartialEq)]
pub struct WaitingCall {
    /// `request_id` du `control_request` `mcp_message` (la réponse y va).
    pub request_id: String,
    /// `id` JSON-RPC du `tools/call` (`notifications/cancelled.requestId`).
    pub rpc_id: Value,
    /// Génération de la poignée de main MCP de l'appel.
    pub gen: u64,
    pub form_id: String,
    pub tool_use_id: Option<String>,
    pub thread: ThreadId,
    pub since: u64,
}

impl WaitingCall {
    pub fn call_ref(&self) -> CallRef {
        CallRef {
            gen: self.gen,
            rpc_id: self.rpc_id.clone(),
        }
    }
}

/// Messages à remettre (texte joint par des sauts de ligne), à confirmer
/// par [`Forms::delivered`] une fois l'écriture faite.
#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    pub form_id: String,
    pub text: String,
    pub mids: Vec<String>,
}

/// Issue d'un `formulaire_attendre`.
#[derive(Debug, Clone, PartialEq)]
pub enum WaitOutcome {
    /// Messages à remettre dans la réponse.
    Ready(Delivery),
    /// Fil principal, rien en file : [`NOTHING_YET`].
    Nothing,
    /// Sous-agent, rien en file : l'appel attend.
    Pending,
}

/// Issue d'une `notifications/cancelled`.
#[derive(Debug, Clone, PartialEq)]
pub enum CancelOutcome {
    /// Appel en attente retiré.
    Cancelled(WaitingCall),
    /// Appel déjà répondu : ses messages repassent en file.
    Requeued { form_id: String, mids: Vec<String> },
    /// Appel inconnu (fil principal, ou déjà oublié).
    Unknown,
}

/// Messages pour le fil principal, à envoyer en **un** message utilisateur,
/// puis à confirmer par [`Forms::main_delivered`].
#[derive(Debug, Clone, PartialEq)]
pub struct MainBatch {
    pub text: String,
    pub per_form: PerForm,
}

/// Effet d'un `formulaire_modifier`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FormChange {
    pub form_id: String,
    pub titre: Option<String>,
    pub questions: Vec<FormQuestion>,
    pub removed: Vec<String>,
    pub acks: Vec<FormAck>,
    pub notes: Vec<FormNote>,
}

/// Réponse retenue pour une question (version, résumé, clés).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Stored {
    version: u32,
    /// Résumé (`resume` du moteur du skill), pour « au lieu de : … ».
    resume: String,
    /// Clés qui satisfont une condition `si` (`[]` pour « décide »).
    cles: Vec<String>,
    valeur: Option<f64>,
}

/// Appel répondu, gardé pour une annulation lue après la réponse.
#[derive(Debug, Clone, PartialEq)]
struct AnsweredCall {
    call: CallRef,
    form_id: String,
    mids: Vec<String>,
}

/// Un formulaire et son état.
#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    pub view: FormView,
    answers: HashMap<String, Stored>,
    pub messages: Vec<FormMessageView>,
    pub acks: Vec<FormAck>,
    pub notes: Vec<FormNote>,
    /// `[FIN]` envoyé (la synthèse reste modifiable).
    pub finished: bool,
    /// Sous-agent qui l'a ouvert, terminé (mention pour le fil principal) :
    /// ses messages partent au fil principal.
    pub orphan_of: Option<String>,
    /// Relu à la reprise : ouvert par un processus précédent, plus de
    /// réponse possible.
    pub interrupted: bool,
    /// Conversation (`session_id` du CLI) où il a été ouvert ; `None` tant
    /// que `system/init` n'est pas lu (fixé à l'écriture).
    pub cli_session: Option<String>,
    /// `form_resend` demandé : ses réponses partent au fil principal au
    /// prochain repos.
    resend: bool,
    /// Taille des questions sérialisées.
    q_bytes: usize,
    /// Dernière réponse acceptée (réponse, heure) : une réponse identique
    /// dans [`SAME_ANSWER_WITHIN_MS`] n'est pas comptée deux fois.
    last_answer: Option<(FormAnswer, u64)>,
}

/// Une réponse retenue, telle qu'écrite sur disque.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredRecord {
    pub q: String,
    #[serde(flatten)]
    stored: Stored,
}

/// Un formulaire tel qu'écrit sur disque (un fichier JSON par formulaire,
/// `sessions::forms_store`) et relu à la reprise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormRecord {
    /// [`RECORD_FORMAT`].
    pub format: u32,
    /// `session_id` du CLI (dossier du fichier).
    pub cli_session: String,
    /// Heure de l'écriture (ms).
    pub saved_at: u64,
    pub form: FormView,
    pub answers: Vec<StoredRecord>,
    pub messages: Vec<FormMessageView>,
    pub acks: Vec<FormAck>,
    pub notes: Vec<FormNote>,
    pub finished: bool,
    #[serde(default)]
    pub orphan_of: Option<String>,
    #[serde(default)]
    pub interrupted: bool,
}

impl Form {
    fn question(&self, id: &str) -> Option<&FormQuestion> {
        self.view.questions.iter().find(|q| q.id == id)
    }

    /// Réponse valable pour la version courante (`valide` du moteur).
    fn valid(&self, q: &FormQuestion) -> Option<&Stored> {
        self.answers.get(&q.id).filter(|s| s.version == q.version)
    }

    /// Question affichée compte tenu des conditions `si` (`actif` du moteur).
    fn active(&self, q: &FormQuestion, seen: &mut Vec<String>) -> bool {
        let Some(si) = &q.si else { return true };
        let Some(src) = self.question(&si.q) else {
            return false;
        };
        if seen.contains(&src.id) {
            return false;
        }
        seen.push(q.id.clone());
        if !self.active(src, seen) {
            return false;
        }
        let Some(r) = self.valid(src) else {
            return false;
        };
        if si.min.is_some() || si.max.is_some() {
            let v = r.valeur.unwrap_or(f64::NAN);
            return si.min.is_none_or(|m| v >= m) && si.max.is_none_or(|m| v <= m);
        }
        si.cle.iter().any(|c| r.cles.contains(c))
    }

    /// (questions tranchées, questions affichées), pour `[FIN]`.
    pub fn progress(&self) -> (usize, usize) {
        let active: Vec<&FormQuestion> = self
            .view
            .questions
            .iter()
            .filter(|q| self.active(q, &mut Vec::new()))
            .collect();
        let done = active.iter().filter(|q| self.valid(q).is_some()).count();
        (done, active.len())
    }

    /// Messages en file (non remis) : (texte joint, `mid`), sans les marquer.
    fn pending(&self) -> Option<(String, Vec<String>)> {
        let (texts, mids): (Vec<&str>, Vec<String>) = self
            .messages
            .iter()
            .filter(|m| !m.delivered)
            .map(|m| (m.text.as_str(), m.mid.clone()))
            .unzip();
        (!mids.is_empty()).then(|| (texts.join("\n"), mids))
    }

    fn mark(&mut self, mids: &[String], delivered: bool) -> Vec<String> {
        let mut changed = Vec::new();
        for m in self.messages.iter_mut().filter(|m| mids.contains(&m.mid)) {
            if m.delivered != delivered {
                m.delivered = delivered;
                changed.push(m.mid.clone());
            }
        }
        changed
    }

    /// Mémoire tenue : questions, messages, accusés, notes.
    pub fn bytes(&self) -> usize {
        self.q_bytes
            + self.messages.iter().map(|m| m.text.len()).sum::<usize>()
            + self
                .acks
                .iter()
                .map(|a| a.mid.len() + a.texte.as_ref().map_or(0, String::len))
                .sum::<usize>()
            + self.notes.iter().map(|n| n.texte.len()).sum::<usize>()
    }

    /// En-tête du formulaire dans un message au fil principal.
    fn header(&self) -> String {
        match &self.orphan_of {
            Some(agent) => format!(
                "Formulaire {} « {} », ouvert par le sous-agent {agent} (terminé) :",
                self.view.id, self.view.titre
            ),
            None => format!("Formulaire {} « {} » :", self.view.id, self.view.titre),
        }
    }

    /// Ses messages vont au fil principal (ouvert par lui, ou sous-agent
    /// terminé ; pas un formulaire interrompu, sauf `form_resend`).
    fn for_main(&self) -> bool {
        !self.interrupted && (self.view.thread == ThreadId::main() || self.orphan_of.is_some())
    }

    /// État complet pour le disque.
    pub fn record(&self, cli_session: &str, saved_at: u64) -> FormRecord {
        let mut answers: Vec<StoredRecord> = self
            .answers
            .iter()
            .map(|(q, s)| StoredRecord {
                q: q.clone(),
                stored: s.clone(),
            })
            .collect();
        answers.sort_by(|a, b| a.q.cmp(&b.q));
        FormRecord {
            format: RECORD_FORMAT,
            cli_session: cli_session.to_string(),
            saved_at,
            form: self.view.clone(),
            answers,
            messages: self.messages.clone(),
            acks: self.acks.clone(),
            notes: self.notes.clone(),
            finished: self.finished,
            orphan_of: self.orphan_of.clone(),
            interrupted: self.interrupted,
        }
    }
}

/// Outils de l'agent sur un formulaire interrompu : refusés.
fn refuse_interrupted(f: &Form) -> Result<(), String> {
    if f.interrupted {
        return Err(format!(
            "formulaire {} interrompu (ouvert avant la reprise de la session) : en ouvrir un nouveau",
            f.view.id
        ));
    }
    Ok(())
}

/// Numéro de `f12` ou `m7` (`prefix` compris) ; 0 sinon.
fn number_of(id: &str, prefix: char) -> u64 {
    id.strip_prefix(prefix)
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// Formulaires d'une session.
#[derive(Debug, Default)]
pub struct Forms {
    /// Serveur déclaré dans `initialize` (pas pour la session d'amélioration).
    enabled: bool,
    forms: Vec<Form>,
    next_form: u64,
    next_mid: u64,
    /// `tool_use` des outils du serveur -> fil (`main` ou l'appel `Agent`).
    tool_threads: VecDeque<(String, ThreadId)>,
    waits: Vec<WaitingCall>,
    /// Génération de la poignée de main MCP (`initialize` reçus).
    gen: u64,
    /// Derniers appels répondus (annulation tardive).
    answered: VecDeque<AnsweredCall>,
    /// Formulaires changés depuis la dernière écriture sur disque.
    dirty: BTreeSet<String>,
}

impl Forms {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn all(&self) -> &[Form] {
        &self.forms
    }

    pub fn get(&self, id: &str) -> Option<&Form> {
        self.forms.iter().find(|f| f.view.id == id)
    }

    /// Formulaire `id`, à modifier : noté pour l'écriture sur disque.
    fn get_mut(&mut self, id: &str) -> Result<&mut Form, String> {
        let f = self
            .forms
            .iter_mut()
            .find(|f| f.view.id == id)
            .ok_or_else(|| format!("formulaire inconnu : {id}"))?;
        self.dirty.insert(id.to_string());
        Ok(f)
    }

    /// Formulaires changés depuis le dernier appel (écriture sur disque).
    pub fn take_dirty(&mut self) -> Vec<String> {
        std::mem::take(&mut self.dirty).into_iter().collect()
    }

    /// Remet `ids` à écrire (écriture impossible pour l'instant).
    pub fn keep_dirty(&mut self, ids: Vec<String>) {
        self.dirty.extend(ids);
    }

    /// Fixe la conversation des formulaires qui n'en ont pas encore
    /// (ouverts avant la lecture de `system/init`).
    pub fn set_cli_session(&mut self, cli_session: &str) {
        for f in self.forms.iter_mut().filter(|f| f.cli_session.is_none()) {
            f.cli_session = Some(cli_session.to_string());
        }
    }

    /// Reprise (`--resume`) : formulaires d'un processus précédent, relus
    /// sur disque, ajoutés **interrompus** (ids déjà connus ignorés). Les
    /// numéros `f…` et `m…` continuent après les leurs. Rend ceux ajoutés.
    ///
    /// Les formulaires interrompus ne comptent ni dans [`MAX_OPEN_FORMS`]
    /// ni dans [`MAX_TOTAL_BYTES`] (ils ne peuvent plus changer, sauf un
    /// renvoi) ; seuls les plus récents sont relus, [`MAX_RESTORED_FORMS`]
    /// et [`MAX_RESTORED_BYTES`] au plus (les autres restent sur disque).
    pub fn restore(&mut self, records: Vec<FormRecord>) -> Vec<&Form> {
        let mut records: Vec<FormRecord> = records
            .into_iter()
            .filter(|r| r.format == RECORD_FORMAT)
            .collect();
        // Numérotation après **tous** les formulaires relus, même ceux
        // écartés : un nouveau `f…` n'écrase jamais un fichier existant.
        for r in &records {
            self.next_form = self.next_form.max(number_of(&r.form.id, 'f'));
            for m in &r.messages {
                self.next_mid = self.next_mid.max(number_of(&m.mid, 'm'));
            }
        }
        records.sort_by_key(|r| std::cmp::Reverse(number_of(&r.form.id, 'f')));
        let mut kept_bytes: usize = self
            .forms
            .iter()
            .filter(|f| f.interrupted)
            .map(Form::bytes)
            .sum();
        let mut kept = self.forms.iter().filter(|f| f.interrupted).count();
        let mut added = Vec::new();
        for r in records {
            if self.get(&r.form.id).is_some() {
                continue;
            }
            let q_bytes = r
                .form
                .questions
                .iter()
                .map(|q| serde_json::to_string(q).map_or(0, |s| s.len()))
                .sum();
            let form = Form {
                view: r.form,
                answers: r.answers.into_iter().map(|a| (a.q, a.stored)).collect(),
                messages: r.messages,
                acks: r.acks,
                notes: r.notes,
                finished: r.finished,
                orphan_of: r.orphan_of,
                interrupted: true,
                cli_session: Some(r.cli_session),
                resend: false,
                q_bytes,
                last_answer: None,
            };
            let size = form.bytes();
            if kept >= MAX_RESTORED_FORMS || kept_bytes + size > MAX_RESTORED_BYTES {
                tracing::info!(
                    form = %form.view.id,
                    "formulaire interrompu non relu : plafond des formulaires relus atteint"
                );
                continue;
            }
            kept += 1;
            kept_bytes += size;
            added.push(form.view.id.clone());
            self.forms.push(form);
        }
        self.forms.sort_by_key(|f| number_of(&f.view.id, 'f'));
        self.forms
            .iter()
            .filter(|f| added.contains(&f.view.id))
            .collect()
    }

    /// `form_resend` : les réponses d'un formulaire **interrompu** partiront
    /// au fil principal au prochain repos ([`Forms::take_for_main`]).
    pub fn resend(&mut self, form_id: &str) -> Result<(), String> {
        let f = self.get_mut(form_id)?;
        if !f.interrupted {
            return Err(format!(
                "formulaire {form_id} en cours : ses réponses partent déjà à l'agent"
            ));
        }
        if f.messages.is_empty() {
            return Err(format!("formulaire {form_id} : aucune réponse à renvoyer"));
        }
        f.resend = true;
        Ok(())
    }

    /// Session exposée sur mobile : appels qui attendent depuis `after_ms`
    /// ou plus (retirés), pour leur rendre « pas devant l'app ».
    pub fn take_away(&mut self, now: u64, after_ms: u64) -> Vec<WaitingCall> {
        let (gone, kept) = std::mem::take(&mut self.waits)
            .into_iter()
            .partition(|w| now.saturating_sub(w.since) >= after_ms);
        self.waits = kept;
        gone
    }

    /// Mémoire des formulaires, hors formulaires interrompus (plafonnés à
    /// la reprise, [`MAX_RESTORED_BYTES`]).
    pub fn total_bytes(&self) -> usize {
        self.forms
            .iter()
            .filter(|f| !f.interrupted)
            .map(Form::bytes)
            .sum()
    }

    fn check_room(&self, add: usize, minus: usize) -> Result<(), String> {
        let total = self.total_bytes().saturating_sub(minus) + add;
        if total > MAX_TOTAL_BYTES {
            return Err(format!(
                "mémoire des formulaires de la session dépassée ({} Mo au plus)",
                MAX_TOTAL_BYTES / (1024 * 1024)
            ));
        }
        Ok(())
    }

    /// Appels `formulaire_attendre` en attente : un formulaire en attente
    /// compte comme une question pour le repos (repli de mise à jour,
    /// décision 27 choix 10) ; délai « pas devant l'app » (choix 6).
    pub fn waiting(&self) -> &[WaitingCall] {
        &self.waits
    }

    /// Génération de la poignée de main MCP en cours.
    pub fn gen(&self) -> u64 {
        self.gen
    }

    /// `initialize` MCP reçu : nouvelle génération (les ids JSON-RPC
    /// repartent de zéro). Les appels de la génération précédente ne
    /// recevront plus de réponse : rendus, abandonnés.
    pub fn mcp_initialized(&mut self) -> Vec<WaitingCall> {
        self.gen += 1;
        self.answered.clear();
        std::mem::take(&mut self.waits)
    }

    /// Un `tool_use` d'un outil du serveur, lu sur stdout : son fil.
    pub fn note_tool_use(&mut self, tool_use_id: &str, thread: &ThreadId) {
        if self.tool_threads.iter().any(|(id, _)| id == tool_use_id) {
            return;
        }
        if self.tool_threads.len() == KEEP_TOOL_THREADS {
            self.tool_threads.pop_front();
        }
        self.tool_threads
            .push_back((tool_use_id.to_string(), thread.clone()));
    }

    /// Fil de l'appel `tool_use_id` ; `None` si son `tool_use` n'a pas été vu.
    pub fn thread_of(&self, tool_use_id: Option<&str>) -> Option<ThreadId> {
        let id = tool_use_id?;
        self.tool_threads
            .iter()
            .find(|(t, _)| t == id)
            .map(|(_, th)| th.clone())
    }

    /// `formulaire_ouvrir`.
    pub fn open(
        &mut self,
        args: &Value,
        thread: ThreadId,
        tool_use_id: Option<String>,
        now: u64,
    ) -> Result<FormView, String> {
        let titre = text_arg(args, "titre")?.ok_or("titre manquant")?;
        let questions = match args.get("questions") {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => parse_questions(v)?,
        };
        let q_bytes = check_form(&questions)?;
        // Les formulaires interrompus (reprise) ne deviennent jamais
        // `finished` : ils ne comptent pas.
        let open = self
            .forms
            .iter()
            .filter(|f| !f.finished && !f.interrupted)
            .count();
        if open >= MAX_OPEN_FORMS {
            return Err(format!(
                "{open} formulaires ouverts dans la session, {MAX_OPEN_FORMS} au plus : terminer ([FIN]) ou réutiliser un formulaire ouvert"
            ));
        }
        self.check_room(q_bytes + titre.len(), 0)?;
        self.next_form += 1;
        let view = FormView {
            id: format!("f{}", self.next_form),
            titre,
            thread,
            tool_use_id,
            opened_at: now,
            questions,
        };
        self.forms.push(Form {
            view: view.clone(),
            answers: HashMap::new(),
            messages: Vec::new(),
            acks: Vec::new(),
            notes: Vec::new(),
            finished: false,
            orphan_of: None,
            interrupted: false,
            cli_session: None,
            resend: false,
            q_bytes,
            last_answer: None,
        });
        self.dirty.insert(view.id.clone());
        Ok(view)
    }

    /// `formulaire_modifier` : tout ou rien (rien n'est changé en cas
    /// d'erreur).
    pub fn modify(&mut self, args: &Value) -> Result<FormChange, String> {
        let id = text_arg(args, "id")?.ok_or("id manquant")?;
        let titre = text_arg(args, "titre")?;
        let upserts = match args.get("questions") {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => parse_questions(v)?,
        };
        let removed = string_list(args, "supprimer")?;
        let acks: Vec<FormAck> = parse_list(args, "accuses")?;
        let notes: Vec<FormNote> = parse_list(args, "notes")?;
        let form = self
            .forms
            .iter()
            .find(|f| f.view.id == id)
            .ok_or_else(|| format!("formulaire inconnu : {id}"))?;
        refuse_interrupted(form)?;
        for a in &acks {
            if !form.messages.iter().any(|m| m.mid == a.mid) {
                return Err(format!("accusé : message inconnu {}", a.mid));
            }
        }
        for n in &notes {
            if n.texte.trim().is_empty() {
                return Err("note vide".into());
            }
        }
        if form.notes.len() + notes.len() > MAX_NOTES {
            return Err(format!("{MAX_NOTES} notes au plus par formulaire"));
        }
        let new_acks = acks
            .iter()
            .filter(|a| !form.acks.iter().any(|x| x.mid == a.mid))
            .count();
        if form.acks.len() + new_acks > MAX_ACKS {
            return Err(format!("{MAX_ACKS} accusés au plus par formulaire"));
        }
        let mut questions = form.view.questions.clone();
        let mut seen = Vec::new();
        for q in &upserts {
            if seen.contains(&q.id) {
                return Err(format!("question {} : id en double", q.id));
            }
            seen.push(q.id.clone());
            if removed.contains(&q.id) {
                return Err(format!(
                    "question {} : à la fois remplacée (questions) et supprimée (supprimer)",
                    q.id
                ));
            }
            match questions.iter_mut().find(|x| x.id == q.id) {
                Some(old) => {
                    if q.version < old.version {
                        return Err(format!(
                            "question {} : version {} inférieure à la version en cours {}",
                            q.id, q.version, old.version
                        ));
                    }
                    // Question déjà répondue changée sans nouvelle version :
                    // l'ancienne réponse passerait pour valable (skill, « À
                    // ne pas faire »).
                    let answered = form.answers.get(&q.id).map(|s| s.version);
                    let changed = old.options != q.options
                        || old.kind != q.kind
                        || old.echelle != q.echelle
                        || old.min != q.min
                        || old.max != q.max;
                    if answered == Some(q.version) && changed {
                        return Err(format!(
                            "question {} : déjà répondue en version {} ; incrémenter version pour changer ses options, son type, son échelle ou ses bornes",
                            q.id, q.version
                        ));
                    }
                    *old = q.clone();
                }
                None => questions.push(q.clone()),
            }
        }
        for r in &removed {
            if !questions.iter().any(|q| &q.id == r) {
                return Err(format!("supprimer : question inconnue {r}"));
            }
        }
        questions.retain(|q| !removed.contains(&q.id));
        let q_bytes = check_form(&questions)?;
        let added: usize = acks
            .iter()
            .map(|a| a.mid.len() + a.texte.as_ref().map_or(0, String::len))
            .sum::<usize>()
            + notes.iter().map(|n| n.texte.len()).sum::<usize>();
        self.check_room(q_bytes + added, form.q_bytes)?;
        let form = self.get_mut(&id)?;
        form.view.questions = questions;
        form.q_bytes = q_bytes;
        if let Some(t) = &titre {
            form.view.titre = t.clone();
        }
        for r in &removed {
            form.answers.remove(r);
        }
        for a in &acks {
            match form.acks.iter_mut().find(|x| x.mid == a.mid) {
                Some(x) => *x = a.clone(),
                None => form.acks.push(a.clone()),
            }
        }
        form.notes.extend(notes.iter().cloned());
        Ok(FormChange {
            form_id: id,
            titre,
            questions: upserts,
            removed,
            acks,
            notes,
        })
    }

    /// `formulaire_attendre`. Rend les messages en file (à confirmer par
    /// [`Forms::delivered`]) ; sinon le fil principal reçoit
    /// [`WaitOutcome::Nothing`] et un sous-agent attend
    /// ([`WaitOutcome::Pending`], appel gardé).
    pub fn wait(&mut self, args: &Value, call: WaitingCall) -> Result<WaitOutcome, String> {
        let id = text_arg(args, "id")?.ok_or("id manquant")?;
        let form = self
            .get(&id)
            .ok_or_else(|| format!("formulaire inconnu : {id}"))?;
        refuse_interrupted(form)?;
        if let Some((text, mids)) = form.pending() {
            return Ok(WaitOutcome::Ready(Delivery {
                form_id: id,
                text,
                mids,
            }));
        }
        if call.thread == ThreadId::main() {
            return Ok(WaitOutcome::Nothing);
        }
        self.waits.push(WaitingCall {
            form_id: id,
            ..call
        });
        Ok(WaitOutcome::Pending)
    }

    /// Réponse de l'utilisateur : message ajouté à la file du formulaire.
    /// `Ok(None)` : réponse strictement identique à la précédente du même
    /// formulaire, reçue dans [`SAME_ANSWER_WITHIN_MS`] (commande relancée
    /// après un envoi incertain) : déjà comptée, rien n'est ajouté.
    pub fn answer(
        &mut self,
        form_id: &str,
        answer: &FormAnswer,
        now: u64,
    ) -> Result<Option<FormMessageView>, String> {
        let form = self
            .forms
            .iter()
            .find(|f| f.view.id == form_id)
            .ok_or_else(|| format!("formulaire inconnu : {form_id}"))?;
        if form.interrupted {
            return Err(format!(
                "formulaire {form_id} interrompu (session précédente) : plus de réponse ; renvoyer ses réponses au fil principal (form_resend)"
            ));
        }
        if let Some(t) = free_text(answer) {
            if t.len() > MAX_FREE_TEXT {
                return Err(format!(
                    "texte libre de {} Ko : {} Ko au plus",
                    t.len().div_ceil(1024),
                    MAX_FREE_TEXT / 1024
                ));
            }
        }
        if let Some((last, at)) = &form.last_answer {
            if last == answer && now.saturating_sub(*at) <= SAME_ANSWER_WITHIN_MS {
                return Ok(None);
            }
        }
        let built = build_message(form, answer)?;
        if form.messages.len() >= MAX_MESSAGES {
            return Err(format!("{MAX_MESSAGES} messages au plus par formulaire"));
        }
        self.check_room(built.text.len() + 16, 0)?;
        let mid = format!("m{}", self.next_mid + 1);
        self.next_mid += 1;
        // L'utilisateur est là : le délai « pas devant l'app » repart pour
        // les appels qui attendent sur ce formulaire (choix 6).
        for w in self.waits.iter_mut().filter(|w| w.form_id == form_id) {
            w.since = now;
        }
        let form = self.get_mut(form_id)?;
        form.last_answer = Some((answer.clone(), now));
        if let Some((qid, stored)) = built.store {
            form.answers.insert(qid, stored);
        }
        if matches!(answer, FormAnswer::Fin { .. }) {
            form.finished = true;
        }
        let msg = FormMessageView {
            mid: mid.clone(),
            q: built.q,
            tag: built.tag,
            text: format!("{} ·m:{mid}", built.text),
            at: now,
            delivered: false,
        };
        form.messages.push(msg.clone());
        Ok(Some(msg))
    }

    /// Après une réponse : le plus ancien appel en attente sur ce formulaire
    /// (retiré), avec les messages à lui remettre (à confirmer par
    /// [`Forms::delivered`]).
    pub fn resolve_wait(&mut self, form_id: &str) -> Option<(WaitingCall, Delivery)> {
        let pos = self.waits.iter().position(|w| w.form_id == form_id)?;
        let (text, mids) = self.get(form_id)?.pending()?;
        Some((
            self.waits.remove(pos),
            Delivery {
                form_id: form_id.to_string(),
                text,
                mids,
            },
        ))
    }

    /// Remise écrite : messages marqués remis ; l'appel répondu est gardé
    /// pour une annulation lue après coup. Rend les `mid` qui viennent de
    /// passer « remis ».
    pub fn delivered(
        &mut self,
        form_id: &str,
        mids: &[String],
        call: Option<CallRef>,
    ) -> Vec<String> {
        let Ok(form) = self.get_mut(form_id) else {
            return Vec::new();
        };
        let changed = form.mark(mids, true);
        if let Some(call) = call {
            if self.answered.len() == KEEP_ANSWERED_CALLS {
                self.answered.pop_front();
            }
            self.answered.push_back(AnsweredCall {
                call,
                form_id: form_id.to_string(),
                mids: changed.clone(),
            });
        }
        changed
    }

    /// `notifications/cancelled` : retire l'appel d'id JSON-RPC `rpc_id` de
    /// la génération en cours ; s'il était déjà répondu, ses messages
    /// repassent en file (la réponse a été jetée par le CLI).
    pub fn cancel(&mut self, rpc_id: &Value) -> CancelOutcome {
        let gen = self.gen;
        if let Some(pos) = self
            .waits
            .iter()
            .position(|w| w.gen == gen && &w.rpc_id == rpc_id)
        {
            return CancelOutcome::Cancelled(self.waits.remove(pos));
        }
        let Some(pos) = self
            .answered
            .iter()
            .position(|a| a.call.gen == gen && &a.call.rpc_id == rpc_id)
        else {
            return CancelOutcome::Unknown;
        };
        let a = self.answered.remove(pos).expect("position valide");
        let mids = match self.get_mut(&a.form_id) {
            Ok(f) => f.mark(&a.mids, false),
            Err(_) => Vec::new(),
        };
        if mids.is_empty() {
            return CancelOutcome::Unknown;
        }
        CancelOutcome::Requeued {
            form_id: a.form_id,
            mids,
        }
    }

    /// Fin d'un agent : ses appels en attente sont abandonnés, et ses
    /// formulaires n'ont plus de destinataire : leurs messages iront au fil
    /// principal, avec `mention` (type et description de l'agent).
    pub fn abandon_thread(&mut self, thread: &ThreadId, mention: &str) -> Vec<WaitingCall> {
        let (gone, kept) = std::mem::take(&mut self.waits)
            .into_iter()
            .partition(|w| &w.thread == thread);
        self.waits = kept;
        if thread != &ThreadId::main() {
            for f in self
                .forms
                .iter_mut()
                .filter(|f| &f.view.thread == thread && f.orphan_of.is_none())
            {
                f.orphan_of = Some(mention.to_string());
                self.dirty.insert(f.view.id.clone());
            }
        }
        gone
    }

    /// Fin du processus : tous les appels en attente sont abandonnés.
    pub fn abandon_all(&mut self) -> Vec<WaitingCall> {
        self.tool_threads.clear();
        self.answered.clear();
        std::mem::take(&mut self.waits)
    }

    /// Messages en file pour le fil principal : formulaires ouverts par lui
    /// et formulaires d'un sous-agent terminé (avec la mention de l'agent),
    /// un en-tête par formulaire, à envoyer **en un seul message
    /// utilisateur** au repos. Rien n'est marqué : [`Forms::main_delivered`]
    /// après l'envoi. `None` si rien n'attend.
    pub fn take_for_main(&self) -> Option<MainBatch> {
        let mut texts = Vec::new();
        let mut per_form = Vec::new();
        for f in &self.forms {
            // `form_resend` : ses réponses non remises s'il y en a ; sinon
            // toutes, signalées comme déjà reçues.
            if f.resend {
                let undelivered: Vec<&FormMessageView> =
                    f.messages.iter().filter(|m| !m.delivered).collect();
                let (sent, what) = if undelivered.is_empty() {
                    (
                        f.messages.iter().collect::<Vec<_>>(),
                        "réponses déjà reçues, renvoyées à la demande de l'utilisateur",
                    )
                } else {
                    (undelivered, "réponses non reçues, renvoyées")
                };
                let lines: Vec<&str> = sent.iter().map(|m| m.text.as_str()).collect();
                texts.push(format!(
                    "Formulaire {} « {} » (interrompu : session précédente), {what} :\n{}",
                    f.view.id,
                    f.view.titre,
                    lines.join("\n")
                ));
                per_form.push((
                    f.view.id.clone(),
                    sent.iter().map(|m| m.mid.clone()).collect(),
                ));
                continue;
            }
            if !f.for_main() {
                continue;
            }
            // Un appel en attente sur ce formulaire prend ses messages.
            if self.waits.iter().any(|w| w.form_id == f.view.id) {
                continue;
            }
            if let Some((text, mids)) = f.pending() {
                texts.push(format!("{}\n{text}", f.header()));
                per_form.push((f.view.id.clone(), mids));
            }
        }
        (!per_form.is_empty()).then(|| MainBatch {
            text: texts.join("\n\n"),
            per_form,
        })
    }

    /// Des messages attendent le fil principal (même test que
    /// [`Forms::take_for_main`], sans construire le texte) : la session
    /// n'est pas au repos tant qu'ils ne sont pas partis.
    pub fn has_for_main(&self) -> bool {
        self.forms.iter().any(|f| {
            if f.resend {
                return !f.messages.is_empty();
            }
            f.for_main()
                && !self.waits.iter().any(|w| w.form_id == f.view.id)
                && f.messages.iter().any(|m| !m.delivered)
        })
    }

    /// `system/init` d'une autre conversation que celle reprise (le CLI
    /// aurait changé d'id) : tous les formulaires de ce processus, relus
    /// compris, passent dans la nouvelle conversation (réécrits dans son
    /// dossier, pour une reprise suivante). Rend le nombre déplacé.
    pub fn move_to_session(&mut self, cli_session: &str) -> usize {
        let mut n = 0;
        for f in self
            .forms
            .iter_mut()
            .filter(|f| f.cli_session.as_deref() != Some(cli_session))
        {
            f.cli_session = Some(cli_session.to_string());
            self.dirty.insert(f.view.id.clone());
            n += 1;
        }
        n
    }

    /// Message du fil principal envoyé : ses messages sont marqués remis.
    /// Rend, par formulaire, les `mid` qui viennent de passer « remis ».
    pub fn main_delivered(&mut self, per_form: &PerForm) -> PerForm {
        let mut out = Vec::new();
        for (id, mids) in per_form {
            let resent = match self.get_mut(id) {
                Ok(f) => std::mem::replace(&mut f.resend, false),
                Err(_) => false,
            };
            let changed = self.delivered(id, mids, None);
            // Renvoi : tous ses messages sont partis, même déjà remis.
            if resent {
                out.push((id.clone(), mids.clone()));
            } else if !changed.is_empty() {
                out.push((id.clone(), changed));
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Messages (format du moteur du skill : `enregistrer`, `message`, `resume`)

struct Built {
    q: Option<String>,
    tag: String,
    text: String,
    store: Option<(String, Stored)>,
}

/// Texte libre d'une réponse (`note`, `detail`, `texte`, `remarque`).
fn free_text(a: &FormAnswer) -> Option<&str> {
    match a {
        FormAnswer::Choix { note, .. }
        | FormAnswer::Multiple { note, .. }
        | FormAnswer::Classement { note, .. }
        | FormAnswer::Echelle { note, .. } => note.as_deref(),
        FormAnswer::Combinaison { detail, .. } => detail.as_deref(),
        FormAnswer::Aucune { texte, .. }
        | FormAnswer::Demande { texte, .. }
        | FormAnswer::Note { texte, .. } => Some(texte),
        FormAnswer::Fin { remarque } => remarque.as_deref(),
        FormAnswer::Decide { .. } => None,
    }
}

fn clean(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn option_title<'a>(q: &'a FormQuestion, cle: &str) -> Result<&'a str, String> {
    q.options
        .iter()
        .find(|o| o.cle == cle)
        .map(|o| o.titre.as_str())
        .ok_or_else(|| format!("question {} : option inconnue {cle}", q.id))
}

fn listed(q: &FormQuestion, cles: &[String], sep: &str) -> Result<String, String> {
    let parts: Result<Vec<String>, String> = cles
        .iter()
        .map(|c| option_title(q, c).map(|t| format!("{c} ({t})")))
        .collect();
    Ok(parts?.join(sep))
}

fn distinct(cles: &[String]) -> bool {
    cles.iter().enumerate().all(|(i, c)| !cles[..i].contains(c))
}

fn fmt_num(v: f64) -> String {
    // Comme `${v}` en JavaScript pour les valeurs d'un curseur.
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn expect_kind(q: &FormQuestion, k: FormQuestionKind) -> Result<(), String> {
    if q.kind == k {
        Ok(())
    } else {
        Err(format!(
            "question {} : réponse de type {k:?} pour une question {:?}",
            q.id, q.kind
        ))
    }
}

fn build_message(form: &Form, answer: &FormAnswer) -> Result<Built, String> {
    let qref = |id: &str| {
        form.question(id)
            .ok_or_else(|| format!("question inconnue : {id}"))
    };
    // Version vue par l'utilisateur : une réponse faite sur l'ancienne
    // version ne passe jamais pour une réponse à la nouvelle.
    if let Some((id, version)) = answer.target() {
        let q = qref(id)?;
        if version != q.version {
            return Err(format!(
                "question {id} modifiée par l'agent (version {} ; réponse faite sur la version {version}) : réponse à redonner",
                q.version
            ));
        }
        if !form.active(q, &mut Vec::new()) {
            return Err(format!(
                "question {id} masquée (condition si non remplie) : pas de réponse possible"
            ));
        }
    }
    let vtag = |q: &FormQuestion| {
        if q.version > 1 {
            format!(" (v{})", q.version)
        } else {
            String::new()
        }
    };
    // Réponse (CHOIX, COMBINAISON, DÉCIDE) : `-MODIFIÉ` si une réponse
    // valable existait.
    let reply = |q: &FormQuestion,
                 tag: &str,
                 tete: String,
                 detail: Option<&str>,
                 stored: Stored|
     -> Built {
        let before = form.valid(q).map(|s| s.resume.clone());
        let mut text = format!(
            "[{tag}{}] {}{} : {tete}",
            if before.is_some() { "-MODIFIÉ" } else { "" },
            q.id,
            vtag(q)
        );
        if let Some(b) = before {
            text.push_str(&format!(" (au lieu de : {b})"));
        }
        if let Some(d) = detail {
            text.push_str(&format!(". Détail : {d}"));
        }
        Built {
            q: Some(q.id.clone()),
            tag: tag.to_string(),
            text,
            store: Some((q.id.clone(), stored)),
        }
    };
    // Message sans réponse (AUCUNE, DEMANDE, NOTE).
    let plain = |q: &FormQuestion, tag: &str, texte: &str| -> Result<Built, String> {
        let t = texte.trim();
        if t.is_empty() {
            return Err(format!("question {} : message vide", q.id));
        }
        Ok(Built {
            q: Some(q.id.clone()),
            tag: tag.to_string(),
            text: format!("[{tag}] {}{} : {t}", q.id, vtag(q)),
            store: None,
        })
    };
    let stored =
        |q: &FormQuestion, resume: String, cles: Vec<String>, valeur: Option<f64>| Stored {
            version: q.version,
            resume,
            cles,
            valeur,
        };
    Ok(match answer {
        FormAnswer::Choix { q, cle, note, .. } => {
            let q = qref(q)?;
            expect_kind(q, FormQuestionKind::Unique)?;
            let tete = format!("{cle} ({})", option_title(q, cle)?);
            let s = stored(q, tete.clone(), vec![cle.clone()], None);
            reply(q, "CHOIX", tete, clean(note), s)
        }
        FormAnswer::Multiple { q, cles, note, .. } => {
            let q = qref(q)?;
            expect_kind(q, FormQuestionKind::Multiple)?;
            if !distinct(cles) {
                return Err(format!("question {} : option en double", q.id));
            }
            // `min` vaut 1 par défaut, comme le moteur du skill
            // (`validerMultiple`) ; `min: 0` permet de n'en retenir aucune.
            let n = cles.len() as u32;
            if n < q.min.unwrap_or(1) || q.max.is_some_and(|m| n > m) {
                return Err(format!(
                    "question {} : {n} option(s) retenue(s), hors des bornes",
                    q.id
                ));
            }
            let resume = if cles.is_empty() {
                "aucune".to_string()
            } else {
                listed(q, cles, ", ")?
            };
            let s = stored(q, resume.clone(), cles.clone(), None);
            reply(q, "CHOIX", resume, clean(note), s)
        }
        FormAnswer::Classement { q, ordre, note, .. } => {
            let q = qref(q)?;
            expect_kind(q, FormQuestionKind::Classement)?;
            let complete = ordre.len() == q.options.len()
                && distinct(ordre)
                && q.options.iter().all(|o| ordre.contains(&o.cle));
            if !complete {
                return Err(format!(
                    "question {} : le classement doit ordonner toutes les options",
                    q.id
                ));
            }
            let resume = listed(q, ordre, " > ")?;
            // Une condition `si` sur un classement vise la première place.
            let s = stored(q, resume.clone(), ordre[..1].to_vec(), None);
            reply(q, "CHOIX", format!("classement {resume}"), clean(note), s)
        }
        FormAnswer::Echelle {
            q, valeur, note, ..
        } => {
            let q = qref(q)?;
            expect_kind(q, FormQuestionKind::Echelle)?;
            let e = q.echelle.as_ref().ok_or("échelle sans bornes")?;
            if !valeur.is_finite() || *valeur < e.min || *valeur > e.max {
                return Err(format!("question {} : valeur hors de l'échelle", q.id));
            }
            // Pas du curseur (1 par défaut, comme `step` du moteur), compté
            // à partir de `min`.
            let pas = e.pas.unwrap_or(1.0);
            let k = (*valeur - e.min) / pas;
            if (k - k.round()).abs() > 1e-6 {
                return Err(format!(
                    "question {} : valeur {} non alignée sur le pas {} (à partir de {})",
                    q.id,
                    fmt_num(*valeur),
                    fmt_num(pas),
                    fmt_num(e.min)
                ));
            }
            let resume = match clean(&e.unite) {
                Some(u) => format!("{} {u}", fmt_num(*valeur)),
                None => fmt_num(*valeur),
            };
            let s = stored(q, resume.clone(), vec![], Some(*valeur));
            reply(q, "CHOIX", resume, clean(note), s)
        }
        FormAnswer::Combinaison {
            q, cles, detail, ..
        } => {
            let q = qref(q)?;
            if cles.len() < 2 || !distinct(cles) {
                return Err(format!(
                    "question {} : une combinaison prend au moins deux options distinctes",
                    q.id
                ));
            }
            for c in cles {
                option_title(q, c)?;
            }
            let s = stored(
                q,
                format!("combinaison {}", cles.join(" + ")),
                cles.clone(),
                None,
            );
            reply(q, "COMBINAISON", cles.join(" + "), clean(detail), s)
        }
        FormAnswer::Decide { q, .. } => {
            let q = qref(q)?;
            let s = stored(q, "je laisse Claude décider".into(), vec![], None);
            reply(q, "DÉCIDE", "choisis pour moi".into(), None, s)
        }
        FormAnswer::Aucune { q, texte, .. } => plain(qref(q)?, "AUCUNE", texte)?,
        FormAnswer::Demande { q, texte, .. } => plain(qref(q)?, "DEMANDE", texte)?,
        FormAnswer::Note { q, texte, .. } => plain(qref(q)?, "NOTE", texte)?,
        FormAnswer::Fin { remarque } => {
            let (done, total) = form.progress();
            let mut text = format!("[FIN] {done}/{total} décisions validées");
            if let Some(r) = clean(remarque) {
                text.push_str(&format!(". Remarque finale : {r}"));
            }
            Built {
                q: None,
                tag: "FIN".into(),
                text,
                store: None,
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Validation des entrées des outils

fn text_arg(args: &Value, key: &str) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Err(format!("{key} vide")),
        Some(Value::String(s)) => Ok(Some(s.trim().to_string())),
        Some(_) => Err(format!("{key} : chaîne attendue")),
    }
}

fn string_list(args: &Value, key: &str) -> Result<Vec<String>, String> {
    parse_list(args, key)
}

fn parse_list<T: serde::de::DeserializeOwned>(args: &Value, key: &str) -> Result<Vec<T>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("{key} : {e}")),
    }
}

fn parse_questions(v: &Value) -> Result<Vec<FormQuestion>, String> {
    let Value::Array(items) = v else {
        return Err("questions : tableau attendu".into());
    };
    if items.len() > MAX_QUESTIONS {
        return Err(format!(
            "{} questions : {MAX_QUESTIONS} au plus par formulaire",
            items.len()
        ));
    }
    items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let q: FormQuestion = serde_json::from_value(item.clone()).map_err(|e| {
                let id = item.get("id").and_then(Value::as_str).unwrap_or("?");
                format!("question {} ({id}) : {e}", i + 1)
            })?;
            check_question(&q)?;
            Ok(q)
        })
        .collect()
}

fn check_visual(what: &str, v: &Option<String>) -> Result<(), String> {
    match v {
        Some(s) if s.len() > MAX_VISUAL_BYTES => Err(format!(
            "{what} : visuel de {} octets, {} Ko au plus",
            s.len(),
            MAX_VISUAL_BYTES / 1024
        )),
        _ => Ok(()),
    }
}

/// Une question seule : id, options, échelle, bornes, visuels.
pub fn check_question(q: &FormQuestion) -> Result<(), String> {
    let id = &q.id;
    let id_ok = !id.is_empty()
        && id.chars().count() <= MAX_ID_CHARS
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !id_ok {
        return Err(format!(
            "question « {id} » : id de 1 à {MAX_ID_CHARS} caractères (lettres, chiffres, - _ .)"
        ));
    }
    if q.titre.trim().is_empty() {
        return Err(format!("question {id} : titre vide"));
    }
    if q.version == 0 {
        return Err(format!("question {id} : version commence à 1"));
    }
    if q.options.len() > MAX_OPTIONS {
        return Err(format!(
            "question {id} : {} options, {MAX_OPTIONS} au plus",
            q.options.len()
        ));
    }
    match q.kind {
        FormQuestionKind::Echelle => {
            let e = q
                .echelle
                .as_ref()
                .ok_or_else(|| format!("question {id} : échelle sans `echelle`"))?;
            if !(e.min.is_finite() && e.max.is_finite() && e.min < e.max) {
                return Err(format!("question {id} : échelle avec min < max attendue"));
            }
            if e.pas.is_some_and(|p| !(p.is_finite() && p > 0.0)) {
                return Err(format!("question {id} : pas positif attendu"));
            }
            if e.defaut
                .is_some_and(|d| !(d.is_finite() && d >= e.min && d <= e.max))
            {
                return Err(format!(
                    "question {id} : defaut hors de l'échelle [{}, {}]",
                    fmt_num(e.min),
                    fmt_num(e.max)
                ));
            }
        }
        _ => {
            if q.options.len() < 2 {
                return Err(format!("question {id} : 2 à {MAX_OPTIONS} options"));
            }
        }
    }
    let mut cles: Vec<&str> = Vec::new();
    for o in &q.options {
        let c = o.cle.as_str();
        if c.is_empty() || c.chars().count() > 8 || c.chars().any(char::is_whitespace) {
            return Err(format!("question {id} : clé d'option « {c} » invalide"));
        }
        if cles.contains(&c) {
            return Err(format!("question {id} : clé d'option {c} en double"));
        }
        cles.push(c);
        if o.titre.trim().is_empty() {
            return Err(format!("question {id}, option {c} : titre vide"));
        }
        check_visual(&format!("question {id}, option {c}"), &o.visuel)?;
    }
    if q.kind == FormQuestionKind::Multiple {
        let n = q.options.len() as u32;
        if q.min.is_some_and(|m| m > n)
            || q.max.is_some_and(|m| m == 0 || m > n)
            || matches!((q.min, q.max), (Some(a), Some(b)) if a > b)
        {
            return Err(format!("question {id} : bornes min / max incohérentes"));
        }
    }
    if let Some(si) = &q.si {
        if &si.q == id {
            return Err(format!("question {id} : condition sur elle-même"));
        }
        if si.cle.is_empty() && si.min.is_none() && si.max.is_none() {
            return Err(format!(
                "question {id} : condition si sans cle ni min / max"
            ));
        }
        if [si.min, si.max].iter().flatten().any(|v| !v.is_finite()) {
            return Err(format!(
                "question {id} : condition si : bornes finies attendues"
            ));
        }
    }
    check_visual(&format!("question {id}"), &q.visuel)
}

/// Le formulaire entier : nombre de questions, ids uniques, conditions `si`
/// (question connue, pas de cycle) et taille totale, rendue.
fn check_form(questions: &[FormQuestion]) -> Result<usize, String> {
    if questions.len() > MAX_QUESTIONS {
        return Err(format!(
            "{} questions : {MAX_QUESTIONS} au plus par formulaire",
            questions.len()
        ));
    }
    let find = |id: &str| questions.iter().find(|q| q.id == id);
    for (i, q) in questions.iter().enumerate() {
        if questions[..i].iter().any(|x| x.id == q.id) {
            return Err(format!("question {} : id en double", q.id));
        }
        let mut chain = vec![q.id.as_str()];
        let mut cur = q;
        while let Some(si) = &cur.si {
            let Some(src) = find(&si.q) else {
                return Err(format!(
                    "question {} : condition si sur une question inconnue ({})",
                    cur.id, si.q
                ));
            };
            if chain.contains(&src.id.as_str()) {
                chain.push(&src.id);
                return Err(format!("conditions si en cycle : {}", chain.join(" → ")));
            }
            chain.push(&src.id);
            cur = src;
        }
    }
    let size: usize = questions
        .iter()
        .map(|q| serde_json::to_string(q).map_or(0, |s| s.len()))
        .sum();
    if size > MAX_FORM_BYTES {
        return Err(format!(
            "formulaire de {size} octets, {} Mo au plus",
            MAX_FORM_BYTES / (1024 * 1024)
        ));
    }
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn q_unique(id: &str) -> Value {
        json!({"id": id, "titre": "Style", "options": [
            {"cle": "A", "titre": "Discrète"}, {"cle": "B", "titre": "Colorée"}]})
    }

    fn call(thread: &str, rpc: i64) -> WaitingCall {
        WaitingCall {
            request_id: format!("r{rpc}"),
            rpc_id: json!(rpc),
            gen: 0,
            form_id: String::new(),
            tool_use_id: Some(format!("toolu_{rpc}")),
            thread: ThreadId(thread.into()),
            since: 0,
        }
    }

    fn opened(questions: Value) -> Forms {
        let mut f = Forms::new();
        f.open(
            &json!({"titre": "Essai", "questions": questions}),
            ThreadId::main(),
            None,
            1,
        )
        .unwrap();
        f
    }

    fn texts(f: &Forms) -> Vec<String> {
        f.get("f1")
            .unwrap()
            .messages
            .iter()
            .map(|m| m.text.clone())
            .collect()
    }

    fn ans(x: Value) -> FormAnswer {
        serde_json::from_value(x).unwrap()
    }

    fn choix(q: &str, c: &str) -> FormAnswer {
        FormAnswer::Choix {
            q: q.into(),
            version: 1,
            cle: c.into(),
            note: None,
        }
    }

    fn decide(q: &str) -> FormAnswer {
        FormAnswer::Decide {
            q: q.into(),
            version: 1,
        }
    }

    /// Remise confirmée (écriture faite), comme l'exécutant du réducteur.
    fn confirm(f: &mut Forms, d: &Delivery, call: Option<CallRef>) {
        f.delivered(&d.form_id, &d.mids, call);
    }

    #[test]
    fn messages_follow_the_skill_format() {
        let mut f = opened(json!([
            q_unique("barre"),
            {"id": "fonctions", "type": "multiple", "max": 3, "titre": "F", "options": [
                {"cle": "A", "titre": "Recherche"}, {"cle": "B", "titre": "Export"},
                {"cle": "C", "titre": "Hors ligne"}]},
            {"id": "prio", "type": "classement", "titre": "P", "options": [
                {"cle": "A", "titre": "Vite"}, {"cle": "B", "titre": "Bien"}]},
            {"id": "taille", "type": "echelle", "titre": "T",
             "echelle": {"min": 10, "max": 48, "unite": "px"}},
            {"id": "persistance", "version": 2, "titre": "P", "options": [
                {"cle": "A", "titre": "TOML"}, {"cle": "B", "titre": "SQLite"}]}
        ]));
        let a = |f: &mut Forms, x: Value| f.answer("f1", &ans(x), 5).unwrap();
        a(
            &mut f,
            json!({"mode": "choix", "q": "barre", "version": 1, "cle": "A", "note": "plus sombre"}),
        );
        a(
            &mut f,
            json!({"mode": "choix", "q": "barre", "version": 1, "cle": "B", "note": ""}),
        );
        a(
            &mut f,
            json!({"mode": "multiple", "q": "fonctions", "version": 1, "cles": ["A", "C"]}),
        );
        a(
            &mut f,
            json!({"mode": "classement", "q": "prio", "version": 1, "ordre": ["B", "A"]}),
        );
        a(
            &mut f,
            json!({"mode": "echelle", "q": "taille", "version": 1, "valeur": 36}),
        );
        a(
            &mut f,
            json!({"mode": "combinaison", "q": "persistance", "version": 2, "cles": ["A", "B"],
                   "detail": "A → lisible ; B → requêtes"}),
        );
        a(
            &mut f,
            json!({"mode": "decide", "q": "persistance", "version": 2}),
        );
        a(
            &mut f,
            json!({"mode": "aucune", "q": "barre", "version": 1, "texte": "trop chargé"}),
        );
        a(
            &mut f,
            json!({"mode": "demande", "q": "persistance", "version": 2, "texte": "et JSON ?"}),
        );
        a(
            &mut f,
            json!({"mode": "note", "q": "barre", "version": 1, "texte": "à revoir"}),
        );
        a(&mut f, json!({"mode": "fin", "remarque": "merci"}));
        assert_eq!(
            texts(&f),
            [
                "[CHOIX] barre : A (Discrète). Détail : plus sombre ·m:m1",
                "[CHOIX-MODIFIÉ] barre : B (Colorée) (au lieu de : A (Discrète)) ·m:m2",
                "[CHOIX] fonctions : A (Recherche), C (Hors ligne) ·m:m3",
                "[CHOIX] prio : classement B (Bien) > A (Vite) ·m:m4",
                "[CHOIX] taille : 36 px ·m:m5",
                "[COMBINAISON] persistance (v2) : A + B. Détail : A → lisible ; B → requêtes ·m:m6",
                "[DÉCIDE-MODIFIÉ] persistance (v2) : choisis pour moi (au lieu de : combinaison A + B) ·m:m7",
                "[AUCUNE] barre : trop chargé ·m:m8",
                "[DEMANDE] persistance (v2) : et JSON ? ·m:m9",
                "[NOTE] barre : à revoir ·m:m10",
                "[FIN] 5/5 décisions validées. Remarque finale : merci ·m:m11",
            ]
        );
        assert!(f.get("f1").unwrap().finished);
    }

    #[test]
    fn invalid_answers_are_refused_and_change_nothing() {
        let mut f = opened(json!([q_unique("q1")]));
        for bad in [
            json!({"mode": "choix", "q": "q1", "version": 1, "cle": "Z"}),
            json!({"mode": "choix", "q": "inconnue", "version": 1, "cle": "A"}),
            json!({"mode": "multiple", "q": "q1", "version": 1, "cles": ["A"]}),
            json!({"mode": "combinaison", "q": "q1", "version": 1, "cles": ["A"]}),
            json!({"mode": "demande", "q": "q1", "version": 1, "texte": "  "}),
        ] {
            assert!(f.answer("f1", &ans(bad.clone()), 1).is_err(), "{bad}");
        }
        // Sans version : refusé à la lecture (champ obligatoire).
        assert!(
            serde_json::from_value::<FormAnswer>(json!({"mode": "decide", "q": "q1"})).is_err()
        );
        assert!(f.answer("f9", &decide("q1"), 1).is_err());
        assert!(texts(&f).is_empty());
        // Le compteur de `mid` n'a pas bougé.
        let m = f.answer("f1", &decide("q1"), 1).unwrap().unwrap();
        assert_eq!(m.mid, "m1");
    }

    /// Relecture A, point 1 : une réponse faite sur la v1 n'est jamais
    /// enregistrée comme réponse à la v2.
    #[test]
    fn answer_on_an_older_version_is_refused() {
        let mut f = opened(json!([q_unique("q1")]));
        let mut v2 = q_unique("q1");
        v2["version"] = json!(2);
        f.modify(&json!({"id": "f1", "questions": [v2]})).unwrap();
        let err = f.answer("f1", &choix("q1", "A"), 1).unwrap_err();
        assert!(err.contains("réponse à redonner"), "{err}");
        assert!(texts(&f).is_empty());
        let ok = f
            .answer(
                "f1",
                &FormAnswer::Choix {
                    q: "q1".into(),
                    version: 2,
                    cle: "A".into(),
                    note: None,
                },
                1,
            )
            .unwrap()
            .unwrap();
        assert_eq!(ok.text, "[CHOIX] q1 (v2) : A (Discrète) ·m:m1");
    }

    /// Relecture A, point 2 : `min` vaut 1 par défaut (moteur du skill).
    #[test]
    fn empty_multiple_needs_min_zero() {
        let mut f = opened(json!([
            {"id": "m", "type": "multiple", "titre": "M", "options": [
                {"cle": "A", "titre": "a"}, {"cle": "B", "titre": "b"}]},
            {"id": "z", "type": "multiple", "min": 0, "titre": "Z", "options": [
                {"cle": "A", "titre": "a"}, {"cle": "B", "titre": "b"}]}
        ]));
        let empty = |q: &str| FormAnswer::Multiple {
            q: q.into(),
            version: 1,
            cles: vec![],
            note: None,
        };
        assert!(f
            .answer("f1", &empty("m"), 1)
            .unwrap_err()
            .contains("bornes"));
        let m = f.answer("f1", &empty("z"), 1).unwrap().unwrap();
        assert_eq!(m.text, "[CHOIX] z : aucune ·m:m1");
    }

    #[test]
    fn conditions_and_versions_drive_fin() {
        let mut f = opened(json!([
            q_unique("base"),
            {"id": "suite", "si": {"q": "base", "cle": "B"}, "titre": "S", "options": [
                {"cle": "A", "titre": "x"}, {"cle": "B", "titre": "y"}]}
        ]));
        assert_eq!(f.get("f1").unwrap().progress(), (0, 1));
        f.answer("f1", &choix("base", "B"), 1).unwrap();
        assert_eq!(f.get("f1").unwrap().progress(), (1, 2), "suite affichée");
        // Nouvelle version de « base » : la réponse n'est plus valable, et
        // la nouvelle réponse n'est pas un `-MODIFIÉ`.
        let mut v2 = q_unique("base");
        v2["version"] = json!(2);
        v2["options"][1]["titre"] = json!("Très colorée");
        f.modify(&json!({"id": "f1", "questions": [v2]})).unwrap();
        assert_eq!(f.get("f1").unwrap().progress(), (0, 1));
        let m = f
            .answer(
                "f1",
                &FormAnswer::Choix {
                    q: "base".into(),
                    version: 2,
                    cle: "A".into(),
                    note: None,
                },
                1,
            )
            .unwrap()
            .unwrap();
        assert_eq!(m.text, "[CHOIX] base (v2) : A (Discrète) ·m:m2");
    }

    /// Relecture A, point 6 : réponse à une question masquée par `si`.
    #[test]
    fn answer_to_a_hidden_question_is_refused() {
        let mut f = opened(json!([
            q_unique("base"),
            {"id": "suite", "si": {"q": "base", "cle": "B"}, "titre": "S", "options": [
                {"cle": "A", "titre": "x"}, {"cle": "B", "titre": "y"}]}
        ]));
        let err = f.answer("f1", &choix("suite", "A"), 1).unwrap_err();
        assert!(err.contains("masquée"), "{err}");
        let note = FormAnswer::Note {
            q: "suite".into(),
            version: 1,
            texte: "n".into(),
        };
        assert!(f.answer("f1", &note, 1).is_err());
        f.answer("f1", &choix("base", "A"), 1).unwrap();
        assert!(
            f.answer("f1", &choix("suite", "A"), 1).is_err(),
            "toujours masquée"
        );
        f.answer("f1", &choix("base", "B"), 1).unwrap();
        f.answer("f1", &choix("suite", "A"), 1).unwrap();
    }

    #[test]
    fn modify_refuses_changed_options_without_new_version() {
        let mut f = opened(json!([q_unique("q1")]));
        f.answer("f1", &decide("q1"), 1).unwrap();
        let mut same = q_unique("q1");
        same["options"][0]["titre"] = json!("Autre");
        let err = f
            .modify(&json!({"id": "f1", "questions": [same], "notes": [{"texte": "n"}]}))
            .unwrap_err();
        assert!(err.contains("incrémenter version"), "{err}");
        assert!(f.get("f1").unwrap().notes.is_empty(), "tout ou rien");
        // Type, échelle, bornes changés : aussi refusé sans version.
        let mut multi = q_unique("q1");
        multi["type"] = json!("multiple");
        assert!(f
            .modify(&json!({"id": "f1", "questions": [multi]}))
            .unwrap_err()
            .contains("incrémenter version"));
        let mut bornes = q_unique("q1");
        bornes["max"] = json!(1);
        assert!(f
            .modify(&json!({"id": "f1", "questions": [bornes]}))
            .is_err());
        // Contexte seul changé : accepté sans version.
        let mut ctx = q_unique("q1");
        ctx["contexte"] = json!("Précisé");
        let ch = f
            .modify(&json!({"id": "f1", "questions": [ctx],
                "accuses": [{"mid": "m1", "texte": "noté"}], "notes": [{"q": "q1", "texte": "n"}],
                "titre": "Nouveau"}))
            .unwrap();
        assert_eq!(ch.acks.len(), 1);
        assert_eq!(f.get("f1").unwrap().view.titre, "Nouveau");
        assert!(f
            .modify(&json!({"id": "f1", "accuses": [{"mid": "m9"}]}))
            .is_err());
        let ch = f.modify(&json!({"id": "f1", "supprimer": ["q1"]})).unwrap();
        assert_eq!(ch.removed, ["q1"]);
        assert!(f.get("f1").unwrap().view.questions.is_empty());
    }

    /// Relecture A, point 6 : une version ne baisse pas.
    #[test]
    fn version_cannot_go_down() {
        let mut v3 = q_unique("q1");
        v3["version"] = json!(3);
        let mut f = opened(json!([v3]));
        let mut v2 = q_unique("q1");
        v2["version"] = json!(2);
        let err = f
            .modify(&json!({"id": "f1", "questions": [v2]}))
            .unwrap_err();
        assert!(err.contains("inférieure"), "{err}");
        assert_eq!(f.get("f1").unwrap().view.questions[0].version, 3);
    }

    /// Relecture A, point 9 : `supprimer` et `questions` du même id dans un
    /// appel : refusé, rien n'est changé.
    #[test]
    fn remove_and_replace_same_id_is_refused() {
        let mut f = opened(json!([q_unique("q1"), q_unique("q2")]));
        let err = f
            .modify(&json!({"id": "f1", "questions": [q_unique("q1")], "supprimer": ["q1"]}))
            .unwrap_err();
        assert!(err.contains("à la fois"), "{err}");
        assert_eq!(f.get("f1").unwrap().view.questions.len(), 2);
    }

    #[test]
    fn caps_and_schema_are_enforced() {
        let mut f = Forms::new();
        let open = |f: &mut Forms, qs: Value| {
            f.open(
                &json!({"titre": "T", "questions": qs}),
                ThreadId::main(),
                None,
                0,
            )
        };
        let many: Vec<Value> = (0..=MAX_QUESTIONS)
            .map(|i| q_unique(&format!("q{i}")))
            .collect();
        assert!(open(&mut f, json!(many))
            .unwrap_err()
            .contains("50 au plus"));
        let five = json!([{"id": "q", "titre": "T", "options": [
            {"cle":"A","titre":"a"},{"cle":"B","titre":"b"},{"cle":"C","titre":"c"},
            {"cle":"D","titre":"d"},{"cle":"E","titre":"e"}]}]);
        assert!(open(&mut f, five).unwrap_err().contains("4 au plus"));
        let mut big = q_unique("q");
        big["options"][0]["visuel"] = json!("x".repeat(MAX_VISUAL_BYTES + 1));
        assert!(open(&mut f, json!([big])).unwrap_err().contains("256 Ko"));
        // 20 questions de 2 visuels de 200 Ko : > 4 Mo.
        let heavy: Vec<Value> = (0..20)
            .map(|i| {
                let mut q = q_unique(&format!("q{i}"));
                q["options"][0]["visuel"] = json!("x".repeat(200 * 1024));
                q["options"][1]["visuel"] = json!("x".repeat(200 * 1024));
                q
            })
            .collect();
        assert!(open(&mut f, json!(heavy)).unwrap_err().contains("4 Mo"));
        for bad in [
            json!([{"id": "a b", "titre": "T", "options": []}]),
            json!([{"id": "q", "titre": "T", "options": [{"cle":"A","titre":"a"}]}]),
            json!([{"id": "q", "titre": "T", "type": "echelle"}]),
            json!([{"id": "q", "titre": "T", "type": "echelle", "echelle": {"min": 5, "max": 1}}]),
            json!([{"id": "q", "titre": "T", "type": "bizarre", "options": []}]),
            json!([q_unique("q"), q_unique("q")]),
            json!([{"id": "q", "titre": "T", "options": [
                {"cle":"A","titre":"a"},{"cle":"A","titre":"b"}]}]),
        ] {
            assert!(open(&mut f, bad.clone()).is_err(), "{bad}");
        }
        assert!(f.open(&json!({}), ThreadId::main(), None, 0).is_err());
        assert!(f.all().is_empty(), "aucun formulaire ouvert");
        // `si.cle` en lettre seule ou en liste.
        let ok = open(
            &mut f,
            json!([q_unique("a"), {"id": "b", "si": {"q": "a", "cle": "A"}, "titre": "T",
                "options": [{"cle":"A","titre":"a"},{"cle":"B","titre":"b"}]}]),
        )
        .unwrap();
        assert_eq!(ok.id, "f1");
        assert_eq!(ok.questions[1].si.as_ref().unwrap().cle, ["A"]);
    }

    /// Relecture A, point 9 : plafond de 256 Ko sur le visuel **de la
    /// question** (pas seulement des options).
    #[test]
    fn question_visual_is_capped() {
        let mut f = Forms::new();
        let mut q = q_unique("q");
        q["visuel"] = json!("x".repeat(MAX_VISUAL_BYTES + 1));
        let err = f
            .open(
                &json!({"titre": "T", "questions": [q]}),
                ThreadId::main(),
                None,
                0,
            )
            .unwrap_err();
        assert!(
            err.contains("question q :") && err.contains("256 Ko"),
            "{err}"
        );
        let mut ok = q_unique("q");
        ok["visuel"] = json!("x".repeat(MAX_VISUAL_BYTES));
        assert!(f
            .open(
                &json!({"titre": "T", "questions": [ok]}),
                ThreadId::main(),
                None,
                0
            )
            .is_ok());
    }

    /// Relecture A, points 6 et 9 : conditions `si` (sur elle-même,
    /// question inconnue, sans clé ni bornes, cycle).
    #[test]
    fn conditions_are_checked() {
        let open = |qs: Value| {
            Forms::new().open(
                &json!({"titre": "T", "questions": qs}),
                ThreadId::main(),
                None,
                0,
            )
        };
        let with_si = |id: &str, si: Value| {
            let mut q = q_unique(id);
            q["si"] = si;
            q
        };
        // Sur elle-même, seule erreur de la question (clés valides).
        let err = open(json!([with_si("q", json!({"q": "q", "cle": "A"}))])).unwrap_err();
        assert!(err.contains("condition sur elle-même"), "{err}");
        let err = open(json!([with_si("q", json!({"q": "autre", "cle": "A"}))])).unwrap_err();
        assert!(err.contains("question inconnue (autre)"), "{err}");
        let err = open(json!([q_unique("a"), with_si("b", json!({"q": "a"}))])).unwrap_err();
        assert!(err.contains("sans cle ni min / max"), "{err}");
        let err = open(json!([
            with_si("a", json!({"q": "c", "cle": "A"})),
            with_si("b", json!({"q": "a", "cle": "A"})),
            with_si("c", json!({"q": "b", "cle": "A"}))
        ]))
        .unwrap_err();
        assert!(err.contains("cycle"), "{err}");
        // Chaîne sans cycle : acceptée.
        assert!(open(json!([
            q_unique("a"),
            with_si("b", json!({"q": "a", "cle": "A"})),
            with_si("c", json!({"q": "b", "cle": ["A", "B"]}))
        ]))
        .is_ok());
        // `modify` qui crée un cycle ou retire la source : refusé.
        let mut f = opened(json!([
            q_unique("a"),
            with_si("b", json!({"q": "a", "cle": "A"}))
        ]));
        assert!(f
            .modify(
                &json!({"id": "f1", "questions": [with_si("a", json!({"q": "b", "cle": "A"}))]})
            )
            .unwrap_err()
            .contains("cycle"));
        assert!(f
            .modify(&json!({"id": "f1", "supprimer": ["a"]}))
            .unwrap_err()
            .contains("inconnue"));
    }

    /// Relecture A, point 6 : `echelle.defaut` dans les bornes, réponse
    /// alignée sur `pas` (1 par défaut).
    #[test]
    fn scale_default_and_step() {
        let scale = |e: Value| json!([{"id": "t", "type": "echelle", "titre": "T", "echelle": e}]);
        assert!(Forms::new()
            .open(
                &json!({"titre": "T", "questions": scale(json!({"min": 0, "max": 10, "defaut": 11}))}),
                ThreadId::main(),
                None,
                0
            )
            .unwrap_err()
            .contains("defaut"));
        let mut f = opened(scale(json!({"min": 10, "max": 48, "pas": 2, "defaut": 20})));
        let at = |v: f64| FormAnswer::Echelle {
            q: "t".into(),
            version: 1,
            valeur: v,
            note: None,
        };
        assert!(f.answer("f1", &at(13.0), 1).unwrap_err().contains("pas 2"));
        assert!(f.answer("f1", &at(50.0), 1).is_err());
        f.answer("f1", &at(14.0), 1).unwrap();
        let mut g = opened(scale(json!({"min": 0, "max": 1, "pas": 0.1})));
        g.answer("f1", &at(0.3), 1).unwrap();
        let mut h = opened(scale(json!({"min": 0, "max": 10})));
        assert!(h.answer("f1", &at(2.5), 1).is_err(), "pas de 1 par défaut");
    }

    /// Relecture A, point 9 : classement à 4 options.
    #[test]
    fn ranking_with_four_options() {
        let mut f = opened(
            json!([{"id": "p", "type": "classement", "titre": "P", "options": [
            {"cle": "A", "titre": "a"}, {"cle": "B", "titre": "b"},
            {"cle": "C", "titre": "c"}, {"cle": "D", "titre": "d"}]}]),
        );
        let rank = |o: &[&str]| FormAnswer::Classement {
            q: "p".into(),
            version: 1,
            ordre: o.iter().map(|s| s.to_string()).collect(),
            note: None,
        };
        assert!(f.answer("f1", &rank(&["D", "C", "B"]), 1).is_err());
        assert!(f.answer("f1", &rank(&["D", "C", "B", "B"]), 1).is_err());
        let m = f
            .answer("f1", &rank(&["D", "B", "A", "C"]), 1)
            .unwrap()
            .unwrap();
        assert_eq!(
            m.text,
            "[CHOIX] p : classement D (d) > B (b) > A (a) > C (c) ·m:m1"
        );
    }

    /// Relecture A, point 5 : formulaires ouverts, messages, notes bornés.
    #[test]
    fn session_bounds() {
        let mut f = Forms::new();
        for i in 0..MAX_OPEN_FORMS {
            f.open(
                &json!({"titre": format!("F{i}")}),
                ThreadId::main(),
                None,
                0,
            )
            .unwrap();
        }
        let err = f
            .open(&json!({"titre": "trop"}), ThreadId::main(), None, 0)
            .unwrap_err();
        assert!(err.contains("20 au plus"), "{err}");
        // Un formulaire terminé libère une place.
        f.answer("f1", &FormAnswer::Fin { remarque: None }, 0)
            .unwrap();
        f.open(&json!({"titre": "encore"}), ThreadId::main(), None, 0)
            .unwrap();
        // Mémoire totale : 5 formulaires de ~3,6 Mo dépassent 16 Mo.
        let mut g = Forms::new();
        let heavy: Vec<Value> = (0..9)
            .map(|i| {
                let mut q = q_unique(&format!("q{i}"));
                q["options"][0]["visuel"] = json!("x".repeat(200 * 1024));
                q["options"][1]["visuel"] = json!("x".repeat(200 * 1024));
                q
            })
            .collect();
        let mut refused = None;
        for _ in 0..5 {
            if let Err(e) = g.open(
                &json!({"titre": "lourd", "questions": heavy}),
                ThreadId::main(),
                None,
                0,
            ) {
                refused = Some(e);
            }
        }
        assert!(refused.unwrap().contains("16 Mo"));
        assert!(g.total_bytes() <= MAX_TOTAL_BYTES);
        // Notes : MAX_NOTES au plus.
        let mut h = opened(json!([q_unique("q1")]));
        let notes: Vec<Value> = (0..MAX_NOTES).map(|_| json!({"texte": "n"})).collect();
        h.modify(&json!({"id": "f1", "notes": notes})).unwrap();
        assert!(h
            .modify(&json!({"id": "f1", "notes": [{"texte": "une de trop"}]}))
            .unwrap_err()
            .contains("notes au plus"));
        // Messages : MAX_MESSAGES au plus (réponses espacées : une réponse
        // identique dans les 10 s n'est pas comptée deux fois).
        let step = SAME_ANSWER_WITHIN_MS + 1;
        for i in 0..MAX_MESSAGES as u64 {
            assert!(h.answer("f1", &decide("q1"), i * step).unwrap().is_some());
        }
        assert!(h
            .answer("f1", &decide("q1"), MAX_MESSAGES as u64 * step)
            .unwrap_err()
            .contains("messages au plus"));
    }

    /// B1 : les formulaires interrompus (reprise) ne comptent ni dans les
    /// 20 ouverts ni dans les 16 Mo ; leur relecture est plafonnée.
    #[test]
    fn open_after_resume_with_20_interrupted() {
        let mut old = Forms::new();
        for i in 0..MAX_OPEN_FORMS {
            old.open(
                &json!({"titre": format!("F{i}")}),
                ThreadId::main(),
                None,
                0,
            )
            .unwrap();
        }
        let records: Vec<FormRecord> = old.all().iter().map(|f| f.record("s", 1)).collect();
        let mut f = Forms::new();
        assert_eq!(f.restore(records.clone()).len(), MAX_OPEN_FORMS);
        assert_eq!(f.total_bytes(), 0, "interrompus hors des 16 Mo");
        let v = f
            .open(
                &json!({"titre": "après la reprise"}),
                ThreadId::main(),
                None,
                0,
            )
            .unwrap();
        assert_eq!(v.id, "f21");
        // Une seconde reprise, sans modification, relit les mêmes, sans
        // doublon, et la numérotation continue.
        let mut again = records.clone();
        again.push(f.get("f21").unwrap().record("s", 2));
        let mut g = Forms::new();
        let ids: Vec<String> = g
            .restore(again.clone())
            .iter()
            .map(|f| f.view.id.clone())
            .collect();
        assert_eq!(ids.len(), MAX_OPEN_FORMS + 1);
        assert!(g.restore(again).is_empty(), "ids déjà connus ignorés");
        for _ in 0..MAX_OPEN_FORMS {
            g.open(&json!({"titre": "x"}), ThreadId::main(), None, 0)
                .unwrap();
        }
        assert_eq!(g.all().last().unwrap().view.id, "f41");

        // Relecture plafonnée : les plus récents, la numérotation après tous.
        let mut many = Forms::new();
        let mut recs = Vec::new();
        for i in 0..(MAX_RESTORED_FORMS + 5) {
            let v = many
                .open(
                    &json!({"titre": format!("F{i}")}),
                    ThreadId::main(),
                    None,
                    0,
                )
                .unwrap();
            many.answer(&v.id, &FormAnswer::Fin { remarque: None }, 0)
                .unwrap();
            recs.push(many.get(&v.id).unwrap().record("s", 1));
        }
        let mut h = Forms::new();
        let kept: Vec<String> = h.restore(recs).iter().map(|f| f.view.id.clone()).collect();
        assert_eq!(kept.len(), MAX_RESTORED_FORMS);
        assert_eq!(kept[0], "f6", "les 5 plus anciens écartés");
        let v = h
            .open(&json!({"titre": "n"}), ThreadId::main(), None, 0)
            .unwrap();
        assert_eq!(v.id, format!("f{}", MAX_RESTORED_FORMS + 6));
    }

    /// N4 : `form_resend` renvoie les réponses non remises ; s'il n'y en a
    /// pas, toutes, signalées comme déjà reçues.
    #[test]
    fn resend_sends_undelivered_first() {
        let mut old = opened(json!([q_unique("q1"), q_unique("q2")]));
        old.answer("f1", &choix("q1", "A"), 0).unwrap();
        old.answer("f1", &choix("q2", "B"), 0).unwrap();
        old.delivered("f1", &["m1".to_string()], None);
        let rec = old.get("f1").unwrap().record("s", 1);

        let mut f = Forms::new();
        f.restore(vec![rec.clone()]);
        assert!(!f.has_for_main(), "interrompu : rien sans renvoi");
        f.resend("f1").unwrap();
        assert!(f.has_for_main());
        let b = f.take_for_main().unwrap();
        assert_eq!(
            b.text,
            "Formulaire f1 « Essai » (interrompu : session précédente), réponses non reçues, renvoyées :\n[CHOIX] q2 : B (Colorée) ·m:m2"
        );
        assert_eq!(b.per_form, vec![("f1".to_string(), vec!["m2".to_string()])]);
        assert_eq!(f.main_delivered(&b.per_form), b.per_form);
        assert!(!f.has_for_main());

        // Tout est remis : nouveau renvoi = toutes, « déjà reçues ».
        f.resend("f1").unwrap();
        let b = f.take_for_main().unwrap();
        assert!(
            b.text.starts_with("Formulaire f1 « Essai » (interrompu : session précédente), réponses déjà reçues, renvoyées à la demande de l'utilisateur :\n[CHOIX] q1 : A (Discrète) ·m:m1\n[CHOIX] q2"),
            "{}",
            b.text
        );
        assert_eq!(b.per_form[0].1, ["m1", "m2"]);
    }

    /// N7, N8, N9 : délai « absent » réarmé par une réponse ; réponse
    /// identique relancée dans les 10 s comptée une fois ; texte libre
    /// plafonné.
    #[test]
    fn answers_rearm_away_dedupe_and_cap_free_text() {
        let mut f = opened(json!([q_unique("q1"), q_unique("q2")]));
        let mut w = call("toolu_agent", 3);
        w.since = 100;
        f.wait(&json!({"id": "f1"}), w.clone()).unwrap();
        f.wait(
            &json!({"id": "f1"}),
            WaitingCall {
                rpc_id: json!(4),
                ..w
            },
        )
        .unwrap();
        // Une réponse : la première attente est servie, l'autre repart de 5000.
        f.answer("f1", &choix("q1", "A"), 5_000).unwrap();
        let (served, _) = f.resolve_wait("f1").unwrap();
        assert_eq!(served.rpc_id, json!(3));
        assert_eq!(f.waiting()[0].since, 5_000);
        assert!(f.take_away(5_000 + 999, 1_000).is_empty());
        assert_eq!(f.take_away(5_000 + 1_000, 1_000).len(), 1);

        // Même réponse relancée (hôte) : pas de second message.
        assert!(f.answer("f1", &choix("q2", "B"), 6_000).unwrap().is_some());
        assert!(f.answer("f1", &choix("q2", "B"), 6_500).unwrap().is_none());
        assert_eq!(f.get("f1").unwrap().messages.len(), 2);
        // Au-delà de la fenêtre, ou une autre réponse entre les deux : comptée.
        let later = 6_000 + SAME_ANSWER_WITHIN_MS + 1;
        assert!(f.answer("f1", &choix("q2", "B"), later).unwrap().is_some());
        f.answer("f1", &choix("q2", "A"), later).unwrap();
        assert!(f.answer("f1", &choix("q2", "B"), later).unwrap().is_some());

        // Texte libre : 64 Ko au plus, refusé sans rien changer.
        let n = f.get("f1").unwrap().messages.len();
        let big = "x".repeat(MAX_FREE_TEXT + 1);
        for a in [
            FormAnswer::Note {
                q: "q1".into(),
                version: 1,
                texte: big.clone(),
            },
            FormAnswer::Choix {
                q: "q1".into(),
                version: 1,
                cle: "A".into(),
                note: Some(big.clone()),
            },
            FormAnswer::Combinaison {
                q: "q1".into(),
                version: 1,
                cles: vec!["A".into(), "B".into()],
                detail: Some(big.clone()),
            },
            FormAnswer::Fin {
                remarque: Some(big.clone()),
            },
        ] {
            assert!(f
                .answer("f1", &a, later)
                .unwrap_err()
                .contains("64 Ko au plus"));
        }
        assert_eq!(f.get("f1").unwrap().messages.len(), n);
        let ok = FormAnswer::Note {
            q: "q1".into(),
            version: 1,
            texte: "x".repeat(MAX_FREE_TEXT),
        };
        assert!(f.answer("f1", &ok, later).unwrap().is_some());
    }

    /// N6 : `system/init` d'une autre conversation : les formulaires (relus
    /// compris) y passent et sont à réécrire.
    #[test]
    fn forms_follow_a_changed_cli_session() {
        let old = opened(json!([q_unique("q1")]));
        let rec = old.get("f1").unwrap().record("ancienne", 1);
        let mut f = Forms::new();
        f.restore(vec![rec]);
        f.take_dirty();
        assert_eq!(f.move_to_session("ancienne"), 0);
        assert_eq!(f.move_to_session("nouvelle"), 1);
        assert_eq!(
            f.get("f1").unwrap().cli_session.as_deref(),
            Some("nouvelle")
        );
        assert_eq!(f.take_dirty(), ["f1"]);
    }

    #[test]
    fn hybrid_delivery_main_returns_subagent_waits() {
        let mut f = opened(json!([q_unique("q1")]));
        // Fil principal, rien en file : retour immédiat.
        assert_eq!(
            f.wait(&json!({"id": "f1"}), call("main", 1)).unwrap(),
            WaitOutcome::Nothing
        );
        // Sous-agent, rien en file : il attend.
        assert_eq!(
            f.wait(&json!({"id": "f1"}), call("toolu_agent", 2))
                .unwrap(),
            WaitOutcome::Pending
        );
        assert_eq!(f.waiting().len(), 1);
        assert_eq!(f.waiting()[0].form_id, "f1");
        f.answer("f1", &choix("q1", "A"), 3).unwrap();
        // Un appel attend : le fil principal ne prend pas ces messages.
        assert!(f.take_for_main().is_none());
        let (w, d) = f.resolve_wait("f1").unwrap();
        assert_eq!(w.rpc_id, json!(2));
        assert_eq!(d.text, "[CHOIX] q1 : A (Discrète) ·m:m1");
        assert_eq!(d.mids, ["m1"]);
        assert!(f.waiting().is_empty());
        // Pas encore écrit : toujours en file.
        assert!(!f.get("f1").unwrap().messages[0].delivered);
        confirm(&mut f, &d, Some(w.call_ref()));
        assert!(f.get("f1").unwrap().messages[0].delivered);
        assert!(f.resolve_wait("f1").is_none());
        // Messages en file : remis au fil principal en un bloc, une fois,
        // seulement après l'envoi.
        f.answer("f1", &choix("q1", "B"), 4).unwrap();
        f.answer(
            "f1",
            &FormAnswer::Note {
                q: "q1".into(),
                version: 1,
                texte: "n".into(),
            },
            5,
        )
        .unwrap();
        let batch = f.take_for_main().unwrap();
        assert_eq!(
            batch.text,
            "Formulaire f1 « Essai » :\n[CHOIX-MODIFIÉ] q1 : B (Colorée) (au lieu de : A (Discrète)) ·m:m2\n[NOTE] q1 : n ·m:m3"
        );
        assert_eq!(
            batch.per_form,
            [("f1".to_string(), vec!["m2".into(), "m3".into()])]
        );
        assert_eq!(f.take_for_main(), Some(batch.clone()), "rien marqué");
        assert_eq!(f.main_delivered(&batch.per_form), batch.per_form);
        assert!(f.take_for_main().is_none());
        // Message en file : `formulaire_attendre` le rend sans attendre.
        f.answer("f1", &choix("q1", "A"), 6).unwrap();
        assert!(matches!(
            f.wait(&json!({"id": "f1"}), call("toolu_agent", 7))
                .unwrap(),
            WaitOutcome::Ready(_)
        ));
        assert!(f.wait(&json!({"id": "f7"}), call("main", 8)).is_err());
    }

    /// Relecture A, point 3 : annulation lue après la réponse : messages de
    /// nouveau en file. Point 8 : appariement sur la génération.
    #[test]
    fn late_cancel_requeues_and_generation_matters() {
        let mut f = opened(json!([q_unique("q1")]));
        f.mcp_initialized();
        let mut c = call("toolu_a", 3);
        c.gen = f.gen();
        f.wait(&json!({"id": "f1"}), c).unwrap();
        f.answer("f1", &choix("q1", "A"), 1).unwrap();
        let (w, d) = f.resolve_wait("f1").unwrap();
        confirm(&mut f, &d, Some(w.call_ref()));
        assert_eq!(
            f.cancel(&json!(3)),
            CancelOutcome::Requeued {
                form_id: "f1".into(),
                mids: vec!["m1".into()]
            }
        );
        assert!(!f.get("f1").unwrap().messages[0].delivered);
        assert_eq!(f.cancel(&json!(3)), CancelOutcome::Unknown, "une fois");
        // Nouvelle poignée de main : même id JSON-RPC, autre appel.
        let mut c = call("toolu_b", 3);
        c.gen = f.gen();
        let _ = f.wait(&json!({"id": "f1"}), c);
        // (messages en file : rendus tout de suite, pas d'attente)
        let mut c = call("toolu_b", 4);
        c.gen = f.gen();
        let d = match f.wait(&json!({"id": "f1"}), c).unwrap() {
            WaitOutcome::Ready(d) => d,
            o => panic!("{o:?}"),
        };
        let gen = f.gen();
        confirm(
            &mut f,
            &d,
            Some(CallRef {
                gen,
                rpc_id: json!(4),
            }),
        );
        let abandoned = {
            let mut c = call("toolu_c", 5);
            c.gen = f.gen();
            f.wait(&json!({"id": "f1"}), c).unwrap();
            f.mcp_initialized()
        };
        assert_eq!(abandoned.len(), 1, "appels de l'ancienne génération rendus");
        // L'id 4 de l'ancienne génération ne touche plus rien.
        assert_eq!(f.cancel(&json!(4)), CancelOutcome::Unknown);
        let mut c = call("toolu_d", 5);
        c.gen = f.gen();
        f.wait(&json!({"id": "f1"}), c).unwrap();
        assert!(matches!(f.cancel(&json!(5)), CancelOutcome::Cancelled(_)));
    }

    /// Relecture A, point 4 : formulaire d'un sous-agent terminé : ses
    /// messages vont au fil principal, avec la mention de l'agent.
    #[test]
    fn orphan_messages_go_to_main() {
        let mut f = Forms::new();
        let agent = ThreadId("toolu_agent".into());
        f.open(
            &json!({"titre": "Sous", "questions": [q_unique("q1")]}),
            agent.clone(),
            None,
            0,
        )
        .unwrap();
        f.answer("f1", &choix("q1", "A"), 1).unwrap();
        assert!(f.take_for_main().is_none(), "l'agent peut encore attendre");
        f.abandon_thread(&agent, "general-purpose « Étude »");
        let batch = f.take_for_main().unwrap();
        assert_eq!(
            batch.text,
            "Formulaire f1 « Sous », ouvert par le sous-agent general-purpose « Étude » (terminé) :\n[CHOIX] q1 : A (Discrète) ·m:m1"
        );
    }

    #[test]
    fn cancel_and_abandon() {
        let mut f = opened(json!([q_unique("q1")]));
        f.wait(&json!({"id": "f1"}), call("toolu_a", 3)).unwrap();
        f.wait(&json!({"id": "f1"}), call("toolu_b", 4)).unwrap();
        f.wait(&json!({"id": "f1"}), call("toolu_b", 5)).unwrap();
        assert_eq!(f.cancel(&json!(9)), CancelOutcome::Unknown);
        match f.cancel(&json!(3)) {
            CancelOutcome::Cancelled(w) => assert_eq!(w.thread.0, "toolu_a"),
            o => panic!("{o:?}"),
        }
        assert_eq!(f.abandon_thread(&ThreadId("toolu_b".into()), "b").len(), 2);
        f.wait(&json!({"id": "f1"}), call("toolu_c", 6)).unwrap();
        f.note_tool_use("toolu_x", &ThreadId::main());
        assert_eq!(f.abandon_all().len(), 1);
        assert!(f.waiting().is_empty());
        assert_eq!(f.thread_of(Some("toolu_x")), None);
    }

    #[test]
    fn tool_threads_are_bounded() {
        let mut f = Forms::new();
        for i in 0..(KEEP_TOOL_THREADS + 10) {
            f.note_tool_use(&format!("t{i}"), &ThreadId(format!("a{i}")));
        }
        assert_eq!(f.thread_of(Some("t0")), None);
        assert_eq!(
            f.thread_of(Some(&format!("t{}", KEEP_TOOL_THREADS + 9))),
            Some(ThreadId(format!("a{}", KEEP_TOOL_THREADS + 9)))
        );
        assert_eq!(f.thread_of(None), None);
    }
}
