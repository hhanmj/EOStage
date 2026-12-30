//! Fail-closed Tauri IPC bridge for SQLite v47 Workspaces, Zone R/W DataMounts,
//! WorkspaceSpatialContext, three-channel SteerQueue, and session pinned
//! constraints.
//!
//! All filesystem checks fail closed with zero side effects before rejection.
//! Removing a mount or deleting a workspace never deletes user files on disk.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use insar_agent::data_uri::DataURI;
use insar_agent::history::PinnedConstraint;
use insar_agent::session::StoreAccess;
use insar_agent::steer::{SteerChannel, SteerItem};
use insar_agent::{
    read_workspace_manifest, sha256_hex_of_str, write_workspace_manifest_atomic,
    CreateWorkspaceRequest, DataMountAccessMode, TaskStore, UpdateWorkspaceRequest,
    UpsertDataMountRequest, WorkspaceDataMount, WorkspaceRecord, WorkspaceSpatialContext,
    DEFAULT_BASEMAP_ID, DEFAULT_SCRATCH_MOUNT_ALIAS, DEFAULT_WORKSPACE_TARGET_ID,
    WORKSPACE_MANIFEST_REL_PATH,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use crate::agent::{agent_error, AgentHostState};
use crate::application::ApplicationServiceState;
use crate::commands::validate_application_window;
use crate::error::ShellError;
use insar_application_service::{ApplicationSetWorkingAoiRequest, ApplicationWorkingAoi};

const ACTIVE_WORKSPACE_FILE: &str = "active_workspace_id";
const MAX_DIR_PATH_LEN: usize = 4096;
const MAX_ALIAS_LEN: usize = 64;
const MAX_NOTE_LEN: usize = 2048;
static ID_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSummaryView {
    pub workspace: WorkspaceRecord,
    pub mount_count: usize,
    pub ro_mount_count: usize,
    pub has_spatial_context: bool,
    pub manifest_in_sync: bool,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDataMountView {
    pub mount: WorkspaceDataMount,
    pub resolved_local_path: Option<String>,
    pub exists_on_disk: bool,
    /// `"W"` (`scratch_root`) or `"R"` (`read_only_mount`).
    pub zone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PythonEnvView {
    pub kind: String,
    pub name: String,
    pub python_version: String,
    pub package_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDetailView {
    pub workspace: WorkspaceRecord,
    pub mounts: Vec<WorkspaceDataMountView>,
    pub spatial_context: Option<WorkspaceSpatialContext>,
    pub detected_python_envs: Vec<PythonEnvView>,
    #[serde(default)]
    pub conda_env: Option<String>,
    pub manifest_path: Option<String>,
    pub manifest_synced: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorkspaceMountInput {
    pub alias: String,
    pub uri_or_path: String,
    #[serde(default)]
    pub access_mode: Option<String>,
    #[serde(default)]
    pub media_hint: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorkspaceSpatialUpdatePayload {
    #[serde(default)]
    pub aoi_name: String,
    #[serde(default)]
    pub bbox_wgs84: Option<[f64; 4]>,
    #[serde(default)]
    pub aoi_geometry_json: Option<String>,
    #[serde(default)]
    pub preferred_crs: Option<String>,
    #[serde(default)]
    pub time_range: Option<(String, String)>,
    #[serde(default)]
    pub active_basemap: Option<String>,
    #[serde(default)]
    pub viewport_json: Option<String>,
    #[serde(default)]
    pub clear_aoi: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorkspaceCreatePayload {
    pub name: String,
    pub root_dir: String,
    #[serde(default)]
    pub scratch_root: Option<String>,
    #[serde(default)]
    pub default_target_id: Option<String>,
    #[serde(default)]
    pub initial_spatial: Option<WorkspaceSpatialUpdatePayload>,
    #[serde(default)]
    pub initial_conda_env: Option<String>,
    #[serde(default)]
    pub initial_mounts: Vec<WorkspaceMountInput>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorkspaceUpdatePayload {
    pub workspace_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub default_target_id: Option<String>,
    #[serde(default)]
    pub conda_env: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorkspaceMountUpsertPayload {
    pub workspace_id: String,
    pub alias: String,
    pub uri_or_path: String,
    #[serde(default)]
    pub access_mode: Option<String>,
    #[serde(default)]
    pub media_hint: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

fn ws_err(code: &'static str, detail: impl Into<String>) -> ShellError {
    let mut err = ShellError::with_code(code, "workspace.error");
    err.context = Some(detail.into());
    err
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn new_id(prefix: &str) -> String {
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = Utc::now().timestamp_millis();
    format!("{prefix}-{ts:x}-{seq:x}")
}

fn derive_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        format!("ws-{}", &sha256_hex_of_str(name)[..8])
    } else if trimmed.len() > 80 {
        trimmed[..80].trim_end_matches('-').to_owned()
    } else {
        trimmed
    }
}

fn is_unc_path(raw: &str) -> bool {
    raw.starts_with(r"\\") || raw.starts_with("//")
}

/// Strips a Windows extended-length verbatim disk prefix (`\\?\C:\foo` -> `C:\foo`)
/// while rejecting `\\?\UNC\...`, standard UNC (`\\server\share`), Win32 device
/// namespace (`\\.\...`), and NT Object Manager (`\??\...`) paths.
pub fn strip_windows_verbatim_disk_prefix(raw: &str) -> Result<String, ShellError> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 8
        && (bytes[..8].eq_ignore_ascii_case(br"\\?\unc\")
            || bytes[..8].eq_ignore_ascii_case(b"//?/unc/"))
    {
        return Err(ws_err(
            "WORKSPACE_UNC_PATH_REJECTED",
            "UNC verbatim network paths are not allowed",
        ));
    }
    if trimmed.starts_with(r"\\.\") || trimmed.starts_with("//./") || trimmed.starts_with(r"\??\") {
        return Err(ws_err(
            "WORKSPACE_INVALID_PATH",
            "Win32 device namespace paths are not allowed",
        ));
    }
    if let Some(rest) = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix("//?/"))
    {
        let rbytes = rest.as_bytes();
        if rbytes.len() >= 3
            && rbytes[0].is_ascii_alphabetic()
            && rbytes[1] == b':'
            && (rbytes[2] == b'\\' || rbytes[2] == b'/')
        {
            return Ok(rest.to_owned());
        }
        return Err(ws_err(
            "WORKSPACE_INVALID_PATH",
            "unsupported Windows verbatim path prefix",
        ));
    }
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return Err(ws_err(
            "WORKSPACE_UNC_PATH_REJECTED",
            "UNC network paths are not allowed",
        ));
    }
    Ok(trimmed.to_owned())
}

fn is_windows_system_dir_str(raw: &str) -> bool {
    let stripped =
        strip_windows_verbatim_disk_prefix(raw).unwrap_or_else(|_| raw.trim().to_owned());
    let normalized = stripped.replace('/', "\\").to_ascii_lowercase();
    let trimmed = normalized.trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        // Drive root (e.g. C:\)
        return true;
    }
    let mut blocked: Vec<String> = vec![
        r"c:\windows".to_owned(),
        r"c:\program files".to_owned(),
        r"c:\program files (x86)".to_owned(),
        r"c:\programdata".to_owned(),
        r"c:\system volume information".to_owned(),
        r"c:\$recycle.bin".to_owned(),
    ];
    for var in [
        "SystemRoot",
        "windir",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
    ] {
        if let Ok(val) = std::env::var(var) {
            let norm = val
                .trim()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase();
            if !norm.is_empty() {
                blocked.push(norm);
            }
        }
    }
    blocked
        .iter()
        .any(|prefix| trimmed == *prefix || trimmed.starts_with(&format!("{prefix}\\")))
}

fn is_windows_drive_path_str(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn normalize_path_key_for_comparison(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped =
        strip_windows_verbatim_disk_prefix(&raw).unwrap_or_else(|_| raw.trim().to_owned());
    let mut normalized = stripped.replace('\\', "/");
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    if cfg!(windows) || is_windows_drive_path_str(&normalized) {
        normalized.make_ascii_lowercase();
    }
    normalized
}

fn path_key_is_same_or_descendant(candidate_key: &str, ancestor_key: &str) -> bool {
    if ancestor_key.is_empty() {
        return false;
    }
    if ancestor_key == "/" {
        return candidate_key.starts_with('/');
    }
    candidate_key == ancestor_key
        || candidate_key
            .strip_prefix(ancestor_key)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn path_is_same_or_descendant_of(candidate: &Path, ancestor: &Path) -> bool {
    let mut candidate_keys = vec![normalize_path_key_for_comparison(candidate)];
    if let Ok(canon) = fs::canonicalize(candidate) {
        let key = normalize_path_key_for_comparison(&canon);
        if !candidate_keys.contains(&key) {
            candidate_keys.push(key);
        }
    }
    let mut ancestor_keys = vec![normalize_path_key_for_comparison(ancestor)];
    if let Ok(canon) = fs::canonicalize(ancestor) {
        let key = normalize_path_key_for_comparison(&canon);
        if !ancestor_keys.contains(&key) {
            ancestor_keys.push(key);
        }
    }
    candidate_keys.iter().any(|cand| {
        ancestor_keys
            .iter()
            .any(|anc| path_key_is_same_or_descendant(cand, anc))
    })
}

fn paths_equal_normalized(a: &Path, b: &Path) -> bool {
    let a_key = normalize_path_key_for_comparison(a);
    let b_key = normalize_path_key_for_comparison(b);
    if a_key == b_key {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ac), Ok(bc)) => {
            normalize_path_key_for_comparison(&ac) == normalize_path_key_for_comparison(&bc)
        }
        _ => false,
    }
}

fn is_sensitive_credential_or_vault_dir(path: &Path, data_root: Option<&Path>) -> bool {
    if let Some(root) = data_root {
        if path_is_same_or_descendant_of(path, root) {
            return true;
        }
    }
    let raw_lower = strip_windows_verbatim_disk_prefix(&path.to_string_lossy())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
        .replace('\\', "/")
        .to_ascii_lowercase();
    let trimmed = raw_lower.trim_end_matches('/');

    // Cross-platform credential store suffixes under user profiles.
    const CRED_SEGMENTS: &[&str] = &[
        "/.ssh",
        "/.aws",
        "/.gnupg",
        "/.kube",
        "/.config/gcloud",
        "/library/keychains",
        "/appdata/roaming",
        "/appdata/local/microsoft/credentials",
        "/appdata/local/google/cloud sdk",
    ];
    if CRED_SEGMENTS
        .iter()
        .any(|seg| trimmed.ends_with(seg) || trimmed.contains(&format!("{seg}/")))
    {
        return true;
    }
    if let Ok(val) = std::env::var("APPDATA") {
        let norm = val
            .trim()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        if !norm.is_empty() && (trimmed == norm || trimmed.starts_with(&format!("{norm}/"))) {
            return true;
        }
    }
    false
}

fn is_unix_system_dir(path: &Path) -> bool {
    if path == Path::new("/") {
        return true;
    }
    const BLOCKED_UNIX: &[&str] = &[
        "/etc",
        "/private/etc",
        "/system",
        "/library",
        "/usr",
        "/bin",
        "/sbin",
        "/var",
        "/private/var",
        "/dev",
        "/proc",
        "/sys",
        "/boot",
        "/root",
    ];
    let lower = path.to_string_lossy().to_ascii_lowercase();
    let trimmed = lower.trim_end_matches('/');
    BLOCKED_UNIX
        .iter()
        .any(|prefix| trimmed == *prefix || trimmed.starts_with(&format!("{prefix}/")))
}

fn is_absolute_cross_platform(raw: &str) -> bool {
    if raw.starts_with('/') {
        return true;
    }
    let bytes = raw.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// Strictly validates a user-supplied workspace or mount directory path without
/// creating directories or mutating state on disk.
pub fn validate_canonical_directory_path(raw: &str, field: &str) -> Result<PathBuf, ShellError> {
    validate_canonical_directory_path_with_root(raw, field, None)
}

/// Variant of [`validate_canonical_directory_path`] that also blocks EOStage's
/// own `data_root` vault directory.
pub fn validate_canonical_directory_path_with_root(
    raw: &str,
    field: &str,
    data_root: Option<&Path>,
) -> Result<PathBuf, ShellError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DIR_PATH_LEN {
        return Err(ws_err(
            "WORKSPACE_INVALID_PATH",
            format!("{field} is empty or too long"),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ws_err(
            "WORKSPACE_INVALID_PATH",
            format!("{field} contains control characters"),
        ));
    }
    let cleaned = strip_windows_verbatim_disk_prefix(trimmed)?;
    if is_unc_path(&cleaned) {
        return Err(ws_err(
            "WORKSPACE_UNC_PATH_REJECTED",
            format!("{field} must not be a UNC network path"),
        ));
    }
    if is_windows_system_dir_str(&cleaned) {
        return Err(ws_err(
            "WORKSPACE_SYSTEM_DIR_REJECTED",
            format!("{field} points to a protected system directory"),
        ));
    }
    let path = Path::new(&cleaned);
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(ws_err(
                "WORKSPACE_TRAVERSAL_REJECTED",
                format!("{field} must not contain '..' traversal segments"),
            ));
        }
    }
    if !path.is_absolute() && !is_absolute_cross_platform(&cleaned) {
        return Err(ws_err(
            "WORKSPACE_INVALID_PATH",
            format!("{field} must be an absolute directory path"),
        ));
    }
    if is_sensitive_credential_or_vault_dir(path, data_root) {
        return Err(ws_err(
            "WORKSPACE_SENSITIVE_DIR_REJECTED",
            format!("{field} must not point to a credential store or EOStage data vault"),
        ));
    }
    // Check symlink status on the literal path BEFORE canonicalizing.
    let meta = fs::symlink_metadata(path).map_err(|err| {
        ws_err(
            "WORKSPACE_PATH_UNAVAILABLE",
            format!("{field} does not exist or is unreadable: {err}"),
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(ws_err(
            "WORKSPACE_SYMLINK_REJECTED",
            format!("{field} must not be a symlink"),
        ));
    }
    if !meta.is_dir() {
        return Err(ws_err(
            "WORKSPACE_NOT_A_DIRECTORY",
            format!("{field} must refer to an existing directory"),
        ));
    }
    let raw_canonical = fs::canonicalize(path).map_err(|err| {
        ws_err(
            "WORKSPACE_PATH_UNAVAILABLE",
            format!("failed to canonicalize {field}: {err}"),
        )
    })?;
    let canonical_str = strip_windows_verbatim_disk_prefix(&raw_canonical.to_string_lossy())?;
    let canonical = PathBuf::from(&canonical_str);
    if is_unix_system_dir(&canonical) || is_windows_system_dir_str(&canonical_str) {
        return Err(ws_err(
            "WORKSPACE_SYSTEM_DIR_REJECTED",
            format!("{field} resolves to a protected system directory"),
        ));
    }
    if is_sensitive_credential_or_vault_dir(&canonical, data_root) {
        return Err(ws_err(
            "WORKSPACE_SENSITIVE_DIR_REJECTED",
            format!("{field} resolves to a credential store or EOStage data vault"),
        ));
    }
    Ok(canonical)
}

fn validate_and_create_scaffold_dirs(root_canon: &Path) -> Result<PathBuf, ShellError> {
    const SUBDIRS: &[&str] = &["scripts", "scratch", "scratch/outputs", ".eostage"];
    // Pass 1: fail closed BEFORE creating anything if any pre-existing segment is a symlink or file.
    for sub in SUBDIRS {
        let mut cursor = root_canon.to_path_buf();
        for seg in sub.split('/') {
            cursor.push(seg);
            if let Ok(meta) = fs::symlink_metadata(&cursor) {
                if meta.file_type().is_symlink() {
                    return Err(ws_err(
                        "WORKSPACE_SYMLINK_REJECTED",
                        format!("scaffold path '{sub}' contains a symlink"),
                    ));
                }
                if !meta.is_dir() {
                    return Err(ws_err(
                        "WORKSPACE_NOT_A_DIRECTORY",
                        format!("scaffold path '{sub}' exists and is not a directory"),
                    ));
                }
            }
        }
    }
    // Pass 2: create directories and verify canonical containment inside `root_canon`.
    for sub in SUBDIRS {
        let target = root_canon.join(sub);
        fs::create_dir_all(&target).map_err(|err| {
            ws_err(
                "WORKSPACE_IO_ERROR",
                format!("failed to scaffold {sub}: {err}"),
            )
        })?;
        let raw_canon = fs::canonicalize(&target).map_err(|err| {
            ws_err(
                "WORKSPACE_IO_ERROR",
                format!("failed to canonicalize scaffold dir {sub}: {err}"),
            )
        })?;
        let canon = PathBuf::from(strip_windows_verbatim_disk_prefix(
            &raw_canon.to_string_lossy(),
        )?);
        if !path_is_same_or_descendant_of(&canon, root_canon) {
            return Err(ws_err(
                "WORKSPACE_SYMLINK_REJECTED",
                format!("scaffold path '{sub}' escapes workspace root"),
            ));
        }
    }
    let raw_scratch = fs::canonicalize(root_canon.join("scratch")).map_err(|err| {
        ws_err(
            "WORKSPACE_IO_ERROR",
            format!("failed to canonicalize scratch dir: {err}"),
        )
    })?;
    Ok(PathBuf::from(strip_windows_verbatim_disk_prefix(
        &raw_scratch.to_string_lossy(),
    )?))
}

pub fn validate_mount_alias_input(
    alias: &str,
    mode: DataMountAccessMode,
) -> Result<String, ShellError> {
    let trimmed = alias.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ALIAS_LEN {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_ALIAS",
            "mount alias must be 1..=64 ASCII characters",
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_ALIAS",
            "mount alias must match ^[A-Za-z0-9_-]{1,64}$",
        ));
    }
    if mode == DataMountAccessMode::ReadOnlyMount
        && trimmed.eq_ignore_ascii_case(DEFAULT_SCRATCH_MOUNT_ALIAS)
    {
        return Err(ws_err(
            "WORKSPACE_RESERVED_MOUNT_ALIAS",
            "alias 'scratch' is reserved for the writable Zone W root",
        ));
    }
    Ok(trimmed.to_owned())
}

fn path_to_file_uri(path: &Path) -> String {
    let raw_str = path.to_string_lossy();
    let stripped =
        strip_windows_verbatim_disk_prefix(&raw_str).unwrap_or_else(|_| raw_str.into_owned());
    let raw = stripped.replace('\\', "/");
    let encoded: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | '~' | ':') {
                c.to_string()
            } else {
                let mut buf = [0u8; 4];
                c.encode_utf8(&mut buf)
                    .bytes()
                    .map(|b| format!("%{b:02X}"))
                    .collect()
            }
        })
        .collect();
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

/// Normalizes a local directory path or remote URI into a validated DataURI string.
pub fn normalize_and_validate_mount_uri(
    uri_or_path: &str,
    require_existing_local: bool,
) -> Result<String, ShellError> {
    normalize_and_validate_mount_uri_with_root(uri_or_path, require_existing_local, None)
}

/// Variant of [`normalize_and_validate_mount_uri`] that also blocks EOStage's
/// own `data_root` vault directory.
pub fn normalize_and_validate_mount_uri_with_root(
    uri_or_path: &str,
    require_existing_local: bool,
    data_root: Option<&Path>,
) -> Result<String, ShellError> {
    let trimmed = uri_or_path.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DIR_PATH_LEN {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_URI",
            "mount uri_or_path is empty or too long",
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_URI",
            "mount uri_or_path contains control characters",
        ));
    }
    let has_scheme = trimmed.contains("://");
    let normalized = if has_scheme {
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("file://") {
            let parsed = DataURI::parse(trimmed).map_err(|err| {
                ws_err(
                    "WORKSPACE_INVALID_MOUNT_URI",
                    format!("invalid file URI: {err}"),
                )
            })?;
            let DataURI::File { path } = parsed else {
                return Err(ws_err("WORKSPACE_INVALID_MOUNT_URI", "expected file URI"));
            };
            let path_str = strip_windows_verbatim_disk_prefix(&path.to_string_lossy())?;
            let clean_path = PathBuf::from(&path_str);
            if is_unc_path(&path_str) {
                return Err(ws_err(
                    "WORKSPACE_UNC_PATH_REJECTED",
                    "mount URI must not point to a UNC path",
                ));
            }
            if is_unix_system_dir(&clean_path) || is_windows_system_dir_str(&path_str) {
                return Err(ws_err(
                    "WORKSPACE_SYSTEM_DIR_REJECTED",
                    "mount URI points to a protected system directory",
                ));
            }
            if is_sensitive_credential_or_vault_dir(&clean_path, data_root) {
                return Err(ws_err(
                    "WORKSPACE_SENSITIVE_DIR_REJECTED",
                    "mount URI points to a credential store or EOStage data vault",
                ));
            }
            if require_existing_local || fs::symlink_metadata(&clean_path).is_ok() {
                let canon = validate_canonical_directory_path_with_root(
                    &path_str,
                    "mount path",
                    data_root,
                )?;
                path_to_file_uri(&canon)
            } else {
                // Offline/unplugged local mount path (e.g. disconnected external drive):
                // check the deepest existing ancestor's canonical path against sensitive
                // credential/vault directories so a symlinked ancestor cannot smuggle a
                // vault path while allowing unplugged drives to open for cleanup.
                let mut probe = clean_path.parent();
                while let Some(anc) = probe {
                    if let Ok(canon_anc) = fs::canonicalize(anc) {
                        let canon_str =
                            strip_windows_verbatim_disk_prefix(&canon_anc.to_string_lossy())?;
                        let canon_path = PathBuf::from(&canon_str);
                        if canon_path != Path::new("/")
                            && (is_unix_system_dir(&canon_path)
                                || is_windows_system_dir_str(&canon_str))
                        {
                            return Err(ws_err(
                                "WORKSPACE_SYSTEM_DIR_REJECTED",
                                "mount URI ancestor resolves to a protected system directory",
                            ));
                        }
                        if is_sensitive_credential_or_vault_dir(&canon_path, data_root) {
                            return Err(ws_err(
                                "WORKSPACE_SENSITIVE_DIR_REJECTED",
                                "mount URI ancestor resolves to a credential store or EOStage data vault",
                            ));
                        }
                        break;
                    }
                    probe = anc.parent();
                }
                path_to_file_uri(&clean_path)
            }
        } else {
            let _ = DataURI::parse(trimmed).map_err(|err| {
                ws_err(
                    "WORKSPACE_INVALID_MOUNT_URI",
                    format!("invalid DataURI: {err}"),
                )
            })?;
            trimmed.to_owned()
        }
    } else {
        let canon = validate_canonical_directory_path_with_root(trimmed, "mount path", data_root)?;
        path_to_file_uri(&canon)
    };
    // Final strict DataURI parse confirmation.
    let _ = DataURI::parse(&normalized).map_err(|err| {
        ws_err(
            "WORKSPACE_INVALID_MOUNT_URI",
            format!("invalid normalized URI: {err}"),
        )
    })?;
    Ok(normalized)
}

fn enrich_mount_view(mount: WorkspaceDataMount) -> WorkspaceDataMountView {
    let zone = if mount.access_mode == DataMountAccessMode::ScratchRoot {
        "W".to_owned()
    } else {
        "R".to_owned()
    };
    let resolved_local_path = match DataURI::parse(&mount.uri) {
        Ok(DataURI::File { path }) => Some(path),
        _ => None,
    };
    let exists_on_disk = resolved_local_path.as_ref().is_some_and(|p| p.exists());
    WorkspaceDataMountView {
        mount,
        resolved_local_path: resolved_local_path.map(|p| p.to_string_lossy().into_owned()),
        exists_on_disk,
        zone,
    }
}

pub(crate) fn read_active_workspace_id(data_root: Option<&Path>, store: &TaskStore) -> String {
    if let Some(root) = data_root {
        let path = root.join(ACTIVE_WORKSPACE_FILE);
        if let Ok(raw) = fs::read_to_string(path) {
            let candidate = raw.trim();
            if !candidate.is_empty()
                && store
                    .get_workspace(candidate)
                    .ok()
                    .flatten()
                    .is_some_and(|w| !w.archived)
            {
                return candidate.to_owned();
            }
        }
    }
    store
        .get_default_workspace()
        .map(|w| w.workspace_id)
        .unwrap_or_else(|_| insar_agent::DEFAULT_WORKSPACE_ID.to_owned())
}

pub(crate) fn resolve_active_workspace_id_for_aoi(
    store: &TaskStore,
    data_root: Option<&Path>,
    preferred_ws_id: Option<&str>,
) -> Option<String> {
    if let Some(pref) = preferred_ws_id.map(str::trim).filter(|s| !s.is_empty()) {
        if store
            .get_workspace(pref)
            .ok()
            .flatten()
            .is_some_and(|w| !w.archived)
        {
            return Some(pref.to_owned());
        }
    }
    let persisted = read_active_workspace_id(data_root, store);
    if store
        .get_workspace(&persisted)
        .ok()
        .flatten()
        .is_some_and(|w| !w.archived)
    {
        return Some(persisted);
    }
    None
}

fn parse_spatial_aoi_bbox(raw: &str) -> Option<[f64; 4]> {
    let val: Value = serde_json::from_str(raw.trim()).ok()?;
    let coords = if let Some(arr) = val.as_array() {
        if arr.len() != 4 {
            return None;
        }
        [
            arr[0].as_f64()?,
            arr[1].as_f64()?,
            arr[2].as_f64()?,
            arr[3].as_f64()?,
        ]
    } else {
        let obj = val.as_object()?;
        [
            obj.get("west")?.as_f64()?,
            obj.get("south")?.as_f64()?,
            obj.get("east")?.as_f64()?,
            obj.get("north")?.as_f64()?,
        ]
    };
    if !coords.iter().all(|v| v.is_finite()) {
        return None;
    }
    let [west, south, east, north] = coords;
    if !(-180.0..=180.0).contains(&west)
        || !(-180.0..=180.0).contains(&east)
        || !(-90.0..=90.0).contains(&south)
        || !(-90.0..=90.0).contains(&north)
        || south > north
        || (west == east && south == north)
    {
        return None;
    }
    Some(coords)
}

fn bbox_to_polygon_geojson(bbox: [f64; 4]) -> serde_json::Map<String, Value> {
    let [west, south, east, north] = bbox;
    let mut map = serde_json::Map::new();
    map.insert("type".to_owned(), Value::String("Polygon".to_owned()));
    map.insert(
        "coordinates".to_owned(),
        json!([[
            [west, south],
            [east, south],
            [east, north],
            [west, north],
            [west, south]
        ]]),
    );
    map
}

fn collect_coords_bounds(val: &Value, bounds: &mut Option<[f64; 4]>) {
    if let Some(arr) = val.as_array() {
        if arr.len() >= 2 {
            if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                if x.is_finite() && y.is_finite() {
                    *bounds = Some(match *bounds {
                        None => [x, y, x, y],
                        Some([w, s, e, n]) => [w.min(x), s.min(y), e.max(x), n.max(y)],
                    });
                    return;
                }
            }
        }
        for item in arr {
            collect_coords_bounds(item, bounds);
        }
    }
}

