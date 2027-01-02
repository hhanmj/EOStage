//! Unified Agent Code Runner Tauri IPC, async execution, cancellation registry, and dual-engine lineage.

use std::{
    collections::HashMap,
    fmt::Display,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};

use base64::Engine as _;
use insar_agent::{
    compute_target::MountBinding,
    data_uri::DataURI,
    geo_compute::*,
    local_files::{
        classify_workspace_path, write_atomic_in_place, WorkspacePathPolicy, WorkspaceZone,
    },
    script_artifact::*,
    session::StoreAccess,
};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::{
    agent::{agent_error, AgentHostState},
    code_runner_store::CodeRunnerStore,
    commands::validate_application_window,
    compute_local::{
        execute_geo_compute_request_with_stream, redact_paths_preserve_trace, StreamLogSink,
    },
    error::ShellError,
    gee_cloud_suite as gee,
    gee_cloud_suite::script_runner as gee_sr,
};

const MAX_LOG_BYTES: usize = 256 * 1024;
const MAX_CLOUD_GEE_SCRIPT_BYTES: usize = 64 * 1024;
const MAX_GEE_PREVIEW_DATA_URL_BYTES: usize = 16 * 1024 * 1024;
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
static RUN_SEQ: AtomicU64 = AtomicU64::new(1);

fn err(code: &str, msg: impl Display) -> ShellError {
    let mut e = ShellError::with_code(code, "code_runner.error");
    e.context = Some(msg.to_string());
    e
}

fn me<E: Display>(c: &'static str) -> impl FnOnce(E) -> ShellError {
    move |e| err(c, e)
}

#[derive(Default)]
struct ActiveRunState {
    runs: HashMap<String, (String, Arc<AtomicBool>)>,
    active_scripts: HashMap<String, String>,
}

#[derive(Default)]
pub struct ActiveCodeRunRegistry {
    state: Mutex<ActiveRunState>,
    idle_cvar: Condvar,
}

impl ActiveCodeRunRegistry {
    fn lock(&self) -> std::sync::MutexGuard<'_, ActiveRunState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn try_register(
        &self,
        workspace_id: &str,
        script_id: &str,
        run_id: &str,
    ) -> Result<Arc<AtomicBool>, String> {
        let mut guard = self.lock();
        let script_key = format!("{workspace_id}::{script_id}");
        if guard.active_scripts.contains_key(&script_key) {
            return Err("CODE_RUNNER_ALREADY_RUNNING".into());
        }
        let flag = Arc::new(AtomicBool::new(false));
        guard
            .active_scripts
            .insert(script_key.clone(), run_id.to_owned());
        guard
            .runs
            .insert(run_id.to_owned(), (script_key, Arc::clone(&flag)));
        Ok(flag)
    }

    pub fn cancel(&self, id: &str) -> bool {
        self.lock().runs.get(id).is_some_and(|(_, f)| {
            f.store(true, Ordering::SeqCst);
            true
        })
    }

    pub fn remove(&self, id: &str) {
        let mut guard = self.lock();
        if let Some((script_key, _)) = guard.runs.remove(id) {
            guard.active_scripts.remove(&script_key);
        }
        if guard.runs.is_empty() {
            self.idle_cvar.notify_all();
        }
    }

    pub fn cancel_all(&self) {
        self.lock()
            .runs
            .values()
            .for_each(|(_, f)| f.store(true, Ordering::SeqCst));
    }

    pub fn wait_for_idle(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut guard = self.lock();
        while !guard.runs.is_empty() {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (next_guard, res) = self
                .idle_cvar
                .wait_timeout(guard, rem)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next_guard;
            if res.timed_out() {
                break;
            }
        }
    }
}

struct RunGuard {
    app: AppHandle,
    run_id: String,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if let Some(reg) = self.app.try_state::<ActiveCodeRunRegistry>() {
            reg.remove(&self.run_id);
        }
    }
}

struct RunRegistrationGuard<'a> {
    registry: &'a ActiveCodeRunRegistry,
    run_id: String,
    disarmed: bool,
}

impl<'a> RunRegistrationGuard<'a> {
    fn new(registry: &'a ActiveCodeRunRegistry, run_id: String) -> Self {
        Self {
            registry,
            run_id,
            disarmed: false,
        }
    }

    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for RunRegistrationGuard<'_> {
    fn drop(&mut self) {
        if !self.disarmed {
            self.registry.remove(&self.run_id);
        }
    }
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    let mut idx = max_bytes.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn scrub_prefixed_token(input: &str, pfx: &str, ci: bool, mask: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut r = input;
    let lp = pfx.to_ascii_lowercase();
    while let Some(i) = if ci {
        r.to_ascii_lowercase().find(&lp)
    } else {
        r.find(pfx)
    } {
        out.push_str(&r[..i]);
        let a = &r[i + pfx.len()..];
        let n = a
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || b"._-~+/=".contains(b))
            .count();
        out.push_str(if n > 0 { mask } else { &r[i..i + pfx.len()] });
        r = &a[n..];
    }
    out + r
}

fn scrub_env_assignment(input: &str, key: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut r = input;
    while let Some(i) = r.find(key) {
        out.push_str(&r[..i]);
        out.push_str(replacement);
        let mut rest = &r[i + key.len()..];
        let trimmed = rest.trim_start_matches([' ', '\t', '"', '\'', ']']);
        if let Some(after_sep) = trimmed
            .strip_prefix('=')
            .or_else(|| trimmed.strip_prefix(':'))
        {
            let after_ws = after_sep.trim_start_matches([' ', '\t']);
            if let Some(quote) = after_ws
                .as_bytes()
                .first()
                .copied()
                .filter(|b| *b == b'"' || *b == b'\'')
            {
                let inner = &after_ws[1..];
                let end = inner.find(quote as char).map_or(inner.len(), |pos| pos + 1);
                out.push_str("=[REDACTED_TOKEN]");
                rest = &inner[end..];
            } else {
                let n = after_ws
                    .bytes()
                    .take_while(|b| !b.is_ascii_whitespace() && !b",;]})\"'".contains(b))
                    .count();
                out.push_str("=[REDACTED_TOKEN]");
                rest = &after_ws[n..];
            }
        }
        r = rest;
    }
    out + r
}

