//! Commandes Tauri (plan 1.5). Noms d'arguments en `snake_case` côté JS.
//!
//! J11 : `list_projects`, `list_sessions` et `load_history` lisent les
//! transcripts du CLI (module `sessions`, lecture seule).
//!
//! J17 (étape B) : les commandes de sessions principales passent par
//! [`SessionBackend`] : l'hôte de sessions ([`RemoteBackend`]) s'il est
//! branché ([`AppState::choose_backend`]), sinon l'app elle-même
//! ([`AppState`], mode local : secours et développement). Les sessions
//! d'amélioration restent dans l'app. Contrat vu du JS inchangé.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tauri::ipc::Channel;
use tauri::State;

use super::backend::{BackendKind, SessionBackend};
use super::events::{CoreEvent, EventBody, NoticeLevel};
use super::remote::RemoteBackend;
use super::types::{
    Answers, BridgeInfo, CoreError, Diagnostics, ExitInfo, FormAnswer, HistoryLoaded, InterruptAck,
    LaunchInfo, ProjectSummary, RemoteControlRequest, SessionKey, SessionResync, SessionRole,
    SessionStarted, SessionSummary, SkipReason,
};
use crate::host::client::{ClientConfig, HostStatus};
use crate::host::proto::StartMain;
use crate::host::registry::validate_remote_control;
use crate::process::locate::{display_path, locate_claude, EXPECTED_CLAUDE_VERSION};
use crate::process::spawn::LaunchOptions;
use crate::process::supervisor::{now_ms, Attachment, Outlet, Session, SessionConfig, TurnWait};
use crate::selfupdate::TurnEnd;
use crate::state::batcher::Sink;

/// Délai après lequel une session détachée (interface rechargée ou fermée)
/// et pas rattachée est fermée (J14, décision 15 ; esprit de J6).
pub const DETACH_GRACE: Duration = Duration::from_secs(60);

/// Jalon J16 : code de la `notice` émise dans la conversation d'un cycle
/// juste avant l'arrêt voulu du processus d'un tour. L'`exited` (et le
/// `status` `exited`) qui suit est attendu : l'interface ne le montre pas
/// comme une erreur. `detail` : `{"turn": n, "end": "done" | "interrupted"
/// | "timeout" | "cancelled", "pid": p}`.
pub const IMPROVE_TURN_END: &str = "improve.turn_end";

/// Interruption acceptée sans fin de tour dans ce délai (deux fois
/// `SessionConfig::interrupt_result_timeout` : 10 s par défaut) : le
/// processus du tour est tué, le tour finit par [`TurnEnd::Interrupted`].
pub const IMPROVE_INTERRUPT_KILL: Duration = Duration::from_secs(10);

/// Attente maximale de l'arrêt effectif du processus d'un tour (après
/// `Session::stop`, qui ferme stdin puis termine le Job).
pub const IMPROVE_STOP_WAIT: Duration = Duration::from_secs(30);

/// Jalon J16 : conversation d'un cycle d'amélioration. Un journal
/// ([`Outlet`]) à clé stable (l'`id` du cycle), où émettent tous les
/// processus successifs de la session dédiée (un par tour) : `seq` continus,
/// un seul fil. Rendue par `attach_sessions` tant qu'elle existe, même
/// entre deux tours (aucun processus), jusqu'à `improve_dismiss`.
pub struct ImproveConversation {
    pub key: SessionKey,
    pub outlet: Arc<Outlet>,
    /// Création (ms) : ordre dans `attach_sessions`.
    pub started_at: u64,
    cwd: Mutex<PathBuf>,
    /// Processus du tour en cours.
    current: Mutex<Option<Arc<Session>>>,
    /// Pid du dernier processus lancé (0 avant le premier).
    last_pid: AtomicU32,
    /// Processus lancés (un par tour).
    launches: AtomicU32,
    /// Tours terminés dans le journal au début du tour en cours.
    turn_base: AtomicU64,
    /// Le tour en cours a été interrompu (`interrupt_improve_turn`).
    interrupted: AtomicBool,
    /// Délai avant de tuer un tour interrompu qui ne finit pas.
    kill_after: Mutex<Duration>,
}

impl ImproveConversation {
    /// Processus du tour en cours, s'il tourne.
    pub fn current(&self) -> Option<Arc<Session>> {
        self.current
            .lock()
            .unwrap()
            .clone()
            .filter(|s| s.is_running())
    }

    /// Processus lancés depuis la création.
    pub fn launches(&self) -> u32 {
        self.launches.load(Ordering::SeqCst)
    }

    /// Pid du dernier processus lancé (0 avant le premier).
    pub fn last_pid(&self) -> u32 {
        self.last_pid.load(Ordering::SeqCst)
    }

    fn resync(&self, sink: Sink, page_gen: u64) -> SessionResync {
        let events = self.outlet.attach(sink, page_gen);
        SessionResync {
            session: self.key.clone(),
            role: SessionRole::Improve,
            cwd: display_path(&self.cwd.lock().unwrap()),
            pid: self.last_pid(),
            resumed_from: None,
            history: None,
            events,
            running: self.current().is_some(),
        }
    }

    /// Ligne d'état `notice` dans le fil.
    pub fn notice(&self, level: NoticeLevel, code: &str, message: &str) {
        self.notice_with(level, code, message, None);
    }

    /// `notice` avec `detail`.
    pub fn notice_with(
        &self,
        level: NoticeLevel,
        code: &str,
        message: &str,
        detail: Option<serde_json::Value>,
    ) {
        self.outlet.emit(
            EventBody::Notice {
                level,
                code: code.into(),
                message: message.into(),
                detail,
            },
            now_ms(),
        );
    }

    /// `improve.turn_end` juste avant l'arrêt voulu du processus `s`.
    fn turn_end_notice(&self, s: &Session, end: &str) {
        let (level, message) = match end {
            "done" => (NoticeLevel::Info, "tour terminé : session en pause"),
            "interrupted" => (NoticeLevel::Info, "tour interrompu : session en pause"),
            "timeout" => (NoticeLevel::Warn, "tour trop long : session arrêtée"),
            _ => (NoticeLevel::Info, "session arrêtée"),
        };
        self.notice_with(
            level,
            IMPROVE_TURN_END,
            message,
            Some(json!({ "turn": self.outlet.turns(), "end": end, "pid": s.pid })),
        );
    }
}

/// Arrête le processus d'un tour si le futur de `run_improve_turn` est
/// abandonné (annulation du cycle) : `notice` `improve.turn_end` (`end` :
/// `cancelled`) puis arrêt dans une tâche ; l'arrêt effectif est attendu par
/// [`AppState::stop_improve_turn`].
struct TurnGuard {
    conv: Arc<ImproveConversation>,
    session: Arc<Session>,
    sessions: SessionMap,
    last: Arc<Mutex<Option<Arc<Session>>>>,
    armed: bool,
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if self.session.is_running() {
            self.conv.turn_end_notice(&self.session, "cancelled");
        }
        let (conv, s, sessions, last) = (
            self.conv.clone(),
            self.session.clone(),
            self.sessions.clone(),
            self.last.clone(),
        );
        match tokio::runtime::Handle::try_current() {
            Ok(h) => {
                h.spawn(async move {
                    stop_turn_process(&conv, &s, &sessions, &last).await;
                });
            }
            Err(_) => s.kill(),
        }
    }
}

/// Arrête le processus `s` d'un tour et attend son arrêt effectif (Job
/// terminé) ; le retire de la table et de la conversation.
async fn stop_turn_process(
    conv: &ImproveConversation,
    s: &Arc<Session>,
    sessions: &SessionMap,
    last: &Mutex<Option<Arc<Session>>>,
) {
    s.stop().await;
    if s.is_running() {
        tracing::error!(
            session = %s.key.0,
            pid = s.pid,
            "processus du tour d'amélioration toujours vivant après l'arrêt : tué"
        );
        s.kill();
        if tokio::time::timeout(IMPROVE_STOP_WAIT, s.exited())
            .await
            .is_err()
        {
            tracing::error!(session = %s.key.0, pid = s.pid, "processus du tour toujours vivant");
        }
    }
    {
        let mut map = sessions.lock().unwrap();
        if map.get(&s.key).is_some_and(|x| Arc::ptr_eq(x, s)) {
            map.remove(&s.key);
        }
    }
    {
        let mut cur = conv.current.lock().unwrap();
        if cur.as_ref().is_some_and(|x| Arc::ptr_eq(x, s)) {
            *cur = None;
        }
    }
    *last.lock().unwrap() = Some(s.clone());
}

type SessionMap = Arc<Mutex<HashMap<SessionKey, Arc<Session>>>>;
/// Sessions que la fermeture différée ne touche pas (session d'amélioration
/// tenue par le cycle, même sans page rattachée).
type Protected = Arc<Mutex<HashSet<SessionKey>>>;

