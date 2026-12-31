import { invoke } from "@tauri-apps/api/core";
import { isNisarGslcH5Path } from "../../lib/nisarGslcClient.ts";

export const INSAR_PROJECT_SCHEMA_VERSION = 1 as const;

export type InsarSopRecipeId =
  | "sop_01_local_dinsar"
  | "sop_02_local_sbas"
  | "sop_03_hyp3_mintpy_sbas"
  | "sop_04_external_timeseries"
  | "sop_05_hyp3_dinsar";

export type InsarL2EngineKind =
  | "rust_local"
  | "hyp3_cloud"
  | "nisar_l2_local"
  | "external_ingest"
  | "remote_ssh_slurm";

export type InsarEngineSupportState = "executable" | "planned_l2";

export type InsarSopLayer = "L1" | "L2" | "L3";

export type StageQcStatus =
  | "pass"
  | "warn"
  | "block"
  | "cached"
  | "skipped"
  | "running"
  | "pending"
  | "planned";

export interface InsarSopEngineOption {
  engine: InsarL2EngineKind;
  support_state: InsarEngineSupportState;
  label_key: string;
}

export interface InsarSopNode {
  node_id: string;
  layer: InsarSopLayer;
  order: number;
  label_key: string;
  locked_params: string[];
  default_params: Record<string, unknown>;
  upstream_node_ids: string[];
  affected_param_keys: string[];
}

export interface InsarSopRecipe {
  recipe_id: InsarSopRecipeId;
  label_key: string;
  description_key: string;
  default_l2_engine: InsarL2EngineKind;
  engine_support_state: InsarEngineSupportState;
  allowed_l2_engines: InsarSopEngineOption[];
  nodes: InsarSopNode[];
}

export interface InsarProjectIndexEntry {
  project_id: string;
  name: string;
  root_dir: string;
  updated_at: string;
  exists_on_disk: boolean;
}

export interface InsarProjectAoiSummary {
  label?: string | null;
  bbox_wgs84?: [number, number, number, number] | null;
  crs_epsg?: number | null;
  orbit_direction?: string | null;
  relative_orbit?: number | null;
}

export interface InsarRunMetricsSnapshot {
  pair_count?: number | null;
  epoch_count?: number | null;
  min_mm_yr?: number | null;
  max_mm_yr?: number | null;
  mean_mm_yr?: number | null;
  p98_abs_mm_yr?: number | null;
  valid_sampled_pixels?: number | null;
  duration_ms_total?: number | null;
  colormap?: string | null;
}

export interface InsarProjectRunEntry {
  run_id: string;
  recipe_id: InsarSopRecipeId;
  l2_engine: InsarL2EngineKind;
  created_at: string;
  finished_at?: string | null;
  final_state: string;
  workspace_dir?: string | null;
  mintpy_dir?: string | null;
  snapshot_dir?: string | null;
  param_overrides_snapshot: Record<string, unknown>;
  metrics: InsarRunMetricsSnapshot;
  mode_quality_status?: string | null;
  mode_quality_verdict_id?: string | null;
  preview_png_path?: string | null;
  preview_png_data_url?: string | null;
  map_overlay_png_path?: string | null;
  map_overlay_bounds_latlon?: [number, number, number, number] | null;
  timeseries_base_sha256?: string | null;
}

export interface BurstPairInputPaths {
  master_tiff: string;
  master_xml: string;
  secondary_tiff: string;
  secondary_xml: string;
}

export interface SubswathBurstGroup {
  subswath: "IW1" | "IW2" | "IW3";
  pairs: BurstPairInputPaths[];
}

export interface SubswathSeamQc {
  anchor_subswath: string;
  target_subswath: string;
  overlap_pixels_total: number;
  overlap_pixels_high_coh: number;
  median_diff_rad: number;
  applied_integer_cycles: number;
  applied_shift_rad: number;
  post_align_residual_rad: number;
  post_align_mad_rad: number;
  used_subcycle_bias: boolean;
  aligned_ok: boolean;
  warnings: string[];
}

