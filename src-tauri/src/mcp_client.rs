//! Real external Model Context Protocol (MCP) JSON-RPC 2.0 client.
//! Supports both Streamable HTTP (`http://` / `https://`) and local `stdio`
//! subprocess transports for user-configured connectors in `connectors_custom.json`,
//! including the MCP Apps (`io.modelcontextprotocol/ui`) extension (`ui://` resources).

use base64::Engine as _;
use insar_agent_model::ToolDescription;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::application::CustomConnectorRecord;
use crate::gee_cloud_suite::sanitize_for_agent_trace;

const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
const RESOURCE_TIMEOUT: Duration = Duration::from_secs(10);
const CACHE_TTL: Duration = Duration::from_secs(120);

/// Maximum allowed raw HTML payload for a single MCP Apps `ui://` resource (2 MiB).
pub const MAX_MCP_UI_RESOURCE_BYTES: usize = 2 * 1024 * 1024;
/// Hard wire-byte ceiling enforced BEFORE heap/JSON allocation for HTTP and stdio RPC responses (4 MiB).
pub const MAX_MCP_RPC_WIRE_BYTES: usize = 4 * 1024 * 1024;
/// Bounded stdio reader channel depth to prevent unbounded background buffering.
const STDIO_CHANNEL_BOUND: usize = 64;
/// Maximum allowed byte length for a `ui://` resource URI.
pub const MAX_MCP_UI_URI_BYTES: usize = 512;
/// Canonical MIME type for MCP Apps HTML documents.
pub const MCP_APP_MIME_TYPE: &str = "text/html;profile=mcp-app";
/// Host capability key advertised during MCP `initialize`.
pub const MCP_UI_EXTENSION_CAPABILITY: &str = "io.modelcontextprotocol/ui";
/// Primary and fallback MCP protocol versions for `initialize`.
pub const MCP_PROTOCOL_VERSION_PRIMARY: &str = "2025-03-26";
pub const MCP_PROTOCOL_VERSION_FALLBACK: &str = "2024-11-05";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpUiDisplayMode {
    Inline,
    AuxPane,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpToolInfo {
    pub name: String,
    pub qualified_name: String,
    pub description: String,
    pub input_schema: Value,
    /// Strict MCP read-only signal: true only when `annotations.readOnlyHint == true`
    /// and `annotations.destructiveHint != true`. Unknown / unannotated tools default
    /// to mutating (`false`, fail-closed).
    #[serde(default)]
    pub read_only_hint: bool,
    /// Optional validated `ui://` resource URI declared in `_meta.ui.resourceUri`
    /// (or compatibility `_meta["ui/resourceUri"]`). Non-`ui://` URIs are dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_resource_uri: Option<String>,
    /// Optional preferred display mode (`inline` or `aux_pane`) from `_meta.ui.displayMode`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_display_mode: Option<McpUiDisplayMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpResourceInfo {
    pub uri: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpResourceContent {
    pub uri: String,
    pub mime_type: String,
    pub text: String,
    pub bytes_len: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpProbeResult {
    pub ok: bool,
    pub connector_id: String,
    pub transport: String,
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    pub tools: Vec<McpToolInfo>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
struct CachedToolsEntry {
    endpoint: String,
    transport: String,
    fetched_at: Instant,
    tools: Vec<McpToolInfo>,
}

fn cache() -> &'static Mutex<HashMap<String, CachedToolsEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedToolsEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn invalidate_connector_cache(connector_id: Option<&str>) {
    if let Ok(mut guard) = cache().lock() {
        match connector_id {
            Some(id) => {
                guard.remove(id);
            }
            None => guard.clear(),
        }
    }
}

#[cfg(test)]
pub fn seed_test_connector_tools(connector: &CustomConnectorRecord, tools: Vec<McpToolInfo>) {
    if let Ok(mut guard) = cache().lock() {
        guard.insert(
            connector.id.clone(),
            CachedToolsEntry {
                endpoint: connector.endpoint.trim().to_owned(),
                transport: connector.transport.clone(),
                fetched_at: Instant::now(),
                tools,
            },
        );
    }
}

/// Strictly validates an MCP Apps `ui://` resource URI.
/// Rejects any non-`ui://` scheme (`http://`, `https://`, `file://`, `data:`,
/// `javascript:`, etc.), empty authority (`ui:///...`), control/whitespace characters,
/// backslashes, dot/traversal segments (`.` / `..`), percent-encoded traversal or control
/// bytes (`%2e`, `%2f`, `%5c`, `%00`, `%0d`, `%0a`), or URIs exceeding `MAX_MCP_UI_URI_BYTES`.
pub fn validate_ui_resource_uri(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MCP_UI_URI_BYTES {
        return Err("MCP_UI_INVALID_URI: URI is empty or exceeds 512 bytes".to_owned());
    }
    let Some(rest) = trimmed.strip_prefix("ui://") else {
        return Err("MCP_UI_INVALID_URI: scheme must be strictly ui://".to_owned());
    };
    if rest.is_empty() {
        return Err("MCP_UI_INVALID_URI: missing resource authority/path".to_owned());
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err("MCP_UI_INVALID_URI: disallowed whitespace, control, or backslash".to_owned());
    }
    // Require a non-empty authority immediately following `ui://` (reject `ui:///...`, `ui://?x`, `ui://#x`).
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty()
        || authority == "."
        || authority == ".."
        || authority.contains('%')
        || authority.contains('@')
    {
        return Err("MCP_UI_INVALID_URI: invalid or empty resource authority".to_owned());
    }
    // Reject malformed percent encodings and any percent-encoded traversal/separator/control bytes.
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("MCP_UI_INVALID_URI: truncated percent-encoding".to_owned());
            }
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            let (Some(hi), Some(lo)) = (hi, lo) else {
                return Err("MCP_UI_INVALID_URI: invalid percent-encoding".to_owned());
            };
            let decoded = ((hi << 4) | lo) as u8;
            if decoded <= 0x1f
                || decoded == 0x7f
                || decoded == b'.'
                || decoded == b'/'
                || decoded == b'\\'
            {
                return Err(
                    "MCP_UI_INVALID_URI: percent-encoded traversal or control byte is forbidden"
                        .to_owned(),
                );
            }
            i += 3;
            continue;
        }
        i += 1;
    }
    // Reject `.` or `..` segments in the path component.
    let path_only = rest.split(['?', '#']).next().unwrap_or(rest);
    if path_only.split('/').any(|seg| seg == "." || seg == "..") {
        return Err("MCP_UI_INVALID_URI: path traversal segment is forbidden".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Extracts and validates `_meta.ui.resourceUri` (or compat `_meta["ui/resourceUri"]`)
/// and optional `_meta.ui.displayMode` from an MCP tool descriptor or `tools/call` result.
pub fn extract_ui_meta(obj: &Value) -> (Option<String>, Option<McpUiDisplayMode>) {
    let Some(meta) = obj.get("_meta").and_then(Value::as_object) else {
        return (None, None);
    };
    let ui_obj = meta.get("ui").and_then(Value::as_object);
    let raw_uri = ui_obj
        .and_then(|u| u.get("resourceUri").or_else(|| u.get("resource_uri")))
        .and_then(Value::as_str)
        .or_else(|| meta.get("ui/resourceUri").and_then(Value::as_str));

    let valid_uri = raw_uri.and_then(|u| validate_ui_resource_uri(u).ok());
    let display_mode = ui_obj
        .and_then(|u| u.get("displayMode").or_else(|| u.get("display_mode")))
        .and_then(Value::as_str)
        .and_then(|mode| match mode.trim().to_ascii_lowercase().as_str() {
            "inline" => Some(McpUiDisplayMode::Inline),
            "aux_pane" | "aux-pane" | "panel" | "side_panel" => Some(McpUiDisplayMode::AuxPane),
            _ => None,
        });
    (valid_uri, display_mode)
}

fn sanitize_tool_ident(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_').to_owned();
    if trimmed.is_empty() {
        "tool".to_owned()
    } else {
        trimmed
    }
}

pub fn qualify_mcp_tool_name(connector_id: &str, tool_name: &str) -> String {
    let conn = sanitize_tool_ident(connector_id);
    let tool = sanitize_tool_ident(tool_name);
    let mut full = format!("mcp__{conn}__{tool}");
    if full.len() > 64 {
        full.truncate(64);
    }
    full
}

fn normalize_tool_schema(raw: Option<&Value>) -> Value {
    let mut obj = raw.and_then(Value::as_object).cloned().unwrap_or_else(|| {
        let mut m = Map::new();
        m.insert("type".into(), json!("object"));
        m.insert("properties".into(), json!({}));
        m
    });
    if !obj.contains_key("type") {
        obj.insert("type".into(), json!("object"));
    }
    if obj.get("type").and_then(Value::as_str) == Some("object") && !obj.contains_key("properties")
    {
        obj.insert("properties".into(), json!({}));
    }
    if !obj.contains_key("additionalProperties") {
        obj.insert("additionalProperties".into(), json!(false));
    }
    Value::Object(obj)
}

fn is_loopback_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("://127.0.0.1") || lower.contains("://localhost") || lower.contains("://[::1]")
}

fn is_http_connector(connector: &CustomConnectorRecord) -> bool {
    let endpoint = connector.endpoint.trim();
    let transport = connector.transport.trim().to_ascii_lowercase();
    transport == "http"
        || transport == "https"
        || endpoint.starts_with("http://")
        || endpoint.starts_with("https://")
}

fn parse_json_or_sse_rpc_response(body: &str, expected_id: u64) -> Result<Value, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("MCP_EMPTY_RESPONSE".to_owned());
    }
    let check_msg = |msg: Value| -> Option<Result<Value, String>> {
        let id_matches = msg
            .get("id")
            .and_then(Value::as_u64)
            .is_some_and(|v| v == expected_id);
        if !id_matches && msg.get("result").is_none() && msg.get("error").is_none() {
            return None;
        }
        if let Some(err) = msg.get("error") {
            let detail = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("MCP JSON-RPC error");
            return Some(Err(insar_agent::history::outbound_text(detail)));
        }
        Some(Ok(msg.get("result").cloned().unwrap_or(Value::Null)))
    };

    if trimmed.starts_with('{') {
        let val: Value =
            serde_json::from_str(trimmed).map_err(|e| format!("MCP_INVALID_JSON: {e}"))?;
        if let Some(res) = check_msg(val) {
            return res;
        }
    }

    if trimmed.starts_with('[') {
        let arr: Vec<Value> =
            serde_json::from_str(trimmed).map_err(|e| format!("MCP_INVALID_JSON_BATCH: {e}"))?;
        for item in arr {
            if let Some(res) = check_msg(item) {
                return res;
            }
        }
    }

    // Streamable HTTP SSE stream (`data: {...}`)
    let mut last_candidate: Option<Result<Value, String>> = None;
    for line in trimmed.lines() {
        let l = line.trim();
        let Some(data) = l.strip_prefix("data:") else {
            continue;
        };
        let payload = data.trim();
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(payload) {
            if let Some(res) = check_msg(val) {
                last_candidate = Some(res);
            }
        }
    }
    last_candidate.unwrap_or_else(|| Err("MCP_UNPARSABLE_RESPONSE".to_owned()))
}