fn scrub_home_prefixes(input: &str) -> String {
    let mut s = input.to_owned();
    for (pfx, mask) in [("/Users/", "/Users/<user>"), ("/home/", "/home/<user>")] {
        let mut out = String::with_capacity(s.len());
        let mut r = s.as_str();
        while let Some(i) = r.find(pfx) {
            out.push_str(&r[..i]);
            let after = &r[i + pfx.len()..];
            let n = after
                .bytes()
                .take_while(|b| !b"/\\\r\n\t \"'`".contains(b))
                .count();
            if n > 0 {
                out.push_str(mask);
                r = &after[n..];
            } else {
                out.push_str(pfx);
                r = after;
            }
        }
        out.push_str(r);
        s = out;
    }
    // Windows drive Users path (drive letter + colon + 1..=4 backslashes or '/' + Users +
    // 1..=4 backslashes or '/' + username, including JSON-escaped paths and spaced usernames).
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < chars.len() {
        let mut win_prefix_len = None;
        if chars[i].is_ascii_alphabetic() && chars.get(i + 1) == Some(&':') {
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
                    win_prefix_len = Some(sep2_start + sep2_len - i);
                }
            }
        }
        if let Some(plen) = win_prefix_len {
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

            let user_start = i + plen;
            let mut probe = user_start;
            let mut sep_end = None;
            let max_probe = (user_start + 64).min(chars.len());
            while probe < max_probe {
                let c = chars[probe];
                if matches!(c, '\\' | '/') {
                    if probe > user_start && chars[probe - 1] != ' ' {
                        sep_end = Some(probe);
                    }
                    break;
                }
                if let Some(q) = opening_quote {
                    if c == q {
                        if probe > user_start {
                            let mut end_idx = probe;
                            while end_idx > user_start && chars[end_idx - 1] == ' ' {
                                end_idx -= 1;
                            }
                            if end_idx > user_start {
                                sep_end = Some(end_idx);
                            }
                        }
                        break;
                    }
                }
                if matches!(c, '\n' | '\r') {
                    if (preceded_by_assignment || at_line_start) && probe > user_start {
                        let mut end_idx = probe;
                        while end_idx > user_start && chars[end_idx - 1] == ' ' {
                            end_idx -= 1;
                        }
                        if end_idx > user_start {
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
                        && probe > user_start
                        && matches!(c, ',' | ';' | ')' | ']' | '}')
                    {
                        let mut end_idx = probe;
                        while end_idx > user_start && chars[end_idx - 1] == ' ' {
                            end_idx -= 1;
                        }
                        if end_idx > user_start {
                            sep_end = Some(end_idx);
                        }
                    }
                    break;
                }
                probe += 1;
            }
            if sep_end.is_none()
                && probe == chars.len()
                && probe > user_start
                && (preceded_by_assignment || at_line_start)
            {
                let mut end_idx = probe;
                while end_idx > user_start && chars[end_idx - 1] == ' ' {
                    end_idx -= 1;
                }
                if end_idx > user_start {
                    sep_end = Some(end_idx);
                }
            }
            let user_end = if let Some(end_idx) = sep_end {
                end_idx
            } else {
                let mut end = user_start;
                while end < chars.len()
                    && !matches!(
                        chars[end],
                        '/' | '\\' | '\r' | '\n' | '\t' | ' ' | '"' | '\'' | '`'
                    )
                {
                    end += 1;
                }
                end
            };
            if user_end > user_start {
                out.push_str("<drive>:/Users/<user>");
                i = user_end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn scrub_bearer_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let at_word_start =
            i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if at_word_start && i + 6 < bytes.len() && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer") {
            let ws_start = i + 6;
            let ws_len = bytes[ws_start..]
                .iter()
                .take_while(|b| **b == b' ' || **b == b'\t')
                .count();
            if ws_len > 0 {
                let tok_start = ws_start + ws_len;
                let tok_len = bytes[tok_start..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric() || b"._-~+/=".contains(b))
                    .count();
                if tok_len > 0 {
                    out.push_str("Bearer [REDACTED_TOKEN]");
                    i = tok_start + tok_len;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Non-truncating diagnostic/log redactor scrubbing GEE tokens, OAuth/Bearer/API keys,
/// and local user home paths while preserving Python traceback file/line info.
pub fn redact_code_runner_log(raw: &str, ws_root: Option<&Path>) -> String {
    let s = redact_paths_preserve_trace(raw, ws_root);
    let s = scrub_env_assignment(&s, "EOSTAGE_GEE_ACCESS_TOKEN", "[REDACTED_GEE_ENV]");
    let s = scrub_prefixed_token(&s, "ya29.", false, "[REDACTED_OAUTH_TOKEN]");
    let s = scrub_bearer_tokens(&s);
    let s = scrub_prefixed_token(&s, "AIza", false, "[REDACTED_API_KEY]");
    scrub_home_prefixes(&s)
}

fn is_non_user_traceback_frame(file_path: &str) -> bool {
    let trimmed = file_path.trim();
    let norm = trimmed.replace('\\', "/");
    let lower = norm.to_ascii_lowercase();
    lower.is_empty()
        || lower == "<string>"
        || lower == "<stdin>"
        || lower == "<path>"
        || lower.starts_with("<frozen ")
        || lower == "_eostage_runner.py"
        || lower.ends_with("/_eostage_runner.py")
        || lower.contains("site-packages")
        || lower.contains("dist-packages")
        || lower.contains("/lib/python")
        || trimmed.contains("\\Lib\\")
        || norm.contains("/Lib/")
}

fn is_preferred_user_frame(file_path: &str, script_rel_path: &str) -> bool {
    let norm_frame = file_path.trim().replace('\\', "/");
    let norm_script = script_rel_path.trim().replace('\\', "/");
    let script_name = norm_script
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    if !norm_script.is_empty()
        && (norm_frame == norm_script || norm_frame.ends_with(&format!("/{norm_script}")))
    {
        return true;
    }
    if !script_name.is_empty()
        && (norm_frame == script_name || norm_frame.ends_with(&format!("/{script_name}")))
    {
        return true;
    }
    matches!(
        norm_frame.rsplit('/').next().unwrap_or(""),
        "user_gee_script.py" | "user_script.py"
    )
}

fn extract_python_error_line(text: &str, script_rel_path: &str) -> Option<u32> {
    let mut preferred_line: Option<u32> = None;
    let mut fallback_user_line: Option<u32> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(after_file) = trimmed.strip_prefix("File \"") else {
            continue;
        };
        let Some((file_path, rest)) = after_file.split_once("\", line ") else {
            continue;
        };
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let Ok(n) = digits.parse::<u32>() else {
            continue;
        };
        if n == 0 || is_non_user_traceback_frame(file_path) {
            continue;
        }
        if is_preferred_user_frame(file_path, script_rel_path) {
            preferred_line = Some(n);
        } else {
            fallback_user_line = Some(n);
        }
    }
    preferred_line.or(fallback_user_line)
}

fn summarize_error_text(text: &str) -> Option<String> {
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
    let max_idx = floor_char_boundary(line, 240);
    Some(line[..max_idx].to_owned())
}

const MAX_TRACKED_STDERR_BYTES: usize = 64 * 1024;

fn emit_redacted_error_to_sink(sink: &StreamLogSink, redacted_err: &str) {
    if !redacted_err.trim().is_empty() {
        sink("stderr", redacted_err);
    }
}

fn emit_redacted_error_to_sink_dedup(
    sink: &StreamLogSink,
    emitted_stderr: &Mutex<String>,
    redacted_err: &str,
) {
    if redacted_err.trim().is_empty() {
        return;
    }
    let already_emitted = {
        let guard = emitted_stderr
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !guard.is_empty()
            && summarize_error_text(redacted_err)
                .as_deref()
                .is_some_and(|summary| guard.contains(summary))
    };
    if !already_emitted {
        emit_redacted_error_to_sink(sink, redacted_err);
    }
}

fn persist_error_run_log(
    ws_root: &Path,
    pol: &WorkspacePathPolicy,
    run_id: &str,
    redacted_err: &str,
) {
    if redacted_err.trim().is_empty() {
        return;
    }
    if run_id.is_empty()
        || run_id == "."
        || run_id == ".."
        || run_id.contains('/')
        || run_id.contains('\\')
    {
        return;
    }
    if fs::symlink_metadata(ws_root).is_ok_and(|m| m.file_type().is_symlink())
        || fs::symlink_metadata(&pol.scratch_dir).is_ok_and(|m| m.file_type().is_symlink())
    {
        return;
    }
    let (Ok(ws_canon), Ok(scratch_canon)) = (
        fs::canonicalize(ws_root),
        fs::canonicalize(&pol.scratch_dir),
    ) else {
        return;
    };
    if !scratch_canon.starts_with(&ws_canon)
        || pol
            .scratch_dir
            .components()
            .chain(scratch_canon.components())
            .any(|c| c.as_os_str().eq_ignore_ascii_case(".eostage"))
    {
        return;
    }
    let combined_path = pol
        .scratch_dir
        .join(".runs")
        .join(run_id)
        .join("combined.log");
    if !matches!(
        classify_workspace_path(&combined_path, pol),
        Ok(WorkspaceZone::WritableScratch)
    ) {
        return;
    }
    let content = format!("=== STDOUT ===\n\n=== STDERR ===\n{redacted_err}\n");
    let _ = write_atomic_in_place(&combined_path, content.as_bytes(), pol);
}

fn truncate_log_chunk(state: &mut (usize, u64, bool), txt: &str) -> Option<(String, u64, bool)> {
    if state.2 {
        return None;
    }
    let seq = state.1;
    state.1 = state.1.saturating_add(1);
    if state.0 >= MAX_LOG_BYTES || state.0.saturating_add(txt.len()) > MAX_LOG_BYTES {
        let rem = MAX_LOG_BYTES.saturating_sub(state.0);
        let cut = floor_char_boundary(txt, rem);
        let mut body = String::with_capacity(cut + 40);
        if cut > 0 {
            body.push_str(&txt[..cut]);
            if !body.ends_with('\n') {
                body.push('\n');
            }
        }
        body.push_str("[log stream truncated at 256 KiB]\n");
        state.0 = MAX_LOG_BYTES;
        state.2 = true;
        return Some((body, seq, true));
    }
    state.0 = state.0.saturating_add(txt.len());
    Some((txt.to_owned(), seq, false))
}

fn log_sink(
    app: AppHandle,
    run_id: String,
    sid: String,
    ws: PathBuf,
) -> (StreamLogSink, Arc<Mutex<String>>) {
    let state = Arc::new(Mutex::new((0usize, 0u64, false)));
    let emitted_stderr = Arc::new(Mutex::new(String::new()));
    let emitted_stderr_cb = Arc::clone(&emitted_stderr);
    let sink: StreamLogSink = Arc::new(move |stream: &str, line: &str| {
        let mut txt = redact_code_runner_log(line, Some(&ws));
        if !txt.ends_with('\n') {
            txt.push('\n');
        }
        let emitted = {
            let mut guard = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            truncate_log_chunk(&mut guard, &txt)
        };
        if let Some((body, seq, truncated)) = emitted {
            if stream == "stderr" {
                let mut buf = emitted_stderr_cb
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let rem = MAX_TRACKED_STDERR_BYTES.saturating_sub(buf.len());
                if rem > 0 {
                    let cut = floor_char_boundary(&body, rem);
                    buf.push_str(&body[..cut]);
                }
            }
            let ev = json!({
                "run_id": run_id,
                "script_id": sid,
                "stream": stream,
                "seq": seq,
                "text": body,
                "truncated": truncated,
            });
            crate::emit_host_event(&app, "code_runner:log_chunk", ev);
        }
    });
    (sink, emitted_stderr)
}

struct WsCtx {
    root: PathBuf,
    mounts: Vec<MountBinding>,
    ro: Vec<PathBuf>,
    aoi: Option<[f64; 4]>,
}

fn resolve_clean_workspace_root(
    root_dir: Option<&str>,
    scratch_root: &str,
) -> Result<PathBuf, ShellError> {
    let clean_scratch =
        crate::workspace_commands::strip_windows_verbatim_disk_prefix(scratch_root)?;
    match root_dir {
        Some(raw) => Ok(PathBuf::from(
            crate::workspace_commands::strip_windows_verbatim_disk_prefix(raw)?,
        )),
        None => {
            let sr = Path::new(&clean_scratch);
            Ok(sr.parent().unwrap_or(sr).to_path_buf())
        }
    }
}

fn load_ws(app: &AppHandle, ws_id: &str) -> Result<WsCtx, ShellError> {
    let host = app
        .try_state::<AgentHostState>()
        .ok_or_else(|| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?;
    let (ws, mounts, sp) = host
        .application()
        .with_store(|s| {
            Ok::<_, String>((
                s.get_workspace(ws_id).map_err(|e| e.to_string())?,
                s.list_workspace_mounts(ws_id).map_err(|e| e.to_string())?,
                s.get_workspace_spatial_context(ws_id)
                    .map_err(|e| e.to_string())?,
            ))
        })
        .map_err(agent_error)?
        .map_err(me("CODE_RUNNER_STORE_LOOKUP"))?;
    let ws = ws.ok_or_else(|| err("CODE_RUNNER_WORKSPACE_NOT_FOUND", ws_id))?;
    let root = resolve_clean_workspace_root(ws.root_dir.as_deref(), &ws.scratch_root)?;
    let (mut mounts_out, mut ro) = (Vec::new(), Vec::new());
    for m in mounts
        .into_iter()
        .filter(|m| m.access_mode.as_str() == "read_only_mount")
    {
        if let Ok(uri) = DataURI::parse(&m.uri) {
            if let DataURI::File { ref path } = uri {
                ro.push(path.clone());
            }
            mounts_out.push(MountBinding {
                alias: m.alias,
                uri,
                read_only: true,
            });
        }
    }
    let aoi = sp.and_then(|s| {
        s.aoi_bbox_json
            .as_deref()
            .and_then(crate::agent::parse_workspace_aoi_bbox_json)
    });
    Ok(WsCtx {
        root,
        mounts: mounts_out,
        ro,
        aoi,
    })
}

fn store(w: &WebviewWindow, app: &AppHandle, ws_id: &str) -> Result<CodeRunnerStore, ShellError> {
    validate_application_window(w)?;
    Ok(CodeRunnerStore::from_workspace_root(
        &load_ws(app, ws_id)?.root,
    ))
}

fn status_str(st: GeoComputeStatus) -> &'static str {
    match st {
        GeoComputeStatus::Succeeded => "succeeded",
        GeoComputeStatus::Failed => "failed",
        GeoComputeStatus::TimedOut => "timed_out",
        GeoComputeStatus::Cancelled => "cancelled",
    }
}

struct ArchivedGeePreview {
    rel_path: String,
    size_bytes: u64,
    sha256: String,
    preview_data_url: Option<String>,
}

fn archive_gee_preview_to_workspace(
    ws_root: &Path,
    output_rel_dir: &str,
    script_id: &str,
    run_id: &str,
    src_preview_path: &str,
) -> Option<ArchivedGeePreview> {
    let norm_dir = validate_output_rel_dir(output_rel_dir, script_id).ok()?;
    let src = Path::new(src_preview_path);
    if !src.is_file() {
        return None;
    }
    let bytes = fs::read(src).ok().filter(|b| !b.is_empty())?;
    if fs::symlink_metadata(ws_root).is_ok_and(|m| m.file_type().is_symlink()) {
        return None;
    }
    let mut ancestor = ws_root.to_path_buf();
    for seg in norm_dir.split('/') {
        ancestor.push(seg);
        if fs::symlink_metadata(&ancestor).is_ok_and(|m| m.file_type().is_symlink()) {
            return None;
        }
    }
    let dest_rel = format!("{norm_dir}/{run_id}_preview.png");
    let dest_dir = ws_root.join(&norm_dir);
    fs::create_dir_all(&dest_dir).ok()?;
    let ws_canon = fs::canonicalize(ws_root).ok()?;
    let dir_canon = fs::canonicalize(&dest_dir).ok()?;
    if !dir_canon.starts_with(&ws_canon) {
        return None;
    }
    let dest_path = dest_dir.join(format!("{run_id}_preview.png"));
    if fs::symlink_metadata(&dest_path).is_ok_and(|m| m.file_type().is_symlink()) {
        return None;
    }
    fs::write(&dest_path, &bytes).ok()?;
    let preview_data_url = (bytes.len() <= MAX_GEE_PREVIEW_DATA_URL_BYTES
        && bytes.starts_with(PNG_SIGNATURE))
    .then(|| {
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        format!("data:image/png;base64,{encoded}")
    });
    Some(ArchivedGeePreview {
        rel_path: dest_rel,
        size_bytes: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
        preview_data_url,
    })
}

fn finalize_cloud_gee_execution_outputs(
    ws_root: &Path,
    output_rel_dir: &str,
    script_id: &str,
    run_id: &str,
    aoi: [f64; 4],
    val: &Value,
    sink: &StreamLogSink,
) -> (Vec<LineageOutput>, Vec<Value>, Vec<Value>) {
    let mut lineage_outputs: Vec<LineageOutput> = Vec::new();
    let mut files: Vec<Value> = Vec::new();
    let mut layer_records: Vec<Value> = Vec::new();

    if let Some(res_val) = val.get("result").filter(|v| !v.is_null()) {
        let formatted = match res_val {
            Value::String(s) => s.clone(),
            other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
        };
        if !formatted.trim().is_empty() {
            let redacted = redact_code_runner_log(&formatted, Some(ws_root));
            sink("stdout", &format!("RESULT = {redacted}"));
        }
    }

    let mut preview_data_url: Option<String> = None;
    if let Some(src_preview) = val.get("preview_png_path").and_then(Value::as_str) {
        if let Some(archived) = archive_gee_preview_to_workspace(
            ws_root,
            output_rel_dir,
            script_id,
            run_id,
            src_preview,
        ) {
            preview_data_url = archived.preview_data_url;
            files.push(json!({
                "rel_path": archived.rel_path,
                "size_bytes": archived.size_bytes,
                "kind": "png",
            }));
            lineage_outputs.push(LineageOutput {
                rel_path: archived.rel_path,
                sha256: archived.sha256,
                size_bytes: archived.size_bytes,
                fingerprint_strategy: None,
                valid_fraction: None,
                crs: None,
            });
        }
    }

    let tile_url = val
        .get("tile_url_template")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(tile_url) = tile_url {
        let mut rec = json!({
            "layer_key": "gee_tile_0",
            "kind": "gee_tile",
            "tile_url_template": tile_url,
            "bbox": aoi,
        });
        if let Some(ref data_url) = preview_data_url {
            rec["preview_data_url"] = json!(data_url);
        }
        layer_records.push(rec);
    } else if let Some(ref data_url) = preview_data_url {
        layer_records.push(json!({
            "layer_key": "gee_preview_0",
            "kind": "raster_image",
            "preview_data_url": data_url,
            "bbox": aoi,
        }));
    }

    if let Some(vec_gj) = val.get("vector_geojson").filter(|v| !v.is_null()) {
        layer_records.push(json!({
            "layer_key": "gee_vector_0",
            "kind": "geojson",
            "geojson": vec_gj,
            "bbox": aoi,
        }));
    }

    (lineage_outputs, files, layer_records)
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct CodeRunnerRegisterScriptPayload {
    pub workspace_id: String,
    #[serde(default)]
    pub script_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub session_id: Option<String>,
    pub target: ScriptComputeTarget,
    pub script_rel_path: String,
    pub code: String,
    #[serde(default)]
    pub parameters: Vec<ScriptParameterBinding>,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
}

/// Derives a deterministic, valid `script_id` from a validated workspace-relative script path.
pub(crate) fn derive_code_runner_script_id(rel_path: &str) -> String {
    let norm = rel_path.trim().replace('\\', "/");
    let stripped = norm
        .strip_prefix("scripts/gee/")
        .or_else(|| norm.strip_prefix("scripts/"))
        .or_else(|| norm.strip_prefix("scratch/"))
        .unwrap_or(&norm);
    let stem = stripped
        .strip_suffix(".py")
        .or_else(|| stripped.strip_suffix(".js"))
        .unwrap_or(stripped);

    let mut sanitized = String::with_capacity(stem.len().min(64));
    let mut had_non_ascii_or_replaced = false;
    let mut prev_underscore = false;
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            if ch == '_' {
                if !prev_underscore && !sanitized.is_empty() {
                    sanitized.push('_');
                    prev_underscore = true;
                }
            } else {
                sanitized.push(ch);
                prev_underscore = false;
            }
        } else {
            had_non_ascii_or_replaced = true;
            if !prev_underscore && !sanitized.is_empty() {
                sanitized.push('_');
                prev_underscore = true;
            }
        }
    }
    let cleaned = sanitized.trim_matches(['_', '-']).to_owned();
    let hash = sha256_hex(norm.as_bytes());
    let short_hash = &hash[..8];

    let mut candidate = if cleaned.is_empty() {
        format!("scr_{short_hash}")
    } else if !cleaned.as_bytes()[0].is_ascii_alphanumeric() {
        format!("scr_{cleaned}")
    } else if had_non_ascii_or_replaced {
        format!("{cleaned}_{}", &hash[..6])
    } else {
        cleaned
    };

    if candidate.len() > 64 {
        let prefix_len = 64 - 9;
        let prefix = candidate[..prefix_len].trim_end_matches(['_', '-']);
        candidate = if prefix.is_empty() {
            format!("scr_{short_hash}")
        } else {
            format!("{prefix}_{short_hash}")
        };
    }
    if validate_script_id(&candidate).is_err() {
        return format!("scr_{short_hash}");
    }
    candidate
}

/// Resolves an auto-derived `script_id` for `norm_rel` inside `store`:
/// 1. Reuses any existing artifact in `workspace_id` with the exact same normalized `script_rel_path`.
/// 2. Otherwise starts from `derive_code_runner_script_id(norm_rel)`.
/// 3. If that candidate ID is already occupied by a different `script_rel_path` (e.g. `scratch/foo.py`
///    colliding with `scripts/foo.py` or `scripts/gee/foo.py`), appends a deterministic `_{short_hash}`
///    suffix of `norm_rel` so distinct paths never overwrite each other.
pub(crate) fn resolve_auto_script_id(
    store: &CodeRunnerStore,
    workspace_id: &str,
    norm_rel: &str,
) -> String {
    if let Ok(list) = store.list_scripts() {
        if let Some(existing) = list.into_iter().find(|a| {
            a.script_rel_path.replace('\\', "/") == norm_rel
                && a.zone_w_output.workspace_id == workspace_id
        }) {
            return existing.script_id;
        }
    }
    let base = derive_code_runner_script_id(norm_rel);
    let collides = match store.get_script(&base, None) {
        Ok((existing_art, _, _, _)) => {
            existing_art.script_rel_path.replace('\\', "/") != norm_rel
                || existing_art.zone_w_output.workspace_id != workspace_id
        }
        Err(_) => false,
    };
    if !collides {
        return base;
    }
    let hash = sha256_hex(norm_rel.as_bytes());
    let short_hash = &hash[..8];
    let max_prefix = 64 - 9;
    let prefix = base[..base.len().min(max_prefix)].trim_end_matches(['_', '-']);
    let disambiguated = if prefix.is_empty() {
        format!("scr_{short_hash}")
    } else {
        format!("{prefix}_{short_hash}")
    };
    if validate_script_id(&disambiguated).is_ok() {
        disambiguated
    } else {
        format!("scr_{short_hash}")
    }
}

pub(crate) fn register_script_in_workspace(
    ws_root: &Path,
    workspace_id: &str,
    payload: CodeRunnerRegisterScriptPayload,
) -> Result<Value, ShellError> {
    if workspace_id.trim().is_empty() {
        return Err(err(
            "CODE_RUNNER_INVALID_ARTIFACT",
            "workspace_id must not be empty",
        ));
    }
    let title = payload.title.trim().to_owned();
    if title.is_empty() {
        return Err(err(
            "CODE_RUNNER_INVALID_ARTIFACT",
            "script title must not be empty",
        ));
    }
    if payload.code.trim().is_empty() || payload.code.contains('\0') {
        return Err(err(
            "CODE_RUNNER_INVALID_ARTIFACT",
            "script code must be non-empty and free of NUL bytes",
        ));
    }
    if payload.truncated {
        return Err(err(
            "CODE_RUNNER_TRUNCATED_PREVIEW",
            "cannot register a truncated script preview because it would overwrite the full workspace file",
        ));
    }

    let mut target = payload.target;
    match &mut target {
        ScriptComputeTarget::LocalPythonGeoCompute {
            env_name,
            network_policy,
        } => {
            *network_policy = NetworkPolicy::Deny;
            let trimmed = env_name.trim();
            if trimmed.is_empty() || crate::compute_local::is_sentinel_python_env_alias(trimmed) {
                *env_name = crate::compute_local::resolve_workspace_conda_env(ws_root)
                    .unwrap_or_else(|| "auto".to_owned());
            } else {
                *env_name = trimmed.to_owned();
            }
        }
        ScriptComputeTarget::CloudGee { bbox, scale_m, .. } => {
            if !bbox.iter().all(|v| v.is_finite()) {
                return Err(err(
                    "CODE_RUNNER_INVALID_ARTIFACT",
                    "cloud_gee bbox must contain finite coordinates",
                ));
            }
            if let Some(s) = scale_m {
                if !s.is_finite() || *s <= 0.0 {
                    return Err(err(
                        "CODE_RUNNER_INVALID_ARTIFACT",
                        "cloud_gee scale_m must be finite and positive",
                    ));
                }
            }
        }
        ScriptComputeTarget::CloudOpeneo { .. } => {
            return Err(err(
                "CODE_RUNNER_UNSUPPORTED_TARGET",
                "cloud_openeo reserved",
            ));
        }
    }

    if payload.code.len() > target.max_script_bytes() {
        return Err(err(
            "CODE_RUNNER_INVALID_OR_TOO_LARGE",
            format!(
                "script exceeds {} byte limit for target",
                target.max_script_bytes()
            ),
        ));
    }

    // Validate relative path confinement BEFORE touching disk.
    let norm_rel = validate_script_rel_path_for_target(&payload.script_rel_path, &target)
        .map_err(me("CODE_RUNNER_INVALID_PATH"))?;
    if !ws_root.is_dir() || fs::symlink_metadata(ws_root).is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err(err(
            "CODE_RUNNER_PATH_ESCAPE",
            "workspace root is missing or symlinked",
        ));
    }
    let pol = WorkspacePathPolicy::from_workspace_root(ws_root.to_path_buf(), Vec::new());
    let target_abs = ws_root.join(&norm_rel);
    match classify_workspace_path(&target_abs, &pol) {
        Ok(WorkspaceZone::WritableScripts | WorkspaceZone::WritableScratch) => {}
        Ok(_) => {
            return Err(err(
                "CODE_RUNNER_PATH_ESCAPE",
                "script_rel_path must reside strictly inside Zone-W (scripts/ or scratch/)",
            ));
        }
        Err(e) => {
            return Err(err("CODE_RUNNER_PATH_ESCAPE", e));
        }
    }

    let st = CodeRunnerStore::from_workspace_root(ws_root);
    let explicit_id = payload
        .script_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let script_id = match explicit_id {
        Some(explicit) => {
            validate_script_id(explicit).map_err(me("CODE_RUNNER_INVALID_ARTIFACT"))?;
            explicit.to_owned()
        }
        None => resolve_auto_script_id(&st, workspace_id, &norm_rel),
    };

    let session_id = payload
        .session_id
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let timeout_sec = payload.timeout_sec.unwrap_or(120).clamp(5, 1800);

    // Defense-in-depth against truncated previews (>1 MiB artifact preview cap) or oversized
    // scripts being silently overwritten during BOTH initial registration and existing-script updates.
    const PREVIEW_TRUNCATION_GUARD_BYTES: u64 = 1_048_576;
    if let Ok(m) = fs::metadata(&target_abs) {
        if m.is_file()
            && (m.len() as usize > target.max_script_bytes()
                || (m.len() > PREVIEW_TRUNCATION_GUARD_BYTES
                    && (payload.code.len() as u64) < m.len()))
        {
            return Err(err(
                "CODE_RUNNER_TRUNCATED_PREVIEW",
                format!(
                    "existing workspace script ({} bytes) exceeds preview/target safety limit ({} bytes) and cannot be overwritten from a shorter preview",
                    m.len(),
                    target.max_script_bytes()
                ),
            ));
        }
    }

    if let Ok((mut existing_art, existing_snap, existing_code, existing_revs)) =
        st.get_script(&script_id, None)
    {
        if existing_art.zone_w_output.workspace_id != workspace_id {
            return Err(err(
                "CODE_RUNNER_WORKSPACE_MISMATCH",
                "artifact workspace_id mismatch",
            ));
        }
        if existing_art.target.source_kind() != target.source_kind() {
            return Err(err(
                "CODE_RUNNER_TARGET_CONFLICT",
                "script_id already exists with a different compute target",
            ));
        }
        if (existing_code.len() as u64) > PREVIEW_TRUNCATION_GUARD_BYTES
            && payload.code.len() < existing_code.len()
        {
            return Err(err(
                "CODE_RUNNER_TRUNCATED_PREVIEW",
                format!(
                    "existing registered script ({} bytes) exceeds preview safety limit ({} bytes) and cannot be overwritten from a shorter preview",
                    existing_code.len(),
                    PREVIEW_TRUNCATION_GUARD_BYTES
                ),
            ));
        }
        let next_sha = sha256_hex(payload.code.as_bytes());
        if existing_snap.script_sha256 == next_sha
            && existing_art.target == target
            && existing_art.script_rel_path == norm_rel
            && (payload.parameters.is_empty() || existing_art.parameters == payload.parameters)
        {
            return Ok(json!({
                "artifact": existing_art,
                "code": existing_code,
                "revisions": existing_revs,
            }));
        }
        existing_art.title = title;
        if !session_id.is_empty() {
            existing_art.session_id = session_id;
        }
        existing_art.target = target;
        existing_art.script_rel_path = norm_rel;
        if !payload.parameters.is_empty() {
            existing_art.parameters = payload.parameters;
        }
        existing_art.timeout_sec = timeout_sec;
        validate_script_artifact(&existing_art).map_err(me("CODE_RUNNER_INVALID_ARTIFACT"))?;
        let (saved_art, _) = st
            .save_revision(
                existing_art,
                &payload.code,
                ScriptRevisionSource::AgentGenerated,
                None,
            )
            .map_err(me("CODE_RUNNER_STORE_ERROR"))?;
        let revisions = st
            .list_revisions(&saved_art.script_id)
            .map_err(me("CODE_RUNNER_STORE_ERROR"))?;
        return Ok(json!({
            "artifact": saved_art,
            "code": payload.code,
            "revisions": revisions,
        }));
    }

    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let artifact = ExecutableScriptArtifact {
        schema_version: 1,
        script_id: script_id.clone(),
        title,
        session_id,
        origin_event_seq: None,
        target,
        script_rel_path: norm_rel,
        current_version: 1,
        parameters: payload.parameters,
        zone_r_inputs: Vec::new(),
        zone_w_output: ScriptOutputZoneW {
            workspace_id: workspace_id.to_owned(),
            output_rel_dir: format!("outputs/code_runs/{script_id}"),
            expected_layers: Vec::new(),
        },
        timeout_sec,
        created_at_utc: now.clone(),
        updated_at_utc: now,
        last_run_id: None,
        last_run_status: None,
    };
    validate_script_artifact(&artifact).map_err(me("CODE_RUNNER_INVALID_ARTIFACT"))?;
    let (saved_art, _) = st
        .save_revision(
            artifact,
            &payload.code,
            ScriptRevisionSource::AgentGenerated,
            None,
        )
        .map_err(me("CODE_RUNNER_STORE_ERROR"))?;
    let revisions = st
        .list_revisions(&saved_art.script_id)
        .map_err(me("CODE_RUNNER_STORE_ERROR"))?;
    Ok(json!({
        "artifact": saved_art,
        "code": payload.code,
        "revisions": revisions,
    }))
}

#[tauri::command]
pub fn code_runner_register_script(
    w: WebviewWindow,
    app: AppHandle,
    payload: CodeRunnerRegisterScriptPayload,
) -> Result<Value, ShellError> {
    validate_application_window(&w)?;
    let ctx = load_ws(&app, &payload.workspace_id)?;
    let ws_id = payload.workspace_id.clone();
    register_script_in_workspace(&ctx.root, &ws_id, payload)
}

#[tauri::command]
pub fn code_runner_list_scripts(
    w: WebviewWindow,
    app: AppHandle,
    workspace_id: String,
    session_id: Option<String>,
) -> Result<Vec<ExecutableScriptArtifact>, ShellError> {
    let scripts = store(&w, &app, &workspace_id)?
        .list_scripts()
        .map_err(me("CODE_RUNNER_LIST_FAILED"))?;
    let filter_sid = session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Ok(match filter_sid {
        Some(sid) => scripts
            .into_iter()
            .filter(|a| a.session_id == sid)
            .collect(),
        None => scripts,
    })
}

#[tauri::command]
pub fn code_runner_get_script(
    w: WebviewWindow,
    app: AppHandle,
    workspace_id: String,
    script_id: String,
    version: Option<u32>,
) -> Result<Value, ShellError> {
    let (a, _s, c, r) = store(&w, &app, &workspace_id)?
        .get_script(&script_id, version)
        .map_err(me("CODE_RUNNER_GET_FAILED"))?;
    Ok(json!({
        "artifact": a,
        "code": c,
        "revisions": r,
    }))
}

#[tauri::command]
pub fn code_runner_inspect_script(
    w: WebviewWindow,
    app: AppHandle,
    workspace_id: String,
    script_id: String,
    code: String,
) -> Result<Value, ShellError> {
    validate_application_window(&w)?;
    let ctx = load_ws(&app, &workspace_id)?;
    let st = CodeRunnerStore::from_workspace_root(&ctx.root);
    let (art, _, _, _) = st
        .get_script(&script_id, None)
        .map_err(me("CODE_RUNNER_NOT_FOUND"))?;
    if art.zone_w_output.workspace_id != workspace_id {
        return Err(err(
            "CODE_RUNNER_WORKSPACE_MISMATCH",
            "artifact workspace_id mismatch",
        ));
    }
    match &art.target {
        ScriptComputeTarget::CloudGee {
            language: GeeScriptLanguage::Javascript,
            ..
        } => {
            let msg = "GEE JavaScript 脚本需先转译为 Python 后再执行";
            Ok(json!({
                "findings": [{"severity": "ERROR", "code": "gee-js-requires-transpile", "line": 1, "message": msg}],
                "blocked_reasons": [msg],
            }))
        }
        ScriptComputeTarget::CloudGee {
            language: GeeScriptLanguage::Python,
            ..
        } => {
            let r = gee_sr::inspect_gee_python_script(
                &crate::application::resolve_host_app_data_dir(&app)
                    .map_err(me("CODE_RUNNER_APP_DATA"))?,
                &code,
            );
            Ok(json!({
                "findings": r.findings,
                "blocked_reasons": r.blocked_reasons,
                "approval_id": r.approval_id,
            }))
        }
        ScriptComputeTarget::LocalPythonGeoCompute { .. } => {
            let inp = GeoComputeInput {
                workspace_id,
                script_rel_path: art.script_rel_path,
                script_content: Some(code),
                timeout_sec: art.timeout_sec.clamp(5, 1800),
                ..Default::default()
            };
            if let Err(e) = validate_geo_compute_input(&inp) {
                return Ok(json!({
                    "findings": [{"severity": "ERROR", "code": "geo-compute-preflight", "line": 1, "message": e.to_string()}],
                    "blocked_reasons": [e.to_string()],
                }));
            }
            let preflight_ctx = insar_agent::physics_guard::PhysicsPreflightContext {
                aoi_bbox_wgs84: ctx.aoi,
                ..Default::default()
            };
            let pre = preflight_geo_compute(&inp, Some(&preflight_ctx));
            let findings: Vec<Value> = pre
                .findings
                .iter()
                .map(|f| {
                    let sev = match f.severity {
                        insar_agent::physics_guard::GuardrailSeverity::Block => "ERROR",
                        insar_agent::physics_guard::GuardrailSeverity::Warn => "WARN",
                        insar_agent::physics_guard::GuardrailSeverity::AutoRepairHint => "INFO",
                    };
                    json!({
                        "severity": sev,
                        "code": f.rule_id,
                        "line": 1,
                        "message": f.message,
                    })
                })
                .collect();
            let blocked_reasons: Vec<String> = if pre.has_blocking() {
                pre.findings
                    .iter()
                    .filter(|f| f.severity == insar_agent::physics_guard::GuardrailSeverity::Block)
                    .map(|f| f.message.clone())
                    .collect()
            } else {
                Vec::new()
            };
            Ok(json!({
                "findings": findings,
                "blocked_reasons": blocked_reasons,
            }))
        }
        ScriptComputeTarget::CloudOpeneo { .. } => Err(err(
            "CODE_RUNNER_UNSUPPORTED_TARGET",
            "cloud_openeo reserved",
        )),
    }
}

pub(crate) fn inspect_inline_gee_python_script(app_data_dir: &Path, code: &str) -> Value {
    if code.trim().is_empty() {
        let msg = "GEE Python script cannot be empty";
        return json!({
            "findings": [{"severity": "ERROR", "code": "gee-script-empty", "line": 1, "message": msg}],
            "blocked_reasons": [msg],
            "approval_id": Value::Null,
        });
    }
    if code.len() > MAX_CLOUD_GEE_SCRIPT_BYTES {
        let msg = format!(
            "GEE Python script exceeds {} byte limit",
            MAX_CLOUD_GEE_SCRIPT_BYTES
        );
        return json!({
            "findings": [{"severity": "ERROR", "code": "gee-script-too-large", "line": 1, "message": msg}],
            "blocked_reasons": [msg],
            "approval_id": Value::Null,
        });
    }
    let r = gee_sr::inspect_gee_python_script(app_data_dir, code);
    json!({
        "findings": r.findings,
        "blocked_reasons": r.blocked_reasons,
        "approval_id": r.approval_id,
    })
}

#[tauri::command]
pub async fn code_runner_inspect_inline_gee(
    w: WebviewWindow,
    app: AppHandle,
    code: String,
) -> Result<Value, ShellError> {
    validate_application_window(&w)?;
    let app_data_dir =
        crate::application::resolve_host_app_data_dir(&app).map_err(me("CODE_RUNNER_APP_DATA"))?;
    Ok(inspect_inline_gee_python_script(&app_data_dir, &code))
}

#[tauri::command]
pub fn code_runner_get_version_diff(
    w: WebviewWindow,
    app: AppHandle,
    workspace_id: String,
    script_id: String,
    from_version: u32,
    to_version: u32,
) -> Result<LineDiffResult, ShellError> {
    store(&w, &app, &workspace_id)?
        .get_version_diff(&script_id, from_version, to_version)
        .map_err(me("CODE_RUNNER_DIFF_FAILED"))
}

#[tauri::command]
pub fn code_runner_rollback(
    w: WebviewWindow,
    app: AppHandle,
    workspace_id: String,
    script_id: String,
    target_version: u32,
) -> Result<Value, ShellError> {
    let (a, s, code) = store(&w, &app, &workspace_id)?
        .rollback(&script_id, target_version)
        .map_err(me("CODE_RUNNER_ROLLBACK_FAILED"))?;
    Ok(json!({
        "new_version": s.version,
        "code": code,
        "parameters": a.parameters,
    }))
}

#[tauri::command]
pub fn code_runner_cancel(
    w: WebviewWindow,
    registry: State<'_, ActiveCodeRunRegistry>,
    run_id: String,
) -> Result<Value, ShellError> {
    validate_application_window(&w)?;
    Ok(json!({
        "cancelled": registry.cancel(&run_id),
    }))
}

struct PreparedCodeExecution<'a> {
    art: ExecutableScriptArtifact,
    snap: ScriptRevisionSnapshot,
    injected_code: String,
    cli_args: Vec<String>,
    effective_params: Vec<ScriptParameterBinding>,
    run_id: String,
    flag: Arc<AtomicBool>,
    reg_guard: RunRegistrationGuard<'a>,
}

#[allow(clippy::too_many_arguments)]
fn prepare_code_runner_execution<'a>(
    registry: &'a ActiveCodeRunRegistry,
    ws_root: &Path,
    app_data_dir: &Path,
    workspace_id: &str,
    script_id: &str,
    code: &str,
    parameters: Vec<ScriptParameterBinding>,
    approval_id: Option<&str>,
) -> Result<PreparedCodeExecution<'a>, ShellError> {
    validate_script_id(script_id).map_err(me("CODE_RUNNER_INVALID_ARTIFACT"))?;
    let run_id = format!(
        "cr-{}-{}",
        std::process::id(),
        RUN_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    // Acquire the per-script active lock BEFORE reading/mutating revisions or workspace files.
    let flag = registry
        .try_register(workspace_id, script_id, &run_id)
        .map_err(me("CODE_RUNNER_ALREADY_RUNNING"))?;
    let reg_guard = RunRegistrationGuard::new(registry, run_id.clone());

    let st = CodeRunnerStore::from_workspace_root(ws_root);
    let (mut art, cur_snap, _, _) = st
        .get_script(script_id, None)
        .map_err(me("CODE_RUNNER_NOT_FOUND"))?;
    if art.zone_w_output.workspace_id != workspace_id {
        return Err(err(
            "CODE_RUNNER_WORKSPACE_MISMATCH",
            "artifact workspace_id mismatch",
        ));
    }
    validate_script_artifact(&art).map_err(me("CODE_RUNNER_INVALID_ARTIFACT"))?;
    match &mut art.target {
        ScriptComputeTarget::CloudOpeneo { .. } => {
            return Err(err(
                "CODE_RUNNER_UNSUPPORTED_TARGET",
                "cloud_openeo reserved",
            ));
        }
        ScriptComputeTarget::CloudGee {
            language: GeeScriptLanguage::Javascript,
            ..
        } => {
            return Err(err(
                "CODE_RUNNER_GEE_JS_UNSUPPORTED",
                "GEE JavaScript 脚本需先转译为 Python 后再执行",
            ));
        }
        ScriptComputeTarget::LocalPythonGeoCompute { network_policy, .. } => {
            // Backend enforces NetworkPolicy::Deny unconditionally on local execution.
            *network_policy = NetworkPolicy::Deny;
        }
        ScriptComputeTarget::CloudGee { .. } => {}
    }

    let effective_params = if parameters.is_empty() {
        art.parameters.clone()
    } else {
        parameters
    };
    let injected_code =
        inject_script_parameters(code, &effective_params).map_err(me("CODE_RUNNER_PARAM_ERROR"))?;
    let cli_args = if matches!(
        art.target,
        ScriptComputeTarget::LocalPythonGeoCompute { .. }
    ) {
        build_cli_args(&effective_params).map_err(me("CODE_RUNNER_PARAM_ERROR"))?
    } else {
        Vec::new()
    };

    if matches!(art.target, ScriptComputeTarget::CloudGee { .. }) {
        let rep = gee_sr::validate_gee_python_script_static(app_data_dir, &injected_code);
        if !rep.ok || rep.blocked {
            return Err(err(
                "CODE_RUNNER_GEE_AUDIT_BLOCKED",
                format!("{:?}", rep.blocked_reasons),
            ));
        }
        if approval_id.is_none_or(|s| s.trim().is_empty()) {
            return Err(err("CODE_RUNNER_APPROVAL_REQUIRED", "approval_id required"));
        }
    }

    let sha = sha256_hex(injected_code.as_bytes());
    let (art, snap) = if cur_snap.script_sha256 == sha && art.parameters == effective_params {
        (art, cur_snap)
    } else {
        art.parameters = effective_params.clone();
        st.save_revision(art, &injected_code, ScriptRevisionSource::UserEdited, None)
            .map_err(me("CODE_RUNNER_STORE_ERROR"))?
    };

    Ok(PreparedCodeExecution {
        art,
        snap,
        injected_code,
        cli_args,
        effective_params,
        run_id,
        flag,
        reg_guard,
    })
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn code_runner_execute(
    w: WebviewWindow,
    app: AppHandle,
    workspace_id: String,
    script_id: String,
    code: String,
    parameters: Vec<ScriptParameterBinding>,
    timeout_sec: Option<u32>,
    approval_id: Option<String>,
) -> Result<Value, ShellError> {
    validate_application_window(&w)?;
    let ctx = load_ws(&app, &workspace_id)?;
    let dir =
        crate::application::resolve_host_app_data_dir(&app).map_err(me("CODE_RUNNER_APP_DATA"))?;
    let (art, snap, injected_code, cli_args, effective_params, run_id, flag) = {
        let reg = app
            .try_state::<ActiveCodeRunRegistry>()
            .ok_or_else(|| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?;
        let mut prepared = prepare_code_runner_execution(
            &reg,
            &ctx.root,
            &dir,
            &workspace_id,
            &script_id,
            &code,
            parameters,
            approval_id.as_deref(),
        )?;
        // Disarm the preparation guard right as ownership hands off to run_in_background's RunGuard.
        prepared.reg_guard.disarm();
        let PreparedCodeExecution {
            art,
            snap,
            injected_code,
            cli_args,
            effective_params,
            run_id,
            flag,
            reg_guard,
        } = prepared;
        drop(reg_guard);
        (
            art,
            snap,
            injected_code,
            cli_args,
            effective_params,
            run_id,
            flag,
        )
    };

    let effective_timeout = timeout_sec
        .map(u64::from)
        .unwrap_or(art.timeout_sec)
        .clamp(5, 1800);
    let phash = serde_json::to_vec(&effective_params)
        .ok()
        .map(|b| sha256_hex(&b));
    let version = snap.version;
    let run_id_ret = run_id.clone();

    tauri::async_runtime::spawn_blocking(move || {
        run_in_background(
            app,
            ctx,
            dir,
            art,
            snap,
            workspace_id,
            injected_code,
            cli_args,
            effective_timeout,
            approval_id,
            phash,
            run_id,
            flag,
        );
    });

    Ok(json!({
        "run_id": run_id_ret,
        "version": version,
    }))
}

#[allow(clippy::too_many_arguments)]
fn run_in_background(
    app: AppHandle,
    ctx: WsCtx,
    dir: PathBuf,
    art: ExecutableScriptArtifact,
    snap: ScriptRevisionSnapshot,
    workspace_id: String,
    code: String,
    cli_args: Vec<String>,
    timeout_sec: u64,
    approval_id: Option<String>,
    phash: Option<String>,
    run_id: String,
    flag: Arc<AtomicBool>,
) {
    let _guard = RunGuard {
        app: app.clone(),
        run_id: run_id.clone(),
    };
    let st = CodeRunnerStore::from_workspace_root(&ctx.root);
    let kind = art.target.source_kind();
    let t0 = Instant::now();

    let emit_status = |status: &str,
                       exit_code: Option<i32>,
                       duration_ms: Option<u64>,
                       error_line: Option<u32>,
                       error_summary: Option<String>| {
        let mut ev = json!({
            "run_id": run_id,
            "script_id": art.script_id,
            "version": snap.version,
            "status": status,
        });
        if let Some(c) = exit_code {
            ev["exit_code"] = json!(c);
        }
        if let Some(ms) = duration_ms {
            ev["duration_ms"] = json!(ms);
        }
        if let Some(l) = error_line {
            ev["error_line"] = json!(l);
        }
        if let Some(ref s) = error_summary {
            ev["error_summary"] = json!(s);
        }
        crate::emit_host_event(&app, "code_runner:status", ev);
    };

    emit_status("running", None, None, None, None);

    let (sink, emitted_stderr) = log_sink(
        app.clone(),
        run_id.clone(),
        art.script_id.clone(),
        ctx.root.clone(),
    );
    let meta = CodeRunnerLineageMeta {
        script_id: art.script_id.clone(),
        script_version: snap.version,
        compute_target: art.target.clone(),
        source_kind: kind.into(),
        approval_id: approval_id.clone(),
        parameter_overrides_sha256: phash,
    };
    let pol = WorkspacePathPolicy::from_workspace_root(ctx.root.clone(), ctx.ro);

    match &art.target {
        ScriptComputeTarget::LocalPythonGeoCompute { env_name, .. } => {
            let effective_env_name = crate::compute_local::resolve_default_env_name(
                &dir,
                &ctx.root,
                (!env_name.trim().is_empty()).then_some(env_name.as_str()),
            );
            let inp = GeoComputeInput {
                workspace_id: workspace_id.clone(),
                script_rel_path: art.script_rel_path.clone(),
                script_content: Some(code),
                env_name: effective_env_name,
                args: cli_args.clone(),
                input_mounts: art
                    .zone_r_inputs
                    .iter()
                    .map(|m| m.mount_name.clone())
                    .collect(),
                timeout_sec: timeout_sec.clamp(5, 1800),
                auto_inspect: true,
                ..Default::default()
            };
            match execute_geo_compute_request_with_stream(
                &dir,
                &pol,
                &ctx.mounts,
                &inp,
                (!art.session_id.trim().is_empty()).then_some(art.session_id.as_str()),
                &flag,
                ctx.aoi,
                None,
                Some(Arc::clone(&sink)),
                Some(meta.clone()),
                Some(run_id.as_str()),
            ) {
                Ok(out) => {
                    let duration_ms = out.duration_ms.max(t0.elapsed().as_millis() as u64);
                    let status = out.status;
                    if out.lineage_entry_id.is_empty() {
                        let is_physics_blocked = out
                            .physics_guard
                            .as_ref()
                            .is_some_and(|pg| pg.has_blocking());
                        let already_emitted = emitted_stderr
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone();
                        if let Some(tail) = select_unemitted_stderr_tail(
                            &out.logs.stderr,
                            &already_emitted,
                            is_physics_blocked,
                        ) {
                            sink("stderr", &tail);
                        }
                        if should_backfill_local_lineage(&out) {
                            let _ = append_lineage_entry(
                                &pol.lineage_log,
                                LineageEntry {
                                    schema_version: 1,
                                    lineage_entry_id: format!("le-{run_id}"),
                                    run_id: run_id.clone(),
                                    workspace_id: workspace_id.clone(),
                                    session_id: (!art.session_id.trim().is_empty())
                                        .then(|| art.session_id.clone()),
                                    target_id: "local".into(),
                                    timestamp_utc: chrono::Utc::now()
                                        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                                    script: GeoComputeScriptInfo {
                                        rel_path: art.script_rel_path.clone(),
                                        sha256: snap.script_sha256.clone(),
                                    },
                                    args: cli_args.clone(),
                                    exit_code: out.exit_code,
                                    duration_ms,
                                    code_runner_meta: Some(meta.clone()),
                                    ..Default::default()
                                },
                            );
                        }
                    }
                    let (error_line, error_summary) = if status == GeoComputeStatus::Succeeded {
                        (None, None)
                    } else {
                        let red_err = redact_code_runner_log(&out.logs.stderr, Some(&ctx.root));
                        (
                            extract_python_error_line(&red_err, &art.script_rel_path),
                            summarize_error_text(&red_err)
                                .or_else(|| Some(format!("exit code {}", out.exit_code))),
                        )
                    };
                    let _ = st.record_run_result(
                        &art.script_id,
                        snap.version,
                        &run_id,
                        status,
                        duration_ms,
                    );
                    emit_status(
                        status_str(status),
                        Some(out.exit_code),
                        Some(duration_ms),
                        error_line,
                        error_summary,
                    );
                    if status == GeoComputeStatus::Succeeded {
                        let files: Vec<Value> = out
                            .artifacts
                            .iter()
                            .map(|a| {
                                json!({
                                    "rel_path": a.rel_path,
                                    "size_bytes": a.size_bytes,
                                    "kind": a.kind,
                                })
                            })
                            .collect();
                        crate::emit_host_event(
                            &app,
                            "code_runner:artifact_updated",
                            json!({
                                "run_id": run_id,
                                "script_id": art.script_id,
                                "source_kind": kind,
                                "lineage_entry_id": out.lineage_entry_id,
                                "files": files,
                                "layer_records": [],
                            }),
                        );
                    }
                }
                Err(e) => {
                    let duration_ms = t0.elapsed().as_millis() as u64;
                    let status = if flag.load(Ordering::Acquire) {
                        GeoComputeStatus::Cancelled
                    } else {
                        GeoComputeStatus::Failed
                    };
                    let red_err = redact_code_runner_log(&e, Some(&ctx.root));
                    emit_redacted_error_to_sink_dedup(&sink, &emitted_stderr, &red_err);
                    persist_error_run_log(&ctx.root, &pol, &run_id, &red_err);
                    if should_backfill_local_error_lineage(&e) {
                        let _ = append_lineage_entry(
                            &pol.lineage_log,
                            LineageEntry {
                                schema_version: 1,
                                lineage_entry_id: format!("le-{run_id}"),
                                run_id: run_id.clone(),
                                workspace_id,
                                session_id: (!art.session_id.trim().is_empty())
                                    .then(|| art.session_id.clone()),
                                target_id: "local".into(),
                                timestamp_utc: chrono::Utc::now()
                                    .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                                script: GeoComputeScriptInfo {
                                    rel_path: art.script_rel_path.clone(),
                                    sha256: snap.script_sha256.clone(),
                                },
                                args: cli_args,
                                exit_code: -1,
                                duration_ms,
                                code_runner_meta: Some(meta),
                                ..Default::default()
                            },
                        );
                    }
                    let _ = st.record_run_result(
                        &art.script_id,
                        snap.version,
                        &run_id,
                        status,
                        duration_ms,
                    );
                    emit_status(
                        status_str(status),
                        Some(-1),
                        Some(duration_ms),
                        extract_python_error_line(&red_err, &art.script_rel_path),
                        summarize_error_text(&red_err),
                    );
                }
            }
        }
        ScriptComputeTarget::CloudGee {
            project_id, bbox, ..
        } => {
            let t = timeout_sec.clamp(10, 600);
            let aoi = if *bbox != [0.0, 0.0, 0.0, 0.0] {
                *bbox
            } else {
                ctx.aoi.unwrap_or([-180.0, -60.0, 180.0, 75.0])
            };
            let exec_res = (|| -> Result<Value, String> {
                let appr = approval_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        "CODE_RUNNER_APPROVAL_REQUIRED: approval_id required".to_owned()
                    })?;
                let cli = gee::build_gee_http_client(&dir, t)?;
                let (resolved_proj, tok) = gee::resolve_gee_access_token(&dir, &cli, None)?;
                let proj = project_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&resolved_proj);
                let px = gee::detect_effective_proxy_url(&dir);
                gee_sr::execute_approved_gee_script_with_options(
                    &dir,
                    appr,
                    &code,
                    proj,
                    &tok,
                    aoi,
                    px.as_deref(),
                    Some(Arc::clone(&flag)),
                    Some(t),
                    Some(Arc::clone(&sink)),
                )
            })();

            let duration_ms = t0.elapsed().as_millis() as u64;
            let lineage_entry_id = format!("le-{run_id}");
            let mut lineage_outputs: Vec<LineageOutput> = Vec::new();
            let mut files: Vec<Value> = Vec::new();
            let mut layer_records: Vec<Value> = Vec::new();

            let (status, exit_code, error_line, error_summary) = match exec_res {
                Ok(val) => {
                    let (lo, fl, lr) = finalize_cloud_gee_execution_outputs(
                        &ctx.root,
                        &art.zone_w_output.output_rel_dir,
                        &art.script_id,
                        &run_id,
                        aoi,
                        &val,
                        &sink,
                    );
                    lineage_outputs = lo;
                    files = fl;
                    layer_records = lr;
                    (GeoComputeStatus::Succeeded, 0, None, None)
                }
                Err(e) => {
                    let red_err = redact_code_runner_log(&e, Some(&ctx.root));
                    emit_redacted_error_to_sink_dedup(&sink, &emitted_stderr, &red_err);
                    persist_error_run_log(&ctx.root, &pol, &run_id, &red_err);
                    let st_val = if flag.load(Ordering::Acquire)
                        || red_err.contains("GEE_SCRIPT_CANCELLED")
                    {
                        GeoComputeStatus::Cancelled
                    } else if red_err.contains("GEE_SCRIPT_TIMEOUT") {
                        GeoComputeStatus::TimedOut
                    } else {
                        GeoComputeStatus::Failed
                    };
                    let err_line = extract_python_error_line(&red_err, &art.script_rel_path);
                    let err_sum = summarize_error_text(&red_err);
                    (st_val, 1, err_line, err_sum)
                }
            };

            let _ = append_lineage_entry(
                &pol.lineage_log,
                LineageEntry {
                    schema_version: 1,
                    lineage_entry_id: lineage_entry_id.clone(),
                    run_id: run_id.clone(),
                    workspace_id,
                    session_id: (!art.session_id.trim().is_empty()).then(|| art.session_id.clone()),
                    target_id: "cloud_gee".into(),
                    timestamp_utc: chrono::Utc::now()
                        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    script: GeoComputeScriptInfo {
                        rel_path: art.script_rel_path.clone(),
                        sha256: snap.script_sha256.clone(),
                    },
                    exit_code,
                    duration_ms,
                    outputs: lineage_outputs,
                    code_runner_meta: Some(meta),
                    ..Default::default()
                },
            );
            let _ =
                st.record_run_result(&art.script_id, snap.version, &run_id, status, duration_ms);
            emit_status(
                status_str(status),
                Some(exit_code),
                Some(duration_ms),
                error_line,
                error_summary,
            );
            if status == GeoComputeStatus::Succeeded {
                crate::emit_host_event(
                    &app,
                    "code_runner:artifact_updated",
                    json!({
                        "run_id": run_id,
                        "script_id": art.script_id,
                        "source_kind": kind,
                        "lineage_entry_id": lineage_entry_id,
                        "files": files,
                        "layer_records": layer_records,
                    }),
                );
            }
        }
        ScriptComputeTarget::CloudOpeneo { .. } => {}
    }
}

