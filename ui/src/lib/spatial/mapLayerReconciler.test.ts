import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { buildGlobeMapStyle } from "./globeProtocol.ts";
import {
  ANCHOR_AOI_TOP,
  ANCHOR_BASEMAP,
  ANCHOR_CATALOG_FOOTPRINTS,
  ANCHOR_DECK_TOP,
  ANCHOR_PLACE_LABELS,
  ANCHOR_RASTER_BOTTOM,
  ANCHOR_RASTER_TOP,
  ANCHOR_SWIPE_CLIP,
  ANCHOR_VECTOR_TOP,
  ensureMapLayerAnchors,
  MAP_LAYER_ANCHOR_IDS,
  resolveBeforeAnchorId,
} from "./mapLayerAnchors.ts";
import {
  computeOrderedRasterLayerIds,
  makeReconcilerBaseLayerId,
  makeReconcilerSourceId,
  MapLayerReconciler,
  multiplyPixelBuffers,
  type MapReconcilerTarget,
} from "./mapLayerReconciler.ts";
import { rasterSourceId } from "./globeLayers.ts";
import type { MapLayerRecord } from "../mapLayers/types.ts";

class FakeMapLibreMap implements MapReconcilerTarget {
  sources = new Map<string, Record<string, unknown>>();
  layers: Array<{ id: string; spec: Record<string, unknown> }> = [];
  moveCalls: Array<{ id: string; beforeId?: string }> = [];

  constructor(initialLayers: ReadonlyArray<string | { id: string; type: string }> = []) {
    for (const item of initialLayers) {
      if (typeof item === "string") {
        this.layers.push({ id: item, spec: { id: item, type: "background" } });
      } else {
        this.layers.push({ id: item.id, spec: { id: item.id, type: item.type } });
      }
    }
  }

  getStyle(): { layers: Array<{ id: string; type?: string }> } {
    return {
      layers: this.layers.map((l) => ({ id: l.id, type: String(l.spec.type ?? "background") })),
    };
  }

  layerIds(): string[] {
    return this.layers.map((l) => l.id);
  }

  getSource(id: string): unknown {
    return this.sources.get(id);
  }

  addSource(id: string, source: Record<string, unknown>): void {
    if (this.sources.has(id)) {
      throw new Error(`Duplicate source ${id}`);
    }
    const stored: Record<string, unknown> = {
      ...source,
      setData: (nextData: unknown) => {
        stored.data = nextData;
      },
    };
    this.sources.set(id, stored);
  }

  removeSource(id: string): void {
    this.sources.delete(id);
  }

  getLayer(id: string): unknown {
    return this.layers.find((l) => l.id === id)?.spec;
  }

  addLayer(layer: Record<string, unknown>, beforeId?: string): void {
    const id = String(layer.id);
    if (this.layers.some((l) => l.id === id)) {
      throw new Error(`Duplicate layer ${id}`);
    }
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
    const idx = this.layers.findIndex((l) => l.id === id);
    if (idx >= 0) this.layers.splice(idx, 1);
  }

  moveLayer(id: string, beforeId?: string): void {
    this.moveCalls.push({ id, beforeId });
    const idx = this.layers.findIndex((l) => l.id === id);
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
    const paint = (entry.spec.paint ?? {}) as Record<string, unknown>;
    paint[name] = value;
    entry.spec.paint = paint;
  }

  setLayoutProperty(layerId: string, name: string, value: unknown): void {
    const entry = this.layers.find((l) => l.id === layerId);
    if (!entry) return;
    const layout = (entry.spec.layout ?? {}) as Record<string, unknown>;
    layout[name] = value;
    entry.spec.layout = layout;
  }

  simulateSetStyle(nextLayerIds: readonly string[]): void {
    this.sources.clear();
    this.layers = nextLayerIds.map((id) => ({ id, spec: { id, type: "background" } }));
    this.moveCalls = [];
  }
}

function makeRasterRecord(id: string, zIndex: number): MapLayerRecord {
  return {
    id,
    workspaceId: "manual",
    title: id,
    sourceKind: "gee_cloud",
    renderKind: "raster_tiles",
    anchorSlot: "raster_top",
    visible: true,
    opacity: 0.9,
    pinned: false,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    zIndex,
    status: "ready",
    bbox: [116.8, 31.5, 117.6, 32.1],
    legend: {},
    provenance: { createdAt: 1000 + zIndex },
    renderSpec: {
      renderKind: "raster_tiles",
      tileUrlTemplate: `/mock-tiles/${id}/{z}/{x}/{y}.png`,
    },
    style: { opacity: 0.9, visible: true },
    datasetId: "COPERNICUS/S2_SR_HARMONIZED",
    operation: "index_ndvi",
    unit: "",
  };
}

function makeVectorRecord(
  id: string,
  zIndex: number,
  overrides?: {
    opacity?: number;
    data?: Record<string, unknown>;
    style?: Partial<MapLayerRecord["style"]>;
  },
): MapLayerRecord {
  const opacity = overrides?.opacity ?? 0.85;
  return {
    id,
    workspaceId: "manual",
    title: id,
    sourceKind: "local_file",
    renderKind: "vector_geojson",
    anchorSlot: "vector_top",
    visible: true,
    opacity,
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: false,
    zIndex,
    status: "ready",
    bbox: [116.8, 31.5, 117.6, 32.1],
    legend: {},
    provenance: { createdAt: 2000 + zIndex, localPath: `/tmp/${id}.geojson` },
    renderSpec: {
      renderKind: "vector_geojson",
      data: overrides?.data ?? { type: "FeatureCollection", features: [] },
    },
    style: {
      opacity,
      visible: true,
      vectorFillColor: "#38bdf8",
      vectorStrokeColor: "#0284c7",
      ...(overrides?.style ?? {}),
    },
    localSubkind: "local_vector",
    localPath: `/tmp/${id}.geojson`,
  };
}

