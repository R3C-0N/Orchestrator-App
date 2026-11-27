//! Types du contrat cœur Rust <-> interface (section 1.5 du plan).
//!
//! Tout type exporté ici est projeté en TypeScript par ts-rs dans
//! `src/lib/core/bindings/` (`cargo test export_bindings`). Les entiers 64 bits
//! sont annotés `number` : serde les sérialise en nombre JSON, pas en `bigint`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Identifiant local d'une session dans l'app (pas le `session_id` du CLI).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionKey(pub String);

/// Réponse de `start_session`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionStarted {
    pub session: SessionKey,
    pub pid: u32,
    pub claude_path: String,
}

/// Réponse de `interrupt`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct InterruptAck {
    pub still_queued: Vec<String>,
}

/// Réponse à une question d'AskUserQuestion : un label, ou plusieurs (multi-sélection).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export)]
pub enum Answer {
    One(String),
    Many(Vec<String>),
}

/// Raison d'une question ignorée (`annotations[q].unanswered`, `t10`).
/// Les trois valeurs admises par la capacité `ask_user_question_unanswered_v1`
/// (`sdk.d.ts`, `capabilities`) ; un hôte strict refuse toute autre valeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SkipReason {
    Skipped,
    /// « Chat about this » : l'utilisateur répond dans la conversation.
    /// Valeur du protocole au participe (`replied_in_chat`), d'où le `rename`.
    #[serde(rename = "replied_in_chat")]
    ReplyInChat,
    Dismissed,
}

/// Entrée de `list_sessions` (lecture des transcripts, section 1.8).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionSummary {
    pub id: String,
    pub title: Option<String>,
    pub last_prompt: Option<String>,
    #[ts(type = "number")]
    pub modified: u64,
    #[ts(type = "number")]
    pub size_bytes: u64,
    pub entrypoint: Option<String>,
}

/// Réponse de `stop_session`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExitInfo {
    pub code: Option<i32>,
    /// Vrai si le processus a dû être tué (Job Object) faute de sortie dans le délai.
    pub killed: bool,
}

/// Réponse de `get_diagnostics`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Diagnostics {
    pub claude_version: Option<String>,
    pub expected_version: String,
    pub claude_path: Option<String>,
    pub capabilities: Vec<String>,
    pub log_path: Option<String>,
    pub stderr_tail: Vec<String>,
    /// Types et sous-types inconnus ignorés par le réducteur (plan 1.9).
    #[ts(type = "number")]
    pub unknown_count: u64,
}

/// Réponse de `get_launch_info` (ajout au plan : l'interface doit connaître le
/// dossier de projet passé en argument, `<app> .`).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LaunchInfo {
    /// Dossier de projet : premier argument de l'app, sinon dossier courant.
    pub cwd: String,
    /// J11 (décision 11) : vrai si `cwd` vient d'un argument valide
    /// (`<app> .`, `<app> <chemin>`) ; faux sans argument, l'interface ouvre
    /// alors le sélecteur des projets récents (`list_projects`).
    pub cwd_from_args: bool,
    /// J11 : argument donné mais inutilisable (dossier absent…) ; `cwd` est
    /// alors le dossier courant et `cwd_from_args` vaut `false`.
    pub launch_error: Option<String>,
    pub claude_path: Option<String>,
    pub expected_version: String,
    /// J17 : état de l'interface rendu par un redémarrage pour mise à jour
    /// du cœur (`--restored <id>`, `restart.json`) ; `None` au lancement
    /// normal.
    pub restored: Option<RestartState>,
}

/// J17 : onglet de conversation à rouvrir après un redémarrage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RestartTab {
    /// Session de l'hôte (rattachement) ; `None` : onglet sur le sélecteur.
    pub session: Option<SessionKey>,
    /// `session_id` du CLI, pour `--resume` si la session n'est plus dans
    /// l'hôte (repli : hôte modifié, ou hôte arrêté).
    pub cli_session_id: Option<String>,
    pub cwd: Option<String>,
    /// Saisie en cours.
    pub draft: String,
    /// Historique ↑↓ des envois.
    pub sent: Vec<String>,
}

