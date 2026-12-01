//! Hôte de sessions (J17, étape A) : serveur du named pipe, vérification des
//! clients, client unique, durée de vie, lanceur de mise à jour.
//!
//! Chaque test a son propre nom de pipe (`orchestrator-host-test-<uuid>`) ;
//! les sessions utilisent le faux CLI (`devtools`, `fake_claude.exe`, compilé
//! par `cargo test` du workspace ou `cargo build -p orchestrator-devtools
//! --bin fake_claude`). Le test « hôte tué » relance ce binaire de test en
//! processus hôte (`child_host`, ignoré seul). Le lanceur de mise à jour
//! travaille sur des copies d'exe système dans un dossier temporaire, jamais
//! sur l'exe installé.

#![cfg(windows)]

use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use orchestrator_lib::api::events::{CoreEvent, EventBody, FormCallState};
use orchestrator_lib::api::types::{
    BridgeState, CoreError, FormAnswer, RemoteControlRequest, SessionKey,
};
use orchestrator_lib::host::lifecycle::Timeouts;
use orchestrator_lib::host::proto::{
    Frame, Push, Request, Response, RunUpdate, StartMain, PROTOCOL_VERSION,
};
use orchestrator_lib::host::registry::ClaudeSource;
use orchestrator_lib::host::runner::{self, Outcome, RunnerTimeouts, UpdatePaths};
use orchestrator_lib::host::security::{self, ImagePolicy, PipeSecurity};
use orchestrator_lib::host::server::{self, HostConfig};
use orchestrator_lib::process::supervisor::SessionConfig;
use tokio::io::{ReadHalf, WriteHalf};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::sync::mpsc;

const CHILD_ENV: &str = "HOST_PIPE_CHILD";
const CHILD_CLAUDE_ENV: &str = "HOST_PIPE_CLAUDE";

fn fake_claude() -> PathBuf {
    // target\debug\deps\host_pipe-….exe → target\debug\fake_claude.exe
    let p = std::env::current_exe()
        .unwrap()
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .join("fake_claude.exe");
    assert!(
        p.is_file(),
        "faux CLI absent ({}) : `cargo build -p orchestrator-devtools --bin fake_claude`",
        p.display()
    );
    p
}

