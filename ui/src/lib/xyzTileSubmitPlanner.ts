/**
 * Pure planner translating DesktopWorkbench `FrozenXyzSnapshot` confirmation state
 * into unified native async `XyzTileTaskSpec[]` requests across all 10 XYZ export
 * formats (`gtiff`, `cog`, `png`, `jpg`, `envi`, `vrt`, `zip`, `raw_folder`,
 * `pmtiles`, `mbtiles`), overlay compositing, and GCJ-02 rectification.
 */

import type {
  TiffCompression,
  XyzExportFormat,
  XyzTileTaskSpec,
} from "./xyzTileProgressStore.ts";
import { parseCustomTileHeadersText } from "./ovitalTileTemplate.ts";

export interface XyzPlannerBbox {
  west: number;
  south: number;
  east: number;
  north: number;
}

export interface XyzPlannerWaybackPeriod {
  releaseNum: string | number;
  dateLabel?: string;
  releaseDate?: string;
  label?: string;
}

export interface XyzPlannerToolOptions {
  xyzTileSource: string;
  xyzTileExportFormat: string;
  xyzTileStitchMosaic: boolean;
  xyzTileClipToAoi: boolean;
  xyzTileMaxQps: number;
  xyzTileResume: boolean;
  xyzTileCustomHeadersText?: string;
  xyzTileOverlaySource?: string;
  xyzTileCoordSys?: string;
  xyzTileCompression?: string;
  xyzTileBuildPyramids?: boolean;
  xyzTileOutputCrs?: string;
  xyzTileRectifyGcj02?: boolean;
  xyzTileGridSplitMaxPx?: number | null;
  xyzTileAllowMissingTiles?: boolean;
  xyzTileGibsDate?: string;
}

export interface XyzPlannerSnapshot {
  resourceId: string;
  aoi: XyzPlannerBbox;
  aoiGeometry?: unknown;
  zoomList: number[];
  isWayback: boolean;
  waybackPeriods: XyzPlannerWaybackPeriod[];
  isCustom: boolean;
  customUrl: string;
  toolOptions: XyzPlannerToolOptions;
}

export type XyzSubmitPlan =
  | { mode: "async"; specs: XyzTileTaskSpec[] }
  | { mode: "legacy"; reason: string };

export const XYZ_BUILTIN_SOURCE_IDS = [
  "arcgis_satellite",
  "esri_wayback",
  "eox_sentinel2_2024",
  "eox_black_marble",
  "nasa_blue_marble",
  "nasa_modis_terra_true_color",
  "nasa_viirs_snpp_true_color",
  "google_satellite",
  "google_hybrid",
  "gaode_satellite",
  "tianditu_satellite",
  "arcgis_topo",
  "arcgis_hillshade",
  "arcgis_hillshade_dark",
  "arcgis_light_gray",
  "arcgis_dark_gray",
  "arcgis_ocean",
  "opentopomap",
  "tianditu_terrain",
  "arcgis_street",
  "google_map",
  "gaode_map",
  "tianditu_vector",
  "tianditu_satellite_label",
  "tianditu_vector_label",
  "tianditu_terrain_label",
  "osm",
  "carto_light",
  "carto_dark",
] as const;

export const XYZ_BUILTIN_SOURCE_COUNT = XYZ_BUILTIN_SOURCE_IDS.length;
export const XYZ_LIVE_SOURCE_COUNT = XYZ_BUILTIN_SOURCE_IDS.filter(
  (id) => id !== "esri_wayback",
).length;

