use insar_store::{AgentRunFlags, AgentRunRow, StoreError, TaskStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RunError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("run trace is missing or was modified")]
    Integrity,
    #[error("unsafe local data in Agent trace")]
    Unsafe,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TraceEvent {
    pub sequence: u64,
    pub previous_sha256: String,
    pub kind: String,
    pub payload: Value,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunRecord {
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub ended_at: Option<String>,
    #[serde(default)]
    pub model_route: Option<String>,
    #[serde(default)]
    pub usage_prompt: Option<u64>,
    #[serde(default)]
    pub usage_completion: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_cached_input: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_cache_creation_input: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_reasoning: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_last_prompt: Option<u64>,
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

// Fail closed on sensitive names and path/URL forms; a known-safe field set
// can be stored, rather than silently logging raw HTTP/provider responses.

/// Whether `text` holds a `/` that begins a Unix path (review 2026-11-02,
/// privacy-first ruling of the second review): its previous character is
/// none of an ASCII letter, digit, `.`, `~`, `:`, `/` or `%` (so
/// `https://a/b`, `TCP/IP`, `math.pi/2` are not paths), its next character
/// is neither `/` nor whitespace (`//server`, a lone `/`), and the first
/// segment starts with a letter, ASCII or not (`1/2`, `2026/11/02`, `24/7`
/// and a lone `/` are not; `/home`, `/data`, `下载到/数据` are — `他/她`
/// is a false positive the privacy-first ruling accepts). Text after `://`
/// is not read (an address carries its own path).
fn is_unix_root_segment(segment: &str) -> bool {
    let base = segment.split('.').next().unwrap_or(segment);
    matches!(
        base.to_ascii_lowercase().as_str(),
        "users"
            | "home"
            | "tmp"
            | "var"
            | "etc"
            | "opt"
            | "applications"
            | "mnt"
            | "media"
            | "root"
            | "srv"
            | "data"
            | "usr"
            | "bin"
            | "sbin"
            | "dev"
            | "proc"
            | "sys"
            | "run"
            | "private"
            | "library"
            | "system"
            | "volumes"
            | "boot"
            | "lib"
            | "lib64"
            | "snap"
            | "nix"
            | "workspace"
            | "work"
            | "scratch"
            | "help"
    )
}

pub(crate) fn unix_path_after_slash(previous: Option<char>, rest: &str) -> bool {
    let Some(first) = rest.chars().next() else {
        return false;
    };
    if first == '/' || first.is_whitespace() || !first.is_alphabetic() {
        return false;
    }
    if let Some(prev) = previous {
        if prev.is_ascii_alphanumeric()
            || matches!(
                prev,
                '.' | '~'
                    | ':'
                    | '/'
                    | '%'
                    | '\\'
                    | '°'
                    | '℃'
                    | '℉'
                    | '′'
                    | '″'
                    | ')'
                    | ']'
                    | '}'
                    | '>'
                    | '$'
                    | '^'
                    | '_'
                    | '+'
                    | '-'
                    | '*'
                    | '±'
                    | '×'
                    | '÷'
                    | '²'
                    | '³'
            )
        {
            return false;
        }
    }
    let seg_end = rest
        .char_indices()
        .find(|&(_, c)| {
            c.is_whitespace()
                || matches!(
                    c,
                    '/' | '\\'
                        | '\n'
                        | '"'
                        | '\''
                        | '<'
                        | '>'
                        | '|'
                        | ','
                        | ';'
                        | ':'
                        | ')'
                        | ']'
                        | '}'
                        | '。'
                        | '，'
                        | '；'
                        | '：'
                        | '）'
                        | '】'
                        | '”'
                        | '’'
                )
        })
        .map_or(rest.len(), |(idx, _)| idx);
    let first_seg = &rest[..seg_end];
    let has_second_slash = rest[seg_end..].starts_with('/');

    if first.is_ascii_alphabetic() {
        let after_non_path_word = previous
            .is_some_and(|prev| prev.is_alphabetic() && !matches!(prev, '到' | '在' | '至' | '入'));
        if is_unix_root_segment(first_seg) && (!after_non_path_word || has_second_slash) {
            return true;
        }
        !after_non_path_word
            && has_second_slash
            && first_seg.len() >= 2
            && first_seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    } else {
        matches!(previous, Some('到' | '在' | '至'))
            || (previous == Some('他') && first_seg.starts_with('她'))
            || (has_second_slash
                && matches!(
                    first_seg,
                    "数据" | "下载" | "桌面" | "目录" | "文件" | "用户"
                ))
    }
}

fn unc_path_in(text: &str) -> bool {
    text.match_indices("\\\\").any(|(index, _)| {
        text[..index]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '(' | '[' | '{'))
            && text[index + 2..]
                .trim_start_matches('\\')
                .starts_with(|c: char| c.is_ascii_alphanumeric())
    })
}

fn unix_path_in(text: &str) -> bool {
    text.char_indices().any(|(index, c)| {
        c == '/' && unix_path_after_slash(text[..index].chars().next_back(), &text[index + 1..])
    })
}

/// The left boundary every Unix-path-like form shares (second review): the
/// character before the form is none of an ASCII letter, digit, `.`, `~`,
/// `:`, `/` or `%`.
fn clean_boundary(previous: Option<char>) -> bool {
    previous.is_none_or(|c| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '~' | ':' | '/' | '%'))
}

