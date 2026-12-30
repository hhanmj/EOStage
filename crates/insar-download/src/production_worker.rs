use std::path::PathBuf;
#[cfg(test)]
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(feature = "nisar-subset-production")]
use insar_core::NisarSubsetFrequency;
use insar_core::{
    AssetRole, DownloadFailure, DownloadItemProgress, DownloadItemResult, DownloadItemStatus,
    DownloadLayout, DownloadOutcome, ProviderAsset, ProviderNetworkPolicy, ProxyPolicy,
};
use insar_provider::asf::client::AsfHttpClient;
use insar_provider::asf::download::{
    resolve_asf_download, resolve_frozen_asf_asset, resolve_frozen_asf_asset_with_loopback,
    ResolvedDownloadSource,
};
use insar_provider::orbit_download::OrbitHttpClient;
use insar_provider::usgs_m2m::UsgsM2mSession;
#[cfg(feature = "nisar-subset-production")]
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::local_reuse::{
    authoritative_reuse_size, pass_local_reuse_gate, record_deferred_reuse, record_local_landing,
    scan_local_reuse, GateRequest,
};
#[cfg(test)]
use crate::nisar_subset_writer::WriterFailpointV2;
use crate::scheduler::timestamp_now;
use crate::{
    finalize_part, inspect_resolved_destination, plan_download_target, plan_sar_catalog_target,
    resolve_earthdata_burst_credential, resolve_earthdata_credential, route_frozen_execution,
    run_shadow_then_legacy, AdmittedTransferBackend, BhoonidhiSession,
    BhoonidhiSessionTokenProvider, BurstAuthEndpoints, BurstSessionError, CdseNetworkFoundation,
    CdseOAuthSession, DestinationLeaseController, DestinationLeaseError, DestinationLeaseGuard,
    DownloadFileError, DownloadWork, DownloadWorker, EarthdataCredentialSource, ExpectedChecksum,
    FilePreparation, HttpTransfer, LegacyTransferIntent, NisarExecutionPlanFreezeAuthority,
    NisarSourceSizeReadyV2, ResolvedAsset, ResolvedPartContext, ResolverExecutionRuntime,
    ResolverShadowInput, ResolverShadowObserver, ResolverShadowRuntime, ShadowAssetClass,
    ShadowAuthKind, ShadowDestinationPolicy, TaskTransferActivityRegistry,
    TransferAdmissionController, TransferAuth, TransferBackend, TransferBackendSelector,
    TransferIntentFingerprint, TransferOptions, TransferRequest, TransferUpdate, WorkerControl,
    NISAR_SUBSET_V2_DELIVERY_KIND,
};
#[cfg(test)]
use crate::{NisarSubsetMetadataBootstrapV2, NisarSubsetPlanningCompleteV2};

#[cfg(feature = "nisar-subset-production")]
use crate::hdf5_range_transfer::{
    discover_live_nisar_metadata_chunks_with_budget, prefetch_live_nisar_metadata_with_budget,
    preflight_live_nisar_source_with_budget,
};
#[cfg(feature = "nisar-subset-production")]
use crate::{
    build_live_nisar_subset_request, live_nisar_range_plan_from_sparse_hdf5,
    seed_live_metadata_range, Hdf5RangeTransferError, Hdf5RangeWorkspaceV1,
    NisarLiveNetworkBudgetV1, NisarSubsetMetadataSnapshotV1, OfflineHdf5RangeTransfer,
    OfflineNisarSubsetWriter,
};
#[cfg(feature = "nisar-subset-production")]
use crate::{derive_nisar_live_semantic_plan_sha256, validate_nisar_live_admission};
#[cfg(feature = "nisar-subset-live-acceptance")]
use crate::{NisarIsce3LiveGeometryGateV1, NisarLiveAcceptanceEvidenceSink};
#[cfg(feature = "nisar-subset-production")]
use crate::{RemoteValidator, ResolvedChecksum};

#[cfg(not(feature = "nisar-subset-live-acceptance"))]
struct NisarLiveAcceptanceEvidenceSink;

#[cfg(not(feature = "nisar-subset-live-acceptance"))]
impl NisarLiveAcceptanceEvidenceSink {
    fn ok() -> std::io::Result<()> {
        Ok(())
    }

    fn mark_running(&self) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_failure(&self, _: &str) -> std::io::Result<()> {
        Self::ok()
    }

    fn finish_pass(&self) -> std::io::Result<()> {
        Self::ok()
    }

    fn finish_failure(&self, _: &str) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_scope<A, B, C, D, E, F>(
        &self,
        _: A,
        _: B,
        _: C,
        _: D,
        _: E,
        _: F,
    ) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_aoi_digest<A>(&self, _: A) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_source_identity(
        &self,
        input: NisarLiveSourceIdentityInput<'_>,
    ) -> std::io::Result<()> {
        let _ = (
            input.provider_id,
            input.provider_product_id,
            input.provider_product_key,
            input.collection_id,
            input.asset_key,
            input.stable_asset_key,
            input.source_product_identity_sha256,
            input.source_asset_identity_sha256,
        );
        Self::ok()
    }

    fn record_polarizations<A, B>(&self, _: A, _: B) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_geometry_digests<A, B, C>(&self, _: A, _: B, _: C) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_plan_digests(&self, input: NisarLivePlanDigestsInput<'_>) -> std::io::Result<()> {
        let _ = (
            input.prepared_intent_sha256,
            input.final_plan_sha256,
            input.physical_plan_sha256,
            input.inventory_sha256,
            input.inventory_evidence_sha256,
            input.source_graph_sha256,
            input.source_validator_sha256,
        );
        Self::ok()
    }

    fn record_budget_limits(&self, input: NisarLiveBudgetLimitsInput) -> std::io::Result<()> {
        let _ = (
            input.max_requests,
            input.max_response_bytes,
            input.remaining_requests,
            input.remaining_response_bytes,
            input.planning_requests,
            input.planning_response_bytes,
            input.reserved_science_requests,
            input.reserved_science_response_bytes,
            input.committed_science_requests,
            input.committed_science_response_bytes,
        );
        Self::ok()
    }

    fn begin_planning_range_snapshot(
        &self,
        _stage: &str,
        _source_size: u64,
        _validator: &str,
    ) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_range_observation(
        &self,
        input: NisarLiveRangeObservationInput<'_>,
    ) -> std::io::Result<()> {
        let _ = (
            input.stage,
            input.start,
            input.end_exclusive,
            input.source_size_bytes,
            input.request_count,
            input.http_status,
            input.response_body_bytes,
            input.validator_sha256,
        );
        Self::ok()
    }

    fn record_range_failure_observation(
        &self,
        input: NisarLiveRangeFailureObservationInput<'_>,
    ) -> std::io::Result<()> {
        let _ = (
            input.stage,
            input.start,
            input.end_exclusive,
            input.source_size_bytes,
            input.disposition,
            input.request_count,
            input.http_status,
            input.response_body_bytes,
            input.validator_sha256,
            input.failure_code,
            input.redirect_occurred,
            input.redirect_hop_index,
            input.redirect_source_host_class,
            input.redirect_destination_host_class,
            input.redirect_source_path_class,
            input.redirect_destination_path_class,
            input.redirect_same_origin,
            input.redirect_scheme_transition,
            input.redirect_policy_result,
            input.redirect_rejection_reason,
        );
        Self::ok()
    }

    fn record_preflight<A, B, C, D, E, F>(
        &self,
        _: A,
        _: B,
        _: C,
        _: D,
        _: E,
        _: F,
    ) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_metadata_prefix<A, B>(&self, _: A, _: B) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_metadata_discovery<A, B>(&self, _: A, _: B) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_additional_geolocation<A, B>(&self, _: A, _: B) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_planning_revalidation<A, B>(&self, _: A, _: B) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_science_failures(&self, _: u64, _: u64) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_science_range<A, B>(&self, _: A, _: B) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_metadata_inventory<A, B, C, D>(&self, _: A, _: B, _: C, _: D) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_execution_plan<A>(&self, _: A) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_semantic_plan<A>(&self, _: A) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_prepared_intent<A>(&self, _: A) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_geometry<A, B, C, D>(&self, _: A, _: B, _: C, _: D) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_output<A>(&self, _: A) -> std::io::Result<()> {
        Self::ok()
    }

    fn record_output_v2<A>(&self, _: A) -> std::io::Result<()> {
        Self::ok()
    }
}

#[derive(Debug, Error)]
pub enum ProductionWorkerError {
    #[error("无法初始化 Resolver 执行运行时")]
    ResolverRuntime,
    #[error("无法初始化 ASF 下载元数据客户端")]
    AsfClient,
    #[error("无法初始化 Orbit 下载元数据客户端")]
    OrbitClient,
    #[error("无法初始化 Rust HTTP 下载器")]
    TransferClient,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NisarLiveSourceIdentityInput<'a> {
    pub(crate) provider_id: &'a str,
    pub(crate) provider_product_id: &'a str,
    pub(crate) provider_product_key: &'a str,
    pub(crate) collection_id: &'a str,
    pub(crate) asset_key: &'a str,
    pub(crate) stable_asset_key: &'a str,
    pub(crate) source_product_identity_sha256: &'a str,
    pub(crate) source_asset_identity_sha256: &'a str,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NisarLivePlanDigestsInput<'a> {
    pub(crate) prepared_intent_sha256: &'a str,
    pub(crate) final_plan_sha256: &'a str,
    pub(crate) physical_plan_sha256: &'a str,
    pub(crate) inventory_sha256: &'a str,
    pub(crate) inventory_evidence_sha256: &'a str,
    pub(crate) source_graph_sha256: &'a str,
    pub(crate) source_validator_sha256: &'a str,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NisarLiveBudgetLimitsInput {
    pub(crate) max_requests: u64,
    pub(crate) max_response_bytes: u64,
    pub(crate) remaining_requests: u64,
    pub(crate) remaining_response_bytes: u64,
    pub(crate) planning_requests: u64,
    pub(crate) planning_response_bytes: u64,
    pub(crate) reserved_science_requests: u64,
    pub(crate) reserved_science_response_bytes: u64,
    pub(crate) committed_science_requests: u64,
    pub(crate) committed_science_response_bytes: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NisarLiveRangeFailureObservationInput<'a> {
    pub(crate) stage: &'a str,
    pub(crate) start: u64,
    pub(crate) end_exclusive: u64,
    pub(crate) source_size_bytes: u64,
    pub(crate) disposition: &'a str,
    pub(crate) request_count: u64,
    pub(crate) http_status: Option<u16>,
    pub(crate) response_body_bytes: Option<u64>,
    pub(crate) validator_sha256: Option<&'a str>,
    pub(crate) failure_code: &'a str,
    pub(crate) redirect_occurred: bool,
    pub(crate) redirect_hop_index: Option<u8>,
    pub(crate) redirect_source_host_class: Option<&'a str>,
    pub(crate) redirect_destination_host_class: Option<&'a str>,
    pub(crate) redirect_source_path_class: Option<&'a str>,
    pub(crate) redirect_destination_path_class: Option<&'a str>,
    pub(crate) redirect_same_origin: Option<bool>,
    pub(crate) redirect_scheme_transition: Option<&'a str>,
    pub(crate) redirect_policy_result: Option<&'a str>,
    pub(crate) redirect_rejection_reason: Option<&'a str>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NisarLiveRangeObservationInput<'a> {
    pub(crate) stage: &'a str,
    pub(crate) start: u64,
    pub(crate) end_exclusive: u64,
    pub(crate) source_size_bytes: u64,
    pub(crate) request_count: u64,
    pub(crate) http_status: u16,
    pub(crate) response_body_bytes: u64,
    pub(crate) validator_sha256: &'a str,
}

#[cfg(test)]
type NisarSubsetV2AfterPlanningHook = Arc<dyn Fn(&WorkerControl) + Send + Sync + 'static>;
#[cfg(test)]
type NisarSubsetV2AfterScienceCommitHook =
    Arc<dyn Fn(usize, &WorkerControl) + Send + Sync + 'static>;

#[cfg(feature = "nisar-subset-live-acceptance")]
#[doc(hidden)]
pub type NisarSubsetV2BodyInterruptionHook =
    Arc<dyn Fn(u64, &WorkerControl) -> bool + Send + Sync + 'static>;

#[cfg(test)]
struct NisarSubsetV2PlanningFixtureRuntime {
    bootstrap: Arc<dyn NisarSubsetMetadataBootstrapV2>,
    planned: mpsc::Sender<Result<NisarSubsetPlanningCompleteV2, String>>,
    finish: Mutex<mpsc::Receiver<()>>,
}

#[cfg(feature = "nisar-subset-production")]
const NISAR_SUBSET_PROGRESS_EMIT_BYTES: u64 = 256 * 1024;
#[cfg(feature = "nisar-subset-production")]
const NISAR_SUBSET_PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(500);

#[cfg(feature = "nisar-subset-production")]
struct NisarSubsetTransferProgressReporter<'a> {
    task_id: String,
    item_id: String,
    last_published_at: Instant,
    last_rate_sample_at: Instant,
    last_rate_sample_bytes: u64,
    smoothed_bps: Option<f64>,
    observed_bytes: u64,
    last_published_bytes: u64,
    planned_total_bytes: Option<u64>,
    planning_bytes: u64,
    committed_science_bytes: u64,
    suppress_pre_seed_emit: bool,
    transfer_complete_published: bool,
    waiting_for_output_published: bool,
    sink: &'a mut dyn FnMut(DownloadItemProgress),
}

#[cfg(feature = "nisar-subset-production")]
impl<'a> NisarSubsetTransferProgressReporter<'a> {
    #[cfg_attr(not(test), allow(dead_code))]
    fn new(
        task_id: impl Into<String>,
        item_id: impl Into<String>,
        sink: &'a mut dyn FnMut(DownloadItemProgress),
    ) -> Self {
        Self::new_with_resume_guard(task_id, item_id, false, sink)
    }

    fn new_with_resume_guard(
        task_id: impl Into<String>,
        item_id: impl Into<String>,
        suppress_pre_seed_emit: bool,
        sink: &'a mut dyn FnMut(DownloadItemProgress),
    ) -> Self {
        let now = Instant::now();
        Self {
            task_id: task_id.into(),
            item_id: item_id.into(),
            last_published_at: now,
            last_rate_sample_at: now,
            last_rate_sample_bytes: 0,
            smoothed_bps: None,
            observed_bytes: 0,
            last_published_bytes: 0,
            planned_total_bytes: None,
            planning_bytes: 0,
            committed_science_bytes: 0,
            suppress_pre_seed_emit,
            transfer_complete_published: false,
            waiting_for_output_published: false,
            sink,
        }
    }

    fn observe(&mut self, delta: u64) {
        let next = self.observed_bytes.saturating_add(delta);
        self.observed_bytes = match self.planned_total_bytes {
            Some(total) if total > 0 => next.min(total),
            _ => next,
        };
        if self.suppress_pre_seed_emit {
            return;
        }
        let pending_bytes = self
            .observed_bytes
            .saturating_sub(self.last_published_bytes);
        if pending_bytes >= NISAR_SUBSET_PROGRESS_EMIT_BYTES
            || (pending_bytes > 0
                && self.last_published_at.elapsed() >= NISAR_SUBSET_PROGRESS_EMIT_INTERVAL)
        {
            self.publish();
        }
    }

    /// Seeds verified already-completed science range bytes from
    /// `science-checkpoint-v2.json` before publishing the first resumed
    /// progress update. Clears `suppress_pre_seed_emit`, aligns
    /// `last_rate_sample_bytes` to prevent a fake speed spike, clamps to
    /// `total_bytes`, and publishes immediately when `planned_execution_bytes > 0`.
    fn seed_resumed_bytes(&mut self, verified_completed_bytes: u64, planned_execution_bytes: u64) {
        self.suppress_pre_seed_emit = false;
        self.planning_bytes = self.observed_bytes;
        self.committed_science_bytes = verified_completed_bytes;
        let total_bytes = planned_execution_bytes.saturating_add(self.planning_bytes);
        if verified_completed_bytes > 0 {
            let seeded = self.planning_bytes.saturating_add(verified_completed_bytes);
            let clamped = if total_bytes > 0 {
                seeded.min(total_bytes)
            } else {
                seeded
            };
            self.observed_bytes = clamped;
            self.last_rate_sample_bytes = clamped;
            self.last_rate_sample_at = Instant::now();
            self.smoothed_bps = None;
            self.last_published_bytes = 0;
        }
        if total_bytes > 0 {
            self.report_planned_total_bytes(total_bytes);
        }
    }

    fn record_committed_science_bytes(&mut self, committed_science_bytes: u64) {
        self.committed_science_bytes = self.committed_science_bytes.max(committed_science_bytes);
    }

    /// On pause/error/cancel, publish ONLY durably checkpoint-committed bytes
    /// (planning bytes + verified/committed science range bytes), clamped to
    /// `planned_total_bytes`. Never flush uncommitted in-flight response body
    /// bytes so a subsequent resume never regresses below what pause showed.
    fn publish_committed_only(&mut self) {
        let committed = self
            .planning_bytes
            .saturating_add(self.committed_science_bytes);
        let clamped = match self.planned_total_bytes {
            Some(total) if total > 0 => committed.min(total),
            _ => committed,
        };
        self.observed_bytes = clamped;
        self.last_rate_sample_bytes = clamped;
        self.smoothed_bps = None;
        if self.suppress_pre_seed_emit {
            self.last_published_bytes = clamped;
            return;
        }
        if clamped == 0 && self.last_published_bytes == 0 {
            return;
        }
        self.publish_with(Some(0.0));
    }

    fn observe_science(
        &mut self,
        event: crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2,
    ) {
        match event {
            crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::Bytes(delta) => {
                self.observe(delta)
            }
            crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::Committed(total) => {
                self.record_committed_science_bytes(total)
            }
            crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::Stalled => {
                self.publish_with(Some(0.0));
            }
            crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::TransferComplete => {
                self.mark_transfer_complete()
            }
        }
    }

    fn flush(&mut self) {
        if self.suppress_pre_seed_emit {
            return;
        }
        if self.observed_bytes > self.last_published_bytes {
            self.publish();
        }
    }

    #[cfg(test)]
    fn observed_bytes(&self) -> u64 {
        self.observed_bytes
    }

    /// Science transfer is complete: no transfer is active any more. Publish
    /// one zero-rate row of this run's real bytes, once. Review 2026-10-17
    /// round 2, P2-2: the row carries no total, so no persisted total changes
    /// (a Completed result's total stays its bytes_written). Ordinary rows of
    /// this reporter always carry a positive average rate, so the Store groups
    /// this item as idle and the task card reads that as the output phase; the
    /// scheduler forwards the stop of a transfer at once.
    fn mark_transfer_complete(&mut self) {
        if self.transfer_complete_published {
            return;
        }
        self.transfer_complete_published = true;
        self.publish_with(Some(0.0));
    }

    /// Downloader enhancement D1: the writer waits for another writer of its
    /// artifact, for an earlier build writing in its directory or for an
    /// output slot. One zero-rate row whose status is queued (this run's
    /// bytes, no total) makes the Store count the item as waiting and the
    /// task card show 等待写出.
    fn mark_waiting_for_output(&mut self) {
        if self.waiting_for_output_published {
            return;
        }
        self.waiting_for_output_published = true;
        self.publish_row(DownloadItemStatus::Queued, Some(0.0));
    }

    /// The writer was admitted after waiting: the output phase row again.
    fn mark_output_admitted(&mut self) {
        if std::mem::take(&mut self.waiting_for_output_published) {
            self.publish_with(Some(0.0));
        }
    }

    fn publish(&mut self) {
        self.publish_with(None);
    }

    /// Truthful Range V2 progress: publish the planned SUBSET transfer bytes
    /// from the frozen plan as the item's total_bytes, so the Download
    /// Center never shows the full-scene archive size (tens of GB) on a
    /// Range V2 subset task. Published once immediately when the plan attaches,
    /// and retained on subsequent active transfer updates until completion.
    fn report_planned_total_bytes(&mut self, planned_bytes: u64) {
        if planned_bytes == 0 {
            return;
        }
        self.suppress_pre_seed_emit = false;
        self.planned_total_bytes = Some(planned_bytes);
        if self.observed_bytes > planned_bytes {
            self.observed_bytes = planned_bytes;
        }
        self.publish();
    }

    fn publish_with(&mut self, bytes_per_second: Option<f64>) {
        self.publish_row(DownloadItemStatus::Active, bytes_per_second);
    }

    fn publish_row(&mut self, status: DownloadItemStatus, bytes_per_second: Option<f64>) {
        let now = Instant::now();
        let computed_bps = if let Some(explicit) = bytes_per_second {
            if explicit <= 0.0 {
                self.smoothed_bps = None;
                self.last_rate_sample_at = now;
                self.last_rate_sample_bytes = self.observed_bytes;
            } else {
                self.smoothed_bps = Some(explicit);
                self.last_rate_sample_at = now;
                self.last_rate_sample_bytes = self.observed_bytes;
            }
            explicit
        } else {
            let sample_bytes = self
                .observed_bytes
                .saturating_sub(self.last_rate_sample_bytes);
            let sample_elapsed = now.saturating_duration_since(self.last_rate_sample_at);
            if sample_bytes > 0 {
                let (bps, reset_window) = crate::stream_health::sample_nisar_ewma_bps(
                    sample_bytes,
                    sample_elapsed,
                    self.smoothed_bps,
                );
                if reset_window {
                    self.smoothed_bps = Some(bps);
                    self.last_rate_sample_at = now;
                    self.last_rate_sample_bytes = self.observed_bytes;
                }
                bps
            } else {
                self.smoothed_bps.unwrap_or(0.0)
            }
        };
        let row_total_bytes =
            if status == DownloadItemStatus::Active && !self.transfer_complete_published {
                self.planned_total_bytes
            } else {
                None
            };
        (self.sink)(DownloadItemProgress {
            task_id: self.task_id.clone(),
            item_id: self.item_id.clone(),
            status,
            bytes_completed: self.observed_bytes,
            total_bytes: row_total_bytes,
            bytes_per_second: computed_bps,
            attempt: 1,
            updated_at: timestamp_now(),
        });
        self.last_published_bytes = self.observed_bytes;
        self.last_published_at = now;
    }
}

#[cfg(all(test, feature = "nisar-subset-production"))]
mod planned_bytes_tests {
    use super::*;

    #[test]
    fn planned_total_bytes_publishes_real_subset_estimate_before_transfer() {
        let mut rows = Vec::new();
        let planned = 158_000_000_u64;
        let mut sink = |row| rows.push(row);
        {
            let mut reporter = NisarSubsetTransferProgressReporter::new("task", "item", &mut sink);
            reporter.observe(1024 * 1024);
            reporter.report_planned_total_bytes(planned);
            reporter.observe(1024 * 1024);
            reporter.mark_transfer_complete();
        }
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].total_bytes, None);
        assert_eq!(rows[1].total_bytes, Some(planned));
        assert_eq!(rows[1].bytes_completed, 1024 * 1024);
        assert_eq!(rows[2].total_bytes, Some(planned));
        assert_eq!(rows[2].bytes_completed, 2 * 1024 * 1024);
        assert_eq!(rows[2].status, DownloadItemStatus::Active);
        assert_eq!(rows[3].total_bytes, None);
        assert_eq!(rows[3].bytes_per_second, 0.0);
    }

    #[test]
    fn resume_guard_suppresses_pre_seed_planning_emits_and_progresses_monotonically_to_total() {
        let rows = std::cell::RefCell::new(Vec::new());
        let planned_execution = 1_788_000_000_u64;
        let verified_checkpoint_bytes = 1_030_000_000_u64;
        let mut sink = |row| rows.borrow_mut().push(row);
        {
            let mut reporter = NisarSubsetTransferProgressReporter::new_with_resume_guard(
                "task-resume",
                "item-resume",
                true,
                &mut sink,
            );
            // Tiny planning-reopen reads MUST NOT overwrite persisted checkpoint bytes with KB!
            reporter.observe(512 * 1024);
            reporter.observe(256 * 1024);
            reporter.flush();
            assert!(
                rows.borrow().is_empty(),
                "pre-seed planning emits must stay suppressed on resume"
            );

            // Seed verified bytes from science-checkpoint-v2.json.
            reporter.seed_resumed_bytes(verified_checkpoint_bytes, planned_execution);
            let expected_planning = 768 * 1024_u64;
            let expected_total = planned_execution + expected_planning;
            {
                let snap = rows.borrow();
                assert_eq!(snap.len(), 1);
                assert_eq!(
                    snap[0].bytes_completed,
                    verified_checkpoint_bytes + expected_planning
                );
                assert_eq!(snap[0].total_bytes, Some(expected_total));
                // Must NOT report a fake multi-GB/s spike from resumed checkpoint bytes!
                assert_eq!(snap[0].bytes_per_second, 0.0);
            }

            // Subsequent new bytes advance monotonically from seeded bytes and clamp to total.
            reporter.observe(200_000_000);
            reporter.observe(900_000_000);
            reporter.flush();
            let snap = rows.borrow();
            assert!(snap.len() >= 2);
            assert!(snap[1].bytes_completed > snap[0].bytes_completed);
            let last = snap.last().unwrap();
            assert_eq!(last.bytes_completed, expected_total);
            assert_eq!(last.total_bytes, Some(expected_total));
            assert!(snap
                .windows(2)
                .all(|w| w[0].bytes_completed <= w[1].bytes_completed));
        }
    }

    #[test]
    fn publish_committed_only_drops_uncommitted_inflight_bytes_on_pause_or_error() {
        let rows = std::cell::RefCell::new(Vec::new());
        let planned_execution = 2_000_000_000_u64;
        let verified_checkpoint = 500_000_000_u64;
        let mut sink = |row| rows.borrow_mut().push(row);
        {
            let mut reporter = NisarSubsetTransferProgressReporter::new_with_resume_guard(
                "task-commit",
                "item-commit",
                true,
                &mut sink,
            );
            reporter.observe(100_000);
            reporter.seed_resumed_bytes(verified_checkpoint, planned_execution);

            // Simulate uncommitted in-flight body reads that have NOT hit checkpoint commit yet.
            reporter.observe(300_000_000);
            // Only 100 MB more actually reached durable checkpoint commit.
            reporter.record_committed_science_bytes(verified_checkpoint + 100_000_000);
            // Pause/error path MUST snap back to committed bytes, NOT uncommitted 800 MB.
            reporter.publish_committed_only();

            let last = rows.borrow().last().unwrap().clone();
            assert_eq!(
                last.bytes_completed,
                100_000 + verified_checkpoint + 100_000_000
            );
            assert_eq!(last.bytes_per_second, 0.0);
            assert_eq!(reporter.observed_bytes(), last.bytes_completed);
        }
    }

    #[test]
    fn publish_committed_only_resets_zero_commit_inflight_bytes() {
        let rows = std::cell::RefCell::new(Vec::new());
        let planned_execution = 1_000_000_000_u64;
        let mut sink = |row| rows.borrow_mut().push(row);
        {
            let mut reporter = NisarSubsetTransferProgressReporter::new_with_resume_guard(
                "task-zero-commit",
                "item-zero-commit",
                true,
                &mut sink,
            );
            reporter.seed_resumed_bytes(0, planned_execution);
            // Uncommitted in-flight bytes cross emit threshold and get published.
            reporter.observe(NISAR_SUBSET_PROGRESS_EMIT_BYTES + 12_345);
            assert!(reporter.observed_bytes() > 0);
            let emitted_before_pause = rows.borrow().last().unwrap().bytes_completed;
            assert!(emitted_before_pause > 0);

            // Pause/error before ANY range commits must drop observed bytes back to 0
            // and publish 0 B at 0 B/s so resume never appears to regress.
            reporter.publish_committed_only();
            assert_eq!(reporter.observed_bytes(), 0);
            let last = rows.borrow().last().unwrap().clone();
            assert_eq!(last.bytes_completed, 0);
            assert_eq!(last.bytes_per_second, 0.0);
        }

        // Also cover coalesced Committed event arriving before pause/error.
        let rows2 = std::cell::RefCell::new(Vec::new());
        let mut sink2 = |row| rows2.borrow_mut().push(row);
        {
            let mut reporter = NisarSubsetTransferProgressReporter::new_with_resume_guard(
                "task-coalesced-commit",
                "item-coalesced-commit",
                true,
                &mut sink2,
            );
            reporter.seed_resumed_bytes(0, 500_000);
            reporter.observe_science(
                crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::Bytes(400_000),
            );
            reporter.observe_science(
                crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::Committed(
                    250_000,
                ),
            );
            reporter.publish_committed_only();
            assert_eq!(reporter.observed_bytes(), 250_000);
            let last = rows2.borrow().last().unwrap().clone();
            assert_eq!(last.bytes_completed, 250_000);
            assert_eq!(last.bytes_per_second, 0.0);
        }
    }
}

#[cfg(test)]
type NisarSubsetV2ScienceRetryBackoff = Arc<dyn Fn(u32, Option<u16>) -> Duration + Send + Sync>;

#[derive(Default)]
struct BurstSessionState {
    ready: bool,
    establishing: bool,
    epoch: u64,
}

#[derive(Default)]
struct BurstSessionGate {
    state: Mutex<BurstSessionState>,
    cv: std::sync::Condvar,
}

impl BurstSessionGate {
    fn ensure_cancellable(
        &self,
        transfer: &HttpTransfer,
        credential: &TransferAuth,
        endpoints: &BurstAuthEndpoints,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), BurstSessionError> {
        const WAIT_SLICE: Duration = Duration::from_millis(50);
        let epoch = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            loop {
                if state.ready {
                    if transfer.has_burst_session_cookie(endpoints) {
                        return Ok(());
                    }
                    state.ready = false;
                }
                if cancelled() {
                    return Err(BurstSessionError::Remote);
                }
                if !state.establishing {
                    state.establishing = true;
                    break state.epoch;
                }
                state = self
                    .cv
                    .wait_timeout(state, WAIT_SLICE)
                    .unwrap_or_else(|err| err.into_inner())
                    .0;
            }
        };
        struct ResetEstablishing<'a> {
            state: &'a Mutex<BurstSessionState>,
            cv: &'a std::sync::Condvar,
            done: bool,
        }
        impl Drop for ResetEstablishing<'_> {
            fn drop(&mut self) {
                if !self.done {
                    let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
                    state.establishing = false;
                    self.cv.notify_all();
                }
            }
        }
        let mut guard = ResetEstablishing {
            state: &self.state,
            cv: &self.cv,
            done: false,
        };
        let established =
            transfer.establish_burst_session_cancellable(credential, endpoints, cancelled);
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        state.establishing = false;
        guard.done = true;
        match established {
            Ok(()) if state.epoch == epoch => {
                state.ready = true;
                self.cv.notify_all();
                Ok(())
            }
            Ok(()) => {
                self.cv.notify_all();
                Err(BurstSessionError::Remote)
            }
            Err(error) => {
                self.cv.notify_all();
                Err(error)
            }
        }
    }

    fn invalidate(&self) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        state.ready = false;
        state.epoch = state.epoch.wrapping_add(1);
        self.cv.notify_all();
    }
}

pub struct ProductionDownloadWorker {
    asf: std::sync::RwLock<AsfHttpClient>,
    orbit: std::sync::RwLock<OrbitHttpClient>,
    /// Existing ASF/Orbit system-route transfer. It remains unchanged when a
    /// CDSE session is attached with an explicit diagnostic route.
    transfer: Arc<HttpTransfer>,
    cdse_transfer: Option<Arc<HttpTransfer>>,
    bhoonidhi_transfer: Option<Arc<HttpTransfer>>,
    usgs_transfer: Option<Arc<HttpTransfer>>,
    /// Reviewed Planetary Computer blob payloads use one direct data-plane
    /// client. Control-plane STAC/SAS requests remain owned by their provider
    /// clients and keep the configured/system network route.
    mpc_transfer: Arc<HttpTransfer>,
    transfer_options: TransferOptions,
    burst_session_gate: Arc<BurstSessionGate>,
    shadow: Option<Arc<ResolverShadowRuntime>>,
    resolver_runtime: Arc<std::sync::RwLock<ResolverExecutionRuntime>>,
    pending_resolver_policies: Arc<Mutex<Option<insar_core::ChannelProxyPolicies>>>,
    zero_speed_bodies: Mutex<std::collections::HashSet<(String, String, u32)>>,
    transfer_backends: TransferBackendSelector,
    admission: Arc<TransferAdmissionController>,
    bhoonidhi_admission: Arc<TransferAdmissionController>,
    destination_lease: Arc<DestinationLeaseController>,
    /// Process-wide output slots of the NISAR V2 writer, separate from the
    /// network admission above (downloader enhancement D1).
    #[cfg(feature = "nisar-subset-production")]
    nisar_writer_output_slots: Arc<crate::nisar_writer_admission_v2::NisarWriterOutputSlotsV2>,
    transfer_activity: Arc<TaskTransferActivityRegistry>,
    burst_prewarm: Arc<BurstPrewarmCoordinator>,
    #[cfg(test)]
    nisar_subset_v2_planning_fixture: Option<NisarSubsetV2PlanningFixtureRuntime>,
    #[cfg(test)]
    nisar_subset_v2_after_planning_hook: Option<NisarSubsetV2AfterPlanningHook>,
    #[cfg(test)]
    nisar_subset_v2_after_science_commit_hook: Option<NisarSubsetV2AfterScienceCommitHook>,
    #[cfg(test)]
    nisar_subset_v2_science_retry_backoff: Option<NisarSubsetV2ScienceRetryBackoff>,
    #[cfg(test)]
    nisar_subset_v2_parallel_workers_for_test: Option<usize>,
    #[cfg(test)]
    nisar_subset_v2_writer_failpoint: Option<WriterFailpointV2>,
    /// A shorter long-wait threshold of the NISAR V2 writer (tests only).
    #[cfg(test)]
    nisar_writer_long_wait_after: Option<Duration>,
    #[cfg(test)]
    bypass_earthdata_auth_for_test: bool,
    #[cfg(test)]
    allow_loopback_frozen_url_for_test: bool,
    #[cfg(feature = "nisar-subset-production")]
    live_evidence: Option<Arc<NisarLiveAcceptanceEvidenceSink>>,
    #[cfg(feature = "nisar-subset-live-acceptance")]
    nisar_isce3_geometry_gate: Option<NisarIsce3LiveGeometryGateV1>,
    #[cfg(feature = "nisar-subset-live-acceptance")]
    nisar_subset_v2_body_interruption_hook: Option<NisarSubsetV2BodyInterruptionHook>,
}

impl ProductionDownloadWorker {
    pub fn new(options: TransferOptions) -> Result<Self, ProductionWorkerError> {
        let runtime = ResolverExecutionRuntime::production()
            .map_err(|_| ProductionWorkerError::ResolverRuntime)?;
        Self::new_with_runtime(options, runtime, None)
    }

    /// Constructs a worker around one caller-owned CDSE session. The chosen
    /// route is frozen into the CDSE transfer at construction time, so an
    /// in-flight transfer cannot change route when future settings change.
    pub fn new_with_cdse_session(
        options: TransferOptions,
        cdse_session: Arc<CdseOAuthSession>,
        network_policy: ProviderNetworkPolicy,
    ) -> Result<Self, ProductionWorkerError> {
        let runtime =
            ResolverExecutionRuntime::production_with_cdse_session(cdse_session, network_policy)
                .map_err(|_| ProductionWorkerError::ResolverRuntime)?;
        let cdse_transfer = Arc::new(
            CdseNetworkFoundation::new(network_policy)
                .archive_runtime()
                .transfer(options)
                .map_err(|_| ProductionWorkerError::TransferClient)?,
        );
        Self::new_with_runtime(options, runtime, Some(cdse_transfer))
    }

    /// Construct one worker around the caller-owned CDSE and USGS sessions.
    /// The same USGS session is used for catalogue, option discovery, and
    /// just-in-time bundle resolution by the application runtime.
    pub fn new_with_cdse_and_usgs_sessions(
        options: TransferOptions,
        cdse_session: Arc<CdseOAuthSession>,
        network_policy: ProviderNetworkPolicy,
        usgs_session: Arc<UsgsM2mSession>,
    ) -> Result<Self, ProductionWorkerError> {
        let usgs_network_policy = usgs_session.network_policy();
        let runtime = ResolverExecutionRuntime::production_with_cdse_and_usgs_sessions(
            cdse_session,
            network_policy,
            usgs_session,
        )
        .map_err(|_| ProductionWorkerError::ResolverRuntime)?;
        let cdse_transfer = Arc::new(
            CdseNetworkFoundation::new(network_policy)
                .archive_runtime()
                .transfer(options)
                .map_err(|_| ProductionWorkerError::TransferClient)?,
        );
        let mut worker = Self::new_with_runtime(options, runtime, Some(cdse_transfer))?;
        worker.usgs_transfer = Some(Arc::new(
            HttpTransfer::new_with_proxy_policy(options, usgs_network_policy.route())
                .map_err(|_| ProductionWorkerError::TransferClient)?,
        ));
        Ok(worker)
    }

    /// Construct the desktop production worker around caller-owned CDSE and
    /// Bhoonidhi sessions. Both catalogue and resolver paths retain the same
    /// process-owned Bhoonidhi session and admission controller.
    pub fn new_with_cdse_and_bhoonidhi_sessions(
        options: TransferOptions,
        cdse_session: Arc<CdseOAuthSession>,
        network_policy: ProviderNetworkPolicy,
        bhoonidhi_session: Arc<BhoonidhiSession>,
        probe_timeout: Duration,
        bhoonidhi_admission: Arc<TransferAdmissionController>,
    ) -> Result<Self, ProductionWorkerError> {
        let bhoonidhi_policy = bhoonidhi_session.network_policy();
        let runtime = ResolverExecutionRuntime::production_with_cdse_and_bhoonidhi_sessions(
            Arc::clone(&cdse_session),
            network_policy,
            bhoonidhi_session,
            probe_timeout,
        )
        .map_err(|_| ProductionWorkerError::ResolverRuntime)?;
        let cdse_transfer = Arc::new(
            CdseNetworkFoundation::new(network_policy)
                .archive_runtime()
                .transfer(options)
                .map_err(|_| ProductionWorkerError::TransferClient)?,
        );
        let mut worker = Self::new_with_runtime(options, runtime, Some(cdse_transfer))?;
        worker.set_ordinary_network_policy(network_policy)?;
        worker.bhoonidhi_transfer = Some(Arc::new(
            HttpTransfer::new_with_proxy_policy(options, bhoonidhi_policy.route())
                .map_err(|_| ProductionWorkerError::TransferClient)?,
        ));
        worker.bhoonidhi_admission = bhoonidhi_admission;
        Ok(worker)
    }

    /// Construct the worker with the one provider instance shared with the
    /// catalogue router. This preserves one lazy-login gate across both paths.
    pub fn new_with_cdse_and_bhoonidhi_provider(
        options: TransferOptions,
        cdse_session: Arc<CdseOAuthSession>,
        network_policy: ProviderNetworkPolicy,
        bhoonidhi_session: Arc<BhoonidhiSession>,
        bhoonidhi_provider: Arc<BhoonidhiSessionTokenProvider>,
        probe_timeout: Duration,
        bhoonidhi_admission: Arc<TransferAdmissionController>,
    ) -> Result<Self, ProductionWorkerError> {
        let bhoonidhi_policy = bhoonidhi_session.network_policy();
        let runtime = ResolverExecutionRuntime::production_with_cdse_and_bhoonidhi_provider(
            Arc::clone(&cdse_session),
            network_policy,
            bhoonidhi_session,
            bhoonidhi_provider,
            probe_timeout,
        )
        .map_err(|_| ProductionWorkerError::ResolverRuntime)?;
        let cdse_transfer = Arc::new(
            CdseNetworkFoundation::new(network_policy)
                .archive_runtime()
                .transfer(options)
                .map_err(|_| ProductionWorkerError::TransferClient)?,
        );
        let mut worker = Self::new_with_runtime(options, runtime, Some(cdse_transfer))?;
        worker.set_ordinary_network_policy(network_policy)?;
        worker.bhoonidhi_transfer = Some(Arc::new(
            HttpTransfer::new_with_proxy_policy(options, bhoonidhi_policy.route())
                .map_err(|_| ProductionWorkerError::TransferClient)?,
        ));
        worker.bhoonidhi_admission = bhoonidhi_admission;
        Ok(worker)
    }

    /// Construct the exact Bhoonidhi S-RSLC production worker around the
    /// process-owned session shared with catalogue search.
    pub fn new_with_bhoonidhi_session(
        options: TransferOptions,
        bhoonidhi_session: Arc<BhoonidhiSession>,
        probe_timeout: Duration,
        bhoonidhi_admission: Arc<TransferAdmissionController>,
    ) -> Result<Self, ProductionWorkerError> {
        let bhoonidhi_policy = bhoonidhi_session.network_policy();
        let runtime = ResolverExecutionRuntime::production_with_bhoonidhi_session(
            bhoonidhi_session,
            probe_timeout,
        )
        .map_err(|_| ProductionWorkerError::ResolverRuntime)?;
        let mut worker = Self::new_with_runtime(options, runtime, None)?;
        worker.bhoonidhi_transfer = Some(Arc::new(
            HttpTransfer::new_with_proxy_policy(options, bhoonidhi_policy.route())
                .map_err(|_| ProductionWorkerError::TransferClient)?,
        ));
        worker.bhoonidhi_admission = bhoonidhi_admission;
        Ok(worker)
    }

    /// Construct the normal worker with one caller-owned USGS session.
    /// Generic ASF/Orbit transfers retain the System route; USGS data-plane
    /// requests use the route frozen into the injected USGS session.
    pub fn new_with_usgs_session(
        options: TransferOptions,
        usgs_session: Arc<UsgsM2mSession>,
    ) -> Result<Self, ProductionWorkerError> {
        let usgs_network_policy = usgs_session.network_policy();
        let runtime = ResolverExecutionRuntime::production_with_usgs_session(usgs_session)
            .map_err(|_| ProductionWorkerError::ResolverRuntime)?;
        let mut worker = Self::new_with_runtime(options, runtime, None)?;
        worker.usgs_transfer = Some(Arc::new(
            HttpTransfer::new_with_proxy_policy(options, usgs_network_policy.route())
                .map_err(|_| ProductionWorkerError::TransferClient)?,
        ));
        Ok(worker)
    }

    fn new_with_runtime(
        options: TransferOptions,
        resolver_runtime: ResolverExecutionRuntime,
        cdse_transfer: Option<Arc<HttpTransfer>>,
    ) -> Result<Self, ProductionWorkerError> {
        let transfer = Arc::new(
            HttpTransfer::new(options).map_err(|_| ProductionWorkerError::TransferClient)?,
        );
        let mpc_transfer = Arc::new(
            HttpTransfer::new_with_proxy_policy(options, ProxyPolicy::Direct)
                .map_err(|_| ProductionWorkerError::TransferClient)?,
        );
        let native_backend: Arc<dyn TransferBackend> = transfer.clone();
        Ok(Self {
            asf: std::sync::RwLock::new(
                AsfHttpClient::production().map_err(|_| ProductionWorkerError::AsfClient)?,
            ),
            orbit: std::sync::RwLock::new(
                OrbitHttpClient::production().map_err(|_| ProductionWorkerError::OrbitClient)?,
            ),
            transfer,
            cdse_transfer,
            bhoonidhi_transfer: None,
            usgs_transfer: None,
            mpc_transfer,
            transfer_options: options,
            burst_session_gate: Arc::new(BurstSessionGate::default()),
            shadow: None,
            resolver_runtime: Arc::new(std::sync::RwLock::new(resolver_runtime)),
            pending_resolver_policies: Arc::new(Mutex::new(None)),
            zero_speed_bodies: Mutex::new(std::collections::HashSet::new()),
            transfer_backends: TransferBackendSelector::native(native_backend),
            admission: TransferAdmissionController::compatibility(),
            bhoonidhi_admission: TransferAdmissionController::compatibility(),
            destination_lease: DestinationLeaseController::new(),
            // Downloader enhancement D1b: EOSTAGE_NISAR_WRITER_SLOTS (1 to 8,
            // default 1) configures how many NISAR writers produce output at once.
            #[cfg(feature = "nisar-subset-production")]
            nisar_writer_output_slots:
                crate::nisar_writer_admission_v2::nisar_writer_output_slots_from_environment(),
            transfer_activity: Arc::new(TaskTransferActivityRegistry::default()),
            burst_prewarm: Arc::new(BurstPrewarmCoordinator::new()),
            #[cfg(test)]
            nisar_subset_v2_planning_fixture: None,
            #[cfg(test)]
            nisar_subset_v2_after_planning_hook: None,
            #[cfg(test)]
            nisar_subset_v2_after_science_commit_hook: None,
            #[cfg(test)]
            nisar_subset_v2_science_retry_backoff: None,
            #[cfg(test)]
            nisar_subset_v2_parallel_workers_for_test: None,
            #[cfg(test)]
            nisar_subset_v2_writer_failpoint: None,
            #[cfg(test)]
            nisar_writer_long_wait_after: None,
            #[cfg(test)]
            bypass_earthdata_auth_for_test: false,
            #[cfg(test)]
            allow_loopback_frozen_url_for_test: false,
            #[cfg(feature = "nisar-subset-production")]
            live_evidence: None,
            #[cfg(feature = "nisar-subset-live-acceptance")]
            nisar_isce3_geometry_gate: None,
            #[cfg(feature = "nisar-subset-live-acceptance")]
            nisar_subset_v2_body_interruption_hook: None,
        })
    }

    /// Configure per-channel outbound proxy policies across all provider clients
    /// and transfers owned by this worker.
    pub fn with_channel_proxy_policies(
        self,
        policies: insar_core::ChannelProxyPolicies,
    ) -> Result<Self, ProductionWorkerError> {
        self.transfer.set_proxy_policy(policies.earthdata.route());
        self.mpc_transfer.set_proxy_policy(policies.mpc.route());
        if let Some(transfer) = self.cdse_transfer.as_ref() {
            transfer.set_proxy_policy(policies.cdse.route());
        }
        if let Some(transfer) = self.bhoonidhi_transfer.as_ref() {
            transfer.set_proxy_policy(policies.bhoonidhi.route());
        }
        if let Some(transfer) = self.usgs_transfer.as_ref() {
            transfer.set_proxy_policy(policies.usgs_m2m.route());
        }
        *self.asf.write().unwrap_or_else(|e| e.into_inner()) =
            AsfHttpClient::production_with_network_policy(policies.earthdata)
                .map_err(|_| ProductionWorkerError::AsfClient)?;
        *self.orbit.write().unwrap_or_else(|e| e.into_inner()) =
            OrbitHttpClient::production_with_network_policy(policies.earthdata)
                .map_err(|_| ProductionWorkerError::OrbitClient)?;
        let _ = self
            .resolver_runtime
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .refresh_channel_proxy_policies(policies);
        Ok(self)
    }

    /// Ordinary ASF/Orbit control requests and ASF/Orbit/MPC file transfer all
    /// follow the saved ordinary route; Bhoonidhi, CDSE and USGS own theirs.
    fn set_ordinary_network_policy(
        &mut self,
        network_policy: ProviderNetworkPolicy,
    ) -> Result<(), ProductionWorkerError> {
        let policy = network_policy.route();
        // Mutate the shared transfer in place: workers already executing hold
        // this Arc and must see the new route on their next Range request.
        self.transfer.set_proxy_policy(policy);
        self.mpc_transfer.set_proxy_policy(policy);
        *self.asf.write().unwrap_or_else(|e| e.into_inner()) =
            AsfHttpClient::production_with_network_policy(network_policy)
                .map_err(|_| ProductionWorkerError::AsfClient)?;
        *self.orbit.write().unwrap_or_else(|e| e.into_inner()) =
            OrbitHttpClient::production_with_network_policy(network_policy)
                .map_err(|_| ProductionWorkerError::OrbitClient)?;
        Ok(())
    }

    #[doc(hidden)]
    pub fn with_shadow_runtime(mut self, runtime: Arc<ResolverShadowRuntime>) -> Self {
        self.shadow = Some(runtime);
        self
    }

    #[doc(hidden)]
    pub fn shadow_runtime_enabled(&self) -> bool {
        self.shadow.is_some()
    }

    /// Startup composition with the application's official archive session.
    pub fn with_usgs_session(
        mut self,
        session: Arc<UsgsM2mSession>,
    ) -> Result<Self, ProductionWorkerError> {
        let route = session.network_policy().route();
        let usgs_transfer = Arc::new(
            HttpTransfer::new_with_proxy_policy(self.transfer_options, route)
                .map_err(|_| ProductionWorkerError::TransferClient)?,
        );
        self.resolver_runtime
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .install_usgs_session(session)
            .map_err(|_| ProductionWorkerError::ResolverRuntime)?;
        self.usgs_transfer = Some(usgs_transfer);
        Ok(self)
    }

    fn apply_pending_resolver_policy(&self) {
        let mut pending = self
            .pending_resolver_policies
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(policies) = pending.take() else {
            return;
        };
        if let Ok(mut runtime) = self.resolver_runtime.try_write() {
            let _ = runtime.refresh_channel_proxy_policies(policies);
        } else {
            *pending = Some(policies);
        }
    }

    fn resolver_runtime_for_use(&self) -> std::sync::RwLockReadGuard<'_, ResolverExecutionRuntime> {
        self.apply_pending_resolver_policy();
        self.resolver_runtime
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn resolver_runtime_ready(&self) -> bool {
        self.resolver_runtime_for_use().is_ready()
    }

    #[doc(hidden)]
    pub fn shares_usgs_session(&self, session: &Arc<UsgsM2mSession>) -> bool {
        self.resolver_runtime_for_use().shares_usgs_session(session)
    }

    #[doc(hidden)]
    pub fn shares_bhoonidhi_session(&self, session: &Arc<BhoonidhiSession>) -> bool {
        self.resolver_runtime_for_use()
            .shares_bhoonidhi_session(session)
    }

    #[doc(hidden)]
    pub fn shares_bhoonidhi_transfer_admission(
        &self,
        admission: &Arc<TransferAdmissionController>,
    ) -> bool {
        Arc::ptr_eq(&self.bhoonidhi_admission, admission)
    }

    #[doc(hidden)]
    pub fn bhoonidhi_transfer_admission(&self) -> Option<Arc<TransferAdmissionController>> {
        Some(Arc::clone(&self.bhoonidhi_admission))
    }

    #[doc(hidden)]
    pub fn with_resolver_runtime_and_transfer(
        mut self,
        runtime: ResolverExecutionRuntime,
        transfer: Arc<dyn TransferBackend>,
    ) -> Self {
        *self
            .resolver_runtime
            .write()
            .unwrap_or_else(|e| e.into_inner()) = runtime;
        self.cdse_transfer = None;
        self.transfer_backends =
            TransferBackendSelector::with_preferred_for_test(self.transfer.clone(), transfer);
        self
    }

    #[doc(hidden)]
    pub fn with_resolver_runtime_and_backends_for_test(
        mut self,
        runtime: ResolverExecutionRuntime,
        native: Arc<dyn TransferBackend>,
        preferred: Arc<dyn TransferBackend>,
    ) -> Self {
        *self
            .resolver_runtime
            .write()
            .unwrap_or_else(|e| e.into_inner()) = runtime;
        self.cdse_transfer = None;
        self.transfer_backends =
            TransferBackendSelector::with_preferred_for_test(native, preferred);
        self
    }

    #[doc(hidden)]
    pub fn with_transfer_admission_controller_for_test(
        mut self,
        admission: Arc<TransferAdmissionController>,
    ) -> Self {
        self.admission = admission;
        self
    }

    #[doc(hidden)]
    pub fn with_bhoonidhi_transfer_admission_controller_for_test(
        mut self,
        admission: Arc<TransferAdmissionController>,
    ) -> Self {
        self.bhoonidhi_admission = admission;
        self
    }

    #[doc(hidden)]
    pub fn with_destination_lease_controller_for_test(
        mut self,
        destination_lease: Arc<DestinationLeaseController>,
    ) -> Self {
        self.destination_lease = destination_lease;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_nisar_subset_v2_http_for_test(
        mut self,
        transfer: Arc<HttpTransfer>,
    ) -> Self {
        self.transfer = Arc::clone(&transfer);
        self.bhoonidhi_transfer = Some(transfer);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_nisar_subset_v2_after_planning_hook_for_test(
        mut self,
        hook: NisarSubsetV2AfterPlanningHook,
    ) -> Self {
        self.nisar_subset_v2_after_planning_hook = Some(hook);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_nisar_subset_v2_science_retry_backoff_for_test(
        mut self,
        backoff: NisarSubsetV2ScienceRetryBackoff,
    ) -> Self {
        self.nisar_subset_v2_science_retry_backoff = Some(backoff);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_nisar_subset_v2_parallel_workers_for_test(mut self, workers: usize) -> Self {
        self.nisar_subset_v2_parallel_workers_for_test = Some(workers);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_nisar_subset_v2_after_science_commit_hook_for_test(
        mut self,
        hook: NisarSubsetV2AfterScienceCommitHook,
    ) -> Self {
        self.nisar_subset_v2_after_science_commit_hook = Some(hook);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_nisar_subset_v2_writer_failpoint_for_test(
        mut self,
        failpoint: WriterFailpointV2,
    ) -> Self {
        self.nisar_subset_v2_writer_failpoint = Some(failpoint);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_nisar_writer_long_wait_after_for_test(
        mut self,
        threshold: Duration,
    ) -> Self {
        self.nisar_writer_long_wait_after = Some(threshold);
        self
    }

    /// The worker's NISAR V2 output slots, so a test can hold one as another
    /// writer would.
    #[cfg(test)]
    pub(crate) fn nisar_writer_output_slots_for_test(
        &self,
    ) -> Arc<crate::nisar_writer_admission_v2::NisarWriterOutputSlotsV2> {
        Arc::clone(&self.nisar_writer_output_slots)
    }

    #[cfg(feature = "nisar-subset-live-acceptance")]
    #[doc(hidden)]
    pub fn with_nisar_live_evidence_sink_for_acceptance(
        mut self,
        sink: Arc<NisarLiveAcceptanceEvidenceSink>,
    ) -> Self {
        self.live_evidence = Some(sink);
        self
    }

    #[cfg(feature = "nisar-subset-live-acceptance")]
    #[doc(hidden)]
    pub fn with_nisar_isce3_geometry_gate_for_acceptance(
        mut self,
        gate: NisarIsce3LiveGeometryGateV1,
    ) -> Self {
        self.nisar_isce3_geometry_gate = Some(gate);
        self
    }

    #[cfg(feature = "nisar-subset-live-acceptance")]
    #[doc(hidden)]
    pub fn with_nisar_subset_v2_body_interruption_hook_for_acceptance(
        mut self,
        hook: NisarSubsetV2BodyInterruptionHook,
    ) -> Self {
        self.nisar_subset_v2_body_interruption_hook = Some(hook);
        self
    }

    /// Phase 2C.1 internal fixture seam. The actual ProductionDownloadWorker is
    /// scheduled and executes the same planner/Store authority handshake, while
    /// a bounded test gate supplies the otherwise-unrepresentable post-planning
    /// terminal transition.
    #[cfg(test)]
    pub(crate) fn with_nisar_subset_v2_planning_fixture(
        mut self,
        bootstrap: Arc<dyn NisarSubsetMetadataBootstrapV2>,
        planned: mpsc::Sender<Result<NisarSubsetPlanningCompleteV2, String>>,
        finish: mpsc::Receiver<()>,
    ) -> Self {
        self.nisar_subset_v2_planning_fixture = Some(NisarSubsetV2PlanningFixtureRuntime {
            bootstrap,
            planned,
            finish: Mutex::new(finish),
        });
        self
    }

    /// Selects the HTTP transfer client owning the route for the NISAR V2 subset
    /// provider (`bhoonidhi_transfer` for Bhoonidhi, `transfer` for Earthdata).
    #[cfg_attr(not(feature = "nisar-subset-production"), allow(dead_code))]
    fn nisar_subset_transfer(&self, provider_id: &str) -> Arc<HttpTransfer> {
        if provider_id == insar_provider::catalog::BHOONIDHI_PROVIDER_ID {
            if let Some(transfer) = self.bhoonidhi_transfer.as_ref() {
                return Arc::clone(transfer);
            }
        }
        Arc::clone(&self.transfer)
    }

    #[cfg(feature = "nisar-subset-production")]
    fn execute_nisar_subset_v2(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        authority: &NisarExecutionPlanFreezeAuthority,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        let evidence = self.live_evidence.as_deref();
        if let Some(evidence) = evidence {
            if evidence.mark_running().is_err() {
                let (code, reason_zh, retryable) = nisar_live_evidence_write_failure();
                let _ = evidence.record_failure(code);
                return failure_result(
                    &work,
                    work.task.output_root.clone(),
                    code,
                    reason_zh,
                    retryable,
                );
            }
        }
        let work_for_evidence_failure = work.clone();
        let result = self.execute_nisar_subset_v2_inner(work, control, authority, progress);
        if let Some(evidence) = evidence {
            if result.outcome == DownloadOutcome::Completed && result.failure.is_none() {
                if evidence.finish_pass().is_err() {
                    let (code, reason_zh, retryable) = nisar_live_evidence_write_failure();
                    let _ = evidence.record_failure(code);
                    return failure_result(
                        &work_for_evidence_failure,
                        result.destination,
                        code,
                        reason_zh,
                        retryable,
                    );
                }
            } else if let Some(failure) = result.failure.as_ref() {
                if evidence.finish_failure(&failure.code).is_err() {
                    let (code, reason_zh, retryable) = nisar_live_evidence_write_failure();
                    let _ = evidence.record_failure(code);
                    return failure_result(
                        &work_for_evidence_failure,
                        result.destination,
                        code,
                        reason_zh,
                        retryable,
                    );
                }
            }
        }
        result
    }

    #[cfg(feature = "nisar-subset-production")]
    fn execute_nisar_subset_v2_inner(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        authority: &NisarExecutionPlanFreezeAuthority,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        let workspace_root = nisar_subset_v2_recovery_workspace_root(&work);
        let output_root = work.task.output_root.clone();
        let cleanup_control = control.clone();
        let mut result = self.execute_nisar_subset_v2_body(work, control, authority, progress);
        finalize_nisar_subset_v2_outcome_and_cleanup(
            &mut result,
            &cleanup_control,
            &workspace_root,
            &output_root,
        );
        result
    }

    #[cfg(feature = "nisar-subset-production")]
    fn execute_nisar_subset_v2_body(
        &self,
        mut work: DownloadWork,
        control: WorkerControl,
        authority: &NisarExecutionPlanFreezeAuthority,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        let destination = work.task.output_root.clone();
        crate::nisar_planning_v2::clear_last_combined_budget_diagnostic();
        let archived_recovery = match authority.load_archived_recovery_v2(
            &work.task.task_id,
            &work.item.item_id,
            &control,
        ) {
            Ok(proof) => proof,
            Err(crate::scheduler::NisarExecutionAnchorAuthorityError::ExecutionStopped) => {
                return nisar_v2_stopped_result(&work, destination, &control)
            }
            Err(crate::scheduler::NisarExecutionAnchorAuthorityError::CoordinatorUnavailable) => {
                return failure_result(
                    &work,
                    destination,
                    "NISAR_SUBSET_V2_COORDINATOR_UNAVAILABLE",
                    "NISAR V2 Store execution-anchor authority is unavailable.",
                    false,
                )
            }
            Err(crate::scheduler::NisarExecutionAnchorAuthorityError::Store(_)) => {
                return failure_result(
                    &work,
                    destination,
                    "NISAR_SUBSET_V2_ARCHIVED_RECOVERY_INVALID",
                    "归档恢复来源校验失败；原 checkpoint 保持不变。",
                    false,
                )
            }
        };
        let stored_science_anchor = match authority.load_execution_anchor_v2(
            &work.task.task_id,
            &work.item.item_id,
            insar_store::NISAR_SUBSET_SCIENCE_CHECKPOINT_ANCHOR_V2_KIND,
            &control,
        ) {
            Ok(anchor) => anchor,
            Err(error) => {
                let (code, reason_zh) = match error {
                crate::scheduler::NisarExecutionAnchorAuthorityError::CoordinatorUnavailable => (
                    "NISAR_SUBSET_V2_COORDINATOR_UNAVAILABLE",
                    "NISAR V2 Store execution-anchor authority is unavailable.",
                ),
                crate::scheduler::NisarExecutionAnchorAuthorityError::Store(
                    insar_store::StoreError::NisarSubsetExecutionAnchorInvalid
                    | insar_store::StoreError::NisarSubsetExecutionAnchorLineageConflict,
                ) => (
                    "NISAR_SUBSET_V2_RECOVERY_INVALID",
                    "NISAR V2 stored science recovery anchor failed integrity verification.",
                ),
                crate::scheduler::NisarExecutionAnchorAuthorityError::Store(_) => (
                    "NISAR_SUBSET_V2_ANCHOR_AUTHORITY_FAILED",
                    "NISAR V2 Store execution-anchor authority is unavailable.",
                ),
                crate::scheduler::NisarExecutionAnchorAuthorityError::ExecutionStopped => {
                    return nisar_v2_stopped_result(&work, destination, &control);
                }
            };
                return failure_result(&work, destination, code, reason_zh, false);
            }
        };
        let prepared =
            match insar_store::parse_nisar_subset_prepared_intent_v2_envelope(&work.item.metadata)
                .and_then(|envelope| {
                    envelope
                        .ok_or(insar_store::StoreError::NisarSubsetPreparedIntentMissing)?
                        .intent()
                }) {
                Ok(prepared) => prepared,
                Err(_) => {
                    return failure_result(
                        &work,
                        destination,
                        "NISAR_SUBSET_V2_PREPARED_INTENT_INVALID",
                        "NISAR V2 task is missing its validated Store-frozen PreparedIntent.",
                        false,
                    );
                }
            };
        if let Some(evidence) = self.live_evidence.as_deref() {
            if record_nisar_v2_startup_evidence(evidence, &work, &prepared).is_err() {
                let (code, reason_zh, retryable) = nisar_live_evidence_write_failure();
                let _ = evidence.record_failure(code);
                return failure_result(&work, destination, code, reason_zh, retryable);
            }
        }
        if control.is_cancelled() || control.is_paused() {
            return nisar_v2_stopped_result(&work, destination, &control);
        }
        // Until the synchronous migration decision returns, a failure must not
        // replace the prior result row without immutably retaining it first.
        // Review 2026-10-17 round 3, P2-1: opening the recovery workspace,
        // writing its rebinding evidence and recording the Store rebinding
        // event precede that decision, so the guard already covers them.
        control.begin_nisar_budget_migration();
        // Design 2026-10-17 §6.1: once a Store science anchor exists, the
        // recovery workspace must already exist; open it, never recreate it
        // (a removed old-path junction must not yield a fresh empty root).
        let anchored = stored_science_anchor.is_some();
        let opened = match try_nisar_subset_v2_recovery_workspace_root_pinned(&work) {
            Ok((workspace_root, Some(pinned))) => {
                let result =
                    open_and_verify_pinned_staging_workspace(&pinned, &workspace_root, anchored);
                pinned.release();
                result
            }
            Ok((workspace_root, None)) => {
                if anchored {
                    Hdf5RangeWorkspaceV1::open_existing(workspace_root)
                } else {
                    Hdf5RangeWorkspaceV1::new(workspace_root)
                }
            }
            Err(error) => Err(error),
        };
        let workspace = match opened {
            Ok(workspace) => workspace,
            Err(_) => {
                let failure =
                    crate::nisar_workspace_rebinding_v2::recovery_workspace_failure_v2(anchored);
                return failure_result(
                    &work,
                    destination,
                    failure.code,
                    &failure.reason_zh,
                    failure.retryable,
                );
            }
        };
        // Identity-verified rebinding (design 2026-10-17 §4): an accepted
        // rebinding leaves non-authoritative local evidence once and one
        // Store task event for audit after the workspace is removed.
        let rebinding =
            match crate::nisar_workspace_rebinding_v2::record_nisar_workspace_rebinding_v2(
                &workspace,
                &work,
                stored_science_anchor.as_ref().map(|anchor| {
                    crate::nisar_workspace_rebinding_v2::NisarRebindingAnchorFactsV2 {
                        record_sha256: &anchor.record_sha256,
                        generation: serde_json::from_str::<serde_json::Value>(
                            &anchor.canonical_json,
                        )
                        .ok()
                        .and_then(|record| record["generation"].as_u64()),
                    }
                }),
            ) {
                Ok(rebinding) => rebinding,
                Err(error) => {
                    let failure =
                        crate::nisar_workspace_rebinding_v2::rebinding_evidence_failure_v2(error);
                    return failure_result(
                        &work,
                        destination,
                        failure.code,
                        &failure.reason_zh,
                        failure.retryable,
                    );
                }
            };
        if let Some(observation) = rebinding {
            if let Err(error) = authority.record_workspace_rebinding_v2(
                insar_store::StoreNisarWorkspaceRebindingEventV2Request {
                    task_id: observation.task_id,
                    item_id: observation.item_id,
                    recorded_path: observation.recorded_path,
                    current_path: observation.current_path,
                    identity: observation.identity,
                    volume_file_system: observation.volume_file_system,
                    planning_checkpoint_sha256: observation.planning_checkpoint_sha256,
                    science_checkpoint_sha256: observation.science_checkpoint_sha256,
                    anchor_record_sha256: observation.anchor_record_sha256,
                    anchor_generation: observation.anchor_generation,
                    occurred_at: observation.observed_at,
                },
                &control,
            ) {
                let error = crate::scheduler::science_anchor_authority_error(error, &control);
                return match crate::nisar_workspace_rebinding_v2::rebinding_event_failure_v2(error)
                {
                    Some(failure) => failure_result(
                        &work,
                        destination,
                        failure.code,
                        &failure.reason_zh,
                        failure.retryable,
                    ),
                    None => nisar_v2_stopped_result(&work, destination, &control),
                };
            }
        }
        let migration_anchor = authority.science_checkpoint_anchor_v2(
            &work.task.task_id,
            &work.item.item_id,
            &control,
        );
        if let Err(failure) = crate::nisar_science_transfer_v2::prepare_nisar_budget_upgrade_v2(
            &work,
            &workspace,
            migration_anchor.as_ref(),
            stored_science_anchor.as_ref(),
            &control,
        ) {
            return nisar_v2_budget_migration_failure(&work, destination, failure, &control);
        }
        control.complete_nisar_budget_migration();
        // Acquire the process-wide exclusive Bhoonidhi execution permit before
        // resolver auth/probing and hold it through planning & science transfer
        // so scheduler workers and detached L2 external jobs (`geodata_tools`)
        // never authenticate or stream concurrently against Bhoonidhi APISIX.
        // Non-Bhoonidhi providers never touch this gate.
        let _bhoonidhi_permit = if work.item.provider_id
            == insar_provider::catalog::BHOONIDHI_PROVIDER_ID
        {
            let cancelled = || control.is_cancelled() || control.is_paused();
            let shutting_down = || authority.is_stopping();
            match crate::asset_resolver::bhoonidhi::acquire_bhoonidhi_execution_permit_with_shutdown(
                &cancelled,
                &shutting_down,
            ) {
                Ok(permit) => Some(permit),
                Err(_) => {
                    return nisar_v2_stopped_result(&work, destination, &control);
                }
            }
        } else {
            None
        };
        let asset = match self
            .resolver_runtime_for_use()
            .resolve_for_nisar_remote_subset(&work.item, &|| {
                control.is_cancelled() || control.is_paused() || authority.is_stopping()
            }) {
            Ok(asset) => asset,
            Err(error) if nisar_v2_resolver_error_is_lifecycle_stop(&error) => {
                return nisar_v2_stopped_result(&work, destination, &control);
            }
            Err(error) => {
                let (code, reason_zh, retryable) = nisar_v2_resolver_failure(&error);
                return failure_result(&work, destination, code, &reason_zh, retryable);
            }
        };
        if work.item.provider_id == insar_provider::catalog::BHOONIDHI_PROVIDER_ID {
            let Some(resolved_size) = asset.expected_size().filter(|size| *size > 0) else {
                return failure_result(
                    &work,
                    destination,
                    "NISAR_SUBSET_V2_SOURCE_SIZE_INVALID",
                    "Bhoonidhi resolver did not return a validated positive source size.",
                    false,
                );
            };
            let frozen_size =
                match authority.freeze_source_size(
                    NisarSourceSizeReadyV2 {
                        task_id: work.task.task_id.clone(),
                        item_id: work.item.item_id.clone(),
                        provider_id: prepared.source_product_identity.provider_id.clone(),
                        collection_id: prepared.source_product_identity.collection_id.clone(),
                        provider_product_id: prepared
                            .source_product_identity
                            .provider_product_id
                            .clone(),
                        provider_product_key: prepared
                            .source_product_identity
                            .provider_product_key
                            .clone(),
                        asset_key: prepared.source_asset_identity.asset_key.clone(),
                        stable_asset_key: prepared.source_asset_identity.stable_asset_key.clone(),
                        prepared_intent_sha256: prepared.canonical_intent_sha256.clone(),
                        expected_size_bytes: resolved_size,
                    },
                    &control,
                ) {
                    Ok(size) => size,
                    Err(crate::scheduler::NisarSourceSizeFreezeError::ExecutionStopped) => {
                        return nisar_v2_stopped_result(&work, destination, &control)
                    }
                    Err(
                        crate::scheduler::NisarSourceSizeFreezeError::Store(_)
                        | crate::scheduler::NisarSourceSizeFreezeError::CoordinatorUnavailable,
                    ) => return failure_result(
                        &work,
                        destination,
                        "NISAR_SUBSET_V2_SOURCE_SIZE_FREEZE_FAILED",
                        "NISAR V2 resolver-verified source size could not be frozen in the Store.",
                        false,
                    ),
                };
            let Some(access) = work.item.asset_access.as_mut() else {
                return failure_result(
                    &work,
                    destination,
                    "NISAR_SUBSET_V2_SOURCE_SIZE_FREEZE_FAILED",
                    "NISAR V2 execution snapshot lost its frozen asset access authority.",
                    false,
                );
            };
            access.expected_size_bytes = Some(frozen_size);
        }
        let recovery_prepared = if let Some(proof) = archived_recovery {
            let Some(item) = proof
                .source_snapshot
                .candidates
                .iter()
                .find(|item| item.item_id == proof.source_item_id)
                .cloned()
            else {
                return failure_result(
                    &work,
                    destination,
                    "NISAR_SUBSET_V2_ARCHIVED_RECOVERY_INVALID",
                    "归档恢复项目身份不一致。",
                    false,
                );
            };
            let source_work = DownloadWork {
                task: proof.source_snapshot,
                item,
            };
            let source_workspace = match Hdf5RangeWorkspaceV1::open_existing(
                nisar_subset_v2_recovery_workspace_root(&source_work),
            ) {
                Ok(workspace) => workspace,
                Err(_) => {
                    return failure_result(
                        &work,
                        destination,
                        "NISAR_SUBSET_V2_ARCHIVED_RECOVERY_INVALID",
                        "归档 checkpoint 不存在或路径不安全；未重新下载。",
                        false,
                    )
                }
            };
            match crate::nisar_science_transfer_v2::prepare_archived_nisar_recovery_v2(
                &source_work,
                &work,
                &proof.source_anchor.canonical_json,
                &proof.source_anchor.record_sha256,
                &source_workspace,
                &workspace,
                &control,
            ) {
                Ok(prepared) => Some(prepared),
                Err(error) => return nisar_v2_science_failure(&work, destination, error, &control),
            }
        } else {
            None
        };
        let body_activity = crate::transfer_activity::TaskBodyActivity::new(
            Arc::clone(&self.transfer_activity),
            work.task.task_id.clone(),
            work.item.item_id.clone(),
        );
        let bhoonidhi_bearer_hook: Option<
            Arc<dyn crate::nisar_planning_v2::NisarBearerAuthHookV2>,
        > = if work.item.provider_id == insar_provider::catalog::BHOONIDHI_PROVIDER_ID {
            self.resolver_runtime_for_use()
                .bhoonidhi_session()
                .map(|session| {
                    Arc::new(BhoonidhiBearerAuthHookV2(session))
                        as Arc<dyn crate::nisar_planning_v2::NisarBearerAuthHookV2>
                })
        } else {
            None
        };
        let subset_transfer = self.nisar_subset_transfer(&work.item.provider_id);
        let bootstrap = match crate::nisar_planning_v2::NisarSubsetHttpMetadataBootstrapV2::new(
            Arc::clone(&subset_transfer),
            asset,
            workspace,
        ) {
            Ok(bootstrap) => {
                let bootstrap = bootstrap.with_body_activity(body_activity.clone());
                match &bhoonidhi_bearer_hook {
                    Some(hook) => bootstrap.with_bearer_auth_hook(Arc::clone(hook)),
                    None => bootstrap,
                }
            }
            Err(error) => {
                return nisar_v2_planning_failure(&work, destination, error, None, &control)
            }
        };
        // Downloader enhancement D1c/D1d: a planning Range retry waits the
        // same backoff as a science Range, so tests shorten both together.
        #[cfg(test)]
        let bootstrap = match &self.nisar_subset_v2_science_retry_backoff {
            Some(backoff) => bootstrap.with_planning_retry_backoff_for_test(Arc::clone(backoff)),
            None => bootstrap,
        };
        // Issue #8 slice 6: no progress row before planning. A zero-rate row
        // means "science transfer complete, output being produced" to the
        // task card; until this run transfers bytes the item has no row and
        // reads as preparing, or verifying when verified bytes already exist.
        // On resume from an existing `science-checkpoint-v2.json`, suppress
        // tiny pre-seed planning updates so `download_progress.bytes_completed`
        // never resets backward before verified checkpoint bytes are seeded.
        let has_existing_science_checkpoint = bootstrap
            .science_workspace_v2()
            .science_checkpoint_path_v2()
            .is_file();
        let mut progress_reporter = NisarSubsetTransferProgressReporter::new_with_resume_guard(
            work.task.task_id.clone(),
            work.item.item_id.clone(),
            has_existing_science_checkpoint,
            progress,
        );
        let completed = match crate::plan_and_freeze_nisar_subset_v2_with_progress(
            &work,
            &control,
            authority,
            &bootstrap,
            &mut |delta| progress_reporter.observe(delta),
        ) {
            Ok(completed) => completed,
            Err(error) => {
                let observations = bootstrap.take_range_failure_observations();
                if let Some(evidence) = self.live_evidence.as_deref() {
                    if record_nisar_v2_range_failure_evidence(evidence, &observations).is_err() {
                        let (code, reason_zh, retryable) = nisar_live_evidence_write_failure();
                        let _ = evidence.record_failure(code);
                        return failure_result(&work, destination, code, reason_zh, retryable);
                    }
                }
                return nisar_v2_planning_failure_after(
                    &work,
                    destination,
                    error,
                    &observations,
                    &control,
                );
            }
        };
        progress_reporter.flush();
        if let Some(evidence) = self.live_evidence.as_deref() {
            let observations = bootstrap.take_range_failure_observations();
            if record_nisar_v2_range_failure_evidence(evidence, &observations).is_err() {
                let (code, reason_zh, retryable) = nisar_live_evidence_write_failure();
                let _ = evidence.record_failure(code);
                return failure_result(&work, destination, code, reason_zh, retryable);
            }
        }
        let plan_installation_valid =
            match insar_store::parse_nisar_subset_plan_v2_envelope(&work.item.metadata) {
                Ok(Some(envelope)) => envelope
                    .plan()
                    .is_ok_and(|plan| plan == *completed.frozen_plan()),
                Ok(None) => insar_store::embed_nisar_subset_plan_v2_envelope(
                    &mut work.item.metadata,
                    completed.frozen_plan(),
                )
                .is_ok(),
                Err(_) => false,
            };
        if !plan_installation_valid {
            let failure =
                crate::nisar_output_diagnostics_v2::nisar_v2_frozen_plan_installation_failure();
            return failure_result(
                &work,
                destination,
                failure.code,
                &failure.reason_zh,
                failure.retryable,
            );
        }
        #[cfg(test)]
        if let Some(hook) = &self.nisar_subset_v2_after_planning_hook {
            hook(&control);
        }
        if control.is_cancelled() || control.is_paused() {
            return nisar_v2_stopped_result(&work, destination, &control);
        }
        let physical = completed.physical_execution_plan().clone();
        // Verify already-completed science checkpoint bytes for BOTH in-place
        // sparse workspaces and off-volume APFS sparse staging so resumed
        // transfers start monotonically at `>= verified_completed_bytes`
        // instead of resetting `download_progress.bytes_completed` to 0 B.
        let planned_bytes = physical
            .estimated_execution_transfer_response_bytes()
            .unwrap_or(0);
        let verified_completed_bytes = if has_existing_science_checkpoint {
            match bootstrap.resolved_asset_v2().ok().and_then(|asset| {
                crate::nisar_science_transfer_v2::NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
                    asset.effective_url(),
                    &work,
                    &completed,
                    &physical,
                )
                .ok()
            }) {
                Some(remote_source) => {
                    crate::nisar_science_transfer_v2::verified_completed_science_bytes_from_checkpoint_v2(
                        bootstrap.science_workspace_v2(),
                        &work,
                        &physical,
                        &remote_source,
                        &|| {
                            if control.is_cancelled() {
                                Some(crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2::Cancelled)
                            } else if control.is_paused() {
                                Some(crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2::Paused)
                            } else {
                                None
                            }
                        },
                    )
                }
                None => 0,
            }
        } else {
            0
        };
        // Truthful Range V2 progress: seed verified checkpoint bytes (when
        // resuming) and publish the real planned subset transfer total before
        // any science byte moves — never the full-scene archive size.
        if control.is_cancelled() || control.is_paused() {
            return nisar_v2_stopped_result(&work, destination, &control);
        }
        if planned_bytes > 0 || verified_completed_bytes > 0 {
            progress_reporter.seed_resumed_bytes(verified_completed_bytes, planned_bytes);
        }
        // Issue #8 slice 6: a frozen plan, including one frozen before output
        // admission existed, is admitted again before any science request.
        let off_volume_staging_dir = nisar_subset_v2_off_volume_staging_dir(
            &work.task.output_root,
            &work.task.task_id,
            &work.item.item_id,
        );
        let staging_pending_bytes = if off_volume_staging_dir.is_some() {
            remaining_staging_transfer_bytes(
                planned_bytes,
                verified_completed_bytes,
                part_file_physical_bytes(&bootstrap.science_workspace_v2().part_path()),
            )
        } else {
            0
        };
        if let Err(refusal) = crate::nisar_subset_stream_v2::v2_admit_planned_output_with_staging(
            &physical,
            &work.task.output_root,
            off_volume_staging_dir.as_deref(),
            staging_pending_bytes,
        ) {
            let failure = crate::nisar_output_diagnostics_v2::nisar_v2_output_refusal(
                "pre_science_admission",
                refusal,
                "本次没有发起科学数据请求；",
            );
            return failure_result(
                &work,
                destination,
                failure.code,
                &failure.reason_zh,
                failure.retryable,
            );
        }
        let asset = match bootstrap.resolved_asset_v2() {
            Ok(asset) => asset,
            Err(error) => {
                return nisar_v2_planning_failure(&work, destination, error, None, &control)
            }
        };
        if let Some(evidence) = self.live_evidence.as_deref() {
            let planning_evidence_result = record_nisar_v2_planning_evidence(
                evidence,
                &work,
                &prepared,
                &completed,
                asset.as_ref(),
                bootstrap.science_workspace_v2().part_path().as_path(),
            );
            if planning_evidence_result.is_err() {
                let (code, reason_zh, retryable) = nisar_live_evidence_write_failure();
                let _ = evidence.record_failure(code);
                return failure_result(&work, destination, code, reason_zh, retryable);
            }
        }
        let remote_source = match crate::nisar_science_transfer_v2::NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            asset.effective_url(),
            &work,
            &completed,
            &physical,
        ) {
            Ok(source) => source,
            Err(error) => {
                return nisar_v2_science_failure(&work, destination, error, &control)
            }
        };
        let science_anchor = authority.science_checkpoint_anchor_v2(
            &work.task.task_id,
            &work.item.item_id,
            &control,
        );
        if let Some(prepared) = recovery_prepared {
            if let Err(error) =
                crate::nisar_science_transfer_v2::finalize_archived_nisar_recovery_v2(
                    prepared,
                    &work,
                    &completed,
                    &remote_source,
                    science_anchor.as_ref(),
                    bootstrap.science_workspace_v2(),
                    &control,
                )
            {
                return nisar_v2_science_failure(&work, destination, error, &control);
            }
        }
        let science_authority =
            crate::nisar_science_transfer_v2::NisarSubsetScienceAuthorityBindingV2::new(
                &bootstrap,
                bootstrap.science_workspace_v2(),
                remote_source,
                science_anchor.as_ref(),
            );
        let shared_direct_range_url =
            subset_transfer.shared_direct_range_url_for(asset.effective_url());
        let science_executor =
            match crate::nisar_science_transfer_v2::NisarSubsetScienceRangeExecutorV2::new(
                subset_transfer,
                Arc::clone(&asset),
            ) {
                Ok(executor) => {
                    let executor = executor
                        .with_body_activity(body_activity)
                        .with_shared_direct_range_url(shared_direct_range_url);
                    let executor = match &bhoonidhi_bearer_hook {
                        Some(hook) => executor.with_bearer_auth_hook(Arc::clone(hook)),
                        None => executor,
                    };
                    if !cfg!(test) {
                        executor
                            .with_parallel_range_workers(nisar_science_parallel_range_workers(
                                &work.item.provider_id,
                            ))
                            .with_science_coalesce_max_span_bytes(
                                nisar_science_coalesce_max_span_bytes(&work.item.provider_id),
                            )
                    } else {
                        #[cfg(test)]
                        let executor = match self.nisar_subset_v2_parallel_workers_for_test {
                            Some(workers) => executor.with_parallel_range_workers(workers),
                            None => executor,
                        };
                        executor
                    }
                }
                Err(error) => return nisar_v2_science_failure(&work, destination, error, &control),
            };
        #[cfg(test)]
        let science_executor = match &self.nisar_subset_v2_science_retry_backoff {
            Some(backoff) => science_executor.with_retry_backoff_for_test(Arc::clone(backoff)),
            None => science_executor,
        };
        #[cfg(test)]
        let science_executor = if let Some(hook) = &self.nisar_subset_v2_after_science_commit_hook {
            let hook = Arc::clone(hook);
            let hook_control = control.clone();
            science_executor.with_after_commit_hook_for_test(Arc::new(move |index| {
                hook(index, &hook_control);
            }))
        } else {
            science_executor
        };
        #[cfg(feature = "nisar-subset-live-acceptance")]
        let science_executor = if let Some(hook) = &self.nisar_subset_v2_body_interruption_hook {
            science_executor.with_after_body_read_interruption_hook_for_acceptance(Arc::clone(hook))
        } else {
            science_executor
        };
        let science_auth_cause: Arc<Mutex<Option<&'static str>>> = Arc::new(Mutex::new(None));
        let is_bhoonidhi = work.item.provider_id == insar_provider::catalog::BHOONIDHI_PROVIDER_ID;
        let is_earthdata_nisar =
            work.item.provider_id == insar_provider::catalog::NISAR_PROVIDER_ID;
        let science_executor = if is_bhoonidhi || is_earthdata_nisar {
            let resolver_runtime = Arc::clone(&self.resolver_runtime);
            let pending_policies = Arc::clone(&self.pending_resolver_policies);
            let refresh_item = work.item.clone();
            let auth_cause_slot = Arc::clone(&science_auth_cause);
            science_executor.with_auth_refresh_hook(Arc::new(
                move |rejected_asset: &ResolvedAsset, refresh_control: &WorkerControl| {
                    let stop = || refresh_control.is_cancelled() || refresh_control.is_paused();
                    {
                        let mut pending =
                            pending_policies.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(policies) = pending.take() {
                            if let Ok(mut runtime) = resolver_runtime.try_write() {
                                let _ = runtime.refresh_channel_proxy_policies(policies);
                            } else {
                                *pending = Some(policies);
                            }
                        }
                    }
                    let runtime = resolver_runtime.read().unwrap_or_else(|e| e.into_inner());
                    let refreshed = if is_bhoonidhi {
                        runtime.refresh_bhoonidhi_nisar_remote_subset(
                            &refresh_item,
                            rejected_asset,
                            &stop,
                        )
                    } else {
                        runtime.refresh_earthdata_nisar_remote_subset(
                            &refresh_item,
                            rejected_asset,
                            &stop,
                        )
                    };
                    refreshed.map(Arc::new).map_err(|error| {
                        let (mapped, cause) =
                            nisar_v2_science_auth_refresh_failure(&error, refresh_control);
                        *auth_cause_slot.lock().unwrap_or_else(|e| e.into_inner()) = cause;
                        mapped
                    })
                },
            ))
        } else {
            science_executor
        };
        let science_result = science_executor.execute_with_progress(
            &work,
            &completed,
            &science_authority,
            &control,
            &mut |event| progress_reporter.observe_science(event),
        );
        let science = match science_result {
            Ok(science) => science,
            Err(error) => {
                progress_reporter.publish_committed_only();
                let recorded_auth_cause = science_auth_cause
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                return nisar_v2_science_execution_failure(
                    &work,
                    destination,
                    error,
                    &control,
                    recorded_auth_cause,
                    science_executor.failure_diagnostic_for(error),
                );
            }
        };
        progress_reporter.mark_transfer_complete();
        // Release the network concurrency slot immediately so queued sibling
        // scenes can begin downloading while this scene runs local HDF5
        // assembly, verification, sync_all, and promotion.
        control.enter_verifying();
        if let Some(evidence) = self.live_evidence.as_deref() {
            if record_nisar_v2_science_evidence(evidence, &completed, &science).is_err() {
                let (code, reason_zh, retryable) = nisar_live_evidence_write_failure();
                let _ = evidence.record_failure(code);
                return failure_result(&work, destination, code, reason_zh, retryable);
            }
        }
        let writer_anchor =
            authority.writer_recovery_anchor_v2(&work.task.task_id, &work.item.item_id, &control);
        let verified_mutation_marker = science_executor.last_verified_part_mutation_marker_sha256();
        let writer = match OfflineNisarSubsetWriter::new(
            work.task.output_root.clone(),
            Arc::clone(&self.destination_lease),
        ) {
            Ok(writer) => writer
                .with_writer_recovery_anchor_v2(writer_anchor)
                .with_output_slots_v2(Arc::clone(&self.nisar_writer_output_slots))
                .with_verified_part_mutation_marker_v2(verified_mutation_marker),
            Err(error) => {
                return nisar_v2_writer_failure(
                    &work,
                    destination,
                    error,
                    Some(&physical),
                    &control,
                )
            }
        };
        #[cfg(test)]
        let writer = match self.nisar_writer_long_wait_after {
            Some(threshold) => writer.with_long_wait_after_v2(threshold),
            None => writer,
        };
        // Downloader enhancement D1: a writer waiting for its output shows
        // 等待写出 until it is admitted. D1b: a wait longer than 5 minutes is
        // recorded once, with its reason, as a task event and a local line.
        let mut wait_started_at = None;
        let mut admission = |event| match event {
            crate::nisar_writer_admission_v2::NisarWriterAdmissionEventV2::Waiting { .. } => {
                wait_started_at = Some(timestamp_now());
                progress_reporter.mark_waiting_for_output()
            }
            crate::nisar_writer_admission_v2::NisarWriterAdmissionEventV2::LongWait {
                reason,
                holder_pid,
                waited,
            } => report_nisar_writer_long_wait(
                authority,
                &work,
                &control,
                reason,
                holder_pid,
                waited,
                wait_started_at.clone().unwrap_or_else(timestamp_now),
            ),
            crate::nisar_writer_admission_v2::NisarWriterAdmissionEventV2::Admitted => {
                progress_reporter.mark_output_admitted()
            }
        };
        #[cfg(test)]
        let write_result = match self.nisar_subset_v2_writer_failpoint {
            Some(failpoint) => writer.write_and_validate_v2_observed_with_failpoint_for_test(
                &work,
                &completed,
                &science,
                &science_authority,
                &control,
                failpoint,
                &mut admission,
            ),
            None => writer.write_and_validate_v2_observed(
                &work,
                &completed,
                &science,
                &science_authority,
                &control,
                &mut admission,
            ),
        };
        #[cfg(not(test))]
        let write_result = writer.write_and_validate_v2_observed(
            &work,
            &completed,
            &science,
            &science_authority,
            &control,
            &mut admission,
        );
        let written = match write_result {
            Ok(written) => written,
            #[cfg(test)]
            Err(crate::NisarSubsetWriteError::InjectedFailure)
                if self.nisar_subset_v2_writer_failpoint.is_some() =>
            {
                control.set_paused_for_test(true);
                return nisar_v2_stopped_result(&work, destination, &control);
            }
            Err(error) => {
                return nisar_v2_writer_failure(
                    &work,
                    destination,
                    error,
                    Some(&physical),
                    &control,
                )
            }
        };
        if let Some(evidence) = self.live_evidence.as_deref() {
            if evidence.record_output_v2(written.manifest()).is_err() {
                let (code, reason_zh, retryable) = nisar_live_evidence_write_failure();
                let _ = evidence.record_failure(code);
                return failure_result(&work, destination, code, reason_zh, retryable);
            }
        }
        let artifact_size = match std::fs::metadata(written.artifact_path()) {
            Ok(metadata) if metadata.is_file() && metadata.len() > 0 => metadata.len(),
            _ => {
                let failure =
                    crate::nisar_output_diagnostics_v2::nisar_v2_published_output_failure(false);
                return failure_result(
                    &work,
                    destination,
                    failure.code,
                    &failure.reason_zh,
                    failure.retryable,
                );
            }
        };
        if !written.manifest_path().is_file() {
            let failure =
                crate::nisar_output_diagnostics_v2::nisar_v2_published_output_failure(true);
            return failure_result(
                &work,
                destination,
                failure.code,
                &failure.reason_zh,
                failure.retryable,
            );
        }
        let _ = science.accounting().combined_response_body_bytes();
        drop(progress_reporter);
        progress(DownloadItemProgress {
            task_id: work.task.task_id.clone(),
            item_id: work.item.item_id.clone(),
            status: DownloadItemStatus::Completed,
            bytes_completed: artifact_size,
            total_bytes: Some(artifact_size),
            bytes_per_second: 0.0,
            attempt: 1,
            updated_at: timestamp_now(),
        });
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id,
            outcome: DownloadOutcome::Completed,
            destination: written.artifact_path().to_path_buf(),
            bytes_written: artifact_size,
            attempt_count: 1,
            failure: None,
            finished_at: timestamp_now(),
        }
    }
}

/// Establishes the Earthdata session the worker's ordinary transfers share,
/// so task admission can create it before the first transfer needs it.
pub trait EarthdataSessionOwner: Send + Sync {
    /// `Ok(false)`: no saved username/password (token-only or none), so there is
    /// no session to pre-establish; the transfer reports its own requirement.
    fn ensure_earthdata_session(&self) -> Result<bool, DownloadFailure>;

    /// The saved Earthdata login changed: retire the shared session at once.
    fn invalidate_earthdata_sessions(&self);

    /// Whether the shared session is held right now; reads no credential and
    /// makes no request.
    fn earthdata_session_established(&self) -> bool;
}

impl EarthdataSessionOwner for ProductionDownloadWorker {
    fn ensure_earthdata_session(&self) -> Result<bool, DownloadFailure> {
        let Ok(credential) = resolve_earthdata_burst_credential(None) else {
            return Ok(false);
        };
        self.transfer
            .ensure_earthdata_session_with_credential(&credential)
            .map(|()| true)
    }

    fn invalidate_earthdata_sessions(&self) {
        self.transfer.invalidate_all_earthdata_sessions();
    }

    fn earthdata_session_established(&self) -> bool {
        self.transfer.has_earthdata_session()
    }
}

impl DownloadWorker for ProductionDownloadWorker {
    fn set_network_policy(&self, policy: insar_core::ProxyPolicy) {
        let network_policy = insar_core::ProviderNetworkPolicy::from(policy);
        let bhoonidhi_policy = if policy == insar_core::ProxyPolicy::Direct {
            insar_core::ProviderNetworkPolicy::system()
        } else {
            network_policy
        };
        let mut policies = insar_core::ChannelProxyPolicies::uniform(network_policy);
        policies.bhoonidhi = bhoonidhi_policy;
        self.set_channel_proxy_policies(policies);
    }

    fn set_channel_proxy_policies(&self, policies: insar_core::ChannelProxyPolicies) {
        self.transfer.set_proxy_policy(policies.earthdata.route());
        self.mpc_transfer.set_proxy_policy(policies.mpc.route());
        if let Some(transfer) = self.cdse_transfer.as_ref() {
            transfer.set_proxy_policy(policies.cdse.route());
        }
        if let Some(transfer) = self.usgs_transfer.as_ref() {
            transfer.set_proxy_policy(policies.usgs_m2m.route());
        }
        if let Some(transfer) = self.bhoonidhi_transfer.as_ref() {
            transfer.set_proxy_policy(policies.bhoonidhi.route());
        }
        let mut pending = self
            .pending_resolver_policies
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Ok(mut runtime) = self.resolver_runtime.try_write() {
            let _ = pending.take();
            let _ = runtime.refresh_channel_proxy_policies(policies);
        } else {
            *pending = Some(policies);
        }
        if let Ok(client) = AsfHttpClient::production_with_network_policy(policies.earthdata) {
            *self.asf.write().unwrap_or_else(|e| e.into_inner()) = client;
        }
        if let Ok(client) = OrbitHttpClient::production_with_network_policy(policies.earthdata) {
            *self.orbit.write().unwrap_or_else(|e| e.into_inner()) = client;
        }
    }

    fn capability_runtime_observations(&self) -> Vec<(String, insar_core::RuntimeReadinessState)> {
        let resolver_state = if self.resolver_runtime_ready() {
            insar_core::RuntimeReadinessState::Ready
        } else {
            insar_core::RuntimeReadinessState::NotReady
        };
        let observations = vec![
            ("production-worker.complete.v1".to_owned(), resolver_state),
            (
                "orbit-download.asf-sentinel-1.v1".to_owned(),
                insar_core::RuntimeReadinessState::Ready,
            ),
        ];
        #[cfg(feature = "nisar-subset-production")]
        let observations = {
            let mut observations = observations;
            observations.push((
                "production-worker.nisar-remote-subset.v1".to_owned(),
                resolver_state,
            ));
            observations
        };
        observations
    }

    fn task_transfer_sample(&self, task_id: &str) -> Option<crate::TaskTransferSample> {
        // No observed body is unknown, not a measured zero-byte transfer.
        self.transfer_activity
            .sample_if_known(task_id, Instant::now())
            .ok()
            .flatten()
    }

    fn task_recent_stall_count(&self, task_id: &str) -> u32 {
        self.transfer_activity
            .recent_stall_count(task_id, Instant::now())
            .unwrap_or(0)
    }

    fn notify_queued_lookahead(&self, task_id: &str, queued_work: &[DownloadWork]) {
        self.dispatch_burst_lookahead(task_id, queued_work);
    }

    fn cancel_task_lookahead(&self, task_id: &str) {
        self.burst_prewarm.cancel_task(task_id);
    }

    fn execute_with_authority(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        plan_freeze: &NisarExecutionPlanFreezeAuthority,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        if work
            .item
            .metadata
            .get("delivery_kind")
            .and_then(serde_json::Value::as_str)
            != Some(NISAR_SUBSET_V2_DELIVERY_KIND)
        {
            return self.execute_with_store(work, control, Some(plan_freeze), progress);
        }

        #[cfg(test)]
        if let Some(fixture) = &self.nisar_subset_v2_planning_fixture {
            let planned = crate::plan_and_freeze_nisar_subset_v2(
                &work,
                &control,
                plan_freeze,
                fixture.bootstrap.as_ref(),
            );
            match planned {
                Ok(planned) => {
                    let _ = fixture.planned.send(Ok(planned.clone()));
                    if fixture
                        .finish
                        .lock()
                        .ok()
                        .and_then(|finish| {
                            finish.recv_timeout(std::time::Duration::from_secs(10)).ok()
                        })
                        .is_none()
                    {
                        return failure_result(
                            &work,
                            work.task.output_root.clone(),
                            "NISAR_SUBSET_V2_PLANNING_FIXTURE_TIMEOUT",
                            "NISAR V2 planning fixture did not receive its bounded terminal gate.",
                            false,
                        );
                    }
                    return DownloadItemResult {
                        task_id: work.task.task_id,
                        item_id: work.item.item_id,
                        outcome: DownloadOutcome::Completed,
                        destination: work.task.output_root.join("planning-only.fixture"),
                        bytes_written: 0,
                        attempt_count: 1,
                        failure: None,
                        finished_at: timestamp_now(),
                    };
                }
                Err(error) => {
                    let reason = error.to_string();
                    let _ = fixture.planned.send(Err(reason.clone()));
                    return failure_result(
                        &work,
                        work.task.output_root.clone(),
                        "NISAR_SUBSET_V2_PLANNING_FIXTURE_FAILED",
                        &reason,
                        false,
                    );
                }
            }
        }

        #[cfg(feature = "nisar-subset-production")]
        {
            self.execute_nisar_subset_v2(work, control, plan_freeze, progress)
        }
        #[cfg(not(feature = "nisar-subset-production"))]
        {
            let _ = (control, plan_freeze, progress);
            failure_result(
                &work,
                work.task.output_root.clone(),
                "NISAR_SUBSET_V2_PRODUCTION_FEATURE_REQUIRED",
                "NISAR V2 execution requires the production subset feature.",
                false,
            )
        }
    }

    fn execute(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        self.execute_with_store(work, control, None, progress)
    }

    fn supports_local_scan(&self) -> bool {
        true
    }

    /// Downloader D3-2: plans the destination exactly as the worker does,
    /// takes an idle destination lease without waiting, and decides locally.
    /// Only a frozen ASF Sentinel-1 file (Legacy) or a frozen Resolver asset
    /// is planned locally; anything else, and every asset with an artifact
    /// validation plan, is left to the worker.
    fn scan_local(
        &self,
        work: &DownloadWork,
        phase: crate::LocalScanPhase,
        control: &WorkerControl,
        store: Option<&NisarExecutionPlanFreezeAuthority>,
    ) -> crate::LocalScanVerdict {
        use crate::LocalScanVerdict as Verdict;
        // Fail-closed consistency gate (mirrors execute_with_store): a
        // subset intent envelope paired with a foreign/missing delivery
        // strategy must never be released to the complete-archive route.
        if work
            .item
            .metadata
            .contains_key("nisar_subset_prepared_intent_v2_envelope")
            && work
                .item
                .metadata
                .get("delivery_kind")
                .and_then(serde_json::Value::as_str)
                != Some(NISAR_SUBSET_V2_DELIVERY_KIND)
        {
            return Verdict::Stopped;
        }
        if work
            .item
            .metadata
            .get("delivery_kind")
            .and_then(serde_json::Value::as_str)
            == Some(NISAR_SUBSET_V2_DELIVERY_KIND)
            || is_burst_asset(work)
        {
            return Verdict::Release;
        }
        let execution = self.resolver_runtime_for_use().classify(&work.item);
        let (file_name, size, checksum, needs_validation) = match &execution {
            crate::FrozenExecution::ResolverAuthoritative(eligible) => {
                let Some(file_name) = eligible.frozen_access.file_name.clone() else {
                    return Verdict::Release;
                };
                (
                    file_name,
                    authoritative_reuse_size(eligible),
                    frozen_resolver_checksum(&eligible.frozen_access),
                    eligible.has_artifact_validation_plan(),
                )
            }
            crate::FrozenExecution::ExplicitLegacy
            | crate::FrozenExecution::MissingPolicyCompatibility => {
                if DownloadProviderKind::from_provider_id(&work.task.provider_id)
                    != Some(DownloadProviderKind::AsfSentinel1)
                {
                    return Verdict::Release;
                }
                match sentinel_resolution_plan(work) {
                    Ok(SentinelResolutionPlan::Frozen {
                        file_name,
                        expected_size,
                        ..
                    }) => (file_name, expected_size, None, false),
                    _ => return Verdict::Release,
                }
            }
            _ => return Verdict::Release,
        };
        // Owner rule: an asset with a policy-bound validator is reused only
        // through that validator, which only the worker's route runs; the
        // scan neither digests nor reuses it.
        if needs_validation {
            return Verdict::Release;
        }
        let Ok(destination) = plan_work_target(work, &file_name) else {
            return Verdict::Release;
        };
        let _lease = match self.destination_lease.try_acquire_for_scan(&destination) {
            Ok(Some(guard)) => guard,
            Ok(None) | Err(_) => return Verdict::Release,
        };
        let request = GateRequest {
            work,
            destination: &destination,
            file_name: &file_name,
            authoritative_size: size,
            checksum: checksum.as_ref(),
            reuse_needs_validation: needs_validation,
            store,
            control,
        };
        match scan_local_reuse(&request, phase == crate::LocalScanPhase::Digest) {
            crate::local_reuse::ScanReuse::Release => Verdict::Release,
            crate::local_reuse::ScanReuse::NeedsDigest => Verdict::NeedsDigest,
            crate::local_reuse::ScanReuse::Reuse(item) => Verdict::Reuse(item),
            crate::local_reuse::ScanReuse::Stopped => Verdict::Stopped,
        }
    }
}

impl ProductionDownloadWorker {
    /// Runs one item outside the NISAR V2 route. `store` is the
    /// Scheduler-owned authority through which the local reuse gate reads
    /// and writes the Store (downloader D3); a direct call has none.
    fn execute_with_store(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        store: Option<&NisarExecutionPlanFreezeAuthority>,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        // Fail-closed intent/execution-strategy consistency gate: a NISAR
        // subset item carrying the remote_range prepared-intent envelope
        // MUST execute through the HTTP Range subset route. If the entry
        // metadata ever carries the subset intent together with a strategy
        // that would route to the complete-archive download (delivery_kind
        // missing/foreign while the envelope is present), refuse loudly —
        // NEVER silently download the full multi-GB archive.
        if work
            .item
            .metadata
            .contains_key("nisar_subset_prepared_intent_v2_envelope")
            && work
                .item
                .metadata
                .get("delivery_kind")
                .and_then(serde_json::Value::as_str)
                != Some(NISAR_SUBSET_V2_DELIVERY_KIND)
        {
            return failure_result(
                &work,
                work.task.output_root.clone(),
                "NISAR_SUBSET_V2_INTENT_STRATEGY_CONFLICT",
                "NISAR 子集任务携带 remote_range 裁剪意图，但执行策略与 HTTP Range 裁剪不一致，已阻止整景下载。",
                false,
            );
        }
        if work
            .item
            .metadata
            .get("delivery_kind")
            .and_then(serde_json::Value::as_str)
            == Some(NISAR_SUBSET_V2_DELIVERY_KIND)
        {
            return failure_result(
                &work,
                work.task.output_root.clone(),
                "NISAR_SUBSET_V2_AUTHORITY_REQUIRED",
                "NISAR V2 execution requires the Scheduler-owned execution authority path.",
                false,
            );
        }
        let burst_asset = is_burst_asset(&work);
        let execution = self.resolver_runtime_for_use().classify(&work.item);
        if burst_asset && !matches!(&execution, crate::FrozenExecution::ResolverAuthoritative(_)) {
            return failure_result(
                &work,
                work.task.output_root.clone(),
                "ASF_BURST_ASSET_INVALID",
                "Burst 资产缺少有效的 Resolver-authoritative 冻结执行策略，未进入 Legacy 下载。",
                false,
            );
        }
        if !burst_asset
            && work
                .item
                .metadata
                .get("delivery_kind")
                .and_then(|value| value.as_str())
                == Some("remote_derived_subset")
        {
            #[cfg(feature = "nisar-subset-production")]
            {
                return self.execute_nisar_remote_subset(work, control, progress);
            }
            #[cfg(not(feature = "nisar-subset-production"))]
            {
                return failure_result(
                    &work,
                    work.task.output_root.clone(),
                    "NISAR_SUBSET_NOT_ENABLED",
                    "当前桌面构建未包含 NISAR Range/writer/Store 运行链路。",
                    false,
                );
            }
        }
        route_frozen_execution(
            execution,
            (work, control, progress),
            |(work, control, progress)| self.execute_legacy(work, control, store, progress),
            |(work, control, progress), eligible| {
                self.execute_resolver_authoritative(work, &eligible, control, store, progress)
            },
            |(work, _control, _progress), error| {
                failure_result(
                    &work,
                    work.task.output_root.clone(),
                    error.code(),
                    error.reason_zh(),
                    error.retryable(),
                )
            },
        )
    }
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_live_evidence_write_failure() -> (&'static str, &'static str, bool) {
    (
        "NISAR_LIVE_EVIDENCE_WRITE_FAILED",
        "NISAR live evidence could not be persisted; acceptance stopped.",
        false,
    )
}

#[cfg(feature = "nisar-subset-production")]
fn record_nisar_v2_range_failure_evidence(
    evidence: &NisarLiveAcceptanceEvidenceSink,
    observations: &[crate::nisar_planning_v2::NisarSubsetRangeFailureObservationV2],
) -> std::io::Result<()> {
    for observation in observations {
        evidence.record_range_failure_observation(NisarLiveRangeFailureObservationInput {
            stage: &observation.stage,
            start: observation.start,
            end_exclusive: observation.end_exclusive,
            source_size_bytes: observation.source_size_bytes,
            disposition: observation.disposition,
            request_count: observation.request_count,
            http_status: observation.http_status,
            response_body_bytes: observation.response_body_bytes,
            validator_sha256: observation.validator_sha256.as_deref(),
            failure_code: observation.failure_code,
            redirect_occurred: observation.redirect_occurred,
            redirect_hop_index: observation.redirect_hop_index,
            redirect_source_host_class: observation.redirect_source_host_class.as_deref(),
            redirect_destination_host_class: observation.redirect_destination_host_class.as_deref(),
            redirect_source_path_class: observation.redirect_source_path_class.as_deref(),
            redirect_destination_path_class: observation.redirect_destination_path_class.as_deref(),
            redirect_same_origin: observation.redirect_same_origin,
            redirect_scheme_transition: observation.redirect_scheme_transition.as_deref(),
            redirect_policy_result: observation.redirect_policy_result.as_deref(),
            redirect_rejection_reason: observation.redirect_rejection_reason.as_deref(),
        })?;
    }
    Ok(())
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_subset_checksum_algorithm_name(
    algorithm: &insar_core::NisarSubsetChecksumAlgorithm,
) -> &'static str {
    match algorithm {
        insar_core::NisarSubsetChecksumAlgorithm::Md5 => "MD5",
        insar_core::NisarSubsetChecksumAlgorithm::Sha1 => "SHA1",
        insar_core::NisarSubsetChecksumAlgorithm::Sha256 => "SHA256",
    }
}

#[cfg(feature = "nisar-subset-production")]
fn record_nisar_v2_startup_evidence(
    evidence: &NisarLiveAcceptanceEvidenceSink,
    work: &DownloadWork,
    prepared: &insar_core::NisarSubsetPreparedIntentV2,
) -> std::io::Result<()> {
    let source_size = work
        .item
        .asset_access
        .as_ref()
        .and_then(|asset| asset.expected_size_bytes)
        .unwrap_or_default();
    let (checksum_algorithm, checksum) = prepared
        .source_asset_identity
        .checksum
        .as_ref()
        .map(|checksum| {
            (
                nisar_subset_checksum_algorithm_name(&checksum.algorithm),
                checksum.value.as_str(),
            )
        })
        .unwrap_or(("not_observed", "not_observed"));
    let advertised = prepared
        .source_capability
        .frequencies
        .iter()
        .find(|capability| capability.frequency == prepared.selected_frequency)
        .map(|capability| capability.available_polarizations.as_slice())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing NISAR capability")
        })?;
    evidence.record_scope(
        &work.item.display_name,
        source_size,
        checksum_algorithm,
        checksum,
        prepared.selected_frequency.clone(),
        &prepared.selected_polarizations.join("+"),
    )?;
    evidence.record_source_identity(NisarLiveSourceIdentityInput {
        provider_id: &prepared.source_product_identity.provider_id,
        provider_product_id: &prepared.source_product_identity.provider_product_id,
        provider_product_key: &prepared.source_product_identity.provider_product_key,
        collection_id: &prepared.source_product_identity.collection_id,
        asset_key: &prepared.source_asset_identity.asset_key,
        stable_asset_key: &prepared.source_asset_identity.stable_asset_key,
        source_product_identity_sha256: &prepared.provenance.source_product_identity_sha256,
        source_asset_identity_sha256: &prepared.provenance.source_asset_identity_sha256,
    })?;
    evidence.record_polarizations(advertised, &prepared.selected_polarizations)?;
    evidence.record_geometry_digests(
        &prepared.source_footprint_sha256,
        &prepared.canonical_geometry_digest.requested_sha256,
        &prepared.canonical_geometry_digest.effective_sha256,
    )?;
    evidence.record_prepared_intent(&prepared.canonical_intent_sha256)
}

#[cfg(feature = "nisar-subset-production")]
fn record_nisar_v2_planning_evidence(
    evidence: &NisarLiveAcceptanceEvidenceSink,
    work: &DownloadWork,
    prepared: &insar_core::NisarSubsetPreparedIntentV2,
    completed: &crate::NisarSubsetPlanningCompleteV2,
    asset: &ResolvedAsset,
    sparse_path: &std::path::Path,
) -> std::io::Result<()> {
    let physical = completed.physical_execution_plan();
    let statistics = completed.bootstrap_statistics();
    let budget = physical.budget_projection();
    let source_size = physical.source_size();
    #[cfg(feature = "nisar-subset-live-acceptance")]
    {
        let snapshot = evidence.snapshot();
        if snapshot.charged_failure_requests != statistics.charged_failure_requests()
            || snapshot.charged_failure_response_bytes
                != statistics.charged_failure_response_bytes()
        {
            return Err(std::io::Error::other(
                "NISAR V2 failed Range evidence does not match planning accounting",
            ));
        }
    }
    let combined_planning_requests = statistics
        .total_planning_request_count()
        .checked_add(statistics.charged_failure_requests())
        .ok_or_else(|| std::io::Error::other("NISAR V2 planning request counter overflow"))?;
    let combined_planning_response_bytes = statistics
        .total_planning_response_body_bytes()
        .checked_add(statistics.charged_failure_response_bytes())
        .ok_or_else(|| std::io::Error::other("NISAR V2 planning byte counter overflow"))?;
    let validator_sha256 = physical.source_validator_sha256();
    let validator_hash = nisar_live_sha256(physical.source_validator().value.as_bytes());
    let locator_hash = nisar_live_locator_hash(asset.effective_url());

    evidence.record_preflight(
        statistics.preflight().request_count(),
        statistics.preflight().response_body_bytes(),
        "earthdata_asf_v1",
        "approved_nisar_hdf5_object",
        &locator_hash,
        &validator_hash,
    )?;
    evidence.record_metadata_prefix(
        statistics.metadata_prefix().request_count(),
        statistics.metadata_prefix().response_body_bytes(),
    )?;
    evidence.record_metadata_discovery(
        statistics.metadata_discovery().request_count(),
        statistics.metadata_discovery().response_body_bytes(),
    )?;
    evidence.record_additional_geolocation(
        statistics.additional_geolocation().request_count(),
        statistics.additional_geolocation().response_body_bytes(),
    )?;
    record_nisar_v2_category_ranges(
        evidence,
        "preflight",
        statistics.preflight(),
        source_size,
        validator_sha256,
    )?;
    record_nisar_v2_category_ranges(
        evidence,
        "metadata_prefix",
        statistics.metadata_prefix(),
        source_size,
        validator_sha256,
    )?;
    record_nisar_v2_category_ranges(
        evidence,
        "metadata_discovery",
        statistics.metadata_discovery(),
        source_size,
        validator_sha256,
    )?;
    record_nisar_v2_category_ranges(
        evidence,
        "additional_geolocation",
        statistics.additional_geolocation(),
        source_size,
        validator_sha256,
    )?;
    record_nisar_v2_category_ranges(
        evidence,
        "planning_revalidation",
        statistics.revalidation(),
        source_size,
        validator_sha256,
    )?;
    evidence.record_planning_revalidation(
        statistics.revalidation().request_count(),
        statistics.revalidation().response_body_bytes(),
    )?;

    evidence.record_plan_digests(NisarLivePlanDigestsInput {
        prepared_intent_sha256: &prepared.canonical_intent_sha256,
        final_plan_sha256: physical.final_plan_sha256(),
        physical_plan_sha256: physical.physical_plan_sha256(),
        inventory_sha256: physical.inventory_sha256(),
        inventory_evidence_sha256: physical.inventory_evidence_sha256(),
        source_graph_sha256: physical.source_graph_sha256(),
        source_validator_sha256: validator_sha256,
    })?;

    // Keep the established V1 execution and semantic identities observable on
    // the V2 path too. Rebuild them from the exact materialized part and the
    // primary (HH) window; this is read-only and issues no network requests.
    let aoi = &prepared.requested_geometry.canonical_geojson;
    let primary_polarization = prepared.selected_polarizations.first().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing polarization")
    })?;
    let compatibility_request = crate::build_live_nisar_subset_request(
        &work.item,
        aoi,
        prepared.selected_frequency.clone(),
        primary_polarization,
        "LSAR_RSLC",
        sparse_path,
    )
    .map_err(|error| std::io::Error::other(format!("V1 compatibility request: {error}")))?;
    let compatibility_metadata =
        crate::NisarSubsetMetadataSnapshotV1::from_verified_live_metadata_hdf5(
            &compatibility_request,
            physical.source_validator().clone(),
            sparse_path,
            &|| false,
        )
        .map_err(|error| std::io::Error::other(format!("V1 compatibility metadata: {error}")))?;
    let compatibility_plan = crate::live_nisar_range_plan_from_sparse_hdf5(
        &compatibility_request,
        sparse_path,
        compatibility_metadata.evidence_sha256(),
    )
    .map_err(|error| std::io::Error::other(format!("V1 compatibility plan: {error}")))?;
    let compatibility_semantic = crate::derive_nisar_live_semantic_plan_sha256(
        &compatibility_request,
        &compatibility_metadata,
        &compatibility_plan,
    )
    .map_err(|error| std::io::Error::other(format!("V1 compatibility semantic plan: {error}")))?;
    evidence.record_execution_plan(compatibility_plan.plan_sha256())?;
    evidence.record_semantic_plan(&compatibility_semantic)?;
    evidence.record_metadata_inventory(
        completed
            .verified_inventory_identity()
            .source_dataset_count(),
        completed
            .verified_inventory_identity()
            .metadata_group_binding_count(),
        completed
            .verified_inventory_identity()
            .metadata_dataset_binding_count(),
        physical.inventory_sha256(),
    )?;
    evidence.record_budget_limits(NisarLiveBudgetLimitsInput {
        max_requests: budget.max_request_count(),
        max_response_bytes: budget.max_response_body_bytes(),
        remaining_requests: budget.remaining_science_request_count(),
        remaining_response_bytes: budget.remaining_science_response_body_bytes(),
        planning_requests: combined_planning_requests,
        planning_response_bytes: combined_planning_response_bytes,
        reserved_science_requests: budget.projected_science_request_count(),
        reserved_science_response_bytes: budget.projected_science_response_body_bytes(),
        committed_science_requests: 0,
        committed_science_response_bytes: 0,
    })
}

#[cfg(feature = "nisar-subset-production")]
fn record_nisar_v2_category_ranges(
    evidence: &NisarLiveAcceptanceEvidenceSink,
    stage: &str,
    statistics: &crate::NisarSubsetBootstrapCategoryStatisticsV2,
    source_size: u64,
    validator_sha256: &str,
) -> std::io::Result<()> {
    let request_counts = if statistics.request_counts().is_empty() {
        vec![1_u64; statistics.requested_ranges().len()]
    } else {
        statistics.request_counts().to_vec()
    };
    if request_counts.len() != statistics.requested_ranges().len() {
        return Err(std::io::Error::other(
            "NISAR V2 planning Range count evidence mismatch",
        ));
    }
    evidence.begin_planning_range_snapshot(stage, source_size, validator_sha256)?;
    for (range, request_count) in statistics.requested_ranges().iter().zip(request_counts) {
        let response_bytes = range
            .end_exclusive()
            .checked_sub(range.start())
            .ok_or_else(|| std::io::Error::other("NISAR V2 invalid planning range"))?;
        evidence.record_range_observation(NisarLiveRangeObservationInput {
            stage,
            start: range.start(),
            end_exclusive: range.end_exclusive(),
            source_size_bytes: source_size,
            request_count,
            http_status: 206,
            response_body_bytes: response_bytes,
            validator_sha256,
        })?;
    }
    Ok(())
}

#[cfg(feature = "nisar-subset-production")]
trait ScienceEvidenceRecorder {
    fn record_science_range_span(
        &self,
        start: u64,
        end_exclusive: u64,
        source_size_bytes: u64,
        request_count: u64,
        response_body_bytes: u64,
        validator_sha256: &str,
    ) -> std::io::Result<()>;
    fn record_science_failures(&self, requests: u64, response_bytes: u64) -> std::io::Result<()>;
    fn record_science_totals(&self, requests: u64, response_bytes: u64) -> std::io::Result<()>;
    #[allow(clippy::too_many_arguments)]
    fn record_science_budget_limits(
        &self,
        max_requests: u64,
        max_response_bytes: u64,
        remaining_requests: u64,
        remaining_response_bytes: u64,
        planning_requests: u64,
        planning_response_bytes: u64,
        reserved_science_requests: u64,
        reserved_science_response_bytes: u64,
        committed_science_requests: u64,
        committed_science_response_bytes: u64,
    ) -> std::io::Result<()>;
}

#[cfg(all(
    feature = "nisar-subset-production",
    feature = "nisar-subset-live-acceptance"
))]
impl ScienceEvidenceRecorder for crate::nisar_live_evidence::NisarLiveAcceptanceEvidenceSink {
    fn record_science_range_span(
        &self,
        start: u64,
        end_exclusive: u64,
        source_size_bytes: u64,
        request_count: u64,
        response_body_bytes: u64,
        validator_sha256: &str,
    ) -> std::io::Result<()> {
        self.record_range_observation(NisarLiveRangeObservationInput {
            stage: "science",
            start,
            end_exclusive,
            source_size_bytes,
            request_count,
            http_status: 206,
            response_body_bytes,
            validator_sha256,
        })
    }

    fn record_science_failures(&self, requests: u64, response_bytes: u64) -> std::io::Result<()> {
        self.record_science_failures(requests, response_bytes)
    }

    fn record_science_totals(&self, requests: u64, response_bytes: u64) -> std::io::Result<()> {
        self.record_science_range(requests, response_bytes)
    }

    fn record_science_budget_limits(
        &self,
        max_requests: u64,
        max_response_bytes: u64,
        remaining_requests: u64,
        remaining_response_bytes: u64,
        planning_requests: u64,
        planning_response_bytes: u64,
        reserved_science_requests: u64,
        reserved_science_response_bytes: u64,
        committed_science_requests: u64,
        committed_science_response_bytes: u64,
    ) -> std::io::Result<()> {
        self.record_budget_limits(NisarLiveBudgetLimitsInput {
            max_requests,
            max_response_bytes,
            remaining_requests,
            remaining_response_bytes,
            planning_requests,
            planning_response_bytes,
            reserved_science_requests,
            reserved_science_response_bytes,
            committed_science_requests,
            committed_science_response_bytes,
        })
    }
}

#[cfg(all(
    feature = "nisar-subset-production",
    not(feature = "nisar-subset-live-acceptance")
))]
impl ScienceEvidenceRecorder for NisarLiveAcceptanceEvidenceSink {
    fn record_science_range_span(
        &self,
        start: u64,
        end_exclusive: u64,
        source_size_bytes: u64,
        request_count: u64,
        response_body_bytes: u64,
        validator_sha256: &str,
    ) -> std::io::Result<()> {
        self.record_range_observation(NisarLiveRangeObservationInput {
            stage: "science",
            start,
            end_exclusive,
            source_size_bytes,
            request_count,
            http_status: 206,
            response_body_bytes,
            validator_sha256,
        })
    }

    fn record_science_failures(&self, requests: u64, response_bytes: u64) -> std::io::Result<()> {
        self.record_science_failures(requests, response_bytes)
    }

    fn record_science_totals(&self, requests: u64, response_bytes: u64) -> std::io::Result<()> {
        self.record_science_range(requests, response_bytes)
    }

    fn record_science_budget_limits(
        &self,
        max_requests: u64,
        max_response_bytes: u64,
        remaining_requests: u64,
        remaining_response_bytes: u64,
        planning_requests: u64,
        planning_response_bytes: u64,
        reserved_science_requests: u64,
        reserved_science_response_bytes: u64,
        committed_science_requests: u64,
        committed_science_response_bytes: u64,
    ) -> std::io::Result<()> {
        self.record_budget_limits(NisarLiveBudgetLimitsInput {
            max_requests,
            max_response_bytes,
            remaining_requests,
            remaining_response_bytes,
            planning_requests,
            planning_response_bytes,
            reserved_science_requests,
            reserved_science_response_bytes,
            committed_science_requests,
            committed_science_response_bytes,
        })
    }
}

#[cfg(feature = "nisar-subset-production")]
fn record_nisar_v2_science_evidence(
    evidence: &NisarLiveAcceptanceEvidenceSink,
    completed: &crate::NisarSubsetPlanningCompleteV2,
    science: &crate::nisar_science_transfer_v2::NisarSubsetScienceTransferResultV2,
) -> std::io::Result<()> {
    record_nisar_v2_science_evidence_with_recorder(evidence, completed, science)
}

#[cfg(all(
    test,
    feature = "nisar-subset-production",
    feature = "nisar-subset-live-acceptance"
))]
pub(crate) fn record_nisar_v2_science_evidence_for_test(
    evidence: &crate::nisar_live_evidence::NisarLiveAcceptanceEvidenceSink,
    completed: &crate::NisarSubsetPlanningCompleteV2,
    science: &crate::nisar_science_transfer_v2::NisarSubsetScienceTransferResultV2,
) -> std::io::Result<()> {
    record_nisar_v2_science_evidence_with_recorder(evidence, completed, science)
}

#[cfg(feature = "nisar-subset-production")]
fn record_nisar_v2_science_evidence_with_recorder(
    evidence: &impl ScienceEvidenceRecorder,
    completed: &crate::NisarSubsetPlanningCompleteV2,
    science: &crate::nisar_science_transfer_v2::NisarSubsetScienceTransferResultV2,
) -> std::io::Result<()> {
    let physical = completed.physical_execution_plan();
    let accounting = science.accounting();
    if science.completed_ranges().len() != science.completed_range_request_counts().len()
        || science.completed_range_request_counts().first().copied() == Some(0)
        || (science
            .completed_range_request_counts()
            .iter()
            .filter(|&&count| count == 0)
            .count() as u64)
            != accounting.coalesced_follower_range_count()
        || science
            .completed_range_request_counts()
            .iter()
            .try_fold(0_u64, |total, count| total.checked_add(*count))
            != Some(accounting.committed_science_request_count())
    {
        return Err(std::io::Error::other(
            "NISAR V2 science completion count does not match accounting",
        ));
    }
    let mut committed_bytes = 0_u64;
    for &(start, end_exclusive) in science.completed_ranges() {
        let response_bytes = end_exclusive
            .checked_sub(start)
            .ok_or_else(|| std::io::Error::other("NISAR V2 invalid science range"))?;
        committed_bytes = committed_bytes
            .checked_add(response_bytes)
            .ok_or_else(|| std::io::Error::other("NISAR V2 science byte counter overflow"))?;
    }
    if committed_bytes != accounting.committed_science_response_body_bytes() {
        return Err(std::io::Error::other(
            "NISAR V2 science response bytes do not match accounting",
        ));
    }
    let mut http_span_requests = 0_u64;
    let mut http_span_bytes = 0_u64;
    for &(start, end_exclusive, request_count) in science.completed_http_spans() {
        let response_bytes = end_exclusive
            .checked_sub(start)
            .ok_or_else(|| std::io::Error::other("NISAR V2 invalid science HTTP span"))?;
        http_span_requests = http_span_requests
            .checked_add(request_count)
            .ok_or_else(|| std::io::Error::other("NISAR V2 science request counter overflow"))?;
        http_span_bytes = http_span_bytes
            .checked_add(response_bytes)
            .ok_or_else(|| std::io::Error::other("NISAR V2 science span byte overflow"))?;
        evidence.record_science_range_span(
            start,
            end_exclusive,
            physical.source_size(),
            request_count,
            response_bytes,
            physical.source_validator_sha256(),
        )?;
    }
    let expected_wire_science_bytes = accounting
        .committed_science_response_body_bytes()
        .checked_add(accounting.coalesced_gap_response_body_bytes())
        .ok_or_else(|| std::io::Error::other("NISAR V2 science wire byte overflow"))?;
    if http_span_requests != accounting.committed_science_request_count()
        || http_span_bytes != expected_wire_science_bytes
    {
        return Err(std::io::Error::other(
            "NISAR V2 science HTTP span totals do not match accounting",
        ));
    }
    let failed_bytes = accounting
        .observed_science_response_body_bytes()
        .checked_sub(expected_wire_science_bytes)
        .ok_or_else(|| {
            std::io::Error::other("science observed byte count below committed bytes")
        })?;
    if accounting.science_request_count()
        != accounting
            .committed_science_request_count()
            .checked_add(accounting.failed_science_request_count())
            .ok_or_else(|| std::io::Error::other("science request overflow"))?
        || accounting.indeterminate_science_request_count() != 0
        || accounting.indeterminate_science_response_body_bytes() != 0
    {
        return Err(std::io::Error::other(
            "science failure ledger is incomplete",
        ));
    }
    evidence.record_science_failures(accounting.failed_science_request_count(), failed_bytes)?;
    evidence.record_science_totals(
        accounting.committed_science_request_count(),
        expected_wire_science_bytes,
    )?;
    let remaining_requests = science
        .max_request_count()
        .checked_sub(accounting.planning_request_count())
        .and_then(|value| value.checked_sub(accounting.reserved_science_request_count()))
        .ok_or_else(|| std::io::Error::other("NISAR V2 remaining request budget underflow"))?;
    if accounting.reserved_science_request_count() > science.max_science_request_count() {
        return Err(std::io::Error::other(
            "NISAR V2 effective science request budget exceeded",
        ));
    }
    let remaining_response_bytes = science
        .max_response_body_bytes()
        .checked_sub(accounting.planning_response_body_bytes())
        .and_then(|value| value.checked_sub(accounting.reserved_science_response_body_bytes()))
        .ok_or_else(|| std::io::Error::other("NISAR V2 remaining byte budget underflow"))?;
    evidence.record_science_budget_limits(
        science.max_request_count(),
        science.max_response_body_bytes(),
        remaining_requests,
        remaining_response_bytes,
        accounting.planning_request_count(),
        accounting.planning_response_body_bytes(),
        accounting.reserved_science_request_count(),
        accounting.reserved_science_response_body_bytes(),
        accounting.committed_science_request_count(),
        accounting.committed_science_response_body_bytes(),
    )
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_live_locator_hash(url: &reqwest::Url) -> String {
    let mut identity = String::new();
    identity.push_str(url.scheme());
    identity.push_str("://");
    identity.push_str(url.host_str().unwrap_or_default());
    identity.push_str(url.path());
    nisar_live_sha256(identity.as_bytes())
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_live_sha256(value: &[u8]) -> String {
    format!("{:x}", Sha256::digest(value))
}

#[cfg(feature = "nisar-subset-production")]
impl ProductionDownloadWorker {
    fn execute_nisar_remote_subset(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        let task_id = work.task.task_id.clone();
        let item_id = work.item.item_id.clone();
        let evidence = self.live_evidence.as_deref();
        if let Some(evidence) = evidence {
            if evidence.mark_running().is_err() {
                let (code, reason_zh, retryable) = nisar_live_evidence_write_failure();
                let _ = evidence.record_failure(code);
                return failure_result(
                    &work,
                    work.task.output_root.clone(),
                    code,
                    reason_zh,
                    retryable,
                );
            }
        }
        let result = self.run_nisar_remote_subset(&work, &control, progress, evidence);
        if control.is_user_cancelled() && work.task.initial_selected_item_ids.len() == 1 {
            let workspace_root = work
                .task
                .output_root
                .join(".insar-nisar-range")
                .join(&work.task.task_id);
            let _ = Hdf5RangeWorkspaceV1::cleanup_if_unlocked(&workspace_root);
        }
        match result {
            Ok((destination, bytes_written)) => {
                if let Some(evidence) = evidence {
                    if evidence.finish_pass().is_err() {
                        let (code, reason_zh, retryable) = nisar_live_evidence_write_failure();
                        let _ = evidence.record_failure(code);
                        return failure_result(
                            &work,
                            work.task.output_root.clone(),
                            code,
                            reason_zh,
                            retryable,
                        );
                    }
                }
                DownloadItemResult {
                    task_id,
                    item_id,
                    outcome: if control.is_user_cancelled() {
                        DownloadOutcome::Cancelled
                    } else if control.is_cancelled() {
                        DownloadOutcome::Interrupted
                    } else {
                        DownloadOutcome::Completed
                    },
                    destination,
                    bytes_written,
                    attempt_count: 1,
                    failure: None,
                    finished_at: timestamp_now(),
                }
            }
            Err((code, reason_zh, retryable)) => {
                if let Some(evidence) = evidence {
                    let _ = evidence.finish_failure(code);
                }
                failure_result(
                    &work,
                    work.task.output_root.clone(),
                    code,
                    reason_zh,
                    retryable,
                )
            }
        }
    }

    fn run_nisar_remote_subset(
        &self,
        work: &DownloadWork,
        control: &WorkerControl,
        progress: &mut dyn FnMut(DownloadItemProgress),
        evidence: Option<&NisarLiveAcceptanceEvidenceSink>,
    ) -> Result<(PathBuf, u64), (&'static str, &'static str, bool)> {
        let cancelled = || control.is_cancelled();
        let frequency = match work
            .item
            .metadata
            .get("subset_frequency")
            .and_then(|value| value.as_str())
        {
            Some("A") => NisarSubsetFrequency::A,
            Some("B") => NisarSubsetFrequency::B,
            _ => {
                return Err((
                    "NISAR_SUBSET_SELECTION_INVALID",
                    "NISAR 频率选择无效。",
                    false,
                ));
            }
        };
        let polarization = work
            .item
            .metadata
            .get("subset_polarization")
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
            .ok_or((
                "NISAR_SUBSET_SELECTION_INVALID",
                "NISAR 极化选择无效。",
                false,
            ))?;
        if let Some(evidence) = evidence {
            let source = work.item.asset_access.as_ref();
            evidence
                .record_scope(
                    &work.item.display_name,
                    source
                        .and_then(|asset| asset.expected_size_bytes)
                        .unwrap_or(0),
                    source
                        .and_then(|asset| asset.checksum_algorithm.as_deref())
                        .unwrap_or("not_observed"),
                    source
                        .and_then(|asset| asset.checksum_value.as_deref())
                        .unwrap_or("not_observed"),
                    frequency.clone(),
                    polarization,
                )
                .map_err(|_| nisar_live_evidence_write_failure())?;
        }
        let aoi = work
            .item
            .metadata
            .get("subset_aoi_geojson")
            .and_then(|value| value.as_object())
            .ok_or((
                "NISAR_SUBSET_REQUEST_INVALID",
                "NISAR 子集任务缺少冻结 AOI。",
                false,
            ))?;
        let expected_size = work
            .item
            .asset_access
            .as_ref()
            .and_then(|asset| asset.expected_size_bytes)
            .ok_or((
                "NISAR_SUBSET_SOURCE_INVALID",
                "NISAR 源产品缺少冻结文件大小。",
                false,
            ))?;
        let checksum_algorithm = work
            .item
            .asset_access
            .as_ref()
            .and_then(|asset| asset.checksum_algorithm.as_deref())
            .ok_or((
                "NISAR_SUBSET_SOURCE_INVALID",
                "NISAR 源产品缺少冻结完整性算法。",
                false,
            ))?;
        let checksum = work
            .item
            .asset_access
            .as_ref()
            .and_then(|asset| asset.checksum_value.as_deref())
            .ok_or((
                "NISAR_SUBSET_SOURCE_INVALID",
                "NISAR 源产品缺少冻结完整性值。",
                false,
            ))?;
        let mut asset = self
            .resolver_runtime_for_use()
            .resolve_for_nisar_remote_subset(&work.item, &cancelled)
            .map_err(|error| {
                if error.code() == "DL004" {
                    (
                        "NISAR_SUBSET_CREDENTIAL_OR_PERMISSION",
                        "NISAR 下载需要有效的 Earthdata 登录凭据，或当前账户没有该产品权限。",
                        false,
                    )
                } else {
                    (
                        "NISAR_SUBSET_RESOLUTION_FAILED",
                        "NISAR 源产品解析失败，未回退到完整文件下载。",
                        error.retryable(),
                    )
                }
            })?;
        asset = asset
            .with_expected_size(Some(expected_size))
            .with_checksum(Some(
                ResolvedChecksum::new(checksum_algorithm, checksum).map_err(|_| {
                    (
                        "NISAR_SUBSET_SOURCE_INVALID",
                        "NISAR 源产品完整性值格式无效。",
                        false,
                    )
                })?,
            ));
        let network_budget =
            NisarLiveNetworkBudgetV1::new(expected_size).map_err(map_nisar_range_error)?;
        let preflight = preflight_live_nisar_source_with_budget(
            &self.transfer,
            &asset,
            expected_size,
            &cancelled,
            Some(&network_budget),
        )
        .map_err(map_nisar_range_error)?;
        let transport_admission = preflight
            .admission_facts(expected_size)
            .map_err(map_nisar_range_error)?;
        let preflight_requests = preflight.request_count();
        let preflight_response_body_bytes = preflight.response_body_bytes();
        if let Some(evidence) = evidence {
            evidence
                .record_preflight(
                    preflight_requests,
                    preflight_response_body_bytes,
                    preflight.final_host_class(),
                    preflight.final_path_class(),
                    preflight.locator_hash(),
                    preflight.validator_hash(),
                )
                .map_err(|_| nisar_live_evidence_write_failure())?;
        }
        let source_validator = preflight.into_source_validator();
        asset = asset.with_remote_validator(RemoteValidator {
            etag: Some(source_validator.value.clone()),
            last_modified: None,
            content_length: Some(source_validator.content_length),
        });
        if cancelled() {
            return Err(("DL001", "下载已取消。", false));
        }
        let workspace_root = work
            .task
            .output_root
            .join(".insar-nisar-range")
            .join(&work.task.task_id);
        let workspace = Hdf5RangeWorkspaceV1::new(workspace_root).map_err(|_| {
            (
                "NISAR_SUBSET_WORKSPACE_FAILED",
                "NISAR 子集 Range 工作区不可用。",
                false,
            )
        })?;
        let metadata_prefetch = prefetch_live_nisar_metadata_with_budget(
            &self.transfer,
            &asset,
            &workspace,
            &source_validator,
            expected_size,
            &cancelled,
            Some(&network_budget),
        )
        .map_err(map_nisar_range_error)?;
        if let Some(evidence) = evidence {
            evidence
                .record_metadata_prefix(
                    metadata_prefetch.request_count(),
                    metadata_prefetch.response_body_bytes(),
                )
                .map_err(|_| nisar_live_evidence_write_failure())?;
        }
        let metadata_discovery = discover_live_nisar_metadata_chunks_with_budget(
            &self.transfer,
            &asset,
            &workspace,
            &source_validator,
            expected_size,
            &cancelled,
            Some(&network_budget),
        )
        .map_err(map_nisar_range_error)?;
        if let Some(evidence) = evidence {
            evidence
                .record_metadata_discovery(
                    metadata_discovery.request_count,
                    metadata_discovery.response_body_bytes,
                )
                .map_err(|_| nisar_live_evidence_write_failure())?;
        }
        let request = build_live_nisar_subset_request(
            &work.item,
            aoi,
            frequency,
            polarization,
            "LSAR_RSLC",
            &workspace.part_path(),
        )
        .map_err(|error| {
            if error == Hdf5RangeTransferError::RangeBytesExceeded {
                return (
                    "NISAR_SUBSET_RESOURCE_BUDGET_EXCEEDED",
                    "NISAR subset physical byte plan exceeds the bounded transfer budget.",
                    false,
                );
            }
            (
                "NISAR_SUBSET_MAPPING_UNAVAILABLE",
                "NISAR 元数据中没有足够的地理定位网格来映射当前 AOI。",
                false,
            )
        })?;
        if let Some(evidence) = evidence {
            evidence
                .record_aoi_digest(&request.request.aoi_sha256)
                .map_err(|_| nisar_live_evidence_write_failure())?;
            if let Some(window) = request.mapping.windows.first() {
                evidence
                    .record_geometry(
                        window.line_start,
                        window.line_end_exclusive,
                        window.sample_start,
                        window.sample_end_exclusive,
                    )
                    .map_err(|_| nisar_live_evidence_write_failure())?;
            }
        }
        let metadata_snapshot = NisarSubsetMetadataSnapshotV1::from_verified_live_metadata_hdf5(
            &request,
            source_validator.clone(),
            &workspace.part_path(),
            &cancelled,
        )
        .map_err(|_| {
            (
                "NISAR_SUBSET_METADATA_INVALID",
                "NISAR 元数据结构校验失败，未写入最终文件。",
                false,
            )
        })?;
        if let Some(evidence) = evidence {
            evidence
                .record_metadata_inventory(
                    metadata_snapshot.source_dataset_count(),
                    metadata_snapshot.metadata_group_binding_count(),
                    metadata_snapshot.metadata_dataset_binding_count(),
                    metadata_snapshot.source_inventory_sha256(),
                )
                .map_err(|_| nisar_live_evidence_write_failure())?;
        }
        let plan = live_nisar_range_plan_from_sparse_hdf5(
            &request,
            &workspace.part_path(),
            metadata_snapshot.evidence_sha256(),
        )
        .map_err(|_| {
            (
                "NISAR_SUBSET_RANGE_PLAN_INVALID",
                "NISAR 子集 Range 计划与实际 HDF5 布局不一致。",
                false,
            )
        })?;
        if let Some(evidence) = evidence {
            evidence
                .record_execution_plan(plan.plan_sha256())
                .map_err(|_| nisar_live_evidence_write_failure())?;
        }
        let semantic_plan_sha256 =
            derive_nisar_live_semantic_plan_sha256(&request, &metadata_snapshot, &plan).map_err(
                |_| {
                    (
                        "NISAR_SUBSET_SEMANTIC_PLAN_INVALID",
                        "NISAR 瀛愰泦璇箟璁″垝鏃犳硶寤虹珛锛屾湭杩涘叆浼犺緭銆?",
                        false,
                    )
                },
            )?;
        if let Some(evidence) = evidence {
            evidence
                .record_semantic_plan(&semantic_plan_sha256)
                .map_err(|_| nisar_live_evidence_write_failure())?;
        }
        validate_nisar_live_admission(
            &work.item,
            &request,
            &metadata_snapshot,
            &plan,
            &source_validator,
            &transport_admission,
            &network_budget,
        )
        .map_err(|error| {
            (
                error.code(),
                "NISAR live admission failed an explicit source, transport, request, mapping, metadata, physical-plan, or budget invariant.",
                false,
            )
        })?;
        #[cfg(feature = "nisar-subset-live-acceptance")]
        if let Some(gate) = self.nisar_isce3_geometry_gate.as_ref() {
            crate::nisar_isce3_oracle::enforce_isce3_geometry_gate(
                gate,
                &request,
                &metadata_snapshot,
                &workspace.part_path(),
                aoi,
            )
            .map_err(|error| {
                (
                    error.code(),
                    "NISAR independent ISCE3 geometry gate did not admit science Range execution.",
                    false,
                )
            })?;
        }
        seed_live_metadata_range(
            &workspace,
            &request,
            &plan,
            &source_validator,
            metadata_prefetch.prefix_sha256(),
            &timestamp_now(),
        )
        .map_err(|_| {
            (
                "NISAR_SUBSET_METADATA_SEED_FAILED",
                "NISAR 元数据 Range 无法安全写入工作区。",
                false,
            )
        })?;
        let range_transfer = OfflineHdf5RangeTransfer::new_shared(
            Arc::clone(&self.transfer),
            &request,
            &work.item,
            asset,
            workspace.clone(),
            Arc::clone(&self.destination_lease),
        )
        .map_err(|_| {
            (
                "NISAR_SUBSET_TRANSFER_BIND_FAILED",
                "NISAR 子集 Range 传输绑定失败。",
                false,
            )
        })?;
        let transfer_result = range_transfer
            .execute_with_nisar_budget(
                &request,
                &plan,
                &timestamp_now(),
                &cancelled,
                &network_budget,
            )
            .map_err(map_nisar_range_error)?;
        drop(range_transfer);
        // The transfer checkpoint deliberately counts the seeded metadata
        // prefix as materialized bytes.  Network accounting must count only
        // science response bodies here; the prefix is already accounted for
        // by metadata_prefetch above.
        let science_response_body_bytes = transfer_result
            .metrics()
            .response_body_bytes
            .checked_sub(crate::NISAR_LIVE_METADATA_PREFIX_BYTES)
            .ok_or_else(|| map_nisar_range_error(Hdf5RangeTransferError::RecoveryInvalid))?;
        if let Some(evidence) = evidence {
            evidence
                .record_science_range(
                    transfer_result.metrics().request_count,
                    science_response_body_bytes,
                )
                .map_err(|_| nisar_live_evidence_write_failure())?;
        }
        let total_requests = preflight_requests
            .checked_add(metadata_prefetch.request_count())
            .and_then(|value| value.checked_add(metadata_discovery.request_count))
            .and_then(|value| value.checked_add(transfer_result.metrics().request_count))
            .ok_or_else(|| map_nisar_range_error(Hdf5RangeTransferError::RangeCountExceeded))?;
        let total_response_body_bytes = preflight_response_body_bytes
            .checked_add(metadata_prefetch.response_body_bytes())
            .and_then(|value| value.checked_add(metadata_discovery.response_body_bytes))
            .and_then(|value| value.checked_add(science_response_body_bytes))
            .ok_or_else(|| map_nisar_range_error(Hdf5RangeTransferError::RangeBytesExceeded))?;
        network_budget
            .validate_actual(total_requests, total_response_body_bytes)
            .map_err(map_nisar_range_error)?;
        let writer = OfflineNisarSubsetWriter::new(
            work.task.output_root.clone(),
            Arc::clone(&self.destination_lease),
        )
        .map_err(|_| {
            (
                "NISAR_SUBSET_WRITER_INIT_FAILED",
                "NISAR 子集写入器初始化失败。",
                false,
            )
        })?;
        let written = writer
            .write_and_validate(
                &request,
                &plan,
                &transfer_result,
                &workspace,
                &metadata_snapshot,
                &cancelled,
            )
            .map_err(|_| {
                (
                    "NISAR_SUBSET_VALIDATION_FAILED",
                    "NISAR 子集科学结构校验失败，未保留最终产物。",
                    false,
                )
            })?;
        if let Some(evidence) = evidence {
            evidence
                .record_output(written.manifest())
                .map_err(|_| nisar_live_evidence_write_failure())?;
        }
        let bytes_written = std::fs::metadata(written.artifact_path())
            .map_err(|_| {
                (
                    "NISAR_SUBSET_OUTPUT_MISSING",
                    "NISAR 子集最终文件未生成。",
                    false,
                )
            })?
            .len();
        workspace.cleanup_after_success().map_err(|_| {
            (
                "NISAR_SUBSET_CLEANUP_FAILED",
                "NISAR 子集最终产物已验证，但临时 Range 工作区未能安全清理。",
                true,
            )
        })?;
        #[cfg(feature = "nisar-subset-live-acceptance")]
        if let Some(evidence) = evidence {
            evidence
                .mark_cleanup_completed(true)
                .map_err(|_| nisar_live_evidence_write_failure())?;
        }
        progress(DownloadItemProgress {
            task_id: work.task.task_id.clone(),
            item_id: work.item.item_id.clone(),
            status: DownloadItemStatus::Completed,
            bytes_completed: bytes_written,
            total_bytes: Some(bytes_written),
            bytes_per_second: bytes_written as f64,
            attempt: 1,
            updated_at: timestamp_now(),
        });
        Ok((written.artifact_path().to_path_buf(), bytes_written))
    }
}

#[cfg(feature = "nisar-subset-production")]
fn map_nisar_range_error(error: Hdf5RangeTransferError) -> (&'static str, &'static str, bool) {
    match error {
        Hdf5RangeTransferError::Cancelled => ("DL001", "下载已取消。", false),
        Hdf5RangeTransferError::CredentialsRequired => (
            "NISAR_SUBSET_CREDENTIAL_OR_PERMISSION",
            "NISAR 下载需要有效的 Earthdata 登录凭据，或当前账户没有该产品权限。",
            false,
        ),
        Hdf5RangeTransferError::StrongValidatorRequired
        | Hdf5RangeTransferError::WeakEtagRejected => (
            "NISAR_SUBSET_STRONG_VALIDATOR_FAILED",
            "NISAR 子集要求冻结的强 ETag，未接受弱校验器或无校验器响应。",
            false,
        ),
        Hdf5RangeTransferError::SourceChanged => (
            "NISAR_SUBSET_SOURCE_CHANGED",
            "NISAR 源产品强校验器在 Range 过程中发生变化，已终止子集任务。",
            false,
        ),
        Hdf5RangeTransferError::RangeUnsupported => (
            "NISAR_SUBSET_RANGE_UNSUPPORTED",
            "NISAR 源站未返回受支持的精确 Range 响应（包括 HTTP 200）。",
            false,
        ),
        Hdf5RangeTransferError::RangeNotSatisfiable => (
            "NISAR_SUBSET_RANGE_NOT_SATISFIABLE",
            "NISAR 源站拒绝了请求的物理 Range。",
            false,
        ),
        Hdf5RangeTransferError::ResponseInvalid => (
            "NISAR_SUBSET_RESPONSE_INVALID",
            "NISAR Range 响应的 ETag、Content-Range 或响应协议无效。",
            false,
        ),
        Hdf5RangeTransferError::MalformedContentRange => (
            "NISAR_SUBSET_MALFORMED_CONTENT_RANGE",
            "NISAR Range response Content-Range format or values do not match the request.",
            false,
        ),
        Hdf5RangeTransferError::PartialResponse => (
            "NISAR_SUBSET_PARTIAL_RESPONSE",
            "NISAR Range 响应未完整到达，未提升不完整产物。",
            true,
        ),
        Hdf5RangeTransferError::Transport => (
            "NISAR_SUBSET_TRANSPORT_FAILED",
            "NISAR Range 传输发生暂态网络错误，未回退到完整产品。",
            true,
        ),
        Hdf5RangeTransferError::RangeCountExceeded => (
            "NISAR_SUBSET_REQUEST_BUDGET_EXCEEDED",
            "NISAR 子集请求数将在超出受控网络预算前终止。",
            false,
        ),
        Hdf5RangeTransferError::RangeBytesExceeded => (
            "NISAR_SUBSET_BYTE_BUDGET_EXCEEDED",
            "NISAR 子集响应字节将在超出受控网络预算前终止。",
            false,
        ),
        Hdf5RangeTransferError::Persistence
        | Hdf5RangeTransferError::WorkspaceInvalid
        | Hdf5RangeTransferError::WorkspaceBusy
        | Hdf5RangeTransferError::RecoveryInvalid => (
            "NISAR_SUBSET_PERSISTENCE_FAILED",
            "NISAR 子集工作区或恢复证据无法持久化，未提升最终产物。",
            false,
        ),
        Hdf5RangeTransferError::WindowIdentityMismatch
        | Hdf5RangeTransferError::RangeOverlap
        | Hdf5RangeTransferError::ChunkIdentityDuplicate
        | Hdf5RangeTransferError::RangeInvalid
        | Hdf5RangeTransferError::RemoteByteTotalMismatch => (
            "NISAR_SUBSET_RANGE_INVALID",
            "NISAR 子集物理 Range 或窗口身份校验失败。",
            false,
        ),
    }
}

impl ProductionDownloadWorker {
    fn publish_zero_transfer_speed(
        &self,
        task_id: &str,
        item_id: &str,
        attempt: u32,
        control: &WorkerControl,
        bytes_completed: u64,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) {
        progress(DownloadItemProgress {
            task_id: task_id.to_owned(),
            item_id: item_id.to_owned(),
            status: if control.is_paused() {
                DownloadItemStatus::Paused
            } else {
                DownloadItemStatus::Active
            },
            bytes_completed,
            total_bytes: None,
            bytes_per_second: 0.0,
            attempt: u64::from(attempt),
            updated_at: timestamp_now(),
        });
    }

    fn publish_transfer_update(
        &self,
        task_id: &str,
        item_id: &str,
        control: &WorkerControl,
        update: TransferUpdate,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) {
        let now = Instant::now();
        match update {
            TransferUpdate::BodyStarted {
                attempt,
                bytes_completed,
            } => {
                let _ = self.transfer_activity.body_started_at_bytes(
                    task_id,
                    item_id,
                    attempt,
                    bytes_completed,
                    now,
                );
                // A resumed body starts at zero throughput. Initial body
                // start remains silent so clean one-shot transfers keep their
                // existing progress callback contract.
                if bytes_completed > 0 {
                    self.publish_zero_transfer_speed(
                        task_id,
                        item_id,
                        attempt,
                        control,
                        bytes_completed,
                        progress,
                    );
                }
            }
            TransferUpdate::Progress(value) => {
                let _ = self.transfer_activity.observe_bytes(
                    task_id,
                    item_id,
                    value.attempt,
                    value.bytes_completed,
                    now,
                );
                let completed = value.total_bytes == Some(value.bytes_completed);
                let bytes_per_second = if completed {
                    0.0
                } else {
                    self.transfer_activity
                        .member_bytes_per_second(task_id, item_id, value.attempt)
                        .unwrap_or(0.0)
                };
                progress(DownloadItemProgress {
                    task_id: task_id.to_owned(),
                    item_id: item_id.to_owned(),
                    status: if control.is_paused() {
                        DownloadItemStatus::Paused
                    } else {
                        DownloadItemStatus::Active
                    },
                    bytes_completed: value.bytes_completed,
                    total_bytes: value.total_bytes,
                    bytes_per_second,
                    attempt: u64::from(value.attempt),
                    updated_at: timestamp_now(),
                });
            }
            TransferUpdate::BodyStopped { attempt } => {
                let bytes_completed = self
                    .transfer_activity
                    .member_bytes_completed(task_id, item_id, attempt);
                let _ = self
                    .transfer_activity
                    .body_stopped(task_id, item_id, attempt, now);
                let stalled = self
                    .zero_speed_bodies
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&(task_id.to_owned(), item_id.to_owned(), attempt));
                if stalled || control.is_paused() || control.is_cancelled() {
                    self.publish_zero_transfer_speed(
                        task_id,
                        item_id,
                        attempt,
                        control,
                        bytes_completed,
                        progress,
                    );
                }
            }
            TransferUpdate::EnterVerifying { attempt } => {
                let _ = self
                    .transfer_activity
                    .body_stopped(task_id, item_id, attempt, now);
                self.zero_speed_bodies
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&(task_id.to_owned(), item_id.to_owned(), attempt));
                control.enter_verifying();
            }
            TransferUpdate::PreparingRetry { .. } => {
                control.exit_verifying();
            }
            TransferUpdate::StallReconnect { attempt } => {
                let bytes_completed = self
                    .transfer_activity
                    .member_bytes_completed(task_id, item_id, attempt);
                let _ = self.transfer_activity.record_stall_reconnect(task_id, now);
                self.zero_speed_bodies
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((task_id.to_owned(), item_id.to_owned(), attempt));
                self.publish_zero_transfer_speed(
                    task_id,
                    item_id,
                    attempt,
                    control,
                    bytes_completed,
                    progress,
                );
            }
            TransferUpdate::ThroughputStalled {
                attempt,
                bytes_completed,
            } => {
                self.zero_speed_bodies
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((task_id.to_owned(), item_id.to_owned(), attempt));
                self.publish_zero_transfer_speed(
                    task_id,
                    item_id,
                    attempt,
                    control,
                    bytes_completed,
                    progress,
                );
            }
        }
    }

    fn resolver_transfer(&self, policy: crate::AuthRefreshPolicyId) -> &dyn TransferBackend {
        if policy == crate::AuthRefreshPolicyId::UsgsM2mSignedUrlV1 {
            if let Some(transfer) = self.usgs_transfer.as_deref() {
                return transfer;
            }
        }
        if matches!(
            policy,
            crate::AuthRefreshPolicyId::PlanetaryComputerSasV1
                | crate::AuthRefreshPolicyId::PublicAnonymousHttpsV1
        ) {
            return self.mpc_transfer.as_ref();
        }
        if policy == crate::AuthRefreshPolicyId::BhoonidhiOAuthBearerV1 {
            if let Some(transfer) = self.bhoonidhi_transfer.as_deref() {
                return transfer;
            }
        }
        if policy == crate::AuthRefreshPolicyId::CdseOAuthBearerV1 {
            if let Some(transfer) = self.cdse_transfer.as_deref() {
                return transfer;
            }
        }
        self.transfer_backends.select()
    }

    fn acquire_destination_lease(
        &self,
        destination: &std::path::Path,
        control: &WorkerControl,
    ) -> Result<DestinationLeaseGuard, DestinationLeaseError> {
        self.destination_lease
            .acquire_for_worker(destination, control)
    }

    fn destination_lease_failure(
        work: &DownloadWork,
        destination: &std::path::Path,
        control: &WorkerControl,
        error: DestinationLeaseError,
    ) -> DownloadItemResult {
        match error {
            DestinationLeaseError::Cancelled => DownloadItemResult {
                task_id: work.task.task_id.clone(),
                item_id: work.item.item_id.clone(),
                outcome: if control.is_user_cancelled() {
                    DownloadOutcome::Cancelled
                } else {
                    DownloadOutcome::Interrupted
                },
                destination: destination.to_path_buf(),
                bytes_written: 0,
                attempt_count: 0,
                failure: None,
                finished_at: timestamp_now(),
            },
            DestinationLeaseError::InvalidIdentity
            | DestinationLeaseError::Unavailable
            | DestinationLeaseError::InvariantViolation => failure_result(
                work,
                destination.to_path_buf(),
                "DL005",
                "下载目标写入所有权不可用，未开始写入文件。",
                false,
            ),
        }
    }

    fn execute_legacy(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        store: Option<&NisarExecutionPlanFreezeAuthority>,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        let burst_asset = is_burst_asset(&work);
        let provider = match DownloadProviderKind::from_provider_id(&work.task.provider_id) {
            Some(value) => value,
            None => {
                return failure_result(
                    &work,
                    work.task.output_root.clone(),
                    "DL005",
                    "该数据源暂不支持直接下载",
                    false,
                );
            }
        };
        let resolved = match provider {
            DownloadProviderKind::Orbit => {
                let requested_orbit_type = match work
                    .item
                    .payload
                    .get("requested_orbit_type")
                    .and_then(|v| v.as_str())
                {
                    Some("RESORB") => insar_core::OrbitProductType::RESORB,
                    _ => insar_core::OrbitProductType::POEORB,
                };
                self.orbit
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .resolve_with_orbit_type(
                        &work.item.item_id,
                        work.item.acquisition_datetime.as_deref(),
                        requested_orbit_type,
                        &|| control.is_cancelled(),
                    )
            }
            DownloadProviderKind::AsfSentinel1 => match sentinel_resolution_plan(&work) {
                Ok(SentinelResolutionPlan::Frozen {
                    url,
                    file_name,
                    expected_size,
                }) => resolve_frozen_asf_asset(&work.item.item_id, &url, &file_name, expected_size),
                Ok(SentinelResolutionPlan::Metadata {
                    file_name,
                    product_type,
                }) => resolve_asf_download(
                    &*self.asf.read().unwrap_or_else(|e| e.into_inner()),
                    &work.item.item_id,
                    &file_name,
                    &product_type,
                    &|| control.is_cancelled(),
                ),
                Err(error) => {
                    return failure_result(
                        &work,
                        work.task.output_root.clone(),
                        error.code,
                        error.reason_zh,
                        false,
                    );
                }
            },
            DownloadProviderKind::AsfCatalog => {
                if is_seasat_work(&work) {
                    match seasat_resolution_plan(&work) {
                        Ok(plan) => resolve_frozen_asf_asset(
                            &work.item.item_id,
                            &plan.url,
                            &plan.file_name,
                            plan.expected_size,
                        ),
                        Err(error) => {
                            return failure_result(
                                &work,
                                work.task.output_root.clone(),
                                error.code,
                                error.reason_zh,
                                false,
                            );
                        }
                    }
                } else {
                    let file_name = if burst_asset {
                        match work
                            .item
                            .payload
                            .get("file_name")
                            .and_then(serde_json::Value::as_str)
                            .filter(|value| !value.trim().is_empty())
                        {
                            Some(value) => value.to_string(),
                            None => {
                                return failure_result(
                                    &work,
                                    work.task.output_root.clone(),
                                    "ASF_BURST_ASSET_INVALID",
                                    "Burst 任务缺少冻结的官方资产文件名，未回退到场景名。",
                                    false,
                                );
                            }
                        }
                    } else {
                        frozen_file_name(&work)
                    };
                    let Some(url) = work
                        .item
                        .payload
                        .get("download_url")
                        .and_then(serde_json::Value::as_str)
                    else {
                        return failure_result(
                            &work,
                            work.task.output_root.clone(),
                            "DL004",
                            "ASF 产品快照缺少下载地址，请重新检索。",
                            false,
                        );
                    };
                    let expected_size = work
                        .item
                        .payload
                        .get("file_size_remote")
                        .and_then(serde_json::Value::as_u64)
                        .filter(|&size| size > 0);
                    #[cfg(test)]
                    let allow_loopback = self.allow_loopback_frozen_url_for_test;
                    #[cfg(not(test))]
                    let allow_loopback = false;
                    resolve_frozen_asf_asset_with_loopback(
                        &work.item.item_id,
                        url,
                        &file_name,
                        expected_size,
                        allow_loopback,
                    )
                }
            }
        };
        let resolved = match resolved {
            Ok(value) => value,
            Err(error) => {
                return failure_result(
                    &work,
                    work.task.output_root.clone(),
                    &error.code,
                    &error.user_message,
                    error.code != "DL003" && error.code != "DL004",
                );
            }
        };
        self.transfer_resolved(work, resolved, provider, control, store, progress)
    }
}

impl ProductionDownloadWorker {
    fn execute_resolver_authoritative(
        &self,
        work: DownloadWork,
        eligible: &crate::EligibleResolverAsset,
        control: WorkerControl,
        store: Option<&NisarExecutionPlanFreezeAuthority>,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        let Some(file_name) = eligible.frozen_access.file_name.as_deref() else {
            return failure_result(
                &work,
                work.task.output_root.clone(),
                "DL005",
                "冻结的 Resolver 资产缺少文件名，未回退到 Legacy 下载。",
                false,
            );
        };
        let target = plan_work_target(&work, file_name);
        let destination = match target {
            Ok(destination) => destination,
            Err(error) => {
                return failure_result(
                    &work,
                    work.task.output_root.clone(),
                    error.code(),
                    error.reason_zh(),
                    false,
                );
            }
        };
        let _destination_lease = match self.acquire_destination_lease(&destination, &control) {
            Ok(guard) => guard,
            Err(error) => {
                return Self::destination_lease_failure(&work, &destination, &control, error)
            }
        };
        // Downloader D3: an existing planned file is decided before the
        // session, resolution, credentials and network admission.
        let frozen_checksum = frozen_resolver_checksum(&eligible.frozen_access);
        let gate_request = GateRequest {
            work: &work,
            destination: &destination,
            file_name,
            authoritative_size: authoritative_reuse_size(eligible),
            checksum: frozen_checksum.as_ref(),
            reuse_needs_validation: eligible.has_artifact_validation_plan(),
            store,
            control: &control,
        };
        let passage = match pass_local_reuse_gate(&gate_request) {
            Ok(passage) => passage,
            Err(result) => return *result,
        };
        if !eligible.has_artifact_validation_plan() {
            match complete_local_resolver_artifact(&work, eligible, &destination) {
                Ok(Some(result)) => {
                    if result.outcome == DownloadOutcome::Completed {
                        record_local_landing(&gate_request, passage, None);
                    }
                    return result;
                }
                Ok(None) => {}
                Err(error) => {
                    return failure_result(
                        &work,
                        destination,
                        error.code(),
                        error.reason_zh(),
                        false,
                    );
                }
            }
        }
        let task_id = work.task.task_id.clone();
        let item_id = work.item.item_id.clone();
        let transfer = self.resolver_transfer(eligible.policy.auth_refresh_policy_id);
        let admission = if eligible.policy.auth_refresh_policy_id
            == crate::AuthRefreshPolicyId::BhoonidhiOAuthBearerV1
        {
            Arc::clone(&self.bhoonidhi_admission)
        } else {
            Arc::clone(&self.admission)
        };
        let admitted = AdmittedTransferBackend::new(transfer, admission);
        let result = self
            .resolver_runtime_for_use()
            .execute_resolver_authoritative(
                &admitted,
                eligible,
                &task_id,
                &item_id,
                destination.clone(),
                &|| control.is_cancelled(),
                &|| control.is_paused(),
                &mut |update| {
                    self.publish_transfer_update(&task_id, &item_id, &control, update, progress);
                },
            );
        match result {
            Ok(result) => {
                let outcome = if result.outcome == DownloadOutcome::Interrupted
                    && control.is_user_cancelled()
                {
                    DownloadOutcome::Cancelled
                } else {
                    result.outcome
                };
                if outcome == DownloadOutcome::Completed {
                    record_local_landing(&gate_request, passage, None);
                } else if outcome == DownloadOutcome::Skipped {
                    record_deferred_reuse(&gate_request, passage, result.bytes_written);
                }
                DownloadItemResult {
                    task_id,
                    item_id,
                    outcome,
                    destination,
                    bytes_written: result.bytes_written,
                    attempt_count: u64::from(result.attempt_count),
                    failure: result.failure,
                    finished_at: timestamp_now(),
                }
            }
            Err(error) => DownloadItemResult {
                task_id,
                item_id,
                outcome: if error.code() == "DL001" {
                    if control.is_user_cancelled() {
                        DownloadOutcome::Cancelled
                    } else {
                        DownloadOutcome::Interrupted
                    }
                } else {
                    DownloadOutcome::Failed
                },
                destination,
                bytes_written: 0,
                attempt_count: 0,
                failure: Some(DownloadFailure {
                    code: error.code().to_string(),
                    reason_zh: error.diagnostic_reason(),
                    retryable: error.retryable(),
                }),
                finished_at: timestamp_now(),
            },
        }
    }

    fn ensure_burst_session(
        &self,
        credential: &TransferAuth,
        control: &WorkerControl,
    ) -> Result<(), BurstSessionError> {
        let endpoints = self.transfer.default_burst_auth_endpoints();
        self.burst_session_gate
            .ensure_cancellable(&self.transfer, credential, &endpoints, &|| {
                control.is_cancelled() || control.is_paused()
            })
    }

    fn invalidate_burst_session(&self) {
        self.burst_session_gate.invalidate();
    }

    fn resolve_standard_earthdata_auth(
        &self,
    ) -> Result<(TransferAuth, ShadowAuthKind), crate::EarthdataCredentialError> {
        #[cfg(test)]
        if self.bypass_earthdata_auth_for_test {
            return Ok((TransferAuth::None, ShadowAuthKind::None));
        }
        resolve_earthdata_credential(EarthdataCredentialSource::Auto, None).map(|value| {
            let kind = value.shadow_auth_kind();
            (value, kind)
        })
    }

    fn transfer_resolved(
        &self,
        work: DownloadWork,
        resolved: ResolvedDownloadSource,
        provider: DownloadProviderKind,
        control: WorkerControl,
        store: Option<&NisarExecutionPlanFreezeAuthority>,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        let burst_asset = is_burst_asset(&work);
        let target = plan_work_target(&work, &resolved.file_name);
        let destination = match target {
            Ok(value) => value,
            Err(error) => {
                return failure_result(
                    &work,
                    work.task.output_root.clone(),
                    error.code(),
                    error.reason_zh(),
                    false,
                );
            }
        };
        let _destination_lease = match self.acquire_destination_lease(&destination, &control) {
            Ok(guard) => guard,
            Err(error) => {
                return Self::destination_lease_failure(&work, &destination, &control, error)
            }
        };
        let is_swot_hydrology = work
            .task
            .query
            .get("resource_id")
            .and_then(serde_json::Value::as_str)
            == Some("science.swot.l2-hr.hydrology.v1")
            || work
                .item
                .metadata
                .get("dataset")
                .and_then(serde_json::Value::as_str)
                == Some("science.swot.l2-hr.hydrology.v1");
        // Downloader D3: an existing planned file is decided before
        // credentials, sessions and network admission.
        let legacy_checksum = legacy_item_checksum(&work);
        let strict_part_context = is_swot_hydrology || legacy_checksum.is_some();
        let gate_request = GateRequest {
            work: &work,
            destination: &destination,
            file_name: &resolved.file_name,
            authoritative_size: resolved.expected_size,
            checksum: legacy_checksum.as_ref(),
            reuse_needs_validation: false,
            store,
            control: &control,
        };
        let passage = match pass_local_reuse_gate(&gate_request) {
            Ok(passage) => passage,
            Err(result) => return *result,
        };
        if passage.deferred_reuse.is_some() && destination.exists() {
            // A reusable existing file the validated route may not finish on
            // its evidence alone must never be overwritten by a fresh download:
            // keep its bytes under a conflict name first.
            if crate::local_reuse::quarantine_conflict(
                &destination,
                &crate::local_reuse::conflict_stamp(&timestamp_now()),
            )
            .is_err()
            {
                return failure_result(
                    &work,
                    destination,
                    "LOCAL_REUSE_QUARANTINE_FAILED",
                    "已有文件无法改名另存（可能被占用或无权限），未改动",
                    true,
                );
            }
        }
        let request = match TransferRequest::new(
            work.task.task_id.clone(),
            work.item.item_id.clone(),
            resolved.url(),
            destination.clone(),
            resolved.expected_size,
        ) {
            Ok(value) => value,
            Err(_) => {
                return failure_result(
                    &work,
                    destination,
                    "DL005",
                    "Rust 下载请求无效，请重新检索后重试",
                    false,
                );
            }
        }
        .with_checksum(legacy_checksum.clone())
        .with_strict_part_context(strict_part_context);
        #[cfg(test)]
        let bypass_burst_auth_for_test = burst_asset && self.bypass_earthdata_auth_for_test;
        #[cfg(not(test))]
        let bypass_burst_auth_for_test = false;
        let (auth, legacy_auth_kind) = match provider {
            DownloadProviderKind::Orbit => (TransferAuth::None, ShadowAuthKind::None),
            DownloadProviderKind::AsfCatalog if bypass_burst_auth_for_test => {
                (TransferAuth::None, ShadowAuthKind::EarthdataSessionCookie)
            }
            DownloadProviderKind::AsfCatalog if burst_asset => {
                let credential = match resolve_earthdata_burst_credential(None) {
                    Ok(value) => value,
                    Err(error) => {
                        return failure_result(
                            &work,
                            destination,
                            error.code(),
                            error.reason_zh(),
                            false,
                        );
                    }
                };
                if let Err(error) = self.ensure_burst_session(&credential, &control) {
                    return failure_result(
                        &work,
                        destination,
                        error.code(),
                        error.reason_zh(),
                        error.code() == "DL005",
                    );
                }
                (TransferAuth::None, ShadowAuthKind::EarthdataSessionCookie)
            }
            DownloadProviderKind::AsfSentinel1 | DownloadProviderKind::AsfCatalog => {
                match self.resolve_standard_earthdata_auth() {
                    Ok(value) => value,
                    Err(error) => {
                        return failure_result(
                            &work,
                            destination,
                            error.code(),
                            error.reason_zh(),
                            false,
                        );
                    }
                }
            }
        };
        let task_id = work.task.task_id.clone();
        let item_id = work.item.item_id.clone();
        let shadow_input = build_shadow_input(
            &work,
            &resolved,
            &destination,
            legacy_auth_kind,
            provider,
            burst_asset,
            control.is_cancelled(),
        );
        let shadow_observer = self
            .shadow
            .as_deref()
            .map(|runtime| runtime as &dyn ResolverShadowObserver);
        let transfer = self.transfer_backends.select();
        let admitted = AdmittedTransferBackend::new(transfer, Arc::clone(&self.admission));
        let mut result = run_shadow_then_legacy(shadow_observer, shadow_input.as_ref(), || {
            admitted.download_legacy(
                &request,
                &auth,
                &|| control.is_cancelled(),
                &|| control.is_paused(),
                &mut |update| {
                    self.publish_transfer_update(&task_id, &item_id, &control, update, progress);
                },
            )
        });
        if burst_asset
            && result
                .failure
                .as_ref()
                .is_some_and(|failure| failure.code == "DL004")
        {
            self.invalidate_burst_session();
            result.failure = Some(DownloadFailure {
                code: "ASF_BURST_COOKIE_REQUIRED".to_string(),
                reason_zh: "Burst 下载会话 Cookie 已失效或被拒绝，请检查账号密码或 .netrc 后重试。"
                    .to_string(),
                retryable: false,
            });
        }
        classify_asf_dataset_access_restriction(&work, &mut result.failure);
        let mut outcome =
            if result.outcome == DownloadOutcome::Interrupted && control.is_user_cancelled() {
                DownloadOutcome::Cancelled
            } else {
                result.outcome
            };
        let landed_sha256 = self.transfer.take_landed_sha256(&destination);
        if outcome == DownloadOutcome::Completed && is_swot_hydrology {
            let intact = matches!(
                crate::probe_existing_path(&destination),
                Ok(crate::StructuralIntegrity::Intact)
            );
            if !intact {
                let _ = std::fs::remove_file(&destination);
                outcome = DownloadOutcome::Failed;
                result.failure = Some(DownloadFailure {
                    code: "DL002".to_string(),
                    reason_zh: "SWOT 水文产品文件结构校验未通过（非合法 ZIP/NetCDF-4 归档或内容截断），已拦截损坏文件落盘。"
                        .to_string(),
                    retryable: false,
                });
            }
        }
        if outcome == DownloadOutcome::Completed {
            record_local_landing(&gate_request, passage, landed_sha256);
        }
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id,
            outcome,
            destination,
            bytes_written: result.bytes_written,
            attempt_count: u64::from(result.attempt_count),
            failure: result.failure,
            finished_at: timestamp_now(),
        }
    }
}

/// The Provider checksum a frozen legacy item carries in its metadata (for
/// example the SWOT CMR UMM-G granule checksum captured at search time).
fn legacy_item_checksum(work: &DownloadWork) -> Option<ExpectedChecksum> {
    match (
        work.item
            .metadata
            .get("checksum_algorithm")
            .and_then(serde_json::Value::as_str),
        work.item
            .metadata
            .get("checksum_value")
            .and_then(serde_json::Value::as_str),
    ) {
        (Some(algorithm), Some(value)) => ExpectedChecksum::new(algorithm, value).ok(),
        _ => None,
    }
}

/// The frozen Provider checksum of a resolver asset, when it is well formed.
fn frozen_resolver_checksum(access: &insar_core::FrozenAssetAccess) -> Option<ExpectedChecksum> {
    match (
        access.checksum_algorithm.as_deref(),
        access.checksum_value.as_deref(),
    ) {
        (Some(algorithm), Some(value)) => ExpectedChecksum::new(algorithm, value).ok(),
        _ => None,
    }
}

fn complete_local_resolver_artifact(
    work: &DownloadWork,
    eligible: &crate::EligibleResolverAsset,
    destination: &std::path::Path,
) -> Result<Option<DownloadItemResult>, DownloadFileError> {
    let access = &eligible.frozen_access;
    let checksum = match (
        access.checksum_algorithm.as_deref(),
        access.checksum_value.as_deref(),
    ) {
        (Some(algorithm), Some(value)) => Some(
            ExpectedChecksum::new(algorithm, value)
                .map_err(|_| DownloadFileError::IntegrityMismatch)?,
        ),
        (None, None) => None,
        _ => return Err(DownloadFileError::IntegrityMismatch),
    };
    if checksum.is_none() {
        return Ok(None);
    }
    let preparation = inspect_resolved_destination(
        destination,
        access.expected_size_bytes,
        checksum.as_ref(),
        ResolvedPartContext::RecoveredAfterRestart,
    )?;
    let (outcome, bytes) = match preparation {
        FilePreparation::SkipComplete { bytes } => (DownloadOutcome::Skipped, bytes),
        FilePreparation::FinalizePart { bytes } => {
            finalize_part(destination, access.expected_size_bytes)?;
            (DownloadOutcome::Completed, bytes)
        }
        FilePreparation::Resume { .. } | FilePreparation::Restart => return Ok(None),
    };
    Ok(Some(DownloadItemResult {
        task_id: work.task.task_id.clone(),
        item_id: work.item.item_id.clone(),
        outcome,
        destination: destination.to_path_buf(),
        bytes_written: bytes,
        attempt_count: 0,
        failure: None,
        finished_at: timestamp_now(),
    }))
}

fn invalid_burst_target(reason: &str) -> crate::DownloadFileError {
    insar_core::ContractError::new("V3_INVALID_TARGET_PATH", reason, serde_json::Map::new())
        .map(crate::DownloadFileError::InvalidTarget)
        .unwrap_or(crate::DownloadFileError::InvalidPreparation)
}

fn plan_work_target(
    work: &DownloadWork,
    file_name: &str,
) -> Result<PathBuf, crate::DownloadFileError> {
    if is_burst_asset(work) {
        // ASF names Burst assets by burst index inside the parent SAFE
        // (`.../IW3/VV/0.tiff`), so different bursts share a basename. The
        // burst product ID names one folder per burst; the basename is kept.
        // Requiring the "-BURST" suffix of the CMR native ID also keeps
        // Windows device names such as CON out of the folder name.
        let directory = work
            .item
            .metadata
            .get("product_id")
            .and_then(serde_json::Value::as_str)
            .filter(|value| {
                value.len() <= 128
                    && value.ends_with("-BURST")
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            })
            .ok_or_else(|| invalid_burst_target("Burst 产品 ID 不是可用的目录名"))?;
        if work.task.layout != DownloadLayout::Direct {
            return Err(invalid_burst_target("Burst 资产只支持直接目录布局"));
        }
        let base_dir = match work
            .item
            .metadata
            .get(insar_core::S1_TRACK_SUBDIR_KEY)
            .and_then(serde_json::Value::as_str)
        {
            Some(track_subdir) => {
                if !insar_core::is_valid_s1_track_subdir(track_subdir) {
                    return Err(invalid_burst_target("Burst 轨道子目录名未通过安全校验"));
                }
                work.task.output_root.join(track_subdir).join(directory)
            }
            None => work.task.output_root.join(directory),
        };
        return plan_download_target(&base_dir, &DownloadLayout::Direct, file_name);
    }
    if work
        .task
        .query
        .get("delivery_kind")
        .and_then(serde_json::Value::as_str)
        == Some("sentinel2_l2a_analysis_band_batch")
    {
        let invalid = || crate::DownloadFileError::InvalidPreparation;
        let directory = work
            .item
            .metadata
            .get("delivery_product_directory")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(invalid)?;
        let access = work.item.asset_access.as_ref().ok_or_else(invalid)?;
        if work.task.layout != DownloadLayout::Direct
            || work.task.provider_id != "microsoft.planetary-computer"
            || access.reference.provider_id != work.task.provider_id
            || access.reference.collection_id != "sentinel-2-l2a"
            || directory != access.reference.provider_product_id
            || directory.is_empty()
            || directory.len() > 128
            || !directory
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || access.file_name.as_deref() != Some(file_name)
        {
            return Err(invalid());
        }
        return plan_download_target(
            &work.task.output_root.join(directory),
            &DownloadLayout::Direct,
            file_name,
        );
    }
    if work.task.layout == DownloadLayout::SarDatasetProcessing {
        let dataset = work
            .item
            .metadata
            .get("dataset")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let processing_level = work
            .item
            .metadata
            .get("processing_level")
            .or_else(|| work.item.metadata.get("product_family"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        plan_sar_catalog_target(&work.task.output_root, dataset, processing_level, file_name)
    } else {
        plan_download_target(&work.task.output_root, &work.task.layout, file_name)
    }
}

#[cfg(test)]
#[path = "production_worker_sentinel2_batch_tests.rs"]
mod sentinel2_batch_tests;

#[cfg(test)]
#[path = "production_worker_burst_target_tests.rs"]
mod burst_target_tests;

#[cfg(test)]
#[path = "production_worker_burst_reuse_tests.rs"]
mod burst_reuse_tests;

fn build_shadow_input(
    work: &DownloadWork,
    resolved: &ResolvedDownloadSource,
    destination: &std::path::Path,
    auth_kind: ShadowAuthKind,
    provider: DownloadProviderKind,
    burst_asset: bool,
    cancelled: bool,
) -> Option<ResolverShadowInput> {
    let frozen = work.item.asset_access.clone();
    let asset_role = frozen
        .as_ref()
        .map(|access| access.role.clone())
        .unwrap_or_else(|| legacy_asset_role(work));
    let (checksum_algorithm, checksum_value) = frozen
        .as_ref()
        .map(|access| {
            (
                access.checksum_algorithm.clone(),
                access.checksum_value.clone(),
            )
        })
        .unwrap_or((None, None));
    let legacy = TransferIntentFingerprint::from_legacy(&LegacyTransferIntent {
        provider_id: work.task.provider_id.clone(),
        url: resolved.url().to_string(),
        file_name: resolved.file_name.clone(),
        auth_kind,
        expected_size: resolved.expected_size,
        checksum_algorithm,
        checksum_value,
        destination: destination.to_path_buf(),
        destination_layout: work.task.layout.clone(),
        asset_role,
    })
    .ok()?;
    let dataset = work
        .item
        .metadata
        .get("dataset")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let processing_level = work
        .item
        .metadata
        .get("processing_level")
        .or_else(|| work.item.metadata.get("product_family"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    Some(
        ResolverShadowInput::new(
            shadow_asset_class(work, provider, burst_asset, frozen.is_some()),
            frozen,
            legacy,
            // This policy has no per-Burst folder. Burst items freeze no
            // asset_access, so the shadow records them as ineligible before
            // any destination comparison.
            ShadowDestinationPolicy::new(
                work.task.output_root.clone(),
                work.task.layout.clone(),
                dataset,
                processing_level,
            ),
        )
        .with_cancelled(cancelled),
    )
}

fn shadow_asset_class(
    work: &DownloadWork,
    provider: DownloadProviderKind,
    burst_asset: bool,
    has_frozen_access: bool,
) -> ShadowAssetClass {
    if provider == DownloadProviderKind::Orbit {
        return if has_frozen_access {
            ShadowAssetClass::OrbitDirectEof
        } else {
            ShadowAssetClass::OrbitSceneId
        };
    }
    if burst_asset {
        return if legacy_asset_role(work) == AssetRole::Metadata {
            ShadowAssetClass::BurstXml
        } else {
            ShadowAssetClass::BurstTiff
        };
    }
    if !has_frozen_access {
        return ShadowAssetClass::LegacyUrl;
    }
    if work
        .item
        .metadata
        .get("dataset")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|dataset| dataset.eq_ignore_ascii_case("SENTINEL-1"))
    {
        ShadowAssetClass::Sentinel1Standard
    } else {
        ShadowAssetClass::HistoricalAsf
    }
}

fn legacy_asset_role(work: &DownloadWork) -> AssetRole {
    match work
        .item
        .metadata
        .get("asset_role")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("primary")
        .to_ascii_lowercase()
        .as_str()
    {
        "metadata" => AssetRole::Metadata,
        "thumbnail" => AssetRole::Thumbnail,
        "browse" => AssetRole::Browse,
        "auxiliary" => AssetRole::Auxiliary,
        "derived" => AssetRole::Derived,
        _ => AssetRole::Primary,
    }
}

fn is_burst_asset(work: &DownloadWork) -> bool {
    work.task.provider_id == "asf.catalog"
        && work
            .item
            .metadata
            .get("dataset")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| value.eq_ignore_ascii_case("SLC-BURST"))
        && work
            .item
            .payload
            .get("burst_asset")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
}

const BURST_PREWARM_MAX_LOOKAHEAD: usize = 6;
const BURST_PREWARM_MAX_INFLIGHT: usize = 2;
const BURST_PREWARM_DEFAULT_PACING: Duration = Duration::from_millis(400);
const BURST_PREWARM_SEEN_CAP: usize = 2048;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BurstPrewarmStats {
    pub triggered_count: u64,
    pub already_warm_count: u64,
    pub rate_limited_count: u64,
}

#[cfg(test)]
type PrewarmTestAuthFactory = Arc<dyn Fn() -> Option<TransferAuth> + Send + Sync>;

struct BurstPrewarmState {
    seen_urls: std::collections::HashSet<String>,
    inflight_urls: std::collections::HashSet<String>,
    inflight_workers: usize,
    cooldown_until: Option<Instant>,
    last_probe_at: Option<Instant>,
    pacing: Duration,
    allow_loopback_for_test: bool,
    task_tokens: std::collections::HashMap<String, Arc<std::sync::atomic::AtomicBool>>,
    stats: BurstPrewarmStats,
    #[cfg(test)]
    test_auth_factory: Option<PrewarmTestAuthFactory>,
    #[cfg(test)]
    test_burst_endpoints: Option<BurstAuthEndpoints>,
    #[cfg(test)]
    test_panic_on_url_substring: Option<String>,
}

struct BurstPrewarmCoordinator {
    state: Mutex<BurstPrewarmState>,
}

impl BurstPrewarmCoordinator {
    fn new() -> Self {
        Self {
            state: Mutex::new(BurstPrewarmState {
                seen_urls: std::collections::HashSet::new(),
                inflight_urls: std::collections::HashSet::new(),
                inflight_workers: 0,
                cooldown_until: None,
                last_probe_at: None,
                pacing: BURST_PREWARM_DEFAULT_PACING,
                allow_loopback_for_test: false,
                task_tokens: std::collections::HashMap::new(),
                stats: BurstPrewarmStats::default(),
                #[cfg(test)]
                test_auth_factory: None,
                #[cfg(test)]
                test_burst_endpoints: None,
                #[cfg(test)]
                test_panic_on_url_substring: None,
            }),
        }
    }

    fn cancel_task(&self, task_id: &str) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(flag) = guard.task_tokens.remove(task_id) {
            flag.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

/// RAII drop guard ensuring background prewarm workers always release their
/// `inflight_workers` slot and any unconsumed `inflight_urls` entries even on
/// early `break` (e.g. `RateLimited`, session establishment failure) or panic.
struct PrewarmWorkerGuard {
    coordinator: Arc<BurstPrewarmCoordinator>,
    pending_urls: Vec<String>,
}

impl PrewarmWorkerGuard {
    fn new(coordinator: Arc<BurstPrewarmCoordinator>, pending_urls: Vec<String>) -> Self {
        Self {
            coordinator,
            pending_urls,
        }
    }

    fn finish_url(&mut self, url_key: &str) {
        self.pending_urls.retain(|u| u != url_key);
    }
}

impl Drop for PrewarmWorkerGuard {
    fn drop(&mut self) {
        let mut guard = self
            .coordinator
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for url_key in self.pending_urls.drain(..) {
            guard.inflight_urls.remove(&url_key);
        }
        guard.inflight_workers = guard.inflight_workers.saturating_sub(1);
    }
}

impl ProductionDownloadWorker {
    #[doc(hidden)]
    pub fn configure_burst_prewarm_for_testing(&self, pacing: Duration, allow_loopback: bool) {
        let mut guard = self
            .burst_prewarm
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.pacing = pacing;
        guard.allow_loopback_for_test = allow_loopback;
    }

    #[doc(hidden)]
    pub fn burst_prewarm_stats(&self) -> BurstPrewarmStats {
        self.burst_prewarm
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stats
    }

    pub(crate) fn dispatch_burst_lookahead(&self, task_id: &str, queued_work: &[DownloadWork]) {
        use std::sync::atomic::{AtomicBool, Ordering};
        if queued_work.is_empty() {
            return;
        }
        let allow_loopback = self
            .burst_prewarm
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .allow_loopback_for_test;
        let mut candidates: Vec<crate::asset_resolver::ResolvedAsset> = Vec::new();
        for work in queued_work.iter().take(BURST_PREWARM_MAX_LOOKAHEAD) {
            let is_burst = work
                .item
                .execution_policy
                .as_ref()
                .is_some_and(|p| p.policy_id == "asf.sentinel-1.burst.asset.v1")
                || work
                    .item
                    .payload
                    .get("burst_asset")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
            let is_primary = work
                .item
                .asset_access
                .as_ref()
                .is_some_and(|a| a.role == insar_core::AssetRole::Primary)
                || work
                    .item
                    .payload
                    .get("asset_role")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|r| r == "primary");
            if !is_burst || !is_primary {
                continue;
            }
            let href_opt = work
                .item
                .asset_access
                .as_ref()
                .and_then(|a| a.descriptor.stable_href.as_deref())
                .or_else(|| {
                    work.item
                        .metadata
                        .get("official_href")
                        .and_then(serde_json::Value::as_str)
                })
                .or_else(|| {
                    work.item
                        .payload
                        .get("download_url")
                        .and_then(serde_json::Value::as_str)
                });
            let Some(href) = href_opt else {
                continue;
            };
            let Ok(mut asset) = crate::asset_resolver::ResolvedAsset::new(
                href,
                crate::asset_resolver::ResolvedMethod::Get,
            ) else {
                continue;
            };
            if !allow_loopback {
                asset = asset
                    .with_host_policy(crate::asset_resolver::ResolvedHostPolicy::EarthdataAsfV1);
            }
            if let Some(policy) = asset.host_policy() {
                if !policy.allows_authenticated_request_url(asset.effective_url()) {
                    continue;
                }
            }
            candidates.push(asset);
        }
        if candidates.is_empty() {
            return;
        }

        let now = Instant::now();
        let mut to_spawn: Vec<crate::asset_resolver::ResolvedAsset> = Vec::new();
        let mut reserved_urls: Vec<String> = Vec::new();
        let cancel_token = {
            let mut guard = self
                .burst_prewarm
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.cooldown_until.is_some_and(|until| now < until) {
                return;
            }
            if guard.inflight_workers >= BURST_PREWARM_MAX_INFLIGHT {
                return;
            }
            let token = guard
                .task_tokens
                .entry(task_id.to_owned())
                .or_insert_with(|| Arc::new(AtomicBool::new(false)))
                .clone();
            if token.load(Ordering::Acquire) {
                let fresh = Arc::new(AtomicBool::new(false));
                guard.task_tokens.insert(task_id.to_owned(), fresh.clone());
                fresh
            } else {
                token
            }
        };

        #[cfg(test)]
        let (test_auth_factory, test_endpoints, test_panic_substr) = {
            let guard = self
                .burst_prewarm
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            (
                guard.test_auth_factory.clone(),
                guard.test_burst_endpoints.clone(),
                guard.test_panic_on_url_substring.clone(),
            )
        };

        {
            let mut guard = self
                .burst_prewarm
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let slots = BURST_PREWARM_MAX_INFLIGHT.saturating_sub(guard.inflight_workers);
            if slots == 0 {
                return;
            }
            if guard.seen_urls.len() >= BURST_PREWARM_SEEN_CAP {
                guard.seen_urls.clear();
            }
            for asset in candidates {
                let url_key = asset.effective_url().as_str().to_owned();
                if guard.seen_urls.contains(&url_key) || guard.inflight_urls.contains(&url_key) {
                    continue;
                }
                guard.inflight_urls.insert(url_key.clone());
                reserved_urls.push(url_key);
                to_spawn.push(asset);
                if to_spawn.len() >= BURST_PREWARM_MAX_LOOKAHEAD {
                    break;
                }
            }
            if to_spawn.is_empty() {
                return;
            }
            guard.inflight_workers += 1;
        }

        let mut worker_guard =
            PrewarmWorkerGuard::new(Arc::clone(&self.burst_prewarm), reserved_urls);
        let runtime_auth: Option<TransferAuth> = {
            #[cfg(test)]
            {
                if let Some(factory) = test_auth_factory {
                    factory()
                } else if allow_loopback {
                    None
                } else {
                    resolve_earthdata_credential(EarthdataCredentialSource::Auto, None)
                        .ok()
                        .or_else(|| resolve_earthdata_burst_credential(None).ok())
                }
            }
            #[cfg(not(test))]
            {
                if allow_loopback {
                    None
                } else {
                    resolve_earthdata_credential(EarthdataCredentialSource::Auto, None)
                        .ok()
                        .or_else(|| resolve_earthdata_burst_credential(None).ok())
                }
            }
        };
        let burst_endpoints = {
            #[cfg(test)]
            {
                test_endpoints.unwrap_or_else(|| self.transfer.default_burst_auth_endpoints())
            }
            #[cfg(not(test))]
            {
                self.transfer.default_burst_auth_endpoints()
            }
        };
        let transfer = Arc::clone(&self.transfer);
        let coordinator = Arc::clone(&self.burst_prewarm);
        let session_gate = Arc::clone(&self.burst_session_gate);
        std::thread::spawn(move || {
            let _keep_guard_alive = &worker_guard;
            for asset in to_spawn {
                let url_key = asset.effective_url().as_str().to_owned();
                #[cfg(test)]
                if let Some(ref needle) = test_panic_substr {
                    if url_key.contains(needle.as_str()) {
                        panic!("injected burst prewarm worker panic for {url_key}");
                    }
                }
                if cancel_token.load(Ordering::Acquire) {
                    let mut guard = coordinator.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.inflight_urls.remove(&url_key);
                    drop(guard);
                    worker_guard.finish_url(&url_key);
                    continue;
                }
                if let Some(policy) = asset.host_policy() {
                    if !policy.allows_authenticated_request_url(asset.effective_url()) {
                        let mut guard = coordinator.state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.inflight_urls.remove(&url_key);
                        drop(guard);
                        worker_guard.finish_url(&url_key);
                        continue;
                    }
                }
                if let Some(ref basic_auth @ TransferAuth::Basic { .. }) = runtime_auth {
                    if session_gate
                        .ensure_cancellable(&transfer, basic_auth, &burst_endpoints, &|| {
                            cancel_token.load(Ordering::Acquire)
                        })
                        .is_err()
                    {
                        // Leave remaining inflight_urls to PrewarmWorkerGuard::drop without
                        // polluting seen_urls, so subsequent ticks retry once session is ready.
                        break;
                    }
                }
                let wait_delay = {
                    let mut guard = coordinator.state.lock().unwrap_or_else(|e| e.into_inner());
                    let now = Instant::now();
                    if guard.cooldown_until.is_some_and(|until| now < until) {
                        guard.inflight_urls.remove(&url_key);
                        drop(guard);
                        worker_guard.finish_url(&url_key);
                        continue;
                    }
                    let delay = guard
                        .last_probe_at
                        .map(|last| {
                            guard
                                .pacing
                                .saturating_sub(now.saturating_duration_since(last))
                        })
                        .unwrap_or(Duration::ZERO);
                    guard.last_probe_at = Some(now + delay);
                    delay
                };
                if !wait_delay.is_zero()
                    && crate::transient_retry::wait_unless_stopped(wait_delay, &|| {
                        cancel_token.load(Ordering::Acquire)
                    })
                {
                    let mut guard = coordinator.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.inflight_urls.remove(&url_key);
                    drop(guard);
                    worker_guard.finish_url(&url_key);
                    continue;
                }
                let prewarm_auth = match runtime_auth.as_ref() {
                    Some(TransferAuth::Basic { .. }) => Some(&TransferAuth::None),
                    other => other,
                };
                let outcome = transfer.prewarm_burst_extraction_once_with_endpoints(
                    &asset,
                    prewarm_auth,
                    &burst_endpoints,
                    &|| cancel_token.load(Ordering::Acquire),
                );
                let mut is_auth_required = false;
                {
                    let mut guard = coordinator.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.inflight_urls.remove(&url_key);
                    match outcome {
                        Ok(crate::http_transfer::BurstPrewarmOutcome::ExtractionTriggered {
                            retry_after,
                        }) => {
                            guard.seen_urls.insert(url_key.clone());
                            guard.stats.triggered_count += 1;
                            if let Some(hint) = retry_after {
                                let gentle = hint.min(Duration::from_secs(2));
                                guard.last_probe_at = Some(Instant::now() + gentle);
                            }
                        }
                        Ok(crate::http_transfer::BurstPrewarmOutcome::AlreadyWarm) => {
                            guard.seen_urls.insert(url_key.clone());
                            guard.stats.already_warm_count += 1;
                        }
                        Ok(crate::http_transfer::BurstPrewarmOutcome::RateLimited { cooldown }) => {
                            guard.stats.rate_limited_count += 1;
                            guard.cooldown_until = Some(Instant::now() + cooldown);
                            drop(guard);
                            worker_guard.finish_url(&url_key);
                            break;
                        }
                        Ok(crate::http_transfer::BurstPrewarmOutcome::AuthRequired) => {
                            is_auth_required = true;
                        }
                        Ok(crate::http_transfer::BurstPrewarmOutcome::Cancelled)
                        | Ok(crate::http_transfer::BurstPrewarmOutcome::Skipped(_))
                        | Err(_) => {}
                    }
                }
                worker_guard.finish_url(&url_key);
                if is_auth_required && matches!(runtime_auth, Some(TransferAuth::Basic { .. })) {
                    session_gate.invalidate();
                    break;
                }
            }
        });
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DownloadProviderKind {
    AsfSentinel1,
    AsfCatalog,
    Orbit,
}

impl DownloadProviderKind {
    fn from_provider_id(provider_id: &str) -> Option<Self> {
        match provider_id {
            "asf.sentinel1" => Some(Self::AsfSentinel1),
            "asf.catalog" => Some(Self::AsfCatalog),
            "esa.sentinel1_orbit" | "sentinel1.orbit" => Some(Self::Orbit),
            _ => None,
        }
    }
}

const ASF_DATASET_ACCESS_RESTRICTED: &str = "ASF_DATASET_ACCESS_RESTRICTED";
const JERS_RESTRICTED_REASON_ZH: &str =
    "JERS-1 是受限数据集。有关如何访问这些数据的信息，请联系 ASF 用户支持。";
/// ASF removed ERS, RADARSAT-1 and JERS-1 from its searchable interfaces
/// (Owner evidence 2026-10-31); their Registry resources are retired.
const ASF_REMOVED_LEGACY_SAR_DATASETS: &[&str] = &["ERS", "JERS-1", "RADARSAT-1"];
const ASF_REMOVED_REASON_ZH: &str = "ASF 已从检索接口下线该数据集";

fn classify_asf_dataset_access_restriction(
    work: &DownloadWork,
    failure: &mut Option<DownloadFailure>,
) {
    let Some(dataset) = work
        .item
        .metadata
        .get("dataset")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
    else {
        return;
    };
    if failure.as_ref().is_none_or(|value| value.code != "DL004") {
        return;
    }
    let reason_zh = if ASF_REMOVED_LEGACY_SAR_DATASETS
        .iter()
        .any(|selector| dataset.eq_ignore_ascii_case(selector))
    {
        ASF_REMOVED_REASON_ZH
    } else if dataset.eq_ignore_ascii_case("JERS-1") {
        JERS_RESTRICTED_REASON_ZH
    } else {
        return;
    };
    *failure = Some(DownloadFailure {
        code: ASF_DATASET_ACCESS_RESTRICTED.to_string(),
        reason_zh: reason_zh.to_string(),
        retryable: false,
    });
}

fn frozen_file_name(work: &DownloadWork) -> String {
    for key in ["expected_filename", "file_name"] {
        if let Some(value) = work
            .item
            .payload
            .get(key)
            .and_then(serde_json::Value::as_str)
        {
            return value.to_string();
        }
    }
    if work
        .item
        .display_name
        .to_ascii_lowercase()
        .ends_with(".zip")
    {
        work.item.display_name.clone()
    } else {
        format!("{}.zip", work.item.item_id)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct SeasatResolutionPlan {
    url: String,
    file_name: String,
    expected_size: Option<u64>,
    md5: String,
}

#[derive(Debug, PartialEq, Eq)]
struct SeasatResolutionError {
    code: &'static str,
    reason_zh: &'static str,
}

fn is_seasat_work(work: &DownloadWork) -> bool {
    work.task.provider_id == "asf.catalog"
        && work
            .item
            .metadata
            .get("dataset")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|dataset| dataset.eq_ignore_ascii_case("SEASAT"))
}

fn is_hdf5_file_name(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.ends_with(".h5") || lower.ends_with(".hdf5")
}

fn seasat_resolution_plan(
    work: &DownloadWork,
) -> Result<SeasatResolutionPlan, SeasatResolutionError> {
    let assets_value = work
        .item
        .metadata
        .get("assets")
        .ok_or(SeasatResolutionError {
            code: "ASF_PRIMARY_ASSET_MISSING",
            reason_zh: "SEASAT 冻结结果缺少 HDF5 主数据资产，未回退到 GeoTIFF。",
        })?;
    let assets: Vec<ProviderAsset> =
        serde_json::from_value(assets_value.clone()).map_err(|_| SeasatResolutionError {
            code: "ASF_PRIMARY_ASSET_INVALID",
            reason_zh: "SEASAT 冻结资产图无效，未开始下载。",
        })?;
    let primary_assets = assets
        .iter()
        .filter(|asset| asset.role == AssetRole::Primary)
        .collect::<Vec<_>>();
    let primary = match primary_assets.as_slice() {
        [] => {
            return Err(SeasatResolutionError {
                code: "ASF_PRIMARY_ASSET_MISSING",
                reason_zh: "SEASAT 冻结结果缺少 HDF5 主数据资产，未回退到 GeoTIFF。",
            });
        }
        [primary] => *primary,
        _ => {
            return Err(SeasatResolutionError {
                code: "ASF_PRIMARY_ASSET_AMBIGUOUS",
                reason_zh: "SEASAT 冻结结果包含多个主数据资产，未开始下载。",
            });
        }
    };

    let top_file_name = work
        .item
        .payload
        .get("file_name")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty());
    let top_url = work
        .item
        .payload
        .get("download_url")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty());
    let primary_file_name = primary.file_name.as_deref();
    let primary_url = primary.url.as_deref();
    if !top_file_name.is_some_and(is_hdf5_file_name)
        || !primary_file_name.is_some_and(is_hdf5_file_name)
        || top_file_name != primary_file_name
        || top_url != primary_url
    {
        return Err(SeasatResolutionError {
            code: "ASF_PRIMARY_ASSET_INVALID",
            reason_zh: "SEASAT 顶层下载资产与唯一 HDF5 主数据不一致，未开始下载。",
        });
    }

    let expected_size = work
        .item
        .payload
        .get("file_size_remote")
        .and_then(serde_json::Value::as_u64);
    let primary_size = primary
        .size_bytes
        .and_then(|value| u64::try_from(value).ok());
    if expected_size.is_none() || expected_size != primary_size {
        return Err(SeasatResolutionError {
            code: "ASF_PRIMARY_ASSET_INVALID",
            reason_zh: "SEASAT HDF5 主数据的冻结大小证据缺失或不一致，未开始下载。",
        });
    }

    let md5 = work
        .item
        .metadata
        .get("checksum")
        .and_then(serde_json::Value::as_str)
        .filter(|value| ExpectedChecksum::new("md5", value).is_ok())
        .ok_or(SeasatResolutionError {
            code: "ASF_PRIMARY_ASSET_INVALID",
            reason_zh: "SEASAT HDF5 主数据缺少有效的冻结 MD5 证据，未开始下载。",
        })?;
    Ok(SeasatResolutionPlan {
        url: top_url.expect("validated SEASAT URL").to_string(),
        file_name: top_file_name
            .expect("validated SEASAT filename")
            .to_string(),
        expected_size,
        md5: md5.to_ascii_lowercase(),
    })
}

#[derive(Debug, PartialEq, Eq)]
enum SentinelResolutionPlan {
    Frozen {
        url: String,
        file_name: String,
        expected_size: Option<u64>,
    },
    Metadata {
        file_name: String,
        product_type: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
struct SentinelResolutionError {
    code: &'static str,
    reason_zh: &'static str,
}

fn sentinel_resolution_plan(
    work: &DownloadWork,
) -> Result<SentinelResolutionPlan, SentinelResolutionError> {
    let file_name = frozen_file_name(work);
    if let Some(url) = work
        .item
        .payload
        .get("download_url")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
    {
        return Ok(SentinelResolutionPlan::Frozen {
            url: url.to_string(),
            file_name,
            expected_size: work
                .item
                .payload
                .get("file_size_remote")
                .and_then(serde_json::Value::as_u64),
        });
    }
    let Some(product_type) = sentinel_compatibility_product_type(work) else {
        return Err(SentinelResolutionError {
            code: "DL005",
            reason_zh: "旧版 Sentinel-1 任务快照缺少明确产品类型，请重新检索后再下载。",
        });
    };
    Ok(SentinelResolutionPlan::Metadata {
        file_name,
        product_type,
    })
}

fn sentinel_compatibility_product_type(work: &DownloadWork) -> Option<String> {
    for key in ["processing_level", "product_type"] {
        if let Some(value) = work
            .item
            .metadata
            .get(key)
            .and_then(serde_json::Value::as_str)
            .and_then(normalize_sentinel_product_type)
        {
            return Some(value);
        }
    }
    if let Some(value) = work
        .task
        .query
        .get("product_type")
        .and_then(serde_json::Value::as_str)
        .and_then(normalize_sentinel_product_type)
    {
        return Some(value);
    }
    let levels = work
        .task
        .query
        .get("processing_levels")
        .and_then(serde_json::Value::as_array)?;
    let mut normalized = Vec::new();
    for value in levels {
        let raw = value.as_str()?.trim();
        if raw.is_empty() {
            continue;
        }
        let product_type = normalize_sentinel_product_type(raw)?;
        if !normalized.contains(&product_type) {
            normalized.push(product_type);
        }
    }
    (normalized.len() == 1).then(|| normalized.remove(0))
}

fn normalize_sentinel_product_type(value: &str) -> Option<String> {
    let normalized = value.trim().to_ascii_uppercase();
    let family = if normalized.starts_with("GRD_") {
        "GRD"
    } else {
        normalized.as_str()
    };
    matches!(family, "SLC" | "GRD" | "RAW" | "OCN").then(|| family.to_string())
}

fn legacy_nisar_subset_v2_recovery_workspace_root_for(
    output_root: &std::path::Path,
    task_id: &str,
    item_id: &str,
) -> PathBuf {
    let mut digest = Sha256::new();
    digest.update(b"NisarSubsetV2RecoveryWorkspaceIdentity");
    for value in [task_id, item_id] {
        digest.update((value.len() as u64).to_be_bytes());
        digest.update(value.as_bytes());
    }
    output_root
        .join(".nisar-subset-v2-recovery")
        .join(format!("{:x}", digest.finalize()))
}

fn first_existing_ancestor(path: &std::path::Path) -> Option<PathBuf> {
    let mut current = Some(path);
    while let Some(candidate) = current {
        match std::fs::symlink_metadata(candidate) {
            Ok(md) if md.file_type().is_symlink() => return None,
            Ok(_) => return Some(candidate.to_path_buf()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                current = candidate.parent();
            }
            Err(_) => return None,
        }
    }
    None
}

#[cfg(unix)]
struct ProbeDirFd(std::os::fd::OwnedFd);

#[cfg(unix)]
fn open_pinned_non_symlink_dir(dir: &std::path::Path) -> Option<ProbeDirFd> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let md = std::fs::symlink_metadata(dir).ok()?;
    if md.file_type().is_symlink() || !md.is_dir() {
        return None;
    }
    let c_dir = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `c_dir` is NUL-terminated; O_DIRECTORY | O_NOFOLLOW rejects symlinks and non-dirs.
    let fd = unsafe { libc::open(c_dir.as_ptr(), flags) };
    if fd < 0 {
        return None;
    }
    // SAFETY: `fd` is a newly opened owned descriptor returned by `libc::open`.
    Some(ProbeDirFd(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) }))
}

#[cfg(unix)]
struct ProbeFileUnlinkGuard<'a> {
    dir_fd: std::os::fd::RawFd,
    name: &'a std::ffi::CStr,
}

#[cfg(unix)]
impl Drop for ProbeFileUnlinkGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `dir_fd` outlives this guard and `name` is a NUL-terminated filename.
        unsafe {
            libc::unlinkat(self.dir_fd, self.name.as_ptr(), 0);
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_dir_fd_is_known_non_sparse(dir_fd: std::os::fd::RawFd) -> bool {
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `dir_fd` is a live directory descriptor and `stat` is writable storage.
    if unsafe { libc::fstatfs(dir_fd, stat.as_mut_ptr()) } != 0 {
        return false;
    }
    // SAFETY: `fstatfs` returned 0 so `stat` is initialized.
    let stat = unsafe { stat.assume_init() };
    // SAFETY: `f_fstypename` is a NUL-terminated ASCII C string populated by `fstatfs`.
    let fs_type = unsafe { std::ffi::CStr::from_ptr(stat.f_fstypename.as_ptr()) };
    let name = fs_type.to_bytes();
    name.eq_ignore_ascii_case(b"exfat")
        || name.eq_ignore_ascii_case(b"msdos")
        || name.eq_ignore_ascii_case(b"fat32")
}

#[cfg(unix)]
fn unix_probe_dir_fd_supports_sparse(dir_fd: std::os::fd::RawFd) -> Option<bool> {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::MetadataExt;
    const PROBE_OFFSET: u64 = 16 * 1024 * 1024;
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let probe_name = std::ffi::CString::new(format!(".eostage-sparse-probe-{pid}-{nanos}")).ok()?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `dir_fd` is a pinned non-symlink directory descriptor and `probe_name`
    // is a single NUL-terminated basename created with O_CREAT | O_EXCL | O_NOFOLLOW.
    let fd = unsafe { libc::openat(dir_fd, probe_name.as_ptr(), flags, 0o600_u32) };
    if fd < 0 {
        return None;
    }
    let _unlink = ProbeFileUnlinkGuard {
        dir_fd,
        name: &probe_name,
    };
    // SAFETY: `fd` is a newly created owned descriptor returned by `openat`.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    let result = file
        .seek(SeekFrom::Start(PROBE_OFFSET))
        .and_then(|_| file.write_all(&[1_u8]))
        .and_then(|_| file.metadata());
    drop(file);
    match result {
        Ok(metadata) => Some(metadata.blocks().saturating_mul(512) < PROBE_OFFSET / 2),
        Err(_) => None,
    }
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
#[cfg(unix)]
fn unix_probe_directory_supports_sparse(dir: &std::path::Path) -> Option<bool> {
    use std::os::fd::AsRawFd;
    let pinned = open_pinned_non_symlink_dir(dir)?;
    unix_probe_dir_fd_supports_sparse(pinned.0.as_raw_fd())
}

#[cfg(windows)]
fn windows_directory_supports_sparse(dir: &std::path::Path) -> Option<bool> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
    const FILE_SUPPORTS_SPARSE_FILES: u32 = 0x0000_0040;
    let wide = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    let mut root_buf = vec![0_u16; wide.len().max(260)];
    // SAFETY: `wide` is NUL-terminated UTF-16 and `root_buf` is writable storage.
    let ok =
        unsafe { GetVolumePathNameW(wide.as_ptr(), root_buf.as_mut_ptr(), root_buf.len() as u32) };
    if ok == 0 {
        return None;
    }
    let mut flags = 0_u32;
    // SAFETY: `root_buf` is NUL-terminated UTF-16 populated by `GetVolumePathNameW`.
    let info_ok = unsafe {
        GetVolumeInformationW(
            root_buf.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut flags,
            std::ptr::null_mut(),
            0,
        )
    };
    (info_ok != 0).then_some(flags & FILE_SUPPORTS_SPARSE_FILES != 0)
}

#[cfg(all(unix, test))]
fn directory_supports_sparse_files_strict_under_base(
    base: &std::path::Path,
    target: &std::path::Path,
) -> Option<bool> {
    use std::os::fd::AsRawFd;
    let rel = target.strip_prefix(base).ok()?;
    let mut current = open_pinned_non_symlink_dir(base)?;
    for component in rel.components() {
        let std::path::Component::Normal(name) = component else {
            return None;
        };
        current = open_pinned_child_non_symlink_dir(current.0.as_raw_fd(), name)?;
    }
    #[cfg(target_os = "macos")]
    if macos_dir_fd_is_known_non_sparse(current.0.as_raw_fd()) {
        return Some(false);
    }
    unix_probe_dir_fd_supports_sparse(current.0.as_raw_fd())
}

fn directory_supports_sparse_files_strict(dir: &std::path::Path) -> Option<bool> {
    let existing = first_existing_ancestor(dir)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        let pinned = open_pinned_non_symlink_dir(&existing)?;
        if macos_dir_fd_is_known_non_sparse(pinned.0.as_raw_fd()) {
            return Some(false);
        }
        unix_probe_dir_fd_supports_sparse(pinned.0.as_raw_fd())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        unix_probe_directory_supports_sparse(&existing)
    }
    #[cfg(windows)]
    {
        let md = std::fs::symlink_metadata(&existing).ok()?;
        if md.file_type().is_symlink() || !md.is_dir() {
            return None;
        }
        windows_directory_supports_sparse(&existing)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = existing;
        Some(true)
    }
}

/// Returns `false` when `dir` (or its closest existing ancestor) is on a
/// non-sparse filesystem such as ExFAT/FAT32 where seeking near EOF zero-fills
/// the entire multi-gigabyte gap synchronously.
pub(crate) fn directory_supports_sparse_files(dir: &std::path::Path) -> bool {
    directory_supports_sparse_files_strict(dir).unwrap_or(true)
}

#[cfg(unix)]
fn open_pinned_child_non_symlink_dir(
    parent_fd: std::os::fd::RawFd,
    child_name: &std::ffi::OsStr,
) -> Option<ProbeDirFd> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let bytes = child_name.as_bytes();
    if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
        return None;
    }
    let c_name = std::ffi::CString::new(bytes).ok()?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `parent_fd` is a live directory descriptor and `c_name` is a single
    // NUL-terminated basename; O_DIRECTORY | O_NOFOLLOW rejects symlinks and non-dirs.
    let fd = unsafe { libc::openat(parent_fd, c_name.as_ptr(), flags) };
    if fd < 0 {
        return None;
    }
    // SAFETY: `fd` is a newly opened owned descriptor returned by `openat`.
    Some(ProbeDirFd(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) }))
}

#[cfg(unix)]
fn mkdirat_and_open_child_non_symlink_dir(
    parent_fd: std::os::fd::RawFd,
    child_name: &std::ffi::OsStr,
) -> Result<ProbeDirFd, Hdf5RangeTransferError> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = child_name.as_bytes();
    if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
        return Err(Hdf5RangeTransferError::WorkspaceInvalid);
    }
    let c_name =
        std::ffi::CString::new(bytes).map_err(|_| Hdf5RangeTransferError::WorkspaceInvalid)?;
    // SAFETY: `parent_fd` is a live directory descriptor and `c_name` is a single basename.
    let rc = unsafe { libc::mkdirat(parent_fd, c_name.as_ptr(), 0o700) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EEXIST) {
            return Err(Hdf5RangeTransferError::WorkspaceInvalid);
        }
    }
    open_pinned_child_non_symlink_dir(parent_fd, child_name)
        .ok_or(Hdf5RangeTransferError::WorkspaceInvalid)
}

#[cfg(unix)]
fn remove_dir_contents_at(
    dir_fd: std::os::fd::RawFd,
    skip_top_level_name: Option<&std::ffi::CStr>,
) -> Result<(), Hdf5RangeTransferError> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: duplicating a live directory descriptor gives `fdopendir` its own FD to close.
    let dup_fd = unsafe { libc::dup(dir_fd) };
    if dup_fd < 0 {
        return Err(Hdf5RangeTransferError::WorkspaceInvalid);
    }
    // SAFETY: `dup_fd` is a valid directory FD transferred exclusively to `fdopendir`.
    let dirp = unsafe { libc::fdopendir(dup_fd) };
    if dirp.is_null() {
        // SAFETY: `fdopendir` failed, so we still own `dup_fd`.
        unsafe {
            libc::close(dup_fd);
        }
        return Err(Hdf5RangeTransferError::WorkspaceInvalid);
    }
    struct DirGuard(*mut libc::DIR);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid `DIR*` from `fdopendir`.
            unsafe {
                libc::closedir(self.0);
            }
        }
    }
    let guard = DirGuard(dirp);
    let mut entries: Vec<(std::ffi::CString, u8)> = Vec::new();
    loop {
        // SAFETY: `guard.0` is valid and used on this thread only.
        let entry = unsafe { libc::readdir(guard.0) };
        if entry.is_null() {
            break;
        }
        // SAFETY: `d_name` is a NUL-terminated filename inside the returned `dirent`.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        if skip_top_level_name == Some(name) {
            continue;
        }
        // SAFETY: `entry` is non-null from `readdir`.
        let d_type = unsafe { (*entry).d_type };
        entries.push((name.to_owned(), d_type));
    }
    drop(guard);
    for (name, d_type) in entries {
        let is_real_dir = if d_type == libc::DT_DIR {
            true
        } else if d_type == libc::DT_UNKNOWN {
            let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: `dir_fd` is live, `name` is NUL-terminated, `AT_SYMLINK_NOFOLLOW` never follows symlinks.
            if unsafe {
                libc::fstatat(
                    dir_fd,
                    name.as_ptr(),
                    st.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            } != 0
            {
                return Err(Hdf5RangeTransferError::WorkspaceInvalid);
            }
            // SAFETY: `fstatat` succeeded.
            let mode = unsafe { st.assume_init().st_mode };
            (mode & libc::S_IFMT) == libc::S_IFDIR
        } else {
            false
        };
        if is_real_dir {
            use std::os::fd::AsRawFd;
            let child_fd = open_pinned_child_non_symlink_dir(
                dir_fd,
                std::ffi::OsStr::from_bytes(name.as_bytes()),
            )
            .ok_or(Hdf5RangeTransferError::WorkspaceInvalid)?;
            remove_dir_contents_at(child_fd.0.as_raw_fd(), None)?;
            drop(child_fd);
            // SAFETY: `dir_fd` is pinned and `AT_REMOVEDIR` removes only an empty child directory.
            if unsafe { libc::unlinkat(dir_fd, name.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
                return Err(Hdf5RangeTransferError::WorkspaceInvalid);
            }
        } else {
            // SAFETY: `dir_fd` is pinned and `unlinkat(..., 0)` unlinks files/symlinks without following targets.
            if unsafe { libc::unlinkat(dir_fd, name.as_ptr(), 0) } != 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::ENOENT) {
                    return Err(Hdf5RangeTransferError::WorkspaceInvalid);
                }
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn try_acquire_lock_at_dirfd(
    workspace_fd: std::os::fd::RawFd,
) -> Result<std::fs::File, Hdf5RangeTransferError> {
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::MetadataExt;
    let c_lock = c"range-workspace-v1.lock";
    let flags = libc::O_RDWR | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `workspace_fd` is pinned and `O_NOFOLLOW` refuses symlinks.
    let fd = unsafe { libc::openat(workspace_fd, c_lock.as_ptr(), flags) };
    if fd < 0 {
        return Err(Hdf5RangeTransferError::WorkspaceInvalid);
    }
    // SAFETY: `fd` is a newly opened owned descriptor returned by `openat`.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let md = file
        .metadata()
        .map_err(|_| Hdf5RangeTransferError::WorkspaceInvalid)?;
    if !md.is_file() || md.nlink() != 1 {
        return Err(Hdf5RangeTransferError::WorkspaceInvalid);
    }
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(Hdf5RangeTransferError::WorkspaceBusy),
        Err(std::fs::TryLockError::Error(_)) => Err(Hdf5RangeTransferError::WorkspaceInvalid),
    }
}

#[cfg(unix)]
struct PinnedStagingParentGuard {
    _base_fd: ProbeDirFd,
    _output_key_fd: ProbeDirFd,
    recovery_fd: ProbeDirFd,
    item_hash_name: std::ffi::OsString,
    workspace_fd: Option<ProbeDirFd>,
}

#[cfg(not(unix))]
struct PinnedStagingParentGuard;

impl PinnedStagingParentGuard {
    fn release(self) {}
}

#[cfg(unix)]
fn unix_dir_fd_identity_marker(fd: std::os::fd::RawFd) -> Result<String, Hdf5RangeTransferError> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `fd` is a live directory descriptor and `st` is writable storage.
    if unsafe { libc::fstat(fd, st.as_mut_ptr()) } != 0 {
        return Err(Hdf5RangeTransferError::WorkspaceInvalid);
    }
    // SAFETY: `fstat` succeeded so `st` is initialized.
    let st = unsafe { st.assume_init() };
    if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
        return Err(Hdf5RangeTransferError::WorkspaceInvalid);
    }
    #[allow(clippy::unnecessary_cast)]
    Ok(format!("unix:{}:{}", st.st_dev as u64, st.st_ino as u64))
}

#[cfg(unix)]
fn open_and_verify_pinned_staging_workspace(
    pinned: &PinnedStagingParentGuard,
    workspace_root: &std::path::Path,
    anchored: bool,
) -> Result<Hdf5RangeWorkspaceV1, Hdf5RangeTransferError> {
    use std::os::fd::AsRawFd;
    let created_ws_fd;
    let expected_fd = if let Some(existing_fd) = pinned.workspace_fd.as_ref() {
        existing_fd.0.as_raw_fd()
    } else if anchored {
        return Err(Hdf5RangeTransferError::WorkspaceInvalid);
    } else {
        created_ws_fd = mkdirat_and_open_child_non_symlink_dir(
            pinned.recovery_fd.0.as_raw_fd(),
            &pinned.item_hash_name,
        )?;
        created_ws_fd.0.as_raw_fd()
    };
    let expected_identity = unix_dir_fd_identity_marker(expected_fd)?;
    let workspace = Hdf5RangeWorkspaceV1::open_existing(workspace_root.to_path_buf())?;
    let (_, opened_identity) = workspace.planning_workspace_identity_v2()?;
    if opened_identity != expected_identity {
        return Err(Hdf5RangeTransferError::WorkspaceInvalid);
    }
    Ok(workspace)
}

#[cfg(not(unix))]
fn open_and_verify_pinned_staging_workspace(
    _pinned: &PinnedStagingParentGuard,
    workspace_root: &std::path::Path,
    anchored: bool,
) -> Result<Hdf5RangeWorkspaceV1, Hdf5RangeTransferError> {
    if anchored {
        Hdf5RangeWorkspaceV1::open_existing(workspace_root.to_path_buf())
    } else {
        Hdf5RangeWorkspaceV1::new(workspace_root.to_path_buf())
    }
}

#[cfg(unix)]
fn pin_staging_workspace_chain(
    staging_base: &std::path::Path,
    workspace_root: &std::path::Path,
) -> Option<(
    ProbeDirFd,
    std::ffi::CString,
    ProbeDirFd,
    ProbeDirFd,
    std::ffi::CString,
    ProbeDirFd,
)> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    let recovery_parent = workspace_root.parent()?;
    if recovery_parent.file_name().and_then(|n| n.to_str()) != Some(".nisar-subset-v2-recovery") {
        return None;
    }
    let output_key_dir = recovery_parent.parent()?;
    if output_key_dir.parent() != Some(staging_base) {
        return None;
    }
    let output_key_name = output_key_dir.file_name()?;
    let item_hash_name = workspace_root.file_name()?;
    let base_fd = open_pinned_non_symlink_dir(staging_base)?;
    let output_key_fd = open_pinned_child_non_symlink_dir(base_fd.0.as_raw_fd(), output_key_name)?;
    let recovery_fd = open_pinned_child_non_symlink_dir(
        output_key_fd.0.as_raw_fd(),
        std::ffi::OsStr::new(".nisar-subset-v2-recovery"),
    )?;
    let workspace_fd =
        open_pinned_child_non_symlink_dir(recovery_fd.0.as_raw_fd(), item_hash_name)?;
    let output_key_cname = std::ffi::CString::new(output_key_name.as_bytes()).ok()?;
    let item_hash_cname = std::ffi::CString::new(item_hash_name.as_bytes()).ok()?;
    Some((
        base_fd,
        output_key_cname,
        output_key_fd,
        recovery_fd,
        item_hash_cname,
        workspace_fd,
    ))
}

#[cfg(not(unix))]
fn verify_non_symlink_dir_metadata(path: &std::path::Path) -> bool {
    let Ok(md) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if md.file_type().is_symlink() || !md.is_dir() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    true
}

#[cfg(not(unix))]
fn is_regular_non_symlink_file(path: &std::path::Path) -> bool {
    let Ok(md) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if md.file_type().is_symlink() || !md.is_file() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    true
}

#[cfg(not(unix))]
fn verify_staging_workspace_chain(
    staging_base: &std::path::Path,
    workspace_root: &std::path::Path,
) -> bool {
    let Some(recovery_parent) = workspace_root.parent() else {
        return false;
    };
    if recovery_parent.file_name().and_then(|n| n.to_str()) != Some(".nisar-subset-v2-recovery") {
        return false;
    }
    let Some(output_key_dir) = recovery_parent.parent() else {
        return false;
    };
    if output_key_dir.parent() != Some(staging_base) {
        return false;
    }
    verify_non_symlink_dir_metadata(staging_base)
        && verify_non_symlink_dir_metadata(output_key_dir)
        && verify_non_symlink_dir_metadata(recovery_parent)
        && verify_non_symlink_dir_metadata(workspace_root)
}

#[cfg(unix)]
fn part_file_physical_bytes(path: &std::path::Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .ok()
        .filter(|md| md.is_file())
        .map(|md| md.blocks().saturating_mul(512))
}

#[cfg(not(unix))]
fn part_file_physical_bytes(_path: &std::path::Path) -> Option<u64> {
    // Never fall back to `metadata().len()`, which equals the full remote
    // archive size on sparse files (for example Windows NTFS sparse files).
    None
}

/// Exact remaining transfer bytes to admit on the off-volume sparse cache.
/// Never reads logical file length; verified checkpoint bytes are additionally
/// capped by real allocated physical bytes when the platform reports them.
pub(crate) fn remaining_staging_transfer_bytes(
    planned_bytes: u64,
    verified_completed_bytes: u64,
    part_physical_bytes: Option<u64>,
) -> u64 {
    let credited = match part_physical_bytes {
        Some(physical) => verified_completed_bytes.min(physical),
        None => verified_completed_bytes,
    };
    planned_bytes.saturating_sub(credited)
}

pub(crate) fn default_sparse_recovery_staging_base() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("EOStage")
                .join("nisar-subset-v2-sparse-recovery"),
        )
    }
    #[cfg(windows)]
    {
        let local = std::env::var_os("LOCALAPPDATA")?;
        Some(
            PathBuf::from(local)
                .join("EOStage")
                .join("nisar-subset-v2-sparse-recovery"),
        )
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(cache) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return Some(
                PathBuf::from(cache)
                    .join("EOStage")
                    .join("nisar-subset-v2-sparse-recovery"),
            );
        }
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join(".cache")
                .join("EOStage")
                .join("nisar-subset-v2-sparse-recovery"),
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

/// Normalizes Windows verbatim prefixes (`\\?\`, `\\?\UNC\`), slash separators,
/// duplicate interior separators, trailing slashes, and ASCII drive-letter case
/// so online canonicalized paths (e.g. `\\?\D:\Out`) and disconnected raw paths
/// (e.g. `d:/Out\`) produce the exact same offline cache key.
pub(crate) fn normalize_sparse_output_root_key_input(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    let is_windows_verbatim_unc = raw.len() >= 8
        && (raw.starts_with(r"\\?\") || raw.starts_with("//?/"))
        && raw.as_bytes()[4..8].eq_ignore_ascii_case(br"UNC\")
        || (raw.len() >= 8
            && (raw.starts_with(r"\\?\") || raw.starts_with("//?/"))
            && raw.as_bytes()[4..7].eq_ignore_ascii_case(b"UNC")
            && raw.as_bytes()[7] == b'/');
    let is_windows_verbatim_drive = raw.len() >= 6
        && (raw.starts_with(r"\\?\") || raw.starts_with("//?/"))
        && raw.as_bytes()[4].is_ascii_alphabetic()
        && raw.as_bytes()[5] == b':';
    let is_windows_drive =
        raw.len() >= 2 && raw.as_bytes()[0].is_ascii_alphabetic() && raw.as_bytes()[1] == b':';
    let is_windows_unc = raw.starts_with(r"\\") || raw.starts_with("//");
    if is_windows_verbatim_unc || is_windows_verbatim_drive || is_windows_drive || is_windows_unc {
        let mut s = raw.replace('/', r"\");
        if s.len() >= 8
            && s.starts_with(r"\\?\")
            && s.as_bytes()[4..8].eq_ignore_ascii_case(br"UNC\")
        {
            s = format!(r"\\{}", &s[8..]);
        } else if s.len() >= 6
            && s.starts_with(r"\\?\")
            && s.as_bytes()[4].is_ascii_alphabetic()
            && s.as_bytes()[5] == b':'
        {
            s = s[4..].to_owned();
        }
        let mut out = String::with_capacity(s.len());
        let is_unc = s.starts_with(r"\\");
        let rest = if is_unc {
            out.push_str(r"\\");
            s[2..].trim_start_matches('\\')
        } else {
            s.as_str()
        };
        let mut prev_slash = false;
        for (i, ch) in rest.chars().enumerate() {
            if ch == '\\' {
                if !prev_slash {
                    out.push('\\');
                    prev_slash = true;
                }
            } else {
                prev_slash = false;
                if !is_unc && i == 0 && ch.is_ascii_alphabetic() {
                    out.push(ch.to_ascii_uppercase());
                } else {
                    out.push(ch);
                }
            }
        }
        let is_drive_root =
            out.len() == 3 && out.as_bytes()[1] == b':' && out.as_bytes()[2] == b'\\';
        if !is_drive_root && out.len() > 2 {
            while out.ends_with('\\') && out.len() > 2 {
                out.pop();
            }
        }
        return out;
    }
    let mut out = raw.into_owned();
    while out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

fn sparse_staging_workspace_root_for_path(
    staging_base: &std::path::Path,
    output_path: &std::path::Path,
    task_id: &str,
    item_id: &str,
) -> PathBuf {
    let mut output_digest = Sha256::new();
    output_digest.update(b"NisarSubsetV2SparseOutputRoot");
    output_digest.update(normalize_sparse_output_root_key_input(output_path).as_bytes());
    let output_key = format!("{:x}", output_digest.finalize());
    legacy_nisar_subset_v2_recovery_workspace_root_for(
        &staging_base.join(output_key),
        task_id,
        item_id,
    )
}

pub(crate) fn nisar_subset_v2_sparse_staging_workspace_root_for(
    staging_base: &std::path::Path,
    output_root: &std::path::Path,
    task_id: &str,
    item_id: &str,
) -> PathBuf {
    let canonical_output =
        std::fs::canonicalize(output_root).unwrap_or_else(|_| output_root.to_path_buf());
    sparse_staging_workspace_root_for_path(staging_base, &canonical_output, task_id, item_id)
}

fn find_existing_off_volume_sparse_staging_workspace_pinned(
    staging_base: &std::path::Path,
    output_root: &std::path::Path,
    task_id: &str,
    item_id: &str,
) -> Option<(PathBuf, PinnedStagingParentGuard)> {
    let canonical_candidate = nisar_subset_v2_sparse_staging_workspace_root_for(
        staging_base,
        output_root,
        task_id,
        item_id,
    );
    let raw_candidate =
        sparse_staging_workspace_root_for_path(staging_base, output_root, task_id, item_id);
    for candidate in [canonical_candidate, raw_candidate] {
        #[cfg(unix)]
        if let Some((base_fd, _ok_c, output_key_fd, recovery_fd, _ih_c, workspace_fd)) =
            pin_staging_workspace_chain(staging_base, &candidate)
        {
            let Some(item_hash_name) = candidate.file_name().map(|n| n.to_os_string()) else {
                continue;
            };
            return Some((
                candidate,
                PinnedStagingParentGuard {
                    _base_fd: base_fd,
                    _output_key_fd: output_key_fd,
                    recovery_fd,
                    item_hash_name,
                    workspace_fd: Some(workspace_fd),
                },
            ));
        }
        #[cfg(not(unix))]
        if verify_staging_workspace_chain(staging_base, &candidate) {
            return Some((candidate, PinnedStagingParentGuard));
        }
    }
    None
}

#[cfg(all(test, unix))]
fn find_existing_off_volume_sparse_staging_workspace(
    staging_base: &std::path::Path,
    output_root: &std::path::Path,
    task_id: &str,
    item_id: &str,
) -> Option<PathBuf> {
    find_existing_off_volume_sparse_staging_workspace_pinned(
        staging_base,
        output_root,
        task_id,
        item_id,
    )
    .map(|(path, _)| path)
}

fn ensure_and_pin_staging_workspace_path(
    staging_base: &std::path::Path,
    output_root: &std::path::Path,
    task_id: &str,
    item_id: &str,
) -> Result<(PathBuf, PinnedStagingParentGuard), Hdf5RangeTransferError> {
    let candidate = nisar_subset_v2_sparse_staging_workspace_root_for(
        staging_base,
        output_root,
        task_id,
        item_id,
    );
    let recovery_parent = candidate
        .parent()
        .ok_or(Hdf5RangeTransferError::WorkspaceInvalid)?;
    let output_key_dir = recovery_parent
        .parent()
        .ok_or(Hdf5RangeTransferError::WorkspaceInvalid)?;
    let output_key_name = output_key_dir
        .file_name()
        .ok_or(Hdf5RangeTransferError::WorkspaceInvalid)?;
    let item_hash_name = candidate
        .file_name()
        .ok_or(Hdf5RangeTransferError::WorkspaceInvalid)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if matches!(
            std::fs::symlink_metadata(staging_base),
            Ok(ref md) if md.file_type().is_symlink() || !md.is_dir()
        ) {
            return Err(Hdf5RangeTransferError::WorkspaceInvalid);
        }
        std::fs::create_dir_all(staging_base)
            .map_err(|_| Hdf5RangeTransferError::WorkspaceInvalid)?;
        let base_fd = open_pinned_non_symlink_dir(staging_base)
            .ok_or(Hdf5RangeTransferError::WorkspaceInvalid)?;
        let base_sparse = {
            #[cfg(target_os = "macos")]
            {
                if macos_dir_fd_is_known_non_sparse(base_fd.0.as_raw_fd()) {
                    Some(false)
                } else {
                    unix_probe_dir_fd_supports_sparse(base_fd.0.as_raw_fd())
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                unix_probe_dir_fd_supports_sparse(base_fd.0.as_raw_fd())
            }
        };
        if base_sparse != Some(true) {
            return Err(Hdf5RangeTransferError::WorkspaceInvalid);
        }
        let output_key_fd =
            mkdirat_and_open_child_non_symlink_dir(base_fd.0.as_raw_fd(), output_key_name)?;
        let recovery_fd = mkdirat_and_open_child_non_symlink_dir(
            output_key_fd.0.as_raw_fd(),
            std::ffi::OsStr::new(".nisar-subset-v2-recovery"),
        )?;
        let c_item = {
            use std::os::unix::ffi::OsStrExt;
            std::ffi::CString::new(item_hash_name.as_bytes())
                .map_err(|_| Hdf5RangeTransferError::WorkspaceInvalid)?
        };
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `recovery_fd` is live, `c_item` is NUL-terminated, `AT_SYMLINK_NOFOLLOW` never follows symlinks.
        let rc = unsafe {
            libc::fstatat(
                recovery_fd.0.as_raw_fd(),
                c_item.as_ptr(),
                st.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        let mut existing_ws_fd = None;
        if rc == 0 {
            // SAFETY: `fstatat` returned 0.
            let mode = unsafe { st.assume_init().st_mode };
            if (mode & libc::S_IFMT) != libc::S_IFDIR {
                return Err(Hdf5RangeTransferError::WorkspaceInvalid);
            }
            let ws_fd =
                open_pinned_child_non_symlink_dir(recovery_fd.0.as_raw_fd(), item_hash_name)
                    .ok_or(Hdf5RangeTransferError::WorkspaceInvalid)?;
            existing_ws_fd = Some(ws_fd);
        } else {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ENOENT) {
                return Err(Hdf5RangeTransferError::WorkspaceInvalid);
            }
        }
        let guard = PinnedStagingParentGuard {
            _base_fd: base_fd,
            _output_key_fd: output_key_fd,
            recovery_fd,
            item_hash_name: item_hash_name.to_os_string(),
            workspace_fd: existing_ws_fd,
        };
        Ok((candidate, guard))
    }
    #[cfg(not(unix))]
    {
        if std::fs::symlink_metadata(staging_base).is_ok()
            && !verify_non_symlink_dir_metadata(staging_base)
        {
            return Err(Hdf5RangeTransferError::WorkspaceInvalid);
        }
        std::fs::create_dir_all(staging_base)
            .map_err(|_| Hdf5RangeTransferError::WorkspaceInvalid)?;
        if !verify_non_symlink_dir_metadata(staging_base)
            || directory_supports_sparse_files_strict(staging_base) != Some(true)
        {
            return Err(Hdf5RangeTransferError::WorkspaceInvalid);
        }
        for dir in [output_key_dir, recovery_parent] {
            if std::fs::symlink_metadata(dir).is_ok() {
                if !verify_non_symlink_dir_metadata(dir) {
                    return Err(Hdf5RangeTransferError::WorkspaceInvalid);
                }
            } else {
                std::fs::create_dir(dir).map_err(|_| Hdf5RangeTransferError::WorkspaceInvalid)?;
                if !verify_non_symlink_dir_metadata(dir) {
                    return Err(Hdf5RangeTransferError::WorkspaceInvalid);
                }
            }
        }
        if std::fs::symlink_metadata(&candidate).is_ok()
            && !verify_non_symlink_dir_metadata(&candidate)
        {
            return Err(Hdf5RangeTransferError::WorkspaceInvalid);
        }
        let _ = (output_key_name, item_hash_name);
        Ok((candidate, PinnedStagingParentGuard))
    }
}

fn cleanup_off_volume_sparse_staging_if_unlocked(
    workspace_root: &std::path::Path,
    output_root: &std::path::Path,
    staging_base: &std::path::Path,
) -> Result<bool, Hdf5RangeTransferError> {
    if workspace_root.starts_with(output_root) || !workspace_root.starts_with(staging_base) {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let Some((
            base_fd,
            output_key_cname,
            output_key_fd,
            recovery_fd,
            item_hash_cname,
            workspace_fd,
        )) = pin_staging_workspace_chain(staging_base, workspace_root)
        else {
            return Ok(false);
        };
        // Hold an exclusive non-blocking flock on the pinned workspace directory fd
        // AND on the required lock file fd across all child unlinks AND AT_REMOVEDIR.
        // If either lock cannot be acquired, skip cleanup safely without deleting anything.
        // SAFETY: `workspace_fd` is a valid pinned directory descriptor.
        if unsafe { libc::flock(workspace_fd.0.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Ok(false);
        }
        let lock_file = match try_acquire_lock_at_dirfd(workspace_fd.0.as_raw_fd()) {
            Ok(file) => file,
            Err(_) => return Ok(false),
        };
        // Delete all children except `range-workspace-v1.lock`, keeping the lock file
        // linked while contents are removed and while the workspace dir flock is held.
        remove_dir_contents_at(workspace_fd.0.as_raw_fd(), Some(c"range-workspace-v1.lock"))?;
        // Unlink the lock file immediately before AT_REMOVEDIR while holding both
        // `lock_file` and the exclusive `flock` on `workspace_fd`.
        // SAFETY: `workspace_fd` is pinned and exclusively flocked.
        if unsafe {
            libc::unlinkat(
                workspace_fd.0.as_raw_fd(),
                c"range-workspace-v1.lock".as_ptr(),
                0,
            )
        } != 0
        {
            return Err(Hdf5RangeTransferError::WorkspaceInvalid);
        }
        // SAFETY: `recovery_fd`, `output_key_fd`, and `base_fd` are pinned non-symlink FDs;
        // `AT_REMOVEDIR` removes only empty child directories. Keep `workspace_fd` (flocked)
        // and `lock_file` alive strictly through `AT_REMOVEDIR`.
        unsafe {
            if libc::unlinkat(
                recovery_fd.0.as_raw_fd(),
                item_hash_cname.as_ptr(),
                libc::AT_REMOVEDIR,
            ) != 0
            {
                return Err(Hdf5RangeTransferError::WorkspaceInvalid);
            }
            drop(lock_file);
            drop(workspace_fd);
            drop(recovery_fd);
            libc::unlinkat(
                output_key_fd.0.as_raw_fd(),
                c".nisar-subset-v2-recovery".as_ptr(),
                libc::AT_REMOVEDIR,
            );
            drop(output_key_fd);
            libc::unlinkat(
                base_fd.0.as_raw_fd(),
                output_key_cname.as_ptr(),
                libc::AT_REMOVEDIR,
            );
        }
        Ok(true)
    }
    #[cfg(not(unix))]
    {
        if !verify_staging_workspace_chain(staging_base, workspace_root) {
            return Ok(false);
        }
        let (Ok(canon_base), Ok(canon_ws)) = (
            std::fs::canonicalize(staging_base),
            std::fs::canonicalize(workspace_root),
        ) else {
            return Ok(false);
        };
        if !canon_ws.starts_with(&canon_base) {
            return Ok(false);
        }
        // Match the Unix contract: require an existing regular, non-symlink
        // lock file before attempting cleanup (never let `cleanup_if_unlocked`
        // create one via `create(true)`), and skip safely when locked/busy.
        let lock_path = workspace_root.join("range-workspace-v1.lock");
        if !is_regular_non_symlink_file(&lock_path) {
            return Ok(false);
        }
        let removed = match Hdf5RangeWorkspaceV1::cleanup_if_unlocked(workspace_root) {
            Ok(removed) => removed,
            Err(Hdf5RangeTransferError::WorkspaceBusy) => return Ok(false),
            Err(err) => return Err(err),
        };
        if removed {
            if let Some(output_key_dir) = workspace_root.parent().and_then(|p| p.parent()) {
                if verify_non_symlink_dir_metadata(output_key_dir)
                    && std::fs::read_dir(output_key_dir)
                        .ok()
                        .is_some_and(|mut entries| entries.next().is_none())
                {
                    let _ = std::fs::remove_dir(output_key_dir);
                }
            }
        }
        Ok(removed)
    }
}

fn try_select_nisar_subset_v2_recovery_workspace_root_pinned_for(
    output_root: &std::path::Path,
    task_id: &str,
    item_id: &str,
    output_supports_sparse: bool,
    staging_base: Option<&std::path::Path>,
) -> Result<(PathBuf, Option<PinnedStagingParentGuard>), Hdf5RangeTransferError> {
    let legacy_root =
        legacy_nisar_subset_v2_recovery_workspace_root_for(output_root, task_id, item_id);
    // Always honor an existing legacy workspace so preserved/resumed tasks are never orphaned.
    if std::fs::symlink_metadata(&legacy_root).is_ok() {
        return Ok((legacy_root, None));
    }
    // Always honor an existing off-volume staged workspace BEFORE consulting
    // output_supports_sparse so temporarily disconnecting an external ExFAT drive
    // never orphans an in-progress recovery workspace.
    if let Some(base) = staging_base {
        if let Some((existing_staged, guard)) =
            find_existing_off_volume_sparse_staging_workspace_pinned(
                base,
                output_root,
                task_id,
                item_id,
            )
        {
            return Ok((existing_staged, Some(guard)));
        }
    }
    if output_supports_sparse {
        return Ok((legacy_root, None));
    }
    if let Some(base) = staging_base {
        let (path, guard) =
            ensure_and_pin_staging_workspace_path(base, output_root, task_id, item_id)?;
        return Ok((path, Some(guard)));
    }
    Ok((legacy_root, None))
}

#[cfg(test)]
fn try_select_nisar_subset_v2_recovery_workspace_root_for(
    output_root: &std::path::Path,
    task_id: &str,
    item_id: &str,
    output_supports_sparse: bool,
    staging_base: Option<&std::path::Path>,
) -> Result<PathBuf, Hdf5RangeTransferError> {
    try_select_nisar_subset_v2_recovery_workspace_root_pinned_for(
        output_root,
        task_id,
        item_id,
        output_supports_sparse,
        staging_base,
    )
    .map(|(path, _)| path)
}

#[cfg(test)]
fn select_nisar_subset_v2_recovery_workspace_root_for(
    output_root: &std::path::Path,
    task_id: &str,
    item_id: &str,
    output_supports_sparse: bool,
    staging_base: Option<&std::path::Path>,
) -> PathBuf {
    try_select_nisar_subset_v2_recovery_workspace_root_for(
        output_root,
        task_id,
        item_id,
        output_supports_sparse,
        staging_base,
    )
    .unwrap_or_else(|_| {
        legacy_nisar_subset_v2_recovery_workspace_root_for(output_root, task_id, item_id)
    })
}

fn try_nisar_subset_v2_recovery_workspace_root_pinned_for(
    output_root: &std::path::Path,
    task_id: &str,
    item_id: &str,
) -> Result<(PathBuf, Option<PinnedStagingParentGuard>), Hdf5RangeTransferError> {
    let legacy_root =
        legacy_nisar_subset_v2_recovery_workspace_root_for(output_root, task_id, item_id);
    if std::fs::symlink_metadata(&legacy_root).is_ok() {
        return Ok((legacy_root, None));
    }
    let staging_base = default_sparse_recovery_staging_base();
    if let Some(base) = staging_base.as_deref() {
        if let Some((existing_staged, guard)) =
            find_existing_off_volume_sparse_staging_workspace_pinned(
                base,
                output_root,
                task_id,
                item_id,
            )
        {
            return Ok((existing_staged, Some(guard)));
        }
    }
    let output_supports_sparse = directory_supports_sparse_files(output_root);
    try_select_nisar_subset_v2_recovery_workspace_root_pinned_for(
        output_root,
        task_id,
        item_id,
        output_supports_sparse,
        staging_base.as_deref(),
    )
}

#[cfg(feature = "nisar-subset-production")]
fn try_nisar_subset_v2_recovery_workspace_root_pinned(
    work: &DownloadWork,
) -> Result<(PathBuf, Option<PinnedStagingParentGuard>), Hdf5RangeTransferError> {
    try_nisar_subset_v2_recovery_workspace_root_pinned_for(
        &work.task.output_root,
        &work.task.task_id,
        &work.item.item_id,
    )
}

pub fn nisar_subset_v2_recovery_workspace_root_for(
    output_root: &std::path::Path,
    task_id: &str,
    item_id: &str,
) -> PathBuf {
    try_nisar_subset_v2_recovery_workspace_root_pinned_for(output_root, task_id, item_id)
        .map(|(path, _)| path)
        .unwrap_or_else(|_| {
            legacy_nisar_subset_v2_recovery_workspace_root_for(output_root, task_id, item_id)
        })
}

pub(crate) fn nisar_subset_v2_off_volume_staging_dir(
    output_root: &std::path::Path,
    task_id: &str,
    item_id: &str,
) -> Option<PathBuf> {
    let workspace_root = nisar_subset_v2_recovery_workspace_root_for(output_root, task_id, item_id);
    if workspace_root.starts_with(output_root) {
        None
    } else {
        Some(workspace_root)
    }
}

#[cfg(feature = "nisar-subset-production")]
pub(crate) fn nisar_subset_v2_recovery_workspace_root(work: &DownloadWork) -> PathBuf {
    nisar_subset_v2_recovery_workspace_root_for(
        &work.task.output_root,
        &work.task.task_id,
        &work.item.item_id,
    )
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_v2_resolver_failure(
    error: &crate::ResolverExecutionError,
) -> (&'static str, String, bool) {
    (error.code(), error.diagnostic_reason(), error.retryable())
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_v2_resolver_error_is_lifecycle_stop(error: &crate::ResolverExecutionError) -> bool {
    matches!(error, crate::ResolverExecutionError::Cancelled)
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_v2_science_auth_refresh_failure(
    error: &crate::ResolverExecutionError,
    control: &WorkerControl,
) -> (
    crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2,
    Option<&'static str>,
) {
    use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as ScienceError;

    if matches!(error, crate::ResolverExecutionError::Cancelled) {
        let stopped = if control.is_paused() && !control.is_cancelled() {
            ScienceError::Paused
        } else {
            ScienceError::Cancelled
        };
        return (stopped, None);
    }

    // The control flag may race with a genuine provider/auth failure. Only the
    // resolver's typed Cancelled variant is lifecycle control; every other
    // error must keep its allowlisted upstream diagnostic. A transient refresh
    // grant or post-refresh probe failure may be retried (design 2026-10-17 §4).
    let mapped = if error.bhoonidhi_auth_refresh_is_transient() {
        ScienceError::AuthRefreshTransient
    } else {
        ScienceError::AuthRefreshFailed
    };
    (mapped, error.bhoonidhi_auth_diagnostic())
}

#[cfg(feature = "nisar-subset-production")]
fn finalize_nisar_subset_v2_outcome_and_cleanup(
    result: &mut DownloadItemResult,
    cleanup_control: &WorkerControl,
    workspace_root: &std::path::Path,
    output_root: &std::path::Path,
) {
    if result.outcome == DownloadOutcome::Interrupted && cleanup_control.is_user_cancelled() {
        result.outcome = DownloadOutcome::Cancelled;
    }
    if result.outcome == DownloadOutcome::Cancelled && cleanup_control.is_user_cancelled() {
        // All Hdf5RangeWorkspaceV1, bootstrap, range_transfer, writer, and lock
        // handles inside execute_nisar_subset_v2_body have been dropped. Reclaim
        // only this item's temporary recovery workspace on explicit user
        // cancellation (never on non-destructive scheduler shutdown or pause).
        let _ = Hdf5RangeWorkspaceV1::cleanup_if_unlocked(workspace_root);
    } else if result.outcome == DownloadOutcome::Completed && result.failure.is_none() {
        // Once the final subset artifact and manifest are durably promoted on
        // the destination volume, reclaim only dedicated off-volume sparse
        // staging (never touching on-volume recovery or destination outputs).
        if let Some(staging_base) = default_sparse_recovery_staging_base() {
            if let Err(error) = cleanup_off_volume_sparse_staging_if_unlocked(
                workspace_root,
                output_root,
                &staging_base,
            ) {
                eprintln!(
                    "warning: failed to reclaim completed off-volume sparse staging error={error:?}"
                );
            }
        }
    }
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_v2_stopped_result(
    work: &DownloadWork,
    destination: PathBuf,
    control: &WorkerControl,
) -> DownloadItemResult {
    let cancelled = control.is_user_cancelled();
    DownloadItemResult {
        task_id: work.task.task_id.clone(),
        item_id: work.item.item_id.clone(),
        outcome: if cancelled {
            DownloadOutcome::Cancelled
        } else {
            DownloadOutcome::Interrupted
        },
        destination,
        bytes_written: 0,
        attempt_count: 1,
        // A cooperative pause/cancel is a task lifecycle transition, not a
        // provider or transport failure. Persisting a synthetic DownloadFailure
        // here makes the task history look like an upstream channel error and
        // can overwrite the user's view of the real provider diagnostic.
        failure: None,
        finished_at: timestamp_now(),
    }
}

#[cfg(feature = "nisar-subset-production")]
struct BhoonidhiBearerAuthHookV2(Arc<crate::BhoonidhiSession>);

#[cfg(feature = "nisar-subset-production")]
fn classify_bhoonidhi_bearer_error(
    error: crate::BhoonidhiAuthError,
) -> crate::nisar_planning_v2::NisarBearerAuthErrorV2 {
    use crate::nisar_planning_v2::NisarBearerAuthErrorV2 as HookErr;
    use crate::BhoonidhiAuthError as Auth;
    match error {
        Auth::Timeout | Auth::Transport => HookErr::Transient(error.code()),
        _ => HookErr::Terminal(error.code()),
    }
}

#[cfg(feature = "nisar-subset-production")]
impl crate::nisar_planning_v2::NisarBearerAuthHookV2 for BhoonidhiBearerAuthHookV2 {
    fn current_bearer(
        &self,
        control: &WorkerControl,
    ) -> Result<
        Option<(crate::http_transfer::SecretString, u64)>,
        crate::nisar_planning_v2::NisarBearerAuthErrorV2,
    > {
        if control.is_cancelled() || control.is_paused() {
            return Err(crate::nisar_planning_v2::NisarBearerAuthErrorV2::Terminal(
                "EXECUTION_STOPPED",
            ));
        }
        let token = match self.0.access_token() {
            Ok(token) => token,
            Err(crate::BhoonidhiAuthError::Timeout) => {
                self.0
                    .refresh_if_expired()
                    .map_err(classify_bhoonidhi_bearer_error)?;
                self.0
                    .access_token()
                    .map_err(classify_bhoonidhi_bearer_error)?
            }
            Err(error) => return Err(classify_bhoonidhi_bearer_error(error)),
        };
        Ok(Some((
            crate::http_transfer::SecretString::new(token.as_str().to_owned()),
            token.generation(),
        )))
    }

    fn refresh_after_rejection(
        &self,
        failed_generation: u64,
        control: &WorkerControl,
    ) -> Result<
        (crate::http_transfer::SecretString, u64),
        crate::nisar_planning_v2::NisarBearerAuthErrorV2,
    > {
        if control.is_cancelled() || control.is_paused() {
            return Err(crate::nisar_planning_v2::NisarBearerAuthErrorV2::Terminal(
                "EXECUTION_STOPPED",
            ));
        }
        let _outcome = self
            .0
            .refresh_after_rejection(failed_generation)
            .map_err(classify_bhoonidhi_bearer_error)?;
        let token = self
            .0
            .access_token()
            .map_err(classify_bhoonidhi_bearer_error)?;
        Ok((
            crate::http_transfer::SecretString::new(token.as_str().to_owned()),
            token.generation(),
        ))
    }
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_v2_planning_failure(
    work: &DownloadWork,
    destination: PathBuf,
    error: crate::NisarSubsetPlanningErrorV2,
    observation: Option<&crate::nisar_planning_v2::NisarSubsetRangeFailureObservationV2>,
    control: &WorkerControl,
) -> DownloadItemResult {
    nisar_v2_planning_failure_after(
        work,
        destination,
        error,
        observation.map_or(&[], std::slice::from_ref),
        control,
    )
}

/// The planning failure after the Range failure observations of this
/// execution; the last one is described. A failure of a retried planning Range
/// also names its attempts, as a science Range failure does (downloader
/// enhancement D1c: the preflight; D1d: metadata prefix, metadata discovery and
/// additional geolocation, each retried up to three times).
#[cfg(feature = "nisar-subset-production")]
pub(crate) fn nisar_v2_planning_failure_after(
    work: &DownloadWork,
    destination: PathBuf,
    error: crate::NisarSubsetPlanningErrorV2,
    observations: &[crate::nisar_planning_v2::NisarSubsetRangeFailureObservationV2],
    control: &WorkerControl,
) -> DownloadItemResult {
    let observation = observations.last();
    if error == crate::NisarSubsetPlanningErrorV2::ExecutionStopped {
        return nisar_v2_stopped_result(work, destination, control);
    }
    // Issue #8 slice 6: an output refused before the freeze is a local result.
    if let Some(refusal) = crate::nisar_subset_stream_v2::v2_output_refusal_of(error) {
        let failure = crate::nisar_output_diagnostics_v2::nisar_v2_output_refusal(
            "planning_admission",
            refusal,
            "计划未冻结，没有发起科学数据请求；",
        );
        return failure_result(
            work,
            destination,
            failure.code,
            &failure.reason_zh,
            failure.retryable,
        );
    }
    let retryable = matches!(
        error,
        crate::NisarSubsetPlanningErrorV2::BootstrapPartialResponse
            | crate::NisarSubsetPlanningErrorV2::BootstrapTransport
    );
    let code = match error {
        crate::NisarSubsetPlanningErrorV2::DeliveryKindInvalid => {
            "NISAR_SUBSET_V2_DELIVERY_KIND_INVALID"
        }
        crate::NisarSubsetPlanningErrorV2::PreparedIntentInvalid
        | crate::NisarSubsetPlanningErrorV2::PreparedIntentChanged => {
            "NISAR_SUBSET_V2_PREPARED_INTENT_INVALID"
        }
        crate::NisarSubsetPlanningErrorV2::FrozenPlanMissing
        | crate::NisarSubsetPlanningErrorV2::FrozenPlanInvalid
        | crate::NisarSubsetPlanningErrorV2::FinalPlanInvalid => {
            "NISAR_SUBSET_V2_FROZEN_PLAN_INVALID"
        }
        crate::NisarSubsetPlanningErrorV2::PlanningWorkspaceMissing => {
            "NISAR_SUBSET_V2_PLANNING_WORKSPACE_MISSING"
        }
        crate::NisarSubsetPlanningErrorV2::PlanningWorkspaceIdentityMismatch => {
            "NISAR_SUBSET_V2_PLANNING_WORKSPACE_IDENTITY_MISMATCH"
        }
        crate::NisarSubsetPlanningErrorV2::RecoveryInvalid => "NISAR_SUBSET_V2_RECOVERY_INVALID",
        crate::NisarSubsetPlanningErrorV2::BootstrapFailed => "NISAR_SUBSET_V2_BOOTSTRAP_FAILED",
        crate::NisarSubsetPlanningErrorV2::BootstrapAuthRejected => "NISAR_SUBSET_V2_AUTH_FAILED",
        crate::NisarSubsetPlanningErrorV2::BootstrapForbidden => "NISAR_SUBSET_V2_ACCESS_FORBIDDEN",
        crate::NisarSubsetPlanningErrorV2::BootstrapSourceUnavailable => {
            "NISAR_SUBSET_V2_SOURCE_UNAVAILABLE"
        }
        crate::NisarSubsetPlanningErrorV2::BootstrapRangeUnsupported => {
            "NISAR_SUBSET_V2_RANGE_UNSUPPORTED"
        }
        crate::NisarSubsetPlanningErrorV2::BootstrapResponseInvalid => {
            "NISAR_SUBSET_V2_RESPONSE_INVALID"
        }
        crate::NisarSubsetPlanningErrorV2::BootstrapPartialResponse => {
            "NISAR_SUBSET_V2_PARTIAL_RESPONSE"
        }
        crate::NisarSubsetPlanningErrorV2::BootstrapTransport => "NISAR_SUBSET_V2_TRANSPORT_FAILED",
        crate::NisarSubsetPlanningErrorV2::BootstrapStrongValidatorRequired => {
            "NISAR_SUBSET_V2_STRONG_VALIDATOR_REQUIRED"
        }
        crate::NisarSubsetPlanningErrorV2::BootstrapRangeNotSatisfiable => {
            "NISAR_SUBSET_V2_RANGE_NOT_SATISFIABLE"
        }
        crate::NisarSubsetPlanningErrorV2::BootstrapStatisticsInvalid => {
            "NISAR_SUBSET_V2_BOOTSTRAP_STATISTICS_INVALID"
        }
        crate::NisarSubsetPlanningErrorV2::BootstrapBudgetExceeded
        | crate::NisarSubsetPlanningErrorV2::CombinedBudgetExceeded => {
            "NISAR_SUBSET_V2_COMBINED_BUDGET_EXCEEDED"
        }
        crate::NisarSubsetPlanningErrorV2::ScienceTransferObserved => {
            "NISAR_SUBSET_V2_PLANNING_SCIENCE_OVERLAP"
        }
        crate::NisarSubsetPlanningErrorV2::InventoryBindingInvalid
        | crate::NisarSubsetPlanningErrorV2::InventoryMismatch => {
            "NISAR_SUBSET_V2_INVENTORY_INVALID"
        }
        crate::NisarSubsetPlanningErrorV2::SelectedScienceMissing => {
            "NISAR_SUBSET_V2_SELECTED_SCIENCE_MISSING"
        }
        crate::NisarSubsetPlanningErrorV2::PhysicalMappingUnavailable => {
            "NISAR_SUBSET_V2_PHYSICAL_MAPPING_UNAVAILABLE"
        }
        crate::NisarSubsetPlanningErrorV2::PhysicalPlanInvalid => {
            "NISAR_SUBSET_V2_PHYSICAL_PLAN_INVALID"
        }
        crate::NisarSubsetPlanningErrorV2::ValidatorChanged
        | crate::NisarSubsetPlanningErrorV2::SourceValidatorChanged => {
            "NISAR_SUBSET_V2_VALIDATOR_CHANGED"
        }
        crate::NisarSubsetPlanningErrorV2::DependencyGraphInvalid => {
            "NISAR_SUBSET_V2_DEPENDENCY_GRAPH_INVALID"
        }
        crate::NisarSubsetPlanningErrorV2::FreezeFailed => "NISAR_SUBSET_V2_PLAN_FREEZE_FAILED",
        crate::NisarSubsetPlanningErrorV2::OutputLimitExceeded { .. } => {
            "NISAR_SUBSET_V2_WRITER_CAPTURE_LIMIT"
        }
        crate::NisarSubsetPlanningErrorV2::OutputDiskSpaceInsufficient { .. } => {
            "NISAR_SUBSET_V2_WRITER_DISK_SPACE_INSUFFICIENT"
        }
        crate::NisarSubsetPlanningErrorV2::StagingDiskSpaceInsufficient { .. } => {
            "NISAR_SUBSET_V2_STAGING_DISK_SPACE_INSUFFICIENT"
        }
        crate::NisarSubsetPlanningErrorV2::ExecutionStopped => unreachable!(),
    };
    let mut reason = error.to_string();
    if let Some(diagnostic) = crate::take_last_nisar_v2_planning_diagnostic() {
        // The planning diagnostic is built from allowlisted fields; filter and
        // truncate again so no URL, path or token can reach persistence.
        let sanitized = crate::nisar_diagnostic_text::sanitize_persisted_diagnostic(&diagnostic);
        reason.push_str(&format!(" ({sanitized})"));
    }
    if let Some((observation, diagnostic)) = observation
        .and_then(|observation| {
            observation
                .transport_diagnostic
                .map(|diagnostic| (observation, diagnostic))
        })
        .filter(|(observation, _)| {
            observation.failure_code == code
                && matches!(
                    observation.stage.as_str(),
                    "preflight"
                        | "metadata_prefix"
                        | "metadata_discovery"
                        | "additional_geolocation"
                        | "planning_revalidation"
                )
        })
    {
        if diagnostic.cause()
            == crate::http_transfer::ExactRangeTransportCause::TlsCertificate.as_str()
        {
            reason = format!(
                "{}，断点已保留。{reason}",
                crate::http_transfer::TLS_CERTIFICATE_FAILURE_ZH
            );
        }
        let http_status = observation
            .http_status
            .map_or_else(|| "none".to_owned(), |value| value.to_string());
        let response_body_bytes = observation
            .response_body_bytes
            .map_or_else(|| "none".to_owned(), |value| value.to_string());
        reason.push_str(&format!(
            " [stage={} transport_cause={} http_status={} request_count={} response_body_bytes={} range_start={} range_end_exclusive={}",
            observation.stage,
            diagnostic.cause(),
            http_status,
            observation.request_count,
            response_body_bytes,
            observation.start,
            observation.end_exclusive,
        ));
        if let Some(io_error_class) = diagnostic.io_error_class() {
            reason.push_str(&format!(" io_kind={}", io_error_class.as_str()));
        }
        // The retried planning Ranges name their real attempts (D1c: the
        // preflight; D1d: metadata prefix, metadata discovery and additional
        // geolocation; planning_revalidation retries): every observed failure
        // of the same stage and Range.
        if matches!(
            observation.stage.as_str(),
            "preflight"
                | "metadata_prefix"
                | "metadata_discovery"
                | "additional_geolocation"
                | "planning_revalidation"
        ) {
            let attempts = observations
                .iter()
                .filter(|earlier| {
                    earlier.stage == observation.stage
                        && earlier.start == observation.start
                        && earlier.end_exclusive == observation.end_exclusive
                })
                .count();
            reason.push_str(&format!(" attempts={attempts}"));
        }
        if diagnostic.cause()
            == crate::http_transfer::ExactRangeTransportCause::TlsCertificate.as_str()
        {
            reason.push_str(" source=tls_certificate");
        }
        reason.push(']');
    } else if let Some(observation) = observation.filter(|observation| {
        observation.failure_code == code
            && observation.http_status.is_some()
            && matches!(
                observation.stage.as_str(),
                "preflight"
                    | "metadata_prefix"
                    | "metadata_discovery"
                    | "additional_geolocation"
                    | "planning_revalidation"
            )
    }) {
        let http_status = observation
            .http_status
            .map_or_else(|| "none".to_owned(), |value| value.to_string());
        let response_body_bytes = observation
            .response_body_bytes
            .map_or_else(|| "none".to_owned(), |value| value.to_string());
        reason.push_str(&format!(
            " [stage={} http_status={} request_count={} response_body_bytes={} range_start={} range_end_exclusive={}]",
            observation.stage,
            http_status,
            observation.request_count,
            response_body_bytes,
            observation.start,
            observation.end_exclusive,
        ));
    }
    if matches!(
        error,
        crate::NisarSubsetPlanningErrorV2::CombinedBudgetExceeded
            | crate::NisarSubsetPlanningErrorV2::BootstrapBudgetExceeded
    ) {
        if let Some(diag) = crate::nisar_planning_v2::take_last_combined_budget_diagnostic() {
            reason.push_str(&format!(
                " [budget_reason={} actual={} limit={}",
                diag.reason, diag.actual, diag.limit
            ));
            if let Some(source_size) = diag.source_size {
                reason.push_str(&format!(" source_size={source_size}"));
            }
            if let (Some(start), Some(end)) = (diag.range_start, diag.range_end_exclusive) {
                reason.push_str(&format!(" range_start={start} range_end_exclusive={end}"));
            }
            reason.push(']');
        }
    }
    // Fallback disclosure for the owner: when remote Range planning genuinely
    // fails, the structured error names the full-scene archive size that was
    // NOT downloaded, so no silent fallback to a complete-archive download
    // can ever be mistaken for a subset download.
    if let Some(full_scene_bytes) = work
        .item
        .asset_access
        .as_ref()
        .and_then(|asset| asset.expected_size_bytes)
    {
        reason.push_str(&format!(
            " [fallback_disclosure full_scene_bytes={} 未下载；如需完整档案下载须用户显式确认]",
            full_scene_bytes
        ));
    }
    failure_result(work, destination, code, &reason, retryable)
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_science_parallel_range_workers_with_segments(
    provider_id: &str,
    per_file_segments: u8,
) -> usize {
    if provider_id == insar_provider::catalog::BHOONIDHI_PROVIDER_ID {
        1
    } else {
        match usize::from(per_file_segments) {
            0..=2 => 4,
            3..=6 => 6,
            other => other.clamp(4, 8),
        }
    }
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_science_parallel_range_workers(provider_id: &str) -> usize {
    let configured = crate::transfer_engine_prefs::active_transfer_engine_prefs().per_file_segments;
    nisar_science_parallel_range_workers_with_segments(provider_id, configured)
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_science_coalesce_max_span_bytes(provider_id: &str) -> u64 {
    if provider_id == insar_provider::catalog::BHOONIDHI_PROVIDER_ID {
        crate::nisar_science_transfer_v2::NISAR_BHOONIDHI_SCIENCE_COALESCE_MAX_SPAN_BYTES_V2
    } else {
        crate::nisar_science_transfer_v2::NISAR_SCIENCE_COALESCE_MAX_SPAN_BYTES_V2
    }
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_v2_science_failure(
    work: &DownloadWork,
    destination: PathBuf,
    error: crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2,
    control: &WorkerControl,
) -> DownloadItemResult {
    nisar_v2_science_failure_with_auth_cause(work, destination, error, control, None)
}

#[cfg(feature = "nisar-subset-production")]
pub(crate) const NISAR_SUBSET_V2_BUDGET_UPGRADE_REFUSED: &str =
    "NISAR_SUBSET_V2_BUDGET_UPGRADE_REFUSED";

/// A refused one-time budget upgrade is a local validation result, never a
/// provider or transport error. The diagnostic names the local stage and the
/// stable local cause, and states the next step instead of inviting a silent
/// identical retry.
#[cfg(feature = "nisar-subset-production")]
fn nisar_v2_budget_migration_failure(
    work: &DownloadWork,
    destination: PathBuf,
    failure: crate::nisar_science_transfer_v2::NisarBudgetMigrationFailureV2,
    control: &WorkerControl,
) -> DownloadItemResult {
    use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as ScienceError;
    let Some(phase) = failure.refusal else {
        // Review 2026-10-17 round 3, P2-2: a full disk or an I/O error of the
        // local Store is transient; it says how to continue.
        if let Some(reason) = crate::nisar_science_transfer_v2::local_storage_failure_reason_zh(
            failure.error,
            "budget_migration_entry",
            "本次没有发起任何网络请求；",
        ) {
            return failure_result(work, destination, failure.error.code(), &reason, true);
        }
        if failure.error == ScienceError::Persistence {
            // A transient local Store or filesystem failure before any network
            // request is not a validation refusal: keep the ordinary code, mark it
            // retryable and keep the original diagnostic as the trailing note.
            return failure_result(
                work,
                destination,
                failure.error.code(),
                &format!(
                    "本地任务存储或恢复工作区暂时无法访问，本次没有发起任何网络请求；\
                     已下载的片段与断点记录保留在恢复工作区，可稍后继续。\
                     原始诊断：{} [stage=budget_migration_entry source=local]",
                    failure.error
                ),
                true,
            );
        }
        return nisar_v2_science_failure(work, destination, failure.error, control);
    };
    if matches!(
        failure.error,
        ScienceError::Paused | ScienceError::Cancelled
    ) {
        return nisar_v2_stopped_result(work, destination, control);
    }
    // Shared recovery may already have committed an interrupted legacy
    // transition before the refusal; say so instead of claiming nothing changed.
    let reconciled = if failure.reconciled {
        "上次中断遗留的传输记录已先按既有规则结算（计数只重新归类，不退还、不清零），\
         断点记录随之更新；"
    } else {
        ""
    };
    // Review 2026-10-17 round 2, P1-2: a Store refusal that waiting does not
    // change is terminal and keeps the Store's own code as the local diagnostic.
    let store_note = if matches!(failure.error, ScienceError::StoreRecordRejected { .. }) {
        "本地任务存储无法读取或确认升级所需的记录，这不是暂时性故障。"
    } else {
        ""
    };
    let reason = format!(
        "本地校验未通过，本次没有发起任何网络请求：旧任务的请求预算无法安全升级。\
         {store_note}本地阶段：{}（{}）；本地诊断：{}。\
         {reconciled}已下载的片段与断点记录保留在恢复工作区，没有被删除。\
         若再次继续仍出现同一提示，说明该状态无法自动恢复：请保留此任务供显式恢复，或重新创建任务重新下载。",
        phase.description_zh(),
        phase.code(),
        failure.error.code(),
    );
    failure_result(
        work,
        destination,
        NISAR_SUBSET_V2_BUDGET_UPGRADE_REFUSED,
        &reason,
        false,
    )
}

#[cfg(feature = "nisar-subset-production")]
fn nisar_v2_science_failure_with_auth_cause(
    work: &DownloadWork,
    destination: PathBuf,
    error: crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2,
    control: &WorkerControl,
    auth_cause: Option<&'static str>,
) -> DownloadItemResult {
    if matches!(
        error,
        crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2::Paused
            | crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2::Cancelled
    ) {
        return nisar_v2_stopped_result(work, destination, control);
    }
    // Review 2026-10-17 round 3, P2-2: a full disk or an I/O error of the local
    // Store is transient with its local diagnostic, not a terminal refusal.
    if let Some(reason) = crate::nisar_science_transfer_v2::local_storage_failure_reason_zh(
        error,
        "science_checkpoint_anchor",
        "任务存储暂时无法记录最新的断点；",
    ) {
        return failure_result(work, destination, error.code(), &reason, true);
    }
    use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as ScienceError;
    let auth = matches!(
        error,
        ScienceError::AuthRefreshFailed | ScienceError::AuthRefreshTransient
    );
    if auth && is_local_refresh_limit(auth_cause) {
        return failure_result(
            work,
            destination,
            error.code(),
            &format!(
                "{LOCAL_REFRESH_LIMIT_SUMMARY_ZH}，{LOCAL_REFRESH_LIMIT_NEXT_ZH} \
                 [stage=science_auth_refresh source=local cause={}]",
                crate::BhoonidhiAuthError::LocalRefreshRateLimited.code()
            ),
            true,
        );
    }
    let retryable = matches!(
        error,
        ScienceError::Transport
            | ScienceError::ScienceTransferIncomplete
            | ScienceError::AuthRefreshTransient
    );
    let reason = if auth {
        match auth_cause {
            Some(cause) => format!("{error} [stage=science_auth_refresh cause={cause}]"),
            None => format!("{error} [stage=science_auth_refresh]"),
        }
    } else {
        error.to_string()
    };
    failure_result(work, destination, error.code(), &reason, retryable)
}

/// Review 2026-10-17 round 2, P2-3: the process-local hourly limit on automatic
/// Bhoonidhi refresh grants (design 2026-10-17 §4) sent no request, is not a
/// login problem and ends by waiting, so it has its own local text
/// (source=local) instead of "authentication refresh failed, check the login".
#[cfg(feature = "nisar-subset-production")]
const LOCAL_REFRESH_LIMIT_SUMMARY_ZH: &str =
    "Bhoonidhi 自动刷新已达本机每小时上限（9 次），本次没有发送认证请求";
#[cfg(feature = "nisar-subset-production")]
const LOCAL_REFRESH_LIMIT_NEXT_ZH: &str =
    "这是本机的自动刷新频率上限，断点保留，请稍后（最长约 1 小时）再继续";

#[cfg(feature = "nisar-subset-production")]
fn is_local_refresh_limit(auth_cause: Option<&'static str>) -> bool {
    auth_cause == Some(crate::BhoonidhiAuthError::LocalRefreshRateLimited.code())
}

/// Design 2026-10-17 §5: the stable code is unchanged; a Chinese summary names
/// the Range and its real cause, the tail keeps the stage, HTTP status or auth
/// cause and the real attempt count, and `attempt_count` is that real count.
/// Transient classes are retryable; a retry stopped for lack of request budget
/// is terminal budget exhaustion that still names the last real cause.
#[cfg(feature = "nisar-subset-production")]
fn nisar_v2_science_execution_failure(
    work: &DownloadWork,
    destination: PathBuf,
    error: crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2,
    control: &WorkerControl,
    auth_cause: Option<&'static str>,
    diagnostic: Option<crate::nisar_science_transfer_v2::NisarScienceFailureDiagnosticV2>,
) -> DownloadItemResult {
    use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as ScienceError;
    let Some(diagnostic) =
        diagnostic.filter(|_| !matches!(error, ScienceError::Paused | ScienceError::Cancelled))
    else {
        return nisar_v2_science_failure_with_auth_cause(
            work,
            destination,
            error,
            control,
            auth_cause,
        );
    };
    let range = format!(
        "第 {}/{} 段",
        diagnostic.range_index + 1,
        diagnostic.range_count
    );
    let attempts = diagnostic.attempts;
    let retries = attempts.saturating_sub(1);
    let auth = diagnostic.auth_refresh_failure
        || matches!(
            error,
            ScienceError::AuthRefreshFailed | ScienceError::AuthRefreshTransient
        );
    let auth_cause = auth_cause.or(diagnostic.transport_cause);
    let local_limit = auth && is_local_refresh_limit(auth_cause);
    let tail = if auth {
        format!(
            "[stage=science_auth_refresh{} cause={} range={}/{} attempts={attempts}{}]",
            if local_limit { " source=local" } else { "" },
            auth_cause.unwrap_or("none"),
            diagnostic.range_index + 1,
            diagnostic.range_count,
            if diagnostic.budget_stopped {
                " budget_stopped=true"
            } else {
                ""
            }
        )
    } else {
        format!(
            "[stage=science_range http_status={} transport_cause={} attempts={attempts}{}{}]",
            diagnostic
                .http_status
                .map_or_else(|| "none".to_owned(), |status| status.to_string()),
            diagnostic.transport_cause.unwrap_or("none"),
            if diagnostic.budget_stopped {
                " budget_stopped=true"
            } else {
                ""
            },
            if diagnostic.transport_cause
                == Some(crate::http_transfer::ExactRangeTransportCause::TlsCertificate.as_str())
            {
                " source=tls_certificate"
            } else {
                ""
            }
        )
    };
    let cause = if local_limit {
        LOCAL_REFRESH_LIMIT_SUMMARY_ZH.to_owned()
    } else if auth {
        "Bhoonidhi 认证刷新失败".to_owned()
    } else if let Some(status) = diagnostic.http_status {
        format!("HTTP {status}")
    } else if diagnostic.transport_cause
        == Some(crate::http_transfer::ExactRangeTransportCause::TlsCertificate.as_str())
    {
        crate::http_transfer::TLS_CERTIFICATE_FAILURE_ZH.to_owned()
    } else if diagnostic.transport_cause == Some("stream_stalled") {
        "下载数据流长时间无响应（连接停滞），已保留断点".to_owned()
    } else if diagnostic.transport_cause.is_some() {
        "连接失败或超时".to_owned()
    } else if error == ScienceError::ScienceTransferIncomplete {
        "正文中断或长度不足".to_owned()
    } else {
        error.to_string()
    };
    let (code, summary, retryable) = if diagnostic.budget_stopped {
        (
            ScienceError::CombinedBudgetExceeded.code(),
            format!(
                "{range} {cause}，自动重试所需的请求预算已用尽，未再发送请求；已下载的分段与断点保留"
            ),
            false,
        )
    } else if local_limit {
        (
            error.code(),
            format!("{range} {cause}，{LOCAL_REFRESH_LIMIT_NEXT_ZH}"),
            true,
        )
    } else if diagnostic.transient {
        let next = if auth {
            "可稍后重试；若仍失败请检测登录后重试"
        } else {
            "可稍后重试"
        };
        (
            error.code(),
            format!("{range} {cause}，已自动重试 {retries} 次仍失败，断点保留，{next}"),
            true,
        )
    } else {
        let next = if auth {
            "请检测登录后重试"
        } else {
            "该错误不会自动重试"
        };
        (
            error.code(),
            format!("{range} {cause}，{next}，断点保留（{error}）"),
            false,
        )
    };
    let mut result = failure_result(
        work,
        destination,
        code,
        &format!("{summary} {tail}"),
        retryable,
    );
    result.attempt_count = u64::from(attempts);
    result
}

/// Downloader enhancement D1b (review of D1/D2, P2-3): a NISAR V2 writer has
/// waited longer than its threshold. One local diagnostic line names the
/// reason and the holder's process id when it could be read. Only a holder
/// outside this program's normal queue, another program holding the artifact
/// lock or an earlier build holding the output directory, also records a
/// warning task event (D1c, L4 2026-10-18: one write took 306 s in the debug
/// build, so the next item always waited more than 5 minutes for the output
/// slot, which is ordinary queueing and no warning). A failure to record the
/// event leaves the writer waiting.
#[cfg(feature = "nisar-subset-production")]
fn report_nisar_writer_long_wait(
    authority: &NisarExecutionPlanFreezeAuthority,
    work: &DownloadWork,
    control: &WorkerControl,
    reason: crate::nisar_writer_admission_v2::NisarWriterWaitReasonV2,
    holder_pid: Option<u32>,
    waited: Duration,
    wait_started_at: String,
) {
    use crate::nisar_writer_admission_v2::NisarWriterWaitReasonV2 as Reason;
    use insar_store::StoreNisarOutputWaitReasonV2 as StoreReason;
    eprintln!(
        "NISAR_SUBSET_V2_WRITER_LONG_WAIT task_id={} item_id={} reason={} holder_pid={} waited_s={}",
        work.task.task_id,
        work.item.item_id,
        reason.code(),
        holder_pid.map_or_else(|| "unknown".to_owned(), |pid| pid.to_string()),
        waited.as_secs()
    );
    let reason = match reason {
        // This program's own queue: the item card already shows 等待写出.
        Reason::SameArtifactInProcess | Reason::OutputSlot => return,
        Reason::SameArtifactOtherProcess => StoreReason::SameArtifactOtherProcess,
        Reason::EarlierBuild => StoreReason::EarlierBuild,
    };
    let request = insar_store::StoreNisarOutputWaitEventV2Request {
        task_id: work.task.task_id.clone(),
        item_id: work.item.item_id.clone(),
        reason,
        holder_pid,
        waited_seconds: waited.as_secs(),
        wait_started_at,
        occurred_at: timestamp_now(),
    };
    if let Err(error) = authority.record_output_wait_v2(request, control) {
        eprintln!(
            "NISAR_SUBSET_V2_WRITER_LONG_WAIT_EVENT_FAILED task_id={} item_id={} error={error}",
            work.task.task_id, work.item.item_id
        );
    }
}

#[cfg(feature = "nisar-subset-production")]
/// Issue #8 slice 6: a writer failure is a local result. Each code gets its
/// Chinese cause, the note that downloaded data and the checkpoint are kept
/// and what a retry does; resource failures (free space, a local write or the
/// final promotion) are retryable and a retry only regenerates the output.
fn nisar_v2_writer_failure(
    work: &DownloadWork,
    destination: PathBuf,
    error: crate::NisarSubsetWriteError,
    plan: Option<&crate::nisar_planning_v2::NisarSubsetPhysicalExecutionPlanV2>,
    control: &WorkerControl,
) -> DownloadItemResult {
    if error == crate::NisarSubsetWriteError::Cancelled {
        return nisar_v2_stopped_result(work, destination, control);
    }
    let failure = crate::nisar_output_diagnostics_v2::nisar_v2_writer_failure_zh(error, plan);
    failure_result(
        work,
        destination,
        failure.code,
        &failure.reason_zh,
        failure.retryable,
    )
}

fn failure_result(
    work: &DownloadWork,
    destination: PathBuf,
    code: &str,
    reason_zh: &str,
    retryable: bool,
) -> DownloadItemResult {
    DownloadItemResult {
        task_id: work.task.task_id.clone(),
        item_id: work.item.item_id.clone(),
        outcome: DownloadOutcome::Failed,
        destination,
        bytes_written: 0,
        attempt_count: 0,
        failure: Some(DownloadFailure {
            code: code.to_string(),
            reason_zh: reason_zh.to_string(),
            retryable,
        }),
        finished_at: timestamp_now(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    };
    use std::thread;
    use std::time::{Duration, Instant};

    use insar_core::{
        stable_asset_key, AssetAccessDescriptor, AssetAccessScheme, AssetExecutionAuthority,
        AssetExecutionPolicy, AssetRole, DownloadFailure, DownloadOutcome, FrozenTaskSnapshot,
        ProviderNetworkPolicy, ProxyPolicy, SnapshotItem, StableAssetReference,
    };
    use insar_provider::usgs_m2m::UsgsM2mSession;
    use serde_json::{json, Value};

    use super::{
        classify_asf_dataset_access_restriction, nisar_v2_planning_failure,
        nisar_v2_writer_failure, seasat_resolution_plan, sentinel_resolution_plan,
        DownloadProviderKind, ProductionDownloadWorker, SeasatResolutionPlan,
        SentinelResolutionPlan,
    };
    use crate::asset_resolver::ResolvedHostPolicy;
    use crate::{
        part_path, AssetResolver, AssetResolverRegistry, AuthRefreshPolicyId,
        CdseNetworkFoundation, CredentialMaterial, CredentialProvider, CredentialProviderError,
        DownloadWork, DownloadWorker, HttpTransfer, ResolveContext, ResolveError, ResolvedAsset,
        ResolvedMethod, ResolvedTransferResult, ResolvedTransferSession, ResolverExecutionRuntime,
        ShadowAccessIntent, ShadowResolveContext, SystemClock, TransferAdmissionController,
        TransferAuth, TransferBackend, TransferBackendKind, TransferOptions, TransferRequest,
        TransferResult, TransferUpdate, WorkerControl, ASF_BURST_ASSET_EXECUTION_POLICY_ID,
        ASF_BURST_COLLECTION_PROFILE_ID, EARTHDATA_BURST_CREDENTIAL_PROFILE,
    };

    const BURST_SOURCE_ITEM_ID: &str =
        "ASF::SLC-BURST::S1_000001_IW2_20260820T000000_VV_A1B2-BURST";
    const BURST_PROVIDER_PRODUCT_ID: &str = "G12345-ASF";
    pub(super) const BURST_NATIVE_PRODUCT_ID: &str = "S1_000001_IW2_20260820T000000_VV_A1B2-BURST";
    pub(super) const BURST_TIFF_NAME: &str = "measurement.tiff";
    const BURST_XML_NAME: &str = "metadata.xml";

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_v2_resolver_failure_preserves_bhoonidhi_context() {
        let error = crate::ResolverExecutionError::BhoonidhiLogin(
            crate::ResolveError::auth_failed().with_diagnostic("BHOONIDHI_AUTH_TRANSPORT_FAILED"),
        );
        let (code, reason_zh, retryable) = super::nisar_v2_resolver_failure(&error);

        assert_eq!(code, "DL004");
        assert_eq!(reason_zh, "BHOONIDHI_AUTH_TRANSPORT_FAILED");
        assert!(!retryable);
        assert!(!super::nisar_v2_resolver_error_is_lifecycle_stop(&error));
        assert!(super::nisar_v2_resolver_error_is_lifecycle_stop(
            &crate::ResolverExecutionError::Cancelled
        ));
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn bhoonidhi_auth_refresh_maps_only_typed_cancellation_to_lifecycle_stop() {
        use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as ScienceError;

        for pause in [true, false] {
            let control = WorkerControl::default();
            if pause {
                control.set_paused_for_test(true);
            } else {
                control.cancel_for_test();
            }
            let provider_error = crate::ResolverExecutionError::BhoonidhiLogin(
                crate::ResolveError::auth_failed()
                    .with_diagnostic(crate::BhoonidhiAuthError::Timeout.code()),
            );
            let (mapped, cause) =
                super::nisar_v2_science_auth_refresh_failure(&provider_error, &control);
            // Design 2026-10-17 §4: a refresh timeout is transient (retryable),
            // no longer the terminal AuthRefreshFailed; the typed cause is kept.
            assert_eq!(mapped, ScienceError::AuthRefreshTransient);
            assert_eq!(cause, Some(crate::BhoonidhiAuthError::Timeout.code()));
            let rejected = crate::ResolverExecutionError::BhoonidhiLogin(
                crate::ResolveError::auth_failed()
                    .with_diagnostic(crate::BhoonidhiAuthError::Rejected.code()),
            );
            assert_eq!(
                super::nisar_v2_science_auth_refresh_failure(&rejected, &control).0,
                ScienceError::AuthRefreshFailed
            );

            let (mapped, cause) = super::nisar_v2_science_auth_refresh_failure(
                &crate::ResolverExecutionError::Cancelled,
                &control,
            );
            assert_eq!(
                mapped,
                if pause {
                    ScienceError::Paused
                } else {
                    ScienceError::Cancelled
                }
            );
            assert_eq!(cause, None);
        }
    }

    /// Design 2026-10-17 §5: Chinese summary plus the real tail; the stable code
    /// is unchanged, retryable follows the class and attempt_count is real.
    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_v2_science_execution_failure_reports_range_cause_and_real_attempts() {
        use crate::nisar_science_transfer_v2::{
            NisarScienceFailureDiagnosticV2 as Diagnostic,
            NisarSubsetScienceTransferErrorV2 as Error,
        };
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let exhausted = Diagnostic {
            range_index: 36,
            range_count: 467,
            attempts: 3,
            automatic_retries: 2,
            http_status: Some(503),
            transport_cause: Some("retryable_http_status"),
            transient: true,
            auth_refresh_failure: false,
            budget_stopped: false,
        };
        let result = super::nisar_v2_science_execution_failure(
            &work,
            PathBuf::from("output"),
            Error::Transport,
            &WorkerControl::default(),
            None,
            Some(exhausted.clone()),
        );
        assert_eq!(result.attempt_count, 3);
        let failure = result.failure.unwrap();
        assert_eq!(failure.code, Error::Transport.code());
        assert!(failure.retryable);
        assert_eq!(
            failure.reason_zh,
            "第 37/467 段 HTTP 503，已自动重试 2 次仍失败，断点保留，可稍后重试 \
             [stage=science_range http_status=503 transport_cause=retryable_http_status attempts=3]"
        );

        // L5 recheck 2026-10-19: a certificate verification failure names it.
        let tls = super::nisar_v2_science_execution_failure(
            &work,
            PathBuf::from("output"),
            Error::Transport,
            &WorkerControl::default(),
            None,
            Some(Diagnostic {
                http_status: None,
                transport_cause: Some("tls_certificate"),
                ..exhausted.clone()
            }),
        );
        assert_eq!(
            tls.failure.unwrap().reason_zh,
            "第 37/467 段 无法验证服务器证书（本机证书库无法读取或网络被拦截），已自动重试 2 次仍失败，断点保留，可稍后重试 \
             [stage=science_range http_status=none transport_cause=tls_certificate attempts=3 source=tls_certificate]"
        );

        let stopped = super::nisar_v2_science_execution_failure(
            &work,
            PathBuf::from("output"),
            Error::CombinedBudgetExceeded,
            &WorkerControl::default(),
            None,
            Some(Diagnostic {
                attempts: 1,
                budget_stopped: true,
                ..exhausted.clone()
            }),
        );
        let failure = stopped.failure.unwrap();
        assert_eq!(failure.code, Error::CombinedBudgetExceeded.code());
        assert!(!failure.retryable);
        for expected in [
            "HTTP 503",
            "未再发送请求",
            "budget_stopped=true",
            "attempts=1",
        ] {
            assert!(
                failure.reason_zh.contains(expected),
                "{}",
                failure.reason_zh
            );
        }
        // A refresh cause left by an earlier attempt never relabels a later
        // HTTP failure as an authentication failure.
        let stale_cause = super::nisar_v2_science_execution_failure(
            &work,
            PathBuf::from("output"),
            Error::CombinedBudgetExceeded,
            &WorkerControl::default(),
            Some(crate::BhoonidhiAuthError::Timeout.code()),
            Some(Diagnostic {
                attempts: 1,
                budget_stopped: true,
                ..exhausted.clone()
            }),
        );
        let reason = stale_cause.failure.unwrap().reason_zh;
        assert!(
            reason.contains("HTTP 503") && reason.contains("stage=science_range"),
            "{reason}"
        );

        let auth = super::nisar_v2_science_execution_failure(
            &work,
            PathBuf::from("output"),
            Error::AuthRefreshTransient,
            &WorkerControl::default(),
            Some(crate::BhoonidhiAuthError::Timeout.code()),
            Some(Diagnostic {
                http_status: None,
                transport_cause: None,
                auth_refresh_failure: true,
                ..exhausted.clone()
            }),
        );
        let failure = auth.failure.unwrap();
        assert_eq!(failure.code, "NISAR_SUBSET_V2_AUTH_REFRESH_FAILED");
        assert!(failure.retryable);
        for expected in [
            "已自动重试 2 次仍失败",
            "检测登录",
            "[stage=science_auth_refresh cause=BHOONIDHI_AUTH_TIMEOUT range=37/467 attempts=3]",
        ] {
            assert!(
                failure.reason_zh.contains(expected),
                "{}",
                failure.reason_zh
            );
        }

        let terminal = super::nisar_v2_science_execution_failure(
            &work,
            PathBuf::from("output"),
            Error::RangeUnsupported,
            &WorkerControl::default(),
            None,
            Some(Diagnostic {
                attempts: 1,
                automatic_retries: 0,
                http_status: Some(200),
                transport_cause: None,
                transient: false,
                ..exhausted.clone()
            }),
        );
        let failure = terminal.failure.unwrap();
        assert_eq!(failure.code, Error::RangeUnsupported.code());
        assert!(!failure.retryable);
        assert!(
            failure.reason_zh.contains("HTTP 200"),
            "{}",
            failure.reason_zh
        );
        assert!(
            failure.reason_zh.contains("不会自动重试"),
            "{}",
            failure.reason_zh
        );

        let control = WorkerControl::default();
        control.set_paused_for_test(true);
        let paused = super::nisar_v2_science_execution_failure(
            &work,
            PathBuf::from("output"),
            Error::Paused,
            &control,
            None,
            Some(exhausted),
        );
        assert_eq!(paused.outcome, DownloadOutcome::Interrupted);
        assert!(paused.failure.is_none());
    }

    /// Review 2026-10-17 round 2, P1-2: a Store refusal that waiting does not
    /// change (here an unsupported proof version) is the terminal local refusal
    /// with the Store's own code; only a transient Persistence failure keeps the
    /// ordinary retryable "temporarily unavailable" failure.
    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_v2_budget_migration_store_refusal_is_terminal_and_keeps_the_store_code() {
        use crate::nisar_science_transfer_v2::{
            NisarBudgetMigrationFailureV2 as Failure, NisarBudgetMigrationPhaseV2 as Phase,
            NisarSubsetScienceTransferErrorV2 as Error,
        };
        const VERSION: &str = "V3_STORE_NISAR_BUDGET_UPGRADE_PROOF_VERSION_UNSUPPORTED";
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let control = WorkerControl::default();
        let refused = super::nisar_v2_budget_migration_failure(
            &work,
            PathBuf::from("output"),
            Failure {
                error: Error::StoreRecordRejected {
                    store_code: VERSION,
                },
                refusal: Some(Phase::ProofReconciliation),
                reconciled: false,
            },
            &control,
        )
        .failure
        .unwrap();
        assert_eq!(refused.code, super::NISAR_SUBSET_V2_BUDGET_UPGRADE_REFUSED);
        assert!(!refused.retryable);
        for expected in [
            "本地校验未通过",
            "没有发起任何网络请求",
            "不是暂时性故障",
            "proof_reconciliation",
            VERSION,
        ] {
            assert!(
                refused.reason_zh.contains(expected),
                "{}",
                refused.reason_zh
            );
        }
        assert!(!refused.reason_zh.contains("暂时无法访问"));

        let transient = super::nisar_v2_budget_migration_failure(
            &work,
            PathBuf::from("output"),
            Failure {
                error: Error::Persistence,
                refusal: None,
                reconciled: false,
            },
            &control,
        )
        .failure
        .unwrap();
        assert_eq!(transient.code, Error::Persistence.code());
        assert!(transient.retryable);
        assert!(transient.reason_zh.contains("暂时无法访问"));
    }

    /// Review 2026-10-17 round 3, P2-2: a full disk or an I/O error of the
    /// local Store is transient with a local disk diagnostic, both at the
    /// migration entry (where no request was sent) and in the science path,
    /// never the terminal refusal.
    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_v2_local_storage_failure_is_transient_with_a_local_disk_diagnostic() {
        use crate::nisar_science_transfer_v2::{
            NisarBudgetMigrationFailureV2 as Failure, NisarSubsetScienceTransferErrorV2 as Error,
        };
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let control = WorkerControl::default();
        let error = Error::LocalStorageFailure {
            store_code: "V3_STORE_DATABASE_ERROR",
            cause: "disk_full",
        };
        let entry = super::nisar_v2_budget_migration_failure(
            &work,
            PathBuf::from("output"),
            Failure {
                error,
                refusal: None,
                reconciled: false,
            },
            &control,
        )
        .failure
        .unwrap();
        let science =
            super::nisar_v2_science_failure(&work, PathBuf::from("output"), error, &control)
                .failure
                .unwrap();
        for (failure, stage) in [
            (&entry, "stage=budget_migration_entry"),
            (&science, "stage=science_checkpoint_anchor"),
        ] {
            assert_eq!(failure.code, Error::Persistence.code());
            assert!(failure.retryable, "{}", failure.reason_zh);
            for expected in [
                "本地磁盘空间不足或文件读写失败",
                "释放磁盘空间或检查磁盘后可继续",
                stage,
                "source=local",
                "store_error=V3_STORE_DATABASE_ERROR",
                "cause=disk_full",
            ] {
                assert!(
                    failure.reason_zh.contains(expected),
                    "{}",
                    failure.reason_zh
                );
            }
        }
        assert!(entry.reason_zh.contains("没有发起任何网络请求"));
    }

    /// Review 2026-10-17 round 2, P2-3: the process-local hourly limit on
    /// automatic refresh grants sent no request and is not a login problem.
    /// Its own local text (source=local) replaces "authentication refresh
    /// failed, check the login", with and without a Range diagnostic.
    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_v2_local_refresh_limit_is_reported_as_local_without_login_guidance() {
        use crate::nisar_science_transfer_v2::{
            NisarScienceFailureDiagnosticV2 as Diagnostic,
            NisarSubsetScienceTransferErrorV2 as Error,
        };
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let limit = Some(crate::BhoonidhiAuthError::LocalRefreshRateLimited.code());
        let with_diagnostic = super::nisar_v2_science_execution_failure(
            &work,
            PathBuf::from("output"),
            Error::AuthRefreshFailed,
            &WorkerControl::default(),
            limit,
            Some(Diagnostic {
                range_index: 36,
                range_count: 467,
                attempts: 1,
                automatic_retries: 0,
                http_status: None,
                transport_cause: None,
                transient: false,
                auth_refresh_failure: true,
                budget_stopped: false,
            }),
        );
        let without_diagnostic = super::nisar_v2_science_failure_with_auth_cause(
            &work,
            PathBuf::from("output"),
            Error::AuthRefreshFailed,
            &WorkerControl::default(),
            limit,
        );
        for result in [with_diagnostic, without_diagnostic] {
            let failure = result.failure.unwrap();
            assert_eq!(failure.code, Error::AuthRefreshFailed.code());
            assert!(failure.retryable, "{}", failure.reason_zh);
            for expected in [
                "本机每小时上限",
                "没有发送认证请求",
                "source=local",
                "cause=BHOONIDHI_REFRESH_LOCAL_RATE_LIMITED",
            ] {
                assert!(
                    failure.reason_zh.contains(expected),
                    "{}",
                    failure.reason_zh
                );
            }
            assert!(
                !failure.reason_zh.contains("检测登录")
                    && !failure.reason_zh.contains("认证刷新失败"),
                "{}",
                failure.reason_zh
            );
        }
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn bhoonidhi_science_auth_failure_reports_refresh_stage() {
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let result = super::nisar_v2_science_failure(
            &work,
            PathBuf::from("output"),
            crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2::AuthRefreshFailed,
            &WorkerControl::default(),
        );
        let failure = result.failure.unwrap();
        assert_eq!(failure.code, "NISAR_SUBSET_V2_AUTH_REFRESH_FAILED");
        assert!(!failure.retryable);
        assert!(failure.reason_zh.contains("stage=science_auth_refresh"));
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn bhoonidhi_science_failure_retains_post_refresh_probe_stage() {
        use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as Error;
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let resolver_error = crate::ResolverExecutionError::BhoonidhiLogin(
            crate::ResolveError::auth_failed()
                .with_diagnostic("BHOONIDHI_DOWNLOAD_PROBE_STATUS_401 stage=post_refresh_probe"),
        );
        let result = super::nisar_v2_science_failure_with_auth_cause(
            &work,
            PathBuf::from("output"),
            Error::AuthRefreshFailed,
            &WorkerControl::default(),
            resolver_error.bhoonidhi_auth_diagnostic(),
        );
        let failure = result.failure.unwrap();
        assert!(failure.reason_zh.contains("stage=post_refresh_probe"));
        assert!(failure
            .reason_zh
            .contains("BHOONIDHI_DOWNLOAD_PROBE_STATUS_401"));
        assert!(!failure.retryable);
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn bhoonidhi_science_auth_failure_preserves_only_typed_cause_during_control_race() {
        use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as Error;
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let cause = Some(crate::BhoonidhiAuthError::Timeout.code());
        let result = super::nisar_v2_science_failure_with_auth_cause(
            &work,
            PathBuf::from("output"),
            Error::AuthRefreshFailed,
            &WorkerControl::default(),
            cause,
        );
        let failure = result.failure.unwrap();
        assert_eq!(failure.code, Error::AuthRefreshFailed.code());
        assert_eq!(
            failure.reason_zh,
            format!(
                "{} [stage=science_auth_refresh cause=BHOONIDHI_AUTH_TIMEOUT]",
                Error::AuthRefreshFailed
            )
        );
        assert!(!failure.retryable);
        for error in [
            Error::Transport,
            Error::StrongValidatorChanged,
            Error::AuthorityMismatch,
            Error::CombinedBudgetExceeded,
        ] {
            let actual = super::nisar_v2_science_failure_with_auth_cause(
                &work,
                PathBuf::from("output"),
                error,
                &WorkerControl::default(),
                cause,
            );
            let failure = actual.failure.unwrap();
            assert_eq!(failure.code, error.code());
            assert_eq!(failure.reason_zh, error.to_string());
            assert_eq!(failure.retryable, error == Error::Transport);
        }
        for pause in [true, false] {
            let control = WorkerControl::default();
            if pause {
                control.set_paused_for_test(true);
            } else {
                control.cancel_for_test();
            }
            let actual = super::nisar_v2_science_failure_with_auth_cause(
                &work,
                PathBuf::from("output"),
                Error::AuthRefreshFailed,
                &control,
                cause,
            );
            assert_eq!(actual.outcome, DownloadOutcome::Failed);
            let failure = actual
                .failure
                .expect("real auth failure must remain visible");
            assert_eq!(failure.code, Error::AuthRefreshFailed.code());
            assert!(failure.reason_zh.contains("BHOONIDHI_AUTH_TIMEOUT"));
        }
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_subset_transfer_progress_reporter_publishes_monotonic_real_bytes() {
        let mut updates = Vec::new();
        let mut sink = |update| updates.push(update);
        {
            let mut reporter = super::NisarSubsetTransferProgressReporter::new(
                "task-progress",
                "item-progress",
                &mut sink,
            );
            reporter.observe(super::NISAR_SUBSET_PROGRESS_EMIT_BYTES - 1);
            reporter.observe(1);
            reporter.observe(7);
            reporter.flush();
            assert_eq!(
                reporter.observed_bytes(),
                super::NISAR_SUBSET_PROGRESS_EMIT_BYTES + 7
            );
        }
        assert_eq!(updates.len(), 2);
        assert_eq!(
            updates[0].bytes_completed,
            super::NISAR_SUBSET_PROGRESS_EMIT_BYTES
        );
        assert_eq!(
            updates[1].bytes_completed,
            super::NISAR_SUBSET_PROGRESS_EMIT_BYTES + 7
        );
        assert!(updates.iter().all(|update| update.bytes_completed > 0));
        assert!(updates
            .windows(2)
            .all(|pair| pair[0].bytes_completed < pair[1].bytes_completed));
    }

    /// L4 finding (2026-10-17): the card kept showing a Range transfer while
    /// the HDF5 output was written. At the end of the science transfer the
    /// reporter publishes one zero-rate row of this run's bytes, also when no
    /// byte moved in this run. Review 2026-10-17 round 2, P2-2: that row has no
    /// total, so it never becomes a persisted total; it is published once.
    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_subset_transfer_progress_reporter_emits_at_256k_and_500ms_heartbeat_with_ewma_speed() {
        let updates = std::cell::RefCell::new(Vec::new());
        let mut sink = |update| updates.borrow_mut().push(update);
        {
            let mut reporter = super::NisarSubsetTransferProgressReporter::new(
                "task-ewma",
                "item-ewma",
                &mut sink,
            );
            assert_eq!(super::NISAR_SUBSET_PROGRESS_EMIT_BYTES, 256 * 1024);
            // Sub-256 KiB chunk stays buffered until the 500ms heartbeat expires.
            reporter.observe(64 * 1024);
            assert_eq!(updates.borrow().len(), 0);
            reporter.last_published_at =
                std::time::Instant::now() - std::time::Duration::from_millis(550);
            reporter.observe(1);
            assert_eq!(updates.borrow().len(), 1);
            assert_eq!(updates.borrow()[0].bytes_completed, 64 * 1024 + 1);
            assert!(updates.borrow()[0].bytes_per_second > 0.0);

            // Reaching 256 KiB immediately emits and smooths the speed with EWMA.
            reporter.observe(256 * 1024);
            assert_eq!(updates.borrow().len(), 2);
            assert!(updates.borrow()[1].bytes_per_second > 0.0);

            // Stall resets smoothed speed to 0.0 cleanly.
            reporter.observe_science(
                crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::Stalled,
            );
            assert_eq!(updates.borrow().len(), 3);
            assert_eq!(updates.borrow()[2].bytes_per_second, 0.0);

            // Fast sub-50ms 256 KiB emit must not cap speed to ~5 MiB/s or reset rate window prematurely.
            let before_fast = std::time::Instant::now() - std::time::Duration::from_millis(5);
            reporter.last_rate_sample_at = before_fast;
            reporter.last_rate_sample_bytes = reporter.observed_bytes;
            reporter.smoothed_bps = None;
            reporter.observe(256 * 1024);
            assert_eq!(updates.borrow().len(), 4);
            assert!(
                updates.borrow()[3].bytes_per_second > 20.0 * 1024.0 * 1024.0,
                "expected high-speed sub-50ms emission to exceed 20 MiB/s, got {}",
                updates.borrow()[3].bytes_per_second
            );
            // Rate window must remain open until >= 250ms has elapsed.
            assert_eq!(reporter.last_rate_sample_at, before_fast);
            assert!(reporter.smoothed_bps.is_none());
        }
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_subset_transfer_progress_reporter_marks_the_writer_boundary() {
        for observed in [0, 7] {
            let mut updates = Vec::new();
            let mut sink = |update| updates.push(update);
            {
                let mut reporter = super::NisarSubsetTransferProgressReporter::new(
                    "task-progress",
                    "item-progress",
                    &mut sink,
                );
                reporter.observe_science(
                    crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::Bytes(
                        observed,
                    ),
                );
                reporter.observe_science(
                    crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::TransferComplete,
                );
                reporter.mark_transfer_complete();
            }
            let markers = updates
                .iter()
                .filter(|update| update.bytes_per_second == 0.0)
                .count();
            assert_eq!(markers, 1, "published once");
            let last = updates.last().unwrap();
            assert_eq!(last.bytes_completed, observed);
            assert_eq!(last.total_bytes, None);
            assert_eq!(last.bytes_per_second, 0.0);
            assert_eq!(last.status, insar_core::DownloadItemStatus::Active);
        }
    }

    pub(super) fn burst_worker_item(role: AssetRole) -> SnapshotItem {
        let (role_name, file_name, media_type, size_bytes) = match role {
            AssetRole::Primary => ("primary", BURST_TIFF_NAME, "image/tiff", Some(1_024_u64)),
            AssetRole::Metadata => ("metadata", BURST_XML_NAME, "application/xml", None),
            _ => unreachable!(),
        };
        let stable_key = stable_asset_key(
            BURST_SOURCE_ITEM_ID,
            &format!("{BURST_NATIVE_PRODUCT_ID}:{file_name}"),
        )
        .unwrap();
        let stable_asset_keys = [BURST_TIFF_NAME, BURST_XML_NAME]
            .map(|name| {
                stable_asset_key(
                    BURST_SOURCE_ITEM_ID,
                    &format!("{BURST_NATIVE_PRODUCT_ID}:{name}"),
                )
                .unwrap()
            })
            .to_vec();
        let href =
            format!("https://sentinel1-burst.asf.alaska.edu/{BURST_NATIVE_PRODUCT_ID}/{file_name}");
        let mut metadata = json!({
            "provider": "asf.catalog",
            "dataset": "SLC-BURST",
            "product_family": "BURST",
            "processing_level": "L1",
            "identity_rule_id": ASF_BURST_COLLECTION_PROFILE_ID,
            "product_key": BURST_SOURCE_ITEM_ID,
            "provider_product_key": BURST_SOURCE_ITEM_ID,
            "provider_product_id": BURST_PROVIDER_PRODUCT_ID,
            "product_id": BURST_NATIVE_PRODUCT_ID,
            "scene_id": BURST_NATIVE_PRODUCT_ID,
            "source_item_id": BURST_SOURCE_ITEM_ID,
            "stable_asset_key": stable_key,
            "stable_asset_keys": stable_asset_keys,
            "platform": "SENTINEL-1A",
            "instrument": "C-SAR",
            "beam_mode": "IW",
            "beam_swath": "IW2",
            "polarization": "VV",
            "flight_direction": "ASCENDING",
            "look_direction": "RIGHT",
            "relative_orbit": 141,
            "absolute_orbit": 57142,
            "path": 141,
            "burst": {
                "burst_id": null,
                "full_burst_id": "141_301495_IW2",
                "relative_burst_id": 301495,
                "absolute_burst_id": 5714273,
                "subswath": "IW2",
                "burst_index": 0
            },
            "native_metadata": {
                "cmr_granule_concept_id": BURST_PROVIDER_PRODUCT_ID,
                "cmr_native_id": BURST_NATIVE_PRODUCT_ID,
                "raw_authority": {},
                "collection": {
                    "concept_id": "C2709161906-ASF",
                    "short_name": "SENTINEL-1_BURSTS",
                    "version": "1",
                    "provider_id": "ASF"
                },
                "burst": {
                    "full_id": "141_301495_IW2",
                    "relative_id": 301495,
                    "absolute_id": 5714273,
                    "index": 0,
                    "subswath": "IW2",
                    "byte_length": 1024
                },
                "scope": {
                    "beam_mode": "IW",
                    "processing_level": "L1",
                    "processing_type": "BURST",
                    "path": 141,
                    "flight_direction": "ASCENDING",
                    "platform": "SENTINEL-1A",
                    "instrument": "C-SAR",
                    "look_direction": "RIGHT"
                },
                "browse": null,
                "preview_available": false
            },
            "asset_role": role_name,
            "official_href": href,
            "asset_basename": file_name,
            "media_type": media_type,
            "size_bytes": size_bytes,
            "burst_asset_policy": "all"
        })
        .as_object()
        .unwrap()
        .clone();
        let mut payload = json!({
            "burst_asset": true,
            "download_url": href,
            "file_name": file_name,
            "media_type": media_type,
            "source_item_id": BURST_SOURCE_ITEM_ID,
            "asset_role": role_name,
            "burst_asset_policy": "all"
        })
        .as_object()
        .unwrap()
        .clone();
        if let Some(size_bytes) = size_bytes {
            payload.insert("file_size_remote".to_owned(), Value::from(size_bytes));
        }
        SnapshotItem {
            item_id: stable_key,
            provider_id: "asf.catalog".to_owned(),
            display_name: file_name.to_owned(),
            acquisition_datetime: Some("2026-08-20T00:00:00Z".to_owned()),
            footprint_geojson: None,
            metadata: std::mem::take(&mut metadata),
            payload,
            asset_access: None,
            execution_policy: Some(AssetExecutionPolicy {
                authority: AssetExecutionAuthority::ResolverAuthoritative,
                policy_id: ASF_BURST_ASSET_EXECUTION_POLICY_ID.to_owned(),
                collection_profile_id: Some(ASF_BURST_COLLECTION_PROFILE_ID.to_owned()),
            }),
        }
    }

    fn burst_worker_task(
        items: &[SnapshotItem],
        output_root: &std::path::Path,
    ) -> FrozenTaskSnapshot {
        serde_json::from_value(json!({
            "schema_version": 1,
            "task_id": "burst-step-7-worker",
            "batch_id": "immutable-source-batch",
            "provider_id": "asf.catalog",
            "created_at": "2026-08-26T00:00:00Z",
            "aoi_name": "fixture",
            "aoi_geojson": null,
            "query": {"dataset": "SLC-BURST"},
            "candidates": items,
            "initial_selected_item_ids": items.iter().map(|item| item.item_id.clone()).collect::<Vec<_>>(),
            "output_root": output_root,
            "layout": "direct"
        }))
        .unwrap()
    }

    #[test]
    fn nisar_v2_route_preserves_physical_and_writer_recovery_error_codes() {
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        for (error, expected) in [
            (
                crate::NisarSubsetPlanningErrorV2::PhysicalMappingUnavailable,
                "NISAR_SUBSET_V2_PHYSICAL_MAPPING_UNAVAILABLE",
            ),
            (
                crate::NisarSubsetPlanningErrorV2::PhysicalPlanInvalid,
                "NISAR_SUBSET_V2_PHYSICAL_PLAN_INVALID",
            ),
        ] {
            let result = nisar_v2_planning_failure(
                &work,
                PathBuf::from("output"),
                error,
                None,
                &WorkerControl::default(),
            );
            assert_eq!(result.failure.unwrap().code, expected);
        }
        let result = nisar_v2_writer_failure(
            &work,
            PathBuf::from("output"),
            crate::NisarSubsetWriteError::RecoveryInvalid,
            None,
            &WorkerControl::default(),
        );
        assert_eq!(
            result.failure.unwrap().code,
            "NISAR_SUBSET_V2_WRITER_RECOVERY_INVALID"
        );
        let paused = WorkerControl::default();
        paused.set_paused_for_test(true);
        let result = nisar_v2_writer_failure(
            &work,
            PathBuf::from("output"),
            crate::NisarSubsetWriteError::RecoveryInvalid,
            None,
            &paused,
        );
        assert_eq!(result.outcome, DownloadOutcome::Failed);
        assert_eq!(
            result.failure.unwrap().code,
            "NISAR_SUBSET_V2_WRITER_RECOVERY_INVALID"
        );
    }

    /// Issue #8 slice 6: an output refused before the freeze is a local result
    /// in Chinese with its sizes; missing space is retryable, the bound is not.
    #[test]
    fn nisar_v2_output_admission_refusals_are_local_chinese_with_sizes() {
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        for (error, code, retryable, sizes) in [
            (
                crate::NisarSubsetPlanningErrorV2::OutputLimitExceeded {
                    required: 18 * 1024 * 1024 * 1024,
                    limit: crate::nisar_subset_stream_v2::V2_OUTPUT_LOGICAL_LIMIT_BYTES,
                },
                "NISAR_SUBSET_V2_WRITER_CAPTURE_LIMIT",
                false,
                "required=19327352832 limit=17179869184]",
            ),
            (
                crate::NisarSubsetPlanningErrorV2::OutputDiskSpaceInsufficient {
                    required: 9_000_000,
                    available: 4_096,
                },
                "NISAR_SUBSET_V2_WRITER_DISK_SPACE_INSUFFICIENT",
                true,
                "required=9000000 limit=4096]",
            ),
        ] {
            let result = nisar_v2_planning_failure(
                &work,
                PathBuf::from("output"),
                error,
                None,
                &WorkerControl::default(),
            );
            assert_eq!(result.outcome, DownloadOutcome::Failed);
            let failure = result.failure.unwrap();
            assert_eq!(failure.code, code);
            assert_eq!(failure.retryable, retryable, "{code}");
            for expected in [
                "计划未冻结，没有发起科学数据请求",
                "已下载数据与断点已保留",
                "[stage=planning_admission source=local code=",
                sizes,
            ] {
                assert!(
                    failure.reason_zh.contains(expected),
                    "{}",
                    failure.reason_zh
                );
            }
            assert!(
                !failure.reason_zh.contains("NISAR V2"),
                "{}",
                failure.reason_zh
            );
        }
    }

    /// Issue #8 slice 6: every writer failure is local, in Chinese, says that
    /// downloaded data and the checkpoint are kept, and never invites a login
    /// check; resource failures are retryable and size bounds are not.
    #[test]
    fn nisar_v2_writer_failures_are_local_chinese_and_classified_for_retry() {
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        for (error, code, retryable) in [
            (
                crate::NisarSubsetWriteError::LogicalCaptureLimitExceeded,
                "NISAR_SUBSET_V2_WRITER_CAPTURE_LIMIT",
                false,
            ),
            (
                crate::NisarSubsetWriteError::InsufficientDiskSpace {
                    required: 2_000_000,
                    available: 1_000,
                },
                "NISAR_SUBSET_V2_WRITER_DISK_SPACE_INSUFFICIENT",
                true,
            ),
            (
                crate::NisarSubsetWriteError::Persistence,
                "NISAR_SUBSET_ARTIFACT_INVALID",
                true,
            ),
            (
                crate::NisarSubsetWriteError::AtomicPromotion,
                "NISAR_SUBSET_V2_ATOMIC_PROMOTION_FAILED",
                true,
            ),
            (
                crate::NisarSubsetWriteError::SelectedScienceMissing,
                "NISAR_SUBSET_V2_SELECTED_SCIENCE_MISSING",
                false,
            ),
            (
                crate::NisarSubsetWriteError::MultiPolarizationInvalid,
                "NISAR_SUBSET_V2_MULTI_POL_WRITER_INVALID",
                false,
            ),
            (
                crate::NisarSubsetWriteError::PostWriteScienceValidation,
                "NISAR_SUBSET_V2_POST_WRITE_SCIENCE_VALIDATION",
                false,
            ),
            (
                crate::NisarSubsetWriteError::ManifestInvalid,
                "NISAR_SUBSET_V2_MANIFEST_INVALID",
                false,
            ),
            (
                crate::NisarSubsetWriteError::RecoveryInvalid,
                "NISAR_SUBSET_V2_WRITER_RECOVERY_INVALID",
                false,
            ),
            (
                crate::NisarSubsetWriteError::IncompleteScienceAuthority,
                "NISAR_SUBSET_V2_SCIENCE_AUTHORITY_INVALID",
                false,
            ),
            (
                crate::NisarSubsetWriteError::WriterBinding,
                "NISAR_SUBSET_V2_WRITER_BINDING",
                false,
            ),
            (
                crate::NisarSubsetWriteError::OutputUnsafe,
                "NISAR_SUBSET_ARTIFACT_INVALID",
                false,
            ),
            (
                crate::NisarSubsetWriteError::OutputBusy,
                "NISAR_SUBSET_V2_OUTPUT_BUSY",
                true,
            ),
        ] {
            let result = nisar_v2_writer_failure(
                &work,
                PathBuf::from("output"),
                error,
                None,
                &WorkerControl::default(),
            );
            assert_eq!(result.outcome, DownloadOutcome::Failed);
            let failure = result.failure.unwrap();
            assert_eq!(failure.code, code);
            assert_eq!(failure.retryable, retryable, "{code}");
            for expected in [
                "已下载数据与断点已保留",
                "[stage=writer source=local code=",
                code,
            ] {
                assert!(
                    failure.reason_zh.contains(expected),
                    "{}",
                    failure.reason_zh
                );
            }
            assert!(
                !failure.reason_zh.contains("NISAR V2"),
                "{}",
                failure.reason_zh
            );
            assert!(!failure.reason_zh.contains("登录"), "{}", failure.reason_zh);
        }
        let limit = nisar_v2_writer_failure(
            &work,
            PathBuf::from("output"),
            crate::NisarSubsetWriteError::LogicalCaptureLimitExceeded,
            None,
            &WorkerControl::default(),
        )
        .failure
        .unwrap();
        assert!(
            limit
                .reason_zh
                .contains("升级后重试只重新生成文件、不重新下载"),
            "{}",
            limit.reason_zh
        );
        let disk = nisar_v2_writer_failure(
            &work,
            PathBuf::from("output"),
            crate::NisarSubsetWriteError::InsufficientDiskSpace {
                required: 2_000_000,
                available: 1_000,
            },
            None,
            &WorkerControl::default(),
        )
        .failure
        .unwrap();
        assert!(
            disk.reason_zh.contains("required=2000000 limit=1000]"),
            "{}",
            disk.reason_zh
        );
    }

    #[test]
    fn nisar_v2_planning_retryability_matches_durable_prefix_recovery_contract() {
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        for error in [
            crate::NisarSubsetPlanningErrorV2::BootstrapPartialResponse,
            crate::NisarSubsetPlanningErrorV2::BootstrapTransport,
        ] {
            let result = nisar_v2_planning_failure(
                &work,
                PathBuf::from("output"),
                error,
                None,
                &WorkerControl::default(),
            );
            assert_eq!(result.outcome, DownloadOutcome::Failed);
            assert!(result.failure.unwrap().retryable);
        }
        for error in [
            crate::NisarSubsetPlanningErrorV2::RecoveryInvalid,
            crate::NisarSubsetPlanningErrorV2::SourceValidatorChanged,
            crate::NisarSubsetPlanningErrorV2::BootstrapRangeUnsupported,
            crate::NisarSubsetPlanningErrorV2::BootstrapResponseInvalid,
        ] {
            let result = nisar_v2_planning_failure(
                &work,
                PathBuf::from("output"),
                error,
                None,
                &WorkerControl::default(),
            );
            assert_eq!(result.outcome, DownloadOutcome::Failed);
            assert!(!result.failure.unwrap().retryable);
        }
    }

    fn planning_transport_observation(
        stage: &str,
        failure_code: &'static str,
    ) -> crate::nisar_planning_v2::NisarSubsetRangeFailureObservationV2 {
        crate::nisar_planning_v2::NisarSubsetRangeFailureObservationV2 {
            stage: stage.to_owned(),
            start: 20,
            end_exclusive: 24,
            source_size_bytes: 100,
            disposition: "sent_outcome_indeterminate",
            request_count: 1,
            http_status: Some(503),
            response_body_bytes: None,
            transport_diagnostic: Some(
                crate::nisar_planning_v2::NisarSubsetTransportDiagnosticV2::ExactRangeSend(
                    crate::http_transfer::ExactRangeTransportCause::RetryableHttpStatus,
                ),
            ),
            validator_sha256: None,
            failure_code,
            redirect_occurred: false,
            redirect_hop_index: None,
            redirect_source_host_class: None,
            redirect_destination_host_class: None,
            redirect_source_path_class: None,
            redirect_destination_path_class: None,
            redirect_same_origin: None,
            redirect_scheme_transition: None,
            redirect_policy_result: None,
            redirect_rejection_reason: None,
        }
    }

    /// L5 recheck 2026-10-19: a certificate that cannot be verified is named as
    /// such in the Chinese reason and the tail, not as a connect failure.
    #[test]
    fn nisar_v2_planning_tls_certificate_failure_names_its_cause() {
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let mut observation =
            planning_transport_observation("preflight", "NISAR_SUBSET_V2_TRANSPORT_FAILED");
        observation.http_status = None;
        observation.transport_diagnostic = Some(
            crate::nisar_planning_v2::NisarSubsetTransportDiagnosticV2::ExactRangeSend(
                crate::http_transfer::ExactRangeTransportCause::TlsCertificate,
            ),
        );
        let result = nisar_v2_planning_failure(
            &work,
            PathBuf::from("output"),
            crate::NisarSubsetPlanningErrorV2::BootstrapTransport,
            Some(&observation),
            &WorkerControl::default(),
        );
        let failure = result.failure.unwrap();
        assert_eq!(failure.code, "NISAR_SUBSET_V2_TRANSPORT_FAILED");
        assert!(failure.retryable);
        assert_eq!(
            failure.reason_zh,
            "无法验证服务器证书（本机证书库无法读取或网络被拦截），断点已保留。NISAR V2 Range transport failed [stage=preflight transport_cause=tls_certificate http_status=none request_count=1 response_body_bytes=none range_start=20 range_end_exclusive=24 attempts=1 source=tls_certificate]"
        );
    }

    #[test]
    fn nisar_v2_planning_transport_reason_uses_only_matching_latest_observation() {
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let matching = planning_transport_observation(
            "metadata_discovery",
            "NISAR_SUBSET_V2_TRANSPORT_FAILED",
        );
        let result = nisar_v2_planning_failure(
            &work,
            PathBuf::from("output"),
            crate::NisarSubsetPlanningErrorV2::BootstrapTransport,
            Some(&matching),
            &WorkerControl::default(),
        );
        assert_eq!(
            result.failure.unwrap().reason_zh,
            "NISAR V2 Range transport failed [stage=metadata_discovery transport_cause=retryable_http_status http_status=503 request_count=1 response_body_bytes=none range_start=20 range_end_exclusive=24 attempts=1]"
        );

        let mut eof_probe = planning_transport_observation(
            "metadata_discovery",
            "NISAR_SUBSET_V2_TRANSPORT_FAILED",
        );
        eof_probe.http_status = Some(206);
        eof_probe.response_body_bytes = Some(4);
        eof_probe.transport_diagnostic = Some(
            crate::nisar_planning_v2::NisarSubsetTransportDiagnosticV2::PostBodyEofProbeRead {
                io_error_class: crate::nisar_planning_v2::NisarSubsetIoErrorClassV2::Connection,
            },
        );
        let result = nisar_v2_planning_failure(
            &work,
            PathBuf::from("output"),
            crate::NisarSubsetPlanningErrorV2::BootstrapTransport,
            Some(&eof_probe),
            &WorkerControl::default(),
        );
        assert_eq!(
            result.failure.unwrap().reason_zh,
            "NISAR V2 Range transport failed [stage=metadata_discovery transport_cause=post_body_eof_probe_read http_status=206 request_count=1 response_body_bytes=4 range_start=20 range_end_exclusive=24 io_kind=connection attempts=1]"
        );

        let history = [
            matching,
            planning_transport_observation("metadata_prefix", "NISAR_SUBSET_V2_PARTIAL_RESPONSE"),
        ];
        let result = nisar_v2_planning_failure(
            &work,
            PathBuf::from("output"),
            crate::NisarSubsetPlanningErrorV2::BootstrapTransport,
            history.last(),
            &WorkerControl::default(),
        );
        assert_eq!(
            result.failure.unwrap().reason_zh,
            "NISAR V2 Range transport failed"
        );

        let untrusted_stage = planning_transport_observation(
            "https://secret.example/?token=SECRET Authorization: Bearer SECRET",
            "NISAR_SUBSET_V2_TRANSPORT_FAILED",
        );
        let result = nisar_v2_planning_failure(
            &work,
            PathBuf::from("output"),
            crate::NisarSubsetPlanningErrorV2::BootstrapTransport,
            Some(&untrusted_stage),
            &WorkerControl::default(),
        );
        let reason = result.failure.unwrap().reason_zh;
        assert_eq!(reason, "NISAR V2 Range transport failed");
        for forbidden in ["https://", "token=", "Authorization", "SECRET"] {
            assert!(!reason.contains(forbidden));
        }
    }

    #[test]
    fn nisar_v2_planning_transport_failure_survives_control_race() {
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let observation = planning_transport_observation(
            "metadata_discovery",
            "NISAR_SUBSET_V2_TRANSPORT_FAILED",
        );
        for cancelled in [false, true] {
            let control = WorkerControl::default();
            if cancelled {
                control.cancel_for_test();
            } else {
                control.set_paused_for_test(true);
            }
            let result = nisar_v2_planning_failure(
                &work,
                PathBuf::from("output"),
                crate::NisarSubsetPlanningErrorV2::BootstrapTransport,
                Some(&observation),
                &control,
            );
            assert_eq!(result.outcome, DownloadOutcome::Failed);
            let failure = result
                .failure
                .expect("real transport failure must remain visible");
            assert_eq!(failure.code, "NISAR_SUBSET_V2_TRANSPORT_FAILED");
            assert!(failure.reason_zh.contains("transport_cause="));
            assert!(failure.reason_zh.contains("http_status=503"));
        }
    }

    #[test]
    fn nisar_v2_explicit_stop_errors_are_lifecycle_only() {
        use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as ScienceError;

        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let paused = WorkerControl::default();
        paused.set_paused_for_test(true);
        let cancelled = WorkerControl::default();
        cancelled.cancel_for_test();
        let results = [
            nisar_v2_planning_failure(
                &work,
                PathBuf::from("output"),
                crate::NisarSubsetPlanningErrorV2::ExecutionStopped,
                None,
                &paused,
            ),
            super::nisar_v2_science_failure(
                &work,
                PathBuf::from("output"),
                ScienceError::Paused,
                &paused,
            ),
            super::nisar_v2_science_failure(
                &work,
                PathBuf::from("output"),
                ScienceError::Cancelled,
                &cancelled,
            ),
            nisar_v2_writer_failure(
                &work,
                PathBuf::from("output"),
                crate::NisarSubsetWriteError::Cancelled,
                None,
                &paused,
            ),
        ];
        assert_eq!(
            results
                .iter()
                .map(|result| result.outcome.clone())
                .collect::<Vec<_>>(),
            vec![
                DownloadOutcome::Interrupted,
                DownloadOutcome::Interrupted,
                DownloadOutcome::Cancelled,
                DownloadOutcome::Interrupted,
            ]
        );
        assert!(results.iter().all(|result| result.failure.is_none()));
    }

    #[test]
    fn nisar_v2_transport_failures_allow_retry_but_scientific_failures_remain_terminal() {
        use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as Error;
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        for error in [Error::Transport, Error::ScienceTransferIncomplete] {
            let result = super::nisar_v2_science_failure(
                &work,
                PathBuf::from("output"),
                error,
                &WorkerControl::default(),
            );
            assert_eq!(result.outcome, DownloadOutcome::Failed);
            let failure = result.failure.unwrap();
            assert_eq!(failure.code, "NISAR_SUBSET_V2_SCIENCE_INCOMPLETE");
            assert!(failure.retryable);
        }
        for error in [
            Error::StrongValidatorChanged,
            Error::AuthorityMismatch,
            Error::RecoveryInvalid,
            Error::RangeUnsupported,
            Error::RangeResponseInvalid,
            Error::ResponseInvalid,
            Error::CombinedBudgetExceeded,
            Error::Persistence,
            Error::AllocationEvidenceUnsupported,
        ] {
            let result = super::nisar_v2_science_failure(
                &work,
                PathBuf::from("output"),
                error,
                &WorkerControl::default(),
            );
            assert_eq!(result.outcome, DownloadOutcome::Failed);
            assert!(!result.failure.unwrap().retryable);
        }
    }

    struct BurstWorkerCredentials;

    impl CredentialProvider for BurstWorkerCredentials {
        fn resolve(&self, profile: &str) -> Result<CredentialMaterial, CredentialProviderError> {
            assert_eq!(profile, EARTHDATA_BURST_CREDENTIAL_PROFILE);
            CredentialMaterial::basic("fixture-user", "fixture-password")
        }
    }

    struct BurstWorkerLoopbackResolver {
        base: String,
    }

    impl AssetResolver for BurstWorkerLoopbackResolver {
        fn resolver_id(&self) -> &'static str {
            "earthdata_https"
        }

        fn supported_schemes(&self) -> &'static [AssetAccessScheme] {
            &[AssetAccessScheme::EarthdataHttps]
        }

        fn can_resolve(&self, descriptor: &AssetAccessDescriptor) -> bool {
            descriptor.scheme == AssetAccessScheme::EarthdataHttps
        }

        fn resolve(
            &self,
            reference: &StableAssetReference,
            descriptor: &AssetAccessDescriptor,
            context: &ResolveContext<'_>,
        ) -> Result<ResolvedAsset, ResolveError> {
            context.check_cancelled()?;
            let profile = descriptor
                .credential_profile
                .as_deref()
                .ok_or_else(ResolveError::descriptor_invalid)?;
            let credential = context
                .credential_provider()
                .resolve(profile)
                .map_err(|_| ResolveError::auth_failed())?;
            let file_name = reference
                .asset_key
                .rsplit(':')
                .next()
                .filter(|value| matches!(*value, BURST_TIFF_NAME | BURST_XML_NAME))
                .ok_or_else(ResolveError::reference_invalid)?;
            let mut resolved =
                ResolvedAsset::new(&format!("{}/{file_name}", self.base), ResolvedMethod::Get)?
                    .with_suggested_filename(Some(file_name.to_owned()))
                    .with_host_policy(ResolvedHostPolicy::EarthdataBurstLoopbackFixture);
            credential.apply_to(&mut resolved)?;
            Ok(resolved)
        }

        fn plan_shadow(
            &self,
            _frozen: &insar_core::FrozenAssetAccess,
            _context: &ShadowResolveContext<'_>,
        ) -> Result<ShadowAccessIntent, ResolveError> {
            Err(ResolveError::descriptor_invalid())
        }
    }

    pub(super) fn burst_loopback_worker(
        base: &str,
        options: TransferOptions,
    ) -> (ProductionDownloadWorker, Arc<TransferAdmissionController>) {
        let mut registry = AssetResolverRegistry::new();
        registry
            .register(Arc::new(BurstWorkerLoopbackResolver {
                base: base.to_owned(),
            }))
            .unwrap();
        let runtime = ResolverExecutionRuntime::with_dependencies(
            registry,
            Arc::new(BurstWorkerCredentials),
            Arc::new(SystemClock),
        );
        let mut transfer = HttpTransfer::new_without_system_proxy(options).unwrap();
        transfer
            .set_resolved_earthdata_session_endpoints_for_test(
                &format!("{base}/token"),
                &format!("{base}/authorize"),
                &format!("{base}/"),
            )
            .unwrap();
        let admission = TransferAdmissionController::compatibility();
        let worker = ProductionDownloadWorker::new(TransferOptions::default())
            .unwrap()
            .with_resolver_runtime_and_transfer(runtime, Arc::new(transfer))
            .with_transfer_admission_controller_for_test(Arc::clone(&admission));
        (worker, admission)
    }

    #[test]
    fn local_reuse_burst_resolver_authoritative_worker_completes_exact_tiff_and_xml_session_chain()
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let captured = Arc::new(Mutex::new(Vec::new()));
        let server_requests = Arc::clone(&captured);
        let mut tiff = vec![0_u8; 1_024];
        tiff[..14].copy_from_slice(b"II*\0\x08\0\0\0\0\0\0\0\0\0");
        let expected_tiff = tiff.clone();
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?><burst:product xmlns:burst="urn:asf:burst"><burst:id>S1</burst:id></burst:product>"#
            .to_vec();
        let expected_xml = xml.clone();

        let output_root =
            std::env::temp_dir().join(format!("insar-burst-step-7-worker-{}", std::process::id()));
        let _ = fs::remove_file(
            output_root
                .join(BURST_NATIVE_PRODUCT_ID)
                .join(BURST_TIFF_NAME),
        );
        let _ = fs::remove_file(
            output_root
                .join(BURST_NATIVE_PRODUCT_ID)
                .join(BURST_XML_NAME),
        );
        let _ = fs::remove_file(part_path(
            &output_root
                .join(BURST_NATIVE_PRODUCT_ID)
                .join(BURST_TIFF_NAME),
        ));
        let _ = fs::remove_file(part_path(
            &output_root
                .join(BURST_NATIVE_PRODUCT_ID)
                .join(BURST_XML_NAME),
        ));
        let items = [
            burst_worker_item(AssetRole::Primary),
            burst_worker_item(AssetRole::Metadata),
        ];
        let task = burst_worker_task(&items, &output_root);
        let mut registry = AssetResolverRegistry::new();
        registry
            .register(Arc::new(BurstWorkerLoopbackResolver { base: base.clone() }))
            .unwrap();
        let runtime = ResolverExecutionRuntime::with_dependencies(
            registry,
            Arc::new(BurstWorkerCredentials),
            Arc::new(SystemClock),
        );
        let mut transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            ..TransferOptions::default()
        })
        .unwrap();
        transfer
            .set_resolved_earthdata_session_endpoints_for_test(
                &format!("{base}/token"),
                &format!("{base}/authorize"),
                &format!("{base}/"),
            )
            .unwrap();
        let transfer: Arc<dyn TransferBackend> = Arc::new(transfer);
        let admission = TransferAdmissionController::compatibility();
        let worker = ProductionDownloadWorker::new(TransferOptions::default())
            .unwrap()
            .with_resolver_runtime_and_transfer(runtime, transfer)
            .with_transfer_admission_controller_for_test(Arc::clone(&admission));

        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(30);
            while server_requests.lock().unwrap().len() < 4 && Instant::now() < deadline {
                let (stream, _) = match listener.accept() {
                    Ok(value) => value,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(error) => panic!("loopback accept failed: {error}"),
                };
                stream.set_nonblocking(false).unwrap();
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    request.push_str(&line);
                }
                let request_line = request.lines().next().unwrap_or_default().to_owned();
                server_requests.lock().unwrap().push(request);
                let mut stream = reader.into_inner();
                if request_line.starts_with("POST /token ") {
                    let body = br#"{"access_token":"fixture-token"}"#;
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    stream.write_all(body).unwrap();
                } else if request_line.starts_with("GET /authorize ") {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nSet-Cookie: asf-urs=fixture-session; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                } else {
                    let body = if request_line.starts_with("GET /measurement.tiff ") {
                        tiff.as_slice()
                    } else if request_line.starts_with("GET /metadata.xml ") {
                        xml.as_slice()
                    } else {
                        b"unexpected".as_slice()
                    };
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    stream.write_all(body).unwrap();
                }
                stream.flush().unwrap();
            }
        });

        // Intact, unledgered extracted files must finish before admission.
        let folder = output_root.join(BURST_NATIVE_PRODUCT_ID);
        fs::create_dir_all(&folder).unwrap();
        for (item, name, data) in [
            (
                &items[0],
                BURST_TIFF_NAME,
                crate::local_reuse::tests::tiff_bytes(&[1; 32], 0),
            ),
            (&items[1], BURST_XML_NAME, expected_xml.clone()),
        ] {
            let path = folder.join(name);
            fs::write(&path, &data).unwrap();
            let reused = worker.execute(
                DownloadWork {
                    task: task.clone(),
                    item: item.clone(),
                },
                WorkerControl::default(),
                &mut |_| {},
            );
            assert_eq!(reused.outcome, DownloadOutcome::Skipped);
            assert_eq!(fs::read(&path).unwrap(), data);
            assert_eq!(admission.snapshot().grants, 0);
            fs::write(&path, &data[..data.len() - 1]).unwrap();
        }
        let conflicts = || {
            fs::read_dir(&folder)
                .unwrap()
                .flatten()
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .contains(".eostage-conflict-")
                })
                .collect::<Vec<_>>()
        };
        assert!(conflicts().is_empty());

        let results = items
            .iter()
            .cloned()
            .map(|item| {
                worker.execute(
                    DownloadWork {
                        task: task.clone(),
                        item,
                    },
                    WorkerControl::default(),
                    &mut |_| {},
                )
            })
            .collect::<Vec<_>>();

        server.join().unwrap();
        assert_eq!(
            results
                .iter()
                .map(|result| result.outcome.clone())
                .collect::<Vec<_>>(),
            [DownloadOutcome::Completed, DownloadOutcome::Completed]
        );
        assert!(results.iter().all(|result| result.attempt_count == 1));
        let quarantined = conflicts();
        assert_eq!(quarantined.len(), 2);
        for entry in quarantined {
            fs::remove_file(entry.path()).unwrap();
        }
        assert_eq!(results[0].bytes_written, 1_024);
        assert_eq!(results[1].bytes_written, expected_xml.len() as u64);
        assert_eq!(
            fs::read(
                output_root
                    .join(BURST_NATIVE_PRODUCT_ID)
                    .join(BURST_TIFF_NAME)
            )
            .unwrap(),
            expected_tiff
        );
        assert_eq!(
            fs::read(
                output_root
                    .join(BURST_NATIVE_PRODUCT_ID)
                    .join(BURST_XML_NAME)
            )
            .unwrap(),
            expected_xml
        );
        let requests = Arc::try_unwrap(captured).unwrap().into_inner().unwrap();
        // One shared Earthdata session serves both artifacts (W1 batch 2).
        assert_eq!(
            requests.len(),
            4,
            "gate or fallback changed the request chain"
        );
        let normalized = requests
            .iter()
            .map(|request| request.to_ascii_lowercase())
            .collect::<Vec<_>>();
        assert_eq!(
            normalized
                .iter()
                .filter(|request| request.starts_with("post /token "))
                .count(),
            1
        );
        assert_eq!(
            normalized
                .iter()
                .filter(|request| request.starts_with("get /authorize "))
                .count(),
            1
        );
        assert!(normalized.iter().any(|request| {
            request.starts_with("get /measurement.tiff ")
                && request.contains("cookie: asf-urs=fixture-session")
                && request.contains("authorization: bearer fixture-token")
        }));
        assert!(normalized.iter().any(|request| {
            request.starts_with("get /metadata.xml ")
                && request.contains("cookie: asf-urs=fixture-session")
                && request.contains("authorization: bearer fixture-token")
        }));
        assert!(normalized
            .iter()
            .all(|request| !request.contains(".zip") && !request.contains("scene")));
        let admission = admission.snapshot();
        assert_eq!(admission.grants, 2);
        assert_eq!(admission.releases, 2);
        let _ = fs::remove_file(
            output_root
                .join(BURST_NATIVE_PRODUCT_ID)
                .join(BURST_TIFF_NAME),
        );
        let _ = fs::remove_file(
            output_root
                .join(BURST_NATIVE_PRODUCT_ID)
                .join(BURST_XML_NAME),
        );
    }

    #[test]
    fn burst_worker_maps_rejected_or_cookieless_session_to_cookie_required() {
        for (case, reject_token, expected_requests) in
            [("rejected", true, 1_usize), ("cookieless", false, 2_usize)]
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let output_root = std::env::temp_dir().join(format!(
                "insar-burst-step-7-worker-{case}-{}",
                std::process::id()
            ));
            let destination = output_root
                .join(BURST_NATIVE_PRODUCT_ID)
                .join(BURST_TIFF_NAME);
            let _ = fs::remove_file(&destination);
            let _ = fs::remove_file(part_path(&destination));
            let item = burst_worker_item(AssetRole::Primary);
            let task = burst_worker_task(std::slice::from_ref(&item), &output_root);
            let mut registry = AssetResolverRegistry::new();
            registry
                .register(Arc::new(BurstWorkerLoopbackResolver { base: base.clone() }))
                .unwrap();
            let runtime = ResolverExecutionRuntime::with_dependencies(
                registry,
                Arc::new(BurstWorkerCredentials),
                Arc::new(SystemClock),
            );
            let mut transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
                max_attempts: 1,
                backoff: Duration::ZERO,
                timeout: Duration::from_secs(2),
                ..TransferOptions::default()
            })
            .unwrap();
            transfer
                .set_resolved_earthdata_session_endpoints_for_test(
                    &format!("{base}/token"),
                    &format!("{base}/authorize"),
                    &format!("{base}/"),
                )
                .unwrap();
            let worker = ProductionDownloadWorker::new(TransferOptions::default())
                .unwrap()
                .with_resolver_runtime_and_transfer(runtime, Arc::new(transfer));

            let requests = Arc::new(Mutex::new(Vec::new()));
            let server_requests = Arc::clone(&requests);
            let server = thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(3);
                while server_requests.lock().unwrap().len() < expected_requests
                    && Instant::now() < deadline
                {
                    let (stream, _) = match listener.accept() {
                        Ok(value) => value,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10));
                            continue;
                        }
                        Err(error) => panic!("loopback accept failed: {error}"),
                    };
                    stream.set_nonblocking(false).unwrap();
                    let mut reader = BufReader::new(stream);
                    let mut request = String::new();
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        if line == "\r\n" || line.is_empty() {
                            break;
                        }
                        request.push_str(&line);
                    }
                    let request_line = request.lines().next().unwrap_or_default().to_owned();
                    server_requests.lock().unwrap().push(request);
                    let mut stream = reader.into_inner();
                    if reject_token {
                        write!(
                            stream,
                            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .unwrap();
                    } else if request_line.starts_with("POST /token ") {
                        let body = br#"{"access_token":"fixture-token"}"#;
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .unwrap();
                        stream.write_all(body).unwrap();
                    } else {
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .unwrap();
                    }
                    stream.flush().unwrap();
                }
            });

            let result = worker.execute(
                DownloadWork { task, item },
                WorkerControl::default(),
                &mut |_| {},
            );

            server.join().unwrap();
            assert_eq!(result.outcome, DownloadOutcome::Failed, "{case}");
            assert_eq!(
                result.failure.as_ref().map(|failure| failure.code.as_str()),
                Some("ASF_BURST_COOKIE_REQUIRED"),
                "{case}"
            );
            assert_eq!(result.attempt_count, 0, "{case}");
            assert!(!destination.exists(), "{case}");
            assert!(!part_path(&destination).exists(), "{case}");
            assert_eq!(requests.lock().unwrap().len(), expected_requests, "{case}");
        }
    }

    #[test]
    fn burst_worker_retries_content_inside_one_admission_and_session() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let output_root = std::env::temp_dir().join(format!(
            "insar-burst-step-7-worker-retry-{}",
            std::process::id()
        ));
        let destination = output_root
            .join(BURST_NATIVE_PRODUCT_ID)
            .join(BURST_TIFF_NAME);
        let _ = fs::remove_file(&destination);
        let _ = fs::remove_file(part_path(&destination));
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), &output_root);
        let (worker, admission) = burst_loopback_worker(
            &base,
            TransferOptions {
                max_attempts: 2,
                backoff: Duration::ZERO,
                timeout: Duration::from_secs(2),
                ..TransferOptions::default()
            },
        );
        let requests = Arc::new(Mutex::new(Vec::new()));
        let server_requests = Arc::clone(&requests);
        let content_attempts = Arc::new(AtomicUsize::new(0));
        let server_content_attempts = Arc::clone(&content_attempts);
        let mut tiff = vec![0_u8; 1_024];
        tiff[..14].copy_from_slice(b"II*\0\x08\0\0\0\0\0\0\0\0\0");
        let expected_tiff = tiff.clone();
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            while server_requests.lock().unwrap().len() < 4 && Instant::now() < deadline {
                let (stream, _) = match listener.accept() {
                    Ok(value) => value,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(error) => panic!("loopback accept failed: {error}"),
                };
                stream.set_nonblocking(false).unwrap();
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    request.push_str(&line);
                }
                let request_line = request.lines().next().unwrap_or_default().to_owned();
                server_requests.lock().unwrap().push(request);
                let mut stream = reader.into_inner();
                if request_line.starts_with("POST /token ") {
                    let body = br#"{"access_token":"fixture-token"}"#;
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    stream.write_all(body).unwrap();
                } else if request_line.starts_with("GET /authorize ") {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nSet-Cookie: asf-urs=fixture-session; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                } else if server_content_attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    write!(
                        stream,
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                } else {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: image/tiff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        tiff.len()
                    )
                    .unwrap();
                    stream.write_all(&tiff).unwrap();
                }
                stream.flush().unwrap();
            }
        });

        let result = worker.execute(
            DownloadWork { task, item },
            WorkerControl::default(),
            &mut |_| {},
        );

        server.join().unwrap();
        assert_eq!(result.outcome, DownloadOutcome::Completed);
        assert_eq!(result.attempt_count, 2);
        assert_eq!(result.bytes_written, 1_024);
        assert_eq!(fs::read(&destination).unwrap(), expected_tiff);
        assert_eq!(content_attempts.load(Ordering::SeqCst), 2);
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.starts_with("POST /token "))
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.starts_with("GET /authorize "))
                .count(),
            1
        );
        let admission = admission.snapshot();
        assert_eq!(admission.grants, 1);
        assert_eq!(admission.releases, 1);
        let _ = fs::remove_file(destination);
    }

    #[test]
    fn burst_worker_pause_resume_completes_and_cancel_retains_safe_part() {
        for cancel in [false, true] {
            let case = if cancel { "cancel" } else { "pause-resume" };
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let output_root = std::env::temp_dir().join(format!(
                "insar-burst-step-7-worker-{case}-{}",
                std::process::id()
            ));
            let destination = output_root
                .join(BURST_NATIVE_PRODUCT_ID)
                .join(BURST_TIFF_NAME);
            let part = part_path(&destination);
            let _ = fs::remove_file(&destination);
            let _ = fs::remove_file(&part);
            let item = burst_worker_item(AssetRole::Primary);
            let task = burst_worker_task(std::slice::from_ref(&item), &output_root);
            let (worker, admission) = burst_loopback_worker(
                &base,
                TransferOptions {
                    max_attempts: 1,
                    backoff: Duration::ZERO,
                    timeout: Duration::from_secs(2),
                    chunk_size: 16,
                    ..TransferOptions::default()
                },
            );
            let requests = Arc::new(Mutex::new(Vec::new()));
            let server_requests = Arc::clone(&requests);
            let allow_rest = Arc::new(AtomicBool::new(false));
            let server_allow_rest = Arc::clone(&allow_rest);
            let mut tiff = vec![0_u8; 1_024];
            tiff[..14].copy_from_slice(b"II*\0\x08\0\0\0\0\0\0\0\0\0");
            let expected_tiff = tiff.clone();
            let server = thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(3);
                while server_requests.lock().unwrap().len() < 3 && Instant::now() < deadline {
                    let (stream, _) = match listener.accept() {
                        Ok(value) => value,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10));
                            continue;
                        }
                        Err(error) => panic!("loopback accept failed: {error}"),
                    };
                    stream.set_nonblocking(false).unwrap();
                    let mut reader = BufReader::new(stream);
                    let mut request = String::new();
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        if line == "\r\n" || line.is_empty() {
                            break;
                        }
                        request.push_str(&line);
                    }
                    let request_line = request.lines().next().unwrap_or_default().to_owned();
                    server_requests.lock().unwrap().push(request);
                    let mut stream = reader.into_inner();
                    if request_line.starts_with("POST /token ") {
                        let body = br#"{"access_token":"fixture-token"}"#;
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .unwrap();
                        stream.write_all(body).unwrap();
                    } else if request_line.starts_with("GET /authorize ") {
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nSet-Cookie: asf-urs=fixture-session; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .unwrap();
                    } else {
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: image/tiff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            tiff.len()
                        )
                        .unwrap();
                        stream.write_all(&tiff[..16]).unwrap();
                        stream.flush().unwrap();
                        let rest_deadline = Instant::now() + Duration::from_secs(2);
                        while !server_allow_rest.load(Ordering::SeqCst)
                            && Instant::now() < rest_deadline
                        {
                            thread::sleep(Duration::from_millis(5));
                        }
                        if cancel {
                            thread::sleep(Duration::from_millis(100));
                        }
                        let _ = stream.write_all(&tiff[16..]);
                    }
                    let _ = stream.flush();
                }
            });
            let control = WorkerControl::default();
            let callback_control = control.clone();
            let callback_allow_rest = Arc::clone(&allow_rest);
            let triggered = Arc::new(AtomicBool::new(false));
            let callback_triggered = Arc::clone(&triggered);
            let resumed = Arc::new(AtomicBool::new(false));
            let callback_resumed = Arc::clone(&resumed);
            let started = Instant::now();

            let result =
                worker.execute(DownloadWork { task, item }, control, &mut move |progress| {
                    if progress.bytes_completed == 0
                        || callback_triggered.swap(true, Ordering::SeqCst)
                    {
                        return;
                    }
                    if cancel {
                        callback_control.cancel_for_test();
                        callback_allow_rest.store(true, Ordering::SeqCst);
                    } else {
                        callback_control.set_paused_for_test(true);
                        let resume_control = callback_control.clone();
                        let resume_allow_rest = Arc::clone(&callback_allow_rest);
                        let resume_observed = Arc::clone(&callback_resumed);
                        thread::spawn(move || {
                            thread::sleep(Duration::from_millis(120));
                            resume_control.set_paused_for_test(false);
                            resume_observed.store(true, Ordering::SeqCst);
                            resume_allow_rest.store(true, Ordering::SeqCst);
                        });
                    }
                });

            server.join().unwrap();
            assert!(triggered.load(Ordering::SeqCst), "{case}");
            assert_eq!(requests.lock().unwrap().len(), 3, "{case}");
            let admission = admission.snapshot();
            assert_eq!(admission.grants, 1, "{case}");
            assert_eq!(admission.releases, 1, "{case}");
            assert_eq!(result.attempt_count, 1, "{case}");
            if cancel {
                assert_eq!(result.outcome, DownloadOutcome::Cancelled);
                assert!(!destination.exists());
                assert_eq!(fs::metadata(&part).unwrap().len(), 16);
            } else {
                assert!(resumed.load(Ordering::SeqCst));
                assert!(started.elapsed() >= Duration::from_millis(100));
                assert_eq!(result.outcome, DownloadOutcome::Completed);
                assert_eq!(fs::read(&destination).unwrap(), expected_tiff);
                assert!(!part.exists());
            }
            let _ = fs::remove_file(destination);
            let _ = fs::remove_file(part);
        }
    }

    #[derive(Default)]
    struct SeasatRecordingBackend {
        requests: Mutex<Vec<(PathBuf, Option<u64>)>>,
    }

    impl TransferBackend for SeasatRecordingBackend {
        fn kind(&self) -> TransferBackendKind {
            TransferBackendKind::NativeSingleStream
        }

        fn is_available(&self) -> bool {
            true
        }

        fn download_legacy(
            &self,
            request: &TransferRequest,
            _auth: &TransferAuth,
            _cancelled: &(dyn Fn() -> bool + Sync),
            _paused: &(dyn Fn() -> bool + Sync),
            _progress: &mut dyn FnMut(TransferUpdate),
        ) -> TransferResult {
            self.requests
                .lock()
                .unwrap()
                .push((request.destination.clone(), request.expected_size));
            TransferResult {
                outcome: DownloadOutcome::Completed,
                bytes_written: request.expected_size.unwrap_or_default(),
                attempt_count: 1,
                failure: None,
            }
        }

        fn resolved_session(&self) -> ResolvedTransferSession {
            ResolvedTransferSession::new(1).unwrap()
        }

        fn download_resolved(
            &self,
            _request: &TransferRequest,
            _asset: &ResolvedAsset,
            _policy: AuthRefreshPolicyId,
            _session: &mut ResolvedTransferSession,
            _cancelled: &(dyn Fn() -> bool + Sync),
            _paused: &(dyn Fn() -> bool + Sync),
            _progress: &mut dyn FnMut(TransferUpdate),
        ) -> ResolvedTransferResult {
            panic!("SEASAT legacy-primary test must not enter resolver execution")
        }
    }

    #[test]
    fn production_worker_accepts_direct_cdse_and_system_bhoonidhi_without_losing_session_sharing() {
        let direct = ProviderNetworkPolicy::direct();
        let system = ProviderNetworkPolicy::system();
        let cdse = Arc::new(CdseNetworkFoundation::new(direct).oauth_session().unwrap());
        let endpoint = Arc::new(crate::ReqwestBhoonidhiTokenEndpoint::new(system).unwrap());
        let bhoonidhi = Arc::new(
            crate::BhoonidhiSession::new(system, endpoint, Arc::new(SystemClock)).unwrap(),
        );
        let provider = Arc::new(
            crate::BhoonidhiSessionTokenProvider::new(Arc::clone(&bhoonidhi)).with_desktop_login(),
        );
        let worker = ProductionDownloadWorker::new_with_cdse_and_bhoonidhi_provider(
            TransferOptions::default(),
            cdse,
            direct,
            Arc::clone(&bhoonidhi),
            provider,
            Duration::from_secs(45),
            TransferAdmissionController::compatibility(),
        )
        .expect("both independently routed sessions should share one worker");
        assert!(worker.shares_bhoonidhi_session(&bhoonidhi));
        assert_eq!(
            worker.resolver_runtime.read().unwrap().network_policy(),
            direct
        );
        assert_eq!(
            worker
                .resolver_runtime
                .read()
                .unwrap()
                .bhoonidhi_network_policy(),
            Some(system)
        );
        assert_eq!(
            worker.bhoonidhi_transfer.as_ref().unwrap().proxy_policy(),
            ProxyPolicy::System
        );
        assert_eq!(
            worker.cdse_transfer.as_ref().unwrap().proxy_policy(),
            ProxyPolicy::Direct
        );
    }

    #[test]
    fn desktop_direct_policy_routes_ordinary_transfer_without_changing_bhoonidhi() {
        let direct = ProviderNetworkPolicy::direct();
        let system = ProviderNetworkPolicy::system();
        let cdse = Arc::new(CdseNetworkFoundation::new(direct).oauth_session().unwrap());
        let endpoint = Arc::new(crate::ReqwestBhoonidhiTokenEndpoint::new(system).unwrap());
        let bhoonidhi = Arc::new(
            crate::BhoonidhiSession::new(system, endpoint, Arc::new(SystemClock)).unwrap(),
        );
        let provider = Arc::new(
            crate::BhoonidhiSessionTokenProvider::new(Arc::clone(&bhoonidhi)).with_desktop_login(),
        );
        let worker = ProductionDownloadWorker::new_with_cdse_and_bhoonidhi_provider(
            TransferOptions::default(),
            cdse,
            direct,
            bhoonidhi,
            provider,
            Duration::from_secs(45),
            TransferAdmissionController::compatibility(),
        )
        .expect("production worker");
        assert_eq!(worker.transfer.proxy_policy(), ProxyPolicy::Direct);
        assert_eq!(
            worker.bhoonidhi_transfer.as_ref().unwrap().proxy_policy(),
            ProxyPolicy::System
        );
    }

    #[test]
    fn desktop_manual_policy_routes_every_ordinary_transfer_through_the_proxy() {
        let manual =
            ProviderNetworkPolicy::manual(insar_core::ManualProxy::new("127.0.0.1", 3128).unwrap());
        let system = ProviderNetworkPolicy::system();
        let cdse = Arc::new(CdseNetworkFoundation::new(manual).oauth_session().unwrap());
        let endpoint = Arc::new(crate::ReqwestBhoonidhiTokenEndpoint::new(system).unwrap());
        let bhoonidhi = Arc::new(
            crate::BhoonidhiSession::new(system, endpoint, Arc::new(SystemClock)).unwrap(),
        );
        let provider = Arc::new(
            crate::BhoonidhiSessionTokenProvider::new(Arc::clone(&bhoonidhi)).with_desktop_login(),
        );
        let worker = ProductionDownloadWorker::new_with_cdse_and_bhoonidhi_provider(
            TransferOptions::default(),
            cdse,
            manual,
            bhoonidhi,
            provider,
            Duration::from_secs(45),
            TransferAdmissionController::compatibility(),
        )
        .expect("production worker");
        assert_eq!(worker.transfer.proxy_policy(), manual.route());
        assert_eq!(worker.mpc_transfer.proxy_policy(), manual.route());
        assert_eq!(
            worker.cdse_transfer.as_ref().unwrap().proxy_policy(),
            manual.route()
        );
        assert_eq!(
            worker.bhoonidhi_transfer.as_ref().unwrap().proxy_policy(),
            ProxyPolicy::System
        );
    }

    #[test]
    fn nisar_science_parallel_range_workers_enforces_bhoonidhi_one_and_asf_range() {
        for segments in [1_u8, 2, 4, 6, 8, 12, 16] {
            assert_eq!(
                super::nisar_science_parallel_range_workers_with_segments(
                    insar_provider::catalog::BHOONIDHI_PROVIDER_ID,
                    segments,
                ),
                1
            );
        }
        assert_eq!(
            super::nisar_science_parallel_range_workers_with_segments(
                insar_provider::catalog::NISAR_PROVIDER_ID,
                2
            ),
            4
        );
        assert_eq!(
            super::nisar_science_parallel_range_workers_with_segments(
                insar_provider::catalog::NISAR_PROVIDER_ID,
                4
            ),
            6
        );
        assert_eq!(
            super::nisar_science_parallel_range_workers_with_segments(
                insar_provider::catalog::NISAR_PROVIDER_ID,
                8
            ),
            8
        );
        assert_eq!(
            super::nisar_science_parallel_range_workers_with_segments(
                insar_provider::catalog::NISAR_PROVIDER_ID,
                16
            ),
            8
        );
        let asf_workers =
            super::nisar_science_parallel_range_workers(insar_provider::catalog::NISAR_PROVIDER_ID);
        assert!(
            (4..=8).contains(&asf_workers),
            "expected ASF science workers in 4..=8, got {asf_workers}"
        );
    }

    #[test]
    fn nisar_subset_transfer_selects_bhoonidhi_route_without_altering_earthdata() {
        let direct = ProviderNetworkPolicy::direct();
        let system = ProviderNetworkPolicy::system();
        let cdse = Arc::new(CdseNetworkFoundation::new(direct).oauth_session().unwrap());
        let endpoint = Arc::new(crate::ReqwestBhoonidhiTokenEndpoint::new(system).unwrap());
        let bhoonidhi = Arc::new(
            crate::BhoonidhiSession::new(system, endpoint, Arc::new(SystemClock)).unwrap(),
        );
        let provider = Arc::new(
            crate::BhoonidhiSessionTokenProvider::new(Arc::clone(&bhoonidhi)).with_desktop_login(),
        );
        let worker = ProductionDownloadWorker::new_with_cdse_and_bhoonidhi_provider(
            TransferOptions::default(),
            cdse,
            direct,
            bhoonidhi,
            provider,
            Duration::from_secs(45),
            TransferAdmissionController::compatibility(),
        )
        .expect("production worker");

        assert_eq!(
            worker
                .nisar_subset_transfer(insar_provider::catalog::BHOONIDHI_PROVIDER_ID)
                .proxy_policy(),
            ProxyPolicy::System
        );
        assert_eq!(
            worker
                .nisar_subset_transfer(insar_provider::catalog::NISAR_PROVIDER_ID)
                .proxy_policy(),
            ProxyPolicy::Direct
        );

        let manual =
            ProviderNetworkPolicy::manual(insar_core::ManualProxy::new("127.0.0.1", 7897).unwrap());
        let manual_cdse = Arc::new(CdseNetworkFoundation::new(manual).oauth_session().unwrap());
        let manual_endpoint = Arc::new(crate::ReqwestBhoonidhiTokenEndpoint::new(manual).unwrap());
        let manual_bhoonidhi = Arc::new(
            crate::BhoonidhiSession::new(manual, manual_endpoint, Arc::new(SystemClock)).unwrap(),
        );
        let manual_provider = Arc::new(
            crate::BhoonidhiSessionTokenProvider::new(Arc::clone(&manual_bhoonidhi))
                .with_desktop_login(),
        );
        let manual_worker = ProductionDownloadWorker::new_with_cdse_and_bhoonidhi_provider(
            TransferOptions::default(),
            manual_cdse,
            manual,
            manual_bhoonidhi,
            manual_provider,
            Duration::from_secs(45),
            TransferAdmissionController::compatibility(),
        )
        .expect("manual production worker");
        assert_eq!(
            manual_worker
                .nisar_subset_transfer(insar_provider::catalog::BHOONIDHI_PROVIDER_ID)
                .proxy_policy(),
            manual.route()
        );
        assert_eq!(
            manual_worker
                .nisar_subset_transfer(insar_provider::catalog::NISAR_PROVIDER_ID)
                .proxy_policy(),
            manual.route()
        );
    }

    #[test]
    fn new_with_bhoonidhi_session_initializes_bhoonidhi_subset_transfer() {
        let manual =
            ProviderNetworkPolicy::manual(insar_core::ManualProxy::new("127.0.0.1", 7897).unwrap());
        let endpoint = Arc::new(crate::ReqwestBhoonidhiTokenEndpoint::new(manual).unwrap());
        let bhoonidhi = Arc::new(
            crate::BhoonidhiSession::new(manual, endpoint, Arc::new(SystemClock)).unwrap(),
        );
        let worker = ProductionDownloadWorker::new_with_bhoonidhi_session(
            TransferOptions::default(),
            bhoonidhi,
            Duration::from_secs(45),
            TransferAdmissionController::compatibility(),
        )
        .expect("bhoonidhi-session worker");
        assert_eq!(
            worker.bhoonidhi_transfer.as_ref().unwrap().proxy_policy(),
            manual.route()
        );
        assert_eq!(
            worker
                .nisar_subset_transfer(insar_provider::catalog::BHOONIDHI_PROVIDER_ID)
                .proxy_policy(),
            manual.route()
        );
        assert!(std::ptr::eq(
            worker.resolver_transfer(crate::AuthRefreshPolicyId::BhoonidhiOAuthBearerV1)
                as *const dyn TransferBackend as *const (),
            Arc::as_ptr(worker.bhoonidhi_transfer.as_ref().unwrap()) as *const (),
        ));
    }

    #[test]
    fn new_with_cdse_and_bhoonidhi_sessions_initializes_both_routes() {
        let direct = ProviderNetworkPolicy::direct();
        let system = ProviderNetworkPolicy::system();
        let cdse = Arc::new(CdseNetworkFoundation::new(direct).oauth_session().unwrap());
        let endpoint = Arc::new(crate::ReqwestBhoonidhiTokenEndpoint::new(system).unwrap());
        let bhoonidhi = Arc::new(
            crate::BhoonidhiSession::new(system, endpoint, Arc::new(SystemClock)).unwrap(),
        );
        let worker = ProductionDownloadWorker::new_with_cdse_and_bhoonidhi_sessions(
            TransferOptions::default(),
            cdse,
            direct,
            bhoonidhi,
            Duration::from_secs(45),
            TransferAdmissionController::compatibility(),
        )
        .expect("sessions worker");
        assert_eq!(worker.transfer.proxy_policy(), ProxyPolicy::Direct);
        assert_eq!(
            worker.cdse_transfer.as_ref().unwrap().proxy_policy(),
            ProxyPolicy::Direct
        );
        assert_eq!(
            worker
                .nisar_subset_transfer(insar_provider::catalog::BHOONIDHI_PROVIDER_ID)
                .proxy_policy(),
            ProxyPolicy::System
        );
    }

    #[test]
    fn live_policy_update_waits_for_active_resolver_read_then_applies() {
        let worker = ProductionDownloadWorker::new(TransferOptions::default()).unwrap();
        let manual =
            ProviderNetworkPolicy::manual(insar_core::ManualProxy::new("127.0.0.1", 3128).unwrap());
        let active_read = worker.resolver_runtime.read().unwrap();
        worker.set_network_policy(manual.route());
        drop(active_read);
        assert_eq!(worker.resolver_runtime_for_use().network_policy(), manual);
    }

    #[test]
    fn bhoonidhi_manual_to_direct_keeps_the_system_route_live() {
        let system = ProviderNetworkPolicy::system();
        let cdse = Arc::new(CdseNetworkFoundation::new(system).oauth_session().unwrap());
        let endpoint = Arc::new(crate::ReqwestBhoonidhiTokenEndpoint::new(system).unwrap());
        let bhoonidhi = Arc::new(
            crate::BhoonidhiSession::new(system, endpoint, Arc::new(SystemClock)).unwrap(),
        );
        let worker = ProductionDownloadWorker::new_with_cdse_and_bhoonidhi_sessions(
            TransferOptions::default(),
            cdse,
            system,
            Arc::clone(&bhoonidhi),
            Duration::from_secs(45),
            TransferAdmissionController::compatibility(),
        )
        .unwrap();
        let manual = insar_core::ProxyPolicy::Manual(
            insar_core::ManualProxy::new("127.0.0.1", 3128).unwrap(),
        );
        worker.set_network_policy(manual);
        assert_eq!(
            worker.bhoonidhi_transfer.as_ref().unwrap().proxy_policy(),
            manual
        );
        assert_eq!(bhoonidhi.network_policy().route(), manual);
        worker.set_network_policy(insar_core::ProxyPolicy::Direct);
        assert_eq!(
            worker.bhoonidhi_transfer.as_ref().unwrap().proxy_policy(),
            insar_core::ProxyPolicy::System
        );
        assert_eq!(bhoonidhi.network_policy(), ProviderNetworkPolicy::system());
        assert_eq!(
            worker
                .resolver_runtime
                .read()
                .unwrap()
                .bhoonidhi_network_policy(),
            Some(ProviderNetworkPolicy::system())
        );
    }

    #[test]
    fn cdse_worker_uses_the_selected_route_without_changing_asf_transfer_routing() {
        for policy in [
            ProviderNetworkPolicy::system(),
            ProviderNetworkPolicy::direct(),
        ] {
            let session = Arc::new(
                CdseNetworkFoundation::new(policy)
                    .oauth_session()
                    .expect("empty runtime CDSE session"),
            );
            let worker = ProductionDownloadWorker::new_with_cdse_session(
                TransferOptions::default(),
                session,
                policy,
            )
            .expect("production worker with shared CDSE session");

            assert_eq!(worker.transfer.proxy_policy(), ProxyPolicy::System);
            assert_eq!(
                worker
                    .cdse_transfer
                    .as_ref()
                    .expect("CDSE transfer is configured")
                    .proxy_policy(),
                policy.route()
            );
            assert_eq!(
                worker.resolver_runtime.read().unwrap().network_policy(),
                policy
            );
        }
    }

    #[test]
    fn planetary_computer_sas_uses_direct_data_plane_without_changing_other_routes() {
        for policy in [
            ProviderNetworkPolicy::system(),
            ProviderNetworkPolicy::direct(),
        ] {
            let session = Arc::new(
                CdseNetworkFoundation::new(policy)
                    .oauth_session()
                    .expect("empty runtime CDSE session"),
            );
            let worker = ProductionDownloadWorker::new_with_cdse_session(
                TransferOptions::default(),
                session,
                policy,
            )
            .expect("production worker with CDSE route plus MPC data plane");

            assert_eq!(worker.transfer.proxy_policy(), ProxyPolicy::System);
            assert_eq!(worker.mpc_transfer.proxy_policy(), ProxyPolicy::Direct);
            assert_eq!(
                worker
                    .cdse_transfer
                    .as_ref()
                    .expect("CDSE transfer is configured")
                    .proxy_policy(),
                policy.route()
            );
            assert_eq!(
                worker
                    .resolver_transfer(crate::AuthRefreshPolicyId::PlanetaryComputerSasV1)
                    .kind(),
                TransferBackendKind::NativeSingleStream
            );
        }
    }

    #[test]
    fn landsat_resolver_is_registered_only_with_the_injected_shared_usgs_session() {
        let session = Arc::new(
            UsgsM2mSession::new(ProviderNetworkPolicy::system(), Duration::from_secs(1))
                .expect("offline USGS session construction"),
        );
        let standard = ProductionDownloadWorker::new(TransferOptions::default())
            .expect("standard production worker");
        assert!(!standard.shares_usgs_session(&session));

        let worker = ProductionDownloadWorker::new_with_usgs_session(
            TransferOptions::default(),
            Arc::clone(&session),
        )
        .expect("worker with shared USGS session");
        assert!(worker.shares_usgs_session(&session));
        let composed = ProductionDownloadWorker::new_with_cdse_session(
            TransferOptions::default(),
            Arc::new(
                CdseNetworkFoundation::new(ProviderNetworkPolicy::system())
                    .oauth_session()
                    .unwrap(),
            ),
            ProviderNetworkPolicy::system(),
        )
        .unwrap()
        .with_usgs_session(Arc::clone(&session))
        .unwrap();
        assert!(composed.shares_usgs_session(&session));
        assert!(composed.cdse_transfer.is_some());
    }

    #[test]
    fn usgs_signed_url_transfer_uses_the_session_route_without_changing_native_transfer() {
        for policy in [
            ProviderNetworkPolicy::system(),
            ProviderNetworkPolicy::direct(),
        ] {
            let session = Arc::new(
                UsgsM2mSession::new(policy, Duration::from_secs(1))
                    .expect("offline USGS session construction"),
            );
            let worker = ProductionDownloadWorker::new_with_usgs_session(
                TransferOptions::default(),
                session,
            )
            .expect("worker with USGS data-plane route");

            assert_eq!(worker.transfer.proxy_policy(), ProxyPolicy::System);
            assert_eq!(
                worker
                    .usgs_transfer
                    .as_ref()
                    .expect("USGS transfer is configured")
                    .proxy_policy(),
                policy.route()
            );
            assert_eq!(
                worker
                    .resolver_transfer(crate::AuthRefreshPolicyId::UsgsM2mSignedUrlV1)
                    .kind(),
                TransferBackendKind::NativeSingleStream
            );
        }
    }

    #[test]
    fn routes_downloads_by_provider_instead_of_directory_layout() {
        assert_eq!(
            DownloadProviderKind::from_provider_id("asf.sentinel1"),
            Some(DownloadProviderKind::AsfSentinel1)
        );
        assert_eq!(
            DownloadProviderKind::from_provider_id("asf.catalog"),
            Some(DownloadProviderKind::AsfCatalog)
        );
        assert_eq!(
            DownloadProviderKind::from_provider_id("esa.sentinel1_orbit"),
            Some(DownloadProviderKind::Orbit)
        );
        assert_eq!(
            DownloadProviderKind::from_provider_id("sentinel1.orbit"),
            Some(DownloadProviderKind::Orbit)
        );
        assert_eq!(DownloadProviderKind::from_provider_id("unknown"), None);
    }

    fn historical_work(dataset: &str) -> DownloadWork {
        let item: SnapshotItem = serde_json::from_value(json!({
            "item_id": format!("{dataset}-TEST"),
            "provider_id": "asf.catalog",
            "display_name": format!("{dataset}-TEST.zip"),
            "metadata": {"dataset": dataset},
            "payload": {
                "download_url": "https://datapool.asf.alaska.edu/test/product.zip",
                "file_name": "product.zip"
            }
        }))
        .unwrap();
        let task: FrozenTaskSnapshot = serde_json::from_value(json!({
            "schema_version": 1,
            "task_id": format!("{}-task", dataset.to_ascii_lowercase()),
            "batch_id": format!("{}-batch", dataset.to_ascii_lowercase()),
            "provider_id": "asf.catalog",
            "created_at": "2026-08-24T00:00:00Z",
            "aoi_name": "Global",
            "aoi_geojson": null,
            "query": {"dataset": dataset},
            "candidates": [item.clone()],
            "initial_selected_item_ids": [item.item_id.clone()],
            "output_root": ".",
            "layout": "direct"
        }))
        .unwrap();
        DownloadWork { task, item }
    }

    fn seasat_work(payload: serde_json::Value, assets: serde_json::Value) -> DownloadWork {
        let item: SnapshotItem = serde_json::from_value(json!({
            "item_id": "ASF::SEASAT::SS_01502_STD_F2536",
            "provider_id": "asf.catalog",
            "display_name": "SS_01502_STD_F2536.h5",
            "metadata": {
                "dataset": "SEASAT",
                "checksum": "fd99f89b380163d20c50b4a26fa0db12",
                "assets": assets
            },
            "payload": payload
        }))
        .unwrap();
        let task: FrozenTaskSnapshot = serde_json::from_value(json!({
            "schema_version": 1,
            "task_id": "seasat-task",
            "batch_id": "seasat-batch",
            "provider_id": "asf.catalog",
            "created_at": "2026-08-25T00:00:00Z",
            "aoi_name": "Global",
            "aoi_geojson": null,
            "query": {"dataset": "SEASAT"},
            "candidates": [item.clone()],
            "initial_selected_item_ids": [item.item_id.clone()],
            "output_root": std::env::temp_dir().join("insar-seasat-worker-test"),
            "layout": "direct"
        }))
        .unwrap();
        DownloadWork { task, item }
    }

    fn valid_seasat_assets() -> serde_json::Value {
        json!([
            {
                "role": "primary",
                "url": "https://cumulus.asf.earthdatacloud.nasa.gov/SEASAT/SS_01502_STD_F2536/SS_01502_STD_F2536.h5",
                "file_name": "SS_01502_STD_F2536.h5",
                "media_type": "application/x-hdf5",
                "size_bytes": 425004910
            },
            {
                "role": "derived",
                "url": "https://cumulus.asf.earthdatacloud.nasa.gov/SEASAT/SS_01502_STD_F2536/SS_01502_STD_F2536.tif",
                "file_name": "SS_01502_STD_F2536.tif",
                "media_type": "image/tiff",
                "size_bytes": 287076789
            },
            {
                "role": "metadata",
                "url": "https://cumulus.asf.earthdatacloud.nasa.gov/SEASAT/SS_01502_STD_F2536/SS_01502_STD_F2536.xml",
                "file_name": "SS_01502_STD_F2536.xml"
            },
            {
                "role": "browse",
                "url": "https://cumulus.asf.earthdatacloud.nasa.gov/BROWSE/SEASAT/SS_01502_STD_F2536/SS_01502_STD_F2536.jpg",
                "file_name": "SS_01502_STD_F2536.jpg",
                "media_type": "image/jpeg"
            },
            {
                "role": "auxiliary",
                "url": "https://cumulus.asf.earthdatacloud.nasa.gov/SEASAT/SS_01502_STD_F2536/SS_01502_STD_F2536.qc_report",
                "file_name": "SS_01502_STD_F2536.qc_report"
            }
        ])
    }

    #[test]
    fn seasat_worker_dispatches_exactly_the_frozen_hdf5_primary() {
        let work = seasat_work(
            json!({
                "download_url": "https://cumulus.asf.earthdatacloud.nasa.gov/SEASAT/SS_01502_STD_F2536/SS_01502_STD_F2536.h5",
                "file_name": "SS_01502_STD_F2536.h5",
                "file_size_remote": 425004910
            }),
            valid_seasat_assets(),
        );
        assert_eq!(
            seasat_resolution_plan(&work).unwrap(),
            SeasatResolutionPlan {
                url: "https://cumulus.asf.earthdatacloud.nasa.gov/SEASAT/SS_01502_STD_F2536/SS_01502_STD_F2536.h5".to_string(),
                file_name: "SS_01502_STD_F2536.h5".to_string(),
                expected_size: Some(425004910),
                md5: "fd99f89b380163d20c50b4a26fa0db12".to_string(),
            }
        );

        let backend = Arc::new(SeasatRecordingBackend::default());
        let mut worker = ProductionDownloadWorker::new(TransferOptions::default()).unwrap();
        worker.transfer_backends = crate::TransferBackendSelector::with_preferred_for_test(
            worker.transfer.clone(),
            backend.clone(),
        );
        worker.bypass_earthdata_auth_for_test = true;
        let result = worker.execute(work, WorkerControl::default(), &mut |_| {});

        assert_eq!(result.outcome, DownloadOutcome::Completed);
        let requests = backend.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0]
            .0
            .to_string_lossy()
            .ends_with("SS_01502_STD_F2536.h5"));
        assert_eq!(requests[0].1, Some(425004910));
    }

    #[test]
    fn seasat_missing_hdf5_primary_fails_before_any_transfer() {
        let work = seasat_work(
            json!({
                "download_url": "https://cumulus.asf.earthdatacloud.nasa.gov/SEASAT/SS_01502_STD_F2536/SS_01502_STD_F2536.tif",
                "file_name": "SS_01502_STD_F2536.tif",
                "file_size_remote": 287076789
            }),
            json!([{
                "role": "derived",
                "url": "https://cumulus.asf.earthdatacloud.nasa.gov/SEASAT/SS_01502_STD_F2536/SS_01502_STD_F2536.tif",
                "file_name": "SS_01502_STD_F2536.tif",
                "media_type": "image/tiff",
                "size_bytes": 287076789
            }]),
        );
        let backend = Arc::new(SeasatRecordingBackend::default());
        let mut worker = ProductionDownloadWorker::new(TransferOptions::default()).unwrap();
        worker.transfer_backends = crate::TransferBackendSelector::with_preferred_for_test(
            worker.transfer.clone(),
            backend.clone(),
        );
        worker.bypass_earthdata_auth_for_test = true;

        let result = worker.execute(work, WorkerControl::default(), &mut |_| {});

        assert_eq!(result.outcome, DownloadOutcome::Failed);
        assert_eq!(result.failure.unwrap().code, "ASF_PRIMARY_ASSET_MISSING");
        assert!(backend.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn seasat_competing_primary_fails_before_any_transfer() {
        let mut assets = valid_seasat_assets();
        assets.as_array_mut().unwrap().push(json!({
            "role": "primary",
            "url": "https://cumulus.asf.earthdatacloud.nasa.gov/SEASAT/SS_01502_STD_F2536/SS_01502_STD_F2536-copy.h5",
            "file_name": "SS_01502_STD_F2536-copy.h5",
            "media_type": "application/x-hdf5",
            "size_bytes": 425004910
        }));
        let work = seasat_work(
            json!({
                "download_url": "https://cumulus.asf.earthdatacloud.nasa.gov/SEASAT/SS_01502_STD_F2536/SS_01502_STD_F2536.h5",
                "file_name": "SS_01502_STD_F2536.h5",
                "file_size_remote": 425004910
            }),
            assets,
        );
        let backend = Arc::new(SeasatRecordingBackend::default());
        let mut worker = ProductionDownloadWorker::new(TransferOptions::default()).unwrap();
        worker.transfer_backends = crate::TransferBackendSelector::with_preferred_for_test(
            worker.transfer.clone(),
            backend.clone(),
        );
        worker.bypass_earthdata_auth_for_test = true;

        let result = worker.execute(work, WorkerControl::default(), &mut |_| {});

        assert_eq!(result.outcome, DownloadOutcome::Failed);
        assert_eq!(result.failure.unwrap().code, "ASF_PRIMARY_ASSET_AMBIGUOUS");
        assert!(backend.requests.lock().unwrap().is_empty());
    }

    fn auth_rejection() -> Option<DownloadFailure> {
        Some(DownloadFailure {
            code: "DL004".to_string(),
            reason_zh: "remote rejected".to_string(),
            retryable: false,
        })
    }

    #[test]
    fn jers_remote_auth_rejection_becomes_dataset_access_restricted() {
        let mut failure = auth_rejection();

        classify_asf_dataset_access_restriction(&historical_work("JERS-1"), &mut failure);

        let failure = failure.unwrap();
        assert_eq!(failure.code, "ASF_DATASET_ACCESS_RESTRICTED");
        // ASF removed JERS-1 from its searchable interfaces (Owner evidence
        // 2026-10-31), so the removal reason leads.
        assert_eq!(failure.reason_zh, "ASF 已从检索接口下线该数据集");
        assert!(!failure.retryable);
    }

    #[test]
    fn asf_removed_legacy_auth_failures_use_the_removal_reason() {
        // ERS, JERS-1 and RADARSAT-1 were removed from ASF's searchable
        // interfaces (Owner evidence 2026-10-31): an auth failure on any of
        // them is reclassified with the ASF-removed reason. JERS-1 keeps the
        // research-agreement reason because its restriction predates the
        // removal.
        for dataset in ["ERS", "RADARSAT-1"] {
            let mut failure = auth_rejection();
            classify_asf_dataset_access_restriction(&historical_work(dataset), &mut failure);
            let failure = failure.unwrap();
            assert_eq!(failure.code, "ASF_DATASET_ACCESS_RESTRICTED", "{dataset}");
            assert_eq!(
                failure.reason_zh, "ASF 已从检索接口下线该数据集",
                "{dataset}"
            );
            assert!(!failure.retryable);
        }
    }

    #[test]
    fn non_auth_failures_and_open_missions_are_not_reclassified() {
        let mut jers_network = Some(DownloadFailure {
            code: "DL005".to_string(),
            reason_zh: "network".to_string(),
            retryable: true,
        });
        let mut seasat_rejection = auth_rejection();

        classify_asf_dataset_access_restriction(&historical_work("JERS-1"), &mut jers_network);
        classify_asf_dataset_access_restriction(&historical_work("SEASAT"), &mut seasat_rejection);

        assert_eq!(jers_network.unwrap().code, "DL005");
        assert_eq!(seasat_rejection.unwrap().code, "DL004");
    }

    #[test]
    fn successful_jers_result_remains_successful() {
        let mut failure = None;

        classify_asf_dataset_access_restriction(&historical_work("JERS-1"), &mut failure);

        assert!(failure.is_none());
    }

    #[derive(Default)]
    struct BurstRouteRecordingBackend {
        legacy_calls: AtomicUsize,
        resolved_calls: AtomicUsize,
    }

    impl TransferBackend for BurstRouteRecordingBackend {
        fn kind(&self) -> TransferBackendKind {
            TransferBackendKind::NativeSingleStream
        }

        fn is_available(&self) -> bool {
            true
        }

        fn download_legacy(
            &self,
            _request: &TransferRequest,
            _auth: &TransferAuth,
            _cancelled: &(dyn Fn() -> bool + Sync),
            _paused: &(dyn Fn() -> bool + Sync),
            _progress: &mut dyn FnMut(TransferUpdate),
        ) -> TransferResult {
            self.legacy_calls.fetch_add(1, Ordering::SeqCst);
            TransferResult {
                outcome: DownloadOutcome::Completed,
                bytes_written: 1_024,
                attempt_count: 1,
                failure: None,
            }
        }

        fn resolved_session(&self) -> ResolvedTransferSession {
            ResolvedTransferSession::new(1).unwrap()
        }

        fn download_resolved(
            &self,
            _request: &TransferRequest,
            _asset: &ResolvedAsset,
            _policy: AuthRefreshPolicyId,
            _session: &mut ResolvedTransferSession,
            _cancelled: &(dyn Fn() -> bool + Sync),
            _paused: &(dyn Fn() -> bool + Sync),
            _progress: &mut dyn FnMut(TransferUpdate),
        ) -> ResolvedTransferResult {
            self.resolved_calls.fetch_add(1, Ordering::SeqCst);
            ResolvedTransferResult::Finished(TransferResult {
                outcome: DownloadOutcome::Completed,
                bytes_written: 1_024,
                attempt_count: 1,
                failure: None,
            })
        }
    }

    #[test]
    fn direct_nisar_v2_execute_requires_scheduler_authority_before_any_backend() {
        let mut item = burst_worker_item(AssetRole::Primary);
        item.metadata.insert(
            "delivery_kind".to_owned(),
            serde_json::Value::String(crate::NISAR_SUBSET_V2_DELIVERY_KIND.to_owned()),
        );
        let output_root = std::env::temp_dir().join(format!(
            "insar-direct-v2-authority-required-{}",
            std::process::id()
        ));
        let task = burst_worker_task(std::slice::from_ref(&item), &output_root);
        let backend = Arc::new(BurstRouteRecordingBackend::default());
        let mut worker = ProductionDownloadWorker::new(TransferOptions::default()).unwrap();
        worker.transfer_backends = crate::TransferBackendSelector::with_preferred_for_test(
            worker.transfer.clone(),
            backend.clone(),
        );
        worker.bypass_earthdata_auth_for_test = true;
        let mut progress_count = 0_usize;

        let result = worker.execute(
            DownloadWork { task, item },
            WorkerControl::default(),
            &mut |_| progress_count += 1,
        );

        assert_eq!(result.outcome, DownloadOutcome::Failed);
        assert_eq!(
            result.failure.as_ref().map(|failure| failure.code.as_str()),
            Some("NISAR_SUBSET_V2_AUTHORITY_REQUIRED")
        );
        assert!(!result.failure.unwrap().retryable);
        assert_eq!(progress_count, 0);
        assert_eq!(backend.legacy_calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.resolved_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn burst_non_resolver_classifications_fail_closed_before_any_backend() {
        let mut observations = Vec::new();
        for case in ["missing-policy", "explicit-legacy", "invalid-policy"] {
            let mut item = burst_worker_item(AssetRole::Primary);
            item.execution_policy = match case {
                "missing-policy" => None,
                "explicit-legacy" => Some(AssetExecutionPolicy {
                    authority: AssetExecutionAuthority::Legacy,
                    policy_id: "legacy.v1".to_owned(),
                    collection_profile_id: Some(ASF_BURST_COLLECTION_PROFILE_ID.to_owned()),
                }),
                "invalid-policy" => Some(AssetExecutionPolicy {
                    authority: AssetExecutionAuthority::ResolverAuthoritative,
                    policy_id: "asf.sentinel-1.burst.unknown.v1".to_owned(),
                    collection_profile_id: Some(ASF_BURST_COLLECTION_PROFILE_ID.to_owned()),
                }),
                _ => unreachable!(),
            };
            let output_root = std::env::temp_dir()
                .join(format!("insar-burst-route-{case}-{}", std::process::id()));
            let task = burst_worker_task(std::slice::from_ref(&item), &output_root);
            let backend = Arc::new(BurstRouteRecordingBackend::default());
            let mut worker = ProductionDownloadWorker::new(TransferOptions::default()).unwrap();
            worker.transfer_backends = crate::TransferBackendSelector::with_preferred_for_test(
                worker.transfer.clone(),
                backend.clone(),
            );
            worker.bypass_earthdata_auth_for_test = true;

            let result = worker.execute(
                DownloadWork { task, item },
                WorkerControl::default(),
                &mut |_| {},
            );
            observations.push((
                case,
                result.outcome,
                result.failure.map(|failure| failure.code),
                backend.legacy_calls.load(Ordering::SeqCst),
                backend.resolved_calls.load(Ordering::SeqCst),
            ));
        }

        assert_eq!(
            observations,
            [
                (
                    "missing-policy",
                    DownloadOutcome::Failed,
                    Some("ASF_BURST_ASSET_INVALID".to_owned()),
                    0,
                    0,
                ),
                (
                    "explicit-legacy",
                    DownloadOutcome::Failed,
                    Some("ASF_BURST_ASSET_INVALID".to_owned()),
                    0,
                    0,
                ),
                (
                    "invalid-policy",
                    DownloadOutcome::Failed,
                    Some("ASF_BURST_ASSET_INVALID".to_owned()),
                    0,
                    0,
                ),
            ]
        );
    }

    fn sentinel_work(
        payload: serde_json::Value,
        metadata: serde_json::Value,
        query: serde_json::Value,
    ) -> DownloadWork {
        let item: SnapshotItem = serde_json::from_value(json!({
            "item_id": "S1A_TEST_SCENE",
            "provider_id": "asf.sentinel1",
            "display_name": "S1A_TEST_SCENE",
            "metadata": metadata,
            "payload": payload
        }))
        .unwrap();
        let task: FrozenTaskSnapshot = serde_json::from_value(json!({
            "schema_version": 1,
            "task_id": "sentinel-task",
            "batch_id": "sentinel-batch",
            "provider_id": "asf.sentinel1",
            "created_at": "2026-07-15T00:00:00Z",
            "aoi_name": "AOI",
            "aoi_geojson": {"type": "Polygon", "coordinates": []},
            "query": query,
            "candidates": [item.clone()],
            "initial_selected_item_ids": [item.item_id.clone()],
            "output_root": ".",
            "layout": "direct"
        }))
        .unwrap();
        DownloadWork { task, item }
    }

    #[test]
    fn sentinel_resolution_prefers_the_frozen_official_asset() {
        let work = sentinel_work(
            json!({
                "download_url": "https://datapool.asf.alaska.edu/SLC/SA/S1A_TEST.zip",
                "file_name": "S1A_TEST.zip",
                "file_size_remote": 1234
            }),
            json!({"processing_level": "RAW"}),
            json!({"processing_levels": ["SLC"]}),
        );

        assert_eq!(
            sentinel_resolution_plan(&work).unwrap(),
            SentinelResolutionPlan::Frozen {
                url: "https://datapool.asf.alaska.edu/SLC/SA/S1A_TEST.zip".to_string(),
                file_name: "S1A_TEST.zip".to_string(),
                expected_size: Some(1234),
            }
        );
    }

    #[test]
    fn legacy_sentinel_resolution_uses_item_processing_level_before_query() {
        let work = sentinel_work(
            json!({"expected_filename": "S1A_TEST.raw"}),
            json!({"processing_level": "RAW"}),
            json!({"processing_levels": ["SLC"]}),
        );

        assert_eq!(
            sentinel_resolution_plan(&work).unwrap(),
            SentinelResolutionPlan::Metadata {
                file_name: "S1A_TEST.raw".to_string(),
                product_type: "RAW".to_string(),
            }
        );
    }

    #[test]
    fn legacy_sentinel_resolution_uses_unambiguous_processing_levels_query() {
        let work = sentinel_work(
            json!({"expected_filename": "S1A_TEST.nc"}),
            json!({}),
            json!({"processing_levels": ["OCN"]}),
        );

        assert_eq!(
            sentinel_resolution_plan(&work).unwrap(),
            SentinelResolutionPlan::Metadata {
                file_name: "S1A_TEST.nc".to_string(),
                product_type: "OCN".to_string(),
            }
        );
    }

    #[test]
    fn legacy_sentinel_resolution_never_silently_defaults_to_slc() {
        let work = sentinel_work(
            json!({"expected_filename": "S1A_TEST.zip"}),
            json!({}),
            json!({"processing_levels": ["SLC", "RAW"]}),
        );

        let error = sentinel_resolution_plan(&work).unwrap_err();

        assert_eq!(error.code, "DL005");
        assert!(error.reason_zh.contains("产品类型"));
        assert!(!error.reason_zh.contains("SLC"));
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_science_parallel_range_workers_stays_within_bhoonidhi_limit() {
        let bhoonidhi_workers = super::nisar_science_parallel_range_workers(
            insar_provider::catalog::BHOONIDHI_PROVIDER_ID,
        );
        assert!(bhoonidhi_workers >= 1);
        assert!(bhoonidhi_workers <= crate::BHOONIDHI_MAX_CONCURRENT_DOWNLOADS);
        assert_eq!(bhoonidhi_workers, 1);
        let asf_workers = super::nisar_science_parallel_range_workers("asf.nisar");
        assert!(
            (4..=8).contains(&asf_workers),
            "expected ASF science workers in 4..=8, got {asf_workers}"
        );
        assert_eq!(
            super::nisar_science_parallel_range_workers_with_segments("asf.nisar", 4),
            6
        );
    }

    #[test]
    fn non_sparse_output_uses_sparse_staging_root_and_preserves_legacy_workspace() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_root = std::env::temp_dir().join(format!(
            "eostage-non-sparse-test-{}-{nanos}",
            std::process::id()
        ));
        let output_root = temp_root.join("exfat-out");
        let staging_base = temp_root.join("sparse-cache");
        std::fs::create_dir_all(&output_root).unwrap();
        std::fs::create_dir_all(&staging_base).unwrap();

        let sparse_choice = super::select_nisar_subset_v2_recovery_workspace_root_for(
            &output_root,
            "task-1",
            "item-1",
            true,
            Some(&staging_base),
        );
        assert!(sparse_choice.starts_with(&output_root));
        assert_eq!(
            sparse_choice
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str()),
            Some(".nisar-subset-v2-recovery")
        );

        let non_sparse_choice = super::select_nisar_subset_v2_recovery_workspace_root_for(
            &output_root,
            "task-1",
            "item-1",
            false,
            Some(&staging_base),
        );
        assert!(non_sparse_choice.starts_with(&staging_base));
        assert!(!non_sparse_choice.starts_with(&output_root));
        assert_eq!(
            non_sparse_choice
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str()),
            Some(".nisar-subset-v2-recovery")
        );

        // Existing legacy workspace must always be preserved, even on non-sparse volumes.
        std::fs::create_dir_all(&sparse_choice).unwrap();
        let preserved = super::select_nisar_subset_v2_recovery_workspace_root_for(
            &output_root,
            "task-1",
            "item-1",
            false,
            Some(&staging_base),
        );
        assert_eq!(preserved, sparse_choice);
        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    #[ignore = "requires INSAR_EXFAT_TEST_DIR pointing at a real non-sparse ExFAT volume"]
    fn real_exfat_output_routes_sparse_staging_and_avoids_zero_fill() {
        use std::io::{Seek, SeekFrom, Write};
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let exfat_dir = PathBuf::from(
            std::env::var("INSAR_EXFAT_TEST_DIR").expect("INSAR_EXFAT_TEST_DIR must be set"),
        );
        std::fs::create_dir_all(&exfat_dir).unwrap();
        assert!(
            !super::directory_supports_sparse_files(&exfat_dir),
            "ExFAT test dir must be detected as non-sparse"
        );
        let ws = super::nisar_subset_v2_recovery_workspace_root_for(
            &exfat_dir,
            "item105-sparse-proof-task",
            "item105-sparse-proof-scene",
        );
        assert!(
            !ws.starts_with(&exfat_dir),
            "sparse workspace for ExFAT output must stage off-volume: {}",
            ws.display()
        );
        std::fs::create_dir_all(&ws).unwrap();
        let part = ws.join("ranges.part");
        let eof_size = 37_404_603_735_u64;
        let eof_heap_start = 37_403_317_047_u64;
        let heap_len = (eof_size - eof_heap_start) as usize;
        let t0 = std::time::Instant::now();
        {
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&part)
                .unwrap();
            file.set_len(eof_size).unwrap();
            file.seek(SeekFrom::Start(eof_heap_start)).unwrap();
            file.write_all(&vec![0x42_u8; heap_len]).unwrap();
            file.flush().unwrap();
        }
        let elapsed = t0.elapsed();
        let md = std::fs::metadata(&part).unwrap();
        assert_eq!(md.len(), eof_size);
        #[cfg(unix)]
        {
            let physical_bytes = md.blocks().saturating_mul(512);
            eprintln!(
                "EXFAT_SPARSE_PROOF ws={} elapsed_ms={} logical={} physical={}",
                ws.display(),
                elapsed.as_millis(),
                md.len(),
                physical_bytes
            );
            assert!(
                physical_bytes < 16 * 1024 * 1024,
                "expected < 16 MiB physical bytes, got {physical_bytes}"
            );
        }
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "EOF HEAP write into sparse staging must be instant, took {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(&ws);
        if let Some(parent) = ws.parent() {
            let _ = std::fs::remove_dir(parent);
            if let Some(grandparent) = parent.parent() {
                let _ = std::fs::remove_dir(grandparent);
            }
        }
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_v2_planning_failure_surfaces_http_status_stage_and_range_without_transport_diagnostic()
    {
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        let obs = crate::nisar_planning_v2::NisarSubsetRangeFailureObservationV2 {
            stage: "metadata_discovery".to_owned(),
            start: 37_403_317_047,
            end_exclusive: 37_404_603_735,
            source_size_bytes: 37_404_603_735,
            disposition: "sent_response_rejected",
            request_count: 1,
            http_status: Some(401),
            response_body_bytes: None,
            transport_diagnostic: None,
            validator_sha256: None,
            failure_code: "NISAR_SUBSET_V2_AUTH_FAILED",
            redirect_occurred: false,
            redirect_hop_index: None,
            redirect_source_host_class: None,
            redirect_destination_host_class: None,
            redirect_source_path_class: None,
            redirect_destination_path_class: None,
            redirect_same_origin: None,
            redirect_scheme_transition: None,
            redirect_policy_result: None,
            redirect_rejection_reason: None,
        };
        let result = super::nisar_v2_planning_failure_after(
            &work,
            std::path::PathBuf::from("/tmp/out"),
            crate::NisarSubsetPlanningErrorV2::BootstrapAuthRejected,
            &[obs],
            &WorkerControl::default(),
        );
        let failure = result.failure.expect("failure");
        assert_eq!(failure.code, "NISAR_SUBSET_V2_AUTH_FAILED");
        assert!(!failure.retryable);
        assert!(failure.reason_zh.contains("stage=metadata_discovery"));
        assert!(failure.reason_zh.contains("http_status=401"));
        assert!(failure.reason_zh.contains("range_start=37403317047"));
        assert!(failure
            .reason_zh
            .contains("range_end_exclusive=37404603735"));
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_v2_planning_failure_surfaces_combined_budget_subreason() {
        let item = burst_worker_item(AssetRole::Primary);
        let task = burst_worker_task(std::slice::from_ref(&item), std::path::Path::new("output"));
        let work = DownloadWork { task, item };
        crate::nisar_planning_v2::clear_last_combined_budget_diagnostic();
        let _ = crate::nisar_planning_v2::record_combined_budget_exceeded_for_test(
            "science_range_count_exceeded",
            32_769,
            32_768,
            Some(14_131_685_328),
            None,
        );
        let result = super::nisar_v2_planning_failure_after(
            &work,
            std::path::PathBuf::from("/tmp/out"),
            crate::NisarSubsetPlanningErrorV2::CombinedBudgetExceeded,
            &[],
            &WorkerControl::default(),
        );
        let failure = result.failure.expect("failure");
        assert_eq!(failure.code, "NISAR_SUBSET_V2_COMBINED_BUDGET_EXCEEDED");
        assert!(
            failure
                .reason_zh
                .contains("budget_reason=science_range_count_exceeded actual=32769 limit=32768 source_size=14131685328"),
            "unexpected failure reason: {}",
            failure.reason_zh
        );
    }

    #[test]
    fn existing_off_volume_staged_recovery_is_preserved_even_when_output_reports_sparse() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_root = std::env::temp_dir().join(format!(
            "eostage-staged-preserve-{}-{nanos}",
            std::process::id()
        ));
        let disconnected_output = temp_root.join("disconnected-exfat-drive").join("out");
        let staging_base = temp_root.join("sparse-cache");
        std::fs::create_dir_all(&staging_base).unwrap();

        let staged_ws = super::nisar_subset_v2_sparse_staging_workspace_root_for(
            &staging_base,
            &disconnected_output,
            "task-disconnected",
            "item-disconnected",
        );
        std::fs::create_dir_all(&staged_ws).unwrap();

        // Simulate temporarily disconnected external drive whose existing ancestor
        // (/Volumes on macOS APFS) reports sparse=true.
        let resolved_while_disconnected = super::select_nisar_subset_v2_recovery_workspace_root_for(
            &disconnected_output,
            "task-disconnected",
            "item-disconnected",
            true,
            Some(&staging_base),
        );
        assert_eq!(resolved_while_disconnected, staged_ws);

        // Once reconnected, the same staged recovery workspace must still be returned.
        std::fs::create_dir_all(&disconnected_output).unwrap();
        let resolved_after_reconnect = super::select_nisar_subset_v2_recovery_workspace_root_for(
            &disconnected_output,
            "task-disconnected",
            "item-disconnected",
            true,
            Some(&staging_base),
        );
        assert_eq!(resolved_after_reconnect, staged_ws);

        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[cfg(unix)]
    #[test]
    fn sparse_probe_rejects_symlinked_directory_and_leaves_no_probe_file() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_root = std::env::temp_dir().join(format!(
            "eostage-sparse-symlink-{}-{nanos}",
            std::process::id()
        ));
        let real_dir = temp_root.join("real");
        let symlink_dir = temp_root.join("symlink");
        let output_dir = temp_root.join("non-sparse-out");
        std::fs::create_dir_all(&real_dir).unwrap();
        std::fs::create_dir_all(&output_dir).unwrap();
        std::os::unix::fs::symlink(&real_dir, &symlink_dir).unwrap();

        assert_eq!(
            super::unix_probe_directory_supports_sparse(&symlink_dir),
            None
        );
        assert_eq!(
            super::directory_supports_sparse_files_strict(&symlink_dir),
            None
        );
        assert_eq!(std::fs::read_dir(&real_dir).unwrap().count(), 0);

        let selected = super::select_nisar_subset_v2_recovery_workspace_root_for(
            &output_dir,
            "task-sym",
            "item-sym",
            false,
            Some(&symlink_dir),
        );
        assert!(
            selected.starts_with(&output_dir),
            "symlinked staging_base must be refused, got {}",
            selected.display()
        );
        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn cleanup_off_volume_sparse_staging_removes_only_dedicated_staging_tree() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_root = std::env::temp_dir().join(format!(
            "eostage-staging-cleanup-{}-{nanos}",
            std::process::id()
        ));
        let output_root = temp_root.join("exfat-out");
        let staging_base = temp_root.join("sparse-cache");
        std::fs::create_dir_all(&output_root).unwrap();
        std::fs::create_dir_all(&staging_base).unwrap();

        let staged_a = super::nisar_subset_v2_sparse_staging_workspace_root_for(
            &staging_base,
            &output_root,
            "task-clean",
            "item-a",
        );
        let legacy_a = super::legacy_nisar_subset_v2_recovery_workspace_root_for(
            &output_root,
            "task-clean",
            "item-a",
        );
        let ws_a = crate::Hdf5RangeWorkspaceV1::new(staged_a.clone()).unwrap();
        std::fs::write(ws_a.part_path(), b"partial").unwrap();
        // Missing lock file must safely skip cleanup without deleting anything.
        assert!(!super::cleanup_off_volume_sparse_staging_if_unlocked(
            &staged_a,
            &output_root,
            &staging_base,
        )
        .unwrap());
        assert!(staged_a.exists());
        assert!(ws_a.part_path().exists());
        // Create the workspace lock file (as production transfer does) and hold it: must skip.
        let lock_a = ws_a.acquire_lock().unwrap();
        assert!(!super::cleanup_off_volume_sparse_staging_if_unlocked(
            &staged_a,
            &output_root,
            &staging_base,
        )
        .unwrap());
        assert!(staged_a.exists());
        assert!(ws_a.part_path().exists());
        drop(lock_a);
        drop(ws_a);
        let ws_legacy = crate::Hdf5RangeWorkspaceV1::new(legacy_a.clone()).unwrap();
        std::fs::write(ws_legacy.part_path(), b"keep-on-volume").unwrap();
        drop(ws_legacy);

        // On-volume legacy workspace must never be deleted by off-volume staging cleanup.
        assert!(!super::cleanup_off_volume_sparse_staging_if_unlocked(
            &legacy_a,
            &output_root,
            &staging_base,
        )
        .unwrap());
        assert!(legacy_a.exists());

        // Off-volume staged workspace and its now-empty output_key parent are reclaimed.
        assert!(super::cleanup_off_volume_sparse_staging_if_unlocked(
            &staged_a,
            &output_root,
            &staging_base,
        )
        .unwrap());
        assert!(!staged_a.exists());
        assert!(!staged_a.parent().unwrap().exists());
        assert!(!staged_a.parent().unwrap().parent().unwrap().exists());
        assert!(legacy_a.exists());

        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn sparse_resume_remaining_bytes_ignores_logical_len_and_caps_at_physical() {
        let planned = 100 * 1024 * 1024_u64;
        // Fresh sparse file: logical len may be 37.4 GiB while physical is 0 and verified is 0.
        assert_eq!(
            super::remaining_staging_transfer_bytes(planned, 0, Some(0)),
            planned
        );
        // Non-Unix (Windows NTFS sparse) returns None for physical bytes: must trust only verified.
        assert_eq!(
            super::remaining_staging_transfer_bytes(planned, 20 * 1024 * 1024, None),
            80 * 1024 * 1024
        );
        // Verified > physical (e.g. truncated part file) caps credited bytes at physical.
        assert_eq!(
            super::remaining_staging_transfer_bytes(
                planned,
                40 * 1024 * 1024,
                Some(10 * 1024 * 1024)
            ),
            90 * 1024 * 1024
        );
        // Real sparse file whose logical length exceeds planned bytes must still report full remaining.
        #[cfg(unix)]
        {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "eostage-sparse-remaining-{}-{nanos}.part",
                std::process::id()
            ));
            let file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&path)
                .unwrap();
            file.set_len(2 * 1024 * 1024 * 1024).unwrap();
            drop(file);
            assert!(std::fs::metadata(&path).unwrap().len() > planned);
            let remaining = super::remaining_staging_transfer_bytes(
                planned,
                0,
                super::part_file_physical_bytes(&path),
            );
            assert_eq!(remaining, planned);
            let _ = std::fs::remove_file(&path);
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_output_key_dir_is_refused_by_probe_discovery_and_cleanup() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_root = std::env::temp_dir().join(format!(
            "eostage-symlink-output-key-{}-{nanos}",
            std::process::id()
        ));
        let output_root = temp_root.join("exfat-out");
        let staging_base = temp_root.join("sparse-cache");
        let outside_target = temp_root.join("outside-target");
        std::fs::create_dir_all(&output_root).unwrap();
        std::fs::create_dir_all(&staging_base).unwrap();
        let expected_ws = super::nisar_subset_v2_sparse_staging_workspace_root_for(
            &staging_base,
            &output_root,
            "task-sym-key",
            "item-sym-key",
        );
        let item_hash = expected_ws.file_name().unwrap();
        let output_key_dir = expected_ws.parent().unwrap().parent().unwrap();
        let target_ws = outside_target
            .join(".nisar-subset-v2-recovery")
            .join(item_hash);
        let ws = crate::Hdf5RangeWorkspaceV1::new(target_ws.clone()).unwrap();
        std::fs::write(ws.part_path(), b"do-not-delete").unwrap();
        drop(ws);
        // Replace `output_key_dir` with a symlink pointing outside `staging_base`.
        std::os::unix::fs::symlink(&outside_target, output_key_dir).unwrap();

        assert_eq!(
            super::find_existing_off_volume_sparse_staging_workspace(
                &staging_base,
                &output_root,
                "task-sym-key",
                "item-sym-key",
            ),
            None
        );
        assert_eq!(
            super::directory_supports_sparse_files_strict_under_base(&staging_base, &expected_ws),
            None
        );
        assert!(!super::cleanup_off_volume_sparse_staging_if_unlocked(
            &expected_ws,
            &output_root,
            &staging_base,
        )
        .unwrap());
        assert!(target_ws.join("ranges.part").exists());
        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn windows_verbatim_and_raw_drive_paths_normalize_to_identical_offline_key() {
        let base = std::path::Path::new("/tmp/cache");
        let a = super::sparse_staging_workspace_root_for_path(
            base,
            std::path::Path::new(r"\\?\D:\Out\"),
            "task-win",
            "item-win",
        );
        let b = super::sparse_staging_workspace_root_for_path(
            base,
            std::path::Path::new("d:/Out"),
            "task-win",
            "item-win",
        );
        let c = super::sparse_staging_workspace_root_for_path(
            base,
            std::path::Path::new(r"D:\Out"),
            "task-win",
            "item-win",
        );
        let d = super::sparse_staging_workspace_root_for_path(
            base,
            std::path::Path::new(r"\\?\d:/Out//"),
            "task-win",
            "item-win",
        );
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_eq!(c, d);
        assert_eq!(
            super::normalize_sparse_output_root_key_input(std::path::Path::new(
                r"\\?\UNC\Server\Share\Out\"
            )),
            super::normalize_sparse_output_root_key_input(std::path::Path::new(
                "//Server/Share/Out"
            ))
        );
    }

    #[cfg(unix)]
    #[test]
    fn production_cache_selection_rejects_symlinked_output_key_and_cleanup_is_descriptor_relative()
    {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_root = std::env::temp_dir().join(format!(
            "eostage-prod-chain-pin-{}-{nanos}",
            std::process::id()
        ));
        let output_root = temp_root.join("exfat-out");
        let staging_base = temp_root.join("sparse-cache");
        let outside_target = temp_root.join("outside-target");
        std::fs::create_dir_all(&output_root).unwrap();
        std::fs::create_dir_all(&staging_base).unwrap();
        std::fs::create_dir_all(&outside_target).unwrap();

        let expected_ws = super::nisar_subset_v2_sparse_staging_workspace_root_for(
            &staging_base,
            &output_root,
            "task-r3",
            "item-r3",
        );
        let output_key_dir = expected_ws.parent().unwrap().parent().unwrap();
        std::os::unix::fs::symlink(&outside_target, output_key_dir).unwrap();

        // Production cache selector must fail closed (Err(WorkspaceInvalid)) on symlinked output_key.
        assert_eq!(
            super::try_select_nisar_subset_v2_recovery_workspace_root_for(
                &output_root,
                "task-r3",
                "item-r3",
                false,
                Some(&staging_base),
            ),
            Err(crate::Hdf5RangeTransferError::WorkspaceInvalid)
        );

        // Replace symlink with real dir + nested subdir + internal symlink pointing outside;
        // descriptor-relative cleanup must delete the workspace & symlink itself without touching outside_target.
        std::fs::remove_file(output_key_dir).unwrap();
        let outside_secret = outside_target.join("must-survive.txt");
        std::fs::write(&outside_secret, b"keep").unwrap();
        let ws = crate::Hdf5RangeWorkspaceV1::new(expected_ws.clone()).unwrap();
        let lock = ws.acquire_lock().unwrap();
        std::fs::create_dir_all(expected_ws.join("nested")).unwrap();
        std::fs::write(expected_ws.join("nested").join("chunk.bin"), b"data").unwrap();
        std::os::unix::fs::symlink(&outside_secret, expected_ws.join("escape-link")).unwrap();
        drop(lock);
        drop(ws);

        assert!(super::cleanup_off_volume_sparse_staging_if_unlocked(
            &expected_ws,
            &output_root,
            &staging_base,
        )
        .unwrap());
        assert!(!expected_ws.exists());
        assert!(!output_key_dir.exists());
        assert!(outside_secret.exists());
        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[cfg(unix)]
    #[test]
    fn pinned_staging_handoff_rejects_intermediate_swap_before_workspace_open() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_root = std::env::temp_dir().join(format!(
            "eostage-handoff-swap-{}-{nanos}",
            std::process::id()
        ));
        let output_root = temp_root.join("exfat-out");
        let staging_base = temp_root.join("sparse-cache");
        let moved_dir = temp_root.join("moved-original");
        let replacement_dir = temp_root.join("replacement");
        std::fs::create_dir_all(&output_root).unwrap();
        std::fs::create_dir_all(&staging_base).unwrap();
        std::fs::create_dir_all(&replacement_dir).unwrap();

        let (ws_path, guard) =
            super::try_select_nisar_subset_v2_recovery_workspace_root_pinned_for(
                &output_root,
                "task-swap",
                "item-swap",
                false,
                Some(&staging_base),
            )
            .unwrap();
        let guard = guard.expect("staging guard must be retained");
        let initial_ws = super::open_and_verify_pinned_staging_workspace(&guard, &ws_path, false)
            .expect("matching pinned handoff must succeed");
        drop(initial_ws);

        // Re-pin the existing staged workspace as resume does.
        let (resumed_path, resumed_guard) =
            super::find_existing_off_volume_sparse_staging_workspace_pinned(
                &staging_base,
                &output_root,
                "task-swap",
                "item-swap",
            )
            .expect("existing staged workspace must return pinned guard");
        assert_eq!(resumed_path, ws_path);
        assert!(resumed_guard.workspace_fd.is_some());

        // Simulate an intermediate swap: move real directory aside and substitute a symlink.
        std::fs::rename(&ws_path, &moved_dir).unwrap();
        std::os::unix::fs::symlink(&replacement_dir, &ws_path).unwrap();
        assert!(matches!(
            super::open_and_verify_pinned_staging_workspace(&resumed_guard, &ws_path, false),
            Err(crate::Hdf5RangeTransferError::WorkspaceInvalid)
        ));
        assert!(matches!(
            super::open_and_verify_pinned_staging_workspace(&resumed_guard, &ws_path, true),
            Err(crate::Hdf5RangeTransferError::WorkspaceInvalid)
        ));

        // Even replacing with a real directory having a different (dev, ino) must fail closed.
        std::fs::remove_file(&ws_path).unwrap();
        std::fs::create_dir(&ws_path).unwrap();
        assert!(matches!(
            super::open_and_verify_pinned_staging_workspace(&resumed_guard, &ws_path, true),
            Err(crate::Hdf5RangeTransferError::WorkspaceInvalid)
        ));
        let _ = std::fs::remove_dir_all(&temp_root);
    }

    fn build_burst_prewarm_work_for_test(task_id: &str, item_id: &str, href: &str) -> DownloadWork {
        let item = insar_core::SnapshotItem {
            item_id: item_id.to_owned(),
            provider_id: "asf.catalog".to_owned(),
            display_name: format!("{item_id}.tiff"),
            acquisition_datetime: Some("2020-06-04T02:23:12Z".to_owned()),
            footprint_geojson: None,
            metadata: serde_json::json!({
                "dataset": "SLC-BURST",
                "official_href": href,
            })
            .as_object()
            .unwrap()
            .clone(),
            payload: serde_json::json!({
                "burst_asset": true,
                "asset_role": "primary",
                "download_url": href,
            })
            .as_object()
            .unwrap()
            .clone(),
            asset_access: None,
            execution_policy: Some(insar_core::AssetExecutionPolicy {
                authority: insar_core::AssetExecutionAuthority::ResolverAuthoritative,
                policy_id: "asf.sentinel-1.burst.asset.v1".to_owned(),
                collection_profile_id: None,
            }),
        };
        let mut task = burst_worker_task(std::slice::from_ref(&item), &std::env::temp_dir());
        task.task_id = task_id.to_owned();
        DownloadWork { task, item }
    }

    #[test]
    fn burst_prewarm_worker_guard_reclaims_inflight_workers_and_urls_on_panic_and_cancels_task_token(
    ) {
        let worker =
            ProductionDownloadWorker::new(TransferOptions::default()).expect("production worker");
        {
            let mut guard = worker.burst_prewarm.state.lock().unwrap();
            guard.pacing = Duration::from_millis(1);
            guard.allow_loopback_for_test = true;
            guard.test_panic_on_url_substring = Some("item-1.tiff".to_owned());
        }
        let url_a = format!("http://{}/item-1.tiff", "127.0.0.1:9");
        let url_b = format!("http://{}/item-2.tiff", "127.0.0.1:9");
        let queue = vec![
            build_burst_prewarm_work_for_test("task-panic", "item-1", &url_a),
            build_burst_prewarm_work_for_test("task-panic", "item-2", &url_b),
        ];
        worker.dispatch_burst_lookahead("task-panic", &queue);

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let (workers, inflight_len, seen_len) = {
                let guard = worker
                    .burst_prewarm
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                (
                    guard.inflight_workers,
                    guard.inflight_urls.len(),
                    guard.seen_urls.len(),
                )
            };
            if workers == 0 && inflight_len == 0 {
                assert_eq!(seen_len, 0);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "panicked prewarm worker leaked inflight_workers={workers} or inflight_urls={inflight_len}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        assert!(worker
            .burst_prewarm
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .task_tokens
            .contains_key("task-panic"));
        worker.cancel_task_lookahead("task-panic");
        assert!(!worker
            .burst_prewarm
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .task_tokens
            .contains_key("task-panic"));
    }

    #[test]
    fn burst_prewarm_coordinator_basic_auth_and_urs_302_do_not_pollute_seen_urls_or_already_warm() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let redirect_to_urs = Arc::new(AtomicBool::new(true));
        let burst_hits = Arc::new(AtomicUsize::new(0));
        let saw_cookie = Arc::new(AtomicBool::new(false));
        let leaked_basic = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let redirect_srv = Arc::clone(&redirect_to_urs);
        let hits_srv = Arc::clone(&burst_hits);
        let cookie_srv = Arc::clone(&saw_cookie);
        let leaked_srv = Arc::clone(&leaked_basic);
        let stop_srv = Arc::clone(&stop);
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !stop_srv.load(Ordering::Acquire) && Instant::now() < deadline {
                let stream = match listener.accept() {
                    Ok((s, _)) => s,
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let mut reader = BufReader::new(stream);
                let mut lines = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    lines.push(line);
                }
                if lines.is_empty() {
                    continue;
                }
                let req_line = &lines[0];
                let mut out = reader.into_inner();
                if req_line.starts_with("POST /token ") {
                    let body = br#"{"access_token":"fixture-edl-token"}"#;
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = out.write_all(hdr.as_bytes());
                    let _ = out.write_all(body);
                } else if req_line.starts_with("GET /authorize ") {
                    let _ = out.write_all(
                        b"HTTP/1.1 200 OK\r\nSet-Cookie: asf-urs=fixture-session; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                } else if req_line.starts_with("GET /burst-item.tiff ") {
                    for h in &lines[1..] {
                        let lower = h.to_ascii_lowercase();
                        if lower.contains("cookie: asf-urs=fixture-session") {
                            cookie_srv.store(true, Ordering::Release);
                        }
                        if lower.starts_with("authorization: basic") {
                            leaked_srv.store(true, Ordering::Release);
                        }
                    }
                    hits_srv.fetch_add(1, Ordering::AcqRel);
                    if redirect_srv.load(Ordering::Acquire) {
                        let _ = out.write_all(
                            b"HTTP/1.1 302 Found\r\nLocation: https://urs.earthdata.nasa.gov/oauth/authorize?splash=false&client_id=BO_n7nTIlMljdvU6kRRB3g&response_type=code&redirect_uri=https://auth.asf.alaska.edu/login\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else {
                        let _ = out.write_all(
                            b"HTTP/1.1 202 Accepted\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
                let _ = out.flush();
            }
        });

        let worker = ProductionDownloadWorker::new(TransferOptions {
            max_attempts: 1,
            backoff: Duration::from_millis(10),
            timeout: Duration::from_secs(3),
            chunk_size: 64 * 1024,
            max_accepted_polls: 2,
            accepted_poll_timeout: Duration::from_secs(2),
        })
        .expect("production worker");
        let endpoints = crate::BurstAuthEndpoints::new(
            format!("http://{addr}/token"),
            format!("http://{addr}/authorize"),
            format!("http://{addr}/"),
        )
        .expect("endpoints");
        {
            let mut guard = worker.burst_prewarm.state.lock().unwrap();
            guard.pacing = Duration::from_millis(2);
            guard.allow_loopback_for_test = true;
            guard.test_burst_endpoints = Some(endpoints);
            guard.test_auth_factory = Some(Arc::new(|| {
                Some(TransferAuth::basic("fixture-user", "fixture-pass").unwrap())
            }));
        }

        let item_url = format!("http://{addr}/burst-item.tiff");
        let queue = vec![build_burst_prewarm_work_for_test(
            "task-basic-urs",
            "item-urs",
            &item_url,
        )];

        // Pass 1: 302 -> URS login must NOT mark AlreadyWarm and must NOT insert into seen_urls.
        worker.dispatch_burst_lookahead("task-basic-urs", &queue);
        let deadline = Instant::now() + Duration::from_secs(3);
        while burst_hits.load(Ordering::Acquire) < 1
            || worker.burst_prewarm.state.lock().unwrap().inflight_workers > 0
        {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for URS 302 prewarm"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_cookie.load(Ordering::Acquire));
        assert!(!leaked_basic.load(Ordering::Acquire));
        {
            let guard = worker.burst_prewarm.state.lock().unwrap();
            assert_eq!(guard.stats.already_warm_count, 0);
            assert_eq!(guard.stats.triggered_count, 0);
            assert!(
                !guard.seen_urls.contains(&item_url),
                "302 -> URS must never pollute seen_urls"
            );
        }

        // Pass 2: once session works (202 Accepted), the unpolluted URL is retried and marked warm/triggered.
        redirect_to_urs.store(false, Ordering::Release);
        worker.dispatch_burst_lookahead("task-basic-urs", &queue);
        let deadline2 = Instant::now() + Duration::from_secs(3);
        while worker.burst_prewarm_stats().triggered_count < 1 {
            assert!(
                Instant::now() < deadline2,
                "timed out waiting for retry after AuthRequired"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(worker
            .burst_prewarm
            .state
            .lock()
            .unwrap()
            .seen_urls
            .contains(&item_url));

        worker.cancel_task_lookahead("task-basic-urs");
        stop.store(true, Ordering::Release);
        let _ = server.join();
    }

    #[test]
    fn publish_transfer_update_preparing_retry_calls_exit_verifying() {
        let worker = ProductionDownloadWorker::new(TransferOptions::default()).unwrap();
        let control = WorkerControl::default();
        let entered = Arc::new(AtomicUsize::new(0));
        let exited = Arc::new(AtomicUsize::new(0));
        let entered_cb = Arc::clone(&entered);
        let exited_cb = Arc::clone(&exited);
        control.set_on_enter_verifying(Arc::new(move || {
            entered_cb.fetch_add(1, Ordering::SeqCst);
        }));
        control.set_on_exit_verifying(Arc::new(move || {
            exited_cb.fetch_add(1, Ordering::SeqCst);
        }));

        let mut progress = |_| {};
        worker.publish_transfer_update(
            "task-retry",
            "item-retry",
            &control,
            TransferUpdate::EnterVerifying { attempt: 1 },
            &mut progress,
        );
        assert!(control.is_verifying());
        assert_eq!(entered.load(Ordering::SeqCst), 1);
        assert_eq!(exited.load(Ordering::SeqCst), 0);

        worker.publish_transfer_update(
            "task-retry",
            "item-retry",
            &control,
            TransferUpdate::PreparingRetry { attempt: 2 },
            &mut progress,
        );
        assert!(
            !control.is_verifying(),
            "PreparingRetry must exit verifying so verify slots never leak"
        );
        assert_eq!(exited.load(Ordering::SeqCst), 1);

        // Idempotent when called again while not verifying.
        worker.publish_transfer_update(
            "task-retry",
            "item-retry",
            &control,
            TransferUpdate::PreparingRetry { attempt: 3 },
            &mut progress,
        );
        assert_eq!(exited.load(Ordering::SeqCst), 1);
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn nisar_v2_unwind_user_cancel_upgrades_interrupted_and_reclaims_workspace() {
        let temp_root = std::env::temp_dir().join(format!(
            "insar-nisar-v2-unwind-cancel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let output_root = temp_root.join("out");
        std::fs::create_dir_all(&output_root).unwrap();

        let make_result = |outcome: DownloadOutcome| insar_core::DownloadItemResult {
            task_id: "task-unwind".to_owned(),
            item_id: "item-unwind".to_owned(),
            outcome,
            destination: output_root.clone(),
            bytes_written: 0,
            attempt_count: 1,
            failure: None,
            finished_at: "2026-12-30T00:00:00Z".to_owned(),
        };

        // Case 1: Pause/shutdown froze outcome as Interrupted inside the body,
        // then explicit user Cancel arrived while workspace handles unwound.
        // Outcome must upgrade to Cancelled and reclaim the unlocked workspace.
        let ws_cancel = output_root
            .join(".nisar-subset-v2-recovery")
            .join("item-cancel");
        {
            let ws = crate::Hdf5RangeWorkspaceV1::new(ws_cancel.clone()).unwrap();
            std::fs::write(ws.part_path(), b"partial").unwrap();
        }
        assert!(ws_cancel.join("ranges.part").is_file());
        let cancel_control = WorkerControl::default();
        cancel_control.set_paused_for_test(true);
        cancel_control.cancel_for_test();
        let mut cancel_result = make_result(DownloadOutcome::Interrupted);
        super::finalize_nisar_subset_v2_outcome_and_cleanup(
            &mut cancel_result,
            &cancel_control,
            &ws_cancel,
            &output_root,
        );
        assert_eq!(cancel_result.outcome, DownloadOutcome::Cancelled);
        assert!(
            !ws_cancel.exists(),
            "explicit user cancel during unwind must upgrade Interrupted to Cancelled and reclaim workspace"
        );

        // Case 2: Non-destructive shutdown stop must keep Interrupted and preserve workspace.
        let ws_shutdown = output_root
            .join(".nisar-subset-v2-recovery")
            .join("item-shutdown");
        {
            let ws = crate::Hdf5RangeWorkspaceV1::new(ws_shutdown.clone()).unwrap();
            std::fs::write(ws.part_path(), b"partial").unwrap();
        }
        assert!(ws_shutdown.join("ranges.part").is_file());
        let shutdown_control = WorkerControl::default();
        shutdown_control.stop_preserving_recovery();
        let mut shutdown_result = make_result(DownloadOutcome::Interrupted);
        super::finalize_nisar_subset_v2_outcome_and_cleanup(
            &mut shutdown_result,
            &shutdown_control,
            &ws_shutdown,
            &output_root,
        );
        assert_eq!(shutdown_result.outcome, DownloadOutcome::Interrupted);
        assert!(
            ws_shutdown.join("ranges.part").is_file(),
            "non-destructive shutdown must preserve recovery workspace on disk"
        );

        let _ = std::fs::remove_dir_all(&temp_root);
    }
}