const BUILTIN_XYZ_SOURCE_LABELS: Readonly<Record<string, string>> = {
  esri_wayback: "Esri Wayback",
  arcgis_satellite: "Esri World Imagery",
  arcgissatellite: "Esri World Imagery",
  esri_satellite: "Esri World Imagery",
  esri: "Esri World Imagery",
  arcgis_topo: "Esri World Topo",
  arcgistopo: "Esri World Topo",
  esri_topo: "Esri World Topo",
  arcgis_hillshade: "Esri World Hillshade",
  arcgishillshade: "Esri World Hillshade",
  arcgis_hillshade_dark: "Esri World Hillshade Dark",
  arcgishillshadedark: "Esri World Hillshade Dark",
  arcgis_light_gray: "Esri Light Gray Canvas",
  arcgislightgray: "Esri Light Gray Canvas",
  arcgis_dark_gray: "Esri Dark Gray Canvas",
  arcgisdarkgray: "Esri Dark Gray Canvas",
  arcgis_ocean: "Esri World Ocean",
  arcgisocean: "Esri World Ocean",
  arcgis_street: "Esri World Street",
  arcgisstreet: "Esri World Street",
  esri_street: "Esri World Street",
  eox_sentinel2_2024: "EOX Sentinel-2 Cloudless",
  eox_sentinel2: "EOX Sentinel-2 Cloudless",
  s2cloudless: "EOX Sentinel-2 Cloudless",
  eox_black_marble: "EOX Black Marble",
  eoxblackmarble: "EOX Black Marble",
  nasa_blue_marble: "NASA Blue Marble",
  blue_marble: "NASA Blue Marble",
  nasa_modis_terra_true_color: "NASA MODIS Terra True Color",
  nasa_viirs_snpp_true_color: "NASA VIIRS Suomi NPP True Color",
  opentopomap: "OpenTopoMap",
  carto_light: "CARTO Positron",
  carto_dark: "CARTO Dark Matter",
  google_satellite: "Google Satellite",
  google_sat: "Google Satellite",
  google_hybrid: "Google Hybrid",
  google_map: "Google Map",
  gaode_satellite: "Gaode Satellite",
  gaode_map: "Gaode Map",
  tianditu_satellite: "Tianditu Imagery",
  tianditu_img: "Tianditu Imagery",
  tianditu_vector: "Tianditu Vector",
  tianditu_vec: "Tianditu Vector",
  tianditu_terrain: "Tianditu Terrain",
  tianditu_ter: "Tianditu Terrain",
  tianditu_satellite_label: "Tianditu Imagery Labels",
  tianditu_cia: "Tianditu Imagery Labels",
  tianditu_vector_label: "Tianditu Vector Labels",
  tianditu_cva: "Tianditu Vector Labels",
  tianditu_terrain_label: "Tianditu Terrain Labels",
  tianditu_cta: "Tianditu Terrain Labels",
  osm: "OpenStreetMap",
  osm_standard: "OpenStreetMap",
  openstreetmap: "OpenStreetMap",
  custom: "Custom XYZ",
  custom_xyz: "Custom XYZ",
  custom_tms: "Custom XYZ",
};

const KNOWN_HUMAN_XYZ_PROVIDER_PREFIXES = [
  "Esri Wayback",
  "Esri World Imagery",
  "Esri World Topo",
  "Esri World Hillshade Dark",
  "Esri World Hillshade",
  "Esri Light Gray Canvas",
  "Esri Dark Gray Canvas",
  "Esri World Ocean",
  "Esri World Street",
  "EOX Sentinel-2 Cloudless",
  "EOX Black Marble",
  "NASA Blue Marble",
  "NASA MODIS Terra True Color",
  "NASA VIIRS Suomi NPP True Color",
  "OpenTopoMap",
  "CARTO Positron",
  "CARTO Dark Matter",
  "Google Satellite",
  "Google Hybrid",
  "Google Map",
  "Gaode Satellite",
  "Gaode Map",
  "Tianditu Imagery Labels",
  "Tianditu Vector Labels",
  "Tianditu Terrain Labels",
  "Tianditu Imagery",
  "Tianditu Vector",
  "Tianditu Terrain",
  "OpenStreetMap",
  "Custom XYZ",
] as const;

export function inferHumanXyzProviderFromTitle(title: string | null | undefined): string | null {
  const trimmed = (title || "").trim();
  if (!trimmed) return null;
  const lower = trimmed.toLowerCase();
  for (const label of KNOWN_HUMAN_XYZ_PROVIDER_PREFIXES) {
    if (lower.startsWith(label.toLowerCase())) {
      return label;
    }
  }
  if (/^wayback\b/i.test(trimmed)) {
    return "Esri Wayback";
  }
  return null;
}

