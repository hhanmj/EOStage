import assert from "node:assert/strict";
import test from "node:test";
import { buildGlobeLayers, imageCoordinates, isSafeQuicklookOverlayBbox, unwrapDatelineGeometry } from "./globeLayers.ts";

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

function ringSignedArea(ring: number[][]): number {
  let area2 = 0;
  for (let i = 0; i < ring.length - 1; i += 1) {
    const a = ring[i]!;
    const b = ring[i + 1]!;
    area2 += a[0]! * b[1]! - b[0]! * a[1]!;
  }
  return area2 * 0.5;
}

function polygonNetArea(poly: number[][][]): number {
  const outerArea = Math.abs(ringSignedArea(poly[0]!));
  const holeArea = poly.slice(1).reduce((sum, hole) => sum + Math.abs(ringSignedArea(hole)), 0);
  return outerArea - holeArea;
}

function sameCyclicRing(actual: number[][], expected: number[][]): boolean {
  const a = actual.slice(0, -1);
  const b = expected.slice(0, -1);
  if (a.length !== b.length) return false;
  for (let offset = 0; offset < b.length; offset += 1) {
    let match = true;
    for (let i = 0; i < a.length; i += 1) {
      const p = a[i]!;
      const q = b[(i + offset) % b.length]!;
      if (Math.abs(p[0]! - q[0]!) > 1e-9 || Math.abs(p[1]! - q[1]!) > 1e-9) {
        match = false;
        break;
      }
    }
    if (match) return true;
  }
  return false;
}

function segmentsProperlyIntersectOrOverlap(
  a1: number[],
  a2: number[],
  b1: number[],
  b2: number[],
): boolean {
  const eps = 1e-9;
  const cross = (o: number[], p: number[], q: number[]) =>
    (p[0]! - o[0]!) * (q[1]! - o[1]!) - (p[1]! - o[1]!) * (q[0]! - o[0]!);
  const d1 = cross(a1, a2, b1);
  const d2 = cross(a1, a2, b2);
  const d3 = cross(b1, b2, a1);
  const d4 = cross(b1, b2, a2);
  if (((d1 > eps && d2 < -eps) || (d1 < -eps && d2 > eps))
    && ((d3 > eps && d4 < -eps) || (d3 < -eps && d4 > eps))) {
    return true;
  }
  // Collinear overlap check (catches retraced/overlapping edges on +-180)
  if (Math.abs(d1) <= eps && Math.abs(d2) <= eps && Math.abs(d3) <= eps && Math.abs(d4) <= eps) {
    const overlap1D = (u1: number, u2: number, v1: number, v2: number) =>
      Math.min(Math.max(u1, u2), Math.max(v1, v2)) - Math.max(Math.min(u1, u2), Math.min(v1, v2));
    const dx = Math.abs(a2[0]! - a1[0]!);
    const dy = Math.abs(a2[1]! - a1[1]!);
    const span = dx >= dy
      ? overlap1D(a1[0]!, a2[0]!, b1[0]!, b2[0]!)
      : overlap1D(a1[1]!, a2[1]!, b1[1]!, b2[1]!);
    return span > eps;
  }
  return false;
}

