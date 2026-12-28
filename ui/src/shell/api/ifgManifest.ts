import type {
  Hyp3MintpyTropoMethod,
  Hyp3MintpyUnwrapErrorMethod,
  Hyp3OpenDirResult,
} from "./hyp3.ts";

export type IfgSourceKind =
  | "hyp3"
  | "local_dir"
  | "licsar"
  | "aria_gunw"
  | "nisar_gunw"
  | "opera"
  | "egms"
  | "local_isce"
  | "remote_hpc";

export type IfgProductFamily = "interferogram_stack" | "displacement_product";

export type IfgDiskStatus =
  | "ready"
  | "incomplete_layers"
  | "missing_source"
  | "missing_unpacked"
  | "corrupt"
  | "checksum_mismatch";

export type IfgGeometryStatus =
  | "unchecked"
  | "ready"
  | "crs_mismatch"
  | "no_overlap"
  | "error";

export interface IfgLayerPresence {
  unw_phase: boolean;
  corr: boolean;
  dem: boolean;
  lv_theta: boolean;
  lv_phi: boolean;
  conncomp: boolean;
  water_mask: boolean;
  wrapped_phase: boolean;
  metadata_txt: boolean;
  missing_required: string[];
  missing_optional: string[];
  mintpy_ready: boolean;
}

export interface IfgProductEntry {
  product_id: string;
  stack_id: string;
  source_kind: IfgSourceKind;
  display_name: string;
  original_zip_path: string | null;
  unpacked_dir: string | null;
  product_file_path?: string | null;
  product_level_tag?: string | null;
  checksum_sha256: string | null;
  size_bytes: number;
  date1: string | null;
  date2: string | null;
  temporal_baseline_days: number | null;
  job_type: string | null;
  source_job_id: string | null;
  source_deployment: string | null;
  source_batch_name: string | null;
  bperp_m: number | null;
  layers: IfgLayerPresence;
  disk_status: IfgDiskStatus;
  original_zip_exists: boolean;
  unpacked_dir_exists: boolean;
  status_detail: string | null;
  registered_at: string;
  last_verified_at: string | null;
}

export interface IfgStackSummary {
  stack_id: string;
  name: string;
  source_kind: IfgSourceKind;
  product_family?: IfgProductFamily;
  source_deployment: string | null;
  root_dir: string | null;
  workspace_dir: string | null;
  product_count: number;
  ready_product_count: number;
  missing_path_count: number;
  incomplete_layer_count: number;
  corrupt_count: number;
  total_bytes: number;
  has_conncomp_all: boolean;
  has_lv_phi_any: boolean;
  epoch_dates: string[];
  duplicate_pair_warnings: string[];
  job_types: string[];
  geometry_status: IfgGeometryStatus;
  geometry_detail: string | null;
  crs_epsg: number | null;
  common_bounds: number[] | null;
  needs_clip_align: boolean | null;
  mintpy_ready: boolean;
  warnings: string[];
  products: IfgProductEntry[];
  created_at: string;
  updated_at: string;
}

export interface IfgManifestListResponse {
  stacks: IfgStackSummary[];
  manifest_path: string;
  reconciled_hyp3_count: number;
}

export interface IfgImportLocalDirRequest {
  dir_path: string;
  stack_name?: string | null;
  conda_env_path?: string | null;
}

export interface IfgVerifyStackRequest {
  stack_id: string;
  check_checksums?: boolean | null;
  conda_env_path?: string | null;
}

export interface IfgPrepareWorkspaceRequest {
  stack_id: string;
  workspace_dir?: string | null;
  use_gacos: boolean;
  tropo_method?: Hyp3MintpyTropoMethod | null;
  unwrap_error_method?: Hyp3MintpyUnwrapErrorMethod | null;
  coherence_threshold?: number | null;
  reference_lalo?: string | null;
}

export interface IfgPrepareWorkspaceResult {
  stack_id: string;
  effective_input_dir: string;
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

export interface IfgOpenDirRequest {
  stack_id?: string | null;
  workspace_dir?: string | null;
  dir_path?: string | null;
}

export interface IfgManifestTestAdapter {
  listManifests?: () => Promise<IfgManifestListResponse>;
  importLocalDir?: (req: IfgImportLocalDirRequest) => Promise<IfgStackSummary>;
  verifyStack?: (req: IfgVerifyStackRequest) => Promise<IfgStackSummary>;
  removeStack?: (stackId: string) => Promise<boolean>;
  prepareWorkspace?: (req: IfgPrepareWorkspaceRequest) => Promise<IfgPrepareWorkspaceResult>;
  openDir?: (req: IfgOpenDirRequest) => Promise<Hyp3OpenDirResult>;
}

let manifestTestAdapter: IfgManifestTestAdapter | null = null;

export function setIfgManifestTestAdapterForTests(
  adapter: IfgManifestTestAdapter | null,
): void {
  manifestTestAdapter = adapter;
}

export function hasIfgManifestTestAdapterForTests(): boolean {
  return manifestTestAdapter !== null;
}

async function checkTauriDesktopHost(): Promise<boolean> {
  try {
    const { isTauriDesktopHost } = await import("../../lib/bridge.ts");
    return isTauriDesktopHost();
  } catch {
    return false;
  }
}

async function invokeIfgManifest<T>(
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  if (!(await checkTauriDesktopHost())) {
    throw new Error(`${command} requires the Tauri desktop runtime.`);
  }
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(command, args);
}

export async function ifgManifestList(): Promise<IfgManifestListResponse> {
  if (manifestTestAdapter?.listManifests) {
    return manifestTestAdapter.listManifests();
  }
  return invokeIfgManifest<IfgManifestListResponse>("ifg_manifest_list");
}

export async function ifgManifestImportLocalDir(
  request: IfgImportLocalDirRequest,
): Promise<IfgStackSummary> {
  if (manifestTestAdapter?.importLocalDir) {
    return manifestTestAdapter.importLocalDir(request);
  }
  return invokeIfgManifest<IfgStackSummary>("ifg_manifest_import_local_dir", {
    request,
  });
}

export async function ifgManifestVerifyStack(
  request: IfgVerifyStackRequest,
): Promise<IfgStackSummary> {
  if (manifestTestAdapter?.verifyStack) {
    return manifestTestAdapter.verifyStack(request);
  }
  return invokeIfgManifest<IfgStackSummary>("ifg_manifest_verify_stack", {
    request,
  });
}

export async function ifgManifestRemoveStack(stackId: string): Promise<boolean> {
  if (manifestTestAdapter?.removeStack) {
    return manifestTestAdapter.removeStack(stackId);
  }
  return invokeIfgManifest<boolean>("ifg_manifest_remove_stack", {
    stackId,
    stack_id: stackId,
  });
}

export async function ifgManifestPrepareWorkspace(
  request: IfgPrepareWorkspaceRequest,
): Promise<IfgPrepareWorkspaceResult> {
  if (manifestTestAdapter?.prepareWorkspace) {
    return manifestTestAdapter.prepareWorkspace(request);
  }
  return invokeIfgManifest<IfgPrepareWorkspaceResult>(
    "ifg_manifest_prepare_workspace",
    { request },
  );
}

export async function ifgManifestOpenDir(
  request: IfgOpenDirRequest,
): Promise<Hyp3OpenDirResult> {
  if (manifestTestAdapter?.openDir) {
    return manifestTestAdapter.openDir(request);
  }
  return invokeIfgManifest<Hyp3OpenDirResult>("ifg_manifest_open_dir", {
    request,
  });
}
