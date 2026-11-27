//! Serveur MCP « sdk » de l'app sur le canal de contrôle (jalon J19, spec
//! décision 27 et section 4.7ter).
//!
//! L'app déclare le serveur `orchestrator` dans `initialize`
//! ([`initialize_extra`]) ; le CLI lui envoie chaque message JSON-RPC dans un
//! `control_request` `mcp_message` (`protocol::control::McpMessage`), et
//! l'app répond par `{"mcp_response": <message JSON-RPC>}`
//! (`outbound::mcp_response`). Ce module ne fait que le JSON-RPC : lecture
//! des requêtes, réponses, schémas des outils. Les formulaires eux-mêmes sont
//! dans `state::forms`, le routage dans le réducteur.
//!
//! Faits d'essai (`t20`, `t21`) : la poignée de main (`initialize`,
//! `notifications/initialized`, `tools/list`) précède la réponse du CLI à
//! l'`initialize` de l'app ; une notification (sans `id`) reçoit quand même
//! une réponse, `{"jsonrpc":"2.0","result":{},"id":0}` ; `tools/call` porte
//! `_meta["claudecode/toolUseId"]` (id du `tool_use`) et `progressToken` ;
//! `notifications/cancelled` (`requestId` = id JSON-RPC de l'appel) arrive
//! sur `stop_task` et `interrupt`.

use serde_json::{json, Map, Value};

/// Nom du serveur dans `sdkMcpServers` (outils `mcp__orchestrator__…`).
pub const SERVER_NAME: &str = "orchestrator";
/// Préfixe des noms d'outils vus dans les `tool_use` du CLI.
pub const TOOL_PREFIX: &str = "mcp__orchestrator__";
pub const TOOL_OPEN: &str = "formulaire_ouvrir";
pub const TOOL_MODIFY: &str = "formulaire_modifier";
pub const TOOL_WAIT: &str = "formulaire_attendre";
/// Limite ferme d'un appel, déclarée dans `sdkMcpServerConfigs` : 24 h
/// (proposition retenue à l'étape 0 ; un appel a attendu 12 min sans
/// expirer ni passer en arrière-plan).
pub const CALL_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;
/// Version de protocole MCP proposée quand celle du client est inconnue.
pub const LATEST_PROTOCOL: &str = "2025-11-25";
const KNOWN_PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;

/// `instructions` du serveur : elles atteignent le modèle (`t20`). Courtes :
/// les règles de rédaction sont dans le skill (décision 27, choix 7).
pub const INSTRUCTIONS: &str = "Formulaires dynamiques de l'app Orchestrator : une question à la \
fois, 2 à 4 options illustrées (HTML), réponses de l'utilisateur au format du skill \
formulaire-dynamique ([CHOIX] id : … ·m:<mid>). Règles de rédaction : skill formulaire-dynamique.";

/// Champs ajoutés à la requête `initialize` de l'app : déclaration du serveur
/// (toutes les sessions sauf celle d'amélioration, décision 27, choix 9).
pub fn initialize_extra() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("sdkMcpServers".into(), json!([SERVER_NAME]));
    m.insert(
        "sdkMcpServerConfigs".into(),
        json!({ SERVER_NAME: { "timeout": CALL_TIMEOUT_MS } }),
    );
    m
}

/// Requête ou notification JSON-RPC reçue.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcRequest {
    /// Absent pour une notification. Nombre ou chaîne, renvoyé tel quel.
    pub id: Option<Value>,
    pub method: String,
    pub params: Value,
}

impl RpcRequest {
    pub fn from_value(v: &Value) -> RpcRequest {
        RpcRequest {
            id: v.get("id").filter(|x| !x.is_null()).cloned(),
            method: v
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            params: v.get("params").cloned().unwrap_or(Value::Null),
        }
    }

    pub fn is_notification(&self) -> bool {
        self.id.is_none()
    }
}

/// Paramètres d'un `tools/call`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub name: String,
    pub arguments: Value,
    /// `_meta["claudecode/toolUseId"]` : id du `tool_use` de l'assistant.
    pub tool_use_id: Option<String>,
    pub progress_token: Option<Value>,
}