/// J17 : ce que l'interface confie au cœur avant un redémarrage
/// (`prepare_restart`) et retrouve au lancement suivant
/// (`LaunchInfo::restored`), plafonné à 1 Mo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RestartState {
    /// Onglets de conversation, dans l'ordre de la barre.
    pub tabs: Vec<RestartTab>,
    /// Indice de l'onglet actif dans `tabs`.
    pub active: u32,
    /// Reste de l'état de l'interface (`UiSnapshot` : agents dépliés, vue
    /// détaillée…), JSON choisi par l'interface, opaque pour le cœur.
    pub ui: String,
}

/// J17 : compilation du cœur en arrière-plan après une « relance requise »
/// (`UiInfo::core_update`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export)]
pub enum CoreUpdateStatus {
    /// Rien à compiler.
    Idle,
    /// Compilation de `commit` en cours (depuis `since`, ms epoch).
    Building {
        commit: String,
        #[ts(type = "number")]
        since: u64,
    },
    /// Exe prêt : bouton « Redémarrer ». `reattach` : même hôte (les
    /// sessions continuent) ; faux : repli (attente du repos, puis
    /// `--resume`).
    Ready { commit: String, reattach: bool },
    /// Redémarrage demandé en repli : attente du repos de toutes les
    /// sessions depuis `since` ; « Redémarrer quand même » permis après
    /// `force_after_ms`.
    WaitingIdle {
        commit: String,
        #[ts(type = "number")]
        since: u64,
        #[ts(type = "number")]
        force_after_ms: u64,
    },
    /// Remplacement de l'exe et relance en cours.
    Installing { commit: String },
    /// Échec (compilation, place disque, remplacement) : l'app actuelle
    /// continue ; `core_build_retry` relance.
    Failed { commit: String, reason: String },
}

/// Entrée de `list_projects` (J11, plan 1.8, décision 11) : un sous-dossier
/// de `~/.claude/projects` qui contient au moins un transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectSummary {
    /// Nom du dossier (cwd encodé, non réversible).
    pub encoded: String,
    /// Vrai chemin, lu dans le champ `cwd` du transcript le plus récent ;
    /// `None` si aucun transcript n'en contient.
    pub path: Option<String>,
    /// `path` existe encore (sinon : grisé dans le sélecteur). Vrai sans
    /// vérification pour un chemin réseau (voir `exists_checked`).
    pub exists: bool,
    /// Faux si l'existence n'a pas été testée : chemin réseau
    /// (`\\serveur\…`), dont le test peut bloquer longtemps. Le sélecteur
    /// l'affiche « non vérifié » et le laisse choisir.
    pub exists_checked: bool,
    /// Date (ms depuis l'epoch) du transcript le plus récent.
    #[ts(type = "number")]
    pub last_used: u64,
    pub session_count: u32,
}

/// Réponse de `load_history` (J11, décision 9) : l'historique relu dans le
/// transcript, en `CoreEvent` déjà réduits (même réducteur que le flux,
/// messages utilisateur d'origine `History`), numérotés à partir de 0 et
/// horodatés avec le `timestamp` des lignes. Aucun `status` n'y figure.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HistoryLoaded {
    pub session_id: String,
    pub events: Vec<super::events::CoreEvent>,
    /// Lignes non vides du transcript.
    pub lines: u32,
    /// Lignes passées au réducteur (`user`, `assistant`, `system` utiles).
    pub used: u32,
    /// Lignes ignorées : types sans affichage, messages internes.
    pub ignored: u32,
    /// Parmi `ignored`, lignes d'un type inconnu du lecteur.
    pub unknown: u32,
    /// Éléments inconnus vus par le réducteur (blocs, sous-types).
    pub unknown_elements: u32,
    /// Lignes illisibles (JSON invalide, trop longues) : notice
    /// `history_damaged` en fin d'`events`.
    pub bad: u32,
    /// Lignes `isSidechain: true` du fichier principal (ignorées).
    pub sidechain: u32,
    /// La dernière ligne est inachevée (transcript tronqué ou en cours
    /// d'écriture) ; elle est ignorée sans avertissement.
    pub truncated: bool,
    /// Fils de sous-agents `subagents/agent-*.jsonl` présents (non relus).
    pub subagent_threads: u32,
    /// Début du transcript non relu (seuls les 20 derniers Mo le sont) :
    /// lignes et octets omis. Notice Info `history_truncated` en tête
    /// d'`events` quand ils sont non nuls.
    pub omitted_lines: u32,
    #[ts(type = "number")]
    pub omitted_bytes: u64,
    /// Chaînes raccourcies à 64 ko (« … [tronqué] ») : contenus de
    /// `tool_result`, `meta` (`toolUseResult`), entrées d'outils, textes.
    pub clipped: u32,
    /// Événements les plus anciens retirés pour garder la réponse sous son
    /// plafond (coupure au début d'un message utilisateur).
    pub dropped_events: u32,
}

