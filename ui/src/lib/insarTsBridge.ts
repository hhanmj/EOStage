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

export type InsarTsSource =
  | { kind: "mintpy"; mintpyRelDir: string }
  | { kind: "cf_grid"; cfGridRelPath: string };

export type CfGridRenderLayer = "velocity" | "cum_disp" | "temp_coh" | "dem_height";

export interface CfGridAvailableLayers {
  velocity: boolean;
  velocity_var?: string | null;
  cum_disp: boolean;
  temp_coh: boolean;
  dem_height: boolean;
  valid_mask: boolean;
  velocity_std: boolean;
}

export interface CfGridRenderableLayers {
  velocity: boolean;
  cum_disp: boolean;
  temp_coh: boolean;
  dem_height: boolean;
}

export interface CfGridDiscoveryEntry {
  rel_path: string;
  display_name: string;
  file_size_bytes: number;
  grid_shape: [number, number];
  n_epochs: number;
  crs_epsg?: number | null;
  crs_is_geographic: boolean;
  bounds_wgs84?: [number, number, number, number] | null;
  available_layers: CfGridAvailableLayers;
  renderable_layers?: CfGridRenderableLayers;
  dates: string[];
  reference_date: string;
  orbit_direction: string;
  look_direction: string;
  wavelength_m: number;
  los_sign: string;
  reference_row?: number | null;
  reference_col?: number | null;
  reference_lat?: number | null;
  reference_lon?: number | null;
  compatible: boolean;
  warning_code?: string | null;
}

export interface InsarTsListCfGridsRequest {
  workspace_dir: string;
  max_depth?: number;
}

export interface InsarTsListCfGridsResponse {
  entries: CfGridDiscoveryEntry[];
  truncated: boolean;
  scanned_entries: number;
  rejected_count: number;
}

export interface CfGridColorbarStop {
  position: number;
  value: number;
  hex: string;
}

export interface InsarTsRenderCfGridOverlayRequest {
  workspace_dir: string;
  cf_grid_rel_path: string;
  layer: CfGridRenderLayer;
  epoch_date?: string;
  min_coherence?: number;
  use_valid_mask?: boolean;
  vabs_override?: number;
  max_dim?: number;
  colormap_override?: string;
}

export interface InsarTsRenderCfGridOverlayResponse {
  data_url: string;
  width: number;
  height: number;
  bounds_wgs84: [number, number, number, number];
  corners_wgs84: [[number, number], [number, number], [number, number], [number, number]];
  layer_used: CfGridRenderLayer;
  source_var: string;
  epoch_date?: string | null;
  units_display: string;
  colormap_id: string;
  zero_anchored: boolean;
  vmin: number;
  vmax: number;
  p95_abs?: number | null;
  valid_pixels: number;
  total_pixels: number;
  coherence_filter_applied?: number | null;
  valid_mask_applied?: boolean;
  crs_epsg?: number | null;
  los_sign: string;
  reference_date: string;
  reference_lat?: number | null;
  reference_lon?: number | null;
  dates: string[];
  colorbar_stops: CfGridColorbarStop[];
  palette_hex: string[];
}

