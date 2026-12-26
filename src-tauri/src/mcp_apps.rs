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
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
pub const MAX_PENDING_APPROVALS_TOTAL: usize = 64;
pub const MAX_PENDING_APPROVALS_PER_MOUNT: usize = 4;
pub const MAX_UI_TOOL_ARGUMENTS_BYTES: usize = 64 * 1024;
pub const SANDBOX_DOC_TTL: Duration = Duration::from_secs(1800);
const SANDBOX_HTTP_IO_TIMEOUT: Duration = Duration::from_secs(2);
const SANDBOX_HTTP_MAX_REQ_BYTES: usize = 4096;
const SANDBOX_ROUTE_PREFIX: &str = "/mcp-app-frame/";
const MAX_AUDIT_LOG_ENTRIES: usize = 256;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_url: Option<String>,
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

/// Builds the strict Content-Security-Policy `<meta>` directive injected at byte 0
/// of every MCP App `srcdoc` document.
///
/// Per CSP2/3 §6.6.2, `script-src` uses `'unsafe-inline'` WITHOUT `'nonce-...'` so
/// legitimate third-party MCP App inline scripts execute inside the opaque-origin
/// sandboxed iframe while external scripts, network requests (`connect-src 'none'`),
/// form submissions (`form-action 'none'`), nested frames (`frame-src 'none'`),
/// and `<base>` overrides (`base-uri 'none'`) remain unconditionally blocked.
/// `frame-ancestors` is intentionally omitted because `<meta>` CSP ignores it.
pub fn build_mcp_app_csp() -> String {
    "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; media-src 'none'; object-src 'none'; frame-src 'none'; form-action 'none'; base-uri 'none'".to_owned()
}

/// HTML5 RAWTEXT/RCDATA elements whose contents must be copied verbatim until
/// their matching closing tag so embedded `<meta>`/`<base>` text in JS/CSS
/// is never misparsed as markup. (`title` is intentionally excluded because
/// `<svg><title>` parses child markup in HTML5 foreign-content mode.)
const RAWTEXT_ELEMENTS: &[&str] = &[
    "script", "style", "textarea", "xmp", "iframe", "noembed", "noframes",
];

fn is_html_tag_boundary(b: u8) -> bool {
    b.is_ascii_whitespace() || b == b'/' || b == b'>'
}

/// Decodes HTML5 decimal/hex character references and common ASCII named entities
/// so entity-obfuscated attribute names/values (e.g. `http&#x2d;equiv`) cannot
/// bypass sanitization.
fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi_rel) = input[i + 1..].find(';') {
                let entity = &input[i + 1..i + 1 + semi_rel];
                if !entity.is_empty() && entity.len() <= 16 {
                    let decoded: Option<char> = if let Some(hex) = entity
                        .strip_prefix("#x")
                        .or_else(|| entity.strip_prefix("#X"))
                    {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else if let Some(dec) = entity.strip_prefix('#') {
                        dec.parse::<u32>().ok().and_then(char::from_u32)
                    } else {
                        match entity.to_ascii_lowercase().as_str() {
                            "amp" => Some('&'),
                            "lt" => Some('<'),
                            "gt" => Some('>'),
                            "quot" => Some('"'),
                            "apos" => Some('\''),
                            "colon" => Some(':'),
                            "hyphen" | "dash" => Some('-'),
                            "tab" => Some('\t'),
                            "newline" => Some('\n'),
                            _ => None,
                        }
                    };
                    if let Some(ch) = decoded {
                        if ch != '\0' {
                            out.push(ch);
                        }
                        i += semi_rel + 2;
                        continue;
                    }
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Parses HTML attributes from the portion of a start tag after the tag name.
fn parse_html_attributes(attr_src: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = attr_src.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let raw_name = &attr_src[name_start..i];
        let norm_name: String = decode_html_entities(raw_name)
            .chars()
            .filter(|c| !c.is_ascii_whitespace() && !c.is_control())
            .map(|c| c.to_ascii_lowercase())
            .collect();

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let val = &attr_src[val_start..i];
                if i < bytes.len() && bytes[i] == q {
                    i += 1;
                }
                decode_html_entities(val)
            } else {
                let val_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                decode_html_entities(&attr_src[val_start..i])
            }
        } else {
            String::new()
        };
        attrs.push((norm_name, value));
    }
    attrs
}

fn find_html_tag_end(src: &str, start: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut idx = start + 1;
    let mut quote: Option<u8> = None;
    let mut expect_attr_val = false;
    while idx < bytes.len() {
        let b = bytes[idx];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'>' {
                    return Some(idx);
                } else if expect_attr_val {
                    if b.is_ascii_whitespace() {
                        // stay in before-attribute-value state
                    } else if b == b'"' || b == b'\'' {
                        quote = Some(b);
                        expect_attr_val = false;
                    } else {
                        expect_attr_val = false;
                    }
                } else if b == b'=' {
                    expect_attr_val = true;
                }
            }
        }
        idx += 1;
    }
    None
}

/// Finds the end byte index (inclusive of `>`) of the matching closing tag for a
/// RAWTEXT element (e.g. `</script>`), respecting tag name boundaries.
fn find_rawtext_close_end(src: &str, from: usize, tag_name: &str) -> Option<usize> {
    let bytes = src.as_bytes();
    let target = tag_name.as_bytes();
    let mut i = from;
    while i + 2 + target.len() <= bytes.len() {
        if bytes[i] == b'<' && bytes[i + 1] == b'/' {
            let name_start = i + 2;
            let name_end = name_start + target.len();
            if bytes[name_start..name_end].eq_ignore_ascii_case(target)
                && (name_end == bytes.len() || is_html_tag_boundary(bytes[name_end]))
            {
                if let Some(end) = bytes[name_end..].iter().position(|&b| b == b'>') {
                    return Some(name_end + end);
                }
                return Some(bytes.len() - 1);
            }
        }
        i += 1;
    }
    None
}

