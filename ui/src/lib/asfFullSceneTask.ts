import type { SceneRow } from "./bridge.ts";
import type { DesktopAsfFullSceneTaskItem } from "./desktopShellBridge.ts";

export const SWOT_L2_HYDROLOGY_RESOURCE_ID = "science.swot.l2-hr.hydrology.v1";

const CONTINENTAL_PASS_SPAN_DEG = 8;

export function isSwotSceneRow(scene: Pick<SceneRow, "dataset" | "scene_id" | "file_name" | "native_metadata"> | null | undefined): boolean {
  if (!scene) return false;
  const metadata = (scene.native_metadata ?? {}) as Record<string, unknown>;
  const text = (value: unknown) => (typeof value === "string" ? value.trim() : "");
  const fileName = text(scene.file_name) || text(metadata.file_name) || text(metadata.name) || text(scene.scene_id);
  const ds = text(scene.dataset).toLowerCase();
  const resId = text(metadata.resource_id).toLowerCase();
  return (
    ds === SWOT_L2_HYDROLOGY_RESOURCE_ID ||
    ds === "swot_l2_hydrology" ||
    resId === SWOT_L2_HYDROLOGY_RESOURCE_ID ||
    resId === "swot_l2_hydrology" ||
    /^SWOT_L2_HR_/i.test(fileName)
  );
}

function minimalLonSpanDegrees(longitudes: readonly number[]): number | null {
  const normalized: number[] = [];
  for (const lon of longitudes) {
    if (!Number.isFinite(lon)) continue;
    const wrapped = ((lon % 360) + 360) % 360;
    normalized.push(wrapped);
  }
  if (normalized.length === 0) return null;
  if (normalized.length === 1) return 0;
  normalized.sort((a, b) => a - b);
  let maxGap = 0;
  for (let i = 1; i < normalized.length; i += 1) {
    const gap = normalized[i]! - normalized[i - 1]!;
    if (gap > maxGap) maxGap = gap;
  }
  const wrapGap = normalized[0]! + 360 - normalized[normalized.length - 1]!;
  if (wrapGap > maxGap) maxGap = wrapGap;
  return Math.max(0, 360 - maxGap);
}

function bboxSpanDegrees(bbox: unknown): { latSpan: number; lonSpan: number } | null {
  let west: number;
  let south: number;
  let east: number;
  let north: number;
  if (
    Array.isArray(bbox) &&
    bbox.length === 4 &&
    bbox.every((v) => typeof v === "number" && Number.isFinite(v))
  ) {
    [west, south, east, north] = bbox as [number, number, number, number];
  } else if (bbox && typeof bbox === "object") {
    const rec = bbox as Record<string, unknown>;
    if (
      typeof rec.west !== "number" ||
      typeof rec.south !== "number" ||
      typeof rec.east !== "number" ||
      typeof rec.north !== "number" ||
      !Number.isFinite(rec.west) ||
      !Number.isFinite(rec.south) ||
      !Number.isFinite(rec.east) ||
      !Number.isFinite(rec.north)
    ) {
      return null;
    }
    west = rec.west;
    south = rec.south;
    east = rec.east;
    north = rec.north;
  } else {
    return null;
  }
  const lonSpan = west > east ? east + 360 - west : east - west;
  return {
    lonSpan: Math.min(360, Math.max(0, lonSpan)),
    latSpan: Math.abs(north - south),
  };
}

function geojsonSpanDegrees(geojson: unknown): { latSpan: number; lonSpan: number } | null {
  const geom = geojson as { type?: string; coordinates?: unknown } | null | undefined;
  if (!geom || !Array.isArray(geom.coordinates)) return null;
  const longitudes: number[] = [];
  let minLat = Infinity;
  let maxLat = -Infinity;
  const walk = (node: unknown) => {
    if (!Array.isArray(node) || node.length === 0) return;
    if (typeof node[0] === "number" && typeof node[1] === "number") {
      if (Number.isFinite(node[0]) && Number.isFinite(node[1])) {
        longitudes.push(node[0]);
        minLat = Math.min(minLat, node[1]);
        maxLat = Math.max(maxLat, node[1]);
      }
      return;
    }
    for (const child of node) walk(child);
  };
  walk(geom.coordinates);
  const lonSpan = minimalLonSpanDegrees(longitudes);
  if (lonSpan === null || !Number.isFinite(minLat)) return null;
  return { lonSpan, latSpan: maxLat - minLat };
}