fn extract_polygonal_geometry_map(raw: &str) -> Option<serde_json::Map<String, Value>> {
    let val: Value = serde_json::from_str(raw.trim()).ok()?;
    let obj = val.as_object()?;
    let kind = obj.get("type").and_then(Value::as_str)?;
    if matches!(kind, "Polygon" | "MultiPolygon") {
        return Some(obj.clone());
    }
    if kind == "Feature" {
        let geom = obj.get("geometry").and_then(Value::as_object)?;
        let gkind = geom.get("type").and_then(Value::as_str)?;
        if matches!(gkind, "Polygon" | "MultiPolygon") {
            return Some(geom.clone());
        }
    }
    None
}

fn spatial_context_has_aoi(ctx: Option<&WorkspaceSpatialContext>) -> bool {
    let Some(c) = ctx else {
        return false;
    };
    c.aoi_bbox_json
        .as_deref()
        .and_then(parse_spatial_aoi_bbox)
        .is_some()
        || c.aoi_geometry_json
            .as_deref()
            .and_then(extract_polygonal_geometry_map)
            .is_some()
}

pub(crate) fn spatial_context_to_working_aoi_request(
    workspace_name: &str,
    ctx: &WorkspaceSpatialContext,
) -> Option<ApplicationSetWorkingAoiRequest> {
    let parsed_bbox = ctx
        .aoi_bbox_json
        .as_deref()
        .and_then(parse_spatial_aoi_bbox);
    let parsed_geom = ctx
        .aoi_geometry_json
        .as_deref()
        .and_then(extract_polygonal_geometry_map);

    let (bbox, geometry) = match (parsed_bbox, parsed_geom) {
        (Some(b), Some(g)) => (b, g),
        (Some(b), None) => (b, bbox_to_polygon_geojson(b)),
        (None, Some(g)) => {
            let mut bounds = None;
            if let Some(coords) = g.get("coordinates") {
                collect_coords_bounds(coords, &mut bounds);
            }
            let b = bounds?;
            (b, g)
        }
        (None, None) => return None,
    };

    let display_name = if !ctx.aoi_name.trim().is_empty() {
        ctx.aoi_name.trim().to_owned()
    } else if !workspace_name.trim().is_empty() {
        workspace_name.trim().to_owned()
    } else {
        "Workspace AOI".to_owned()
    };

    Some(ApplicationSetWorkingAoiRequest {
        source_kind: "workspace_spatial_context".to_owned(),
        geometry,
        bbox: vec![bbox[0], bbox[1], bbox[2], bbox[3]],
        crs: "EPSG:4326".to_owned(),
        display_name,
    })
}