export function humanXyzSourceLabel(sourceKey: string | null | undefined): string {
  const raw = (sourceKey || "").trim();
  if (!raw) return "XYZ Tiles";
  const lower = raw.toLowerCase();
  if (lower.startsWith("wayback_") || lower === "esri_wayback") {
    return "Esri Wayback";
  }
  const innerMatch = raw.match(/^XYZ Tiles \(([^)]+)\)$/i);
  if (innerMatch) {
    return humanXyzSourceLabel(innerMatch[1]);
  }
  return BUILTIN_XYZ_SOURCE_LABELS[lower] ?? raw;
}

export function isGcj02PlannerSource(
  sourceKey: string,
  customUrl: string = "",
  coordSys?: string,
): boolean {
  const crs = (coordSys || "").trim().toLowerCase();
  if (crs === "gcj02") return true;
  if (crs === "wgs84") return false;
  const lower = sourceKey.trim().toLowerCase();
  if (
    lower === "gaode_satellite" ||
    lower === "gaodesatellite" ||
    lower === "gaode_sat" ||
    lower === "gaode" ||
    lower === "autonavi_satellite" ||
    lower === "amap_satellite" ||
    lower === "amap" ||
    lower === "gaode_map" ||
    lower === "gaodemap" ||
    lower === "gaode_vector" ||
    lower === "gaode_vec" ||
    lower === "autonavi_vector" ||
    lower === "amap_vector"
  ) {
    return true;
  }
  const urlLower = customUrl.trim().toLowerCase();
  if (
    urlLower.includes("autonavi.com") ||
    urlLower.includes("amap.com") ||
    urlLower.includes("qq.com") ||
    urlLower.includes("gtimg.com")
  ) {
    return true;
  }
  return false;
}

export function normalizeXyzTiffCompression(raw?: string | null): TiffCompression {
  const token = (raw || "").trim().toLowerCase();
  if (token === "lzw") return "lzw";
  if (token === "jpeg" || token === "jpeg_75" || token === "jpg") return "jpeg_75";
  return "deflate";
}

export function isNasaGibsDatedSource(sourceKey: string | null | undefined): boolean {
  const key = (sourceKey || "").trim().toLowerCase();
  return key === "nasa_modis_terra_true_color" || key === "nasa_viirs_snpp_true_color";
}

/**
 * Determine whether a planned XYZ export genuinely requires the optional
 * Native GIS (GDAL) runtime.
 *
 * Pure-Rust formats (`gtiff` in `EPSG:3857`, `png`, `jpg`, `vrt`, `zip`,
 * `raw_folder`, `pmtiles`, `mbtiles` without GCJ-02 rectification) run 100%
 * natively with ZERO Native GIS dependency.
 */
export function requiresNativeGisRuntime(params: {
  format: XyzExportFormat | string;
  outputCrs?: string | null;
  isGcj02Source: boolean;
  rectifyGcj02: boolean;
}): boolean {
  const fmt = String(params.format || "").trim().toLowerCase();
  if (fmt === "cog" || fmt === "envi") return true;
  const crs = String(params.outputCrs || "").trim().toUpperCase();
  if (crs && crs !== "EPSG:3857") return true;
  if (params.isGcj02Source && params.rectifyGcj02) return true;
  return false;
}

/**
 * Resolve ALL 10 XYZ export formats (`gtiff`, `cog`, `png`, `jpg`, `envi`,
 * `vrt`, `zip`, `raw_folder`, `pmtiles`, `mbtiles`), overlay compositing, and
 * GCJ-02 rectification onto the unified async `xyz_tile_task` engine.
 */
