//! Protocole de contrôle (spec 4.5 et 4.7bis) : requêtes et réponses dans les
//! deux sens.
//!
//! - CLI vers app : [`InControlRequest`] (`can_use_tool`, …), à quoi l'app
//!   répond par [`ControlResponseBody`] ;
//! - app vers CLI : [`OutControlRequest`] (`initialize`, `interrupt`,
//!   `set_model`, …), à quoi le CLI répond par [`InControlResponse`].
//!
//! Types : `SDKControlRequest`, `SDKControlResponse`, `ControlResponse`,
//! `ControlErrorResponse`, `PermissionResult` de `sdk.d.ts`. La corrélation des
//! `request_id` (table des requêtes en attente, délais) reste dans le
//! superviseur (`process::supervisor`, jalon J6).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::lenient::{from_value, opt, raw, str_field, strings, vec_or_default};

/// Requêtes que le CLI peut nous adresser d'après `sdk.d.ts` (hors
/// `can_use_tool` et `mcp_message`, décodées) ; reconnues, elles reçoivent
/// une réponse d'erreur (« non gérée »).
pub const KNOWN_CLI_REQUEST_SUBTYPES: &[&str] = &[
    "can_use_tool",
    "hook_callback",
    "mcp_message",
    "elicitation",
    "request_user_dialog",
];

// ---------------------------------------------------------------------------
// CLI -> app

/// `{"type":"control_request","request_id":…,"request":{"subtype":…}}` lu sur
/// stdout.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InControlRequest {
    pub request_id: Option<String>,
    pub request: InControlRequestBody,
}

impl InControlRequest {
    pub fn from_value(v: &Value) -> InControlRequest {
        InControlRequest {
            request_id: str_field(v, "request_id").map(str::to_string),
            request: InControlRequestBody::from_value(v.get("request")),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum InControlRequestBody {
    /// Permission d'outil, ou question `AskUserQuestion` (`t4`).
    CanUseTool(Box<CanUseTool>),
    /// J19 : message JSON-RPC pour un serveur MCP « sdk » de l'app (`t20`,
    /// spec 4.7ter).
    McpMessage(McpMessage),
    /// Toute autre requête : sous-type et corps bruts (`Null` si absent).
    Other { subtype: Option<String>, raw: Value },
}

impl Default for InControlRequestBody {
    fn default() -> Self {
        InControlRequestBody::Other {
            subtype: None,
            raw: Value::Null,
        }
    }
}

impl InControlRequestBody {
    pub fn from_value(req: Option<&Value>) -> InControlRequestBody {
        let raw = req.cloned().unwrap_or(Value::Null);
        match str_field(&raw, "subtype") {
            Some("can_use_tool") => InControlRequestBody::CanUseTool(Box::new(from_value(&raw))),
            Some("mcp_message") => InControlRequestBody::McpMessage(McpMessage {
                server_name: str_field(&raw, "server_name").map(str::to_string),
                message: raw.get("message").cloned().unwrap_or(Value::Null),
            }),
            sub => InControlRequestBody::Other {
                subtype: sub.map(str::to_string),
                raw,
            },
        }
    }

    /// Sous-type absent de [`KNOWN_CLI_REQUEST_SUBTYPES`].
    pub fn unknown_subtype(&self) -> Option<String> {
        match self {
            InControlRequestBody::Other { subtype, .. } => match subtype.as_deref() {
                Some(s) if KNOWN_CLI_REQUEST_SUBTYPES.contains(&s) => None,
                s => Some(s.unwrap_or("?").to_string()),
            },
            InControlRequestBody::CanUseTool(_) | InControlRequestBody::McpMessage(_) => None,
        }
    }
}

/// `mcp_message` (`SDKControlMcpMessageRequest`) : `{server_name, message}`,
/// `message` étant la requête ou notification JSON-RPC brute.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpMessage {
    pub server_name: Option<String>,
    pub message: Value,
}

/// `can_use_tool` (spec 4.5, `t4`, `t8`, `t9`, `t10`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct CanUseTool {
    #[serde(deserialize_with = "opt")]
    pub tool_name: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub display_name: Option<String>,
    /// Entrée de l'outil, brute (`null` conservé) : renvoyée telle quelle dans
    /// `updatedInput`.
    #[serde(deserialize_with = "raw")]
    pub input: Option<Value>,
    #[serde(deserialize_with = "opt")]
    pub tool_use_id: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub description: Option<String>,
    #[serde(deserialize_with = "raw")]
    pub permission_suggestions: Option<Value>,
    #[serde(deserialize_with = "opt")]
    pub blocked_path: Option<String>,
    #[serde(deserialize_with = "raw")]
    pub decision_reason: Option<Value>,
    #[serde(deserialize_with = "opt")]
    pub agent_id: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub requires_user_interaction: Option<bool>,
}

/// `{"type":"control_response","response":{…}}` lu sur stdout.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct InControlResponse {
    #[serde(deserialize_with = "super::lenient::obj")]
    pub response: Option<InControlResponseBody>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct InControlResponseBody {
    /// `success` ou `error`.
    #[serde(deserialize_with = "opt")]
    pub subtype: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub request_id: Option<String>,
    /// Charge utile d'un succès (forme propre à la requête).
    #[serde(deserialize_with = "raw")]
    pub response: Option<Value>,
    #[serde(deserialize_with = "opt")]
    pub error: Option<String>,
    #[serde(deserialize_with = "raw")]
    pub pending_permission_requests: Option<Value>,
}

impl InControlResponseBody {
    /// `Ok(response)` (`Null` si absent) pour `success`, `Err(error)` sinon.
    pub fn result(&self) -> Result<Value, String> {
        match self.subtype.as_deref() {
            Some("success") => Ok(self.response.clone().unwrap_or(Value::Null)),
            _ => Err(self
                .error
                .clone()
                .unwrap_or_else(|| "erreur inconnue".into())),
        }
    }
}

/// Réponse à `initialize` (`t11`, spec 4.7bis).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct InitializeResponse {
    #[serde(deserialize_with = "vec_or_default")]
    pub commands: Vec<SlashCommand>,
    #[serde(deserialize_with = "vec_or_default")]
    pub agents: Vec<AgentDefinition>,
    #[serde(deserialize_with = "vec_or_default")]
    pub models: Vec<ModelDefinition>,
    #[serde(deserialize_with = "opt")]
    pub claude_code_version: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub current_permission_mode: Option<String>,
    #[serde(deserialize_with = "strings")]
    pub capabilities: Vec<String>,
    #[serde(deserialize_with = "opt")]
    pub output_style: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub session_state: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub pid: Option<u64>,
    /// J18 : le pont Remote Control est utilisable (compte claude.ai, CLI
    /// assez récent). Absent : inconnu (`t11` : `true`).
    #[serde(deserialize_with = "opt")]
    pub remote_control_available: Option<bool>,
}

