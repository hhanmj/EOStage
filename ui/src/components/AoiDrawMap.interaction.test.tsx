import "../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../test-utils/render-harness";
import { AoiDrawMap } from "./AoiDrawMap";
import type { MapLibreRuntime } from "../lib/spatial/maplibreRuntime";
import type { Bbox } from "../lib/bridge";

test.afterEach(() => cleanup());

function createFakeMapLibreRuntime() {
  const handlers = new Map<string, Set<(...args: any[]) => void>>();
  const sources = new Map<string, any>();
  const layers = new Map<string, any>();
  const state = {
    maps: 0,
    removed: 0,
    zoom: 10,
    pitch: 0,
    bearing: 0,
    projections: [] as any[],
    terrains: [] as any[],
    fits: [] as any[],
    flies: [] as any[],
    styles: [] as any[],
    eases: [] as any[],
    jumps: [] as any[],
    stops: 0,
    dragPan: true,
    doubleClickZoom: true,
    queryResult: [] as any[],
    camera: null as any,
    canvas: { style: { cursor: "" } },
    container: null as HTMLElement | null,
  };

  class FakeMap {
    _camera: any = null;
    constructor(options: any) {
      state.maps += 1;
      state.container = options.container ?? null;
      state.styles.push(options.style);
      state.zoom = options.zoom ?? 6;
      state.pitch = options.pitch ?? 0;
      state.bearing = options.bearing ?? 0;
      sources.clear();
      layers.clear();
      for (const l of options.style?.layers ?? []) layers.set(l.id, l);
      queueMicrotask(() => {
        for (const cb of handlers.get("style.load") ?? []) cb();
      });
    }
    on(event: string, cb: (...args: any[]) => void) {
      const set = handlers.get(event) ?? new Set();
      set.add(cb);
      handlers.set(event, set);
      return this;
    }
    off(event: string, cb: (...args: any[]) => void) {
      handlers.get(event)?.delete(cb);
      return this;
    }
    emit(event: string, payload?: any) {
      this._camera = state.camera;
      for (const cb of handlers.get(event) ?? []) cb(payload);
    }
    setStyle(style: any) {
      state.styles.push(style);
      sources.clear();
      layers.clear();
      for (const l of style?.layers ?? []) layers.set(l.id, l);
      queueMicrotask(() => {
        for (const cb of handlers.get("style.load") ?? []) cb();
      });
    }
    setProjection(p: any) { state.projections.push(p); }
    setTerrain(t: any) { state.terrains.push(t); }
    setSky() {}
    setLayoutProperty() {}
    setPaintProperty() {}
    getSource(id: string) { return sources.get(id); }
    addSource(id: string, src: any) {
      sources.set(id, {
        ...src,
        setData(this: any, data: any) { this.data = data; },
        updateImage(this: any, update: any) { this.image = update.image; },
      });
    }
    removeSource(id: string) { sources.delete(id); }
    getLayer(id: string) { return layers.get(id); }
    addLayer(layer: any) { layers.set(layer.id, layer); }
    removeLayer(id: string) { layers.delete(id); }
    moveLayer() {}
    fitBounds(bounds: any, opts: any) {
      state.fits.push({ bounds, opts });
      state.bearing = opts?.bearing ?? 0;
      if (opts?.pitch !== undefined) state.pitch = opts.pitch;
    }
    flyTo(opts: any) {
      state.flies.push(opts);
      state.bearing = opts?.bearing ?? state.bearing;
      if (opts?.pitch !== undefined) state.pitch = opts.pitch;
    }
    stop() { state.stops += 1; }
    jumpTo(opts: any) {
      state.jumps.push(opts);
      state.pitch = opts?.pitch ?? state.pitch;
      state.bearing = opts?.bearing ?? state.bearing;
      this.emit("move");
      this.emit("rotate");
      this.emit("pitch");
    }
    easeTo(opts: any) {
      state.eases.push(opts);
      state.pitch = opts?.pitch ?? state.pitch;
      state.bearing = opts?.bearing ?? state.bearing;
      this.emit("move");
      this.emit("rotate");
      this.emit("pitch");
    }
    zoomIn() { state.zoom += 1; }
    zoomOut() { state.zoom -= 1; }
    getZoom() { return state.zoom; }
    getPitch() { return state.pitch; }
    getBearing() { return state.bearing; }
    getCanvas() { return state.canvas; }
    getContainer() { return state.container; }
    resize() {}
    project(coord: [number, number]) { return { x: coord[0] * 10, y: coord[1] * 10 }; }
    unproject(pt: [number, number]) { return { lng: pt[0], lat: pt[1] }; }
    queryRenderedFeatures() { return state.queryResult; }
    scrollZoom = { setWheelZoomRate() {}, setZoomRate() {} };
    touchZoomRotate = { setZoomRate() {} };
    dragPan = {
      isEnabled: () => state.dragPan,
      enable: () => { state.dragPan = true; },
      disable: () => { state.dragPan = false; },
    };
    doubleClickZoom = {
      isEnabled: () => state.doubleClickZoom,
      enable: () => { state.doubleClickZoom = true; },
      disable: () => { state.doubleClickZoom = false; },
    };
    remove() { state.removed += 1; }
  }

  let liveMap: FakeMap | null = null;
  const runtime: MapLibreRuntime = {
    Map: class extends FakeMap {
      constructor(opts: any) {
        super(opts);
        liveMap = this;
      }
    } as any,
  };

  return {
    runtime,
    state,
    sources,
    layers,
    getMap: () => liveMap!,
  };
}