/// Erreurs des commandes, sérialisées `{ kind, message? }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, thiserror::Error)]
#[serde(tag = "kind", content = "message", rename_all = "snake_case")]
#[ts(export)]
pub enum CoreError {
    #[error("claude.exe introuvable : {0}")]
    ClaudeNotFound(String),
    #[error("échec du démarrage : {0}")]
    SpawnFailed(String),
    #[error("dossier de travail invalide : {0}")]
    BadCwd(String),
    #[error("argument invalide : {0}")]
    InvalidArgument(String),
    #[error("aucune session en cours")]
    NotRunning,
    #[error("une question attend une réponse")]
    QuestionPending,
    #[error("délai dépassé : {0}")]
    Timeout(String),
    #[error("refusé par le CLI : {0}")]
    Rejected(String),
    #[error("requête inconnue : {0}")]
    UnknownRequest(String),
    #[error("non pris en charge : {0}")]
    Unsupported(String),
    #[error("entrée/sortie : {0}")]
    Io(String),
    #[error("transcript illisible : {0}")]
    TranscriptFormat(String),
    /// J14, étape 0 : commande du contrat pas encore implémentée (le message
    /// est le nom de la commande).
    #[error("pas encore implémenté : {0}")]
    NotImplemented(String),
}

/// Alias pratique pour les réponses aux questions.
pub type Answers = BTreeMap<String, Answer>;

// --- J14 : auto-amélioration (spec, décisions 15 à 19) ------------------------

/// Rôle d'une session dans l'app : la session de l'utilisateur, ou la session
/// `claude.exe` dédiée à une amélioration (`improve_start`), lancée par le
/// cœur dans un worktree du clone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SessionRole {
    Main,
    Improve,
}

/// Entrée de `attach_sessions` : tout ce qu'il faut à une interface
/// (re)chargée pour reconstruire une session vivante à l'identique. `events`
/// est le journal complet des `CoreEvent` émis depuis le démarrage (`seq`
/// continus à partir de 0) ; `history` est l'historique repris tel que l'a
/// renvoyé le premier `load_history`, à appliquer avant `events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionResync {
    pub session: SessionKey,
    pub role: SessionRole,
    pub cwd: String,
    pub pid: u32,
    /// `session_id` du CLI passé à `--resume`, s'il y en a un.
    pub resumed_from: Option<String>,
    pub history: Option<HistoryLoaded>,
    pub events: Vec<super::events::CoreEvent>,
    /// Faux si le processus est déjà sorti (son `exited` est dans `events`).
    pub running: bool,
}

/// D'où vient l'interface affichée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum UiSource {
    /// Interface embarquée dans l'exe (repli, ou aucune version sur disque).
    Embedded,
    /// `%LOCALAPPDATA%\orchestrator\ui\<hash>\`.
    Disk,
}

/// État du clone du dépôt source de l'app (décision 16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export)]
pub enum RepoStatus {
    /// Pas encore examiné (démarrage).
    Unknown,
    /// Clonage en cours.
    Cloning { path: String },
    /// Clone utilisable : `/ameliorer` est permis.
    Ready {
        path: String,
        url: String,
        /// Tête de `main` dans le clone.
        head: String,
    },
    /// `/ameliorer` désactivé (git, Node, npm ou clé SSH absents, pas de
    /// réseau, dossier non inscriptible…) ; `reason` est affichée.
    Disabled { reason: String },
}