impl InitializeResponse {
    pub fn from_value(v: &Value) -> InitializeResponse {
        from_value(v)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SlashCommand {
    #[serde(deserialize_with = "opt")]
    pub name: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub description: Option<String>,
    /// Chaîne vide quand la commande n'a pas d'argument.
    #[serde(rename = "argumentHint", deserialize_with = "opt")]
    pub argument_hint: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct AgentDefinition {
    /// Brut, parfois entouré de U+00A0 (spec 4.8).
    #[serde(deserialize_with = "opt")]
    pub name: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub description: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ModelDefinition {
    #[serde(deserialize_with = "opt")]
    pub value: Option<String>,
    #[serde(rename = "resolvedModel", deserialize_with = "opt")]
    pub resolved_model: Option<String>,
    #[serde(rename = "displayName", deserialize_with = "opt")]
    pub display_name: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub description: Option<String>,
}

/// Réponse à `interrupt` (`t6`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct InterruptResponse {
    /// Messages encore en file ; un élément non textuel est gardé en JSON.
    #[serde(deserialize_with = "queued")]
    pub still_queued: Vec<String>,
}

fn queued<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(a) => a
            .into_iter()
            .map(|x| match x {
                Value::String(s) => s,
                other => other.to_string(),
            })
            .collect(),
        _ => Vec::new(),
    })
}

/// Réponse à `remote_control` (J18, plan essai 1) : `{session_url,
/// connect_url, environment_id, bridge_epoch, bridge_session_id}` à
/// l'activation, objet vide à la coupure.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct RemoteControlResponse {
    #[serde(deserialize_with = "opt")]
    pub session_url: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub connect_url: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub environment_id: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub bridge_session_id: Option<String>,
    #[serde(deserialize_with = "opt")]
    pub bridge_epoch: Option<u64>,
}

