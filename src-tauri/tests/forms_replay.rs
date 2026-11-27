//! J19, étape A : serveur MCP « sdk » `orchestrator` rejoué sur les captures
//! `t20` (poignée de main, appels du fil principal) et `t21` (sous-agent,
//! `stop_task`, `interrupt`), sans processus.
//!
//! Les captures ont été faites avec un pilote qui répondait lui-même aux
//! `mcp_message` (`tools/capture-tui/mcp-driver.mjs`) : ses lignes `>>> `
//! servent de référence pour la forme des réponses, l'app répondant avec ses
//! propres outils et ses propres formulaires.

use std::path::PathBuf;

use orchestrator_lib::api::events::{EventBody, FormCallState, NoticeLevel, ThreadId};
use orchestrator_lib::api::types::FormAnswer;
use orchestrator_lib::protocol::fixture::{classify, FixtureLine};
use orchestrator_lib::protocol::inbound::Inbound;
use orchestrator_lib::protocol::{mcp, outbound};
use orchestrator_lib::state::reducer::{Action, Reducer};
use serde_json::{json, Value};

fn lines(name: &str) -> Vec<String> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../fixtures/stream-json/{name}.jsonl"));
    std::fs::read_to_string(p)
        .unwrap()
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect()
}

/// Lignes du CLI d'une capture, avec leur numéro (1 = première ligne).
fn cli_lines(name: &str) -> Vec<(usize, Value)> {
    lines(name)
        .iter()
        .enumerate()
        .filter_map(|(i, l)| match classify(l) {
            FixtureLine::Cli(c) => Some((i + 1, serde_json::from_str(c).unwrap())),
            _ => None,
        })
        .collect()
}

/// Réponse du pilote (`>>> control_response`) à la requête `request_id`.
fn driver_reply(name: &str, request_id: &Value) -> Value {
    lines(name)
        .iter()
        .find_map(|l| match classify(l) {
            FixtureLine::Sent(s) => {
                let v: Value = serde_json::from_str(s).unwrap();
                (v["type"] == "control_response" && &v["response"]["request_id"] == request_id)
                    .then_some(v)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("{name} : pas de réponse du pilote à {request_id}"))
}

/// Lignes écrites, remises (`Deliver`) comprises.
fn writes(actions: &[Action]) -> Vec<Value> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Write(l) | Action::Deliver { line: l, .. } => {
                Some(serde_json::from_str(l).unwrap())
            }
            _ => None,
        })
        .collect()
}

fn events(actions: &[Action]) -> Vec<EventBody> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Emit(b) => Some(b.clone()),
            _ => None,
        })
        .collect()
}

fn mcp_message(request_id: &str, message: Value) -> Value {
    json!({"type": "control_request", "request_id": request_id,
           "request": {"subtype": "mcp_message", "server_name": "orchestrator", "message": message}})
}

/// Ouvre un formulaire (appel du fil principal, sans `tool_use` connu) à
/// une question `q1`, options `A` « Option A » et `B` « Option B ».
fn open_form(r: &mut Reducer, n: i64) {
    let out = r.handle(&mcp_message(
        &format!("open-{n}"),
        json!({"jsonrpc": "2.0", "id": 100 + n, "method": "tools/call", "params": {
            "name": "formulaire_ouvrir", "arguments": {"titre": "Essai", "questions": [
                {"id": "q1", "titre": "Q", "options": [
                    {"cle": "A", "titre": "Option A"}, {"cle": "B", "titre": "Option B"}]}]}}}),
    ));
    assert!(
        matches!(events(&out).as_slice(), [EventBody::FormOpened { .. }]),
        "{out:?}"
    );
}

