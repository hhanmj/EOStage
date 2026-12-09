import type { Bbox } from "@/lib/bridge";
import type { MintpyOverviewData } from "@/components/desktop/InsarMintpyResultPanel";
import type { IfgSourceKind } from "@/shell/api/ifgManifest";
import type { InsarPipelineRunStatus } from "@/shell/api/insarMintpy";

export type InsarMapInspectMode = "off" | "query" | "pick_reference";

export interface InsarMapAlignmentMetrics {
  rms_m: number;
  max_m: number;
  pixel_size_m: number;
  control_point_count: number;
  roundtrip_exact_count: number;
}

export interface InsarMapOverlayProvenance {
  stackName: string;
  sourceKind: IfgSourceKind | string;
  engine: string;
  engineVersion: string | null;
  gdalVersion: string | null;
  algorithm: string;
  deramp: string | null;
  troposphere: string | null;
  topographicResidual: string | null;
  activeVelocityFile: string | null;
  timeseriesBaseSha8: string | null;
  createdAt: string;
}

export interface InsarMapOverlayLayer {
  id: string;
  stackId: string | null;
  title: string;
  workspaceDir: string;
  condaEnvPath: string | null;
  pngDataUrl: string;
  boundsWgs84: Bbox;
  nativeCrsEpsg: number | null;
  overlayCrs: string;
  alignmentMode: string;
  alignmentError: InsarMapAlignmentMetrics | null;
  visible: boolean;
  opacity: number;
  unit: string;
  p98AbsMmYr: number;
  minMmYr: number | null;
  maxMmYr: number | null;
  meanMmYr: number | null;
  validPixelCount: number | null;
  referenceLat: number | null;
  referenceLon: number | null;
  referenceDate: string | null;
  dates: string[];
  provenance: InsarMapOverlayProvenance;
}

export function normalizeSignedZero(value: number): number {
  return Object.is(value, -0) || value === 0 ? 0 : value;
}

/**
 * Formats finite InSAR velocity/displacement scalars, keeping exact `0.0` visible
 * instead of collapsing it with null/NaN.
 */
export function formatInsarMetricNumber(
  value: number | null | undefined,
  fractionDigits = 2,
): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return "—";
  }
  const clean = normalizeSignedZero(value);
  const rounded = normalizeSignedZero(Number(clean.toFixed(fractionDigits)));
  return rounded.toFixed(fractionDigits);
}

export function parseBoundsLatLonToBbox(raw: readonly number[] | null | undefined): Bbox | null {
  if (!raw || raw.length < 4) return null;
  const south = Number(raw[0]);
  const west = Number(raw[1]);
  const north = Number(raw[2]);
  const east = Number(raw[3]);
  if (![south, west, north, east].every(Number.isFinite)) return null;
  if (south < -90 || north > 90 || west < -180 || east > 180) return null;
  if (!(west < east && south < north)) return null;
  return { west, south, east, north };
}

export interface InsarPixelQueryToken {
  overlayEpoch: number;
  pixelQueryGen: number;
}

export interface InsarRefApplyToken {
  overlayEpoch: number;
  refApplyGen: number;
}

/**
 * Separates overlay lifecycle epoch, pixel query generation, and full-reference
 * correction generation so pixel refreshes never invalidate an active reference
 * apply (or lock `applyingFullRef`), while clearing/replacing the overlay
 * invalidates all in-flight async work immediately.
 */
export interface InsarMapGenerationTracker {
  resetOverlay(): number;
  beginPixelQuery(): InsarPixelQueryToken;
  cancelPixelQuery(): void;
  isPixelQueryCurrent(token: InsarPixelQueryToken): boolean;
  beginRefApply(): InsarRefApplyToken;
  isRefApplyCurrent(token: InsarRefApplyToken): boolean;
}

export function createInsarMapGenerationTracker(): InsarMapGenerationTracker {
  let overlayEpoch = 0;
  let pixelQueryGen = 0;
  let refApplyGen = 0;
  return {
    resetOverlay() {
      overlayEpoch += 1;
      pixelQueryGen += 1;
      refApplyGen += 1;
      return overlayEpoch;
    },
    beginPixelQuery() {
      pixelQueryGen += 1;
      return { overlayEpoch, pixelQueryGen };
    },
    cancelPixelQuery() {
      pixelQueryGen += 1;
    },
    isPixelQueryCurrent(token) {
      return token.overlayEpoch === overlayEpoch && token.pixelQueryGen === pixelQueryGen;
    },
    beginRefApply() {
      refApplyGen += 1;
      return { overlayEpoch, refApplyGen };
    },
    isRefApplyCurrent(token) {
      return token.overlayEpoch === overlayEpoch && token.refApplyGen === refApplyGen;
    },
  };
}

