import assert from "node:assert/strict";
import test from "node:test";
import { buildGlobeLayers, imageCoordinates } from "./globeLayers.ts";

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