/// HTML5-aware sanitizer that removes NUL bytes, `<!DOCTYPE ...>`, `<base>`/`</base>`,
/// ALL `<meta http-equiv=...>` tags, and spoofed `<meta name="eostage-mcp-nonce">` tags
/// while preserving HTML comments (`<!-- ... -->`) and RAWTEXT elements (`<script>`,
/// `<style>`, `<textarea>`, `<title>`, etc.) verbatim.
pub fn strip_dangerous_html_tags(raw_html: &str) -> String {
    // Strip NUL bytes up front so `<me\0ta ...>` cannot evade tag tokenization.
    let cleaned_storage: String;
    let src = if raw_html.as_bytes().contains(&0) {
        cleaned_storage = raw_html.replace('\0', "");
        cleaned_storage.as_str()
    } else {
        raw_html
    };

    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            // 1. HTML comment: `<!-- ... -->` (preserve verbatim; tags inside comments are inert)
            // Handles HTML5 abrupt-closing comments (`<!-->`, `<!--->`) and `--!>` comment endings.
            if src[i..].starts_with("<!--") {
                let end = if src[i..].starts_with("<!-->") {
                    i + 5
                } else if src[i..].starts_with("<!--->") {
                    i + 6
                } else {
                    let rest = &src[i + 4..];
                    let norm = rest.find("-->").map(|rel| i + 4 + rel + 3);
                    let bang = rest.find("--!>").map(|rel| i + 4 + rel + 4);
                    match (norm, bang) {
                        (Some(a), Some(b)) => a.min(b),
                        (Some(a), None) | (None, Some(a)) => a,
                        (None, None) => bytes.len(),
                    }
                };
                out.push_str(&src[i..end]);
                i = end;
                continue;
            }

            // 2. Markup declaration (`<!DOCTYPE ...>`, CDATA, bogus comment)
            // Bogus comments and declarations terminate at the first `>` without quote state.
            if i + 1 < bytes.len() && bytes[i + 1] == b'!' {
                let end = src[i + 2..]
                    .find('>')
                    .map(|rel| i + 2 + rel + 1)
                    .unwrap_or(bytes.len());
                let decl = &src[i..end];
                let is_doctype = decl.len() >= 9 && decl[..9].eq_ignore_ascii_case("<!doctype");
                if !is_doctype {
                    out.push_str(decl);
                }
                i = end;
                continue;
            }

            // 3. Start or end tag (`<tag ...>` or `</tag>`)
            if i + 1 < bytes.len() && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'/') {
                if let Some(tag_end) = find_html_tag_end(src, i) {
                    let tag_slice = &src[i..=tag_end];
                    let is_closing = bytes[i + 1] == b'/';
                    let mut name_start = if is_closing { i + 2 } else { i + 1 };
                    while name_start < tag_end && bytes[name_start].is_ascii_whitespace() {
                        name_start += 1;
                    }
                    let mut name_end = name_start;
                    while name_end < tag_end && !is_html_tag_boundary(bytes[name_end]) {
                        name_end += 1;
                    }
                    let tag_name = src[name_start..name_end].to_ascii_lowercase();
                    let attr_src = if name_end < tag_end {
                        &src[name_end..tag_end]
                    } else {
                        ""
                    };

                    // Strip all `<base>` / `</base>` tags.
                    if tag_name == "base" {
                        i = tag_end + 1;
                        continue;
                    }

                    // Strip ALL `<meta http-equiv=...>` tags and spoofed nonce `<meta>` tags.
                    if !is_closing && tag_name == "meta" {
                        let attrs = parse_html_attributes(attr_src);
                        let has_http_equiv = attrs.iter().any(|(k, _)| k == "http-equiv");
                        let spoofs_nonce = attrs.iter().any(|(k, v)| {
                            k == "name" && v.trim().eq_ignore_ascii_case("eostage-mcp-nonce")
                        });
                        if has_http_equiv || spoofs_nonce {
                            i = tag_end + 1;
                            continue;
                        }
                    }

                    out.push_str(tag_slice);
                    i = tag_end + 1;

                    // If this is a non-self-closing RAWTEXT start tag, copy verbatim through its close tag.
                    let self_closing = tag_slice.ends_with("/>");
                    if !is_closing && !self_closing && RAWTEXT_ELEMENTS.contains(&tag_name.as_str())
                    {
                        let close_end = find_rawtext_close_end(src, i, &tag_name)
                            .map(|e| e + 1)
                            .unwrap_or(bytes.len());
                        out.push_str(&src[i..close_end]);
                        i = close_end;
                    }
                    continue;
                }
            }
        }
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Sanitizes raw MCP App HTML and unconditionally prepends EOStage's authoritative
/// `<!DOCTYPE html><head><meta http-equiv="Content-Security-Policy" ...>...</head>`
/// preamble at byte 0 so `<header>`, `<!-- <head> -->`, or malformed markup can never
/// displace the CSP outside `<head>`.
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
    let csp = build_mcp_app_csp();
    let preamble = format!(
        "<!DOCTYPE html><head><meta charset=\"utf-8\" /><meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\" /><meta name=\"eostage-mcp-nonce\" content=\"{nonce}\" /><script>(function(){{try{{Object.defineProperty(window,\"__EOSTAGE_MCP_NONCE__\",{{value:\"{nonce}\",writable:false,configurable:false}});}}catch(_){{window.__EOSTAGE_MCP_NONCE__=\"{nonce}\";}}}})();</script></head>"
    );
    let mut wrapped = String::with_capacity(preamble.len() + stripped.len() + 1);
    wrapped.push_str(&preamble);
    wrapped.push('\n');
    wrapped.push_str(&stripped);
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpAppToolAuditEntry {
    pub timestamp_ms: u64,
    pub approval_id: String,
    pub connector_id: String,
    pub tool_name: String,
    pub mount_token_prefix: String,
    pub approved: bool,
    pub status: McpAppCallStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Default)]
