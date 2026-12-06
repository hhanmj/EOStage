export const PLACE_NAME_LABELS_URL =
  "https://server.arcgisonline.com/ArcGIS/rest/services/Reference/World_Boundaries_and_Places/MapServer/tile/{z}/{y}/{x}";
export const PLACE_NAME_LABELS_ATTRIBUTION = "Esri";

/** Google Hybrid already embeds place names; every other reviewed basemap gets one clean reference layer. */
export function placeNameLabelsEnabled(basemapKey: string): boolean {
  return basemapKey !== "googleHybrid";
}
