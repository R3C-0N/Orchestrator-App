//! J19 : serveur MCP « sdk » `orchestrator` face au faux CLI
//! (`fake_claude --fake-mcp`). Étape A : poignée de main servie pendant
//! l'attente de la réponse à `initialize`, appel du fil principal (retour
//! immédiat), appel d'un sous-agent (attente, puis réponse de
//! l'utilisateur), annulation par `interrupt`, session d'amélioration sans
//! serveur. Étape B : envoi au repos des réponses du fil principal, délai
//! « pas devant l'app » quand le pont est `connected`, formulaires écrits
//! sur disque (dossier de test) et relus interrompus à la reprise,
//! `form_resend`.

#![cfg(windows)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orchestrator_lib::api::events::{
    CoreEvent, EventBody, FormCallState, NoticeLevel, ResultPart, ThreadId, UserOrigin,
};
use orchestrator_lib::api::types::{
    CoreError, FormAnswer, RemoteControlRequest, SessionKey, SessionRole,
};
use orchestrator_lib::process::spawn::LaunchOptions;
use orchestrator_lib::process::supervisor::{Attachment, Session, SessionConfig};
use orchestrator_lib::state::batcher::Sink;

fn fake_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake_claude"))
}

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<CoreEvent>>>);

impl Events {
    fn sink(&self) -> Sink {
        let inner = self.0.clone();
        Arc::new(move |batch| {
            inner.lock().unwrap().extend(batch);
            true
        })
    }