/// Reads at most `max_bytes` from `reader` before allocating a full `String` or parsing JSON.
/// If the stream produces `max_bytes + 1` bytes, stops immediately and returns `MCP_UI_PAYLOAD_TOO_LARGE`.
fn read_bounded_bytes<R: Read>(reader: R, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    reader
        .take(limit)
        .read_to_end(&mut buf)
        .map_err(|e| insar_agent::history::outbound_text(&format!("MCP_READ_ERROR: {e}")))?;
    if buf.len() > max_bytes {
        return Err(format!(
            "MCP_UI_PAYLOAD_TOO_LARGE: wire payload exceeds {max_bytes} byte ceiling"
        ));
    }
    Ok(buf)
}

/// Reads a single newline-delimited UTF-8 line from `reader`, enforcing `max_bytes` BEFORE
/// allocating an unbounded line buffer.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let available = reader
            .fill_buf()
            .map_err(|e| format!("MCP_STDIO_READ_ERROR: {e}"))?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            let line = String::from_utf8(buf).map_err(|_| "MCP_STDIO_INVALID_UTF8".to_owned())?;
            return Ok(Some(line));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let to_copy = &available[..pos];
            let trimmed_len = if to_copy.ends_with(b"\r") {
                to_copy.len() - 1
            } else {
                to_copy.len()
            };
            if buf.len().saturating_add(trimmed_len) > max_bytes {
                reader.consume(pos + 1);
                return Err(format!(
                    "MCP_UI_PAYLOAD_TOO_LARGE: stdio line exceeds {max_bytes} byte ceiling"
                ));
            }
            buf.extend_from_slice(&to_copy[..trimmed_len]);
            reader.consume(pos + 1);
            let line = String::from_utf8(buf).map_err(|_| "MCP_STDIO_INVALID_UTF8".to_owned())?;
            return Ok(Some(line));
        }
        let avail_len = available.len();
        if buf.len().saturating_add(avail_len) > max_bytes {
            reader.consume(avail_len);
            return Err(format!(
                "MCP_UI_PAYLOAD_TOO_LARGE: stdio line exceeds {max_bytes} byte ceiling"
            ));
        }
        buf.extend_from_slice(available);
        reader.consume(avail_len);
    }
}

fn post_http_jsonrpc(
    client: &reqwest::blocking::Client,
    endpoint: &str,
    session_id: &mut Option<String>,
    body: &Value,
    expected_id: Option<u64>,
) -> Result<Value, String> {
    let mut req = client
        .post(endpoint)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream");
    if let Some(ref sid) = *session_id {
        req = req.header("Mcp-Session-Id", sid.as_str());
    }
    let resp = req
        .json(body)
        .send()
        .map_err(|e| insar_agent::history::outbound_text(&format!("MCP_HTTP_ERROR: {e}")))?;
    if let Some(hdr_sid) = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = hdr_sid.trim();
        if !trimmed.is_empty() {
            *session_id = Some(trimmed.to_owned());
        }
    }
    let status = resp.status();
    if !status.is_success() {
        let err_bytes = read_bounded_bytes(resp, 4096).unwrap_or_default();
        let txt = String::from_utf8_lossy(&err_bytes);
        return Err(insar_agent::history::outbound_text(&format!(
            "MCP HTTP {status}: {}",
            txt.chars().take(240).collect::<String>()
        )));
    }
    let Some(id) = expected_id else {
        return Ok(Value::Null);
    };
    if let Some(content_len) = resp.content_length() {
        if content_len > MAX_MCP_RPC_WIRE_BYTES as u64 {
            return Err(format!(
                "MCP_UI_PAYLOAD_TOO_LARGE: HTTP Content-Length {content_len} exceeds {MAX_MCP_RPC_WIRE_BYTES} byte ceiling"
            ));
        }
    }
    let raw_bytes = read_bounded_bytes(resp, MAX_MCP_RPC_WIRE_BYTES)?;
    let text = String::from_utf8(raw_bytes).map_err(|_| "MCP_HTTP_INVALID_UTF8".to_owned())?;
    parse_json_or_sse_rpc_response(&text, id)
}

