import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { t } from "../../i18n/index.ts";
import { isTauriDesktopHost } from "../../lib/desktopShellBridge.ts";

export type Hyp3Deployment = "basic" | "plus";
export type Hyp3StatusCode = "PENDING" | "RUNNING" | "SUCCEEDED" | "FAILED";
export type Hyp3MintpyTropoMethod = "pyaps" | "opera" | "gacos" | "height_correlation" | "no";
export type Hyp3MintpyUnwrapErrorMethod = "no" | "bridging" | "phase_closure" | "bridging_phase_closure";
export type Hyp3LocalPersistenceStatus = "not_needed" | "persisted" | "failed";
export type EarthdataCredentialReadiness = "ready" | "missing" | "invalid" | "unavailable";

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

export interface Hyp3Prefs {
  deployment: Hyp3Deployment;
  default_output_dir: string | null;
  anonymize_remote_job_name: boolean;
  auto_download_succeeded: boolean;
}

export interface Hyp3ProductLayerEntry {
  role: Hyp3ProductLayerRole;
  archive_path: string;
  required: boolean;
  mintpy_field?: string | null;
}

export interface Hyp3ProductManifest {
  job_type: string;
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

export interface Hyp3S3Ref {
  bucket: string;
  key: string;
}

export interface Hyp3JobFile {
  filename: string;
  size?: number | null;
  url: string;
  s3?: Hyp3S3Ref | null;
}

export interface Hyp3JobRecord {
  job_id: string;
  user_id?: string | null;
  job_type: string;
  name?: string | null;
  status_code: Hyp3StatusCode;
  request_time?: string | null;
  expiration_time?: string | null;
  credit_cost?: number | null;
  job_parameters: unknown;
  files: Hyp3JobFile[];
  browse_images: string[];
  thumbnail_images: string[];
  logs: string[];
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
  status: "downloading" | "completed" | "completed_with_task_error" | "cancelled" | "failed";
  bytes_downloaded: number;
  total_bytes: number | null;
  speed_bps: number;
  local_path: string | null;
  error: string | null;
  destination_path?: string | null;
  file_saved: boolean;
  task_recorded: boolean;
  task_id?: string | null;
  task_record_error?: string | null;
}

export interface Hyp3StateSnapshot {
  earthdata_readiness: EarthdataCredentialReadiness;
  prefs: Hyp3Prefs;
  jobs: Hyp3TrackedJob[];
  active_downloads: Hyp3DownloadProgress[];
}

export interface Hyp3UserProfile {
  user_id: string;
  credits_per_month?: number | null;
  remaining_credits?: number | null;
  application_status?: string | null;
  job_names: string[];
  use_case?: string | null;
}

export interface Hyp3CostTable {
  rtc_gamma_by_resolution: Record<string, number>;
  insar_gamma_by_looks: Record<string, number>;
  insar_isce_burst_cost: number;
  insar_isce_multi_burst_by_looks: Record<string, Record<string, number>>;
  other_costs: Record<string, unknown>;
}

export interface Hyp3AccountAndCosts {
  user: Hyp3UserProfile;
  costs: Hyp3CostTable;
  costs_from_server: boolean;
}

export interface RtcGammaJobParameters {
  granules: [string];
  resolution: number;
  dem_name: string;
  radiometry: string;
  scale: string;
  speckle_filter: boolean;
  dem_matching: boolean;
  include_dem: boolean;
  include_inc_map: boolean;
  include_scattering_area: boolean;
  include_rgb: boolean;
}

export interface InsarGammaJobParameters {
  granules: [string, string];
  looks: string;
  phase_filter_parameter: number;
  include_dem: boolean;
  include_inc_map: boolean;
  include_look_vectors: boolean;
  include_los_displacement: boolean;
  include_displacement_maps: boolean;
  include_wrapped_phase: boolean;
  apply_water_mask: boolean;
}

export interface InsarIsceBurstJobParameters {
  granules: [string, string];
  looks: string;
  apply_water_mask: boolean;
}

export interface InsarIsceMultiBurstJobParameters {
  reference: string[];
  secondary: string[];
  looks: string;
  apply_water_mask: boolean;
}

export type Hyp3NewJobRequest =
  | { job_type: "RTC_GAMMA"; name?: string | null; job_parameters: RtcGammaJobParameters }
  | { job_type: "INSAR_GAMMA"; name?: string | null; job_parameters: InsarGammaJobParameters }
  | { job_type: "INSAR_ISCE_BURST"; name?: string | null; job_parameters: InsarIsceBurstJobParameters }
  | { job_type: "INSAR_ISCE_MULTI_BURST"; name?: string | null; job_parameters: InsarIsceMultiBurstJobParameters };

export interface Hyp3BatchValidation {
  normalized_jobs: Hyp3NewJobRequest[];
  per_job_costs: number[];
  total_credits: number;
}

export interface Hyp3ValidateResponse {
  validation: Hyp3BatchValidation;
  server_validated_count: number;
}

export interface Hyp3SubmitReconciliation {
  chunk_index: number;
  from_index: number;
  job_count: number;
  remote_names: string[];
  reason: string;
}

export interface Hyp3SubmitResponse {
  submitted_jobs: Hyp3TrackedJob[];
  confirmed_job_ids: string[];
  total_credits_estimated: number;
  partial_error: string | null;
  failed_from_index: number | null;
  local_persistence_status: Hyp3LocalPersistenceStatus;
  local_persistence_error: string | null;
  reconciliation_required: boolean;
  reconciliation_chunks: Hyp3SubmitReconciliation[];
}

export interface Hyp3SyncResponse {
  jobs: Hyp3TrackedJob[];
  truncated: boolean;
  synced_at: string;
}

export interface Hyp3DownloadStartResponse {
  progress: Hyp3DownloadProgress;
  already_downloaded: boolean;
  file_saved: boolean;
  task_recorded: boolean;
  task_id?: string | null;
  task_record_error?: string | null;
}

export interface Hyp3OpenDirRequest {
  deployment: Hyp3Deployment;
  job_id?: string | null;
  workspace_dir?: string | null;
}

export interface Hyp3OpenDirResult {
  opened_dir: string;
}

export interface Hyp3LocalProductDetails {
  job_id: string;
  filename: string;
  saved_path: string;
  file_size_bytes: number;
  reference_granule: string | null;
  secondary_granule: string | null;
  reference_date: string | null;
  secondary_date: string | null;
  pass_direction: string | null;
  bperp_m: number | null;
  heading_deg: number | null;
  looks: string | null;
  dem_source: string | null;
  unwrapping_type: string | null;
  water_mask: boolean | null;
  radar_lines: number | null;
  radar_samples: number | null;
  quicklook_png_data_url: string | null;
  product_manifest: Hyp3ProductManifest | null;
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

export interface ResolvedBaselineEntry {
  granule_id: string;
  bperp_m: number;
  center_lat: number;
  center_lon: number;
  acquisition_datetime: string | null;
}

export interface Hyp3BaselineStackResult {
  reference_granule_id: string;
  baselines: Record<string, ResolvedBaselineEntry>;
  unresolved_ids: string[];
  source: string;
}

export type Hyp3InvokeFn = (command: string, args?: Record<string, unknown>) => Promise<unknown>;

const defaultInvoke: Hyp3InvokeFn = async (command, args) => {
  if (!isTauriDesktopHost()) {
    throw new Error(t("shared.unifiedClient.desktopHostRequired"));
  }
  return tauriInvoke(command, args);
};

export interface Hyp3Api {
  getState(): Promise<Hyp3StateSnapshot>;
  savePrefs(prefs: Hyp3Prefs): Promise<Hyp3Prefs>;
  refreshAccountAndCosts(deployment: Hyp3Deployment): Promise<Hyp3AccountAndCosts>;
  validateJobs(deployment: Hyp3Deployment, jobs: Hyp3NewJobRequest[]): Promise<Hyp3ValidateResponse>;
  submitJobs(deployment: Hyp3Deployment, jobs: Hyp3NewJobRequest[]): Promise<Hyp3SubmitResponse>;
  syncJobs(deployment: Hyp3Deployment, nameFilter: string | null): Promise<Hyp3SyncResponse>;
  downloadFile(deployment: Hyp3Deployment, jobId: string, filename: string, outputDirOverride: string | null): Promise<Hyp3DownloadStartResponse>;
  cancelDownload(deployment: Hyp3Deployment, jobId: string, filename: string): Promise<boolean>;
  openOutputDir(request: Hyp3OpenDirRequest): Promise<Hyp3OpenDirResult>;
  resolveBaselines(granuleIds: string[], referenceGranuleId: string | null): Promise<Hyp3BaselineStackResult>;
  inspectLocalProduct(deployment: Hyp3Deployment, jobId: string, filename: string): Promise<Hyp3LocalProductDetails>;
  prepareMintpyWorkspace(request: Hyp3PrepareMintpyWorkspaceRequest): Promise<Hyp3MintpyWorkspaceResult>;
}

export class Hyp3Client implements Hyp3Api {
  private readonly invoke: Hyp3InvokeFn;

