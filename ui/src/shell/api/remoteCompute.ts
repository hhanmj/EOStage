import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { unifiedMapLayerStore } from "../../lib/mapLayers/unifiedMapLayerStore";
import type { BboxTuple, UnifiedMapLayer } from "../../lib/mapLayers/unifiedTypes";
import {
  extractAnyWsl2Code,
  formatWsl2BlockerMessage,
  isWsl2DiagnosticCode,
} from "../../lib/wsl2Localization";

export type RemoteAuthMode =
  | { mode: "ssh_agent" }
  | { mode: "identity_file"; identity_file: string; identities_only?: boolean };

export type HostKeyPolicy = "strict_yes" | "accept_new";

export type ComputeTargetKind =
  | "local_host"
  | "local_wsl2"
  | "remote_ssh"
  | "slurm_hpc"
  | "cloud_gee";

export type Wsl2NetworkPolicy = "deny";

export interface LocalWsl2Target {
  id?: string;
  distro_name?: string;
  install_dir_win: string;
  work_root_posix?: string;
  conda_env_dir?: string;
  gpu_enabled?: boolean;
  network_policy?: Wsl2NetworkPolicy;
}

export interface RemoteSshProfileRecord {
  profile_id: string;
  display_name: string;
  host: string;
  port: number;
  user: string;
  auth: RemoteAuthMode;
  host_key_policy: HostKeyPolicy;
  known_hosts_file?: string | null;
  proxy_jump?: string | null;
  default_zone_r_root?: string | null;
  default_zone_w_root?: string | null;
  default_partition?: string | null;
  default_account?: string | null;
  connect_timeout_secs: number;
  target_kind?: ComputeTargetKind;
  wsl2_target?: LocalWsl2Target | null;
}

export type RemoteInsarEngineKind =
  | "isce2_tops_stack"
  | "isce2_alos_stack"
  | "gamma_commercial"
  | "isce3_compass_nisar"
  | "opera_dolphin";

export interface InsarStackJobSpec {
  target_profile_id: string;
  project_id: string;
  run_id: string;
  engine: RemoteInsarEngineKind;
  sensor: string;
  aoi_bbox_snwe: [number, number, number, number];
  zone_r_slc_dir: string;
  zone_r_dem_path: string;
  zone_r_aux_dir?: string | null;
  zone_r_orbit_dir?: string | null;
  zone_w_run_dir: string;
  slurm_partition: string;
  slurm_account?: string | null;
  cpus_per_task: number;
  mem_gb: number;
  gpus?: number;
  walltime_hours: number;
  engine_params?: Record<string, unknown>;
  run_remote_mintpy?: boolean;
  max_pullback_bytes?: number;
}

export type LicenseStatus =
  | "not_required"
  | "valid_external"
  | "missing_or_expired";

export interface AdapterPreflightReport {
  engine: RemoteInsarEngineKind;
  passed: boolean;
  engine_version?: string | null;
  detected_binaries: Record<string, string>;
  gpu_available: boolean;
  gpu_model?: string | null;
  zone_r_readonly_verified: boolean;
  zone_w_free_gb: number;
  license_status: LicenseStatus;
  warnings: string[];
  blockers: string[];
}

export interface GeneratedScriptFile {
  remote_abs_path: string;
  content: string;
  posix_mode: number;
  sha256: string;
}

export interface GeneratedEnginePlan {
  engine: RemoteInsarEngineKind;
  plan_digest_sha256: string;
  entry_sbatch_path: string;
  files_to_upload: GeneratedScriptFile[];
  slurm_submit_argv: string[];
  stage_chain_count: number;
  estimated_disk_gb: number;
  empirical_guardrails_applied: string[];
  warnings: string[];
}

export interface RemotePreflightResponse {
  preflight: AdapterPreflightReport;
  plan: GeneratedEnginePlan;
}

export interface SubmittedJobHandle {
  engine: RemoteInsarEngineKind;
  project_id: string;
  run_id: string;
  plan_digest_sha256: string;
  client_submission_token: string;
  slurm_job_id: string;
  slurm_job_name: string;
  dependent_job_ids: string[];
  zone_w_run_dir: string;
  reused_existing_job: boolean;
}