/// Returns `true` only when a local `geo_compute` output with an empty
/// `lineage_entry_id` may be backfilled into `.eostage/lineage.jsonl`.
/// Runs blocked by the physics guard must never pollute the lineage ledger.
fn should_backfill_local_lineage(out: &GeoComputeOutput) -> bool {
    !out.physics_guard
        .as_ref()
        .is_some_and(|pg| pg.has_blocking())
}

/// Returns `true` only when a local `geo_compute` error may append a fallback
/// failure entry to `.eostage/lineage.jsonl`. Manifest, lineage persistence,
/// or post-flight quarantine directory failures must not emit duplicate or
/// conflicting lineage records.
fn should_backfill_local_error_lineage(err: &str) -> bool {
    !err.contains("GEO_COMPUTE_LINEAGE_FAILED")
        && !err.contains("GEO_COMPUTE_MANIFEST_FAILED")
        && !err.contains("GEO_COMPUTE_QUARANTINE_DIR_FAILED")
}

/// Deduplicates final `stderr` emission when the worker already streamed
/// stderr chunks and post-flight physics guard appended a `GEO_COMPUTE_PHYSICS_BLOCKED`
/// tail line.
fn select_unemitted_stderr_tail(
    full_stderr: &str,
    already_emitted: &str,
    is_physics_blocked: bool,
) -> Option<String> {
    let trimmed = full_stderr.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_physics_blocked && !already_emitted.trim().is_empty() {
        let tail_lines: Vec<&str> = full_stderr
            .lines()
            .filter(|line| {
                line.contains("GEO_COMPUTE_PHYSICS_BLOCKED") && !already_emitted.contains(line)
            })
            .collect();
        if tail_lines.is_empty() {
            return None;
        }
        return Some(tail_lines.join("\n"));
    }
    Some(full_stderr.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn probe_test_python() -> Option<&'static str> {
        let candidates: &[&str] = if cfg!(windows) {
            &["python", "py", "python3"]
        } else {
            &["python3", "python"]
        };
        candidates.iter().copied().find(|bin| {
            Command::new(bin)
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        })
    }

    #[test]
    fn redacts_tokens_and_homes_without_truncating_16kib_and_parses_traceback_line() {
        let long_prefix = "ok\n".repeat(7_000); // > 21 KiB
        let win_home = format!("{}:{sep}Users{sep}demo{sep}c.py", 'C', sep = '\\');
        let mac_home = format!("/Users/{}/ws/a.py", "alice");
        let lin_home = format!("/home/{}/b.py", "bob");
        let raw = format!(
            "{long_prefix}EOSTAGE_GEE_ACCESS_TOKEN='tok_val_1' \"EOSTAGE_GEE_ACCESS_TOKEN\": \"tok_val_2\" os.environ[\"EOSTAGE_GEE_ACCESS_TOKEN\"] = \"s3cr3t\" ya29.a0AfH6SM_secret Authorization: Bearer   eyJhbGciOiJSUzI1NiJ9.secret Bearer\t\ttab_secret_99 AIzaSyDummyKey99 {mac_home} {lin_home} {win_home}"
        );
        let s = redact_code_runner_log(&raw, None);
        assert!(s.len() > 20_000, "must not silently truncate at 16 KiB");
        for secret in [
            "tok_val_1",
            "tok_val_2",
            "s3cr3t",
            "ya29.",
            "eyJhbGciOiJSUzI1NiJ9",
            "tab_secret_99",
            "AIzaSyDummyKey99",
            "EOSTAGE_GEE_ACCESS_TOKEN",
            "alice",
            "bob",
            "demo",
        ] {
            assert!(!s.contains(secret), "secret leaked: {secret}");
        }
        let win_non_ascii_slash = "C:/数据/a.py";
        let win_non_ascii_backslash = "D:\\资料\\模型\\test.py";
        let win_utf8_user = format!(
            "{}:{sep}Users{sep}张三{sep}project{sep}a.py",
            'C',
            sep = '\\'
        );
        let home_only = scrub_home_prefixes(&format!(
            "{mac_home} {lin_home} {win_home} {win_non_ascii_slash} {win_non_ascii_backslash} {win_utf8_user}"
        ));
        assert!(home_only.contains("/Users/<user>/ws/a.py"));
        assert!(home_only.contains("/home/<user>/b.py"));
        assert!(home_only.contains("<drive>:/Users/<user>\\c.py"));
        assert!(home_only.contains(win_non_ascii_slash));
        assert!(home_only.contains(win_non_ascii_backslash));
        assert!(!home_only.contains("张三"));
        assert!(home_only.contains("<drive>:/Users/<user>\\project\\a.py"));
        // Full redactor must also never panic on non-ASCII Windows paths.
        let red_non_ascii = redact_code_runner_log(
            &format!("{win_non_ascii_slash} {win_non_ascii_backslash} {win_utf8_user}"),
            None,
        );
        assert!(!red_non_ascii.contains("张三"));

        let multi_tb = "Traceback (most recent call last):\n  File \"_eostage_runner.py\", line 99, in main\n  File \"user_gee_script.py\", line 6, in <module>\n  File \"/opt/env/site-packages/ee/computedobject.py\", line 107, in getInfo\n  File \"/opt/env/site-packages/ee/data.py\", line 412, in computeValue\nEEException: bad band\n";
        assert_eq!(
            extract_python_error_line(multi_tb, "scripts/gee/s2.py"),
            Some(6)
        );
        let internal_only_tb = "Traceback (most recent call last):\n  File \"<string>\", line 215, in _audit_hook\n  File \"<path>\", line 308, in open\nPermissionError: blocked\n";
        assert_eq!(
            extract_python_error_line(internal_only_tb, "scripts/ndvi.py"),
            None
        );
        assert_eq!(
            summarize_error_text(multi_tb).as_deref(),
            Some("EEException: bad band")
        );
    }

    #[test]
    fn enforces_exact_256kib_utf8_truncation_and_per_script_concurrency_lock() {
        let mut st = (MAX_LOG_BYTES - 5, 0u64, false);
        let (body, seq, trunc) = truncate_log_chunk(&mut st, "中文日志\n").unwrap();
        assert_eq!(seq, 0);
        assert!(trunc);
        assert!(body.starts_with("中\n") && body.contains("[log stream truncated at 256 KiB]\n"));
        assert!(truncate_log_chunk(&mut st, "more\n").is_none());

        let reg = ActiveCodeRunRegistry::default();
        let flag = reg.try_register("ws1", "ndvi", "cr-1").unwrap();
        assert!(reg.try_register("ws1", "ndvi", "cr-2").is_err());
        assert!(reg.try_register("ws1", "other", "cr-3").is_ok());
        assert!(reg.cancel("cr-1") && flag.load(Ordering::SeqCst));
        reg.remove("cr-1");
        reg.remove("cr-3");
        reg.wait_for_idle(Duration::from_millis(50));
        assert!(reg.try_register("ws1", "ndvi", "cr-4").is_ok());
        reg.remove("cr-4");
    }

    #[test]
    fn blocks_unsafe_gee_code_archives_preview_safely_and_cancels_child_cross_platform() {
        let tmp = std::env::temp_dir().join(format!("eostage-cr-cmd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        for bad in [
            "import subprocess\nsubprocess.run(['id'])",
            "eval('1+1')",
            "getattr(__builtins__, 'open')",
        ] {
            let rep = gee_sr::validate_gee_python_script_static(&tmp, bad);
            assert!(rep.blocked || !rep.ok);
        }

        let src_png = tmp.join("preview.png");
        fs::write(&src_png, b"\x89PNG\r\n\x1a\nfake").unwrap();
        let archived = archive_gee_preview_to_workspace(
            &tmp,
            "outputs/code_runs/s2",
            "s2",
            "cr-1",
            &src_png.to_string_lossy(),
        )
        .unwrap();
        assert_eq!(archived.rel_path, "outputs/code_runs/s2/cr-1_preview.png");
        assert!(tmp.join(&archived.rel_path).is_file());
        assert!(archived
            .preview_data_url
            .as_deref()
            .is_some_and(|u| u.starts_with("data:image/png;base64,")));
        assert!(archive_gee_preview_to_workspace(
            &tmp,
            "../outside",
            "s2",
            "cr-2",
            &src_png.to_string_lossy()
        )
        .is_none());

        if let Some(py) = probe_test_python() {
            let reg = ActiveCodeRunRegistry::default();
            let flag = reg.try_register("ws", "cancel", "cr-cancel-1").unwrap();
            let mut cmd = Command::new(py);
            cmd.args(["-c", "import time; time.sleep(30)"])
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0);
            }
            if let Ok(mut child) = cmd.spawn() {
                let t0 = Instant::now();
                assert!(reg.cancel("cr-cancel-1") && flag.load(Ordering::SeqCst));
                crate::compute_local::terminate_child_with_grace(
                    &mut child,
                    Duration::from_secs(1),
                );
                assert!(t0.elapsed() < Duration::from_secs(10));
            }
            reg.remove("cr-cancel-1");
            assert!(!reg.cancel("cr-cancel-1"));
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_concurrent_execute_before_saving_revision_and_releases_lock_on_prep_error() {
        let tmp = std::env::temp_dir().join(format!("eostage-cr-lock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let app_data = tmp.join("app_data");
        let ws_root = tmp.join("ws");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(ws_root.join("scripts")).unwrap();

        let st = CodeRunnerStore::from_workspace_root(&ws_root);
        let art = ExecutableScriptArtifact {
            script_id: "ndvi".into(),
            title: "NDVI".into(),
            session_id: "sess-1".into(),
            target: ScriptComputeTarget::LocalPythonGeoCompute {
                env_name: String::new(),
                network_policy: NetworkPolicy::Deny,
            },
            script_rel_path: "scripts/ndvi.py".into(),
            zone_w_output: ScriptOutputZoneW {
                workspace_id: "ws-lock".into(),
                output_rel_dir: "outputs/code_runs/ndvi".into(),
                expected_layers: Vec::new(),
            },
            ..Default::default()
        };
        let orig_code = "print('v1')\n";
        st.save_revision(art, orig_code, ScriptRevisionSource::AgentGenerated, None)
            .unwrap();

        let reg = ActiveCodeRunRegistry::default();
        let _active_flag = reg.try_register("ws-lock", "ndvi", "cr-active-1").unwrap();

        // Concurrent attempt with edited code must fail WITHOUT creating v2 or mutating disk.
        let err_res = prepare_code_runner_execution(
            &reg,
            &ws_root,
            &app_data,
            "ws-lock",
            "ndvi",
            "print('v2-should-not-write')\n",
            Vec::new(),
            None,
        );
        assert!(err_res.is_err());
        let (after_art, after_snap, after_code, revs) = st.get_script("ndvi", None).unwrap();
        assert_eq!(after_art.current_version, 1);
        assert_eq!(after_snap.version, 1);
        assert_eq!(revs.len(), 1);
        assert_eq!(after_code, orig_code);
        assert_eq!(
            fs::read_to_string(ws_root.join("scripts/ndvi.py")).unwrap(),
            orig_code
        );

        // Release active run; a preparation failure must auto-release via RunRegistrationGuard.
        reg.remove("cr-active-1");
        let bad_param_res = prepare_code_runner_execution(
            &reg,
            &ws_root,
            &app_data,
            "ws-lock",
            "ndvi",
            "print('v2')\n",
            vec![ScriptParameterBinding {
                key: "9invalid".into(),
                label: "Bad".into(),
                value_type: ParameterValueType::Integer,
                value: json!(1),
                default_value: json!(1),
                unit: None,
                min: None,
                max: None,
                bind_mode: ParameterBindMode::InlineConst,
            }],
            None,
        );
        assert!(bad_param_res.is_err());
        // Lock must have been released so a valid retry succeeds.
        let ok_res = prepare_code_runner_execution(
            &reg,
            &ws_root,
            &app_data,
            "ws-lock",
            "ndvi",
            "print('v2-ok')\n",
            Vec::new(),
            None,
        );
        assert!(ok_res.is_ok());
        drop(ok_res);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn preserves_outer_code_runner_run_id_in_local_manifest_and_lineage() {
        let tmp = std::env::temp_dir().join(format!("eostage-cr-runid-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let app_data = tmp.join("app_data");
        let ws_root = tmp.join("ws");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(ws_root.join("scripts")).unwrap();
        fs::create_dir_all(ws_root.join("scratch/outputs")).unwrap();

        let pol = WorkspacePathPolicy::from_workspace_root(ws_root.clone(), Vec::new());
        let cancel = Arc::new(AtomicBool::new(false));
        let inp = GeoComputeInput {
            workspace_id: "ws-runid".into(),
            script_rel_path: "scripts/hello.py".into(),
            script_content: Some("print('run-id-ok')\n".into()),
            timeout_sec: 30,
            auto_inspect: false,
            ..Default::default()
        };

        // Traversal run_id_override must be rejected.
        assert!(execute_geo_compute_request_with_stream(
            &app_data,
            &pol,
            &[],
            &inp,
            Some("sess-1"),
            &cancel,
            None,
            None,
            None,
            None,
            Some("../escape"),
        )
        .is_err());

        let envs = crate::compute_local::discover_python_environments(&app_data, Some(&ws_root));
        if !envs.is_empty() {
            let outer_run_id = "cr-test-preserve-42";
            let meta = CodeRunnerLineageMeta {
                script_id: "hello".into(),
                script_version: 1,
                compute_target: ScriptComputeTarget::default(),
                source_kind: "geo_compute".into(),
                approval_id: None,
                parameter_overrides_sha256: None,
            };
            let out = execute_geo_compute_request_with_stream(
                &app_data,
                &pol,
                &[],
                &inp,
                Some("sess-1"),
                &cancel,
                None,
                None,
                None,
                Some(meta),
                Some(outer_run_id),
            )
            .unwrap();
            assert_eq!(out.run_id, outer_run_id);
            if !out.logs.stderr.contains("sandbox_apply")
                && !out.logs.stderr.contains("sandbox-exec")
            {
                assert_eq!(
                    out.status,
                    GeoComputeStatus::Succeeded,
                    "stderr={}",
                    out.logs.stderr
                );
            }

            let manifest_path = pol
                .scratch_dir
                .join(".runs")
                .join(outer_run_id)
                .join("run_manifest.json");
            assert!(manifest_path.is_file());
            let manifest: Value =
                serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
            assert_eq!(manifest["run_id"].as_str(), Some(outer_run_id));

            let lineage_text = fs::read_to_string(&pol.lineage_log).unwrap();
            let last_entry: LineageEntry =
                serde_json::from_str(lineage_text.lines().last().unwrap()).unwrap();
            assert_eq!(last_entry.run_id, outer_run_id);
            assert_eq!(
                last_entry
                    .code_runner_meta
                    .as_ref()
                    .map(|m| m.script_id.as_str()),
                Some("hello")
            );
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn inspect_inline_gee_python_script_validates_bounds_and_safety() {
        let tmp =
            std::env::temp_dir().join(format!("eostage_inline_gee_inspect_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let safe = "import ee\nimg = ee.Image('USGS/SRTMGL1_003')\nresult = img\n";
        let ok_res = inspect_inline_gee_python_script(&tmp, safe);
        assert!(ok_res["blocked_reasons"].as_array().unwrap().is_empty());
        let apr = ok_res["approval_id"].as_str().unwrap_or("");
        assert!(!apr.is_empty(), "expected approval_id for safe GEE script");

        let unsafe_code = "import os\nos.system('echo pwned')\n";
        let bad_res = inspect_inline_gee_python_script(&tmp, unsafe_code);
        assert!(!bad_res["blocked_reasons"].as_array().unwrap().is_empty());
        assert!(bad_res["approval_id"].is_null());

        let empty_res = inspect_inline_gee_python_script(&tmp, "   \n");
        assert!(!empty_res["blocked_reasons"].as_array().unwrap().is_empty());
        assert!(empty_res["approval_id"].is_null());

        let oversized = "a".repeat(MAX_CLOUD_GEE_SCRIPT_BYTES + 1);
        let big_res = inspect_inline_gee_python_script(&tmp, &oversized);
        assert!(!big_res["blocked_reasons"].as_array().unwrap().is_empty());
        assert!(big_res["approval_id"].is_null());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn emits_and_persists_redacted_non_traceback_error_to_sink_and_combined_log() {
        let tmp = std::env::temp_dir().join(format!("eostage-cr-err-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let ws_root = tmp.join("ws");
        let scratch_dir = ws_root.join("scratch");
        fs::create_dir_all(&scratch_dir).unwrap();
        let pol = WorkspacePathPolicy::from_workspace_root(ws_root.clone(), Vec::new());

        let raw_err = "GEO_COMPUTE_WRITE_DENIED: refusing write to /Users/alice/Library/Application Support/EOStage/v3/workspaces/ws/scripts/a.py with Bearer ya29.secret_tok_99";
        let red_err = redact_code_runner_log(raw_err, Some(&ws_root));
        assert_eq!(extract_python_error_line(&red_err, "scripts/a.py"), None);
        let summary = summarize_error_text(&red_err).expect("non-empty error summary");
        assert!(summary.contains("GEO_COMPUTE_WRITE_DENIED"));
        assert!(!summary.contains("alice"));
        assert!(!summary.contains("ya29."));

        let captured: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_ref = Arc::clone(&captured);
        let sink: StreamLogSink = Arc::new(move |stream: &str, line: &str| {
            captured_ref
                .lock()
                .unwrap()
                .push((stream.to_owned(), line.to_owned()));
        });
        let emitted_stderr = Mutex::new(String::new());
        emit_redacted_error_to_sink_dedup(&sink, &emitted_stderr, &red_err);
        persist_error_run_log(&ws_root, &pol, "cr-err-1", &red_err);

        let lines = captured.lock().unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].0, "stderr");
        assert!(lines[0].1.contains("GEO_COMPUTE_WRITE_DENIED"));
        assert!(!lines[0].1.contains("alice"));
        assert!(!lines[0].1.contains("ya29."));
        drop(lines);

        // When traceback was already streamed to stderr, dedup must skip re-emitting it.
        let tb_err = "GEE_SCRIPT_RUNTIME_ERROR: boom\nTraceback (most recent call last):\n  File \"user_gee_script.py\", line 3, in <module>\nValueError: boom";
        *emitted_stderr.lock().unwrap() =
            "Traceback (most recent call last):\n  File \"user_gee_script.py\", line 3, in <module>\nValueError: boom\n"
                .to_owned();
        emit_redacted_error_to_sink_dedup(&sink, &emitted_stderr, tb_err);
        assert_eq!(captured.lock().unwrap().len(), 1);

        let combined_path = scratch_dir
            .join(".runs")
            .join("cr-err-1")
            .join("combined.log");
        assert!(combined_path.is_file());
        let combined = fs::read_to_string(&combined_path).unwrap();
        assert!(combined.contains("=== STDERR ==="));
        assert!(combined.contains("GEO_COMPUTE_WRITE_DENIED"));
        assert!(!combined.contains("alice"));
        assert!(!combined.contains("ya29."));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn persist_error_run_log_refuses_zone_f_and_symlinked_scratch() {
        let tmp =
            std::env::temp_dir().join(format!("eostage-cr-err-policy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let ws_root = tmp.join("ws");
        let meta_dir = ws_root.join(".eostage");
        let git_dir = ws_root.join(".git");
        let chrome_dir = ws_root.join("Library/Application Support/Google/Chrome");
        let outside = tmp.join("outside");
        fs::create_dir_all(&meta_dir).unwrap();
        fs::create_dir_all(&git_dir).unwrap();
        fs::create_dir_all(&chrome_dir).unwrap();
        fs::create_dir_all(&outside).unwrap();

        // 1. Metadata .eostage and genuine Zone F scratch_dir overrides must be rejected.
        for (dir, run_id) in [
            (&meta_dir, "cr-meta-dir"),
            (&git_dir, "cr-zone-f-git"),
            (&chrome_dir, "cr-zone-f-chrome"),
        ] {
            let mut bad_pol = WorkspacePathPolicy::from_workspace_root(ws_root.clone(), Vec::new());
            bad_pol.scratch_dir = dir.clone();
            persist_error_run_log(&ws_root, &bad_pol, run_id, "boom");
            assert!(!dir.join(".runs").exists());
        }

        // 2. Traversal run_id must be rejected.
        let normal_scratch = ws_root.join("scratch_ok");
        fs::create_dir_all(&normal_scratch).unwrap();
        let mut normal_pol = WorkspacePathPolicy::from_workspace_root(ws_root.clone(), Vec::new());
        normal_pol.scratch_dir = normal_scratch;
        persist_error_run_log(&ws_root, &normal_pol, "../../.eostage", "boom");
        assert!(!meta_dir.join("combined.log").exists());

        // 3. Symlinked scratch pointing outside workspace must be rejected.
        #[cfg(unix)]
        {
            let symlink_scratch = ws_root.join("scratch");
            std::os::unix::fs::symlink(&outside, &symlink_scratch).unwrap();
            let sym_pol = WorkspacePathPolicy::from_workspace_root(ws_root.clone(), Vec::new());
            persist_error_run_log(&ws_root, &sym_pol, "cr-symlink", "boom");
            assert!(!outside.join(".runs").exists());
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn code_runner_register_script_supports_gee_and_python_and_enforces_zone_w_confinement() {
        let tmp = std::env::temp_dir().join(format!("eostage-cr-register-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let ws_root = tmp.join("ws");
        let outside = tmp.join("outside");
        fs::create_dir_all(ws_root.join(".eostage")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(
            ws_root.join(".eostage/workspace.toml"),
            "schema_version = 1\n\n[workspace]\nid = \"ws-reg\"\nname = \"Reg\"\ndefault_target = \"local\"\n\n[compute.local]\nconda_env = \"geo-py312\"\n",
        )
        .unwrap();

        // 1. Register CloudGee script -> persists under scripts/gee/ and is idempotent on identical code.
        let gee_payload = CodeRunnerRegisterScriptPayload {
            workspace_id: "ws-reg".to_owned(),
            script_id: Some("gee_s2_composite".to_owned()),
            title: "Sentinel-2 Composite".to_owned(),
            session_id: Some("sess-gee-1".to_owned()),
            target: ScriptComputeTarget::CloudGee {
                language: GeeScriptLanguage::Python,
                project_id: Some("demo-proj".to_owned()),
                bbox: [116.2, 39.8, 116.6, 40.1],
                scale_m: Some(10.0),
            },
            script_rel_path: "scripts/gee/gee_s2_composite.py".to_owned(),
            code: "import ee\nprint('v1')\n".to_owned(),
            parameters: Vec::new(),
            timeout_sec: Some(90),
            truncated: false,
        };
        let res1 = register_script_in_workspace(&ws_root, "ws-reg", gee_payload.clone()).unwrap();
        assert_eq!(res1["artifact"]["script_id"], "gee_s2_composite");
        assert_eq!(res1["artifact"]["current_version"], 1);
        assert_eq!(res1["artifact"]["target"]["kind"], "cloud_gee");
        assert!(ws_root.join("scripts/gee/gee_s2_composite.py").is_file());

        // Re-register identical code -> stays at v1 (idempotent).
        let res1_dup =
            register_script_in_workspace(&ws_root, "ws-reg", gee_payload.clone()).unwrap();
        assert_eq!(res1_dup["artifact"]["current_version"], 1);

        // Update code -> creates v2.
        let mut gee_v2 = gee_payload;
        gee_v2.code = "import ee\nprint('v2')\n".to_owned();
        let res2 = register_script_in_workspace(&ws_root, "ws-reg", gee_v2).unwrap();
        assert_eq!(res2["artifact"]["current_version"], 2);
        assert_eq!(res2["revisions"].as_array().unwrap().len(), 2);

        // 2. Register LocalPythonGeoCompute script -> forces NetworkPolicy::Deny & inherits workspace conda_env.
        let py_payload = CodeRunnerRegisterScriptPayload {
            workspace_id: "ws-reg".to_owned(),
            script_id: None,
            title: "Terrain Slope".to_owned(),
            session_id: Some("sess-py-1".to_owned()),
            target: ScriptComputeTarget::LocalPythonGeoCompute {
                env_name: "default".to_owned(),
                network_policy: NetworkPolicy::AllowLocalhost,
            },
            script_rel_path: "scripts/terrain_slope.py".to_owned(),
            code: "print('slope')\n".to_owned(),
            parameters: Vec::new(),
            timeout_sec: None,
            truncated: false,
        };
        let py_res = register_script_in_workspace(&ws_root, "ws-reg", py_payload).unwrap();
        assert_eq!(py_res["artifact"]["script_id"], "terrain_slope");
        assert_eq!(py_res["artifact"]["target"]["env_name"], "geo-py312");
        assert_eq!(py_res["artifact"]["target"]["network_policy"], "deny");

        // 3. Negative confinement tests (zero side effects before rejection).
        for bad_path in [
            "../escape.py",
            "scripts/../../escape.py",
            "/tmp/abs.py",
            ".eostage/evil.py",
            "outputs/not_zone_w.py",
        ] {
            let bad = CodeRunnerRegisterScriptPayload {
                workspace_id: "ws-reg".to_owned(),
                script_id: Some("bad_path_script".to_owned()),
                title: "Bad".to_owned(),
                session_id: None,
                target: ScriptComputeTarget::LocalPythonGeoCompute {
                    env_name: "auto".to_owned(),
                    network_policy: NetworkPolicy::Deny,
                },
                script_rel_path: bad_path.to_owned(),
                code: "print(1)\n".to_owned(),
                parameters: Vec::new(),
                timeout_sec: None,
                truncated: false,
            };
            assert!(
                register_script_in_workspace(&ws_root, "ws-reg", bad).is_err(),
                "must reject {bad_path}"
            );
        }
        assert!(!ws_root
            .join(".eostage/code_runner/bad_path_script")
            .exists());

        // CloudGee outside scripts/gee/ must be rejected.
        let bad_gee = CodeRunnerRegisterScriptPayload {
            workspace_id: "ws-reg".to_owned(),
            script_id: Some("bad_gee_dir".to_owned()),
            title: "Bad GEE".to_owned(),
            session_id: None,
            target: ScriptComputeTarget::CloudGee {
                language: GeeScriptLanguage::Python,
                project_id: None,
                bbox: [116.0, 39.0, 117.0, 40.0],
                scale_m: None,
            },
            script_rel_path: "scripts/not_gee.py".to_owned(),
            code: "import ee\n".to_owned(),
            parameters: Vec::new(),
            timeout_sec: None,
            truncated: false,
        };
        assert!(register_script_in_workspace(&ws_root, "ws-reg", bad_gee).is_err());
        assert!(!ws_root.join(".eostage/code_runner/bad_gee_dir").exists());

        // Symlinked scripts/ escaping Zone-W must be rejected.
        #[cfg(unix)]
        {
            let ws_sym = tmp.join("ws-sym");
            fs::create_dir_all(&ws_sym).unwrap();
            std::os::unix::fs::symlink(&outside, ws_sym.join("scripts")).unwrap();
            let sym_payload = CodeRunnerRegisterScriptPayload {
                workspace_id: "ws-sym".to_owned(),
                script_id: Some("sym_escape".to_owned()),
                title: "Symlink Escape".to_owned(),
                session_id: None,
                target: ScriptComputeTarget::LocalPythonGeoCompute {
                    env_name: "auto".to_owned(),
                    network_policy: NetworkPolicy::Deny,
                },
                script_rel_path: "scripts/pwn.py".to_owned(),
                code: "print(1)\n".to_owned(),
                parameters: Vec::new(),
                timeout_sec: None,
                truncated: false,
            };
            assert!(register_script_in_workspace(&ws_sym, "ws-sym", sym_payload).is_err());
            assert!(!outside.join("pwn.py").exists());
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn code_runner_parses_object_and_array_workspace_aoi_bbox_json() {
        let obj = r#"{"west":116.2,"south":39.8,"east":116.6,"north":40.1,"crs":"EPSG:4326"}"#;
        assert_eq!(
            crate::agent::parse_workspace_aoi_bbox_json(obj),
            Some([116.2, 39.8, 116.6, 40.1])
        );
        let arr = "[116.2, 39.8, 116.6, 40.1]";
        assert_eq!(
            crate::agent::parse_workspace_aoi_bbox_json(arr),
            Some([116.2, 39.8, 116.6, 40.1])
        );
        assert_eq!(
            crate::agent::parse_workspace_aoi_bbox_json(
                r#"{"west":116.2,"south":40.5,"east":116.6,"north":40.1}"#
            ),
            None
        );
        assert_eq!(
            crate::agent::parse_workspace_aoi_bbox_json(
                r#"{"west":200.0,"south":39.8,"east":116.6,"north":40.1}"#
            ),
            None
        );
    }

    #[test]
    fn cloud_gee_finalize_outputs_emits_result_stdout_attaches_bbox_and_falls_back_to_png_preview()
    {
        let tmp =
            std::env::temp_dir().join(format!("eostage-cr-gee-finalize-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let ws_root = tmp.join("ws");
        fs::create_dir_all(&ws_root).unwrap();

        // Create a valid minimal PNG file and a non-PNG file.
        let valid_png_path = tmp.join("preview.png");
        let mut valid_png_bytes = PNG_SIGNATURE.to_vec();
        valid_png_bytes.extend_from_slice(&[0u8; 16]);
        fs::write(&valid_png_path, &valid_png_bytes).unwrap();

        let bad_png_path = tmp.join("not_a_png.png");
        fs::write(&bad_png_path, b"NOT_A_PNG_PAYLOAD").unwrap();

        let aoi = [116.2, 39.8, 116.6, 40.1];
        let captured = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let cap_cb = Arc::clone(&captured);
        let sink: StreamLogSink = Arc::new(move |stream, line| {
            cap_cb
                .lock()
                .unwrap()
                .push((stream.to_owned(), line.to_owned()));
        });

        // Case A: Tile + Vector + scalar RESULT (with secret token redacted).
        let val_tile = json!({
            "ok": true,
            "result": {
                "mean_ndvi": 0.612,
                "debug_tok": "ya29.secret_oauth_token_abc"
            },
            "tile_url_template": "https://earthengine.googleapis.com/v1/tiles/{z}/{x}/{y}",
            "vector_geojson": {
                "type": "FeatureCollection",
                "features": [{
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [116.4, 39.9] },
                    "properties": { "name": "roi" }
                }]
            }
        });
        let (_lo, _fl, lr_tile) = finalize_cloud_gee_execution_outputs(
            &ws_root,
            "outputs/code_runs/gee_tile_test",
            "gee_tile_test",
            "cr-tile-1",
            aoi,
            &val_tile,
            &sink,
        );
        assert_eq!(lr_tile.len(), 2);
        assert_eq!(lr_tile[0]["kind"], "gee_tile");
        assert_eq!(lr_tile[0]["layer_key"], "gee_tile_0");
        assert_eq!(lr_tile[0]["bbox"], json!(aoi));
        assert_eq!(lr_tile[1]["kind"], "geojson");
        assert_eq!(lr_tile[1]["layer_key"], "gee_vector_0");
        assert_eq!(lr_tile[1]["bbox"], json!(aoi));

        let logs = captured.lock().unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].0, "stdout");
        assert!(logs[0].1.contains("RESULT ="));
        assert!(logs[0].1.contains("0.612"));
        assert!(!logs[0].1.contains("ya29.secret_oauth_token_abc"));
        drop(logs);

        // Case B: Static PNG preview WITHOUT tile_url_template -> emits raster_image preview_data_url + bbox.
        let val_png_only = json!({
            "ok": true,
            "result": null,
            "preview_png_path": valid_png_path.to_string_lossy().to_string(),
        });
        let (lo_png, fl_png, lr_png) = finalize_cloud_gee_execution_outputs(
            &ws_root,
            "outputs/code_runs/gee_png_test",
            "gee_png_test",
            "cr-png-1",
            aoi,
            &val_png_only,
            &sink,
        );
        assert_eq!(lo_png.len(), 1);
        assert_eq!(fl_png.len(), 1);
        assert_eq!(lr_png.len(), 1);
        assert_eq!(lr_png[0]["kind"], "raster_image");
        assert_eq!(lr_png[0]["layer_key"], "gee_preview_0");
        assert_eq!(lr_png[0]["bbox"], json!(aoi));
        assert!(lr_png[0]["preview_data_url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));

        // Case C: Invalid non-PNG bytes at preview_png_path without tile_url_template -> never emits fake data URL.
        let val_bad_png = json!({
            "ok": true,
            "preview_png_path": bad_png_path.to_string_lossy().to_string(),
        });
        let (_lo_bad, _fl_bad, lr_bad) = finalize_cloud_gee_execution_outputs(
            &ws_root,
            "outputs/code_runs/gee_bad_png",
            "gee_bad_png",
            "cr-bad-1",
            aoi,
            &val_bad_png,
            &sink,
        );
        assert!(lr_bad.is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn auto_derived_script_id_disambiguates_cross_directory_collisions_without_overwriting() {
        let tmp = std::env::temp_dir().join(format!("eostage-cr-collision-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let ws_root = tmp.join("ws");
        fs::create_dir_all(&ws_root).unwrap();

        let r1 = register_script_in_workspace(
            &ws_root,
            "ws-col",
            CodeRunnerRegisterScriptPayload {
                workspace_id: "ws-col".to_owned(),
                script_id: None,
                title: "Scripts Analysis".to_owned(),
                session_id: Some("sess-1".to_owned()),
                target: ScriptComputeTarget::LocalPythonGeoCompute {
                    env_name: "auto".to_owned(),
                    network_policy: NetworkPolicy::Deny,
                },
                script_rel_path: "scripts/analysis.py".to_owned(),
                code: "print('scripts')\n".to_owned(),
                parameters: Vec::new(),
                timeout_sec: None,
                truncated: false,
            },
        )
        .unwrap();
        let id1 = r1["artifact"]["script_id"].as_str().unwrap().to_owned();
        assert_eq!(id1, "analysis");

        // Second path in scratch/ sharing the same basename must disambiguate instead of overwriting scripts/analysis.py.
        let r2 = register_script_in_workspace(
            &ws_root,
            "ws-col",
            CodeRunnerRegisterScriptPayload {
                workspace_id: "ws-col".to_owned(),
                script_id: None,
                title: "Scratch Analysis".to_owned(),
                session_id: Some("sess-1".to_owned()),
                target: ScriptComputeTarget::LocalPythonGeoCompute {
                    env_name: "auto".to_owned(),
                    network_policy: NetworkPolicy::Deny,
                },
                script_rel_path: "scratch/analysis.py".to_owned(),
                code: "print('scratch')\n".to_owned(),
                parameters: Vec::new(),
                timeout_sec: None,
                truncated: false,
            },
        )
        .unwrap();
        let id2 = r2["artifact"]["script_id"].as_str().unwrap().to_owned();
        assert_ne!(id2, id1);
        assert!(id2.starts_with("analysis_"));

        // Third path in scripts/gee/ sharing the same basename must also disambiguate cleanly.
        let r3 = register_script_in_workspace(
            &ws_root,
            "ws-col",
            CodeRunnerRegisterScriptPayload {
                workspace_id: "ws-col".to_owned(),
                script_id: None,
                title: "GEE Analysis".to_owned(),
                session_id: Some("sess-1".to_owned()),
                target: ScriptComputeTarget::CloudGee {
                    language: GeeScriptLanguage::Python,
                    project_id: None,
                    bbox: [0.0, 0.0, 0.0, 0.0],
                    scale_m: None,
                },
                script_rel_path: "scripts/gee/analysis.py".to_owned(),
                code: "import ee\nprint('gee')\n".to_owned(),
                parameters: Vec::new(),
                timeout_sec: None,
                truncated: false,
            },
        )
        .unwrap();
        let id3 = r3["artifact"]["script_id"].as_str().unwrap().to_owned();
        assert_ne!(id3, id1);
        assert_ne!(id3, id2);

        // Re-registering scratch/analysis.py with edited code reuses id2 and bumps to v2.
        let r2_v2 = register_script_in_workspace(
            &ws_root,
            "ws-col",
            CodeRunnerRegisterScriptPayload {
                workspace_id: "ws-col".to_owned(),
                script_id: None,
                title: "Scratch Analysis".to_owned(),
                session_id: Some("sess-1".to_owned()),
                target: ScriptComputeTarget::LocalPythonGeoCompute {
                    env_name: "auto".to_owned(),
                    network_policy: NetworkPolicy::Deny,
                },
                script_rel_path: "scratch/analysis.py".to_owned(),
                code: "print('scratch v2')\n".to_owned(),
                parameters: Vec::new(),
                timeout_sec: None,
                truncated: false,
            },
        )
        .unwrap();
        assert_eq!(r2_v2["artifact"]["script_id"], id2);
        assert_eq!(r2_v2["artifact"]["current_version"], 2);

        // Verify all 3 scripts remain intact with their original paths and targets.
        let st = CodeRunnerStore::from_workspace_root(&ws_root);
        let (a1, _, _, _) = st.get_script(&id1, None).unwrap();
        let (a2, _, _, _) = st.get_script(&id2, None).unwrap();
        let (a3, _, _, _) = st.get_script(&id3, None).unwrap();
        assert_eq!(a1.script_rel_path, "scripts/analysis.py");
        assert_eq!(a2.script_rel_path, "scratch/analysis.py");
        assert_eq!(a3.script_rel_path, "scripts/gee/analysis.py");
        assert_eq!(a1.target.source_kind(), "geo_compute");
        assert_eq!(a2.target.source_kind(), "geo_compute");
        assert_eq!(a3.target.source_kind(), "gee_cloud");

        // Explicit script_id colliding with a different compute target must fail closed.
        let conflict = register_script_in_workspace(
            &ws_root,
            "ws-col",
            CodeRunnerRegisterScriptPayload {
                workspace_id: "ws-col".to_owned(),
                script_id: Some(id1),
                title: "Conflicting GEE".to_owned(),
                session_id: None,
                target: ScriptComputeTarget::CloudGee {
                    language: GeeScriptLanguage::Python,
                    project_id: None,
                    bbox: [0.0, 0.0, 0.0, 0.0],
                    scale_m: None,
                },
                script_rel_path: "scripts/gee/analysis.py".to_owned(),
                code: "import ee\n".to_owned(),
                parameters: Vec::new(),
                timeout_sec: None,
                truncated: false,
            },
        );
        assert!(conflict.is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn code_runner_register_script_rejects_truncated_preview_and_oversized_existing_file() {
        let tmp =
            std::env::temp_dir().join(format!("eostage-cr-trunc-guard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let ws_root = tmp.join("ws");
        let scripts_dir = ws_root.join("scripts");
        fs::create_dir_all(&scripts_dir).unwrap();

        let huge_path = scripts_dir.join("huge.py");
        let original_huge = "# full content\nprint('keep me intact')\n";
        fs::write(&huge_path, original_huge).unwrap();

        let trunc_err = register_script_in_workspace(
            &ws_root,
            "ws-trunc",
            CodeRunnerRegisterScriptPayload {
                workspace_id: "ws-trunc".to_owned(),
                script_id: None,
                title: "Huge".to_owned(),
                session_id: None,
                target: ScriptComputeTarget::LocalPythonGeoCompute {
                    env_name: "auto".to_owned(),
                    network_policy: NetworkPolicy::Deny,
                },
                script_rel_path: "scripts/huge.py".to_owned(),
                code: "# truncated preview\n".to_owned(),
                parameters: Vec::new(),
                timeout_sec: None,
                truncated: true,
            },
        )
        .expect_err("truncated preview must be rejected");
        assert_eq!(trunc_err.code, "CODE_RUNNER_TRUNCATED_PREVIEW");
        assert_eq!(fs::read_to_string(&huge_path).unwrap(), original_huge);
        assert!(!ws_root.join(".eostage/code_runner/huge").exists());

        let oversized_path = scripts_dir.join("oversized.py");
        let oversized_bytes = vec![b'#'; 1_048_577];
        fs::write(&oversized_path, &oversized_bytes).unwrap();

        let oversize_err = register_script_in_workspace(
            &ws_root,
            "ws-trunc",
            CodeRunnerRegisterScriptPayload {
                workspace_id: "ws-trunc".to_owned(),
                script_id: None,
                title: "Oversized".to_owned(),
                session_id: None,
                target: ScriptComputeTarget::LocalPythonGeoCompute {
                    env_name: "auto".to_owned(),
                    network_policy: NetworkPolicy::Deny,
                },
                script_rel_path: "scripts/oversized.py".to_owned(),
                code: "# short preview\n".to_owned(),
                parameters: Vec::new(),
                timeout_sec: None,
                truncated: false,
            },
        )
        .expect_err("oversized existing workspace script must not be overwritten");
        assert_eq!(oversize_err.code, "CODE_RUNNER_TRUNCATED_PREVIEW");
        assert_eq!(fs::metadata(&oversized_path).unwrap().len(), 1_048_577);
        assert!(!ws_root.join(".eostage/code_runner/oversized").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_clean_workspace_root_strips_verbatim_disk_and_rejects_unc_and_device() {
        assert_eq!(
            resolve_clean_workspace_root(
                Some(r"\\?\C:\Users\alice\EOStage\ws1"),
                r"\\?\C:\Users\alice\EOStage\ws1\scratch",
            )
            .unwrap(),
            PathBuf::from(r"C:\Users\alice\EOStage\ws1")
        );
        assert_eq!(
            resolve_clean_workspace_root(None, r"\\?\D:\EOStage\ws2\scratch").unwrap(),
            PathBuf::from(r"D:\EOStage\ws2\scratch")
                .parent()
                .unwrap()
                .to_path_buf()
        );
        assert!(resolve_clean_workspace_root(
            Some(r"\\?\UNC\fileserver\share\ws"),
            r"C:\ws\scratch"
        )
        .is_err());
        assert!(resolve_clean_workspace_root(None, r"\\.\PhysicalDrive0").is_err());
    }

    #[test]
    fn resolve_host_app_data_dir_prefers_application_state_then_env_then_existing_store_then_tauri_fallback(
    ) {
        let state_dir = PathBuf::from("/authoritative/EOStage/v3");
        let env_base = std::ffi::OsString::from("/override/EOStage");
        let env_v3 = std::ffi::OsString::from("/override/EOStage/v3");
        let existing_store_dir = PathBuf::from("/legacy/ScenePort/v3");
        let tauri_dir = PathBuf::from("/fallback/org.eostage.desktop");

        // Tier 1: ApplicationServiceState authoritative v3 dir wins.
        assert_eq!(
            crate::application::resolve_host_app_data_dir_with(
                Some(state_dir.clone()),
                Some(env_base.clone()),
                Some(existing_store_dir.clone()),
                Ok(tauri_dir.clone()),
            )
            .unwrap(),
            state_dir
        );
        // Tier 2: EOSTAGE_APP_DATA_DIR appends `/v3` when not already ending in `v3`.
        assert_eq!(
            crate::application::resolve_host_app_data_dir_with(
                None,
                Some(env_base),
                Some(existing_store_dir.clone()),
                Ok(tauri_dir.clone()),
            )
            .unwrap(),
            PathBuf::from("/override/EOStage/v3")
        );
        // Tier 2: EOSTAGE_APP_DATA_DIR already ending in `v3` does NOT double-append `v3`.
        assert_eq!(
            crate::application::resolve_host_app_data_dir_with(
                None,
                Some(env_v3),
                Some(existing_store_dir.clone()),
                Ok(tauri_dir.clone()),
            )
            .unwrap(),
            PathBuf::from("/override/EOStage/v3")
        );
        // Tier 3: existing store parent (`<base>/<Brand>/v3`) wins over Tauri `org.eostage.desktop`.
        assert_eq!(
            crate::application::resolve_host_app_data_dir_with(
                None,
                Some(std::ffi::OsString::new()),
                Some(existing_store_dir.clone()),
                Ok(tauri_dir.clone()),
            )
            .unwrap(),
            existing_store_dir
        );
        // Tier 4: Tauri fallback appends `/v3` to stay at v3 root.
        assert_eq!(
            crate::application::resolve_host_app_data_dir_with(
                None,
                None,
                None,
                Ok(tauri_dir.clone()),
            )
            .unwrap(),
            tauri_dir.join("v3")
        );
    }

    #[test]
    fn code_runner_register_script_blocks_truncated_overwrite_of_existing_large_registered_script()
    {
        let tmp = std::env::temp_dir().join(format!(
            "eostage-cr-existing-trunc-guard-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let ws_root = tmp.join("ws");
        fs::create_dir_all(ws_root.join("scripts")).unwrap();

        let full_large_code = format!("# large valid script\n{}\n", "x = 1\n".repeat(190_000));
        assert!(full_large_code.len() > 1_048_576);
        assert!(full_large_code.len() < 2 * 1024 * 1024);

        let registered = register_script_in_workspace(
            &ws_root,
            "ws-large",
            CodeRunnerRegisterScriptPayload {
                workspace_id: "ws-large".to_owned(),
                script_id: Some("big_model".to_owned()),
                title: "Big Model".to_owned(),
                session_id: None,
                target: ScriptComputeTarget::LocalPythonGeoCompute {
                    env_name: "auto".to_owned(),
                    network_policy: NetworkPolicy::Deny,
                },
                script_rel_path: "scripts/big_model.py".to_owned(),
                code: full_large_code.clone(),
                parameters: Vec::new(),
                timeout_sec: None,
                truncated: false,
            },
        )
        .expect("initial registration of 1.1 MiB local Python script must succeed");
        assert_eq!(registered["artifact"]["script_id"], "big_model");

        // Subsequent update with truncated preview (truncated omitted/false) MUST fail closed
        // and preserve both the on-disk script and CodeRunnerStore revision.
        let overwrite_err = register_script_in_workspace(
            &ws_root,
            "ws-large",
            CodeRunnerRegisterScriptPayload {
                workspace_id: "ws-large".to_owned(),
                script_id: Some("big_model".to_owned()),
                title: "Big Model".to_owned(),
                session_id: None,
                target: ScriptComputeTarget::LocalPythonGeoCompute {
                    env_name: "auto".to_owned(),
                    network_policy: NetworkPolicy::Deny,
                },
                script_rel_path: "scripts/big_model.py".to_owned(),
                code: "# truncated 1 MiB preview\n".to_owned(),
                parameters: Vec::new(),
                timeout_sec: None,
                truncated: false,
            },
        )
        .expect_err("truncated preview must not overwrite existing >1 MiB registered script");
        assert_eq!(overwrite_err.code, "CODE_RUNNER_TRUNCATED_PREVIEW");

        let st = CodeRunnerStore::from_workspace_root(&ws_root);
        let (_, _, stored_code, revs) = st.get_script("big_model", None).unwrap();
        assert_eq!(stored_code.len(), full_large_code.len());
        assert_eq!(revs.len(), 1);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scrub_home_prefixes_redacts_json_escaped_and_spaced_windows_usernames() {
        let cases = [
            r"failed at C:\Users\Alice Smith\AppData\Local\EOStage\v3\tasks.sqlite3",
            r#"{"path":"C:\\Users\\Alice Smith\\AppData\\Local\\EOStage\\v3\\tasks.sqlite3"}"#,
            r#"{\"path\":\"C:\\\\Users\\\\Alice Smith\\\\Documents\\\\run.py\"}"#,
            r#"{"cwd":"C:\\Users\\Alice Smith"}"#,
            r"USERPROFILE=C:\Users\Alice Smith",
            r#"{"path":"C:\\Users\\张三\\project\\run.py"}"#,
        ];
        for raw in cases {
            let scrubbed = scrub_home_prefixes(raw);
            assert!(
                !scrubbed.contains("Alice")
                    && !scrubbed.contains("Smith")
                    && !scrubbed.contains("张三"),
                "Windows username leaked in scrub_home_prefixes: {scrubbed}"
            );
            assert!(scrubbed.contains("<drive>:/Users/<user>"), "{scrubbed}");
        }
        // Unquoted mid-sentence prose after non-spaced Windows user must not be over-redacted.
        let prose = scrub_home_prefixes(r"failed at C:\Users\Bob and quit");
        assert_eq!(prose, "failed at <drive>:/Users/<user> and quit");
    }

    #[test]
    fn local_lineage_backfill_guards_block_physics_and_persistence_failures() {
        use insar_agent::geo_compute::GeoComputeLogs;
        use insar_agent::physics_guard::{
            GuardrailSeverity, PhysicsDomain, PhysicsFinding, PhysicsGuardReport, PhysicsStage,
        };

        let mut blocked_out = GeoComputeOutput {
            run_id: "r-blocked".into(),
            workspace_id: "ws".into(),
            target_id: "local".into(),
            status: GeoComputeStatus::Failed,
            exit_code: 2,
            duration_ms: 10,
            script: GeoComputeScriptInfo {
                rel_path: "scripts/demo.py".into(),
                sha256: "0".repeat(64),
            },
            env_fingerprint: Default::default(),
            logs: GeoComputeLogs {
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                complete: true,
                full_log_rel_path: None,
            },
            artifacts: Vec::new(),
            lineage_entry_id: String::new(),
            physics_guard: Some(PhysicsGuardReport::from_findings(vec![PhysicsFinding {
                rule_id: "PHY-CRS-003".into(),
                domain: PhysicsDomain::Crs,
                stage: PhysicsStage::PostProbe,
                severity: GuardrailSeverity::Block,
                artifact_rel_path: Some("scratch/outputs/a.tif".into()),
                observed: serde_json::json!({"crs": null}),
                message: "Missing CRS".into(),
                repair_hint: None,
            }])),
            quarantined_artifacts: Vec::new(),
            quarantine_diagnostics: Vec::new(),
            persistence_error: None,
        };
        assert!(
            !should_backfill_local_lineage(&blocked_out),
            "blocking physics_guard must never be backfilled into lineage.jsonl"
        );

        blocked_out.physics_guard = Some(PhysicsGuardReport::from_findings(vec![PhysicsFinding {
            rule_id: "PHY-WARN-001".into(),
            domain: PhysicsDomain::Opt,
            stage: PhysicsStage::PostProbe,
            severity: GuardrailSeverity::Warn,
            artifact_rel_path: None,
            observed: serde_json::json!({}),
            message: "Advisory".into(),
            repair_hint: None,
        }]));
        assert!(should_backfill_local_lineage(&blocked_out));

        blocked_out.physics_guard = None;
        assert!(should_backfill_local_lineage(&blocked_out));

        assert!(!should_backfill_local_error_lineage(
            "GEO_COMPUTE_MANIFEST_FAILED: disk full"
        ));
        assert!(!should_backfill_local_error_lineage(
            "GEO_COMPUTE_LINEAGE_FAILED: permission denied"
        ));
        assert!(!should_backfill_local_error_lineage(
            "GEO_COMPUTE_QUARANTINE_DIR_FAILED: symlinked ancestor"
        ));
        assert!(should_backfill_local_error_lineage(
            "GEO_COMPUTE_EXEC_FAILED: process crashed"
        ));

        // Post-flight block with already-streamed stderr emits only the unemitted block line.
        let full = "worker warning line\nGEO_COMPUTE_PHYSICS_BLOCKED (PHY-CRS-003): [PHY-CRS-003] missing CRS";
        assert_eq!(
            select_unemitted_stderr_tail(full, "worker warning line\n", true).as_deref(),
            Some("GEO_COMPUTE_PHYSICS_BLOCKED (PHY-CRS-003): [PHY-CRS-003] missing CRS")
        );
        assert_eq!(select_unemitted_stderr_tail(full, full, true), None);
        assert_eq!(
            select_unemitted_stderr_tail(full, "", true).as_deref(),
            Some(full)
        );
    }
}
