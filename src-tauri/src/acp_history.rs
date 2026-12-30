//! Persistent local ACP conversation history store under `<app_data_dir>/v3/acp_history/`.
//!
//! Security & durability guarantees:
//! - Strict session ID allowlist (`[A-Za-z0-9_-]{1,96}`) to prevent path traversal.
//! - Rejects symlinks across all ancestor components (including `<app_data_dir>/v3`)
//!   and individual session files, opening files with `O_NOFOLLOW` on Unix.
//! - Atomic temp-file + `sync_all()` + rename writes with enforced Unix `0700` dir /
//!   `0600` file modes (permission errors fail closed).
//! - Bounded reads (`take(MAX_HISTORY_FILE_BYTES + 1)` + fd size check BEFORE allocation),
//!   bounded events (`MAX_HISTORY_EVENTS_PER_SESSION`), bounded text size, and bounded
//!   per-event metadata (`MAX_HISTORY_EVENT_METADATA_BYTES`).
//! - Redacts sensitive text and strips secret-like metadata keys before persisting.
//! - Resilient `list()`: skips unreadable/corrupted/oversized files without failing listing.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use insar_acp::adapters::AcpAdapterId;
use insar_acp::transport::redact_sensitive_text;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const ACP_HISTORY_SCHEMA_VERSION: u32 = 1;
pub const MAX_HISTORY_EVENTS_PER_SESSION: usize = 2_000;
pub const MAX_HISTORY_EVENT_TEXT_BYTES: usize = 64 * 1024;
pub const MAX_HISTORY_EVENT_METADATA_BYTES: usize = 16 * 1024;
pub const MAX_HISTORY_FILE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_HISTORY_LIST_LIMIT: usize = 200;
pub const DEFAULT_HISTORY_LIST_LIMIT: usize = 50;
pub const MAX_TITLE_CHARS: usize = 80;
pub const DEFAULT_SESSION_TITLE: &str = "New ACP session";

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpHistoryEventKind {
    User,
    Assistant,
    Thought,
    Tool,
    Permission,
    Question,
    Conclusion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpHistoryEvent {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub kind: AcpHistoryEventKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpHistorySessionMetadata {
    pub id: String,
    pub adapter_id: AcpAdapterId,
    pub adapter_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_agent_session_id: Option<String>,
    #[serde(default)]
    pub supports_load_session: bool,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub turn_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpHistorySessionRecord {
    pub schema_version: u32,
    pub metadata: AcpHistorySessionMetadata,
    #[serde(default)]
    pub events: Vec<AcpHistoryEvent>,
}

#[derive(Debug, Clone)]
pub struct NewAcpHistorySession {
    pub id: String,
    pub adapter_id: AcpAdapterId,
    pub adapter_label: String,
    pub model_id: Option<String>,
    pub title: Option<String>,
    pub workspace_id: Option<String>,
    pub workspace_root: Option<String>,
    pub remote_agent_session_id: Option<String>,
    pub supports_load_session: bool,
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

pub fn validate_history_session_id(session_id: &str) -> Result<(), String> {
    if session_id.is_empty() || session_id.len() > 96 {
        return Err("invalid ACP history session id length".to_owned());
    }
    if !session_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("ACP history session id contains disallowed characters".to_owned());
    }
    Ok(())
}

pub fn derive_session_title(prompt_text: &str) -> String {
    let first_line = prompt_text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if first_line.is_empty() {
        return DEFAULT_SESSION_TITLE.to_owned();
    }
    let redacted = redact_sensitive_text(first_line);
    let chars: Vec<char> = redacted.chars().collect();
    if chars.len() <= MAX_TITLE_CHARS {
        redacted
    } else {
        let mut out: String = chars.into_iter().take(MAX_TITLE_CHARS - 1).collect();
        out.push('…');
        out
    }
}

fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = input[..end].to_owned();
    out.push_str(" [truncated]");
    out
}

fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authorization"
            | "bearer"
            | "token"
            | "access_token"
            | "refresh_token"
            | "api_key"
            | "apikey"
            | "api-key"
            | "password"
            | "secret"
            | "eostage_mcp_token"
            | "openai_api_key"
            | "anthropic_api_key"
            | "gemini_api_key"
            | "google_api_key"
    ) || lower.ends_with("_api_key")
        || lower.ends_with("_token")
        || lower.ends_with("_secret")
        || lower.ends_with("_password")
}

