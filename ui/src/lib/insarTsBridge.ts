/**
 * Co-sourced Tauri IPC bridge for EOStage v0.2.0 scientific InSAR time-series
 * inspection (`insar_ts_commands.rs` / `contracts/v3/insar-ts-inspection.v1.json`).
 *
 * All coordinate validation, geodesic transect math, OLS fitting, and
 * physical-invariant evaluation execute in the shared Rust engine so the
 * desktop UI and MCP agent tools never diverge.
 */

export type InsarTsFitModel = "linear" | "linear_seasonal" | "linear_step";
export type InsarTsQueryStatus = "ok" | "masked_nodata" | "out_of_bounds";
export type InsarTsAliasingRisk = "none" | "warn" | "exceeded";
export type InsarTsInvariantCode =
  | "INV-SIGN-001"
  | "INV-ALIAS-002"
  | "INV-CRS-003"
  | "INV-REF-004"
  | "INV-EPOCH-005"
  | "INV-ORBIT-006"
  | "INV-BOUNDS-007";
export type InsarTsInvariantSeverity = "info" | "warn" | "fail";
export type InsarTsAuditStatus = "pass" | "info" | "warn" | "fail";

export const INSAR_TS_INVARIANT_CODES: readonly InsarTsInvariantCode[] = [
  "INV-SIGN-001",
  "INV-ALIAS-002",
  "INV-CRS-003",
  "INV-REF-004",
  "INV-EPOCH-005",
  "INV-ORBIT-006",
  "INV-BOUNDS-007",
] as const;

export const INSAR_TS_MIN_PROFILE_SAMPLES = 2;
export const INSAR_TS_MAX_PROFILE_SAMPLES = 512;
export const INSAR_TS_DEFAULT_PROFILE_SAMPLES = 64;
export const INSAR_TS_MAX_PROFILE_SWATH_M = 5000;

export interface InsarTsInvariantFlag {
  code: InsarTsInvariantCode | string;
  severity: InsarTsInvariantSeverity;
  message: string;
  measured_value?: unknown;
  threshold?: unknown;
  remediation?: string | null;
}

export interface InsarTsInvariantCheckResult {
  code: InsarTsInvariantCode | string;
  name: string;
  status: InsarTsAuditStatus;
  message: string;
  measured_value?: unknown;
  threshold?: unknown;
  remediation?: string | null;
}

export interface InsarTsQueryPointRequest {
  workspace_dir: string;
  conda_env_path?: string | null;
  mintpy_rel_dir: string;
  lat?: number;
  lon?: number;
  row?: number;
  col?: number;
  fit_model?: InsarTsFitModel;
  step_date?: string;
  compare_ref_lat?: number;
  compare_ref_lon?: number;
}

export interface InsarTsQueryPointResponse {
  status: InsarTsQueryStatus;
  row?: number | null;
  col?: number | null;
  lat?: number | null;
  lon?: number | null;
  unit: "mm" | string;
  los_sign: string;
  wavelength_m?: number | null;
  orbit_direction?: string | null;
  reference_date?: string | null;
  reference_y?: number | null;
  reference_x?: number | null;
  reference_lat?: number | null;
  reference_lon?: number | null;
  compare_reference_applied: boolean;
  velocity_mm_yr?: number | null;
  velocity_std_mm_yr?: number | null;
  fitted_velocity_mm_yr?: number | null;
  seasonal_amplitude_mm?: number | null;
  step_offset_mm?: number | null;
  temporal_coherence?: number | null;
  dem_height_m?: number | null;
  fit_model: InsarTsFitModel;
  fit_rms_mm?: number | null;
  dates: string[];
  raw_mm: number[];
  corrected_mm: number[];
  fitted_mm: number[];
  residual_mm: number[];
  invariant_flags: InsarTsInvariantFlag[];
}

