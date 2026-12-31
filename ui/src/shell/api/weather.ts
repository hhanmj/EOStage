/**
 * Typed Tauri IPC wrappers for EOStage's native ECMWF / ARCO-ERA5 atmospheric
 * & weather stack (`src-tauri/src/weather_commands.rs`) and presence-only
 * Copernicus CDS API v2 credentials (`src-tauri/src/commands.rs`).
 *
 * Security invariants:
 * - Every command name, invoke argument key, serde field name, and enum value
 *   matches PR #332 Rust contracts 1:1.
 * - Presence-only CDS credential status never echoes raw keys.
 * - Client-side raw byte/UTF-16 cap & control-character checks run strictly
 *   before trimming and before crossing Tauri IPC.
 * - Structured error extraction never returns "[object Object]" and scrubs
 *   secret material from upstream/IPC messages.
 */

import { invoke as tauriInvoke } from "@tauri-apps/api/core";

export const CDS_API_KEYRING_SERVICE = "eostage:cds-api-key";
export const MAX_CDS_KEY_UTF16_UNITS = 1280;
export const MAX_CDS_KEY_BYTES = 2560;
export const CDS_PORTAL_URL = "https://cds.climate.copernicus.eu/how-to-api";
export const WEATHER_CREDENTIALS_CHANGED_EVENT = "eostage:credentials-changed";
export const STRATIFIED_TROPO_HIGH_THRESHOLD_MM = 15.0;
export const STRATIFIED_TROPO_HIGH_FLAG = "STRATIFIED_TROPO_HIGH";

export type WeatherProviderTier = "arco_era5" | "ecmwf_open_data" | "cds_api_v2";

export type AtmosphericVariable =
  | "tcwv"
  | "sp"
  | "msl"
  | "t2m"
  | "d2m"
  | "tp"
  | "z_sfc"
  | "z_pl"
  | "t_pl"
  | "q_pl";

export type EcmwfModel =
  | "ifs0p25"
  | "ifs0p1"
  | "aifs_single0p25"
  | "aifs_ens0p25";

export type EcmwfLevelSplit = "combined" | "surface" | "pressure_levels";

export type StagedPayloadFormat = "json" | "grib2" | "nc";

export type CdsCredentialSource =
  | "keychain"
  | "env"
  | "rc_file"
  | "none"
  | "unavailable";

/** Verified per-epoch atmospheric sounding point for optional chart overlay. */
export interface InsarAtmosphericEpochPoint {
  epoch_utc: string;
  source: string;
  zwd_mm?: number | null;
  los_delay_est_mm?: number | null;
  zhd_mm?: number | null;
  ztd_mm?: number | null;
}

/** Validates a WGS84 bounding box `[west, south, east, north]`, allowing antimeridian crossings (`west > east`). */
export function isValidWgs84Bbox(raw: readonly number[] | null | undefined): raw is [number, number, number, number] {
  if (!raw || raw.length < 4) return false;
  const west = Number(raw[0]);
  const south = Number(raw[1]);
  const east = Number(raw[2]);
  const north = Number(raw[3]);
  if (![west, south, east, north].every(Number.isFinite)) return false;
  if (south < -90 || north > 90 || west < -180 || east > 180) return false;
  if (south >= north || west === east) return false;
  return true;
}

/** Returns true only when a timestamp string includes an explicit UTC hour/minute (not calendar-date-only). */
export function isEpochTimestampExact(raw: string): boolean {
  const trimmed = raw.trim();
  return (
    /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:\d{2})$/i.test(trimmed) ||
    /^\d{8}T\d{6}Z?$/i.test(trimmed)
  );
}

export interface WeatherCdsCredentialStatus {
  configured: boolean;
  source: CdsCredentialSource;
  keyring_service: string;
}

export interface WeatherDatasetDescriptor {
  id: string;
  display_name: string;
  tier: WeatherProviderTier;
  requires_credentials: boolean;
  resolution_deg: number;
  temporal_cadence_hours: number;
  pressure_level_count: number;
  primary_endpoint: string;
  mirror_endpoint?: string | null;
  attribution: string;
}

export interface ArcoEra5LiveStatus {
  reachable: boolean;
  valid_time_start_utc?: string | null;
  valid_time_stop_utc?: string | null;
  valid_time_stop_era5t_utc?: string | null;
  last_updated_utc?: string | null;
  array_count?: number | null;
  error?: string | null;
}