export type ComputeJobState =
  | "pending"
  | "queued"
  | "running"
  | "succeeded"
  | "failed"
  | "cancelled"
  | "timed_out";

export type SlurmReconcileSource =
  | "squeue"
  | "sacct"
  | "exit_status_sentinel"
  | "ledger_cached";

export interface SlurmReconcileResult {
  client_submission_token: string;
  slurm_job_id?: string | null;
  state: ComputeJobState;
  raw_slurm_state?: string | null;
  elapsed?: string | null;
  reason?: string | null;
  exit_code?: number | null;
  reconnected: boolean;
  source: SlurmReconcileSource;
}

export interface SlurmCancelReceipt {
  client_submission_token: string;
  cancelled_job_ids: string[];
  already_terminal: boolean;
}

export interface RemotePullbackRequest {
  spec: InsarStackJobSpec;
  handle: SubmittedJobHandle;
  project_root: string;
  recipe_id?: string | null;
}

export interface RemotePullbackLandReceipt {
  stack_id: string;
  stack_dir: string;
  handoff_dir: string;
  qc_summary_path: string;
  pullback_manifest_path: string;
  recommended_mintpy_cfg_path?: string | null;
  dolphin_handoff_hint?: string | null;
  direct_velocity_h5_path?: string | null;
  quicklook_png_paths: string[];
  verified_files: string[];
  total_bytes: number;
  manifest_registered: boolean;
  project_updated: boolean;
  project_id?: string | null;
}

export interface ReconnectAuditEntry {
  timestamp_epoch_ms: number;
  reason: string;
  recovered_slurm_job_id?: string | null;
  resulting_state: ComputeJobState;
}

export type ReconnectEvent = ReconnectAuditEntry;

export interface ParsedRemoteComputeError {
  code: string | null;
  message: string;
}

export interface LocalizedRemoteComputeError {
  code: string | null;
  summary: string;
  detail: string | null;
}

export const KNOWN_REMOTE_ERROR_CODES: ReadonlySet<string> = new Set([
  "ERR_SSH_KEY_NOT_FOUND",
  "ERR_SSH_AUTH_FAILED",
  "ERR_SSH_TIMEOUT",
  "ERR_SSH_CONNECT_TIMEOUT",
  "ERR_SSH_UNREACHABLE",
  "ERR_SLURM_NOT_FOUND",
  "ERR_PROFILE_HAS_ACTIVE_JOBS",
  "ERR_PROFILE_MISMATCH",
  "ERR_PULLBACK_QUOTA_EXCEEDED",
  "ERR_PLAN_DIGEST_MISMATCH",
  "ERR_JOB_NOT_FOUND",
  "ERR_JOB_NOT_SUCCEEDED",
]);

function extractFromErrorRecord(obj: Record<string, unknown>): ParsedRemoteComputeError | null {
  const code =
    typeof obj.code === "string" && obj.code.trim().length > 0
      ? obj.code.trim()
      : null;
  const context =
    typeof obj.context === "string" && obj.context.trim().length > 0
      ? obj.context.trim()
      : null;
  const message =
    typeof obj.message === "string" && obj.message.trim().length > 0
      ? obj.message.trim()
      : null;
  const messageKey =
    typeof obj.message_key === "string" && obj.message_key.trim().length > 0
      ? obj.message_key.trim()
      : null;
  const primary = context ?? message ?? messageKey;
  if (!code && !primary) return null;
  const formatted =
    code && primary
      ? primary.includes(code)
        ? primary
        : `${code}: ${primary}`
      : (primary ?? code ?? "");
  return { code, message: formatted };
}