export interface InsarTsQueryPointRequest {
  workspace_dir: string;
  conda_env_path?: string | null;
  mintpy_rel_dir?: string;
  cf_grid_rel_path?: string;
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
  mintpy_rel_dir?: string;
  cf_grid_rel_path?: string;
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
  mintpy_rel_dir?: string;
  cf_grid_rel_path?: string;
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
  mintpy_rel_dir?: string;
  cf_grid_rel_path?: string;
  compare_mintpy_rel_dir?: string;
  compare_cf_grid_rel_path?: string;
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
  listCfGrids?: (
    request: InsarTsListCfGridsRequest,
  ) => Promise<InsarTsListCfGridsResponse>;
  renderCfGridOverlay?: (
    request: InsarTsRenderCfGridOverlayRequest,
  ) => Promise<InsarTsRenderCfGridOverlayResponse>;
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

/** Normalizes strict YYYYMMDD or YYYY-MM-DD strings into 8-digit YYYYMMDD (years 1900..=2100). */
export function normalizeYyyyMmDd(raw: string | null | undefined): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  let digits: string | null = null;
  if (/^\d{8}$/.test(trimmed)) {
    digits = trimmed;
  } else if (/^\d{4}-\d{2}-\d{2}$/.test(trimmed)) {
    digits = trimmed.replace(/-/g, "");
  }
  if (!digits) return null;
  const y = Number.parseInt(digits.slice(0, 4), 10);
  const m = Number.parseInt(digits.slice(4, 6), 10);
  const d = Number.parseInt(digits.slice(6, 8), 10);
  if (y < 1900 || y > 2100 || m < 1 || m > 12 || d < 1 || d > 31) return null;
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

/** Extracts the first valid YYYYMMDD Gregorian date from a comma/space-delimited Step 04 field. */
export function extractFirstValidStepDate(raw: string | null | undefined): string | null {
  if (typeof raw !== "string" || !raw.trim()) return null;
  for (const token of raw.split(/[\s,;]+/)) {
    const normalized = normalizeYyyyMmDd(token);
    if (normalized) return normalized;
  }
  return null;
}

/**
 * Computes a clean workspace-relative MintPy directory path without allowing
 * parent traversal (`..`) or external absolute escapes.
 * Returns `null` when `mintpyDir` lies outside `workspaceDir` (never silently
 * substituting `"mintpy"`).
 */
export function resolveMintpyRelDir(
  workspaceDir: string,
  mintpyDir?: string | null,
): string | null {
  const cleanWs = workspaceDir.replace(/\\/g, "/").replace(/\/+$/, "");
  const rawMintpy = (mintpyDir ?? "").replace(/\\/g, "/").replace(/\/+$/, "");
  if (!rawMintpy) return "mintpy";

  let rel = rawMintpy;
  if (cleanWs && rawMintpy === cleanWs) {
    return ".";
  }
  if (cleanWs && rawMintpy.startsWith(`${cleanWs}/`)) {
    rel = rawMintpy.slice(cleanWs.length + 1);
  } else if (rawMintpy.startsWith("/") || /^[A-Za-z]:\//.test(rawMintpy)) {
    // External absolute path outside workspaceDir: fail closed!
    return null;
  }
  const parts = rel.split("/").filter((seg) => seg.length > 0 && seg !== ".");
  if (parts.length === 0) return ".";
  if (parts.some((seg) => seg === "..")) {
    return null;
  }
  return parts.join("/");
}

/**
 * Resolves the `(workspace_dir, mintpy_rel_dir)` pair for co-sourced IPC calls.
 * When `pipelineWs` resides inside a registered V2 workspace `root_dir`, anchors
 * `workspace_dir` to that root and computes the nested `mintpy_rel_dir`.
 * Returns `null` if the target MintPy directory escapes the resolved workspace root.
 */
export function resolveAuthorizedTsTarget(
  pipelineWs: string,
  mintpyDir?: string | null,
  registeredWorkspaceRoots?: readonly string[],
): { workspace_dir: string; mintpy_rel_dir: string } | null {
  const cleanPipeline = pipelineWs.trim().replace(/\\/g, "/").replace(/\/+$/, "");
  if (!cleanPipeline) return null;

  // Resolve relative mintpyDir (including "." or "mintpy") against pipelineWs FIRST, then relativize to registered root.
  const rawMintpy = (mintpyDir ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, "");
  let effectiveMintpy: string;
  if (!rawMintpy) {
    effectiveMintpy = `${cleanPipeline}/mintpy`;
  } else if (rawMintpy.startsWith("/") || /^[A-Za-z]:\//.test(rawMintpy)) {
    effectiveMintpy = rawMintpy;
  } else {
    const rawParts = rawMintpy.split("/").filter((seg) => seg.length > 0 && seg !== ".");
    if (rawParts.some((seg) => seg === "..")) return null;
    effectiveMintpy = rawParts.length === 0 ? cleanPipeline : `${cleanPipeline}/${rawParts.join("/")}`;
  }

  if (registeredWorkspaceRoots && registeredWorkspaceRoots.length > 0) {
    let bestRoot: string | null = null;
    for (const rawRoot of registeredWorkspaceRoots) {
      const cleanRoot = rawRoot.trim().replace(/\\/g, "/").replace(/\/+$/, "");
      if (!cleanRoot) continue;
      if (cleanPipeline === cleanRoot || cleanPipeline.startsWith(`${cleanRoot}/`)) {
        if (!bestRoot || cleanRoot.length > bestRoot.length) {
          bestRoot = cleanRoot;
        }
      }
    }
    if (bestRoot) {
      const rel = resolveMintpyRelDir(bestRoot, effectiveMintpy);
      if (!rel) return null;
      return { workspace_dir: bestRoot, mintpy_rel_dir: rel };
    }
  }

  const rel = resolveMintpyRelDir(cleanPipeline, effectiveMintpy);
  if (!rel) return null;
  return { workspace_dir: pipelineWs.trim(), mintpy_rel_dir: rel };
}

/**
 * Same as `resolveAuthorizedTsTarget`, plus safe recovery for a copied/moved
 * MintPy workspace whose `.eostage/run_status.json` still records an old
 * absolute `mintpy_dir`. Strictly refuses relative `..` traversal attempts and
 * only falls back to `<workspace>/mintpy` inside the authorized workspace when
 * the caller confirms the workspace already rendered valid Step 05 outputs.
 */
export function resolveAuthorizedTsTargetWithMovedFallback(
  pipelineWs: string,
  mintpyDir?: string | null,
  registeredWorkspaceRoots?: readonly string[],
  options?: { allowMovedAbsoluteFallback?: boolean },
): { workspace_dir: string; mintpy_rel_dir: string } | null {
  const cleanPipeline = pipelineWs.trim().replace(/\\/g, "/").replace(/\/+$/, "");
  if (!cleanPipeline) return null;

  const rawMintpy = (mintpyDir ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, "");
  if (rawMintpy.includes("\0")) return null;

  // Bind candidate `mintpyDir` strictly to the ACTIVE run directory FIRST so a
  // copied run `/proj/runB` carrying stale sibling `/proj/runA/mintpy` under a
  // shared registered parent `/proj` NEVER silently queries sibling `runA`.
  if (rawMintpy) {
    const isAbsolute = rawMintpy.startsWith("/") || /^[A-Za-z]:\//.test(rawMintpy);
    const hasParentTraversal = rawMintpy.split("/").some((seg) => seg === "..");
    if (hasParentTraversal) return null;
    if (isAbsolute) {
      const insideActiveRun =
        rawMintpy === cleanPipeline || rawMintpy.startsWith(`${cleanPipeline}/`);
      if (!insideActiveRun) {
        if (!options?.allowMovedAbsoluteFallback) return null;
        return resolveAuthorizedTsTarget(pipelineWs, "mintpy", registeredWorkspaceRoots);
      }
    }
  }

  return resolveAuthorizedTsTarget(pipelineWs, mintpyDir, registeredWorkspaceRoots);
}

/** Extracts readable diagnostic text from strings, Errors, or structured Tauri ShellErrors. */
export function extractShellErrorText(err: unknown, fallback = "Operation failed"): string {
  if (typeof err === "string" && err.trim()) return err.trim();
  if (err instanceof Error && err.message.trim()) return err.message.trim();
  if (err && typeof err === "object") {
    const rec = err as Record<string, unknown>;
    const context = typeof rec.context === "string" && rec.context.trim() ? rec.context.trim() : null;
    const message = typeof rec.message === "string" && rec.message.trim() ? rec.message.trim() : null;
    const error = typeof rec.error === "string" && rec.error.trim() ? rec.error.trim() : null;
    const code = typeof rec.code === "string" && rec.code.trim() ? rec.code.trim() : null;
    if (context) return context;
    if (message) return code && !message.includes(code) ? `${code}: ${message}` : message;
    if (error) return code && !error.includes(code) ? `${code}: ${error}` : error;
    if (code) return code;
  }
  return fallback;
}

/** Returns true when an error indicates INV-BOUNDS-007 workspace authorization rejection. */
export function isBoundsAuthError(err: unknown): boolean {
  const text = extractShellErrorText(err, "");
  return text.includes("INV-BOUNDS-007");
}

const WORKSPACE_CONFINEMENT_ERROR_TOKENS = [
  "INV-BOUNDS-007",
  "WORKSPACE_UNAUTHORIZED",
  "SYMLINK_REJECTED",
  "PATH_TRAVERSAL",
  "OUTSIDE_WORKSPACE",
  "INSAR_WORKSPACE_DENIED",
  "INSAR_SYMLINK_REJECTED",
  "INSAR_TS_HOST_UNAVAILABLE",
] as const;

/**
 * Returns true when an error represents a terminal workspace-confinement,
 * authorization, or symlink rejection that must NEVER fall back to an
 * alternative reader.
 */
export function isWorkspaceConfinementError(err: unknown): boolean {
  const text = extractShellErrorText(err, "");
  if (WORKSPACE_CONFINEMENT_ERROR_TOKENS.some((tok) => text.includes(tok))) {
    return true;
  }
  if (err && typeof err === "object") {
    const code = (err as Record<string, unknown>).code;
    if (
      typeof code === "string" &&
      WORKSPACE_CONFINEMENT_ERROR_TOKENS.some((tok) => code.includes(tok))
    ) {
      return true;
    }
  }
  return false;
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

/** Resolves the XOR selector arguments from a discriminated `InsarTsSource` or fallback MintPy dir. */
export function resolveTsSourcePayloadArgs(
  source?: InsarTsSource | null,
  fallbackMintpyRelDir?: string | null,
): { mintpy_rel_dir?: string; cf_grid_rel_path?: string } {
  if (source?.kind === "cf_grid") {
    const rel = source.cfGridRelPath.trim();
    if (!rel) {
      throw new Error("INVALID_SOURCE_SELECTOR: cf_grid_rel_path must not be empty.");
    }
    return { cf_grid_rel_path: rel };
  }
  if (source?.kind === "mintpy") {
    const rel = source.mintpyRelDir.trim();
    if (!rel) {
      throw new Error("INVALID_SOURCE_SELECTOR: mintpy_rel_dir must not be empty.");
    }
    return { mintpy_rel_dir: rel };
  }
  return { mintpy_rel_dir: (fallbackMintpyRelDir ?? "").trim() || "mintpy" };
}

function buildSourceSelectorFields(
  mintpyRelDir?: string,
  cfGridRelPath?: string,
): { mintpy_rel_dir?: string; cf_grid_rel_path?: string } {
  const hasMintpy = mintpyRelDir !== undefined;
  const hasCf = cfGridRelPath !== undefined;
  if (hasMintpy && hasCf) {
    throw new Error(
      "INVALID_SOURCE_SELECTOR: provide either mintpy_rel_dir or cf_grid_rel_path, not both.",
    );
  }
  if (hasCf) {
    const cleanCf = cfGridRelPath.trim();
    if (!cleanCf) {
      throw new Error("INVALID_SOURCE_SELECTOR: cf_grid_rel_path must not be empty.");
    }
    return { cf_grid_rel_path: cleanCf };
  }
  if (hasMintpy) {
    const cleanMintpy = mintpyRelDir.trim();
    if (!cleanMintpy) {
      throw new Error("INVALID_SOURCE_SELECTOR: mintpy_rel_dir must not be empty.");
    }
    return { mintpy_rel_dir: cleanMintpy };
  }
  throw new Error(
    "INVALID_SOURCE_SELECTOR: must provide exactly one of mintpy_rel_dir or cf_grid_rel_path.",
  );
}

/**
 * Builds the exact IPC payload expected by Rust `insar_ts_query_point`
 * (`InsarTsQueryPointIpcRequest` with `#[serde(flatten)]` + `deny_unknown_fields`).
 *
 * Strict XOR contract: callers must provide **exactly one** non-empty selector
 * (`mintpy_rel_dir` or `cf_grid_rel_path`). Empty or whitespace-only explicit
 * selectors are rejected immediately (mirroring Rust `validate_ts_source`).
 * Legacy omitted MintPy callers should resolve defaults via `resolveTsSourcePayloadArgs`.
 */
export function buildQueryPointPayload(
  request: InsarTsQueryPointRequest,
): InsarTsQueryPointRequest {
  const payload: InsarTsQueryPointRequest = {
    workspace_dir: request.workspace_dir.trim(),
    ...buildSourceSelectorFields(request.mintpy_rel_dir, request.cf_grid_rel_path),
  };
  if (typeof request.conda_env_path === "string" && request.conda_env_path.trim().length > 0) {
    payload.conda_env_path = request.conda_env_path.trim();
  }
  const hasLatLon = isFiniteNumber(request.lat) && isFiniteNumber(request.lon);
  const hasRowCol = isFiniteNumber(request.row) && isFiniteNumber(request.col);
  const hasAnyLatLon = request.lat !== undefined || request.lon !== undefined;
  const hasAnyRowCol = request.row !== undefined || request.col !== undefined;
  if (hasAnyLatLon && hasAnyRowCol) {
    throw new Error("INVALID_COORDS: specify either (lat, lon) or (row, col), not both.");
  }
  if (hasLatLon) {
    payload.lat = request.lat;
    payload.lon = request.lon;
  } else if (hasRowCol) {
    payload.row = Math.trunc(request.row as number);
    payload.col = Math.trunc(request.col as number);
  } else {
    throw new Error("INVALID_COORDS: provide a complete (lat, lon) or (row, col) coordinate pair.");
  }
  if (request.fit_model) payload.fit_model = request.fit_model;
  if (request.step_date !== undefined) {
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
 *
 * Strict XOR contract: callers must provide **exactly one** non-empty selector
 * (`mintpy_rel_dir` or `cf_grid_rel_path`); whitespace-only explicit selectors fail closed.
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
    ...buildSourceSelectorFields(request.mintpy_rel_dir, request.cf_grid_rel_path),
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
    ...buildSourceSelectorFields(request.mintpy_rel_dir, request.cf_grid_rel_path),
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
    ...buildSourceSelectorFields(request.mintpy_rel_dir, request.cf_grid_rel_path),
  };
  if (typeof request.conda_env_path === "string" && request.conda_env_path.trim().length > 0) {
    payload.conda_env_path = request.conda_env_path.trim();
  }
  const hasCompareMintpy = request.compare_mintpy_rel_dir !== undefined;
  const hasCompareCf = request.compare_cf_grid_rel_path !== undefined;
  if (hasCompareMintpy && hasCompareCf) {
    throw new Error(
      "INVALID_SOURCE_SELECTOR: provide either compare_mintpy_rel_dir or compare_cf_grid_rel_path, not both.",
    );
  }
  if (typeof request.compare_cf_grid_rel_path === "string") {
    const clean = request.compare_cf_grid_rel_path.trim();
    if (!clean) {
      throw new Error("INVALID_SOURCE_SELECTOR: compare_cf_grid_rel_path must not be empty.");
    }
    payload.compare_cf_grid_rel_path = clean;
  } else if (typeof request.compare_mintpy_rel_dir === "string") {
    const clean = request.compare_mintpy_rel_dir.trim();
    if (clean.length > 0) {
      payload.compare_mintpy_rel_dir = clean;
    }
  }
  if (
    isFiniteNumber(request.max_adjacent_gradient_mm_per_px) &&
    request.max_adjacent_gradient_mm_per_px >= 0
  ) {
    payload.max_adjacent_gradient_mm_per_px = request.max_adjacent_gradient_mm_per_px;
  }
  return payload;
}

export function buildListCfGridsPayload(
  request: InsarTsListCfGridsRequest,
): InsarTsListCfGridsRequest {
  const payload: InsarTsListCfGridsRequest = {
    workspace_dir: request.workspace_dir.trim(),
  };
  if (isFiniteNumber(request.max_depth)) {
    payload.max_depth = Math.max(1, Math.min(4, Math.trunc(request.max_depth)));
  }
  return payload;
}

export function buildRenderCfGridOverlayPayload(
  request: InsarTsRenderCfGridOverlayRequest,
): InsarTsRenderCfGridOverlayRequest {
  const rel = request.cf_grid_rel_path.trim();
  if (!rel) {
    throw new Error("INVALID_SOURCE_SELECTOR: cf_grid_rel_path must not be empty.");
  }
  const payload: InsarTsRenderCfGridOverlayRequest = {
    workspace_dir: request.workspace_dir.trim(),
    cf_grid_rel_path: rel,
    layer: request.layer,
  };
  if (request.epoch_date !== undefined && request.epoch_date.trim().length > 0) {
    const norm = normalizeYyyyMmDd(request.epoch_date);
    if (!norm) {
      throw new Error("INVALID_EPOCH_DATE: epoch_date must be YYYYMMDD or YYYY-MM-DD.");
    }
    payload.epoch_date = norm;
  }
  if (isFiniteNumber(request.min_coherence)) {
    payload.min_coherence = request.min_coherence;
  }
  if (typeof request.use_valid_mask === "boolean") {
    payload.use_valid_mask = request.use_valid_mask;
  }
  if (isFiniteNumber(request.vabs_override)) {
    payload.vabs_override = request.vabs_override;
  }
  if (isFiniteNumber(request.max_dim)) {
    payload.max_dim = Math.max(64, Math.min(1024, Math.trunc(request.max_dim)));
  }
  if (typeof request.colormap_override === "string" && request.colormap_override.trim().length > 0) {
    payload.colormap_override = request.colormap_override.trim();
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

/** Escapes a string CSV cell with RFC-4180 quoting and spreadsheet formula-prefix neutralization. */
export function escapeCsvStringCell(raw: string): string {
  const needsFormulaGuard = /^[=+\-@\t\r]/.test(raw);
  const safe = needsFormulaGuard ? `'${raw}` : raw;
  if (/[",\r\n]/.test(safe) || needsFormulaGuard) {
    return `"${safe.replace(/"/g, '""')}"`;
  }
  return safe;
}

/** Sanitizes the optional epoch date for safe CSV download filenames. */
export function sanitizeProfileCsvFilename(epochDate?: string | null): string {
  const clean = normalizeYyyyMmDd(epochDate);
  return `eostage_profile_${clean ?? "latest"}.csv`;
}

/**
 * Formats spatial profile samples as RFC-4180-safe CSV.
 * Preserves finite `0` / `0.000` verbatim, emits empty cells for masked or
 * non-finite values, and neutralizes spreadsheet formula prefixes on text cells.
 */
export function formatProfileSamplesCsv(profile: InsarTsQueryProfileResponse): string {
  const metaParts = [
    `los_sign=${profile.los_sign}`,
    `epoch_date=${normalizeYyyyMmDd(profile.epoch_date) ?? "latest"}`,
    `requested_swath_width_m=${isFiniteNumber(profile.swath_width_m) ? profile.swath_width_m : 0}`,
    isFiniteNumber(profile.effective_swath_width_m)
      ? `effective_swath_width_m=${profile.effective_swath_width_m}`
      : null,
    isFiniteNumber(profile.wavelength_m) ? `wavelength_m=${profile.wavelength_m}` : null,
  ].filter((x): x is string => x !== null);
  const metaLine = escapeCsvStringCell(`# EOStage Profile Transect (${metaParts.join(", ")})`);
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
      escapeCsvStringCell(String(s.aliasing_risk ?? "none")),
    ].join(","),
  );

  return [metaLine, header, ...rows].join("\n");
}

/**
 * Formats a point displacement time-series response as an RFC-4180-safe CSV
 * with exact fit-model and physical provenance headers (never mislabeling
 * `linear_step` as `linear` or fabricating missing `fitted_mm` values).
 */
export function formatPointSeriesCsv(params: {
  row?: number | null;
  col?: number | null;
  lat?: number | null;
  lon?: number | null;
  fitModel: string;
  stepDate?: string | null;
  losSign?: string | null;
  wavelengthM?: number | null;
  orbitDirection?: string | null;
  compareReferenceApplied?: boolean;
  dates: readonly string[];
  rawMm?: readonly number[];
  correctedMm: readonly number[];
  fittedMm?: readonly number[];
  residualMm?: readonly number[];
}): string {
  const metaParts = [
    `fit_model=${params.fitModel}`,
    params.stepDate ? `step_date=${normalizeYyyyMmDd(params.stepDate) ?? params.stepDate}` : null,
    params.losSign ? `los_sign=${params.losSign}` : null,
    isFiniteNumber(params.wavelengthM) ? `wavelength_m=${params.wavelengthM}` : null,
    params.orbitDirection ? `orbit_direction=${params.orbitDirection}` : null,
    `compare_reference_applied=${params.compareReferenceApplied === true ? "true" : "false"}`,
    isFiniteNumber(params.row) ? `row=${params.row}` : null,
    isFiniteNumber(params.col) ? `col=${params.col}` : null,
    isFiniteNumber(params.lat) ? `lat=${params.lat.toFixed(6)}` : null,
    isFiniteNumber(params.lon) ? `lon=${params.lon.toFixed(6)}` : null,
  ].filter((x): x is string => x !== null);
  const metaLine = escapeCsvStringCell(
    `# EOStage InSAR Point Time Series (${metaParts.join(", ")})`,
  );
  const header = "date,raw_mm,corrected_mm,fitted_mm,residual_mm";
  const fmtOpt = (v: number | undefined): string => (isFiniteNumber(v) ? v.toFixed(3) : "");
  const rows = params.dates.map((d, i) => {
    const hasFit = params.fittedMm && params.fittedMm.length === params.dates.length;
    const fitVal = hasFit ? params.fittedMm?.[i] : undefined;
    const resVal =
      params.residualMm && params.residualMm.length === params.dates.length
        ? params.residualMm[i]
        : hasFit && isFiniteNumber(params.correctedMm[i]) && isFiniteNumber(fitVal)
          ? params.correctedMm[i] - fitVal
          : undefined;
    return [
      escapeCsvStringCell(d),
      fmtOpt(params.rawMm?.[i]),
      fmtOpt(params.correctedMm[i]),
      fmtOpt(fitVal),
      fmtOpt(resVal),
    ].join(",");
  });
  return [metaLine, header, ...rows].join("\n");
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

export async function insarTsListCfGrids(
  request: InsarTsListCfGridsRequest,
): Promise<InsarTsListCfGridsResponse> {
  const payload = buildListCfGridsPayload(request);
  if (testAdapter?.listCfGrids) {
    return testAdapter.listCfGrids(payload);
  }
  return invokeInsarTs<InsarTsListCfGridsResponse>("insar_ts_list_cf_grids", {
    request: payload,
  });
}

export async function insarTsRenderCfGridOverlay(
  request: InsarTsRenderCfGridOverlayRequest,
): Promise<InsarTsRenderCfGridOverlayResponse> {
  const payload = buildRenderCfGridOverlayPayload(request);
  if (testAdapter?.renderCfGridOverlay) {
    return testAdapter.renderCfGridOverlay(payload);
  }
  return invokeInsarTs<InsarTsRenderCfGridOverlayResponse>("insar_ts_render_cf_grid_overlay", {
    request: payload,
  });
}
