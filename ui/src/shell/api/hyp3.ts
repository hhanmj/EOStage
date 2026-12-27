import type { SceneRow } from "../../lib/bridge.ts";

export type Hyp3Deployment = "basic" | "plus";
export type Hyp3JobType =
  | "RTC_GAMMA"
  | "INSAR_GAMMA"
  | "INSAR_ISCE_BURST"
  | "INSAR_ISCE_MULTI_BURST"
  | (string & {});
export type Hyp3StatusCode = "PENDING" | "RUNNING" | "SUCCEEDED" | "FAILED";
export type Hyp3EarthdataReadiness = "ready" | "missing" | "invalid" | "unavailable";
export type Hyp3MintpyTropoMethod = "pyaps" | "opera" | "gacos" | "height_correlation" | "no";
export type Hyp3MintpyUnwrapErrorMethod = "no" | "bridging" | "phase_closure" | "bridging_phase_closure";

export interface Hyp3Prefs {
  deployment: Hyp3Deployment;
  default_output_dir: string | null;
  anonymize_remote_job_name?: boolean;
  auto_download_succeeded?: boolean;
}

export type Hyp3ProductLayerRole =
  | "unwrapped_phase"
  | "coherence"
  | "connected_components"
  | "dem"
  | "look_vector_theta"
  | "look_vector_phi"
  | "wrapped_phase"
  | "water_mask"
  | "displacement"
  | "rtc_backscatter"
  | "incidence_angle_map"
  | "scattering_area"
  | "layover_shadow_mask"
  | "rgb_browse"
  | "metadata"
  | "other";

export interface Hyp3ProductLayerEntry {
  role: Hyp3ProductLayerRole;
  archive_path: string;
  required: boolean;
  mintpy_field?: string | null;
}

export interface Hyp3ProductManifest {
  job_type: Hyp3JobType;
  total_entries: number;
  layers: Hyp3ProductLayerEntry[];
  missing_required: Hyp3ProductLayerRole[];
  degraded_optional: Hyp3ProductLayerRole[];
  mintpy_ready: boolean;
  mintpy_has_conncomp: boolean;
  valid: boolean;
}

export interface Hyp3LocalDownloadRecord {
  saved_path: string;
  bytes_written: number;
  downloaded_at: string;
  task_id?: string | null;
  exists_on_disk: boolean;
  product_manifest?: Hyp3ProductManifest | null;
}

export interface Hyp3JobFile {
  filename: string;
  size?: number | null;
  url: string;
  s3?: { bucket: string; key: string } | null;
}

export interface Hyp3JobRecord {
  job_id: string;
  user_id?: string | null;
  job_type: Hyp3JobType;
  name?: string | null;
  status_code: Hyp3StatusCode;
  request_time?: string | null;
  expiration_time?: string | null;
  credit_cost?: number | null;
  job_parameters: Record<string, unknown>;
  files: Hyp3JobFile[];
  browse_images?: string[];
  thumbnail_images?: string[];
  logs?: string[];
}

export interface Hyp3TrackedJob {
  deployment: Hyp3Deployment;
  job: Hyp3JobRecord;
  last_synced_at: string;
  local_project_name?: string | null;
  local_downloads: Record<string, Hyp3LocalDownloadRecord>;
}

export interface Hyp3DownloadProgress {
  deployment: Hyp3Deployment;
  job_id: string;
  filename: string;
  status: "downloading" | "completed" | "completed_with_task_error" | "cancelled" | "failed" | string;
  bytes_downloaded: number;
  total_bytes: number | null;
  speed_bps: number;
  local_path: string | null;
  error: string | null;
  destination_path?: string | null;
  file_saved?: boolean;
  task_recorded?: boolean;
  task_id?: string | null;
  task_record_error?: string | null;
}

export interface Hyp3StateSnapshot {
  earthdata_readiness: Hyp3EarthdataReadiness;
  prefs: Hyp3Prefs;
  jobs: Hyp3TrackedJob[];
  active_downloads: Hyp3DownloadProgress[];
}

export interface Hyp3UserProfile {
  user_id: string;
  credits_per_month?: number | null;
  remaining_credits?: number | null;
  application_status?: string | null;
  job_names?: string[];
  use_case?: string | null;
}

export interface Hyp3CostTable {
  rtc_gamma_by_resolution: Record<string, number>;
  insar_gamma_by_looks: Record<string, number>;
  insar_isce_burst_cost: number;
  insar_isce_multi_burst_by_looks: Record<string, Record<string, number>>;
  other_costs?: Record<string, unknown>;
}

export interface Hyp3AccountAndCosts {
  user: Hyp3UserProfile;
  costs: Hyp3CostTable;
  costs_from_server?: boolean;
}