    fn bodies(&self) -> Vec<EventBody> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|e| e.body.clone())
            .collect()
    }

    fn count(&self, f: impl Fn(&EventBody) -> bool) -> usize {
        self.bodies().iter().filter(|b| f(b)).count()
    }

    async fn wait_n(&self, what: &str, n: usize, f: impl Fn(&EventBody) -> bool) {
        let start = Instant::now();
        while self.count(&f) < n {
            if start.elapsed() > Duration::from_secs(10) {
                panic!("{what} non reçu ; reçu : {:#?}", self.bodies());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn stderr(&self) -> Vec<String> {
        self.bodies()
            .into_iter()
            .filter_map(|b| match b {
                EventBody::Stderr { line } => Some(line),
                _ => None,
            })
            .collect()
    }

    fn tool_text(&self, tool_use_id: &str) -> Option<String> {
        self.bodies().into_iter().find_map(|b| match b {
            EventBody::ToolResult {
                tool_use_id: id,
                content,
                ..
            } if id == tool_use_id => content.into_iter().find_map(|p| match p {
                ResultPart::Text { text } => Some(text),
                _ => None,
            }),
            _ => None,
        })
    }

    fn calls(&self) -> Vec<(String, String, FormCallState)> {
        self.bodies()
            .into_iter()
            .filter_map(|b| match b {
                EventBody::FormCall {
                    form_id,
                    thread,
                    state,
                    ..
                } => Some((form_id, thread.0, state)),
                _ => None,
            })
            .collect()
    }
}

fn is_turn_result(b: &EventBody) -> bool {
    matches!(b, EventBody::TurnResult { .. })
}

/// `session_id` du faux CLI (`SESSION_ID` de `fake_claude`).
const FAKE_SESSION: &str = "00000000-0000-4000-8000-00000000fa4e";

fn choix(q: &str, cle: &str) -> FormAnswer {
    FormAnswer::Choix {
        q: q.into(),
        version: 1,
        cle: cle.into(),
        note: None,
    }
}

impl Events {
    /// Messages utilisateur envoyés par l'app pour les formulaires.
    fn form_user_messages(&self) -> Vec<String> {
        self.bodies()
            .into_iter()
            .filter_map(|b| match b {
                EventBody::UserMessage {
                    text,
                    origin: UserOrigin::Form,
                    ..
                } => Some(text),
                _ => None,
            })
            .collect()
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("orch-forms-fake-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn start_with(
    resume: Option<&str>,
    extra: &[&str],
    config: SessionConfig,
) -> (Arc<Session>, Events) {
    let ev = Events::default();
    let mut args = vec!["--fake-mcp".to_string()];
    args.extend(extra.iter().map(|s| s.to_string()));
    let s = Session::start_role(
        SessionKey(format!("forms-{}", uuid_like())),
        &fake_exe(),
        &std::env::temp_dir(),
        LaunchOptions {
            resume: resume.map(str::to_string),
            extra_args: args,
            ..LaunchOptions::default()
        },
        SessionRole::Main,
        Some(Attachment {
            sink: ev.sink(),
            page_gen: 0,
        }),
        config,
    )
    .await
    .expect("démarrage du faux CLI");
    (s, ev)
}

fn uuid_like() -> String {
    format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}

fn config() -> SessionConfig {
    SessionConfig {
        initialize_timeout: Duration::from_secs(10),
        stop_grace: Duration::from_secs(2),
        ..SessionConfig::default()
    }
}

async fn start(role: SessionRole) -> (Arc<Session>, Events) {
    let ev = Events::default();
    let s = Session::start_role(
        SessionKey("forms".into()),
        &fake_exe(),
        &std::env::temp_dir(),
        LaunchOptions {
            extra_args: vec!["--fake-mcp".into()],
            ..LaunchOptions::default()
        },
        role,
        Some(Attachment {
            sink: ev.sink(),
            page_gen: 0,
        }),
        config(),
    )
    .await
    .expect("démarrage du faux CLI");
    (s, ev)
}

/// `mcp:ouvrir` joué et terminé : `f1` ouvert par le fil principal.
async fn open_f1(s: &Session, ev: &Events) {
    s.send_message("mcp:ouvrir").unwrap();
    ev.wait_n("turn_result", 1, is_turn_result).await;
}

#[tokio::test]
async fn handshake_during_initialize_then_main_thread_returns_at_once() {
    let (s, ev) = start(SessionRole::Main).await;
    // La poignée de main a eu lieu avant la réponse à `initialize`
    // (`start_role` n'aurait pas abouti sinon) ; outils `alwaysLoad`.
    ev.wait_n("stderr", 1, |b| matches!(b, EventBody::Stderr { .. }))
        .await;
    assert_eq!(
        ev.stderr(),
        ["FAKE_MCP server=orchestrator tools=formulaire_ouvrir,formulaire_modifier,formulaire_attendre alwaysLoad=true"]
    );
    open_f1(&s, &ev).await;
    let opened = ev
        .bodies()
        .into_iter()
        .find_map(|b| match b {
            EventBody::FormOpened { form } => Some(form),
            _ => None,
        })
        .expect("form_opened");
    assert_eq!(opened.id, "f1");
    assert_eq!(opened.thread, ThreadId::main());
    assert_eq!(opened.tool_use_id.as_deref(), Some("toolu_fake_open_1"));
    assert_eq!(
        opened.questions[0].options[1].visuel.as_deref(),
        Some("<i>B</i>")
    );
    let waited = ev.tool_text("toolu_fake_wait_1").unwrap();
    assert!(waited.starts_with("Rien pour l'instant"), "{waited}");
    assert!(ev.calls().is_empty(), "le fil principal n'attend pas");
    // Écho de chaque réponse de l'app : ignoré, sans avertissement.
    let warns: Vec<String> = ev
        .bodies()
        .into_iter()
        .filter_map(|b| match b {
            EventBody::Notice {
                level: NoticeLevel::Warn | NoticeLevel::Error,
                code,
                ..
            } => Some(code),
            _ => None,
        })
        .collect();
    assert!(warns.is_empty(), "{warns:?}");
    s.stop().await;
}

#[tokio::test]
async fn subagent_waits_until_the_user_answers() {
    let (s, ev) = start(SessionRole::Main).await;
    open_f1(&s, &ev).await;
    s.send_message("mcp:agent f1").unwrap();
    ev.wait_n("form_call Waiting", 1, |b| {
        matches!(
            b,
            EventBody::FormCall {
                state: FormCallState::Waiting,
                ..
            }
        )
    })
    .await;
    // Le tour reste ouvert tant que personne ne répond.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(ev.count(is_turn_result), 1);
    // Réponse refusée : rien ne part.
    let bad = FormAnswer::Choix {
        q: "q1".into(),
        version: 1,
        cle: "Z".into(),
        note: None,
    };
    assert!(matches!(
        s.answer_form("f1", &bad),
        Err(CoreError::InvalidArgument(_))
    ));
    s.answer_form(
        "f1",
        &FormAnswer::Choix {
            q: "q1".into(),
            version: 1,
            cle: "A".into(),
            note: Some("plus sombre".into()),
        },
    )
    .unwrap();
    ev.wait_n("turn_result", 2, is_turn_result).await;
    assert_eq!(
        ev.tool_text("toolu_fake_wait_2").as_deref(),
        Some("[CHOIX] q1 : A (Option A). Détail : plus sombre ·m:m1")
    );
    assert_eq!(
        ev.calls(),
        [
            (
                "f1".into(),
                "toolu_fake_agent_2".into(),
                FormCallState::Waiting
            ),
            (
                "f1".into(),
                "toolu_fake_agent_2".into(),
                FormCallState::Answered
            ),
        ]
    );
    assert_eq!(
        ev.count(
            |b| matches!(b, EventBody::FormDelivered { mids, .. } if mids == &["m1".to_string()])
        ),
        1
    );
    s.stop().await;
}

#[tokio::test]
async fn interrupt_cancels_the_waiting_call() {
    let (s, ev) = start(SessionRole::Main).await;
    open_f1(&s, &ev).await;
    s.send_message("mcp:agent f1").unwrap();
    ev.wait_n("form_call Waiting", 1, |b| {
        matches!(
            b,
            EventBody::FormCall {
                state: FormCallState::Waiting,
                ..
            }
        )
    })
    .await;
    s.interrupt(false).await.unwrap();
    ev.wait_n("turn_result", 2, is_turn_result).await;
    ev.wait_n("form_call Cancelled", 1, |b| {
        matches!(
            b,
            EventBody::FormCall {
                state: FormCallState::Cancelled,
                ..
            }
        )
    })
    .await;
    // Réponse après l'annulation : aucun appel ne l'attend ; `f1` est du
    // fil principal, au repos : elle lui part en message utilisateur.
    s.answer_form(
        "f1",
        &FormAnswer::Decide {
            q: "q1".into(),
            version: 1,
        },
    )
    .unwrap();
    ev.wait_n(
        "form_message en file",
        1,
        |b| matches!(b, EventBody::FormMessage { message, .. } if !message.delivered),
    )
    .await;
    ev.wait_n("form_delivered", 1, |b| {
        matches!(b, EventBody::FormDelivered { .. })
    })
    .await;
    assert_eq!(
        ev.form_user_messages(),
        ["Formulaire f1 « Essai » :\n[DÉCIDE] q1 : choisis pour moi ·m:m1"]
    );
    s.stop().await;
}

/// Étape B : les réponses aux formulaires du fil principal partent en **un**
/// message utilisateur au repos ; pendant un tour, elles attendent.
#[tokio::test]
async fn main_thread_answers_are_sent_at_rest() {
    let (s, ev) = start(SessionRole::Main).await;
    open_f1(&s, &ev).await;
    s.send_message("mcp:ouvrir").unwrap();
    ev.wait_n("turn_result", 2, is_turn_result).await;
    // Un sous-agent attend sur `f2` : tour en cours, pas au repos.
    s.send_message("mcp:agent f2").unwrap();
    ev.wait_n("form_call Waiting", 1, |b| {
        matches!(
            b,
            EventBody::FormCall {
                state: FormCallState::Waiting,
                ..
            }
        )
    })
    .await;
    assert!(!s.is_idle(), "formulaire en attente : pas au repos");
    // Réponse à `f1` (fil principal) pendant le tour : gardée en file.
    s.answer_form("f1", &choix("q1", "B")).unwrap();
    s.answer_form(
        "f1",
        &FormAnswer::Note {
            q: "q1".into(),
            version: 1,
            texte: "plutôt sombre".into(),
        },
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(ev.form_user_messages().is_empty(), "pas pendant un tour");
    // Réponse à `f2` : le sous-agent la reçoit, le tour finit ; au repos,
    // les deux messages de `f1` partent ensemble.
    s.answer_form("f2", &choix("q1", "A")).unwrap();
    ev.wait_n("turn_result", 3, is_turn_result).await;
    ev.wait_n("turn_result du message des formulaires", 4, is_turn_result)
        .await;
    assert_eq!(
        ev.form_user_messages(),
        ["Formulaire f1 « Essai » :\n[CHOIX] q1 : B (Option B) ·m:m1\n[NOTE] q1 : plutôt sombre ·m:m2"]
    );
    assert_eq!(
        ev.count(|b| matches!(b, EventBody::FormDelivered { form_id, mids }
            if form_id == "f1" && mids == &["m1".to_string(), "m2".to_string()])),
        1
    );
    // Une seule fois.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(ev.form_user_messages().len(), 1);
    s.stop().await;
}

/// Étape B, décision 27 choix 6 : session exposée sur mobile (pont
/// `connected`), appel sans réponse dans le délai : l'agent reçoit
/// « l'utilisateur n'est pas devant l'app ».
#[tokio::test]
async fn away_answer_when_bridge_is_connected() {
    let (s, ev) = start_with(
        None,
        &[],
        SessionConfig {
            form_away_after: Duration::from_millis(400),
            form_tick: Duration::from_millis(50),
            ..config()
        },
    )
    .await;
    open_f1(&s, &ev).await;
    // Sans pont : le délai ne joue pas.
    s.send_message("mcp:agent f1").unwrap();
    ev.wait_n("form_call Waiting", 1, |b| {
        matches!(
            b,
            EventBody::FormCall {
                state: FormCallState::Waiting,
                ..
            }
        )
    })
    .await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(ev.count(is_turn_result), 1, "l'appel attend toujours");
    s.answer_form("f1", &choix("q1", "A")).unwrap();
    ev.wait_n("turn_result", 2, is_turn_result).await;
    // Pont `connected` (faux CLI : `ready` puis `connected`).
    s.remote_control(&RemoteControlRequest {
        enabled: true,
        name: Some("p · t".into()),
        reattach_session_id: None,
    })
    .await
    .unwrap();
    ev.wait_n("bridge connected", 1, |b| {
        matches!(b, EventBody::Bridge { state, .. }
            if *state == orchestrator_lib::api::types::BridgeState::Connected)
    })
    .await;
    s.send_message("mcp:agent f1").unwrap();
    ev.wait_n("turn_result", 3, is_turn_result).await;
    let got = ev.tool_text("toolu_fake_wait_3").unwrap();
    assert!(
        got.starts_with("L'utilisateur n'est pas devant l'app"),
        "{got}"
    );
    assert!(ev.calls().iter().any(|c| c.2 == FormCallState::Away));
    // Après « pas devant l'app », plus aucun appel n'attend : le
    // formulaire resté ouvert ne bloque plus le repos (repli de mise à
    // jour permis, décision 27 choix 10).
    assert!(s.is_idle(), "Away rendu : au repos");
    // Le formulaire reste ouvert : une réponse tardive est gardée.
    s.answer_form("f1", &choix("q1", "B")).unwrap();
    s.stop().await;
}

/// Étape B, choix 8 : formulaires écrits sur disque (dossier de test) à
/// chaque changement ; à la reprise (`--resume`), relus **interrompus**
/// (`form_restored`), réponses refusées, renvoi au fil principal
/// (`form_resend`), numérotation continuée.
#[tokio::test]
async fn forms_are_saved_and_restored_interrupted_on_resume() {
    let dir = temp_dir("resume");
    let cfg = SessionConfig {
        forms_dir: Some(dir.clone()),
        ..config()
    };
    let (s, ev) = start_with(None, &[], cfg.clone()).await;
    open_f1(&s, &ev).await;
    s.answer_form("f1", &choix("q1", "A")).unwrap();
    ev.wait_n("turn_result", 2, is_turn_result).await;
    let file = dir.join(FAKE_SESSION).join("f1.json");
    let start = Instant::now();
    let rec = loop {
        let v: Option<serde_json::Value> = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(v) = v.filter(|v| v["messages"][0]["delivered"] == true) {
            break v;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{file:?} non écrit"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(rec["cli_session"], FAKE_SESSION);
    assert_eq!(rec["form"]["id"], "f1");
    assert_eq!(
        rec["messages"][0]["text"],
        "[CHOIX] q1 : A (Option A) ·m:m1"
    );
    assert_eq!(rec["answers"][0]["q"], "q1");
    s.stop().await;

    // Reprise de la même conversation.
    let (s, ev) = start_with(Some(FAKE_SESSION), &[], cfg).await;
    let restored = ev
        .bodies()
        .into_iter()
        .find_map(|b| match b {
            EventBody::FormRestored { form, messages, .. } => Some((form, messages)),
            _ => None,
        })
        .expect("form_restored");
    assert_eq!(restored.0.id, "f1");
    assert_eq!(restored.1[0].mid, "m1");
    match s.answer_form("f1", &choix("q1", "B")) {
        Err(CoreError::InvalidArgument(m)) => assert!(m.contains("interrompu"), "{m}"),
        r => panic!("{r:?}"),
    }
    s.resend_form("f1").unwrap();
    ev.wait_n("turn_result du renvoi", 1, is_turn_result).await;
    assert_eq!(
        ev.form_user_messages(),
        ["Formulaire f1 « Essai » (interrompu : session précédente), réponses déjà reçues, renvoyées à la demande de l'utilisateur :\n[CHOIX] q1 : A (Option A) ·m:m1"]
    );
    // Nouveau formulaire : `f2`, pas un second `f1`.
    s.send_message("mcp:ouvrir").unwrap();
    ev.wait_n(
        "form_opened",
        1,
        |b| matches!(b, EventBody::FormOpened { form } if form.id == "f2"),
    )
    .await;
    s.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// N13 : reprises successives sans modification (mêmes formulaires relus,
/// numérotation continuée) et isolation entre conversations (un formulaire
/// d'une autre conversation n'est pas relu).
#[tokio::test]
async fn second_resume_and_isolation_between_conversations() {
    let dir = temp_dir("resume2");
    let cfg = SessionConfig {
        forms_dir: Some(dir.clone()),
        ..config()
    };
    let (s, ev) = start_with(None, &[], cfg.clone()).await;
    open_f1(&s, &ev).await;
    s.answer_form("f1", &choix("q1", "A")).unwrap();
    ev.wait_n("turn_result", 2, is_turn_result).await;
    let file = dir.join(FAKE_SESSION).join("f1.json");
    let start = Instant::now();
    let mut rec = loop {
        let v: Option<serde_json::Value> = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(v) = v.filter(|v| v["messages"][0]["delivered"] == true) {
            break v;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{file:?} non écrit"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    s.stop().await;
    // Formulaire `f9` d'une autre conversation, dans son propre dossier.
    let other = "11111111-2222-4333-8444-555555555555";
    rec["cli_session"] = other.into();
    rec["form"]["id"] = "f9".into();
    std::fs::create_dir_all(dir.join(other)).unwrap();
    std::fs::write(
        dir.join(other).join("f9.json"),
        serde_json::to_vec(&rec).unwrap(),
    )
    .unwrap();

    let restored = |ev: &Events| -> Vec<(String, Vec<String>, bool)> {
        ev.bodies()
            .into_iter()
            .filter_map(|b| match b {
                EventBody::FormRestored { form, messages, .. } => Some((
                    form.id,
                    messages.iter().map(|m| m.text.clone()).collect(),
                    messages.iter().all(|m| m.delivered),
                )),
                _ => None,
            })
            .collect()
    };
    // Deux reprises de suite, sans rien changer entre elles.
    let (s, ev) = start_with(Some(FAKE_SESSION), &[], cfg.clone()).await;
    let first = restored(&ev);
    s.stop().await;
    let (s, ev) = start_with(Some(FAKE_SESSION), &[], cfg).await;
    let second = restored(&ev);
    assert_eq!(
        first,
        [(
            "f1".to_string(),
            vec!["[CHOIX] q1 : A (Option A) ·m:m1".to_string()],
            true
        )]
    );
    assert_eq!(second, first, "seconde reprise identique, sans f9");
    // Numérotation : après `f1` de cette conversation (pas après `f9`).
    s.send_message("mcp:ouvrir").unwrap();
    ev.wait_n(
        "form_opened",
        1,
        |b| matches!(b, EventBody::FormOpened { form } if form.id == "f2"),
    )
    .await;
    s.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn improve_session_does_not_declare_the_server() {
    let (s, ev) = start(SessionRole::Improve).await;
    ev.wait_n("stderr", 1, |b| matches!(b, EventBody::Stderr { .. }))
        .await;
    assert_eq!(ev.stderr(), ["FAKE_MCP none"]);
    s.stop().await;
}
