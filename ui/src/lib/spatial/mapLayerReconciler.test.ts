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
  ANCHOR_VECTOR_TOP,
  MAP_LAYER_ANCHOR_IDS,
} from "./mapLayerAnchors.ts";
import { MapLayerReconciler, type MapReconcilerTarget } from "./mapLayerReconciler.ts";
import type { MapLayerRecord } from "../mapLayers/types.ts";

class FakeMapLibreMap implements MapReconcilerTarget {
  sources = new Map<string, Record<string, unknown>>();
  layers: Array<{ id: string; spec: Record<string, unknown> }> = [];
  moveCalls: Array<{ id: string; beforeId?: string }> = [];

  constructor(initialLayerIds: readonly string[] = []) {
    for (const id of initialLayerIds) {
      this.layers.push({ id, spec: { id, type: "background" } });
    }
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
    zIndex,
    bbox: [116.8, 31.5, 117.6, 32.1],
    createdAt: 1000 + zIndex,
    updatedAt: 1000 + zIndex,
    renderSpec: {
      renderKind: "raster_tiles",
      tileUrlTemplate: `https://example.com/${id}/{z}/{x}/{y}.png`,
    },
    style: {},
    sourceMeta: { sourceKind: "gee_cloud" },
  };
}

function makeVectorRecord(id: string, zIndex: number): MapLayerRecord {
  return {
    id,
    workspaceId: "manual",
    title: id,
    sourceKind: "local_file",
    renderKind: "vector_geojson",
    anchorSlot: "vector_top",
    visible: true,
    opacity: 0.85,
    pinned: true,
    zIndex,
    bbox: [116.8, 31.5, 117.6, 32.1],
    createdAt: 2000 + zIndex,
    updatedAt: 2000 + zIndex,
    renderSpec: {
      renderKind: "vector_geojson",
      data: { type: "FeatureCollection", features: [] },
    },
    style: {
      vectorFillColor: "#38bdf8",
      vectorStrokeColor: "#0284c7",
    },
    sourceMeta: { sourceKind: "local_file", localPath: `/tmp/${id}.geojson`, format: "geojson" },
  };
}

describe("8-Anchor Stack & MapLayerReconciler", () => {
  it("buildGlobeMapStyle injects all 8 canonical eostage-anchor-* layers in strict bottom-to-top order", () => {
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
    assert.ok(ids.indexOf(ANCHOR_RASTER_TOP) < ids.indexOf("globe-place-labels"));
    assert.ok(ids.indexOf("globe-place-labels") < ids.indexOf(ANCHOR_PLACE_LABELS));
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
    const rasterIdx = ids.indexOf("eostage-reg-lyr-r1");
    const placeLabelsIdx = ids.indexOf("globe-place-labels");
    const vectorFillIdx = ids.indexOf("eostage-reg-lyr-v1-fill");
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

    let ids = map.layerIds();
    assert.ok(ids.indexOf("eostage-reg-lyr-rA") < ids.indexOf("eostage-reg-lyr-rB"));

    // Drag-reorder: swap rB below rA -> bottom-up [rB, rA]
    map.moveCalls = [];
    reconciler.reconcile(map, [rB, rA]);

    ids = map.layerIds();
    assert.ok(ids.indexOf("eostage-reg-lyr-rB") < ids.indexOf("eostage-reg-lyr-rA"));
    assert.ok(map.moveCalls.length >= 2);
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

    assert.equal(map.sources.size, 2);
    assert.ok(map.getLayer("eostage-reg-lyr-r1"));
    assert.ok(map.getLayer("eostage-reg-lyr-v1-fill"));
    assert.ok(map.getLayer("eostage-reg-lyr-v1-line"));
    assert.ok(map.getLayer("eostage-reg-lyr-v1-point"));

    // Removing all layers leaves ZERO orphan sources or layers
    reconciler.reconcile(map, []);
    assert.equal(map.sources.size, 0);
    assert.equal(reconciler.getOwnedSourceIds().length, 0);
    assert.equal(reconciler.getOwnedLayerIds().length, 0);
    assert.equal(map.getLayer("eostage-reg-lyr-r1"), undefined);
    assert.equal(map.getLayer("eostage-reg-lyr-v1-fill"), undefined);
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
      projectId: "p1",
      productKind: "velocity_points",
    };

    reconciler.reconcile(map, [deckRecord]);
    assert.equal(pushed.length, 1);
    assert.equal(pushed[0].length, 1);
    assert.equal((pushed[0][0] as { beforeId: string }).beforeId, ANCHOR_DECK_TOP);
    assert.equal(map.sources.size, 0, "deck_layer must not create MapLibre sources");
  });
});