export interface InsarTsQueryProfileRequest {
  workspace_dir: string;
  conda_env_path?: string | null;
  mintpy_rel_dir: string;
  start_lat: number;
  start_lon: number;
  end_lat: number;
  end_lon: number;
  n_samples?: number;
  swath_width_m?: number;
  epoch_date?: string;
}

export interface InsarTsProfileSample {
  index: number;
  distance_km: number;
  lat: number;
  lon: number;
  row: number;
  col: number;
  valid: boolean;
  velocity_mm_yr?: number | null;
  velocity_std_mm_yr?: number | null;
  cumulative_disp_mm?: number | null;
  temporal_coherence?: number | null;
  dem_height_m?: number | null;
  adjacent_gradient_mm_per_px?: number | null;
  aliasing_risk: InsarTsAliasingRisk;
}

export interface InsarTsQueryProfileResponse {
  status: InsarTsQueryStatus;
  unit: "mm" | string;
  los_sign: string;
  epoch_date?: string | null;
  swath_width_m: number;
  effective_swath_width_m?: number | null;
  total_distance_km: number;
  wavelength_m?: number | null;
  orbit_direction?: string | null;
  nyquist_gradient_mm_per_px?: number | null;
  max_adjacent_gradient_mm_per_px?: number | null;
  aliasing_warning_count: number;
  samples: InsarTsProfileSample[];
  invariant_flags: InsarTsInvariantFlag[];
}

export interface InsarTsWorkspaceSummaryRequest {
  workspace_dir: string;
  conda_env_path?: string | null;
  mintpy_rel_dir: string;
}

export interface InsarTsWorkspaceSummaryResponse {
  files_present: {
    velocity_h5: boolean;
    timeseries_h5: boolean;
    timeseries_base_h5: boolean;
    temporal_coherence_h5: boolean;
    mask_h5: boolean;
    geometry_h5: boolean;
  };
  grid: {
    n_rows: number;
    n_cols: number;
    crs_epsg?: number | null;
    crs_utm_zone?: string | null;
    x_first?: number | null;
    y_first?: number | null;
    x_step?: number | null;
    y_step?: number | null;
    bounds_wgs84?: [number, number, number, number] | null;
  };
  sensor: {
    platform?: string | null;
    wavelength_m?: number | null;
    orbit_direction?: string | null;
    track_number?: string | null;
    look_direction?: string | null;
    los_sign: string;
  };
  temporal: {
    epoch_count: number;
    start_date?: string | null;
    end_date?: string | null;
    span_years?: number | null;
    reference_date?: string | null;
    bperp_min_m?: number | null;
    bperp_max_m?: number | null;
  };
  reference_pixel: {
    row?: number | null;
    col?: number | null;
    lat?: number | null;
    lon?: number | null;
    temporal_coherence?: number | null;
    dem_height_m?: number | null;
    ref_ts_value_m?: number | null;
    valid: boolean;
  };
  velocity_stats_mm_yr: {
    valid_pixels: number;
    total_pixels: number;
    valid_ratio: number;
    min?: number | null;
    p2?: number | null;
    p50?: number | null;
    p98?: number | null;
    max?: number | null;
    std?: number | null;
    percentile_method?: "exact" | "reservoir_sample" | string;
    reservoir_sample_size?: number;
  };
  temporal_coherence_stats: {
    p10?: number | null;
    p50?: number | null;
    p90?: number | null;
    percentile_method?: "exact" | "reservoir_sample" | string;
    reservoir_sample_size?: number;
  };
  invariant_flags: InsarTsInvariantFlag[];
}

export interface InsarTsAuditInvariantsRequest {
  workspace_dir: string;
  conda_env_path?: string | null;
  mintpy_rel_dir: string;
  compare_mintpy_rel_dir?: string;
  max_adjacent_gradient_mm_per_px?: number;
}

export interface InsarTsAuditInvariantsResponse {
  overall_status: InsarTsAuditStatus;
  pass_count: number;
  info_count: number;
  warn_count: number;
  fail_count: number;
  checks: InsarTsInvariantCheckResult[];
  invariant_flags: InsarTsInvariantFlag[];
}