/// État partagé de l'app.
pub struct AppState {
    pub sessions: SessionMap,
    pub launch: LaunchInfo,
    /// Dernière session arrêtée ou morte, pour les diagnostics.
    pub last: Arc<Mutex<Option<Arc<Session>>>>,
    /// Délai de fermeture d'une session détachée ([`DETACH_GRACE`] ; les
    /// tests le raccourcissent).
    pub detach_grace: Duration,
    /// Génération de page : incrémentée à chaque (re)chargement de la
    /// webview (`close_orphans`). Un canal d'une génération passée n'est plus
    /// lu par personne : l'essai J14 montre que `Channel::send` y réussit
    /// quand même, la génération est donc la seule détection fiable.
    page_gen: Arc<AtomicU64>,
    /// Canal de la page courante, donné par `attach_sessions` : destination
    /// des sessions lancées par le cœur (rôle `Improve`).
    ui: Mutex<Option<Attachment>>,
    /// Sessions protégées de la fermeture différée ([`AppState::protect`]).
    protected: Protected,
    /// Sérialise `start_session` (lancement puis fermeture des autres
    /// sessions principales) : deux démarrages entrelacés ne se ferment pas
    /// l'un l'autre.
    pub main_start: tokio::sync::Mutex<()>,
    /// Jalon J16 : conversations des cycles d'amélioration, par clé stable
    /// (l'`id` du cycle), jusqu'à `improve_dismiss`.
    improve: Mutex<HashMap<SessionKey, Arc<ImproveConversation>>>,
    /// J17 : hôte de sessions branché ; `None` : mode local.
    remote: Mutex<Option<Arc<RemoteBackend>>>,
    /// J17 : faux pendant le choix du backend ([`AppState::begin_backend_choice`]) ;
    /// les commandes de sessions l'attendent.
    backend_ready: tokio::sync::watch::Sender<bool>,
    /// J17 : état de l'hôte quand il n'a pas été branché (incompatible,
    /// injoignable), pour le bandeau.
    host_note: Mutex<Option<HostStatus>>,
    /// J17 : un envoi à la fois par session (message, réponse à une
    /// question), dans l'ordre d'arrivée, jusqu'à sa remise.
    send_locks: Mutex<HashMap<SessionKey, Arc<tokio::sync::Mutex<()>>>>,
}

/// J17 : variable d'environnement qui force le mode des sessions
/// (`local` ou `host`) ; sans elle : hôte en release, local en debug.
pub const SESSIONS_ENV: &str = "ORCHESTRATOR_SESSIONS";

/// J17 : code de la `notice` « hôte injoignable, sessions dans l'app ».
pub const HOST_UNAVAILABLE: &str = "host.unavailable";

/// J17 : attente de la sortie d'un hôte d'une autre empreinte, vide, avant
/// de lancer celui de cet exe ([`AppState::connect_host`]).
pub const OLDER_HOST_EXIT: Duration = Duration::from_secs(5);

/// J17 : hôte connecté d'une autre empreinte que celle que cet exe lancerait
/// (production seulement : `cfg.spawn` donné).
fn older_host(r: &RemoteBackend, cfg: &ClientConfig) -> bool {
    matches!(r.status(), HostStatus::Connected { .. })
        && cfg
            .spawn
            .as_ref()
            .is_some_and(|s| !s.host_fp.eq_ignore_ascii_case(&r.host_info().host_fp))
}

/// J17 : où vivent les sessions principales.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendPolicy {
    /// Dans l'app (comme avant J17).
    Local,
    /// Dans l'hôte de sessions, lancé au besoin ; repli local s'il est
    /// injoignable ou incompatible.
    Host,
}

impl BackendPolicy {
    /// D'après [`SESSIONS_ENV`], sinon hôte en release et local en debug
    /// (`tauri dev`, tests).
    pub fn from_env() -> Self {
        match std::env::var(SESSIONS_ENV).ok().as_deref() {
            Some("local") => BackendPolicy::Local,
            Some("host") => BackendPolicy::Host,
            _ if cfg!(debug_assertions) => BackendPolicy::Local,
            _ => BackendPolicy::Host,
        }
    }
}

/// Backend choisi pour une commande.
pub enum Backend<'a> {
    Local(&'a AppState),
    Remote(Arc<RemoteBackend>),
}

impl Backend<'_> {
    pub fn get(&self) -> &dyn SessionBackend {
        match self {
            Backend::Local(s) => *s,
            Backend::Remote(r) => r,
        }
    }
}

/// Attente du repos d'une session principale remplacée avant de la fermer.
pub const MAIN_REPLACE_WAIT: Duration = Duration::from_secs(3);

/// Protection d'une session contre la fermeture différée, levée à la
/// destruction (voir [`AppState::protect`]).
pub struct Protection {
    key: SessionKey,
    protected: Protected,
}

impl Drop for Protection {
    fn drop(&mut self) {
        self.protected.lock().unwrap().remove(&self.key);
    }
}

impl AppState {
    /// `cwd` réputé passé en argument (tests et outils).
    pub fn new(cwd: PathBuf) -> Self {
        Self::with_launch(crate::sessions::LaunchDir {
            cwd,
            from_args: true,
            error: None,
        })
    }

    /// Dossier de lancement lu dans les arguments (`sessions::launch_dir_from_args`).
    pub fn with_launch(dir: crate::sessions::LaunchDir) -> Self {
        AppState {
            sessions: Arc::default(),
            launch: LaunchInfo {
                cwd: display_path(&dir.cwd),
                cwd_from_args: dir.from_args,
                launch_error: dir.error,
                claude_path: locate_claude().ok().map(|p| display_path(&p)),
                expected_version: EXPECTED_CLAUDE_VERSION.into(),
                restored: None,
            },
            last: Arc::default(),
            detach_grace: DETACH_GRACE,
            page_gen: Arc::new(AtomicU64::new(0)),
            ui: Mutex::new(None),
            protected: Arc::default(),
            main_start: tokio::sync::Mutex::new(()),
            improve: Mutex::new(HashMap::new()),
            remote: Mutex::new(None),
            backend_ready: tokio::sync::watch::channel(true).0,
            host_note: Mutex::new(None),
            send_locks: Mutex::new(HashMap::new()),
        }
    }

    /// J17 : hôte de sessions branché.
    pub fn remote(&self) -> Option<Arc<RemoteBackend>> {
        self.remote.lock().unwrap().clone()
    }

    /// J17 : branche (ou débranche) l'hôte de sessions.
    pub fn set_remote(&self, remote: Option<Arc<RemoteBackend>>) {
        *self.remote.lock().unwrap() = remote;
    }

    /// J17 : les commandes de sessions attendent la fin du choix du backend
    /// ([`AppState::choose_backend`]). À appeler avant que la page puisse
    /// appeler une commande (`setup`).
    pub fn begin_backend_choice(&self) {
        self.backend_ready.send_replace(false);
    }

    async fn ready(&self) {
        let mut rx = self.backend_ready.subscribe();
        let _ = rx.wait_for(|r| *r).await;
    }

    /// J17 : choisit où vivent les sessions principales et lève l'attente
    /// des commandes. `Host` : connexion à l'hôte (lancé au besoin) ;
    /// injoignable : local ; incompatible : `ShutdownWhenIdle`, local, et
    /// l'état reste dans [`AppState::host_status`] (bandeau).
    pub async fn choose_backend(&self, policy: BackendPolicy) -> BackendKind {
        let kind = match policy {
            BackendPolicy::Local => BackendKind::Local,
            BackendPolicy::Host => match ClientConfig::for_current_user() {
                Ok(cfg) => self.connect_host(cfg).await,
                Err(e) => {
                    tracing::warn!("hôte de sessions indisponible ({e}) : sessions dans l'app");
                    *self.host_note.lock().unwrap() = Some(HostStatus::unavailable(&e));
                    BackendKind::Local
                }
            },
        };
        self.backend_ready.send_replace(true);
        tracing::info!(?kind, "sessions principales");
        kind
    }

    /// J17 : connexion à l'hôte `cfg` ; branché s'il est compatible.
    pub async fn connect_host(&self, cfg: ClientConfig) -> BackendKind {
        let first = RemoteBackend::connect(cfg.clone()).await;
        let res = match first {
            Ok(r) if older_host(&r, &cfg) => self.retire_older_host(r, cfg).await,
            other => other,
        };
        match res {
            Ok(r) => match r.status() {
                HostStatus::Connected { pid } => {
                    self.set_remote(Some(r));
                    *self.host_note.lock().unwrap() = None;
                    BackendKind::Host { pid }
                }
                s => {
                    tracing::warn!(?s, "hôte de sessions inutilisable : sessions dans l'app");
                    if matches!(s, HostStatus::Incompatible { .. }) {
                        if let Err(e) = r.shutdown_when_idle() {
                            tracing::warn!("ShutdownWhenIdle non transmis : {e}");
                        }
                    }
                    *self.host_note.lock().unwrap() = Some(s);
                    BackendKind::Local
                }
            },
            Err(e) => {
                if matches!(e, crate::host::client::HostError::ImageRefused { .. }) {
                    tracing::error!("{e} : sessions dans l'app");
                } else {
                    tracing::warn!("hôte de sessions injoignable ({e}) : sessions dans l'app");
                }
                *self.host_note.lock().unwrap() = Some(HostStatus::unavailable(&e));
                BackendKind::Local
            }
        }
    }

    /// J17 : hôte compatible mais d'une autre empreinte (`host_fp`) que celle
    /// de cet exe : en général l'ancien hôte, vidé par un redémarrage en
    /// repli (le lanceur de mise à jour attend la connexion du nouvel exe
    /// avant de se retirer). Il lui est demandé de sortir dès qu'il n'a plus
    /// de session (`ShutdownWhenIdle`) ; sorti dans [`OLDER_HOST_EXIT`] :
    /// nouvelle connexion, qui lance l'hôte de cet exe. Sinon (sessions
    /// encore vivantes) il reste l'hôte jusqu'à ce qu'il se vide.
    async fn retire_older_host(
        &self,
        r: Arc<RemoteBackend>,
        cfg: ClientConfig,
    ) -> Result<Arc<RemoteBackend>, crate::host::client::HostError> {
        let info = r.host_info();
        tracing::info!(
            pid = info.pid,
            host_fp = %info.host_fp,
            expected = crate::build_info::HOST_FINGERPRINT,
            "hôte de sessions d'une autre empreinte : sortie demandée dès qu'il sera vide"
        );
        if let Err(e) = r.shutdown_when_idle() {
            tracing::warn!("ShutdownWhenIdle non transmis : {e}");
            return Ok(r);
        }
        // Connexion lâchée : l'ancien hôte ne compte plus ce client.
        drop(r);
        let deadline = std::time::Instant::now() + OLDER_HOST_EXIT;
        while crate::host::client::process_alive(info.pid) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if crate::host::client::process_alive(info.pid) {
            tracing::info!(
                pid = info.pid,
                "ancien hôte encore occupé : gardé jusqu'à la fin de ses sessions"
            );
        }
        RemoteBackend::connect(cfg).await
    }

