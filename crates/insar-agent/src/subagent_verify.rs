//! Isolated Dual-Core Scientific Subagent Primitives (`Scout` & `Verifier`).
//!
//! Provides host-enforced isolation contracts for read-only exploratory scouts
//! and blind-context scientific verifiers:
//! - Hard depth=1 nesting cap and concurrency cap (zero nested subagent spawning).
//! - Context isolation (`ScoutBrief` with at most one optional skill; blind
//!   `VerifierBrief` with zero parent reasoning or conclusion drafts).
//! - Strict per-role tool allowlist with final-step tool stripping, web-taint
//!   compute gating, typed readonly `geo_compute` validation, sensitive dotfile
//!   blocking, and parent permission subset intersection (anti-escalation).
//! - Hierarchical pure-Rust parent->child cancellation (`SubagentCancelToken`)
//!   with iterative worklist propagation and poison-resilient locks.
//! - Adaptive wave-hold batching (`WaveHoldPolicy` + `SubagentWaveBatcher`).
//! - Standardized `SubagentReport` with 2,000-char UTF-8 truncation, quarantine
//!   of malformed model-emitted handles without dropping taint/usage, monotonic
//!   upward `web_tainted` propagation, and symlink-safe JSONL transcript storage.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::geo_compute::{
    validate_geo_compute_input, GeoComputeInput, DEFAULT_GEO_COMPUTE_TIMEOUT_SEC,
};
use crate::history;
use crate::outbound;
use crate::run::{self, RunError};
use crate::web::{parse_and_validate_http_url, SsrfPolicy};

/// Hard maximum nesting depth for subagent spawning (parent depth 0 -> child depth 1).
pub const HARD_MAX_SUBAGENT_DEPTH: u8 = 1;
/// Hard maximum concurrent subagents per fan-out wave.
pub const HARD_MAX_SUBAGENT_CONCURRENCY: usize = 4;
/// Maximum UTF-8 character count preserved in a `SubagentReport::summary`.
pub const MAX_SUBAGENT_SUMMARY_CHARS: usize = 2_000;
/// Maximum UTF-8 character count preserved in a `MergedWaveReport::compact_summary`.
pub const MAX_MERGED_WAVE_SUMMARY_CHARS: usize = 4_000;
/// Minimum byte limit accepted by bounded transcript reads so every valid
/// UTF-8 scalar value (1..=4 bytes) fits in a single page without stalling.
pub const MIN_TRANSCRIPT_READ_BYTES: usize = 4;
/// Maximum bytes read back from a stored subagent JSONL transcript in one call.
pub const MAX_TRANSCRIPT_READ_BYTES: usize = 65_536;
/// Maximum findings retained in a single `SubagentReport`.
pub const MAX_FINDINGS_COUNT: usize = 64;

const MAX_SUBAGENT_ID_LEN: usize = 128;
const MAX_SKILL_NAME_LEN: usize = 64;
const MAX_BRIEF_OBJECTIVE_CHARS: usize = 1_500;
const MAX_VERIFIER_EXCERPT_CHARS: usize = 4_000;
const MAX_BLIND_PROMPT_CHARS: usize = 12_000;
const MAX_CRITERION_CHARS: usize = 512;
const MAX_CRITERIA_COUNT: usize = 32;
const MAX_HANDLE_URI_LEN: usize = 512;
const MAX_HANDLE_URIS_COUNT: usize = 64;
const MAX_FINDING_MESSAGE_CHARS: usize = 512;
const MAX_FINDING_CODE_CHARS: usize = 64;
const MIN_PRESCRUB_RAW_CHARS: usize = 16_384;

static TRANSCRIPT_WRITE_LOCK: Mutex<()> = Mutex::new(());
static TRANSCRIPT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Errors raised by subagent isolation, validation, batching, and transcript APIs.
#[derive(Debug, Error)]
pub enum SubagentError {
    #[error(
        "nested subagent spawning denied: current depth {current_depth} >= max depth {max_depth}"
    )]
    NestingDepthExceeded { current_depth: u8, max_depth: u8 },
    #[error("subagent concurrency limit exceeded: active {active} >= max {max_concurrency}")]
    ConcurrencyLimitExceeded {
        active: usize,
        max_concurrency: usize,
    },
    #[error("invalid subagent identifier: {0}")]
    InvalidSubagentId(String),
    #[error("invalid skill identifier: {0}")]
    InvalidSkillName(String),
    #[error("invalid brief field `{field}`: {reason}")]
    InvalidBrief {
        field: &'static str,
        reason: &'static str,
    },
    #[error("invalid evidence handle URI `{uri}`: {reason}")]
    InvalidEvidenceHandle { uri: String, reason: &'static str },
    #[error("unsafe payload rejected by outbound sanitizer")]
    UnsafePayload,
    #[error("transcript path escapes workspace boundary or traverses a symlink")]
    UnsafeTranscriptPath,
    #[error("invalid transcript read limit {max_bytes}: minimum is {min_bytes} bytes")]
    InvalidReadLimit { max_bytes: usize, min_bytes: usize },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl From<RunError> for SubagentError {
    fn from(err: RunError) -> Self {
        match err {
            RunError::Io(io) => Self::Io(io),
            RunError::Json(json) => Self::Json(json),
            RunError::Unsafe | RunError::Integrity | RunError::Store(_) => Self::UnsafePayload,
        }
    }
}

/// Role of an isolated scientific subagent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentRole {
    /// Read-only exploratory subagent for catalog/workspace discovery.
    Scout,
    /// Blind-context scientific audit subagent for independent verification.
    Verifier,
}

impl SubagentRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scout => "scout",
            Self::Verifier => "verifier",
        }
    }

    pub fn default_budget(self) -> SubagentBudget {
        SubagentBudget::for_role(self)
    }
}

/// Terminal execution status of a subagent run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentStatus {
    Completed,
    TimedOut,
    BudgetExhausted,
    Cancelled,
    Failed,
}

/// Independent audit verdict emitted by a `Verifier` subagent (`Scout` is always `NotApplicable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationVerdict {
    Pass,
    Warn,
    Fail,
    NotApplicable,
}

impl VerificationVerdict {
    fn severity_rank(self) -> u8 {
        match self {
            Self::NotApplicable => 0,
            Self::Pass => 1,
            Self::Warn => 2,
            Self::Fail => 3,
        }
    }

    /// Combines two verdicts keeping the stricter audit outcome (`Fail > Warn > Pass > NotApplicable`).
    pub fn combine(self, other: Self) -> Self {
        if other.severity_rank() > self.severity_rank() {
            other
        } else {
            self
        }
    }
}

/// Deterministic resource and isolation budget for a single subagent run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentBudget {
    pub max_steps: u32,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    pub wall_timeout_ms: u64,
    pub max_depth: u8,
    pub max_concurrency: usize,
}

impl SubagentBudget {
    pub fn for_role(role: SubagentRole) -> Self {
        match role {
            SubagentRole::Scout => Self::scout_default(),
            SubagentRole::Verifier => Self::verifier_default(),
        }
    }

    pub fn scout_default() -> Self {
        Self {
            max_steps: 8,
            max_input_tokens: 32_000,
            max_output_tokens: 4_096,
            wall_timeout_ms: 90_000,
            max_depth: HARD_MAX_SUBAGENT_DEPTH,
            max_concurrency: HARD_MAX_SUBAGENT_CONCURRENCY,
        }
    }

    pub fn verifier_default() -> Self {
        Self {
            max_steps: 6,
            max_input_tokens: 48_000,
            max_output_tokens: 4_096,
            wall_timeout_ms: 120_000,
            max_depth: HARD_MAX_SUBAGENT_DEPTH,
            max_concurrency: HARD_MAX_SUBAGENT_CONCURRENCY,
        }
    }
}

/// Enforces the hard nesting cap: rejects any attempt where `current_depth >= effective_max`
/// (with `effective_max` clamped to `HARD_MAX_SUBAGENT_DEPTH = 1` so nested subagents are
/// structurally impossible).
pub fn validate_spawn_depth(current_depth: u8, max_depth: u8) -> Result<(), SubagentError> {
    let effective_max = max_depth.min(HARD_MAX_SUBAGENT_DEPTH);
    if current_depth >= effective_max {
        return Err(SubagentError::NestingDepthExceeded {
            current_depth,
            max_depth: effective_max,
        });
    }
    Ok(())
}

/// Enforces the fan-out concurrency cap (clamped to `HARD_MAX_SUBAGENT_CONCURRENCY = 4`).
pub fn validate_concurrency(active: usize, max_concurrency: usize) -> Result<(), SubagentError> {
    let effective_max = max_concurrency.min(HARD_MAX_SUBAGENT_CONCURRENCY);
    if active >= effective_max {
        return Err(SubagentError::ConcurrencyLimitExceeded {
            active,
            max_concurrency: effective_max,
        });
    }
    Ok(())
}

/// Truncates `text` to at most `max_chars` Unicode scalar values without splitting
/// multi-byte UTF-8 characters.
pub fn truncate_chars_utf8(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => text[..byte_idx].to_owned(),
        None => text.to_owned(),
    }
}

/// Bounds a raw string slice on a valid UTF-8 char boundary BEFORE running
/// outbound redaction so pathological multi-megabyte inputs cannot stall scrubbing.
fn prebound_raw_slice(raw: &str, max_chars: usize) -> &str {
    let cap = max_chars.saturating_mul(4).max(MIN_PRESCRUB_RAW_CHARS);
    match raw.char_indices().nth(cap) {
        Some((byte_idx, _)) => &raw[..byte_idx],
        None => raw,
    }
}

fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let bounded = prebound_raw_slice(raw, max_chars);
    let flat: String = bounded
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    let scrubbed = history::outbound_text(&collapsed);
    let resanitized: String = scrubbed
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let final_line = resanitized.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars_utf8(&final_line, max_chars)
}

/// Returns `true` if `segment` matches a Windows reserved DOS device stem
/// (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`) case-insensitively
/// before its first `.`, or ends with `.` or ASCII whitespace.
fn is_windows_reserved_or_trailing_dot(segment: &str) -> bool {
    if segment.is_empty() || segment.ends_with('.') || segment.ends_with(' ') {
        return true;
    }
    let stem = segment
        .split('.')
        .next()
        .unwrap_or(segment)
        .trim_end_matches(['.', ' '])
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validates a safe single-skill identifier (`[A-Za-z0-9._-]`, non-empty, no traversal,
/// no trailing dot, no Windows DOS device stems).
pub fn validate_skill_name(raw: &str) -> Result<String, SubagentError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_SKILL_NAME_LEN
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || is_windows_reserved_or_trailing_dot(trimmed)
        || !trimmed
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(SubagentError::InvalidSkillName(trimmed.to_owned()));
    }
    Ok(trimmed.to_owned())
}

/// Validates a subagent identifier (`[A-Za-z0-9._-]`, non-empty, no path traversal,
/// no trailing dot, no Windows DOS device stems).
pub fn validate_subagent_id(raw: &str) -> Result<String, SubagentError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_SUBAGENT_ID_LEN
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || is_windows_reserved_or_trailing_dot(trimmed)
        || !trimmed
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(SubagentError::InvalidSubagentId(trimmed.to_owned()));
    }
    Ok(trimmed.to_owned())
}

fn has_encoded_danger(input: &str) -> bool {
    let lower = input.to_ascii_lowercase();
    [
        "%2e", "%2f", "%5c", "%00", "%40", "%3f", "%23", "%3a", "%0a", "%0d", "%25",
    ]
    .iter()
    .any(|pat| lower.contains(pat))
}

fn has_windows_drive_prefix(input: &str) -> bool {
    let bytes = input.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// Returns `true` if `segment` targets `.eostage` (including Win32 trailing-dot/space
/// or 8.3 short-name variants) or sensitive VCS/SSH/cloud/env/credential dotfiles.
fn is_sensitive_dotfile_segment(segment: &str) -> bool {
    let norm = segment.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    if norm.is_empty() {
        return false;
    }
    if norm == ".eostage"
        || norm.starts_with("eostag~")
        || norm.starts_with(".eostag~")
        || matches!(
            norm.as_str(),
            ".git"
                | ".ssh"
                | ".aws"
                | ".gnupg"
                | ".netrc"
                | ".env"
                | ".npmrc"
                | ".pypirc"
                | ".docker"
                | ".kube"
                | ".pgpass"
                | ".bash_history"
                | ".zsh_history"
        )
    {
        return true;
    }
    norm.starts_with(".env.") || norm.ends_with(".env")
}

/// Returns `true` if `segment` matches a host OS root directory name that must
/// never appear in `local://` or workspace-relative handles.
fn is_forbidden_os_root_segment(segment: &str) -> bool {
    let norm = segment.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    matches!(
        norm.as_str(),
        "users" | "home" | "var" | "private" | "etc" | "volumes" | "windows" | "programdata"
    )
}

/// Pure, non-recursive check for bare secret token prefixes/shapes inside handle URIs.
///
/// Kept free of calls to `outbound::redact_words` or `run::safe_value` so it can be
/// invoked safely from `is_safe_artifact_handle_token` inside both `outbound` and `run`.
fn contains_secret_token_shape(input: &str) -> bool {
    const PREFIXES: [&str; 14] = [
        "sk-",
        "sk_",
        "tok_",
        "ghp_",
        "gho_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "AIza",
        "ya29.",
        "glpat-",
        "npm_",
        "pypi-",
        "AKIA",
    ];
    for seg in input.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.')) {
        if seg.is_empty() {
            continue;
        }
        if seg.starts_with("eyJ") && seg.len() >= 10 {
            return true;
        }
        if let Some(rest) = seg.strip_prefix("AKIA") {
            if rest.len() >= 16
                && rest[..16]
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            {
                return true;
            }
        }
        for prefix in PREFIXES {
            if prefix == "AKIA" {
                continue;
            }
            if let Some(rest) = seg.strip_prefix(prefix) {
                if rest.len() >= 8
                    && (rest.bytes().any(|b| b.is_ascii_digit())
                        || (rest.bytes().any(|b| b.is_ascii_uppercase())
                            && rest.bytes().any(|b| b.is_ascii_lowercase())))
                {
                    return true;
                }
            }
        }
    }
    false
}

fn is_valid_sha256_lower_hex(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_canonical_scheme_body(scheme_lower: &str, rest: &str) -> bool {
    if rest.is_empty() || rest.starts_with('/') || rest.contains(['%', '\\', '?', '#', '@', ':']) {
        return false;
    }
    if scheme_lower == "agent" {
        if rest.contains('/') {
            return false;
        }
        let Some(stem) = rest.strip_suffix(".jsonl") else {
            return false;
        };
        return validate_subagent_id(stem).is_ok();
    }
    if scheme_lower == "slurm" {
        let Some((cluster, path_rest)) = rest.split_once('/') else {
            return false;
        };
        let cluster_lower = cluster.to_ascii_lowercase();
        if cluster.is_empty()
            || cluster.len() > 64
            || cluster.starts_with('-')
            || cluster_lower == "localhost"
            || cluster_lower.ends_with(".localhost")
            || !cluster
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return false;
        }
        if path_rest.is_empty() {
            return false;
        }
        let mut seg_count = 0usize;
        for seg in path_rest.split('/') {
            seg_count += 1;
            if seg.is_empty()
                || seg == "."
                || seg == ".."
                || seg.starts_with('-')
                || is_windows_reserved_or_trailing_dot(seg)
                || is_sensitive_dotfile_segment(seg)
                || !seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            {
                return false;
            }
        }
        return seg_count > 0 && !contains_secret_token_shape(rest);
    }
    let mut seg_count = 0usize;
    for seg in rest.split('/') {
        seg_count += 1;
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || is_windows_reserved_or_trailing_dot(seg)
            || is_sensitive_dotfile_segment(seg)
        {
            return false;
        }
        if scheme_lower == "local" && is_forbidden_os_root_segment(seg) {
            return false;
        }
    }
    if scheme_lower == "local" {
        let is_spilled_log =
            crate::artifact_spill::ParsedHandleUri::parse(&format!("local://{rest}")).is_ok();
        let is_zone_w_rel = rest.starts_with("scratch/") || rest.starts_with("scripts/");
        if !is_spilled_log && !is_zone_w_rel {
            return false;
        }
    }
    seg_count > 0 && !contains_secret_token_shape(rest)
}

