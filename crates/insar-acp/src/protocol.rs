//! ACP v1 NDJSON JSON-RPC 2.0 wire types (no `f64` in tagged enums; safe under
//! `serde_json/arbitrary_precision`).

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::{AcpError, AcpResult};

pub const JSON_RPC_VERSION: &str = "2.0";
pub const ACP_PROTOCOL_VERSION: u32 = 1;
pub const JSON_RPC_INVALID_REQUEST: i32 = -32600;
pub const JSON_RPC_METHOD_NOT_FOUND: i32 = -32601;
pub const ACP_ERROR_AUTH_REQUIRED: i32 = -32000;

pub(crate) fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    let opt = Option::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JsonRpcId {
    Number(i64),
    String(String),
}

impl JsonRpcId {
    pub fn validate(&self) -> AcpResult<()> {
        if let Self::String(s) = self {
            let bad = s.is_empty()
                || s.len() > 128
                || s.chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'));
            if bad {
                return Err(AcpError::Protocol("invalid JSON-RPC string id".into()));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcMessage {
    pub jsonrpc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<JsonRpcId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcMessage {
    pub fn request(id: JsonRpcId, method: &str, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JSON_RPC_VERSION.into(),
            id: Some(id),
            method: Some(method.into()),
            params,
            result: None,
            error: None,
        }
    }

    pub fn notification(method: &str, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JSON_RPC_VERSION.into(),
            id: None,
            method: Some(method.into()),
            params,
            result: None,
            error: None,
        }
    }

    pub fn response_ok(id: JsonRpcId, result: Value) -> Self {
        Self {
            jsonrpc: JSON_RPC_VERSION.into(),
            id: Some(id),
            method: None,
            params: None,
            result: Some(result),
            error: None,
        }
    }

    pub fn response_err(id: Option<JsonRpcId>, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: JSON_RPC_VERSION.into(),
            id,
            method: None,
            params: None,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsCapabilities {
    #[serde(default)]
    pub read_text_file: bool,
    #[serde(default)]
    pub write_text_file: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCapabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fs: Option<FsCapabilities>,
    #[serde(default)]
    pub terminal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeRequest {
    pub protocol_version: u32,
    pub client_capabilities: ClientCapabilities,
    pub client_info: PeerInfo,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCapabilities {
    #[serde(default)]
    pub http: bool,
    #[serde(default)]
    pub sse: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    #[serde(default)]
    pub load_session: bool,
    #[serde(default)]
    pub mcp_capabilities: McpCapabilities,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResponse {
    pub protocol_version: u32,
    #[serde(default)]
    pub agent_capabilities: AgentCapabilities,
    pub agent_info: Option<PeerInfo>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub auth_methods: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameValue {
    pub name: String,
    pub value: String,
}

/// ACP v1 `McpServer`: `Stdio` is untagged on the wire (no `"type"` field),
/// whereas `Http` carries `"type": "http"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServerConfig {
    Stdio {
        name: String,
        command: String,
        args: Vec<String>,
        env: Vec<NameValue>,
    },
    Http {
        name: String,
        url: String,
        headers: Vec<NameValue>,
    },
}

#[derive(Serialize)]
struct McpServerStdioWire<'a> {
    name: &'a str,
    command: &'a str,
    args: &'a [String],
    env: &'a [NameValue],
}

#[derive(Serialize)]
struct McpServerHttpWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'a str,
    url: &'a str,
    headers: &'a [NameValue],
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TaggedMcpServerWire {
    Http {
        name: String,
        url: String,
        #[serde(default, deserialize_with = "deserialize_null_default")]
        headers: Vec<NameValue>,
    },
}

#[derive(Deserialize)]
struct McpServerStdioOwned {
    name: String,
    command: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    args: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    env: Vec<NameValue>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum McpServerWireOwned {
    Tagged(TaggedMcpServerWire),
    Stdio(McpServerStdioOwned),
}

impl Serialize for McpServerConfig {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Stdio {
                name,
                command,
                args,
                env,
            } => McpServerStdioWire {
                name,
                command,
                args,
                env,
            }
            .serialize(serializer),
            Self::Http { name, url, headers } => McpServerHttpWire {
                kind: "http",
                name,
                url,
                headers,
            }
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for McpServerConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match McpServerWireOwned::deserialize(deserializer)? {
            McpServerWireOwned::Tagged(TaggedMcpServerWire::Http { name, url, headers }) => {
                Ok(Self::Http { name, url, headers })
            }
            McpServerWireOwned::Stdio(s) => Ok(Self::Stdio {
                name: s.name,
                command: s.command,
                args: s.args,
                env: s.env,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNewRequest {
    pub cwd: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub mcp_servers: Vec<McpServerConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpModelInfo {
    #[serde(alias = "id")]
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionModelState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub available_models: Vec<AcpModelInfo>,
}

impl SessionModelState {
    pub fn is_empty(&self) -> bool {
        self.current_model_id.is_none() && self.available_models.is_empty()
    }
}

fn normalize_model_state(
    nested: Option<&SessionModelState>,
    flat_current: Option<&str>,
    flat_available: &[AcpModelInfo],
) -> Option<SessionModelState> {
    let mut state = nested.cloned().unwrap_or_default();
    if state.current_model_id.is_none() {
        if let Some(id) = flat_current {
            if !id.trim().is_empty() {
                state.current_model_id = Some(id.to_owned());
            }
        }
    }
    if state.available_models.is_empty() && !flat_available.is_empty() {
        state.available_models = flat_available.to_vec();
    }
    (!state.is_empty()).then_some(state)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNewResponse {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<SessionModelState>,
    #[serde(
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub available_models: Vec<AcpModelInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model_id: Option<String>,
}

impl SessionNewResponse {
    pub fn normalized_models(&self) -> Option<SessionModelState> {
        normalize_model_state(
            self.models.as_ref(),
            self.current_model_id.as_deref(),
            &self.available_models,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionLoadRequest {
    pub session_id: String,
    pub cwd: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub mcp_servers: Vec<McpServerConfig>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionLoadResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<SessionModelState>,
    #[serde(
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub available_models: Vec<AcpModelInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model_id: Option<String>,
}

impl SessionLoadResponse {
    pub fn normalized_models(&self) -> Option<SessionModelState> {
        normalize_model_state(
            self.models.as_ref(),
            self.current_model_id.as_deref(),
            &self.available_models,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSetModelRequest {
    pub session_id: String,
    pub model_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSetModelResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<SessionModelState>,
    #[serde(
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub available_models: Vec<AcpModelInfo>,
}

impl SessionSetModelResponse {
    pub fn normalized_models(&self) -> Option<SessionModelState> {
        normalize_model_state(
            self.models.as_ref(),
            self.current_model_id.as_deref(),
            &self.available_models,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionOption {
    #[serde(alias = "optionId", alias = "value", default)]
    pub id: String,
    #[serde(alias = "name", alias = "text", default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionItem {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(alias = "prompt", alias = "text", default)]
    pub question: String,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default = "default_true")]
    pub allow_free_text: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub options: Vec<QuestionOption>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionRequestParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(alias = "question", alias = "message", default)]
    pub prompt: String,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default = "default_true")]
    pub allow_free_text: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub options: Vec<QuestionOption>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub questions: Vec<QuestionItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionAnswerItem {
    #[serde(default)]
    pub question_id: String,
    #[serde(default)]
    pub selected_option_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_text: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionResponse {
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub selected_option_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_text: Option<String>,
    #[serde(default)]
    pub answers: Vec<QuestionAnswerItem>,
}

impl QuestionResponse {
    pub fn cancelled() -> Self {
        Self {
            cancelled: true,
            ..Default::default()
        }
    }
}

/// Returns `true` when an inbound JSON-RPC request method represents a
/// structured user question (`ask_user` / `request_user_input`).
pub fn is_question_request_method(method: &str) -> bool {
    matches!(
        method,
        "session/ask_user" | "session/request_user_input" | "ask_user" | "ask_user_question"
    )
}

fn validate_question_options(
    options: &[QuestionOption],
    allow_free_text: bool,
) -> Result<(), String> {
    if !allow_free_text && options.is_empty() {
        return Err("question has no selectable options and free text is disabled".to_owned());
    }
    let mut seen_ids = std::collections::HashSet::new();
    for opt in options {
        let id = opt.id.trim();
        let label = opt.label.trim();
        if id.is_empty() {
            return Err("question option id must not be empty".to_owned());
        }
        if label.is_empty() {
            return Err(format!("question option '{id}' label must not be empty"));
        }
        if !seen_ids.insert(id) {
            return Err(format!("duplicate question option id '{id}'"));
        }
    }
    Ok(())
}

impl QuestionRequestParams {
    /// Validates structural soundness and answerability of an inbound question payload.
    pub fn validate(&self) -> Result<(), String> {
        if self.prompt.trim().is_empty() && self.questions.is_empty() {
            return Err("question payload requires non-empty prompt or questions".to_owned());
        }
        if self.questions.is_empty() {
            validate_question_options(&self.options, self.allow_free_text)?;
        } else {
            let mut seen_q = std::collections::HashSet::new();
            for item in &self.questions {
                let qid = item.id.trim();
                if qid.is_empty() {
                    return Err("question item id must not be empty".to_owned());
                }
                if !seen_q.insert(qid) {
                    return Err(format!("duplicate question item id '{qid}'"));
                }
                if item.question.trim().is_empty() {
                    return Err(format!("question item '{qid}' text must not be empty"));
                }
                validate_question_options(&item.options, item.allow_free_text)?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
    },
    Audio {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
    ResourceLink {
        uri: String,
        name: String,
        #[serde(rename = "mimeType", default, skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    Resource {
        resource: Value,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPromptRequest {
    pub session_id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub prompt: Vec<ContentBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPromptResponse {
    pub stop_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCancelNotification {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEntry {
    pub content: String,
    pub priority: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallLocation {
    pub path: String,
    pub line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolCallContent {
    Content {
        content: ContentBlock,
    },
    Diff {
        path: String,
        #[serde(rename = "oldText", default, skip_serializing_if = "Option::is_none")]
        old_text: Option<String>,
        #[serde(rename = "newText")]
        new_text: String,
    },
    Terminal {
        #[serde(rename = "terminalId")]
        terminal_id: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallInfo {
    pub tool_call_id: String,
    pub title: Option<String>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub raw_input: Option<Value>,
    pub raw_output: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub content: Vec<ToolCallContent>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub locations: Vec<ToolCallLocation>,
    #[serde(rename = "_meta")]
    pub meta: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableCommand {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub enum SessionUpdate {
    AgentThoughtChunk {
        content: ContentBlock,
    },
    AgentMessageChunk {
        content: ContentBlock,
    },
    Plan {
        #[serde(default, deserialize_with = "deserialize_null_default")]
        entries: Vec<PlanEntry>,
    },
    ToolCall(ToolCallInfo),
    ToolCallUpdate(ToolCallInfo),
    AvailableCommandsUpdate {
        #[serde(
            rename = "availableCommands",
            default,
            deserialize_with = "deserialize_null_default"
        )]
        available_commands: Vec<AvailableCommand>,
    },
    #[serde(
        rename = "current_model_update",
        alias = "models_update",
        alias = "model_update"
    )]
    CurrentModelUpdate {
        #[serde(
            rename = "currentModelId",
            alias = "modelId",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        current_model_id: Option<String>,
        #[serde(
            rename = "availableModels",
            default,
            deserialize_with = "deserialize_null_default"
        )]
        available_models: Vec<AcpModelInfo>,
    },
    #[serde(rename = "ask_user", alias = "user_question", alias = "question")]
    Question(QuestionRequestParams),
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUpdateNotification {
    pub session_id: String,
    pub update: SessionUpdate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl PermissionOptionKind {
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::AllowOnce => "allow_once",
            Self::AllowAlways => "allow_always",
            Self::RejectOnce => "reject_once",
            Self::RejectAlways => "reject_always",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: PermissionOptionKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPermissionParams {
    pub session_id: String,
    pub tool_call: ToolCallInfo,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub options: Vec<PermissionOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PermissionOutcome {
    Selected {
        #[serde(rename = "optionId")]
        option_id: String,
    },
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestPermissionResponse {
    pub outcome: PermissionOutcome,
}

impl RequestPermissionResponse {
    pub fn selected(option_id: impl Into<String>) -> Self {
        Self {
            outcome: PermissionOutcome::Selected {
                option_id: option_id.into(),
            },
        }
    }
    pub fn cancelled() -> Self {
        Self {
            outcome: PermissionOutcome::Cancelled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_server_stdio_is_untagged_and_http_is_tagged() {
        let stdio = McpServerConfig::Stdio {
            name: "local".into(),
            command: "/usr/bin/true".into(),
            args: vec!["--flag".into()],
            env: vec![NameValue {
                name: "K".into(),
                value: "V".into(),
            }],
        };
        let stdio_val = serde_json::to_value(&stdio).expect("serialize stdio");
        let stdio_obj = stdio_val.as_object().expect("stdio object");
        assert!(!stdio_obj.contains_key("type"), "stdio must not emit type");
        assert_eq!(stdio_obj["name"], "local");
        assert_eq!(stdio_obj["command"], "/usr/bin/true");
        let rt_stdio: McpServerConfig =
            serde_json::from_value(stdio_val).expect("deserialize stdio");
        assert_eq!(rt_stdio, stdio);

        let url = format!("{}://{}:{}/mcp", "http", "127.0.0.1", 9999);
        let http = McpServerConfig::Http {
            name: "remote".into(),
            url,
            headers: vec![],
        };
        let http_val = serde_json::to_value(&http).expect("serialize http");
        let http_obj = http_val.as_object().expect("http object");
        assert_eq!(http_obj.get("type").and_then(Value::as_str), Some("http"));
        let rt_http: McpServerConfig = serde_json::from_value(http_val).expect("deserialize http");
        assert_eq!(rt_http, http);
    }

    #[test]
    fn null_vecs_non_text_content_diffs_and_commands_deserialize() {
        let notif: SessionUpdateNotification = serde_json::from_value(serde_json::json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc-1",
                "locations": null,
                "content": [
                    {"type": "diff", "path": "a.rs", "oldText": "old", "newText": "new"},
                    {"type": "terminal", "terminalId": "t1"},
                    {"type": "future_kind", "foo": 1}
                ]
            }
        }))
        .expect("tool_call_update");
        match notif.update {
            SessionUpdate::ToolCallUpdate(tc) => {
                assert!(tc.locations.is_empty());
                assert_eq!(tc.content.len(), 3);
                assert!(matches!(tc.content[0], ToolCallContent::Diff { .. }));
                assert!(matches!(tc.content[1], ToolCallContent::Terminal { .. }));
                assert!(matches!(tc.content[2], ToolCallContent::Unknown));
            }
            other => panic!("unexpected: {other:?}"),
        }

        let cmd_notif: SessionUpdateNotification = serde_json::from_value(serde_json::json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "available_commands_update",
                "availableCommands": [{"name": "help", "description": "Show help"}]
            }
        }))
        .expect("available_commands_update");
        assert!(matches!(
            cmd_notif.update,
            SessionUpdate::AvailableCommandsUpdate { available_commands }
            if available_commands.len() == 1 && available_commands[0].name == "help"
        ));

        let img: ContentBlock = serde_json::from_value(serde_json::json!({
            "type": "image",
            "data": "AA==",
            "mimeType": "image/png"
        }))
        .expect("image");
        assert!(matches!(img, ContentBlock::Image { .. }));

        let future: ContentBlock =
            serde_json::from_value(serde_json::json!({"type": "hologram"})).expect("unknown");
        assert_eq!(future, ContentBlock::Unknown);
    }

    #[test]
    fn session_new_and_load_parse_nested_flat_and_missing_models() {
        let missing: SessionNewResponse =
            serde_json::from_value(serde_json::json!({ "sessionId": "s-none" })).unwrap();
        assert!(missing.normalized_models().is_none());

        let nested: SessionNewResponse = serde_json::from_value(serde_json::json!({
            "sessionId": "s-nested",
            "models": {
                "currentModelId": "sonnet-4",
                "availableModels": [
                    { "modelId": "sonnet-4", "name": "Sonnet 4" },
                    { "id": "opus-4", "name": "Opus 4", "description": "Deep reasoning" }
                ]
            }
        }))
        .unwrap();
        let state = nested.normalized_models().expect("nested models");
        assert_eq!(state.current_model_id.as_deref(), Some("sonnet-4"));
        assert_eq!(state.available_models.len(), 2);
        assert_eq!(state.available_models[1].model_id, "opus-4");

        let flat: SessionNewResponse = serde_json::from_value(serde_json::json!({
            "sessionId": "s-flat",
            "currentModelId": "gemini-2.5-pro",
            "availableModels": [
                { "modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro" }
            ]
        }))
        .unwrap();
        let flat_state = flat.normalized_models().expect("flat models");
        assert_eq!(
            flat_state.current_model_id.as_deref(),
            Some("gemini-2.5-pro")
        );
        assert_eq!(flat_state.available_models.len(), 1);

        let loaded: SessionLoadResponse = serde_json::from_value(serde_json::json!({
            "sessionId": "s-loaded",
            "models": {
                "currentModelId": "gpt-5",
                "availableModels": [{ "modelId": "gpt-5" }]
            }
        }))
        .unwrap();
        assert_eq!(
            loaded
                .normalized_models()
                .unwrap()
                .current_model_id
                .as_deref(),
            Some("gpt-5")
        );
    }

    #[test]
    fn model_update_and_question_events_deserialize() {
        let model_notif: SessionUpdateNotification = serde_json::from_value(serde_json::json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "current_model_update",
                "currentModelId": "opus-4",
                "availableModels": [{ "modelId": "opus-4", "name": "Opus 4" }]
            }
        }))
        .unwrap();
        assert!(matches!(
            model_notif.update,
            SessionUpdate::CurrentModelUpdate { current_model_id: Some(ref id), ref available_models }
            if id == "opus-4" && available_models.len() == 1
        ));

        let q_notif: SessionUpdateNotification = serde_json::from_value(serde_json::json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "ask_user",
                "title": "Select orbit",
                "prompt": "Which pass direction should I search?",
                "multiSelect": false,
                "options": [
                    { "id": "asc", "label": "Ascending" },
                    { "id": "desc", "label": "Descending" }
                ]
            }
        }))
        .unwrap();
        match q_notif.update {
            SessionUpdate::Question(q) => {
                assert_eq!(q.title.as_deref(), Some("Select orbit"));
                assert_eq!(q.options.len(), 2);
                assert_eq!(q.options[0].id, "asc");
            }
            other => panic!("unexpected: {other:?}"),
        }

        assert!(is_question_request_method("session/ask_user"));
        assert!(is_question_request_method("ask_user_question"));
        assert!(!is_question_request_method("session/cancel"));

        let valid_q = QuestionRequestParams {
            prompt: "Pick DEM".into(),
            options: vec![QuestionOption {
                id: "cop30".into(),
                label: "Copernicus 30m".into(),
                description: None,
            }],
            allow_free_text: false,
            ..Default::default()
        };
        assert!(valid_q.validate().is_ok());

        let empty_q = QuestionRequestParams::default();
        assert!(empty_q.validate().is_err());

        let unanswerable = QuestionRequestParams {
            prompt: "Pick something".into(),
            allow_free_text: false,
            ..Default::default()
        };
        assert!(unanswerable.validate().is_err());
    }
}
