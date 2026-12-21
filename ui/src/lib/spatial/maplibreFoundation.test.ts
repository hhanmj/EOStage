import assert from "node:assert/strict";
import test from "node:test";
import {
  buildGlobeMapStyle,
  gcj02TileUrlTemplate,
  resolveGlobeBasemap,
} from "./globeProtocol.ts";
import {
  computeBboxSpanDeg,
  computeGeodesicAreaSqKm,
  computeSphericalCentroid,
  densifyGeodesicSegment,
  formatGeodesicArea,
  greatCircleAngleDeg,
  prepareGlobeGeometry,
} from "./maplibreGeometry.ts";
import {
  applyProjectionGuardrails,
  computeSceneFocusCamera,
  GLOBE_TERRAIN_MIN_ZOOM,
  safeMapPointerLonLat,
  shouldEnableTerrain,
  shouldResetPitchForLowZoomGlobe,
} from "./maplibreGuardrails.ts";
import {
  computeScissorRect,
  getActiveCompositorCount,
  MaskedRasterCompositor,
  type CompositorGlLike,
} from "./maskedRasterCompositor.ts";
import { AoiDrawStateMachine, hasSelfIntersection } from "./aoiDrawController.ts";

test("gcj02TileUrlTemplate returns platform-appropriate scheme and opt-in buildGlobeMapStyle uses it", () => {
  assert.equal(
    gcj02TileUrlTemplate("gaodeMap", { platform: "posix" }),
    "gcj02://localhost/gaodeMap/{z}/{x}/{y}",
  );
  assert.equal(
    gcj02TileUrlTemplate("gaodeSatellite", { platform: "windows" }),
    "http://gcj02.localhost/gaodeSatellite/{z}/{x}/{y}",
  );

  // Legacy default remains safe fallback.
  assert.equal(resolveGlobeBasemap("gaodeMap"), "arcgisSatellite");
  const fallbackStyle = buildGlobeMapStyle({ basemapKey: "gaodeMap" });
  assert.ok((fallbackStyle.sources?.basemap as any).tiles[0].includes("arcgisonline.com"));

  // Opt-in bridge enables gcj02:// protocol without shifting the world coordinate system.
  const bridgeStyle = buildGlobeMapStyle({
    basemapKey: "gaodeMap",
    allowGcj02Protocol: true,
    gcj02Platform: "posix",
    projection: "mercator",
  });
  assert.deepEqual(bridgeStyle.projection, { type: "mercator" });
  assert.deepEqual((bridgeStyle.sources?.basemap as any).tiles, [
    "gcj02://localhost/gaodeMap/{z}/{x}/{y}",
  ]);
});

test("prepareGlobeGeometry densifies edges >5 deg and splits antimeridian-crossing polygons", () => {
  const seg = densifyGeodesicSegment([0, 60], [60, 60], 5);
  assert.ok(seg.length > 5, `expected geodesic subdivision, got ${seg.length} points`);
  // Great-circle arc between (0, 60) and (60, 60) curves poleward above 60 deg.
  const maxLat = Math.max(...seg.map((p) => Number(p[1])));
  assert.ok(maxLat > 62, `expected poleward geodesic arch, got maxLat=${maxLat}`);
  for (let i = 0; i < seg.length - 1; i += 1) {
    const angle = greatCircleAngleDeg(
      [seg[i]![0]!, seg[i]![1]!],
      [seg[i + 1]![0]!, seg[i + 1]![1]!],
    );
    assert.ok(angle <= 5.01, `segment ${i} exceeds 5 deg: ${angle}`);
  }

  const crossing = {
    type: "Polygon" as const,
    coordinates: [[[170, -10], [-170, -10], [-170, 10], [170, 10], [170, -10]]],
  };
  const prepared = prepareGlobeGeometry(crossing, 5);
  assert.equal(prepared.type, "MultiPolygon");
  if (prepared.type !== "MultiPolygon") throw new Error("expected MultiPolygon");
  assert.equal(prepared.coordinates.length, 2);
  for (const poly of prepared.coordinates) {
    const ring = poly[0]!;
    assert.deepEqual(ring[0], ring.at(-1));
    for (const [lon] of ring) {
      assert.ok(lon! >= -180 && lon! <= 180, `lon out of RFC 7946 bounds: ${lon}`);
    }
  }
});