test("AoiDrawMap mounts MapLibre (no Leaflet), toggles 2D/3D projection in place, and draws/edits polygons", async () => {
  const fake = createFakeMapLibreRuntime();
  let drawnRect: Bbox | null = null;
  let drawnRing: [number, number][] | null = null;

  const view = render(
    <AoiDrawMap
      bbox={{ west: 114, south: 30, east: 115, north: 31 }}
      mode="polygon"
      drawActive
      providerKey="gaodeMap"
      onRectDraw={(b) => { drawnRect = b; }}
      onPolygonDraw={(r) => { drawnRing = r; }}
      loadRuntime={async () => fake.runtime}
    />,
  );

  await waitFor(() => assert.equal(fake.state.maps, 1));
  await waitFor(() => assert.equal(fake.sources.has("aoi"), true));
  assert.equal(view.container.querySelector(".leaflet-container"), null);
  assert.equal(view.getByTestId("aoi-draw-map").getAttribute("data-map-engine"), "maplibre");
  assert.ok((fake.state.styles[0].sources.basemap.tiles[0] as string).includes("gcj02"));

  // Single-instance projection toggle: mercator <-> globe without creating a second map.
  const toggleBtn = view.getByTestId("aoi-draw-map-projection-toggle");
  assert.equal(toggleBtn.getAttribute("aria-pressed"), "false");
  fireEvent.click(toggleBtn);
  await waitFor(() => assert.equal(toggleBtn.getAttribute("aria-pressed"), "true"));
  assert.equal(fake.state.maps, 1);
  assert.equal(fake.state.projections.at(-1)?.type, "globe");
  fireEvent.click(toggleBtn);
  await waitFor(() => assert.equal(toggleBtn.getAttribute("aria-pressed"), "false"));
  assert.equal(fake.state.maps, 1);
  assert.equal(fake.state.projections.at(-1)?.type, "mercator");

  // Draw a polygon using real browser click + same-coordinate dblclick sequence and confirm callback fires.
  act(() => {
    fake.getMap().emit("click", { point: { x: 114, y: 30 }, originalEvent: { detail: 1 } });
    fake.getMap().emit("click", { point: { x: 115, y: 30 }, originalEvent: { detail: 1 } });
    fake.getMap().emit("click", { point: { x: 115, y: 31 }, originalEvent: { detail: 1 } });
    fake.getMap().emit("click", { point: { x: 114, y: 31 }, originalEvent: { detail: 1 } });
    fake.getMap().emit("dblclick", { point: { x: 114, y: 31 }, preventDefault() {} });
  });
  await waitFor(() => assert.ok(drawnRing !== null));
  assert.equal(drawnRing!.length, 5);
  assert.ok(view.getByTestId("aoi-draw-map-area-readout").textContent?.includes("km²"));

  // Switch to edit_vertex mode and drag vertex 0.
  fireEvent.click(view.getByTestId("aoi-draw-map-edit-vertex-btn"));
  await waitFor(() => assert.equal(view.getByTestId("aoi-draw-map-edit-vertex-btn").getAttribute("aria-pressed"), "true"));
  fake.state.queryResult = [{ properties: { kind: "vertex", index: 0 } }];
  act(() => {
    fake.getMap().emit("mousedown", { point: { x: 113.5, y: 30.2 }, preventDefault() {} });
    fake.getMap().emit("mouseup", { point: { x: 113.5, y: 30.2 } });
  });
  assert.ok(drawnRing!.some(([lon]) => Math.abs(lon - 113.5) < 1e-6));

  // Verify off-globe click guard ignores outer-space clicks.
  fake.state.camera = {
    projectedCamera: {
      projection: "globe",
      globeness: 1,
      verticalPerspective: {
        projection: "vertical-perspective",
        cameraPosition: [0, 0, 2],
        inverseModelViewProjectionMatrix: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
        width: 100,
        height: 100,
      },
    },
  };
  fireEvent.click(toggleBtn);
  fireEvent.click(view.getByTestId("aoi-draw-map-edit-vertex-btn"));
  await waitFor(() => assert.equal(fake.state.projections.at(-1)?.type, "globe"));
  const beforeVertices = (fake.sources.get("aoi").data.features as any[]).filter((f) => f.properties?.kind === "vertex").length;
  act(() => {
    fake.getMap().emit("click", { point: { x: 200, y: 50 }, originalEvent: { detail: 1 } });
  });
  const afterVertices = (fake.sources.get("aoi").data.features as any[]).filter((f) => f.properties?.kind === "vertex").length;
  assert.equal(afterVertices, beforeVertices);

  // Attribution popover shows MapLibre.
  fireEvent.click(view.getByTestId("aoi-draw-map-attribution-btn"));
  assert.ok(view.getByTestId("aoi-draw-map-attribution-popover").textContent?.includes("MapLibre"));
  assert.equal(drawnRect, null);

  view.unmount();
  assert.equal(fake.state.removed, 1);
});

