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

export const MAX_AOI_SPAN_DEG = 15.0;

/**
 * Validates a WGS84 bounding box `[west, south, east, north]`, matching Rust
 * `guardrails.rs` 1:1 (exact length 4, antimeridian `west > east`, rejects
 * non-finite, out-of-range, `south >= north`, zero-span, and spans > 15°).
 */
export function isValidWgs84Bbox(raw: readonly number[] | null | undefined): raw is [number, number, number, number] {
  if (!raw || raw.length !== 4) return false;
  const west = Number(raw[0]);
  const south = Number(raw[1]);
  const east = Number(raw[2]);
  const north = Number(raw[3]);
  if (![west, south, east, north].every(Number.isFinite)) return false;
  if (west < -180 || west > 180 || east < -180 || east > 180) return false;
  if (south < -90 || south > 90 || north < -90 || north > 90 || south >= north) return false;
  const latSpan = north - south;
  const lonSpan = east >= west ? east - west : (180 - west) + (east + 180);
  if (lonSpan <= 0 || latSpan > MAX_AOI_SPAN_DEG || lonSpan > MAX_AOI_SPAN_DEG) return false;
  return true;
}

/**
 * Strictly parses RFC3339 or compact `YYYYMMDDTHHMMSS[Z]` UTC timestamps with
 * full Gregorian calendar roundtrip validation (rejects e.g. `2025-02-31T12:00:00Z`)
 * and preserves non-zero fractional seconds instead of silently truncating `.900Z`.
 */
export function parseStrictUtcTimestamp(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;

  let year: number;
  let month: number;
  let day: number;
  let hour: number;
  let minute: number;
  let second: number;
  let fracMs = 0;
  let offsetMin = 0;

  const compactMatch = trimmed.match(/^(\d{4})(\d{2})(\d{2})T(\d{2})(\d{2})(\d{2})Z?$/i);
  const isoMatch = trimmed.match(
    /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,3}))?(Z|([+-])(\d{2}):(\d{2}))?$/i,
  );
  if (compactMatch) {
    year = Number(compactMatch[1]);
    month = Number(compactMatch[2]);
    day = Number(compactMatch[3]);
    hour = Number(compactMatch[4]);
    minute = Number(compactMatch[5]);
    second = Number(compactMatch[6]);
  } else if (isoMatch) {
    year = Number(isoMatch[1]);
    month = Number(isoMatch[2]);
    day = Number(isoMatch[3]);
    hour = Number(isoMatch[4]);
    minute = Number(isoMatch[5]);
    second = Number(isoMatch[6]);
    if (isoMatch[7]) {
      // Strictly reject >3 fractional digits via regex above; pad 1-2 digits to exact ms.
      fracMs = Number(isoMatch[7].padEnd(3, "0"));
    }
    const tz = isoMatch[8];
    if (tz && tz.toUpperCase() !== "Z") {
      const sign = isoMatch[9] === "-" ? -1 : 1;
      const offH = Number(isoMatch[10]);
      const offM = Number(isoMatch[11]);
      if (offH > 23 || offM > 59) return null;
      offsetMin = sign * (offH * 60 + offM);
    }
  } else {
    return null;
  }

  if (month < 1 || month > 12 || day < 1 || day > 31) return null;
  if (hour < 0 || hour > 23 || minute < 0 || minute > 59 || second < 0 || second > 59) return null;

  // Validate calendar date strictly BEFORE timezone offset shift.
  const localCheck = new Date(Date.UTC(year, month - 1, day, hour, minute, second, fracMs));
  if (
    localCheck.getUTCFullYear() !== year ||
    localCheck.getUTCMonth() !== month - 1 ||
    localCheck.getUTCDate() !== day ||
    localCheck.getUTCHours() !== hour ||
    localCheck.getUTCMinutes() !== minute ||
    localCheck.getUTCSeconds() !== second
  ) {
    return null;
  }

  const utcMs = localCheck.getTime() - offsetMin * 60_000;
  const utc = new Date(utcMs);
  if (!Number.isFinite(utc.getTime())) return null;
  const iso = utc.toISOString();
  return fracMs === 0 ? iso.replace(/\.000Z$/, "Z") : iso;
}

/** Returns true only when a timestamp string parses strictly as a full UTC timestamp. */
export function isEpochTimestampExact(raw: string): boolean {
  return parseStrictUtcTimestamp(raw) !== null;
}