#[test]
fn t20_handshake_is_served_with_our_tools() {
    let mut r = Reducer::new();
    r.enable_forms();
    let mut all = Vec::new();
    for (n, v) in cli_lines("t20") {
        let out = r.handle(&v);
        for w in writes(&out) {
            all.push((n, w));
        }
        // Aucun avertissement : ni requête non gérée, ni écho de nos réponses.
        for e in events(&out) {
            if let EventBody::Notice { level, code, .. } = &e {
                assert!(
                    *level != NoticeLevel::Warn || code == "unexpected_version",
                    "l. {n} : {code}"
                );
            }
        }
    }
    let lines_of: Vec<usize> = all.iter().map(|(n, _)| *n).collect();
    // initialize (l. 6), initialized (11), tools/list (15), ouvrir (38),
    // attendre (53) : une réponse chacun, l'initialize avant la réponse du
    // CLI à l'`initialize` de l'app (l. 8).
    assert_eq!(lines_of, [6, 11, 15, 38, 53]);
    for (n, w) in &all {
        let rid = &w["response"]["request_id"];
        let driver = driver_reply("t20", rid);
        assert_eq!(w["type"], "control_response");
        assert_eq!(
            w["response"]["request_id"], driver["response"]["request_id"],
            "l. {n}"
        );
        assert_eq!(w["response"]["subtype"], "success");
        assert_eq!(
            w["response"]["response"]["mcp_response"]["id"],
            driver["response"]["response"]["mcp_response"]["id"],
            "même id JSON-RPC, l. {n}"
        );
    }
    let resp = |i: usize| &all[i].1["response"]["response"]["mcp_response"];
    assert_eq!(resp(0)["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(resp(0)["result"]["serverInfo"]["name"], "orchestrator");
    assert_eq!(resp(0)["result"]["instructions"], mcp::INSTRUCTIONS);
    // Réponse à la notification : à l'octet près celle du pilote.
    let ack = outbound::mcp_response(
        all[1].1["response"]["request_id"].as_str().unwrap(),
        mcp::notification_ack(),
    );
    assert_eq!(ack, lines("t20")[11].trim_start_matches(">>> "));
    let tools = resp(2)["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    assert!(tools
        .iter()
        .all(|t| t["_meta"]["anthropic/alwaysLoad"] == true));
    // `formulaire_ouvrir {titre: "Essai"}` du fil principal : `f1`.
    let text = resp(3)["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("Formulaire f1 ouvert"), "{text}");
    let f = r.forms().get("f1").expect("f1");
    assert_eq!(f.view.thread, ThreadId::main());
    assert_eq!(
        f.view.tool_use_id.as_deref(),
        Some("toolu_01CqRRjwkZECzCuzrHziAR7v")
    );
    // `formulaire_attendre` du fil principal, rien en file : retour immédiat.
    let text = resp(4)["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("Rien pour l'instant"), "{text}");
    assert!(r.forms().waiting().is_empty());
}

#[test]
fn t20_initialize_declaration_matches_driver_shape() {
    // Même forme que la ligne 1 du pilote ; seule la valeur du délai diffère
    // (24 h dans l'app, 1 h dans l'essai).
    let mut extra = mcp::initialize_extra();
    extra["sdkMcpServerConfigs"]["orchestrator"]["timeout"] = json!(3_600_000);
    assert_eq!(
        outbound::control_request("init-1", "initialize", extra),
        lines("t20")[0].trim_start_matches(">>> ")
    );
}

#[test]
fn without_declaration_mcp_messages_are_refused() {
    let mut r = Reducer::new();
    let (_, v) = cli_lines("t20")
        .into_iter()
        .find(|(_, v)| v["request"]["subtype"] == "mcp_message")
        .unwrap();
    let out = r.handle(&v);
    let w = writes(&out);
    assert_eq!(w[0]["response"]["subtype"], "error");
    assert!(events(&out)
        .iter()
        .any(|e| matches!(e, EventBody::Notice { code, .. } if code == "unknown_mcp_server")));
    // Serveur d'un autre nom, même déclaré : refusé.
    r.enable_forms();
    let out = r.handle(&json!({"type": "control_request", "request_id": "x",
        "request": {"subtype": "mcp_message", "server_name": "autre",
                    "message": {"jsonrpc": "2.0", "id": 1, "method": "tools/list"}}}));
    assert_eq!(writes(&out)[0]["response"]["subtype"], "error");
}

#[test]
fn unknown_method_and_tool_get_jsonrpc_errors() {
    let mut r = Reducer::new();
    r.enable_forms();
    let out = r.handle(&mcp_message(
        "a",
        json!({"jsonrpc": "2.0", "id": 7, "method": "resources/list"}),
    ));
    assert_eq!(
        writes(&out)[0]["response"]["response"]["mcp_response"]["error"]["code"],
        -32601
    );
    let out = r.handle(&mcp_message(
        "b",
        json!({"jsonrpc": "2.0", "id": 8, "method": "tools/call",
               "params": {"name": "inconnu", "arguments": {}}}),
    ));
    assert_eq!(
        writes(&out)[0]["response"]["response"]["mcp_response"]["error"]["code"],
        -32602
    );
    // Entrée invalide : résultat d'outil en erreur (vu par le modèle).
    let out = r.handle(&mcp_message(
        "c",
        json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call",
               "params": {"name": "formulaire_ouvrir", "arguments": {"titre": "T",
                 "questions": [{"id": "q", "titre": "T", "options": []}]}}}),
    ));
    let res = &writes(&out)[0]["response"]["response"]["mcp_response"]["result"];
    assert_eq!(res["isError"], true);
    assert!(res["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("formulaire_ouvrir refusé"));
    assert!(r.forms().all().is_empty());
}

/// `t21` rejoué avec trois formulaires ouverts d'avance (`f1` à `f3`) : le
/// sous-agent attend sur `f1` et reçoit la réponse à l'octet près de celle
/// du pilote ; l'appel sur `f2` est annulé par `stop_task` ; l'appel du fil
/// principal sur `f3` revient tout de suite (`notifications/cancelled` de
/// l'`interrupt` ne trouve rien à retirer).
#[test]
fn t21_subagent_waits_then_cancel_and_interrupt() {
    let mut r = Reducer::new();
    r.enable_forms();
    for n in 1..=3 {
        open_form(&mut r, n);
    }
    let mut calls = Vec::new();
    let mut answered = None;
    for (n, v) in cli_lines("t21") {
        let out = r.handle_inbound(&Inbound::from_value(&v));
        for e in events(&out) {
            if let EventBody::FormCall {
                form_id,
                thread,
                state,
                ..
            } = e
            {
                calls.push((n, form_id, thread.0, state));
            }
        }
        if n == 59 {
            // Le sous-agent attend : rien n'est écrit.
            assert!(writes(&out).is_empty(), "{out:?}");
            assert_eq!(r.forms().waiting().len(), 1);
            let out = r
                .form_answer(
                    "f1",
                    &FormAnswer::Choix {
                        q: "q1".into(),
                        version: 1,
                        cle: "A".into(),
                        note: None,
                    },
                    0,
                )
                .unwrap();
            // Remise confirmée une fois écrite (comme le superviseur).
            answered = Some(r.settle(out));
        }
        if n == 185 {
            let w = writes(&out);
            assert_eq!(w.len(), 1, "fil principal : réponse immédiate");
            let text =
                &w[0]["response"]["response"]["mcp_response"]["result"]["content"][0]["text"];
            assert!(text.as_str().unwrap().starts_with("Rien pour l'instant"));
        }
    }
    let answered = answered.expect("réponse à la l. 59");
    let w: Vec<&String> = answered
        .iter()
        .filter_map(|a| match a {
            Action::Write(l) => Some(l),
            _ => None,
        })
        .collect();
    // Réponse au `tools/call` du sous-agent : à l'octet près celle du pilote
    // (l. 60), texte du skill compris.
    assert_eq!(w.len(), 1);
    assert_eq!(w[0], lines("t21")[59].trim_start_matches(">>> "));
    let agent1 = "toolu_01BHcMNgpHZgsffnzUN9Xz3P";
    let agent2 = "toolu_01L7mByvfJThzHUTow3QajWo";
    assert_eq!(
        calls,
        [
            (59, "f1".into(), agent1.into(), FormCallState::Waiting),
            (122, "f2".into(), agent2.into(), FormCallState::Waiting),
            (124, "f2".into(), agent2.into(), FormCallState::Cancelled),
        ]
    );
    assert!(events(&answered).iter().any(|e| matches!(
        e,
        EventBody::FormCall {
            state: FormCallState::Answered,
            ..
        }
    )));
    assert!(r.forms().waiting().is_empty());
    assert_eq!(r.unknown_count, 0);
}

#[test]
fn agent_end_and_exit_abandon_waiting_calls() {
    let mut r = Reducer::new();
    r.enable_forms();
    open_form(&mut r, 1);
    // Sous-agent `toolu_agent` : appel `Agent`, puis `tool_use` de l'outil
    // dans son fil, puis `tools/call`.
    r.handle(
        &json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m0",
        "content": [{"type": "tool_use", "id": "toolu_agent", "name": "Agent",
                     "input": {"subagent_type": "general-purpose", "description": "d"}}]}}),
    );
    let call = |r: &mut Reducer, tool: &str, rpc: i64| {
        r.handle(
            &json!({"type": "assistant", "parent_tool_use_id": "toolu_agent",
            "message": {"id": format!("m{rpc}"), "content": [{"type": "tool_use", "id": tool,
                "name": "mcp__orchestrator__formulaire_attendre", "input": {"id": "f1"}}]}}),
        );
        r.handle(&mcp_message(
            &format!("c{rpc}"),
            json!({"jsonrpc": "2.0", "id": rpc, "method": "tools/call", "params": {
                "name": "formulaire_attendre", "arguments": {"id": "f1"},
                "_meta": {"claudecode/toolUseId": tool, "progressToken": rpc}}}),
        ))
    };
    let out = call(&mut r, "toolu_w1", 5);
    assert!(writes(&out).is_empty());
    // Fin de l'agent sans `notifications/cancelled` : appel abandonné.
    let out = r.handle(
        &json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
        {"type": "tool_result", "tool_use_id": "toolu_agent", "content": "fini"}]}}),
    );
    assert!(events(&out).iter().any(|e| matches!(
        e,
        EventBody::FormCall {
            state: FormCallState::Abandoned,
            ..
        }
    )));
    assert!(r.forms().waiting().is_empty());
    // Un autre appel en attente, puis fin du processus.
    r.handle(
        &json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m9",
        "content": [{"type": "tool_use", "id": "toolu_agent2", "name": "Agent",
                     "input": {"subagent_type": "general-purpose", "description": "d"}}]}}),
    );
    r.handle(
        &json!({"type": "assistant", "parent_tool_use_id": "toolu_agent2",
        "message": {"id": "m10", "content": [{"type": "tool_use", "id": "toolu_w2",
            "name": "mcp__orchestrator__formulaire_attendre", "input": {"id": "f1"}}]}}),
    );
    let out = r.handle(&mcp_message(
        "c6",
        json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {
            "name": "formulaire_attendre", "arguments": {"id": "f1"},
            "_meta": {"claudecode/toolUseId": "toolu_w2"}}}),
    ));
    assert!(matches!(
        events(&out).as_slice(),
        [EventBody::FormCall { state: FormCallState::Waiting, thread, .. }] if thread.0 == "toolu_agent2"
    ));
    let out = r.exited(Some(0), vec![]);
    assert!(events(&out).iter().any(|e| matches!(
        e,
        EventBody::FormCall {
            state: FormCallState::Abandoned,
            ..
        }
    )));
    assert!(r
        .form_answer(
            "f1",
            &FormAnswer::Decide {
                q: "q1".into(),
                version: 1
            },
            0
        )
        .is_err());
}