/// Whether `text` holds a URL-encoded separator (`%2F`, case-insensitive)
/// that begins an encoded path (second review P2, third review: an ASCII
/// letter or a UTF-8 lead byte `%C2`–`%F4` after the code), or another
/// user's home directory `~name/` (P3) — both with the Unix path's left
/// boundary.
fn encoded_or_tilde_path_in(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let encoded = lower.match_indices("%2f").any(|(index, _)| {
        clean_boundary(text[..index].chars().next_back()) && encoded_lead(&text[index + 3..])
    });
    let tilde = text.match_indices('~').any(|(index, _)| {
        clean_boundary(text[..index].chars().next_back())
            && text[index + 1..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
                .is_some_and(|offset| text[index + 1 + offset..].starts_with('/'))
    });
    encoded || tilde
}

/// What may follow a `%2F` separator for it to begin an encoded path
/// (third review): an ASCII letter, or another percent-encoded UTF-8 lead
/// byte `%C2`–`%F4` (case-insensitive).
fn encoded_lead(rest: &str) -> bool {
    match rest.as_bytes().first() {
        Some(b'%') => rest
            .get(1..3)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            .is_some_and(|byte| (0xC2..=0xF4).contains(&byte)),
        Some(first) if first.is_ascii_alphabetic() => true,
        _ => false,
    }
}

pub fn safe_value(value: &Value) -> Result<Value, RunError> {
    match value {
        Value::Object(map) => {
            if insar_agent_model::privacy::is_safe_multimodal_image_block(value) {
                return Ok(value.clone());
            }
            let mut safe = serde_json::Map::new();
            for (key, entry) in map {
                let lower = key.to_ascii_lowercase();
                let allowed_usage_metric_key = matches!(
                    lower.as_str(),
                    "input_tokens" | "output_tokens" | "max_input_tokens"
                ) && entry.is_u64();
                if [
                    "token",
                    "password",
                    "cookie",
                    "authorization",
                    "secret",
                    "netrc",
                    "api_key",
                    "access_key",
                    "credential",
                ]
                .iter()
                .any(|s| lower.contains(s))
                    && !insar_agent_model::privacy::is_allowed_token_budget_key(&lower)
                    && !allowed_usage_metric_key
                {
                    return Err(RunError::Unsafe);
                }
                safe.insert(key.clone(), safe_value(entry)?);
            }
            Ok(Value::Object(safe))
        }
        Value::Array(items) => Ok(Value::Array(
            items
                .iter()
                .map(safe_value)
                .collect::<Result<Vec<_>, _>>()?,
        )),
        Value::String(text) => {
            let lower = text.to_ascii_lowercase();
            // A marker whose value is already the outbound redaction
            // placeholder carries no secret (scrubbed model request bodies).
            let probe = ["bearer ", "password=", "token=", "cookie="]
                .iter()
                .fold(lower.clone(), |probe, marker| {
                    probe.replace(&format!("{marker}[redacted]"), "")
                });
            if probe.contains("authorization:")
                || probe.contains("bearer ")
                || probe.contains("password=")
                || probe.contains("token=")
                || probe.contains("cookie=")
            {
                return Err(RunError::Unsafe);
            }
            // Only a value that is one web address and nothing else keeps its
            // path part; anything else goes through every check below.
            let single = (text.starts_with("https://") || text.starts_with("http://"))
                && !text.contains(char::is_whitespace);
            let kept = if single {
                text.split(['?', '#']).next().unwrap_or("")
            } else {
                text.as_str()
            };
            let lower = kept.to_ascii_lowercase();
            if lower.contains("signature=") || lower.contains("x-amz-") || lower.contains("x-goog-")
            {
                return Err(RunError::Unsafe);
            }
            // A web URL inside prose or serialized JSON is not a local path,
            // but its query or fragment may carry a signature and its userinfo
            // a credential. Bound each URL at whitespace, quotes, brackets,
            // commas, or JSON escape backslashes so adjacent JSON fields
            // (e.g. `{"url":"https://a.com/x","q":"why?"}` or escaped `\n# H1`)
            // are not mistaken for query/fragment characters of the URL.
            if kept.match_indices("://").any(|(idx, _)| {
                let tail = &kept[idx + 3..];
                let url_end = tail
                    .find(|c: char| {
                        c.is_whitespace()
                            || matches!(c, '"' | '\'' | ',' | '}' | ']' | ')' | '>' | '<' | '\\')
                    })
                    .unwrap_or(tail.len());
                let rest = &tail[..url_end];
                let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
                rest.contains(['?', '#']) || authority.contains('@')
            }) {
                return Err(RunError::Unsafe);
            }
            let handles_stripped = strip_canonical_artifact_handles(
                &crate::subagent_verify::strip_safe_artifact_handle_tokens(kept),
            );
            let stripped = handles_stripped
                .replace("https://", "")
                .replace("http://", "");
            let text = stripped.as_str();
            // Paths may be embedded within prose: conservative refusal is safer
            // than an incomplete regex scrub. Allowed refs must be relative.
            // A Unix path is any `/` that begins one (review 2026-11-02, the
            // scrub's rule: not after a letter, digit, `.`, `~`, `:` or
            // another `/`; not before `/` or whitespace; first segment an
            // ASCII letter, or a non-ASCII one with another `/` after it),
            // and the known local roots (`/home/`, `/Users/`, `/var/`)
            // wherever they sit.
            if text.contains(":\\")
                || text.contains(":/")
                || unc_path_in(text)
                || text.contains("/home/")
                || text.contains("/Users/")
                || text.contains("/var/")
                || text.contains("file://")
                || text.contains(".netrc")
                || unix_path_in(text)
                || encoded_or_tilde_path_in(text)
            {
                return Err(RunError::Unsafe);
            }
            Ok(json!(kept))
        }
        _ => Ok(value.clone()),
    }
}

/// Replaces strictly validated canonical artifact handle tokens
/// (`local://<run_id>/<seq>.log`, `stac://<item_id>`, `blob:sha256:<64-hex>`)
/// with an inert placeholder before `safe_value`'s `:/` and path checks.
/// Malformed or traversal URIs (such as `local://../etc/passwd`) fail
/// `ParsedHandleUri::parse` and remain untouched so `safe_value` fails closed.
fn strip_canonical_artifact_handles(input: &str) -> String {
    const PREFIXES: [&str; 3] = ["local://", "stac://", "blob:sha256:"];
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while cursor < input.len() {
        let rest = &input[cursor..];
        let next_match = PREFIXES
            .iter()
            .filter_map(|prefix| rest.find(prefix).map(|rel| (rel, *prefix)))
            .min_by_key(|(rel, _)| *rel);
        let Some((rel, prefix)) = next_match else {
            output.push_str(rest);
            break;
        };

        let start = cursor + rel;
        output.push_str(&input[cursor..start]);

        let left_ok = input[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '/' | '\\' | ':'));
        let tail = &input[start..];
        let token_len = tail
            .find(|c: char| {
                c.is_whitespace()
                    || !c.is_ascii()
                    || matches!(
                        c,
                        '"' | '\'' | '`' | ',' | ';' | '|' | ')' | ']' | '}' | '>' | '<' | '\\'
                    )
            })
            .unwrap_or(tail.len());
        let raw_token = &tail[..token_len];

        let is_valid_canonical = |candidate: &str| {
            crate::artifact_spill::ParsedHandleUri::parse(candidate).is_ok()
                && crate::subagent_verify::is_safe_artifact_handle_token(candidate)
        };
        let valid_len = if !left_ok {
            None
        } else if is_valid_canonical(raw_token) {
            Some(raw_token.len())
        } else if let Some(trimmed) = raw_token.strip_suffix('.') {
            if is_valid_canonical(trimmed) {
                Some(trimmed.len())
            } else {
                None
            }
        } else {
            None
        };

        if let Some(len) = valid_len {
            output.push_str("[handle]");
            cursor = start + len;
        } else {
            output.push_str(prefix);
            cursor = start + prefix.len();
        }
    }

    output
}

