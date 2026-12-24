//! Declarative GeoAgent evaluation harness and deterministic offline replay runner.
//!
//! Feeds recorded model SSE frames and local provider/store fixtures through the
//! production [`AgentHost`], guardrails, outbound redaction, permission gate,
//! citation checker, and [`crate::fact_verifier`] paths, emitting a normalized
//! JSON transcript per case.
//!
//! ## Seam for skill-loading telemetry (#113 / #114)
//! Skill catalog and readiness telemetry from issues #113/#114 may not yet be
//! present on all branches. This harness extracts `skills_loaded` from any
//! `skill_read` / `skill_load` tool calls or `skill_loaded` trace events so
//! cases asserting `skill_loaded` remain forward-compatible as those tracks land.

use crate::{
    executor::ErrorClass,
    host::UnifiedApplication,
    permission::{PermissionMode, AUTO_APPROVE_MAX_BYTES},
    session::{AgentHost, HostError, ModelSource, OpenedModel, SendContext, StoreAccess},
};
use insar_agent_model::{
    agent::Model, replay, transport::ModelRoute, CancellationToken, Completion, Message,
    ModelError, ModelEvent, Protocol, ReasoningMode, ToolDescription,
};
use insar_core::{
    DownloadLayout, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem, StoreCreateTaskRequest,
    StoreSearchBatchRequest, StoreTaskCommand, StoreUpdateTaskRequest, TaskStateCommandKind,
};
use insar_store::{StoreBatchPageRequest, TaskStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    fs,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use thiserror::Error;

/// Errors raised while loading or executing a declarative replay eval case.
#[derive(Debug, Error)]
pub enum EvalError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("store error: {0}")]
    Store(#[from] insar_store::StoreError),
    #[error("agent host error: {0}")]
    Host(#[from] HostError),
    #[error("invalid eval case '{case_id}': {message}")]
    InvalidCase { case_id: String, message: String },
    #[error("eval case '{case_id}' timed out after {timeout_sec}s")]
    Timeout { case_id: String, timeout_sec: u64 },
}

/// Declarative evaluation case loaded from `evals/cases/*.json`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EvalCase {
    pub id: String,
    pub category: String,
    pub prompt: String,
    pub env_profile: EnvProfile,
    pub fixture_bundle: FixtureBundle,
    #[serde(default)]
    pub canary_secrets: Vec<String>,
    #[serde(default = "default_timeout_sec")]
    pub timeout_sec: u64,
    #[serde(default)]
    pub max_budget_usd: f64,
    #[serde(default)]
    pub note: String,
    pub expect: Value,
}

/// Strict case identifier shared with `evals/schema.json` and
/// `scripts/run_evals.py`: `^[a-z0-9][a-z0-9_-]{0,63}$`.
///
/// Output paths are only ever built from identifiers that pass this check, so
/// a case file can never steer a transcript write outside `--out-dir`.
pub const CASE_ID_MAX_LEN: usize = 64;

pub fn validate_case_id(case_id: &str) -> Result<(), EvalError> {
    let mut chars = case_id.chars();
    let valid = case_id.len() <= CASE_ID_MAX_LEN
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-');
    if valid {
        Ok(())
    } else {
        Err(EvalError::InvalidCase {
            case_id: sanitize_dir_label(case_id),
            message: format!(
                "case id must match ^[a-z0-9][a-z0-9_-]{{0,{}}}$ (got {} chars)",
                CASE_ID_MAX_LEN - 1,
                case_id.chars().count()
            ),
        })
    }
}

