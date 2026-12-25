//! Session ledger metadata, abort-generation write fencing, and persisted
//! approval decision contracts.
//!
//! These primitives prevent delayed streaming flushes from reverting a
//! cancelled terminal tool or run state back to `pending`/`running`, and give
//! clients causal metadata (`server_snapshot_at_ms`, `abort_generation`,
//! `last_seq`, `truncate_epoch`) to reconcile snapshots safely.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Authoritative snapshot metadata attached to `stream_poll` responses.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLedgerMeta {
    pub session_id: String,
    /// Monotonically increasing event sequence number for the session.
    pub last_seq: u64,
    /// Truncation / rewind generation for the session.
    pub truncate_epoch: u64,
    /// Server timestamp (epoch ms) when the snapshot request was accepted.
    pub server_snapshot_at_ms: i64,
    /// Event or message IDs explicitly deleted or rewound.
    #[serde(default)]
    pub tombstoned_ids: Vec<String>,
    /// Currently active run ID for this session, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_run_id: Option<String>,
    /// Monotonic abort generation of the active or most recently aborted run.
    #[serde(default)]
    pub abort_generation: u64,
}

/// Write fence bound to a single live run.
///
/// Once `trip_abort()` is called, all non-terminal streaming flushes (thinking
/// deltas, assistant deltas, tool progress updates) are rejected so a late
/// background write can never overwrite a cancelled terminal state.
#[derive(Debug)]
pub struct AbortWriteFence {
    aborted: AtomicBool,
    terminal_committed: AtomicBool,
    generation: AtomicU64,
}

impl Default for AbortWriteFence {
    fn default() -> Self {
        Self::new(0)
    }
}

impl AbortWriteFence {
    pub fn new(initial_generation: u64) -> Self {
        Self {
            aborted: AtomicBool::new(false),
            terminal_committed: AtomicBool::new(false),
            generation: AtomicU64::new(initial_generation),
        }
    }

    /// Current abort generation counter.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Returns `true` once abort has been tripped.
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }

    /// Returns `true` once the terminal state has been claimed.
    pub fn is_terminal_committed(&self) -> bool {
        self.terminal_committed.load(Ordering::SeqCst)
    }

    /// Marks the run aborted and monotonically increments the generation.
    /// Returns `true` only for the first caller that trips the abort.
    pub fn trip_abort(&self) -> bool {
        let first = !self.aborted.swap(true, Ordering::SeqCst);
        if first {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
        first
    }

    /// Gate checked before any non-terminal streaming write or event append.
    /// Returns `false` once aborted or once the terminal state is committed.
    pub fn allow_streaming_flush(&self) -> bool {
        !self.aborted.load(Ordering::SeqCst) && !self.terminal_committed.load(Ordering::SeqCst)
    }

    /// Atomically claims the one-shot right to commit the terminal state for
    /// this run. Subsequent calls return `false`.
    pub fn claim_terminal_commit(&self) -> bool {
        !self.terminal_committed.swap(true, Ordering::SeqCst)
    }

    /// Returns `true` if the supplied generation matches the fence's current
    /// generation and the fence has not been aborted.
    pub fn accepts_generation(&self, observed_generation: u64) -> bool {
        observed_generation == self.generation.load(Ordering::SeqCst)
            && self.allow_streaming_flush()
    }
}

/// Persisted user decision attached to a plan confirmation card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersistedApprovalAction {
    AllowOnce,
    AllowWorkspace,
    Deny,
    DenyWithReason,
    ExpiredRevalidated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedApprovalDecision {
    pub action: PersistedApprovalAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub decided_at_ms: i64,
    /// SHA-256 digest of the canonical plan inputs for drift-free revalidation.
    pub plan_input_sha256: String,
}

/// Result of checking whether an aged plan can be safely revalidated instead
/// of failing with a hard expiration error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PlanRevalidationOutcome {
    Revalidated {
        plan_input_sha256: String,
    },
    Drifted {
        expected_sha256: String,
        current_sha256: String,
    },
}

