/**
 * Typed Tauri IPC wrappers for Copernicus CLMS EGMS credentials, spatial tile
 * search, and confined ZIP downloads (`src-tauri/src/egms_commands.rs`).
 *
 * Security invariants:
 * - Presence-only credential status (`"set" | "none" | "unavailable"`).
 * - Client-side byte cap (`MAX_CLMS_SERVICE_KEY_BYTES = 131_072`) and JSON
 *   schema validation run strictly before IPC.
 * - Never logs, persists, or echoes raw CLMS `token.jwt` JSON or private keys.
 */

import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import {
  COMMUNITY_MIRROR_PROVENANCE,
  EGMS_ATTRIBUTION,
  OFFICIAL_EGMS_PROVENANCE,
  type EgmsDirection,
  type EgmsLevel,
  type EgmsOrthoComponent,
  type EgmsRelease,
  type EgmsSwath,
} from "./mapLayers/egmsDeckAdapter.ts";

export {
  COMMUNITY_MIRROR_PROVENANCE,
  EGMS_ATTRIBUTION,
  OFFICIAL_EGMS_PROVENANCE,
  type EgmsDirection,
  type EgmsLevel,
  type EgmsOrthoComponent,
  type EgmsRelease,
  type EgmsSwath,
};

export const CLMS_EGMS_KEYRING_SERVICE = "eostage:clms-egms";
export const MAX_CLMS_SERVICE_KEY_BYTES = 131_072;
export const EGMS_CREDENTIALS_CHANGED_EVENT = "eostage:credentials-changed";

export const CLMS_PORTAL_URL = "https://land.copernicus.eu/";
export const CLMS_TOKEN_DOCS_URL =
  "https://land.copernicus.eu/en/how-to-guides/how-to-download-spatial-data/how-to-access-clms-apis";

export type EgmsCredentialState = "set" | "none" | "unavailable";

export interface EgmsCredentialStatusResponse {
  /** Presence-only state matching Rust `EgmsCredentialStatusResponse.status`. */
  status: EgmsCredentialState;
  configured: boolean;
  keyring_service: string;
}

export type EgmsBbox = [number, number, number, number];

export interface EgmsTileHit {
  id: string;
  level: EgmsLevel;
  release: EgmsRelease;
  direction?: EgmsDirection | null;
  swath?: EgmsSwath | null;
  ortho_component?: EgmsOrthoComponent | null;
  relative_orbit?: number | null;
  burst_id?: string | null;
  tile_code?: string | null;
  filename?: string | null;
  epsg?: number | null;
  query_id?: string | null;
  download_url?: string | null;
  bbox?: EgmsBbox | null;
  geometry?: Record<string, unknown> | null;
  size_bytes?: number | null;
  intersects_aoi: boolean;
  overlap_ratio: number;
  provenance: string;
}

export interface EgmsCommunityPreviewHint {
  provenance: string;
  attribution: string;
  release: string;
  level: string;
  country_code?: string | null;
  pmtiles_hint_url?: string | null;
  notice: string;
}

export interface EgmsSearchTilesRequest {
  bbox?: EgmsBbox | null;
  aoi_geojson?: Record<string, unknown> | null;
  level?: EgmsLevel | null;
  levels?: EgmsLevel[];
  release?: EgmsRelease | null;
  direction?: EgmsDirection | null;
  directions?: EgmsDirection[];
  swath?: EgmsSwath | null;
  swaths?: EgmsSwath[];
  ortho_component?: EgmsOrthoComponent | null;
  ortho_components?: EgmsOrthoComponent[];
  relative_orbits?: number[];
  burst_cycles?: string[];
  limit?: number | null;
  include_community_preview?: boolean;
  community_country_code?: string | null;
}

export interface EgmsSearchTilesResponse {
  ok: boolean;
  credential_status: string;
  query_ids: string[];
  tile_count: number;
  tiles: EgmsTileHit[];
  remote_bboxes_queried: EgmsBbox[];
  filtered_out_count: number;
  release: string;
  provenance: string;
  attribution: string;
  community_preview_hints?: EgmsCommunityPreviewHint[];
}

export interface EgmsDownloadTileRequest {
  download_url?: string | null;
  filename: string;
  workspace_id?: string | null;
  tile_id?: string | null;
  level?: EgmsLevel | null;
  release?: EgmsRelease | null;
  query_id?: string | null;
}

