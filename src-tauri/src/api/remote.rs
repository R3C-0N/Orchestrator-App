//! Backend distant (J17, étape B) : [`SessionBackend`] sur le pipe de l'hôte
//! de sessions (`host::client`). Les sessions principales vivent dans
//! l'hôte ; l'app ne garde que les routes de leurs événements vers les
//! canaux de la page.
//!
//! Routes : chaque session a sa destination (canal de `start_session`, puis
//! celui d'`attach_sessions` qui les remplace toutes). Les changements de
//! route se font dans le fil de lecture du pipe, au moment où la réponse
//! arrive et avant la trame suivante ([`client::Hook`]) : l'hôte prend son
//! instantané et change de destination d'un bloc, donc les événements qui
//! suivent la réponse `Attached` partent vers la nouvelle page, sans trou
//! ni doublon de `seq`. Les événements d'une session encore inconnue (lancée,
//! réponse `Started` pas encore lue) sont gardés puis rendus dans l'ordre à
//! sa route, y compris quand une page est rattachée : l'hôte émet `starting`,
//! `ready` (`remote_control_available`, commandes, modèles) avant de
//! répondre `Started`. Tant qu'un lancement est en vol ([`StartGuard`]), une
//! session sans route attend ; sans lancement en vol, elle part vers la page.
//! Le jeton est tenu par l'appel `start_main` lui-même (jamais par le rappel
//! du fil de lecture) : il prend fin avec la réponse, le délai ou la coupure,
//! hors des verrous du client ; une réponse tardive pose encore la route.
//! Toutes les remises aux canaux passent par un même verrou d'envoi, pris
//! avant celui des routes : l'ordre d'une session est gardé même quand un
//! lancement se termine sur un autre fil qu'un lot en cours.
//!
//! Pipe coupé : état [`HostStatus::Lost`] (bandeau « hôte arrêté ») ; la
//! requête suivante reconnecte (et relance l'hôte au besoin). Remplacé par
//! un autre client : pas de reconnexion automatique (deux fenêtres se
//! voleraient la place).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::watch;

use super::backend::{BackendKind, BoxFuture, SessionBackend};
use super::events::{CoreEvent, EventBody, NoticeLevel};
use super::types::{
    Answers, BridgeInfo, CoreError, ExitInfo, FormAnswer, HistoryLoaded, InterruptAck,
    RemoteControlRequest, SessionKey, SessionResync, SessionStarted, SkipReason,
};
use crate::host::client::{self, ClientConfig, Connection, HostError, HostStatus};
use crate::host::proto::{Push, Request, Response, RunUpdate, StartMain, RESTART_HOLD_MAX};
use crate::process::supervisor::Attachment;

/// Délai ordinaire d'une réponse de l'hôte.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Lancement d'une session, historique : `claude.exe` peut être lent.
pub const SLOW_TIMEOUT: Duration = Duration::from_secs(90);
/// `StartMain` : l'hôte attend la réponse à `initialize` jusqu'à
/// `INITIALIZE_LIMIT` (multipliée par la patience) ; le client attend une
/// minute de plus (lancement, attente d'un autre démarrage), par unité de
/// patience.
pub const START_TIMEOUT: Duration =
    Duration::from_secs(crate::process::supervisor::INITIALIZE_LIMIT.as_secs() + 60);
const _: () = assert!(START_TIMEOUT.as_secs() > SLOW_TIMEOUT.as_secs());

// J18 : `remote_control` passe par le délai lent ; il doit couvrir l'attente
// de la réponse du CLI dans l'hôte (`REMOTE_CONTROL_TIMEOUT`), sinon le
// client abandonnerait une activation encore en cours.
const _: () =
    assert!(SLOW_TIMEOUT.as_secs() > crate::process::supervisor::REMOTE_CONTROL_TIMEOUT.as_secs());
/// `StopAll` à la fermeture de l'app (3 s par session, en parallèle côté hôte).
pub const STOP_ALL_TIMEOUT: Duration = Duration::from_secs(15);
/// Coupure du pipe : délai du rattachement automatique au même hôte (sans
/// le relancer).
pub const RECOVER_TIMEOUT: Duration = Duration::from_secs(3);
/// Pas des essais de rattachement automatique.
pub const RECOVER_STEP: Duration = Duration::from_millis(300);

/// Erreur d'un envoi (message, réponse à une question) dont la remise est
/// inconnue : pipe coupé ou délai dépassé après l'écriture. L'interface
/// l'affiche telle quelle.
pub const SEND_UNCERTAIN: &str = "envoi incertain : vérifiez la conversation avant de renvoyer";