    /// J17 : choix du backend abandonné (délai dépassé au démarrage) :
    /// sessions dans l'app, raison gardée pour le bandeau.
    pub fn choose_local_instead(&self, reason: String) -> BackendKind {
        self.set_remote(None);
        *self.host_note.lock().unwrap() = Some(HostStatus::Unavailable {
            reason,
            refused: false,
        });
        self.backend_ready.send_replace(true);
        BackendKind::Local
    }

    /// J17 : choix du backend terminé ([`AppState::choose_backend`]).
    pub fn backend_chosen(&self) -> bool {
        *self.backend_ready.borrow()
    }

    /// J17 : état de l'hôte pour l'interface (`UiInfo::host`) :
    /// `Connecting` pendant le choix du backend ; `None` : mode local choisi.
    pub fn host_state(&self) -> Option<crate::api::types::HostState> {
        use crate::api::types::HostState;
        if !self.backend_chosen() {
            return Some(HostState::Connecting);
        }
        self.host_status().map(|s| match s {
            HostStatus::Connected { pid } => HostState::Connected { pid },
            HostStatus::Incompatible { pid, proto, reason } => {
                HostState::Incompatible { pid, proto, reason }
            }
            HostStatus::Lost { reason } => HostState::Lost { reason },
            HostStatus::Replaced => HostState::Replaced,
            HostStatus::Unavailable { reason, refused } => {
                HostState::Unavailable { reason, refused }
            }
        })
    }

    /// J17 : état de l'hôte (branché, ou raison du mode local) ; `None` :
    /// mode local choisi.
    pub fn host_status(&self) -> Option<HostStatus> {
        match self.remote() {
            Some(r) => Some(r.status()),
            None => self.host_note.lock().unwrap().clone(),
        }
    }

