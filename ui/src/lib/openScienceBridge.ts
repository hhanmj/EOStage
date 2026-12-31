import { invoke as tauriInvoke } from "@tauri-apps/api/core";

import { isTauriDesktopHost } from "./desktopShellBridge.ts";

export type OpenScienceSource =
  | "datacite"
  | "zenodo"
  | "figshare"
  | "stac_index"
  | "ckan"
  | "owid"
  | "arcgis_feature"
  | "curated_picks";

export type OpenScienceBbox = [number, number, number, number];

export interface OpenScienceSearchRequest {
  query: string;
  sources?: OpenScienceSource[];
  bbox?: OpenScienceBbox;
  aoi_geojson?: Record<string, unknown>;
  portal_ids?: string[];
  resource_formats?: string[];
  year_from?: number;
  year_to?: number;
  license?: string;
  page?: number;
  page_size?: number;
}

export interface OpenScienceFileAsset {
  name: string;
  download_url: string;
  size_bytes: number | null;
  checksum: string | null;
  media_type: string | null;
}

export interface OpenScienceDatasetHit {
  id: string;
  doi: string | null;
  title: string;
  description: string | null;
  authors: string[];
  publisher: string | null;
  publication_year: number | null;
  license: string | null;
  source: OpenScienceSource;
  landing_url: string | null;
  bbox: OpenScienceBbox | null;
  keywords: string[];
  vertical_datum: string | null;
  file_count: number | null;
  total_size_bytes: number | null;
  files_loaded: boolean;
  files: OpenScienceFileAsset[];
  portal_id?: string | null;
  footprint_geojson?: Record<string, unknown> | null;
  citation_text?: string | null;
  units?: string[] | null;
  overlap_ratio?: number | null;
}

export interface OpenScienceSourceStatus {
  source: OpenScienceSource;
  ok: boolean;
  hit_count: number;
  total_available: number | null;
  elapsed_ms: number;
  error: string | null;
}

export interface OpenScienceSearchResponse {
  hits: OpenScienceDatasetHit[];
  total: number;
  per_source_status: OpenScienceSourceStatus[];
  warnings: string[];
}

export interface OpenScienceFilesRequest {
  doi_or_id: string;
  source?: OpenScienceSource;
}

export interface OpenScienceFilesResponse {
  doi_or_id: string;
  source: OpenScienceSource;
  resolved_repo: string;
  files: OpenScienceFileAsset[];
}

export interface OpenScienceDownloadFileRequest {
  download_url: string;
  filename: string;
  checksum?: string | null;
  expected_size_bytes?: number | null;
  workspace_id?: string | null;
  dataset_id?: string | null;
}

export interface OpenScienceDownloadFileResult {
  workspace_id: string;
  saved_path: string;
  relative_path: string;
  filename: string;
  bytes_written: number;
  checksum_status: "verified_sha256" | "verified_md5" | "unverified" | string;
  computed_sha256: string;
  computed_md5: string | null;
  expected_checksum: string | null;
}

export interface CkanPortalSpec {
  id: string;
  display_name: string;
  region: string;
  api_base_url: string;
  landing_base_url: string;
  spatial_param_mode: string;
  ckan_major_version: number;
  trusted_download_hosts: string[];
  default_enabled: boolean;
}

export interface ArcgisLayerStyle {
  color: string;
  radius?: number | null;
  width?: number | null;
}

export interface ArcgisLayerSpec {
  id: string;
  portal_id: string;
  display_name: string;
  publisher: string;
  category: string;
  geometry_type: string;
  service_url: string;
  out_fields: string[];
  default_max_record_count: number;
  default_style: ArcgisLayerStyle;
}

export interface CuratedGeosciencePick {
  id: string;
  provider_id: string;
  publisher: string;
  doi: string | null;
  title: string;
  description: string;
  license: string | null;
  publication_year: number | null;
  landing_url: string;
  bbox: OpenScienceBbox | null;
  keywords: string[];
  vertical_datum: string | null;
  citation_text?: string | null;
  resolve_strategy: string;
  direct_assets: OpenScienceFileAsset[];
}

export interface OpenScienceCuratedProviderSummary {
  provider_id: string;
  publisher: string;
  pick_count: number;
}

export interface OpenScienceRegistriesResponse {
  ckan_portals: CkanPortalSpec[];
  arcgis_layers: ArcgisLayerSpec[];
  curated_providers: OpenScienceCuratedProviderSummary[];
  curated_picks: CuratedGeosciencePick[];
}

export interface OwidColumnSchema {
  key: string;
  title_short: string;
  unit?: string | null;
  short_unit?: string | null;
  timespan?: string | null;
  citation_short?: string | null;
}

export interface OwidChartMetadata {
  slug: string;
  title: string;
  subtitle?: string | null;
  citation: string;
  license?: string | null;
  date_downloaded: string;
  columns: OwidColumnSchema[];
  csv_url: string;
  metadata_url: string;
  landing_url: string;
}

