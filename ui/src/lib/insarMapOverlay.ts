import type { Bbox } from "@/lib/bridge";
import type { MintpyOverviewData } from "@/components/desktop/InsarMintpyResultPanel";
import type { IfgSourceKind } from "@/shell/api/ifgManifest";
import type { InsarPipelineRunStatus } from "@/shell/api/insarMintpy";
import {
  normalizeVelocityColormap,
  type InsarVelocityColormap,
} from "./insarMintpyPlot.ts";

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

export type InsarLocalBurstLayerKind = "los_displacement" | "wrapped_phase" | "coherence";

export interface InsarDinsarOverlayStats {
  min_mm?: number | null;
  max_mm?: number | null;
  mean_mm?: number | null;
  p2_mm?: number | null;
  p98_mm?: number | null;
  display_vabs_mm?: number | null;
  median_coherence?: number | null;
  valid_pixels?: number | null;
  total_pixels?: number | null;
  valid_ratio?: number | null;
}

export interface InsarDinsarPairMeta {
  pairId?: string | null;
  passDirection?: string | null;
  baselineM?: number | null;
  resolutionM?: number | null;
  referenceDate?: string | null;
  secondaryDate?: string | null;
  demTifPath?: string | null;
}

export interface InsarMapOverlayLayer {
  id: string;
  stackId: string | null;
  title: string;
  workspaceDir: string;
  dinsarWorkspaceDir?: string | null;
  condaEnvPath: string | null;
  deformationTifPath?: string | null;
  wrappedPhaseTifPath?: string | null;
  coherenceTifPath?: string | null;
  pngDataUrl: string;
  boundsWgs84: Bbox;
  cornersWgs84?: readonly [number, number][] | null;
  nativeCrsEpsg: number | null;
  overlayCrs: string;
  alignmentMode: string;
  alignmentError: InsarMapAlignmentMetrics | null;
  visible: boolean;
  opacity: number;
  unit: string;
  layerKind?: InsarLocalBurstLayerKind | "velocity";
  dinsarActiveLayerKind?: InsarLocalBurstLayerKind | null;
  colormap?: InsarVelocityColormap;
  minSpatialCoh?: number | null;
  dinsarMinCoherence?: number | null;
  dinsarApplyWaterMask?: boolean | null;
  fringeScale?: number | null;
  fringeMm?: number | null;
  wrappedSource?: string | null;
  maxVelocityStdMmYr?: number | null;
  vabsOverrideMmYr?: number | null;
  stretchMode?: "auto" | "symmetric" | "asymmetric";
  vminMmYr?: number | null;
  vmaxMmYr?: number | null;
  fullValidPixelCount?: number | null;
  p98AbsMmYr: number;
  minMmYr: number | null;
  maxMmYr: number | null;
  meanMmYr: number | null;
  validPixelCount: number | null;
  referenceLat: number | null;
  referenceLon: number | null;
  referenceDate: string | null;
  dates: string[];
  dinsarStats?: InsarDinsarOverlayStats | null;
  dinsarPairMeta?: InsarDinsarPairMeta | null;
  provenance: InsarMapOverlayProvenance;
}

export interface InsarOverlayCapabilities {
  isSinglePair: boolean;
  isHyp3Dinsar: boolean;
  isLocalBurstDinsar: boolean;
  supportsTimeSeriesChart: boolean;
  supportsPixelQuery: boolean;
  supportsDisplayControls: boolean;
  supportsRefRepick: boolean;
}

/**
 * Capability predicates separating single-pair D-InSAR families (`hyp3_dinsar`
 * vs `local_burst_dinsar` / `rust_local`) from multi-epoch MintPy SBAS layers.
 * Never infers capabilities blindly from `layer.unit === "mm"`.
 */