export type Hyp3NewJobRequest =
  | {
      job_type: "RTC_GAMMA";
      name?: string | null;
      job_parameters: {
        granules: [string];
        resolution: 30 | 20 | 10;
        dem_name: "copernicus";
        radiometry: "gamma0" | "sigma0";
        scale: "power" | "decibel" | "amplitude";
        speckle_filter: boolean;
        dem_matching: boolean;
        include_dem: boolean;
        include_inc_map: boolean;
        include_scattering_area: boolean;
        include_rgb: boolean;
      };
    }
  | {
      job_type: "INSAR_GAMMA";
      name?: string | null;
      job_parameters: {
        granules: [string, string];
        looks: "20x4" | "10x2";
        phase_filter_parameter: number;
        include_dem: boolean;
        include_inc_map: boolean;
        include_look_vectors: boolean;
        include_los_displacement: boolean;
        include_displacement_maps: boolean;
        include_wrapped_phase: boolean;
        apply_water_mask: boolean;
      };
    }
  | {
      job_type: "INSAR_ISCE_BURST";
      name?: string | null;
      job_parameters: {
        granules: [string, string];
        looks: "20x4" | "10x2" | "5x1";
        apply_water_mask: boolean;
      };
    }
  | {
      job_type: "INSAR_ISCE_MULTI_BURST";
      name?: string | null;
      job_parameters: {
        reference: string[];
        secondary: string[];
        looks: "20x4" | "10x2" | "5x1";
        apply_water_mask: boolean;
      };
    };

export interface Hyp3ValidateResponse {
  validation: {
    normalized_jobs: Hyp3NewJobRequest[];
    per_job_costs: number[];
    total_credits: number;
  };
  server_validated_count: number;
}

export interface Hyp3SubmitResponse {
  submitted_jobs: Hyp3TrackedJob[];
  confirmed_job_ids: string[];
  total_credits_estimated: number;
  partial_error: string | null;
  failed_from_index: number | null;
  local_persistence_status: "not_needed" | "persisted" | "failed";
  local_persistence_error: string | null;
  reconciliation_required: boolean;
  reconciliation_chunks: Array<{
    chunk_index: number;
    from_index: number;
    job_count: number;
    remote_names: string[];
    reason: string;
  }>;
}

export interface Hyp3SyncResponse {
  jobs: Hyp3TrackedJob[];
  truncated: boolean;
  synced_at: string;
}

export interface Hyp3DownloadStartResponse {
  progress: Hyp3DownloadProgress;
  already_downloaded: boolean;
  file_saved?: boolean;
  task_recorded?: boolean;
  task_id?: string | null;
  task_record_error?: string | null;
}

export interface Hyp3OpenDirResult {
  opened_dir: string;
}

export interface Hyp3LocalProductDetails {
  job_id: string;
  filename: string;
  saved_path: string;
  file_size_bytes: number;
  reference_granule?: string | null;
  secondary_granule?: string | null;
  reference_date?: string | null;
  secondary_date?: string | null;
  pass_direction?: string | null;
  bperp_m?: number | null;
  heading_deg?: number | null;
  looks?: string | null;
  dem_source?: string | null;
  unwrapping_type?: string | null;
  water_mask?: boolean | null;
  radar_lines?: number | null;
  radar_samples?: number | null;
  quicklook_png_data_url?: string | null;
  product_manifest?: Hyp3ProductManifest | null;
}

export interface Hyp3PrepareMintpyWorkspaceRequest {
  deployment: Hyp3Deployment;
  batch_name: string;
  workspace_dir?: string | null;
  use_gacos: boolean;
  tropo_method?: Hyp3MintpyTropoMethod | null;
  unwrap_error_method?: Hyp3MintpyUnwrapErrorMethod | null;
  coherence_threshold?: number | null;
  reference_lalo?: string | null;
}

export interface Hyp3MintpyWorkspaceResult {
  workspace_dir: string;
  unpacked_pair_count: number;
  total_pair_count: number;
  valid_bperp_count: number;
  cfg_path: string;
  prep_script_path: string;
  bperp_file_path: string;
  plot_script_path: string;
  run_script_sh_path: string;
  run_script_ps1_path: string;
  generated_files: string[];
  warnings: string[];
}

export interface Hyp3ResolvedBaselineEntry {
  granule_id: string;
  bperp_m: number;
  center_lat: number;
  center_lon: number;
  acquisition_datetime?: string | null;
}

export interface Hyp3BaselineStackResult {
  reference_granule_id: string;
  baselines: Record<string, Hyp3ResolvedBaselineEntry>;
  unresolved_ids: string[];
  source: string;
}

export interface Hyp3TestAdapter {
  getState?: () => Promise<Hyp3StateSnapshot>;
  savePrefs?: (prefs: Hyp3Prefs) => Promise<Hyp3Prefs>;
  refreshAccountAndCosts?: (deployment: Hyp3Deployment) => Promise<Hyp3AccountAndCosts>;
  validateJobs?: (deployment: Hyp3Deployment, jobs: Hyp3NewJobRequest[]) => Promise<Hyp3ValidateResponse>;
  submitJobs?: (deployment: Hyp3Deployment, jobs: Hyp3NewJobRequest[]) => Promise<Hyp3SubmitResponse>;
  syncJobs?: (deployment: Hyp3Deployment, nameFilter?: string | null) => Promise<Hyp3SyncResponse>;
  downloadFile?: (
    deployment: Hyp3Deployment,
    jobId: string,
    filename: string,
    outputDirOverride?: string | null
  ) => Promise<Hyp3DownloadStartResponse>;
  cancelDownload?: (deployment: Hyp3Deployment, jobId: string, filename: string) => Promise<boolean>;
  openOutputDir?: (
    deployment: Hyp3Deployment,
    jobId?: string | null,
    workspaceDir?: string | null
  ) => Promise<Hyp3OpenDirResult>;
  resolveBaselines?: (
    granuleIds: string[],
    referenceGranuleId?: string | null
  ) => Promise<Hyp3BaselineStackResult>;
  inspectLocalProduct?: (
    deployment: Hyp3Deployment,
    jobId: string,
    filename: string
  ) => Promise<Hyp3LocalProductDetails>;
  prepareMintpyWorkspace?: (
    request: Hyp3PrepareMintpyWorkspaceRequest
  ) => Promise<Hyp3MintpyWorkspaceResult>;
}