export interface InsarTsTestAdapter {
  queryPoint?: (request: InsarTsQueryPointRequest) => Promise<InsarTsQueryPointResponse>;
  queryProfile?: (request: InsarTsQueryProfileRequest) => Promise<InsarTsQueryProfileResponse>;
  workspaceSummary?: (
    request: InsarTsWorkspaceSummaryRequest,
  ) => Promise<InsarTsWorkspaceSummaryResponse>;
  auditInvariants?: (
    request: InsarTsAuditInvariantsRequest,
  ) => Promise<InsarTsAuditInvariantsResponse>;
}

let testAdapter: InsarTsTestAdapter | null = null;

export function setInsarTsTestAdapterForTests(adapter: InsarTsTestAdapter | null): void {
  testAdapter = adapter;
}

export function hasInsarTsTestAdapter(): boolean {
  return testAdapter !== null;
}

/** Explicit finite-number guard that strictly preserves `0` and `0.0` as valid data. */
export function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

/** Normalizes YYYYMMDD or YYYY-MM-DD strings into strict 8-digit YYYYMMDD, or null if invalid. */
export function normalizeYyyyMmDd(raw: string | null | undefined): string | null {
  if (typeof raw !== "string") return null;
  const digits = raw.replace(/[^0-9]/g, "");
  if (digits.length !== 8) return null;
  const y = Number.parseInt(digits.slice(0, 4), 10);
  const m = Number.parseInt(digits.slice(4, 6), 10);
  const d = Number.parseInt(digits.slice(6, 8), 10);
  if (y < 1900 || y > 2199 || m < 1 || m > 12 || d < 1 || d > 31) return null;
  const dt = new Date(Date.UTC(y, m - 1, d));
  if (
    dt.getUTCFullYear() !== y ||
    dt.getUTCMonth() !== m - 1 ||
    dt.getUTCDate() !== d
  ) {
    return null;
  }
  return digits;
}

/**
 * Computes a clean workspace-relative MintPy directory path without allowing
 * parent traversal (`..`) or absolute escapes. Defaults to `"mintpy"`.
 */
export function resolveMintpyRelDir(
  workspaceDir: string,
  mintpyDir?: string | null,
): string {
  const cleanWs = workspaceDir.replace(/\\/g, "/").replace(/\/+$/, "");
  const rawMintpy = (mintpyDir ?? "").replace(/\\/g, "/").replace(/\/+$/, "");
  if (!rawMintpy) return "mintpy";

  let rel = rawMintpy;
  if (cleanWs && rawMintpy === cleanWs) {
    return ".";
  }
  if (cleanWs && rawMintpy.startsWith(`${cleanWs}/`)) {
    rel = rawMintpy.slice(cleanWs.length + 1);
  }
  // Reject absolute paths that do not live inside workspaceDir
  if (rel.startsWith("/") || /^[A-Za-z]:\//.test(rel)) {
    return "mintpy";
  }
  const parts = rel.split("/").filter((seg) => seg.length > 0 && seg !== ".");
  if (parts.length === 0 || parts.some((seg) => seg === "..")) {
    return "mintpy";
  }
  return parts.join("/");
}

function normalizeStatus(raw: unknown): InsarTsQueryStatus {
  if (raw === "masked_nodata") return "masked_nodata";
  if (raw === "out_of_bounds") return "out_of_bounds";
  return "ok";
}

function normalizeFitModel(raw: unknown): InsarTsFitModel {
  if (raw === "linear_seasonal") return "linear_seasonal";
  if (raw === "linear_step") return "linear_step";
  return "linear";
}

function normalizeAliasingRisk(raw: unknown): InsarTsAliasingRisk {
  if (raw === "exceeded") return "exceeded";
  if (raw === "warn") return "warn";
  return "none";
}