export interface SubswathMergeQcReport {
  anchor_subswath: string;
  subswaths: string[];
  blend_mode: { kind: "midline_hard_cut" } | { kind: "cosine_feather"; half_width_px: number };
  allow_subcycle_bias: boolean;
  seams: SubswathSeamQc[];
  merged_valid_pixel_ratio: number;
  warnings: string[];
}

export interface LocalBurstPairInputs {
  master_tiff?: string | null;
  master_xml?: string | null;
  secondary_tiff?: string | null;
  secondary_xml?: string | null;
  dem_path?: string | null;
  master_eof?: string | null;
  secondary_eof?: string | null;
  extra_burst_pairs?: BurstPairInputPaths[];
  subswath_groups?: SubswathBurstGroup[];
  esd_enabled?: boolean;
}

export interface LocalSbasSubswathBurst {
  tiff_path: string;
  xml_path: string;
  eof_path?: string | null;
}

export interface LocalSbasEpochSubswath {
  subswath: "IW1" | "IW2" | "IW3";
  bursts: LocalSbasSubswathBurst[];
}

export interface LocalSbasEpochInput {
  date?: string | null;
  tiff_path: string;
  xml_path: string;
  eof_path?: string | null;
  subswaths?: LocalSbasEpochSubswath[];
}

export function isCompleteLocalSbasEpoch(ep: LocalSbasEpochInput): boolean {
  if (ep.subswaths && ep.subswaths.length > 0) {
    return (
      ep.subswaths.length >= 2 &&
      ep.subswaths.length <= 3 &&
      ep.subswaths.every(
        (sw) =>
          sw.bursts.length >= 1 &&
          sw.bursts.every(
            (b) => b.tiff_path.trim().length > 0 && b.xml_path.trim().length > 0,
          ),
      )
    );
  }
  return ep.tiff_path.trim().length > 0 && ep.xml_path.trim().length > 0;
}

export function isCompleteSbasEpochOrNisarH5(ep: LocalSbasEpochInput): boolean {
  return (
    isCompleteLocalSbasEpoch(ep) ||
    ((ep.subswaths?.length ?? 0) === 0 && isNisarGslcH5Path(ep.tiff_path))
  );
}

export function normalizeSbasInputsForBackend(
  inputs: LocalSbasStackInputs,
): LocalSbasStackInputs {
  return {
    ...inputs,
    epochs: inputs.epochs.map((ep) => {
      if ((ep.subswaths?.length ?? 0) === 0 && isNisarGslcH5Path(ep.tiff_path)) {
        const trimmedH5 = ep.tiff_path.trim();
        return {
          ...ep,
          tiff_path: trimmedH5,
          xml_path: ep.xml_path.trim() || trimmedH5,
        };
      }
      return ep;
    }),
  };
}

export type LocalSbasInputFamily = "empty" | "nisar_h5" | "sentinel1" | "mixed";

export function classifyLocalSbasInputFamily(
  epochs: readonly LocalSbasEpochInput[],
): LocalSbasInputFamily {
  const nonBlank = epochs.filter((ep) => !isBlankLocalSbasEpoch(ep));
  if (nonBlank.length === 0) return "empty";
  let nisarCount = 0;
  for (const ep of nonBlank) {
    if ((ep.subswaths?.length ?? 0) === 0 && isNisarGslcH5Path(ep.tiff_path)) {
      nisarCount += 1;
    }
  }
  if (nisarCount === 0) return "sentinel1";
  if (nisarCount === nonBlank.length) return "nisar_h5";
  return "mixed";
}

export function isBlankLocalSbasEpoch(ep: LocalSbasEpochInput): boolean {
  const hasTop =
    ep.tiff_path.trim().length > 0 ||
    ep.xml_path.trim().length > 0 ||
    Boolean((ep.eof_path ?? "").trim());
  if (hasTop) return false;
  if (!ep.subswaths || ep.subswaths.length === 0) return true;
  return ep.subswaths.every((sw) =>
    sw.bursts.every(
      (b) =>
        b.tiff_path.trim().length === 0 &&
        b.xml_path.trim().length === 0 &&
        !(b.eof_path ?? "").trim(),
    ),
  );
}