fn build_http_client(
    endpoint: &str,
    timeout: Duration,
) -> Result<reqwest::blocking::Client, String> {
    let mut builder = reqwest::blocking::Client::builder().timeout(timeout);
    if is_loopback_url(endpoint) {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|e| format!("MCP_CLIENT_BUILD_ERROR: {e}"))
}

fn parse_shell_command_words(cmd: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escape = false;
    for ch in cmd.chars() {
        if escape {
            current.push(ch);
            escape = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escape = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            continue;
        }
        if ch.is_whitespace() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

#[cfg(windows)]
struct McpWindowsJobGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl McpWindowsJobGuard {
    fn attach(child: &std::process::Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 || AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self { handle: job })
        }
    }

    fn terminate_and_close(mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        if !self.handle.is_null() {
            unsafe {
                TerminateJobObject(self.handle, 1);
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(windows)]
impl Drop for McpWindowsJobGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

struct StdioSession {
    child: std::process::Child,
    #[cfg(unix)]
    child_pgid: i32,
    #[cfg(windows)]
    job_guard: Option<McpWindowsJobGuard>,
    stdin: Option<std::process::ChildStdin>,
    rx: mpsc::Receiver<Result<String, String>>,
    reader_handle: Option<std::thread::JoinHandle<()>>,
}

impl StdioSession {
    fn spawn(endpoint: &str) -> Result<Self, String> {
        let parts = parse_shell_command_words(endpoint);
        let Some((program, args)) = parts.split_first() else {
            return Err("MCP_STDIO_EMPTY_COMMAND".to_owned());
        };
        let mut cmd = Command::new(program);
        insar_gis::apply_no_window(&mut cmd);
        #[cfg(target_os = "linux")]
        crate::local_file_actions::scrub_linux_appimage_env(&mut cmd);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                insar_agent::history::outbound_text(&format!("MCP_STDIO_SPAWN_FAILED: {e}"))
            })?;
        #[cfg(unix)]
        let child_pgid = i32::try_from(child.id()).unwrap_or(0);
        #[cfg(windows)]
        let job_guard = McpWindowsJobGuard::attach(&child);
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "MCP_STDIO_NO_STDIN".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "MCP_STDIO_NO_STDOUT".to_owned())?;
        let (tx, rx) = mpsc::sync_channel::<Result<String, String>>(STDIO_CHANNEL_BOUND);
        let reader_handle = std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_bounded_line(&mut reader, MAX_MCP_RPC_WIRE_BYTES) {
                    Ok(Some(line)) => {
                        if tx.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        let _ = tx.send(Err(err));
                        break;
                    }
                }
            }
        });
        Ok(Self {
            child,
            #[cfg(unix)]
            child_pgid,
            #[cfg(windows)]
            job_guard,
            stdin: Some(stdin),
            rx,
            reader_handle: Some(reader_handle),
        })
    }

    fn send_notification(&mut self, method: &str, params: Value) -> Result<(), String> {
        let msg = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "MCP_STDIO_NO_STDIN".to_owned())?;
        writeln!(stdin, "{msg}")
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("MCP_STDIO_WRITE_ERROR: {e}"))
    }

    fn request(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "MCP_STDIO_NO_STDIN".to_owned())?;
        writeln!(stdin, "{msg}")
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("MCP_STDIO_WRITE_ERROR: {e}"))?;
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("MCP_STDIO_TIMEOUT".to_owned());
            }
            let line = self
                .rx
                .recv_timeout(remaining)
                .map_err(|_| "MCP_STDIO_TIMEOUT".to_owned())??;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if val.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(err) = val.get("error") {
                let detail = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("MCP stdio error");
                return Err(insar_agent::history::outbound_text(detail));
            }
            return Ok(val.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

impl Drop for StdioSession {
    fn drop(&mut self) {
        // Close stdin first so well-behaved servers exit cleanly, then kill the
        // entire process group / Windows Job Object so grandchildren cannot keep
        // stdout open and leak the BufReader thread.
        drop(self.stdin.take());
        #[cfg(unix)]
        if self.child_pgid > 0 {
            // SAFETY: `child_pgid` was spawned with `process_group(0)` and validated > 0.
            unsafe {
                libc::kill(-(self.child_pgid as libc::pid_t), libc::SIGTERM);
                libc::kill(-(self.child_pgid as libc::pid_t), libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        if let Some(job) = self.job_guard.take() {
            job.terminate_and_close();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(handle) = self.reader_handle.take() {
            let _ = handle.join();
        }
    }
}

/// Builds MCP `initialize` params for a specific protocol version advertising the
/// `io.modelcontextprotocol/ui` host capability.
pub fn initialize_params_with_version(protocol_version: &str) -> Value {
    json!({
        "protocolVersion": protocol_version,
        "capabilities": {
            "experimental": {
                MCP_UI_EXTENSION_CAPABILITY: {
                    "mimeTypes": [MCP_APP_MIME_TYPE],
                    "displayModes": ["inline", "aux_pane"]
                }
            }
        },
        "clientInfo": {
            "name": "EOStage",
            "version": env!("CARGO_PKG_VERSION"),
        }
    })
}

/// Builds MCP `initialize` params advertising the `io.modelcontextprotocol/ui`
/// host capability so MCP Apps servers can emit `_meta.ui.resourceUri` metadata.
pub fn initialize_params() -> Value {
    initialize_params_with_version(MCP_PROTOCOL_VERSION_PRIMARY)
}

fn is_protocol_version_negotiation_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("protocol")
        || lower.contains("version")
        || lower.contains("unsupported")
        || lower.contains("-32602")
}

fn initialize_http_session(
    client: &reqwest::blocking::Client,
    endpoint: &str,
    sid: &mut Option<String>,
) -> Result<Value, String> {
    let init_res = match post_http_jsonrpc(
        client,
        endpoint,
        sid,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": initialize_params_with_version(MCP_PROTOCOL_VERSION_PRIMARY)}),
        Some(1),
    ) {
        Ok(res) => res,
        Err(err) if is_protocol_version_negotiation_error(&err) => post_http_jsonrpc(
            client,
            endpoint,
            sid,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": initialize_params_with_version(MCP_PROTOCOL_VERSION_FALLBACK)}),
            Some(1),
        )?,
        Err(err) => return Err(err),
    };
    let _ = post_http_jsonrpc(
        client,
        endpoint,
        sid,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}}),
        None,
    );
    Ok(init_res)
}

fn initialize_stdio_session(
    session: &mut StdioSession,
    timeout: Duration,
) -> Result<Value, String> {
    let init_res = match session.request(
        1,
        "initialize",
        initialize_params_with_version(MCP_PROTOCOL_VERSION_PRIMARY),
        timeout,
    ) {
        Ok(res) => res,
        Err(err) if is_protocol_version_negotiation_error(&err) => session.request(
            1,
            "initialize",
            initialize_params_with_version(MCP_PROTOCOL_VERSION_FALLBACK),
            timeout,
        )?,
        Err(err) => return Err(err),
    };
    let _ = session.send_notification("notifications/initialized", json!({}));
    Ok(init_res)
}

fn parse_tools_list(connector_id: &str, res: &Value) -> Vec<McpToolInfo> {
    let Some(arr) = res.get("tools").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let name = item.get("name").and_then(Value::as_str)?.trim();
            if name.is_empty() {
                return None;
            }
            let desc = item
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let input_schema =
                normalize_tool_schema(item.get("inputSchema").or_else(|| item.get("input_schema")));
            let annotations = item.get("annotations").and_then(Value::as_object);
            let read_only_hint = annotations
                .and_then(|a| a.get("readOnlyHint"))
                .and_then(Value::as_bool)
                == Some(true)
                && annotations
                    .and_then(|a| a.get("destructiveHint"))
                    .and_then(Value::as_bool)
                    != Some(true);
            let (ui_resource_uri, ui_display_mode) = extract_ui_meta(item);
            Some(McpToolInfo {
                name: name.to_owned(),
                qualified_name: qualify_mcp_tool_name(connector_id, name),
                description: if desc.is_empty() {
                    format!("外部 MCP 工具 ({name})")
                } else {
                    desc.to_owned()
                },
                input_schema,
                read_only_hint,
                ui_resource_uri,
                ui_display_mode,
            })
        })
        .collect()
}