let testAdapter: Hyp3TestAdapter | null = null;

export function setHyp3TestAdapter(adapter: Hyp3TestAdapter | null): void {
  testAdapter = adapter;
}

export function getHyp3DefaultCosts(): Hyp3CostTable {
  return {
    rtc_gamma_by_resolution: { "30": 5, "20": 15, "10": 60 },
    insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
    insar_isce_burst_cost: 1,
    insar_isce_multi_burst_by_looks: {
      "20x4": {
        "1": 1, "2": 1, "3": 1, "4": 1, "5": 5,
        "6": 5, "7": 5, "8": 5, "9": 5, "10": 5,
        "11": 5, "12": 5, "13": 10, "14": 10, "15": 10,
      },
      "10x2": {
        "1": 1, "2": 1, "3": 1, "4": 5, "5": 5,
        "6": 5, "7": 5, "8": 5, "9": 5, "10": 10,
        "11": 10, "12": 10, "13": 10, "14": 10, "15": 10,
      },
      "5x1": {
        "1": 1, "2": 5, "3": 10, "4": 15, "5": 20,
        "6": 25, "7": 30, "8": 35, "9": 40, "10": 45,
        "11": 90, "12": 95, "13": 100, "14": 105, "15": 110,
      },
    },
  };
}

export function extractHyp3ErrorMessage(err: unknown, fallback = "HyP3 操作失败"): string {
  if (typeof err === "string" && err.trim()) return err.trim();
  if (err && typeof err === "object") {
    const rec = err as Record<string, unknown>;
    if (typeof rec.context === "string" && rec.context.trim()) return rec.context.trim();
    if (typeof rec.message === "string" && rec.message.trim()) return rec.message.trim();
  }
  return fallback;
}

/**
 * Extracts the real machine `error.code` from a shell error object so the
 * passive InSAR snapshot keeps the true diagnostic identity (for example
 * `HYP3_UNAUTHORIZED` or `MINTPY_ENV_MISSING`) instead of a generic label.
 * This never alters the user-visible message returned by
 * [`extractHyp3ErrorMessage`].
 */
export function extractInsarErrorCode(err: unknown): string | null {
  if (err && typeof err === "object") {
    const code = (err as Record<string, unknown>).code;
    if (typeof code === "string" && code.trim()) return code.trim();
  }
  return null;
}

export function isHyp3UnauthorizedError(err: unknown): boolean {
  if (err && typeof err === "object") {
    const code = (err as Record<string, unknown>).code;
    if (code === "HYP3_UNAUTHORIZED" || code === "HYP3_EDL_MISSING" || code === "HYP3_ASF_AUTH_REQUIRED") {
      return true;
    }
  }
  return false;
}

async function checkTauriDesktopHost(): Promise<boolean> {
  try {
    const { isTauriDesktopHost } = await import("../../lib/bridge.ts");
    return isTauriDesktopHost();
  } catch {
    return false;
  }
}

async function invokeHyp3<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!(await checkTauriDesktopHost())) {
    throw new Error("HyP3 云端处理仅支持在桌面端使用");
  }
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(command, args);
}

export async function hyp3GetState(): Promise<Hyp3StateSnapshot> {
  if (testAdapter?.getState) return testAdapter.getState();
  if (!(await checkTauriDesktopHost())) {
    return {
      earthdata_readiness: "missing",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: [],
      active_downloads: [],
    };
  }
  return invokeHyp3<Hyp3StateSnapshot>("hyp3_get_state");
}

export async function hyp3SavePrefs(prefs: Hyp3Prefs): Promise<Hyp3Prefs> {
  if (testAdapter?.savePrefs) return testAdapter.savePrefs(prefs);
  return invokeHyp3<Hyp3Prefs>("hyp3_save_prefs", { prefs });
}

export async function hyp3RefreshAccountAndCosts(
  deployment: Hyp3Deployment
): Promise<Hyp3AccountAndCosts> {
  if (testAdapter?.refreshAccountAndCosts) return testAdapter.refreshAccountAndCosts(deployment);
  return invokeHyp3<Hyp3AccountAndCosts>("hyp3_refresh_account_and_costs", { deployment });
}

export async function hyp3ValidateJobs(
  deployment: Hyp3Deployment,
  jobs: Hyp3NewJobRequest[]
): Promise<Hyp3ValidateResponse> {
  if (testAdapter?.validateJobs) return testAdapter.validateJobs(deployment, jobs);
  return invokeHyp3<Hyp3ValidateResponse>("hyp3_validate_jobs", { deployment, jobs });
}

export async function hyp3SubmitJobs(
  deployment: Hyp3Deployment,
  jobs: Hyp3NewJobRequest[]
): Promise<Hyp3SubmitResponse> {
  if (testAdapter?.submitJobs) return testAdapter.submitJobs(deployment, jobs);
  return invokeHyp3<Hyp3SubmitResponse>("hyp3_submit_jobs", { deployment, jobs });
}

export async function hyp3SyncJobs(
  deployment: Hyp3Deployment,
  nameFilter?: string | null
): Promise<Hyp3SyncResponse> {
  if (testAdapter?.syncJobs) return testAdapter.syncJobs(deployment, nameFilter ?? null);
  return invokeHyp3<Hyp3SyncResponse>("hyp3_sync_jobs", {
    deployment,
    nameFilter: nameFilter ?? null,
    name_filter: nameFilter ?? null,
  });
}