export interface LocalSbasStackInputs {
  epochs: LocalSbasEpochInput[];
  dem_path?: string | null;
  esd_enabled?: boolean | null;
  seam_blend_mode?: string | null;
  seam_feather_half_width_px?: number | null;
}

export interface LocalSbasStackIpcRequest {
  project_id?: string | null;
  root_dir?: string | null;
  epochs: LocalSbasEpochInput[];
  dem_path?: string | null;
  max_temporal_baseline_days?: number;
  max_perp_baseline_m?: number;
  k_nearest?: number;
  ensure_connected_mst?: boolean;
  multilook_range?: number;
  multilook_azimuth?: number;
  unwrap_method?: string;
  coherence_threshold?: number;
  geocode_resolution_deg?: number;
  resume_skip_valid?: boolean;
  overwrite?: boolean;
  esd_enabled?: boolean | null;
  seam_blend_mode?: string | null;
  seam_feather_half_width_px?: number | null;
}

export interface SbasEpochSummary {
  index: number;
  date: string;
  platform: string;
  subswath: string;
  polarization: string;
  pass_direction: string;
  burst_id: string;
  absolute_orbit: number;
  orbit_source: string;
  lines: number;
  samples: number;
  dt_to_ref_days: number;
  bperp_to_ref_m: number;
}

export interface SbasPairSpec {
  pair_index: number;
  reference_index: number;
  secondary_index: number;
  reference_date: string;
  secondary_date: string;
  temporal_baseline_days: number;
  perp_baseline_m: number;
  pair_slug: string;
  hyp3_stem: string;
  is_mst_edge: boolean;
}

export interface SbasTargetGrid {
  west_deg: number;
  north_deg: number;
  width: number;
  height: number;
  resolution_deg: number;
}

export interface SbasNetworkPlan {
  epochs: SbasEpochSummary[];
  pairs: SbasPairSpec[];
  reference_epoch_index: number;
  connected_components: number;
  target_grid: SbasTargetGrid;
  dem_source: string;
  subswaths?: string[];
  effective_geocode_resolution_deg?: number;
  warnings: string[];
}

export interface LocalSbasPreflightResponse {
  plan: SbasNetworkPlan;
  output_dir_preview: string;
}

export interface SbasPairResultSummary {
  pair_slug: string;
  hyp3_stem: string;
  reference_date: string;
  secondary_date: string;
  temporal_baseline_days: number;
  perp_baseline_m: number;
  skipped_resumed: boolean;
  mean_coherence: number;
  valid_pixel_ratio: number;
  unwrapped_valid_ratio: number;
  unwrapper: string;
  elapsed_ms: number;
  warnings: string[];
}

export interface SbasStackReport {
  schema_version: number;
  epoch_count: number;
  pair_count: number;
  completed_pairs: number;
  resumed_pairs: number;
  target_grid: SbasTargetGrid;
  dem_source: string;
  pairs: SbasPairResultSummary[];
  network: SbasNetworkPlan;
  total_elapsed_ms: number;
  cancelled: boolean;
  subswaths?: string[];
  max_seam_residual_rad?: number | null;
  low_overlap_warning_pairs?: number;
  max_post_merge_rewrap_rmse_rad?: number | null;
  warnings: string[];
}

export interface LocalSbasStackRunResponse {
  output_dir: string;
  report: SbasStackReport;
}

export interface LocalSbasProgressEvent {
  project_id: string;
  pair_index: number;
  total_pairs: number;
  pair_slug: string;
  stage: string;
  pct: number;
  elapsed_ms: number;
  eta_ms?: number | null;
  message: string;
}

export interface LocalBurstIfgRequest {
  project_id?: string | null;
  root_dir?: string | null;
  master_tiff: string;
  master_xml: string;
  secondary_tiff: string;
  secondary_xml: string;
  dem_path?: string | null;
  master_eof?: string | null;
  secondary_eof?: string | null;
  multilook_range?: number;
  multilook_azimuth?: number;
  write_rslc?: boolean;
  goldstein_enabled?: boolean;
  goldstein_alpha_mode?: string;
  goldstein_alpha?: number;
  unwrap_method?: string;
  unwrap_coherence_threshold?: number;
  unwrap_min_component_pixels?: number;
  geocode_enabled?: boolean;
  geocode_resolution_deg?: number;
  overwrite?: boolean;
  allow_zero_temporal_baseline?: boolean;
  extra_burst_pairs?: BurstPairInputPaths[];
  subswath_groups?: SubswathBurstGroup[];
  esd_enabled?: boolean;
}