pub struct RunWriter {
    dir: PathBuf,
    next: u64,
    previous: String,
}
impl RunWriter {
    pub fn start(root: &Path, store: &mut TaskStore, row: &AgentRunRow) -> Result<Self, RunError> {
        if row.record_dir != format!("agent/runs/{}", row.run_id)
            || row.run_id.is_empty()
            || !row
                .run_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(RunError::Unsafe);
        }
        let safe_row: AgentRunRow =
            serde_json::from_value(safe_value(&serde_json::to_value(row)?)?)?;
        let dir = root.join(&row.record_dir);
        fs::create_dir_all(dir.parent().ok_or(RunError::Unsafe)?)?;
        fs::create_dir(&dir)?;
        fs::create_dir(dir.join("outbound"))?;
        fs::write(dir.join("run.json"), serde_json::to_vec_pretty(&safe_row)?)?;
        File::create(dir.join("trace.jsonl"))?;
        store.start_agent_run(&safe_row)?;
        Ok(Self {
            dir,
            next: 0,
            previous: "0".repeat(64),
        })
    }
    pub fn append(&mut self, kind: &str, payload: &Value) -> Result<TraceEvent, RunError> {
        if !matches!(
            kind,
            "request"
                | "model_call"
                | "model_resend"
                | "model_reply"
                | "tool_call"
                | "tool_result"
                | "plan"
                | "plan_refused"
                | "tool_denied"
                | "guardrail_rejection"
                | "conclusion_unparsed"
                | "outbound_blocked"
                | "permission"
                | "approval"
                | "plan_rewritten"
                | "search_batch"
                | "search_circuit_breaker"
                | "execution"
                | "verification"
                | "gap"
                | "answer"
        ) {
            return Err(RunError::Unsafe);
        }
        let payload = safe_value(payload)?;
        let bytes = serde_json::to_vec(&(self.next, &self.previous, kind, &payload))?;
        let event = TraceEvent {
            sequence: self.next,
            previous_sha256: self.previous.clone(),
            kind: kind.into(),
            payload,
            sha256: sha(&bytes),
        };
        let mut file = OpenOptions::new()
            .append(true)
            .open(self.dir.join("trace.jsonl"))?;
        serde_json::to_writer(&mut file, &event)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        self.next += 1;
        self.previous = event.sha256.clone();
        Ok(event)
    }
    pub fn outbound(&mut self, body: &Value) -> Result<String, RunError> {
        let body = safe_value(body)?;
        let bytes = serde_json::to_vec(&body)?;
        let filename = format!("{:06}.json", self.next);
        let path = self.dir.join("outbound").join(&filename);
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        self.append("model_call", &json!({"file":filename,"sha256":sha(&bytes)}))?;
        Ok(filename)
    }
    pub fn finish(
        self,
        store: &mut TaskStore,
        run_id: &str,
        status: &str,
        ended_at: &str,
        revision: i64,
    ) -> Result<String, RunError> {
        let events = read_trace(&self.dir)?;
        if events.len() as u64 != self.next
            || events.last().map(|event| event.sha256.as_str()) != Some(self.previous.as_str())
        {
            return Err(RunError::Integrity);
        }
        fs::write(self.dir.join("journal.md"), journal(&events))?;
        let row = store.agent_run(run_id)?.ok_or(StoreError::NotFound)?;
        if row.record_dir != format!("agent/runs/{}", run_id) {
            return Err(RunError::Unsafe);
        }
        store.finish_agent_run(
            run_id,
            status,
            ended_at,
            revision,
            &self.previous,
            run_flags(&events),
        )?;
        let sealed = store.agent_run(run_id)?.ok_or(StoreError::NotFound)?;
        let record = enrich_run_record_value(serde_json::to_value(sealed)?, &events);
        fs::write(
            self.dir.join("run.json"),
            serde_json::to_vec_pretty(&safe_value(&record)?)?,
        )?;
        Ok(self.previous)
    }
}

fn sum_trace_usage_key(events: &[TraceEvent], key: &str) -> Option<u64> {
    events
        .iter()
        .filter(|event| event.kind == "model_reply")
        .filter_map(|event| event.payload.pointer(&format!("/usage/{key}"))?.as_u64())
        .fold(None, |sum: Option<u64>, count| {
            Some(sum.unwrap_or(0).saturating_add(count))
        })
}

fn last_trace_usage_prompt(events: &[TraceEvent]) -> Option<u64> {
    events
        .iter()
        .rev()
        .filter(|event| event.kind == "model_reply")
        .find_map(|event| event.payload.pointer("/usage/prompt")?.as_u64())
}

fn enrich_run_record_value(mut value: Value, events: &[TraceEvent]) -> Value {
    if let Some(obj) = value.as_object_mut() {
        if let Some(cached) = sum_trace_usage_key(events, "cached") {
            obj.insert("usage_cached_input".into(), json!(cached));
        }
        if let Some(cache_creation) = sum_trace_usage_key(events, "cache_creation") {
            obj.insert("usage_cache_creation_input".into(), json!(cache_creation));
        }
        if let Some(reasoning) = sum_trace_usage_key(events, "reasoning") {
            obj.insert("usage_reasoning".into(), json!(reasoning));
        }
        if let Some(last_prompt) = last_trace_usage_prompt(events) {
            obj.insert("usage_last_prompt".into(), json!(last_prompt));
        }
    }
    value
}

