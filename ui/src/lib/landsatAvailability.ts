import {
  LANDSAT_C2_L2_COLLECTION_ID,
  LANDSAT_C2_L2_PROVIDER_ID,
  MPC_LANDSAT_COLLECTION_ID,
  MPC_LANDSAT_PROVIDER_ID,
} from "./landsatCatalog.ts";

export const LANDSAT_AVAILABILITY_SATELLITES = [
  "landsat_4",
  "landsat_5",
  "landsat_7",
  "landsat_8",
  "landsat_9",
] as const;

export type LandsatAvailabilitySatellite = (typeof LANDSAT_AVAILABILITY_SATELLITES)[number];

export type LandsatAvailabilityMode = "archive_scenes" | "clear_observations";
export type LandsatAvailabilityGroupBy = "year" | "wrs2";
export type LandsatAvailabilityOutput = "json" | "csv" | "geotiff";
export type LandsatAvailabilityProviderId =
  | typeof MPC_LANDSAT_PROVIDER_ID
  | typeof LANDSAT_C2_L2_PROVIDER_ID;
export type LandsatAvailabilitySourcePreference = "auto" | LandsatAvailabilityProviderId;

export type LandsatAvailabilityErrorCode =
  | "MISSING_WORKING_AOI"
  | "INVALID_DATE_RANGE"
  | "DATE_RANGE_TOO_LARGE"
  | "INVALID_CLOUD_COVER"
  | "INVALID_SATELLITE"
  | "USGS_CREDENTIALS_REQUIRED"
  | "GEE_ACCOUNT_REQUIRED_NO_APPROXIMATION"
  | "UNSUPPORTED_MODE_IN_P0"
  | "RATE_LIMITED_429"
  | "REQUEST_CANCELLED"
  | "PROVIDER_UNAVAILABLE";

export const LANDSAT_ARCHIVE_SCENE_COUNT_METRIC = "archive_scene_count" as const;
export const LANDSAT_ARCHIVE_SCENE_COUNT_DEFINITION =
  "Raw Landsat Collection 2 Level-2 archive scenes intersecting the AOI and matching date, satellite, and optional scene-level cloud cover filters; NOT pixel-level QA-masked clear observation counts.";

export const MAX_LANDSAT_AVAILABILITY_YEAR_SPAN = 50;

/**
 * Active Landsat Collection 2 Level-2 mission windows (inclusive UTC years).
 * Used to prune impossible (year, satellite) query cells and avoid unnecessary
 * provider requests / 429 throttling on multi-decade queries.
 */
export const LANDSAT_MISSION_WINDOWS: Readonly<
  Record<LandsatAvailabilitySatellite, { startYear: number; endYear: number | null; m2mDataset: string }>
> = {
  landsat_4: { startYear: 1982, endYear: 1993, m2mDataset: "landsat_tm_c2_l2" },
  landsat_5: { startYear: 1984, endYear: 2012, m2mDataset: "landsat_tm_c2_l2" },
  landsat_7: { startYear: 1999, endYear: 2024, m2mDataset: "landsat_etm_c2_l2" },
  landsat_8: { startYear: 2013, endYear: null, m2mDataset: LANDSAT_C2_L2_COLLECTION_ID },
  landsat_9: { startYear: 2021, endYear: null, m2mDataset: LANDSAT_C2_L2_COLLECTION_ID },
};

export type LandsatAvailabilityRequest = {
  aoiGeojson: Record<string, unknown> | null;
  mode?: LandsatAvailabilityMode;
  groupBy?: LandsatAvailabilityGroupBy;
  output?: LandsatAvailabilityOutput;
  source?: LandsatAvailabilitySourcePreference;
  startDate: string;
  endDate: string;
  satellites: readonly string[];
  maxCloudCover?: number | null;
  hasGeeAccount?: boolean;
  hasUsgsCredentials?: boolean;
  maxYearSpan?: number;
};

export type LandsatAvailabilityError = {
  ok: false;
  code: LandsatAvailabilityErrorCode;
  message: string;
  retryable: boolean;
  requiredAccount: "usgs_m2m" | "gee" | null;
};