export interface WeatherCatalogStatusRequest {
  probe_live?: boolean;
}

export interface WeatherCatalogStatusResponse {
  ok: boolean;
  datasets: WeatherDatasetDescriptor[];
  cds_credentials: WeatherCdsCredentialStatus;
  arco_era5_metadata_url: string;
  default_attribution: string;
  arco_era5_live_status?: ArcoEra5LiveStatus | null;
}

export interface AtmosphericSoundingRequest {
  bbox: [number, number, number, number];
  acquisition_epochs_utc: string[];
  variables: AtmosphericVariable[];
  pressure_levels_hpa?: number[] | null;
  incidence_angle_deg?: number | null;
  preferred_tier?: WeatherProviderTier | null;
}

export interface WeatherPlanQueryRequest extends AtmosphericSoundingRequest {
  pad_deg?: number | null;
  arco_era5t_stop_utc?: string | null;
  ecmwf_model?: EcmwfModel | null;
}

export interface EcmwfPlannedFile {
  split: EcmwfLevelSplit;
  step_hours: number;
  grib_url: string;
  index_url: string;
}

export interface WeatherEpochTierAssignment {
  epoch_utc: string;
  tier: WeatherProviderTier;
  ecmwf_grib_url?: string | null;
  ecmwf_index_url?: string | null;
  ecmwf_files?: EcmwfPlannedFile[];
}

export interface ArcoChunkRequest {
  variable: AtmosphericVariable;
  array_name: string;
  time_index: number;
  chunk_coords: number[];
  url: string;
  estimated_bytes: number;
}

export interface ArcoFetchPlan {
  zarr_format: string;
  metadata_url: string;
  spatial: Record<string, unknown>;
  brackets: Array<Record<string, unknown>>;
  chunks: ArcoChunkRequest[];
  estimated_total_bytes: number;
}

export interface WeatherPlanQueryResponse {
  ok: boolean;
  bbox: [number, number, number, number];
  cds_bbox_nwse: [number, number, number, number];
  epoch_routes: WeatherEpochTierAssignment[];
  arco_epoch_count: number;
  ecmwf_epoch_count: number;
  cds_epoch_count: number;
  arco_plan?: ArcoFetchPlan | null;
  estimated_total_bytes: number;
  cds_credential_configured: boolean;
  warnings: string[];
  attribution: string;
}

export interface PressureLevelSample {
  pressure_hpa: number;
  geopotential_m2_s2: number;
  temperature_k: number;
  specific_humidity_kg_kg: number;
}

export interface SurfaceAtmosphereInput {
  surface_pressure_hpa?: number | null;
  tcwv_kg_m2?: number | null;
  t2m_k?: number | null;
  surface_elevation_m?: number | null;
  high_elevation_m?: number | null;
  high_ztd_mm?: number | null;
  aoi_relief_m?: number | null;
  reference_ztd_mm?: number | null;
  pressure_levels?: PressureLevelSample[] | null;
}

export interface WeatherFetchSoundingRequest extends AtmosphericSoundingRequest {
  pad_deg?: number | null;
  ecmwf_model?: EcmwfModel | null;
  arco_era5t_stop_utc?: string | null;
  surface_reference?: SurfaceAtmosphereInput | null;
}

export interface StratifiedDelayAssessment {
  gradient_mm_per_km: number;
  relief_m: number;
  differential_delay_mm: number;
  risk_flag?: string | null;
}

export interface WeatherTropoMetrics {
  zhd_mm?: number | null;
  zwd_mm?: number | null;
  ztd_mm?: number | null;
  los_delay_est_mm?: number | null;
  stratified?: StratifiedDelayAssessment | null;
}

export interface SingleFieldRangeRequest {
  url: string;
  param: string;
  levtype: string;
  levelist?: string | null;
  range_header: string;
  byte_start: number;
  byte_end_inclusive: number;
  length: number;
}

export interface WeatherEpochSoundingResult {
  epoch_utc: string;
  tier: WeatherProviderTier;
  provider_id: string;
  bytes_fetched: number;
  estimated_chunk_bytes: number;
  matched_variables: string[];
  missing_variables: string[];
  ecmwf_single_ranges?: SingleFieldRangeRequest[];
  warnings: string[];
}

