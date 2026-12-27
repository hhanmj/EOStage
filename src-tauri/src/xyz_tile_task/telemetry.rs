//! Tile-level progress telemetry (`TileDownloadProgress`) and 2 Hz throttled
//! emitter bridging background tile workers to Download Center and host UI.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use insar_application_service::ApplicationService;
use serde::{Deserialize, Serialize};

use crate::xyz_tile_task::spec::XYZ_TILE_TASK_DATASET;

pub const XYZ_TILE_PROGRESS_EVENT: &str = "eostage://xyz-tile-progress";
const EMIT_MIN_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TileDownloadPhase {
    Planning,
    Downloading,
    Packaging,
    Completed,
    Paused,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TileDownloadProgress {
    pub task_id: String,
    pub completed_tiles: u64,
    pub total_tiles: u64,
    pub failed_tiles: u64,
    pub skipped_tiles: u64,
    pub bytes_downloaded: u64,
    pub speed_bps: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eta_seconds: Option<u64>,
    pub phase: TileDownloadPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

pub type ProgressSink = Arc<dyn Fn(&TileDownloadProgress) + Send + Sync>;

struct EmitterState {
    last_emit_at: Option<Instant>,
    first_active_at: Option<Instant>,
    last_bytes: u64,
    last_speed_bps: f64,
    phase: TileDownloadPhase,
}

pub struct TileProgressTracker {
    task_id: String,
    item_id: String,
    total_tiles: AtomicU64,
    completed_tiles: AtomicU64,
    failed_tiles: AtomicU64,
    skipped_tiles: AtomicU64,
    bytes_downloaded: AtomicU64,
    estimated_total_bytes: AtomicU64,
    state: Mutex<EmitterState>,
    service: Option<Arc<ApplicationService>>,
    sink: Option<ProgressSink>,
}

impl TileProgressTracker {
    pub fn new(
        task_id: String,
        item_id: String,
        total_tiles: u64,
        estimated_total_bytes: u64,
        service: Option<Arc<ApplicationService>>,
        sink: Option<ProgressSink>,
    ) -> Self {
        Self {
            task_id,
            item_id,
            total_tiles: AtomicU64::new(total_tiles),
            completed_tiles: AtomicU64::new(0),
            failed_tiles: AtomicU64::new(0),
            skipped_tiles: AtomicU64::new(0),
            bytes_downloaded: AtomicU64::new(0),
            estimated_total_bytes: AtomicU64::new(estimated_total_bytes.max(1)),
            state: Mutex::new(EmitterState {
                last_emit_at: None,
                first_active_at: None,
                last_bytes: 0,
                last_speed_bps: 0.0,
                phase: TileDownloadPhase::Planning,
            }),
            service,
            sink,
        }
    }

    pub fn set_total_tiles(&self, total: u64, estimated_bytes: u64) {
        self.total_tiles.store(total, Ordering::Release);
        self.estimated_total_bytes
            .store(estimated_bytes.max(1), Ordering::Release);
    }

    pub fn record_completed(&self, bytes: u64) {
        self.completed_tiles.fetch_add(1, Ordering::AcqRel);
        self.bytes_downloaded.fetch_add(bytes, Ordering::AcqRel);
        {
            let mut st = match self.state.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if st.first_active_at.is_none() {
                st.first_active_at = Some(Instant::now());
            }
        }
        self.maybe_emit(false, None, None);
    }

    pub fn record_skipped(&self) {
        self.skipped_tiles.fetch_add(1, Ordering::AcqRel);
        self.maybe_emit(false, None, None);
    }

    pub fn record_failed(&self) {
        self.failed_tiles.fetch_add(1, Ordering::AcqRel);
        self.maybe_emit(false, None, None);
    }

    pub fn set_phase(&self, phase: TileDownloadPhase, message: Option<String>) {
        self.maybe_emit(true, Some(phase), message);
    }

    pub fn snapshot(&self) -> TileDownloadProgress {
        let state = match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        self.build_progress(
            state.phase,
            state.last_speed_bps,
            state.first_active_at,
            None,
        )
    }

    fn build_progress(
        &self,
        phase: TileDownloadPhase,
        speed_bps: f64,
        first_active_at: Option<Instant>,
        message: Option<String>,
    ) -> TileDownloadProgress {
        let completed_tiles = self.completed_tiles.load(Ordering::Acquire);
        let failed_tiles = self.failed_tiles.load(Ordering::Acquire);
        let skipped_tiles = self.skipped_tiles.load(Ordering::Acquire);
        let total_tiles = self.total_tiles.load(Ordering::Acquire);
        let bytes_downloaded = self.bytes_downloaded.load(Ordering::Acquire);

        let processed = completed_tiles
            .saturating_add(failed_tiles)
            .saturating_add(skipped_tiles);
        let remaining = total_tiles.saturating_sub(processed);
        let eta_seconds = if phase == TileDownloadPhase::Downloading && remaining > 0 {
            let elapsed_secs = first_active_at.map_or(0.0, |t| t.elapsed().as_secs_f64());
            if completed_tiles > 0 && elapsed_secs > 0.25 {
                let tiles_per_sec = (completed_tiles as f64) / elapsed_secs;
                if tiles_per_sec > 0.0 {
                    Some(((remaining as f64) / tiles_per_sec).ceil() as u64)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        TileDownloadProgress {
            task_id: self.task_id.clone(),
            completed_tiles,
            total_tiles,
            failed_tiles,
            skipped_tiles,
            bytes_downloaded,
            speed_bps: if phase == TileDownloadPhase::Downloading {
                speed_bps
            } else {
                0.0
            },
            eta_seconds,
            phase,
            message,
        }
    }

    fn maybe_emit(
        &self,
        force: bool,
        new_phase: Option<TileDownloadPhase>,
        message: Option<String>,
    ) {
        let now = Instant::now();
        let bytes_now = self.bytes_downloaded.load(Ordering::Acquire);
        let progress = {
            let mut st = match self.state.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some(p) = new_phase {
                st.phase = p;
            }
            let due = force
                || st
                    .last_emit_at
                    .map(|prev| now.duration_since(prev) >= EMIT_MIN_INTERVAL)
                    .unwrap_or(true);
            if !due {
                return;
            }
            let speed_bps = if st.phase == TileDownloadPhase::Downloading {
                match st.last_emit_at {
                    Some(prev) => {
                        let dt = now.duration_since(prev).as_secs_f64();
                        if dt > 0.05 {
                            let delta_bytes = bytes_now.saturating_sub(st.last_bytes);
                            let instant_rate = (delta_bytes as f64) / dt;
                            if st.last_speed_bps > 0.0 {
                                0.65 * instant_rate + 0.35 * st.last_speed_bps
                            } else {
                                instant_rate
                            }
                        } else {
                            st.last_speed_bps
                        }
                    }
                    None => 0.0,
                }
            } else {
                0.0
            };
            st.last_emit_at = Some(now);
            st.last_bytes = bytes_now;
            st.last_speed_bps = speed_bps;
            self.build_progress(st.phase, speed_bps, st.first_active_at, message)
        };

        if let Some(ref service) = self.service {
            // Project tile progress onto byte progress so Download Center's
            // existing progress bar reflects smooth completion cleanly without
            // requiring any SQLite schema migration. Exclude `failed_tiles` so
            // failing transfers never falsely report 100% progress.
            let est_total = self.estimated_total_bytes.load(Ordering::Acquire);
            let done_tiles = progress
                .completed_tiles
                .saturating_add(progress.skipped_tiles);
            let reported_total = est_total.max(progress.bytes_downloaded.saturating_add(1));
            let reported_bytes = if progress.total_tiles > 0 {
                let ratio =
                    (done_tiles.min(progress.total_tiles) as f64) / (progress.total_tiles as f64);
                let projected = (ratio * (reported_total as f64)).round() as u64;
                projected.max(progress.bytes_downloaded).min(reported_total)
            } else {
                progress.bytes_downloaded
            };
            service.report_pending_external_download_progress(
                XYZ_TILE_TASK_DATASET,
                &self.task_id,
                &self.item_id,
                reported_bytes,
                Some(reported_total),
                progress.speed_bps,
            );
        }

        if let Some(ref sink) = self.sink {
            sink(&progress);
        }
    }
}
