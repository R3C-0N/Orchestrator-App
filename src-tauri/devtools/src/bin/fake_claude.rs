//! Faux `claude.exe` scriptable pour les tests du superviseur (plan 1.10,
//! point 3 ; jalon J6). Il parle stream-json comme le vrai CLI, sans réseau.
//!
//! Il ignore les arguments du vrai CLI (`-p`, `--input-format`…) et lit les
//! siens, passés par `LaunchOptions::extra_args` :
//!
//! | Option | Effet |
//! | - | - |
//! | `--fake-mode normal` | (défaut) répond à `initialize`, joue un tour par message, sort 0 à la fin de stdin |
//! | `--fake-mode die-immediately` | écrit sur stderr puis sort avec `--fake-exit-code` avant toute réponse |
//! | `--fake-mode no-init` | ne répond jamais à `initialize` (lit stdin jusqu'à la fin) |
//! | `--fake-mode die-mid-turn` | au premier message : début de tour, puis sortie avec `--fake-exit-code` |
//! | `--fake-mode orphan-stdout` | lance un petit-enfant qui hérite de stdout et dort 60 s, puis se comporte comme `die-mid-turn` |
//! | `--fake-mode close-stdin` | répond à `initialize`, puis ferme son stdin et dort 60 s (tuyau stdin cassé) |
//! | `--fake-mode sleeper` | (interne) dort 60 s |
//! | `--fake-mode slow-hooks` | à `initialize` : `system/hook_started` `SessionStart:startup`, un `hook_progress` toutes les `--fake-hook-gap-ms` pendant `--fake-init-delay-ms`, `hook_response`, puis la réponse (démarrage lent mais vivant) |
//! | `--fake-mode hook-hang` | à `initialize` : `hook_started` `SessionStart:resume`, puis plus rien (hook bloqué ; lit stdin jusqu'à la fin) |
//! | `--fake-mode chatty` | à `initialize` : `hook_started`, puis un `hook_progress` toutes les `--fake-hook-gap-ms`, sans fin et sans réponse |
//! | `--fake-report-env` | au démarrage, écrit sur stderr `FAKE_ENV CLAUDE_CODE_ARTIFACT=<valeur>` (ou `FAKE_ENV CLAUDE_CODE_ARTIFACT absent`) |
//! | `--fake-hook-gap-ms N` | écart entre deux lignes des modes ci-dessus (défaut 500) |
//! | `--fake-init-delay-ms N` | durée des hooks de `slow-hooks` (défaut 3000) |
//! | `--fake-exit-code N` | code de sortie des modes qui meurent (défaut 1) |
//! | `--fake-version V` | `claude_code_version` annoncée (défaut 2.1.325) |
//! | `--fake-stderr-lines N` | écrit N lignes sur stderr au démarrage |
//! | `--fake-huge-line N` | après `initialize`, écrit une ligne JSON de N octets |
//! | `--fake-bad-json` | après `initialize`, écrit une ligne illisible |
//! | `--fake-unknown` | émet des types inconnus (`type` et sous-type `system/*`) |
//! | `--fake-split` | texte avec caractères multioctets coupés entre deux écritures, fins de ligne CRLF |
//! | `--fake-interrupt-no-result` | accepte `interrupt` sans jamais envoyer de `result` |
//! | `--fake-ignore-stdin-eof` | ne sort pas à la fin de stdin (dort ; l'arrêt passe par le Job Object) |
//! | `--fake-rc ok` | (défaut) `remote_control` accepté : réponse `{session_url, connect_url, environment_id:"", bridge_epoch:1, bridge_session_id}` (`cse_fake…`, ou le `reattach_session_id` reçu), puis `system/bridge_state` `ready`, puis `connected` 50 ms après ; `enabled:false` : succès vide, sans `bridge_state` |
//! | `--fake-rc refuse` | `remote_control` `enabled:true` refusé : « Remote Control cannot be enabled from inside a remote session » |
//! | `--fake-rc slow` | comme `ok`, réponse après 6 s (plus que `CONTROL_TIMEOUT`, moins que `REMOTE_CONTROL_TIMEOUT`) |
//! | `--fake-rc unavailable`, `--fake-rc-unavailable` | `remote_control_available:false` dans `initialize`, et `remote_control` refusé |
//! | `--fake-mcp` | J19 : serveur MCP « sdk » de l'app (`t20`, `t21`). Si `initialize` déclare `orchestrator` dans `sdkMcpServers`, poignée de main **avant** la réponse à `initialize` (`mcp_message` `initialize`, `notifications/initialized`, `tools/list`), compte rendu sur stderr (`FAKE_MCP tools=… alwaysLoad=…`, ou `FAKE_MCP none` sans déclaration) ; chaque `control_response` reçue est réémise sur stdout (écho de `--replay-user-messages`). Aussi activé par un fichier `.fake-mcp` dans le dossier courant (sessions de l'hôte, sans argument libre). Messages : `mcp:ouvrir` (fil principal : `formulaire_ouvrir` puis `formulaire_attendre` sur l'id rendu), `mcp:agent <id>` (sous-agent qui appelle `formulaire_attendre` et attend sa réponse ; `interrupt` ou `stop_task` pendant l'attente : `notifications/cancelled`) |
//! | `--fake-remote-message T` | après `bridge_state connected`, joue un tour lancé « du mobile » : `command_lifecycle` `queued`/`started` d'un `command_uuid` inconnu, écho `isReplay` du texte `T` avec `origin:{kind:"human"}`, tour, `result`, `command_lifecycle` `completed`, `system/post_turn_summary` |
//!
//! Chaque message reçu sur stdin revient en écho `user` `isReplay:true`
//! (comme `--replay-user-messages`, plan J18 essai 5) : avec son `uuid`, après
//! `command_lifecycle` `queued` puis `started` (`command_uuid` = ce `uuid`),
//! et `completed` après le `result` ; sans `uuid`, avec un `uuid` tiré et
//! sans `command_lifecycle`.
//!
//! Le pid du petit-enfant (`orphan-stdout`) est écrit sur stderr :
//! `GRANDCHILD_PID <pid>`.