/// Envoi au résultat inconnu ([`SEND_UNCERTAIN`]) ; autres erreurs
/// inchangées.
fn uncertain(e: CoreError) -> CoreError {
    match &e {
        CoreError::Io(m) if m.starts_with(client::IN_FLIGHT_LOST) => {
            CoreError::Io(SEND_UNCERTAIN.into())
        }
        CoreError::Timeout(_) => CoreError::Io(SEND_UNCERTAIN.into()),
        _ => e,
    }
}
/// Événements gardés au plus pour une session encore sans route.
pub const MAX_UNROUTED: usize = 20_000;

#[derive(Default)]
struct Routes {
    by_session: HashMap<SessionKey, Attachment>,
    /// Page rattachée (`attach_sessions`) : destination par défaut.
    ui: Option<Attachment>,
    /// Événements de sessions sans route, dans l'ordre.
    unrouted: HashMap<SessionKey, Vec<CoreEvent>>,
    /// Lancements (`StartMain`) en vol : tant qu'il en reste, une session
    /// sans route n'est pas envoyée à la page rattachée (c'est peut-être
    /// celle qui démarre) mais gardée dans `unrouted`.
    starts: HashSet<u64>,
    next_start: u64,
    /// Dernier `seq` vu par session (notice `host.stopped` à la suite).
    last_seq: HashMap<SessionKey, u64>,
    /// `page_gen` du dernier `Attach` ou `Detach` envoyé à l'hôte (0
    /// avant) : l'hôte en marque ses lots ; un lot d'une génération plus
    /// ancienne, arrivé avant la réponse d'`Attach`, est dans l'instantané.
    host_gen: u64,
}

/// Code de la `notice` émise sur chaque session routée quand le pipe est
/// coupé (hôte arrêté ou planté) : bandeau « hôte arrêté » (agent E).
pub const HOST_STOPPED: &str = "host.stopped";
/// Code de la `notice` « hôte incompatible » (protocole différent).
pub const HOST_INCOMPATIBLE: &str = "host.incompatible";

/// Aiguillage des événements de l'hôte vers les canaux de la page.
#[derive(Default)]
pub struct Router {
    inner: Mutex<Routes>,
    /// Sérialise les remises aux canaux (toujours pris avant `inner`) : un
    /// lot calculé sous `inner` est remis avant qu'un autre fil n'en
    /// calcule un suivant.
    send: Mutex<()>,
}