export function extractRemoteComputeError(err: unknown): ParsedRemoteComputeError {
  if (err && typeof err === "object" && !(err instanceof Error)) {
    const parsed = extractFromErrorRecord(err as Record<string, unknown>);
    if (parsed) return parsed;
  }
  if (err instanceof Error) {
    const raw = err.message.trim();
    if (raw.startsWith("{") && raw.endsWith("}")) {
      try {
        const json = JSON.parse(raw);
        if (json && typeof json === "object") {
          const parsed = extractFromErrorRecord(json as Record<string, unknown>);
          if (parsed) return parsed;
        }
      } catch {
        // Fall through to plain Error.message
      }
    }
    const codeMatch = raw.match(/\b((?:LOCAL_)?WSL2_[A-Z0-9_]+|ERR_[A-Z0-9_]+)\b/);
    return {
      code: codeMatch ? codeMatch[1] : null,
      message: raw || err.name || "Unknown error",
    };
  }
  if (typeof err === "string") {
    const raw = err.trim();
    if (raw.startsWith("{") && raw.endsWith("}")) {
      try {
        const json = JSON.parse(raw);
        if (json && typeof json === "object") {
          const parsed = extractFromErrorRecord(json as Record<string, unknown>);
          if (parsed) return parsed;
        }
      } catch {
        // Fall through to plain string
      }
    }
    const codeMatch = raw.match(/\b((?:LOCAL_)?WSL2_[A-Z0-9_]+|ERR_[A-Z0-9_]+)\b/);
    return {
      code: codeMatch ? codeMatch[1] : null,
      message: raw || "Unknown error",
    };
  }
  try {
    const serialized = JSON.stringify(err);
    if (serialized && serialized !== "{}") {
      return { code: null, message: serialized };
    }
  } catch {
    // Ignore non-serializable values
  }
  return { code: null, message: String(err ?? "Unknown error") };
}

export function formatRemoteComputeError(
  err: unknown,
  t: (key: string, params?: Record<string, string | number>) => string,
  options?: { distroName?: string | null },
): LocalizedRemoteComputeError {
  const parsed = extractRemoteComputeError(err);
  const embeddedWsl2Code =
    (isWsl2DiagnosticCode(parsed.code) ? parsed.code : null) ??
    extractAnyWsl2Code(parsed.message);
  if (embeddedWsl2Code) {
    const distroName = options?.distroName?.trim() || undefined;
    const localizedWsl2 = formatWsl2BlockerMessage(
      parsed.message || embeddedWsl2Code,
      t,
      distroName,
    );
    return {
      code: embeddedWsl2Code,
      summary: localizedWsl2.message,
      detail:
        parsed.message && parsed.message !== localizedWsl2.message
          ? parsed.message
          : embeddedWsl2Code,
    };
  }
  if (parsed.code && KNOWN_REMOTE_ERROR_CODES.has(parsed.code)) {
    const key = `panels.insarRemote.errorCodes.${parsed.code}`;
    const summary = t(key);
    if (summary && summary !== key) {
      const stripped = parsed.message
        .replace(new RegExp(`^${parsed.code}\\s*[:：-]\\s*`), "")
        .trim();
      const detail =
        stripped && stripped !== parsed.code && stripped !== summary
          ? stripped
          : null;
      return {
        code: parsed.code,
        summary,
        detail,
      };
    }
  }
  return {
    code: parsed.code,
    summary: parsed.message,
    detail: null,
  };
}

export interface RemoteJobRecord {
  client_submission_token: string;
  project_id: string;
  run_id: string;
  profile_id: string;
  plan_digest_sha256: string;
  slurm_job_name: string;
  slurm_job_id?: string | null;
  dependent_job_ids: string[];
  zone_w_run_dir: string;
  state: ComputeJobState;
  created_at_epoch_ms: number;
  updated_at_epoch_ms: number;
  last_exit_code?: number | null;
  last_reason?: string | null;
  reconnect_history: ReconnectAuditEntry[];
}

export interface RemoteJobListResponse {
  jobs: RemoteJobRecord[];
  reconcile_warnings: string[];
}

export interface RemoteComputeTestAdapter {
  listProfiles?: () => Promise<RemoteSshProfileRecord[]>;
  upsertProfile?: (profile: RemoteSshProfileRecord) => Promise<RemoteSshProfileRecord>;
  deleteProfile?: (profileId: string, force?: boolean) => Promise<boolean>;
  preflight?: (spec: InsarStackJobSpec) => Promise<RemotePreflightResponse>;
  submit?: (args: {
    spec: InsarStackJobSpec;
    plan: GeneratedEnginePlan;
    expectedPlanDigestSha256?: string | null;
  }) => Promise<SubmittedJobHandle>;
  poll?: (profileId: string, clientSubmissionToken: string) => Promise<SlurmReconcileResult>;
  cancel?: (profileId: string, clientSubmissionToken: string) => Promise<SlurmCancelReceipt>;
  pullback?: (request: RemotePullbackRequest) => Promise<RemotePullbackLandReceipt>;
  listJobs?: (args?: {
    reconcileActive?: boolean;
    profileId?: string | null;
  }) => Promise<RemoteJobListResponse>;
  pickIdentityFile?: () => Promise<string | null>;
}