use std::collections::VecDeque;
use std::io::{self, BufRead, Lines, StdinLock, Write};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use serde_json::{json, Value};

const SESSION_ID: &str = "00000000-0000-4000-8000-00000000fa4e";

#[derive(Debug, Clone)]
struct Opts {
    mode: String,
    exit_code: i32,
    version: String,
    stderr_lines: usize,
    huge_line: usize,
    bad_json: bool,
    unknown: bool,
    split: bool,
    interrupt_no_result: bool,
    ignore_stdin_eof: bool,
    /// `ok`, `refuse`, `slow`, `unavailable`.
    rc: String,
    remote_message: Option<String>,
    /// J19 : `--fake-mcp`.
    mcp: bool,
    /// `--fake-report-env`.
    report_env: bool,
    /// `--fake-hook-gap-ms`.
    hook_gap_ms: u64,
    /// `--fake-init-delay-ms`.
    init_delay_ms: u64,
}

const RC_REFUSED: &str = "Remote Control cannot be enabled from inside a remote session";
const RC_UNAVAILABLE: &str = "Remote control isn't available in this environment yet";

fn parse_opts() -> Opts {
    let mut o = Opts {
        mode: "normal".into(),
        exit_code: 1,
        version: "2.1.325".into(),
        stderr_lines: 0,
        huge_line: 0,
        bad_json: false,
        unknown: false,
        split: false,
        interrupt_no_result: false,
        ignore_stdin_eof: false,
        rc: "ok".into(),
        remote_message: None,
        mcp: false,
        report_env: false,
        hook_gap_ms: 500,
        init_delay_ms: 3000,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let val = || args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--fake-mode" => {
                o.mode = val();
                i += 1;
            }
            "--fake-exit-code" => {
                o.exit_code = val().parse().unwrap_or(1);
                i += 1;
            }
            "--fake-version" => {
                o.version = val();
                i += 1;
            }
            "--fake-stderr-lines" => {
                o.stderr_lines = val().parse().unwrap_or(0);
                i += 1;
            }
            "--fake-huge-line" => {
                o.huge_line = val().parse().unwrap_or(0);
                i += 1;
            }
            "--fake-bad-json" => o.bad_json = true,
            "--fake-unknown" => o.unknown = true,
            "--fake-split" => o.split = true,
            "--fake-interrupt-no-result" => o.interrupt_no_result = true,
            "--fake-ignore-stdin-eof" => o.ignore_stdin_eof = true,
            "--fake-rc" => {
                o.rc = val();
                i += 1;
            }
            "--fake-rc-unavailable" => o.rc = "unavailable".into(),
            "--fake-mcp" => o.mcp = true,
            "--fake-report-env" => o.report_env = true,
            "--fake-hook-gap-ms" => {
                o.hook_gap_ms = val().parse().unwrap_or(500);
                i += 1;
            }
            "--fake-init-delay-ms" => {
                o.init_delay_ms = val().parse().unwrap_or(3000);
                i += 1;
            }
            "--fake-remote-message" => {
                o.remote_message = Some(val());
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    // J19 : `--fake-mcp` sans argument libre (session lancée par l'hôte,
    // qui n'en passe aucun) : fichier `.fake-mcp` dans le dossier courant.
    if std::path::Path::new(".fake-mcp").is_file() {
        o.mcp = true;
    }
    o
}

/// Écrit des octets bruts sur stdout et vide le tampon.
fn out_bytes(b: &[u8]) {
    let mut o = io::stdout().lock();
    // Un tuyau cassé n'est pas une erreur du faux CLI : il s'arrête.
    if o.write_all(b).and_then(|_| o.flush()).is_err() {
        std::process::exit(0);
    }
}

fn out(v: &Value) {
    let mut s = v.to_string();
    s.push('\n');
    out_bytes(s.as_bytes());
}

fn err_line(s: &str) {
    let mut e = io::stderr().lock();
    let _ = writeln!(e, "{s}");
    let _ = e.flush();
}

fn stream(event: Value) -> Value {
    json!({"type": "stream_event", "event": event, "session_id": SESSION_ID,
           "parent_tool_use_id": null, "uuid": uuid::Uuid::new_v4().to_string()})
}

fn initialize_response(request_id: &str, o: &Opts) -> Value {
    json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": request_id,
        "response": {
            "commands": [{"name": "review", "description": "Revue", "argumentHint": ""}],
            "agents": [{"name": "Explore", "description": "Exploration"}],
            "models": [{"value": "haiku", "resolvedModel": "claude-haiku-5", "displayName": "Haiku"}],
            "claude_code_version": o.version,
            "current_permission_mode": "bypassPermissions",
            "capabilities": [],
            "pid": std::process::id(),
            "remote_control_available": o.rc != "unavailable",
            "remote_control_auto_enable": false,
        }
    }})
}

