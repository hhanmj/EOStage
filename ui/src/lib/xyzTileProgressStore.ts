/**
 * Lightweight 2 Hz live progress store for async XYZ / Wayback tile download tasks.
 *
 * Bridges Tauri `"eostage://xyz-tile-progress"` host events (and JSDOM test
 * CustomEvents via `subscribeDesktopHostEvent`) to Download Center task cards
 * without triggering 2 Hz SQLite polls. Phase transitions (`packaging`,
 * `completed`, `paused`, `cancelled`, `failed`) notify registered overview
 * refresh listeners so SQLite remains authoritative for lifecycle status.
 */

import { useSyncExternalStore } from "react";
import { subscribeDesktopHostEvent } from "./desktopHostEvents.ts";

export type XyzExportFormat =
  | "gtiff"
  | "cog"
  | "png"
  | "jpg"
  | "envi"
  | "vrt"
  | "zip"
  | "raw_folder"
  | "pmtiles"
  | "mbtiles";

export type TiffCompression = "deflate" | "lzw" | "jpeg_75";

export type TileDownloadPhase =
  | "planning"
  | "downloading"
  | "repairing_missing"
  | "rectifying"
  | "stitching"
  | "building_overviews"
  | "packaging"
  | "finalizing"
  | "completed"
  | "paused"
  | "cancelled"
  | "failed";

export interface TileDownloadProgress {
  task_id: string;
  completed_tiles: number;
  total_tiles: number;
  failed_tiles: number;
  skipped_tiles: number;
  bytes_downloaded: number;
  speed_bps: number;
  eta_seconds?: number | null;
  phase: TileDownloadPhase;
  message?: string | null;
  stage_done?: number | null;
  stage_total?: number | null;
  cached_tiles?: number | null;
  repaired_tiles?: number | null;
}

export interface XyzTileTaskSpec {
  source_key: string;
  wayback_release?: string | null;
  custom_url_template?: string | null;
  bbox: [number, number, number, number];
  aoi_polygon_rings?: number[][][] | null;
  aoi_geojson?: unknown;
  zoom_levels: number[];
  export_format: XyzExportFormat;
  output_dir: string;
  output_name?: string | null;
  max_qps?: number | null;
  concurrency?: number | null;
  resume?: boolean;
  custom_headers?: Record<string, string> | null;
  display_name?: string | null;
  compression?: TiffCompression;
  build_pyramids?: boolean;
  output_crs?: string;
  overlay_source?: string | null;
  rectify_gcj02?: boolean;
  coord_sys_override?: "wgs84" | "gcj02";
  grid_split_max_px?: number | null;
  allow_missing_tiles?: boolean;
  date?: string | null;
  repair_missing_only?: boolean;
}

export interface SubmitXyzTileTaskResponse {
  task_id: string;
  revision: number;
  status: string;
  total_tiles: number;
  output_path: string;
  export_format: XyzExportFormat;
  resume_fingerprint: string;
  estimated_bytes?: number;
  requires_native_gis?: boolean;
  progress?: TileDownloadProgress | null;
}

const MAX_PROGRESS_ENTRIES = 256;
const TRANSITION_NOTIFY_PHASES: ReadonlySet<TileDownloadPhase> = new Set([
  "downloading",
  "repairing_missing",
  "rectifying",
  "stitching",
  "building_overviews",
  "packaging",
  "finalizing",
  "completed",
  "paused",
  "cancelled",
  "failed",
]);

const progressByTaskId = new Map<string, TileDownloadProgress>();
const taskListeners = new Map<string, Set<() => void>>();
const globalListeners = new Set<() => void>();
const phaseTransitionListeners = new Set<(progress: TileDownloadProgress) => void>();

let hostUnsubscribe: (() => void) | null = null;
let storeSnapshotVersion = 0;

function notifyTask(taskId: string): void {
  storeSnapshotVersion += 1;
  const listeners = taskListeners.get(taskId);
  if (listeners) {
    for (const cb of listeners) cb();
  }
  for (const cb of globalListeners) cb();
}

