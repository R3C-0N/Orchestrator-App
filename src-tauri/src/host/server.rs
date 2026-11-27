//! Hôte de sessions (J17, agent A) : serveur du named pipe (`proto::pipe_name`,
//! DACL au seul SID de l'utilisateur, premier exemplaire, clients distants
//! refusés), boucle des trames `proto::Frame`.
//!
//! Connexion : la première trame doit être `Hello` (sinon fermeture). Le
//! client est vérifié (`security::verify_client` : pid du noyau, même SID,
//! même session Windows, image reconnue) ; refusé, il reçoit `HelloAck {
//! accepted: false }` puis la connexion est fermée. D'une autre
//! `PROTOCOL_VERSION`, il reçoit aussi `accepted: false` mais reste
//! connecté : seule `ShutdownWhenIdle` est acceptée, toute `Request` reçoit
//! une erreur. Sinon il devient le client « interface » et remplace le
//! précédent (`Push::Replaced`, `registry`).
//!
//! Point d'entrée de l'exe : [`main`] (appelé par `host::run`).
#![cfg(windows)]

use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::{mpsc, watch};

use super::lifecycle::{Action, Lifecycle, Observed, Timeouts};
use super::proto::{self, Frame, Request, Response, PROTOCOL_VERSION};
use super::registry::{ClaudeSource, Out, Outbox, Registry, OUTBOX_CAP};
use super::runner::{self, RunnerTimeouts, UpdatePaths};
use super::security::{self, ImagePolicy, PipeSecurity, ProcessIdentity, VerifiedClient};
use crate::api::types::CoreError;
use crate::process::supervisor::SessionConfig;

/// Sortie normale (repos, `ShutdownWhenIdle`).
pub const EXIT_OK: i32 = 0;
/// Erreur au démarrage (SID, descripteur, runtime).
pub const EXIT_ERROR: i32 = 1;
/// Un hôte tourne déjà pour cet utilisateur (pipe déjà créé).
pub const EXIT_ALREADY_RUNNING: i32 = 4;

/// Délai de la trame `Hello` après la connexion (trame complète).
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

/// Taille maximale d'une trame tant que `Hello` n'est pas vérifié.
pub const HELLO_MAX_FRAME: usize = 64 * 1024;

/// Connexions acceptées mais pas encore vérifiées, au plus : au-delà, une
/// nouvelle connexion est fermée aussitôt.
pub const MAX_UNVERIFIED: usize = 4;

/// Période des passes de durée de vie.
pub const TICK: Duration = Duration::from_millis(250);

/// Réglages de l'hôte. Production : [`HostConfig::for_user`] ; tests : nom
/// de pipe unique, images, faux CLI et délais raccourcis. Rien de tout cela
/// ne vient d'un client.
#[derive(Debug, Clone)]
pub struct HostConfig {
    pub pipe_name: String,
    /// SID de l'utilisateur (DACL du pipe).
    pub sid: String,
    pub images: ImagePolicy,
    /// `None` : `RunUpdate` refusé.
    pub update: Option<UpdatePaths>,
    pub claude: ClaudeSource,
    pub session: SessionConfig,
    pub timeouts: Timeouts,
    pub runner: RunnerTimeouts,
    pub tick: Duration,
    pub hello_timeout: Duration,
    pub max_unverified: usize,
}

impl HostConfig {
    /// Réglages de production pour l'utilisateur courant.
    pub fn for_user() -> io::Result<Self> {
        let sid = security::current_user_sid()?;
        Ok(HostConfig {
            pipe_name: proto::pipe_name(&sid),
            sid,
            images: ImagePolicy::for_user(),
            update: UpdatePaths::for_user(),
            claude: ClaudeSource::Locate,
            // J19 : formulaires écrits sous `%LOCALAPPDATA%\orchestrator`.
            session: SessionConfig::for_app(),
            timeouts: Timeouts::default(),
            runner: RunnerTimeouts::default(),
            tick: TICK,
            hello_timeout: HELLO_TIMEOUT,
            max_unverified: MAX_UNVERIFIED,
        })
    }
}