impl ToolCall {
    pub fn from_params(p: &Value) -> ToolCall {
        let meta = p.get("_meta");
        ToolCall {
            name: p
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            arguments: p.get("arguments").cloned().unwrap_or_else(|| json!({})),
            tool_use_id: meta
                .and_then(|m| m.get("claudecode/toolUseId"))
                .and_then(Value::as_str)
                .map(str::to_string),
            progress_token: meta.and_then(|m| m.get("progressToken")).cloned(),
        }
    }
}

/// `requestId` d'une `notifications/cancelled`.
pub fn cancelled_request_id(params: &Value) -> Option<Value> {
    params.get("requestId").filter(|x| !x.is_null()).cloned()
}

/// Réponse de succès.
pub fn rpc_result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// Réponse d'erreur JSON-RPC.
pub fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// Réponse à une notification : le CLI attend une `control_response` pour
/// chaque `mcp_message`, même sans `id` (forme du SDK, `t20` l. 12).
pub fn notification_ack() -> Value {
    json!({"jsonrpc": "2.0", "result": {}, "id": 0})
}

/// Notification de l'app vers le CLI (`notifications/progress`, …), à
/// envoyer dans un `control_request` `mcp_message` (`outbound::mcp_message`).
pub fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

/// Résultat d'outil textuel ; `is_error` : erreur d'outil (vue par le
/// modèle), pas erreur de protocole.
pub fn tool_text(text: &str, is_error: bool) -> Value {
    let mut r = json!({"content": [{"type": "text", "text": text}]});
    if is_error {
        r["isError"] = json!(true);
    }
    r
}

/// Résultat de `initialize` : la version demandée si elle est connue.
pub fn initialize_result(requested: Option<&str>) -> Value {
    let version = requested
        .filter(|v| KNOWN_PROTOCOLS.contains(v))
        .unwrap_or(LATEST_PROTOCOL);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
        "instructions": INSTRUCTIONS,
    })
}

fn question_schema() -> Value {
    let option = json!({
        "type": "object",
        "properties": {
            "cle": {"type": "string", "description": "A, B, C ou D"},
            "titre": {"type": "string"},
            "points": {"type": "array", "items": {"type": "string"}},
            "visuel": {"type": "string", "description": "HTML rendu en grand"},
            "anime": {"type": "boolean"}
        },
        "required": ["cle", "titre"]
    });
    json!({
        "type": "object",
        "properties": {
            "id": {"type": "string"},
            "titre": {"type": "string"},
            "contexte": {"type": "string"},
            "type": {"type": "string", "enum": ["unique", "multiple", "classement", "echelle"]},
            "options": {"type": "array", "items": option, "maxItems": crate::state::forms::MAX_OPTIONS},
            "si": {"type": "object", "properties": {
                "q": {"type": "string"},
                "cle": {"anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]},
                "min": {"type": "number"}, "max": {"type": "number"}
            }, "required": ["q"]},
            "version": {"type": "integer", "minimum": 1},
            "visuel": {"type": "string"},
            "echelle": {"type": "object", "properties": {
                "min": {"type": "number"}, "max": {"type": "number"}, "pas": {"type": "number"},
                "defaut": {"type": "number"}, "unite": {"type": "string"},
                "libelles": {"type": "object", "properties": {
                    "min": {"type": "string"}, "max": {"type": "string"}}}
            }, "required": ["min", "max"]},
            "min": {"type": "integer", "minimum": 0},
            "max": {"type": "integer", "minimum": 1},
            "ordre": {"type": "number"}
        },
        "required": ["id", "titre"]
    })
}

fn tool(name: &str, description: &str, schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema,
        // Sinon outils différés derrière ToolSearch (`t20`, capture `handshake`).
        "_meta": {"anthropic/alwaysLoad": true},
    })
}