function isValidProgressPayload(raw: unknown): raw is TileDownloadProgress {
  if (!raw || typeof raw !== "object") return false;
  const obj = raw as Record<string, unknown>;
  return (
    typeof obj.task_id === "string" &&
    obj.task_id.trim().length > 0 &&
    typeof obj.completed_tiles === "number" &&
    typeof obj.total_tiles === "number" &&
    typeof obj.phase === "string"
  );
}

function enforceBoundedMap(): void {
  while (progressByTaskId.size > MAX_PROGRESS_ENTRIES) {
    const oldestKey = progressByTaskId.keys().next().value;
    if (oldestKey === undefined) break;
    progressByTaskId.delete(oldestKey);
  }
}

export function ingestXyzTileProgress(progress: TileDownloadProgress): void {
  const prev = progressByTaskId.get(progress.task_id);
  const normalized: TileDownloadProgress = {
    task_id: progress.task_id,
    completed_tiles: Math.max(0, Number(progress.completed_tiles) || 0),
    total_tiles: Math.max(0, Number(progress.total_tiles) || 0),
    failed_tiles: Math.max(0, Number(progress.failed_tiles) || 0),
    skipped_tiles: Math.max(0, Number(progress.skipped_tiles) || 0),
    bytes_downloaded: Math.max(0, Number(progress.bytes_downloaded) || 0),
    speed_bps: Number.isFinite(progress.speed_bps) && progress.speed_bps >= 0 ? progress.speed_bps : 0,
    eta_seconds:
      typeof progress.eta_seconds === "number" && Number.isFinite(progress.eta_seconds) && progress.eta_seconds >= 0
        ? Math.ceil(progress.eta_seconds)
        : null,
    phase: progress.phase,
    message: typeof progress.message === "string" && progress.message.trim() ? progress.message.trim() : null,
    stage_done:
      typeof progress.stage_done === "number" && Number.isFinite(progress.stage_done) && progress.stage_done >= 0
        ? Math.floor(progress.stage_done)
        : null,
    stage_total:
      typeof progress.stage_total === "number" && Number.isFinite(progress.stage_total) && progress.stage_total >= 0
        ? Math.floor(progress.stage_total)
        : null,
    cached_tiles:
      typeof progress.cached_tiles === "number" && Number.isFinite(progress.cached_tiles) && progress.cached_tiles >= 0
        ? Math.floor(progress.cached_tiles)
        : 0,
    repaired_tiles:
      typeof progress.repaired_tiles === "number" && Number.isFinite(progress.repaired_tiles) && progress.repaired_tiles >= 0
        ? Math.floor(progress.repaired_tiles)
        : 0,
  };

  if (progressByTaskId.has(normalized.task_id)) {
    progressByTaskId.delete(normalized.task_id);
  }
  progressByTaskId.set(normalized.task_id, normalized);
  enforceBoundedMap();
  notifyTask(normalized.task_id);

  if (prev?.phase !== normalized.phase && TRANSITION_NOTIFY_PHASES.has(normalized.phase)) {
    for (const cb of phaseTransitionListeners) {
      try {
        cb(normalized);
      } catch {
        // Listener errors must never break event ingestion.
      }
    }
  }
}

export function seedXyzTileProgress(progress: TileDownloadProgress | null | undefined): void {
  if (!progress || !isValidProgressPayload(progress)) return;
  // Never overwrite fresher 2 Hz worker events backward to "planning" if the
  // worker thread emitted before the submit IPC response resolved.
  if (progressByTaskId.has(progress.task_id)) return;
  ingestXyzTileProgress(progress);
}

export function getXyzTileProgress(taskId: string | null | undefined): TileDownloadProgress | null {
  if (!taskId) return null;
  return progressByTaskId.get(taskId) ?? null;
}

export function clearXyzTileProgress(taskId: string): void {
  if (progressByTaskId.delete(taskId)) {
    notifyTask(taskId);
  }
}

export function ensureXyzTileProgressHostSubscription(): void {
  if (hostUnsubscribe) return;
  hostUnsubscribe = subscribeDesktopHostEvent<TileDownloadProgress>(
    "eostage://xyz-tile-progress",
    (payload) => {
      if (isValidProgressPayload(payload)) {
        ingestXyzTileProgress(payload);
      }
    },
  );
}