let testAdapter: RemoteComputeTestAdapter | null = null;

export function setRemoteComputeTestAdapterForTests(
  adapter: RemoteComputeTestAdapter | null,
): void {
  testAdapter = adapter;
}

export function hasRemoteComputeTestAdapterForTests(): boolean {
  return testAdapter !== null;
}

export async function listRemoteProfiles(): Promise<RemoteSshProfileRecord[]> {
  if (testAdapter?.listProfiles) {
    return testAdapter.listProfiles();
  }
  return invoke<RemoteSshProfileRecord[]>("remote_compute_profile_list");
}

export async function upsertRemoteProfile(
  profile: RemoteSshProfileRecord,
): Promise<RemoteSshProfileRecord> {
  if (testAdapter?.upsertProfile) {
    return testAdapter.upsertProfile(profile);
  }
  return invoke<RemoteSshProfileRecord>("remote_compute_profile_upsert", { profile });
}

export async function deleteRemoteProfile(
  profileId: string,
  force = false,
): Promise<boolean> {
  if (testAdapter?.deleteProfile) {
    return testAdapter.deleteProfile(profileId, force);
  }
  return invoke<boolean>("remote_compute_profile_delete", { profileId, force });
}

export async function preflightRemoteCompute(
  spec: InsarStackJobSpec,
): Promise<RemotePreflightResponse> {
  if (testAdapter?.preflight) {
    return testAdapter.preflight(spec);
  }
  return invoke<RemotePreflightResponse>("remote_compute_preflight", { spec });
}

export async function submitRemoteComputeJob(args: {
  spec: InsarStackJobSpec;
  plan: GeneratedEnginePlan;
  expectedPlanDigestSha256?: string | null;
}): Promise<SubmittedJobHandle> {
  if (testAdapter?.submit) {
    return testAdapter.submit(args);
  }
  return invoke<SubmittedJobHandle>("remote_compute_submit", {
    spec: args.spec,
    plan: args.plan,
    expectedPlanDigestSha256: args.expectedPlanDigestSha256 ?? args.plan.plan_digest_sha256,
  });
}

export async function pollRemoteComputeJob(
  profileId: string,
  clientSubmissionToken: string,
): Promise<SlurmReconcileResult> {
  if (testAdapter?.poll) {
    return testAdapter.poll(profileId, clientSubmissionToken);
  }
  return invoke<SlurmReconcileResult>("remote_compute_poll", {
    profileId,
    clientSubmissionToken,
  });
}

export async function cancelRemoteComputeJob(
  profileId: string,
  clientSubmissionToken: string,
): Promise<SlurmCancelReceipt> {
  if (testAdapter?.cancel) {
    return testAdapter.cancel(profileId, clientSubmissionToken);
  }
  return invoke<SlurmCancelReceipt>("remote_compute_cancel", {
    profileId,
    clientSubmissionToken,
  });
}

export async function pullbackRemoteComputeJob(
  request: RemotePullbackRequest,
): Promise<RemotePullbackLandReceipt> {
  if (testAdapter?.pullback) {
    return testAdapter.pullback(request);
  }
  return invoke<RemotePullbackLandReceipt>("remote_compute_pullback", { request });
}

export async function listRemoteComputeJobs(args?: {
  reconcileActive?: boolean;
  profileId?: string | null;
}): Promise<RemoteJobListResponse> {
  if (testAdapter?.listJobs) {
    return testAdapter.listJobs(args);
  }
  return invoke<RemoteJobListResponse>("remote_compute_list_jobs", {
    reconcileActive: args?.reconcileActive ?? false,
    profileId: args?.profileId ?? null,
  });
}