/// Strictly validates whether `token` is a canonical, safe artifact or subagent
/// handle token permitted to pass through `run::safe_value` and `outbound` without
/// being rejected as a host path or redacted as a bare 32+ hex secret.
///
/// Accepts ONLY:
/// - `blob:sha256:<64-lowercase-hex>`
/// - `agent://<valid_subagent_id>.jsonl`
/// - `stac://<segments>`, `local://<segments>`, `s3://<segments>`, `gee://<segments>`, `slurm://<cluster>/<path>`
///
/// Rejects `file://`, drive letters (`C:/`), traversal (`..`), percent-encoding (`%`),
/// query/fragment/userinfo (`?`, `#`, `@`), extra `:`, host-path roots on `local://`,
/// `.eostage`/sensitive dotfiles, Windows DOS device stems, and bare secret shapes.
pub fn is_safe_artifact_handle_token(token: &str) -> bool {
    if token.is_empty()
        || token.len() > MAX_HANDLE_URI_LEN
        || token.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    if let Some(digest) = token.strip_prefix("blob:sha256:") {
        return is_valid_sha256_lower_hex(digest);
    }
    let Some((scheme, rest)) = token.split_once("://") else {
        return false;
    };
    let scheme_lower = scheme.to_ascii_lowercase();
    if !matches!(
        scheme_lower.as_str(),
        "stac" | "local" | "agent" | "s3" | "gee" | "slurm"
    ) {
        return false;
    }
    validate_canonical_scheme_body(&scheme_lower, rest)
}

fn is_handle_delimiter(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\''
                | '`'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | ','
                | ';'
                | '|'
                | '【'
                | '】'
                | '（'
                | '）'
                | '《'
                | '》'
                | '。'
                | '，'
                | '；'
        )
}

fn flush_handle_token(slice: &str, out: &mut String) {
    let core = slice.trim_end_matches(['.', ':', '!']);
    let trailing_punct = &slice[core.len()..];
    if is_safe_artifact_handle_token(core) {
        out.push_str("[artifact-handle]");
        out.push_str(trailing_punct);
    } else {
        out.push_str(slice);
    }
}

/// Replaces strictly validated canonical artifact/subagent handle tokens in `text`
/// with `[artifact-handle]` so `run::safe_value` does not misclassify them on `:/`
/// while continuing to block `file://`, `C:/`, and malformed `local://../...`.
///
/// Recognizes single-backslash JSON escape sequences (`\"`, `\n`, `\r`, `\t`, `\/` —
/// never `\\` double-backslash, so raw/JSON Windows backslash paths such as
/// `local://scratch\\..\\x` stay unstripped and blocked) as token terminators, and
/// preserves trailing sentence punctuation (`.`, `:`, `!`).
pub(crate) fn strip_safe_artifact_handle_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut token_start: Option<usize> = None;
    let bytes = text.as_bytes();
    let mut idx = 0usize;

    while idx < text.len() {
        if bytes[idx] == b'\\' {
            if let Some(&next) = bytes.get(idx + 1) {
                if next == b'\\' {
                    if token_start.is_none() {
                        token_start = Some(idx);
                    }
                    idx += 2;
                    continue;
                }
                if matches!(next, b'"' | b'n' | b'r' | b't' | b'/') {
                    if let Some(start) = token_start.take() {
                        flush_handle_token(&text[start..idx], &mut out);
                    }
                    out.push_str(&text[idx..idx + 2]);
                    idx += 2;
                    continue;
                }
            }
            if token_start.is_none() {
                token_start = Some(idx);
            }
            idx += 1;
            continue;
        }

        let Some(ch) = text[idx..].chars().next() else {
            break;
        };
        let ch_len = ch.len_utf8();
        if is_handle_delimiter(ch) {
            if let Some(start) = token_start.take() {
                flush_handle_token(&text[start..idx], &mut out);
            }
            out.push(ch);
        } else if token_start.is_none() {
            token_start = Some(idx);
        }
        idx += ch_len;
    }

    if let Some(start) = token_start {
        flush_handle_token(&text[start..], &mut out);
    }

    out
}

/// Validates an evidence handle URI or workspace-relative path for `VerifierBrief`
/// and `SubagentReport`.
///
/// Accepts:
/// - `stac://...`, `local://...`, `agent://<valid_id>.jsonl`, `s3://...`, `gee://...`
/// - `https://...` validated through `web::parse_and_validate_http_url(..., SsrfPolicy::default())`
///   with query, fragment, and userinfo forbidden
/// - `blob:sha256:<64-lowercase-hex>`
/// - clean workspace-relative paths without leading `/`, drive letters, `%`, `..`,
///   sensitive dotfiles, OS root segments, or Windows DOS device stems
///
/// Rejects raw host paths, path traversal, percent-encoding on non-HTTPS handles,
/// control characters, SSRF targets, and bare secret token shapes.
pub fn validate_evidence_handle_uri(raw: &str) -> Result<String, SubagentError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: raw.to_owned(),
            reason: "handle URI is empty",
        });
    }
    if trimmed.len() > MAX_HANDLE_URI_LEN {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: truncate_chars_utf8(trimmed, 64),
            reason: "handle URI exceeds maximum length",
        });
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: truncate_chars_utf8(trimmed, 64),
            reason: "handle URI contains control or whitespace characters",
        });
    }
    if has_encoded_danger(trimmed) {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: trimmed.to_owned(),
            reason: "handle URI contains forbidden percent-encoded characters",
        });
    }
    if trimmed.contains('\\') || has_windows_drive_prefix(trimmed) {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: trimmed.to_owned(),
            reason: "raw Windows host paths are forbidden",
        });
    }
    if trimmed.starts_with('/') || trimmed.starts_with('~') {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: trimmed.to_owned(),
            reason: "raw POSIX host or home paths are forbidden",
        });
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("file://") {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: trimmed.to_owned(),
            reason: "file:// host URIs are forbidden in isolated subagent briefs",
        });
    }
    if contains_secret_token_shape(trimmed) {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: truncate_chars_utf8(trimmed, 64),
            reason: "handle URI contains secret-shaped token",
        });
    }

    if let Some(digest) = trimmed.strip_prefix("blob:sha256:") {
        if !is_valid_sha256_lower_hex(digest) {
            return Err(SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "blob:sha256 handle must contain an exact 64-char lowercase hex digest",
            });
        }
        return Ok(trimmed.to_owned());
    }

    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let scheme_lower = scheme.to_ascii_lowercase();
        if scheme_lower == "https" {
            if rest.is_empty() || rest.starts_with('/') || rest.contains(['?', '#', '@']) {
                return Err(SubagentError::InvalidEvidenceHandle {
                    uri: trimmed.to_owned(),
                    reason:
                        "https handle must not contain query, fragment, userinfo, or empty body",
                });
            }
            if rest.split('/').any(|seg| seg == "." || seg == "..") {
                return Err(SubagentError::InvalidEvidenceHandle {
                    uri: trimmed.to_owned(),
                    reason: "https handle contains dot traversal segment",
                });
            }
            parse_and_validate_http_url(trimmed, SsrfPolicy::default()).map_err(|_| {
                SubagentError::InvalidEvidenceHandle {
                    uri: trimmed.to_owned(),
                    reason: "https handle failed SSRF URL validation",
                }
            })?;
            run::safe_value(&Value::String(trimmed.to_owned())).map_err(|_| {
                SubagentError::InvalidEvidenceHandle {
                    uri: trimmed.to_owned(),
                    reason: "https handle rejected by outbound safety validator",
                }
            })?;
            if outbound::redact_words(trimmed) != trimmed {
                return Err(SubagentError::InvalidEvidenceHandle {
                    uri: truncate_chars_utf8(trimmed, 64),
                    reason: "https handle triggered outbound secret redaction",
                });
            }
            return Ok(trimmed.to_owned());
        }

        if !matches!(
            scheme_lower.as_str(),
            "stac" | "local" | "agent" | "s3" | "gee" | "slurm"
        ) {
            return Err(SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "unsupported handle URI scheme",
            });
        }
        if trimmed.contains('%') {
            return Err(SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "percent-encoding is forbidden in canonical handle URIs",
            });
        }
        if !validate_canonical_scheme_body(&scheme_lower, rest) {
            return Err(SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "handle URI contains invalid, traversal, sensitive, or OS-root segment",
            });
        }
        run::safe_value(&Value::String(trimmed.to_owned())).map_err(|_| {
            SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "handle URI rejected by outbound safety validator",
            }
        })?;
        if outbound::redact_words(trimmed) != trimmed {
            return Err(SubagentError::InvalidEvidenceHandle {
                uri: truncate_chars_utf8(trimmed, 64),
                reason: "handle URI triggered outbound secret redaction",
            });
        }
        return Ok(trimmed.to_owned());
    }

    // Workspace-relative path: forbid ':', '%', '?', '#', '@', traversal, sensitive dotfiles,
    // OS root segments, and Windows DOS device stems.
    if trimmed.contains([':', '%', '?', '#', '@']) {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: trimmed.to_owned(),
            reason: "unknown URI scheme or forbidden delimiter in relative handle",
        });
    }
    for seg in trimmed.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || is_windows_reserved_or_trailing_dot(seg)
            || is_sensitive_dotfile_segment(seg)
            || is_forbidden_os_root_segment(seg)
        {
            return Err(SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "relative handle contains traversal, sensitive, or OS-root segment",
            });
        }
    }
    run::safe_value(&Value::String(trimmed.to_owned())).map_err(|_| {
        SubagentError::InvalidEvidenceHandle {
            uri: trimmed.to_owned(),
            reason: "relative handle rejected by outbound safety validator",
        }
    })?;
    if outbound::redact_words(trimmed) != trimmed {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: truncate_chars_utf8(trimmed, 64),
            reason: "relative handle triggered outbound secret redaction",
        });
    }
    Ok(trimmed.to_owned())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawScoutBrief {
    objective: String,
    #[serde(default)]
    aoi_bbox_wgs84: Option<[f64; 4]>,
    #[serde(default)]
    time_range: Option<(String, String)>,
    #[serde(default)]
    target_sensors: Vec<String>,
    #[serde(default)]
    optional_skill: Option<String>,
}

/// Scoped, zero-parent-history brief for a read-only `Scout` subagent.
///
/// Enforces anti-fanout-tax isolation: carries at most ONE explicitly named
/// optional skill and zero parent conversation history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawScoutBrief")]
pub struct ScoutBrief {
    pub objective: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aoi_bbox_wgs84: Option<[f64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_range: Option<(String, String)>,
    #[serde(default)]
    pub target_sensors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optional_skill: Option<String>,
}

impl TryFrom<RawScoutBrief> for ScoutBrief {
    type Error = SubagentError;

    fn try_from(raw: RawScoutBrief) -> Result<Self, Self::Error> {
        Self::new(
            raw.objective,
            raw.aoi_bbox_wgs84,
            raw.time_range,
            raw.target_sensors,
            raw.optional_skill,
        )
    }
}

impl ScoutBrief {
    /// Builds and sanitizes a `ScoutBrief` with outbound scrubbing and strict
    /// validation of AOI coordinates and the single optional skill identifier.
    pub fn new(
        objective: impl AsRef<str>,
        aoi_bbox_wgs84: Option<[f64; 4]>,
        time_range: Option<(String, String)>,
        target_sensors: Vec<String>,
        optional_skill: Option<String>,
    ) -> Result<Self, SubagentError> {
        let scrubbed_objective =
            sanitize_single_line(objective.as_ref(), MAX_BRIEF_OBJECTIVE_CHARS);
        if scrubbed_objective.is_empty() {
            return Err(SubagentError::InvalidBrief {
                field: "objective",
                reason: "objective must be non-empty after sanitization",
            });
        }
        if let Some(bbox) = aoi_bbox_wgs84 {
            if !bbox.iter().all(|v| v.is_finite())
                || bbox[0] < -180.0
                || bbox[2] > 180.0
                || bbox[1] < -90.0
                || bbox[3] > 90.0
                || bbox[0] > bbox[2]
                || bbox[1] > bbox[3]
            {
                return Err(SubagentError::InvalidBrief {
                    field: "aoi_bbox_wgs84",
                    reason: "bbox must be finite WGS84 [west, south, east, north]",
                });
            }
        }
        let clean_time_range = time_range.and_then(|(start, end)| {
            let s = sanitize_single_line(&start, 64);
            let e = sanitize_single_line(&end, 64);
            if s.is_empty() && e.is_empty() {
                None
            } else {
                Some((s, e))
            }
        });
        let clean_sensors: Vec<String> = target_sensors
            .into_iter()
            .map(|s| sanitize_single_line(&s, 64))
            .filter(|s| !s.is_empty())
            .take(16)
            .collect();
        let clean_skill = match optional_skill {
            Some(skill) => Some(validate_skill_name(&skill)?),
            None => None,
        };
        Ok(Self {
            objective: scrubbed_objective,
            aoi_bbox_wgs84,
            time_range: clean_time_range,
            target_sensors: clean_sensors,
            optional_skill: clean_skill,
        })
    }