impl RemoteControlResponse {
    pub fn from_value(v: &Value) -> RemoteControlResponse {
        from_value(v)
    }
}

/// Réponse à `set_model` (`t5`) : modèle résolu.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SetModelResponse {
    #[serde(deserialize_with = "opt")]
    pub model: Option<String>,
}

// ---------------------------------------------------------------------------
// app -> CLI

/// Corps d'une requête de contrôle émise par l'app.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum OutControlRequest {
    Initialize {},
    Interrupt {
        #[serde(skip_serializing_if = "Option::is_none")]
        cancel_queued: Option<bool>,
    },
    SetModel {
        model: String,
    },
    SetPermissionMode {
        mode: String,
    },
    StopTask {
        task_id: String,
    },
    /// J18, non documentée (plan J18, essais 1 à 3). Activation :
    /// `keep_session_on_exit: true` toujours, `name` et `reattach_session_id`
    /// seulement s'ils sont donnés ; coupure : `{enabled: false}` seul.
    RemoteControl {
        enabled: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        keep_session_on_exit: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reattach_session_id: Option<String>,
    },
    /// J19 : message JSON-RPC de l'app vers le CLI pour l'un de nos serveurs
    /// MCP « sdk » (notification, `t20` essai `long_progress`).
    McpMessage {
        server_name: String,
        message: Value,
    },
    /// Sous-type quelconque avec ses champs (ordre conservé).
    #[serde(untagged)]
    Raw(Map<String, Value>),
}

impl OutControlRequest {
    /// Requête générique : `{"subtype":…, …extra}`.
    pub fn raw(subtype: &str, extra: Map<String, Value>) -> OutControlRequest {
        let mut m = Map::new();
        m.insert("subtype".into(), Value::String(subtype.into()));
        m.extend(extra);
        OutControlRequest::Raw(m)
    }

    /// `remote_control` (J18) depuis la requête de l'interface.
    pub fn remote_control(
        enabled: bool,
        name: Option<&str>,
        reattach_session_id: Option<&str>,
    ) -> OutControlRequest {
        if enabled {
            OutControlRequest::RemoteControl {
                enabled: true,
                name: name.map(str::to_string),
                keep_session_on_exit: Some(true),
                reattach_session_id: reattach_session_id.map(str::to_string),
            }
        } else {
            OutControlRequest::RemoteControl {
                enabled: false,
                name: None,
                keep_session_on_exit: None,
                reattach_session_id: None,
            }
        }
    }
}

/// Corps d'une réponse de l'app à une requête du CLI.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum ControlResponseBody {
    Success { request_id: String, response: Value },
    Error { request_id: String, error: String },
}

/// Décision sur un `can_use_tool` (`PermissionResult`, sdk.d.ts).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "behavior", rename_all = "snake_case")]
pub enum PermissionResult {
    Allow {
        #[serde(rename = "updatedInput")]
        updated_input: Value,
        #[serde(rename = "updatedPermissions", skip_serializing_if = "Option::is_none")]
        updated_permissions: Option<Value>,
    },
    Deny {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        interrupt: Option<bool>,
    },
}