#[test]
fn main_thread_messages_wait_for_the_idle_hook() {
    let mut r = Reducer::new();
    r.enable_forms();
    open_form(&mut r, 1);
    let out = r
        .form_answer(
            "f1",
            &FormAnswer::Choix {
                q: "q1".into(),
                version: 1,
                cle: "B".into(),
                note: Some("plutôt sombre".into()),
            },
            0,
        )
        .unwrap();
    // Personne n'attend : message gardé en file, rien d'écrit.
    assert!(writes(&out).is_empty());
    assert!(matches!(
        events(&out).as_slice(),
        [EventBody::FormMessage { message, .. }] if !message.delivered
    ));
    let batch = r.take_form_messages_for_main().unwrap();
    assert_eq!(
        batch.text,
        "Formulaire f1 « Essai » :\n[CHOIX] q1 : B (Option B). Détail : plutôt sombre ·m:m1"
    );
    // Rien n'est marqué avant l'envoi.
    assert_eq!(r.take_form_messages_for_main(), Some(batch.clone()));
    let out = r.form_messages_sent_to_main(&batch);
    assert!(matches!(
        events(&out).as_slice(),
        [EventBody::FormDelivered { mids, .. }] if mids == &["m1".to_string()]
    ));
    assert!(r.take_form_messages_for_main().is_none());
}