function footprintSpanDegrees(
  scene: Pick<SceneRow, "footprint_bbox" | "footprint_geojson">,
): { latSpan: number; lonSpan: number } | null {
  const bboxSpan = bboxSpanDegrees(scene.footprint_bbox);
  if (bboxSpan) {
    // Some serializers normalize antimeridian-crossing bboxes into [-179.5, 179.5]
    // (naive span ~359°). When polygon coordinates exist, prefer their minimal
    // circular longitude arc span so compact cross-180° tiles stay accurate.
    if (bboxSpan.lonSpan > 180) {
      const geomSpan = geojsonSpanDegrees(scene.footprint_geojson);
      if (geomSpan) return geomSpan;
    }
    return bboxSpan;
  }
  return geojsonSpanDegrees(scene.footprint_geojson);
}

export function isSwotPassVectorProduct(
  scene: Pick<SceneRow, "dataset" | "scene_id" | "file_name" | "native_metadata"> | null | undefined,
): boolean {
  if (!scene || !isSwotSceneRow(scene)) return false;
  const metadata = (scene!.native_metadata ?? {}) as Record<string, unknown>;
  const text = (value: unknown) => (typeof value === "string" ? value.trim() : "");
  const subproduct = text(metadata.subproduct).toLowerCase();
  const fileName = text(scene!.file_name) || text(metadata.file_name) || text(scene!.scene_id);
  return (
    metadata.is_continental_pass === true ||
    subproduct === "lakesp" ||
    subproduct === "riversp" ||
    /^SWOT_L2_HR_(?:LakeSP|RiverSP)_/i.test(fileName)
  );
}

export function isSwotRasterProduct(
  scene: Pick<SceneRow, "dataset" | "scene_id" | "file_name" | "native_metadata"> | null | undefined,
): boolean {
  if (!scene || !isSwotSceneRow(scene)) return false;
  if (isSwotPassVectorProduct(scene)) return false;
  const metadata = (scene!.native_metadata ?? {}) as Record<string, unknown>;
  const text = (value: unknown) => (typeof value === "string" ? value.trim() : "");
  const subproduct = text(metadata.subproduct).toLowerCase();
  const fileName = text(scene!.file_name) || text(metadata.file_name) || text(scene!.scene_id);
  return (
    subproduct === "raster" ||
    /^SWOT_L2_HR_Raster_/i.test(fileName) ||
    text(metadata.resolution).length > 0
  );
}

/**
 * NASA PO.DAAC SWOT L2 browse PNGs are opaque white-background Matplotlib
 * elevation charts (not georeferenced raster quicklooks). They must NEVER be
 * draped onto MapLibre as an image overlay and instead open in a Lightbox modal.
 */
export function isNonGeoreferencedChartPreview(
  scene: Pick<SceneRow, "dataset" | "scene_id" | "file_name" | "native_metadata"> | null | undefined,
): boolean {
  return isSwotSceneRow(scene);
}

export type SwotScaleKind = "tile_128km" | "continental_pass_vector";

export function swotScaleKind(
  scene: Pick<SceneRow, "dataset" | "scene_id" | "file_name" | "native_metadata"> | null | undefined,
): SwotScaleKind | null {
  if (isSwotPassVectorProduct(scene)) return "continental_pass_vector";
  if (isSwotRasterProduct(scene)) return "tile_128km";
  return null;
}

/**
 * Returns true when a SWOT footprint spans >6° in latitude or longitude or
 * belongs to a LakeSP/RiverSP continental-pass vector product. Used to render
 * subtle dashed outlines and prevent jarring zoom-outs over an active AOI.
 */
export function isContinentalPassSpan(
  scene: Pick<SceneRow, "dataset" | "scene_id" | "file_name" | "native_metadata" | "footprint_bbox" | "footprint_geojson"> | null | undefined,
): boolean {
  if (!scene || !isSwotSceneRow(scene)) return false;
  if (isSwotPassVectorProduct(scene)) return true;
  if (isContinentalPassSwotFootprint(scene)) return true;
  const span = footprintSpanDegrees(scene);
  return Boolean(span && (span.latSpan > 6 || span.lonSpan > 6));
}

/**
 * SWOT LakeSP / RiverSP granules are continent-pass products whose PO.DAAC CMR
 * metadata ships only a coarse axis-aligned BoundingRectangle spanning 40–60°+
 * latitude (no narrow swath GPolygons). Rendering hundreds of those rectangles
 * simultaneously floods the map with unreadable cyan stripes. Compact SWOT
 * Raster tiles (~1.3° × 1.3° rotated GPolygons) always remain visible.
 *
 * Also returns true for rare Raster granules where PO.DAAC CMR ships 0
 * GPolygons and a bogus whole-world [-180,-90,180,90] BoundingRectangle so the
 * map does not paint a planet-covering box.
 */