export type ValidatedLandsatAvailabilityPlanInput = {
  ok: true;
  mode: "archive_scenes";
  groupBy: "year";
  output: "json" | "csv";
  providerId: LandsatAvailabilityProviderId;
  collectionIds: string[];
  startDate: string;
  endDate: string;
  startYear: number;
  endYear: number;
  satellites: LandsatAvailabilitySatellite[];
  maxCloudCover: number | null;
};

export type AnnualAvailabilityQueryCell = {
  year: number;
  satellite: LandsatAvailabilitySatellite;
  startUtc: string;
  endUtc: string;
  providerId: LandsatAvailabilityProviderId;
  collectionId: string;
  pruned: boolean;
};

export type AnnualAvailabilityCellCount = {
  year: number;
  satellite: LandsatAvailabilitySatellite;
  count: number;
  pruned?: boolean;
};

export type LandsatYearlyRow = {
  year: number;
  bySatellite: Record<LandsatAvailabilitySatellite, number>;
  totalScenes: number;
};

export type LandsatArchiveAvailabilitySummary = {
  totalScenes: number;
  activeYears: number;
  peakYear: number | null;
  peakYearScenes: number;
  zeroSceneYears: number[];
  queriedCellCount: number;
  prunedCellCount: number;
};

export type LandsatArchiveAvailabilityResult = {
  ok: true;
  mode: "archive_scenes";
  groupBy: "year";
  metric: typeof LANDSAT_ARCHIVE_SCENE_COUNT_METRIC;
  metricDefinition: string;
  isDerivedStatistics: true;
  isClearObservationCount: false;
  providerId: LandsatAvailabilityProviderId;
  collectionIds: string[];
  dateRange: {
    startDate: string;
    endDate: string;
    inclusiveEndDate: true;
  };
  cloudCoverLte: number | null;
  satellites: LandsatAvailabilitySatellite[];
  yearlySeries: LandsatYearlyRow[];
  summary: LandsatArchiveAvailabilitySummary;
};

export type StackedBarLineChartPoint = {
  year: number;
  stacks: Array<{ satellite: LandsatAvailabilitySatellite; count: number }>;
  total: number;
};

const ISO_DATE_RE = /^(\d{4})-(\d{2})-(\d{2})$/;
const VALID_SATELLITE_SET = new Set<string>(LANDSAT_AVAILABILITY_SATELLITES);

function fail(
  code: LandsatAvailabilityErrorCode,
  message: string,
  options?: { retryable?: boolean; requiredAccount?: "usgs_m2m" | "gee" | null },
): LandsatAvailabilityError {
  return {
    ok: false,
    code,
    message,
    retryable: options?.retryable ?? false,
    requiredAccount: options?.requiredAccount ?? null,
  };
}

function parseStrictIsoDate(value: string): { year: number; month: number; day: number; iso: string } | null {
  const trimmed = value.trim();
  const match = ISO_DATE_RE.exec(trimmed);
  if (!match) return null;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  if (!Number.isSafeInteger(year) || month < 1 || month > 12 || day < 1 || day > 31) {
    return null;
  }
  const date = new Date(Date.UTC(year, month - 1, day));
  if (
    date.getUTCFullYear() !== year
    || date.getUTCMonth() + 1 !== month
    || date.getUTCDate() !== day
  ) {
    return null;
  }
  return { year, month, day, iso: trimmed };
}

function isValidAoiObject(aoi: Record<string, unknown> | null): boolean {
  if (!aoi || typeof aoi !== "object" || Array.isArray(aoi)) return false;
  const type = aoi.type;
  return typeof type === "string" && type.trim().length > 0;
}

export function isSatelliteActiveInYear(
  satellite: LandsatAvailabilitySatellite,
  year: number,
): boolean {
  const window = LANDSAT_MISSION_WINDOWS[satellite];
  if (year < window.startYear) return false;
  if (window.endYear !== null && year > window.endYear) return false;
  return true;
}

