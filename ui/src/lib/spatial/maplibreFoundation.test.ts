import assert from "node:assert/strict";
import test from "node:test";
import {
  buildGlobeMapStyle,
  gcj02TileUrlTemplate,
  resolveGlobeBasemap,
} from "./globeProtocol.ts";
import { buildGlobeLayers } from "./globeLayers.ts";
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
  COMPASS_VISIBILITY_THRESHOLD_DEG,
  computeSceneFocusCamera,
  GLOBE_TERRAIN_MIN_ZOOM,
  NORTH_RESET_DURATION_MS,
  safeMapPointerLonLat,
  shouldEnableTerrain,
  shouldResetPitchForLowZoomGlobe,
  shouldShow3dCompass,
  snapMercatorNorthIfSkewed,
} from "./maplibreGuardrails.ts";
import {
  computeScissorRect,
  getActiveCompositorCount,
  MaskedRasterCompositor,
  type CompositorGlLike,
} from "./maskedRasterCompositor.ts";
import {
  AOI_FILL_LAYER_ID,
  AOI_LINE_CASING_LAYER_ID,
  AOI_LINE_LAYER_ID,
  AOI_MIDPOINTS_LAYER_ID,
  AOI_VERTICES_LAYER_ID,
  AoiDrawStateMachine,
  hasSelfIntersection,
  prepareAoiGeometryForProjection,
  syncAoiLayers,
} from "./aoiDrawController.ts";
import {
  MapLibreSwipeController,
  SWIPE_LEFT_LAYER_ID,
  SWIPE_RIGHT_LAYER_ID,
} from "./maplibreSwipeLayers.ts";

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

test("buildGlobeMapStyle routes Carto keyless fallback to Esri Gray Canvas", () => {
  const darkFallback = buildGlobeMapStyle({ basemapKey: "cartoDark", tiandituToken: "", cartoFallbackActive: true });
  const darkTiles: string[] = (darkFallback.sources as any).basemap.tiles;
  assert.ok(darkTiles.every((u) => u.includes("World_Dark_Gray_Base")));
  assert.equal((darkFallback.sources as any).basemap.attribution, "© Esri");

  const lightFallback = buildGlobeMapStyle({ basemapKey: "cartoLight", tiandituToken: "", cartoFallbackActive: true });
  const lightTiles: string[] = (lightFallback.sources as any).basemap.tiles;
  assert.ok(lightTiles.every((u) => u.includes("World_Light_Gray_Base")));
  assert.equal((lightFallback.sources as any).basemap.attribution, "© Esri");
});