/**
 * Extracts a strictly calendar-validated `YYYYMMDD` key from calendar dates
 * (`YYYYMMDD`, `YYYY-MM-DD`) AND full timestamps (`YYYYMMDDTHHMMSSZ`, RFC3339).
 */
export function extractCalendarYyyyMmDd(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const exactUtc = parseStrictUtcTimestamp(trimmed);
  if (exactUtc) {
    return exactUtc.slice(0, 10).replace(/-/g, "");
  }
  const dateMatch = trimmed.match(/^(\d{4})-?(\d{2})-?(\d{2})$/);
  if (!dateMatch) return null;
  const y = Number(dateMatch[1]);
  const m = Number(dateMatch[2]);
  const d = Number(dateMatch[3]);
  if (m < 1 || m > 12 || d < 1 || d > 31) return null;
  const dt = new Date(Date.UTC(y, m - 1, d));
  if (dt.getUTCFullYear() !== y || dt.getUTCMonth() !== m - 1 || dt.getUTCDate() !== d) {
    return null;
  }
  return `${dateMatch[1]}${dateMatch[2]}${dateMatch[3]}`;
}

/**
 * Pure-TS WGS84 UTM (`EPSG:32601..32660` / `EPSG:32701..32760`) inverse projection
 * using standard Snyder Transverse Mercator series expansion (sub-millimeter precision).
 */
function utmPointToWgs84(
  easting: number,
  northing: number,
  zone: number,
  southern: boolean,
): [number, number] | null {
  if (!Number.isFinite(easting) || !Number.isFinite(northing)) return null;
  // Reject non-physical UTM coordinates before series expansion (prevents runaway values).
  if (easting < 100_000 || easting > 900_000 || northing < 0 || northing > 10_000_000) {
    return null;
  }
  const a = 6378137.0;
  const f = 1 / 298.257223563;
  const k0 = 0.9996;
  const e2 = 2 * f - f * f;
  const ePrime2 = e2 / (1 - e2);
  const e1 = (1 - Math.sqrt(1 - e2)) / (1 + Math.sqrt(1 - e2));

  const x = easting - 500000.0;
  const y = southern ? northing - 10000000.0 : northing;
  const M = y / k0;
  const mu =
    M /
    (a *
      (1 - e2 / 4 - (3 * e2 * e2) / 64 - (5 * e2 * e2 * e2) / 256));

  const phi1 =
    mu +
    ((3 * e1) / 2 - (27 * e1 * e1 * e1) / 32) * Math.sin(2 * mu) +
    ((21 * e1 * e1) / 16 - (55 * e1 * e1 * e1 * e1) / 32) * Math.sin(4 * mu) +
    ((151 * e1 * e1 * e1) / 96) * Math.sin(6 * mu) +
    ((1097 * e1 * e1 * e1 * e1) / 512) * Math.sin(8 * mu);

  const sin1 = Math.sin(phi1);
  const cos1 = Math.cos(phi1);
  if (!Number.isFinite(sin1) || !Number.isFinite(cos1) || Math.abs(cos1) < 1e-12) {
    return null;
  }
  const tan1 = Math.tan(phi1);
  const N1 = a / Math.sqrt(1 - e2 * sin1 * sin1);
  const T1 = tan1 * tan1;
  const C1 = ePrime2 * cos1 * cos1;
  const R1 = (a * (1 - e2)) / Math.pow(1 - e2 * sin1 * sin1, 1.5);
  const D = x / (N1 * k0);
  if (!Number.isFinite(D)) return null;

  const latRad =
    phi1 -
    ((N1 * tan1) / R1) *
      ((D * D) / 2 -
        ((5 + 3 * T1 + 10 * C1 - 4 * C1 * C1 - 9 * ePrime2) * Math.pow(D, 4)) / 24 +
        ((61 + 90 * T1 + 298 * C1 + 45 * T1 * T1 - 252 * ePrime2 - 3 * C1 * C1) *
          Math.pow(D, 6)) /
          720);

  const lon0Deg = (zone - 1) * 6 - 180 + 3;
  const lonRad =
    (D -
      ((1 + 2 * T1 + C1) * Math.pow(D, 3)) / 6 +
      ((5 - 2 * C1 + 28 * T1 - 3 * C1 * C1 + 8 * ePrime2 + 24 * T1 * T1) *
        Math.pow(D, 5)) /
        120) /
    cos1;

  const lat = (latRad * 180) / Math.PI;
  const rawLon = lon0Deg + (lonRad * 180) / Math.PI;
  if (!Number.isFinite(lat) || !Number.isFinite(rawLon) || lat < -90 || lat > 90) {
    return null;
  }
  // O(1) modular wrap guarantees termination for any finite input.
  const lon = ((((rawLon + 180) % 360) + 360) % 360) - 180;
  return [lon, lat];
}

