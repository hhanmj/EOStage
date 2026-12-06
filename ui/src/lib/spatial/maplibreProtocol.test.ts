import assert from "node:assert/strict";
import test from "node:test";
import type { Map, StyleSpecification } from "maplibre-gl";
import { MAP_PROVIDERS } from "../mapProviders.ts";
import {
  buildSpatialMapStyle,
  isMapPointerOnGlobeSurface,
  normalizeSpatialBasemapKey,
  SPATIAL_BASEMAP_OPTIONS,
} from "./maplibreProtocol.ts";

function basemapTiles(style: StyleSpecification): string[] {
  const source = style.sources.basemap;
  assert.equal(source.type, "raster");
  if (source.type !== "raster") return [];
  return source.tiles ?? [];
}

test("spatial globe basemaps exclude GCJ-02 providers and fall back to Web Mercator", () => {
  const optionKeys = SPATIAL_BASEMAP_OPTIONS.map((option) => option.key);
  assert.equal(optionKeys.includes("gaodeMap"), false);
  assert.equal(optionKeys.includes("gaodeSatellite"), false);
  for (const option of SPATIAL_BASEMAP_OPTIONS) {
    const provider = MAP_PROVIDERS.find((item) => item.key === option.key);
    assert.equal(provider?.crs, "EPSG:3857", `${option.key} must use the WGS84 Web Mercator tile grid`);
  }

  for (const key of ["gaodeMap", "gaodeSatellite"] as const) {
    assert.equal(normalizeSpatialBasemapKey(key), "arcgisSatellite");
    const style = buildSpatialMapStyle({ basemapKey: key, useBridgeProtocol: false });
    const tiles = basemapTiles(style);
    assert.ok(tiles.length > 0);
    assert.ok(tiles.every((url) => !url.includes("autonavi.com")));
    assert.equal(style.sources.basemap.attribution, "&copy; Esri");
  }
});

test("globe pointer hit testing rejects horizon-snapped coordinates in outer space", () => {
  const globeMap = {
    _camera: {
      projectedCamera: {
        projection: "globe",
        globeness: 1,
        verticalPerspective: {
          projection: "vertical-perspective",
          cameraPosition: [0, 0, 2],
          // Maps clip space to a plane one unit in front of the camera.
          inverseModelViewProjectionMatrix: [
            2, 0, 0, 0,
            0, 2, 0, 0,
            0, 0, 0, 0,
            0, 0, 1, 1,
          ],
          width: 100,
          height: 100,
        },
      },
    },
  } as unknown as Map;

  assert.equal(isMapPointerOnGlobeSurface(globeMap, { x: 50, y: 50 }), true);
  assert.equal(isMapPointerOnGlobeSurface(globeMap, { x: 0, y: 0 }), false);

  const mercatorMap = {
    _camera: { projectedCamera: { projection: "mercator" } },
  } as unknown as Map;
  assert.equal(isMapPointerOnGlobeSurface(mercatorMap, { x: 0, y: 0 }), true);

  const zoomedGlobeMap = {
    _camera: {
      projectedCamera: { projection: "globe", globeness: 0, mercator: {} },
    },
  } as unknown as Map;
  assert.equal(isMapPointerOnGlobeSurface(zoomedGlobeMap, { x: 0, y: 0 }), true);
});

test("spatial globe translates Carto Leaflet retina placeholders for MapLibre", () => {
  for (const key of ["cartoLight", "cartoDark"] as const) {
    for (const useBridgeProtocol of [false, true]) {
      const tiles = basemapTiles(
        buildSpatialMapStyle({ basemapKey: key, useBridgeProtocol }),
      );
      assert.equal(tiles.length, 4);
      for (const url of tiles) {
        assert.ok(url.includes("{ratio}"), `${key} tile URL must contain {ratio}`);
        assert.equal(url.includes("{r}"), false, `${key} tile URL must not contain {r}`);
        assert.equal(url.includes("{s}"), false);
      }
    }
  }
});