impl Router {
    fn routes(&self) -> MutexGuard<'_, Routes> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sending(&self) -> MutexGuard<'_, ()> {
        self.send.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lot `Push::Events` : chaque événement part vers la route de sa
    /// session (dans l'ordre), sinon vers la page rattachée, sinon attend.
    pub fn deliver(&self, page_gen: u64, batch: Vec<CoreEvent>) {
        let _send = self.sending();
        let mut groups: Vec<(Attachment, Vec<CoreEvent>)> = Vec::new();
        {
            let mut r = self.routes();
            if page_gen < r.host_gen {
                tracing::debug!(
                    page_gen,
                    host_gen = r.host_gen,
                    "lot d'une génération passée : dans l'instantané, écarté"
                );
                return;
            }
            for ev in batch {
                // Déjà rendu (instantané d'un rattachement) : écarté.
                if r.last_seq.get(&ev.session).is_some_and(|l| ev.seq <= *l) {
                    continue;
                }
                r.last_seq.insert(ev.session.clone(), ev.seq);
                // Session sans route pendant un lancement : gardée pour la
                // route que posera `Started` (événements émis par l'hôte
                // avant sa réponse), même avec une page rattachée.
                let dest = match r.by_session.get(&ev.session) {
                    Some(a) => Some(a.clone()),
                    None if r.starts.is_empty() => r.ui.clone(),
                    None => None,
                };
                match dest {
                    Some(a) => match groups.last_mut() {
                        Some((last, evs)) if Arc::ptr_eq(&last.sink, &a.sink) => evs.push(ev),
                        _ => groups.push((a, vec![ev])),
                    },
                    None => {
                        let q = r.unrouted.entry(ev.session.clone()).or_default();
                        if q.len() < MAX_UNROUTED {
                            q.push(ev);
                        } else if q.len() == MAX_UNROUTED {
                            tracing::warn!(session = %ev.session.0, "événements sans destination : surplus ignoré");
                        }
                    }
                }
            }
        }
        // Hors du verrou ; un envoi refusé (page rechargée ou fermée) : les
        // événements sont dans le journal de l'hôte, rendus au prochain
        // rattachement.
        for (a, evs) in groups {
            if !(a.sink)(evs) {
                tracing::debug!(page_gen = a.page_gen, "lot pour une page partie : ignoré");
            }
        }
    }

    /// Lancement en vol jusqu'à la destruction du jeton, tenu par l'appel
    /// `start_main` : réponse reçue (route déjà posée par le rappel), délai
    /// dépassé, pipe coupé, ou appel abandonné.
    fn begin_start(self: &Arc<Self>) -> StartGuard {
        let mut r = self.routes();
        r.next_start += 1;
        let id = r.next_start;
        r.starts.insert(id);
        StartGuard {
            router: Arc::downgrade(self),
            id,
        }
    }

    /// Fin du lancement `id`. Plus aucun en vol : les événements gardés de
    /// sessions restées sans route (lancement refusé ou échoué) partent vers
    /// la page rattachée, comme avant ; sans page, ils attendent
    /// l'instantané du prochain rattachement.
    fn end_start(&self, id: u64) {
        let _send = self.sending();
        let out: Vec<(Attachment, Vec<CoreEvent>)> = {
            let mut r = self.routes();
            r.starts.remove(&id);
            if !r.starts.is_empty() {
                return;
            }
            let Some(ui) = r.ui.clone() else {
                return;
            };
            r.unrouted
                .drain()
                .filter(|(_, evs)| !evs.is_empty())
                .map(|(_, evs)| (ui.clone(), evs))
                .collect()
        };
        for (a, evs) in out {
            (a.sink)(evs);
        }
    }

    /// Lancements en vol (tests).
    pub fn starts_in_flight(&self) -> usize {
        self.routes().starts.len()
    }

    /// Session `key` lancée par `start_session` : sa route, puis les
    /// événements déjà reçus pour elle.
    ///
    /// Page rechargée pendant le lancement (route existante ou page
    /// rattachée d'une génération plus récente) : la route récente est
    /// gardée, les événements retenus y partent.
    fn route(&self, key: SessionKey, page: Attachment) {
        let _send = self.sending();
        let (dest, early) = {
            let mut r = self.routes();
            let newer = r
                .by_session
                .get(&key)
                .filter(|a| a.page_gen > page.page_gen)
                .or(r.ui.as_ref().filter(|a| a.page_gen > page.page_gen))
                .cloned();
            let dest = match newer {
                Some(a) => {
                    tracing::warn!(
                        session = %key.0,
                        page_gen = page.page_gen,
                        newer = a.page_gen,
                        "Started d'une page rechargée : route récente gardée"
                    );
                    a
                }
                None => page,
            };
            r.by_session.insert(key.clone(), dest.clone());
            (dest, r.unrouted.remove(&key))
        };
        if let Some(evs) = early {
            if !evs.is_empty() {
                (dest.sink)(evs);
            }
        }
    }

    /// `Attached` : `page` devient la destination de toutes les sessions ;
    /// les événements sans route sont dans l'instantané.
    fn attach(&self, page: Attachment, sessions: &[SessionResync]) {
        let mut r = self.routes();
        for s in sessions {
            if let Some(last) = s.events.last() {
                let e = r.last_seq.entry(s.session.clone()).or_insert(0);
                *e = (*e).max(last.seq);
            }
        }
        r.by_session = sessions
            .iter()
            .map(|s| (s.session.clone(), page.clone()))
            .collect();
        r.ui = Some(page);
        r.unrouted.clear();
    }

    /// Rattachement au **même** hôte après une coupure (client déconnecté
    /// parce qu'il ne lisait plus, par exemple) : routes gardées ; les
    /// événements de l'instantané que la page n'a pas encore reçus (`seq`
    /// au-delà du dernier rendu) lui sont rendus, dans l'ordre. Les lots
    /// suivants continuent l'instantané : ni trou ni doublon.
    fn resume(&self, sessions: Vec<SessionResync>) {
        let _send = self.sending();
        let mut out: Vec<(Attachment, Vec<CoreEvent>)> = Vec::new();
        {
            let mut r = self.routes();
            for s in sessions {
                let Some(dest) = r.by_session.get(&s.session).or(r.ui.as_ref()).cloned() else {
                    continue;
                };
                let last = r.last_seq.get(&s.session).copied();
                let missed: Vec<CoreEvent> = s
                    .events
                    .into_iter()
                    .filter(|e| last.is_none_or(|l| e.seq > l))
                    .collect();
                if let Some(e) = missed.last() {
                    r.last_seq.insert(s.session.clone(), e.seq);
                }
                r.by_session
                    .entry(s.session.clone())
                    .or_insert(dest.clone());
                if !missed.is_empty() {
                    out.push((dest, missed));
                }
            }
            r.unrouted.clear();
        }
        for (a, evs) in out {
            (a.sink)(evs);
        }
    }

    /// Génération à redemander à l'hôte après une coupure : celle de la page
    /// rattachée, sinon la plus récente des routes ; `None` sans route.
    fn resume_gen(&self) -> Option<u64> {
        let r = self.routes();
        r.ui.as_ref()
            .map(|a| a.page_gen)
            .or_else(|| r.by_session.values().map(|a| a.page_gen).max())
    }

    /// Page rechargée : routes des générations antérieures à `gen` retirées.
    fn detach_before(&self, gen: u64) -> usize {
        let mut r = self.routes();
        let before = r.by_session.len();
        r.by_session.retain(|_, a| a.page_gen >= gen);
        if r.ui.as_ref().is_some_and(|a| a.page_gen < gen) {
            r.ui = None;
        }
        before - r.by_session.len()
    }

    fn forget(&self, key: &SessionKey) {
        let mut r = self.routes();
        r.by_session.remove(key);
        r.unrouted.remove(key);
        r.last_seq.remove(key);
    }

    /// `notice` `code` (niveau erreur, `detail` en chaîne) sur chaque
    /// session routée, au `seq` qui suit le dernier reçu. Renvoie le nombre
    /// de sessions prévenues.
    pub fn notify_all(&self, code: &str, message: &str, detail: Option<String>) -> usize {
        let _send = self.sending();
        let out: Vec<(Attachment, CoreEvent)> = {
            let mut r = self.routes();
            let routed: Vec<(SessionKey, Attachment)> = r
                .by_session
                .iter()
                .map(|(k, a)| (k.clone(), a.clone()))
                .collect();
            routed
                .into_iter()
                .map(|(k, a)| {
                    let last = r.last_seq.entry(k.clone()).or_insert(0);
                    *last += 1;
                    let ev = CoreEvent {
                        seq: *last,
                        t: crate::process::supervisor::now_ms(),
                        session: k,
                        body: EventBody::Notice {
                            level: NoticeLevel::Error,
                            code: code.into(),
                            message: message.into(),
                            detail: detail.clone().map(serde_json::Value::String),
                        },
                    };
                    (a, ev)
                })
                .collect()
        };
        let n = out.len();
        for (a, ev) in out {
            (a.sink)(vec![ev]);
        }
        n
    }

    /// `Attach` ou `Detach` de génération `gen` sur le point de partir.
    fn sent_gen(&self, gen: u64) {
        let mut r = self.routes();
        r.host_gen = r.host_gen.max(gen);
    }

    fn reset(&self) -> Option<Attachment> {
        let mut r = self.routes();
        r.host_gen = 0;
        r.by_session.clear();
        r.unrouted.clear();
        r.last_seq.clear();
        r.ui.clone()
    }
}

/// Jeton d'un lancement en vol ([`Router::begin_start`]) ; sa destruction
/// le termine. Tenu par l'appel `start_main`, jamais par le rappel du fil de
/// lecture (détruit, lui, sous le verrou des requêtes en attente du
/// client) : détruit à la réponse, au délai, à la coupure ou à l'abandon de
/// l'appel.
struct StartGuard {
    router: Weak<Router>,
    id: u64,
}

impl Drop for StartGuard {
    fn drop(&mut self) {
        if let Some(r) = self.router.upgrade() {
            r.end_start(self.id);
        }
    }
}

/// Sessions principales dans l'hôte de sessions.
pub struct RemoteBackend {
    cfg: ClientConfig,
    conn: Mutex<Arc<Connection>>,
    /// Une reconnexion à la fois.
    reconnecting: tokio::sync::Mutex<()>,
    router: Arc<Router>,
    /// Dernière génération de page vue (rattachement ou détachement).
    page_gen: AtomicU64,
    /// Redémarrage annoncé (`hold_for_restart`) : `stop_all` ne ferme rien.
    holding: AtomicBool,
    /// `host.stopped` déjà émis pour la coupure en cours.
    notified: AtomicBool,
    /// Délais (ordinaire, lent, démarrage par unité de patience) :
    /// [`REQUEST_TIMEOUT`], [`SLOW_TIMEOUT`], [`START_TIMEOUT`].
    timeouts: Mutex<(Duration, Duration, Duration)>,
    /// État de la connexion courante, recopié pour les abonnés.
    status: watch::Sender<HostStatus>,
}

impl RemoteBackend {
    /// Se connecte (en lançant l'hôte au besoin). Un hôte incompatible
    /// donne un backend d'état [`HostStatus::Incompatible`] : l'appelant
    /// lui demande `shutdown_when_idle` et garde le backend local.
    pub async fn connect(cfg: ClientConfig) -> Result<Arc<Self>, HostError> {
        let router = Arc::new(Router::default());
        let conn = client::connect(&cfg, push_handler(&router)).await?;
        let status = watch::channel(conn.status()).0;
        let me = Arc::new(RemoteBackend {
            cfg,
            conn: Mutex::new(Arc::new(conn)),
            reconnecting: tokio::sync::Mutex::new(()),
            router,
            page_gen: AtomicU64::new(0),
            holding: AtomicBool::new(false),
            notified: AtomicBool::new(false),
            timeouts: Mutex::new((REQUEST_TIMEOUT, SLOW_TIMEOUT, START_TIMEOUT)),
            status,
        });
        me.follow_status();
        Ok(me)
    }