export async function hyp3DownloadFile(
  deployment: Hyp3Deployment,
  jobId: string,
  filename: string,
  outputDirOverride?: string | null
): Promise<Hyp3DownloadStartResponse> {
  if (testAdapter?.downloadFile) {
    return testAdapter.downloadFile(deployment, jobId, filename, outputDirOverride ?? null);
  }
  return invokeHyp3<Hyp3DownloadStartResponse>("hyp3_download_file", {
    deployment,
    jobId,
    job_id: jobId,
    filename,
    outputDirOverride: outputDirOverride ?? null,
    output_dir_override: outputDirOverride ?? null,
  });
}

export async function hyp3CancelDownload(
  deployment: Hyp3Deployment,
  jobId: string,
  filename: string
): Promise<boolean> {
  if (testAdapter?.cancelDownload) return testAdapter.cancelDownload(deployment, jobId, filename);
  return invokeHyp3<boolean>("hyp3_cancel_download", {
    deployment,
    jobId,
    job_id: jobId,
    filename,
  });
}

export async function hyp3OpenOutputDir(
  deployment: Hyp3Deployment,
  jobId?: string | null,
  workspaceDir?: string | null
): Promise<Hyp3OpenDirResult> {
  if (testAdapter?.openOutputDir) {
    return testAdapter.openOutputDir(deployment, jobId ?? null, workspaceDir ?? null);
  }
  return invokeHyp3<Hyp3OpenDirResult>("hyp3_open_output_dir", {
    request: {
      deployment,
      job_id: jobId ?? null,
      workspace_dir: workspaceDir ?? null,
    },
  });
}

export async function hyp3InspectLocalProduct(
  deployment: Hyp3Deployment,
  jobId: string,
  filename: string
): Promise<Hyp3LocalProductDetails> {
  if (testAdapter?.inspectLocalProduct) {
    return testAdapter.inspectLocalProduct(deployment, jobId, filename);
  }
  return invokeHyp3<Hyp3LocalProductDetails>("hyp3_inspect_local_product", {
    deployment,
    jobId,
    job_id: jobId,
    filename,
  });
}

export async function hyp3PrepareMintpyWorkspace(
  request: Hyp3PrepareMintpyWorkspaceRequest
): Promise<Hyp3MintpyWorkspaceResult> {
  if (testAdapter?.prepareMintpyWorkspace) {
    return testAdapter.prepareMintpyWorkspace(request);
  }
  return invokeHyp3<Hyp3MintpyWorkspaceResult>("hyp3_prepare_mintpy_workspace", {
    request,
  });
}

export async function hyp3ResolveBaselines(
  granuleIds: readonly string[],
  referenceGranuleId?: string | null
): Promise<Hyp3BaselineStackResult> {
  const uniqueIds = [...new Set(granuleIds.map((s) => s.trim()).filter(Boolean))];
  if (testAdapter?.resolveBaselines) {
    return testAdapter.resolveBaselines(uniqueIds, referenceGranuleId ?? null);
  }
  if (!(await checkTauriDesktopHost())) {
    return {
      reference_granule_id: referenceGranuleId ?? "",
      baselines: {},
      unresolved_ids: uniqueIds,
      source: "unavailable",
    };
  }
  return invokeHyp3<Hyp3BaselineStackResult>("hyp3_resolve_baselines", {
    granuleIds: uniqueIds,
    granule_ids: uniqueIds,
    referenceGranuleId: referenceGranuleId ?? null,
    reference_granule_id: referenceGranuleId ?? null,
  });
}

// ============================================================================
// Pure Sentinel-1 Granule / Burst Extraction, Pairing & Credit Estimation
// ============================================================================

export type Hyp3CandidateKind = "slc" | "grd" | "burst";

export interface Hyp3Candidate {
  key: string;
  granuleId: string;
  kind: Hyp3CandidateKind;
  acquisitionDatetime: string;
  dateKey: string;
  relativeOrbit: number | null;
  frame: number | null;
  orbitDirection: string;
  polarization: string;
  burstFullId: string | null;
  burstSubswath: string | null;
  burstRelativeId: number | null;
  burstIndex: number | null;
  groupKey: string;
  label: string;
}

export interface Hyp3CandidatePair {
  id: string;
  reference: Hyp3Candidate;
  secondary: Hyp3Candidate;
  temporalDays: number | null;
}

export interface Hyp3MultiBurstPair {
  id: string;
  referenceDate: string;
  secondaryDate: string;
  referenceIds: string[];
  secondaryIds: string[];
  temporalDays: number | null;
}

function asRecord(val: unknown): Record<string, unknown> | null {
  if (val && typeof val === "object" && !Array.isArray(val)) {
    return val as Record<string, unknown>;
  }
  return null;
}

function cleanRawS1String(raw: string): string {
  let s = raw.trim();
  if (s.startsWith("ASF::SENTINEL-1::")) {
    s = s.slice("ASF::SENTINEL-1::".length).trim();
  } else if (s.startsWith("ASF::SLC-BURST::")) {
    s = s.slice("ASF::SLC-BURST::".length).trim();
  }
  return s;
}

