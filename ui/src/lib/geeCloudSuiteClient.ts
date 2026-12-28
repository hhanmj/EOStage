import {
  clearUnpinnedWorkspaceCloudLayers,
  copyWorkspaceCloudLayersToManual,
  getWorkspaceCloudSnapshot,
  migrateWorkspaceCloudLayers,
  pushWorkspaceCloudLayer,
  removeWorkspaceCloudLayer,
  resetMapLayerStoreForTest,
  resetWorkspaceCloudLayers,
  setWorkspaceCloudSwipePair,
  setWorkspaceCloudSwipeState,
  subscribeMapLayerStore,
  truncateWorkspaceCloudLayersFromSeq,
  updateWorkspaceCloudLayer,
  zoomToWorkspaceCloudBbox,
  type CloudLayerStoreSnapshot,
  type CloudMapLayerItem,
  type CloudSwipeState,
  type MapWorkspaceId,
} from "./mapLayerStore.ts";
import { getDesktopShellBridge } from "@/lib/desktopShellBridge";
import { getCurrentLocale, t, translate } from "@/i18n";

export const GEE_QUOTA_CONFIGURATION_URL =
  "https://console.cloud.google.com/earth-engine/configuration";

export const GEE_SERVICE_ACCOUNT_CONSOLE_URL =
  "https://console.cloud.google.com/iam-admin/serviceaccounts";

export function formatLocalizedGeeTierLabel(
  accountTier: string | undefined | null,
  fallbackLabel: string | undefined | null,
  locale = getCurrentLocale()
): string {
  if (locale === "zh-CN" && fallbackLabel) {
    return fallbackLabel;
  }
  switch (accountTier) {
    case "noncommercial_community":
      return translate(locale, "accounts.gee.tierCommunity");
    case "noncommercial_contributor":
      return translate(locale, "accounts.gee.tierContributor");
    case "noncommercial_partner":
      return translate(locale, "accounts.gee.tierPartner");
    case "noncommercial_unlimited":
    case "noncommercial_unknown":
      return translate(locale, "accounts.gee.tierNoncommercialGeneric");
    case "commercial":
      return translate(locale, "accounts.gee.tierCommercial");
    case "unknown":
      return translate(locale, "accounts.gee.tierConfiguredUnknown");
    case "unconfigured":
      return translate(locale, "accounts.gee.tierUnconfigured");
    default:
      return locale === "zh-CN" && fallbackLabel
        ? fallbackLabel
        : translate(locale, "accounts.gee.tierUnconfigured");
  }
}

export interface GeeAccountStatus {
  ok: boolean;
  gee_ready: boolean;
  project_id?: string | null;
  auth_mode?: string | null;
  has_private_key?: boolean;
}

export interface GeeCloudMonitoringQuota {
  unlocked: boolean;
  reason?: string | null;
  monthly_used_eecu_seconds?: number | null;
  monthly_used_eecu_hours?: number | null;
  monthly_remaining_eecu_hours?: number | null;
}

export interface GeeLocalUsageLedger {
  month_utc: string;
  total_requests: number;
  analysis_runs: number;
  chunk_downloads: number;
  script_runs: number;
  profiled_eecu_seconds: number;
  has_eecu_profile: boolean;
  total_wall_seconds: number;
  last_call_eecu_seconds?: number | null;
  last_call_wall_seconds?: number | null;
  last_updated_at_ms?: number | null;
}

export interface GeeQuotaStatusResponse {
  ok: boolean;
  configured: boolean;
  project_id?: string | null;
  registration_state?: string | null;
  account_tier: string;
  account_tier_label: string;
  monthly_limit_eecu_seconds?: number | null;
  monthly_limit_eecu_hours?: number | null;
  daily_limit_eecu_seconds?: number | null;
  read_requests_per_minute?: number | null;
  parallelism_restricted: boolean;
  last_quota_status_header?: string | null;
  cloud_monitoring: GeeCloudMonitoringQuota;
  local_ledger: GeeLocalUsageLedger;
  fetched_at_ms: number;
}

export type GeeQuotaStatus = GeeQuotaStatusResponse;

