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
  "NISAR_GSLC_BACKEND_UNAVAILABLE",
] as const;

export const NISAR_GSLC_ALL_ERROR_CODES = [
  ...NISAR_GSLC_ERROR_CODES,
  ...NISAR_GSLC_EXTRACTOR_ERROR_CODES,
  ...NISAR_GSLC_IPC_ERROR_CODES,
] as const;

export const NISAR_GSLC_UNWRAPPER_BACKENDS = [
  "rust_mcf_tile",
  "snaphu_tile",
  "isce3_icu_tile",
] as const;

export const NISAR_GSLC_RAM_BUDGET_PRESETS_MB = [1024, 2048, 4096, 8192] as const;

export const NISAR_GSLC_STREAMING_DEFAULTS = {
  streaming_mode: false,
  tile_size: 2048,
  tile_overlap: 128,
  ram_budget_mb: 2048,
  unwrapper_backend: "rust_mcf_tile" as NisarGslcUnwrapperBackend,
  auto_streaming_pixel_threshold: 64_000_000,
} as const;

export type NisarGslcErrorCode = (typeof NISAR_GSLC_ERROR_CODES)[number];
export type NisarGslcExtractorErrorCode = (typeof NISAR_GSLC_EXTRACTOR_ERROR_CODES)[number];
export type NisarGslcIpcErrorCode = (typeof NISAR_GSLC_IPC_ERROR_CODES)[number];
export type NisarGslcAllErrorCode = (typeof NISAR_GSLC_ALL_ERROR_CODES)[number];
export type NisarGslcFrequency = "A" | "B";
export type NisarGslcPolarization = "HH" | "VV";
export type NisarGslcUnwrapMethod = "mcf" | "quality_guided";
export type NisarGslcUnwrapperBackend = (typeof NISAR_GSLC_UNWRAPPER_BACKENDS)[number];
export type NisarGslcBboxWgs84 = [number, number, number, number];

export interface NisarGslcStreamingOptions {
  streaming_mode?: boolean;
  tile_size?: number;
  tile_overlap?: number;
  ram_budget_mb?: number;
  unwrapper_backend?: NisarGslcUnwrapperBackend;
}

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

export interface NisarGslcPairRequest
  extends NisarGslcPreflightRequest,
    NisarGslcStreamingOptions {
  multilook_x?: number;
  multilook_y?: number;
  goldstein_enabled?: boolean;
  goldstein_alpha?: number;
  unwrap_method?: NisarGslcUnwrapMethod;
  coherence_threshold?: number;
  min_component_pixels?: number;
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
  streaming_mode?: boolean;
  tile_grid?: [number, number];
  tile_size?: number;
  tile_overlap?: number;
  unwrapper_backend?: string;
  seam_closure_loops_checked?: number;
  seam_closure_residuals?: number;
  seam_max_phase_jump_rad?: number;
  tiles_resumed?: number;
  peak_rss_mb?: number | null;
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

export interface NisarGslcSbasRequest extends NisarGslcStreamingOptions {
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
  goldstein_alpha?: number;
  unwrap_method?: NisarGslcUnwrapMethod;
  coherence_threshold?: number;
  min_component_pixels?: number;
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

let nisarGslcTestTransport: NisarGslcTransport | null = null;

export function setNisarGslcTestTransportForTests(transport: NisarGslcTransport | null): void {
  nisarGslcTestTransport = transport;
}

export function hasNisarGslcTestTransportForTests(): boolean {
  return nisarGslcTestTransport !== null;
}

export function isNisarGslcH5Path(path?: string | null): boolean {
  if (typeof path !== "string") return false;
  return /\.h(?:df)?5$/i.test(path.trim());
}

export function isTauriDesktopHost(): boolean {
  const internals = readTauriInternals();
  return Boolean(internals && typeof internals.invoke === "function");
}

async function resolveTransport(transport?: NisarGslcTransport): Promise<NisarGslcTransport> {
  if (transport) return transport;
  if (nisarGslcTestTransport) return nisarGslcTestTransport;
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

const UNWRAPPER_BACKEND_SET: ReadonlySet<string> = new Set(NISAR_GSLC_UNWRAPPER_BACKENDS);

export function computeTiledUnwrapWorkerCount(
  ramBudgetMb: number,
  cpuCount = 8,
): number {
  const safeBudget = Number.isFinite(ramBudgetMb) ? Math.max(512, ramBudgetMb) : 2048;
  const safeCpus = Number.isFinite(cpuCount) ? Math.max(1, Math.floor(cpuCount)) : 1;
  const byBudget = Math.max(1, Math.floor(safeBudget / 512));
  return Math.min(safeCpus, byBudget);
}

export function assertValidStreamingOptions(options: NisarGslcStreamingOptions): void {
  const effectiveTileSize = options.tile_size ?? NISAR_GSLC_STREAMING_DEFAULTS.tile_size;
  if (options.tile_size !== undefined) {
    if (
      !Number.isInteger(options.tile_size) ||
      options.tile_size < 512 ||
      options.tile_size > 4096
    ) {
      throw new Error(
        "NISAR_GSLC_INVALID_INPUT: tile_size must be an integer between 512 and 4096.",
      );
    }
  }
  if (options.tile_overlap !== undefined) {
    if (
      !Number.isInteger(options.tile_overlap) ||
      options.tile_overlap < 16 ||
      options.tile_overlap * 2 >= effectiveTileSize
    ) {
      throw new Error(
        "NISAR_GSLC_INVALID_INPUT: tile_overlap must be >= 16 and satisfy 2 * tile_overlap < tile_size.",
      );
    }
  }
  if (options.ram_budget_mb !== undefined) {
    if (!Number.isInteger(options.ram_budget_mb) || options.ram_budget_mb < 512) {
      throw new Error(
        "NISAR_GSLC_INVALID_INPUT: ram_budget_mb must be an integer >= 512 MB.",
      );
    }
  }
  if (
    options.unwrapper_backend !== undefined &&
    !UNWRAPPER_BACKEND_SET.has(options.unwrapper_backend)
  ) {
    throw new Error(
      "NISAR_GSLC_INVALID_INPUT: unwrapper_backend must be 'rust_mcf_tile', 'snaphu_tile', or 'isce3_icu_tile'.",
    );
  }
}

export async function runNisarGslcPair(
  request: NisarGslcPairRequest,
  transport?: NisarGslcTransport,
): Promise<NisarGslcPairResponse> {
  assertValidCommonFields(request.frequency, request.polarization, request.aoi_wgs84_bbox);
  assertValidStreamingOptions(request);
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
  assertValidStreamingOptions(request);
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

export const subscribeNisarGslcProgress = listenNisarGslcProgress;