export function resolveAvailabilityCollections(
  providerId: LandsatAvailabilityProviderId,
  satellites: readonly LandsatAvailabilitySatellite[],
): string[] {
  if (providerId === MPC_LANDSAT_PROVIDER_ID) {
    return [MPC_LANDSAT_COLLECTION_ID];
  }
  const datasets = new Set<string>();
  for (const sat of satellites) {
    datasets.add(LANDSAT_MISSION_WINDOWS[sat].m2mDataset);
  }
  return Array.from(datasets);
}

/**
 * Validates a Landsat availability request before any network call is issued.
 * Enforces Owner P0 decisions:
 * - Zero-account Microsoft Planetary Computer default, with optional USGS M2M;
 * - Strict rejection of clear_observations without GEE (no cloud-cover approximation).
 */
export function validateLandsatAvailabilityRequest(
  request: LandsatAvailabilityRequest,
): ValidatedLandsatAvailabilityPlanInput | LandsatAvailabilityError {
  const mode = request.mode ?? "archive_scenes";
  const groupBy = request.groupBy ?? "year";
  const output = request.output ?? "json";

  if (mode === "clear_observations") {
    if (!request.hasGeeAccount) {
      return fail(
        "GEE_ACCOUNT_REQUIRED_NO_APPROXIMATION",
        "Pixel-level clear_observation_count requires a configured Google Earth Engine account. EOStage will not approximate it from scene-level cloud cover.",
        { requiredAccount: "gee" },
      );
    }
    return fail(
      "UNSUPPORTED_MODE_IN_P0",
      "Pixel-level clear_observation_count (P1) is not enabled in this P0 slice; use mode='archive_scenes'.",
    );
  }

  if (groupBy !== "year") {
    return fail(
      "UNSUPPORTED_MODE_IN_P0",
      "WRS-2 Path/Row grouping (T2) is not enabled in this P0 slice; use group_by='year'.",
    );
  }

  if (output === "geotiff") {
    return fail(
      "UNSUPPORTED_MODE_IN_P0",
      "GeoTIFF export applies only to pixel-level clear_observations (P1); P0 archive_scenes supports 'json' and 'csv'.",
    );
  }

  if (!isValidAoiObject(request.aoiGeojson)) {
    return fail(
      "MISSING_WORKING_AOI",
      "A valid working Area of Interest (AOI) GeoJSON is required before querying Landsat availability.",
    );
  }

  const start = parseStrictIsoDate(request.startDate);
  const end = parseStrictIsoDate(request.endDate);
  if (!start || !end || start.iso > end.iso) {
    return fail(
      "INVALID_DATE_RANGE",
      "start_date and end_date must be valid YYYY-MM-DD dates with start_date <= end_date.",
    );
  }

  const maxYearSpan = request.maxYearSpan ?? MAX_LANDSAT_AVAILABILITY_YEAR_SPAN;
  const yearSpan = end.year - start.year + 1;
  if (yearSpan > maxYearSpan) {
    return fail(
      "DATE_RANGE_TOO_LARGE",
      `Requested span (${yearSpan} years) exceeds the maximum allowed ${maxYearSpan} years per availability query.`,
    );
  }

  const cloudCover = request.maxCloudCover ?? null;
  if (cloudCover !== null && (!Number.isFinite(cloudCover) || cloudCover < 0 || cloudCover > 100)) {
    return fail(
      "INVALID_CLOUD_COVER",
      "max_cloud_cover must be a finite number between 0 and 100, or null.",
    );
  }

  if (!Array.isArray(request.satellites) || request.satellites.length === 0) {
    return fail(
      "INVALID_SATELLITE",
      "At least one Landsat satellite (landsat_4..landsat_9) must be selected.",
    );
  }

  const uniqueSatellites: LandsatAvailabilitySatellite[] = [];
  const seen = new Set<string>();
  for (const raw of request.satellites) {
    if (!VALID_SATELLITE_SET.has(raw)) {
      return fail(
        "INVALID_SATELLITE",
        `Unsupported Landsat satellite identifier: ${String(raw)}.`,
      );
    }
    if (!seen.has(raw)) {
      seen.add(raw);
      uniqueSatellites.push(raw as LandsatAvailabilitySatellite);
    }
  }
  uniqueSatellites.sort(
    (a, b) => LANDSAT_AVAILABILITY_SATELLITES.indexOf(a) - LANDSAT_AVAILABILITY_SATELLITES.indexOf(b),
  );

  const sourcePref = request.source ?? "auto";
  let providerId: LandsatAvailabilityProviderId;
  if (sourcePref === LANDSAT_C2_L2_PROVIDER_ID) {
    if (request.hasUsgsCredentials === false) {
      return fail(
        "USGS_CREDENTIALS_REQUIRED",
        "USGS M2M credentials are required when source='usgs.eros.m2m'. Switch to 'auto' or 'microsoft.planetary-computer' for zero-account counts.",
        { requiredAccount: "usgs_m2m" },
      );
    }
    providerId = LANDSAT_C2_L2_PROVIDER_ID;
  } else {
    providerId = MPC_LANDSAT_PROVIDER_ID;
  }

  return {
    ok: true,
    mode: "archive_scenes",
    groupBy: "year",
    output,
    providerId,
    collectionIds: resolveAvailabilityCollections(providerId, uniqueSatellites),
    startDate: start.iso,
    endDate: end.iso,
    startYear: start.year,
    endYear: end.year,
    satellites: uniqueSatellites,
    maxCloudCover: cloudCover,
  };
}