fn control_success(request_id: &str, response: Value) -> Value {
    json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": request_id, "response": response}})
}

fn control_error(request_id: &str, error: &str) -> Value {
    json!({"type": "control_response", "response": {
        "subtype": "error", "request_id": request_id, "error": error}})
}

fn command_lifecycle(command_uuid: &str, state: &str) -> Value {
    json!({"type": "command_lifecycle", "command_uuid": command_uuid, "state": state,
           "session_id": SESSION_ID, "uuid": uuid::Uuid::new_v4().to_string()})
}

fn bridge_state(state: &str) -> Value {
    json!({"type": "system", "subtype": "bridge_state", "state": state, "bridge_epoch": 1,
           "session_id": SESSION_ID, "uuid": uuid::Uuid::new_v4().to_string()})
}

/// Écho `isReplay` d'un message (`--replay-user-messages`) ; `human` : tapé
/// sur claude.ai/code (`origin:{kind:"human"}`).
fn user_echo(content: &Value, uuid: &str, human: bool) -> Value {
    let mut v = json!({"type": "user", "message": {"role": "user", "content": content},
        "session_id": SESSION_ID, "parent_tool_use_id": null, "uuid": uuid,
        "timestamp": "2026-11-23T10:00:00.000Z", "isReplay": true});
    if human {
        v["origin"] = json!({"kind": "human"});
    }
    v
}

/// `remote_control` (plan J18). Renvoie vrai si le pont vient d'être connecté.
fn remote_control(id: &str, req: &Value, o: &Opts) -> bool {
    let enabled = req["enabled"].as_bool().unwrap_or(false);
    if !enabled {
        out(&control_success(id, json!({})));
        return false;
    }
    match o.rc.as_str() {
        "refuse" => {
            out(&control_error(id, RC_REFUSED));
            return false;
        }
        "unavailable" => {
            out(&control_error(id, RC_UNAVAILABLE));
            return false;
        }
        "slow" => sleep(Duration::from_secs(6)),
        _ => {}
    }
    let cse = req["reattach_session_id"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| format!("cse_fake{}", uuid::Uuid::new_v4().simple()));
    out(&control_success(
        id,
        json!({
            "session_url": format!(
                "https://claude.ai/code/session_{}",
                cse.strip_prefix("cse_").unwrap_or(&cse)
            ),
            "connect_url": "https://claude.ai/code?environment=",
            "environment_id": "",
            "bridge_epoch": 1,
            "bridge_session_id": cse,
        }),
    ));
    out(&bridge_state("ready"));
    sleep(Duration::from_millis(50));
    out(&bridge_state("connected"));
    true
}