/// Computes a deterministic SHA-256 hex digest over canonical plan input bytes.
pub fn compute_plan_input_sha256(canonical_json: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(canonical_json.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Revalidates a persisted approval decision against current canonical plan
/// inputs and workspace generation.
pub fn validate_plan_revalidation(
    decision: &PersistedApprovalDecision,
    current_canonical_inputs: &str,
) -> PlanRevalidationOutcome {
    let current_sha256 = compute_plan_input_sha256(current_canonical_inputs);
    if decision.plan_input_sha256 == current_sha256 {
        PlanRevalidationOutcome::Revalidated {
            plan_input_sha256: current_sha256,
        }
    } else {
        PlanRevalidationOutcome::Drifted {
            expected_sha256: decision.plan_input_sha256.clone(),
            current_sha256,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn abort_write_fence_blocks_delayed_flushes_and_commits_terminal_once() {
        let fence = AbortWriteFence::new(10);
        assert_eq!(fence.generation(), 10);
        assert!(fence.allow_streaming_flush());
        assert!(fence.accepts_generation(10));
        assert!(!fence.accepts_generation(9));

        assert!(fence.trip_abort());
        assert!(!fence.trip_abort());
        assert!(fence.is_aborted());
        assert_eq!(fence.generation(), 11);
        assert!(!fence.allow_streaming_flush());
        assert!(!fence.accepts_generation(10));
        assert!(!fence.accepts_generation(11));

        assert!(fence.claim_terminal_commit());
        assert!(!fence.claim_terminal_commit());
        assert!(fence.is_terminal_committed());
        assert!(!fence.allow_streaming_flush());
    }

    #[test]
    fn abort_write_fence_is_atomic_under_concurrent_trips_and_commits() {
        let fence = Arc::new(AbortWriteFence::new(0));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let f = Arc::clone(&fence);
            handles.push(std::thread::spawn(move || {
                (f.trip_abort(), f.claim_terminal_commit())
            }));
        }
        let results: Vec<(bool, bool)> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|(t, _)| *t).count(), 1);
        assert_eq!(results.iter().filter(|(_, c)| *c).count(), 1);
        assert_eq!(fence.generation(), 1);
        assert!(!fence.allow_streaming_flush());
    }

    #[test]
    fn session_ledger_meta_supports_optional_fields_backward_compatibly() {
        let minimal = r#"{
            "session_id": "sess-1",
            "last_seq": 7,
            "truncate_epoch": 2,
            "server_snapshot_at_ms": 1700000000000
        }"#;
        let parsed: SessionLedgerMeta = serde_json::from_str(minimal).unwrap();
        assert_eq!(parsed.session_id, "sess-1");
        assert_eq!(parsed.last_seq, 7);
        assert_eq!(parsed.truncate_epoch, 2);
        assert!(parsed.tombstoned_ids.is_empty());
        assert_eq!(parsed.active_run_id, None);
        assert_eq!(parsed.abort_generation, 0);

        let full = SessionLedgerMeta {
            session_id: "sess-1".into(),
            last_seq: 9,
            truncate_epoch: 2,
            server_snapshot_at_ms: 1700000001000,
            tombstoned_ids: vec!["evt-3".into()],
            active_run_id: Some("run-42".into()),
            abort_generation: 3,
        };
        let roundtrip: SessionLedgerMeta =
            serde_json::from_str(&serde_json::to_string(&full).unwrap()).unwrap();
        assert_eq!(full, roundtrip);
    }

    #[test]
    fn plan_revalidation_detects_matching_and_drifted_inputs() {
        let hash = compute_plan_input_sha256(r#"{"script":"calc.py","ws":"default"}"#);
        let decision = PersistedApprovalDecision {
            action: PersistedApprovalAction::ExpiredRevalidated,
            reason: None,
            decided_at_ms: 1234,
            plan_input_sha256: hash.clone(),
        };
        assert_eq!(
            validate_plan_revalidation(&decision, r#"{"script":"calc.py","ws":"default"}"#),
            PlanRevalidationOutcome::Revalidated {
                plan_input_sha256: hash.clone(),
            }
        );
        match validate_plan_revalidation(&decision, r#"{"script":"other.py","ws":"default"}"#) {
            PlanRevalidationOutcome::Drifted {
                expected_sha256,
                current_sha256,
            } => {
                assert_eq!(expected_sha256, hash);
                assert_ne!(expected_sha256, current_sha256);
            }
            other => panic!("expected drifted outcome, got {other:?}"),
        }
    }
}
