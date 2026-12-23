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

function footprintSpanDegrees(scene: Pick<SceneRow, "footprint_bbox" | "footprint_geojson">): { latSpan: number; lonSpan: number } | null {
  const bbox = scene.footprint_bbox;
  if (
    Array.isArray(bbox) &&
    bbox.length === 4 &&
    bbox.every((v) => typeof v === "number" && Number.isFinite(v))
  ) {
    return {
      lonSpan: Math.abs(bbox[2]! - bbox[0]!),
      latSpan: Math.abs(bbox[3]! - bbox[1]!),
    };
  }
  const geom = scene.footprint_geojson as { type?: string; coordinates?: unknown } | null | undefined;
  if (!geom || !Array.isArray(geom.coordinates)) return null;
  let minLon = Infinity;
  let maxLon = -Infinity;
  let minLat = Infinity;
  let maxLat = -Infinity;
  const walk = (node: unknown) => {
    if (!Array.isArray(node) || node.length === 0) return;
    if (typeof node[0] === "number" && typeof node[1] === "number") {
      if (Number.isFinite(node[0]) && Number.isFinite(node[1])) {
        minLon = Math.min(minLon, node[0]);
        maxLon = Math.max(maxLon, node[0]);
        minLat = Math.min(minLat, node[1]);
        maxLat = Math.max(maxLat, node[1]);
      }
      return;
    }
    for (const child of node) walk(child);
  };
  walk(geom.coordinates);
  if (!Number.isFinite(minLon) || !Number.isFinite(minLat)) return null;
  return { lonSpan: maxLon - minLon, latSpan: maxLat - minLat };
}

/**
 * SWOT LakeSP / RiverSP granules are continent-pass products whose PO.DAAC CMR
 * metadata ships only a coarse axis-aligned BoundingRectangle spanning 40–60°+
 * latitude (no narrow swath GPolygons). Rendering hundreds of those rectangles
 * simultaneously floods the map with unreadable cyan stripes. Compact SWOT
 * Raster tiles (~1.3° × 1.3° rotated GPolygons) always remain visible.
 */
export function isContinentalPassSwotFootprint(
  scene: Pick<SceneRow, "dataset" | "scene_id" | "file_name" | "native_metadata" | "footprint_bbox" | "footprint_geojson"> | null | undefined,
): boolean {
  if (!isSwotSceneRow(scene)) return false;
  const metadata = (scene!.native_metadata ?? {}) as Record<string, unknown>;
  const text = (value: unknown) => (typeof value === "string" ? value.trim() : "");
  const subproduct = text(metadata.subproduct).toLowerCase();
  const fileName = text(scene!.file_name) || text(metadata.file_name) || text(scene!.scene_id);
  const isPassVectorProduct =
    metadata.is_continental_pass === true ||
    subproduct === "lakesp" ||
    subproduct === "riversp" ||
    /^SWOT_L2_HR_(?:LakeSP|RiverSP)_/i.test(fileName);
  const geomSource = text(metadata.geometry_source).toLowerCase();
  const span = footprintSpanDegrees(scene!);
  if (!span) return isPassVectorProduct;
  if (span.latSpan >= CONTINENTAL_PASS_SPAN_DEG || span.lonSpan >= CONTINENTAL_PASS_SPAN_DEG) {
    return isPassVectorProduct || geomSource !== "gpolygon";
  }
  return false;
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