fn system_init(o: &Opts) -> Value {
    let (tools, servers) = if MCP_READY.load(std::sync::atomic::Ordering::SeqCst) {
        (
            json!([
                "Bash",
                "mcp__orchestrator__formulaire_ouvrir",
                "mcp__orchestrator__formulaire_modifier",
                "mcp__orchestrator__formulaire_attendre"
            ]),
            json!([{"name": "orchestrator", "status": "connected", "source": "sdk"}]),
        )
    } else {
        (json!(["Bash"]), json!([]))
    };
    json!({"type": "system", "subtype": "init", "cwd": ".", "session_id": SESSION_ID,
           "tools": tools, "mcp_servers": servers, "model": "claude-haiku-5",
           "permissionMode": "bypassPermissions", "slash_commands": ["review"],
           "skills": [], "claude_code_version": o.version,
           "capabilities": ["ask_user_question_unanswered_v1"],
           "uuid": uuid::Uuid::new_v4().to_string()})
}

fn emit_unknown() {
    out(&json!({"type": "mystery_event", "payload": {"x": 1}}));
    out(&json!({"type": "system", "subtype": "mystery_subtype", "session_id": SESSION_ID}));
}

/// Début d'un tour : `system/init`, écho éventuel du message, `message_start`,
/// bloc texte ouvert.
fn begin_turn(o: &Opts, msg_id: &str, echo: Option<&Value>) {
    out(&system_init(o));
    if let Some(e) = echo {
        out(e);
    }
    out(&stream(json!({"type": "message_start", "message": {
        "model": "claude-haiku-5", "id": msg_id, "type": "message",
        "role": "assistant", "content": []}})));
    out(&stream(json!({"type": "content_block_start", "index": 0,
                       "content_block": {"type": "text", "text": ""}})));
}

fn text_delta(text: &str) -> Value {
    stream(json!({"type": "content_block_delta", "index": 0,
                  "delta": {"type": "text_delta", "text": text}}))
}

/// Un tour complet qui répond `text`.
fn play_turn(o: &Opts, n: u32, echo: Option<&Value>) {
    let msg_id = format!("msg_fake_{n}");
    begin_turn(o, &msg_id, echo);
    if o.unknown {
        emit_unknown();
    }
    let text = if o.split {
        // « é€😀 » coupé au milieu de chaque caractère multioctet, et la ligne
        // terminée par CRLF.
        let line = text_delta("é€😀").to_string();
        let bytes = line.as_bytes();
        let cut = line.find('é').unwrap() + 1; // au milieu de « é »
        let cut2 = line.find('😀').unwrap() + 2; // au milieu de « 😀 »
        out_bytes(&bytes[..cut]);
        sleep(Duration::from_millis(50));
        out_bytes(&bytes[cut..cut2]);
        sleep(Duration::from_millis(50));
        out_bytes(&bytes[cut2..]);
        out_bytes(b"\r\n");
        "é€😀".to_string()
    } else {
        out(&text_delta("Bonjour"));
        "Bonjour".to_string()
    };
    out(&stream(json!({"type": "content_block_stop", "index": 0})));
    out(&json!({"type": "assistant", "message": {
        "model": "claude-haiku-5", "id": msg_id, "type": "message", "role": "assistant",
        "content": [{"type": "text", "text": text}]},
        "session_id": SESSION_ID, "parent_tool_use_id": null,
        "uuid": uuid::Uuid::new_v4().to_string()}));
    out(&stream(json!({"type": "message_stop"})));
    out(&result("success", &text));
}

fn result(subtype: &str, text: &str) -> Value {
    json!({"type": "result", "subtype": subtype, "is_error": false, "result": text,
           "duration_ms": 10, "num_turns": 1, "total_cost_usd": 0.0,
           "session_id": SESSION_ID, "permission_denials": [],
           "uuid": uuid::Uuid::new_v4().to_string()})
}

/// Tour lancé « du mobile » (plan J18, essai 4, avec
/// `--replay-user-messages`) : `command_uuid` inconnu de l'app.
fn remote_turn(o: &Opts, n: u32, text: &str) {
    let cmd = uuid::Uuid::new_v4().to_string();
    out(&command_lifecycle(&cmd, "queued"));
    out(&command_lifecycle(&cmd, "started"));
    let echo = user_echo(&json!(text), &cmd, true);
    play_turn(o, n, Some(&echo));
    out(&command_lifecycle(&cmd, "completed"));
    out(
        &json!({"type": "system", "subtype": "post_turn_summary", "session_id": SESSION_ID,
                "uuid": uuid::Uuid::new_v4().to_string()}),
    );
}

