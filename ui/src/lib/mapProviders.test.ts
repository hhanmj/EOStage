import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import {
  DEFAULT_MAP_PROVIDER,
  ENABLED_MAP_PROVIDERS,
  MAP_PROVIDER_CONTRACT,
  mapTileLayer,
} from "./mapProviders.ts";
import {
  effectiveTiandituToken,
  hasEffectiveTiandituToken,
} from "./mapRuntimeCredentials.ts";

test("map provider contract keeps the enabled list and exact image origins bounded", async () => {
  const root = path.resolve(import.meta.dirname, "..", "..", "..");
  const contract = JSON.parse(
    await readFile(path.join(root, "contracts", "map-providers.v1.json"), "utf8"),
  ) as {
    default_provider_key: string;
    providers: Array<{
      key: string;
      exact_image_origins: string[];
      enabled_in_preview: boolean;
      production_available?: boolean;
      requires_token: boolean;
    }>;
  };
  const enabled = contract.providers.filter(
    (provider) => provider.enabled_in_preview && provider.production_available === true,
  );
  assert.equal(contract.default_provider_key, "arcgisSatellite");
  assert.deepEqual(
    enabled.map((provider) => provider.key),
    [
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
    ],
  );
  assert.equal(contract.providers.some((provider) => provider.key === "localFallback"), false);
  assert.ok(contract.providers.every((provider) =>
    provider.exact_image_origins.every((origin) => !origin.includes("*")),
  ));
  assert.equal(MAP_PROVIDER_CONTRACT.default_provider_key, "arcgisSatellite");
  assert.equal(DEFAULT_MAP_PROVIDER.key, "arcgisSatellite");
  assert.deepEqual(ENABLED_MAP_PROVIDERS.map((provider) => provider.key), enabled.map((provider) => provider.key));
});

test("all Leaflet surfaces can switch between reviewed provider identities through one authority", () => {
  const osm = mapTileLayer("osm");
  const satellite = mapTileLayer("arcgisSatellite");
  assert.notEqual(osm.url, satellite.url);
  assert.equal(osm.key, "osm");
  assert.equal(osm.attribution, "&copy; OpenStreetMap contributors");
  assert.equal(osm.maxNativeZoom, 19);
  assert.equal(satellite.key, "arcgisSatellite");
  assert.equal(satellite.attribution, "&copy; Esri");
  assert.equal(satellite.maxNativeZoom, 20);
  assert.equal(mapTileLayer("googleSatellite").maxNativeZoom, 21);
  assert.equal(mapTileLayer("arcgisHillshade").maxNativeZoom, 16);
  assert.equal(mapTileLayer("arcgisHillshadeDark").maxNativeZoom, 16);
  assert.equal(mapTileLayer("arcgisLightGray").maxNativeZoom, 16);
  assert.equal(mapTileLayer("arcgisDarkGray").maxNativeZoom, 16);
  assert.equal(mapTileLayer("arcgisOcean").maxNativeZoom, 13);
  assert.equal(mapTileLayer("eoxSentinel2").maxNativeZoom, 14);
  assert.equal(mapTileLayer("eoxBlackMarble").maxNativeZoom, 8);
  assert.equal(mapTileLayer("nasaBlueMarble").maxNativeZoom, 8);

  const terrainDefault = mapTileLayer("tiandituTerrain");
  assert.equal(terrainDefault.key, "tiandituTerrain");
  assert.equal(terrainDefault.maxNativeZoom, 14);
  assert.equal(terrainDefault.url.includes("{token}"), false);
  assert.ok(terrainDefault.url.includes("tk=" + effectiveTiandituToken("")));

  const terrainOverride = mapTileLayer("tiandituTerrain", "user+custom=9");
  assert.ok(terrainOverride.url.includes("tk=user%2Bcustom%3D9"));
});

