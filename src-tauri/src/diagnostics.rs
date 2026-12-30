//! Opt-in sanitized error diagnostics store and exporter.
//!
//! Privacy contract:
//! - Disabled by default (`diagnostics_upload_enabled = false`); no startup ping or idle traffic.
//! - Stores at most 50 bounded, scrubbed JSONL records under `<app_data_dir>/diagnostics/error_reports.jsonl`.
//! - Never collects machine/account/AOI/prompt identifiers, credentials, or user home paths.

use insar_application_service::AgentApplication;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};
use tauri::Manager;

use crate::desktop_ui_prefs::{get_diagnostics_upload_enabled, set_diagnostics_upload_enabled};
use crate::oauth_login::build_http_client;

const DIAGNOSTICS_DIR: &str = "diagnostics";
const DIAGNOSTICS_FILE: &str = "error_reports.jsonl";
const DEFAULT_DIAGNOSTICS_ENDPOINT: &str = "https://api.eostage.org/eostage/v1/diagnostics/report";
const MAX_LOCAL_REPORTS: usize = 50;
const MAX_MESSAGE_LEN: usize = 400;
const MAX_STACK_LEN: usize = 1500;
const MAX_SOURCE_LEN: usize = 120;
const MAX_UPLOAD_BATCH_COUNT: usize = 10;
const MAX_UPLOAD_BATCH_BYTES: usize = 7000;
const DEDUP_WINDOW: Duration = Duration::from_secs(600);
const HOUR_WINDOW: Duration = Duration::from_secs(3600);
const MAX_AUTO_UPLOADS_PER_HOUR: usize = 10;

static FILE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static RATE_LOCK: OnceLock<Mutex<AutoUploadLimiter>> = OnceLock::new();
static PANIC_HOOK_ONCE: Once = Once::new();

#[derive(Default)]
struct AutoUploadLimiter {
    last_by_signature: HashMap<String, Instant>,
    recent_uploads: VecDeque<Instant>,
}

impl AutoUploadLimiter {
    fn allow_and_record(&mut self, signature: &str, now: Instant) -> bool {
        while let Some(&front) = self.recent_uploads.front() {
            if now.duration_since(front) > HOUR_WINDOW {
                self.recent_uploads.pop_front();
            } else {
                break;
            }
        }
        if self.recent_uploads.len() >= MAX_AUTO_UPLOADS_PER_HOUR {
            return false;
        }
        if let Some(&last) = self.last_by_signature.get(signature) {
            if now.duration_since(last) < DEDUP_WINDOW {
                return false;
            }
        }
        self.last_by_signature.insert(signature.to_owned(), now);
        self.recent_uploads.push_back(now);
        true
    }
}

