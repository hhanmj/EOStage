import { invoke as tauriInvoke } from "@tauri-apps/api/core";

import { isTauriDesktopHost } from "./desktopShellBridge.ts";

export type OpenScienceSource = "datacite" | "zenodo" | "figshare" | "stac_index";

export type OpenScienceBbox = [number, number, number, number];

export interface OpenScienceSearchRequest {
  query: string;
  sources?: OpenScienceSource[];
  bbox?: OpenScienceBbox;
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