export interface WeatherFetchSoundingResponse {
  ok: boolean;
  provider_tier: WeatherProviderTier;
  provider_id: string;
  plan_status: string;
  observations_decoded: boolean;
  observation_source: string;
  bytes_fetched: number;
  estimated_chunk_bytes: number;
  epoch_count: number;
  epoch_results?: WeatherEpochSoundingResult[];
  valid_time_start_utc?: string | null;
  valid_time_stop_utc?: string | null;
  valid_time_stop_era5t_utc?: string | null;
  matched_variables: string[];
  missing_variables: string[];
  ecmwf_single_ranges?: SingleFieldRangeRequest[];
  tropo: WeatherTropoMetrics;
  warnings: string[];
  attribution: string;
  retrieved_at_utc: string;
}

export interface WeatherGacosSampleSpec {
  epoch_utc: string;
  gacos_ztd_rel_path: string;
  gacos_rsc_rel_path?: string | null;
  latitude?: number | null;
  longitude?: number | null;
}

export interface WeatherCrosscheckRequest {
  workspace_id?: string | null;
  workspace_dir?: string | null;
  gacos_samples: WeatherGacosSampleSpec[];
  era5_ztd_mm?: number[] | null;
  era5_staged_rel_paths?: string[] | null;
}

export interface GacosEra5CrossCheck {
  sample_count: number;
  pearson_r?: number | null;
  rmse_mm: number;
  mean_bias_mm: number;
  max_abs_diff_mm: number;
  outlier_epoch_indices: number[];
  outlier_threshold_mm: number;
}

export interface WeatherCrosscheckEpochPair {
  epoch_utc: string;
  gacos_ztd_mm: number;
  era5_ztd_mm: number;
  diff_gacos_minus_era5_mm: number;
  is_outlier: boolean;
}

export interface WeatherCrosscheckResponse {
  ok: boolean;
  workspace_id: string;
  era5_source: string;
  stats: GacosEra5CrossCheck;
  pairs: WeatherCrosscheckEpochPair[];
  outlier_epochs: string[];
  attribution: string;
}

export interface WeatherStageMintpyEra5Request {
  workspace_id?: string | null;
  workspace_dir?: string | null;
  epoch_token_utc: string;
  payload_format?: StagedPayloadFormat;
  payload_json?: unknown;
  payload_base64?: string | null;
  bbox?: [number, number, number, number] | null;
  variables?: string[];
  provider_id?: string | null;
  ztd_mm?: number | null;
}

export interface WeatherStageMintpyEra5Response {
  ok: boolean;
  workspace_id: string;
  epoch_token_utc: string;
  saved_path: string;
  relative_path: string;
  sidecar_path: string;
  sidecar_relative_path: string;
  filename: string;
  bytes_written: number;
  sha256: string;
  provider_id: string;
  attribution: string;
  staged_at_utc: string;
}

export interface DesktopCredentialStatus {
  ok: boolean;
  cdse: string;
  usgs: string;
  earthdata: string;
  earthdata_input: unknown;
  bhoonidhi: string;
  opentopography: string;
  gacos: string;
  cds: string;
}

export interface DesktopCredentialMutation {
  ok: boolean;
  status: DesktopCredentialStatus;
  removed: boolean;
}

export type WeatherInvoker = <T = unknown>(
  command: string,
  args?: Record<string, unknown>,
) => Promise<T>;

export type CdsApiKeyValidationResult =
  | { ok: true; byteLength: number; utf16Length: number }
  | {
      ok: false;
      code:
        | "CDS_CREDENTIAL_EMPTY"
        | "CDS_CREDENTIAL_TOO_LARGE"
        | "CDS_CREDENTIAL_CONTROL_CHAR"
        | "CDS_CREDENTIAL_WHITESPACE";
    };

let testOverrideInvoker: WeatherInvoker | null = null;
const cdsMutationQueues = new Map<string, Promise<unknown>>();

function enqueueCdsMutation<T>(fn: () => Promise<T>): Promise<T> {
  const prev = cdsMutationQueues.get(CDS_API_KEYRING_SERVICE) ?? Promise.resolve();
  const next = prev.catch(() => undefined).then(fn);
  cdsMutationQueues.set(CDS_API_KEYRING_SERVICE, next);
  void next.finally(() => {
    if (cdsMutationQueues.get(CDS_API_KEYRING_SERVICE) === next) {
      cdsMutationQueues.delete(CDS_API_KEYRING_SERVICE);
    }
  });
  return next;
}