export interface GeeCatalogItem {
  id: string;
  title?: string;
  title_zh: string;
  title_en: string;
  source: "official" | "community" | string;
  asset_type: "image_collection" | "image" | string;
  provider?: string;
  native_scale_m?: number;
  start_year?: string;
  end_year?: string;
  default_bands?: string[];
  supported_indices?: string[];
  tags?: string[] | string;
  deprecated?: boolean;
  replacement_id?: string | null;
  score?: number;
  confidence?: "high" | "medium" | "low" | string;
  match_reasons?: string[];
  verification_rule?: string;
}

export function normalizeGeeCatalogItem(raw: any): GeeCatalogItem {
  const tagsRaw = raw?.tags;
  const tags: string[] = Array.isArray(tagsRaw)
    ? tagsRaw.map((v) => String(v ?? "").trim()).filter(Boolean)
    : typeof tagsRaw === "string"
      ? tagsRaw
          .split(/[\s,;，；]+/)
          .map((v) => v.trim())
          .filter(Boolean)
      : [];
  const id = String(raw?.id ?? "").trim();
  const titleFallback = String(raw?.title_en ?? raw?.title ?? id).trim();
  return {
    ...raw,
    id,
    title_zh: String(raw?.title_zh ?? titleFallback).trim(),
    title_en: titleFallback,
    source: String(raw?.source ?? "official"),
    asset_type: String(raw?.asset_type ?? raw?.type ?? "image_collection"),
    default_bands: Array.isArray(raw?.default_bands)
      ? raw.default_bands.map((b: unknown) => String(b))
      : [],
    tags,
  };
}

export interface ChunkGridPlan {
  bbox: [number, number, number, number];
  requested_scale_m: number;
  effective_scale_m: number;
  suggested_preview_scale_m: number;
  scale_x_deg: number;
  scale_y_deg: number;
  full_width: number;
  full_height: number;
  chunk_size_px: number;
  chunks_x: number;
  chunks_y: number;
  total_chunks: number;
  estimated_mb: number;
  quota_confirm_required: boolean;
}

export interface GeeSceneSummary {
  id: string;
  image_id: string;
  acquisition_date?: string | null;
  cloud_cover?: number | null;
}

export interface GeeAvailabilityResult {
  ok: boolean;
  asset_id: string;
  title_zh: string;
  asset_type: string;
  total_scenes: number;
  cloud_filtered_scenes: number;
  native_scale_m: number;
  grid_plan: ChunkGridPlan;
  scenes?: GeeSceneSummary[];
}

export interface GeeTimeSeriesWindow {
  window_start: string;
  window_end: string;
  scene_count: number;
  mean?: number | null;
  min?: number | null;
  max?: number | null;
  stats?: {
    mean?: number | null;
    min?: number | null;
    max?: number | null;
  } | null;
}

export interface GeeDataLayerRecord {
  target_variable?: string;
  dataset_source: "official" | "community" | "unknown" | string;
  dataset_id: string;
  asset_type?: string;
  deprecated?: boolean;
  replacement_id?: string | null;
  time_range?: {
    start_date?: string | null;
    end_date?: string | null;
    is_timeless?: boolean;
  };
  temporal_reducer?: string | null;
  spatial_extent_source?: string;
  bbox?: [number, number, number, number] | null;
  native_scale_m?: number | null;
  analysis_scale_m?: number | null;
  crs?: string;
  bands?: string[];
  scale_offset_note?: string;
  unit?: string;
  qa_mask_method?: string;
  output_target?: string;
  verification_status?: string;
}

export interface GeeScriptReviewFinding {
  severity: "ERROR" | "WARN" | "INFO" | string;
  code: string;
  line: number;
  message: string;
}

export interface GeeExportPreflightResult {
  ok: boolean;
  ready: boolean;
  asset_id: string;
  scale_m: number;
  algorithm_kind: string;
  tile_safety: "tile_safe" | "tile_unsafe" | string;
  tile_safety_reason?: string;
  destination?: string;
  recommended_route:
    | "local_chunked_geotiff_auto"
    | "local_chunked_geotiff_confirm"
    | "external_batch_export"
    | "needs_parameters"
    | string;
  quota_confirm_required?: boolean;
  raw_width_px: number;
  raw_height_px: number;
  raw_total_pixels?: number;
  chunks_x?: number;
  chunks_y?: number;
  raw_total_chunks: number;
  estimated_mb: number;
  grid_plan?: ChunkGridPlan | null;
  missing_parameters?: string[];
  warnings?: string[];
  message_zh?: string;
  data_layer_record?: GeeDataLayerRecord | null;
}

