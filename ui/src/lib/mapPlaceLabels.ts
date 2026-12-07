import { MAP_ANNOTATION_PROVIDERS } from "./mapAnnotationProviders.ts";
import { effectiveTiandituToken } from "./mapRuntimeCredentials.ts";

const imageLabels = MAP_ANNOTATION_PROVIDERS.find((provider) => provider.key === "tiandituImageLabels")!;
if (!imageLabels) throw new Error("TIANDITU_IMAGE_LABELS_REQUIRED");

export const PLACE_NAME_LABELS_ATTRIBUTION = imageLabels.attribution;

/** Use the same built-in Chinese WMTS labels in Leaflet and MapLibre. */
export function placeNameLabelTiles(tiandituToken?: string | null): string[] {
  const template = imageLabels.tile_url_template.replaceAll(
    "{token}",
    encodeURIComponent(effectiveTiandituToken(tiandituToken)),
  );
  return imageLabels.subdomains.map((subdomain) => template.replaceAll("{s}", subdomain));
}

/** Google Hybrid already embeds labels; every other basemap gets the Chinese reference layer. */
export function placeNameLabelsEnabled(basemapKey: string): boolean {
  return basemapKey !== "googleHybrid";
}