function stripSceneSuffixes(raw: string): string {
  let s = cleanRawS1String(raw);
  for (const suffix of [".zip", ".SAFE", ".tiff", ".tif"]) {
    if (s.endsWith(suffix)) {
      s = s.slice(0, -suffix.length);
      break;
    }
  }
  for (const suffix of ["-SLC", "-GRD_HD", "-GRD_MD", "-GRD_FD", "-GRD_HS", "-GRD_MS", "-RAW", "-OCN"]) {
    if (s.endsWith(suffix)) {
      s = s.slice(0, -suffix.length);
      break;
    }
  }
  return s;
}

export function extractHyp3CandidateFromScene(scene: SceneRow): Hyp3Candidate | null {
  const meta = asRecord(scene.native_metadata);
  const props = asRecord(meta?.properties);
  const burst = asRecord(meta?.burst) ?? asRecord(scene.sar_product?.burst);

  const candidates = [
    typeof meta?.scene_id === "string" ? meta.scene_id : null,
    typeof props?.sceneName === "string" ? props.sceneName : null,
    typeof props?.granuleName === "string" ? props.granuleName : null,
    typeof meta?.product_id === "string" ? meta.product_id : null,
    typeof scene.file_name === "string" ? scene.file_name : null,
    typeof scene.product_id === "string" ? scene.product_id : null,
    typeof scene.scene_id === "string" ? scene.scene_id : null,
  ].filter((x): x is string => Boolean(x && x.trim()));

  let burstRaw: string | null = null;
  let sceneRaw: string | null = null;
  for (const c of candidates) {
    const cleaned = cleanRawS1String(c);
    if (cleaned.startsWith("S1_") && cleaned.includes("-BURST")) {
      burstRaw = cleaned.replace(/\.tiff?$/i, "");
      break;
    }
    const stripped = stripSceneSuffixes(cleaned);
    if (/^S1[ABCD]_/.test(stripped) && !stripped.endsWith("-BURST")) {
      sceneRaw = stripped;
      break;
    }
  }

  const levelUpper = (
    scene.processing_level ||
    (typeof meta?.processing_level === "string" ? meta.processing_level : "") ||
    (typeof meta?.product_family === "string" ? meta.product_family : "") ||
    scene.product_type ||
    ""
  ).toUpperCase();

  const isBurst = Boolean(burstRaw) || Boolean(burst) || levelUpper.includes("BURST");
  const dt = scene.acquisition_datetime || "";
  const dateKey = dt.length >= 10 ? dt.slice(0, 10) : "unknown";
  const relOrbit = scene.relative_orbit ?? scene.path ?? null;
  const frame = scene.frame ?? null;
  const orbitDir = (scene.orbit_direction || "").toUpperCase();
  const polarization = (scene.polarization || "").toUpperCase();

  if (isBurst && burstRaw) {
    const burstMatch = /^S1_(\d+)_(IW[123]|EW[1-5])_\d{8}T\d{6}_([A-Z]{2})_/i.exec(burstRaw);
    const parsedBurstId = burstMatch ? Number.parseInt(burstMatch[1], 10) : null;
    const parsedSubswath = burstMatch ? burstMatch[2].toUpperCase() : null;
    const parsedPol = burstMatch ? burstMatch[3].toUpperCase() : null;

    const burstFullId =
      typeof burst?.full_burst_id === "string"
        ? burst.full_burst_id
        : typeof burst?.full_id === "string"
        ? burst.full_id
        : null;
    const burstSubswath =
      typeof burst?.subswath === "string"
        ? burst.subswath.toUpperCase()
        : parsedSubswath;
    const burstRelativeId =
      typeof burst?.relative_burst_id === "number"
        ? burst.relative_burst_id
        : typeof burst?.relative_id === "number"
        ? burst.relative_id
        : Number.isFinite(parsedBurstId)
        ? parsedBurstId
        : null;
    const burstIndex =
      typeof burst?.burst_index === "number"
        ? burst.burst_index
        : typeof burst?.index === "number"
        ? burst.index
        : null;
    const resolvedPol = polarization || parsedPol || "";
    const groupKey = `burst:${burstFullId ?? burstRelativeId ?? "unknown"}:${burstSubswath ?? "na"}:${resolvedPol || "na"}`;
    return {
      key: scene.product_key || scene.scene_id,
      granuleId: burstRaw,
      kind: "burst",
      acquisitionDatetime: dt,
      dateKey,
      relativeOrbit: relOrbit,
      frame,
      orbitDirection: orbitDir,
      polarization: resolvedPol,
      burstFullId,
      burstSubswath,
      burstRelativeId,
      burstIndex,
      groupKey,
      label: burstRaw,
    };
  }

  if (!sceneRaw) return null;

  let kind: Hyp3CandidateKind | null = null;
  if (levelUpper.includes("SLC") || sceneRaw.includes("_SLC_")) {
    kind = "slc";
  } else if (levelUpper.includes("GRD") || sceneRaw.includes("_GRD")) {
    kind = "grd";
  }
  if (!kind) return null;

  const groupKey = `scene:${relOrbit ?? "na"}:${frame ?? "na"}:${orbitDir || "na"}`;
  return {
    key: scene.product_key || scene.scene_id,
    granuleId: sceneRaw,
    kind,
    acquisitionDatetime: dt,
    dateKey,
    relativeOrbit: relOrbit,
    frame,
    orbitDirection: orbitDir,
    polarization,
    burstFullId: null,
    burstSubswath: null,
    burstRelativeId: null,
    burstIndex: null,
    groupKey,
    label: sceneRaw,
  };
}