export interface GeeRecommendResult {
  ok: boolean;
  task: string;
  recipe?: string | null;
  recipe_title_zh?: string;
  roles: Record<string, { label_zh?: string; candidates: GeeCatalogItem[] }>;
  missing_roles?: string[];
  needs_clarification?: boolean;
  clarification_zh?: string | null;
  selection_note_zh?: string;
}

export interface GeeCompareResult {
  ok: boolean;
  requested: string[];
  datasets: GeeCatalogItem[];
  missing: string[];
  comparison_fields?: string[];
  error?: string;
  message_zh?: string;
}

export interface GeeVerifyResult {
  ok: boolean;
  id: string;
  source: string;
  status: "verified" | "catalog_only" | "deprecated" | "not_found" | string;
  deprecated: boolean;
  catalog_found: boolean;
  catalog_record?: GeeCatalogItem | null;
  stac_checked?: boolean;
  stac_found?: boolean;
  stac_scale_m?: number | null;
  stac_band_names?: string[];
  live_checked?: boolean;
  live_exists?: boolean | null;
  live_status?: string;
  verification_rule?: string;
}

export interface GeeHealingEvent {
  action: string;
  error_class: string;
  detail?: Record<string, any>;
}

export interface GeeRestyleResult {
  ok: boolean;
  dataset: string;
  artifact_id: string;
  tile_url_template: string;
  vis_min: number;
  vis_max: number;
  palette: string[];
  legend_label: string;
}

export interface GeeProbePixelResult {
  ok: boolean;
  dataset: string;
  artifact_id: string;
  lon: number;
  lat: number;
  values: Record<string, number>;
  unit: string;
  qa_mask_method: string;
  dataset_id: string;
  scale_m: number;
}

export interface GeePalettePreset {
  id: string;
  label: string;
  colors: string[];
}

export const GEE_PALETTE_PRESETS: readonly GeePalettePreset[] = [
  { id: "rdylgn", label: "RdYlGn", colors: ["#d73027", "#fee08b", "#d9ef8b", "#1a9850"] },
  { id: "viridis", label: "Viridis", colors: ["#440154", "#31688e", "#35b779", "#fde725"] },
  { id: "inferno", label: "Inferno", colors: ["#000004", "#781c6d", "#ed6925", "#fcffa4"] },
  { id: "blues", label: "Blues", colors: ["#f7fbff", "#9ecae1", "#3182bd", "#08306b"] },
  { id: "coolwarm", label: "Coolwarm", colors: ["#3b4cc0", "#dddddd", "#b40426"] },
];

export interface GeeArtifactRecord {
  artifact_id: string;
  title: string;
  dataset_id: string;
  operation: string;
  bbox: [number, number, number, number];
  start_date?: string | null;
  end_date?: string | null;
  preview_data_url?: string | null;
  before_preview_data_url?: string | null;
  after_preview_data_url?: string | null;
  tile_url_template?: string | null;
  before_tile_url_template?: string | null;
  after_tile_url_template?: string | null;
  output_path?: string | null;
  size_bytes?: number | null;
  vis_min: number;
  vis_max: number;
  palette: string[];
  unit: string;
  series?: GeeTimeSeriesWindow[];
  stats?: {
    series?: GeeTimeSeriesWindow[];
    [key: string]: any;
  };
  data_layer_record?: GeeDataLayerRecord | null;
  healing_log?: GeeHealingEvent[];
  estimated_eecu_seconds?: number | null;
  qa_mask_method?: string | null;
  scale_m?: number | null;
  vector_geojson?: Record<string, any> | null;
  created_at: number;
}

