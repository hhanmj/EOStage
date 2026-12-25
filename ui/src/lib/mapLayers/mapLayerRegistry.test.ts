import { describe, it, beforeEach } from "node:test";
import assert from "node:assert/strict";
import {
  clearUnpinned,
  copyWorkspaceTo,
  getMapLayerRegistrySnapshot,
  migrateWorkspace,
  moveLayerDown,
  moveLayerUp,
  registerLayer,
  removeLayer,
  reorderLayer,
  resetMapLayerRegistryForTest,
  resetWorkspace,
  selectRegistryOrderedLayers,
  selectRegistryRenderableLayersBottomUp,
  selectWorkspaceBucket,
  setOpacity,
  setPinned,
  setSwipeState,
  setVisibility,
  truncateWorkspaceFromSeq,
  updateLayer,
} from "./mapLayerRegistry.ts";
import {
  getLayerSourceBadgeKind,
  isLocalOrNonGeeLayer,
  legacyCloudLayerToRegistryInput,
  registryRecordToLegacyCloudLayer,
  resolveSourceKindFromLegacy,
} from "./legacyAdapters.ts";
import {
  getWorkspaceCloudSnapshot,
  pushWorkspaceCloudLayer,
  resetMapLayerStoreForTest,
  truncateWorkspaceCloudLayersFromSeq,
} from "../mapLayerStore.ts";