function parseEpochMs(iso: string): number | null {
  if (!iso) return null;
  const ms = Date.parse(iso);
  return Number.isFinite(ms) ? ms : null;
}

function diffDays(aIso: string, bIso: string): number | null {
  const a = parseEpochMs(aIso);
  const b = parseEpochMs(bIso);
  if (a === null || b === null) return null;
  return Math.round(Math.abs(b - a) / 86_400_000);
}

function withinTemporalThreshold(
  temporalDays: number | null,
  maxTemporalBaselineDays?: number | null
): boolean {
  if (
    typeof maxTemporalBaselineDays !== "number" ||
    !Number.isFinite(maxTemporalBaselineDays) ||
    maxTemporalBaselineDays <= 0
  ) {
    return true;
  }
  return temporalDays === null || temporalDays <= maxTemporalBaselineDays;
}

function withinPerpThreshold(
  idA: string,
  idB: string,
  bperpByGranule?: Record<string, number | null>,
  maxPerpBaselineM?: number | null
): boolean {
  if (
    typeof maxPerpBaselineM !== "number" ||
    !Number.isFinite(maxPerpBaselineM) ||
    maxPerpBaselineM <= 0 ||
    !bperpByGranule
  ) {
    return true;
  }
  const a = bperpByGranule[idA];
  const b = bperpByGranule[idB];
  if (typeof a !== "number" || !Number.isFinite(a) || typeof b !== "number" || !Number.isFinite(b)) {
    return true;
  }
  return Math.abs(b - a) <= maxPerpBaselineM;
}

export function buildSequentialPairs(
  candidates: readonly Hyp3Candidate[],
  options: {
    maxNeighbors?: 1 | 2;
    maxTemporalBaselineDays?: number | null;
    maxPerpBaselineM?: number | null;
    bperpByGranule?: Record<string, number | null>;
  } = {}
): Hyp3CandidatePair[] {
  const maxNeighbors = options.maxNeighbors ?? 1;
  const groups = new Map<string, Hyp3Candidate[]>();
  for (const c of candidates) {
    const arr = groups.get(c.groupKey) ?? [];
    arr.push(c);
    groups.set(c.groupKey, arr);
  }

  const pairs: Hyp3CandidatePair[] = [];
  const seen = new Set<string>();
  for (const group of groups.values()) {
    const sorted = [...group].sort((a, b) =>
      a.acquisitionDatetime.localeCompare(b.acquisitionDatetime) ||
      a.granuleId.localeCompare(b.granuleId)
    );
    for (let i = 0; i < sorted.length; i += 1) {
      for (let step = 1; step <= maxNeighbors && i + step < sorted.length; step += 1) {
        const ref = sorted[i];
        const sec = sorted[i + step];
        if (ref.granuleId === sec.granuleId) continue;
        const temporalDays = diffDays(ref.acquisitionDatetime, sec.acquisitionDatetime);
        if (!withinTemporalThreshold(temporalDays, options.maxTemporalBaselineDays)) continue;
        if (
          !withinPerpThreshold(
            ref.granuleId,
            sec.granuleId,
            options.bperpByGranule,
            options.maxPerpBaselineM
          )
        ) {
          continue;
        }
        const pairKey = [ref.granuleId, sec.granuleId].sort().join("|");
        if (seen.has(pairKey)) continue;
        seen.add(pairKey);
        pairs.push({
          id: `${ref.granuleId}::${sec.granuleId}`,
          reference: ref,
          secondary: sec,
          temporalDays,
        });
      }
    }
  }
  return pairs;
}

export function buildSbasThresholdPairs(
  candidates: readonly Hyp3Candidate[],
  options: {
    maxTemporalBaselineDays?: number | null;
    maxPerpBaselineM?: number | null;
    bperpByGranule?: Record<string, number | null>;
    maxNeighborsPerScene?: number;
  } = {}
): Hyp3CandidatePair[] {
  const maxNeighbors = Math.max(1, options.maxNeighborsPerScene ?? 5);
  const groups = new Map<string, Hyp3Candidate[]>();
  for (const c of candidates) {
    const arr = groups.get(c.groupKey) ?? [];
    arr.push(c);
    groups.set(c.groupKey, arr);
  }

  const pairs: Hyp3CandidatePair[] = [];
  const seen = new Set<string>();
  for (const group of groups.values()) {
    const sorted = [...group].sort(
      (a, b) =>
        a.acquisitionDatetime.localeCompare(b.acquisitionDatetime) ||
        a.granuleId.localeCompare(b.granuleId)
    );
    for (let i = 0; i < sorted.length; i += 1) {
      for (let step = 1; step <= maxNeighbors && i + step < sorted.length; step += 1) {
        const ref = sorted[i];
        const sec = sorted[i + step];
        if (ref.granuleId === sec.granuleId) continue;
        const temporalDays = diffDays(ref.acquisitionDatetime, sec.acquisitionDatetime);
        if (!withinTemporalThreshold(temporalDays, options.maxTemporalBaselineDays)) continue;
        if (
          !withinPerpThreshold(
            ref.granuleId,
            sec.granuleId,
            options.bperpByGranule,
            options.maxPerpBaselineM
          )
        ) {
          continue;
        }
        const pairKey = [ref.granuleId, sec.granuleId].sort().join("|");
        if (seen.has(pairKey)) continue;
        seen.add(pairKey);
        pairs.push({
          id: `${ref.granuleId}::${sec.granuleId}`,
          reference: ref,
          secondary: sec,
          temporalDays,
        });
      }
    }
  }
  return pairs;
}

