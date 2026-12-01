//! J17, étape B : client de l'hôte de sessions et backend distant, contre
//! un faux serveur du pipe écrit ici (le vrai serveur est l'étape A). Le
//! faux serveur tourne dans le processus de test : son image est l'exe de
//! test, acceptée par `HostCheck::Exact`, refusée par `HostCheck::UnderRoot`.
#![cfg(windows)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use orchestrator_lib::api::backend::{BackendKind, SessionBackend};
use orchestrator_lib::api::commands::AppState;
use orchestrator_lib::api::events::{CoreEvent, EventBody, NoticeLevel};
use orchestrator_lib::api::remote::RemoteBackend;
use orchestrator_lib::api::types::{
    BridgeInfo, BridgeState, CoreError, RemoteControlRequest, SessionKey, SessionResync,
    SessionRole, SessionStarted,
};
use orchestrator_lib::host::client::{
    self, read_frame, write_frame, ClientConfig, HelloInfo, HostCheck, HostError, HostStatus,
};
use orchestrator_lib::host::proto::{Frame, Push, Request, Response, StartMain, PROTOCOL_VERSION};
use orchestrator_lib::process::supervisor::Attachment;
use orchestrator_lib::state::batcher::Sink;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

fn pipe_name() -> String {
    format!(r"\\.\pipe\orchestrator-test-{}", uuid::Uuid::new_v4())
}

fn cfg(pipe: &str, check: HostCheck) -> ClientConfig {
    ClientConfig {
        pipe: pipe.to_string(),
        check,
        spawn: None,
        hello: HelloInfo::current(),
        connect_timeout: Duration::from_secs(2),
    }
}

fn me() -> HostCheck {
    HostCheck::Exact(std::env::current_exe().unwrap())
}

fn listen(name: &str) -> NamedPipeServer {
    ServerOptions::new()
        .first_pipe_instance(true)
        .create(name)
        .unwrap()
}

/// Accepte un client, lit `Hello`, répond `HelloAck` de version `proto`.
async fn handshake(s: &mut NamedPipeServer, proto: u32) -> Frame {
    s.connect().await.unwrap();
    let hello = read_frame(s).await.unwrap();
    write_frame(
        s,
        &Frame::HelloAck {
            proto,
            build_commit: "test".into(),
            host_fp: "0000000000000000".into(),
            pid: std::process::id(),
            accepted: proto == PROTOCOL_VERSION,
            reason: (proto != PROTOCOL_VERSION).then(|| "version différente".into()),
        },
    )
    .await
    .unwrap();
    hello
}

/// Trames reçues jusqu'à `quiet` sans rien.
async fn drain(s: &mut NamedPipeServer, quiet: Duration) -> Vec<Frame> {
    let mut out = Vec::new();
    while let Ok(Ok(f)) = tokio::time::timeout(quiet, read_frame(s)).await {
        out.push(f);
    }
    out
}

async fn next_request(s: &mut NamedPipeServer) -> (u64, Request) {
    match read_frame(s).await.unwrap() {
        Frame::Request { id, req } => (id, req),
        f => panic!("requête attendue : {f:?}"),
    }
}

async fn respond(s: &mut NamedPipeServer, id: u64, res: Response) {
    write_frame(s, &Frame::Response { id, res: Ok(res) })
        .await
        .unwrap();
}

fn ev(session: &SessionKey, seq: u64) -> CoreEvent {
    CoreEvent {
        seq,
        t: seq,
        session: session.clone(),
        body: EventBody::Notice {
            level: NoticeLevel::Info,
            code: "test".into(),
            message: format!("{seq}"),
            detail: None,
        },
    }
}

async fn push(s: &mut NamedPipeServer, page_gen: u64, batch: Vec<CoreEvent>) {
    write_frame(s, &Frame::Push(Push::Events { page_gen, batch }))
        .await
        .unwrap();
}

/// Destination qui garde les `seq` reçus.
fn collector() -> (Attachment, Arc<Mutex<Vec<u64>>>) {
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    let sink: Sink = Arc::new(move |batch: Vec<CoreEvent>| {
        g.lock().unwrap().extend(batch.iter().map(|e| e.seq));
        true
    });
    (Attachment { sink, page_gen: 1 }, got)
}