export interface EgmsDownloadTileResult {
  workspace_id: string;
  saved_path: string;
  relative_path: string;
  sidecar_path: string;
  sidecar_relative_path: string;
  filename: string;
  bytes_written: number;
  sha256: string;
  zip_entries: number;
  zip_uncompressed_bytes: number;
  provenance: string;
  attribution: string;
  retrieved_at_utc: string;
}

export type EgmsInvoker = <T = unknown>(
  command: string,
  args?: Record<string, unknown>,
) => Promise<T>;

export type ClmsServiceKeyValidationResult =
  | { ok: true; byteLength: number }
  | {
      ok: false;
      code: "EGMS_CREDENTIAL_EMPTY" | "EGMS_CREDENTIAL_TOO_LARGE" | "EGMS_CREDENTIAL_INVALID";
    };

let testOverrideInvoker: EgmsInvoker | null = null;

/** Overrides the Tauri IPC invoker strictly for unit and interaction tests. */
export function setEgmsInvokerForTest(invoker: EgmsInvoker | null): void {
  testOverrideInvoker = invoker;
}

function hasTauriDesktopInvoker(): boolean {
  if (typeof window === "undefined") return false;
  const internals = (window as unknown as { __TAURI_INTERNALS__?: { invoke?: unknown } })
    .__TAURI_INTERNALS__;
  return Boolean(internals && typeof internals.invoke === "function");
}

function dispatchCredentialsChangedEvent(): void {
  if (typeof window === "undefined" || typeof window.dispatchEvent !== "function") return;
  const EventCtor = window.CustomEvent ?? globalThis.CustomEvent;
  if (typeof EventCtor !== "function") return;
  try {
    window.dispatchEvent(
      new EventCtor(EGMS_CREDENTIALS_CHANGED_EVENT, {
        detail: { accountId: "clms_egms" },
      }),
    );
  } catch {
    // Ignore event dispatch errors in restricted environments.
  }
}

function invokeEgms<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (testOverrideInvoker) {
    return testOverrideInvoker<T>(command, args);
  }
  return args === undefined ? tauriInvoke<T>(command) : tauriInvoke<T>(command, args);
}

/**
 * Validates CLMS `token.jwt` JSON size and required string fields client-side
 * before crossing Tauri IPC. Never returns or echoes credential values.
 */
export function validateClmsServiceKeyJson(rawJson: string): ClmsServiceKeyValidationResult {
  if (typeof rawJson !== "string" || !rawJson.trim()) {
    return { ok: false, code: "EGMS_CREDENTIAL_EMPTY" };
  }
  const byteLength = new TextEncoder().encode(rawJson).byteLength;
  if (byteLength > MAX_CLMS_SERVICE_KEY_BYTES) {
    return { ok: false, code: "EGMS_CREDENTIAL_TOO_LARGE" };
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawJson);
  } catch {
    return { ok: false, code: "EGMS_CREDENTIAL_INVALID" };
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return { ok: false, code: "EGMS_CREDENTIAL_INVALID" };
  }
  const rec = parsed as Record<string, unknown>;
  for (const field of ["client_id", "user_id", "token_uri", "private_key"] as const) {
    const val = rec[field];
    if (typeof val !== "string" || !val.trim()) {
      return { ok: false, code: "EGMS_CREDENTIAL_INVALID" };
    }
  }
  return { ok: true, byteLength };
}

/**
 * Strictly normalizes any credential status payload into presence-only form,
 * never echoing unexpected strings back into React state.
 */
export function normalizeEgmsCredentialStatus(
  raw: Partial<EgmsCredentialStatusResponse> | null | undefined,
): EgmsCredentialStatusResponse {
  const rawStatus = raw?.status;
  const status: EgmsCredentialState =
    rawStatus === "set" ? "set" : rawStatus === "none" ? "none" : "unavailable";
  return {
    status,
    configured: status === "set",
    keyring_service:
      typeof raw?.keyring_service === "string" && raw.keyring_service.trim()
        ? raw.keyring_service
        : CLMS_EGMS_KEYRING_SERVICE,
  };
}

const KNOWN_ERROR_CODE_PATTERN = /^(?:EGMS_[A-Z0-9_]+|CREDENTIAL_STORE_UNAVAILABLE|DL\d{3})$/;