    /// J17 : backend des sessions principales (après le choix).
    pub async fn backend(&self) -> Backend<'_> {
        self.ready().await;
        match self.remote() {
            Some(r) => Backend::Remote(r),
            None => Backend::Local(self),
        }
    }

    /// J17 : backend de la session `key` : une session d'amélioration
    /// reste dans l'app (qui refuse les commandes ordinaires).
    pub async fn backend_for(&self, key: &SessionKey) -> Backend<'_> {
        if self.is_improve(key) {
            return Backend::Local(self);
        }
        self.backend().await
    }

    /// Session de la table.
    pub fn get(&self, key: &SessionKey) -> Result<Arc<Session>, CoreError> {
        self.sessions
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .ok_or(CoreError::NotRunning)
    }

    /// Arrête toutes les sessions (fermeture de l'app, plan 1.9) : celles de
    /// l'app, puis celles de l'hôte s'il est branché (`StopAll` ; rien
    /// après `hold_for_restart`, J17).
    pub async fn stop_all(&self) {
        self.stop_all_local().await;
        if let Some(r) = self.remote() {
            r.stop_all().await;
        }
    }

    async fn stop_all_local(&self) {
        let all: Vec<_> = self
            .sessions
            .lock()
            .unwrap()
            .drain()
            .map(|(_, s)| s)
            .collect();
        for s in all {
            s.stop().await;
            *self.last.lock().unwrap() = Some(s);
        }
    }

    /// Ferme une session et la retire de la table ; `None` si elle n'y est
    /// plus (déjà fermée). La session reste visible des diagnostics (`last`).
    pub async fn close_session(&self, key: &SessionKey) -> Option<ExitInfo> {
        let s = self.sessions.lock().unwrap().remove(key)?;
        let info = s.stop().await;
        *self.last.lock().unwrap() = Some(s);
        Some(info)
    }

    /// Version `async` de [`AppState::detach_all`] (nom gardé de J6), pour
    /// les tests et les outils : `on_page_load` appelle `detach_all`
    /// directement depuis l'étape 5 de J14. Sens changé par J14
    /// (décision 15) : les sessions ne sont plus fermées mais **détachées** ;
    /// leurs événements ne vont plus qu'à leur journal, et la nouvelle page
    /// s'y rattache par `attach_sessions`. Une session pas rattachée après
    /// [`AppState::detach_grace`] est fermée. Renvoie le nombre de sessions
    /// détachées.
    pub async fn close_orphans(&self) -> usize {
        self.detach_all()
    }

    /// La webview (re)charge sa page : appelé directement par `on_page_load`
    /// (pas de tâche), pour que la génération avance avant que la nouvelle
    /// page puisse appeler `attach_sessions`. Contexte du runtime tokio
    /// requis (fermeture différée).
    pub fn detach_all(&self) -> usize {
        let gen = self.page_gen.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut ui = self.ui.lock().unwrap();
            if ui.as_ref().is_some_and(|a| a.page_gen < gen) {
                *ui = None;
            }
        }
        let n = self.reaper().detach_before(gen);
        // J17 : routes des sessions de l'hôte retirées, hôte prévenu.
        let n = n + self.remote().map_or(0, |r| r.detach_before(gen));
        // Conversations d'amélioration, même entre deux tours (aucun
        // processus dans la table) : détachées aussi, jamais fermées par le
        // délai (elles vivent jusqu'à `improve_dismiss`).
        for c in self.improve_conversations() {
            c.outlet.detach_before(gen);
        }
        if n > 0 {
            tracing::info!(
                sessions = n,
                page_gen = gen,
                grace_s = self.detach_grace.as_secs(),
                "rechargement de l'interface : sessions détachées, en attente de rattachement"
            );
        }
        n
    }

    /// Génération de page courante.
    pub fn page_gen(&self) -> u64 {
        self.page_gen.load(Ordering::SeqCst)
    }

    /// Destination `sink` pour la génération de page courante (tests, outils).
    pub fn attachment(&self, sink: Sink) -> Attachment {
        Attachment {
            sink,
            page_gen: self.page_gen(),
        }
    }

    fn reaper(&self) -> Reaper {
        Reaper {
            sessions: self.sessions.clone(),
            last: self.last.clone(),
            grace: self.detach_grace,
            protected: self.protected.clone(),
        }
    }

    /// Rattache toutes les sessions de la table à `page` et rend, pour
    /// chacune, de quoi la reconstruire (`attach_sessions`). Les sessions
    /// lancées ensuite par le cœur (`Improve`) partent aussi vers `page`.
    /// Ordre : du plus ancien démarrage au plus récent.
    ///
    /// Une session morte est rendue une fois (son journal finit par
    /// `exited`), puis retirée de la table : un rechargement suivant ne
    /// re-sérialise pas son journal. Une page d'une génération déjà passée
    /// (rechargée entre-temps) ne rattache rien.
    pub fn attach_all(&self, page: Attachment) -> Vec<SessionResync> {
        if page.page_gen < self.page_gen() {
            tracing::warn!(
                page_gen = page.page_gen,
                "rattachement d'une page déjà rechargée : ignoré"
            );
            return Vec::new();
        }
        *self.ui.lock().unwrap() = Some(page.clone());
        // J16 : une conversation d'amélioration est rendue une fois, par son
        // journal, qu'un processus de tour tourne (même clé dans la table)
        // ou non.
        enum Entry {
            Session(Arc<Session>),
            Improve(Arc<ImproveConversation>),
        }
        let convs = self.improve_conversations();
        let mut all: Vec<(u64, Entry)> = self
            .sessions
            .lock()
            .unwrap()
            .values()
            .filter(|s| !convs.iter().any(|c| c.key == s.key))
            .map(|s| (s.started_at, Entry::Session(s.clone())))
            .collect();
        all.extend(convs.into_iter().map(|c| (c.started_at, Entry::Improve(c))));
        all.sort_by_key(|(t, _)| *t);
        let out = all
            .iter()
            .map(|(_, x)| match x {
                Entry::Session(s) => s.resync(page.sink.clone(), page.page_gen),
                Entry::Improve(c) => c.resync(page.sink.clone(), page.page_gen),
            })
            .collect();
        self.forget_dead();
        out
    }

    fn improve_conversations(&self) -> Vec<Arc<ImproveConversation>> {
        self.improve.lock().unwrap().values().cloned().collect()
    }

    /// Jalon J16 : conversation du cycle `key`, créée au besoin (journal
    /// rattaché à la page courante, s'il y en a une). `cwd` : worktree du
    /// cycle (rendu par `attach_sessions`).
    pub fn improve_conversation(&self, key: &SessionKey, cwd: &Path) -> Arc<ImproveConversation> {
        let mut map = self.improve.lock().unwrap();
        if let Some(c) = map.get(key) {
            *c.cwd.lock().unwrap() = cwd.to_path_buf();
            return c.clone();
        }
        let outlet = Outlet::spawn(key.clone(), self.ui.lock().unwrap().clone());
        // Destination refusée (fenêtre fermée) : les processus de tour
        // éventuels suivent la règle commune (ils sont protégés pendant le
        // tour) ; le journal, lui, reste jusqu'à `improve_dismiss`.
        let reaper = self.reaper();
        outlet.set_on_detach(Arc::new(move || reaper.schedule()));
        let c = Arc::new(ImproveConversation {
            key: key.clone(),
            outlet,
            started_at: now_ms(),
            cwd: Mutex::new(cwd.to_path_buf()),
            current: Mutex::new(None),
            last_pid: AtomicU32::new(0),
            launches: AtomicU32::new(0),
            turn_base: AtomicU64::new(0),
            interrupted: AtomicBool::new(false),
            kill_after: Mutex::new(IMPROVE_INTERRUPT_KILL),
        });
        map.insert(key.clone(), c.clone());
        c
    }

    /// Conversation du cycle `key`, si elle existe.
    pub fn improve_get(&self, key: &SessionKey) -> Option<Arc<ImproveConversation>> {
        self.improve.lock().unwrap().get(key).cloned()
    }

    /// Vrai si `key` désigne une session d'amélioration (conversation d'un
    /// cycle, ou session de rôle `Improve` dans la table) : `send_message`,
    /// `interrupt`, `answer_question`… la refusent (jalon J16).
    pub fn is_improve(&self, key: &SessionKey) -> bool {
        self.improve.lock().unwrap().contains_key(key)
            || self
                .sessions
                .lock()
                .unwrap()
                .get(key)
                .is_some_and(|s| s.role == SessionRole::Improve)
    }

    /// Refus des commandes de session ordinaires sur une session
    /// d'amélioration.
    fn refuse_improve(&self, key: &SessionKey, what: &str) -> Result<(), CoreError> {
        if self.is_improve(key) {
            return Err(CoreError::InvalidArgument(format!(
                "session d'amélioration : {what} passe par l'onglet d'amélioration \
                 (improve_send, improve_interrupt)"
            )));
        }
        Ok(())
    }

    /// `notice` dans la conversation du cycle `key` ; faux si elle n'existe
    /// pas.
    pub fn improve_note(
        &self,
        key: &SessionKey,
        level: NoticeLevel,
        code: &str,
        msg: &str,
    ) -> bool {
        match self.improve_get(key) {
            Some(c) => {
                c.notice(level, code, msg);
                true
            }
            None => false,
        }
    }

    /// Jalon J16 : un tour de la session dédiée du cycle `key`, dans la
    /// conversation du cycle. Lance un processus (`resume` faux :
    /// `--session-id <key>` ; vrai : `--resume <key>`, mêmes options
    /// `opts` par ailleurs), lui envoie `message`, attend la fin du tour,
    /// émet `improve.turn_end`, puis **arrête** le processus (stdin fermé,
    /// Job terminé) et attend son arrêt effectif avant de rendre la main.
    /// Le processus est protégé de la fermeture différée pendant le tour.
    /// Futur abandonné (annulation) : arrêt dans une tâche, attendu par
    /// [`AppState::stop_improve_turn`].
    #[allow(clippy::too_many_arguments)]
    pub async fn run_improve_turn(
        &self,
        key: &SessionKey,
        exe: &Path,
        cwd: &Path,
        message: &str,
        resume: bool,
        mut opts: LaunchOptions,
        config: SessionConfig,
        timeout: Duration,
    ) -> Result<TurnEnd, CoreError> {
        let conv = self.improve_conversation(key, cwd);
        if conv.current().is_some() {
            return Err(CoreError::InvalidArgument(
                "un tour de la session d'amélioration est déjà en cours".into(),
            ));
        }
        if resume {
            opts.resume = Some(key.0.clone());
        } else {
            opts.extra_args.push("--session-id".into());
            opts.extra_args.push(key.0.clone());
        }
        self.forget_dead();
        conv.interrupted.store(false, Ordering::SeqCst);
        let before = conv.outlet.turns();
        conv.turn_base.store(before, Ordering::SeqCst);
        *conv.kill_after.lock().unwrap() = config.interrupt_result_timeout * 2;
        let s = Session::start_on(
            conv.outlet.clone(),
            exe,
            cwd,
            opts,
            SessionRole::Improve,
            config,
        )
        .await?;
        conv.launches.fetch_add(1, Ordering::SeqCst);
        conv.last_pid.store(s.pid, Ordering::SeqCst);
        *conv.current.lock().unwrap() = Some(s.clone());
        let _protect = self.protect(key);
        self.sessions.lock().unwrap().insert(key.clone(), s.clone());
        let mut guard = TurnGuard {
            conv: conv.clone(),
            session: s.clone(),
            sessions: self.sessions.clone(),
            last: self.last.clone(),
            armed: true,
        };
        let res = match s.send_message(message) {
            Err(e) => Err(e),
            Ok(()) => match s.wait_turn_end(before, timeout).await {
                TurnWait::Done(_) if conv.interrupted.load(Ordering::SeqCst) => {
                    Ok(TurnEnd::Interrupted)
                }
                TurnWait::Done(_) => Ok(TurnEnd::Done),
                TurnWait::Exited if conv.interrupted.load(Ordering::SeqCst) => {
                    Ok(TurnEnd::Interrupted)
                }
                TurnWait::Exited => Err(CoreError::Io(format!(
                    "la session dédiée s'est arrêtée avant la fin de son tour (code {:?})",
                    s.exit_code().flatten()
                ))),
                TurnWait::Timeout => Err(CoreError::Timeout(format!(
                    "session dédiée ({} min)",
                    timeout.as_secs() / 60
                ))),
            },
        };
        guard.armed = false;
        if s.is_running() {
            let end = match &res {
                Ok(TurnEnd::Done) => "done",
                Ok(TurnEnd::Interrupted) => "interrupted",
                Err(CoreError::Timeout(_)) => "timeout",
                Err(_) => "stopped",
            };
            conv.turn_end_notice(&s, end);
        }
        stop_turn_process(&conv, &s, &self.sessions, &self.last).await;
        res
    }

    /// Jalon J16 : interrompt le tour en cours du cycle `key` (Échap) ; le
    /// tour finit par [`TurnEnd::Interrupted`]. Sans fin de tour
    /// [`IMPROVE_INTERRUPT_KILL`] après l'acceptation, `improve.turn_end`
    /// (`end` : `interrupted`) puis le processus est tué (même issue).
    /// `NotRunning` s'il n'y a pas de tour en cours.
    pub async fn interrupt_improve_turn(&self, key: &SessionKey) -> Result<(), CoreError> {
        let conv = self.improve_get(key).ok_or(CoreError::NotRunning)?;
        let s = conv.current().ok_or(CoreError::NotRunning)?;
        conv.interrupted.store(true, Ordering::SeqCst);
        if let Err(e) = s.interrupt(false).await {
            if s.is_running() {
                conv.interrupted.store(false, Ordering::SeqCst);
            }
            return Err(e);
        }
        let base = conv.turn_base.load(Ordering::SeqCst);
        let wait = *conv.kill_after.lock().unwrap();
        tokio::spawn(async move {
            if s.wait_turn_end(base, wait).await == TurnWait::Timeout && s.is_running() {
                tracing::warn!(
                    session = %s.key.0,
                    "interruption sans fin de tour après {wait:?} : processus du tour tué"
                );
                // L'`exited` qui suit est attendu.
                conv.turn_end_notice(&s, "interrupted");
                s.kill();
            }
        });
        Ok(())
    }

    /// Attend l'arrêt effectif du processus du tour en cours du cycle `key`
    /// (après l'abandon de `run_improve_turn`), en l'arrêtant au besoin.
    pub async fn stop_improve_turn(&self, key: &SessionKey) {
        let Some(conv) = self.improve_get(key) else {
            return;
        };
        let cur = conv.current.lock().unwrap().clone();
        if let Some(s) = cur {
            stop_turn_process(&conv, &s, &self.sessions, &self.last).await;
        }
    }

    /// Jalon J16 : libère la conversation du cycle `key` (onglet fermé) :
    /// processus de tour éventuel arrêté, journal retiré. Faux si elle
    /// n'existait pas.
    pub async fn dismiss_improve(&self, key: &SessionKey) -> bool {
        let Some(conv) = self.improve.lock().unwrap().remove(key) else {
            return false;
        };
        let cur = conv.current.lock().unwrap().clone();
        if let Some(s) = cur {
            stop_turn_process(&conv, &s, &self.sessions, &self.last).await;
        }
        true
    }

    /// Lance une session et l'inscrit dans la table. `own` : destination
    /// propre (canal de `start_session`, avec sa génération de page) ;
    /// `None` : canal de la page courante (`attach_sessions`), ou journal
    /// seul si aucune page n'est rattachée. Une session sans destination
    /// (jamais rattachée, ou canal déjà refusé) est fermée après le délai si
    /// aucune page ne s'y rattache.
    pub async fn spawn_session(
        &self,
        role: SessionRole,
        exe: &Path,
        cwd: &Path,
        opts: LaunchOptions,
        own: Option<Attachment>,
        config: SessionConfig,
    ) -> Result<Arc<Session>, CoreError> {
        self.forget_dead();
        let key = SessionKey(uuid::Uuid::new_v4().to_string());
        let attachment = own.or_else(|| self.ui.lock().unwrap().clone());
        let session =
            Session::start_role(key.clone(), exe, cwd, opts, role, attachment, config).await?;
        // Destination refusée plus tard (fenêtre fermée) : fermeture différée.
        let reaper = self.reaper();
        session
            .outlet()
            .set_on_detach(Arc::new(move || reaper.schedule()));
        self.sessions.lock().unwrap().insert(key, session.clone());
        // Déjà sans destination (jamais rattachée, ou refusée pendant le
        // démarrage, avant l'inscription dans la table).
        if !session.outlet().is_attached() {
            self.reaper().schedule();
        }
        if role == SessionRole::Improve {
            // Fermeture sûre même si l'appelant oublie `close_session` : la
            // session sort de la table à la fin de son processus.
            let reaper = self.reaper();
            let s = session.clone();
            tokio::spawn(async move {
                s.exited().await;
                reaper.forget(&s.key);
            });
        }
        Ok(session)
    }

    /// Étape 5 (J14, décision 17) : lance la session `claude.exe` dédiée à
    /// une amélioration, dans `cwd` (le worktree), et lui envoie `prompt`.
    /// Pas de canal propre : ses événements vont à son journal et au canal
    /// de la page rattachée. Fin du tour : `Session::wait_turn_end(0, …)` ;
    /// fin du processus : `Session::wait_exit` ; arrêt :
    /// `AppState::close_session(&s.key)`.
    pub async fn start_improve(
        &self,
        cwd: &Path,
        prompt: &str,
        opts: LaunchOptions,
    ) -> Result<Arc<Session>, CoreError> {
        let exe = locate_claude().map_err(|tried| CoreError::ClaudeNotFound(tried.join(" ; ")))?;
        self.start_improve_with(&exe, cwd, prompt, opts, SessionConfig::default())
            .await
    }

    /// Comme [`AppState::start_improve`], avec l'exécutable et les délais
    /// choisis (tests avec le faux CLI).
    pub async fn start_improve_with(
        &self,
        exe: &Path,
        cwd: &Path,
        prompt: &str,
        opts: LaunchOptions,
        config: SessionConfig,
    ) -> Result<Arc<Session>, CoreError> {
        let s = self
            .spawn_session(SessionRole::Improve, exe, cwd, opts, None, config)
            .await?;
        if let Err(e) = s.send_message(prompt) {
            self.close_session(&s.key).await;
            return Err(e);
        }
        Ok(s)
    }

    /// Protège la session `key` de la fermeture différée tant que la garde
    /// rendue vit (J14, étape 5) : la session d'amélioration n'a souvent
    /// aucune page rattachée, et serait sinon fermée après
    /// [`DETACH_GRACE`] alors que le cycle l'attend. À la levée de la
    /// protection, une session toujours détachée suit la règle commune.
    pub fn protect(&self, key: &SessionKey) -> Protection {
        self.protected.lock().unwrap().insert(key.clone());
        Protection {
            key: key.clone(),
            protected: self.protected.clone(),
        }
    }

    /// Ferme les sessions principales démarrées avant `keep` (J14, étape 5).
    /// Plus appelé par `start_session` depuis les onglets (une session `Main`
    /// par onglet) ; gardé pour les outils et les tests. Avant les onglets,
    /// le cœur gardait au plus une session `Main` : l'interface n'en affichait
    /// qu'une (`mainOf` au rattachement) ; une deuxième (nouvelle session
    /// lancée à côté de la courante) continuerait sinon invisible jusqu'à la
    /// fermeture de l'app. Une session plus récente que `keep` n'est jamais
    /// fermée (démarrages entrelacés). Une session en plein tour est attendue
    /// [`MAIN_REPLACE_WAIT`] au plus ; au-delà, le tour abandonné est noté
    /// dans son journal (notice `turn_abandoned`) et au journal de l'app,
    /// puis elle est fermée. Renvoie le nombre de sessions fermées.
    pub async fn close_other_mains(&self, keep: &SessionKey) -> usize {
        let older: Vec<Arc<Session>> = {
            let map = self.sessions.lock().unwrap();
            let Some(newest) = map.get(keep).map(|s| s.started_at) else {
                return 0;
            };
            map.iter()
                .filter(|(k, s)| {
                    *k != keep && s.role == SessionRole::Main && s.started_at <= newest
                })
                .map(|(_, s)| s.clone())
                .collect()
        };
        let mut n = 0;
        for s in older {
            if s.is_running() && !s.is_idle() && !s.wait_idle(MAIN_REPLACE_WAIT).await {
                // Ce qui est abandonné : un tour, une question ou (J19) un
                // formulaire qui attend une réponse.
                use crate::process::supervisor::Busy;
                let what = match s.busy_reason() {
                    Some(Busy::Question) => "question en attente abandonnée",
                    Some(Busy::Form) => "formulaire en attente abandonné",
                    Some(Busy::Turn) | None => "tour en cours abandonné",
                };
                tracing::warn!(
                    session = %s.key.0,
                    "session principale remplacée avant le repos : {what}"
                );
                s.outlet().emit(
                    crate::api::events::EventBody::Notice {
                        level: crate::api::events::NoticeLevel::Warn,
                        code: "turn_abandoned".into(),
                        message: format!(
                            "session remplacée par une nouvelle session principale : {what}"
                        ),
                        detail: None,
                    },
                    crate::process::supervisor::now_ms(),
                );
            }
            if self.close_session(&s.key).await.is_some() {
                tracing::info!(session = %s.key.0, "session principale remplacée : fermée");
                n += 1;
            }
        }
        n
    }

    /// Attend que toutes les sessions principales soient au repos
    /// ([`AppState::main_idle`]) ; vérifié toutes les 250 ms. Sans fin
    /// propre : l'appelant borne ou annule (cycle d'amélioration).
    /// J17 : avec l'hôte branché, ses sessions aussi (`AllIdle`) ; hôte
    /// arrêté : ses sessions sont mortes, donc au repos.
    pub async fn wait_main_idle(&self) {
        loop {
            if self.main_idle() && self.remote_idle().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    async fn remote_idle(&self) -> bool {
        let Some(r) = self.remote() else {
            return true;
        };
        if !matches!(r.status(), HostStatus::Connected { .. }) {
            return true;
        }
        r.all_idle().await.unwrap_or(true)
    }

    /// Vrai si toutes les sessions principales vivantes sont au repos (pas de
    /// tour en cours, pas de question ouverte) : condition de la bascule
    /// automatique d'interface (décision 15). Vrai s'il n'y en a aucune.
    pub fn main_idle(&self) -> bool {
        self.sessions
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.role == SessionRole::Main && s.is_running())
            .all(|s| s.is_idle())
    }

    /// Retire de la table les sessions dont le processus est mort ; la plus
    /// récente reste dans `last` pour les diagnostics.
    fn forget_dead(&self) {
        let mut map = self.sessions.lock().unwrap();
        let dead: Vec<SessionKey> = map
            .iter()
            .filter(|(_, s)| !s.is_running())
            .map(|(k, _)| k.clone())
            .collect();
        for k in dead {
            if let Some(s) = map.remove(&k) {
                *self.last.lock().unwrap() = Some(s);
            }
        }
    }
}

