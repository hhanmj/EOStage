//! 1:1 mapping from ACP `session/request_permission` to EOStage `ConfirmCard`,
//! fail-closed `PermissionMode` evaluation, and cancellation RAII guards.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

use crate::protocol::{PermissionOptionKind, RequestPermissionParams, RequestPermissionResponse};
use crate::{AcpError, AcpResult};

pub const AUTO_APPROVE_MAX_BYTES: u64 = 20 * 1_000_000_000;
pub const MAX_OPTION_ID_LEN: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    ConfirmChanges,
    AutoApprove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmCardMapping {
    pub session_id: String,
    pub tool_call_id: String,
    pub title: String,
    pub kind: String,
    pub locations: Vec<String>,
    pub input_sha256: String,
    pub allow_once_option_id: Option<String>,
    pub allow_always_option_id: Option<String>,
    pub reject_option_id: Option<String>,
    pub downgrade_reasons: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PermissionEvaluationContext {
    pub workspace_root: PathBuf,
    pub zone_r_roots: Vec<PathBuf>,
    pub estimated_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionDecision {
    AutoAllow { response: RequestPermissionResponse },
    RequireConfirmCard { card: Box<ConfirmCardMapping> },
}

pub fn is_valid_option_id(option_id: &str) -> bool {
    !option_id.is_empty()
        && option_id.len() <= MAX_OPTION_ID_LEN
        && !option_id.chars().any(char::is_control)
}

pub fn validate_selected_option(
    params: &RequestPermissionParams,
    option_id: &str,
) -> AcpResult<()> {
    if !is_valid_option_id(option_id) {
        return Err(AcpError::Protocol(
            "invalid permission option_id format".into(),
        ));
    }
    if !params.options.iter().any(|o| o.option_id == option_id) {
        return Err(AcpError::Protocol(format!(
            "permission option_id '{option_id}' not offered by agent"
        )));
    }
    Ok(())
}

pub fn compute_permission_input_sha256(params: &RequestPermissionParams) -> String {
    let mut h = Sha256::new();
    for s in [
        params.session_id.as_str(),
        params.tool_call.tool_call_id.as_str(),
        params.tool_call.title.as_deref().unwrap_or(""),
        params.tool_call.kind.as_deref().unwrap_or(""),
    ] {
        h.update(s.as_bytes());
        h.update(b"\0");
    }
    for loc in &params.tool_call.locations {
        h.update(loc.path.as_bytes());
        if let Some(line) = loc.line {
            h.update(format!(":{line}").as_bytes());
        }
        h.update(b"\n");
    }
    if let Some(raw) = params.tool_call.raw_input.as_ref() {
        if let Ok(bytes) = serde_json::to_vec(raw) {
            h.update(bytes);
        }
    }
    hex::encode(h.finalize())
}

pub fn evaluate_permission(
    mode: PermissionMode,
    params: &RequestPermissionParams,
    ctx: &PermissionEvaluationContext,
) -> PermissionDecision {
    let opt = |pred: fn(PermissionOptionKind) -> bool| {
        params
            .options
            .iter()
            .find(|o| pred(o.kind) && is_valid_option_id(&o.option_id))
            .map(|o| o.option_id.clone())
    };
    let (allow_once, allow_always, reject) = (
        opt(|k| k == PermissionOptionKind::AllowOnce),
        opt(|k| k == PermissionOptionKind::AllowAlways),
        opt(|k| {
            matches!(
                k,
                PermissionOptionKind::RejectOnce | PermissionOptionKind::RejectAlways
            )
        }),
    );
    let kind = params
        .tool_call
        .kind
        .clone()
        .unwrap_or_else(|| "unknown".into());
    let title = params
        .tool_call
        .title
        .clone()
        .unwrap_or_else(|| params.tool_call.tool_call_id.clone());
    let locations: Vec<String> = params
        .tool_call
        .locations
        .iter()
        .map(|l| l.path.clone())
        .collect();
    let input_sha256 = compute_permission_input_sha256(params);

    let mut reasons = Vec::new();
    match mode {
        PermissionMode::ConfirmChanges => reasons.push("confirm_changes_mode".into()),
        PermissionMode::AutoApprove => {
            if !kind.eq_ignore_ascii_case("read") {
                reasons.push(format!("non_read_kind:{kind}"));
            }
            if ctx
                .estimated_bytes
                .is_some_and(|b| b >= AUTO_APPROVE_MAX_BYTES)
            {
                reasons.push("exceeds_20gb_cap".into());
            }
            if locations.is_empty() {
                reasons.push("missing_target_locations".into());
            }

            let canon_ws = canonicalize_root(&ctx.workspace_root);
            if canon_ws.is_none() {
                reasons.push("invalid_workspace_root".into());
            }

            let mut canon_zone_rs = Vec::with_capacity(ctx.zone_r_roots.len());
            let mut zone_r_invalid = false;
            for r in &ctx.zone_r_roots {
                if let Some(cr) = canonicalize_root(r) {
                    canon_zone_rs.push(cr);
                } else {
                    zone_r_invalid = true;
                }
            }
            if zone_r_invalid {
                reasons.push("invalid_zone_r_root".into());
            }

            let mut validated_paths = Vec::new();
            if let Some(ws_root) = canon_ws.as_ref() {
                for loc in &locations {
                    let p = Path::new(loc);
                    if p.components().any(|c| matches!(c, Component::ParentDir)) {
                        reasons.push(format!("path_traversal:{loc}"));
                        continue;
                    }
                    let Some(resolved) = resolve_candidate(p, ws_root) else {
                        reasons.push(format!("unresolvable_path:{loc}"));
                        continue;
                    };
                    if canon_zone_rs
                        .iter()
                        .any(|zr| path_starts_with(&resolved, zr))
                    {
                        reasons.push(format!("zone_r_protected:{loc}"));
                    }
                    if !path_starts_with(&resolved, ws_root) {
                        reasons.push(format!("outside_workspace:{loc}"));
                    } else {
                        validated_paths.push(resolved);
                    }
                }

                if let Some(raw_input) = params.tool_call.raw_input.as_ref() {
                    let mut raw_strings = Vec::new();
                    collect_raw_input_strings(raw_input, &mut raw_strings);
                    let mut flagged_raw_path = false;
                    for s in raw_strings {
                        if !looks_like_path(s) {
                            continue;
                        }
                        if s.starts_with('~') {
                            flagged_raw_path = true;
                            break;
                        }
                        let rp = Path::new(s);
                        if rp.components().any(|c| matches!(c, Component::ParentDir)) {
                            flagged_raw_path = true;
                            break;
                        }
                        let Some(resolved) = resolve_candidate(rp, ws_root) else {
                            flagged_raw_path = true;
                            break;
                        };
                        let in_zone_r = canon_zone_rs
                            .iter()
                            .any(|zr| path_starts_with(&resolved, zr));
                        let in_ws = path_starts_with(&resolved, ws_root);
                        let in_locations = validated_paths.iter().any(|vp| path_eq(vp, &resolved));
                        if in_zone_r || !in_ws || !in_locations {
                            flagged_raw_path = true;
                            break;
                        }
                    }
                    if flagged_raw_path {
                        reasons.push("unverified_raw_input_path".into());
                    }
                }
            }

            if allow_once.is_none() {
                reasons.push("missing_allow_once_option".into());
            }
            if reasons.is_empty() {
                if let Some(id) = allow_once {
                    return PermissionDecision::AutoAllow {
                        response: RequestPermissionResponse::selected(id),
                    };
                }
            }
        }
    }

    PermissionDecision::RequireConfirmCard {
        card: Box::new(ConfirmCardMapping {
            session_id: params.session_id.clone(),
            tool_call_id: params.tool_call.tool_call_id.clone(),
            title,
            kind,
            locations,
            input_sha256,
            allow_once_option_id: allow_once,
            allow_always_option_id: allow_always,
            reject_option_id: reject,
            downgrade_reasons: reasons,
        }),
    }
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn canonicalize_root(root: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(root)
        .ok()
        .map(|p| strip_verbatim_prefix(&p))
}

fn canonicalize_existing_ancestor(path: &Path) -> Option<PathBuf> {
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    if let Ok(c) = std::fs::canonicalize(path) {
        return Some(strip_verbatim_prefix(&c));
    }
    let mut tail: Vec<OsString> = Vec::new();
    let mut cur = path;
    loop {
        if cur.exists() {
            let canon = std::fs::canonicalize(cur).ok()?;
            let mut resolved = strip_verbatim_prefix(&canon);
            for seg in tail.into_iter().rev() {
                resolved.push(seg);
            }
            return Some(resolved);
        }
        if std::fs::symlink_metadata(cur).is_ok() {
            // Broken symlink: fail closed rather than treating as lexical tail.
            return None;
        }
        let file_name = cur.file_name()?.to_os_string();
        tail.push(file_name);
        cur = cur.parent()?;
    }
}

fn resolve_candidate(candidate: &Path, canon_anchor: &Path) -> Option<PathBuf> {
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return None;
    }
    let joined = if candidate.is_absolute() {
        strip_verbatim_prefix(candidate)
    } else {
        canon_anchor.join(candidate)
    };
    canonicalize_existing_ancestor(&joined)
}

#[cfg(any(windows, target_os = "macos"))]
fn components_equal(a: Component<'_>, b: Component<'_>) -> bool {
    a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn components_equal(a: Component<'_>, b: Component<'_>) -> bool {
    a == b
}

fn path_starts_with(path: &Path, base: &Path) -> bool {
    let mut p_it = path.components();
    for b_comp in base.components() {
        let Some(p_comp) = p_it.next() else {
            return false;
        };
        if !components_equal(p_comp, b_comp) {
            return false;
        }
    }
    true
}

fn path_eq(a: &Path, b: &Path) -> bool {
    let mut a_it = a.components();
    let mut b_it = b.components();
    loop {
        match (a_it.next(), b_it.next()) {
            (Some(ac), Some(bc)) if components_equal(ac, bc) => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

fn collect_raw_input_strings<'a>(val: &'a Value, out: &mut Vec<&'a str>) {
    match val {
        Value::String(s) => out.push(s.as_str()),
        Value::Array(arr) => {
            for item in arr {
                collect_raw_input_strings(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_raw_input_strings(v, out);
            }
        }
        _ => {}
    }
}

fn looks_like_path(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http:") || lower.starts_with("https:") {
        return false;
    }
    if s.contains("..") || s.starts_with('/') || s.starts_with('~') || s.starts_with(r"\\") {
        return true;
    }
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return true;
    }
    s.contains('/') || s.contains('\\')
}

pub struct PendingPermissionGuard(Option<oneshot::Sender<RequestPermissionResponse>>);

impl PendingPermissionGuard {
    pub fn new() -> (Self, oneshot::Receiver<RequestPermissionResponse>) {
        let (tx, rx) = oneshot::channel();
        (Self(Some(tx)), rx)
    }
    pub fn resolve(mut self, response: RequestPermissionResponse) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(response);
        }
    }
}

impl Drop for PendingPermissionGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(RequestPermissionResponse::cancelled());
        }
    }
}