export function subscribeXyzTilePhaseTransition(
  listener: (progress: TileDownloadProgress) => void,
): () => void {
  ensureXyzTileProgressHostSubscription();
  phaseTransitionListeners.add(listener);
  return () => {
    phaseTransitionListeners.delete(listener);
  };
}

export function resetXyzTileProgressStore(): void {
  if (hostUnsubscribe) {
    hostUnsubscribe();
    hostUnsubscribe = null;
  }
  progressByTaskId.clear();
  taskListeners.clear();
  globalListeners.clear();
  phaseTransitionListeners.clear();
  storeSnapshotVersion = 0;
}

export function useXyzTileProgress(taskId: string | null | undefined): TileDownloadProgress | null {
  return useSyncExternalStore(
    (onStoreChange) => {
      if (!taskId) return () => {};
      ensureXyzTileProgressHostSubscription();
      let set = taskListeners.get(taskId);
      if (!set) {
        set = new Set();
        taskListeners.set(taskId, set);
      }
      set.add(onStoreChange);
      return () => {
        set?.delete(onStoreChange);
        if (set && set.size === 0) {
          taskListeners.delete(taskId);
        }
      };
    },
    () => (taskId ? progressByTaskId.get(taskId) ?? null : null),
    () => null,
  );
}

export function useXyzTileProgressVersion(): number {
  return useSyncExternalStore(
    (onStoreChange) => {
      ensureXyzTileProgressHostSubscription();
      globalListeners.add(onStoreChange);
      return () => {
        globalListeners.delete(onStoreChange);
      };
    },
    () => storeSnapshotVersion,
    () => 0,
  );
}

export interface TileProgressViewModel {
  effectivePhase: TileDownloadPhase;
  doneTiles: number;
  totalTiles: number;
  failedTiles: number;
  cachedTiles: number;
  repairedTiles: number;
  stageDone: number | null;
  stageTotal: number | null;
  percent: number | null;
  isIndeterminate: boolean;
  bytesDownloaded: number;
  speedBps: number;
  etaSeconds: number | null;
}

const POST_DOWNLOAD_STAGE_PHASES: ReadonlySet<TileDownloadPhase> = new Set([
  "rectifying",
  "stitching",
  "building_overviews",
  "packaging",
  "finalizing",
]);

/**
 * Reconcile 2 Hz live event telemetry against authoritative SQLite lifecycle status
 * so out-of-order in-flight events never flash a paused/cancelled/completed task
 * back to "downloading".
 */