/** Converts projected WGS84 UTM `common_bounds` `[minX, minY, maxX, maxY]` + EPSG code into a WGS84 bbox. */
export function utmBoundsToWgs84Bbox(
  bounds: readonly number[] | null | undefined,
  epsg: number | null | undefined,
): [number, number, number, number] | null {
  if (!bounds || bounds.length < 4 || typeof epsg !== "number" || !Number.isInteger(epsg)) {
    return null;
  }
  let zone = 0;
  let southern = false;
  if (epsg >= 32601 && epsg <= 32660) {
    zone = epsg - 32600;
    southern = false;
  } else if (epsg >= 32701 && epsg <= 32760) {
    zone = epsg - 32700;
    southern = true;
  } else {
    return null;
  }

  const [minX, minY, maxX, maxY] = bounds.map(Number);
  if (!(minX < maxX && minY < maxY)) return null;
  const corners = [
    utmPointToWgs84(minX, minY, zone, southern),
    utmPointToWgs84(maxX, minY, zone, southern),
    utmPointToWgs84(minX, maxY, zone, southern),
    utmPointToWgs84(maxX, maxY, zone, southern),
  ];
  if (corners.some((c) => c === null)) return null;
  const validCorners = corners as Array<[number, number]>;
  const lats = validCorners.map((c) => c[1]);
  const lons = validCorners.map((c) => c[0]);
  const south = Math.min(...lats);
  const north = Math.max(...lats);
  const rawMinLon = Math.min(...lons);
  const rawMaxLon = Math.max(...lons);
  let west = rawMinLon;
  let east = rawMaxLon;
  // Detect antimeridian-crossing projected box (e.g. Zone 1 / Zone 60)
  if (rawMaxLon - rawMinLon > 180) {
    const wrapped = lons.map((l) => (l < 0 ? l + 360 : l));
    const wMin = Math.min(...wrapped);
    const wMax = Math.max(...wrapped);
    west = wMin > 180 ? wMin - 360 : wMin;
    east = wMax > 180 ? wMax - 360 : wMax;
  }
  const bbox: [number, number, number, number] = [west, south, east, north];
  return isValidWgs84Bbox(bbox) ? bbox : null;
}

/**
 * Extracts ALL sensing-start UTC timestamps from S1 / HyP3 / NISAR granule
 * basenames (e.g., `NISAR_..._20261206T225743_20261206T225818_20261218T225743_20261218T225818_...h5`
 * -> yields BOTH `20261206` and `20261218` sensing-start UTC timestamps).
 * Strips directory prefixes first, prefers `date1`/`date2` when provided, and
 * keeps only the earliest sensing-start timestamp per distinct acquisition date
 * inside a multi-epoch pair filename while refusing cross-item same-day conflicts.
 */