/// Relecture A, point 3 : la réponse de l'utilisateur part juste avant que
/// la `notifications/cancelled` de l'appel ne soit lue : le CLI a jeté la
/// réponse, les messages repassent en file (`form_requeued`) et vont au
/// fil principal une fois l'agent terminé (point 4).
#[test]
fn cancel_read_after_the_answer_requeues_the_messages() {
    let mut r = Reducer::new();
    r.enable_forms();
    // Poignée de main (génération 1), formulaire, sous-agent qui attend.
    r.handle(&mcp_message(
        "i",
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}),
    ));
    open_form(&mut r, 1);
    r.handle(
        &json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m0",
        "content": [{"type": "tool_use", "id": "toolu_agent", "name": "Agent",
                     "input": {"subagent_type": "general-purpose", "description": "Étude"}}]}}),
    );
    r.handle(
        &json!({"type": "assistant", "parent_tool_use_id": "toolu_agent",
        "message": {"id": "m1", "content": [{"type": "tool_use", "id": "toolu_w",
            "name": "mcp__orchestrator__formulaire_attendre", "input": {"id": "f1"}}]}}),
    );
    let out = r.handle(&mcp_message(
        "c5",
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {
            "name": "formulaire_attendre", "arguments": {"id": "f1"},
            "_meta": {"claudecode/toolUseId": "toolu_w"}}}),
    ));
    assert!(writes(&out).is_empty());
    let out = r
        .form_answer(
            "f1",
            &FormAnswer::Choix {
                q: "q1".into(),
                version: 1,
                cle: "A".into(),
                note: None,
            },
            0,
        )
        .unwrap();
    // Remise non confirmée tant qu'elle n'est pas écrite.
    assert!(out.iter().any(|a| matches!(a, Action::Deliver { .. })));
    assert!(!r.forms().get("f1").unwrap().messages[0].delivered);
    let out = r.settle(out);
    assert!(r.forms().get("f1").unwrap().messages[0].delivered);
    assert!(events(&out)
        .iter()
        .any(|e| matches!(e, EventBody::FormDelivered { .. })));
    // L'annulation arrive ensuite (`stop_task`) : messages de nouveau en file.
    let out = r.handle(&mcp_message(
        "x",
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
               "params": {"requestId": 5, "reason": "AbortError: The operation was aborted."}}),
    ));
    assert!(
        matches!(events(&out).as_slice(),
        [EventBody::FormRequeued { form_id, mids }] if form_id == "f1" && mids == &["m1".to_string()]),
        "{out:?}"
    );
    assert!(!r.forms().get("f1").unwrap().messages[0].delivered);
    // Le formulaire est du fil principal : ses messages repartent au repos.
    let batch = r.take_form_messages_for_main().unwrap();
    assert!(batch.text.ends_with("[CHOIX] q1 : A (Option A) ·m:m1"));
}

