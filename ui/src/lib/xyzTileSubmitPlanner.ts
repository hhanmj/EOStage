/**
 * Pure planner translating DesktopWorkbench `FrozenXyzSnapshot` confirmation state
 * into Slice 1 native async `XyzTileTaskSpec[]` requests (or `legacy` fallback for
 * Slice 3 mosaic / ZIP formats).
 */

import type { XyzExportFormat, XyzTileTaskSpec } from "./xyzTileProgressStore.ts";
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
  "OpenTopoMap",
  "CARTO Positron",
  "CARTO Dark Matter",
  "Google Satellite",
  "Google Hybrid",
  "Google Map",
  "Gaode Satellite",
  "Gaode Map",
  "Tianditu Imagery",
  "Tianditu Vector",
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

function isGcj02PlannerSource(
  sourceKey: string,
  customUrl: string,
  coordSys?: string,
): boolean {
  const crs = (coordSys || "").trim().toLowerCase();
  if (crs === "gcj02") return true;
  const lower = sourceKey.trim().toLowerCase();
  if (
    lower === "gaode_satellite" ||
    lower === "gaodesatellite" ||
    lower === "gaode_map" ||
    lower === "gaodemap"
  ) {
    return true;
  }
  const urlLower = customUrl.trim().toLowerCase();
  // Keep URLs matching backend GCJ-02 auto-detection on legacy even when coordSys === "wgs84"
  // so explicit `custom|wgs84` overrides are never silently re-interpreted as GCJ-02.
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

/**
 * Resolve whether a snapshot's export settings map cleanly to the Slice 1 native
 * streaming async engine (`pmtiles`, `mbtiles`, `raw_folder`), or must fall back
 * to the legacy path (`gtiff` / `cog` / `vrt` / `zip` / overlay / GCJ-02 pixel warp).
 */
export function resolveNativeAsyncXyzExportFormat(
  toolOptions: XyzPlannerToolOptions,
  customUrl: string = "",
): XyzExportFormat | null {
  const fmt = (toolOptions.xyzTileExportFormat || "").trim().toLowerCase();
  // Road/label overlay compositing requires pixel blending (Slice 3 mosaic path).
  const hasOverlay =
    typeof toolOptions.xyzTileOverlaySource === "string" &&
    toolOptions.xyzTileOverlaySource.trim().length > 0 &&
    toolOptions.xyzTileOverlaySource.trim().toLowerCase() !== "none";
  if (hasOverlay) {
    return null;
  }
  // GCJ-02 sources require pixel-level WGS84 rectification (Slice 3).
  if (isGcj02PlannerSource(toolOptions.xyzTileSource, customUrl, toolOptions.xyzTileCoordSys)) {
    return null;
  }
  if (fmt === "pmtiles") return "pmtiles";
  if (fmt === "mbtiles") return "mbtiles";
  if (fmt === "zip" || fmt === "vrt" || fmt === "envi") return null;
  // Unstitched GeoTIFF/COG promises .pgw/.jgw/.prj world files & .vrt sidecars (Slice 3).
  if (!toolOptions.xyzTileStitchMosaic) {
    if (fmt === "gtiff" || fmt === "geotiff" || fmt === "tif" || fmt === "tiff" || fmt === "cog") {
      return null;
    }
    return "raw_folder";
  }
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
    const zoomTag = formatZoomTag(zoomLevels);
    const aoiGeojson =
      snap.toolOptions.xyzTileClipToAoi && snap.aoiGeometry ? snap.aoiGeometry : undefined;
    const maxQps =
      typeof snap.toolOptions.xyzTileMaxQps === "number" &&
      Number.isFinite(snap.toolOptions.xyzTileMaxQps) &&
      snap.toolOptions.xyzTileMaxQps > 0
        ? snap.toolOptions.xyzTileMaxQps
        : undefined;
    const resume = snap.toolOptions.xyzTileResume !== false;

    const bboxKey = bbox.map((v) => v.toFixed(6)).join(",");
    const aoiKey = aoiGeojson ? JSON.stringify(aoiGeojson) : "";
    const zoomKey = zoomLevels.join(",");

    if (snap.isWayback) {
      if (snap.waybackPeriods.length === 0) {
        return { mode: "legacy", reason: "missing_wayback_periods" };
      }
      for (const period of snap.waybackPeriods) {
        const releaseStr = String(period.releaseNum).trim();
        const dateTag = (period.dateLabel || period.releaseDate || "").trim() || `r${releaseStr}`;
        const fp = shortContentFingerprint([`wayback_${releaseStr}`, bboxKey, aoiKey, zoomKey]);
        const stem = sanitizeOutputStem(`wayback_${dateTag}_${releaseStr}_${zoomTag}_${fp}`);
        const displayName = `Esri Wayback ${dateTag} · ${zoomTag}`;
        specs.push({
          source_key: `wayback_${releaseStr}`,
          wayback_release: releaseStr,
          bbox,
          aoi_geojson: aoiGeojson ?? null,
          zoom_levels: zoomLevels,
          export_format: nativeFormat,
          output_dir: cleanOut,
          output_name: stem,
          max_qps: maxQps ?? null,
          resume,
          display_name: displayName,
        });
      }
    } else {
      const sourceKey = snap.isCustom ? "custom_xyz" : snap.toolOptions.xyzTileSource;
      const sourceLabel = humanXyzSourceLabel(sourceKey);
      const customUrlTrimmed = snap.isCustom ? snap.customUrl.trim() : "";
      const fp = shortContentFingerprint([sourceKey, customUrlTrimmed, bboxKey, aoiKey, zoomKey]);
      const stem = sanitizeOutputStem(`${sourceKey}_${zoomTag}_${fp}`);
      specs.push({
        source_key: sourceKey,
        custom_url_template: snap.isCustom ? customUrlTrimmed : null,
        bbox,
        aoi_geojson: aoiGeojson ?? null,
        zoom_levels: zoomLevels,
        export_format: nativeFormat,
        output_dir: cleanOut,
        output_name: stem,
        max_qps: maxQps ?? null,
        resume,
        custom_headers: customHeaders ?? null,
        display_name: `${sourceLabel} · ${zoomTag}`,
      });
    }
  }

  return specs.length > 0
    ? { mode: "async", specs }
    : { mode: "legacy", reason: "no_specs" };
}