export function getInsarOverlayCapabilities(
  layer: InsarMapOverlayLayer | null | undefined,
): InsarOverlayCapabilities {
  const kind = layer?.provenance?.sourceKind ?? "";
  const isHyp3Dinsar = kind === "hyp3_dinsar";
  const isLocalBurstDinsar =
    kind === "local_burst_dinsar" || kind === "rust_local";
  const isSinglePair = isHyp3Dinsar || isLocalBurstDinsar;
  return {
    isSinglePair,
    isHyp3Dinsar,
    isLocalBurstDinsar,
    supportsTimeSeriesChart: !isSinglePair,
    supportsPixelQuery: !isLocalBurstDinsar,
    supportsDisplayControls: !isLocalBurstDinsar,
    supportsRefRepick: !isLocalBurstDinsar,
  };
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

export type NormalizedTropoMethod =
  | "pyaps"
  | "opera"
  | "gacos"
  | "height_correlation"
  | "no";

/**
 * Single canonical normalizer for persisted/executed MintPy troposphere mode.
 * Returns `null` when missing or unrecognized so raw unnormalized tokens never
 * leak into Step 05 UI, map overlays, or QGIS export metadata.
 */
export function normalizeExecutedTroposphere(
  raw: string | null | undefined,
): NormalizedTropoMethod | null {
  const val = (raw ?? "").trim().toLowerCase();
  if (val === "pyaps" || val === "era5") return "pyaps";
  if (val === "opera") return "opera";
  if (val === "gacos") return "gacos";
  if (val === "height_correlation") return "height_correlation";
  if (val === "no" || val === "none") return "no";
  return null;
}

export function resolveExecutedTroposphere(
  provenanceTropo: string | null | undefined,
  pipelineStatus: InsarPipelineRunStatus | null | undefined,
  fallbackTropo?: string | null | undefined,
  correctionsTropo?: string | null | undefined,
): NormalizedTropoMethod | null {
  return (
    normalizeExecutedTroposphere(provenanceTropo) ??
    normalizeExecutedTroposphere(correctionsTropo) ??
    normalizeExecutedTroposphere(pipelineStatus?.mode_quality?.corrected_mode) ??
    normalizeExecutedTroposphere(pipelineStatus?.mode_quality?.mode) ??
    normalizeExecutedTroposphere(pipelineStatus?.custom_cfg_tropo) ??
    normalizeExecutedTroposphere(fallbackTropo)
  );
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
  /** Applied corrections report troposphere (takes precedence over `custom_cfg_tropo`). */
  correctionsTroposphere?: string | null;
  /** Authoritative resolved executed troposphere (strictly top priority; `null` = explicit unknown). */
  executedTroposphere?: string | null;
  topographicResidual?: boolean | null;
  deformationTifPath?: string | null;
  coherenceTifPath?: string | null;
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
    deformationTifPath: params.deformationTifPath ?? null,
    coherenceTifPath: params.coherenceTifPath ?? null,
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
    colormap: normalizeVelocityColormap(overview.colormap),
    minSpatialCoh:
      overview.stats?.applied_min_spatial_coh != null &&
      Number.isFinite(overview.stats.applied_min_spatial_coh)
        ? overview.stats.applied_min_spatial_coh
        : 0.4,
    maxVelocityStdMmYr:
      overview.stats?.applied_max_velocity_std_mm_yr != null &&
      Number.isFinite(overview.stats.applied_max_velocity_std_mm_yr)
        ? overview.stats.applied_max_velocity_std_mm_yr
        : 0.0,
    vabsOverrideMmYr:
      overview.stats?.vabs_override_mm_yr != null &&
      Number.isFinite(overview.stats.vabs_override_mm_yr) &&
      overview.stats.vabs_override_mm_yr > 0
        ? overview.stats.vabs_override_mm_yr
        : null,
    stretchMode:
      overview.stats?.stretch_mode === "asymmetric"
        ? "asymmetric"
        : overview.stats?.stretch_mode === "symmetric"
          ? "symmetric"
          : overview.stats?.stretch_mode === "auto"
            ? "auto"
            : overview.stats?.vabs_override_mm_yr != null &&
                Number.isFinite(overview.stats.vabs_override_mm_yr) &&
                overview.stats.vabs_override_mm_yr > 0
              ? "symmetric"
              : "auto",
    vminMmYr:
      overview.stats?.display_vmin_mm_yr != null &&
      Number.isFinite(overview.stats.display_vmin_mm_yr)
        ? normalizeSignedZero(overview.stats.display_vmin_mm_yr)
        : null,
    vmaxMmYr:
      overview.stats?.display_vmax_mm_yr != null &&
      Number.isFinite(overview.stats.display_vmax_mm_yr)
        ? normalizeSignedZero(overview.stats.display_vmax_mm_yr)
        : null,
    fullValidPixelCount: overview.stats?.full_valid_pixels ?? overview.stats?.valid_sampled_pixels ?? null,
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
      troposphere:
        params.executedTroposphere !== undefined
          ? normalizeExecutedTroposphere(params.executedTroposphere)
          : resolveExecutedTroposphere(
              prov?.troposphere,
              params.pipelineStatus,
              params.troposphere,
              params.correctionsTroposphere,
            ),
      topographicResidual:
        prov?.topographic_residual ??
        (params.topographicResidual != null ? String(params.topographicResidual) : null),
      activeVelocityFile: prov?.active_velocity_file ?? null,
      timeseriesBaseSha8: baseSha ? baseSha.slice(0, 8) : null,
      createdAt: new Date().toISOString(),
    },
  };
}