describe("Canonical Anchor Stack & MapLayerReconciler", () => {
  it("buildGlobeMapStyle injects all canonical eostage-anchor-* layers including ANCHOR_SWIPE_CLIP in strict bottom-to-top order", () => {
    const style = buildGlobeMapStyle({
      basemapKey: "satellite",
      projection: "mercator",
      placeLabelMode: "image",
    });
    const ids = style.layers.map((l) => l.id);

    for (const anchorId of MAP_LAYER_ANCHOR_IDS) {
      assert.ok(ids.includes(anchorId), `Missing anchor ${anchorId}`);
    }

    assert.ok(ids.indexOf("globe-basemap") < ids.indexOf(ANCHOR_BASEMAP));
    assert.ok(ids.indexOf(ANCHOR_BASEMAP) < ids.indexOf(ANCHOR_RASTER_BOTTOM));
    assert.ok(ids.indexOf(ANCHOR_RASTER_BOTTOM) < ids.indexOf(ANCHOR_RASTER_TOP));
    assert.ok(ids.indexOf(ANCHOR_RASTER_TOP) < ids.indexOf(ANCHOR_SWIPE_CLIP));
    assert.ok(ids.indexOf(ANCHOR_SWIPE_CLIP) < ids.indexOf("globe-place-labels"));
    assert.ok(ids.indexOf("globe-place-labels") < ids.indexOf(ANCHOR_PLACE_LABELS));
    assert.ok(ids.indexOf(ANCHOR_PLACE_LABELS) < ids.indexOf(ANCHOR_CATALOG_FOOTPRINTS));
    assert.ok(ids.indexOf(ANCHOR_CATALOG_FOOTPRINTS) < ids.indexOf(ANCHOR_VECTOR_TOP));
    assert.ok(ids.indexOf(ANCHOR_VECTOR_TOP) < ids.indexOf(ANCHOR_DECK_TOP));
    assert.ok(ids.indexOf(ANCHOR_DECK_TOP) < ids.indexOf(ANCHOR_AOI_TOP));
    assert.equal(resolveBeforeAnchorId("raster_bottom"), ANCHOR_RASTER_BOTTOM);
    assert.equal(resolveBeforeAnchorId("swipe_clip"), ANCHOR_SWIPE_CLIP);
  });

  it("[P1-2] ensureMapLayerAnchors places raster & swipe anchors below existing symbol layers on custom styles", () => {
    const customMap = new FakeMapLibreMap([
      { id: "custom-water", type: "fill" },
      { id: "custom-road-labels", type: "symbol" },
      { id: "custom-city-labels", type: "symbol" },
    ]);
    ensureMapLayerAnchors(customMap as never);
    const ids = customMap.layerIds();
    const firstSymbolIdx = ids.indexOf("custom-road-labels");
    assert.ok(ids.indexOf(ANCHOR_BASEMAP) < firstSymbolIdx);
    assert.ok(ids.indexOf(ANCHOR_RASTER_BOTTOM) < firstSymbolIdx);
    assert.ok(ids.indexOf(ANCHOR_RASTER_TOP) < firstSymbolIdx);
    assert.ok(ids.indexOf(ANCHOR_SWIPE_CLIP) < firstSymbolIdx);
    assert.ok(firstSymbolIdx < ids.indexOf(ANCHOR_PLACE_LABELS));
    assert.ok(ids.indexOf(ANCHOR_PLACE_LABELS) < ids.indexOf(ANCHOR_CATALOG_FOOTPRINTS));
    assert.ok(ids.indexOf(ANCHOR_CATALOG_FOOTPRINTS) < ids.indexOf(ANCHOR_VECTOR_TOP));
    assert.ok(ids.indexOf(ANCHOR_VECTOR_TOP) < ids.indexOf(ANCHOR_DECK_TOP));
    assert.ok(ids.indexOf(ANCHOR_DECK_TOP) < ids.indexOf(ANCHOR_AOI_TOP));
  });

  it("mounts rasters strictly below place labels and vectors strictly above place labels", () => {
    const style = buildGlobeMapStyle({
      basemapKey: "satellite",
      projection: "mercator",
      placeLabelMode: "image",
    });
    const map = new FakeMapLibreMap(style.layers.map((l) => l.id));
    const reconciler = new MapLayerReconciler();

    reconciler.reconcile(map, [makeRasterRecord("r1", 0), makeVectorRecord("v1", 1)]);

    const ids = map.layerIds();
    const rasterIdx = ids.indexOf(makeReconcilerBaseLayerId("r1"));
    const placeLabelsIdx = ids.indexOf("globe-place-labels");
    const vectorFillIdx = ids.indexOf(`${makeReconcilerBaseLayerId("v1")}-fill`);
    const aoiTopIdx = ids.indexOf(ANCHOR_AOI_TOP);

    assert.ok(rasterIdx >= 0, "raster layer mounted");
    assert.ok(placeLabelsIdx >= 0, "place labels present");
    assert.ok(vectorFillIdx >= 0, "vector layer mounted");
    assert.ok(rasterIdx < ids.indexOf(ANCHOR_RASTER_TOP));
    assert.ok(rasterIdx < placeLabelsIdx, "raster must stay below place labels");
    assert.ok(placeLabelsIdx < vectorFillIdx, "vector must stay above place labels");
    assert.ok(vectorFillIdx < ids.indexOf(ANCHOR_VECTOR_TOP));
    assert.ok(vectorFillIdx < aoiTopIdx);
  });

  it("[P0-1] never collides on CJK/Unicode or punctuated IDs and never tears down sibling layers", () => {
    const style = buildGlobeMapStyle({
      basemapKey: "satellite",
      projection: "mercator",
      placeLabelMode: "image",
    });
    const map = new FakeMapLibreMap(style.layers.map((l) => l.id));
    const reconciler = new MapLayerReconciler();

    const busanId = "local-gis:/data/釜山影像.tif";
    const seoulId = "local-gis:/data/首尔地形.tif";
    const underscoreId = "local-gis:a_b.tif";
    const dotId = "local-gis:a.b.tif";

    assert.notEqual(makeReconcilerSourceId(busanId), makeReconcilerSourceId(seoulId));
    assert.notEqual(makeReconcilerBaseLayerId(busanId), makeReconcilerBaseLayerId(seoulId));
    assert.notEqual(makeReconcilerSourceId(underscoreId), makeReconcilerSourceId(dotId));
    assert.notEqual(makeReconcilerBaseLayerId(underscoreId), makeReconcilerBaseLayerId(dotId));

    const busan = makeRasterRecord(busanId, 0);
    const seoul = makeRasterRecord(seoulId, 1);
    const under = makeRasterRecord(underscoreId, 2);
    const dot = makeRasterRecord(dotId, 3);

    reconciler.reconcile(map, [busan, seoul, under, dot]);
    assert.equal(map.sources.size, 4);
    assert.ok(map.getLayer(makeReconcilerBaseLayerId(busanId)));
    assert.ok(map.getLayer(makeReconcilerBaseLayerId(seoulId)));
    assert.ok(map.getLayer(makeReconcilerBaseLayerId(underscoreId)));
    assert.ok(map.getLayer(makeReconcilerBaseLayerId(dotId)));

    // Remove Busan and underscoreId -> Seoul and dotId MUST remain completely intact
    reconciler.reconcile(map, [seoul, dot]);
    assert.equal(map.sources.size, 2);
    assert.equal(map.getSource(makeReconcilerSourceId(busanId)), undefined);
    assert.equal(map.getLayer(makeReconcilerBaseLayerId(busanId)), undefined);
    assert.ok(map.getSource(makeReconcilerSourceId(seoulId)));
    assert.ok(map.getLayer(makeReconcilerBaseLayerId(seoulId)));
    assert.ok(map.getSource(makeReconcilerSourceId(dotId)));
    assert.ok(map.getLayer(makeReconcilerBaseLayerId(dotId)));
  });

  it("reorders rasters deterministically via moveLayer without recreating sources", () => {
    const style = buildGlobeMapStyle({
      basemapKey: "satellite",
      projection: "mercator",
      placeLabelMode: "image",
    });
    const map = new FakeMapLibreMap(style.layers.map((l) => l.id));
    const reconciler = new MapLayerReconciler();

    const rA = makeRasterRecord("rA", 0);
    const rB = makeRasterRecord("rB", 1);
    reconciler.reconcile(map, [rA, rB]);

    const lyrA = makeReconcilerBaseLayerId("rA");
    const lyrB = makeReconcilerBaseLayerId("rB");
    let ids = map.layerIds();
    assert.ok(ids.indexOf(lyrA) < ids.indexOf(lyrB));

    // Drag-reorder: swap rB below rA -> bottom-up [rB, rA]
    map.moveCalls = [];
    reconciler.reconcile(map, [rB, rA]);

    ids = map.layerIds();
    assert.ok(ids.indexOf(lyrB) < ids.indexOf(lyrA));
    assert.ok(map.moveCalls.length >= 2);
  });

  it("[P2-1] updates vector paint styles in-place, suppresses point stroke at 0% opacity, and unwraps antimeridian geometry", () => {
    const style = buildGlobeMapStyle({
      basemapKey: "satellite",
      projection: "mercator",
      placeLabelMode: "image",
    });
    const map = new FakeMapLibreMap(style.layers.map((l) => l.id));
    const reconciler = new MapLayerReconciler();

    const crossingLine = {
      type: "FeatureCollection",
      features: [
        {
          type: "Feature",
          properties: {},
          geometry: {
            type: "LineString",
            coordinates: [
              [170, 0],
              [-170, 1],
            ],
          },
        },
      ],
    };

    reconciler.reconcile(map, [
      makeVectorRecord("v-style", 0, {
        opacity: 0,
        data: crossingLine,
        style: {
          vectorFillColor: "#111111",
          vectorStrokeColor: "#222222",
          vectorStrokeWidth: 2,
          vectorPointRadius: 4,
        },
      }),
    ]);

    const srcId = makeReconcilerSourceId("v-style");
    const baseLyr = makeReconcilerBaseLayerId("v-style");
    const storedSrc = map.getSource(srcId) as { data: { features: Array<{ geometry: { coordinates: number[][] } }> } };
    // Antimeridian unwrapped: -170 becomes 190
    assert.equal(storedSrc.data.features[0].geometry.coordinates[1][0], 190);
    // 0% opacity suppresses circle-stroke-opacity on initial mount
    const pointSpec = map.getLayer(`${baseLyr}-point`) as { paint: Record<string, unknown> };
    assert.equal(pointSpec.paint["circle-opacity"], 0);
    assert.equal(pointSpec.paint["circle-stroke-opacity"], 0);

    // Update vector colors/widths/radius & opacity in-place without recreating source
    const prevSourceRef = map.getSource(srcId);
    reconciler.reconcile(map, [
      makeVectorRecord("v-style", 0, {
        opacity: 0.75,
        data: crossingLine,
        style: {
          vectorFillColor: "#ff0000",
          vectorStrokeColor: "#00ff00",
          vectorStrokeWidth: 5,
          vectorPointRadius: 9,
        },
      }),
    ]);
    assert.equal(map.getSource(srcId), prevSourceRef, "source must be updated in-place");
    const fillSpec = map.getLayer(`${baseLyr}-fill`) as { paint: Record<string, unknown> };
    const lineSpec = map.getLayer(`${baseLyr}-line`) as { paint: Record<string, unknown> };
    assert.equal(fillSpec.paint["fill-color"], "#ff0000");
    assert.equal(lineSpec.paint["line-color"], "#00ff00");
    assert.equal(lineSpec.paint["line-width"], 5);
    assert.equal(pointSpec.paint["circle-radius"], 9);
    assert.equal(pointSpec.paint["circle-color"], "#ff0000");
    assert.equal(pointSpec.paint["circle-stroke-color"], "#00ff00");
    assert.equal(pointSpec.paint["circle-stroke-opacity"], 0.75);
  });

  it("survives setStyle() via onBeforeStyleReload() with ZERO orphan sources or layers", () => {
    const style1 = buildGlobeMapStyle({
      basemapKey: "satellite",
      projection: "mercator",
      placeLabelMode: "image",
    });
    const map = new FakeMapLibreMap(style1.layers.map((l) => l.id));
    const reconciler = new MapLayerReconciler();

    const records = [makeRasterRecord("r1", 0), makeVectorRecord("v1", 1)];
    reconciler.reconcile(map, records);
    assert.equal(map.sources.size, 2);

    // Basemap switch triggers onBeforeStyleReload() + map.setStyle(style2) + reconcile()
    const style2 = buildGlobeMapStyle({
      basemapKey: "carto-dark",
      projection: "mercator",
      placeLabelMode: "image",
    });
    reconciler.onBeforeStyleReload();
    map.simulateSetStyle(style2.layers.map((l) => l.id));
    reconciler.reconcile(map, records);

    const r1Lyr = makeReconcilerBaseLayerId("r1");
    const v1Lyr = makeReconcilerBaseLayerId("v1");
    assert.equal(map.sources.size, 2);
    assert.ok(map.getLayer(r1Lyr));
    assert.ok(map.getLayer(`${v1Lyr}-fill`));
    assert.ok(map.getLayer(`${v1Lyr}-line`));
    assert.ok(map.getLayer(`${v1Lyr}-point`));

    // Removing all layers leaves ZERO orphan sources or layers
    reconciler.reconcile(map, []);
    assert.equal(map.sources.size, 0);
    assert.equal(reconciler.getOwnedSourceIds().length, 0);
    assert.equal(reconciler.getOwnedLayerIds().length, 0);
    assert.equal(map.getLayer(r1Lyr), undefined);
    assert.equal(map.getLayer(`${v1Lyr}-fill`), undefined);
  });

  it("forwards deck_layer records to DeckOverlayBridge anchored at ANCHOR_DECK_TOP", () => {
    const style = buildGlobeMapStyle({
      basemapKey: "satellite",
      projection: "mercator",
      placeLabelMode: "image",
    });
    const map = new FakeMapLibreMap(style.layers.map((l) => l.id));
    const pushed: unknown[][] = [];
    const reconciler = new MapLayerReconciler({
      deckSink: {
        setLayers: (layers) => {
          pushed.push(layers);
        },
      },
    });

    const deckRecord: MapLayerRecord = {
      id: "insar-vel",
      workspaceId: "insar:p1",
      title: "Velocity",
      sourceKind: "insar_deck",
      renderKind: "deck_layer",
      anchorSlot: "deck_top",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      zIndex: 1,
      status: "ready",
      bbox: [116.8, 31.5, 117.6, 32.1],
      legend: {},
      provenance: { createdAt: 3000 },
      renderSpec: {
        renderKind: "deck_layer",
        deckLayerId: "los-scatter-1",
        deckLayerType: "ScatterplotLayer",
        deckProps: { radiusMinPixels: 3 },
      },
      style: { opacity: 0.9, visible: true },
      insarProjectId: "p1",
      productKind: "velocity_points",
    };

    reconciler.reconcile(map, [deckRecord]);
    assert.equal(pushed.length, 1);
    assert.equal(pushed[0].length, 1);
    assert.equal((pushed[0][0] as { beforeId: string }).beforeId, ANCHOR_DECK_TOP);
    assert.equal(map.sources.size, 0, "deck_layer must not create MapLibre sources");
  });

  it("orders local GeoTIFF registry rasters above legacy catalog previews and honors shared zIndex reordering", () => {
    const style = buildGlobeMapStyle({
      basemapKey: "satellite",
      projection: "mercator",
      placeLabelMode: "image",
    });
    const map = new FakeMapLibreMap(style.layers.map((l) => l.id));
    const reconciler = new MapLayerReconciler();

    const localGeoTiff: MapLayerRecord = {
      id: "local-gis:/data/dem_clip.tif",
      workspaceId: "manual",
      title: "dem_clip.tif",
      sourceKind: "local_file",
      renderKind: "raster_image",
      anchorSlot: "raster_top",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      zIndex: 2,
      status: "ready",
      bbox: [116.8, 31.5, 117.6, 32.1],
      legend: {},
      provenance: { createdAt: 4000, localPath: "/data/dem_clip.tif" },
      renderSpec: {
        renderKind: "raster_image",
        imageUrl: "data:image/png;base64,AA==",
        bounds: [116.8, 31.5, 117.6, 32.1],
      },
      style: { opacity: 0.9, visible: true },
      localSubkind: "local_raster",
      localPath: "/data/dem_clip.tif",
    };

    const untrackedQuicklook = {
      id: "catalog-preview",
      url: "https://example.invalid/quicklook.png",
    };
    const pinnedQuicklook = {
      id: "preview:scene-1",
      url: "https://example.invalid/pinned.png",
      zIndex: 1,
    };

    const untrackedId = rasterSourceId(untrackedQuicklook);
    const pinnedId = rasterSourceId(pinnedQuicklook);
    const localLayerId = makeReconcilerBaseLayerId(localGeoTiff.id);

    // Mount legacy quicklooks + registry GeoTIFF under ANCHOR_RASTER_TOP
    map.addLayer({ id: untrackedId, type: "raster", source: untrackedId }, ANCHOR_RASTER_TOP);
    map.addLayer({ id: pinnedId, type: "raster", source: pinnedId }, ANCHOR_RASTER_TOP);
    reconciler.reconcile(map, [localGeoTiff]);

    const applyUnifiedOrder = (
      images: readonly typeof untrackedQuicklook[],
      registry: readonly MapLayerRecord[],
    ) => {
      for (const id of computeOrderedRasterLayerIds(images, registry)) {
        if (map.getLayer(id)) map.moveLayer(id, ANCHOR_RASTER_TOP);
      }
    };

    // 1. Default shared ordering: untracked catalog quicklook < pinned quicklook (z=1) < local GeoTIFF (z=2) < ANCHOR_RASTER_TOP
    applyUnifiedOrder([untrackedQuicklook, pinnedQuicklook], [localGeoTiff]);
    let ids = map.layerIds();
    assert.ok(ids.indexOf(untrackedId) < ids.indexOf(pinnedId), "untracked quicklook below pinned quicklook");
    assert.ok(ids.indexOf(pinnedId) < ids.indexOf(localLayerId), "local GeoTIFF must render above catalog quicklook");
    assert.ok(ids.indexOf(localLayerId) < ids.indexOf(ANCHOR_RASTER_TOP), "local GeoTIFF stays below ANCHOR_RASTER_TOP");

    // 2. User moves pinned quicklook above local GeoTIFF (z=3 vs z=2) -> shared ordering swaps them cleanly
    applyUnifiedOrder(
      [untrackedQuicklook, { ...pinnedQuicklook, zIndex: 3 }],
      [localGeoTiff],
    );
    ids = map.layerIds();
    assert.ok(ids.indexOf(untrackedId) < ids.indexOf(localLayerId), "untracked quicklook still stays below store rasters");
    assert.ok(ids.indexOf(localLayerId) < ids.indexOf(pinnedId), "reordered pinned quicklook renders above local GeoTIFF");
    assert.ok(ids.indexOf(pinnedId) < ids.indexOf(ANCHOR_RASTER_TOP));
  });
});