/** Extracts a safe normalized EGMS / credential error code when present. */
export function extractEgmsErrorCode(error: unknown): string | null {
  if (typeof error === "string") {
    const trimmed = error.trim();
    if (KNOWN_ERROR_CODE_PATTERN.test(trimmed)) return trimmed;
    const match = trimmed.match(/\b(EGMS_[A-Z0-9_]+|CREDENTIAL_STORE_UNAVAILABLE|DL\d{3})\b/);
    return match ? match[1] : null;
  }
  if (error && typeof error === "object") {
    const rec = error as { code?: unknown; message?: unknown; context?: unknown };
    if (typeof rec.code === "string" && KNOWN_ERROR_CODE_PATTERN.test(rec.code.trim())) {
      return rec.code.trim();
    }
    if (typeof rec.message === "string") {
      return extractEgmsErrorCode(rec.message);
    }
  }
  return null;
}

/**
 * Formats an EGMS IPC error while guaranteeing private key PEM blocks or raw
 * credential fields are never surfaced in UI feedback.
 */
export function formatEgmsIpcError(error: unknown, fallbackMessage: string): string {
  const knownCode = extractEgmsErrorCode(error);
  if (knownCode) return knownCode;

  let raw = "";
  if (typeof error === "string") {
    raw = error;
  } else if (error && typeof error === "object") {
    const rec = error as { message?: unknown; context?: unknown };
    if (typeof rec.context === "string" && rec.context.trim()) {
      raw = rec.context.trim();
    } else if (typeof rec.message === "string" && rec.message.trim()) {
      raw = rec.message.trim();
    }
  }
  if (!raw) return fallbackMessage;
  if (
    /BEGIN [A-Z ]*PRIVATE KEY/i.test(raw) ||
    /"private_key"\s*:/i.test(raw) ||
    /"client_id"\s*:/i.test(raw) ||
    /"user_id"\s*:/i.test(raw)
  ) {
    return fallbackMessage;
  }
  return raw;
}

/**
 * Queries presence-only status for the stored CLMS EGMS service key.
 * Returns a quiet `"none"` fallback when running outside Tauri without a test
 * invoker so browser/jsdom renders never emit unsolicited alert errors.
 */
export async function egmsCredentialStatus(): Promise<EgmsCredentialStatusResponse> {
  if (!testOverrideInvoker && !hasTauriDesktopInvoker()) {
    return {
      status: "none",
      configured: false,
      keyring_service: CLMS_EGMS_KEYRING_SERVICE,
    };
  }
  const raw = await invokeEgms<EgmsCredentialStatusResponse>("egms_credential_status");
  return normalizeEgmsCredentialStatus(raw);
}

/**
 * Validates size/schema locally and saves CLMS `token.jwt` JSON in the native
 * OS keyring. Dispatches `eostage:credentials-changed` on success.
 */
export async function egmsCredentialSave(
  rawJson: string,
): Promise<EgmsCredentialStatusResponse> {
  const check = validateClmsServiceKeyJson(rawJson);
  if (!check.ok) {
    throw new Error(check.code);
  }
  const raw = await invokeEgms<EgmsCredentialStatusResponse>("egms_credential_save", {
    rawJson,
  });
  const normalized = normalizeEgmsCredentialStatus(raw);
  if (normalized.status === "set") {
    dispatchCredentialsChangedEvent();
  }
  return normalized;
}

/** Clears the stored CLMS EGMS service key from the native OS keyring. */
export async function egmsCredentialClear(): Promise<EgmsCredentialStatusResponse> {
  const raw = await invokeEgms<EgmsCredentialStatusResponse>("egms_credential_clear");
  const normalized = normalizeEgmsCredentialStatus(raw);
  dispatchCredentialsChangedEvent();
  return normalized;
}

/** Searches EGMS Archive API tiles/bursts matching the supplied request. */
export async function egmsSearchTiles(
  request: EgmsSearchTilesRequest,
): Promise<EgmsSearchTilesResponse> {
  return invokeEgms<EgmsSearchTilesResponse>("egms_search_tiles", { request });
}

/** Downloads and validates a confined EGMS ZIP archive with attribution sidecar. */
export async function egmsDownloadTile(
  request: EgmsDownloadTileRequest,
): Promise<EgmsDownloadTileResult> {
  return invokeEgms<EgmsDownloadTileResult>("egms_download_tile", { request });
}