/// Crée un exemplaire du pipe ; `first` : refusé si le pipe existe déjà
/// (`FILE_FLAG_FIRST_PIPE_INSTANCE`, un seul hôte par utilisateur).
pub fn bind(name: &str, sec: &PipeSecurity, first: bool) -> io::Result<NamedPipeServer> {
    let mut o = ServerOptions::new();
    o.first_pipe_instance(first).reject_remote_clients(true);
    // Sûreté : `sec` vit pendant l'appel ; Windows copie le descripteur.
    unsafe { o.create_with_security_attributes_raw(name, sec.as_raw()) }
}

/// Lit une trame (longueur u32 LE + JSON) d'au plus `proto::MAX_FRAME`.
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Frame> {
    read_frame_max(r, proto::MAX_FRAME).await
}

/// Lit une trame d'au plus `max` octets. Le corps est lu progressivement
/// (le tampon grandit avec les octets reçus), sans allouer d'avance la
/// longueur annoncée.
pub async fn read_frame_max<R: AsyncRead + Unpin>(r: &mut R, max: usize) -> io::Result<Frame> {
    let invalid = |e: String| io::Error::new(io::ErrorKind::InvalidData, e);
    let mut h = [0u8; 4];
    r.read_exact(&mut h).await?;
    let n = proto::frame_len(h).map_err(invalid)?;
    if n > max {
        return Err(invalid(format!(
            "trame annoncée trop grande : {n} octets (au plus {max})"
        )));
    }
    let mut body = Vec::with_capacity(n.min(64 * 1024));
    (&mut *r).take(n as u64).read_to_end(&mut body).await?;
    if body.len() != n {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    proto::decode(&body).map_err(invalid)
}

/// Écrit une trame.
pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, f: &Frame) -> io::Result<()> {
    let bytes = proto::encode(f).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    w.write_all(&bytes).await?;
    w.flush().await
}

/// État partagé du serveur.
struct Host {
    registry: Arc<Registry>,
    life: Mutex<Lifecycle>,
    config: HostConfig,
    me: ProcessIdentity,
    next_conn: AtomicU64,
    /// Connexions acceptées, pas encore vérifiées (`Hello`).
    unverified: AtomicUsize,
    /// Une mise à jour (`RunUpdate`) est en cours : une seconde est refusée.
    updating: AtomicBool,
}

/// Sert le pipe jusqu'à la sortie décidée par la durée de vie. `Err` :
/// pipe impossible à créer (`PermissionDenied` : un hôte tourne déjà).
pub async fn serve(config: HostConfig) -> io::Result<()> {
    let sec = PipeSecurity::for_sid(&config.sid)?;
    let server = bind(&config.pipe_name, &sec, true)?;
    serve_on(server, sec, config).await
}

/// Comme [`serve`], sur un premier exemplaire déjà créé.
pub async fn serve_on(
    mut server: NamedPipeServer,
    sec: PipeSecurity,
    config: HostConfig,
) -> io::Result<()> {
    let me = security::current_identity()?;
    let host = Arc::new(Host {
        registry: Registry::new(config.claude.clone(), config.session.clone()),
        life: Mutex::new(Lifecycle::new(config.timeouts, Instant::now())),
        me,
        next_conn: AtomicU64::new(1),
        unverified: AtomicUsize::new(0),
        updating: AtomicBool::new(false),
        config,
    });
    // Reprise d'une mise à jour interrompue (hôte tué pendant le
    // remplacement) : un seul hôte à la fois arrive ici (pipe créé).
    if let Some(p) = &host.config.update {
        if let Err(e) = runner::recover(p) {
            tracing::error!("reprise de la mise à jour : {e}");
        }
    }
    tracing::info!(
        pipe = %host.config.pipe_name,
        pid = std::process::id(),
        proto = PROTOCOL_VERSION,
        host_fp = crate::build_info::HOST_FINGERPRINT,
        "hôte de sessions démarré"
    );
    let mut ticker = tokio::time::interval(host.config.tick);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            r = server.connect() => {
                match r {
                    Ok(()) => {
                        let next = bind(&host.config.pipe_name, &sec, false)?;
                        let conn = std::mem::replace(&mut server, next);
                        let n = host.unverified.load(Ordering::SeqCst);
                        if n >= host.config.max_unverified {
                            tracing::warn!(n, "trop de connexions non vérifiées : connexion fermée");
                            drop(conn);
                        } else {
                            host.unverified.fetch_add(1, Ordering::SeqCst);
                            tokio::spawn(handle_conn(host.clone(), conn));
                        }
                    }
                    Err(e) => {
                        tracing::warn!("connexion refusée : {e}");
                        server = bind(&host.config.pipe_name, &sec, false)?;
                    }
                }
            }
            _ = ticker.tick() => {
                let (sessions, client, attached) = host.registry.observed();
                let action = host.life.lock().unwrap().tick(
                    Instant::now(),
                    Observed { sessions, client, attached },
                );
                match action {
                    Action::Keep => {}
                    Action::StopSessions => {
                        tracing::warn!(sessions, "aucune interface rattachée dans le délai : sessions arrêtées");
                        let reg = host.registry.clone();
                        tokio::spawn(async move { reg.stop_all().await; });
                    }
                    Action::Exit => break,
                }
            }
        }
    }
    tracing::info!("hôte de sessions : sortie");
    host.registry.stop_all().await;
    Ok(())
}

