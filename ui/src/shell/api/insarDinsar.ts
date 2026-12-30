import { invoke } from "@tauri-apps/api/core";
import {
  normalizeSignedZero,
  type InsarMapOverlayLayer,
} from "../../lib/insarMapOverlay.ts";

export type Hyp3DinsarLayerKind = "los_displacement" | "wrapped_phase" | "coherence";

export type Hyp3DinsarWrappedSource = "native_wrapped_tif" | "rewrapped_from_unw";

export interface Hyp3DinsarPrepareRequest {
  input_path: string;
  output_dir?: string | null;
  layer_kind?: Hyp3DinsarLayerKind;
  colormap?: string | null;
  min_coherence?: number;
  apply_water_mask?: boolean;
  fringe_scale?: number;
  stretch_vabs_mm?: number | null;
  ref_lat?: number | null;
  ref_lon?: number | null;
}

export interface Hyp3DinsarRenderRequest {
  workspace_dir: string;
  layer_kind?: Hyp3DinsarLayerKind;
  colormap?: string | null;
  min_coherence?: number;
  apply_water_mask?: boolean;
  fringe_scale?: number;
  stretch_vabs_mm?: number | null;
  ref_lat?: number | null;
  ref_lon?: number | null;
}

export interface Hyp3DinsarPairStats {
  min_mm: number | null;
  max_mm: number | null;
  mean_mm: number | null;
  p2_mm: number | null;
  p98_mm: number | null;
  display_vabs_mm: number;
  median_coherence: number | null;
  valid_pixels: number;
  total_pixels: number;
  valid_ratio: number;
}

export interface Hyp3DinsarAlignmentMetrics {
  rms_m: number;
  tested_pts: number;
  exact_roundtrip: number;
}

export interface Hyp3DinsarPairResult {
  pair_id: string;
  workspace_dir: string;
  manifest_path: string;
  source_kind: "hyp3_dinsar" | string;
  active_layer_kind: Hyp3DinsarLayerKind;
  colormap: string;
  unit: string;
  wrapped_source: Hyp3DinsarWrappedSource | string;
  fringe_scale: number;
  fringe_mm: number;
  wavelength_mm: number;
  applied_min_coherence: number;
  applied_water_mask: boolean;
  overlay_png_path: string;
  overlay_data_url: string;
  los_displacement_tif: string;
  wrapped_phase_tif: string;
  coherence_tif: string;
  dem_tif?: string | null;
  /** `[min_lon, min_lat, max_lon, max_lat]` in WGS84 degrees. */
  bounds_wgs84: [number, number, number, number];
  /** `[[nw_lon, nw_lat], [ne_lon, ne_lat], [se_lon, se_lat], [sw_lon, sw_lat]]` */
  corners_wgs84: [
    [number, number],
    [number, number],
    [number, number],
    [number, number],
  ];
  width: number;
  height: number;
  reference_lat: number | null;
  reference_lon: number | null;
  reference_row: number | null;
  reference_col: number | null;
  reference_granule?: string | null;
  secondary_granule?: string | null;
  reference_date?: string | null;
  secondary_date?: string | null;
  pass_direction?: string | null;
  baseline_m?: number | null;
  resolution_m?: number | null;
  stats: Hyp3DinsarPairStats;
  alignment?: Hyp3DinsarAlignmentMetrics | null;
}

export interface Hyp3DinsarPixelQueryRequest {
  workspace_dir: string;
  lat: number;
  lon: number;
  min_coherence?: number;
  apply_water_mask?: boolean;
}

export interface Hyp3DinsarPixelQueryResult {
  status: "ok" | "masked_nodata" | "out_of_bounds" | string;
  lat: number;
  lon: number;
  row: number | null;
  col: number | null;
  los_displacement_mm: number | null;
  unwrapped_phase_rad: number | null;
  wrapped_phase_rad: number | null;
  coherence: number | null;
  dem_m: number | null;
  masked: boolean;
  reference_lat: number | null;
  reference_lon: number | null;
}

export interface InsarDinsarTestAdapter {
  prepareHyp3Pair?: (request: Hyp3DinsarPrepareRequest) => Promise<Hyp3DinsarPairResult>;
  renderOverlay?: (request: Hyp3DinsarRenderRequest) => Promise<Hyp3DinsarPairResult>;
  queryPixel?: (request: Hyp3DinsarPixelQueryRequest) => Promise<Hyp3DinsarPixelQueryResult>;
}