export interface GeeCloudAnalyzeRequest {
  asset_id: string;
  operation: "composite" | "index" | "zonal_stats" | "change_detect" | "time_series";
  index_name?: string;
  reducer?: "median" | "mean" | "min" | "max" | "mosaic";
  bands?: string[];
  bbox?: [number, number, number, number];
  start_date?: string;
  end_date?: string;
  after_start_date?: string;
  after_end_date?: string;
  max_cloud?: number;
  scale_m?: number;
  threshold?: number;
  threshold_op?: "gt" | "lt";
  step_days?: number;
}

export interface GeeChunkedDownloadRequest {
  asset_id: string;
  index_name?: string;
  bands?: string[];
  reducer?: "median" | "mean" | "min" | "max" | "mosaic";
  bbox?: [number, number, number, number];
  start_date?: string;
  end_date?: string;
  max_cloud?: number;
  scale_m?: number;
  output_path?: string;
  confirm_full_resolution?: boolean;
  use_preview_scale?: boolean;
}

export type GeeQueryInvoker = (request: Record<string, any>) => Promise<any>;

/** Session/card scope for renderer-driven GEE executions (see OpenGeodataQueryRequest). */
export interface GeeQueryScopeOptions {
  sessionId?: string | null;
  originEventSeq?: number | null;
  originRunId?: string | null;
}

let testOverrideInvoker: GeeQueryInvoker | null = null;

export function setGeeQueryInvokerForTest(invoker: GeeQueryInvoker | null): void {
  testOverrideInvoker = invoker;
}

export async function invokeGeeQuery<T = any>(
  dataset: string,
  geeParams: Record<string, any> = {},
  topLevel: {
    keyword?: string;
    bbox?: [number, number, number, number];
    start_date?: string;
    end_date?: string;
    output_path?: string;
  } = {},
  scope?: GeeQueryScopeOptions
): Promise<T> {
  const payload: Record<string, any> = {
    dataset,
    keyword: topLevel.keyword,
    bbox: topLevel.bbox ?? geeParams.bbox,
    start_date: topLevel.start_date ?? geeParams.start_date,
    end_date: topLevel.end_date ?? geeParams.end_date,
    output_path: topLevel.output_path ?? geeParams.output_path,
    gee_params: geeParams,
  };
  if (scope?.sessionId) {
    payload.session_id = scope.sessionId;
  }
  if (
    typeof scope?.originEventSeq === "number" &&
    Number.isFinite(scope.originEventSeq) &&
    scope.originEventSeq > 0
  ) {
    payload.origin_event_seq = Math.floor(scope.originEventSeq);
  }
  if (scope?.originRunId) {
    payload.origin_run_id = scope.originRunId;
  }
  if (testOverrideInvoker) {
    return (await testOverrideInvoker(payload)) as T;
  }
  const bridge = getDesktopShellBridge();
  const fn = bridge?.application?.openGeodataQuery;
  if (typeof fn !== "function") {
    throw new Error(t("mapWorkbench.gee.bridgeUnavailable"));
  }
  const res = await fn(payload);
  if (res && typeof res === "object" && res.ok === false && res.error) {
    const msg =
      typeof res.error === "string"
        ? res.error
        : res.error?.message || JSON.stringify(res.error);
    throw new Error(msg);
  }
  return res as T;
}

export function geeAccountStatus(): Promise<GeeAccountStatus> {
  return invokeGeeQuery<GeeAccountStatus>("gee_account_status");
}

export function geeAccountSave(projectId: string, secret: string): Promise<any> {
  return invokeGeeQuery("gee_account_save", { project_id: projectId, secret });
}

export function geeAccountVerify(projectId?: string, secret?: string): Promise<any> {
  return invokeGeeQuery("gee_account_verify", {
    ...(projectId ? { project_id: projectId } : {}),
    ...(secret ? { secret } : {}),
  });
}

export function geeAccountClear(): Promise<any> {
  return invokeGeeQuery("gee_account_clear");
}

export function geeQuotaStatus(refresh = false): Promise<GeeQuotaStatusResponse> {
  return invokeGeeQuery<GeeQuotaStatusResponse>("gee_quota_status", { refresh });
}