/**
 * Builds the deterministic (year x satellite) query grid with inclusive end-date
 * UTC bounds and mission-active year pruning.
 */
export function planAnnualAvailabilityCells(
  plan: ValidatedLandsatAvailabilityPlanInput,
): AnnualAvailabilityQueryCell[] {
  const cells: AnnualAvailabilityQueryCell[] = [];
  for (let year = plan.startYear; year <= plan.endYear; year += 1) {
    const startDay = year === plan.startYear ? plan.startDate : `${year}-01-01`;
    const endDay = year === plan.endYear ? plan.endDate : `${year}-12-31`;
    const startUtc = `${startDay}T00:00:00Z`;
    const endUtc = `${endDay}T23:59:59Z`;

    for (const satellite of plan.satellites) {
      const pruned = !isSatelliteActiveInYear(satellite, year);
      const collectionId = plan.providerId === MPC_LANDSAT_PROVIDER_ID
        ? MPC_LANDSAT_COLLECTION_ID
        : LANDSAT_MISSION_WINDOWS[satellite].m2mDataset;
      cells.push({
        year,
        satellite,
        startUtc,
        endUtc,
        providerId: plan.providerId,
        collectionId,
        pruned,
      });
    }
  }
  return cells;
}

/**
 * Aggregates per-(year, satellite) count results (from MPC numberMatched or
 * USGS M2M totalHits) into the formal archive_scene_count response structure.
 */