export function extractGranuleUtcTimestamps(
  items:
    | readonly {
        display_name?: string | null;
        product_file_path?: string | null;
        original_zip_path?: string | null;
        date1?: string | null;
        date2?: string | null;
      }[]
    | null
    | undefined,
): Record<string, string> {
  const byDate = new Map<string, Set<string>>();
  if (!items) return {};
  const tokenRe = /(?:^|[^0-9A-Za-z])(\d{8}T\d{6}Z?)(?=$|[^0-9A-Za-z])/gi;
  for (const item of items) {
    const allowedDates = new Set<string>();
    const d1 = item.date1 ? extractCalendarYyyyMmDd(item.date1) : null;
    const d2 = item.date2 ? extractCalendarYyyyMmDd(item.date2) : null;
    if (d1) allowedDates.add(d1);
    if (d2) allowedDates.add(d2);

    const candidates = [item.display_name, item.product_file_path, item.original_zip_path];
    // Per alias string, keep earliest timestamp (sensing start) for each calendar date
    // so intra-basename (start, stop) pairs like 20261206T225743_20261206T225818 select 22:57:43Z.
    // Across DIFFERENT alias strings for the same product, keep a Set so conflicting
    // timestamps on the same calendar day are rejected as ambiguous instead of picking earliest.
    const itemDateSets = new Map<string, Set<string>>();
    for (const raw of candidates) {
      if (!raw) continue;
      const basename = raw.split(/[\\/]/).pop() ?? raw;
      const aliasByDate = new Map<string, string>();
      let match: RegExpExecArray | null;
      tokenRe.lastIndex = 0;
      while ((match = tokenRe.exec(basename)) !== null) {
        const iso = parseStrictUtcTimestamp(match[1]);
        if (!iso) continue;
        const dateKey = iso.slice(0, 10).replace(/-/g, "");
        if (allowedDates.size > 0 && !allowedDates.has(dateKey)) continue;
        const prev = aliasByDate.get(dateKey);
        if (!prev || iso < prev) {
          aliasByDate.set(dateKey, iso);
        }
      }
      for (const [dateKey, iso] of aliasByDate.entries()) {
        const set = itemDateSets.get(dateKey) ?? new Set<string>();
        set.add(iso);
        itemDateSets.set(dateKey, set);
      }
    }
    for (const [dateKey, aliasSet] of itemDateSets.entries()) {
      const set = byDate.get(dateKey) ?? new Set<string>();
      for (const iso of aliasSet) {
        set.add(iso);
      }
      byDate.set(dateKey, set);
    }
  }
  const out: Record<string, string> = {};
  for (const [dateKey, tsSet] of byDate.entries()) {
    if (tsSet.size === 1) {
      out[dateKey] = Array.from(tsSet)[0];
    }
  }
  return out;
}

export interface ParsedStagedEra5File {
  relPath: string;
  epochUtc: string;
  dateKey: string;
  providerId: string;
  ztdMm: number;
  zwdMm: number | null;
  zhdMm: number | null;
  losDelayEstMm: number | null;
  sha256?: string | null;
}

function asFiniteNumber(val: unknown): number | null {
  return typeof val === "number" && Number.isFinite(val) ? val : null;
}

/**
 * Parses a staged `weather/ERA5/ERA5_YYYYMMDD_HH.json` file matching Rust
 * `read_staged_era5_entry` (`weather_commands.rs`) 1:1.
 */
export function parseStagedEra5Json(
  rawText: string,
  relPath: string,
): ParsedStagedEra5File | null {
  const normalizedRel = relPath.trim().replace(/\\/g, "/").replace(/^\/+/, "");
  if (!normalizedRel || normalizedRel.includes("..")) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawText);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
  const rec = parsed as Record<string, unknown>;
  const tropo =
    rec.tropo && typeof rec.tropo === "object" && !Array.isArray(rec.tropo)
      ? (rec.tropo as Record<string, unknown>)
      : null;

  let epochUtc: string | null = null;
  if (typeof rec.epoch_utc === "string") {
    epochUtc = parseStrictUtcTimestamp(rec.epoch_utc);
  } else if (typeof rec.epoch_token_utc === "string") {
    const tokMatch = rec.epoch_token_utc.trim().match(/^(\d{8})_(\d{2})$/);
    if (tokMatch) {
      epochUtc = parseStrictUtcTimestamp(`${tokMatch[1]}T${tokMatch[2]}0000Z`);
    }
  }
  if (!epochUtc) return null;

  const ztdMm = asFiniteNumber(rec.ztd_mm) ?? asFiniteNumber(tropo?.ztd_mm);
  if (ztdMm === null || ztdMm <= 0 || ztdMm > 5000) return null;

  const zwdMm = asFiniteNumber(rec.zwd_mm) ?? asFiniteNumber(tropo?.zwd_mm);
  const zhdMm = asFiniteNumber(rec.zhd_mm) ?? asFiniteNumber(tropo?.zhd_mm);
  const losDelayEstMm =
    asFiniteNumber(rec.los_delay_est_mm) ?? asFiniteNumber(tropo?.los_delay_est_mm);
  const rawProvider =
    (typeof rec.provider_id === "string" && rec.provider_id.trim()) ||
    (typeof rec.source === "string" && rec.source.trim()) ||
    (typeof rec.provider === "string" && rec.provider.trim()) ||
    "arco_era5";

  return {
    relPath: normalizedRel,
    epochUtc,
    dateKey: epochUtc.slice(0, 10).replace(/-/g, ""),
    providerId: rawProvider,
    ztdMm,
    zwdMm,
    zhdMm,
    losDelayEstMm,
  };
}