test("geodesic area, spherical centroid, and bbox span handle equator, high-lat, and dateline", () => {
  const eqArea = computeGeodesicAreaSqKm({ west: 0, south: 0, east: 1, north: 1 });
  assert.ok(eqArea > 12_000 && eqArea < 12_600, `expected ~12308 km^2, got ${eqArea}`);

  const hiLatArea = computeGeodesicAreaSqKm({ west: 0, south: 60, east: 1, north: 61 });
  assert.ok(hiLatArea < eqArea * 0.6, "high-latitude 1x1 deg cell must be much smaller than equatorial");
  assert.ok(formatGeodesicArea(0.0005).includes("m²"));
  assert.ok(formatGeodesicArea(eqArea).includes("km²"));

  const span = computeBboxSpanDeg({ west: -175, south: -5, east: 175, north: 5 });
  assert.equal(span.crossesAntimeridian, true);
  assert.equal(span.lonSpan, 10);

  const centroid = computeSphericalCentroid([
    [170, 0],
    [-170, 0],
  ]);
  assert.ok(centroid);
  assert.ok(Math.abs(Math.abs(centroid[0]) - 180) < 1e-6);
  assert.ok(Math.abs(centroid[1]) < 1e-6);
});

test("projection guardrails disable terrain at zoom < 9, reset pitch smoothly, and guard bearing", () => {
  assert.equal(shouldEnableTerrain({ projection: "mercator", terrainRequested: true, zoom: 14 }), false);
  assert.equal(shouldEnableTerrain({ projection: "globe", terrainRequested: true, zoom: GLOBE_TERRAIN_MIN_ZOOM - 0.1 }), false);
  assert.equal(shouldEnableTerrain({ projection: "globe", terrainRequested: true, zoom: GLOBE_TERRAIN_MIN_ZOOM }), true);
  assert.equal(shouldResetPitchForLowZoomGlobe({ projection: "globe", zoom: 4, pitch: 45 }), true);
  assert.equal(shouldResetPitchForLowZoomGlobe({ projection: "globe", zoom: 12, pitch: 45 }), false);
  assert.equal(shouldResetPitchForLowZoomGlobe({ projection: "mercator", zoom: 4, pitch: 45 }), false);

  const calls: { projection?: any; terrain?: any; ease?: any; layout?: Record<string, string> } = { layout: {} };
  const map = {
    getZoom: () => 5,
    getPitch: () => 50,
    getBearing: () => 27,
    setProjection: (p: any) => { calls.projection = p; },
    setTerrain: (t: any) => { calls.terrain = t; },
    easeTo: (e: any) => { calls.ease = e; },
    getLayer: () => ({}),
    setLayoutProperty: (id: string, name: string, value: string) => { calls.layout![`${id}:${name}`] = value; },
  };
  const result = applyProjectionGuardrails(map, {
    projection: "globe",
    terrainRequested: true,
    terrainSourceId: "globe-terrain",
    hillshadeLayerId: "globe-hillshade",
    switchProjection: true,
  });
  assert.deepEqual(result, { terrainActive: false, pitchReset: true });
  assert.deepEqual(calls.projection, { type: "globe" });
  assert.equal(calls.terrain, null);
  assert.equal(calls.layout!["globe-hillshade:visibility"], "none");
  assert.equal(calls.ease.pitch, 0);
  assert.equal(calls.ease.bearing, 27); // Preserves bearing (no auto-north-reset).
});

test("safeMapPointerLonLat and computeSceneFocusCamera handle outer-space and wide/dateline AOIs", () => {
  const identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
  const globeMap = {
    _camera: {
      projectedCamera: {
        projection: "globe" as const,
        globeness: 1,
        verticalPerspective: {
          projection: "vertical-perspective" as const,
          cameraPosition: [0, 0, 2],
          inverseModelViewProjectionMatrix: identity,
          width: 100,
          height: 100,
        },
      },
    },
    unproject: () => ({ lng: 99, lat: 99 }),
  };
  assert.equal(safeMapPointerLonLat({ map: globeMap, projection: "globe", point: { x: 200, y: 50 } }), null);
  assert.ok(safeMapPointerLonLat({ map: globeMap, projection: "globe", point: { x: 50, y: 50 } }));
  assert.deepEqual(safeMapPointerLonLat({ map: { unproject: () => ({ lng: 190, lat: 10 }) }, projection: "mercator", point: { x: 0, y: 0 } }), [-170, 10]);

  const wide = computeSceneFocusCamera({
    bbox: { west: -80, south: -10, east: 80, north: 20 },
    currentBearing: 18,
    width: 800,
  });
  assert.equal(wide?.kind, "flyTo");
  if (wide?.kind === "flyTo") {
    assert.equal(wide.bearing, 18);
    assert.ok(Math.abs(wide.center[0]) < 1e-6);
  }

  const local = computeSceneFocusCamera({
    bbox: { west: 114, south: 30, east: 115, north: 31 },
    currentBearing: 12,
    width: 800,
  });
  assert.equal(local?.kind, "fitBounds");
  if (local?.kind === "fitBounds") {
    assert.equal(local.bearing, 12);
    assert.deepEqual(local.bounds, [[114, 30], [115, 31]]);
  }
});