fn sanitize_metadata_value(val: &Value) -> Value {
    match val {
        Value::String(s) => Value::String(truncate_utf8_bytes(&redact_sensitive_text(s), 4_096)),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_metadata_value).collect()),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if is_secret_key(k) {
                    out.insert(k.clone(), Value::String("<redacted>".to_owned()));
                } else {
                    out.insert(k.clone(), sanitize_metadata_value(v));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn sanitize_and_bound_metadata(val: &Value) -> Value {
    let sanitized = sanitize_metadata_value(val);
    let byte_len = serde_json::to_vec(&sanitized).map_or(usize::MAX, |v| v.len());
    if byte_len > MAX_HISTORY_EVENT_METADATA_BYTES {
        json!({ "truncated": true })
    } else {
        sanitized
    }
}

fn sanitize_event_text(text: &str) -> String {
    let redacted = redact_sensitive_text(text);
    truncate_utf8_bytes(&redacted, MAX_HISTORY_EVENT_TEXT_BYTES)
}

fn reject_symlink(path: &Path) -> Result<(), String> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!(
            "refusing to access symlinked ACP history path '{}'",
            path.display()
        ));
    }
    Ok(())
}

/// Checks every path component under `base` (when present) or across `path` for symlinks.
fn ensure_no_symlink_ancestors(path: &Path, base: Option<&Path>) -> Result<(), String> {
    if let Some(root) = base {
        let rel = path
            .strip_prefix(root)
            .map_err(|_| "ACP history path escaped app_data_dir".to_owned())?;
        let mut cur = root.to_path_buf();
        reject_symlink(&cur)?;
        for comp in rel.components() {
            match comp {
                Component::Normal(s) => {
                    cur.push(s);
                    reject_symlink(&cur)?;
                }
                Component::CurDir => {}
                _ => return Err("ACP history path contains disallowed component".to_owned()),
            }
        }
        return Ok(());
    }
    let mut cur = PathBuf::new();
    for comp in path.components() {
        cur.push(comp);
        if matches!(comp, Component::RootDir | Component::Prefix(_)) {
            continue;
        }
        // Skip OS-level root symlinks on macOS (`/var -> /private/var`, `/tmp -> /private/tmp`).
        #[cfg(target_os = "macos")]
        if matches!(cur.to_str(), Some("/var" | "/tmp" | "/etc")) {
            continue;
        }
        reject_symlink(&cur)?;
    }
    Ok(())
}

fn ensure_private_dir(dir: &Path, base: Option<&Path>) -> Result<(), String> {
    ensure_no_symlink_ancestors(dir, base)?;
    fs::create_dir_all(dir).map_err(|e| format!("failed to create ACP history dir: {e}"))?;
    ensure_no_symlink_ancestors(dir, base)?;
    let meta =
        fs::symlink_metadata(dir).map_err(|e| format!("failed to inspect ACP history dir: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("ACP history root must be a real directory".to_owned());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("failed to set 0700 permissions on ACP history dir: {e}"))?;
        let verified = fs::symlink_metadata(dir)
            .map_err(|e| format!("failed to verify ACP history dir permissions: {e}"))?;
        if verified.permissions().mode() & 0o077 != 0 {
            return Err("ACP history dir permissions are too permissive".to_owned());
        }
    }
    Ok(())
}

fn write_file_atomic_private(
    target: &Path,
    base: Option<&Path>,
    bytes: &[u8],
) -> Result<(), String> {
    let dir = target
        .parent()
        .ok_or_else(|| "ACP history target has no parent dir".to_owned())?;
    ensure_private_dir(dir, base)?;
    reject_symlink(target)?;
    let tmp = dir.join(format!(
        ".tmp-{}-{}.json.part",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let write_res = {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(&tmp).and_then(|mut f| {
            f.write_all(bytes)?;
            f.sync_all()
        })
    };
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to write ACP history temp file: {e}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "failed to set 0600 permissions on ACP history file: {e}"
            ));
        }
    }
    reject_symlink(target)?;
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("failed to commit ACP history file: {e}")
    })
}