test("MapLibreSwipeController isolates WebGL2 VAO, supports XYZ tiles in 2D/3D, and guards per-slot async races", async () => {
  const addedLayers = new Map<string, any>();
  let triggerRepaintCount = 0;
  let projectionType = "mercator";
  const fakeMap: any = {
    getLayer: (id: string) => addedLayers.get(id),
    addLayer: (layer: any) => { addedLayers.set(layer.id, layer); },
    removeLayer: (id: string) => { addedLayers.delete(id); },
    triggerRepaint: () => { triggerRepaintCount += 1; },
    getProjection: () => ({ type: projectionType }),
    getZoom: () => 5,
    getBounds: () => ({
      getWest: () => 110,
      getSouth: () => 28,
      getEast: () => 114,
      getNorth: () => 32,
    }),
    getCanvas: () => ({ width: 800, height: 600, clientWidth: 800, clientHeight: 600 }),
    project: ([lng, lat]: [number, number]) => ({ x: (lng - 110) * 100, y: (32 - lat) * 100 }),
  };

  const pending = new Map<string, Array<(img: any) => void>>();
  const loadedUrls: string[] = [];
  const loadImage = (url: string) => new Promise<any>((resolve) => {
    loadedUrls.push(url);
    const q = pending.get(url) ?? [];
    q.push(resolve);
    pending.set(url, q);
  });

  const controller = new MapLibreSwipeController(fakeMap, { loadImage });
  controller.sync({
    enabled: true,
    positionPct: 50,
    leftLayer: { id: "L1", url: "/mock/left-v1.png", bbox: { west: 110, south: 28, east: 114, north: 32, crs: "EPSG:4326" }, opacity: 0.9 },
    rightLayer: { id: "R1", url: "/mock-tiles/{z}/{x}/{y}.png", bbox: null, opacity: 0.85 },
  });
  assert.ok(addedLayers.has(SWIPE_LEFT_LAYER_ID));
  assert.ok(addedLayers.has(SWIPE_RIGHT_LAYER_ID));

  // Update ONLY leftLayer while rightLayer is still pending: per-slot loadSeq must NOT cancel rightLayer!
  controller.sync({
    enabled: true,
    positionPct: 50,
    leftLayer: { id: "L2", url: "/mock/left-v2.png", bbox: { west: 110, south: 28, east: 114, north: 32, crs: "EPSG:4326" }, opacity: 0.9 },
    rightLayer: { id: "R1", url: "/mock-tiles/{z}/{x}/{y}.png", bbox: null, opacity: 0.85 },
  });

  // Resolve newer left-v2 first, then stale left-v1 -> stale response must be ignored
  const imgV2 = { width: 256, height: 256, tag: "v2" };
  const imgV1 = { width: 256, height: 256, tag: "v1" };
  pending.get("/mock/left-v2.png")!.shift()!(imgV2);
  await Promise.resolve();
  const repaintsAfterV2 = triggerRepaintCount;
  pending.get("/mock/left-v1.png")!.shift()!(imgV1);
  await Promise.resolve();
  assert.equal(triggerRepaintCount, repaintsAfterV2, "stale left-v1 resolution must be discarded");

  // Mock WebGL2 context verifying VAO save/restore + bindVertexArray(null) + scissor + drawArrays
  const savedVao = { id: "maplibre-vao" };
  const vaoCalls: any[] = [];
  let drawCalls = 0;
  const fakeGl: any = {
    VERTEX_ARRAY_BINDING: 0x85b5,
    CURRENT_PROGRAM: 0x8b8d,
    ARRAY_BUFFER_BINDING: 0x8894,
    ACTIVE_TEXTURE: 0x84e0,
    TEXTURE_BINDING_2D: 0x8069,
    SCISSOR_TEST: 0x0c11,
    SCISSOR_BOX: 0x0c10,
    BLEND: 0x0be2,
    VERTEX_SHADER: 0x8b31,
    FRAGMENT_SHADER: 0x8b30,
    COMPILE_STATUS: 0x8b81,
    LINK_STATUS: 0x8b82,
    ARRAY_BUFFER: 0x8892,
    DYNAMIC_DRAW: 0x88e8,
    TEXTURE0: 0x84c0,
    TEXTURE_2D: 0x0de1,
    TEXTURE_MIN_FILTER: 0x2801,
    TEXTURE_MAG_FILTER: 0x2800,
    TEXTURE_WRAP_S: 0x2802,
    TEXTURE_WRAP_T: 0x2803,
    LINEAR: 0x2601,
    CLAMP_TO_EDGE: 0x812f,
    RGBA: 0x1908,
    UNSIGNED_BYTE: 0x1401,
    SRC_ALPHA: 0x0302,
    ONE_MINUS_SRC_ALPHA: 0x0303,
    FLOAT: 0x1406,
    TRIANGLES: 0x0004,
    drawingBufferWidth: 800,
    drawingBufferHeight: 600,
    canvas: { width: 800, height: 600 },
    getParameter: (p: number) => {
      if (p === 0x85b5) return savedVao;
      if (p === 0x84e0) return 0x84c0;
      if (p === 0x0c10) return new Int32Array([0, 0, 800, 600]);
      return null;
    },
    isEnabled: () => false,
    bindVertexArray: (vao: any) => { vaoCalls.push(vao); },
    createShader: () => ({}),
    shaderSource: () => {},
    compileShader: () => {},
    getShaderParameter: () => true,
    createProgram: () => ({}),
    attachShader: () => {},
    linkProgram: () => {},
    getProgramParameter: () => true,
    deleteShader: () => {},
    deleteProgram: () => {},
    createBuffer: () => ({}),
    deleteBuffer: () => {},
    bindBuffer: () => {},
    bufferData: () => {},
    createTexture: () => ({}),
    deleteTexture: () => {},
    bindTexture: () => {},
    texParameteri: () => {},
    texImage2D: () => {},
    activeTexture: () => {},
    useProgram: () => {},
    getUniformLocation: () => ({}),
    getAttribLocation: () => 0,
    uniformMatrix4fv: () => {},
    uniform1i: () => {},
    uniform1f: () => {},
    enableVertexAttribArray: () => {},
    disableVertexAttribArray: () => {},
    vertexAttribPointer: () => {},
    enable: () => {},
    disable: () => {},
    scissor: () => {},
    blendFunc: () => {},
    drawArrays: () => { drawCalls += 1; },
  };

  const leftLayer = addedLayers.get(SWIPE_LEFT_LAYER_ID);
  const rightLayer = addedLayers.get(SWIPE_RIGHT_LAYER_ID);
  leftLayer.onAdd?.(fakeMap, fakeGl);
  rightLayer.onAdd?.(fakeMap, fakeGl);

  // Render left static image in 2D mercator
  const identity = new Float32Array([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
  leftLayer.render(fakeGl, identity);
  assert.deepEqual(vaoCalls, [null, savedVao], "WebGL2 render must bindVertexArray(null) then restore saved VAO");
  assert.equal(drawCalls, 1);

  // Render right XYZ tile layer in 3D globe mode -> triggers tile fetches & projected grid draws
  projectionType = "globe";
  rightLayer.render(fakeGl, identity);
  const tileUrl = loadedUrls.find((u) => u.startsWith("/mock-tiles/5/"));
  assert.ok(tileUrl, "XYZ tile swipe layer must fetch tiles for current zoom/bounds");
  pending.get(tileUrl!)!.shift()!({ width: 256, height: 256 });
  await Promise.resolve();
  vaoCalls.length = 0;
  drawCalls = 0;
  rightLayer.render(fakeGl, identity);
  assert.deepEqual(vaoCalls, [null, savedVao], "3D globe tile swipe must also preserve WebGL2 VAO");
  assert.ok(drawCalls >= 1, "3D globe tile swipe must draw projected grid triangles");

  controller.dispose();
});

test("3D->2D guardrails cancel inertia, reset bearing+pitch to 0, respect reducedMotion, and lock 2D rotation handlers", () => {
  const mkMap = (opts: { zoom?: number; pitch?: number; bearing?: number; rotating?: boolean }) => {
    const log = { stops: 0, eases: [] as any[], dragRotate: true, touchPitch: true, touchRot: true, keyRot: true };
    const map = {
      getZoom: () => opts.zoom ?? 6,
      getPitch: () => opts.pitch ?? 0,
      getBearing: () => opts.bearing ?? 0,
      isRotating: () => Boolean(opts.rotating),
      stop: () => { log.stops += 1; },
      setProjection: () => {},
      setTerrain: () => {},
      easeTo: (e: any) => { log.eases.push(e); },
      dragRotate: { disable: () => { log.dragRotate = false; } },
      touchPitch: { disable: () => { log.touchPitch = false; }, enable: () => { log.touchPitch = true; } },
      touchZoomRotate: { disableRotation: () => { log.touchRot = false; }, enableRotation: () => { log.touchRot = true; } },
      keyboard: { disableRotation: () => { log.keyRot = false; }, enableRotation: () => { log.keyRot = true; } },
    };
    return { map, log };
  };

  // Rotated + tilted 3D -> 2D resets both bearing and pitch to 0 with NORTH_RESET_DURATION_MS
  const rotated = mkMap({ zoom: 8, pitch: 45, bearing: -37.5 });
  const r1 = applyProjectionGuardrails(rotated.map, {
    projection: "mercator",
    previousProjection: "globe",
    terrainRequested: true,
    terrainSourceId: "globe-terrain",
    switchProjection: true,
    reducedMotion: false,
  });
  assert.deepEqual(r1, { terrainActive: false, pitchReset: true });
  assert.equal(rotated.log.stops, 1);
  assert.deepEqual(rotated.log.eases, [{ bearing: 0, pitch: 0, duration: NORTH_RESET_DURATION_MS }]);
  assert.equal(rotated.log.dragRotate, false);
  assert.equal(rotated.log.touchPitch, false);
  assert.equal(rotated.log.touchRot, false);
  assert.equal(rotated.log.keyRot, false);

  // Bearing-only (pitch 0) and small pitch (0.8 deg) still reset on 3D -> 2D, and reducedMotion sets duration: 0
  const bearingOnly = mkMap({ zoom: 8, pitch: 0, bearing: 14.2 });
  applyProjectionGuardrails(bearingOnly.map, {
    projection: "mercator",
    previousProjection: "globe",
    terrainRequested: false,
    terrainSourceId: "globe-terrain",
    switchProjection: true,
    reducedMotion: true,
  });
  assert.equal(bearingOnly.log.stops, 1);
  assert.deepEqual(bearingOnly.log.eases, [{ bearing: 0, pitch: 0, duration: 0 }]);

  // Active 3D rotation inertia crossing 0 deg still gets stopped and pinned to 0 on 3D -> 2D
  const inertia = mkMap({ zoom: 8, pitch: 0, bearing: 0, rotating: true });
  applyProjectionGuardrails(inertia.map, {
    projection: "mercator",
    previousProjection: "globe",
    terrainRequested: false,
    terrainSourceId: "globe-terrain",
    switchProjection: true,
  });
  assert.equal(inertia.log.stops, 1);
  assert.deepEqual(inertia.log.eases, [{ bearing: 0, pitch: 0, duration: NORTH_RESET_DURATION_MS }]);

  // Already flat north-up 2D or 3D -> 2D with no rotation must NOT interrupt active camera fits
  const clean = mkMap({ zoom: 8, pitch: 0, bearing: 0, rotating: false });
  applyProjectionGuardrails(clean.map, {
    projection: "mercator",
    previousProjection: "globe",
    terrainRequested: false,
    terrainSourceId: "globe-terrain",
    switchProjection: true,
  });
  assert.equal(clean.log.stops, 0);
  assert.equal(clean.log.eases.length, 0);

  // Switching back to 3D globe re-enables touchPitch, touch rotation, and keyboard rotation, keeping dragRotate disabled
  const backTo3d = mkMap({ zoom: 11, pitch: 0, bearing: 22 });
  backTo3d.log.touchPitch = false;
  backTo3d.log.touchRot = false;
  backTo3d.log.keyRot = false;
  applyProjectionGuardrails(backTo3d.map, {
    projection: "globe",
    previousProjection: "mercator",
    terrainRequested: true,
    terrainSourceId: "globe-terrain",
    switchProjection: true,
  });
  assert.equal(backTo3d.log.dragRotate, false);
  assert.equal(backTo3d.log.touchPitch, true);
  assert.equal(backTo3d.log.touchRot, true);
  assert.equal(backTo3d.log.keyRot, true);
  assert.equal(backTo3d.log.eases.length, 0, "2D->3D at zoom 11 must preserve bearing and pitch");
});

test("shouldShow3dCompass obeys 3D-only mode and >0.5 deg threshold with wraparound normalization", () => {
  assert.equal(COMPASS_VISIBILITY_THRESHOLD_DEG, 0.5);
  assert.equal(shouldShow3dCompass({ globeMode: false, bearing: 45, pitch: 60 }), false);
  assert.equal(shouldShow3dCompass({ globeMode: true, bearing: 0, pitch: 0 }), false);
  assert.equal(shouldShow3dCompass({ globeMode: true, bearing: 0.5, pitch: 0.5 }), false);
  assert.equal(shouldShow3dCompass({ globeMode: true, bearing: 359.8, pitch: 0 }), false);
  assert.equal(shouldShow3dCompass({ globeMode: true, bearing: 0.6, pitch: 0 }), true);
  assert.equal(shouldShow3dCompass({ globeMode: true, bearing: -1.2, pitch: 0 }), true);
  assert.equal(shouldShow3dCompass({ globeMode: true, bearing: 0, pitch: 0.6 }), true);
  assert.equal(shouldShow3dCompass({ globeMode: true, bearing: 358, pitch: 0 }), true);
});

test("3D->2D guardrails also stop isPitching and isMoving inertia, and snapMercatorNorthIfSkewed snaps synchronously", () => {
  for (const kind of ["pitching", "moving"] as const) {
    let stops = 0;
    const eases: any[] = [];
    const map = {
      getZoom: () => 8,
      getPitch: () => 0,
      getBearing: () => 0,
      isRotating: () => false,
      isPitching: () => kind === "pitching",
      isMoving: () => kind === "moving",
      stop: () => { stops += 1; },
      easeTo: (e: any) => { eases.push(e); },
    };
    applyProjectionGuardrails(map, {
      projection: "mercator",
      previousProjection: "globe",
      terrainRequested: false,
      terrainSourceId: "globe-terrain",
      switchProjection: true,
    });
    assert.equal(stops, 1, `leavingGlobe must stop ${kind} inertia`);
    assert.deepEqual(eases, [{ bearing: 0, pitch: 0, duration: NORTH_RESET_DURATION_MS }]);
  }

  let snaps = 0;
  let stops = 0;
  const skewed = {
    getBearing: () => 18,
    getPitch: () => 22,
    stop: () => { stops += 1; },
    jumpTo: (e: any) => {
      assert.deepEqual(e, { bearing: 0, pitch: 0 });
      snaps += 1;
    },
  };
  assert.equal(snapMercatorNorthIfSkewed(skewed), true);
  assert.equal(stops, 1);
  assert.equal(snaps, 1);

  const flat = {
    getBearing: () => 0,
    getPitch: () => 0,
    stop: () => { stops += 1; },
    jumpTo: () => { snaps += 1; },
  };
  assert.equal(snapMercatorNorthIfSkewed(flat), false);
  assert.equal(stops, 1);
  assert.equal(snaps, 1);
});

test("applyProjectionGuardrails skips redundant setTerrain and hillshade writes when zoomend leaves terrain state unchanged", () => {
  let setTerrainCalls = 0;
  let setLayoutCalls = 0;
  let currentZoom = 10;
  const map = {
    getZoom: () => currentZoom,
    getPitch: () => 0,
    getBearing: () => 0,
    setTerrain: () => { setTerrainCalls += 1; },
    getLayer: () => ({}),
    setLayoutProperty: () => { setLayoutCalls += 1; },
  };

  // Initial sync at Z10 with terrain enabled -> applies once.
  const first = applyProjectionGuardrails(map, {
    projection: "globe",
    previousTerrainActive: null,
    terrainRequested: true,
    terrainSourceId: "globe-terrain",
    hillshadeLayerId: "globe-hillshade",
  });
  assert.equal(first.terrainActive, true);
  assert.equal(setTerrainCalls, 1);
  assert.equal(setLayoutCalls, 1);

  // Another zoomend at Z10 (still active) -> zero redundant writes.
  const second = applyProjectionGuardrails(map, {
    projection: "globe",
    previousTerrainActive: first.terrainActive,
    terrainRequested: true,
    terrainSourceId: "globe-terrain",
    hillshadeLayerId: "globe-hillshade",
  });
  assert.equal(second.terrainActive, true);
  assert.equal(setTerrainCalls, 1);
  assert.equal(setLayoutCalls, 1);

  // Zooming out to Z8 drops below GLOBE_TERRAIN_MIN_ZOOM (9) -> transitions once to false.
  currentZoom = 8;
  const third = applyProjectionGuardrails(map, {
    projection: "globe",
    previousTerrainActive: second.terrainActive,
    terrainRequested: true,
    terrainSourceId: "globe-terrain",
    hillshadeLayerId: "globe-hillshade",
  });
  assert.equal(third.terrainActive, false);
  assert.equal(setTerrainCalls, 2);
  assert.equal(setLayoutCalls, 2);

  // Zooming out further to Z7 (still false) -> zero redundant writes.
  currentZoom = 7;
  const fourth = applyProjectionGuardrails(map, {
    projection: "globe",
    previousTerrainActive: third.terrainActive,
    terrainRequested: true,
    terrainSourceId: "globe-terrain",
    hillshadeLayerId: "globe-hillshade",
  });
  assert.equal(fourth.terrainActive, false);
  assert.equal(setTerrainCalls, 2);
  assert.equal(setLayoutCalls, 2);
});

test("antimeridian 170E to -170W rectangle stays 20 degrees wide across ±180 in both mercator and globe projections", () => {
  const rectGeom = {
    type: "Polygon" as const,
    coordinates: [[[170, 10], [-170, 10], [-170, 20], [170, 20], [170, 10]]],
  };

  for (const projection of ["mercator", "globe"] as const) {
    const out = prepareAoiGeometryForProjection(rectGeom, projection);
    assert.equal(out.type, "MultiPolygon", `${projection}: must split across antimeridian`);
    const allLons: number[] = [];
    for (const poly of out.coordinates) {
      for (const ring of poly) {
        for (const pt of ring) {
          allLons.push(Number(pt[0]));
        }
      }
    }
    assert.ok(allLons.every((lon) => Math.abs(lon) >= 170 - 1e-6), `${projection}: must never wrap through 0° meridian, got ${JSON.stringify(allLons)}`);
    assert.ok(allLons.some((lon) => lon > 170 && lon <= 180), `${projection}: eastern half must be in [170, 180]`);
    assert.ok(allLons.some((lon) => lon < -170 && lon >= -180), `${projection}: western half must be in [-180, -170]`);
  }

  // Live draw_rect preview must also avoid wrapping 340° across 0°
  const m = new AoiDrawStateMachine();
  m.setMode("draw_rect");
  m.pointerDown([170, 10]);
  m.pointerMove([-170, 20]);
  for (const projection of ["mercator", "globe"] as const) {
    const preview = m.toGeoJson(projection);
    const geom = preview.features[0]?.geometry;
    assert.equal(geom?.type, "MultiPolygon", `${projection}: live draw_rect preview must split across ±180°`);
  }

  // syncAoiLayers must render white core + deep charcoal casing + white/charcoal handles
  const addedLayers = new Map<string, Record<string, unknown>>();
  const fakeMap = {
    getSource: () => undefined,
    addSource: () => {},
    getLayer: (id: string) => addedLayers.get(id),
    addLayer: (def: Record<string, unknown>) => { addedLayers.set(String(def.id), def); },
  };
  syncAoiLayers(fakeMap as never, { type: "FeatureCollection", features: [] });
  assert.equal((addedLayers.get(AOI_FILL_LAYER_ID)?.paint as Record<string, unknown>)["fill-opacity"], 0);
  assert.equal((addedLayers.get(AOI_LINE_CASING_LAYER_ID)?.paint as Record<string, unknown>)["line-color"], "#0f172a");
  assert.equal((addedLayers.get(AOI_LINE_CASING_LAYER_ID)?.paint as Record<string, unknown>)["line-width"], 5);
  assert.equal((addedLayers.get(AOI_LINE_LAYER_ID)?.paint as Record<string, unknown>)["line-color"], "#ffffff");
  assert.equal((addedLayers.get(AOI_LINE_LAYER_ID)?.paint as Record<string, unknown>)["line-width"], 2.5);
  assert.equal((addedLayers.get(AOI_MIDPOINTS_LAYER_ID)?.paint as Record<string, unknown>)["circle-stroke-color"], "#0f172a");
  assert.equal((addedLayers.get(AOI_VERTICES_LAYER_ID)?.paint as Record<string, unknown>)["circle-color"], "#ffffff");
  assert.equal((addedLayers.get(AOI_VERTICES_LAYER_ID)?.paint as Record<string, unknown>)["circle-stroke-color"], "#0f172a");
});

test("committed antimeridian rectangle through buildGlobeLayers keeps constant-latitude parallels on 3D globe", () => {
  const antimeridianRect = {
    type: "Polygon" as const,
    coordinates: [[[170, 50], [-170, 50], [-170, 60], [170, 60], [170, 50]]],
  };
  const committed = buildGlobeLayers({
    preserveWorldCopy: false,
    aoiGeometry: antimeridianRect as never,
    scenes: [],
  });
  const committedGeom = committed.aoi.features[0]?.geometry;
  assert.equal(committedGeom?.type, "MultiPolygon");

  const rendered = prepareAoiGeometryForProjection(committedGeom!, "globe");
  const direct = prepareAoiGeometryForProjection(antimeridianRect, "globe");
  assert.deepEqual(rendered, direct, "committed buildGlobeLayers AOI must match draw_rect preview point-for-point");

  assert.equal(rendered.type, "MultiPolygon");
  for (const poly of rendered.coordinates) {
    const ring = poly[0]!;
    // Must be densified (more than the 5 corner points) and never bow off 50°N / 60°N.
    assert.ok(ring.length > 5, "antimeridian rectangle must be densified along parallels");
    for (const pt of ring) {
      const lat = Number(pt[1]);
      assert.ok(lat >= 50 - 1e-9 && lat <= 60 + 1e-9, `vertex bowed outside [50, 60]: ${lat}`);
    }
    const northPts = ring.filter((pt) => Math.abs(Number(pt[1]) - 60) <= 1e-6);
    const southPts = ring.filter((pt) => Math.abs(Number(pt[1]) - 50) <= 1e-6);
    assert.ok(northPts.length >= 4, "north parallel must contain densified constant-latitude vertices");
    assert.ok(southPts.length >= 4, "south parallel must contain densified constant-latitude vertices");
  }
});

test("P2-5: computeSceneFocusCamera clamps minor polar overshoot to [-90, 90] and rejects unprojected |lat| > 90.5", () => {
  // Minor polar floating-point overshoot (e.g. north: 90.0001) clamps safely into [-90, 90]
  const polarSmall = computeSceneFocusCamera({
    bbox: { west: 10, south: 82, east: 20, north: 90.0001, crs: "EPSG:4326" },
    currentBearing: 0,
    width: 800,
  });
  assert.ok(polarSmall !== null);
  assert.equal(polarSmall.kind, "fitBounds");
  if (polarSmall.kind === "fitBounds") {
    assert.equal(polarSmall.bounds[0][1], 82);
    assert.equal(polarSmall.bounds[1][1], 90);
  }

  // Wide polar overshoot (flyTo path) clamps center latitude safely into [-90, 90]
  const polarWide = computeSceneFocusCamera({
    bbox: { west: -120, south: -90.2, east: 120, north: -75, crs: "EPSG:4326" },
    geojson: {
      type: "Polygon",
      coordinates: [[[-120, -90.2], [120, -90.2], [120, -75], [-120, -75], [-120, -90.2]]],
    },
    currentBearing: 12,
    width: 800,
  });
  assert.ok(polarWide !== null);
  assert.equal(polarWide.kind, "flyTo");
  if (polarWide.kind === "flyTo") {
    assert.ok(polarWide.center[1] >= -90 && polarWide.center[1] <= 90);
  }

  // Unprojected meter coordinates or |lat| > 90.5 are rejected cleanly (returns null instead of throwing in MapLibre)
  assert.equal(
    computeSceneFocusCamera({
      bbox: { west: 500000, south: 3500000, east: 600000, north: 3600000, crs: "EPSG:4326" },
      currentBearing: 0,
      width: 800,
    }),
    null,
  );
  assert.equal(
    computeSceneFocusCamera({
      bbox: { west: 10, south: 80, east: 20, north: 91.2, crs: "EPSG:4326" },
      currentBearing: 0,
      width: 800,
    }),
    null,
  );
});