export interface LocalBurstPreflightPlan {
  master_burst_id: string;
  secondary_burst_id: string;
  platform: string;
  subswath: string;
  polarization: string;
  pass_direction: string;
  master_lines: number;
  master_samples: number;
  secondary_lines: number;
  secondary_samples: number;
  output_height: number;
  output_width: number;
  temporal_baseline_days: number;
  master_orbit_source: string;
  secondary_orbit_source: string;
  dem_source: string;
  dem_coverage_estimate: number;
  warnings: string[];
}

export interface LocalBurstPreflightResponse {
  plan: LocalBurstPreflightPlan;
  output_dir_preview?: string | null;
  rslc_dir_preview?: string | null;
}

export interface LocalBurstUnwrapQcReport {
  unwrapper: string;
  unwrapped_valid_ratio: number;
  residue_count: number;
  residue_density: number;
  connected_components: number;
  main_component_ratio: number;
  re_wrapped_rmse_rad: number;
  reference_pixel: [number, number];
  reference_latlon: [number, number];
  los_min_mm: number;
  los_max_mm: number;
  los_mean_mm: number;
  los_p98_abs_mm: number;
  los_robust_clip_abs_mm?: number;
}

export interface LocalBurstEsdQcReport {
  burst_count: number;
  esd_applied: boolean;
  esd_azimuth_offset_px: number;
  esd_coherence: number;
  esd_overlap_pixels: number;
  esd_iterations: number;
  warnings?: string[];
}

export interface LocalBurstGeocodeQcReport {
  crs_epsg: number;
  width: number;
  height: number;
  resolution_deg: number;
  wgs84_bbox: [number, number, number, number];
  valid_pixel_ratio: number;
  dem_fallback_ratio: number;
}

export interface LocalBurstIfgQcReport {
  schema_version: number;
  master_burst_id: string;
  secondary_burst_id: string;
  platform: string;
  subswath: string;
  polarization: string;
  pass_direction: string;
  master_date: string;
  secondary_date: string;
  radar_wavelength_m: number;
  multilook: [number, number];
  coherence_window: [number, number];
  output_shape: [number, number];
  footprint_wgs84_bbox: [number, number, number, number];
  temporal_baseline_days: number;
  perp_baseline_m: number;
  parallel_baseline_m: number;
  master_orbit_source: string;
  secondary_orbit_source: string;
  dem_source: string;
  dem_coverage_ratio: number;
  mean_range_offset_px: number;
  mean_azimuth_offset_px: number;
  coreg_lut_max_residual_px: number;
  warnings: string[];
  valid_pixel_ratio: number;
  mean_coherence: number;
  median_coherence: number;
  p90_coherence: number;
  goldstein_enabled?: boolean;
  goldstein_mean_alpha?: number;
  unwrap_qc?: LocalBurstUnwrapQcReport | null;
  geocode_qc?: LocalBurstGeocodeQcReport | null;
  esd_qc?: LocalBurstEsdQcReport | null;
  total_elapsed_ms: number;
}

export interface LocalBurstIfgRunResponse {
  output_dir: string;
  rslc_dir?: string | null;
  qc_report: LocalBurstIfgQcReport;
  wrapped_phase_preview_data_url?: string | null;
  coherence_preview_data_url?: string | null;
  filtered_phase_preview_data_url?: string | null;
  unwrapped_phase_preview_data_url?: string | null;
  los_displacement_preview_data_url?: string | null;
  map_overlay_los_3857_data_url?: string | null;
  map_overlay_phase_3857_data_url?: string | null;
  map_overlay_coh_3857_data_url?: string | null;
  geocoded_wgs84_bbox?: [number, number, number, number] | null;
}

export interface LocalBurstProgressEvent {
  project_id: string;
  stage: string;
  message: string;
  progress_pct: number;
  elapsed_ms: number;
}