export function resolveNativeAsyncXyzExportFormat(
  toolOptions: XyzPlannerToolOptions,
  _customUrl: string = "",
): XyzExportFormat | null {
  const fmt = (toolOptions.xyzTileExportFormat || "gtiff").trim().toLowerCase();
  if (fmt === "pmtiles") return "pmtiles";
  if (fmt === "mbtiles") return "mbtiles";
  if (fmt === "zip") return "zip";
  if (fmt === "raw_folder" || fmt === "raw" || fmt === "folder") return "raw_folder";
  if (fmt === "vrt") return "vrt";

  if (!toolOptions.xyzTileStitchMosaic) {
    return "raw_folder";
  }

  if (fmt === "gtiff" || fmt === "geotiff" || fmt === "tif" || fmt === "tiff") return "gtiff";
  if (fmt === "cog") return "cog";
  if (fmt === "png") return "png";
  if (fmt === "jpg" || fmt === "jpeg") return "jpg";
  if (fmt === "envi") return "envi";
  return null;
}

function sanitizeOutputStem(raw: string): string {
  return raw
    .replace(/[^a-zA-Z0-9._-]+/g, "_")
    .replace(/^_+|_+$/g, "")
    .slice(0, 80);
}

/** Deterministic 8-hex-char FNV-1a fingerprint so distinct AOIs / custom URLs never collide. */
function shortContentFingerprint(parts: readonly string[]): string {
  let hash = 0x811c9dc5;
  for (const part of parts) {
    for (let i = 0; i < part.length; i += 1) {
      hash ^= part.charCodeAt(i);
      hash = Math.imul(hash, 0x01000193) >>> 0;
    }
    hash ^= 0x1f;
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash.toString(16).padStart(8, "0");
}

function formatZoomTag(zoomList: number[]): string {
  const sorted = Array.from(new Set(zoomList)).sort((a, b) => a - b);
  if (sorted.length === 0) return "Z13";
  if (sorted.length === 1) return `Z${sorted[0]}`;
  const isContiguous = sorted.every((z, idx) => idx === 0 || z === sorted[idx - 1] + 1);
  if (isContiguous) {
    return `Z${sorted[0]}-${sorted[sorted.length - 1]}`;
  }
  return sorted.map((z) => `Z${z}`).join(",");
}

export function planXyzTileAsyncSubmission(
  snapshots: readonly XyzPlannerSnapshot[],
  outputDir: string,
): XyzSubmitPlan {
  const cleanOut = outputDir.trim();
  if (!cleanOut || snapshots.length === 0) {
    return { mode: "legacy", reason: "empty_input" };
  }

  const specs: XyzTileTaskSpec[] = [];

  for (const snap of snapshots) {
    const nativeFormat = resolveNativeAsyncXyzExportFormat(
      snap.toolOptions,
      snap.isCustom ? snap.customUrl : "",
    );
    if (!nativeFormat) {
      return { mode: "legacy", reason: "format_requires_slice3" };
    }

    const parsedHeaders = snap.isCustom
      ? parseCustomTileHeadersText(snap.toolOptions.xyzTileCustomHeadersText || "")
      : { headers: {}, error: null };
    if (parsedHeaders.error) {
      return { mode: "legacy", reason: "invalid_custom_headers" };
    }
    const customHeaders =
      snap.isCustom && Object.keys(parsedHeaders.headers).length > 0
        ? parsedHeaders.headers
        : undefined;

    const bbox: [number, number, number, number] = [
      snap.aoi.west,
      snap.aoi.south,
      snap.aoi.east,
      snap.aoi.north,
    ];
    const zoomLevels = Array.from(
      new Set(snap.zoomList.filter((z) => typeof z === "number" && Number.isFinite(z))),
    ).sort((a, b) => a - b);
    if (zoomLevels.length === 0) {
      return { mode: "legacy", reason: "empty_zooms" };
    }
    const aoiGeojson =
      snap.toolOptions.xyzTileClipToAoi && snap.aoiGeometry ? snap.aoiGeometry : undefined;
    const maxQps =
      typeof snap.toolOptions.xyzTileMaxQps === "number" &&
      Number.isFinite(snap.toolOptions.xyzTileMaxQps) &&
      snap.toolOptions.xyzTileMaxQps > 0
        ? snap.toolOptions.xyzTileMaxQps
        : undefined;
    const resume = snap.toolOptions.xyzTileResume !== false;
    const isRasterMosaicFormat =
      nativeFormat === "gtiff" ||
      nativeFormat === "cog" ||
      nativeFormat === "png" ||
      nativeFormat === "jpg" ||
      nativeFormat === "envi";
    // Backend `XyzExportFormat::is_raster_mosaic()` enforces single-zoom grids for
    // stitched raster/VRT outputs (`gtiff`, `cog`, `png`, `jpg`, `envi`, `vrt`),
    // whereas container formats (`pmtiles`, `mbtiles`, `zip`, `raw_folder`) pack
    // multiple zoom levels into one archive. Split multi-zoom raster submissions
    // into one task per zoom level with distinct `*_z<Z>` output stems.
    const isSingleZoomRasterFormat = isRasterMosaicFormat || nativeFormat === "vrt";
    const zoomBatches: number[][] =
      isSingleZoomRasterFormat && zoomLevels.length > 1
        ? zoomLevels.map((z) => [z])
        : [zoomLevels];
    const isSplitByZoom = zoomBatches.length > 1;
    const compression: TiffCompression | undefined =
      nativeFormat === "gtiff" || nativeFormat === "cog"
        ? normalizeXyzTiffCompression(snap.toolOptions.xyzTileCompression)
        : undefined;
    const buildPyramids =
      nativeFormat === "gtiff" || nativeFormat === "cog"
        ? snap.toolOptions.xyzTileBuildPyramids !== false
        : false;
    const outputCrs = isRasterMosaicFormat
      ? (snap.toolOptions.xyzTileOutputCrs?.trim() || "EPSG:3857")
      : undefined;
    const rawOverlay = (snap.toolOptions.xyzTileOverlaySource || "").trim();
    const overlaySource =
      rawOverlay.length > 0 && rawOverlay.toLowerCase() !== "none" ? rawOverlay : null;
    const rawCoordSys = (snap.toolOptions.xyzTileCoordSys || "").trim().toLowerCase();
    const coordSysOverride: "wgs84" | "gcj02" | undefined =
      rawCoordSys === "wgs84" || rawCoordSys === "gcj02" ? rawCoordSys : undefined;
    const isGcj02 = isGcj02PlannerSource(
      snap.isCustom ? "custom" : snap.toolOptions.xyzTileSource,
      snap.isCustom ? snap.customUrl : "",
      snap.toolOptions.xyzTileCoordSys,
    );
    const rectifyGcj02 = isGcj02 ? snap.toolOptions.xyzTileRectifyGcj02 !== false : false;
    const gridSplitMaxPx =
      nativeFormat === "gtiff" &&
      typeof snap.toolOptions.xyzTileGridSplitMaxPx === "number" &&
      Number.isFinite(snap.toolOptions.xyzTileGridSplitMaxPx) &&
      snap.toolOptions.xyzTileGridSplitMaxPx >= 1024
        ? Math.round(snap.toolOptions.xyzTileGridSplitMaxPx)
        : null;
    const allowMissingTiles = Boolean(snap.toolOptions.xyzTileAllowMissingTiles);
    const rawGibsDate = (snap.toolOptions.xyzTileGibsDate || "").trim();
    const normalizedGibsDate =
      !snap.isWayback && !snap.isCustom && isNasaGibsDatedSource(snap.toolOptions.xyzTileSource)
        ? /^\d{4}-\d{2}-\d{2}$/.test(rawGibsDate)
          ? rawGibsDate
          : "default"
        : null;

    const bboxKey = bbox.map((v) => v.toFixed(6)).join(",");
    const aoiKey = aoiGeojson ? JSON.stringify(aoiGeojson) : "";
    const optionKey = [
      nativeFormat,
      compression ?? "",
      buildPyramids ? "pyr" : "nopyr",
      outputCrs ?? "",
      overlaySource ?? "",
      rectifyGcj02 ? "rectify" : "norectify",
      coordSysOverride ?? "",
      gridSplitMaxPx ? `split${gridSplitMaxPx}` : "",
      normalizedGibsDate ?? "",
    ].join("|");

    if (snap.isWayback) {
      if (snap.waybackPeriods.length === 0) {
        return { mode: "legacy", reason: "missing_wayback_periods" };
      }
      for (const period of snap.waybackPeriods) {
        const releaseStr = String(period.releaseNum).trim();
        const dateTag = (period.dateLabel || period.releaseDate || "").trim() || `r${releaseStr}`;
        for (const batchZooms of zoomBatches) {
          const batchZoomTag = formatZoomTag(batchZooms);
          const batchZoomKey = batchZooms.join(",");
          const zoomSuffix = isSplitByZoom ? `_z${batchZooms[0]}` : "";
          const fp = shortContentFingerprint([
            `wayback_${releaseStr}`,
            bboxKey,
            aoiKey,
            batchZoomKey,
            optionKey,
          ]);
          const baseStem = sanitizeOutputStem(`wayback_${dateTag}_${releaseStr}_${batchZoomTag}_${fp}`);
          const stem = zoomSuffix
            ? `${baseStem.slice(0, Math.max(1, 80 - zoomSuffix.length))}${zoomSuffix}`
            : baseStem;
          const displayName = `Esri Wayback ${dateTag} · ${batchZoomTag}`;
          specs.push({
            source_key: `wayback_${releaseStr}`,
            wayback_release: releaseStr,
            bbox,
            aoi_geojson: aoiGeojson ?? null,
            zoom_levels: batchZooms,
            export_format: nativeFormat,
            output_dir: cleanOut,
            output_name: stem,
            max_qps: maxQps ?? null,
            resume,
            display_name: displayName,
            ...(compression ? { compression } : {}),
            build_pyramids: buildPyramids,
            ...(outputCrs ? { output_crs: outputCrs } : {}),
            overlay_source: overlaySource,
            rectify_gcj02: false,
            grid_split_max_px: gridSplitMaxPx,
            allow_missing_tiles: allowMissingTiles,
            date: period.releaseDate || period.dateLabel || null,
          });
        }
      }
    } else {
      const sourceKey = snap.isCustom ? "custom_xyz" : snap.toolOptions.xyzTileSource;
      const sourceLabel = humanXyzSourceLabel(sourceKey);
      const customUrlTrimmed = snap.isCustom ? snap.customUrl.trim() : "";
      for (const batchZooms of zoomBatches) {
        const batchZoomTag = formatZoomTag(batchZooms);
        const batchZoomKey = batchZooms.join(",");
        const zoomSuffix = isSplitByZoom ? `_z${batchZooms[0]}` : "";
        const fp = shortContentFingerprint([
          sourceKey,
          customUrlTrimmed,
          bboxKey,
          aoiKey,
          batchZoomKey,
          optionKey,
        ]);
        const baseStem = sanitizeOutputStem(`${sourceKey}_${batchZoomTag}_${fp}`);
        const stem = zoomSuffix
          ? `${baseStem.slice(0, Math.max(1, 80 - zoomSuffix.length))}${zoomSuffix}`
          : baseStem;
        specs.push({
          source_key: sourceKey,
          custom_url_template: snap.isCustom ? customUrlTrimmed : null,
          bbox,
          aoi_geojson: aoiGeojson ?? null,
          zoom_levels: batchZooms,
          export_format: nativeFormat,
          output_dir: cleanOut,
          output_name: stem,
          max_qps: maxQps ?? null,
          resume,
          custom_headers: customHeaders ?? null,
          display_name:
            normalizedGibsDate && normalizedGibsDate !== "default"
              ? `${sourceLabel} (${normalizedGibsDate}) · ${batchZoomTag}`
              : `${sourceLabel} · ${batchZoomTag}`,
          ...(compression ? { compression } : {}),
          build_pyramids: buildPyramids,
          ...(outputCrs ? { output_crs: outputCrs } : {}),
          overlay_source: overlaySource,
          rectify_gcj02: rectifyGcj02,
          ...(coordSysOverride ? { coord_sys_override: coordSysOverride } : {}),
          grid_split_max_px: gridSplitMaxPx,
          allow_missing_tiles: allowMissingTiles,
          date: normalizedGibsDate,
        });
      }
    }
  }

  return specs.length > 0
    ? { mode: "async", specs }
    : { mode: "legacy", reason: "no_specs" };
}