/// Fermeture différée des sessions détachées : une session détachée depuis
/// au moins `grace` est arrêtée et retirée de la table. L'échéance se compte
/// depuis le détachement de chaque session (`Outlet::detached_for`) : une
/// passe trop tôt se reprogramme tant qu'il reste des sessions détachées.
#[derive(Clone)]
struct Reaper {
    sessions: SessionMap,
    last: Arc<Mutex<Option<Arc<Session>>>>,
    grace: Duration,
    protected: Protected,
}

impl Reaper {
    /// Détache les sessions dont la destination vient d'une génération de
    /// page antérieure à `gen`, puis programme leur fermeture.
    fn detach_before(&self, gen: u64) -> usize {
        let all: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
        let n = all.iter().filter(|s| s.outlet().detach_before(gen)).count();
        if n > 0 {
            self.schedule();
        }
        n
    }

    /// Programme des passes jusqu'à ce qu'aucune session ne soit détachée
    /// (runtime tokio requis : commandes, regroupeur).
    fn schedule(&self) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut wait = me.grace;
            loop {
                tokio::time::sleep(wait).await;
                match me.sweep().await {
                    Some(next) => wait = next,
                    None => break,
                }
            }
        });
    }

    /// Ferme les sessions détachées depuis `grace` ; renvoie l'attente avant
    /// l'échéance de la plus proche des autres sessions détachées.
    async fn sweep(&self) -> Option<Duration> {
        let mut next: Option<Duration> = None;
        let expired: Vec<Arc<Session>> = {
            let protected = self.protected.lock().unwrap().clone();
            let mut map = self.sessions.lock().unwrap();
            let mut keys = Vec::new();
            for (k, s) in map.iter() {
                if protected.contains(k) {
                    // Tenue par le cycle d'amélioration : repasser plus tard.
                    if s.outlet().detached_for().is_some() {
                        next = Some(next.map_or(self.grace, |n| n.min(self.grace)));
                    }
                    continue;
                }
                match s.outlet().detached_for() {
                    Some(d) if d >= self.grace => keys.push(k.clone()),
                    Some(d) => {
                        // Marge de 10 ms : l'échéance est passée au réveil.
                        let left = self.grace - d + Duration::from_millis(10);
                        next = Some(next.map_or(left, |n| n.min(left)));
                    }
                    None => {}
                }
            }
            keys.iter().filter_map(|k| map.remove(k)).collect()
        };
        for s in expired {
            tracing::warn!(
                session = %s.key.0,
                pid = s.pid,
                "aucune interface rattachée depuis {} s : session fermée",
                self.grace.as_secs()
            );
            s.stop().await;
            *self.last.lock().unwrap() = Some(s);
        }
        next
    }

    /// Retire une session de la table (gardée pour les diagnostics).
    fn forget(&self, key: &SessionKey) {
        if let Some(s) = self.sessions.lock().unwrap().remove(key) {
            *self.last.lock().unwrap() = Some(s);
        }
    }
}