/**
 * Resolves `mintpy.troposphericDelay.gacosDir` from `smallbaselineApp.cfg`
 * strictly confined within the workspace root, matching Rust/MintPy rules verbatim:
 * - Absent config (`null` / `undefined`) -> `"GACOS"`
 * - Present config (even empty `""`) omitting `gacosDir` or setting `auto` -> `"<mintpyRelDir>/GACOS"`
 * - Case-sensitive exact key match `mintpy.troposphericDelay.gacosDir`
 * - Quotes stay literal (NOT stripped), matching `insar_mintpy.rs` / `insar_mintpy_worker.py`
 * - Rejects `~`/`~/...`, backslashes, absolute paths, and parent-escaping `..` paths
 */
export function resolveGacosRelDirFromCfg(
  cfgText: string | null | undefined,
  mintpyRelDir = "mintpy",
): { ok: true; relDir: string } | { ok: false; reason: "outside_workspace" } {
  if (cfgText === null || cfgText === undefined) {
    return { ok: true, relDir: "GACOS" };
  }
  if (mintpyRelDir.includes("\\")) {
    return { ok: false, reason: "outside_workspace" };
  }
  const baseSegs = mintpyRelDir
    .trim()
    .split("/")
    .filter((s) => s && s !== ".");
  if (baseSegs.some((s) => s === "..")) {
    return { ok: false, reason: "outside_workspace" };
  }
  let rawDir: string | null = null;
  for (const rawLine of cfgText.split(/\r?\n/)) {
    const line = rawLine.split("#", 1)[0].trim();
    if (!line) continue;
    const eqIdx = line.indexOf("=");
    if (eqIdx === -1) continue;
    const key = line.slice(0, eqIdx).trim();
    if (key === "mintpy.troposphericDelay.gacosDir") {
      const cleaned = line.slice(eqIdx + 1).trim();
      rawDir = cleaned && cleaned.toLowerCase() !== "auto" ? cleaned : null;
      break;
    }
  }
  if (!rawDir) {
    return {
      ok: true,
      relDir: baseSegs.length > 0 ? `${baseSegs.join("/")}/GACOS` : "GACOS",
    };
  }
  if (rawDir.includes("\\")) {
    return { ok: false, reason: "outside_workspace" };
  }
  // Reject home-directory prefix (~ / ~/...) and absolute paths (POSIX or Windows drive / UNC)
  if (rawDir === "~" || rawDir.startsWith("~/")) {
    return { ok: false, reason: "outside_workspace" };
  }
  if (/^(?:\/|[a-zA-Z]:)/.test(rawDir)) {
    return { ok: false, reason: "outside_workspace" };
  }
  const relSegs = rawDir.split("/");
  const stack = [...baseSegs];
  for (const seg of relSegs) {
    if (!seg || seg === ".") continue;
    if (seg === "..") {
      if (stack.length === 0) {
        return { ok: false, reason: "outside_workspace" };
      }
      stack.pop();
    } else {
      stack.push(seg);
    }
  }
  if (stack.length === 0) {
    return { ok: false, reason: "outside_workspace" };
  }
  return { ok: true, relDir: stack.join("/") };
}

/**
 * Pure builder producing a valid `WeatherCrosscheckRequest` by pairing exact
 * SAR acquisition UTC timestamps with exact hourly or 1-hour bracketed
 * `[floor_hour, floor_hour + 1h]` staged ERA5 entries. Never substitutes an
 * ERA5 hour for a date-only SAR acquisition, rejects unsafe `gacosRelDir`
 * paths containing backslashes / leading `/` / `..`, deduplicates `totalCount`,
 * and excludes calendar days where multiple distinct exact UTC epochs OR mixed
 * date-only + exact-UTC entries collide on the same daily `YYYYMMDD.ztd` file.
 */
