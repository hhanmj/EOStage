//! MCP Apps (`ui://`) Host Runtime:
//! - Bounded 120s LRU cache for `ui://` HTML resources (`<= 32` entries, `<= 16 MiB` total).
//! - Server-side HTML sanitizer & strict Content-Security-Policy (CSP) injector with
//!   128-bit cryptographic per-mount nonce (`ring::rand::SystemRandom`).
//! - Mount session registry, per-mount rate limiter, strict same-connector tool isolation,
//!   and `PermissionMode`-gated `ui/call-tool` approval pipeline.

use insar_agent::permission::{decide_with_cap_and_taint, PermissionMode, Step, Tier, Verdict};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::application::CustomConnectorRecord;
use crate::mcp_client::{self, McpResourceContent, MAX_MCP_UI_RESOURCE_BYTES, MCP_APP_MIME_TYPE};

pub const UI_CACHE_TTL: Duration = Duration::from_secs(120);
pub const UI_CACHE_MAX_ENTRIES: usize = 32;
pub const UI_CACHE_MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ACTIVE_MOUNTS: usize = 128;
pub const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(10);
pub const RATE_LIMIT_MAX_CALLS_PER_WINDOW: usize = 20;
pub const RATE_LIMIT_MAX_CONCURRENT: usize = 4;
pub const APPROVAL_TTL: Duration = Duration::from_secs(300);