fn read_bounded_no_symlink(
    path: &Path,
    base: Option<&Path>,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    ensure_no_symlink_ancestors(path, base)?;
    let lmeta =
        fs::symlink_metadata(path).map_err(|e| format!("ACP history file unavailable: {e}"))?;
    if lmeta.file_type().is_symlink() {
        return Err(format!(
            "refusing to read symlinked ACP history file '{}'",
            path.display()
        ));
    }
    if !lmeta.is_file() {
        return Err("ACP history path is not a regular file".to_owned());
    }
    if lmeta.len() > max_bytes as u64 {
        return Err("ACP history file exceeds max size".to_owned());
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file: File = opts
        .open(path)
        .map_err(|e| format!("failed to open ACP history file: {e}"))?;
    let fd_meta = file
        .metadata()
        .map_err(|e| format!("failed to inspect opened ACP history file: {e}"))?;
    if !fd_meta.is_file() {
        return Err("ACP history fd is not a regular file".to_owned());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fd_meta.dev() != lmeta.dev() || fd_meta.ino() != lmeta.ino() {
            return Err("ACP history file changed during open".to_owned());
        }
    }
    if fd_meta.len() > max_bytes as u64 {
        return Err("ACP history file exceeds max size".to_owned());
    }

    let cap = (fd_meta.len() as usize).min(max_bytes).saturating_add(1);
    let mut buf = Vec::with_capacity(cap);
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed to read ACP history file: {e}"))?;
    if buf.len() > max_bytes {
        return Err("ACP history file exceeds max size".to_owned());
    }
    Ok(buf)
}

fn enforce_record_bounds(record: &mut AcpHistorySessionRecord) {
    if record.events.len() > MAX_HISTORY_EVENTS_PER_SESSION {
        let drop_n = record.events.len() - MAX_HISTORY_EVENTS_PER_SESSION;
        record.events.drain(..drop_n);
    }
}

/// Thread-safe persistent store for ACP session transcripts under `<app_data_dir>/v3/acp_history/`.
pub struct AcpHistoryStore {
    app_data_dir: Option<PathBuf>,
    root_dir: PathBuf,
    write_lock: Mutex<()>,
}

impl AcpHistoryStore {
    /// Creates a store rooted at `<app_data_dir>/v3/acp_history/` when given a
    /// base app-data directory, or `<app_data_dir>/acp_history/` when given an
    /// authoritative `v3` data root (preventing `v3/v3/acp_history/`).
    pub fn from_app_data_dir(app_data_dir: &Path) -> Self {
        let root_dir = if app_data_dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("v3"))
        {
            app_data_dir.join("acp_history")
        } else {
            app_data_dir.join("v3").join("acp_history")
        };
        Self {
            app_data_dir: Some(app_data_dir.to_path_buf()),
            root_dir,
            write_lock: Mutex::new(()),
        }
    }

    pub fn new(root_dir: PathBuf) -> Self {
        Self {
            app_data_dir: None,
            root_dir,
            write_lock: Mutex::new(()),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    fn session_path(&self, session_id: &str) -> Result<PathBuf, String> {
        validate_history_session_id(session_id)?;
        Ok(self.root_dir.join(format!("{session_id}.json")))
    }

    fn save_locked(&self, record: &mut AcpHistorySessionRecord) -> Result<(), String> {
        enforce_record_bounds(record);
        let mut bytes = serde_json::to_vec_pretty(record)
            .map_err(|e| format!("failed to serialize ACP history: {e}"))?;
        // Trim oldest events if serialized file exceeds the byte budget.
        while bytes.len() > MAX_HISTORY_FILE_BYTES && record.events.len() > 1 {
            let remove_count = (record.events.len() / 4).max(1);
            let actual = remove_count.min(record.events.len() - 1);
            record.events.drain(..actual);
            bytes = serde_json::to_vec_pretty(record)
                .map_err(|e| format!("failed to serialize trimmed ACP history: {e}"))?;
        }
        if bytes.len() > MAX_HISTORY_FILE_BYTES {
            return Err("ACP history record exceeds maximum allowed size".to_owned());
        }
        let path = self.session_path(&record.metadata.id)?;
        write_file_atomic_private(&path, self.app_data_dir.as_deref(), &bytes)
    }

    fn load_unlocked(&self, session_id: &str) -> Result<AcpHistorySessionRecord, String> {
        let path = self.session_path(session_id)?;
        let raw =
            read_bounded_no_symlink(&path, self.app_data_dir.as_deref(), MAX_HISTORY_FILE_BYTES)
                .map_err(|e| format!("ACP history session '{session_id}' unavailable: {e}"))?;
        let record: AcpHistorySessionRecord = serde_json::from_slice(&raw)
            .map_err(|e| format!("ACP history session '{session_id}' is corrupted: {e}"))?;
        if record.metadata.id != session_id {
            return Err(format!(
                "ACP history session id mismatch for '{session_id}'"
            ));
        }
        Ok(record)
    }

    pub fn create_session(
        &self,
        spec: NewAcpHistorySession,
    ) -> Result<AcpHistorySessionMetadata, String> {
        validate_history_session_id(&spec.id)?;
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = now_unix_ms();
        let metadata = AcpHistorySessionMetadata {
            id: spec.id,
            adapter_id: spec.adapter_id,
            adapter_label: spec.adapter_label,
            model_id: spec.model_id,
            title: spec
                .title
                .as_deref()
                .map(derive_session_title)
                .unwrap_or_else(|| DEFAULT_SESSION_TITLE.to_owned()),
            workspace_id: spec.workspace_id,
            workspace_root: spec.workspace_root,
            remote_agent_session_id: spec.remote_agent_session_id,
            supports_load_session: spec.supports_load_session,
            created_at_ms: now,
            updated_at_ms: now,
            turn_count: 0,
        };
        let mut record = AcpHistorySessionRecord {
            schema_version: ACP_HISTORY_SCHEMA_VERSION,
            metadata: metadata.clone(),
            events: Vec::new(),
        };
        self.save_locked(&mut record)?;
        Ok(metadata)
    }

    pub fn append_event(
        &self,
        session_id: &str,
        kind: AcpHistoryEventKind,
        text: &str,
        metadata: Option<Value>,
    ) -> Result<AcpHistoryEvent, String> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut record = self.load_unlocked(session_id)?;
        let next_seq = record.events.last().map_or(1, |e| e.seq.saturating_add(1));
        let now = now_unix_ms();
        let safe_text = sanitize_event_text(text);
        let safe_meta = metadata.as_ref().map(sanitize_and_bound_metadata);
        let event = AcpHistoryEvent {
            seq: next_seq,
            timestamp_ms: now,
            kind,
            text: safe_text,
            metadata: safe_meta,
        };
        if kind == AcpHistoryEventKind::User {
            record.metadata.turn_count = record.metadata.turn_count.saturating_add(1);
            if record.metadata.title == DEFAULT_SESSION_TITLE && !event.text.trim().is_empty() {
                record.metadata.title = derive_session_title(&event.text);
            }
        }
        record.metadata.updated_at_ms = now;
        record.events.push(event.clone());
        self.save_locked(&mut record)?;
        Ok(event)
    }

    pub fn update_model(&self, session_id: &str, model_id: Option<String>) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut record = self.load_unlocked(session_id)?;
        record.metadata.model_id = model_id;
        record.metadata.updated_at_ms = now_unix_ms();
        self.save_locked(&mut record)
    }

    pub fn update_remote_session(
        &self,
        session_id: &str,
        remote_agent_session_id: Option<String>,
        supports_load_session: bool,
        model_id: Option<String>,
    ) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut record = self.load_unlocked(session_id)?;
        record.metadata.remote_agent_session_id = remote_agent_session_id;
        record.metadata.supports_load_session = supports_load_session;
        if model_id.is_some() {
            record.metadata.model_id = model_id;
        }
        record.metadata.updated_at_ms = now_unix_ms();
        self.save_locked(&mut record)
    }

    pub fn load(&self, session_id: &str) -> Result<AcpHistorySessionRecord, String> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.load_unlocked(session_id)
    }

    pub fn list(
        &self,
        workspace_id: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<AcpHistorySessionMetadata>, String> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ensure_no_symlink_ancestors(&self.root_dir, self.app_data_dir.as_deref())?;
        if !self.root_dir.exists() {
            return Ok(Vec::new());
        }
        let capped_limit = limit
            .unwrap_or(DEFAULT_HISTORY_LIST_LIMIT)
            .clamp(1, MAX_HISTORY_LIST_LIMIT);
        let mut out = Vec::new();
        let entries = fs::read_dir(&self.root_dir)
            .map_err(|e| format!("failed to read ACP history dir: {e}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if stem.starts_with(".tmp-") || validate_history_session_id(stem).is_err() {
                continue;
            }
            let Ok(raw) = read_bounded_no_symlink(
                &path,
                self.app_data_dir.as_deref(),
                MAX_HISTORY_FILE_BYTES,
            ) else {
                continue;
            };
            let Ok(record) = serde_json::from_slice::<AcpHistorySessionRecord>(&raw) else {
                continue;
            };
            if record.metadata.id != stem {
                continue;
            }
            if let Some(ws) = workspace_id {
                if record.metadata.workspace_id.as_deref() != Some(ws) {
                    continue;
                }
            }
            out.push(record.metadata);
        }
        out.sort_by(|a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        out.truncate(capped_limit);
        Ok(out)
    }

    pub fn delete(&self, session_id: &str) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = self.session_path(session_id)?;
        ensure_no_symlink_ancestors(&self.root_dir, self.app_data_dir.as_deref())?;
        if !path.exists() {
            return Ok(());
        }
        reject_symlink(&path)?;
        fs::remove_file(&path).map_err(|e| format!("failed to delete ACP history session: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn history_create_append_list_load_delete_and_redaction() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "eostage-acp-history-test-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        let store = AcpHistoryStore::from_app_data_dir(&tmp_dir);

        let meta_a = store
            .create_session(NewAcpHistorySession {
                id: "sess_alpha_1".to_owned(),
                adapter_id: AcpAdapterId::ClaudeCode,
                adapter_label: "Claude Code".to_owned(),
                model_id: Some("sonnet-4".to_owned()),
                title: None,
                workspace_id: Some("ws-1".to_owned()),
                workspace_root: Some("/tmp/ws-1".to_owned()),
                remote_agent_session_id: Some("remote-1".to_owned()),
                supports_load_session: true,
            })
            .expect("create sess_alpha_1");
        assert_eq!(meta_a.title, DEFAULT_SESSION_TITLE);
        assert_eq!(meta_a.turn_count, 0);

        store
            .create_session(NewAcpHistorySession {
                id: "sess_beta_2".to_owned(),
                adapter_id: AcpAdapterId::GeminiCli,
                adapter_label: "Gemini CLI".to_owned(),
                model_id: None,
                title: Some("DEM inspection".to_owned()),
                workspace_id: Some("ws-2".to_owned()),
                workspace_root: Some("/tmp/ws-2".to_owned()),
                remote_agent_session_id: None,
                supports_load_session: false,
            })
            .expect("create sess_beta_2");

        // Append events including a synthetic token/secret that must be redacted before disk write.
        store
            .append_event(
                "sess_alpha_1",
                AcpHistoryEventKind::User,
                "Search Sentinel-1 scenes with api_key=sk-test-secret-123456",
                Some(json!({ "authorization": "Bearer super-secret-value", "ok": true })),
            )
            .expect("append user");
        store
            .append_event(
                "sess_alpha_1",
                AcpHistoryEventKind::Thought,
                "Checking AOI",
                None,
            )
            .expect("append thought");
        store
            .append_event(
                "sess_alpha_1",
                AcpHistoryEventKind::Assistant,
                "Found 12 scenes.",
                None,
            )
            .expect("append assistant");
        store
            .update_model("sess_alpha_1", Some("opus-4".to_owned()))
            .expect("update model");

        // Verify Unix 0700 dir and 0600 file permissions.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(store.root_dir()).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700, "history dir must be 0700");
            let file_path = store.root_dir().join("sess_alpha_1.json");
            let mode = fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "history file must be 0600");
        }

        // Raw file must not contain leaked secrets.
        let raw_on_disk =
            fs::read_to_string(store.root_dir().join("sess_alpha_1.json")).expect("read raw");
        assert!(!raw_on_disk.contains("sk-test-secret-123456"));
        assert!(!raw_on_disk.contains("super-secret-value"));
        assert!(raw_on_disk.contains("<redacted>"));

        let loaded = store.load("sess_alpha_1").expect("load");
        assert_eq!(loaded.metadata.turn_count, 1);
        assert_eq!(loaded.metadata.model_id.as_deref(), Some("opus-4"));
        assert_eq!(loaded.events.len(), 3);
        assert_eq!(loaded.events[0].seq, 1);
        assert_eq!(loaded.events[2].seq, 3);
        assert!(loaded
            .metadata
            .title
            .starts_with("Search Sentinel-1 scenes"));

        // Oversized metadata is replaced with {"truncated": true} instead of evicting prior turns.
        let huge_meta = json!({ "items": vec!["x".repeat(500); 64] });
        store
            .append_event(
                "sess_alpha_1",
                AcpHistoryEventKind::Tool,
                "Big output",
                Some(huge_meta),
            )
            .expect("append huge meta");
        let after_huge = store.load("sess_alpha_1").expect("load after huge");
        assert_eq!(after_huge.events.len(), 4);
        assert_eq!(
            after_huge.events[3].metadata,
            Some(json!({ "truncated": true }))
        );

        // Inject a corrupted JSON file and an oversized file; verify list() skips both cleanly.
        fs::write(store.root_dir().join("corrupt_99.json"), b"{not-valid-json").unwrap();
        let oversized = File::create(store.root_dir().join("oversized_88.json")).unwrap();
        oversized
            .set_len(MAX_HISTORY_FILE_BYTES as u64 + 1024)
            .unwrap();
        drop(oversized);
        assert!(store.load("oversized_88").is_err());

        let all = store.list(None, None).expect("list all");
        assert_eq!(all.len(), 2);

        let ws1 = store.list(Some("ws-1"), None).expect("list ws-1");
        assert_eq!(ws1.len(), 1);
        assert_eq!(ws1[0].id, "sess_alpha_1");

        // Path traversal rejected.
        assert!(store.load("../escape").is_err());
        assert!(store.delete("a/b").is_err());

        // Delete removes file cleanly.
        store.delete("sess_beta_2").expect("delete");
        assert_eq!(store.list(None, None).expect("list after delete").len(), 1);
        assert!(store.load("sess_beta_2").is_err());

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[cfg(unix)]
    #[test]
    fn history_rejects_intermediate_symlink_ancestor() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "eostage-acp-history-sym-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let real_outside = tmp_dir.join("outside");
        let app_data = tmp_dir.join("appdata");
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&real_outside).unwrap();
        fs::create_dir_all(&app_data).unwrap();
        std::os::unix::fs::symlink(&real_outside, app_data.join("v3")).unwrap();

        let store = AcpHistoryStore::from_app_data_dir(&app_data);
        let res = store.create_session(NewAcpHistorySession {
            id: "sym_sess".to_owned(),
            adapter_id: AcpAdapterId::CodexCli,
            adapter_label: "Codex CLI".to_owned(),
            model_id: None,
            title: None,
            workspace_id: None,
            workspace_root: None,
            remote_agent_session_id: None,
            supports_load_session: false,
        });
        assert!(res.is_err(), "symlinked v3 ancestor must be rejected");
        assert!(store.list(None, None).is_err());

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn history_atomic_write_leaves_no_tmp_files() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "eostage-acp-history-atomic-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        let store = AcpHistoryStore::from_app_data_dir(&tmp_dir);

        store
            .create_session(NewAcpHistorySession {
                id: "atomic_sess".to_owned(),
                adapter_id: AcpAdapterId::CodexCli,
                adapter_label: "Codex CLI".to_owned(),
                model_id: None,
                title: Some("Atomic test".to_owned()),
                workspace_id: None,
                workspace_root: None,
                remote_agent_session_id: None,
                supports_load_session: false,
            })
            .unwrap();

        for i in 0..10 {
            store
                .append_event(
                    "atomic_sess",
                    AcpHistoryEventKind::Assistant,
                    &format!("Chunk {i}"),
                    None,
                )
                .unwrap();
        }

        let files: Vec<String> = fs::read_dir(store.root_dir())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, vec!["atomic_sess.json".to_owned()]);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn from_app_data_dir_avoids_double_v3_nesting_when_already_at_v3_root() {
        let base = PathBuf::from("/authoritative/EOStage");
        let v3 = base.join("v3");
        assert_eq!(
            AcpHistoryStore::from_app_data_dir(&base).root_dir(),
            v3.join("acp_history").as_path()
        );
        assert_eq!(
            AcpHistoryStore::from_app_data_dir(&v3).root_dir(),
            v3.join("acp_history").as_path()
        );
    }
}