describe("MapLayerRegistry (Slice 1 Single Source of Truth)", () => {
  beforeEach(() => {
    resetMapLayerRegistryForTest();
    resetMapLayerStoreForTest();
  });

  it("enforces strict workspace isolation across manual, agent:draft, agent:<session>, and insar:<project>", () => {
    registerLayer("manual", {
      id: "manual-raster-1",
      title: "Manual Local DEM",
      sourceKind: "local_file",
      renderKind: "raster_image",
      localSubkind: "local_raster",
      localPath: "/data/hefei_dem.tif",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: {
        renderKind: "raster_image",
        imageUrl: "/mock-images/hefei_dem.png",
        bounds: [116.8, 31.5, 117.6, 32.1],
      },
    });

    registerLayer("agent:draft", {
      id: "draft-gee-1",
      title: "Draft NDVI",
      sourceKind: "gee_cloud",
      renderKind: "raster_tiles",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "index_ndvi",
      unit: "",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: {
        renderKind: "raster_tiles",
        tileUrlTemplate: "/mock-tiles/draft/{z}/{x}/{y}.png",
      },
    });

    registerLayer("agent:session-A", {
      id: "session-a-vec",
      title: "Session A Vector",
      sourceKind: "geo_compute",
      renderKind: "vector_geojson",
      operation: "geo_vector",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: {
        renderKind: "vector_geojson",
        data: { type: "FeatureCollection", features: [] },
      },
    });

    registerLayer("insar:p1", {
      id: "insar-p1-deck",
      title: "LOS Velocity Points",
      sourceKind: "insar_deck",
      renderKind: "deck_layer",
      projectId: "p1",
      productKind: "velocity_points",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: {
        renderKind: "deck_layer",
        deckLayerId: "insar-los-scatter",
        deckLayerType: "ScatterplotLayer",
        deckProps: { pointRadiusMinPixels: 2 },
      },
    });

    const snap = getMapLayerRegistrySnapshot();
    assert.equal(selectRegistryOrderedLayers(snap, "manual").length, 1);
    assert.equal(selectRegistryOrderedLayers(snap, "manual")[0].id, "manual-raster-1");
    assert.equal(selectRegistryOrderedLayers(snap, "agent:draft").length, 1);
    assert.equal(selectRegistryOrderedLayers(snap, "agent:draft")[0].id, "draft-gee-1");
    assert.equal(selectRegistryOrderedLayers(snap, "agent:session-A").length, 1);
    assert.equal(selectRegistryOrderedLayers(snap, "agent:session-A")[0].id, "session-a-vec");
    assert.equal(selectRegistryOrderedLayers(snap, "agent:session-B").length, 0);
    assert.equal(selectRegistryOrderedLayers(snap, "insar:p1").length, 1);
    assert.equal(selectRegistryOrderedLayers(snap, "insar:p1")[0].id, "insar-p1-deck");
  });

  it("atomically migrates all sourceKinds from agent:draft to agent:<sessionId> and clears source", () => {
    registerLayer("agent:draft", {
      id: "local-1",
      title: "Local GeoJSON",
      sourceKind: "local_file",
      renderKind: "vector_geojson",
      localSubkind: "local_vector",
      localPath: "/data/roads.geojson",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: {
        renderKind: "vector_geojson",
        data: { type: "FeatureCollection", features: [] },
      },
    });

    registerLayer("agent:draft", {
      id: "gee-1",
      title: "GEE Water",
      sourceKind: "gee_cloud",
      renderKind: "raster_tiles",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "index_ndwi",
      unit: "",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: {
        renderKind: "raster_tiles",
        tileUrlTemplate: "/mock-tiles/water/{z}/{x}/{y}.png",
      },
    });

    setSwipeState("agent:draft", {
      enabled: true,
      leftLayerId: "local-1",
      rightLayerId: "gee-1",
      positionPct: 35,
    });

    const migrated = migrateWorkspace("agent:draft", "agent:sess-42");
    assert.equal(migrated, true);

    const snap = getMapLayerRegistrySnapshot();
    assert.equal(selectRegistryOrderedLayers(snap, "agent:draft").length, 0);
    const destBucket = selectWorkspaceBucket(snap, "agent:sess-42");
    assert.equal(destBucket.order.length, 2);
    assert.equal(destBucket.layersById["local-1"].workspaceId, "agent:sess-42");
    assert.equal(destBucket.layersById["gee-1"].workspaceId, "agent:sess-42");
    assert.equal(destBucket.swipe.enabled, true);
    assert.equal(destBucket.swipe.positionPct, 35);
  });

  it("truncateWorkspaceFromSeq rolls back ALL sourceKinds (not just gee_cloud) and clears dangling swipe", () => {
    registerLayer("agent:sess-trunc", {
      id: "seq1-local",
      title: "Local Raster @ seq 1",
      sourceKind: "local_file",
      renderKind: "raster_image",
      localSubkind: "local_raster",
      localPath: "/a.tif",
      bbox: [116.8, 31.5, 117.6, 32.1],
      provenance: { agentTurnSeq: 1 },
      renderSpec: {
        renderKind: "raster_image",
        imageUrl: "/mock-images/seq1.png",
        bounds: [116.8, 31.5, 117.6, 32.1],
      },
    });
    registerLayer("agent:sess-trunc", {
      id: "seq2-geo",
      title: "GeoCompute Buffer @ seq 2",
      sourceKind: "geo_compute",
      renderKind: "vector_geojson",
      operation: "buffer",
      bbox: [116.8, 31.5, 117.6, 32.1],
      provenance: { agentTurnSeq: 2 },
      renderSpec: {
        renderKind: "vector_geojson",
        data: { type: "FeatureCollection", features: [] },
      },
    });
    registerLayer("agent:sess-trunc", {
      id: "seq3-gee",
      title: "GEE NDVI @ seq 3",
      sourceKind: "gee_cloud",
      renderKind: "raster_tiles",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "index_ndvi",
      unit: "",
      bbox: [116.8, 31.5, 117.6, 32.1],
      provenance: { agentTurnSeq: 3 },
      renderSpec: {
        renderKind: "raster_tiles",
        tileUrlTemplate: "/mock-tiles/seq3/{z}/{x}/{y}.png",
      },
    });
    registerLayer("agent:sess-trunc", {
      id: "seq3-catalog",
      title: "Catalog Overlay @ seq 3",
      sourceKind: "catalog_overlay",
      renderKind: "raster_image",
      sceneId: "S2A_123",
      bbox: [116.8, 31.5, 117.6, 32.1],
      provenance: { agentTurnSeq: 3 },
      renderSpec: {
        renderKind: "raster_image",
        imageUrl: "/mock-images/ql.png",
        bounds: [116.8, 31.5, 117.6, 32.1],
      },
    });

    setSwipeState("agent:sess-trunc", {
      enabled: true,
      leftLayerId: "seq1-local",
      rightLayerId: "seq3-gee",
    });

    const removedIds = truncateWorkspaceFromSeq("agent:sess-trunc", 2);
    assert.equal(removedIds.length, 3);

    const snap = getMapLayerRegistrySnapshot();
    const remaining = selectRegistryOrderedLayers(snap, "agent:sess-trunc");
    assert.deepEqual(
      remaining.map((r) => r.id),
      ["seq1-local"],
    );
    const bucket = selectWorkspaceBucket(snap, "agent:sess-trunc");
    assert.equal(bucket.swipe.enabled, false);
    assert.equal(bucket.swipe.rightLayerId, null);
  });

  it("supports deterministic z-order reorder, moveUp/moveDown, visibility, opacity, pin, clearUnpinned, and resetWorkspace", () => {
    const mk = (id: string) =>
      registerLayer("manual", {
        id,
        title: id,
        sourceKind: "gee_cloud",
        renderKind: "raster_tiles",
        datasetId: "COPERNICUS/S2_SR_HARMONIZED",
        operation: "index_ndvi",
        unit: "",
        bbox: [116.8, 31.5, 117.6, 32.1],
        renderSpec: {
          renderKind: "raster_tiles",
          tileUrlTemplate: `/mock-tiles/${id}/{z}/{x}/{y}.png`,
        },
      });

    mk("A");
    mk("B");
    mk("C");
    // Top-down: newest first -> [C, B, A]
    assert.deepEqual(
      selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((r) => r.id),
      ["C", "B", "A"],
    );
    assert.deepEqual(
      selectRegistryRenderableLayersBottomUp(getMapLayerRegistrySnapshot(), "manual").map((r) => r.id),
      ["A", "B", "C"],
    );

    // Move A to C's position (top, index 0) -> [A, C, B]
    assert.equal(reorderLayer("manual", "A", "C"), true);
    assert.deepEqual(
      selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((r) => r.id),
      ["A", "C", "B"],
    );

    // Move A down one slot -> [C, A, B]
    assert.equal(moveLayerDown("manual", "A"), true);
    assert.deepEqual(
      selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((r) => r.id),
      ["C", "A", "B"],
    );

    // Move B up one slot -> [C, B, A]
    assert.equal(moveLayerUp("manual", "B"), true);
    assert.deepEqual(
      selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((r) => r.id),
      ["C", "B", "A"],
    );

    setVisibility("manual", "B", false);
    assert.equal(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["B"]?.visible, false);

    setOpacity("manual", "B", 1.5);
    assert.equal(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["B"]?.opacity, 1);
    setOpacity("manual", "B", -0.2);
    assert.equal(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["B"]?.opacity, 0);

    setPinned("manual", "C", true);
    const removed = clearUnpinned("manual");
    assert.equal(removed.length, 2);
    assert.deepEqual(
      selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((r) => r.id),
      ["C"],
    );

    updateLayer("manual", "C", { title: "C Updated" });
    assert.equal(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["C"]?.title, "C Updated");

    removeLayer("manual", "C");
    assert.equal(selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").length, 0);

    mk("D");
    resetWorkspace("manual");
    assert.equal(selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").length, 0);
  });

  it("copyWorkspaceTo deep-clones layers into manual without clearing source workspace", () => {
    registerLayer("agent:sess-copy", {
      id: "agent-ndvi",
      title: "Agent NDVI",
      sourceKind: "gee_cloud",
      renderKind: "raster_tiles",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "index_ndvi",
      unit: "",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: {
        renderKind: "raster_tiles",
        tileUrlTemplate: "/mock-tiles/ndvi/{z}/{x}/{y}.png",
      },
    });
    registerLayer("agent:sess-copy", {
      id: "before-1",
      title: "Before",
      sourceKind: "gee_cloud",
      renderKind: "raster_tiles",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "before",
      unit: "",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: { renderKind: "raster_tiles", tileUrlTemplate: "/mock-tiles/b/{z}/{x}/{y}.png" },
    });
    registerLayer("agent:sess-copy", {
      id: "after-1",
      title: "After",
      sourceKind: "gee_cloud",
      renderKind: "raster_tiles",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "after",
      unit: "",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: { renderKind: "raster_tiles", tileUrlTemplate: "/mock-tiles/a/{z}/{x}/{y}.png" },
    });
    setSwipeState("agent:sess-copy", {
      enabled: true,
      leftLayerId: "before-1",
      rightLayerId: "after-1",
      positionPct: 45,
    });

    const copiedCount = copyWorkspaceTo("agent:sess-copy", "manual");
    assert.equal(copiedCount, 3);

    const snap = getMapLayerRegistrySnapshot();
    assert.equal(selectRegistryOrderedLayers(snap, "agent:sess-copy").length, 3);
    assert.equal(selectRegistryOrderedLayers(snap, "manual").length, 3);
    assert.equal(selectWorkspaceBucket(snap, "manual").swipe.enabled, true);
  });

  it("legacy adapters classify local files as local_file and geo-vector as geo_compute (NEVER gee_cloud)", () => {
    const localRasterLegacy = {
      id: "local-gis:dem.tif",
      title: "dem.tif",
      datasetId: "local_raster",
      operation: "local_raster",
      sourceKind: "local_raster" as const,
      localPath: "/tmp/dem.tif",
      tileUrlTemplate: null,
      previewDataUrl: "/mock-images/dem.png",
      bbox: [116.8, 31.5, 117.6, 32.1] as [number, number, number, number],
      palette: [],
      visMin: 0,
      visMax: 1,
      unit: "",
      visible: true,
      opacity: 0.92,
      pinned: true,
    };

    const localVecLegacy = {
      id: "local-gis:roads.geojson",
      title: "roads.geojson",
      datasetId: "local_vector",
      operation: "local_vector",
      sourceKind: "local_vector" as const,
      localPath: "/tmp/roads.geojson",
      tileUrlTemplate: null,
      vectorGeoJson: { type: "FeatureCollection", features: [] },
      bbox: [116.8, 31.5, 117.6, 32.1] as [number, number, number, number],
      palette: [],
      visMin: 0,
      visMax: 1,
      unit: "",
      visible: true,
      opacity: 0.9,
      pinned: true,
    };

    const geoVecLegacy = {
      id: "geo-vector:buf-1",
      title: "Buffer 5km",
      datasetId: "geo_compute",
      operation: "geo_vector",
      sourceKind: "geo_compute" as const,
      tileUrlTemplate: null,
      vectorGeoJson: { type: "FeatureCollection", features: [] },
      bbox: [116.8, 31.5, 117.6, 32.1] as [number, number, number, number],
      palette: [],
      visMin: 0,
      visMax: 1,
      unit: "",
      visible: true,
      opacity: 0.85,
      pinned: false,
    };

    assert.equal(resolveSourceKindFromLegacy(localRasterLegacy), "local_file");
    assert.equal(resolveSourceKindFromLegacy(localVecLegacy), "local_file");
    assert.equal(resolveSourceKindFromLegacy(geoVecLegacy), "geo_compute");
    assert.equal(getLayerSourceBadgeKind(localRasterLegacy), "local_file");
    assert.equal(getLayerSourceBadgeKind(localVecLegacy), "local_file");
    assert.equal(getLayerSourceBadgeKind(geoVecLegacy), "geo_compute");
    assert.equal(isLocalOrNonGeeLayer(localRasterLegacy), true);
    assert.equal(isLocalOrNonGeeLayer(geoVecLegacy), true);

    const regLocal = registerLayer("manual", legacyCloudLayerToRegistryInput(localRasterLegacy));
    const regGeo = registerLayer("manual", legacyCloudLayerToRegistryInput(geoVecLegacy));
    assert.equal(regLocal.sourceKind, "local_file");
    assert.equal(regGeo.sourceKind, "geo_compute");

    // Round-trip back to legacy CloudMapLayerItem preserves legacy sourceKind
    assert.equal(registryRecordToLegacyCloudLayer(regLocal).sourceKind, "local_raster");
    assert.equal(registryRecordToLegacyCloudLayer(regGeo).sourceKind, "geo_compute");
  });

  it("mapLayerStore legacy facade stays in sync with MapLayerRegistry", () => {
    pushWorkspaceCloudLayer(
      {
        id: "local-gis:hefei.tif",
        title: "hefei.tif",
        datasetId: "local_raster",
        operation: "local_raster",
        sourceKind: "local_raster",
        localPath: "/data/hefei.tif",
        tileUrlTemplate: null,
        previewDataUrl: "/mock-images/hefei.png",
        bbox: [116.8, 31.5, 117.6, 32.1],
        palette: [],
        visMin: 0,
        visMax: 1,
        unit: "",
        createdAtEventSeq: 4,
      },
      true,
      "agent:s1",
    );

    const regRecord = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "agent:s1").layersById["local-gis:hefei.tif"];
    assert.ok(regRecord);
    assert.equal(regRecord.sourceKind, "local_file");

    const removed = truncateWorkspaceCloudLayersFromSeq("agent:s1", 4);
    assert.deepEqual(removed, ["local-gis:hefei.tif"]);
    assert.equal(getWorkspaceCloudSnapshot("agent:s1").layers.length, 0);
    assert.equal(selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "agent:s1").length, 0);
  });
});
