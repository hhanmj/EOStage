import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { createUnifiedMapLayerStore } from "../../mapLayers/unifiedMapLayerStore.ts";
import {
  ANCHOR_AOI_TOP,
  ANCHOR_BASEMAP,
  ANCHOR_CATALOG_FOOTPRINTS,
  ANCHOR_DECK_TOP,
  ANCHOR_ORDER_BOTTOM_UP,
  ANCHOR_PLACE_LABELS,
  ANCHOR_RASTER_BOTTOM,
  ANCHOR_RASTER_TOP,
  ANCHOR_SWIPE_CLIP,
  ANCHOR_VECTOR_TOP,
  assertAnchorOrder,
  ensureMapLayerAnchors,
  MAP_LAYER_ANCHOR_IDS,
} from "../mapLayerAnchors.ts";
import { DeckOverlayBridge, type DeckOverlayDescriptor } from "../deckOverlayBridge.ts";
import {
  boundsOverlap,
  computeGeoOverlapPixelRects,
  computeUnifiedBaseLayerId,
  computeUnifiedSourceId,
  ensureUnifiedAoiOnTop,
  INSAR_PREVIEW_PALETTE,
  MAX_MERCATOR_LAT,
  multiplyAlignedPixelBuffers,
  UnifiedMapLibreRenderer,
  type UnifiedMapLibreTarget,
  type UnifiedMultiplyParams,
  type UnifiedRasterStyleMeta,
  type UnifiedSwipeRouting,
} from "../unifiedMapLibreRenderer.ts";

class MockMapLibre implements UnifiedMapLibreTarget {
  sources = new Map<string, Record<string, unknown>>();
  layers: Array<{ id: string; spec: Record<string, unknown> }> = [];
  addSourceCalls: string[] = [];
  addLayerCalls: string[] = [];
  removeSourceCalls: string[] = [];
  removeLayerCalls: string[] = [];
  moveCalls: Array<{ id: string; beforeId?: string }> = [];
  projectionCalls: Array<{ type: "mercator" | "globe" }> = [];
  terrainCalls: Array<{ source: string; exaggeration: number } | null> = [];
  repaintCount = 0;

  getStyle(): { layers: Array<{ id: string; type?: string }> } {
    return {
      layers: this.layers.map((entry) => ({
        id: entry.id,
        type: String(entry.spec.type ?? "background"),
      })),
    };
  }

  layerIndex(id: string): number {
    return this.layers.findIndex((entry) => entry.id === id);
  }

  layerSpec(id: string): Record<string, unknown> | undefined {
    return this.layers.find((entry) => entry.id === id)?.spec;
  }

  paintProp(id: string, prop: string): unknown {
    const paint = this.layerSpec(id)?.paint as Record<string, unknown> | undefined;
    return paint?.[prop];
  }

  getSource(id: string): unknown {
    return this.sources.get(id);
  }

  addSource(id: string, source: Record<string, unknown>): void {
    if (this.sources.has(id)) {
      throw new Error(`Duplicate source ID: ${id}`);
    }
    this.addSourceCalls.push(id);
    const stored: Record<string, unknown> = {
      ...source,
      setData: (nextData: unknown) => {
        stored.data = nextData;
      },
      setCoordinates: (coords: unknown) => {
        stored.coordinates = coords;
      },
      updateImage: (update: Record<string, unknown>) => {
        stored.lastImageUpdate = update;
      },
    };
    this.sources.set(id, stored);
  }

  removeSource(id: string): void {
    this.removeSourceCalls.push(id);
    this.sources.delete(id);
  }

  getLayer(id: string): unknown {
    return this.layers.find((entry) => entry.id === id)?.spec;
  }

  addLayer(layer: Record<string, unknown>, beforeId?: string): void {
    const id = String(layer.id);
    if (this.layers.some((entry) => entry.id === id)) {
      throw new Error(`Duplicate layer ID: ${id}`);
    }
    this.addLayerCalls.push(id);
    const entry = { id, spec: structuredClone(layer) };
    if (beforeId) {
      const idx = this.layers.findIndex((l) => l.id === beforeId);
      if (idx >= 0) {
        this.layers.splice(idx, 0, entry);
        return;
      }
    }
    this.layers.push(entry);
  }

  removeLayer(id: string): void {
    this.removeLayerCalls.push(id);
    const idx = this.layers.findIndex((entry) => entry.id === id);
    if (idx >= 0) this.layers.splice(idx, 1);
  }

  moveLayer(id: string, beforeId?: string): void {
    this.moveCalls.push({ id, beforeId });
    const idx = this.layers.findIndex((entry) => entry.id === id);
    if (idx < 0) return;
    const [entry] = this.layers.splice(idx, 1);
    if (beforeId) {
      const targetIdx = this.layers.findIndex((l) => l.id === beforeId);
      if (targetIdx >= 0) {
        this.layers.splice(targetIdx, 0, entry);
        return;
      }
    }
    this.layers.push(entry);
  }

  setPaintProperty(layerId: string, name: string, value: unknown): void {
    const entry = this.layers.find((l) => l.id === layerId);
    if (!entry) return;
    const paint = { ...((entry.spec.paint ?? {}) as Record<string, unknown>), [name]: value };
    entry.spec.paint = paint;
  }

  setLayoutProperty(layerId: string, name: string, value: unknown): void {
    const entry = this.layers.find((l) => l.id === layerId);
    if (!entry) return;
    const layout = { ...((entry.spec.layout ?? {}) as Record<string, unknown>), [name]: value };
    entry.spec.layout = layout;
  }

  setProjection(projection: { type: "mercator" | "globe" }): void {
    this.projectionCalls.push(projection);
  }

  setTerrain(terrain: { source: string; exaggeration: number } | null): void {
    this.terrainCalls.push(terrain);
  }

  triggerRepaint(): void {
    this.repaintCount += 1;
  }

  resetCounters(): void {
    this.addSourceCalls = [];
    this.addLayerCalls = [];
    this.removeSourceCalls = [];
    this.removeLayerCalls = [];
    this.moveCalls = [];
  }

  simulateStyleReload(): void {
    this.sources.clear();
    this.layers = [];
    this.resetCounters();
  }
}

describe("mapLayerAnchors 9-anchor contract", () => {
  it("exports ANCHOR_ORDER_BOTTOM_UP matching all 9 canonical anchors", () => {
    assert.equal(ANCHOR_ORDER_BOTTOM_UP.length, 9);
    assert.deepEqual(ANCHOR_ORDER_BOTTOM_UP, [
      ANCHOR_BASEMAP,
      ANCHOR_RASTER_BOTTOM,
      ANCHOR_RASTER_TOP,
      ANCHOR_SWIPE_CLIP,
      ANCHOR_PLACE_LABELS,
      ANCHOR_CATALOG_FOOTPRINTS,
      ANCHOR_VECTOR_TOP,
      ANCHOR_DECK_TOP,
      ANCHOR_AOI_TOP,
    ]);
    assert.equal(ANCHOR_ORDER_BOTTOM_UP, MAP_LAYER_ANCHOR_IDS);
  });

  it("assertAnchorOrder validates complete ordered stack and throws on missing or inverted anchors", () => {
    const map = new MockMapLibre();
    assert.throws(() => assertAnchorOrder(map), /Missing MapLibre anchor layer/);

    ensureMapLayerAnchors(map);
    assert.doesNotThrow(() => assertAnchorOrder(map));

    // Invert two anchors and ensure assertion catches it.
    map.moveLayer(ANCHOR_AOI_TOP, ANCHOR_BASEMAP);
    assert.throws(() => assertAnchorOrder(map), /anchor order violation/i);
  });
});