fn file_guard() -> std::sync::MutexGuard<'static, ()> {
    FILE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn rate_limiter() -> std::sync::MutexGuard<'static, AutoUploadLimiter> {
    RATE_LOCK
        .get_or_init(|| Mutex::new(AutoUploadLimiter::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SanitizedErrorReport {
    pub report_id: String,
    pub created_at: String,
    pub app_version: String,
    pub os: String,
    pub arch: String,
    pub category: String,
    pub error_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    pub source: String,
    pub sanitized_message: String,
    pub sanitized_stack: String,
    #[serde(default)]
    pub uploaded: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DiagnosticsRecordInput {
    pub category: String,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub http_status: Option<u16>,
    #[serde(default)]
    pub source: Option<String>,
    pub message: String,
    #[serde(default)]
    pub stack: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DiagnosticsStateView {
    pub enabled: bool,
    pub total_count: usize,
    pub pending_count: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DiagnosticsUploadOutcome {
    pub attempted: usize,
    pub uploaded: usize,
    pub failed: usize,
    pub message_zh: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SupportDiagnosticsConnectivityItem {
    pub id: String,
    pub site: String,
    pub ok: bool,
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    pub error_code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SupportDiagnosticsBundle {
    pub schema_version: u32,
    pub generated_at: String,
    pub app_version: String,
    pub os: String,
    pub arch: String,
    pub active_network_mode: String,
    pub diagnostics_upload_enabled: bool,
    pub connectivity_summary: Vec<SupportDiagnosticsConnectivityItem>,
    pub recent_errors: Vec<SanitizedErrorReport>,
}

fn diagnostics_file_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join(DIAGNOSTICS_DIR).join(DIAGNOSTICS_FILE)
}

fn random_report_id() -> String {
    let mut bytes = [0u8; 8];
    let _ = SystemRandom::new().fill(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("diag-{}", hex)
}

fn truncate_chars(text: &str, max_len: usize) -> String {
    if text.chars().count() <= max_len {
        return text.to_owned();
    }
    text.chars().take(max_len).collect()
}

fn normalize_category(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "frontend_error" => "frontend_error",
        "unhandled_rejection" => "unhandled_rejection",
        "react_boundary" => "react_boundary",
        "backend_error" => "backend_error",
        "rust_panic" => "rust_panic",
        _ => "backend_error",
    }
    .to_owned()
}

fn normalize_error_code(raw: Option<&str>) -> String {
    let cleaned: String = raw
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "UNSPECIFIED".to_owned()
    } else {
        cleaned.to_ascii_uppercase()
    }
}

fn scrub_user_home_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let rem: String = chars[i..].iter().collect();
        let lower = rem.to_ascii_lowercase();
        let (prefix_len, is_windows_home) = if lower.starts_with("/users/") {
            (Some("/users/".len()), false)
        } else if lower.starts_with("/home/") {
            (Some("/home/".len()), false)
        } else if chars[i].is_ascii_alphabetic() && chars.get(i + 1) == Some(&':') {
            let sep1_start = i + 2;
            let sep1_len = if chars.get(sep1_start) == Some(&'/') {
                1
            } else {
                chars[sep1_start..]
                    .iter()
                    .take(4)
                    .take_while(|&&c| c == '\\')
                    .count()
            };
            let users_start = sep1_start + sep1_len;
            if sep1_len > 0
                && users_start + 5 < chars.len()
                && chars[users_start..users_start + 5]
                    .iter()
                    .zip("users".chars())
                    .all(|(a, b)| a.to_ascii_lowercase() == b)
            {
                let sep2_start = users_start + 5;
                let sep2_len = if chars.get(sep2_start) == Some(&'/') {
                    1
                } else {
                    chars[sep2_start..]
                        .iter()
                        .take(4)
                        .take_while(|&&c| c == '\\')
                        .count()
                };
                if sep2_len > 0 && sep2_start + sep2_len < chars.len() {
                    (Some(sep2_start + sep2_len - i), true)
                } else {
                    (None, false)
                }
            } else {
                (None, false)
            }
        } else {
            (None, false)
        };
        if let Some(plen) = prefix_len {
            let opening_quote = if i > 0 && matches!(chars[i - 1], '"' | '\'' | '`') {
                Some(chars[i - 1])
            } else {
                None
            };
            let preceded_by_assignment = if i > 0 {
                let mut back = i - 1;
                while back > 0 && matches!(chars[back], ' ' | '\t') {
                    back -= 1;
                }
                matches!(chars[back], '=' | ':')
            } else {
                false
            };
            let at_line_start = i == 0 || matches!(chars[i - 1], '\n' | '\r');

            out.push_str("<HOME>");
            i += plen;
            if is_windows_home {
                // Windows usernames may contain spaces (e.g. `C:\Users\Alice Smith\AppData\...`,
                // `{"cwd":"C:\\Users\\Alice Smith"}`, or `USERPROFILE=C:\Users\Alice Smith`).
                // Redact the full spaced username when terminated by a path separator, or when
                // inside matching quotes / assignment / standalone line without trailing slash,
                // while keeping mid-sentence unquoted prose (`failed at C:\Users\Bob and ...`)
                // from over-redacting subsequent words.
                let mut probe = i;
                let mut sep_end = None;
                let max_probe = (i + 64).min(chars.len());
                while probe < max_probe {
                    let c = chars[probe];
                    if matches!(c, '\\' | '/') {
                        if probe > i && chars[probe - 1] != ' ' {
                            sep_end = Some(probe);
                        }
                        break;
                    }
                    if let Some(q) = opening_quote {
                        if c == q {
                            if probe > i {
                                let mut end_idx = probe;
                                while end_idx > i && chars[end_idx - 1] == ' ' {
                                    end_idx -= 1;
                                }
                                if end_idx > i {
                                    sep_end = Some(end_idx);
                                }
                            }
                            break;
                        }
                    }
                    if matches!(c, '\n' | '\r') {
                        if (preceded_by_assignment || at_line_start) && probe > i {
                            let mut end_idx = probe;
                            while end_idx > i && chars[end_idx - 1] == ' ' {
                                end_idx -= 1;
                            }
                            if end_idx > i {
                                sep_end = Some(end_idx);
                            }
                        }
                        break;
                    }
                    if matches!(
                        c,
                        '\t' | ':' | '=' | '"' | '\'' | '`' | ')' | ']' | '}' | ',' | ';'
                    ) {
                        if preceded_by_assignment
                            && probe > i
                            && matches!(c, ',' | ';' | ')' | ']' | '}')
                        {
                            let mut end_idx = probe;
                            while end_idx > i && chars[end_idx - 1] == ' ' {
                                end_idx -= 1;
                            }
                            if end_idx > i {
                                sep_end = Some(end_idx);
                            }
                        }
                        break;
                    }
                    probe += 1;
                }
                if sep_end.is_none()
                    && probe == chars.len()
                    && probe > i
                    && (preceded_by_assignment || at_line_start)
                {
                    let mut end_idx = probe;
                    while end_idx > i && chars[end_idx - 1] == ' ' {
                        end_idx -= 1;
                    }
                    if end_idx > i {
                        sep_end = Some(end_idx);
                    }
                }
                if let Some(end_idx) = sep_end {
                    i = end_idx;
                    continue;
                }
            }
            while i < chars.len()
                && !matches!(
                    chars[i],
                    '/' | '\\'
                        | ' '
                        | '\t'
                        | '\n'
                        | '\r'
                        | ':'
                        | '"'
                        | '\''
                        | ')'
                        | ']'
                        | ','
                        | ';'
                )
            {
                i += 1;
            }
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn scrub_query_strings(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '?'
            && i > 0
            && !chars[i - 1].is_whitespace()
            && chars.get(i + 1).is_some_and(|c| c.is_ascii_alphanumeric())
        {
            out.push_str("?<redacted>");
            i += 1;
            while i < chars.len()
                && !matches!(
                    chars[i],
                    ' ' | '\t' | '\n' | '\r' | '"' | '\'' | '>' | ')' | ']' | ','
                )
            {
                i += 1;
            }
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | '/' | '=' | '~')
}

fn has_unmatched_open_bracket(prefix: &str, open: char, close: char) -> bool {
    let mut depth = 0isize;
    for c in prefix.chars() {
        if c == open {
            depth += 1;
        } else if c == close && depth > 0 {
            depth -= 1;
        }
    }
    depth > 0
}

fn trim_outer_closing_delim(out: &str, chars: &[char], val_start: usize, mut end: usize) -> usize {
    while end > val_start {
        let pair = match chars[end - 1] {
            ')' => Some(('(', ')')),
            ']' => Some(('[', ']')),
            '}' => Some(('{', '}')),
            '>' => Some(('<', '>')),
            _ => None,
        };
        let Some((open, close)) = pair else {
            break;
        };
        let mut inner_depth = 0isize;
        for &c in &chars[val_start..end] {
            if c == open {
                inner_depth += 1;
            } else if c == close {
                inner_depth -= 1;
            }
        }
        if inner_depth < 0 && has_unmatched_open_bracket(out, open, close) {
            end -= 1;
            continue;
        }
        break;
    }
    end
}

fn matches_bs_quote(chars: &[char], pos: usize, bs_count: usize) -> bool {
    if pos + bs_count >= chars.len() {
        return false;
    }
    for k in 0..bs_count {
        if chars[pos + k] != '\\' {
            return false;
        }
    }
    chars[pos + bs_count] == '"'
}

fn consume_json_string_value(chars: &[char], start: usize, bs_count: usize) -> usize {
    let mut probe = start + bs_count + 1;
    if bs_count == 0 {
        while probe < chars.len() {
            if chars[probe] == '\\' && probe + 1 < chars.len() {
                probe += 2;
                continue;
            }
            if chars[probe] == '"' {
                probe += 1;
                break;
            }
            probe += 1;
        }
    } else {
        while probe < chars.len() {
            if matches!(chars[probe], '\r' | '\n') {
                break;
            }
            if chars[probe] == '\\' {
                let mut run = 0usize;
                while probe + run < chars.len() && chars[probe + run] == '\\' {
                    run += 1;
                }
                if probe + run < chars.len() && chars[probe + run] == '"' {
                    if run == bs_count {
                        probe += run + 1;
                        break;
                    }
                    probe += run + 1;
                    continue;
                }
                probe += run;
                continue;
            }
            probe += 1;
        }
    }
    probe
}

fn scrub_secrets_and_emails(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let rem: String = chars[i..].iter().collect();
        let lower = rem.to_ascii_lowercase();

        // Redact PEM private key blocks
        if lower.starts_with("-----begin ") && lower.contains("private key-----") {
            out.push_str("<redacted_private_key>");
            if let Some(end_idx) = lower.find("private key-----") {
                let after_begin = end_idx + "private key-----".len();
                if let Some(end_marker) = lower[after_begin..].find("-----end ") {
                    let tail_start = after_begin + end_marker;
                    if let Some(end_dashes) = lower[tail_start..].find("private key-----") {
                        let skip_bytes = tail_start + end_dashes + "private key-----".len();
                        i += rem[..skip_bytes].chars().count();
                        continue;
                    }
                }
            }
            break;
        }

        // Redact embedded URL credentials: scheme://user:pass@host -> scheme://<redacted>@host
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("socks5://")
            || lower.starts_with("socks5h://")
        {
            if let Some(scheme_end) = rem.find("://") {
                let auth_start = scheme_end + 3;
                let rest = &rem[auth_start..];
                let authority_end = rest
                    .find([
                        '/', '?', '#', ' ', '\t', '\n', '\r', '"', '\'', ')', ']', '>',
                    ])
                    .unwrap_or(rest.len());
                let authority = &rest[..authority_end];
                if let Some(at_pos) = authority.rfind('@') {
                    out.push_str(&rem[..auth_start]);
                    out.push_str("<redacted>@");
                    i += rem[..auth_start + at_pos + 1].chars().count();
                    continue;
                }
            }
        }

        // Redact JSON-quoted and escaped-JSON-quoted secret fields:
        // - string values: "access_token": "..." / \"X-API-Key\":\"...\"
        // - array-of-string header values: "X-API-Key": ["..."] / \"X-API-Key\":[\"...\" ]
        let json_bs_count = if chars[i] == '"' {
            Some(0usize)
        } else if chars[i] == '\\' {
            let mut bs = 0usize;
            while i + bs < chars.len() && chars[i + bs] == '\\' && bs < 4 {
                bs += 1;
            }
            if i + bs < chars.len() && chars[i + bs] == '"' && (bs == 1 || bs == 3) {
                Some(bs)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(bs_count) = json_bs_count {
            let key_start = i + bs_count + 1;
            let mut matched_json_key_end: Option<usize> = None;
            for jkey in [
                "access_token",
                "refresh_token",
                "session_token",
                "id_token",
                "api_key",
                "apikey",
                "password",
                "passwd",
                "client_secret",
                "private_key",
                "secret",
                "proxy-authorization",
                "authorization",
                "set-cookie",
                "cookie",
                "x-api-key",
                "x-goog-api-key",
                "x-auth-token",
                "token",
            ] {
                let klen = jkey.len();
                if key_start + klen + bs_count < chars.len()
                    && chars[key_start..key_start + klen]
                        .iter()
                        .zip(jkey.chars())
                        .all(|(a, b)| a.to_ascii_lowercase() == b)
                    && matches_bs_quote(&chars, key_start + klen, bs_count)
                {
                    matched_json_key_end = Some(key_start + klen + bs_count + 1);
                    break;
                }
            }
            if let Some(key_end) = matched_json_key_end {
                let mut probe = key_end;
                while probe < chars.len() && matches!(chars[probe], ' ' | '\t' | '\n' | '\r') {
                    probe += 1;
                }
                if probe < chars.len() && chars[probe] == ':' {
                    probe += 1;
                    while probe < chars.len() && matches!(chars[probe], ' ' | '\t' | '\n' | '\r') {
                        probe += 1;
                    }
                    // If the first-pass SecretScrubber inserted `[REDACTED]` before a
                    // newline-separated JSON string/array value (or consumed the opening
                    // `[` of a JSON array value), skip past it so the full value is still
                    // consumed and redacted cleanly.
                    let mut saw_redacted_sentinel = false;
                    if probe + 10 <= chars.len()
                        && chars[probe..probe + 10]
                            .iter()
                            .zip("[REDACTED]".chars())
                            .all(|(a, b)| *a == b)
                    {
                        saw_redacted_sentinel = true;
                        probe += 10;
                        while probe < chars.len()
                            && matches!(chars[probe], ' ' | '\t' | '\n' | '\r')
                        {
                            probe += 1;
                        }
                    }
                    let key_slice: String = chars[i..key_end].iter().collect();
                    let bs_prefix = "\\".repeat(bs_count);
                    if matches_bs_quote(&chars, probe, bs_count) {
                        probe = consume_json_string_value(&chars, probe, bs_count);
                        if saw_redacted_sentinel {
                            // If upstream SecretScrubber replaced the opening `[` of a JSON
                            // array with `[REDACTED]`, consume any remaining elements up to `]`.
                            let mut tail = probe;
                            let mut closed_orphan_array = false;
                            while tail < chars.len() {
                                if matches_bs_quote(&chars, tail, bs_count) {
                                    tail = consume_json_string_value(&chars, tail, bs_count);
                                    continue;
                                }
                                match chars[tail] {
                                    ']' => {
                                        tail += 1;
                                        closed_orphan_array = true;
                                        break;
                                    }
                                    '{' | '}' | ':' => break,
                                    _ => tail += 1,
                                }
                            }
                            if closed_orphan_array {
                                out.push_str(&key_slice);
                                out.push_str(&format!(":[{bs_prefix}\"<redacted>{bs_prefix}\"]"));
                                i = tail;
                                continue;
                            }
                        }
                        out.push_str(&key_slice);
                        out.push_str(&format!(":{bs_prefix}\"<redacted>{bs_prefix}\""));
                        i = probe;
                        continue;
                    } else if probe < chars.len() && chars[probe] == '[' {
                        out.push_str(&key_slice);
                        out.push_str(&format!(":[{bs_prefix}\"<redacted>{bs_prefix}\"]"));
                        probe += 1;
                        while probe < chars.len() {
                            if matches_bs_quote(&chars, probe, bs_count) {
                                probe = consume_json_string_value(&chars, probe, bs_count);
                                continue;
                            }
                            if chars[probe] == ']' {
                                probe += 1;
                                break;
                            }
                            probe += 1;
                        }
                        i = probe;
                        continue;
                    }
                }
            }
        }

        // Redact colon-delimited sensitive HTTP headers (consume full value including
        // RFC quoted substrings like `session="secret"` / Digest params and folded
        // continuation lines `\n  ...`, and skip `[REDACTED]` without leaving trailing `]`).
        let header_at_boundary = i == 0
            || !(chars[i - 1].is_ascii_alphanumeric()
                || chars[i - 1] == '-'
                || chars[i - 1] == '_');
        if header_at_boundary {
            let mut matched_hdr = None;
            for hdr in [
                "proxy-authorization:",
                "authorization:",
                "set-cookie:",
                "cookie:",
                "x-api-key:",
                "x-goog-api-key:",
                "x-auth-token:",
            ] {
                if lower.starts_with(hdr) {
                    matched_hdr = Some(hdr.len());
                    break;
                }
            }
            if let Some(hlen) = matched_hdr {
                out.push_str(&rem[..hlen]);
                i += hlen;
                while i < chars.len() && matches!(chars[i], ' ' | '\t') {
                    out.push(chars[i]);
                    i += 1;
                }
                // Handle folded header starting on the next indented line: `X-API-Key:\n  secret`
                if i < chars.len() && matches!(chars[i], '\r' | '\n') {
                    let mut fold = i;
                    while fold < chars.len() && matches!(chars[fold], '\r' | '\n') {
                        fold += 1;
                    }
                    if fold < chars.len() && matches!(chars[fold], ' ' | '\t') {
                        i = fold;
                        while i < chars.len() && matches!(chars[i], ' ' | '\t') {
                            i += 1;
                        }
                    }
                }
                out.push_str("<redacted>");
                if i < chars.len() && (chars[i] == '"' || chars[i] == '\'') {
                    let q = chars[i];
                    i += 1;
                    while i < chars.len() && chars[i] != q && chars[i] != '\n' && chars[i] != '\r' {
                        if chars[i] == '\\' && i + 1 < chars.len() {
                            i += 2;
                            continue;
                        }
                        i += 1;
                    }
                    if i < chars.len() && chars[i] == q {
                        i += 1;
                    }
                } else {
                    loop {
                        while i < chars.len() {
                            if chars[i] == '['
                                && i + 10 <= chars.len()
                                && chars[i..i + 10]
                                    .iter()
                                    .zip("[REDACTED]".chars())
                                    .all(|(a, b)| *a == b)
                            {
                                i += 10;
                                continue;
                            }
                            if chars[i] == '"' || chars[i] == '\'' {
                                let q = chars[i];
                                // If a closing JSON/struct delimiter follows the quoted string
                                // immediately, or the quote starts right at the value edge, stop
                                // at the closing quote if it is outside RFC header syntax; inside
                                // RFC header values (`Set-Cookie: a="secret"; HttpOnly`), consume
                                // the quoted substring cleanly.
                                i += 1;
                                while i < chars.len()
                                    && chars[i] != q
                                    && chars[i] != '\r'
                                    && chars[i] != '\n'
                                {
                                    if chars[i] == '\\' && i + 1 < chars.len() {
                                        i += 2;
                                        continue;
                                    }
                                    i += 1;
                                }
                                if i < chars.len() && chars[i] == q {
                                    i += 1;
                                }
                                continue;
                            }
                            if matches!(chars[i], '\r' | '\n' | '}' | ']' | '<' | '>') {
                                break;
                            }
                            i += 1;
                        }
                        // Consume folded HTTP header continuation lines (`\r?\n[ \t]+...`)
                        if i < chars.len() && matches!(chars[i], '\r' | '\n') {
                            let mut fold = i;
                            if chars[fold] == '\r'
                                && fold + 1 < chars.len()
                                && chars[fold + 1] == '\n'
                            {
                                fold += 2;
                            } else {
                                fold += 1;
                            }
                            if fold < chars.len() && matches!(chars[fold], ' ' | '\t') {
                                i = fold;
                                continue;
                            }
                        }
                        break;
                    }
                }
                continue;
            }
        }

        // Redact Authorization headers: Bearer / Basic <token>
        if lower.starts_with("bearer ") || lower.starts_with("basic ") {
            let head_len = if lower.starts_with("bearer ") { 7 } else { 6 };
            out.push_str(&rem[..head_len]);
            out.push_str("<redacted>");
            i += head_len;
            while i < chars.len() && is_token_char(chars[i]) {
                i += 1;
            }
            continue;
        }

        // Redact `.netrc` and whitespace/spaced assignment password entries:
        // `password <secret>`, `password "secret"`, `password\n  secret`, `password = secret`,
        // `password : secret`.
        if header_at_boundary {
            let netrc_len = if lower.starts_with("password")
                && chars
                    .get(i + "password".len())
                    .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
            {
                Some("password".len())
            } else if lower.starts_with("passwd")
                && chars
                    .get(i + "passwd".len())
                    .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
            {
                Some("passwd".len())
            } else {
                None
            };
            if let Some(nlen) = netrc_len {
                let mut probe = i + nlen;
                while probe < chars.len() && matches!(chars[probe], ' ' | '\t' | '\n' | '\r') {
                    probe += 1;
                }
                let mut sep_char = None;
                if probe < chars.len() && matches!(chars[probe], '=' | ':') {
                    sep_char = Some(chars[probe]);
                    probe += 1;
                    while probe < chars.len() && matches!(chars[probe], ' ' | '\t') {
                        probe += 1;
                    }
                }
                if probe < chars.len() && (chars[probe] == '"' || chars[probe] == '\'') {
                    let q = chars[probe];
                    probe += 1;
                    while probe < chars.len()
                        && chars[probe] != q
                        && chars[probe] != '\r'
                        && chars[probe] != '\n'
                    {
                        if chars[probe] == '\\' && probe + 1 < chars.len() {
                            probe += 2;
                            continue;
                        }
                        probe += 1;
                    }
                    if probe < chars.len() && chars[probe] == q {
                        probe += 1;
                    }
                    out.push_str(&rem[..nlen]);
                    if let Some(sc) = sep_char {
                        out.push(sc);
                    } else {
                        out.push(' ');
                    }
                    out.push_str("<redacted>");
                    i = probe;
                    continue;
                }
                let val_start = probe;
                while probe < chars.len() && !matches!(chars[probe], ' ' | '\t' | '\r' | '\n') {
                    probe += 1;
                }
                probe = trim_outer_closing_delim(&out, &chars, val_start, probe);
                if probe > val_start {
                    let val_str: String = chars[val_start..probe].iter().collect();
                    if val_str != "<redacted>" && val_str != "[REDACTED]" {
                        out.push_str(&rem[..nlen]);
                        if let Some(sc) = sep_char {
                            out.push(sc);
                        } else {
                            out.push(' ');
                        }
                        out.push_str("<redacted>");
                        i = probe;
                        continue;
                    }
                }
            }
        }

        // Redact key=value / secret=value style assignments
        let mut matched_kv = None;
        for kw in [
            "api_key=",
            "apikey=",
            "access_token=",
            "refresh_token=",
            "session_token=",
            "client_secret=",
            "private_key=",
            "token=",
            "password=",
            "passwd=",
            "secret=",
            "cookie=",
            "authorization=",
        ] {
            if lower.starts_with(kw) {
                matched_kv = Some(kw.len());
                break;
            }
        }
        if let Some(klen) = matched_kv {
            out.push_str(&rem[..klen]);
            i += klen;
            while i < chars.len() && chars[i] == ' ' {
                out.push(' ');
                i += 1;
            }
            out.push_str("<redacted>");
            if i < chars.len() && (chars[i] == '"' || chars[i] == '\'') {
                let q = chars[i];
                i += 1;
                while i < chars.len() && chars[i] != q {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 2;
                        continue;
                    }
                    i += 1;
                }
                if i < chars.len() {
                    i += 1;
                }
            } else {
                let val_start = i;
                // Skip leading `[REDACTED]` inserted by an earlier pass so any trailing
                // special-character suffix (e.g. `#123` or `!@#$;,)`) is also consumed.
                if i + 10 <= chars.len()
                    && chars[i..i + 10]
                        .iter()
                        .zip("[REDACTED]".chars())
                        .all(|(a, b)| *a == b)
                {
                    i += 10;
                }
                while i < chars.len()
                    && !matches!(
                        chars[i],
                        '&' | ' ' | '\t' | '\r' | '\n' | '"' | '\'' | '<' | '>'
                    )
                {
                    i += 1;
                }
                i = trim_outer_closing_delim(&out, &chars, val_start, i);
            }
            continue;
        }

        // Redact standalone JWTs (eyJ<hdr>.eyJ<payload>.<sig>) and Google OAuth (ya29.*)
        let at_boundary = i == 0 || !chars[i - 1].is_ascii_alphanumeric();
        if at_boundary && rem.starts_with("eyJ") {
            let mut end = i;
            let mut dots = 0usize;
            while end < chars.len()
                && (chars[end].is_ascii_alphanumeric() || matches!(chars[end], '_' | '-' | '.'))
            {
                if chars[end] == '.' {
                    dots += 1;
                }
                end += 1;
            }
            if dots >= 2 && end - i >= 24 {
                out.push_str("<redacted_jwt>");
                i = end;
                continue;
            }
        }
        if at_boundary && lower.starts_with("ya29.") {
            let mut end = i + 5;
            while end < chars.len()
                && (chars[end].is_ascii_alphanumeric() || matches!(chars[end], '_' | '-' | '.'))
            {
                end += 1;
            }
            if end - i >= 10 {
                out.push_str("<redacted_token>");
                i = end;
                continue;
            }
        }

        // Redact known API key / token prefixes when embedded standalone
        if at_boundary {
            let key_prefix = [
                "sk-ant-",
                "sk-",
                "eos_sess_",
                "eos_",
                "github_pat_",
                "ghp_",
                "gho_",
                "hf_",
                "akia",
                "aiza",
                "gocspx-",
            ]
            .into_iter()
            .find(|p| lower.starts_with(p));
            if let Some(pref) = key_prefix {
                let mut end = i + pref.len();
                while end < chars.len()
                    && (chars[end].is_ascii_alphanumeric()
                        || chars[end] == '_'
                        || chars[end] == '-')
                {
                    end += 1;
                }
                let min_len = if pref == "hf_" { 10 } else { 12 };
                if end - i >= min_len {
                    out.push_str("<redacted_key>");
                    i = end;
                    continue;
                }
            }
        }

        // Redact email addresses local@domain.tld
        if chars[i] == '@' && !out.is_empty() {
            let mut local_start = out.len();
            while local_start > 0 {
                let b = out.as_bytes()[local_start - 1] as char;
                if b.is_ascii_alphanumeric() || matches!(b, '.' | '_' | '-' | '+') {
                    local_start -= 1;
                } else {
                    break;
                }
            }
            if local_start < out.len() {
                let mut end = i + 1;
                let mut saw_dot = false;
                while end < chars.len()
                    && (chars[end].is_ascii_alphanumeric()
                        || chars[end] == '.'
                        || chars[end] == '-')
                {
                    if chars[end] == '.' {
                        saw_dot = true;
                    }
                    end += 1;
                }
                if saw_dot && end > i + 3 {
                    out.truncate(local_start);
                    out.push_str("<redacted_email>");
                    i = end;
                    continue;
                }
            }
        }

        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn sanitize_diagnostic_text(raw: &str, max_len: usize) -> String {
    let cleaned_ctrl: String = raw
        .chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let provider_scrubbed = insar_provider::diagnostics::SecretScrubber::new().scrub(&cleaned_ctrl);
    let no_paths = scrub_user_home_paths(&provider_scrubbed);
    let no_query = scrub_query_strings(&no_paths);
    let no_secrets = scrub_secrets_and_emails(&no_query);
    truncate_chars(no_secrets.trim(), max_len)
}

fn read_reports_unlocked(app_data_dir: &Path) -> Vec<SanitizedErrorReport> {
    let path = diagnostics_file_path(app_data_dir);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut reports: Vec<SanitizedErrorReport> = raw
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<SanitizedErrorReport>(line).ok())
        .collect();
    if reports.len() > MAX_LOCAL_REPORTS {
        let keep_from = reports.len() - MAX_LOCAL_REPORTS;
        reports = reports.split_off(keep_from);
    }
    reports
}

fn write_reports_unlocked(
    app_data_dir: &Path,
    reports: &[SanitizedErrorReport],
) -> Result<(), String> {
    let dir = app_data_dir.join(DIAGNOSTICS_DIR);
    std::fs::create_dir_all(&dir).map_err(|err| format!("创建诊断目录失败: {err}"))?;
    let path = diagnostics_file_path(app_data_dir);
    let bounded = if reports.len() > MAX_LOCAL_REPORTS {
        &reports[reports.len() - MAX_LOCAL_REPORTS..]
    } else {
        reports
    };
    let mut buf = Vec::new();
    for report in bounded {
        let line =
            serde_json::to_string(report).map_err(|err| format!("序列化诊断记录失败: {err}"))?;
        buf.extend_from_slice(line.as_bytes());
        buf.push(b'\n');
    }
    let tmp = dir.join(format!(
        ".error_reports.{}.{}.tmp",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    {
        let mut f =
            std::fs::File::create(&tmp).map_err(|err| format!("写入诊断缓存失败: {err}"))?;
        f.write_all(&buf)
            .map_err(|err| format!("写入诊断数据失败: {err}"))?;
        let _ = f.sync_all();
    }
    if let Err(err) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("保存诊断记录失败: {err}"));
    }
    Ok(())
}

pub fn diagnostics_state(app_data_dir: &Path) -> DiagnosticsStateView {
    let enabled = get_diagnostics_upload_enabled(app_data_dir);
    let reports = {
        let _guard = file_guard();
        read_reports_unlocked(app_data_dir)
    };
    let pending_count = reports.iter().filter(|r| !r.uploaded).count();
    DiagnosticsStateView {
        enabled,
        total_count: reports.len(),
        pending_count,
    }
}

pub fn set_diagnostics_enabled_state(
    app_data_dir: &Path,
    enabled: bool,
) -> Result<DiagnosticsStateView, String> {
    set_diagnostics_upload_enabled(app_data_dir, enabled)?;
    Ok(diagnostics_state(app_data_dir))
}

pub fn list_diagnostics(app_data_dir: &Path) -> Vec<SanitizedErrorReport> {
    let mut reports = {
        let _guard = file_guard();
        read_reports_unlocked(app_data_dir)
    };
    reports.reverse();
    reports
}

pub fn clear_diagnostics(app_data_dir: &Path) -> Result<DiagnosticsStateView, String> {
    {
        let _guard = file_guard();
        let path = diagnostics_file_path(app_data_dir);
        if path.exists() {
            std::fs::remove_file(&path).map_err(|err| format!("清空本地诊断记录失败: {err}"))?;
        }
    }
    Ok(diagnostics_state(app_data_dir))
}

/// Assemble a strictly scrubbed support diagnostics bundle (app version, OS/arch,
/// active network mode, connectivity summary, and bounded recent errors) safe to
/// copy or attach to a bug report with zero credentials, home paths, or AOI data.
pub fn build_support_diagnostics_bundle(
    app_data_dir: &Path,
    app_version: &str,
    active_network_mode: &str,
    connectivity_probes: &[SupportDiagnosticsConnectivityItem],
) -> SupportDiagnosticsBundle {
    let state = diagnostics_state(app_data_dir);
    let recent_errors: Vec<SanitizedErrorReport> = list_diagnostics(app_data_dir)
        .into_iter()
        .take(MAX_LOCAL_REPORTS)
        .map(|mut rec| {
            rec.source = sanitize_diagnostic_text(&rec.source, MAX_SOURCE_LEN);
            rec.sanitized_message =
                sanitize_diagnostic_text(&rec.sanitized_message, MAX_MESSAGE_LEN);
            rec.sanitized_stack = sanitize_diagnostic_text(&rec.sanitized_stack, MAX_STACK_LEN);
            rec
        })
        .collect();

    let connectivity_summary = connectivity_probes
        .iter()
        .map(|item| SupportDiagnosticsConnectivityItem {
            id: sanitize_diagnostic_text(&item.id, 64),
            site: sanitize_diagnostic_text(&item.site, 200),
            ok: item.ok,
            latency_ms: item.latency_ms,
            http_status: item.http_status,
            error_code: sanitize_diagnostic_text(&item.error_code, 64),
        })
        .collect();

    let clean_mode = sanitize_diagnostic_text(active_network_mode, 64);
    SupportDiagnosticsBundle {
        schema_version: 1,
        generated_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        app_version: truncate_chars(app_version.trim(), 48),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        active_network_mode: if clean_mode.is_empty() {
            "auto".to_owned()
        } else {
            clean_mode
        },
        diagnostics_upload_enabled: state.enabled,
        connectivity_summary,
        recent_errors,
    }
}

pub fn serialize_support_diagnostics_bundle_json(
    bundle: &SupportDiagnosticsBundle,
) -> Result<String, String> {
    serde_json::to_string_pretty(bundle).map_err(|err| format!("序列化诊断包失败: {err}"))
}

fn read_active_network_mode(app_data_dir: &Path) -> String {
    let path = app_data_dir.join("network-settings.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return "auto".to_owned();
    };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return "auto".to_owned();
    };
    doc.get("global_mode")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| "auto".to_owned())
}

#[tauri::command]
pub async fn shell_diagnostics_export_bundle(
    window: tauri::WebviewWindow,
) -> Result<String, crate::ShellError> {
    crate::commands::validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let app_version = app.package_info().version.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<crate::application::ApplicationServiceState>();
        let app_data = crate::application::resolve_app_data_dir(&state);
        let active_mode = read_active_network_mode(&app_data);
        let probes: Vec<SupportDiagnosticsConnectivityItem> = state
            .probe_provider_connectivity()
            .unwrap_or_default()
            .into_iter()
            .map(|item| SupportDiagnosticsConnectivityItem {
                id: item.id,
                site: item.site,
                ok: item.ok,
                latency_ms: item.latency_ms,
                http_status: item.http_status,
                error_code: item.error_code,
            })
            .collect();
        let bundle =
            build_support_diagnostics_bundle(&app_data, &app_version, &active_mode, &probes);
        serialize_support_diagnostics_bundle_json(&bundle).map_err(|msg| {
            crate::ShellError::application_service_with_context("DIAGNOSTICS_EXPORT_FAILED", msg)
        })
    })
    .await
    .map_err(|_| crate::ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

pub fn build_sanitized_report(
    input: DiagnosticsRecordInput,
    app_version: &str,
) -> SanitizedErrorReport {
    let category = normalize_category(&input.category);
    let error_code = normalize_error_code(input.error_code.as_deref());
    let source =
        sanitize_diagnostic_text(input.source.as_deref().unwrap_or("desktop"), MAX_SOURCE_LEN);
    let sanitized_message = sanitize_diagnostic_text(&input.message, MAX_MESSAGE_LEN);
    let sanitized_stack =
        sanitize_diagnostic_text(input.stack.as_deref().unwrap_or(""), MAX_STACK_LEN);
    SanitizedErrorReport {
        report_id: random_report_id(),
        created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        app_version: truncate_chars(app_version.trim(), 48),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        category,
        error_code,
        http_status: input.http_status,
        source: if source.is_empty() {
            "desktop".to_owned()
        } else {
            source
        },
        sanitized_message,
        sanitized_stack,
        uploaded: false,
    }
}

pub fn append_local_diagnostic_report(
    app_data_dir: &Path,
    report: SanitizedErrorReport,
) -> Result<SanitizedErrorReport, String> {
    let _guard = file_guard();
    let mut reports = read_reports_unlocked(app_data_dir);
    reports.push(report.clone());
    if reports.len() > MAX_LOCAL_REPORTS {
        let keep_from = reports.len() - MAX_LOCAL_REPORTS;
        reports = reports.split_off(keep_from);
    }
    write_reports_unlocked(app_data_dir, &reports)?;
    Ok(report)
}

fn diagnostics_endpoint() -> String {
    std::env::var("EOSTAGE_DIAGNOSTICS_ENDPOINT")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_DIAGNOSTICS_ENDPOINT.to_owned())
}

fn post_reports_batch_to_endpoint(
    application: &AgentApplication,
    endpoint: &str,
    reports: &[SanitizedErrorReport],
) -> Result<(), String> {
    if reports.is_empty() {
        return Ok(());
    }
    let client = build_http_client(application, Duration::from_secs(8))?;
    let resp = client
        .post(endpoint)
        .json(&serde_json::json!({ "reports": reports }))
        .send()
        .map_err(|err| format!("发送异常诊断失败: {err}"))?;
    if !resp.status().is_success() {
        return Err(format!("异常诊断服务返回 HTTP {}", resp.status().as_u16()));
    }
    Ok(())
}

fn post_reports_batch(
    application: &AgentApplication,
    reports: &[SanitizedErrorReport],
) -> Result<(), String> {
    post_reports_batch_to_endpoint(application, &diagnostics_endpoint(), reports)
}

fn mark_reports_uploaded(app_data_dir: &Path, ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    let _guard = file_guard();
    let mut reports = read_reports_unlocked(app_data_dir);
    let mut changed = false;
    for r in &mut reports {
        if !r.uploaded && ids.iter().any(|id| id == &r.report_id) {
            r.uploaded = true;
            changed = true;
        }
    }
    if changed {
        let _ = write_reports_unlocked(app_data_dir, &reports);
    }
}

pub fn record_diagnostic_and_maybe_upload(
    app_data_dir: &Path,
    app_version: &str,
    input: DiagnosticsRecordInput,
    application: Option<AgentApplication>,
) -> Result<SanitizedErrorReport, String> {
    let report = build_sanitized_report(input, app_version);
    let saved = append_local_diagnostic_report(app_data_dir, report)?;
    if get_diagnostics_upload_enabled(app_data_dir) {
        if let Some(app) = application {
            let signature = format!("{}|{}|{}", saved.category, saved.error_code, saved.source);
            let allowed = {
                let mut limiter = rate_limiter();
                limiter.allow_and_record(&signature, Instant::now())
            };
            if allowed {
                let data_dir = app_data_dir.to_path_buf();
                let item = saved.clone();
                std::thread::spawn(move || {
                    if post_reports_batch(&app, std::slice::from_ref(&item)).is_ok() {
                        mark_reports_uploaded(&data_dir, &[item.report_id]);
                    }
                });
            }
        }
    }
    Ok(saved)
}

fn serialized_batch_len(reports: &[SanitizedErrorReport]) -> usize {
    serde_json::to_vec(&serde_json::json!({ "reports": reports }))
        .map(|buf| buf.len())
        .unwrap_or(usize::MAX)
}

fn build_upload_batches(pending: &[SanitizedErrorReport]) -> Vec<&[SanitizedErrorReport]> {
    let mut batches = Vec::new();
    let mut start = 0usize;
    while start < pending.len() {
        let mut end = start + 1;
        while end < pending.len() && (end - start) < MAX_UPLOAD_BATCH_COUNT {
            if serialized_batch_len(&pending[start..=end]) > MAX_UPLOAD_BATCH_BYTES {
                break;
            }
            end += 1;
        }
        batches.push(&pending[start..end]);
        start = end;
    }
    batches
}

fn post_reports_batch_with_split(
    application: &AgentApplication,
    endpoint: &str,
    batch: &[SanitizedErrorReport],
    uploaded: &mut usize,
    failed: &mut usize,
    uploaded_ids: &mut Vec<String>,
) {
    match post_reports_batch_to_endpoint(application, endpoint, batch) {
        Ok(()) => {
            *uploaded += batch.len();
            for r in batch {
                uploaded_ids.push(r.report_id.clone());
            }
        }
        Err(err) if batch.len() > 1 && err.contains("HTTP 413") => {
            let (left, right) = batch.split_at(batch.len() / 2);
            post_reports_batch_with_split(
                application,
                endpoint,
                left,
                uploaded,
                failed,
                uploaded_ids,
            );
            post_reports_batch_with_split(
                application,
                endpoint,
                right,
                uploaded,
                failed,
                uploaded_ids,
            );
        }
        Err(_) => {
            *failed += batch.len();
        }
    }
}

pub fn upload_pending_diagnostics(
    app_data_dir: &Path,
    application: &AgentApplication,
) -> Result<DiagnosticsUploadOutcome, String> {
    upload_pending_diagnostics_to_endpoint(app_data_dir, application, &diagnostics_endpoint())
}

fn upload_pending_diagnostics_to_endpoint(
    app_data_dir: &Path,
    application: &AgentApplication,
    endpoint: &str,
) -> Result<DiagnosticsUploadOutcome, String> {
    let pending: Vec<SanitizedErrorReport> = {
        let _guard = file_guard();
        read_reports_unlocked(app_data_dir)
            .into_iter()
            .filter(|r| !r.uploaded)
            .collect()
    };
    if pending.is_empty() {
        return Ok(DiagnosticsUploadOutcome {
            attempted: 0,
            uploaded: 0,
            failed: 0,
            message_zh: "没有待上报的本地诊断记录。".to_owned(),
        });
    }

    let mut uploaded = 0usize;
    let mut failed = 0usize;
    let mut uploaded_ids = Vec::new();
    for chunk in build_upload_batches(&pending) {
        post_reports_batch_with_split(
            application,
            endpoint,
            chunk,
            &mut uploaded,
            &mut failed,
            &mut uploaded_ids,
        );
    }
    mark_reports_uploaded(app_data_dir, &uploaded_ids);
    let message_zh = if failed == 0 {
        format!("已成功上报 {} 条脱敏诊断记录。", uploaded)
    } else if uploaded > 0 {
        format!("已上报 {} 条记录，另有 {} 条发送失败。", uploaded, failed)
    } else {
        "暂时无法连接诊断服务，记录已保留在本机。".to_owned()
    };
    Ok(DiagnosticsUploadOutcome {
        attempted: pending.len(),
        uploaded,
        failed,
        message_zh,
    })
}

/// Install a chained panic hook that records scrubbed crash summaries locally
/// without performing any network I/O inside the panic handler.
pub fn install_panic_hook(app_data_dir: PathBuf, app_version: String) {
    PANIC_HOOK_ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let payload_msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_owned()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "Rust panic".to_owned()
            };
            let location = info
                .location()
                .map(|loc| format!("{}:{}", loc.file(), loc.line()))
                .unwrap_or_else(|| "unknown".to_owned());
            let backtrace = std::backtrace::Backtrace::capture();
            let report = build_sanitized_report(
                DiagnosticsRecordInput {
                    category: "rust_panic".to_owned(),
                    error_code: Some("RUST_PANIC".to_owned()),
                    http_status: None,
                    source: Some(location),
                    message: payload_msg,
                    stack: Some(backtrace.to_string()),
                },
                &app_version,
            );
            let _ = append_local_diagnostic_report(&app_data_dir, report);
            prev(info);
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    static TEST_SEQ: AtomicUsize = AtomicUsize::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "eostage-diag-test-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sanitize_scrubs_home_paths_secrets_emails_and_queries() {
        let raw = "Error at /Users/alice/EOStage/src/app.rs and C:\\Users\\Bob\\work\\file.txt with Bearer secretToken12345 and sk-abc1234567890xyz for alice@example.com on https://api.example.com/v1?api_key=xyz987&code=111";
        let scrubbed = sanitize_diagnostic_text(raw, 1000);
        assert!(!scrubbed.contains("alice"));
        assert!(!scrubbed.contains("Bob"));
        assert!(!scrubbed.contains("secretToken12345"));
        assert!(!scrubbed.contains("sk-abc1234567890xyz"));
        assert!(!scrubbed.contains("alice@example.com"));
        assert!(!scrubbed.contains("xyz987"));
        assert!(scrubbed.contains("<HOME>"));
        assert!(scrubbed.contains("<redacted>"));
        assert!(scrubbed.contains("<redacted_key>"));
        assert!(scrubbed.contains("<redacted_email>"));
    }

    #[test]
    fn rolling_store_caps_at_fifty_and_defaults_upload_disabled() {
        let dir = temp_dir("cap");
        let st0 = diagnostics_state(&dir);
        assert!(!st0.enabled);
        assert_eq!(st0.total_count, 0);

        for i in 0..60 {
            let report = build_sanitized_report(
                DiagnosticsRecordInput {
                    category: "frontend_error".to_owned(),
                    error_code: Some(format!("E_{i}")),
                    http_status: None,
                    source: Some("ui".to_owned()),
                    message: format!("msg {i}"),
                    stack: None,
                },
                "2.2.0-beta.0",
            );
            append_local_diagnostic_report(&dir, report).unwrap();
        }
        let items = list_diagnostics(&dir);
        assert_eq!(items.len(), 50);
        assert_eq!(items[0].error_code, "E_59");
        assert_eq!(items[49].error_code, "E_10");

        let cleared = clear_diagnostics(&dir).unwrap();
        assert_eq!(cleared.total_count, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_mode_never_auto_uploads_while_explicit_upload_marks_uploaded() {
        let dir = temp_dir("upload");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut s = stream;
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}",
                );
            }
        });
        let endpoint = format!("http://{addr}/eostage/v1/diagnostics/report");

        let svc =
            crate::application::ApplicationServiceState::with_store_path(dir.join("tasks.sqlite3"));
        let app = svc.agent_application();
        record_diagnostic_and_maybe_upload(
            &dir,
            "2.2.0-beta.0",
            DiagnosticsRecordInput {
                category: "backend_error".to_owned(),
                error_code: Some("OFFLINE_CHECK".to_owned()),
                http_status: Some(502),
                source: Some("test".to_owned()),
                message: "gateway error for user@test.com".to_owned(),
                stack: None,
            },
            Some(app.clone()),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let outcome = upload_pending_diagnostics_to_endpoint(&dir, &app, &endpoint).unwrap();
        assert_eq!(outcome.uploaded, 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(diagnostics_state(&dir).pending_count, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn upload_pending_diagnostics_splits_batches_under_byte_budget() {
        let dir = temp_dir("byte-budget");
        set_diagnostics_upload_enabled(&dir, false).unwrap();

        let svc =
            crate::application::ApplicationServiceState::with_store_path(dir.join("tasks.sqlite3"));
        let app = svc.agent_application();
        let long_stack = "x".repeat(MAX_STACK_LEN);
        let long_msg = "m".repeat(MAX_MESSAGE_LEN);
        for i in 0..6 {
            record_diagnostic_and_maybe_upload(
                &dir,
                "2.2.0-beta.0",
                DiagnosticsRecordInput {
                    category: "frontend_error".to_owned(),
                    error_code: Some(format!("ERR_{i}")),
                    http_status: Some(500),
                    source: Some("App.tsx".to_owned()),
                    message: long_msg.clone(),
                    stack: Some(long_stack.clone()),
                },
                Some(app.clone()),
            )
            .unwrap();
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let batch_lengths = Arc::new(Mutex::new(Vec::<usize>::new()));
        let batch_lengths_srv = Arc::clone(&batch_lengths);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut s = stream;
                let _ = s.set_read_timeout(Some(Duration::from_millis(300)));
                let mut raw = Vec::new();
                let mut tmp = [0u8; 4096];
                while let Ok(n) = s.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&raw[..pos]).to_ascii_lowercase();
                        let cl = headers
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if raw.len() >= pos + 4 + cl {
                            batch_lengths_srv.lock().unwrap().push(cl);
                            break;
                        }
                    }
                }
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}",
                );
            }
        });
        let endpoint = format!("http://{addr}/eostage/v1/diagnostics/report");

        let outcome = upload_pending_diagnostics_to_endpoint(&dir, &app, &endpoint).unwrap();
        assert_eq!(outcome.attempted, 6);
        assert_eq!(outcome.uploaded, 6);
        assert_eq!(outcome.failed, 0);
        assert_eq!(diagnostics_state(&dir).pending_count, 0);

        let lengths = batch_lengths.lock().unwrap().clone();
        assert!(
            lengths.len() >= 2,
            "6 large stack-bearing reports must split across >= 2 batches, got {lengths:?}"
        );
        for len in &lengths {
            assert!(
                *len <= MAX_UPLOAD_BATCH_BYTES,
                "each batch body ({len} B) must stay <= {MAX_UPLOAD_BATCH_BYTES} B"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn support_diagnostics_bundle_combines_metadata_connectivity_and_scrubs_all_secrets() {
        let dir = temp_dir("support-bundle");
        let report = build_sanitized_report(
            DiagnosticsRecordInput {
                category: "backend_error".to_owned(),
                error_code: Some("STAC_SERVER_ERROR".to_owned()),
                http_status: Some(503),
                source: Some("http://proxyuser:proxypass@127.0.0.1:7890/search".to_owned()),
                message: "Request failed at /Users/alice/work with Bearer topSecretToken999 and sk-secret1234567890".to_owned(),
                stack: Some("email alice@example.com query https://host.example/api?token=abc123".to_owned()),
            },
            "0.2.0",
        );
        append_local_diagnostic_report(&dir, report).unwrap();

        let probes = vec![SupportDiagnosticsConnectivityItem {
            id: "mpc".to_owned(),
            site: "https://user:pass@planetarycomputer.microsoft.com/api?sig=supersecret"
                .to_owned(),
            ok: false,
            latency_ms: 420,
            http_status: Some(503),
            error_code: "STAC_SERVER_ERROR".to_owned(),
        }];

        let bundle = build_support_diagnostics_bundle(
            &dir,
            "0.2.0",
            "proxy:http://admin:s3cr3t@127.0.0.1:7890",
            &probes,
        );
        let serialized = serialize_support_diagnostics_bundle_json(&bundle).unwrap();

        assert_eq!(bundle.schema_version, 1);
        assert_eq!(bundle.app_version, "0.2.0");
        assert_eq!(bundle.os, std::env::consts::OS);
        assert_eq!(bundle.arch, std::env::consts::ARCH);
        assert_eq!(bundle.connectivity_summary.len(), 1);
        assert_eq!(bundle.recent_errors.len(), 1);

        for forbidden in [
            "proxyuser",
            "proxypass",
            "topSecretToken999",
            "sk-secret1234567890",
            "alice",
            "abc123",
            "supersecret",
            "s3cr3t",
        ] {
            assert!(
                !serialized.contains(forbidden),
                "support diagnostics bundle leaked secret {forbidden}: {serialized}"
            );
        }
        assert!(serialized.contains("<redacted>"));
        assert!(serialized.contains("<HOME>"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_redacts_json_secrets_ya29_jwt_pem_and_cloud_tokens() {
        let tok_ya29 = format!("{}{}", "ya29.", "syntheticOAuthFixture99");
        let tok_pwd = format!("{}{}", "syntheticPwd", "Fixture123");
        let tok_csec = format!("{}{}", "GOCSPX-", "syntheticClientVal");
        let tok_aws = format!("{}{}", "AKIA", "SYNTHETICTEST0001");
        let tok_rt = format!("{}{}", "rt_synthetic_", "fixture_val");
        let pem_body = "MIIEvAIBADANBgkqhkiG";
        let tok_jwt = format!(
            "{}.{}.{}",
            "eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9",
            "eyJzdWIiOiIxMjM0NTY3ODkwIn0",
            "syntheticSigPart123"
        );
        let tok_gh = format!("{}{}", "github_pat_", "11SYNTHETIC1234567");
        let tok_hf = format!("{}{}", "hf_", "syntheticHfToken99");
        let tok_ya29_2 = format!("{}{}", "ya29.", "standaloneFixture987");
        let tok_aws_2 = format!("{}{}", "AKIA", "SYNTHETICTEST0002");

        let raw = format!(
            r#"{{"access_token":"{tok_ya29}","password":"{tok_pwd}","client_secret":"{tok_csec}","api_key":"{tok_aws}","refresh_token":"{tok_rt}","private_key":"-----BEGIN PRIVATE KEY-----\n{pem_body}\n-----END PRIVATE KEY-----"}} jwt={tok_jwt} gh={tok_gh} hf={tok_hf} oauth={tok_ya29_2} aws={tok_aws_2}"#
        );
        let scrubbed = sanitize_diagnostic_text(&raw, 2000);
        for leaked in [
            "syntheticOAuthFixture99",
            "syntheticPwdFixture123",
            "syntheticClientVal",
            "SYNTHETICTEST0001",
            "rt_synthetic_fixture_val",
            pem_body,
            "syntheticSigPart123",
            "11SYNTHETIC1234567",
            "syntheticHfToken99",
            "standaloneFixture987",
            "SYNTHETICTEST0002",
        ] {
            assert!(
                !scrubbed.contains(leaked),
                "sanitizer leaked secret {leaked}: {scrubbed}"
            );
        }
        assert!(scrubbed.contains("<redacted>"), "{scrubbed}");
        assert!(scrubbed.contains("<redacted_jwt>"), "{scrubbed}");
        assert!(scrubbed.contains("<redacted_token>"), "{scrubbed}");
        assert!(scrubbed.contains("<redacted_key>"), "{scrubbed}");
    }

    #[test]
    fn sanitize_redacts_http_auth_cookies_api_key_headers_netrc_and_spaced_windows_users() {
        let cases: &[(&str, &str, &[&str])] = &[
            (
                "Authorization: Bearer header",
                "Header Authorization: Bearer secretAuthHeaderTok_112233 failed",
                &["secretAuthHeaderTok_112233"],
            ),
            (
                "Authorization: Basic header",
                "Authorization: Basic dXNlcjpwYXNzMTIzNDU=",
                &["dXNlcjpwYXNzMTIzNDU="],
            ),
            (
                "Proxy-Authorization header",
                "Proxy-Authorization: Basic cHJveHk6c2VjcmV0",
                &["cHJveHk6c2VjcmV0"],
            ),
            (
                "Cookie header",
                "Cookie: session_id=cookieSecretVal_445566; csrftoken=csrfSecret_7788",
                &["cookieSecretVal_445566", "csrfSecret_7788"],
            ),
            (
                "Set-Cookie header",
                "Set-Cookie: JSESSIONID=setCookieSecret_9900; HttpOnly",
                &["setCookieSecret_9900"],
            ),
            (
                "X-API-Key header",
                "X-API-Key: xApiKeySecretVal_5566",
                &["xApiKeySecretVal_5566"],
            ),
            (
                "X-Goog-Api-Key header",
                "X-Goog-Api-Key: googKeySecretVal_3344",
                &["googKeySecretVal_3344"],
            ),
            (
                "X-Auth-Token header",
                "X-Auth-Token: authTokenSecretVal_7711",
                &["authTokenSecretVal_7711"],
            ),
            (
                "netrc password",
                "machine urs.earthdata.nasa.gov login researcher password netrcSecretPass_8899",
                &["netrcSecretPass_8899"],
            ),
            (
                "Windows username with space",
                r"failed reading C:\Users\Alice Smith\AppData\Local\EOStage\v3\tasks.sqlite3",
                &["Alice", "Smith"],
            ),
            (
                "JSON-escaped Windows path with space",
                r#"{"path":"C:\\Users\\Alice Smith\\AppData\\Local\\EOStage\\v3\\tasks.sqlite3"}"#,
                &["Alice", "Smith"],
            ),
            (
                "Double-escaped JSON Windows path",
                r#"{\"path\":\"C:\\\\Users\\\\Alice Smith\\\\Documents\\\\scene.tif\"}"#,
                &["Alice", "Smith"],
            ),
            (
                "RFC quoted Set-Cookie",
                r#"Set-Cookie: session="topSecretCookie123"; HttpOnly"#,
                &["topSecretCookie123"],
            ),
            (
                "Digest Authorization header",
                r#"Authorization: Digest username="alice", nonce="secretNonce", response="secretDigestHash""#,
                &["secretNonce", "secretDigestHash"],
            ),
            (
                "Multiline JSON X-API-Key",
                "{\"X-API-Key\":\n  \"multilineJsonSecret99\"}",
                &["multilineJsonSecret99"],
            ),
            (
                "Multiline array-valued JSON X-API-Key",
                "{\"X-API-Key\":\n  [\"multilineArrSecret1\", \"multilineArrSecret2\"]}",
                &["multilineArrSecret1", "multilineArrSecret2"],
            ),
            (
                "Array-valued JSON X-API-Key",
                r#"{"X-API-Key": ["arraySecretVal1", "arraySecretVal2"]}"#,
                &["arraySecretVal1", "arraySecretVal2"],
            ),
            (
                "Folded multiline HTTP header",
                "Cookie: a=1;\n  session=foldedCookieSecret77",
                &["foldedCookieSecret77"],
            ),
            (
                "Quoted netrc password",
                r#"machine urs.earthdata.nasa.gov login researcher password "quotedNetrcSecret88""#,
                &["quotedNetrcSecret88"],
            ),
            (
                "Spaced assignment password = secret",
                concat!("config ", "password", " = ", "spacedAssignSecret66 done"),
                &["spacedAssignSecret66"],
            ),
            (
                "Multiline netrc password",
                "machine urs.earthdata.nasa.gov\npassword\n  multilineNetrcSecret55",
                &["multilineNetrcSecret55"],
            ),
            (
                "Nested escaped JSON sensitive headers and password",
                r#"{\"headers\":{\"X-API-Key\":\"SYNTH_API_KEY_VAL\",\"X-Goog-Api-Key\":\"SYNTH_GOOG_VAL\",\"Cookie\":\"sid=SYNTH_COOKIE_VAL\",\"Set-Cookie\":\"sid=\\\"SYNTH_SETCOOKIE_VAL\\\"; HttpOnly\",\"Proxy-Authorization\":\"NTLM SYNTH_NTLM_VAL\"},\"password\":\"SYNTH_PWD_VAL\"}"#,
                &[
                    "SYNTH_API_KEY_VAL",
                    "SYNTH_GOOG_VAL",
                    "SYNTH_COOKIE_VAL",
                    "SYNTH_SETCOOKIE_VAL",
                    "SYNTH_NTLM_VAL",
                    "SYNTH_PWD_VAL",
                ],
            ),
            (
                "Unquoted netrc password with punctuation",
                "machine urs.earthdata.nasa.gov login user password SYNTH_HEAD;SYNTH_TAIL",
                &["SYNTH_HEAD", "SYNTH_TAIL"],
            ),
            (
                "Unquoted netrc password leading delimiter",
                "machine urs.earthdata.nasa.gov login user password )SYNTH_LEAD_DELIM",
                &["SYNTH_LEAD_DELIM"],
            ),
            (
                "Bearer token containing tilde",
                "Authorization: Bearer tokHead~tokTail12345",
                &["tokHead", "tokTail12345"],
            ),
            (
                "Unquoted key=value password with special characters",
                concat!("auth ", "password", "=", "SYNTH!PASS#123!@$;,) done"),
                &["SYNTH", "PASS", "123"],
            ),
            (
                "Trailing-slash-free quoted JSON Windows spaced home dir",
                r#"{"cwd":"C:\\Users\\Alice Smith"}"#,
                &["Alice", "Smith"],
            ),
            (
                "Trailing-slash-free env Windows spaced home dir at EOL",
                r"USERPROFILE=C:\Users\Alice Smith",
                &["Alice", "Smith"],
            ),
        ];

        for (label, input, secrets) in cases {
            let out = sanitize_diagnostic_text(input, 2000);
            assert!(
                !out.contains("<redacted>]"),
                "{label}: malformed trailing bracket in output: {out}"
            );
            for secret in *secrets {
                assert!(
                    !out.contains(secret),
                    "{label}: leaked secret '{secret}' in output: {out}"
                );
            }
            // Verify secondary scrub_secrets_and_emails pass also redacts independently.
            let direct = scrub_secrets_and_emails(&scrub_user_home_paths(input));
            for secret in *secrets {
                assert!(
                    !direct.contains(secret),
                    "{label}: direct scrubber leaked secret '{secret}' in output: {direct}"
                );
            }
        }

        // Non-spaced Windows path followed by prose must not over-redact subsequent words.
        let mixed = sanitize_diagnostic_text(
            r"failed at C:\Users\Bob and /Users/alice/work/file.txt",
            2000,
        );
        assert!(mixed.contains("<HOME> and <HOME>/work/file.txt"), "{mixed}");
        assert!(!mixed.contains("Bob") && !mixed.contains("alice"));
    }
}
