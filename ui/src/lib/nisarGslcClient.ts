/**
 * Typed frontend client for NISAR L2 GSLC local interferometry IPC commands
 * (`preflight_nisar_gslc_pair`, `run_nisar_gslc_pair`, `run_nisar_gslc_sbas`,
 * `cancel_nisar_gslc_job`) and `insar:nisar-gslc-progress` streaming events.
 */

export const NISAR_GSLC_PROGRESS_EVENT = "insar:nisar-gslc-progress" as const;

export const NISAR_GSLC_ERROR_CODES = [
  "NISAR_GSLC_CRS_MISMATCH",
  "NISAR_GSLC_SPACING_MISMATCH",
  "NISAR_GSLC_ORIGIN_MISALIGNED",
  "NISAR_GSLC_LOW_OVERLAP",
  "NISAR_GSLC_POL_UNSUPPORTED",
  "NISAR_GSLC_PASS_OR_FREQ_MISMATCH",
] as const;

export const NISAR_GSLC_EXTRACTOR_ERROR_CODES = [
  "NISAR_GSLC_INVALID_AOI",
  "NISAR_GSLC_MISSING_DATASET",
  "NISAR_GSLC_OOM_GUARD",
] as const;

export const NISAR_GSLC_IPC_ERROR_CODES = [
  "NISAR_GSLC_CANCELLED",
  "NISAR_GSLC_BUSY",
  "NISAR_GSLC_TIMEOUT",
  "NISAR_GSLC_PYTHON_NOT_FOUND",
  "NISAR_GSLC_ZERO_BASELINE",
  "NISAR_GSLC_INVALID_INPUT",
  "NISAR_GSLC_UNSAFE_PATH",
  "NISAR_GSLC_INVALID_META",
  "NISAR_GSLC_RUN_FAILED",
] as const;

export const NISAR_GSLC_ALL_ERROR_CODES = [
  ...NISAR_GSLC_ERROR_CODES,
  ...NISAR_GSLC_EXTRACTOR_ERROR_CODES,
  ...NISAR_GSLC_IPC_ERROR_CODES,
] as const;

export type NisarGslcErrorCode = (typeof NISAR_GSLC_ERROR_CODES)[number];
export type NisarGslcExtractorErrorCode = (typeof NISAR_GSLC_EXTRACTOR_ERROR_CODES)[number];
export type NisarGslcIpcErrorCode = (typeof NISAR_GSLC_IPC_ERROR_CODES)[number];
export type NisarGslcAllErrorCode = (typeof NISAR_GSLC_ALL_ERROR_CODES)[number];
export type NisarGslcFrequency = "A" | "B";
export type NisarGslcPolarization = "HH" | "VV";
export type NisarGslcUnwrapMethod = "mcf" | "quality_guided";
export type NisarGslcBboxWgs84 = [number, number, number, number];

export type NisarGslcProgressStage =
  | "extract_h5"
  | "validate_grid"
  | "interferogram"
  | "goldstein"
  | "unwrap"
  | "export_geotiff"
  | "done";

export interface NisarGslcPreflightRequest {
  project_id?: string;
  root_dir?: string;
  master_h5: string;
  secondary_h5: string;
  frequency: NisarGslcFrequency;
  polarization: NisarGslcPolarization;
  aoi_wgs84_bbox?: NisarGslcBboxWgs84;
  conda_env_path?: string;
}

export interface NisarGslcPreflightResponse {
  ok: boolean;
  epsg: number;
  dx_m: number;
  dy_m: number;
  wavelength_m: number;
  overlap_width: number;
  overlap_height: number;
  overlap_ratio: number;
  temporal_baseline_days: number;
  pass_direction: string;
  warnings: string[];
}

export interface NisarGslcPairRequest extends NisarGslcPreflightRequest {
  multilook_x?: number;
  multilook_y?: number;
  goldstein_enabled?: boolean;
  unwrap_method?: NisarGslcUnwrapMethod;
  coherence_threshold?: number;
  export_mintpy_compat?: boolean;
}

export interface NisarGslcUnwrapQcReport {
  unwrapper: string;
  unwrap_method: NisarGslcUnwrapMethod | string;
  unwrapped_valid_ratio: number;
  residue_count: number;
  residue_density: number;
  connected_components: number;
  main_component_ratio: number;
  re_wrapped_rmse_rad: number;
  reference_pixel: [number, number];
  reference_latlon: [number, number];
  reference_wrapped_phase_rad: number;
  los_min_mm: number;
  los_max_mm: number;
  los_mean_mm: number;
  los_p98_abs_mm: number;
  los_robust_clip_abs_mm?: number;
}

export interface NisarGslcArtifactEntry {
  relative_path: string;
  size_bytes: number;
  sha256: string;
}