// ---------------------------------------------------------------------------
// J19 : serveur MCP « sdk » de l'app (`--fake-mcp`)

/// Poignée de main MCP faite (`system/init` annonce alors le serveur).
static MCP_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Lignes de stdin, avec celles mises de côté pendant une attente.
struct Input {
    lines: Lines<StdinLock<'static>>,
    held: VecDeque<String>,
}

impl Input {
    fn next(&mut self) -> Option<String> {
        if let Some(l) = self.held.pop_front() {
            return Some(l);
        }
        self.lines.next().and_then(Result::ok)
    }

    /// Lit jusqu'à la `control_response` de `id` (réémise en écho) ; les
    /// autres lignes sont gardées pour la boucle principale. `None` : fin de
    /// stdin.
    fn response_to(&mut self, id: &str) -> Option<Value> {
        loop {
            let line = self.lines.next()?.ok()?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v["type"] == "control_response" && v["response"]["request_id"] == id {
                out(&v);
                return Some(v["response"].clone());
            }
            self.held.push_back(line);
        }
    }
}

/// `control_request` `mcp_message` du CLI vers l'app.
fn send_mcp(message: Value) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    out(&json!({"type": "control_request", "request_id": id,
        "request": {"subtype": "mcp_message", "server_name": "orchestrator", "message": message}}));
    id
}

/// `mcp_message` puis attente de sa réponse : `mcp_response` de l'app.
fn call_mcp(input: &mut Input, message: Value) -> Value {
    let id = send_mcp(message);
    let r = input.response_to(&id).unwrap_or(Value::Null);
    r["response"]["mcp_response"].clone()
}

/// Poignée de main (`t20` l. 6 à 17), avant la réponse à `initialize`.
fn mcp_handshake(input: &mut Input, o: &Opts) {
    let init = call_mcp(
        input,
        json!({"method": "initialize", "params": {"protocolVersion": "2025-11-25",
            "capabilities": {}, "clientInfo": {"name": "claude-code", "version": o.version}},
            "jsonrpc": "2.0", "id": 0}),
    );
    call_mcp(
        input,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    );
    let list = call_mcp(
        input,
        json!({"method": "tools/list", "jsonrpc": "2.0", "id": 1}),
    );
    let tools = list["result"]["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    let always = !tools.is_empty()
        && tools
            .iter()
            .all(|t| t["_meta"]["anthropic/alwaysLoad"] == true);
    err_line(&format!(
        "FAKE_MCP server={} tools={} alwaysLoad={always}",
        init["result"]["serverInfo"]["name"].as_str().unwrap_or("?"),
        names.join(",")
    ));
    MCP_READY.store(true, std::sync::atomic::Ordering::SeqCst);
}

fn assistant_tool_use(n: &str, parent: Option<&str>, id: &str, name: &str, input: Value) -> Value {
    json!({"type": "assistant", "message": {"model": "claude-haiku-5", "id": format!("msg_fake_{n}"),
        "type": "message", "role": "assistant",
        "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]},
        "session_id": SESSION_ID, "parent_tool_use_id": parent,
        "uuid": uuid::Uuid::new_v4().to_string()})
}

fn tool_result(parent: Option<&str>, tool_use_id: &str, text: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": [
        {"tool_use_id": tool_use_id, "type": "tool_result", "content": [{"type": "text", "text": text}]}]},
        "session_id": SESSION_ID, "parent_tool_use_id": parent,
        "uuid": uuid::Uuid::new_v4().to_string()})
}

fn assistant_text(n: &str, text: &str) -> Value {
    json!({"type": "assistant", "message": {"model": "claude-haiku-5", "id": format!("msg_fake_{n}"),
        "type": "message", "role": "assistant", "content": [{"type": "text", "text": text}]},
        "session_id": SESSION_ID, "parent_tool_use_id": null,
        "uuid": uuid::Uuid::new_v4().to_string()})
}

fn tool_call(rpc: u64, tool: &str, args: Value, tool_use_id: &str) -> Value {
    json!({"method": "tools/call", "params": {"name": tool, "arguments": args,
        "_meta": {"claudecode/toolUseId": tool_use_id, "progressToken": rpc}},
        "jsonrpc": "2.0", "id": rpc})
}

fn text_of(mcp: &Value) -> String {
    mcp["result"]["content"][0]["text"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| mcp.to_string())
}