fn hello_ack(accepted: bool, reason: Option<String>) -> Frame {
    Frame::HelloAck {
        proto: PROTOCOL_VERSION,
        build_commit: crate::build_info::BUILD_COMMIT.into(),
        host_fp: crate::build_info::HOST_FINGERPRINT.into(),
        pid: std::process::id(),
        accepted,
        reason,
    }
}

/// Écrit la file de la connexion jusqu'à `Out::Close`, une erreur ou une
/// fermeture immédiate (`Outbox::abort`) ; puis signale la fermeture à la
/// lecture.
async fn write_loop<W: AsyncWrite + Unpin>(
    mut w: W,
    mut rx: mpsc::Receiver<Out>,
    out: Outbox,
    mut aborted: watch::Receiver<bool>,
) {
    loop {
        let o = tokio::select! {
            biased;
            _ = aborted.wait_for(|a| *a) => break,
            o = rx.recv() => o,
        };
        match o {
            Some(Out::Frame(f)) => {
                if let Err(e) = write_frame(&mut w, &f).await {
                    tracing::debug!("écriture vers le client : {e}");
                    break;
                }
            }
            Some(Out::Close) | None => break,
        }
    }
    let _ = w.shutdown().await;
    out.abort();
}

fn respond(out: &Outbox, id: u64, res: Result<Response, CoreError>) {
    out.send(Frame::Response { id, res });
}

/// Décompte d'une connexion non vérifiée, rendu à la destruction.
struct Unverified<'a>(&'a AtomicUsize);

impl Drop for Unverified<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn handle_conn(host: Arc<Host>, pipe: NamedPipeServer) {
    let pending = Unverified(&host.unverified);
    let conn = host.next_conn.fetch_add(1, Ordering::SeqCst);
    let handle = pipe.as_raw_handle() as usize;
    let (mut rd, wr) = tokio::io::split(pipe);
    let (tx, rx, aborted) = Outbox::new(OUTBOX_CAP);
    let mut closed = tx.aborted();
    let writer = tokio::spawn(write_loop(wr, rx, tx.clone(), aborted));

