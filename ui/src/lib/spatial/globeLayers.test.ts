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

function ringBounds(ring: number[][]) {
  const lons = ring.map(([lon]) => lon!);
  const lats = ring.map(([, lat]) => lat!);
  return {
    west: Math.min(...lons),
    east: Math.max(...lons),
    south: Math.min(...lats),
    north: Math.max(...lats),
  };
}

function assertValidClosedRing(ring: number[][]) {
  assert.ok(ring.length >= 4, `expected closed ring with >=4 points, got ${ring.length}`);
  assert.deepEqual(ring[0], ring[ring.length - 1], "ring must be closed");
  for (const [longitude] of ring) {
    assert.ok(longitude! >= -180 && longitude! <= 180, `longitude ${longitude} out of [-180, 180]`);
  }
}

test("dateline-crossing AOI and footprint rings split into exact narrow world-local rectangles", () => {
  const crossing = {
    type: "Polygon" as const,
    coordinates: [[[170, -10], [-170, -10], [-170, 10], [170, 10], [170, -10]]],
  };
  const unwrapped = unwrapDatelineGeometry(crossing);
  assert.equal(unwrapped.type, "MultiPolygon");
  if (unwrapped.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
  assert.equal(unwrapped.coordinates.length, 2);

  const pieces = unwrapped.coordinates
    .map((poly) => {
      assert.equal(poly.length, 1);
      assertValidClosedRing(poly[0]!);
      return ringBounds(poly[0]!);
    })
    .sort((a, b) => a.west - b.west);

  assert.deepEqual(pieces, [
    { west: -180, east: -170, south: -10, north: 10 },
    { west: 170, east: 180, south: -10, north: 10 },
  ]);
  for (const piece of pieces) {
    assert.equal(piece.east - piece.west, 10, "each split piece must stay narrow (never world-spanning)");
  }

  // Exact vertex check on both halves
  assert.deepEqual(unwrapped.coordinates[0]![0], [
    [170, -10], [180, -10], [180, 10], [170, 10], [170, -10],
  ]);
  assert.deepEqual(unwrapped.coordinates[1]![0], [
    [-180, -10], [-170, -10], [-170, 10], [-180, 10], [-180, -10],
  ]);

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
    assert.equal(feature.geometry.coordinates.length, 2);
    for (const poly of feature.geometry.coordinates) {
      for (const ring of poly) {
        assertValidClosedRing(ring);
        const bounds = ringBounds(ring);
        assert.ok(bounds.east - bounds.west <= 10.0001);
      }
    }
  }
});

test("dateline-crossing polygon starting in western hemisphere splits into [-180,-170] and [170,180]", () => {
  const westStart = {
    type: "Polygon" as const,
    coordinates: [[[-170, -5], [170, -5], [170, 5], [-170, 5], [-170, -5]]],
  };
  const unwrapped = unwrapDatelineGeometry(westStart);
  assert.equal(unwrapped.type, "MultiPolygon");
  if (unwrapped.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
  const pieces = unwrapped.coordinates
    .map((poly) => {
      assertValidClosedRing(poly[0]!);
      return ringBounds(poly[0]!);
    })
    .sort((a, b) => a.west - b.west);
  assert.deepEqual(pieces, [
    { west: -180, east: -170, south: -5, north: 5 },
    { west: 170, east: 180, south: -5, north: 5 },
  ]);
});

test("dateline clipping interpolates slanted edges accurately at +-180", () => {
  const slanted = {
    type: "Polygon" as const,
    coordinates: [[[170, 0], [-170, 20], [-170, 30], [170, 10], [170, 0]]],
  };
  const unwrapped = unwrapDatelineGeometry(slanted);
  assert.equal(unwrapped.type, "MultiPolygon");
  if (unwrapped.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
  assert.equal(unwrapped.coordinates.length, 2);
  const eastRing = unwrapped.coordinates[0]![0]!;
  const westRing = unwrapped.coordinates[1]![0]!;
  assertValidClosedRing(eastRing);
  assertValidClosedRing(westRing);
  assert.deepEqual(eastRing, [
    [170, 0], [180, 10], [180, 20], [170, 10], [170, 0],
  ]);
  assert.deepEqual(westRing, [
    [-180, 10], [-170, 20], [-170, 30], [-180, 20], [-180, 10],
  ]);
});

test("dateline polygon splitting aligns and clips interior holes per hemisphere", () => {
  const withHoles = {
    type: "Polygon" as const,
    coordinates: [
      // Outer ring crossing 170 .. -170
      [[170, -10], [-170, -10], [-170, 10], [170, 10], [170, -10]],
      // Hole strictly in western hemisphere (-178 .. -172)
      [[-178, -6], [-172, -6], [-172, -2], [-178, -2], [-178, -6]],
      // Hole strictly in eastern hemisphere (172 .. 178)
      [[172, -6], [178, -6], [178, -2], [172, -2], [172, -6]],
      // Hole crossing the dateline (176 .. -176)
      [[176, 2], [-176, 2], [-176, 6], [176, 6], [176, 2]],
    ],
  };
  const unwrapped = unwrapDatelineGeometry(withHoles);
  assert.equal(unwrapped.type, "MultiPolygon");
  if (unwrapped.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
  assert.equal(unwrapped.coordinates.length, 2);

  const byHemisphere = unwrapped.coordinates
    .map((poly) => ({
      outer: ringBounds(poly[0]!),
      holes: poly.slice(1).map((hole) => {
        assertValidClosedRing(hole);
        return ringBounds(hole);
      }).sort((a, b) => a.south - b.south),
    }))
    .sort((a, b) => a.outer.west - b.outer.west);

  // Western half [-180, -170] gets only the western hole + western half of crossing hole
  assert.deepEqual(byHemisphere[0], {
    outer: { west: -180, east: -170, south: -10, north: 10 },
    holes: [
      { west: -178, east: -172, south: -6, north: -2 },
      { west: -180, east: -176, south: 2, north: 6 },
    ],
  });
  // Eastern half [170, 180] gets only the eastern hole + eastern half of crossing hole
  assert.deepEqual(byHemisphere[1], {
    outer: { west: 170, east: 180, south: -10, north: 10 },
    holes: [
      { west: 172, east: 178, south: -6, north: -2 },
      { west: 176, east: 180, south: 2, north: 6 },
    ],
  });
});

test("ordinary polygons remain unchanged and open lines are not closed by unwrapping", () => {
  assert.deepEqual(unwrapDatelineGeometry(polygon), polygon);
  assert.deepEqual(unwrapDatelineGeometry({ type: "LineString", coordinates: [[170, 0], [-170, 1]] }), {
    type: "LineString", coordinates: [[170, 0], [190, 1]],
  });
});