/// `mcp:ouvrir` : le fil principal ouvre un formulaire puis appelle
/// `formulaire_attendre` (qui revient tout de suite).
fn mcp_open_turn(input: &mut Input, o: &Opts, n: u32, rpc: &mut u64, echo: &Value) {
    out(&system_init(o));
    out(echo);
    let args = json!({"titre": "Essai", "questions": [{"id": "q1", "titre": "Style", "options": [
        {"cle": "A", "titre": "Option A", "visuel": "<b>A</b>"},
        {"cle": "B", "titre": "Option B", "visuel": "<i>B</i>"}]}]});
    let open_id = format!("toolu_fake_open_{n}");
    out(&assistant_tool_use(
        &format!("{n}a"),
        None,
        &open_id,
        "mcp__orchestrator__formulaire_ouvrir",
        args.clone(),
    ));
    *rpc += 1;
    let r = call_mcp(input, tool_call(*rpc, "formulaire_ouvrir", args, &open_id));
    let opened = text_of(&r);
    out(&tool_result(None, &open_id, &opened));
    let form = opened.split_whitespace().nth(1).unwrap_or("f?").to_string();
    let wait_id = format!("toolu_fake_wait_{n}");
    out(&assistant_tool_use(
        &format!("{n}b"),
        None,
        &wait_id,
        "mcp__orchestrator__formulaire_attendre",
        json!({"id": form}),
    ));
    *rpc += 1;
    let r = call_mcp(
        input,
        tool_call(*rpc, "formulaire_attendre", json!({"id": form}), &wait_id),
    );
    let got = text_of(&r);
    out(&tool_result(None, &wait_id, &got));
    out(&assistant_text(
        &format!("{n}c"),
        &format!("{opened} | {got}"),
    ));
    out(&result("success", &got));
}

/// `mcp:agent <id>` : un sous-agent appelle `formulaire_attendre` et attend
/// la réponse ; `interrupt` ou `stop_task` pendant l'attente l'annulent
/// (`notifications/cancelled`, `t21` l. 124 et 189).
fn mcp_agent_turn(input: &mut Input, o: &Opts, n: u32, rpc: &mut u64, echo: &Value, form: &str) {
    out(&system_init(o));
    out(echo);
    let agent = format!("toolu_fake_agent_{n}");
    let task = format!("task_fake_{n}");
    out(&assistant_tool_use(
        &format!("{n}a"),
        None,
        &agent,
        "Agent",
        json!({"description": "Attente du formulaire", "subagent_type": "general-purpose",
               "run_in_background": false, "prompt": "attendre"}),
    ));
    out(
        &json!({"type": "system", "subtype": "task_started", "task_id": task, "tool_use_id": agent,
        "description": "Attente du formulaire", "subagent_type": "general-purpose",
        "is_backgrounded": false, "session_id": SESSION_ID, "uuid": uuid::Uuid::new_v4().to_string()}),
    );
    let wait_id = format!("toolu_fake_wait_{n}");
    out(&assistant_tool_use(
        &format!("{n}b"),
        Some(&agent),
        &wait_id,
        "mcp__orchestrator__formulaire_attendre",
        json!({"id": form}),
    ));
    *rpc += 1;
    let call_rpc = *rpc;
    let call = send_mcp(tool_call(
        call_rpc,
        "formulaire_attendre",
        json!({"id": form}),
        &wait_id,
    ));
    let notification = |status: &str| {
        json!({"type": "system", "subtype": "task_notification", "task_id": task,
               "tool_use_id": agent, "status": status, "summary": "Attente du formulaire",
               "session_id": SESSION_ID, "uuid": uuid::Uuid::new_v4().to_string()})
    };
    loop {
        let Some(line) = input.lines.next().and_then(Result::ok) else {
            return;
        };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v["type"] == "control_response" {
            out(&v);
            if v["response"]["request_id"] != call.as_str() {
                continue;
            }
            let got = text_of(&v["response"]["response"]["mcp_response"]);
            out(&tool_result(Some(&agent), &wait_id, &got));
            out(&notification("completed"));
            out(&tool_result(None, &agent, &got));
            out(&assistant_text(
                &format!("{n}c"),
                &format!("Réponse : {got}"),
            ));
            out(&result("success", &got));
            return;
        }
        let sub = v["request"]["subtype"].as_str().unwrap_or_default();
        if v["type"] != "control_request" || !matches!(sub, "interrupt" | "stop_task") {
            input.held.push_back(line);
            continue;
        }
        let id = v["request_id"].as_str().unwrap_or_default();
        out(&control_success(id, json!({})));
        let reason = if sub == "interrupt" {
            "AbortError: remote-cancel"
        } else {
            "AbortError: The operation was aborted."
        };
        // Pas de `control_cancel_request` pour le `tools/call` : l'app le
        // retire elle-même (`t21`).
        call_mcp(
            input,
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": {"requestId": call_rpc, "reason": reason}}),
        );
        if sub == "interrupt" {
            out(&result("error_during_execution", ""));
        } else {
            out(&notification("stopped"));
            out(&tool_result(
                None,
                &agent,
                "[Request interrupted by user for tool use]",
            ));
            out(&assistant_text(&format!("{n}c"), "Sous-agent arrêté."));
            out(&result("success", "Sous-agent arrêté."));
        }
        return;
    }
}