/// Résultat de `tools/list` : trois outils, descriptions courtes (décision
/// 27, choix 7), chacun `alwaysLoad`.
pub fn tools_list() -> Value {
    let q = question_schema();
    let max_q = crate::state::forms::MAX_QUESTIONS;
    json!({"tools": [
        tool(TOOL_OPEN,
            "Ouvre un formulaire dynamique dans la conversation de l'app (non bloquant) et renvoie son id. \
             Une question à la fois, 2 à 4 options illustrées : voir le skill formulaire-dynamique.",
            json!({"type": "object", "properties": {
                "titre": {"type": "string"},
                "questions": {"type": "array", "items": q.clone(), "maxItems": max_q}
            }, "required": ["titre"]})),
        tool(TOOL_MODIFY,
            "Modifie un formulaire ouvert : questions ajoutées ou remplacées entières (même id ; \
             incrémenter version si une réponse existait), questions retirées, accusés de lecture des messages (mid), notes.",
            json!({"type": "object", "properties": {
                "id": {"type": "string"},
                "titre": {"type": "string"},
                "questions": {"type": "array", "items": q, "maxItems": max_q},
                "supprimer": {"type": "array", "items": {"type": "string"}},
                "accuses": {"type": "array", "items": {"type": "object", "properties": {
                    "mid": {"type": "string"}, "texte": {"type": "string"}}, "required": ["mid"]}},
                "notes": {"type": "array", "items": {"type": "object", "properties": {
                    "q": {"type": "string"}, "texte": {"type": "string"}}, "required": ["texte"]}}
            }, "required": ["id"]})),
        tool(TOOL_WAIT,
            "Rend les réponses de l'utilisateur arrivées depuis le dernier appel. Un sous-agent attend la \
             prochaine réponse ; le fil principal reçoit aussitôt ce qui est arrivé (la suite viendra en message utilisateur).",
            json!({"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]})),
    ]})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_and_notifications() {
        let r = RpcRequest::from_value(&json!({"method":"tools/list","jsonrpc":"2.0","id":1}));
        assert_eq!(r.id, Some(json!(1)));
        assert_eq!(r.method, "tools/list");
        let n =
            RpcRequest::from_value(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        assert!(n.is_notification());
        assert_eq!(
            serde_json::to_string(&notification_ack()).unwrap(),
            r#"{"jsonrpc":"2.0","result":{},"id":0}"#,
            "forme du pilote (t20 l. 12)"
        );
    }

    #[test]
    fn tool_call_meta_like_t20() {
        let c = ToolCall::from_params(
            &json!({"name":"formulaire_attendre","arguments":{"id":"f1"},
            "_meta":{"claudecode/toolUseId":"toolu_x","progressToken":3}}),
        );
        assert_eq!(c.name, TOOL_WAIT);
        assert_eq!(c.arguments, json!({"id":"f1"}));
        assert_eq!(c.tool_use_id.as_deref(), Some("toolu_x"));
        assert_eq!(c.progress_token, Some(json!(3)));
        assert_eq!(
            cancelled_request_id(&json!({"requestId":4,"reason":"AbortError: remote-cancel"})),
            Some(json!(4))
        );
    }

    #[test]
    fn initialize_and_tools() {
        let i = initialize_result(Some("2025-11-25"));
        assert_eq!(i["protocolVersion"], "2025-11-25");
        assert_eq!(i["capabilities"], json!({"tools": {}}));
        assert_eq!(i["serverInfo"]["name"], SERVER_NAME);
        assert!(INSTRUCTIONS.len() < 400, "instructions courtes");
        assert_eq!(
            initialize_result(Some("1999-01-01"))["protocolVersion"],
            LATEST_PROTOCOL
        );
        let tools = tools_list();
        let tools = tools["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, [TOOL_OPEN, TOOL_MODIFY, TOOL_WAIT]);
        for t in tools {
            assert_eq!(t["_meta"]["anthropic/alwaysLoad"], true);
            assert_eq!(t["inputSchema"]["type"], "object");
            assert!(t["description"].as_str().unwrap().len() < 300);
        }
        let extra = Value::Object(initialize_extra());
        assert_eq!(
            serde_json::to_string(&extra).unwrap(),
            r#"{"sdkMcpServers":["orchestrator"],"sdkMcpServerConfigs":{"orchestrator":{"timeout":86400000}}}"#
        );
    }

    #[test]
    fn results_and_errors() {
        assert_eq!(
            rpc_result(&json!(2), tool_text("ok", false)),
            json!({"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"ok"}]}})
        );
        assert_eq!(tool_text("non", true)["isError"], true);
        assert_eq!(
            rpc_error(&json!("a"), METHOD_NOT_FOUND, "Method not found")["error"]["code"],
            -32601
        );
    }
}
