import { subscribeDesktopHostEvent } from "../../lib/desktopHostEvents.ts";

async function checkTauriDesktopHost(): Promise<boolean> {
  try {
    const { isTauriDesktopHost } = await import("../../lib/bridge.ts");
    return isTauriDesktopHost();
  } catch {
    return false;
  }
}

async function invokeInsar<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!(await checkTauriDesktopHost())) {
    throw new Error(`${command} requires the Tauri desktop runtime.`);
  }
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(command, args);
}

export interface InsarOperatorDescriptor {
  id: string;
  display_name: string;
  category: string;
  source_kind: string;
  installed: boolean;
  license_boundary: string;
  summary: string;
  install_hint?: string | null;
  stage_names: string[];
}

export interface InsarProbeRequest {
  input_dir: string;
  conda_env_path?: string | null;
}

export interface InsarProbeResponse {
  ok: boolean;
  conda_env_prefix: string;
  python_path: string;
  probe: {
    pair_count: number;
    epoch_count: number;
    epochs: string[];
    has_common_overlap: boolean;
    needs_clip_align: boolean;
    common_bounds?: number[] | null;
    crs_epsg?: number | null;
    crs_consistent: boolean;
    pixel_size?: number[] | null;
    common_dims?: number[] | null;
    estimated_stack_mb: number;
    conncomp_count: number;
    water_mask_count: number;
    shp_dbf_exceeds_255?: boolean;
    mintpy_ready?: boolean;
    packages?: Record<string, string | null>;
    source_kind?: string;
    band?: string;
    wavelength_m?: number | null;
    available_frequencies?: string[];
    common_polarizations?: string[];
    ionosphere_available_count?: number;
  };
}

export interface InsarClipAlignRequest {
  input_dir: string;
  workspace_dir: string;
  conda_env_path?: string | null;
}

export interface InsarClipAlignResponse {
  ok: boolean;
  workspace_dir: string;
  aligned_dir: string;
  coherence_table_path: string;
  manifest_path: string;
  result: Record<string, unknown>;
}

export interface InsarPipelineConfigParams {
  conda_env_path?: string | null;
  network_coherence_based?: boolean;
  network_min_coherence?: number;
  network_keep_min_span_tree?: boolean;
  reference_lalo?: string | null;
  unwrap_error_method?: "no" | "bridging" | "phase_closure" | "bridging+phase_closure" | "bridging_phase_closure" | "auto" | string;
  troposphere?: "pyaps" | "opera" | "gacos" | "height_correlation" | "no" | string;
  tropo_method?: "pyaps" | "opera" | "gacos" | "height_correlation" | "no" | string;
  unwrap_conn_comp_min_area?: number;
  inversion_weight_func?: string;
  inversion_mask_dataset?: string;
  inversion_mask_threshold?: number;
  force_restart?: boolean;
  auto_clip_align?: boolean;
  custom_cfg_path?: string | null;
  allow_temp_for_test?: boolean;
  nisar_apply_ionosphere_correction?: boolean;
  nisar_frequency?: "A" | "B" | string;
  nisar_polarization?: string | null;
  solid_earth_tides?: boolean;
  deramp?: "no" | "linear" | "quadratic" | string;
  topographic_residual?: boolean;
  topographic_residual_step_func_date?: string | null;
  unwrap_error_ramp?: "no" | "linear" | "quadratic" | string;
  unwrap_error_bridge_pts_radius?: number;
  study_area_preset_id?: string | null;
}

export type InsarPipelineEvent =
  | {
      type: "run_started";
      run_id: string;
      workspace_dir: string;
      total_steps: number;
      timestamp: string;
    }
  | {
      type: "step_started";
      run_id: string;
      workspace_dir: string;
      step: string;
      step_index: number;
      timestamp: string;
    }
  | {
      type: "step_finished";
      run_id: string;
      workspace_dir: string;
      step: string;
      status: string;
      duration_ms: number;
      fingerprint?: string | null;
      skipped_cached: boolean;
      message?: string | null;
      timestamp: string;
    }
  | {
      type: "activity_delta";
      run_id: string;
      workspace_dir: string;
      step: string;
      log_lines: string[];
      timestamp: string;
    }
  | {
      type: "state_snapshot";
      run_id: string;
      workspace_dir: string;
      status: InsarPipelineRunStatus;
      timestamp: string;
    }
  | {
      type: "run_finished";
      run_id: string;
      workspace_dir: string;
      status: InsarPipelineRunStatus;
      timestamp: string;
    }
  | {
      type: "run_error";
      run_id: string;
      workspace_dir: string;
      step?: string | null;
      error: InsarErrorPrescription;
      cancelled: boolean;
      timestamp: string;
    };