let dinsarTestAdapter: InsarDinsarTestAdapter | null = null;

export function setInsarDinsarTestAdapterForTests(
  adapter: InsarDinsarTestAdapter | null,
): void {
  dinsarTestAdapter = adapter;
}

export function hasInsarDinsarTestAdapterForTests(): boolean {
  return dinsarTestAdapter !== null;
}

export async function insarDinsarPrepareHyp3Pair(
  request: Hyp3DinsarPrepareRequest,
): Promise<Hyp3DinsarPairResult> {
  if (dinsarTestAdapter?.prepareHyp3Pair) {
    return dinsarTestAdapter.prepareHyp3Pair(request);
  }
  return invoke<Hyp3DinsarPairResult>("insar_dinsar_prepare_hyp3_pair", { request });
}

export async function insarDinsarRenderOverlay(
  request: Hyp3DinsarRenderRequest,
): Promise<Hyp3DinsarPairResult> {
  if (dinsarTestAdapter?.renderOverlay) {
    return dinsarTestAdapter.renderOverlay(request);
  }
  return invoke<Hyp3DinsarPairResult>("insar_dinsar_render_overlay", { request });
}

export async function insarDinsarQueryPixel(
  request: Hyp3DinsarPixelQueryRequest,
): Promise<Hyp3DinsarPixelQueryResult> {
  if (dinsarTestAdapter?.queryPixel) {
    return dinsarTestAdapter.queryPixel(request);
  }
  return invoke<Hyp3DinsarPixelQueryResult>("insar_dinsar_query_pixel", { request });
}

function formatPairDisplayTitle(result: Hyp3DinsarPairResult): string {
  const ref = result.reference_date?.trim();
  const sec = result.secondary_date?.trim();
  if (ref && sec) {
    const dir = result.pass_direction?.trim();
    return dir ? `${ref} → ${sec} (${dir})` : `${ref} → ${sec}`;
  }
  return result.pair_id.trim() || "HyP3 D-InSAR";
}

/**
 * Builds an authoritative Map Workbench overlay layer from a `Hyp3DinsarPairResult`
 * returned by `insar_dinsar_prepare_hyp3_pair` or `insar_dinsar_render_overlay`.
 */