function buildSafeCredentialStatus(
  raw: Partial<DesktopCredentialStatus> | null | undefined,
  cdsSource: CdsCredentialSource,
): DesktopCredentialStatus {
  return {
    ok: Boolean(raw?.ok),
    cdse: typeof raw?.cdse === "string" ? raw.cdse : "none",
    usgs: typeof raw?.usgs === "string" ? raw.usgs : "none",
    earthdata: typeof raw?.earthdata === "string" ? raw.earthdata : "none",
    earthdata_input: raw?.earthdata_input ?? {},
    bhoonidhi: typeof raw?.bhoonidhi === "string" ? raw.bhoonidhi : "none",
    opentopography: typeof raw?.opentopography === "string" ? raw.opentopography : "none",
    gacos: typeof raw?.gacos === "string" ? raw.gacos : "none",
    cds: cdsSource,
  };
}

/** Overrides the Tauri IPC invoker strictly for unit and interaction tests. */
export function setWeatherInvokerForTest(invoker: WeatherInvoker | null): void {
  testOverrideInvoker = invoker;
}

function hasTauriDesktopInvoker(): boolean {
  if (typeof window === "undefined") return false;
  const internals = (window as unknown as { __TAURI_INTERNALS__?: { invoke?: unknown } })
    .__TAURI_INTERNALS__;
  return Boolean(internals && typeof internals.invoke === "function");
}

function invokeWeather<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (testOverrideInvoker) {
    return testOverrideInvoker<T>(command, args);
  }
  return args === undefined ? tauriInvoke<T>(command) : tauriInvoke<T>(command, args);
}

function dispatchCdsCredentialsChanged(): void {
  if (typeof window === "undefined" || typeof window.dispatchEvent !== "function") return;
  const EventCtor = window.CustomEvent ?? globalThis.CustomEvent;
  if (typeof EventCtor !== "function") return;
  try {
    window.dispatchEvent(
      new EventCtor(WEATHER_CREDENTIALS_CHANGED_EVENT, {
        detail: { accountId: "cds" },
      }),
    );
  } catch {
    // Ignore event dispatch errors in restricted environments.
  }
}

export function isCdsSourceConfigured(source: CdsCredentialSource): boolean {
  return source === "keychain" || source === "env" || source === "rc_file";
}

export function normalizeCdsCredentialSource(raw: unknown): CdsCredentialSource {
  if (raw === "keychain" || raw === "env" || raw === "rc_file" || raw === "none") {
    return raw;
  }
  return "unavailable";
}

/**
 * Validates raw CDS API v2 key strictly BEFORE trimming and BEFORE crossing IPC.
 * Matches `validate_cds_api_key` in Rust (`crates/insar-download/src/credentials.rs`).
 */
export function validateCdsApiKey(rawKey: string): CdsApiKeyValidationResult {
  if (typeof rawKey !== "string") {
    return { ok: false, code: "CDS_CREDENTIAL_EMPTY" };
  }
  const utf16Length = rawKey.length;
  if (utf16Length > MAX_CDS_KEY_UTF16_UNITS) {
    return { ok: false, code: "CDS_CREDENTIAL_TOO_LARGE" };
  }
  const byteLength = new TextEncoder().encode(rawKey).byteLength;
  if (byteLength > MAX_CDS_KEY_BYTES) {
    return { ok: false, code: "CDS_CREDENTIAL_TOO_LARGE" };
  }
  // Reject control chars (including \r, \n, \0, \t) BEFORE trim.
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f-\u009f]/.test(rawKey)) {
    return { ok: false, code: "CDS_CREDENTIAL_CONTROL_CHAR" };
  }
  const trimmed = rawKey.trim();
  if (!trimmed) {
    return { ok: false, code: "CDS_CREDENTIAL_EMPTY" };
  }
  if (/\s/.test(trimmed)) {
    return { ok: false, code: "CDS_CREDENTIAL_WHITESPACE" };
  }
  return { ok: true, byteLength, utf16Length };
}

const KNOWN_ERROR_CODE_PATTERN =
  /^(?:WEATHER_[A-Z0-9_]+|CDS_CREDENTIAL_[A-Z0-9_]+|CREDENTIAL_STORE_UNAVAILABLE|DL\d{3})$/;