struct McpAppHostInner {
    cache: McpUiResourceCache,
    mounts: HashMap<String, McpAppMountSession>,
    pending_approvals: HashMap<String, PendingUiToolApproval>,
    /// Rate-limit windows keyed by `(connector_id, resource_uri)` so remounting cannot bypass limits.
    resource_rate_limits: HashMap<(String, String), VecDeque<Instant>>,
    audit_log: VecDeque<McpAppToolAuditEntry>,
}

#[derive(Debug, Clone)]
struct SandboxDocumentEntry {
    connector_id: String,
    mount_token: String,
    html: String,
    csp: String,
    created_at: Instant,
    last_accessed: Instant,
}

#[derive(Debug, Default)]
struct SandboxDocumentStore {
    docs: HashMap<String, SandboxDocumentEntry>,
}

impl SandboxDocumentStore {
    fn evict_expired(&mut self, now: Instant) {
        self.docs
            .retain(|_, entry| now.saturating_duration_since(entry.created_at) < SANDBOX_DOC_TTL);
    }

    fn insert(&mut self, sandbox_token: String, entry: SandboxDocumentEntry, now: Instant) {
        self.evict_expired(now);
        while self.docs.len() >= MAX_ACTIVE_MOUNTS {
            let Some(oldest) = self
                .docs
                .iter()
                .min_by_key(|(_, d)| d.last_accessed)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.docs.remove(&oldest);
        }
        self.docs.insert(sandbox_token, entry);
    }

    fn get_if_fresh(&mut self, sandbox_token: &str, now: Instant) -> Option<(String, String)> {
        self.evict_expired(now);
        let entry = self.docs.get_mut(sandbox_token)?;
        entry.last_accessed = now;
        Some((entry.html.clone(), entry.csp.clone()))
    }

    fn remove_by_mount_token(&mut self, mount_token: &str) {
        self.docs.retain(|_, d| d.mount_token != mount_token);
    }

    fn remove_by_connector(&mut self, connector_id: Option<&str>) {
        match connector_id {
            Some(cid) => self.docs.retain(|_, d| d.connector_id != cid),
            None => self.docs.clear(),
        }
    }
}

fn is_valid_sandbox_token(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn write_sandbox_http_404(stream: &mut TcpStream, include_body: bool) {
    let body = b"Not Found";
    let header = format!(
        "HTTP/1.1 404 Not Found\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    if include_body {
        let _ = stream.write_all(body);
    }
}

fn handle_sandbox_http_connection(mut stream: TcpStream, store: &Arc<Mutex<SandboxDocumentStore>>) {
    let _ = stream.set_read_timeout(Some(SANDBOX_HTTP_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SANDBOX_HTTP_IO_TIMEOUT));

    let mut buf = [0u8; SANDBOX_HTTP_MAX_REQ_BYTES];
    let mut total = 0usize;
    while total < buf.len() {
        match stream.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => {
                total += n;
                if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if total == 0 {
        return;
    }

    let request_text = String::from_utf8_lossy(&buf[..total]);
    let first_line = request_text.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    if method != "GET" && method != "HEAD" {
        let resp = "HTTP/1.1 405 Method Not Allowed\r\n\
            Allow: GET, HEAD\r\n\
            X-Content-Type-Options: nosniff\r\n\
            Cache-Control: no-store\r\n\
            Referrer-Policy: no-referrer\r\n\
            Content-Length: 0\r\n\
            Connection: close\r\n\r\n";
        let _ = stream.write_all(resp.as_bytes());
        return;
    }

    let include_body = method == "GET";
    let Some(token) = path.strip_prefix(SANDBOX_ROUTE_PREFIX) else {
        write_sandbox_http_404(&mut stream, include_body);
        return;
    };
    if !is_valid_sandbox_token(token) {
        write_sandbox_http_404(&mut stream, include_body);
        return;
    }

    let doc = store
        .lock()
        .ok()
        .and_then(|mut guard| guard.get_if_fresh(token, Instant::now()));
    let Some((html, csp)) = doc else {
        write_sandbox_http_404(&mut stream, include_body);
        return;
    };

    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Security-Policy: {csp}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        html.len()
    );
    let _ = stream.write_all(header.as_bytes());
    if include_body {
        let _ = stream.write_all(html.as_bytes());
    }
}

#[derive(Debug)]
struct SandboxHttpServer {
    port: u16,
    shutdown: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl SandboxHttpServer {
    fn start(store: Arc<Mutex<SandboxDocumentStore>>) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("MCP_APP_SANDBOX_BIND_ERROR: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("MCP_APP_SANDBOX_ADDR_ERROR: {e}"))?
            .port();
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_flag = Arc::clone(&shutdown);
        let handle = thread::Builder::new()
            .name("mcp-app-sandbox-http".to_owned())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if shutdown_flag.load(Ordering::Acquire) {
                        break;
                    }
                    if let Ok(stream) = incoming {
                        handle_sandbox_http_connection(stream, &store);
                    }
                }
            })
            .map_err(|e| format!("MCP_APP_SANDBOX_THREAD_ERROR: {e}"))?;
        Ok(Self {
            port,
            shutdown,
            handle: Some(handle),
        })
    }
}

impl Drop for SandboxHttpServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Managed Tauri state for the MCP Apps host runtime.
#[derive(Debug, Default)]
pub struct McpAppHostState {
    inner: Mutex<McpAppHostInner>,
    sandbox_docs: Arc<Mutex<SandboxDocumentStore>>,
    sandbox_server: Mutex<Option<SandboxHttpServer>>,
}