export function buildHyp3DinsarOverlayLayer(
  result: Hyp3DinsarPairResult,
): InsarMapOverlayLayer {
  const [minLon, minLat, maxLon, maxLat] = result.bounds_wgs84;
  const layerKind: Hyp3DinsarLayerKind =
    result.active_layer_kind === "wrapped_phase" || result.active_layer_kind === "coherence"
      ? result.active_layer_kind
      : "los_displacement";

  const isPhase = layerKind === "wrapped_phase";
  const isCoherence = layerKind === "coherence";

  const displayVabs =
    typeof result.stats?.display_vabs_mm === "number" &&
    Number.isFinite(result.stats.display_vabs_mm) &&
    result.stats.display_vabs_mm > 0
      ? result.stats.display_vabs_mm
      : 50.0;

  const p98Abs = isPhase ? Math.PI : isCoherence ? 1.0 : displayVabs;

  const unit =
    typeof result.unit === "string"
      ? result.unit
      : isPhase
        ? "rad"
        : isCoherence
          ? ""
          : "mm";

  const dates = [result.reference_date, result.secondary_date].filter(
    (d): d is string => typeof d === "string" && d.trim().length > 0,
  );

  const activeFile = isPhase
    ? result.wrapped_phase_tif
    : isCoherence
      ? result.coherence_tif
      : result.los_displacement_tif;

  const defaultColormap = isPhase ? "romaO" : isCoherence ? "grayC" : "vik";
  const colormap = result.colormap?.trim() || defaultColormap;

  const alignmentError = result.alignment
    ? {
        rms_m: result.alignment.rms_m,
        max_m: result.alignment.rms_m,
        pixel_size_m:
          typeof result.resolution_m === "number" && Number.isFinite(result.resolution_m)
            ? result.resolution_m
            : 80.0,
        control_point_count: result.alignment.tested_pts,
        roundtrip_exact_count: result.alignment.exact_roundtrip,
      }
    : null;

  return {
    id: `insar-hyp3-dinsar:${result.pair_id}`,
    stackId: result.pair_id,
    title: formatPairDisplayTitle(result),
    workspaceDir: result.workspace_dir,
    dinsarWorkspaceDir: result.workspace_dir,
    condaEnvPath: null,
    deformationTifPath: result.los_displacement_tif || null,
    wrappedPhaseTifPath: result.wrapped_phase_tif || null,
    coherenceTifPath: result.coherence_tif || null,
    pngDataUrl: result.overlay_data_url,
    boundsWgs84: {
      west: Number(minLon),
      south: Number(minLat),
      east: Number(maxLon),
      north: Number(maxLat),
    },
    cornersWgs84: result.corners_wgs84,
    nativeCrsEpsg: 4326,
    overlayCrs: "EPSG:3857",
    alignmentMode: "gdal_warp_epsg3857",
    alignmentError,
    visible: true,
    opacity: 0.85,
    unit,
    layerKind,
    dinsarActiveLayerKind: layerKind,
    colormap,
    minSpatialCoh:
      typeof result.applied_min_coherence === "number" &&
      Number.isFinite(result.applied_min_coherence)
        ? result.applied_min_coherence
        : 0.25,
    dinsarMinCoherence:
      typeof result.applied_min_coherence === "number" &&
      Number.isFinite(result.applied_min_coherence)
        ? result.applied_min_coherence
        : 0.25,
    dinsarApplyWaterMask: Boolean(result.applied_water_mask),
    fringeScale:
      typeof result.fringe_scale === "number" && Number.isFinite(result.fringe_scale)
        ? result.fringe_scale
        : 1.0,
    fringeMm:
      typeof result.fringe_mm === "number" && Number.isFinite(result.fringe_mm)
        ? result.fringe_mm
        : 27.73288,
    wrappedSource: result.wrapped_source || "rewrapped_from_unw",
    maxVelocityStdMmYr: 0.0,
    vabsOverrideMmYr: null,
    stretchMode: "auto",
    vminMmYr: null,
    vmaxMmYr: null,
    fullValidPixelCount:
      typeof result.stats?.total_pixels === "number" ? result.stats.total_pixels : null,
    p98AbsMmYr: p98Abs,
    minMmYr:
      typeof result.stats?.min_mm === "number" && Number.isFinite(result.stats.min_mm)
        ? normalizeSignedZero(result.stats.min_mm)
        : null,
    maxMmYr:
      typeof result.stats?.max_mm === "number" && Number.isFinite(result.stats.max_mm)
        ? normalizeSignedZero(result.stats.max_mm)
        : null,
    meanMmYr:
      typeof result.stats?.mean_mm === "number" && Number.isFinite(result.stats.mean_mm)
        ? normalizeSignedZero(result.stats.mean_mm)
        : null,
    validPixelCount:
      typeof result.stats?.valid_pixels === "number" ? result.stats.valid_pixels : null,
    referenceLat:
      typeof result.reference_lat === "number" && Number.isFinite(result.reference_lat)
        ? result.reference_lat
        : null,
    referenceLon:
      typeof result.reference_lon === "number" && Number.isFinite(result.reference_lon)
        ? result.reference_lon
        : null,
    referenceDate: result.reference_date ?? null,
    dates,
    dinsarStats: result.stats ?? null,
    dinsarPairMeta: {
      pairId: result.pair_id,
      passDirection: result.pass_direction ?? null,
      baselineM: result.baseline_m ?? null,
      resolutionM: result.resolution_m ?? null,
      referenceDate: result.reference_date ?? null,
      secondaryDate: result.secondary_date ?? null,
      demTifPath: result.dem_tif ?? null,
    },
    provenance: {
      stackName: result.pair_id,
      sourceKind: "hyp3_dinsar",
      engine: "ASF HyP3",
      engineVersion: null,
      gdalVersion: null,
      algorithm: "2-Pass D-InSAR",
      deramp: null,
      troposphere: null,
      topographicResidual: null,
      activeVelocityFile: activeFile || null,
      timeseriesBaseSha8: null,
      createdAt: new Date().toISOString(),
    },
  };
}