export interface NisarGslcQcReport {
  schema_version: number;
  epsg: number;
  origin_m: [number, number];
  pixel_scale_m: [number, number];
  output_shape: [number, number];
  overlap_ratio: number;
  wavelength_m: number;
  pass_direction: string;
  frequency: NisarGslcFrequency | string;
  polarization: NisarGslcPolarization | string;
  master_date: string;
  secondary_date: string;
  temporal_baseline_days: number;
  wgs84_bbox: NisarGslcBboxWgs84;
  valid_pixel_ratio: number;
  mean_coherence: number;
  goldstein_mean_alpha: number;
  unwrap_qc: NisarGslcUnwrapQcReport;
  mintpy_pair_stem?: string | null;
  warnings: string[];
  total_elapsed_ms: number;
  artifacts: NisarGslcArtifactEntry[];
}

export interface NisarGslcPairResponse {
  output_dir: string;
  mintpy_pair_dir?: string;
  qc_report: NisarGslcQcReport;
  map_overlay_los_3857_data_url?: string;
  map_overlay_phase_3857_data_url?: string;
  map_overlay_coh_3857_data_url?: string;
  wgs84_bbox: NisarGslcBboxWgs84;
}

export interface NisarGslcSbasRequest {
  project_id?: string;
  root_dir?: string;
  epoch_h5_paths: string[];
  frequency: NisarGslcFrequency;
  polarization: NisarGslcPolarization;
  aoi_wgs84_bbox?: NisarGslcBboxWgs84;
  conda_env_path?: string;
  max_temporal_baseline_days?: number;
  k_nearest?: number;
  multilook_x?: number;
  multilook_y?: number;
  goldstein_enabled?: boolean;
  unwrap_method?: NisarGslcUnwrapMethod;
  coherence_threshold?: number;
  resume_skip_valid?: boolean;
}

export interface NisarGslcSbasResponse {
  output_dir: string;
  pair_count: number;
  completed_pairs: number;
  resumed_pairs: number;
  mintpy_ready_dir: string;
  warnings: string[];
}

export interface NisarGslcCancelRequest {
  project_id?: string;
  root_dir?: string;
}

export interface NisarGslcCancelResponse {
  cancelled: boolean;
}

export interface NisarGslcProgressEvent {
  stage: NisarGslcProgressStage;
  progress?: number;
  message?: string;
  pair_stem?: string;
  completed_pairs?: number;
  total_pairs?: number;
}

export interface NisarGslcTransport {
  invoke: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
  listen?: <T = unknown>(
    event: string,
    handler: (payload: T) => void,
  ) => Promise<() => void>;
}

const GRID_ERROR_CODE_SET: ReadonlySet<string> = new Set(NISAR_GSLC_ERROR_CODES);
const ALL_ERROR_CODE_SET: ReadonlySet<string> = new Set(NISAR_GSLC_ALL_ERROR_CODES);

export function isNisarGslcErrorCode(value: unknown): value is NisarGslcErrorCode {
  return typeof value === "string" && GRID_ERROR_CODE_SET.has(value);
}

export function isNisarGslcAllErrorCode(value: unknown): value is NisarGslcAllErrorCode {
  return typeof value === "string" && ALL_ERROR_CODE_SET.has(value);
}

export function extractNisarGslcErrorCode(error: unknown): NisarGslcAllErrorCode | null {
  if (isNisarGslcAllErrorCode(error)) return error;
  if (error && typeof error === "object") {
    const rec = error as Record<string, unknown>;
    if (isNisarGslcAllErrorCode(rec.code)) return rec.code;
    if (isNisarGslcAllErrorCode(rec.error_code)) return rec.error_code;
    for (const field of [rec.context, rec.message]) {
      if (typeof field === "string") {
        for (const code of NISAR_GSLC_ALL_ERROR_CODES) {
          if (field.includes(code)) return code;
        }
      }
    }
  }
  if (typeof error === "string") {
    for (const code of NISAR_GSLC_ALL_ERROR_CODES) {
      if (error.includes(code)) return code;
    }
  }
  return null;
}

function readTauriInternals(): Record<string, unknown> | null {
  const g = globalThis as unknown as { window?: Record<string, unknown> };
  const internals = g.window?.__TAURI_INTERNALS__;
  if (!internals || typeof internals !== "object") return null;
  return internals as Record<string, unknown>;
}

export function isTauriDesktopHost(): boolean {
  const internals = readTauriInternals();
  return Boolean(internals && typeof internals.invoke === "function");
}