/// Relecture A, point 8 : une nouvelle poignée de main MCP remet les ids
/// JSON-RPC à zéro : l'appel d'avant est abandonné, et une annulation du
/// même id ne touche pas l'appel d'après.
#[test]
fn new_mcp_handshake_abandons_previous_calls() {
    let mut r = Reducer::new();
    r.enable_forms();
    open_form(&mut r, 1);
    let wait = |r: &mut Reducer, tool: &str| {
        r.handle(
            &json!({"type": "assistant", "parent_tool_use_id": "toolu_agent",
            "message": {"id": format!("m-{tool}"), "content": [{"type": "tool_use", "id": tool,
                "name": "mcp__orchestrator__formulaire_attendre", "input": {"id": "f1"}}]}}),
        );
        r.handle(&mcp_message(
            &format!("c-{tool}"),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                "name": "formulaire_attendre", "arguments": {"id": "f1"},
                "_meta": {"claudecode/toolUseId": tool}}}),
        ))
    };
    wait(&mut r, "toolu_a");
    let out = r.handle(&mcp_message(
        "i2",
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}),
    ));
    assert!(events(&out).iter().any(|e| matches!(
        e,
        EventBody::FormCall {
            state: FormCallState::Abandoned,
            ..
        }
    )));
    wait(&mut r, "toolu_b");
    assert_eq!(r.forms().waiting().len(), 1);
    assert_eq!(r.forms().waiting()[0].gen, r.forms().gen());
    let out = r.handle(&mcp_message(
        "x",
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 2}}),
    ));
    assert!(events(&out).iter().any(|e| matches!(
        e,
        EventBody::FormCall { state: FormCallState::Cancelled, tool_use_id: Some(t), .. } if t == "toolu_b"
    )));
}

#[test]
fn echo_of_our_responses_is_ignored() {
    // `t20` l. 10 : écho de notre réponse à `initialize` MCP (`request_id`
    // du CLI) : rien d'émis, rien d'écrit.
    let mut r = Reducer::new();
    r.enable_forms();
    let (_, echo) = cli_lines("t20")
        .into_iter()
        .find(|(n, _)| *n == 10)
        .unwrap();
    assert_eq!(echo["type"], "control_response");
    let out = r.handle(&echo);
    assert!(
        events(&out).is_empty() && writes(&out).is_empty(),
        "{out:?}"
    );
}
