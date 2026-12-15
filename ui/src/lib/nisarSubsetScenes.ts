import type { SceneRow } from "./bridge.ts";
import type { DesktopNisarSubsetSceneSourceV2 } from "./desktopShellBridge.ts";

function metadataText(scene: SceneRow, key: string): string {
  const metadata = (scene.native_metadata ?? {}) as Record<string, unknown>;
  const direct = metadata[key];
  if (typeof direct === "string" && direct.trim()) return direct.trim();
  const properties = metadata.properties;
  if (typeof properties === "object" && properties !== null && !Array.isArray(properties)) {
    const nested = (properties as Record<string, unknown>)[key];
    if (typeof nested === "string" && nested.trim()) return nested.trim();
  }
  return "";
}

function subsetDownloadUrl(scene: SceneRow): string {
  const metadata = (scene.native_metadata ?? {}) as Record<string, unknown>;
  const candidates = [
    scene.download_url,
    metadata.download_url,
    metadata.href,
    metadata.data_url,
  ];
  for (const candidate of candidates) {
    if (typeof candidate === "string" && /^https:\/\//.test(candidate.trim())) {
      return candidate.trim();
    }
  }
  for (const asset of scene.assets ?? []) {
    const url = typeof asset?.url === "string" ? asset.url.trim() : "";
    if (url.startsWith("https://") && /\.h5(?:$|[?#])/i.test(url)) return url;
  }
  return "";
}

export function nisarSubsetSceneSourceFromScene(
  scene: SceneRow,
): DesktopNisarSubsetSceneSourceV2 | null {
  const downloadUrl = subsetDownloadUrl(scene);
  if (!downloadUrl) return null;
  let fileName = "";
  try {
    fileName = new URL(downloadUrl).pathname.split("/").filter(Boolean).pop() ?? "";
  } catch {
    return null;
  }
  const fileSize = scene.file_size_remote;
  const productType =
    metadataText(scene, "product_level") ||
    metadataText(scene, "product_type") ||
    scene.product_type.replace(/^NISAR_/i, "");
  const releaseTier = metadataText(scene, "release_tier") || metadataText(scene, "tier");
  const shortName = metadataText(scene, "short_name") || metadataText(scene, "collection_short_name");
  const frequencyA = metadataText(scene, "frequency_a_polarization");
  const crid = metadataText(scene, "crid") || fileName.split("_").find((part) => /^P\d{5}$/.test(part)) || "";
  if (
    !fileName.endsWith(".h5")
    || typeof fileSize !== "number"
    || !Number.isSafeInteger(fileSize)
    || fileSize <= 0
    || productType !== "RSLC"
    || !releaseTier
    || !shortName
    || !frequencyA
    || !crid
  ) {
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
    release_tier: releaseTier.toLowerCase(),
    short_name: shortName,
    collection_concept_id: metadataText(scene, "collection_concept_id") || null,
    crid,
    product_specification_version: metadataText(scene, "product_specification_version") || null,
    frequency_a_polarization: frequencyA,
    frequency_b_polarization: metadataText(scene, "frequency_b_polarization") || null,
    checksum_algorithm: null,
    checksum_value: null,
  };
}