pub fn run_extra_usage(root: &Path, run_id: &str) -> (Option<u64>, Option<u64>, Option<u64>) {
    let dir = root.join("agent/runs").join(run_id);
    if let Ok(bytes) = fs::read(dir.join("run.json")) {
        if let Ok(record) = serde_json::from_slice::<RunRecord>(&bytes) {
            if record.usage_cached_input.is_some()
                || record.usage_cache_creation_input.is_some()
                || record.usage_reasoning.is_some()
            {
                return (
                    record.usage_cached_input,
                    record.usage_cache_creation_input,
                    record.usage_reasoning,
                );
            }
        }
    }
    if let Ok(events) = read_trace(&dir) {
        return (
            sum_trace_usage_key(&events, "cached"),
            sum_trace_usage_key(&events, "cache_creation"),
            sum_trace_usage_key(&events, "reasoning"),
        );
    }
    (None, None, None)
}

pub fn run_last_prompt(root: &Path, run_id: &str) -> Option<u64> {
    let dir = root.join("agent/runs").join(run_id);
    if let Ok(bytes) = fs::read(dir.join("run.json")) {
        if let Ok(record) = serde_json::from_slice::<RunRecord>(&bytes) {
            if record.usage_last_prompt.is_some() {
                return record.usage_last_prompt;
            }
        }
    }
    read_trace(&dir)
        .ok()
        .and_then(|events| last_trace_usage_prompt(&events))
}

/// What a run record shows about its model replies, for the run row: a
/// `model_resend` (the provider refused the reasoning-off switch and the
/// request was resent without it), a `model_reply` marked `truncated`, and
/// the sums of the `usage` the replies reported (None when none did).
pub fn run_flags(events: &[TraceEvent]) -> AgentRunFlags {
    let usage = |key: &str| sum_trace_usage_key(events, key);
    AgentRunFlags {
        // Only a run that sent the switch and was refused and resent (L4
        // r10 P2-8: runs on a channel already known to refuse it sent no
        // switch, yet each said 「该渠道无法关闭思考」).
        reasoning_off_refused: events.iter().any(|event| event.kind == "model_resend"),
        truncated: events.iter().any(|event| {
            event.kind == "model_reply" && event.payload.get("truncated") == Some(&json!(true))
        }),
        usage_prompt: usage("prompt"),
        usage_completion: usage("completion"),
    }
}

pub fn read_trace(dir: &Path) -> Result<Vec<TraceEvent>, RunError> {
    let file = File::open(dir.join("trace.jsonl"))?;
    let mut events = Vec::new();
    let mut previous = "0".repeat(64);
    for line in BufReader::new(file).lines() {
        let event: TraceEvent = serde_json::from_str(&line?)?;
        if event.sequence != events.len() as u64
            || event.previous_sha256 != previous
            || safe_value(&event.payload)? != event.payload
            || event.sha256
                != sha(&serde_json::to_vec(&(
                    event.sequence,
                    &event.previous_sha256,
                    &event.kind,
                    &event.payload,
                ))?)
        {
            return Err(RunError::Integrity);
        }
        previous = event.sha256.clone();
        events.push(event);
    }
    Ok(events)
}
pub fn read_sealed(
    root: &Path,
    store: &TaskStore,
    run_id: &str,
) -> Result<Vec<TraceEvent>, RunError> {
    let row = store.agent_run(run_id)?.ok_or(StoreError::NotFound)?;
    if row.record_dir != format!("agent/runs/{run_id}")
        || run_id.is_empty()
        || !run_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(RunError::Unsafe);
    }
    let events = read_trace(&root.join(&row.record_dir))?;
    let expected = events.last().map(|e| e.sha256.as_str()).unwrap_or("");
    if row.status != "running" && row.trace_sha256.as_deref() != Some(expected) {
        return Err(RunError::Integrity);
    }
    Ok(events)
}

pub fn journal(events: &[TraceEvent]) -> String {
    let mut lines = vec!["# Agent run journal".to_string(), String::new()];
    for event in events {
        lines.push(format!(
            "- {} {} {}",
            event.sequence,
            event.kind,
            serde_json::to_string(&event.payload).unwrap_or_default()
        ));
    }
    lines.join("\n") + "\n"
}

pub fn delete_run(root: &Path, store: &mut TaskStore, run_id: &str) -> Result<(), RunError> {
    let row = store.agent_run(run_id)?.ok_or(StoreError::NotFound)?;
    if run_id.is_empty()
        || !run_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || row.record_dir != format!("agent/runs/{run_id}")
    {
        return Err(RunError::Unsafe);
    }
    let base = root.join("agent").join("runs");
    let dir = base.join(run_id);
    if root.is_symlink() || root.join("agent").is_symlink() || base.is_symlink() || dir.is_symlink()
    {
        return Err(RunError::Unsafe);
    }
    // Only remove the generated files in this one run directory. Never follow
    // attacker-provided symlinks/junctions and never walk an output/task tree.
    for filename in [
        "run.json",
        "trace.jsonl",
        "journal.md",
        "turn_messages.json",
        "turn_messages.json.tmp",
    ] {
        let file = dir.join(filename);
        if file.is_symlink() {
            return Err(RunError::Unsafe);
        }
        if file.exists() {
            fs::remove_file(file)?;
        }
    }
    let outbound = dir.join("outbound");
    if outbound.is_symlink() {
        return Err(RunError::Unsafe);
    }
    if outbound.is_dir() {
        for entry in fs::read_dir(&outbound)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.ends_with(".json")
                || !name[..name.len() - 5].bytes().all(|b| b.is_ascii_digit())
                || entry.file_type()?.is_symlink()
                || !entry.file_type()?.is_file()
            {
                return Err(RunError::Unsafe);
            }
            fs::remove_file(entry.path())?;
        }
        fs::remove_dir(outbound)?;
    }
    if dir.exists() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let ft = entry.file_type()?;
            if ft.is_symlink() {
                return Err(RunError::Unsafe);
            }
            if ft.is_file() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                // Clean up known run artifacts and `.tmp` files safely so mid-flight
                // or interrupted run truncation cannot fail with DirectoryNotEmpty.
                if name.ends_with(".tmp")
                    || matches!(
                        name.as_ref(),
                        "run.json" | "trace.jsonl" | "journal.md" | "turn_messages.json"
                    )
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        let _ = fs::remove_dir(&dir);
    }
    store.delete_agent_run(run_id)?;
    Ok(())
}