  constructor(invoke: Hyp3InvokeFn = defaultInvoke) {
    this.invoke = invoke;
  }

  getState(): Promise<Hyp3StateSnapshot> {
    return this.invoke("hyp3_get_state") as Promise<Hyp3StateSnapshot>;
  }

  savePrefs(prefs: Hyp3Prefs): Promise<Hyp3Prefs> {
    return this.invoke("hyp3_save_prefs", { prefs }) as Promise<Hyp3Prefs>;
  }

  refreshAccountAndCosts(deployment: Hyp3Deployment): Promise<Hyp3AccountAndCosts> {
    return this.invoke("hyp3_refresh_account_and_costs", { deployment }) as Promise<Hyp3AccountAndCosts>;
  }

  validateJobs(deployment: Hyp3Deployment, jobs: Hyp3NewJobRequest[]): Promise<Hyp3ValidateResponse> {
    return this.invoke("hyp3_validate_jobs", { deployment, jobs }) as Promise<Hyp3ValidateResponse>;
  }

  submitJobs(deployment: Hyp3Deployment, jobs: Hyp3NewJobRequest[]): Promise<Hyp3SubmitResponse> {
    return this.invoke("hyp3_submit_jobs", { deployment, jobs }) as Promise<Hyp3SubmitResponse>;
  }