export interface BuildInsarMapOverlayParams {
  overview: MintpyOverviewData;
  workspaceDir: string;
  condaEnvPath?: string | null;
  stackId?: string | null;
  stackName?: string | null;
  sourceKind?: IfgSourceKind | string | null;
  pipelineStatus?: InsarPipelineRunStatus | null;
  deramp?: string | null;
  troposphere?: string | null;
  topographicResidual?: boolean | null;
}

/**
 * Builds the Map Workbench overlay descriptor from an authoritative `query_result` payload.
 * Prefers the GDAL `EPSG:3857`-warped overlay PNG and exact projected bounds when present.
 */
export function buildInsarMapOverlayFromResult(
  params: BuildInsarMapOverlayParams,
): InsarMapOverlayLayer | null {
  const { overview, workspaceDir } = params;
  const useWarped = Boolean(
    overview.map_overlay_png_data_url &&
      parseBoundsLatLonToBbox(overview.map_overlay_bounds_latlon),
  );
  const pngDataUrl = useWarped
    ? overview.map_overlay_png_data_url!
    : overview.preview_png_data_url;
  const boundsWgs84 = useWarped
    ? parseBoundsLatLonToBbox(overview.map_overlay_bounds_latlon)
    : parseBoundsLatLonToBbox(overview.bounds_latlon);

  if (!pngDataUrl || !boundsWgs84) return null;

  const prov = overview.provenance;
  const baseSha =
    prov?.timeseries_base_sha256 ||
    params.pipelineStatus?.timeseries_base_sha256 ||
    null;
  const stackName = (params.stackName || "InSAR LOS Velocity").trim();

  return {
    id: `insar-vel:${params.stackId || stackName}:${baseSha?.slice(0, 8) || "latest"}`,
    stackId: params.stackId ?? null,
    title: stackName,
    workspaceDir,
    condaEnvPath: params.condaEnvPath ?? null,
    pngDataUrl,
    boundsWgs84,
    nativeCrsEpsg: overview.crs_epsg ?? null,
    overlayCrs: useWarped ? overview.map_overlay_crs || "EPSG:3857" : "native",
    alignmentMode: useWarped
      ? overview.map_overlay_alignment_mode || "gdal_warp_epsg3857"
      : "native_bounds",
    alignmentError: overview.map_overlay_alignment_error_m ?? null,
    visible: true,
    opacity: 0.85,
    unit: overview.unit || "mm/yr",
    p98AbsMmYr:
      overview.stats?.p98_abs_mm_yr != null &&
      Number.isFinite(overview.stats.p98_abs_mm_yr) &&
      overview.stats.p98_abs_mm_yr > 0
        ? overview.stats.p98_abs_mm_yr
        : 20,
    minMmYr:
      overview.stats?.min_mm_yr != null && Number.isFinite(overview.stats.min_mm_yr)
        ? normalizeSignedZero(overview.stats.min_mm_yr)
        : null,
    maxMmYr:
      overview.stats?.max_mm_yr != null && Number.isFinite(overview.stats.max_mm_yr)
        ? normalizeSignedZero(overview.stats.max_mm_yr)
        : null,
    meanMmYr:
      overview.stats?.mean_mm_yr != null && Number.isFinite(overview.stats.mean_mm_yr)
        ? normalizeSignedZero(overview.stats.mean_mm_yr)
        : null,
    validPixelCount: overview.stats?.valid_sampled_pixels ?? null,
    referenceLat:
      overview.reference_lat != null && Number.isFinite(overview.reference_lat)
        ? overview.reference_lat
        : null,
    referenceLon:
      overview.reference_lon != null && Number.isFinite(overview.reference_lon)
        ? overview.reference_lon
        : null,
    referenceDate: overview.reference_date ?? null,
    dates: overview.dates ? [...overview.dates] : [],
    provenance: {
      stackName,
      sourceKind: params.sourceKind || "hyp3",
      engine: prov?.engine || "MintPy",
      engineVersion: prov?.engine_version ?? null,
      gdalVersion: prov?.gdal_version ?? null,
      algorithm: prov?.algorithm || "SBAS",
      deramp: prov?.deramp ?? params.deramp ?? null,
      troposphere: prov?.troposphere ?? params.troposphere ?? null,
      topographicResidual:
        prov?.topographic_residual ??
        (params.topographicResidual != null ? String(params.topographicResidual) : null),
      activeVelocityFile: prov?.active_velocity_file ?? null,
      timeseriesBaseSha8: baseSha ? baseSha.slice(0, 8) : null,
      createdAt: new Date().toISOString(),
    },
  };
}