export type RemoteComputeEngineSlug =
  | "isce2"
  | "isce2_alos"
  | "gamma"
  | "isce3"
  | "dolphin";

export interface RemoteComputeProjectBinding {
  profile_id?: string | null;
  engine_kind?: RemoteComputeEngineSlug | string | null;
  remote_work_root?: string | null;
  last_run_id?: string | null;
  last_slurm_job_id?: string | null;
  engine?: string | null;
  zone_r_slc_dir?: string | null;
  zone_r_dem_path?: string | null;
  zone_w_run_dir?: string | null;
  slurm_partition?: string | null;
}

export interface InsarProjectManifest {
  schema_version: number;
  project_id: string;
  name: string;
  root_dir: string;
  created_at: string;
  updated_at: string;
  active_recipe_id: InsarSopRecipeId;
  active_l2_engine: InsarL2EngineKind;
  linked_manifest_id?: string | null;
  linked_mintpy_workspace_dir?: string | null;
  local_burst_inputs?: LocalBurstPairInputs | null;
  local_sbas_inputs?: LocalSbasStackInputs | null;
  remote_compute_binding?: RemoteComputeProjectBinding | null;
  aoi_summary?: InsarProjectAoiSummary | null;
  param_overrides: Record<string, unknown>;
  runs: InsarProjectRunEntry[];
  recent_runs?: InsarProjectRunEntry[];
}

export interface InsarAssetNode {
  asset_id: string;
  bucket: string;
  label: string;
  abs_path: string;
  size_bytes?: number | null;
  exists_on_disk: boolean;
  producer_node_id?: string | null;
  run_id?: string | null;
  metadata_hint?: string | null;
}

export interface InsarAssetBucket {
  bucket_key: string;
  dir_name: string;
  dir_path: string;
  exists_on_disk: boolean;
  items: InsarAssetNode[];
  empty_reason?: string | null;
  truncated: boolean;
}

export interface ProjectAssetTreeSnapshot {
  project_root: string;
  scanned_at: string;
  buckets: InsarAssetBucket[];
  total_entries_scanned: number;
  truncated: boolean;
}

export interface StageQcReport {
  node_id: string;
  layer: InsarSopLayer;
  status: StageQcStatus;
  stale_due_to_override: boolean;
  metrics: Record<string, unknown>;
  warnings: string[];
  info_notes?: string[];
  blocking_error?: string | null;
  evidence_paths: string[];
  duration_ms?: number | null;
  fingerprint?: string | null;
}

export interface InsarProjectInspection {
  manifest: InsarProjectManifest;
  recipe: InsarSopRecipe;
  available_recipes: InsarSopRecipe[];
  assets: ProjectAssetTreeSnapshot;
  qc_reports: StageQcReport[];
  effective_params: Record<string, unknown>;
}

export interface InsarProjectCreateRequest {
  name: string;
  root_dir: string;
  active_recipe_id?: InsarSopRecipeId;
  active_l2_engine?: InsarL2EngineKind;
  linked_manifest_id?: string | null;
  linked_mintpy_workspace_dir?: string | null;
  aoi_summary?: InsarProjectAoiSummary | null;
}

export interface InsarProjectOpenRequest {
  project_id?: string | null;
  root_dir?: string | null;
}

export interface InsarProjectInspectRequest {
  project_id?: string | null;
  root_dir?: string | null;
}

export interface InsarProjectUpdateRecipeRequest {
  project_id?: string | null;
  root_dir?: string | null;
  active_recipe_id?: InsarSopRecipeId;
  active_l2_engine?: InsarL2EngineKind;
  param_overrides?: Record<string, unknown>;
  linked_manifest_id?: string | null;
  linked_mintpy_workspace_dir?: string | null;
  local_burst_inputs?: LocalBurstPairInputs | null;
  local_sbas_inputs?: LocalSbasStackInputs | null;
  aoi_summary?: InsarProjectAoiSummary | null;
}

export interface InsarProjectRecordRunRequest {
  project_id?: string | null;
  root_dir?: string | null;
  run: InsarProjectRunEntry;
}

export interface InsarProjectOpenDirRequest {
  project_id: string;
  target_path?: string | null;
}