    /// Renders a compact, deterministic prompt for the `Scout` subagent.
    pub fn build_prompt(&self) -> String {
        let mut lines = vec![
            "## Isolated Scout Brief (Read-Only)".to_owned(),
            "You are a read-only scientific discovery scout. Inspect only the scoped target, never attempt writes or transfers, and return a concise structured summary.".to_owned(),
            format!(
                "- objective: {}",
                sanitize_single_line(&self.objective, MAX_BRIEF_OBJECTIVE_CHARS)
            ),
        ];
        if let Some(bbox) = self.aoi_bbox_wgs84 {
            if bbox.iter().all(|v| v.is_finite()) {
                lines.push(format!(
                    "- aoi_bbox_wgs84: [{:.6}, {:.6}, {:.6}, {:.6}]",
                    bbox[0], bbox[1], bbox[2], bbox[3]
                ));
            }
        }
        if let Some((ref start, ref end)) = self.time_range {
            lines.push(format!(
                "- time_range: {}..{}",
                sanitize_single_line(start, 64),
                sanitize_single_line(end, 64)
            ));
        }
        if !self.target_sensors.is_empty() {
            let sensors: Vec<String> = self
                .target_sensors
                .iter()
                .map(|s| sanitize_single_line(s, 64))
                .filter(|s| !s.is_empty())
                .take(16)
                .collect();
            if !sensors.is_empty() {
                lines.push(format!("- target_sensors: {}", sensors.join(", ")));
            }
        }
        if let Some(ref skill) = self.optional_skill {
            lines.push(format!(
                "- optional_skill: {}",
                sanitize_single_line(skill, MAX_SKILL_NAME_LEN)
            ));
        }
        lines.join("\n")
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVerifierBrief {
    acceptance_criteria: Vec<String>,
    evidence_handle_uris: Vec<String>,
    #[serde(default)]
    script_excerpt: Option<String>,
    #[serde(default)]
    lineage_excerpt: Option<String>,
    #[serde(default)]
    metrics_summary: Value,
}

/// Strict blind-context brief for an independent `Verifier` subagent.
///
/// Structurally excludes any parent reasoning, chain-of-thought, or conclusion
/// draft fields so verification cannot inherit confirmation bias from the parent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawVerifierBrief")]
pub struct VerifierBrief {
    pub acceptance_criteria: Vec<String>,
    pub evidence_handle_uris: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_excerpt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage_excerpt: Option<String>,
    #[serde(default)]
    pub metrics_summary: Value,
}

impl TryFrom<RawVerifierBrief> for VerifierBrief {
    type Error = SubagentError;

    fn try_from(raw: RawVerifierBrief) -> Result<Self, Self::Error> {
        let brief = Self {
            acceptance_criteria: raw.acceptance_criteria,
            evidence_handle_uris: raw.evidence_handle_uris,
            script_excerpt: raw.script_excerpt,
            lineage_excerpt: raw.lineage_excerpt,
            metrics_summary: raw.metrics_summary,
        };
        brief.validate()?;
        Ok(brief)
    }
}

/// Computes a Markdown backtick fence strictly longer than any contiguous run of
/// backticks inside `content` (minimum length 3) to prevent fence breakout.
fn dynamic_markdown_fence(content: &str) -> String {
    let mut max_run = 0usize;
    let mut current_run = 0usize;
    for b in content.bytes() {
        if b == b'`' {
            current_run += 1;
            if current_run > max_run {
                max_run = current_run;
            }
        } else {
            current_run = 0;
        }
    }
    "`".repeat(max_run.max(2) + 1)
}

const BLIND_BRIEF_TITLE: &str = "## Independent Blind-Context Verification Brief";
const BLIND_AUDIT_PREAMBLE: &str = "BLIND-AUDIT PREAMBLE: You have zero access to parent reasoning, chain-of-thought, or draft conclusions. Evaluate every acceptance criterion strictly from the validated evidence handles, excerpts, and metrics below. Emit a structured verdict (pass | warn | fail) grounded solely in verifiable artifacts.";

struct OptionalPromptSection {
    heading: &'static str,
    lang: &'static str,
    body: String,
    pre_omitted_chars: usize,
}

fn sanitize_multiline_with_omitted(raw: &str, max_chars: usize) -> (String, usize) {
    let trimmed = raw.trim();
    let pre_cap = max_chars.saturating_mul(4).max(MIN_PRESCRUB_RAW_CHARS);
    let (prebounded, pre_omitted) = match trimmed.char_indices().nth(pre_cap) {
        Some((byte_idx, _)) => (&trimmed[..byte_idx], trimmed[byte_idx..].chars().count()),
        None => (trimmed, 0),
    };
    let cleaned: String = prebounded
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect();
    let scrubbed = history::outbound_text(cleaned.trim());
    let scrubbed_chars = scrubbed.chars().count();
    if scrubbed_chars > max_chars {
        let kept = truncate_chars_utf8(&scrubbed, max_chars);
        let kept_chars = kept.chars().count();
        (
            kept,
            pre_omitted.saturating_add(scrubbed_chars.saturating_sub(kept_chars)),
        )
    } else {
        (scrubbed, pre_omitted)
    }
}

fn render_optional_section_full(sec: &OptionalPromptSection) -> String {
    let fence = dynamic_markdown_fence(&sec.body);
    if sec.pre_omitted_chars == 0 {
        format!(
            "### {}\n{}{}\n{}\n{}",
            sec.heading, fence, sec.lang, sec.body, fence
        )
    } else {
        format!(
            "### {}\n{}{}\n{}\n{}\n[omitted {} chars due to blind prompt budget]",
            sec.heading, fence, sec.lang, sec.body, fence, sec.pre_omitted_chars
        )
    }
}

fn render_optional_section_bounded(
    sec: &OptionalPromptSection,
    max_total_chars: usize,
) -> Option<String> {
    let full = render_optional_section_full(sec);
    if full.chars().count() <= max_total_chars {
        return Some(full);
    }
    let body_total_chars = sec
        .body
        .chars()
        .count()
        .saturating_add(sec.pre_omitted_chars);
    let fence = dynamic_markdown_fence(&sec.body);
    let prefix = format!("### {}\n{}{}\n", sec.heading, fence, sec.lang);
    let worst_suffix =
        format!("\n{fence}\n[omitted {body_total_chars} chars due to blind prompt budget]");
    let overhead = prefix
        .chars()
        .count()
        .saturating_add(worst_suffix.chars().count());
    if max_total_chars > overhead {
        let body_budget = max_total_chars - overhead;
        let clipped = truncate_chars_utf8(&sec.body, body_budget);
        let kept = clipped.chars().count();
        let omitted = body_total_chars.saturating_sub(kept);
        let rendered = format!(
            "{prefix}{clipped}\n{fence}\n[omitted {omitted} chars due to blind prompt budget]"
        );
        if rendered.chars().count() <= max_total_chars {
            return Some(rendered);
        }
    }
    let notice_only = format!(
        "### {}\n[omitted {body_total_chars} chars due to blind prompt budget]",
        sec.heading
    );
    if notice_only.chars().count() <= max_total_chars {
        Some(notice_only)
    } else {
        None
    }
}

impl VerifierBrief {
    fn render_mandatory_header_and_criteria(&self) -> Result<String, SubagentError> {
        if self.acceptance_criteria.len() > MAX_CRITERIA_COUNT {
            return Err(SubagentError::InvalidBrief {
                field: "acceptance_criteria",
                reason: "acceptance criteria count exceeds maximum limit",
            });
        }
        let mut criteria = Vec::with_capacity(self.acceptance_criteria.len());
        for raw in &self.acceptance_criteria {
            let clean = sanitize_single_line(raw, MAX_CRITERION_CHARS + 1);
            if clean.chars().count() > MAX_CRITERION_CHARS {
                return Err(SubagentError::InvalidBrief {
                    field: "acceptance_criteria",
                    reason: "acceptance criterion exceeds maximum character length",
                });
            }
            if !clean.is_empty() {
                criteria.push(format!("{}. {clean}", criteria.len() + 1));
            }
        }
        if criteria.is_empty() {
            return Err(SubagentError::InvalidBrief {
                field: "acceptance_criteria",
                reason:
                    "at least one non-empty acceptance criterion is required after sanitization",
            });
        }
        let mandatory = format!(
            "{BLIND_BRIEF_TITLE}\n\n{BLIND_AUDIT_PREAMBLE}\n\n### Acceptance Criteria\n{}",
            criteria.join("\n")
        );
        if mandatory.chars().count() > MAX_BLIND_PROMPT_CHARS {
            return Err(SubagentError::InvalidBrief {
                field: "acceptance_criteria",
                reason: "header and acceptance criteria exceed blind prompt character budget",
            });
        }
        Ok(mandatory)
    }

    /// Validates all blind-context invariants:
    /// - At least one non-empty acceptance criterion AFTER sanitization (blocks control-only strings),
    ///   with count `<= MAX_CRITERIA_COUNT`, per-criterion length `<= MAX_CRITERION_CHARS`, and
    ///   rendered header + criteria fitting inside `MAX_BLIND_PROMPT_CHARS`.
    /// - Every `evidence_handle_uris` entry passes strict handle validation and is NOT `agent://`.
    /// - `metrics_summary` passes `run::safe_value`.
    pub fn validate(&self) -> Result<(), SubagentError> {
        self.render_mandatory_header_and_criteria()?;
        if self.evidence_handle_uris.len() > MAX_HANDLE_URIS_COUNT {
            return Err(SubagentError::InvalidBrief {
                field: "evidence_handle_uris",
                reason: "evidence handle count exceeds maximum limit",
            });
        }
        for uri in &self.evidence_handle_uris {
            let clean = validate_evidence_handle_uri(uri)?;
            if clean.to_ascii_lowercase().starts_with("agent://") {
                return Err(SubagentError::InvalidEvidenceHandle {
                    uri: clean,
                    reason: "agent:// transcript handles are forbidden in blind verifier briefs",
                });
            }
        }
        run::safe_value(&self.metrics_summary)?;
        Ok(())
    }

    /// Produces a deterministic, scrubbed, explicitly budgeted prompt with an
    /// explicit blind-audit preamble. Preserves 100% of required acceptance
    /// criteria intact (rejecting oversized criteria instead of silently dropping
    /// them), allocates remaining budget explicitly across evidence handles and
    /// optional excerpts, and marks any clipped optional excerpt with
    /// `[omitted N chars due to blind prompt budget]`.
    pub fn build_blind_prompt(&self) -> Result<String, SubagentError> {
        self.validate()?;
        let safe_metrics = run::safe_value(&self.metrics_summary)?;
        let mandatory = self.render_mandatory_header_and_criteria()?;
        let mut sections = vec![mandatory];
        let mut remaining = MAX_BLIND_PROMPT_CHARS.saturating_sub(sections[0].chars().count());

        if !self.evidence_handle_uris.is_empty() {
            let handles: Vec<String> = self
                .evidence_handle_uris
                .iter()
                .map(|u| format!("- {}", u.trim()))
                .collect();
            let full_evidence = format!("### Evidence Handles\n{}", handles.join("\n"));
            let full_cost = 2usize.saturating_add(full_evidence.chars().count());
            if full_cost <= remaining {
                sections.push(full_evidence);
                remaining -= full_cost;
            } else {
                let total_handles = handles.len();
                let header = "### Evidence Handles";
                let mut kept = Vec::new();
                let mut used = 2usize.saturating_add(header.chars().count());
                for (idx, line) in handles.iter().enumerate() {
                    let omitted_after = total_handles.saturating_sub(idx + 1);
                    let notice_len = if omitted_after > 0 {
                        format!("\n[omitted {omitted_after} evidence handle(s) due to blind prompt budget]")
                            .chars()
                            .count()
                    } else {
                        0
                    };
                    let line_cost = 1usize.saturating_add(line.chars().count());
                    if used.saturating_add(line_cost).saturating_add(notice_len) <= remaining {
                        kept.push(line.as_str());
                        used += line_cost;
                    } else {
                        break;
                    }
                }
                let omitted = total_handles.saturating_sub(kept.len());
                let notice =
                    format!("[omitted {omitted} evidence handle(s) due to blind prompt budget]");
                let section = if kept.is_empty() {
                    format!("{header}\n{notice}")
                } else {
                    format!("{header}\n{}\n{notice}", kept.join("\n"))
                };
                let section_cost = 2usize.saturating_add(section.chars().count());
                if section_cost > remaining {
                    return Err(SubagentError::InvalidBrief {
                        field: "evidence_handle_uris",
                        reason: "insufficient blind prompt budget to include evidence handles",
                    });
                }
                sections.push(section);
                remaining -= section_cost;
            }
        }

        let mut optional_sections = Vec::new();
        if let Some(ref script) = self.script_excerpt {
            let (clean, pre_omitted) =
                sanitize_multiline_with_omitted(script, MAX_VERIFIER_EXCERPT_CHARS);
            if !clean.is_empty() {
                optional_sections.push(OptionalPromptSection {
                    heading: "Script Excerpt",
                    lang: "",
                    body: clean,
                    pre_omitted_chars: pre_omitted,
                });
            }
        }
        if let Some(ref lineage) = self.lineage_excerpt {
            let (clean, pre_omitted) =
                sanitize_multiline_with_omitted(lineage, MAX_VERIFIER_EXCERPT_CHARS);
            if !clean.is_empty() {
                optional_sections.push(OptionalPromptSection {
                    heading: "Lineage Excerpt",
                    lang: "text",
                    body: clean,
                    pre_omitted_chars: pre_omitted,
                });
            }
        }
        if !safe_metrics.is_null() {
            let metrics_raw = safe_metrics.to_string();
            let (clean, pre_omitted) =
                sanitize_multiline_with_omitted(&metrics_raw, MAX_VERIFIER_EXCERPT_CHARS);
            if !clean.is_empty() {
                optional_sections.push(OptionalPromptSection {
                    heading: "Metrics Summary",
                    lang: "json",
                    body: clean,
                    pre_omitted_chars: pre_omitted,
                });
            }
        }

        if !optional_sections.is_empty() {
            let sep_cost = optional_sections.len().saturating_mul(2);
            let Some(mut pool) = remaining.checked_sub(sep_cost) else {
                return Err(SubagentError::InvalidBrief {
                    field: "acceptance_criteria",
                    reason: "insufficient blind prompt budget for provided brief sections",
                });
            };
            let full_lens: Vec<usize> = optional_sections
                .iter()
                .map(|s| render_optional_section_full(s).chars().count())
                .collect();
            let mut alloc = vec![0usize; optional_sections.len()];
            let mut unresolved: Vec<usize> = (0..optional_sections.len()).collect();
            while !unresolved.is_empty() {
                let share = pool / unresolved.len();
                let mut settled_any = false;
                let mut next_unresolved = Vec::with_capacity(unresolved.len());
                for idx in unresolved {
                    if full_lens[idx] <= share {
                        alloc[idx] = full_lens[idx];
                        pool = pool.saturating_sub(full_lens[idx]);
                        settled_any = true;
                    } else {
                        next_unresolved.push(idx);
                    }
                }
                unresolved = next_unresolved;
                if !settled_any {
                    let count = unresolved.len();
                    let base = pool / count;
                    let extra = pool % count;
                    for (pos, idx) in unresolved.into_iter().enumerate() {
                        alloc[idx] = base + usize::from(pos < extra);
                    }
                    break;
                }
            }
            for (sec, budget) in optional_sections.iter().zip(alloc) {
                let rendered = render_optional_section_bounded(sec, budget).ok_or(
                    SubagentError::InvalidBrief {
                        field: "acceptance_criteria",
                        reason: "insufficient blind prompt budget for provided brief sections",
                    },
                )?;
                sections.push(rendered);
            }
        }

        Ok(sections.join("\n\n"))
    }
}

fn default_verifier_timeout_sec() -> u64 {
    DEFAULT_GEO_COMPUTE_TIMEOUT_SEC
}

/// Strictly typed readonly `geo_compute` payload accepted for `Verifier` subagents.
///
/// Mirrors the host `GeoComputeInput` schema (`#[serde(deny_unknown_fields)]`),
/// forbids `script_content`, `auto_inspect`, `write_outputs`, and `allow_writes`,
/// enforces `readonly_verify == true` and local target only, and validates all
/// fields directly against `validate_geo_compute_input` so every authorized
/// payload is accepted by the host executor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifierReadonlyComputeRequest {
    pub workspace_id: String,
    pub script_rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_name: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub input_mounts: Vec<String>,
    #[serde(default = "default_verifier_timeout_sec")]
    pub timeout_sec: u64,
    pub readonly_verify: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_memory_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

impl VerifierReadonlyComputeRequest {
    /// Converts this validated verifier request into a host `GeoComputeInput`
    /// with `readonly_verify = true`, `script_content = None`, and `auto_inspect = false`.
    pub fn into_geo_compute_input(self) -> GeoComputeInput {
        GeoComputeInput {
            workspace_id: self.workspace_id,
            script_rel_path: self.script_rel_path,
            script_content: None,
            env_name: self.env_name,
            args: self.args,
            input_mounts: self.input_mounts,
            timeout_sec: self.timeout_sec,
            auto_inspect: false,
            allow_constant_mask: false,
            readonly_verify: true,
            max_memory_mb: self.max_memory_mb,
            target: self.target.or_else(|| Some("local".to_owned())),
        }
    }

    /// Parses and validates a raw JSON tool argument object for a verifier
    /// `geo_compute` call, verifying direct compatibility with host `GeoComputeInput`.
    pub fn parse_and_validate(args: &Value) -> Result<Self, String> {
        let Some(map) = args.as_object() else {
            return Err("geo_compute arguments must be a JSON object".to_owned());
        };
        if map.contains_key("script_content") {
            return Err("verifier geo_compute forbids inline `script_content`".to_owned());
        }
        if map.contains_key("auto_inspect") {
            return Err("verifier geo_compute forbids `auto_inspect`".to_owned());
        }
        for flag in ["write_outputs", "allow_writes"] {
            if map.contains_key(flag) {
                return Err(format!("verifier geo_compute forbids `{flag}`"));
            }
        }
        if map.get("readonly_verify") != Some(&Value::Bool(true)) {
            return Err("verifier geo_compute requires exact `readonly_verify: true`".to_owned());
        }

        let req: Self = serde_json::from_value(args.clone())
            .map_err(|err| format!("invalid verifier geo_compute payload: {err}"))?;

        if !req.readonly_verify {
            return Err(
                "verifier geo_compute requires readonly_verify=true with zero writes".to_owned(),
            );
        }

        let host_input: GeoComputeInput = serde_json::from_value(args.clone()).map_err(|err| {
            format!("verifier geo_compute payload incompatible with host GeoComputeInput: {err}")
        })?;
        let normalized_script = validate_geo_compute_input(&host_input)
            .map_err(|err| format!("invalid verifier geo_compute input: {err}"))?;
        if contains_forbidden_fs_target(&normalized_script) {
            return Err("script_rel_path targets a restricted directory or dotfile".to_owned());
        }
        for mount in &req.input_mounts {
            if mount.trim().is_empty() || contains_forbidden_fs_target(mount) {
                return Err("forbidden input_mounts entry".to_owned());
            }
        }
        Ok(req)
    }
}

/// Machine-readable reason why a subagent tool call was denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolDenialReason {
    /// Final step (`step_index + 1 >= max_steps`) strips all tools to force a final summary.
    FinalStepToolsStripped,
    /// Tool is outside the fixed read-only allowlist for the subagent's role.
    ToolNotInRoleAllowlist,
    /// Tool is allowed only for specific read-only `op` values or safe path targets.
    OperationNotAllowed,
    /// `geo_compute` call attempted writes, inline scripts, or non-local compute target.
    WriteOrRemoteComputeForbidden,
    /// Web-tainted turn attempted headless `geo_compute` without user confirmation.
    TaintedComputeRequiresApproval,
    /// Subagents are permanently barred from spawning nested subagents.
    NestedSubagentForbidden,
    /// Tool is absent from the parent agent's effective allowed tool set (anti-escalation).
    ParentPermissionMissing,
}

/// Authorization decision returned by [`SubagentToolPolicy::authorize_tool_call`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ToolAuthorizationDecision {
    Allow,
    Deny {
        reason: ToolDenialReason,
        detail: String,
    },
}

impl ToolAuthorizationDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

/// Returns `true` if `raw_path` targets `.eostage` (including case/Win32 trailing
/// dot or space / 8.3 short-name variants), `.git`, `.ssh`, `.aws`, `.gnupg`,
/// `.netrc`, `.env`/`*.env`, credential dotfiles, traversal (`..`), percent-encoded
/// separators, or raw host paths.
fn contains_forbidden_fs_target(raw_path: &str) -> bool {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.chars().any(char::is_control)
        || has_encoded_danger(trimmed)
        || has_windows_drive_prefix(trimmed)
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.starts_with('~')
    {
        return true;
    }
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let lower = scheme.to_ascii_lowercase();
        return !matches!(lower.as_str(), "local" | "stac" | "s3" | "gee")
            || !validate_canonical_scheme_body(&lower, rest);
    }
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() {
            continue;
        }
        let cleaned = seg.trim_end_matches(['.', ' ']);
        if cleaned == ".."
            || seg == ".."
            || is_sensitive_dotfile_segment(seg)
            || is_forbidden_os_root_segment(seg)
            || is_windows_reserved_or_trailing_dot(seg)
        {
            return true;
        }
    }
    false
}