async function resolveTransport(transport?: NisarGslcTransport): Promise<NisarGslcTransport> {
  if (transport) return transport;
  if (!isTauriDesktopHost()) {
    throw new Error("TAURI_DESKTOP_HOST_UNAVAILABLE: NISAR GSLC IPC requires the EOStage desktop host.");
  }
  const core = await import("@tauri-apps/api/core");
  const event = await import("@tauri-apps/api/event");
  return {
    invoke: <T = unknown>(command: string, args?: Record<string, unknown>) =>
      core.invoke<T>(command, args),
    listen: async <T = unknown>(eventName: string, handler: (payload: T) => void) => {
      const unlisten = await event.listen<T>(eventName, (ev) => handler(ev.payload));
      return () => {
        unlisten();
      };
    },
  };
}

function assertValidCommonFields(
  frequency: string,
  polarization: string,
  aoi?: NisarGslcBboxWgs84,
): void {
  if (frequency !== "A" && frequency !== "B") {
    throw new Error("NISAR_GSLC_PASS_OR_FREQ_MISMATCH: frequency must be 'A' or 'B'.");
  }
  if (polarization !== "HH" && polarization !== "VV") {
    throw new Error("NISAR_GSLC_POL_UNSUPPORTED: only co-pol 'HH' or 'VV' is supported.");
  }
  if (aoi !== undefined) {
    if (
      !Array.isArray(aoi) ||
      aoi.length !== 4 ||
      !aoi.every((n) => typeof n === "number" && Number.isFinite(n)) ||
      aoi[0] < -180 ||
      aoi[2] > 180 ||
      aoi[1] < -90 ||
      aoi[3] > 90 ||
      aoi[0] >= aoi[2] ||
      aoi[1] >= aoi[3]
    ) {
      throw new Error(
        "NISAR_GSLC_INVALID_AOI: aoi_wgs84_bbox must satisfy -180 <= west < east <= 180 and -90 <= south < north <= 90.",
      );
    }
  }
}

export async function preflightNisarGslcPair(
  request: NisarGslcPreflightRequest,
  transport?: NisarGslcTransport,
): Promise<NisarGslcPreflightResponse> {
  assertValidCommonFields(request.frequency, request.polarization, request.aoi_wgs84_bbox);
  if (!request.master_h5.trim() || !request.secondary_h5.trim()) {
    throw new Error("master_h5 and secondary_h5 must be non-empty paths.");
  }
  const client = await resolveTransport(transport);
  return client.invoke<NisarGslcPreflightResponse>("preflight_nisar_gslc_pair", { request });
}

export async function runNisarGslcPair(
  request: NisarGslcPairRequest,
  transport?: NisarGslcTransport,
): Promise<NisarGslcPairResponse> {
  assertValidCommonFields(request.frequency, request.polarization, request.aoi_wgs84_bbox);
  if (!request.master_h5.trim() || !request.secondary_h5.trim()) {
    throw new Error("master_h5 and secondary_h5 must be non-empty paths.");
  }
  const client = await resolveTransport(transport);
  return client.invoke<NisarGslcPairResponse>("run_nisar_gslc_pair", { request });
}

export async function runNisarGslcSbas(
  request: NisarGslcSbasRequest,
  transport?: NisarGslcTransport,
): Promise<NisarGslcSbasResponse> {
  assertValidCommonFields(request.frequency, request.polarization, request.aoi_wgs84_bbox);
  if (
    !Array.isArray(request.epoch_h5_paths) ||
    request.epoch_h5_paths.length < 2 ||
    request.epoch_h5_paths.some((p) => typeof p !== "string" || !p.trim())
  ) {
    throw new Error(
      "epoch_h5_paths must contain at least 2 non-empty NISAR L2 GSLC HDF5 paths.",
    );
  }
  const client = await resolveTransport(transport);
  return client.invoke<NisarGslcSbasResponse>("run_nisar_gslc_sbas", { request });
}

export async function cancelNisarGslcJob(
  request: NisarGslcCancelRequest,
  transport?: NisarGslcTransport,
): Promise<NisarGslcCancelResponse> {
  const client = await resolveTransport(transport);
  return client.invoke<NisarGslcCancelResponse>("cancel_nisar_gslc_job", { request });
}

export async function listenNisarGslcProgress(
  handler: (event: NisarGslcProgressEvent) => void,
  transport?: NisarGslcTransport,
): Promise<() => void> {
  const client = await resolveTransport(transport);
  if (typeof client.listen !== "function") {
    throw new Error("TAURI_DESKTOP_HOST_UNAVAILABLE: event listener bridge is unavailable.");
  }
  let disposed = false;
  const rawUnlisten = await client.listen<NisarGslcProgressEvent>(
    NISAR_GSLC_PROGRESS_EVENT,
    (payload) => {
      if (!disposed) {
        handler(payload);
      }
    },
  );
  return () => {
    if (disposed) return;
    disposed = true;
    rawUnlisten();
  };
}
