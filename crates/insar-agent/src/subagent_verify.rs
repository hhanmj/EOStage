//! Isolated Dual-Core Scientific Subagent Primitives (`Scout` & `Verifier`).
//!
//! Provides host-enforced isolation contracts for read-only exploratory scouts
//! and blind-context scientific verifiers:
//! - Hard depth=1 nesting cap and concurrency cap (zero nested subagent spawning).
//! - Context isolation (`ScoutBrief` with at most one optional skill; blind
//!   `VerifierBrief` with zero parent reasoning or conclusion drafts).
//! - Strict per-role tool allowlist with final-step tool stripping and parent
//!   permission subset intersection (anti-privilege-escalation).
//! - Hierarchical pure-Rust parent->child cancellation (`SubagentCancelToken`).
//! - Adaptive wave-hold batching (`WaveHoldPolicy` + `SubagentWaveBatcher`).
//! - Standardized `SubagentReport` with 2,000-char UTF-8 truncation, monotonic
//!   upward `web_tainted` propagation, and symlink-safe JSONL transcript storage.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::history;
use crate::run::{self, RunError};

/// Hard maximum nesting depth for subagent spawning (parent depth 0 -> child depth 1).
pub const HARD_MAX_SUBAGENT_DEPTH: u8 = 1;
/// Hard maximum concurrent subagents per fan-out wave.
pub const HARD_MAX_SUBAGENT_CONCURRENCY: usize = 4;
/// Maximum UTF-8 character count preserved in a `SubagentReport::summary`.
pub const MAX_SUBAGENT_SUMMARY_CHARS: usize = 2_000;
/// Maximum UTF-8 character count preserved in a `MergedWaveReport::compact_summary`.
pub const MAX_MERGED_WAVE_SUMMARY_CHARS: usize = 4_000;
/// Maximum bytes read back from a stored subagent JSONL transcript in one call.
pub const MAX_TRANSCRIPT_READ_BYTES: usize = 65_536;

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

fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let flat: String = raw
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

fn sanitize_multiline_bounded(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect();
    let scrubbed = history::outbound_text(cleaned.trim());
    truncate_chars_utf8(&scrubbed, max_chars)
}

/// Validates a safe single-skill identifier (`[A-Za-z0-9._-]`, non-empty, no traversal).
pub fn validate_skill_name(raw: &str) -> Result<String, SubagentError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_SKILL_NAME_LEN
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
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

/// Validates a subagent identifier (`[A-Za-z0-9._-]`, non-empty, no path traversal).
pub fn validate_subagent_id(raw: &str) -> Result<String, SubagentError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_SUBAGENT_ID_LEN
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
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

fn has_encoded_traversal_or_control(input: &str) -> bool {
    let lower = input.to_ascii_lowercase();
    lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") || lower.contains("%00")
}