fn unique_pipe() -> String {
    format!(r"\\.\pipe\orchestrator-host-test-{}", uuid::Uuid::new_v4())
}

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("orch-host-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Réglages de test : ce binaire est le seul client reconnu.
fn config(pipe: &str) -> HostConfig {
    HostConfig {
        pipe_name: pipe.to_string(),
        sid: security::current_user_sid().unwrap(),
        images: ImagePolicy {
            exact: vec![std::env::current_exe().unwrap()],
            host_copies: None,
        },
        update: None,
        claude: ClaudeSource::Fixed(fake_claude()),
        session: SessionConfig::default(),
        timeouts: Timeouts {
            idle_exit: Duration::from_secs(60),
            orphan_grace: Duration::from_secs(60),
            restart_hold_max: Duration::from_secs(60),
        },
        runner: RunnerTimeouts::default(),
        tick: Duration::from_millis(50),
        hello_timeout: server::HELLO_TIMEOUT,
        max_unverified: server::MAX_UNVERIFIED,
    }
}

type HostTask = tokio::task::JoinHandle<std::io::Result<()>>;

fn start_host(c: HostConfig) -> HostTask {
    tokio::spawn(server::serve(c))
}

async fn open(pipe: &str) -> NamedPipeClient {
    let t0 = Instant::now();
    loop {
        match ClientOptions::new().open(pipe) {
            Ok(c) => return c,
            Err(e) if t0.elapsed() < Duration::from_secs(10) => {
                let _ = e;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => panic!("pipe {pipe} injoignable : {e}"),
        }
    }
}

/// Client de test : trames reçues dans l'ordre, dans `log`.
struct Client {
    wr: WriteHalf<NamedPipeClient>,
    rx: mpsc::UnboundedReceiver<Frame>,
    /// Toutes les trames reçues, dans l'ordre (hors `HelloAck`).
    log: Vec<Frame>,
    next: u64,
    closed: bool,
    /// Tâche de lecture : abandonnée à la destruction (la moitié lecture
    /// garde sinon le pipe ouvert).
    reader: tokio::task::JoinHandle<()>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

async fn reader(mut rd: ReadHalf<NamedPipeClient>, tx: mpsc::UnboundedSender<Frame>) {
    while let Ok(f) = server::read_frame(&mut rd).await {
        if tx.send(f).is_err() {
            break;
        }
    }
}

impl Client {
    async fn connect(pipe: &str) -> Client {
        let (rd, wr) = tokio::io::split(open(pipe).await);
        let (tx, rx) = mpsc::unbounded_channel();
        let reader = tokio::spawn(reader(rd, tx));
        Client {
            wr,
            rx,
            log: Vec::new(),
            next: 1,
            closed: false,
            reader,
        }
    }

    async fn send(&mut self, f: &Frame) {
        server::write_frame(&mut self.wr, f).await.unwrap();
    }

    /// Octets bruts (trames malformées) ; l'hôte peut déjà avoir fermé.
    async fn send_raw(&mut self, b: &[u8]) {
        use tokio::io::AsyncWriteExt;
        let _ = self.wr.write_all(b).await;
        let _ = self.wr.flush().await;
    }

    /// `Hello` puis `HelloAck` : (accepted, reason).
    async fn hello(&mut self, proto: u32) -> (bool, Option<String>) {
        self.send(&Frame::Hello {
            proto,
            build_commit: "test".into(),
            host_fp: "0000000000000000".into(),
            pid: std::process::id(),
        })
        .await;
        match self.recv(Duration::from_secs(10)).await {
            Some(Frame::HelloAck {
                accepted,
                reason,
                proto: p,
                pid,
                ..
            }) => {
                assert_eq!(p, PROTOCOL_VERSION);
                assert!(pid > 0);
                (accepted, reason)
            }
            other => panic!("HelloAck attendu : {other:?}"),
        }
    }

    async fn recv(&mut self, within: Duration) -> Option<Frame> {
        match tokio::time::timeout(within, self.rx.recv()).await {
            Ok(Some(f)) => Some(f),
            Ok(None) => {
                self.closed = true;
                None
            }
            Err(_) => None,
        }
    }

    /// Envoie une requête et attend sa réponse (les autres trames vont au
    /// journal).
    async fn request(&mut self, req: Request) -> Result<Response, CoreError> {
        self.request_within(req, Duration::from_secs(30)).await
    }

    /// Comme [`Client::request`], avec une attente maximale `within`.
    async fn request_within(
        &mut self,
        req: Request,
        within: Duration,
    ) -> Result<Response, CoreError> {
        let id = self.next;
        self.next += 1;
        self.send(&Frame::Request { id, req }).await;
        let t0 = Instant::now();
        loop {
            let left = within.saturating_sub(t0.elapsed());
            match self.recv(left).await {
                Some(Frame::Response { id: rid, res }) if rid == id => {
                    self.log.push(Frame::Response {
                        id: rid,
                        res: res.clone(),
                    });
                    return res;
                }
                Some(f) => self.log.push(f),
                None => panic!("pas de réponse à la requête {id} (fermé : {})", self.closed),
            }
        }
    }

    /// Lit les trames jusqu'à ce que `f` soit vrai sur le journal.
    async fn wait_log(&mut self, what: &str, within: Duration, f: impl Fn(&[Frame]) -> bool) {
        let t0 = Instant::now();
        while !f(&self.log) {
            let left = within.saturating_sub(t0.elapsed());
            assert!(!left.is_zero(), "{what} : pas atteint en {within:?}");
            if let Some(fr) = self.recv(left).await {
                self.log.push(fr);
            }
        }
    }

    /// Attend la fermeture de la connexion par l'hôte.
    async fn wait_closed(&mut self, within: Duration) -> bool {
        let t0 = Instant::now();
        while !self.closed && t0.elapsed() < within {
            if let Some(fr) = self.recv(within.saturating_sub(t0.elapsed())).await {
                self.log.push(fr);
            }
        }
        self.closed
    }
}

/// Événements poussés au client, dans l'ordre, avec leur `page_gen`.
fn pushed(log: &[Frame]) -> Vec<(u64, CoreEvent)> {
    log.iter()
        .filter_map(|f| match f {
            Frame::Push(Push::Events { page_gen, batch }) => Some(
                batch
                    .iter()
                    .map(|e| (*page_gen, e.clone()))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect()
}

fn turn_results(log: &[Frame]) -> usize {
    pushed(log)
        .iter()
        .filter(|(_, e)| matches!(e.body, EventBody::TurnResult { .. }))
        .count()
}

async fn start_main(c: &mut Client, cwd: &Path) -> (orchestrator_lib::api::types::SessionKey, u32) {
    match c
        .request(Request::StartMain(StartMain {
            cwd: cwd.display().to_string(),
            resume: None,
            model: None,
            patience: None,
        }))
        .await
    {
        Ok(Response::Started(s)) => (s.session, s.pid),
        other => panic!("Started attendu : {other:?}"),
    }
}

async fn assert_exits(pid: u32, within: Duration, what: &str) {
    assert!(
        runner::wait_pid_exit(pid, within).await,
        "{what} : pid {pid} toujours vivant"
    );
}

fn alive(pid: u32) -> bool {
    !runner_wait_now(pid)
}

fn runner_wait_now(pid: u32) -> bool {
    // Fini (ou introuvable) sans attente ?
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(runner::wait_pid_exit(pid, Duration::ZERO))
    })
}

// --- Sécurité du pipe -------------------------------------------------------

/// Critère 6 : la DACL du pipe ne contient que le SID de l'utilisateur.
#[tokio::test(flavor = "multi_thread")]
async fn dacl_is_user_sid_only() {
    let sid = security::current_user_sid().unwrap();
    let sec = PipeSecurity::for_sid(&sid).unwrap();
    let pipe = unique_pipe();
    let _server = server::bind(&pipe, &sec, true).unwrap();
    let client = ClientOptions::new().open(&pipe).unwrap();
    let dacl = security::handle_dacl_sddl(client.as_raw_handle()).unwrap();
    assert_eq!(dacl, format!("D:P(A;;FA;;;{sid})"));
    // Label explicite : intégrité moyenne, pas d'écriture depuis un niveau
    // inférieur (même SID à intégrité basse refusé).
    let label = security::handle_label_sddl(client.as_raw_handle()).unwrap();
    // Relu, Windows ajoute le drapeau de contrôle `AI` au SACL.
    assert!(
        label == "S:(ML;;NW;;;ME)" || label == "S:AI(ML;;NW;;;ME)",
        "{label}"
    );
    assert_eq!(
        security::pipe_server_pid(client.as_raw_handle()).unwrap(),
        std::process::id()
    );
}

/// Un seul hôte par utilisateur : un second premier exemplaire est refusé.
#[tokio::test(flavor = "multi_thread")]
async fn second_server_is_refused() {
    let sec = PipeSecurity::for_sid(&security::current_user_sid().unwrap()).unwrap();
    let pipe = unique_pipe();
    let _first = server::bind(&pipe, &sec, true).unwrap();
    let e = server::bind(&pipe, &sec, true).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{e}");
    // Par `serve` aussi.
    let e = server::serve(config(&pipe)).await.unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{e}");
}

/// Critère 6 : un client d'image non reconnue est refusé et déconnecté.
#[tokio::test(flavor = "multi_thread")]
async fn unknown_image_is_refused() {
    let pipe = unique_pipe();
    let mut c = config(&pipe);
    c.images = ImagePolicy {
        exact: vec![PathBuf::from(r"C:\nulle-part\orchestrator.exe")],
        host_copies: Some(PathBuf::from(r"C:\nulle-part\host")),
    };
    let host = start_host(c);
    let mut cl = Client::connect(&pipe).await;
    let (accepted, reason) = cl.hello(PROTOCOL_VERSION).await;
    assert!(!accepted);
    assert!(reason.unwrap().contains("image non reconnue"));
    assert!(
        cl.wait_closed(Duration::from_secs(5)).await,
        "connexion fermée"
    );
    host.abort();
}

/// Critère 7 : un client d'un autre protocole ne peut que demander
/// `ShutdownWhenIdle`.
#[tokio::test(flavor = "multi_thread")]
async fn other_protocol_only_gets_shutdown_when_idle() {
    let pipe = unique_pipe();
    let host = start_host(config(&pipe));
    let mut cl = Client::connect(&pipe).await;
    let (accepted, reason) = cl.hello(PROTOCOL_VERSION + 1).await;
    assert!(!accepted);
    assert!(reason.unwrap().contains("ShutdownWhenIdle"));
    for req in [
        Request::AllIdle,
        Request::StopAll,
        Request::Attach { page_gen: 1 },
        Request::StartMain(StartMain {
            cwd: std::env::temp_dir().display().to_string(),
            resume: None,
            model: None,
            patience: None,
        }),
    ] {
        let r = cl.request(req).await;
        assert!(matches!(r, Err(CoreError::Unsupported(_))), "{r:?}");
    }
    assert!(!host.is_finished());
    cl.send(&Frame::ShutdownWhenIdle).await;
    let r = tokio::time::timeout(Duration::from_secs(5), host)
        .await
        .expect("hôte sorti après ShutdownWhenIdle");
    r.unwrap().unwrap();
}

// --- Sessions ----------------------------------------------------------------

/// Rattachement pendant qu'une session émet : instantané `0..n`, puis les
/// lots poussés continuent à `n`, sans trou ni doublon, tous de la nouvelle
/// génération de page (même garantie que `attach_sessions`, J14).
#[tokio::test(flavor = "multi_thread")]
async fn attach_has_no_seq_gap() {
    let pipe = unique_pipe();
    let host = start_host(config(&pipe));
    let dir = temp_dir("attach");
    let mut c = Client::connect(&pipe).await;
    assert!(c.hello(PROTOCOL_VERSION).await.0);
    match c.request(Request::Attach { page_gen: 1 }).await {
        Ok(Response::Attached { sessions }) => assert!(sessions.is_empty()),
        other => panic!("{other:?}"),
    }
    let (key, pid) = start_main(&mut c, &dir).await;
    for round in 0..5u64 {
        let page = round + 2;
        c.request(Request::Send {
            session: key.clone(),
            text: format!("message {round}"),
        })
        .await
        .unwrap();
        // Rattachement pendant le tour (page rechargée).
        c.request(Request::Detach { page_gen: page }).await.unwrap();
        let at = c.log.len();
        let snap = match c.request(Request::Attach { page_gen: page }).await {
            Ok(Response::Attached { sessions }) => {
                assert_eq!(sessions.len(), 1);
                assert_eq!(sessions[0].pid, pid, "même processus");
                sessions[0].events.clone()
            }
            other => panic!("{other:?}"),
        };
        for (i, e) in snap.iter().enumerate() {
            assert_eq!(e.seq, i as u64, "instantané contigu");
        }
        let want = round as usize + 1;
        c.wait_log("fin du tour", Duration::from_secs(20), |log| {
            turn_results(&log[at..])
                + snap
                    .iter()
                    .filter(|e| matches!(e.body, EventBody::TurnResult { .. }))
                    .count()
                >= want
        })
        .await;
        // Après la réponse d'Attach : page `page` seulement, à partir de n.
        let pos = c.log[at..]
            .iter()
            .position(|f| {
                matches!(
                    f,
                    Frame::Response {
                        res: Ok(Response::Attached { .. }),
                        ..
                    }
                )
            })
            .unwrap()
            + at;
        let after_attach = pushed(&c.log[pos + 1..]);
        let mut next = snap.len() as u64;
        for (pg, e) in &after_attach {
            assert_eq!(*pg, page, "lot d'une ancienne page après Attach");
            assert_eq!(e.seq, next, "trou ou doublon après Attach");
            next += 1;
        }
    }
    c.request(Request::StopAll).await.unwrap();
    assert_exits(pid, Duration::from_secs(10), "StopAll").await;
    host.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Un nouveau client remplace l'ancien : `Push::Replaced`, connexion
/// fermée ; le nouveau retrouve la même session.
#[tokio::test(flavor = "multi_thread")]
async fn new_client_replaces_old() {
    let pipe = unique_pipe();
    let host = start_host(config(&pipe));
    let dir = temp_dir("replace");
    let mut a = Client::connect(&pipe).await;
    assert!(a.hello(PROTOCOL_VERSION).await.0);
    a.request(Request::Attach { page_gen: 1 }).await.unwrap();
    let (key, pid) = start_main(&mut a, &dir).await;

    let mut b = Client::connect(&pipe).await;
    assert!(b.hello(PROTOCOL_VERSION).await.0);
    a.wait_log("Push::Replaced", Duration::from_secs(5), |log| {
        log.iter().any(|f| matches!(f, Frame::Push(Push::Replaced)))
    })
    .await;
    assert!(
        a.wait_closed(Duration::from_secs(5)).await,
        "ancien client fermé"
    );

    match b.request(Request::Attach { page_gen: 7 }).await {
        Ok(Response::Attached { sessions }) => {
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].session, key);
            assert_eq!(sessions[0].pid, pid);
        }
        other => panic!("{other:?}"),
    }
    b.request(Request::Send {
        session: key.clone(),
        text: "bonjour".into(),
    })
    .await
    .unwrap();
    b.wait_log(
        "tour sur le nouveau client",
        Duration::from_secs(20),
        |log| turn_results(log) >= 1,
    )
    .await;
    assert!(pushed(&b.log).iter().all(|(pg, _)| *pg == 7));
    match b.request(Request::AllIdle).await {
        Ok(Response::Idle { idle }) => assert!(idle),
        other => panic!("{other:?}"),
    }
    match b.request(Request::Stop { session: key }).await {
        Ok(Response::Stopped(_)) => {}
        other => panic!("{other:?}"),
    }
    assert_exits(pid, Duration::from_secs(10), "Stop").await;
    host.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Critère 5 : sans session ni client, l'hôte sort après `idle_exit`.
#[tokio::test(flavor = "multi_thread")]
async fn exits_after_idle() {
    let pipe = unique_pipe();
    let mut c = config(&pipe);
    c.timeouts.idle_exit = Duration::from_millis(500);
    let t0 = Instant::now();
    let host = start_host(c);
    {
        // Un client empêche la sortie tant qu'il est là.
        let mut cl = Client::connect(&pipe).await;
        assert!(cl.hello(PROTOCOL_VERSION).await.0);
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert!(!host.is_finished(), "client connecté : l'hôte reste");
    }
    tokio::time::timeout(Duration::from_secs(5), host)
        .await
        .expect("sortie au repos")
        .unwrap()
        .unwrap();
    assert!(t0.elapsed() >= Duration::from_millis(1500));
}

/// Décision 4 : client perdu sans `HoldForRestart` → sessions arrêtées
/// (après le délai de garde), puis l'hôte sort.
#[tokio::test(flavor = "multi_thread")]
async fn lost_client_without_hold_stops_sessions() {
    let pipe = unique_pipe();
    let mut c = config(&pipe);
    c.timeouts.orphan_grace = Duration::from_millis(300);
    c.timeouts.idle_exit = Duration::from_millis(300);
    let host = start_host(c);
    let dir = temp_dir("lost");
    let pid = {
        let mut cl = Client::connect(&pipe).await;
        assert!(cl.hello(PROTOCOL_VERSION).await.0);
        cl.request(Request::Attach { page_gen: 1 }).await.unwrap();
        start_main(&mut cl, &dir).await.1
    };
    assert_exits(pid, Duration::from_secs(10), "session sans client").await;
    tokio::time::timeout(Duration::from_secs(10), host)
        .await
        .expect("hôte sorti")
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// `HoldForRestart` : sessions gardées sans client, puis reprises par le
/// client suivant (même pid, `seq` continus).
#[tokio::test(flavor = "multi_thread")]
async fn hold_keeps_sessions_then_resume() {
    let pipe = unique_pipe();
    let mut c = config(&pipe);
    c.timeouts.orphan_grace = Duration::from_millis(300);
    c.timeouts.idle_exit = Duration::from_millis(300);
    let host = start_host(c);
    let dir = temp_dir("hold");
    let (key, pid, n) = {
        let mut cl = Client::connect(&pipe).await;
        assert!(cl.hello(PROTOCOL_VERSION).await.0);
        cl.request(Request::Attach { page_gen: 1 }).await.unwrap();
        let (key, pid) = start_main(&mut cl, &dir).await;
        cl.request(Request::Send {
            session: key.clone(),
            text: "avant".into(),
        })
        .await
        .unwrap();
        cl.wait_log("premier tour", Duration::from_secs(20), |l| {
            turn_results(l) >= 1
        })
        .await;
        let n = pushed(&cl.log).last().unwrap().1.seq;
        cl.request(Request::HoldForRestart { secs: 30 })
            .await
            .unwrap();
        (key, pid, n)
    };
    // Bien au-delà de `orphan_grace` et `idle_exit`.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(alive(pid), "session gardée pendant le redémarrage");
    assert!(!host.is_finished());

    let mut cl = Client::connect(&pipe).await;
    assert!(cl.hello(PROTOCOL_VERSION).await.0);
    let snap = match cl.request(Request::Attach { page_gen: 1 }).await {
        Ok(Response::Attached { sessions }) => {
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].session, key);
            assert_eq!(sessions[0].pid, pid);
            sessions[0].events.clone()
        }
        other => panic!("{other:?}"),
    };
    assert!(snap.last().unwrap().seq >= n);
    cl.request(Request::Send {
        session: key.clone(),
        text: "après".into(),
    })
    .await
    .unwrap();
    cl.wait_log("tour après reprise", Duration::from_secs(20), |l| {
        turn_results(l) >= 1
    })
    .await;
    let first = pushed(&cl.log).first().unwrap().1.seq;
    assert_eq!(
        first,
        snap.len() as u64,
        "premier seq après rattachement = dernier + 1"
    );
    cl.request(Request::StopAll).await.unwrap();
    assert_exits(pid, Duration::from_secs(10), "StopAll").await;
    drop(cl);
    tokio::time::timeout(Duration::from_secs(10), host)
        .await
        .expect("hôte sorti")
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// J19 : un formulaire dont un sous-agent attend la réponse est gardé
/// pendant un redémarrage de l'app avec le même hôte : la nouvelle app le
/// retrouve au rattachement (journal) et sa réponse, relayée par l'hôte
/// (`FormAnswer`), débloque l'agent. Faux CLI en mode MCP par le fichier
/// `.fake-mcp` du dossier de la session (l'hôte ne passe aucun argument).
#[tokio::test(flavor = "multi_thread")]
async fn waiting_form_survives_restart_with_same_host() {
    let pipe = unique_pipe();
    let mut c = config(&pipe);
    c.timeouts.orphan_grace = Duration::from_millis(300);
    c.timeouts.idle_exit = Duration::from_millis(300);
    let host = start_host(c);
    let dir = temp_dir("form");
    std::fs::write(dir.join(".fake-mcp"), b"").unwrap();
    let waiting = |l: &[Frame]| {
        pushed(l).iter().any(|(_, e)| {
            matches!(
                e.body,
                EventBody::FormCall {
                    state: FormCallState::Waiting,
                    ..
                }
            )
        })
    };
    let (key, pid) = {
        let mut cl = Client::connect(&pipe).await;
        assert!(cl.hello(PROTOCOL_VERSION).await.0);
        cl.request(Request::Attach { page_gen: 1 }).await.unwrap();
        let (key, pid) = start_main(&mut cl, &dir).await;
        cl.request(Request::Send {
            session: key.clone(),
            text: "mcp:ouvrir".into(),
        })
        .await
        .unwrap();
        cl.wait_log("formulaire ouvert", Duration::from_secs(20), |l| {
            turn_results(l) >= 1
        })
        .await;
        cl.request(Request::Send {
            session: key.clone(),
            text: "mcp:agent f1".into(),
        })
        .await
        .unwrap();
        cl.wait_log("sous-agent en attente", Duration::from_secs(20), waiting)
            .await;
        // Pas au repos : un formulaire attend (repli de mise à jour).
        assert!(matches!(
            cl.request(Request::AllIdle).await,
            Ok(Response::Idle { idle: false })
        ));
        cl.request(Request::HoldForRestart { secs: 30 })
            .await
            .unwrap();
        (key, pid)
    };
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(alive(pid), "session gardée pendant le redémarrage");

    let mut cl = Client::connect(&pipe).await;
    assert!(cl.hello(PROTOCOL_VERSION).await.0);
    let snap = match cl.request(Request::Attach { page_gen: 2 }).await {
        Ok(Response::Attached { sessions }) => {
            assert_eq!(sessions.len(), 1);
            sessions[0].events.clone()
        }
        other => panic!("{other:?}"),
    };
    // Rejeu au rattachement : formulaire et appel en attente.
    assert!(snap
        .iter()
        .any(|e| matches!(&e.body, EventBody::FormOpened { form } if form.id == "f1")));
    let states: Vec<FormCallState> = snap
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::FormCall { state, .. } => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(states, [FormCallState::Waiting]);
    // Réponse refusée (version) : rien ne part.
    let bad = cl
        .request(Request::FormAnswer {
            session: key.clone(),
            form_id: "f1".into(),
            answer: FormAnswer::Choix {
                q: "q1".into(),
                version: 2,
                cle: "A".into(),
                note: None,
            },
        })
        .await;
    assert!(matches!(bad, Err(CoreError::InvalidArgument(_))), "{bad:?}");
    // `form_resend` d'un formulaire en cours : refusé.
    assert!(matches!(
        cl.request(Request::FormResend {
            session: key.clone(),
            form_id: "f1".into(),
        })
        .await,
        Err(CoreError::InvalidArgument(_))
    ));
    cl.request(Request::FormAnswer {
        session: key.clone(),
        form_id: "f1".into(),
        answer: FormAnswer::Choix {
            q: "q1".into(),
            version: 1,
            cle: "A".into(),
            note: None,
        },
    })
    .await
    .unwrap();
    cl.wait_log("tour du sous-agent fini", Duration::from_secs(20), |l| {
        turn_results(l) >= 1
    })
    .await;
    let after = pushed(&cl.log);
    assert!(after.iter().all(|(g, _)| *g == 2));
    assert!(after.iter().any(|(_, e)| matches!(
        e.body,
        EventBody::FormCall {
            state: FormCallState::Answered,
            ..
        }
    )));
    assert!(after.iter().any(|(_, e)| matches!(
        &e.body,
        EventBody::ToolResult { content, .. } if format!("{content:?}").contains("[CHOIX] q1 : A (Option A) ·m:m1")
    )));
    cl.request(Request::StopAll).await.unwrap();
    assert_exits(pid, Duration::from_secs(10), "StopAll").await;
    drop(cl);
    tokio::time::timeout(Duration::from_secs(10), host)
        .await
        .expect("hôte sorti")
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// L'hôte refuse les options invalides (pas d'injection d'argument).
#[tokio::test(flavor = "multi_thread")]
async fn invalid_launch_options_are_refused() {
    let pipe = unique_pipe();
    let host = start_host(config(&pipe));
    let mut cl = Client::connect(&pipe).await;
    assert!(cl.hello(PROTOCOL_VERSION).await.0);
    for (resume, model) in [
        (Some("--dangerously-skip-permissions".to_string()), None),
        (None, Some("--settings".to_string())),
        (None, Some("haiku --x".to_string())),
    ] {
        let r = cl
            .request(Request::StartMain(StartMain {
                cwd: std::env::temp_dir().display().to_string(),
                resume,
                model,
                patience: None,
            }))
            .await;
        assert!(matches!(r, Err(CoreError::InvalidArgument(_))), "{r:?}");
    }
    // `RunUpdate` sans chemins de mise à jour : refusé.
    let r = cl
        .request(Request::RunUpdate(RunUpdate {
            exe: r"C:\Windows\System32\cmd.exe".into(),
            sha256: "0".repeat(64),
            installed: r"C:\x\orchestrator.exe".into(),
            restart_id: "r".into(),
            old_pid: std::process::id(),
        }))
        .await;
    assert!(r.is_err(), "{r:?}");
    host.abort();
}

// --- J18 : accès mobile ------------------------------------------------------

fn rc(name: Option<&str>, reattach: Option<&str>) -> RemoteControlRequest {
    RemoteControlRequest {
        enabled: true,
        name: name.map(str::to_string),
        reattach_session_id: reattach.map(str::to_string),
    }
}

fn bridge_events(log: &[Frame]) -> usize {
    pushed(log)
        .iter()
        .filter(|(_, e)| matches!(e.body, EventBody::Bridge { .. }))
        .count()
}

/// J18 : `RemoteControl` est validé par l'hôte (décision 25 : nom trop long,
/// caractère de contrôle ou de format, `reattach_session_id` mal formé → `InvalidArgument`
/// sans rien envoyer au CLI ; session inconnue ou arrêtée → `NotRunning`),
/// puis relayé à la session (faux CLI : `Bridge` avec le `reattach` rendu,
/// état `Connected`). Un client qui se rattache ensuite (app redémarrée,
/// même hôte) retrouve l'état du pont dans le journal (critère 4).
#[tokio::test(flavor = "multi_thread")]
async fn remote_control_is_validated_then_relayed() {
    let pipe = unique_pipe();
    let host = start_host(config(&pipe));
    let mut cl = Client::connect(&pipe).await;
    assert!(cl.hello(PROTOCOL_VERSION).await.0);
    let dir = temp_dir("rc");
    let (key, pid) = start_main(&mut cl, &dir).await;

    let too_long = "a".repeat(101);
    for (what, req) in [
        ("nom trop long", rc(Some(too_long.as_str()), None)),
        ("saut de ligne", rc(Some("projet\ntitre"), None)),
        ("échappement", rc(Some("a\u{1b}[2J"), None)),
        ("nom vide", rc(Some(""), None)),
        ("inversion de sens", rc(Some("p · \u{202E}txt.exe"), None)),
        ("espace sans chasse", rc(Some("p\u{200B}"), None)),
        (
            "reattach sans préfixe",
            rc(Some("p · t"), Some("session_abc")),
        ),
        ("reattach vide", rc(None, Some("cse_"))),
        ("reattach avec espace", rc(None, Some("cse_ab cd"))),
        ("reattach en chemin", rc(None, Some("cse_../x"))),
    ] {
        let r = cl
            .request(Request::RemoteControl {
                session: key.clone(),
                req,
            })
            .await;
        assert!(
            matches!(r, Err(CoreError::InvalidArgument(_))),
            "{what} : {r:?}"
        );
    }
    // Refus de l'hôte : rien n'est parti vers la session (pas d'état du pont).
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Some(f) = cl.recv(Duration::from_millis(50)).await {
        cl.log.push(f);
    }
    assert_eq!(bridge_events(&cl.log), 0, "événement Bridge après un refus");
    assert!(alive(pid), "session toujours vivante");

    // Session inconnue : `NotRunning`.
    let r = cl
        .request(Request::RemoteControl {
            session: SessionKey("inconnue".into()),
            req: rc(Some("p · t"), None),
        })
        .await;
    assert!(matches!(r, Err(CoreError::NotRunning)), "{r:?}");

    // Requête valide : relayée à la session (délai du superviseur : 30 s).
    let r = cl
        .request_within(
            Request::RemoteControl {
                session: key.clone(),
                req: rc(Some("orchestrator · onglet"), Some("cse_01AbC_d-9")),
            },
            Duration::from_secs(45),
        )
        .await;
    // Faux CLI (étape A) : `ok` par défaut, `reattach_session_id` rendu
    // comme `bridge_session_id`.
    match r {
        Ok(Response::Bridge(info)) => {
            assert_eq!(info.bridge_session_id.as_deref(), Some("cse_01AbC_d-9"));
            assert!(
                info.session_url
                    .as_deref()
                    .is_some_and(|u| u.starts_with("https://claude.ai/")),
                "{info:?}"
            );
        }
        r => panic!("Bridge attendu : {r:?}"),
    }
    cl.wait_log("pont connecté", Duration::from_secs(10), |log| {
        pushed(log).iter().any(|(_, e)| {
            matches!(
                e.body,
                EventBody::Bridge {
                    state: BridgeState::Connected,
                    ..
                }
            )
        })
    })
    .await;

    // App redémarrée, même hôte : un nouveau client se rattache ; l'état du
    // pont revient par le journal, sans rien redemander au CLI.
    drop(cl);
    let mut cl = Client::connect(&pipe).await;
    assert!(cl.hello(PROTOCOL_VERSION).await.0);
    let sessions = match cl.request(Request::Attach { page_gen: 2 }).await {
        Ok(Response::Attached { sessions }) => sessions,
        r => panic!("Attached attendu : {r:?}"),
    };
    let s = sessions
        .iter()
        .find(|s| s.session == key)
        .expect("session rendue");
    let last = s.events.iter().rev().find_map(|e| match &e.body {
        EventBody::Bridge {
            state,
            bridge_session_id,
            ..
        } => Some((*state, bridge_session_id.clone())),
        _ => None,
    });
    assert_eq!(
        last,
        Some((BridgeState::Connected, Some("cse_01AbC_d-9".into())))
    );

    // Session arrêtée : `NotRunning`.
    let r = cl
        .request(Request::Stop {
            session: key.clone(),
        })
        .await;
    assert!(matches!(r, Ok(Response::Stopped(_))), "{r:?}");
    let r = cl
        .request(Request::RemoteControl {
            session: key,
            req: rc(None, None),
        })
        .await;
    assert!(matches!(r, Err(CoreError::NotRunning)), "{r:?}");
    host.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

// --- Hôte tué -----------------------------------------------------------------

/// Processus hôte des tests (relancé par `killed_host_leaves_no_child`).
#[test]
#[ignore = "processus hôte lancé par killed_host_leaves_no_child"]
fn child_host() {
    let Ok(pipe) = std::env::var(CHILD_ENV) else {
        return;
    };
    let mut c = config(&pipe);
    c.claude = ClaudeSource::Fixed(PathBuf::from(std::env::var(CHILD_CLAUDE_ENV).unwrap()));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(server::serve(c)).unwrap();
}

/// Critère 4 : hôte tué → aucun processus enfant restant (Job Objects).
#[tokio::test(flavor = "multi_thread")]
async fn killed_host_leaves_no_child() {
    let pipe = unique_pipe();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["child_host", "--exact", "--ignored", "--nocapture"])
        .env(CHILD_ENV, &pipe)
        .env(CHILD_CLAUDE_ENV, fake_claude())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let dir = temp_dir("killed");
    let mut cl = Client::connect(&pipe).await;
    assert!(cl.hello(PROTOCOL_VERSION).await.0);
    let (_, p1) = start_main(&mut cl, &dir).await;
    let (_, p2) = start_main(&mut cl, &dir).await;
    assert!(alive(p1) && alive(p2));
    child.kill().unwrap();
    let t0 = Instant::now();
    assert_exits(p1, Duration::from_secs(1), "hôte tué").await;
    assert_exits(p2, Duration::from_secs(1), "hôte tué").await;
    assert!(t0.elapsed() < Duration::from_secs(1));
    let _ = child.wait();
    assert!(cl.wait_closed(Duration::from_secs(5)).await);
    let _ = std::fs::remove_dir_all(&dir);
}

// --- Lanceur de mise à jour -------------------------------------------------

/// Faux exe d'installation dans un dossier temporaire : `installed` (copie
/// de `old_src`) et `update\abc\orchestrator.exe` (copie de `new_src`).
struct FakeInstall {
    dir: PathBuf,
    paths: UpdatePaths,
    new_exe: PathBuf,
}

fn fake_install(old_src: &Path, new_src: &Path) -> FakeInstall {
    let dir = temp_dir("runner");
    let app = dir.join("app");
    let up = dir.join("update").join("abc");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&up).unwrap();
    let installed = app.join("orchestrator.exe");
    std::fs::copy(old_src, &installed).unwrap();
    let new_exe = up.join("orchestrator.exe");
    std::fs::copy(new_src, &new_exe).unwrap();
    FakeInstall {
        paths: UpdatePaths {
            update_root: dir.join("update"),
            installed,
        },
        new_exe,
        dir,
    }
}

fn sys32(name: &str) -> PathBuf {
    PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
        .join("System32")
        .join(name)
}

/// Processus court dont le pid sert d'« ancienne app ».
fn short_lived() -> std::process::Child {
    std::process::Command::new(sys32("cmd.exe"))
        .args(["/c", "exit", "0"])
        .spawn()
        .unwrap()
}

fn update_req(f: &FakeInstall, sha: &str, old_pid: u32) -> RunUpdate {
    RunUpdate {
        exe: f.new_exe.display().to_string(),
        sha256: sha.into(),
        installed: f.paths.installed.display().to_string(),
        restart_id: "restart-test".into(),
        old_pid,
    }
}

/// SHA-256 invalide : refusé à la validation, et au moment de la copie si
/// l'exe a changé entre-temps ; rien n'est touché.
#[tokio::test(flavor = "multi_thread")]
async fn runner_refuses_bad_sha() {
    let f = fake_install(&sys32("where.exe"), &sys32("whoami.exe"));
    let old_bytes = std::fs::read(&f.paths.installed).unwrap();
    let mut old = short_lived();
    let pid = old.id();
    let installed = f.paths.installed.clone();
    let e = runner::validate(
        &update_req(&f, &"a".repeat(64), pid),
        &f.paths,
        pid,
        &installed,
    )
    .unwrap_err();
    assert!(e.contains("SHA-256"), "{e}");

    let sha = runner::sha256_file(&f.new_exe).unwrap();
    let v = runner::validate(&update_req(&f, &sha, pid), &f.paths, pid, &installed).unwrap();
    // L'exe change après la validation.
    std::fs::write(&f.new_exe, b"autre contenu").unwrap();
    let _ = old.wait();
    let (_tx, rx) = tokio::sync::watch::channel(None);
    let e = runner::run(v, rx, RunnerTimeouts::default())
        .await
        .unwrap_err();
    assert!(e.contains("SHA-256"), "{e}");
    assert_eq!(std::fs::read(&f.paths.installed).unwrap(), old_bytes);
    assert!(!runner::old_path(&f.paths.installed).exists());
    std::fs::remove_dir_all(&f.dir).unwrap();
}

/// Critère 8 : nouvel exe qui ne se connecte pas (il sort aussitôt) →
/// `.old` remis en place et ancien exe relancé.
#[tokio::test(flavor = "multi_thread")]
async fn runner_rolls_back_when_new_exe_does_not_connect() {
    let f = fake_install(&sys32("where.exe"), &sys32("whoami.exe"));
    let old_bytes = std::fs::read(&f.paths.installed).unwrap();
    let mut old = short_lived();
    let pid = old.id();
    let sha = runner::sha256_file(&f.new_exe).unwrap();
    let installed = f.paths.installed.clone();
    let v = runner::validate(&update_req(&f, &sha, pid), &f.paths, pid, &installed).unwrap();
    let _ = old.wait();
    let (_tx, rx) = tokio::sync::watch::channel(None);
    let t0 = Instant::now();
    let o = runner::run(
        v,
        rx,
        RunnerTimeouts {
            old_app_exit: Duration::from_secs(10),
            new_app_connect: Duration::from_secs(3),
        },
    )
    .await
    .unwrap();
    match &o {
        Outcome::RolledBack { relaunched, reason } => {
            assert!(relaunched.is_some(), "ancien exe relancé : {reason}");
        }
        other => panic!("retour attendu : {other:?}"),
    }
    assert!(
        t0.elapsed() < Duration::from_secs(25),
        "retour en moins de 25 s"
    );
    assert_eq!(
        std::fs::read(&f.paths.installed).unwrap(),
        old_bytes,
        "ancien exe en place"
    );
    assert!(
        !runner::old_path(&f.paths.installed).exists(),
        ".old consommé"
    );
    if let Outcome::RolledBack {
        relaunched: Some(p),
        ..
    } = o
    {
        assert_exits(p, Duration::from_secs(10), "ancien exe relancé").await;
    }
    // Dossier supprimable : plus aucun processus n'y tourne.
    let t0 = Instant::now();
    while std::fs::remove_dir_all(&f.dir).is_err() {
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "dossier temporaire verrouillé"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// --- Avant `Hello` ------------------------------------------------------------

/// `Hello` absent ou en retard : connexion fermée après le délai, sans
/// `HelloAck`.
#[tokio::test(flavor = "multi_thread")]
async fn missing_or_late_hello_is_closed() {
    let pipe = unique_pipe();
    let mut c = config(&pipe);
    c.hello_timeout = Duration::from_millis(300);
    let host = start_host(c);
    let mut silent = Client::connect(&pipe).await;
    let t0 = Instant::now();
    assert!(silent.wait_closed(Duration::from_secs(5)).await, "fermée");
    assert!(t0.elapsed() >= Duration::from_millis(250));
    assert!(silent.log.is_empty(), "aucune trame : {:?}", silent.log);

    let mut late = Client::connect(&pipe).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    late.send_raw(
        &orchestrator_lib::host::proto::encode(&Frame::Hello {
            proto: PROTOCOL_VERSION,
            build_commit: "t".into(),
            host_fp: "0000000000000000".into(),
            pid: std::process::id(),
        })
        .unwrap(),
    )
    .await;
    assert!(late.wait_closed(Duration::from_secs(5)).await);
    assert!(
        !late.log.iter().any(|f| matches!(f, Frame::HelloAck { .. })),
        "{:?}",
        late.log
    );
    host.abort();
}

/// JSON malformé ou trame annoncée trop grande avant `Hello` : fermée
/// aussitôt (rien n'est alloué pour la longueur annoncée).
#[tokio::test(flavor = "multi_thread")]
async fn malformed_or_oversized_first_frame_is_closed() {
    let pipe = unique_pipe();
    let host = start_host(config(&pipe));
    let mut bad = Client::connect(&pipe).await;
    let mut b = 5u32.to_le_bytes().to_vec();
    b.extend_from_slice(b"{oops");
    bad.send_raw(&b).await;
    assert!(
        bad.wait_closed(Duration::from_secs(3)).await,
        "JSON malformé"
    );
    assert!(bad.log.is_empty());

    for n in [
        server::HELLO_MAX_FRAME as u32 + 1,
        orchestrator_lib::host::proto::MAX_FRAME as u32,
    ] {
        let mut big = Client::connect(&pipe).await;
        let t0 = Instant::now();
        big.send_raw(&n.to_le_bytes()).await;
        assert!(big.wait_closed(Duration::from_secs(3)).await, "{n} octets");
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "fermée sans attendre le corps"
        );
    }
    // L'hôte sert toujours.
    let mut ok = Client::connect(&pipe).await;
    assert!(ok.hello(PROTOCOL_VERSION).await.0);
    host.abort();
}

/// Au plus `max_unverified` connexions non vérifiées : la suivante est
/// fermée aussitôt ; la place se libère après le délai de `Hello`.
#[tokio::test(flavor = "multi_thread")]
async fn unverified_connections_are_capped() {
    let pipe = unique_pipe();
    let mut c = config(&pipe);
    c.max_unverified = 2;
    c.hello_timeout = Duration::from_millis(1500);
    let host = start_host(c);
    let s1 = Client::connect(&pipe).await;
    let s2 = Client::connect(&pipe).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut third = Client::connect(&pipe).await;
    assert!(
        third.wait_closed(Duration::from_millis(800)).await,
        "troisième connexion non vérifiée fermée aussitôt"
    );
    // Les deux muettes expirent : un vrai client passe.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let mut ok = Client::connect(&pipe).await;
    assert!(ok.hello(PROTOCOL_VERSION).await.0);
    drop((s1, s2));
    host.abort();
}

// --- Mise à jour : une seule à la fois ----------------------------------------

/// Deux `RunUpdate` : la seconde est refusée tant que la première tourne,
/// puis le drapeau est rendu. L'« exe installé » est ce binaire de test
/// (client reconnu) et l'ancienne app est ce processus, qui ne se ferme pas :
/// le lanceur abandonne au délai d'attente, avant toute copie.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_run_update_is_rejected() {
    let pipe = unique_pipe();
    let dir = temp_dir("double");
    let up = dir.join("update").join("abc");
    std::fs::create_dir_all(&up).unwrap();
    let exe = up.join("orchestrator.exe");
    std::fs::write(&exe, b"nouvel exe").unwrap();
    let me = std::env::current_exe().unwrap();
    let mut c = config(&pipe);
    c.update = Some(UpdatePaths {
        update_root: dir.join("update"),
        installed: me.clone(),
    });
    c.runner.old_app_exit = Duration::from_millis(1500);
    let host = start_host(c);
    let mut cl = Client::connect(&pipe).await;
    assert!(cl.hello(PROTOCOL_VERSION).await.0);
    let req = || {
        Request::RunUpdate(RunUpdate {
            exe: exe.display().to_string(),
            sha256: runner::sha256_hex(b"nouvel exe").to_ascii_uppercase(),
            installed: me.display().to_string(),
            restart_id: "double".into(),
            old_pid: std::process::id(),
        })
    };
    assert!(matches!(cl.request(req()).await, Ok(Response::Done)));
    let r = cl.request(req()).await;
    assert!(matches!(r, Err(CoreError::Rejected(_))), "{r:?}");
    // Premier lanceur abandonné (ancienne app toujours là) : drapeau rendu.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(matches!(cl.request(req()).await, Ok(Response::Done)));
    assert!(me.is_file(), "exe de test intact");
    assert!(!runner::old_path(&me).exists() && !runner::new_path(&me).exists());
    host.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Chemin de succès : nouvel exe en place, connecté (simulé par le pid
/// annoncé au lancement), `.old` gardé.
#[tokio::test(flavor = "multi_thread")]
async fn runner_replaces_and_keeps_old() {
    let f = fake_install(&sys32("where.exe"), &sys32("whoami.exe"));
    let old_bytes = std::fs::read(&f.paths.installed).unwrap();
    let new_bytes = std::fs::read(&f.new_exe).unwrap();
    let mut old = short_lived();
    let pid = old.id();
    let sha = runner::sha256_file(&f.new_exe).unwrap();
    let installed = f.paths.installed.clone();
    let v = runner::validate(&update_req(&f, &sha, pid), &f.paths, pid, &installed).unwrap();
    let _ = old.wait();
    let (tx, rx) = tokio::sync::watch::channel(None);
    let o = runner::run_with(v, rx, RunnerTimeouts::default(), move |p| {
        // Le nouvel exe « se connecte ».
        tx.send_replace(Some(p));
        std::mem::forget(tx);
    })
    .await
    .unwrap();
    let Outcome::Replaced { pid: new_pid } = o else {
        panic!("remplacement attendu : {o:?}");
    };
    assert_eq!(std::fs::read(&f.paths.installed).unwrap(), new_bytes);
    assert_eq!(
        std::fs::read(runner::old_path(&f.paths.installed)).unwrap(),
        old_bytes,
        ".old gardé"
    );
    assert!(!runner::new_path(&f.paths.installed).exists());
    assert_exits(new_pid, Duration::from_secs(10), "nouvel exe").await;
    let t0 = Instant::now();
    while std::fs::remove_dir_all(&f.dir).is_err() {
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "dossier temporaire verrouillé"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// `HoldForRestart { secs: 0 }` (rattachement abandonné, étape C) annule la
/// garde annoncée : client perdu ensuite → sessions arrêtées après
/// `orphan_grace`, comme sans annonce.
#[tokio::test(flavor = "multi_thread")]
async fn zero_hold_cancels_previous_hold() {
    let pipe = unique_pipe();
    let mut c = config(&pipe);
    c.timeouts.orphan_grace = Duration::from_millis(300);
    c.timeouts.idle_exit = Duration::from_millis(300);
    let host = start_host(c);
    let dir = temp_dir("hold0");
    let pid = {
        let mut cl = Client::connect(&pipe).await;
        assert!(cl.hello(PROTOCOL_VERSION).await.0);
        cl.request(Request::Attach { page_gen: 1 }).await.unwrap();
        let (_, pid) = start_main(&mut cl, &dir).await;
        cl.request(Request::HoldForRestart { secs: 30 })
            .await
            .unwrap();
        cl.request(Request::HoldForRestart { secs: 0 })
            .await
            .unwrap();
        pid
    };
    assert_exits(pid, Duration::from_secs(10), "garde annulée, client perdu").await;
    tokio::time::timeout(Duration::from_secs(10), host)
        .await
        .expect("hôte sorti")
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Événements d'une session reçus par une destination de test.
fn recording(
    page_gen: u64,
) -> (
    orchestrator_lib::process::supervisor::Attachment,
    std::sync::Arc<std::sync::Mutex<Vec<CoreEvent>>>,
) {
    let got: std::sync::Arc<std::sync::Mutex<Vec<CoreEvent>>> = Default::default();
    let g = got.clone();
    let sink: orchestrator_lib::state::batcher::Sink = std::sync::Arc::new(move |b| {
        g.lock().unwrap().extend(b);
        true
    });
    (
        orchestrator_lib::process::supervisor::Attachment { sink, page_gen },
        got,
    )
}

/// Correctif J18 : page rattachée (`attach_sessions`), puis `start_session`
/// par le backend distant, contre le vrai hôte et le faux CLI. Les
/// événements émis par l'hôte avant que l'app lise `Started` (`starting`,
/// `ready`, `status`) arrivent sur le canal de `start_session`, dans l'ordre,
/// sans trou ni doublon, et pas sur celui de la page : `ready` y porte
/// `remote_control_available` (bouton « Accès mobile »).
#[tokio::test(flavor = "multi_thread")]
async fn start_with_an_attached_page_routes_ready_to_the_start_channel() {
    use orchestrator_lib::api::backend::SessionBackend;
    use orchestrator_lib::api::remote::RemoteBackend;
    use orchestrator_lib::host::client::{ClientConfig, HelloInfo, HostCheck};

    let pipe = unique_pipe();
    let host = start_host(config(&pipe));
    let dir = temp_dir("startpage");
    let cfg = ClientConfig {
        pipe: pipe.clone(),
        check: HostCheck::Exact(std::env::current_exe().unwrap()),
        spawn: None,
        hello: HelloInfo::current(),
        connect_timeout: Duration::from_secs(10),
    };
    // Sans lancement d'hôte : `NotFound` tant que le serveur n'écoute pas.
    let t0 = Instant::now();
    let backend = loop {
        match RemoteBackend::connect(cfg.clone()).await {
            Ok(b) => break b,
            Err(e) if t0.elapsed() < Duration::from_secs(10) => {
                let _ = e;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => panic!("hôte de test injoignable : {e:?}"),
        }
    };
    let (page, page_got) = recording(1);
    assert!(backend.attach_all(page).await.unwrap().is_empty());
    let (start, start_got) = recording(1);
    let started = backend
        .start_main(
            StartMain {
                cwd: dir.display().to_string(),
                resume: None,
                model: None,
                patience: None,
            },
            start,
        )
        .await
        .unwrap();
    let key = started.session.clone();
    let t0 = Instant::now();
    while !start_got
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e.body, EventBody::Ready { .. }))
        && t0.elapsed() < Duration::from_secs(10)
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let got = start_got.lock().unwrap().clone();
    let leaked: Vec<String> = page_got
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.session == key)
        .map(|e| format!("{}:{:?}", e.seq, e.body))
        .collect();
    assert!(
        leaked.is_empty(),
        "événements de la session partis vers la page : {leaked:?}"
    );
    assert!(
        matches!(
            got.first().map(|e| &e.body),
            Some(EventBody::Starting { .. })
        ),
        "premier événement du canal de start_session : {:?}",
        got.first().map(|e| &e.body)
    );
    let ready = got
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Ready {
                remote_control_available,
                ..
            } => Some(*remote_control_available),
            _ => None,
        })
        .expect("ready sur le canal de start_session");
    assert_eq!(ready, Some(true));
    for w in got.windows(2) {
        assert_eq!(w[1].seq, w[0].seq + 1, "trou ou doublon de seq");
    }
    assert!(got.iter().all(|e| e.session == key));
    assert_eq!(backend.router().starts_in_flight(), 0, "lancement terminé");
    backend.stop_all().await;
    assert_exits(started.pid, Duration::from_secs(10), "StopAll").await;
    host.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
