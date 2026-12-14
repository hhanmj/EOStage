import type { SceneRow } from "./bridge.ts";
import type { DesktopAsfFullSceneTaskItem } from "./desktopShellBridge.ts";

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
  const productType =
    text(metadata.product_level) ||
    text(metadata.product_type) ||
    text(scene.product_type).replace(/^NISAR_/i, "");
  const releaseTier = text(metadata.release_tier) || text(metadata.tier).toLowerCase();
  const shortName = text(metadata.short_name) || text(metadata.collection_short_name);
  const collectionConceptId = text(metadata.collection_concept_id);
  const fileSize = scene.file_size_remote;
  if (!productType || !releaseTier || !shortName || typeof fileSize !== "number" || !Number.isSafeInteger(fileSize) || fileSize <= 0) {
    return null;
  }
  return {
    item_id: scene.scene_id,
    download_url: downloadUrl,
    file_name: fileName,
    file_size_bytes: fileSize,
    acquisition_datetime: scene.acquisition_datetime || null,
    footprint_geojson: scene.footprint_geojson ?? null,
    product_type: productType,
    release_tier: releaseTier,
    short_name: shortName,
    collection_concept_id: collectionConceptId || null,
  };
}