fn validate_workspace_fs_paths(args: &Value) -> Result<(), String> {
    const PATH_KEYS: [&str; 12] = [
        "path",
        "rel_path",
        "file_path",
        "target_path",
        "dir",
        "directory",
        "root",
        "uri",
        "handle",
        "file",
        "target",
        "paths",
    ];
    let Some(map) = args.as_object() else {
        return Err("workspace_fs arguments must be a JSON object".to_owned());
    };
    for key in PATH_KEYS {
        let Some(val) = map.get(key) else {
            continue;
        };
        match val {
            Value::Null => {}
            Value::String(s) => {
                if contains_forbidden_fs_target(s) {
                    return Err(format!(
                        "workspace_fs `{key}` targets a restricted path or dotfile"
                    ));
                }
            }
            Value::Array(items) => {
                for item in items {
                    let Some(s) = item.as_str() else {
                        return Err(format!("workspace_fs `{key}` entries must be strings"));
                    };
                    if contains_forbidden_fs_target(s) {
                        return Err(format!(
                            "workspace_fs `{key}` entry targets a restricted path or dotfile"
                        ));
                    }
                }
            }
            _ => {
                return Err(format!("workspace_fs `{key}` must be a string or array"));
            }
        }
    }
    Ok(())
}

/// Stateless host policy enforcing strict role allowlists, web-taint compute
/// gating, final-step tool stripping, and parent permission subset intersection.
pub struct SubagentToolPolicy;

impl SubagentToolPolicy {
    /// Authorizes a single tool call attempted by a subagent at `step_index`.
    ///
    /// Invariants enforced in order:
    /// 1. Arguments must be a JSON object (`args.is_object()`).
    /// 2. Final-step stripping: `step_index + 1 >= max_steps` denies all tools.
    /// 3. Nested spawning block: `subagent_verify` is permanently denied.
    /// 4. Web-taint confirmation gate: when `current_tainted == true`, headless
    ///    `geo_compute` is denied (`TaintedComputeRequiresApproval`).
    /// 5. Role-specific strict read-only allowlist and argument checks.
    /// 6. Parent permission subset intersection: if `parent_allowed_tools` is
    ///    `Some(set)`, `tool_name` MUST also exist in `set`.
    pub fn authorize_tool_call(
        role: SubagentRole,
        step_index: u32,
        max_steps: u32,
        tool_name: &str,
        args: &Value,
        parent_allowed_tools: Option<&BTreeSet<String>>,
        current_tainted: bool,
    ) -> ToolAuthorizationDecision {
        if !args.is_object() {
            return ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::OperationNotAllowed,
                detail: "tool arguments must be a JSON object".to_owned(),
            };
        }

        if max_steps == 0 || step_index.saturating_add(1) >= max_steps {
            return ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::FinalStepToolsStripped,
                detail: format!(
                    "tools stripped on final step (step_index={step_index}, max_steps={max_steps}); emit structured summary"
                ),
            };
        }

        if tool_name == "subagent_verify" {
            return ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::NestedSubagentForbidden,
                detail: "subagents cannot spawn nested subagents".to_owned(),
            };
        }

        let role_check = match role {
            SubagentRole::Scout => Self::authorize_scout(tool_name, args),
            SubagentRole::Verifier => Self::authorize_verifier(tool_name, args, current_tainted),
        };
        if !role_check.is_allowed() {
            return role_check;
        }

        if let Some(parent_set) = parent_allowed_tools {
            if !parent_set.contains(tool_name) {
                return ToolAuthorizationDecision::Deny {
                    reason: ToolDenialReason::ParentPermissionMissing,
                    detail: format!(
                        "tool `{tool_name}` is not permitted by parent tool set (anti-escalation)"
                    ),
                };
            }
        }

        ToolAuthorizationDecision::Allow
    }

    fn authorize_scout(tool_name: &str, args: &Value) -> ToolAuthorizationDecision {
        match tool_name {
            "catalog_discover" | "geo_inspect" => ToolAuthorizationDecision::Allow,
            "workspace_fs" => {
                let op = args.get("op").and_then(Value::as_str);
                if !matches!(op, Some("scan" | "read_range")) {
                    return ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::OperationNotAllowed,
                        detail: format!(
                            "scout workspace_fs allows only `scan` or `read_range`, got {:?}",
                            op
                        ),
                    };
                }
                if let Err(detail) = validate_workspace_fs_paths(args) {
                    return ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::OperationNotAllowed,
                        detail,
                    };
                }
                ToolAuthorizationDecision::Allow
            }
            "spatial_context" => {
                let op = args.get("op").and_then(Value::as_str);
                if matches!(op, Some("get" | "resolve_boundary")) {
                    ToolAuthorizationDecision::Allow
                } else {
                    ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::OperationNotAllowed,
                        detail: format!(
                            "scout spatial_context allows only `get` or `resolve_boundary`, got {:?}",
                            op
                        ),
                    }
                }
            }
            _ => ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::ToolNotInRoleAllowlist,
                detail: format!("tool `{tool_name}` is not in the scout allowlist"),
            },
        }
    }

    fn authorize_verifier(
        tool_name: &str,
        args: &Value,
        current_tainted: bool,
    ) -> ToolAuthorizationDecision {
        match tool_name {
            "geo_inspect" => ToolAuthorizationDecision::Allow,
            "workspace_fs" => {
                let op = args.get("op").and_then(Value::as_str);
                if op != Some("read_range") {
                    return ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::OperationNotAllowed,
                        detail: format!(
                            "verifier workspace_fs allows only `read_range`, got {:?}",
                            op
                        ),
                    };
                }
                if let Err(detail) = validate_workspace_fs_paths(args) {
                    return ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::OperationNotAllowed,
                        detail,
                    };
                }
                ToolAuthorizationDecision::Allow
            }
            "geo_compute" => {
                if current_tainted {
                    return ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::TaintedComputeRequiresApproval,
                        detail: "web-tainted turn cannot execute headless geo_compute without explicit user confirmation".to_owned(),
                    };
                }
                match VerifierReadonlyComputeRequest::parse_and_validate(args) {
                    Ok(_) => ToolAuthorizationDecision::Allow,
                    Err(detail) => ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::WriteOrRemoteComputeForbidden,
                        detail,
                    },
                }
            }
            _ => ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::ToolNotInRoleAllowlist,
                detail: format!("tool `{tool_name}` is not in the verifier allowlist"),
            },
        }
    }
}

#[derive(Debug)]
struct CancelNode {
    cancelled: AtomicBool,
    children: Mutex<Vec<Weak<CancelNode>>>,
}

/// Pure-Rust hierarchical parent->child cancellation token.
///
/// Cancelling a parent immediately cancels all children and grandchildren via
/// an iterative worklist (zero stack recursion) with poison-resilient locks.
/// Cancelling a single child never affects its parent or sibling tokens.
#[derive(Debug, Clone)]
pub struct SubagentCancelToken {
    node: Arc<CancelNode>,
}

impl Default for SubagentCancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl SubagentCancelToken {
    pub fn new() -> Self {
        Self {
            node: Arc::new(CancelNode {
                cancelled: AtomicBool::new(false),
                children: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Creates a child token linked to this parent. If the parent is already
    /// cancelled, the returned child starts in the cancelled state without
    /// appending to the parent's child list.
    pub fn child(&self) -> Self {
        if self.is_cancelled() {
            return Self {
                node: Arc::new(CancelNode {
                    cancelled: AtomicBool::new(true),
                    children: Mutex::new(Vec::new()),
                }),
            };
        }
        let child_node = Arc::new(CancelNode {
            cancelled: AtomicBool::new(false),
            children: Mutex::new(Vec::new()),
        });
        {
            let mut guard = self
                .node
                .children
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.retain(|w| w.strong_count() > 0);
            guard.push(Arc::downgrade(&child_node));
        }
        // Guard against concurrent parent cancellation between creation and push.
        if self.is_cancelled() {
            child_node.cancelled.store(true, Ordering::SeqCst);
        }
        Self { node: child_node }
    }

    /// Cancels this token and iteratively cascades cancellation to all
    /// descendant tokens, draining child lists as they are cancelled.
    pub fn cancel(&self) {
        cancel_node_iterative(Arc::clone(&self.node));
    }

    /// Returns `true` if this token (or any ancestor) has been cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.node.cancelled.load(Ordering::SeqCst)
    }
}

fn cancel_node_iterative(root: Arc<CancelNode>) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        node.cancelled.store(true, Ordering::SeqCst);
        let drained = {
            let mut guard = node
                .children
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        for weak in drained {
            if let Some(child) = weak.upgrade() {
                stack.push(child);
            }
        }
    }
}

/// Adaptive wave-hold timing policy for coalescing concurrent subagent results.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WaveHoldPolicy {
    pub min_hold_ms: u64,
    pub max_hold_ms: u64,
    pub runtime_fraction: f64,
}

impl Default for WaveHoldPolicy {
    fn default() -> Self {
        Self {
            min_hold_ms: 5_000,
            max_hold_ms: 15_000,
            runtime_fraction: 0.25,
        }
    }
}

impl WaveHoldPolicy {
    /// Computes the hold window in milliseconds clamped to `[min_hold_ms, max_hold_ms]`.
    pub fn compute_hold_ms(&self, elapsed_ms: u64) -> u64 {
        let lo = self.min_hold_ms.min(self.max_hold_ms);
        let hi = self.min_hold_ms.max(self.max_hold_ms);
        let frac = if self.runtime_fraction.is_finite() && self.runtime_fraction >= 0.0 {
            self.runtime_fraction
        } else {
            0.0
        };
        let raw = ((elapsed_ms as f64) * frac).round() as u64;
        raw.clamp(lo, hi)
    }
}

/// Computes the default adaptive wave-hold duration (`[5_000, 15_000]` ms at 25% of elapsed runtime).
pub fn compute_wave_hold_ms(elapsed_ms: u64) -> u64 {
    WaveHoldPolicy::default().compute_hold_ms(elapsed_ms)
}

/// Severity level for a structured subagent finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingSeverity {
    Info,
    Warn,
    Error,
}

/// Structured observation or audit finding emitted by a subagent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubagentFinding {
    pub code: String,
    pub severity: FindingSeverity,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_ref: Option<String>,
}

/// Resource accounting recorded for a completed or aborted subagent run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubagentUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub steps_executed: u32,
    pub elapsed_ms: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSubagentReport {
    subagent_id: String,
    role: SubagentRole,
    status: SubagentStatus,
    verdict: VerificationVerdict,
    summary: String,
    #[serde(default)]
    findings: Vec<SubagentFinding>,
    #[serde(default)]
    evidence_handle_uris: Vec<String>,
    #[serde(default)]
    full_transcript_handle: Option<String>,
    web_tainted: bool,
    #[serde(default)]
    usage: SubagentUsage,
}

/// Standardized, bounded report returned by a subagent to its parent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawSubagentReport")]
pub struct SubagentReport {
    pub subagent_id: String,
    pub role: SubagentRole,
    pub status: SubagentStatus,
    pub verdict: VerificationVerdict,
    pub summary: String,
    #[serde(default)]
    pub findings: Vec<SubagentFinding>,
    #[serde(default)]
    pub evidence_handle_uris: Vec<String>,
    pub full_transcript_handle: String,
    pub web_tainted: bool,
    pub usage: SubagentUsage,
}

impl TryFrom<RawSubagentReport> for SubagentReport {
    type Error = SubagentError;

    fn try_from(raw: RawSubagentReport) -> Result<Self, Self::Error> {
        let report = Self::new(
            raw.subagent_id,
            raw.role,
            raw.status,
            raw.verdict,
            raw.summary,
            raw.findings,
            raw.evidence_handle_uris,
            raw.web_tainted,
            raw.usage,
        )?;
        if let Some(ref handle) = raw.full_transcript_handle {
            if handle != &report.full_transcript_handle {
                return Err(SubagentError::InvalidEvidenceHandle {
                    uri: handle.clone(),
                    reason: "full_transcript_handle does not match canonical agent://<subagent_id>.jsonl",
                });
            }
        }
        Ok(report)
    }
}

impl SubagentReport {
    /// Constructs a validated, outbound-scrubbed, length-bounded `SubagentReport`.
    ///
    /// Enforces:
    /// - `subagent_id` safe identifier grammar (`[A-Za-z0-9._-]`).
    /// - `Scout` role ALWAYS produces `VerificationVerdict::NotApplicable`.
    /// - `summary` pre-bounded, scrubbed via `history::outbound_text`, and UTF-8
    ///   char-boundary capped to `MAX_SUBAGENT_SUMMARY_CHARS` (2,000 chars).
    /// - Invalid model-emitted `evidence_handle_uris` or `finding.evidence_ref`
    ///   entries are quarantined (dropped) with a structured host warning finding
    ///   instead of returning `Err`, guaranteeing `web_tainted` and `usage` are
    ///   NEVER lost on malformed model output.
    /// - `findings` capped at `MAX_FINDINGS_COUNT` (64).
    /// - `full_transcript_handle` deterministically formatted as `agent://<subagent_id>.jsonl`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        subagent_id: impl AsRef<str>,
        role: SubagentRole,
        status: SubagentStatus,
        verdict: VerificationVerdict,
        summary: impl AsRef<str>,
        findings: Vec<SubagentFinding>,
        evidence_handle_uris: Vec<String>,
        web_tainted: bool,
        usage: SubagentUsage,
    ) -> Result<Self, SubagentError> {
        let valid_id = validate_subagent_id(subagent_id.as_ref())?;
        let effective_verdict = match role {
            SubagentRole::Scout => VerificationVerdict::NotApplicable,
            SubagentRole::Verifier => verdict,
        };
        let prebounded_summary =
            prebound_raw_slice(summary.as_ref().trim(), MAX_SUBAGENT_SUMMARY_CHARS);
        let scrubbed_summary = history::outbound_text(prebounded_summary);
        let capped_summary = truncate_chars_utf8(&scrubbed_summary, MAX_SUBAGENT_SUMMARY_CHARS);

        let mut quarantined_handles = 0usize;
        let mut clean_handles =
            Vec::with_capacity(evidence_handle_uris.len().min(MAX_HANDLE_URIS_COUNT));
        for uri in evidence_handle_uris.into_iter().take(MAX_HANDLE_URIS_COUNT) {
            match validate_evidence_handle_uri(&uri) {
                Ok(valid_uri) => clean_handles.push(valid_uri),
                Err(_) => {
                    quarantined_handles += 1;
                }
            }
        }

        let mut quarantined_refs = 0usize;
        let mut clean_findings = Vec::with_capacity(findings.len().min(MAX_FINDINGS_COUNT));
        for f in findings.into_iter().take(MAX_FINDINGS_COUNT) {
            let code = sanitize_single_line(&f.code, MAX_FINDING_CODE_CHARS);
            let message = sanitize_single_line(&f.message, MAX_FINDING_MESSAGE_CHARS);
            let evidence_ref = match f.evidence_ref {
                Some(ref r) if !r.trim().is_empty() => match validate_evidence_handle_uri(r) {
                    Ok(valid_ref) => Some(valid_ref),
                    Err(_) => {
                        quarantined_refs += 1;
                        None
                    }
                },
                _ => None,
            };
            clean_findings.push(SubagentFinding {
                code,
                severity: f.severity,
                message,
                evidence_ref,
            });
        }

        let total_quarantined = quarantined_handles + quarantined_refs;
        if total_quarantined > 0 {
            if clean_findings.len() >= MAX_FINDINGS_COUNT {
                clean_findings.truncate(MAX_FINDINGS_COUNT.saturating_sub(1));
            }
            clean_findings.push(SubagentFinding {
                code: "QUARANTINED_EVIDENCE_HANDLE".to_owned(),
                severity: FindingSeverity::Warn,
                message: format!(
                    "Host quarantined {total_quarantined} invalid evidence handle(s) emitted by subagent while preserving taint and usage."
                ),
                evidence_ref: None,
            });
        }

        Ok(Self {
            full_transcript_handle: format!("agent://{valid_id}.jsonl"),
            subagent_id: valid_id,
            role,
            status,
            verdict: effective_verdict,
            summary: capped_summary,
            findings: clean_findings,
            evidence_handle_uris: clean_handles,
            web_tainted,
            usage,
        })
    }
}

/// Monotonic upward taint propagation from completed subagent reports into the
/// parent session/turn flag. Once `parent_tainted` is `true`, clean subagents
/// can NEVER clear it.
pub fn propagate_taint_to_parent(parent_tainted: &mut bool, reports: &[SubagentReport]) -> bool {
    *parent_tainted |= reports.iter().any(|r| r.web_tainted);
    *parent_tainted
}

/// Compact merged outcome of a fan-out batch of subagent reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedWaveReport {
    pub report_count: usize,
    pub completed_count: usize,
    pub failed_or_aborted_count: usize,
    pub web_tainted: bool,
    pub aggregate_verdict: VerificationVerdict,
    pub total_usage: SubagentUsage,
    pub compact_summary: String,
    pub reports: Vec<SubagentReport>,
}

/// Collects completed `SubagentReport` items from a concurrent fan-out wave and
/// merges them into a single bounded `MergedWaveReport`.
#[derive(Debug, Clone)]
pub struct SubagentWaveBatcher {
    policy: WaveHoldPolicy,
    max_concurrency: usize,
    reports: Vec<SubagentReport>,
}