fn has_windows_drive_prefix(input: &str) -> bool {
    let bytes = input.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// Validates an evidence handle URI or workspace-relative path for `VerifierBrief`
/// and `SubagentReport`.
///
/// Accepts:
/// - `stac://...`, `local://...`, `agent://...`, `s3://...`, `gee://...`, `https://...`
/// - `blob:sha256:<hex>`
/// - clean workspace-relative paths without leading `/`, drive letters, or `..`
///
/// Rejects raw host paths (`/Users/<user>/...`, `/home/<user>/...`, `C:\...`, `file://...`),
/// path traversal (`..`, `%2e%2e`), control characters, and credential-bearing URLs.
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
    if has_encoded_traversal_or_control(trimmed) {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: trimmed.to_owned(),
            reason: "handle URI contains percent-encoded traversal or separator",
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
    if trimmed.contains("/Users/") || trimmed.contains("/home/") || trimmed.contains("/var/") {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: trimmed.to_owned(),
            reason: "raw host path segment detected",
        });
    }

    if let Some(digest) = trimmed.strip_prefix("blob:sha256:") {
        if digest.len() < 16 || digest.len() > 128 || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "blob:sha256 handle must contain a valid hex digest",
            });
        }
        return Ok(trimmed.to_owned());
    }

    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let scheme_lower = scheme.to_ascii_lowercase();
        if !matches!(
            scheme_lower.as_str(),
            "stac" | "local" | "agent" | "s3" | "gee" | "https"
        ) {
            return Err(SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "unsupported handle URI scheme",
            });
        }
        if rest.is_empty() || rest.starts_with('/') {
            return Err(SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "handle URI body is empty or starts with raw root slash",
            });
        }
        if rest
            .split('/')
            .any(|seg| seg.is_empty() || seg == ".." || seg == ".")
        {
            return Err(SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "handle URI contains empty or path traversal segment",
            });
        }
        if rest.contains(['?', '#', '@']) {
            return Err(SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "handle URI must not contain query, fragment, or userinfo credentials",
            });
        }
        // Validate the URI body (`rest`) rather than `trimmed` because `run::safe_value`
        // only exempts `http://` and `https://` before rejecting `:/`, whereas the
        // allowlisted handle schemes (`stac://`, `local://`, `agent://`, `s3://`, `gee://`)
        // are explicitly vetted above.
        run::safe_value(&Value::String(rest.to_owned())).map_err(|_| {
            SubagentError::InvalidEvidenceHandle {
                uri: trimmed.to_owned(),
                reason: "handle URI rejected by outbound safety validator",
            }
        })?;
        return Ok(trimmed.to_owned());
    }

    // Workspace-relative path: must not contain ':' (unknown scheme / drive) or traversal.
    if trimmed.contains(':') {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: trimmed.to_owned(),
            reason: "unknown URI scheme or colon in relative path",
        });
    }
    if trimmed
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(SubagentError::InvalidEvidenceHandle {
            uri: trimmed.to_owned(),
            reason: "relative path contains empty or traversal segments",
        });
    }
    run::safe_value(&Value::String(trimmed.to_owned())).map_err(|_| {
        SubagentError::InvalidEvidenceHandle {
            uri: trimmed.to_owned(),
            reason: "relative handle rejected by outbound safety validator",
        }
    })?;
    Ok(trimmed.to_owned())
}

/// Scoped, zero-parent-history brief for a read-only `Scout` subagent.
///
/// Enforces anti-fanout-tax isolation: carries at most ONE explicitly named
/// optional skill and zero parent conversation history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
            format!("- objective: {}", sanitize_single_line(&self.objective, MAX_BRIEF_OBJECTIVE_CHARS)),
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

/// Strict blind-context brief for an independent `Verifier` subagent.
///
/// Structurally excludes any parent reasoning, chain-of-thought, or conclusion
/// draft fields so verification cannot inherit confirmation bias from the parent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

impl VerifierBrief {
    /// Validates all blind-context invariants:
    /// - At least one non-empty acceptance criterion.
    /// - Every `evidence_handle_uris` entry passes strict handle validation (no raw host paths or `..`).
    /// - `metrics_summary` passes `run::safe_value`.
    pub fn validate(&self) -> Result<(), SubagentError> {
        let has_criterion = self
            .acceptance_criteria
            .iter()
            .any(|c| !c.trim().is_empty());
        if !has_criterion {
            return Err(SubagentError::InvalidBrief {
                field: "acceptance_criteria",
                reason: "at least one acceptance criterion is required",
            });
        }
        if self.evidence_handle_uris.len() > MAX_HANDLE_URIS_COUNT {
            return Err(SubagentError::InvalidBrief {
                field: "evidence_handle_uris",
                reason: "evidence handle count exceeds maximum limit",
            });
        }
        for uri in &self.evidence_handle_uris {
            validate_evidence_handle_uri(uri)?;
        }
        run::safe_value(&self.metrics_summary)?;
        Ok(())
    }