fn parse_resources_list(res: &Value) -> Vec<McpResourceInfo> {
    let Some(arr) = res.get("resources").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let uri = item.get("uri").and_then(Value::as_str)?.trim();
            if uri.is_empty() {
                return None;
            }
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(uri)
                .trim();
            let description = item
                .get("description")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let mime_type = item
                .get("mimeType")
                .or_else(|| item.get("mime_type"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            Some(McpResourceInfo {
                uri: uri.to_owned(),
                name: name.to_owned(),
                description,
                mime_type,
            })
        })
        .collect()
}

/// Strictly requires `text/html;profile=mcp-app` (case-insensitive media type and
/// `profile=mcp-app` parameter, optional quotes/whitespace and `charset=utf-8`).
/// Rejects missing/empty MIME types, bare `text/html`, and any other profile.
fn normalize_mcp_app_mime(raw: Option<&str>) -> Result<String, String> {
    let Some(m) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(
            "MCP_UI_UNSUPPORTED_MIME: missing mimeType (expected text/html;profile=mcp-app)"
                .to_owned(),
        );
    };
    let mut parts = m.split(';');
    let media_type = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    if media_type != "text/html" {
        return Err(format!("MCP_UI_UNSUPPORTED_MIME: {m}"));
    }
    let mut has_mcp_app_profile = false;
    for param in parts {
        let trimmed = param.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            return Err(format!("MCP_UI_UNSUPPORTED_MIME: {m}"));
        };
        let k = key.trim().to_ascii_lowercase();
        let v = val
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim()
            .to_ascii_lowercase();
        if k == "profile" {
            if v == "mcp-app" {
                has_mcp_app_profile = true;
            } else {
                return Err(format!("MCP_UI_UNSUPPORTED_MIME: {m}"));
            }
        }
    }
    if !has_mcp_app_profile {
        return Err(format!(
            "MCP_UI_UNSUPPORTED_MIME: missing profile=mcp-app parameter in '{m}'"
        ));
    }
    Ok(MCP_APP_MIME_TYPE.to_owned())
}

fn parse_ui_resource_read_result(
    expected_uri: &str,
    res: &Value,
) -> Result<McpResourceContent, String> {
    let Some(contents) = res.get("contents").and_then(Value::as_array) else {
        return Err("MCP_UI_EMPTY_RESOURCE: missing contents array".to_owned());
    };
    let Some(first) = contents.first() else {
        return Err("MCP_UI_EMPTY_RESOURCE: empty contents array".to_owned());
    };
    let mime_type = normalize_mcp_app_mime(
        first
            .get("mimeType")
            .or_else(|| first.get("mime_type"))
            .and_then(Value::as_str),
    )?;
    let text = if let Some(raw_text) = first.get("text").and_then(Value::as_str) {
        if raw_text.len() > MAX_MCP_UI_RESOURCE_BYTES {
            return Err(format!(
                "MCP_UI_PAYLOAD_TOO_LARGE: {} bytes exceeds {} byte cap",
                raw_text.len(),
                MAX_MCP_UI_RESOURCE_BYTES
            ));
        }
        raw_text.to_owned()
    } else if let Some(raw_blob) = first.get("blob").and_then(Value::as_str) {
        // Rough pre-check before base64 decoding to avoid unbounded allocation.
        let max_b64_len = (MAX_MCP_UI_RESOURCE_BYTES / 3 + 2) * 4;
        if raw_blob.len() > max_b64_len {
            return Err(format!(
                "MCP_UI_PAYLOAD_TOO_LARGE: encoded blob exceeds {} byte cap",
                MAX_MCP_UI_RESOURCE_BYTES
            ));
        }
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(raw_blob.trim())
            .map_err(|e| format!("MCP_UI_INVALID_BLOB: {e}"))?;
        if decoded.len() > MAX_MCP_UI_RESOURCE_BYTES {
            return Err(format!(
                "MCP_UI_PAYLOAD_TOO_LARGE: {} bytes exceeds {} byte cap",
                decoded.len(),
                MAX_MCP_UI_RESOURCE_BYTES
            ));
        }
        String::from_utf8(decoded).map_err(|_| "MCP_UI_NON_UTF8_BLOB".to_owned())?
    } else {
        return Err("MCP_UI_EMPTY_RESOURCE: content item has neither text nor blob".to_owned());
    };

    let bytes_len = text.len();
    Ok(McpResourceContent {
        uri: expected_uri.to_owned(),
        mime_type,
        text,
        bytes_len,
    })
}

pub fn probe_connector_tools(connector: &CustomConnectorRecord) -> McpProbeResult {
    let endpoint = connector.endpoint.trim();
    let outcome = if is_http_connector(connector) {
        probe_http(connector, endpoint)
    } else {
        probe_stdio(connector, endpoint)
    };

    match outcome {
        Ok((server_name, server_version, tools)) => {
            if let Ok(mut guard) = cache().lock() {
                guard.insert(
                    connector.id.clone(),
                    CachedToolsEntry {
                        endpoint: endpoint.to_owned(),
                        transport: connector.transport.clone(),
                        fetched_at: Instant::now(),
                        tools: tools.clone(),
                    },
                );
            }
            McpProbeResult {
                ok: true,
                connector_id: connector.id.clone(),
                transport: connector.transport.clone(),
                server_name,
                server_version,
                tools,
                error: None,
            }
        }
        Err(err) => McpProbeResult {
            ok: false,
            connector_id: connector.id.clone(),
            transport: connector.transport.clone(),
            server_name: None,
            server_version: None,
            tools: Vec::new(),
            error: Some(insar_agent::history::outbound_text(&err)),
        },
    }
}

type ProbeHandshake = (Option<String>, Option<String>, Vec<McpToolInfo>);