function assertValidSimpleClosedRing(ring: number[][]) {
  assert.ok(ring.length >= 4, `expected closed ring with >=4 points, got ${ring.length}`);
  assert.deepEqual(ring[0], ring[ring.length - 1], "ring must be closed");
  assert.ok(Math.abs(ringSignedArea(ring)) > 1e-9, "ring must have non-zero area");
  for (const [longitude] of ring) {
    assert.ok(longitude! >= -180 && longitude! <= 180, `longitude ${longitude} out of [-180, 180]`);
  }
  const edgeCount = ring.length - 1;
  for (let i = 0; i < edgeCount; i += 1) {
    const a1 = ring[i]!;
    const a2 = ring[i + 1]!;
    for (let j = i + 1; j < edgeCount; j += 1) {
      const adjacent = j === i + 1 || (i === 0 && j === edgeCount - 1);
      if (adjacent) {
        // Adjacent edges still must not retrace directly back over each other
        const b1 = ring[j]!;
        const b2 = ring[j + 1]!;
        const v1x = a2[0]! - a1[0]!;
        const v1y = a2[1]! - a1[1]!;
        const v2x = b2[0]! - b1[0]!;
        const v2y = b2[1]! - b1[1]!;
        const cross = Math.abs(v1x * v2y - v1y * v2x);
        const dot = v1x * v2x + v1y * v2y;
        assert.ok(!(cross < 1e-9 && dot < -1e-9), `adjacent retraced edges detected at ${i},${j}`);
        continue;
      }
      assert.equal(
        segmentsProperlyIntersectOrOverlap(a1, a2, ring[j]!, ring[j + 1]!),
        false,
        `ring has self-intersecting or overlapping edges (${i}, ${j})`,
      );
    }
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
      assertValidSimpleClosedRing(poly[0]!);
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

  assert.ok(sameCyclicRing(unwrapped.coordinates[0]![0]!, [
    [170, -10], [180, -10], [180, 10], [170, 10], [170, -10],
  ]));
  assert.ok(sameCyclicRing(unwrapped.coordinates[1]![0]!, [
    [-180, -10], [-170, -10], [-170, 10], [-180, 10], [-180, -10],
  ]));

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
        assertValidSimpleClosedRing(ring);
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
      assertValidSimpleClosedRing(poly[0]!);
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
  assertValidSimpleClosedRing(eastRing);
  assertValidSimpleClosedRing(westRing);
  assert.ok(sameCyclicRing(eastRing, [
    [170, 0], [180, 10], [180, 20], [170, 10], [170, 0],
  ]));
  assert.ok(sameCyclicRing(westRing, [
    [-180, 10], [-170, 20], [-170, 30], [-180, 20], [-180, 10],
  ]));
});