/** Extracts a safe normalized weather / credential error code when present. */
export function extractWeatherErrorCode(error: unknown): string | null {
  if (typeof error === "string") {
    const trimmed = error.trim();
    if (KNOWN_ERROR_CODE_PATTERN.test(trimmed)) return trimmed;
    const match = trimmed.match(
      /\b(WEATHER_[A-Z0-9_]+|CDS_CREDENTIAL_[A-Z0-9_]+|CREDENTIAL_STORE_UNAVAILABLE|DL\d{3})\b/,
    );
    return match ? match[1] : null;
  }
  if (error && typeof error === "object") {
    const rec = error as { code?: unknown; message?: unknown; context?: unknown };
    if (typeof rec.code === "string" && KNOWN_ERROR_CODE_PATTERN.test(rec.code.trim())) {
      return rec.code.trim();
    }
    if (typeof rec.context === "string") {
      const fromContext = extractWeatherErrorCode(rec.context);
      if (fromContext) return fromContext;
    }
    if (typeof rec.message === "string") {
      return extractWeatherErrorCode(rec.message);
    }
  }
  return null;
}

/** Scrubs potential secret values (API keys, tokens, PEM blocks) from error text. */
export function scrubWeatherSecretText(raw: string): string {
  return raw
    .replace(/-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)/gi, "[REDACTED]")
    .replace(/(PRIVATE-TOKEN\s*[:=]\s*)\S+/gi, "$1[REDACTED]")
    .replace(/(Authorization\s*:\s*(?:Bearer\s+)?)\S+/gi, "$1[REDACTED]")
    .replace(/((?:api[_-]?key|cds[_-]?key|token|secret)\s*[:=]\s*["']?)[^\s"',}]+/gi, "$1[REDACTED]")
    .replace(/\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi, "[REDACTED]")
    .replace(/\b\d{4,10}:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi, "[REDACTED]");
}

/**
 * Formats a structured `ShellError` or thrown value without ever producing
 * `"[object Object]"` or echoing secret material.
 */
export function formatWeatherError(error: unknown, fallbackMessage: string): string {
  let raw = "";
  if (typeof error === "string") {
    raw = error.trim();
  } else if (error && typeof error === "object") {
    const rec = error as { code?: unknown; context?: unknown; message?: unknown; message_key?: unknown };
    const parts: string[] = [];
    if (typeof rec.code === "string" && rec.code.trim()) {
      parts.push(rec.code.trim());
    }
    if (typeof rec.context === "string" && rec.context.trim()) {
      parts.push(rec.context.trim());
    } else if (typeof rec.message === "string" && rec.message.trim() && rec.message.trim() !== "[object Object]") {
      parts.push(rec.message.trim());
    } else if (typeof rec.message_key === "string" && rec.message_key.trim()) {
      parts.push(rec.message_key.trim());
    }
    raw = parts.join(": ").trim();
  }
  if (!raw || raw === "[object Object]") return fallbackMessage;
  const scrubbed = scrubWeatherSecretText(raw).trim();
  return scrubbed || fallbackMessage;
}

/**
 * Returns weather catalog descriptors and presence-only CDS credential status.
 * Quietly falls back outside Tauri when no test invoker is registered.
 */
export async function weatherCatalogStatus(
  request?: WeatherCatalogStatusRequest,
): Promise<WeatherCatalogStatusResponse> {
  if (!testOverrideInvoker && !hasTauriDesktopInvoker()) {
    return {
      ok: true,
      datasets: [],
      cds_credentials: {
        configured: false,
        source: "none",
        keyring_service: CDS_API_KEYRING_SERVICE,
      },
      arco_era5_metadata_url: "",
      default_attribution: "",
      arco_era5_live_status: null,
    };
  }
  const raw = await invokeWeather<WeatherCatalogStatusResponse>(
    "weather_catalog_status",
    request ? { request } : {},
  );
  const source = normalizeCdsCredentialSource(raw?.cds_credentials?.source);
  return {
    ok: Boolean(raw?.ok),
    datasets: Array.isArray(raw?.datasets) ? raw.datasets : [],
    cds_credentials: {
      configured: isCdsSourceConfigured(source),
      source,
      keyring_service:
        typeof raw?.cds_credentials?.keyring_service === "string" &&
        raw.cds_credentials.keyring_service.trim()
          ? raw.cds_credentials.keyring_service
          : CDS_API_KEYRING_SERVICE,
    },
    arco_era5_metadata_url:
      typeof raw?.arco_era5_metadata_url === "string" ? raw.arco_era5_metadata_url : "",
    default_attribution:
      typeof raw?.default_attribution === "string" ? raw.default_attribution : "",
    arco_era5_live_status: raw?.arco_era5_live_status ?? null,
  };
}

/** Plans acquisition-time atmospheric queries across Tier 1A/1B/2 providers. */
export async function weatherPlanAtmosphericQuery(
  request: WeatherPlanQueryRequest,
): Promise<WeatherPlanQueryResponse> {
  return invokeWeather<WeatherPlanQueryResponse>("weather_plan_atmospheric_query", { request });
}

/** Executes guarded metadata probe and optional physics computation for InSAR soundings. */
export async function weatherFetchInSarSounding(
  request: WeatherFetchSoundingRequest,
): Promise<WeatherFetchSoundingResponse> {
  return invokeWeather<WeatherFetchSoundingResponse>("weather_fetch_insar_sounding", { request });
}

/** Cross-checks workspace GACOS ZTD files against verified staged or supplied ERA5 ZTD values. */
export async function weatherCrosscheckGacosEra5(
  request: WeatherCrosscheckRequest,
): Promise<WeatherCrosscheckResponse> {
  return invokeWeather<WeatherCrosscheckResponse>("weather_crosscheck_gacos_era5", { request });
}

/** Stages a verified ERA5 payload and attribution sidecar inside `<workspace>/weather/ERA5/`. */
export async function weatherStageMintpyEra5(
  request: WeatherStageMintpyEra5Request,
): Promise<WeatherStageMintpyEra5Response> {
  return invokeWeather<WeatherStageMintpyEra5Response>("weather_stage_mintpy_era5", { request });
}

/**
 * Queries presence-only CDS API key source via `credential_status`.
 * Returns quiet `"none"` outside Tauri so browser/jsdom tests never emit unsolicited alerts.
 */
export async function credentialReadCdsStatus(): Promise<CdsCredentialSource> {
  if (!testOverrideInvoker && !hasTauriDesktopInvoker()) {
    return "none";
  }
  const raw = await invokeWeather<DesktopCredentialStatus>("credential_status");
  return normalizeCdsCredentialSource(raw?.cds);
}

/**
 * Validates raw CDS API key locally before IPC and stores it in the OS keyring.
 * Serialized through a module-level FIFO queue so unmount/remount cannot race.
 * Matches Rust `credential_save_cds_key(window, api_key: String)` -> `{ apiKey }`.
 */
export async function credentialSaveCdsKey(apiKey: string): Promise<DesktopCredentialMutation> {
  const check = validateCdsApiKey(apiKey);
  if (!check.ok) {
    throw new Error(check.code);
  }
  return enqueueCdsMutation(async () => {
    const raw = await invokeWeather<DesktopCredentialMutation>("credential_save_cds_key", {
      apiKey,
    });
    const cdsSource = normalizeCdsCredentialSource(raw?.status?.cds);
    const normalized: DesktopCredentialMutation = {
      ok: Boolean(raw?.ok),
      removed: Boolean(raw?.removed),
      status: buildSafeCredentialStatus(raw?.status, cdsSource),
    };
    if (cdsSource === "keychain") {
      dispatchCdsCredentialsChanged();
    }
    return normalized;
  });
}

/**
 * Clears the stored CDS API key from the OS keyring.
 * Serialized through the shared module-level FIFO queue.
 * Dispatches `eostage:credentials-changed` (`detail: { accountId: "cds" }`).
 */
export async function credentialClearCdsKey(): Promise<DesktopCredentialMutation> {
  return enqueueCdsMutation(async () => {
    const raw = await invokeWeather<DesktopCredentialMutation>("credential_clear_cds_key");
    const cdsSource = normalizeCdsCredentialSource(raw?.status?.cds);
    const normalized: DesktopCredentialMutation = {
      ok: Boolean(raw?.ok),
      removed: Boolean(raw?.removed),
      status: buildSafeCredentialStatus(raw?.status, cdsSource),
    };
    dispatchCdsCredentialsChanged();
    return normalized;
  });
}