/**
 * Builds the exact IPC payload expected by Rust `insar_ts_query_point`
 * (`InsarTsQueryPointIpcRequest` with `#[serde(flatten)]` + `deny_unknown_fields`).
 * Omits undefined optional keys and strictly preserves finite `0` / `0.0`.
 */
export function buildQueryPointPayload(
  request: InsarTsQueryPointRequest,
): InsarTsQueryPointRequest {
  const payload: InsarTsQueryPointRequest = {
    workspace_dir: request.workspace_dir.trim(),
    mintpy_rel_dir: request.mintpy_rel_dir.trim() || "mintpy",
  };
  if (typeof request.conda_env_path === "string" && request.conda_env_path.trim().length > 0) {
    payload.conda_env_path = request.conda_env_path.trim();
  }
  if (isFiniteNumber(request.lat)) payload.lat = request.lat;
  if (isFiniteNumber(request.lon)) payload.lon = request.lon;
  if (isFiniteNumber(request.row)) payload.row = Math.trunc(request.row);
  if (isFiniteNumber(request.col)) payload.col = Math.trunc(request.col);
  if (request.fit_model) payload.fit_model = request.fit_model;
  if (request.fit_model === "linear_step") {
    const normalizedStep = normalizeYyyyMmDd(request.step_date);
    if (normalizedStep) payload.step_date = normalizedStep;
  } else if (request.step_date !== undefined) {
    const normalizedStep = normalizeYyyyMmDd(request.step_date);
    if (normalizedStep) payload.step_date = normalizedStep;
  }
  if (isFiniteNumber(request.compare_ref_lat) && isFiniteNumber(request.compare_ref_lon)) {
    payload.compare_ref_lat = request.compare_ref_lat;
    payload.compare_ref_lon = request.compare_ref_lon;
  }
  return payload;
}

/**
 * Builds the exact IPC payload expected by Rust `insar_ts_query_profile`
 * (`InsarTsQueryProfileIpcRequest` with `#[serde(flatten)]` + `deny_unknown_fields`).
 */
export function buildQueryProfilePayload(
  request: InsarTsQueryProfileRequest,
): InsarTsQueryProfileRequest {
  const clampedSamples = isFiniteNumber(request.n_samples)
    ? Math.max(
        INSAR_TS_MIN_PROFILE_SAMPLES,
        Math.min(INSAR_TS_MAX_PROFILE_SAMPLES, Math.round(request.n_samples)),
      )
    : INSAR_TS_DEFAULT_PROFILE_SAMPLES;
  const clampedSwath = isFiniteNumber(request.swath_width_m)
    ? Math.max(0, Math.min(INSAR_TS_MAX_PROFILE_SWATH_M, request.swath_width_m))
    : 0;
  const payload: InsarTsQueryProfileRequest = {
    workspace_dir: request.workspace_dir.trim(),
    mintpy_rel_dir: request.mintpy_rel_dir.trim() || "mintpy",
    start_lat: request.start_lat,
    start_lon: request.start_lon,
    end_lat: request.end_lat,
    end_lon: request.end_lon,
    n_samples: clampedSamples,
    swath_width_m: clampedSwath,
  };
  if (typeof request.conda_env_path === "string" && request.conda_env_path.trim().length > 0) {
    payload.conda_env_path = request.conda_env_path.trim();
  }
  const normalizedEpoch = normalizeYyyyMmDd(request.epoch_date);
  if (normalizedEpoch) {
    payload.epoch_date = normalizedEpoch;
  }
  return payload;
}

export function buildWorkspaceSummaryPayload(
  request: InsarTsWorkspaceSummaryRequest,
): InsarTsWorkspaceSummaryRequest {
  const payload: InsarTsWorkspaceSummaryRequest = {
    workspace_dir: request.workspace_dir.trim(),
    mintpy_rel_dir: request.mintpy_rel_dir.trim() || "mintpy",
  };
  if (typeof request.conda_env_path === "string" && request.conda_env_path.trim().length > 0) {
    payload.conda_env_path = request.conda_env_path.trim();
  }
  return payload;
}

