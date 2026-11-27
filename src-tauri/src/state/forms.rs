//! Formulaires dynamiques natifs (jalon J19, spec décision 27) : état pur
//! des formulaires d'une session, tenu par le réducteur.
//!
//! - **Formulaires** ouverts par un agent (`formulaire_ouvrir`), modifiés
//!   (`formulaire_modifier`) : questions au format du skill
//!   `formulaire-dynamique`, validées et plafonnées ([`MAX_QUESTIONS`],
//!   [`MAX_OPTIONS`], [`MAX_VISUAL_BYTES`], [`MAX_FORM_BYTES`]).
//! - **Réponses** de l'utilisateur ([`FormAnswer`]) : chacune devient un
//!   message pour l'agent, au format du skill (`[CHOIX] id : A (titre).
//!   Détail : … ·m:<mid>`, `-MODIFIÉ (au lieu de : …)`, ` (vN)`), gardé dans
//!   la file du formulaire jusqu'à sa remise.
//! - **Remise hybride** (choix 2) : un sous-agent qui appelle
//!   `formulaire_attendre` sans message en file **attend** ([`WaitingCall`]) ;
//!   le fil principal reçoit aussitôt ce qui est arrivé, ou [`NOTHING_YET`].
//!   Les messages restés en file pour le fil principal partent en message
//!   utilisateur au repos (étape B : [`Forms::take_for_main`]).
//! - **Fil d'un appel** : `tools/call` ne porte pas d'identifiant d'agent ;
//!   le fil se déduit du `tool_use` de même id (`_meta`
//!   `claudecode/toolUseId`), lu juste avant sur stdout
//!   ([`Forms::note_tool_use`]).
//!
//! Déterministe : ids `f1`, `f2`… et `m1`, `m2`… par session, heure passée
//! en argument (rejeu des fixtures, instantanés).

use std::collections::{HashMap, VecDeque};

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
/// `tool_use` d'outils du serveur gardés pour retrouver leur fil.
const KEEP_TOOL_THREADS: usize = 256;

/// Réponse de `formulaire_attendre` au fil principal quand rien n'est arrivé.
pub const NOTHING_YET: &str = "Rien pour l'instant. Les réponses arriveront en message \
utilisateur quand la session sera au repos ; inutile de rappeler formulaire_attendre.";

/// `mid` remis, par formulaire : `(form_id, mids)`.
pub type PerForm = Vec<(String, Vec<String>)>;

/// Appel `formulaire_attendre` d'un sous-agent en attente d'une réponse.
#[derive(Debug, Clone, PartialEq)]
pub struct WaitingCall {
    /// `request_id` du `control_request` `mcp_message` (la réponse y va).
    pub request_id: String,
    /// `id` JSON-RPC du `tools/call` (`notifications/cancelled.requestId`).
    pub rpc_id: Value,
    pub form_id: String,
    pub tool_use_id: Option<String>,
    pub thread: ThreadId,
    pub since: u64,
}

/// Issue d'un `formulaire_attendre`.
#[derive(Debug, Clone, PartialEq)]
pub enum WaitOutcome {
    /// Messages remis (texte joint par des sauts de ligne, `mid` remis).
    Ready {
        form_id: String,
        text: String,
        mids: Vec<String>,
    },
    /// Fil principal, rien en file : [`NOTHING_YET`].
    Nothing,
    /// Sous-agent, rien en file : l'appel attend.
    Pending,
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
#[derive(Debug, Clone, PartialEq)]
struct Stored {
    version: u32,
    /// Résumé (`resume` du moteur du skill), pour « au lieu de : … ».
    resume: String,
    /// Clés qui satisfont une condition `si` (`[]` pour « décide »).
    cles: Vec<String>,
    valeur: Option<f64>,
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

    fn undelivered(&self) -> impl Iterator<Item = &FormMessageView> {
        self.messages.iter().filter(|m| !m.delivered)
    }

    /// Remet tous les messages en file : (texte joint, `mid`).
    fn deliver_all(&mut self) -> Option<(String, Vec<String>)> {
        let mut texts = Vec::new();
        let mut mids = Vec::new();
        for m in self.messages.iter_mut().filter(|m| !m.delivered) {
            m.delivered = true;
            texts.push(m.text.clone());
            mids.push(m.mid.clone());
        }
        (!mids.is_empty()).then(|| (texts.join("\n"), mids))
    }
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

    fn get_mut(&mut self, id: &str) -> Result<&mut Form, String> {
        self.forms
            .iter_mut()
            .find(|f| f.view.id == id)
            .ok_or_else(|| format!("formulaire inconnu : {id}"))
    }