test("concave C-shaped polygon crossing +-180 splits into 2 western rectangles and 1 eastern polygon with preserved area", () => {
  const cShape = {
    type: "Polygon" as const,
    coordinates: [[
      [170, -10], [-170, -10], [-170, -5], [175, -5],
      [175, 5], [-170, 5], [-170, 10], [170, 10], [170, -10],
    ]],
  };
  const unwrapped = unwrapDatelineGeometry(cShape);
  assert.equal(unwrapped.type, "MultiPolygon");
  if (unwrapped.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
  assert.equal(unwrapped.coordinates.length, 3, "expected 1 eastern C-polygon + 2 disjoint western rectangles");

  let totalArea = 0;
  const westernPieces: Array<{ bounds: ReturnType<typeof ringBounds>; area: number }> = [];
  const easternPieces: Array<{ bounds: ReturnType<typeof ringBounds>; area: number }> = [];

  for (const poly of unwrapped.coordinates) {
    assert.equal(poly.length, 1, "no spurious holes");
    assertValidSimpleClosedRing(poly[0]!);
    assert.ok(ringSignedArea(poly[0]!) > 0, "exterior ring must be CCW");
    const area = polygonNetArea(poly);
    const bounds = ringBounds(poly[0]!);
    totalArea += area;
    if (bounds.west < 0) westernPieces.push({ bounds, area });
    else easternPieces.push({ bounds, area });
  }

  assert.equal(easternPieces.length, 1);
  assert.deepEqual(easternPieces[0]!.bounds, { west: 170, east: 180, south: -10, north: 10 });
  assert.ok(Math.abs(easternPieces[0]!.area - 150) < 1e-9);

  westernPieces.sort((a, b) => a.bounds.south - b.bounds.south);
  assert.equal(westernPieces.length, 2);
  assert.deepEqual(westernPieces[0]!.bounds, { west: -180, east: -170, south: -10, north: -5 });
  assert.ok(Math.abs(westernPieces[0]!.area - 50) < 1e-9);
  assert.deepEqual(westernPieces[1]!.bounds, { west: -180, east: -170, south: 5, north: 10 });
  assert.ok(Math.abs(westernPieces[1]!.area - 50) < 1e-9);
  assert.ok(Math.abs(totalArea - 250) < 1e-9, `total area ${totalArea} must match original 250`);
});

test("dateline-crossing hole merges into exterior notches with zero holes touching +-180 and preserved area", () => {
  const crossingHoleOnly = {
    type: "Polygon" as const,
    coordinates: [
      [[170, -10], [-170, -10], [-170, 10], [170, 10], [170, -10]],
      [[176, 2], [-176, 2], [-176, 6], [176, 6], [176, 2]],
    ],
  };
  const unwrapped = unwrapDatelineGeometry(crossingHoleOnly);
  assert.equal(unwrapped.type, "MultiPolygon");
  if (unwrapped.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
  assert.equal(unwrapped.coordinates.length, 2);

  let totalArea = 0;
  for (const poly of unwrapped.coordinates) {
    assert.equal(poly.length, 1, "dateline-cut hole must be merged into exterior notch rather than left as a boundary-touching hole");
    assertValidSimpleClosedRing(poly[0]!);
    assert.ok(ringSignedArea(poly[0]!) > 0);
    const area = polygonNetArea(poly);
    assert.ok(Math.abs(area - 184) < 1e-9, `expected notched half area 184, got ${area}`);
    totalArea += area;
  }
  assert.ok(Math.abs(totalArea - 368) < 1e-9, "total area must match 400 - 32 = 368");
});

test("interior holes untouched by +-180 remain valid holes inside their containing component while crossing holes become notches", () => {
  const withHoles = {
    type: "Polygon" as const,
    coordinates: [
      // Outer ring crossing 170 .. -170 (area 400)
      [[170, -10], [-170, -10], [-170, 10], [170, 10], [170, -10]],
      // Untouched hole strictly in western hemisphere (-178 .. -172, area 24)
      [[-178, -6], [-172, -6], [-172, -2], [-178, -2], [-178, -6]],
      // Untouched hole strictly in eastern hemisphere (172 .. 178, area 24)
      [[172, -6], [178, -6], [178, -2], [172, -2], [172, -6]],
      // Hole crossing the dateline (176 .. -176, area 32 -> merged into notches)
      [[176, 2], [-176, 2], [-176, 6], [176, 6], [176, 2]],
    ],
  };
  const unwrapped = unwrapDatelineGeometry(withHoles);
  assert.equal(unwrapped.type, "MultiPolygon");
  if (unwrapped.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
  assert.equal(unwrapped.coordinates.length, 2);

  let totalArea = 0;
  const byHemisphere = unwrapped.coordinates
    .map((poly) => {
      assertValidSimpleClosedRing(poly[0]!);
      assert.ok(ringSignedArea(poly[0]!) > 0, "exterior ring must be CCW");
      for (const hole of poly.slice(1)) {
        assertValidSimpleClosedRing(hole);
        assert.ok(ringSignedArea(hole) < 0, "interior hole must be CW");
        for (const [lon] of hole) {
          assert.ok(Math.abs(lon!) < 180 - 1e-9, `hole vertex must not touch +-180, got ${lon}`);
        }
      }
      totalArea += polygonNetArea(poly);
      return {
        outer: ringBounds(poly[0]!),
        holes: poly.slice(1).map((hole) => ringBounds(hole)),
        netArea: polygonNetArea(poly),
      };
    })
    .sort((a, b) => a.outer.west - b.outer.west);

  // Western half [-180, -170]: notched exterior (area 184) + untouched western hole (area 24) => net 160
  assert.deepEqual(byHemisphere[0]!.outer, { west: -180, east: -170, south: -10, north: 10 });
  assert.deepEqual(byHemisphere[0]!.holes, [{ west: -178, east: -172, south: -6, north: -2 }]);
  assert.ok(Math.abs(byHemisphere[0]!.netArea - 160) < 1e-9);

  // Eastern half [170, 180]: notched exterior (area 184) + untouched eastern hole (area 24) => net 160
  assert.deepEqual(byHemisphere[1]!.outer, { west: 170, east: 180, south: -10, north: 10 });
  assert.deepEqual(byHemisphere[1]!.holes, [{ west: 172, east: 178, south: -6, north: -2 }]);
  assert.ok(Math.abs(byHemisphere[1]!.netArea - 160) < 1e-9);
  assert.ok(Math.abs(totalArea - 320) < 1e-9, "total area must match 400 - 24 - 24 - 32 = 320");
});

test("untouched interior hole attaches only to its containing split arm in a concave C-shaped polygon", () => {
  const cWithArmHole = {
    type: "Polygon" as const,
    coordinates: [
      [
        [170, -10], [-170, -10], [-170, -5], [175, -5],
        [175, 5], [-170, 5], [-170, 10], [170, 10], [170, -10],
      ],
      // Hole strictly inside the top western arm [-180..-170] x [5..10]
      [[-177, 6], [-173, 6], [-173, 9], [-177, 9], [-177, 6]],
    ],
  };
  const unwrapped = unwrapDatelineGeometry(cWithArmHole);
  assert.equal(unwrapped.type, "MultiPolygon");
  if (unwrapped.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
  assert.equal(unwrapped.coordinates.length, 3);

  const westArms = unwrapped.coordinates
    .filter((poly) => ringBounds(poly[0]!).west < 0)
    .sort((a, b) => ringBounds(a[0]!).south - ringBounds(b[0]!).south);
  assert.equal(westArms.length, 2);
  assert.equal(westArms[0]!.length, 1, "bottom western arm has no hole");
  assert.equal(westArms[1]!.length, 2, "top western arm retains its interior hole");
  assert.deepEqual(ringBounds(westArms[1]![1]!), { west: -177, east: -173, south: 6, north: 9 });
  const totalArea = unwrapped.coordinates.reduce((sum, poly) => sum + polygonNetArea(poly), 0);
  assert.ok(Math.abs(totalArea - (250 - 12)) < 1e-9);
});

test("dateline clipping handles edges lying directly on +-180 and clockwise-wound inputs", () => {
  // Step polygon with a vertical edge lying directly along longitude 180, wound CW
  const cwStep = {
    type: "Polygon" as const,
    coordinates: [[
      [170, -10], [170, 10], [-170, 10], [-170, 0], [180, 0], [180, -10], [170, -10],
    ]],
  };
  const unwrapped = unwrapDatelineGeometry(cwStep);
  assert.equal(unwrapped.type, "MultiPolygon");
  if (unwrapped.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
  assert.equal(unwrapped.coordinates.length, 2);
  let totalArea = 0;
  const pieces = unwrapped.coordinates
    .map((poly) => {
      assert.equal(poly.length, 1);
      assertValidSimpleClosedRing(poly[0]!);
      assert.ok(ringSignedArea(poly[0]!) > 0);
      totalArea += polygonNetArea(poly);
      return ringBounds(poly[0]!);
    })
    .sort((a, b) => a.west - b.west);
  assert.deepEqual(pieces, [
    { west: -180, east: -170, south: 0, north: 10 },
    { west: 170, east: 180, south: -10, north: 10 },
  ]);
  assert.ok(Math.abs(totalArea - 300) < 1e-9);
});

test("ordinary polygons remain unchanged and open lines are not closed by unwrapping", () => {
  assert.deepEqual(unwrapDatelineGeometry(polygon), polygon);
  assert.deepEqual(unwrapDatelineGeometry({ type: "LineString", coordinates: [[170, 0], [-170, 1]] }), {
    type: "LineString", coordinates: [[170, 0], [190, 1]],
  });
});

test("explicit full-world AOI polygon preserves non-zero area and valid closed rings in [-180, 180]", () => {
  const fullWorld = {
    type: "Polygon" as const,
    coordinates: [[[-180, -20], [180, -20], [180, 20], [-180, 20], [-180, -20]]],
  };
  const unwrapped = unwrapDatelineGeometry(fullWorld);
  const polygons = unwrapped.type === "Polygon"
    ? [unwrapped.coordinates]
    : unwrapped.type === "MultiPolygon"
      ? unwrapped.coordinates
      : [];
  assert.ok(polygons.length >= 1, `expected Polygon or MultiPolygon, got ${unwrapped.type}`);
  let totalArea = 0;
  for (const poly of polygons) {
    assertValidSimpleClosedRing(poly[0]!);
    totalArea += polygonNetArea(poly);
  }
  assert.ok(Math.abs(totalArea - 360 * 40) < 1e-9, `expected preserved area 14400, got ${totalArea}`);

  const layers = buildGlobeLayers({ aoiGeometry: fullWorld as any, scenes: [] });
  assert.equal(layers.aoi.features.length, 1);
  const aoiGeom = layers.aoi.features[0]!.geometry;
  const aoiPolys = aoiGeom.type === "Polygon"
    ? [aoiGeom.coordinates]
    : aoiGeom.type === "MultiPolygon"
      ? aoiGeom.coordinates
      : [];
  assert.ok(aoiPolys.length >= 1);
  const aoiArea = aoiPolys.reduce((sum, poly) => {
    assertValidSimpleClosedRing(poly[0]!);
    return sum + polygonNetArea(poly);
  }, 0);
  assert.ok(Math.abs(aoiArea - 14400) < 1e-9);
});

test("buildGlobeLayers attaches 2D-parity footprint colors for ascending, descending, optical, unknown, and selected scenes", () => {
  const footprint = {
    type: "Polygon",
    coordinates: [[[110, 30], [111, 30], [111, 31], [110, 31], [110, 30]]],
  };
  const baseFields = { product_type: "GRD", beam_mode: "IW", polarization: "VV" };
  const layers = buildGlobeLayers({
    scenes: [
      {
        ...baseFields,
        scene_id: "s1-asc",
        product_key: "s1-asc",
        platform: "Sentinel-1A",
        orbit_direction: "ASCENDING",
        footprint_geojson: footprint,
      } as any,
      {
        ...baseFields,
        scene_id: "s1-desc",
        product_key: "s1-desc",
        platform: "Sentinel-1B",
        orbit_direction: "DESCENDING",
        footprint_geojson: footprint,
      } as any,
      {
        ...baseFields,
        scene_id: "s2-opt",
        product_key: "s2-opt",
        dataset: "optical.sentinel2.l2a",
        platform: "Sentinel-2A",
        orbit_direction: "DESCENDING",
        footprint_geojson: footprint,
      } as any,
      {
        ...baseFields,
        scene_id: "general-scene",
        product_key: "general-scene",
        platform: "ALOS-2",
        orbit_direction: "",
        footprint_geojson: footprint,
      } as any,
    ],
    selectedSceneId: "s1-asc",
    hoveredSceneId: "s1-desc",
  });
  const byId = new Map(layers.scenes.features.map((f) => [f.properties?.sceneId, f.properties]));
  assert.equal(byId.get("s1-asc")?.color, "#2563eb");
  assert.equal(byId.get("s1-asc")?.isGeneral, false);
  assert.equal(byId.get("s1-asc")?.selected, true);
  assert.equal(byId.get("s1-desc")?.color, "#f97316");
  assert.equal(byId.get("s1-desc")?.isGeneral, false);
  assert.equal(byId.get("s1-desc")?.hovered, true);
  assert.equal(byId.get("s2-opt")?.color, "#8b5cf6");
  assert.equal(byId.get("s2-opt")?.isGeneral, false);
  assert.equal(byId.get("general-scene")?.color, "#22d3ee");
  assert.equal(byId.get("general-scene")?.isGeneral, true);
  assert.equal(layers.selectedScenes.features.length, 1);
  assert.equal(layers.selectedScenes.features[0]?.properties?.color, "#2563eb");
});

test("imageCoordinates clamps polar latitudes to Web Mercator limits while preserving normal bboxes", () => {
  const normal = imageCoordinates({ west: 110, south: 20, east: 120, north: 30, crs: "EPSG:4326" });
  assert.deepEqual(normal, [[[110, 30], [120, 30], [120, 20], [110, 20]]]);

  const polar = imageCoordinates({ west: -180, south: -90, east: 180, north: 90, crs: "EPSG:4326" });
  assert.deepEqual(polar, [[[-180, 85.051129], [180, 85.051129], [180, -85.051129], [-180, -85.051129]]]);
});

test("Sentinel-5P polar-encircling & antimeridian-crossing footprints split cleanly in 2D and 3D without global horizontal streaks", () => {
  const polarAntarcticaRing: Position[] = [
    [-170, -80],
    [-80, -82],
    [10, -84],
    [100, -86],
    [170, -89.2],
    [-170, -80],
  ];
  const s5pPolarScene: SceneRow = {
    scene_id: "S5P_OFFL_L2__NO2____20261220",
    product_key: "S5P_OFFL_L2__NO2____20261220",
    dataset: "atmosphere.sentinel5p.no2",
    platform: "Sentinel-5P",
    product_type: "L2__NO2___",
    beam_mode: "TROPOMI",
    polarization: "",
    acquisition_datetime: "2026-12-20T05:00:00Z",
    orbit_direction: "ASCENDING",
    footprint_bbox: { west: -180, south: -89.2, east: 180, north: -80, crs: "EPSG:4326" },
    footprint_geojson: { type: "Polygon", coordinates: [polarAntarcticaRing] },
  } as any;

  const s5pDatelineStrip: SceneRow = {
    scene_id: "S5P_OFFL_L2__O3_____20261220",
    product_key: "S5P_OFFL_L2__O3_____20261220",
    dataset: "atmosphere.sentinel5p.o3",
    platform: "Sentinel-5P",
    product_type: "L2__O3____",
    beam_mode: "TROPOMI",
    polarization: "",
    acquisition_datetime: "2026-12-20T06:00:00Z",
    orbit_direction: "ASCENDING",
    footprint_bbox: { west: -180, south: -88, east: 180, north: 88, crs: "EPSG:4326" },
    footprint_geojson: {
      type: "Polygon",
      coordinates: [[
        [168, -88],
        [-168, -88],
        [-162, 88],
        [174, 88],
        [168, -88],
      ]],
    },
  } as any;

  for (const preserveWorldCopy of [true, false]) {
    const layers = buildGlobeLayers({
      preserveWorldCopy,
      scenes: [s5pPolarScene, s5pDatelineStrip],
    });
    assert.equal(layers.scenes.features.length, 2);
    for (const feature of layers.scenes.features) {
      assert.equal(feature.geometry.type, "MultiPolygon", `expected split MultiPolygon for ${feature.properties?.sceneId} (preserveWorldCopy=${preserveWorldCopy})`);
      const polys = (feature.geometry as { type: "MultiPolygon"; coordinates: Position[][][] }).coordinates;
      assert.ok(polys.length >= 2);
      for (const poly of polys) {
        for (const ring of poly) {
          for (let i = 0; i < ring.length; i += 1) {
            const [lon, lat] = ring[i]!;
            assert.ok(lon >= -180 - 1e-9 && lon <= 180 + 1e-9, `lon ${lon} out of [-180, 180]`);
            if (preserveWorldCopy) {
              assert.ok(Math.abs(lat) <= 85.051129 + 1e-9, `2D lat ${lat} exceeds Mercator limit`);
            }
            if (i > 0) {
              const prevLon = ring[i - 1]![0]!;
              assert.ok(Math.abs(lon - prevLon) <= 180 + 1e-9, `adjacent lon jump ${prevLon} -> ${lon} exceeds 180°`);
            }
          }
        }
      }
    }
  }
});

test("preserveWorldCopy still preserves ordinary local continuous antimeridian world copies (e.g. New Zealand)", () => {
  const nzScene: SceneRow = {
    scene_id: "S1A_NZ_LOCAL",
    product_key: "S1A_NZ_LOCAL",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV",
    acquisition_datetime: "2026-12-20T05:00:00Z",
    orbit_direction: "ASCENDING",
    footprint_bbox: { west: 174, south: -42, east: 184, north: -36, crs: "EPSG:4326" },
    footprint_geojson: {
      type: "Polygon",
      coordinates: [[[174, -42], [184, -42], [184, -36], [174, -36], [174, -42]]],
    },
  } as any;
  const layers = buildGlobeLayers({ preserveWorldCopy: true, scenes: [nzScene] });
  assert.equal(layers.scenes.features[0]?.geometry.type, "Polygon");
  const ring = (layers.scenes.features[0]?.geometry as { type: "Polygon"; coordinates: Position[][] }).coordinates[0]!;
  assert.equal(ring[1]![0], 184);
});

test("Antarctica Sentinel-5P polar fixture produces strictly simple rings with no retraced segments along +-85.051129", () => {
  const polarAntarcticaPolygon = {
    type: "Polygon" as const,
    coordinates: [[
      [-170, -80],
      [-80, -82],
      [10, -84],
      [100, -86],
      [170, -89.2],
      [-170, -80],
    ]],
  };

  for (const clampPolarLatitude of [true, false]) {
    const unwrapped = unwrapDatelineGeometry(polarAntarcticaPolygon, { clampPolarLatitude });
    assert.equal(unwrapped.type, "MultiPolygon");
    if (unwrapped.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
    assert.ok(unwrapped.coordinates.length >= 2);
    for (const poly of unwrapped.coordinates) {
      assert.equal(poly.length, 1);
      const ring = poly[0]!;
      assertValidSimpleClosedRing(ring as number[][]);
      for (let i = 0; i < ring.length; i += 1) {
        const [lon, lat] = ring[i]!;
        if (clampPolarLatitude) {
          assert.ok(Math.abs(lat!) <= 85.051129 + 1e-9, `clamped lat ${lat} exceeded Mercator limit`);
        }
        if (i > 0) {
          const prevLon = ring[i - 1]![0]!;
          assert.ok(Math.abs(lon! - prevLon!) <= 180 + 1e-9, `adjacent lon jump ${prevLon} -> ${lon} exceeded 180`);
        }
      }
    }
    if (clampPolarLatitude) {
      // The swath south of -85.051129 between lon 100 and 170 is clipped away rather than retraced.
      for (const poly of unwrapped.coordinates) {
        const bounds = ringBounds(poly[0]! as number[][]);
        assert.ok(
          bounds.east < 100 || bounds.west > 170,
          `unexpected ring spanning clipped-out polar gap [100, 170]: [${bounds.west}, ${bounds.east}]`,
        );
      }
    }
  }
});

test("fully polar antimeridian-spanning rectangle (87-89N) is cleanly discarded in 2D without restoring a >180 jump", () => {
  const fullyPolarRect = {
    type: "Polygon" as const,
    coordinates: [[[170, 87], [-170, 87], [-170, 89], [170, 89], [170, 87]]],
  };
  const clipped2d = unwrapDatelineGeometry(fullyPolarRect, { clampPolarLatitude: true });
  assert.deepEqual(clipped2d, { type: "MultiPolygon", coordinates: [] });

  const subPolarMidLat = {
    type: "Polygon" as const,
    coordinates: [[[170, 40], [-170, 40], [-170, 50], [170, 50], [170, 40]]],
  };
  const layers = buildGlobeLayers({
    preserveWorldCopy: true,
    scenes: [
      {
        scene_id: "FULLY_POLAR_RECT",
        product_key: "FULLY_POLAR_RECT",
        platform: "Sentinel-5P",
        product_type: "L2__O3____",
        beam_mode: "TROPOMI",
        polarization: "",
        orbit_direction: "ASCENDING",
        footprint_bbox: { west: -180, south: 87, east: 180, north: 89, crs: "EPSG:4326" },
        footprint_geojson: fullyPolarRect,
      } as any,
      {
        scene_id: "MID_LAT_DATELINE",
        product_key: "MID_LAT_DATELINE",
        platform: "Sentinel-1A",
        product_type: "GRD",
        beam_mode: "IW",
        polarization: "VV",
        orbit_direction: "ASCENDING",
        footprint_bbox: { west: -180, south: 40, east: 180, north: 50, crs: "EPSG:4326" },
        footprint_geojson: subPolarMidLat,
      } as any,
    ],
  });

  const polarFeature = layers.scenes.features.find((f) => f.properties?.sceneId === "FULLY_POLAR_RECT");
  assert.ok(polarFeature);
  assert.deepEqual(polarFeature.geometry, { type: "MultiPolygon", coordinates: [] });

  const midLatFeature = layers.scenes.features.find((f) => f.properties?.sceneId === "MID_LAT_DATELINE");
  assert.ok(midLatFeature);
  assert.equal(midLatFeature.geometry.type, "MultiPolygon");
  if (midLatFeature.geometry.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
  assert.equal(midLatFeature.geometry.coordinates.length, 2);
  for (const poly of midLatFeature.geometry.coordinates) {
    assertValidSimpleClosedRing(poly[0]! as number[][]);
  }
});

test("isSafeQuicklookOverlayBbox rejects antimeridian-wrapped and globe-spanning preview bboxes", () => {
  assert.equal(
    isSafeQuicklookOverlayBbox({ west: 101.8, south: 23.0, east: 102.7, north: 23.5, crs: "EPSG:4326" }),
    true,
  );
  // Real SWOT continental pass spanning ~44° latitude and ~8° longitude stays allowed.
  assert.equal(
    isSafeQuicklookOverlayBbox({ west: 31.7, south: -28.7, east: 39.9, north: 15.0, crs: "EPSG:4326" }),
    true,
  );
  // Planar antimeridian-expanded UTM60W bbox (~352° wide) must be blocked.
  assert.equal(
    isSafeQuicklookOverlayBbox({ west: -176, south: 64, east: 176, north: 72, crs: "EPSG:4326" }),
    false,
  );
  // Wrapped west > east bbox must be blocked from single-image stretching.
  assert.equal(
    isSafeQuicklookOverlayBbox({ west: 176, south: 64, east: -176, north: 72, crs: "EPSG:4326" }),
    false,
  );
  // Full-world fallback bbox must be blocked.
  assert.equal(
    isSafeQuicklookOverlayBbox({ west: -180, south: -90, east: 180, north: 90, crs: "EPSG:4326" }),
    false,
  );
});