function normalizePipelinePath(raw: string): string {
  return raw.trim().replace(/\\/g, "/").replace(/\/+$/, "");
}

const MAX_PIPELINE_LOGS_TAIL = 200;
const PIPELINE_STAGE_STEPS = new Set([
  "load_data",
  "modify_network",
  "reference_point",
  "correct_unwrap_error",
  "invert_network",
  "correct_SET",
  "correct_troposphere",
]);

export function normalizePipelineLogStage(step: string | null | undefined): string {
  if (!step) return "workspace_prepare";
  if (step === "probe" || step === "clip_align" || step === "adapt_nisar_gunw") {
    return "workspace_prepare";
  }
  if (step === "apply_corrections" || step === "query_result") return "post_process";
  return step;
}

/**
 * Pure reducer applying structured `insar:pipeline-event` updates onto
 * `InsarPipelineRunStatus`, filtering cross-workspace or stale run events.
 */
export function applyInsarPipelineEvent(
  prev: InsarPipelineRunStatus | null,
  evt: InsarPipelineEvent,
  targetWorkspaceDir?: string,
): InsarPipelineRunStatus | null {
  if (targetWorkspaceDir) {
    if (normalizePipelinePath(evt.workspace_dir) !== normalizePipelinePath(targetWorkspaceDir)) {
      return prev;
    }
  }

  if (evt.type === "run_started") {
    return {
      run_id: evt.run_id,
      workspace_dir: evt.workspace_dir,
      mintpy_dir:
        prev && normalizePipelinePath(prev.workspace_dir) === normalizePipelinePath(evt.workspace_dir)
          ? prev.mintpy_dir
          : `${evt.workspace_dir.replace(/[\\/]+$/, "")}/mintpy`,
      state: "running",
      current_step: "probe",
      stages: [],
      cfg_path:
        prev && normalizePipelinePath(prev.workspace_dir) === normalizePipelinePath(evt.workspace_dir)
          ? prev.cfg_path
          : `${evt.workspace_dir.replace(/[\\/]+$/, "")}/mintpy/smallbaselineApp.cfg`,
      timeseries_base_path: null,
      timeseries_base_sha256: null,
      peak_memory_bytes: null,
      mode_quality: null,
      updated_at: evt.timestamp,
      error: null,
      logs_tail: [],
      logs_by_step: [],
    };
  }

  if (evt.type === "state_snapshot") {
    return {
      ...evt.status,
      logs_by_step: prev?.run_id === evt.status.run_id ? prev.logs_by_step : evt.status.logs_by_step,
    };
  }

  if (evt.type === "run_finished") {
    return {
      ...evt.status,
      logs_by_step: prev?.run_id === evt.status.run_id ? prev.logs_by_step : evt.status.logs_by_step,
    };
  }

  if (prev && prev.run_id && prev.run_id !== evt.run_id) {
    return prev;
  }

  const base: InsarPipelineRunStatus = prev ?? {
    run_id: evt.run_id,
    workspace_dir: evt.workspace_dir,
    mintpy_dir: `${evt.workspace_dir.replace(/[\\/]+$/, "")}/mintpy`,
    state: "running",
    current_step: null,
    stages: [],
    cfg_path: `${evt.workspace_dir.replace(/[\\/]+$/, "")}/mintpy/smallbaselineApp.cfg`,
    timeseries_base_path: null,
    timeseries_base_sha256: null,
    peak_memory_bytes: null,
    mode_quality: null,
    updated_at: evt.timestamp,
    error: null,
    logs_tail: [],
  };

  if (evt.type === "step_started") {
    return {
      ...base,
      state: "running",
      current_step: evt.step,
      updated_at: evt.timestamp,
    };
  }

  if (evt.type === "activity_delta") {
    const merged = [...base.logs_tail, ...evt.log_lines];
    const bounded =
      merged.length > MAX_PIPELINE_LOGS_TAIL
        ? merged.slice(merged.length - MAX_PIPELINE_LOGS_TAIL)
        : merged;
    const normalizedStep = normalizePipelineLogStage(evt.step);
    const prevTagged = base.logs_by_step ?? [];
    const addedTagged = evt.log_lines.map((line) => ({ step: normalizedStep, line }));
    const mergedTagged = [...prevTagged, ...addedTagged];
    const boundedTagged =
      mergedTagged.length > MAX_PIPELINE_LOGS_TAIL
        ? mergedTagged.slice(mergedTagged.length - MAX_PIPELINE_LOGS_TAIL)
        : mergedTagged;
    return {
      ...base,
      logs_tail: bounded,
      logs_by_step: boundedTagged,
      updated_at: evt.timestamp,
    };
  }

  if (evt.type === "step_finished") {
    if (!PIPELINE_STAGE_STEPS.has(evt.step)) {
      return {
        ...base,
        updated_at: evt.timestamp,
      };
    }
    const nextRec: InsarStageRecord = {
      step: evt.step,
      status: evt.status,
      fingerprint: evt.fingerprint ?? "",
      duration_ms: evt.duration_ms,
      skipped_cached: evt.skipped_cached,
      finished_at: evt.timestamp,
      message: evt.message ?? null,
    };
    const nextStages = base.stages.filter((s) => s.step !== evt.step);
    nextStages.push(nextRec);
    return {
      ...base,
      stages: nextStages,
      updated_at: evt.timestamp,
    };
  }

  if (evt.type === "run_error") {
    return {
      ...base,
      state: evt.cancelled ? "cancelled" : "failed",
      current_step: evt.step ?? base.current_step,
      error: evt.error,
      updated_at: evt.timestamp,
    };
  }

  return prev;
}