impl McpAppHostState {
    fn ensure_sandbox_server_port(&self) -> Result<u16, String> {
        let mut guard = self
            .sandbox_server
            .lock()
            .map_err(|_| "MCP_APP_SANDBOX_SERVER_LOCK_ERROR".to_owned())?;
        if let Some(server) = guard.as_ref() {
            return Ok(server.port);
        }
        let server = SandboxHttpServer::start(Arc::clone(&self.sandbox_docs))?;
        let port = server.port;
        *guard = Some(server);
        Ok(port)
    }

    /// Reads (with 120s bounded LRU cache), sanitizes, wraps with strict CSP +
    /// 128-bit cryptographic nonce, and registers a mount session + isolated
    /// loopback HTTP sandbox document for a `ui://` resource.
    pub fn mount_ui_resource(
        &self,
        connector: &CustomConnectorRecord,
        resource_uri: &str,
        session_id: Option<String>,
    ) -> Result<McpUiResourceMountResponse, String> {
        if !connector.enabled {
            return Err("MCP_CONNECTOR_DISABLED".to_owned());
        }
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
        let sandbox_token = generate_nonce_hex_128()?;
        let (html, csp) = sanitize_and_wrap_mcp_app_html(&content.text, &nonce)?;
        let sandbox_port = self.ensure_sandbox_server_port()?;

        let mut evicted_mounts = Vec::new();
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
                guard
                    .pending_approvals
                    .retain(|_, p| p.mount_token != oldest);
                evicted_mounts.push(oldest);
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

        {
            let mut docs = self
                .sandbox_docs
                .lock()
                .map_err(|_| "MCP_APP_SANDBOX_STORE_LOCK_ERROR".to_owned())?;
            for evicted in &evicted_mounts {
                docs.remove_by_mount_token(evicted);
            }
            let registered_at = Instant::now();
            docs.insert(
                sandbox_token.clone(),
                SandboxDocumentEntry {
                    connector_id: connector.id.clone(),
                    mount_token: mount_token.clone(),
                    html: html.clone(),
                    csp: csp.clone(),
                    created_at: registered_at,
                    last_accessed: registered_at,
                },
                registered_at,
            );
        }

        let sandbox_url = Some(format!(
            "http://127.0.0.1:{sandbox_port}{SANDBOX_ROUTE_PREFIX}{sandbox_token}"
        ));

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
            sandbox_url,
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
        if !connector.enabled {
            return Err("MCP_CONNECTOR_DISABLED".to_owned());
        }
        let args_bytes = serde_json::to_vec(&arguments)
            .map_err(|_| "MCP_APP_INVALID_ARGS".to_owned())?
            .len();
        if args_bytes > MAX_UI_TOOL_ARGUMENTS_BYTES {
            return Err(format!(
                "MCP_APP_ARGS_TOO_LARGE: {args_bytes} bytes exceeds {MAX_UI_TOOL_ARGUMENTS_BYTES} byte cap"
            ));
        }
        let now = Instant::now();
        let raw_tool_name = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "MCP_APP_STATE_LOCK_ERROR".to_owned())?;
            let (mount_connector_id, mount_resource_uri) = {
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
                let res_uri = mount.resource_uri.clone();
                (normalized, res_uri)
            };