export interface OwidMaterializedResult {
  workspace_id: string;
  slug: string;
  title: string;
  citation: string;
  units: string[];
  csv_saved_path: string;
  csv_relative_path: string;
  meta_saved_path: string;
  meta_relative_path: string;
  csv_bytes_written: number;
  csv_sha256: string;
  meta_bytes_written: number;
  retrieved_at_utc: string;
}

export interface ArcgisLayerQueryRequest {
  layer_id: string;
  bbox?: OpenScienceBbox;
  aoi_geojson?: Record<string, unknown>;
  where_clause?: string;
  max_features?: number;
  out_fields?: string[];
  save_to_workspace?: boolean;
  workspace_id?: string | null;
}

export interface ArcgisLayerQueryResult {
  layer_id: string;
  portal_id: string;
  display_name: string;
  publisher: string;
  geometry_type: string;
  feature_collection: Record<string, unknown>;
  feature_count: number;
  vertex_count: number;
  pages_fetched: number;
  bytes_fetched: number;
  truncated: boolean;
  truncation_reason?: string | null;
  default_style: ArcgisLayerStyle;
  workspace_relative_path?: string | null;
}

export type OpenScienceInvoker = <T>(
  command: string,
  args?: Record<string, unknown>,
) => Promise<T>;

export async function searchOpenScienceDatasets(
  request: OpenScienceSearchRequest,
  invoker?: OpenScienceInvoker,
): Promise<OpenScienceSearchResponse> {
  if (!invoker && !isTauriDesktopHost()) {
    throw new Error("Open Science discovery requires the desktop application host.");
  }
  const run = invoker ?? ((cmd, args) => tauriInvoke(cmd, args));
  return run<OpenScienceSearchResponse>("open_science_search", { request });
}

export async function resolveOpenScienceFiles(
  request: OpenScienceFilesRequest,
  invoker?: OpenScienceInvoker,
): Promise<OpenScienceFilesResponse> {
  if (!invoker && !isTauriDesktopHost()) {
    throw new Error("Open Science file resolution requires the desktop application host.");
  }
  const run = invoker ?? ((cmd, args) => tauriInvoke(cmd, args));
  return run<OpenScienceFilesResponse>("open_science_resolve_files", { request });
}

export const resolveOpenScienceRepoFiles = resolveOpenScienceFiles;

export async function downloadOpenScienceFileToWorkspace(
  request: OpenScienceDownloadFileRequest,
  invoker?: OpenScienceInvoker,
): Promise<OpenScienceDownloadFileResult> {
  if (!invoker && !isTauriDesktopHost()) {
    throw new Error("Open Science project download requires the desktop application host.");
  }
  const run = invoker ?? ((cmd, args) => tauriInvoke(cmd, args));
  return run<OpenScienceDownloadFileResult>("open_science_download_file_to_workspace", {
    request,
  });
}

export async function listOpenScienceRegistries(
  invoker?: OpenScienceInvoker,
): Promise<OpenScienceRegistriesResponse> {
  if (!invoker && !isTauriDesktopHost()) {
    throw new Error("Open Science registry lookup requires the desktop application host.");
  }
  const run = invoker ?? ((cmd, args) => tauriInvoke(cmd, args));
  return run<OpenScienceRegistriesResponse>("open_science_list_registries");
}

export async function inspectOwidChart(
  slug: string,
  invoker?: OpenScienceInvoker,
): Promise<OwidChartMetadata> {
  if (!invoker && !isTauriDesktopHost()) {
    throw new Error("Open Science OWID inspection requires the desktop application host.");
  }
  const run = invoker ?? ((cmd, args) => tauriInvoke(cmd, args));
  return run<OwidChartMetadata>("open_science_inspect_owid", { slug });
}

export async function downloadOwidToWorkspace(
  slug: string,
  options?: { workspaceRoot?: string | null; workspaceId?: string | null },
  invoker?: OpenScienceInvoker,
): Promise<OwidMaterializedResult> {
  if (!invoker && !isTauriDesktopHost()) {
    throw new Error("Open Science OWID materialization requires the desktop application host.");
  }
  const run = invoker ?? ((cmd, args) => tauriInvoke(cmd, args));
  return run<OwidMaterializedResult>("open_science_download_owid_to_workspace", {
    slug,
    workspaceRoot: options?.workspaceRoot ?? null,
    workspaceId: options?.workspaceId ?? null,
  });
}

export async function queryArcgisLayer(
  request: ArcgisLayerQueryRequest,
  invoker?: OpenScienceInvoker,
): Promise<ArcgisLayerQueryResult> {
  if (!invoker && !isTauriDesktopHost()) {
    throw new Error("Open Science ArcGIS layer query requires the desktop application host.");
  }
  const run = invoker ?? ((cmd, args) => tauriInvoke(cmd, args));
  return run<ArcgisLayerQueryResult>("open_science_query_arcgis_layer", { request });
}

export async function listStacIndexCatalogs(
  query?: string,
  pageSize = 25,
  invoker?: OpenScienceInvoker,
): Promise<OpenScienceSearchResponse> {
  const trimmed = query?.trim() ?? "";
  return searchOpenScienceDatasets(
    {
      query: trimmed || "https",
      sources: ["stac_index"],
      page: 1,
      page_size: pageSize,
    },
    invoker,
  );
}