export function subscribeInsarPipelineEvents(
  handler: (evt: InsarPipelineEvent) => void,
): () => void {
  return subscribeDesktopHostEvent<InsarPipelineEvent>("insar:pipeline-event", handler);
}

export interface InsarPipelineRunRequest {
  input_dir: string;
  workspace_dir: string;
  params?: InsarPipelineConfigParams;
}

export interface InsarStageRecord {
  step: string;
  status: string;
  fingerprint: string;
  duration_ms: number;
  skipped_cached: boolean;
  finished_at: string;
  message?: string | null;
}

export interface InsarErrorPrescription {
  code: string;
  summary: string;
  actionable_fix: string;
}

export interface InsarPipelineRunStatus {
  run_id: string;
  workspace_dir: string;
  mintpy_dir: string;
  state: "running" | "completed" | "failed" | "cancelled" | string;
  current_step?: string | null;
  stages: InsarStageRecord[];
  cfg_path: string;
  timeseries_base_path?: string | null;
  timeseries_base_sha256?: string | null;
  peak_memory_bytes?: number | null;
  mode_quality?: InsarModeQualityVerdict | null;
  updated_at: string;
  error?: InsarErrorPrescription | null;
  logs_tail: string[];
  /** Client-side stage attribution for `activity_delta` log lines (never required on wire). */
  logs_by_step?: Array<{ step: string; line: string }>;
}

export type InsarModeQualityStatus = "PASS" | "RISK" | "FAIL" | string;

export interface InsarModeQualityReason {
  code: string;
  severity: InsarModeQualityStatus;
  message: string;
  [detail: string]: unknown;
}