/// `system/hook_*` du hook `name` (forme des fixtures).
fn hook_line(subtype: &str, name: &str) -> Value {
    let mut v = json!({"type": "system", "subtype": subtype,
        "hook_id": "fake-hook-1", "hook_name": name, "hook_event": "SessionStart",
        "uuid": uuid::Uuid::new_v4().to_string(), "session_id": SESSION_ID});
    match subtype {
        "hook_progress" => v["stdout"] = json!("…"),
        "hook_response" => {
            v["output"] = json!("");
            v["exit_code"] = json!(0);
            v["outcome"] = json!("success");
        }
        _ => {}
    }
    v
}

/// Hooks `SessionStart` avant la réponse à `initialize` : `slow-hooks`
/// (puis réponse), `hook-hang` (muet ensuite : faux), `chatty` (sans fin).
/// Vrai si la réponse doit suivre.
fn init_hooks(o: &Opts) -> bool {
    let gap = Duration::from_millis(o.hook_gap_ms.max(1));
    match o.mode.as_str() {
        "slow-hooks" => {
            out(&hook_line("hook_started", "SessionStart:startup"));
            let end = std::time::Instant::now() + Duration::from_millis(o.init_delay_ms);
            while std::time::Instant::now() < end {
                sleep(gap);
                out(&hook_line("hook_progress", "SessionStart:startup"));
            }
            out(&hook_line("hook_response", "SessionStart:startup"));
            true
        }
        "hook-hang" => {
            out(&hook_line("hook_started", "SessionStart:resume"));
            false
        }
        "chatty" => {
            out(&hook_line("hook_started", "SessionStart:startup"));
            // Jusqu'au tuyau cassé (`out_bytes` sort) ou à la mort du Job.
            loop {
                sleep(gap);
                out(&hook_line("hook_progress", "SessionStart:startup"));
            }
        }
        _ => true,
    }
}

fn spawn_grandchild() {
    let exe = std::env::current_exe().expect("current_exe");
    // stdout et stderr hérités : le petit-enfant garde les deux tuyaux ouverts.
    let child = Command::new(exe)
        .args(["--fake-mode", "sleeper"])
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("petit-enfant");
    err_line(&format!("GRANDCHILD_PID {}", child.id()));
    std::mem::forget(child);
}

/// Ferme le handle de stdin : l'écrivain du superviseur verra un tuyau cassé.
fn close_stdin() {
    #[cfg(windows)]
    {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        let h = io::stdin().as_raw_handle();
        // SAFETY : stdin n'est plus lu après cet appel ; le `File` prend le
        // handle et le ferme à sa destruction.
        drop(unsafe { std::fs::File::from_raw_handle(h) });
    }
}