/// Formats `SystemTime` as RFC 3339 UTC with millisecond precision (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub fn rfc3339_ms(time: SystemTime) -> String {
    let dur = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60
    )
}

fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Scans `events.jsonl` for open `"thinking"` (status != "done") and open
/// `"tool_round"` (status == "running") records belonging to `run_id`, returning
/// `(max_seq, closure_events)` where each item is `(kind, payload)` ready to append.
pub fn collect_dangling_stream_closures(
    events_path: &Path,
    run_id: &str,
    tool_terminal_status: &str,
    tool_summary_zh: &str,
    now_ms_val: u64,
) -> Result<(u64, Vec<(String, Value)>), RunError> {
    let file = match File::open(events_path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok((0, Vec::new()));
        }
        Err(err) => return Err(err.into()),
    };
    let mut max_seq: u64 = 0;
    let mut open_thinking: BTreeMap<u64, Value> = BTreeMap::new();
    let mut open_tool_rounds: Vec<(String, Value)> = Vec::new();
    let mut tool_round_index: HashMap<String, usize> = HashMap::new();

    for line in BufReader::new(file).lines() {
        let line = line?;
        let Ok(ev) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(seq) = ev.get("seq").and_then(Value::as_u64) {
            max_seq = max_seq.max(seq);
        }
        let kind = ev.get("kind").and_then(Value::as_str).unwrap_or("");
        let payload = ev.get("payload").cloned().unwrap_or(Value::Null);
        if payload.get("run_id").and_then(Value::as_str) != Some(run_id) {
            continue;
        }
        match kind {
            "thinking" => {
                let step_index = payload
                    .get("step_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let status = payload.get("status").and_then(Value::as_str).unwrap_or("");
                if status == "done" {
                    open_thinking.remove(&step_index);
                } else {
                    open_thinking.insert(step_index, payload);
                }
            }
            "tool_round" => {
                let call_id = payload
                    .get("call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let status = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("running");
                if status == "running" {
                    if let Some(&idx) = tool_round_index.get(&call_id) {
                        open_tool_rounds[idx].1 = payload;
                    } else {
                        let idx = open_tool_rounds.len();
                        tool_round_index.insert(call_id.clone(), idx);
                        open_tool_rounds.push((call_id, payload));
                    }
                } else if let Some(&idx) = tool_round_index.get(&call_id) {
                    open_tool_rounds[idx].1 = Value::Null;
                }
            }
            _ => {}
        }
    }

    let mut closures = Vec::new();
    for (step_index, open_payload) in open_thinking {
        let started_at_ms = open_payload.get("started_at_ms").and_then(Value::as_u64);
        let thinking_ms = open_payload
            .get("thinking_ms")
            .and_then(Value::as_u64)
            .or_else(|| started_at_ms.map(|s| now_ms_val.saturating_sub(s)))
            .or(Some(0));
        let text = open_payload
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("");
        closures.push((
            "thinking".to_owned(),
            json!({
                "run_id": run_id,
                "step_index": step_index,
                "status": "done",
                "text": text,
                "started_at_ms": started_at_ms,
                "thinking_ms": thinking_ms,
            }),
        ));
    }
    for (call_id, open_payload) in open_tool_rounds {
        if open_payload.is_null() {
            continue;
        }
        let tool_id = open_payload
            .get("tool_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut closed = json!({
            "run_id": run_id,
            "call_id": call_id,
            "tool_id": tool_id,
            "status": tool_terminal_status,
            "started_at": open_payload.get("started_at").cloned().unwrap_or(Value::Null),
            "duration_ms": open_payload.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
            "result_count": Value::Null,
            "summary_zh": tool_summary_zh,
            "target_label": open_payload.get("target_label").cloned().unwrap_or(Value::Null),
            "input_summary": open_payload.get("input_summary").cloned().unwrap_or(Value::Null),
            "output_summary": Value::Null,
        });
        if let Some(ec) = open_payload.get("export_card").filter(|v| !v.is_null()) {
            closed["export_card"] = ec.clone();
        }
        if let Some(uc) = open_payload.get("ui_card").filter(|v| !v.is_null()) {
            closed["ui_card"] = uc.clone();
        }
        closures.push(("tool_round".to_owned(), closed));
    }
    Ok((max_seq, closures))
}

/// Seals any dangling open `"thinking"` / `"tool_round"` events in a session's
/// `events.jsonl` on startup recovery (`mark_interrupted`).
fn seal_open_session_events_on_disk(
    session_dir: &Path,
    run_id: &str,
    tool_terminal_status: &str,
    tool_summary_zh: &str,
    now_ms_val: u64,
) -> Result<(), RunError> {
    let events_path = session_dir.join("events.jsonl");
    let (mut seq, closures) = collect_dangling_stream_closures(
        &events_path,
        run_id,
        tool_terminal_status,
        tool_summary_zh,
        now_ms_val,
    )?;
    if closures.is_empty() {
        return Ok(());
    }
    let mut file = OpenOptions::new().append(true).open(&events_path)?;
    for (kind, payload) in closures {
        seq = seq.saturating_add(1);
        let ev = json!({
            "seq": seq,
            "kind": kind,
            "payload": payload,
        });
        serde_json::to_writer(&mut file, &ev)?;
        file.write_all(b"\n")?;
    }
    file.sync_all()?;
    Ok(())
}

/// Seals a run directory (`journal.md`, SQLite `agent_runs`, `run.json`) directly
/// from its persisted `trace.jsonl` when an external cancel must seal immediately.
pub fn seal_run_dir_from_trace(
    root: &Path,
    store: &mut TaskStore,
    run_id: &str,
    status: &str,
    ended_at: &str,
    revision: i64,
) -> Result<String, RunError> {
    let row = store.agent_run(run_id)?.ok_or(StoreError::NotFound)?;
    if row.record_dir != format!("agent/runs/{run_id}")
        || run_id.is_empty()
        || !run_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(RunError::Unsafe);
    }
    let dir = root.join(&row.record_dir);
    let events = read_trace(&dir)?;
    let trace_sha = events
        .last()
        .map(|event| event.sha256.clone())
        .unwrap_or_else(|| "0".repeat(64));
    fs::write(dir.join("journal.md"), journal(&events))?;
    store.finish_agent_run(
        run_id,
        status,
        ended_at,
        revision,
        &trace_sha,
        run_flags(&events),
    )?;
    let sealed = store.agent_run(run_id)?.ok_or(StoreError::NotFound)?;
    let record = enrich_run_record_value(serde_json::to_value(sealed)?, &events);
    fs::write(
        dir.join("run.json"),
        serde_json::to_vec_pretty(&safe_value(&record)?)?,
    )?;
    Ok(trace_sha)
}