export function isContinentalPassSwotFootprint(
  scene: Pick<SceneRow, "dataset" | "scene_id" | "file_name" | "native_metadata" | "footprint_bbox" | "footprint_geojson"> | null | undefined,
): boolean {
  if (!scene || !isSwotSceneRow(scene)) return false;
  const metadata = (scene!.native_metadata ?? {}) as Record<string, unknown>;
  const text = (value: unknown) => (typeof value === "string" ? value.trim() : "");
  const isPassVectorProduct = isSwotPassVectorProduct(scene);
  const geomSource = text(metadata.geometry_source).toLowerCase();
  const span = footprintSpanDegrees(scene!);
  if (!span) return isPassVectorProduct;
  if (span.latSpan >= CONTINENTAL_PASS_SPAN_DEG || span.lonSpan >= CONTINENTAL_PASS_SPAN_DEG) {
    return isPassVectorProduct || geomSource !== "gpolygon";
  }
  return false;
}

/**
 * Count actual LakeSP / RiverSP continental-pass footprints hidden by default
 * in the current result set. Excludes Raster tiles even if CMR shipped a bogus
 * whole-world fallback BoundingRectangle, so the continental-pass hint banner
 * never contradicts visible compact Raster tiles.
 */
export function countHiddenContinentalPassSwotFootprints(
  scenes: ReadonlyArray<Pick<SceneRow, "dataset" | "scene_id" | "file_name" | "native_metadata" | "footprint_bbox" | "footprint_geojson">>,
): number {
  let count = 0;
  for (const scene of scenes) {
    if (isSwotPassVectorProduct(scene) && isContinentalPassSwotFootprint(scene)) {
      count += 1;
    }
  }
  return count;
}

export function asfFullSceneTaskItemFromScene(
  scene: SceneRow,
): DesktopAsfFullSceneTaskItem | null {
  const downloadUrl = typeof scene.download_url === "string" ? scene.download_url.trim() : "";
  if (!downloadUrl) return null;
  let fileName = "";
  try {
    fileName = new URL(downloadUrl).pathname.split("/").filter(Boolean).pop() ?? "";
  } catch {
    return null;
  }
  if (!fileName) return null;
  const metadata = (scene.native_metadata ?? {}) as Record<string, unknown>;
  const text = (value: unknown) => typeof value === "string" ? value.trim() : "";
  const isSwot = isSwotSceneRow(scene);
  const productType =
    text(metadata.product_level) ||
    text(metadata.product_type) ||
    text(metadata.subproduct) ||
    text(scene.product_type).replace(/^NISAR_/i, "");
  const releaseTier =
    text(metadata.release_tier) ||
    text(metadata.tier).toLowerCase() ||
    (isSwot ? "D" : "");
  const shortName =
    text(metadata.short_name) ||
    text(metadata.collection_short_name) ||
    text(metadata.collection);
  const collectionConceptId = text(metadata.collection_concept_id);
  const rawSize = scene.file_size_remote;
  const fileSize =
    isSwot && (rawSize === null || rawSize === undefined || rawSize === 0)
      ? 0
      : rawSize;
  const sizeValid = isSwot
    ? typeof fileSize === "number" && Number.isSafeInteger(fileSize) && fileSize >= 0
    : typeof fileSize === "number" && Number.isSafeInteger(fileSize) && fileSize > 0;
  if (!productType || !releaseTier || !shortName || !sizeValid) {
    return null;
  }
  const fileSizeBytes = fileSize as number;
  const checksumAlgorithm = text(metadata.checksum_algorithm).toLowerCase();
  const checksumValue = text(metadata.checksum_value).toLowerCase();
  const checksumValid =
    /^(md5|sha1|sha256|sha512)$/.test(checksumAlgorithm) &&
    checksumValue.length > 0 &&
    /^[0-9a-f]+$/.test(checksumValue);
  return {
    item_id: scene.scene_id,
    download_url: downloadUrl,
    file_name: fileName,
    file_size_bytes: fileSizeBytes,
    acquisition_datetime: scene.acquisition_datetime || null,
    footprint_geojson: scene.footprint_geojson ?? null,
    product_type: productType,
    release_tier: releaseTier,
    short_name: shortName,
    collection_concept_id: collectionConceptId || null,
    checksum_algorithm: checksumValid ? checksumAlgorithm : null,
    checksum_value: checksumValid ? checksumValue : null,
  };
}