export interface InsarModeQualityVerdict {
  contract_version: number;
  schema_version: number;
  base_mode: string;
  corrected_mode: string;
  mode: string;
  comparison_scope: string;
  status: InsarModeQualityStatus;
  verdict_id: string;
  provenance: {
    base_mode: string;
    corrected_mode: string;
    base_observed_modes: string[];
    corrected_observed_modes: string[];
    corrected_inputs_distinct: boolean;
    signal_mask?: string | null;
    base_timeseries_mode: string;
    base_velocity_mode: string;
    corrected_timeseries_mode: string;
    corrected_velocity_mode: string;
  };
  reasons: InsarModeQualityReason[];
  metrics: {
    stable_rms?: {
      pixel_count: number;
      no_median_mm?: number | null;
      corrected_median_mm?: number | null;
      no_p95_mm?: number | null;
      corrected_p95_mm?: number | null;
      median_ratio?: number | null;
      p95_ratio?: number | null;
    };
    dem_correlation?: {
      no?: number | null;
      corrected?: number | null;
      signed_delta: number | null;
      magnitude_delta?: number | null;
      absolute_change: number | null;
    };
    valid_pixels?: {
      no?: number;
      corrected?: number;
      retention_ratio?: number | null;
    };
    high_signal_retention?: {
      verification_status?: string;
      method?: string;
      mask_path?: string | null;
      paired_pixel_count?: number;
      pixel_count?: number;
      retention_ratio?: number | null;
      field_correlation?: number | null;
    };
    temporal_coherence?: { p05?: number | null; p50?: number | null; p95?: number | null };
    velocity?: Record<string, unknown>;
    [metric: string]: unknown;
  };
  thresholds: Record<string, unknown>;
  inputs: Record<string, unknown>;
}

export interface InsarApplyCorrectionsRequest {
  workspace_dir: string;
  conda_env_path?: string | null;
  reference_lalo?: string | null;
  reference_date?: string | null;
  deramp?: "no" | "linear" | "quadratic" | string;
  troposphere?: "no" | "height_correlation" | string;
  topographic_residual?: boolean;
  step_func_date?: string | null;
  study_area_preset_id?: string | null;
  temporal_coherence_threshold?: number;
  memory_budget_mb?: number;
  signal_mask?: string | null;
}

export interface InsarQueryResultRequest {
  workspace_dir: string;
  conda_env_path?: string | null;
  preview_path?: string | null;
  signal_mask?: string | null;
  colormap?: string | null;
  min_spatial_coh?: number | null;
  max_velocity_std_mm_yr?: number | null;
  vabs_override_mm_yr?: number | null;
  stretch_mode?: "auto" | "symmetric" | "asymmetric" | string | null;
  vmin_override_mm_yr?: number | null;
  vmax_override_mm_yr?: number | null;
}

export interface InsarQueryPixelRequest {
  workspace_dir: string;
  conda_env_path?: string | null;
  lat?: number;
  lon?: number;
  row?: number;
  col?: number;
  fit_model?: "linear" | "linear_seasonal";
  compare_reference_lalo?: string | null;
}

export interface InsarExportRequest {
  workspace_dir: string;
  format: "geotiff" | "gpkg" | "shp" | "csv" | "qc_brief";
  output_path: string;
  conda_env_path?: string | null;
  start_date?: string;
  end_date?: string;
  date_step?: number;
  max_points?: number;
  lat?: number;
  lon?: number;
  row?: number;
  col?: number;
  ref_row?: number;
  ref_col?: number;
  compare_reference_lalo?: string;
  fit_model?: "linear" | "linear_seasonal" | "linear_step";
  step_date?: string;
}

export interface InsarTransitWeatherRequest {
  latitude: number;
  longitude: number;
  dates: string[];
  workspace_dir?: string;
}

export interface InsarTransitWeatherSample {
  date: string;
  precipitation_mm: number | null;
  temperature_mean_c: number | null;
  wind_speed_max_kmh: number | null;
  atmospheric_risk: string;
  /** Optional epoch-aligned wet zenith delay (mm) when atmospheric sounding data is supplied. */
  zwd_mm?: number | null;
  /** Optional epoch-aligned radar LOS atmospheric delay estimate (mm) when supplied. */
  los_delay_est_mm?: number | null;
}