export interface BuildLocalBurstOverlayParams {
  projectId: string;
  title: string;
  workspaceDir: string;
  pngDataUrl: string;
  /** `[west, south, east, north]` in WGS84 degrees. */
  wgs84Bbox: readonly number[];
  p98AbsMm?: number | null;
  minMm?: number | null;
  maxMm?: number | null;
  meanMm?: number | null;
  referenceLat?: number | null;
  referenceLon?: number | null;
  dates?: string[];
  layerKind?: InsarLocalBurstLayerKind;
  deformationTifPath?: string | null;
  coherenceTifPath?: string | null;
}

/**
 * Builds a Map Workbench overlay layer from a pure-Rust SOP-01 local single-burst
 * EPSG:3857 transparent overlay PNG and its WGS84 bounding box `[west, south, east, north]`.
 */
export function buildInsarMapOverlayFromLocalBurst(
  params: BuildLocalBurstOverlayParams,
): InsarMapOverlayLayer | null {
  if (!/^data:image\/png;base64,[A-Za-z0-9+/=]+$/.test(params.pngDataUrl.trim())) {
    return null;
  }
  if (!params.wgs84Bbox || params.wgs84Bbox.length < 4) return null;
  const west = Number(params.wgs84Bbox[0]);
  const south = Number(params.wgs84Bbox[1]);
  const east = Number(params.wgs84Bbox[2]);
  const north = Number(params.wgs84Bbox[3]);
  if (![west, south, east, north].every(Number.isFinite)) return null;
  if (south < -90 || north > 90 || west < -180 || east > 180) return null;
  if (!(west < east && south < north)) return null;

  const layerKind: InsarLocalBurstLayerKind = params.layerKind ?? "los_displacement";
  const isPhase = layerKind === "wrapped_phase";
  const isCoherence = layerKind === "coherence";

  const p98 = isPhase
    ? Math.PI
    : isCoherence
      ? 1.0
      : typeof params.p98AbsMm === "number" && Number.isFinite(params.p98AbsMm)
        ? Math.max(2.0, Math.abs(params.p98AbsMm))
        : 20.0;

  const defaultTitle = isPhase
    ? "Local Burst Wrapped Phase (rad)"
    : isCoherence
      ? "Local Burst Coherence"
      : "Local Burst LOS (mm)";

  const unit = isPhase ? "rad" : isCoherence ? "" : "mm";
  const activeFile = isPhase
    ? "wrapped_phase_wgs84.tif"
    : isCoherence
      ? "coherence_wgs84.tif"
      : "los_displacement_wgs84.tif";

  return {
    id: `insar-burst:${params.projectId}:${layerKind}`,
    stackId: null,
    title: params.title.trim() || defaultTitle,
    workspaceDir: params.workspaceDir,
    condaEnvPath: null,
    deformationTifPath: params.deformationTifPath ?? null,
    coherenceTifPath: params.coherenceTifPath ?? null,
    pngDataUrl: params.pngDataUrl.trim(),
    boundsWgs84: { west, south, east, north },
    nativeCrsEpsg: 4326,
    overlayCrs: "EPSG:3857",
    alignmentMode: "pure_rust_mercator_resample",
    alignmentError: null,
    visible: true,
    opacity: 0.85,
    unit,
    layerKind,
    colormap: !isPhase && !isCoherence ? "roma" : undefined,
    p98AbsMmYr: p98,
    minMmYr:
      !isPhase && !isCoherence && typeof params.minMm === "number" && Number.isFinite(params.minMm)
        ? normalizeSignedZero(params.minMm)
        : null,
    maxMmYr:
      !isPhase && !isCoherence && typeof params.maxMm === "number" && Number.isFinite(params.maxMm)
        ? normalizeSignedZero(params.maxMm)
        : null,
    meanMmYr:
      !isPhase && !isCoherence && typeof params.meanMm === "number" && Number.isFinite(params.meanMm)
        ? normalizeSignedZero(params.meanMm)
        : null,
    validPixelCount: null,
    referenceLat:
      typeof params.referenceLat === "number" && Number.isFinite(params.referenceLat)
        ? params.referenceLat
        : null,
    referenceLon:
      typeof params.referenceLon === "number" && Number.isFinite(params.referenceLon)
        ? params.referenceLon
        : null,
    referenceDate: params.dates?.[0] ?? null,
    dates: params.dates ? [...params.dates] : [],
    provenance: {
      stackName: params.title.trim() || "Local Burst D-InSAR",
      sourceKind: "rust_local",
      engine: "EOStage Rust L2",
      engineVersion: "0.1",
      gdalVersion: null,
      algorithm: "TOPS D-InSAR + QGFF",
      deramp: null,
      troposphere: null,
      topographicResidual: null,
      activeVelocityFile: activeFile,
      timeseriesBaseSha8: null,
      createdAt: new Date().toISOString(),
    },
  };
}