export interface InsarProjectOpenDirResult {
  opened_dir: string;
}

function valuesEquivalent(a: unknown, b: unknown): boolean {
  if (typeof a === "number" && typeof b === "number") {
    return Number.isFinite(a) && Number.isFinite(b) ? Math.abs(a - b) < 1e-9 : Object.is(a, b);
  }
  if (typeof a === "string" && typeof b === "string") {
    return a.trim() === b.trim();
  }
  return Object.is(a, b);
}

/**
 * Pure helper computing which recipe node IDs are currently stale due to
 * parameter overrides or backend QC staleness, propagating transitively
 * along `upstream_node_ids`.
 *
 * When `qcReport` contains a real backend report for a node, its authoritative
 * `stale_due_to_override` flag is used instead of blindly flagging every
 * non-default override as stale (so a completed run with non-default overrides
 * stays green/cached). Pure frontend override-vs-default diffing is used only
 * as a fallback for nodes without a matching backend `StageQcReport`.
 */
export function computePipelineNodeStaleSet(
  recipe: InsarSopRecipe,
  overrides: Record<string, unknown>,
  qcReport?: ReadonlyArray<StageQcReport> | null,
): Set<string> {
  const stale = new Set<string>();
  const reportByNodeId = new Map<string, StageQcReport>();

  if (qcReport && qcReport.length > 0) {
    for (const report of qcReport) {
      reportByNodeId.set(report.node_id, report);
      if (report.stale_due_to_override) {
        stale.add(report.node_id);
      }
    }
  }

  for (const node of recipe.nodes) {
    if (reportByNodeId.has(node.node_id)) {
      continue;
    }
    for (const key of node.affected_param_keys) {
      if (!Object.prototype.hasOwnProperty.call(overrides, key)) continue;
      const overrideVal = overrides[key];
      const defaultVal = node.default_params[key];
      if (!valuesEquivalent(overrideVal, defaultVal)) {
        stale.add(node.node_id);
        break;
      }
    }
  }

  // Propagate downstream across recipe DAG edges until fixed point.
  let changed = true;
  while (changed) {
    changed = false;
    for (const node of recipe.nodes) {
      if (stale.has(node.node_id)) continue;
      if (node.upstream_node_ids.some((upstreamId) => stale.has(upstreamId))) {
        stale.add(node.node_id);
        changed = true;
      }
    }
  }

  return stale;
}

export interface InsarProjectTestAdapter {
  listProjects?: () => Promise<InsarProjectIndexEntry[]>;
  createProject?: (request: InsarProjectCreateRequest) => Promise<InsarProjectManifest>;
  openProject?: (request: InsarProjectOpenRequest) => Promise<InsarProjectManifest>;
  inspectProject?: (request: InsarProjectInspectRequest) => Promise<InsarProjectInspection>;
  updateRecipe?: (request: InsarProjectUpdateRecipeRequest) => Promise<InsarProjectInspection>;
  recordRun?: (request: InsarProjectRecordRunRequest) => Promise<InsarProjectManifest>;
  openDir?: (request: InsarProjectOpenDirRequest) => Promise<InsarProjectOpenDirResult>;
  preflightLocalBurstIfg?: (
    request: LocalBurstIfgRequest,
  ) => Promise<LocalBurstPreflightResponse>;
  runLocalBurstIfg?: (
    request: LocalBurstIfgRequest,
  ) => Promise<LocalBurstIfgRunResponse>;
  subscribeLocalBurstProgress?: (
    handler: (event: LocalBurstProgressEvent) => void,
  ) => Promise<() => void>;
  preflightLocalSbasStack?: (
    request: LocalSbasStackIpcRequest,
  ) => Promise<LocalSbasPreflightResponse>;
  runLocalSbasStack?: (
    request: LocalSbasStackIpcRequest,
  ) => Promise<LocalSbasStackRunResponse>;
  cancelLocalSbasStack?: (request: {
    project_id?: string | null;
    root_dir?: string | null;
  }) => Promise<{ cancelled: boolean }>;
  subscribeLocalSbasProgress?: (
    handler: (event: LocalSbasProgressEvent) => void,
  ) => Promise<() => void>;
  subscribeInsarProjectUpdated?: (
    handler: (event: InsarProjectUpdatedEvent) => void,
  ) => Promise<() => void>;
  subscribeInsarMapOverlayReady?: (
    handler: (event: InsarMapOverlayReadyEvent) => void,
  ) => Promise<() => void>;
}