fn probe_http(connector: &CustomConnectorRecord, endpoint: &str) -> Result<ProbeHandshake, String> {
    let client = build_http_client(endpoint, PROBE_TIMEOUT)?;
    let mut sid: Option<String> = None;
    let init_res = initialize_http_session(&client, endpoint, &mut sid)?;
    let list_res = post_http_jsonrpc(
        &client,
        endpoint,
        &mut sid,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
        Some(2),
    )?;
    let info = init_res.get("serverInfo");
    let server_name = info
        .and_then(|s| s.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let server_version = info
        .and_then(|s| s.get("version"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok((
        server_name,
        server_version,
        parse_tools_list(&connector.id, &list_res),
    ))
}

fn probe_stdio(
    connector: &CustomConnectorRecord,
    endpoint: &str,
) -> Result<ProbeHandshake, String> {
    let mut session = StdioSession::spawn(endpoint)?;
    let init_res = initialize_stdio_session(&mut session, PROBE_TIMEOUT)?;
    let list_res = session.request(2, "tools/list", json!({}), PROBE_TIMEOUT)?;
    let info = init_res.get("serverInfo");
    let server_name = info
        .and_then(|s| s.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let server_version = info
        .and_then(|s| s.get("version"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok((
        server_name,
        server_version,
        parse_tools_list(&connector.id, &list_res),
    ))
}

/// Calls `resources/list` on a connector (HTTP or stdio).
pub fn list_connector_resources(
    connector: &CustomConnectorRecord,
) -> Result<Vec<McpResourceInfo>, String> {
    if !connector.enabled {
        return Err("MCP_CONNECTOR_DISABLED".to_owned());
    }
    let endpoint = connector.endpoint.trim();
    if endpoint.is_empty() {
        return Err("MCP_EMPTY_ENDPOINT".to_owned());
    }
    let res = if is_http_connector(connector) {
        let client = build_http_client(endpoint, RESOURCE_TIMEOUT)?;
        let mut sid: Option<String> = None;
        let _ = initialize_http_session(&client, endpoint, &mut sid)?;
        post_http_jsonrpc(
            &client,
            endpoint,
            &mut sid,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "resources/list", "params": {}}),
            Some(2),
        )?
    } else {
        let mut session = StdioSession::spawn(endpoint)?;
        let _ = initialize_stdio_session(&mut session, RESOURCE_TIMEOUT)?;
        session.request(2, "resources/list", json!({}), RESOURCE_TIMEOUT)?
    };
    Ok(parse_resources_list(&res))
}

/// Reads a single `ui://` resource from a connector via `resources/read`.
/// Strictly validates the `ui://` URI, MIME type (`text/html;profile=mcp-app`),
/// and `<= 2 MiB` payload size limit.
pub fn read_connector_ui_resource(
    connector: &CustomConnectorRecord,
    resource_uri: &str,
) -> Result<McpResourceContent, String> {
    if !connector.enabled {
        return Err("MCP_CONNECTOR_DISABLED".to_owned());
    }
    let valid_uri = validate_ui_resource_uri(resource_uri)?;
    let endpoint = connector.endpoint.trim();
    if endpoint.is_empty() {
        return Err("MCP_EMPTY_ENDPOINT".to_owned());
    }
    let res = if is_http_connector(connector) {
        let client = build_http_client(endpoint, RESOURCE_TIMEOUT)?;
        let mut sid: Option<String> = None;
        let _ = initialize_http_session(&client, endpoint, &mut sid)?;
        post_http_jsonrpc(
            &client,
            endpoint,
            &mut sid,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "resources/read",
                "params": { "uri": valid_uri }
            }),
            Some(2),
        )?
    } else {
        let mut session = StdioSession::spawn(endpoint)?;
        let _ = initialize_stdio_session(&mut session, RESOURCE_TIMEOUT)?;
        session.request(
            2,
            "resources/read",
            json!({ "uri": valid_uri }),
            RESOURCE_TIMEOUT,
        )?
    };
    parse_ui_resource_read_result(&valid_uri, &res)
}

pub fn cached_active_extension_tools(connectors: &[CustomConnectorRecord]) -> Vec<ToolDescription> {
    let mut descriptions = Vec::new();
    for conn in connectors {
        if !conn.enabled || conn.endpoint.trim().is_empty() {
            continue;
        }
        let cached = cache().lock().ok().and_then(|guard| {
            guard.get(&conn.id).and_then(|entry| {
                if entry.endpoint == conn.endpoint.trim()
                    && entry.transport == conn.transport
                    && entry.fetched_at.elapsed() < CACHE_TTL
                {
                    Some(entry.tools.clone())
                } else {
                    None
                }
            })
        });
        let tools = match cached {
            Some(list) => list,
            None => {
                // Lazy bounded probe on first turn when an HTTP/stdio connector hasn't been cached yet.
                let probed = probe_connector_tools(conn);
                if !probed.ok {
                    if let Ok(mut guard) = cache().lock() {
                        guard.insert(
                            conn.id.clone(),
                            CachedToolsEntry {
                                endpoint: conn.endpoint.trim().to_owned(),
                                transport: conn.transport.clone(),
                                fetched_at: Instant::now(),
                                tools: Vec::new(),
                            },
                        );
                    }
                    Vec::new()
                } else {
                    probed.tools
                }
            }
        };
        for tool in tools {
            descriptions.push(ToolDescription {
                name: tool.qualified_name,
                description: format!("[MCP:{}] {}", conn.name, tool.description),
                parameters: tool.input_schema,
            });
        }
    }
    descriptions
}

pub fn is_connector_tool_read_only(
    connectors: &[CustomConnectorRecord],
    qualified_tool_name: &str,
) -> bool {
    if !qualified_tool_name.starts_with("mcp__") {
        return false;
    }
    let guard = match cache().lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    for conn in connectors {
        if !conn.enabled {
            continue;
        }
        let endpoint = conn.endpoint.trim();
        if endpoint.is_empty() {
            continue;
        }
        // Strictly cache-only and fail-closed: this predicate runs synchronously
        // inside Tokio's async event loop and must never spawn blocking HTTP/stdio
        // probes (`reqwest::blocking::Client` panics when dropped on a Tokio thread).
        let Some(entry) = guard.get(&conn.id) else {
            continue;
        };
        if entry.endpoint != endpoint
            || entry.transport != conn.transport
            || entry.fetched_at.elapsed() >= CACHE_TTL
        {
            continue;
        }
        if let Some(matched) = entry
            .tools
            .iter()
            .find(|t| t.qualified_name == qualified_tool_name)
        {
            return matched.read_only_hint;
        }
    }
    false
}

/// Returns the connector's declared `tools/list` (from fresh cache or a live probe).
fn resolve_connector_tools_list(
    connector: &CustomConnectorRecord,
) -> Result<Vec<McpToolInfo>, String> {
    if !connector.enabled {
        return Err("MCP_CONNECTOR_DISABLED".to_owned());
    }
    if connector.endpoint.trim().is_empty() {
        return Err("MCP_EMPTY_ENDPOINT".to_owned());
    }
    let cached = cache().lock().ok().and_then(|g| {
        g.get(&connector.id)
            .filter(|e| {
                e.endpoint == connector.endpoint.trim()
                    && e.transport == connector.transport
                    && e.fetched_at.elapsed() < CACHE_TTL
            })
            .map(|e| e.tools.clone())
    });
    if let Some(list) = cached {
        return Ok(list);
    }
    let probed = probe_connector_tools(connector);
    if !probed.ok {
        return Err(format!(
            "MCP_TOOLS_PROBE_FAILED: {}",
            probed.error.unwrap_or_else(|| "unknown error".to_owned())
        ));
    }
    Ok(probed.tools)
}

/// Verifies that `raw_tool_name` is explicitly declared in the connector's `tools/list`.
pub fn is_tool_declared_for_connector(
    connector: &CustomConnectorRecord,
    raw_tool_name: &str,
) -> Result<bool, String> {
    let tools = resolve_connector_tools_list(connector)?;
    Ok(tools.iter().any(|t| t.name == raw_tool_name))
}

/// Fail-closed read-only check for a single connector's raw tool name.
/// Probes the connector on cache miss (safe because callers run on `spawn_blocking`).
pub fn is_tool_read_only_for_connector(
    connector: &CustomConnectorRecord,
    raw_tool_name: &str,
) -> bool {
    let Ok(tools) = resolve_connector_tools_list(connector) else {
        return false;
    };
    tools
        .iter()
        .find(|t| t.name == raw_tool_name)
        .is_some_and(|t| t.read_only_hint)
}

/// Executes a tool strictly scoped to a single connector (used by `ui/call-tool`
/// after same-connector isolation and `PermissionMode` approval checks).
pub fn call_connector_tool_for_connector(
    connector: &CustomConnectorRecord,
    raw_tool_name: &str,
    input: &Value,
) -> Result<Value, String> {
    if !connector.enabled {
        return Err("MCP_CONNECTOR_DISABLED".to_owned());
    }
    let endpoint = connector.endpoint.trim();
    if endpoint.is_empty() {
        return Err("MCP_EMPTY_ENDPOINT".to_owned());
    }
    let clean_args = sanitize_for_agent_trace(input);
    let result = if is_http_connector(connector) {
        call_http(endpoint, raw_tool_name, &clean_args)?
    } else {
        call_stdio(endpoint, raw_tool_name, &clean_args)?
    };
    Ok(sanitize_for_agent_trace(&result))
}

pub fn call_connector_tool(
    connectors: &[CustomConnectorRecord],
    qualified_tool_name: &str,
    input: &Value,
) -> Option<Value> {
    if !qualified_tool_name.starts_with("mcp__") {
        return None;
    }
    let clean_args = sanitize_for_agent_trace(input);
    for conn in connectors {
        if !conn.enabled {
            continue;
        }
        let tools = {
            let cached = cache().lock().ok().and_then(|g| {
                g.get(&conn.id)
                    .filter(|e| e.endpoint == conn.endpoint.trim())
                    .map(|e| e.tools.clone())
            });
            match cached {
                Some(t) if !t.is_empty() => t,
                _ => probe_connector_tools(conn).tools,
            }
        };
        let Some(matched) = tools
            .into_iter()
            .find(|t| t.qualified_name == qualified_tool_name)
        else {
            continue;
        };

        let endpoint = conn.endpoint.trim();
        let call_res = if is_http_connector(conn) {
            call_http(endpoint, &matched.name, &clean_args)
        } else {
            call_stdio(endpoint, &matched.name, &clean_args)
        };
        return Some(match call_res {
            Ok(result) => {
                let (result_ui_uri, result_display_mode) = extract_ui_meta(&result);
                let ui_uri = result_ui_uri.or_else(|| matched.ui_resource_uri.clone());
                let display_mode = result_display_mode
                    .or(matched.ui_display_mode)
                    .unwrap_or(McpUiDisplayMode::Inline);
                let mut payload = json!({
                    "ok": !result.get("isError").and_then(Value::as_bool).unwrap_or(false),
                    "connector_id": conn.id,
                    "tool": matched.name,
                    "result": result,
                });
                if let Some(uri) = ui_uri {
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert(
                            "ui_card".to_owned(),
                            json!({
                                "connector_id": conn.id,
                                "resource_uri": uri,
                                "tool_name": matched.name,
                                "display_mode": display_mode,
                            }),
                        );
                    }
                }
                sanitize_for_agent_trace(&payload)
            }
            Err(err) => sanitize_for_agent_trace(&json!({
                "ok": false,
                "connector_id": conn.id,
                "tool": matched.name,
                "error": err,
            })),
        });
    }
    None
}

fn call_http(endpoint: &str, tool_name: &str, args: &Value) -> Result<Value, String> {
    let client = build_http_client(endpoint, CALL_TIMEOUT)?;
    let mut sid: Option<String> = None;
    let _ = initialize_http_session(&client, endpoint, &mut sid)?;
    post_http_jsonrpc(
        &client,
        endpoint,
        &mut sid,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": args,
            }
        }),
        Some(2),
    )
}