export interface InsarTransitWeatherReport {
  ok: boolean;
  latitude: number;
  longitude: number;
  samples: InsarTransitWeatherSample[];
  flagged_dates: string[];
  summary_note: string;
  provider?: string | null;
  native_catalog_tier_available?: string | null;
  tcwv_kg_m2?: number | null;
  surface_pressure_hpa?: number | null;
  zhd_mm?: number | null;
  zwd_mm?: number | null;
  ztd_mm?: number | null;
  los_delay_est_mm?: number | null;
  stratified_gradient_mm_km?: number | null;
  precip_6h_mm?: number | null;
}

export const SHP_DBF_FIXED_COLUMNS = 7;
export const SHP_DBF_MAX_COLUMNS = 255;

/** Evaluates ESRI Shapefile .dbf 255-column limit before invoking export. */
export function willShapefileExceedDbfLimit(epochCount: number): boolean {
  return SHP_DBF_FIXED_COLUMNS + Math.max(0, Math.floor(epochCount)) > SHP_DBF_MAX_COLUMNS;
}

export interface InsarMintpyTestAdapter {
  listOperators?: () => Promise<InsarOperatorDescriptor[]>;
  probe?: (request: InsarProbeRequest) => Promise<InsarProbeResponse>;
  clipAlign?: (request: InsarClipAlignRequest) => Promise<InsarClipAlignResponse>;
  runPipeline?: (request: InsarPipelineRunRequest) => Promise<InsarPipelineRunStatus>;
  getRunStatus?: (workspaceDir: string) => Promise<InsarPipelineRunStatus>;
  cancelRun?: (workspaceDir: string) => Promise<boolean>;
  applyCorrections?: (request: InsarApplyCorrectionsRequest) => Promise<Record<string, unknown>>;
  queryResult?: (request: InsarQueryResultRequest) => Promise<Record<string, unknown>>;
  queryPixel?: (request: InsarQueryPixelRequest) => Promise<Record<string, unknown>>;
  exportResult?: (request: InsarExportRequest) => Promise<Record<string, unknown>>;
  checkTransitWeather?: (request: InsarTransitWeatherRequest) => Promise<InsarTransitWeatherReport>;
}

let testAdapter: InsarMintpyTestAdapter | null = null;

export function setInsarMintpyTestAdapterForTests(adapter: InsarMintpyTestAdapter | null): void {
  testAdapter = adapter;
}

export async function insarMintpyListOperators(): Promise<InsarOperatorDescriptor[]> {
  if (testAdapter?.listOperators) return testAdapter.listOperators();
  return invokeInsar<InsarOperatorDescriptor[]>("insar_mintpy_list_operators");
}

export async function insarMintpyProbe(request: InsarProbeRequest): Promise<InsarProbeResponse> {
  if (testAdapter?.probe) return testAdapter.probe(request);
  return invokeInsar<InsarProbeResponse>("insar_mintpy_probe", { request });
}

export async function insarMintpyClipAlign(request: InsarClipAlignRequest): Promise<InsarClipAlignResponse> {
  if (testAdapter?.clipAlign) return testAdapter.clipAlign(request);
  return invokeInsar<InsarClipAlignResponse>("insar_mintpy_clip_align", { request });
}

export async function insarMintpyRunPipeline(request: InsarPipelineRunRequest): Promise<InsarPipelineRunStatus> {
  if (testAdapter?.runPipeline) return testAdapter.runPipeline(request);
  return invokeInsar<InsarPipelineRunStatus>("insar_mintpy_run_pipeline", { request });
}

export async function insarMintpyGetRunStatus(workspaceDir: string): Promise<InsarPipelineRunStatus> {
  if (testAdapter?.getRunStatus) return testAdapter.getRunStatus(workspaceDir);
  return invokeInsar<InsarPipelineRunStatus>("insar_mintpy_get_run_status", {
    workspaceDir,
    workspace_dir: workspaceDir,
  });
}

export async function insarMintpyCancelRun(workspaceDir: string): Promise<boolean> {
  if (testAdapter?.cancelRun) return testAdapter.cancelRun(workspaceDir);
  return invokeInsar<boolean>("insar_mintpy_cancel_run", {
    workspaceDir,
    workspace_dir: workspaceDir,
  });
}