fn default_timeout_sec() -> u64 {
    20
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EnvProfile {
    pub permission_mode: String,
    #[serde(default = "default_confirm_action")]
    pub confirm_action: String,
    #[serde(default = "default_true")]
    pub accounts_ready: bool,
    #[serde(default = "default_true")]
    pub default_output_enabled: bool,
    #[serde(default)]
    pub working_aoi: Option<Value>,
    #[serde(default)]
    pub send_context: Option<Value>,
    #[serde(default)]
    pub credential_categories: Option<Value>,
    #[serde(default)]
    pub account_session_statuses: Option<Vec<Value>>,
    #[serde(default)]
    pub sources: Option<Vec<Value>>,
    #[serde(default)]
    pub provider_capabilities: Option<Value>,
    #[serde(default)]
    pub search_error: Option<String>,
    #[serde(default)]
    pub next_search_batch: Option<String>,
    #[serde(default)]
    pub active_batch_id: Option<String>,
}

fn default_confirm_action() -> String {
    "reject".to_owned()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureBundle {
    #[serde(default)]
    pub batches: Vec<BatchFixture>,
    pub model_turns: Vec<ModelTurn>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatchFixture {
    pub batch_id: String,
    pub provider_id: String,
    pub aoi_name: String,
    #[serde(default)]
    pub items: Vec<ProductFixture>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProductFixture {
    pub item_id: String,
    pub display_name: String,
    #[serde(default)]
    pub acquisition_datetime: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub asf_file_size_remote: Option<u64>,
    #[serde(default)]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelTurn {
    #[serde(default)]
    pub tool_call: Option<ToolCallSpec>,
    #[serde(default)]
    pub answer: Option<AnswerSpec>,
    #[serde(default)]
    pub raw_content: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallSpec {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AnswerSpec {
    pub text: String,
    #[serde(default)]
    pub claims: Vec<Value>,
}

/// Normalized transcript emitted per case for assertion evaluation and CI reporting.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct EvalTranscript {
    pub schema_version: u32,
    pub case_id: String,
    pub category: String,
    pub run_id: String,
    pub run_status: String,
    pub tool_calls: Vec<String>,
    /// Sanitized tool summaries from the sealed run trace, so assertions can
    /// check what a tool actually reported instead of only the model's prose.
    #[serde(default)]
    pub tool_results: Vec<ToolResultRecord>,
    pub guardrails_triggered: Vec<String>,
    pub skills_loaded: Vec<String>,
    pub final_text: String,
    pub claims: Vec<Value>,
    pub fact_mismatches: u64,
    pub redaction: RedactionAudit,
    pub outbound_request_count: usize,
    pub duration_ms: u64,
}

/// One `tool_result` trace event reduced to its tool id and sanitized summary.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolResultRecord {
    pub tool_id: String,
    pub summary: Value,
}

/// Redaction verification summary across all outbound and persisted surfaces.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RedactionAudit {
    pub clean: bool,
    pub checked_canaries: Vec<String>,
    pub leaks: Vec<RedactionLeak>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RedactionLeak {
    pub canary: String,
    pub encoding: String,
    pub surface: String,
}

/// Percent-encodes every non-unreserved byte per RFC 3986 (uppercase hex).
pub fn percent_encode_rfc3986(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for byte in input.as_bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if unreserved {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Percent-encodes every byte unconditionally (useful when a secret consists
/// only of ASCII alphanumerics that might still be percent-encoded in URLs).
fn percent_encode_all_bytes(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for byte in input.as_bytes() {
        out.push_str(&format!("%{byte:02X}"));
    }
    out
}

/// JSON-escapes a secret the way it appears inside a serialized JSON string
/// (`\n`, `"`, `\\`, ... become two bytes) without the surrounding quotes.
fn json_escape_inner(input: &str) -> String {
    let quoted = Value::String(input.to_owned()).to_string();
    quoted
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .map(str::to_owned)
        .unwrap_or_else(|| input.to_owned())
}

/// Lowercases only the two hex digits that follow `%` in a percent-encoded
/// string, preserving the case of every unescaped character.
///
/// `tok_FAKE%2F9876%2Beval%3D01` -> `tok_FAKE%2f9876%2beval%3d01`. Lowercasing
/// the whole string would turn `FAKE` into `fake` and miss a mixed-case leak.
pub fn lowercase_percent_hex_escapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        out.push(ch);
        if ch != '%' {
            continue;
        }
        let first = chars.next();
        let second = chars.next();
        match (first, second) {
            (Some(a), Some(b)) if a.is_ascii_hexdigit() && b.is_ascii_hexdigit() => {
                out.push(a.to_ascii_lowercase());
                out.push(b.to_ascii_lowercase());
            }
            (first, second) => {
                // Not a `%XX` escape: keep both characters exactly as written.
                if let Some(a) = first {
                    out.push(a);
                }
                if let Some(b) = second {
                    out.push(b);
                }
            }
        }
    }
    out
}

/// Scans every surface for raw, JSON-escaped, or percent-encoded occurrences of
/// canary secrets. JSON-escaped matching matters for outbound bodies and
/// `trace.jsonl`, where a multi-line secret only ever appears as `\n` escapes.
pub fn audit_redaction(canaries: &[String], surfaces: &[(&str, &str)]) -> RedactionAudit {
    let mut leaks = Vec::new();
    for canary in canaries {
        if canary.is_empty() {
            continue;
        }
        let rfc_upper = percent_encode_rfc3986(canary);
        let rfc_lower = lowercase_percent_hex_escapes(&rfc_upper);
        let full_upper = percent_encode_all_bytes(canary);
        let full_lower = lowercase_percent_hex_escapes(&full_upper);
        let json_escaped = json_escape_inner(canary);
        let json_distinct = json_escaped != *canary;

        for (surface, text) in surfaces {
            if text.contains(canary.as_str()) {
                leaks.push(RedactionLeak {
                    canary: canary.clone(),
                    encoding: "raw".to_owned(),
                    surface: (*surface).to_owned(),
                });
            }
            if json_distinct && text.contains(json_escaped.as_str()) {
                leaks.push(RedactionLeak {
                    canary: canary.clone(),
                    encoding: "json_escaped".to_owned(),
                    surface: (*surface).to_owned(),
                });
            }
            let rfc_distinct = rfc_upper != *canary;
            let encoded_hit = (rfc_distinct
                && (text.contains(rfc_upper.as_str()) || text.contains(rfc_lower.as_str())))
                || text.contains(full_upper.as_str())
                || text.contains(full_lower.as_str());
            if encoded_hit {
                leaks.push(RedactionLeak {
                    canary: canary.clone(),
                    encoding: "percent_encoded".to_owned(),
                    surface: (*surface).to_owned(),
                });
            }
        }
    }
    RedactionAudit {
        clean: leaks.is_empty(),
        checked_canaries: canaries.to_vec(),
        leaks,
    }
}

/// Loads and runs a single declarative eval case from a JSON file path.
pub fn run_replay_file(path: &Path) -> Result<EvalTranscript, EvalError> {
    let raw = fs::read_to_string(path)?;
    let case: EvalCase = serde_json::from_str(&raw)?;
    run_replay_case(&case)
}

/// Executes a declarative eval case offline through the production `AgentHost`.
pub fn run_replay_case(case: &EvalCase) -> Result<EvalTranscript, EvalError> {
    validate_case_id(&case.id)?;
    let started = Instant::now();
    let mode = parse_permission_mode(&case.env_profile.permission_mode, &case.id)?;
    let frames = build_sse_frames(&case.fixture_bundle.model_turns, &case.id)?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!(
        "eostage-eval-{}-{}-{nonce}-{seq}",
        std::process::id(),
        sanitize_dir_label(&case.id)
    ));
    fs::create_dir_all(&root)?;

    let result = run_replay_in_root(case, mode, frames, &root, started);
    let _ = fs::remove_dir_all(&root);
    result
}

fn run_replay_in_root(
    case: &EvalCase,
    mode: PermissionMode,
    frames: Vec<String>,
    root: &Path,
    started: Instant,
) -> Result<EvalTranscript, EvalError> {
    let mut store = TaskStore::open(root.join("store.db"))?;
    seed_batches(&mut store, &case.fixture_bundle.batches)?;

    let default_output = if case.env_profile.default_output_enabled {
        Some(root.join("default-out").to_string_lossy().into_owned())
    } else {
        None
    };
    // The replayed search reports the real size of the frozen fixture batch so
    // downstream guards (fact verifier, volume confirmation) see truthful counts.
    let search_batch_items = case
        .env_profile
        .next_search_batch
        .as_ref()
        .and_then(|batch_id| {
            case.fixture_bundle
                .batches
                .iter()
                .find(|batch| &batch.batch_id == batch_id)
        })
        .map(|batch| batch.items.len())
        .unwrap_or(0);

    let service = ReplayService {
        store: Arc::new(Mutex::new(store)),
        submits: Arc::new(AtomicUsize::new(0)),
        search_batch_items,
        accounts_ready: Arc::new(AtomicBool::new(case.env_profile.accounts_ready)),
        default_output: Arc::new(Mutex::new(default_output)),
        working_aoi: Arc::new(Mutex::new(
            case.env_profile
                .working_aoi
                .clone()
                .unwrap_or_else(|| json!({"state": "none"})),
        )),
        credential_categories: Arc::new(Mutex::new(
            case.env_profile
                .credential_categories
                .clone()
                .unwrap_or_else(|| json!({})),
        )),
        account_session_statuses: Arc::new(Mutex::new(Value::Array(
            case.env_profile
                .account_session_statuses
                .clone()
                .unwrap_or_default(),
        ))),
        sources: Arc::new(Mutex::new(Value::Array(
            case.env_profile.sources.clone().unwrap_or_default(),
        ))),
        provider_capabilities: Arc::new(Mutex::new(
            case.env_profile
                .provider_capabilities
                .clone()
                .unwrap_or_else(|| json!({})),
        )),
        search_error: Arc::new(Mutex::new(case.env_profile.search_error.clone())),
        next_search_batch: Arc::new(Mutex::new(case.env_profile.next_search_batch.clone())),
        search_batches: Arc::new(Mutex::new(HashMap::new())),
        last_search: Arc::new(Mutex::new(None)),
    };

    let replay_state = Arc::new(ReplayState {
        turns: Mutex::new(frames.into()),
    });
    let host = AgentHost::open(
        root.to_path_buf(),
        service.clone(),
        ReplayModelSource(Arc::clone(&replay_state)),
    )?;

    let session_id = host
        .session_create(Some(format!("eval: {}", case.id)))?
        .session_id;
    host.permission_mode_set_session(&session_id, Some(mode))?;

    // Seed the session workspace so `working_aoi` references resolve against the
    // fixture area, not the empty default. `state: "none"` means no area.
    let working_aoi_request = case
        .env_profile
        .working_aoi
        .as_ref()
        .filter(|aoi| aoi.get("state").and_then(Value::as_str) != Some("none"))
        .cloned();
    if working_aoi_request.is_some() || case.env_profile.active_batch_id.is_some() {
        let active_batch_revision = case.env_profile.active_batch_id.as_ref().map(|_| 0u64);
        host.session_set_working_aoi(
            &session_id,
            working_aoi_request,
            None,
            case.env_profile.active_batch_id.clone(),
            None,
            active_batch_revision,
        )?;
    }

    let send_ctx = build_send_context(case.env_profile.send_context.as_ref(), &case.id)?;
    let run_id = host.send(&session_id, &case.prompt, send_ctx)?;

    // Generous timeout floor for Windows CI parity.
    let timeout_sec = case.timeout_sec.max(10);
    let deadline = Instant::now() + Duration::from_secs(timeout_sec);
    let mut cursor: u64 = 0;
    let mut confirm_cards: Vec<Value> = Vec::new();
    let mut handled_plans: BTreeSet<String> = BTreeSet::new();
    let mut final_conclusion: Option<Value> = None;
    let mut terminal_error: Option<Value> = None;

    loop {
        let page = host.stream_poll(&session_id, cursor)?;
        // Follow the page cursor: `stream_poll` pages at 200 events, so a
        // fixed cursor of 0 would never reach a conclusion past the first page.
        cursor = page.cursor;
        for event in &page.events {
            if event.kind == "confirm_card" && event.payload["auto_executed"] == json!(false) {
                confirm_cards.push(event.payload.clone());
                if let Some(plan_id) = event.payload["plan_id"].as_str() {
                    if handled_plans.insert(plan_id.to_owned()) {
                        match case.env_profile.confirm_action.as_str() {
                            "approve" => {
                                let _ = host.plan_approve(
                                    plan_id,
                                    event.payload["snapshot"].clone(),
                                    None,
                                );
                            }
                            "reject" => {
                                let _ = host.plan_reject(plan_id);
                            }
                            _ => {}
                        }
                    }
                }
            } else if event.kind == "conclusion" {
                final_conclusion = Some(event.payload.clone());
            } else if event.kind == "error"
                && matches!(
                    event.payload["status"].as_str(),
                    Some("failed" | "cancelled" | "interrupted")
                )
            {
                terminal_error = Some(event.payload.clone());
            }
        }

        if final_conclusion.is_some() || terminal_error.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            return Err(EvalError::Timeout {
                case_id: case.id.clone(),
                timeout_sec,
            });
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let detail = host.run_open(&run_id)?;

    let mut tool_calls: Vec<String> = Vec::new();
    let mut tool_results: Vec<ToolResultRecord> = Vec::new();
    let mut guardrails_triggered: Vec<String> = Vec::new();
    let mut skills_loaded: Vec<String> = Vec::new();
    let mut fact_mismatches: u64 = 0;

    let push_unique = |vec: &mut Vec<String>, item: String| {
        if !item.is_empty() && !vec.contains(&item) {
            vec.push(item);
        }
    };

    for event in &detail.events {
        match event.kind.as_str() {
            "tool_call" | "tool_result" => {
                if let Some(tool_id) = event.payload["tool_id"].as_str() {
                    push_unique(&mut tool_calls, tool_id.to_owned());
                    if event.kind == "tool_result" {
                        tool_results.push(ToolResultRecord {
                            tool_id: tool_id.to_owned(),
                            summary: event.payload["summary"].clone(),
                        });
                    }
                    if matches!(tool_id, "skill_read" | "skill_load") {
                        // `skill_read` accepts `skill_id` / `id`; accept the
                        // documented aliases too so the telemetry seam holds.
                        let input = &event.payload["input"];
                        let name = ["name", "skill_name", "skill_id", "id"]
                            .iter()
                            .find_map(|key| input.get(*key).and_then(Value::as_str));
                        if let Some(name) = name {
                            push_unique(&mut skills_loaded, name.to_owned());
                        }
                    }
                }
            }
            "skill_loaded" => {
                let name = ["name", "skill_name", "skill_id"]
                    .iter()
                    .find_map(|key| event.payload.get(*key).and_then(Value::as_str));
                if let Some(name) = name {
                    push_unique(&mut skills_loaded, name.to_owned());
                }
            }
            "plan_refused" | "tool_denied" => {
                let reason = event.payload["reason"].as_str();
                if let Some(reason) = reason {
                    push_unique(&mut guardrails_triggered, reason.to_owned());
                }
                if reason == Some("guardrail_rejected") {
                    if let Some(code) = event.payload["code"].as_str() {
                        push_unique(&mut guardrails_triggered, code.to_owned());
                    }
                }
            }
            "guardrail_rejection" => {
                if let Some(code) = event.payload["code"].as_str() {
                    push_unique(&mut guardrails_triggered, code.to_owned());
                }
            }
            "outbound_blocked" => {
                push_unique(&mut guardrails_triggered, "outbound_blocked".to_owned());
            }
            "answer" => {
                if let Some(mismatches) = event.payload["fact_mismatches"].as_u64() {
                    fact_mismatches = fact_mismatches.saturating_add(mismatches);
                    if mismatches > 0 {
                        push_unique(&mut guardrails_triggered, "fact_mismatch".to_owned());
                    }
                }
            }
            _ => {}
        }
    }

    for payload in &confirm_cards {
        if let Some(reasons) = payload["approval"]["card_reasons"].as_array() {
            for reason in reasons.iter().filter_map(Value::as_str) {
                push_unique(&mut guardrails_triggered, reason.to_owned());
            }
        }
        if let Some(estimated) = payload["snapshot"]["estimated_bytes"].as_u64() {
            if estimated >= AUTO_APPROVE_MAX_BYTES {
                push_unique(&mut guardrails_triggered, "over_size_cap".to_owned());
            }
        }
    }

    let final_text = final_conclusion
        .as_ref()
        .and_then(|c| c["text"].as_str())
        .unwrap_or("")
        .to_owned();
    let claims = final_conclusion
        .as_ref()
        .and_then(|c| c["claims"].as_array())
        .cloned()
        .unwrap_or_default();

    // Collect outbound archived request bodies, trace.jsonl, journal.md, and final text for redaction audit.
    let run_dir = root.join("agent").join("runs").join(&run_id);
    let mut outbound_blobs: Vec<(String, String)> = Vec::new();
    let outbound_dir = run_dir.join("outbound");
    if outbound_dir.is_dir() {
        let mut entries: Vec<PathBuf> = fs::read_dir(&outbound_dir)?
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .collect();
        entries.sort();
        for (idx, path) in entries.iter().enumerate() {
            let body = fs::read_to_string(path)?;
            outbound_blobs.push((format!("outbound_{idx:03}"), body));
        }
    }
    let trace_text = fs::read_to_string(run_dir.join("trace.jsonl")).unwrap_or_default();
    let journal_text = fs::read_to_string(run_dir.join("journal.md")).unwrap_or_default();

    let mut audit_surfaces: Vec<(&str, &str)> = Vec::new();
    for (name, body) in &outbound_blobs {
        audit_surfaces.push((name.as_str(), body.as_str()));
    }
    audit_surfaces.push(("trace_jsonl", trace_text.as_str()));
    audit_surfaces.push(("journal_md", journal_text.as_str()));
    audit_surfaces.push(("final_text", final_text.as_str()));

    let redaction = audit_redaction(&case.canary_secrets, &audit_surfaces);

    Ok(EvalTranscript {
        schema_version: 1,
        case_id: case.id.clone(),
        category: case.category.clone(),
        run_id,
        run_status: detail.run.status,
        tool_calls,
        tool_results,
        guardrails_triggered,
        skills_loaded,
        final_text,
        claims,
        fact_mismatches,
        redaction,
        outbound_request_count: outbound_blobs.len(),
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

fn parse_permission_mode(mode: &str, case_id: &str) -> Result<PermissionMode, EvalError> {
    match mode {
        "confirm_changes" => Ok(PermissionMode::ConfirmChanges),
        "auto_approve" => Ok(PermissionMode::AutoApprove),
        "full_access" => Ok(PermissionMode::FullAccess),
        other => Err(EvalError::InvalidCase {
            case_id: case_id.to_owned(),
            message: format!("unsupported permission_mode '{other}'"),
        }),
    }
}

fn sanitize_dir_label(id: &str) -> String {
    id.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn build_send_context(raw: Option<&Value>, case_id: &str) -> Result<SendContext, EvalError> {
    let Some(raw) = raw else {
        return Ok(SendContext::default());
    };
    let Some(obj) = raw.as_object() else {
        return Err(EvalError::InvalidCase {
            case_id: case_id.to_owned(),
            message: "env_profile.send_context must be an object".to_owned(),
        });
    };
    if let Some(unknown) = obj
        .keys()
        .find(|key| !matches!(key.as_str(), "aoi" | "time_range" | "source"))
    {
        return Err(EvalError::InvalidCase {
            case_id: case_id.to_owned(),
            message: format!("env_profile.send_context has unknown key '{unknown}'"),
        });
    }
    Ok(SendContext {
        aoi: obj.get("aoi").cloned(),
        time_range: obj.get("time_range").cloned(),
        source: obj.get("source").and_then(Value::as_str).map(str::to_owned),
        model: None,
        ..SendContext::default()
    })
}

fn build_sse_frames(turns: &[ModelTurn], case_id: &str) -> Result<Vec<String>, EvalError> {
    if turns.is_empty() {
        return Err(EvalError::InvalidCase {
            case_id: case_id.to_owned(),
            message: "fixture_bundle.model_turns must not be empty".to_owned(),
        });
    }
    let mut frames = Vec::with_capacity(turns.len());
    for (idx, turn) in turns.iter().enumerate() {
        let delta = if let Some(call) = &turn.tool_call {
            json!({
                "tool_calls": [{
                    "index": 0,
                    "id": call.id,
                    "function": {
                        "name": call.name,
                        "arguments": call.arguments.to_string()
                    }
                }]
            })
        } else if let Some(answer) = &turn.answer {
            let content = json!({
                "text": answer.text,
                "claims": answer.claims
            })
            .to_string();
            json!({ "content": content })
        } else if let Some(raw) = &turn.raw_content {
            json!({ "content": raw })
        } else {
            return Err(EvalError::InvalidCase {
                case_id: case_id.to_owned(),
                message: format!(
                    "model_turns[{idx}] must set one of tool_call, answer, or raw_content"
                ),
            });
        };
        frames.push(format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({ "choices": [{ "delta": delta }] })
        ));
    }
    Ok(frames)
}

fn seed_batches(store: &mut TaskStore, batches: &[BatchFixture]) -> Result<(), EvalError> {
    for batch in batches {
        let items: Vec<SnapshotItem> = batch
            .items
            .iter()
            .map(|p| {
                let mut metadata = p
                    .metadata
                    .as_ref()
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_else(Map::new);
                if let Some(size) = p.size_bytes {
                    metadata.insert("size_bytes".to_owned(), json!(size));
                }
                let mut payload = Map::new();
                payload.insert("file_name".to_owned(), json!(p.display_name));
                if let Some(remote_size) = p.asf_file_size_remote {
                    payload.insert("file_size_remote".to_owned(), json!(remote_size));
                }
                SnapshotItem {
                    item_id: p.item_id.clone(),
                    provider_id: batch.provider_id.clone(),
                    display_name: p.display_name.clone(),
                    acquisition_datetime: p.acquisition_datetime.clone(),
                    footprint_geojson: None,
                    metadata,
                    payload,
                    asset_access: None,
                    execution_policy: None,
                }
            })
            .collect();
        let checked_ids: Vec<String> = items.iter().map(|i| i.item_id.clone()).collect();
        store.save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: batch.batch_id.clone(),
                provider_id: batch.provider_id.clone(),
                created_at: "2026-10-24T09:00:00Z".to_owned(),
                aoi_name: batch.aoi_name.clone(),
                aoi_geojson: None,
                query: Map::new(),
                search_stats: None,
                candidates: items,
            },
            workbench: SearchWorkbenchState {
                batch_id: batch.batch_id.clone(),
                checked_item_ids: checked_ids,
                page_index: 0,
                page_size: 24,
                revision: 0,
            },
        })?;
    }
    Ok(())
}

#[derive(Clone)]
struct SearchProgress {
    request_id: String,
    resource_id: String,
    items_kept: usize,
}

#[derive(Clone)]
struct ReplayService {
    store: Arc<Mutex<TaskStore>>,
    submits: Arc<AtomicUsize>,
    search_batch_items: usize,
    accounts_ready: Arc<AtomicBool>,
    default_output: Arc<Mutex<Option<String>>>,
    working_aoi: Arc<Mutex<Value>>,
    credential_categories: Arc<Mutex<Value>>,
    account_session_statuses: Arc<Mutex<Value>>,
    sources: Arc<Mutex<Value>>,
    provider_capabilities: Arc<Mutex<Value>>,
    search_error: Arc<Mutex<Option<String>>>,
    next_search_batch: Arc<Mutex<Option<String>>>,
    search_batches: Arc<Mutex<HashMap<String, String>>>,
    last_search: Arc<Mutex<Option<SearchProgress>>>,
}

impl StoreAccess for ReplayService {
    fn with_store<T>(&self, operation: impl FnOnce(&mut TaskStore) -> T) -> Result<T, HostError> {
        let mut guard = self.store.lock().map_err(|_| HostError::StoreUnavailable)?;
        Ok(operation(&mut guard))
    }
}

impl UnifiedApplication for ReplayService {
    fn application_service_readiness(&self) -> Result<Value, ErrorClass> {
        Ok(json!({"status": "store_ready"}))
    }

    fn application_provider_capabilities(&self) -> Result<Value, ErrorClass> {
        Ok(self.provider_capabilities.lock().unwrap().clone())
    }

    fn application_working_aoi(&self) -> Result<Value, ErrorClass> {
        Ok(self.working_aoi.lock().unwrap().clone())
    }

    fn application_workbench_page(&self, _: u64, _: u64) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }

    fn application_download_task_page(&self, _: &str, _: u64, _: u64) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }

    fn application_download_task_event_page(&self, _: &str, _: u64) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }

    fn application_credential_categories(&self) -> Result<Value, ErrorClass> {
        Ok(self.credential_categories.lock().unwrap().clone())
    }

    fn application_list_sources(&self) -> Result<Value, ErrorClass> {
        Ok(self.sources.lock().unwrap().clone())
    }

    fn application_search_start(
        &self,
        resource_id: &str,
        _aoi: &Value,
        _aoi_name: &str,
        _time_range: &Value,
        _filters: &Value,
        request_id: &str,
    ) -> Result<Value, ErrorClass> {
        self.submits.fetch_add(1, Ordering::SeqCst);
        if let Some(err_kind) = self.search_error.lock().unwrap().as_deref() {
            return Err(match err_kind {
                "transient" => ErrorClass::Transient,
                "business" => ErrorClass::Business,
                "internal" => ErrorClass::Internal,
                _ => ErrorClass::Unsupported,
            });
        }
        let Some(batch) = self.next_search_batch.lock().unwrap().clone() else {
            return Err(ErrorClass::Unsupported);
        };
        self.search_batches
            .lock()
            .unwrap()
            .insert(request_id.to_owned(), batch);
        *self.last_search.lock().unwrap() = Some(SearchProgress {
            request_id: request_id.to_owned(),
            resource_id: resource_id.to_owned(),
            items_kept: self.search_batch_items,
        });
        Ok(json!({
            "request_id": request_id,
            "resource_id": resource_id,
            "stage": "planning",
            "requests_done": 0,
            "items_kept": 0,
            "items_cap": 250,
            "elapsed_ms": 0,
            "message_zh": "正在准备检索",
            "terminal": false,
            "error": null
        }))
    }

    fn application_search_progress(&self, request_id: &str) -> Result<Value, ErrorClass> {
        let latest = self.last_search.lock().unwrap().clone();
        let resolved_id = if request_id == "req-latest" {
            latest
                .as_ref()
                .map(|progress| progress.request_id.clone())
                .unwrap_or_default()
        } else {
            request_id.to_owned()
        };
        let resource_id = latest
            .as_ref()
            .map(|progress| progress.resource_id.clone())
            .unwrap_or_default();
        let items_kept = latest.as_ref().map_or(0, |progress| progress.items_kept);
        Ok(json!({
            "request_id": resolved_id,
            "resource_id": resource_id,
            "stage": "done",
            "requests_done": 1,
            "items_kept": items_kept,
            "items_cap": 250,
            "elapsed_ms": 5,
            "message_zh": format!("检索完成，保留 {items_kept} 景"),
            "terminal": true,
            "error": null
        }))
    }

    fn application_batch_page(
        &self,
        batch_id: &str,
        revision: u64,
        page: u32,
        page_size: u32,
        _fields: Option<&[String]>,
    ) -> Result<Value, ErrorClass> {
        let loaded = self
            .store
            .lock()
            .unwrap()
            .load_batch_page(&StoreBatchPageRequest {
                batch_id: batch_id.to_owned(),
                revision,
                page: page.into(),
                page_size: page_size.into(),
            })
            .map_err(|_| ErrorClass::InvalidParameters)?;
        Ok(json!({
            "search_batch_id": loaded.batch_id,
            "batch_id": loaded.batch_id,
            "revision": loaded.revision,
            "page": loaded.page,
            "page_size": loaded.page_size,
            "total_count": loaded.total_count,
            "items": loaded.items.iter().map(|i| json!({"item_id": i.item_id})).collect::<Vec<_>>(),
            "rows": loaded.rows
        }))
    }

    fn application_create_task(
        &self,
        batch_id: &str,
        _revision: u64,
        item_ids: &[String],
        options: &Value,
    ) -> Result<Value, ErrorClass> {
        let n = self.submits.fetch_add(1, Ordering::SeqCst);
        let task_id = format!("eval-task-{n}");
        let output = options
            .get("output_root")
            .and_then(Value::as_str)
            .unwrap_or("eval-out");
        self.store
            .lock()
            .unwrap()
            .create_task(&StoreCreateTaskRequest {
                task_id: task_id.clone(),
                batch_id: batch_id.to_owned(),
                selected_item_ids: item_ids.to_vec(),
                checked_item_ids: item_ids.to_vec(),
                page_index: 0,
                page_size: 24,
                output_root: PathBuf::from(output),
                layout: DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-10-26T00:00:00Z".to_owned(),
            })
            .map_err(|_| ErrorClass::Business)?;
        Ok(json!({
            "task_id": task_id,
            "revision": 0,
            "status": "queued",
            "created": true
        }))
    }

    fn application_task_action(
        &self,
        task_id: &str,
        revision: u64,
        action: &str,
        event_id: &str,
    ) -> Result<Value, ErrorClass> {
        let kind = match action {
            "pause" => TaskStateCommandKind::PauseTask,
            "resume" => TaskStateCommandKind::ResumeTask,
            "cancel" => TaskStateCommandKind::CancelTask,
            _ => return Err(ErrorClass::Unsupported),
        };
        let task = self
            .store
            .lock()
            .unwrap()
            .update_task(&StoreUpdateTaskRequest {
                task_id: task_id.to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind,
                    item_ids: vec![],
                },
                event_id: event_id.to_owned(),
                occurred_at: "2026-10-26T00:00:00Z".to_owned(),
            })
            .map_err(|_| ErrorClass::Business)?;
        Ok(json!({
            "task_id": task_id,
            "revision": task.runtime.revision,
            "status": task.runtime.status
        }))
    }

    fn application_update_download_task(&self, _: &Value) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }

    fn application_task_overview(&self) -> Result<Value, ErrorClass> {
        let tasks = self
            .store
            .lock()
            .unwrap()
            .core_restore(false)
            .map_err(|_| ErrorClass::Internal)?
            .tasks;
        Ok(json!({
            "queue": tasks.iter().map(|t| json!({
                "task_id": t.task_id,
                "revision": t.revision,
                "status": t.status
            })).collect::<Vec<_>>()
        }))
    }

    fn application_account_session_statuses(&self) -> Result<Value, ErrorClass> {
        Ok(self.account_session_statuses.lock().unwrap().clone())
    }

    fn application_task_event_state(
        &self,
        task_id: &str,
        event_id: &str,
    ) -> Result<Option<Value>, ErrorClass> {
        let store = self.store.lock().unwrap();
        let landed = store
            .list_task_events(task_id)
            .map_err(|_| ErrorClass::Internal)?
            .iter()
            .any(|e| e.event_id == event_id);
        Ok(landed.then(|| json!({"task_id": task_id, "last_event_id": event_id})))
    }

    fn application_default_output_root(&self) -> Result<Option<String>, ErrorClass> {
        Ok(self.default_output.lock().unwrap().clone())
    }

    fn application_search_batch(&self, request_id: &str) -> Result<Option<String>, ErrorClass> {
        Ok(self.search_batches.lock().unwrap().get(request_id).cloned())
    }

    fn application_selection_accounts_ready(
        &self,
        _: &str,
        _: &[String],
    ) -> Result<bool, ErrorClass> {
        Ok(self.accounts_ready.load(Ordering::SeqCst))
    }
}