/// Réponse de `get_ui_info` et de `ui_rollback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UiInfo {
    pub source: UiSource,
    /// Hash du commit de l'interface affichée (`None` : interface embarquée).
    pub active_hash: Option<String>,
    /// Version à laquelle `ui_rollback` reviendrait.
    pub previous_hash: Option<String>,
    /// Commit à partir duquel l'exe a été compilé (`unknown` si inconnu).
    pub build_commit: String,
    /// Empreinte du contrat de l'exe (liaisons TS, capability, `build.rs`) :
    /// une interface d'empreinte différente n'est jamais activée.
    pub contract: String,
    /// Commit fusionné qui attend une relance (cœur Rust modifié, décision 18).
    pub restart_required: Option<String>,
    pub repo: RepoStatus,
    /// Amélioration en cours, ou la dernière terminée.
    pub improve: Option<ImproveStatus>,
    /// Envoi des branches `auto/…` sur le dépôt distant (propriétaire de
    /// l'app seulement, décision 16) ; `off` pour tous les autres.
    pub push: PushStatus,
    /// J17 : compilation du cœur en arrière-plan et redémarrage.
    pub core_update: CoreUpdateStatus,
    /// J17 : hôte de sessions (bandeau même sans session ouverte) ; `None` :
    /// sessions dans l'app par choix (développement, `ORCHESTRATOR_SESSIONS=local`).
    pub host: Option<HostState>,
}

/// J17 : état de l'hôte de sessions vu par l'app (`get_ui_info`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export)]
pub enum HostState {
    /// Choix du backend en cours (connexion ou lancement de l'hôte).
    Connecting,
    /// Sessions principales dans l'hôte `pid`.
    Connected { pid: u32 },
    /// Hôte d'une autre version de protocole : aucune commande, sessions
    /// dans l'app.
    Incompatible {
        pid: u32,
        proto: u32,
        reason: Option<String>,
    },
    /// Pipe coupé (hôte arrêté ou planté) ; reconnexion à la commande
    /// suivante.
    Lost { reason: String },
    /// Une autre fenêtre de l'app a pris la main sur l'hôte.
    Replaced,
    /// Hôte injoignable au démarrage : sessions dans l'app (elles ne
    /// survivront pas à un redémarrage). `refused` : image de l'hôte non
    /// reconnue.
    Unavailable { reason: String, refused: bool },
}

/// Envoi des améliorations fusionnées sur le dépôt distant (décision 16) :
/// réservé au propriétaire (réglage `push` de `config.json`), et seulement
/// si GitHub lui accorde le droit d'écriture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export)]
pub enum PushStatus {
    /// Réglage `push` absent ou faux (cas de tous les utilisateurs sauf le
    /// propriétaire) : rien n'est envoyé, rien n'est affiché.
    Off,
    /// Réglage présent : droit d'écriture en cours de vérification.
    Checking,
    /// Droit d'écriture vérifié : la branche `auto/…` d'une amélioration
    /// fusionnée est envoyée sur `url`.
    Enabled { url: String },
    /// Réglage présent mais envoi désactivé (pas de droit d'écriture,
    /// clone indisponible…) ; `reason` est lisible.
    Disabled { reason: String },
}

/// Envoi de la branche d'une amélioration fusionnée (`ImproveStatus::push`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export)]
pub enum PushResult {
    /// Envoi en cours (après la fusion locale).
    Pushing { branch: String },
    /// Branche `auto/…` envoyée sous le même nom. `main` : envoi de `main`
    /// qui suit (J17, avance rapide seulement) ; `None` : pas tenté.
    Pushed {
        branch: String,
        main: Option<MainPushResult>,
    },
    /// Fusionnée localement, envoi échoué : la fusion reste acquise et
    /// l'envoi est retenté au cycle suivant et au prochain démarrage.
    Failed { branch: String, reason: String },
}

/// J17 : envoi de `main` du clone après celui de la branche `auto/…`
/// (`<commit>:refs/heads/main`, jamais forcé).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export)]
pub enum MainPushResult {
    /// `main` distant avancé jusqu'à `commit`.
    Pushed { commit: String },
    /// Pas envoyé : `main` distant a divergé (n'est pas un ancêtre du
    /// commit), ou refus du dépôt (branche protégée…) ; `reason` lisible.
    Rejected { reason: String },
    /// Échec passager (réseau, délai) : retenté au cycle suivant.
    Failed { reason: String },
}