test("MaskedRasterCompositor uses WebGL scissor in a single context and restores state on error", () => {
  assert.deepEqual(computeScissorRect({ width: 1000, height: 600, splitRatio: 0.4, side: "left" }), [0, 0, 400, 600]);
  assert.deepEqual(computeScissorRect({ width: 1000, height: 600, splitRatio: 0.4, side: "right" }), [400, 0, 600, 600]);
  assert.deepEqual(computeScissorRect({ width: 1000, height: 600, splitRatio: 0.25, side: "top", orientation: "horizontal" }), [0, 450, 1000, 150]);
  assert.deepEqual(computeScissorRect({ width: 1000, height: 600, splitRatio: 0.25, side: "bottom", orientation: "horizontal" }), [0, 0, 1000, 450]);

  let scissorEnabled = false;
  let currentBox = [10, 20, 30, 40];
  const calls: string[] = [];
  const gl: CompositorGlLike = {
    SCISSOR_TEST: 0x0c11,
    SCISSOR_BOX: 0x0c10,
    canvas: { width: 1000, height: 600 },
    isEnabled: () => scissorEnabled,
    getParameter: () => [...currentBox],
    enable: () => { scissorEnabled = true; calls.push("enable"); },
    disable: () => { scissorEnabled = false; calls.push("disable"); },
    scissor: (x, y, w, h) => { currentBox = [x, y, w, h]; calls.push(`scissor:${x},${y},${w},${h}`); },
  };

  const beforeCount = getActiveCompositorCount();
  const comp = new MaskedRasterCompositor({
    id: "swipe-left",
    side: "left",
    splitRatio: 0.5,
    onRenderMasked: (_gl, rect) => {
      assert.deepEqual(rect, [0, 0, 500, 600]);
      throw new Error("boom");
    },
  });
  assert.equal(getActiveCompositorCount(), beforeCount + 1);
  assert.throws(() => comp.render(gl), /boom/);
  assert.equal(scissorEnabled, false);
  assert.deepEqual(currentBox, [10, 20, 30, 40]);

  comp.dispose();
  assert.equal(getActiveCompositorCount(), beforeCount);
});

test("AoiDrawStateMachine supports rect, polygon, vertex drag, midpoint insert, delete guard, sync, and area", () => {
  const m = new AoiDrawStateMachine();
  assert.equal(m.getMode(), "idle");

  // 1. Draw normal rectangle
  m.setMode("draw_rect");
  assert.equal(m.pointerDown([110, 30]), true);
  assert.equal(m.pointerMove([111, 31]), true);
  assert.ok(m.getAreaSqKm() > 10_000);
  const rectCommit = m.pointerUp([111, 31]);
  assert.equal(rectCommit?.kind, "bbox");
  if (rectCommit?.kind === "bbox") {
    assert.deepEqual(rectCommit.bbox, { west: 110, east: 111, south: 30, north: 31, crs: "EPSG:4326" });
  }

  // 2. Draw antimeridian rectangle -> canonical polygon
  m.pointerDown([175, -5]);
  const datelineCommit = m.pointerUp([-175, 5]);
  assert.equal(datelineCommit?.kind, "polygon");
  const geo = m.toGeoJson();
  assert.equal(geo.features[0]?.geometry.type, "MultiPolygon");

  // 3. Draw polygon with <3 vertices returns null
  m.setMode("draw_poly");
  m.click([114, 30]);
  m.click([115, 30]);
  assert.equal(m.finishPolygon(), null);

  // 4. Valid polygon draw + closeLoop
  m.click([114, 30]);
  m.click([115, 30]);
  m.click([115, 31]);
  const polyRes = m.click([114, 30], { closeLoop: true });
  assert.equal(polyRes?.kind, "polygon");
  if (polyRes?.kind === "polygon") {
    assert.equal(polyRes.ring.length, 4); // triangle + closing point
  }

  // 5. Switch to edit_vertex: verify midpoint & vertex handles exist
  m.setMode("edit_vertex");
  const editGeo = m.toGeoJson();
  const vertices = editGeo.features.filter((f) => f.properties?.kind === "vertex");
  const midpoints = editGeo.features.filter((f) => f.properties?.kind === "midpoint");
  assert.equal(vertices.length, 3);
  assert.equal(midpoints.length, 3);

  // Cannot delete vertex below 3
  assert.equal(m.deleteVertex(0), null);

  // Drag midpoint after index 0 -> inserts vertex #1 making a quad
  assert.equal(m.pointerDown([114.5, 29.8], { kind: "midpoint", insertAfterIndex: 0 }), true);
  m.pointerMove([114.5, 29.5]);
  const midCommit = m.pointerUp([114.5, 29.5]);
  assert.equal(midCommit?.kind, "polygon");
  if (midCommit?.kind === "polygon") {
    assert.equal(midCommit.ring.length, 5); // quad + closing point
    assert.ok(midCommit.ring.some(([lon, lat]) => Math.abs(lon - 114.5) < 1e-6 && Math.abs(lat - 29.5) < 1e-6));
  }

  // Drag existing vertex #0
  assert.equal(m.pointerDown([113.8, 30.1], { kind: "vertex", index: 0 }), true);
  const vCommit = m.pointerUp([113.5, 30.2]);
  assert.equal(vCommit?.kind, "polygon");
  assert.equal(m.snapshot().activeBbox?.west, 113.5);

  // Now deleting one vertex succeeds back to triangle
  const deleted = m.deleteVertex(1);
  assert.equal(deleted?.length, 4);

  // Bidirectional sync
  m.syncFromExternalBbox({ west: 100, south: 20, east: 102, north: 22, crs: "EPSG:4326" });
  assert.equal(m.snapshot().activeBbox?.west, 100);
  assert.ok(m.getAreaSqKm() > 40_000);
  m.clear();
  assert.equal(m.snapshot().activePolygon, null);
  assert.equal(m.getAreaSqKm(), 0);
});