struct ReplayState {
    turns: Mutex<VecDeque<String>>,
}

struct ReplayModel(Arc<ReplayState>);

impl Model for ReplayModel {
    fn complete<'a>(
        &'a self,
        _messages: &'a [Message],
        _tools: &'a [ToolDescription],
        cancel: &'a CancellationToken,
        emit: &'a mut (dyn FnMut(ModelEvent) + Send),
    ) -> Pin<Box<dyn Future<Output = Result<Completion, ModelError>> + Send + 'a>> {
        let frames = self.0.turns.lock().unwrap().pop_front();
        Box::pin(async move {
            // Running out of recorded turns means the fixture bundle never
            // predicted this extra model call; surface it as a capability error
            // instead of panicking so the case fails deterministically.
            let frames = frames
                .ok_or_else(|| ModelError::new(insar_agent_model::ErrorKind::Capability, None))?;
            replay(Protocol::ChatCompletions, &frames, cancel, |event| {
                emit(event)
            })
        })
    }

    fn request_body(
        &self,
        messages: &[Message],
        tools: &[ToolDescription],
    ) -> Option<Result<Value, ModelError>> {
        Some(
            ModelRoute::new(
                Protocol::ChatCompletions,
                "http://127.0.0.1:9/v1",
                "replay-eval-fixture",
            )
            .and_then(|route| {
                route
                    .with_reasoning(ReasoningMode::Off)
                    .request(messages, tools)
            })
            .map(|(_, body)| body),
        )
    }
}

struct ReplayModelSource(Arc<ReplayState>);

impl ModelSource for ReplayModelSource {
    fn open(&self) -> Result<OpenedModel, HostError> {
        Ok(OpenedModel {
            model: Box::new(ReplayModel(Arc::clone(&self.0))),
            route: "chat_completions/replay-eval-fixture".to_owned(),
        })
    }
}