            // Also enforce rate-limit window keyed by (connector_id, resource_uri) so
            // remounting the same card cannot reset the rate limit.
            let rl_key = (connector.id.clone(), mount_resource_uri);
            let res_window = guard.resource_rate_limits.entry(rl_key).or_default();
            while res_window
                .front()
                .is_some_and(|ts| now.saturating_duration_since(*ts) >= RATE_LIMIT_WINDOW)
            {
                res_window.pop_front();
            }
            if res_window.len() >= RATE_LIMIT_MAX_CALLS_PER_WINDOW {
                return Err("MCP_APP_RATE_LIMITED".to_owned());
            }
            res_window.push_back(now);
            if let Some(mount) = guard.mounts.get_mut(mount_token) {
                mount.call_timestamps.push_back(now);
            }
            mount_connector_id
        };

        // Verify the tool is explicitly declared in the connector's `tools/list`.
        if !mcp_client::is_tool_declared_for_connector(connector, &raw_tool_name)? {
            return Err(format!(
                "MCP_APP_UNDECLARED_TOOL: tool '{raw_tool_name}' is not declared by connector '{}'",
                connector.id
            ));
        }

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
                let per_mount_count = guard
                    .pending_approvals
                    .values()
                    .filter(|p| p.mount_token == mount_token)
                    .count();
                if per_mount_count >= MAX_PENDING_APPROVALS_PER_MOUNT
                    || guard.pending_approvals.len() >= MAX_PENDING_APPROVALS_TOTAL
                {
                    return Err("MCP_APP_APPROVAL_QUEUE_FULL".to_owned());
                }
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

    /// Resolves a previously gated `ui/call-tool` approval after explicit user action
    /// and records a structured approval/denial audit entry.
    pub fn resolve_ui_tool_approval<F>(
        &self,
        approval_id: &str,
        approved: bool,
        audit_dir: Option<&Path>,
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
            let resp = McpAppCallToolResponse {
                status: McpAppCallStatus::Rejected,
                connector_id: pending.connector_id.clone(),
                tool_name: pending.tool_name.clone(),
                approval_id: Some(approval_id.to_owned()),
                reason: Some("USER_REJECTED".to_owned()),
                result: None,
            };
            self.record_audit_entry(
                audit_dir,
                approval_id,
                &pending,
                false,
                resp.status.clone(),
                resp.reason.clone(),
            );
            return Ok(resp);
        }

        let connector = resolve_connector(&pending.connector_id)?;
        if !connector.enabled {
            self.record_audit_entry(
                audit_dir,
                approval_id,
                &pending,
                true,
                McpAppCallStatus::Rejected,
                Some("MCP_CONNECTOR_DISABLED".to_owned()),
            );
            return Err("MCP_CONNECTOR_DISABLED".to_owned());
        }
        let outcome = self.execute_with_inflight_guard(
            &pending.mount_token,
            &connector,
            &pending.tool_name,
            &pending.arguments,
        );
        match &outcome {
            Ok(resp) => self.record_audit_entry(
                audit_dir,
                approval_id,
                &pending,
                true,
                resp.status.clone(),
                resp.reason.clone(),
            ),
            Err(err) => self.record_audit_entry(
                audit_dir,
                approval_id,
                &pending,
                true,
                McpAppCallStatus::Rejected,
                Some(err.clone()),
            ),
        }
        outcome
    }

    fn record_audit_entry(
        &self,
        audit_dir: Option<&Path>,
        approval_id: &str,
        pending: &PendingUiToolApproval,
        approved: bool,
        status: McpAppCallStatus,
        reason: Option<String>,
    ) {
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mount_token_prefix: String = pending.mount_token.chars().take(8).collect();
        let entry = McpAppToolAuditEntry {
            timestamp_ms,
            approval_id: approval_id.to_owned(),
            connector_id: pending.connector_id.clone(),
            tool_name: pending.tool_name.clone(),
            mount_token_prefix,
            approved,
            status,
            reason,
        };
        if let Ok(mut guard) = self.inner.lock() {
            if guard.audit_log.len() >= MAX_AUDIT_LOG_ENTRIES {
                guard.audit_log.pop_front();
            }
            guard.audit_log.push_back(entry.clone());
        }
        if let Some(dir) = audit_dir {
            if let Ok(mut line) = serde_json::to_string(&entry) {
                line.push('\n');
                let _ = std::fs::create_dir_all(dir);
                let path = dir.join("mcp_app_audit.jsonl");
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                {
                    let _ = file.write_all(line.as_bytes());
                }
            }
        }
    }

    #[cfg(test)]
    pub fn recent_audit_entries(&self) -> Vec<McpAppToolAuditEntry> {
        self.inner
            .lock()
            .map(|g| g.audit_log.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Destroys a mounted MCP App session, clears its pending approvals, and
    /// purges its registered loopback sandbox document.
    pub fn unmount_ui_resource(&self, mount_token: &str) -> bool {
        let removed = {
            let Ok(mut guard) = self.inner.lock() else {
                return false;
            };
            let removed = guard.mounts.remove(mount_token).is_some();
            guard
                .pending_approvals
                .retain(|_, p| p.mount_token != mount_token);
            removed
        };
        if let Ok(mut docs) = self.sandbox_docs.lock() {
            docs.remove_by_mount_token(mount_token);
        }
        removed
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
            let Some(mount) = guard.mounts.get_mut(mount_token) else {
                // Fail closed if the mount was unmounted, revoked, or LRU-evicted.
                return Err("MCP_APP_MOUNT_EXPIRED".to_owned());
            };
            if mount.connector_id != connector.id {
                return Err("MCP_APP_CROSS_CONNECTOR_DENIED".to_owned());
            }
            if mount.in_flight >= RATE_LIMIT_MAX_CONCURRENT {
                return Err("MCP_APP_CONCURRENCY_LIMITED".to_owned());
            }
            mount.in_flight += 1;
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

    /// Invalidates cached `ui://` resources AND revokes matching active mounts,
    /// pending approvals, and loopback sandbox documents whenever a connector
    /// is edited, disabled, or deleted.
    pub fn invalidate_cache(&self, connector_id: Option<&str>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.cache.invalidate_connector(connector_id);
            match connector_id {
                Some(cid) => {
                    guard.mounts.retain(|_, m| m.connector_id != cid);
                    guard.pending_approvals.retain(|_, p| p.connector_id != cid);
                }
                None => {
                    guard.mounts.clear();
                    guard.pending_approvals.clear();
                }
            }
        }
        if let Ok(mut docs) = self.sandbox_docs.lock() {
            docs.remove_by_connector(connector_id);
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
    fn sanitize_and_wrap_strips_dangerous_tags_and_injects_byte0_csp() {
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
        assert!(wrapped.starts_with("<!DOCTYPE html><head><meta charset=\"utf-8\" /><meta http-equiv=\"Content-Security-Policy\" content=\""));
        assert!(!wrapped.to_ascii_lowercase().contains("<base"));
        assert!(!wrapped
            .to_ascii_lowercase()
            .contains("http-equiv=\"refresh\""));
        assert!(!wrapped.contains("unsafe-eval"));
        assert!(csp.contains("default-src 'none'"));
        assert!(csp.contains("script-src 'unsafe-inline'"));
        assert!(
            !csp.contains("'nonce-"),
            "CSP2/3 §6.6.2: nonce must not cancel unsafe-inline"
        );
        assert!(
            !csp.contains("frame-ancestors"),
            "frame-ancestors is ignored in meta CSP"
        );
        assert!(csp.contains("connect-src 'none'"));
        assert!(csp.contains("form-action 'none'"));
        assert!(wrapped.contains(&csp));
        assert!(wrapped.contains("__EOSTAGE_MCP_NONCE__"));
        assert!(wrapped.contains("<div id=\"app\">ok</div>"));
    }

    #[test]
    fn sanitize_and_wrap_defeats_adversarial_html5_decoy_and_obfuscation_vectors() {
        let nonce = "0123456789abcdef0123456789abcdef";

        // 1. <header> decoy + <!-- <head> --> comment decoy must NEVER displace byte-0 CSP
        let decoy = "<!-- <head> --><header><h1>Banner</h1></header><main>body</main>";
        let (wrapped, _csp) = sanitize_and_wrap_mcp_app_html(decoy, nonce).expect("decoy");
        assert!(wrapped.starts_with("<!DOCTYPE html><head><meta charset=\"utf-8\" /><meta http-equiv=\"Content-Security-Policy\""));
        assert!(wrapped.contains("<header><h1>Banner</h1></header>"));

        // 2. Mixed-case, whitespace/newlines around '=', HTML entity obfuscation, NUL injection, and <base>
        let adversarial =
            "<me\0ta http\0-equiv\t=\n\"refresh\" content=\"0;url=https://evil.test\">\
             <META http&#x2d;equiv='Content-Security-Policy' content='default-src *'>\
             <meta\n&#104;ttp-equiv=set-cookie content=a=b>\
             <BaSe\n href=\"https://evil.test/\" />\
             <meta name=\"eostage-mcp-nonce\" content=\"deadbeef\">\
             <script>const x = '<meta http-equiv=\"refresh\">';</script>";
        let (wrapped2, _csp2) = sanitize_and_wrap_mcp_app_html(adversarial, nonce).expect("adv");
        assert!(!wrapped2.contains('\0'));
        assert!(!wrapped2.contains("https://evil.test"));
        assert!(!wrapped2.contains("default-src *"));
        assert!(!wrapped2.contains("set-cookie"));
        assert!(!wrapped2.contains("deadbeef"));
        // RAWTEXT <script> content is preserved intact!
        assert!(wrapped2.contains("const x = '<meta http-equiv=\"refresh\">';"));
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

        mcp_client::seed_test_connector_tools(
            &conn,
            vec![mcp_client::McpToolInfo {
                name: "mutate_scene".into(),
                qualified_name: "mcp__test_conn__mutate_scene".into(),
                description: "mutate".into(),
                input_schema: json!({"type": "object"}),
                read_only_hint: false,
                ui_resource_uri: None,
                ui_display_mode: None,
            }],
        );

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

        // Undeclared tool not in connector's tools/list is rejected
        let undeclared_err = host
            .request_ui_tool_call(
                &mount_token,
                "test-conn",
                "secret_undeclared_tool",
                json!({}),
                PermissionMode::FullAccess,
                &conn,
            )
            .unwrap_err();
        assert!(undeclared_err.contains("MCP_APP_UNDECLARED_TOOL"));

        // Disabled connector is rejected
        let mut disabled_conn = conn.clone();
        disabled_conn.enabled = false;
        let disabled_err = host
            .request_ui_tool_call(
                &mount_token,
                "test-conn",
                "mutate_scene",
                json!({}),
                PermissionMode::FullAccess,
                &disabled_conn,
            )
            .unwrap_err();
        assert!(disabled_err.contains("MCP_CONNECTOR_DISABLED"));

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

        // User rejects -> Rejected status, audit entry recorded, no tool executed
        let rejected = host
            .resolve_ui_tool_approval(&approval_id, false, None, |_| Ok(conn.clone()))
            .expect("rejected");
        assert_eq!(rejected.status, McpAppCallStatus::Rejected);
        let audits = host.recent_audit_entries();
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0].approval_id, approval_id);
        assert!(!audits[0].approved);

        // Reusing the same approval_id fails
        assert!(host
            .resolve_ui_tool_approval(&approval_id, true, None, |_| Ok(conn.clone()))
            .is_err());

        // Unmounting destroys the mount session and fails closed on evicted mounts
        assert!(host.unmount_ui_resource(&mount_token));
        assert!(!host.unmount_ui_resource(&mount_token));
        let expired_err = host
            .execute_with_inflight_guard(&mount_token, &conn, "mutate_scene", &json!({}))
            .unwrap_err();
        assert!(expired_err.contains("MCP_APP_MOUNT_EXPIRED"));

        mcp_client::invalidate_connector_cache(Some(&conn.id));
    }

    #[test]
    fn invalidate_cache_revokes_mounts_and_pending_approvals_and_caps_queue() {
        let host = McpAppHostState::default();
        let conn = CustomConnectorRecord {
            id: "revoke-conn".into(),
            name: "Revoke".into(),
            transport: "stdio".into(),
            endpoint: "unused-stdio-cmd".into(),
            description: "test".into(),
            enabled: true,
        };
        mcp_client::seed_test_connector_tools(
            &conn,
            vec![mcp_client::McpToolInfo {
                name: "mutate".into(),
                qualified_name: "mcp__revoke_conn__mutate".into(),
                description: "mutate".into(),
                input_schema: json!({"type": "object"}),
                read_only_hint: false,
                ui_resource_uri: None,
                ui_display_mode: None,
            }],
        );
        let mount_token = generate_nonce_hex_128().unwrap();
        {
            let mut guard = host.inner.lock().unwrap();
            guard.mounts.insert(
                mount_token.clone(),
                McpAppMountSession {
                    connector_id: conn.id.clone(),
                    resource_uri: "ui://revoke-conn/card".into(),
                    session_id: None,
                    last_used: Instant::now(),
                    call_timestamps: VecDeque::new(),
                    in_flight: 0,
                },
            );
        }

        // Fill per-mount approval queue to MAX_PENDING_APPROVALS_PER_MOUNT
        let mut last_id = String::new();
        for _ in 0..MAX_PENDING_APPROVALS_PER_MOUNT {
            let r = host
                .request_ui_tool_call(
                    &mount_token,
                    "revoke-conn",
                    "mutate",
                    json!({}),
                    PermissionMode::ConfirmChanges,
                    &conn,
                )
                .expect("queued");
            last_id = r.approval_id.unwrap();
        }
        // Next concurrent approval exceeds per-mount cap
        let full_err = host
            .request_ui_tool_call(
                &mount_token,
                "revoke-conn",
                "mutate",
                json!({}),
                PermissionMode::ConfirmChanges,
                &conn,
            )
            .unwrap_err();
        assert!(full_err.contains("MCP_APP_APPROVAL_QUEUE_FULL"));

        // Connector revocation clears both mount AND pending approvals
        host.invalidate_cache(Some("revoke-conn"));
        assert!(host
            .resolve_ui_tool_approval(&last_id, true, None, |_| Ok(conn.clone()))
            .is_err());
        assert!(!host.unmount_ui_resource(&mount_token));

        mcp_client::invalidate_connector_cache(Some(&conn.id));
    }

    #[test]
    fn sanitize_and_wrap_defeats_html5_comment_declaration_quote_and_svg_title_edge_cases() {
        let nonce = "0123456789abcdef0123456789abcdef";

        // 1. Abrupt-closing comments (`<!-->`, `<!--->`) and `--!>` comment endings
        let comment_cases = [
            "<!--><meta http-equiv=\"refresh\" content=\"0;url=https://evil.test/1\">",
            "<!---><meta http-equiv=\"refresh\" content=\"0;url=https://evil.test/2\">",
            "<!-- comment --!><meta http-equiv=\"refresh\" content=\"0;url=https://evil.test/3\">",
        ];
        for raw in comment_cases {
            let (wrapped, _) = sanitize_and_wrap_mcp_app_html(raw, nonce).expect("comment");
            assert!(
                !wrapped.contains("https://evil.test"),
                "comment edge case failed to strip meta: {raw}"
            );
        }

        // 2. Non-DOCTYPE `<!...>` declaration with stray quote must end at first `>`
        let decl_raw =
            "<!bogus \"><meta http-equiv=\"refresh\" content=\"0;url=https://evil.test/decl\">";
        let (wrapped_decl, _) = sanitize_and_wrap_mcp_app_html(decl_raw, nonce).expect("decl");
        assert!(!wrapped_decl.contains("https://evil.test/decl"));

        // 3. Stray quotes in attribute names and unquoted attribute values must not toggle quote mode
        let quote_cases = [
            "<div a\"b><meta http-equiv=\"refresh\" content=\"0;url=https://evil.test/attrname\">",
            "<div x=a'b><meta http-equiv=\"refresh\" content=\"0;url=https://evil.test/unquoted\">",
            "<div x==\'><meta http-equiv=\"refresh\" content=\"0;url=https://evil.test/eq\">",
        ];
        for raw in quote_cases {
            let (wrapped, _) = sanitize_and_wrap_mcp_app_html(raw, nonce).expect("quote");
            assert!(
                !wrapped.contains("https://evil.test"),
                "quote edge case failed to strip meta: {raw}"
            );
        }

        // 4. `<svg><title>` must NOT mask `<meta http-equiv=\"refresh\">` as RAWTEXT
        let svg_title = "<svg><title><meta http-equiv=\"refresh\" content=\"0;url=https://evil.test/svg\"></title></svg>";
        let (wrapped_svg, _) = sanitize_and_wrap_mcp_app_html(svg_title, nonce).expect("svg");
        assert!(!wrapped_svg.contains("https://evil.test/svg"));
    }

    #[test]
    fn lru_mount_eviction_purges_pending_approvals_and_audit_creates_dir() {
        let host = McpAppHostState::default();
        let conn = CustomConnectorRecord {
            id: "evict-conn".into(),
            name: "Evict".into(),
            transport: "stdio".into(),
            endpoint: "unused-stdio-cmd".into(),
            description: "test".into(),
            enabled: true,
        };
        let now = Instant::now();
        let oldest_token = "oldest-mount-token".to_owned();
        {
            let mut guard = host.inner.lock().unwrap();
            guard.cache.insert(
                &conn.id,
                "ui://evict-conn/card",
                McpResourceContent {
                    uri: "ui://evict-conn/card".into(),
                    mime_type: MCP_APP_MIME_TYPE.into(),
                    text: "<div>ok</div>".into(),
                    bytes_len: 13,
                },
                now,
            );
            guard.mounts.insert(
                oldest_token.clone(),
                McpAppMountSession {
                    connector_id: conn.id.clone(),
                    resource_uri: "ui://evict-conn/card".into(),
                    session_id: None,
                    last_used: now - Duration::from_secs(600),
                    call_timestamps: VecDeque::new(),
                    in_flight: 0,
                },
            );
            guard.pending_approvals.insert(
                "appr-evicted".into(),
                PendingUiToolApproval {
                    mount_token: oldest_token.clone(),
                    connector_id: conn.id.clone(),
                    tool_name: "mutate".into(),
                    arguments: json!({}),
                    created_at: now,
                },
            );
            for idx in 1..MAX_ACTIVE_MOUNTS {
                guard.mounts.insert(
                    format!("mount-{idx}"),
                    McpAppMountSession {
                        connector_id: conn.id.clone(),
                        resource_uri: "ui://evict-conn/card".into(),
                        session_id: None,
                        last_used: now - Duration::from_secs((MAX_ACTIVE_MOUNTS - idx) as u64),
                        call_timestamps: VecDeque::new(),
                        in_flight: 0,
                    },
                );
            }
        }

        // Mounting one more resource triggers LRU eviction of `oldest_token` and its pending approval
        let mounted = host
            .mount_ui_resource(&conn, "ui://evict-conn/card", None)
            .expect("mount from cache");
        assert!(mounted.from_cache);
        {
            let guard = host.inner.lock().unwrap();
            assert!(!guard.mounts.contains_key(&oldest_token));
            assert!(!guard.pending_approvals.contains_key("appr-evicted"));
        }

        // Audit write creates missing directory and appends single-buffer JSONL line
        let tmp_dir = std::env::temp_dir().join(format!(
            "eostage-mcp-audit-test-{}",
            generate_nonce_hex_128().unwrap()
        ));
        assert!(!tmp_dir.exists());
        {
            let mut guard = host.inner.lock().unwrap();
            guard.pending_approvals.insert(
                "appr-audit".into(),
                PendingUiToolApproval {
                    mount_token: mounted.mount_token.clone(),
                    connector_id: conn.id.clone(),
                    tool_name: "mutate".into(),
                    arguments: json!({}),
                    created_at: Instant::now(),
                },
            );
        }
        let resp = host
            .resolve_ui_tool_approval("appr-audit", false, Some(&tmp_dir), |_| Ok(conn.clone()))
            .expect("reject with audit");
        assert_eq!(resp.status, McpAppCallStatus::Rejected);
        let audit_file = tmp_dir.join("mcp_app_audit.jsonl");
        let content = std::fs::read_to_string(&audit_file).expect("audit jsonl written");
        assert!(content.ends_with('\n'));
        let parsed: McpAppToolAuditEntry =
            serde_json::from_str(content.trim()).expect("valid json");
        assert_eq!(parsed.approval_id, "appr-audit");
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    fn raw_http_request(port: u16, method: &str, path: &str) -> (String, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect sandbox server");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set timeout");
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).expect("write request");
        let mut resp = String::new();
        stream.read_to_string(&mut resp).expect("read response");
        let (head, body) = resp
            .split_once("\r\n\r\n")
            .expect("HTTP response header/body separator");
        (head.to_owned(), body.to_owned())
    }

    fn parse_sandbox_url(url: &str) -> (u16, String) {
        let rest = url
            .strip_prefix("http://127.0.0.1:")
            .expect("loopback sandbox URL");
        let (port_str, path) = rest.split_once('/').expect("port and path");
        let port = port_str.parse::<u16>().expect("valid u16 port");
        (port, format!("/{path}"))
    }

    fn test_connector(id: &str) -> CustomConnectorRecord {
        CustomConnectorRecord {
            id: id.into(),
            name: id.into(),
            transport: "stdio".into(),
            endpoint: "unused-stdio-cmd".into(),
            description: "test".into(),
            enabled: true,
        }
    }

    #[test]
    fn sandbox_loopback_http_server_serves_independent_csp_and_purges_on_unmount_and_revoke() {
        let host = McpAppHostState::default();
        let conn_a = test_connector("conn-sandbox-a");
        let conn_b = test_connector("conn-sandbox-b");
        let html_a = "<html><body><h1>Sandbox A</h1></body></html>";
        let html_b = "<html><body><h1>Sandbox B</h1></body></html>";
        {
            let mut guard = host.inner.lock().unwrap();
            guard.cache.insert(
                &conn_a.id,
                "ui://conn-sandbox-a/view",
                McpResourceContent {
                    uri: "ui://conn-sandbox-a/view".into(),
                    mime_type: MCP_APP_MIME_TYPE.into(),
                    text: html_a.into(),
                    bytes_len: html_a.len(),
                },
                Instant::now(),
            );
            guard.cache.insert(
                &conn_b.id,
                "ui://conn-sandbox-b/view",
                McpResourceContent {
                    uri: "ui://conn-sandbox-b/view".into(),
                    mime_type: MCP_APP_MIME_TYPE.into(),
                    text: html_b.into(),
                    bytes_len: html_b.len(),
                },
                Instant::now(),
            );
        }

        let mount_a = host
            .mount_ui_resource(&conn_a, "ui://conn-sandbox-a/view", None)
            .expect("mount A");
        let mount_b = host
            .mount_ui_resource(&conn_b, "ui://conn-sandbox-b/view", None)
            .expect("mount B");

        let url_a = mount_a.sandbox_url.as_deref().expect("sandbox_url A");
        let url_b = mount_b.sandbox_url.as_deref().expect("sandbox_url B");
        let (port_a, path_a) = parse_sandbox_url(url_a);
        let (port_b, path_b) = parse_sandbox_url(url_b);
        assert_eq!(
            port_a, port_b,
            "host reuses a single loopback sandbox server"
        );
        assert!(path_a.starts_with(SANDBOX_ROUTE_PREFIX));
        assert!(
            !path_a.contains(&mount_a.mount_token),
            "sandbox token must not leak mount_token"
        );

        // 1. Registered document returns 200 OK with strict independent CSP & security headers
        let (head, body) = raw_http_request(port_a, "GET", &path_a);
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "head: {head}");
        assert!(head.contains("Content-Type: text/html; charset=utf-8\r\n"));
        assert!(head.contains(&format!("Content-Security-Policy: {}\r\n", mount_a.csp)));
        assert!(head.contains("X-Content-Type-Options: nosniff\r\n"));
        assert!(head.contains("Cache-Control: no-store\r\n"));
        assert!(head.contains("Referrer-Policy: no-referrer\r\n"));
        assert_eq!(body, mount_a.html);

        // 2. Non-GET/HEAD methods return 405 Method Not Allowed
        let (head_405, _) = raw_http_request(port_a, "POST", &path_a);
        assert!(head_405.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));

        // 3. Unknown or malformed token returns 404 Not Found
        let (head_unknown, _) = raw_http_request(
            port_a,
            "GET",
            "/mcp-app-frame/ffffffffffffffffffffffffffffffff",
        );
        assert!(head_unknown.starts_with("HTTP/1.1 404 Not Found\r\n"));
        let (head_bad, _) = raw_http_request(port_a, "GET", "/mcp-app-frame/../etc/passwd");
        assert!(head_bad.starts_with("HTTP/1.1 404 Not Found\r\n"));

        // 4. Unmounting mount A purges only mount A's sandbox document
        assert!(host.unmount_ui_resource(&mount_a.mount_token));
        let (head_after_unmount, _) = raw_http_request(port_a, "GET", &path_a);
        assert!(head_after_unmount.starts_with("HTTP/1.1 404 Not Found\r\n"));
        let (head_b_still_ok, body_b) = raw_http_request(port_b, "GET", &path_b);
        assert!(head_b_still_ok.starts_with("HTTP/1.1 200 OK\r\n"));
        assert_eq!(body_b, mount_b.html);

        // 5. Connector revocation purges mount B's sandbox document
        host.invalidate_cache(Some(&conn_b.id));
        let (head_after_revoke, _) = raw_http_request(port_b, "GET", &path_b);
        assert!(head_after_revoke.starts_with("HTTP/1.1 404 Not Found\r\n"));
    }
}