    /// Appels `formulaire_attendre` en attente (étape B : repli de mise à
    /// jour, décision 27 choix 10 ; délai « pas devant l'app », choix 6).
    pub fn waiting(&self) -> &[WaitingCall] {
        &self.waits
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
        let mut seen = Vec::new();
        for q in &questions {
            if seen.contains(&q.id) {
                return Err(format!("question {} : id en double", q.id));
            }
            seen.push(q.id.clone());
        }
        check_form(&questions)?;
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
        });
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
        let form = self.get_mut(&id)?;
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
        let mut questions = form.view.questions.clone();
        let mut seen = Vec::new();
        for q in &upserts {
            if seen.contains(&q.id) {
                return Err(format!("question {} : id en double", q.id));
            }
            seen.push(q.id.clone());
            match questions.iter_mut().find(|x| x.id == q.id) {
                Some(old) => {
                    // Options changées d'une question déjà répondue sans
                    // nouvelle version : l'ancienne réponse passerait pour
                    // valable (skill, « À ne pas faire »).
                    let answered = form.answers.get(&q.id).map(|s| s.version);
                    if answered == Some(q.version) && old.options != q.options {
                        return Err(format!(
                            "question {} : déjà répondue en version {} ; incrémenter version pour changer ses options",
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
        check_form(&questions)?;
        form.view.questions = questions;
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

    /// `formulaire_attendre`. Remet les messages en file ; sinon le fil
    /// principal reçoit [`WaitOutcome::Nothing`] et un sous-agent attend
    /// ([`WaitOutcome::Pending`], appel gardé).
    pub fn wait(&mut self, args: &Value, call: WaitingCall) -> Result<WaitOutcome, String> {
        let id = text_arg(args, "id")?.ok_or("id manquant")?;
        let form = self.get_mut(&id)?;
        if let Some((text, mids)) = form.deliver_all() {
            return Ok(WaitOutcome::Ready {
                form_id: id,
                text,
                mids,
            });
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
    pub fn answer(
        &mut self,
        form_id: &str,
        answer: &FormAnswer,
        now: u64,
    ) -> Result<FormMessageView, String> {
        let form = self.get_mut(form_id)?;
        let built = build_message(form, answer)?;
        let mid = format!("m{}", self.next_mid + 1);
        self.next_mid += 1;
        let form = self.get_mut(form_id)?;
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
        Ok(msg)
    }

    /// Après une réponse : le plus ancien appel en attente sur ce formulaire,
    /// avec les messages qu'il remet (marqués remis).
    pub fn resolve_wait(&mut self, form_id: &str) -> Option<(WaitingCall, String, Vec<String>)> {
        let pos = self.waits.iter().position(|w| w.form_id == form_id)?;
        let (text, mids) = self.get_mut(form_id).ok()?.deliver_all()?;
        Some((self.waits.remove(pos), text, mids))
    }

    /// `notifications/cancelled` : retire l'appel d'id JSON-RPC `rpc_id`.
    pub fn cancel(&mut self, rpc_id: &Value) -> Option<WaitingCall> {
        let pos = self.waits.iter().position(|w| &w.rpc_id == rpc_id)?;
        Some(self.waits.remove(pos))
    }

    /// Fin d'un agent : ses appels en attente sont abandonnés.
    pub fn abandon_thread(&mut self, thread: &ThreadId) -> Vec<WaitingCall> {
        let (gone, kept) = std::mem::take(&mut self.waits)
            .into_iter()
            .partition(|w| &w.thread == thread);
        self.waits = kept;
        gone
    }

    /// Fin du processus : tous les appels en attente sont abandonnés.
    pub fn abandon_all(&mut self) -> Vec<WaitingCall> {
        self.tool_threads.clear();
        std::mem::take(&mut self.waits)
    }

    /// Étape B (point d'accroche) : messages en file des formulaires ouverts
    /// par le fil principal, à envoyer **en un seul message utilisateur**
    /// quand la session est au repos ; marqués remis. `None` si rien.
    pub fn take_for_main(&mut self) -> Option<(String, PerForm)> {
        let mut texts = Vec::new();
        let mut per_form = Vec::new();
        for f in self
            .forms
            .iter_mut()
            .filter(|f| f.view.thread == ThreadId::main())
        {
            if f.undelivered().next().is_none() {
                continue;
            }
            if let Some((text, mids)) = f.deliver_all() {
                texts.push(text);
                per_form.push((f.view.id.clone(), mids));
            }
        }
        (!per_form.is_empty()).then(|| (texts.join("\n"), per_form))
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
        FormAnswer::Choix { q, cle, note } => {
            let q = qref(q)?;
            expect_kind(q, FormQuestionKind::Unique)?;
            let tete = format!("{cle} ({})", option_title(q, cle)?);
            let s = stored(q, tete.clone(), vec![cle.clone()], None);
            reply(q, "CHOIX", tete, clean(note), s)
        }
        FormAnswer::Multiple { q, cles, note } => {
            let q = qref(q)?;
            expect_kind(q, FormQuestionKind::Multiple)?;
            if !distinct(cles) {
                return Err(format!("question {} : option en double", q.id));
            }
            let n = cles.len() as u32;
            if q.min.is_some_and(|m| n < m) || q.max.is_some_and(|m| n > m) {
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
        FormAnswer::Classement { q, ordre, note } => {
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
        FormAnswer::Echelle { q, valeur, note } => {
            let q = qref(q)?;
            expect_kind(q, FormQuestionKind::Echelle)?;
            let e = q.echelle.as_ref().ok_or("échelle sans bornes")?;
            if !valeur.is_finite() || *valeur < e.min || *valeur > e.max {
                return Err(format!("question {} : valeur hors de l'échelle", q.id));
            }
            let resume = match clean(&e.unite) {
                Some(u) => format!("{} {u}", fmt_num(*valeur)),
                None => fmt_num(*valeur),
            };
            let s = stored(q, resume.clone(), vec![], Some(*valeur));
            reply(q, "CHOIX", resume, clean(note), s)
        }
        FormAnswer::Combinaison { q, cles, detail } => {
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
        FormAnswer::Decide { q } => {
            let q = qref(q)?;
            let s = stored(q, "je laisse Claude décider".into(), vec![], None);
            reply(q, "DÉCIDE", "choisis pour moi".into(), None, s)
        }
        FormAnswer::Aucune { q, texte } => plain(qref(q)?, "AUCUNE", texte)?,
        FormAnswer::Demande { q, texte } => plain(qref(q)?, "DEMANDE", texte)?,
        FormAnswer::Note { q, texte } => plain(qref(q)?, "NOTE", texte)?,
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
    if q.si.as_ref().is_some_and(|s| &s.q == id) {
        return Err(format!("question {id} : condition sur elle-même"));
    }
    check_visual(&format!("question {id}"), &q.visuel)
}

/// Le formulaire entier : nombre de questions et taille totale.
fn check_form(questions: &[FormQuestion]) -> Result<(), String> {
    if questions.len() > MAX_QUESTIONS {
        return Err(format!(
            "{} questions : {MAX_QUESTIONS} au plus par formulaire",
            questions.len()
        ));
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
    Ok(())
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
        let a = |f: &mut Forms, x: Value| {
            f.answer("f1", &serde_json::from_value(x).unwrap(), 5)
                .unwrap()
        };
        a(
            &mut f,
            json!({"mode": "choix", "q": "barre", "cle": "A", "note": "plus sombre"}),
        );
        a(
            &mut f,
            json!({"mode": "choix", "q": "barre", "cle": "B", "note": ""}),
        );
        a(
            &mut f,
            json!({"mode": "multiple", "q": "fonctions", "cles": ["A", "C"]}),
        );
        a(
            &mut f,
            json!({"mode": "classement", "q": "prio", "ordre": ["B", "A"]}),
        );
        a(
            &mut f,
            json!({"mode": "echelle", "q": "taille", "valeur": 36}),
        );
        a(
            &mut f,
            json!({"mode": "combinaison", "q": "persistance", "cles": ["A", "B"],
                   "detail": "A → lisible ; B → requêtes"}),
        );
        a(&mut f, json!({"mode": "decide", "q": "persistance"}));
        a(
            &mut f,
            json!({"mode": "aucune", "q": "barre", "texte": "trop chargé"}),
        );
        a(
            &mut f,
            json!({"mode": "demande", "q": "persistance", "texte": "et JSON ?"}),
        );
        a(
            &mut f,
            json!({"mode": "note", "q": "barre", "texte": "à revoir"}),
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
            json!({"mode": "choix", "q": "q1", "cle": "Z"}),
            json!({"mode": "choix", "q": "inconnue", "cle": "A"}),
            json!({"mode": "multiple", "q": "q1", "cles": ["A"]}),
            json!({"mode": "combinaison", "q": "q1", "cles": ["A"]}),
            json!({"mode": "demande", "q": "q1", "texte": "  "}),
        ] {
            let a: FormAnswer = serde_json::from_value(bad.clone()).unwrap();
            assert!(f.answer("f1", &a, 1).is_err(), "{bad}");
        }
        assert!(f
            .answer("f9", &FormAnswer::Decide { q: "q1".into() }, 1)
            .is_err());
        assert!(texts(&f).is_empty());
        // Le compteur de `mid` n'a pas bougé.
        let m = f
            .answer("f1", &FormAnswer::Decide { q: "q1".into() }, 1)
            .unwrap();
        assert_eq!(m.mid, "m1");
    }

    #[test]
    fn conditions_and_versions_drive_fin() {
        let mut f = opened(json!([
            q_unique("base"),
            {"id": "suite", "si": {"q": "base", "cle": "B"}, "titre": "S", "options": [
                {"cle": "A", "titre": "x"}, {"cle": "B", "titre": "y"}]}
        ]));
        assert_eq!(f.get("f1").unwrap().progress(), (0, 1));
        f.answer(
            "f1",
            &FormAnswer::Choix {
                q: "base".into(),
                cle: "B".into(),
                note: None,
            },
            1,
        )
        .unwrap();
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
                    cle: "A".into(),
                    note: None,
                },
                1,
            )
            .unwrap();
        assert_eq!(m.text, "[CHOIX] base (v2) : A (Discrète) ·m:m2");
    }

    #[test]
    fn modify_refuses_changed_options_without_new_version() {
        let mut f = opened(json!([q_unique("q1")]));
        f.answer("f1", &FormAnswer::Decide { q: "q1".into() }, 1)
            .unwrap();
        let mut same = q_unique("q1");
        same["options"][0]["titre"] = json!("Autre");
        let err = f
            .modify(&json!({"id": "f1", "questions": [same], "notes": [{"texte": "n"}]}))
            .unwrap_err();
        assert!(err.contains("incrémenter version"), "{err}");
        assert!(f.get("f1").unwrap().notes.is_empty(), "tout ou rien");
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
            json!([{"id": "q", "titre": "T", "si": {"q": "q", "cle": "A"}, "options": [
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

    #[test]
    fn hybrid_delivery_main_returns_subagent_waits() {
        let mut f = opened(json!([q_unique("q1")]));
        let choix = |c: &str| FormAnswer::Choix {
            q: "q1".into(),
            cle: c.into(),
            note: None,
        };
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
        f.answer("f1", &choix("A"), 3).unwrap();
        let (w, text, mids) = f.resolve_wait("f1").unwrap();
        assert_eq!(w.rpc_id, json!(2));
        assert_eq!(text, "[CHOIX] q1 : A (Discrète) ·m:m1");
        assert_eq!(mids, ["m1"]);
        assert!(f.waiting().is_empty());
        assert!(f.resolve_wait("f1").is_none());
        // Messages en file : remis au fil principal en un bloc, une fois.
        f.answer("f1", &choix("B"), 4).unwrap();
        f.answer(
            "f1",
            &FormAnswer::Note {
                q: "q1".into(),
                texte: "n".into(),
            },
            5,
        )
        .unwrap();
        let (text, per_form) = f.take_for_main().unwrap();
        assert_eq!(
            text,
            "[CHOIX-MODIFIÉ] q1 : B (Colorée) (au lieu de : A (Discrète)) ·m:m2\n[NOTE] q1 : n ·m:m3"
        );
        assert_eq!(
            per_form,
            [("f1".to_string(), vec!["m2".into(), "m3".into()])]
        );
        assert!(f.take_for_main().is_none());
        // Message en file : `formulaire_attendre` le rend sans attendre.
        f.answer("f1", &choix("A"), 6).unwrap();
        assert!(matches!(
            f.wait(&json!({"id": "f1"}), call("toolu_agent", 7))
                .unwrap(),
            WaitOutcome::Ready { .. }
        ));
        assert!(f.wait(&json!({"id": "f7"}), call("main", 8)).is_err());
    }

    #[test]
    fn cancel_and_abandon() {
        let mut f = opened(json!([q_unique("q1")]));
        f.wait(&json!({"id": "f1"}), call("toolu_a", 3)).unwrap();
        f.wait(&json!({"id": "f1"}), call("toolu_b", 4)).unwrap();
        f.wait(&json!({"id": "f1"}), call("toolu_b", 5)).unwrap();
        assert!(f.cancel(&json!(9)).is_none());
        assert_eq!(f.cancel(&json!(3)).unwrap().thread.0, "toolu_a");
        assert_eq!(f.abandon_thread(&ThreadId("toolu_b".into())).len(), 2);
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