  syncJobs(deployment: Hyp3Deployment, nameFilter: string | null): Promise<Hyp3SyncResponse> {
    return this.invoke("hyp3_sync_jobs", { deployment, nameFilter }) as Promise<Hyp3SyncResponse>;
  }

  downloadFile(
    deployment: Hyp3Deployment,
    jobId: string,
    filename: string,
    outputDirOverride: string | null,
  ): Promise<Hyp3DownloadStartResponse> {
    return this.invoke("hyp3_download_file", {
      deployment,
      jobId,
      filename,
      outputDirOverride,
    }) as Promise<Hyp3DownloadStartResponse>;
  }

  cancelDownload(deployment: Hyp3Deployment, jobId: string, filename: string): Promise<boolean> {
    return this.invoke("hyp3_cancel_download", { deployment, jobId, filename }) as Promise<boolean>;
  }

  openOutputDir(request: Hyp3OpenDirRequest): Promise<Hyp3OpenDirResult> {
    return this.invoke("hyp3_open_output_dir", { request }) as Promise<Hyp3OpenDirResult>;
  }

  resolveBaselines(
    granuleIds: string[],
    referenceGranuleId: string | null,
  ): Promise<Hyp3BaselineStackResult> {
    return this.invoke("hyp3_resolve_baselines", {
      granuleIds,
      referenceGranuleId,
    }) as Promise<Hyp3BaselineStackResult>;
  }

  inspectLocalProduct(
    deployment: Hyp3Deployment,
    jobId: string,
    filename: string,
  ): Promise<Hyp3LocalProductDetails> {
    return this.invoke("hyp3_inspect_local_product", {
      deployment,
      jobId,
      filename,
    }) as Promise<Hyp3LocalProductDetails>;
  }

  prepareMintpyWorkspace(
    request: Hyp3PrepareMintpyWorkspaceRequest,
  ): Promise<Hyp3MintpyWorkspaceResult> {
    return this.invoke("hyp3_prepare_mintpy_workspace", { request }) as Promise<Hyp3MintpyWorkspaceResult>;
  }
}

export const hyp3Client = new Hyp3Client();

export async function pickHyp3Directory(): Promise<string | null> {
  if (!isTauriDesktopHost()) {
    throw new Error(t("shared.unifiedClient.desktopHostRequired"));
  }
  const selected = await openDialog({ directory: true, multiple: false });
  return typeof selected === "string" ? selected : null;
}