export function buildAuditInvariantsPayload(
  request: InsarTsAuditInvariantsRequest,
): InsarTsAuditInvariantsRequest {
  const payload: InsarTsAuditInvariantsRequest = {
    workspace_dir: request.workspace_dir.trim(),
    mintpy_rel_dir: request.mintpy_rel_dir.trim() || "mintpy",
  };
  if (typeof request.conda_env_path === "string" && request.conda_env_path.trim().length > 0) {
    payload.conda_env_path = request.conda_env_path.trim();
  }
  if (
    typeof request.compare_mintpy_rel_dir === "string" &&
    request.compare_mintpy_rel_dir.trim().length > 0
  ) {
    payload.compare_mintpy_rel_dir = request.compare_mintpy_rel_dir.trim();
  }
  if (
    isFiniteNumber(request.max_adjacent_gradient_mm_per_px) &&
    request.max_adjacent_gradient_mm_per_px >= 0
  ) {
    payload.max_adjacent_gradient_mm_per_px = request.max_adjacent_gradient_mm_per_px;
  }
  return payload;
}

export function normalizePointResponse(raw: Record<string, unknown>): InsarTsQueryPointResponse {
  const toNumOrNull = (v: unknown): number | null => (isFiniteNumber(v) ? v : null);
  const toNumArray = (v: unknown): number[] =>
    Array.isArray(v) ? v.map((item) => (isFiniteNumber(item) ? item : Number.NaN)) : [];
  const flags = Array.isArray(raw.invariant_flags)
    ? (raw.invariant_flags as InsarTsInvariantFlag[])
    : [];
  return {
    status: normalizeStatus(raw.status),
    row: toNumOrNull(raw.row),
    col: toNumOrNull(raw.col),
    lat: toNumOrNull(raw.lat),
    lon: toNumOrNull(raw.lon),
    unit: typeof raw.unit === "string" ? raw.unit : "mm",
    los_sign:
      typeof raw.los_sign === "string" ? raw.los_sign : "positive_toward_satellite",
    wavelength_m: toNumOrNull(raw.wavelength_m),
    orbit_direction: typeof raw.orbit_direction === "string" ? raw.orbit_direction : null,
    reference_date: typeof raw.reference_date === "string" ? raw.reference_date : null,
    reference_y: toNumOrNull(raw.reference_y),
    reference_x: toNumOrNull(raw.reference_x),
    reference_lat: toNumOrNull(raw.reference_lat),
    reference_lon: toNumOrNull(raw.reference_lon),
    compare_reference_applied: raw.compare_reference_applied === true,
    velocity_mm_yr: toNumOrNull(raw.velocity_mm_yr),
    velocity_std_mm_yr: toNumOrNull(raw.velocity_std_mm_yr),
    fitted_velocity_mm_yr: toNumOrNull(raw.fitted_velocity_mm_yr),
    seasonal_amplitude_mm: toNumOrNull(raw.seasonal_amplitude_mm),
    step_offset_mm: toNumOrNull(raw.step_offset_mm),
    temporal_coherence: toNumOrNull(raw.temporal_coherence),
    dem_height_m: toNumOrNull(raw.dem_height_m),
    fit_model: normalizeFitModel(raw.fit_model),
    fit_rms_mm: toNumOrNull(raw.fit_rms_mm),
    dates: Array.isArray(raw.dates) ? raw.dates.map((d) => String(d)) : [],
    raw_mm: toNumArray(raw.raw_mm),
    corrected_mm: toNumArray(raw.corrected_mm),
    fitted_mm: toNumArray(raw.fitted_mm),
    residual_mm: toNumArray(raw.residual_mm),
    invariant_flags: flags,
  };
}