describe("hillshade_mdow terrain basemap (Slice I2-A R1 P2-2)", () => {
  it("mounts an MDOW hillshade image source and layer anchored at raster bottom", () => {
    const map = new FakeMapLibreMap();
    const reconciler = new MapLayerReconciler();
    const record: MapLayerRecord = {
      ...makeRasterRecord("mdow-1", 0),
      sourceKind: "local_file",
      renderKind: "hillshade_mdow",
      anchorSlot: "raster_bottom",
      renderSpec: {
        renderKind: "hillshade_mdow",
        imageUrl: "/mock-images/mdow.png",
        bounds: [116.8, 31.5, 117.6, 32.1],
        azimuths: [225, 270, 315, 360],
        altitudeDeg: 35,
        zFactor: 1.5,
      },
    };
    const normalRaster = makeRasterRecord("deform-1", 1);
    reconciler.reconcile(map, [record, normalRaster]);
    assert.ok(map.sources.has(makeReconcilerSourceId("mdow-1")), "MDOW image source must mount");
    assert.ok(
      map.layers.some((item) => item.id === makeReconcilerBaseLayerId("mdow-1")),
      "MDOW raster layer must mount",
    );

    // P2-1: computeOrderedRasterLayerIds must exclude hillshade_mdow so
    // orderRasterLayers never pulls MDOW out of ANCHOR_RASTER_BOTTOM up to ANCHOR_RASTER_TOP
    const orderedIds = computeOrderedRasterLayerIds([], [record, normalRaster]);
    assert.equal(orderedIds.includes(makeReconcilerBaseLayerId("mdow-1")), false);
    assert.equal(orderedIds.includes(makeReconcilerBaseLayerId("deform-1")), true);
    for (const id of orderedIds) {
      if (map.getLayer(id)) map.moveLayer(id, ANCHOR_RASTER_TOP);
    }

    const ids = map.layerIds();
    assert.ok(
      ids.indexOf(makeReconcilerBaseLayerId("mdow-1")) < ids.indexOf(ANCHOR_RASTER_BOTTOM),
      "MDOW hillshade must remain strictly below ANCHOR_RASTER_BOTTOM",
    );
    assert.ok(
      ids.indexOf(ANCHOR_RASTER_BOTTOM) < ids.indexOf(makeReconcilerBaseLayerId("deform-1")),
      "normal raster must remain above ANCHOR_RASTER_BOTTOM",
    );
  });
});