    // `Hello` complet dans le délai, d'au plus `HELLO_MAX_FRAME` octets.
    let hello = tokio::time::timeout(
        host.config.hello_timeout,
        read_frame_max(&mut rd, HELLO_MAX_FRAME),
    )
    .await;
    let (proto, pid) = match hello {
        Ok(Ok(Frame::Hello { proto, pid, .. })) => (proto, pid),
        other => {
            let why = match other {
                Err(_) => "délai dépassé".to_string(),
                Ok(Err(e)) => e.to_string(),
                Ok(Ok(_)) => "autre trame".to_string(),
            };
            tracing::warn!(conn, why, "connexion sans Hello : fermée");
            tx.abort();
            let _ = writer.await;
            return;
        }
    };
    // Le handle reste valide : le pipe vit dans les deux moitiés.
    let verified = security::verify_client(
        handle as std::os::windows::io::RawHandle,
        pid,
        &host.me,
        &host.config.images,
    );
    drop(pending);
    let client = match verified {
        Ok(c) => c,
        Err(reason) => {
            tracing::warn!(conn, pid, reason, "client refusé");
            tx.send(hello_ack(false, Some(reason)));
            tx.close();
            let _ = writer.await;
            return;
        }
    };
    let interface = proto == PROTOCOL_VERSION;
    if interface {
        tx.send(hello_ack(true, None));
        host.registry.connect(conn, client.pid, tx.clone());
        tracing::info!(conn, pid, image = %client.image.display(), "client accepté");
    } else {
        let reason = format!(
            "protocole {proto} différent de celui de l'hôte ({PROTOCOL_VERSION}) : seule ShutdownWhenIdle est acceptée"
        );
        tracing::warn!(conn, pid, reason);
        tx.send(hello_ack(false, Some(reason)));
    }

    loop {
        let frame = tokio::select! {
            f = read_frame(&mut rd) => f,
            _ = closed.wait_for(|a| *a) => break,
        };
        let frame = match frame {
            Ok(f) => f,
            Err(e) => {
                tracing::debug!(conn, "lecture : {e}");
                break;
            }
        };
        match frame {
            Frame::ShutdownWhenIdle => {
                tracing::info!(
                    conn,
                    "ShutdownWhenIdle : sortie dès qu'aucune session ne vit"
                );
                host.life.lock().unwrap().shutdown_when_idle();
            }
            Frame::Request { id, req } => {
                if !interface {
                    respond(
                        &tx,
                        id,
                        Err(CoreError::Unsupported(format!(
                            "protocole {proto} refusé : seule ShutdownWhenIdle est acceptée"
                        ))),
                    );
                } else if !host.registry.is_current(conn) {
                    respond(
                        &tx,
                        id,
                        Err(CoreError::Rejected("client remplacé par un autre".into())),
                    );
                } else {
                    let host = host.clone();
                    let out = tx.clone();
                    let client = client.clone();
                    tokio::spawn(async move {
                        handle_request(&host, conn, &client, id, req, &out).await;
                    });
                }
            }
            other => {
                tracing::warn!(conn, "trame inattendue : {other:?}");
            }
        }
    }
    host.registry.disconnect(conn);
    tx.close();
    drop(tx);
    let _ = writer.await;
}

async fn handle_request(
    host: &Arc<Host>,
    conn: u64,
    client: &VerifiedClient,
    id: u64,
    req: Request,
    out: &Outbox,
) {
    let reg = &host.registry;
    let res = match req {
        Request::StartMain(s) => reg.start_main(conn, s).await.map(Response::Started),
        Request::Send { session, text } => reg.send(&session, &text).map(|_| Response::Done),
        Request::Interrupt {
            session,
            cancel_queued,
        } => reg
            .interrupt(&session, cancel_queued)
            .await
            .map(Response::Interrupted),
        Request::SetModel { session, model } => reg
            .set_model(&session, &model)
            .await
            .map(|model| Response::Model { model }),
        Request::Answer {
            session,
            request_id,
            answers,
            response,
        } => reg
            .answer(&session, &request_id, &answers, response.as_deref())
            .map(|_| Response::Done),
        Request::Skip {
            session,
            request_id,
            reason,
        } => reg
            .skip(&session, &request_id, reason)
            .map(|_| Response::Done),
        Request::Stop { session } => reg.stop(&session).await.map(Response::Stopped),
        Request::History {
            session,
            session_id,
        } => reg
            .history(&session, session_id)
            .await
            .map(Response::History),
        Request::Attach { page_gen } => {
            // Réponse mise en file par le registre, sous la porte.
            reg.attach(conn, id, page_gen);
            host.life.lock().unwrap().attached();
            return;
        }
        Request::Detach { page_gen } => reg.detach(conn, page_gen).map(|_| Response::Done),
        Request::AllIdle => Ok(Response::Idle {
            idle: reg.all_idle(),
        }),
        Request::HoldForRestart { secs } => {
            host.life
                .lock()
                .unwrap()
                .hold(Instant::now(), Duration::from_secs(secs));
            tracing::info!(secs, "redémarrage annoncé : sessions gardées sans client");
            Ok(Response::Done)
        }
        Request::StopAll => {
            let n = reg.stop_all().await;
            tracing::info!(n, "fermeture de l'app : sessions arrêtées");
            Ok(Response::Done)
        }
        Request::RunUpdate(r) => start_update(host, client, r).await.map(|_| Response::Done),
        Request::RemoteControl { session, req } => reg
            .remote_control(&session, req)
            .await
            .map(Response::Bridge),
        Request::FormAnswer {
            session,
            form_id,
            answer,
        } => reg
            .answer_form(&session, &form_id, &answer)
            .map(|_| Response::Done),
        Request::FormResend { session, form_id } => {
            reg.resend_form(&session, &form_id).map(|_| Response::Done)
        }
    };
    respond(out, id, res);
}