export function normalizeProfileResponse(
  raw: Record<string, unknown>,
): InsarTsQueryProfileResponse {
  const toNumOrNull = (v: unknown): number | null => (isFiniteNumber(v) ? v : null);
  const rawSamples = Array.isArray(raw.samples) ? raw.samples : [];
  const samples: InsarTsProfileSample[] = rawSamples.map((entry, idx) => {
    const s = (entry ?? {}) as Record<string, unknown>;
    return {
      index: isFiniteNumber(s.index) ? s.index : idx,
      distance_km: isFiniteNumber(s.distance_km) ? s.distance_km : 0,
      lat: isFiniteNumber(s.lat) ? s.lat : Number.NaN,
      lon: isFiniteNumber(s.lon) ? s.lon : Number.NaN,
      row: isFiniteNumber(s.row) ? s.row : 0,
      col: isFiniteNumber(s.col) ? s.col : 0,
      valid: s.valid === true,
      velocity_mm_yr: toNumOrNull(s.velocity_mm_yr),
      velocity_std_mm_yr: toNumOrNull(s.velocity_std_mm_yr),
      cumulative_disp_mm: toNumOrNull(s.cumulative_disp_mm),
      temporal_coherence: toNumOrNull(s.temporal_coherence),
      dem_height_m: toNumOrNull(s.dem_height_m),
      adjacent_gradient_mm_per_px: toNumOrNull(s.adjacent_gradient_mm_per_px),
      aliasing_risk: normalizeAliasingRisk(s.aliasing_risk),
    };
  });
  return {
    status: normalizeStatus(raw.status),
    unit: typeof raw.unit === "string" ? raw.unit : "mm",
    los_sign:
      typeof raw.los_sign === "string" ? raw.los_sign : "positive_toward_satellite",
    epoch_date: typeof raw.epoch_date === "string" ? raw.epoch_date : null,
    swath_width_m: isFiniteNumber(raw.swath_width_m) ? raw.swath_width_m : 0,
    effective_swath_width_m: toNumOrNull(raw.effective_swath_width_m),
    total_distance_km: isFiniteNumber(raw.total_distance_km) ? raw.total_distance_km : 0,
    wavelength_m: toNumOrNull(raw.wavelength_m),
    orbit_direction: typeof raw.orbit_direction === "string" ? raw.orbit_direction : null,
    nyquist_gradient_mm_per_px: toNumOrNull(raw.nyquist_gradient_mm_per_px),
    max_adjacent_gradient_mm_per_px: toNumOrNull(raw.max_adjacent_gradient_mm_per_px),
    aliasing_warning_count: isFiniteNumber(raw.aliasing_warning_count)
      ? Math.max(0, Math.trunc(raw.aliasing_warning_count))
      : 0,
    samples,
    invariant_flags: Array.isArray(raw.invariant_flags)
      ? (raw.invariant_flags as InsarTsInvariantFlag[])
      : [],
  };
}

/**
 * Splits a profile sample sequence into disconnected SVG path subpaths so
 * invalid/masked samples (`valid === false` or non-finite Y) create true
 * visual gaps instead of misleading straight interpolated segments.
 */
export function buildProfilePathSegments(
  points: readonly { x: number; y: number | null; valid: boolean }[],
): string {
  const segments: string[] = [];
  let penDown = false;
  for (const pt of points) {
    if (!pt.valid || !isFiniteNumber(pt.x) || !isFiniteNumber(pt.y)) {
      penDown = false;
      continue;
    }
    const cmd = penDown ? "L" : "M";
    segments.push(`${cmd}${pt.x.toFixed(1)},${pt.y.toFixed(1)}`);
    penDown = true;
  }
  return segments.join(" ");
}

/**
 * Formats spatial profile samples as RFC-4180-safe CSV.
 * Preserves finite `0` / `0.000` verbatim and outputs empty cells for masked
 * or non-finite values.
 */