/// Destination des événements vers un canal de l'interface, valable pour la
/// génération de page courante seulement (renvoyée avec le `Sink`) : une
/// page rechargée garde un canal où `send` réussit sans que personne ne
/// lise (essai J14), donc un canal d'une génération passée est tenu pour
/// fermé. Un envoi refusé (fenêtre fermée sans rechargement) vaut perte de
/// la page : toutes les sessions de cette génération sont détachées, y
/// compris celles qui n'émettent rien, et fermées sans rattachement dans le
/// délai.
fn channel_sink(
    events: Channel<Vec<CoreEvent>>,
    page_gen: Arc<AtomicU64>,
    reaper: Reaper,
) -> Attachment {
    let gen = page_gen.load(Ordering::SeqCst);
    let failed = Arc::new(AtomicBool::new(false));
    let sink: Sink = Arc::new(move |batch| {
        if page_gen.load(Ordering::SeqCst) != gen {
            return false;
        }
        if events.send(batch).is_ok() {
            return true;
        }
        if !failed.swap(true, Ordering::SeqCst) {
            tracing::warn!(
                page_gen = gen,
                "canal de l'interface fermé : sessions détachées"
            );
            // Les sessions de la page qui n'émettent rien sont détachées
            // aussi ; celle dont le lot vient d'échouer se détache elle-même
            // (`Outlet::deliver`, rappel `on_detach`).
            reaper.detach_before(gen + 1);
        }
        false
    });
    Attachment {
        sink,
        page_gen: gen,
    }
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_launch_info(state: State<'_, AppState>) -> LaunchInfo {
    state.launch.clone()
}

#[tauri::command(rename_all = "snake_case")]
pub async fn start_session(
    state: State<'_, AppState>,
    cwd: String,
    resume: Option<String>,
    model: Option<String>,
    patience: Option<u32>,
    events: Channel<Vec<CoreEvent>>,
) -> Result<SessionStarted, CoreError> {
    let page = channel_sink(events, state.page_gen.clone(), state.reaper());
    let started = state
        .backend()
        .await
        .get()
        .start_main(
            StartMain {
                cwd,
                resume,
                model,
                patience,
            },
            page,
        )
        .await?;
    state.announce_host_note(&started.session);
    Ok(started)
}

impl AppState {
    /// J17 : en mode local faute d'hôte, `notice` dans le fil de chaque
    /// session lancée (rien ne la porterait sinon : aucune session au moment
    /// du choix du backend) :
    /// - hôte d'une autre version : `host.incompatible` (erreur, `detail` :
    ///   « proto 2 ≠ 1 ») ;
    /// - hôte injoignable : `host.unavailable` (avertissement ; erreur si
    ///   l'hôte n'est pas reconnu), `detail` : la raison.
    ///
    /// Vrai si émise.
    pub fn announce_host_note(&self, key: &SessionKey) -> bool {
        if self.remote().is_some() {
            return false;
        }
        let note = self.host_note.lock().unwrap().clone();
        let (level, code, message, detail) = match note {
            Some(HostStatus::Incompatible { proto, .. }) => (
                NoticeLevel::Error,
                super::remote::HOST_INCOMPATIBLE,
                "hôte de sessions d'une autre version : sessions dans l'app, \
                 elles ne survivront pas à un redémarrage"
                    .to_string(),
                format!("proto {proto} ≠ {}", crate::host::proto::PROTOCOL_VERSION),
            ),
            Some(HostStatus::Unavailable { reason, refused }) => (
                if refused {
                    NoticeLevel::Error
                } else {
                    NoticeLevel::Warn
                },
                HOST_UNAVAILABLE,
                if refused {
                    "hôte non reconnu : sessions dans l'app, \
                     elles ne survivront pas à un redémarrage"
                        .to_string()
                } else {
                    "hôte de sessions injoignable : sessions dans l'app, \
                     elles ne survivront pas à un redémarrage"
                        .to_string()
                },
                reason,
            ),
            _ => return false,
        };
        let Ok(s) = self.get(key) else {
            return false;
        };
        s.outlet().emit(
            EventBody::Notice {
                level,
                code: code.into(),
                message,
                detail: Some(serde_json::Value::String(detail)),
            },
            now_ms(),
        );
        true
    }

    /// J17 : verrou d'envoi de la session `key`.
    fn send_lock(&self, key: &SessionKey) -> Arc<tokio::sync::Mutex<()>> {
        self.send_locks
            .lock()
            .unwrap()
            .entry(key.clone())
            .or_default()
            .clone()
    }

    /// J17 : corps de la commande `send_message`. Un envoi à la fois par
    /// session, dans l'ordre d'arrivée, verrou tenu jusqu'à la remise au
    /// processus ou à l'hôte : deux envois rapprochés ne s'inversent pas.
    /// Images collées écrites par l'app avant l'envoi à l'hôte.
    pub async fn send_ordered(&self, session: SessionKey, text: String) -> Result<(), CoreError> {
        let lock = self.send_lock(&session);
        let _one = lock.lock().await;
        match self.backend_for(&session).await {
            Backend::Local(s) => s.send_message(&session, &text),
            Backend::Remote(r) => {
                let text = super::pasted::materialize(&text, &super::pasted::paste_dir())?;
                r.send_message(session, text).await
            }
        }
    }

    /// J17 : corps de `answer_question`, sous le verrou d'envoi.
    pub async fn answer_ordered(
        &self,
        session: SessionKey,
        request_id: String,
        answers: Answers,
        response: Option<String>,
    ) -> Result<(), CoreError> {
        let lock = self.send_lock(&session);
        let _one = lock.lock().await;
        let b = self.backend_for(&session).await;
        b.get()
            .answer_question(session, request_id, answers, response)
            .await
    }

    /// J19 : corps de `form_answer`, sous le verrou d'envoi : la réponse
    /// peut partir au fil principal en message utilisateur (session au
    /// repos), dans l'ordre des envois.
    pub async fn form_answer_ordered(
        &self,
        session: SessionKey,
        form_id: String,
        answer: FormAnswer,
    ) -> Result<(), CoreError> {
        let lock = self.send_lock(&session);
        let _one = lock.lock().await;
        let b = self.backend_for(&session).await;
        b.get().answer_form(session, form_id, answer).await
    }

    /// J19 : corps de `form_resend`, sous le verrou d'envoi.
    pub async fn form_resend_ordered(
        &self,
        session: SessionKey,
        form_id: String,
    ) -> Result<(), CoreError> {
        let lock = self.send_lock(&session);
        let _one = lock.lock().await;
        let b = self.backend_for(&session).await;
        b.get().resend_form(session, form_id).await
    }

    /// J17 : corps de `skip_question`, sous le verrou d'envoi.
    pub async fn skip_ordered(
        &self,
        session: SessionKey,
        request_id: String,
        reason: SkipReason,
    ) -> Result<(), CoreError> {
        let lock = self.send_lock(&session);
        let _one = lock.lock().await;
        let b = self.backend_for(&session).await;
        b.get().skip_question(session, request_id, reason).await
    }

    /// Corps de `start_session` (J17 : aussi `SessionBackend::start_main`).
    /// `patience` : facteur de l'attente d'`initialize` (« Réessayer avec
    /// plus de temps », `SessionConfig::with_patience`), 1 par défaut.
    pub async fn start_main(
        &self,
        cwd: &str,
        resume: Option<String>,
        model: Option<String>,
        patience: Option<u32>,
        page: Attachment,
    ) -> Result<SessionStarted, CoreError> {
        let exe = locate_claude().map_err(|tried| CoreError::ClaudeNotFound(tried.join(" ; ")))?;
        let cwd = PathBuf::from(cwd);
        // Un démarrage à la fois.
        let _one = self.main_start.lock().await;
        let session = self
            .spawn_session(
                SessionRole::Main,
                &exe,
                &cwd,
                LaunchOptions {
                    resume,
                    model,
                    extra_args: vec![],
                    ..LaunchOptions::default()
                },
                Some(page),
                // J19 : formulaires écrits sous `%LOCALAPPDATA%\orchestrator`.
                SessionConfig::for_app().with_patience(patience.unwrap_or(1)),
            )
            .await?;
        // Onglets de l'interface : plusieurs sessions principales vivent côte à
        // côte (une par onglet) ; `close_other_mains` n'est plus appelé ici.
        // L'interface ferme la session d'un onglet fermé (`stop_session`).
        Ok(SessionStarted {
            session: session.key.clone(),
            pid: session.pid,
            claude_path: display_path(&exe),
        })
    }

    /// Corps de `load_history` (J17 : aussi `SessionBackend::history`).
    pub async fn history(
        &self,
        session: &SessionKey,
        session_id: String,
    ) -> Result<HistoryLoaded, CoreError> {
        let s = self.get(session)?;
        if let Some(h) = s.cached_history(&session_id) {
            return Ok(h);
        }
        let cwd = display_path(&s.cwd);
        let root = projects_root()?;
        let key = session.clone();
        let h = tauri::async_runtime::spawn_blocking(move || {
            let dir = crate::sessions::paths::find_project_dir(&root, &cwd)
                .ok_or_else(|| CoreError::Io(format!("aucun transcript pour le dossier {cwd}")))?;
            crate::sessions::transcript::load_history(&dir, &session_id, &key)
        })
        .await
        .map_err(|e| CoreError::Io(e.to_string()))??;
        Ok(s.keep_history(h))
    }
}

/// J17 : `async` (l'hôte répond par le pipe) ; envois d'une session dans
/// l'ordre ([`AppState::send_ordered`]).
#[tauri::command(rename_all = "snake_case")]
pub async fn send_message(
    state: State<'_, AppState>,
    session: SessionKey,
    text: String,
) -> Result<(), CoreError> {
    state.send_ordered(session, text).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn interrupt(
    state: State<'_, AppState>,
    session: SessionKey,
    cancel_queued: bool,
) -> Result<InterruptAck, CoreError> {
    let b = state.backend_for(&session).await;
    b.get().interrupt(session, cancel_queued).await
}

impl AppState {
    /// Corps de la commande `send_message` : refusée pour une session
    /// d'amélioration (jalon J16 : `improve_send`).
    pub fn send_message(&self, session: &SessionKey, text: &str) -> Result<(), CoreError> {
        self.refuse_improve(session, "l'envoi d'un message")?;
        let s = self.get(session)?;
        // Images collées : écrites dans un dossier temporaire, chemin à la
        // place du jeton (`pasted.rs`).
        let text = super::pasted::materialize(text, &super::pasted::paste_dir())?;
        s.send_message(&text)
    }

    /// Corps de la commande `interrupt` : refusée pour une session
    /// d'amélioration (jalon J16 : `improve_interrupt`).
    pub async fn interrupt(
        &self,
        session: &SessionKey,
        cancel_queued: bool,
    ) -> Result<InterruptAck, CoreError> {
        self.refuse_improve(session, "l'interruption")?;
        let s = self.get(session)?;
        s.interrupt(cancel_queued).await
    }

    /// Corps de la commande `set_model` : refusée pour une session
    /// d'amélioration (modèle fixé par `config.json`).
    pub async fn set_model(&self, session: &SessionKey, model: &str) -> Result<String, CoreError> {
        validate_model(model)?;
        self.refuse_improve(session, "le changement de modèle")?;
        let s = self.get(session)?;
        s.set_model(model).await
    }

    /// J18 : corps de la commande `remote_control` pour une session dans
    /// l'app (mode local). Refusée pour une session d'amélioration ; mêmes
    /// règles que l'hôte ([`crate::host::registry::validate_remote_control`]) ; session connue et
    /// vivante, sinon `NotRunning`.
    pub async fn remote_control(
        &self,
        session: &SessionKey,
        req: &RemoteControlRequest,
    ) -> Result<BridgeInfo, CoreError> {
        self.refuse_improve(session, "l'accès mobile")?;
        validate_remote_control(req)?;
        let s = self.get(session)?;
        if !s.is_running() {
            return Err(CoreError::NotRunning);
        }
        s.remote_control(req).await
    }

    /// Corps de la commande `answer_question` : refusée pour une session
    /// d'amélioration (`AskUserQuestion` lui est refusé).
    pub fn answer_question(
        &self,
        session: &SessionKey,
        request_id: &str,
        answers: &Answers,
        response: Option<&str>,
    ) -> Result<(), CoreError> {
        self.refuse_improve(session, "la réponse à une question")?;
        self.get(session)?
            .answer_question(request_id, answers, response)
    }

    /// J19 : corps de `form_answer` pour une session dans l'app (mode
    /// local). Session d'amélioration : refusée (pas de serveur de
    /// formulaires).
    pub fn answer_form(
        &self,
        session: &SessionKey,
        form_id: &str,
        answer: &FormAnswer,
    ) -> Result<(), CoreError> {
        self.refuse_improve(session, "la réponse à un formulaire")?;
        self.get(session)?.answer_form(form_id, answer)
    }

    /// J19 : corps de `form_resend` pour une session dans l'app.
    pub fn resend_form(&self, session: &SessionKey, form_id: &str) -> Result<(), CoreError> {
        self.refuse_improve(session, "le renvoi d'un formulaire")?;
        self.get(session)?.resend_form(form_id)
    }

    /// Corps de la commande `skip_question` : refusée pour une session
    /// d'amélioration.
    pub fn skip_question(
        &self,
        session: &SessionKey,
        request_id: &str,
        reason: SkipReason,
    ) -> Result<(), CoreError> {
        self.refuse_improve(session, "la réponse à une question")?;
        self.get(session)?.skip_question(request_id, reason)
    }

    /// Corps de la commande `stop_session` : refusée pour une session
    /// d'amélioration (son processus de tour appartient au cycle :
    /// `improve_cancel`, `improve_dismiss`).
    pub async fn stop_session(&self, session: &SessionKey) -> Result<ExitInfo, CoreError> {
        self.refuse_improve(session, "l'arrêt")?;
        self.close_session(session)
            .await
            .ok_or(CoreError::NotRunning)
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_model(
    state: State<'_, AppState>,
    session: SessionKey,
    model: String,
) -> Result<String, CoreError> {
    let b = state.backend_for(&session).await;
    b.get().set_model(session, model).await
}

/// J18 : accès mobile d'une session principale (Remote Control de
/// claude.ai/code) : activation, reconnexion (`reattach_session_id`) ou
/// coupure. L'état suit en `EventBody::Bridge` dans le flux de la session.
#[tauri::command(rename_all = "snake_case")]
pub async fn remote_control(
    state: State<'_, AppState>,
    session: SessionKey,
    req: RemoteControlRequest,
) -> Result<BridgeInfo, CoreError> {
    let b = state.backend_for(&session).await;
    b.get().remote_control(session, req).await
}

/// J18 : ouvre `url` dans le navigateur par défaut. Seules les adresses
/// `https://claude.ai/…` sont acceptées ([`validate_open_url`] ;
/// `InvalidArgument` sinon, rien n'est ouvert).
#[tauri::command(rename_all = "snake_case")]
pub async fn open_url(url: String) -> Result<(), CoreError> {
    validate_open_url(&url)?;
    tokio::task::spawn_blocking(move || shell_open(&url))
        .await
        .map_err(|e| CoreError::Io(format!("open_url : {e}")))?
}

/// J18 : longueur maximale d'une adresse ouverte par [`open_url`].
pub const OPEN_URL_MAX: usize = 2048;

/// J18 : `url` est-elle une adresse `https://claude.ai/…` ? Analyse
/// stricte, sans normalisation : préfixe exact `https://claude.ai/` (schéma
/// `https` en minuscules, hôte exactement `claude.ai`, ni identifiants ni
/// port : `@` ou `:` avant le premier `/` ne passent pas le préfixe), puis
/// seulement des caractères ASCII imprimables sans espace, sans `\` (lu
/// comme `/` par les navigateurs) ni `"<>^`{|}`, et au plus
/// [`OPEN_URL_MAX`] octets.
pub fn validate_open_url(url: &str) -> Result<(), CoreError> {
    const PREFIX: &str = "https://claude.ai/";
    let refuse = || {
        Err(CoreError::InvalidArgument(
            "seules les adresses https://claude.ai/ sont ouvertes".into(),
        ))
    };
    let Some(rest) = url.strip_prefix(PREFIX) else {
        return refuse();
    };
    if url.len() > OPEN_URL_MAX {
        return refuse();
    }
    let bad = |b: u8| !b.is_ascii_graphic() || b"\\\"<>^`{|}".contains(&b);
    if rest.bytes().any(bad) {
        return refuse();
    }
    Ok(())
}

/// Ouvre une adresse déjà validée avec le gestionnaire par défaut
/// (`ShellExecuteW`, verbe `open`). Déclaration directe de `shell32` : la
/// fonctionnalité `Win32_UI_Shell` de `windows-sys` n'est pas activée.
#[cfg(windows)]
fn shell_open(url: &str) -> Result<(), CoreError> {
    use std::ffi::c_void;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> *mut c_void;
    }
    const SW_SHOWNORMAL: i32 = 1;

    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (verb, file) = (wide("open"), wide(url));
    // SAFETY : chaînes UTF-16 terminées par 0, vivantes pendant l'appel ;
    // pointeurs nuls permis pour la fenêtre, les paramètres et le dossier.
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Succès : valeur > 32 (documentation de ShellExecuteW).
    if r as usize > 32 {
        Ok(())
    } else {
        Err(CoreError::Io(format!(
            "ouverture du navigateur impossible (ShellExecuteW : {})",
            r as usize
        )))
    }
}

#[cfg(not(windows))]
fn shell_open(_url: &str) -> Result<(), CoreError> {
    Err(CoreError::NotImplemented("open_url hors Windows".into()))
}

/// Même règle que l'argument `--model` du lancement
/// (`process::spawn::validate_launch_options`) : non vide, pas de `-` en
/// tête, ni espace ni caractère de contrôle. Sinon `InvalidArgument`, sans
/// rien envoyer au CLI.
pub fn validate_model(model: &str) -> Result<(), CoreError> {
    crate::process::spawn::validate_launch_options(&LaunchOptions {
        model: Some(model.to_string()),
        ..LaunchOptions::default()
    })
    .map_err(CoreError::InvalidArgument)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn answer_question(
    state: State<'_, AppState>,
    session: SessionKey,
    request_id: String,
    answers: Answers,
    response: Option<String>,
) -> Result<(), CoreError> {
    state
        .answer_ordered(session, request_id, answers, response)
        .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn skip_question(
    state: State<'_, AppState>,
    session: SessionKey,
    request_id: String,
    reason: SkipReason,
) -> Result<(), CoreError> {
    state.skip_ordered(session, request_id, reason).await
}

/// J19 : réponse de l'utilisateur au formulaire `form_id` (décision 27).
/// `answer.version` : version de la question affichée ; refusée
/// (`InvalidArgument`, rien n'est changé) si l'agent l'a modifiée depuis,
/// si la question est masquée (`si`) ou inconnue, si le formulaire est
/// interrompu. Le message fabriqué revient en `form_message` ; il part à
/// l'agent qui attend (`form_delivered`), sinon au fil principal en message
/// utilisateur quand la session est au repos (`user_message` d'origine `Form`).
#[tauri::command(rename_all = "snake_case")]
pub async fn form_answer(
    state: State<'_, AppState>,
    session: SessionKey,
    form_id: String,
    answer: FormAnswer,
) -> Result<(), CoreError> {
    state.form_answer_ordered(session, form_id, answer).await
}

/// J19 : renvoie au fil principal les réponses du formulaire interrompu
/// `form_id` (relu à la reprise, `form_restored`), en un message
/// utilisateur, tout de suite si la session est au repos, sinon au prochain
/// repos. `InvalidArgument` si le formulaire est inconnu, en cours ou sans
/// réponse.
#[tauri::command(rename_all = "snake_case")]
pub async fn form_resend(
    state: State<'_, AppState>,
    session: SessionKey,
    form_id: String,
) -> Result<(), CoreError> {
    state.form_resend_ordered(session, form_id).await
}

fn projects_root() -> Result<PathBuf, CoreError> {
    crate::sessions::paths::projects_root()
        .ok_or_else(|| CoreError::Io("dossier personnel introuvable (USERPROFILE)".into()))
}

/// Projets récents de `~/.claude/projects` (J11, décision 11), du plus
/// récent au plus ancien. Lecture seule.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_projects() -> Result<Vec<ProjectSummary>, CoreError> {
    let root = projects_root()?;
    tauri::async_runtime::spawn_blocking(move || crate::sessions::list::list_projects(&root))
        .await
        .map_err(|e| CoreError::Io(e.to_string()))
}

/// Sessions du projet `cwd`, de la plus récente à la plus ancienne, 200 au
/// plus (plan 1.8). Projet jamais ouvert avec le CLI : liste vide.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_sessions(cwd: String) -> Result<Vec<SessionSummary>, CoreError> {
    let root = projects_root()?;
    tauri::async_runtime::spawn_blocking(move || crate::sessions::list::list_sessions(&root, &cwd))
        .await
        .map_err(|e| CoreError::Io(e.to_string()))
}

/// Historique de la session `session_id` (décision 9), relu dans le
/// transcript du dossier de travail de la session `session` (celle lancée
/// avec `resume`). Les événements sont **renvoyés** (pas poussés dans le
/// canal) : l'interface les applique avant les événements vivants. Erreur :
/// l'interface reprend sans historique, avec un avertissement.
///
/// J14 : le premier historique chargé est gardé par la session et rendu
/// tel quel ensuite (et par `attach_sessions`) : relu plus tard, le
/// transcript contiendrait aussi les tours de la session, déjà dans son
/// journal.
#[tauri::command(rename_all = "snake_case")]
pub async fn load_history(
    state: State<'_, AppState>,
    session: SessionKey,
    session_id: String,
) -> Result<HistoryLoaded, CoreError> {
    let b = state.backend_for(&session).await;
    b.get().history(session, session_id).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn stop_session(
    state: State<'_, AppState>,
    session: SessionKey,
) -> Result<ExitInfo, CoreError> {
    state.send_locks.lock().unwrap().remove(&session);
    let b = state.backend_for(&session).await;
    b.get().stop_session(session).await
}

/// J14 (spec décision 15) : une interface (re)chargée se rattache aux
/// sessions vivantes. `events` devient le canal de toutes les sessions (les
/// `CoreEvent` portent leur `session`), y compris celles lancées par le cœur
/// (amélioration) ; la réponse donne, par session, de quoi reconstruire son
/// état (historique repris, journal des événements). Les événements émis
/// après l'instantané arrivent ensuite sur `events`, sans trou ni doublon de
/// `seq` (voir `process::supervisor::Outlet`).
///
/// `async` : une commande synchrone tourne sur le thread principal de la
/// webview ; ici la copie des journaux (≈ 5 ms pour 10 000 événements) et la
/// sérialisation de la réponse (≈ 0,1 à 0,4 s en debug) se font sur un fil
/// du runtime, l'interface reste fluide.
#[tauri::command(rename_all = "snake_case")]
pub async fn attach_sessions(
    state: State<'_, AppState>,
    ui: State<'_, crate::ui::UiHost>,
    events: Channel<Vec<CoreEvent>>,
) -> Result<Vec<SessionResync>, CoreError> {
    // La page tourne (premier appel de son montage) : le « prêt » attendu
    // a le temps du rattachement et du rejeu (`READY_ATTACH_TIMEOUT`).
    ui.page_alive();
    state.ready().await;
    let page = channel_sink(events, state.page_gen.clone(), state.reaper());
    // J17 : sessions principales de l'hôte d'abord (onglets), puis celles
    // de l'app (amélioration, ou toutes en mode local).
    let mut out = match state.remote() {
        Some(r) => r.attach_all(page.clone()).await.unwrap_or_else(|e| {
            tracing::warn!("rattachement aux sessions de l'hôte : {e}");
            Vec::new()
        }),
        None => Vec::new(),
    };
    out.extend(state.attach_all(page));
    Ok(out)
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_diagnostics(state: State<'_, AppState>) -> Diagnostics {
    let current = state.sessions.lock().unwrap().values().next().cloned();
    let s = current.or_else(|| state.last.lock().unwrap().clone());
    let mut d = Diagnostics {
        expected_version: EXPECTED_CLAUDE_VERSION.into(),
        claude_path: state.launch.claude_path.clone(),
        log_path: crate::logging::log_dir().map(display_path),
        ..Default::default()
    };
    if let Some(s) = s {
        d.claude_version = s.version();
        d.capabilities = s.capabilities();
        d.unknown_count = s.unknown_count();
        let tail = s.stderr_tail();
        d.stderr_tail = tail.iter().rev().take(50).rev().cloned().collect();
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::registry::{REATTACH_ID_MAX, REMOTE_CONTROL_NAME_MAX};

    #[test]
    fn set_model_value_is_validated_like_the_launch_argument() {
        for ok in ["haiku", "claude-sonnet-5-5", "opus[1m]"] {
            assert_eq!(validate_model(ok), Ok(()), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "--dangerously-skip-permissions",
            "haiku sonnet",
            "a\tb",
            "a\nb",
            "a\u{7f}",
        ] {
            assert!(
                matches!(validate_model(bad), Err(CoreError::InvalidArgument(_))),
                "{bad:?}"
            );
        }
    }

    fn rc(name: Option<&str>, reattach: Option<&str>) -> RemoteControlRequest {
        RemoteControlRequest {
            enabled: true,
            name: name.map(str::to_string),
            reattach_session_id: reattach.map(str::to_string),
        }
    }

    /// J18 : `name` et `reattach_session_id` (mêmes règles que l'hôte).
    #[test]
    fn remote_control_request_is_validated() {
        let at_max = "é".repeat(REMOTE_CONTROL_NAME_MAX);
        let id_max = format!("cse_{}", "a".repeat(REATTACH_ID_MAX));
        for (name, id) in [
            (None, None),
            (Some("orchestrator · Refonte de l'onglet"), None),
            (Some(at_max.as_str()), None),
            (Some("p · t"), Some("cse_01AbCdEf_9-x")),
            // Lettres d'autres écritures et emoji simples : visibles, gardés.
            (Some("projet · مرحبا · 🚀 תשובה"), None),
            (None, Some(id_max.as_str())),
        ] {
            assert_eq!(
                validate_remote_control(&rc(name, id)),
                Ok(()),
                "{name:?} {id:?}"
            );
        }
        let too_long = "a".repeat(REMOTE_CONTROL_NAME_MAX + 1);
        let id_long = format!("cse_{}", "a".repeat(REATTACH_ID_MAX + 1));
        for (name, id) in [
            (Some(""), None),
            (Some("   "), None),
            (Some(too_long.as_str()), None),
            (Some("a\nb"), None),
            (Some("a\u{1b}[31m"), None),
            (Some("a\u{7f}"), None),
            (Some("a\u{85}"), None),
            // Caractères de format (`Cf`) : invisibles, trompent l'affichage.
            (Some("projet \u{202E}txt.exe"), None),
            (Some("a\u{200B}b"), None),
            (Some("a\u{200D}b"), None),
            (Some("a\u{2066}b\u{2069}"), None),
            (Some("\u{FEFF}projet"), None),
            (Some("a\u{AD}b"), None),
            (Some("a\u{E0041}"), None),
            (None, Some("")),
            (None, Some("cse_")),
            (None, Some("cse")),
            (None, Some("session_abc")),
            (None, Some("CSE_abc")),
            (None, Some("cse_abc def")),
            (None, Some("cse_abc/../x")),
            (None, Some("cse_abc\"")),
            (None, Some("cse_é")),
            (None, Some(id_long.as_str())),
        ] {
            assert!(
                matches!(
                    validate_remote_control(&rc(name, id)),
                    Err(CoreError::InvalidArgument(_))
                ),
                "{name:?} {id:?}"
            );
        }
    }

    /// J18 : `open_url` n'accepte que `https://claude.ai/…` (validation
    /// seule : aucun navigateur ouvert).
    #[test]
    fn open_url_accepts_only_claude_ai_https() {
        for ok in [
            "https://claude.ai/",
            "https://claude.ai/code/session_01AbC",
            "https://claude.ai/code?environment=",
            "https://claude.ai/code/session_x#frag",
            // `%2F` et `@` dans le chemin : l'hôte reste claude.ai.
            "https://claude.ai/code/a%2Fb",
            "https://claude.ai/code/@evil.com",
            "https://claude.ai/code/a@b/c",
        ] {
            assert_eq!(validate_open_url(ok), Ok(()), "{ok}");
        }
        // Exactement OPEN_URL_MAX octets : accepté ; un de plus : refusé.
        let at_max = format!(
            "https://claude.ai/{}",
            "a".repeat(OPEN_URL_MAX - "https://claude.ai/".len())
        );
        assert_eq!(at_max.len(), OPEN_URL_MAX);
        assert_eq!(validate_open_url(&at_max), Ok(()));
        let over = format!("{at_max}a");
        assert!(matches!(
            validate_open_url(&over),
            Err(CoreError::InvalidArgument(_))
        ));
        let long = format!("https://claude.ai/{}", "a".repeat(OPEN_URL_MAX));
        for bad in [
            "",
            "https://claude.ai",
            "http://claude.ai/",
            "HTTPS://claude.ai/",
            "https://Claude.ai/",
            "https://claude.ai.evil.com/",
            "https://claude.ai:8443/",
            "https://claude.ai@evil.com/",
            "https://user:pw@claude.ai/",
            "https://evil.com/https://claude.ai/",
            "https://www.claude.ai/",
            " https://claude.ai/",
            "https://claude.ai/ x",
            "https://claude.ai/\\\\evil.com",
            "https://claude.ai/\"&calc",
            "https://claude.ai/a\nb",
            "https://claude.ai/é",
            "https://claude.ai/a|b",
            // Point final du nom d'hôte (FQDN) : refusé par le préfixe exact.
            "https://claude.ai./",
            "https://claude.ai.",
            "https://claude.ai/a\tb",
            "https://claude.ai/a\u{7f}b",
            "https://claude.ai/\u{202E}",
            "file:///C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "ms-settings:",
            long.as_str(),
        ] {
            assert!(
                matches!(validate_open_url(bad), Err(CoreError::InvalidArgument(_))),
                "{bad:?}"
            );
        }
    }
}