/// Mise à jour en cours : tenue du drapeau `updating` et, une fois le
/// lanceur parti, de `Lifecycle::busy`. Tout est rendu à la destruction,
/// y compris si le lanceur panique.
struct UpdateGuard {
    host: Arc<Host>,
    busy: bool,
}

impl UpdateGuard {
    /// `None` si une mise à jour est déjà en cours.
    fn take(host: &Arc<Host>) -> Option<Self> {
        host.updating
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        Some(UpdateGuard {
            host: host.clone(),
            busy: false,
        })
    }

    fn set_busy(&mut self) {
        self.host
            .life
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .busy(true);
        self.busy = true;
    }
}

impl Drop for UpdateGuard {
    fn drop(&mut self) {
        if self.busy {
            self.host
                .life
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .busy(false);
        }
        self.host.updating.store(false, Ordering::SeqCst);
    }
}

/// Valide `RunUpdate` puis lance le lanceur en tâche de fond (l'hôte ne
/// sort pas tant qu'il tourne : `Lifecycle::busy`). Une seule mise à jour à
/// la fois : une seconde (même pendant la validation de la première) est
/// refusée, sans quoi elle écraserait le `.old` du retour arrière.
async fn start_update(
    host: &Arc<Host>,
    client: &VerifiedClient,
    r: proto::RunUpdate,
) -> Result<(), CoreError> {
    let Some(paths) = host.config.update.clone() else {
        return Err(CoreError::Unsupported("mise à jour indisponible".into()));
    };
    let Some(mut guard) = UpdateGuard::take(host) else {
        return Err(CoreError::Rejected("mise à jour déjà en cours".into()));
    };
    let (pid, image) = (client.pid, client.image.clone());
    let v = tokio::task::spawn_blocking(move || runner::validate(&r, &paths, pid, &image))
        .await
        .map_err(|e| CoreError::Io(e.to_string()))?
        .map_err(CoreError::InvalidArgument)?;
    guard.set_busy();
    let watch = host.registry.client_pid();
    let t = host.config.runner;
    tokio::spawn(async move {
        let _guard = guard;
        match runner::run(v, watch, t).await {
            Ok(o) => tracing::info!("mise à jour : {o:?}"),
            Err(e) => tracing::error!("mise à jour abandonnée : {e}"),
        }
    });
    Ok(())
}

/// Point d'entrée de l'exe en hôte (`orchestrator.exe --host`), appelé par
/// `host::run` ; renvoie le code de sortie. Journal à part
/// (`orchestrator-host.AAAA-MM-JJ.log`), à côté de celui de l'app.
pub fn main(_args: &[String]) -> i32 {
    crate::logging::init_with_prefix(crate::logging::HOST_LOG_PREFIX);
    let config = match HostConfig::for_user() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("hôte : réglages : {e}");
            return EXIT_ERROR;
        }
    };
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!("hôte : runtime : {e}");
            return EXIT_ERROR;
        }
    };
    match rt.block_on(serve(config)) {
        Ok(()) => EXIT_OK,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            tracing::info!("hôte déjà lancé pour cet utilisateur : {e}");
            EXIT_ALREADY_RUNNING
        }
        Err(e) => {
            tracing::error!("hôte : {e}");
            EXIT_ERROR
        }
    }
}
