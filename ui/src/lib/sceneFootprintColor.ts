import type { SceneRow } from "./bridge.ts";

export const MAP_ASC_COLOR = "#2563eb";
export const MAP_DESC_COLOR = "#f97316";
export const MAP_GENERAL_FOOTPRINT_COLOR = "#22d3ee";
export const MAP_OPTICAL_FOOTPRINT_COLOR = "#8b5cf6";

export function isOpticalScene(scene: SceneRow): boolean {
  const dataset = String(scene.dataset ?? "").trim().toLowerCase();
  const provider = String(scene.provider ?? "").trim().toLowerCase();
  const productType = String(scene.product_type ?? "").trim().toUpperCase();
  const family = String(scene.product_family ?? "").trim().toLowerCase();
  const platform = String(scene.platform ?? "").trim().toLowerCase();
  const nativeLogical = String(
    (scene.native_metadata as Record<string, unknown> | undefined)?.logical_dataset ?? "",
  ).trim().toLowerCase();
  return dataset.startsWith("optical.")
    || nativeLogical.startsWith("optical.")
    || family.startsWith("optical")
    || /(^|[^a-z])(hls|landsat|sentinel-2|modis)([^a-z]|$)/.test(dataset)
    || /^(landsat|sentinel-2|hls)/.test(platform)
    || platform === "terra" || platform === "aqua"
    || provider === "copernicus.dataspace.odata"
    || provider === "element84.earth-search"
    || provider === "usgs.eros.m2m"
    || (provider === "microsoft.planetary-computer"
      && (dataset.includes("landsat") || dataset.includes("sentinel-2") || productType.startsWith("S2MSI")));
}

export function orbitDirectionColor(value: string | null | undefined): string {
  const upper = (value || "").toUpperCase();
  if (upper === "ASCENDING" || upper === "A") return MAP_ASC_COLOR;
  if (upper === "DESCENDING" || upper === "D") return MAP_DESC_COLOR;
  return MAP_GENERAL_FOOTPRINT_COLOR;
}

export function sceneFootprintColor(scene: SceneRow): string {
  return isOpticalScene(scene)
    ? MAP_OPTICAL_FOOTPRINT_COLOR
    : orbitDirectionColor(scene.orbit_direction);
}