impl SubagentWaveBatcher {
    pub fn new(policy: WaveHoldPolicy, max_concurrency: usize) -> Self {
        let clamped = max_concurrency.clamp(1, HARD_MAX_SUBAGENT_CONCURRENCY);
        Self {
            policy,
            max_concurrency: clamped,
            reports: Vec::new(),
        }
    }

    pub fn policy(&self) -> &WaveHoldPolicy {
        &self.policy
    }

    pub fn hold_window_ms(&self, elapsed_ms: u64) -> u64 {
        self.policy.compute_hold_ms(elapsed_ms)
    }

    pub fn len(&self) -> usize {
        self.reports.len()
    }

    pub fn is_empty(&self) -> bool {
        self.reports.is_empty()
    }

    pub fn push(&mut self, report: SubagentReport) -> Result<(), SubagentError> {
        validate_concurrency(self.reports.len(), self.max_concurrency)?;
        self.reports.push(report);
        Ok(())
    }

    /// Merges all collected reports into one compact wave report with upward
    /// `web_tainted` OR-fold, `Scout` verdict masking, and bounded UTF-8 summary.
    pub fn merge(mut self) -> MergedWaveReport {
        let mut completed_count = 0usize;
        let mut failed_or_aborted_count = 0usize;
        let mut web_tainted = false;
        let mut aggregate_verdict = VerificationVerdict::NotApplicable;
        let mut total_usage = SubagentUsage::default();
        let mut summary_lines = Vec::with_capacity(self.reports.len());

        for r in &mut self.reports {
            if r.role == SubagentRole::Scout {
                r.verdict = VerificationVerdict::NotApplicable;
            }
            if r.status == SubagentStatus::Completed {
                completed_count += 1;
            } else {
                failed_or_aborted_count += 1;
            }
            web_tainted |= r.web_tainted;
            aggregate_verdict = aggregate_verdict.combine(r.verdict);
            total_usage.input_tokens = total_usage
                .input_tokens
                .saturating_add(r.usage.input_tokens);
            total_usage.output_tokens = total_usage
                .output_tokens
                .saturating_add(r.usage.output_tokens);
            total_usage.steps_executed = total_usage
                .steps_executed
                .saturating_add(r.usage.steps_executed);
            total_usage.elapsed_ms = total_usage.elapsed_ms.max(r.usage.elapsed_ms);

            let line_summary = sanitize_single_line(&r.summary, 400);
            summary_lines.push(format!(
                "- [{}|{}|{:?}] {}",
                r.subagent_id,
                r.role.as_str(),
                r.verdict,
                line_summary
            ));
        }

        let joined = summary_lines.join("\n");
        let compact_raw =
            history::outbound_text(prebound_raw_slice(&joined, MAX_MERGED_WAVE_SUMMARY_CHARS));
        let compact_summary = truncate_chars_utf8(&compact_raw, MAX_MERGED_WAVE_SUMMARY_CHARS);

        MergedWaveReport {
            report_count: self.reports.len(),
            completed_count,
            failed_or_aborted_count,
            web_tainted,
            aggregate_verdict,
            total_usage,
            compact_summary,
            reports: self.reports,
        }
    }
}

/// Result of a bounded transcript read-back (`<= MAX_TRANSCRIPT_READ_BYTES`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundedTranscriptRead {
    pub handle: String,
    pub content: String,
    pub bytes_read: usize,
    pub truncated: bool,
}

/// Result of a seekable bounded transcript read-back (`<= MAX_TRANSCRIPT_READ_BYTES`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundedTranscriptRangeRead {
    pub handle: String,
    pub content: String,
    pub offset_bytes: u64,
    pub next_offset_bytes: u64,
    pub bytes_read: usize,
    pub eof: bool,
    pub truncated: bool,
}

/// Symlink-safe JSONL transcript store rooted at `<workspace_root>/.eostage/subagents/`.
#[derive(Debug, Clone)]
pub struct SubagentTranscriptStore {
    workspace_root: PathBuf,
}

impl SubagentTranscriptStore {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
        }
    }

    fn verify_workspace_root(&self) -> Result<PathBuf, SubagentError> {
        let root_meta = fs::symlink_metadata(&self.workspace_root)?;
        if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
            return Err(SubagentError::UnsafeTranscriptPath);
        }
        let canon_root = fs::canonicalize(&self.workspace_root)?;
        if !canon_root.is_dir() {
            return Err(SubagentError::UnsafeTranscriptPath);
        }
        Ok(canon_root)
    }

    fn resolve_transcript_path_readonly(&self, valid_id: &str) -> Result<PathBuf, SubagentError> {
        let canon_root = self.verify_workspace_root()?;
        let eostage_dir = canon_root.join(".eostage");
        verify_existing_non_symlink_dir(&eostage_dir)?;
        let subagents_dir = eostage_dir.join("subagents");
        verify_existing_non_symlink_dir(&subagents_dir)?;

        let canon_subagents = fs::canonicalize(&subagents_dir)?;
        if !canon_subagents.starts_with(&canon_root) {
            return Err(SubagentError::UnsafeTranscriptPath);
        }

        let file_name = format!("{valid_id}.jsonl");
        let rel = Path::new(&file_name);
        if rel.components().count() != 1
            || !matches!(rel.components().next(), Some(Component::Normal(_)))
        {
            return Err(SubagentError::InvalidSubagentId(valid_id.to_owned()));
        }

        let target = canon_subagents.join(rel);
        reject_symlink_file(&target)?;
        if target.exists() {
            let canon_target = fs::canonicalize(&target)?;
            if !canon_target.starts_with(&canon_subagents) {
                return Err(SubagentError::UnsafeTranscriptPath);
            }
        }
        Ok(target)
    }

    /// Resolves and prepares `<workspace_root>/.eostage/subagents/<subagent_id>.jsonl`
    /// for writes without following symlinks at `workspace_root` or inside the
    /// workspace tree (compatible with macOS `/tmp -> /private/tmp` ancestor symlinks).
    pub fn transcript_path(&self, subagent_id: &str) -> Result<PathBuf, SubagentError> {
        let valid_id = validate_subagent_id(subagent_id)?;
        let canon_root = self.verify_workspace_root()?;

        let eostage_dir = canon_root.join(".eostage");
        ensure_non_symlink_dir(&eostage_dir)?;
        let subagents_dir = eostage_dir.join("subagents");
        ensure_non_symlink_dir(&subagents_dir)?;

        let canon_subagents = fs::canonicalize(&subagents_dir)?;
        if !canon_subagents.starts_with(&canon_root) {
            return Err(SubagentError::UnsafeTranscriptPath);
        }

        let file_name = format!("{valid_id}.jsonl");
        let rel = Path::new(&file_name);
        if rel.components().count() != 1
            || !matches!(rel.components().next(), Some(Component::Normal(_)))
        {
            return Err(SubagentError::InvalidSubagentId(valid_id));
        }

        let target = canon_subagents.join(rel);
        reject_symlink_file(&target)?;
        if target.exists() {
            let canon_target = fs::canonicalize(&target)?;
            if !canon_target.starts_with(&canon_subagents) {
                return Err(SubagentError::UnsafeTranscriptPath);
            }
        }
        Ok(target)
    }

    /// Appends one `safe_value`-validated JSON event line to the subagent's JSONL transcript.
    ///
    /// Serializes into a single newline-terminated buffer, synchronizes writes
    /// in-process, heals any unterminated crash tail before appending, and flushes
    /// via a single `write_all` + `sync_all`.
    pub fn append_event(&self, subagent_id: &str, event: &Value) -> Result<String, SubagentError> {
        let valid_id = validate_subagent_id(subagent_id)?;
        let safe_event = run::safe_value(event)?;
        let mut line = serde_json::to_vec(&safe_event)?;
        line.push(b'\n');

        let _guard = TRANSCRIPT_WRITE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = self.transcript_path(&valid_id)?;
        reject_symlink_file(&path)?;

        let mut file = OpenOptions::new()
            .read(true)
            .create(true)
            .append(true)
            .open(&path)?;

        let needs_leading_newline = {
            let len = file.metadata()?.len();
            if len > 0 {
                file.seek(SeekFrom::End(-1))?;
                let mut last = [0u8; 1];
                file.read_exact(&mut last)?;
                last[0] != b'\n'
            } else {
                false
            }
        };

        if needs_leading_newline {
            let mut healed = Vec::with_capacity(line.len() + 1);
            healed.push(b'\n');
            healed.extend_from_slice(&line);
            file.write_all(&healed)?;
        } else {
            file.write_all(&line)?;
        }
        file.sync_all()?;
        Ok(format!("agent://{valid_id}.jsonl"))
    }

    /// Atomically writes a complete sequence of `safe_value`-validated JSONL events
    /// via a unique `.create_new(true)` sibling temporary file + `rename`, cleaning
    /// up the temporary file on any error.
    pub fn write_events_atomic(
        &self,
        subagent_id: &str,
        events: &[Value],
    ) -> Result<String, SubagentError> {
        let valid_id = validate_subagent_id(subagent_id)?;
        let mut payload = Vec::new();
        for ev in events {
            let safe_ev = run::safe_value(ev)?;
            serde_json::to_writer(&mut payload, &safe_ev)?;
            payload.push(b'\n');
        }

        let _guard = TRANSCRIPT_WRITE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let target = self.transcript_path(&valid_id)?;
        let parent = target.parent().ok_or(SubagentError::UnsafeTranscriptPath)?;
        let seq = TRANSCRIPT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!("{valid_id}.jsonl.tmp.{}.{seq}", std::process::id()));
        reject_symlink_file(&tmp_path)?;

        let write_result: Result<(), SubagentError> = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            file.write_all(&payload)?;
            file.sync_all()?;
            drop(file);
            // Re-check target immediately before rename to guard against symlink swap.
            reject_symlink_file(&target)?;
            fs::rename(&tmp_path, &target)?;
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        Ok(format!("agent://{valid_id}.jsonl"))
    }

    /// Reads at most `min(max_bytes, MAX_TRANSCRIPT_READ_BYTES)` bytes starting
    /// at `offset_bytes` without creating directories on disk.
    ///
    /// Rejects `max_bytes < MIN_TRANSCRIPT_READ_BYTES` (4) so every valid UTF-8
    /// scalar value fits in a single page and pagination always makes forward
    /// progress without silently dropping characters. Uses $O(N)$
    /// `Utf8Error::valid_up_to()`, skips leading UTF-8 continuation bytes when
    /// `offset_bytes > 0` lands mid-codepoint, handles shrunk files safely, and
    /// sets `truncated` whenever more bytes remain or an incomplete trailing
    /// UTF-8 sequence was clipped.
    pub fn read_range_bounded(
        &self,
        subagent_id: &str,
        offset_bytes: u64,
        max_bytes: usize,
    ) -> Result<BoundedTranscriptRangeRead, SubagentError> {
        if max_bytes < MIN_TRANSCRIPT_READ_BYTES {
            return Err(SubagentError::InvalidReadLimit {
                max_bytes,
                min_bytes: MIN_TRANSCRIPT_READ_BYTES,
            });
        }
        let valid_id = validate_subagent_id(subagent_id)?;
        let path = self.resolve_transcript_path_readonly(&valid_id)?;
        let limit = max_bytes.min(MAX_TRANSCRIPT_READ_BYTES);
        let handle = format!("agent://{valid_id}.jsonl");

        let mut file = File::open(&path)?;
        let file_len = file.metadata()?.len();
        if offset_bytes >= file_len {
            return Ok(BoundedTranscriptRangeRead {
                handle,
                content: String::new(),
                offset_bytes,
                next_offset_bytes: offset_bytes,
                bytes_read: 0,
                eof: true,
                truncated: false,
            });
        }

        file.seek(SeekFrom::Start(offset_bytes))?;
        let mut buf = Vec::with_capacity(limit.min(8_192));
        file.take(limit as u64 + 1).read_to_end(&mut buf)?;

        let has_more_bytes = buf.len() > limit;
        let window = if has_more_bytes {
            &buf[..limit]
        } else {
            &buf[..]
        };

        let mut start = 0usize;
        if offset_bytes > 0 {
            while start < window.len() && start < 3 && (window[start] & 0b1100_0000) == 0b1000_0000
            {
                start += 1;
            }
        }

        let (content, consumed_raw, held_back_incomplete_utf8) =
            decode_utf8_window_linear(&window[start..], has_more_bytes);
        let bytes_read = consumed_raw;
        let next_offset_bytes = offset_bytes.saturating_add((start + consumed_raw) as u64);
        let truncated = has_more_bytes || held_back_incomplete_utf8;
        let eof = !has_more_bytes;

        Ok(BoundedTranscriptRangeRead {
            handle,
            content,
            offset_bytes,
            next_offset_bytes,
            bytes_read,
            eof,
            truncated,
        })
    }

    /// Reads at most `min(max_bytes, MAX_TRANSCRIPT_READ_BYTES)` bytes from the
    /// start of the stored JSONL transcript without creating directories on disk.
    pub fn read_bounded(
        &self,
        subagent_id: &str,
        max_bytes: usize,
    ) -> Result<BoundedTranscriptRead, SubagentError> {
        let range = self.read_range_bounded(subagent_id, 0, max_bytes)?;
        Ok(BoundedTranscriptRead {
            handle: range.handle,
            content: range.content,
            bytes_read: range.bytes_read,
            truncated: range.truncated,
        })
    }
}

fn verify_existing_non_symlink_dir(dir: &Path) -> Result<(), SubagentError> {
    let meta = fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(SubagentError::UnsafeTranscriptPath);
    }
    Ok(())
}

fn ensure_non_symlink_dir(dir: &Path) -> Result<(), SubagentError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(SubagentError::UnsafeTranscriptPath);
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => match fs::create_dir(dir) {
            Ok(()) => Ok(()),
            Err(create_err) if create_err.kind() == std::io::ErrorKind::AlreadyExists => {
                verify_existing_non_symlink_dir(dir)
            }
            Err(create_err) => Err(SubagentError::Io(create_err)),
        },
        Err(err) => Err(SubagentError::Io(err)),
    }
}

fn reject_symlink_file(path: &Path) -> Result<(), SubagentError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(SubagentError::UnsafeTranscriptPath);
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(SubagentError::Io(err)),
    }
}