export async function geeCatalogSearch(
  query: string,
  includeCommunity = true,
  limit = 20,
  forceRefresh = false,
  filters?: {
    source?: "official" | "community" | "curated";
    provider?: string;
    kind?: "image_collection" | "image" | "table";
    max_resolution_m?: number;
    include_deprecated?: boolean;
  }
): Promise<{
  ok: boolean;
  items: GeeCatalogItem[];
  official_total?: number;
  community_total?: number;
  detected_concepts?: string[];
  needs_clarification?: boolean;
  clarification_zh?: string | null;
}> {
  const res = await invokeGeeQuery<{
    ok: boolean;
    items?: unknown[];
    official_total?: number;
    community_total?: number;
    detected_concepts?: string[];
    needs_clarification?: boolean;
    clarification_zh?: string | null;
  }>("gee_catalog_search", {
    query,
    include_community: includeCommunity,
    limit,
    force_refresh: forceRefresh,
    ...(filters ?? {}),
  });
  return {
    ...res,
    items: Array.isArray(res?.items) ? res.items.map(normalizeGeeCatalogItem) : [],
  };
}

export async function geeRecommendDatasets(
  task: string,
  limitPerRole = 2,
  includeCommunity = true
): Promise<GeeRecommendResult> {
  const res = await invokeGeeQuery<any>("gee_recommend_datasets", {
    task,
    limit_per_role: limitPerRole,
    include_community: includeCommunity,
  });
  const roles: GeeRecommendResult["roles"] = {};
  if (res?.roles && typeof res.roles === "object") {
    for (const [key, val] of Object.entries<any>(res.roles)) {
      roles[key] = {
        label_zh: val?.label_zh,
        candidates: Array.isArray(val?.candidates)
          ? val.candidates.map(normalizeGeeCatalogItem)
          : [],
      };
    }
  }
  return {
    ...res,
    roles,
  };
}

export async function geeCompareDatasets(
  ids: string[],
  includeCommunity = true
): Promise<GeeCompareResult> {
  const res = await invokeGeeQuery<any>("gee_compare_datasets", {
    ids,
    include_community: includeCommunity,
  });
  return {
    ...res,
    datasets: Array.isArray(res?.datasets)
      ? res.datasets.map(normalizeGeeCatalogItem)
      : [],
  };
}

export function geeVerifyDataset(
  assetId: string,
  live = false
): Promise<GeeVerifyResult> {
  return invokeGeeQuery<GeeVerifyResult>("gee_verify_dataset", {
    asset_id: assetId,
    live,
  });
}

export function geeExportPreflight(params: {
  asset_id: string;
  bbox?: [number, number, number, number];
  scale_m?: number;
  bands?: string[];
  index_name?: string;
  algorithm_kind?: string;
  destination?: "local" | "drive" | "cloud_storage" | "ee_asset";
  start_date?: string;
  end_date?: string;
  max_cloud?: number;
  reducer?: string;
  qa_mask?: string;
  target_variable?: string;
  crs?: string;
}): Promise<GeeExportPreflightResult> {
  return invokeGeeQuery<GeeExportPreflightResult>("gee_export_preflight", params);
}

export function geeDatasetBands(assetId: string): Promise<any> {
  return invokeGeeQuery("gee_dataset_bands", { asset_id: assetId });
}

export function geeCheckAvailability(params: {
  asset_id: string;
  bbox?: [number, number, number, number];
  start_date?: string;
  end_date?: string;
  max_cloud?: number;
  scale_m?: number;
}): Promise<GeeAvailabilityResult> {
  return invokeGeeQuery<GeeAvailabilityResult>("gee_check_availability", params);
}

export function geeCloudAnalyze(
  params: GeeCloudAnalyzeRequest,
  scope?: GeeQueryScopeOptions
): Promise<any> {
  return invokeGeeQuery("gee_cloud_analyze", params, {}, scope);
}

export function geeChunkedDownload(
  params: GeeChunkedDownloadRequest,
  scope?: GeeQueryScopeOptions
): Promise<any> {
  return invokeGeeQuery("gee_chunked_download", params, {}, scope);
}

export async function geeArtifactGet(
  artifactId: string,
  sessionId?: string | null
): Promise<GeeArtifactRecord> {
  if (sessionId) {
    let reader: ((sid: string, id: string) => Promise<Record<string, unknown>>) | undefined;
    try {
      reader = getDesktopShellBridge()?.agent?.readSessionArtifact;
    } catch {
      reader = undefined;
    }
    if (typeof reader === "function") {
      return (await reader(sessionId, artifactId)) as unknown as GeeArtifactRecord;
    }
  }
  return invokeGeeQuery<GeeArtifactRecord>("gee_artifact_get", { artifact_id: artifactId });
}