    /// Recopie l'état de la connexion courante dans [`RemoteBackend::subscribe`].
    fn follow_status(self: &Arc<Self>) {
        let mut rx = self.current().subscribe();
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let s = rx.borrow_and_update().clone();
                match me.upgrade() {
                    Some(me) => {
                        let lost = matches!(s, HostStatus::Lost { .. });
                        me.status.send_replace(s);
                        if lost {
                            // Même hôte encore là (client déconnecté) :
                            // rattachement sans trou ; sinon `host.stopped`.
                            tokio::spawn(async move {
                                let _ = me.reconnect_with(false).await;
                            });
                        }
                    }
                    None => break,
                }
                if rx.changed().await.is_err() {
                    break;
                }
            }
        });
    }

    fn current(&self) -> Arc<Connection> {
        self.conn.lock().unwrap().clone()
    }

    /// État courant (bandeaux, diagnostics).
    pub fn status(&self) -> HostStatus {
        self.current().status()
    }

    /// Suivi de l'état : `Lost` (« hôte arrêté »), `Incompatible`, `Replaced`.
    pub fn subscribe(&self) -> watch::Receiver<HostStatus> {
        self.status.subscribe()
    }

    /// Pid de l'hôte connecté.
    pub fn host_pid(&self) -> u32 {
        self.current().info().pid
    }

    /// Identité de l'hôte connecté (`HelloAck`).
    pub fn host_info(&self) -> client::HostInfo {
        self.current().info().clone()
    }

    /// Enveloppe figée : arrêt de l'hôte quand il n'a plus de session.
    pub fn shutdown_when_idle(&self) -> Result<(), CoreError> {
        self.current().shutdown_when_idle()
    }

    /// Connexion utilisable ; pipe coupé : reconnexion (l'hôte est relancé
    /// au besoin, ses sessions précédentes sont mortes avec lui).
    pub async fn connection(self: &Arc<Self>) -> Result<Arc<Connection>, CoreError> {
        let c = self.current();
        match c.status() {
            HostStatus::Connected { .. } => return Ok(c),
            HostStatus::Lost { .. } => {}
            HostStatus::Incompatible { proto, .. } => {
                return Err(CoreError::Unsupported(format!(
                    "hôte de sessions incompatible (protocole {proto})"
                )))
            }
            HostStatus::Replaced => {
                return Err(CoreError::Io(
                    "hôte de sessions : une autre fenêtre de l'app a pris la main".into(),
                ))
            }
            // Jamais l'état d'une connexion (choix du backend seulement).
            HostStatus::Unavailable { reason, .. } => {
                return Err(CoreError::Io(format!(
                    "hôte de sessions injoignable : {reason}"
                )))
            }
        }
        self.reconnect().await
    }

    /// Reconnexion explicite (après « hôte arrêté ») : l'hôte est relancé au
    /// besoin.
    pub async fn reconnect(self: &Arc<Self>) -> Result<Arc<Connection>, CoreError> {
        self.reconnect_with(true).await
    }

    /// Hôte perdu : `notice` `host.stopped` sur chaque session routée (une
    /// fois par coupure), puis routes oubliées (ses sessions sont mortes).
    fn host_gone(&self, reason: &str) {
        if self.notified.swap(true, Ordering::SeqCst) {
            return;
        }
        let n = self.router.notify_all(
            HOST_STOPPED,
            "hôte de sessions arrêté : sessions perdues, reprise possible",
            Some(reason.to_string()),
        );
        tracing::warn!(sessions = n, %reason, "hôte arrêté : sessions prévenues");
        self.router.reset();
        self.holding.store(false, Ordering::SeqCst);
    }

    /// Reconnexion. Même hôte (même pid, coupure sans plantage) : sessions
    /// vivantes, rattachement sans trou de `seq` ([`Router::resume`]).
    /// Autre hôte ou aucun : `host.stopped`, routes oubliées, page
    /// rattachée au nouvel hôte. `spawn` faux : ni lancement d'hôte, délai
    /// court ([`RECOVER_TIMEOUT`]).
    async fn reconnect_with(self: &Arc<Self>, spawn: bool) -> Result<Arc<Connection>, CoreError> {
        let _one = self.reconnecting.lock().await;
        let old = self.current();
        let reason = match old.status() {
            HostStatus::Lost { reason } => reason,
            HostStatus::Connected { .. } => return Ok(old),
            s => return Err(CoreError::Io(format!("hôte de sessions : {s:?}"))),
        };
        let old_pid = old.info().pid;
        let mut cfg = self.cfg.clone();
        if !spawn {
            cfg.spawn = None;
            cfg.connect_timeout = RECOVER_STEP;
        }
        // Sans relance : nouveaux essais tant que l'ancien hôte vit (il peut
        // refuser un temps : connexions non vérifiées en surnombre).
        let deadline = std::time::Instant::now() + RECOVER_TIMEOUT;
        let conn = loop {
            match client::connect(&cfg, push_handler(&self.router)).await {
                Ok(c) => break Arc::new(c),
                Err(e) => {
                    let alive = client::process_alive(old_pid);
                    if !spawn && alive && std::time::Instant::now() < deadline {
                        tokio::time::sleep(RECOVER_STEP).await;
                        continue;
                    }
                    // Hôte mort, ou injoignable au-delà du délai : sessions
                    // perdues. Hôte vivant mais refus ponctuel (relance
                    // demandée) : routes gardées, nouvel essai plus tard.
                    if !alive || !spawn {
                        self.host_gone(&reason);
                    }
                    return Err(e.into());
                }
            }
        };
        // Même pid : même hôte vivant, ses sessions aussi.
        let same = conn.info().pid == old_pid;
        if !conn.is_usable() {
            self.host_gone(&reason);
            let s = conn.status();
            *self.conn.lock().unwrap() = conn;
            self.follow_status();
            return Err(CoreError::Unsupported(format!(
                "hôte de sessions relancé mais inutilisable : {s:?}"
            )));
        }
        if same {
            tracing::info!(
                pid = conn.info().pid,
                "même hôte de sessions : rattachement sans trou"
            );
            *self.conn.lock().unwrap() = conn.clone();
            self.notified.store(false, Ordering::SeqCst);
            self.follow_status();
            if let Some(gen) = self.router.resume_gen() {
                let router = self.router.clone();
                let hook: client::Hook = Box::new(move |res| {
                    if let Ok(Response::Attached { sessions }) = res {
                        router.resume(sessions.clone());
                    }
                });
                self.router.sent_gen(gen);
                conn.request_with(Request::Attach { page_gen: gen }, Some(hook), self.t_slow())
                    .await?;
            }
            return Ok(conn);
        }
        self.host_gone(&reason);
        tracing::info!(
            pid = conn.info().pid,
            "hôte de sessions : reconnecté (nouvel hôte)"
        );
        let ui = self.router.reset();
        *self.conn.lock().unwrap() = conn.clone();
        self.notified.store(false, Ordering::SeqCst);
        self.follow_status();
        // La page rattachée reste la destination des sessions du nouvel hôte.
        if let Some(page) = ui {
            let gen = page.page_gen;
            let router = self.router.clone();
            let hook: client::Hook = Box::new(move |res| {
                if let Ok(Response::Attached { sessions }) = res {
                    router.attach(page, sessions);
                }
            });
            self.router.sent_gen(gen);
            let _ = conn
                .request_with(Request::Attach { page_gen: gen }, Some(hook), self.t_req())
                .await;
        }
        Ok(conn)
    }

    async fn call(
        self: &Arc<Self>,
        req: Request,
        timeout: Duration,
    ) -> Result<Response, CoreError> {
        self.connection().await?.request(req, timeout).await
    }

    /// Page rechargée, génération `gen` : routes antérieures retirées, hôte
    /// prévenu (sans attendre ; aussi hors runtime).
    pub fn detach_before(&self, gen: u64) -> usize {
        self.page_gen.fetch_max(gen, Ordering::SeqCst);
        let n = self.router.detach_before(gen);
        let c = self.current();
        if c.is_usable() {
            self.router.sent_gen(gen);
            if let Err(e) = c.post(Request::Detach { page_gen: gen }) {
                tracing::warn!("détachement non transmis à l'hôte : {e}");
            }
        }
        n
    }

    /// Lanceur de mise à jour (après `hold_for_restart`) : l'hôte attend la
    /// fin de cette app, remplace l'exe installé et lance le nouveau
    /// (conditions vérifiées par l'hôte : client = exe installé, `old_pid`
    /// = pid du client, `exe` sous `update\`, `restart_id` court).
    pub async fn run_update(self: &Arc<Self>, run: RunUpdate) -> Result<(), CoreError> {
        match self.call(Request::RunUpdate(run), self.t_req()).await? {
            Response::Done => Ok(()),
            r => Err(unexpected("run_update", r)),
        }
    }

    /// Règle les délais de réponse (ordinaire, lent) ; tests. Le délai de
    /// `StartMain` prend celui du lent.
    pub fn set_timeouts(&self, request: Duration, slow: Duration) {
        *self.timeouts.lock().unwrap() = (request, slow, slow);
    }

    /// Délai de `StartMain` pour ce facteur de patience.
    fn t_start(&self, patience: Option<u32>) -> Duration {
        let p = patience
            .unwrap_or(1)
            .clamp(1, crate::process::supervisor::MAX_START_PATIENCE);
        self.timeouts.lock().unwrap().2 * p
    }

    fn t_req(&self) -> Duration {
        self.timeouts.lock().unwrap().0
    }

    fn t_slow(&self) -> Duration {
        self.timeouts.lock().unwrap().1
    }

    /// Accès aux routes (tests).
    pub fn router(&self) -> &Router {
        &self.router
    }
}