test("the provider contract owns every Leaflet subdomain and exact resolved host", () => {
  const expected: Record<string, string[]> = {
    osm: [],
    cartoLight: ["a", "b", "c", "d"],
    cartoDark: ["a", "b", "c", "d"],
    arcgisSatellite: [],
    arcgisTopo: [],
    arcgisStreet: [],
    arcgisHillshade: [],
    arcgisHillshadeDark: [],
    arcgisLightGray: [],
    arcgisDarkGray: [],
    arcgisOcean: [],
    openTopoMap: ["a", "b", "c"],
    googleSatellite: ["0", "1", "2", "3"],
    googleMap: ["0", "1", "2", "3"],
    googleHybrid: ["0", "1", "2", "3"],
    gaodeMap: ["1", "2", "3", "4"],
    gaodeSatellite: ["1", "2", "3", "4"],
    tiandituSatellite: ["0", "1", "2", "3", "4", "5", "6", "7"],
    tiandituVector: ["0", "1", "2", "3", "4", "5", "6", "7"],
    tiandituTerrain: ["0", "1", "2", "3", "4", "5", "6", "7"],
    eoxSentinel2: [],
    eoxBlackMarble: [],
    nasaBlueMarble: [],
  };

  for (const provider of ENABLED_MAP_PROVIDERS) {
    assert.deepEqual(provider.subdomains, expected[provider.key], provider.key);
    assert.deepEqual(mapTileLayer(provider.key).subdomains, expected[provider.key], provider.key);
    const resolvedOrigins = provider.subdomains.length > 0
      ? provider.subdomains.map((subdomain) => new URL(
          provider.tile_url_template.replaceAll("{s}", subdomain)
            .replaceAll("{z}", "3")
            .replaceAll("{x}", "6")
            .replaceAll("{y}", "3")
            .replaceAll("{r}", "")
            .replaceAll("{token}", "redacted"),
        ).origin)
      : [new URL(
          provider.tile_url_template
            .replaceAll("{z}", "3")
            .replaceAll("{x}", "6")
            .replaceAll("{y}", "3")
            .replaceAll("{r}", "")
            .replaceAll("{token}", "redacted"),
        ).origin];
    assert.deepEqual(resolvedOrigins, provider.exact_image_origins, provider.key);
    assert.deepEqual(resolvedOrigins, provider.csp_origins, provider.key);
  }
});

test("the built-in Tianditu credential is available while a user override wins", () => {
  const builtIn = effectiveTiandituToken("");
  assert.equal(hasEffectiveTiandituToken(""), true);
  assert.ok(builtIn.length > 20);
  assert.equal(effectiveTiandituToken("  owner-override  "), "owner-override");
  assert.equal(effectiveTiandituToken("tk_first, tk_second\ntk_third"), "tk_first");
  assert.equal(effectiveTiandituToken(" ; \n tk_semi "), "tk_semi");
  assert.notEqual(builtIn, "owner-override");
});

test("6 keyless scientific basemaps are unshifted EPSG:3857 and Carto carries deprecation guidance", () => {
  const newScientificKeys = [
    "arcgisHillshade",
    "arcgisHillshadeDark",
    "arcgisLightGray",
    "arcgisDarkGray",
    "arcgisOcean",
    "eoxBlackMarble",
  ] as const;
  const allowedExistingOrigins = new Set([
    "https://server.arcgisonline.com",
    "https://tiles.maps.eox.at",
  ]);
  for (const key of newScientificKeys) {
    const def = ENABLED_MAP_PROVIDERS.find((p) => p.key === key);
    assert.ok(def, `${key} must be enabled`);
    assert.equal(def.requires_token, false, `${key} must be keyless`);
    assert.equal(def.crs, "EPSG:3857", `${key} must be unshifted EPSG:3857`);
    assert.equal(def.contains_labels, false, `${key} must be label-free scientific backdrop`);
    assert.ok(
      def.exact_image_origins.every((origin) => allowedExistingOrigins.has(origin)),
      `${key} must reuse already-whitelisted CSP origins`,
    );
  }

  const cartoLight = ENABLED_MAP_PROVIDERS.find((p) => p.key === "cartoLight");
  const cartoDark = ENABLED_MAP_PROVIDERS.find((p) => p.key === "cartoDark");
  assert.ok(cartoLight && cartoDark, "Carto providers stay enabled for saved-preference compatibility");
  assert.equal(cartoLight.deprecated, true);
  assert.equal(cartoLight.recommended_replacement, "arcgisLightGray");
  assert.ok(cartoLight.category_note && cartoLight.category_note.includes("ArcGIS"));
  assert.equal(cartoDark.deprecated, true);
  assert.equal(cartoDark.recommended_replacement, "arcgisDarkGray");
  assert.ok(cartoDark.category_note && cartoDark.category_note.includes("ArcGIS"));
});