export function geeScriptPreview(
  approvalId: string
): Promise<{ ok: boolean; approval_id: string; script: string; script_sha256: string }> {
  return invokeGeeQuery("gee_script_preview", { approval_id: approvalId });
}

export function geeScriptExecute(
  approvalId: string,
  script: string,
  bbox?: [number, number, number, number],
  scope?: GeeQueryScopeOptions
): Promise<any> {
  return invokeGeeQuery(
    "gee_script_execute",
    {
      approval_id: approvalId,
      script,
      bbox,
    },
    {},
    scope
  );
}

export function geeRestyleLayer(params: {
  artifactId: string;
  sessionId?: string | null;
  visMin?: number;
  visMax?: number;
  palette?: string[];
}): Promise<GeeRestyleResult> {
  const payload: Record<string, any> = {
    artifact_id: params.artifactId,
  };
  if (typeof params.visMin === "number") payload.vis_min = params.visMin;
  if (typeof params.visMax === "number") payload.vis_max = params.visMax;
  if (Array.isArray(params.palette) && params.palette.length >= 2) {
    payload.palette = params.palette;
  }
  return invokeGeeQuery<GeeRestyleResult>(
    "gee_restyle_layer",
    payload,
    {},
    params.sessionId ? { sessionId: params.sessionId } : undefined
  );
}

export function geeProbePixel(params: {
  artifactId: string;
  sessionId?: string | null;
  lon: number;
  lat: number;
}): Promise<GeeProbePixelResult> {
  return invokeGeeQuery<GeeProbePixelResult>(
    "gee_probe_pixel",
    {
      artifact_id: params.artifactId,
      lon: params.lon,
      lat: params.lat,
    },
    {},
    params.sessionId ? { sessionId: params.sessionId } : undefined
  );
}

export function resolveSessionIdFromWorkspaceId(
  workspaceId: MapWorkspaceId = "manual"
): string | null {
  if (!workspaceId.startsWith("agent:")) return null;
  const sid = workspaceId.slice("agent:".length).trim();
  if (!sid || sid === "draft") return null;
  return sid;
}
// ============================================================================
// Workspace-Bucketed Cloud Layer Facade (backed exclusively by `mapLayerStore`)
// ============================================================================

export type GeeMapLayerItem = CloudMapLayerItem;
export type GeeSwipeState = CloudSwipeState;
export type GeeLayerStoreSnapshot = CloudLayerStoreSnapshot;

export function getGeeLayerStoreSnapshot(
  workspaceId: MapWorkspaceId = "manual"
): GeeLayerStoreSnapshot {
  return getWorkspaceCloudSnapshot(workspaceId);
}

export function subscribeGeeLayerStore(listener: () => void): () => void {
  return subscribeMapLayerStore(listener);
}

export function resetGeeLayerStoreForTest(): void {
  resetMapLayerStoreForTest();
}

export function resetWorkspaceGeeLayers(workspaceId: MapWorkspaceId): void {
  resetWorkspaceCloudLayers(workspaceId);
}

export function migrateWorkspaceGeeLayers(
  fromWorkspaceId: MapWorkspaceId,
  toWorkspaceId: MapWorkspaceId
): void {
  migrateWorkspaceCloudLayers(fromWorkspaceId, toWorkspaceId);
}

/**
 * Explicit Copy-on-Handoff helper: deep-clones cloud / vector / local GIS layers
 * (and active swipe pair if present) from an Agent session workspace into Manual Workbench
 * ONLY when explicitly invoked by the user's sync-to-workbench action.
 */
export function copyWorkspaceGeeLayersToManual(sourceWorkspaceId: MapWorkspaceId): number {
  return copyWorkspaceCloudLayersToManual(sourceWorkspaceId);
}

/**
 * Atomic turn-revert rollback: removes all cloud layers in `workspaceId` whose
 * `createdAtEventSeq >= beforeSeq` and clears dangling swipe references.
 */