export async function pickSshIdentityFilePath(): Promise<string | null> {
  if (testAdapter?.pickIdentityFile) {
    return testAdapter.pickIdentityFile();
  }
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({
      multiple: false,
      directory: false,
    });
    return typeof picked === "string" && picked.trim() ? picked.trim() : null;
  } catch {
    return null;
  }
}

export const REMOTE_ENGINE_OPTIONS: ReadonlyArray<{
  engine: RemoteInsarEngineKind;
  defaultSensor: string;
  requiresGpu: boolean;
}> = [
  { engine: "isce2_tops_stack", defaultSensor: "sentinel-1", requiresGpu: false },
  { engine: "isce2_alos_stack", defaultSensor: "alos-2", requiresGpu: false },
  { engine: "gamma_commercial", defaultSensor: "sentinel-1", requiresGpu: false },
  { engine: "isce3_compass_nisar", defaultSensor: "nisar", requiresGpu: false },
  { engine: "opera_dolphin", defaultSensor: "opera-cslc", requiresGpu: true },
];

const ENGINE_SLUG_TO_KIND: Record<string, RemoteInsarEngineKind> = {
  isce2: "isce2_tops_stack",
  isce2_tops_stack: "isce2_tops_stack",
  isce2_alos: "isce2_alos_stack",
  isce2_alos_stack: "isce2_alos_stack",
  gamma: "gamma_commercial",
  gamma_commercial: "gamma_commercial",
  isce3: "isce3_compass_nisar",
  isce3_compass_nisar: "isce3_compass_nisar",
  dolphin: "opera_dolphin",
  opera_dolphin: "opera_dolphin",
};

export function resolveRemoteEngineKind(
  raw?: string | null,
): RemoteInsarEngineKind | null {
  if (typeof raw !== "string") return null;
  const key = raw.trim().toLowerCase();
  return ENGINE_SLUG_TO_KIND[key] ?? null;
}

export type DolphinBandwidthMode = "opera_s1_cslc" | "nisar40_mhz" | "nisar20_mhz";
export type DolphinPolarization = "VV" | "VH" | "HH" | "HV";

export const DOLPHIN_BANDWIDTH_OPTIONS: ReadonlyArray<{
  value: DolphinBandwidthMode;
  sensor: string;
  defaultPolarization: DolphinPolarization;
}> = [
  { value: "opera_s1_cslc", sensor: "opera-cslc", defaultPolarization: "VV" },
  { value: "nisar40_mhz", sensor: "NISAR", defaultPolarization: "HH" },
  { value: "nisar20_mhz", sensor: "NISAR", defaultPolarization: "HH" },
];

export const DOLPHIN_POLARIZATION_OPTIONS: ReadonlyArray<DolphinPolarization> = [
  "VV",
  "VH",
  "HH",
  "HV",
];

export function resolveDolphinSensor(bandwidthMode: DolphinBandwidthMode): string {
  return (
    DOLPHIN_BANDWIDTH_OPTIONS.find((opt) => opt.value === bandwidthMode)?.sensor ??
    "opera-cslc"
  );
}

export function deriveFreshRemoteRunDir(
  baseOrPrevRunDir: string,
  newRunId: string,
  previousRunId?: string | null,
): string {
  const cleaned = baseOrPrevRunDir.trim().replace(/\/+$/, "");
  const freshRun = newRunId.trim().replace(/^\/+|\/+$/g, "");
  if (!cleaned) return "";
  if (!freshRun) return cleaned;

  const lastSlash = cleaned.lastIndexOf("/");
  if (lastSlash < 0) return `${cleaned}/${freshRun}`;
  const parent = lastSlash === 0 ? "" : cleaned.slice(0, lastSlash);
  const basename = cleaned.slice(lastSlash + 1);
  const prevTrimmed = previousRunId?.trim() || "";

  const matchesPrevRunId =
    prevTrimmed.length > 0 &&
    (basename === prevTrimmed ||
      basename === `remote_${prevTrimmed}` ||
      basename === `remote-${prevTrimmed}` ||
      basename === `insar_run_${prevTrimmed}` ||
      basename === `insar_run-${prevTrimmed}` ||
      basename === `run_${prevTrimmed}` ||
      basename === `run-${prevTrimmed}`);
  const looksLikeRunSegment = /^(?:remote|insar_run|run)[_-][A-Za-z0-9._-]+$/i.test(
    basename,
  );

  const root = matchesPrevRunId || looksLikeRunSegment ? parent : cleaned;
  return `${root}/${freshRun}`;
}