/// Default startup recovery window (30 minutes).
/// Historical runs older than this window are not scanned or re-sealed on boot.
pub const STARTUP_RECOVERY_WINDOW_SECS: i64 = 30 * 60;

fn parse_rfc3339_epoch_secs(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    // Howard Hinnant's days-from-civil algorithm.
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3_600 + min * 60 + sec)
}

fn is_within_recovery_window(started_at: &str, now_at: &str, window_secs: i64) -> bool {
    let (Some(started), Some(now)) = (
        parse_rfc3339_epoch_secs(started_at),
        parse_rfc3339_epoch_secs(now_at),
    ) else {
        // Fail safe: unparseable timestamps are recovered rather than left stuck.
        return true;
    };
    now.saturating_sub(started) <= window_secs
}

/// Ordered startup recovery limited to a bounded recency window (default 30 min):
/// 1. Identify only recent `running`/`pending` runs within `window_secs`.
/// 2. Seal dangling open tool/thinking/compute events on disk as `interrupted`
///    and refresh `journal.md` / `run.json`.
/// 3. Only after disk event cleanup, transition the active run status flags in
///    SQLite to `interrupted`.
pub fn mark_interrupted_ordered(
    root: &Path,
    store: &mut TaskStore,
    at: &str,
    window_secs: i64,
) -> Result<Vec<String>, RunError> {
    let now_ms_val = current_epoch_ms();
    let mut seen_ids = std::collections::BTreeSet::new();
    let mut candidates = Vec::new();
    let mut consider_run = |store: &TaskStore, run_id: &str| {
        if !seen_ids.insert(run_id.to_owned()) {
            return;
        }
        if let Ok(Some(row)) = store.agent_run(run_id) {
            if matches!(row.status.as_str(), "running" | "pending")
                && is_within_recovery_window(&row.started_at, at, window_secs)
            {
                candidates.push(row);
            }
        }
    };
    if let Ok(entries) = fs::read_dir(root.join("agent/sessions")) {
        for entry in entries.flatten() {
            let sid = entry.file_name().to_string_lossy().into_owned();
            if let Ok(run_ids) = store.agent_session_run_ids(&sid) {
                for run_id in run_ids {
                    consider_run(store, &run_id);
                }
            }
        }
    }
    if let Ok(entries) = fs::read_dir(root.join("agent/runs")) {
        for entry in entries.flatten() {
            let rid = entry.file_name().to_string_lossy().into_owned();
            consider_run(store, &rid);
        }
    }

    // Step 1 & 2: seal open session events & run artifacts FIRST.
    let mut trace_updates: Vec<(String, String, insar_store::AgentRunFlags)> = Vec::new();
    for row in &candidates {
        let dir = root.join("agent/runs").join(&row.run_id);
        let session_dir = root.join("agent/sessions").join(&row.session_id);
        let _ = seal_open_session_events_on_disk(
            &session_dir,
            &row.run_id,
            "interrupted",
            "应用重启导致运行中断",
            now_ms_val,
        );
        if let Ok(events) = read_trace(&dir) {
            let _ = fs::write(dir.join("journal.md"), journal(&events));
            if let Some(last) = events.last() {
                trace_updates.push((row.run_id.clone(), last.sha256.clone(), run_flags(&events)));
            }
            let mut snapshot = row.clone();
            snapshot.status = "interrupted".to_owned();
            snapshot.ended_at = Some(at.to_owned());
            let record = enrich_run_record_value(serde_json::to_value(&snapshot)?, &events);
            let _ = fs::write(
                dir.join("run.json"),
                serde_json::to_vec_pretty(&safe_value(&record)?)?,
            );
        }
    }

    // Step 3: ONLY AFTER sealing dangling events, reset active run flags in SQLite.
    let empty_hash = "0".repeat(64);
    let mut interrupted = Vec::with_capacity(candidates.len());
    for row in &candidates {
        let rev = row.store_revision_start;
        let trace_hash = trace_updates
            .iter()
            .find(|(id, _, _)| id == &row.run_id)
            .map(|(_, hash, _)| hash.as_str())
            .unwrap_or(&empty_hash);
        let flags = trace_updates
            .iter()
            .find(|(id, _, _)| id == &row.run_id)
            .map(|(_, _, f)| *f)
            .unwrap_or_default();
        store.finish_agent_run(&row.run_id, "interrupted", at, rev, trace_hash, flags)?;
        interrupted.push(row.run_id.clone());
    }
    Ok(interrupted)
}