export function resolveTileProgressViewModel(
  progress: TileDownloadProgress | null,
  taskStatus: string,
): TileProgressViewModel | null {
  if (!progress || progress.total_tiles <= 0) return null;
  const doneTiles = Math.min(
    progress.total_tiles,
    progress.completed_tiles + progress.skipped_tiles,
  );
  let effectivePhase: TileDownloadPhase = progress.phase;
  let effectiveFailedTiles = progress.failed_tiles;
  if (taskStatus === "paused") {
    effectivePhase = "paused";
  } else if (taskStatus === "cancelled" || taskStatus === "interrupted") {
    effectivePhase = "cancelled";
  } else if (taskStatus === "completed") {
    effectivePhase = "completed";
  } else if (taskStatus === "failed") {
    effectivePhase = "failed";
  } else if (
    (taskStatus === "queued" || taskStatus === "running") &&
    (progress.phase === "paused" || progress.phase === "failed" || progress.phase === "cancelled")
  ) {
    // Re-armed task after Resume or Retry: normalize stale previous-run phase
    // until fresh 2 Hz worker telemetry arrives.
    effectivePhase = taskStatus === "queued" ? "planning" : "downloading";
    if (progress.phase === "failed") {
      effectiveFailedTiles = 0;
    }
  }

  const stageDone =
    typeof progress.stage_done === "number" && Number.isFinite(progress.stage_done) && progress.stage_done >= 0
      ? Math.floor(progress.stage_done)
      : null;
  const stageTotal =
    typeof progress.stage_total === "number" && Number.isFinite(progress.stage_total) && progress.stage_total > 0
      ? Math.floor(progress.stage_total)
      : null;
  const hasDeterminateStage = stageDone !== null && stageTotal !== null && stageTotal > 0;

  const isPostDownloadStage =
    POST_DOWNLOAD_STAGE_PHASES.has(effectivePhase) && taskStatus === "running";
  const isPlanning =
    effectivePhase === "planning" &&
    (taskStatus === "running" || taskStatus === "queued") &&
    doneTiles === 0;
  const isRepairing = effectivePhase === "repairing_missing" && taskStatus === "running";

  let percent: number | null;
  let isIndeterminate: boolean;
  if (effectivePhase === "completed") {
    percent = 100;
    isIndeterminate = false;
  } else if (isPostDownloadStage) {
    if (hasDeterminateStage) {
      percent = Math.min(100, Math.round((stageDone / stageTotal) * 1000) / 10);
      isIndeterminate = false;
    } else {
      percent = null;
      isIndeterminate = true;
    }
  } else if (isPlanning) {
    percent = null;
    isIndeterminate = true;
  } else if (isRepairing && hasDeterminateStage) {
    percent = Math.min(100, Math.round((stageDone / stageTotal) * 1000) / 10);
    isIndeterminate = false;
  } else {
    percent = Math.min(100, Math.round((doneTiles / progress.total_tiles) * 1000) / 10);
    isIndeterminate = false;
  }

  const isActiveTransfer =
    taskStatus === "running" &&
    (effectivePhase === "downloading" || effectivePhase === "repairing_missing");

  return {
    effectivePhase,
    doneTiles: effectivePhase === "completed" ? progress.total_tiles : doneTiles,
    totalTiles: progress.total_tiles,
    failedTiles: effectiveFailedTiles,
    cachedTiles: Math.max(0, Number(progress.cached_tiles) || 0),
    repairedTiles: Math.max(0, Number(progress.repaired_tiles) || 0),
    stageDone,
    stageTotal,
    percent,
    isIndeterminate,
    bytesDownloaded: progress.bytes_downloaded,
    speedBps: isActiveTransfer ? progress.speed_bps : 0,
    etaSeconds: isActiveTransfer ? (progress.eta_seconds ?? null) : null,
  };
}

export function formatTileSpeed(speedBps: number): string {
  if (!Number.isFinite(speedBps) || speedBps <= 0) return "0 B/s";
  if (speedBps >= 1024 * 1024 * 1024) return `${(speedBps / (1024 * 1024 * 1024)).toFixed(2)} GB/s`;
  if (speedBps >= 1024 * 1024) return `${(speedBps / (1024 * 1024)).toFixed(1)} MB/s`;
  if (speedBps >= 1024) return `${(speedBps / 1024).toFixed(1)} KB/s`;
  return `${Math.round(speedBps)} B/s`;
}

export function formatTileEtaSeconds(
  etaSeconds: number | null | undefined,
  locale: string = "zh-CN",
): string | null {
  if (typeof etaSeconds !== "number" || !Number.isFinite(etaSeconds) || etaSeconds <= 0) {
    return null;
  }
  const rounded = Math.ceil(etaSeconds);
  const isEn = locale.toLowerCase().startsWith("en");
  const isJa = locale.toLowerCase().startsWith("ja");
  if (rounded < 60) {
    if (isEn) return `~${rounded}s`;
    if (isJa) return `約 ${rounded} 秒`;
    return `约 ${rounded} 秒`;
  }
  const mins = Math.floor(rounded / 60);
  const secs = rounded % 60;
  if (mins < 60) {
    if (isEn) return secs > 0 ? `~${mins}m ${secs}s` : `~${mins}m`;
    if (isJa) return `約 ${mins} 分`;
    return `约 ${mins} 分钟`;
  }
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  if (isEn) return remMins > 0 ? `~${hours}h ${remMins}m` : `~${hours}h`;
  if (isJa) return remMins > 0 ? `約 ${hours} 時間 ${remMins} 分` : `約 ${hours} 時間`;
  return remMins > 0 ? `约 ${hours} 小时 ${remMins} 分钟` : `约 ${hours} 小时`;
}