/// Étape d'une amélioration (décision 17).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ImproveStep {
    /// Création du worktree et de la branche.
    Preparing,
    /// Session `claude.exe` dédiée au travail (tour demandé par l'utilisateur).
    Working,
    /// Tour de correction automatique : un contrôle ou un test a échoué et
    /// l'erreur a été renvoyée à la session (`ImproveStatus::attempt`).
    Fixing,
    /// En attente de l'utilisateur (message ou « Valider ») ; raison dans
    /// `ImproveStatus::waiting`.
    AwaitingUser,
    /// Contrôles : arbre propre, commits sur la branche, fichiers permis.
    Checking,
    Testing,
    Building,
    /// Interface prête : attente que la session principale soit au repos.
    WaitingIdle,
    /// Rechargement et attente du signal « prêt » (5 s).
    Switching,
    /// Fusion fast-forward faite (fin).
    Merged,
    /// Fusionnée, cœur Rust modifié : relance requise (fin).
    RestartRequired,
    /// Échec (fin) : version précédente gardée, branche non fusionnée.
    Failed,
    /// Annulée par `improve_cancel` (fin).
    Cancelled,
    /// Retour arrière par `ui_rollback` (fin).
    RolledBack,
}

/// Avancement d'une amélioration : émis en événement global Tauri
/// [`IMPROVE_EVENT`] (il survit au rechargement de l'interface) et repris
/// dans `UiInfo::improve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImproveStatus {
    pub id: String,
    /// `auto/<AAAAMMJJ-HHMM>-<sujet>`.
    pub branch: String,
    /// Demande de l'utilisateur (texte après `/ameliorer`).
    pub request: String,
    pub step: ImproveStep,
    /// Session dédiée (rôle `Improve`), dès qu'elle existe.
    pub session: Option<SessionKey>,
    /// Tête de la branche, dès qu'un commit existe.
    pub commit: Option<String>,
    /// Précision lisible (test en échec, raison d'un échec…).
    pub detail: Option<String>,
    /// Envoi de la branche après la fusion (`None` : pas d'envoi, cas de
    /// tous les utilisateurs sauf le propriétaire).
    pub push: Option<PushResult>,
    /// Heure de la dernière transition (ms depuis l'epoch).
    #[ts(type = "number")]
    pub t: u64,
    /// Tours de correction automatique faits depuis le dernier message de
    /// l'utilisateur (0 à `max_attempts`).
    pub attempt: u32,
    /// Plafond des tours de correction automatique
    /// (`selfupdate::MAX_AUTO_ATTEMPTS`).
    pub max_attempts: u32,
    /// Tours de session terminés depuis le début du cycle (0 avant le
    /// premier).
    pub turn: u32,
    /// Raison de l'attente quand `step` vaut `AwaitingUser`, sinon `None`.
    pub waiting: Option<ImproveWaiting>,
}

/// Pourquoi un cycle attend l'utilisateur (`ImproveStep::AwaitingUser`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ImproveWaiting {
    /// Tour terminé sans nouveau commit (question posée en texte, demande
    /// impossible…) : rien à tester.
    NoNewCommit,
    /// Tour interrompu par l'utilisateur (Échap).
    Interrupted,
    /// Les tours de correction automatique sont épuisés.
    AttemptsExhausted,
    /// La session s'est arrêtée avant la fin de son tour, ou a dépassé son
    /// délai.
    SessionStopped,
}

/// Nom de l'événement global Tauri qui porte un [`ImproveStatus`].
pub const IMPROVE_EVENT: &str = "improve_status";

// --- J18 : accès mobile (Remote Control de claude.ai/code) --------------------

/// Corps de la commande `remote_control` : la `control_request` non
/// documentée `remote_control` du CLI (essais du 2026-11-23, plan J18).
/// L'activation envoie toujours `keep_session_on_exit: true` (la session
/// claude.ai survit à l'arrêt du `claude.exe`, pour la reconnexion).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RemoteControlRequest {
    /// `true` : exposer la session ; `false` : couper (la session reste
    /// listée sur claude.ai, « déconnectée », et n'accepte plus de message).
    pub enabled: bool,
    /// Nom affiché sur claude.ai (« <projet> · <titre> ») ; ignoré à la
    /// coupure.
    pub name: Option<String>,
    /// `bridge_session_id` (`cse_…`) d'une exposition précédente de la même
    /// conversation : reconnexion à la même session claude.ai.
    pub reattach_session_id: Option<String>,
}