describe("DeckOverlayBridge unified compatibility", () => {
  it("reconciles UnifiedMapLayer deck_overlay entries strictly at eostage-anchor-deck-top", () => {
    const received: DeckOverlayDescriptor[][] = [];
    const bridge = new DeckOverlayBridge({
      setLayers: (layers) => received.push(layers),
    });

    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "insar-ps-1",
      origin: "insar_product",
      renderKind: "deck_overlay",
      title: "PS Points",
      style: { visible: true, opacity: 0.75 },
      payload: {
        renderKind: "deck_overlay",
        deckLayerId: "deck-ps-1",
        deckLayerType: "ScatterplotLayer",
        deckProps: { data: [1, 2, 3], radiusMinPixels: 2 },
      },
    });
    const layer = store.getWorkspaceSnapshot("manual").layersById["insar-ps-1"]!;
    const out = bridge.reconcileUnified([layer]);

    assert.equal(out.length, 1);
    assert.equal(out[0]!.beforeId, ANCHOR_DECK_TOP);
    assert.equal(out[0]!.deckLayerId, "deck-ps-1");
    assert.equal(out[0]!.opacity, 0.75);
    assert.equal(out[0]!.props.beforeId, ANCHOR_DECK_TOP);
    assert.equal(received.length, 1);
  });
});