export function buildSingleReferencePairs(
  candidates: readonly Hyp3Candidate[],
  referenceGranuleId: string,
  options: {
    maxTemporalBaselineDays?: number | null;
    maxPerpBaselineM?: number | null;
    bperpByGranule?: Record<string, number | null>;
  } = {}
): Hyp3CandidatePair[] {
  const ref = candidates.find((c) => c.granuleId === referenceGranuleId);
  if (!ref) return [];
  const pairs: Hyp3CandidatePair[] = [];
  const seen = new Set<string>();
  const sameGroup = candidates
    .filter((c) => c.groupKey === ref.groupKey && c.granuleId !== ref.granuleId)
    .sort((a, b) => a.acquisitionDatetime.localeCompare(b.acquisitionDatetime));
  for (const sec of sameGroup) {
    const temporalDays = diffDays(ref.acquisitionDatetime, sec.acquisitionDatetime);
    if (!withinTemporalThreshold(temporalDays, options.maxTemporalBaselineDays)) continue;
    if (
      !withinPerpThreshold(
        ref.granuleId,
        sec.granuleId,
        options.bperpByGranule,
        options.maxPerpBaselineM
      )
    ) {
      continue;
    }
    const pairKey = [ref.granuleId, sec.granuleId].sort().join("|");
    if (seen.has(pairKey)) continue;
    seen.add(pairKey);
    pairs.push({
      id: `${ref.granuleId}::${sec.granuleId}`,
      reference: ref,
      secondary: sec,
      temporalDays,
    });
  }
  return pairs;
}

export function buildMultiBurstPairs(
  candidates: readonly Hyp3Candidate[],
  options: {
    pairingMode: "sequential" | "single_reference" | "sbas";
    referenceDateKey?: string;
    maxTemporalBaselineDays?: number | null;
    maxPerpBaselineM?: number | null;
    bperpByGranule?: Record<string, number | null>;
    maxNeighborsPerScene?: number;
  } = {
    pairingMode: "sequential",
  }
): Hyp3MultiBurstPair[] {
  const bursts = candidates.filter((c) => c.kind === "burst");
  // Group by track + subswath + polarization, then by dateKey
  const byTrack = new Map<string, Map<string, Hyp3Candidate[]>>();
  for (const b of bursts) {
    const trackKey = `${b.relativeOrbit ?? "na"}:${b.burstSubswath ?? "na"}:${b.polarization || "na"}`;
    let dateMap = byTrack.get(trackKey);
    if (!dateMap) {
      dateMap = new Map<string, Hyp3Candidate[]>();
      byTrack.set(trackKey, dateMap);
    }
    const list = dateMap.get(b.dateKey) ?? [];
    list.push(b);
    dateMap.set(b.dateKey, list);
  }

  const maxNeighbors = Math.max(1, options.maxNeighborsPerScene ?? 5);
  const out: Hyp3MultiBurstPair[] = [];
  for (const dateMap of byTrack.values()) {
    const entries = [...dateMap.entries()]
      .map(([dateKey, list]) => {
        const sorted = [...list].sort(
          (a, b) =>
            (a.burstIndex ?? 0) - (b.burstIndex ?? 0) ||
            (a.burstRelativeId ?? 0) - (b.burstRelativeId ?? 0) ||
            a.granuleId.localeCompare(b.granuleId)
        );
        const sig = sorted
          .map((x) => x.burstFullId ?? String(x.burstRelativeId ?? x.granuleId.slice(0, 14)))
          .join(",");
        return { dateKey, list: sorted, sig };
      })
      .filter((e) => e.list.length >= 1 && e.list.length <= 15)
      .sort((a, b) => a.dateKey.localeCompare(b.dateKey));

    if (entries.length < 2) continue;
    const emitIfValid = (refEntry: (typeof entries)[number], secEntry: (typeof entries)[number]): boolean => {
      if (secEntry.list.length !== refEntry.list.length || secEntry.sig !== refEntry.sig) {
        return false;
      }
      const temporalDays = diffDays(
        refEntry.list[0].acquisitionDatetime,
        secEntry.list[0].acquisitionDatetime
      );
      if (!withinTemporalThreshold(temporalDays, options.maxTemporalBaselineDays)) {
        return false;
      }
      if (
        !withinPerpThreshold(
          refEntry.list[0].granuleId,
          secEntry.list[0].granuleId,
          options.bperpByGranule,
          options.maxPerpBaselineM
        )
      ) {
        return false;
      }
      out.push({
        id: `${refEntry.dateKey}::${secEntry.dateKey}::${refEntry.sig}`,
        referenceDate: refEntry.dateKey,
        secondaryDate: secEntry.dateKey,
        referenceIds: refEntry.list.map((x) => x.granuleId),
        secondaryIds: secEntry.list.map((x) => x.granuleId),
        temporalDays,
      });
      return true;
    };

    if (options.pairingMode === "single_reference") {
      const refEntry =
        entries.find((e) => e.dateKey === options.referenceDateKey) ?? entries[0];
      for (const secEntry of entries) {
        if (secEntry.dateKey === refEntry.dateKey) continue;
        emitIfValid(refEntry, secEntry);
      }
    } else if (options.pairingMode === "sbas") {
      for (let i = 0; i < entries.length; i += 1) {
        for (let step = 1; step <= maxNeighbors && i + step < entries.length; step += 1) {
          emitIfValid(entries[i], entries[i + step]);
        }
      }
    } else {
      for (let i = 0; i + 1 < entries.length; i += 1) {
        emitIfValid(entries[i], entries[i + 1]);
      }
    }
  }
  return out;
}