    /// Produces a deterministic, scrubbed, bounded prompt with an explicit
    /// blind-audit preamble. Fails closed if any evidence handle or metric
    /// payload violates isolation rules.
    pub fn build_blind_prompt(&self) -> Result<String, SubagentError> {
        self.validate()?;
        let safe_metrics = run::safe_value(&self.metrics_summary)?;
        let mut sections = Vec::new();
        sections.push("## Independent Blind-Context Verification Brief".to_owned());
        sections.push(
            "BLIND-AUDIT PREAMBLE: You have zero access to parent reasoning, chain-of-thought, or draft conclusions. Evaluate every acceptance criterion strictly from the validated evidence handles, excerpts, and metrics below. Emit a structured verdict (pass | warn | fail) grounded solely in verifiable artifacts."
                .to_owned(),
        );

        let criteria: Vec<String> = self
            .acceptance_criteria
            .iter()
            .map(|c| sanitize_single_line(c, MAX_CRITERION_CHARS))
            .filter(|c| !c.is_empty())
            .take(MAX_CRITERIA_COUNT)
            .enumerate()
            .map(|(i, c)| format!("{}. {c}", i + 1))
            .collect();
        sections.push(format!("### Acceptance Criteria\n{}", criteria.join("\n")));

        if !self.evidence_handle_uris.is_empty() {
            let handles: Vec<String> = self
                .evidence_handle_uris
                .iter()
                .map(|u| format!("- {}", u.trim()))
                .collect();
            sections.push(format!("### Evidence Handles\n{}", handles.join("\n")));
        }

        if let Some(ref script) = self.script_excerpt {
            let clean = sanitize_multiline_bounded(script, MAX_VERIFIER_EXCERPT_CHARS);
            if !clean.is_empty() {
                sections.push(format!("### Script Excerpt\n```\n{clean}\n```"));
            }
        }

        if let Some(ref lineage) = self.lineage_excerpt {
            let clean = sanitize_multiline_bounded(lineage, MAX_VERIFIER_EXCERPT_CHARS);
            if !clean.is_empty() {
                sections.push(format!("### Lineage Excerpt\n{clean}"));
            }
        }

        if !safe_metrics.is_null() {
            let metrics_text =
                sanitize_multiline_bounded(&safe_metrics.to_string(), MAX_VERIFIER_EXCERPT_CHARS);
            if !metrics_text.is_empty() {
                sections.push(format!("### Metrics Summary\n```json\n{metrics_text}\n```"));
            }
        }

        let joined = sections.join("\n\n");
        Ok(truncate_chars_utf8(&joined, MAX_BLIND_PROMPT_CHARS))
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
    /// Tool is allowed only for specific read-only `op` values.
    OperationNotAllowed,
    /// `geo_compute` call attempted writes or non-local compute target.
    WriteOrRemoteComputeForbidden,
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

/// Stateless host policy enforcing strict role allowlists, final-step tool
/// stripping, and parent permission subset intersection.
pub struct SubagentToolPolicy;

impl SubagentToolPolicy {
    /// Authorizes a single tool call attempted by a subagent at `step_index`.
    ///
    /// Invariants enforced in order:
    /// 1. Final-step stripping: `step_index + 1 >= max_steps` denies all tools.
    /// 2. Nested spawning block: `subagent_verify` is permanently denied.
    /// 3. Role-specific strict read-only allowlist and argument checks.
    /// 4. Parent permission subset intersection: if `parent_allowed_tools` is
    ///    `Some(set)`, `tool_name` MUST also exist in `set`.
    ///
    /// `current_tainted` is tracked for audit parity; because subagents never
    /// receive write, transfer, or remote-compute capabilities, taint cannot
    /// escalate inside a subagent and propagates monotonically upward to the
    /// parent's confirmation gate via [`propagate_taint_to_parent`].
    pub fn authorize_tool_call(
        role: SubagentRole,
        step_index: u32,
        max_steps: u32,
        tool_name: &str,
        args: &Value,
        parent_allowed_tools: Option<&BTreeSet<String>>,
        current_tainted: bool,
    ) -> ToolAuthorizationDecision {
        let _ = current_tainted;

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
            SubagentRole::Verifier => Self::authorize_verifier(tool_name, args),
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
                if matches!(op, Some("scan" | "read_range")) {
                    ToolAuthorizationDecision::Allow
                } else {
                    ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::OperationNotAllowed,
                        detail: format!(
                            "scout workspace_fs allows only `scan` or `read_range`, got {:?}",
                            op
                        ),
                    }
                }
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

    fn authorize_verifier(tool_name: &str, args: &Value) -> ToolAuthorizationDecision {
        match tool_name {
            "geo_inspect" => ToolAuthorizationDecision::Allow,
            "workspace_fs" => {
                let op = args.get("op").and_then(Value::as_str);
                if op == Some("read_range") {
                    ToolAuthorizationDecision::Allow
                } else {
                    ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::OperationNotAllowed,
                        detail: format!(
                            "verifier workspace_fs allows only `read_range`, got {:?}",
                            op
                        ),
                    }
                }
            }
            "geo_compute" => {
                let readonly_verify = args
                    .get("readonly_verify")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let target_ok = match args.get("target") {
                    None | Some(Value::Null) => true,
                    Some(Value::String(t)) => t == "local",
                    _ => false,
                };
                let write_requested = args
                    .get("write_outputs")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || args
                        .get("allow_writes")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                if readonly_verify && target_ok && !write_requested {
                    ToolAuthorizationDecision::Allow
                } else {
                    ToolAuthorizationDecision::Deny {
                        reason: ToolDenialReason::WriteOrRemoteComputeForbidden,
                        detail: "verifier geo_compute requires readonly_verify=true and local target with zero writes".to_owned(),
                    }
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
/// Cancelling a parent immediately cancels all children and grandchildren.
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
    /// cancelled, the returned child starts in the cancelled state.
    pub fn child(&self) -> Self {
        let child_node = Arc::new(CancelNode {
            cancelled: AtomicBool::new(self.is_cancelled()),
            children: Mutex::new(Vec::new()),
        });
        if let Ok(mut guard) = self.node.children.lock() {
            guard.retain(|w| w.strong_count() > 0);
            guard.push(Arc::downgrade(&child_node));
        }
        // Guard against concurrent parent cancellation between creation and push.
        if self.is_cancelled() {
            child_node.cancelled.store(true, Ordering::SeqCst);
        }
        Self { node: child_node }
    }

    /// Cancels this token and recursively cascades cancellation to all
    /// descendant tokens.
    pub fn cancel(&self) {
        cancel_node_recursive(&self.node);
    }

    /// Returns `true` if this token (or any ancestor) has been cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.node.cancelled.load(Ordering::SeqCst)
    }
}

fn cancel_node_recursive(node: &Arc<CancelNode>) {
    node.cancelled.store(true, Ordering::SeqCst);
    let live_children: Vec<Arc<CancelNode>> = match node.children.lock() {
        Ok(mut guard) => {
            let mut live = Vec::with_capacity(guard.len());
            guard.retain(|weak| match weak.upgrade() {
                Some(arc) => {
                    live.push(arc);
                    true
                }
                None => false,
            });
            live
        }
        Err(_) => Vec::new(),
    };
    for child in live_children {
        cancel_node_recursive(&child);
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
pub struct SubagentFinding {
    pub code: String,
    pub severity: FindingSeverity,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_ref: Option<String>,
}

/// Resource accounting recorded for a completed or aborted subagent run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub steps_executed: u32,
    pub elapsed_ms: u64,
}

/// Standardized, bounded report returned by a subagent to its parent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

impl SubagentReport {
    /// Constructs a validated, outbound-scrubbed, length-bounded `SubagentReport`.
    ///
    /// Enforces:
    /// - `subagent_id` safe identifier grammar (`[A-Za-z0-9._-]`).
    /// - `Scout` role ALWAYS produces `VerificationVerdict::NotApplicable`.
    /// - `summary` scrubbed via `history::outbound_text` and UTF-8 char-boundary
    ///   capped to `MAX_SUBAGENT_SUMMARY_CHARS` (2,000 chars).
    /// - `evidence_handle_uris` and finding `evidence_ref` validated against raw host paths.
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
        let scrubbed_summary = history::outbound_text(summary.as_ref().trim());
        let capped_summary = truncate_chars_utf8(&scrubbed_summary, MAX_SUBAGENT_SUMMARY_CHARS);

        let mut clean_handles = Vec::with_capacity(evidence_handle_uris.len());
        for uri in evidence_handle_uris.into_iter().take(MAX_HANDLE_URIS_COUNT) {
            clean_handles.push(validate_evidence_handle_uri(&uri)?);
        }

        let mut clean_findings = Vec::with_capacity(findings.len());
        for f in findings {
            let code = sanitize_single_line(&f.code, MAX_FINDING_CODE_CHARS);
            let message = sanitize_single_line(&f.message, MAX_FINDING_MESSAGE_CHARS);
            let evidence_ref = match f.evidence_ref {
                Some(ref r) if !r.trim().is_empty() => Some(validate_evidence_handle_uri(r)?),
                _ => None,
            };
            clean_findings.push(SubagentFinding {
                code,
                severity: f.severity,
                message,
                evidence_ref,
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
    /// `web_tainted` OR-fold and bounded UTF-8 summary.
    pub fn merge(self) -> MergedWaveReport {
        let mut completed_count = 0usize;
        let mut failed_or_aborted_count = 0usize;
        let mut web_tainted = false;
        let mut aggregate_verdict = VerificationVerdict::NotApplicable;
        let mut total_usage = SubagentUsage::default();
        let mut summary_lines = Vec::with_capacity(self.reports.len());

        for r in &self.reports {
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

        let compact_raw = history::outbound_text(&summary_lines.join("\n"));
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

    /// Resolves and verifies `<workspace_root>/.eostage/subagents/<subagent_id>.jsonl`
    /// without following symlinks inside the workspace tree (compatible with macOS
    /// `/tmp -> /private/tmp` ancestor symlinks via canonicalizing `workspace_root`).
    pub fn transcript_path(&self, subagent_id: &str) -> Result<PathBuf, SubagentError> {
        let valid_id = validate_subagent_id(subagent_id)?;
        let canon_root = fs::canonicalize(&self.workspace_root)?;
        if !canon_root.is_dir() {
            return Err(SubagentError::UnsafeTranscriptPath);
        }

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
    pub fn append_event(&self, subagent_id: &str, event: &Value) -> Result<String, SubagentError> {
        let valid_id = validate_subagent_id(subagent_id)?;
        let safe_event = run::safe_value(event)?;
        let path = self.transcript_path(&valid_id)?;
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        serde_json::to_writer(&mut file, &safe_event)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        Ok(format!("agent://{valid_id}.jsonl"))
    }

    /// Atomically writes a complete sequence of `safe_value`-validated JSONL events
    /// via a sibling temporary file + `rename`.
    pub fn write_events_atomic(
        &self,
        subagent_id: &str,
        events: &[Value],
    ) -> Result<String, SubagentError> {
        let valid_id = validate_subagent_id(subagent_id)?;
        let mut safe_events = Vec::with_capacity(events.len());
        for ev in events {
            safe_events.push(run::safe_value(ev)?);
        }
        let target = self.transcript_path(&valid_id)?;
        let parent = target.parent().ok_or(SubagentError::UnsafeTranscriptPath)?;
        let tmp_path = parent.join(format!("{valid_id}.jsonl.tmp.{}", std::process::id()));
        reject_symlink_file(&tmp_path)?;

        {
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp_path)?;
            for ev in &safe_events {
                serde_json::to_writer(&mut file, ev)?;
                file.write_all(b"\n")?;
            }
            file.sync_all()?;
        }

        // Re-check target immediately before rename to guard against symlink swap.
        reject_symlink_file(&target)?;
        fs::rename(&tmp_path, &target)?;
        Ok(format!("agent://{valid_id}.jsonl"))
    }

    /// Reads at most `min(max_bytes, MAX_TRANSCRIPT_READ_BYTES)` bytes from the
    /// stored JSONL transcript, clipping cleanly on a valid UTF-8 boundary.
    pub fn read_bounded(
        &self,
        subagent_id: &str,
        max_bytes: usize,
    ) -> Result<BoundedTranscriptRead, SubagentError> {
        let valid_id = validate_subagent_id(subagent_id)?;
        let path = self.transcript_path(&valid_id)?;
        let limit = max_bytes.min(MAX_TRANSCRIPT_READ_BYTES);

        let file = File::open(&path)?;
        let mut buf = Vec::with_capacity(limit.min(8_192));
        file.take(limit as u64 + 1).read_to_end(&mut buf)?;

        let truncated = buf.len() > limit;
        let slice = if truncated { &buf[..limit] } else { &buf[..] };
        let content = utf8_prefix_within_bytes(slice, limit).to_owned();
        let bytes_read = content.len();

        Ok(BoundedTranscriptRead {
            handle: format!("agent://{valid_id}.jsonl"),
            content,
            bytes_read,
            truncated,
        })
    }
}

fn ensure_non_symlink_dir(dir: &Path) -> Result<(), SubagentError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(SubagentError::UnsafeTranscriptPath);
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(dir)?;
            Ok(())
        }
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

fn utf8_prefix_within_bytes(bytes: &[u8], max_bytes: usize) -> &str {
    let mut end = bytes.len().min(max_bytes);
    while end > 0 && std::str::from_utf8(&bytes[..end]).is_err() {
        end -= 1;
    }
    std::str::from_utf8(&bytes[..end]).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::AtomicU64;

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

        // Parent (depth 0) may spawn a depth-1 child.
        assert!(validate_spawn_depth(0, 1).is_ok());
        // Depth >= 1 is ALWAYS rejected, even if caller passes max_depth > 1.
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
                &json!({"readonly_verify": true, "target": "local"}),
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
                "workspace_fs",
                &json!({"op": "delete", "path": "scratch/out.txt"}),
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
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Scout,
                0,
                8,
                "unknown_tool",
                &json!({}),
                None,
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::ToolNotInRoleAllowlist,
                ..
            }
        ));
    }

    #[test]
    fn verifier_allowlist_enforces_local_readonly_verify_only() {
        assert_eq!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                0,
                6,
                "geo_inspect",
                &json!({}),
                None,
                false
            ),
            ToolAuthorizationDecision::Allow
        );
        assert_eq!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                0,
                6,
                "workspace_fs",
                &json!({"op": "read_range"}),
                None,
                false
            ),
            ToolAuthorizationDecision::Allow
        );
        // geo_compute with readonly_verify=true and omitted or "local" target is allowed.
        assert_eq!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                1,
                6,
                "geo_compute",
                &json!({"readonly_verify": true, "target": "local"}),
                None,
                false
            ),
            ToolAuthorizationDecision::Allow
        );
        assert_eq!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                1,
                6,
                "geo_compute",
                &json!({"readonly_verify": true}),
                None,
                false
            ),
            ToolAuthorizationDecision::Allow
        );

        // Missing readonly_verify or remote target is denied.
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                1,
                6,
                "geo_compute",
                &json!({"target": "local"}),
                None,
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::WriteOrRemoteComputeForbidden,
                ..
            }
        ));
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                1,
                6,
                "geo_compute",
                &json!({"readonly_verify": true, "target": "remote"}),
                None,
                false
            ),
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::WriteOrRemoteComputeForbidden,
                ..
            }
        ));
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                1,
                6,
                "workspace_fs",
                &json!({"op": "scan"}),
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
                SubagentRole::Verifier,
                1,
                6,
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
                SubagentRole::Verifier,
                1,
                6,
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
    fn parent_permission_subset_intersection_blocks_privilege_escalation() {
        let mut parent_allowed = BTreeSet::new();
        parent_allowed.insert("geo_inspect".to_owned());

        // Scout wants catalog_discover, which is in Scout's allowlist, but NOT in parent_allowed.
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

        // geo_inspect is in both Scout's allowlist and parent_allowed -> Allow.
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

        // Verifier wants geo_compute(readonly_verify=true), but parent does not allow geo_compute.
        assert!(matches!(
            SubagentToolPolicy::authorize_tool_call(
                SubagentRole::Verifier,
                0,
                6,
                "geo_compute",
                &json!({"readonly_verify": true, "target": "local"}),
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
    fn scout_brief_single_optional_skill_and_verifier_blind_prompt_hygiene() {
        let scout = ScoutBrief::new(
            "Find Sentinel-1 IW SLC bursts near /Users/demo/secret.tif",
            Some([103.5, 31.8, 104.2, 32.4]),
            Some(("2025-01-01".into(), "2025-06-01".into())),
            vec!["Sentinel-1".into(), "NISAR".into()],
            Some("sar_burst_audit".into()),
        )
        .expect("valid scout brief");
        assert!(!scout.objective.contains("/Users/demo"));
        assert_eq!(scout.optional_skill.as_deref(), Some("sar_burst_audit"));
        let scout_prompt = scout.build_prompt();
        assert!(scout_prompt.contains("optional_skill: sar_burst_audit"));
        assert!(!scout_prompt.contains("/Users/demo"));

        // Invalid skill names with traversal are rejected.
        assert!(ScoutBrief::new("Check data", None, None, vec![], Some("../evil".into())).is_err());

        // Valid blind VerifierBrief builds deterministic scrubbed prompt.
        let valid_verifier = VerifierBrief {
            acceptance_criteria: vec![
                "Verify CRS matches EPSG:32648".into(),
                "Confirm coherence mean >= 0.45".into(),
            ],
            evidence_handle_uris: vec![
                "stac://asf/S1A_IW_SLC_001".into(),
                "blob:sha256:0123456789abcdef0123456789abcdef".into(),
                "local://scratch/coherence.tif".into(),
                "scratch/outputs/metrics.json".into(),
            ],
            script_excerpt: Some("print('check /Users/demo/private.tif')".into()),
            lineage_excerpt: Some("step1 -> step2".into()),
            metrics_summary: json!({"coherence_mean": 0.62, "crs": "EPSG:32648"}),
        };
        let blind_prompt = valid_verifier
            .build_blind_prompt()
            .expect("valid blind prompt");
        assert!(blind_prompt.contains("BLIND-AUDIT PREAMBLE"));
        assert!(blind_prompt.contains("stac://asf/S1A_IW_SLC_001"));
        assert!(blind_prompt.contains("blob:sha256:0123456789abcdef0123456789abcdef"));
        assert!(!blind_prompt.contains("/Users/demo/private.tif"));

        // Raw host paths and traversal in evidence_handle_uris MUST be rejected.
        for bad_uri in [
            "/Users/demo/data.tif",
            "C:\\Users\\demo\\data.tif",
            "../secret/data.tif",
            "local://scratch/../escape.tif",
            "file:///tmp/data.tif",
        ] {
            let bad_brief = VerifierBrief {
                acceptance_criteria: vec!["Check output".into()],
                evidence_handle_uris: vec![bad_uri.into()],
                script_excerpt: None,
                lineage_excerpt: None,
                metrics_summary: Value::Null,
            };
            assert!(
                bad_brief.build_blind_prompt().is_err(),
                "expected bad evidence URI `{bad_uri}` to be rejected"
            );
        }
    }

    #[test]
    fn hierarchical_cancel_token_cascades_downward_only() {
        let parent = SubagentCancelToken::new();
        let child_a = parent.child();
        let child_b = parent.child();
        let grandchild_a = child_a.child();

        assert!(!parent.is_cancelled());
        assert!(!child_a.is_cancelled());
        assert!(!child_b.is_cancelled());
        assert!(!grandchild_a.is_cancelled());

        // Cancelling child_a cancels grandchild_a, but NOT parent or sibling child_b.
        child_a.cancel();
        assert!(child_a.is_cancelled());
        assert!(grandchild_a.is_cancelled());
        assert!(!parent.is_cancelled());
        assert!(!child_b.is_cancelled());

        // Cancelling parent immediately cancels child_b and any newly spawned child.
        parent.cancel();
        assert!(parent.is_cancelled());
        assert!(child_b.is_cancelled());
        let late_child = parent.child();
        assert!(late_child.is_cancelled());
    }

    #[test]
    fn wave_hold_clamping_and_batcher_merge() {
        assert_eq!(compute_wave_hold_ms(0), 5_000);
        assert_eq!(compute_wave_hold_ms(12_000), 5_000);
        assert_eq!(compute_wave_hold_ms(40_000), 10_000);
        assert_eq!(compute_wave_hold_ms(60_000), 15_000);
        assert_eq!(compute_wave_hold_ms(200_000), 15_000);

        let r1 = SubagentReport::new(
            "sub_scout_01",
            SubagentRole::Scout,
            SubagentStatus::Completed,
            VerificationVerdict::Pass, // Scout MUST be forced to NotApplicable
            "Found 12 bursts.",
            vec![],
            vec!["stac://asf/burst-1".into()],
            false,
            SubagentUsage {
                input_tokens: 4_000,
                output_tokens: 500,
                steps_executed: 3,
                elapsed_ms: 8_000,
            },
        )
        .expect("scout report");
        assert_eq!(r1.verdict, VerificationVerdict::NotApplicable);

        let r2 = SubagentReport::new(
            "sub_verify_01",
            SubagentRole::Verifier,
            SubagentStatus::Completed,
            VerificationVerdict::Warn,
            "Coherence borderline on 1 burst.",
            vec![SubagentFinding {
                code: "LOW_COH".into(),
                severity: FindingSeverity::Warn,
                message: "Burst 3 coherence 0.31".into(),
                evidence_ref: Some("local://scratch/coh.tif".into()),
            }],
            vec!["local://scratch/coh.tif".into()],
            true,
            SubagentUsage {
                input_tokens: 6_000,
                output_tokens: 700,
                steps_executed: 4,
                elapsed_ms: 14_000,
            },
        )
        .expect("verifier report");

        let mut batcher = SubagentWaveBatcher::new(WaveHoldPolicy::default(), 4);
        batcher.push(r1).expect("push 1");
        batcher.push(r2).expect("push 2");
        assert_eq!(batcher.len(), 2);

        let merged = batcher.merge();
        assert_eq!(merged.report_count, 2);
        assert_eq!(merged.completed_count, 2);
        assert_eq!(merged.failed_or_aborted_count, 0);
        assert!(merged.web_tainted);
        assert_eq!(merged.aggregate_verdict, VerificationVerdict::Warn);
        assert_eq!(merged.total_usage.input_tokens, 10_000);
        assert_eq!(merged.total_usage.output_tokens, 1_200);
        assert_eq!(merged.total_usage.steps_executed, 7);
        assert_eq!(merged.total_usage.elapsed_ms, 14_000);
        assert!(merged.compact_summary.contains("sub_scout_01"));
        assert!(merged.compact_summary.contains("sub_verify_01"));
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

        // One tainted subagent taints the parent.
        assert!(propagate_taint_to_parent(
            &mut parent_tainted,
            &[clean.clone(), tainted]
        ));
        assert!(parent_tainted);

        // Subsequent clean subagents NEVER un-taint the parent.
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
    fn transcript_store_enforces_traversal_symlink_rejection_and_bounded_readback() {
        let ws = temp_workspace("transcript");
        let store = SubagentTranscriptStore::new(&ws);

        // Traversal IDs are rejected.
        for bad_id in ["../escape", "a/b", "sub..id", ".hidden", ""] {
            assert!(
                store.transcript_path(bad_id).is_err(),
                "expected bad id `{bad_id}` to fail"
            );
        }

        // Atomic write + append + bounded read-back.
        let handle = store
            .write_events_atomic(
                "sub_scout_001",
                &[json!({"seq": 0, "kind": "start", "note": "初始化🛰️"})],
            )
            .expect("atomic write");
        assert_eq!(handle, "agent://sub_scout_001.jsonl");

        // Append large payload exceeding 65,536 bytes to verify bounded read-back.
        let big_note = "形变监测".repeat(12_000);
        store
            .append_event(
                "sub_scout_001",
                &json!({"seq": 1, "kind": "result", "note": big_note}),
            )
            .expect("append big event");

        // Requesting more than MAX_TRANSCRIPT_READ_BYTES is clamped to 65,536 bytes.
        let read = store
            .read_bounded("sub_scout_001", MAX_TRANSCRIPT_READ_BYTES * 2)
            .expect("bounded read");
        assert_eq!(read.handle, "agent://sub_scout_001.jsonl");
        assert!(read.truncated);
        assert!(read.bytes_read <= MAX_TRANSCRIPT_READ_BYTES);
        assert!(read.bytes_read > 60_000);

        // Symlink rejection on Unix (including macOS where /tmp -> /private/tmp).
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = temp_workspace("outside");
            let secret = outside.join("secret.jsonl");
            fs::write(&secret, "{\"secret\":true}\n").expect("write outside");

            let subagents_dir = ws.join(".eostage").join("subagents");
            let link_path = subagents_dir.join("sub_symlink.jsonl");
            symlink(&secret, &link_path).expect("create symlink");

            assert!(matches!(
                store.read_bounded("sub_symlink", 1_024),
                Err(SubagentError::UnsafeTranscriptPath)
            ));
            assert!(matches!(
                store.append_event("sub_symlink", &json!({"x": 1})),
                Err(SubagentError::UnsafeTranscriptPath)
            ));

            let _ = fs::remove_dir_all(&outside);
        }

        let _ = fs::remove_dir_all(&ws);
    }
}