describe("UnifiedMapLibreRenderer", () => {
  it("orders all 8 LayerOrigin / LayerRenderKind types strictly bottom-to-top across all 9 anchors", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    const deckCaptured: DeckOverlayDescriptor[][] = [];

    store.upsertLayer("manual", {
      id: "base-xyz",
      origin: "xyz_basemap",
      renderKind: "xyz_tile",
      title: "Satellite Base",
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://tiles.example.com/base/{z}/{x}/{y}.png",
      },
    });
    store.upsertLayer("manual", {
      id: "terrain-aws",
      origin: "xyz_basemap",
      renderKind: "terrain_dem",
      title: "Terrain DEM",
      payload: {
        renderKind: "terrain_dem",
        demUrlTemplate: "https://tiles.example.com/dem/{z}/{x}/{y}.png",
        encoding: "terrarium",
        exaggeration: 1.5,
      },
    });
    store.upsertLayer("manual", {
      id: "mdow-relief",
      origin: "xyz_basemap",
      renderKind: "hillshade_mdow",
      title: "MDOW Hillshade",
      payload: {
        renderKind: "hillshade_mdow",
        imageUrl: "https://tiles.example.com/mdow.png",
        bounds: [10, 20, 12, 22],
      },
    });
    store.upsertLayer("manual", {
      id: "insar-velocity",
      origin: "insar_product",
      renderKind: "cog_image",
      title: "LOS Velocity",
      style: {
        opacity: 0.85,
        colormapId: "vik",
        stretchMode: "symmetric_zero",
        stretchVmin: -30,
        stretchVmax: 30,
      },
      payload: {
        renderKind: "cog_image",
        imageUrl: "https://tiles.example.com/vel.png",
        bounds: [10, 20, 12, 22],
      },
    });
    store.upsertLayer("manual", {
      id: "local-geotiff",
      origin: "local_file",
      renderKind: "xyz_tile",
      title: "Local Ortho",
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://tiles.example.com/local/{z}/{x}/{y}.png",
      },
    });
    store.upsertLayer("manual", {
      id: "place-labels",
      origin: "xyz_basemap",
      renderKind: "xyz_tile",
      title: "Reference Labels",
      zSlot: ANCHOR_PLACE_LABELS,
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://tiles.example.com/labels/{z}/{x}/{y}.png",
        isPlaceLabels: true,
      },
    });
    store.upsertLayer("manual", {
      id: "scene-fp-1",
      origin: "search_footprint",
      renderKind: "geojson_vector",
      title: "Scene Bounds",
      payload: {
        renderKind: "geojson_vector",
        data: {
          type: "FeatureCollection",
          features: [
            {
              type: "Feature",
              geometry: {
                type: "Polygon",
                coordinates: [[[10, 20], [11, 20], [11, 21], [10, 21], [10, 20]]],
              },
              properties: { sceneId: "s1" },
            },
          ],
        },
      },
    });
    store.upsertLayer("manual", {
      id: "local-vec",
      origin: "local_file",
      renderKind: "geojson_vector",
      title: "Faults",
      payload: {
        renderKind: "geojson_vector",
        data: {
          type: "FeatureCollection",
          features: [
            {
              type: "Feature",
              geometry: { type: "LineString", coordinates: [[10, 20], [11, 21]] },
              properties: { name: "f1" },
            },
          ],
        },
      },
    });
    store.upsertLayer("manual", {
      id: "open-pmtiles",
      origin: "open_science",
      renderKind: "pmtiles_vector",
      title: "Transport Network",
      payload: {
        renderKind: "pmtiles_vector",
        pmtilesUrl: "pmtiles://https://tiles.example.com/roads.pmtiles",
        sourceLayer: "roads",
      },
    });
    store.upsertLayer("manual", {
      id: "insar-ps-deck",
      origin: "insar_product",
      renderKind: "deck_overlay",
      title: "PS Scatter",
      payload: {
        renderKind: "deck_overlay",
        deckLayerId: "ps-scatter-deck",
        deckLayerType: "ScatterplotLayer",
        deckProps: { data: [] },
      },
    });
    store.upsertLayer("manual", {
      id: "primary-aoi",
      origin: "aoi_boundary",
      renderKind: "aoi_outline",
      title: "Study Area",
      style: { fillOpacity: 0.85, strokeWidth: 3 },
      payload: {
        renderKind: "aoi_outline",
        bbox: [10, 20, 12, 22],
      },
    });

    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer({
      deckSink: { setLayers: (layers) => deckCaptured.push(layers) },
    });

    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"), { projection: "globe" });
    assertAnchorOrder(map);

    const baseId = (id: string) => computeUnifiedBaseLayerId(id);
    const idx = (id: string) => map.layerIndex(id);

    // Basemap < anchor-basemap < MDOW < anchor-raster-bottom < rasters < anchor-raster-top
    // < anchor-swipe-clip < labels < anchor-place-labels < footprints < anchor-catalog-footprints
    // < vector_top < anchor-vector-top < anchor-deck-top < AOI (fill < casing < outline) < anchor-aoi-top
    assert.ok(idx(baseId("base-xyz")) < idx(ANCHOR_BASEMAP));
    assert.ok(idx(ANCHOR_BASEMAP) < idx(baseId("mdow-relief")));
    assert.ok(idx(baseId("mdow-relief")) < idx(ANCHOR_RASTER_BOTTOM));
    assert.ok(idx(ANCHOR_RASTER_BOTTOM) < idx(baseId("insar-velocity")));
    assert.ok(idx(baseId("insar-velocity")) < idx(baseId("local-geotiff")));
    assert.ok(idx(baseId("local-geotiff")) < idx(ANCHOR_RASTER_TOP));
    assert.ok(idx(ANCHOR_RASTER_TOP) < idx(ANCHOR_SWIPE_CLIP));
    assert.ok(idx(ANCHOR_SWIPE_CLIP) < idx(baseId("place-labels")));
    assert.ok(idx(baseId("place-labels")) < idx(ANCHOR_PLACE_LABELS));
    assert.ok(idx(ANCHOR_PLACE_LABELS) < idx(`${baseId("primary-aoi")}-aoi-fill`));
    assert.ok(idx(`${baseId("primary-aoi")}-aoi-fill`) < idx(`${baseId("primary-aoi")}-aoi-casing`));
    assert.ok(idx(`${baseId("primary-aoi")}-aoi-casing`) < idx(`${baseId("primary-aoi")}-aoi-outline`));
    assert.ok(idx(`${baseId("primary-aoi")}-aoi-outline`) < idx(`${baseId("scene-fp-1")}-line`));
    assert.ok(idx(`${baseId("scene-fp-1")}-line`) < idx(ANCHOR_CATALOG_FOOTPRINTS));
    assert.ok(idx(ANCHOR_CATALOG_FOOTPRINTS) < idx(`${baseId("local-vec")}-line`));
    assert.ok(idx(`${baseId("local-vec")}-line`) < idx(`${baseId("open-pmtiles")}-line`));
    assert.ok(idx(`${baseId("open-pmtiles")}-line`) < idx(ANCHOR_VECTOR_TOP));
    assert.ok(idx(ANCHOR_VECTOR_TOP) < idx(ANCHOR_DECK_TOP));
    assert.ok(idx(ANCHOR_DECK_TOP) < idx(ANCHOR_AOI_TOP));

    // Hollow AOI invariance: fill-opacity MUST stay 0 despite caller requesting 0.85!
    assert.equal(map.paintProp(`${baseId("primary-aoi")}-aoi-fill`, "fill-opacity"), 0);
    // Search footprint defaults to hollow fill-opacity 0.
    assert.equal(map.paintProp(`${baseId("scene-fp-1")}-fill`, "fill-opacity"), 0);

    // Deck overlay isolated on DeckOverlayBridge (zero native MapLibre source/layer collision).
    assert.equal(deckCaptured.at(-1)?.length, 1);
    assert.equal(deckCaptured.at(-1)?.[0]?.beforeId, ANCHOR_DECK_TOP);
    assert.equal(map.getSource(computeUnifiedSourceId("insar-ps-deck")), undefined);

    // 3D terrain active on globe projection.
    assert.deepEqual(map.terrainCalls.at(-1), {
      source: computeUnifiedSourceId("terrain-aws"),
      exaggeration: 1.5,
    });

    // Crameri metadata captured.
    const velMeta = renderer.getActiveRasterStyleMeta("insar-velocity");
    assert.equal(velMeta?.crameriMeta?.base, "vik");
    assert.equal(velMeta?.stretchVmin, -30);
    assert.equal(velMeta?.stretchVmax, 30);

    // Corrupt AOI fill-opacity and move AOI beneath basemap, then verify ensureUnifiedAoiOnTop repairs it.
    map.setPaintProperty(`${baseId("primary-aoi")}-aoi-fill`, "fill-opacity", 0.9);
    map.moveLayer(`${baseId("primary-aoi")}-aoi-outline`, ANCHOR_BASEMAP);
    ensureUnifiedAoiOnTop(map);
    assert.equal(map.paintProp(`${baseId("primary-aoi")}-aoi-fill`, "fill-opacity"), 0);
    assert.ok(idx(ANCHOR_PLACE_LABELS) < idx(`${baseId("primary-aoi")}-aoi-outline`));
    assert.ok(idx(`${baseId("primary-aoi")}-aoi-outline`) < idx(`${baseId("scene-fp-1")}-line`));
    assert.ok(idx(`${baseId("scene-fp-1")}-line`) < idx(ANCHOR_CATALOG_FOOTPRINTS));
  });

  it("handles 2D <-> 3D projection toggles and style.load re-hydration via forceFullSync", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "dem-1",
      origin: "xyz_basemap",
      renderKind: "terrain_dem",
      title: "DEM",
      payload: {
        renderKind: "terrain_dem",
        demUrlTemplate: "https://tiles.example.com/dem/{z}/{x}/{y}.png",
        exaggeration: 1.3,
      },
    });
    store.upsertLayer("manual", {
      id: "aoi-1",
      origin: "aoi_boundary",
      renderKind: "aoi_outline",
      title: "AOI",
      payload: {
        renderKind: "aoi_outline",
        bbox: [100, 30, 102, 32],
      },
    });
    store.upsertLayer("manual", {
      id: "cog-1",
      origin: "gee_cloud",
      renderKind: "cog_image",
      title: "COG",
      payload: {
        renderKind: "cog_image",
        imageUrl: "https://tiles.example.com/cog.png",
        bounds: [100, 30, 102, 32],
      },
    });

    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer({ initialProjection: "mercator" });
    const snapshot = store.getWorkspaceSnapshot("manual");

    renderer.reconcile(map, snapshot, { projection: "mercator", applyProjection: true });
    assert.equal(map.terrainCalls.length, 0);

    // Switch 2D -> 3D globe
    renderer.reconcile(map, snapshot, { projection: "globe", applyProjection: true });
    assert.deepEqual(map.projectionCalls.at(-1), { type: "globe" });
    assert.deepEqual(map.terrainCalls.at(-1), {
      source: computeUnifiedSourceId("dem-1"),
      exaggeration: 1.3,
    });
    assertAnchorOrder(map);

    // Simulate basemap style reload wiping MapLibre sources/layers
    map.simulateStyleReload();
    renderer.onBeforeStyleReload();
    renderer.reconcile(map, snapshot, { forceFullSync: true, projection: "globe" });
    assertAnchorOrder(map);
    assert.ok(map.getLayer(computeUnifiedBaseLayerId("cog-1")));
    assert.ok(map.getLayer(`${computeUnifiedBaseLayerId("aoi-1")}-aoi-outline`));
    assert.equal(map.paintProp(`${computeUnifiedBaseLayerId("aoi-1")}-aoi-fill`, "fill-opacity"), 0);

    // Switch 3D -> 2D mercator releases terrain cleanly
    renderer.reconcile(map, snapshot, { projection: "mercator", applyProjection: true });
    assert.deepEqual(map.projectionCalls.at(-1), { type: "mercator" });
    assert.equal(map.terrainCalls.at(-1), null);
  });

  it("routes active swipe right-side layer strictly between raster-top and swipe-clip", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "left-local",
      origin: "local_file",
      renderKind: "xyz_tile",
      title: "Local Left",
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://tiles.example.com/left/{z}/{x}/{y}.png",
      },
    });
    store.upsertLayer("manual", {
      id: "right-gee",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "GEE Right",
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://tiles.example.com/right/{z}/{x}/{y}.png",
      },
    });

    const swipeEvents: Array<{ kind: "sync"; routing: UnifiedSwipeRouting } | { kind: "clear" }> = [];
    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer({
      swipeSink: {
        sync: (routing) => swipeEvents.push({ kind: "sync", routing }),
        clear: () => swipeEvents.push({ kind: "clear" }),
      },
    });

    // Without swipe, both stay under raster-top
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    assert.ok(map.layerIndex(computeUnifiedBaseLayerId("right-gee")) < map.layerIndex(ANCHOR_RASTER_TOP));
    assert.equal(swipeEvents.at(-1)?.kind, "clear");

    // Enable swipe across origins
    store.setSwipeState("manual", {
      active: true,
      leftLayerId: "left-local",
      rightLayerId: "right-gee",
      splitRatio: 0.42,
    });
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    const rightIdx = map.layerIndex(computeUnifiedBaseLayerId("right-gee"));
    assert.ok(rightIdx > map.layerIndex(ANCHOR_RASTER_TOP));
    assert.ok(rightIdx < map.layerIndex(ANCHOR_SWIPE_CLIP));
    const lastSwipe = swipeEvents.at(-1);
    assert.equal(lastSwipe?.kind, "sync");
    if (lastSwipe?.kind === "sync") {
      assert.equal(lastSwipe.routing.rightLayerId, "right-gee");
      assert.equal(lastSwipe.routing.splitRatio, 0.42);
    }

    // Disable swipe restores right layer beneath raster-top
    store.setSwipeState("manual", { active: false });
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    assert.ok(map.layerIndex(computeUnifiedBaseLayerId("right-gee")) < map.layerIndex(ANCHOR_RASTER_TOP));
    assert.equal(swipeEvents.at(-1)?.kind, "clear");
  });

  it("is idempotent, prevents Unicode ID collisions, updates Crameri metadata smoothly, and cleans up on removal & workspace switch", async () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    const styleChanges: UnifiedRasterStyleMeta[] = [];
    let compositeCalls = 0;

    store.upsertLayer("manual", {
      id: "图层:α",
      origin: "local_file",
      renderKind: "xyz_tile",
      title: "Alpha",
      style: { colormapId: "batlow" },
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://tiles.example.com/a/{z}/{x}/{y}.png",
      },
    });
    store.upsertLayer("manual", {
      id: "图层:β",
      origin: "geo_compute",
      renderKind: "xyz_tile",
      title: "Beta",
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://tiles.example.com/b/{z}/{x}/{y}.png",
      },
    });
    store.upsertLayer("manual", {
      id: "mdow-1",
      origin: "xyz_basemap",
      renderKind: "hillshade_mdow",
      title: "Hillshade",
      payload: {
        renderKind: "hillshade_mdow",
        imageUrl: "https://tiles.example.com/hs.png",
        bounds: [0, 0, 1, 1],
      },
    });
    store.upsertLayer("manual", {
      id: "cog-blend",
      origin: "insar_product",
      renderKind: "cog_image",
      title: "Blended",
      style: { blendMode: "multiply" },
      payload: {
        renderKind: "cog_image",
        imageUrl: "https://tiles.example.com/fg.png",
        bounds: [0, 0, 1, 1],
      },
    });

    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer({
      onRasterStyleChange: (meta) => styleChanges.push(meta),
      compositeMultiplyImage: async () => {
        compositeCalls += 1;
        return { url: "data:image/png;base64,AAAA" };
      },
    });

    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(compositeCalls, 1);
    assert.notEqual(computeUnifiedSourceId("图层:α"), computeUnifiedSourceId("图层:β"));
    assert.notEqual(computeUnifiedBaseLayerId("图层:α"), computeUnifiedBaseLayerId("图层:β"));

    // Idempotent second reconcile emits zero adds/removes/moves.
    map.resetCounters();
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    assert.equal(map.addSourceCalls.length, 0);
    assert.equal(map.addLayerCalls.length, 0);
    assert.equal(map.removeSourceCalls.length, 0);
    assert.equal(map.removeLayerCalls.length, 0);
    assert.equal(map.moveCalls.length, 0);

    // Updating Crameri colormap metadata notifies listener without rebuilding source.
    map.resetCounters();
    store.setLayerColormap("manual", "图层:α", { colormapId: "roma_r", stretchVmin: -10, stretchVmax: 10 });
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    assert.equal(map.addSourceCalls.length, 0);
    assert.equal(map.removeSourceCalls.length, 0);
    assert.equal(styleChanges.at(-1)?.colormapId, "roma_r");
    assert.equal(styleChanges.at(-1)?.crameriMeta?.reversed, true);

    // Removing a layer tears down its MapLibre layer and source cleanly.
    store.removeLayer("manual", "图层:β");
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    assert.equal(map.getLayer(computeUnifiedBaseLayerId("图层:β")), undefined);
    assert.equal(map.getSource(computeUnifiedSourceId("图层:β")), undefined);

    // Switching to another workspace removes all manual-only layers cleanly.
    store.upsertLayer("agent:session-1", {
      id: "agent-vec",
      origin: "geo_compute",
      renderKind: "pmtiles_vector",
      title: "Agent PMTiles",
      payload: {
        renderKind: "pmtiles_vector",
        pmtilesUrl: "eostage-pmtiles://tile?archiveId=abc&z={z}&x={x}&y={y}",
      },
    });
    renderer.reconcile(map, store.getWorkspaceSnapshot("agent:session-1"));
    assert.equal(map.getSource(computeUnifiedSourceId("图层:α")), undefined);
    assert.equal(map.getSource(computeUnifiedSourceId("cog-blend")), undefined);
    assert.ok(map.getLayer(computeUnifiedBaseLayerId("agent-vec")));
    assert.equal(renderer.getOwnedSourceIds().length, 1);

    // Dispose clears remaining layers and sources.
    renderer.dispose(map);
    assert.equal(renderer.getOwnedSourceIds().length, 0);
    assert.equal(renderer.getOwnedLayerIds().length, 0);
    assert.equal(map.getLayer(computeUnifiedBaseLayerId("agent-vec")), undefined);
  });

  it("isolates per-layer mount failures, skips vector PMTiles without sourceLayer, and cleans up partial sources", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "healthy-raster",
      origin: "local_file",
      renderKind: "xyz_tile",
      title: "Healthy",
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://tiles.example.com/ok/{z}/{x}/{y}.png",
      },
    });
    store.upsertLayer("manual", {
      id: "pmtiles-missing-srclayer",
      origin: "open_science",
      renderKind: "pmtiles_vector",
      title: "Bad PMTiles",
      payload: {
        renderKind: "pmtiles_vector",
        pmtilesUrl: "pmtiles://https://tiles.example.com/no-layer.pmtiles",
        sourceLayer: "   ",
      },
    });
    store.upsertLayer("manual", {
      id: "exploding-layer",
      origin: "geo_compute",
      renderKind: "xyz_tile",
      title: "Explodes On AddLayer",
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://tiles.example.com/boom/{z}/{x}/{y}.png",
      },
    });
    store.upsertLayer("manual", {
      id: "aoi-safe",
      origin: "aoi_boundary",
      renderKind: "aoi_outline",
      title: "AOI",
      payload: {
        renderKind: "aoi_outline",
        bbox: [10, 20, 12, 22],
      },
    });

    const explodingBaseId = computeUnifiedBaseLayerId("exploding-layer");
    const explodingSrcId = computeUnifiedSourceId("exploding-layer");
    const map = new MockMapLibre();
    const origAddLayer = map.addLayer.bind(map);
    map.addLayer = (layer: Record<string, unknown>, beforeId?: string) => {
      if (layer.id === explodingBaseId) {
        throw new Error("Simulated addLayer failure");
      }
      origAddLayer(layer, beforeId);
    };

    const renderer = new UnifiedMapLibreRenderer();
    assert.doesNotThrow(() => renderer.reconcile(map, store.getWorkspaceSnapshot("manual")));

    // Missing sourceLayer PMTiles never orphans a vector source.
    assert.equal(map.getSource(computeUnifiedSourceId("pmtiles-missing-srclayer")), undefined);
    // Midway-throwing layer removes its partially mounted source cleanly.
    assert.equal(map.getSource(explodingSrcId), undefined);
    assert.equal(map.getLayer(explodingBaseId), undefined);
    // Healthy raster and AOI still mount and respect 9-anchor ordering.
    assert.ok(map.getLayer(computeUnifiedBaseLayerId("healthy-raster")));
    assert.ok(map.getLayer(`${computeUnifiedBaseLayerId("aoi-safe")}-aoi-outline`));
    assert.equal(map.paintProp(`${computeUnifiedBaseLayerId("aoi-safe")}-aoi-fill`, "fill-opacity"), 0);
  });

  it("clamps Mercator ImageSource latitudes and rejects degenerate bounds safely", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "polar-cog",
      origin: "insar_product",
      renderKind: "cog_image",
      title: "Polar COG",
      payload: {
        renderKind: "cog_image",
        imageUrl: "https://tiles.example.com/polar.png",
        bounds: [-10, -90, 10, 90],
      },
    });
    store.upsertLayer("manual", {
      id: "degenerate-cog",
      origin: "insar_product",
      renderKind: "cog_image",
      title: "Degenerate COG",
      payload: {
        renderKind: "cog_image",
        imageUrl: "https://tiles.example.com/bad.png",
        bounds: [10, 20, 10, 25],
      },
    });

    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer();
    assert.doesNotThrow(() => renderer.reconcile(map, store.getWorkspaceSnapshot("manual")));

    const polarSrc = map.getSource(computeUnifiedSourceId("polar-cog")) as {
      coordinates?: [[number, number], [number, number], [number, number], [number, number]];
    };
    assert.deepEqual(polarSrc.coordinates, [
      [-10, MAX_MERCATOR_LAT],
      [10, MAX_MERCATOR_LAT],
      [10, -MAX_MERCATOR_LAT],
      [-10, -MAX_MERCATOR_LAT],
    ]);
    assert.equal(map.getSource(computeUnifiedSourceId("degenerate-cog")), undefined);
  });

  it("hides native raster layers while swipeSink scissor is active, restores on clear, and provides resolved specs", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "sw-left",
      origin: "local_file",
      renderKind: "xyz_tile",
      title: "Left Tile",
      style: { opacity: 0.9 },
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://tiles.example.com/left/{z}/{x}/{y}.png",
        bounds: [10, 20, 12, 22],
      },
    });
    store.upsertLayer("manual", {
      id: "sw-right",
      origin: "gee_cloud",
      renderKind: "cog_image",
      title: "Right COG",
      style: { opacity: 0.8 },
      payload: {
        renderKind: "cog_image",
        imageUrl: "https://tiles.example.com/right.png",
        bounds: [10, 20, 12, 22],
      },
    });
    store.setSwipeState("manual", {
      active: true,
      leftLayerId: "sw-left",
      rightLayerId: "sw-right",
      splitRatio: 0.35,
    });

    const sinkEvents: Array<UnifiedSwipeRouting | null> = [];
    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer({
      swipeSink: {
        sync: (routing) => sinkEvents.push(routing),
        clear: () => sinkEvents.push(null),
      },
    });

    const layoutVis = (id: string) =>
      ((map.layerSpec(computeUnifiedBaseLayerId(id))?.layout as Record<string, unknown> | undefined)?.visibility);

    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    const activeEvent = sinkEvents.at(-1);
    assert.ok(activeEvent);
    assert.equal(activeEvent.leftSpec?.url, "https://tiles.example.com/left/{z}/{x}/{y}.png");
    assert.equal(activeEvent.rightSpec?.url, "https://tiles.example.com/right.png");
    assert.equal(activeEvent.leftSpec?.opacity, 0.9);
    assert.equal(activeEvent.rightSpec?.opacity, 0.8);
    assert.equal(layoutVis("sw-left"), "none");
    assert.equal(layoutVis("sw-right"), "none");

    // Deactivating swipe restores native visibility to "visible".
    store.setSwipeState("manual", { active: false });
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    assert.equal(sinkEvents.at(-1), null);
    assert.equal(layoutVis("sw-left"), "visible");
    assert.equal(layoutVis("sw-right"), "visible");

    // Re-activating without a swipeSink keeps native layers visible.
    renderer.setSwipeSink(null);
    store.setSwipeState("manual", { active: true });
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    assert.equal(layoutVis("sw-left"), "visible");
    assert.equal(layoutVis("sw-right"), "visible");
  });

  it("applies 3D setTerrain idempotently, toggles hideAoiLayers, and exports INSAR_PREVIEW_PALETTE", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "dem-idem",
      origin: "xyz_basemap",
      renderKind: "terrain_dem",
      title: "DEM",
      payload: {
        renderKind: "terrain_dem",
        demUrlTemplate: "https://tiles.example.com/dem/{z}/{x}/{y}.png",
        exaggeration: 1.4,
      },
    });
    store.upsertLayer("manual", {
      id: "aoi-edit",
      origin: "aoi_boundary",
      renderKind: "aoi_outline",
      title: "AOI",
      payload: {
        renderKind: "aoi_outline",
        bbox: [10, 20, 12, 22],
      },
    });

    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer();
    const aoiOutlineId = `${computeUnifiedBaseLayerId("aoi-edit")}-aoi-outline`;
    const vis = (id: string) =>
      ((map.layerSpec(id)?.layout as Record<string, unknown> | undefined)?.visibility);

    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"), { projection: "globe" });
    assert.equal(map.terrainCalls.length, 1);
    assert.equal(vis(aoiOutlineId), "visible");

    // Second reconcile with identical terrain params must NOT re-call setTerrain.
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"), {
      projection: "globe",
      hideAoiLayers: true,
    });
    assert.equal(map.terrainCalls.length, 1);
    assert.equal(vis(aoiOutlineId), "none");

    // Changing exaggeration re-applies terrain; hideAoiLayers: false restores AOI visibility.
    store.updateLayerMeta("manual", "dem-idem", {
      payload: {
        renderKind: "terrain_dem",
        demUrlTemplate: "https://tiles.example.com/dem/{z}/{x}/{y}.png",
        exaggeration: 2.0,
      },
    });
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"), {
      projection: "globe",
      hideAoiLayers: false,
    });
    assert.equal(map.terrainCalls.length, 2);
    assert.equal(map.terrainCalls.at(-1)?.exaggeration, 2.0);
    assert.equal(vis(aoiOutlineId), "visible");

    // Switching to mercator clears terrain.
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"), { projection: "mercator" });
    assert.equal(map.terrainCalls.at(-1), null);

    // INSAR_PREVIEW_PALETTE is frozen and populated.
    assert.equal(Object.isFrozen(INSAR_PREVIEW_PALETTE), true);
    assert.ok(INSAR_PREVIEW_PALETTE.ascending.startsWith("#"));
    assert.ok(INSAR_PREVIEW_PALETTE.descending.startsWith("#"));
    assert.ok(INSAR_PREVIEW_PALETTE.defaultOrbit.startsWith("#"));
    assert.ok(INSAR_PREVIEW_PALETTE.pinnedStroke.startsWith("#"));
  });

  it("keeps WorkbenchGlobeMap vector-inspector, swipeSink, legacy cleanup, and projection contract safe", () => {
    const globePath = path.resolve(
      path.dirname(new URL(import.meta.url).pathname),
      "../../../components/WorkbenchGlobeMap.tsx",
    );
    const src = fs.readFileSync(globePath, "utf8");
    assert.match(src, /id\.endsWith\("-aoi-fill"\)\s*\|\|\s*id\.endsWith\("-aoi-casing"\)\s*\|\|\s*id\.endsWith\("-aoi-outline"\)/);
    assert.match(src, /layer\.groupId === "vectors_top"/);
    assert.match(src, /collectUnifiedFootprintLayerIds/);
    assert.match(src, /collectUnifiedAoiLayerIds/);
    assert.match(src, /setSwipeSink\(/);
    assert.match(src, /cleanupLegacyGlobePipeline/);
    assert.match(src, /deckSink\?:\s*DeckOverlaySink\s*\|\s*null/);
    assert.match(src, /onRasterStyleChange\?:/);
    // Projection toggle effect must not pass forceFullSync: true.
    const projEffectMatch = src.match(/useEffect\(\(\) => \{\s*aoiControllerRef\.current\?\.setProjection\(projection\);[\s\S]*?\}, \[projection, emitStatus\]\);/);
    assert.ok(projEffectMatch, "Expected projection effect");
    assert.equal(projEffectMatch[0].includes("forceFullSync: true"), false);
    // Unified pipeline preserves scene interaction highlights across reconciles.
    assert.match(src, /preserveSelectedOverlay:\s*true/);
    assert.match(src, /safeSetUnifiedSceneFeatureState/);
    assert.match(src, /findUnifiedSceneFeaturesById/);
  });

  it("aligns hillshade geographically before multiplying raster pixels (disjoint, partial overlap, identical)", async () => {
    // (a) Disjoint bounds -> boundsOverlap is null, multiply skipped, foreground untouched.
    assert.equal(boundsOverlap([0, 0, 10, 10], [20, 20, 30, 30]), null);
    const fgFull = new Uint8ClampedArray([
      200, 100, 50, 255,   200, 100, 50, 255,
      200, 100, 50, 255,   200, 100, 50, 255,
    ]);
    const hsFull = new Uint8ClampedArray([
      0, 0, 0, 255,        128, 128, 128, 255,
      255, 255, 255, 255,  64, 64, 64, 255,
    ]);
    const disjoint = multiplyAlignedPixelBuffers({
      fgRgba: fgFull,
      fgWidth: 2,
      fgHeight: 2,
      fgBounds: [0, 0, 10, 10],
      hsRgba: hsFull,
      hsWidth: 2,
      hsHeight: 2,
      hsBounds: [20, 20, 30, 30],
    });
    assert.equal(disjoint.applied, false);
    assert.deepEqual(Array.from(disjoint.data), Array.from(fgFull));

    // (b) Partially overlapping / offset bounds:
    // Foreground covers [0, 0, 4, 2] at 4x2 (1 deg per pixel).
    // Hillshade covers [2, 0, 6, 2] at 4x2 (west half [2..4] overlaps east half of fg [dx=2,3]).
    // Put distinct hillshade values per column so we prove exact coordinate sampling (never stretched!).
    const fgPartial = new Uint8ClampedArray(4 * 2 * 4);
    for (let i = 0; i < 4 * 2; i += 1) {
      fgPartial[i * 4] = 200;
      fgPartial[i * 4 + 1] = 200;
      fgPartial[i * 4 + 2] = 200;
      fgPartial[i * 4 + 3] = 255;
    }
    const hsPartial = new Uint8ClampedArray(4 * 2 * 4);
    const hsCols = [0, 128, 255, 64]; // col 0 = 0 ([2..3]), col 1 = 128 ([3..4]), cols 2,3 outside fg!
    for (let y = 0; y < 2; y += 1) {
      for (let x = 0; x < 4; x += 1) {
        const idx = (y * 4 + x) * 4;
        hsPartial[idx] = hsCols[x]!;
        hsPartial[idx + 1] = hsCols[x]!;
        hsPartial[idx + 2] = hsCols[x]!;
        hsPartial[idx + 3] = 255;
      }
    }
    const overlapRects = computeGeoOverlapPixelRects({
      foregroundBounds: [0, 0, 4, 2],
      foregroundWidth: 4,
      foregroundHeight: 2,
      hillshadeBounds: [2, 0, 6, 2],
      hillshadeWidth: 4,
      hillshadeHeight: 2,
    });
    assert.deepEqual(overlapRects?.intersection, [2, 0, 4, 2]);
    assert.deepEqual(overlapRects?.fgRect, { x: 2, y: 0, width: 2, height: 2 });
    assert.deepEqual(overlapRects?.hsRect, { x: 0, y: 0, width: 2, height: 2 });

    const partial = multiplyAlignedPixelBuffers({
      fgRgba: fgPartial,
      fgWidth: 4,
      fgHeight: 2,
      fgBounds: [0, 0, 4, 2],
      hsRgba: hsPartial,
      hsWidth: 4,
      hsHeight: 2,
      hsBounds: [2, 0, 6, 2],
    });
    assert.equal(partial.applied, true);
    // West half (dx=0,1) outside hillshade stays untouched at 200.
    assert.equal(partial.data[(0 * 4 + 0) * 4], 200);
    assert.equal(partial.data[(0 * 4 + 1) * 4], 200);
    // East half (dx=2,3) samples hillshade col 0 (gray=0) and col 1 (gray=128).
    assert.equal(partial.data[(0 * 4 + 2) * 4], 0);
    assert.equal(partial.data[(0 * 4 + 3) * 4], Math.round((200 * 128) / 255));

    // (c) Identical bounds -> full multiply preserved across all pixels.
    const identical = multiplyAlignedPixelBuffers({
      fgRgba: fgFull,
      fgWidth: 2,
      fgHeight: 2,
      fgBounds: [10, 20, 12, 22],
      hsRgba: hsFull,
      hsWidth: 2,
      hsHeight: 2,
      hsBounds: [10, 20, 12, 22],
    });
    assert.equal(identical.applied, true);
    assert.equal(identical.data[0], 0); // gray=0
    assert.equal(identical.data[4], Math.round((200 * 128) / 255)); // gray=128
    assert.equal(identical.data[8], 200); // gray=255
    assert.equal(identical.data[12], Math.round((200 * 64) / 255)); // gray=64

    // End-to-end renderer selection skips disjoint hillshade and passes overlapping bounds to compositor.
    const calls: UnifiedMultiplyParams[] = [];
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "hs-disjoint",
      origin: "xyz_basemap",
      renderKind: "hillshade_mdow",
      title: "Disjoint HS",
      payload: {
        renderKind: "hillshade_mdow",
        imageUrl: "https://tiles.example.com/hs-far.png",
        bounds: [50, 50, 52, 52],
      },
    });
    store.upsertLayer("manual", {
      id: "cog-local",
      origin: "insar_product",
      renderKind: "cog_image",
      title: "Local COG",
      style: { blendMode: "multiply" },
      payload: {
        renderKind: "cog_image",
        imageUrl: "https://tiles.example.com/cog.png",
        bounds: [10, 20, 12, 22],
      },
    });
    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer({
      compositeMultiplyImage: async (params) => {
        calls.push(params);
        return { url: "data:image/png;base64,BBBB" };
      },
    });
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(calls.length, 0);

    // Add an overlapping hillshade below the disjoint one -> renderer selects the overlapping one!
    store.upsertLayer("manual", {
      id: "hs-overlap",
      origin: "xyz_basemap",
      renderKind: "hillshade_mdow",
      title: "Overlap HS",
      payload: {
        renderKind: "hillshade_mdow",
        imageUrl: "https://tiles.example.com/hs-near.png",
        bounds: [11, 20, 13, 22],
      },
    });
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(calls.length, 1);
    assert.equal(calls[0]!.hillshadeUrl, "https://tiles.example.com/hs-near.png");
    assert.deepEqual(calls[0]!.foregroundBounds, [10, 20, 12, 22]);
    assert.deepEqual(calls[0]!.hillshadeBounds, [11, 20, 13, 22]);
  });

  it("sets promoteId and feature-state paint expressions on unified search_footprint layers", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "fp-unified",
      origin: "search_footprint",
      renderKind: "geojson_vector",
      title: "Scenes",
      payload: {
        renderKind: "geojson_vector",
        data: {
          type: "FeatureCollection",
          features: [
            {
              type: "Feature",
              geometry: {
                type: "Polygon",
                coordinates: [[[10, 20], [11, 20], [11, 21], [10, 21], [10, 20]]],
              },
              properties: { sceneId: "S1A_TEST_1" },
            },
          ],
        },
      },
    });
    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer();
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));

    const src = map.getSource(computeUnifiedSourceId("fp-unified")) as { promoteId?: string };
    assert.equal(src.promoteId, "sceneId");
    const base = computeUnifiedBaseLayerId("fp-unified");
    const hoverHaloSpec = map.layerSpec(`${base}-hover-halo`);
    assert.ok(hoverHaloSpec, "dedicated 7px hover halo layer must be mounted");
    const hoverHaloPaint = hoverHaloSpec?.paint as Record<string, unknown>;
    assert.equal(hoverHaloPaint["line-color"], "#fde047");
    assert.equal(hoverHaloPaint["line-width"], 7);
    assert.ok(JSON.stringify(hoverHaloPaint["line-opacity"]).includes("feature-state"));
    assert.ok(JSON.stringify(hoverHaloPaint["line-opacity"]).includes("hover"));

    const dashedSpec = map.layerSpec(`${base}-line-dashed`);
    assert.ok(dashedSpec, "continental pass dashed layer must be mounted");
    assert.deepEqual((dashedSpec?.paint as Record<string, unknown>)["line-dasharray"], [5, 4]);
    assert.ok(JSON.stringify(dashedSpec?.filter).includes("isContinentalPass"));

    const lineSpec = map.layerSpec(`${base}-line`);
    const paint = lineSpec?.paint as Record<string, unknown>;
    assert.ok(Array.isArray(paint["line-color"]));
    assert.ok(Array.isArray(paint["line-width"]));
    assert.ok(Array.isArray(paint["line-opacity"]));
    assert.ok(JSON.stringify(paint["line-width"]).includes("feature-state"));
    assert.ok(JSON.stringify(paint["line-width"]).includes("selected"));
    assert.ok(JSON.stringify(paint["line-width"]).includes("hover"));
    assert.ok(
      !JSON.stringify(paint["line-color"]).includes("hover"),
      "orbit direction color stays visible inside the 7px hover halo",
    );

    // Layer opacity = 0 must scale hover-halo and dashed stroke opacity expressions to 0.
    store.setLayerOpacity("manual", "fp-unified", 0);
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    const zeroHaloOp = JSON.stringify(map.paintProp(`${base}-hover-halo`, "line-opacity"));
    assert.ok(zeroHaloOp.includes(",0,0]") || zeroHaloOp.endsWith(",0]"), `expected 0 hover halo opacity, got ${zeroHaloOp}`);
    const zeroDashedOp = JSON.stringify(map.paintProp(`${base}-line-dashed`, "line-opacity"));
    assert.ok(zeroDashedOp.includes(",0,0]") || zeroDashedOp.endsWith(",0]"), `expected 0 dashed opacity, got ${zeroDashedOp}`);
  });

  it("P1-D: single-field casingOpacity updates re-render cleanly via cache key and source signature", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "cased-vec",
      origin: "local_file",
      renderKind: "geojson_vector",
      title: "Cased Vector",
      metadata: { casingColor: "#000000", casingWidth: 4, casingOpacity: 0.9 },
      payload: {
        renderKind: "geojson_vector",
        data: { type: "FeatureCollection", features: [] },
      },
    });
    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer();
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    const casingId = `${computeUnifiedBaseLayerId("cased-vec")}-casing`;
    assert.equal(map.paintProp(casingId, "line-opacity"), 0.9);

    store.updateLayerMeta("manual", "cased-vec", {
      metadata: { casingColor: "#000000", casingWidth: 4, casingOpacity: 0.25 },
    });
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    assert.equal(map.paintProp(casingId, "line-opacity"), 0.25);
  });

  it("P2-A: cleanupPartialMount removes casing, hover-halo, and line-dashed layers", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer();
    const base = computeUnifiedBaseLayerId("partial-fp");
    const srcId = computeUnifiedSourceId("partial-fp");
    map.addSource(srcId, { type: "geojson", data: { type: "FeatureCollection", features: [] } });
    map.addLayer({ id: `${base}-casing`, type: "line", source: srcId });
    map.addLayer({ id: `${base}-hover-halo`, type: "line", source: srcId });
    map.addLayer({ id: `${base}-line-dashed`, type: "line", source: srcId });

    // Trigger fault isolation by passing a throwing layer on mount via proxy.
    let threw = false;
    const faultyMap = Object.create(map) as MockMapLibre;
    faultyMap.addLayer = (spec: Record<string, unknown>, beforeId?: string) => {
      if (String(spec.id).endsWith("-point") && !threw) {
        threw = true;
        throw new Error("simulated mount fault");
      }
      map.addLayer(spec, beforeId);
    };
    store.upsertLayer("manual", {
      id: "partial-fp",
      origin: "search_footprint",
      renderKind: "geojson_vector",
      title: "Partial",
      payload: {
        renderKind: "geojson_vector",
        data: { type: "FeatureCollection", features: [] },
      },
    });
    renderer.reconcile(faultyMap, store.getWorkspaceSnapshot("manual"));
    assert.equal(map.getLayer(`${base}-casing`), undefined);
    assert.equal(map.getLayer(`${base}-hover-halo`), undefined);
    assert.equal(map.getLayer(`${base}-line-dashed`), undefined);
    assert.equal(map.getSource(srcId), undefined);
  });

  it("PR328 P2-2: mounts distinct data-driven InSAR marker styles and reference label symbol layer and cleans them up", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "transient:insar-markers",
      origin: "insar_product",
      renderKind: "geojson_vector",
      groupId: "vectors_top",
      zSlot: "eostage-anchor-vector-top",
      title: "insar-markers",
      metadata: {
        panelHidden: true,
        derivedByWorkbenchMap: true,
        ephemeral: true,
        pointStyles: [
          { kind: "insar_reference", color: "#d97706", radius: 6, strokeColor: "#ffffff", strokeWidth: 2 },
          { kind: "insar_pixel", color: "#0f172a", radius: 5, strokeColor: "#ffffff", strokeWidth: 2 },
          { color: "#0f172a", radius: 5, strokeColor: "#ffffff", strokeWidth: 2 },
        ],
        labelStyle: {
          field: "label",
          color: "#d97706",
          haloColor: "#ffffff",
          kinds: ["insar_reference"],
          size: 12,
          offset: [0, -1.4],
        },
      },
      payload: {
        renderKind: "geojson_vector",
        data: {
          type: "FeatureCollection",
          features: [
            {
              type: "Feature",
              properties: { kind: "insar_reference", label: "Ref ★" },
              geometry: { type: "Point", coordinates: [110.5, 30.5] },
            },
            {
              type: "Feature",
              properties: { kind: "insar_pixel", label: "Px" },
              geometry: { type: "Point", coordinates: [110.6, 30.6] },
            },
          ],
        },
        featureCount: 2,
      },
    });
    const map = new MockMapLibre();
    const renderer = new UnifiedMapLibreRenderer();
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));

    const base = computeUnifiedBaseLayerId("transient:insar-markers");
    const pointSpec = map.layerSpec(`${base}-point`);
    assert.ok(pointSpec);
    const pointPaint = pointSpec?.paint as Record<string, unknown>;
    assert.deepEqual(pointPaint["circle-color"], [
      "match",
      ["get", "kind"],
      "insar_reference",
      "#d97706",
      "insar_pixel",
      "#0f172a",
      "#0f172a",
    ]);
    assert.deepEqual(pointPaint["circle-radius"], [
      "match",
      ["get", "kind"],
      "insar_reference",
      6,
      "insar_pixel",
      5,
      5,
    ]);

    const labelSpec = map.layerSpec(`${base}-label`);
    assert.ok(labelSpec, "reference label symbol layer must be mounted");
    assert.equal(labelSpec?.type, "symbol");
    assert.deepEqual(labelSpec?.filter, [
      "all",
      ["in", ["geometry-type"], ["literal", ["Point", "MultiPoint"]]],
      ["in", ["get", "kind"], ["literal", ["insar_reference"]]],
    ]);
    assert.deepEqual((labelSpec?.layout as Record<string, unknown>)["text-field"], [
      "to-string",
      ["get", "label"],
    ]);

    // Removal tears down both point and label symbol layers.
    store.removeLayer("manual", "transient:insar-markers");
    renderer.reconcile(map, store.getWorkspaceSnapshot("manual"));
    assert.equal(map.getLayer(`${base}-point`), undefined);
    assert.equal(map.getLayer(`${base}-label`), undefined);
    assert.equal(map.getSource(computeUnifiedSourceId("transient:insar-markers")), undefined);

    // Partial mount fault removes leaked -label symbol layer too.
    const partialMap = new MockMapLibre();
    const partialBase = computeUnifiedBaseLayerId("partial-insar-markers");
    const partialSrc = computeUnifiedSourceId("partial-insar-markers");
    partialMap.addSource(partialSrc, { type: "geojson", data: { type: "FeatureCollection", features: [] } });
    partialMap.addLayer({ id: `${partialBase}-label`, type: "symbol", source: partialSrc });
    let threw = false;
    const faulty = Object.create(partialMap) as MockMapLibre;
    faulty.addLayer = (spec: Record<string, unknown>, beforeId?: string) => {
      if (String(spec.id).endsWith("-point") && !threw) {
        threw = true;
        throw new Error("simulated marker mount fault");
      }
      partialMap.addLayer(spec, beforeId);
    };
    store.upsertLayer("manual", {
      id: "partial-insar-markers",
      origin: "insar_product",
      renderKind: "geojson_vector",
      title: "Partial Markers",
      payload: {
        renderKind: "geojson_vector",
        data: { type: "FeatureCollection", features: [] },
      },
    });
    renderer.reconcile(faulty, store.getWorkspaceSnapshot("manual"));
    assert.equal(partialMap.getLayer(`${partialBase}-label`), undefined);
    assert.equal(partialMap.getSource(partialSrc), undefined);
  });
});