pub fn mark_interrupted(
    root: &Path,
    store: &mut TaskStore,
    at: &str,
) -> Result<Vec<String>, RunError> {
    mark_interrupted_ordered(root, store, at, STARTUP_RECOVERY_WINDOW_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static RUN_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn make_event(seq: u64, prev: &str, kind: &str, payload: Value) -> TraceEvent {
        let sha_val =
            sha(&serde_json::to_vec(&(seq, &prev.to_owned(), &kind.to_owned(), &payload)).unwrap());
        TraceEvent {
            sequence: seq,
            previous_sha256: prev.to_owned(),
            kind: kind.to_owned(),
            payload,
            sha256: sha_val,
        }
    }

    #[test]
    fn run_extra_usage_extracts_last_prompt_for_new_and_legacy_runs() {
        let root = std::env::temp_dir().join(format!(
            "eostage-run-last-prompt-{}-{}",
            std::process::id(),
            RUN_TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let run_id = "run-multi-call-test";
        let dir = root.join("agent/runs").join(run_id);
        fs::create_dir_all(&dir).unwrap();

        let zero = "0".repeat(64);
        let ev0 = make_event(
            0,
            &zero,
            "model_reply",
            json!({"usage": {"prompt": 13358u64, "completion": 270u64, "cached": 64u64, "reasoning": 204u64}}),
        );
        let ev1 = make_event(
            1,
            &ev0.sha256,
            "model_reply",
            json!({"usage": {"prompt": 102371u64, "completion": 2122u64, "cached": 98624u64, "reasoning": 1093u64}}),
        );
        let events = vec![ev0, ev1];
        assert_eq!(last_trace_usage_prompt(&events), Some(102_371));

        let trace_text = events
            .iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        fs::write(dir.join("trace.jsonl"), trace_text).unwrap();

        // 1. Legacy run.json (has usage_cached_input, lacks usage_last_prompt): falls back to trace.jsonl
        let legacy_json = json!({
            "run_id": run_id,
            "session_id": "sess-1",
            "status": "completed",
            "started_at": "2026-11-16T00:00:00Z",
            "usage_prompt": 576_653u64,
            "usage_completion": 9_339u64,
            "usage_cached_input": 363_840u64,
            "usage_reasoning": 7_063u64,
        });
        fs::write(
            dir.join("run.json"),
            serde_json::to_vec_pretty(&legacy_json).unwrap(),
        )
        .unwrap();
        let (cached, _, reasoning) = run_extra_usage(&root, run_id);
        let last_prompt = run_last_prompt(&root, run_id);
        assert_eq!(cached, Some(363_840));
        assert_eq!(reasoning, Some(7_063));
        assert_eq!(last_prompt, Some(102_371));

        // 2. Enriched new run.json writes usage_last_prompt directly
        let enriched = enrich_run_record_value(legacy_json, &events);
        assert_eq!(enriched["usage_last_prompt"], json!(102_371u64));
        fs::write(
            dir.join("run.json"),
            serde_json::to_vec_pretty(&enriched).unwrap(),
        )
        .unwrap();
        let fast_last_prompt = run_last_prompt(&root, run_id);
        assert_eq!(fast_last_prompt, Some(102_371));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn safe_value_allows_output_token_budgets_and_blocks_real_secret_tokens() {
        use insar_agent_model::{transport::ModelRoute, Message, Protocol};

        let allowed = json!({
            "max_tokens": 4096,
            "budget_tokens": 1024,
            "max_output_tokens": 16384,
            "max_completion_tokens": 8192,
            "generationConfig": { "maxOutputTokens": 16384 },
        });
        assert_eq!(
            safe_value(&allowed).expect("token budgets allowed"),
            allowed
        );

        for secret_key in [
            "token",
            "api_token",
            "access_token",
            "refresh_token",
            "secret_key",
        ] {
            let bad = json!({ secret_key: "opaque-value" });
            assert!(
                matches!(safe_value(&bad), Err(RunError::Unsafe)),
                "expected secret key `{secret_key}` to remain blocked"
            );
        }

        let msgs = vec![
            Message {
                role: "system".into(),
                content: "你是 EOStage 遥感科研助手。".into(),
            },
            Message {
                role: "user".into(),
                content: "写一段 InSAR 公式".into(),
            },
        ];

        for (protocol, url) in [
            (Protocol::Responses, "https://example.invalid/v1"),
            (
                Protocol::GoogleGemini,
                "https://generativelanguage.googleapis.com/v1beta",
            ),
        ] {
            let route = ModelRoute::new(protocol, url, "test-model")
                .expect("route")
                .with_max_output_tokens(Some(16384));
            let (_, body) = route.request(&msgs, &[]).expect("request body");
            assert_eq!(
                safe_value(&body).expect("outbound safe_value must accept model route budget"),
                body
            );
        }
    }

    #[test]
    fn rfc3339_ms_formats_millisecond_precision() {
        let ts = UNIX_EPOCH + std::time::Duration::from_millis(1_766_294_400_345);
        let formatted = rfc3339_ms(ts);
        assert!(
            formatted.ends_with(".345Z"),
            "expected millisecond suffix .345Z, got {formatted}"
        );
        assert_eq!(formatted.len(), 24);
    }

    #[test]
    fn collect_dangling_stream_closures_seals_open_thinking_and_tool_round_preserving_step_index() {
        let dir = std::env::temp_dir().join(format!(
            "insar-agent-seal-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let events_path = dir.join("events.jsonl");
        let lines = [
            json!({
                "seq": 1,
                "kind": "thinking",
                "payload": {
                    "run_id": "run-seal",
                    "step_index": 3,
                    "status": "thinking",
                    "text": "正在推演基线",
                    "started_at_ms": 10_000u64,
                }
            }),
            json!({
                "seq": 2,
                "kind": "tool_round",
                "payload": {
                    "run_id": "run-seal",
                    "call_id": "call-open",
                    "tool_id": "copernicus_pod_orbit",
                    "status": "running",
                    "started_at": "2026-12-21T00:00:00.000Z",
                }
            }),
            json!({
                "seq": 3,
                "kind": "tool_round",
                "payload": {
                    "run_id": "run-seal",
                    "call_id": "call-closed",
                    "tool_id": "search_scenes",
                    "status": "done",
                    "duration_ms": 250u64,
                }
            }),
        ];
        let body = lines
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        fs::write(&events_path, body).expect("write events.jsonl");

        let (max_seq, closures) = collect_dangling_stream_closures(
            &events_path,
            "run-seal",
            "cancelled",
            "工具执行已取消",
            12_750,
        )
        .expect("collect closures");
        assert_eq!(max_seq, 3);
        assert_eq!(closures.len(), 2);

        let thinking_close = closures
            .iter()
            .find(|(k, _)| k == "thinking")
            .expect("thinking closure");
        assert_eq!(thinking_close.1["step_index"], 3);
        assert_eq!(thinking_close.1["status"], "done");
        assert_eq!(thinking_close.1["thinking_ms"], 2_750);

        let tool_close = closures
            .iter()
            .find(|(k, _)| k == "tool_round")
            .expect("tool_round closure");
        assert_eq!(tool_close.1["call_id"], "call-open");
        assert_eq!(tool_close.1["status"], "cancelled");
        assert_eq!(tool_close.1["summary_zh"], "工具执行已取消");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_interrupted_seals_dangling_events_jsonl_on_startup_recovery() {
        let root = std::env::temp_dir().join(format!(
            "insar-agent-interrupt-seal-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let session_dir = root.join("agent/sessions/sess-rec");
        let run_dir = root.join("agent/runs/run-rec");
        fs::create_dir_all(&session_dir).expect("session dir");
        fs::create_dir_all(&run_dir).expect("run dir");

        let mut store = TaskStore::open(root.join("store.sqlite")).expect("sqlite store");
        store
            .start_agent_run(&AgentRunRow {
                run_id: "run-rec".into(),
                session_id: "sess-rec".into(),
                origin: "in_app".into(),
                client_label: None,
                started_at: rfc3339_ms(SystemTime::now()),
                ended_at: None,
                status: "running".into(),
                model_route: Some("test-model".into()),
                catalog_version: 1,
                catalog_sha256: "a".repeat(64),
                app_version: "test".into(),
                source_commit: "fixture".into(),
                store_revision_start: 0,
                store_revision_end: None,
                record_dir: "agent/runs/run-rec".into(),
                trace_sha256: None,
                reproduces_run_id: None,
                reasoning_off_refused: false,
                truncated: false,
                usage_prompt: None,
                usage_completion: None,
            })
            .expect("insert running row");

        let events_path = session_dir.join("events.jsonl");
        let open_events = format!(
            "{}\n{}\n",
            json!({
                "seq": 1,
                "kind": "thinking",
                "payload": {
                    "run_id": "run-rec",
                    "step_index": 1,
                    "status": "thinking",
                    "text": "断电前思考",
                    "started_at_ms": 1_000u64,
                }
            }),
            json!({
                "seq": 2,
                "kind": "tool_round",
                "payload": {
                    "run_id": "run-rec",
                    "call_id": "call-rec",
                    "tool_id": "web_search",
                    "status": "running",
                }
            })
        );
        fs::write(&events_path, open_events).expect("write events.jsonl");

        let interrupted = mark_interrupted(&root, &mut store, &rfc3339_ms(SystemTime::now()))
            .expect("mark_interrupted");
        assert_eq!(interrupted, vec!["run-rec".to_owned()]);
        let row = store.agent_run("run-rec").expect("read row").expect("row");
        assert_eq!(row.status, "interrupted");

        let (max_seq, remaining) = collect_dangling_stream_closures(
            &events_path,
            "run-rec",
            "interrupted",
            "工具执行已中断",
            5_000,
        )
        .expect("re-scan");
        assert_eq!(max_seq, 4);
        assert!(
            remaining.is_empty(),
            "startup recovery must leave zero dangling thinking/tool_round events"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ordered_startup_recovery_skips_runs_older_than_30_minutes() {
        let root = std::env::temp_dir().join(format!(
            "insar-agent-recovery-window-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let session_dir = root.join("agent/sessions/sess-win");
        fs::create_dir_all(&session_dir).expect("session dir");
        fs::create_dir_all(root.join("agent/runs/run-old")).expect("old run dir");
        fs::create_dir_all(root.join("agent/runs/run-recent")).expect("recent run dir");

        let now = SystemTime::now();
        let old_time = now - std::time::Duration::from_secs(45 * 60);
        let recent_time = now - std::time::Duration::from_secs(5 * 60);

        let mut store = TaskStore::open(root.join("store.sqlite")).expect("sqlite store");
        for (id, started) in [
            ("run-old", rfc3339_ms(old_time)),
            ("run-recent", rfc3339_ms(recent_time)),
        ] {
            store
                .start_agent_run(&AgentRunRow {
                    run_id: id.into(),
                    session_id: "sess-win".into(),
                    origin: "in_app".into(),
                    client_label: None,
                    started_at: started,
                    ended_at: None,
                    status: "running".into(),
                    model_route: Some("test-model".into()),
                    catalog_version: 1,
                    catalog_sha256: "a".repeat(64),
                    app_version: "test".into(),
                    source_commit: "fixture".into(),
                    store_revision_start: 0,
                    store_revision_end: None,
                    record_dir: format!("agent/runs/{id}"),
                    trace_sha256: None,
                    reproduces_run_id: None,
                    reasoning_off_refused: false,
                    truncated: false,
                    usage_prompt: None,
                    usage_completion: None,
                })
                .expect("insert run");
        }
        let events_path = session_dir.join("events.jsonl");
        fs::write(
            &events_path,
            format!(
                "{}\n",
                json!({
                    "seq": 1,
                    "kind": "tool_round",
                    "payload": {
                        "run_id": "run-recent",
                        "call_id": "call-recent",
                        "tool_id": "geo_compute",
                        "status": "running"
                    }
                })
            ),
        )
        .expect("write events");

        let recovered = mark_interrupted_ordered(
            &root,
            &mut store,
            &rfc3339_ms(now),
            STARTUP_RECOVERY_WINDOW_SECS,
        )
        .expect("ordered recovery");
        assert_eq!(recovered, vec!["run-recent".to_owned()]);
        assert_eq!(
            store.agent_run("run-recent").unwrap().unwrap().status,
            "interrupted"
        );
        assert_eq!(
            store.agent_run("run-old").unwrap().unwrap().status,
            "running",
            "runs older than 30 minutes must not be swept by startup recovery"
        );
        let (_, remaining) = collect_dangling_stream_closures(
            &events_path,
            "run-recent",
            "interrupted",
            "工具执行已中断",
            5_000,
        )
        .expect("re-scan");
        assert!(remaining.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn safe_value_allows_canonical_artifact_handles_and_rejects_malformed_uris() {
        let valid_sha = "0123456789abcdef".repeat(4);
        let blob_uri = format!("blob:sha256:{valid_sha}");
        for valid in [
            json!("local://run-01/2.log"),
            json!("[spilled artifact local://run_2026-01.a/42.log | 40960 bytes]"),
            json!("stac://S1A_IW_SLC_20260101"),
            json!(blob_uri),
            json!({
                "note": format!(
                    "See local://run-01/3.log, stac://S1A_IW_SLC_20260101, and {blob_uri}."
                )
            }),
        ] {
            assert_eq!(
                safe_value(&valid).expect("canonical handle must pass safe_value"),
                valid
            );
        }

        for malformed in [
            json!("local://../secret.log"),
            json!("local://../etc/passwd"),
            json!("local://run-01/1.log/extra"),
            json!("local://run-01/notnum.log"),
            json!("stac://../secret"),
            json!("C:/foo/bar.tif"),
            json!("file:///etc/passwd"),
        ] {
            assert!(
                matches!(safe_value(&malformed), Err(RunError::Unsafe)),
                "malformed URI must fail closed in safe_value: {malformed}"
            );
        }
    }
}
