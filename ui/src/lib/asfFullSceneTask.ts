import type { SceneRow } from "./bridge.ts";
import type { DesktopAsfFullSceneTaskItem } from "./desktopShellBridge.ts";

export const SWOT_L2_HYDROLOGY_RESOURCE_ID = "science.swot.l2-hr.hydrology.v1";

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
  const isSwot =
    scene.dataset === SWOT_L2_HYDROLOGY_RESOURCE_ID ||
    text(metadata.resource_id) === SWOT_L2_HYDROLOGY_RESOURCE_ID ||
    /^SWOT_L2_HR_/i.test(fileName);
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