/// `updatedInput` d'une réponse à `AskUserQuestion` (`t4`, `t10`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AskUserQuestionInput {
    /// Questions recopiées telles que reçues.
    pub questions: Value,
    /// Texte de la question -> label(s) choisi(s) ; `{}` pour « ignorer ».
    pub answers: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<String>,
    /// Texte de la question -> `{"unanswered": raison}` (`t10`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Map<String, Value>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn out_requests_serialize_like_the_driver() {
        let s = |r: &OutControlRequest| serde_json::to_string(r).unwrap();
        assert_eq!(
            s(&OutControlRequest::Initialize {}),
            r#"{"subtype":"initialize"}"#
        );
        assert_eq!(
            s(&OutControlRequest::Interrupt {
                cancel_queued: None
            }),
            r#"{"subtype":"interrupt"}"#
        );
        assert_eq!(
            s(&OutControlRequest::SetModel {
                model: "sonnet".into()
            }),
            r#"{"subtype":"set_model","model":"sonnet"}"#
        );
        let mut extra = Map::new();
        extra.insert("cancel_queued".into(), json!(true));
        assert_eq!(
            s(&OutControlRequest::raw("interrupt", extra)),
            r#"{"subtype":"interrupt","cancel_queued":true}"#
        );
    }

    #[test]
    fn remote_control_request_and_response() {
        let s = |r: &OutControlRequest| serde_json::to_string(r).unwrap();
        assert_eq!(
            s(&OutControlRequest::remote_control(
                true,
                Some("proj · titre"),
                Some("cse_1")
            )),
            r#"{"subtype":"remote_control","enabled":true,"name":"proj · titre","keep_session_on_exit":true,"reattach_session_id":"cse_1"}"#
        );
        assert_eq!(
            s(&OutControlRequest::remote_control(true, None, None)),
            r#"{"subtype":"remote_control","enabled":true,"keep_session_on_exit":true}"#
        );
        assert_eq!(
            s(&OutControlRequest::remote_control(
                false,
                Some("n"),
                Some("cse_1")
            )),
            r#"{"subtype":"remote_control","enabled":false}"#
        );
        let r = RemoteControlResponse::from_value(&json!({
            "session_url": "https://claude.ai/code/session_x",
            "connect_url": "https://claude.ai/code?environment=",
            "environment_id": "", "bridge_epoch": 1, "bridge_session_id": "cse_x"}));
        assert_eq!(r.bridge_session_id.as_deref(), Some("cse_x"));
        assert_eq!(r.bridge_epoch, Some(1));
        assert_eq!(r.environment_id.as_deref(), Some(""));
        assert_eq!(
            RemoteControlResponse::from_value(&Value::Null),
            RemoteControlResponse::default()
        );
        let i = InitializeResponse::from_value(&json!({"remote_control_available": true}));
        assert_eq!(i.remote_control_available, Some(true));
        assert_eq!(
            InitializeResponse::from_value(&json!({})).remote_control_available,
            None
        );
    }

    #[test]
    fn permission_results() {
        let allow = PermissionResult::Allow {
            updated_input: json!({"a": 1}),
            updated_permissions: None,
        };
        assert_eq!(
            serde_json::to_string(&allow).unwrap(),
            r#"{"behavior":"allow","updatedInput":{"a":1}}"#
        );
        let deny = PermissionResult::Deny {
            message: "non".into(),
            interrupt: None,
        };
        assert_eq!(
            serde_json::to_string(&deny).unwrap(),
            r#"{"behavior":"deny","message":"non"}"#
        );
    }

    #[test]
    fn in_requests_and_responses() {
        let r = InControlRequest::from_value(
            &json!({"type":"control_request","request_id":"x","request":{"subtype":"can_use_tool","tool_name":"Bash","input":null}}),
        );
        let InControlRequestBody::CanUseTool(c) = &r.request else {
            panic!()
        };
        assert_eq!(c.input, Some(Value::Null), "input nul conservé");
        let r = InControlRequest::from_value(&json!({"type":"control_request"}));
        assert_eq!(r.request_id, None);
        assert_eq!(r.request, InControlRequestBody::default());
        assert_eq!(r.request.unknown_subtype().as_deref(), Some("?"));

        let ok: InControlResponse =
            from_value(&json!({"response":{"subtype":"success","request_id":"i"}}));
        assert_eq!(ok.response.unwrap().result(), Ok(Value::Null));
        let err: InControlResponse =
            from_value(&json!({"response":{"subtype":"error","error":"non"}}));
        assert_eq!(err.response.unwrap().result(), Err("non".into()));
    }

    #[test]
    fn mcp_message_is_decoded() {
        let r = InControlRequest::from_value(&json!({"type":"control_request","request_id":"c1",
            "request":{"subtype":"mcp_message","server_name":"orchestrator",
                       "message":{"method":"tools/list","jsonrpc":"2.0","id":1}}}));
        let InControlRequestBody::McpMessage(m) = &r.request else {
            panic!("{r:?}")
        };
        assert_eq!(m.server_name.as_deref(), Some("orchestrator"));
        assert_eq!(m.message["method"], "tools/list");
        assert_eq!(r.request.unknown_subtype(), None);
    }

    #[test]
    fn interrupt_and_set_model_responses() {
        let r: InterruptResponse = from_value(&json!({"still_queued": ["a", 3]}));
        assert_eq!(r.still_queued, vec!["a", "3"]);
        let m: SetModelResponse = from_value(&json!({"model": "claude-sonnet-5-5"}));
        assert_eq!(m.model.as_deref(), Some("claude-sonnet-5-5"));
    }
}