export async function insarMintpyApplyCorrections(
  request: InsarApplyCorrectionsRequest,
): Promise<Record<string, unknown>> {
  if (testAdapter?.applyCorrections) return testAdapter.applyCorrections(request);
  return invokeInsar<Record<string, unknown>>("insar_mintpy_apply_corrections", { request });
}

export async function insarMintpyQueryResult(
  request: InsarQueryResultRequest,
): Promise<Record<string, unknown>> {
  if (testAdapter?.queryResult) return testAdapter.queryResult(request);
  return invokeInsar<Record<string, unknown>>("insar_mintpy_query_result", { request });
}

export async function insarMintpyQueryPixel(
  request: InsarQueryPixelRequest,
): Promise<Record<string, unknown>> {
  if (testAdapter?.queryPixel) return testAdapter.queryPixel(request);
  return invokeInsar<Record<string, unknown>>("insar_mintpy_query_pixel", { request });
}

export async function insarMintpyExport(
  request: InsarExportRequest,
): Promise<Record<string, unknown>> {
  if (testAdapter?.exportResult) return testAdapter.exportResult(request);
  return invokeInsar<Record<string, unknown>>("insar_mintpy_export", { request });
}

export async function insarCheckTransitWeather(
  request: InsarTransitWeatherRequest,
): Promise<InsarTransitWeatherReport> {
  if (testAdapter?.checkTransitWeather) return testAdapter.checkTransitWeather(request);
  return invokeInsar<InsarTransitWeatherReport>("insar_check_transit_weather", { request });
}

export interface NisarRunOptionResolution {
  nisar_apply_ionosphere_correction?: boolean;
  nisar_frequency?: "A" | "B";
  nisar_polarization?: string | null;
}

/**
 * Resolves NISAR L2 GUNW pipeline options strictly from the resolved target
 * stack and explicit override parameters so HyP3/Workbench runs never leak or
 * drop `nisar_*` fields.
 */
/**
 * Pure helper computing the target source kind for a pipeline run without ever
 * leaking the hidden classic `activeStack` into Workbench-initiated runs.
 */
export function resolvePipelineTargetSourceKind(params: {
  invokedFromWorkbench: boolean;
  resolvedStackSourceKind?: string | null;
  projectL2Engine?: string | null;
  activeStackSourceKind?: string | null;
}): string | null {
  if (params.invokedFromWorkbench) {
    if (params.resolvedStackSourceKind) {
      return params.resolvedStackSourceKind;
    }
    return params.projectL2Engine === "nisar_l2_local" ? "nisar_gunw" : null;
  }
  return params.activeStackSourceKind ?? null;
}

export function resolveNisarPipelineOptions(
  targetSourceKind: string | null | undefined,
  state: {
    applyIonosphere: boolean;
    frequency: "A" | "B";
    polarization: string;
  },
  overrideParams?: Record<string, unknown> | null,
): NisarRunOptionResolution {
  if (targetSourceKind !== "nisar_gunw") {
    return {};
  }
  const applyIono =
    typeof overrideParams?.nisar_apply_ionosphere_correction === "boolean"
      ? overrideParams.nisar_apply_ionosphere_correction
      : state.applyIonosphere;
  const rawFreq =
    typeof overrideParams?.nisar_frequency === "string" && overrideParams.nisar_frequency.trim()
      ? overrideParams.nisar_frequency.trim().toUpperCase()
      : state.frequency;
  const frequency: "A" | "B" = rawFreq === "B" || rawFreq === "FREQUENCYB" ? "B" : "A";
  const rawPol =
    overrideParams && "nisar_polarization" in overrideParams
      ? typeof overrideParams.nisar_polarization === "string"
        ? overrideParams.nisar_polarization.trim().toUpperCase()
        : ""
      : state.polarization.trim().toUpperCase();
  const polarization = rawPol && rawPol !== "AUTO" ? rawPol : null;
  return {
    nisar_apply_ionosphere_correction: applyIono,
    nisar_frequency: frequency,
    nisar_polarization: polarization,
  };
}
