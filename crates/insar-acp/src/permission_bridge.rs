//! 1:1 mapping from ACP `session/request_permission` to EOStage `ConfirmCard`,
//! fail-closed `PermissionMode` evaluation, and cancellation RAII guards.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

use crate::protocol::{PermissionOptionKind, RequestPermissionParams, RequestPermissionResponse};

pub const AUTO_APPROVE_MAX_BYTES: u64 = 20 * 1_000_000_000;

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
            .find(|o| pred(o.kind))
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
            for loc in &locations {
                let p = Path::new(loc);
                if p.components().any(|c| matches!(c, Component::ParentDir)) {
                    reasons.push(format!("path_traversal:{loc}"));
                    continue;
                }
                if ctx.zone_r_roots.iter().any(|r| within_root(p, r)) {
                    reasons.push(format!("zone_r_protected:{loc}"));
                }
                if !within_root(p, &ctx.workspace_root) {
                    reasons.push(format!("outside_workspace:{loc}"));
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

fn within_root(candidate: &Path, root: &Path) -> bool {
    let nr = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let nc = std::fs::canonicalize(candidate).unwrap_or_else(|_| {
        if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            nr.join(candidate)
        }
    });
    nc.starts_with(&nr)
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