test("AoiDrawMap capture-phase Escape cancels active sketch without closing parent modal, then passes through when idle", async () => {
  const fake = createFakeMapLibreRuntime();
  let modalCloseCount = 0;
  const onModalKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape") modalCloseCount += 1;
  };
  window.addEventListener("keydown", onModalKeyDown);
  try {
    const view = render(
      <AoiDrawMap
        bbox={{ west: 114, south: 30, east: 115, north: 31 }}
        mode="polygon"
        drawActive
        loadRuntime={async () => fake.runtime}
      />,
    );
    await waitFor(() => assert.equal(fake.sources.has("aoi"), true));

    // Start a polygon sketch (2 vertices) -> Escape cancels sketch ONLY.
    act(() => {
      fake.getMap().emit("click", { point: { x: 114, y: 30 }, originalEvent: { detail: 1 } });
      fake.getMap().emit("click", { point: { x: 115, y: 30 }, originalEvent: { detail: 1 } });
    });
    const activeVertices = (fake.sources.get("aoi").data.features as any[]).filter((f) => f.properties?.kind === "vertex").length;
    assert.equal(activeVertices, 2);

    act(() => {
      window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", cancelable: true, bubbles: true }));
    });
    assert.equal(modalCloseCount, 0);
    const clearedVertices = (fake.sources.get("aoi").data.features as any[]).filter((f) => f.properties?.kind === "vertex").length;
    assert.equal(clearedVertices, 0);

    // No active sketch -> Escape reaches parent modal listener normally.
    act(() => {
      window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", cancelable: true, bubbles: true }));
    });
    assert.equal(modalCloseCount, 1);

    // Verify outside-canvas pointerup cancels active rect drag (zero stale sketch).
    view.rerender(
      <AoiDrawMap
        bbox={{ west: 114, south: 30, east: 115, north: 31 }}
        mode="rect"
        drawActive
        loadRuntime={async () => fake.runtime}
      />,
    );
    act(() => {
      fake.getMap().emit("mousedown", { point: { x: 114, y: 30 }, preventDefault() {} });
      fake.getMap().emit("mousemove", { point: { x: 114.6, y: 30.6 } });
    });
    assert.equal(
      (fake.sources.get("aoi").data.features as any[]).some((f) => f.properties?.sketch === true),
      true,
    );
    act(() => {
      window.dispatchEvent(new window.MouseEvent("pointerup", { bubbles: true }));
    });
    assert.equal(
      (fake.sources.get("aoi").data.features as any[]).some((f) => f.properties?.sketch === true),
      false,
    );

    // Verify edit_vertex outside-canvas pointerup rolls back drag and restores dragPan + cursor.
    view.rerender(
      <AoiDrawMap
        bbox={{ west: 114, south: 30, east: 115, north: 31 }}
        mode="polygon"
        drawActive
        loadRuntime={async () => fake.runtime}
      />,
    );
    fireEvent.click(view.getByTestId("aoi-draw-map-edit-vertex-btn"));
    await waitFor(() => assert.equal(view.getByTestId("aoi-draw-map-edit-vertex-btn").getAttribute("aria-pressed"), "true"));
    fake.state.queryResult = [{ properties: { kind: "vertex", index: 0 } }];
    act(() => {
      fake.getMap().emit("mousedown", { point: { x: 114, y: 30 }, preventDefault() {} });
      fake.getMap().emit("mousemove", { point: { x: 113, y: 29 } });
    });
    assert.equal(fake.state.dragPan, false);
    assert.equal(fake.state.canvas.style.cursor, "grabbing");
    act(() => {
      window.dispatchEvent(new window.MouseEvent("pointerup", { bubbles: true }));
    });
    assert.equal(fake.state.dragPan, true);
    assert.equal(fake.state.canvas.style.cursor, "grab");

    // Exiting draw mode restores dragPan cleanly.
    view.rerender(
      <AoiDrawMap
        bbox={{ west: 114, south: 30, east: 115, north: 31 }}
        mode="rect"
        drawActive={false}
        loadRuntime={async () => fake.runtime}
      />,
    );
    assert.equal(fake.state.dragPan, true);

    view.unmount();
  } finally {
    window.removeEventListener("keydown", onModalKeyDown);
  }
});