test("AoiDrawStateMachine guards self-intersections, zero-area rings, and rolls back cancelled or invalid drags", () => {
  // Hourglass / bowtie self-intersecting quad
  assert.equal(
    hasSelfIntersection([[0, 0], [2, 2], [2, 0], [0, 2], [0, 0]]),
    true,
  );
  // Simple rectangle & dateline-crossing rectangle
  assert.equal(
    hasSelfIntersection([[0, 0], [2, 0], [2, 2], [0, 2], [0, 0]]),
    false,
  );
  assert.equal(
    hasSelfIntersection([[175, -5], [-175, -5], [-175, 5], [175, 5], [175, -5]]),
    false,
  );

  const m = new AoiDrawStateMachine();
  assert.equal(m.hasActiveTransient(), false);

  // Reject bowtie polygon draw without polluting activePolygon
  m.setMode("draw_poly");
  m.click([114, 30]);
  assert.equal(m.hasActiveTransient(), true);
  m.click([116, 32]);
  m.click([116, 30]);
  m.click([114, 32]);
  assert.equal(m.finishPolygon(), null);
  assert.equal(m.snapshot().activePolygon, null);
  assert.equal(m.hasActiveTransient(), false);

  // Reject collinear zero-area triangle
  m.click([114, 30]);
  m.click([115, 30]);
  m.click([116, 30]);
  assert.equal(m.finishPolygon(), null);
  assert.equal(m.snapshot().activePolygon, null);

  // Valid quad -> drag vertex across opposite edge (116,32)-(114,32) to create bowtie -> rollback!
  const original = [[114, 30], [116, 30], [116, 32], [114, 32], [114, 30]];
  m.syncFromExternalBbox({ west: 114, south: 30, east: 116, north: 32, crs: "EPSG:4326" });
  m.setMode("edit_vertex");
  assert.equal(m.pointerDown([114, 30], { kind: "vertex", index: 0 }), true);
  assert.equal(m.hasActiveTransient(), true);
  m.pointerMove([115, 33]); // edge (115,33)->(116,30) crosses (116,32)->(114,32)
  assert.equal(m.pointerUp([115, 33]), null);
  assert.equal(m.hasActiveTransient(), false);
  assert.deepEqual(m.snapshot().activePolygon, original);

  // Drag valid move, then cancelTransient (Escape) -> rollback to pre-drag snapshot!
  assert.equal(m.pointerDown([114, 30], { kind: "vertex", index: 0 }), true);
  m.pointerMove([113.5, 29.5]);
  assert.equal(m.snapshot().activeBbox?.west, 113.5);
  m.cancelTransient();
  assert.equal(m.hasActiveTransient(), false);
  assert.deepEqual(m.snapshot().activePolygon, original);
});

test("AoiDrawStateMachine deduplicates trailing click coordinate on dblclick finishPolygon", () => {
  const m = new AoiDrawStateMachine();
  m.setMode("draw_poly");
  m.click([114, 30]);
  m.click([115, 30]);
  m.click([115, 31]);
  // Browser emits click for the final vertex and then dblclick with the exact same coordinate.
  m.click([114, 31]);
  const ring = m.finishPolygon([114, 31]);
  assert.ok(ring !== null);
  assert.equal(ring!.length, 5);
  assert.deepEqual(ring, [
    [114, 30],
    [115, 30],
    [115, 31],
    [114, 31],
    [114, 30],
  ]);

  // Also works when double-clicking on the starting vertex after >=3 vertices.
  m.click([114, 30]);
  m.click([115, 30]);
  m.click([115, 31]);
  const closedOnStart = m.finishPolygon([114, 30]);
  assert.ok(closedOnStart !== null);
  assert.equal(closedOnStart!.length, 4);
});