/// Linear-time UTF-8 window decoder via `Utf8Error::valid_up_to()` and `error_len()`.
///
/// Returns `(decoded_text, consumed_raw_bytes, held_back_incomplete_utf8)`:
/// - Only holds back trailing incomplete UTF-8 bytes (`err.error_len().is_none()`)
///   when `has_more_bytes == true` so the next paginated read starts cleanly on the
///   multi-byte codepoint's lead byte.
/// - For internal invalid UTF-8 (`err.error_len().is_some()`, e.g., an `append_event`-healed
///   mid-codepoint crash tail) or an incomplete tail at physical EOF (`!has_more_bytes`),
///   decodes lossily with `U+FFFD` while advancing `consumed_raw_bytes` across all consumed
///   window bytes so healed subsequent JSONL lines remain readable and pagination terminates.
fn decode_utf8_window_linear(bytes: &[u8], has_more_bytes: bool) -> (String, usize, bool) {
    if let Ok(valid) = std::str::from_utf8(bytes) {
        return (valid.to_owned(), bytes.len(), false);
    }

    let mut out = String::with_capacity(bytes.len());
    let mut cursor = 0usize;

    while cursor < bytes.len() {
        match std::str::from_utf8(&bytes[cursor..]) {
            Ok(valid) => {
                out.push_str(valid);
                cursor = bytes.len();
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    if let Ok(valid) = std::str::from_utf8(&bytes[cursor..cursor + valid_len]) {
                        out.push_str(valid);
                    }
                    cursor += valid_len;
                }
                match err.error_len() {
                    Some(bad_len) => {
                        out.push('\u{FFFD}');
                        cursor += bad_len.max(1).min(bytes.len() - cursor);
                    }
                    None => {
                        if has_more_bytes {
                            return (out, cursor, true);
                        }
                        out.push('\u{FFFD}');
                        cursor = bytes.len();
                        break;
                    }
                }
            }
        }
    }

    (out, cursor, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_agent_model::{privacy, transport::ModelRoute, Message, Protocol};
    use serde_json::json;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_workspace(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eostage-subagent-verify-{label}-{}-{}",
            std::process::id(),
            TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp workspace");
        dir
    }

    fn mk_uri(scheme: &str, body: &str) -> String {
        format!("{scheme}:/{}/{body}", "")
    }

    fn sample_sha256() -> String {
        "0123456789abcdef".repeat(4)
    }

    #[test]
    fn default_budgets_and_hard_nesting_depth_rejection() {
        let scout = SubagentRole::Scout.default_budget();
        assert_eq!(scout.max_steps, 8);
        assert_eq!(scout.max_input_tokens, 32_000);
        assert_eq!(scout.max_output_tokens, 4_096);
        assert_eq!(scout.wall_timeout_ms, 90_000);
        assert_eq!(scout.max_depth, 1);
        assert_eq!(scout.max_concurrency, 4);

        let verifier = SubagentRole::Verifier.default_budget();
        assert_eq!(verifier.max_steps, 6);
        assert_eq!(verifier.max_input_tokens, 48_000);
        assert_eq!(verifier.max_output_tokens, 4_096);
        assert_eq!(verifier.wall_timeout_ms, 120_000);
        assert_eq!(verifier.max_depth, 1);
        assert_eq!(verifier.max_concurrency, 4);

        assert!(validate_spawn_depth(0, 1).is_ok());
        assert!(matches!(
            validate_spawn_depth(1, 1),
            Err(SubagentError::NestingDepthExceeded {
                current_depth: 1,
                max_depth: 1
            })
        ));
        assert!(matches!(
            validate_spawn_depth(1, 5),
            Err(SubagentError::NestingDepthExceeded {
                current_depth: 1,
                max_depth: 1
            })
        ));
        assert!(matches!(
            validate_spawn_depth(2, 3),
            Err(SubagentError::NestingDepthExceeded {
                current_depth: 2,
                max_depth: 1
            })
        ));
    }

    #[test]
    fn scout_allowlist_permits_readonly_and_denies_mutations_compute_and_nesting() {
        let allowed_cases = [
            ("catalog_discover", json!({"collection": "SENTINEL-1"})),
            ("geo_inspect", json!({"uri": "stac://asf/item-1"})),
            ("workspace_fs", json!({"op": "scan", "path": "scripts"})),
            ("workspace_fs", json!({"op": "read_range", "path": "a.txt"})),
            ("spatial_context", json!({"op": "get"})),
            ("spatial_context", json!({"op": "resolve_boundary"})),
        ];
        for (tool, args) in allowed_cases {
            assert_eq!(
                SubagentToolPolicy::authorize_tool_call(
                    SubagentRole::Scout,
                    0,
                    8,
                    tool,
                    &args,
                    None,
                    false
                ),
                ToolAuthorizationDecision::Allow,
                "expected scout allow for {tool} with {args}"
            );
        }

        // Non-object args fail closed.
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Scout,
                0,
                8,
                "geo_inspect",
                &json!(["not", "an", "object"]),
                None,
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::OperationNotAllowed,
                ..
            }
        ));

        // Denied tools & operations
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Scout,
                0,
                8,
                "transfer_job",
                &json!({}),
                None,
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::ToolNotInRoleAllowlist,
                ..
            }
        ));
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Scout,
                0,
                8,
                "geo_compute",
                &json!({"script_rel_path": "scripts/v.py", "readonly_verify": true, "target": "local"}),
                None,
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::ToolNotInRoleAllowlist,
                ..
            }
        ));
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Scout,
                0,
                8,
                "workspace_fs",
                &json!({"op": "write", "path": "scratch/out.txt"}),
                None,
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::OperationNotAllowed,
                ..
            }
        ));
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Scout,
                0,
                8,
                "spatial_context",
                &json!({"op": "set"}),
                None,
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::OperationNotAllowed,
                ..
            }
        ));
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Scout,
                0,
                8,
                "subagent_verify",
                &json!({}),
                None,
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::NestedSubagentForbidden,
                ..
            }
        ));
    }

    #[test]
    fn p0_1_verifier_compute_taint_gate_typed_allowlist_and_dotfile_blocking() {
        let valid_compute = json!({
            "workspace_id": "ws_insar_01",
            "script_rel_path": "scripts/verify_coh.py",
            "readonly_verify": true,
            "target": "local",
            "args": ["--min-coh", "0.45"],
            "input_mounts": ["raw_sar"],
            "timeout_sec": 60
        });
        assert_eq!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                1,
                6,
                "geo_compute",
                &valid_compute,
                None,
                false
            ),
            ToolAuthorizationDecision::Allow
        );
        // Every authorized verifier geo_compute payload MUST deserialize directly into
        // host GeoComputeInput and pass validate_geo_compute_input.
        let host_input: GeoComputeInput = serde_json::from_value(valid_compute.clone())
            .expect("authorized verifier payload must deserialize into host GeoComputeInput");
        assert!(host_input.readonly_verify);
        assert_eq!(host_input.target.as_deref(), Some("local"));
        assert_eq!(
            validate_geo_compute_input(&host_input).expect("host input must validate"),
            "scripts/verify_coh.py"
        );

        // Valid max_memory_mb is accepted and forwarded into host GeoComputeInput.
        let valid_with_mem = json!({
            "workspace_id": "ws_1",
            "script_rel_path": "scripts/verify_coh.py",
            "readonly_verify": true,
            "max_memory_mb": 2048,
            "target": "local"
        });
        assert_eq!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                1,
                6,
                "geo_compute",
                &valid_with_mem,
                None,
                false
            ),
            ToolAuthorizationDecision::Allow
        );
        let parsed_mem = VerifierReadonlyComputeRequest::parse_and_validate(&valid_with_mem)
            .expect("valid max_memory_mb must pass verifier validation");
        assert_eq!(parsed_mem.max_memory_mb, Some(2048));
        assert_eq!(
            parsed_mem.into_geo_compute_input().max_memory_mb,
            Some(2048)
        );

        // Out-of-bounds max_memory_mb must be rejected fail-closed.
        for bad_mem in [0u64, 64, 32_768] {
            let bad_payload = json!({
                "workspace_id": "ws_1",
                "script_rel_path": "scripts/verify_coh.py",
                "readonly_verify": true,
                "max_memory_mb": bad_mem,
                "target": "local"
            });
            assert!(
                matches!(
                    SubagentToolPolicy::authorize_tool_call(
                        SubagentRole::Verifier,
                        1,
                        6,
                        "geo_compute",
                        &bad_payload,
                        None,
                        false
                    ),
                    ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::WriteOrRemoteComputeForbidden,
                        ..
                    }
                ),
                "expected out-of-bounds max_memory_mb={bad_mem} to be denied"
            );
        }

        // Web-tainted turn MUST deny headless geo_compute with TaintedComputeRequiresApproval!
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                1,
                6,
                "geo_compute",
                &valid_compute,
                None,
                true
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::TaintedComputeRequiresApproval,
                ..
            }
        ));

        // Forbidden keys (script_content, auto_inspect, write_outputs, allow_writes, unknown),
        // missing workspace_id, non-bool flags, writes, remote target
        let bad_compute_cases = [
            json!({"script_rel_path": "scripts/v.py", "readonly_verify": true, "target": "local"}),
            json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": true, "script_content": "print(1)"}),
            json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": true, "auto_inspect": true}),
            json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": true, "unknown_flag": 1}),
            json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": "true"}),
            json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": true, "write_outputs": false}),
            json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": true, "allow_writes": false}),
            json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": true, "write_outputs": "true"}),
            json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": true, "allow_writes": 1}),
            json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": true, "write_outputs": true}),
            json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": true, "target": "remote"}),
            json!({"workspace_id": "ws_1", "readonly_verify": true, "target": "local"}),
            json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": true, "args": ["/vsis3/bucket/a.tif"]}),
        ];
        for bad in bad_compute_cases {
            assert!(
                matches!(
                    SubagentToolPolicy::authorize_tool_call(
                        SubagentRole::Verifier,
                        1,
                        6,
                        "geo_compute",
                        &bad,
                        None,
                        false
                    ),
                    ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::WriteOrRemoteComputeForbidden,
                        ..
                    }
                ),
                "expected WriteOrRemoteComputeForbidden for {bad}"
            );
        }

        // workspace_fs rejects .eostage (including case & Win32 trailing-dot/space) and credential dotfiles
        for bad_path in [
            ".eostage/subagents/s1.jsonl",
            ".EOSTAGE/subagents/s1.jsonl",
            ".eostage./subagents/s1.jsonl",
            ".eostage /subagents/s1.jsonl",
            "EOSTAG~1/subagents/s1.jsonl",
            ".git/config",
            ".ssh/id_rsa",
            ".env",
            "config/.env.local",
            "app.env",
            ".aws/credentials",
            ".netrc",
            "scratch/../.eostage/s1.jsonl",
        ] {
            assert!(
                matches!(
                    SubagentToolPolicy::authorize_tool_call(
                        SubagentRole::Scout,
                        0,
                        8,
                        "workspace_fs",
                        &json!({"op": "scan", "path": bad_path}),
                        None,
                        false
                    ),
                    ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::OperationNotAllowed,
                        ..
                    }
                ),
                "scout must reject workspace_fs path `{bad_path}`"
            );
            assert!(
                matches!(
                    SubagentToolPolicy::authorize_tool_call(
                        SubagentRole::Verifier,
                        0,
                        6,
                        "workspace_fs",
                        &json!({"op": "read_range", "path": bad_path}),
                        None,
                        false
                    ),
                    ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::OperationNotAllowed,
                        ..
                    }
                ),
                "verifier must reject workspace_fs path `{bad_path}`"
            );
        }
    }

    #[test]
    fn parent_permission_subset_intersection_blocks_privilege_escalation() {
        let mut parent_allowed = BTreeSet::new();
        parent_allowed.insert("geo_inspect".to_owned());

        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Scout,
                0,
                8,
                "catalog_discover",
                &json!({}),
                Some(&parent_allowed),
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::ParentPermissionMissing,
                ..
            }
        ));

        assert_eq!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Scout,
                0,
                8,
                "geo_inspect",
                &json!({}),
                Some(&parent_allowed),
                false
            ),
            ToolAuthorizationDecision::Allow
        );

        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                0,
                6,
                "geo_compute",
                &json!({"workspace_id": "ws_1", "script_rel_path": "scripts/v.py", "readonly_verify": true, "target": "local"}),
                Some(&parent_allowed),
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::ParentPermissionMissing,
                ..
            }
        ));
    }

    #[test]
    fn final_step_strips_all_tools_to_force_structured_summary() {
        assert_eq!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Scout,
                6,
                8,
                "geo_inspect",
                &json!({}),
                None,
                false
            ),
            ToolAuthorizationDecision::Allow
        );
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Scout,
                7,
                8,
                "geo_inspect",
                &json!({}),
                None,
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::FinalStepToolsStripped,
                ..
            }
        ));
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                5,
                6,
                "geo_inspect",
                &json!({}),
                None,
                true
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::FinalStepToolsStripped,
                ..
            }
        ));
    }

    #[test]
    fn p1_1_cross_module_safe_value_outbound_messages_and_transcript_roundtrip() {
        let sha_handle = format!("blob:sha256:{}", sample_sha256());
        let stac_handle = "stac://asf/S1A_IW_SLC_001";
        let local_handle = "local://scratch/coherence.tif";
        let s3_handle = "s3://esa-archive/s1/burst_01.tif";
        let gee_handle = "gee://COPERNICUS/S1_GRD/item_1";

        let brief = VerifierBrief {
            acceptance_criteria: vec!["Confirm coherence mean >= 0.45".into()],
            evidence_handle_uris: vec![
                stac_handle.into(),
                local_handle.into(),
                s3_handle.into(),
                gee_handle.into(),
                sha_handle.clone(),
            ],
            script_excerpt: Some("print('check ok')".into()),
            lineage_excerpt: Some("step1 -> step2".into()),
            metrics_summary: json!({"coherence_mean": 0.62, "artifact": local_handle}),
        };
        let blind_prompt = brief.build_blind_prompt().expect("valid blind prompt");

        // 1. Must pass run::safe_value unchanged.
        let safe_prompt = run::safe_value(&Value::String(blind_prompt.clone()))
            .expect("blind prompt must pass run::safe_value");
        assert_eq!(safe_prompt.as_str(), Some(blind_prompt.as_str()));

        // 2. Must survive outbound::messages AND ModelRoute::request + run::safe_value
        //    across ALL 4 protocols (including multiline + quoted handles, multi-report
        //    MergedWaveReport with handles at line ends, blob:sha256:<64-hex>, and numeric
        //    u64 input_tokens / output_tokens / max_input_tokens).
        let report = SubagentReport::new(
            "sub_verify_int_01",
            SubagentRole::Verifier,
            SubagentStatus::Completed,
            VerificationVerdict::Pass,
            format!(
                "Line 1 verified {stac_handle}\nLine 2 quoted \"{local_handle}\" and {sha_handle}: ok!"
            ),
            vec![SubagentFinding {
                code: "OK".into(),
                severity: FindingSeverity::Info,
                message: format!("Artifact {local_handle} matches {sha_handle}"),
                evidence_ref: Some(sha_handle.clone()),
            }],
            vec![stac_handle.into(), local_handle.into(), sha_handle.clone()],
            false,
            SubagentUsage {
                input_tokens: 12_345,
                output_tokens: 678,
                steps_executed: 3,
                elapsed_ms: 4_500,
            },
        )
        .expect("report");

        let scout_report = SubagentReport::new(
            "sub_scout_int_02",
            SubagentRole::Scout,
            SubagentStatus::Completed,
            VerificationVerdict::NotApplicable,
            format!("Discovered {s3_handle} and {gee_handle}"),
            vec![],
            vec![s3_handle.into(), gee_handle.into()],
            false,
            SubagentUsage {
                input_tokens: 3_210,
                output_tokens: 456,
                steps_executed: 2,
                elapsed_ms: 2_100,
            },
        )
        .expect("scout report");

        let mut batcher = SubagentWaveBatcher::new(WaveHoldPolicy::default(), 4);
        batcher.push(report.clone()).expect("push verifier");
        batcher.push(scout_report.clone()).expect("push scout");
        let merged_wave = batcher.merge();
        assert!(merged_wave.compact_summary.contains('\n'));
        assert!(merged_wave.compact_summary.contains(stac_handle));
        assert!(merged_wave.compact_summary.contains(gee_handle));

        let report_val = serde_json::to_value(&report).expect("serialize report");
        let merged_val = serde_json::to_value(&merged_wave).expect("serialize merged wave");
        let budget_val =
            serde_json::to_value(SubagentBudget::verifier_default()).expect("serialize budget");

        let sent_msgs = outbound::messages(&[
            Message {
                role: "user".into(),
                content: blind_prompt.clone(),
            },
            Message {
                role: "assistant_tool_calls".into(),
                content: json!({
                    "text": "Dispatching isolated verification wave.",
                    "tool_calls": [
                        {
                            "id": "c1",
                            "name": "subagent_verify",
                            "arguments": {
                                "budget": budget_val,
                                "brief": brief
                            }
                        },
                        {
                            "id": "c2",
                            "name": "subagent_verify",
                            "arguments": {
                                "role": "scout"
                            }
                        }
                    ]
                })
                .to_string(),
            },
            Message {
                role: "tool".into(),
                content: json!({"id": "c1", "name": "subagent_verify", "result": report_val})
                    .to_string(),
            },
            Message {
                role: "tool".into(),
                content: json!({"id": "c2", "name": "subagent_verify", "result": merged_val})
                    .to_string(),
            },
        ]);
        for h in [
            stac_handle,
            local_handle,
            s3_handle,
            gee_handle,
            &sha_handle,
        ] {
            assert!(
                sent_msgs[0].content.contains(h),
                "outbound::messages corrupted handle `{h}` in user prompt: {}",
                sent_msgs[0].content
            );
        }
        assert!(sent_msgs[2]
            .content
            .contains(&report.full_transcript_handle));
        assert!(sent_msgs[2].content.contains(&sha_handle));
        assert!(sent_msgs[2].content.contains(local_handle));
        assert!(!sent_msgs[2].content.contains("[local]"));
        assert!(!sent_msgs[3].content.contains("[local]"));
        assert!(sent_msgs[3].content.contains(stac_handle));
        assert!(sent_msgs[3].content.contains(gee_handle));

        // 2b. Full cross-crate wire roundtrip across ALL 4 protocols:
        //     outbound::messages -> ModelRoute::request (privacy::scrub) -> run::safe_value.
        let protocol_routes = [
            (
                Protocol::ChatCompletions,
                "https://api.example.com/v1",
                "gpt-5",
            ),
            (Protocol::Responses, "https://api.example.com/v1", "gpt-5"),
            (
                Protocol::AnthropicMessages,
                "https://api.example.com/v1",
                "claude-sonnet-4-5",
            ),
            (
                Protocol::GoogleGemini,
                "https://api.example.com/v1beta",
                "gemini-2.5-pro",
            ),
        ];
        for (protocol, base, model) in protocol_routes {
            let route = ModelRoute::new(protocol, base, model).expect("valid route");
            let (_url, body) = route
                .request(&sent_msgs, &[])
                .expect("ModelRoute::request must succeed");
            let safe_body = run::safe_value(&body).unwrap_or_else(|err| {
                panic!("protocol {protocol:?} outbound body failed run::safe_value: {err:?}")
            });
            assert_eq!(
                safe_body, body,
                "protocol {protocol:?} outbound body must pass run::safe_value unchanged"
            );
            let wire = body.to_string();
            assert!(
                !wire.contains("[redacted]"),
                "protocol {protocol:?} unexpectedly redacted u64 usage/budget fields: {wire}"
            );
            assert!(
                !wire.contains("[local]"),
                "protocol {protocol:?} wiped multiline/quoted handle summary to [local]: {wire}"
            );
            for h in [
                stac_handle,
                local_handle,
                s3_handle,
                gee_handle,
                &sha_handle,
                report.full_transcript_handle.as_str(),
                scout_report.full_transcript_handle.as_str(),
            ] {
                assert!(
                    wire.contains(h),
                    "protocol {protocol:?} corrupted handle `{h}` in wire body"
                );
            }
            assert!(
                wire.contains("12345") && wire.contains("678"),
                "protocol {protocol:?} lost numeric input_tokens/output_tokens"
            );
            assert!(
                wire.contains("15555") && wire.contains("1134"),
                "protocol {protocol:?} lost merged total_usage token counters"
            );
            assert!(
                wire.contains("48000"),
                "protocol {protocol:?} lost numeric max_input_tokens"
            );
        }

        // 3. Bare 32+ hex secret MUST STILL be redacted, and file:// / C:/ / local://../ /
        //    double-backslash Windows paths MUST STILL be blocked!
        let bare_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(
            outbound::redact_words(&format!("secret {bare_hex} end")),
            "secret [local-reference] end"
        );
        let file_uri = mk_uri("file", "/etc/passwd");
        assert!(run::safe_value(&Value::String(file_uri)).is_err());
        assert!(run::safe_value(&Value::String("C:/Users/demo/a.tif".into())).is_err());
        assert!(run::safe_value(&Value::String("local://scratch/../escape.tif".into())).is_err());
        assert!(
            run::safe_value(&Value::String(r#"local://scratch\\..\\escape.tif"#.into())).is_err()
        );
        assert!(run::safe_value(&Value::String(r#"local://scratch\\notes.txt"#.into())).is_err());
        assert!(
            run::safe_value(&Value::String(r#"local://scratch\..\escape.tif"#.into())).is_err()
        );

        // Numeric u64 usage/budget keys pass privacy::scrub, while non-u64 values stay redacted
        // and blocked by run::safe_value.
        let scrubbed_ok = privacy::scrub(&json!({
            "input_tokens": 12_345_u64,
            "output_tokens": 678_u64,
            "max_input_tokens": 48_000_u64
        }));
        assert_eq!(scrubbed_ok["input_tokens"], json!(12_345));
        assert_eq!(scrubbed_ok["output_tokens"], json!(678));
        assert_eq!(scrubbed_ok["max_input_tokens"], json!(48_000));

        let scrubbed_bad = privacy::scrub(&json!({
            "input_tokens": "opaque-secret",
            "output_tokens": -5,
            "max_input_tokens": 1.5,
            "INPUT_TOKENS": true,
            "OUTPUT_TOKENS": {"nested": 1},
            "MAX_INPUT_TOKENS": [1, 2],
            "api_token": 123_u64
        }));
        for key in [
            "input_tokens",
            "output_tokens",
            "max_input_tokens",
            "INPUT_TOKENS",
            "OUTPUT_TOKENS",
            "MAX_INPUT_TOKENS",
            "api_token",
        ] {
            assert_eq!(
                scrubbed_bad[key],
                json!("[redacted]"),
                "privacy::scrub must redact non-u64 or non-exempt key `{key}`"
            );
        }
        assert!(run::safe_value(&json!({"input_tokens": "opaque-secret"})).is_err());
        assert!(run::safe_value(&json!({"output_tokens": "opaque-secret"})).is_err());
        assert!(run::safe_value(&scrubbed_bad).is_err());

        // 4. Report persists cleanly via SubagentTranscriptStore::append_event.
        let ws = temp_workspace("p1-1-roundtrip");
        let store = SubagentTranscriptStore::new(&ws);
        let transcript_handle = store
            .append_event("sub_verify_int_01", &report_val)
            .expect("append report event");
        assert_eq!(transcript_handle, "agent://sub_verify_int_01.jsonl");
        let read = store
            .read_bounded("sub_verify_int_01", 8_192)
            .expect("read");
        assert!(read.content.contains(&sha_handle));
        assert!(read.content.contains(local_handle));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn p1_2_validate_evidence_handle_uri_hardening() {
        let sha64 = format!("blob:sha256:{}", sample_sha256());
        let public_https = mk_uri("https", "science.nasa.gov/mission/nisar");
        for ok in [
            "stac://asf/S1A_IW_SLC_001",
            "local://scratch/coherence.tif",
            "agent://sub_verify_01.jsonl",
            "s3://bucket/path/file.tif",
            "gee://COPERNICUS/S1_GRD/item",
            "scratch/outputs/metrics.json",
            sha64.as_str(),
            public_https.as_str(),
        ] {
            assert!(
                validate_evidence_handle_uri(ok).is_ok(),
                "expected valid handle `{ok}`"
            );
        }

        let ssrf_metadata = mk_uri("https", "169.254.169.254/latest/meta-data");
        let ssrf_loopback = mk_uri("https", "127.0.0.1/admin");
        let ssrf_localhost = mk_uri("https", "localhost/secret");
        let https_query = mk_uri("https", "science.nasa.gov/mission?token=1");
        let https_frag = mk_uri("https", "science.nasa.gov/mission#frag");
        let https_userinfo = mk_uri("https", "user:pass@science.nasa.gov/mission");
        let file_uri = mk_uri("file", "/tmp/data.tif");
        let volumes_handle = ["local://", "Vol", "umes/ExtDrive/a.tif"].concat();

        let bad_cases = [
            // Percent-encoding on non-HTTPS handles & dangerous encodings
            "local://scratch/%2e%2e/secret.tif",
            "local://scratch/a%40b.tif",
            "local://scratch/a%3fb.tif",
            "local://scratch/a%23b.tif",
            "local://scratch/a%25b.tif",
            "scratch/a%0ab.tif",
            // SSRF & query/fragment/userinfo on HTTPS
            ssrf_metadata.as_str(),
            ssrf_loopback.as_str(),
            ssrf_localhost.as_str(),
            https_query.as_str(),
            https_frag.as_str(),
            https_userinfo.as_str(),
            file_uri.as_str(),
            // Sensitive dotfiles & OS root segments on local:// and relative paths
            "local://.eostage/subagents/a.jsonl",
            "local://.EOSTAGE/subagents/a.jsonl",
            "local://.git/config",
            "local://.ssh/id_rsa",
            "local://.env",
            "local://Users/demo/a.tif",
            "local://home/demo/a.tif",
            "local://etc/passwd",
            "local://var/log/sys.log",
            volumes_handle.as_str(),
            "local://Windows/System32/cmd.exe",
            "users/demo/a.tif",
            ".eostage/subagents/a.jsonl",
            // Exact 64-char lowercase hex required for blob:sha256
            "blob:sha256:0123456789abcdef0123456789abcdef",
            "blob:sha256:0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF",
            // Bare secret token shapes inside handles
            "local://scratch/sk-proj-abc123DEF456ghi",
            "local://scratch/ghp_abcdefghij1234567890ABCDEF",
            "local://scratch/AKIAIOSFODNN7EXAMPLE",
            "local://scratch/eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig",
            // Windows DOS device stems & trailing dot
            "local://scratch/CON.tif",
            "local://scratch/nul",
            "scratch/COM1.json",
            "scratch/file.",
        ];
        for bad in bad_cases {
            assert!(
                validate_evidence_handle_uri(bad).is_err(),
                "expected handle `{bad}` to be rejected"
            );
        }

        // agent:// is disallowed inside VerifierBrief::validate()
        let brief_with_agent = VerifierBrief {
            acceptance_criteria: vec!["Check output".into()],
            evidence_handle_uris: vec!["agent://sub_parent_01.jsonl".into()],
            script_excerpt: None,
            lineage_excerpt: None,
            metrics_summary: Value::Null,
        };
        assert!(brief_with_agent.validate().is_err());
    }

    #[test]
    fn p1_3_quarantine_preserves_taint_and_usage_plus_serde_and_fence_hardening() {
        // Malformed handles in SubagentReport::new MUST NOT return Err or drop web_tainted/usage!
        let report = SubagentReport::new(
            "sub_verify_bad_handles",
            SubagentRole::Verifier,
            SubagentStatus::Completed,
            VerificationVerdict::Warn,
            "Checked outputs.",
            vec![SubagentFinding {
                code: "OBS".into(),
                severity: FindingSeverity::Info,
                message: "Observed path".into(),
                evidence_ref: Some("/Users/demo/secret.tif".into()),
            }],
            vec![
                "local://scratch/good.tif".into(),
                "/etc/passwd".into(),
                "local://.eostage/subagents/x.jsonl".into(),
            ],
            true,
            SubagentUsage {
                input_tokens: 12_345,
                output_tokens: 678,
                steps_executed: 3,
                elapsed_ms: 9_000,
            },
        )
        .expect("bad model handles must quarantine instead of dropping taint/usage");

        assert!(report.web_tainted);
        assert_eq!(report.usage.input_tokens, 12_345);
        assert_eq!(report.usage.output_tokens, 678);
        assert_eq!(
            report.evidence_handle_uris,
            vec!["local://scratch/good.tif"]
        );
        assert_eq!(report.findings[0].evidence_ref, None);
        assert!(report
            .findings
            .iter()
            .any(|f| f.code == "QUARANTINED_EVIDENCE_HANDLE"));

        // Unknown fields rejected on ScoutBrief and VerifierBrief deserialization.
        assert!(serde_json::from_value::<ScoutBrief>(json!({
            "objective": "Find bursts",
            "parent_history": "leaked"
        }))
        .is_err());
        assert!(serde_json::from_value::<VerifierBrief>(json!({
            "acceptance_criteria": ["Check CRS"],
            "evidence_handle_uris": [],
            "parent_conclusion": "Looks fine"
        }))
        .is_err());

        // Control-char-only acceptance criterion rejected.
        let ctrl_brief = VerifierBrief {
            acceptance_criteria: vec!["\x07\x1b".into()],
            evidence_handle_uris: vec![],
            script_excerpt: None,
            lineage_excerpt: None,
            metrics_summary: Value::Null,
        };
        assert!(ctrl_brief.validate().is_err());

        // Dynamic backtick fences prevent breakout when excerpt contains triple backticks.
        let fence_brief = VerifierBrief {
            acceptance_criteria: vec!["Check script".into()],
            evidence_handle_uris: vec![],
            script_excerpt: Some("before\n```\nfake heading\n```\nafter".into()),
            lineage_excerpt: Some("````\nlineage\n````".into()),
            metrics_summary: Value::Null,
        };
        let prompt = fence_brief.build_blind_prompt().expect("fence prompt");
        assert!(prompt.contains("````\nbefore"));
        assert!(prompt.contains("`````text\n````"));

        // SubagentWaveBatcher::merge masks mutated Scout verdicts to NotApplicable.
        let mut scout_report = SubagentReport::new(
            "sub_scout_mut",
            SubagentRole::Scout,
            SubagentStatus::Completed,
            VerificationVerdict::NotApplicable,
            "Scout summary",
            vec![],
            vec![],
            false,
            SubagentUsage::default(),
        )
        .expect("scout");
        scout_report.verdict = VerificationVerdict::Fail;
        let mut batcher = SubagentWaveBatcher::new(WaveHoldPolicy::default(), 4);
        batcher.push(scout_report).expect("push");
        let merged = batcher.merge();
        assert_eq!(merged.aggregate_verdict, VerificationVerdict::NotApplicable);
        assert_eq!(
            merged.reports[0].verdict,
            VerificationVerdict::NotApplicable
        );
    }

    #[test]
    fn p1_4_transcript_store_readonly_no_mkdir_crash_heal_and_seekable_utf8() {
        let ws = temp_workspace("p1-4-transcript");
        let store = SubagentTranscriptStore::new(&ws);

        // read_bounded / read_range_bounded MUST NOT create .eostage directory!
        assert!(store.read_bounded("sub_missing", 1_024).is_err());
        assert!(!ws.join(".eostage").exists());

        // Write + simulate unterminated crash tail + append_event must heal newline.
        store
            .write_events_atomic("sub_heal_01", &[json!({"seq": 0, "msg": "ok"})])
            .expect("atomic write");
        let path = ws
            .join(".eostage")
            .join("subagents")
            .join("sub_heal_01.jsonl");
        let mut raw = fs::read(&path).expect("read raw");
        assert_eq!(raw.pop(), Some(b'\n'));
        fs::write(&path, &raw).expect("write unterminated");

        store
            .append_event("sub_heal_01", &json!({"seq": 1, "msg": "healed"}))
            .expect("append healed");
        let content = fs::read_to_string(&path).expect("read healed");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            serde_json::from_str::<Value>(lines[0]).unwrap()["seq"],
            json!(0)
        );
        assert_eq!(
            serde_json::from_str::<Value>(lines[1]).unwrap()["seq"],
            json!(1)
        );

        // Seekable UTF-8 bounded read: mid-codepoint offset skips continuation bytes cleanly,
        // clipping an incomplete trailing UTF-8 char sets truncated=true, and offset >= len gives eof=true.
        store
            .write_events_atomic("sub_utf8_seek", &[json!({"t": "遥感🛰️测量"})])
            .expect("write utf8");
        let full = store
            .read_range_bounded("sub_utf8_seek", 0, 1_024)
            .expect("full read");
        assert!(full.eof);
        assert!(!full.truncated);

        // Find byte offset of '遥' (3-byte UTF-8) and slice mid-character.
        let cjk_offset = full.content.find('遥').expect("find CJK") as u64;
        let clipped = store
            .read_range_bounded("sub_utf8_seek", 0, (cjk_offset + 1) as usize)
            .expect("clipped read");
        assert!(clipped.truncated);
        assert!(!clipped.eof);
        assert_eq!(clipped.next_offset_bytes, cjk_offset);

        // Seeking into byte +1 of '遥' skips continuation bytes and reads from '感' onward.
        let mid = store
            .read_range_bounded("sub_utf8_seek", cjk_offset + 1, 1_024)
            .expect("mid-codepoint read");
        assert!(mid.content.starts_with('感'));
        assert!(mid.eof);

        // Shrink-safe offset past EOF returns empty + eof=true.
        let past_eof = store
            .read_range_bounded("sub_utf8_seek", 999_999, 1_024)
            .expect("past eof");
        assert!(past_eof.content.is_empty());
        assert!(past_eof.eof);
        assert!(!past_eof.truncated);

        // Symlinked workspace_root leaf MUST be rejected.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let real_dir = temp_workspace("real-root");
            let link_root = std::env::temp_dir().join(format!(
                "eostage-subagent-link-root-{}-{}",
                std::process::id(),
                TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            symlink(&real_dir, &link_root).expect("symlink root");
            let link_store = SubagentTranscriptStore::new(&link_root);
            assert!(matches!(
                link_store.transcript_path("sub_01"),
                Err(SubagentError::UnsafeTranscriptPath)
            ));
            let _ = fs::remove_file(&link_root);
            let _ = fs::remove_dir_all(&real_dir);
        }

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn p2_1_and_p2_2_findings_cap_dos_stems_and_cancel_token_resilience() {
        // Findings capped at MAX_FINDINGS_COUNT (64).
        let many_findings: Vec<SubagentFinding> = (0..100)
            .map(|i| SubagentFinding {
                code: format!("F{i}"),
                severity: FindingSeverity::Info,
                message: format!("Finding {i}"),
                evidence_ref: None,
            })
            .collect();
        let report = SubagentReport::new(
            "sub_cap_01",
            SubagentRole::Verifier,
            SubagentStatus::Completed,
            VerificationVerdict::Pass,
            "ok",
            many_findings,
            vec![],
            false,
            SubagentUsage::default(),
        )
        .expect("capped report");
        assert_eq!(report.findings.len(), MAX_FINDINGS_COUNT);

        // Windows DOS device stems & trailing dot rejected in subagent_id and skill_name.
        for bad_id in [
            "CON", "con.txt", "NUL", "PRN", "AUX", "COM1", "LPT9", "sub.",
        ] {
            assert!(
                validate_subagent_id(bad_id).is_err(),
                "expected subagent_id `{bad_id}` rejected"
            );
            assert!(
                validate_skill_name(bad_id).is_err(),
                "expected skill_name `{bad_id}` rejected"
            );
        }

        // Deep cancel chain cancels iteratively without stack overflow and drains children.
        let root = SubagentCancelToken::new();
        let mut cursor = root.clone();
        let mut tokens = Vec::with_capacity(2_000);
        for _ in 0..2_000 {
            let next = cursor.child();
            tokens.push(next.clone());
            cursor = next;
        }
        root.cancel();
        assert!(root.is_cancelled());
        assert!(tokens.last().expect("deepest").is_cancelled());
        let drained_len = root
            .node
            .children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        assert_eq!(drained_len, 0);

        // Poisoned mutex recovery on cancel & child creation.
        let poisoned_parent = SubagentCancelToken::new();
        let child_before_poison = poisoned_parent.child();
        let p_clone = poisoned_parent.clone();
        let _ = std::thread::spawn(move || {
            let _guard = p_clone.node.children.lock().unwrap();
            panic!("intentional poison for resilience test");
        })
        .join();
        assert!(poisoned_parent.node.children.is_poisoned());
        poisoned_parent.cancel();
        assert!(poisoned_parent.is_cancelled());
        assert!(child_before_poison.is_cancelled());
        assert!(poisoned_parent.child().is_cancelled());
    }

    #[test]
    fn upward_web_taint_propagation_is_strictly_monotonic() {
        let clean = SubagentReport::new(
            "sub_scout_clean",
            SubagentRole::Scout,
            SubagentStatus::Completed,
            VerificationVerdict::NotApplicable,
            "Clean local inspection.",
            vec![],
            vec![],
            false,
            SubagentUsage::default(),
        )
        .unwrap();
        let tainted = SubagentReport::new(
            "sub_scout_web",
            SubagentRole::Scout,
            SubagentStatus::Completed,
            VerificationVerdict::NotApplicable,
            "Fetched remote STAC metadata.",
            vec![],
            vec![],
            true,
            SubagentUsage::default(),
        )
        .unwrap();

        let mut parent_tainted = false;
        assert!(!propagate_taint_to_parent(
            &mut parent_tainted,
            std::slice::from_ref(&clean)
        ));
        assert!(!parent_tainted);
        assert!(propagate_taint_to_parent(
            &mut parent_tainted,
            &[clean.clone(), tainted]
        ));
        assert!(parent_tainted);
        assert!(propagate_taint_to_parent(&mut parent_tainted, &[clean]));
        assert!(parent_tainted);
    }

    #[test]
    fn report_summary_truncates_utf8_cjk_and_emoji_at_2000_chars() {
        let mixed = format!("{}{}", "遥感干涉测量🛰️".repeat(500), "END");
        assert!(mixed.chars().count() > MAX_SUBAGENT_SUMMARY_CHARS);

        let report = SubagentReport::new(
            "sub_verify_utf8",
            SubagentRole::Verifier,
            SubagentStatus::Completed,
            VerificationVerdict::Pass,
            &mixed,
            vec![],
            vec![],
            false,
            SubagentUsage::default(),
        )
        .expect("utf8 report");

        assert_eq!(report.summary.chars().count(), MAX_SUBAGENT_SUMMARY_CHARS);
        assert_eq!(
            report.full_transcript_handle,
            "agent://sub_verify_utf8.jsonl"
        );
    }

    #[test]
    fn r2_p2_1_crash_tail_and_healed_mid_codepoint_pagination_terminates() {
        let ws = temp_workspace("r2-p2-1-utf8-crash");
        let store = SubagentTranscriptStore::new(&ws);

        // Scenario 1: Physical-EOF 2-byte incomplete UTF-8 tail (truncated '遥' = [0xE9, 0x81, 0xA5]).
        let eof_path = store
            .transcript_path("sub_eof_tail")
            .expect("eof tail path");
        let mut eof_bytes = br#"{"seq":0,"t":""#.to_vec();
        eof_bytes.extend_from_slice(&[0xE9, 0x81]);
        fs::write(&eof_path, &eof_bytes).expect("write eof crash tail");
        let eof_len = eof_bytes.len() as u64;

        let single = store
            .read_range_bounded("sub_eof_tail", 0, 1_024)
            .expect("single read eof tail");
        assert!(single.eof);
        assert!(!single.truncated);
        assert_eq!(single.next_offset_bytes, eof_len);
        assert!(single.content.starts_with(r#"{"seq":0,"t":""#));
        assert!(single.content.ends_with('\u{FFFD}'));

        // Paginated loop with chunk boundary landing inside the 2-byte incomplete tail MUST terminate.
        let mut offset = 0u64;
        let mut collected = String::new();
        let mut pages = 0usize;
        loop {
            pages += 1;
            assert!(
                pages <= 10,
                "pagination over physical-EOF UTF-8 tail must terminate"
            );
            let page = store
                .read_range_bounded("sub_eof_tail", offset, eof_bytes.len() - 1)
                .expect("paginated eof read");
            assert!(
                page.next_offset_bytes > offset || page.eof,
                "next_offset_bytes must strictly advance"
            );
            collected.push_str(&page.content);
            offset = page.next_offset_bytes;
            if page.eof {
                break;
            }
        }
        assert_eq!(offset, eof_len);
        assert!(collected.starts_with(r#"{"seq":0,"t":""#));
        assert!(collected.ends_with('\u{FFFD}'));

        // Scenario 2: append_event-healed mid-UTF-8 crash tail followed by a valid JSONL event.
        let healed_path = store
            .transcript_path("sub_healed_utf8")
            .expect("healed path");
        let mut crash_bytes = br#"{"seq":0,"t":""#.to_vec();
        crash_bytes.extend_from_slice(&[0xE9, 0x81]);
        fs::write(&healed_path, &crash_bytes).expect("write mid-codepoint crash tail");

        store
            .append_event(
                "sub_healed_utf8",
                &json!({"seq": 1, "msg": "healed_after_utf8_crash"}),
            )
            .expect("append healed event");
        let healed_len = fs::metadata(&healed_path).expect("meta").len();

        let full = store
            .read_bounded("sub_healed_utf8", 4_096)
            .expect("read_bounded healed");
        assert!(!full.truncated);
        assert!(full.content.contains('\u{FFFD}'));
        let lines: Vec<&str> = full.content.lines().collect();
        assert_eq!(lines.len(), 2);
        let second_ev: Value =
            serde_json::from_str(lines[1]).expect("healed second JSONL line must parse");
        assert_eq!(second_ev["seq"], json!(1));
        assert_eq!(second_ev["msg"], json!("healed_after_utf8_crash"));

        // Paginated read with boundary splitting between 0xE9 and 0x81 must recover line 2 and terminate.
        let mut offset = 0u64;
        let mut combined = String::new();
        let mut pages = 0usize;
        loop {
            pages += 1;
            assert!(
                pages <= 16,
                "pagination over healed mid-UTF-8 crash tail must terminate"
            );
            let page = store
                .read_range_bounded("sub_healed_utf8", offset, crash_bytes.len() - 1)
                .expect("paginated healed read");
            assert!(
                page.next_offset_bytes > offset || page.eof,
                "next_offset_bytes must strictly advance on healed tail"
            );
            combined.push_str(&page.content);
            offset = page.next_offset_bytes;
            if page.eof {
                break;
            }
        }
        assert_eq!(offset, healed_len);
        assert!(combined.contains("healed_after_utf8_crash"));
        let combined_lines: Vec<&str> = combined.lines().collect();
        assert_eq!(combined_lines.len(), 2);
        let parsed_line2: Value =
            serde_json::from_str(combined_lines[1]).expect("paginated healed line 2 must parse");
        assert_eq!(parsed_line2["seq"], json!(1));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn r2_p2_2_policy_path_parity_and_verifier_compute_workspace_env_validation() {
        let forbidden_targets = [
            "local:///etc/passwd",
            "local://Users/demo/a.tif",
            "local://C:/Windows/win.ini",
            "local://scratch/CON.tif",
            "Users/demo/a.tif",
            "scratch/CON.tif",
            "file:///etc/passwd",
        ];

        for bad_target in forbidden_targets {
            assert!(
                matches!(
                    SubagentToolPolicy::authorize_tool_call(
                        SubagentRole::Scout,
                        0,
                        8,
                        "workspace_fs",
                        &json!({"op": "scan", "path": bad_target}),
                        None,
                        false
                    ),
                    ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::OperationNotAllowed,
                        ..
                    }
                ),
                "scout workspace_fs must reject `{bad_target}`"
            );
            assert!(
                matches!(
                    SubagentToolPolicy::authorize_tool_call(
                        SubagentRole::Verifier,
                        0,
                        6,
                        "workspace_fs",
                        &json!({"op": "read_range", "path": bad_target}),
                        None,
                        false
                    ),
                    ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::OperationNotAllowed,
                        ..
                    }
                ),
                "verifier workspace_fs must reject `{bad_target}`"
            );
            assert!(
                matches!(
                    SubagentToolPolicy::authorize_tool_call(
                        SubagentRole::Verifier,
                        1,
                        6,
                        "geo_compute",
                        &json!({
                            "script_rel_path": "scripts/verify_coh.py",
                            "readonly_verify": true,
                            "target": "local",
                            "input_mounts": [bad_target]
                        }),
                        None,
                        false
                    ),
                    ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::WriteOrRemoteComputeForbidden,
                        ..
                    }
                ),
                "verifier geo_compute input_mounts must reject `{bad_target}`"
            );
        }

        // Valid workspace_id, env_name, and mount alias are accepted.
        assert_eq!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                1,
                6,
                "geo_compute",
                &json!({
                    "workspace_id": "ws_insar_01",
                    "env_name": "geo-py-311",
                    "script_rel_path": "scripts/verify_coh.py",
                    "readonly_verify": true,
                    "target": "local",
                    "input_mounts": ["raw_sar"]
                }),
                None,
                false
            ),
            ToolAuthorizationDecision::Allow
        );

        let oversized_ws = "w".repeat(129);
        let oversized_env = "e".repeat(129);
        let bad_workspace_ids = [
            "",
            "   ",
            "../escape",
            "a/b",
            r"a\b",
            "ws\nid",
            "ws\x00id",
            oversized_ws.as_str(),
        ];
        for bad_ws in bad_workspace_ids {
            let payload = json!({
                "workspace_id": bad_ws,
                "script_rel_path": "scripts/verify_coh.py",
                "readonly_verify": true,
                "target": "local"
            });
            assert!(
                VerifierReadonlyComputeRequest::parse_and_validate(&payload).is_err(),
                "expected bad workspace_id `{bad_ws:?}` rejected"
            );
            assert!(matches!(
                SubagentToolPolicy::authorize_tool_call(
                    SubagentRole::Verifier,
                    1,
                    6,
                    "geo_compute",
                    &payload,
                    None,
                    false
                ),
                ToolAuthorizationDecision::Deny {
                    reason: ToolDenialReason::WriteOrRemoteComputeForbidden,
                    ..
                }
            ));
        }

        let bad_env_names = [
            "geo\nenv",
            "geo\r\nenv",
            "geo\x00env",
            oversized_env.as_str(),
        ];
        for bad_env in bad_env_names {
            let payload = json!({
                "workspace_id": "ws_insar_01",
                "env_name": bad_env,
                "script_rel_path": "scripts/verify_coh.py",
                "readonly_verify": true,
                "target": "local"
            });
            assert!(
                VerifierReadonlyComputeRequest::parse_and_validate(&payload).is_err(),
                "expected bad env_name `{bad_env:?}` rejected"
            );
            assert!(matches!(
                SubagentToolPolicy::authorize_tool_call(
                    SubagentRole::Verifier,
                    1,
                    6,
                    "geo_compute",
                    &payload,
                    None,
                    false
                ),
                ToolAuthorizationDecision::Deny {
                    reason: ToolDenialReason::WriteOrRemoteComputeForbidden,
                    ..
                }
            ));
        }
    }

    #[test]
    fn codex_p2_blind_prompt_preserves_acceptance_criteria_and_reports_clipped_excerpts() {
        // 1. 32 long criteria (~500 chars each = ~16,000 chars > MAX_BLIND_PROMPT_CHARS)
        //    MUST be rejected rather than silently truncated.
        let oversized_criteria: Vec<String> = (1..=32)
            .map(|i| format!("CRIT_{i:02}: {}", "x".repeat(480)))
            .collect();
        let oversized_brief = VerifierBrief {
            acceptance_criteria: oversized_criteria,
            evidence_handle_uris: vec!["local://scratch/coherence.tif".into()],
            script_excerpt: None,
            lineage_excerpt: None,
            metrics_summary: Value::Null,
        };
        assert!(matches!(
            oversized_brief.validate(),
            Err(SubagentError::InvalidBrief {
                field: "acceptance_criteria",
                ..
            })
        ));
        assert!(matches!(
            oversized_brief.build_blind_prompt(),
            Err(SubagentError::InvalidBrief {
                field: "acceptance_criteria",
                ..
            })
        ));

        // 2. Moderate criteria + evidence handles + huge script/lineage excerpts MUST
        //    preserve 100% of criteria and evidence handles while explicitly noting
        //    clipped optional excerpts and staying within MAX_BLIND_PROMPT_CHARS.
        let moderate_criteria: Vec<String> = (1..=6)
            .map(|i| format!("CHECK_{i:02}: Verify physical invariant #{i} holds across AOI."))
            .collect();
        let handles = vec![
            "local://scratch/coherence.tif".to_owned(),
            "stac://asf/S1A_IW_SLC_001".to_owned(),
            format!("blob:sha256:{}", sample_sha256()),
        ];
        let huge_script = format!("def verify():\n{}\n", "    x = 1\n".repeat(900));
        let huge_lineage = format!("lineage:\n{}\n", "step -> ok\n".repeat(900));
        let moderate_brief = VerifierBrief {
            acceptance_criteria: moderate_criteria.clone(),
            evidence_handle_uris: handles.clone(),
            script_excerpt: Some(huge_script),
            lineage_excerpt: Some(huge_lineage),
            metrics_summary: json!({"coherence_mean": 0.71, "valid_fraction": 0.98}),
        };
        let prompt = moderate_brief
            .build_blind_prompt()
            .expect("moderate brief must succeed");
        assert!(
            prompt.chars().count() <= MAX_BLIND_PROMPT_CHARS,
            "prompt exceeded MAX_BLIND_PROMPT_CHARS: {}",
            prompt.chars().count()
        );
        for c in &moderate_criteria {
            assert!(
                prompt.contains(c),
                "acceptance criterion was dropped or truncated: {c}"
            );
        }
        for h in &handles {
            assert!(prompt.contains(h), "evidence handle was dropped: {h}");
        }
        assert!(prompt.contains("coherence_mean"));
        assert!(prompt.contains("[omitted "));
        assert!(prompt.contains(" chars due to blind prompt budget]"));
        assert!(run::safe_value(&Value::String(prompt)).is_ok());
    }

    #[test]
    fn codex_p2_utf8_pagination_rejects_sub_codepoint_limits_and_terminates_losslessly() {
        let ws = temp_workspace("codex-p2-utf8-page");
        let store = SubagentTranscriptStore::new(&ws);
        let path = store.transcript_path("sub_cjk_page").expect("path");
        fs::write(&path, "遥感🛰️测量").expect("write raw utf8");

        // Sub-codepoint limits (0, 1, 2, 3) MUST fail explicitly with InvalidReadLimit
        // instead of returning a non-advancing cursor.
        for bad_limit in [0usize, 1, 2, 3] {
            assert!(
                matches!(
                    store.read_range_bounded("sub_cjk_page", 0, bad_limit),
                    Err(SubagentError::InvalidReadLimit {
                        max_bytes,
                        min_bytes: MIN_TRANSCRIPT_READ_BYTES
                    }) if max_bytes == bad_limit
                ),
                "expected InvalidReadLimit for max_bytes={bad_limit}"
            );
        }

        // Minimum valid page size (4 bytes) paginates 3-byte CJK + 4-byte emoji +
        // 3-byte variation selector losslessly with strictly advancing cursors.
        let mut offset = 0u64;
        let mut collected = String::new();
        let mut pages = 0usize;
        loop {
            pages += 1;
            assert!(pages <= 16, "pagination must terminate");
            let page = store
                .read_range_bounded("sub_cjk_page", offset, MIN_TRANSCRIPT_READ_BYTES)
                .expect("4-byte page read");
            assert!(
                page.next_offset_bytes > offset || page.eof,
                "cursor must strictly advance on page {pages}"
            );
            assert!(page.bytes_read <= MIN_TRANSCRIPT_READ_BYTES);
            collected.push_str(&page.content);
            offset = page.next_offset_bytes;
            if page.eof {
                break;
            }
        }
        assert_eq!(collected, "遥感🛰️测量");
        assert_eq!(offset, "遥感🛰️测量".len() as u64);

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn p2_2_slurm_scheme_handles_accepted_and_malformed_rejected() {
        let valid = "slurm://earth-hpc/gpfs/sar_archive/track042";
        assert!(is_safe_artifact_handle_token(valid));
        assert_eq!(
            validate_evidence_handle_uri(valid).expect("valid slurm handle"),
            valid
        );

        for invalid in [
            "slurm://localhost/gpfs/sar_archive/track042",
            "slurm://-badcluster/gpfs/sar_archive/track042",
            "slurm://earth-hpc",
            "slurm://earth-hpc/",
            "slurm://earth-hpc/gpfs/../secret",
            "slurm://earth-hpc/gpfs/-flag/file.tif",
            "slurm://earth-hpc/gpfs/.ssh/id_rsa",
            "slurm://earth-hpc/gpfs/a;id",
        ] {
            assert!(
                !is_safe_artifact_handle_token(invalid),
                "expected is_safe_artifact_handle_token to reject {invalid}"
            );
            assert!(
                validate_evidence_handle_uri(invalid).is_err(),
                "expected validate_evidence_handle_uri to reject {invalid}"
            );
        }
    }
}