test("AoiDrawMap syncs external requestedGeometry/bbox without boundBbox and clears stale drawn shape on restore", async () => {
  const fake = createFakeMapLibreRuntime();
  const originalBbox: Bbox = { west: 114, south: 30, east: 115, north: 31, crs: "EPSG:4326" };
  const originalGeom = {
    type: "Polygon" as const,
    coordinates: [[[114, 30], [115, 30], [115, 31], [114, 31], [114, 30]]],
  };
  const customBbox: Bbox = { west: 114, south: 30, east: 116, north: 32, crs: "EPSG:4326" };
  const customGeom = {
    type: "Polygon" as const,
    coordinates: [[[114, 30], [116, 30], [116, 32], [114, 32], [114, 30]]],
  };

  function Harness() {
    const [useCustom, setUseCustom] = React.useState(false);
    return (
      <>
        <button type="button" data-testid="restore-orig" onClick={() => setUseCustom(false)}>恢复原研究区</button>
        <AoiDrawMap
          bbox={useCustom ? customBbox : originalBbox}
          requestedGeometry={useCustom ? customGeom : originalGeom}
          mode="rect"
          drawActive
          onRectDraw={() => setUseCustom(true)}
          loadRuntime={async () => fake.runtime}
        />
      </>
    );
  }

  const view = render(<Harness />);
  await waitFor(() => assert.equal(fake.sources.has("aoi"), true));
  const initialArea = view.getByTestId("aoi-draw-map-area-readout").textContent;
  assert.ok(initialArea && initialArea.includes("km²"), `expected initial area badge, got ${initialArea}`);

  // Draw a larger rectangle -> updates area and active AOI source.
  act(() => {
    fake.getMap().emit("mousedown", { point: { x: 114, y: 30 }, preventDefault() {} });
    fake.getMap().emit("mousemove", { point: { x: 116, y: 32 } });
    fake.getMap().emit("mouseup", { point: { x: 116, y: 32 } });
  });
  await waitFor(() => assert.notEqual(view.getByTestId("aoi-draw-map-area-readout").textContent, initialArea));

  // Click restore -> clears old drawn shape and restores exact original area & geometry.
  fireEvent.click(view.getByTestId("restore-orig"));
  await waitFor(() => assert.equal(view.getByTestId("aoi-draw-map-area-readout").textContent, initialArea));
  const fillFeatures = (fake.sources.get("aoi").data.features as any[]).filter((f) => f.properties?.kind === "aoi-fill");
  assert.equal(fillFeatures.length, 1);
  assert.equal(fillFeatures[0].properties.sketch, false);
  const ring = fillFeatures[0].geometry.coordinates[0] as [number, number][];
  const maxLon = Math.max(...ring.map(([lon]) => lon));
  assert.equal(maxLon, 115);
  assert.equal(fake.layers.get("aoi-fill")?.paint?.["fill-opacity"], 0, "AoiDrawMap aoi-fill must be hollow");
  assert.equal(
    fake.layers.get("aoi-draw-preview-geom-fill")?.paint?.["fill-opacity"],
    0,
    "preview AOI overlay fill must be hollow",
  );
  assert.equal(
    fake.layers.get("aoi-draw-requested-fill")?.paint?.["fill-opacity"],
    0,
    "requested AOI overlay fill must be hollow",
  );

  view.unmount();
});

