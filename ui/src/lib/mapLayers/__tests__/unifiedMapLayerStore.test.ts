import { describe, it, beforeEach } from "node:test";
import assert from "node:assert/strict";
import {
  createUnifiedMapLayerStore,
  normalizeUnifiedWorkspaceId,
  selectActiveSwipePair,
  selectGroupedLayers,
  selectLayersByOrigin,
  selectOrderedLayers,
  selectRenderPlanBottomUp,
  type UnifiedMapLayerStore,
} from "../unifiedMapLayerStore.ts";
import {
  UNIFIED_ANCHOR_AOI_TOP,
  UNIFIED_ANCHOR_DECK_TOP,
  UNIFIED_ANCHOR_RASTER_TOP,
  UNIFIED_ANCHOR_SWIPE_CLIP,
  UNIFIED_ANCHOR_VECTOR_TOP,
} from "../unifiedTypes.ts";
import type { StorageAdapter } from "../unifiedPersistence.ts";

function createMemoryStorage(): StorageAdapter {
  const map = new Map<string, string>();
  return {
    getItem: (k) => (map.has(k) ? map.get(k)! : null),
    setItem: (k, v) => {
      map.set(k, v);
    },
    removeItem: (k) => {
      map.delete(k);
    },
  };
}

describe("unifiedMapLayerStore — SSOT Engine, Workspace Isolation & Lifecycle", () => {
  let store: UnifiedMapLayerStore;

  beforeEach(() => {
    store = createUnifiedMapLayerStore({ storage: null });
  });

  it("enforces strict workspace isolation and normalizes workspace IDs cleanly", () => {
    assert.equal(normalizeUnifiedWorkspaceId(""), "manual");
    assert.equal(normalizeUnifiedWorkspaceId("   "), "manual");
    assert.equal(normalizeUnifiedWorkspaceId("agent:"), "manual");
    assert.equal(normalizeUnifiedWorkspaceId("insar:"), "manual");
    assert.equal(normalizeUnifiedWorkspaceId("session:"), "manual");
    assert.equal(normalizeUnifiedWorkspaceId("agent:draft"), "agent:draft");
    assert.equal(normalizeUnifiedWorkspaceId("agent:sess-1"), "agent:sess-1");
    assert.equal(normalizeUnifiedWorkspaceId("insar:mexico"), "insar:mexico");

    store.upsertLayer("manual", {
      id: "local-dem",
      origin: "local_file",
      renderKind: "cog_image",
      title: "Local DEM",
      bbox: [116.8, 31.5, 117.6, 32.1],
      provenance: { filePath: "/data/dem.tif", fileFormat: "geotiff" },
      payload: { renderKind: "cog_image", imageUrl: "/dem.png", bounds: [116.8, 31.5, 117.6, 32.1] },
    });

    store.upsertLayer("agent:draft", {
      id: "draft-gee",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "Draft NDVI",
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "/tiles/ndvi/{z}/{x}/{y}.png" },
    });

    store.upsertLayer("insar:p1", {
      id: "insar-ps",
      origin: "insar_product",
      renderKind: "deck_overlay",
      title: "PS/DS Velocity",
      payload: {
        renderKind: "deck_overlay",
        deckLayerId: "insar-ps",
        deckLayerType: "ScatterplotLayer",
        deckProps: { pointRadiusMinPixels: 2 },
      },
    });

    const snap = store.getSnapshot();
    assert.deepEqual(
      selectOrderedLayers(snap, "manual").map((l) => [l.id, l.origin, l.zSlot]),
      [["local-dem", "local_file", UNIFIED_ANCHOR_RASTER_TOP]],
    );
    assert.deepEqual(
      selectOrderedLayers(snap, "agent:draft").map((l) => l.id),
      ["draft-gee"],
    );
    assert.deepEqual(
      selectOrderedLayers(snap, "insar:p1").map((l) => [l.id, l.origin, l.zSlot]),
      [["insar-ps", "insar_product", UNIFIED_ANCHOR_DECK_TOP]],
    );
    assert.equal(selectOrderedLayers(snap, "agent:other").length, 0);

    // Referential stability for useSyncExternalStore
    assert.strictEqual(
      store.getWorkspaceSnapshot("manual"),
      store.getWorkspaceSnapshot("manual"),
    );
    assert.strictEqual(
      store.getWorkspaceSnapshot("agent:uncreated"),
      store.getWorkspaceSnapshot("agent:uncreated"),
    );
  });

  it("strips legacy gee: prefixes on upsert/update/remove and supports all style/colormap/reference operations", () => {
    const inserted = store.upsertLayer("manual", {
      id: "gee:insar-vel-1",
      origin: "insar_product",
      renderKind: "cog_image",
      title: "Mexico LOS Velocity",
      bbox: [-99.4, 19.2, -98.8, 19.7],
      payload: { renderKind: "cog_image", imageUrl: "/vel.png", bounds: [-99.4, 19.2, -98.8, 19.7] },
      style: {
        opacity: 0.85,
        legend: { title: "Velocity", unit: "mm/yr", min: -50, max: 50 },
      },
    });
    assert.equal(inserted.id, "insar-vel-1");

    assert.equal(store.setLayerOpacity("manual", "gee:insar-vel-1", 1.8), true);
    assert.equal(store.getWorkspaceSnapshot("manual").layersById["insar-vel-1"]?.style.opacity, 1);

    assert.equal(store.setLayerOpacity("manual", "insar-vel-1", -0.5), true);
    assert.equal(store.getWorkspaceSnapshot("manual").layersById["insar-vel-1"]?.style.opacity, 0);

    assert.equal(store.setLayerVisibility("manual", "insar-vel-1", false), true);
    assert.equal(store.getWorkspaceSnapshot("manual").layersById["insar-vel-1"]?.style.visible, false);

    assert.equal(store.setLayerBlendMode("manual", "insar-vel-1", "multiply"), true);
    assert.equal(
      store.getWorkspaceSnapshot("manual").layersById["insar-vel-1"]?.style.blendMode,
      "multiply",
    );
    assert.equal(store.setLayerBlendMode("manual", "insar-vel-1", "screen" as never), false);

    assert.equal(
      store.setLayerColormap("manual", "insar-vel-1", {
        colormapId: "vik",
        stretchMode: "symmetric_zero",
        stretchVmin: -80,
        stretchVmax: 80,
      }),
      true,
    );
    const afterCmap = store.getWorkspaceSnapshot("manual").layersById["insar-vel-1"];
    assert.equal(afterCmap?.style.colormapId, "vik");
    assert.equal(afterCmap?.style.stretchVmin, -80);
    assert.equal(afterCmap?.style.stretchVmax, 80);
    assert.equal(afterCmap?.style.legend?.min, -80);
    assert.equal(afterCmap?.style.legend?.max, 80);

    assert.equal(store.setLayerReferencePoint("manual", "insar-vel-1", [19.43, -99.13]), true);
    assert.deepEqual(
      store.getWorkspaceSnapshot("manual").layersById["insar-vel-1"]?.style.referenceLatLon,
      [19.43, -99.13],
    );
    assert.equal(store.setLayerReferencePoint("manual", "insar-vel-1", [NaN, 0]), false);

    assert.equal(store.removeLayer("manual", "gee:insar-vel-1"), true);
    assert.equal(store.getWorkspaceSnapshot("manual").orderedLayerIds.length, 0);
  });

  it("supports cross-origin swipe compare (local_file vs gee_cloud) and clears swipe when a swiped layer is removed", () => {
    store.upsertLayer("manual", {
      id: "local-geotiff",
      origin: "local_file",
      renderKind: "cog_image",
      title: "Local GeoTIFF",
      payload: { renderKind: "cog_image", imageUrl: "/a.png", bounds: [116, 31, 117, 32] },
    });
    store.upsertLayer("manual", {
      id: "gee-ndvi",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "GEE NDVI",
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "/tiles/{z}/{x}/{y}.png" },
    });
    store.upsertLayer("manual", {
      id: "open-sci-vec",
      origin: "open_science",
      renderKind: "geojson_vector",
      title: "Open Science Rivers",
      payload: { renderKind: "geojson_vector", data: { type: "FeatureCollection", features: [] } },
    });

    // Vector layer is not swipeEligible
    store.setSwipeState("manual", {
      active: true,
      leftLayerId: "open-sci-vec",
      rightLayerId: "gee-ndvi",
    });
    assert.equal(store.getWorkspaceSnapshot("manual").swipe.active, false);

    // Cross-origin raster swipe succeeds
    store.setSwipeState("manual", {
      active: true,
      leftLayerId: "local-geotiff",
      rightLayerId: "gee-ndvi",
      splitRatio: 0.65,
    });
    const pair = selectActiveSwipePair(store.getSnapshot(), "manual");
    assert.ok(pair);
    assert.equal(pair.left.id, "local-geotiff");
    assert.equal(pair.right.id, "gee-ndvi");
    assert.equal(pair.splitRatio, 0.65);

    const plan = selectRenderPlanBottomUp(store.getSnapshot(), "manual");
    const rightEntry = plan.find((e) => e.layer.id === "gee-ndvi");
    assert.equal(rightEntry?.beforeAnchorId, UNIFIED_ANCHOR_SWIPE_CLIP);

    // Removing swiped layer atomically disables swipe
    store.removeLayer("manual", "gee-ndvi");
    assert.equal(store.getWorkspaceSnapshot("manual").swipe.active, false);
    assert.equal(store.getWorkspaceSnapshot("manual").swipe.rightLayerId, null);
  });

  it("handles reorder, group collapse/visibility, clearUnpinnedLayers, and viewport focus commands", () => {
    store.upsertLayer("manual", {
      id: "aoi",
      origin: "aoi_boundary",
      renderKind: "aoi_outline",
      title: "AOI",
      payload: { renderKind: "aoi_outline", geojson: null },
    });
    store.upsertLayer("manual", {
      id: "r1",
      origin: "local_file",
      renderKind: "cog_image",
      title: "Raster 1",
      pinned: true,
      bbox: [116, 31, 117, 32],
      payload: { renderKind: "cog_image", imageUrl: "/r1.png", bounds: [116, 31, 117, 32] },
    });
    store.upsertLayer("manual", {
      id: "r2",
      origin: "open_science",
      renderKind: "cog_image",
      title: "Raster 2",
      pinned: false,
      bbox: [117, 32, 118, 33],
      payload: { renderKind: "cog_image", imageUrl: "/r2.png", bounds: [117, 32, 118, 33] },
    });

    // Order is [aoi, r2, r1]
    assert.deepEqual(store.getWorkspaceSnapshot("manual").orderedLayerIds, ["aoi", "r2", "r1"]);

    // Move r1 up within rasters -> [aoi, r1, r2]
    assert.equal(store.moveLayerByDelta("manual", "r1", -1), true);
    assert.deepEqual(store.getWorkspaceSnapshot("manual").orderedLayerIds, ["aoi", "r1", "r2"]);

    // Cannot drag r1 above AOI
    assert.equal(store.reorderLayer("manual", "r1", 0), false);

    // Group collapse & visibility
    assert.equal(store.toggleGroupCollapsed("manual", "rasters"), true);
    assert.equal(store.getWorkspaceSnapshot("manual").groupCollapsed.rasters, true);
    assert.equal(store.setGroupVisibility("manual", "rasters", false), true);
    assert.equal(
      selectGroupedLayers(store.getSnapshot(), "manual").find((g) => g.groupId === "rasters")
        ?.visible,
      false,
    );

    // Zoom to layer
    assert.equal(store.requestZoomToLayer("manual", "r1"), true);
    assert.deepEqual(store.getWorkspaceSnapshot("manual").viewportCommand?.bbox, [116, 31, 117, 32]);
    assert.equal(store.clearViewportCommand("manual"), true);
    assert.equal(store.getWorkspaceSnapshot("manual").viewportCommand, null);

    // clearUnpinnedLayers preserves pinned r1 and non-removable AOI
    const cleared = store.clearUnpinnedLayers("manual");
    assert.deepEqual(cleared, ["r2"]);
    assert.deepEqual(store.getWorkspaceSnapshot("manual").orderedLayerIds, ["aoi", "r1"]);
    assert.equal(store.removeLayer("manual", "aoi"), false);
  });

  it("executes atomic migrateWorkspace, deep-clone copyWorkspaceTo, and all-origin truncateWorkspaceFromSeq", () => {
    store.upsertLayer("agent:draft", {
      id: "seq0-local",
      origin: "local_file",
      renderKind: "geojson_vector",
      title: "Roads",
      bbox: [116, 31, 117, 32],
      provenance: { agentTurnSeq: 0, filePath: "/roads.geojson" },
      payload: { renderKind: "geojson_vector", data: { type: "FeatureCollection", features: [{ id: 1 }] } },
    });
    store.upsertLayer("agent:draft", {
      id: "seq2-compute",
      origin: "geo_compute",
      renderKind: "geojson_vector",
      title: "Buffer",
      bbox: [116.1, 31.1, 117.1, 32.1],
      provenance: { agentTurnSeq: 2, jobId: "j-2" },
      payload: { renderKind: "geojson_vector", data: { type: "FeatureCollection", features: [] } },
    });
    store.upsertLayer("agent:draft", {
      id: "seq3-gee",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "NDVI",
      bbox: [116.2, 31.2, 117.2, 32.2],
      provenance: { agentTurnSeq: 3, datasetId: "COPERNICUS/S2_SR_HARMONIZED" },
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "/t/{z}/{x}/{y}.png" },
    });

    // Migrate agent:draft -> agent:sess-99
    assert.equal(store.migrateWorkspace("agent:draft", "agent:sess-99"), true);
    assert.equal(store.getWorkspaceSnapshot("agent:draft").orderedLayerIds.length, 0);
    assert.equal(store.getWorkspaceSnapshot("agent:sess-99").orderedLayerIds.length, 3);
    assert.equal(
      store.getWorkspaceSnapshot("agent:sess-99").layersById["seq0-local"]?.workspaceId,
      "agent:sess-99",
    );

    // Copy to manual with zero shared mutable references and cleared agentTurnSeq
    const copied = store.copyWorkspaceTo("agent:sess-99", "manual");
    assert.equal(copied, 3);
    assert.equal(
      store.getWorkspaceSnapshot("manual").layersById["seq0-local"]?.provenance.agentTurnSeq,
      undefined,
    );
    assert.equal(selectLayersByOrigin(store.getSnapshot(), "manual", "geo_compute").length, 1);

    // Truncate agent:sess-99 from seq >= 2 -> removes geo_compute & gee_cloud, leaves manual untouched
    const removed = store.truncateWorkspaceFromSeq("agent:sess-99", 2);
    assert.equal(removed.length, 2);
    assert.deepEqual(store.getWorkspaceSnapshot("agent:sess-99").orderedLayerIds, ["seq0-local"]);
    assert.equal(store.getWorkspaceSnapshot("manual").orderedLayerIds.length, 3);

    // Truncate seq >= 0 removes remaining layer
    assert.deepEqual(store.truncateWorkspaceFromSeq("agent:sess-99", 0), ["seq0-local"]);
    assert.equal(store.getWorkspaceSnapshot("agent:sess-99").orderedLayerIds.length, 0);
  });

  it("persists and rehydrates state across store instances via StorageAdapter", () => {
    const storage = createMemoryStorage();
    const storeA = createUnifiedMapLayerStore({ storage, debounceMs: 0 });
    storeA.upsertLayer("manual", {
      id: "aoi-main",
      origin: "aoi_boundary",
      renderKind: "aoi_outline",
      title: "Study Area",
      payload: { renderKind: "aoi_outline", bbox: [116, 31, 117, 32] },
    });
    storeA.upsertLayer("manual", {
      id: "open-sci-vec",
      origin: "open_science",
      renderKind: "geojson_vector",
      title: "HydroBASINS",
      payload: { renderKind: "geojson_vector", data: { type: "FeatureCollection", features: [] } },
      style: { opacity: 0.65 },
    });
    storeA.setGroupCollapsed("manual", "vectors_top", true);

    const storeB = createUnifiedMapLayerStore({ storage, autoHydrate: true });
    const wsB = storeB.getWorkspaceSnapshot("manual");
    assert.deepEqual(wsB.orderedLayerIds, ["aoi-main", "open-sci-vec"]);
    assert.equal(wsB.layersById["aoi-main"]?.zSlot, UNIFIED_ANCHOR_AOI_TOP);
    assert.equal(wsB.layersById["open-sci-vec"]?.zSlot, UNIFIED_ANCHOR_VECTOR_TOP);
    assert.equal(wsB.layersById["open-sci-vec"]?.style.opacity, 0.65);
    assert.equal(wsB.groupCollapsed.vectors_top, true);
  });

  it("P0-1: default createUnifiedMapLayerStore() without explicit storage runs v1->v2 migration via globalThis.localStorage", () => {
    const prevStorage = (globalThis as { localStorage?: StorageAdapter }).localStorage;
    const mockBrowserStorage = createMemoryStorage();
    mockBrowserStorage.setItem(
      "eostage.mapLayers.v1",
      JSON.stringify({
        workspaces: {
          manual: {
            orderedLayerIds: ["gee:local-gis:/data/browser.tif"],
            layersById: {
              "gee:local-gis:/data/browser.tif": {
                id: "gee:local-gis:/data/browser.tif",
                title: "browser.tif",
                localPath: "/data/browser.tif",
              },
            },
          },
        },
      }),
    );

    try {
      (globalThis as { localStorage?: StorageAdapter }).localStorage = mockBrowserStorage;
      const defaultStore = createUnifiedMapLayerStore();
      assert.equal(defaultStore.hydrateFromStorage(), true);
      const layer = defaultStore.getWorkspaceSnapshot("manual").layersById["local-gis:/data/browser.tif"];
      assert.ok(layer);
      assert.equal(layer.origin, "local_file");
      defaultStore.dispose();
    } finally {
      if (prevStorage === undefined) {
        delete (globalThis as { localStorage?: StorageAdapter }).localStorage;
      } else {
        (globalThis as { localStorage?: StorageAdapter }).localStorage = prevStorage;
      }
    }
  });

  it("P1-2: locks AOI (hollow fillOpacity=0) & basemap slots, and syncs renderKind + re-sorts strata on updateLayerMeta payload change", () => {
    // AOI forced hollow even if fillOpacity > 0 passed on upsert or updateLayerStyle
    const aoi = store.upsertLayer("manual", {
      id: "aoi-locked",
      origin: "aoi_boundary",
      renderKind: "aoi_outline",
      groupId: "rasters",
      zSlot: UNIFIED_ANCHOR_RASTER_TOP,
      title: "AOI",
      style: { fillOpacity: 0.6 },
      payload: { renderKind: "aoi_outline", geojson: null },
    });
    assert.equal(aoi.groupId, "aoi");
    assert.equal(aoi.zSlot, UNIFIED_ANCHOR_AOI_TOP);
    assert.equal(aoi.style.fillOpacity, 0);

    store.updateLayerStyle("manual", "aoi-locked", { fillOpacity: 0.8 });
    assert.equal(store.getWorkspaceSnapshot("manual").layersById["aoi-locked"]?.style.fillOpacity, 0);

    // Basemap locked to basemap stratum
    const base = store.upsertLayer("manual", {
      id: "base-locked",
      origin: "xyz_basemap",
      renderKind: "xyz_tile",
      groupId: "vectors_top",
      zSlot: UNIFIED_ANCHOR_VECTOR_TOP,
      title: "Basemap",
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "/base/{z}/{x}/{y}.png" },
    });
    assert.equal(base.groupId, "basemap");
    assert.equal(base.zSlot, "eostage-anchor-basemap");

    // Payload renderKind change updates layer.renderKind, zSlot, swipeEligible, and re-sorts strata
    store.upsertLayer("manual", {
      id: "r-other",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "Other Raster",
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "/tiles/{z}/{x}/{y}.png" },
    });
    store.upsertLayer("manual", {
      id: "morph-layer",
      origin: "local_file",
      renderKind: "cog_image",
      title: "Morph",
      payload: { renderKind: "cog_image", imageUrl: "/m.png", bounds: [0, 0, 1, 1] },
    });
    store.setSwipeState("manual", { active: true, leftLayerId: "morph-layer", rightLayerId: "r-other" });
    assert.equal(store.getWorkspaceSnapshot("manual").swipe.active, true);

    store.updateLayerMeta("manual", "morph-layer", {
      payload: { renderKind: "geojson_vector", data: { type: "FeatureCollection", features: [] } },
    });
    const ws = store.getWorkspaceSnapshot("manual");
    const morphed = ws.layersById["morph-layer"];
    assert.equal(morphed?.renderKind, "geojson_vector");
    assert.equal(morphed?.zSlot, UNIFIED_ANCHOR_VECTOR_TOP);
    assert.equal(morphed?.swipeEligible, false);
    // Vector now sits above raster in orderedLayerIds and swipe was sanitized off
    assert.ok(ws.orderedLayerIds.indexOf("morph-layer") < ws.orderedLayerIds.indexOf("r-other"));
    assert.equal(ws.swipe.active, false);
  });

  it("P1-4: hydrateFromStorage cancels pending debounce timer and dispose() cancels timers non-destructively", async () => {
    const storage = createMemoryStorage();
    const seededStore = createUnifiedMapLayerStore({ storage, debounceMs: 0 });
    seededStore.upsertLayer("manual", {
      id: "disk-layer",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "From Disk",
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "/disk/{z}/{x}/{y}.png" },
    });

    const activeStore = createUnifiedMapLayerStore({ storage, debounceMs: 35 });
    // Trigger a pending debounced save with different in-memory state
    activeStore.upsertLayer("manual", {
      id: "stale-memory-layer",
      origin: "local_file",
      renderKind: "cog_image",
      title: "Stale",
      payload: { renderKind: "cog_image", imageUrl: "/s.png", bounds: [0, 0, 1, 1] },
    });
    // Hydrate before debounce fires: must cancel pending save so disk state is NOT clobbered
    assert.equal(activeStore.hydrateFromStorage(), true);
    await new Promise((resolve) => setTimeout(resolve, 60));

    const verifyStore = createUnifiedMapLayerStore({ storage, autoHydrate: true });
    assert.ok(verifyStore.getWorkspaceSnapshot("manual").layersById["disk-layer"]);
    assert.equal(verifyStore.getWorkspaceSnapshot("manual").layersById["stale-memory-layer"], undefined);

    // Non-destructive dispose() cancels pending save while keeping in-memory state intact
    activeStore.upsertLayer("manual", {
      id: "unsaved-layer",
      origin: "local_file",
      renderKind: "cog_image",
      title: "Unsaved",
      payload: { renderKind: "cog_image", imageUrl: "/u.png", bounds: [0, 0, 1, 1] },
    });
    activeStore.dispose();
    await new Promise((resolve) => setTimeout(resolve, 60));
    assert.ok(activeStore.getWorkspaceSnapshot("manual").layersById["unsaved-layer"]);
    const checkDisk = createUnifiedMapLayerStore({ storage, autoHydrate: true });
    assert.equal(checkDisk.getWorkspaceSnapshot("manual").layersById["unsaved-layer"], undefined);
  });

  it("P2-2: emptyWorkspaceCache freezes snapshots and bounds cache size", () => {
    const emptySnap = store.getWorkspaceSnapshot("agent:ephemeral-0");
    assert.equal(Object.isFrozen(emptySnap), true);
    assert.equal(Object.isFrozen(emptySnap.orderedLayerIds), true);
    assert.equal(Object.isFrozen(emptySnap.layersById), true);
    assert.equal(Object.isFrozen(emptySnap.groupVisible), true);
    assert.equal(Object.isFrozen(emptySnap.swipe), true);

    // Populate >64 unique empty workspace keys and confirm FIFO eviction keeps cache bounded
    for (let i = 1; i <= 70; i += 1) {
      store.getWorkspaceSnapshot(`agent:ephemeral-${i}`);
    }
    const reFetched = store.getWorkspaceSnapshot("agent:ephemeral-0");
    assert.notStrictEqual(reFetched, emptySnap);
  });

  it("upsertLayer recomputes swipeEligible default when origin or renderKind changes while honoring explicit overrides", () => {
    store.upsertLayer("manual", {
      id: "r-peer",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "Peer Raster",
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "/peer/{z}/{x}/{y}.png" },
    });
    const initial = store.upsertLayer("manual", {
      id: "adaptive-layer",
      origin: "local_file",
      renderKind: "cog_image",
      title: "Raster Initially",
      payload: { renderKind: "cog_image", imageUrl: "/a.png", bounds: [0, 0, 1, 1] },
    });
    assert.equal(initial.swipeEligible, true);

    store.setSwipeState("manual", {
      active: true,
      leftLayerId: "adaptive-layer",
      rightLayerId: "r-peer",
    });
    assert.equal(store.getWorkspaceSnapshot("manual").swipe.active, true);

    // Upsert with vector payload and omitted swipeEligible -> recomputes default (false) and clears active swipe
    const asVector = store.upsertLayer("manual", {
      id: "adaptive-layer",
      origin: "local_file",
      renderKind: "geojson_vector",
      title: "Now Vector",
      payload: { renderKind: "geojson_vector", data: { type: "FeatureCollection", features: [] } },
    });
    assert.equal(asVector.swipeEligible, false);
    assert.equal(store.getWorkspaceSnapshot("manual").swipe.active, false);

    // Upsert back to raster with explicit swipeEligible: false -> honors explicit override
    const asRasterExplicitFalse = store.upsertLayer("manual", {
      id: "adaptive-layer",
      origin: "local_file",
      renderKind: "cog_image",
      title: "Back to Raster (explicit false)",
      swipeEligible: false,
      payload: { renderKind: "cog_image", imageUrl: "/b.png", bounds: [0, 0, 1, 1] },
    });
    assert.equal(asRasterExplicitFalse.swipeEligible, false);

    // Upsert with same origin + renderKind and omitted swipeEligible -> preserves existing false
    const sameKind = store.upsertLayer("manual", {
      id: "adaptive-layer",
      origin: "local_file",
      renderKind: "cog_image",
      title: "Same Kind",
      payload: { renderKind: "cog_image", imageUrl: "/c.png", bounds: [0, 0, 1, 1] },
    });
    assert.equal(sameKind.swipeEligible, false);

    // Upsert with changed origin (local_file -> gee_cloud) and omitted swipeEligible -> recomputes default (true)
    const changedOrigin = store.upsertLayer("manual", {
      id: "adaptive-layer",
      origin: "gee_cloud",
      renderKind: "cog_image",
      title: "Changed Origin",
      payload: { renderKind: "cog_image", imageUrl: "/d.png", bounds: [0, 0, 1, 1] },
    });
    assert.equal(changedOrigin.swipeEligible, true);
  });

  it("P1-B: copyWorkspaceTo excludes ephemeral, derived, transient, and system layers", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("agent:s1", {
      id: "user-gee",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "User GEE",
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "https://example.com/{z}/{x}/{y}.png" },
    });
    store.upsertLayer("agent:s1", {
      id: "derived-fp",
      origin: "search_footprint",
      renderKind: "geojson_vector",
      title: "Derived Footprints",
      metadata: { derivedByWorkbenchMap: true, ephemeral: true },
      payload: { renderKind: "geojson_vector", data: null },
    });
    store.upsertLayer("agent:s1", {
      id: "transient:insar-markers",
      origin: "insar_product",
      renderKind: "geojson_vector",
      title: "Markers",
      payload: { renderKind: "geojson_vector", data: null },
    });
    store.upsertLayer("agent:s1", {
      id: "system:basemap",
      origin: "xyz_basemap",
      renderKind: "xyz_tile",
      title: "Basemap",
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "" },
    });

    const copied = store.copyWorkspaceTo("agent:s1", "manual");
    assert.equal(copied, 1);
    const manual = store.getWorkspaceSnapshot("manual");
    assert.deepEqual(manual.orderedLayerIds, ["user-gee"]);
  });

  it("R2b P1-2: migrateWorkspace strips unflagged reserved ephemeral IDs during agent:draft promotion", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    const reserved = [
      "aoi:active",
      "workbench:scene-footprints",
      "geodata:active",
      "local:pmtiles",
      "xyz:tile-coverage-extent",
      "multisource-overlay:b1",
      "agent:a1",
      "transient:ghost",
      "system:terrain",
    ];
    for (const id of reserved) {
      store.upsertLayer("agent:draft", {
        id,
        origin: "local_file",
        renderKind: "cog_image",
        title: id,
        payload: { renderKind: "cog_image", bounds: [0, 0, 1, 1] },
      });
    }
    store.upsertLayer("agent:draft", {
      id: "durable-user-raster",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "Durable NDVI",
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "https://example.com/{z}/{x}/{y}.png" },
    });

    assert.equal(store.migrateWorkspace("agent:draft", "agent:sess-42"), true);
    assert.deepEqual(
      store.getWorkspaceSnapshot("agent:sess-42").orderedLayerIds,
      ["durable-user-raster"],
    );
    assert.deepEqual(store.getWorkspaceSnapshot("agent:draft").orderedLayerIds, []);
  });
});
