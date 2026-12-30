import { describe, it, beforeEach } from "node:test";
import assert from "node:assert/strict";
import {
  clearUnpinned,
  copyWorkspaceTo,
  getMapLayerRegistrySnapshot,
  isRegistryRasterLayer,
  migrateWorkspace,
  moveLayerDown,
  moveLayerUp,
  registerLayer,
  removeLayer,
  reorderLayer,
  resetMapLayerRegistryForTest,
  resetWorkspace,
  selectRegistryGroupedLayers,
  selectRegistryOrderedLayers,
  selectRegistryRenderableLayersBottomUp,
  selectWorkspaceBucket,
  setOpacity,
  setPinned,
  setProbeLayer,
  setSwipeState,
  setBlendMode,
  setVisibility,
  syncInsarOverlayToMapLayerRegistry,
  upsertInsarOverlayInMapLayerRegistry,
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
  normalizeRegistryWorkspaceId,
} from "./mapLayerRegistry.ts";
import {
  assignSwipeSlot,
  clearSwipe,
  getMapLayerStoreSnapshot,
  getWorkspaceCloudSnapshot,
  moveLayerByDelta,
  pushWorkspaceCloudLayer,
  removeWorkspaceCloudLayer,
  reorderLayer as reorderStoreLayer,
  resetMapLayerStoreForTest,
  setLayerOpacity,
  setLayerVisibility,
  setSwipePosition,
  setWorkspaceCloudSwipePair,
  syncDerivedMapLayers,
  truncateWorkspaceCloudLayersFromSeq,
  updateWorkspaceCloudLayer,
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
      insarProjectId: "p1",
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

  it("[P0-2] preserves arbitrary non-empty workspace namespaces verbatim without folding to manual", () => {
    assert.equal(normalizeRegistryWorkspaceId("workbench"), "workbench");
    assert.equal(normalizeRegistryWorkspaceId("agent-chat"), "agent-chat");
    assert.equal(normalizeRegistryWorkspaceId("gee-workbench"), "gee-workbench");
    assert.equal(normalizeRegistryWorkspaceId("insar-workbench"), "insar-workbench");
    assert.equal(normalizeRegistryWorkspaceId("session:abc"), "session:abc");
    assert.equal(normalizeRegistryWorkspaceId("agent:s1"), "agent:s1");
    assert.equal(normalizeRegistryWorkspaceId("insar:p1"), "insar:p1");
    // Empty strings and bare empty-suffix structured prefixes fall back to manual
    assert.equal(normalizeRegistryWorkspaceId(""), "manual");
    assert.equal(normalizeRegistryWorkspaceId("   "), "manual");
    assert.equal(normalizeRegistryWorkspaceId("agent:"), "manual");
    assert.equal(normalizeRegistryWorkspaceId("insar:"), "manual");
    assert.equal(normalizeRegistryWorkspaceId("session:"), "manual");

    // Resetting gee-workbench must NEVER clear or pollute manual
    registerLayer("manual", {
      id: "manual-stay",
      title: "Manual Stay",
      sourceKind: "local_file",
      renderKind: "raster_image",
      localSubkind: "local_raster",
      localPath: "/data/stay.tif",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: { renderKind: "raster_image", imageUrl: "/mock/stay.png", bounds: [116.8, 31.5, 117.6, 32.1] },
    });
    registerLayer("gee-workbench", {
      id: "gee-wb-only",
      title: "GEE WB Only",
      sourceKind: "gee_cloud",
      renderKind: "raster_tiles",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "index_ndvi",
      unit: "",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: { renderKind: "raster_tiles", tileUrlTemplate: "/mock-tiles/{z}/{x}/{y}.png" },
    });
    resetWorkspace("gee-workbench");
    const snap = getMapLayerRegistrySnapshot();
    assert.equal(selectRegistryOrderedLayers(snap, "gee-workbench").length, 0);
    assert.deepEqual(
      selectRegistryOrderedLayers(snap, "manual").map((r) => r.id),
      ["manual-stay"],
    );
  });

  it("[P1-3] classifies geo_vector / geo-compute layers with a localPath as geo_compute, not local_file", () => {
    const computeWithLocalPath = {
      id: "geo-vector:buffer-5km",
      title: "Buffer 5km",
      datasetId: "geo_vector",
      operation: "geo_vector",
      localPath: "/tmp/eostage/buffer_5km.geojson",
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
    assert.equal(resolveSourceKindFromLegacy(computeWithLocalPath), "geo_compute");
    assert.equal(getLayerSourceBadgeKind(computeWithLocalPath), "geo_compute");
  });

  it("[P1-4] syncs restyle tileUrlTemplate/legend, artifactId round-trip, beforeSeq===0, and panel mutations", () => {
    pushWorkspaceCloudLayer(
      {
        id: "restyle-1",
        title: "NDVI",
        datasetId: "COPERNICUS/S2_SR_HARMONIZED",
        operation: "index_ndvi",
        sourceKind: "gee",
        tileUrlTemplate: "/mock-tiles/old/{z}/{x}/{y}.png",
        bbox: [116.8, 31.5, 117.6, 32.1],
        palette: ["#d73027", "#1a9850"],
        visMin: -0.2,
        visMax: 0.8,
        unit: "NDVI",
        artifactId: "art-ndvi-42",
        createdAtEventSeq: 0,
      },
      false,
      "manual",
    );
    pushWorkspaceCloudLayer(
      {
        id: "restyle-2",
        title: "NDWI",
        datasetId: "COPERNICUS/S2_SR_HARMONIZED",
        operation: "index_ndwi",
        sourceKind: "gee",
        tileUrlTemplate: "/mock-tiles/ndwi/{z}/{x}/{y}.png",
        bbox: [116.8, 31.5, 117.6, 32.1],
        palette: ["#eff3ff", "#08519c"],
        visMin: -0.5,
        visMax: 0.5,
        unit: "NDWI",
        createdAtEventSeq: 1,
      },
      false,
      "manual",
    );

    // 1. artifactId round-trip
    const beforeRestyle = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["restyle-1"];
    assert.equal(beforeRestyle?.provenance.artifactId, "art-ndvi-42");
    assert.equal(registryRecordToLegacyCloudLayer(beforeRestyle).artifactId, "art-ndvi-42");

    // 2. updateWorkspaceCloudLayer preserves tileUrlTemplate + legend.continuous
    updateWorkspaceCloudLayer(
      "restyle-1",
      {
        tileUrlTemplate: "/mock-tiles/viridis/{z}/{x}/{y}.png",
        visMin: 0,
        visMax: 1,
        palette: ["#440154", "#fde725"],
      },
      "manual",
    );
    const afterRestyle = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["restyle-1"];
    assert.equal(afterRestyle?.renderSpec.renderKind, "raster_tiles");
    if (afterRestyle?.renderSpec.renderKind === "raster_tiles") {
      assert.equal(afterRestyle.renderSpec.tileUrlTemplate, "/mock-tiles/viridis/{z}/{x}/{y}.png");
    }
    assert.deepEqual(afterRestyle?.legend.continuous?.palette, ["#440154", "#fde725"]);
    assert.equal(afterRestyle?.legend.continuous?.min, 0);
    assert.equal(afterRestyle?.legend.continuous?.max, 1);

    // 3. GisLayerManagerPanel mutations (visibility, opacity, reorder, moveLayerByDelta, swipe) sync to MapLayerRegistry
    syncDerivedMapLayers("manual", [
      {
        id: "gee:restyle-2",
        kind: "gee_raster",
        group: "overlay",
        origin: "gee",
        title: "NDWI",
        persistence: "ephemeral",
        visible: true,
        opacity: 0.88,
        pinned: false,
        removable: true,
        reorderable: true,
        swipeEligible: true,
        status: "ready",
        capabilities: { flat: true, globe: true },
        legend: {},
        source: { geeLayerId: "restyle-2" },
      },
      {
        id: "gee:restyle-1",
        kind: "gee_raster",
        group: "overlay",
        origin: "gee",
        title: "NDVI",
        persistence: "ephemeral",
        visible: true,
        opacity: 0.88,
        pinned: false,
        removable: true,
        reorderable: true,
        swipeEligible: true,
        status: "ready",
        capabilities: { flat: true, globe: true },
        legend: {},
        source: { geeLayerId: "restyle-1" },
      },
    ]);
    setLayerVisibility("manual", "gee:restyle-1", false);
    assert.equal(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["restyle-1"]?.visible, false);
    setLayerOpacity("manual", "gee:restyle-1", 0.42);
    assert.equal(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["restyle-1"]?.opacity, 0.42);
    reorderStoreLayer("manual", "gee:restyle-1", "gee:restyle-2");
    assert.deepEqual(
      selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((r) => r.id),
      ["restyle-1", "restyle-2"],
    );
    moveLayerByDelta("manual", "gee:restyle-1", 1);
    assert.deepEqual(
      selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((r) => r.id),
      ["restyle-2", "restyle-1"],
    );
    assignSwipeSlot("manual", "left", "gee:restyle-1");
    assignSwipeSlot("manual", "right", "gee:restyle-2");
    setSwipePosition("manual", 33);
    const swipedBucket = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
    assert.equal(swipedBucket.swipe.enabled, true);
    assert.equal(swipedBucket.swipe.leftLayerId, "restyle-1");
    assert.equal(swipedBucket.swipe.rightLayerId, "restyle-2");
    assert.equal(swipedBucket.swipe.positionPct, 33);
    clearSwipe("manual");
    assert.equal(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").swipe.enabled, false);

    // 4. Unified beforeSeq === 0 truncation semantics across both stores
    const removedAll = truncateWorkspaceCloudLayersFromSeq("manual", 0);
    assert.equal(removedAll.length, 2);
    assert.equal(getWorkspaceCloudSnapshot("manual").layers.length, 0);
    assert.equal(selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").length, 0);
  });

  it("selectRegistryGroupedLayers returns the 4 canonical groups in display order and omits empty groups", () => {
    const mk = (id: string, sourceKind: "insar_deck" | "local_file" | "gee_cloud" | "geo_compute" | "catalog_overlay") =>
      registerLayer("manual", {
        id,
        title: id,
        sourceKind,
        renderKind: sourceKind === "insar_deck" ? "deck_layer" : "raster_image",
        insarProjectId: sourceKind === "insar_deck" ? "p1" : undefined,
        localSubkind: sourceKind === "local_file" ? "local_raster" : undefined,
        localPath: sourceKind === "local_file" ? "/data/x.tif" : undefined,
        datasetId: sourceKind === "gee_cloud" ? "COPERNICUS/S2_SR_HARMONIZED" : undefined,
        operation: sourceKind === "geo_compute" ? "buffer" : undefined,
        bbox: [116.8, 31.5, 117.6, 32.1],
        renderSpec: {
          renderKind: sourceKind === "insar_deck" ? ("deck_layer" as const) : ("raster_image" as const),
          deckLayerId: sourceKind === "insar_deck" ? "d1" : undefined,
          imageUrl: sourceKind === "insar_deck" ? undefined : "/img.png",
          bounds: [116.8, 31.5, 117.6, 32.1],
        } as never,
      } as never);
    mk("insar-1", "insar_deck");
    mk("local-1", "local_file");
    mk("gee-1", "gee_cloud");
    mk("compute-1", "geo_compute");
    mk("catalog-1", "catalog_overlay");

    const groups = selectRegistryGroupedLayers(getMapLayerRegistrySnapshot(), "manual");
    assert.deepEqual(
      groups.map((group) => group.key),
      ["insar_deck", "local_file", "gee_cloud", "geo_catalog"],
    );
    assert.deepEqual(groups[0].layers.map((layer) => layer.id), ["insar-1"]);
    assert.deepEqual(groups[1].layers.map((layer) => layer.id), ["local-1"]);
    assert.deepEqual(groups[2].layers.map((layer) => layer.id), ["gee-1"]);
    // geo_compute + catalog_overlay fold into one merged group, registry order kept
    assert.deepEqual(groups[3].layers.map((layer) => layer.id), ["catalog-1", "compute-1"]);
    assert.deepEqual(groups[3].sourceKinds, ["geo_compute", "catalog_overlay"]);

    // Empty groups are omitted cleanly
    const empty = selectRegistryGroupedLayers(getMapLayerRegistrySnapshot(), "agent:none");
    assert.deepEqual(empty, []);
  });

  it("setBlendMode toggles raster blend mode atomically and rejects unknown values", () => {
    registerLayer("manual", {
      id: "vel-ramp",
      title: "LOS Velocity",
      sourceKind: "insar_deck",
      renderKind: "deck_layer",
      insarProjectId: "p1",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: {
        renderKind: "deck_layer",
        deckLayerId: "d1",
        deckLayerType: "ScatterplotLayer",
        deckProps: {},
      },
    });
    const bucket = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
    assert.equal(bucket.layersById["vel-ramp"]?.style.blendMode, undefined);

    assert.equal(setBlendMode("manual", "vel-ramp", "multiply"), true);
    assert.equal(
      selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["vel-ramp"]?.style.blendMode,
      "multiply",
    );

    assert.equal(setBlendMode("manual", "vel-ramp", "normal"), true);
    assert.equal(
      selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["vel-ramp"]?.style.blendMode,
      "normal",
    );

    // Unknown blend values are rejected without touching state
    assert.equal(setBlendMode("manual", "vel-ramp", "screen" as never), false);
    assert.equal(
      selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["vel-ramp"]?.style.blendMode,
      "normal",
    );
    // Missing layer is rejected
    assert.equal(setBlendMode("manual", "missing", "multiply"), false);
  });

  it("registerLayer strips the legacy gee: shell for every source kind and migrates persisted prefixed ids", () => {
    // Non-GEE layers must NEVER be keyed behind a `gee:` prefix
    registerLayer("manual", {
      id: "gee:local-dem",
      title: "local dem",
      sourceKind: "local_file",
      renderKind: "raster_image",
      localSubkind: "local_raster",
      localPath: "/data/dem.tif",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: { renderKind: "raster_image", imageUrl: "/dem.png", bounds: [116.8, 31.5, 117.6, 32.1] },
    });
    registerLayer("manual", {
      id: "gee:insar-deck-1",
      title: "deck",
      sourceKind: "insar_deck",
      renderKind: "deck_layer",
      insarProjectId: "p1",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: {
        renderKind: "deck_layer",
        deckLayerId: "d1",
        deckLayerType: "ScatterplotLayer",
        deckProps: {},
      },
    });
    registerLayer("manual", {
      id: "gee:compute-1",
      title: "compute",
      sourceKind: "geo_compute",
      renderKind: "vector_geojson",
      operation: "buffer",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: { renderKind: "vector_geojson", data: { type: "FeatureCollection", features: [] } },
    });
    const snap = getMapLayerRegistrySnapshot();
    const ordered = selectRegistryOrderedLayers(snap, "manual");
    assert.ok(!ordered.some((record) => record.id.startsWith("gee:")), "no registry id may carry the gee: shell");
    assert.equal(ordered.find((record) => record.sourceKind === "local_file")?.id, "local-dem");
    assert.equal(ordered.find((record) => record.sourceKind === "insar_deck")?.id, "insar-deck-1");
    assert.equal(ordered.find((record) => record.sourceKind === "geo_compute")?.id, "compute-1");

    // Backward read compatibility: a persisted record registered under the
    // prefixed spelling keeps its data when re-registered bare (no duplicate)
    registerLayer("manual", {
      id: "persisted-shell",
      title: "first",
      sourceKind: "gee_cloud",
      renderKind: "raster_tiles",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "ndvi",
      unit: "",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: { renderKind: "raster_tiles", tileUrlTemplate: "/tiles/a/{z}/{x}/{y}.png" },
    });
    const before = selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual");
    assert.equal(before.some((record) => record.id === "persisted-shell"), true);
    // Re-register the SAME layer through the legacy prefixed shell
    registerLayer("manual", {
      id: "gee:persisted-shell",
      title: "second",
      sourceKind: "gee_cloud",
      renderKind: "raster_tiles",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "ndvi",
      unit: "",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: { renderKind: "raster_tiles", tileUrlTemplate: "/tiles/b/{z}/{x}/{y}.png" },
    });
    const after = selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual");
    const records = after.filter((record) => record.id === "persisted-shell" || record.id === "gee:persisted-shell");
    assert.equal(records.length, 1, "prefixed shell must migrate to the bare id without duplicating");
    assert.equal(records[0]?.title, "second");
    assert.equal(after.length, before.length);
  });
});

describe("gee: shell normalization (Slice I2-A R1 P1-1)", () => {
  beforeEach(() => {
    resetMapLayerRegistryForTest();
    resetMapLayerStoreForTest();
  });

  it("updateWorkspaceCloudLayer / removeWorkspaceCloudLayer normalize legacy gee: ids", () => {
    pushWorkspaceCloudLayer(
      {
        id: "gee:ndvi-1",
        title: "NDVI",
        datasetId: "COPERNICUS/S2_SR_HARMONIZED",
        operation: "ndvi",
        bbox: [116.8, 31.5, 117.6, 32.1],
        tileUrlTemplate: "/tiles/ndvi/{z}/{x}/{y}.png",
        visMin: -0.2,
        visMax: 0.8,
        palette: ["#d73027", "#1a9850"],
        unit: "NDVI",
      },
      false,
      "manual",
    );
    // Registry is keyed by the bare id even when pushed through the shell spelling
    assert.equal(
      selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual")[0]?.id,
      "ndvi-1",
    );

    updateWorkspaceCloudLayer("gee:ndvi-1", { opacity: 0.35 }, "manual");
    assert.equal(
      selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual")[0]?.opacity,
      0.35,
    );

    removeWorkspaceCloudLayer("gee:ndvi-1", "manual");
    assert.equal(getWorkspaceCloudSnapshot("manual").layers.length, 0);
    assert.equal(selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").length, 0);
  });

  it("setWorkspaceCloudSwipePair never double-prefixes legacy gee: ids", () => {
    setWorkspaceCloudSwipePair(
      {
        id: "gee:pre",
        title: "Before",
        datasetId: "COPERNICUS/S2_SR_HARMONIZED",
        operation: "before",
        bbox: [110, 30, 111, 31],
        visible: true,
        opacity: 0.9,
        pinned: true,
        tileUrlTemplate: "/tiles/pre/{z}/{x}/{y}.png",
        visMin: -1,
        visMax: 1,
        palette: ["#d73027", "#1a9850"],
        unit: "NDVI",
      },
      {
        id: "gee:post",
        title: "After",
        datasetId: "COPERNICUS/S2_SR_HARMONIZED",
        operation: "after",
        bbox: [110, 30, 111, 31],
        visible: true,
        opacity: 0.9,
        pinned: true,
        tileUrlTemplate: "/tiles/post/{z}/{x}/{y}.png",
        visMin: -1,
        visMax: 1,
        palette: ["#d73027", "#1a9850"],
        unit: "NDVI",
      },
      [110, 30, 111, 31],
      "manual",
      false,
    );
    const ws = getMapLayerStoreSnapshot().workspaces.manual;
    // Single prefix only — never "gee:gee:pre"
    assert.equal(ws.swipe.leftLayerId, "gee:pre");
    assert.equal(ws.swipe.rightLayerId, "gee:post");
    const cloudSwipe = getWorkspaceCloudSnapshot("manual").swipe;
    assert.equal(cloudSwipe.enabled, true);
    assert.equal(cloudSwipe.leftLayerId, "pre");
    assert.equal(cloudSwipe.rightLayerId, "post");
  });

  it("registerLayer migrates persisted gee: shell keys without wiping active swipe refs", () => {
    const mk = (id: string) => ({
      id,
      title: id,
      sourceKind: "gee_cloud" as const,
      renderKind: "raster_tiles" as const,
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "ndvi",
      unit: "",
      bbox: [116.8, 31.5, 117.6, 32.1],
      renderSpec: {
        renderKind: "raster_tiles" as const,
        tileUrlTemplate: `/tiles/${id}/{z}/{x}/{y}.png`,
      },
    });
    registerLayer("manual", mk("gee:a"));
    registerLayer("manual", mk("gee:b"));
    setSwipeState("manual", {
      enabled: true,
      leftLayerId: "gee:a",
      rightLayerId: "gee:b",
    });
    // Re-register layer "a" through its bare twin (persisted-shell caller)
    registerLayer("manual", { ...mk("a"), title: "a-migrated" });
    const bucket = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
    assert.equal(bucket.swipe.enabled, true);
    assert.equal(bucket.swipe.leftLayerId, "a");
    assert.equal(bucket.swipe.rightLayerId, "b");
    assert.equal(bucket.layersById["gee:a"], undefined);
    assert.equal(bucket.layersById["a"]?.title, "a-migrated");
  });

  it("re-registering an existing bare-ID layer with placeOnTop: false preserves layer, order, and swipe/probe refs", () => {
    const mk = (id: string, title = id) => ({
      id,
      title,
      sourceKind: "gee_cloud" as const,
      renderKind: "raster_tiles" as const,
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "ndvi",
      unit: "",
      bbox: [116.8, 31.5, 117.6, 32.1] as [number, number, number, number],
      renderSpec: {
        renderKind: "raster_tiles" as const,
        tileUrlTemplate: `/tiles/${id}/{z}/{x}/{y}.png`,
      },
    });
    registerLayer("manual", mk("a"));
    registerLayer("manual", mk("b"));
    registerLayer("manual", mk("c"));
    // Top-down order is ["c", "b", "a"]
    setSwipeState("manual", {
      enabled: true,
      leftLayerId: "b",
      rightLayerId: "c",
      positionPct: 48,
    });
    setProbeLayer("manual", "b");

    // Re-register bare-ID layer "b" with placeOnTop: false
    registerLayer("manual", mk("b", "b-updated"), { placeOnTop: false });

    const snap = getMapLayerRegistrySnapshot();
    const bucket = selectWorkspaceBucket(snap, "manual");
    assert.deepEqual(
      selectRegistryOrderedLayers(snap, "manual").map((r) => r.id),
      ["c", "b", "a"],
      "existing bare-ID layer must keep its exact order position",
    );
    assert.equal(bucket.layersById["b"]?.title, "b-updated");
    assert.equal(bucket.swipe.enabled, true);
    assert.equal(bucket.swipe.leftLayerId, "b");
    assert.equal(bucket.swipe.rightLayerId, "c");
    assert.equal(bucket.swipe.positionPct, 48);
    assert.equal(bucket.probeLayerId, "b");
  });

  it("Carbon R1 P1-4: syncInsarOverlayToMapLayerRegistry updates top-level InsarDeckLayerRecord fields, metadata, legend, and style in lockstep", () => {
    resetMapLayerRegistryForTest();
    registerLayer("manual", {
      id: "insar-vel:hefei:abc12345",
      sourceKind: "insar_deck",
      insarProjectId: "proj-hefei",
      title: "Hefei LOS Velocity",
      renderKind: "raster_image",
      renderSpec: {
        renderKind: "raster_image",
        imageUrl: "data:image/png;base64,AA==",
        bounds: [117, 31, 118, 32],
      },
      bbox: [117, 31, 118, 32],
      colormapId: "roma",
      stretchMode: "auto",
      stretchVmin: -20,
      stretchVmax: 20,
      colormapSymmetricMaxMmYr: 20,
      legend: {
        continuous: {
          min: -20,
          max: 20,
          unit: "mm/yr",
          palette: ["#7e1700", "#c1eac3", "#033198"],
        },
      },
      style: {
        opacity: 0.85,
        visible: true,
        visMin: -20,
        visMax: 20,
      },
    });

    const synced = syncInsarOverlayToMapLayerRegistry("manual", {
      id: "insar-vel:hefei:abc12345",
      colormap: "berlin_r",
      stretchMode: "asymmetric",
      vminMmYr: -80,
      vmaxMmYr: 15,
      p98AbsMmYr: 80,
    });
    assert.equal(synced, true);

    const rec = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById[
      "insar-vel:hefei:abc12345"
    ];
    assert.ok(rec && rec.sourceKind === "insar_deck");
    assert.equal(rec.colormapId, "berlin_r");
    assert.equal(rec.stretchMode, "asymmetric");
    assert.equal(rec.stretchVmin, -80);
    assert.equal(rec.stretchVmax, 15);
    assert.equal(rec.colormapSymmetricMaxMmYr, 80);
    assert.equal(rec.metadata?.colormapId, "berlin_r");
    assert.equal(rec.metadata?.stretchMode, "asymmetric");
    assert.equal(rec.metadata?.stretchVmin, -80);
    assert.equal(rec.metadata?.stretchVmax, 15);
    assert.equal(rec.legend.continuous?.min, -80);
    assert.equal(rec.legend.continuous?.max, 15);
    assert.equal(rec.style.visMin, -80);
    assert.equal(rec.style.visMax, 15);

    // Non-existent layer ID returns false safely without creating a ghost record.
    assert.equal(
      syncInsarOverlayToMapLayerRegistry("manual", {
        id: "insar-vel:removed",
        colormap: "vik_r",
        stretchMode: "symmetric",
        vabsOverrideMmYr: 50,
      }),
      false,
    );
    assert.equal(
      selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["insar-vel:removed"],
      undefined,
    );
  });

  it("forwards colormapId, stretchVmin, and stretchVmax on local_file raster layers for colorbar legend rendering", () => {
    registerLayer("manual", {
      id: "local-gis:/data/los_velocity.tif",
      sourceKind: "local_file",
      localSubkind: "local_raster",
      localPath: "/data/los_velocity.tif",
      title: "los_velocity.tif",
      renderKind: "raster_image",
      renderSpec: {
        renderKind: "raster_image",
        imageUrl: "data:image/png;base64,AA==",
        bounds: [116.8, 31.5, 117.6, 32.2],
      },
      bbox: [116.8, 31.5, 117.6, 32.2],
      colormapId: "roma",
      stretchVmin: -42.5,
      stretchVmax: 42.5,
      legend: {
        continuous: {
          min: -42.5,
          max: 42.5,
          palette: ["#7e1700", "#c1eac3", "#033198"],
        },
      },
    });

    const initial = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById[
      "local-gis:/data/los_velocity.tif"
    ];
    assert.ok(initial && initial.sourceKind === "local_file");
    assert.equal(initial.colormapId, "roma");
    assert.equal(initial.stretchVmin, -42.5);
    assert.equal(initial.stretchVmax, 42.5);
    assert.equal(initial.legend.continuous?.min, -42.5);
    assert.equal(initial.legend.continuous?.max, 42.5);

    const updated = updateLayer("manual", "local-gis:/data/los_velocity.tif", {
      colormapId: "batlowW",
      stretchVmin: 100,
      stretchVmax: 2400,
    });
    assert.equal(updated, true);

    const after = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById[
      "local-gis:/data/los_velocity.tif"
    ];
    assert.ok(after && after.sourceKind === "local_file");
    assert.equal(after.colormapId, "batlowW");
    assert.equal(after.stretchVmin, 100);
    assert.equal(after.stretchVmax, 2400);
  });

  it("upsertInsarOverlayInMapLayerRegistry creates, updates in place, and removes cleanly", () => {
    resetMapLayerRegistryForTest();
    const created = upsertInsarOverlayInMapLayerRegistry("manual", {
      id: "insar-vel:mexico:11112222",
      title: "Mexico City Velocity",
      subtitle: "MintPy · mm/yr",
      insarProjectId: "mexico",
      productKind: "los_velocity",
      workspaceDir: "/tmp/ws-mexico",
      boundsWgs84: [-99.4, 19.2, -98.8, 19.7],
      unit: "mm/yr",
      visible: true,
      opacity: 0.85,
      sourceKind: "hyp3",
      referenceLat: 19.4,
      referenceLon: -99.1,
      colormap: "roma",
      stretchMode: "auto",
      p98AbsMmYr: 45,
      managedByInsarMapBinding: true,
    });
    assert.equal(created.sourceKind, "insar_deck");
    assert.equal(created.renderKind, "deck_layer");
    assert.equal(created.swipeEligible, false);
    if (created.sourceKind === "insar_deck") {
      assert.equal(created.colormapId, "roma");
      assert.equal(created.stretchVmin, -45);
      assert.equal(created.stretchVmax, 45);
      assert.deepEqual(created.referenceLatLon, [19.4, -99.1]);
      assert.equal(created.mintpyWorkspaceDir, "/tmp/ws-mexico");
    }
    assert.equal(created.metadata?.managedByInsarMapBinding, true);

    const groups = selectRegistryGroupedLayers(getMapLayerRegistrySnapshot(), "manual");
    assert.equal(groups.length, 1);
    assert.equal(groups[0].key, "insar_deck");
    assert.equal(groups[0].layers[0].id, "insar-vel:mexico:11112222");

    // Upserting the same ID updates in place without duplicating entries.
    const updated = upsertInsarOverlayInMapLayerRegistry("manual", {
      id: "insar-vel:mexico:11112222",
      title: "Mexico City Velocity (Updated)",
      colormap: "vik_r",
      stretchMode: "asymmetric",
      vminMmYr: -120,
      vmaxMmYr: 20,
      p98AbsMmYr: 120,
      opacity: 0.65,
      visible: false,
    });
    assert.equal(updated.id, "insar-vel:mexico:11112222");
    assert.equal(updated.title, "Mexico City Velocity (Updated)");
    assert.equal(updated.visible, false);
    assert.equal(updated.opacity, 0.65);
    if (updated.sourceKind === "insar_deck") {
      assert.equal(updated.colormapId, "vik_r");
      assert.equal(updated.stretchMode, "asymmetric");
      assert.equal(updated.stretchVmin, -120);
      assert.equal(updated.stretchVmax, 20);
    }
    assert.equal(
      selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").length,
      1,
    );

    // Symmetrical removal clears the registry record cleanly.
    assert.equal(removeLayer("manual", "insar-vel:mexico:11112222"), true);
    assert.equal(
      selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById[
        "insar-vel:mexico:11112222"
      ],
      undefined,
    );
  });

  it("P1-1 & P2-2: cross-stack replacement leaves zero ghosts, referenceLatLon syncs, and deck_layer is excluded from Multiply Blend", () => {
    resetMapLayerRegistryForTest();
    const stackA = upsertInsarOverlayInMapLayerRegistry("manual", {
      id: "insar-vel:stackA:1111aaaa",
      title: "Stack A",
      insarProjectId: "stackA",
      boundsWgs84: [116.5, 31.2, 117.2, 31.8],
      colormap: "roma",
      p98AbsMmYr: 30,
      referenceLat: 31.4,
      referenceLon: 116.8,
      managedByInsarMapBinding: true,
    });
    assert.equal(isRegistryRasterLayer(stackA), false);

    // Re-anchoring reference point updates referenceLatLon inside MapLayerRegistry.
    const refSynced = syncInsarOverlayToMapLayerRegistry("manual", {
      id: "insar-vel:stackA:1111aaaa",
      referenceLat: 31.55,
      referenceLon: 116.95,
    });
    assert.equal(refSynced, true);
    const afterRef = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById[
      "insar-vel:stackA:1111aaaa"
    ];
    assert.ok(afterRef && afterRef.sourceKind === "insar_deck");
    assert.deepEqual(afterRef.referenceLatLon, [31.55, 116.95]);

    // Pushing Stack B removes previous active Stack A ID so zero ghosts remain.
    removeLayer("manual", stackA.id);
    const stackB = upsertInsarOverlayInMapLayerRegistry("manual", {
      id: "insar-vel:stackB:2222bbbb",
      title: "Stack B",
      insarProjectId: "stackB",
      boundsWgs84: [117.5, 32.0, 118.1, 32.6],
      colormap: "vik_r",
      p98AbsMmYr: 50,
      managedByInsarMapBinding: true,
    });
    const remaining = selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual");
    assert.deepEqual(
      remaining.map((r) => r.id),
      [stackB.id],
    );

    // Standard raster_image layers remain eligible for Multiply Blend.
    const raster = registerLayer("manual", {
      id: "local-dem",
      title: "DEM",
      sourceKind: "local_file",
      localSubkind: "local_raster",
      localPath: "/tmp/dem.tif",
      renderKind: "raster_image",
      bbox: [116.5, 31.2, 117.2, 31.8],
      renderSpec: {
        renderKind: "raster_image",
        imageUrl: "data:image/png;base64,AA==",
        bounds: [116.5, 31.2, 117.2, 31.8],
      },
    });
    assert.equal(isRegistryRasterLayer(raster), true);
  });
});