test("AoiDrawMap shares 3D compass reset button and locks 2D focusBbox north", async () => {
  const fake = createFakeMapLibreRuntime();
  const view = render(
    <AoiDrawMap
      bbox={{ west: 114, south: 30, east: 115, north: 31 }}
      mode="rect"
      drawActive
      loadRuntime={async () => fake.runtime}
    />,
  );
  await waitFor(() => assert.equal(fake.sources.has("aoi"), true));
  // 2D mode: compass hidden
  assert.equal(view.queryByTestId("aoi-draw-map-compass"), null);

  // Switch to 3D globe: hidden at north-up flat view
  fireEvent.click(view.getByTestId("aoi-draw-map-projection-toggle"));
  await waitFor(() => assert.equal(fake.state.projections.at(-1)?.type, "globe"));
  assert.equal(view.queryByTestId("aoi-draw-map-compass"), null);

  // Rotate in 3D: compass appears with live needle rotation
  act(() => {
    fake.state.bearing = 33;
    fake.getMap().emit("rotate");
  });
  const compass = view.getByTestId("aoi-draw-map-compass");
  assert.equal(compass.getAttribute("aria-label"), "回正北方向");
  assert.equal(compass.querySelector("svg")?.style.transform, "rotate(-33deg)");

  // Click compass: resets bearing+pitch to 0 (250ms) and hides once settled
  fireEvent.click(compass);
  assert.deepEqual(fake.state.eases.at(-1), { bearing: 0, pitch: 0, duration: 250 });
  assert.equal(fake.state.bearing, 0);
  assert.equal(fake.state.pitch, 0);
  assert.equal(view.queryByTestId("aoi-draw-map-compass"), null);

  // Rotate again, switch back to 2D, and change bbox -> 2D focusBbox locks bearing=0, pitch=0
  act(() => {
    fake.state.bearing = 42;
    fake.state.pitch = 35;
    fake.getMap().emit("rotate");
  });
  fireEvent.click(view.getByTestId("aoi-draw-map-projection-toggle"));
  await waitFor(() => assert.equal(fake.state.projections.at(-1)?.type, "mercator"));
  assert.equal(view.queryByTestId("aoi-draw-map-compass"), null);
  view.rerender(
    <AoiDrawMap
      bbox={{ west: 112, south: 28, east: 113, north: 29 }}
      mode="rect"
      drawActive
      loadRuntime={async () => fake.runtime}
    />,
  );
  await waitFor(() => assert.deepEqual(fake.state.fits.at(-1)?.bounds, [[112, 28], [113, 29]]));
  assert.equal(fake.state.fits.at(-1)?.opts?.bearing, 0);
  assert.equal(fake.state.fits.at(-1)?.opts?.pitch, 0);
  view.unmount();
});