/// Réponse de `remote_control`. À la coupure, le CLI répond un succès vide :
/// tous les champs sont `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BridgeInfo {
    /// `https://claude.ai/code/session_…` : lien à ouvrir sur le mobile.
    pub session_url: Option<String>,
    pub connect_url: Option<String>,
    pub environment_id: Option<String>,
    /// `cse_…` : à garder pour `reattach_session_id`.
    pub bridge_session_id: Option<String>,
    #[ts(type = "number | null")]
    pub bridge_epoch: Option<u64>,
}

/// État du pont d'une session (`EventBody::Bridge`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum BridgeState {
    /// `remote_control` envoyé, pas encore de réponse.
    Connecting,
    /// `system/bridge_state` `ready` : session visible sur claude.ai.
    Ready,
    /// `system/bridge_state` `connected` : un client claude.ai est branché.
    Connected,
    /// Pont perdu (`bridge_state` autre, ou fin du processus).
    Disconnected,
    /// Coupé à la demande (`enabled: false` accepté).
    Off,
    /// Activation refusée ou en échec (`error` de l'événement).
    Failed,
}

// --- J19 : formulaire dynamique natif (spec, décision 27) ---------------------

/// Réponse de l'utilisateur à une question d'un formulaire (commande
/// `form_answer`). Chaque réponse devient un message pour l'agent au format
/// du skill `formulaire-dynamique` (`[CHOIX] id : … ·m:<mid>`).
///
/// `version` : version de la question **affichée** quand l'utilisateur a
/// répondu (`FormQuestion::version`). Si l'agent a publié une autre version
/// entre-temps, la réponse est refusée (« question modifiée, réponse à
/// redonner ») : elle ne passe jamais pour une réponse à la nouvelle
/// version. Refusée aussi pour une question masquée par sa condition `si`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[ts(export)]
pub enum FormAnswer {
    /// Réponse unique : `[CHOIX] q : A (titre). Détail : note`.
    Choix {
        q: String,
        version: u32,
        cle: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        note: Option<String>,
    },
    /// Réponse multiple : `[CHOIX] q : A (…), C (…)` (au moins `min`, 1
    /// par défaut, au plus `max`).
    Multiple {
        q: String,
        version: u32,
        cles: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        note: Option<String>,
    },
    /// Classement : `[CHOIX] q : classement C (…) > A (…) > B (…)`.
    Classement {
        q: String,
        version: u32,
        ordre: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        note: Option<String>,
    },
    /// Échelle : `[CHOIX] q : 36 px` (valeur dans les bornes, alignée sur
    /// `pas`, 1 par défaut, à partir de `min`).
    Echelle {
        q: String,
        version: u32,
        valeur: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        note: Option<String>,
    },
    /// `[COMBINAISON] q : A + C. Détail : A → … ; C → …`.
    Combinaison {
        q: String,
        version: u32,
        cles: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        detail: Option<String>,
    },
    /// « Choisis pour moi » : `[DÉCIDE] q : choisis pour moi`.
    Decide { q: String, version: u32 },
    /// Aucune option ne convient (pas une réponse).
    Aucune {
        q: String,
        version: u32,
        texte: String,
    },
    /// Question ou demande de modification (pas une réponse).
    Demande {
        q: String,
        version: u32,
        texte: String,
    },
    /// Note libre sur une question (pas une réponse).
    Note {
        q: String,
        version: u32,
        texte: String,
    },
    /// Synthèse validée : `[FIN] n/m décisions validées. Remarque finale : …`.
    Fin {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        remarque: Option<String>,
    },
}

impl FormAnswer {
    /// Question visée et version vue par l'utilisateur ; `None` pour `Fin`.
    pub fn target(&self) -> Option<(&str, u32)> {
        match self {
            FormAnswer::Choix { q, version, .. }
            | FormAnswer::Multiple { q, version, .. }
            | FormAnswer::Classement { q, version, .. }
            | FormAnswer::Echelle { q, version, .. }
            | FormAnswer::Combinaison { q, version, .. }
            | FormAnswer::Decide { q, version }
            | FormAnswer::Aucune { q, version, .. }
            | FormAnswer::Demande { q, version, .. }
            | FormAnswer::Note { q, version, .. } => Some((q.as_str(), *version)),
            FormAnswer::Fin { .. } => None,
        }
    }
}