export function deriveIsce2TopsAuxOrbitDirs(opts: {
  zoneRRoot?: string | null;
  zoneRSlcDir?: string | null;
}): { zone_r_aux_dir: string; zone_r_orbit_dir: string } | null {
  const explicitRoot = opts.zoneRRoot?.trim().replace(/\/+$/, "") || "";
  if (explicitRoot) {
    return {
      zone_r_aux_dir: `${explicitRoot}/aux`,
      zone_r_orbit_dir: `${explicitRoot}/orbits`,
    };
  }
  const slcClean = opts.zoneRSlcDir?.trim().replace(/\/+$/, "") || "";
  if (!slcClean) return null;
  const lastSlash = slcClean.lastIndexOf("/");
  const parent =
    lastSlash > 0 ? slcClean.slice(0, lastSlash) : lastSlash === 0 ? "" : slcClean;
  return {
    zone_r_aux_dir: `${parent}/aux`,
    zone_r_orbit_dir: `${parent}/orbits`,
  };
}

export const MAX_PULLBACK_MB = 256;
export const MAX_CONNECT_TIMEOUT_SECS = 120;
export const DEFAULT_MAX_PULLBACK_BYTES = MAX_PULLBACK_MB * 1024 * 1024; // 256 MiB

export function isTerminalJobState(state: ComputeJobState): boolean {
  return (
    state === "succeeded" ||
    state === "failed" ||
    state === "cancelled" ||
    state === "timed_out"
  );
}

export function estimateRemoteResources(
  spec: Pick<
    InsarStackJobSpec,
    "cpus_per_task" | "gpus" | "walltime_hours" | "max_pullback_bytes"
  >,
  plan?: Pick<GeneratedEnginePlan, "stage_chain_count" | "estimated_disk_gb"> | null,
): {
  cpuCoreHours: number;
  gpuHours: number;
  pullbackCapMb: number;
  estimatedDiskGb: number;
} {
  const stages = Math.max(1, plan?.stage_chain_count ?? 1);
  const cpus = Math.max(1, Number(spec.cpus_per_task) || 1);
  const gpus = Math.max(0, Number(spec.gpus) || 0);
  const walltime = Math.max(0.5, Number(spec.walltime_hours) || 1);
  const maxBytes = Math.max(
    1_048_576,
    Number(spec.max_pullback_bytes) || DEFAULT_MAX_PULLBACK_BYTES,
  );
  return {
    cpuCoreHours: Math.round(cpus * walltime * stages * 10) / 10,
    gpuHours: Math.round(gpus * walltime * stages * 10) / 10,
    pullbackCapMb: Math.round((maxBytes / (1024 * 1024)) * 10) / 10,
    estimatedDiskGb: Math.round((plan?.estimated_disk_gb ?? 0) * 10) / 10,
  };
}