fn main() {
    let o = parse_opts();
    match o.mode.as_str() {
        "sleeper" => {
            sleep(Duration::from_secs(60));
            return;
        }
        "die-immediately" => {
            err_line("fake_claude: erreur fatale au démarrage");
            std::process::exit(o.exit_code);
        }
        "orphan-stdout" => spawn_grandchild(),
        _ => {}
    }
    if o.report_env {
        match std::env::var("CLAUDE_CODE_ARTIFACT") {
            Ok(v) => err_line(&format!("FAKE_ENV CLAUDE_CODE_ARTIFACT={v}")),
            Err(_) => err_line("FAKE_ENV CLAUDE_CODE_ARTIFACT absent"),
        }
    }
    for i in 0..o.stderr_lines {
        err_line(&format!(
            "fake_claude: ligne de stderr {i} ................................................"
        ));
    }

    let mut input = Input {
        lines: io::stdin().lock().lines(),
        held: VecDeque::new(),
    };
    let mut turns = 0u32;
    let mut rpc = 1u64;
    while let Some(line) = input.next() {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            err_line(&format!("fake_claude: ligne illisible sur stdin : {line}"));
            continue;
        };
        match v["type"].as_str() {
            Some("control_request") => {
                let id = v["request_id"].as_str().unwrap_or_default().to_string();
                match v["request"]["subtype"].as_str() {
                    Some("initialize") => {
                        if o.mode == "no-init" || !init_hooks(&o) {
                            continue;
                        }
                        if o.mcp {
                            let declared = v["request"]["sdkMcpServers"]
                                .as_array()
                                .is_some_and(|a| a.iter().any(|x| x == "orchestrator"));
                            if declared {
                                mcp_handshake(&mut input, &o);
                            } else {
                                err_line("FAKE_MCP none");
                            }
                        }
                        out(&initialize_response(&id, &o));
                        if o.mode == "close-stdin" {
                            close_stdin();
                            sleep(Duration::from_secs(60));
                            return;
                        }
                        if o.unknown {
                            emit_unknown();
                        }
                        if o.bad_json {
                            out_bytes(b"{ceci n'est pas du JSON\n");
                        }
                        if o.huge_line > 0 {
                            let pad = "x".repeat(o.huge_line);
                            out(&json!({"type": "mystery_huge", "pad": pad}));
                        }
                    }
                    Some("interrupt") => {
                        out(&json!({"type": "control_response", "response": {
                            "subtype": "success", "request_id": id, "response": {}}}));
                        if !o.interrupt_no_result {
                            out(&result("error_during_execution", ""));
                        }
                    }
                    Some("set_model") => {
                        let m = v["request"]["model"].as_str().unwrap_or("haiku");
                        out(&json!({"type": "control_response", "response": {
                            "subtype": "success", "request_id": id,
                            "response": {"model": format!("claude-{m}")}}}));
                    }
                    Some("remote_control") => {
                        let connected = remote_control(&id, &v["request"], &o);
                        if connected {
                            if let Some(text) = o.remote_message.clone() {
                                turns += 1;
                                remote_turn(&o, turns, &text);
                            }
                        }
                    }
                    other => {
                        out(&json!({"type": "control_response", "response": {
                            "subtype": "error", "request_id": id,
                            "error": format!("sous-type non géré : {other:?}")}}));
                    }
                }
            }
            // J19 : écho des réponses de l'app (`--replay-user-messages`).
            Some("control_response") if o.mcp => out(&v),
            Some("user") => {
                turns += 1;
                // Écho (`--replay-user-messages`) : même `uuid` et
                // `command_lifecycle` si le message en porte un.
                let sent_uuid = v["uuid"].as_str().map(str::to_string);
                if let Some(u) = &sent_uuid {
                    out(&command_lifecycle(u, "queued"));
                    out(&command_lifecycle(u, "started"));
                }
                let echo_uuid = sent_uuid
                    .clone()
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let echo = user_echo(&v["message"]["content"], &echo_uuid, false);
                let text = v["message"]["content"].as_str().unwrap_or_default();
                match o.mode.as_str() {
                    _ if o.mcp && text == "mcp:ouvrir" => {
                        mcp_open_turn(&mut input, &o, turns, &mut rpc, &echo);
                        if let Some(u) = &sent_uuid {
                            out(&command_lifecycle(u, "completed"));
                        }
                    }
                    _ if o.mcp && text.starts_with("mcp:agent ") => {
                        let form = text.trim_start_matches("mcp:agent ").trim().to_string();
                        mcp_agent_turn(&mut input, &o, turns, &mut rpc, &echo, &form);
                        if let Some(u) = &sent_uuid {
                            out(&command_lifecycle(u, "completed"));
                        }
                    }
                    "die-mid-turn" | "orphan-stdout" => {
                        begin_turn(&o, "msg_fake_dying", Some(&echo));
                        out(&text_delta("Je commence…"));
                        err_line("fake_claude: plantage en plein tour");
                        std::process::exit(o.exit_code);
                    }
                    _ if o.interrupt_no_result => {
                        // Tour ouvert, jamais fini : sert au test d'interruption.
                        begin_turn(&o, "msg_fake_open", Some(&echo));
                        out(&text_delta("Un long tour…"));
                    }
                    _ => {
                        play_turn(&o, turns, Some(&echo));
                        if let Some(u) = &sent_uuid {
                            out(&command_lifecycle(u, "completed"));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if o.ignore_stdin_eof {
        sleep(Duration::from_secs(60));
    }
}