/// Built-in EOStage tool names that an MCP App `ui/call-tool` must NEVER be
/// allowed to invoke (strict same-connector isolation).
const RESERVED_BUILTIN_TOOL_NAMES: &[&str] = &[
    "create_task",
    "search_start",
    "search_progress",
    "working_aoi_set",
    "map_workspace_action",
    "export_local_table",
    "write_local_document",
    "export_spatial_vector",
    "gis_local_process",
    "gis_raster_process",
    "gis_vector_process",
    "gee_run_script",
    "skill_read",
    "ask_user_question",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpUiResourceMountResponse {
    pub mount_token: String,
    pub nonce: String,
    pub connector_id: String,
    pub resource_uri: String,
    pub mime_type: String,
    pub html: String,
    pub csp: String,
    pub from_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum McpAppCallStatus {
    Executed,
    ApprovalRequired,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpAppCallToolResponse {
    pub status: McpAppCallStatus,
    pub connector_id: String,
    pub tool_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

/// Generates a 128-bit cryptographically random lowercase hex nonce (32 hex chars).
pub fn generate_nonce_hex_128() -> Result<String, String> {
    let rng = SystemRandom::new();
    let mut buf = [0u8; 16];
    rng.fill(&mut buf)
        .map_err(|_| "MCP_APP_NONCE_RNG_ERROR".to_owned())?;
    let mut out = String::with_capacity(32);
    for byte in buf {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

/// Builds the strict Content-Security-Policy header injected into every MCP App
/// `srcdoc` document. External network access (`connect-src 'none'`), framing
/// (`frame-src 'none'`, `frame-ancestors 'none'`), form posts (`form-action 'none'`),
/// and `<base>` overrides (`base-uri 'none'`) are unconditionally blocked.
pub fn build_mcp_app_csp(nonce: &str) -> String {
    format!(
        "default-src 'none'; script-src 'unsafe-inline' 'nonce-{nonce}'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; media-src 'none'; object-src 'none'; frame-src 'none'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'"
    )
}

/// Strips dangerous `<base ...>`, `</base>`, `<meta http-equiv="refresh" ...>`,
/// and `<meta http-equiv="Content-Security-Policy..." ...>` tags from raw HTML
/// without corrupting surrounding markup.
pub fn strip_dangerous_html_tags(raw_html: &str) -> String {
    let mut out = String::with_capacity(raw_html.len());
    let bytes = raw_html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(tag_end) = find_html_tag_end(raw_html, i) {
                let tag_slice = &raw_html[i..=tag_end];
                if should_strip_tag(tag_slice) {
                    i = tag_end + 1;
                    continue;
                }
                out.push_str(tag_slice);
                i = tag_end + 1;
                continue;
            }
        }
        let ch = raw_html[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn find_html_tag_end(src: &str, start: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut idx = start + 1;
    let mut quote: Option<u8> = None;
    while idx < bytes.len() {
        let b = bytes[idx];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    return Some(idx);
                }
            }
        }
        idx += 1;
    }
    None
}

fn should_strip_tag(tag_slice: &str) -> bool {
    let inner = tag_slice
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    if inner.is_empty() {
        return false;
    }
    let lower = inner.to_ascii_lowercase();
    let is_closing = lower.starts_with('/');
    let after_slash = if is_closing {
        lower[1..].trim_start()
    } else {
        lower.as_str()
    };
    let tag_name: String = after_slash
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ':')
        .collect();

    if tag_name == "base" {
        return true;
    }
    if !is_closing && tag_name == "meta" {
        if let Some(val) = extract_attr_value_lower(&lower, "http-equiv") {
            let norm = val.trim();
            if norm == "refresh"
                || norm == "content-security-policy"
                || norm == "content-security-policy-report-only"
            {
                return true;
            }
        }
    }
    false
}

fn extract_attr_value_lower(lower_tag_inner: &str, attr_name: &str) -> Option<String> {
    let bytes = lower_tag_inner.as_bytes();
    let mut pos = 0usize;
    while let Some(found) = lower_tag_inner[pos..].find(attr_name) {
        let abs = pos + found;
        let before_ok = abs == 0 || bytes[abs - 1].is_ascii_whitespace() || bytes[abs - 1] == b'/';
        let after_idx = abs + attr_name.len();
        if before_ok && after_idx < bytes.len() {
            let rest = lower_tag_inner[after_idx..].trim_start();
            if let Some(after_eq) = rest.strip_prefix('=') {
                let val_start = after_eq.trim_start();
                if let Some(q) = val_start.chars().next().filter(|c| *c == '"' || *c == '\'') {
                    let after_q = &val_start[1..];
                    if let Some(end_q) = after_q.find(q) {
                        return Some(after_q[..end_q].to_owned());
                    }
                } else {
                    let token: String = val_start
                        .chars()
                        .take_while(|c| !c.is_whitespace() && *c != '/' && *c != '>')
                        .collect();
                    return Some(token);
                }
            }
        }
        pos = abs + attr_name.len();
    }
    None
}

/// Sanitizes raw MCP App HTML and injects the strict CSP `<meta>` tag and
/// 128-bit per-mount nonce metadata.
pub fn sanitize_and_wrap_mcp_app_html(
    raw_html: &str,
    nonce: &str,
) -> Result<(String, String), String> {
    if raw_html.len() > MAX_MCP_UI_RESOURCE_BYTES {
        return Err(format!(
            "MCP_UI_PAYLOAD_TOO_LARGE: {} bytes exceeds {} byte cap",
            raw_html.len(),
            MAX_MCP_UI_RESOURCE_BYTES
        ));
    }
    if nonce.len() != 32 || !nonce.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("MCP_APP_INVALID_NONCE".to_owned());
    }
    let stripped = strip_dangerous_html_tags(raw_html);
    let csp = build_mcp_app_csp(nonce);
    let injected_head = format!(
        "<meta charset=\"utf-8\" />\n<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\" />\n<meta name=\"eostage-mcp-nonce\" content=\"{nonce}\" />\n<script nonce=\"{nonce}\">Object.defineProperty(window,\"__EOSTAGE_MCP_NONCE__\",{{value:\"{nonce}\",writable:false,configurable:false}});</script>"
    );

    let lower = stripped.to_ascii_lowercase();
    let wrapped = if let Some(head_pos) = lower.find("<head") {
        if let Some(head_end) = find_html_tag_end(&stripped, head_pos) {
            let mut buf = String::with_capacity(stripped.len() + injected_head.len() + 2);
            buf.push_str(&stripped[..=head_end]);
            buf.push('\n');
            buf.push_str(&injected_head);
            buf.push('\n');
            buf.push_str(&stripped[head_end + 1..]);
            buf
        } else {
            format!(
                "<!DOCTYPE html><html><head>{injected_head}</head><body>{stripped}</body></html>"
            )
        }
    } else if let Some(html_pos) = lower.find("<html") {
        if let Some(html_end) = find_html_tag_end(&stripped, html_pos) {
            let mut buf = String::with_capacity(stripped.len() + injected_head.len() + 16);
            buf.push_str(&stripped[..=html_end]);
            buf.push_str("\n<head>\n");
            buf.push_str(&injected_head);
            buf.push_str("\n</head>\n");
            buf.push_str(&stripped[html_end + 1..]);
            buf
        } else {
            format!(
                "<!DOCTYPE html><html><head>{injected_head}</head><body>{stripped}</body></html>"
            )
        }
    } else {
        format!("<!DOCTYPE html><html><head>{injected_head}</head><body>{stripped}</body></html>")
    };

    Ok((wrapped, csp))
}

/// Validates that a `ui/call-tool` invocation strictly targets a tool belonging
/// to the same connector that owns the mounted `ui://` iframe, and never targets
/// another connector or a built-in EOStage tool.
pub fn validate_same_connector_tool_call(
    mount_connector_id: &str,
    requested_connector_id: &str,
    requested_tool_name: &str,
) -> Result<String, String> {
    if requested_connector_id.trim() != mount_connector_id.trim() {
        return Err(format!(
            "MCP_APP_CROSS_CONNECTOR_DENIED: mounted connector '{}' cannot invoke connector '{}'",
            mount_connector_id, requested_connector_id
        ));
    }
    let tool = requested_tool_name.trim();
    if tool.is_empty() || tool.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("MCP_APP_INVALID_TOOL_NAME".to_owned());
    }
    let lower = tool.to_ascii_lowercase();
    if RESERVED_BUILTIN_TOOL_NAMES.contains(&lower.as_str()) {
        return Err(format!(
            "MCP_APP_BUILTIN_TOOL_DENIED: built-in tool '{}' cannot be called from an MCP App",
            tool
        ));
    }
    if let Some(rest) = tool.strip_prefix("mcp__") {
        let Some((conn_prefix, raw_name)) = rest.split_once("__") else {
            return Err("MCP_APP_INVALID_QUALIFIED_TOOL".to_owned());
        };
        let expected_prefix = mcp_client::qualify_mcp_tool_name(mount_connector_id, "x");
        let expected_conn = expected_prefix
            .strip_prefix("mcp__")
            .and_then(|s| s.strip_suffix("__x"))
            .unwrap_or("");
        if conn_prefix != expected_conn || raw_name.is_empty() {
            return Err(format!(
                "MCP_APP_CROSS_CONNECTOR_DENIED: qualified tool '{}' does not belong to connector '{}'",
                tool, mount_connector_id
            ));
        }
        return Ok(raw_name.to_owned());
    }
    Ok(tool.to_owned())
}

/// Evaluates EOStage's `PermissionMode` gate for an MCP App `ui/call-tool` request.
/// Read-only tools (verified via `annotations.readOnlyHint == true && destructiveHint != true`)
/// execute directly (`Verdict::Direct`). Any unannotated or mutating tool is mapped to
/// `Tier::Confirm` + `[Step::Unmapped]` with `web_tainted = true`, which ALWAYS requires
/// explicit user approval (`Verdict::Card`) regardless of `PermissionMode`.
pub fn evaluate_ui_tool_permission(mode: PermissionMode, is_read_only: bool) -> Verdict {
    let tier = if is_read_only {
        Tier::Read
    } else {
        Tier::Confirm
    };
    decide_with_cap_and_taint(mode, tier, &[Step::Unmapped], None, true)
}

#[derive(Debug, Clone)]
struct CachedUiEntry {
    content: McpResourceContent,
    inserted_at: Instant,
    last_accessed: Instant,
}

#[derive(Debug, Default)]
pub struct McpUiResourceCache {
    entries: HashMap<(String, String), CachedUiEntry>,
    total_bytes: usize,
}

impl McpUiResourceCache {
    pub fn get(
        &mut self,
        connector_id: &str,
        resource_uri: &str,
        now: Instant,
    ) -> Option<McpResourceContent> {
        let key = (connector_id.to_owned(), resource_uri.to_owned());
        if let Some(entry) = self.entries.get(&key) {
            if now.saturating_duration_since(entry.inserted_at) >= UI_CACHE_TTL {
                let removed = self.entries.remove(&key);
                if let Some(r) = removed {
                    self.total_bytes = self.total_bytes.saturating_sub(r.content.bytes_len);
                }
                return None;
            }
        }
        let entry = self.entries.get_mut(&key)?;
        entry.last_accessed = now;
        Some(entry.content.clone())
    }

    pub fn insert(
        &mut self,
        connector_id: &str,
        resource_uri: &str,
        content: McpResourceContent,
        now: Instant,
    ) {
        if content.bytes_len > UI_CACHE_MAX_TOTAL_BYTES {
            return;
        }
        self.evict_expired(now);
        let key = (connector_id.to_owned(), resource_uri.to_owned());
        if let Some(prev) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.content.bytes_len);
        }
        while self.entries.len() >= UI_CACHE_MAX_ENTRIES
            || self.total_bytes.saturating_add(content.bytes_len) > UI_CACHE_MAX_TOTAL_BYTES
        {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_accessed)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.content.bytes_len);
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(content.bytes_len);
        self.entries.insert(
            key,
            CachedUiEntry {
                content,
                inserted_at: now,
                last_accessed: now,
            },
        );
    }

    pub fn invalidate_connector(&mut self, connector_id: Option<&str>) {
        match connector_id {
            Some(cid) => {
                self.entries.retain(|(k_cid, _), entry| {
                    if k_cid == cid {
                        self.total_bytes = self.total_bytes.saturating_sub(entry.content.bytes_len);
                        false
                    } else {
                        true
                    }
                });
            }
            None => {
                self.entries.clear();
                self.total_bytes = 0;
            }
        }
    }

    fn evict_expired(&mut self, now: Instant) {
        self.entries.retain(|_, entry| {
            if now.saturating_duration_since(entry.inserted_at) >= UI_CACHE_TTL {
                self.total_bytes = self.total_bytes.saturating_sub(entry.content.bytes_len);
                false
            } else {
                true
            }
        });
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

#[derive(Debug, Clone)]
struct McpAppMountSession {
    connector_id: String,
    #[allow(dead_code)]
    resource_uri: String,
    #[allow(dead_code)]
    session_id: Option<String>,
    last_used: Instant,
    call_timestamps: VecDeque<Instant>,
    in_flight: usize,
}

#[derive(Debug, Clone)]
struct PendingUiToolApproval {
    mount_token: String,
    connector_id: String,
    tool_name: String,
    arguments: Value,
    created_at: Instant,
}

#[derive(Debug, Default)]
struct McpAppHostInner {
    cache: McpUiResourceCache,
    mounts: HashMap<String, McpAppMountSession>,
    pending_approvals: HashMap<String, PendingUiToolApproval>,
}

/// Managed Tauri state for the MCP Apps host runtime.
#[derive(Debug, Default)]
pub struct McpAppHostState {
    inner: Mutex<McpAppHostInner>,
}

impl McpAppHostState {
    /// Reads (with 120s bounded LRU cache), sanitizes, wraps with strict CSP +
    /// 128-bit cryptographic nonce, and registers a mount session for a `ui://` resource.
    pub fn mount_ui_resource(
        &self,
        connector: &CustomConnectorRecord,
        resource_uri: &str,
        session_id: Option<String>,
    ) -> Result<McpUiResourceMountResponse, String> {
        let valid_uri = mcp_client::validate_ui_resource_uri(resource_uri)?;
        let now = Instant::now();

        let cached = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "MCP_APP_STATE_LOCK_ERROR".to_owned())?;
            guard.cache.get(&connector.id, &valid_uri, now)
        };

        let (content, from_cache) = match cached {
            Some(c) => (c, true),
            None => {
                let fetched = mcp_client::read_connector_ui_resource(connector, &valid_uri)?;
                if let Ok(mut guard) = self.inner.lock() {
                    guard
                        .cache
                        .insert(&connector.id, &valid_uri, fetched.clone(), Instant::now());
                }
                (fetched, false)
            }
        };

        let nonce = generate_nonce_hex_128()?;
        let mount_token = generate_nonce_hex_128()?;
        let (html, csp) = sanitize_and_wrap_mcp_app_html(&content.text, &nonce)?;

        {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "MCP_APP_STATE_LOCK_ERROR".to_owned())?;
            while guard.mounts.len() >= MAX_ACTIVE_MOUNTS {
                let Some(oldest) = guard
                    .mounts
                    .iter()
                    .min_by_key(|(_, m)| m.last_used)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                guard.mounts.remove(&oldest);
            }
            guard.mounts.insert(
                mount_token.clone(),
                McpAppMountSession {
                    connector_id: connector.id.clone(),
                    resource_uri: valid_uri.clone(),
                    session_id,
                    last_used: Instant::now(),
                    call_timestamps: VecDeque::new(),
                    in_flight: 0,
                },
            );
        }

        Ok(McpUiResourceMountResponse {
            mount_token,
            nonce,
            connector_id: connector.id.clone(),
            resource_uri: valid_uri,
            mime_type: if content.mime_type.is_empty() {
                MCP_APP_MIME_TYPE.to_owned()
            } else {
                content.mime_type
            },
            html,
            csp,
            from_cache,
        })
    }

    /// Handles a `ui/call-tool` request from a mounted MCP App iframe.
    /// Enforces:
    /// 1. Valid `mount_token`
    /// 2. Strict same-connector isolation (`requested_connector_id == mount.connector_id`)
    /// 3. Per-mount rate limits (`<= 20` calls / 10s, `<= 4` concurrent)
    /// 4. EOStage `PermissionMode` gating (read-only executes directly; mutating/unknown
    ///    returns `ApprovalRequired` with a single-use `approval_id`).
    pub fn request_ui_tool_call(
        &self,
        mount_token: &str,
        requested_connector_id: &str,
        requested_tool_name: &str,
        arguments: Value,
        permission_mode: PermissionMode,
        connector: &CustomConnectorRecord,
    ) -> Result<McpAppCallToolResponse, String> {
        let now = Instant::now();
        let raw_tool_name = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "MCP_APP_STATE_LOCK_ERROR".to_owned())?;
            let Some(mount) = guard.mounts.get_mut(mount_token) else {
                return Err("MCP_APP_UNKNOWN_MOUNT_TOKEN".to_owned());
            };
            let normalized = validate_same_connector_tool_call(
                &mount.connector_id,
                requested_connector_id,
                requested_tool_name,
            )?;
            if connector.id != mount.connector_id {
                return Err("MCP_APP_CROSS_CONNECTOR_DENIED".to_owned());
            }
            mount.last_used = now;
            while mount
                .call_timestamps
                .front()
                .is_some_and(|ts| now.saturating_duration_since(*ts) >= RATE_LIMIT_WINDOW)
            {
                mount.call_timestamps.pop_front();
            }
            if mount.call_timestamps.len() >= RATE_LIMIT_MAX_CALLS_PER_WINDOW {
                return Err("MCP_APP_RATE_LIMITED".to_owned());
            }
            if mount.in_flight >= RATE_LIMIT_MAX_CONCURRENT {
                return Err("MCP_APP_CONCURRENCY_LIMITED".to_owned());
            }
            mount.call_timestamps.push_back(now);
            normalized
        };

        let is_read_only = mcp_client::is_tool_read_only_for_connector(connector, &raw_tool_name);
        let verdict = evaluate_ui_tool_permission(permission_mode, is_read_only);

        match verdict {
            Verdict::Direct | Verdict::Auto => {
                self.execute_with_inflight_guard(mount_token, connector, &raw_tool_name, &arguments)
            }
            Verdict::Refuse => Ok(McpAppCallToolResponse {
                status: McpAppCallStatus::Rejected,
                connector_id: connector.id.clone(),
                tool_name: raw_tool_name,
                approval_id: None,
                reason: Some("PERMISSION_REFUSED".to_owned()),
                result: None,
            }),
            Verdict::Card { .. } => {
                let approval_id = generate_nonce_hex_128()?;
                let mut guard = self
                    .inner
                    .lock()
                    .map_err(|_| "MCP_APP_STATE_LOCK_ERROR".to_owned())?;
                guard
                    .pending_approvals
                    .retain(|_, p| now.saturating_duration_since(p.created_at) < APPROVAL_TTL);
                guard.pending_approvals.insert(
                    approval_id.clone(),
                    PendingUiToolApproval {
                        mount_token: mount_token.to_owned(),
                        connector_id: connector.id.clone(),
                        tool_name: raw_tool_name.clone(),
                        arguments,
                        created_at: now,
                    },
                );
                Ok(McpAppCallToolResponse {
                    status: McpAppCallStatus::ApprovalRequired,
                    connector_id: connector.id.clone(),
                    tool_name: raw_tool_name,
                    approval_id: Some(approval_id),
                    reason: Some("TOOL_REQUIRES_CONFIRM".to_owned()),
                    result: None,
                })
            }
        }
    }

    /// Resolves a previously gated `ui/call-tool` approval after explicit user action.
    pub fn resolve_ui_tool_approval<F>(
        &self,
        approval_id: &str,
        approved: bool,
        resolve_connector: F,
    ) -> Result<McpAppCallToolResponse, String>
    where
        F: FnOnce(&str) -> Result<CustomConnectorRecord, String>,
    {
        let now = Instant::now();
        let pending = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "MCP_APP_STATE_LOCK_ERROR".to_owned())?;
            guard
                .pending_approvals
                .retain(|_, p| now.saturating_duration_since(p.created_at) < APPROVAL_TTL);
            guard
                .pending_approvals
                .remove(approval_id)
                .ok_or_else(|| "MCP_APP_APPROVAL_NOT_FOUND_OR_EXPIRED".to_owned())?
        };

        if !approved {
            return Ok(McpAppCallToolResponse {
                status: McpAppCallStatus::Rejected,
                connector_id: pending.connector_id,
                tool_name: pending.tool_name,
                approval_id: Some(approval_id.to_owned()),
                reason: Some("USER_REJECTED".to_owned()),
                result: None,
            });
        }

        let connector = resolve_connector(&pending.connector_id)?;
        self.execute_with_inflight_guard(
            &pending.mount_token,
            &connector,
            &pending.tool_name,
            &pending.arguments,
        )
    }

    fn execute_with_inflight_guard(
        &self,
        mount_token: &str,
        connector: &CustomConnectorRecord,
        raw_tool_name: &str,
        arguments: &Value,
    ) -> Result<McpAppCallToolResponse, String> {
        {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "MCP_APP_STATE_LOCK_ERROR".to_owned())?;
            if let Some(mount) = guard.mounts.get_mut(mount_token) {
                if mount.in_flight >= RATE_LIMIT_MAX_CONCURRENT {
                    return Err("MCP_APP_CONCURRENCY_LIMITED".to_owned());
                }
                mount.in_flight += 1;
            }
        }

        let call_outcome =
            mcp_client::call_connector_tool_for_connector(connector, raw_tool_name, arguments);

        if let Ok(mut guard) = self.inner.lock() {
            if let Some(mount) = guard.mounts.get_mut(mount_token) {
                mount.in_flight = mount.in_flight.saturating_sub(1);
            }
        }

        let result = call_outcome?;
        Ok(McpAppCallToolResponse {
            status: McpAppCallStatus::Executed,
            connector_id: connector.id.clone(),
            tool_name: raw_tool_name.to_owned(),
            approval_id: None,
            reason: None,
            result: Some(result),
        })
    }

    pub fn invalidate_cache(&self, connector_id: Option<&str>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.cache.invalidate_connector(connector_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nonce_is_128_bit_hex_and_unique() {
        let a = generate_nonce_hex_128().expect("nonce a");
        let b = generate_nonce_hex_128().expect("nonce b");
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn sanitize_and_wrap_strips_dangerous_tags_and_injects_strict_csp() {
        let nonce = "0123456789abcdef0123456789abcdef";
        let raw = r#"<!DOCTYPE html>
<html>
<head>
  <BASE href="/override/">
  <meta http-equiv="Refresh" content="0;url=/redirect">
  <meta http-equiv='Content-Security-Policy' content="default-src * 'unsafe-eval'">
  <title>Card</title>
</head>
<body><div id="app">ok</div></body>
</html>"#;

        let (wrapped, csp) = sanitize_and_wrap_mcp_app_html(raw, nonce).expect("wrap");
        assert!(!wrapped.to_ascii_lowercase().contains("<base"));
        assert!(!wrapped
            .to_ascii_lowercase()
            .contains("http-equiv=\"refresh\""));
        assert!(!wrapped.contains("unsafe-eval"));
        assert!(csp.contains("default-src 'none'"));
        assert!(csp.contains(&format!("'nonce-{nonce}'")));
        assert!(csp.contains("connect-src 'none'"));
        assert!(csp.contains("form-action 'none'"));
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(wrapped.contains(&csp));
        assert!(wrapped.contains("__EOSTAGE_MCP_NONCE__"));
        assert!(wrapped.contains("<div id=\"app\">ok</div>"));
    }

    #[test]
    fn sanitize_and_wrap_rejects_oversized_html() {
        let nonce = "0123456789abcdef0123456789abcdef";
        let big = "a".repeat(MAX_MCP_UI_RESOURCE_BYTES + 1);
        let err = sanitize_and_wrap_mcp_app_html(&big, nonce).unwrap_err();
        assert!(err.contains("MCP_UI_PAYLOAD_TOO_LARGE"));
    }

    #[test]
    fn ui_resource_cache_enforces_ttl_and_lru_bounds() {
        let mut cache = McpUiResourceCache::default();
        let t0 = Instant::now();
        for i in 0..(UI_CACHE_MAX_ENTRIES + 5) {
            let uri = format!("ui://demo/card-{i}");
            cache.insert(
                "demo",
                &uri,
                McpResourceContent {
                    uri: uri.clone(),
                    mime_type: MCP_APP_MIME_TYPE.into(),
                    text: "<div>ok</div>".into(),
                    bytes_len: 13,
                },
                t0 + Duration::from_millis(i as u64),
            );
        }
        assert_eq!(cache.len(), UI_CACHE_MAX_ENTRIES);
        assert!(cache
            .get("demo", "ui://demo/card-0", t0 + Duration::from_secs(1))
            .is_none());
        assert!(cache
            .get(
                "demo",
                &format!("ui://demo/card-{}", UI_CACHE_MAX_ENTRIES + 4),
                t0 + Duration::from_secs(1)
            )
            .is_some());

        // Expired entry must miss after 120s TTL
        assert!(cache
            .get(
                "demo",
                &format!("ui://demo/card-{}", UI_CACHE_MAX_ENTRIES + 4),
                t0 + UI_CACHE_TTL + Duration::from_secs(5)
            )
            .is_none());
        assert!(cache.total_bytes() <= UI_CACHE_MAX_TOTAL_BYTES);
    }

    #[test]
    fn same_connector_isolation_blocks_cross_connector_and_builtin_tools() {
        assert_eq!(
            validate_same_connector_tool_call("eo-map", "eo-map", "inspect_tile").unwrap(),
            "inspect_tile"
        );
        assert_eq!(
            validate_same_connector_tool_call("eo-map", "eo-map", "mcp__eo_map__inspect_tile")
                .unwrap(),
            "inspect_tile"
        );
        assert!(
            validate_same_connector_tool_call("eo-map", "other-conn", "inspect_tile")
                .unwrap_err()
                .contains("MCP_APP_CROSS_CONNECTOR_DENIED")
        );
        assert!(validate_same_connector_tool_call(
            "eo-map",
            "eo-map",
            "mcp__other_conn__inspect_tile"
        )
        .unwrap_err()
        .contains("MCP_APP_CROSS_CONNECTOR_DENIED"));
        for builtin in ["create_task", "export_local_table", "gis_local_process"] {
            assert!(
                validate_same_connector_tool_call("eo-map", "eo-map", builtin)
                    .unwrap_err()
                    .contains("MCP_APP_BUILTIN_TOOL_DENIED"),
                "built-in tool {builtin} must be blocked"
            );
        }
    }

    #[test]
    fn permission_gate_requires_approval_for_mutating_tools_in_all_modes() {
        for mode in [
            PermissionMode::ConfirmChanges,
            PermissionMode::AutoApprove,
            PermissionMode::FullAccess,
        ] {
            assert_eq!(evaluate_ui_tool_permission(mode, true), Verdict::Direct);
            assert!(
                matches!(
                    evaluate_ui_tool_permission(mode, false),
                    Verdict::Card { .. }
                ),
                "mutating/unannotated ui/call-tool must require approval in mode {mode:?}"
            );
        }
    }

    #[test]
    fn host_state_gates_mutating_ui_tool_call_and_respects_rejection() {
        let host = McpAppHostState::default();
        let conn = CustomConnectorRecord {
            id: "test-conn".into(),
            name: "Test".into(),
            transport: "stdio".into(),
            endpoint: "unused-stdio-cmd".into(),
            description: "test".into(),
            enabled: true,
        };
        let mount_token = generate_nonce_hex_128().unwrap();
        {
            let mut guard = host.inner.lock().unwrap();
            guard.mounts.insert(
                mount_token.clone(),
                McpAppMountSession {
                    connector_id: conn.id.clone(),
                    resource_uri: "ui://test-conn/card".into(),
                    session_id: Some("sess-1".into()),
                    last_used: Instant::now(),
                    call_timestamps: VecDeque::new(),
                    in_flight: 0,
                },
            );
        }

        // Cross-connector call is rejected immediately
        let cross_err = host
            .request_ui_tool_call(
                &mount_token,
                "other-conn",
                "write_file",
                json!({}),
                PermissionMode::FullAccess,
                &conn,
            )
            .unwrap_err();
        assert!(cross_err.contains("MCP_APP_CROSS_CONNECTOR_DENIED"));

        // Unannotated tool in same connector requires approval (never bypasses PermissionMode)
        let resp = host
            .request_ui_tool_call(
                &mount_token,
                "test-conn",
                "mutate_scene",
                json!({"id": "s1"}),
                PermissionMode::FullAccess,
                &conn,
            )
            .expect("approval required response");
        assert_eq!(resp.status, McpAppCallStatus::ApprovalRequired);
        let approval_id = resp.approval_id.expect("approval id issued");

        // User rejects -> Rejected status, no tool executed
        let rejected = host
            .resolve_ui_tool_approval(&approval_id, false, |_| Ok(conn.clone()))
            .expect("rejected");
        assert_eq!(rejected.status, McpAppCallStatus::Rejected);

        // Reusing the same approval_id fails
        assert!(host
            .resolve_ui_tool_approval(&approval_id, true, |_| Ok(conn.clone()))
            .is_err());
    }
}