export function truncateWorkspaceGeeLayersFromSeq(
  workspaceId: MapWorkspaceId,
  beforeSeq: number
): string[] {
  return truncateWorkspaceCloudLayersFromSeq(workspaceId, beforeSeq);
}

/**
 * Registers a GIS layer (GEE cloud, local raster/vector, or geo-compute
 * output) directly through the unified registry with an EXPLICIT sourceKind
 * resolved by the legacy adapter — local and compute layers are never
 * smuggled behind a `gee:` cloud shell. The registry is the single source of
 * truth; the legacy cloud snapshot is derived from it on read.
 */
export function pushGeeMapLayer(
  input: Omit<GeeMapLayerItem, "visible" | "opacity" | "pinned"> & {
    visible?: boolean;
    opacity?: number;
    pinned?: boolean;
  },
  autoZoomOrWorkspace: boolean | MapWorkspaceId = true,
  workspaceIdArg: MapWorkspaceId = "manual"
): GeeMapLayerItem {
  const autoZoom = typeof autoZoomOrWorkspace === "boolean" ? autoZoomOrWorkspace : true;
  const workspaceId: MapWorkspaceId =
    typeof autoZoomOrWorkspace === "string" ? autoZoomOrWorkspace : workspaceIdArg;
  return pushWorkspaceCloudLayer(input, autoZoom, workspaceId);
}

export function formatCompactGeeDateRangeTag(
  startDate?: string | null,
  endDate?: string | null
): string {
  const s = (startDate ?? "").trim();
  const e = (endDate ?? "").trim();
  if (!s && !e) return "";
  if (s && !e) return s;
  if (!s && e) return e;
  if (s === e) return s;
  const sMatch = s.match(/^(\d{4})-(\d{2})(?:-\d{2})?$/);
  const eMatch = e.match(/^(\d{4})-(\d{2})(?:-\d{2})?$/);
  if (sMatch && eMatch) {
    if (sMatch[1] === eMatch[1]) {
      return sMatch[2] === eMatch[2]
        ? `${sMatch[1]}-${sMatch[2]}`
        : `${sMatch[1]}-${sMatch[2]}~${eMatch[2]}`;
    }
    return `${sMatch[1]}-${sMatch[2]}~${eMatch[1]}-${eMatch[2]}`;
  }
  return `${s}~${e}`;
}

export function resolveGeeArtifactDisplayTitle(record: GeeArtifactRecord): string {
  const rawTitle = (record.title ?? "").trim();
  const isStaticDem =
    /\b(?:dem|dsm|dtm|glo[-_]?30|glo[-_]?90|srtm|nasadem|fabdem|aw3d30|aster[\s_-]*gdem|merit[\s_-]*dem|elevation)\b|哥白尼.*高程|数字高程|高程模型/i.test(
      `${rawTitle} ${record.dataset_id ?? ""}`
    );
  const baseTitle = isStaticDem
    ? rawTitle
        .replace(/\s*[（(]([^()（）]+)[）)]/g, (_full, inner: string) => {
          const parts = inner
            .split(/\s*[·•,，/]\s*/)
            .map((part) => part.trim())
            .filter(
              (part) =>
                part.length > 0 &&
                !/^(?:median|mean|mosaic|min|max|first|mode|sum|中值|均值|镶嵌)$/i.test(part)
            );
          return parts.length === 0 ? "" : ` (${parts.join(" · ")})`;
        })
        .replace(/\s{2,}/g, " ")
        .trim()
    : rawTitle;
  const tr = record.data_layer_record?.time_range;
  const startDate = record.start_date ?? (tr?.is_timeless ? null : tr?.start_date) ?? null;
  const endDate = record.end_date ?? (tr?.is_timeless ? null : tr?.end_date) ?? null;
  const tag = isStaticDem ? "" : formatCompactGeeDateRangeTag(startDate, endDate);
  if (!tag || !baseTitle) return baseTitle;
  if (baseTitle.includes(tag) || (startDate && baseTitle.includes(startDate))) {
    return baseTitle;
  }
  const trailingParen = baseTitle.match(/^(.*)\(([^()]+)\)\s*$/);
  if (trailingParen) {
    return `${trailingParen[1].trim()} (${trailingParen[2].trim()} · ${tag})`;
  }
  return `${baseTitle} (${tag})`;
}

