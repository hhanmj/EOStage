//! Release update metadata checker & hardened OS installer downloader/launcher.
//!
//! Privacy contract (`PRIV-REG-001`): Zero user telemetry — no installation ID,
//! no device fingerprint, no auth cookies, and no analytics headers are ever
//! included in update requests.

use flate2::read::ZlibDecoder;
use insar_application_service::{AgentApplication, NetworkProxyMode};
use reqwest::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, LOCATION};
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
#[cfg(target_os = "macos")]
use std::os::unix::io::AsRawFd;
#[cfg(target_os = "macos")]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const GITHUB_WEB_LATEST_RELEASE_URL: &str = "https://github.com/hhanmj/EOStage/releases/latest";
const GITHUB_RELEASES_DOWNLOAD_BASE_URL: &str = concat!(
    "https://",
    "github.com",
    "/hhanmj/EOStage/releases/download"
);
const GITHUB_RELEASES_HTML_URL: &str =
    concat!("https://", "github.com", "/hhanmj/EOStage/releases");
const GITHUB_RELEASES_TAG_PREFIX: &str =
    concat!("https://", "github.com", "/hhanmj/EOStage/releases/tag/");
const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/hhanmj/EOStage/releases/latest";
const GITHUB_RELEASES_HTML_PREFIX: &str = "https://github.com/hhanmj/EOStage/";
const GITCODE_API_LATEST_RELEASE_URL: &str =
    "https://api.gitcode.com/api/v5/repos/hhanmj/EOStage/releases/latest";
const GITCODE_RELEASES_DOWNLOAD_BASE_URL: &str = concat!(
    "https://",
    "gitcode.com",
    "/hhanmj/EOStage/releases/download"
);
const GITCODE_RELEASES_HTML_PREFIX: &str = concat!("https://", "gitcode.com", "/hhanmj/EOStage/");
const GITCODE_RELEASES_HTML_URL: &str =
    concat!("https://", "gitcode.com", "/hhanmj/EOStage/releases");
const GITCODE_RELEASES_TAG_PREFIX: &str =
    concat!("https://", "gitcode.com", "/hhanmj/EOStage/releases/tag/");
const MAX_METADATA_BYTES: u64 = 2 * 1024 * 1024;
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;
const MAX_REDIRECT_HOPS: usize = 5;
const METADATA_CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const METADATA_HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const INSTALLER_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(180);
const INSTALLER_HEADER_TIMEOUT: Duration = Duration::from_secs(12);
const INSTALLER_STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(22);
const DIRECT_METADATA_FALLBACK_CAP: Duration = Duration::from_secs(4);
const DIRECT_DOWNLOAD_FALLBACK_CAP: Duration = Duration::from_secs(10);
const PROGRESS_EMIT_MIN_INTERVAL: Duration = Duration::from_millis(250);
const SPEED_ROLLING_WINDOW: Duration = Duration::from_millis(1500);
const SPEED_ROLLING_MIN_SPAN: Duration = Duration::from_millis(200);
const VERIFIED_RELEASE_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const UPDATE_DOWNLOAD_CANCELLED_CODE: &str = "UPDATE_DOWNLOAD_CANCELLED";
const UPDATE_DOWNLOAD_STALLED_CODE: &str = "UPDATE_DOWNLOAD_STALLED";
pub const UPDATE_DNS_POISONED_OR_LOOPBACK_CODE: &str = "UPDATE_DNS_POISONED_OR_LOOPBACK";
pub const UPDATE_PROXY_INVALID_CODE: &str = "UPDATE_PROXY_INVALID";
pub const UPDATE_PROXY_UNREACHABLE_CODE: &str = "UPDATE_PROXY_UNREACHABLE";
pub const UPDATE_TLS_HANDSHAKE_FAILED_CODE: &str = "UPDATE_TLS_HANDSHAKE_FAILED";
pub const UPDATE_SHA256_MISMATCH_CODE: &str = "UPDATE_SHA256_MISMATCH";
pub const UPDATE_INSTALLER_LOCKED_BY_AV_CODE: &str = "UPDATE_INSTALLER_LOCKED_BY_AV";
pub const UPDATE_DISK_SPACE_INSUFFICIENT_CODE: &str = "UPDATE_DISK_SPACE_INSUFFICIENT";

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateStructuredError {
    pub code: String,
    pub stage: String,
    pub user_hint: String,
    pub technical_detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_mode: Option<String>,
}

fn redact_url_credentials_and_queries(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(scheme_pos) = rest.find("://") {
        let after_scheme = scheme_pos + 3;
        out.push_str(&rest[..after_scheme]);
        rest = &rest[after_scheme..];
        let mut auth_end = rest.len();
        let mut in_brackets = false;
        for (idx, ch) in rest.char_indices() {
            if ch == '[' && !in_brackets {
                in_brackets = true;
                continue;
            }
            if ch == ']' && in_brackets {
                in_brackets = false;
                continue;
            }
            if ch.is_whitespace()
                || (!in_brackets
                    && matches!(ch, '/' | '?' | '#' | ')' | ']' | '"' | '\'' | ',' | ';'))
            {
                auth_end = idx;
                break;
            }
        }
        let authority = &rest[..auth_end];
        if let Some(at_pos) = authority.rfind('@') {
            out.push_str("<redacted>@");
            out.push_str(&authority[at_pos + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &rest[auth_end..];

        let mut url_tail_end = rest.len();
        let mut query_pos: Option<usize> = None;
        for (idx, ch) in rest.char_indices() {
            if ch.is_whitespace() || matches!(ch, '"' | '\'' | ')' | ']' | '}' | ',' | ';') {
                url_tail_end = idx;
                break;
            }
            if ch == '?' && query_pos.is_none() {
                query_pos = Some(idx);
            }
        }
        if let Some(q) = query_pos {
            out.push_str(&rest[..=q]);
            out.push_str("<redacted>");
        } else {
            out.push_str(&rest[..url_tail_end]);
        }
        rest = &rest[url_tail_end..];
    }
    out.push_str(rest);
    out
}

fn redact_schemeless_credentials(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let bytes = input.as_bytes();
    while i < bytes.len() {
        let is_delim = |b: u8| {
            b.is_ascii_whitespace()
                || matches!(
                    b,
                    b'/' | b'\\'
                        | b'?'
                        | b'#'
                        | b'('
                        | b')'
                        | b'{'
                        | b'}'
                        | b'"'
                        | b'\''
                        | b','
                        | b';'
                        | b'='
                        | b'<'
                        | b'>'
                )
        };
        if is_delim(bytes[i]) {
            if let Some(ch) = input[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
            continue;
        }
        let tok_start = i;
        while i < bytes.len() && !is_delim(bytes[i]) {
            i += 1;
        }
        let tok = &input[tok_start..i];
        if let Some(at_pos) = tok.rfind('@') {
            let user_pass = &tok[..at_pos];
            let host_port = &tok[at_pos + 1..];
            let has_user_pass = user_pass
                .split_once(':')
                .is_some_and(|(u, p)| !u.is_empty() && !p.is_empty());
            let has_host = host_port
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'[');
            if has_user_pass && has_host {
                out.push_str("<redacted>@");
                out.push_str(host_port);
                continue;
            }
        }
        out.push_str(tok);
    }
    out
}

fn is_sensitive_param_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "token"
            | "access_token"
            | "id_token"
            | "refresh_token"
            | "auth_token"
            | "auth_key"
            | "jwt"
            | "sig"
            | "signature"
            | "key"
            | "api_key"
            | "apikey"
            | "secret"
            | "password"
            | "passwd"
            | "policy"
            | "key-pair-id"
            | "x-amz-signature"
            | "x-amz-credential"
            | "x-amz-security-token"
            | "x-amz-algorithm"
            | "x-goog-signature"
            | "x-goog-credential"
    )
}

fn redact_sensitive_kv_params(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let is_key_char = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-');
        if is_key_char(bytes[i]) && (i == 0 || !is_key_char(bytes[i - 1])) {
            let key_start = i;
            let mut key_end = i;
            while key_end < bytes.len() && is_key_char(bytes[key_end]) {
                key_end += 1;
            }
            if key_end < bytes.len() && bytes[key_end] == b'=' {
                let key = &input[key_start..key_end];
                if is_sensitive_param_key(key) {
                    out.push_str(key);
                    out.push('=');
                    let mut val_end = key_end + 1;
                    while val_end < bytes.len()
                        && !bytes[val_end].is_ascii_whitespace()
                        && !matches!(
                            bytes[val_end],
                            b'&' | b'#' | b'"' | b'\'' | b')' | b']' | b'}' | b',' | b';'
                        )
                    {
                        val_end += 1;
                    }
                    if val_end > key_end + 1 {
                        out.push_str("<redacted>");
                    }
                    i = val_end;
                    continue;
                }
            }
            out.push_str(&input[key_start..key_end]);
            i = key_end;
            continue;
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn redact_auth_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    const PAT_PREFIXES: &[&str] = &[
        "github_pat_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "glpat-",
    ];
    let is_token_char = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-');
    let is_auth_val_stop = |b: u8| {
        b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b')' | b']' | b'}' | b',' | b';')
    };
    while i < bytes.len() {
        let prev_boundary = i == 0 || !is_token_char(bytes[i - 1]);
        if prev_boundary {
            let tail = &input[i..];
            // Prefixed personal access tokens (GitHub / GitLab).
            if let Some(prefix) = PAT_PREFIXES.iter().find(|p| tail.starts_with(*p)) {
                let mut end = i + prefix.len();
                while end < bytes.len() && is_token_char(bytes[end]) {
                    end += 1;
                }
                if end > i + prefix.len() {
                    out.push_str("<redacted>");
                    i = end;
                    continue;
                }
            }
            // HTTP Authorization schemes: Bearer <token> and Basic <credentials>.
            let tail_bytes = &bytes[i..];
            let mut matched_scheme: Option<(&str, bool)> = None;
            if tail_bytes.len() > 6
                && tail_bytes[..6].eq_ignore_ascii_case(b"bearer")
                && matches!(tail_bytes[6], b' ' | b'\t')
            {
                matched_scheme = Some((&tail[..6], false));
            } else if tail_bytes.len() > 5
                && tail_bytes[..5].eq_ignore_ascii_case(b"basic")
                && matches!(tail_bytes[5], b' ' | b'\t')
            {
                matched_scheme = Some((&tail[..5], true));
            }
            if let Some((scheme_kw, is_basic)) = matched_scheme {
                let mut ws_end = i + scheme_kw.len();
                while ws_end < bytes.len() && matches!(bytes[ws_end], b' ' | b'\t') {
                    ws_end += 1;
                }
                let mut val_end = ws_end;
                while val_end < bytes.len() && !is_auth_val_stop(bytes[val_end]) {
                    val_end += 1;
                }
                if val_end > ws_end {
                    let val = &input[ws_end..val_end];
                    let prev_header_is_auth = input[..i]
                        .trim_end()
                        .to_ascii_lowercase()
                        .ends_with("authorization:");
                    let looks_like_basic_cred = !is_basic
                        || prev_header_is_auth
                        || scheme_kw.starts_with('B')
                        || val.bytes().any(|b| {
                            b.is_ascii_uppercase()
                                || b.is_ascii_digit()
                                || matches!(b, b'=' | b'+' | b'/' | b'_' | b'-')
                        });
                    if looks_like_basic_cred {
                        out.push_str(scheme_kw);
                        out.push(' ');
                        out.push_str("<redacted>");
                        i = val_end;
                        continue;
                    }
                }
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn is_path_stop_delim(b: u8, next: Option<u8>) -> bool {
    match b {
        b'"' | b'\'' | b']' | b'}' | b',' | b';' => true,
        b')' => !matches!(next, Some(b'\\') | Some(b'/')),
        _ => false,
    }
}

fn is_new_path_or_url_start(tail: &str) -> bool {
    let bytes = tail.as_bytes();
    if let Some(pos) = tail.find("://") {
        if pos > 0
            && pos <= 16
            && bytes[..pos]
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return true;
        }
    }
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if bytes.starts_with(b"\\\\") {
        return true;
    }
    if bytes.starts_with(b"/") {
        const UNIX_PREFIXES: &[&str] = &[
            "/Users/",
            "/home/",
            "/private/",
            "/var/",
            "/tmp/",
            "/opt/",
            "/Applications/",
            "/Library/",
            "/Volumes/",
            "/root/",
            "/run/",
            "/mnt/",
            "/media/",
            "/srv/",
            "/etc/",
            "/usr/",
        ];
        if UNIX_PREFIXES.iter().any(|p| tail.starts_with(p)) {
            return true;
        }
    }
    false
}

fn is_prose_connector(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "for"
            | "and"
            | "or"
            | "in"
            | "on"
            | "at"
            | "to"
            | "by"
            | "of"
            | "with"
            | "from"
            | "while"
            | "when"
            | "during"
            | "because"
            | "into"
            | "onto"
            | "after"
            | "before"
            | "via"
            | "failed"
            | "error"
            | "not"
            | "is"
            | "was"
            | "are"
            | "were"
            | "has"
            | "have"
            | "cannot"
            | "could"
            | "would"
            | "should"
            | "access"
            | "permission"
            | "denied"
            | "missing"
            | "found"
            | "exists"
            | "timeout"
            | "timed"
            | "retry"
            | "retrying"
            | "returned"
    )
}

fn has_known_file_extension(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    [
        ".exe",
        ".dmg",
        ".msi",
        ".pkg",
        ".appimage",
        ".zip",
        ".tar",
        ".gz",
        ".part",
        ".tmp",
        ".lock",
        ".json",
        ".txt",
        ".log",
        ".db",
        ".sqlite",
        ".sqlite3",
        ".pem",
        ".crt",
        ".key",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn consume_unquoted_path(input: &str, start: usize, is_windows_style: bool) -> usize {
    let bytes = input.as_bytes();
    let mut i = start;
    let sep_matches = |b: u8| {
        if is_windows_style {
            b == b'\\' || b == b'/'
        } else {
            b == b'/'
        }
    };

    while i < bytes.len()
        && !bytes[i].is_ascii_whitespace()
        && !is_path_stop_delim(bytes[i], bytes.get(i + 1).copied())
    {
        i += 1;
    }

    loop {
        if i >= bytes.len() || bytes[i] != b' ' {
            break;
        }
        let mut probe = i;
        let mut matched_end: Option<usize> = None;
        let mut words_seen = 0usize;
        while probe < bytes.len() && bytes[probe] == b' ' && words_seen < 2 {
            while probe < bytes.len() && bytes[probe] == b' ' {
                probe += 1;
            }
            if probe >= bytes.len() {
                break;
            }
            let word_start = probe;
            if is_new_path_or_url_start(&input[word_start..]) {
                break;
            }
            let mut word_end = word_start;
            let mut has_sep = false;
            while word_end < bytes.len()
                && !bytes[word_end].is_ascii_whitespace()
                && !is_path_stop_delim(bytes[word_end], bytes.get(word_end + 1).copied())
            {
                if sep_matches(bytes[word_end]) {
                    has_sep = true;
                }
                word_end += 1;
            }
            if word_end == word_start {
                break;
            }
            let word = &input[word_start..word_end];
            let ends_with_colon = word.ends_with(':');
            let trimmed_end = if ends_with_colon {
                word_end - 1
            } else {
                word_end
            };
            let clean_word = &input[word_start..trimmed_end];
            if is_prose_connector(clean_word) {
                break;
            }
            if has_sep {
                matched_end = Some(trimmed_end);
                break;
            }
            if has_known_file_extension(clean_word) && !ends_with_colon {
                matched_end = Some(word_end);
                break;
            }
            if ends_with_colon {
                break;
            }
            words_seen += 1;
            probe = word_end;
        }
        if let Some(next_end) = matched_end {
            i = next_end;
        } else {
            break;
        }
    }
    i
}

fn redact_local_paths(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        // Windows drive path: a drive letter, a colon, then a path separator.
        if i + 2 < bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && (bytes[i + 2] == b'\\' || bytes[i + 2] == b'/')
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            out.push_str("<local-path>");
            if i > 0 && matches!(bytes[i - 1], b'"' | b'\'') {
                let quote = bytes[i - 1];
                if let Some(rel_end) = input[i..].find(quote as char) {
                    i += rel_end;
                    continue;
                }
            }
            i = consume_unquoted_path(input, i + 3, true);
            continue;
        }
        // Windows UNC path (\\server\share\...)
        if i + 2 < bytes.len()
            && bytes[i] == b'\\'
            && bytes[i + 1] == b'\\'
            && (i == 0
                || bytes[i - 1].is_ascii_whitespace()
                || matches!(bytes[i - 1], b'(' | b'[' | b'"' | b'\'' | b':' | b'='))
        {
            out.push_str("<local-path>");
            if i > 0 && matches!(bytes[i - 1], b'"' | b'\'') {
                let quote = bytes[i - 1];
                if let Some(rel_end) = input[i..].find(quote as char) {
                    i += rel_end;
                    continue;
                }
            }
            i = consume_unquoted_path(input, i + 2, true);
            continue;
        }
        // Unix local absolute path (avoid matching URL paths preceded by '://')
        if bytes[i] == b'/' {
            let prev_is_boundary = i == 0
                || bytes[i - 1].is_ascii_whitespace()
                || matches!(bytes[i - 1], b'(' | b'[' | b'"' | b'\'' | b':' | b'=');
            if prev_is_boundary {
                let tail = &input[i..];
                const UNIX_PREFIXES: &[&str] = &[
                    "/Users/",
                    "/home/",
                    "/private/",
                    "/var/",
                    "/tmp/",
                    "/opt/",
                    "/Applications/",
                    "/Library/",
                    "/Volumes/",
                    "/root/",
                    "/run/",
                    "/mnt/",
                    "/media/",
                    "/srv/",
                    "/etc/",
                    "/usr/",
                ];
                if UNIX_PREFIXES.iter().any(|p| tail.starts_with(p)) {
                    out.push_str("<local-path>");
                    if i > 0 && matches!(bytes[i - 1], b'"' | b'\'') {
                        let quote = bytes[i - 1];
                        if let Some(rel_end) = input[i..].find(quote as char) {
                            i += rel_end;
                            continue;
                        }
                    }
                    i = consume_unquoted_path(input, i + 1, false);
                    continue;
                }
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub fn sanitize_update_technical_detail(raw: &str) -> String {
    let no_url_secrets = redact_url_credentials_and_queries(raw);
    let no_paths = redact_local_paths(&no_url_secrets);
    let no_schemeless = redact_schemeless_credentials(&no_paths);
    let no_kv = redact_sensitive_kv_params(&no_schemeless);
    let no_tokens = redact_auth_tokens(&no_kv);
    let collapsed: String = no_tokens.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX_LEN: usize = 480;
    if collapsed.chars().count() <= MAX_LEN {
        collapsed
    } else {
        let mut truncated: String = collapsed.chars().take(MAX_LEN).collect();
        truncated.push('…');
        truncated
    }
}

fn infer_mirror_from_error_message(raw_msg: &str) -> Option<String> {
    let lower = raw_msg.to_ascii_lowercase();
    let has_gitcode = lower.contains("gitcode");
    let has_github = lower.contains("github");
    match (has_gitcode, has_github) {
        (true, true) => Some("gitcode+github".to_owned()),
        (true, false) => Some("gitcode".to_owned()),
        (false, true) => Some("github".to_owned()),
        (false, false) => None,
    }
}

pub fn classify_update_error_to_structured(
    raw_msg: &str,
    proxy_mode: Option<&str>,
) -> AppUpdateStructuredError {
    let lower = raw_msg.to_ascii_lowercase();
    let (code, stage, user_hint) = if raw_msg.contains(UPDATE_DOWNLOAD_CANCELLED_CODE) {
        (
            UPDATE_DOWNLOAD_CANCELLED_CODE,
            "download",
            "已取消下载，可随时重试。",
        )
    } else if raw_msg.contains(UPDATE_DOWNLOAD_STALLED_CODE) {
        (
            UPDATE_DOWNLOAD_STALLED_CODE,
            "download",
            "下载连接长时间无响应，请检查网络或切换代理后重试。",
        )
    } else if raw_msg.contains(UPDATE_DNS_POISONED_OR_LOOPBACK_CODE) {
        (
            UPDATE_DNS_POISONED_OR_LOOPBACK_CODE,
            "connect",
            "检测到当前网络 DNS 解析异常，建议检查系统代理/VPN 设置，或前往 GitCode / GitHub 手动下载。",
        )
    } else if raw_msg.contains(UPDATE_PROXY_INVALID_CODE) {
        (
            UPDATE_PROXY_INVALID_CODE,
            "connect",
            "代理地址配置无效，请在设置中检查网络代理格式（支持 HTTP / HTTPS / SOCKS5）。",
        )
    } else if raw_msg.contains(UPDATE_PROXY_UNREACHABLE_CODE) {
        (
            UPDATE_PROXY_UNREACHABLE_CODE,
            "connect",
            "无法连接到当前网络代理，请确认代理客户端正在运行或切换为直连模式。",
        )
    } else if raw_msg.contains(UPDATE_TLS_HANDSHAKE_FAILED_CODE) {
        (
            UPDATE_TLS_HANDSHAKE_FAILED_CODE,
            "connect",
            "安全连接（TLS）握手失败，请检查系统时间、代理证书或稍后重试。",
        )
    } else if raw_msg.contains(UPDATE_SHA256_MISMATCH_CODE)
        || raw_msg.contains("UPDATE_POST_PUBLISH_MISMATCH")
    {
        (
            UPDATE_SHA256_MISMATCH_CODE,
            "verify",
            "安装包完整性校验未通过，文件可能已损坏或被篡改，请重试下载。",
        )
    } else if raw_msg.contains(UPDATE_INSTALLER_LOCKED_BY_AV_CODE) {
        (
            UPDATE_INSTALLER_LOCKED_BY_AV_CODE,
            "install",
            "安装程序被系统安全软件暂时占用，请稍候片刻后重试，或手动运行安装包。",
        )
    } else if raw_msg.contains(UPDATE_DISK_SPACE_INSUFFICIENT_CODE) {
        (
            UPDATE_DISK_SPACE_INSUFFICIENT_CODE,
            "download",
            "本地磁盘可用空间不足，请清理空间后重新下载更新。",
        )
    } else if raw_msg.contains("UPDATE_DOWNLOAD_TIMEOUT")
        || raw_msg.contains("UPDATE_CHECK_TIMEOUT")
    {
        (
            "UPDATE_DOWNLOAD_TIMEOUT",
            "download",
            "下载超时，请检查网络连接后重试或前往发布页手动下载。",
        )
    } else if raw_msg.contains("UPDATE_DOWNLOAD_HTTP_ERROR") {
        (
            "UPDATE_DOWNLOAD_HTTP_ERROR",
            "download",
            "发布服务器返回异常状态，请稍后重试或前往发布页手动下载。",
        )
    } else if raw_msg.contains("SSRF_FORBIDDEN_RESOLVED_IP") {
        (
            "SSRF_FORBIDDEN_RESOLVED_IP",
            "connect",
            "安全策略阻止了异常内网地址连接，请检查本地 hosts 或代理配置。",
        )
    } else if raw_msg.contains("代理地址无效")
        || raw_msg.contains("代理地址为空")
        || raw_msg.contains("不支持的代理协议")
        || raw_msg.contains("代理地址缺少")
    {
        (
            UPDATE_PROXY_INVALID_CODE,
            "connect",
            "代理地址配置无效，请在设置中检查网络代理格式（支持 HTTP / HTTPS / SOCKS5）。",
        )
    } else if lower.contains("proxy connect")
        || lower.contains("proxy authentication")
        || lower.contains("http 407")
        || lower.contains("socks")
            && (lower.contains("connect")
                || lower.contains("refused")
                || lower.contains("unreachable"))
    {
        (
            UPDATE_PROXY_UNREACHABLE_CODE,
            "connect",
            "无法连接到当前网络代理，请确认代理客户端正在运行或切换为直连模式。",
        )
    } else if lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("certificate")
        || lower.contains("handshake")
        || lower.contains("rustls")
        || lower.contains("webpki")
    {
        (
            UPDATE_TLS_HANDSHAKE_FAILED_CODE,
            "connect",
            "安全连接（TLS）握手失败，请检查系统时间、代理证书或稍后重试。",
        )
    } else if lower.contains("no space left")
        || lower.contains("not enough space")
        || lower.contains("os error 28")
        || lower.contains("os error 112")
        || raw_msg.contains("磁盘空间")
    {
        (
            UPDATE_DISK_SPACE_INSUFFICIENT_CODE,
            "download",
            "本地磁盘可用空间不足，请清理空间后重新下载更新。",
        )
    } else {
        let inferred_stage = if raw_msg.contains("安装程序") || lower.contains("msiexec") {
            "install"
        } else if raw_msg.contains("校验") || raw_msg.contains("SHA-256") {
            "verify"
        } else {
            "download"
        };
        (
            "APP_UPDATE_INSTALL_FAILED",
            inferred_stage,
            "下载或启动安装程序失败，请重试或前往发布页手动下载。",
        )
    };

    AppUpdateStructuredError {
        code: code.to_owned(),
        stage: stage.to_owned(),
        user_hint: user_hint.to_owned(),
        technical_detail: sanitize_update_technical_detail(raw_msg),
        mirror: infer_mirror_from_error_message(raw_msg),
        proxy_mode: proxy_mode.map(str::to_owned),
    }
}

pub fn build_structured_update_error(
    application: &AgentApplication,
    raw_msg: &str,
) -> AppUpdateStructuredError {
    let proxy_mode = application
        .0
        .get_network_settings()
        .ok()
        .map(|s| match s.proxy_mode() {
            NetworkProxyMode::Auto => "auto",
            NetworkProxyMode::Manual => "manual",
            NetworkProxyMode::Direct => "direct",
        });
    classify_update_error_to_structured(raw_msg, proxy_mode)
}

const MAX_PRE_CANCEL_TOMBSTONES: usize = 64;

#[derive(Default)]
struct VerifiedReleaseCacheState {
    latest_seq: u64,
    record: Option<VerifiedReleaseRecord>,
}

struct ActiveUpdateDownload {
    attempt_id: String,
    version: String,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default)]
struct UpdateDownloadRegistry {
    active: Option<ActiveUpdateDownload>,
    pre_cancelled_attempts: std::collections::VecDeque<String>,
}

static VERIFIED_RELEASE_CACHE_SEQ: AtomicU64 = AtomicU64::new(0);
static VERIFIED_RELEASE_CACHE: OnceLock<Mutex<VerifiedReleaseCacheState>> = OnceLock::new();
static UPDATE_INSTALL_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static UPDATE_DOWNLOAD_GEN: AtomicU64 = AtomicU64::new(0);
static UPDATE_DOWNLOAD_REGISTRY: OnceLock<Mutex<UpdateDownloadRegistry>> = OnceLock::new();

fn update_download_registry() -> &'static Mutex<UpdateDownloadRegistry> {
    UPDATE_DOWNLOAD_REGISTRY.get_or_init(|| Mutex::new(UpdateDownloadRegistry::default()))
}

fn next_update_download_gen() -> u64 {
    UPDATE_DOWNLOAD_GEN.fetch_add(1, Ordering::Relaxed) + 1
}

fn normalize_attempt_id(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err("UPDATE_INVALID_ATTEMPT_ID: 更新任务标识格式无效".to_owned());
    }
    Ok(Some(trimmed.to_owned()))
}

struct ActiveDownloadSessionGuard<'a> {
    registry: &'a Mutex<UpdateDownloadRegistry>,
    attempt_id: String,
}

impl<'a> ActiveDownloadSessionGuard<'a> {
    fn try_register(
        registry: &'a Mutex<UpdateDownloadRegistry>,
        attempt_id: String,
        version: String,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let mut guard = registry
            .lock()
            .map_err(|_| "UPDATE_REGISTRY_UNAVAILABLE: 更新任务状态锁异常".to_owned())?;
        if let Some(pos) = guard
            .pre_cancelled_attempts
            .iter()
            .position(|id| id == &attempt_id)
        {
            guard.pre_cancelled_attempts.remove(pos);
            cancelled.store(true, Ordering::SeqCst);
            return Err(format!("{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载"));
        }
        if guard.active.is_some() {
            return Err(
                "UPDATE_INSTALL_IN_PROGRESS: 已有更新下载任务正在进行，请勿重复提交".to_owned(),
            );
        }
        guard.active = Some(ActiveUpdateDownload {
            attempt_id: attempt_id.clone(),
            version,
            cancelled,
        });
        Ok(Self {
            registry,
            attempt_id,
        })
    }
}

impl Drop for ActiveDownloadSessionGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.registry.lock() {
            if guard
                .active
                .as_ref()
                .is_some_and(|session| session.attempt_id == self.attempt_id)
            {
                guard.active = None;
            }
        }
    }
}

fn push_pre_cancel_tombstone(registry: &mut UpdateDownloadRegistry, attempt_id: String) {
    if registry.pre_cancelled_attempts.contains(&attempt_id) {
        return;
    }
    if registry.pre_cancelled_attempts.len() >= MAX_PRE_CANCEL_TOMBSTONES {
        registry.pre_cancelled_attempts.pop_front();
    }
    registry.pre_cancelled_attempts.push_back(attempt_id);
}

fn cancel_update_download_in_registry(
    registry: &Mutex<UpdateDownloadRegistry>,
    version: Option<&str>,
    attempt_id: Option<&str>,
) -> AppUpdateCancelResult {
    let target_ver = version.map(normalize_version_str).filter(|v| !v.is_empty());
    let target_attempt = attempt_id.map(str::trim).filter(|s| !s.is_empty());
    let Ok(mut guard) = registry.lock() else {
        return AppUpdateCancelResult {
            cancelled: false,
            version: None,
            attempt_id: None,
        };
    };

    if let Some(want_id) = target_attempt {
        if let Some(ref active) = guard.active {
            if active.attempt_id == want_id {
                if let Some(ref want_ver) = target_ver {
                    if active.version != *want_ver {
                        return AppUpdateCancelResult {
                            cancelled: false,
                            version: Some(active.version.clone()),
                            attempt_id: Some(active.attempt_id.clone()),
                        };
                    }
                }
                active.cancelled.store(true, Ordering::SeqCst);
                return AppUpdateCancelResult {
                    cancelled: true,
                    version: Some(active.version.clone()),
                    attempt_id: Some(active.attempt_id.clone()),
                };
            }
        }
        // Attempt not registered yet (or already finished): tombstone this exact ID so it aborts immediately on start
        // without affecting any different active or future attempt.
        push_pre_cancel_tombstone(&mut guard, want_id.to_owned());
        return AppUpdateCancelResult {
            cancelled: true,
            version: target_ver,
            attempt_id: Some(want_id.to_owned()),
        };
    }

    let Some(ref active) = guard.active else {
        return AppUpdateCancelResult {
            cancelled: false,
            version: None,
            attempt_id: None,
        };
    };
    if let Some(ref want_ver) = target_ver {
        if active.version != *want_ver {
            return AppUpdateCancelResult {
                cancelled: false,
                version: Some(active.version.clone()),
                attempt_id: Some(active.attempt_id.clone()),
            };
        }
    }
    active.cancelled.store(true, Ordering::SeqCst);
    AppUpdateCancelResult {
        cancelled: true,
        version: Some(active.version.clone()),
        attempt_id: Some(active.attempt_id.clone()),
    }
}

pub fn cancel_app_update_download(
    version: Option<&str>,
    attempt_id: Option<&str>,
) -> AppUpdateCancelResult {
    cancel_update_download_in_registry(update_download_registry(), version, attempt_id)
}

fn verified_release_cache() -> &'static Mutex<VerifiedReleaseCacheState> {
    VERIFIED_RELEASE_CACHE.get_or_init(|| Mutex::new(VerifiedReleaseCacheState::default()))
}

fn next_verified_release_cache_seq() -> u64 {
    VERIFIED_RELEASE_CACHE_SEQ.fetch_add(1, Ordering::Relaxed) + 1
}

fn update_verified_release_cache_state(
    state: &mut VerifiedReleaseCacheState,
    seq: u64,
    status: &str,
    has_update: bool,
    verified: Option<VerifiedReleaseRecord>,
) {
    // Transient offline/timeout failures must never clear or overwrite a previously verified release.
    if status == "offline_error" {
        return;
    }
    if seq < state.latest_seq {
        return;
    }
    state.latest_seq = seq;
    // Advance latest_seq and overwrite record even when verified is None (e.g. unverified-asset release)
    // so an older in-flight check cannot repopulate stale installer metadata.
    state.record = if has_update { verified } else { None };
}

fn update_verified_release_cache(
    seq: u64,
    status: &str,
    has_update: bool,
    verified: Option<VerifiedReleaseRecord>,
) {
    if let Ok(mut guard) = verified_release_cache().lock() {
        update_verified_release_cache_state(&mut guard, seq, status, has_update, verified);
    }
}

struct InstallFlightGuard<'a>(&'a AtomicBool);

impl<'a> InstallFlightGuard<'a> {
    fn acquire(flag: &'a AtomicBool) -> Result<Self, String> {
        if flag
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(
                "UPDATE_INSTALL_IN_PROGRESS: 已有更新下载任务正在进行，请勿重复提交".to_owned(),
            );
        }
        Ok(Self(flag))
    }
}

impl Drop for InstallFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn default_install_strategy() -> String {
    "open_release_page".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppUpdateCheckResult {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub has_update: bool,
    pub release_url: Option<String>,
    #[serde(default)]
    pub github_release_url: Option<String>,
    #[serde(default)]
    pub gitcode_release_url: Option<String>,
    pub release_notes: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub installer_asset_name: Option<String>,
    #[serde(default)]
    pub installer_download_url: Option<String>,
    #[serde(default)]
    pub github_download_url: Option<String>,
    #[serde(default)]
    pub gitcode_download_url: Option<String>,
    #[serde(default)]
    pub installer_sha256: Option<String>,
    #[serde(default)]
    pub installer_size_bytes: Option<u64>,
    #[serde(default = "default_install_strategy")]
    pub install_strategy: String,
    pub checked_at: String,
    pub status: String, // "up_to_date" | "update_available" | "no_release" | "offline_error"
    pub message_zh: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AppUpdateInstallRequest {
    pub version: String,
    #[serde(default)]
    pub attempt_id: Option<String>,
    #[serde(default)]
    pub asset_name: Option<String>,
    #[serde(default)]
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub launch_after_download: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct AppUpdateCancelRequest {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub attempt_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppUpdateCancelResult {
    pub cancelled: bool,
    pub version: Option<String>,
    #[serde(default)]
    pub attempt_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppUpdateDownloadProgress {
    pub version: String,
    #[serde(default)]
    pub attempt_id: Option<String>,
    #[serde(default)]
    pub sequence: u64,
    pub phase: String, // "connecting" | "downloading" | "verifying" | "installing"
    #[serde(default)]
    pub mirror: Option<String>, // "gitcode" | "github"
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub bytes_per_second: Option<u64>,
    #[serde(default)]
    pub speed_bytes_per_sec: Option<u64>,
    #[serde(default)]
    pub switching_from: Option<String>,
    #[serde(default)]
    pub switch_reason: Option<String>,
}

pub type AppUpdateProgressCallback = Arc<dyn Fn(AppUpdateDownloadProgress) + Send + Sync>;

#[allow(clippy::too_many_arguments)]
fn emit_progress(
    cb: Option<&AppUpdateProgressCallback>,
    sequence_counter: &AtomicU64,
    version: &str,
    attempt_id: Option<&str>,
    phase: &str,
    mirror: Option<&str>,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    speed_bytes_per_sec: Option<u64>,
    switching_from: Option<&str>,
    switch_reason: Option<&str>,
) {
    if let Some(callback) = cb {
        let sequence = sequence_counter.fetch_add(1, Ordering::Relaxed) + 1;
        callback(AppUpdateDownloadProgress {
            version: version.to_owned(),
            attempt_id: attempt_id.map(str::to_owned),
            sequence,
            phase: phase.to_owned(),
            mirror: mirror.map(str::to_owned),
            downloaded_bytes,
            total_bytes,
            bytes_per_second: speed_bytes_per_sec,
            speed_bytes_per_sec,
            switching_from: switching_from.map(str::to_owned),
            switch_reason: switch_reason.map(str::to_owned),
        });
    }
}

struct RollingSpeedTracker {
    samples: VecDeque<(Instant, u64)>,
    window: Duration,
    min_span: Duration,
}

impl RollingSpeedTracker {
    fn new(started_at: Instant) -> Self {
        let mut samples = VecDeque::with_capacity(32);
        samples.push_back((started_at, 0));
        Self {
            samples,
            window: SPEED_ROLLING_WINDOW,
            min_span: SPEED_ROLLING_MIN_SPAN,
        }
    }

    fn record(&mut self, now: Instant, cumulative_bytes: u64) {
        if let Some((last_t, last_b)) = self.samples.back_mut() {
            if now.saturating_duration_since(*last_t) < Duration::from_millis(50) {
                *last_b = cumulative_bytes;
            } else {
                self.samples.push_back((now, cumulative_bytes));
            }
        } else {
            self.samples.push_back((now, cumulative_bytes));
        }
        while self.samples.len() > 2 {
            if let Some((second_t, _)) = self.samples.get(1) {
                if now.saturating_duration_since(*second_t) >= self.window {
                    self.samples.pop_front();
                    continue;
                }
            }
            break;
        }
    }

    fn speed_bytes_per_sec(&self, now: Instant, cumulative_bytes: u64) -> Option<u64> {
        let (oldest_t, oldest_b) = self.samples.front().copied()?;
        let span = now.saturating_duration_since(oldest_t);
        if span < self.min_span {
            return None;
        }
        let delta = cumulative_bytes.saturating_sub(oldest_b);
        let secs = span.as_secs_f64();
        if secs <= 0.0 {
            return None;
        }
        Some((delta as f64 / secs).round() as u64)
    }
}

fn check_user_cancelled(user_cancelled: Option<&AtomicBool>) -> Result<(), DirectFetchError> {
    if user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(DirectFetchError::Terminal(format!(
            "{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载"
        )));
    }
    Ok(())
}

fn is_io_timeout(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) || err
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
        .is_some_and(|re| re.is_timeout())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppUpdateInstallResult {
    pub downloaded_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub launched: bool,
    #[serde(default)]
    pub should_exit: bool,
    pub install_strategy: String,
    pub message_zh: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PrereleaseIdent {
    Num(u64),
    Alpha(String),
}

impl Ord for PrereleaseIdent {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (PrereleaseIdent::Num(a), PrereleaseIdent::Num(b)) => a.cmp(b),
            (PrereleaseIdent::Num(_), PrereleaseIdent::Alpha(_)) => Ordering::Less,
            (PrereleaseIdent::Alpha(_), PrereleaseIdent::Num(_)) => Ordering::Greater,
            (PrereleaseIdent::Alpha(a), PrereleaseIdent::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrereleaseIdent {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedVersion {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<Vec<PrereleaseIdent>>,
}

fn normalize_version_str(raw: &str) -> String {
    raw.trim().trim_start_matches(['v', 'V']).to_owned()
}

fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let trimmed = normalize_version_str(raw);
    if trimmed.is_empty() {
        return None;
    }
    let without_build = trimmed.split_once('+').map(|(v, _)| v).unwrap_or(&trimmed);
    let (core, pre_raw) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    let prerelease = if let Some(pre) = pre_raw {
        if pre.is_empty() {
            return None;
        }
        let mut idents = Vec::new();
        for seg in pre.split('.') {
            if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return None;
            }
            if seg.bytes().all(|b| b.is_ascii_digit()) {
                let num = seg.parse::<u64>().ok()?;
                idents.push(PrereleaseIdent::Num(num));
            } else {
                idents.push(PrereleaseIdent::Alpha(seg.to_owned()));
            }
        }
        Some(idents)
    } else {
        None
    };

    Some(ParsedVersion {
        major,
        minor,
        patch,
        prerelease,
    })
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (Some(cur), Some(cand)) = (parse_version(current), parse_version(candidate)) else {
        return false;
    };
    match (cand.major, cand.minor, cand.patch).cmp(&(cur.major, cur.minor, cur.patch)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (&cur.prerelease, &cand.prerelease) {
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(a), Some(b)) => b > a,
            (None, None) => false,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UrlAllowlistKind {
    ReleaseCheck,
    ReleaseMetadataRedirect,
    InstallerInitial,
    InstallerRedirect,
}

#[derive(Debug, Clone)]
struct ParsedValidatedUrl {
    canonical_url: String,
    scheme: String,
    host: String,
    port: u16,
    is_loopback: bool,
}

fn is_tun_fake_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let oct = v4.octets();
            oct[0] == 198 && (oct[1] == 18 || oct[1] == 19)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                let oct = v4.octets();
                return oct[0] == 198 && (oct[1] == 18 || oct[1] == 19);
            }
            (v6.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

fn is_official_update_allowlist_host(host: &str) -> bool {
    let normalized = host.trim().trim_end_matches('.').to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "api.github.com"
            | "github.com"
            | "api.gitcode.com"
            | "gitcode.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
            | "file-cdn.gitcode.com"
    )
}

fn is_dns_poisoned_or_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.is_loopback() || v4.is_unspecified();
            }
            v6.is_loopback() || v6.is_unspecified()
        }
    }
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let oct = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (oct[0] == 100 && (oct[1] & 0b1100_0000) == 0b0100_0000)
                || oct[0] == 0
                || oct[0] >= 240
                || (oct[0] == 192 && oct[1] == 0 && oct[2] == 0)
                || (oct[0] == 198 && (oct[1] == 18 || oct[1] == 19))
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || ((segs[0] & 0xfe00) == 0xfc00)
                || ((segs[0] & 0xffc0) == 0xfe80)
                || (segs[0] == 0x2001 && segs[1] == 0x0db8)
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| is_forbidden_ip(IpAddr::V4(v4)))
        }
    }
}

fn is_safe_release_subpath(path: &str) -> bool {
    !path.contains("..") && !path.contains("//") && !path.contains('\\')
}

fn is_allowed_gitcode_attach_download_path(path: &str) -> bool {
    if !is_safe_release_subpath(path) {
        return false;
    }
    let Some(rest) = path.strip_prefix("/api/v5/repos/hhanmj/EOStage/releases/") else {
        return false;
    };
    let Some(before_download) = rest.strip_suffix("/download") else {
        return false;
    };
    let mut parts = before_download.split('/');
    let (Some(tag), Some(attach), Some(file), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    !tag.is_empty() && attach == "attach_files" && !file.is_empty()
}

fn is_allowed_repo_download_path(path: &str) -> bool {
    if !is_safe_release_subpath(path) {
        return false;
    }
    let Some(rest) = path.strip_prefix("/hhanmj/EOStage/releases/download/") else {
        return false;
    };
    let mut parts = rest.split('/');
    let (Some(tag), Some(file), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !tag.is_empty() && !file.is_empty()
}

fn is_allowed_repo_tag_path(path: &str) -> bool {
    if !is_safe_release_subpath(path) {
        return false;
    }
    let Some(tag) = path.strip_prefix("/hhanmj/EOStage/releases/tag/") else {
        return false;
    };
    !tag.is_empty() && !tag.contains('/')
}

fn is_allowed_release_check_url(host: &str, path: &str) -> bool {
    match host {
        "api.github.com" => path == "/repos/hhanmj/EOStage/releases/latest",
        "github.com" => {
            path == "/hhanmj/EOStage/releases/latest"
                || is_allowed_repo_tag_path(path)
                || is_allowed_repo_download_path(path)
        }
        "api.gitcode.com" => {
            path == "/api/v5/repos/hhanmj/EOStage/releases/latest"
                || is_allowed_gitcode_attach_download_path(path)
        }
        "gitcode.com" => {
            path == "/hhanmj/EOStage/releases/latest"
                || is_allowed_repo_tag_path(path)
                || is_allowed_repo_download_path(path)
        }
        _ => false,
    }
}

fn is_allowed_installer_initial_url(host: &str, path: &str) -> bool {
    match host {
        "github.com" => is_allowed_repo_download_path(path),
        "api.github.com" => path
            .strip_prefix("/repos/hhanmj/EOStage/releases/assets/")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())),
        "gitcode.com" => is_allowed_repo_download_path(path),
        "api.gitcode.com" => is_allowed_gitcode_attach_download_path(path),
        _ => false,
    }
}

fn is_allowed_cdn_redirect_host(host: &str, path: &str) -> bool {
    matches!(
        host,
        "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
            | "file-cdn.gitcode.com"
    ) && !path.is_empty()
        && path != "/"
}

fn reject_encoded_traversal(raw: &str) -> Result<(), String> {
    let path = raw
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ["%2e", "%2f", "%5c"]
        .iter()
        .any(|token| path.contains(token))
    {
        return Err("UPDATE_URL_INVALID: encoded path delimiter".to_owned());
    }
    Ok(())
}

fn validate_redirect_provider(origin: &str, target: &str) -> Result<(), String> {
    let allowed = match origin {
        "github.com" | "api.github.com" => matches!(
            target,
            "github.com"
                | "api.github.com"
                | "objects.githubusercontent.com"
                | "release-assets.githubusercontent.com"
                | "github-releases.githubusercontent.com"
        ),
        "gitcode.com" | "api.gitcode.com" => matches!(
            target,
            "gitcode.com" | "api.gitcode.com" | "file-cdn.gitcode.com"
        ),
        _ => origin == target,
    };
    if !allowed {
        return Err("UPDATE_URL_PROVIDER_REJECTED: cross-provider redirect".to_owned());
    }
    Ok(())
}

fn validate_url_against_allowlist(
    raw: &str,
    kind: UrlAllowlistKind,
    allow_test_loopback: bool,
) -> Result<ParsedValidatedUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("UPDATE_URL_INVALID: 更新地址为空或包含非法字符".to_owned());
    }
    reject_encoded_traversal(trimmed)?;
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| format!("UPDATE_URL_PARSE_FAILED: 更新地址格式无效: {e}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("UPDATE_URL_CREDENTIAL_REJECTED: 更新地址禁止包含认证凭据".to_owned());
    }
    let scheme = parsed.scheme().to_ascii_lowercase();
    let raw_host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "UPDATE_URL_MISSING_HOST: 更新地址缺少主机名".to_owned())?;
    if raw_host.ends_with('.') {
        return Err(format!(
            "UPDATE_URL_TRAILING_DOT_REJECTED: 拒绝非规范带尾点主机名 ({raw_host})"
        ));
    }
    let host = raw_host.to_ascii_lowercase();

    let is_loopback_host = host == "127.0.0.1" || host == "[::1]" || host == "::1";
    if allow_test_loopback && is_loopback_host {
        if scheme != "http" && scheme != "https" {
            return Err("UPDATE_URL_SCHEME_REJECTED: 测试回环地址仅支持 HTTP/HTTPS".to_owned());
        }
        let port = parsed.port_or_known_default().unwrap_or(80);
        return Ok(ParsedValidatedUrl {
            canonical_url: parsed.to_string(),
            scheme,
            host,
            port,
            is_loopback: true,
        });
    }

    if scheme != "https" {
        return Err("UPDATE_URL_NON_HTTPS: 更新地址仅允许使用 HTTPS 协议".to_owned());
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    if port != 443 {
        return Err("UPDATE_URL_PORT_REJECTED: 更新地址仅允许 443 端口".to_owned());
    }

    let path = parsed.path();
    let allowed = match kind {
        UrlAllowlistKind::ReleaseCheck => is_allowed_release_check_url(&host, path),
        UrlAllowlistKind::ReleaseMetadataRedirect => {
            is_allowed_release_check_url(&host, path) || is_allowed_cdn_redirect_host(&host, path)
        }
        UrlAllowlistKind::InstallerInitial => is_allowed_installer_initial_url(&host, path),
        UrlAllowlistKind::InstallerRedirect => {
            is_allowed_installer_initial_url(&host, path)
                || is_allowed_cdn_redirect_host(&host, path)
        }
    };
    if !allowed {
        return Err(format!(
            "UPDATE_URL_HOST_REJECTED: 更新地址不在官方受信任白名单内 ({host})"
        ));
    }

    Ok(ParsedValidatedUrl {
        canonical_url: parsed.to_string(),
        scheme,
        host,
        port,
        is_loopback: false,
    })
}

fn sanitize_release_html_url(raw: Option<&str>) -> String {
    let default_url = GITHUB_RELEASES_HTML_URL.to_owned();
    let Some(candidate) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return default_url;
    };
    if candidate.starts_with(GITHUB_RELEASES_HTML_PREFIX)
        && !candidate.contains('@')
        && !candidate
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        candidate.to_owned()
    } else {
        default_url
    }
}

fn sanitize_gitcode_release_html_url(raw: Option<&str>, tag: Option<&str>) -> String {
    if let Some(candidate) = raw.map(str::trim).filter(|s| !s.is_empty()) {
        if candidate.starts_with(GITCODE_RELEASES_HTML_PREFIX)
            && !candidate.contains('@')
            && !candidate
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return candidate.to_owned();
        }
    }
    if let Some(tag_val) = tag.map(str::trim).filter(|s| !s.is_empty()) {
        if is_safe_release_subpath(tag_val) && !tag_val.contains('/') {
            return format!("{GITCODE_RELEASES_TAG_PREFIX}{tag_val}");
        }
    }
    GITCODE_RELEASES_HTML_URL.to_owned()
}

fn remaining_budget(deadline: Instant, timeout_code: &str) -> Result<Duration, String> {
    let now = Instant::now();
    if now >= deadline {
        return Err(format!("{timeout_code}: 更新网络操作超出总时间预算"));
    }
    Ok(deadline.saturating_duration_since(now))
}

#[cfg(test)]
fn run_with_hard_deadline<T, F>(
    deadline: Instant,
    timeout_code: &str,
    cancelled: &Arc<AtomicBool>,
    task: F,
) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(Arc<AtomicBool>) -> Result<T, String> + Send + 'static,
{
    run_with_hard_deadline_err::<T, String, F>(deadline, timeout_code, cancelled, task)
}

#[cfg(test)]
fn run_with_hard_deadline_err<T, E, F>(
    deadline: Instant,
    timeout_code: &str,
    cancelled: &Arc<AtomicBool>,
    task: F,
) -> Result<T, E>
where
    T: Send + 'static,
    E: From<String> + Send + 'static,
    F: FnOnce(Arc<AtomicBool>) -> Result<T, E> + Send + 'static,
{
    run_with_hard_deadline_cancellable(deadline, timeout_code, cancelled, None, None, task)
}

#[derive(Default)]
struct TempFileLifecycleState {
    active: bool,
    aborted: bool,
}

#[derive(Default)]
struct TempFileLifecycle {
    state: Mutex<TempFileLifecycleState>,
    cvar: std::sync::Condvar,
}

impl TempFileLifecycle {
    fn try_enter(self: &Arc<Self>) -> Result<TempFileLifecycleGuard, DirectFetchError> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.aborted {
            return Err(DirectFetchError::Terminal(format!(
                "{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载"
            )));
        }
        guard.active = true;
        Ok(TempFileLifecycleGuard(Arc::clone(self)))
    }

    fn abort_and_wait(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.aborted = true;
        while guard.active {
            guard = self
                .cvar
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

struct TempFileLifecycleGuard(Arc<TempFileLifecycle>);

impl Drop for TempFileLifecycleGuard {
    fn drop(&mut self) {
        let mut guard = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.active = false;
        self.0.cvar.notify_all();
    }
}

fn abort_channel_and_wait<T>(
    rx: mpsc::Receiver<T>,
    attempt_cancelled: &AtomicBool,
    temp_lifecycle: Option<&Arc<TempFileLifecycle>>,
) {
    attempt_cancelled.store(true, Ordering::SeqCst);
    // Drop `rx` BEFORE waiting on `temp_lifecycle` so any unread `Ok(StagedDownload)`
    // queued in the channel closes its handle, unlinks `.part`, and notifies Condvar.
    drop(rx);
    if let Some(lc) = temp_lifecycle {
        lc.abort_and_wait();
    }
}

fn run_with_hard_deadline_cancellable<T, E, F>(
    deadline: Instant,
    timeout_code: &str,
    attempt_cancelled: &Arc<AtomicBool>,
    user_cancelled: Option<&Arc<AtomicBool>>,
    temp_lifecycle: Option<&Arc<TempFileLifecycle>>,
    task: F,
) -> Result<T, E>
where
    T: Send + 'static,
    E: From<String> + Send + 'static,
    F: FnOnce(Arc<AtomicBool>) -> Result<T, E> + Send + 'static,
{
    if user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        attempt_cancelled.store(true, Ordering::SeqCst);
        if let Some(lc) = temp_lifecycle {
            lc.abort_and_wait();
        }
        return Err(E::from(format!(
            "{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载"
        )));
    }
    let _ = remaining_budget(deadline, timeout_code).map_err(E::from)?;
    let (tx, rx) = mpsc::sync_channel::<Result<T, E>>(1);
    let worker_cancel = Arc::clone(attempt_cancelled);
    let worker_user_cancel = user_cancelled.map(Arc::clone);
    std::thread::Builder::new()
        .name("app-update-net".to_owned())
        .spawn(move || {
            let res = task(Arc::clone(&worker_cancel));
            let cancelled_now = worker_cancel.load(Ordering::SeqCst)
                || worker_user_cancel.is_some_and(|flag| flag.load(Ordering::Acquire));
            if cancelled_now {
                drop(res);
            } else {
                let _ = tx.try_send(res);
            }
        })
        .map_err(|e| E::from(format!("启动更新网络线程失败: {e}")))?;

    loop {
        if user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            abort_channel_and_wait(rx, attempt_cancelled, temp_lifecycle);
            return Err(E::from(format!(
                "{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载"
            )));
        }
        let now = Instant::now();
        if now >= deadline {
            abort_channel_and_wait(rx, attempt_cancelled, temp_lifecycle);
            return Err(E::from(format!(
                "{timeout_code}: 更新网络操作超出总时间预算"
            )));
        }
        let wait_slice = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(50));
        match rx.recv_timeout(wait_slice) {
            Ok(res) => return res,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                abort_channel_and_wait(rx, attempt_cancelled, temp_lifecycle);
                if user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                    return Err(E::from(format!(
                        "{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载"
                    )));
                }
                return Err(E::from(format!(
                    "{timeout_code}: 更新网络操作超出总时间预算"
                )));
            }
        }
    }
}

fn matches_no_proxy(no_proxy_raw: &str, host: &str, port: u16) -> bool {
    let clean_host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    for entry in no_proxy_raw.split(',') {
        let token = entry.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        if token == "*" {
            return true;
        }
        let (pattern_host, pattern_port) = if let Some((h, p)) = token.rsplit_once(':') {
            if let Ok(parsed_port) = p.parse::<u16>() {
                (h.trim_matches(['[', ']']), Some(parsed_port))
            } else {
                (token.as_str(), None)
            }
        } else {
            (token.as_str(), None)
        };
        if let Some(pp) = pattern_port {
            if pp != port {
                continue;
            }
        }
        let normalized_pat = pattern_host
            .strip_prefix("*.")
            .unwrap_or(pattern_host)
            .trim_start_matches('.');
        if !normalized_pat.is_empty()
            && (clean_host == normalized_pat
                || (clean_host.len() > normalized_pat.len()
                    && clean_host.ends_with(&format!(".{normalized_pat}"))))
        {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EnvProxyDecision {
    Use(String),
    Bypass,
    Unset,
}

fn resolve_applicable_env_proxy_with_lookup<F>(
    scheme: &str,
    host: &str,
    port: u16,
    mut lookup: F,
) -> EnvProxyDecision
where
    F: FnMut(&str) -> Option<String>,
{
    let no_proxy = lookup("NO_PROXY")
        .or_else(|| lookup("no_proxy"))
        .unwrap_or_default();
    if !no_proxy.trim().is_empty() && matches_no_proxy(&no_proxy, host, port) {
        return EnvProxyDecision::Bypass;
    }
    let keys: &[&str] = if scheme.eq_ignore_ascii_case("https") {
        &[
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
            "HTTP_PROXY",
            "http_proxy",
        ]
    } else {
        &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    };
    for key in keys {
        if let Some(val) = lookup(key) {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(clean) = validate_proxy_url_scheme_and_host(trimmed) {
                return EnvProxyDecision::Use(clean);
            }
        }
    }
    EnvProxyDecision::Unset
}

fn validate_proxy_url_scheme_and_host(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(format!(
            "{UPDATE_PROXY_INVALID_CODE}: 代理地址为空或包含非法字符"
        ));
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = reqwest::Url::parse(&candidate)
        .map_err(|e| format!("{UPDATE_PROXY_INVALID_CODE}: 代理地址无效: {e}"))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "socks5" | "socks5h") {
        return Err(format!(
            "{UPDATE_PROXY_INVALID_CODE}: 不支持的代理协议: {scheme}"
        ));
    }
    let normalized = if scheme == "socks5" {
        let rest = candidate
            .split_once("://")
            .map(|(_, tail)| tail)
            .unwrap_or_default();
        format!("socks5h://{rest}")
    } else {
        candidate
    };
    let parsed_norm = reqwest::Url::parse(&normalized)
        .map_err(|e| format!("{UPDATE_PROXY_INVALID_CODE}: 代理地址无效: {e}"))?;
    let host = parsed_norm
        .host_str()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| format!("{UPDATE_PROXY_INVALID_CODE}: 代理地址缺少主机名"))?;
    let port = match scheme.as_str() {
        "http" | "https" => parsed_norm.port_or_known_default(),
        "socks5" | "socks5h" => parsed_norm.port(),
        _ => None,
    }
    .filter(|&p| p > 0)
    .ok_or_else(|| format!("{UPDATE_PROXY_INVALID_CODE}: 代理地址缺少有效端口 ({host})"))?;
    let _ = port;
    Ok(normalized)
}

#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
fn format_and_validate_scutil_proxy_url(
    scheme: &str,
    raw_host: &str,
    raw_port: &str,
) -> Option<String> {
    let host = raw_host.trim();
    let port_str = raw_port.trim();
    if host.is_empty() || port_str.is_empty() {
        return None;
    }
    if host.bytes().any(|b| {
        b.is_ascii_control() || b.is_ascii_whitespace() || matches!(b, b'@' | b'/' | b'?' | b'#')
    }) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    let formatted_host =
        if let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let addr: std::net::Ipv6Addr = inner.parse().ok()?;
            format!("[{addr}]")
        } else if let Ok(addr) = host.parse::<std::net::Ipv6Addr>() {
            format!("[{addr}]")
        } else if host.contains(':') || host.contains('[') || host.contains(']') {
            return None;
        } else {
            host.to_owned()
        };
    let candidate = format!("{scheme}://{formatted_host}:{port}");
    validate_proxy_url_scheme_and_host(&candidate).ok()
}

#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
fn parse_macos_scutil_proxy_output(
    raw: &str,
    scheme: &str,
    host: &str,
    port: u16,
) -> Option<String> {
    let mut http_enable = false;
    let mut http_host = String::new();
    let mut http_port = String::new();
    let mut https_enable = false;
    let mut https_host = String::new();
    let mut https_port = String::new();
    let mut socks_enable = false;
    let mut socks_host = String::new();
    let mut socks_port = String::new();
    let mut in_exceptions = false;
    let mut exceptions: Vec<String> = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("ExceptionsList :") {
            in_exceptions = true;
            continue;
        }
        if in_exceptions {
            if trimmed == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, val)) = trimmed.split_once(':') {
                let pat = val.trim();
                if !pat.is_empty() {
                    exceptions.push(pat.to_owned());
                }
            }
            continue;
        }
        let Some((k, v)) = trimmed.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "HTTPEnable" => http_enable = val == "1",
            "HTTPProxy" => http_host = val.to_owned(),
            "HTTPPort" => http_port = val.to_owned(),
            "HTTPSEnable" => https_enable = val == "1",
            "HTTPSProxy" => https_host = val.to_owned(),
            "HTTPSPort" => https_port = val.to_owned(),
            "SOCKSEnable" => socks_enable = val == "1",
            "SOCKSProxy" => socks_host = val.to_owned(),
            "SOCKSPort" => socks_port = val.to_owned(),
            _ => {}
        }
    }

    if !exceptions.is_empty() && matches_no_proxy(&exceptions.join(","), host, port) {
        return None;
    }

    let socks_fallback = || {
        if socks_enable {
            format_and_validate_scutil_proxy_url("socks5h", &socks_host, &socks_port)
        } else {
            None
        }
    };

    if scheme.eq_ignore_ascii_case("https") {
        if https_enable {
            if let Some(valid) =
                format_and_validate_scutil_proxy_url("http", &https_host, &https_port)
            {
                return Some(valid);
            }
        }
        return socks_fallback();
    }
    if scheme.eq_ignore_ascii_case("http") {
        if http_enable {
            if let Some(valid) =
                format_and_validate_scutil_proxy_url("http", &http_host, &http_port)
            {
                return Some(valid);
            }
        }
        return socks_fallback();
    }
    None
}

#[cfg_attr(not(any(test, windows)), allow(dead_code))]
fn wildcard_match_ascii(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi].eq_ignore_ascii_case(&t[ti])) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg_attr(not(any(test, windows)), allow(dead_code))]
fn matches_windows_proxy_override(override_raw: &str, scheme: &str, host: &str, port: u16) -> bool {
    let clean_host = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    if clean_host.is_empty() {
        return false;
    }
    let clean_scheme = scheme.trim().to_ascii_lowercase();
    for raw_entry in override_raw.split(';') {
        let token = raw_entry.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        if token == "<local>" {
            if (!clean_host.contains('.') && !clean_host.contains(':'))
                || clean_host == "localhost"
                || clean_host == "127.0.0.1"
                || clean_host == "::1"
            {
                return true;
            }
            continue;
        }
        let rest = if let Some((pat_scheme, after)) = token.split_once("://") {
            if !wildcard_match_ascii(pat_scheme, &clean_scheme) {
                continue;
            }
            after
        } else {
            token.as_str()
        };
        let (pat_host, pat_port) = if let Some((h, p)) = rest.rsplit_once(':') {
            if let Ok(parsed_port) = p.parse::<u16>() {
                (h.trim_matches(['[', ']']), Some(parsed_port))
            } else {
                (rest.trim_matches(['[', ']']), None)
            }
        } else {
            (rest.trim_matches(['[', ']']), None)
        };
        if let Some(pp) = pat_port {
            if pp != port {
                continue;
            }
        }
        if !pat_host.is_empty() && wildcard_match_ascii(pat_host, &clean_host) {
            return true;
        }
    }
    false
}

#[cfg_attr(not(any(test, windows)), allow(dead_code))]
fn parse_windows_registry_proxy_output(
    raw: &str,
    scheme: &str,
    host: &str,
    port: u16,
) -> Option<String> {
    let mut enabled = false;
    let mut server = String::new();
    let mut override_raw = String::new();

    for line in raw.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let name = parts[0];
        let val = parts[2..].join(" ");
        match name {
            "ProxyEnable" => {
                let clean = val.trim();
                enabled = clean == "0x1" || clean == "1";
            }
            "ProxyServer" => server = val.trim().to_owned(),
            "ProxyOverride" => override_raw = val.trim().to_owned(),
            _ => {}
        }
    }

    if !enabled || server.is_empty() {
        return None;
    }
    if !override_raw.trim().is_empty()
        && matches_windows_proxy_override(&override_raw, scheme, host, port)
    {
        return None;
    }

    let normalize_windows_proxy_candidate = |addr: &str, default_scheme: &str| {
        let trimmed = addr.trim();
        let candidate = if trimmed.contains("://") {
            trimmed.to_owned()
        } else {
            format!("{default_scheme}://{trimmed}")
        };
        validate_proxy_url_scheme_and_host(&candidate).ok()
    };

    if !server.contains('=') {
        return normalize_windows_proxy_candidate(&server, "http");
    }

    let mut scheme_map: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for seg in server.split(';') {
        if let Some((proto, addr)) = seg.split_once('=') {
            let p = proto.trim().to_ascii_lowercase();
            let a = addr.trim();
            if !p.is_empty() && !a.is_empty() {
                scheme_map.insert(p, a.to_owned());
            }
        }
    }
    let want_key = if scheme.eq_ignore_ascii_case("https") {
        "https"
    } else if scheme.eq_ignore_ascii_case("http") {
        "http"
    } else {
        return None;
    };
    if let Some(addr) = scheme_map.get(want_key) {
        if let Some(valid) = normalize_windows_proxy_candidate(addr, "http") {
            return Some(valid);
        }
    }
    for socks_key in ["socks", "socks5h", "socks5"] {
        if let Some(socks_addr) = scheme_map.get(socks_key) {
            if let Some(valid) = normalize_windows_proxy_candidate(socks_addr, "socks5h") {
                return Some(valid);
            }
        }
    }
    None
}

fn resolve_os_system_proxy(scheme: &str, host: &str, port: u16) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("/usr/sbin/scutil")
            .arg("--proxy")
            .output()
        {
            if out.status.success() {
                if let Ok(txt) = String::from_utf8(out.stdout) {
                    return parse_macos_scutil_proxy_output(&txt, scheme, host, port);
                }
            }
        }
        None
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(out) = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if out.status.success() {
                let txt = String::from_utf8_lossy(&out.stdout);
                return parse_windows_registry_proxy_output(&txt, scheme, host, port);
            }
        }
        None
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (scheme, host, port);
        None
    }
}

/// Resolves the effective HTTP/HTTPS system proxy URL that applies to `(scheme, host, port)`,
/// honoring `NO_PROXY` / OS bypass exceptions. Returns `Ok(None)` when requests to the URL
/// go direct (no active proxy).
pub(crate) fn resolve_effective_system_proxy_url(
    scheme: &str,
    host: &str,
    port: u16,
) -> Result<Option<String>, String> {
    let detected = match resolve_applicable_env_proxy_with_lookup(scheme, host, port, |k| {
        std::env::var(k).ok()
    }) {
        EnvProxyDecision::Use(raw) => Some(raw),
        EnvProxyDecision::Bypass => None,
        EnvProxyDecision::Unset => resolve_os_system_proxy(scheme, host, port),
    };
    match detected {
        Some(raw) => validate_proxy_url_scheme_and_host(&raw).map(Some),
        None => Ok(None),
    }
}

fn resolve_host_with_deadline_using<F>(
    lookup_host: &str,
    port: u16,
    deadline: Instant,
    timeout_code: &str,
    allow_unresolved_for_proxy: bool,
    resolver: F,
) -> Result<Option<Vec<SocketAddr>>, DirectFetchError>
where
    F: FnOnce(String, u16) -> std::io::Result<Vec<SocketAddr>> + Send + 'static,
{
    let budget = remaining_budget(deadline, timeout_code)?;
    let resolve_budget = if allow_unresolved_for_proxy {
        budget.min(Duration::from_millis(1500))
    } else {
        budget
    };
    let host_owned = lookup_host.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(resolver(host_owned, port));
    });
    match rx.recv_timeout(resolve_budget) {
        Ok(Ok(addrs)) => {
            if addrs.is_empty() {
                if allow_unresolved_for_proxy {
                    return Ok(None);
                }
                return Err(DirectFetchError::RetryableTransport(format!(
                    "DNS 解析返回空地址 ({lookup_host})"
                )));
            }
            let allow_official_fake_ip = is_official_update_allowlist_host(lookup_host);
            for addr in &addrs {
                if is_forbidden_ip(addr.ip())
                    && !(allow_official_fake_ip && is_tun_fake_ip(addr.ip()))
                {
                    if allow_official_fake_ip && is_dns_poisoned_or_loopback_ip(addr.ip()) {
                        return Err(DirectFetchError::RetryableTransport(format!(
                            "{UPDATE_DNS_POISONED_OR_LOOPBACK_CODE}: 官方域名 {lookup_host} 解析到回环或无效地址 ({})",
                            addr.ip()
                        )));
                    }
                    return Err(DirectFetchError::Terminal(format!(
                        "SSRF_FORBIDDEN_RESOLVED_IP: 拒绝连接内网或保留 IP ({})",
                        addr.ip()
                    )));
                }
            }
            Ok(Some(addrs))
        }
        Ok(Err(e)) => {
            if allow_unresolved_for_proxy {
                let _ = remaining_budget(deadline, timeout_code)?;
                Ok(None)
            } else {
                Err(DirectFetchError::RetryableTransport(format!(
                    "DNS 解析失败 ({lookup_host}): {e}"
                )))
            }
        }
        Err(_) => {
            if allow_unresolved_for_proxy && Instant::now() < deadline {
                Ok(None)
            } else {
                Err(DirectFetchError::RetryableTransport(format!(
                    "{timeout_code}: DNS 解析超时 ({lookup_host})"
                )))
            }
        }
    }
}

fn resolve_host_with_deadline(
    lookup_host: &str,
    port: u16,
    deadline: Instant,
    timeout_code: &str,
) -> Result<Vec<SocketAddr>, DirectFetchError> {
    resolve_host_with_deadline_using(lookup_host, port, deadline, timeout_code, false, |h, p| {
        (h.as_str(), p).to_socket_addrs().map(|it| it.collect())
    })?
    .ok_or_else(|| {
        DirectFetchError::RetryableTransport(format!("DNS 解析返回空地址 ({lookup_host})"))
    })
}

#[cfg(test)]
fn screen_proxy_target_ips_with_resolver<F>(
    lookup_host: &str,
    port: u16,
    deadline: Instant,
    timeout_code: &str,
    resolver: F,
) -> Result<(), String>
where
    F: FnOnce(String, u16) -> std::io::Result<Vec<SocketAddr>> + Send + 'static,
{
    let _ =
        resolve_host_with_deadline_using(lookup_host, port, deadline, timeout_code, true, resolver)
            .map_err(DirectFetchError::into_message)?;
    Ok(())
}

#[derive(Debug, Clone)]
enum SystemProxyLookup {
    OsAndEnv,
    #[cfg(test)]
    Fixed(Option<String>),
}

impl SystemProxyLookup {
    fn resolve(&self, scheme: &str, host: &str, port: u16) -> Result<Option<String>, String> {
        match self {
            Self::OsAndEnv => resolve_effective_system_proxy_url(scheme, host, port),
            #[cfg(test)]
            Self::Fixed(val) => match val {
                Some(raw) => validate_proxy_url_scheme_and_host(raw).map(Some),
                None => Ok(None),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HopRouteMode {
    UseConfiguredSettings,
    ForceSystemProxy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DirectFetchError {
    RetryableTransport(String),
    Terminal(String),
}

impl DirectFetchError {
    fn is_retryable(&self) -> bool {
        matches!(self, Self::RetryableTransport(_))
    }

    fn into_message(self) -> String {
        match self {
            Self::RetryableTransport(msg) | Self::Terminal(msg) => msg,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::RetryableTransport(msg) | Self::Terminal(msg) => msg,
        }
    }
}

impl From<String> for DirectFetchError {
    fn from(msg: String) -> Self {
        Self::Terminal(msg)
    }
}

fn is_retryable_reqwest_transport_error(e: &reqwest::Error) -> bool {
    e.is_timeout()
        || e.is_connect()
        || (e.is_request()
            && !e.is_builder()
            && !e.is_redirect()
            && !e.is_status()
            && !e.is_decode())
}

fn classify_reqwest_direct_error(
    e: &reqwest::Error,
    attempt_deadline: Instant,
    timeout_code: &str,
) -> DirectFetchError {
    if e.is_builder() || e.is_redirect() || e.is_status() || e.is_decode() {
        return DirectFetchError::Terminal(format!("网络请求失败: {e}"));
    }
    if e.is_timeout() || Instant::now() >= attempt_deadline {
        DirectFetchError::RetryableTransport(format!("{timeout_code}: 更新网络请求超时"))
    } else if is_retryable_reqwest_transport_error(e) {
        DirectFetchError::RetryableTransport(format!("网络请求失败: {e}"))
    } else {
        DirectFetchError::Terminal(format!("网络请求失败: {e}"))
    }
}

#[cfg(test)]
fn build_pinned_client_for_hop(
    application: &AgentApplication,
    hop: &ParsedValidatedUrl,
    deadline: Instant,
    timeout_code: &str,
) -> Result<reqwest::blocking::Client, String> {
    build_pinned_client_for_hop_with_resolver(
        application,
        hop,
        deadline,
        deadline,
        timeout_code,
        HopRouteMode::UseConfiguredSettings,
        false,
        &SystemProxyLookup::OsAndEnv,
    )
    .map_err(DirectFetchError::into_message)
}

#[allow(clippy::too_many_arguments)]
fn build_pinned_client_for_hop_with_resolver(
    application: &AgentApplication,
    hop: &ParsedValidatedUrl,
    transfer_deadline: Instant,
    connect_deadline: Instant,
    timeout_code: &str,
    route_mode: HopRouteMode,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
) -> Result<reqwest::blocking::Client, DirectFetchError> {
    let settings = application
        .0
        .get_network_settings()
        .map_err(|_| DirectFetchError::Terminal("网络配置不可用".to_owned()))?;
    let user_agent = format!("EOStage/{}", env!("CARGO_PKG_VERSION"));
    let _ = remaining_budget(transfer_deadline, timeout_code)?;
    let _ = remaining_budget(connect_deadline, timeout_code)
        .map_err(DirectFetchError::RetryableTransport)?;

    let mut builder = reqwest::blocking::Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .user_agent(user_agent);

    let mut proxy_override: Option<reqwest::Proxy> = None;
    let mut resolved_addrs: Option<Vec<SocketAddr>> = None;
    let apply_network_policy = !hop.is_loopback || allow_loopback_proxy_in_test;

    if apply_network_policy {
        match route_mode {
            HopRouteMode::ForceSystemProxy => {
                if let Some(raw) = system_proxy_lookup.resolve(&hop.scheme, &hop.host, hop.port)? {
                    let clean_proxy = validate_proxy_url_scheme_and_host(&raw)?;
                    proxy_override = Some(reqwest::Proxy::all(&clean_proxy).map_err(|e| {
                        DirectFetchError::Terminal(format!(
                            "{UPDATE_PROXY_INVALID_CODE}: 系统代理地址无效: {e}"
                        ))
                    })?);
                }
            }
            HopRouteMode::UseConfiguredSettings => match settings.proxy_mode() {
                NetworkProxyMode::Manual => {
                    let raw = settings.proxy_url.trim();
                    if !raw.is_empty() {
                        let clean_proxy = validate_proxy_url_scheme_and_host(raw)?;
                        proxy_override = Some(reqwest::Proxy::all(&clean_proxy).map_err(|e| {
                            DirectFetchError::Terminal(format!(
                                "{UPDATE_PROXY_INVALID_CODE}: 代理地址无效: {e}"
                            ))
                        })?);
                    }
                }
                NetworkProxyMode::Auto => {
                    if let Some(raw) =
                        system_proxy_lookup.resolve(&hop.scheme, &hop.host, hop.port)?
                    {
                        let clean_proxy = validate_proxy_url_scheme_and_host(&raw)?;
                        proxy_override = Some(reqwest::Proxy::all(&clean_proxy).map_err(|e| {
                            DirectFetchError::Terminal(format!(
                                "{UPDATE_PROXY_INVALID_CODE}: 系统代理地址无效: {e}"
                            ))
                        })?);
                    }
                }
                NetworkProxyMode::Direct => {}
            },
        }

        if !hop.is_loopback && proxy_override.is_none() {
            // Under proxy mode, skip local DNS pre-screening: the target URL is already
            // locked to HTTPS port 443 on official allowlist domains, and the proxy resolves
            // DNS remotely (preventing false failures when local DNS is poisoned or offline).
            let lookup_host = hop.host.trim_matches(['[', ']']);
            resolved_addrs = Some(resolve_host_with_deadline(
                lookup_host,
                hop.port,
                connect_deadline,
                timeout_code,
            )?);
        }
    }

    // Recompute remaining budgets AFTER DNS resolution / proxy discovery:
    // keep the full transfer budget for response-body streaming while bounding
    // connection establishment to the direct-probe deadline (capped at 15s).
    let post_dns_transfer_budget = remaining_budget(transfer_deadline, timeout_code)?;
    let post_dns_connect_budget = remaining_budget(connect_deadline, timeout_code)
        .map_err(DirectFetchError::RetryableTransport)?;
    builder = builder
        .timeout(post_dns_transfer_budget)
        .connect_timeout(post_dns_connect_budget.min(Duration::from_secs(15)));

    if let Some(proxy) = proxy_override {
        builder = builder.proxy(proxy);
    } else if let Some(addrs) = resolved_addrs {
        let lookup_host = hop.host.trim_matches(['[', ']']);
        builder = builder.resolve_to_addrs(lookup_host, &addrs);
    }

    builder
        .build()
        .map_err(|e| DirectFetchError::Terminal(format!("创建 HTTP 客户端失败: {e}")))
}

fn send_request_with_header_deadline(
    req: reqwest::blocking::RequestBuilder,
    attempt_deadline: Instant,
    transfer_deadline: Instant,
    timeout_code: &str,
) -> Result<reqwest::blocking::Response, DirectFetchError> {
    let header_budget = remaining_budget(attempt_deadline, timeout_code)
        .map_err(DirectFetchError::RetryableTransport)?;
    let _ = remaining_budget(transfer_deadline, timeout_code)
        .map_err(DirectFetchError::RetryableTransport)?;
    if attempt_deadline >= transfer_deadline {
        let resp = req
            .send()
            .map_err(|e| classify_reqwest_direct_error(&e, attempt_deadline, timeout_code))?;
        remaining_budget(transfer_deadline, timeout_code)
            .map_err(DirectFetchError::RetryableTransport)?;
        return Ok(resp);
    }
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("app-update-probe".to_owned())
        .spawn(move || {
            let _ = tx.try_send(req.send());
        })
        .map_err(|e| DirectFetchError::Terminal(format!("启动更新连接探测线程失败: {e}")))?;
    match rx.recv_timeout(header_budget) {
        Ok(Ok(resp)) => {
            remaining_budget(transfer_deadline, timeout_code)
                .map_err(DirectFetchError::RetryableTransport)?;
            Ok(resp)
        }
        Ok(Err(e)) => Err(classify_reqwest_direct_error(
            &e,
            attempt_deadline,
            timeout_code,
        )),
        Err(_) => Err(DirectFetchError::RetryableTransport(format!(
            "{timeout_code}: 更新网络请求超时"
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
fn send_validated_hop_with_resolver(
    application: &AgentApplication,
    validated: &ParsedValidatedUrl,
    accept_header: Option<&str>,
    transfer_deadline: Instant,
    attempt_deadline: Instant,
    timeout_code: &str,
    route_mode: HopRouteMode,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
) -> Result<reqwest::blocking::Response, DirectFetchError> {
    let client = build_pinned_client_for_hop_with_resolver(
        application,
        validated,
        transfer_deadline,
        attempt_deadline,
        timeout_code,
        route_mode,
        allow_loopback_proxy_in_test,
        system_proxy_lookup,
    )?;
    let mut req = client.get(&validated.canonical_url);
    if let Some(accept) = accept_header {
        req = req.header("Accept", accept);
    }
    send_request_with_header_deadline(req, attempt_deadline, transfer_deadline, timeout_code)
}

#[allow(clippy::too_many_arguments)]
fn fetch_with_validated_redirects_with_resolver_and_caps(
    application: &AgentApplication,
    initial_url: &str,
    initial_kind: UrlAllowlistKind,
    redirect_kind: UrlAllowlistKind,
    accept_header: Option<&str>,
    deadline: Instant,
    timeout_code: &str,
    allow_test_loopback: bool,
    initial_force_system_proxy: bool,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
    proxy_fallback_attempted: Option<&AtomicBool>,
    direct_metadata_fallback_cap: Duration,
    direct_download_fallback_cap: Duration,
    user_cancelled: Option<&AtomicBool>,
) -> Result<(reqwest::blocking::Response, ParsedValidatedUrl, bool), DirectFetchError> {
    fetch_with_validated_redirects_with_resolver_and_header_caps(
        application,
        initial_url,
        initial_kind,
        redirect_kind,
        accept_header,
        deadline,
        timeout_code,
        allow_test_loopback,
        initial_force_system_proxy,
        allow_loopback_proxy_in_test,
        system_proxy_lookup,
        proxy_fallback_attempted,
        direct_metadata_fallback_cap,
        direct_download_fallback_cap,
        METADATA_HEADER_TIMEOUT,
        INSTALLER_HEADER_TIMEOUT,
        user_cancelled,
    )
}

#[allow(clippy::too_many_arguments)]
fn fetch_with_validated_redirects_with_resolver_and_header_caps(
    application: &AgentApplication,
    initial_url: &str,
    initial_kind: UrlAllowlistKind,
    redirect_kind: UrlAllowlistKind,
    accept_header: Option<&str>,
    deadline: Instant,
    timeout_code: &str,
    allow_test_loopback: bool,
    initial_force_system_proxy: bool,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
    proxy_fallback_attempted: Option<&AtomicBool>,
    direct_metadata_fallback_cap: Duration,
    direct_download_fallback_cap: Duration,
    metadata_header_timeout: Duration,
    installer_header_timeout: Duration,
    user_cancelled: Option<&AtomicBool>,
) -> Result<(reqwest::blocking::Response, ParsedValidatedUrl, bool), DirectFetchError> {
    let initial_parsed =
        validate_url_against_allowlist(initial_url, initial_kind, allow_test_loopback)?;
    let mut current_url = initial_parsed.canonical_url.clone();
    let mut use_system_proxy = initial_force_system_proxy;
    let proxy_mode = application
        .0
        .get_network_settings()
        .map(|s| s.proxy_mode())
        .unwrap_or(NetworkProxyMode::Auto);
    let hop_header_cap = if matches!(initial_kind, UrlAllowlistKind::ReleaseCheck) {
        metadata_header_timeout
    } else {
        installer_header_timeout
    };

    for hop_idx in 0..=MAX_REDIRECT_HOPS {
        check_user_cancelled(user_cancelled)?;
        let rem = remaining_budget(deadline, timeout_code)?;
        let hop_kind = if hop_idx == 0 {
            initial_kind
        } else {
            redirect_kind
        };
        let validated =
            validate_url_against_allowlist(&current_url, hop_kind, allow_test_loopback)?;
        if validated.is_loopback != initial_parsed.is_loopback {
            return Err(DirectFetchError::Terminal(
                "SSRF_CROSS_ZONE_REDIRECT: 禁止公网与回环地址跨区重定向".to_owned(),
            ));
        }

        validate_redirect_provider(&initial_parsed.host, &validated.host)?;
        let can_fallback_this_hop = !use_system_proxy
            && !proxy_fallback_attempted.is_some_and(|flag| flag.load(Ordering::Acquire))
            && proxy_mode == NetworkProxyMode::Direct
            && (!validated.is_loopback || allow_loopback_proxy_in_test);
        let fallback_proxy = if can_fallback_this_hop {
            system_proxy_lookup
                .resolve(&validated.scheme, &validated.host, validated.port)
                .ok()
                .flatten()
        } else {
            None
        };

        // Cap response-header / TTFB wait on EVERY hop (including System/Manual proxy and
        // ForceSystemProxy fallback) so a local proxy that accepts TCP immediately but stalls
        // upstream never hangs for the full mirror deadline (e.g. 99s), while preserving the
        // full `deadline` as `transfer_deadline` once response headers arrive.
        let header_deadline = (Instant::now() + rem.min(hop_header_cap)).min(deadline);
        let attempt_deadline = if fallback_proxy.is_some() {
            let cap = if matches!(initial_kind, UrlAllowlistKind::ReleaseCheck) {
                direct_metadata_fallback_cap
            } else {
                direct_download_fallback_cap
            };
            let direct_budget = (rem / 2).min(cap).max(rem.min(Duration::from_millis(500)));
            (Instant::now() + direct_budget).min(header_deadline)
        } else {
            header_deadline
        };

        let initial_route_mode = if use_system_proxy {
            HopRouteMode::ForceSystemProxy
        } else {
            HopRouteMode::UseConfiguredSettings
        };
        let resp = match send_validated_hop_with_resolver(
            application,
            &validated,
            accept_header,
            deadline,
            attempt_deadline,
            timeout_code,
            initial_route_mode,
            allow_loopback_proxy_in_test,
            system_proxy_lookup,
        ) {
            Ok(resp) => resp,
            Err(err)
                if can_fallback_this_hop
                    && fallback_proxy.is_some()
                    && err.is_retryable()
                    && !user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire))
                    && Instant::now() < deadline =>
            {
                use_system_proxy = true;
                if let Some(flag) = proxy_fallback_attempted {
                    flag.store(true, Ordering::Release);
                }
                let fallback_rem = remaining_budget(deadline, timeout_code)?;
                let fallback_attempt_deadline =
                    (Instant::now() + fallback_rem.min(hop_header_cap)).min(deadline);
                send_validated_hop_with_resolver(
                    application,
                    &validated,
                    accept_header,
                    deadline,
                    fallback_attempt_deadline,
                    timeout_code,
                    HopRouteMode::ForceSystemProxy,
                    allow_loopback_proxy_in_test,
                    system_proxy_lookup,
                )?
            }
            Err(err) => return Err(err),
        };

        if resp.status().is_redirection() {
            if hop_idx >= MAX_REDIRECT_HOPS {
                return Err(DirectFetchError::Terminal(
                    "TOO_MANY_REDIRECTS: 更新重定向次数过多".to_owned(),
                ));
            }
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    DirectFetchError::Terminal(
                        "REDIRECT_MISSING_LOCATION: 重定向缺少目标地址".to_owned(),
                    )
                })?;
            reject_encoded_traversal(loc)?;
            let base = reqwest::Url::parse(&validated.canonical_url)
                .map_err(|e| DirectFetchError::Terminal(format!("解析基准 URL 失败: {e}")))?;
            let joined = base
                .join(loc)
                .map_err(|e| DirectFetchError::Terminal(format!("解析重定向地址失败: {e}")))?;
            current_url = joined.to_string();
            continue;
        }

        return Ok((resp, validated, use_system_proxy));
    }

    Err(DirectFetchError::Terminal(
        "TOO_MANY_REDIRECTS: 更新重定向次数过多".to_owned(),
    ))
}

fn reject_unexpected_encoding(resp: &reqwest::blocking::Response) -> Result<(), String> {
    if let Some(enc_val) = resp.headers().get(CONTENT_ENCODING) {
        let enc = enc_val
            .to_str()
            .map_err(|_| "UPDATE_BAD_CONTENT_ENCODING: 响应编码头非法".to_owned())?
            .trim()
            .to_ascii_lowercase();
        if !enc.is_empty() && enc != "identity" {
            return Err(format!(
                "UPDATE_UNEXPECTED_CONTENT_ENCODING: 拒绝非 identity 内容编码 ({enc})"
            ));
        }
    }
    Ok(())
}

fn read_limited_bytes(
    mut resp: reqwest::blocking::Response,
    max_bytes: u64,
    deadline: Instant,
    cancelled: Option<&Arc<AtomicBool>>,
) -> Result<Vec<u8>, DirectFetchError> {
    if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(DirectFetchError::RetryableTransport(
            "UPDATE_CHECK_TIMEOUT: 更新检查已超时取消".to_owned(),
        ));
    }
    if let Some(cl) = resp
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        if cl > max_bytes {
            return Err(DirectFetchError::Terminal(format!(
                "UPDATE_METADATA_TOO_LARGE: 响应体积超过上限 ({cl} > {max_bytes})"
            )));
        }
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(DirectFetchError::RetryableTransport(
                "UPDATE_CHECK_TIMEOUT: 更新检查已超时取消".to_owned(),
            ));
        }
        remaining_budget(deadline, "UPDATE_CHECK_TIMEOUT")?;
        let n = resp.read(&mut chunk).map_err(|e| {
            if e.kind() == std::io::ErrorKind::TimedOut || Instant::now() >= deadline {
                DirectFetchError::RetryableTransport(
                    "UPDATE_CHECK_TIMEOUT: 读取更新响应超时".to_owned(),
                )
            } else {
                DirectFetchError::RetryableTransport(format!("读取更新响应失败: {e}"))
            }
        })?;
        remaining_budget(deadline, "UPDATE_CHECK_TIMEOUT")?;
        if n == 0 {
            break;
        }
        if (buf.len() as u64).saturating_add(n as u64) > max_bytes {
            return Err(DirectFetchError::Terminal(format!(
                "UPDATE_METADATA_TOO_LARGE: 响应体超过上限 ({max_bytes} bytes)"
            )));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(buf)
}

fn is_valid_strict_asset_name_for_current_os(name: &str) -> bool {
    is_valid_strict_asset_name(name, current_host_os_tag())
}

fn current_host_os_tag() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    }
}

fn is_valid_strict_asset_name(name: &str, host_os: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 160 {
        return false;
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        return false;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    match host_os {
        "macos" => {
            lower.ends_with(".dmg") || lower.ends_with(".pkg") || lower.ends_with(".app.tar.gz")
        }
        "windows" => lower.ends_with(".exe") || lower.ends_with(".msi"),
        _ => false,
    }
}

fn parse_sha256_hex(raw: &str) -> Option<String> {
    let clean = raw
        .trim()
        .strip_prefix("sha256:")
        .or_else(|| raw.trim().strip_prefix("SHA256:"))
        .unwrap_or(raw.trim());
    if clean.len() == 64 && clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(clean.to_ascii_lowercase())
    } else {
        None
    }
}

fn find_sha256_in_release_body(body: Option<&str>, asset_name: &str) -> Option<String> {
    let body = body?;
    for line in body.lines() {
        let tokens: Vec<&str> = line
            .split(|c: char| c.is_whitespace() || c == '|' || c == '`' || c == '*')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect();
        let has_exact_asset = tokens
            .iter()
            .any(|tok| *tok == asset_name || tok.strip_suffix(':') == Some(asset_name));
        if !has_exact_asset {
            continue;
        }
        for token in tokens {
            if let Some(hex) = parse_sha256_hex(token) {
                return Some(hex);
            }
        }
    }
    None
}

fn expected_official_asset_name(version: &str, host_os: &str, host_arch: &str) -> Option<String> {
    let norm = normalize_version_str(version);
    if norm.is_empty() || parse_version(&norm).is_none() {
        return None;
    }
    match (host_os, host_arch) {
        ("windows", "x86_64") => Some(format!("EOStage_{norm}_x64-setup.exe")),
        ("macos", "aarch64") => Some(format!("EOStage_{norm}_aarch64.dmg")),
        _ => None,
    }
}

fn expected_macos_app_tar_asset_name(
    version: &str,
    host_os: &str,
    host_arch: &str,
) -> Option<String> {
    let norm = normalize_version_str(version);
    if norm.is_empty() || parse_version(&norm).is_none() {
        return None;
    }
    match (host_os, host_arch) {
        ("macos", "aarch64") => Some(format!("EOStage_{norm}_aarch64.app.tar.gz")),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MacosBundleUpdateMode {
    AtomicTarGz,
    DmgFallback,
}

thread_local! {
    static FORCE_MACOS_DMG_FALLBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    #[cfg(test)]
    static REQUIRE_SIGNED_MANIFEST_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    #[cfg(test)]
    static ALLOW_UNSIGNED_LEGACY_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
struct AllowUnsignedLegacyInTestGuard(bool);

#[cfg(test)]
impl AllowUnsignedLegacyInTestGuard {
    fn acquire() -> Self {
        let prev = ALLOW_UNSIGNED_LEGACY_IN_TEST.with(|flag| flag.replace(true));
        Self(prev)
    }
}

#[cfg(test)]
impl Drop for AllowUnsignedLegacyInTestGuard {
    fn drop(&mut self) {
        ALLOW_UNSIGNED_LEGACY_IN_TEST.with(|flag| flag.set(self.0));
    }
}

#[cfg(target_os = "macos")]
struct ForceMacosDmgFallbackGuard(bool);

#[cfg(target_os = "macos")]
impl ForceMacosDmgFallbackGuard {
    fn acquire() -> Self {
        let prev = FORCE_MACOS_DMG_FALLBACK.with(|flag| flag.replace(true));
        Self(prev)
    }
}

#[cfg(target_os = "macos")]
impl Drop for ForceMacosDmgFallbackGuard {
    fn drop(&mut self) {
        FORCE_MACOS_DMG_FALLBACK.with(|flag| flag.set(self.0));
    }
}

fn signed_manifest_enforcement_enabled(
    trusted_keys: &[crate::app_update_trust::TrustedUpdateKey],
) -> bool {
    let has_active = crate::app_update_trust::has_active_trusted_keys(trusted_keys);
    #[cfg(test)]
    {
        if REQUIRE_SIGNED_MANIFEST_IN_TEST.with(|flag| flag.get()) {
            return true;
        }
        if ALLOW_UNSIGNED_LEGACY_IN_TEST.with(|flag| flag.get()) {
            return false;
        }
        has_active
    }
    #[cfg(not(test))]
    {
        has_active
    }
}

fn allow_unsigned_legacy_fallback(
    _allow_test_loopback: bool,
    trusted_keys: &[crate::app_update_trust::TrustedUpdateKey],
) -> bool {
    // Transition guard: until at least one real Ed25519 public key slot is marked
    // `active: true` in TRUSTED_ED25519_KEYS, allow SHA256SUMS.txt + latest-release.json
    // verification so builds shipped without active keys are never stranded on future
    // releases. The moment any active key is embedded, Fail-Closed locks permanently.
    !signed_manifest_enforcement_enabled(trusted_keys)
}

#[cfg(target_os = "macos")]
fn clear_verified_release_cache() {
    if let Ok(mut guard) = verified_release_cache().lock() {
        guard.record = None;
    }
}

fn detect_macos_bundle_update_mode(bundle_override: Option<&Path>) -> MacosBundleUpdateMode {
    if bundle_override.is_none() && FORCE_MACOS_DMG_FALLBACK.with(|flag| flag.get()) {
        return MacosBundleUpdateMode::DmgFallback;
    }
    #[cfg(target_os = "macos")]
    {
        let candidate = bundle_override
            .map(Path::to_path_buf)
            .or_else(crate::macos_self_update::detect_current_app_bundle);
        if let Some(bundle) = candidate {
            if crate::macos_self_update::preflight_check_bundle_path(&bundle).is_ok() {
                return MacosBundleUpdateMode::AtomicTarGz;
            }
        }
        MacosBundleUpdateMode::DmgFallback
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bundle_override;
        MacosBundleUpdateMode::DmgFallback
    }
}

fn install_strategy_for_asset(host_os: &str, asset_name: &str) -> String {
    if host_os == "macos" && asset_name.to_ascii_lowercase().ends_with(".app.tar.gz") {
        "macos_app_tar_gz".to_owned()
    } else {
        current_os_install_strategy(host_os)
    }
}

fn update_available_message_zh(
    latest_tag: &str,
    current_version: &str,
    install_strategy: &str,
) -> String {
    if install_strategy == "open_release_page" {
        format!(
            "发现新版本 {}（当前 {}），请前往发布页下载更新包。",
            latest_tag, current_version
        )
    } else {
        format!(
            "发现新版本 {}（当前 {}），可下载安装。",
            latest_tag, current_version
        )
    }
}

fn current_os_install_strategy(host_os: &str) -> String {
    match host_os {
        "macos" => "macos_installer".to_owned(),
        "windows" => "windows_installer".to_owned(),
        _ => default_install_strategy(),
    }
}

#[allow(clippy::too_many_arguments)]
fn select_verified_manifest_asset(
    manifest_bytes: &[u8],
    sig_text: &str,
    current_version: &str,
    expected_tag: &str,
    host_os: &str,
    host_arch: &str,
    macos_mode: MacosBundleUpdateMode,
    endpoints: Option<&ReleaseDiscoveryEndpoints>,
    fallback_download_url: Option<&str>,
    source_is_gitcode: bool,
    allow_test_loopback: bool,
    trusted_keys: &[crate::app_update_trust::TrustedUpdateKey],
) -> Result<
    Option<(SelectedInstallerAsset, Option<String>)>,
    crate::app_update_trust::UpdateTrustError,
> {
    use crate::app_update_trust as trust;

    let manifest = trust::verify_release_manifest_with_keys(
        manifest_bytes,
        sig_text,
        current_version,
        trusted_keys,
    )?;
    trust::verify_manifest_matches_tag(&manifest, expected_tag)?;

    let (selected_entry, expected_filename, expected_kind) = match (host_os, host_arch) {
        ("windows", "x86_64") => (
            trust::select_manifest_artifact(&manifest, trust::PLATFORM_WINDOWS_X86_64_NSIS),
            expected_official_asset_name(&manifest.tag, host_os, host_arch),
            trust::INSTALL_KIND_WINDOWS_NSIS,
        ),
        ("macos", "aarch64") => {
            let tar_candidate = if macos_mode == MacosBundleUpdateMode::AtomicTarGz {
                trust::select_manifest_artifact(&manifest, trust::PLATFORM_DARWIN_AARCH64_APP_TAR)
                    .map(|art| {
                        (
                            Some(art),
                            expected_macos_app_tar_asset_name(&manifest.tag, host_os, host_arch),
                            trust::INSTALL_KIND_MACOS_APP_TAR_GZ,
                        )
                    })
            } else {
                None
            };
            tar_candidate.unwrap_or_else(|| {
                (
                    trust::select_manifest_artifact(&manifest, trust::PLATFORM_DARWIN_AARCH64_DMG),
                    expected_official_asset_name(&manifest.tag, host_os, host_arch),
                    trust::INSTALL_KIND_MACOS_DMG,
                )
            })
        }
        _ => return Ok(None),
    };

    let (Some(artifact), Some(expected_name)) = (selected_entry, expected_filename) else {
        return Ok(None);
    };
    if artifact.filename != expected_name
        || artifact.install_kind != expected_kind
        || !is_valid_strict_asset_name(&artifact.filename, host_os)
    {
        return Err(trust::UpdateTrustError::new(
            trust::ERR_UPDATE_MANIFEST_INVALID,
            format!(
                "Signed manifest artifact mismatch for {host_os}/{host_arch}: got filename='{}' install_kind='{}', expected '{expected_name}' / '{expected_kind}'.",
                artifact.filename, artifact.install_kind
            ),
        ));
    }

    let gitcode_dl = endpoints.and_then(|eps| {
        build_official_mirror_download_url(
            &eps.gitcode_download_base_url,
            expected_tag,
            &artifact.filename,
            allow_test_loopback,
        )
    });
    let github_dl = endpoints.and_then(|eps| {
        build_official_mirror_download_url(
            &eps.github_download_base_url,
            expected_tag,
            &artifact.filename,
            allow_test_loopback,
        )
    });
    let fallback_dl = fallback_download_url.and_then(|raw| {
        validate_url_against_allowlist(raw, UrlAllowlistKind::InstallerInitial, allow_test_loopback)
            .ok()
            .map(|v| v.canonical_url)
    });

    let Some(primary_dl) = gitcode_dl
        .clone()
        .or_else(|| github_dl.clone())
        .or_else(|| fallback_dl.clone())
    else {
        return Ok(None);
    };

    let (gitcode_download_url, github_download_url) = if gitcode_dl.is_some() || github_dl.is_some()
    {
        (gitcode_dl, github_dl)
    } else if source_is_gitcode {
        (fallback_dl, None)
    } else {
        (None, fallback_dl)
    };

    let published_at = Some(manifest.published_at.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let install_strategy = install_strategy_for_asset(host_os, &artifact.filename);

    Ok(Some((
        SelectedInstallerAsset {
            asset_name: artifact.filename.clone(),
            download_url: primary_dl,
            gitcode_download_url,
            github_download_url,
            sha256: Some(artifact.sha256.trim().to_ascii_lowercase()),
            size_bytes: Some(artifact.size),
            install_strategy,
        },
        published_at,
    )))
}

#[allow(clippy::too_many_arguments)]
fn try_fetch_and_verify_signed_manifest_pair(
    application: &AgentApplication,
    manifest_url: &str,
    sig_url: &str,
    deadline: Instant,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
    user_cancelled: Option<&Arc<AtomicBool>>,
) -> Result<Option<(Vec<u8>, String)>, DirectFetchError> {
    use crate::app_update_trust as trust;

    let manifest_res = fetch_metadata_bytes_with_proxy_fallback(
        application,
        manifest_url,
        UrlAllowlistKind::ReleaseCheck,
        UrlAllowlistKind::ReleaseMetadataRedirect,
        Some("application/json"),
        deadline,
        allow_test_loopback,
        allow_loopback_proxy_in_test,
        system_proxy_lookup,
        user_cancelled,
    )?;
    let sig_res = fetch_metadata_bytes_with_proxy_fallback(
        application,
        sig_url,
        UrlAllowlistKind::ReleaseCheck,
        UrlAllowlistKind::ReleaseMetadataRedirect,
        None,
        deadline,
        allow_test_loopback,
        allow_loopback_proxy_in_test,
        system_proxy_lookup,
        user_cancelled,
    )?;

    match (manifest_res, sig_res) {
        (MetadataFetchResult::NotFound, MetadataFetchResult::NotFound) => Ok(None),
        (MetadataFetchResult::Body(manifest_bytes), MetadataFetchResult::Body(sig_bytes)) => {
            if manifest_bytes.len() > trust::MAX_RELEASE_MANIFEST_BYTES {
                return Err(DirectFetchError::Terminal(format!(
                    "{}: Signed release manifest exceeds maximum allowed size.",
                    trust::ERR_UPDATE_MANIFEST_INVALID
                )));
            }
            if sig_bytes.len() > trust::MAX_RELEASE_SIGNATURE_BYTES {
                return Err(DirectFetchError::Terminal(format!(
                    "{}: Release manifest signature exceeds maximum allowed size.",
                    trust::ERR_UPDATE_SIGNATURE_INVALID
                )));
            }
            let sig_text = String::from_utf8(sig_bytes).map_err(|_| {
                DirectFetchError::Terminal(format!(
                    "{}: Release manifest signature is not valid UTF-8.",
                    trust::ERR_UPDATE_SIGNATURE_INVALID
                ))
            })?;
            Ok(Some((manifest_bytes, sig_text)))
        }
        (MetadataFetchResult::Body(_), MetadataFetchResult::NotFound) => {
            Err(DirectFetchError::Terminal(format!(
                "{}: Release provides release-manifest.v1.json without .sig signature.",
                trust::ERR_UPDATE_SIGNATURE_INVALID
            )))
        }
        (MetadataFetchResult::NotFound, MetadataFetchResult::Body(_)) => {
            Err(DirectFetchError::Terminal(format!(
                "{}: Release provides release-manifest.v1.json.sig without manifest payload.",
                trust::ERR_UPDATE_SIGNATURE_INVALID
            )))
        }
        (other_m, other_s) => {
            let tag = match (other_m, other_s) {
                (MetadataFetchResult::HttpError(c), _) => format!("MANIFEST_HTTP_{c}"),
                (_, MetadataFetchResult::HttpError(c)) => format!("SIG_HTTP_{c}"),
                _ => "SIGNED_MANIFEST_FETCH_INVALID".to_owned(),
            };
            Err(DirectFetchError::RetryableTransport(tag))
        }
    }
}

fn parse_sha256sums_for_asset(text: &str, asset_name: &str) -> Option<String> {
    let mut matched_hash: Option<String> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let Some(hash_tok) = parts.next() else {
            continue;
        };
        let Some(rest) = parts.next() else {
            continue;
        };
        let Some(hex) = parse_sha256_hex(hash_tok) else {
            continue;
        };
        let file_tok = rest.trim().trim_start_matches('*');
        if file_tok != asset_name {
            continue;
        }
        match &matched_hash {
            Some(prev) if prev != &hex => return None,
            Some(_) => {}
            None => matched_hash = Some(hex),
        }
    }
    matched_hash
}

#[derive(Debug, Clone)]
struct LatestReleaseManifestInfo {
    published_at: Option<String>,
    size_bytes: Option<u64>,
    sha256: Option<String>,
}

fn parse_latest_release_manifest(
    bytes: &[u8],
    expected_tag: &str,
    expected_asset: &str,
    host_os: &str,
    host_arch: &str,
) -> Option<LatestReleaseManifestInfo> {
    let payload: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    if payload.get("schema_version").and_then(|v| v.as_u64()) != Some(1) {
        return None;
    }
    let tag = payload.get("tag_name").and_then(|v| v.as_str())?.trim();
    if normalize_version_str(tag) != normalize_version_str(expected_tag) {
        return None;
    }
    let platform_key = match (host_os, host_arch) {
        ("windows", "x86_64") => "windows_x64",
        ("macos", "aarch64") => "macos_aarch64",
        _ => return None,
    };
    let asset = payload.get("assets")?.get(platform_key)?;
    let name = asset.get("name").and_then(|v| v.as_str())?.trim();
    if name != expected_asset {
        return None;
    }
    let sha256 = asset
        .get("sha256")
        .and_then(|v| v.as_str())
        .and_then(parse_sha256_hex);
    let size_bytes = asset.get("size").and_then(|v| v.as_u64());
    let published_at = payload
        .get("published_at")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(LatestReleaseManifestInfo {
        published_at,
        size_bytes,
        sha256,
    })
}

fn infer_mirror_from_url(url: &str) -> &'static str {
    if let Ok(parsed) = reqwest::Url::parse(url) {
        if let Some(host) = parsed.host_str() {
            let lower = host.to_ascii_lowercase();
            if lower == "gitcode.com"
                || lower == "api.gitcode.com"
                || lower == "file-cdn.gitcode.com"
            {
                return "gitcode";
            }
        }
    }
    "github"
}

fn build_official_mirror_download_url(
    base_url: &str,
    tag: &str,
    asset_name: &str,
    allow_test_loopback: bool,
) -> Option<String> {
    if base_url.trim().is_empty()
        || !is_safe_release_subpath(tag)
        || tag.contains('/')
        || !is_safe_release_subpath(asset_name)
        || asset_name.contains('/')
    {
        return None;
    }
    let candidate = format!("{}/{}/{}", base_url.trim_end_matches('/'), tag, asset_name);
    validate_url_against_allowlist(
        &candidate,
        UrlAllowlistKind::InstallerInitial,
        allow_test_loopback,
    )
    .ok()
    .map(|v| v.canonical_url)
}

#[derive(Debug, Clone)]
struct SelectedInstallerAsset {
    asset_name: String,
    download_url: String,
    gitcode_download_url: Option<String>,
    github_download_url: Option<String>,
    sha256: Option<String>,
    size_bytes: Option<u64>,
    install_strategy: String,
}

#[derive(Debug, Clone)]
struct VerifiedReleaseRecord {
    tag_name: String,
    normalized_version: String,
    asset: SelectedInstallerAsset,
    fetched_at: Instant,
}

#[derive(Debug, Clone)]
struct ReleaseDiscoveryEndpoints {
    github_web_latest_url: String,
    github_download_base_url: String,
    gitcode_api_latest_url: String,
    gitcode_download_base_url: String,
    github_api_latest_url: String,
}

impl ReleaseDiscoveryEndpoints {
    fn official() -> Self {
        Self {
            github_web_latest_url: GITHUB_WEB_LATEST_RELEASE_URL.to_owned(),
            github_download_base_url: GITHUB_RELEASES_DOWNLOAD_BASE_URL.to_owned(),
            gitcode_api_latest_url: GITCODE_API_LATEST_RELEASE_URL.to_owned(),
            gitcode_download_base_url: GITCODE_RELEASES_DOWNLOAD_BASE_URL.to_owned(),
            github_api_latest_url: GITHUB_LATEST_RELEASE_URL.to_owned(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn select_installer_asset_for_platform(
    payload: &serde_json::Value,
    body: Option<&str>,
    tag_name: &str,
    host_os: &str,
    host_arch: &str,
    allow_test_loopback: bool,
    sha256_override: Option<String>,
    source_is_gitcode: bool,
) -> Option<SelectedInstallerAsset> {
    let expected_name = expected_official_asset_name(tag_name, host_os, host_arch)?;
    if !is_valid_strict_asset_name(&expected_name, host_os) {
        return None;
    }
    let assets = payload.get("assets")?.as_array()?;

    for asset in assets {
        let Some(name) = asset.get("name").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        if name != expected_name {
            continue;
        }
        let Some(download_url) = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .map(str::trim)
        else {
            continue;
        };
        let Ok(validated_url) = validate_url_against_allowlist(
            download_url,
            UrlAllowlistKind::InstallerInitial,
            allow_test_loopback,
        ) else {
            continue;
        };
        let sha256 = sha256_override
            .clone()
            .or_else(|| {
                asset
                    .get("digest")
                    .and_then(|v| v.as_str())
                    .and_then(parse_sha256_hex)
            })
            .or_else(|| find_sha256_in_release_body(body, name));
        let size_bytes = asset.get("size").and_then(|v| v.as_u64());
        let strategy = if sha256.is_some() {
            current_os_install_strategy(host_os)
        } else {
            default_install_strategy()
        };
        let canonical = validated_url.canonical_url;
        let (gitcode_download_url, github_download_url) = if source_is_gitcode {
            (Some(canonical.clone()), None)
        } else {
            (None, Some(canonical.clone()))
        };
        return Some(SelectedInstallerAsset {
            asset_name: name.to_owned(),
            download_url: canonical,
            gitcode_download_url,
            github_download_url,
            sha256,
            size_bytes,
            install_strategy: strategy,
        });
    }

    None
}

fn find_asset_download_url_by_name(
    payload: &serde_json::Value,
    target_name: &str,
    allow_test_loopback: bool,
) -> Option<String> {
    let assets = payload.get("assets")?.as_array()?;
    for asset in assets {
        let Some(name) = asset.get("name").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        if name != target_name {
            continue;
        }
        let Some(url) = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .map(str::trim)
        else {
            continue;
        };
        if let Ok(v) =
            validate_url_against_allowlist(url, UrlAllowlistKind::ReleaseCheck, allow_test_loopback)
        {
            return Some(v.canonical_url);
        }
    }
    None
}

enum MetadataFetchResult {
    NotFound,
    HttpError(u16),
    BadEncoding,
    BadContentType,
    Body(Vec<u8>),
}

#[allow(clippy::too_many_arguments)]
fn fetch_metadata_bytes_with_proxy_fallback(
    application: &AgentApplication,
    url: &str,
    initial_kind: UrlAllowlistKind,
    redirect_kind: UrlAllowlistKind,
    accept_header: Option<&str>,
    deadline: Instant,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
    user_cancelled: Option<&Arc<AtomicBool>>,
) -> Result<MetadataFetchResult, DirectFetchError> {
    check_user_cancelled(user_cancelled.map(Arc::as_ref))?;
    let proxy_mode = application
        .0
        .get_network_settings()
        .map(|s| s.proxy_mode())
        .unwrap_or(NetworkProxyMode::Auto);

    let proxy_fallback_attempted = Arc::new(AtomicBool::new(false));
    let accept_owned = accept_header.map(str::to_owned);
    let run_fetch =
        |force_system_proxy: bool| -> Result<(MetadataFetchResult, bool), DirectFetchError> {
            let app_clone = AgentApplication(Arc::clone(&application.0));
            let url_owned = url.to_owned();
            let accept_clone = accept_owned.clone();
            let lookup_clone = system_proxy_lookup.clone();
            let proxy_attempted_clone = Arc::clone(&proxy_fallback_attempted);
            let cancel_flag = Arc::new(AtomicBool::new(false));
            let user_cancel_for_hop = user_cancelled.map(Arc::clone);
            run_with_hard_deadline_cancellable(
                deadline,
                "UPDATE_CHECK_TIMEOUT",
                &cancel_flag,
                user_cancelled,
                None,
                move |cancelled| {
                    let (resp, _, used_proxy) =
                        fetch_with_validated_redirects_with_resolver_and_caps(
                            &app_clone,
                            &url_owned,
                            initial_kind,
                            redirect_kind,
                            accept_clone.as_deref(),
                            deadline,
                            "UPDATE_CHECK_TIMEOUT",
                            allow_test_loopback,
                            force_system_proxy,
                            allow_loopback_proxy_in_test,
                            &lookup_clone,
                            Some(proxy_attempted_clone.as_ref()),
                            DIRECT_METADATA_FALLBACK_CAP,
                            DIRECT_DOWNLOAD_FALLBACK_CAP,
                            user_cancel_for_hop.as_deref(),
                        )?;
                    check_user_cancelled(user_cancel_for_hop.as_deref())?;
                    if cancelled.load(Ordering::Acquire) {
                        return Err(DirectFetchError::RetryableTransport(
                            "UPDATE_CHECK_TIMEOUT: 更新检查超时".to_owned(),
                        ));
                    }
                    if resp.status().as_u16() == 404 {
                        return Ok((MetadataFetchResult::NotFound, used_proxy));
                    }
                    if !resp.status().is_success() {
                        return Ok((
                            MetadataFetchResult::HttpError(resp.status().as_u16()),
                            used_proxy,
                        ));
                    }
                    if reject_unexpected_encoding(&resp).is_err() {
                        return Ok((MetadataFetchResult::BadEncoding, used_proxy));
                    }
                    if let Some(ct) = resp
                        .headers()
                        .get(CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_ascii_lowercase)
                    {
                        if ct.contains("text/html") || ct.contains("application/xhtml") {
                            return Ok((MetadataFetchResult::BadContentType, used_proxy));
                        }
                    }
                    let raw =
                        read_limited_bytes(resp, MAX_METADATA_BYTES, deadline, Some(&cancelled))?;
                    Ok((MetadataFetchResult::Body(raw), used_proxy))
                },
            )
        };

    match run_fetch(false) {
        Ok((outcome, _)) => Ok(outcome),
        Err(err)
            if err.message().contains(UPDATE_DOWNLOAD_CANCELLED_CODE)
                || user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) =>
        {
            Err(DirectFetchError::Terminal(format!(
                "{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载"
            )))
        }
        Err(err)
            if proxy_mode == NetworkProxyMode::Direct
                && err.is_retryable()
                && Instant::now() < deadline
                && !user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire))
                && !proxy_fallback_attempted.swap(true, Ordering::AcqRel)
                && validate_url_against_allowlist(url, initial_kind, allow_test_loopback)
                    .ok()
                    .filter(|v| !v.is_loopback || allow_loopback_proxy_in_test)
                    .and_then(|v| {
                        system_proxy_lookup
                            .resolve(&v.scheme, &v.host, v.port)
                            .ok()
                            .flatten()
                    })
                    .is_some() =>
        {
            run_fetch(true).map(|(outcome, _)| outcome)
        }
        Err(err) => Err(err),
    }
}

#[allow(clippy::too_many_arguments)]
fn fetch_single_hop_redirect_tag(
    application: &AgentApplication,
    url: &str,
    deadline: Instant,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
    user_cancelled: Option<&Arc<AtomicBool>>,
) -> Result<Option<String>, DirectFetchError> {
    check_user_cancelled(user_cancelled.map(Arc::as_ref))?;
    let validated =
        validate_url_against_allowlist(url, UrlAllowlistKind::ReleaseCheck, allow_test_loopback)?;
    let proxy_mode = application
        .0
        .get_network_settings()
        .map(|s| s.proxy_mode())
        .unwrap_or(NetworkProxyMode::Auto);
    let proxy_fallback_attempted = Arc::new(AtomicBool::new(false));

    let run_hop = |force_system_proxy: bool| -> Result<Option<String>, DirectFetchError> {
        let app_clone = AgentApplication(Arc::clone(&application.0));
        let validated_clone = validated.clone();
        let lookup_clone = system_proxy_lookup.clone();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let user_cancel_for_hop = user_cancelled.map(Arc::clone);
        run_with_hard_deadline_cancellable(
            deadline,
            "UPDATE_CHECK_TIMEOUT",
            &cancel_flag,
            user_cancelled,
            None,
            move |cancelled| {
                check_user_cancelled(user_cancel_for_hop.as_deref())?;
                let route_mode = if force_system_proxy {
                    HopRouteMode::ForceSystemProxy
                } else {
                    HopRouteMode::UseConfiguredSettings
                };
                let hop_rem = remaining_budget(deadline, "UPDATE_CHECK_TIMEOUT")?;
                let hop_attempt_deadline =
                    (Instant::now() + hop_rem.min(METADATA_HEADER_TIMEOUT)).min(deadline);
                let resp = send_validated_hop_with_resolver(
                    &app_clone,
                    &validated_clone,
                    None,
                    deadline,
                    hop_attempt_deadline,
                    "UPDATE_CHECK_TIMEOUT",
                    route_mode,
                    allow_loopback_proxy_in_test,
                    &lookup_clone,
                )?;
                check_user_cancelled(user_cancel_for_hop.as_deref())?;
                if cancelled.load(Ordering::Acquire) {
                    return Err(DirectFetchError::RetryableTransport(
                        "UPDATE_CHECK_TIMEOUT: 更新检查超时".to_owned(),
                    ));
                }
                if resp.status().as_u16() == 404 {
                    return Ok(None);
                }
                if !resp.status().is_redirection() {
                    return Err(DirectFetchError::RetryableTransport(format!(
                        "UPDATE_WEB_REDIRECT_UNEXPECTED_STATUS: HTTP {}",
                        resp.status().as_u16()
                    )));
                }
                let loc = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        DirectFetchError::RetryableTransport(
                            "UPDATE_WEB_REDIRECT_MISSING_LOCATION".to_owned(),
                        )
                    })?;
                reject_encoded_traversal(loc)?;
                let base = reqwest::Url::parse(&validated_clone.canonical_url)
                    .map_err(|e| DirectFetchError::Terminal(format!("解析基准 URL 失败: {e}")))?;
                let joined = base
                    .join(loc)
                    .map_err(|e| DirectFetchError::Terminal(format!("解析重定向地址失败: {e}")))?;
                let joined_str = joined.to_string();
                let path = joined.path();
                if path == "/hhanmj/EOStage/releases" || path == "/releases" {
                    return Ok(None);
                }
                if !allow_test_loopback {
                    let target_validated = validate_url_against_allowlist(
                        &joined_str,
                        UrlAllowlistKind::ReleaseCheck,
                        false,
                    )?;
                    if target_validated.host != "github.com" {
                        return Err(DirectFetchError::Terminal(format!(
                            "UPDATE_WEB_REDIRECT_HOST_REJECTED: {}",
                            target_validated.host
                        )));
                    }
                }
                let tag = path
                    .strip_prefix("/hhanmj/EOStage/releases/tag/")
                    .or_else(|| path.strip_prefix("/releases/tag/"))
                    .map(str::trim)
                    .filter(|t| {
                        !t.is_empty()
                            && !t.contains('/')
                            && is_safe_release_subpath(t)
                            && parse_version(t).is_some()
                    })
                    .ok_or_else(|| {
                        DirectFetchError::RetryableTransport(format!(
                            "UPDATE_WEB_REDIRECT_INVALID_TAG: {path}"
                        ))
                    })?;
                Ok(Some(tag.to_owned()))
            },
        )
    };

    match run_hop(false) {
        Ok(res) => Ok(res),
        Err(err)
            if err.message().contains(UPDATE_DOWNLOAD_CANCELLED_CODE)
                || user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) =>
        {
            Err(DirectFetchError::Terminal(format!(
                "{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载"
            )))
        }
        Err(err)
            if proxy_mode == NetworkProxyMode::Direct
                && err.is_retryable()
                && Instant::now() < deadline
                && !user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire))
                && !proxy_fallback_attempted.swap(true, Ordering::AcqRel)
                && (!validated.is_loopback || allow_loopback_proxy_in_test)
                && system_proxy_lookup
                    .resolve(&validated.scheme, &validated.host, validated.port)
                    .ok()
                    .flatten()
                    .is_some() =>
        {
            run_hop(true)
        }
        Err(err) => Err(err),
    }
}

pub fn check_latest_release(
    application: &AgentApplication,
    current_version: &str,
) -> AppUpdateCheckResult {
    let deadline = Instant::now() + METADATA_CHECK_TIMEOUT;
    let seq = next_verified_release_cache_seq();
    let endpoints = ReleaseDiscoveryEndpoints::official();
    let (result, verified) = check_latest_release_multi_channel(
        application,
        current_version,
        &endpoints,
        deadline,
        false,
        false,
        &SystemProxyLookup::OsAndEnv,
        None,
    );
    update_verified_release_cache(seq, &result.status, result.has_update, verified);
    result
}

#[cfg(all(test, any(windows, target_os = "macos")))]
fn check_latest_release_from_url(
    application: &AgentApplication,
    current_version: &str,
    check_url: &str,
    allow_test_loopback: bool,
) -> AppUpdateCheckResult {
    let deadline = Instant::now() + METADATA_CHECK_TIMEOUT;
    check_latest_release_from_url_inner(
        application,
        current_version,
        check_url,
        deadline,
        allow_test_loopback,
        false,
        &SystemProxyLookup::OsAndEnv,
        None,
    )
    .0
}

#[allow(clippy::too_many_arguments)]
fn check_latest_release_via_github_web_with_keys(
    application: &AgentApplication,
    current_version: &str,
    endpoints: &ReleaseDiscoveryEndpoints,
    deadline: Instant,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
    user_cancelled: Option<&Arc<AtomicBool>>,
    checked_at: &str,
    trusted_keys: &[crate::app_update_trust::TrustedUpdateKey],
) -> Result<(AppUpdateCheckResult, Option<VerifiedReleaseRecord>), DirectFetchError> {
    let maybe_tag = fetch_single_hop_redirect_tag(
        application,
        &endpoints.github_web_latest_url,
        deadline,
        allow_test_loopback,
        allow_loopback_proxy_in_test,
        system_proxy_lookup,
        user_cancelled,
    )?;

    let Some(latest_tag) = maybe_tag else {
        return Ok((
            AppUpdateCheckResult {
                current_version: current_version.to_owned(),
                latest_version: None,
                has_update: false,
                release_url: Some(GITHUB_RELEASES_HTML_URL.to_owned()),
                github_release_url: Some(GITHUB_RELEASES_HTML_URL.to_owned()),
                gitcode_release_url: Some(GITCODE_RELEASES_HTML_URL.to_owned()),
                release_notes: None,
                published_at: None,
                installer_asset_name: None,
                installer_download_url: None,
                github_download_url: None,
                gitcode_download_url: None,
                installer_sha256: None,
                installer_size_bytes: None,
                install_strategy: default_install_strategy(),
                checked_at: checked_at.to_owned(),
                status: "no_release".to_owned(),
                message_zh: "当前已是最新测试版本，暂无更高正式版本发布。".to_owned(),
            },
            None,
        ));
    };

    let github_release_url = Some(format!("{GITHUB_RELEASES_TAG_PREFIX}{latest_tag}"));
    let gitcode_release_url = Some(sanitize_gitcode_release_html_url(None, Some(&latest_tag)));
    let has_update = is_newer_version(current_version, &latest_tag);
    if !has_update {
        return Ok((
            AppUpdateCheckResult {
                current_version: current_version.to_owned(),
                latest_version: Some(latest_tag),
                has_update: false,
                release_url: github_release_url.clone(),
                github_release_url,
                gitcode_release_url,
                release_notes: None,
                published_at: None,
                installer_asset_name: None,
                installer_download_url: None,
                github_download_url: None,
                gitcode_download_url: None,
                installer_sha256: None,
                installer_size_bytes: None,
                install_strategy: default_install_strategy(),
                checked_at: checked_at.to_owned(),
                status: "up_to_date".to_owned(),
                message_zh: format!(
                    "当前已是最新版本 v{}",
                    current_version.trim_start_matches(['v', 'V'])
                ),
            },
            None,
        ));
    }

    let host_os = current_host_os_tag();
    let host_arch = std::env::consts::ARCH;
    let macos_mode = detect_macos_bundle_update_mode(None);

    let mut selected_asset: Option<SelectedInstallerAsset> = None;
    let mut published_at: Option<String> = None;

    // When an active Ed25519 trust key is embedded (or explicitly required in tests),
    // enforce signed release-manifest.v1.json + .sig and fail closed on any missing,
    // malformed, mismatched, untrusted, or downgraded manifest.
    // While no active trust key is embedded, skip remote Ed25519 verification and use
    // SHA256SUMS.txt + latest-release.json SHA-256 verification so v0.1.4 remains
    // upgradable to future v0.1.5+ releases.
    let enforce_signed = signed_manifest_enforcement_enabled(trusted_keys);
    let mut legacy_fallback_needed = !enforce_signed;
    if enforce_signed {
        let signed_manifest_url = format!(
            "{}/{}/{}",
            endpoints.github_download_base_url.trim_end_matches('/'),
            latest_tag,
            crate::app_update_trust::RELEASE_MANIFEST_FILENAME
        );
        let signed_sig_url = format!(
            "{}/{}/{}",
            endpoints.github_download_base_url.trim_end_matches('/'),
            latest_tag,
            crate::app_update_trust::RELEASE_MANIFEST_SIG_FILENAME
        );
        if let Some((manifest_bytes, sig_text)) = try_fetch_and_verify_signed_manifest_pair(
            application,
            &signed_manifest_url,
            &signed_sig_url,
            deadline,
            allow_test_loopback,
            allow_loopback_proxy_in_test,
            system_proxy_lookup,
            user_cancelled,
        )? {
            match select_verified_manifest_asset(
                &manifest_bytes,
                &sig_text,
                current_version,
                &latest_tag,
                host_os,
                host_arch,
                macos_mode,
                Some(endpoints),
                None,
                false,
                allow_test_loopback,
                trusted_keys,
            ) {
                Ok(Some((asset, pub_at))) => {
                    selected_asset = Some(asset);
                    published_at = pub_at;
                }
                Ok(None) => {}
                Err(trust_err) => {
                    return Err(DirectFetchError::Terminal(trust_err.to_string()));
                }
            }
        } else if !allow_unsigned_legacy_fallback(allow_test_loopback, trusted_keys) {
            return Err(DirectFetchError::Terminal(format!(
                "{}: Release is missing required Ed25519 signed manifest (release-manifest.v1.json + .sig).",
                crate::app_update_trust::ERR_UPDATE_SIGNATURE_INVALID
            )));
        } else {
            legacy_fallback_needed = true;
        }
    }
    if legacy_fallback_needed {
        if let Some(asset_name) = expected_official_asset_name(&latest_tag, host_os, host_arch) {
            // Legacy SHA256SUMS.txt + latest-release.json path (used while no active Ed25519 key is embedded).
            let sums_url = format!(
                "{}/{}/SHA256SUMS.txt",
                endpoints.github_download_base_url.trim_end_matches('/'),
                latest_tag
            );
            let sums_bytes = match fetch_metadata_bytes_with_proxy_fallback(
                application,
                &sums_url,
                UrlAllowlistKind::ReleaseCheck,
                UrlAllowlistKind::ReleaseMetadataRedirect,
                None,
                deadline,
                allow_test_loopback,
                allow_loopback_proxy_in_test,
                system_proxy_lookup,
                user_cancelled,
            )? {
                MetadataFetchResult::Body(bytes) => bytes,
                MetadataFetchResult::NotFound => {
                    return Err(DirectFetchError::RetryableTransport(
                        "UPDATE_WEB_SHA256SUMS_NOT_FOUND".to_owned(),
                    ));
                }
                MetadataFetchResult::HttpError(code) => {
                    return Err(DirectFetchError::RetryableTransport(format!(
                        "UPDATE_WEB_SHA256SUMS_HTTP_{code}"
                    )));
                }
                MetadataFetchResult::BadEncoding | MetadataFetchResult::BadContentType => {
                    return Err(DirectFetchError::RetryableTransport(
                        "UPDATE_WEB_SHA256SUMS_INVALID".to_owned(),
                    ));
                }
            };
            let sums_text = String::from_utf8_lossy(&sums_bytes);
            let sha256_from_sums = parse_sha256sums_for_asset(&sums_text, &asset_name);

            let mut size_bytes: Option<u64> = None;
            let manifest_url = format!(
                "{}/{}/latest-release.json",
                endpoints.github_download_base_url.trim_end_matches('/'),
                latest_tag
            );
            let mut manifest_conflict = false;
            if Instant::now() < deadline {
                if let Ok(MetadataFetchResult::Body(manifest_bytes)) =
                    fetch_metadata_bytes_with_proxy_fallback(
                        application,
                        &manifest_url,
                        UrlAllowlistKind::ReleaseCheck,
                        UrlAllowlistKind::ReleaseMetadataRedirect,
                        Some("application/json"),
                        deadline,
                        allow_test_loopback,
                        allow_loopback_proxy_in_test,
                        system_proxy_lookup,
                        user_cancelled,
                    )
                {
                    if let Some(info) = parse_latest_release_manifest(
                        &manifest_bytes,
                        &latest_tag,
                        &asset_name,
                        host_os,
                        host_arch,
                    ) {
                        if let (Some(ref sums_sha), Some(ref manifest_sha)) =
                            (&sha256_from_sums, &info.sha256)
                        {
                            if sums_sha != manifest_sha {
                                manifest_conflict = true;
                            }
                        }
                        if !manifest_conflict {
                            published_at = info.published_at;
                            size_bytes = info.size_bytes;
                        }
                    }
                }
            }

            if !manifest_conflict {
                if let Some(sha256) = sha256_from_sums {
                    let github_dl = build_official_mirror_download_url(
                        &endpoints.github_download_base_url,
                        &latest_tag,
                        &asset_name,
                        allow_test_loopback,
                    );
                    let gitcode_dl = build_official_mirror_download_url(
                        &endpoints.gitcode_download_base_url,
                        &latest_tag,
                        &asset_name,
                        allow_test_loopback,
                    );
                    if let Some(primary_dl) = gitcode_dl.clone().or_else(|| github_dl.clone()) {
                        selected_asset = Some(SelectedInstallerAsset {
                            asset_name,
                            download_url: primary_dl,
                            gitcode_download_url: gitcode_dl,
                            github_download_url: github_dl,
                            sha256: Some(sha256),
                            size_bytes,
                            install_strategy: current_os_install_strategy(host_os),
                        });
                    }
                }
            }
        }
    }

    let verified_record = selected_asset
        .as_ref()
        .filter(|a| a.sha256.is_some())
        .map(|asset| VerifiedReleaseRecord {
            tag_name: latest_tag.clone(),
            normalized_version: normalize_version_str(&latest_tag),
            asset: asset.clone(),
            fetched_at: Instant::now(),
        });

    let result = AppUpdateCheckResult {
        current_version: current_version.to_owned(),
        latest_version: Some(latest_tag.clone()),
        has_update: true,
        release_url: github_release_url.clone(),
        github_release_url,
        gitcode_release_url,
        release_notes: None,
        published_at,
        installer_asset_name: selected_asset.as_ref().map(|a| a.asset_name.clone()),
        installer_download_url: selected_asset.as_ref().map(|a| a.download_url.clone()),
        github_download_url: selected_asset
            .as_ref()
            .and_then(|a| a.github_download_url.clone()),
        gitcode_download_url: selected_asset
            .as_ref()
            .and_then(|a| a.gitcode_download_url.clone()),
        installer_sha256: selected_asset.as_ref().and_then(|a| a.sha256.clone()),
        installer_size_bytes: selected_asset.as_ref().and_then(|a| a.size_bytes),
        install_strategy: selected_asset
            .map(|a| a.install_strategy)
            .unwrap_or_else(default_install_strategy),
        checked_at: checked_at.to_owned(),
        status: "update_available".to_owned(),
        message_zh: String::new(),
    };
    let mut result = result;
    result.message_zh =
        update_available_message_zh(&latest_tag, current_version, &result.install_strategy);
    Ok((result, verified_record))
}

#[allow(clippy::too_many_arguments)]
fn check_latest_release_multi_channel(
    application: &AgentApplication,
    current_version: &str,
    endpoints: &ReleaseDiscoveryEndpoints,
    deadline: Instant,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
    user_cancelled: Option<&Arc<AtomicBool>>,
) -> (AppUpdateCheckResult, Option<VerifiedReleaseRecord>) {
    check_latest_release_multi_channel_with_keys(
        application,
        current_version,
        endpoints,
        deadline,
        allow_test_loopback,
        allow_loopback_proxy_in_test,
        system_proxy_lookup,
        user_cancelled,
        crate::app_update_trust::TRUSTED_ED25519_KEYS,
    )
}

/// Decides whether a Channel 2 (GitCode mirror) discovery result should be
/// returned immediately instead of falling through to Channel 3 (GitHub API).
///
/// On platforms with an official in-app installer (`windows/x86_64`,
/// `macos/aarch64`), an `update_available` result MUST carry a verified
/// installer record (`has_verified_record == true`). On release-page-only
/// platforms such as Linux `x86_64` (where `expected_official_asset_name` is
/// `None` and `install_strategy == "open_release_page"`), a signed manifest
/// verified cleanly with `rec == None`, so returning immediately prevents
/// silently discarding the valid GitCode result when GitHub is unreachable.
fn should_accept_channel2_update_result(
    res: &AppUpdateCheckResult,
    has_verified_record: bool,
    host_os: &str,
    host_arch: &str,
) -> bool {
    if res.status == "offline_error" {
        return false;
    }
    if !res.has_update || has_verified_record {
        return true;
    }
    res.install_strategy == "open_release_page"
        && res
            .latest_version
            .as_deref()
            .is_some_and(|tag| expected_official_asset_name(tag, host_os, host_arch).is_none())
}

#[allow(clippy::too_many_arguments)]
fn check_latest_release_multi_channel_with_keys(
    application: &AgentApplication,
    current_version: &str,
    endpoints: &ReleaseDiscoveryEndpoints,
    deadline: Instant,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
    user_cancelled: Option<&Arc<AtomicBool>>,
    trusted_keys: &[crate::app_update_trust::TrustedUpdateKey],
) -> (AppUpdateCheckResult, Option<VerifiedReleaseRecord>) {
    let checked_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let make_offline = |msg: String| AppUpdateCheckResult {
        current_version: current_version.to_owned(),
        latest_version: None,
        has_update: false,
        release_url: None,
        github_release_url: Some(GITHUB_RELEASES_HTML_URL.to_owned()),
        gitcode_release_url: Some(GITCODE_RELEASES_HTML_URL.to_owned()),
        release_notes: None,
        published_at: None,
        installer_asset_name: None,
        installer_download_url: None,
        github_download_url: None,
        gitcode_download_url: None,
        installer_sha256: None,
        installer_size_bytes: None,
        install_strategy: default_install_strategy(),
        checked_at: checked_at.clone(),
        status: "offline_error".to_owned(),
        message_zh: msg,
    };

    if user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return (
            make_offline(format!("{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载")),
            None,
        );
    }

    // Channel 1: GitHub Web 302 + Direct Assets (ZERO REST API quota)
    if !endpoints.github_web_latest_url.trim().is_empty() && Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(Instant::now());
        let ch1_deadline = Instant::now() + (rem / 2).max(rem.min(Duration::from_secs(5)));
        match check_latest_release_via_github_web_with_keys(
            application,
            current_version,
            endpoints,
            ch1_deadline.min(deadline),
            allow_test_loopback,
            allow_loopback_proxy_in_test,
            system_proxy_lookup,
            user_cancelled,
            &checked_at,
            trusted_keys,
        ) {
            Ok((res, rec)) => return (res, rec),
            Err(err)
                if err.message().contains(UPDATE_DOWNLOAD_CANCELLED_CODE)
                    || user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) =>
            {
                return (
                    make_offline(format!("{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载")),
                    None,
                );
            }
            Err(err) if crate::app_update_trust::is_trust_chain_terminal_error(err.message()) => {
                return (make_offline(err.into_message()), None);
            }
            Err(_) => {}
        }
    }

    // Channel 2: GitCode Mirror Discovery (domestic resilience)
    if !endpoints.gitcode_api_latest_url.trim().is_empty() && Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(Instant::now());
        let ch2_deadline = Instant::now() + (rem * 2 / 3).max(rem.min(Duration::from_secs(4)));
        let (res, rec) = check_latest_release_json_endpoint_with_keys(
            application,
            current_version,
            &endpoints.gitcode_api_latest_url,
            Some(endpoints),
            true,
            ch2_deadline.min(deadline),
            allow_test_loopback,
            allow_loopback_proxy_in_test,
            system_proxy_lookup,
            user_cancelled,
            trusted_keys,
        );
        if res.message_zh.contains(UPDATE_DOWNLOAD_CANCELLED_CODE)
            || user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire))
            || crate::app_update_trust::is_trust_chain_terminal_error(&res.message_zh)
        {
            return (res, None);
        }
        if should_accept_channel2_update_result(
            &res,
            rec.is_some(),
            current_host_os_tag(),
            std::env::consts::ARCH,
        ) {
            return (res, rec);
        }
    }

    // Channel 3: GitHub REST API (last-resort fallback only)
    if !endpoints.github_api_latest_url.trim().is_empty() && Instant::now() < deadline {
        return check_latest_release_json_endpoint_with_keys(
            application,
            current_version,
            &endpoints.github_api_latest_url,
            Some(endpoints),
            false,
            deadline,
            allow_test_loopback,
            allow_loopback_proxy_in_test,
            system_proxy_lookup,
            user_cancelled,
            trusted_keys,
        );
    }

    (
        make_offline("检查更新失败：暂时无法连接发布服务器，请检查网络或代理设置。".to_owned()),
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn check_latest_release_from_url_inner(
    application: &AgentApplication,
    current_version: &str,
    check_url: &str,
    deadline: Instant,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
    user_cancelled: Option<&Arc<AtomicBool>>,
) -> (AppUpdateCheckResult, Option<VerifiedReleaseRecord>) {
    let source_is_gitcode = infer_mirror_from_url(check_url) == "gitcode";
    check_latest_release_json_endpoint_inner(
        application,
        current_version,
        check_url,
        None,
        source_is_gitcode,
        deadline,
        allow_test_loopback,
        allow_loopback_proxy_in_test,
        system_proxy_lookup,
        user_cancelled,
    )
}

#[allow(clippy::too_many_arguments)]
fn check_latest_release_json_endpoint_inner(
    application: &AgentApplication,
    current_version: &str,
    check_url: &str,
    endpoints: Option<&ReleaseDiscoveryEndpoints>,
    source_is_gitcode: bool,
    deadline: Instant,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
    user_cancelled: Option<&Arc<AtomicBool>>,
) -> (AppUpdateCheckResult, Option<VerifiedReleaseRecord>) {
    check_latest_release_json_endpoint_with_keys(
        application,
        current_version,
        check_url,
        endpoints,
        source_is_gitcode,
        deadline,
        allow_test_loopback,
        allow_loopback_proxy_in_test,
        system_proxy_lookup,
        user_cancelled,
        crate::app_update_trust::TRUSTED_ED25519_KEYS,
    )
}

#[allow(clippy::too_many_arguments)]
fn check_latest_release_json_endpoint_with_keys(
    application: &AgentApplication,
    current_version: &str,
    check_url: &str,
    endpoints: Option<&ReleaseDiscoveryEndpoints>,
    source_is_gitcode: bool,
    deadline: Instant,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    system_proxy_lookup: &SystemProxyLookup,
    user_cancelled: Option<&Arc<AtomicBool>>,
    trusted_keys: &[crate::app_update_trust::TrustedUpdateKey],
) -> (AppUpdateCheckResult, Option<VerifiedReleaseRecord>) {
    let checked_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let make_offline = |msg: String| AppUpdateCheckResult {
        current_version: current_version.to_owned(),
        latest_version: None,
        has_update: false,
        release_url: None,
        github_release_url: Some(GITHUB_RELEASES_HTML_URL.to_owned()),
        gitcode_release_url: Some(GITCODE_RELEASES_HTML_URL.to_owned()),
        release_notes: None,
        published_at: None,
        installer_asset_name: None,
        installer_download_url: None,
        github_download_url: None,
        gitcode_download_url: None,
        installer_sha256: None,
        installer_size_bytes: None,
        install_strategy: default_install_strategy(),
        checked_at: checked_at.clone(),
        status: "offline_error".to_owned(),
        message_zh: msg,
    };

    let make_cancelled =
        || make_offline(format!("{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载"));

    if user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return (make_cancelled(), None);
    }

    let accept_header = if source_is_gitcode {
        Some("application/json")
    } else {
        Some("application/vnd.github+json")
    };

    let fetched = match fetch_metadata_bytes_with_proxy_fallback(
        application,
        check_url,
        UrlAllowlistKind::ReleaseCheck,
        UrlAllowlistKind::ReleaseCheck,
        accept_header,
        deadline,
        allow_test_loopback,
        allow_loopback_proxy_in_test,
        system_proxy_lookup,
        user_cancelled,
    ) {
        Ok(outcome) => outcome,
        Err(err)
            if err.message().contains(UPDATE_DOWNLOAD_CANCELLED_CODE)
                || user_cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) =>
        {
            return (make_cancelled(), None);
        }
        Err(err) if err.message().contains("UPDATE_CHECK_TIMEOUT") => {
            return (
                make_offline("检查更新失败：请求超时，请检查网络或代理设置。".to_owned()),
                None,
            );
        }
        Err(_) => {
            return (
                make_offline(
                    "检查更新失败：暂时无法连接发布服务器，请检查网络或代理设置。".to_owned(),
                ),
                None,
            );
        }
    };

    let raw_bytes = match fetched {
        MetadataFetchResult::NotFound => {
            return (
                AppUpdateCheckResult {
                    current_version: current_version.to_owned(),
                    latest_version: None,
                    has_update: false,
                    release_url: Some(GITHUB_RELEASES_HTML_URL.to_owned()),
                    github_release_url: Some(GITHUB_RELEASES_HTML_URL.to_owned()),
                    gitcode_release_url: Some(GITCODE_RELEASES_HTML_URL.to_owned()),
                    release_notes: None,
                    published_at: None,
                    installer_asset_name: None,
                    installer_download_url: None,
                    github_download_url: None,
                    gitcode_download_url: None,
                    installer_sha256: None,
                    installer_size_bytes: None,
                    install_strategy: default_install_strategy(),
                    checked_at,
                    status: "no_release".to_owned(),
                    message_zh: "当前已是最新测试版本，暂无更高正式版本发布。".to_owned(),
                },
                None,
            );
        }
        MetadataFetchResult::HttpError(code) => {
            return (
                make_offline(format!("检查更新失败（HTTP {}），请稍后再试。", code)),
                None,
            );
        }
        MetadataFetchResult::BadEncoding => {
            return (
                make_offline("检查更新失败：响应编码异常。".to_owned()),
                None,
            );
        }
        MetadataFetchResult::BadContentType => {
            return (
                make_offline("检查更新失败：返回内容类型异常。".to_owned()),
                None,
            );
        }
        MetadataFetchResult::Body(bytes) => bytes,
    };

    let payload: serde_json::Value = match serde_json::from_slice(&raw_bytes) {
        Ok(v) => v,
        Err(_) => {
            return (
                make_offline("检查更新失败：返回格式异常。".to_owned()),
                None,
            )
        }
    };

    let stable = parse_version(current_version).is_none_or(|v| v.prerelease.is_none());
    if payload["draft"] == true
        || (stable && (payload["prerelease"] == true || payload["release_status"] == "pre"))
    {
        return (make_offline("拒绝未正式发布的更新。".to_owned()), None);
    }
    let tag = payload
        .get("tag_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(latest_tag) = tag else {
        return (
            AppUpdateCheckResult {
                current_version: current_version.to_owned(),
                latest_version: None,
                has_update: false,
                release_url: Some(GITHUB_RELEASES_HTML_URL.to_owned()),
                github_release_url: Some(GITHUB_RELEASES_HTML_URL.to_owned()),
                gitcode_release_url: Some(GITCODE_RELEASES_HTML_URL.to_owned()),
                release_notes: None,
                published_at: None,
                installer_asset_name: None,
                installer_download_url: None,
                github_download_url: None,
                gitcode_download_url: None,
                installer_sha256: None,
                installer_size_bytes: None,
                install_strategy: default_install_strategy(),
                checked_at,
                status: "no_release".to_owned(),
                message_zh: "暂未检测到有效版本标签。".to_owned(),
            },
            None,
        );
    };

    let raw_html_url = payload.get("html_url").and_then(|v| v.as_str());
    let github_release_url = if source_is_gitcode {
        Some(format!("{GITHUB_RELEASES_TAG_PREFIX}{latest_tag}"))
    } else {
        Some(sanitize_release_html_url(raw_html_url))
    };
    let gitcode_release_url = if source_is_gitcode {
        Some(sanitize_gitcode_release_html_url(
            raw_html_url,
            Some(latest_tag),
        ))
    } else {
        Some(sanitize_gitcode_release_html_url(None, Some(latest_tag)))
    };
    let release_url = if source_is_gitcode {
        gitcode_release_url.clone()
    } else {
        github_release_url.clone()
    };

    let full_body = payload.get("body").and_then(|v| v.as_str());
    let release_notes = full_body.map(|s| s.chars().take(8000).collect::<String>());
    let mut published_at = payload
        .get("published_at")
        .and_then(|v| v.as_str())
        .or_else(|| payload.get("created_at").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let host_os = current_host_os_tag();
    let host_arch = std::env::consts::ARCH;
    let has_update = is_newer_version(current_version, latest_tag);

    let mut sha256_from_sums: Option<String> = None;
    let mut manifest_size_hint: Option<u64> = None;
    let mut signed_selected_asset: Option<SelectedInstallerAsset> = None;
    let mut manifest_conflict = source_is_gitcode
        && payload["assets"]
            .as_array()
            .is_some_and(|assets| assets.iter().any(|a| a["name"] == "latest-release.json"));

    let signed_manifest_url = find_asset_download_url_by_name(
        &payload,
        crate::app_update_trust::RELEASE_MANIFEST_FILENAME,
        allow_test_loopback,
    );
    let signed_sig_url = find_asset_download_url_by_name(
        &payload,
        crate::app_update_trust::RELEASE_MANIFEST_SIG_FILENAME,
        allow_test_loopback,
    );
    let enforce_signed = signed_manifest_enforcement_enabled(trusted_keys);
    let use_signed_manifest_path = has_update && enforce_signed;
    let has_signed_manifest_assets = signed_manifest_url.is_some() || signed_sig_url.is_some();

    if use_signed_manifest_path && has_signed_manifest_assets {
        let (Some(m_url), Some(s_url)) = (signed_manifest_url, signed_sig_url) else {
            return (
                make_offline(format!(
                    "{}: Release lists only one of release-manifest.v1.json and .sig.",
                    crate::app_update_trust::ERR_UPDATE_SIGNATURE_INVALID
                )),
                None,
            );
        };
        let macos_mode = detect_macos_bundle_update_mode(None);
        match try_fetch_and_verify_signed_manifest_pair(
            application,
            &m_url,
            &s_url,
            deadline,
            allow_test_loopback,
            allow_loopback_proxy_in_test,
            system_proxy_lookup,
            user_cancelled,
        ) {
            Ok(Some((manifest_bytes, sig_text))) => {
                let target_hint_name =
                    if host_os == "macos" && macos_mode == MacosBundleUpdateMode::AtomicTarGz {
                        expected_macos_app_tar_asset_name(latest_tag, host_os, host_arch)
                    } else {
                        expected_official_asset_name(latest_tag, host_os, host_arch)
                    };
                let fallback_dl = target_hint_name.as_deref().and_then(|name| {
                    find_asset_download_url_by_name(&payload, name, allow_test_loopback)
                });
                match select_verified_manifest_asset(
                    &manifest_bytes,
                    &sig_text,
                    current_version,
                    latest_tag,
                    host_os,
                    host_arch,
                    macos_mode,
                    endpoints,
                    fallback_dl.as_deref(),
                    source_is_gitcode,
                    allow_test_loopback,
                    trusted_keys,
                ) {
                    Ok(Some((asset, pub_at))) => {
                        if published_at.is_none() {
                            published_at = pub_at;
                        }
                        signed_selected_asset = Some(asset);
                    }
                    Ok(None) => {}
                    Err(trust_err) => {
                        return (make_offline(trust_err.to_string()), None);
                    }
                }
            }
            Ok(None) => {
                return (
                    make_offline(format!(
                        "{}: Listed signed manifest files could not be retrieved.",
                        crate::app_update_trust::ERR_UPDATE_SIGNATURE_INVALID
                    )),
                    None,
                );
            }
            Err(fetch_err) => {
                return (make_offline(fetch_err.into_message()), None);
            }
        }
    } else if use_signed_manifest_path
        && !allow_unsigned_legacy_fallback(allow_test_loopback, trusted_keys)
    {
        return (
            make_offline(format!(
                "{}: Release is missing required Ed25519 signed manifest (release-manifest.v1.json + .sig).",
                crate::app_update_trust::ERR_UPDATE_SIGNATURE_INVALID
            )),
            None,
        );
    } else if has_update {
        // Legacy SHA256SUMS.txt + latest-release.json path (used while no active Ed25519 key is embedded).
        if let Some(expected_asset) = expected_official_asset_name(latest_tag, host_os, host_arch) {
            if let Some(sums_url) =
                find_asset_download_url_by_name(&payload, "SHA256SUMS.txt", allow_test_loopback)
            {
                if Instant::now() < deadline {
                    if let Ok(MetadataFetchResult::Body(sums_bytes)) =
                        fetch_metadata_bytes_with_proxy_fallback(
                            application,
                            &sums_url,
                            UrlAllowlistKind::ReleaseCheck,
                            UrlAllowlistKind::ReleaseMetadataRedirect,
                            None,
                            deadline,
                            allow_test_loopback,
                            allow_loopback_proxy_in_test,
                            system_proxy_lookup,
                            user_cancelled,
                        )
                    {
                        let sums_text = String::from_utf8_lossy(&sums_bytes);
                        sha256_from_sums = parse_sha256sums_for_asset(&sums_text, &expected_asset);
                    }
                }
            }
            if let Some(manifest_url) = find_asset_download_url_by_name(
                &payload,
                "latest-release.json",
                allow_test_loopback,
            ) {
                if Instant::now() < deadline {
                    if let Ok(MetadataFetchResult::Body(manifest_bytes)) =
                        fetch_metadata_bytes_with_proxy_fallback(
                            application,
                            &manifest_url,
                            UrlAllowlistKind::ReleaseCheck,
                            UrlAllowlistKind::ReleaseMetadataRedirect,
                            Some("application/json"),
                            deadline,
                            allow_test_loopback,
                            allow_loopback_proxy_in_test,
                            system_proxy_lookup,
                            user_cancelled,
                        )
                    {
                        if let Some(info) = parse_latest_release_manifest(
                            &manifest_bytes,
                            latest_tag,
                            &expected_asset,
                            host_os,
                            host_arch,
                        ) {
                            if source_is_gitcode {
                                manifest_conflict = info.sha256.is_none();
                            }
                            if let (Some(ref sums_sha), Some(ref manifest_sha)) =
                                (&sha256_from_sums, &info.sha256)
                            {
                                if sums_sha != manifest_sha {
                                    manifest_conflict = true;
                                }
                            }
                            if !manifest_conflict {
                                if published_at.is_none() {
                                    published_at = info.published_at;
                                }
                                manifest_size_hint = info.size_bytes;
                            }
                        }
                    }
                }
            }
        }
    }

    let mut selected_asset = if use_signed_manifest_path && has_signed_manifest_assets {
        signed_selected_asset
    } else if manifest_conflict || (source_is_gitcode && sha256_from_sums.is_none()) {
        None
    } else {
        select_installer_asset_for_platform(
            &payload,
            full_body,
            latest_tag,
            host_os,
            host_arch,
            allow_test_loopback,
            sha256_from_sums,
            source_is_gitcode,
        )
    };

    if let Some(ref mut asset) = selected_asset {
        if asset.size_bytes.is_none() {
            asset.size_bytes = manifest_size_hint;
        }
        if let Some(eps) = endpoints {
            if asset.gitcode_download_url.is_none() {
                asset.gitcode_download_url = build_official_mirror_download_url(
                    &eps.gitcode_download_base_url,
                    latest_tag,
                    &asset.asset_name,
                    allow_test_loopback,
                );
            }
            if asset.github_download_url.is_none() {
                asset.github_download_url = build_official_mirror_download_url(
                    &eps.github_download_base_url,
                    latest_tag,
                    &asset.asset_name,
                    allow_test_loopback,
                );
            }
        }
    }

    let verified_record = if has_update {
        selected_asset
            .as_ref()
            .filter(|a| a.sha256.is_some())
            .map(|asset| VerifiedReleaseRecord {
                tag_name: latest_tag.to_owned(),
                normalized_version: normalize_version_str(latest_tag),
                asset: asset.clone(),
                fetched_at: Instant::now(),
            })
    } else {
        None
    };

    let result = AppUpdateCheckResult {
        current_version: current_version.to_owned(),
        latest_version: Some(latest_tag.to_owned()),
        has_update,
        release_url,
        github_release_url,
        gitcode_release_url,
        release_notes,
        published_at,
        installer_asset_name: selected_asset.as_ref().map(|a| a.asset_name.clone()),
        installer_download_url: selected_asset.as_ref().map(|a| a.download_url.clone()),
        github_download_url: selected_asset
            .as_ref()
            .and_then(|a| a.github_download_url.clone()),
        gitcode_download_url: selected_asset
            .as_ref()
            .and_then(|a| a.gitcode_download_url.clone()),
        installer_sha256: selected_asset.as_ref().and_then(|a| a.sha256.clone()),
        installer_size_bytes: selected_asset.as_ref().and_then(|a| a.size_bytes),
        install_strategy: selected_asset
            .map(|a| a.install_strategy)
            .unwrap_or_else(default_install_strategy),
        checked_at,
        status: if has_update {
            "update_available".to_owned()
        } else {
            "up_to_date".to_owned()
        },
        message_zh: String::new(),
    };
    let mut result = result;
    result.message_zh = if has_update {
        update_available_message_zh(latest_tag, current_version, &result.install_strategy)
    } else {
        format!(
            "当前已是最新版本 v{}",
            current_version.trim_start_matches(['v', 'V'])
        )
    };
    (result, verified_record)
}

struct TempFileCleanupGuard(Option<PathBuf>);

impl TempFileCleanupGuard {
    fn unarmed() -> Self {
        Self(None)
    }

    fn arm(&mut self, path: PathBuf) {
        self.0 = Some(path);
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

fn remove_regular_file_if_present(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.file_type().is_symlink() && meta.file_type().is_file() {
            #[cfg(windows)]
            #[allow(clippy::permissions_set_readonly_false)]
            {
                let mut perms = meta.permissions();
                if perms.readonly() {
                    perms.set_readonly(false);
                    let _ = fs::set_permissions(path, perms);
                }
            }
            let _ = fs::remove_file(path);
        }
    }
}

impl Drop for TempFileCleanupGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            remove_regular_file_if_present(&p);
            if let Some(stage_dir) = p.parent() {
                if fs::remove_dir(stage_dir).is_ok() {
                    if let Some(updates_dir) = stage_dir.parent() {
                        let _ = fs::remove_dir(updates_dir);
                    }
                }
            }
        }
    }
}

fn ensure_not_symlink(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                Err(format!(
                    "UPDATE_SYMLINK_REJECTED: 禁止向符号链接路径写入安装包 ({})",
                    path.display()
                ))
            } else {
                Ok(())
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("读取路径属性失败: {err}")),
    }
}

fn is_recognized_pe_overlay(overlay_head: &[u8], full_overlay_len: u64) -> bool {
    if overlay_head.len() < 16 || full_overlay_len < overlay_head.len() as u64 {
        return false;
    }

    // Container formats with magic at offset 0 must not fall through to an embedded NSIS scan.
    if overlay_head.starts_with(b"MSCF") {
        if overlay_head.len() < 36 {
            return false;
        }
        let cb_cabinet = u32::from_le_bytes([
            overlay_head[8],
            overlay_head[9],
            overlay_head[10],
            overlay_head[11],
        ]) as u64;
        return cb_cabinet >= 36 && cb_cabinet <= full_overlay_len;
    }
    if overlay_head.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        if overlay_head.len() < 32 {
            return false;
        }
        let next_hdr_off = u64::from_le_bytes(overlay_head[12..20].try_into().unwrap_or([0; 8]));
        let next_hdr_sz = u64::from_le_bytes(overlay_head[20..28].try_into().unwrap_or([0; 8]));
        return next_hdr_sz > 0
            && 32u64
                .checked_add(next_hdr_off)
                .and_then(|v| v.checked_add(next_hdr_sz))
                .is_some_and(|end| end <= full_overlay_len);
    }

    let scan_len = overlay_head.len().min(64 * 1024);
    let head = &overlay_head[..scan_len];

    // NSIS FirstHeader: flags(4) + DEADBEEF(4) + "NullsoftInst"(12) + header_size(4) + archive_size(4)
    if head.len() >= 28 {
        for pos in 0..=(head.len() - 28) {
            if &head[pos + 4..pos + 20] == b"\xEF\xBE\xAD\xDENullsoftInst" {
                let hdr_size = u32::from_le_bytes([
                    head[pos + 20],
                    head[pos + 21],
                    head[pos + 22],
                    head[pos + 23],
                ]) as u64;
                let archive_size = u32::from_le_bytes([
                    head[pos + 24],
                    head[pos + 25],
                    head[pos + 26],
                    head[pos + 27],
                ]) as u64;
                let remaining = full_overlay_len.saturating_sub(pos as u64);
                if hdr_size >= 28 && archive_size >= hdr_size && archive_size <= remaining {
                    return true;
                }
            }
        }
    }

    false
}

fn is_valid_zip_pe_overlay(f: &mut File, overlay_start: u64, full_overlay_len: u64) -> bool {
    if full_overlay_len < 30 + 46 + 22 {
        return false;
    }
    if f.seek(SeekFrom::Start(overlay_start)).is_err() {
        return false;
    }
    let mut lfh = [0u8; 30];
    if f.read_exact(&mut lfh).is_err() || &lfh[0..4] != b"PK\x03\x04" {
        return false;
    }
    let fname_len = u16::from_le_bytes([lfh[26], lfh[27]]) as u64;
    let extra_len = u16::from_le_bytes([lfh[28], lfh[29]]) as u64;
    if fname_len == 0
        || 30u64
            .checked_add(fname_len)
            .and_then(|v| v.checked_add(extra_len))
            .is_none_or(|hdr_end| hdr_end > full_overlay_len - 22 - 46)
    {
        return false;
    }

    let tail_len = full_overlay_len.min(65_535 + 22);
    let tail_start = overlay_start + full_overlay_len - tail_len;
    if f.seek(SeekFrom::Start(tail_start)).is_err() {
        return false;
    }
    let mut tail = vec![0u8; tail_len as usize];
    if f.read_exact(&mut tail).is_err() || tail.len() < 22 {
        return false;
    }
    for pos in (0..=(tail.len() - 22)).rev() {
        if &tail[pos..pos + 4] != b"PK\x05\x06" {
            continue;
        }
        let comment_len = u16::from_le_bytes([tail[pos + 20], tail[pos + 21]]) as usize;
        if pos + 22 + comment_len != tail.len() {
            continue;
        }
        let disk_num = u16::from_le_bytes([tail[pos + 4], tail[pos + 5]]);
        let cd_disk = u16::from_le_bytes([tail[pos + 6], tail[pos + 7]]);
        let entries_disk = u16::from_le_bytes([tail[pos + 8], tail[pos + 9]]) as u64;
        let total_entries = u16::from_le_bytes([tail[pos + 10], tail[pos + 11]]) as u64;
        let cd_size = u32::from_le_bytes([
            tail[pos + 12],
            tail[pos + 13],
            tail[pos + 14],
            tail[pos + 15],
        ]) as u64;
        let cd_offset = u32::from_le_bytes([
            tail[pos + 16],
            tail[pos + 17],
            tail[pos + 18],
            tail[pos + 19],
        ]) as u64;
        let eocd_rel_off = (tail_start - overlay_start) + pos as u64;
        if disk_num != 0
            || cd_disk != 0
            || entries_disk != total_entries
            || total_entries == 0
            || total_entries == 0xFFFF
            || cd_size == 0xFFFF_FFFF
            || cd_offset == 0xFFFF_FFFF
            || !(46..=16 * 1024 * 1024).contains(&cd_size)
            || cd_offset
                .checked_add(cd_size)
                .is_none_or(|cd_end| cd_end > eocd_rel_off)
        {
            return false;
        }
        if f.seek(SeekFrom::Start(overlay_start + cd_offset)).is_err() {
            return false;
        }
        let mut cd_buf = vec![0u8; cd_size as usize];
        if f.read_exact(&mut cd_buf).is_err() {
            return false;
        }
        let mut cursor = 0usize;
        for _ in 0..total_entries {
            if cursor + 46 > cd_buf.len() || &cd_buf[cursor..cursor + 4] != b"PK\x01\x02" {
                return false;
            }
            let cd_flags = u16::from_le_bytes([cd_buf[cursor + 8], cd_buf[cursor + 9]]);
            let cd_crc = u32::from_le_bytes([
                cd_buf[cursor + 16],
                cd_buf[cursor + 17],
                cd_buf[cursor + 18],
                cd_buf[cursor + 19],
            ]);
            let cd_comp_size = u32::from_le_bytes([
                cd_buf[cursor + 20],
                cd_buf[cursor + 21],
                cd_buf[cursor + 22],
                cd_buf[cursor + 23],
            ]) as u64;
            let cd_uncomp_size = u32::from_le_bytes([
                cd_buf[cursor + 24],
                cd_buf[cursor + 25],
                cd_buf[cursor + 26],
                cd_buf[cursor + 27],
            ]) as u64;
            let name_len = u16::from_le_bytes([cd_buf[cursor + 28], cd_buf[cursor + 29]]) as usize;
            let extra_len = u16::from_le_bytes([cd_buf[cursor + 30], cd_buf[cursor + 31]]) as usize;
            let cmt_len = u16::from_le_bytes([cd_buf[cursor + 32], cd_buf[cursor + 33]]) as usize;
            let cd_disk_start = u16::from_le_bytes([cd_buf[cursor + 34], cd_buf[cursor + 35]]);
            let lfh_rel_off = u32::from_le_bytes([
                cd_buf[cursor + 42],
                cd_buf[cursor + 43],
                cd_buf[cursor + 44],
                cd_buf[cursor + 45],
            ]) as u64;
            if name_len == 0
                || cd_disk_start != 0
                || cd_comp_size == 0xFFFF_FFFF
                || cd_uncomp_size == 0xFFFF_FFFF
                || lfh_rel_off == 0xFFFF_FFFF
                || cursor + 46 + name_len + extra_len + cmt_len > cd_buf.len()
                || lfh_rel_off
                    .checked_add(30)
                    .is_none_or(|hdr_end| hdr_end > cd_offset)
            {
                return false;
            }
            if f.seek(SeekFrom::Start(overlay_start + lfh_rel_off))
                .is_err()
            {
                return false;
            }
            let mut rec_lfh = [0u8; 30];
            if f.read_exact(&mut rec_lfh).is_err() || &rec_lfh[0..4] != b"PK\x03\x04" {
                return false;
            }
            let lfh_flags = u16::from_le_bytes([rec_lfh[6], rec_lfh[7]]);
            let lfh_crc = u32::from_le_bytes([rec_lfh[14], rec_lfh[15], rec_lfh[16], rec_lfh[17]]);
            let lfh_comp_size =
                u32::from_le_bytes([rec_lfh[18], rec_lfh[19], rec_lfh[20], rec_lfh[21]]) as u64;
            let lfh_uncomp_size =
                u32::from_le_bytes([rec_lfh[22], rec_lfh[23], rec_lfh[24], rec_lfh[25]]) as u64;
            let lfh_name_len = u16::from_le_bytes([rec_lfh[26], rec_lfh[27]]) as usize;
            let lfh_extra_len = u16::from_le_bytes([rec_lfh[28], rec_lfh[29]]) as u64;
            let Some(data_end) = lfh_rel_off
                .checked_add(30)
                .and_then(|v| v.checked_add(lfh_name_len as u64))
                .and_then(|v| v.checked_add(lfh_extra_len))
                .and_then(|v| v.checked_add(cd_comp_size))
            else {
                return false;
            };
            if lfh_name_len != name_len
                || (lfh_flags & 0x0008) != (cd_flags & 0x0008)
                || data_end > cd_offset
            {
                return false;
            }
            if (cd_flags & 0x0008) == 0 {
                if lfh_comp_size != cd_comp_size
                    || lfh_uncomp_size != cd_uncomp_size
                    || lfh_crc != cd_crc
                {
                    return false;
                }
            } else {
                if lfh_comp_size != 0
                    || lfh_uncomp_size != 0
                    || lfh_crc != 0
                    || data_end.checked_add(12).is_none_or(|d| d > cd_offset)
                {
                    return false;
                }
                let avail_desc = (cd_offset - data_end).min(16) as usize;
                let mut dd = [0u8; 16];
                if f.seek(SeekFrom::Start(overlay_start + data_end)).is_err()
                    || f.read_exact(&mut dd[..avail_desc]).is_err()
                {
                    return false;
                }
                let matches_prefixed = avail_desc >= 16
                    && &dd[0..4] == b"PK\x07\x08"
                    && u32::from_le_bytes([dd[4], dd[5], dd[6], dd[7]]) == cd_crc
                    && u32::from_le_bytes([dd[8], dd[9], dd[10], dd[11]]) as u64 == cd_comp_size
                    && u32::from_le_bytes([dd[12], dd[13], dd[14], dd[15]]) as u64
                        == cd_uncomp_size;
                let matches_unprefixed = avail_desc >= 12
                    && u32::from_le_bytes([dd[0], dd[1], dd[2], dd[3]]) == cd_crc
                    && u32::from_le_bytes([dd[4], dd[5], dd[6], dd[7]]) as u64 == cd_comp_size
                    && u32::from_le_bytes([dd[8], dd[9], dd[10], dd[11]]) as u64 == cd_uncomp_size;
                if !matches_prefixed && !matches_unprefixed {
                    return false;
                }
            }
            cursor += 46 + name_len + extra_len + cmt_len;
        }
        return cursor == cd_buf.len();
    }
    false
}

fn validate_pe_structure(f: &mut File, file_len: u64) -> Result<(), String> {
    if file_len < 256 {
        return Err("INSTALLER_INVALID_EXE: .exe 安装包过小或已截断".to_owned());
    }
    f.seek(SeekFrom::Start(0))
        .map_err(|_| "INSTALLER_INVALID_EXE: 重置读取游标失败".to_owned())?;
    let mut dos_hdr = [0u8; 64];
    f.read_exact(&mut dos_hdr)
        .map_err(|_| "INSTALLER_INVALID_EXE: 无法读取 DOS 头".to_owned())?;
    if &dos_hdr[0..2] != b"MZ" {
        return Err("INSTALLER_INVALID_EXE: 缺少 MZ 文件头".to_owned());
    }
    let e_lfanew = u32::from_le_bytes([dos_hdr[60], dos_hdr[61], dos_hdr[62], dos_hdr[63]]) as u64;
    if e_lfanew < 64 || e_lfanew.checked_add(24).is_none_or(|end| end > file_len) {
        return Err("INSTALLER_INVALID_EXE: PE 头偏移越界或文件截断".to_owned());
    }
    f.seek(SeekFrom::Start(e_lfanew))
        .map_err(|_| "INSTALLER_INVALID_EXE: 定位 PE 头失败".to_owned())?;
    let mut pe_hdr = [0u8; 24];
    f.read_exact(&mut pe_hdr)
        .map_err(|_| "INSTALLER_INVALID_EXE: 读取 PE 头失败".to_owned())?;
    if &pe_hdr[0..4] != b"PE\0\0" {
        return Err("INSTALLER_INVALID_EXE: 缺少有效 PE 签名".to_owned());
    }
    let machine = u16::from_le_bytes([pe_hdr[4], pe_hdr[5]]);
    let num_sections = u16::from_le_bytes([pe_hdr[6], pe_hdr[7]]) as u64;
    let size_of_opt = u16::from_le_bytes([pe_hdr[20], pe_hdr[21]]) as u64;
    let characteristics = u16::from_le_bytes([pe_hdr[22], pe_hdr[23]]);
    if (characteristics & 0x0002) == 0 || (characteristics & 0x2000) != 0 {
        return Err("INSTALLER_INVALID_EXE: PE 特征标志非可执行安装包".to_owned());
    }
    if !matches!(machine, 0x8664 | 0xAA64 | 0x014C) || !(1..=96).contains(&num_sections) {
        return Err("INSTALLER_INVALID_EXE: PE 架构或节表计数异常".to_owned());
    }
    if !(96..=4096).contains(&size_of_opt) {
        return Err("INSTALLER_INVALID_EXE: PE OptionalHeader 长度异常".to_owned());
    }
    let opt_end = e_lfanew
        .checked_add(24)
        .and_then(|v| v.checked_add(size_of_opt))
        .ok_or_else(|| "INSTALLER_INVALID_EXE: OptionalHeader 偏移溢出".to_owned())?;
    let section_table_bytes = num_sections
        .checked_mul(40)
        .ok_or_else(|| "INSTALLER_INVALID_EXE: 节表大小溢出".to_owned())?;
    let tables_end = opt_end
        .checked_add(section_table_bytes)
        .ok_or_else(|| "INSTALLER_INVALID_EXE: 节表末尾偏移溢出".to_owned())?;
    if tables_end > file_len {
        return Err("INSTALLER_INVALID_EXE: OptionalHeader 或节表超出文件边界".to_owned());
    }

    let mut opt_buf = vec![0u8; size_of_opt as usize];
    f.read_exact(&mut opt_buf)
        .map_err(|_| "INSTALLER_INVALID_EXE: 读取 OptionalHeader 失败".to_owned())?;
    let opt_magic = u16::from_le_bytes([opt_buf[0], opt_buf[1]]);
    let (min_opt, num_rva_off, dirs_off) = match (machine, opt_magic) {
        (0x014C, 0x010B) => (96usize, 92usize, 96usize), // PE32 (x86 / NSIS installer)
        (0x8664 | 0xAA64, 0x020B) => (112usize, 108usize, 112usize), // PE32+ (x64 / ARM64)
        _ => {
            return Err("INSTALLER_INVALID_EXE: PE 架构与 OptionalHeader Magic 不匹配".to_owned());
        }
    };
    if (size_of_opt as usize) < min_opt {
        return Err("INSTALLER_INVALID_EXE: OptionalHeader 长度小于格式要求".to_owned());
    }
    let entry_rva = u32::from_le_bytes([opt_buf[16], opt_buf[17], opt_buf[18], opt_buf[19]]) as u64;
    let section_alignment =
        u32::from_le_bytes([opt_buf[32], opt_buf[33], opt_buf[34], opt_buf[35]]) as u64;
    let file_alignment =
        u32::from_le_bytes([opt_buf[36], opt_buf[37], opt_buf[38], opt_buf[39]]) as u64;
    let size_of_image =
        u32::from_le_bytes([opt_buf[56], opt_buf[57], opt_buf[58], opt_buf[59]]) as u64;
    let size_of_headers =
        u32::from_le_bytes([opt_buf[60], opt_buf[61], opt_buf[62], opt_buf[63]]) as u64;
    let subsystem = u16::from_le_bytes([opt_buf[68], opt_buf[69]]);
    let num_rva_sizes = u32::from_le_bytes([
        opt_buf[num_rva_off],
        opt_buf[num_rva_off + 1],
        opt_buf[num_rva_off + 2],
        opt_buf[num_rva_off + 3],
    ]) as usize;

    if file_alignment < 512
        || !file_alignment.is_power_of_two()
        || section_alignment < file_alignment
        || !section_alignment.is_power_of_two()
    {
        return Err("INSTALLER_INVALID_EXE: PE 对齐参数非法".to_owned());
    }
    if size_of_headers < tables_end || size_of_headers > file_len {
        return Err("INSTALLER_INVALID_EXE: SizeOfHeaders 越界或小于头表结尾".to_owned());
    }
    if size_of_image <= size_of_headers || entry_rva == 0 || entry_rva >= size_of_image {
        return Err("INSTALLER_INVALID_EXE: PE 映像大小或入口 RVA 非法".to_owned());
    }
    if !matches!(subsystem, 2 | 3) {
        return Err("INSTALLER_INVALID_EXE: PE Subsystem 非 Windows 安装程序子系统".to_owned());
    }
    let required_opt_len = dirs_off
        .checked_add(num_rva_sizes.saturating_mul(8))
        .ok_or_else(|| "INSTALLER_INVALID_EXE: PE 数据目录大小溢出".to_owned())?;
    if num_rva_sizes > 16 || (size_of_opt as usize) < required_opt_len {
        return Err("INSTALLER_INVALID_EXE: PE 数据目录计数或边界异常".to_owned());
    }

    let mut sec_buf = vec![0u8; section_table_bytes as usize];
    f.read_exact(&mut sec_buf)
        .map_err(|_| "INSTALLER_INVALID_EXE: 读取节表失败".to_owned())?;

    struct PeSecSpan {
        virt_addr: u64,
        virt_end: u64,
        chars: u32,
    }

    let mut sections = Vec::with_capacity(num_sections as usize);
    let mut has_nonempty_section = false;
    let mut max_raw_end = size_of_headers;

    for sec in sec_buf.as_chunks::<40>().0 {
        let virt_size = u32::from_le_bytes([sec[8], sec[9], sec[10], sec[11]]) as u64;
        let virt_addr = u32::from_le_bytes([sec[12], sec[13], sec[14], sec[15]]) as u64;
        let size_of_raw = u32::from_le_bytes([sec[16], sec[17], sec[18], sec[19]]) as u64;
        let ptr_to_raw = u32::from_le_bytes([sec[20], sec[21], sec[22], sec[23]]) as u64;
        let chars = u32::from_le_bytes([sec[36], sec[37], sec[38], sec[39]]);
        let span = virt_size.max(size_of_raw);
        let virt_end = virt_addr
            .checked_add(span)
            .ok_or_else(|| "INSTALLER_INVALID_EXE: PE 节虚拟地址溢出".to_owned())?;
        if virt_addr < size_of_headers || span == 0 || virt_end > size_of_image {
            return Err("INSTALLER_INVALID_EXE: PE 节虚拟地址或长度越界".to_owned());
        }
        if size_of_raw > 0 {
            has_nonempty_section = true;
            let raw_end = ptr_to_raw
                .checked_add(size_of_raw)
                .ok_or_else(|| "INSTALLER_INVALID_EXE: PE 节原始偏移溢出".to_owned())?;
            if ptr_to_raw < size_of_headers || raw_end > file_len {
                return Err("INSTALLER_INVALID_EXE: PE 节原始数据偏移或长度越界".to_owned());
            }
            if raw_end > max_raw_end {
                max_raw_end = raw_end;
            }
        }
        sections.push(PeSecSpan {
            virt_addr,
            virt_end,
            chars,
        });
    }
    if !has_nonempty_section {
        return Err("INSTALLER_INVALID_EXE: PE 文件缺少有效原始节数据".to_owned());
    }

    // AddressOfEntryPoint must land inside a real executable/code section
    const IMAGE_SCN_CNT_CODE: u32 = 0x0000_0020;
    const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
    if !sections.iter().any(|s| {
        entry_rva >= s.virt_addr
            && entry_rva < s.virt_end
            && (s.chars & (IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_CNT_CODE)) != 0
    }) {
        return Err("INSTALLER_INVALID_EXE: PE 入口点不在可执行代码节范围内".to_owned());
    }

    // Validate ALL DataDirectory entries (Security table uses file offsets; all others use RVAs inside sections/image)
    let mut cert_table: Option<(u64, u64)> = None;
    for dir_idx in 0..num_rva_sizes {
        let dir_off = dirs_off + dir_idx * 8;
        let dir_rva = u32::from_le_bytes([
            opt_buf[dir_off],
            opt_buf[dir_off + 1],
            opt_buf[dir_off + 2],
            opt_buf[dir_off + 3],
        ]) as u64;
        let dir_size = u32::from_le_bytes([
            opt_buf[dir_off + 4],
            opt_buf[dir_off + 5],
            opt_buf[dir_off + 6],
            opt_buf[dir_off + 7],
        ]) as u64;
        if dir_size == 0 && dir_rva == 0 {
            continue;
        }
        if dir_idx == 4 {
            if dir_size < 8
                || dir_rva < size_of_headers
                || dir_rva
                    .checked_add(dir_size)
                    .is_none_or(|end| end > file_len)
            {
                return Err("INSTALLER_INVALID_EXE: PE 数字签名表偏移或长度越界".to_owned());
            }
            cert_table = Some((dir_rva, dir_size));
        } else {
            if dir_size == 0 || dir_rva == 0 {
                return Err("INSTALLER_INVALID_EXE: PE 数据目录包含残缺 RVA/Size".to_owned());
            }
            let dir_end = dir_rva
                .checked_add(dir_size)
                .ok_or_else(|| "INSTALLER_INVALID_EXE: PE 数据目录 RVA 溢出".to_owned())?;
            if dir_end > size_of_image
                || !sections
                    .iter()
                    .any(|s| dir_rva >= s.virt_addr && dir_end <= s.virt_end)
            {
                return Err(format!(
                    "INSTALLER_INVALID_EXE: PE 数据目录[{dir_idx}] 超出映像或节虚拟边界"
                ));
            }
        }
    }

    if let Some((cert_off, cert_size)) = cert_table {
        let mut pos = 0u64;
        let mut cert_count = 0usize;
        while pos < cert_size {
            if cert_size - pos < 8 {
                return Err("INSTALLER_INVALID_EXE: PE WIN_CERTIFICATE 记录头截断".to_owned());
            }
            f.seek(SeekFrom::Start(cert_off + pos))
                .map_err(|_| "INSTALLER_INVALID_EXE: 定位 PE 数字签名记录失败".to_owned())?;
            let mut wh = [0u8; 8];
            f.read_exact(&mut wh)
                .map_err(|_| "INSTALLER_INVALID_EXE: 读取 PE 数字签名记录失败".to_owned())?;
            let dw_len = u32::from_le_bytes([wh[0], wh[1], wh[2], wh[3]]) as u64;
            let w_rev = u16::from_le_bytes([wh[4], wh[5]]);
            let w_type = u16::from_le_bytes([wh[6], wh[7]]);
            if dw_len < 8
                || pos.checked_add(dw_len).is_none_or(|end| end > cert_size)
                || !matches!(w_rev, 0x0100 | 0x0200)
                || !matches!(w_type, 1..=4)
            {
                return Err(
                    "INSTALLER_INVALID_EXE: PE WIN_CERTIFICATE 记录结构或边界非法".to_owned(),
                );
            }
            cert_count += 1;
            if cert_count > 64 {
                return Err("INSTALLER_INVALID_EXE: PE WIN_CERTIFICATE 记录数量异常".to_owned());
            }
            let aligned_len = (dw_len + 7) & !7;
            pos = pos.saturating_add(aligned_len);
        }
        if cert_count == 0 {
            return Err("INSTALLER_INVALID_EXE: PE 数字签名表未包含有效证书记录".to_owned());
        }
    }

    // Validate appended installer overlay (NSIS / CAB / 7z / ZIP / Inno) after section data
    let overlay_end = match cert_table {
        Some((cert_off, _)) if cert_off >= max_raw_end => cert_off,
        _ => file_len,
    };
    if overlay_end <= max_raw_end {
        return Err("INSTALLER_INVALID_EXE: .exe 安装包缺少安装载荷附加区 (overlay)".to_owned());
    }
    let full_overlay_len = overlay_end - max_raw_end;
    let overlay_head_len = full_overlay_len.min(64 * 1024) as usize;
    f.seek(SeekFrom::Start(max_raw_end))
        .map_err(|_| "INSTALLER_INVALID_EXE: 定位安装包附加区失败".to_owned())?;
    let mut overlay_head = vec![0u8; overlay_head_len];
    f.read_exact(&mut overlay_head)
        .map_err(|_| "INSTALLER_INVALID_EXE: 读取安装包附加区失败".to_owned())?;
    if overlay_head.starts_with(b"PK\x03\x04") {
        if !is_valid_zip_pe_overlay(f, max_raw_end, full_overlay_len) {
            return Err("INSTALLER_INVALID_EXE: .exe ZIP 附加区结构校验失败".to_owned());
        }
    } else if !is_recognized_pe_overlay(&overlay_head, full_overlay_len) {
        return Err("INSTALLER_INVALID_EXE: .exe 附加区非有效安装程序载荷结构".to_owned());
    }

    Ok(())
}

fn decode_msi_6bit_char(idx: u32) -> Option<char> {
    match idx {
        0..=9 => char::from_u32('0' as u32 + idx),
        10..=35 => char::from_u32('A' as u32 + (idx - 10)),
        36..=61 => char::from_u32('a' as u32 + (idx - 36)),
        62 => Some('.'),
        63 => Some('_'),
        _ => None,
    }
}

fn decode_msi_stream_name(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        let code = ch as u32;
        if (0x3800..0x4800).contains(&code) {
            let v = code - 0x3800;
            if let Some(c1) = decode_msi_6bit_char(v & 0x3F) {
                out.push(c1);
            }
            if let Some(c2) = decode_msi_6bit_char((v >> 6) & 0x3F) {
                out.push(c2);
            }
        } else if (0x4800..0x4840).contains(&code) {
            if let Some(c1) = decode_msi_6bit_char(code - 0x4800) {
                out.push(c1);
            }
        } else if code == 0x4840 {
            // Standard MSI table name prefix marker
        } else {
            out.push(ch);
        }
    }
    out
}

fn read_cfb_stream_bounded<R: Read + Seek>(
    comp: &mut cfb::CompoundFile<R>,
    path: &Path,
    declared_len: Option<u64>,
    max_len: u64,
    label: &str,
) -> Result<Vec<u8>, String> {
    let mut stream = comp
        .open_stream(path)
        .map_err(|_| format!("INSTALLER_INVALID_MSI: 打开 {label} 流失败"))?;
    let actual_len = stream.len();
    if let Some(decl) = declared_len {
        if decl != actual_len {
            return Err(format!(
                "INSTALLER_INVALID_MSI: {label} 流声明长度与实际不一致"
            ));
        }
    }
    if actual_len > max_len {
        return Err(format!(
            "INSTALLER_INVALID_MSI: {label} 流体积过大 ({actual_len})"
        ));
    }
    let mut buf = vec![0u8; actual_len as usize];
    stream
        .read_exact(&mut buf)
        .map_err(|_| format!("INSTALLER_INVALID_MSI: 读取 {label} 流失败或 FAT 链截断"))?;
    Ok(buf)
}

fn validate_msi_cfb_structure(f: &mut File, file_len: u64) -> Result<(), String> {
    if file_len < 1536 {
        return Err("INSTALLER_INVALID_MSI: .msi 安装包过小或已截断".to_owned());
    }
    f.seek(SeekFrom::Start(0))
        .map_err(|_| "INSTALLER_INVALID_MSI: 重置读取游标失败".to_owned())?;

    let mut comp = cfb::CompoundFile::open(f)
        .map_err(|_| "INSTALLER_INVALID_MSI: 非合法 OLE Compound 文件结构".to_owned())?;

    // Windows Installer database root storage CLSID: {000C1084-0000-0000-C000-000000000046}
    const MSI_DATABASE_CLSID: &str = "000c1084-0000-0000-c000-000000000046";
    let root_clsid = comp.root_entry().clsid().to_string();
    if !root_clsid.eq_ignore_ascii_case(MSI_DATABASE_CLSID) {
        return Err(
            "INSTALLER_INVALID_MSI: Root Entry CLSID 非 Windows Installer 数据库".to_owned(),
        );
    }

    // Validate OLE PropertySet stream (\x05SummaryInformation) with FMTID_SummaryInformation
    const FMTID_SUMMARY_INFO: [u8; 16] = [
        0xE0, 0x85, 0x9F, 0xF2, 0xF9, 0x4F, 0x68, 0x10, 0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3,
        0xD9,
    ];
    let summary_buf = read_cfb_stream_bounded(
        &mut comp,
        Path::new("/\u{0005}SummaryInformation"),
        None,
        256 * 1024,
        "SummaryInformation",
    )?;
    if summary_buf.len() < 48 {
        return Err("INSTALLER_INVALID_MSI: SummaryInformation 属性流过短或截断".to_owned());
    }
    let byte_order = u16::from_le_bytes([summary_buf[0], summary_buf[1]]);
    let prop_format = u16::from_le_bytes([summary_buf[2], summary_buf[3]]);
    let c_sections = u32::from_le_bytes(summary_buf[24..28].try_into().unwrap_or([0; 4]));
    if byte_order != 0xFFFE
        || prop_format > 1
        || c_sections == 0
        || summary_buf[28..44] != FMTID_SUMMARY_INFO
    {
        return Err("INSTALLER_INVALID_MSI: SummaryInformation 属性集头或 FMTID 非法".to_owned());
    }
    let sec_offset = u32::from_le_bytes(summary_buf[44..48].try_into().unwrap_or([0; 4])) as usize;
    if sec_offset < 48 || sec_offset + 8 > summary_buf.len() {
        return Err("INSTALLER_INVALID_MSI: SummaryInformation 节偏移越界".to_owned());
    }
    let cb_section = u32::from_le_bytes(
        summary_buf[sec_offset..sec_offset + 4]
            .try_into()
            .unwrap_or([0; 4]),
    ) as usize;
    let c_props = u32::from_le_bytes(
        summary_buf[sec_offset + 4..sec_offset + 8]
            .try_into()
            .unwrap_or([0; 4]),
    ) as usize;
    let prop_table_bytes = 8usize
        .checked_add(c_props.saturating_mul(8))
        .ok_or_else(|| "INSTALLER_INVALID_MSI: 属性目录溢出".to_owned())?;
    if cb_section < prop_table_bytes || sec_offset + cb_section > summary_buf.len() || c_props == 0
    {
        return Err("INSTALLER_INVALID_MSI: SummaryInformation 属性节边界异常".to_owned());
    }
    let mut valid_prop_count = 0usize;
    for p_idx in 0..c_props {
        let slot = sec_offset + 8 + p_idx * 8;
        let prop_off =
            u32::from_le_bytes(summary_buf[slot + 4..slot + 8].try_into().unwrap_or([0; 4]))
                as usize;
        if prop_off < prop_table_bytes || prop_off + 4 > cb_section {
            return Err("INSTALLER_INVALID_MSI: SummaryInformation 属性偏移越界".to_owned());
        }
        let vt_abs = sec_offset + prop_off;
        let vt = u32::from_le_bytes(summary_buf[vt_abs..vt_abs + 4].try_into().unwrap_or([0; 4]));
        if matches!(vt, 2 | 3 | 19 | 30 | 31 | 64) {
            if vt == 30 {
                if vt_abs + 8 > sec_offset + cb_section {
                    return Err(
                        "INSTALLER_INVALID_MSI: SummaryInformation 字符串属性截断".to_owned()
                    );
                }
                let slen = u32::from_le_bytes(
                    summary_buf[vt_abs + 4..vt_abs + 8]
                        .try_into()
                        .unwrap_or([0; 4]),
                ) as usize;
                if vt_abs + 8 + slen > sec_offset + cb_section {
                    return Err(
                        "INSTALLER_INVALID_MSI: SummaryInformation 字符串属性长度越界".to_owned(),
                    );
                }
            }
            valid_prop_count += 1;
        }
    }
    if valid_prop_count == 0 {
        return Err("INSTALLER_INVALID_MSI: SummaryInformation 未包含有效属性记录".to_owned());
    }

    // Require ALL FOUR core MSI database streams (_Tables, _Columns, _StringPool, _StringData)
    let mut tables_stream: Option<(PathBuf, u64)> = None;
    let mut columns_stream: Option<(PathBuf, u64)> = None;
    let mut pool_stream: Option<(PathBuf, u64)> = None;
    let mut strdata_stream: Option<(PathBuf, u64)> = None;
    let mut other_streams: Vec<(PathBuf, u64)> = Vec::new();

    for entry in comp.walk() {
        if !entry.is_stream() {
            continue;
        }
        match decode_msi_stream_name(entry.name()).as_str() {
            "_Tables" => tables_stream = Some((entry.path().to_path_buf(), entry.len())),
            "_Columns" => columns_stream = Some((entry.path().to_path_buf(), entry.len())),
            "_StringPool" => pool_stream = Some((entry.path().to_path_buf(), entry.len())),
            "_StringData" => strdata_stream = Some((entry.path().to_path_buf(), entry.len())),
            "\u{0005}SummaryInformation" => {}
            _ => other_streams.push((entry.path().to_path_buf(), entry.len())),
        }
    }

    let (tables_path, tables_len) = tables_stream
        .ok_or_else(|| "INSTALLER_INVALID_MSI: CFB 缺少核心 _Tables 表流".to_owned())?;
    let (columns_path, columns_len) = columns_stream
        .ok_or_else(|| "INSTALLER_INVALID_MSI: CFB 缺少核心 _Columns 表流".to_owned())?;
    let (pool_path, pool_len) = pool_stream
        .ok_or_else(|| "INSTALLER_INVALID_MSI: CFB 缺少核心 _StringPool 字符串池流".to_owned())?;
    let (strdata_path, strdata_len) = strdata_stream
        .ok_or_else(|| "INSTALLER_INVALID_MSI: CFB 缺少核心 _StringData 字符串数据流".to_owned())?;

    let tables_buf = read_cfb_stream_bounded(
        &mut comp,
        &tables_path,
        Some(tables_len),
        1024 * 1024,
        "_Tables",
    )?;
    let columns_buf = read_cfb_stream_bounded(
        &mut comp,
        &columns_path,
        Some(columns_len),
        2 * 1024 * 1024,
        "_Columns",
    )?;
    let pool_buf = read_cfb_stream_bounded(
        &mut comp,
        &pool_path,
        Some(pool_len),
        4 * 1024 * 1024,
        "_StringPool",
    )?;
    let strdata_buf = read_cfb_stream_bounded(
        &mut comp,
        &strdata_path,
        Some(strdata_len),
        16 * 1024 * 1024,
        "_StringData",
    )?;

    for (stream_path, decl_len) in other_streams {
        if decl_len > file_len {
            return Err("INSTALLER_INVALID_MSI: 附属 CFB 流声明长度超出文件边界".to_owned());
        }
        let mut s = comp
            .open_stream(&stream_path)
            .map_err(|_| "INSTALLER_INVALID_MSI: 打开附属 CFB 流失败".to_owned())?;
        if s.len() != decl_len {
            return Err("INSTALLER_INVALID_MSI: 附属 CFB 流实际长度与目录声明不符".to_owned());
        }
        let copied = std::io::copy(&mut s, &mut std::io::sink())
            .map_err(|_| "INSTALLER_INVALID_MSI: 读取附属 CFB 流失败或 FAT 链截断".to_owned())?;
        if copied != decl_len {
            return Err("INSTALLER_INVALID_MSI: 附属 CFB 流存在截断".to_owned());
        }
    }

    // Validate _StringPool header (2B codepage + 2B flags where bit 0x8000 => 3-byte string refs) + 4B records
    if pool_buf.len() < 8 || (pool_buf.len() % 4) != 0 {
        return Err("INSTALLER_INVALID_MSI: _StringPool 结构或长度非法".to_owned());
    }
    let header_flags = u16::from_le_bytes([pool_buf[2], pool_buf[3]]);
    let str_ref_width = if (header_flags & 0x8000) != 0 {
        3usize
    } else {
        2usize
    };
    let mut total_str_bytes = 0usize;
    let mut pool_entries = 0usize;
    let mut off = 4usize;
    while off + 4 <= pool_buf.len() {
        let s_len_16 = u16::from_le_bytes([pool_buf[off], pool_buf[off + 1]]) as usize;
        let refs = u16::from_le_bytes([pool_buf[off + 2], pool_buf[off + 3]]);
        if s_len_16 == 0 && refs == 0 {
            off += 4;
            pool_entries += 1;
            continue;
        }
        let s_len = if s_len_16 == 0 {
            // Extended MSI string (>64KB): lo=0, hi=refs; next 4 bytes hold full u32 byte length (occupies 2 slots).
            if off + 8 > pool_buf.len() {
                return Err("INSTALLER_INVALID_MSI: _StringPool 扩展字符串头截断".to_owned());
            }
            let ext_len =
                u32::from_le_bytes(pool_buf[off + 4..off + 8].try_into().unwrap_or([0; 4]))
                    as usize;
            if ext_len == 0 {
                return Err("INSTALLER_INVALID_MSI: _StringPool 扩展字符串长度为 0".to_owned());
            }
            off += 8;
            // Extended MSI strings occupy two 4-byte physical slots but consume ONE logical string ID.
            pool_entries += 1;
            ext_len
        } else {
            off += 4;
            pool_entries += 1;
            s_len_16
        };
        total_str_bytes = total_str_bytes
            .checked_add(s_len)
            .ok_or_else(|| "INSTALLER_INVALID_MSI: _StringPool 字符串总长度溢出".to_owned())?;
    }
    if total_str_bytes == 0 || total_str_bytes > strdata_buf.len() {
        return Err("INSTALLER_INVALID_MSI: _StringPool 与 _StringData 长度不匹配".to_owned());
    }

    let read_msi_ref = |buf: &[u8], pos: usize| -> usize {
        let b0 = buf[pos] as usize;
        let b1 = (buf[pos + 1] as usize) << 8;
        let b2 = if str_ref_width == 3 {
            (buf[pos + 2] as usize) << 16
        } else {
            0
        };
        b0 | b1 | b2
    };

    // Validate _Tables (string pool refs of width `str_ref_width`)
    if tables_buf.len() < str_ref_width || (tables_buf.len() % str_ref_width) != 0 {
        return Err("INSTALLER_INVALID_MSI: _Tables 表目录为空或结构非法".to_owned());
    }
    for tbl_idx_pos in (0..tables_buf.len()).step_by(str_ref_width) {
        let pool_idx = read_msi_ref(&tables_buf, tbl_idx_pos);
        if pool_idx == 0 || pool_idx > pool_entries {
            return Err("INSTALLER_INVALID_MSI: _Tables 包含越界的字符串池索引".to_owned());
        }
    }

    // Validate columnar _Columns stream: [Table col (N*w), Number col (N*2), Name col (N*w), Type col (N*2)]
    let row_stride = 2 * str_ref_width + 4;
    if columns_buf.len() < row_stride || (columns_buf.len() % row_stride) != 0 {
        return Err("INSTALLER_INVALID_MSI: _Columns 表列定义为空或结构非法".to_owned());
    }
    let nrows = columns_buf.len() / row_stride;
    let col0_off = 0usize;
    let col1_off = nrows * str_ref_width;
    let col2_off = col1_off + nrows * 2;
    for r in 0..nrows {
        let tbl_idx = read_msi_ref(&columns_buf, col0_off + r * str_ref_width);
        let col_num = u16::from_le_bytes([
            columns_buf[col1_off + r * 2],
            columns_buf[col1_off + r * 2 + 1],
        ]);
        let col_name_idx = read_msi_ref(&columns_buf, col2_off + r * str_ref_width);
        if tbl_idx == 0
            || tbl_idx > pool_entries
            || col_name_idx == 0
            || col_name_idx > pool_entries
            || (col_num & 0x7FFF) == 0
        {
            return Err("INSTALLER_INVALID_MSI: _Columns 列式表包含越界索引或非法列号".to_owned());
        }
    }

    Ok(())
}

fn validate_dmg_udif_structure(f: &mut File, file_len: u64) -> Result<(), String> {
    if file_len <= 512 {
        return Err("INSTALLER_INVALID_DMG: .dmg 镜像过小或已截断".to_owned());
    }
    let payload_limit = file_len - 512;
    f.seek(SeekFrom::Start(payload_limit))
        .map_err(|_| "INSTALLER_INVALID_DMG: 定位 koly 尾块失败".to_owned())?;
    let mut koly = [0u8; 512];
    f.read_exact(&mut koly)
        .map_err(|_| "INSTALLER_INVALID_DMG: 读取 koly 尾块失败".to_owned())?;
    if &koly[0..4] != b"koly" {
        return Err("INSTALLER_INVALID_DMG: 缺少有效 UDIF koly 尾块签名".to_owned());
    }
    let version = u32::from_be_bytes([koly[4], koly[5], koly[6], koly[7]]);
    let header_size = u32::from_be_bytes([koly[8], koly[9], koly[10], koly[11]]);
    let data_fork_offset = u64::from_be_bytes(koly[24..32].try_into().unwrap_or([0; 8]));
    let data_fork_len = u64::from_be_bytes(koly[32..40].try_into().unwrap_or([0; 8]));
    let xml_offset = u64::from_be_bytes(koly[216..224].try_into().unwrap_or([0; 8]));
    let xml_len = u64::from_be_bytes(koly[224..232].try_into().unwrap_or([0; 8]));
    let koly_sector_count = u64::from_be_bytes(koly[492..500].try_into().unwrap_or([0; 8]));

    if version != 4
        || header_size != 512
        || data_fork_len == 0
        || !(32..=4 * 1024 * 1024).contains(&xml_len)
        || data_fork_offset
            .checked_add(data_fork_len)
            .is_none_or(|end| end > payload_limit)
        || xml_offset < data_fork_offset.saturating_add(data_fork_len)
        || xml_offset
            .checked_add(xml_len)
            .is_none_or(|end| end > payload_limit)
    {
        return Err("INSTALLER_INVALID_DMG: UDIF koly 偏移或数据/XML 长度越界".to_owned());
    }

    f.seek(SeekFrom::Start(xml_offset))
        .map_err(|_| "INSTALLER_INVALID_DMG: 定位 UDIF XML 分区表失败".to_owned())?;
    let mut xml_buf = vec![0u8; xml_len as usize];
    f.read_exact(&mut xml_buf)
        .map_err(|_| "INSTALLER_INVALID_DMG: 读取 UDIF XML 分区表失败".to_owned())?;

    let root = plist::Value::from_reader_xml(std::io::Cursor::new(&xml_buf))
        .map_err(|_| "INSTALLER_INVALID_DMG: UDIF plist XML 解析失败".to_owned())?;
    let blkx_arr = root
        .as_dictionary()
        .and_then(|d| d.get("resource-fork"))
        .and_then(|v| v.as_dictionary())
        .and_then(|rf| rf.get("blkx"))
        .and_then(|b| b.as_array())
        .ok_or_else(|| {
            "INSTALLER_INVALID_DMG: UDIF plist 缺少 resource-fork/blkx 分区数组".to_owned()
        })?;
    if blkx_arr.is_empty() {
        return Err("INSTALLER_INVALID_DMG: UDIF blkx 分区数组为空".to_owned());
    }

    let mut validated_mish_blocks = 0usize;
    for entry in blkx_arr {
        let Some(entry_dict) = entry.as_dictionary() else {
            return Err("INSTALLER_INVALID_DMG: blkx 条目非有效字典".to_owned());
        };
        if let Some(mish_bytes) = entry_dict.get("Data").and_then(|v| v.as_data()) {
            if mish_bytes.len() < 204 || &mish_bytes[0..4] != b"mish" {
                return Err("INSTALLER_INVALID_DMG: blkx Data 缺少有效 mish 块头".to_owned());
            }
            let mish_version = u32::from_be_bytes(mish_bytes[4..8].try_into().unwrap_or([0; 4]));
            let mish_start_sector =
                u64::from_be_bytes(mish_bytes[8..16].try_into().unwrap_or([0; 8]));
            let mish_sector_count =
                u64::from_be_bytes(mish_bytes[16..24].try_into().unwrap_or([0; 8]));
            let mish_data_offset =
                u64::from_be_bytes(mish_bytes[24..32].try_into().unwrap_or([0; 8]));
            if mish_version != 1
                || mish_sector_count == 0
                || mish_data_offset > data_fork_len
                || (koly_sector_count > 0
                    && mish_start_sector
                        .checked_add(mish_sector_count)
                        .is_none_or(|end| end > koly_sector_count))
            {
                return Err(
                    "INSTALLER_INVALID_DMG: mish 头版本、扇区范围或 DataFork 基址偏移非法"
                        .to_owned(),
                );
            }
            let num_chunks = u32::from_be_bytes([
                mish_bytes[200],
                mish_bytes[201],
                mish_bytes[202],
                mish_bytes[203],
            ]) as usize;
            let expected_mish_len = 204usize
                .checked_add(num_chunks.saturating_mul(40))
                .ok_or_else(|| "INSTALLER_INVALID_DMG: mish 块计数溢出".to_owned())?;
            if num_chunks < 2 || mish_bytes.len() < expected_mish_len {
                return Err("INSTALLER_INVALID_DMG: mish 块条目数与数据长度不符".to_owned());
            }

            let mut next_sector = 0u64;
            let mut payload_chunks = 0usize;
            let mut terminator_seen = false;
            for chunk_rec in mish_bytes[204..expected_mish_len].as_chunks::<40>().0 {
                if terminator_seen {
                    return Err("INSTALLER_INVALID_DMG: mish 终止块后存在额外块记录".to_owned());
                }
                let entry_type = u32::from_be_bytes(chunk_rec[0..4].try_into().unwrap_or([0; 4]));
                let sector_num = u64::from_be_bytes(chunk_rec[8..16].try_into().unwrap_or([0; 8]));
                let sector_cnt = u64::from_be_bytes(chunk_rec[16..24].try_into().unwrap_or([0; 8]));
                let comp_offset =
                    u64::from_be_bytes(chunk_rec[24..32].try_into().unwrap_or([0; 8]));
                let comp_len = u64::from_be_bytes(chunk_rec[32..40].try_into().unwrap_or([0; 8]));

                if !matches!(
                    entry_type,
                    0x0000_0000
                        | 0x0000_0001
                        | 0x0000_0002
                        | 0x8000_0004
                        | 0x8000_0005
                        | 0x8000_0006
                        | 0x8000_0007
                        | 0x8000_0008
                        | 0x7FFF_FFFE
                        | 0xFFFF_FFFF
                ) {
                    return Err(format!(
                        "INSTALLER_INVALID_DMG: mish 包含未知压缩块类型 ({entry_type:#010x})"
                    ));
                }

                if entry_type == 0xFFFF_FFFF {
                    terminator_seen = true;
                    continue;
                }
                if entry_type == 0x7FFF_FFFE {
                    continue;
                }

                if sector_cnt == 0
                    || sector_num < next_sector
                    || sector_num
                        .checked_add(sector_cnt)
                        .is_none_or(|end| end > mish_sector_count)
                {
                    return Err("INSTALLER_INVALID_DMG: mish 扇区范围重迭、倒退或越界".to_owned());
                }
                next_sector = sector_num + sector_cnt;
                payload_chunks += 1;

                let requires_bytes = matches!(
                    entry_type,
                    0x0000_0001
                        | 0x8000_0004
                        | 0x8000_0005
                        | 0x8000_0006
                        | 0x8000_0007
                        | 0x8000_0008
                );
                if requires_bytes && comp_len == 0 {
                    return Err(
                        "INSTALLER_INVALID_DMG: mish 压缩或原始数据块缺少有效字节长度".to_owned(),
                    );
                }
                if entry_type == 0x0000_0001
                    && sector_cnt
                        .checked_mul(512)
                        .is_none_or(|expected_raw| comp_len != expected_raw)
                {
                    return Err(
                        "INSTALLER_INVALID_DMG: mish 原始数据块字节长度与扇区数不匹配".to_owned(),
                    );
                }

                if comp_len > 0 {
                    let in_fork_end = mish_data_offset
                        .checked_add(comp_offset)
                        .and_then(|v| v.checked_add(comp_len));
                    if in_fork_end.is_none_or(|end| end > data_fork_len)
                        || data_fork_offset
                            .checked_add(in_fork_end.unwrap_or(u64::MAX))
                            .is_none_or(|abs_end| abs_end > payload_limit)
                    {
                        return Err(
                            "INSTALLER_INVALID_DMG: mish 块基址与压缩偏移超出 DataFork 边界"
                                .to_owned(),
                        );
                    }
                }
            }
            if payload_chunks == 0 || !terminator_seen {
                return Err("INSTALLER_INVALID_DMG: mish 分区映射缺少有效数据块或终止块".to_owned());
            }
            validated_mish_blocks += 1;
        }
    }
    if validated_mish_blocks == 0 {
        return Err("INSTALLER_INVALID_DMG: blkx 缺少有效 mish 分区映射数据".to_owned());
    }
    Ok(())
}

fn validate_pkg_xar_structure(f: &mut File, file_len: u64) -> Result<(), String> {
    if file_len < 64 {
        return Err("INSTALLER_INVALID_PKG: .pkg 安装包过小或已截断".to_owned());
    }
    f.seek(SeekFrom::Start(0))
        .map_err(|_| "INSTALLER_INVALID_PKG: 重置读取游标失败".to_owned())?;
    let mut hdr = [0u8; 28];
    f.read_exact(&mut hdr)
        .map_err(|_| "INSTALLER_INVALID_PKG: 读取 XAR 头失败".to_owned())?;
    if &hdr[0..4] != b"xar!" {
        return Err("INSTALLER_INVALID_PKG: 缺少有效 xar! 文件头".to_owned());
    }
    let hdr_size = u16::from_be_bytes([hdr[4], hdr[5]]) as u64;
    let version = u16::from_be_bytes([hdr[6], hdr[7]]);
    let toc_compressed = u64::from_be_bytes(hdr[8..16].try_into().unwrap_or([0; 8]));
    let toc_uncompressed = u64::from_be_bytes(hdr[16..24].try_into().unwrap_or([0; 8]));
    let cksum_alg = u32::from_be_bytes(hdr[24..28].try_into().unwrap_or([0; 4]));
    let (expected_style, expected_cksum_len) = match cksum_alg {
        1 => ("sha1", 20u64),
        2 => {
            return Err("INSTALLER_INVALID_PKG: 拒绝不安全的 XAR MD5 校验算法".to_owned());
        }
        3 => ("sha256", 32u64),
        4 => ("sha512", 64u64),
        _ => {
            return Err("INSTALLER_INVALID_PKG: XAR 头校验算法标识无效".to_owned());
        }
    };
    let heap_start = hdr_size
        .checked_add(toc_compressed)
        .ok_or_else(|| "INSTALLER_INVALID_PKG: XAR 头/TOC 偏移溢出".to_owned())?;
    if !(28..=1024).contains(&hdr_size)
        || version != 1
        || !(8..=4 * 1024 * 1024).contains(&toc_compressed)
        || !(16..=16 * 1024 * 1024).contains(&toc_uncompressed)
        || heap_start > file_len
    {
        return Err("INSTALLER_INVALID_PKG: XAR 头参数或 TOC 长度越界".to_owned());
    }

    f.seek(SeekFrom::Start(hdr_size))
        .map_err(|_| "INSTALLER_INVALID_PKG: 定位 XAR TOC 失败".to_owned())?;
    let mut comp_buf = vec![0u8; toc_compressed as usize];
    f.read_exact(&mut comp_buf)
        .map_err(|_| "INSTALLER_INVALID_PKG: 读取 XAR TOC 失败".to_owned())?;
    let decoder = ZlibDecoder::new(std::io::Cursor::new(&comp_buf));
    let mut decompressed = Vec::new();
    decoder
        .take(toc_uncompressed + 1)
        .read_to_end(&mut decompressed)
        .map_err(|_| "INSTALLER_INVALID_PKG: XAR TOC Zlib 解压失败".to_owned())?;
    if decompressed.len() as u64 != toc_uncompressed {
        return Err("INSTALLER_INVALID_PKG: XAR TOC 解压长度与头声明不符".to_owned());
    }
    let toc_xml = std::str::from_utf8(&decompressed)
        .map_err(|_| "INSTALLER_INVALID_PKG: XAR TOC 非有效 UTF-8 XML".to_owned())?;

    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(toc_xml);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<String> = Vec::new();
    let mut root_xar_seen = false;
    let mut toc_seen = false;
    let mut valid_checksum_block = false;
    let mut cur_cksum_style: Option<String> = None;
    let mut cur_cksum_offset: Option<u64> = None;
    let mut cur_cksum_size: Option<u64> = None;

    let mut cur_file_name: Option<String> = None;
    let mut cur_file_type: Option<String> = None;
    let mut cur_file_has_data = false;
    let mut cur_data_offset: Option<u64> = None;
    let mut cur_data_length: Option<u64> = None;
    let mut cur_data_size: Option<u64> = None;
    let mut cksum_ranges: Vec<(u64, u64)> = Vec::new();
    let mut data_ranges: Vec<(u64, u64)> = Vec::new();
    let mut valid_installer_file_count = 0usize;
    let mut text_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                if stack.is_empty() {
                    if tag != "xar" {
                        return Err("INSTALLER_INVALID_PKG: XAR TOC 根节点非 <xar>".to_owned());
                    }
                    root_xar_seen = true;
                } else if stack.as_slice() == ["xar"] && tag == "toc" {
                    toc_seen = true;
                } else if stack.as_slice() == ["xar", "toc"] && tag == "checksum" {
                    let mut style = None;
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"style" {
                            if let Ok(s) = std::str::from_utf8(attr.value.as_ref()) {
                                style = Some(s.trim().to_ascii_lowercase());
                            }
                        }
                    }
                    cur_cksum_style = style;
                    cur_cksum_offset = None;
                    cur_cksum_size = None;
                } else if stack.len() >= 2
                    && stack[0] == "xar"
                    && stack[1] == "toc"
                    && tag == "file"
                {
                    cur_file_name = None;
                    cur_file_type = None;
                    cur_file_has_data = false;
                } else if stack.last().is_some_and(|p| p == "file") && tag == "data" {
                    cur_data_offset = None;
                    cur_data_length = None;
                    cur_data_size = None;
                }
                stack.push(tag);
                text_buf.clear();
            }
            Ok(Event::Empty(e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                if stack.as_slice() == ["xar", "toc"] && tag == "checksum" {
                    return Err(
                        "INSTALLER_INVALID_PKG: XAR <toc>/<checksum> 不可为空标签".to_owned()
                    );
                }
            }
            Ok(Event::Text(e)) => {
                text_buf.push_str(&String::from_utf8_lossy(e.as_ref()));
            }
            Ok(Event::End(e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let popped = stack.pop();
                if popped.as_deref() != Some(tag.as_str()) {
                    return Err("INSTALLER_INVALID_PKG: XAR TOC XML 标签不配对".to_owned());
                }
                if stack.as_slice() == ["xar", "toc", "checksum"] {
                    if tag == "offset" {
                        cur_cksum_offset = Some(text_buf.trim().parse::<u64>().map_err(|_| {
                            "INSTALLER_INVALID_PKG: XAR <checksum>/<offset> 非有效整数".to_owned()
                        })?);
                    } else if tag == "size" {
                        cur_cksum_size = Some(text_buf.trim().parse::<u64>().map_err(|_| {
                            "INSTALLER_INVALID_PKG: XAR <checksum>/<size> 非有效整数".to_owned()
                        })?);
                    }
                } else if stack.as_slice() == ["xar", "toc"] && tag == "checksum" {
                    let style = cur_cksum_style.as_deref().unwrap_or("");
                    let off = cur_cksum_offset.ok_or_else(|| {
                        "INSTALLER_INVALID_PKG: XAR <checksum> 缺少 <offset>".to_owned()
                    })?;
                    let sz = cur_cksum_size.ok_or_else(|| {
                        "INSTALLER_INVALID_PKG: XAR <checksum> 缺少 <size>".to_owned()
                    })?;
                    if style != expected_style || sz != expected_cksum_len {
                        return Err(
                            "INSTALLER_INVALID_PKG: XAR <checksum> 算法或摘要长度与头声明不符"
                                .to_owned(),
                        );
                    }
                    let abs_off = heap_start.checked_add(off).ok_or_else(|| {
                        "INSTALLER_INVALID_PKG: XAR <checksum> 偏移溢出".to_owned()
                    })?;
                    let cksum_end = off.checked_add(sz).ok_or_else(|| {
                        "INSTALLER_INVALID_PKG: XAR <checksum> 偏移溢出".to_owned()
                    })?;
                    if abs_off.checked_add(sz).is_none_or(|end| end > file_len) {
                        return Err(
                            "INSTALLER_INVALID_PKG: XAR <checksum> heap 范围越界".to_owned()
                        );
                    }
                    f.seek(SeekFrom::Start(abs_off))
                        .map_err(|_| "INSTALLER_INVALID_PKG: 定位 XAR TOC 摘要失败".to_owned())?;
                    let mut stored = vec![0u8; sz as usize];
                    f.read_exact(&mut stored)
                        .map_err(|_| "INSTALLER_INVALID_PKG: 读取 XAR TOC 摘要失败".to_owned())?;
                    let digest_matches = match cksum_alg {
                        1 => {
                            let computed = ring::digest::digest(
                                &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
                                &comp_buf,
                            );
                            stored.as_slice() == computed.as_ref()
                        }
                        3 => {
                            let computed = Sha256::digest(&comp_buf);
                            stored.as_slice() == computed.as_slice()
                        }
                        4 => {
                            let computed = ring::digest::digest(&ring::digest::SHA512, &comp_buf);
                            stored.as_slice() == computed.as_ref()
                        }
                        _ => false,
                    };
                    if !digest_matches {
                        return Err("INSTALLER_INVALID_PKG: XAR TOC 摘要校验失败".to_owned());
                    }
                    cksum_ranges.push((off, cksum_end));
                    valid_checksum_block = true;
                } else if stack.last().is_some_and(|p| p == "file") {
                    if tag == "name" {
                        let nm = text_buf.trim();
                        if !nm.is_empty() {
                            cur_file_name = Some(nm.to_owned());
                        }
                    } else if tag == "type" {
                        let tp = text_buf.trim().to_ascii_lowercase();
                        if !tp.is_empty() {
                            cur_file_type = Some(tp);
                        }
                    } else if tag == "data" {
                        let off = cur_data_offset.ok_or_else(|| {
                            "INSTALLER_INVALID_PKG: XAR <file>/<data> 缺少 <offset>".to_owned()
                        })?;
                        let len = cur_data_length.ok_or_else(|| {
                            "INSTALLER_INVALID_PKG: XAR <file>/<data> 缺少 <length>".to_owned()
                        })?;
                        let sz = cur_data_size.ok_or_else(|| {
                            "INSTALLER_INVALID_PKG: XAR <file>/<data> 缺少 <size>".to_owned()
                        })?;
                        if len == 0 || sz == 0 {
                            return Err(
                                "INSTALLER_INVALID_PKG: XAR <file>/<data> 长度或解压体积不能为 0"
                                    .to_owned(),
                            );
                        }
                        let data_end = off.checked_add(len).ok_or_else(|| {
                            "INSTALLER_INVALID_PKG: XAR <data> heap 偏移溢出".to_owned()
                        })?;
                        if heap_start
                            .checked_add(data_end)
                            .is_none_or(|end| end > file_len)
                        {
                            return Err(
                                "INSTALLER_INVALID_PKG: XAR <data> heap 偏移或长度超出文件边界"
                                    .to_owned(),
                            );
                        }
                        data_ranges.push((off, data_end));
                        cur_file_has_data = true;
                    }
                } else if stack.len() >= 2
                    && stack[stack.len() - 1] == "data"
                    && stack[stack.len() - 2] == "file"
                {
                    if tag == "offset" {
                        cur_data_offset = Some(text_buf.trim().parse::<u64>().map_err(|_| {
                            "INSTALLER_INVALID_PKG: XAR <data>/<offset> 非有效整数".to_owned()
                        })?);
                    } else if tag == "length" {
                        cur_data_length = Some(text_buf.trim().parse::<u64>().map_err(|_| {
                            "INSTALLER_INVALID_PKG: XAR <data>/<length> 非有效整数".to_owned()
                        })?);
                    } else if tag == "size" {
                        cur_data_size = Some(text_buf.trim().parse::<u64>().map_err(|_| {
                            "INSTALLER_INVALID_PKG: XAR <data>/<size> 非有效整数".to_owned()
                        })?);
                    }
                } else if stack.len() >= 2
                    && stack[0] == "xar"
                    && stack[1] == "toc"
                    && tag == "file"
                {
                    if cur_file_has_data {
                        let name = cur_file_name.as_deref().ok_or_else(|| {
                            "INSTALLER_INVALID_PKG: XAR 数据 <file> 缺少 <name>".to_owned()
                        })?;
                        if cur_file_type.as_deref() != Some("file") {
                            return Err(
                                "INSTALLER_INVALID_PKG: XAR 数据 <file> 缺少 <type>file</type>"
                                    .to_owned(),
                            );
                        }
                        let lower_name = name.to_ascii_lowercase();
                        if matches!(name, "Distribution" | "PackageInfo" | "Payload")
                            || lower_name.ends_with(".pkg")
                        {
                            valid_installer_file_count += 1;
                        }
                    }
                    cur_file_name = None;
                    cur_file_type = None;
                    cur_file_has_data = false;
                }
                text_buf.clear();
            }
            Ok(Event::Eof) => break,
            Err(_) => {
                return Err("INSTALLER_INVALID_PKG: XAR TOC XML 语法解析失败".to_owned());
            }
            _ => {}
        }
    }

    for &(c_off, c_end) in &cksum_ranges {
        for &(d_off, d_end) in &data_ranges {
            if d_off < c_end && c_off < d_end {
                return Err(
                    "INSTALLER_INVALID_PKG: XAR <file>/<data> 与 <checksum> 堆区域重叠".to_owned(),
                );
            }
        }
    }

    if !stack.is_empty()
        || !root_xar_seen
        || !toc_seen
        || !valid_checksum_block
        || valid_installer_file_count == 0
    {
        return Err(
            "INSTALLER_INVALID_PKG: XAR TOC 缺少合法校验摘要或 macOS .pkg 安装包条目".to_owned(),
        );
    }
    Ok(())
}

fn validate_installer_binary_structure(
    f: &mut File,
    file_len: u64,
    asset_name: &str,
) -> Result<(), String> {
    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".exe") {
        validate_pe_structure(f, file_len)
    } else if lower.ends_with(".msi") {
        validate_msi_cfb_structure(f, file_len)
    } else if lower.ends_with(".dmg") {
        validate_dmg_udif_structure(f, file_len)
    } else if lower.ends_with(".pkg") {
        validate_pkg_xar_structure(f, file_len)
    } else if lower.ends_with(".app.tar.gz") {
        if file_len < 18 {
            return Err("INSTALLER_CORRUPT_HEADER: macOS 更新归档文件过小".to_owned());
        }
        f.seek(SeekFrom::Start(0))
            .map_err(|e| format!("读取归档头部失败: {e}"))?;
        let mut magic = [0u8; 2];
        f.read_exact(&mut magic)
            .map_err(|e| format!("读取归档魔数失败: {e}"))?;
        if magic != [0x1f, 0x8b] {
            return Err("INSTALLER_CORRUPT_HEADER: 非有效 gzip (.app.tar.gz) 归档".to_owned());
        }
        Ok(())
    } else {
        Err("INSTALLER_UNSUPPORTED_EXTENSION: 不支持的安装包格式".to_owned())
    }
}

#[cfg(target_os = "macos")]
extern "C" {
    fn fchdir(fd: std::os::raw::c_int) -> std::os::raw::c_int;
}

#[cfg(target_os = "macos")]
fn ensure_private_macos_staging_parent(app_data_dir: &Path) -> Result<PathBuf, String> {
    ensure_not_symlink(app_data_dir)?;
    let root = app_data_dir.join("macos-update-staging");
    match fs::symlink_metadata(&root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(
                    "UPDATE_MACOS_SWAP_SPAWN_FAILED: 私有更新暂存根目录不是普通目录".to_owned(),
                );
            }
            #[cfg(unix)]
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("收紧私有更新暂存根目录权限失败: {e}"))?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(&root)
                .map_err(|e| format!("创建私有更新暂存根目录失败: {e}"))?;
        }
        Err(err) => {
            return Err(format!("检查私有更新暂存根目录失败: {err}"));
        }
    }
    Ok(root)
}

#[allow(clippy::too_many_arguments)]
fn spawn_os_installer(
    path: &Path,
    asset_name: &str,
    #[cfg(unix)] stage_dir_fd: &File,
    #[cfg(unix)] expected_stage_dev_ino: (u64, u64),
    #[cfg(target_os = "macos")] verified_archive_file: Option<&mut File>,
    #[cfg(target_os = "macos")] macos_staging_parent: Option<&Path>,
) -> Result<bool, String> {
    if std::env::var("EOSTAGE_DISABLE_INSTALLER_LAUNCH")
        .ok()
        .as_deref()
        == Some("1")
    {
        return Ok(false);
    }
    let lower = asset_name.to_ascii_lowercase();
    #[cfg(target_os = "macos")]
    {
        if lower.ends_with(".app.tar.gz") {
            let dir_meta = stage_dir_fd
                .metadata()
                .map_err(|e| format!("校验发布暂存目录句柄失败: {e}"))?;
            if !dir_meta.is_dir()
                || (dir_meta.dev(), dir_meta.ino()) != expected_stage_dev_ino
                || (dir_meta.permissions().mode() & 0o222) != 0
            {
                return Err(
                    "UPDATE_POST_PUBLISH_MISMATCH: 启动前暂存目录句柄节点或权限异常".to_owned(),
                );
            }
            let current_app =
                crate::macos_self_update::detect_current_app_bundle().ok_or_else(|| {
                    "UPDATE_MACOS_READONLY_BUNDLE: 当前未从 EOStage.app 运行，请改用 .dmg 安装包"
                        .to_owned()
                })?;
            let expected_version = asset_name
                .strip_prefix("EOStage_")
                .and_then(|rest| rest.split('_').next())
                .unwrap_or("");
            let staging_parent = macos_staging_parent.ok_or_else(|| {
                "UPDATE_MACOS_SWAP_SPAWN_FAILED: 缺少私有更新暂存根目录".to_owned()
            })?;
            let _ = crate::macos_self_update::cleanup_stale_staging_dirs_in_dir(
                staging_parent,
                crate::macos_self_update::STALE_ARTIFACT_MIN_AGE,
            );
            let archive_file = verified_archive_file.ok_or_else(|| {
                "UPDATE_POST_PUBLISH_MISMATCH: 缺少已校验的归档文件句柄".to_owned()
            })?;
            let _outcome = crate::macos_self_update::stage_and_launch_macos_self_update_from_file(
                archive_file,
                &current_app,
                expected_version,
                staging_parent,
            )
            .map_err(|e| e.to_string())?;
            return Ok(true);
        }
        if lower.ends_with(".dmg") || lower.ends_with(".pkg") {
            let dir_meta = stage_dir_fd
                .metadata()
                .map_err(|e| format!("校验发布暂存目录句柄失败: {e}"))?;
            if !dir_meta.is_dir()
                || (dir_meta.dev(), dir_meta.ino()) != expected_stage_dev_ino
                || (dir_meta.permissions().mode() & 0o222) != 0
            {
                return Err(
                    "UPDATE_POST_PUBLISH_MISMATCH: 启动前暂存目录句柄节点或权限异常".to_owned(),
                );
            }
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty() && !s.contains('/') && !s.contains('\\'))
                .ok_or_else(|| "UPDATE_POST_PUBLISH_MISMATCH: 发布文件名无效".to_owned())?;
            let raw_dir_fd = stage_dir_fd.as_raw_fd();
            let mut cmd = std::process::Command::new("/usr/bin/open");
            cmd.arg(format!("./{file_name}"));
            // Anchor child working directory to the verified 0o500 stage_dir fd so parent dir swaps cannot redirect lookup.
            unsafe {
                cmd.pre_exec(move || {
                    if fchdir(raw_dir_fd) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let status = cmd
                .status()
                .map_err(|e| format!("启动 macOS 安装程序失败: {e}"))?;
            if !status.success() {
                return Err(format!("macOS 安装程序启动返回异常状态: {status}"));
            }
            return Ok(true);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        if lower.ends_with(".msi") {
            spawn_windows_detached_with_retry(
                |flags| {
                    std::process::Command::new("msiexec.exe")
                        .arg("/i")
                        .arg(path)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .creation_flags(flags)
                        .spawn()
                        .map(|_| ())
                },
                std::thread::sleep,
            )?;
            return Ok(true);
        }
        if lower.ends_with(".exe") {
            spawn_windows_detached_with_retry(
                |flags| {
                    std::process::Command::new(path)
                        .args(windows_nsis_installer_update_args())
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .creation_flags(flags)
                        .spawn()
                        .map(|_| ())
                },
                std::thread::sleep,
            )?;
            return Ok(true);
        }
    }
    #[cfg(unix)]
    let _ = (stage_dir_fd, expected_stage_dev_ino);
    let _ = (path, lower);
    Ok(false)
}

/// Official Tauri v2 NSIS CLI flags for seamless in-app upgrades:
/// - `/P`: passive progress-only UI (skips welcome/reinstall/directory/finish wizard pages)
/// - `/UPDATE`: update mode (`PageLeaveReinstall` jumps directly to `reinst_done` in-place
///   without spawning a separate `uninstall.exe` wizard, and skips redundant WebView2 bootstrap)
/// - `/R`: relaunches the updated `EOStage.exe` automatically in `.onInstSuccess`
#[cfg(any(windows, test))]
fn windows_nsis_installer_update_args() -> &'static [&'static str] {
    &["/P", "/UPDATE", "/R"]
}

#[cfg(any(windows, test))]
const WIN_DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(any(windows, test))]
const WIN_CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(any(windows, test))]
const WIN_CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
#[cfg(any(windows, test))]
const WIN_ERROR_ACCESS_DENIED: i32 = 5;
#[cfg(any(windows, test))]
const WIN_ERROR_SHARING_VIOLATION: i32 = 32;
#[cfg(any(windows, test))]
const WIN_INSTALLER_SPAWN_RETRY_DELAYS_MS: [u64; 5] = [150, 300, 600, 1000, 1500];

#[cfg(any(windows, test))]
fn is_windows_transient_installer_lock_error(err: &std::io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(WIN_ERROR_SHARING_VIOLATION) | Some(WIN_ERROR_ACCESS_DENIED)
    ) || err.kind() == std::io::ErrorKind::PermissionDenied
}

#[cfg(any(windows, test))]
fn spawn_windows_detached_with<F>(mut spawn_with_flags: F) -> Result<(), std::io::Error>
where
    F: FnMut(u32) -> Result<(), std::io::Error>,
{
    let primary_flags =
        WIN_DETACHED_PROCESS | WIN_CREATE_NEW_PROCESS_GROUP | WIN_CREATE_BREAKAWAY_FROM_JOB;
    match spawn_with_flags(primary_flags) {
        Ok(()) => Ok(()),
        Err(err)
            if err.kind() == std::io::ErrorKind::PermissionDenied
                || err.raw_os_error() == Some(WIN_ERROR_ACCESS_DENIED) =>
        {
            spawn_with_flags(WIN_DETACHED_PROCESS | WIN_CREATE_NEW_PROCESS_GROUP)
        }
        Err(err) => Err(err),
    }
}

#[cfg(any(windows, test))]
fn spawn_windows_detached_with_retry<F, S>(
    mut spawn_with_flags: F,
    mut sleep_fn: S,
) -> Result<(), String>
where
    F: FnMut(u32) -> Result<(), std::io::Error>,
    S: FnMut(Duration),
{
    for delay_ms in WIN_INSTALLER_SPAWN_RETRY_DELAYS_MS.iter() {
        match spawn_windows_detached_with(&mut spawn_with_flags) {
            Ok(()) => return Ok(()),
            Err(err) => {
                if is_windows_transient_installer_lock_error(&err) {
                    sleep_fn(Duration::from_millis(*delay_ms));
                    continue;
                }
                return Err(format!("启动 Windows 安装程序失败: {err}"));
            }
        }
    }
    // Final attempt once every scheduled retry delay has been exhausted.
    match spawn_windows_detached_with(&mut spawn_with_flags) {
        Ok(()) => Ok(()),
        Err(err) => {
            if is_windows_transient_installer_lock_error(&err) {
                Err(format!(
                    "{UPDATE_INSTALLER_LOCKED_BY_AV_CODE}: 安装程序被安全软件或系统进程占用，重试 {} 次后仍无法启动 (os_error={:?})",
                    WIN_INSTALLER_SPAWN_RETRY_DELAYS_MS.len(),
                    err.raw_os_error()
                ))
            } else {
                Err(format!("启动 Windows 安装程序失败: {err}"))
            }
        }
    }
}

#[cfg(unix)]
struct UpdatesDirUnlockGuard(Option<PathBuf>);

#[cfg(unix)]
impl Drop for UpdatesDirUnlockGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            if let Ok(meta) = fs::symlink_metadata(&dir) {
                if !meta.file_type().is_symlink() && meta.is_dir() {
                    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
                }
            }
        }
    }
}

#[cfg(windows)]
struct WindowsReadonlyRestoreGuard(Option<PathBuf>);

#[cfg(windows)]
impl WindowsReadonlyRestoreGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

#[cfg(windows)]
impl Drop for WindowsReadonlyRestoreGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if !meta.file_type().is_symlink() && meta.file_type().is_file() {
                    let mut perms = meta.permissions();
                    perms.set_readonly(true);
                    let _ = fs::set_permissions(&path, perms);
                }
            }
        }
    }
}

#[cfg(windows)]
fn windows_file_identity(file: &File) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok != 0
        && (info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY)) == 0
    {
        let file_index = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
        Some((info.dwVolumeSerialNumber as u64, file_index))
    } else {
        None
    }
}

#[cfg(windows)]
fn windows_file_identity_at_path(path: &Path) -> Result<(u64, u64), String> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| format!("启动后打开安装包复核属性失败: {e}"))?;
    windows_file_identity(&file).ok_or_else(|| {
        "UPDATE_POST_PUBLISH_MISMATCH: 无法读取安装包 NTFS 文件标识或目标为重解析点".to_owned()
    })
}

fn verify_published_file_identity(
    final_path: &Path,
    expected_len: u64,
    expected_sha256: &str,
    #[cfg(unix)] expected_dev_ino: (u64, u64),
    #[cfg(windows)] expected_win_file_id: (u64, u64),
) -> Result<File, String> {
    #[cfg(unix)]
    {
        let stage_dir = final_path
            .parent()
            .ok_or_else(|| "UPDATE_POST_PUBLISH_MISMATCH: 缺少发布父目录".to_owned())?;
        let updates_dir = stage_dir
            .parent()
            .ok_or_else(|| "UPDATE_POST_PUBLISH_MISMATCH: 缺少更新根目录".to_owned())?;
        for (dir_label, dir_path) in [("发布暂存目录", stage_dir), ("更新根目录", updates_dir)]
        {
            let dmeta = fs::symlink_metadata(dir_path)
                .map_err(|e| format!("校验{dir_label}属性失败: {e}"))?;
            if dmeta.file_type().is_symlink() || !dmeta.is_dir() {
                return Err(format!(
                    "UPDATE_SYMLINK_REJECTED: {dir_label}非安全普通目录"
                ));
            }
            if (dmeta.permissions().mode() & 0o222) != 0 {
                return Err(format!(
                    "UPDATE_POST_PUBLISH_MISMATCH: {dir_label}未锁定只读权限 ({:o})",
                    dmeta.permissions().mode() & 0o777
                ));
            }
        }
    }

    let meta =
        fs::symlink_metadata(final_path).map_err(|e| format!("校验落盘安装包属性失败: {e}"))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err("UPDATE_SYMLINK_REJECTED: 落盘目标不是普通文件".to_owned());
    }
    if meta.len() != expected_len {
        return Err("UPDATE_POST_PUBLISH_MISMATCH: 落盘文件长度与已校验数据不一致".to_owned());
    }
    #[cfg(unix)]
    {
        if (meta.dev(), meta.ino()) != expected_dev_ino {
            return Err("UPDATE_POST_PUBLISH_MISMATCH: 落盘文件节点在重命名后发生变更".to_owned());
        }
        if (meta.permissions().mode() & 0o222) != 0 {
            return Err("UPDATE_POST_PUBLISH_MISMATCH: 落盘安装包未锁定只读权限".to_owned());
        }
    }
    #[cfg(windows)]
    if !meta.permissions().readonly() {
        return Err("UPDATE_POST_PUBLISH_MISMATCH: 落盘安装包未锁定只读权限".to_owned());
    }

    let mut open_opts = OpenOptions::new();
    open_opts.read(true);
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        // Share read-only access during SHA-256 verification so other processes cannot
        // write, rename, or delete the file while it is being hashed.
        open_opts.share_mode(FILE_SHARE_READ);
        open_opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut verified_file = open_opts
        .open(final_path)
        .map_err(|e| format!("打开已发布安装包校验失败: {e}"))?;
    let opened_meta = verified_file
        .metadata()
        .map_err(|e| format!("读取已打开安装包属性失败: {e}"))?;
    if opened_meta.len() != expected_len {
        return Err("UPDATE_POST_PUBLISH_MISMATCH: 打开的安装包长度与校验长度不一致".to_owned());
    }
    #[cfg(unix)]
    if (opened_meta.dev(), opened_meta.ino()) != expected_dev_ino {
        return Err(
            "UPDATE_POST_PUBLISH_MISMATCH: 打开的安装包 inode 与重命名目标不一致".to_owned(),
        );
    }
    #[cfg(windows)]
    if windows_file_identity(&verified_file) != Some(expected_win_file_id) {
        return Err(
            "UPDATE_POST_PUBLISH_MISMATCH: 打开的安装包 NTFS 文件标识与重命名目标不一致或为重解析点"
                .to_owned(),
        );
    }

    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = verified_file
            .read(&mut buf)
            .map_err(|e| format!("复核已发布安装包摘要失败: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let rehashed = format!("{:x}", hasher.finalize());
    if rehashed != expected_sha256 {
        return Err("UPDATE_POST_PUBLISH_MISMATCH: 落盘安装包 SHA-256 复核不通过".to_owned());
    }
    Ok(verified_file)
}

#[cfg(all(test, any(windows, target_os = "macos")))]
pub fn download_and_apply_app_update(
    application: &AgentApplication,
    app_data_dir: &Path,
    current_version: &str,
    request: &AppUpdateInstallRequest,
) -> Result<AppUpdateInstallResult, String> {
    download_and_apply_app_update_with_progress(
        application,
        app_data_dir,
        current_version,
        request,
        None,
    )
}

enum MetadataDiscoverySource<'a> {
    MultiChannel(&'a ReleaseDiscoveryEndpoints),
    #[cfg_attr(not(test), allow(dead_code))]
    SingleUrl(&'a str),
}

fn classify_mirror_switch_reason(err: &DirectFetchError) -> Option<&'static str> {
    let msg = err.message();
    if msg.contains(UPDATE_DOWNLOAD_CANCELLED_CODE)
        || msg.contains("UPDATE_INVALID_VERSION")
        || msg.contains("UPDATE_INVALID_ASSET")
        || msg.contains("UPDATE_METADATA_MISMATCH")
        || msg.contains("UPDATE_MISSING_SHA256")
        || msg.contains("UPDATE_SIZE_OVERFLOW")
        || msg.contains("INSTALLER_INVALID_")
        || msg.contains("UPDATE_URL_")
        || msg.contains("SSRF_")
        || msg.contains("SYMLINK")
        || msg.contains("创建更新目录失败")
        || msg.contains("解锁更新目录权限失败")
        || msg.contains("设置更新目录访问权限失败")
        || msg.contains("创建暂存目录失败")
        || msg.contains("解锁暂存目录权限失败")
        || msg.contains("设置暂存目录访问权限失败")
        || msg.contains("创建临时安装包失败")
        || msg.contains("创建独占临时更新文件失败")
        || msg.contains("写入临时安装包失败")
        || msg.contains("刷新临时安装包落盘失败")
        || msg.contains("锁定临时安装包只读权限失败")
        || msg.contains("读取临时安装包属性失败")
        || msg.contains("启动安装包流读取线程失败")
    {
        return None;
    }
    if msg.contains(UPDATE_DOWNLOAD_STALLED_CODE) {
        return Some("stalled");
    }
    if msg.contains(UPDATE_DNS_POISONED_OR_LOOPBACK_CODE) {
        return Some("dns_poisoned");
    }
    if msg.contains("UPDATE_SHA256_MISMATCH") {
        return Some("sha256_mismatch");
    }
    if msg.contains("UPDATE_DOWNLOAD_TIMEOUT") {
        return Some("timeout");
    }
    if msg.contains("UPDATE_TRUNCATED_DOWNLOAD") {
        return Some("truncated");
    }
    if msg.contains("UPDATE_EMPTY_PAYLOAD") {
        return Some("empty_payload");
    }
    if msg.contains("UPDATE_UNEXPECTED_CONTENT_TYPE")
        || msg.contains("UPDATE_UNEXPECTED_CONTENT_ENCODING")
        || msg.contains("UPDATE_BAD_CONTENT_ENCODING")
        || msg.contains("UPDATE_STREAM_QUOTA_EXCEEDED")
        || msg.contains("UPDATE_SIZE_OUT_OF_RANGE")
    {
        return Some("invalid_response");
    }
    if msg.contains("UPDATE_DOWNLOAD_HTTP_ERROR") {
        if msg.contains("HTTP 403") {
            return Some("http_403");
        }
        if msg.contains("HTTP 404") {
            return Some("http_404");
        }
        if msg.contains("HTTP 429") {
            return Some("http_429");
        }
        if msg.contains("HTTP 5") {
            return Some("http_5xx");
        }
        return Some("http_error");
    }
    if err.is_retryable() {
        return Some("transport_error");
    }
    None
}

pub fn download_and_apply_app_update_with_progress(
    application: &AgentApplication,
    app_data_dir: &Path,
    current_version: &str,
    request: &AppUpdateInstallRequest,
    on_progress: Option<AppUpdateProgressCallback>,
) -> Result<AppUpdateInstallResult, String> {
    let attempt_id = normalize_attempt_id(request.attempt_id.as_deref())?
        .unwrap_or_else(|| format!("upd-{}", next_update_download_gen()));
    let cancel_token = Arc::new(AtomicBool::new(false));
    let _session_guard = ActiveDownloadSessionGuard::try_register(
        update_download_registry(),
        attempt_id.clone(),
        normalize_version_str(&request.version),
        Arc::clone(&cancel_token),
    )?;
    let endpoints = ReleaseDiscoveryEndpoints::official();
    download_and_apply_app_update_with_source_and_controls(
        application,
        app_data_dir,
        current_version,
        request,
        MetadataDiscoverySource::MultiChannel(&endpoints),
        &UPDATE_INSTALL_IN_FLIGHT,
        false,
        false,
        MAX_INSTALLER_BYTES,
        &SystemProxyLookup::OsAndEnv,
        INSTALLER_STREAM_STALL_TIMEOUT,
        Some(attempt_id),
        Some(cancel_token),
        on_progress,
    )
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[allow(clippy::too_many_arguments)]
fn download_and_apply_app_update_inner(
    application: &AgentApplication,
    app_data_dir: &Path,
    current_version: &str,
    request: &AppUpdateInstallRequest,
    metadata_url: &str,
    in_flight_flag: &AtomicBool,
    allow_test_loopback: bool,
    max_bytes: u64,
) -> Result<AppUpdateInstallResult, String> {
    download_and_apply_app_update_inner_with_controls(
        application,
        app_data_dir,
        current_version,
        request,
        metadata_url,
        in_flight_flag,
        allow_test_loopback,
        false,
        max_bytes,
        &SystemProxyLookup::OsAndEnv,
        INSTALLER_STREAM_STALL_TIMEOUT,
        None,
        None,
        None,
    )
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[allow(clippy::too_many_arguments)]
fn download_and_apply_app_update_inner_with_resolver(
    application: &AgentApplication,
    app_data_dir: &Path,
    current_version: &str,
    request: &AppUpdateInstallRequest,
    metadata_url: &str,
    in_flight_flag: &AtomicBool,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    max_bytes: u64,
    system_proxy_lookup: &SystemProxyLookup,
) -> Result<AppUpdateInstallResult, String> {
    download_and_apply_app_update_inner_with_controls(
        application,
        app_data_dir,
        current_version,
        request,
        metadata_url,
        in_flight_flag,
        allow_test_loopback,
        allow_loopback_proxy_in_test,
        max_bytes,
        system_proxy_lookup,
        INSTALLER_STREAM_STALL_TIMEOUT,
        None,
        None,
        None,
    )
}

fn build_install_outcome_meta(
    install_strategy: &str,
    launched: bool,
    asset_name: &str,
) -> (bool, String) {
    let should_exit =
        launched && matches!(install_strategy, "windows_installer" | "macos_app_tar_gz");
    let message_zh = if launched && install_strategy == "windows_installer" {
        format!("新版安装包校验通过并已启动安装程序，应用将自动退出以便完成更新：{asset_name}")
    } else if launched && install_strategy == "macos_app_tar_gz" {
        format!("新版应用归档校验通过，正在原地替换并自动重启：{asset_name}")
    } else if launched && install_strategy == "macos_installer" {
        "已打开安装包，请拖入「应用程序」替换并重新启动".to_owned()
    } else if launched {
        format!("新版安装包校验通过并已启动安装程序：{asset_name}")
    } else {
        format!("新版安装包已校验通过并保存至本地：{asset_name}")
    };
    (should_exit, message_zh)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn download_and_apply_app_update_inner_with_controls(
    application: &AgentApplication,
    app_data_dir: &Path,
    current_version: &str,
    request: &AppUpdateInstallRequest,
    metadata_url: &str,
    in_flight_flag: &AtomicBool,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    max_bytes: u64,
    system_proxy_lookup: &SystemProxyLookup,
    stall_timeout: Duration,
    attempt_id: Option<String>,
    user_cancelled: Option<Arc<AtomicBool>>,
    on_progress: Option<AppUpdateProgressCallback>,
) -> Result<AppUpdateInstallResult, String> {
    download_and_apply_app_update_with_source_and_controls(
        application,
        app_data_dir,
        current_version,
        request,
        MetadataDiscoverySource::SingleUrl(metadata_url),
        in_flight_flag,
        allow_test_loopback,
        allow_loopback_proxy_in_test,
        max_bytes,
        system_proxy_lookup,
        stall_timeout,
        attempt_id,
        user_cancelled,
        on_progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn download_and_apply_app_update_with_source_and_controls(
    application: &AgentApplication,
    app_data_dir: &Path,
    current_version: &str,
    request: &AppUpdateInstallRequest,
    metadata_source: MetadataDiscoverySource<'_>,
    in_flight_flag: &AtomicBool,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    max_bytes: u64,
    system_proxy_lookup: &SystemProxyLookup,
    stall_timeout: Duration,
    attempt_id: Option<String>,
    user_cancelled: Option<Arc<AtomicBool>>,
    on_progress: Option<AppUpdateProgressCallback>,
) -> Result<AppUpdateInstallResult, String> {
    download_and_apply_app_update_with_source_and_controls_inner(
        application,
        app_data_dir,
        current_version,
        request,
        metadata_source,
        in_flight_flag,
        allow_test_loopback,
        allow_loopback_proxy_in_test,
        max_bytes,
        system_proxy_lookup,
        stall_timeout,
        INSTALLER_HEADER_TIMEOUT,
        attempt_id,
        user_cancelled,
        on_progress,
        true,
    )
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[allow(clippy::too_many_arguments)]
fn download_and_apply_app_update_with_source_controls_and_header_caps(
    application: &AgentApplication,
    app_data_dir: &Path,
    current_version: &str,
    request: &AppUpdateInstallRequest,
    metadata_source: MetadataDiscoverySource<'_>,
    in_flight_flag: &AtomicBool,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    max_bytes: u64,
    system_proxy_lookup: &SystemProxyLookup,
    stall_timeout: Duration,
    installer_header_timeout: Duration,
    attempt_id: Option<String>,
    user_cancelled: Option<Arc<AtomicBool>>,
    on_progress: Option<AppUpdateProgressCallback>,
) -> Result<AppUpdateInstallResult, String> {
    download_and_apply_app_update_with_source_and_controls_inner(
        application,
        app_data_dir,
        current_version,
        request,
        metadata_source,
        in_flight_flag,
        allow_test_loopback,
        allow_loopback_proxy_in_test,
        max_bytes,
        system_proxy_lookup,
        stall_timeout,
        installer_header_timeout,
        attempt_id,
        user_cancelled,
        on_progress,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn download_and_apply_app_update_with_source_and_controls_inner(
    application: &AgentApplication,
    app_data_dir: &Path,
    current_version: &str,
    request: &AppUpdateInstallRequest,
    metadata_source: MetadataDiscoverySource<'_>,
    in_flight_flag: &AtomicBool,
    allow_test_loopback: bool,
    allow_loopback_proxy_in_test: bool,
    max_bytes: u64,
    system_proxy_lookup: &SystemProxyLookup,
    stall_timeout: Duration,
    installer_header_timeout: Duration,
    attempt_id: Option<String>,
    user_cancelled: Option<Arc<AtomicBool>>,
    on_progress: Option<AppUpdateProgressCallback>,
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))] allow_macos_dmg_fallback: bool,
) -> Result<AppUpdateInstallResult, String> {
    // Redline #1: Validate EVERY caller field strictly BEFORE touching filesystem or network.
    if parse_version(&request.version).is_none() {
        return Err("UPDATE_INVALID_VERSION: 目标版本号格式无效".to_owned());
    }
    let requested_version = normalize_version_str(&request.version);
    if requested_version.is_empty() || requested_version.contains("..") {
        return Err("UPDATE_INVALID_VERSION: 目标版本号含非法字符".to_owned());
    }
    let version_token: String = requested_version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let requested_asset = match request.asset_name.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if !is_valid_strict_asset_name_for_current_os(trimmed) {
                return Err(
                    "UPDATE_INVALID_ASSET: 安装包文件名或后缀与当前操作系统不匹配".to_owned(),
                );
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };
    let requested_sha256 =
        match request.expected_sha256.as_deref() {
            Some(raw) => Some(parse_sha256_hex(raw).ok_or_else(|| {
                "UPDATE_MISSING_SHA256: 提供的 SHA-256 校验摘要格式无效".to_owned()
            })?),
            None => None,
        };

    // Single-flight guard: only one update download/install may execute at a time.
    let _flight_guard = InstallFlightGuard::acquire(in_flight_flag)?;
    let deadline = Instant::now() + INSTALLER_DOWNLOAD_TIMEOUT;
    let progress_cb = on_progress.as_ref();
    let progress_seq = Arc::new(AtomicU64::new(0));
    let user_cancel_ref = user_cancelled.as_ref();
    let attempt_id_ref = attempt_id.as_deref();

    check_user_cancelled(user_cancel_ref.map(Arc::as_ref))
        .map_err(DirectFetchError::into_message)?;
    // Emit connecting in the download stage once the verified mirror is known.
    // An earlier unlabelled event would clear the source badge during discovery.
    // Resolve backend-owned verified release metadata (ignore caller-controlled URLs/hashes).
    let cached = if !allow_test_loopback {
        verified_release_cache()
            .lock()
            .ok()
            .and_then(|guard| guard.record.clone())
            .filter(|rec| {
                rec.fetched_at.elapsed() <= VERIFIED_RELEASE_CACHE_TTL
                    && rec.normalized_version == requested_version
                    && is_newer_version(current_version, &rec.tag_name)
            })
    } else {
        None
    };

    let verified_record = match cached {
        Some(rec) => rec,
        None => {
            let seq = next_verified_release_cache_seq();
            let (check_res, maybe_rec) = match metadata_source {
                MetadataDiscoverySource::MultiChannel(endpoints) => {
                    check_latest_release_multi_channel(
                        application,
                        current_version,
                        endpoints,
                        deadline,
                        allow_test_loopback,
                        allow_loopback_proxy_in_test,
                        system_proxy_lookup,
                        user_cancel_ref,
                    )
                }
                MetadataDiscoverySource::SingleUrl(metadata_url) => {
                    check_latest_release_from_url_inner(
                        application,
                        current_version,
                        metadata_url,
                        deadline,
                        allow_test_loopback,
                        allow_loopback_proxy_in_test,
                        system_proxy_lookup,
                        user_cancel_ref,
                    )
                }
            };
            if check_res
                .message_zh
                .contains(UPDATE_DOWNLOAD_CANCELLED_CODE)
                || user_cancel_ref.is_some_and(|flag| flag.load(Ordering::Acquire))
            {
                return Err(format!("{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载"));
            }
            if !allow_test_loopback {
                update_verified_release_cache(
                    seq,
                    &check_res.status,
                    check_res.has_update,
                    maybe_rec.clone(),
                );
            }
            maybe_rec.ok_or_else(|| {
                if !check_res.has_update {
                    "UPDATE_NO_NEWER_RELEASE: 服务端未确认存在可安装的新版本".to_owned()
                } else if signed_manifest_enforcement_enabled(
                    crate::app_update_trust::TRUSTED_ED25519_KEYS,
                ) {
                    "UPDATE_MISSING_SHA256: 官方发布未提供已签名 SHA-256 校验摘要，请前往发布页手动下载".to_owned()
                } else {
                    "UPDATE_MISSING_SHA256: 官方发布未提供有效 SHA-256 校验摘要，请前往发布页手动下载".to_owned()
                }
            })?
        }
    };

    if verified_record.normalized_version != requested_version
        || !is_newer_version(current_version, &verified_record.tag_name)
    {
        return Err("UPDATE_METADATA_MISMATCH: 目标版本与官方最新发布元数据不一致".to_owned());
    }

    let asset_name = verified_record.asset.asset_name.clone();
    if let Some(caller_asset) = requested_asset.as_deref() {
        if caller_asset != asset_name {
            return Err("UPDATE_METADATA_MISMATCH: 请求安装包名称与官方发布清单不一致".to_owned());
        }
    }
    let expected_sha256 =
        verified_record.asset.sha256.clone().ok_or_else(|| {
            "UPDATE_MISSING_SHA256: 官方发布未提供 64 位 SHA-256 校验摘要".to_owned()
        })?;
    if let Some(caller_sha) = requested_sha256.as_deref() {
        if caller_sha != expected_sha256 {
            return Err("UPDATE_METADATA_MISMATCH: 请求校验摘要与官方发布清单不一致".to_owned());
        }
    }

    // Ordered dual-source mirror candidates: GitCode domestic mirror FIRST, then GitHub fallback.
    let mut mirror_candidates: Vec<(&'static str, ParsedValidatedUrl)> = Vec::new();
    if let Some(ref gc_raw) = verified_record.asset.gitcode_download_url {
        if let Ok(v) = validate_url_against_allowlist(
            gc_raw,
            UrlAllowlistKind::InstallerInitial,
            allow_test_loopback,
        ) {
            mirror_candidates.push(("gitcode", v));
        }
    }
    if let Some(ref gh_raw) = verified_record.asset.github_download_url {
        if let Ok(v) = validate_url_against_allowlist(
            gh_raw,
            UrlAllowlistKind::InstallerInitial,
            allow_test_loopback,
        ) {
            if !mirror_candidates
                .iter()
                .any(|(_, existing)| existing.canonical_url == v.canonical_url)
            {
                mirror_candidates.push(("github", v));
            }
        }
    }
    if mirror_candidates.is_empty() {
        let primary = validate_url_against_allowlist(
            &verified_record.asset.download_url,
            UrlAllowlistKind::InstallerInitial,
            allow_test_loopback,
        )?;
        let mirror_name = infer_mirror_from_url(&primary.canonical_url);
        mirror_candidates.push((mirror_name, primary));
    }

    ensure_not_symlink(app_data_dir)?;
    let updates_dir = app_data_dir.join("updates");
    ensure_not_symlink(&updates_dir)?;
    let digest_prefix = &expected_sha256[..16];
    let stage_dir = updates_dir.join(format!("stage-{version_token}-{digest_prefix}"));
    ensure_not_symlink(&stage_dir)?;
    let final_path = stage_dir.join(format!("{version_token}-{digest_prefix}-{asset_name}"));
    ensure_not_symlink(&final_path)?;

    struct StagedDownload {
        temp_path: PathBuf,
        // Drop order matters (especially on Windows): close handle first, unlink .part second,
        // then clear active & notify Condvar last.
        #[cfg(unix)]
        temp_file: File,
        cleanup: TempFileCleanupGuard,
        _lifecycle_guard: TempFileLifecycleGuard,
        #[cfg(unix)]
        pre_dev_ino: (u64, u64),
        #[cfg(windows)]
        pre_win_file_id: (u64, u64),
        written: u64,
        actual_sha256: String,
    }

    // Wrap the entire blocking HTTP transfer + validation under a hard wall-clock deadline (Major 1).
    let proxy_mode = application
        .0
        .get_network_settings()
        .map(|s| s.proxy_mode())
        .unwrap_or(NetworkProxyMode::Auto);

    let expected_size_hint = verified_record.asset.size_bytes;
    let total_mirrors = mirror_candidates.len();
    let mut staged_opt: Option<StagedDownload> = None;
    let mut active_mirror_name: &'static str = mirror_candidates[0].0;
    let mut last_download_err: Option<DirectFetchError> = None;

    for (mirror_idx, (mirror_name, candidate_url)) in mirror_candidates.iter().enumerate() {
        check_user_cancelled(user_cancel_ref.map(Arc::as_ref))
            .map_err(DirectFetchError::into_message)?;
        let rem_total = remaining_budget(deadline, "UPDATE_DOWNLOAD_TIMEOUT")?;
        let has_next_mirror = mirror_idx + 1 < total_mirrors;
        let mirror_deadline = if has_next_mirror {
            // Reserve at least 45% of remaining budget for secondary mirror failover.
            let primary_budget =
                Duration::from_millis((rem_total.as_millis() as u64 * 55 / 100).max(500));
            (Instant::now() + primary_budget).min(deadline)
        } else {
            deadline
        };

        let download_proxy_fallback_attempted = Arc::new(AtomicBool::new(false));
        let run_download_stage =
            |force_system_proxy: bool| -> Result<StagedDownload, DirectFetchError> {
                check_user_cancelled(user_cancel_ref.map(Arc::as_ref))?;
                let dl_cancel = Arc::new(AtomicBool::new(false));
                let app_clone = AgentApplication(Arc::clone(&application.0));
                let url_owned = candidate_url.canonical_url.clone();
                let updates_dir_w = updates_dir.clone();
                let stage_dir_w = stage_dir.clone();
                let asset_name_w = asset_name.clone();
                let expected_sha_w = expected_sha256.clone();
                let lookup_clone = system_proxy_lookup.clone();
                let proxy_attempted_clone = Arc::clone(&download_proxy_fallback_attempted);
                let user_cancel_worker = user_cancel_ref.map(Arc::clone);
                let progress_worker = progress_cb.map(Arc::clone);
                let progress_seq_worker = Arc::clone(&progress_seq);
                let progress_version = requested_version.clone();
                let progress_attempt_id = attempt_id.clone();
                let mirror_label = *mirror_name;
                let temp_lifecycle = Arc::new(TempFileLifecycle::default());
                let temp_lifecycle_worker = Arc::clone(&temp_lifecycle);

                run_with_hard_deadline_cancellable(
                    mirror_deadline,
                    "UPDATE_DOWNLOAD_TIMEOUT",
                    &dl_cancel,
                    user_cancel_ref,
                    Some(&temp_lifecycle),
                    move |cancelled| {
                        let worker_uc = user_cancel_worker.as_deref();
                        let worker_cb = progress_worker.as_ref();
                        let worker_attempt_id = progress_attempt_id.as_deref();
                        check_user_cancelled(worker_uc)?;
                        emit_progress(
                            worker_cb,
                            &progress_seq_worker,
                            &progress_version,
                            worker_attempt_id,
                            "connecting",
                            Some(mirror_label),
                            0,
                            expected_size_hint,
                            None,
                            None,
                            None,
                        );
                        // Check upstream headers BEFORE creating updates_dir/stage_dir or temp file if rejected up front.
                        let (mut resp, _, _) =
                            fetch_with_validated_redirects_with_resolver_and_header_caps(
                                &app_clone,
                                &url_owned,
                                UrlAllowlistKind::InstallerInitial,
                                UrlAllowlistKind::InstallerRedirect,
                                None,
                                mirror_deadline,
                                "UPDATE_DOWNLOAD_TIMEOUT",
                                allow_test_loopback,
                                force_system_proxy,
                                allow_loopback_proxy_in_test,
                                &lookup_clone,
                                Some(proxy_attempted_clone.as_ref()),
                                DIRECT_METADATA_FALLBACK_CAP,
                                DIRECT_DOWNLOAD_FALLBACK_CAP,
                                METADATA_HEADER_TIMEOUT,
                                installer_header_timeout,
                                worker_uc,
                            )?;
                        check_user_cancelled(worker_uc)?;
                        if cancelled.load(Ordering::Acquire) {
                            return Err(DirectFetchError::RetryableTransport(
                                "UPDATE_DOWNLOAD_TIMEOUT: 下载安装包超时".to_owned(),
                            ));
                        }
                        if !resp.status().is_success() {
                            return Err(DirectFetchError::Terminal(format!(
                                "UPDATE_DOWNLOAD_HTTP_ERROR: 下载安装包失败（HTTP {}）",
                                resp.status().as_u16()
                            )));
                        }
                        reject_unexpected_encoding(&resp)?;
                        if let Some(ct_raw) = resp
                            .headers()
                            .get(CONTENT_TYPE)
                            .and_then(|v| v.to_str().ok())
                        {
                            let mime = ct_raw
                                .split(';')
                                .next()
                                .unwrap_or("")
                                .trim()
                                .to_ascii_lowercase();
                            if !mime.is_empty()
                                && !matches!(
                                    mime.as_str(),
                                    "application/octet-stream"
                                        | "binary/octet-stream"
                                        | "application/x-apple-diskimage"
                                        | "application/x-newton-compatible-pkg"
                                        | "application/vnd.apple.installer+xml"
                                        | "application/x-msdownload"
                                        | "application/x-msi"
                                        | "application/x-dosexec"
                                        | "application/vnd.microsoft.portable-executable"
                                        | "application/x-executable"
                                        | "application/x-msdos-program"
                                        | "application/zip"
                                        | "application/x-zip-compressed"
                                        | "application/gzip"
                                        | "application/x-gzip"
                                        | "application/x-tar"
                                        | "application/octet"
                                )
                            {
                                return Err(DirectFetchError::Terminal(format!(
                                    "UPDATE_UNEXPECTED_CONTENT_TYPE: 拒绝非二进制响应类型 ({mime})"
                                )));
                            }
                        }
                        let expected_len = resp
                            .headers()
                            .get(CONTENT_LENGTH)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.trim().parse::<u64>().ok());
                        if let Some(cl) = expected_len {
                            if cl == 0 || cl > max_bytes {
                                return Err(DirectFetchError::Terminal(format!(
                                    "UPDATE_SIZE_OUT_OF_RANGE: 安装包声明体积异常 ({cl} bytes)"
                                )));
                            }
                        }

                        if updates_dir_w.exists() {
                            ensure_not_symlink(&updates_dir_w)?;
                            #[cfg(unix)]
                            fs::set_permissions(&updates_dir_w, fs::Permissions::from_mode(0o700))
                                .map_err(|e| {
                                    DirectFetchError::Terminal(format!("解锁更新目录权限失败: {e}"))
                                })?;
                        }
                        fs::create_dir_all(&updates_dir_w).map_err(|e| {
                            DirectFetchError::Terminal(format!("创建更新目录失败: {e}"))
                        })?;
                        #[cfg(unix)]
                        fs::set_permissions(&updates_dir_w, fs::Permissions::from_mode(0o700))
                            .map_err(|e| {
                                DirectFetchError::Terminal(format!("设置更新目录访问权限失败: {e}"))
                            })?;
                        ensure_not_symlink(&updates_dir_w)?;

                        if stage_dir_w.exists() {
                            ensure_not_symlink(&stage_dir_w)?;
                            #[cfg(unix)]
                            fs::set_permissions(&stage_dir_w, fs::Permissions::from_mode(0o700))
                                .map_err(|e| {
                                    DirectFetchError::Terminal(format!("解锁暂存目录权限失败: {e}"))
                                })?;
                        }
                        fs::create_dir_all(&stage_dir_w).map_err(|e| {
                            DirectFetchError::Terminal(format!("创建暂存目录失败: {e}"))
                        })?;
                        #[cfg(unix)]
                        fs::set_permissions(&stage_dir_w, fs::Permissions::from_mode(0o700))
                            .map_err(|e| {
                                DirectFetchError::Terminal(format!("设置暂存目录访问权限失败: {e}"))
                            })?;
                        ensure_not_symlink(&stage_dir_w)?;

                        // Atomically register temp-file lifecycle BEFORE creating/opening any .part file
                        // so concurrent cancellation either aborts before creation or blocks on Condvar
                        // until handle close + unlink finish cleanly.
                        let lifecycle_guard = temp_lifecycle_worker.try_enter()?;
                        check_user_cancelled(worker_uc)?;
                        let unique_suffix = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_nanos())
                            .unwrap_or(0);
                        let temp_path = stage_dir_w.join(format!(
                            ".part-{}-{}-{asset_name_w}",
                            std::process::id(),
                            unique_suffix
                        ));
                        let mut cleanup = TempFileCleanupGuard::unarmed();
                        let mut temp_opts = OpenOptions::new();
                        temp_opts.read(true).write(true).create_new(true);
                        #[cfg(unix)]
                        temp_opts.mode(0o600);
                        let mut temp_file = temp_opts.open(&temp_path).map_err(|e| {
                            DirectFetchError::Terminal(format!("创建独占临时更新文件失败: {e}"))
                        })?;
                        // Arm unlink ONLY after exclusive create_new succeeds so AlreadyExists
                        // collisions never unlink a pre-existing file, while preserving
                        // close-handle -> unlink -> notify drop order.
                        cleanup.arm(temp_path.clone());

                        let mut hasher = Sha256::new();
                        let mut written: u64 = 0;
                        let progress_total = expected_len.or(expected_size_hint);
                        let download_started_at = Instant::now();
                        let mut speed_tracker = RollingSpeedTracker::new(download_started_at);
                        let mut last_bytes_at = Instant::now();
                        let mut last_emit_at = Instant::now();
                        emit_progress(
                            worker_cb,
                            &progress_seq_worker,
                            &progress_version,
                            worker_attempt_id,
                            "downloading",
                            Some(mirror_label),
                            0,
                            progress_total,
                            None,
                            None,
                            None,
                        );

                        // Stream chunks from a bounded reader thread so both per-chunk stall watchdog
                        // and cooperative user cancellation respond within ~100ms even on stalled sockets.
                        let (chunk_tx, chunk_rx) =
                            mpsc::sync_channel::<Result<Vec<u8>, std::io::Error>>(4);
                        let reader_stop = Arc::new(AtomicBool::new(false));
                        let reader_stop_bg = Arc::clone(&reader_stop);
                        let reader_cancel = Arc::clone(&cancelled);
                        let reader_user_cancel = user_cancel_worker.as_ref().map(Arc::clone);
                        std::thread::Builder::new()
                            .name("app-update-stream".to_owned())
                            .spawn(move || {
                                let mut buf = [0u8; 64 * 1024];
                                loop {
                                    if reader_stop_bg.load(Ordering::Acquire)
                                        || reader_cancel.load(Ordering::Acquire)
                                        || reader_user_cancel
                                            .as_ref()
                                            .is_some_and(|flag| flag.load(Ordering::Acquire))
                                    {
                                        break;
                                    }
                                    match resp.read(&mut buf) {
                                        Ok(0) => break,
                                        Ok(n) => {
                                            if chunk_tx.send(Ok(buf[..n].to_vec())).is_err() {
                                                break;
                                            }
                                        }
                                        Err(err) => {
                                            let _ = chunk_tx.send(Err(err));
                                            break;
                                        }
                                    }
                                }
                            })
                            .map_err(|e| {
                                DirectFetchError::Terminal(format!("启动安装包流读取线程失败: {e}"))
                            })?;

                        loop {
                            check_user_cancelled(worker_uc)?;
                            if cancelled.load(Ordering::Acquire) {
                                reader_stop.store(true, Ordering::SeqCst);
                                return Err(DirectFetchError::RetryableTransport(
                                    "UPDATE_DOWNLOAD_TIMEOUT: 下载安装包超时".to_owned(),
                                ));
                            }
                            let rem_deadline =
                                remaining_budget(mirror_deadline, "UPDATE_DOWNLOAD_TIMEOUT")?;
                            let stalled_elapsed = last_bytes_at.elapsed();
                            if stalled_elapsed >= stall_timeout {
                                reader_stop.store(true, Ordering::SeqCst);
                                return Err(DirectFetchError::RetryableTransport(format!(
                                    "{UPDATE_DOWNLOAD_STALLED_CODE}: 下载连接长时间无响应（超过 {} 秒未收到数据）",
                                    stall_timeout.as_secs().max(1)
                                )));
                            }
                            let wait_slice = stall_timeout
                                .saturating_sub(stalled_elapsed)
                                .min(rem_deadline)
                                .min(Duration::from_millis(100));
                            let bytes = match chunk_rx.recv_timeout(wait_slice) {
                                Ok(Ok(data)) => data,
                                Ok(Err(e)) => {
                                    reader_stop.store(true, Ordering::SeqCst);
                                    if worker_uc.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                                        return Err(DirectFetchError::Terminal(format!(
                                            "{UPDATE_DOWNLOAD_CANCELLED_CODE}: 已取消更新下载"
                                        )));
                                    }
                                    return Err(if is_io_timeout(&e) {
                                        if Instant::now() >= mirror_deadline {
                                            DirectFetchError::RetryableTransport(
                                                "UPDATE_DOWNLOAD_TIMEOUT: 下载安装包超时"
                                                    .to_owned(),
                                            )
                                        } else {
                                            DirectFetchError::RetryableTransport(format!(
                                                "{UPDATE_DOWNLOAD_STALLED_CODE}: 下载连接长时间无响应（超过 {} 秒未收到数据）",
                                                stall_timeout.as_secs().max(1)
                                            ))
                                        }
                                    } else if Instant::now() >= mirror_deadline {
                                        DirectFetchError::RetryableTransport(
                                            "UPDATE_DOWNLOAD_TIMEOUT: 下载安装包超时".to_owned(),
                                        )
                                    } else {
                                        DirectFetchError::RetryableTransport(format!(
                                            "读取安装包流失败: {e}"
                                        ))
                                    });
                                }
                                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            };
                            check_user_cancelled(worker_uc)?;
                            if cancelled.load(Ordering::Acquire) {
                                reader_stop.store(true, Ordering::SeqCst);
                                return Err(DirectFetchError::RetryableTransport(
                                    "UPDATE_DOWNLOAD_TIMEOUT: 下载安装包超时".to_owned(),
                                ));
                            }
                            remaining_budget(mirror_deadline, "UPDATE_DOWNLOAD_TIMEOUT")?;
                            if bytes.is_empty() {
                                break;
                            }
                            let n = bytes.len() as u64;
                            let now = Instant::now();
                            last_bytes_at = now;
                            written = written.checked_add(n).ok_or_else(|| {
                                reader_stop.store(true, Ordering::SeqCst);
                                DirectFetchError::Terminal(
                                    "UPDATE_SIZE_OVERFLOW: 安装包体积溢出".to_owned(),
                                )
                            })?;
                            if written > max_bytes {
                                reader_stop.store(true, Ordering::SeqCst);
                                return Err(DirectFetchError::Terminal(format!(
                                    "UPDATE_STREAM_QUOTA_EXCEEDED: 安装包超出流式上限 ({max_bytes} bytes)"
                                )));
                            }
                            temp_file.write_all(&bytes).map_err(|e| {
                                DirectFetchError::Terminal(format!("写入临时安装包失败: {e}"))
                            })?;
                            hasher.update(&bytes);
                            speed_tracker.record(now, written);
                            if last_emit_at.elapsed() >= PROGRESS_EMIT_MIN_INTERVAL {
                                let bps = speed_tracker.speed_bytes_per_sec(now, written);
                                emit_progress(
                                    worker_cb,
                                    &progress_seq_worker,
                                    &progress_version,
                                    worker_attempt_id,
                                    "downloading",
                                    Some(mirror_label),
                                    written,
                                    progress_total,
                                    bps,
                                    None,
                                    None,
                                );
                                last_emit_at = now;
                            }
                        }
                        let final_now = Instant::now();
                        let final_bps = speed_tracker
                            .speed_bytes_per_sec(final_now, written)
                            .or_else(|| {
                                let elapsed = download_started_at.elapsed().as_secs_f64();
                                if elapsed >= 0.05 && written > 0 {
                                    Some((written as f64 / elapsed).round() as u64)
                                } else {
                                    None
                                }
                            });
                        emit_progress(
                            worker_cb,
                            &progress_seq_worker,
                            &progress_version,
                            worker_attempt_id,
                            "downloading",
                            Some(mirror_label),
                            written,
                            progress_total.or(Some(written)),
                            final_bps,
                            None,
                            None,
                        );
                        temp_file.sync_all().map_err(|e| {
                            DirectFetchError::Terminal(format!("刷新临时安装包落盘失败: {e}"))
                        })?;

                        if written == 0 {
                            return Err(DirectFetchError::Terminal(
                                "UPDATE_EMPTY_PAYLOAD: 下载的安装包为空文件".to_owned(),
                            ));
                        }
                        if let Some(cl) = expected_len {
                            if written != cl {
                                return Err(DirectFetchError::Terminal(format!(
                                    "UPDATE_TRUNCATED_DOWNLOAD: 下载字节数 ({written}) 与 Content-Length ({cl}) 不一致"
                                )));
                            }
                        }

                        check_user_cancelled(worker_uc)?;
                        emit_progress(
                            worker_cb,
                            &progress_seq_worker,
                            &progress_version,
                            worker_attempt_id,
                            "verifying",
                            Some(mirror_label),
                            written,
                            progress_total.or(Some(written)),
                            None,
                            None,
                            None,
                        );

                        let actual_sha256 = format!("{:x}", hasher.finalize());
                        if actual_sha256 != expected_sha_w {
                            return Err(DirectFetchError::Terminal(format!(
                                "UPDATE_SHA256_MISMATCH: 安装包 SHA-256 校验失败（期望 {}，实际 {}）",
                                expected_sha_w, actual_sha256
                            )));
                        }

                        // Validate binary tables using the SAME open exclusive file handle before atomic rename.
                        validate_installer_binary_structure(
                            &mut temp_file,
                            written,
                            &asset_name_w,
                        )?;
                        #[cfg(unix)]
                        temp_file
                            .set_permissions(fs::Permissions::from_mode(0o400))
                            .map_err(|e| {
                                DirectFetchError::Terminal(format!(
                                    "锁定临时安装包只读权限失败: {e}"
                                ))
                            })?;
                        let pre_meta = temp_file.metadata().map_err(|e| {
                            DirectFetchError::Terminal(format!("读取临时安装包属性失败: {e}"))
                        })?;
                        #[cfg(unix)]
                        let pre_dev_ino = (pre_meta.dev(), pre_meta.ino());
                        #[cfg(windows)]
                        let pre_win_file_id = windows_file_identity(&temp_file).ok_or_else(|| {
                            DirectFetchError::Terminal(
                                "UPDATE_POST_PUBLISH_MISMATCH: 无法读取临时安装包 NTFS 文件标识或目标为重解析点"
                                    .to_owned(),
                            )
                        })?;
                        #[cfg(not(unix))]
                        {
                            let mut perms = pre_meta.permissions();
                            perms.set_readonly(true);
                            temp_file.set_permissions(perms).map_err(|e| {
                                DirectFetchError::Terminal(format!(
                                    "锁定临时安装包只读权限失败: {e}"
                                ))
                            })?;
                            // Windows requires closing the open handle before replacing an existing destination.
                            drop(temp_file);
                        }

                        check_user_cancelled(worker_uc)?;
                        if cancelled.load(Ordering::SeqCst) {
                            return Err(DirectFetchError::RetryableTransport(
                                "UPDATE_DOWNLOAD_TIMEOUT: 下载安装包超时".to_owned(),
                            ));
                        }
                        Ok(StagedDownload {
                            temp_path,
                            #[cfg(unix)]
                            temp_file,
                            cleanup,
                            _lifecycle_guard: lifecycle_guard,
                            #[cfg(unix)]
                            pre_dev_ino,
                            #[cfg(windows)]
                            pre_win_file_id,
                            written,
                            actual_sha256,
                        })
                    },
                )
            };

        let mirror_outcome = match run_download_stage(false) {
            Ok(staged) => Ok(staged),
            Err(err)
                if proxy_mode == NetworkProxyMode::Direct
                    && err.is_retryable()
                    && !user_cancel_ref.is_some_and(|flag| flag.load(Ordering::Acquire))
                    && Instant::now() < mirror_deadline
                    && !download_proxy_fallback_attempted.swap(true, Ordering::AcqRel)
                    && (!candidate_url.is_loopback || allow_loopback_proxy_in_test)
                    && system_proxy_lookup
                        .resolve(
                            &candidate_url.scheme,
                            &candidate_url.host,
                            candidate_url.port,
                        )
                        .ok()
                        .flatten()
                        .is_some() =>
            {
                run_download_stage(true)
            }
            Err(err) => Err(err),
        };

        match mirror_outcome {
            Ok(staged) => {
                active_mirror_name = *mirror_name;
                staged_opt = Some(staged);
                break;
            }
            Err(err) => {
                if has_next_mirror
                    && Instant::now() < deadline
                    && !user_cancel_ref.is_some_and(|flag| flag.load(Ordering::Acquire))
                {
                    if let Some(reason) = classify_mirror_switch_reason(&err) {
                        let next_mirror = mirror_candidates[mirror_idx + 1].0;
                        emit_progress(
                            progress_cb,
                            &progress_seq,
                            &requested_version,
                            attempt_id_ref,
                            "connecting",
                            Some(next_mirror),
                            0,
                            expected_size_hint,
                            Some(0),
                            Some(*mirror_name),
                            Some(reason),
                        );
                        last_download_err = Some(err);
                        continue;
                    }
                }
                return Err(err.into_message());
            }
        }
    }

    let mut staged = match staged_opt {
        Some(s) => s,
        None => {
            return Err(last_download_err
                .map(DirectFetchError::into_message)
                .unwrap_or_else(|| "UPDATE_DOWNLOAD_FAILED: 安装包下载失败".to_owned()));
        }
    };

    check_user_cancelled(user_cancel_ref.map(Arc::as_ref))
        .map_err(DirectFetchError::into_message)?;

    ensure_not_symlink(&updates_dir)?;
    ensure_not_symlink(&stage_dir)?;
    ensure_not_symlink(&final_path)?;

    #[cfg(windows)]
    let mut win_ro_restore = WindowsReadonlyRestoreGuard(None);
    #[cfg(windows)]
    #[allow(clippy::permissions_set_readonly_false)]
    if let Ok(existing_meta) = fs::symlink_metadata(&final_path) {
        if !existing_meta.file_type().is_symlink() && existing_meta.permissions().readonly() {
            let mut perms = existing_meta.permissions();
            perms.set_readonly(false);
            fs::set_permissions(&final_path, perms)
                .map_err(|e| format!("清理旧安装包只读属性失败: {e}"))?;
            win_ro_restore = WindowsReadonlyRestoreGuard(Some(final_path.clone()));
        }
    }

    // Keep `temp_file` open across rename on Unix so no external unlink/recreate can swap the inode.
    fs::rename(&staged.temp_path, &final_path).map_err(|e| format!("原子落盘安装包失败: {e}"))?;
    staged.cleanup.disarm();
    #[cfg(windows)]
    win_ro_restore.disarm();

    // Lock both stage_dir and updates_dir to read/execute only (0o500) during verification and OS launch handoff
    // on Unix so same-user writes/renames into the directory tree are blocked without re-permissioning.
    #[cfg(unix)]
    let _updates_unlock_guard = {
        ensure_not_symlink(&stage_dir)?;
        fs::set_permissions(&stage_dir, fs::Permissions::from_mode(0o500))
            .map_err(|e| format!("锁定暂存目录只读权限失败: {e}"))?;
        ensure_not_symlink(&updates_dir)?;
        fs::set_permissions(&updates_dir, fs::Permissions::from_mode(0o500))
            .map_err(|e| format!("锁定更新根目录只读权限失败: {e}"))?;
        UpdatesDirUnlockGuard(Some(updates_dir.clone()))
    };

    #[cfg(unix)]
    let (stage_dir_fd, stage_dev_ino) = {
        let dir_fd =
            File::open(&stage_dir).map_err(|e| format!("打开只读暂存目录句柄失败: {e}"))?;
        let fd_meta = dir_fd
            .metadata()
            .map_err(|e| format!("读取暂存目录句柄属性失败: {e}"))?;
        let path_meta = fs::symlink_metadata(&stage_dir)
            .map_err(|e| format!("校验暂存目录路径属性失败: {e}"))?;
        if path_meta.file_type().is_symlink()
            || !fd_meta.is_dir()
            || (fd_meta.dev(), fd_meta.ino()) != (path_meta.dev(), path_meta.ino())
            || (fd_meta.permissions().mode() & 0o222) != 0
        {
            return Err(
                "UPDATE_POST_PUBLISH_MISMATCH: 暂存目录在锁定期间发生替换或未锁定只读权限"
                    .to_owned(),
            );
        }
        (dir_fd, (fd_meta.dev(), fd_meta.ino()))
    };

    #[allow(unused_mut)]
    let mut locked_published = match verify_published_file_identity(
        &final_path,
        staged.written,
        &expected_sha256,
        #[cfg(unix)]
        staged.pre_dev_ino,
        #[cfg(windows)]
        staged.pre_win_file_id,
    ) {
        Ok(handle) => {
            #[cfg(unix)]
            drop(staged.temp_file);
            handle
        }
        Err(err) => {
            #[cfg(unix)]
            {
                drop(staged.temp_file);
                drop(stage_dir_fd);
                let _ = fs::set_permissions(&stage_dir, fs::Permissions::from_mode(0o700));
            }
            remove_regular_file_if_present(&final_path);
            return Err(err);
        }
    };

    let install_strategy = install_strategy_for_asset(current_host_os_tag(), &asset_name);
    let should_launch = request.launch_after_download.unwrap_or(true);
    let launched = if should_launch {
        check_user_cancelled(user_cancel_ref.map(Arc::as_ref))
            .map_err(DirectFetchError::into_message)?;
        emit_progress(
            progress_cb,
            &progress_seq,
            &requested_version,
            attempt_id_ref,
            "installing",
            Some(active_mirror_name),
            staged.written,
            Some(staged.written),
            None,
            None,
            None,
        );
        #[cfg(target_os = "macos")]
        let is_macos_tar = asset_name.to_ascii_lowercase().ends_with(".app.tar.gz");
        #[cfg(target_os = "macos")]
        let macos_staging_parent = if is_macos_tar {
            Some(ensure_private_macos_staging_parent(app_data_dir)?)
        } else {
            None
        };
        // Release the verified read handle before spawning non-tar OS installers so Windows
        // CreateProcessW / Defender AV scans never collide with an open file handle.
        // For macOS .app.tar.gz, pass the verified handle straight into the extractor to avoid TOCTOU.
        #[cfg(not(target_os = "macos"))]
        drop(locked_published);
        #[cfg(target_os = "macos")]
        let mut macos_archive_handle = if is_macos_tar {
            Some(locked_published)
        } else {
            drop(locked_published);
            None
        };
        let res = spawn_os_installer(
            &final_path,
            &asset_name,
            #[cfg(unix)]
            &stage_dir_fd,
            #[cfg(unix)]
            stage_dev_ino,
            #[cfg(target_os = "macos")]
            macos_archive_handle.as_mut(),
            #[cfg(target_os = "macos")]
            macos_staging_parent.as_deref(),
        );
        #[cfg(target_os = "macos")]
        if let Err(ref err_msg) = res {
            if err_msg.starts_with(crate::macos_self_update::ERR_MACOS_READONLY_BUNDLE)
                && is_macos_tar
            {
                clear_verified_release_cache();
                if allow_macos_dmg_fallback {
                    drop(macos_archive_handle);
                    drop(stage_dir_fd);
                    drop(_updates_unlock_guard);
                    drop(_flight_guard);
                    let _fallback_guard = ForceMacosDmgFallbackGuard::acquire();
                    let mut dmg_request = request.clone();
                    dmg_request.asset_name = None;
                    dmg_request.expected_sha256 = None;
                    return download_and_apply_app_update_with_source_and_controls_inner(
                        application,
                        app_data_dir,
                        current_version,
                        &dmg_request,
                        metadata_source,
                        in_flight_flag,
                        allow_test_loopback,
                        allow_loopback_proxy_in_test,
                        max_bytes,
                        system_proxy_lookup,
                        stall_timeout,
                        installer_header_timeout,
                        attempt_id,
                        user_cancelled,
                        on_progress,
                        false,
                    );
                }
            }
        }
        #[cfg(target_os = "macos")]
        drop(macos_archive_handle);
        #[cfg(unix)]
        if res.is_ok() {
            let post_dir_meta = stage_dir_fd
                .metadata()
                .map_err(|e| format!("启动后复核暂存目录句柄失败: {e}"))?;
            let post_stage_path_meta = fs::symlink_metadata(&stage_dir)
                .map_err(|e| format!("启动后复核暂存目录路径失败: {e}"))?;
            let post_meta = fs::symlink_metadata(&final_path)
                .map_err(|e| format!("启动后复核安装包属性失败: {e}"))?;
            if (post_dir_meta.dev(), post_dir_meta.ino()) != stage_dev_ino
                || (post_stage_path_meta.dev(), post_stage_path_meta.ino()) != stage_dev_ino
                || (post_meta.dev(), post_meta.ino()) != staged.pre_dev_ino
            {
                return Err("UPDATE_POST_PUBLISH_MISMATCH: 启动期间安装包路径发生替换".to_owned());
            }
        }
        #[cfg(windows)]
        if res.is_ok() {
            let post_meta = fs::symlink_metadata(&final_path)
                .map_err(|e| format!("启动后复核安装包属性失败: {e}"))?;
            if post_meta.file_type().is_symlink() || !post_meta.file_type().is_file() {
                return Err("UPDATE_SYMLINK_REJECTED: 启动期间安装包路径变为非普通文件".to_owned());
            }
            let post_win_id = windows_file_identity_at_path(&final_path)?;
            if post_win_id != staged.pre_win_file_id {
                return Err("UPDATE_POST_PUBLISH_MISMATCH: 启动期间安装包路径发生替换".to_owned());
            }
        }
        res?
    } else {
        drop(locked_published);
        false
    };

    let (should_exit, message_zh) =
        build_install_outcome_meta(&install_strategy, launched, &asset_name);

    Ok(AppUpdateInstallResult {
        downloaded_path: final_path.to_string_lossy().into_owned(),
        sha256: staged.actual_sha256,
        size_bytes: staged.written,
        launched,
        should_exit,
        install_strategy,
        message_zh,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicU64;
    #[cfg(any(windows, target_os = "macos"))]
    use std::sync::atomic::AtomicUsize;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("eostage-{prefix}-{}-{seq}", std::process::id()));
            fs::create_dir_all(&dir).expect("create test temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_application(dir: &Path) -> AgentApplication {
        AgentApplication(std::sync::Arc::new(
            insar_application_service::ApplicationService::new(
                insar_application_service::ApplicationServiceConfig::store(dir.join("s.sqlite")),
            ),
        ))
    }

    fn build_valid_dmg_bytes() -> Vec<u8> {
        let data_fork = vec![0x78u8; 512];
        let mut mish = vec![0u8; 204 + 2 * 40];
        mish[0..4].copy_from_slice(b"mish");
        mish[4..8].copy_from_slice(&1u32.to_be_bytes()); // version = 1
        mish[16..24].copy_from_slice(&1u64.to_be_bytes()); // sectorCount = 1
        mish[24..32].copy_from_slice(&0u64.to_be_bytes()); // mish data offset = 0
        mish[200..204].copy_from_slice(&2u32.to_be_bytes()); // 2 chunks (raw + terminator)

        // Chunk 0: raw data (0x0000_0001), sector 0..1, 512 bytes in data fork
        let c0 = 204;
        mish[c0..c0 + 4].copy_from_slice(&0x0000_0001u32.to_be_bytes());
        mish[c0 + 8..c0 + 16].copy_from_slice(&0u64.to_be_bytes());
        mish[c0 + 16..c0 + 24].copy_from_slice(&1u64.to_be_bytes());
        mish[c0 + 24..c0 + 32].copy_from_slice(&0u64.to_be_bytes());
        mish[c0 + 32..c0 + 40].copy_from_slice(&(data_fork.len() as u64).to_be_bytes());

        // Chunk 1: UDIF terminator (0xFFFF_FFFF)
        let c1 = 204 + 40;
        mish[c1..c1 + 4].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());

        let mut blkx_entry = plist::Dictionary::new();
        blkx_entry.insert("Data".to_owned(), plist::Value::Data(mish));
        let mut rf_dict = plist::Dictionary::new();
        rf_dict.insert(
            "blkx".to_owned(),
            plist::Value::Array(vec![plist::Value::Dictionary(blkx_entry)]),
        );
        let mut root_dict = plist::Dictionary::new();
        root_dict.insert(
            "resource-fork".to_owned(),
            plist::Value::Dictionary(rf_dict),
        );
        let mut xml = Vec::new();
        plist::to_writer_xml(&mut xml, &plist::Value::Dictionary(root_dict)).unwrap();

        let total = data_fork.len() + xml.len() + 512;
        let mut dmg = Vec::with_capacity(total);
        dmg.extend_from_slice(&data_fork);
        dmg.extend_from_slice(&xml);
        let mut koly = [0u8; 512];
        koly[0..4].copy_from_slice(b"koly");
        koly[4..8].copy_from_slice(&4u32.to_be_bytes());
        koly[8..12].copy_from_slice(&512u32.to_be_bytes());
        koly[24..32].copy_from_slice(&0u64.to_be_bytes());
        koly[32..40].copy_from_slice(&(data_fork.len() as u64).to_be_bytes());
        koly[216..224].copy_from_slice(&(data_fork.len() as u64).to_be_bytes());
        koly[224..232].copy_from_slice(&(xml.len() as u64).to_be_bytes());
        koly[492..500].copy_from_slice(&1u64.to_be_bytes()); // sectorCount = 1
        dmg.extend_from_slice(&koly);
        dmg
    }

    fn build_valid_pkg_bytes() -> Vec<u8> {
        let toc = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><xar><toc><checksum style=\"sha256\"><offset>0</offset><size>32</size></checksum><file id=\"1\"><name>Distribution</name><type>file</type><data><length>16</length><offset>32</offset><size>16</size></data></file></toc></xar>";
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(toc).unwrap();
        let compressed = enc.finish().unwrap();
        let toc_digest = Sha256::digest(&compressed);
        let mut pkg = Vec::with_capacity(28 + compressed.len() + 48);
        pkg.extend_from_slice(b"xar!");
        pkg.extend_from_slice(&28u16.to_be_bytes());
        pkg.extend_from_slice(&1u16.to_be_bytes());
        pkg.extend_from_slice(&(compressed.len() as u64).to_be_bytes());
        pkg.extend_from_slice(&(toc.len() as u64).to_be_bytes());
        pkg.extend_from_slice(&3u32.to_be_bytes()); // SHA-256
        pkg.extend_from_slice(&compressed);
        pkg.extend_from_slice(&toc_digest);
        pkg.extend_from_slice(&[0x55u8; 16]);
        pkg
    }

    fn build_nsis_overlay(total_size: usize) -> Vec<u8> {
        let sz = total_size.max(64);
        let mut ov = vec![0u8; sz];
        ov[4..20].copy_from_slice(b"\xEF\xBE\xAD\xDENullsoftInst");
        ov[20..24].copy_from_slice(&28u32.to_le_bytes()); // header_size
        ov[24..28].copy_from_slice(&(sz as u32).to_le_bytes()); // archive_size
        ov
    }

    fn build_valid_pe_bytes() -> Vec<u8> {
        let headers_size = 512usize;
        let sec_size = 512usize;
        let overlay = build_nsis_overlay(128);
        let mut pe = vec![0u8; headers_size + sec_size + overlay.len()];
        pe[0..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&64u32.to_le_bytes());
        pe[64..68].copy_from_slice(b"PE\0\0");
        pe[68..70].copy_from_slice(&0x8664u16.to_le_bytes()); // x86_64
        pe[70..72].copy_from_slice(&1u16.to_le_bytes()); // 1 section
        let size_of_opt = 240u16; // standard PE32+ (112 + 16*8)
        pe[84..86].copy_from_slice(&size_of_opt.to_le_bytes());
        pe[86..88].copy_from_slice(&0x0022u16.to_le_bytes()); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE
        let opt = 88;
        pe[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes()); // PE32+
        pe[opt + 16..opt + 20].copy_from_slice(&0x1000u32.to_le_bytes()); // AddressOfEntryPoint
        pe[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes()); // SectionAlignment
        pe[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes()); // FileAlignment
        pe[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes()); // SizeOfImage
        pe[opt + 60..opt + 64].copy_from_slice(&(headers_size as u32).to_le_bytes());
        pe[opt + 68..opt + 70].copy_from_slice(&2u16.to_le_bytes()); // Subsystem = WINDOWS_GUI
        pe[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes
        let sec = opt + (size_of_opt as usize);
        pe[sec..sec + 8].copy_from_slice(b".text\0\0\0");
        pe[sec + 8..sec + 12].copy_from_slice(&(sec_size as u32).to_le_bytes()); // VirtualSize
        pe[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes()); // VirtualAddress
        pe[sec + 16..sec + 20].copy_from_slice(&(sec_size as u32).to_le_bytes());
        pe[sec + 20..sec + 24].copy_from_slice(&(headers_size as u32).to_le_bytes());
        pe[sec + 36..sec + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes()); // CNT_CODE | MEM_EXECUTE | MEM_READ
        pe[headers_size] = 0xC3;
        pe[headers_size + sec_size..].copy_from_slice(&overlay);
        pe
    }

    fn encode_msi_6bit_char(c: char) -> u32 {
        match c {
            '0'..='9' => (c as u32) - ('0' as u32),
            'A'..='Z' => 10 + ((c as u32) - ('A' as u32)),
            'a'..='z' => 36 + ((c as u32) - ('a' as u32)),
            '.' => 62,
            '_' => 63,
            _ => panic!("unsupported msi char: {c}"),
        }
    }

    fn encode_msi_stream_name(raw: &str) -> String {
        let chars: Vec<u32> = raw.chars().map(encode_msi_6bit_char).collect();
        let mut out = String::new();
        let mut i = 0;
        while i + 1 < chars.len() {
            let code = 0x3800 + (chars[i + 1] << 6) + chars[i];
            out.push(char::from_u32(code).unwrap());
            i += 2;
        }
        if i < chars.len() {
            out.push(char::from_u32(0x4800 + chars[i]).unwrap());
        }
        out
    }

    fn build_valid_msi_summary_stream() -> Vec<u8> {
        let fmtid: [u8; 16] = [
            0xE0, 0x85, 0x9F, 0xF2, 0xF9, 0x4F, 0x68, 0x10, 0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27,
            0xB3, 0xD9,
        ];
        let mut buf = vec![0u8; 48 + 32];
        buf[0..2].copy_from_slice(&0xFFFEu16.to_le_bytes()); // byte order
        buf[2..4].copy_from_slice(&0u16.to_le_bytes()); // format 0
        buf[24..28].copy_from_slice(&1u32.to_le_bytes()); // cSections = 1
        buf[28..44].copy_from_slice(&fmtid);
        buf[44..48].copy_from_slice(&48u32.to_le_bytes()); // section offset
                                                           // Section @48: cbSection=32, cProperties=1, prop0=(PID_TITLE=2, offset=16), prop0 value=(VT_LPSTR=30, len=8, "EOStage\0")
        buf[48..52].copy_from_slice(&32u32.to_le_bytes());
        buf[52..56].copy_from_slice(&1u32.to_le_bytes());
        buf[56..60].copy_from_slice(&2u32.to_le_bytes());
        buf[60..64].copy_from_slice(&16u32.to_le_bytes());
        buf[64..68].copy_from_slice(&30u32.to_le_bytes());
        buf[68..72].copy_from_slice(&8u32.to_le_bytes());
        buf[72..80].copy_from_slice(b"EOStage\0");
        buf
    }

    fn build_valid_msi_cfb_bytes() -> Vec<u8> {
        let cursor = std::io::Cursor::new(Vec::new());
        let mut comp = cfb::CompoundFile::create(cursor).expect("create cfb");
        {
            let mut s = comp
                .create_stream("/\u{0005}SummaryInformation")
                .expect("summary stream");
            s.write_all(&build_valid_msi_summary_stream()).unwrap();
        }
        let s1 = b"Property";
        let s2 = b"Name";
        let s3 = b"Value";
        // _StringPool: 4B header + 3 entries (len=8,4,5; refs=1)
        let mut pool = vec![0u8; 16];
        pool[4..6].copy_from_slice(&(s1.len() as u16).to_le_bytes());
        pool[6..8].copy_from_slice(&1u16.to_le_bytes());
        pool[8..10].copy_from_slice(&(s2.len() as u16).to_le_bytes());
        pool[10..12].copy_from_slice(&1u16.to_le_bytes());
        pool[12..14].copy_from_slice(&(s3.len() as u16).to_le_bytes());
        pool[14..16].copy_from_slice(&1u16.to_le_bytes());
        let mut str_data = Vec::new();
        str_data.extend_from_slice(s1);
        str_data.extend_from_slice(s2);
        str_data.extend_from_slice(s3);

        let tables = 1u16.to_le_bytes().to_vec();
        // Columnar _Columns (2 rows): [Table col (4B), Number col (4B), Name col (4B), Type col (4B)]
        let mut columns = [0u8; 16];
        columns[0..2].copy_from_slice(&1u16.to_le_bytes()); // row0 Table = 1
        columns[2..4].copy_from_slice(&1u16.to_le_bytes()); // row1 Table = 1
        columns[4..6].copy_from_slice(&0x8001u16.to_le_bytes()); // row0 Number = 1
        columns[6..8].copy_from_slice(&0x8002u16.to_le_bytes()); // row1 Number = 2
        columns[8..10].copy_from_slice(&2u16.to_le_bytes()); // row0 Name = 2 ("Name")
        columns[10..12].copy_from_slice(&3u16.to_le_bytes()); // row1 Name = 3 ("Value")
        columns[12..14].copy_from_slice(&0x8F00u16.to_le_bytes()); // row0 Type
        columns[14..16].copy_from_slice(&0x8F00u16.to_le_bytes()); // row1 Type

        for (name, bytes) in [
            ("_StringPool", pool),
            ("_StringData", str_data),
            ("_Tables", tables),
            ("_Columns", columns.to_vec()),
        ] {
            let encoded = encode_msi_stream_name(name);
            let mut s = comp
                .create_stream(format!("/{encoded}"))
                .expect("table stream");
            s.write_all(&bytes).unwrap();
        }
        comp.flush().unwrap();
        let mut raw = comp.into_inner().into_inner();
        let sector_shift = u16::from_le_bytes([raw[30], raw[31]]);
        let sector_size = 1usize << sector_shift;
        let first_dir_sector = u32::from_le_bytes([raw[48], raw[49], raw[50], raw[51]]) as usize;
        let dir_off = (1 + first_dir_sector) * sector_size;
        // {000C1084-0000-0000-C000-000000000046}
        let msi_clsid_le: [u8; 16] = [
            0x84, 0x10, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x46,
        ];
        raw[dir_off + 80..dir_off + 96].copy_from_slice(&msi_clsid_le);
        raw
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn build_valid_host_installer_bytes() -> (&'static str, Vec<u8>) {
        if cfg!(target_os = "macos") {
            ("EOStage_0.2.0_aarch64.dmg", build_valid_dmg_bytes())
        } else {
            ("EOStage_0.2.0_x64-setup.exe", build_valid_pe_bytes())
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn spawn_once_http_server(
        status_line: &str,
        headers: Vec<(&str, String)>,
        body: Vec<u8>,
        send_content_length: bool,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let status = status_line.to_owned();
        let hdrs: Vec<(String, String)> = headers
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                let mut head = format!("HTTP/1.1 {status}\r\n");
                if send_content_length {
                    head.push_str(&format!("Content-Length: {}\r\n", body.len()));
                }
                for (k, v) in hdrs {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("Connection: close\r\n\r\n");
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        format!("http://127.0.0.1:{}", addr.port())
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn spawn_metadata_server(
        tag: &str,
        asset_name: &str,
        asset_url: &str,
        sha256_hex: &str,
        body_len: usize,
    ) -> String {
        let json = serde_json::json!({
            "tag_name": tag,
            "html_url": format!("https://github.com/hhanmj/EOStage/releases/tag/{tag}"),
            "published_at": "2026-11-30T10:00:00Z",
            "body": "## 新功能\n- 顶部更新提醒弹窗\n",
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": asset_url,
                    "digest": format!("sha256:{sha256_hex}"),
                    "size": body_len
                }
            ]
        });
        let base = spawn_once_http_server(
            "200 OK",
            vec![("Content-Type", "application/json".to_owned())],
            serde_json::to_vec(&json).unwrap(),
            true,
        );
        format!("{base}/repos/hhanmj/EOStage/releases/latest")
    }

    #[test]
    fn semver_comparison_handles_v_prefix_and_prerelease_numerically() {
        assert!(is_newer_version("0.1.0-beta.0", "v0.1.0"));
        assert!(is_newer_version("0.1.0-beta.0", "0.2.0-beta.0"));
        assert!(is_newer_version("0.1.0-beta.0", "0.1.0-beta.1"));
        assert!(is_newer_version("0.1.0-beta.9", "0.1.0-beta.10"));
        assert!(!is_newer_version("0.1.0-beta.0", "0.1.0-beta.0"));
        assert!(!is_newer_version("0.1.0", "v0.1.0-beta.9"));
        assert!(!is_newer_version("0.1.0", "0.0.9"));
        assert!(!is_newer_version("0.1.0", "0.1.abc"));
        assert!(!is_newer_version("0.1.0", "invalid"));
    }

    #[test]
    fn allowlist_and_proxy_policy_block_trailing_dot_hop0_cdn_and_no_proxy_bypass() {
        assert!(validate_url_against_allowlist(
            "https://github.com./hhanmj/EOStage/releases/download/v0.2.0/EOStage.dmg",
            UrlAllowlistKind::InstallerInitial,
            false
        )
        .unwrap_err()
        .contains("UPDATE_URL_TRAILING_DOT_REJECTED"));

        assert!(validate_url_against_allowlist(
            "https://objects.githubusercontent.com/github-production-release-asset/foo.dmg",
            UrlAllowlistKind::InstallerInitial,
            false
        )
        .unwrap_err()
        .contains("UPDATE_URL_HOST_REJECTED"));

        assert!(validate_url_against_allowlist(
            "https://objects.githubusercontent.com/github-production-release-asset/foo.dmg",
            UrlAllowlistKind::InstallerRedirect,
            false
        )
        .is_ok());

        // NO_PROXY bypass verification (must stop without falling back to OS proxy)
        let proxy_when_no_proxy_matches =
            resolve_applicable_env_proxy_with_lookup("https", "github.com", 443, |k| match k {
                "HTTPS_PROXY" => Some("http://127.0.0.1:7890".to_owned()),
                "NO_PROXY" => Some(".github.com,github.com".to_owned()),
                _ => None,
            });
        assert_eq!(proxy_when_no_proxy_matches, EnvProxyDecision::Bypass);

        let proxy_when_active =
            resolve_applicable_env_proxy_with_lookup("https", "api.github.com", 443, |k| match k {
                "HTTPS_PROXY" => Some("http://127.0.0.1:7890".to_owned()),
                "NO_PROXY" => Some("localhost,127.0.0.1".to_owned()),
                _ => None,
            });
        assert_eq!(
            proxy_when_active,
            EnvProxyDecision::Use("http://127.0.0.1:7890".to_owned())
        );

        let proxy_when_unset =
            resolve_applicable_env_proxy_with_lookup("https", "api.github.com", 443, |_| None);
        assert_eq!(proxy_when_unset, EnvProxyDecision::Unset);

        assert_eq!(
            validate_proxy_url_scheme_and_host("socks5h://127.0.0.1:1080").unwrap(),
            "socks5h://127.0.0.1:1080"
        );
        assert_eq!(
            validate_proxy_url_scheme_and_host("socks5://127.0.0.1:1080").unwrap(),
            "socks5h://127.0.0.1:1080"
        );
        assert!(validate_proxy_url_scheme_and_host("ftp://127.0.0.1:21")
            .unwrap_err()
            .contains("不支持的代理协议"));
    }

    #[test]
    fn structural_validators_accept_valid_and_reject_forged_pe_msi_dmg_pkg() {
        let tmp = TestTempDir::new("upd-structures");

        // DMG valid & counterexample (512-byte koly with zero lengths)
        let dmg_path = tmp.path().join("valid.dmg");
        fs::write(&dmg_path, build_valid_dmg_bytes()).unwrap();
        let mut f = File::open(&dmg_path).unwrap();
        let f_len = f.metadata().unwrap().len();
        validate_installer_binary_structure(&mut f, f_len, "app.dmg")
            .expect("valid UDIF dmg passes");

        let bad_dmg_path = tmp.path().join("bad.dmg");
        let mut bad_koly = [0u8; 512];
        bad_koly[0..4].copy_from_slice(b"koly");
        bad_koly[4..8].copy_from_slice(&4u32.to_be_bytes());
        fs::write(&bad_dmg_path, bad_koly).unwrap();
        let mut f = File::open(&bad_dmg_path).unwrap();
        assert!(validate_installer_binary_structure(&mut f, 512, "app.dmg").is_err());

        // PKG valid & counterexample (29-byte fake XAR)
        let pkg_path = tmp.path().join("valid.pkg");
        fs::write(&pkg_path, build_valid_pkg_bytes()).unwrap();
        let mut f = File::open(&pkg_path).unwrap();
        let f_len = f.metadata().unwrap().len();
        validate_installer_binary_structure(&mut f, f_len, "app.pkg")
            .expect("valid XAR pkg passes");

        let bad_pkg_path = tmp.path().join("bad.pkg");
        let mut fake_xar = [0u8; 29];
        fake_xar[0..4].copy_from_slice(b"xar!");
        fake_xar[4..6].copy_from_slice(&28u16.to_be_bytes());
        fake_xar[15] = 1;
        fs::write(&bad_pkg_path, fake_xar).unwrap();
        let mut f = File::open(&bad_pkg_path).unwrap();
        assert!(validate_installer_binary_structure(&mut f, 29, "app.pkg").is_err());

        // PE valid & counterexample (missing optional/section tables)
        let pe_path = tmp.path().join("valid.exe");
        fs::write(&pe_path, build_valid_pe_bytes()).unwrap();
        let mut f = File::open(&pe_path).unwrap();
        let f_len = f.metadata().unwrap().len();
        validate_installer_binary_structure(&mut f, f_len, "setup.exe").expect("valid PE passes");

        let bad_pe_path = tmp.path().join("bad.exe");
        let mut bad_pe = vec![0u8; 256];
        bad_pe[0..2].copy_from_slice(b"MZ");
        bad_pe[60..64].copy_from_slice(&64u32.to_le_bytes());
        bad_pe[64..68].copy_from_slice(b"PE\0\0");
        bad_pe[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
        bad_pe[70..72].copy_from_slice(&1u16.to_le_bytes());
        fs::write(&bad_pe_path, bad_pe).unwrap();
        let mut f = File::open(&bad_pe_path).unwrap();
        assert!(validate_installer_binary_structure(&mut f, 256, "setup.exe").is_err());

        // MSI valid & counterexample (header-only 512-byte CFB)
        let msi_path = tmp.path().join("valid.msi");
        fs::write(&msi_path, build_valid_msi_cfb_bytes()).unwrap();
        let mut f = File::open(&msi_path).unwrap();
        let f_len = f.metadata().unwrap().len();
        validate_installer_binary_structure(&mut f, f_len, "setup.msi")
            .expect("valid MSI CFB passes");

        let bad_msi_path = tmp.path().join("bad.msi");
        let mut bad_msi = vec![0u8; 512];
        bad_msi[0..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
        bad_msi[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
        bad_msi[30..32].copy_from_slice(&9u16.to_le_bytes());
        fs::write(&bad_msi_path, bad_msi).unwrap();
        let mut f = File::open(&bad_msi_path).unwrap();
        assert!(validate_installer_binary_structure(&mut f, 512, "setup.msi").is_err());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn release_check_rejects_untrusted_host_and_parses_assets_and_changelog() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("upd-release");
        let app = test_application(tmp.path());

        let rejected = validate_url_against_allowlist(
            "https://evil.example.com/repos/hhanmj/EOStage/releases/latest",
            UrlAllowlistKind::ReleaseCheck,
            false,
        );
        assert!(rejected.is_err());

        let (asset_name, payload_bytes) = build_valid_host_installer_bytes();
        let sha_hex = format!("{:x}", Sha256::digest(&payload_bytes));
        let meta_url = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("http://127.0.0.1:4444/{asset_name}"),
            &sha_hex,
            payload_bytes.len(),
        );
        let res = check_latest_release_from_url(&app, "0.1.0-beta.0", &meta_url, true);
        assert_eq!(res.status, "update_available");
        assert!(res.has_update);
        assert_eq!(res.published_at.as_deref(), Some("2026-11-30T10:00:00Z"));
        assert_eq!(res.installer_asset_name.as_deref(), Some(asset_name));
        assert_eq!(res.installer_sha256.as_deref(), Some(sha_hex.as_str()));
        assert_ne!(res.install_strategy, "open_release_page");
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn download_update_outer_entry_has_zero_disk_side_effects_on_rejection() {
        let tmp = TestTempDir::new("upd-zero-disk");
        let app = test_application(tmp.path());
        let updates_dir = tmp.path().join("updates");

        let bad_cases = [
            AppUpdateInstallRequest {
                version: "not-a-version".to_owned(),
                attempt_id: None,
                asset_name: Some(build_valid_host_installer_bytes().0.to_owned()),
                expected_sha256: Some("a".repeat(64)),
                launch_after_download: Some(false),
            },
            AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                attempt_id: None,
                asset_name: Some("../evil.dmg".to_owned()),
                expected_sha256: Some("a".repeat(64)),
                launch_after_download: Some(false),
            },
            AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                attempt_id: None,
                asset_name: Some(build_valid_host_installer_bytes().0.to_owned()),
                expected_sha256: Some("bad_sha".to_owned()),
                launch_after_download: Some(false),
            },
        ];

        for req in bad_cases {
            let err =
                download_and_apply_app_update(&app, tmp.path(), "0.1.0-beta.0", &req).unwrap_err();
            assert!(!err.is_empty());
            assert!(
                !updates_dir.exists(),
                "updates dir must not exist before preflight rejection: {err}"
            );
        }

        // Single-flight rejection produces zero disk side effects as well
        let busy = AtomicBool::new(true);
        let err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                attempt_id: None,
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            "http://127.0.0.1:1/unused",
            &busy,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(err.contains("UPDATE_INSTALL_IN_PROGRESS"));
        assert!(!updates_dir.exists());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn download_update_rejects_caller_mismatch_html_gzip_sha_mismatch_and_stream_cap() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("upd-negatives");
        let app = test_application(tmp.path());
        let (asset_name, payload_bytes) = build_valid_host_installer_bytes();
        let valid_sha = format!("{:x}", Sha256::digest(&payload_bytes));

        // 0. Caller supplies mismatched SHA vs backend release metadata -> rejected without touching download URL
        let meta_mismatch = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("http://127.0.0.1:1/{asset_name}"),
            &valid_sha,
            payload_bytes.len(),
        );
        let flag = AtomicBool::new(false);
        let mismatch_caller_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                attempt_id: None,
                asset_name: Some(asset_name.to_owned()),
                expected_sha256: Some("e".repeat(64)),
                launch_after_download: Some(false),
            },
            &meta_mismatch,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(mismatch_caller_err.contains("UPDATE_METADATA_MISMATCH"));

        // 1. HTML error payload rejected cleanly without leaving updates/ files
        let html_url = spawn_once_http_server(
            "200 OK",
            vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
            b"<html>oops</html>".to_vec(),
            true,
        );
        let html_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{html_url}/{asset_name}"),
            &valid_sha,
            payload_bytes.len(),
        );
        let html_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                attempt_id: None,
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &html_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(html_err.contains("UPDATE_UNEXPECTED_CONTENT_TYPE"));

        // 2. Non-identity Content-Encoding rejected
        let gzip_url = spawn_once_http_server(
            "200 OK",
            vec![
                ("Content-Type", "application/octet-stream".to_owned()),
                ("Content-Encoding", "gzip".to_owned()),
            ],
            vec![1, 2, 3, 4],
            true,
        );
        let gzip_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{gzip_url}/{asset_name}"),
            &valid_sha,
            payload_bytes.len(),
        );
        let gzip_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                attempt_id: None,
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &gzip_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(gzip_err.contains("UPDATE_UNEXPECTED_CONTENT_ENCODING"));

        // 3. Truncated / corrupted installer structure fails even if SHA in metadata matches payload
        let forged = vec![0x4D, 0x5A, 0x00, 0x00];
        let forged_sha = format!("{:x}", Sha256::digest(&forged));
        let forged_url = spawn_once_http_server(
            "200 OK",
            vec![("Content-Type", "application/octet-stream".to_owned())],
            forged.clone(),
            true,
        );
        let forged_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{forged_url}/{asset_name}"),
            &forged_sha,
            forged.len(),
        );
        let forged_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                attempt_id: None,
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &forged_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(forged_err.contains("INSTALLER_INVALID_"));

        // 4. Streaming cap without Content-Length aborts incrementally and cleans temp
        let cap_url = spawn_once_http_server(
            "200 OK",
            vec![("Content-Type", "application/octet-stream".to_owned())],
            payload_bytes.clone(),
            false,
        );
        let cap_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{cap_url}/{asset_name}"),
            &valid_sha,
            payload_bytes.len(),
        );
        let cap_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                attempt_id: None,
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &cap_meta,
            &flag,
            true,
            256,
        )
        .unwrap_err();
        assert!(cap_err.contains("UPDATE_STREAM_QUOTA_EXCEEDED"));

        let updates_dir = tmp.path().join("updates");
        if updates_dir.exists() {
            assert_eq!(fs::read_dir(&updates_dir).unwrap().count(), 0);
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn download_update_rejects_untrusted_redirects_and_succeeds_on_valid_binary() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("upd-redirect-ok");
        let app = test_application(tmp.path());
        let (asset_name, payload_bytes) = build_valid_host_installer_bytes();
        let expected_sha = format!("{:x}", Sha256::digest(&payload_bytes));
        let flag = AtomicBool::new(false);

        assert!(validate_url_against_allowlist(
            "https://127.0.0.1/hhanmj/EOStage/releases/download/v0.2.0/EOStage.dmg",
            UrlAllowlistKind::InstallerInitial,
            false
        )
        .is_err());

        // Redirect hop to private IP (169.254.169.254) blocked
        let redir_private = spawn_once_http_server(
            "302 Found",
            vec![(
                "Location",
                "https://169.254.169.254/latest/meta-data/".to_owned(),
            )],
            Vec::new(),
            true,
        );
        let redir_private_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{redir_private}/{asset_name}"),
            &expected_sha,
            payload_bytes.len(),
        );
        let redir_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                attempt_id: None,
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &redir_private_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(redir_err.contains("UPDATE_URL_HOST_REJECTED"));

        // Redirect hop to untrusted host blocked
        let redir_evil = spawn_once_http_server(
            "302 Found",
            vec![(
                "Location",
                "https://evil.example.com/payload.dmg".to_owned(),
            )],
            Vec::new(),
            true,
        );
        let redir_evil_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{redir_evil}/{asset_name}"),
            &expected_sha,
            payload_bytes.len(),
        );
        let redir_evil_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                attempt_id: None,
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &redir_evil_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(redir_evil_err.contains("UPDATE_URL_HOST_REJECTED"));

        // Valid loopback metadata -> installer download -> open-handle structural check -> atomic rename -> inode match
        let srv_url = spawn_once_http_server(
            "200 OK",
            vec![("Content-Type", "application/octet-stream".to_owned())],
            payload_bytes.clone(),
            true,
        );
        let ok_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{srv_url}/{asset_name}"),
            &expected_sha,
            payload_bytes.len(),
        );
        let ok = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "v0.2.0".to_owned(),
                attempt_id: None,
                asset_name: Some(asset_name.to_owned()),
                expected_sha256: Some(expected_sha.clone()),
                launch_after_download: Some(false),
            },
            &ok_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .expect("valid installer download succeeds");
        assert_eq!(ok.sha256, expected_sha);
        assert_eq!(ok.size_bytes, payload_bytes.len() as u64);
        assert!(!ok.launched);
        let saved = PathBuf::from(&ok.downloaded_path);
        assert!(saved.is_file());
        assert!(saved
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(&expected_sha[..16]));
        assert_eq!(fs::read(&saved).unwrap(), payload_bytes);
        #[cfg(unix)]
        {
            assert_eq!(
                fs::symlink_metadata(&saved).unwrap().permissions().mode() & 0o777,
                0o400
            );
            assert_eq!(
                fs::symlink_metadata(tmp.path().join("updates"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }

        // Re-downloading same version over existing read-only installer succeeds cleanly
        let srv_url2 = spawn_once_http_server(
            "200 OK",
            vec![("Content-Type", "application/octet-stream".to_owned())],
            payload_bytes.clone(),
            true,
        );
        let ok_meta2 = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{srv_url2}/{asset_name}"),
            &expected_sha,
            payload_bytes.len(),
        );
        let ok2 = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "v0.2.0".to_owned(),
                attempt_id: None,
                asset_name: Some(asset_name.to_owned()),
                expected_sha256: Some(expected_sha),
                launch_after_download: Some(false),
            },
            &ok_meta2,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .expect("re-downloading over read-only existing installer succeeds");
        assert_eq!(ok2.downloaded_path, ok.downloaded_path);
    }

    #[test]
    fn adversarial_container_validation_and_deadline_enforcement() {
        let tmp = TestTempDir::new("upd-adversarial-containers");
        let app = test_application(tmp.path());

        let check_err = |name: &str, bytes: Vec<u8>, asset: &str| {
            let p = tmp.path().join(name);
            fs::write(&p, &bytes).unwrap();
            let mut f = File::open(&p).unwrap();
            let len = bytes.len() as u64;
            validate_installer_binary_structure(&mut f, len, asset)
                .expect_err(&format!("{name} must be rejected"))
        };

        let make_custom_dmg = |xml_bytes: &[u8]| -> Vec<u8> {
            let data_fork = vec![0x78u8; 512];
            let mut dmg = Vec::new();
            dmg.extend_from_slice(&data_fork);
            dmg.extend_from_slice(xml_bytes);
            let mut koly = [0u8; 512];
            koly[0..4].copy_from_slice(b"koly");
            koly[4..8].copy_from_slice(&4u32.to_be_bytes());
            koly[8..12].copy_from_slice(&512u32.to_be_bytes());
            koly[24..32].copy_from_slice(&0u64.to_be_bytes());
            koly[32..40].copy_from_slice(&(data_fork.len() as u64).to_be_bytes());
            koly[216..224].copy_from_slice(&(data_fork.len() as u64).to_be_bytes());
            koly[224..232].copy_from_slice(&(xml_bytes.len() as u64).to_be_bytes());
            dmg.extend_from_slice(&koly);
            dmg
        };

        // 1. DMG negative cases: empty blkx, malformed XML / comment spoofing, out-of-bounds mish offset
        assert!(check_err(
            "dmg-empty-blkx.dmg",
            make_custom_dmg(b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>resource-fork</key><dict><key>blkx</key><array/></dict></dict></plist>"),
            "app.dmg",
        )
        .contains("INSTALLER_INVALID_DMG"));

        assert!(check_err(
            "dmg-comment-spoof.dmg",
            make_custom_dmg(b"<!-- <plist><key>blkx</key> --><broken"),
            "app.dmg",
        )
        .contains("INSTALLER_INVALID_DMG"));

        // Valid XML plist structure, but mish chunk exceeds data_fork_len (512)
        let mut oob_mish = vec![0u8; 204 + 40];
        oob_mish[0..4].copy_from_slice(b"mish");
        oob_mish[200..204].copy_from_slice(&1u32.to_be_bytes());
        oob_mish[204 + 24..204 + 32].copy_from_slice(&400u64.to_be_bytes());
        oob_mish[204 + 32..204 + 40].copy_from_slice(&200u64.to_be_bytes()); // 400 + 200 > 512
        let mut blkx_entry = plist::Dictionary::new();
        blkx_entry.insert("Data".to_owned(), plist::Value::Data(oob_mish));
        let mut rf_dict = plist::Dictionary::new();
        rf_dict.insert(
            "blkx".to_owned(),
            plist::Value::Array(vec![plist::Value::Dictionary(blkx_entry)]),
        );
        let mut root_dict = plist::Dictionary::new();
        root_dict.insert(
            "resource-fork".to_owned(),
            plist::Value::Dictionary(rf_dict),
        );
        let mut oob_xml = Vec::new();
        plist::to_writer_xml(&mut oob_xml, &plist::Value::Dictionary(root_dict)).unwrap();
        assert!(
            check_err("dmg-oob-mish.dmg", make_custom_dmg(&oob_xml), "app.dmg")
                .contains("INSTALLER_INVALID_DMG")
        );

        // 2. PKG negative cases: comment spoofing & out-of-bounds heap data offset
        let make_custom_pkg = |toc: &[u8], heap_len: usize| -> Vec<u8> {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(toc).unwrap();
            let compressed = enc.finish().unwrap();
            let mut pkg = Vec::with_capacity(28 + compressed.len() + heap_len);
            pkg.extend_from_slice(b"xar!");
            pkg.extend_from_slice(&28u16.to_be_bytes());
            pkg.extend_from_slice(&1u16.to_be_bytes());
            pkg.extend_from_slice(&(compressed.len() as u64).to_be_bytes());
            pkg.extend_from_slice(&(toc.len() as u64).to_be_bytes());
            pkg.extend_from_slice(&1u32.to_be_bytes());
            pkg.extend_from_slice(&compressed);
            pkg.extend(std::iter::repeat_n(0u8, heap_len));
            pkg
        };
        assert!(check_err(
            "pkg-comment-spoof.pkg",
            make_custom_pkg(b"<!-- <xar><toc></toc></xar> --><xar><toc></xar>", 16),
            "app.pkg",
        )
        .contains("INSTALLER_INVALID_PKG"));
        assert!(check_err(
            "pkg-oob-heap.pkg",
            make_custom_pkg(
                b"<?xml version=\"1.0\"?><xar><toc><checksum style=\"sha1\"/><file id=\"1\"><data><offset>0</offset><length>999</length></data></file></toc></xar>",
                16,
            ),
            "app.pkg",
        )
        .contains("INSTALLER_INVALID_PKG"));

        // 3. Generic CFB with dummy "Test" stream and nil CLSID must be rejected as non-MSI
        let mut generic_cfb = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).unwrap();
        {
            let mut s = generic_cfb.create_stream("/Test").unwrap();
            s.write_all(b"not an msi database").unwrap();
        }
        generic_cfb.flush().unwrap();
        assert!(check_err(
            "generic.msi",
            generic_cfb.into_inner().into_inner(),
            "fake.msi"
        )
        .contains("INSTALLER_INVALID_MSI"));

        // 4. PE negative & PE32 (32-bit NSIS with overlay) positive checks
        let mut zero_img_pe = build_valid_pe_bytes();
        zero_img_pe[88 + 56..88 + 60].copy_from_slice(&0u32.to_le_bytes()); // SizeOfImage = 0
        assert!(
            check_err("zero-image.exe", zero_img_pe, "setup.exe").contains("INSTALLER_INVALID_EXE")
        );

        let mut dll_pe = build_valid_pe_bytes();
        dll_pe[86..88].copy_from_slice(&0x2002u16.to_le_bytes()); // IMAGE_FILE_DLL set
        assert!(check_err("dll.exe", dll_pe, "setup.exe").contains("INSTALLER_INVALID_EXE"));

        // Valid 32-bit PE32 NSIS-style executable with appended installer overlay
        let headers_size = 512usize;
        let sec_size = 512usize;
        let overlay = build_nsis_overlay(1024);
        let mut nsis_pe32 = vec![0u8; headers_size + sec_size + overlay.len()];
        nsis_pe32[0..2].copy_from_slice(b"MZ");
        nsis_pe32[60..64].copy_from_slice(&64u32.to_le_bytes());
        nsis_pe32[64..68].copy_from_slice(b"PE\0\0");
        nsis_pe32[68..70].copy_from_slice(&0x014Cu16.to_le_bytes()); // x86 PE32
        nsis_pe32[70..72].copy_from_slice(&1u16.to_le_bytes());
        let opt_size = 224u16; // 96 + 16*8
        nsis_pe32[84..86].copy_from_slice(&opt_size.to_le_bytes());
        nsis_pe32[86..88].copy_from_slice(&0x0102u16.to_le_bytes());
        let opt = 88;
        nsis_pe32[opt..opt + 2].copy_from_slice(&0x010Bu16.to_le_bytes()); // PE32 magic
        nsis_pe32[opt + 16..opt + 20].copy_from_slice(&0x1000u32.to_le_bytes());
        nsis_pe32[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes());
        nsis_pe32[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes());
        nsis_pe32[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes());
        nsis_pe32[opt + 60..opt + 64].copy_from_slice(&(headers_size as u32).to_le_bytes());
        nsis_pe32[opt + 68..opt + 70].copy_from_slice(&2u16.to_le_bytes());
        nsis_pe32[opt + 92..opt + 96].copy_from_slice(&16u32.to_le_bytes());
        let sec = opt + opt_size as usize;
        nsis_pe32[sec..sec + 8].copy_from_slice(b".text\0\0\0");
        nsis_pe32[sec + 8..sec + 12].copy_from_slice(&(sec_size as u32).to_le_bytes());
        nsis_pe32[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        nsis_pe32[sec + 16..sec + 20].copy_from_slice(&(sec_size as u32).to_le_bytes());
        nsis_pe32[sec + 20..sec + 24].copy_from_slice(&(headers_size as u32).to_le_bytes());
        nsis_pe32[sec + 36..sec + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
        nsis_pe32[headers_size + sec_size..].copy_from_slice(&overlay);
        let nsis_path = tmp.path().join("nsis-setup.exe");
        fs::write(&nsis_path, &nsis_pe32).unwrap();
        let mut nf = File::open(&nsis_path).unwrap();
        validate_installer_binary_structure(&mut nf, nsis_pe32.len() as u64, "setup.exe")
            .expect("32-bit PE32 NSIS installer with overlay must pass");

        // Reject PE with out-of-image Import Directory RVA, non-executable entry section, and stripped overlay
        let mut oob_dir_pe = build_valid_pe_bytes();
        oob_dir_pe[88 + 112 + 8..88 + 112 + 12].copy_from_slice(&0x9000u32.to_le_bytes()); // Import RVA > SizeOfImage
        oob_dir_pe[88 + 112 + 12..88 + 112 + 16].copy_from_slice(&64u32.to_le_bytes());
        assert!(
            check_err("oob-import.exe", oob_dir_pe, "setup.exe").contains("INSTALLER_INVALID_EXE")
        );

        let mut non_exec_pe = build_valid_pe_bytes();
        non_exec_pe[88 + 240 + 36..88 + 240 + 40].copy_from_slice(&0x4000_0000u32.to_le_bytes()); // MEM_READ only
        assert!(
            check_err("non-exec.exe", non_exec_pe, "setup.exe").contains("INSTALLER_INVALID_EXE")
        );

        let mut stripped_pe = build_valid_pe_bytes();
        stripped_pe.truncate(1024); // strip overlay leaving bare stub
        assert!(check_err("stripped-stub.exe", stripped_pe, "setup.exe")
            .contains("INSTALLER_INVALID_EXE"));

        // Reject empty XAR TOC, orphan <data>, bogus DMG mish offset/chunk type, and fake-table MSI
        assert!(check_err(
            "pkg-empty-toc.pkg",
            make_custom_pkg(b"<?xml version=\"1.0\"?><xar><toc><checksum/><file></file><data><offset>0</offset><length>0</length></data></toc></xar>", 16),
            "app.pkg",
        ).contains("INSTALLER_INVALID_PKG"));

        let mut bad_mish_off = vec![0u8; 204 + 2 * 40];
        bad_mish_off[0..4].copy_from_slice(b"mish");
        bad_mish_off[4..8].copy_from_slice(&1u32.to_be_bytes());
        bad_mish_off[16..24].copy_from_slice(&1u64.to_be_bytes());
        bad_mish_off[24..32].copy_from_slice(&900u64.to_be_bytes()); // mish_data_offset > data_fork_len (512)
        bad_mish_off[200..204].copy_from_slice(&2u32.to_be_bytes());
        bad_mish_off[204..208].copy_from_slice(&0x0000_0001u32.to_be_bytes());
        bad_mish_off[204 + 16..204 + 24].copy_from_slice(&1u64.to_be_bytes());
        bad_mish_off[204 + 32..204 + 40].copy_from_slice(&16u64.to_be_bytes());
        bad_mish_off[204 + 40..204 + 44].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        let mut bd_entry = plist::Dictionary::new();
        bd_entry.insert("Data".to_owned(), plist::Value::Data(bad_mish_off));
        let mut bd_rf = plist::Dictionary::new();
        bd_rf.insert(
            "blkx".to_owned(),
            plist::Value::Array(vec![plist::Value::Dictionary(bd_entry)]),
        );
        let mut bd_root = plist::Dictionary::new();
        bd_root.insert("resource-fork".to_owned(), plist::Value::Dictionary(bd_rf));
        let mut bd_xml = Vec::new();
        plist::to_writer_xml(&mut bd_xml, &plist::Value::Dictionary(bd_root)).unwrap();
        assert!(
            check_err("dmg-bad-mish-base.dmg", make_custom_dmg(&bd_xml), "app.dmg")
                .contains("INSTALLER_INVALID_DMG")
        );

        // 5. Post-publish verification inside locked stage_dir rejects wrong SHA-256 or writable permissions
        let pub_updates = tmp.path().join("updates");
        let pub_stage = pub_updates.join("stage-0.2.0");
        fs::create_dir_all(&pub_stage).unwrap();
        let pub_file = pub_stage.join("pub.dmg");
        let valid_dmg = build_valid_dmg_bytes();
        let valid_sha = format!("{:x}", Sha256::digest(&valid_dmg));
        fs::write(&pub_file, &valid_dmg).unwrap();
        #[cfg(unix)]
        let dev_ino = {
            let m = fs::symlink_metadata(&pub_file).unwrap();
            (m.dev(), m.ino())
        };
        #[cfg(windows)]
        let win_file_id = windows_file_identity(&File::open(&pub_file).unwrap()).unwrap();
        assert!(verify_published_file_identity(
            &pub_file,
            valid_dmg.len() as u64,
            &valid_sha,
            #[cfg(unix)]
            dev_ino,
            #[cfg(windows)]
            win_file_id,
        )
        .unwrap_err()
        .contains("UPDATE_POST_PUBLISH_MISMATCH"));

        #[cfg(unix)]
        {
            fs::set_permissions(&pub_file, fs::Permissions::from_mode(0o400)).unwrap();
            fs::set_permissions(&pub_stage, fs::Permissions::from_mode(0o500)).unwrap();
            fs::set_permissions(&pub_updates, fs::Permissions::from_mode(0o500)).unwrap();
        }
        #[cfg(not(unix))]
        {
            let mut perms = fs::symlink_metadata(&pub_file).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(&pub_file, perms).unwrap();
        }
        assert!(verify_published_file_identity(
            &pub_file,
            valid_dmg.len() as u64,
            &"f".repeat(64),
            #[cfg(unix)]
            dev_ino,
            #[cfg(windows)]
            win_file_id,
        )
        .unwrap_err()
        .contains("UPDATE_POST_PUBLISH_MISMATCH"));
        let _ = verify_published_file_identity(
            &pub_file,
            valid_dmg.len() as u64,
            &valid_sha,
            #[cfg(unix)]
            dev_ino,
            #[cfg(windows)]
            win_file_id,
        )
        .expect("read-only verified published file passes");
        #[cfg(unix)]
        {
            let _ = fs::set_permissions(&pub_updates, fs::Permissions::from_mode(0o700));
            let _ = fs::set_permissions(&pub_stage, fs::Permissions::from_mode(0o700));
        }

        // 6. Expired deadline immediately fails before client dispatch + hard wall-clock deadline aborts stalled reads
        let hop = validate_url_against_allowlist(
            "http://127.0.0.1:8080/releases/latest",
            UrlAllowlistKind::ReleaseCheck,
            true,
        )
        .unwrap();
        let expired = Instant::now() - Duration::from_secs(1);
        let dl_err = build_pinned_client_for_hop(&app, &hop, expired, "UPDATE_DOWNLOAD_TIMEOUT")
            .unwrap_err();
        assert!(dl_err.contains("UPDATE_DOWNLOAD_TIMEOUT"));

        let stall_cancel = Arc::new(AtomicBool::new(false));
        let stall_start = Instant::now();
        let stall_err = run_with_hard_deadline::<(), _>(
            stall_start + Duration::from_millis(90),
            "UPDATE_CHECK_TIMEOUT",
            &stall_cancel,
            move |_| {
                std::thread::sleep(Duration::from_millis(500));
                Ok(())
            },
        )
        .unwrap_err();
        assert!(stall_err.contains("UPDATE_CHECK_TIMEOUT"));
        assert!(stall_cancel.load(Ordering::SeqCst));
        assert!(stall_start.elapsed() < Duration::from_millis(250));

        // 7. OS system proxy parsing & proxy-route local DNS SSRF screen tests
        let mac_scutil = "\
<dictionary> {
  ExceptionsList : <array> {
    0 : localhost
    1 : *.internal.corp
  }
  HTTPSEnable : 1
  HTTPSPort : 7890
  HTTPSProxy : 127.0.0.1
}";
        assert_eq!(
            parse_macos_scutil_proxy_output(mac_scutil, "https", "github.com", 443).as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            parse_macos_scutil_proxy_output(mac_scutil, "http", "github.com", 80),
            None
        );
        assert_eq!(
            parse_macos_scutil_proxy_output(mac_scutil, "https", "svc.internal.corp", 443),
            None
        );

        let win_reg = "\
HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings
    ProxyEnable    REG_DWORD    0x1
    ProxyServer    REG_SZ    127.0.0.1:8888
    ProxyOverride    REG_SZ    <local>;*.corp";
        assert_eq!(
            parse_windows_registry_proxy_output(win_reg, "https", "github.com", 443).as_deref(),
            Some("http://127.0.0.1:8888")
        );
        assert_eq!(
            parse_windows_registry_proxy_output(win_reg, "https", "localhost", 443),
            None
        );

        // Official allowlist loopback resolves as retryable DNS poisoning, while private LAN IPs remain terminal SSRF.
        let poisoned_err = screen_proxy_target_ips_with_resolver(
            "github.com",
            443,
            Instant::now() + Duration::from_secs(5),
            "UPDATE_CHECK_TIMEOUT",
            |_, _| {
                Ok(vec![SocketAddr::new(
                    IpAddr::V6("::ffff:127.0.0.1".parse().unwrap()),
                    443,
                )])
            },
        )
        .unwrap_err();
        assert!(poisoned_err.contains(UPDATE_DNS_POISONED_OR_LOOPBACK_CODE));

        let private_ssrf_err = screen_proxy_target_ips_with_resolver(
            "github.com",
            443,
            Instant::now() + Duration::from_secs(5),
            "UPDATE_CHECK_TIMEOUT",
            |_, _| {
                Ok(vec![SocketAddr::new(
                    IpAddr::V4("10.0.0.1".parse().unwrap()),
                    443,
                )])
            },
        )
        .unwrap_err();
        assert!(private_ssrf_err.contains("SSRF_FORBIDDEN_RESOLVED_IP"));

        // On proxy-only networks where local DNS fails, screening still allows forwarding through validated proxy
        screen_proxy_target_ips_with_resolver(
            "github.com",
            443,
            Instant::now() + Duration::from_secs(5),
            "UPDATE_CHECK_TIMEOUT",
            |_, _| Err(std::io::Error::other("no local dns")),
        )
        .expect("proxy route succeeds when local DNS cannot resolve external hostnames");
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn round2_structural_and_mime_hardening_regression_guards() {
        let tmp = TestTempDir::new("upd-r2-guards");

        // 1. PE overlay > 2 MiB (3 MiB NSIS) succeeds while 16B/24B short overlays fail cleanly without panic
        let headers_size = 512usize;
        let sec_size = 512usize;
        let base_pe = build_valid_pe_bytes();
        let big_overlay_len = 3 * 1024 * 1024;
        let mut pe_3mb = vec![0u8; headers_size + sec_size + big_overlay_len];
        pe_3mb[..headers_size + sec_size].copy_from_slice(&base_pe[..headers_size + sec_size]);
        pe_3mb[headers_size + sec_size..].copy_from_slice(&build_nsis_overlay(big_overlay_len));
        let pe_3mb_path = tmp.path().join("big_nsis.exe");
        fs::write(&pe_3mb_path, &pe_3mb).unwrap();
        let mut f = File::open(&pe_3mb_path).unwrap();
        validate_installer_binary_structure(&mut f, pe_3mb.len() as u64, "setup.exe")
            .expect("3 MiB NSIS overlay must validate cleanly");

        for short_len in [16usize, 24usize] {
            assert!(!is_recognized_pe_overlay(
                &vec![0u8; short_len],
                short_len as u64
            ));
        }

        // 2. PE WIN_CERTIFICATE table validation: zeroed cert rejected; valid PKCS#7 WIN_CERTIFICATE accepted
        let cert_off = (headers_size + sec_size + 128) as u64;
        let mut pe_bad_cert = base_pe.clone();
        pe_bad_cert.resize(cert_off as usize + 16, 0);
        let dir4 = 88 + 112 + 4 * 8;
        pe_bad_cert[dir4..dir4 + 4].copy_from_slice(&(cert_off as u32).to_le_bytes());
        pe_bad_cert[dir4 + 4..dir4 + 8].copy_from_slice(&16u32.to_le_bytes());
        let bad_cert_path = tmp.path().join("bad_cert.exe");
        fs::write(&bad_cert_path, &pe_bad_cert).unwrap();
        let mut f = File::open(&bad_cert_path).unwrap();
        assert!(
            validate_installer_binary_structure(&mut f, pe_bad_cert.len() as u64, "setup.exe")
                .is_err()
        );

        let mut pe_good_cert = pe_bad_cert.clone();
        let cs = cert_off as usize;
        pe_good_cert[cs..cs + 4].copy_from_slice(&16u32.to_le_bytes()); // dwLength = 16
        pe_good_cert[cs + 4..cs + 6].copy_from_slice(&0x0200u16.to_le_bytes()); // WIN_CERT_REVISION_2_0
        pe_good_cert[cs + 6..cs + 8].copy_from_slice(&0x0002u16.to_le_bytes()); // WIN_CERT_TYPE_PKCS_SIGNED_DATA
        let good_cert_path = tmp.path().join("good_cert.exe");
        fs::write(&good_cert_path, &pe_good_cert).unwrap();
        let mut f = File::open(&good_cert_path).unwrap();
        validate_installer_binary_structure(&mut f, pe_good_cert.len() as u64, "setup.exe")
            .expect("valid WIN_CERTIFICATE table must pass");

        // 3. MSI columnar _Columns rejects out-of-range Name ref even in row 1 of multi-row table
        let mut bad_msi_bytes = build_valid_msi_cfb_bytes();
        // Replace row1 Name col ref (value 3) with invalid 99 in raw file? Build fresh CFB with forged _Columns
        let _ = &mut bad_msi_bytes;
        {
            let cursor = std::io::Cursor::new(Vec::new());
            let mut comp = cfb::CompoundFile::create(cursor).unwrap();
            comp.create_stream("/\u{0005}SummaryInformation")
                .unwrap()
                .write_all(&build_valid_msi_summary_stream())
                .unwrap();
            let mut pool = vec![0u8; 12];
            pool[4..6].copy_from_slice(&4u16.to_le_bytes());
            pool[6..8].copy_from_slice(&1u16.to_le_bytes());
            pool[8..10].copy_from_slice(&4u16.to_le_bytes());
            pool[10..12].copy_from_slice(&1u16.to_le_bytes());
            let str_data = b"TblANamB".to_vec();
            let tables = 1u16.to_le_bytes().to_vec();
            // Old row-wise layout that columnar layout rejects (at offset 8..10 where Name[0] lives, Value=0x8001 > pool_entries=2!)
            let mut forged_cols = [0u8; 16];
            forged_cols[0..2].copy_from_slice(&1u16.to_le_bytes());
            forged_cols[2..4].copy_from_slice(&1u16.to_le_bytes());
            forged_cols[4..6].copy_from_slice(&2u16.to_le_bytes());
            forged_cols[8..10].copy_from_slice(&0x0099u16.to_le_bytes());
            forged_cols[10..12].copy_from_slice(&2u16.to_le_bytes());
            forged_cols[12..14].copy_from_slice(&2u16.to_le_bytes());
            for (name, bytes) in [
                ("_StringPool", pool),
                ("_StringData", str_data),
                ("_Tables", tables),
                ("_Columns", forged_cols.to_vec()),
            ] {
                comp.create_stream(format!("/{}", encode_msi_stream_name(name)))
                    .unwrap()
                    .write_all(&bytes)
                    .unwrap();
            }
            comp.flush().unwrap();
            let mut raw = comp.into_inner().into_inner();
            let sshift = u16::from_le_bytes([raw[30], raw[31]]);
            let ssize = 1usize << sshift;
            let fdir = u32::from_le_bytes([raw[48], raw[49], raw[50], raw[51]]) as usize;
            let doff = (1 + fdir) * ssize;
            let clsid: [u8; 16] = [
                0x84, 0x10, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x46,
            ];
            raw[doff + 80..doff + 96].copy_from_slice(&clsid);
            let bad_col_path = tmp.path().join("bad_cols.msi");
            fs::write(&bad_col_path, &raw).unwrap();
            let mut f = File::open(&bad_col_path).unwrap();
            assert!(
                validate_installer_binary_structure(&mut f, raw.len() as u64, "bad.msi").is_err()
            );
        }

        // 4. DMG raw chunk comp_len != sector_cnt * 512 is rejected
        {
            let data_fork = vec![0x78u8; 512];
            let mut mish = vec![0u8; 204 + 2 * 40];
            mish[0..4].copy_from_slice(b"mish");
            mish[4..8].copy_from_slice(&1u32.to_be_bytes());
            mish[16..24].copy_from_slice(&1u64.to_be_bytes());
            mish[200..204].copy_from_slice(&2u32.to_be_bytes());
            mish[204..208].copy_from_slice(&0x0000_0001u32.to_be_bytes()); // raw chunk
            mish[220..228].copy_from_slice(&1u64.to_be_bytes()); // sector_cnt = 1
            mish[236..244].copy_from_slice(&1u64.to_be_bytes()); // comp_len = 1 (!= 512!)
            mish[244..248].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
            let mut blkx = plist::Dictionary::new();
            blkx.insert("Data".to_owned(), plist::Value::Data(mish));
            let mut rf = plist::Dictionary::new();
            rf.insert(
                "blkx".to_owned(),
                plist::Value::Array(vec![plist::Value::Dictionary(blkx)]),
            );
            let mut root = plist::Dictionary::new();
            root.insert("resource-fork".to_owned(), plist::Value::Dictionary(rf));
            let mut xml = Vec::new();
            plist::to_writer_xml(&mut xml, &plist::Value::Dictionary(root)).unwrap();
            let mut dmg = Vec::new();
            dmg.extend_from_slice(&data_fork);
            dmg.extend_from_slice(&xml);
            let mut koly = [0u8; 512];
            koly[0..4].copy_from_slice(b"koly");
            koly[4..8].copy_from_slice(&4u32.to_be_bytes());
            koly[8..12].copy_from_slice(&512u32.to_be_bytes());
            koly[32..40].copy_from_slice(&(data_fork.len() as u64).to_be_bytes());
            koly[216..224].copy_from_slice(&(data_fork.len() as u64).to_be_bytes());
            koly[224..232].copy_from_slice(&(xml.len() as u64).to_be_bytes());
            koly[492..500].copy_from_slice(&1u64.to_be_bytes());
            dmg.extend_from_slice(&koly);
            let bad_raw_dmg = tmp.path().join("bad_raw.dmg");
            fs::write(&bad_raw_dmg, &dmg).unwrap();
            let mut f = File::open(&bad_raw_dmg).unwrap();
            assert!(
                validate_installer_binary_structure(&mut f, dmg.len() as u64, "bad.dmg").is_err()
            );
        }

        // 5. PKG XAR rejects MD5, verifies SHA-1 digest, and rejects overlapping <checksum>/<data>
        {
            // Valid SHA-1 pkg passes, corrupted SHA-1 digest fails
            let toc = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><xar><toc><checksum style=\"sha1\"><offset>0</offset><size>20</size></checksum><file id=\"1\"><name>Distribution</name><type>file</type><data><length>16</length><offset>20</offset><size>16</size></data></file></toc></xar>";
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(toc).unwrap();
            let compressed = enc.finish().unwrap();
            let toc_sha1 =
                ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &compressed);
            let mut pkg_sha1 = Vec::new();
            pkg_sha1.extend_from_slice(b"xar!");
            pkg_sha1.extend_from_slice(&28u16.to_be_bytes());
            pkg_sha1.extend_from_slice(&1u16.to_be_bytes());
            pkg_sha1.extend_from_slice(&(compressed.len() as u64).to_be_bytes());
            pkg_sha1.extend_from_slice(&(toc.len() as u64).to_be_bytes());
            pkg_sha1.extend_from_slice(&1u32.to_be_bytes()); // SHA-1
            pkg_sha1.extend_from_slice(&compressed);
            pkg_sha1.extend_from_slice(toc_sha1.as_ref());
            pkg_sha1.extend_from_slice(&[0x44u8; 16]);
            let sha1_path = tmp.path().join("valid_sha1.pkg");
            fs::write(&sha1_path, &pkg_sha1).unwrap();
            let mut f = File::open(&sha1_path).unwrap();
            validate_installer_binary_structure(&mut f, pkg_sha1.len() as u64, "valid.pkg")
                .expect("valid SHA-1 pkg must pass");

            let mut bad_sha1_pkg = pkg_sha1.clone();
            let dig_off = 28 + compressed.len();
            bad_sha1_pkg[dig_off] ^= 0xFF;
            let bad_sha1_path = tmp.path().join("bad_sha1.pkg");
            fs::write(&bad_sha1_path, &bad_sha1_pkg).unwrap();
            let mut f = File::open(&bad_sha1_path).unwrap();
            assert!(validate_installer_binary_structure(
                &mut f,
                bad_sha1_pkg.len() as u64,
                "bad.pkg"
            )
            .is_err());

            // Overlapping <checksum> [0..32) and <data> [16..32) rejected
            let overlap_toc = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><xar><toc><checksum style=\"sha256\"><offset>0</offset><size>32</size></checksum><file id=\"1\"><name>Distribution</name><type>file</type><data><length>16</length><offset>16</offset><size>16</size></data></file></toc></xar>";
            let mut enc2 = ZlibEncoder::new(Vec::new(), Compression::default());
            enc2.write_all(overlap_toc).unwrap();
            let comp2 = enc2.finish().unwrap();
            let d2 = Sha256::digest(&comp2);
            let mut overlap_pkg = Vec::new();
            overlap_pkg.extend_from_slice(b"xar!");
            overlap_pkg.extend_from_slice(&28u16.to_be_bytes());
            overlap_pkg.extend_from_slice(&1u16.to_be_bytes());
            overlap_pkg.extend_from_slice(&(comp2.len() as u64).to_be_bytes());
            overlap_pkg.extend_from_slice(&(overlap_toc.len() as u64).to_be_bytes());
            overlap_pkg.extend_from_slice(&3u32.to_be_bytes());
            overlap_pkg.extend_from_slice(&comp2);
            overlap_pkg.extend_from_slice(&d2);
            let ov_path = tmp.path().join("overlap.pkg");
            fs::write(&ov_path, &overlap_pkg).unwrap();
            let mut f = File::open(&ov_path).unwrap();
            assert!(validate_installer_binary_structure(
                &mut f,
                overlap_pkg.len() as u64,
                "ov.pkg"
            )
            .is_err());
        }

        // 6. Strict binary MIME rejection occurs before creating updates_dir/stage_dir
        {
            let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
            let app = test_application(tmp.path());
            let (asset_name, payload_bytes) = build_valid_host_installer_bytes();
            let sha_hex = format!("{:x}", Sha256::digest(&payload_bytes));
            let xml_server = spawn_once_http_server(
                "200 OK",
                vec![("Content-Type", "text/xml; charset=utf-8".to_owned())],
                payload_bytes.clone(),
                true,
            );
            let meta_url = spawn_metadata_server(
                "v0.2.0",
                asset_name,
                &format!("{xml_server}/{asset_name}"),
                &sha_hex,
                payload_bytes.len(),
            );
            let isolated_data = tmp.path().join("mime-reject-data");
            let flag = AtomicBool::new(false);
            let err = download_and_apply_app_update_inner(
                &app,
                &isolated_data,
                "0.1.0-beta.0",
                &AppUpdateInstallRequest {
                    version: "v0.2.0".to_owned(),
                    attempt_id: None,
                    asset_name: None,
                    expected_sha256: None,
                    launch_after_download: Some(false),
                },
                &meta_url,
                &flag,
                true,
                1024 * 1024,
            )
            .unwrap_err();
            assert!(err.contains("UPDATE_UNEXPECTED_CONTENT_TYPE"));
            assert!(!isolated_data.join("updates").exists());
        }

        // 7. OS proxy discovery supports SOCKS5 fallback (normalized to socks5h://) and scopes cleanly by protocol + ProxyOverride
        let mac_socks_only =
            "<dictionary> {\n  SOCKSEnable : 1\n  SOCKSProxy : 127.0.0.1\n  SOCKSPort : 1080\n}";
        assert_eq!(
            parse_macos_scutil_proxy_output(mac_socks_only, "https", "github.com", 443).as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );
        let win_socks_only = "HKEY_CURRENT_USER\\...\n    ProxyEnable REG_DWORD 0x1\n    ProxyServer REG_SZ socks=127.0.0.1:1080\n";
        assert_eq!(
            parse_windows_registry_proxy_output(win_socks_only, "https", "github.com", 443)
                .as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );
        let win_http_only = "HKEY_CURRENT_USER\\...\n    ProxyEnable REG_DWORD 0x1\n    ProxyServer REG_SZ http=127.0.0.1:8080\n    ProxyOverride REG_SZ <local>;api.*\n";
        assert_eq!(
            parse_windows_registry_proxy_output(win_http_only, "https", "github.com", 443),
            None
        );
        assert_eq!(
            parse_windows_registry_proxy_output(win_http_only, "http", "intranet", 80),
            None
        );
        assert_eq!(
            parse_windows_registry_proxy_output(win_http_only, "http", "api.github.com", 80),
            None
        );
        assert_eq!(
            parse_windows_registry_proxy_output(win_http_only, "http", "www.github.com", 80)
                .as_deref(),
            Some("http://127.0.0.1:8080")
        );

        // 8. SOCKS5 env proxy is supported (normalized to socks5h://), while unsupported schemes still fall back
        let socks_env =
            resolve_applicable_env_proxy_with_lookup("https", "api.github.com", 443, |k| match k {
                "ALL_PROXY" => Some("socks5://127.0.0.1:1080".to_owned()),
                "HTTP_PROXY" => Some("http://127.0.0.1:7890".to_owned()),
                _ => None,
            });
        assert_eq!(
            socks_env,
            EnvProxyDecision::Use("socks5h://127.0.0.1:1080".to_owned())
        );
        let fallback_http =
            resolve_applicable_env_proxy_with_lookup("https", "api.github.com", 443, |k| match k {
                "ALL_PROXY" => Some("socks4://127.0.0.1:1080".to_owned()),
                "HTTP_PROXY" => Some("http://127.0.0.1:7890".to_owned()),
                _ => None,
            });
        assert_eq!(
            fallback_http,
            EnvProxyDecision::Use("http://127.0.0.1:7890".to_owned())
        );

        // 9. MSI extended strings consume 1 logical string ID (not 2) in _StringPool
        {
            let make_ext_msi = |table_ref_id: u16| -> Vec<u8> {
                let cursor = std::io::Cursor::new(Vec::new());
                let mut comp = cfb::CompoundFile::create(cursor).unwrap();
                comp.create_stream("/\u{0005}SummaryInformation")
                    .unwrap()
                    .write_all(&build_valid_msi_summary_stream())
                    .unwrap();
                // 4B header + 8B extended string (id 1, len=8) + 4B normal string (id 2, len=4)
                let mut pool = vec![0u8; 16];
                pool[4..6].copy_from_slice(&0u16.to_le_bytes()); // lo = 0 -> extended
                pool[6..8].copy_from_slice(&1u16.to_le_bytes()); // refs = 1
                pool[8..12].copy_from_slice(&8u32.to_le_bytes()); // ext_len = 8
                pool[12..14].copy_from_slice(&4u16.to_le_bytes()); // id 2 len = 4
                pool[14..16].copy_from_slice(&1u16.to_le_bytes()); // refs = 1
                let str_data = b"PropertyName".to_vec(); // 8 + 4 = 12 bytes
                let tables = table_ref_id.to_le_bytes().to_vec();
                let mut cols = [0u8; 8];
                cols[0..2].copy_from_slice(&1u16.to_le_bytes());
                cols[2..4].copy_from_slice(&0x8001u16.to_le_bytes());
                cols[4..6].copy_from_slice(&2u16.to_le_bytes());
                cols[6..8].copy_from_slice(&0x8F00u16.to_le_bytes());
                for (name, bytes) in [
                    ("_StringPool", pool),
                    ("_StringData", str_data),
                    ("_Tables", tables),
                    ("_Columns", cols.to_vec()),
                ] {
                    comp.create_stream(format!("/{}", encode_msi_stream_name(name)))
                        .unwrap()
                        .write_all(&bytes)
                        .unwrap();
                }
                comp.flush().unwrap();
                let mut raw = comp.into_inner().into_inner();
                let sshift = u16::from_le_bytes([raw[30], raw[31]]);
                let ssize = 1usize << sshift;
                let fdir = u32::from_le_bytes([raw[48], raw[49], raw[50], raw[51]]) as usize;
                let doff = (1 + fdir) * ssize;
                let clsid: [u8; 16] = [
                    0x84, 0x10, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00,
                    0x00, 0x00, 0x46,
                ];
                raw[doff + 80..doff + 96].copy_from_slice(&clsid);
                raw
            };
            let bad_ext_raw = make_ext_msi(3); // Only 2 logical string IDs exist!
            let bad_ext_path = tmp.path().join("ext_bad_id3.msi");
            fs::write(&bad_ext_path, &bad_ext_raw).unwrap();
            let mut f = File::open(&bad_ext_path).unwrap();
            assert!(validate_installer_binary_structure(
                &mut f,
                bad_ext_raw.len() as u64,
                "bad.msi"
            )
            .is_err());

            let good_ext_raw = make_ext_msi(1);
            let good_ext_path = tmp.path().join("ext_good_id1.msi");
            fs::write(&good_ext_path, &good_ext_raw).unwrap();
            let mut f = File::open(&good_ext_path).unwrap();
            validate_installer_binary_structure(&mut f, good_ext_raw.len() as u64, "good.msi")
                .expect("extended MSI string with logical IDs 1..=2 must pass");
        }

        // 10. PE overlays must not pass on marker bytes alone (bare PK\\x03\\x04 and Inno Setup string rejected; real ZIP EOCD+CD accepted)
        {
            let pe_hdr_len = headers_size + sec_size;
            let mut bare_pk = vec![0u8; pe_hdr_len + 64];
            bare_pk[..pe_hdr_len].copy_from_slice(&base_pe[..pe_hdr_len]);
            bare_pk[pe_hdr_len..pe_hdr_len + 4].copy_from_slice(b"PK\x03\x04");
            let p_bare_pk = tmp.path().join("bare_pk.exe");
            fs::write(&p_bare_pk, &bare_pk).unwrap();
            let mut f = File::open(&p_bare_pk).unwrap();
            assert!(
                validate_installer_binary_structure(&mut f, bare_pk.len() as u64, "bad.exe")
                    .is_err()
            );

            let mut bare_inno = vec![0u8; pe_hdr_len + 64];
            bare_inno[..pe_hdr_len].copy_from_slice(&base_pe[..pe_hdr_len]);
            bare_inno[pe_hdr_len..pe_hdr_len + 10].copy_from_slice(b"Inno Setup");
            let p_bare_inno = tmp.path().join("bare_inno.exe");
            fs::write(&p_bare_inno, &bare_inno).unwrap();
            let mut f = File::open(&p_bare_inno).unwrap();
            assert!(
                validate_installer_binary_structure(&mut f, bare_inno.len() as u64, "bad.exe")
                    .is_err()
            );

            // Real minimal ZIP overlay (LFH "a.bin" + CD header + EOCD)
            let fname = b"a.bin";
            let payload = b"hi";
            let mut zip_ov = Vec::new();
            // LFH (30 + 5)
            zip_ov.extend_from_slice(b"PK\x03\x04");
            zip_ov.extend_from_slice(&20u16.to_le_bytes()); // version needed
            zip_ov.extend_from_slice(&0u16.to_le_bytes()); // flags
            zip_ov.extend_from_slice(&0u16.to_le_bytes()); // method
            zip_ov.extend_from_slice(&0u32.to_le_bytes()); // time/date
            zip_ov.extend_from_slice(&0u32.to_le_bytes()); // crc
            zip_ov.extend_from_slice(&(payload.len() as u32).to_le_bytes()); // comp
            zip_ov.extend_from_slice(&(payload.len() as u32).to_le_bytes()); // uncomp
            zip_ov.extend_from_slice(&(fname.len() as u16).to_le_bytes());
            zip_ov.extend_from_slice(&0u16.to_le_bytes());
            zip_ov.extend_from_slice(fname);
            zip_ov.extend_from_slice(payload);
            let cd_off = zip_ov.len() as u32;
            // CD entry (46 + 5)
            zip_ov.extend_from_slice(b"PK\x01\x02");
            zip_ov.extend_from_slice(&20u16.to_le_bytes());
            zip_ov.extend_from_slice(&20u16.to_le_bytes());
            zip_ov.extend_from_slice(&0u16.to_le_bytes());
            zip_ov.extend_from_slice(&0u16.to_le_bytes());
            zip_ov.extend_from_slice(&0u32.to_le_bytes());
            zip_ov.extend_from_slice(&0u32.to_le_bytes());
            zip_ov.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            zip_ov.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            zip_ov.extend_from_slice(&(fname.len() as u16).to_le_bytes());
            zip_ov.extend_from_slice(&0u16.to_le_bytes());
            zip_ov.extend_from_slice(&0u16.to_le_bytes());
            zip_ov.extend_from_slice(&0u16.to_le_bytes());
            zip_ov.extend_from_slice(&0u16.to_le_bytes());
            zip_ov.extend_from_slice(&0u32.to_le_bytes());
            zip_ov.extend_from_slice(&0u32.to_le_bytes());
            zip_ov.extend_from_slice(fname);
            let cd_size = (zip_ov.len() as u32) - cd_off;
            // EOCD (22)
            zip_ov.extend_from_slice(b"PK\x05\x06");
            zip_ov.extend_from_slice(&0u16.to_le_bytes());
            zip_ov.extend_from_slice(&0u16.to_le_bytes());
            zip_ov.extend_from_slice(&1u16.to_le_bytes());
            zip_ov.extend_from_slice(&1u16.to_le_bytes());
            zip_ov.extend_from_slice(&cd_size.to_le_bytes());
            zip_ov.extend_from_slice(&cd_off.to_le_bytes());
            zip_ov.extend_from_slice(&0u16.to_le_bytes());

            let mut pe_zip = Vec::with_capacity(pe_hdr_len + zip_ov.len());
            pe_zip.extend_from_slice(&base_pe[..pe_hdr_len]);
            pe_zip.extend_from_slice(&zip_ov);
            let p_good_zip = tmp.path().join("good_zip.exe");
            fs::write(&p_good_zip, &pe_zip).unwrap();
            let mut f = File::open(&p_good_zip).unwrap();
            validate_installer_binary_structure(&mut f, pe_zip.len() as u64, "good_zip.exe")
                .expect("PE with valid ZIP EOCD+CD overlay must pass");

            // 99-byte forged ZIP declaring 4 GiB payload or 65535B filename in CD must be rejected
            let mut forged_giant_zip = pe_zip.clone();
            let giant_cd_comp = pe_hdr_len + (cd_off as usize) + 20;
            forged_giant_zip[giant_cd_comp..giant_cd_comp + 4]
                .copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
            let p_giant_zip = tmp.path().join("giant_zip.exe");
            fs::write(&p_giant_zip, &forged_giant_zip).unwrap();
            let mut f = File::open(&p_giant_zip).unwrap();
            assert!(validate_installer_binary_structure(
                &mut f,
                forged_giant_zip.len() as u64,
                "giant_zip.exe"
            )
            .is_err());

            let mut forged_name_zip = pe_zip.clone();
            let cd_name_off = pe_hdr_len + (cd_off as usize) + 28;
            forged_name_zip[cd_name_off..cd_name_off + 2].copy_from_slice(&u16::MAX.to_le_bytes());
            let p_name_zip = tmp.path().join("giant_name_zip.exe");
            fs::write(&p_name_zip, &forged_name_zip).unwrap();
            let mut f = File::open(&p_name_zip).unwrap();
            assert!(validate_installer_binary_structure(
                &mut f,
                forged_name_zip.len() as u64,
                "giant_name_zip.exe"
            )
            .is_err());

            // Non-zero CD disk_start (+34), ZIP64 uncomp_size sentinel (+24), and mismatched CD bit-3 vs LFH flags rejected
            let mut disk_zip = pe_zip.clone();
            let cd_disk_off = pe_hdr_len + (cd_off as usize) + 34;
            disk_zip[cd_disk_off..cd_disk_off + 2].copy_from_slice(&1u16.to_le_bytes());
            let p_disk_zip = tmp.path().join("disk_zip.exe");
            fs::write(&p_disk_zip, &disk_zip).unwrap();
            let mut f = File::open(&p_disk_zip).unwrap();
            assert!(
                validate_installer_binary_structure(&mut f, disk_zip.len() as u64, "disk.exe")
                    .is_err()
            );

            let mut uncomp_zip = pe_zip.clone();
            let cd_uncomp_off = pe_hdr_len + (cd_off as usize) + 24;
            uncomp_zip[cd_uncomp_off..cd_uncomp_off + 4]
                .copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
            let p_uncomp_zip = tmp.path().join("uncomp_zip.exe");
            fs::write(&p_uncomp_zip, &uncomp_zip).unwrap();
            let mut f = File::open(&p_uncomp_zip).unwrap();
            assert!(validate_installer_binary_structure(
                &mut f,
                uncomp_zip.len() as u64,
                "uncomp.exe"
            )
            .is_err());

            let mut bit3_zip = pe_zip.clone();
            let cd_flags_off = pe_hdr_len + (cd_off as usize) + 8;
            bit3_zip[cd_flags_off..cd_flags_off + 2].copy_from_slice(&0x0008u16.to_le_bytes());
            bit3_zip[pe_hdr_len + 18..pe_hdr_len + 22]
                .copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
            let p_bit3_zip = tmp.path().join("bit3_zip.exe");
            fs::write(&p_bit3_zip, &bit3_zip).unwrap();
            let mut f = File::open(&p_bit3_zip).unwrap();
            assert!(
                validate_installer_binary_structure(&mut f, bit3_zip.len() as u64, "bit3.exe")
                    .is_err()
            );

            // Malformed ZIP containing embedded NSIS header inside stored payload with CD disk_start=1 must be rejected strictly
            let nsis_payload = build_nsis_overlay(64);
            let mut smuggled_zip = Vec::new();
            smuggled_zip.extend_from_slice(b"PK\x03\x04");
            smuggled_zip.extend_from_slice(&20u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u32.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u32.to_le_bytes());
            smuggled_zip.extend_from_slice(&(nsis_payload.len() as u32).to_le_bytes());
            smuggled_zip.extend_from_slice(&(nsis_payload.len() as u32).to_le_bytes());
            smuggled_zip.extend_from_slice(&(fname.len() as u16).to_le_bytes());
            smuggled_zip.extend_from_slice(&0u16.to_le_bytes());
            smuggled_zip.extend_from_slice(fname);
            smuggled_zip.extend_from_slice(&nsis_payload);
            let smuggled_cd_off = smuggled_zip.len() as u32;
            smuggled_zip.extend_from_slice(b"PK\x01\x02");
            smuggled_zip.extend_from_slice(&20u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&20u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u32.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u32.to_le_bytes());
            smuggled_zip.extend_from_slice(&(nsis_payload.len() as u32).to_le_bytes());
            smuggled_zip.extend_from_slice(&(nsis_payload.len() as u32).to_le_bytes());
            smuggled_zip.extend_from_slice(&(fname.len() as u16).to_le_bytes());
            smuggled_zip.extend_from_slice(&0u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&1u16.to_le_bytes()); // disk_start = 1 (invalid!)
            smuggled_zip.extend_from_slice(&0u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u32.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u32.to_le_bytes());
            smuggled_zip.extend_from_slice(fname);
            let smuggled_cd_size = (smuggled_zip.len() as u32) - smuggled_cd_off;
            smuggled_zip.extend_from_slice(b"PK\x05\x06");
            smuggled_zip.extend_from_slice(&0u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&1u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&1u16.to_le_bytes());
            smuggled_zip.extend_from_slice(&smuggled_cd_size.to_le_bytes());
            smuggled_zip.extend_from_slice(&smuggled_cd_off.to_le_bytes());
            smuggled_zip.extend_from_slice(&0u16.to_le_bytes());

            let mut pe_smuggled = Vec::with_capacity(pe_hdr_len + smuggled_zip.len());
            pe_smuggled.extend_from_slice(&base_pe[..pe_hdr_len]);
            pe_smuggled.extend_from_slice(&smuggled_zip);
            let p_smuggled = tmp.path().join("smuggled_zip.exe");
            fs::write(&p_smuggled, &pe_smuggled).unwrap();
            let mut f = File::open(&p_smuggled).unwrap();
            assert!(validate_installer_binary_structure(
                &mut f,
                pe_smuggled.len() as u64,
                "smuggled.exe"
            )
            .is_err());
        }
    }

    fn reserve_closed_loopback_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        port
    }

    #[cfg(any(windows, target_os = "macos"))]
    struct TestProxyRoute {
        path_needle: String,
        status: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn spawn_test_http_proxy_server(routes: Vec<TestProxyRoute>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind proxy listener");
        let addr = listener.local_addr().expect("proxy addr");
        std::thread::spawn(move || {
            for _ in 0..routes.len() {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    let _ = reader.read_line(&mut req_line);
                    let mut header_line = String::new();
                    while reader.read_line(&mut header_line).unwrap_or(0) > 0 {
                        if header_line == "\r\n" || header_line == "\n" {
                            break;
                        }
                        header_line.clear();
                    }
                    let matched = routes
                        .iter()
                        .find(|route| req_line.contains(route.path_needle.as_str()));
                    if let Some(route) = matched {
                        let mut head = format!(
                            "HTTP/1.1 {}\r\nContent-Length: {}\r\n",
                            route.status,
                            route.body.len()
                        );
                        for (k, v) in &route.headers {
                            head.push_str(&format!("{k}: {v}\r\n"));
                        }
                        head.push_str("Connection: close\r\n\r\n");
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&route.body);
                        let _ = stream.flush();
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
            }
        });
        format!("http://127.0.0.1:{}", addr.port())
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn direct_mode_falls_back_to_system_proxy_for_release_check_and_installer_download() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("upd-direct-proxy-fallback");
        let app = test_application(tmp.path());
        let mut direct_settings = app.0.get_network_settings().expect("get network settings");
        direct_settings.global_mode = Some(insar_core::GlobalProxyMode::Direct);
        direct_settings.proxy_enabled = false;
        direct_settings.proxy_url.clear();
        app.0
            .save_network_settings(&direct_settings)
            .expect("save direct proxy mode");

        let (asset_name, payload_bytes) = build_valid_host_installer_bytes();
        let expected_sha = format!("{:x}", Sha256::digest(&payload_bytes));
        let dead_port = reserve_closed_loopback_port();
        let dead_meta_url =
            format!("http://127.0.0.1:{dead_port}/repos/hhanmj/EOStage/releases/latest");
        let dead_asset_url = format!("http://127.0.0.1:{dead_port}/{asset_name}");

        let meta_json = serde_json::json!({
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
            "published_at": "2026-12-01T10:00:00Z",
            "body": "## Updates\n- System proxy fallback",
            "assets": [{
                "name": asset_name,
                "browser_download_url": dead_asset_url,
                "digest": format!("sha256:{expected_sha}"),
                "size": payload_bytes.len()
            }]
        });

        let proxy_url = spawn_test_http_proxy_server(vec![
            TestProxyRoute {
                path_needle: "/repos/hhanmj/EOStage/releases/latest".to_owned(),
                status: "200 OK".to_owned(),
                headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
                body: serde_json::to_vec(&meta_json).unwrap(),
            },
            TestProxyRoute {
                path_needle: "/repos/hhanmj/EOStage/releases/latest".to_owned(),
                status: "200 OK".to_owned(),
                headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
                body: serde_json::to_vec(&meta_json).unwrap(),
            },
            TestProxyRoute {
                path_needle: format!("/{asset_name}"),
                status: "200 OK".to_owned(),
                headers: vec![(
                    "Content-Type".to_owned(),
                    "application/octet-stream".to_owned(),
                )],
                body: payload_bytes.clone(),
            },
        ]);
        let proxy_lookup = SystemProxyLookup::Fixed(Some(proxy_url.clone()));

        // 1. Metadata check in Direct mode fails direct connect -> retries once via System Proxy
        let (check_res, _) = check_latest_release_from_url_inner(
            &app,
            "0.1.4",
            &dead_meta_url,
            Instant::now() + METADATA_CHECK_TIMEOUT,
            true,
            true,
            &proxy_lookup,
            None,
        );
        assert_eq!(check_res.status, "update_available");
        assert!(check_res.has_update);
        assert_eq!(check_res.latest_version.as_deref(), Some("v0.2.0"));

        // 2. Installer download in Direct mode fails direct connect -> retries once via System Proxy and verifies SHA-256 + binary structure
        let flag = AtomicBool::new(false);
        let install_res = download_and_apply_app_update_inner_with_resolver(
            &app,
            tmp.path(),
            "0.1.4",
            &AppUpdateInstallRequest {
                version: "v0.2.0".to_owned(),
                attempt_id: None,
                asset_name: Some(asset_name.to_owned()),
                expected_sha256: Some(expected_sha.clone()),
                launch_after_download: Some(false),
            },
            &dead_meta_url,
            &flag,
            true,
            true,
            MAX_INSTALLER_BYTES,
            &proxy_lookup,
        )
        .expect("Direct mode must fall back to system proxy for installer download");
        assert_eq!(install_res.sha256, expected_sha);
        assert_eq!(install_res.size_bytes, payload_bytes.len() as u64);
        assert!(!install_res.launched);
        assert!(!install_res.should_exit);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn direct_mode_proxy_fallback_respects_manual_mode_ssrf_and_sha256_invariants() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("upd-proxy-fallback-neg");
        let app = test_application(tmp.path());
        let dead_port = reserve_closed_loopback_port();
        let dead_meta_url =
            format!("http://127.0.0.1:{dead_port}/repos/hhanmj/EOStage/releases/latest");
        let (asset_name, payload_bytes) = build_valid_host_installer_bytes();
        let expected_sha = format!("{:x}", Sha256::digest(&payload_bytes));

        // Working system proxy server that would succeed IF wrongly invoked in Manual mode
        let working_proxy = spawn_test_http_proxy_server(vec![TestProxyRoute {
            path_needle: "/repos/hhanmj/EOStage/releases/latest".to_owned(),
            status: "200 OK".to_owned(),
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: serde_json::to_vec(&serde_json::json!({
                "tag_name": "v0.9.9",
                "html_url": "https://github.com/hhanmj/EOStage/releases/tag/v0.9.9",
                "assets": []
            }))
            .unwrap(),
        }]);

        // 1. Manual proxy mode pointing to dead port must NOT silently bypass to System Proxy
        let dead_manual_port = reserve_closed_loopback_port();
        let mut manual_settings = app.0.get_network_settings().expect("get network settings");
        manual_settings.global_mode = Some(insar_core::GlobalProxyMode::Manual);
        manual_settings.proxy_enabled = true;
        manual_settings.proxy_url = format!("http://127.0.0.1:{dead_manual_port}");
        app.0
            .save_network_settings(&manual_settings)
            .expect("save manual proxy mode");
        let manual_res = check_latest_release_from_url_inner(
            &app,
            "0.1.4",
            &dead_meta_url,
            Instant::now() + Duration::from_secs(3),
            true,
            true,
            &SystemProxyLookup::Fixed(Some(working_proxy.clone())),
            None,
        )
        .0;
        assert_eq!(manual_res.status, "offline_error");

        // 2. Direct mode with no system proxy configured fails cleanly with offline_error
        let mut direct_settings = app.0.get_network_settings().expect("get network settings");
        direct_settings.global_mode = Some(insar_core::GlobalProxyMode::Direct);
        direct_settings.proxy_enabled = false;
        direct_settings.proxy_url.clear();
        app.0
            .save_network_settings(&direct_settings)
            .expect("save direct proxy mode");
        let no_proxy_res = check_latest_release_from_url_inner(
            &app,
            "0.1.4",
            &dead_meta_url,
            Instant::now() + Duration::from_secs(3),
            true,
            true,
            &SystemProxyLookup::Fixed(None),
            None,
        )
        .0;
        assert_eq!(no_proxy_res.status, "offline_error");

        // 3. Even when Direct mode falls back to system proxy, tampered SHA-256 payload is still rejected
        let tampered_payload = vec![0x4D, 0x5A, 0x90, 0x00];
        let meta_json = serde_json::json!({
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
            "assets": [{
                "name": asset_name,
                "browser_download_url": format!("http://127.0.0.1:{dead_port}/{asset_name}"),
                "digest": format!("sha256:{expected_sha}"),
                "size": payload_bytes.len()
            }]
        });
        let tampered_proxy = spawn_test_http_proxy_server(vec![
            TestProxyRoute {
                path_needle: "/repos/hhanmj/EOStage/releases/latest".to_owned(),
                status: "200 OK".to_owned(),
                headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
                body: serde_json::to_vec(&meta_json).unwrap(),
            },
            TestProxyRoute {
                path_needle: format!("/{asset_name}"),
                status: "200 OK".to_owned(),
                headers: vec![(
                    "Content-Type".to_owned(),
                    "application/octet-stream".to_owned(),
                )],
                body: tampered_payload,
            },
        ]);
        let flag = AtomicBool::new(false);
        let sha_err = download_and_apply_app_update_inner_with_resolver(
            &app,
            tmp.path(),
            "0.1.4",
            &AppUpdateInstallRequest {
                version: "v0.2.0".to_owned(),
                attempt_id: None,
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &dead_meta_url,
            &flag,
            true,
            true,
            MAX_INSTALLER_BYTES,
            &SystemProxyLookup::Fixed(Some(tampered_proxy)),
        )
        .unwrap_err();
        assert!(
            sha_err.contains("UPDATE_TRUNCATED_DOWNLOAD")
                || sha_err.contains("UPDATE_SHA256_MISMATCH"),
            "unexpected err: {sha_err}"
        );
    }

    #[test]
    fn install_outcome_meta_sets_should_exit_for_windows_and_clean_hint_for_macos() {
        let (win_exit, win_msg) =
            build_install_outcome_meta("windows_installer", true, "EOStage_0.2.0_x64-setup.exe");
        assert!(win_exit);
        assert!(win_msg.contains("自动退出"));

        let (mac_exit, mac_msg) =
            build_install_outcome_meta("macos_installer", true, "EOStage_0.2.0_aarch64.dmg");
        assert!(!mac_exit);
        assert_eq!(mac_msg, "已打开安装包，请拖入「应用程序」替换并重新启动");

        let (not_launched_exit, not_launched_msg) =
            build_install_outcome_meta("windows_installer", false, "EOStage_0.2.0_x64-setup.exe");
        assert!(!not_launched_exit);
        assert!(not_launched_msg.contains("保存至本地"));

        // Ensure `should_exit` defaults to false when deserialized from older payloads
        let parsed: AppUpdateInstallResult = serde_json::from_str(
            r#"{"downloaded_path":"p","sha256":"a","size_bytes":1,"launched":true,"install_strategy":"macos_installer","message_zh":"ok"}"#,
        )
        .expect("deserialize AppUpdateInstallResult");
        assert!(!parsed.should_exit);
    }

    fn spawn_counting_proxy_server(
        max_accepts: usize,
    ) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind counting proxy");
        let addr = listener.local_addr().expect("proxy addr");
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        std::thread::spawn(move || {
            let _ = listener.set_nonblocking(false);
            for _ in 0..max_accepts {
                if let Ok((mut stream, _)) = listener.accept() {
                    hits_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    // Drain the HTTP request headers before responding and closing so
                    // Windows Winsock emits a graceful FIN instead of aborting with TCP RST
                    // due to unread data remaining in the receive buffer.
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    {
                        let mut reader = std::io::BufReader::new(&mut stream);
                        let mut line = String::new();
                        while reader.read_line(&mut line).unwrap_or(0) > 0 {
                            if line == "\r\n" || line == "\n" {
                                break;
                            }
                            line.clear();
                        }
                    }
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    );
                    let _ = stream.flush();
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                }
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), hits)
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn non_transport_errors_do_not_trigger_system_proxy_fallback() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        // Typed DirectFetchError & reqwest::Error predicate checks
        assert!(DirectFetchError::RetryableTransport("dns".to_owned()).is_retryable());
        assert!(
            !DirectFetchError::Terminal("SSRF_FORBIDDEN_RESOLVED_IP".to_owned()).is_retryable()
        );
        assert!(!DirectFetchError::from("磁盘写入失败".to_owned()).is_retryable());

        // Real reqwest::Error variants: builder / redirect / status / decode must NEVER be retryable
        let builder_client = reqwest::blocking::Client::builder()
            .redirect(Policy::limited(0))
            .build()
            .unwrap();
        let builder_err = builder_client.get("http://[invalid").build().unwrap_err();
        assert!(builder_err.is_builder());
        assert!(!is_retryable_reqwest_transport_error(&builder_err));
        assert!(!classify_reqwest_direct_error(
            &builder_err,
            Instant::now() - Duration::from_secs(1),
            "UPDATE_CHECK_TIMEOUT",
        )
        .is_retryable());

        let status_listener = TcpListener::bind("127.0.0.1:0").expect("bind status server");
        let status_port = status_listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..3 {
                if let Ok((mut stream, _)) = status_listener.accept() {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf);
                    let req = String::from_utf8_lossy(&buf);
                    if req.contains("GET /redir") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else if req.contains("GET /bad-json") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 8\r\nConnection: close\r\n\r\nnot-json",
                        );
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 500 Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
            }
        });

        let redir_err = builder_client
            .get(format!("http://127.0.0.1:{status_port}/redir"))
            .send()
            .unwrap_err();
        assert!(redir_err.is_redirect());
        assert!(!is_retryable_reqwest_transport_error(&redir_err));

        let status_err = builder_client
            .get(format!("http://127.0.0.1:{status_port}/err"))
            .send()
            .unwrap()
            .error_for_status()
            .unwrap_err();
        assert!(status_err.is_status());
        assert!(!is_retryable_reqwest_transport_error(&status_err));

        let decode_err = builder_client
            .get(format!("http://127.0.0.1:{status_port}/bad-json"))
            .send()
            .unwrap()
            .json::<serde_json::Value>()
            .unwrap_err();
        assert!(decode_err.is_decode());
        assert!(!is_retryable_reqwest_transport_error(&decode_err));

        let closed_port = reserve_closed_loopback_port();
        let connect_err = builder_client
            .get(format!("http://127.0.0.1:{closed_port}/"))
            .send()
            .unwrap_err();
        assert!(connect_err.is_connect());
        assert!(is_retryable_reqwest_transport_error(&connect_err));
        assert!(classify_reqwest_direct_error(
            &connect_err,
            Instant::now() + Duration::from_secs(5),
            "UPDATE_CHECK_TIMEOUT",
        )
        .is_retryable());

        let tmp = TestTempDir::new("upd-no-proxy-non-transport");
        let app = test_application(tmp.path());
        let mut direct_settings = app.0.get_network_settings().expect("get network settings");
        direct_settings.global_mode = Some(insar_core::GlobalProxyMode::Direct);
        direct_settings.proxy_enabled = false;
        direct_settings.proxy_url.clear();
        app.0
            .save_network_settings(&direct_settings)
            .expect("save direct mode");

        // 1. Malformed redirect Location on direct metadata check must NOT fall back to system proxy
        let bad_redir_listener = TcpListener::bind("127.0.0.1:0").expect("bind redir server");
        let bad_redir_port = bad_redir_listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = bad_redir_listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: http://[::1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        let (proxy_url, proxy_hits) = spawn_counting_proxy_server(2);
        let redir_url =
            format!("http://127.0.0.1:{bad_redir_port}/repos/hhanmj/EOStage/releases/latest");
        let redir_res = check_latest_release_from_url_inner(
            &app,
            "0.1.4",
            &redir_url,
            Instant::now() + Duration::from_secs(3),
            true,
            true,
            &SystemProxyLookup::Fixed(Some(proxy_url.clone())),
            None,
        )
        .0;
        assert_eq!(redir_res.status, "offline_error");
        assert_eq!(
            proxy_hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "malformed redirect must not retry via system proxy"
        );

        // 2. Local disk I/O error during installer staging must NOT fall back to system proxy
        let (asset_name, payload_bytes) = build_valid_host_installer_bytes();
        let expected_sha = format!("{:x}", Sha256::digest(&payload_bytes));
        let asset_listener = TcpListener::bind("127.0.0.1:0").expect("bind asset server");
        let asset_port = asset_listener.local_addr().unwrap().port();
        let meta_listener = TcpListener::bind("127.0.0.1:0").expect("bind meta server");
        let meta_port = meta_listener.local_addr().unwrap().port();
        let asset_url = format!("http://127.0.0.1:{asset_port}/{asset_name}");
        let meta_url = format!("http://127.0.0.1:{meta_port}/repos/hhanmj/EOStage/releases/latest");
        let meta_body = serde_json::to_vec(&serde_json::json!({
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
            "assets": [{
                "name": asset_name,
                "browser_download_url": asset_url,
                "digest": format!("sha256:{expected_sha}"),
                "size": payload_bytes.len()
            }]
        }))
        .unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = meta_listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    meta_body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&meta_body);
            }
        });
        let payload_clone = payload_bytes.clone();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = asset_listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload_clone.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&payload_clone);
            }
        });

        // Point app_data_dir at a regular file so creating the updates directory fails with a disk I/O error.
        let blocking_file = tmp.path().join("not-a-directory");
        fs::write(&blocking_file, b"blocked").expect("create blocking file");
        let flag = AtomicBool::new(false);
        let disk_err = download_and_apply_app_update_inner_with_resolver(
            &app,
            &blocking_file,
            "0.1.4",
            &AppUpdateInstallRequest {
                version: "v0.2.0".to_owned(),
                attempt_id: None,
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &meta_url,
            &flag,
            true,
            true,
            MAX_INSTALLER_BYTES,
            &SystemProxyLookup::Fixed(Some(proxy_url)),
        )
        .unwrap_err();
        assert!(
            disk_err.contains("读取路径属性失败")
                || disk_err.contains("创建更新目录失败")
                || disk_err.contains("暂存目录")
                || disk_err.contains("Not a directory"),
            "unexpected disk err: {disk_err}"
        );
        assert_eq!(
            proxy_hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "local disk error must not retry via system proxy"
        );
    }

    #[test]
    fn verified_release_cache_ignores_out_of_order_and_offline_updates() {
        let mut state = VerifiedReleaseCacheState::default();
        let older_seq = 1;
        let newer_seq = 2;
        let newer_record = VerifiedReleaseRecord {
            tag_name: "v9.9.9".to_owned(),
            normalized_version: "9.9.9".to_owned(),
            asset: SelectedInstallerAsset {
                asset_name: "EOStage_9.9.9_x64-setup.exe".to_owned(),
                download_url: concat!(
                    "https://",
                    "github.com",
                    "/hhanmj/EOStage/releases/download/v9.9.9/EOStage_9.9.9_x64-setup.exe"
                )
                .to_owned(),
                gitcode_download_url: None,
                github_download_url: Some(
                    concat!(
                        "https://",
                        "github.com",
                        "/hhanmj/EOStage/releases/download/v9.9.9/EOStage_9.9.9_x64-setup.exe"
                    )
                    .to_owned(),
                ),
                sha256: Some("a".repeat(64)),
                size_bytes: Some(1024),
                install_strategy: "windows_installer".to_owned(),
            },
            fetched_at: Instant::now(),
        };
        update_verified_release_cache_state(
            &mut state,
            newer_seq,
            "update_available",
            true,
            Some(newer_record.clone()),
        );
        // Out-of-order older completion reporting up_to_date must not clear newer record
        update_verified_release_cache_state(&mut state, older_seq, "up_to_date", false, None);
        assert_eq!(
            state.record.as_ref().map(|r| r.tag_name.as_str()),
            Some("v9.9.9")
        );
        // Transient offline_error even with higher sequence must not clear verified record
        update_verified_release_cache_state(&mut state, 3, "offline_error", false, None);
        assert_eq!(
            state.record.as_ref().map(|r| r.tag_name.as_str()),
            Some("v9.9.9")
        );
        // Definitive newer up_to_date clears cache
        update_verified_release_cache_state(&mut state, 4, "up_to_date", false, None);
        assert!(state.record.is_none());
    }

    #[test]
    fn verified_release_cache_unverified_newer_release_clears_stale_and_blocks_older_seq() {
        let mut state = VerifiedReleaseCacheState::default();
        let stale_old_in_flight_seq = 1;
        let seed_seq = 2;
        let newer_unverified_seq = 3;
        let stale_record = VerifiedReleaseRecord {
            tag_name: "v9.9.8".to_owned(),
            normalized_version: "9.9.8".to_owned(),
            asset: SelectedInstallerAsset {
                asset_name: "EOStage_9.9.8_x64-setup.exe".to_owned(),
                download_url: concat!(
                    "https://",
                    "github.com",
                    "/hhanmj/EOStage/releases/download/v9.9.8/EOStage_9.9.8_x64-setup.exe"
                )
                .to_owned(),
                gitcode_download_url: None,
                github_download_url: Some(
                    concat!(
                        "https://",
                        "github.com",
                        "/hhanmj/EOStage/releases/download/v9.9.8/EOStage_9.9.8_x64-setup.exe"
                    )
                    .to_owned(),
                ),
                sha256: Some("b".repeat(64)),
                size_bytes: Some(2048),
                install_strategy: "windows_installer".to_owned(),
            },
            fetched_at: Instant::now(),
        };

        // Seed stale verified release record at seed_seq
        update_verified_release_cache_state(
            &mut state,
            seed_seq,
            "update_available",
            true,
            Some(stale_record.clone()),
        );
        // Newer release completes without a verified asset (e.g., digest missing -> verified=None)
        update_verified_release_cache_state(
            &mut state,
            newer_unverified_seq,
            "update_available",
            true,
            None,
        );
        assert!(
            state.record.is_none(),
            "newer unverified-asset release must clear previously cached installer metadata"
        );
        assert_eq!(state.latest_seq, newer_unverified_seq);

        // An older in-flight check finishing late must not repopulate the cleared cache
        update_verified_release_cache_state(
            &mut state,
            stale_old_in_flight_seq,
            "update_available",
            true,
            Some(stale_record),
        );
        assert!(
            state.record.is_none(),
            "older seq must not repopulate stale verified metadata after newer unverified result"
        );
    }

    #[test]
    fn windows_detached_spawn_falls_back_when_breakaway_is_denied() {
        let mut seen_flags = Vec::new();
        spawn_windows_detached_with(|flags| {
            seen_flags.push(flags);
            if flags & WIN_CREATE_BREAKAWAY_FROM_JOB != 0 {
                Err(std::io::Error::from_raw_os_error(WIN_ERROR_ACCESS_DENIED))
            } else {
                Ok(())
            }
        })
        .expect("fallback spawn without breakaway succeeds");
        assert_eq!(
            seen_flags,
            vec![
                WIN_DETACHED_PROCESS | WIN_CREATE_NEW_PROCESS_GROUP | WIN_CREATE_BREAKAWAY_FROM_JOB,
                WIN_DETACHED_PROCESS | WIN_CREATE_NEW_PROCESS_GROUP,
            ]
        );

        let mut err_flags = Vec::new();
        let fatal = spawn_windows_detached_with(|flags| {
            err_flags.push(flags);
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "missing installer",
            ))
        })
        .unwrap_err();
        assert_eq!(fatal.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(err_flags.len(), 1);
    }

    struct JoinableTestServer {
        port: u16,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl JoinableTestServer {
        fn stop_and_join(&mut self) {
            self.stop.store(true, Ordering::Release);
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], self.port));
            let _ = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(100));
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for JoinableTestServer {
        fn drop(&mut self) {
            self.stop_and_join();
        }
    }

    fn accept_one_cancellable(
        listener: &TcpListener,
        stop: &AtomicBool,
        deadline: Instant,
    ) -> Option<std::net::TcpStream> {
        loop {
            if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                return None;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    if stop.load(Ordering::Acquire) {
                        return None;
                    }
                    let _ = stream.set_nonblocking(false);
                    return Some(stream);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return None,
            }
        }
    }

    #[test]
    fn direct_mode_preserves_full_transfer_timeout_after_headers_arrive() {
        let tmp = TestTempDir::new("upd-direct-slow-body");
        let app = test_application(tmp.path());
        let mut direct_settings = app.0.get_network_settings().expect("get network settings");
        direct_settings.global_mode = Some(insar_core::GlobalProxyMode::Direct);
        direct_settings.proxy_enabled = false;
        direct_settings.proxy_url.clear();
        app.0
            .save_network_settings(&direct_settings)
            .expect("save direct mode");

        let slow_listener = TcpListener::bind("127.0.0.1:0").expect("bind slow body server");
        slow_listener
            .set_nonblocking(true)
            .expect("set nonblocking slow listener");
        let slow_port = slow_listener.local_addr().unwrap().port();
        let stop_slow = Arc::new(AtomicBool::new(false));
        let stop_slow_bg = Arc::clone(&stop_slow);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let probe_cap = Duration::from_millis(1200);
        let body_pause = Duration::from_millis(1600);
        let slow_handle = std::thread::spawn(move || {
            let _ = ready_tx.send(());
            let accept_deadline = Instant::now() + Duration::from_secs(10);
            if let Some(mut stream) =
                accept_one_cancellable(&slow_listener, &stop_slow_bg, accept_deadline)
            {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                if stop_slow_bg.load(Ordering::Acquire) {
                    return;
                }
                let part1 = b"part1-";
                let part2 = b"part2-done";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    part1.len() + part2.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(part1);
                let _ = stream.flush();
                // Sleep past the 1200ms direct connect/header probe cap while staying
                // well within the 10s full transfer deadline, checking stop_slow so early
                // test teardown never stalls.
                let pause_deadline = Instant::now() + body_pause;
                while Instant::now() < pause_deadline && !stop_slow_bg.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(25));
                }
                if !stop_slow_bg.load(Ordering::Acquire) {
                    let _ = stream.write_all(part2);
                    let _ = stream.flush();
                }
            }
        });
        let mut slow_server = JoinableTestServer {
            port: slow_port,
            stop: stop_slow,
            handle: Some(slow_handle),
        };
        ready_rx.recv().expect("slow body server ready");

        let (proxy_url, proxy_hits) = spawn_counting_proxy_server(1);
        let url = format!("http://127.0.0.1:{slow_port}/EOStage_0.2.0_aarch64.dmg");
        let start = Instant::now();
        let fallback_flag = AtomicBool::new(false);
        let (mut resp, _, used_proxy) = fetch_with_validated_redirects_with_resolver_and_caps(
            &app,
            &url,
            UrlAllowlistKind::InstallerInitial,
            UrlAllowlistKind::InstallerRedirect,
            None,
            start + Duration::from_secs(10),
            "UPDATE_DOWNLOAD_TIMEOUT",
            true,
            false,
            true,
            &SystemProxyLookup::Fixed(Some(proxy_url)),
            Some(&fallback_flag),
            probe_cap,
            probe_cap,
            None,
        )
        .expect("healthy direct download streaming past probe budget must not abort");

        assert!(!used_proxy, "direct download must not fall back to proxy");
        let mut body = Vec::new();
        resp.read_to_end(&mut body)
            .expect("full body stream must succeed under transfer deadline");
        let elapsed = start.elapsed();
        assert_eq!(body, b"part1-part2-done");
        assert!(
            elapsed >= Duration::from_millis(1400),
            "body stream should have spanned past the {probe_cap:?} probe cap, got {elapsed:?}"
        );
        assert_eq!(
            proxy_hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "system proxy must never be contacted for a healthy direct download"
        );
        assert!(!fallback_flag.load(Ordering::Acquire));
        slow_server.stop_and_join();
    }

    #[test]
    fn direct_mode_hanging_headers_and_unreachable_connect_fallback_fast_to_proxy() {
        let tmp = TestTempDir::new("upd-direct-probe-fallback");
        let app = test_application(tmp.path());
        let mut direct_settings = app.0.get_network_settings().expect("get network settings");
        direct_settings.global_mode = Some(insar_core::GlobalProxyMode::Direct);
        direct_settings.proxy_enabled = false;
        direct_settings.proxy_url.clear();
        app.0
            .save_network_settings(&direct_settings)
            .expect("save direct mode");

        // 1. Direct server accepts TCP and hangs before sending headers -> must time out fast
        //    at the ~500ms probe budget and fall back to the system proxy cleanly.
        let hang_listener = TcpListener::bind("127.0.0.1:0").expect("bind hanging header server");
        hang_listener
            .set_nonblocking(true)
            .expect("set nonblocking hanging listener");
        let hang_port = hang_listener.local_addr().unwrap().port();
        let stop_hang = Arc::new(AtomicBool::new(false));
        let stop_hang_bg = Arc::clone(&stop_hang);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let hang_handle = std::thread::spawn(move || {
            let _ = ready_tx.send(());
            let accept_deadline = Instant::now() + Duration::from_secs(5);
            if let Some(mut stream) =
                accept_one_cancellable(&hang_listener, &stop_hang_bg, accept_deadline)
            {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < deadline && !stop_hang_bg.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
        });
        let mut hang_server = JoinableTestServer {
            port: hang_port,
            stop: stop_hang,
            handle: Some(hang_handle),
        };
        ready_rx.recv().expect("hanging header server ready");

        let (proxy_url, proxy_hits) = spawn_counting_proxy_server(2);
        let hang_url = format!("http://127.0.0.1:{hang_port}/EOStage_0.2.0_aarch64.dmg");
        let start = Instant::now();
        let fallback_flag = AtomicBool::new(false);
        let (mut resp, _, used_proxy) = fetch_with_validated_redirects_with_resolver_and_caps(
            &app,
            &hang_url,
            UrlAllowlistKind::InstallerInitial,
            UrlAllowlistKind::InstallerRedirect,
            None,
            start + Duration::from_secs(5),
            "UPDATE_DOWNLOAD_TIMEOUT",
            true,
            false,
            true,
            &SystemProxyLookup::Fixed(Some(proxy_url.clone())),
            Some(&fallback_flag),
            Duration::from_millis(500),
            Duration::from_millis(500),
            None,
        )
        .expect("hanging direct headers must fall back to system proxy");
        let elapsed = start.elapsed();
        let mut body = Vec::new();
        resp.read_to_end(&mut body)
            .expect("read proxy fallback body");
        hang_server.stop_and_join();

        assert!(
            used_proxy,
            "must fall back to system proxy after header timeout"
        );
        assert_eq!(body, b"{}");
        assert!(
            elapsed < Duration::from_millis(3000),
            "hanging direct headers must time out within short probe budget, got {elapsed:?}"
        );
        assert_eq!(proxy_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(fallback_flag.load(Ordering::Acquire));

        // 2. Unreachable direct connect -> fails immediately and falls back to system proxy.
        let closed_port = reserve_closed_loopback_port();
        let closed_url = format!("http://127.0.0.1:{closed_port}/EOStage_0.2.0_aarch64.dmg");
        let start_closed = Instant::now();
        let fallback_flag_closed = AtomicBool::new(false);
        let (mut resp_closed, _, used_proxy_closed) =
            fetch_with_validated_redirects_with_resolver_and_caps(
                &app,
                &closed_url,
                UrlAllowlistKind::InstallerInitial,
                UrlAllowlistKind::InstallerRedirect,
                None,
                start_closed + Duration::from_secs(5),
                "UPDATE_DOWNLOAD_TIMEOUT",
                true,
                false,
                true,
                &SystemProxyLookup::Fixed(Some(proxy_url)),
                Some(&fallback_flag_closed),
                Duration::from_millis(500),
                Duration::from_millis(500),
                None,
            )
            .expect("unreachable direct connect must fall back to system proxy");
        let elapsed_closed = start_closed.elapsed();
        let mut body_closed = Vec::new();
        resp_closed
            .read_to_end(&mut body_closed)
            .expect("read proxy fallback body for closed port");

        assert!(used_proxy_closed);
        assert_eq!(body_closed, b"{}");
        assert!(
            elapsed_closed < Duration::from_millis(3000),
            "unreachable direct connect must fall back fast, got {elapsed_closed:?}"
        );
        assert_eq!(proxy_hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(fallback_flag_closed.load(Ordering::Acquire));
    }

    fn drain_http_request_headers(stream: &mut std::net::TcpStream) {
        let mut req_buf = Vec::new();
        let mut chunk = [0u8; 512];
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    req_buf.extend_from_slice(&chunk[..n]);
                    if req_buf.windows(4).any(|w| w == b"\r\n\r\n") || req_buf.len() >= 16 * 1024 {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    }

    fn assert_no_leftover_update_files(app_data_dir: &Path) {
        let updates_dir = app_data_dir.join("updates");
        if !updates_dir.exists() {
            return;
        }
        let mut stack = vec![updates_dir];
        let mut leftovers = Vec::new();
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).expect("read updates dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    leftovers.push(path);
                }
            }
        }
        assert!(
            leftovers.is_empty(),
            "expected ZERO leftover temp or final files after cancel/stall, found: {leftovers:?}"
        );
    }

    #[test]
    fn cancel_token_aborts_in_flight_download_without_proxy_fallback_or_publish() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("upd-cancel-inflight");
        let app = test_application(tmp.path());
        let mut direct_settings = app.0.get_network_settings().expect("get network settings");
        direct_settings.global_mode = Some(insar_core::GlobalProxyMode::Direct);
        direct_settings.proxy_enabled = false;
        direct_settings.proxy_url.clear();
        app.0
            .save_network_settings(&direct_settings)
            .expect("save direct mode");

        let dmg = build_valid_dmg_bytes();
        let sha256 = format!("{:x}", Sha256::digest(&dmg));
        let asset_name = match current_host_os_tag() {
            "macos" => "EOStage_0.2.0_aarch64.dmg",
            "windows" => "EOStage_0.2.0_x64-setup.exe",
            _ => return,
        };

        let (chunk_sent_tx, chunk_sent_rx) = mpsc::sync_channel::<()>(1);
        let (first_dl_prog_tx, first_dl_prog_rx) = mpsc::sync_channel::<()>(1);
        let stop_server = Arc::new(AtomicBool::new(false));
        let stop_server_bg = Arc::clone(&stop_server);
        let dmg_len = dmg.len();
        let dmg_first_chunk = dmg[..64.min(dmg.len())].to_vec();
        let dl_listener = TcpListener::bind("127.0.0.1:0").expect("bind slow installer server");
        let dl_port = dl_listener.local_addr().unwrap().port();
        let dl_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = dl_listener.accept() {
                drain_http_request_headers(&mut stream);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {dmg_len}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&dmg_first_chunk);
                let _ = stream.flush();
                let _ = chunk_sent_tx.try_send(());
                let end = Instant::now() + Duration::from_secs(5);
                while Instant::now() < end && !stop_server_bg.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(15));
                }
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });

        let meta_listener = TcpListener::bind("127.0.0.1:0").expect("bind meta server");
        let meta_port = meta_listener.local_addr().unwrap().port();
        let asset_name_meta = asset_name.to_owned();
        let sha_meta = sha256.clone();
        let meta_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = meta_listener.accept() {
                drain_http_request_headers(&mut stream);
                let payload = serde_json::json!({
                    "tag_name": "v0.2.0",
                    "html_url": "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
                    "body": "notes",
                    "assets": [{
                        "name": asset_name_meta,
                        "browser_download_url": format!("http://127.0.0.1:{dl_port}/{asset_name_meta}"),
                        "digest": format!("sha256:{sha_meta}"),
                        "size": dmg_len,
                    }]
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });

        let (proxy_url, proxy_hits) = spawn_counting_proxy_server(1);
        let registry: Mutex<UpdateDownloadRegistry> = Mutex::new(UpdateDownloadRegistry::default());
        let cancel_token = Arc::new(AtomicBool::new(false));
        let _guard = ActiveDownloadSessionGuard::try_register(
            &registry,
            "attempt-A".to_owned(),
            "0.2.0".to_owned(),
            Arc::clone(&cancel_token),
        )
        .expect("register attempt-A");

        // Wrong version must NOT cancel active 0.2.0 session.
        let wrong = cancel_update_download_in_registry(&registry, Some("0.9.9"), None);
        assert!(!wrong.cancelled);
        assert_eq!(wrong.version.as_deref(), Some("0.2.0"));
        assert!(!cancel_token.load(Ordering::Acquire));

        let cancel_trigger_tx = first_dl_prog_tx.clone();
        let cb: AppUpdateProgressCallback = Arc::new(move |ev| {
            if ev.phase == "downloading" {
                assert_eq!(ev.attempt_id.as_deref(), Some("attempt-A"));
                let _ = cancel_trigger_tx.try_send(());
            }
        });

        // Trigger directly on the live cancel token once both server flush and client entering
        // "downloading" phase have been observed deterministically.
        let cancel_token_trigger = Arc::clone(&cancel_token);
        let trigger_handle = std::thread::spawn(move || {
            chunk_sent_rx
                .recv_timeout(Duration::from_secs(3))
                .expect("mock server must send initial chunk");
            first_dl_prog_rx
                .recv_timeout(Duration::from_secs(3))
                .expect("downloader must enter downloading phase");
            cancel_token_trigger.store(true, Ordering::SeqCst);
        });

        let req = AppUpdateInstallRequest {
            version: "v0.2.0".to_owned(),
            attempt_id: Some("attempt-A".to_owned()),
            asset_name: Some(asset_name.to_owned()),
            expected_sha256: Some(sha256),
            launch_after_download: Some(false),
        };
        let in_flight = AtomicBool::new(false);
        let start = Instant::now();
        let err = download_and_apply_app_update_inner_with_controls(
            &app,
            tmp.path(),
            "0.1.4",
            &req,
            &format!("http://127.0.0.1:{meta_port}/repos/hhanmj/EOStage/releases/latest"),
            &in_flight,
            true,
            true,
            MAX_INSTALLER_BYTES,
            &SystemProxyLookup::Fixed(Some(proxy_url)),
            Duration::from_secs(5),
            Some("attempt-A".to_owned()),
            Some(Arc::clone(&cancel_token)),
            Some(cb),
        )
        .expect_err("cancelled download must return error");
        let elapsed = start.elapsed();

        stop_server.store(true, Ordering::Release);
        let _ = trigger_handle.join();
        let _ = meta_handle.join();
        let _ = dl_handle.join();

        assert!(
            err.contains(UPDATE_DOWNLOAD_CANCELLED_CODE),
            "expected cancellation code, got: {err}"
        );
        assert!(
            elapsed < Duration::from_millis(2000),
            "cancellation must abort promptly, took {elapsed:?}"
        );
        assert_eq!(
            proxy_hits.load(Ordering::SeqCst),
            0,
            "user cancellation must never fall back to system proxy"
        );
        assert!(
            !in_flight.load(Ordering::SeqCst),
            "single-flight flag must be released on cancellation"
        );
        assert_no_leftover_update_files(tmp.path());
    }

    #[test]
    fn attempt_registry_handles_pre_cancel_tombstone_and_rejects_competing_attempt() {
        let registry: Mutex<UpdateDownloadRegistry> = Mutex::new(UpdateDownloadRegistry::default());

        // (a) Pre-cancel before attempt starts records a tombstone for that exact attempt_id only.
        let pre = cancel_update_download_in_registry(&registry, Some("0.2.0"), Some("attempt-pre"));
        assert!(pre.cancelled);
        assert_eq!(pre.attempt_id.as_deref(), Some("attempt-pre"));

        let pre_cancel_flag = Arc::new(AtomicBool::new(false));
        let pre_err = ActiveDownloadSessionGuard::try_register(
            &registry,
            "attempt-pre".to_owned(),
            "0.2.0".to_owned(),
            Arc::clone(&pre_cancel_flag),
        )
        .err()
        .expect("pre-cancelled attempt must abort immediately on registration");
        assert!(pre_err.contains(UPDATE_DOWNLOAD_CANCELLED_CODE));
        assert!(pre_cancel_flag.load(Ordering::Acquire));

        // A newer attempt with a different attempt_id must start cleanly (unaffected by old tombstone).
        let live_cancel = Arc::new(AtomicBool::new(false));
        let live_guard = ActiveDownloadSessionGuard::try_register(
            &registry,
            "attempt-live".to_owned(),
            "0.2.0".to_owned(),
            Arc::clone(&live_cancel),
        )
        .expect("newer attempt must register cleanly");

        // (b) Competing retry must be rejected cleanly WITHOUT overwriting or clearing the live attempt's slot.
        let competing_cancel = Arc::new(AtomicBool::new(false));
        let competing_err = ActiveDownloadSessionGuard::try_register(
            &registry,
            "attempt-competing".to_owned(),
            "0.2.0".to_owned(),
            Arc::clone(&competing_cancel),
        )
        .err()
        .expect("competing attempt must be rejected while live attempt owns slot");
        assert!(competing_err.contains("UPDATE_INSTALL_IN_PROGRESS"));
        assert!(!live_cancel.load(Ordering::Acquire));

        // Cancelling the competing attempt ID must tombstone it without cancelling the live attempt.
        let cancel_other =
            cancel_update_download_in_registry(&registry, Some("0.2.0"), Some("attempt-competing"));
        assert!(cancel_other.cancelled);
        assert!(!live_cancel.load(Ordering::Acquire));

        // Cancelling the live attempt ID sets the live token reliably.
        let cancel_live =
            cancel_update_download_in_registry(&registry, Some("0.2.0"), Some("attempt-live"));
        assert!(cancel_live.cancelled);
        assert_eq!(cancel_live.attempt_id.as_deref(), Some("attempt-live"));
        assert!(live_cancel.load(Ordering::Acquire));

        drop(live_guard);
        assert!(
            registry.lock().unwrap().active.is_none(),
            "owning guard drop must clear active slot"
        );
    }

    #[test]
    fn proxy_mode_stalled_body_stream_fails_cleanly_within_stall_budget() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("upd-proxy-stall");
        let app = test_application(tmp.path());
        let (asset_name, payload_bytes) = match current_host_os_tag() {
            "macos" => ("EOStage_0.2.0_aarch64.dmg", build_valid_dmg_bytes()),
            "windows" => ("EOStage_0.2.0_x64-setup.exe", vec![0x5Au8; 512]),
            _ => return,
        };

        let sha256 = format!("{:x}", Sha256::digest(&payload_bytes));
        let payload_len = payload_bytes.len();
        let payload_head = payload_bytes[..32.min(payload_bytes.len())].to_vec();

        let mut auto_settings = app.0.get_network_settings().expect("get network settings");
        auto_settings.global_mode = Some(insar_core::GlobalProxyMode::System);
        auto_settings.proxy_enabled = false;
        auto_settings.proxy_url.clear();
        app.0
            .save_network_settings(&auto_settings)
            .expect("save auto proxy mode");

        // In System proxy mode with Fixed proxy lookup, both metadata and download route via proxy;
        // serve metadata on first accept and HTTP 200 + 32 bytes then stall on second accept cleanly.
        let stop_p2 = Arc::new(AtomicBool::new(false));
        let stop_p2_bg = Arc::clone(&stop_p2);
        let p2_hits = Arc::new(AtomicU64::new(0));
        let p2_hits_bg = Arc::clone(&p2_hits);
        let p2_listener = TcpListener::bind("127.0.0.1:0").expect("bind 2-step stalling proxy");
        let p2_port = p2_listener.local_addr().unwrap().port();
        let sha_p2 = sha256.clone();
        let p2_handle = std::thread::spawn(move || {
            for idx in 0..2 {
                if let Ok((mut stream, _)) = p2_listener.accept() {
                    drain_http_request_headers(&mut stream);
                    p2_hits_bg.fetch_add(1, Ordering::SeqCst);
                    if idx == 0 {
                        let payload = serde_json::json!({
                            "tag_name": "v0.2.0",
                            "html_url": "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
                            "body": "notes",
                            "assets": [{
                                "name": asset_name,
                                "browser_download_url": format!("http://127.0.0.1:9/{asset_name}"),
                                "digest": format!("sha256:{sha_p2}"),
                                "size": payload_len,
                            }]
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                            payload.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    } else {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {payload_len}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&payload_head);
                        let _ = stream.flush();
                        let end = Instant::now() + Duration::from_secs(5);
                        while Instant::now() < end && !stop_p2_bg.load(Ordering::Acquire) {
                            std::thread::sleep(Duration::from_millis(15));
                        }
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    }
                }
            }
        });

        let req = AppUpdateInstallRequest {
            version: "v0.2.0".to_owned(),
            attempt_id: Some("attempt-proxy-stall".to_owned()),
            asset_name: Some(asset_name.to_owned()),
            expected_sha256: Some(sha256),
            launch_after_download: Some(false),
        };
        let in_flight = AtomicBool::new(false);
        let start = Instant::now();
        let err = download_and_apply_app_update_inner_with_controls(
            &app,
            tmp.path(),
            "0.1.4",
            &req,
            "http://127.0.0.1:9/repos/hhanmj/EOStage/releases/latest",
            &in_flight,
            true,
            true,
            MAX_INSTALLER_BYTES,
            &SystemProxyLookup::Fixed(Some(format!("http://127.0.0.1:{p2_port}"))),
            Duration::from_millis(450),
            Some("attempt-proxy-stall".to_owned()),
            None,
            None,
        )
        .expect_err("stalled proxy body stream must fail cleanly");
        let elapsed = start.elapsed();

        stop_p2.store(true, Ordering::Release);
        let _ = p2_handle.join();

        assert!(
            err.contains(UPDATE_DOWNLOAD_STALLED_CODE),
            "expected stalled code, got: {err}"
        );
        assert_eq!(p2_hits.load(Ordering::SeqCst), 2);
        assert!(
            elapsed < Duration::from_secs(3),
            "proxy stall must abort within stall budget, took {elapsed:?}"
        );
        assert_no_leftover_update_files(tmp.path());
    }

    #[test]
    fn temp_file_lifecycle_blocks_cancellation_until_unlink_and_prevents_late_creation() {
        let tmp = TestTempDir::new("upd-lifecycle-condvar");
        let part_path = tmp.path().join(".part-sync-test.dmg");

        // Case 1: Worker enters lifecycle before abort -> abort_and_wait blocks deterministically
        // on Condvar until the release barrier allows handle close + .part unlink.
        let lc = Arc::new(TempFileLifecycle::default());
        let lc_worker = Arc::clone(&lc);
        let path_worker = part_path.clone();
        let (entered_tx, entered_rx) = mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);
        let worker = std::thread::spawn(move || {
            let _guard = lc_worker.try_enter().expect("enter before abort");
            let mut cleanup = TempFileCleanupGuard::unarmed();
            let _f = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path_worker)
                .expect("create .part file");
            cleanup.arm(path_worker);
            entered_tx.send(()).unwrap();
            release_rx
                .recv_timeout(Duration::from_secs(3))
                .expect("release barrier");
            // Reverse drop order: _f closes -> cleanup unlinks -> _guard notifies Condvar.
        });

        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker must enter lifecycle");
        assert!(part_path.exists());

        let (done_tx, done_rx) = mpsc::sync_channel::<()>(1);
        let lc_waiter = Arc::clone(&lc);
        let waiter = std::thread::spawn(move || {
            lc_waiter.abort_and_wait();
            done_tx.send(()).unwrap();
        });

        // While worker still holds the file inside the lifecycle guard, abort_and_wait must NOT return.
        assert!(
            matches!(
                done_rx.recv_timeout(Duration::from_millis(50)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ),
            "abort_and_wait must remain blocked until worker closes and unlinks .part"
        );
        assert!(part_path.exists());

        // Release worker barrier -> waiter wakes immediately after unlink.
        release_tx.send(()).unwrap();
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("abort_and_wait must complete after unlink");
        assert!(
            !part_path.exists(),
            "abort_and_wait must NOT return before .part file is unlinked"
        );
        waiter.join().unwrap();
        worker.join().unwrap();

        // Case 2: Cancel happens BEFORE worker enters lifecycle -> try_enter rejects without creating file.
        let lc2 = Arc::new(TempFileLifecycle::default());
        lc2.abort_and_wait();
        let late_err = lc2
            .try_enter()
            .err()
            .expect("late worker must be rejected after abort");
        assert!(late_err
            .into_message()
            .contains(UPDATE_DOWNLOAD_CANCELLED_CODE));
        assert!(!part_path.exists());
    }

    #[test]
    fn cancel_with_queued_staged_result_drops_rx_without_deadlock() {
        let tmp = TestTempDir::new("upd-cancel-queued-rx");
        let part_path = tmp.path().join(".part-queued-rx.dmg");
        let lc = Arc::new(TempFileLifecycle::default());
        let attempt_cancel = Arc::new(AtomicBool::new(false));

        struct QueuedTemp {
            _file: File,
            _cleanup: TempFileCleanupGuard,
            _lifecycle: TempFileLifecycleGuard,
        }

        // Deterministically enqueue an unread Ok(QueuedTemp) inside `tx`/`rx`
        // BEFORE abort_channel_and_wait runs (without drop(rx), abort_and_wait would deadlock forever).
        let (tx, rx) = mpsc::sync_channel::<Result<QueuedTemp, String>>(1);
        let guard = lc.try_enter().expect("enter lifecycle");
        let mut cleanup = TempFileCleanupGuard::unarmed();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&part_path)
            .expect("create queued .part");
        cleanup.arm(part_path.clone());
        tx.try_send(Ok(QueuedTemp {
            _file: file,
            _cleanup: cleanup,
            _lifecycle: guard,
        }))
        .expect("enqueue unread staged result");
        assert!(part_path.exists());

        let (done_tx, done_rx) = mpsc::sync_channel::<()>(1);
        let lc_waiter = Arc::clone(&lc);
        let attempt_cancel_waiter = Arc::clone(&attempt_cancel);
        let waiter = std::thread::spawn(move || {
            abort_channel_and_wait(rx, &attempt_cancel_waiter, Some(&lc_waiter));
            done_tx.send(()).unwrap();
        });

        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("drop(rx) must prevent self-deadlock on queued Ok(StagedDownload)");
        waiter.join().unwrap();
        assert!(attempt_cancel.load(Ordering::Acquire));
        assert!(
            !part_path.exists(),
            "queued .part file must be unlinked immediately when rx is dropped"
        );
    }

    #[test]
    fn cleanup_guard_does_not_unlink_preexisting_file_on_create_new_collision() {
        let tmp = TestTempDir::new("upd-cleanup-collision");
        let existing_path = tmp.path().join(".part-existing.dmg");
        fs::write(&existing_path, b"keep-me-intact").expect("seed preexisting file");

        let open_res = (|| -> Result<File, std::io::Error> {
            let mut cleanup = TempFileCleanupGuard::unarmed();
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&existing_path)?;
            cleanup.arm(existing_path.clone());
            Ok(file)
        })();
        assert_eq!(
            open_res.unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert!(
            existing_path.exists(),
            "AlreadyExists collision must NEVER unlink a pre-existing file"
        );
        assert_eq!(
            fs::read(&existing_path).expect("read preexisting file"),
            b"keep-me-intact"
        );
    }

    #[test]
    fn cancel_during_verifying_phase_cleans_up_part_file_without_publish() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("upd-cancel-verifying");
        let app = test_application(tmp.path());
        if current_host_os_tag() != "macos" {
            return;
        }
        let dmg = build_valid_dmg_bytes();
        let sha256 = format!("{:x}", Sha256::digest(&dmg));
        let asset_name = "EOStage_0.2.0_aarch64.dmg";
        let dmg_len = dmg.len();
        let dmg_clone = dmg.clone();

        let dl_listener = TcpListener::bind("127.0.0.1:0").expect("bind dmg server");
        let dl_port = dl_listener.local_addr().unwrap().port();
        let dl_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = dl_listener.accept() {
                drain_http_request_headers(&mut stream);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {dmg_len}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&dmg_clone);
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });

        let meta_listener = TcpListener::bind("127.0.0.1:0").expect("bind meta server");
        let meta_port = meta_listener.local_addr().unwrap().port();
        let sha_meta = sha256.clone();
        let meta_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = meta_listener.accept() {
                drain_http_request_headers(&mut stream);
                let payload = serde_json::json!({
                    "tag_name": "v0.2.0",
                    "html_url": "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
                    "body": "notes",
                    "assets": [{
                        "name": asset_name,
                        "browser_download_url": format!("http://127.0.0.1:{dl_port}/{asset_name}"),
                        "digest": format!("sha256:{sha_meta}"),
                        "size": dmg_len,
                    }]
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });

        let cancel_token = Arc::new(AtomicBool::new(false));
        let cancel_on_verify = Arc::clone(&cancel_token);
        let cb: AppUpdateProgressCallback = Arc::new(move |ev| {
            if ev.phase == "verifying" {
                cancel_on_verify.store(true, Ordering::SeqCst);
            }
        });

        let req = AppUpdateInstallRequest {
            version: "v0.2.0".to_owned(),
            attempt_id: Some("attempt-cancel-verify".to_owned()),
            asset_name: Some(asset_name.to_owned()),
            expected_sha256: Some(sha256),
            launch_after_download: Some(false),
        };
        let in_flight = AtomicBool::new(false);
        let err = download_and_apply_app_update_inner_with_controls(
            &app,
            tmp.path(),
            "0.1.4",
            &req,
            &format!("http://127.0.0.1:{meta_port}/repos/hhanmj/EOStage/releases/latest"),
            &in_flight,
            true,
            false,
            MAX_INSTALLER_BYTES,
            &SystemProxyLookup::Fixed(None),
            Duration::from_secs(5),
            Some("attempt-cancel-verify".to_owned()),
            Some(cancel_token),
            Some(cb),
        )
        .expect_err("cancel during verifying phase must abort without publishing");

        let _ = meta_handle.join();
        let _ = dl_handle.join();

        assert!(
            err.contains(UPDATE_DOWNLOAD_CANCELLED_CODE),
            "expected cancellation code, got: {err}"
        );
        assert!(!in_flight.load(Ordering::SeqCst));
        assert_no_leftover_update_files(tmp.path());
    }

    #[test]
    fn download_emits_connecting_downloading_and_verifying_progress_events() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("upd-progress-events");
        let app = test_application(tmp.path());
        if current_host_os_tag() != "macos" {
            return;
        }
        let dmg = build_valid_dmg_bytes();
        let sha256 = format!("{:x}", Sha256::digest(&dmg));
        let asset_name = "EOStage_0.2.0_aarch64.dmg";
        let dmg_len = dmg.len();
        let dmg_clone = dmg.clone();

        let dl_listener = TcpListener::bind("127.0.0.1:0").expect("bind dmg server");
        let dl_port = dl_listener.local_addr().unwrap().port();
        let dl_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = dl_listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {dmg_len}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&dmg_clone);
                let _ = stream.flush();
            }
        });

        let meta_listener = TcpListener::bind("127.0.0.1:0").expect("bind meta server");
        let meta_port = meta_listener.local_addr().unwrap().port();
        let sha_meta = sha256.clone();
        let meta_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = meta_listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let payload = serde_json::json!({
                    "tag_name": "v0.2.0",
                    "html_url": "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
                    "body": "notes",
                    "assets": [{
                        "name": asset_name,
                        "browser_download_url": format!("http://127.0.0.1:{dl_port}/{asset_name}"),
                        "digest": format!("sha256:{sha_meta}"),
                        "size": dmg_len,
                    }]
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let events = Arc::new(Mutex::new(Vec::<AppUpdateDownloadProgress>::new()));
        let events_cb = Arc::clone(&events);
        let cb: AppUpdateProgressCallback = Arc::new(move |ev| {
            events_cb.lock().unwrap().push(ev);
        });

        let req = AppUpdateInstallRequest {
            version: "v0.2.0".to_owned(),
            attempt_id: Some("attempt-progress".to_owned()),
            asset_name: Some(asset_name.to_owned()),
            expected_sha256: Some(sha256),
            launch_after_download: Some(false),
        };
        let in_flight = AtomicBool::new(false);
        let res = download_and_apply_app_update_inner_with_controls(
            &app,
            tmp.path(),
            "0.1.4",
            &req,
            &format!("http://127.0.0.1:{meta_port}/repos/hhanmj/EOStage/releases/latest"),
            &in_flight,
            true,
            false,
            MAX_INSTALLER_BYTES,
            &SystemProxyLookup::Fixed(None),
            Duration::from_secs(5),
            Some("attempt-progress".to_owned()),
            None,
            Some(cb),
        )
        .expect("download with progress events must succeed");

        let _ = meta_handle.join();
        let _ = dl_handle.join();
        assert_eq!(res.size_bytes, dmg_len as u64);

        let recorded = events.lock().unwrap().clone();
        let phases: Vec<&str> = recorded.iter().map(|e| e.phase.as_str()).collect();
        assert!(
            phases.contains(&"connecting"),
            "missing connecting phase: {phases:?}"
        );
        assert!(
            phases.contains(&"downloading"),
            "missing downloading phase: {phases:?}"
        );
        assert!(
            phases.contains(&"verifying"),
            "missing verifying phase: {phases:?}"
        );
        assert!(recorded.iter().all(|e| e.version == "0.2.0"));
        assert!(
            recorded.iter().any(|e| e.phase == "downloading"
                && e.downloaded_bytes == dmg_len as u64
                && e.total_bytes == Some(dmg_len as u64)),
            "final downloading event must report full byte count: {recorded:?}"
        );
    }

    #[test]
    fn stalled_direct_body_stream_falls_back_fast_to_system_proxy() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("upd-stall-fallback");
        let app = test_application(tmp.path());
        if current_host_os_tag() != "macos" {
            return;
        }
        let mut direct_settings = app.0.get_network_settings().expect("get network settings");
        direct_settings.global_mode = Some(insar_core::GlobalProxyMode::Direct);
        direct_settings.proxy_enabled = false;
        direct_settings.proxy_url.clear();
        app.0
            .save_network_settings(&direct_settings)
            .expect("save direct mode");

        let dmg = build_valid_dmg_bytes();
        let sha256 = format!("{:x}", Sha256::digest(&dmg));
        let asset_name = "EOStage_0.2.0_aarch64.dmg";
        let dmg_len = dmg.len();
        let dmg_direct_head = dmg[..32].to_vec();
        let dmg_proxy = dmg.clone();

        // Direct server sends HTTP 200 headers + 32 bytes, then stalls mid-body.
        let stop_stall = Arc::new(AtomicBool::new(false));
        let stop_stall_bg = Arc::clone(&stop_stall);
        let stall_listener = TcpListener::bind("127.0.0.1:0").expect("bind stalling server");
        let stall_port = stall_listener.local_addr().unwrap().port();
        let stall_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = stall_listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {dmg_len}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&dmg_direct_head);
                let _ = stream.flush();
                let end = Instant::now() + Duration::from_secs(5);
                while Instant::now() < end && !stop_stall_bg.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
        });

        // Proxy server serves the full valid DMG payload cleanly.
        let proxy_hits = Arc::new(AtomicU64::new(0));
        let proxy_hits_bg = Arc::clone(&proxy_hits);
        let proxy_listener = TcpListener::bind("127.0.0.1:0").expect("bind proxy server");
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        let proxy_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = proxy_listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                proxy_hits_bg.fetch_add(1, Ordering::SeqCst);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {dmg_len}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&dmg_proxy);
                let _ = stream.flush();
            }
        });

        let meta_listener = TcpListener::bind("127.0.0.1:0").expect("bind meta server");
        let meta_port = meta_listener.local_addr().unwrap().port();
        let sha_meta = sha256.clone();
        let meta_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = meta_listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let payload = serde_json::json!({
                    "tag_name": "v0.2.0",
                    "html_url": "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
                    "body": "notes",
                    "assets": [{
                        "name": asset_name,
                        "browser_download_url": format!("http://127.0.0.1:{stall_port}/{asset_name}"),
                        "digest": format!("sha256:{sha_meta}"),
                        "size": dmg_len,
                    }]
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let req = AppUpdateInstallRequest {
            version: "v0.2.0".to_owned(),
            attempt_id: Some("attempt-stall".to_owned()),
            asset_name: Some(asset_name.to_owned()),
            expected_sha256: Some(sha256),
            launch_after_download: Some(false),
        };
        let in_flight = AtomicBool::new(false);
        let start = Instant::now();
        let res = download_and_apply_app_update_inner_with_controls(
            &app,
            tmp.path(),
            "0.1.4",
            &req,
            &format!("http://127.0.0.1:{meta_port}/repos/hhanmj/EOStage/releases/latest"),
            &in_flight,
            true,
            true,
            MAX_INSTALLER_BYTES,
            &SystemProxyLookup::Fixed(Some(format!("http://127.0.0.1:{proxy_port}"))),
            Duration::from_millis(450),
            Some("attempt-stall".to_owned()),
            None,
            None,
        )
        .expect("stalled direct body stream must fall back to proxy and succeed");
        let elapsed = start.elapsed();

        stop_stall.store(true, Ordering::Release);
        let _ = meta_handle.join();
        let _ = stall_handle.join();
        let _ = proxy_handle.join();

        assert_eq!(res.size_bytes, dmg_len as u64);
        assert_eq!(
            proxy_hits.load(Ordering::SeqCst),
            1,
            "stalled direct stream must trigger system proxy fallback"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "stall fallback must happen quickly, got {elapsed:?}"
        );
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn cancelling_during_stalled_metadata_refresh_aborts_promptly_and_releases_guards() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("upd-meta-cancel");
        let app = test_application(tmp.path());
        let (asset_name, payload_bytes) = build_valid_host_installer_bytes();
        let expected_sha = format!("{:x}", Sha256::digest(&payload_bytes));
        let payload_len = payload_bytes.len();

        let stall_listener = TcpListener::bind("127.0.0.1:0").expect("bind stall meta server");
        let stall_port = stall_listener.local_addr().unwrap().port();
        stall_listener
            .set_nonblocking(true)
            .expect("nonblocking stall listener");
        let stop_stall = Arc::new(AtomicBool::new(false));
        let stop_stall_srv = Arc::clone(&stop_stall);
        let (meta_accepted_tx, meta_accepted_rx) = mpsc::channel::<()>();

        let stall_handle = std::thread::spawn(move || {
            while !stop_stall_srv.load(Ordering::Acquire) {
                match stall_listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                        let mut req_buf = [0u8; 4096];
                        let _ = stream.read(&mut req_buf);
                        let _ = meta_accepted_tx.send(());
                        while !stop_stall_srv.load(Ordering::Acquire) {
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let ok_listener = TcpListener::bind("127.0.0.1:0").expect("bind healthy server");
        let ok_port = ok_listener.local_addr().unwrap().port();
        let ok_meta_url =
            format!("http://127.0.0.1:{ok_port}/repos/hhanmj/EOStage/releases/latest");
        let ok_asset_url = format!(
            "http://127.0.0.1:{ok_port}/hhanmj/EOStage/releases/download/v0.2.0/{asset_name}"
        );
        let ok_meta_body = serde_json::to_vec(&serde_json::json!({
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": ok_asset_url,
                    "digest": format!("sha256:{expected_sha}"),
                    "size": payload_len,
                }
            ]
        }))
        .unwrap();
        let ok_payload = payload_bytes.clone();
        let ok_handle = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = ok_listener.accept().expect("accept healthy request");
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut req_buf = [0u8; 4096];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req_head = String::from_utf8_lossy(&req_buf[..n]);
                if req_head.contains("/releases/latest") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        ok_meta_body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&ok_meta_body);
                } else {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        ok_payload.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&ok_payload);
                }
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });

        let registry = Arc::new(Mutex::new(UpdateDownloadRegistry::default()));
        let in_flight = Arc::new(AtomicBool::new(false));
        let attempt_1_id = "attempt-meta-cancel".to_owned();
        let cancel_1 = Arc::new(AtomicBool::new(false));
        let guard_1 = ActiveDownloadSessionGuard::try_register(
            &registry,
            attempt_1_id.clone(),
            "0.2.0".to_owned(),
            Arc::clone(&cancel_1),
        )
        .expect("register attempt 1");

        let app_1 = AgentApplication(Arc::clone(&app.0));
        let out_dir_1 = tmp.path().to_path_buf();
        let in_flight_1 = Arc::clone(&in_flight);
        let stall_meta_url =
            format!("http://127.0.0.1:{stall_port}/repos/hhanmj/EOStage/releases/latest");
        let req_1 = AppUpdateInstallRequest {
            version: "v0.2.0".to_owned(),
            attempt_id: Some(attempt_1_id.clone()),
            asset_name: Some(asset_name.to_owned()),
            expected_sha256: Some(expected_sha.clone()),
            launch_after_download: Some(false),
        };
        let worker_1 = std::thread::spawn(move || {
            let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
            let started = Instant::now();
            let res = download_and_apply_app_update_inner_with_controls(
                &app_1,
                &out_dir_1,
                "0.1.4",
                &req_1,
                &stall_meta_url,
                &in_flight_1,
                true,
                false,
                MAX_INSTALLER_BYTES,
                &SystemProxyLookup::Fixed(None),
                INSTALLER_STREAM_STALL_TIMEOUT,
                Some(attempt_1_id),
                Some(cancel_1),
                None,
            );
            (res, started.elapsed())
        });

        // Wait deterministically until the stalled metadata server has accepted the connecting request.
        meta_accepted_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("metadata request must reach stalled server");
        let cancel_at = Instant::now();
        let cancel_res = cancel_update_download_in_registry(
            &registry,
            Some("v0.2.0"),
            Some("attempt-meta-cancel"),
        );
        assert!(
            cancel_res.cancelled,
            "active metadata refresh attempt must be cancellable"
        );
        let (res_1, _total_elapsed) = worker_1.join().expect("attempt 1 thread must exit cleanly");
        let cancel_latency = cancel_at.elapsed();
        drop(guard_1);

        let err_1 = res_1.expect_err("stalled metadata refresh must abort when user cancels");
        assert!(
            err_1.contains(UPDATE_DOWNLOAD_CANCELLED_CODE),
            "expected cancellation error code, got: {err_1}"
        );
        assert!(
            cancel_latency < Duration::from_secs(2),
            "cancellation during connecting phase must return promptly (<2s), got {cancel_latency:?}"
        );
        assert!(
            !in_flight.load(Ordering::Acquire),
            "in_flight single-flight guard must be released immediately after cancellation"
        );

        // Immediately start a second attempt using the same registry and in_flight flag.
        let attempt_2_id = "attempt-meta-retry".to_owned();
        let cancel_2 = Arc::new(AtomicBool::new(false));
        let guard_2 = ActiveDownloadSessionGuard::try_register(
            &registry,
            attempt_2_id.clone(),
            "0.2.0".to_owned(),
            Arc::clone(&cancel_2),
        )
        .expect("register retry attempt after cancel without UPDATE_INSTALL_IN_PROGRESS");
        let req_2 = AppUpdateInstallRequest {
            version: "v0.2.0".to_owned(),
            attempt_id: Some(attempt_2_id.clone()),
            asset_name: Some(asset_name.to_owned()),
            expected_sha256: Some(expected_sha.clone()),
            launch_after_download: Some(false),
        };
        let res_2 = download_and_apply_app_update_inner_with_controls(
            &app,
            tmp.path(),
            "0.1.4",
            &req_2,
            &ok_meta_url,
            &in_flight,
            true,
            false,
            MAX_INSTALLER_BYTES,
            &SystemProxyLookup::Fixed(None),
            INSTALLER_STREAM_STALL_TIMEOUT,
            Some(attempt_2_id),
            Some(cancel_2),
            None,
        )
        .expect("subsequent attempt after cancelling stalled metadata refresh must succeed without UPDATE_INSTALL_IN_PROGRESS");
        drop(guard_2);

        stop_stall.store(true, Ordering::Release);
        let _ = stall_handle.join();
        let _ = ok_handle.join();

        assert_eq!(res_2.sha256, expected_sha);
        assert_eq!(res_2.size_bytes, payload_len as u64);
    }

    fn make_url(scheme: &str, host: &str, path: &str) -> String {
        format!("{scheme}{}{host}{path}", "://")
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn spawn_multi_route_http_server<F>(
        max_requests: usize,
        handler: F,
    ) -> (String, std::thread::JoinHandle<()>)
    where
        F: Fn(&str, &str) -> (String, Vec<(String, String)>, Vec<u8>) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind multi-route mock server");
        listener
            .set_nonblocking(false)
            .expect("blocking mock listener");
        let addr = listener.local_addr().expect("mock local_addr");
        let base = format!("http{}127.0.0.1:{}", "://", addr.port());
        let server_base = base.clone();
        let handle = std::thread::spawn(move || {
            for _ in 0..max_requests {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let path = req_str
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status_line, headers, body) = handler(path, &server_base);
                let mut resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("\r\n");
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        (base, handle)
    }

    #[test]
    fn dual_source_url_allowlist_accepts_exact_gitcode_github_and_rejects_wildcards_or_bad_hosts() {
        let gh = "github.com";
        let gc = "gitcode.com";
        let gc_api = "api.gitcode.com";
        let gh_cdn = "objects.githubusercontent.com";
        let gc_cdn = "file-cdn.gitcode.com";

        let valid_cases = [
            (
                make_url("https", gh, "/hhanmj/EOStage/releases/latest"),
                UrlAllowlistKind::ReleaseCheck,
            ),
            (
                make_url("https", gh, "/hhanmj/EOStage/releases/tag/v0.2.0"),
                UrlAllowlistKind::ReleaseMetadataRedirect,
            ),
            (
                make_url(
                    "https",
                    gc_api,
                    "/api/v5/repos/hhanmj/EOStage/releases/latest",
                ),
                UrlAllowlistKind::ReleaseCheck,
            ),
            (
                make_url(
                    "https",
                    gh,
                    "/hhanmj/EOStage/releases/download/v0.2.0/EOStage_0.2.0_aarch64.dmg",
                ),
                UrlAllowlistKind::InstallerInitial,
            ),
            (
                make_url(
                    "https",
                    gc,
                    "/hhanmj/EOStage/releases/download/v0.2.0/EOStage_0.2.0_aarch64.dmg",
                ),
                UrlAllowlistKind::InstallerInitial,
            ),
            (
                make_url(
                    "https",
                    gc_api,
                    "/api/v5/repos/hhanmj/EOStage/releases/v0.2.0/attach_files/EOStage_0.2.0_aarch64.dmg/download",
                ),
                UrlAllowlistKind::InstallerInitial,
            ),
            (
                make_url("https", gh_cdn, "/github-production-release-asset/123"),
                UrlAllowlistKind::InstallerRedirect,
            ),
            (
                make_url("https", gc_cdn, "/releases/EOStage_0.2.0_aarch64.dmg"),
                UrlAllowlistKind::InstallerRedirect,
            ),
        ];
        for (url, kind) in valid_cases {
            assert!(
                validate_url_against_allowlist(&url, kind, false).is_ok(),
                "expected allowlist to accept {url}"
            );
        }

        // Redirect-only CDNs must NEVER be accepted as initial download URLs
        assert!(validate_url_against_allowlist(
            &make_url("https", gc_cdn, "/releases/EOStage_0.2.0_aarch64.dmg"),
            UrlAllowlistKind::InstallerInitial,
            false,
        )
        .is_err());
        assert!(validate_url_against_allowlist(
            &make_url("https", gh_cdn, "/asset/1"),
            UrlAllowlistKind::InstallerInitial,
            false,
        )
        .is_err());

        // Reject wildcards, lookalike hosts, non-HTTPS, non-443, credentials, traversal
        let bad_sub = format!("sub.{gc_cdn}");
        let bad_evil = format!("evil-{gc}");
        let bad_port = format!("{gc}:8443");
        let bad_creds = format!("user:pass@{gc}");
        let invalid_cases = [
            (
                make_url("https", &bad_sub, "/releases/a.dmg"),
                UrlAllowlistKind::InstallerRedirect,
            ),
            (
                make_url(
                    "https",
                    &bad_evil,
                    "/hhanmj/EOStage/releases/download/v0.2.0/a.dmg",
                ),
                UrlAllowlistKind::InstallerInitial,
            ),
            (
                make_url("http", gc, "/hhanmj/EOStage/releases/download/v0.2.0/a.dmg"),
                UrlAllowlistKind::InstallerInitial,
            ),
            (
                make_url(
                    "https",
                    &bad_port,
                    "/hhanmj/EOStage/releases/download/v0.2.0/a.dmg",
                ),
                UrlAllowlistKind::InstallerInitial,
            ),
            (
                make_url(
                    "https",
                    &bad_creds,
                    "/hhanmj/EOStage/releases/download/v0.2.0/a.dmg",
                ),
                UrlAllowlistKind::InstallerInitial,
            ),
            (
                make_url(
                    "https",
                    gh,
                    "/hhanmj/EOStage/releases/download/v0.2.0/../evil.dmg",
                ),
                UrlAllowlistKind::InstallerInitial,
            ),
        ];
        for (url, kind) in invalid_cases {
            assert!(
                validate_url_against_allowlist(&url, kind, false).is_err(),
                "expected allowlist to reject {url}"
            );
        }
    }

    #[test]
    fn strict_platform_architecture_and_sha256sums_manifest_validation() {
        assert_eq!(
            expected_official_asset_name("v0.2.0", "windows", "x86_64").as_deref(),
            Some("EOStage_0.2.0_x64-setup.exe")
        );
        assert_eq!(
            expected_official_asset_name("v0.2.0", "macos", "aarch64").as_deref(),
            Some("EOStage_0.2.0_aarch64.dmg")
        );
        // Incompatible architectures MUST be strictly rejected
        assert_eq!(
            expected_official_asset_name("v0.2.0", "windows", "aarch64"),
            None
        );
        assert_eq!(
            expected_official_asset_name("v0.2.0", "macos", "x86_64"),
            None
        );
        assert_eq!(
            expected_official_asset_name("v0.2.0", "linux", "x86_64"),
            None
        );

        // Wrong-architecture asset in release JSON is rejected instead of scored
        let wrong_arch_payload = serde_json::json!({
            "tag_name": "v0.2.0",
            "assets": [{
                "name": "EOStage_0.2.0_x86_64.dmg",
                "browser_download_url": make_url("https", "github.com", "/hhanmj/EOStage/releases/download/v0.2.0/EOStage_0.2.0_x86_64.dmg"),
                "size": 123456
            }]
        });
        assert!(select_installer_asset_for_platform(
            &wrong_arch_payload,
            None,
            "v0.2.0",
            "macos",
            "aarch64",
            false,
            Some("a".repeat(64)),
            false,
        )
        .is_none());

        // SHA256SUMS.txt unique hash vs conflicting duplicate hash
        let sha_ok = "a".repeat(64);
        let sha_other = "b".repeat(64);
        let sums_ok = format!(
            "{sha_ok}  EOStage_0.2.0_aarch64.dmg\n{sha_other}  EOStage_0.2.0_x64-setup.exe\n"
        );
        assert_eq!(
            parse_sha256sums_for_asset(&sums_ok, "EOStage_0.2.0_aarch64.dmg").as_deref(),
            Some(sha_ok.as_str())
        );
        let sums_conflict = format!(
            "{sha_ok}  EOStage_0.2.0_aarch64.dmg\n{sha_other}  EOStage_0.2.0_aarch64.dmg\n"
        );
        assert_eq!(
            parse_sha256sums_for_asset(&sums_conflict, "EOStage_0.2.0_aarch64.dmg"),
            None
        );

        // latest-release.json schema_version 1 parsing
        let manifest_json = serde_json::json!({
            "schema_version": 1,
            "version": "0.2.0",
            "tag_name": "v0.2.0",
            "published_at": "2026-12-20T00:00:00Z",
            "assets": {
                "macos_aarch64": {
                    "name": "EOStage_0.2.0_aarch64.dmg",
                    "size": 52428800,
                    "sha256": sha_ok
                }
            }
        });
        let parsed = parse_latest_release_manifest(
            manifest_json.to_string().as_bytes(),
            "v0.2.0",
            "EOStage_0.2.0_aarch64.dmg",
            "macos",
            "aarch64",
        )
        .expect("valid v1 manifest should parse");
        assert_eq!(parsed.sha256, Some(sha_ok));
        assert_eq!(parsed.size_bytes, Some(52428800));
        assert_eq!(parsed.published_at.as_deref(), Some("2026-12-20T00:00:00Z"));
    }

    #[test]
    fn rolling_speed_tracker_uses_recent_window_not_lifetime_average() {
        let t0 = Instant::now();
        let mut tracker = RollingSpeedTracker::new(t0);
        // Fast initial burst: 10 MB in 1.0s
        tracker.record(t0 + Duration::from_millis(500), 5_000_000);
        tracker.record(t0 + Duration::from_millis(1000), 10_000_000);
        // Slow trickle over the next 2.5s: +250 KB total (~100 KB/s)
        tracker.record(t0 + Duration::from_millis(1500), 10_050_000);
        tracker.record(t0 + Duration::from_millis(2000), 10_100_000);
        tracker.record(t0 + Duration::from_millis(2500), 10_150_000);
        tracker.record(t0 + Duration::from_millis(3000), 10_200_000);
        tracker.record(t0 + Duration::from_millis(3500), 10_250_000);

        let speed = tracker
            .speed_bytes_per_sec(t0 + Duration::from_millis(3500), 10_250_000)
            .expect("rolling speed available");
        assert!(
            speed < 300_000,
            "expected recent rolling speed (~100 KB/s), got {speed} B/s"
        );
        assert!(
            speed >= 50_000,
            "expected non-zero rolling speed (~100 KB/s), got {speed} B/s"
        );
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn multi_channel_discovery_uses_github_web_302_zero_quota_and_skips_api() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("multi-channel-gh-web");
        let app = test_application(tmp.path());
        let (asset_name, payload) = build_valid_host_installer_bytes();
        let expected_sha = format!("{:x}", Sha256::digest(&payload));
        let api_hits = Arc::new(AtomicUsize::new(0));
        let gitcode_hits = Arc::new(AtomicUsize::new(0));
        let api_hits_srv = Arc::clone(&api_hits);
        let gitcode_hits_srv = Arc::clone(&gitcode_hits);
        let sums_body = format!("{expected_sha}  {asset_name}\n");

        let (base, handle) = spawn_multi_route_http_server(6, move |path, _base| {
            if path == "/gh/releases/latest" {
                (
                    "302 Found".to_owned(),
                    vec![(
                        "Location".to_owned(),
                        "/hhanmj/EOStage/releases/tag/v0.2.0".to_owned(),
                    )],
                    Vec::new(),
                )
            } else if path == "/gh/download/v0.2.0/SHA256SUMS.txt" {
                (
                    "200 OK".to_owned(),
                    Vec::new(),
                    sums_body.as_bytes().to_vec(),
                )
            } else if path == "/gh/download/v0.2.0/latest-release.json" {
                (
                    "404 Not Found".to_owned(),
                    Vec::new(),
                    b"not found".to_vec(),
                )
            } else if path == "/gc/api/latest" {
                gitcode_hits_srv.fetch_add(1, Ordering::SeqCst);
                (
                    "500 Internal Server Error".to_owned(),
                    Vec::new(),
                    Vec::new(),
                )
            } else if path == "/gh/api/latest" {
                api_hits_srv.fetch_add(1, Ordering::SeqCst);
                ("403 Forbidden".to_owned(), Vec::new(), Vec::new())
            } else {
                ("404 Not Found".to_owned(), Vec::new(), Vec::new())
            }
        });

        let endpoints = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base}/gh/releases/latest"),
            github_download_base_url: format!("{base}/gh/download"),
            gitcode_api_latest_url: format!("{base}/gc/api/latest"),
            gitcode_download_base_url: format!("{base}/gc/download"),
            github_api_latest_url: format!("{base}/gh/api/latest"),
        };

        let (result, verified) = check_latest_release_multi_channel(
            &app,
            "0.1.2",
            &endpoints,
            Instant::now() + Duration::from_secs(10),
            true,
            false,
            &SystemProxyLookup::Fixed(None),
            None,
        );
        let _ = std::net::TcpStream::connect(base.trim_start_matches("http://"));
        handle.join().unwrap();

        assert_eq!(result.status, "update_available");
        assert!(result.has_update);
        assert_eq!(result.latest_version.as_deref(), Some("v0.2.0"));
        assert_eq!(result.installer_asset_name.as_deref(), Some(asset_name));
        assert_eq!(
            result.installer_sha256.as_deref(),
            Some(expected_sha.as_str())
        );
        assert!(result.github_release_url.is_some());
        assert!(result.gitcode_release_url.is_some());
        assert!(verified.is_some());
        assert_eq!(
            api_hits.load(Ordering::SeqCst),
            0,
            "GitHub Web 302 must NOT consume api.github.com quota"
        );
        assert_eq!(gitcode_hits.load(Ordering::SeqCst), 0);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn multi_channel_discovery_falls_back_to_gitcode_when_github_returns_403() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("multi-channel-gc-fallback");
        let app = test_application(tmp.path());
        let (asset_name, payload) = build_valid_host_installer_bytes();
        let expected_sha = format!("{:x}", Sha256::digest(&payload));
        let sums_body = format!("{expected_sha}  {asset_name}\n");
        let payload_len = payload.len();

        let (base, handle) = spawn_multi_route_http_server(6, move |path, base| {
            if path == "/gh/releases/latest" {
                (
                    "403 Forbidden".to_owned(),
                    Vec::new(),
                    b"rate limited".to_vec(),
                )
            } else if path == "/gc/api/latest" {
                let body = serde_json::json!({
                    "tag_name": "v0.2.0",
                    "draft": false,
                    "prerelease": false,
                    "created_at": "2026-12-20T00:00:00Z",
                    "body": "## Highlights\n- Dual mirror release",
                    "assets": [
                        {
                            "name": asset_name,
                            "browser_download_url": format!("{base}/gc/download/v0.2.0/{asset_name}"),
                            "size": payload_len
                        },
                        {
                            "name": "SHA256SUMS.txt",
                            "browser_download_url": format!("{base}/gc/download/v0.2.0/SHA256SUMS.txt"),
                            "size": sums_body.len()
                        }
                    ]
                })
                .to_string();
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "application/json".to_owned())],
                    body.into_bytes(),
                )
            } else if path == "/gc/download/v0.2.0/SHA256SUMS.txt" {
                (
                    "200 OK".to_owned(),
                    Vec::new(),
                    sums_body.as_bytes().to_vec(),
                )
            } else if path == "/gc/download/v0.2.0/latest-release.json" {
                ("404 Not Found".to_owned(), Vec::new(), Vec::new())
            } else {
                ("403 Forbidden".to_owned(), Vec::new(), Vec::new())
            }
        });

        let endpoints = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base}/gh/releases/latest"),
            github_download_base_url: format!("{base}/gh/download"),
            gitcode_api_latest_url: format!("{base}/gc/api/latest"),
            gitcode_download_base_url: format!("{base}/gc/download"),
            github_api_latest_url: format!("{base}/gh/api/latest"),
        };

        let (result, verified) = check_latest_release_multi_channel(
            &app,
            "0.1.2",
            &endpoints,
            Instant::now() + Duration::from_secs(10),
            true,
            false,
            &SystemProxyLookup::Fixed(None),
            None,
        );
        let _ = std::net::TcpStream::connect(base.trim_start_matches("http://"));
        handle.join().unwrap();

        assert_eq!(result.status, "update_available");
        assert!(result.has_update);
        assert_eq!(result.latest_version.as_deref(), Some("v0.2.0"));
        assert_eq!(
            result.installer_sha256.as_deref(),
            Some(expected_sha.as_str())
        );
        assert!(result.gitcode_release_url.is_some());
        assert!(result.github_release_url.is_some());
        assert!(verified.is_some());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn dual_mirror_download_gitcode_fast_path_succeeds_without_touching_github() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("dual-mirror-gc-fast");
        let app = test_application(tmp.path());
        let (asset_name, payload) = build_valid_host_installer_bytes();
        let expected_sha = format!("{:x}", Sha256::digest(&payload));
        let sums_body = format!("{expected_sha}  {asset_name}\n");
        let github_dl_hits = Arc::new(AtomicUsize::new(0));
        let github_dl_hits_srv = Arc::clone(&github_dl_hits);
        let payload_srv = payload.clone();
        let asset_dl_suffix = format!("/v0.2.0/{asset_name}");

        let (base, handle) = spawn_multi_route_http_server(8, move |path, _base| {
            if path == "/gh/releases/latest" {
                (
                    "302 Found".to_owned(),
                    vec![(
                        "Location".to_owned(),
                        "/hhanmj/EOStage/releases/tag/v0.2.0".to_owned(),
                    )],
                    Vec::new(),
                )
            } else if path == "/gh/download/v0.2.0/SHA256SUMS.txt" {
                (
                    "200 OK".to_owned(),
                    Vec::new(),
                    sums_body.as_bytes().to_vec(),
                )
            } else if path == "/gh/download/v0.2.0/latest-release.json" {
                ("404 Not Found".to_owned(), Vec::new(), Vec::new())
            } else if path == format!("/gc/download{asset_dl_suffix}") {
                ("200 OK".to_owned(), Vec::new(), payload_srv.clone())
            } else if path == format!("/gh/download{asset_dl_suffix}") {
                github_dl_hits_srv.fetch_add(1, Ordering::SeqCst);
                ("200 OK".to_owned(), Vec::new(), payload_srv.clone())
            } else {
                ("404 Not Found".to_owned(), Vec::new(), Vec::new())
            }
        });

        let endpoints = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base}/gh/releases/latest"),
            github_download_base_url: format!("{base}/gh/download"),
            gitcode_api_latest_url: format!("{base}/gc/api/latest"),
            gitcode_download_base_url: format!("{base}/gc/download"),
            github_api_latest_url: format!("{base}/gh/api/latest"),
        };

        let events: Arc<Mutex<Vec<AppUpdateDownloadProgress>>> = Arc::new(Mutex::new(Vec::new()));
        let events_cb = Arc::clone(&events);
        let in_flight = AtomicBool::new(false);
        let req = AppUpdateInstallRequest {
            version: "v0.2.0".to_owned(),
            attempt_id: Some("attempt-gc-fast".to_owned()),
            asset_name: Some(asset_name.to_owned()),
            expected_sha256: Some(expected_sha.clone()),
            launch_after_download: Some(false),
        };
        let res = download_and_apply_app_update_with_source_and_controls(
            &app,
            tmp.path(),
            "0.1.2",
            &req,
            MetadataDiscoverySource::MultiChannel(&endpoints),
            &in_flight,
            true,
            false,
            MAX_INSTALLER_BYTES,
            &SystemProxyLookup::Fixed(None),
            INSTALLER_STREAM_STALL_TIMEOUT,
            Some("attempt-gc-fast".to_owned()),
            None,
            Some(Arc::new(move |ev| {
                events_cb.lock().expect("lock events").push(ev);
            })),
        )
        .expect("GitCode fast-path download must succeed");
        let _ = std::net::TcpStream::connect(base.trim_start_matches("http://"));
        handle.join().unwrap();

        assert_eq!(res.sha256, expected_sha);
        assert_eq!(github_dl_hits.load(Ordering::SeqCst), 0);

        let recorded = events.lock().expect("lock events");
        assert!(!recorded.is_empty());
        let mut prev_seq = 0u64;
        for ev in recorded.iter() {
            assert!(
                ev.sequence > prev_seq,
                "progress sequence must be strictly monotonic"
            );
            prev_seq = ev.sequence;
            assert_eq!(ev.mirror.as_deref(), Some("gitcode"));
            assert!(ev.switching_from.is_none());
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn dual_mirror_download_fails_over_from_gitcode_404_and_sha_mismatch_to_github_cleaning_partial_file(
    ) {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        for (case_name, reason) in [
            ("http_404", "http_404"),
            ("sha256_mismatch", "sha256_mismatch"),
            ("http_400", "http_error"),
            ("encoding", "invalid_response"),
            ("zero_length", "invalid_response"),
        ] {
            let tmp = TestTempDir::new(&format!("dual-mirror-failover-{case_name}"));
            let app = test_application(tmp.path());
            let (asset_name, payload) = build_valid_host_installer_bytes();
            let expected_sha = format!("{:x}", Sha256::digest(&payload));
            let sums_body = format!("{expected_sha}  {asset_name}\n");
            let mut bad_payload = payload.clone();
            if let Some(last) = bad_payload.last_mut() {
                *last ^= 0xFF;
            }
            let payload_srv = payload.clone();
            let bad_payload_srv = bad_payload.clone();
            let asset_dl_suffix = format!("/v0.2.0/{asset_name}");

            let (base, handle) = spawn_multi_route_http_server(10, move |path, _base| {
                if path == "/gh/releases/latest" {
                    (
                        "302 Found".to_owned(),
                        vec![(
                            "Location".to_owned(),
                            "/hhanmj/EOStage/releases/tag/v0.2.0".to_owned(),
                        )],
                        Vec::new(),
                    )
                } else if path == "/gh/download/v0.2.0/SHA256SUMS.txt" {
                    (
                        "200 OK".to_owned(),
                        Vec::new(),
                        sums_body.as_bytes().to_vec(),
                    )
                } else if path == "/gh/download/v0.2.0/latest-release.json" {
                    ("404 Not Found".to_owned(), Vec::new(), Vec::new())
                } else if path == format!("/gc/download{asset_dl_suffix}") {
                    match case_name {
                        "sha256_mismatch" => {
                            ("200 OK".to_owned(), Vec::new(), bad_payload_srv.clone())
                        }
                        "http_400" => ("400 Bad Request".to_owned(), vec![], vec![]),
                        "encoding" => (
                            "200 OK".to_owned(),
                            vec![("Content-Encoding".into(), "gzip".into())],
                            payload_srv.clone(),
                        ),
                        "zero_length" => ("200 OK".to_owned(), vec![], vec![]),
                        _ => ("404 Not Found".to_owned(), Vec::new(), b"missing".to_vec()),
                    }
                } else if path == format!("/gh/download{asset_dl_suffix}") {
                    ("200 OK".to_owned(), Vec::new(), payload_srv.clone())
                } else {
                    ("404 Not Found".to_owned(), Vec::new(), Vec::new())
                }
            });

            let endpoints = ReleaseDiscoveryEndpoints {
                github_web_latest_url: format!("{base}/gh/releases/latest"),
                github_download_base_url: format!("{base}/gh/download"),
                gitcode_api_latest_url: format!("{base}/gc/api/latest"),
                gitcode_download_base_url: format!("{base}/gc/download"),
                github_api_latest_url: format!("{base}/gh/api/latest"),
            };

            let events: Arc<Mutex<Vec<AppUpdateDownloadProgress>>> =
                Arc::new(Mutex::new(Vec::new()));
            let events_cb = Arc::clone(&events);
            let in_flight = AtomicBool::new(false);
            let req = AppUpdateInstallRequest {
                version: "v0.2.0".to_owned(),
                attempt_id: Some(format!("attempt-{case_name}")),
                asset_name: Some(asset_name.to_owned()),
                expected_sha256: Some(expected_sha.clone()),
                launch_after_download: Some(false),
            };
            let res = download_and_apply_app_update_with_source_and_controls(
                &app,
                tmp.path(),
                "0.1.2",
                &req,
                MetadataDiscoverySource::MultiChannel(&endpoints),
                &in_flight,
                true,
                false,
                MAX_INSTALLER_BYTES,
                &SystemProxyLookup::Fixed(None),
                INSTALLER_STREAM_STALL_TIMEOUT,
                Some(format!("attempt-{case_name}")),
                None,
                Some(Arc::new(move |ev| {
                    events_cb.lock().expect("lock events").push(ev);
                })),
            )
            .unwrap_or_else(|e| panic!("case {case_name}: failover to GitHub must succeed: {e}"));
            let _ = std::net::TcpStream::connect(base.trim_start_matches("http://"));
            handle.join().unwrap();

            assert_eq!(res.sha256, expected_sha);

            let updates_dir = tmp.path().join("updates");
            fn assert_clean(dir: &Path) {
                for entry in fs::read_dir(dir).unwrap() {
                    let entry = entry.unwrap();
                    assert!(
                        !entry.file_name().to_string_lossy().starts_with(".part-"),
                        "leftover {:?}",
                        entry.path()
                    );
                    if entry.file_type().unwrap().is_dir() {
                        assert_clean(&entry.path());
                    }
                }
            }
            assert_clean(&updates_dir);

            let recorded = events.lock().expect("lock events");
            let mut prev_seq = 0u64;
            for ev in recorded.iter() {
                assert!(
                    ev.sequence > prev_seq,
                    "case {case_name}: sequence must be monotonic"
                );
                prev_seq = ev.sequence;
            }
            let switch_ev = recorded
                .iter()
                .find(|ev| ev.switching_from.as_deref() == Some("gitcode"))
                .unwrap_or_else(|| panic!("case {case_name}: expected mirror-switch event"));
            assert_eq!(switch_ev.mirror.as_deref(), Some("github"));
            assert_eq!(switch_ev.downloaded_bytes, 0);
            assert_eq!(switch_ev.speed_bytes_per_sec, Some(0));
            assert_eq!(switch_ev.switch_reason.as_deref(), Some(reason));
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn dual_mirror_download_user_cancellation_never_retries_secondary_mirror() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("dual-mirror-cancel-no-retry");
        let app = test_application(tmp.path());
        let (asset_name, payload) = build_valid_host_installer_bytes();
        let expected_sha = format!("{:x}", Sha256::digest(&payload));
        let sums_body = format!("{expected_sha}  {asset_name}\n");
        let github_dl_hits = Arc::new(AtomicUsize::new(0));
        let github_dl_hits_srv = Arc::clone(&github_dl_hits);
        let user_cancelled = Arc::new(AtomicBool::new(false));
        let cancel_trigger = Arc::clone(&user_cancelled);
        let asset_dl_suffix = format!("/v0.2.0/{asset_name}");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind cancel mock server");
        let addr = listener.local_addr().expect("cancel mock addr");
        let base = format!("http{}127.0.0.1:{}", "://", addr.port());
        let handle = std::thread::spawn(move || {
            for _ in 0..10 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let path = req_str
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                if path == "/gh/releases/latest" {
                    let resp = "HTTP/1.1 302 Found\r\nLocation: /hhanmj/EOStage/releases/tag/v0.2.0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes());
                } else if path == "/gh/download/v0.2.0/SHA256SUMS.txt" {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sums_body}",
                        sums_body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else if path == "/gh/download/v0.2.0/release-manifest.v1.json"
                    || path == "/gh/download/v0.2.0/release-manifest.v1.json.sig"
                    || path == "/gh/download/v0.2.0/latest-release.json"
                {
                    let resp =
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes());
                } else if path == format!("/gc/download{asset_dl_suffix}") {
                    let resp =
                        "HTTP/1.1 200 OK\r\nContent-Length: 1048576\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(&[0u8; 4096]);
                    let _ = stream.flush();
                    cancel_trigger.store(true, Ordering::Release);
                    std::thread::sleep(Duration::from_millis(600));
                } else if path == format!("/gh/download{asset_dl_suffix}") {
                    github_dl_hits_srv.fetch_add(1, Ordering::SeqCst);
                    let resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });

        let endpoints = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base}/gh/releases/latest"),
            github_download_base_url: format!("{base}/gh/download"),
            gitcode_api_latest_url: format!("{base}/gc/api/latest"),
            gitcode_download_base_url: format!("{base}/gc/download"),
            github_api_latest_url: format!("{base}/gh/api/latest"),
        };

        let in_flight = AtomicBool::new(false);
        let req = AppUpdateInstallRequest {
            version: "v0.2.0".to_owned(),
            attempt_id: Some("attempt-cancel".to_owned()),
            asset_name: Some(asset_name.to_owned()),
            expected_sha256: Some(expected_sha),
            launch_after_download: Some(false),
        };
        let err = download_and_apply_app_update_with_source_and_controls(
            &app,
            tmp.path(),
            "0.1.2",
            &req,
            MetadataDiscoverySource::MultiChannel(&endpoints),
            &in_flight,
            true,
            false,
            MAX_INSTALLER_BYTES,
            &SystemProxyLookup::Fixed(None),
            Duration::from_secs(2),
            Some("attempt-cancel".to_owned()),
            Some(user_cancelled),
            None,
        )
        .expect_err("user cancellation must abort download");
        let _ = std::net::TcpStream::connect(base.trim_start_matches("http://"));
        handle.join().unwrap();

        assert!(
            err.contains("UPDATE_DOWNLOAD_CANCELLED"),
            "expected UPDATE_DOWNLOAD_CANCELLED, got: {err}"
        );
        assert_eq!(
            github_dl_hits.load(Ordering::SeqCst),
            0,
            "user cancellation must NEVER fail over to secondary mirror"
        );
    }

    #[test]
    fn redirect_provider_and_raw_path_guards() {
        for (origin, target) in [
            ("github.com", "file-cdn.gitcode.com"),
            ("api.gitcode.com", "release-assets.githubusercontent.com"),
            ("api.github.com", "gitcode.com"),
            ("gitcode.com", "github.com"),
        ] {
            assert!(validate_redirect_provider(origin, target).is_err());
        }
        assert!(validate_redirect_provider("github.com", "objects.githubusercontent.com").is_ok());
        assert!(validate_redirect_provider("gitcode.com", "file-cdn.gitcode.com").is_ok());
        for id in ["", "12/extra", "1a", "１２", "123/"] {
            assert!(!is_allowed_installer_initial_url(
                "api.github.com",
                &format!("/repos/hhanmj/EOStage/releases/assets/{id}")
            ));
        }
        assert!(is_allowed_installer_initial_url(
            "api.github.com",
            "/repos/hhanmj/EOStage/releases/assets/123"
        ));
        for token in ["%2e", "%2E", "%2f", "%2F", "%5c", "%5C"] {
            let url = format!("https://github.com/{token}/hhanmj/EOStage/releases/latest");
            assert!(
                validate_url_against_allowlist(&url, UrlAllowlistKind::ReleaseCheck, false)
                    .is_err()
            );
            assert!(reject_encoded_traversal(&format!("../{token}/a")).is_err());
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn gitcode_incomplete_or_unpublished_metadata_never_supplies_install_authority() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        let tmp = TestTempDir::new("gitcode-trust");
        let app = test_application(tmp.path());
        let (name, bytes) = build_valid_host_installer_bytes();
        let digest = format!("{:x}", Sha256::digest(&bytes));
        for flag in [
            "draft",
            "prerelease",
            "release_status",
            "missing_sums",
            "invalid_manifest",
        ] {
            let sha = digest.clone();
            let (base, server) = spawn_multi_route_http_server(10, move |path, base| {
                if path.ends_with("SHA256SUMS.txt") {
                    return (
                        "200 OK".into(),
                        vec![],
                        format!("{sha}  {name}\n").into_bytes(),
                    );
                }
                let mut data = serde_json::json!({"tag_name":"v0.2.0","body":format!("{sha}  {name}"),"assets":[{"name":name,"browser_download_url":format!("{base}/download/{name}"),"digest":sha}]});
                if path == "/gc" {
                    match flag {
                        "draft" | "prerelease" => data[flag] = true.into(),
                        "release_status" => data[flag] = "pre".into(),
                        "invalid_manifest" => data["assets"].as_array_mut().unwrap().push(serde_json::json!({"name":"latest-release.json","browser_download_url":format!("{base}/manifest")})),
                        _ => {}
                    }
                    if flag != "missing_sums" {
                        data["assets"].as_array_mut().unwrap().push(serde_json::json!({"name":"SHA256SUMS.txt","browser_download_url":format!("{base}/SHA256SUMS.txt")}));
                    }
                }
                ("200 OK".into(), vec![], data.to_string().into_bytes())
            });
            let eps = ReleaseDiscoveryEndpoints {
                github_web_latest_url: String::new(),
                github_download_base_url: format!("{base}/gh/download"),
                gitcode_api_latest_url: format!("{base}/gc"),
                gitcode_download_base_url: format!("{base}/gc/download"),
                github_api_latest_url: format!("{base}/gh"),
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            let (gc, record) = check_latest_release_json_endpoint_inner(
                &app,
                "0.1.2",
                &eps.gitcode_api_latest_url,
                Some(&eps),
                true,
                deadline,
                true,
                false,
                &SystemProxyLookup::Fixed(None),
                None,
            );
            assert!(record.is_none() && gc.installer_sha256.is_none(), "{flag}");
            if matches!(flag, "draft" | "prerelease" | "release_status") {
                assert!(!gc.has_update);
            }
            let (_, verified) = check_latest_release_multi_channel(
                &app,
                "0.1.2",
                &eps,
                deadline,
                true,
                false,
                &SystemProxyLookup::Fixed(None),
                None,
            );
            assert_eq!(
                verified.unwrap().asset.sha256.as_deref(),
                Some(digest.as_str())
            );
            let _ = std::net::TcpStream::connect(base.trim_start_matches("http://"));
            server.join().unwrap();
        }
    }

    #[test]
    fn windows_nsis_update_args_enable_passive_inplace_update_and_relaunch() {
        assert_eq!(
            windows_nsis_installer_update_args(),
            &["/P", "/UPDATE", "/R"],
            "Windows NSIS in-app update must pass /P, /UPDATE, and /R so upgrade never halts on old uninstaller wizard"
        );
    }

    #[test]
    fn install_strategy_and_outcome_meta_handle_macos_app_tar_gz() {
        assert_eq!(
            install_strategy_for_asset("macos", "EOStage_0.1.4_aarch64.app.tar.gz"),
            "macos_app_tar_gz"
        );
        assert_eq!(
            install_strategy_for_asset("macos", "EOStage_0.1.4_aarch64.dmg"),
            "macos_installer"
        );
        assert_eq!(
            install_strategy_for_asset("windows", "EOStage_0.1.4_x64-setup.exe"),
            "windows_installer"
        );

        let (should_exit, msg) = build_install_outcome_meta(
            "macos_app_tar_gz",
            true,
            "EOStage_0.1.4_aarch64.app.tar.gz",
        );
        assert!(
            should_exit,
            "macOS atomic tar.gz swap must trigger exit for relaunch"
        );
        assert!(msg.contains("原地替换"));
    }

    #[test]
    fn signed_manifest_asset_selection_supports_macos_tar_and_dmg_fallback() {
        use crate::app_update_trust as trust;
        use base64::Engine as _;
        use ring::signature::{Ed25519KeyPair, KeyPair};
        use std::collections::BTreeMap;

        let seed = [0x5Au8; 32];
        let kp = Ed25519KeyPair::from_seed_unchecked(&seed).expect("valid test seed");
        let mut pub_bytes = [0u8; 32];
        pub_bytes.copy_from_slice(kp.public_key().as_ref());
        let keys = [trust::TrustedUpdateKey {
            key_id: trust::KEY_ID_PRIMARY,
            public_key_bytes: pub_bytes,
            active: true,
        }];

        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            trust::PLATFORM_WINDOWS_X86_64_NSIS.to_owned(),
            trust::ReleaseArtifactV1 {
                filename: "EOStage_0.1.4_x64-setup.exe".to_owned(),
                sha256: "a".repeat(64),
                size: 1000,
                install_kind: trust::INSTALL_KIND_WINDOWS_NSIS.to_owned(),
            },
        );
        artifacts.insert(
            trust::PLATFORM_DARWIN_AARCH64_APP_TAR.to_owned(),
            trust::ReleaseArtifactV1 {
                filename: "EOStage_0.1.4_aarch64.app.tar.gz".to_owned(),
                sha256: "b".repeat(64),
                size: 2000,
                install_kind: trust::INSTALL_KIND_MACOS_APP_TAR_GZ.to_owned(),
            },
        );
        artifacts.insert(
            trust::PLATFORM_DARWIN_AARCH64_DMG.to_owned(),
            trust::ReleaseArtifactV1 {
                filename: "EOStage_0.1.4_aarch64.dmg".to_owned(),
                sha256: "c".repeat(64),
                size: 3000,
                install_kind: trust::INSTALL_KIND_MACOS_DMG.to_owned(),
            },
        );
        let manifest = trust::ReleaseManifestV1 {
            schema_version: 1,
            key_id: trust::KEY_ID_PRIMARY.to_owned(),
            version: "0.1.4".to_owned(),
            tag: "v0.1.4".to_owned(),
            published_at: "2026-12-25T10:00:00Z".to_owned(),
            min_supported_version: Some("0.1.0".to_owned()),
            notes_summary_zh: None,
            artifacts,
        };
        let manifest_bytes = serde_json::to_vec(&manifest).expect("serialize manifest");
        let sig_b64 = base64::engine::general_purpose::STANDARD.encode(kp.sign(&manifest_bytes));
        let endpoints = ReleaseDiscoveryEndpoints {
            github_web_latest_url: String::new(),
            github_download_base_url: "https://github.com/hhanmj/EOStage/releases/download"
                .to_owned(),
            gitcode_api_latest_url: String::new(),
            gitcode_download_base_url: "https://gitcode.com/hhanmj/EOStage/releases/download"
                .to_owned(),
            github_api_latest_url: String::new(),
        };

        // macOS writable bundle -> selects .app.tar.gz with macos_app_tar_gz strategy.
        let (mac_tar, pub_at) = select_verified_manifest_asset(
            &manifest_bytes,
            &sig_b64,
            "0.1.3",
            "v0.1.4",
            "macos",
            "aarch64",
            MacosBundleUpdateMode::AtomicTarGz,
            Some(&endpoints),
            None,
            false,
            false,
            &keys,
        )
        .expect("verified macos tar manifest")
        .expect("macos tar asset selected");
        assert_eq!(mac_tar.asset_name, "EOStage_0.1.4_aarch64.app.tar.gz");
        assert_eq!(mac_tar.install_strategy, "macos_app_tar_gz");
        assert_eq!(mac_tar.sha256.as_deref(), Some("b".repeat(64).as_str()));
        assert_eq!(mac_tar.size_bytes, Some(2000));
        assert_eq!(pub_at.as_deref(), Some("2026-12-25T10:00:00Z"));

        // macOS read-only/DMG/translocated bundle -> gracefully falls back to .dmg.
        let (mac_dmg, _) = select_verified_manifest_asset(
            &manifest_bytes,
            &sig_b64,
            "0.1.3",
            "v0.1.4",
            "macos",
            "aarch64",
            MacosBundleUpdateMode::DmgFallback,
            Some(&endpoints),
            None,
            false,
            false,
            &keys,
        )
        .expect("verified macos dmg fallback manifest")
        .expect("macos dmg asset selected");
        assert_eq!(mac_dmg.asset_name, "EOStage_0.1.4_aarch64.dmg");
        assert_eq!(mac_dmg.install_strategy, "macos_installer");
        assert_eq!(mac_dmg.sha256.as_deref(), Some("c".repeat(64).as_str()));

        // Windows -> selects .exe with windows_installer strategy.
        let (win_exe, _) = select_verified_manifest_asset(
            &manifest_bytes,
            &sig_b64,
            "0.1.3",
            "v0.1.4",
            "windows",
            "x86_64",
            MacosBundleUpdateMode::DmgFallback,
            Some(&endpoints),
            None,
            false,
            false,
            &keys,
        )
        .expect("verified windows manifest")
        .expect("windows asset selected");
        assert_eq!(win_exe.asset_name, "EOStage_0.1.4_x64-setup.exe");
        assert_eq!(win_exe.install_strategy, "windows_installer");

        // Tag mismatch fails closed.
        let tag_err = select_verified_manifest_asset(
            &manifest_bytes,
            &sig_b64,
            "0.1.3",
            "v0.1.5",
            "macos",
            "aarch64",
            MacosBundleUpdateMode::AtomicTarGz,
            Some(&endpoints),
            None,
            false,
            false,
            &keys,
        )
        .expect_err("tag mismatch must fail closed");
        assert_eq!(tag_err.code, trust::ERR_UPDATE_MANIFEST_INVALID);

        // Read-only bundle paths always resolve to DmgFallback.
        let vol_bundle = Path::new("/Volumes").join("EOStage").join("EOStage.app");
        assert_eq!(
            detect_macos_bundle_update_mode(Some(&vol_bundle)),
            MacosBundleUpdateMode::DmgFallback
        );
        assert_eq!(
            detect_macos_bundle_update_mode(Some(Path::new(
                "/private/var/folders/xx/yy/T/AppTranslocation/abc/d/EOStage.app"
            ))),
            MacosBundleUpdateMode::DmgFallback
        );
        #[cfg(target_os = "macos")]
        {
            let tmp = TestTempDir::new("upd-macos-writable-mode");
            let app = tmp.path().join("EOStage.app");
            let macos_dir = app.join("Contents").join("MacOS");
            fs::create_dir_all(&macos_dir).expect("create fake app dir");
            fs::write(
                app.join("Contents").join("Info.plist"),
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>org.eostage.desktop</string>
<key>CFBundleShortVersionString</key><string>0.1.3</string>
<key>CFBundleExecutable</key><string>EOStage</string>
</dict></plist>"#,
            )
            .expect("write plist");
            assert_eq!(
                detect_macos_bundle_update_mode(Some(&app)),
                MacosBundleUpdateMode::AtomicTarGz
            );
        }
    }

    #[test]
    fn tun_fake_ip_allows_ipv6_ula_and_ipv4_benchmark_while_blocking_private_ssrf() {
        assert!(is_tun_fake_ip("198.18.0.1".parse().unwrap()));
        assert!(is_tun_fake_ip("198.19.255.254".parse().unwrap()));
        assert!(is_tun_fake_ip("::ffff:198.18.0.42".parse().unwrap()));
        assert!(is_tun_fake_ip("fc00::1".parse().unwrap()));
        assert!(is_tun_fake_ip("fd12:3456:789a::1".parse().unwrap()));

        for forbidden in [
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "::ffff:10.0.0.1",
            "::ffff:192.168.1.10",
            "fe80::1",
        ] {
            let ip: IpAddr = forbidden.parse().unwrap();
            assert!(
                !is_tun_fake_ip(ip),
                "{forbidden} must not be treated as TUN fake IP"
            );
            assert!(is_forbidden_ip(ip), "{forbidden} must remain forbidden");
        }
    }

    #[test]
    fn direct_dns_poisoning_on_allowlist_is_retryable_while_private_ip_is_terminal_ssrf() {
        let deadline = Instant::now() + Duration::from_secs(5);

        for (host, ip_str) in [
            ("github.com", "0.0.0.0"),
            ("api.github.com", "127.0.0.1"),
            ("gitcode.com", "::"),
            ("objects.githubusercontent.com", "::1"),
            ("file-cdn.gitcode.com", "::ffff:127.0.0.1"),
        ] {
            let ip: IpAddr = ip_str.parse().unwrap();
            let err = resolve_host_with_deadline_using(
                host,
                443,
                deadline,
                "UPDATE_CHECK_TIMEOUT",
                false,
                move |_, p| Ok(vec![SocketAddr::new(ip, p)]),
            )
            .unwrap_err();
            assert!(
                err.is_retryable(),
                "{host} -> {ip_str} must be RetryableTransport, got {err:?}"
            );
            assert!(err.message().contains(UPDATE_DNS_POISONED_OR_LOOPBACK_CODE));
            assert_eq!(classify_mirror_switch_reason(&err), Some("dns_poisoned"));
        }

        let ula_addrs = resolve_host_with_deadline_using(
            "github.com",
            443,
            deadline,
            "UPDATE_CHECK_TIMEOUT",
            false,
            |_, p| Ok(vec![SocketAddr::new("fc00::1234".parse().unwrap(), p)]),
        )
        .expect("official host IPv6 ULA Fake-IP should be permitted");
        assert_eq!(ula_addrs.unwrap().len(), 1);

        let fake_ipv4_addrs = resolve_host_with_deadline_using(
            "api.github.com",
            443,
            deadline,
            "UPDATE_CHECK_TIMEOUT",
            false,
            |_, p| Ok(vec![SocketAddr::new("198.18.0.1".parse().unwrap(), p)]),
        )
        .expect("official host 198.18.0.0/15 Fake-IP should be permitted");
        assert_eq!(fake_ipv4_addrs.unwrap().len(), 1);

        for private_ip in ["10.0.0.1", "172.16.0.1", "192.168.1.1", "169.254.169.254"] {
            let ip: IpAddr = private_ip.parse().unwrap();
            let err = resolve_host_with_deadline_using(
                "github.com",
                443,
                deadline,
                "UPDATE_CHECK_TIMEOUT",
                false,
                move |_, p| Ok(vec![SocketAddr::new(ip, p)]),
            )
            .unwrap_err();
            assert!(!err.is_retryable(), "{private_ip} must stay Terminal");
            assert!(err.message().contains("SSRF_FORBIDDEN_RESOLVED_IP"));
            assert_eq!(classify_mirror_switch_reason(&err), None);
        }

        for non_allowlist_ip in [
            "127.0.0.1",
            "fc00::1",
            "fd12:3456:789a::1",
            "198.18.0.1",
            "::ffff:198.18.0.42",
        ] {
            let ip: IpAddr = non_allowlist_ip.parse().unwrap();
            let err = resolve_host_with_deadline_using(
                "untrusted.example.com",
                443,
                deadline,
                "UPDATE_CHECK_TIMEOUT",
                false,
                move |_, p| Ok(vec![SocketAddr::new(ip, p)]),
            )
            .unwrap_err();
            assert!(
                !err.is_retryable(),
                "untrusted host -> {non_allowlist_ip} must stay Terminal"
            );
            assert!(
                err.message().contains("SSRF_FORBIDDEN_RESOLVED_IP"),
                "untrusted host -> {non_allowlist_ip} got {err:?}"
            );
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn multi_channel_fails_closed_when_signed_manifest_sig_stripped_or_invalid() {
        struct RequireSignedGuard(bool);
        impl Drop for RequireSignedGuard {
            fn drop(&mut self) {
                REQUIRE_SIGNED_MANIFEST_IN_TEST.with(|flag| flag.set(self.0));
            }
        }
        let prev = REQUIRE_SIGNED_MANIFEST_IN_TEST.with(|flag| flag.replace(true));
        let _guard = RequireSignedGuard(prev);

        let tmp = TestTempDir::new("upd-signed-fail-closed");
        let app = test_application(tmp.path());
        let valid_sha = "d".repeat(64);
        let asset_name =
            expected_official_asset_name("v0.2.0", current_host_os_tag(), std::env::consts::ARCH)
                .expect("asset name");
        let sums_body = format!("{valid_sha}  {asset_name}\n");

        // Case 1: release-manifest.v1.json present, .sig stripped (404) -> MUST fail closed
        // and MUST NOT fall back to unsigned SHA256SUMS.txt or Channel 2/3.
        let (base_stripped, server_stripped) =
            spawn_multi_route_http_server(6, move |path, base| {
                if path == "/gh/latest" {
                    (
                        "302 Found".to_owned(),
                        vec![(
                            "Location".to_owned(),
                            format!("{base}/hhanmj/EOStage/releases/tag/v0.2.0"),
                        )],
                        Vec::new(),
                    )
                } else if path == "/gh/download/v0.2.0/release-manifest.v1.json" {
                    (
                        "200 OK".to_owned(),
                        vec![("Content-Type".to_owned(), "application/json".to_owned())],
                        b"{}".to_vec(),
                    )
                } else if path == "/gh/download/v0.2.0/SHA256SUMS.txt" {
                    (
                        "200 OK".to_owned(),
                        vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                        sums_body.clone().into_bytes(),
                    )
                } else {
                    ("404 Not Found".to_owned(), vec![], Vec::new())
                }
            });
        let eps = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base_stripped}/gh/latest"),
            github_download_base_url: format!("{base_stripped}/gh/download"),
            gitcode_api_latest_url: format!("{base_stripped}/gc/latest"),
            gitcode_download_base_url: format!("{base_stripped}/gc/download"),
            github_api_latest_url: format!("{base_stripped}/gh/api"),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let (res, rec) = check_latest_release_multi_channel(
            &app,
            "0.1.3",
            &eps,
            deadline,
            true,
            false,
            &SystemProxyLookup::Fixed(None),
            None,
        );
        assert!(
            rec.is_none(),
            "stripped .sig must never produce verified record"
        );
        assert_eq!(res.status, "offline_error");
        assert!(
            res.message_zh.contains("UPDATE_SIGNATURE_INVALID"),
            "expected UPDATE_SIGNATURE_INVALID, got: {}",
            res.message_zh
        );
        let _ = std::net::TcpStream::connect(base_stripped.trim_start_matches("http://"));
        let _ = server_stripped.join();

        // Case 2: Both manifest and .sig present with invalid signature -> MUST fail closed.
        let (base_bad, server_bad) = spawn_multi_route_http_server(6, move |path, base| {
            if path == "/gh/latest" {
                (
                    "302 Found".to_owned(),
                    vec![(
                        "Location".to_owned(),
                        format!("{base}/hhanmj/EOStage/releases/tag/v0.2.0"),
                    )],
                    Vec::new(),
                )
            } else if path == "/gh/download/v0.2.0/release-manifest.v1.json" {
                let body = r#"{"schema_version":1,"key_id":"eostage-release-2026-primary","version":"0.2.0","tag":"v0.2.0","published_at":"2026-12-25T10:00:00Z","artifacts":{}}"#;
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "application/json".to_owned())],
                    body.as_bytes().to_vec(),
                )
            } else if path == "/gh/download/v0.2.0/release-manifest.v1.json.sig" {
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    b"AAAA\n".to_vec(),
                )
            } else {
                ("404 Not Found".to_owned(), vec![], Vec::new())
            }
        });
        let eps_bad = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base_bad}/gh/latest"),
            github_download_base_url: format!("{base_bad}/gh/download"),
            gitcode_api_latest_url: format!("{base_bad}/gc/latest"),
            gitcode_download_base_url: format!("{base_bad}/gc/download"),
            github_api_latest_url: format!("{base_bad}/gh/api"),
        };
        let (res_bad, rec_bad) = check_latest_release_multi_channel(
            &app,
            "0.1.3",
            &eps_bad,
            Instant::now() + Duration::from_secs(10),
            true,
            false,
            &SystemProxyLookup::Fixed(None),
            None,
        );
        assert!(rec_bad.is_none());
        assert_eq!(res_bad.status, "offline_error");
        assert!(
            res_bad.message_zh.contains("UPDATE_SIGNATURE_INVALID"),
            "expected UPDATE_SIGNATURE_INVALID, got: {}",
            res_bad.message_zh
        );
        let _ = std::net::TcpStream::connect(base_bad.trim_start_matches("http://"));
        let _ = server_bad.join();
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn unsigned_release_missing_both_manifest_and_sig_fails_closed_when_required() {
        struct RequireSignedGuard(bool);
        impl Drop for RequireSignedGuard {
            fn drop(&mut self) {
                REQUIRE_SIGNED_MANIFEST_IN_TEST.with(|flag| flag.set(self.0));
            }
        }
        let prev = REQUIRE_SIGNED_MANIFEST_IN_TEST.with(|flag| flag.replace(true));
        let _guard = RequireSignedGuard(prev);

        let tmp = TestTempDir::new("upd-unsigned-both-missing");
        let app = test_application(tmp.path());
        let valid_sha = "e".repeat(64);
        let asset_name =
            expected_official_asset_name("v0.2.0", current_host_os_tag(), std::env::consts::ARCH)
                .expect("asset name");
        let sums_body = format!("{valid_sha}  {asset_name}\n");

        // Channel 1 serves valid SHA256SUMS.txt but returns 404 for both manifest & .sig.
        let (base, server) = spawn_multi_route_http_server(6, move |path, base| {
            if path == "/gh/latest" {
                (
                    "302 Found".to_owned(),
                    vec![(
                        "Location".to_owned(),
                        format!("{base}/hhanmj/EOStage/releases/tag/v0.2.0"),
                    )],
                    Vec::new(),
                )
            } else if path == "/gh/download/v0.2.0/SHA256SUMS.txt" {
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    sums_body.clone().into_bytes(),
                )
            } else {
                ("404 Not Found".to_owned(), vec![], Vec::new())
            }
        });
        let eps = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base}/gh/latest"),
            github_download_base_url: format!("{base}/gh/download"),
            gitcode_api_latest_url: format!("{base}/gc/latest"),
            gitcode_download_base_url: format!("{base}/gc/download"),
            github_api_latest_url: format!("{base}/gh/api"),
        };
        let (res, rec) = check_latest_release_multi_channel(
            &app,
            "0.1.3",
            &eps,
            Instant::now() + Duration::from_secs(10),
            true,
            false,
            &SystemProxyLookup::Fixed(None),
            None,
        );
        assert!(
            rec.is_none(),
            "unsigned release must never produce verified record"
        );
        assert_eq!(res.status, "offline_error");
        assert!(
            res.message_zh.contains("UPDATE_SIGNATURE_INVALID"),
            "expected UPDATE_SIGNATURE_INVALID, got: {}",
            res.message_zh
        );
        let _ = std::net::TcpStream::connect(base.trim_start_matches("http://"));
        let _ = server.join();
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn inactive_trust_keys_fall_back_to_sha256sums_for_v015_signed_and_unsigned_releases() {
        let tmp = TestTempDir::new("upd-inactive-keys-v015-fallback");
        let app = test_application(tmp.path());
        let valid_sha = "a".repeat(64);
        let asset_name =
            expected_official_asset_name("v0.1.5", current_host_os_tag(), std::env::consts::ARCH)
                .expect("asset name");
        let sums_body = format!("{valid_sha}  {asset_name}\n");
        let latest_json = serde_json::json!({
            "schema_version": 1,
            "version": "0.1.5",
            "tag_name": "v0.1.5",
            "published_at": "2026-12-30T10:00:00Z",
            "assets": {
                "windows_x64": {
                    "name": "EOStage_0.1.5_x64-setup.exe",
                    "size": 123456,
                    "sha256": valid_sha,
                },
                "macos_aarch64": {
                    "name": "EOStage_0.1.5_aarch64.dmg",
                    "size": 123456,
                    "sha256": valid_sha,
                },
            }
        })
        .to_string();

        // Explicit all-zero inactive key slots exercise legacy SHA-256 fallback even when
        // the production TRUSTED_ED25519_KEYS table has an active primary key.
        let inactive_keys = [
            crate::app_update_trust::TrustedUpdateKey {
                key_id: crate::app_update_trust::KEY_ID_PRIMARY,
                public_key_bytes: [0u8; crate::app_update_trust::ED25519_PUBLIC_KEY_LEN],
                active: false,
            },
            crate::app_update_trust::TrustedUpdateKey {
                key_id: crate::app_update_trust::KEY_ID_STANDBY,
                public_key_bytes: [0u8; crate::app_update_trust::ED25519_PUBLIC_KEY_LEN],
                active: false,
            },
        ];

        // Case 1: v0.1.5 publishes release-manifest.v1.json + .sig signed by a future key
        // alongside SHA256SUMS.txt + latest-release.json. With inactive keys,
        // v0.1.4 skips Ed25519 verification and discovers v0.1.5 cleanly via SHA-256.
        let sums_1 = sums_body.clone();
        let latest_1 = latest_json.clone();
        let (base_signed, server_signed) = spawn_multi_route_http_server(6, move |path, base| {
            if path == "/gh/latest" {
                (
                    "302 Found".to_owned(),
                    vec![(
                        "Location".to_owned(),
                        format!("{base}/hhanmj/EOStage/releases/tag/v0.1.5"),
                    )],
                    Vec::new(),
                )
            } else if path == "/gh/download/v0.1.5/release-manifest.v1.json" {
                let body = r#"{"schema_version":1,"key_id":"future-2027-key","version":"0.1.5","tag":"v0.1.5","published_at":"2026-12-30T10:00:00Z","artifacts":{}}"#;
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "application/json".to_owned())],
                    body.as_bytes().to_vec(),
                )
            } else if path == "/gh/download/v0.1.5/release-manifest.v1.json.sig" {
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    b"FUTURE_SIG\n".to_vec(),
                )
            } else if path == "/gh/download/v0.1.5/SHA256SUMS.txt" {
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    sums_1.clone().into_bytes(),
                )
            } else if path == "/gh/download/v0.1.5/latest-release.json" {
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "application/json".to_owned())],
                    latest_1.clone().into_bytes(),
                )
            } else {
                ("404 Not Found".to_owned(), vec![], Vec::new())
            }
        });
        let eps_signed = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base_signed}/gh/latest"),
            github_download_base_url: format!("{base_signed}/gh/download"),
            gitcode_api_latest_url: format!("{base_signed}/gc/latest"),
            gitcode_download_base_url: format!("{base_signed}/gc/download"),
            github_api_latest_url: format!("{base_signed}/gh/api"),
        };
        let (res_signed, rec_signed) = check_latest_release_multi_channel_with_keys(
            &app,
            "0.1.4",
            &eps_signed,
            Instant::now() + Duration::from_secs(10),
            true,
            false,
            &SystemProxyLookup::Fixed(None),
            None,
            &inactive_keys,
        );
        assert_eq!(res_signed.status, "update_available", "{res_signed:?}");
        assert!(res_signed.has_update);
        assert_eq!(res_signed.latest_version.as_deref(), Some("v0.1.5"));
        assert_eq!(
            res_signed.installer_sha256.as_deref(),
            Some(valid_sha.as_str())
        );
        assert!(rec_signed.is_some());
        let _ = std::net::TcpStream::connect(base_signed.trim_start_matches("http://"));
        let _ = server_signed.join();

        // Case 2: v0.1.5 has NO signed manifest (only SHA256SUMS.txt + latest-release.json).
        let sums_2 = sums_body.clone();
        let latest_2 = latest_json.clone();
        let (base_unsigned, server_unsigned) =
            spawn_multi_route_http_server(6, move |path, base| {
                if path == "/gh/latest" {
                    (
                        "302 Found".to_owned(),
                        vec![(
                            "Location".to_owned(),
                            format!("{base}/hhanmj/EOStage/releases/tag/v0.1.5"),
                        )],
                        Vec::new(),
                    )
                } else if path == "/gh/download/v0.1.5/SHA256SUMS.txt" {
                    (
                        "200 OK".to_owned(),
                        vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                        sums_2.clone().into_bytes(),
                    )
                } else if path == "/gh/download/v0.1.5/latest-release.json" {
                    (
                        "200 OK".to_owned(),
                        vec![("Content-Type".to_owned(), "application/json".to_owned())],
                        latest_2.clone().into_bytes(),
                    )
                } else {
                    ("404 Not Found".to_owned(), vec![], Vec::new())
                }
            });
        let eps_unsigned = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base_unsigned}/gh/latest"),
            github_download_base_url: format!("{base_unsigned}/gh/download"),
            gitcode_api_latest_url: format!("{base_unsigned}/gc/latest"),
            gitcode_download_base_url: format!("{base_unsigned}/gc/download"),
            github_api_latest_url: format!("{base_unsigned}/gh/api"),
        };
        let (res_unsigned, rec_unsigned) = check_latest_release_multi_channel_with_keys(
            &app,
            "0.1.4",
            &eps_unsigned,
            Instant::now() + Duration::from_secs(10),
            true,
            false,
            &SystemProxyLookup::Fixed(None),
            None,
            &inactive_keys,
        );
        assert_eq!(res_unsigned.status, "update_available", "{res_unsigned:?}");
        assert!(res_unsigned.has_update);
        assert_eq!(res_unsigned.latest_version.as_deref(), Some("v0.1.5"));
        assert_eq!(
            res_unsigned.installer_sha256.as_deref(),
            Some(valid_sha.as_str())
        );
        assert!(rec_unsigned.is_some());
        let _ = std::net::TcpStream::connect(base_unsigned.trim_start_matches("http://"));
        let _ = server_unsigned.join();

        // Case 3: Channel 2/3 JSON endpoint with future-signed assets listed alongside
        // SHA256SUMS.txt also falls back cleanly when no active trust key is embedded.
        let sums_3 = sums_body;
        let asset_name_3 = asset_name;
        let (base_json, server_json) = spawn_multi_route_http_server(6, move |path, base| {
            if path == "/gh/api" {
                let body = serde_json::json!({
                    "tag_name": "v0.1.5",
                    "draft": false,
                    "prerelease": false,
                    "html_url": format!("{base}/hhanmj/EOStage/releases/tag/v0.1.5"),
                    "assets": [
                        {
                            "name": "release-manifest.v1.json",
                            "browser_download_url": format!("{base}/dl/release-manifest.v1.json")
                        },
                        {
                            "name": "release-manifest.v1.json.sig",
                            "browser_download_url": format!("{base}/dl/release-manifest.v1.json.sig")
                        },
                        {
                            "name": "SHA256SUMS.txt",
                            "browser_download_url": format!("{base}/dl/SHA256SUMS.txt")
                        },
                        {
                            "name": asset_name_3,
                            "browser_download_url": format!("{base}/dl/{asset_name_3}")
                        }
                    ]
                })
                .to_string();
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "application/json".to_owned())],
                    body.into_bytes(),
                )
            } else if path == "/dl/SHA256SUMS.txt" {
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    sums_3.clone().into_bytes(),
                )
            } else {
                ("404 Not Found".to_owned(), vec![], Vec::new())
            }
        });
        let (res_json, rec_json) = check_latest_release_json_endpoint_with_keys(
            &app,
            "0.1.4",
            &format!("{base_json}/gh/api"),
            None,
            false,
            Instant::now() + Duration::from_secs(10),
            true,
            false,
            &SystemProxyLookup::Fixed(None),
            None,
            &inactive_keys,
        );
        assert_eq!(res_json.status, "update_available", "{res_json:?}");
        assert!(res_json.has_update);
        assert_eq!(res_json.latest_version.as_deref(), Some("v0.1.5"));
        assert_eq!(
            res_json.installer_sha256.as_deref(),
            Some(valid_sha.as_str())
        );
        assert!(rec_json.is_some());
        let _ = std::net::TcpStream::connect(base_json.trim_start_matches("http://"));
        let _ = server_json.join();
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn active_trust_key_strictly_enforces_fail_closed_without_test_flag() {
        use base64::Engine as _;
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("keygen");
        let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("parse kp");
        let mut pub_bytes = [0u8; 32];
        pub_bytes.copy_from_slice(kp.public_key().as_ref());
        let active_keys = [crate::app_update_trust::TrustedUpdateKey {
            key_id: "eostage-release-2026-primary",
            public_key_bytes: pub_bytes,
            active: true,
        }];

        let tmp = TestTempDir::new("upd-active-key-fail-closed");
        let app = test_application(tmp.path());
        let valid_sha = "b".repeat(64);
        let asset_name =
            expected_official_asset_name("v0.1.5", current_host_os_tag(), std::env::consts::ARCH)
                .expect("asset name");
        let sums_body = format!("{valid_sha}  {asset_name}\n");

        // Case 1: missing manifest + .sig -> MUST fail closed with UPDATE_SIGNATURE_INVALID.
        let sums_missing = sums_body.clone();
        let (base_missing, server_missing) = spawn_multi_route_http_server(6, move |path, base| {
            if path == "/gh/latest" {
                (
                    "302 Found".to_owned(),
                    vec![(
                        "Location".to_owned(),
                        format!("{base}/hhanmj/EOStage/releases/tag/v0.1.5"),
                    )],
                    Vec::new(),
                )
            } else if path == "/gh/download/v0.1.5/SHA256SUMS.txt" {
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    sums_missing.clone().into_bytes(),
                )
            } else {
                ("404 Not Found".to_owned(), vec![], Vec::new())
            }
        });
        let eps_missing = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base_missing}/gh/latest"),
            github_download_base_url: format!("{base_missing}/gh/download"),
            gitcode_api_latest_url: format!("{base_missing}/gc/latest"),
            gitcode_download_base_url: format!("{base_missing}/gc/download"),
            github_api_latest_url: format!("{base_missing}/gh/api"),
        };
        let (res_missing, rec_missing) = check_latest_release_multi_channel_with_keys(
            &app,
            "0.1.4",
            &eps_missing,
            Instant::now() + Duration::from_secs(10),
            true,
            false,
            &SystemProxyLookup::Fixed(None),
            None,
            &active_keys,
        );
        assert!(rec_missing.is_none());
        assert_eq!(res_missing.status, "offline_error");
        assert!(
            res_missing.message_zh.contains("UPDATE_SIGNATURE_INVALID"),
            "expected UPDATE_SIGNATURE_INVALID, got: {}",
            res_missing.message_zh
        );
        let _ = std::net::TcpStream::connect(base_missing.trim_start_matches("http://"));
        let _ = server_missing.join();

        // Case 2: manifest signed by an untrusted key_id -> MUST fail closed.
        let other_pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("other keygen");
        let other_kp = Ed25519KeyPair::from_pkcs8(other_pkcs8.as_ref()).expect("other kp");
        let untrusted_manifest = r#"{"schema_version":1,"key_id":"untrusted-key","version":"0.1.5","tag":"v0.1.5","published_at":"2026-12-30T10:00:00Z","artifacts":{}}"#;
        let untrusted_sig = base64::engine::general_purpose::STANDARD
            .encode(other_kp.sign(untrusted_manifest.as_bytes()).as_ref());
        let sums_untrusted = sums_body.clone();
        let (base_untrusted, server_untrusted) =
            spawn_multi_route_http_server(6, move |path, base| {
                if path == "/gh/latest" {
                    (
                        "302 Found".to_owned(),
                        vec![(
                            "Location".to_owned(),
                            format!("{base}/hhanmj/EOStage/releases/tag/v0.1.5"),
                        )],
                        Vec::new(),
                    )
                } else if path == "/gh/download/v0.1.5/release-manifest.v1.json" {
                    (
                        "200 OK".to_owned(),
                        vec![("Content-Type".to_owned(), "application/json".to_owned())],
                        untrusted_manifest.as_bytes().to_vec(),
                    )
                } else if path == "/gh/download/v0.1.5/release-manifest.v1.json.sig" {
                    (
                        "200 OK".to_owned(),
                        vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                        format!("{untrusted_sig}\n").into_bytes(),
                    )
                } else if path == "/gh/download/v0.1.5/SHA256SUMS.txt" {
                    (
                        "200 OK".to_owned(),
                        vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                        sums_untrusted.clone().into_bytes(),
                    )
                } else {
                    ("404 Not Found".to_owned(), vec![], Vec::new())
                }
            });
        let eps_untrusted = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base_untrusted}/gh/latest"),
            github_download_base_url: format!("{base_untrusted}/gh/download"),
            gitcode_api_latest_url: format!("{base_untrusted}/gc/latest"),
            gitcode_download_base_url: format!("{base_untrusted}/gc/download"),
            github_api_latest_url: format!("{base_untrusted}/gh/api"),
        };
        let (res_untrusted, rec_untrusted) = check_latest_release_multi_channel_with_keys(
            &app,
            "0.1.4",
            &eps_untrusted,
            Instant::now() + Duration::from_secs(10),
            true,
            false,
            &SystemProxyLookup::Fixed(None),
            None,
            &active_keys,
        );
        assert!(rec_untrusted.is_none());
        assert_eq!(res_untrusted.status, "offline_error");
        assert!(
            res_untrusted
                .message_zh
                .contains("UPDATE_SIGNATURE_INVALID"),
            "expected UPDATE_SIGNATURE_INVALID, got: {}",
            res_untrusted.message_zh
        );
        let _ = std::net::TcpStream::connect(base_untrusted.trim_start_matches("http://"));
        let _ = server_untrusted.join();

        // Case 3: Production TRUSTED_ED25519_KEYS is active and rejects forged signatures
        // for KEY_ID_PRIMARY without needing REQUIRE_SIGNED_MANIFEST_IN_TEST.
        assert!(signed_manifest_enforcement_enabled(
            crate::app_update_trust::TRUSTED_ED25519_KEYS
        ));
        assert!(!allow_unsigned_legacy_fallback(
            false,
            crate::app_update_trust::TRUSTED_ED25519_KEYS
        ));
        let forged_primary_manifest = r#"{"schema_version":1,"key_id":"eostage-release-2026-primary","version":"0.1.5","tag":"v0.1.5","published_at":"2026-12-30T10:00:00Z","artifacts":{}}"#;
        let forged_primary_sig = base64::engine::general_purpose::STANDARD
            .encode(other_kp.sign(forged_primary_manifest.as_bytes()).as_ref());
        let (base_forged, server_forged) = spawn_multi_route_http_server(6, move |path, base| {
            if path == "/gh/latest" {
                (
                    "302 Found".to_owned(),
                    vec![(
                        "Location".to_owned(),
                        format!("{base}/hhanmj/EOStage/releases/tag/v0.1.5"),
                    )],
                    Vec::new(),
                )
            } else if path == "/gh/download/v0.1.5/release-manifest.v1.json" {
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "application/json".to_owned())],
                    forged_primary_manifest.as_bytes().to_vec(),
                )
            } else if path == "/gh/download/v0.1.5/release-manifest.v1.json.sig" {
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    format!("{forged_primary_sig}\n").into_bytes(),
                )
            } else if path == "/gh/download/v0.1.5/SHA256SUMS.txt" {
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    sums_body.clone().into_bytes(),
                )
            } else {
                ("404 Not Found".to_owned(), vec![], Vec::new())
            }
        });
        let eps_forged = ReleaseDiscoveryEndpoints {
            github_web_latest_url: format!("{base_forged}/gh/latest"),
            github_download_base_url: format!("{base_forged}/gh/download"),
            gitcode_api_latest_url: format!("{base_forged}/gc/latest"),
            gitcode_download_base_url: format!("{base_forged}/gc/download"),
            github_api_latest_url: format!("{base_forged}/gh/api"),
        };
        let (res_forged, rec_forged) = check_latest_release_multi_channel_with_keys(
            &app,
            "0.1.4",
            &eps_forged,
            Instant::now() + Duration::from_secs(10),
            true,
            false,
            &SystemProxyLookup::Fixed(None),
            None,
            crate::app_update_trust::TRUSTED_ED25519_KEYS,
        );
        assert!(rec_forged.is_none());
        assert_eq!(res_forged.status, "offline_error");
        assert!(
            res_forged.message_zh.contains("UPDATE_SIGNATURE_INVALID"),
            "expected UPDATE_SIGNATURE_INVALID, got: {}",
            res_forged.message_zh
        );
        let _ = std::net::TcpStream::connect(base_forged.trim_start_matches("http://"));
        let _ = server_forged.join();
    }

    #[test]
    fn proxy_mode_skips_local_dns_prescreening_and_supports_socks5_normalization() {
        assert_eq!(
            validate_proxy_url_scheme_and_host("socks5://127.0.0.1:1080").unwrap(),
            "socks5h://127.0.0.1:1080"
        );
        assert_eq!(
            validate_proxy_url_scheme_and_host("socks5://user:pass@127.0.0.1:1080").unwrap(),
            "socks5h://user:pass@127.0.0.1:1080"
        );
        assert!(validate_proxy_url_scheme_and_host("socks5://127.0.0.1")
            .unwrap_err()
            .contains(UPDATE_PROXY_INVALID_CODE));

        let win_both = "HKEY_CURRENT_USER\\...\n    ProxyEnable REG_DWORD 0x1\n    ProxyServer REG_SZ https=127.0.0.1:7890;socks=127.0.0.1:1080\n";
        assert_eq!(
            parse_windows_registry_proxy_output(win_both, "https", "github.com", 443).as_deref(),
            Some("http://127.0.0.1:7890")
        );
        let win_socks_fallback = "HKEY_CURRENT_USER\\...\n    ProxyEnable REG_DWORD 0x1\n    ProxyServer REG_SZ http=127.0.0.1:8080;socks=127.0.0.1:1080\n";
        assert_eq!(
            parse_windows_registry_proxy_output(win_socks_fallback, "https", "github.com", 443)
                .as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );
        // Invalid https= entries must fall through to valid socks= instead of returning garbage.
        let win_invalid_scheme_fallback = "HKEY_CURRENT_USER\\...\n    ProxyEnable REG_DWORD 0x1\n    ProxyServer REG_SZ https=ftp://127.0.0.1:21;socks=127.0.0.1:1080\n";
        assert_eq!(
            parse_windows_registry_proxy_output(
                win_invalid_scheme_fallback,
                "https",
                "github.com",
                443
            )
            .as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );
        let win_invalid_space_fallback = "HKEY_CURRENT_USER\\...\n    ProxyEnable REG_DWORD 0x1\n    ProxyServer REG_SZ https=http://bad host;socks=127.0.0.1:1080\n";
        assert_eq!(
            parse_windows_registry_proxy_output(
                win_invalid_space_fallback,
                "https",
                "github.com",
                443
            )
            .as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );
        let win_invalid_single = "HKEY_CURRENT_USER\\...\n    ProxyEnable REG_DWORD 0x1\n    ProxyServer REG_SZ bad host\n";
        assert_eq!(
            parse_windows_registry_proxy_output(win_invalid_single, "https", "github.com", 443),
            None
        );
        let win_invalid_socks_only = "HKEY_CURRENT_USER\\...\n    ProxyEnable REG_DWORD 0x1\n    ProxyServer REG_SZ https=127.0.0.1:0;socks=127.0.0.1\n";
        assert_eq!(
            parse_windows_registry_proxy_output(win_invalid_socks_only, "https", "github.com", 443),
            None
        );

        let mac_both = "<dictionary> {\n  HTTPSEnable : 1\n  HTTPSProxy : 127.0.0.1\n  HTTPSPort : 7890\n  SOCKSEnable : 1\n  SOCKSProxy : 127.0.0.1\n  SOCKSPort : 1080\n}";
        assert_eq!(
            parse_macos_scutil_proxy_output(mac_both, "https", "github.com", 443).as_deref(),
            Some("http://127.0.0.1:7890")
        );
        let mac_ipv6_socks =
            "<dictionary> {\n  SOCKSEnable : 1\n  SOCKSProxy : ::1\n  SOCKSPort : 1080\n}";
        assert_eq!(
            parse_macos_scutil_proxy_output(mac_ipv6_socks, "https", "github.com", 443).as_deref(),
            Some("socks5h://[::1]:1080")
        );
        let mac_ipv6_https =
            "<dictionary> {\n  HTTPSEnable : 1\n  HTTPSProxy : 2001:db8::1\n  HTTPSPort : 7890\n}";
        assert_eq!(
            parse_macos_scutil_proxy_output(mac_ipv6_https, "https", "github.com", 443).as_deref(),
            Some("http://[2001:db8::1]:7890")
        );
        // Malformed scutil host strings must be rejected and fall back cleanly.
        for bad_host in [
            "user:pass@127.0.0.1",
            "127.0.0.1/evil",
            "127.0.0.1?q=1",
            "127.0.0.1#frag",
            "bad host",
            "127.0.0.1\x07",
        ] {
            let mac_bad = format!(
                "<dictionary> {{\n  HTTPSEnable : 1\n  HTTPSProxy : {bad_host}\n  HTTPSPort : 7890\n  SOCKSEnable : 1\n  SOCKSProxy : ::1\n  SOCKSPort : 1080\n}}"
            );
            assert_eq!(
                parse_macos_scutil_proxy_output(&mac_bad, "https", "github.com", 443).as_deref(),
                Some("socks5h://[::1]:1080"),
                "bad host {bad_host:?} should be rejected and fall back to socks"
            );
        }

        let tmp = TestTempDir::new("upd-proxy-skip-dns");
        let app = test_application(tmp.path());
        let hop = ParsedValidatedUrl {
            canonical_url: "https://github.com/hhanmj/EOStage/releases/latest".to_owned(),
            scheme: "https".to_owned(),
            host: "github.com".to_owned(),
            port: 443,
            is_loopback: false,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let client = build_pinned_client_for_hop_with_resolver(
            &app,
            &hop,
            deadline,
            deadline,
            "UPDATE_CHECK_TIMEOUT",
            HopRouteMode::ForceSystemProxy,
            false,
            &SystemProxyLookup::Fixed(Some("socks5://127.0.0.1:1080".to_owned())),
        );
        assert!(
            client.is_ok(),
            "SOCKS5 proxy client should build without local DNS: {client:?}"
        );
    }

    #[test]
    fn windows_installer_spawn_retries_on_sharing_violation_and_access_denied() {
        let mut attempts = 0usize;
        let mut delays = Vec::new();
        let res = spawn_windows_detached_with_retry(
            |_| {
                attempts += 1;
                if attempts <= 3 {
                    Err(std::io::Error::from_raw_os_error(
                        WIN_ERROR_SHARING_VIOLATION,
                    ))
                } else {
                    Ok(())
                }
            },
            |d| delays.push(d.as_millis() as u64),
        );
        assert!(res.is_ok());
        assert_eq!(delays, vec![150, 300, 600]);

        let mut exhausted_delays = Vec::new();
        let err = spawn_windows_detached_with_retry(
            |_| {
                Err(std::io::Error::from_raw_os_error(
                    WIN_ERROR_SHARING_VIOLATION,
                ))
            },
            |d| exhausted_delays.push(d.as_millis() as u64),
        )
        .unwrap_err();
        assert_eq!(exhausted_delays, vec![150, 300, 600, 1000, 1500]);
        assert!(err.contains(UPDATE_INSTALLER_LOCKED_BY_AV_CODE));

        let mut denied_delays = Vec::new();
        let err_denied = spawn_windows_detached_with_retry(
            |_| Err(std::io::Error::from_raw_os_error(WIN_ERROR_ACCESS_DENIED)),
            |d| denied_delays.push(d.as_millis() as u64),
        )
        .unwrap_err();
        assert_eq!(denied_delays, vec![150, 300, 600, 1000, 1500]);
        assert!(err_denied.contains(UPDATE_INSTALLER_LOCKED_BY_AV_CODE));

        let mut no_delays = Vec::new();
        let err_other = spawn_windows_detached_with_retry(
            |_| Err(std::io::Error::from_raw_os_error(2)),
            |d| no_delays.push(d.as_millis() as u64),
        )
        .unwrap_err();
        assert!(no_delays.is_empty());
        assert!(!err_other.contains(UPDATE_INSTALLER_LOCKED_BY_AV_CODE));
    }

    #[test]
    fn structured_update_error_classifies_codes_and_sanitizes_paths_and_credentials() {
        let raw = "UPDATE_PROXY_UNREACHABLE: failed via socks5h://alice:s3cr3t@127.0.0.1:1080 while writing C:\\Users\\alice\\AppData\\Local\\EOStage\\updates\\setup.exe and /Users/alice/Library/Caches/eostage.dmg for github.com";
        let structured = classify_update_error_to_structured(raw, Some("manual"));
        assert_eq!(structured.code, UPDATE_PROXY_UNREACHABLE_CODE);
        assert_eq!(structured.stage, "connect");
        assert_eq!(structured.mirror.as_deref(), Some("github"));
        assert_eq!(structured.proxy_mode.as_deref(), Some("manual"));
        assert!(!structured.technical_detail.contains("alice:s3cr3t"));
        assert!(!structured.technical_detail.contains("s3cr3t"));
        assert!(!structured.technical_detail.contains("C:\\Users"));
        assert!(!structured.technical_detail.contains("/Users/alice"));
        assert!(structured
            .technical_detail
            .contains("socks5h://<redacted>@127.0.0.1:1080"));
        assert!(structured.technical_detail.contains("<local-path>"));

        let cases = [
            (
                "UPDATE_DNS_POISONED_OR_LOOPBACK: github.com -> 0.0.0.0",
                UPDATE_DNS_POISONED_OR_LOOPBACK_CODE,
                "connect",
            ),
            (
                "UPDATE_PROXY_INVALID: 不支持的代理协议: ftp",
                UPDATE_PROXY_INVALID_CODE,
                "connect",
            ),
            (
                "rustls TLS handshake failed",
                UPDATE_TLS_HANDSHAKE_FAILED_CODE,
                "connect",
            ),
            (
                "UPDATE_SHA256_MISMATCH: expected != actual",
                UPDATE_SHA256_MISMATCH_CODE,
                "verify",
            ),
            (
                "UPDATE_INSTALLER_LOCKED_BY_AV: os_error=Some(32)",
                UPDATE_INSTALLER_LOCKED_BY_AV_CODE,
                "install",
            ),
            (
                "写入临时安装包失败: No space left on device (os error 28)",
                UPDATE_DISK_SPACE_INSUFFICIENT_CODE,
                "download",
            ),
            // Explicit UPDATE_* / SSRF_* codes must take precedence over fuzzy tls/ssl substrings.
            (
                "UPDATE_SHA256_MISMATCH: checksum mismatch on https://example.com/ssl-bundle.exe",
                UPDATE_SHA256_MISMATCH_CODE,
                "verify",
            ),
            (
                "UPDATE_DOWNLOAD_HTTP_ERROR: HTTP 502 from tls-gateway",
                "UPDATE_DOWNLOAD_HTTP_ERROR",
                "download",
            ),
            (
                "UPDATE_DOWNLOAD_TIMEOUT: ssl mirror stalled",
                "UPDATE_DOWNLOAD_TIMEOUT",
                "download",
            ),
            (
                "UPDATE_INSTALLER_LOCKED_BY_AV: C:\\ssl\\setup.exe locked (os_error=Some(32))",
                UPDATE_INSTALLER_LOCKED_BY_AV_CODE,
                "install",
            ),
            (
                "UPDATE_DISK_SPACE_INSUFFICIENT: failed writing certificate store",
                UPDATE_DISK_SPACE_INSUFFICIENT_CODE,
                "download",
            ),
            (
                "SSRF_FORBIDDEN_RESOLVED_IP: blocked internal tls host 10.0.0.1",
                "SSRF_FORBIDDEN_RESOLVED_IP",
                "connect",
            ),
        ];
        for (msg, expected_code, expected_stage) in cases {
            let s = classify_update_error_to_structured(msg, Some("auto"));
            assert_eq!(s.code, expected_code, "for {msg}");
            assert_eq!(s.stage, expected_stage, "for {msg}");
        }

        // Paths with spaces (macOS Application Support, Windows multi-word user, Program Files (x86), quoted, UNC, extra Unix roots)
        let path_raw = concat!(
            "open /Users/alice/Library/Application Support/org.eostage.desktop/updates/EOStage.dmg ",
            "and C:\\Users\\alice Example\\AppData\\Local\\EOStage\\updates\\EOStage Setup.exe ",
            "and C:\\Program Files (x86)\\EOStage\\setup.exe ",
            "and \"C:\\Program Files (x86)\\EOStage\\quoted.exe\" ",
            "and file=\\\\fileserver\\Team Share\\EOStage\\setup.exe ",
            "and /root/.cache/eostage/a.dmg /etc/ssl/certs/ca.pem /usr/local/bin/eostage ",
            "for github.com"
        );
        let path_san = sanitize_update_technical_detail(path_raw);
        for leaked in [
            "alice",
            "Application Support",
            "alice Example",
            "Example",
            "Program Files",
            "x86",
            "Team Share",
            "fileserver",
            "/root/",
            "/etc/",
            "/usr/",
            "EOStage.dmg",
            "Setup.exe",
            "quoted.exe",
        ] {
            assert!(
                !path_san.contains(leaked),
                "path sanitizer leaked {leaked:?} in: {path_san}"
            );
        }
        assert!(path_san.contains("for github.com"), "got: {path_san}");

        // Schemeless proxy credentials (including IPv6), presigned CDN URL query params, bare sensitive kv, and auth tokens
        let secret_raw = concat!(
            "proxy=bob:s3cr3tP@ss@127.0.0.1:1080 ipv6=carol:pw@[::1]:1080 ",
            "url (https://objects.githubusercontent.com/dl/EOStage.exe?X-Amz-Signature=deadbeef&X-Amz-Credential=AKIASECRET&X-Amz-Security-Token=st0k&token=t123&sig=s456&signature=sig789) ",
            "bare token=baretok123&access_token=acctok&jwt=eyJ.abc.def&key=mykey123 ",
            "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload ",
            "Proxy-Authorization: Basic dXNlcjpwYXNz ",
            "ghp_1234567890abcdef glpat-secretTokenValue basic authentication failed"
        );
        let secret_san = sanitize_update_technical_detail(secret_raw);
        for leaked in [
            "bob:s3cr3tP@ss",
            "s3cr3tP@ss",
            "carol:pw",
            "deadbeef",
            "AKIASECRET",
            "st0k",
            "t123",
            "s456",
            "sig789",
            "baretok123",
            "acctok",
            "eyJ.abc.def",
            "mykey123",
            "eyJhbGciOiJIUzI1NiJ9.payload",
            "dXNlcjpwYXNz",
            "ghp_1234567890abcdef",
            "glpat-secretTokenValue",
        ] {
            assert!(
                !secret_san.contains(leaked),
                "secret sanitizer leaked {leaked:?} in: {secret_san}"
            );
        }
        assert!(
            secret_san.contains("<redacted>@127.0.0.1:1080"),
            "got: {secret_san}"
        );
        assert!(
            secret_san.contains("<redacted>@[::1]:1080"),
            "got: {secret_san}"
        );
        assert!(
            secret_san.contains("Bearer <redacted>"),
            "got: {secret_san}"
        );
        assert!(secret_san.contains("Basic <redacted>"), "got: {secret_san}");
        assert!(
            secret_san.contains("basic authentication failed"),
            "prose should not be over-redacted: {secret_san}"
        );
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn proxy_mode_hung_gitcode_headers_fail_fast_at_header_cap_and_failover_to_github() {
        let _unsigned_guard = AllowUnsignedLegacyInTestGuard::acquire();
        for (mode_label, proxy_mode) in [
            ("system-auto", insar_core::GlobalProxyMode::System),
            ("manual", insar_core::GlobalProxyMode::Manual),
        ] {
            let tmp = TestTempDir::new(&format!("upd-proxy-header-cap-{mode_label}"));
            let app = test_application(tmp.path());
            let (asset_name, payload) = build_valid_host_installer_bytes();
            let expected_sha = format!("{:x}", Sha256::digest(&payload));
            let sums_body = format!("{expected_sha}  {asset_name}\n");
            let gitcode_dl_suffix = format!("/gc/download/v0.2.0/{asset_name}");
            let github_dl_suffix = format!("/gh/download/v0.2.0/{asset_name}");

            // Local mock HTTP proxy/server: accepts TCP immediately (like a local Clash/Mihomo
            // proxy on 127.0.0.1:7897), serves metadata + GitHub asset normally, and blackholes
            // GitCode installer headers without closing TCP.
            let listener =
                TcpListener::bind("127.0.0.1:0").expect("bind proxy header-cap mock server");
            let port = listener.local_addr().expect("mock server addr").port();
            let base = format!("http{}127.0.0.1:{}", "://", port);
            let proxy_url = base.clone();
            let stop_server = Arc::new(AtomicBool::new(false));
            let stop_server_bg = Arc::clone(&stop_server);
            let gitcode_hits = Arc::new(AtomicUsize::new(0));
            let gitcode_hits_bg = Arc::clone(&gitcode_hits);
            let github_hits = Arc::new(AtomicUsize::new(0));
            let github_hits_bg = Arc::clone(&github_hits);
            let payload_srv = payload.clone();
            let sums_srv = sums_body.clone();
            let gc_dl_srv = gitcode_dl_suffix.clone();
            let gh_dl_srv = github_dl_suffix.clone();

            let server_handle = std::thread::spawn(move || {
                let mut hung_threads = Vec::new();
                while !stop_server_bg.load(Ordering::Acquire) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
                    if stop_server_bg.load(Ordering::Acquire) {
                        break;
                    }
                    let mut buf = [0u8; 4096];
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req_head = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req_head.lines().next().unwrap_or("").to_owned();

                    if first_line.contains(&gc_dl_srv) {
                        gitcode_hits_bg.fetch_add(1, Ordering::SeqCst);
                        let stop_hang = Arc::clone(&stop_server_bg);
                        hung_threads.push(std::thread::spawn(move || {
                            let _keep_open = stream;
                            let hang_until = Instant::now() + Duration::from_secs(10);
                            while Instant::now() < hang_until && !stop_hang.load(Ordering::Acquire)
                            {
                                std::thread::sleep(Duration::from_millis(25));
                            }
                        }));
                        continue;
                    }

                    let (status, extra_headers, body): (&str, Vec<String>, Vec<u8>) = if first_line
                        .contains("/gh/releases/latest")
                    {
                        (
                            "302 Found",
                            vec!["Location: /hhanmj/EOStage/releases/tag/v0.2.0".to_owned()],
                            Vec::new(),
                        )
                    } else if first_line.contains("/gc/api/latest") {
                        let json = r#"{"tag_name":"v0.2.0","body":"release notes","published_at":"2026-12-01T00:00:00Z"}"#;
                        (
                            "200 OK",
                            vec!["Content-Type: application/json".to_owned()],
                            json.as_bytes().to_vec(),
                        )
                    } else if first_line.contains("SHA256SUMS.txt") {
                        (
                            "200 OK",
                            vec!["Content-Type: text/plain".to_owned()],
                            sums_srv.as_bytes().to_vec(),
                        )
                    } else if first_line.contains(&gh_dl_srv) {
                        github_hits_bg.fetch_add(1, Ordering::SeqCst);
                        (
                            "200 OK",
                            vec!["Content-Type: application/octet-stream".to_owned()],
                            payload_srv.clone(),
                        )
                    } else {
                        ("404 Not Found", Vec::new(), Vec::new())
                    };

                    let mut resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
                        body.len()
                    );
                    for hdr in extra_headers {
                        resp.push_str(&hdr);
                        resp.push_str("\r\n");
                    }
                    resp.push_str("\r\n");
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
                for t in hung_threads {
                    let _ = t.join();
                }
            });

            struct MockServerGuard {
                stop: Arc<AtomicBool>,
                port: u16,
                handle: Option<std::thread::JoinHandle<()>>,
            }
            impl Drop for MockServerGuard {
                fn drop(&mut self) {
                    self.stop.store(true, Ordering::Release);
                    let _ = std::net::TcpStream::connect(format!("127.0.0.1:{}", self.port));
                    if let Some(handle) = self.handle.take() {
                        let _ = handle.join();
                    }
                }
            }
            let server_guard = MockServerGuard {
                stop: stop_server,
                port,
                handle: Some(server_handle),
            };

            let mut settings = app.0.get_network_settings().expect("get network settings");
            settings.global_mode = Some(proxy_mode);
            match proxy_mode {
                insar_core::GlobalProxyMode::Manual => {
                    settings.proxy_enabled = true;
                    settings.proxy_url = proxy_url.clone();
                }
                _ => {
                    settings.proxy_enabled = false;
                    settings.proxy_url.clear();
                }
            }
            app.0
                .save_network_settings(&settings)
                .expect("save proxy mode settings");

            let endpoints = ReleaseDiscoveryEndpoints {
                github_web_latest_url: format!("{base}/gh/releases/latest"),
                github_download_base_url: format!("{base}/gh/download"),
                gitcode_api_latest_url: format!("{base}/gc/api/latest"),
                gitcode_download_base_url: format!("{base}/gc/download"),
                github_api_latest_url: format!("{base}/gh/api/latest"),
            };
            let events: Arc<Mutex<Vec<AppUpdateDownloadProgress>>> =
                Arc::new(Mutex::new(Vec::new()));
            let events_cb = Arc::clone(&events);
            let in_flight = AtomicBool::new(false);
            let req = AppUpdateInstallRequest {
                version: "v0.2.0".to_owned(),
                attempt_id: Some(format!("attempt-proxy-cap-{mode_label}")),
                asset_name: Some(asset_name.to_owned()),
                expected_sha256: Some(expected_sha.clone()),
                launch_after_download: Some(false),
            };

            let start = Instant::now();
            let res = download_and_apply_app_update_with_source_controls_and_header_caps(
                &app,
                tmp.path(),
                "0.1.4",
                &req,
                MetadataDiscoverySource::MultiChannel(&endpoints),
                &in_flight,
                true,
                true,
                MAX_INSTALLER_BYTES,
                &SystemProxyLookup::Fixed(Some(proxy_url)),
                INSTALLER_STREAM_STALL_TIMEOUT,
                Duration::from_millis(900),
                Some(format!("attempt-proxy-cap-{mode_label}")),
                None,
                Some(Arc::new(move |ev| {
                    events_cb.lock().expect("lock events").push(ev);
                })),
            )
            .unwrap_or_else(|e| {
                panic!("mode {mode_label}: hung gitcode headers must fail over to github: {e}")
            });
            let elapsed = start.elapsed();

            drop(server_guard);

            assert_eq!(res.sha256, expected_sha);
            assert!(
                elapsed < Duration::from_secs(6),
                "mode {mode_label}: must time out at 900ms header cap instead of 99s mirror deadline, got {elapsed:?}"
            );
            assert_eq!(
                gitcode_hits.load(Ordering::SeqCst),
                1,
                "mode {mode_label}: gitcode primary mirror should be attempted once"
            );
            assert_eq!(
                github_hits.load(Ordering::SeqCst),
                1,
                "mode {mode_label}: github secondary mirror should serve installer after failover"
            );

            let recorded = events.lock().expect("lock events");
            let switch_ev = recorded
                .iter()
                .find(|ev| ev.switching_from.as_deref() == Some("gitcode"))
                .unwrap_or_else(|| {
                    panic!("mode {mode_label}: expected connecting mirror-switch event to github")
                });
            assert_eq!(switch_ev.phase, "connecting");
            assert_eq!(switch_ev.mirror.as_deref(), Some("github"));
            assert_eq!(switch_ev.switch_reason.as_deref(), Some("timeout"));
        }
    }

    #[test]
    fn channel2_accepts_release_page_update_on_linux_without_verified_installer_record() {
        let make_res =
            |status: &str, has_update: bool, install_strategy: &str| AppUpdateCheckResult {
                current_version: "0.2.0".to_owned(),
                latest_version: Some("v0.2.1".to_owned()),
                has_update,
                release_url: Some(
                    "https://gitcode.com/hhanmj/EOStage/releases/tag/v0.2.1".to_owned(),
                ),
                github_release_url: None,
                gitcode_release_url: Some(
                    "https://gitcode.com/hhanmj/EOStage/releases/tag/v0.2.1".to_owned(),
                ),
                release_notes: None,
                published_at: None,
                installer_asset_name: None,
                installer_download_url: None,
                github_download_url: None,
                gitcode_download_url: None,
                installer_sha256: None,
                installer_size_bytes: None,
                install_strategy: install_strategy.to_owned(),
                checked_at: "2026-12-30T00:00:00Z".to_owned(),
                status: status.to_owned(),
                message_zh: String::new(),
            };

        let linux_update = make_res("update_available", true, "open_release_page");
        assert!(
            should_accept_channel2_update_result(&linux_update, false, "linux", "x86_64"),
            "Linux release-page-only host must accept Channel 2 signed update_available with rec=None"
        );
        // Platforms with official in-app installers still require rec=Some to return early.
        assert!(
            !should_accept_channel2_update_result(&linux_update, false, "windows", "x86_64"),
            "Windows x86_64 without verified record must fall through to Channel 3"
        );
        assert!(
            !should_accept_channel2_update_result(&linux_update, false, "macos", "aarch64"),
            "macOS aarch64 without verified record must fall through to Channel 3"
        );
        assert!(should_accept_channel2_update_result(
            &linux_update,
            true,
            "windows",
            "x86_64"
        ));

        let offline = make_res("offline_error", false, "open_release_page");
        assert!(!should_accept_channel2_update_result(
            &offline, false, "linux", "x86_64"
        ));

        assert_eq!(
            update_available_message_zh("v0.2.1", "0.2.0", "open_release_page"),
            "发现新版本 v0.2.1（当前 0.2.0），请前往发布页下载更新包。"
        );
        assert_eq!(
            update_available_message_zh("v0.2.1", "0.2.0", "windows_installer"),
            "发现新版本 v0.2.1（当前 0.2.0），可下载安装。"
        );
    }
}