async fn wait_status(
    rx: &mut tokio::sync::watch::Receiver<HostStatus>,
    f: impl FnMut(&HostStatus) -> bool,
) -> HostStatus {
    tokio::time::timeout(Duration::from_secs(3), rx.wait_for(f))
        .await
        .expect("état attendu dans le délai")
        .unwrap()
        .clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn server_with_unknown_image_is_refused_before_any_frame() {
    let name = pipe_name();
    let mut server = listen(&name);
    let srv = tokio::spawn(async move {
        server.connect().await.unwrap();
        // Rien ne doit arriver : le client se ferme sans `Hello`.
        drain(&mut server, Duration::from_millis(500)).await
    });
    let root = std::env::temp_dir().join(format!("orch-host-root-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let push: client::PushHandler = Arc::new(|_| {});
    let err = client::connect(&cfg(&name, HostCheck::UnderRoot(root.clone())), push)
        .await
        .err()
        .expect("serveur refusé");
    match err {
        HostError::ImageRefused { pid, image } => {
            assert_eq!(pid, std::process::id());
            assert!(image.to_lowercase().ends_with(".exe"), "{image}");
        }
        e => panic!("ImageRefused attendu : {e:?}"),
    }
    assert!(srv.await.unwrap().is_empty(), "aucune trame envoyée");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_pipe_without_spawn_is_not_found() {
    let push: client::PushHandler = Arc::new(|_| {});
    let err = client::connect(&cfg(&pipe_name(), me()), push).await.err();
    assert!(matches!(err, Some(HostError::NotFound(_))), "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn host_of_another_protocol_gets_only_shutdown_when_idle() {
    let name = pipe_name();
    let mut server = listen(&name);
    let srv = tokio::spawn(async move {
        let hello = handshake(&mut server, PROTOCOL_VERSION + 1).await;
        let rest = drain(&mut server, Duration::from_millis(800)).await;
        (hello, rest)
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    assert!(matches!(
        backend.status(),
        HostStatus::Incompatible { proto, .. } if proto == PROTOCOL_VERSION + 1
    ));
    let key = SessionKey("k".into());
    let e = backend.send_message(key.clone(), "x".into()).await;
    assert!(matches!(e, Err(CoreError::Unsupported(_))), "{e:?}");
    let (page, _) = collector();
    let e = backend
        .start_main(
            StartMain {
                cwd: ".".into(),
                resume: None,
                model: None,
                patience: None,
            },
            page.clone(),
        )
        .await;
    assert!(matches!(e, Err(CoreError::Unsupported(_))), "{e:?}");
    assert!(backend.attach_all(page).await.is_err());
    assert!(backend.all_idle().await.is_err());
    assert_eq!(backend.detach_all(), 0);
    backend.stop_all().await;
    backend.shutdown_when_idle().unwrap();
    let (hello, rest) = srv.await.unwrap();
    assert!(matches!(hello, Frame::Hello { proto, .. } if proto == PROTOCOL_VERSION));
    assert_eq!(rest.len(), 1, "{rest:?}");
    assert!(matches!(rest[0], Frame::ShutdownWhenIdle));
}

#[tokio::test(flavor = "multi_thread")]
async fn app_state_falls_back_to_local_with_an_incompatible_host() {
    let name = pipe_name();
    let mut server = listen(&name);
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION + 1).await;
        drain(&mut server, Duration::from_millis(800)).await
    });
    let state = AppState::new(std::env::temp_dir());
    assert_eq!(
        state.connect_host(cfg(&name, me())).await,
        BackendKind::Local
    );
    assert!(state.remote().is_none());
    assert!(matches!(
        state.host_status(),
        Some(HostStatus::Incompatible { .. })
    ));
    let rest = srv.await.unwrap();
    assert!(
        matches!(rest.as_slice(), [Frame::ShutdownWhenIdle]),
        "{rest:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cut_pipe_is_detected_and_the_next_request_reconnects() {
    let name = pipe_name();
    let mut a = listen(&name);
    let srv_a = tokio::spawn(async move {
        handshake(&mut a, PROTOCOL_VERSION).await;
        let (id, req) = next_request(&mut a).await;
        assert!(matches!(req, Request::AllIdle));
        respond(&mut a, id, Response::Idle { idle: true }).await;
        // Deuxième requête lue, jamais répondue : pipe coupé (hôte planté).
        let (_, req) = next_request(&mut a).await;
        assert!(matches!(req, Request::AllIdle));
        drop(a);
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    let mut rx = backend.subscribe();
    assert_eq!(backend.all_idle().await, Ok(true));
    // Requête en vol quand le pipe est coupé : échouée, pas suspendue.
    let e = tokio::time::timeout(Duration::from_secs(3), backend.all_idle())
        .await
        .expect("pas d'attente jusqu'au délai de 30 s");
    assert!(
        matches!(e, Err(CoreError::Io(ref m)) if m.contains("arrêté")),
        "{e:?}"
    );
    srv_a.await.unwrap();
    let lost = wait_status(&mut rx, |s| matches!(s, HostStatus::Lost { .. })).await;
    assert!(matches!(lost, HostStatus::Lost { .. }));

    // Nouvel hôte sur le même pipe : la requête suivante s'y reconnecte.
    let mut b = listen(&name);
    let srv_b = tokio::spawn(async move {
        handshake(&mut b, PROTOCOL_VERSION).await;
        let (id, req) = next_request(&mut b).await;
        assert!(matches!(req, Request::AllIdle));
        respond(&mut b, id, Response::Idle { idle: false }).await;
        drain(&mut b, Duration::from_millis(300)).await
    });
    assert_eq!(backend.all_idle().await, Ok(false));
    assert!(matches!(backend.status(), HostStatus::Connected { .. }));
    wait_status(&mut rx, |s| matches!(s, HostStatus::Connected { .. })).await;
    srv_b.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn replaced_client_does_not_reconnect_by_itself() {
    let name = pipe_name();
    let mut server = listen(&name);
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        write_frame(&mut server, &Frame::Push(Push::Replaced))
            .await
            .unwrap();
        drain(&mut server, Duration::from_millis(500)).await
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    let mut rx = backend.subscribe();
    wait_status(&mut rx, |s| *s == HostStatus::Replaced).await;
    assert!(backend.all_idle().await.is_err());
    assert!(
        srv.await.unwrap().is_empty(),
        "aucune requête après Replaced"
    );
}

/// `start_session` puis `attach_sessions` : les événements de l'hôte
/// arrivent sans trou ni doublon de `seq`, y compris ceux poussés avant la
/// réponse `Started` (session encore inconnue) et entre l'instantané et la
/// suite.
#[tokio::test(flavor = "multi_thread")]
async fn events_are_relayed_without_gap_across_start_and_attach() {
    let name = pipe_name();
    let key = SessionKey("s1".into());
    let mut server = listen(&name);
    let k = key.clone();
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        // start_main : 1..=3 avant la réponse, 4..=6 après.
        let (id, req) = next_request(&mut server).await;
        assert!(matches!(req, Request::StartMain(ref s) if s.cwd == "C:\\projet"));
        push(&mut server, 0, (1..=3).map(|n| ev(&k, n)).collect()).await;
        respond(
            &mut server,
            id,
            Response::Started(SessionStarted {
                session: k.clone(),
                pid: 4242,
                claude_path: "claude.exe".into(),
            }),
        )
        .await;
        push(&mut server, 0, (4..=6).map(|n| ev(&k, n)).collect()).await;
        // attach : 7..=8 de l'ancienne génération, arrivés avant la réponse :
        // écartés (dans l'instantané 1..=8) ; puis 9..=12 vers la nouvelle page.
        let (id, req) = next_request(&mut server).await;
        let gen = match req {
            Request::Attach { page_gen } => page_gen,
            r => panic!("Attach attendu : {r:?}"),
        };
        push(&mut server, 0, (7..=8).map(|n| ev(&k, n)).collect()).await;
        respond(
            &mut server,
            id,
            Response::Attached {
                sessions: vec![SessionResync {
                    session: k.clone(),
                    role: SessionRole::Main,
                    cwd: "C:\\projet".into(),
                    pid: 4242,
                    resumed_from: None,
                    history: None,
                    events: (1..=8).map(|n| ev(&k, n)).collect(),
                    running: true,
                }],
            },
        )
        .await;
        for n in 9..=12 {
            push(&mut server, gen, vec![ev(&k, n)]).await;
        }
        // Page rechargée : `Detach` transmis.
        let (_, req) = next_request(&mut server).await;
        assert!(matches!(req, Request::Detach { page_gen } if page_gen == gen + 1));
        // Fermeture normale de l'app : `StopAll`.
        let (id, req) = next_request(&mut server).await;
        assert!(matches!(req, Request::StopAll));
        respond(&mut server, id, Response::Done).await;
    });

    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    assert!(matches!(backend.kind(), BackendKind::Host { pid } if pid == std::process::id()));
    let (first, got_first) = collector();
    let started = backend
        .start_main(
            StartMain {
                cwd: "C:\\projet".into(),
                resume: None,
                model: None,
                patience: None,
            },
            first,
        )
        .await
        .unwrap();
    assert_eq!(started.session, key);
    // 4..=6 reçus avant d'envoyer `Attach` (sinon écartés, à bon droit :
    // ils seraient dans l'instantané).
    tokio::time::timeout(Duration::from_secs(3), async {
        while got_first.lock().unwrap().len() < 6 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("événements du démarrage");
    let (page, got_page) = collector();
    let page = Attachment {
        page_gen: 2,
        ..page
    };
    let resync = backend.attach_all(page).await.unwrap();
    assert_eq!(resync.len(), 1);
    let snap: Vec<u64> = resync[0].events.iter().map(|e| e.seq).collect();
    tokio::time::timeout(Duration::from_secs(3), async {
        while got_page.lock().unwrap().len() < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("événements après l'instantané");
    assert_eq!(*got_first.lock().unwrap(), (1..=6).collect::<Vec<_>>());
    assert_eq!(*got_page.lock().unwrap(), (9..=12).collect::<Vec<_>>());
    let mut all = snap.clone();
    all.extend(got_page.lock().unwrap().iter().copied());
    assert_eq!(all, (1..=12).collect::<Vec<_>>(), "sans trou ni doublon");
    assert_eq!(backend.detach_all(), 1);
    backend.stop_all().await;
    srv.await.unwrap();
}

/// Après `hold_for_restart`, la fermeture de l'app n'arrête pas les
/// sessions de l'hôte.
#[tokio::test(flavor = "multi_thread")]
async fn stop_all_after_hold_for_restart_keeps_the_sessions() {
    let name = pipe_name();
    let mut server = listen(&name);
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        let (id, req) = next_request(&mut server).await;
        assert!(matches!(req, Request::HoldForRestart { secs: 600 }));
        respond(&mut server, id, Response::Done).await;
        drain(&mut server, Duration::from_millis(500)).await
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    backend
        .hold_for_restart(Duration::from_secs(3600))
        .await
        .unwrap();
    backend.stop_all().await;
    assert!(srv.await.unwrap().is_empty(), "pas de StopAll");
}

/// Pipe coupé avec une session routée : `notice` `host.stopped` dans son
/// fil, au `seq` qui suit le dernier reçu, `detail` en chaîne (bandeau).
#[tokio::test(flavor = "multi_thread")]
async fn cut_pipe_emits_host_stopped_on_each_routed_session() {
    let name = pipe_name();
    let key = SessionKey("s1".into());
    let mut server = listen(&name);
    let k = key.clone();
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        let (id, _) = next_request(&mut server).await;
        respond(
            &mut server,
            id,
            Response::Started(SessionStarted {
                session: k.clone(),
                pid: 1,
                claude_path: "claude.exe".into(),
            }),
        )
        .await;
        push(&mut server, 0, (1..=3).map(|n| ev(&k, n)).collect()).await;
        // Hôte planté.
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(server);
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    let got: Arc<Mutex<Vec<CoreEvent>>> = Arc::default();
    let g = got.clone();
    let sink: Sink = Arc::new(move |batch: Vec<CoreEvent>| {
        g.lock().unwrap().extend(batch);
        true
    });
    backend
        .start_main(
            StartMain {
                cwd: ".".into(),
                resume: None,
                model: None,
                patience: None,
            },
            Attachment { sink, page_gen: 1 },
        )
        .await
        .unwrap();
    srv.await.unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        while got.lock().unwrap().len() < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("notice host.stopped");
    let evs = got.lock().unwrap().clone();
    assert_eq!(
        evs.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    match &evs[3].body {
        EventBody::Notice { code, detail, .. } => {
            assert_eq!(code, orchestrator_lib::api::remote::HOST_STOPPED);
            assert!(
                matches!(detail, Some(serde_json::Value::String(_))),
                "{detail:?}"
            );
        }
        b => panic!("notice attendue : {b:?}"),
    }
}

/// Client déconnecté par l'hôte (file d'écriture pleine : il ne lisait
/// plus), l'hôte toujours vivant : reconnexion automatique, `Attach` refait,
/// les événements manqués sont rendus depuis l'instantané, sans trou ni
/// doublon de `seq`, et sans `host.stopped`.
#[tokio::test(flavor = "multi_thread")]
async fn dropped_client_reattaches_to_the_same_host_without_gap() {
    let name = pipe_name();
    let key = SessionKey("s1".into());
    let mut first = listen(&name);
    let k = key.clone();
    let n2 = name.clone();
    let srv = tokio::spawn(async move {
        handshake(&mut first, PROTOCOL_VERSION).await;
        let (id, req) = next_request(&mut first).await;
        let gen = match req {
            Request::Attach { page_gen } => page_gen,
            r => panic!("Attach attendu : {r:?}"),
        };
        let resync = |upto: u64| SessionResync {
            session: k.clone(),
            role: SessionRole::Main,
            cwd: ".".into(),
            pid: 7,
            resumed_from: None,
            history: None,
            events: (1..=upto).map(|n| ev(&k, n)).collect(),
            running: true,
        };
        respond(
            &mut first,
            id,
            Response::Attached {
                sessions: vec![resync(3)],
            },
        )
        .await;
        push(&mut first, gen, (4..=5).map(|n| ev(&k, n)).collect()).await;
        // Hôte vivant : nouvelle instance du pipe prête, puis le client trop
        // lent est déconnecté ; 6..=8 émis pendant la coupure.
        let mut second = ServerOptions::new().create(&n2).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(first);
        handshake(&mut second, PROTOCOL_VERSION).await;
        let (id, req) = next_request(&mut second).await;
        assert!(
            matches!(req, Request::Attach { page_gen } if page_gen == gen),
            "{req:?}"
        );
        respond(
            &mut second,
            id,
            Response::Attached {
                sessions: vec![resync(8)],
            },
        )
        .await;
        push(&mut second, gen, (9..=10).map(|n| ev(&k, n)).collect()).await;
        drain(&mut second, Duration::from_millis(300)).await
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    let got: Arc<Mutex<Vec<CoreEvent>>> = Arc::default();
    let g = got.clone();
    let sink: Sink = Arc::new(move |batch: Vec<CoreEvent>| {
        g.lock().unwrap().extend(batch);
        true
    });
    let snap = backend
        .attach_all(Attachment { sink, page_gen: 1 })
        .await
        .unwrap();
    let mut all: Vec<u64> = snap[0].events.iter().map(|e| e.seq).collect();
    tokio::time::timeout(Duration::from_secs(5), async {
        while got.lock().unwrap().len() < 7 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("événements après la reconnexion");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let evs = got.lock().unwrap().clone();
    assert!(
        evs.iter()
            .all(|e| !matches!(&e.body, EventBody::Notice { code, .. } if code == "host.stopped")),
        "pas de host.stopped : {evs:?}"
    );
    all.extend(evs.iter().map(|e| e.seq));
    assert_eq!(all, (1..=10).collect::<Vec<_>>(), "sans trou ni doublon");
    assert!(matches!(backend.status(), HostStatus::Connected { .. }));
    assert!(srv.await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn hold_for_restart_zero_cancels_the_hold() {
    let name = pipe_name();
    let mut server = listen(&name);
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        for want in [600, 0] {
            let (id, req) = next_request(&mut server).await;
            assert!(matches!(req, Request::HoldForRestart { secs } if secs == want));
            respond(&mut server, id, Response::Done).await;
        }
        let (id, req) = next_request(&mut server).await;
        assert!(matches!(req, Request::StopAll), "{req:?}");
        respond(&mut server, id, Response::Done).await;
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    backend
        .hold_for_restart(Duration::from_secs(600))
        .await
        .unwrap();
    backend.hold_for_restart(Duration::ZERO).await.unwrap();
    backend.stop_all().await;
    srv.await.unwrap();
}

fn notices(evs: &[CoreEvent], code: &str) -> usize {
    evs.iter()
        .filter(|e| matches!(&e.body, EventBody::Notice { code: c, .. } if c == code))
        .count()
}

fn recording_sink() -> (Sink, Arc<Mutex<Vec<CoreEvent>>>) {
    let got: Arc<Mutex<Vec<CoreEvent>>> = Arc::default();
    let g = got.clone();
    let sink: Sink = Arc::new(move |batch: Vec<CoreEvent>| {
        g.lock().unwrap().extend(batch);
        true
    });
    (sink, got)
}

async fn started(s: &mut NamedPipeServer, id: u64, k: &SessionKey) {
    respond(
        s,
        id,
        Response::Started(SessionStarted {
            session: k.clone(),
            pid: 1,
            claude_path: "claude.exe".into(),
        }),
    )
    .await;
}

fn start_req() -> StartMain {
    StartMain {
        cwd: ".".into(),
        resume: None,
        model: None,
        patience: None,
    }
}

/// Deux envois concurrents sur la même session : le second ne part qu'après
/// la remise du premier.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_sends_of_a_session_stay_in_order() {
    let name = pipe_name();
    let mut server = listen(&name);
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        // Lecture continue dans un fil à part : chaque requête reçue part
        // dans un canal, dès son arrivée.
        let (mut rd, mut wr) = tokio::io::split(server);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok(Frame::Request { id, req }) = read_frame(&mut rd).await {
                if tx.send((id, req)).is_err() {
                    break;
                }
            }
        });
        let (id, req) = rx.recv().await.unwrap();
        assert!(
            matches!(req, Request::Send { ref text, .. } if text == "A"),
            "{req:?}"
        );
        // Rien d'autre ne doit arriver avant la réponse au premier envoi.
        let early = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await;
        assert!(
            early.is_err(),
            "second envoi parti avant la remise du premier : {early:?}"
        );
        write_frame(
            &mut wr,
            &Frame::Response {
                id,
                res: Ok(Response::Done),
            },
        )
        .await
        .unwrap();
        let (id, req) = rx.recv().await.unwrap();
        assert!(
            matches!(req, Request::Send { ref text, .. } if text == "B"),
            "{req:?}"
        );
        write_frame(
            &mut wr,
            &Frame::Response {
                id,
                res: Ok(Response::Done),
            },
        )
        .await
        .unwrap();
    });
    let state = Arc::new(AppState::new(std::env::temp_dir()));
    assert!(matches!(
        state.connect_host(cfg(&name, me())).await,
        BackendKind::Host { .. }
    ));
    let key = SessionKey("s1".into());
    let (s1, k1) = (state.clone(), key.clone());
    let a = tokio::spawn(async move { s1.send_ordered(k1, "A".into()).await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    let (s2, k2) = (state.clone(), key.clone());
    let b = tokio::spawn(async move { s2.send_ordered(k2, "B".into()).await });
    assert_eq!(a.await.unwrap(), Ok(()));
    assert_eq!(b.await.unwrap(), Ok(()));
    srv.await.unwrap();
}

/// Envoi écrit puis pipe coupé avant la réponse : erreur « envoi incertain ».
#[tokio::test(flavor = "multi_thread")]
async fn send_cut_in_flight_is_reported_as_uncertain() {
    let name = pipe_name();
    let mut server = listen(&name);
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        let (_, req) = next_request(&mut server).await;
        assert!(matches!(req, Request::Send { .. }));
        drop(server);
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    let e = backend
        .send_message(SessionKey("s1".into()), "x".into())
        .await;
    assert_eq!(
        e,
        Err(CoreError::Io(
            orchestrator_lib::api::remote::SEND_UNCERTAIN.into()
        ))
    );
    srv.await.unwrap();
}

/// `Started` arrivé après le délai : la route est quand même posée, les
/// événements de la session arrivent à sa page.
#[tokio::test(flavor = "multi_thread")]
async fn late_started_still_routes_the_session() {
    let name = pipe_name();
    let key = SessionKey("s1".into());
    let mut server = listen(&name);
    let k = key.clone();
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        let (id, _) = next_request(&mut server).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        started(&mut server, id, &k).await;
        push(&mut server, 0, (1..=2).map(|n| ev(&k, n)).collect()).await;
        drain(&mut server, Duration::from_millis(300)).await
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    backend.set_timeouts(Duration::from_secs(5), Duration::from_millis(150));
    let (sink, got) = recording_sink();
    let e = backend
        .start_main(start_req(), Attachment { sink, page_gen: 1 })
        .await;
    assert!(matches!(e, Err(CoreError::Timeout(_))), "{e:?}");
    tokio::time::timeout(Duration::from_secs(3), async {
        while got.lock().unwrap().len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("événements de la session après la réponse tardive");
    srv.await.unwrap();
}

/// Coupure, hôte un temps injoignable, puis le même hôte (même pid)
/// revient : pas de `host.stopped`, sessions rattachées.
#[tokio::test(flavor = "multi_thread")]
async fn same_host_back_after_failed_attempts_is_not_reported_stopped() {
    let name = pipe_name();
    let key = SessionKey("s1".into());
    let mut first = listen(&name);
    let k = key.clone();
    let n2 = name.clone();
    let srv = tokio::spawn(async move {
        handshake(&mut first, PROTOCOL_VERSION).await;
        let (id, _) = next_request(&mut first).await;
        started(&mut first, id, &k).await;
        push(&mut first, 0, vec![ev(&k, 1)]).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(first);
        // Pipe absent un moment : premiers essais en échec.
        tokio::time::sleep(Duration::from_millis(900)).await;
        let mut second = listen(&n2);
        handshake(&mut second, PROTOCOL_VERSION).await;
        let (id, req) = next_request(&mut second).await;
        assert!(matches!(req, Request::Attach { .. }), "{req:?}");
        respond(
            &mut second,
            id,
            Response::Attached {
                sessions: vec![SessionResync {
                    session: k.clone(),
                    role: SessionRole::Main,
                    cwd: ".".into(),
                    pid: 1,
                    resumed_from: None,
                    history: None,
                    events: (1..=3).map(|n| ev(&k, n)).collect(),
                    running: true,
                }],
            },
        )
        .await;
        drain(&mut second, Duration::from_millis(300)).await
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    let (sink, got) = recording_sink();
    backend
        .start_main(start_req(), Attachment { sink, page_gen: 1 })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while got.lock().unwrap().len() < 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("rattachement au même hôte");
    let evs = got.lock().unwrap().clone();
    assert_eq!(notices(&evs, "host.stopped"), 0, "{evs:?}");
    assert_eq!(evs.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2, 3]);
    srv.await.unwrap();
}

/// Hôte injoignable ou non reconnu au choix du backend : local, état
/// `Unavailable` exposé (bandeau), `refused` pour un hôte non reconnu.
#[tokio::test(flavor = "multi_thread")]
async fn unreachable_or_unknown_host_is_exposed_as_unavailable() {
    let state = AppState::new(std::env::temp_dir());
    assert_eq!(
        state.connect_host(cfg(&pipe_name(), me())).await,
        BackendKind::Local
    );
    assert!(matches!(
        state.host_status(),
        Some(HostStatus::Unavailable { refused: false, .. })
    ));
    let name = pipe_name();
    let mut server = listen(&name);
    let srv = tokio::spawn(async move {
        server.connect().await.unwrap();
        drain(&mut server, Duration::from_millis(300)).await
    });
    let root = std::env::temp_dir().join(format!("orch-host-root-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    assert_eq!(
        state
            .connect_host(cfg(&name, HostCheck::UnderRoot(root.clone())))
            .await,
        BackendKind::Local
    );
    match state.host_status() {
        Some(HostStatus::Unavailable { refused, reason }) => {
            assert!(refused);
            assert!(reason.contains("hôte non reconnu"), "{reason}");
        }
        s => panic!("Unavailable attendu : {s:?}"),
    }
    assert!(srv.await.unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// J17, étape F : hôte compatible d'une autre empreinte (l'ancien hôte après
/// un redémarrage en repli) : `ShutdownWhenIdle`, attente de sa sortie, puis
/// nouvelle connexion ; encore là (sessions vivantes, ici le processus de
/// test) : il reste l'hôte.
#[tokio::test(flavor = "multi_thread")]
async fn older_host_is_asked_to_leave_then_kept_while_busy() {
    let name = pipe_name();
    let mut first = listen(&name);
    let n2 = name.clone();
    let srv = tokio::spawn(async move {
        handshake(&mut first, PROTOCOL_VERSION).await;
        // Seconde instance prête avant que le client ne revienne.
        let mut second = ServerOptions::new().create(&n2).unwrap();
        let rest = drain(&mut first, Duration::from_millis(800)).await;
        handshake(&mut second, PROTOCOL_VERSION).await;
        (rest, second)
    });
    let root = std::env::temp_dir().join(format!("orch-older-host-{}", uuid::Uuid::new_v4()));
    let mut c = cfg(&name, me());
    c.spawn = Some(client::SpawnPlan {
        source: std::env::current_exe().unwrap(),
        root: root.clone(),
        host_fp: "ffffffffffffffff".into(),
    });
    let state = AppState::new(std::env::temp_dir());
    let t0 = std::time::Instant::now();
    assert!(matches!(
        state.connect_host(c).await,
        BackendKind::Host { .. }
    ));
    assert!(t0.elapsed() >= orchestrator_lib::api::commands::OLDER_HOST_EXIT);
    let (rest, _second) = srv.await.unwrap();
    assert!(
        matches!(rest.as_slice(), [Frame::ShutdownWhenIdle]),
        "{rest:?}"
    );
    assert!(state.remote().is_some());
    let _ = std::fs::remove_dir_all(root);
}

// --- J18 : accès mobile ------------------------------------------------------

fn rc_req() -> RemoteControlRequest {
    RemoteControlRequest {
        enabled: true,
        name: Some("orchestrator · onglet".into()),
        reattach_session_id: Some("cse_01AbC".into()),
    }
}

fn bridge_ev(session: &SessionKey, seq: u64, state: BridgeState) -> CoreEvent {
    CoreEvent {
        seq,
        t: seq,
        session: session.clone(),
        body: EventBody::Bridge {
            state,
            session_url: Some("https://claude.ai/code/session_01AbC".into()),
            bridge_session_id: Some("cse_01AbC".into()),
            epoch: Some(1),
            error: None,
        },
    }
}

/// J18 : aller-retour `RemoteControl` → `Bridge` par le délai lent (la
/// réponse arrive après le délai ordinaire, avant le délai lent) ; un refus
/// de l'hôte revient tel quel, lisible.
#[tokio::test(flavor = "multi_thread")]
async fn remote_control_round_trip_uses_the_slow_timeout() {
    let name = pipe_name();
    let mut server = listen(&name);
    let info = BridgeInfo {
        session_url: Some("https://claude.ai/code/session_01AbC".into()),
        connect_url: Some("https://claude.ai/code?environment=".into()),
        environment_id: Some(String::new()),
        bridge_session_id: Some("cse_01AbC".into()),
        bridge_epoch: Some(1),
    };
    let sent = info.clone();
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        let (id, req) = next_request(&mut server).await;
        match req {
            Request::RemoteControl { session, req } => {
                assert_eq!(session, SessionKey("s1".into()));
                assert_eq!(req, rc_req());
            }
            r => panic!("RemoteControl attendu : {r:?}"),
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        respond(&mut server, id, Response::Bridge(sent)).await;
        let (id, req) = next_request(&mut server).await;
        assert!(matches!(req, Request::RemoteControl { .. }), "{req:?}");
        write_frame(
            &mut server,
            &Frame::Response {
                id,
                res: Err(CoreError::Rejected(
                    "Remote Control cannot be enabled from inside a remote session".into(),
                )),
            },
        )
        .await
        .unwrap();
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    backend.set_timeouts(Duration::from_millis(150), Duration::from_secs(5));
    let got = backend
        .remote_control(SessionKey("s1".into()), rc_req())
        .await;
    assert_eq!(got, Ok(info));
    let e = backend
        .remote_control(SessionKey("s1".into()), rc_req())
        .await;
    assert_eq!(
        e,
        Err(CoreError::Rejected(
            "Remote Control cannot be enabled from inside a remote session".into()
        ))
    );
    srv.await.unwrap();
}

/// J18 : en mode hôte, une session d'amélioration reste dans l'app :
/// `remote_control` y est refusé, sans requête à l'hôte.
#[tokio::test(flavor = "multi_thread")]
async fn remote_control_of_an_improve_session_is_refused_without_the_host() {
    let name = pipe_name();
    let mut server = listen(&name);
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        drain(&mut server, Duration::from_millis(500)).await
    });
    let state = Arc::new(AppState::new(std::env::temp_dir()));
    assert!(matches!(
        state.connect_host(cfg(&name, me())).await,
        BackendKind::Host { .. }
    ));
    let key = SessionKey("8a7c1f3e-2b4d-4e6f-9a0b-1c2d3e4f5a6b".into());
    state.improve_conversation(&key, &std::env::temp_dir());
    let b = state.backend_for(&key).await;
    let e = b.get().remote_control(key.clone(), rc_req()).await;
    assert!(
        matches!(&e, Err(CoreError::InvalidArgument(m)) if m.contains("amélioration")),
        "{e:?}"
    );
    let frames = srv.await.unwrap();
    assert!(
        !frames.iter().any(|f| matches!(
            f,
            Frame::Request {
                req: Request::RemoteControl { .. },
                ..
            }
        )),
        "{frames:?}"
    );
}

/// J18, critère 4 : app redémarrée, même hôte : l'état du pont revient par
/// le journal de la session (`Attach`), sans aucune requête `RemoteControl`
/// (rien à renvoyer au CLI).
#[tokio::test(flavor = "multi_thread")]
async fn restarted_app_gets_the_bridge_state_back_without_asking_the_cli() {
    let name = pipe_name();
    let key = SessionKey("s1".into());
    let mut server = listen(&name);
    let k = key.clone();
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        let (id, req) = next_request(&mut server).await;
        assert!(matches!(req, Request::Attach { .. }), "{req:?}");
        respond(
            &mut server,
            id,
            Response::Attached {
                sessions: vec![SessionResync {
                    session: k.clone(),
                    role: SessionRole::Main,
                    cwd: ".".into(),
                    pid: 1,
                    resumed_from: None,
                    history: None,
                    events: vec![
                        ev(&k, 0),
                        bridge_ev(&k, 1, BridgeState::Connecting),
                        bridge_ev(&k, 2, BridgeState::Ready),
                        bridge_ev(&k, 3, BridgeState::Connected),
                    ],
                    running: true,
                }],
            },
        )
        .await;
        drain(&mut server, Duration::from_millis(500)).await
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    let (sink, _) = recording_sink();
    let resync = backend
        .attach_all(Attachment { sink, page_gen: 1 })
        .await
        .unwrap();
    assert_eq!(resync.len(), 1);
    let last_bridge = resync[0].events.iter().rev().find_map(|e| match &e.body {
        EventBody::Bridge {
            state,
            bridge_session_id,
            session_url,
            ..
        } => Some((*state, bridge_session_id.clone(), session_url.clone())),
        _ => None,
    });
    assert_eq!(
        last_bridge,
        Some((
            BridgeState::Connected,
            Some("cse_01AbC".into()),
            Some("https://claude.ai/code/session_01AbC".into())
        ))
    );
    let rest = srv.await.unwrap();
    assert!(
        !rest.iter().any(|f| matches!(
            f,
            Frame::Request {
                req: Request::RemoteControl { .. },
                ..
            }
        )),
        "{rest:?}"
    );
}

/// Correctif J18 : page rattachée, lancement en vol. Les événements d'une
/// session encore sans route attendent la réponse : `Started` les rend au
/// canal du lancement ; un lancement refusé les rend à la page (comme
/// avant). Une session déjà routée continue sans attendre.
#[tokio::test(flavor = "multi_thread")]
async fn early_events_wait_for_the_start_even_with_an_attached_page() {
    let name = pipe_name();
    let known = SessionKey("connue".into());
    let fresh = SessionKey("neuve".into());
    let rf = SessionKey("refusee".into());
    let mut server = listen(&name);
    let (kn, fr) = (known.clone(), fresh.clone());
    let (step_tx, mut step_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        let (id, req) = next_request(&mut server).await;
        let gen = match req {
            Request::Attach { page_gen } => page_gen,
            r => panic!("Attach attendu : {r:?}"),
        };
        respond(
            &mut server,
            id,
            Response::Attached {
                sessions: vec![SessionResync {
                    session: kn.clone(),
                    role: SessionRole::Main,
                    cwd: ".".into(),
                    pid: 1,
                    resumed_from: None,
                    history: None,
                    events: vec![ev(&kn, 1)],
                    running: true,
                }],
            },
        )
        .await;
        // Lancement accepté : 1..=3 de la session neuve avant `Started`,
        // la session connue continue entre-temps.
        let (id, _) = next_request(&mut server).await;
        push(&mut server, gen, (1..=3).map(|n| ev(&fr, n)).collect()).await;
        push(&mut server, gen, vec![ev(&kn, 2)]).await;
        step_rx.recv().await.unwrap();
        started(&mut server, id, &fr).await;
        push(&mut server, gen, vec![ev(&fr, 4)]).await;
        // Lancement refusé : ses événements reviennent à la page.
        let (id, _) = next_request(&mut server).await;
        push(&mut server, gen, (1..=2).map(|n| ev(&rf, n)).collect()).await;
        write_frame(
            &mut server,
            &Frame::Response {
                id,
                res: Err(CoreError::Rejected("page rechargée".into())),
            },
        )
        .await
        .unwrap();
        drain(&mut server, Duration::from_millis(300)).await
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    let (psink, page) = recording_sink();
    backend
        .attach_all(Attachment {
            sink: psink,
            page_gen: 1,
        })
        .await
        .unwrap();
    let (ssink, start) = recording_sink();
    let b = backend.clone();
    let first = tokio::spawn(async move {
        b.start_main(
            start_req(),
            Attachment {
                sink: ssink,
                page_gen: 1,
            },
        )
        .await
    });
    let wait = |got: Arc<Mutex<Vec<CoreEvent>>>, f: fn(&[CoreEvent]) -> bool| async move {
        tokio::time::timeout(Duration::from_secs(3), async {
            while !f(&got.lock().unwrap()) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok()
    };
    // La session connue n'attend pas le lancement.
    assert!(
        wait(page.clone(), |e| e.iter().any(|e| e.session.0 == "connue")).await,
        "session routée retenue pendant le lancement"
    );
    assert!(
        page.lock().unwrap().iter().all(|e| e.session.0 == "connue"),
        "session qui démarre partie vers la page"
    );
    assert_eq!(backend.router().starts_in_flight(), 1);
    step_tx.send(()).unwrap();
    assert_eq!(first.await.unwrap().unwrap().session, fresh);
    assert!(
        wait(start.clone(), |e| e.len() >= 4).await,
        "suite du lancement"
    );
    let seqs: Vec<u64> = start.lock().unwrap().iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4], "dans l'ordre, sans doublon");
    assert_eq!(backend.router().starts_in_flight(), 0);

    let (rsink, _) = recording_sink();
    let e = backend
        .start_main(
            start_req(),
            Attachment {
                sink: rsink,
                page_gen: 1,
            },
        )
        .await;
    assert!(matches!(e, Err(CoreError::Rejected(_))), "{e:?}");
    assert!(
        wait(page.clone(), |e| e
            .iter()
            .filter(|e| e.session.0 == "refusee")
            .count()
            == 2)
        .await,
        "événements du lancement refusé rendus à la page"
    );
    assert_eq!(backend.router().starts_in_flight(), 0);
    srv.await.unwrap();
}

/// Instantané d'une session pour `Attached`.
fn snapshot(k: &SessionKey, upto: u64) -> SessionResync {
    SessionResync {
        session: k.clone(),
        role: SessionRole::Main,
        cwd: ".".into(),
        pid: 1,
        resumed_from: None,
        history: None,
        events: (1..=upto).map(|n| ev(k, n)).collect(),
        running: true,
    }
}

/// `seq` reçus pour la session `name`.
fn seqs_of(got: &Arc<Mutex<Vec<CoreEvent>>>, name: &str) -> Vec<u64> {
    got.lock()
        .unwrap()
        .iter()
        .filter(|e| e.session.0 == name)
        .map(|e| e.seq)
        .collect()
}

/// Attend que `f` soit vrai (3 s au plus).
async fn until(mut f: impl FnMut() -> bool) -> bool {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !f() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

/// Page rattachée de génération `gen`, avec ses événements.
async fn attached_page(backend: &Arc<RemoteBackend>, gen: u64) -> Arc<Mutex<Vec<CoreEvent>>> {
    let (sink, got) = recording_sink();
    backend
        .attach_all(Attachment {
            sink,
            page_gen: gen,
        })
        .await
        .unwrap();
    got
}

/// Rattachement initial du faux serveur, sans session ; rend `page_gen`.
async fn accept_attach(s: &mut NamedPipeServer) -> u64 {
    let (id, req) = next_request(s).await;
    let gen = match req {
        Request::Attach { page_gen } => page_gen,
        r => panic!("Attach attendu : {r:?}"),
    };
    respond(s, id, Response::Attached { sessions: vec![] }).await;
    gen
}

/// Réponse `Started` hors délai : le lancement prend fin au délai (les
/// événements retenus partent vers la page, une autre session sans route
/// n'attend plus), puis la réponse tardive pose quand même la route.
#[tokio::test(flavor = "multi_thread")]
async fn start_timeout_releases_held_events_and_late_started_still_routes() {
    let name = pipe_name();
    let fr = SessionKey("neuve".into());
    let mut server = listen(&name);
    let (step_tx, mut step_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let f = fr.clone();
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        let gen = accept_attach(&mut server).await;
        let (id, _) = next_request(&mut server).await;
        push(&mut server, gen, (1..=2).map(|n| ev(&f, n)).collect()).await;
        step_rx.recv().await.unwrap();
        push(&mut server, gen, vec![ev(&SessionKey("autre".into()), 1)]).await;
        started(&mut server, id, &f).await;
        push(&mut server, gen, vec![ev(&f, 3)]).await;
        drain(&mut server, Duration::from_millis(300)).await
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    backend.set_timeouts(Duration::from_secs(5), Duration::from_millis(300));
    let page = attached_page(&backend, 1).await;
    let (sink, start) = recording_sink();
    let e = backend
        .start_main(start_req(), Attachment { sink, page_gen: 1 })
        .await;
    assert!(matches!(e, Err(CoreError::Timeout(_))), "{e:?}");
    assert_eq!(
        backend.router().starts_in_flight(),
        0,
        "jeton libéré au délai"
    );
    assert!(
        until(|| seqs_of(&page, "neuve") == vec![1, 2]).await,
        "événements retenus rendus à la page au délai"
    );
    step_tx.send(()).unwrap();
    assert!(
        until(|| seqs_of(&start, "neuve") == vec![3]).await,
        "réponse tardive : route posée"
    );
    assert_eq!(seqs_of(&page, "autre"), vec![1], "plus de rétention");
    assert_eq!(seqs_of(&page, "neuve"), vec![1, 2], "sans doublon");
    srv.await.unwrap();
}

/// Pipe coupé pendant un lancement : l'appel échoue, le lancement prend
/// fin (plus rien n'est retenu).
#[tokio::test(flavor = "multi_thread")]
async fn cut_pipe_during_start_ends_the_start() {
    let name = pipe_name();
    let fr = SessionKey("neuve".into());
    let mut server = listen(&name);
    let f = fr.clone();
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        let gen = accept_attach(&mut server).await;
        let _ = next_request(&mut server).await;
        push(&mut server, gen, vec![ev(&f, 1)]).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(server);
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    let _page = attached_page(&backend, 1).await;
    let (sink, start) = recording_sink();
    let e = backend
        .start_main(start_req(), Attachment { sink, page_gen: 1 })
        .await;
    assert!(e.is_err(), "{e:?}");
    assert_eq!(backend.router().starts_in_flight(), 0);
    assert!(seqs_of(&start, "neuve").is_empty());
    srv.await.unwrap();
}

/// Deux lancements simultanés, réponses dans l'ordre inverse : chaque
/// canal reçoit sa session, dans l'ordre, sans doublon ; rien vers la page.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_starts_each_get_their_session() {
    let name = pipe_name();
    let mut server = listen(&name);
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        let gen = accept_attach(&mut server).await;
        let mut ids = std::collections::HashMap::new();
        for _ in 0..2 {
            match next_request(&mut server).await {
                (id, Request::StartMain(s)) => {
                    ids.insert(s.cwd.clone(), id);
                }
                (_, r) => panic!("StartMain attendu : {r:?}"),
            }
        }
        let (a, b) = (SessionKey("sa".into()), SessionKey("sb".into()));
        push(&mut server, gen, vec![ev(&a, 1), ev(&b, 1), ev(&a, 2)]).await;
        push(&mut server, gen, vec![ev(&b, 2)]).await;
        started(&mut server, ids["B"], &b).await;
        push(&mut server, gen, vec![ev(&a, 3), ev(&b, 3)]).await;
        started(&mut server, ids["A"], &a).await;
        push(&mut server, gen, vec![ev(&a, 4)]).await;
        drain(&mut server, Duration::from_millis(300)).await
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    let page = attached_page(&backend, 1).await;
    let launch = |cwd: &str| {
        let b = backend.clone();
        let (sink, got) = recording_sink();
        let req = StartMain {
            cwd: cwd.into(),
            resume: None,
            model: None,
            patience: None,
        };
        let t =
            tokio::spawn(async move { b.start_main(req, Attachment { sink, page_gen: 1 }).await });
        (t, got)
    };
    let (ta, got_a) = launch("A");
    let (tb, got_b) = launch("B");
    assert_eq!(ta.await.unwrap().unwrap().session.0, "sa");
    assert_eq!(tb.await.unwrap().unwrap().session.0, "sb");
    assert!(until(|| seqs_of(&got_a, "sa") == vec![1, 2, 3, 4]).await);
    assert!(until(|| seqs_of(&got_b, "sb") == vec![1, 2, 3]).await);
    assert!(seqs_of(&got_a, "sb").is_empty() && seqs_of(&got_b, "sa").is_empty());
    assert!(page.lock().unwrap().is_empty(), "rien vers la page");
    assert_eq!(backend.router().starts_in_flight(), 0);
    srv.await.unwrap();
}

/// Page rechargée et rattachée pendant un lancement, `Started` lu après
/// `Attached` : la route de la nouvelle page (génération supérieure) est
/// gardée ; la suite ne part pas vers le canal mort de l'ancienne page.
#[tokio::test(flavor = "multi_thread")]
async fn started_after_a_newer_attach_keeps_the_newer_route() {
    let name = pipe_name();
    let fr = SessionKey("neuve".into());
    let mut server = listen(&name);
    let f = fr.clone();
    let srv = tokio::spawn(async move {
        handshake(&mut server, PROTOCOL_VERSION).await;
        accept_attach(&mut server).await;
        // StartMain et le second Attach, dans un ordre quelconque.
        let (mut start_id, mut attach) = (None, None);
        while start_id.is_none() || attach.is_none() {
            match next_request(&mut server).await {
                (id, Request::StartMain(_)) => start_id = Some(id),
                (id, Request::Attach { page_gen }) => attach = Some((id, page_gen)),
                (_, r) => panic!("requête inattendue : {r:?}"),
            }
        }
        let (aid, gen) = attach.unwrap();
        respond(
            &mut server,
            aid,
            Response::Attached {
                sessions: vec![snapshot(&f, 2)],
            },
        )
        .await;
        started(&mut server, start_id.unwrap(), &f).await;
        push(&mut server, gen, vec![ev(&f, 3)]).await;
        drain(&mut server, Duration::from_millis(300)).await
    });
    let backend = RemoteBackend::connect(cfg(&name, me())).await.unwrap();
    let _old = attached_page(&backend, 1).await;
    let (sink, start) = recording_sink();
    let b = backend.clone();
    let t = tokio::spawn(async move {
        b.start_main(start_req(), Attachment { sink, page_gen: 1 })
            .await
    });
    assert!(until(|| backend.router().starts_in_flight() == 1).await);
    let page2 = attached_page(&backend, 2).await;
    assert_eq!(t.await.unwrap().unwrap().session, fr);
    assert!(
        until(|| seqs_of(&page2, "neuve") == vec![3]).await,
        "suite vers la nouvelle page"
    );
    assert!(
        seqs_of(&start, "neuve").is_empty(),
        "rien vers l'ancienne page"
    );
    srv.await.unwrap();
}