/// Mirrors a Workbench `working_aoi` update into the active V2 workspace's
/// `workspace_spatial_contexts` row (canonical bbox object with
/// `west`, `south`, `east`, `north`, and `crs = "EPSG:4326"`, plus
/// `aoi_geometry_json`), preserving existing `time_range_json`,
/// `active_basemap`, `viewport_json`, and `extra_context_json` (`preferred_crs`).
pub(crate) fn mirror_working_aoi_to_workspace_core(
    store: &mut TaskStore,
    data_root: Option<&Path>,
    preferred_ws_id: Option<&str>,
    aoi: &ApplicationWorkingAoi,
) -> Result<Option<WorkspaceSpatialContext>, ShellError> {
    let Some(ws_id) = resolve_active_workspace_id_for_aoi(store, data_root, preferred_ws_id) else {
        return Ok(None);
    };
    let now = now_iso();
    let existing = store
        .get_workspace_spatial_context(&ws_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;

    let bbox_wgs84 = if aoi.bbox.len() >= 4 && aoi.bbox[..4].iter().all(|v| v.is_finite()) {
        Some([aoi.bbox[0], aoi.bbox[1], aoi.bbox[2], aoi.bbox[3]])
    } else {
        None
    };
    let aoi_geometry_json = if !aoi.geometry.is_empty() {
        Some(Value::Object(aoi.geometry.clone()).to_string())
    } else {
        None
    };
    let payload = WorkspaceSpatialUpdatePayload {
        aoi_name: aoi.display_name.trim().to_owned(),
        bbox_wgs84,
        aoi_geometry_json,
        preferred_crs: None,
        time_range: None,
        active_basemap: None,
        viewport_json: None,
        clear_aoi: false,
    };
    let ctx = build_spatial_context_from_payload(&ws_id, &payload, existing.as_ref(), &now)?;
    let saved = store
        .save_workspace_spatial_context(&ctx)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    if let Ok(Some(ws)) = store.get_workspace(&ws_id) {
        if let Some(ref root) = ws.root_dir {
            if validate_manifest_path_confinement(Path::new(root)).is_ok() {
                let _ = store.write_workspace_manifest_for_workspace(&ws_id, &now);
            }
        }
    }
    Ok(Some(saved))
}

/// Clears AOI fields (`aoi_name`, `aoi_bbox_json`, `aoi_geometry_json`) on the
/// active V2 workspace's `workspace_spatial_contexts` row while preserving
/// `time_range_json`, `active_basemap`, `viewport_json`, and `extra_context_json`.
pub(crate) fn clear_working_aoi_in_workspace_core(
    store: &mut TaskStore,
    data_root: Option<&Path>,
    preferred_ws_id: Option<&str>,
) -> Result<bool, ShellError> {
    let Some(ws_id) = resolve_active_workspace_id_for_aoi(store, data_root, preferred_ws_id) else {
        return Ok(false);
    };
    let existing = store
        .get_workspace_spatial_context(&ws_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    let Some(mut ctx) = existing else {
        return Ok(false);
    };
    if ctx.aoi_name.is_empty() && ctx.aoi_bbox_json.is_none() && ctx.aoi_geometry_json.is_none() {
        return Ok(false);
    }
    let now = now_iso();
    ctx.aoi_name = String::new();
    ctx.aoi_bbox_json = None;
    ctx.aoi_geometry_json = None;
    ctx.updated_at = now.clone();
    store
        .save_workspace_spatial_context(&ctx)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    if let Ok(Some(ws)) = store.get_workspace(&ws_id) {
        if let Some(ref root) = ws.root_dir {
            if validate_manifest_path_confinement(Path::new(root)).is_ok() {
                let _ = store.write_workspace_manifest_for_workspace(&ws_id, &now);
            }
        }
    }
    Ok(true)
}

/// Best-effort host-level mirror called from `application_set_working_aoi`
/// after `set_working_aoi` has released the shared application store lock.
pub(crate) fn mirror_working_aoi_from_app(app: &AppHandle, aoi: &ApplicationWorkingAoi) {
    if let Some(agent_state) = app.try_state::<AgentHostState>() {
        let data_root = agent_state.application().data_root();
        let preferred_ws_id = agent_state
            .host()
            .ok()
            .and_then(|h| h.active_workspace_id());
        if let Ok(Ok(Some(_))) = agent_state.application().with_store(|store| {
            mirror_working_aoi_to_workspace_core(
                store,
                data_root.as_deref(),
                preferred_ws_id.as_deref(),
                aoi,
            )
        }) {
            if let Ok(host) = agent_state.host() {
                host.bump_envelope_epoch();
            }
        }
    }
}

/// Best-effort host-level clear called from `application_clear_working_aoi`
/// after `clear_working_aoi` has released the shared application store lock.
pub(crate) fn clear_working_aoi_from_app(app: &AppHandle) {
    if let Some(agent_state) = app.try_state::<AgentHostState>() {
        let data_root = agent_state.application().data_root();
        let preferred_ws_id = agent_state
            .host()
            .ok()
            .and_then(|h| h.active_workspace_id());
        if let Ok(Ok(true)) = agent_state.application().with_store(|store| {
            clear_working_aoi_in_workspace_core(
                store,
                data_root.as_deref(),
                preferred_ws_id.as_deref(),
            )
        }) {
            if let Ok(host) = agent_state.host() {
                host.bump_envelope_epoch();
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WorkspaceAoiSyncAction {
    Set(ApplicationWorkingAoi),
    Cleared,
    Unchanged,
}

/// Synchronizes `working_aoi` when switching active V2 workspaces.
///
/// - If the target workspace has a saved spatial AOI, restores it into `working_aoi`.
/// - If switching from a different workspace into a workspace without a saved AOI
///   (and either the previous workspace had a saved AOI or the target is a non-default
///   project), clears `working_aoi` so Project A's AOI never leaks into Project B.
/// - Re-activating the same workspace or initial activation with no previous workspace
///   preserves any existing legacy standalone `working_aoi`.
pub(crate) fn sync_working_aoi_for_workspace_activation(
    set_aoi: impl FnOnce(&ApplicationSetWorkingAoiRequest) -> Result<ApplicationWorkingAoi, String>,
    clear_aoi: impl FnOnce() -> Result<(), String>,
    prev_workspace_id: Option<&str>,
    prev_workspace_had_aoi: bool,
    target_workspace: &WorkspaceRecord,
    target_spatial: Option<&WorkspaceSpatialContext>,
) -> Result<WorkspaceAoiSyncAction, ShellError> {
    if let Some(req) = target_spatial
        .and_then(|ctx| spatial_context_to_working_aoi_request(&target_workspace.name, ctx))
    {
        let saved = set_aoi(&req).map_err(|err| ws_err("WORKSPACE_AOI_SYNC_FAILED", err))?;
        return Ok(WorkspaceAoiSyncAction::Set(saved));
    }

    let switched_workspace =
        prev_workspace_id.is_some_and(|prev| prev != target_workspace.workspace_id);
    if switched_workspace && (prev_workspace_had_aoi || !target_workspace.is_default) {
        clear_aoi().map_err(|err| ws_err("WORKSPACE_AOI_SYNC_FAILED", err))?;
        return Ok(WorkspaceAoiSyncAction::Cleared);
    }

    Ok(WorkspaceAoiSyncAction::Unchanged)
}

fn write_active_workspace_id_atomic(
    data_root: &Path,
    workspace_id: &str,
) -> Result<(), ShellError> {
    fs::create_dir_all(data_root).map_err(|err| {
        ws_err(
            "WORKSPACE_IO_ERROR",
            format!("mkdir data_root failed: {err}"),
        )
    })?;
    let target = data_root.join(ACTIVE_WORKSPACE_FILE);
    let tmp = data_root.join(format!(
        ".{ACTIVE_WORKSPACE_FILE}.tmp-{}-{}",
        std::process::id(),
        ID_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)
        .map_err(|err| ws_err("WORKSPACE_IO_ERROR", format!("create tmp failed: {err}")))?;
    let write_res = (|| -> std::io::Result<()> {
        file.write_all(workspace_id.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(ws_err(
            "WORKSPACE_IO_ERROR",
            format!("write active ws failed: {err}"),
        ));
    }
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(ws_err(
            "WORKSPACE_IO_ERROR",
            format!("rename active ws failed: {err}"),
        ));
    }
    Ok(())
}

/// Verifies that `root_path`, `.eostage`, and `.eostage/workspace.toml`
/// are not symlinks and remain canonically confined inside `root_path`.
fn validate_manifest_path_confinement(root_path: &Path) -> Result<PathBuf, ShellError> {
    let root_meta = fs::symlink_metadata(root_path).map_err(|err| {
        ws_err(
            "WORKSPACE_PATH_UNAVAILABLE",
            format!("workspace root is unavailable: {err}"),
        )
    })?;
    if root_meta.file_type().is_symlink() {
        return Err(ws_err(
            "WORKSPACE_SYMLINK_REJECTED",
            "workspace root directory must not be a symlink",
        ));
    }
    if !root_meta.is_dir() {
        return Err(ws_err(
            "WORKSPACE_NOT_A_DIRECTORY",
            "workspace root path is not a directory",
        ));
    }
    let raw_root_canon = fs::canonicalize(root_path).map_err(|err| {
        ws_err(
            "WORKSPACE_PATH_UNAVAILABLE",
            format!("failed to canonicalize workspace root: {err}"),
        )
    })?;
    let root_canon = PathBuf::from(strip_windows_verbatim_disk_prefix(
        &raw_root_canon.to_string_lossy(),
    )?);

    let dot_dir = root_path.join(".eostage");
    if let Ok(meta) = fs::symlink_metadata(&dot_dir) {
        if meta.file_type().is_symlink() {
            return Err(ws_err(
                "WORKSPACE_SYMLINK_REJECTED",
                ".eostage directory must not be a symlink",
            ));
        }
        if !meta.is_dir() {
            return Err(ws_err(
                "WORKSPACE_NOT_A_DIRECTORY",
                ".eostage path exists and is not a directory",
            ));
        }
        let raw_dot_canon = fs::canonicalize(&dot_dir).map_err(|err| {
            ws_err(
                "WORKSPACE_IO_ERROR",
                format!("failed to canonicalize .eostage directory: {err}"),
            )
        })?;
        let dot_canon = PathBuf::from(strip_windows_verbatim_disk_prefix(
            &raw_dot_canon.to_string_lossy(),
        )?);
        if !path_is_same_or_descendant_of(&dot_canon, &root_canon) {
            return Err(ws_err(
                "WORKSPACE_SYMLINK_REJECTED",
                ".eostage directory escapes workspace root",
            ));
        }
    }

    let manifest_file = root_path.join(WORKSPACE_MANIFEST_REL_PATH);
    if let Ok(meta) = fs::symlink_metadata(&manifest_file) {
        if meta.file_type().is_symlink() {
            return Err(ws_err(
                "WORKSPACE_SYMLINK_REJECTED",
                ".eostage/workspace.toml must not be a symlink",
            ));
        }
        if !meta.is_file() {
            return Err(ws_err(
                "WORKSPACE_MANIFEST_INVALID",
                ".eostage/workspace.toml exists and is not a regular file",
            ));
        }
        let raw_manifest_canon = fs::canonicalize(&manifest_file).map_err(|err| {
            ws_err(
                "WORKSPACE_IO_ERROR",
                format!("failed to canonicalize .eostage/workspace.toml: {err}"),
            )
        })?;
        let manifest_canon = PathBuf::from(strip_windows_verbatim_disk_prefix(
            &raw_manifest_canon.to_string_lossy(),
        )?);
        if !path_is_same_or_descendant_of(&manifest_canon, &root_canon) {
            return Err(ws_err(
                "WORKSPACE_SYMLINK_REJECTED",
                ".eostage/workspace.toml escapes workspace root",
            ));
        }
    }

    Ok(root_canon)
}

fn resolve_effective_active_workspace_id(
    store: &TaskStore,
    preferred_ws_id: Option<&str>,
) -> Option<String> {
    preferred_ws_id
        .and_then(|id| store.get_workspace(id).ok().flatten())
        .filter(|w| !w.archived)
        .or_else(|| store.get_default_workspace().ok())
        .map(|w| w.workspace_id)
}

fn should_invalidate_envelope_for_workspace(
    store: &TaskStore,
    preferred_ws_id: Option<&str>,
    mutated_workspace_id: &str,
) -> bool {
    resolve_effective_active_workspace_id(store, preferred_ws_id).as_deref()
        == Some(mutated_workspace_id)
}

#[cfg(test)]
fn maybe_bump_envelope_epoch(
    store: &TaskStore,
    preferred_ws_id: Option<&str>,
    mutated_workspace_id: &str,
    bump: impl FnOnce(),
) -> bool {
    if should_invalidate_envelope_for_workspace(store, preferred_ws_id, mutated_workspace_id) {
        bump();
        true
    } else {
        false
    }
}

fn check_manifest_in_sync(ws: &WorkspaceRecord) -> bool {
    let Some(ref root_dir) = ws.root_dir else {
        return true;
    };
    let root_path = Path::new(root_dir);
    if validate_manifest_path_confinement(root_path).is_err() {
        return false;
    }
    match read_workspace_manifest(root_path) {
        Ok(Some((_, sha))) => ws.manifest_sha256.as_deref() == Some(sha.as_str()),
        Ok(None) => false,
        Err(_) => false,
    }
}

fn build_spatial_context_from_payload(
    workspace_id: &str,
    payload: &WorkspaceSpatialUpdatePayload,
    existing: Option<&WorkspaceSpatialContext>,
    updated_at: &str,
) -> Result<WorkspaceSpatialContext, ShellError> {
    let aoi_bbox_json = if payload.clear_aoi {
        None
    } else {
        match payload.bbox_wgs84 {
            Some(bbox) => {
                if !bbox.iter().all(|v| v.is_finite()) {
                    return Err(ws_err(
                        "WORKSPACE_INVALID_SPATIAL",
                        "bbox_wgs84 must be finite",
                    ));
                }
                Some(
                    json!({
                        "west": bbox[0],
                        "south": bbox[1],
                        "east": bbox[2],
                        "north": bbox[3],
                        "crs": "EPSG:4326",
                    })
                    .to_string(),
                )
            }
            None => existing.and_then(|e| e.aoi_bbox_json.clone()),
        }
    };
    let time_range_json = match payload.time_range {
        Some((ref start, ref end)) => {
            Some(json!({ "start": start.trim(), "end": end.trim() }).to_string())
        }
        None => existing.and_then(|e| e.time_range_json.clone()),
    };
    let mut extra = existing
        .and_then(|e| serde_json::from_str::<Value>(&e.extra_context_json).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if let Some(ref crs) = payload.preferred_crs {
        let trimmed = crs.trim();
        if !trimmed.is_empty() {
            extra.insert(
                "preferred_crs".to_owned(),
                Value::String(trimmed.to_owned()),
            );
        }
    }
    let active_basemap = payload
        .active_basemap
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            existing
                .map(|e| e.active_basemap.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_BASEMAP_ID.to_owned());
    let trimmed_name = payload.aoi_name.trim();
    let aoi_name = if payload.clear_aoi {
        String::new()
    } else if !trimmed_name.is_empty() {
        trimmed_name.to_owned()
    } else {
        existing.map(|e| e.aoi_name.clone()).unwrap_or_default()
    };
    let aoi_geometry_json = if payload.clear_aoi {
        None
    } else if payload.aoi_geometry_json.is_some() {
        payload.aoi_geometry_json.clone()
    } else if payload.bbox_wgs84.is_some()
        && existing.and_then(|e| e.aoi_bbox_json.as_ref()) != aoi_bbox_json.as_ref()
    {
        // When bbox_wgs84 is explicitly updated without a new geometry, clear
        // the old polygon so it cannot stay paired with a mismatched bbox.
        None
    } else {
        existing.and_then(|e| e.aoi_geometry_json.clone())
    };
    let viewport_json = payload
        .viewport_json
        .clone()
        .or_else(|| existing.and_then(|e| e.viewport_json.clone()));
    Ok(WorkspaceSpatialContext {
        workspace_id: workspace_id.to_owned(),
        aoi_name,
        aoi_bbox_json,
        aoi_geometry_json,
        time_range_json,
        active_basemap,
        viewport_json,
        extra_context_json: Value::Object(extra).to_string(),
        updated_at: updated_at.to_owned(),
    })
}

fn ensure_unique_slug(store: &TaskStore, base: &str) -> String {
    let Ok(existing) = store.list_workspaces(true) else {
        return base.to_owned();
    };
    if !existing.iter().any(|w| w.slug == base) {
        return base.to_owned();
    }
    for i in 2..=999 {
        let candidate = format!("{base}-{i}");
        if !existing.iter().any(|w| w.slug == candidate) {
            return candidate;
        }
    }
    format!("{base}-{}", &new_id("s")[2..])
}

fn list_mounts_sorted(
    store: &TaskStore,
    workspace_id: &str,
) -> Result<Vec<WorkspaceDataMountView>, ShellError> {
    let mut views: Vec<WorkspaceDataMountView> = store
        .list_workspace_mounts(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?
        .into_iter()
        .map(enrich_mount_view)
        .collect();
    // Always sort Zone W (`scratch_root`) first, then Zone R by alias.
    views.sort_by(|a, b| {
        let rank = |v: &WorkspaceDataMountView| if v.zone == "W" { 0u8 } else { 1u8 };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.mount.alias.cmp(&b.mount.alias))
    });
    Ok(views)
}

/// Validates `.eostage`, `.eostage/workspace.toml`, and every `[[mounts]]`
/// entry in the on-disk manifest BEFORE allowing `sync_workspace_manifest_from_disk`
/// to write anything into SQLite v47.
pub fn validate_and_sync_workspace_manifest_from_disk(
    store: &mut TaskStore,
    data_root: Option<&Path>,
    workspace_id: &str,
    updated_at: &str,
) -> Result<bool, ShellError> {
    let ws = store
        .get_workspace(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?
        .ok_or_else(|| {
            ws_err(
                "WORKSPACE_NOT_FOUND",
                format!("workspace '{workspace_id}' not found"),
            )
        })?;
    let Some(root_dir) = ws.root_dir.as_deref() else {
        return Ok(false);
    };
    let root_path = Path::new(root_dir);
    let _ = validate_manifest_path_confinement(root_path)?;
    if let Some((manifest, _)) = read_workspace_manifest(root_path)
        .map_err(|err| ws_err("WORKSPACE_MANIFEST_INVALID", err.to_string()))?
    {
        for m in &manifest.mounts {
            let _ = validate_mount_alias_input(&m.alias, m.access)?;
            // Pass require_existing_local = false during disk manifest sync so an
            // unplugged external Zone-R drive does not lock the user out of opening
            // the workspace to remove or rebind the missing mount. Existing paths
            // still undergo full symlink/canonical/sensitive-dir checks.
            let _ = normalize_and_validate_mount_uri_with_root(&m.uri, false, data_root)?;
        }
    }
    store
        .sync_workspace_manifest_from_disk(workspace_id, updated_at)
        .map_err(|err| ws_err("WORKSPACE_MANIFEST_INVALID", err.to_string()))
}

fn build_detail_view(
    store: &mut TaskStore,
    data_root: Option<&Path>,
    workspace_id: &str,
    run_sync: bool,
) -> Result<WorkspaceDetailView, ShellError> {
    if run_sync {
        let _ = validate_and_sync_workspace_manifest_from_disk(
            store,
            data_root,
            workspace_id,
            &now_iso(),
        )?;
    }
    let ws = store
        .get_workspace(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?
        .ok_or_else(|| {
            ws_err(
                "WORKSPACE_NOT_FOUND",
                format!("workspace '{workspace_id}' not found"),
            )
        })?;
    let mounts = list_mounts_sorted(store, workspace_id)?;
    let spatial_context = store
        .get_workspace_spatial_context(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    let manifest_synced = check_manifest_in_sync(&ws);
    let conda_env = ws
        .root_dir
        .as_deref()
        .and_then(|root_dir| {
            let root_path = Path::new(root_dir);
            validate_manifest_path_confinement(root_path).ok()?;
            read_workspace_manifest(root_path).ok().flatten()
        })
        .and_then(|(manifest, _)| manifest.compute_local)
        .and_then(|local| local.conda_env)
        .map(|env| env.trim().to_owned())
        .filter(|env| !env.is_empty());
    let manifest_path = ws.root_dir.as_deref().map(|r| {
        Path::new(r)
            .join(WORKSPACE_MANIFEST_REL_PATH)
            .to_string_lossy()
            .into_owned()
    });
    let active = read_active_workspace_id(data_root, store) == ws.workspace_id;
    let detected_python_envs = data_root
        .map(|root| {
            crate::compute_local::discover_python_environments(
                root,
                ws.root_dir.as_deref().map(Path::new),
            )
            .into_iter()
            .map(|e| PythonEnvView {
                kind: e.kind,
                name: e.name,
                python_version: e.python_version,
                package_count: e.key_packages.len(),
            })
            .collect()
        })
        .unwrap_or_default();
    Ok(WorkspaceDetailView {
        workspace: ws,
        mounts,
        spatial_context,
        detected_python_envs,
        conda_env,
        manifest_path,
        manifest_synced,
        active,
    })
}

/// Core testable implementation of `workspace_v2_create`.
pub fn create_workspace_core(
    store: &mut TaskStore,
    data_root: Option<&Path>,
    payload: WorkspaceCreatePayload,
) -> Result<WorkspaceDetailView, ShellError> {
    let name = payload.name.trim();
    if name.is_empty() || name.chars().count() > 256 || name.chars().any(char::is_control) {
        return Err(ws_err(
            "WORKSPACE_INVALID_NAME",
            "workspace name is invalid",
        ));
    }
    // Fail-closed validation with ZERO disk or DB side effects before rejection.
    let root_canon =
        validate_canonical_directory_path_with_root(&payload.root_dir, "root_dir", data_root)?;
    let custom_scratch = match payload.scratch_root.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            let scratch_canon =
                validate_canonical_directory_path_with_root(raw, "scratch_root", data_root)?;
            let expected_scratch = root_canon.join("scratch");
            if !paths_equal_normalized(&scratch_canon, &expected_scratch) {
                return Err(ws_err(
                    "WORKSPACE_CUSTOM_SCRATCH_UNSUPPORTED",
                    "custom scratch_root outside '<root_dir>/scratch' is not supported yet",
                ));
            }
            Some(scratch_canon)
        }
        _ => None,
    };
    let mut validated_mounts = Vec::with_capacity(payload.initial_mounts.len());
    for m in &payload.initial_mounts {
        let mode = match m.access_mode.as_deref() {
            Some(raw) if !raw.trim().is_empty() => DataMountAccessMode::parse(raw)
                .map_err(|err| ws_err("WORKSPACE_INVALID_MOUNT_MODE", err.to_string()))?,
            _ => DataMountAccessMode::ReadOnlyMount,
        };
        if mode == DataMountAccessMode::ScratchRoot {
            return Err(ws_err(
                "WORKSPACE_RESERVED_MOUNT_ALIAS",
                "initial mounts must be read_only_mount",
            ));
        }
        let alias = validate_mount_alias_input(&m.alias, mode)?;
        let uri = normalize_and_validate_mount_uri_with_root(&m.uri_or_path, true, data_root)?;
        let note = m.note.clone().unwrap_or_default();
        if note.len() > MAX_NOTE_LEN || note.chars().any(char::is_control) {
            return Err(ws_err(
                "WORKSPACE_INVALID_MOUNT_NOTE",
                "mount note is invalid",
            ));
        }
        validated_mounts.push((alias, uri, mode, m.media_hint.clone(), note));
    }

    // Check if an existing `.eostage/workspace.toml` already exists for non-destructive auto-import.
    // Validate `.eostage` and `workspace.toml` confinement BEFORE reading manifest.
    let _ = validate_manifest_path_confinement(&root_canon)?;
    let existing_manifest = read_workspace_manifest(&root_canon)
        .map_err(|err| ws_err("WORKSPACE_MANIFEST_INVALID", err.to_string()))?;

    // Validate every imported mount from an existing workspace.toml BEFORE scaffolding/DB writes.
    let mut validated_imported_mounts = Vec::new();
    if let Some((ref existing, _)) = existing_manifest {
        for em in &existing.mounts {
            if em.access == DataMountAccessMode::ReadOnlyMount {
                let alias = validate_mount_alias_input(&em.alias, em.access)?;
                let require_local = em.uri.to_ascii_lowercase().starts_with("file://");
                let uri =
                    normalize_and_validate_mount_uri_with_root(&em.uri, require_local, data_root)?;
                validated_imported_mounts.push((
                    alias,
                    uri,
                    em.media_hint.clone(),
                    em.note.clone().unwrap_or_default(),
                ));
            }
        }
    }

    // Scaffold standard Dual-Zone directory structure with symlink rejection.
    let default_scratch = validate_and_create_scaffold_dirs(&root_canon)?;
    let scratch_path = custom_scratch.unwrap_or(default_scratch);

    let now = now_iso();
    let workspace_id = new_id("ws");
    let slug = ensure_unique_slug(store, &derive_slug(name));
    let default_target = payload
        .default_target_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            existing_manifest
                .as_ref()
                .map(|(m, _)| m.workspace.default_target.as_str())
        })
        .unwrap_or(DEFAULT_WORKSPACE_TARGET_ID)
        .to_owned();

    store
        .create_workspace(&CreateWorkspaceRequest {
            workspace_id: workspace_id.clone(),
            name: name.to_owned(),
            slug,
            root_dir: Some(root_canon.to_string_lossy().into_owned()),
            scratch_root: scratch_path.to_string_lossy().into_owned(),
            default_target_id: Some(default_target),
            timestamp: now.clone(),
        })
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;

    // Create default Zone W scratch mount.
    store
        .upsert_workspace_mount(&UpsertDataMountRequest {
            mount_id: format!("mount-{workspace_id}-scratch"),
            workspace_id: workspace_id.clone(),
            alias: DEFAULT_SCRATCH_MOUNT_ALIAS.to_owned(),
            uri: path_to_file_uri(&scratch_path),
            access_mode: DataMountAccessMode::ScratchRoot,
            media_hint: None,
            note: "Default writable scratch root".to_owned(),
            timestamp: now.clone(),
        })
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;

    // Non-destructively import validated mounts from existing workspace.toml first (if any).
    for (alias, uri, media_hint, note) in validated_imported_mounts {
        store
            .upsert_workspace_mount(&UpsertDataMountRequest {
                mount_id: new_id("mnt"),
                workspace_id: workspace_id.clone(),
                alias,
                uri,
                access_mode: DataMountAccessMode::ReadOnlyMount,
                media_hint,
                note,
                timestamp: now.clone(),
            })
            .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    }
    if let Some((ref existing, _)) = existing_manifest {
        if payload.initial_spatial.is_none() {
            if let Some(ref sp) = existing.spatial {
                let imported = WorkspaceSpatialUpdatePayload {
                    aoi_name: sp.aoi_name.clone(),
                    bbox_wgs84: sp.bbox,
                    aoi_geometry_json: None,
                    preferred_crs: None,
                    time_range: sp
                        .time_range
                        .as_ref()
                        .map(|tr| (tr.start.clone(), tr.end.clone())),
                    active_basemap: None,
                    viewport_json: None,
                    clear_aoi: false,
                };
                if let Ok(ctx) =
                    build_spatial_context_from_payload(&workspace_id, &imported, None, &now)
                {
                    let _ = store.save_workspace_spatial_context(&ctx);
                }
            }
        }
    }

    // Apply caller-supplied Zone R mounts.
    for (alias, uri, mode, media_hint, note) in validated_mounts {
        store
            .upsert_workspace_mount(&UpsertDataMountRequest {
                mount_id: new_id("mnt"),
                workspace_id: workspace_id.clone(),
                alias,
                uri,
                access_mode: mode,
                media_hint,
                note,
                timestamp: now.clone(),
            })
            .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    }

    // Apply caller-supplied initial spatial context.
    if let Some(ref spatial_payload) = payload.initial_spatial {
        let ctx = build_spatial_context_from_payload(&workspace_id, spatial_payload, None, &now)?;
        store
            .save_workspace_spatial_context(&ctx)
            .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    }

    // Atomically write `.eostage/workspace.toml` preserving user customizations
    // and persisting `initial_conda_env` without clobbering it afterwards.
    let mut manifest = store
        .export_workspace_manifest(&workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    if let Some((existing, _)) = existing_manifest {
        manifest.paths = existing.paths;
        manifest.compute_local = existing.compute_local;
        manifest.workspace.id = existing.workspace.id;
        if let (Some(ref mut next_sp), Some(existing_sp)) =
            (&mut manifest.spatial, existing.spatial)
        {
            if next_sp.aoi_geojson_rel.is_none() {
                next_sp.aoi_geojson_rel = existing_sp.aoi_geojson_rel;
            }
        }
    }
    if let Some(ref conda_env) = payload.initial_conda_env {
        let trimmed = conda_env.trim();
        if !trimmed.is_empty() {
            let local = manifest.compute_local.get_or_insert_with(Default::default);
            local.conda_env = Some(trimmed.to_owned());
        }
    }
    let _ = validate_manifest_path_confinement(&root_canon)?;
    let sha = write_workspace_manifest_atomic(&root_canon, &manifest)
        .map_err(|err| ws_err("WORKSPACE_MANIFEST_WRITE_FAILED", err.to_string()))?;
    store
        .update_workspace(&UpdateWorkspaceRequest {
            workspace_id: workspace_id.clone(),
            name: None,
            slug: None,
            root_dir: None,
            scratch_root: None,
            default_target_id: None,
            manifest_sha256: Some(Some(sha)),
            updated_at: now,
        })
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;

    build_detail_view(store, data_root, &workspace_id, false)
}

/// Core testable implementation of `workspace_v2_mount_upsert`.
pub fn upsert_mount_core(
    store: &mut TaskStore,
    payload: WorkspaceMountUpsertPayload,
) -> Result<WorkspaceDataMountView, ShellError> {
    upsert_mount_core_with_root(store, None, payload)
}

/// Variant of [`upsert_mount_core`] that also blocks EOStage's own `data_root`.
pub fn upsert_mount_core_with_root(
    store: &mut TaskStore,
    data_root: Option<&Path>,
    payload: WorkspaceMountUpsertPayload,
) -> Result<WorkspaceDataMountView, ShellError> {
    let mode = match payload.access_mode.as_deref() {
        Some(raw) if !raw.trim().is_empty() => DataMountAccessMode::parse(raw)
            .map_err(|err| ws_err("WORKSPACE_INVALID_MOUNT_MODE", err.to_string()))?,
        _ => DataMountAccessMode::ReadOnlyMount,
    };
    if mode == DataMountAccessMode::ScratchRoot {
        return Err(ws_err(
            "WORKSPACE_RESERVED_MOUNT_ALIAS",
            "cannot overwrite Zone W scratch_root mount via mount_upsert",
        ));
    }
    let alias = validate_mount_alias_input(&payload.alias, mode)?;
    if alias.eq_ignore_ascii_case(DEFAULT_SCRATCH_MOUNT_ALIAS) {
        return Err(ws_err(
            "WORKSPACE_RESERVED_MOUNT_ALIAS",
            "alias 'scratch' is reserved for the writable Zone W root",
        ));
    }
    let uri = normalize_and_validate_mount_uri_with_root(&payload.uri_or_path, true, data_root)?;
    let note = payload.note.unwrap_or_default();
    if note.len() > MAX_NOTE_LEN || note.chars().any(char::is_control) {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_NOTE",
            "mount note is invalid",
        ));
    }
    let root_dir = store
        .get_workspace(&payload.workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?
        .and_then(|w| w.root_dir);
    if let Some(ref root) = root_dir {
        let _ = validate_manifest_path_confinement(Path::new(root))?;
    }
    let now = now_iso();
    let mount = store
        .upsert_workspace_mount(&UpsertDataMountRequest {
            mount_id: new_id("mnt"),
            workspace_id: payload.workspace_id.clone(),
            alias,
            uri,
            access_mode: mode,
            media_hint: payload.media_hint,
            note,
            timestamp: now.clone(),
        })
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;

    if let Some(ref root) = root_dir {
        let _ = validate_manifest_path_confinement(Path::new(root))?;
        let _ = store.write_workspace_manifest_for_workspace(&payload.workspace_id, &now);
    }
    Ok(enrich_mount_view(mount))
}

/// Core testable implementation of `workspace_v2_mount_remove`.
/// Never deletes files on disk and refuses to remove the Zone W `scratch_root` mount.
pub fn remove_mount_core(
    store: &mut TaskStore,
    workspace_id: &str,
    alias_or_mount_id: &str,
) -> Result<bool, ShellError> {
    let target = alias_or_mount_id.trim();
    if target.is_empty() {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_ALIAS",
            "alias_or_mount_id must not be empty",
        ));
    }
    let mounts = store
        .list_workspace_mounts(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    if let Some(found) = mounts
        .iter()
        .find(|m| m.alias == target || m.mount_id == target)
    {
        if found.access_mode == DataMountAccessMode::ScratchRoot {
            return Err(ws_err(
                "WORKSPACE_CANNOT_REMOVE_SCRATCH",
                "cannot remove the active Zone W scratch_root mount",
            ));
        }
    }
    let root_dir = store
        .get_workspace(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?
        .and_then(|w| w.root_dir);
    if let Some(ref root) = root_dir {
        let _ = validate_manifest_path_confinement(Path::new(root))?;
    }
    let removed = store
        .remove_workspace_mount(workspace_id, target)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    if removed {
        if let Some(ref root) = root_dir {
            let _ = validate_manifest_path_confinement(Path::new(root))?;
            let _ = store.write_workspace_manifest_for_workspace(workspace_id, &now_iso());
        }
    }
    Ok(removed)
}

/// Core testable implementation of `workspace_v2_update`.
pub fn update_workspace_core(
    store: &mut TaskStore,
    data_root: Option<&Path>,
    payload: WorkspaceUpdatePayload,
) -> Result<WorkspaceDetailView, ShellError> {
    let existing_ws = store
        .get_workspace(&payload.workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?
        .ok_or_else(|| {
            ws_err(
                "WORKSPACE_NOT_FOUND",
                format!("workspace '{}' not found", payload.workspace_id),
            )
        })?;
    if let Some(root_dir) = existing_ws.root_dir.as_deref() {
        let _ = validate_manifest_path_confinement(Path::new(root_dir))?;
    }
    let now = now_iso();
    let conda_env_update = payload.conda_env;
    let updated_ws = store
        .update_workspace(&UpdateWorkspaceRequest {
            workspace_id: payload.workspace_id.clone(),
            name: payload.name,
            slug: None,
            root_dir: None,
            scratch_root: None,
            default_target_id: payload.default_target_id,
            manifest_sha256: None,
            updated_at: now.clone(),
        })
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    if let Some(root_dir) = updated_ws.root_dir.as_deref() {
        let root_path = Path::new(root_dir);
        let _ = validate_manifest_path_confinement(root_path)?;
        let mut manifest = store
            .export_workspace_manifest(&payload.workspace_id)
            .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
        if let Ok(Some((existing, _))) = read_workspace_manifest(root_path) {
            manifest.paths = existing.paths;
            manifest.compute_local = existing.compute_local;
            manifest.workspace.id = existing.workspace.id;
            if let (Some(ref mut next_sp), Some(existing_sp)) =
                (&mut manifest.spatial, existing.spatial)
            {
                if next_sp.aoi_geojson_rel.is_none() {
                    next_sp.aoi_geojson_rel = existing_sp.aoi_geojson_rel;
                }
            }
        }
        if let Some(ref env_name) = conda_env_update {
            let trimmed = env_name.trim();
            let local = manifest.compute_local.get_or_insert_with(Default::default);
            local.conda_env = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            };
        }
        let _ = validate_manifest_path_confinement(root_path)?;
        let sha = write_workspace_manifest_atomic(root_path, &manifest)
            .map_err(|err| ws_err("WORKSPACE_MANIFEST_WRITE_FAILED", err.to_string()))?;
        store
            .update_workspace(&UpdateWorkspaceRequest {
                workspace_id: payload.workspace_id.clone(),
                name: None,
                slug: None,
                root_dir: None,
                scratch_root: None,
                default_target_id: None,
                manifest_sha256: Some(Some(sha)),
                updated_at: now,
            })
            .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    }
    build_detail_view(store, data_root, &payload.workspace_id, false)
}

/// Core testable implementation of `workspace_v2_spatial_save`.
pub fn save_spatial_context_core(
    store: &mut TaskStore,
    workspace_id: &str,
    spatial: &WorkspaceSpatialUpdatePayload,
) -> Result<WorkspaceSpatialContext, ShellError> {
    let now = now_iso();
    let existing = store
        .get_workspace_spatial_context(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    let ctx = build_spatial_context_from_payload(workspace_id, spatial, existing.as_ref(), &now)?;
    let root_dir = store
        .get_workspace(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?
        .and_then(|w| w.root_dir);
    if let Some(ref root) = root_dir {
        let _ = validate_manifest_path_confinement(Path::new(root))?;
    }
    let saved = store
        .save_workspace_spatial_context(&ctx)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    if let Some(ref root) = root_dir {
        let _ = validate_manifest_path_confinement(Path::new(root))?;
        let _ = store.write_workspace_manifest_for_workspace(workspace_id, &now);
    }
    Ok(saved)
}

#[tauri::command]
pub async fn workspace_v2_list(
    window: WebviewWindow,
    include_archived: Option<bool>,
) -> Result<Vec<WorkspaceSummaryView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        let include = include_archived.unwrap_or(false);
        let out = state
            .application()
            .with_store(|store| {
                let active_id = read_active_workspace_id(data_root.as_deref(), store);
                let records = store
                    .list_workspaces(include)
                    .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
                let mut out = Vec::with_capacity(records.len());
                for ws in records {
                    let mounts = store
                        .list_workspace_mounts(&ws.workspace_id)
                        .unwrap_or_default();
                    let ro_mount_count = mounts
                        .iter()
                        .filter(|m| m.access_mode == DataMountAccessMode::ReadOnlyMount)
                        .count();
                    let has_spatial_context = store
                        .get_workspace_spatial_context(&ws.workspace_id)
                        .ok()
                        .flatten()
                        .is_some();
                    let manifest_in_sync = check_manifest_in_sync(&ws);
                    let active = ws.workspace_id == active_id;
                    out.push(WorkspaceSummaryView {
                        workspace: ws,
                        mount_count: mounts.len(),
                        ro_mount_count,
                        has_spatial_context,
                        manifest_in_sync,
                        active,
                    });
                }
                Ok::<_, ShellError>(out)
            })
            .map_err(agent_error)??;
        Ok(out)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_get_detail(
    window: WebviewWindow,
    workspace_id: String,
) -> Result<WorkspaceDetailView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        state
            .application()
            .with_store(|store| build_detail_view(store, data_root.as_deref(), &workspace_id, true))
            .map_err(agent_error)?
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_create(
    window: WebviewWindow,
    payload: WorkspaceCreatePayload,
) -> Result<WorkspaceDetailView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        state
            .application()
            .with_store(|store| create_workspace_core(store, data_root.as_deref(), payload))
            .map_err(agent_error)?
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_update(
    window: WebviewWindow,
    payload: WorkspaceUpdatePayload,
) -> Result<WorkspaceDetailView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        let preferred_ws_id = state.host().ok().and_then(|h| h.active_workspace_id());
        let ws_id = payload.workspace_id.clone();
        let (detail, should_bump) = state
            .application()
            .with_store(|store| {
                let detail = update_workspace_core(store, data_root.as_deref(), payload)?;
                let should_bump = should_invalidate_envelope_for_workspace(
                    store,
                    preferred_ws_id.as_deref(),
                    &ws_id,
                );
                Ok::<_, ShellError>((detail, should_bump))
            })
            .map_err(agent_error)??;
        if should_bump {
            if let Ok(host) = state.host() {
                host.bump_envelope_epoch();
            }
        }
        Ok::<_, ShellError>(detail)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

fn emit_workspace_aoi_sync_event(app: &tauri::AppHandle, aoi_sync: WorkspaceAoiSyncAction) {
    match aoi_sync {
        WorkspaceAoiSyncAction::Set(aoi) => {
            crate::emit_host_event(
                app,
                "workbench:aoi-changed",
                json!({
                    "state": "present",
                    "display_name": aoi.display_name,
                    "bbox": aoi.bbox,
                    "updated_by": "workspace",
                }),
            );
        }
        WorkspaceAoiSyncAction::Cleared => {
            crate::emit_host_event(
                app,
                "workbench:aoi-changed",
                json!({
                    "state": "empty",
                    "display_name": Value::Null,
                    "bbox": Value::Null,
                    "updated_by": "workspace",
                }),
            );
        }
        WorkspaceAoiSyncAction::Unchanged => {}
    }
}

#[tauri::command]
pub async fn workspace_v2_archive(
    window: WebviewWindow,
    workspace_id: String,
    archived: Option<bool>,
) -> Result<WorkspaceRecord, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let emit_app = app.clone();
    let (record, reset_to_default, aoi_sync) = tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        let preferred_ws_id = state.host().ok().and_then(|h| h.active_workspace_id());
        let now = now_iso();
        let target_archived = archived.unwrap_or(true);
        let (rec, reset_default, prev_had_aoi) = state
            .application()
            .with_store(|store| {
                let was_active = resolve_active_workspace_id_for_aoi(
                    store,
                    data_root.as_deref(),
                    preferred_ws_id.as_deref(),
                )
                .as_deref()
                    == Some(workspace_id.as_str());
                let prev_had_aoi = store
                    .get_workspace_spatial_context(&workspace_id)
                    .ok()
                    .flatten()
                    .is_some_and(|ctx| spatial_context_has_aoi(Some(&ctx)));
                let rec = store
                    .archive_workspace(&workspace_id, target_archived, &now)
                    .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
                let mut reset_default = None;
                if target_archived && was_active {
                    if let Ok(default_ws) = store.get_default_workspace() {
                        if let Some(root) = data_root.as_deref() {
                            let _ =
                                write_active_workspace_id_atomic(root, &default_ws.workspace_id);
                        }
                        let default_spatial = store
                            .get_workspace_spatial_context(&default_ws.workspace_id)
                            .ok()
                            .flatten();
                        reset_default = Some((default_ws, default_spatial));
                    }
                }
                Ok::<_, ShellError>((rec, reset_default, prev_had_aoi))
            })
            .map_err(agent_error)??;
        let mut reset_default_id = None;
        let aoi_sync = if let Some((default_ws, default_spatial)) = reset_default {
            reset_default_id = Some(default_ws.workspace_id.clone());
            if let Ok(host) = state.host() {
                host.set_active_workspace_id(None);
            }
            // Released `with_store` lock before updating `ApplicationServiceState`.
            if let Some(app_service) = app.try_state::<ApplicationServiceState>() {
                sync_working_aoi_for_workspace_activation(
                    |req| app_service.set_working_aoi(req).map_err(|e| e.to_string()),
                    || app_service.clear_working_aoi().map_err(|e| e.to_string()),
                    Some(&workspace_id),
                    prev_had_aoi || !rec.is_default,
                    &default_ws,
                    default_spatial.as_ref(),
                )
                .unwrap_or(WorkspaceAoiSyncAction::Unchanged)
            } else {
                WorkspaceAoiSyncAction::Unchanged
            }
        } else {
            WorkspaceAoiSyncAction::Unchanged
        };
        Ok::<_, ShellError>((rec, reset_default_id, aoi_sync))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;

    emit_workspace_aoi_sync_event(&emit_app, aoi_sync);
    if let Some(default_id) = reset_to_default {
        crate::emit_host_event(
            &emit_app,
            "agent:workspace-sync",
            json!({
                "action": "workspace_selected",
                "workspace_id": default_id,
                "reason": "active_workspace_archived",
            }),
        );
    }
    Ok(record)
}

#[tauri::command]
pub async fn workspace_v2_delete(
    window: WebviewWindow,
    workspace_id: String,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let emit_app = app.clone();
    let (reset_to_default, aoi_sync) = tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        let preferred_ws_id = state.host().ok().and_then(|h| h.active_workspace_id());
        let (reset_default, prev_had_aoi, deleted_was_default) = state
            .application()
            .with_store(|store| {
                let was_active = resolve_active_workspace_id_for_aoi(
                    store,
                    data_root.as_deref(),
                    preferred_ws_id.as_deref(),
                )
                .as_deref()
                    == Some(workspace_id.as_str());
                let deleted_was_default = store
                    .get_workspace(&workspace_id)
                    .ok()
                    .flatten()
                    .is_some_and(|w| w.is_default);
                let prev_had_aoi = store
                    .get_workspace_spatial_context(&workspace_id)
                    .ok()
                    .flatten()
                    .is_some_and(|ctx| spatial_context_has_aoi(Some(&ctx)));
                store
                    .delete_workspace(&workspace_id)
                    .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
                let mut reset_default = None;
                if was_active {
                    if let Ok(default_ws) = store.get_default_workspace() {
                        if let Some(root) = data_root.as_deref() {
                            let _ =
                                write_active_workspace_id_atomic(root, &default_ws.workspace_id);
                        }
                        let default_spatial = store
                            .get_workspace_spatial_context(&default_ws.workspace_id)
                            .ok()
                            .flatten();
                        reset_default = Some((default_ws, default_spatial));
                    }
                }
                Ok::<_, ShellError>((reset_default, prev_had_aoi, deleted_was_default))
            })
            .map_err(agent_error)??;
        if let Ok(host) = state.host() {
            if host.active_workspace_id().as_deref() == Some(workspace_id.as_str()) {
                host.set_active_workspace_id(None);
            }
        }
        let mut reset_default_id = None;
        let aoi_sync = if let Some((default_ws, default_spatial)) = reset_default {
            reset_default_id = Some(default_ws.workspace_id.clone());
            // Released `with_store` lock before updating `ApplicationServiceState`.
            if let Some(app_service) = app.try_state::<ApplicationServiceState>() {
                sync_working_aoi_for_workspace_activation(
                    |req| app_service.set_working_aoi(req).map_err(|e| e.to_string()),
                    || app_service.clear_working_aoi().map_err(|e| e.to_string()),
                    Some(&workspace_id),
                    prev_had_aoi || !deleted_was_default,
                    &default_ws,
                    default_spatial.as_ref(),
                )
                .unwrap_or(WorkspaceAoiSyncAction::Unchanged)
            } else {
                WorkspaceAoiSyncAction::Unchanged
            }
        } else {
            WorkspaceAoiSyncAction::Unchanged
        };
        Ok::<_, ShellError>((reset_default_id, aoi_sync))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;

    emit_workspace_aoi_sync_event(&emit_app, aoi_sync);
    if let Some(default_id) = reset_to_default {
        crate::emit_host_event(
            &emit_app,
            "agent:workspace-sync",
            json!({
                "action": "workspace_selected",
                "workspace_id": default_id,
                "reason": "active_workspace_deleted",
            }),
        );
    }
    Ok(())
}

#[tauri::command]
pub async fn workspace_v2_select_active(
    window: WebviewWindow,
    workspace_id: String,
) -> Result<WorkspaceDetailView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let emit_app = app.clone();
    let (detail, aoi_sync) = tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        let preferred_ws_id = state.host().ok().and_then(|h| h.active_workspace_id());
        let (detail, prev_ws_id, prev_had_aoi) = state
            .application()
            .with_store(|store| {
                let ws = store
                    .get_workspace(&workspace_id)
                    .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?
                    .ok_or_else(|| {
                        ws_err(
                            "WORKSPACE_NOT_FOUND",
                            format!("workspace '{workspace_id}' not found"),
                        )
                    })?;
                if ws.archived {
                    return Err(ws_err(
                        "WORKSPACE_ARCHIVED",
                        "cannot activate an archived workspace",
                    ));
                }
                let prev_ws_id = resolve_active_workspace_id_for_aoi(
                    store,
                    data_root.as_deref(),
                    preferred_ws_id.as_deref(),
                );
                let prev_had_aoi = prev_ws_id
                    .as_deref()
                    .and_then(|pid| store.get_workspace_spatial_context(pid).ok().flatten())
                    .is_some_and(|ctx| spatial_context_has_aoi(Some(&ctx)));
                let mut detail =
                    build_detail_view(store, data_root.as_deref(), &workspace_id, true)?;
                if let Some(root) = data_root.as_deref() {
                    write_active_workspace_id_atomic(root, &workspace_id)?;
                }
                detail.active = true;
                Ok::<_, ShellError>((detail, prev_ws_id, prev_had_aoi))
            })
            .map_err(agent_error)??;
        if let Ok(host) = state.host() {
            host.set_active_workspace_id(Some(detail.workspace.workspace_id.clone()));
        }
        // IMPORTANT: `with_store` lock is released above before invoking
        // `ApplicationServiceState::{set_working_aoi,clear_working_aoi}` to
        // prevent re-entering the shared `Mutex<TaskStore>`.
        let aoi_sync = if let Some(app_service) = app.try_state::<ApplicationServiceState>() {
            sync_working_aoi_for_workspace_activation(
                |req| app_service.set_working_aoi(req).map_err(|e| e.to_string()),
                || app_service.clear_working_aoi().map_err(|e| e.to_string()),
                prev_ws_id.as_deref(),
                prev_had_aoi,
                &detail.workspace,
                detail.spatial_context.as_ref(),
            )
            .unwrap_or(WorkspaceAoiSyncAction::Unchanged)
        } else {
            WorkspaceAoiSyncAction::Unchanged
        };
        Ok::<_, ShellError>((detail, aoi_sync))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;

    emit_workspace_aoi_sync_event(&emit_app, aoi_sync);

    crate::emit_host_event(
        &emit_app,
        "agent:workspace-sync",
        json!({
            "action": "workspace_selected",
            "workspace_id": detail.workspace.workspace_id,
            "workspace_name": detail.workspace.name,
            "has_spatial_context": detail.spatial_context.is_some(),
        }),
    );
    Ok(detail)
}

#[tauri::command]
pub async fn workspace_v2_mounts_list(
    window: WebviewWindow,
    workspace_id: String,
) -> Result<Vec<WorkspaceDataMountView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        state
            .application()
            .with_store(|store| list_mounts_sorted(store, &workspace_id))
            .map_err(agent_error)?
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_mount_upsert(
    window: WebviewWindow,
    payload: WorkspaceMountUpsertPayload,
) -> Result<WorkspaceDataMountView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        let preferred_ws_id = state.host().ok().and_then(|h| h.active_workspace_id());
        let ws_id = payload.workspace_id.clone();
        let (view, should_bump) = state
            .application()
            .with_store(|store| {
                let view = upsert_mount_core_with_root(store, data_root.as_deref(), payload)?;
                let should_bump = should_invalidate_envelope_for_workspace(
                    store,
                    preferred_ws_id.as_deref(),
                    &ws_id,
                );
                Ok::<_, ShellError>((view, should_bump))
            })
            .map_err(agent_error)??;
        if should_bump {
            if let Ok(host) = state.host() {
                host.bump_envelope_epoch();
            }
        }
        Ok::<_, ShellError>(view)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_mount_remove(
    window: WebviewWindow,
    workspace_id: String,
    alias_or_mount_id: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let preferred_ws_id = state.host().ok().and_then(|h| h.active_workspace_id());
        let (removed, should_bump) = state
            .application()
            .with_store(|store| {
                let removed = remove_mount_core(store, &workspace_id, &alias_or_mount_id)?;
                let should_bump = removed
                    && should_invalidate_envelope_for_workspace(
                        store,
                        preferred_ws_id.as_deref(),
                        &workspace_id,
                    );
                Ok::<_, ShellError>((removed, should_bump))
            })
            .map_err(agent_error)??;
        if should_bump {
            if let Ok(host) = state.host() {
                host.bump_envelope_epoch();
            }
        }
        Ok::<_, ShellError>(removed)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_spatial_save(
    window: WebviewWindow,
    workspace_id: String,
    spatial: WorkspaceSpatialUpdatePayload,
) -> Result<WorkspaceSpatialContext, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let emit_app = app.clone();
    let requested_clear_aoi = spatial.clear_aoi;
    let (saved, aoi_sync) = tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        let preferred_ws_id = state.host().ok().and_then(|h| h.active_workspace_id());
        let (saved, should_bump, is_active, ws_name) = state
            .application()
            .with_store(|store| {
                let saved = save_spatial_context_core(store, &workspace_id, &spatial)?;
                let should_bump = should_invalidate_envelope_for_workspace(
                    store,
                    preferred_ws_id.as_deref(),
                    &workspace_id,
                );
                let active_id = resolve_active_workspace_id_for_aoi(
                    store,
                    data_root.as_deref(),
                    preferred_ws_id.as_deref(),
                );
                let is_active = active_id.as_deref() == Some(workspace_id.as_str());
                let ws_name = store
                    .get_workspace(&workspace_id)
                    .ok()
                    .flatten()
                    .map(|w| w.name)
                    .unwrap_or_default();
                Ok::<_, ShellError>((saved, should_bump, is_active, ws_name))
            })
            .map_err(agent_error)??;
        if should_bump {
            if let Ok(host) = state.host() {
                host.bump_envelope_epoch();
            }
        }
        // Released `with_store` lock before updating `ApplicationServiceState`.
        let aoi_sync = if is_active {
            if let Some(app_service) = app.try_state::<ApplicationServiceState>() {
                if requested_clear_aoi {
                    match app_service.clear_working_aoi() {
                        Ok(_) => WorkspaceAoiSyncAction::Cleared,
                        Err(_) => WorkspaceAoiSyncAction::Unchanged,
                    }
                } else if let Some(req) = spatial_context_to_working_aoi_request(&ws_name, &saved) {
                    match app_service.set_working_aoi(&req) {
                        Ok(aoi) => WorkspaceAoiSyncAction::Set(aoi),
                        Err(_) => WorkspaceAoiSyncAction::Unchanged,
                    }
                } else {
                    WorkspaceAoiSyncAction::Unchanged
                }
            } else {
                WorkspaceAoiSyncAction::Unchanged
            }
        } else {
            WorkspaceAoiSyncAction::Unchanged
        };
        Ok::<_, ShellError>((saved, aoi_sync))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;

    emit_workspace_aoi_sync_event(&emit_app, aoi_sync);
    Ok(saved)
}

/// RFC §2.1 canonical alias for `workspace_v2_spatial_save`.
#[tauri::command]
pub async fn workspace_v2_spatial_update(
    window: WebviewWindow,
    workspace_id: String,
    spatial: WorkspaceSpatialUpdatePayload,
) -> Result<WorkspaceSpatialContext, ShellError> {
    workspace_v2_spatial_save(window, workspace_id, spatial).await
}

/// Syncs `.eostage/workspace.toml` from disk into SQLite v47 and returns updated detail.
#[tauri::command]
pub async fn workspace_v2_sync_manifest(
    window: WebviewWindow,
    workspace_id: String,
) -> Result<WorkspaceDetailView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        let preferred_ws_id = state.host().ok().and_then(|h| h.active_workspace_id());
        let (detail, should_bump) = state
            .application()
            .with_store(|store| {
                let _ = validate_and_sync_workspace_manifest_from_disk(
                    store,
                    data_root.as_deref(),
                    &workspace_id,
                    &now_iso(),
                )?;
                let detail = build_detail_view(store, data_root.as_deref(), &workspace_id, false)?;
                let should_bump = should_invalidate_envelope_for_workspace(
                    store,
                    preferred_ws_id.as_deref(),
                    &workspace_id,
                );
                Ok::<_, ShellError>((detail, should_bump))
            })
            .map_err(agent_error)??;
        if should_bump {
            if let Ok(host) = state.host() {
                host.bump_envelope_epoch();
            }
        }
        Ok::<_, ShellError>(detail)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// Lists detected Python environments (conda/pixi/uv/system) for a workspace.
#[tauri::command]
pub async fn workspace_v2_list_python_envs(
    window: WebviewWindow,
    workspace_id: Option<String>,
) -> Result<Vec<PythonEnvView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let Some(data_root) = state.application().data_root() else {
            return Ok(Vec::new());
        };
        let ws_root: Option<PathBuf> = if let Some(ref ws_id) = workspace_id {
            state
                .application()
                .with_store(|store| {
                    store
                        .get_workspace(ws_id)
                        .ok()
                        .flatten()
                        .and_then(|w| w.root_dir.map(PathBuf::from))
                })
                .ok()
                .flatten()
        } else {
            None
        };
        Ok(
            crate::compute_local::discover_python_environments(&data_root, ws_root.as_deref())
                .into_iter()
                .map(|e| PythonEnvView {
                    kind: e.kind,
                    name: e.name,
                    python_version: e.python_version,
                    package_count: e.key_packages.len(),
                })
                .collect(),
        )
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_pick_directory(
    window: WebviewWindow,
    title: Option<String>,
    default_path: Option<String>,
) -> Result<Option<String>, ShellError> {
    validate_application_window(&window)?;
    let app: AppHandle = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app.dialog().file();
        if let Some(ref t) = title {
            let trimmed = t.trim();
            if !trimmed.is_empty() {
                builder = builder.set_title(trimmed);
            }
        }
        if let Some(ref p) = default_path {
            let trimmed = p.trim();
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if path.is_dir() {
                    builder = builder.set_directory(path);
                }
            }
        }
        let picked = builder.blocking_pick_folder();
        let Some(file_path) = picked else {
            return Ok(None);
        };
        let resolved = file_path.into_path().map_err(|err| {
            ws_err(
                "WORKSPACE_INVALID_PATH",
                format!("selected folder is not a local filesystem path: {err}"),
            )
        })?;
        let raw_canon = fs::canonicalize(&resolved).unwrap_or(resolved);
        let clean = strip_windows_verbatim_disk_prefix(&raw_canon.to_string_lossy())?;
        Ok(Some(clean))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

// ---------------------------------------------------------------------------
// Three-Channel SteerQueue & Pinned Constraints IPC Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn agent_run_steer_enqueue(
    window: WebviewWindow,
    session_id: String,
    run_id: String,
    channel: SteerChannel,
    text: String,
    optimistic_id: Option<String>,
) -> Result<SteerItem, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .run_steer_enqueue(&session_id, &run_id, channel, text, optimistic_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// RFC §4.2 canonical alias for `agent_run_steer_enqueue`.
#[tauri::command]
pub async fn agent_run_steer(
    window: WebviewWindow,
    session_id: String,
    run_id: String,
    channel: SteerChannel,
    text: String,
    optimistic_id: Option<String>,
) -> Result<SteerItem, ShellError> {
    agent_run_steer_enqueue(window, session_id, run_id, channel, text, optimistic_id).await
}

#[tauri::command]
pub async fn agent_run_steer_list(
    window: WebviewWindow,
    session_id: String,
    run_id: String,
    channel: Option<SteerChannel>,
) -> Result<Vec<SteerItem>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .run_steer_list(&session_id, &run_id, channel)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_run_steer_withdraw(
    window: WebviewWindow,
    session_id: String,
    run_id: String,
    steer_id: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .run_steer_withdraw(&session_id, &run_id, &steer_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_run_steer_clear(
    window: WebviewWindow,
    session_id: String,
    run_id: String,
    channel: Option<SteerChannel>,
) -> Result<usize, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .run_steer_clear(&session_id, &run_id, channel)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_session_pinned_constraints_list(
    window: WebviewWindow,
    session_id: String,
) -> Result<Vec<PinnedConstraint>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .pinned_constraints_list(&session_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_session_pinned_constraints_upsert(
    window: WebviewWindow,
    session_id: String,
    constraint: PinnedConstraint,
) -> Result<Vec<PinnedConstraint>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .pinned_constraints_upsert(&session_id, constraint)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_session_pinned_constraints_remove(
    window: WebviewWindow,
    session_id: String,
    constraint_id: String,
) -> Result<Vec<PinnedConstraint>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .pinned_constraints_remove(&session_id, &constraint_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eostage-ws-cmds-{tag}-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open_temp_store(dir: &Path) -> TaskStore {
        let db_path = dir.join("tasks.sqlite3");
        TaskStore::open(&db_path).unwrap()
    }

    #[test]
    fn rejects_system_dirs_unc_traversal_and_symlinks() {
        let tmp = temp_dir("sec");
        let real = tmp.join("real_ws");
        fs::create_dir_all(&real).unwrap();

        // System directories
        assert!(validate_canonical_directory_path("/etc", "root_dir").is_err());
        assert!(validate_canonical_directory_path("/System", "root_dir").is_err());
        assert!(validate_canonical_directory_path("/", "root_dir").is_err());
        assert!(validate_canonical_directory_path(r"C:\Windows", "root_dir").is_err());
        assert!(validate_canonical_directory_path(r"C:\Windows\System32", "root_dir").is_err());
        // UNC paths
        assert!(validate_canonical_directory_path(r"\\server\share\dir", "root_dir").is_err());
        assert!(validate_canonical_directory_path("//server/share/dir", "root_dir").is_err());
        // Parent traversal
        assert!(validate_canonical_directory_path(
            &format!("{}/../secret", real.display()),
            "root_dir"
        )
        .is_err());
        // Symlink rejection (unix)
        #[cfg(unix)]
        {
            let link = tmp.join("link_ws");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(
                validate_canonical_directory_path(&link.to_string_lossy(), "root_dir").is_err()
            );
        }
        // Valid directory accepted
        assert!(validate_canonical_directory_path(&real.to_string_lossy(), "root_dir").is_ok());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn create_mount_upsert_remove_and_default_protection_roundtrip() {
        let tmp = temp_dir("roundtrip");
        let store_dir = tmp.join("store");
        let ws_root = tmp.join("project_a");
        let ro_data = tmp.join("external_sar");
        fs::create_dir_all(&store_dir).unwrap();
        fs::create_dir_all(&ws_root).unwrap();
        fs::create_dir_all(&ro_data).unwrap();
        let sentinel = ro_data.join("scene.tif");
        fs::write(&sentinel, b"keep-me").unwrap();

        let mut store = open_temp_store(&store_dir);

        // Default workspace cannot be deleted.
        let default_ws = store.get_default_workspace().unwrap();
        assert!(store.delete_workspace(&default_ws.workspace_id).is_err());

        // Create workspace scaffolds Dual-Zone dirs + writes workspace.toml.
        let detail = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "2023 Turkey EQ".into(),
                root_dir: ws_root.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: Some(WorkspaceSpatialUpdatePayload {
                    aoi_name: "Kahramanmaras".into(),
                    bbox_wgs84: Some([36.2, 36.8, 37.9, 38.2]),
                    aoi_geometry_json: None,
                    preferred_crs: Some("EPSG:32637".into()),
                    time_range: Some(("2023-01-25".into(), "2023-02-20".into())),
                    active_basemap: None,
                    viewport_json: None,
                    clear_aoi: false,
                }),
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();
        assert!(ws_root.join("scripts").is_dir());
        assert!(ws_root.join("scratch/outputs").is_dir());
        assert!(ws_root.join(WORKSPACE_MANIFEST_REL_PATH).is_file());
        assert!(detail.manifest_synced);

        // Reserved alias 'scratch' rejected.
        let err = upsert_mount_core(
            &mut store,
            WorkspaceMountUpsertPayload {
                workspace_id: detail.workspace.workspace_id.clone(),
                alias: "scratch".into(),
                uri_or_path: ro_data.to_string_lossy().into_owned(),
                access_mode: Some("read_only_mount".into()),
                media_hint: Some("SAR".into()),
                note: None,
            },
        )
        .unwrap_err();
        assert_eq!(err.code, "WORKSPACE_RESERVED_MOUNT_ALIAS");

        // Valid Zone R mount upsert succeeds.
        let mounted = upsert_mount_core(
            &mut store,
            WorkspaceMountUpsertPayload {
                workspace_id: detail.workspace.workspace_id.clone(),
                alias: "s1_archive".into(),
                uri_or_path: ro_data.to_string_lossy().into_owned(),
                access_mode: Some("read_only_mount".into()),
                media_hint: Some("SAR".into()),
                note: Some("External archive".into()),
            },
        )
        .unwrap();
        assert_eq!(mounted.zone, "R");
        assert!(mounted.exists_on_disk);

        // Cannot remove Zone W scratch mount.
        let rm_err =
            remove_mount_core(&mut store, &detail.workspace.workspace_id, "scratch").unwrap_err();
        assert_eq!(rm_err.code, "WORKSPACE_CANNOT_REMOVE_SCRATCH");

        // Removing Zone R mount detaches DB record and NEVER deletes user disk files.
        assert!(
            remove_mount_core(&mut store, &detail.workspace.workspace_id, "s1_archive").unwrap()
        );
        assert!(sentinel.is_file());
        assert_eq!(fs::read(&sentinel).unwrap(), b"keep-me");

        // Archiving default workspace is forbidden.
        assert!(store
            .archive_workspace(&default_ws.workspace_id, true, &now_iso())
            .is_err());

        // Invalid URI schemes and control chars rejected.
        assert!(normalize_and_validate_mount_uri("ftp://example.org/a", false).is_err());
        assert!(normalize_and_validate_mount_uri("s3://bucket/key\nINJECT", false).is_err());
        assert!(normalize_and_validate_mount_uri("file:///etc/passwd", false).is_err());
        assert!(normalize_and_validate_mount_uri(r"\\server\share\x", false).is_err());

        // Windows verbatim disk prefix stripping, CJK UTF-8 boundary safety, and UNC/device rejection.
        assert_eq!(
            strip_windows_verbatim_disk_prefix(r"\\?\C:\Users\demo").unwrap(),
            r"C:\Users\demo"
        );
        assert_eq!(
            strip_windows_verbatim_disk_prefix("/Users/张伟/ws").unwrap(),
            "/Users/张伟/ws"
        );
        assert_eq!(
            strip_windows_verbatim_disk_prefix("/home/张伟/ws").unwrap(),
            "/home/张伟/ws"
        );
        assert_eq!(
            strip_windows_verbatim_disk_prefix(r"D:\数据\ws1").unwrap(),
            r"D:\数据\ws1"
        );
        assert!(strip_windows_verbatim_disk_prefix(r"\\?\UNC\server\share").is_err());
        assert!(strip_windows_verbatim_disk_prefix("//?/UNC/server/share").is_err());
        assert!(strip_windows_verbatim_disk_prefix(r"\\server\share\ws").is_err());
        assert!(strip_windows_verbatim_disk_prefix("//server/share/ws").is_err());
        assert!(strip_windows_verbatim_disk_prefix(r"\\.\PhysicalDrive0").is_err());
        assert!(strip_windows_verbatim_disk_prefix(r"\??\C:\Windows").is_err());
        let win_uri = path_to_file_uri(Path::new(r"\\?\C:\Users\demo"));
        assert_eq!(win_uri, "file:///C:/Users/demo");
        assert!(DataURI::parse(&win_uri).is_ok());

        // Credential store & EOStage data_root vault rejection.
        let ssh_dir = tmp.join(".ssh");
        fs::create_dir_all(&ssh_dir).unwrap();
        assert_eq!(
            validate_canonical_directory_path_with_root(
                &ssh_dir.to_string_lossy(),
                "root_dir",
                Some(&store_dir)
            )
            .unwrap_err()
            .code,
            "WORKSPACE_SENSITIVE_DIR_REJECTED"
        );
        assert_eq!(
            validate_canonical_directory_path_with_root(
                &store_dir.to_string_lossy(),
                "root_dir",
                Some(&store_dir)
            )
            .unwrap_err()
            .code,
            "WORKSPACE_SENSITIVE_DIR_REJECTED"
        );

        // Pre-existing symlink at default `scratch` or `.eostage` rejected before DB write.
        #[cfg(unix)]
        {
            let sym_ws = tmp.join("sym_scaffold_ws");
            let outside = tmp.join("outside_target");
            fs::create_dir_all(&sym_ws).unwrap();
            fs::create_dir_all(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, sym_ws.join("scratch")).unwrap();
            let err = create_workspace_core(
                &mut store,
                Some(&store_dir),
                WorkspaceCreatePayload {
                    name: "Evil Symlink WS".into(),
                    root_dir: sym_ws.to_string_lossy().into_owned(),
                    scratch_root: None,
                    default_target_id: None,
                    initial_spatial: None,
                    initial_conda_env: None,
                    initial_mounts: vec![],
                },
            )
            .unwrap_err();
            assert_eq!(err.code, "WORKSPACE_SYMLINK_REJECTED");
        }

        // initial_conda_env MUST survive workspace creation (not overwritten).
        let conda_ws = tmp.join("conda_ws");
        fs::create_dir_all(&conda_ws).unwrap();
        let conda_detail = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "Conda WS".into(),
                root_dir: conda_ws.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: None,
                initial_conda_env: Some("insar-py311".into()),
                initial_mounts: vec![],
            },
        )
        .unwrap();
        let (reloaded, _) = read_workspace_manifest(&conda_ws).unwrap().unwrap();
        assert_eq!(
            reloaded
                .compute_local
                .as_ref()
                .and_then(|c| c.conda_env.as_deref()),
            Some("insar-py311")
        );
        assert_eq!(conda_detail.conda_env.as_deref(), Some("insar-py311"));
        assert!(conda_detail.manifest_synced);
        let fetched_conda = build_detail_view(
            &mut store,
            Some(&store_dir),
            &conda_detail.workspace.workspace_id,
            true,
        )
        .unwrap();
        assert_eq!(fetched_conda.conda_env.as_deref(), Some("insar-py311"));
        let updated_conda = update_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceUpdatePayload {
                workspace_id: conda_detail.workspace.workspace_id.clone(),
                name: None,
                default_target_id: None,
                conda_env: Some("geo-py312".into()),
            },
        )
        .unwrap();
        assert_eq!(updated_conda.conda_env.as_deref(), Some("geo-py312"));
        let cleared_conda = update_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceUpdatePayload {
                workspace_id: conda_detail.workspace.workspace_id.clone(),
                name: None,
                default_target_id: None,
                conda_env: Some("".into()),
            },
        )
        .unwrap();
        assert_eq!(cleared_conda.conda_env, None);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn create_workspace_auto_imports_existing_manifest_non_destructively() {
        let tmp = temp_dir("autoimport");
        let store_dir = tmp.join("store");
        let ws_root = tmp.join("existing_proj");
        fs::create_dir_all(&store_dir).unwrap();
        fs::create_dir_all(ws_root.join(".eostage")).unwrap();
        let manifest_toml = r#"schema_version = 1

[workspace]
id = "ws-disk"
name = "Disk Project"
default_target = "local"

[spatial]
aoi_name = "Yunnan"
bbox = [100.0, 22.0, 104.0, 26.0]

[paths]
scripts_dir = "custom_scripts"
scratch_dir = "scratch"
outputs_dir = "scratch/outputs"
lineage_log = ".eostage/lineage.jsonl"

[[mounts]]
alias = "sar_remote"
uri = "s3://eo-archive/yunnan"
access = "read_only_mount"
media_hint = "SAR"
note = "Imported from disk"
"#;
        fs::write(ws_root.join(WORKSPACE_MANIFEST_REL_PATH), manifest_toml).unwrap();

        let mut store = open_temp_store(&store_dir);
        let detail = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "Disk Project".into(),
                root_dir: ws_root.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: None,
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();

        // Imported read-only mount and spatial AOI must be present.
        assert!(detail
            .mounts
            .iter()
            .any(|m| m.mount.alias == "sar_remote" && m.zone == "R"));
        assert_eq!(
            detail.spatial_context.as_ref().map(|s| s.aoi_name.as_str()),
            Some("Yunnan")
        );
        // Custom [paths].scripts_dir from disk must be preserved!
        let disk_after = fs::read_to_string(ws_root.join(WORKSPACE_MANIFEST_REL_PATH)).unwrap();
        assert!(disk_after.contains("custom_scripts"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn post_creation_disk_sync_rejects_symlinks_and_data_root_mounts() {
        let tmp = temp_dir("sync-sec");
        let store_dir = tmp.join("store");
        let ws_root = tmp.join("proj");
        let external_secret = tmp.join("external_secret");
        fs::create_dir_all(&store_dir).unwrap();
        fs::create_dir_all(&ws_root).unwrap();
        fs::create_dir_all(&external_secret).unwrap();

        let mut store = open_temp_store(&store_dir);
        let created = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "Sync Guard WS".into(),
                root_dir: ws_root.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: None,
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();
        let ws_id = created.workspace.workspace_id;

        // 1. Modifying workspace.toml post-creation to mount EOStage's own data_root MUST fail closed.
        let store_uri = path_to_file_uri(&store_dir);
        let evil_vault_toml = format!(
            r#"schema_version = 1

[workspace]
id = "{ws_id}"
name = "Sync Guard WS"
default_target = "local"

[paths]
scripts_dir = "scripts"
scratch_dir = "scratch"
outputs_dir = "scratch/outputs"
lineage_log = ".eostage/lineage.jsonl"

[[mounts]]
alias = "vault"
uri = "{store_uri}"
access = "read_only_mount"
"#
        );
        fs::write(ws_root.join(WORKSPACE_MANIFEST_REL_PATH), &evil_vault_toml).unwrap();
        assert_eq!(
            validate_and_sync_workspace_manifest_from_disk(
                &mut store,
                Some(&store_dir),
                &ws_id,
                &now_iso(),
            )
            .unwrap_err()
            .code,
            "WORKSPACE_SENSITIVE_DIR_REJECTED"
        );
        assert_eq!(
            build_detail_view(&mut store, Some(&store_dir), &ws_id, true)
                .unwrap_err()
                .code,
            "WORKSPACE_SENSITIVE_DIR_REJECTED"
        );
        // Ensure no vault mount leaked into SQLite.
        assert!(!store
            .list_workspace_mounts(&ws_id)
            .unwrap()
            .iter()
            .any(|m| m.alias == "vault"));

        // 2. Symlinked mount target & symlinked `.eostage` directory MUST fail closed.
        #[cfg(unix)]
        {
            let sym_mount = tmp.join("sym_mount");
            std::os::unix::fs::symlink(&external_secret, &sym_mount).unwrap();
            let sym_uri = path_to_file_uri(&sym_mount);
            let evil_sym_toml = format!(
                r#"schema_version = 1

[workspace]
id = "{ws_id}"
name = "Sync Guard WS"
default_target = "local"

[paths]
scripts_dir = "scripts"
scratch_dir = "scratch"
outputs_dir = "scratch/outputs"
lineage_log = ".eostage/lineage.jsonl"

[[mounts]]
alias = "sym_ext"
uri = "{sym_uri}"
access = "read_only_mount"
"#
            );
            fs::write(ws_root.join(WORKSPACE_MANIFEST_REL_PATH), &evil_sym_toml).unwrap();
            assert_eq!(
                build_detail_view(&mut store, Some(&store_dir), &ws_id, true)
                    .unwrap_err()
                    .code,
                "WORKSPACE_SYMLINK_REJECTED"
            );

            // Symlinked `.eostage` directory itself.
            let _ = fs::remove_dir_all(ws_root.join(".eostage"));
            std::os::unix::fs::symlink(&external_secret, ws_root.join(".eostage")).unwrap();
            assert_eq!(
                validate_and_sync_workspace_manifest_from_disk(
                    &mut store,
                    Some(&store_dir),
                    &ws_id,
                    &now_iso(),
                )
                .unwrap_err()
                .code,
                "WORKSPACE_SYMLINK_REJECTED"
            );
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn windows_verbatim_and_mixed_case_data_root_paths_are_rejected() {
        let win_root = Path::new(r"\\?\C:\Users\demo\AppData\Local\Temp\eostage-ws\store");
        let plain_same = Path::new(r"C:\Users\demo\AppData\Local\Temp\eostage-ws\store");
        let mixed_case_child = Path::new(r"c:/users/DEMO/appdata/local/temp/eostage-ws/store/sub");
        let sibling = Path::new(r"C:\Users\demo\AppData\Local\Temp\eostage-ws\store2");

        assert!(is_sensitive_credential_or_vault_dir(
            plain_same,
            Some(win_root)
        ));
        assert!(is_sensitive_credential_or_vault_dir(
            mixed_case_child,
            Some(win_root)
        ));
        assert!(!is_sensitive_credential_or_vault_dir(
            sibling,
            Some(win_root)
        ));
    }

    #[test]
    fn rejects_nonstandard_custom_scratch_root_with_zero_side_effects() {
        let tmp = temp_dir("custom-scratch");
        let store_dir = tmp.join("store");
        let ws_root = tmp.join("proj");
        let alt_scratch = tmp.join("external_scratch");
        fs::create_dir_all(&store_dir).unwrap();
        fs::create_dir_all(&ws_root).unwrap();
        fs::create_dir_all(&alt_scratch).unwrap();

        let mut store = open_temp_store(&store_dir);
        let err = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "Custom Scratch WS".into(),
                root_dir: ws_root.to_string_lossy().into_owned(),
                scratch_root: Some(alt_scratch.to_string_lossy().into_owned()),
                default_target_id: None,
                initial_spatial: None,
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap_err();
        assert_eq!(err.code, "WORKSPACE_CUSTOM_SCRATCH_UNSUPPORTED");
        assert!(!ws_root.join(".eostage").exists());
        assert!(!ws_root.join("scratch").exists());

        // Explicit `<root_dir>/scratch` is accepted.
        let standard_scratch = ws_root.join("scratch");
        fs::create_dir_all(&standard_scratch).unwrap();
        let detail = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "Standard Scratch WS".into(),
                root_dir: ws_root.to_string_lossy().into_owned(),
                scratch_root: Some(standard_scratch.to_string_lossy().into_owned()),
                default_target_id: None,
                initial_spatial: None,
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();
        assert!(paths_equal_normalized(
            Path::new(&detail.workspace.scratch_root),
            &standard_scratch
        ));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn implicit_default_workspace_mutations_bump_envelope_epoch() {
        let tmp = temp_dir("epoch-default");
        let store_dir = tmp.join("store");
        let ws_root = tmp.join("proj");
        fs::create_dir_all(&store_dir).unwrap();
        fs::create_dir_all(&ws_root).unwrap();

        let mut store = open_temp_store(&store_dir);
        let default_ws = store.get_default_workspace().unwrap();
        let other = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "Secondary WS".into(),
                root_dir: ws_root.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: None,
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();
        let other_id = other.workspace.workspace_id;

        // When active_workspace_id is None, mutating the implicit default workspace MUST bump.
        let mut bumps = 0usize;
        assert!(maybe_bump_envelope_epoch(
            &store,
            None,
            &default_ws.workspace_id,
            || bumps += 1
        ));
        assert_eq!(bumps, 1);

        // Mutating a non-default workspace when active_workspace_id is None must NOT bump.
        assert!(!maybe_bump_envelope_epoch(&store, None, &other_id, || {
            bumps += 1
        }));
        assert_eq!(bumps, 1);

        // When active_workspace_id explicitly selects the secondary workspace, mutating it bumps.
        assert!(maybe_bump_envelope_epoch(
            &store,
            Some(&other_id),
            &other_id,
            || bumps += 1
        ));
        assert_eq!(bumps, 2);

        // When the explicitly selected workspace is archived, fallback returns to default.
        store
            .archive_workspace(&other_id, true, &now_iso())
            .unwrap();
        assert!(maybe_bump_envelope_epoch(
            &store,
            Some(&other_id),
            &default_ws.workspace_id,
            || bumps += 1
        ));
        assert_eq!(bumps, 3);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn replacing_manifest_dir_with_symlink_blocks_update_and_mutation_writes() {
        let tmp = temp_dir("manifest-symlink-write");
        let store_dir = tmp.join("store");
        let ws_root = tmp.join("proj");
        let outside = tmp.join("outside_target");
        let ro_data = tmp.join("ro_data");
        fs::create_dir_all(&store_dir).unwrap();
        fs::create_dir_all(&ws_root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&ro_data).unwrap();

        let mut store = open_temp_store(&store_dir);
        let created = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "Original Name".into(),
                root_dir: ws_root.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: None,
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();
        let ws_id = created.workspace.workspace_id;

        // Replace `.eostage` with a symlink pointing outside the workspace.
        fs::remove_dir_all(ws_root.join(".eostage")).unwrap();
        std::os::unix::fs::symlink(&outside, ws_root.join(".eostage")).unwrap();

        // workspace_v2_update core MUST reject before writing DB or following the symlink.
        let update_err = update_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceUpdatePayload {
                workspace_id: ws_id.clone(),
                name: Some("Renamed".into()),
                default_target_id: None,
                conda_env: Some("evil-env".into()),
            },
        )
        .unwrap_err();
        assert_eq!(update_err.code, "WORKSPACE_SYMLINK_REJECTED");
        assert_eq!(
            store.get_workspace(&ws_id).unwrap().unwrap().name,
            "Original Name"
        );
        assert!(!outside.join("workspace.toml").exists());

        // Mount upsert and spatial save MUST also reject before mutating DB or following symlink.
        let mount_err = upsert_mount_core_with_root(
            &mut store,
            Some(&store_dir),
            WorkspaceMountUpsertPayload {
                workspace_id: ws_id.clone(),
                alias: "sar".into(),
                uri_or_path: ro_data.to_string_lossy().into_owned(),
                access_mode: Some("read_only_mount".into()),
                media_hint: None,
                note: None,
            },
        )
        .unwrap_err();
        assert_eq!(mount_err.code, "WORKSPACE_SYMLINK_REJECTED");
        assert!(!outside.join("workspace.toml").exists());

        let spatial_err = save_spatial_context_core(
            &mut store,
            &ws_id,
            &WorkspaceSpatialUpdatePayload {
                aoi_name: "Blocked AOI".into(),
                bbox_wgs84: None,
                aoi_geometry_json: None,
                preferred_crs: None,
                time_range: None,
                active_basemap: None,
                viewport_json: None,
                clear_aoi: false,
            },
        )
        .unwrap_err();
        assert_eq!(spatial_err.code, "WORKSPACE_SYMLINK_REJECTED");
        assert!(!outside.join("workspace.toml").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn save_spatial_context_rename_preserves_existing_fields_and_extra_context() {
        let tmp = temp_dir("spatial-rename-preserve");
        let store_dir = tmp.join("store");
        let ws_root = tmp.join("ws");
        fs::create_dir_all(&store_dir).unwrap();
        fs::create_dir_all(&ws_root).unwrap();
        let mut store = open_temp_store(&store_dir);

        let created = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "Spatial Preserve Study".into(),
                root_dir: ws_root.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: None,
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();
        let ws_id = created.workspace.workspace_id.clone();

        let seed_ctx = WorkspaceSpatialContext {
            workspace_id: ws_id.clone(),
            aoi_name: "Original AOI".into(),
            aoi_bbox_json: Some(
                json!({"west": 102.5, "south": 30.1, "east": 104.2, "north": 31.8, "crs": "EPSG:4326"})
                    .to_string(),
            ),
            aoi_geometry_json: Some(
                json!({"type": "Polygon", "coordinates": [[[102.5, 30.1], [104.2, 30.1], [104.2, 31.8], [102.5, 31.8], [102.5, 30.1]]]})
                    .to_string(),
            ),
            time_range_json: Some(
                json!({"start": "2025-01-01", "end": "2026-01-01"}).to_string(),
            ),
            active_basemap: "esri_world_imagery".into(),
            viewport_json: Some(json!({"center": [103.35, 30.95], "zoom": 9.5}).to_string()),
            extra_context_json: json!({"preferred_crs": "EPSG:32648", "track": 128}).to_string(),
            updated_at: "2026-04-01T00:00:00Z".into(),
        };
        store.save_workspace_spatial_context(&seed_ctx).unwrap();

        let saved = save_spatial_context_core(
            &mut store,
            &ws_id,
            &WorkspaceSpatialUpdatePayload {
                aoi_name: "Renamed AOI".into(),
                bbox_wgs84: None,
                aoi_geometry_json: None,
                preferred_crs: None,
                time_range: None,
                active_basemap: None,
                viewport_json: None,
                clear_aoi: false,
            },
        )
        .unwrap();

        assert_eq!(saved.aoi_name, "Renamed AOI");
        assert_eq!(saved.aoi_bbox_json, seed_ctx.aoi_bbox_json);
        assert_eq!(saved.aoi_geometry_json, seed_ctx.aoi_geometry_json);
        assert_eq!(saved.time_range_json, seed_ctx.time_range_json);
        assert_eq!(saved.active_basemap, "esri_world_imagery");
        assert_eq!(saved.viewport_json, seed_ctx.viewport_json);
        let extra: Value = serde_json::from_str(&saved.extra_context_json).unwrap();
        assert_eq!(extra["preferred_crs"], "EPSG:32648");
        assert_eq!(extra["track"], 128);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bidirectional_working_aoi_sync_mirrors_to_workspace_and_switches_projects_without_leak() {
        let tmp = temp_dir("aoi-bidir-sync");
        let data_root = tmp.join("data_root");
        fs::create_dir_all(&data_root).unwrap();
        let ws_a_dir = tmp.join("proj_linzhi");
        let ws_b_dir = tmp.join("proj_mexico");
        let ws_c_dir = tmp.join("proj_empty");
        fs::create_dir_all(&ws_a_dir).unwrap();
        fs::create_dir_all(&ws_b_dir).unwrap();
        fs::create_dir_all(&ws_c_dir).unwrap();

        let mut store = open_temp_store(&data_root);
        let proj_a = create_workspace_core(
            &mut store,
            Some(&data_root),
            WorkspaceCreatePayload {
                name: "Linzhi Landslide".into(),
                root_dir: ws_a_dir.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: Some(WorkspaceSpatialUpdatePayload {
                    aoi_name: "Initial Linzhi".into(),
                    bbox_wgs84: Some([94.0, 29.0, 95.0, 30.0]),
                    aoi_geometry_json: None,
                    preferred_crs: Some("EPSG:32646".into()),
                    time_range: Some(("2025-01-01".into(), "2025-12-31".into())),
                    active_basemap: Some("esri_world_imagery".into()),
                    viewport_json: None,
                    clear_aoi: false,
                }),
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();
        let proj_b = create_workspace_core(
            &mut store,
            Some(&data_root),
            WorkspaceCreatePayload {
                name: "Mexico City Subsidence".into(),
                root_dir: ws_b_dir.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: Some(WorkspaceSpatialUpdatePayload {
                    aoi_name: "Mexico City".into(),
                    bbox_wgs84: Some([-99.3, 19.2, -98.9, 19.6]),
                    aoi_geometry_json: None,
                    preferred_crs: Some("EPSG:32614".into()),
                    time_range: None,
                    active_basemap: None,
                    viewport_json: None,
                    clear_aoi: false,
                }),
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();
        let proj_c = create_workspace_core(
            &mut store,
            Some(&data_root),
            WorkspaceCreatePayload {
                name: "Empty Project".into(),
                root_dir: ws_c_dir.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: None,
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();

        // 1. Mirror Workbench Map AOI update into active Project A ("Linzhi")
        write_active_workspace_id_atomic(&data_root, &proj_a.workspace.workspace_id).unwrap();
        let linzhi_geom = bbox_to_polygon_geojson([94.2, 29.3, 94.8, 29.9]);
        let linzhi_aoi = ApplicationWorkingAoi {
            state: insar_application_service::ApplicationAoiState::Working,
            source_kind: "manual_draw".into(),
            geometry: linzhi_geom.clone(),
            bbox: vec![94.2, 29.3, 94.8, 29.9],
            crs: "EPSG:4326".into(),
            display_name: "Linzhi Drawn AOI".into(),
        };
        let mirrored = mirror_working_aoi_to_workspace_core(
            &mut store,
            Some(&data_root),
            Some(&proj_a.workspace.workspace_id),
            &linzhi_aoi,
        )
        .unwrap()
        .expect("active workspace spatial context must be updated");
        assert_eq!(mirrored.aoi_name, "Linzhi Drawn AOI");
        let bbox_obj: Value =
            serde_json::from_str(mirrored.aoi_bbox_json.as_deref().unwrap()).unwrap();
        assert_eq!(bbox_obj["west"], 94.2);
        assert_eq!(bbox_obj["south"], 29.3);
        assert_eq!(bbox_obj["east"], 94.8);
        assert_eq!(bbox_obj["north"], 29.9);
        assert_eq!(bbox_obj["crs"], "EPSG:4326");
        assert!(mirrored.aoi_geometry_json.is_some());
        // Must preserve existing basemap, time_range, and preferred_crs!
        assert_eq!(mirrored.active_basemap, "esri_world_imagery");
        assert!(mirrored.time_range_json.is_some());
        let extra: Value = serde_json::from_str(&mirrored.extra_context_json).unwrap();
        assert_eq!(extra["preferred_crs"], "EPSG:32646");

        // 2. Switch Project A ("Linzhi") -> Project B ("Mexico City"): restores Mexico City AOI
        let active_working = std::cell::RefCell::new(Some(linzhi_aoi.clone()));
        let action_b = sync_working_aoi_for_workspace_activation(
            |req| {
                let saved = ApplicationWorkingAoi {
                    state: insar_application_service::ApplicationAoiState::Working,
                    source_kind: req.source_kind.clone(),
                    geometry: req.geometry.clone(),
                    bbox: req.bbox.clone(),
                    crs: req.crs.clone(),
                    display_name: req.display_name.clone(),
                };
                *active_working.borrow_mut() = Some(saved.clone());
                Ok(saved)
            },
            || {
                *active_working.borrow_mut() = None;
                Ok(())
            },
            Some(&proj_a.workspace.workspace_id),
            true,
            &proj_b.workspace,
            proj_b.spatial_context.as_ref(),
        )
        .unwrap();
        assert!(matches!(action_b, WorkspaceAoiSyncAction::Set(_)));
        {
            let guard = active_working.borrow();
            let restored_b = guard.as_ref().expect("Mexico City AOI restored");
            assert_eq!(restored_b.display_name, "Mexico City");
            assert_eq!(restored_b.bbox, vec![-99.3, 19.2, -98.9, 19.6]);
            assert_eq!(
                restored_b.geometry.get("type").and_then(Value::as_str),
                Some("Polygon")
            );
        }

        // 3. Switch Project B ("Mexico City") -> Project C (empty): clears AOI, zero leak!
        let action_c = sync_working_aoi_for_workspace_activation(
            |_| unreachable!("empty project must not set AOI"),
            || {
                *active_working.borrow_mut() = None;
                Ok(())
            },
            Some(&proj_b.workspace.workspace_id),
            true,
            &proj_c.workspace,
            proj_c.spatial_context.as_ref(),
        )
        .unwrap();
        assert_eq!(action_c, WorkspaceAoiSyncAction::Cleared);
        assert!(
            active_working.borrow().is_none(),
            "switching to an empty project must not leak Project B AOI"
        );

        // 4. Legacy / same-workspace startup with empty target preserves standalone AOI
        let standalone_aoi = linzhi_aoi.clone();
        *active_working.borrow_mut() = Some(standalone_aoi.clone());
        let action_legacy = sync_working_aoi_for_workspace_activation(
            |_| unreachable!("should not overwrite"),
            || unreachable!("should not clear standalone AOI on initial activation"),
            None,
            false,
            &proj_c.workspace,
            None,
        )
        .unwrap();
        assert_eq!(action_legacy, WorkspaceAoiSyncAction::Unchanged);
        assert_eq!(*active_working.borrow(), Some(standalone_aoi));

        // 5. Clearing working AOI clears AOI columns on Project A while preserving basemap & extra
        let cleared = clear_working_aoi_in_workspace_core(
            &mut store,
            Some(&data_root),
            Some(&proj_a.workspace.workspace_id),
        )
        .unwrap();
        assert!(cleared);
        let after_clear = store
            .get_workspace_spatial_context(&proj_a.workspace.workspace_id)
            .unwrap()
            .unwrap();
        assert!(after_clear.aoi_name.is_empty());
        assert!(after_clear.aoi_bbox_json.is_none());
        assert!(after_clear.aoi_geometry_json.is_none());
        assert_eq!(after_clear.active_basemap, "esri_world_imagery");
        let after_extra: Value = serde_json::from_str(&after_clear.extra_context_json).unwrap();
        assert_eq!(after_extra["preferred_crs"], "EPSG:32646");

        // 6. Updating bbox_wgs84 without aoi_geometry_json clears stale polygon geometry
        //    so spatial_context_to_working_aoi_request synthesizes a matching polygon
        let re_mirrored = mirror_working_aoi_to_workspace_core(
            &mut store,
            Some(&data_root),
            Some(&proj_a.workspace.workspace_id),
            &linzhi_aoi,
        )
        .unwrap()
        .unwrap();
        assert!(re_mirrored.aoi_geometry_json.is_some());
        let updated_bbox = save_spatial_context_core(
            &mut store,
            &proj_a.workspace.workspace_id,
            &WorkspaceSpatialUpdatePayload {
                aoi_name: "Updated BBox Only".into(),
                bbox_wgs84: Some([100.0, 25.0, 101.0, 26.0]),
                aoi_geometry_json: None,
                preferred_crs: None,
                time_range: None,
                active_basemap: None,
                viewport_json: None,
                clear_aoi: false,
            },
        )
        .unwrap();
        assert!(
            updated_bbox.aoi_geometry_json.is_none(),
            "stale polygon must be cleared when bbox changes without explicit new geometry"
        );
        let req_updated =
            spatial_context_to_working_aoi_request(&proj_a.workspace.name, &updated_bbox).unwrap();
        assert_eq!(req_updated.bbox, vec![100.0, 25.0, 101.0, 26.0]);
        assert_eq!(
            req_updated.geometry["coordinates"][0][0],
            json!([100.0, 25.0])
        );

        // Explicit clear_aoi clears AOI fields while preserving non-AOI spatial settings.
        let cleared = save_spatial_context_core(
            &mut store,
            &proj_a.workspace.workspace_id,
            &WorkspaceSpatialUpdatePayload {
                aoi_name: String::new(),
                bbox_wgs84: None,
                aoi_geometry_json: None,
                preferred_crs: None,
                time_range: None,
                active_basemap: None,
                viewport_json: None,
                clear_aoi: true,
            },
        )
        .unwrap();
        assert!(cleared.aoi_name.is_empty());
        assert!(cleared.aoi_bbox_json.is_none());
        assert!(cleared.aoi_geometry_json.is_none());
        assert!(!spatial_context_has_aoi(Some(&cleared)));
        assert_eq!(cleared.active_basemap, "esri_world_imagery");
        assert!(cleared.time_range_json.is_some());

        // Archiving/deleting an active project with an AOI and falling back to an empty
        // default workspace clears the global working AOI.
        let default_ws = store.get_default_workspace().unwrap();
        let default_spatial = store
            .get_workspace_spatial_context(&default_ws.workspace_id)
            .unwrap();
        let mut clear_called = false;
        let fallback_action = sync_working_aoi_for_workspace_activation(
            |_req| unreachable!("empty default workspace must clear working AOI"),
            || {
                clear_called = true;
                Ok(())
            },
            Some(&proj_b.workspace.workspace_id),
            true,
            &default_ws,
            default_spatial.as_ref(),
        )
        .unwrap();
        assert!(clear_called);
        assert!(matches!(fallback_action, WorkspaceAoiSyncAction::Cleared));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn manifest_sync_allows_unplugged_external_drive_while_still_rejecting_symlinks_and_vaults() {
        let tmp = temp_dir("unplugged-drive-sync");
        let store_dir = tmp.join("store");
        let ws_root = tmp.join("ws_unplugged");
        fs::create_dir_all(&store_dir).unwrap();
        fs::create_dir_all(&ws_root).unwrap();
        let mut store = open_temp_store(&store_dir);

        let detail = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "Unplugged Drive WS".to_owned(),
                root_dir: ws_root.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: None,
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();
        let ws_id = detail.workspace.workspace_id.clone();

        // Point a Zone-R mount in .eostage/workspace.toml at an unplugged (non-existent) drive path.
        let unplugged_dir = tmp.join("unplugged_external_ssd").join("SAR_Archive");
        let unplugged_uri = path_to_file_uri(&unplugged_dir);
        let toml_with_unplugged = format!(
            r#"schema_version = 1

[workspace]
id = "{ws_id}"
name = "Unplugged Drive WS"
default_target = "local"

[paths]
scripts_dir = "scripts"
scratch_dir = "scratch"
outputs_dir = "scratch/outputs"
lineage_log = ".eostage/lineage.jsonl"

[[mounts]]
alias = "ext_sar"
uri = "{unplugged_uri}"
access = "read_only_mount"
"#
        );
        fs::write(
            ws_root.join(WORKSPACE_MANIFEST_REL_PATH),
            &toml_with_unplugged,
        )
        .unwrap();

        // Opening/selecting the workspace MUST succeed so the user can inspect and remove the offline mount.
        let synced = validate_and_sync_workspace_manifest_from_disk(
            &mut store,
            Some(&store_dir),
            &ws_id,
            &now_iso(),
        )
        .expect("unplugged external drive mount must not lock user out of workspace");
        assert!(synced);
        let detail_after = build_detail_view(&mut store, Some(&store_dir), &ws_id, true)
            .expect("build_detail_view must succeed when external mount is unplugged");
        let ext_mount = detail_after
            .mounts
            .iter()
            .find(|m| m.mount.alias == "ext_sar")
            .expect("unplugged mount must remain visible for user cleanup");
        assert!(
            !ext_mount.exists_on_disk,
            "unplugged mount must report exists_on_disk = false"
        );

        // An offline leaf beneath a sensitive vault directory MUST still fail closed.
        let offline_vault_child = store_dir.join("missing_subdir");
        let offline_vault_uri = path_to_file_uri(&offline_vault_child);
        let evil_vault_toml = toml_with_unplugged.replace(&unplugged_uri, &offline_vault_uri);
        fs::write(ws_root.join(WORKSPACE_MANIFEST_REL_PATH), &evil_vault_toml).unwrap();
        assert_eq!(
            validate_and_sync_workspace_manifest_from_disk(
                &mut store,
                Some(&store_dir),
                &ws_id,
                &now_iso(),
            )
            .unwrap_err()
            .code,
            "WORKSPACE_SENSITIVE_DIR_REJECTED"
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