export function buildGacosCrosscheckPayload(params: {
  workspaceDir: string;
  gacosRelDir: string;
  rawDates: readonly string[];
  stagedFiles: readonly ParsedStagedEra5File[];
  sampleLat: number | null;
  sampleLon: number | null;
}):
  | {
      ok: true;
      request: WeatherCrosscheckRequest;
      matchedCount: number;
      totalCount: number;
      ambiguousDayCount: number;
    }
  | {
      ok: false;
      reason:
        | "no_workspace"
        | "no_sampling_point"
        | "invalid_gacos_dir"
        | "date_only_epochs"
        | "ambiguous_days"
        | "no_matches";
      ambiguousDayCount?: number;
    } {
  const ws = params.workspaceDir.trim();
  if (!ws) return { ok: false, reason: "no_workspace" };
  const rawGacosDir = params.gacosRelDir;
  if (
    rawGacosDir.length === 0 ||
    rawGacosDir.trim().length === 0 ||
    /[\0\r\n]/.test(rawGacosDir) ||
    rawGacosDir.includes("\\") ||
    rawGacosDir.startsWith("/") ||
    /^[a-zA-Z]:/.test(rawGacosDir) ||
    rawGacosDir.split("/").some((s) => s === "..")
  ) {
    return { ok: false, reason: "invalid_gacos_dir" };
  }
  const cleanDir = rawGacosDir.replace(/\/+$/g, "");
  if (
    params.sampleLat === null ||
    params.sampleLon === null ||
    !Number.isFinite(params.sampleLat) ||
    !Number.isFinite(params.sampleLon) ||
    params.sampleLat < -90 ||
    params.sampleLat > 90 ||
    params.sampleLon < -180 ||
    params.sampleLon > 180
  ) {
    return { ok: false, reason: "no_sampling_point" };
  }

  const byEpochMs = new Map<number, ParsedStagedEra5File>();
  for (const f of params.stagedFiles) {
    const ms = Date.parse(f.epochUtc);
    if (Number.isFinite(ms)) {
      byEpochMs.set(ms, f);
    }
  }

  // Deduplicate normalized non-empty epochs for honest total_stack_epochs denominator,
  // and detect same-day multi-epoch OR mixed date-only + exact-UTC collisions on
  // daily GACOS `YYYYMMDD.ztd` files.
  const totalUniqueEpochs = new Set<string>();
  const dateOnlyDays = new Set<string>();
  const exactEpochsByDay = new Map<string, Set<string>>();
  const uniqueExactEntries: Array<{ exactUtc: string; dateKey: string }> = [];
  const seenExact = new Set<string>();

  for (const raw of params.rawDates) {
    const exactUtc = parseStrictUtcTimestamp(raw);
    const dateKey = extractCalendarYyyyMmDd(raw);
    if (!dateKey) continue;
    totalUniqueEpochs.add(exactUtc ?? dateKey);
    if (!exactUtc) {
      dateOnlyDays.add(dateKey);
      continue;
    }
    const daySet = exactEpochsByDay.get(dateKey) ?? new Set<string>();
    daySet.add(exactUtc);
    exactEpochsByDay.set(dateKey, daySet);
    if (!seenExact.has(exactUtc)) {
      seenExact.add(exactUtc);
      uniqueExactEntries.push({ exactUtc, dateKey });
    }
  }

  const ambiguousDays = new Set<string>();
  for (const [dayKey, daySet] of exactEpochsByDay.entries()) {
    if (daySet.size > 1 || dateOnlyDays.has(dayKey)) {
      ambiguousDays.add(dayKey);
    }
  }
  const ambiguousDayCount = ambiguousDays.size;
  const totalCount = totalUniqueEpochs.size;

  const gacosSamples: WeatherGacosSampleSpec[] = [];
  const era5PathSet = new Set<string>();

  for (const { exactUtc, dateKey } of uniqueExactEntries) {
    if (ambiguousDays.has(dateKey)) continue;
    const targetMs = Date.parse(exactUtc);
    if (!Number.isFinite(targetMs)) continue;

    const exactHit = byEpochMs.get(targetMs);
    if (exactHit) {
      gacosSamples.push({
        epoch_utc: exactUtc,
        gacos_ztd_rel_path: `${cleanDir}/${dateKey}.ztd`,
        gacos_rsc_rel_path: `${cleanDir}/${dateKey}.ztd.rsc`,
        latitude: params.sampleLat,
        longitude: params.sampleLon,
      });
      era5PathSet.add(exactHit.relPath);
      continue;
    }

    // Check 1-hour bracket `[floorHour, floorHour + 1h]` for sub-hour SAR overpass interpolation.
    const floorMs = Math.floor(targetMs / 3_600_000) * 3_600_000;
    const ceilMs = floorMs + 3_600_000;
    const low = byEpochMs.get(floorMs);
    const high = byEpochMs.get(ceilMs);
    if (low && high) {
      gacosSamples.push({
        epoch_utc: exactUtc,
        gacos_ztd_rel_path: `${cleanDir}/${dateKey}.ztd`,
        gacos_rsc_rel_path: `${cleanDir}/${dateKey}.ztd.rsc`,
        latitude: params.sampleLat,
        longitude: params.sampleLon,
      });
      era5PathSet.add(low.relPath);
      era5PathSet.add(high.relPath);
    }
  }

  if (uniqueExactEntries.length === 0 && totalCount > 0) {
    return { ok: false, reason: "date_only_epochs" };
  }
  if (gacosSamples.length === 0) {
    if (ambiguousDayCount > 0 && ambiguousDayCount === exactEpochsByDay.size) {
      return { ok: false, reason: "ambiguous_days", ambiguousDayCount };
    }
    return { ok: false, reason: "no_matches", ambiguousDayCount };
  }

  return {
    ok: true,
    matchedCount: gacosSamples.length,
    totalCount,
    ambiguousDayCount,
    request: {
      workspace_dir: ws,
      gacos_samples: gacosSamples,
      era5_staged_rel_paths: Array.from(era5PathSet),
      total_stack_epochs: totalCount,
    },
  };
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
  total_stack_epochs?: number | null;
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
  provider?: string | null;
  matched_epochs?: number | null;
  total_requested_epochs?: number | null;
  sampling_lat?: number | null;
  sampling_lon?: number | null;
}