export function aggregateAnnualArchiveCounts(
  plan: ValidatedLandsatAvailabilityPlanInput,
  counts: readonly AnnualAvailabilityCellCount[],
): LandsatArchiveAvailabilityResult {
  const rowByYear = new Map<number, LandsatYearlyRow>();
  for (let year = plan.startYear; year <= plan.endYear; year += 1) {
    rowByYear.set(year, {
      year,
      bySatellite: {
        landsat_4: 0,
        landsat_5: 0,
        landsat_7: 0,
        landsat_8: 0,
        landsat_9: 0,
      },
      totalScenes: 0,
    });
  }

  let queriedCellCount = 0;
  let prunedCellCount = 0;

  for (const cell of counts) {
    const row = rowByYear.get(cell.year);
    if (!row) continue;
    const safeCount = Number.isSafeInteger(cell.count) && cell.count > 0 ? cell.count : 0;
    row.bySatellite[cell.satellite] = safeCount;
    if (cell.pruned) {
      prunedCellCount += 1;
    } else {
      queriedCellCount += 1;
    }
  }

  const yearlySeries: LandsatYearlyRow[] = [];
  let totalScenes = 0;
  let activeYears = 0;
  let peakYear: number | null = null;
  let peakYearScenes = 0;
  const zeroSceneYears: number[] = [];

  for (let year = plan.startYear; year <= plan.endYear; year += 1) {
    const row = rowByYear.get(year)!;
    const yearTotal = LANDSAT_AVAILABILITY_SATELLITES.reduce(
      (sum, sat) => sum + row.bySatellite[sat],
      0,
    );
    row.totalScenes = yearTotal;
    yearlySeries.push(row);

    totalScenes += yearTotal;
    if (yearTotal > 0) {
      activeYears += 1;
      if (yearTotal > peakYearScenes) {
        peakYearScenes = yearTotal;
        peakYear = year;
      }
    } else {
      zeroSceneYears.push(year);
    }
  }

  return {
    ok: true,
    mode: "archive_scenes",
    groupBy: "year",
    metric: LANDSAT_ARCHIVE_SCENE_COUNT_METRIC,
    metricDefinition: LANDSAT_ARCHIVE_SCENE_COUNT_DEFINITION,
    isDerivedStatistics: true,
    isClearObservationCount: false,
    providerId: plan.providerId,
    collectionIds: [...plan.collectionIds],
    dateRange: {
      startDate: plan.startDate,
      endDate: plan.endDate,
      inclusiveEndDate: true,
    },
    cloudCoverLte: plan.maxCloudCover,
    satellites: [...plan.satellites],
    yearlySeries,
    summary: {
      totalScenes,
      activeYears,
      peakYear,
      peakYearScenes,
      zeroSceneYears,
      queriedCellCount,
      prunedCellCount,
    },
  };
}

/**
 * Converts aggregated annual availability into stacked-bar + total-line points
 * for Workbench thin panel rendering.
 */
export function buildStackedBarLineChartData(
  result: LandsatArchiveAvailabilityResult,
): StackedBarLineChartPoint[] {
  return result.yearlySeries.map((row) => ({
    year: row.year,
    stacks: result.satellites.map((satellite) => ({
      satellite,
      count: row.bySatellite[satellite],
    })),
    total: row.totalScenes,
  }));
}

function escapeCsvCell(value: string | number | null): string {
  const raw = value === null ? "" : String(value);
  if (/[",\r\n]/.test(raw)) {
    return `"${raw.replaceAll('"', '""')}"`;
  }
  return raw;
}

/**
 * Formats an archive_scene_count result as an auditable CSV with metadata comments.
 */
export function formatLandsatAvailabilityCsv(
  result: LandsatArchiveAvailabilityResult,
  generatedAtUtc: string,
): string {
  const cloudLabel = result.cloudCoverLte === null ? "unfiltered" : `<=${result.cloudCoverLte}%`;
  const lines = [
    `# metric: ${result.metric}`,
    `# metric_definition: ${result.metricDefinition}`,
    `# is_derived_statistics: true`,
    `# is_clear_observation_count: false`,
    `# provider_id: ${result.providerId}`,
    `# collection_ids: ${result.collectionIds.join("|")}`,
    `# date_range_inclusive: ${result.dateRange.startDate}..${result.dateRange.endDate}`,
    `# cloud_cover_filter: ${cloudLabel}`,
    `# satellites: ${result.satellites.join(",")}`,
    `# generated_at_utc: ${generatedAtUtc}`,
    "year,landsat_4,landsat_5,landsat_7,landsat_8,landsat_9,total_archive_scenes",
  ];

  for (const row of result.yearlySeries) {
    lines.push([
      row.year,
      row.bySatellite.landsat_4,
      row.bySatellite.landsat_5,
      row.bySatellite.landsat_7,
      row.bySatellite.landsat_8,
      row.bySatellite.landsat_9,
      row.totalScenes,
    ].map(escapeCsvCell).join(","));
  }

  return `${lines.join("\n")}\n`;
}