describe("pixel-level Multiply compositing over hillshade_mdow (Codex P2)", () => {
  function makeRasterImageRecord(
    id: string,
    zIndex: number,
    imageUrl: string,
    blendMode: "normal" | "multiply" = "normal",
  ): MapLayerRecord {
    return {
      id,
      workspaceId: "manual",
      title: id,
      sourceKind: "local_file",
      renderKind: "raster_image",
      anchorSlot: "raster_top",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      zIndex,
      status: "ready",
      bbox: [116.8, 31.5, 117.6, 32.1],
      legend: {},
      provenance: { createdAt: 5000 + zIndex },
      renderSpec: {
        renderKind: "raster_image",
        imageUrl,
        bounds: [116.8, 31.5, 117.6, 32.1],
      },
      style: { opacity: 0.9, visible: true, blendMode },
      localSubkind: "local_raster",
      localPath: `/tmp/${id}.tif`,
    };
  }

  function makeMdowRecord(id: string, imageUrl: string, visible = true): MapLayerRecord {
    return {
      ...makeRasterRecord(id, 0),
      sourceKind: "local_file",
      renderKind: "hillshade_mdow",
      anchorSlot: "raster_bottom",
      visible,
      renderSpec: {
        renderKind: "hillshade_mdow",
        imageUrl,
        bounds: [116.8, 31.5, 117.6, 32.1],
        azimuths: [225, 270, 315, 360],
        altitudeDeg: 35,
        zFactor: 1.5,
      },
      style: { opacity: 0.9, visible },
    };
  }

  it("multiplyPixelBuffers computes round((fg * hillshade_gray) / 255), preserves valid alpha, and outputs strictly transparent zeroed pixels when fgAlpha === 0", () => {
    const fg = new Uint8ClampedArray([
      200, 100, 50, 220,
      255, 0, 128, 0,
    ]);
    const hs = new Uint8ClampedArray([
      128, 128, 128, 255,
      255, 255, 255, 255,
    ]);
    const out = multiplyPixelBuffers(fg, hs);
    assert.deepEqual(Array.from(out), [
      Math.round((200 * 128) / 255),
      Math.round((100 * 128) / 255),
      Math.round((50 * 128) / 255),
      220,
      0,
      0,
      0,
      0,
    ]);
  });

  it("[Visual-P1] suppresses hillshade_mdow raster-opacity to 0 while a visible multiply foreground exists and restores it on normal/hide/remove", () => {
    const map = new FakeMapLibreMap();
    const reconciler = new MapLayerReconciler({
      compositeMultiplyImage: async () => ({ url: "data:image/png;multiply=ok" }),
    });
    const mdow = makeMdowRecord("mdow-p1", "/mock/mdow.png", true);
    const mdowLayerId = makeReconcilerBaseLayerId("mdow-p1");
    const fgMultiply = makeRasterImageRecord("vel-p1", 1, "/mock/vel.png", "multiply");
    const fgNormal = makeRasterImageRecord("vel-p1", 1, "/mock/vel.png", "normal");
    const fgHiddenMultiply: MapLayerRecord = {
      ...fgMultiply,
      visible: false,
      style: { ...fgMultiply.style, visible: false },
    };

    const getMdowOpacity = () =>
      (map.getLayer(mdowLayerId) as { paint?: Record<string, unknown> } | undefined)?.paint?.[
        "raster-opacity"
      ];

    // 1. Initial mount with visible multiply foreground -> hillshade_mdow backdrop opacity suppressed to 0
    reconciler.reconcile(map, [mdow, fgMultiply]);
    assert.equal(
      getMdowOpacity(),
      0,
      "hillshade_mdow raster-opacity must be 0 when multiply foreground is visible",
    );

    // 2. Foreground switches to normal -> hillshade_mdow restores its configured opacity
    reconciler.reconcile(map, [mdow, fgNormal]);
    assert.equal(
      getMdowOpacity(),
      mdow.opacity,
      "hillshade_mdow restores opacity when multiply is disabled",
    );

    // 3. Re-enable multiply -> suppressed to 0 again
    reconciler.reconcile(map, [mdow, fgMultiply]);
    assert.equal(getMdowOpacity(), 0);

    // 4. Hide foreground while still multiply -> hillshade_mdow restores its configured opacity
    reconciler.reconcile(map, [mdow, fgHiddenMultiply]);
    assert.equal(
      getMdowOpacity(),
      mdow.opacity,
      "hillshade_mdow restores opacity when multiply foreground is hidden",
    );

    // 5. Re-show multiply foreground -> suppressed to 0; remove foreground -> restores opacity
    reconciler.reconcile(map, [mdow, fgMultiply]);
    assert.equal(getMdowOpacity(), 0);
    reconciler.reconcile(map, [mdow]);
    assert.equal(getMdowOpacity(), mdow.opacity);
  });

  it("triggers pixel Multiply compositing via updateImage when hillshade_mdow is visible and restores original URL on normal/hide/remove", async () => {
    const map = new FakeMapLibreMap();
    const updateCalls: Array<{ sourceId: string; url?: string }> = [];
    const origAddSource = map.addSource.bind(map);
    map.addSource = (id: string, source: Record<string, unknown>) => {
      origAddSource(id, source);
      const stored = map.sources.get(id)!;
      stored.updateImage = (opts: { url?: string; image?: unknown; coordinates?: unknown }) => {
        if (opts.url !== undefined) stored.url = opts.url;
        if (opts.image !== undefined) stored.image = opts.image;
        updateCalls.push({ sourceId: id, url: opts.url });
      };
    };

    const compositorCalls: Array<{ foregroundUrl: string; hillshadeUrl: string }> = [];
    const reconciler = new MapLayerReconciler({
      compositeMultiplyImage: async ({ foregroundUrl, hillshadeUrl }) => {
        compositorCalls.push({ foregroundUrl, hillshadeUrl });
        const blended = multiplyPixelBuffers(
          new Uint8ClampedArray([200, 100, 50, 255]),
          new Uint8ClampedArray([128, 128, 128, 255]),
        );
        return { url: `data:image/png;multiply=${Array.from(blended).join(",")}` };
      },
    });

    const mdow = makeMdowRecord("mdow-1", "/mock/mdow.png", true);
    const fgNormal = makeRasterImageRecord("vel-1", 1, "/mock/vel.png", "normal");
    const fgSrcId = makeReconcilerSourceId("vel-1");

    // 1. Initial mount in normal mode -> no compositing, original URL intact
    reconciler.reconcile(map, [mdow, fgNormal]);
    assert.equal(compositorCalls.length, 0);
    assert.equal((map.getSource(fgSrcId) as Record<string, unknown>).url, "/mock/vel.png");

    // 2. Toggle foreground to multiply -> triggers pixel compositor & updates image source
    const fgMultiply = makeRasterImageRecord("vel-1", 1, "/mock/vel.png", "multiply");
    reconciler.reconcile(map, [mdow, fgMultiply]);
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(compositorCalls.length, 1);
    assert.deepEqual(compositorCalls[0], {
      foregroundUrl: "/mock/vel.png",
      hillshadeUrl: "/mock/mdow.png",
    });
    assert.equal(
      (map.getSource(fgSrcId) as Record<string, unknown>).url,
      "data:image/png;multiply=100,50,25,255",
    );
    assert.equal(updateCalls[updateCalls.length - 1]?.url, "data:image/png;multiply=100,50,25,255");

    // 3. Toggle back to normal -> restores exact original URL
    reconciler.reconcile(map, [mdow, fgNormal]);
    assert.equal((map.getSource(fgSrcId) as Record<string, unknown>).url, "/mock/vel.png");

    // 4. Re-enable multiply, then hide hillshade_mdow -> restores original URL automatically
    reconciler.reconcile(map, [mdow, fgMultiply]);
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(
      (map.getSource(fgSrcId) as Record<string, unknown>).url,
      "data:image/png;multiply=100,50,25,255",
    );
    reconciler.reconcile(map, [makeMdowRecord("mdow-1", "/mock/mdow.png", false), fgMultiply]);
    assert.equal((map.getSource(fgSrcId) as Record<string, unknown>).url, "/mock/vel.png");

    // 5. Re-show updated hillshade_mdow -> recomposites with new hillshade URL
    reconciler.reconcile(map, [makeMdowRecord("mdow-1", "/mock/mdow-v2.png", true), fgMultiply]);
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(compositorCalls[compositorCalls.length - 1]?.hillshadeUrl, "/mock/mdow-v2.png");
    assert.equal(
      (map.getSource(fgSrcId) as Record<string, unknown>).url,
      "data:image/png;multiply=100,50,25,255",
    );

    // 6. Remove hillshade_mdow -> restores original URL
    reconciler.reconcile(map, [fgMultiply]);
    assert.equal((map.getSource(fgSrcId) as Record<string, unknown>).url, "/mock/vel.png");
  });

  it("remounts image source when updateImage is unavailable and guards against stale async callbacks", async () => {
    const map = new FakeMapLibreMap();
    let resolveSlow!: (v: { url: string }) => void;
    const slowPromise = new Promise<{ url: string }>((resolve) => {
      resolveSlow = resolve;
    });
    let callIndex = 0;
    const reconciler = new MapLayerReconciler({
      compositeMultiplyImage: async () => {
        callIndex += 1;
        if (callIndex === 1) return { url: "data:image/png;composited-remount" };
        return slowPromise;
      },
    });

    const mdow = makeMdowRecord("mdow-1", "/mock/mdow.png", true);
    const fgNormal = makeRasterImageRecord("vel-2", 1, "/mock/vel-2.png", "normal");
    const fgMultiply = makeRasterImageRecord("vel-2", 1, "/mock/vel-2.png", "multiply");
    const fgSrcId = makeReconcilerSourceId("vel-2");

    // Without updateImage on FakeMapLibreMap source, reconciler remounts source cleanly
    reconciler.reconcile(map, [mdow, fgNormal]);
    reconciler.reconcile(map, [mdow, fgMultiply]);
    await new Promise((r) => setTimeout(r, 0));
    assert.equal((map.getSource(fgSrcId) as Record<string, unknown>).url, "data:image/png;composited-remount");

    // Switch back to normal -> remounts with original URL
    reconciler.reconcile(map, [mdow, fgNormal]);
    assert.equal((map.getSource(fgSrcId) as Record<string, unknown>).url, "/mock/vel-2.png");

    // Async race guard: start slow multiply, then switch back to normal before it resolves
    reconciler.reconcile(map, [mdow, fgMultiply]);
    reconciler.reconcile(map, [mdow, fgNormal]);
    resolveSlow({ url: "data:image/png;stale-should-be-ignored" });
    await new Promise((r) => setTimeout(r, 0));
    assert.equal((map.getSource(fgSrcId) as Record<string, unknown>).url, "/mock/vel-2.png");
  });

  it("degrades safely without throwing in headless Node environments lacking Canvas 2D", async () => {
    const map = new FakeMapLibreMap();
    const reconciler = new MapLayerReconciler();
    const mdow = makeMdowRecord("mdow-1", "/mock/mdow.png", true);
    const fgMultiply = makeRasterImageRecord("vel-headless", 1, "/mock/vel-headless.png", "multiply");
    assert.doesNotThrow(() => {
      reconciler.reconcile(map, [mdow, fgMultiply]);
    });
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(
      (map.getSource(makeReconcilerSourceId("vel-headless")) as Record<string, unknown>).url,
      "/mock/vel-headless.png",
    );
  });

  it("[E2E-P0] never passes data: URLs to addSource or updateImage when imageLoader is active and uploads in-memory canvas directly for Multiply", async () => {
    const map = new FakeMapLibreMap();
    const addSourceCalls: Array<{ id: string; source: Record<string, unknown> }> = [];
    const updateCalls: Array<{ sourceId: string; opts: Record<string, unknown> }> = [];
    const origAddSource = map.addSource.bind(map);
    map.addSource = (id: string, source: Record<string, unknown>) => {
      addSourceCalls.push({ id, source: { ...source } });
      origAddSource(id, source);
      const stored = map.sources.get(id)!;
      stored.updateImage = (opts: Record<string, unknown>) => {
        if ("url" in opts) stored.url = opts.url;
        if ("image" in opts) stored.image = opts.image;
        updateCalls.push({ sourceId: id, opts: { ...opts } });
      };
    };

    const fgImage = { tag: "fg-img", naturalWidth: 1, naturalHeight: 1, rgba: new Uint8ClampedArray([200, 100, 50, 220]) };
    const hsImage = { tag: "hs-img", naturalWidth: 1, naturalHeight: 1, rgba: new Uint8ClampedArray([128, 128, 128, 255]) };
    let lastDrawn: typeof fgImage | null = null;
    let putPixels: Uint8ClampedArray | null = null;
    const createdCanvases: unknown[] = [];

    const prevDocument = (globalThis as Record<string, unknown>).document;
    (globalThis as Record<string, unknown>).document = {
      createElement: (tag: string) => {
        assert.equal(tag, "canvas");
        const fakeCanvas = {
          width: 0,
          height: 0,
          toDataURL: () => {
            throw new Error("toDataURL must NOT be called for Multiply GPU upload");
          },
          getContext: (kind: string) => {
            assert.equal(kind, "2d");
            return {
              clearRect: () => {},
              drawImage: (img: typeof fgImage) => {
                lastDrawn = img;
              },
              getImageData: () => ({
                data: lastDrawn?.rgba ?? new Uint8ClampedArray(4),
                width: 1,
                height: 1,
              }),
              createImageData: (w: number, h: number) => ({
                data: new Uint8ClampedArray(w * h * 4),
                width: w,
                height: h,
              }),
              putImageData: (imgData: { data: Uint8ClampedArray }) => {
                putPixels = new Uint8ClampedArray(imgData.data);
              },
            };
          },
        };
        createdCanvases.push(fakeCanvas);
        return fakeCanvas;
      },
    };

    try {
      const reconciler = new MapLayerReconciler({
        loadImage: async (url: string) => {
          if (url.includes("mdow")) return hsImage;
          return fgImage;
        },
      });

      const mdowDataUrl = "data:image/png;base64,mdow_hillshade_bytes";
      const fgDataUrl = "data:image/png;base64,insar_los_bytes";
      const mdow = makeMdowRecord("mdow-csp", mdowDataUrl, true);
      const fgMultiply = makeRasterImageRecord("insar-los-csp", 1, fgDataUrl, "multiply");
      const fgNormal = makeRasterImageRecord("insar-los-csp", 1, fgDataUrl, "normal");
      const fgSrcId = makeReconcilerSourceId("insar-los-csp");

      // 1. Initial mount with shouldMultiply === true
      reconciler.reconcile(map, [mdow, fgMultiply]);
      await new Promise((r) => setTimeout(r, 0));

      // Zero data: URLs passed to addSource or updateImage
      for (const call of addSourceCalls) {
        assert.equal(
          typeof call.source.url === "string" && call.source.url.startsWith("data:"),
          false,
          `addSource(${call.id}) must never pass data: url when imageLoader is set`,
        );
        assert.equal("url" in call.source, false, `addSource(${call.id}) must omit url`);
      }
      for (const call of updateCalls) {
        assert.equal("url" in call.opts, false, `updateImage(${call.sourceId}) must not pass url`);
      }

      const fgUpdates1 = updateCalls.filter((c) => c.sourceId === fgSrcId);
      assert.equal(fgUpdates1.length, 1);
      assert.equal(fgUpdates1[0]!.opts.image, createdCanvases[0], "Multiply must upload in-memory canvas directly");
      assert.deepEqual(Array.from(putPixels ?? []), [
        Math.round((200 * 128) / 255),
        Math.round((100 * 128) / 255),
        Math.round((50 * 128) / 255),
        220,
      ]);

      // 2. Toggle Multiply OFF -> restores original fgImage via imageLoader (no data: url)
      reconciler.reconcile(map, [mdow, fgNormal]);
      await new Promise((r) => setTimeout(r, 0));
      const fgUpdates2 = updateCalls.filter((c) => c.sourceId === fgSrcId);
      assert.equal(fgUpdates2[fgUpdates2.length - 1]!.opts.image, fgImage);
      assert.equal("url" in fgUpdates2[fgUpdates2.length - 1]!.opts, false);

      // 3. Toggle Multiply back ON -> re-uploads fresh composited canvas (no data: url)
      reconciler.reconcile(map, [mdow, fgMultiply]);
      await new Promise((r) => setTimeout(r, 0));
      const fgUpdates3 = updateCalls.filter((c) => c.sourceId === fgSrcId);
      assert.equal(fgUpdates3[fgUpdates3.length - 1]!.opts.image, createdCanvases[1]);
      assert.equal("url" in fgUpdates3[fgUpdates3.length - 1]!.opts, false);
    } finally {
      if (prevDocument === undefined) {
        delete (globalThis as Record<string, unknown>).document;
      } else {
        (globalThis as Record<string, unknown>).document = prevDocument;
      }
    }
  });

  it("[E2E-P0] decodes custom compositor data: URLs via imageLoader and cancels stale async uploads on toggle-off", async () => {
    const map = new FakeMapLibreMap();
    const updateCalls: Array<{ sourceId: string; opts: Record<string, unknown> }> = [];
    const origAddSource = map.addSource.bind(map);
    map.addSource = (id: string, source: Record<string, unknown>) => {
      origAddSource(id, source);
      const stored = map.sources.get(id)!;
      stored.updateImage = (opts: Record<string, unknown>) => {
        if ("url" in opts) stored.url = opts.url;
        if ("image" in opts) stored.image = opts.image;
        updateCalls.push({ sourceId: id, opts: { ...opts } });
      };
    };

    let resolveSlowComposite!: (v: { url: string }) => void;
    let callCount = 0;
    const decodedComposite = { tag: "decoded-composite" };
    const decodedOriginal = { tag: "decoded-original" };

    const reconciler = new MapLayerReconciler({
      loadImage: async (url: string) =>
        url.includes("composited") ? decodedComposite : decodedOriginal,
      compositeMultiplyImage: async () => {
        callCount += 1;
        if (callCount === 1) return { url: "data:image/png;base64,composited_v1" };
        return new Promise<{ url: string }>((resolve) => {
          resolveSlowComposite = resolve;
        });
      },
    });

    const mdow = makeMdowRecord("mdow-race", "data:image/png;base64,mdow", true);
    const fgMultiply = makeRasterImageRecord("los-race", 1, "data:image/png;base64,orig", "multiply");
    const fgNormal = makeRasterImageRecord("los-race", 1, "data:image/png;base64,orig", "normal");
    const fgSrcId = makeReconcilerSourceId("los-race");

    // 1. Custom compositor returns data: URL -> decoded via imageLoader, never passed as updateImage({ url })
    reconciler.reconcile(map, [mdow, fgMultiply]);
    await new Promise((r) => setTimeout(r, 10));
    const afterMount = updateCalls.filter((c) => c.sourceId === fgSrcId);
    assert.equal(afterMount[afterMount.length - 1]!.opts.image, decodedComposite);
    assert.equal("url" in afterMount[afterMount.length - 1]!.opts, false);

    // 2. Toggle OFF -> ON (slow) -> OFF before slow composite resolves -> stale composite dropped
    reconciler.reconcile(map, [mdow, fgNormal]);
    await new Promise((r) => setTimeout(r, 0));
    reconciler.reconcile(map, [mdow, fgMultiply]);
    reconciler.reconcile(map, [mdow, fgNormal]);
    resolveSlowComposite({ url: "data:image/png;base64,composited_stale" });
    await new Promise((r) => setTimeout(r, 10));

    const finalUpdates = updateCalls.filter((c) => c.sourceId === fgSrcId);
    assert.equal(finalUpdates[finalUpdates.length - 1]!.opts.image, decodedOriginal);
    for (const c of updateCalls) {
      assert.equal("url" in c.opts, false, "updateImage must never receive data: url when imageLoader is active");
    }
  });
});