export interface WeatherListStagedEra5Request {
  workspace_id?: string | null;
  workspace_dir?: string | null;
}

export interface StagedEra5Summary {
  rel_path: string;
  epoch_utc: string;
  provider: string;
  ztd_mm: number;
  zwd_mm?: number | null;
  los_delay_est_mm?: number | null;
  lat?: number | null;
  lon?: number | null;
  bbox?: [number, number, number, number] | null;
  sha256: string;
}

export interface WeatherListStagedEra5Response {
  ok: boolean;
  workspace_id: string;
  entries: StagedEra5Summary[];
  gacos_rel_dir?: string | null;
  gacos_dir_outside_workspace: boolean;
  warnings: string[];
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
  const next = prev.then(fn);
  // Always-fulfilled cleanup chain avoids Node unhandledRejection on rejected Save/Clear.
  const settled = next.then(
    () => undefined,
    () => undefined,
  );
  cdsMutationQueues.set(CDS_API_KEYRING_SERVICE, settled);
  settled.then(() => {
    if (cdsMutationQueues.get(CDS_API_KEYRING_SERVICE) === settled) {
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

/** Lists verified staged ERA5 files and resolves MintPy GACOS relative directory safely. */
export async function weatherListStagedEra5(
  request: WeatherListStagedEra5Request,
): Promise<WeatherListStagedEra5Response> {
  if (!testOverrideInvoker && !hasTauriDesktopInvoker()) {
    return {
      ok: true,
      workspace_id: request.workspace_id ?? "",
      entries: [],
      gacos_rel_dir: "GACOS",
      gacos_dir_outside_workspace: false,
      warnings: [],
    };
  }
  const raw = await invokeWeather<WeatherListStagedEra5Response>("weather_list_staged_era5", {
    request,
  });
  return {
    ok: Boolean(raw?.ok),
    workspace_id: typeof raw?.workspace_id === "string" ? raw.workspace_id : "",
    entries: Array.isArray(raw?.entries) ? raw.entries : [],
    gacos_rel_dir: typeof raw?.gacos_rel_dir === "string" ? raw.gacos_rel_dir : null,
    gacos_dir_outside_workspace: Boolean(raw?.gacos_dir_outside_workspace),
    warnings: Array.isArray(raw?.warnings) ? raw.warnings : [],
  };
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
