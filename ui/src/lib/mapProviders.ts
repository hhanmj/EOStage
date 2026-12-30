import contract from "../../../contracts/map-providers.v1.json" with { type: "json" };
import { effectiveTiandituToken } from "./mapRuntimeCredentials.ts";

export const MAP_PROVIDER_KEYS = [
  "osm",
  "cartoLight",
  "cartoDark",
  "arcgisSatellite",
  "arcgisTopo",
  "arcgisStreet",
  "arcgisHillshade",
  "arcgisHillshadeDark",
  "arcgisLightGray",
  "arcgisDarkGray",
  "arcgisOcean",
  "openTopoMap",
  "googleSatellite",
  "googleMap",
  "googleHybrid",
  "gaodeMap",
  "gaodeSatellite",
  "tiandituSatellite",
  "tiandituVector",
  "tiandituTerrain",
  "eoxSentinel2",
  "eoxBlackMarble",
  "nasaBlueMarble",
] as const;

export type MapProviderKey = (typeof MAP_PROVIDER_KEYS)[number];

export type MapProviderDefinition = {
  key: MapProviderKey;
  display_name: string;
  tile_url_template: string;
  subdomains: string[];
  exact_image_origins: string[];
  requires_token: boolean;
  enabled_in_preview: boolean;
  production_available?: boolean;
  tile_route?: string;
  readiness?: "reviewed" | "requires_token" | string;
  crs?: string;
  csp_origins?: string[];
  contains_labels: boolean;
  max_zoom?: number;
  attribution: string;
  attribution_full?: string;
  category_note?: string;
  deprecated?: boolean;
  recommended_replacement?: MapProviderKey;
};

export const MAP_PROVIDER_CONTRACT = contract as {
  contract_id: "map-providers.v1";
  version: 1;
  default_provider_key: MapProviderKey;
  providers: MapProviderDefinition[];
};

export const MAP_PROVIDERS = MAP_PROVIDER_CONTRACT.providers;
export const ENABLED_MAP_PROVIDERS = MAP_PROVIDERS.filter(
  (provider) => provider.enabled_in_preview && provider.production_available === true,
);

const configuredDefaultProvider = MAP_PROVIDERS.find(
  (provider) => provider.key === MAP_PROVIDER_CONTRACT.default_provider_key,
);
if (
  !configuredDefaultProvider ||
  !configuredDefaultProvider.enabled_in_preview ||
  configuredDefaultProvider.production_available !== true
) {
  throw new Error("MAP_PROVIDER_DEFAULT_NOT_ENABLED");
}
export const DEFAULT_MAP_PROVIDER = configuredDefaultProvider;

export function mapProvider(key: MapProviderKey): MapProviderDefinition {
  return MAP_PROVIDERS.find((provider) => provider.key === key) ?? DEFAULT_MAP_PROVIDER;
}

export function isEnabledMapProvider(key: MapProviderKey): boolean {
  return ENABLED_MAP_PROVIDERS.some((provider) => provider.key === key);
}

/** One provider authority for every Leaflet surface, including small cards. */
export function mapTileLayer(
  key: MapProviderKey = DEFAULT_MAP_PROVIDER.key,
  tiandituTokenOverride?: string | null,
): {
  key: MapProviderKey;
  url: string;
  attribution: string;
  subdomains: string[];
  maxNativeZoom: number;
} {
  const provider = mapProvider(key);
  const resolvedUrl = provider.requires_token
    ? provider.tile_url_template.replaceAll(
        "{token}",
        encodeURIComponent(effectiveTiandituToken(tiandituTokenOverride)),
      )
    : provider.tile_url_template;
  return {
    key: provider.key,
    url: resolvedUrl,
    attribution: provider.attribution,
    subdomains: [...provider.subdomains],
    maxNativeZoom: provider.max_zoom ?? 18,
  };
}
