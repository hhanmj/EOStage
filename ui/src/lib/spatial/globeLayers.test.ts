import assert from "node:assert/strict";
import test from "node:test";
import { buildGlobeLayers, imageCoordinates, unwrapDatelineGeometry } from "./globeLayers.ts";

const bbox = { west: 110, south: 30, east: 111, north: 31 };
const polygon = { type: "Polygon", coordinates: [[[110, 30], [111, 30], [111, 31], [110, 31], [110, 30]]] };

test("MapLibre image corners run clockwise from top-left", () => {
  assert.deepEqual(imageCoordinates(bbox), [[
    [110, 31], [111, 31], [111, 30], [110, 30],
  ]]);
});

test("globe AOI projection unwraps Feature and FeatureCollection geometries", () => {
  const feature = buildGlobeLayers({ aoiGeometry: { type: "Feature", properties: {}, geometry: polygon } as any, scenes: [] });
  assert.deepEqual(feature.aoi.features[0]?.geometry, polygon);
  const collection = buildGlobeLayers({
    aoiGeometry: { type: "FeatureCollection", features: [{ type: "Feature", properties: {}, geometry: polygon }] } as any,
    scenes: [],
  });
  assert.deepEqual(collection.aoi.features[0]?.geometry, polygon);
});

test("globe AOI bbox fallback is used only when no geometry is available", () => {
  assert.equal(buildGlobeLayers({ aoiBbox: bbox, scenes: [] }).aoi.features.length, 1);
  assert.equal(buildGlobeLayers({ scenes: [] }).aoi.features.length, 0);
});

test("dateline-crossing AOI and footprint rings split into world-local MapLibre polygons", () => {
  const crossing = {
    type: "Polygon" as const,
    coordinates: [[[170, -10], [-170, -10], [-170, 10], [170, 10], [170, -10]]],
  };
  const unwrapped = unwrapDatelineGeometry(crossing);
  assert.equal(unwrapped.type, "MultiPolygon");
  assert.equal(unwrapped.type === "MultiPolygon" ? unwrapped.coordinates.length : 0, 2);
  const layers = buildGlobeLayers({
    aoiGeometry: crossing as any,
    scenes: [{
      scene_id: "dateline-scene",
      product_key: "dateline-scene",
      platform: "Sentinel-1A",
      product_type: "GRD",
      beam_mode: "IW",
      polarization: "VV",
      orbit_direction: "ascending",
      footprint_geojson: crossing as any,
    } as any],
  });
  assert.equal(layers.aoi.features[0]?.geometry.type, "MultiPolygon");
  assert.equal(layers.scenes.features[0]?.geometry.type, "MultiPolygon");
  for (const feature of [layers.aoi.features[0]!, layers.scenes.features[0]!]) {
    if (feature.geometry.type !== "MultiPolygon") throw new Error("expected split polygons");
    for (const polygon of feature.geometry.coordinates) {
      for (const ring of polygon) {
        for (const [longitude] of ring) assert.ok(Math.abs(longitude) <= 180);
      }
    }
  }
});

test("ordinary polygons remain unchanged and open lines are not closed by unwrapping", () => {
  assert.deepEqual(unwrapDatelineGeometry(polygon), polygon);
  assert.deepEqual(unwrapDatelineGeometry({ type: "LineString", coordinates: [[170, 0], [-170, 1]] }), {
    type: "LineString", coordinates: [[170, 0], [190, 1]],
  });
});
