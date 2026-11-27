//! J19, étape A : serveur MCP « sdk » `orchestrator` face au faux CLI
//! (`fake_claude --fake-mcp`) : poignée de main servie pendant l'attente de
//! la réponse à `initialize`, appel du fil principal (retour immédiat),
//! appel d'un sous-agent (attente, puis réponse de l'utilisateur), annulation
//! par `interrupt`, et session d'amélioration sans serveur.

#![cfg(windows)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orchestrator_lib::api::events::{
    CoreEvent, EventBody, FormCallState, NoticeLevel, ResultPart, ThreadId,
};
use orchestrator_lib::api::types::{CoreError, FormAnswer, SessionKey, SessionRole};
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
    // Réponse après l'annulation : gardée en file (aucun appel ne l'attend).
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
    assert!(ev.count(|b| matches!(b, EventBody::FormDelivered { .. })) == 0);
    s.stop().await;
}

#[tokio::test]
async fn improve_session_does_not_declare_the_server() {
    let (s, ev) = start(SessionRole::Improve).await;
    ev.wait_n("stderr", 1, |b| matches!(b, EventBody::Stderr { .. }))
        .await;
    assert_eq!(ev.stderr(), ["FAKE_MCP none"]);
    s.stop().await;
}