export function formatBytesCompact(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function bboxWgs84ToSnwe(
  bbox?: [number, number, number, number] | null,
): [number, number, number, number] {
  if (
    Array.isArray(bbox) &&
    bbox.length === 4 &&
    bbox.every((n) => typeof n === "number" && Number.isFinite(n))
  ) {
    // [west, south, east, north] -> [south, north, west, east]
    return [bbox[1], bbox[3], bbox[0], bbox[2]];
  }
  return [34.0, 35.0, -118.5, -117.5];
}

export function snweToBboxWgs84(
  snwe?: [number, number, number, number] | null,
): BboxTuple {
  if (
    Array.isArray(snwe) &&
    snwe.length === 4 &&
    snwe.every((n) => typeof n === "number" && Number.isFinite(n))
  ) {
    // [south, north, west, east] -> [west, south, east, north]
    return [snwe[2], snwe[0], snwe[3], snwe[1]];
  }
  return [-118.5, 34.0, -117.5, 35.0];
}

function toRenderableAssetUrl(localPath: string): string {
  if (
    localPath.startsWith("data:") ||
    localPath.startsWith("http://") ||
    localPath.startsWith("https://") ||
    localPath.startsWith("asset://") ||
    localPath.startsWith("blob:")
  ) {
    return localPath;
  }
  try {
    if (typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
      return convertFileSrc(localPath);
    }
  } catch {
    // Fall back to file URL in non-Tauri environments (e.g., Vitest).
  }
  return `file://${localPath}`;
}

export interface RegisterRemotePullbackLayerParams {
  projectId: string;
  stackId: string;
  runId?: string | null;
  quicklookPath?: string | null;
  bboxWgs84?: BboxTuple | null;
  title?: string;
  subtitle?: string;
  productKind?: "los_displacement" | "wrapped_phase" | "coherence" | "velocity";
  totalBytes?: number;
  qcSummaryPath?: string | null;
  verifiedFilesCount?: number;
  autoZoom?: boolean;
}

export function registerRemotePullbackLayer(
  params: RegisterRemotePullbackLayerParams,
): UnifiedMapLayer | null {
  const quicklookPath = params.quicklookPath?.trim() || "";
  if (!quicklookPath) return null;
  const bounds: BboxTuple =
    params.bboxWgs84 && params.bboxWgs84.length === 4
      ? params.bboxWgs84
      : [-118.5, 34.0, -117.5, 35.0];
  const autoZoom = params.autoZoom ?? true;
  const layerId = `remote-hpc-${params.stackId}`;
  const productKind = params.productKind ?? "velocity";
  const imageUrl = toRenderableAssetUrl(quicklookPath);
  const isLightweightCall =
    params.totalBytes === undefined &&
    params.qcSummaryPath === undefined &&
    params.verifiedFilesCount === undefined;

  const registerIntoWorkspace = (
    workspaceId: `insar:${string}` | "manual",
  ): UnifiedMapLayer => {
    const existing = unifiedMapLayerStore.getWorkspaceSnapshot(workspaceId).layersById[layerId];
    const preserveRichMetadata = Boolean(existing && isLightweightCall);
    const existingMeta = (existing?.metadata ?? {}) as Record<string, unknown>;
    const subtitle = preserveRichMetadata
      ? (existing?.subtitle ?? params.subtitle ?? "Remote HPC Pullback")
      : (params.subtitle ??
          (params.totalBytes ? formatBytesCompact(params.totalBytes) : "Remote HPC Pullback"));
    const metadata = preserveRichMetadata
      ? {
          ...existingMeta,
          source_kind: "remote_hpc_pullback",
          stack_id: params.stackId,
          run_id: existingMeta.run_id ?? params.runId ?? null,
        }
      : {
          source_kind: "remote_hpc_pullback",
          stack_id: params.stackId,
          run_id: params.runId ?? existingMeta.run_id ?? null,
          qc_summary_path: params.qcSummaryPath ?? existingMeta.qc_summary_path ?? null,
          total_bytes: params.totalBytes ?? existingMeta.total_bytes ?? null,
          verified_files_count:
            params.verifiedFilesCount ?? existingMeta.verified_files_count ?? null,
        };

    return unifiedMapLayerStore.upsertLayer(
      workspaceId,
      {
        id: layerId,
        origin: "insar_product",
        renderKind: "cog_image",
        title: params.title ?? existing?.title ?? `Remote HPC · ${params.stackId}`,
        subtitle,
        bbox: bounds,
        pinned: true,
        removable: true,
        reorderable: true,
        payload: {
          renderKind: "cog_image",
          imageUrl,
          bounds,
        },
        provenance: {
          insarProjectId: params.projectId,
          filePath: quicklookPath,
          operation: "remote_hpc_pullback",
          fileFormat: "insar",
        },
        metadata: {
          ...metadata,
          productKind,
        },
      },
      {
        autoZoom: preserveRichMetadata ? false : autoZoom,
        placeOnTop: true,
        preserveExistingStyle: Boolean(existing),
      },
    );
  };

  const record = registerIntoWorkspace(`insar:${params.projectId}`);
  registerIntoWorkspace("manual");
  return record;
}