export function pushGeeArtifactToMap(
  record: GeeArtifactRecord,
  mode: "single" | "swipe" = "single",
  workspaceId: MapWorkspaceId = "manual",
  options?: { createdAtEventSeq?: number | null; autoZoom?: boolean }
): void {
  const createdAtEventSeq = options?.createdAtEventSeq ?? null;
  const displayTitle = resolveGeeArtifactDisplayTitle(record);
  if (
    mode === "swipe" &&
    (record.before_tile_url_template || record.before_preview_data_url) &&
    (record.after_tile_url_template || record.after_preview_data_url)
  ) {
    const beforeId = `${record.artifact_id}-before`;
    const afterId = `${record.artifact_id}-after`;
    const beforeLayer: GeeMapLayerItem = {
      id: beforeId,
      title: t("mapWorkbench.gee.beforePeriodSuffix", { title: displayTitle }),
      datasetId: record.dataset_id,
      operation: "before",
      bbox: record.bbox,
      visible: true,
      opacity: 0.92,
      pinned: true,
      tileUrlTemplate: record.before_tile_url_template,
      previewDataUrl: record.before_preview_data_url,
      visMin: -1,
      visMax: 1,
      palette: ["#d73027", "#fee08b", "#1a9850"],
      unit: record.unit,
      createdAtEventSeq,
      artifactId: record.artifact_id,
    };
    const afterLayer: GeeMapLayerItem = {
      id: afterId,
      title: t("mapWorkbench.gee.afterPeriodSuffix", { title: displayTitle }),
      datasetId: record.dataset_id,
      operation: "after",
      bbox: record.bbox,
      visible: true,
      opacity: 0.92,
      pinned: true,
      tileUrlTemplate: record.after_tile_url_template,
      previewDataUrl: record.after_preview_data_url,
      visMin: -1,
      visMax: 1,
      palette: ["#d73027", "#fee08b", "#1a9850"],
      unit: record.unit,
      createdAtEventSeq,
      artifactId: record.artifact_id,
    };
    setWorkspaceCloudSwipePair(
      beforeLayer,
      afterLayer,
      record.bbox,
      workspaceId,
      options?.autoZoom ?? true
    );
    return;
  }

  pushGeeMapLayer(
    {
      id: record.artifact_id,
      title: displayTitle,
      datasetId: record.dataset_id,
      operation: record.operation,
      bbox: record.bbox,
      tileUrlTemplate: record.tile_url_template,
      previewDataUrl: record.preview_data_url,
      vectorGeoJson: record.vector_geojson ?? null,
      visMin: record.vis_min,
      visMax: record.vis_max,
      palette: Array.isArray(record.palette) ? record.palette : [],
      unit: record.unit || "",
      stats: record.stats,
      pinned: false,
      createdAtEventSeq,
      artifactId: record.artifact_id,
    },
    options?.autoZoom ?? true,
    workspaceId
  );
}

export function updateGeeMapLayer(
  id: string,
  patch: Partial<
    Pick<
      GeeMapLayerItem,
      "visible" | "opacity" | "pinned" | "title" | "tileUrlTemplate" | "visMin" | "visMax" | "palette"
    >
  >,
  workspaceId: MapWorkspaceId = "manual"
): void {
  updateWorkspaceCloudLayer(id, patch, workspaceId);
}

export function removeGeeMapLayer(
  id: string,
  workspaceId: MapWorkspaceId = "manual"
): void {
  removeWorkspaceCloudLayer(id, workspaceId);
}

export function clearUnpinnedGeeMapLayers(workspaceId: MapWorkspaceId = "manual"): void {
  clearUnpinnedWorkspaceCloudLayers(workspaceId);
}

export function setGeeSwipeState(
  patch: Partial<GeeSwipeState>,
  workspaceId: MapWorkspaceId = "manual"
): void {
  setWorkspaceCloudSwipeState(patch, workspaceId);
}

export function zoomToGeeBbox(
  bbox: [number, number, number, number],
  workspaceId: MapWorkspaceId = "manual"
): void {
  zoomToWorkspaceCloudBbox(bbox, workspaceId);
}