export interface Hyp3GroupSummary {
  groupKey: string;
  label: string;
  count: number;
  dateStart: string;
  dateEnd: string;
  spanDays: number | null;
  pairable: boolean;
}

export type Hyp3ExclusionReason =
  | "single_scene"
  | "incompatible_product_type"
  | "unsupported_scene";

export interface Hyp3ExcludedItem {
  label: string;
  reason: Hyp3ExclusionReason;
}

export interface Hyp3GroupAnalysisReport {
  eligible: Hyp3Candidate[];
  skipped: number;
  groups: Hyp3GroupSummary[];
  exclusions: Hyp3ExcludedItem[];
}

export function summarizeHyp3CandidatesAndGroups(
  scenes: readonly SceneRow[],
  jobType: "RTC_GAMMA" | "INSAR_GAMMA" | "INSAR_ISCE_BURST" | "INSAR_ISCE_MULTI_BURST"
): Hyp3GroupAnalysisReport {
  const eligible: Hyp3Candidate[] = [];
  const exclusions: Hyp3ExcludedItem[] = [];
  let skipped = 0;
  const seen = new Set<string>();

  for (const s of scenes) {
    const c = extractHyp3CandidateFromScene(s);
    if (!c) {
      skipped += 1;
      exclusions.push({
        label: s.file_name || s.scene_id || s.product_key || "unknown",
        reason: "unsupported_scene",
      });
      continue;
    }
    if (!seen.has(c.granuleId)) {
      seen.add(c.granuleId);
      eligible.push(c);
    }
  }

  const compatible: Hyp3Candidate[] = [];
  for (const c of eligible) {
    const ok =
      jobType === "RTC_GAMMA"
        ? c.kind === "slc" || c.kind === "grd"
        : jobType === "INSAR_GAMMA"
        ? c.kind === "slc"
        : c.kind === "burst";
    if (ok) {
      compatible.push(c);
    } else {
      exclusions.push({
        label: c.granuleId,
        reason: "incompatible_product_type",
      });
    }
  }

  const byGroup = new Map<string, Hyp3Candidate[]>();
  for (const c of compatible) {
    const list = byGroup.get(c.groupKey) ?? [];
    list.push(c);
    byGroup.set(c.groupKey, list);
  }

  const groups: Hyp3GroupSummary[] = [];
  for (const [groupKey, list] of byGroup.entries()) {
    const sorted = [...list].sort((a, b) => a.dateKey.localeCompare(b.dateKey));
    const first = sorted[0];
    const last = sorted[sorted.length - 1];
    const pairable = jobType === "RTC_GAMMA" || list.length >= 2;
    const label =
      first.kind === "burst"
        ? `Burst ${first.burstFullId ?? first.burstRelativeId ?? "?"} · ${first.burstSubswath ?? "-"} · ${first.polarization || "-"}`
        : `Path ${first.relativeOrbit ?? "-"} · Frame ${first.frame ?? "-"} · ${first.orbitDirection || "-"}`;
    groups.push({
      groupKey,
      label,
      count: list.length,
      dateStart: first.dateKey,
      dateEnd: last.dateKey,
      spanDays: diffDays(first.acquisitionDatetime, last.acquisitionDatetime),
      pairable,
    });
    if (!pairable) {
      exclusions.push({
        label: `${first.dateKey} (${first.granuleId.slice(-8)})`,
        reason: "single_scene",
      });
    }
  }

  return { eligible, skipped, groups, exclusions };
}

export function estimateJobCredits(job: Hyp3NewJobRequest, costTable: Hyp3CostTable): number {
  switch (job.job_type) {
    case "RTC_GAMMA":
      return costTable.rtc_gamma_by_resolution[String(job.job_parameters.resolution)] ?? 5;
    case "INSAR_GAMMA":
      return costTable.insar_gamma_by_looks[job.job_parameters.looks] ?? 10;
    case "INSAR_ISCE_BURST":
      return costTable.insar_isce_burst_cost ?? 1;
    case "INSAR_ISCE_MULTI_BURST": {
      const count = String(job.job_parameters.reference.length);
      return costTable.insar_isce_multi_burst_by_looks[job.job_parameters.looks]?.[count] ?? 5;
    }
  }
}

export function estimateBatchCredits(
  jobs: readonly Hyp3NewJobRequest[],
  costTable: Hyp3CostTable
): number {
  return jobs.reduce((sum, job) => sum + estimateJobCredits(job, costTable), 0);
}

export interface ExpirationBadgeInfo {
  status: "expired" | "expiring_soon" | "active" | "unknown";
  remainingDays: number | null;
}

export function computeExpirationBadge(
  expirationTime?: string | null,
  nowMs: number = Date.now()
): ExpirationBadgeInfo {
  if (!expirationTime) return { status: "unknown", remainingDays: null };
  const expMs = Date.parse(expirationTime);
  if (!Number.isFinite(expMs)) return { status: "unknown", remainingDays: null };
  const diffMs = expMs - nowMs;
  if (diffMs <= 0) return { status: "expired", remainingDays: 0 };
  const days = Math.ceil(diffMs / 86_400_000);
  if (days <= 3) return { status: "expiring_soon", remainingDays: days };
  return { status: "active", remainingDays: days };
}