export interface InsarProjectUpdatedEvent {
  project_id: string;
  reason:
    | "created"
    | "configured"
    | "local_dinsar_done"
    | "local_sbas_done"
    | "mintpy_done"
    | "remote_hpc_pullback_done";
  run_id?: string | null;
  timestamp_ms: number;
}

export interface InsarMapOverlayReadyEvent {
  project_id: string;
  source_kind:
    | "local_burst_dinsar"
    | "local_sbas_mintpy"
    | "hyp3_dinsar"
    | "remote_hpc"
    | "remote_hpc_pullback";
  layer_kind: "los_displacement" | "wrapped_phase" | "coherence" | "velocity";
  run_id?: string | null;
  quicklook_path?: string | null;
  bbox_wgs84?: [number, number, number, number] | null;
  stack_id?: string | null;
}

let projectTestAdapter: InsarProjectTestAdapter | null = null;

export function setInsarProjectTestAdapterForTests(
  adapter: InsarProjectTestAdapter | null,
): void {
  projectTestAdapter = adapter;
}

export function hasInsarProjectTestAdapterForTests(): boolean {
  return projectTestAdapter !== null;
}

export async function listInsarProjects(): Promise<InsarProjectIndexEntry[]> {
  if (projectTestAdapter?.listProjects) {
    return projectTestAdapter.listProjects();
  }
  return invoke<InsarProjectIndexEntry[]>("insar_project_list");
}

export async function createInsarProject(
  request: InsarProjectCreateRequest,
): Promise<InsarProjectManifest> {
  if (projectTestAdapter?.createProject) {
    return projectTestAdapter.createProject(request);
  }
  return invoke<InsarProjectManifest>("insar_project_create", { request });
}

export async function openInsarProject(
  request: InsarProjectOpenRequest,
): Promise<InsarProjectManifest> {
  if (projectTestAdapter?.openProject) {
    return projectTestAdapter.openProject(request);
  }
  return invoke<InsarProjectManifest>("insar_project_open", { request });
}

export async function inspectInsarProject(
  request: InsarProjectInspectRequest,
): Promise<InsarProjectInspection> {
  if (projectTestAdapter?.inspectProject) {
    return projectTestAdapter.inspectProject(request);
  }
  return invoke<InsarProjectInspection>("insar_project_inspect", { request });
}

export async function updateInsarProjectRecipe(
  request: InsarProjectUpdateRecipeRequest,
): Promise<InsarProjectInspection> {
  if (projectTestAdapter?.updateRecipe) {
    return projectTestAdapter.updateRecipe(request);
  }
  return invoke<InsarProjectInspection>("insar_project_update_recipe", { request });
}

export async function recordInsarProjectRun(
  request: InsarProjectRecordRunRequest,
): Promise<InsarProjectManifest> {
  if (projectTestAdapter?.recordRun) {
    return projectTestAdapter.recordRun(request);
  }
  return invoke<InsarProjectManifest>("insar_project_record_run", { request });
}

export async function openInsarProjectDir(
  request: InsarProjectOpenDirRequest,
): Promise<InsarProjectOpenDirResult> {
  if (projectTestAdapter?.openDir) {
    return projectTestAdapter.openDir(request);
  }
  return invoke<InsarProjectOpenDirResult>("insar_project_open_dir", { request });
}

export async function insarPreflightLocalBurstIfg(
  request: LocalBurstIfgRequest,
): Promise<LocalBurstPreflightResponse> {
  if (projectTestAdapter?.preflightLocalBurstIfg) {
    return projectTestAdapter.preflightLocalBurstIfg(request);
  }
  return invoke<LocalBurstPreflightResponse>("insar_preflight_local_burst_ifg", { request });
}