fn push_handler(router: &Arc<Router>) -> client::PushHandler {
    let router = Arc::downgrade(router);
    Arc::new(move |p| {
        if let (Push::Events { page_gen, batch }, Some(r)) = (p, router.upgrade()) {
            r.deliver(page_gen, batch);
        }
    })
}

fn unexpected(what: &str, r: Response) -> CoreError {
    CoreError::Io(format!("réponse inattendue de l'hôte à {what} : {r:?}"))
}

/// Implémenté sur `Arc<RemoteBackend>` (toujours tenu dans un `Arc`,
/// `RemoteBackend::connect`) : la reconnexion en a besoin.
impl SessionBackend for Arc<RemoteBackend> {
    fn kind(&self) -> BackendKind {
        BackendKind::Host {
            pid: self.host_pid(),
        }
    }

    fn start_main(
        &self,
        req: StartMain,
        page: Attachment,
    ) -> BoxFuture<'_, Result<SessionStarted, CoreError>> {
        Box::pin(async move {
            let conn = self.connection().await?;
            let router = self.router.clone();
            // Avant l'envoi : les événements de la session qui démarre
            // peuvent précéder la réponse. Fin du jeton à la sortie de cet
            // appel (réponse, délai, coupure) ; le rappel, gardé après le
            // délai, pose encore la route d'une réponse tardive.
            let _start = self.router.begin_start();
            let timeout = self.t_start(req.patience);
            let hook: client::Hook = Box::new(move |res| {
                if let Ok(Response::Started(s)) = res {
                    router.route(s.session.clone(), page);
                }
            });
            match conn
                .request_with(Request::StartMain(req), Some(hook), timeout)
                .await?
            {
                Response::Started(s) => Ok(s),
                r => Err(unexpected("start_main", r)),
            }
        })
    }

    fn send_message(
        &self,
        session: SessionKey,
        text: String,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            match self
                .call(Request::Send { session, text }, self.t_req())
                .await
                .map_err(uncertain)?
            {
                Response::Done => Ok(()),
                r => Err(unexpected("send", r)),
            }
        })
    }

    fn interrupt(
        &self,
        session: SessionKey,
        cancel_queued: bool,
    ) -> BoxFuture<'_, Result<InterruptAck, CoreError>> {
        Box::pin(async move {
            match self
                .call(
                    Request::Interrupt {
                        session,
                        cancel_queued,
                    },
                    self.t_req(),
                )
                .await?
            {
                Response::Interrupted(a) => Ok(a),
                r => Err(unexpected("interrupt", r)),
            }
        })
    }

    fn set_model(
        &self,
        session: SessionKey,
        model: String,
    ) -> BoxFuture<'_, Result<String, CoreError>> {
        Box::pin(async move {
            super::commands::validate_model(&model)?;
            match self
                .call(Request::SetModel { session, model }, self.t_req())
                .await?
            {
                Response::Model { model } => Ok(model),
                r => Err(unexpected("set_model", r)),
            }
        })
    }

    /// Délai lent : l'hôte attend jusqu'à `REMOTE_CONTROL_TIMEOUT` (30 s)
    /// la réponse du CLI.
    fn remote_control(
        &self,
        session: SessionKey,
        req: RemoteControlRequest,
    ) -> BoxFuture<'_, Result<BridgeInfo, CoreError>> {
        Box::pin(async move {
            match self
                .call(Request::RemoteControl { session, req }, self.t_slow())
                .await?
            {
                Response::Bridge(b) => Ok(b),
                r => Err(unexpected("remote_control", r)),
            }
        })
    }

    fn answer_question(
        &self,
        session: SessionKey,
        request_id: String,
        answers: Answers,
        response: Option<String>,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            match self
                .call(
                    Request::Answer {
                        session,
                        request_id,
                        answers,
                        response,
                    },
                    self.t_req(),
                )
                .await
                .map_err(uncertain)?
            {
                Response::Done => Ok(()),
                r => Err(unexpected("answer", r)),
            }
        })
    }

    fn skip_question(
        &self,
        session: SessionKey,
        request_id: String,
        reason: SkipReason,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            match self
                .call(
                    Request::Skip {
                        session,
                        request_id,
                        reason,
                    },
                    self.t_req(),
                )
                .await
                .map_err(uncertain)?
            {
                Response::Done => Ok(()),
                r => Err(unexpected("skip", r)),
            }
        })
    }

    fn answer_form(
        &self,
        session: SessionKey,
        form_id: String,
        answer: FormAnswer,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            match self
                .call(
                    Request::FormAnswer {
                        session,
                        form_id,
                        answer,
                    },
                    self.t_req(),
                )
                .await
                .map_err(uncertain)?
            {
                Response::Done => Ok(()),
                r => Err(unexpected("form_answer", r)),
            }
        })
    }

    fn resend_form(
        &self,
        session: SessionKey,
        form_id: String,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            match self
                .call(Request::FormResend { session, form_id }, self.t_req())
                .await
                .map_err(uncertain)?
            {
                Response::Done => Ok(()),
                r => Err(unexpected("form_resend", r)),
            }
        })
    }

    fn stop_session(&self, session: SessionKey) -> BoxFuture<'_, Result<ExitInfo, CoreError>> {
        Box::pin(async move {
            let res = self
                .call(
                    Request::Stop {
                        session: session.clone(),
                    },
                    self.t_slow(),
                )
                .await;
            self.router.forget(&session);
            match res? {
                Response::Stopped(e) => Ok(e),
                r => Err(unexpected("stop", r)),
            }
        })
    }

    fn history(
        &self,
        session: SessionKey,
        session_id: String,
    ) -> BoxFuture<'_, Result<HistoryLoaded, CoreError>> {
        Box::pin(async move {
            match self
                .call(
                    Request::History {
                        session,
                        session_id,
                    },
                    self.t_slow(),
                )
                .await?
            {
                Response::History(h) => Ok(h),
                r => Err(unexpected("history", r)),
            }
        })
    }

    fn attach_all(&self, page: Attachment) -> BoxFuture<'_, Result<Vec<SessionResync>, CoreError>> {
        Box::pin(async move {
            if page.page_gen < self.page_gen.load(Ordering::SeqCst) {
                tracing::warn!(
                    page_gen = page.page_gen,
                    "rattachement d'une page déjà rechargée : ignoré"
                );
                return Ok(Vec::new());
            }
            self.page_gen.fetch_max(page.page_gen, Ordering::SeqCst);
            let conn = self.connection().await?;
            let gen = page.page_gen;
            let router = self.router.clone();
            let hook: client::Hook = Box::new(move |res| {
                if let Ok(Response::Attached { sessions }) = res {
                    router.attach(page, sessions);
                }
            });
            self.router.sent_gen(gen);
            match conn
                .request_with(Request::Attach { page_gen: gen }, Some(hook), self.t_slow())
                .await?
            {
                Response::Attached { sessions } => Ok(sessions),
                r => Err(unexpected("attach", r)),
            }
        })
    }

    fn detach_all(&self) -> usize {
        let gen = self.page_gen.load(Ordering::SeqCst) + 1;
        self.detach_before(gen)
    }

    fn all_idle(&self) -> BoxFuture<'_, Result<bool, CoreError>> {
        Box::pin(async move {
            match self.call(Request::AllIdle, self.t_req()).await? {
                Response::Idle { idle } => Ok(idle),
                r => Err(unexpected("all_idle", r)),
            }
        })
    }

    fn hold_for_restart(&self, within: Duration) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let secs = within.min(RESTART_HOLD_MAX).as_secs();
            match self
                .call(Request::HoldForRestart { secs }, self.t_req())
                .await?
            {
                Response::Done => {
                    // `HoldForRestart(0)` annule le maintien.
                    self.holding.store(secs > 0, Ordering::SeqCst);
                    Ok(())
                }
                r => Err(unexpected("hold_for_restart", r)),
            }
        })
    }

    /// Fermeture normale : `StopAll`. Après `hold_for_restart` : rien (les
    /// sessions attendent la nouvelle app).
    fn stop_all(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.holding.load(Ordering::SeqCst) {
                tracing::info!("redémarrage annoncé : sessions gardées par l'hôte");
                return;
            }
            let c = self.current();
            if !c.is_usable() {
                return;
            }
            match c.request(Request::StopAll, STOP_ALL_TIMEOUT).await {
                Ok(_) => tracing::info!("hôte de sessions : sessions arrêtées"),
                Err(e) => tracing::warn!("arrêt des sessions de l'hôte : {e}"),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// L'interface reconnaît l'envoi incertain à son texte exact
    /// (`SEND_UNCERTAIN` de `src/lib/state/restart.ts`).
    #[test]
    fn send_uncertain_text_matches_the_interface() {
        let ts = include_str!("../../../src/lib/state/restart.ts");
        assert!(
            ts.contains(&format!("SEND_UNCERTAIN = \"{SEND_UNCERTAIN}\"")),
            "SEND_UNCERTAIN diffère entre le cœur et l'interface"
        );
    }
}