export function formatProfileSamplesCsv(profile: InsarTsQueryProfileResponse): string {
  const header = [
    "index",
    "distance_km",
    "lat",
    "lon",
    "row",
    "col",
    "valid",
    "velocity_mm_yr",
    "velocity_std_mm_yr",
    "cumulative_disp_mm",
    "temporal_coherence",
    "dem_height_m",
    "adjacent_gradient_mm_per_px",
    "aliasing_risk",
  ].join(",");

  const fmt = (val: number | null | undefined, digits: number, valid = true): string => {
    if (!valid || !isFiniteNumber(val)) return "";
    return val.toFixed(digits);
  };

  const rows = profile.samples.map((s) =>
    [
      String(s.index),
      fmt(s.distance_km, 4, true),
      fmt(s.lat, 6, true),
      fmt(s.lon, 6, true),
      String(s.row),
      String(s.col),
      s.valid ? "true" : "false",
      fmt(s.velocity_mm_yr, 4, s.valid),
      fmt(s.velocity_std_mm_yr, 4, s.valid),
      fmt(s.cumulative_disp_mm, 3, s.valid),
      fmt(s.temporal_coherence, 4, s.valid),
      fmt(s.dem_height_m, 2, s.valid),
      fmt(s.adjacent_gradient_mm_per_px, 3, s.valid),
      s.aliasing_risk,
    ].join(","),
  );

  return [header, ...rows].join("\n");
}

async function checkTauriDesktopHost(): Promise<boolean> {
  try {
    const { isTauriDesktopHost } = await import("./bridge.ts");
    return isTauriDesktopHost();
  } catch {
    return false;
  }
}

export async function isInsarTsDesktopRuntimeAvailable(): Promise<boolean> {
  return checkTauriDesktopHost();
}

async function invokeInsarTs<T>(command: string, args: Record<string, unknown>): Promise<T> {
  if (!(await checkTauriDesktopHost())) {
    throw new Error(`${command} requires the Tauri desktop runtime.`);
  }
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(command, args);
}

export async function insarTsQueryPoint(
  request: InsarTsQueryPointRequest,
): Promise<InsarTsQueryPointResponse> {
  const payload = buildQueryPointPayload(request);
  if (testAdapter?.queryPoint) {
    const raw = await testAdapter.queryPoint(payload);
    return normalizePointResponse(raw as unknown as Record<string, unknown>);
  }
  const raw = await invokeInsarTs<Record<string, unknown>>("insar_ts_query_point", {
    request: payload,
  });
  return normalizePointResponse(raw);
}

export async function insarTsQueryProfile(
  request: InsarTsQueryProfileRequest,
): Promise<InsarTsQueryProfileResponse> {
  const payload = buildQueryProfilePayload(request);
  if (testAdapter?.queryProfile) {
    const raw = await testAdapter.queryProfile(payload);
    return normalizeProfileResponse(raw as unknown as Record<string, unknown>);
  }
  const raw = await invokeInsarTs<Record<string, unknown>>("insar_ts_query_profile", {
    request: payload,
  });
  return normalizeProfileResponse(raw);
}

export async function insarTsWorkspaceSummary(
  request: InsarTsWorkspaceSummaryRequest,
): Promise<InsarTsWorkspaceSummaryResponse> {
  const payload = buildWorkspaceSummaryPayload(request);
  if (testAdapter?.workspaceSummary) {
    return testAdapter.workspaceSummary(payload);
  }
  return invokeInsarTs<InsarTsWorkspaceSummaryResponse>("insar_ts_workspace_summary", {
    request: payload,
  });
}

export async function insarTsAuditInvariants(
  request: InsarTsAuditInvariantsRequest,
): Promise<InsarTsAuditInvariantsResponse> {
  const payload = buildAuditInvariantsPayload(request);
  if (testAdapter?.auditInvariants) {
    return testAdapter.auditInvariants(payload);
  }
  return invokeInsarTs<InsarTsAuditInvariantsResponse>("insar_ts_audit_invariants", {
    request: payload,
  });
}