export async function insarRunLocalBurstIfg(
  request: LocalBurstIfgRequest,
): Promise<LocalBurstIfgRunResponse> {
  if (projectTestAdapter?.runLocalBurstIfg) {
    return projectTestAdapter.runLocalBurstIfg(request);
  }
  return invoke<LocalBurstIfgRunResponse>("insar_run_local_burst_ifg", { request });
}

export async function pickLocalBurstFilePath(
  extensions: string[],
): Promise<string | null> {
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({
      multiple: false,
      directory: false,
      filters: [{ name: "SAR", extensions }],
    });
    return typeof picked === "string" && picked.trim() ? picked : null;
  } catch {
    return null;
  }
}

function isTauriEventHost(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

async function safeTauriListen<T>(
  eventName: string,
  handler: (payload: T) => void,
): Promise<() => void> {
  if (!isTauriEventHost()) {
    return () => undefined;
  }
  try {
    const { listen } = await import("@tauri-apps/api/event");
    const unlisten = await listen<T>(eventName, (evt) => {
      if (evt.payload) handler(evt.payload);
    });
    let disposed = false;
    return () => {
      if (disposed) return;
      disposed = true;
      try {
        const res = unlisten() as unknown as Promise<void> | undefined;
        if (res && typeof res.catch === "function") {
          res.catch(() => undefined);
        }
      } catch {
        // Ignore teardown races when host window unloads or listener registry was cleared.
      }
    };
  } catch {
    return () => undefined;
  }
}

export async function subscribeLocalBurstProgress(
  handler: (event: LocalBurstProgressEvent) => void,
): Promise<() => void> {
  if (projectTestAdapter?.subscribeLocalBurstProgress) {
    return await projectTestAdapter.subscribeLocalBurstProgress(handler);
  }
  return safeTauriListen<LocalBurstProgressEvent>("insar:l2-burst-progress", handler);
}

export async function insarPreflightLocalSbasStack(
  request: LocalSbasStackIpcRequest,
): Promise<LocalSbasPreflightResponse> {
  if (projectTestAdapter?.preflightLocalSbasStack) {
    return projectTestAdapter.preflightLocalSbasStack(request);
  }
  return invoke<LocalSbasPreflightResponse>("insar_preflight_local_sbas_stack", { request });
}

export async function insarRunLocalSbasStack(
  request: LocalSbasStackIpcRequest,
): Promise<LocalSbasStackRunResponse> {
  if (projectTestAdapter?.runLocalSbasStack) {
    return projectTestAdapter.runLocalSbasStack(request);
  }
  return invoke<LocalSbasStackRunResponse>("insar_run_local_sbas_stack", { request });
}

export async function insarCancelLocalSbasStack(request: {
  project_id?: string | null;
  root_dir?: string | null;
}): Promise<{ cancelled: boolean }> {
  if (projectTestAdapter?.cancelLocalSbasStack) {
    return projectTestAdapter.cancelLocalSbasStack(request);
  }
  return invoke<{ cancelled: boolean }>("insar_cancel_local_sbas_stack", { request });
}

export async function subscribeLocalSbasProgress(
  handler: (event: LocalSbasProgressEvent) => void,
): Promise<() => void> {
  if (projectTestAdapter?.subscribeLocalSbasProgress) {
    return await projectTestAdapter.subscribeLocalSbasProgress(handler);
  }
  return safeTauriListen<LocalSbasProgressEvent>("insar:l2-sbas-progress", handler);
}

export async function subscribeInsarProjectUpdated(
  handler: (event: InsarProjectUpdatedEvent) => void,
): Promise<() => void> {
  if (projectTestAdapter?.subscribeInsarProjectUpdated) {
    return await projectTestAdapter.subscribeInsarProjectUpdated(handler);
  }
  return safeTauriListen<InsarProjectUpdatedEvent>("insar:project-updated", handler);
}

export async function subscribeInsarMapOverlayReady(
  handler: (event: InsarMapOverlayReadyEvent) => void,
): Promise<() => void> {
  if (projectTestAdapter?.subscribeInsarMapOverlayReady) {
    return await projectTestAdapter.subscribeInsarMapOverlayReady(handler);
  }
  return safeTauriListen<InsarMapOverlayReadyEvent>("insar:map-overlay-ready", handler);
}