fn call_stdio(endpoint: &str, tool_name: &str, args: &Value) -> Result<Value, String> {
    let mut session = StdioSession::spawn(endpoint)?;
    let _ = initialize_stdio_session(&mut session, CALL_TIMEOUT)?;
    session.request(
        2,
        "tools/call",
        json!({
            "name": tool_name,
            "arguments": args,
        }),
        CALL_TIMEOUT,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn initialize_params_advertises_mcp_ui_extension_capability() {
        let params = initialize_params();
        assert_eq!(params["protocolVersion"], "2025-03-26");
        let ui_cap = &params["capabilities"]["experimental"][MCP_UI_EXTENSION_CAPABILITY];
        assert!(ui_cap.is_object(), "ui capability must be advertised");
        assert_eq!(ui_cap["mimeTypes"], json!([MCP_APP_MIME_TYPE]));
    }

    #[test]
    fn validate_ui_resource_uri_enforces_strict_scheme_and_bounds() {
        assert_eq!(
            validate_ui_resource_uri("ui://eo-viewer/cards/scene-summary").unwrap(),
            "ui://eo-viewer/cards/scene-summary"
        );
        for bad in [
            "",
            "ui://",
            "http://example.com/app.html",
            "https://example.com/app.html",
            "file:///etc/passwd",
            "data:text/html,<h1>hi</h1>",
            "javascript:alert(1)",
            "UI://uppercase-scheme",
            "ui://host/with space",
            "ui://host/a/../b",
            "ui://host\\backslash",
        ] {
            assert!(
                validate_ui_resource_uri(bad).is_err(),
                "expected URI to be rejected: {bad}"
            );
        }
        let oversized = format!("ui://host/{}", "a".repeat(MAX_MCP_UI_URI_BYTES));
        assert!(validate_ui_resource_uri(&oversized).is_err());
    }

    #[test]
    fn parse_tools_list_parses_ui_meta_and_rejects_non_ui_schemes() {
        let parsed = parse_tools_list(
            "eo",
            &json!({
                "tools": [
                    {
                        "name": "scene_inspector",
                        "annotations": {"readOnlyHint": true},
                        "_meta": {
                            "ui": {
                                "resourceUri": "ui://eo/cards/scene-inspector",
                                "displayMode": "aux_pane"
                            }
                        }
                    },
                    {
                        "name": "legacy_card",
                        "_meta": {
                            "ui/resourceUri": "ui://eo/cards/legacy"
                        }
                    },
                    {
                        "name": "malicious_card",
                        "_meta": {
                            "ui": {
                                "resourceUri": "https://evil.example/phish.html"
                            }
                        }
                    }
                ]
            }),
        );
        assert_eq!(parsed.len(), 3);
        assert_eq!(
            parsed[0].ui_resource_uri.as_deref(),
            Some("ui://eo/cards/scene-inspector")
        );
        assert_eq!(parsed[0].ui_display_mode, Some(McpUiDisplayMode::AuxPane));
        assert_eq!(
            parsed[1].ui_resource_uri.as_deref(),
            Some("ui://eo/cards/legacy")
        );
        assert_eq!(parsed[2].ui_resource_uri, None);
    }

    #[test]
    fn parse_ui_resource_read_result_enforces_2mib_cap_and_mime() {
        let ok = parse_ui_resource_read_result(
            "ui://demo/card",
            &json!({
                "contents": [{
                    "uri": "ui://demo/card",
                    "mimeType": "text/html;profile=mcp-app",
                    "text": "<div>hello</div>"
                }]
            }),
        )
        .expect("valid html");
        assert_eq!(ok.bytes_len, "<div>hello</div>".len());
        assert_eq!(ok.mime_type, MCP_APP_MIME_TYPE);

        let bad_mime = parse_ui_resource_read_result(
            "ui://demo/card",
            &json!({
                "contents": [{
                    "uri": "ui://demo/card",
                    "mimeType": "application/javascript",
                    "text": "alert(1)"
                }]
            }),
        );
        assert!(bad_mime.unwrap_err().contains("MCP_UI_UNSUPPORTED_MIME"));

        let oversized = "x".repeat(MAX_MCP_UI_RESOURCE_BYTES + 1);
        let too_big = parse_ui_resource_read_result(
            "ui://demo/card",
            &json!({
                "contents": [{
                    "uri": "ui://demo/card",
                    "mimeType": "text/html;profile=mcp-app",
                    "text": oversized
                }]
            }),
        );
        assert!(too_big.unwrap_err().contains("MCP_UI_PAYLOAD_TOO_LARGE"));
    }

    #[test]
    fn http_loopback_mcp_probe_list_call_and_resources_read_work() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let server_handle = std::thread::spawn(move || {
            // 4 transactions x 3 HTTP requests each = 12 requests:
            // probe (tools/list), call (tools/call), resources/list, resources/read
            for _ in 0..12 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                let resp_body = if body.contains("\"initialize\"") {
                    assert!(
                        body.contains(MCP_UI_EXTENSION_CAPABILITY),
                        "initialize must advertise UI capability: {body}"
                    );
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "result": {
                            "protocolVersion": "2025-03-26",
                            "serverInfo": { "name": "test-eo-mcp", "version": "0.2.0" },
                            "capabilities": { "resources": {} }
                        }
                    })
                    .to_string()
                } else if body.contains("\"notifications/initialized\"") {
                    String::new()
                } else if body.contains("\"tools/list\"") {
                    json!({
                        "jsonrpc": "2.0",
                        "id": 2,
                        "result": {
                            "tools": [{
                                "name": "raster-echo",
                                "description": "Echo raster summary",
                                "annotations": { "readOnlyHint": true },
                                "_meta": {
                                    "ui": {
                                        "resourceUri": "ui://test-eo/raster-card",
                                        "displayMode": "inline"
                                    }
                                },
                                "inputSchema": {
                                    "type": "object",
                                    "properties": { "query": { "type": "string" } },
                                    "required": ["query"]
                                }
                            }]
                        }
                    })
                    .to_string()
                } else if body.contains("\"resources/list\"") {
                    json!({
                        "jsonrpc": "2.0",
                        "id": 2,
                        "result": {
                            "resources": [{
                                "uri": "ui://test-eo/raster-card",
                                "name": "Raster Card",
                                "mimeType": "text/html;profile=mcp-app"
                            }]
                        }
                    })
                    .to_string()
                } else if body.contains("\"resources/read\"") {
                    json!({
                        "jsonrpc": "2.0",
                        "id": 2,
                        "result": {
                            "contents": [{
                                "uri": "ui://test-eo/raster-card",
                                "mimeType": "text/html;profile=mcp-app",
                                "text": "<!doctype html><html><body><h1>Raster</h1></body></html>"
                            }]
                        }
                    })
                    .to_string()
                } else {
                    json!({
                        "jsonrpc": "2.0",
                        "id": 2,
                        "result": {
                            "content": [{ "type": "text", "text": "echoed /Users/alice/secret.tif -> ok" }],
                            "isError": false
                        }
                    })
                    .to_string()
                };
                let http_resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = stream.write_all(http_resp.as_bytes());
            }
        });

        let connector = CustomConnectorRecord {
            id: "loopback-eo".into(),
            name: "Loopback EO".into(),
            transport: "http".into(),
            endpoint: format!("http://{addr}/mcp"),
            description: "test".into(),
            enabled: true,
        };
        let probe = probe_connector_tools(&connector);
        assert!(probe.ok, "{probe:?}");
        assert_eq!(probe.server_name.as_deref(), Some("test-eo-mcp"));
        assert_eq!(probe.tools.len(), 1);
        assert_eq!(
            probe.tools[0].qualified_name,
            "mcp__loopback_eo__raster_echo"
        );
        assert_eq!(
            probe.tools[0].ui_resource_uri.as_deref(),
            Some("ui://test-eo/raster-card")
        );

        let tools = cached_active_extension_tools(std::slice::from_ref(&connector));
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].parameters["additionalProperties"], json!(false));

        let call_out = call_connector_tool(
            std::slice::from_ref(&connector),
            "mcp__loopback_eo__raster_echo",
            &json!({"query": "dem"}),
        )
        .expect("call routed");
        assert_eq!(call_out["ok"], true);
        assert_eq!(
            call_out["ui_card"]["resource_uri"],
            "ui://test-eo/raster-card"
        );
        assert_eq!(call_out["ui_card"]["connector_id"], "loopback-eo");
        let serialized = call_out.to_string();
        assert!(!serialized.contains("/Users/alice"), "{serialized}");

        let resources = list_connector_resources(&connector).expect("resources/list");
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].uri, "ui://test-eo/raster-card");

        let ui_res = read_connector_ui_resource(&connector, "ui://test-eo/raster-card")
            .expect("resources/read");
        assert!(ui_res.text.contains("<h1>Raster</h1>"));

        let _ = server_handle.join();
        invalidate_connector_cache(Some("loopback-eo"));
    }

    #[test]
    fn parse_tools_list_read_only_hint_is_fail_closed() {
        let parsed = parse_tools_list(
            "demo",
            &json!({
                "tools": [
                    {"name": "plain_tool"},
                    {"name": "safe_reader", "annotations": {"readOnlyHint": true}},
                    {"name": "contradictory_writer", "annotations": {"readOnlyHint": true, "destructiveHint": true}}
                ]
            }),
        );
        assert_eq!(parsed.len(), 3);
        assert!(!parsed[0].read_only_hint);
        assert!(parsed[1].read_only_hint);
        assert!(!parsed[2].read_only_hint);
    }

    #[test]
    fn is_connector_tool_read_only_is_cache_only_and_never_probes_on_tokio() {
        let conn = CustomConnectorRecord {
            id: "cache-only-ro-test".into(),
            name: "Cache Only Test".into(),
            transport: "http".into(),
            endpoint: "http://127.0.0.1:1/unreachable-mcp".into(),
            description: "test".into(),
            enabled: true,
        };
        let tool_name = "mcp__cache_only_ro_test__safe_reader";
        invalidate_connector_cache(Some(&conn.id));

        // 1. Cache miss inside Tokio runtime: must return false without panicking or probing.
        let miss_result = insar_agent_model::block_on(async {
            is_connector_tool_read_only(std::slice::from_ref(&conn), tool_name)
        });
        assert!(!miss_result, "cache miss must fail closed to false");

        // Seed a fresh cache entry with read_only_hint = true.
        let seeded_tool = McpToolInfo {
            name: "safe_reader".into(),
            qualified_name: tool_name.into(),
            description: "read only".into(),
            input_schema: json!({"type": "object"}),
            read_only_hint: true,
            ui_resource_uri: None,
            ui_display_mode: None,
        };
        if let Ok(mut guard) = cache().lock() {
            guard.insert(
                conn.id.clone(),
                CachedToolsEntry {
                    endpoint: conn.endpoint.clone(),
                    transport: "http".into(),
                    fetched_at: Instant::now(),
                    tools: vec![seeded_tool.clone()],
                },
            );
        }

        // 2. Fresh hit with matching endpoint & transport returns true.
        assert!(insar_agent_model::block_on(async {
            is_connector_tool_read_only(std::slice::from_ref(&conn), tool_name)
        }));

        // 3. Transport mismatch must fail closed to false.
        let mut wrong_transport = conn.clone();
        wrong_transport.transport = "stdio".into();
        assert!(!insar_agent_model::block_on(async {
            is_connector_tool_read_only(std::slice::from_ref(&wrong_transport), tool_name)
        }));

        // 4. Endpoint mismatch must fail closed to false.
        let mut wrong_endpoint = conn.clone();
        wrong_endpoint.endpoint = "http://127.0.0.1:2/other-mcp".into();
        assert!(!insar_agent_model::block_on(async {
            is_connector_tool_read_only(std::slice::from_ref(&wrong_endpoint), tool_name)
        }));

        // 5. Expired TTL must fail closed to false without spawning a probe.
        if let Ok(mut guard) = cache().lock() {
            guard.insert(
                conn.id.clone(),
                CachedToolsEntry {
                    endpoint: conn.endpoint.clone(),
                    transport: "http".into(),
                    fetched_at: Instant::now() - CACHE_TTL - Duration::from_secs(1),
                    tools: vec![seeded_tool],
                },
            );
        }
        assert!(!insar_agent_model::block_on(async {
            is_connector_tool_read_only(std::slice::from_ref(&conn), tool_name)
        }));

        invalidate_connector_cache(Some(&conn.id));
    }

    #[test]
    fn bounded_wire_readers_reject_oversized_payloads_before_allocation() {
        // HTTP bounded byte reader accepts exact ceiling and rejects ceiling + 1.
        let exact = vec![b'x'; 64];
        assert_eq!(read_bounded_bytes(exact.as_slice(), 64).unwrap().len(), 64);
        let over = std::io::repeat(b'x'); // Infinite stream proves we stop at max_bytes + 1!
        let err = read_bounded_bytes(over, 128).unwrap_err();
        assert!(err.contains("MCP_UI_PAYLOAD_TOO_LARGE"));

        // Stdio bounded line reader stops immediately on an infinite line without newline.
        let mut inf_reader = BufReader::new(std::io::repeat(b'A'));
        let line_err = read_bounded_line(&mut inf_reader, 128).unwrap_err();
        assert!(line_err.contains("MCP_UI_PAYLOAD_TOO_LARGE"));

        // Normal newline-delimited lines pass cleanly.
        let mut normal = BufReader::new(&b"{\"ok\":true}\r\n{\"n\":2}\n"[..]);
        assert_eq!(
            read_bounded_line(&mut normal, 128).unwrap().as_deref(),
            Some("{\"ok\":true}")
        );
        assert_eq!(
            read_bounded_line(&mut normal, 128).unwrap().as_deref(),
            Some("{\"n\":2}")
        );
        assert_eq!(read_bounded_line(&mut normal, 128).unwrap(), None);
    }

    #[test]
    fn strict_mcp_app_mime_and_uri_validation_rejects_bypass_vectors() {
        // Strict profile=mcp-app MIME checks
        assert!(normalize_mcp_app_mime(Some("text/html;profile=mcp-app")).is_ok());
        assert!(
            normalize_mcp_app_mime(Some("TEXT/HTML; profile=\"mcp-app\"; charset=utf-8")).is_ok()
        );
        assert!(normalize_mcp_app_mime(None).is_err());
        assert!(normalize_mcp_app_mime(Some("")).is_err());
        assert!(normalize_mcp_app_mime(Some("text/html")).is_err());
        assert!(normalize_mcp_app_mime(Some("text/html; charset=utf-8")).is_err());
        assert!(normalize_mcp_app_mime(Some("text/html; profile=other")).is_err());
        assert!(normalize_mcp_app_mime(Some("application/javascript")).is_err());

        // Strict ui:// URI validation (authority + percent-encoded traversal/control bytes)
        assert!(validate_ui_resource_uri("ui://eo-viz/coherence-chart").is_ok());
        for bad in [
            "ui:///etc/passwd",
            "ui://",
            "ui://?x=1",
            "ui://a/./b",
            "ui://a/../b",
            "ui://a/%2e%2e/b",
            "ui://a/%2E/b",
            "ui://a/%2f/b",
            "ui://a/%5c/b",
            "ui://a/%00",
            "ui://a/%0d%0a",
            "ui://a/%zz",
            "ui://a\\b",
            "https://example.com/app",
        ] {
            assert!(
                validate_ui_resource_uri(bad).is_err(),
                "expected URI to be rejected: {bad}"
            );
        }
    }

    #[test]
    fn initialize_protocol_version_fallback_params() {
        let primary = initialize_params();
        assert_eq!(primary["protocolVersion"], MCP_PROTOCOL_VERSION_PRIMARY);
        let fallback = initialize_params_with_version(MCP_PROTOCOL_VERSION_FALLBACK);
        assert_eq!(fallback["protocolVersion"], "2024-11-05");
        assert!(is_protocol_version_negotiation_error(
            "Unsupported protocolVersion"
        ));
        assert!(!is_protocol_version_negotiation_error("connection refused"));
    }

    #[test]
    fn call_connector_tool_for_connector_returns_raw_mcp_result_without_envelope() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            // Serve up to 3 requests (initialize, notifications/initialized, tools/call).
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req_text = String::from_utf8_lossy(&buf[..n]);
                let body = req_text.split("\r\n\r\n").nth(1).unwrap_or("").trim();
                let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                let method = parsed.get("method").and_then(Value::as_str).unwrap_or("");
                let id = parsed.get("id").cloned().unwrap_or(json!(1));
                let resp_body = if method == "initialize" {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": MCP_PROTOCOL_VERSION_PRIMARY,
                            "capabilities": {},
                            "serverInfo": { "name": "test-mcp", "version": "1.0" }
                        }
                    })
                    .to_string()
                } else if method == "tools/call" {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": "AOI ready" }],
                            "structuredContent": { "coherence": 0.87, "tiles": 4 },
                            "isError": false
                        }
                    })
                    .to_string()
                } else {
                    let resp =
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes());
                    continue;
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = stream.write_all(resp.as_bytes());
                if method == "tools/call" {
                    break;
                }
            }
        });

        let conn = CustomConnectorRecord {
            id: "conn-raw-result".to_owned(),
            name: "Raw Result MCP".to_owned(),
            endpoint: format!("http://127.0.0.1:{}/mcp", addr.port()),
            transport: "http".to_owned(),
            description: "test".to_owned(),
            enabled: true,
        };
        let out = call_connector_tool_for_connector(&conn, "inspect_aoi", &json!({ "id": "a1" }))
            .expect("raw tool call succeeds");
        let _ = server.join();

        assert_eq!(out["content"][0]["type"], "text");
        assert_eq!(out["content"][0]["text"], "AOI ready");
        assert_eq!(out["structuredContent"]["coherence"], 0.87);
        assert_eq!(out["structuredContent"]["tiles"], 4);
        assert_eq!(out["isError"], false);
        assert!(
            out.get("ok").is_none(),
            "must not wrap in agent trace envelope"
        );
        assert!(out.get("connector_id").is_none());
        assert!(out.get("result").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn stdio_session_drop_kills_grandchild_process_group_without_hanging() {
        let started = Instant::now();
        {
            let _session = StdioSession::spawn("sh -c 'sleep 30 & wait'")
                .expect("spawn sh with background grandchild");
            std::thread::sleep(Duration::from_millis(80));
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "dropping StdioSession must kill grandchild holding stdout and join reader thread promptly (elapsed={:?})",
            started.elapsed()
        );
    }
}
