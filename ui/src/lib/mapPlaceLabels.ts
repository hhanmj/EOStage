import { MAP_ANNOTATION_PROVIDERS, type MapAnnotationProviderDefinition, type MapAnnotationProviderKey } from "./mapAnnotationProviders.ts";
import { effectiveTiandituToken } from "./mapRuntimeCredentials.ts";

export type PlaceLabelMode = "off" | "image" | "vector" | "terrain";
export type ActivePlaceLabelMode = Exclude<PlaceLabelMode, "off">;

const ANNOTATION_KEY_BY_MODE: Record<ActivePlaceLabelMode, MapAnnotationProviderKey> = {
  image: "tiandituImageLabels",
  vector: "tiandituVectorLabels",
  terrain: "tiandituTerrainLabels",
};

const imageLabels = MAP_ANNOTATION_PROVIDERS.find((provider) => provider.key === "tiandituImageLabels")!;
if (!imageLabels) throw new Error("TIANDITU_IMAGE_LABELS_REQUIRED");

export const PLACE_NAME_LABELS_ATTRIBUTION = imageLabels.attribution;

export function placeNameLabelProvider(mode: ActivePlaceLabelMode = "image"): MapAnnotationProviderDefinition {
  const key = ANNOTATION_KEY_BY_MODE[mode];
  const provider = MAP_ANNOTATION_PROVIDERS.find((candidate) => candidate.key === key);
  if (!provider) throw new Error(`TIANDITU_ANNOTATION_PROVIDER_REQUIRED:${key}`);
  return provider;
}

/** Use the same built-in Chinese WMTS labels in Leaflet and MapLibre across cia/cva/cta. */
export function placeNameLabelTiles(
  tiandituToken?: string | null,
  mode: ActivePlaceLabelMode = "image",
): string[] {
  const provider = placeNameLabelProvider(mode);
  const template = provider.tile_url_template.replaceAll(
    "{token}",
    encodeURIComponent(effectiveTiandituToken(tiandituToken)),
  );
  return provider.subdomains.map((subdomain) => template.replaceAll("{s}", subdomain));
}

export function worldBoundaryProvider(): MapAnnotationProviderDefinition {
  const provider = MAP_ANNOTATION_PROVIDERS.find(
    (candidate) => candidate.key === "tiandituWorldBoundary",
  );
  if (!provider) throw new Error("TIANDITU_WORLD_BOUNDARY_PROVIDER_REQUIRED");
  return provider;
}

/** Resolve Tianditu global political boundary (ibo_w) WMTS tile URLs across subdomains 0..7. */
export function worldBoundaryTiles(tiandituToken?: string | null): string[] {
  const provider = worldBoundaryProvider();
  const template = provider.tile_url_template.replaceAll(
    "{token}",
    encodeURIComponent(effectiveTiandituToken(tiandituToken)),
  );
  return provider.subdomains.map((subdomain) => template.replaceAll("{s}", subdomain));
}

/** Google Hybrid already embeds labels; every other basemap gets the Chinese reference layer. */
export function placeNameLabelsEnabled(basemapKey: string): boolean {
  return basemapKey !== "googleHybrid";
}

const LIGHT_TERRAIN_BASEMAPS = new Set([
  "arcgisHillshade",
  "arcgisTopo",
  "openTopoMap",
  "tiandituTerrain",
]);

const LIGHT_VECTOR_BASEMAPS = new Set([
  "osm",
  "cartoLight",
  "arcgisStreet",
  "arcgisLightGray",
  "gaodeMap",
  "googleMap",
  "tiandituVector",
]);

/**
 * Recommends a high-contrast Tianditu annotation layer matching the luminance
 * of the active basemap so light hillshade/terrain maps never keep yellow-on-white
 * satellite labels (`cia_w`).
 */
export function recommendedPlaceLabelModeForBasemap(basemapKey: string): ActivePlaceLabelMode {
  if (LIGHT_TERRAIN_BASEMAPS.has(basemapKey)) return "terrain";
  if (LIGHT_VECTOR_BASEMAPS.has(basemapKey)) return "vector";
  return "image";
}
