import assert from "node:assert/strict";
import test, { beforeEach } from "node:test";
import {
  assignSwipeSlot,
  clearEphemeralLayers,
  clearSwipe,
  copyWorkspaceCloudLayersToManual,
  getMapLayerStoreSnapshot,
  getWorkspaceCloudSnapshot,
  migrateWorkspaceCloudLayers,
  moveLayerByDelta,
  pushWorkspaceCloudLayer,
  registerExternalMapLayer,
  removeLayer,
  removeWorkspaceCloudLayer,
  reorderLayer,
  requestZoomToLayer,
  resetMapLayerStoreForTest,
  selectActiveSwipePair,
  selectExternalRenderableLayersBottomUp,
  selectOrderedLayers,
  selectRenderableLayersBottomUp,
  selectWorkspaceState,
  setGroupVisibility,
  setLayerOpacity,
  setLayerPinned,
  setLayerVisibility,
  setSwipePosition,
  setWorkspaceCloudSwipePair,
  setWorkspaceCloudSwipeState,
  subscribeMapLayerStore,
  syncDerivedMapLayers,
  truncateWorkspaceCloudLayersFromSeq,
  nextFocusSequence,
  unregisterExternalMapLayer,
  updateWorkspaceCloudLayer,
  type DerivedMapLayerInput,
} from "./mapLayerStore.ts";
import {
  getMapLayerRegistrySnapshot,
  registerLayer,
  selectRegistryOrderedLayers,
  setBlendMode,
} from "./mapLayers/mapLayerRegistry.ts";

const BBOX = { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" as const };

function sampleDerived(): DerivedMapLayerInput[] {
  return [
    {
      id: "aoi",
      kind: "aoi",
      group: "vector",
      origin: "aoi",
      title: "Workspace AOI",
      persistence: "system",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { items: [{ label: "AOI", color: "#eab308" }] },
      source: { bbox: BBOX },
    },
    {
      id: "gee:ndvi",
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
      legend: { continuous: { min: -0.2, max: 0.85, unit: "NDVI", palette: ["#8c510a", "#1b6b4a"] } },
      source: { bbox: BBOX, imageUrl: "data:image/png;base64,AA==", geeLayerId: "ndvi" },
    },
    {
      id: "preview:s1",
      kind: "preview",
      group: "overlay",
      origin: "preview",
      title: "Sentinel-1 Quicklook",
      persistence: "ephemeral",
      visible: true,
      opacity: 1,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { items: [{ label: "Quicklook", color: "#0284c7" }] },
      source: { bbox: BBOX, imageUrl: "https://example.invalid/s1.png", sceneId: "s1" },
    },
    {
      id: "agent:s1",
      kind: "agent_synced",
      group: "vector",
      origin: "agent",
      title: "Synced Agent Layer",
      persistence: "persistent",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { items: [{ label: "Agent", color: "#8b5cf6" }] },
      source: { bbox: BBOX, agentLayerId: "s1" },
    },
    {
      id: "workbench-footprints",
      kind: "scene_footprint",
      group: "vector",
      origin: "workbench",
      title: "Search Footprints",
      persistence: "system",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { items: [{ label: "Ascending", color: "#2563eb" }] },
      source: { bbox: BBOX },
    },
  ];
}

beforeEach(() => {
  resetMapLayerStoreForTest();
});

test("syncDerivedMapLayers orders AOI on top and preserves user order/opacity across re-syncs", () => {
  syncDerivedMapLayers("manual", sampleDerived());
  const initialIds = selectOrderedLayers(getMapLayerStoreSnapshot(), "manual").map((l) => l.id);
  assert.equal(initialIds[0], "aoi");

  // Reorder preview above gee:ndvi and adjust preview opacity
  assert.equal(reorderLayer("manual", "preview:s1", "gee:ndvi"), true);
  setLayerOpacity("manual", "preview:s1", 0.45);
  setLayerOpacity("manual", "aoi", 1.8);

  // Re-syncing derived props must preserve user's custom order & clamped opacity
  syncDerivedMapLayers("manual", sampleDerived());
  const afterSync = selectOrderedLayers(getMapLayerStoreSnapshot(), "manual");
  assert.ok(afterSync.findIndex((l) => l.id === "preview:s1") < afterSync.findIndex((l) => l.id === "gee:ndvi"));
  assert.equal(afterSync.find((l) => l.id === "preview:s1")?.opacity, 0.45);
  assert.equal(afterSync.find((l) => l.id === "aoi")?.opacity, 1);

  // Non-reorderable AOI cannot be moved or displaced
  assert.equal(moveLayerByDelta("manual", "aoi", 1), false);
  assert.equal(reorderLayer("manual", "preview:s1", "aoi"), false);
});

test("group visibility and individual visibility both drive renderable bottom-up layers and zIndex", () => {
  syncDerivedMapLayers("manual", sampleDerived());

  const before = selectRenderableLayersBottomUp(getMapLayerStoreSnapshot(), "manual");
  assert.equal(before[before.length - 1]?.id, "aoi");
  assert.equal(before[before.length - 1]?.renderZIndex, 635);

  // Hide entire overlay group -> neither gee:ndvi nor preview:s1 renders
  setGroupVisibility("manual", "overlay", false);
  const overlayHidden = selectRenderableLayersBottomUp(getMapLayerStoreSnapshot(), "manual");
  assert.equal(overlayHidden.some((l) => l.group === "overlay"), false);
  assert.equal(overlayHidden.some((l) => l.id === "aoi"), true);

  // Re-show overlay group and hide single layer
  setGroupVisibility("manual", "overlay", true);
  setLayerVisibility("manual", "gee:ndvi", false);
  const singleHidden = selectRenderableLayersBottomUp(getMapLayerStoreSnapshot(), "manual");
  assert.equal(singleHidden.some((l) => l.id === "gee:ndvi"), false);
  assert.equal(singleHidden.some((l) => l.id === "preview:s1"), true);
});

test("pin protects ephemeral layers from clearEphemeralLayers without changing order", () => {
  syncDerivedMapLayers("manual", sampleDerived());
  const orderBefore = selectOrderedLayers(getMapLayerStoreSnapshot(), "manual").map((l) => l.id);

  setLayerPinned("manual", "gee:ndvi", true);
  const orderAfterPin = selectOrderedLayers(getMapLayerStoreSnapshot(), "manual").map((l) => l.id);
  assert.deepEqual(orderAfterPin, orderBefore);

  const cleared = clearEphemeralLayers("manual");
  assert.deepEqual(cleared, ["preview:s1"]);

  const remaining = selectOrderedLayers(getMapLayerStoreSnapshot(), "manual").map((l) => l.id);
  assert.ok(remaining.includes("aoi"));
  assert.ok(remaining.includes("workbench-footprints"));
  assert.ok(remaining.includes("agent:s1"));
  assert.ok(remaining.includes("gee:ndvi"));
  assert.ok(!remaining.includes("preview:s1"));

  // System layers cannot be removed
  assert.equal(removeLayer("manual", "aoi"), false);
  assert.equal(removeLayer("manual", "workbench-footprints"), false);
});

test("swipe slots enforce distinct eligible layers, clamp position, and clean up on layer removal", () => {
  syncDerivedMapLayers("manual", sampleDerived());

  // Non-eligible vector layer is rejected
  assignSwipeSlot("manual", "left", "aoi");
  assert.equal(selectWorkspaceState(getMapLayerStoreSnapshot(), "manual").swipe.leftLayerId, null);

  assignSwipeSlot("manual", "left", "gee:ndvi");
  assignSwipeSlot("manual", "right", "preview:s1");
  setSwipePosition("manual", 120);
  const active = selectActiveSwipePair(getMapLayerStoreSnapshot(), "manual");
  assert.ok(active !== null);
  assert.equal(active.left.id, "gee:ndvi");
  assert.equal(active.right.id, "preview:s1");
  assert.equal(active.positionPct, 98);

  // Removing right layer clears swipe automatically
  assert.equal(removeLayer("manual", "preview:s1"), true);
  assert.equal(selectActiveSwipePair(getMapLayerStoreSnapshot(), "manual"), null);

  clearSwipe("manual");
  assert.equal(selectWorkspaceState(getMapLayerStoreSnapshot(), "manual").swipe.positionPct, 50);
});

test("strict workspace isolation separates manual, agent:draft, and agent:<sessionId> buckets", () => {
  let notifications = 0;
  const unsub = subscribeMapLayerStore(() => {
    notifications += 1;
  });

  syncDerivedMapLayers("manual", sampleDerived());
  syncDerivedMapLayers("agent:session-a", sampleDerived().slice(0, 2));
  syncDerivedMapLayers("agent:draft", []);

  setLayerOpacity("agent:session-a", "gee:ndvi", 0.25);
  assert.equal(selectWorkspaceState(getMapLayerStoreSnapshot(), "manual").layersById["gee:ndvi"]?.opacity, 0.88);
  assert.equal(selectWorkspaceState(getMapLayerStoreSnapshot(), "agent:session-a").layersById["gee:ndvi"]?.opacity, 0.25);
  assert.equal(selectOrderedLayers(getMapLayerStoreSnapshot(), "agent:draft").length, 0);
  assert.ok(notifications > 0);
  unsub();
});

test("declarative external overlay registration plugs in cleanly and survives derived re-syncs", () => {
  syncDerivedMapLayers("manual", sampleDerived());

  registerExternalMapLayer("manual", {
    id: "insar:los-velocity",
    providerId: "insar-velocity-plugin",
    kind: "external_raster",
    title: "InSAR LOS Velocity",
    subtitle: "MintPy mean velocity (mm/yr)",
    persistence: "persistent",
    opacity: 0.75,
    legend: {
      continuous: {
        min: -40,
        max: 40,
        unit: "mm/yr",
        palette: ["#b91c1c", "#f8fafc", "#1d4ed8"],
      },
    },
    source: {
      bbox: BBOX,
      tileUrlTemplate: "https://example.invalid/insar/{z}/{x}/{y}.png",
      maxZoom: 16,
    },
  });

  // Re-syncing derived props must NOT remove the registered external overlay
  syncDerivedMapLayers("manual", sampleDerived());
  const externalRenderable = selectExternalRenderableLayersBottomUp(getMapLayerStoreSnapshot(), "manual");
  assert.equal(externalRenderable.length, 1);
  assert.equal(externalRenderable[0].id, "insar:los-velocity");
  assert.equal(externalRenderable[0].opacity, 0.75);
  assert.equal(externalRenderable[0].source.externalProviderId, "insar-velocity-plugin");

  // Zoom request works for external layers
  assert.equal(requestZoomToLayer("manual", "insar:los-velocity"), true);
  assert.equal(selectWorkspaceState(getMapLayerStoreSnapshot(), "manual").viewportCommand?.layerId, "insar:los-velocity");

  // Unregister removes it cleanly
  assert.equal(unregisterExternalMapLayer("manual", "insar:los-velocity"), true);
  assert.equal(selectExternalRenderableLayersBottomUp(getMapLayerStoreSnapshot(), "manual").length, 0);
});

test("authoritativeVisible system layers follow derived state while user toggles persist for other origins", () => {
  syncDerivedMapLayers("manual", sampleDerived());

  // basemap-style system record: derived visible flag is authoritative on re-sync
  syncDerivedMapLayers("manual", [
    ...sampleDerived(),
    {
      id: "system:basemap",
      kind: "basemap",
      group: "overlay",
      origin: "workbench",
      title: "Basemap",
      persistence: "system",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: {},
      authoritativeVisible: true,
    },
  ]);
  const basemap = selectWorkspaceState(getMapLayerStoreSnapshot(), "manual").layersById["system:basemap"];
  assert.equal(basemap?.visible, true);

  syncDerivedMapLayers("manual", [
    ...sampleDerived(),
    {
      id: "system:basemap",
      kind: "basemap",
      group: "overlay",
      origin: "workbench",
      title: "Basemap",
      persistence: "system",
      visible: false,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: {},
      authoritativeVisible: true,
    },
  ]);
  assert.equal(
    selectWorkspaceState(getMapLayerStoreSnapshot(), "manual").layersById["system:basemap"]?.visible,
    false,
  );

  // Non-authoritative workbench layers keep user toggles across re-syncs
  setLayerVisibility("manual", "workbench-footprints", false);
  syncDerivedMapLayers("manual", sampleDerived());
  assert.equal(
    selectWorkspaceState(getMapLayerStoreSnapshot(), "manual").layersById["workbench-footprints"]?.visible,
    false,
  );
});

test("cloud layers and swipe state stay strictly isolated across manual, agent:A, and agent:B", () => {
  pushWorkspaceCloudLayer(
    {
      id: "manual-ndvi",
      title: "Manual NDVI",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "index",
      bbox: [116.0, 39.8, 116.5, 40.2],
      tileUrlTemplate: "/tiles/manual/{z}/{x}/{y}.png",
      visMin: -0.2,
      visMax: 0.8,
      palette: ["#d73027", "#1a9850"],
      unit: "NDVI",
    },
    false,
    "manual",
  );
  pushWorkspaceCloudLayer(
    {
      id: "sess-a-layer",
      title: "Session A NDWI",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "index",
      bbox: [120.0, 30.0, 120.5, 30.5],
      tileUrlTemplate: "/tiles/a/{z}/{x}/{y}.png",
      visMin: -1,
      visMax: 1,
      palette: ["#2b83ba", "#abdda4"],
      unit: "NDWI",
      createdAtEventSeq: 4,
    },
    false,
    "agent:A",
  );
  pushWorkspaceCloudLayer(
    {
      id: "sess-b-layer",
      title: "Session B NBR",
      datasetId: "LANDSAT/LC09/C02/T1_L2",
      operation: "index",
      bbox: [104.0, 30.5, 104.5, 31.0],
      tileUrlTemplate: "/tiles/b/{z}/{x}/{y}.png",
      visMin: -1,
      visMax: 1,
      palette: ["#fdae61", "#2b83ba"],
      unit: "NBR",
      createdAtEventSeq: 7,
    },
    false,
    "agent:B",
  );
  setWorkspaceCloudSwipeState({ enabled: true, positionPct: 35 }, "agent:A");
  updateWorkspaceCloudLayer("sess-a-layer", { visible: false }, "agent:A");

  assert.deepEqual(
    getWorkspaceCloudSnapshot("manual").layers.map((l) => l.id),
    ["manual-ndvi"],
  );
  assert.deepEqual(
    getWorkspaceCloudSnapshot("agent:A").layers.map((l) => l.id),
    ["sess-a-layer"],
  );
  assert.deepEqual(
    getWorkspaceCloudSnapshot("agent:B").layers.map((l) => l.id),
    ["sess-b-layer"],
  );
  assert.equal(getWorkspaceCloudSnapshot("agent:A").layers[0]?.visible, false);
  assert.equal(getWorkspaceCloudSnapshot("agent:B").layers[0]?.visible, true);
  assert.equal(getWorkspaceCloudSnapshot("agent:B").swipe.enabled, false);
  assert.equal(getWorkspaceCloudSnapshot("manual").swipe.enabled, false);
});

test("truncateWorkspaceCloudLayersFromSeq atomically rolls back layers and clears dangling swipe", () => {
  pushWorkspaceCloudLayer(
    {
      id: "turn-1-layer",
      title: "Turn 1 Base",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "composite",
      bbox: [116.0, 39.8, 116.5, 40.2],
      tileUrlTemplate: "/tiles/t1/{z}/{x}/{y}.png",
      visMin: 0,
      visMax: 1,
      palette: ["#000000", "#ffffff"],
      unit: "",
      createdAtEventSeq: 3,
    },
    false,
    "agent:sess-revert",
  );
  setWorkspaceCloudSwipePair(
    {
      id: "turn-2-before",
      title: "Turn 2 Before",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "before",
      bbox: [116.0, 39.8, 116.5, 40.2],
      visible: true,
      opacity: 0.9,
      pinned: true,
      tileUrlTemplate: "/tiles/t2-before/{z}/{x}/{y}.png",
      visMin: -1,
      visMax: 1,
      palette: ["#d73027", "#1a9850"],
      unit: "NDVI",
      createdAtEventSeq: 8,
    },
    {
      id: "turn-2-after",
      title: "Turn 2 After",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "after",
      bbox: [116.0, 39.8, 116.5, 40.2],
      visible: true,
      opacity: 0.9,
      pinned: true,
      tileUrlTemplate: "/tiles/t2-after/{z}/{x}/{y}.png",
      visMin: -1,
      visMax: 1,
      palette: ["#d73027", "#1a9850"],
      unit: "NDVI",
      createdAtEventSeq: 8,
    },
    [116.0, 39.8, 116.5, 40.2],
    "agent:sess-revert",
  );

  assert.equal(getWorkspaceCloudSnapshot("agent:sess-revert").swipe.enabled, true);
  const removed = truncateWorkspaceCloudLayersFromSeq("agent:sess-revert", 8);
  assert.deepEqual(removed.sort(), ["turn-2-after", "turn-2-before"]);

  const afterSnap = getWorkspaceCloudSnapshot("agent:sess-revert");
  assert.deepEqual(
    afterSnap.layers.map((l) => l.id),
    ["turn-1-layer"],
  );
  assert.equal(afterSnap.swipe.enabled, false);
  assert.equal(afterSnap.swipe.leftLayerId, null);
  assert.equal(afterSnap.swipe.rightLayerId, null);
});

test("copyWorkspaceCloudLayersToManual performs true deep clone with zero shared mutable references", () => {
  pushWorkspaceCloudLayer(
    {
      id: "agent-rich-layer",
      title: "Agent Rich Overlay",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "index",
      bbox: [110.0, 30.0, 111.0, 31.0],
      tileUrlTemplate: "/tiles/rich/{z}/{x}/{y}.png",
      visMin: -0.5,
      visMax: 0.9,
      palette: ["#d73027", "#1a9850"],
      unit: "NDVI",
      stats: { mean: 0.52, nested: { validPixels: 1200 } },
      vectorGeoJson: { type: "FeatureCollection", features: [{ type: "Feature", properties: { label: "flood" } }] },
      aoiGeometry: { type: "Polygon", coordinates: [[[110, 30], [111, 30], [111, 31], [110, 30]]] },
      createdAtEventSeq: 12,
    },
    false,
    "agent:sess-sync",
  );

  const copiedCount = copyWorkspaceCloudLayersToManual("agent:sess-sync");
  assert.equal(copiedCount, 1);

  const agentLayer = getWorkspaceCloudSnapshot("agent:sess-sync").layers[0];
  const manualLayer = getWorkspaceCloudSnapshot("manual").layers[0];
  assert.ok(agentLayer && manualLayer);
  assert.equal(manualLayer.createdAtEventSeq, null);
  assert.notEqual(agentLayer.stats, manualLayer.stats);
  assert.notEqual(agentLayer.stats?.nested, manualLayer.stats?.nested);
  assert.notEqual(agentLayer.vectorGeoJson, manualLayer.vectorGeoJson);
  assert.notEqual(agentLayer.aoiGeometry, manualLayer.aoiGeometry);

  // Mutating or deleting in Agent after sync must never affect Manual Workbench
  agentLayer.stats!.nested.validPixels = 99999;
  agentLayer.palette.push("#0000ff");
  removeWorkspaceCloudLayer("agent-rich-layer", "agent:sess-sync");

  const manualAfter = getWorkspaceCloudSnapshot("manual").layers[0];
  assert.equal(manualAfter?.stats?.nested?.validPixels, 1200);
  assert.deepEqual(manualAfter?.palette, ["#d73027", "#1a9850"]);
  assert.equal(getWorkspaceCloudSnapshot("agent:sess-sync").layers.length, 0);
});


test("bidirectional swipe sync mirrors cloud auto-hydration into workspace.swipe and clears cloud.swipe on non-GEE pairs", () => {
  const base = sampleDerived();
  const previewBase = base.find((l) => l.id === "preview:s1")!;
  const geeBase = base.find((l) => l.id === "gee:ndvi")!;
  syncDerivedMapLayers("manual", [
    ...base,
    {
      ...previewBase,
      id: "preview:s2",
      title: "Quicklook B",
      source: { ...previewBase.source, imageUrl: "https://example.invalid/s2.png", sceneId: "s2" },
    },
    {
      ...geeBase,
      id: "gee:cloud-before",
      title: "Before",
      source: { ...geeBase.source, geeLayerId: "cloud-before" },
    },
    {
      ...geeBase,
      id: "gee:cloud-after",
      title: "After",
      source: { ...geeBase.source, geeLayerId: "cloud-after" },
    },
  ]);

  // Cloud-side auto-hydrated dual swipe must be visible in workspace.swipe (layer manager).
  setWorkspaceCloudSwipePair(
    {
      id: "cloud-before",
      title: "Before",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "before",
      bbox: [110, 30, 111, 31],
      visible: true,
      opacity: 0.9,
      pinned: true,
      tileUrlTemplate: "/tiles/before/{z}/{x}/{y}.png",
      visMin: -1,
      visMax: 1,
      palette: ["#d73027", "#1a9850"],
      unit: "NDVI",
      createdAtEventSeq: 9,
    },
    {
      id: "cloud-after",
      title: "After",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "after",
      bbox: [110, 30, 111, 31],
      visible: true,
      opacity: 0.9,
      pinned: true,
      tileUrlTemplate: "/tiles/after/{z}/{x}/{y}.png",
      visMin: -1,
      visMax: 1,
      palette: ["#d73027", "#1a9850"],
      unit: "NDVI",
      createdAtEventSeq: 9,
    },
    [110, 30, 111, 31],
    "manual",
  );
  let ws = selectWorkspaceState(getMapLayerStoreSnapshot(), "manual");
  assert.equal(getWorkspaceCloudSnapshot("manual").swipe.enabled, true);
  assert.equal(ws.swipe.enabled, true);
  assert.equal(ws.swipe.leftLayerId, "gee:cloud-before");
  assert.equal(ws.swipe.rightLayerId, "gee:cloud-after");

  // HUD position/enabled edits flow back into the layer-manager swipe slots.
  setWorkspaceCloudSwipeState(
    { enabled: true, leftLayerId: "cloud-before", rightLayerId: "cloud-after", positionPct: 37 },
    "manual",
  );
  ws = selectWorkspaceState(getMapLayerStoreSnapshot(), "manual");
  assert.equal(ws.swipe.enabled, true);
  assert.equal(ws.swipe.leftLayerId, "gee:cloud-before");
  assert.equal(ws.swipe.rightLayerId, "gee:cloud-after");
  assert.equal(ws.swipe.positionPct, 37);

  // Replacing both L/R with non-GEE layers (the both-null case) must clear cloud.swipe.
  assignSwipeSlot("manual", "left", "preview:s1");
  assignSwipeSlot("manual", "right", "preview:s2");
  ws = selectWorkspaceState(getMapLayerStoreSnapshot(), "manual");
  assert.equal(ws.swipe.enabled, true);
  assert.equal(ws.swipe.leftLayerId, "preview:s1");
  assert.equal(ws.swipe.rightLayerId, "preview:s2");
  const cloudSwipe = getWorkspaceCloudSnapshot("manual").swipe;
  assert.equal(cloudSwipe.enabled, false);
  assert.equal(cloudSwipe.leftLayerId, null);
  assert.equal(cloudSwipe.rightLayerId, null);
});


test("setWorkspaceCloudSwipePair honors autoZoom false by preserving the existing zoom target", () => {
  pushWorkspaceCloudLayer(
    {
      id: "anchor-layer",
      title: "Anchor",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "index",
      bbox: [110, 30, 111, 31],
      tileUrlTemplate: "/tiles/anchor/{z}/{x}/{y}.png",
      visMin: -1,
      visMax: 1,
      palette: ["#000000", "#ffffff"],
      unit: "",
    },
    true,
    "manual",
  );
  const beforeZoom = getWorkspaceCloudSnapshot("manual").zoomTarget;
  assert.ok(beforeZoom);

  const makeLayer = (id: string, operation: string) => ({
    id,
    title: id,
    datasetId: "COPERNICUS/S2_SR_HARMONIZED",
    operation,
    bbox: [120, 30, 121, 31] as [number, number, number, number],
    visible: true,
    opacity: 0.9,
    pinned: true,
    tileUrlTemplate: `/tiles/${id}/{z}/{x}/{y}.png`,
    visMin: -1,
    visMax: 1,
    palette: ["#d73027", "#1a9850"],
    unit: "NDVI",
  });
  setWorkspaceCloudSwipePair(
    makeLayer("swipe-before", "before"),
    makeLayer("swipe-after", "after"),
    [120, 30, 121, 31],
    "manual",
    false,
  );
  let snapshot = getWorkspaceCloudSnapshot("manual");
  assert.equal(snapshot.swipe.enabled, true);
  assert.deepEqual(snapshot.zoomTarget, beforeZoom);

  setWorkspaceCloudSwipePair(
    makeLayer("swipe-before-2", "before"),
    makeLayer("swipe-after-2", "after"),
    [130, 30, 131, 31],
    "manual",
    true,
  );
  snapshot = getWorkspaceCloudSnapshot("manual");
  assert.equal(snapshot.zoomTarget?.bbox[0], 130);
});

test("R1 P1-3: moveLayerByDelta and reorderLayer keep cloud.layers synced with orderedLayerIds", () => {
  const mkCloud = (id: string) => ({
    id,
    title: id,
    datasetId: "COPERNICUS/S2_SR_HARMONIZED",
    operation: "ndvi",
    bbox: [110, 30, 111, 31] as [number, number, number, number],
    visible: true,
    opacity: 0.9,
    pinned: true,
    tileUrlTemplate: `/tiles/${id}/{z}/{x}/{y}.png`,
    visMin: -1,
    visMax: 1,
    palette: ["#d73027", "#1a9850"],
    unit: "NDVI",
  });
  pushWorkspaceCloudLayer(mkCloud("cloud-a"), false, "manual");
  pushWorkspaceCloudLayer(mkCloud("cloud-b"), false, "manual");
  syncDerivedMapLayers("manual", [
    {
      id: "gee:cloud-a",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "Cloud A",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { continuous: { min: -1, max: 1, palette: ["#d73027", "#1a9850"], unit: "NDVI" } },
      source: { geeLayerId: "cloud-a", bbox: BBOX },
    },
    {
      id: "gee:cloud-b",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "Cloud B",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { continuous: { min: -1, max: 1, palette: ["#d73027", "#1a9850"], unit: "NDVI" } },
      source: { geeLayerId: "cloud-b", bbox: BBOX },
    },
  ]);

  // Initial order in orderedLayerIds is ["gee:cloud-a", "gee:cloud-b"]
  reorderLayer("manual", "gee:cloud-b", "gee:cloud-a");
  assert.deepEqual(
    getWorkspaceCloudSnapshot("manual").layers.map((l) => l.id),
    ["cloud-b", "cloud-a"],
  );

  // Move cloud-b down back below cloud-a via moveLayerByDelta
  moveLayerByDelta("manual", "gee:cloud-b", 1);
  assert.deepEqual(
    getWorkspaceCloudSnapshot("manual").layers.map((l) => l.id),
    ["cloud-a", "cloud-b"],
  );
});

test("syncDerivedMapLayers updates AOI source.geojson even when name, kind, and bbox are unchanged", () => {
  const sharedBbox = { west: 102.0, south: 22.0, east: 104.0, north: 24.0 };
  const polygonA = {
    type: "Polygon",
    coordinates: [
      [
        [102.0, 22.0],
        [104.0, 22.0],
        [104.0, 24.0],
        [102.0, 22.0],
      ],
    ],
  };
  const polygonB = {
    type: "Polygon",
    coordinates: [
      [
        [102.0, 22.0],
        [104.0, 24.0],
        [102.0, 24.0],
        [102.0, 22.0],
      ],
    ],
  };

  const makeAoiLayer = (geojson: unknown): DerivedMapLayerInput => ({
    id: "aoi:active",
    kind: "aoi",
    group: "vector",
    origin: "aoi",
    title: "Study Area",
    subtitle: "Polygon",
    persistence: "system",
    visible: true,
    opacity: 1,
    pinned: true,
    removable: false,
    reorderable: true,
    swipeEligible: false,
    status: "ready",
    capabilities: { flat: true, globe: true },
    legend: { items: [{ label: "AOI", color: "#facc15" }] },
    source: { bbox: sharedBbox, geojson },
  });

  syncDerivedMapLayers("manual", [makeAoiLayer(polygonA)]);
  const firstSnapshot = getMapLayerStoreSnapshot();
  assert.deepEqual(
    selectWorkspaceState(firstSnapshot, "manual").layersById["aoi:active"]?.source.geojson,
    polygonA,
  );

  // Syncing a structurally identical copy must avoid unnecessary state churn
  const polygonAClone = JSON.parse(JSON.stringify(polygonA));
  syncDerivedMapLayers("manual", [makeAoiLayer(polygonAClone)]);
  assert.equal(getMapLayerStoreSnapshot(), firstSnapshot);

  // Syncing a different polygon with identical title, kind, and bbox MUST update source.geojson
  syncDerivedMapLayers("manual", [makeAoiLayer(polygonB)]);
  const updatedSnapshot = getMapLayerStoreSnapshot();
  assert.notEqual(updatedSnapshot, firstSnapshot);
  assert.deepEqual(
    selectWorkspaceState(updatedSnapshot, "manual").layersById["aoi:active"]?.source.geojson,
    polygonB,
  );
});

test("single-source-of-truth: legacy cloud facade derives from the registry with zero drift", () => {
  pushWorkspaceCloudLayer(
    {
      id: "drift-ndvi",
      title: "Drift NDVI",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "ndvi",
      bbox: [116.0, 39.8, 116.5, 40.2],
      tileUrlTemplate: "/tiles/drift/{z}/{x}/{y}.png",
      visMin: -0.2,
      visMax: 0.8,
      palette: ["#d73027", "#1a9850"],
      unit: "NDVI",
    },
    false,
    "manual",
  );

  // The workspace state carries NO independent cloud storage anymore
  const wsState = selectWorkspaceState(getMapLayerStoreSnapshot(), "manual");
  assert.equal("cloud" in wsState, false, "workspace state must not hold a dual cloud array");

  // Derived snapshot mirrors the registry exactly (order + fields)
  const derived = getWorkspaceCloudSnapshot("manual");
  assert.deepEqual(derived.layers.map((layer) => layer.id), ["drift-ndvi"]);

  // A second facade push lands in the derived view with zero drift
  pushWorkspaceCloudLayer(
    {
      id: "drift-extra",
      title: "Extra",
      datasetId: "LANDSAT/LC09/C02/T1_L2",
      operation: "ndwi",
      bbox: [110, 30, 111, 31],
      tileUrlTemplate: "/tiles/extra/{z}/{x}/{y}.png",
      visMin: -1,
      visMax: 1,
      palette: ["#2b83ba", "#abdda4"],
      unit: "NDWI",
    },
    false,
    "manual",
  );
  const afterRegistryPush = getWorkspaceCloudSnapshot("manual");
  assert.deepEqual(
    afterRegistryPush.layers.map((layer) => layer.id),
    ["drift-extra", "drift-ndvi"],
  );

  // Facade mutations and registry reads stay consistent both ways
  setLayerOpacity("manual", "gee:drift-ndvi", 0.42);
  assert.equal(getWorkspaceCloudSnapshot("manual").layers[1]?.opacity, 0.42);
  updateWorkspaceCloudLayer("drift-ndvi", { visible: false }, "manual");
  assert.equal(getWorkspaceCloudSnapshot("manual").layers[1]?.visible, false);

  // Single swipe write path: store slots and derived cloud swipe never diverge
  setWorkspaceCloudSwipeState(
    { enabled: true, leftLayerId: "drift-ndvi", rightLayerId: "drift-extra", positionPct: 45 },
    "manual",
  );
  const cloudSwipe = getWorkspaceCloudSnapshot("manual").swipe;
  assert.equal(cloudSwipe.enabled, true);
  assert.equal(cloudSwipe.leftLayerId, "drift-ndvi");
  assert.equal(cloudSwipe.rightLayerId, "drift-extra");
  const wsSwipe = selectWorkspaceState(getMapLayerStoreSnapshot(), "manual").swipe;
  assert.equal(wsSwipe.leftLayerId, "gee:drift-ndvi");
  assert.equal(wsSwipe.rightLayerId, "gee:drift-extra");
  clearSwipe("manual");
  assert.equal(getWorkspaceCloudSnapshot("manual").swipe.enabled, false);

  removeWorkspaceCloudLayer("drift-ndvi", "manual");
  removeWorkspaceCloudLayer("drift-extra", "manual");
  assert.deepEqual(getWorkspaceCloudSnapshot("manual").layers, []);
});

test("P0-1: subscribers observe FRESH snapshots because registry mutations precede emission", () => {
  const mk = (id: string) => ({
    id,
    title: id,
    datasetId: "COPERNICUS/S2_SR_HARMONIZED",
    operation: "ndvi",
    bbox: [110, 30, 111, 31] as [number, number, number, number],
    tileUrlTemplate: `/tiles/${id}/{z}/{x}/{y}.png`,
    visMin: -1,
    visMax: 1,
    palette: ["#d73027", "#1a9850"],
    unit: "NDVI",
  });

  // setWorkspaceCloudSwipeState must surface the hydrated pair immediately
  pushWorkspaceCloudLayer(mk("s1"), false, "manual");
  pushWorkspaceCloudLayer(mk("s2"), false, "manual");
  // Seed unified-stack rows so store-side reorder/remove have counterparts
  syncDerivedMapLayers("manual", [
    {
      id: "gee:s1",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "s1",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "s1" },
    },
    {
      id: "gee:s2",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "s2",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "s2" },
    },
  ]);
  let seenSwipe: { enabled: boolean; leftLayerId: string | null; positionPct: number } | null = null;
  const unsubA = subscribeMapLayerStore(() => {
    seenSwipe = getWorkspaceCloudSnapshot("manual").swipe;
  });
  setWorkspaceCloudSwipeState(
    { enabled: true, leftLayerId: "s1", rightLayerId: "s2", positionPct: 72 },
    "manual",
  );
  assert.ok(seenSwipe);
  assert.equal(seenSwipe.enabled, true);
  assert.equal(seenSwipe.leftLayerId, "s1");
  assert.equal(seenSwipe.rightLayerId, "s2");
  assert.equal(seenSwipe.positionPct, 72);
  unsubA();

  // reorderLayer must surface the new cloud order immediately
  let seenOrder: string[] = [];
  const unsubB = subscribeMapLayerStore(() => {
    seenOrder = getWorkspaceCloudSnapshot("manual").layers.map((layer) => layer.id);
  });
  reorderLayer("manual", "gee:s2", "gee:s1");
  assert.deepEqual(seenOrder, ["s2", "s1"]);
  unsubB();

  // removeLayer must drop the layer from the derived view immediately
  let seenAfterRemove: string[] = [];
  const unsubC = subscribeMapLayerStore(() => {
    seenAfterRemove = getWorkspaceCloudSnapshot("manual").layers.map((layer) => layer.id);
  });
  removeLayer("manual", "gee:s1");
  assert.deepEqual(seenAfterRemove, ["s2"]);
  unsubC();
});

test("P0-1: direct MapLayerRegistry writes notify unified-store subscribers with fresh state", () => {
  let notifications = 0;
  let observedOpacity = -1;
  let observedBlend: string | undefined;
  const unsub = subscribeMapLayerStore(() => {
    notifications += 1;
    const records = selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual");
    observedOpacity = records[0]?.opacity ?? -1;
    observedBlend = records[0]?.style.blendMode;
  });

  registerLayer("manual", {
    id: "native-raster",
    title: "Native Raster",
    sourceKind: "local_file",
    renderKind: "raster_image",
    localSubkind: "local_raster",
    localPath: "/data/native.tif",
    opacity: 0.42,
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: {
      renderKind: "raster_image",
      imageUrl: "/mock-images/native.png",
      bounds: [116.8, 31.5, 117.6, 32.1],
    },
  });
  assert.ok(notifications > 0, "direct registerLayer must notify store subscribers");
  assert.equal(observedOpacity, 0.42);

  const toggled = setBlendMode("manual", "native-raster", "multiply");
  assert.equal(toggled, true);
  assert.equal(observedBlend, "multiply");
  unsub();
});

test("P0-1: clearEphemeralLayers sweeps unpinned registry layers (no resurrection)", () => {
  const mk = (id: string) => ({
    id,
    title: id,
    datasetId: "COPERNICUS/S2_SR_HARMONIZED",
    operation: "ndvi",
    bbox: [110, 30, 111, 31] as [number, number, number, number],
    tileUrlTemplate: `/tiles/${id}/{z}/{x}/{y}.png`,
    visMin: -1,
    visMax: 1,
    palette: ["#d73027", "#1a9850"],
    unit: "NDVI",
  });
  pushWorkspaceCloudLayer(mk("ephemeral-1"), false, "manual");
  pushWorkspaceCloudLayer(mk("ephemeral-2"), false, "manual");
  syncDerivedMapLayers("manual", [
    {
      id: "gee:ephemeral-1",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "ephemeral-1",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "ephemeral-1" },
    },
    {
      id: "gee:ephemeral-2",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "ephemeral-2",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "ephemeral-2" },
    },
  ]);

  const cleared = clearEphemeralLayers("manual");
  assert.deepEqual(cleared.sort(), ["gee:ephemeral-1", "gee:ephemeral-2"]);

  // Registry truth is swept too, so a derived re-sync can never resurrect them
  assert.equal(selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").length, 0);
  assert.equal(getWorkspaceCloudSnapshot("manual").layers.length, 0);
});

test("P1-3: setWorkspaceCloudSwipePair zoom nonce continues the shared focus sequence", () => {
  // The shared counter is monotonic across the whole module; assert the
  // swipe-pair request continues it rather than restarting from the registry's
  // independent counter (the old bug produced a stale low nonce).
  const seqBefore = nextFocusSequence();
  setWorkspaceCloudSwipePair(
    {
      id: "zoom-before",
      title: "before",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "before",
      bbox: [116, 31, 117, 32],
      tileUrlTemplate: "/tiles/before/{z}/{x}/{y}.png",
      visMin: -1,
      visMax: 1,
      palette: ["#d73027", "#1a9850"],
      unit: "NDVI",
    },
    {
      id: "zoom-after",
      title: "after",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "after",
      bbox: [116, 31, 117, 32],
      tileUrlTemplate: "/tiles/after/{z}/{x}/{y}.png",
      visMin: -1,
      visMax: 1,
      palette: ["#d73027", "#1a9850"],
      unit: "NDVI",
    },
    [116, 31, 117, 32],
    "manual",
    true,
  );
  assert.equal(getWorkspaceCloudSnapshot("manual").zoomTarget?.nonce, seqBefore + 1);
});

test("R2 P0-1: transactional runRegistryBatch emits ONCE with fresh snapshot for swipe state, swipe pair autoZoom, native remove, and native clearEphemeral", () => {
  const mk = (id: string) => ({
    id,
    title: id,
    datasetId: "COPERNICUS/S2_SR_HARMONIZED",
    operation: "ndvi",
    bbox: [110, 30, 111, 31] as [number, number, number, number],
    tileUrlTemplate: `/tiles/${id}/{z}/{x}/{y}.png`,
    visMin: -1,
    visMax: 1,
    palette: ["#d73027", "#1a9850"],
    unit: "NDVI",
  });
  pushWorkspaceCloudLayer(mk("b1"), false, "manual");
  pushWorkspaceCloudLayer(mk("b2"), false, "manual");

  // 1. setWorkspaceCloudSwipeState emits ONCE with the new swipe (never a stale first emission)
  const swipeEvents: Array<{ enabled: boolean; left: string | null; right: string | null; pct: number }> = [];
  const unsub1 = subscribeMapLayerStore(() => {
    const sw = getWorkspaceCloudSnapshot("manual").swipe;
    swipeEvents.push({
      enabled: sw.enabled,
      left: sw.leftLayerId,
      right: sw.rightLayerId,
      pct: sw.positionPct,
    });
  });
  setWorkspaceCloudSwipeState(
    { enabled: true, leftLayerId: "b1", rightLayerId: "b2", positionPct: 63 },
    "manual",
  );
  unsub1();
  assert.equal(swipeEvents.length, 1, "setWorkspaceCloudSwipeState must emit exactly once");
  assert.deepEqual(swipeEvents[0], { enabled: true, left: "b1", right: "b2", pct: 63 });

  // 2. setWorkspaceCloudSwipePair(..., autoZoom = true) emits ONCE with non-null zoomTarget
  const pairEvents: Array<{ enabled: boolean; zoomBbox: readonly number[] | null }> = [];
  const unsub2 = subscribeMapLayerStore(() => {
    const snap = getWorkspaceCloudSnapshot("manual");
    pairEvents.push({
      enabled: snap.swipe.enabled,
      zoomBbox: snap.zoomTarget ? [...snap.zoomTarget.bbox] : null,
    });
  });
  setWorkspaceCloudSwipePair(
    mk("pair-l"),
    mk("pair-r"),
    [121, 31, 122, 32],
    "manual",
    true,
  );
  unsub2();
  assert.equal(pairEvents.length, 1, "setWorkspaceCloudSwipePair must emit exactly once");
  assert.equal(pairEvents[0]?.enabled, true);
  assert.deepEqual(pairEvents[0]?.zoomBbox, [121, 31, 122, 32]);

  // 3. removeLayer(ws, nativeId) on pure native Registry layer emits 1 notification
  resetMapLayerStoreForTest();
  registerLayer("manual", {
    id: "native-only-1",
    title: "Native Only 1",
    sourceKind: "local_file",
    renderKind: "raster_image",
    localSubkind: "local_raster",
    localPath: "/data/n1.tif",
    pinned: false,
    bbox: [116, 31, 117, 32],
    renderSpec: { renderKind: "raster_image", imageUrl: "/n1.png", bounds: [116, 31, 117, 32] },
  });
  registerLayer("manual", {
    id: "native-only-2",
    title: "Native Only 2",
    sourceKind: "local_file",
    renderKind: "raster_image",
    localSubkind: "local_raster",
    localPath: "/data/n2.tif",
    pinned: false,
    bbox: [116, 31, 117, 32],
    renderSpec: { renderKind: "raster_image", imageUrl: "/n2.png", bounds: [116, 31, 117, 32] },
  });
  const removeEvents: number[] = [];
  const unsub3 = subscribeMapLayerStore(() => {
    removeEvents.push(selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").length);
  });
  assert.equal(removeLayer("manual", "native-only-1"), true);
  unsub3();
  assert.deepEqual(removeEvents, [1], "removeLayer on pure native Registry layer must emit exactly once with fresh count");

  // 4. clearEphemeralLayers(ws) on pure native Registry layers (0 store ephemeral rows) emits 1 notification & returns removed IDs
  const clearEvents: number[] = [];
  const unsub4 = subscribeMapLayerStore(() => {
    clearEvents.push(selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").length);
  });
  const removedIds = clearEphemeralLayers("manual");
  unsub4();
  assert.deepEqual(removedIds, ["native-only-2"]);
  assert.deepEqual(clearEvents, [0], "clearEphemeralLayers on pure native Registry layers must emit exactly once");
});

test("R2 P1-2: insar_deck sourceKind & subtitle survive cloud facade, and standard registerLayer rasters work in swipe & updateWorkspaceCloudLayer", () => {
  registerLayer("manual", {
    id: "insar-vel-1",
    title: "MintPy LOS Velocity",
    subtitle: "Ascending Track 40 (mm/yr)",
    sourceKind: "insar_deck",
    renderKind: "raster_image",
    insarProjectId: "proj-1",
    bbox: [116.8, 31.5, 117.6, 32.1],
    legend: { continuous: { min: -30, max: 30, unit: "mm/yr", palette: ["#b91c1c", "#f8fafc", "#1d4ed8"] } },
    renderSpec: { renderKind: "raster_image", imageUrl: "/mock/insar-vel.png", bounds: [116.8, 31.5, 117.6, 32.1] },
  });
  registerLayer("manual", {
    id: "local-dem-1",
    title: "Local DEM",
    subtitle: "GLO-30 Clip",
    sourceKind: "local_file",
    renderKind: "raster_image",
    localSubkind: "local_raster",
    localPath: "/data/dem.tif",
    bbox: [116.8, 31.5, 117.6, 32.1],
    legend: { continuous: { min: 0, max: 2500, unit: "m", palette: ["#1e293b", "#f8fafc"] } },
    renderSpec: { renderKind: "raster_image", imageUrl: "/mock/dem.png", bounds: [116.8, 31.5, 117.6, 32.1] },
  });

  // Cloud facade preserves insar_deck sourceKind and subtitle (never defaults to "gee")
  const snap = getWorkspaceCloudSnapshot("manual");
  const insarItem = snap.layers.find((l) => l.id === "insar-vel-1");
  assert.ok(insarItem);
  assert.equal(insarItem.sourceKind, "insar_deck");
  assert.equal(insarItem.subtitle, "Ascending Track 40 (mm/yr)");

  // Standard registerLayer rasters succeed in setWorkspaceCloudSwipeState({ enabled: true })
  setWorkspaceCloudSwipeState({ enabled: true }, "manual");
  const swipe = getWorkspaceCloudSnapshot("manual").swipe;
  assert.equal(swipe.enabled, true);
  assert.ok(swipe.leftLayerId !== null && swipe.rightLayerId !== null);
  assert.notEqual(swipe.leftLayerId, swipe.rightLayerId);

  // updateWorkspaceCloudLayer preserves unit & bounds on standard registerLayer rasters
  updateWorkspaceCloudLayer("insar-vel-1", { opacity: 0.55, visMin: -20, visMax: 20 }, "manual");
  const updatedRecord = selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual")
    .find((r) => r.id === "insar-vel-1");
  assert.ok(updatedRecord);
  assert.equal(updatedRecord.opacity, 0.55);
  assert.equal(updatedRecord.legend.continuous?.min, -20);
  assert.equal(updatedRecord.legend.continuous?.max, 20);
  assert.equal(updatedRecord.legend.continuous?.unit, "mm/yr");
  assert.equal(updatedRecord.renderSpec.renderKind, "raster_image");
  if (updatedRecord.renderSpec.renderKind === "raster_image") {
    assert.deepEqual(updatedRecord.renderSpec.bounds, [116.8, 31.5, 117.6, 32.1]);
  }
});

test("Codex P2: partial swipe update after migrateWorkspaceCloudLayers preserves migrated slots from MapLayerRegistry", () => {
  const mkLayer = (id: string, operation: string) => ({
    id,
    title: id,
    datasetId: "COPERNICUS/S2_SR_HARMONIZED",
    operation,
    bbox: [116.0, 31.0, 117.0, 32.0] as [number, number, number, number],
    visible: true,
    opacity: 0.9,
    pinned: true,
    tileUrlTemplate: `/tiles/${id}/{z}/{x}/{y}.png`,
    visMin: -1,
    visMax: 1,
    palette: ["#d73027", "#1a9850"],
    unit: "NDVI",
  });

  setWorkspaceCloudSwipePair(
    mkLayer("draft-before", "before"),
    mkLayer("draft-after", "after"),
    [116.0, 31.0, 117.0, 32.0],
    "agent:draft",
    false,
  );
  assert.equal(getWorkspaceCloudSnapshot("agent:draft").swipe.enabled, true);

  const targetWs = "agent:session-migrated";
  migrateWorkspaceCloudLayers("agent:draft", targetWs);

  // Target workspace legacy store swipe is initially empty before divider drag,
  // while MapLayerRegistry already holds the migrated active swipe pair.
  assert.equal(getWorkspaceCloudSnapshot(targetWs).swipe.enabled, true);
  assert.equal(getWorkspaceCloudSnapshot(targetWs).swipe.leftLayerId, "draft-before");
  assert.equal(getWorkspaceCloudSnapshot(targetWs).swipe.rightLayerId, "draft-after");

  // Dragging the divider calls setGeeSwipeState({ positionPct: 62 }, targetWs) -> setWorkspaceCloudSwipeState
  setWorkspaceCloudSwipeState({ positionPct: 62 }, targetWs);

  const afterDrag = getWorkspaceCloudSnapshot(targetWs).swipe;
  assert.equal(afterDrag.enabled, true);
  assert.equal(afterDrag.leftLayerId, "draft-before");
  assert.equal(afterDrag.rightLayerId, "draft-after");
  assert.equal(afterDrag.positionPct, 62);

  const wsState = selectWorkspaceState(getMapLayerStoreSnapshot(), targetWs);
  assert.equal(wsState.swipe.enabled, true);
  assert.equal(wsState.swipe.leftLayerId, "gee:draft-before");
  assert.equal(wsState.swipe.rightLayerId, "gee:draft-after");
  assert.equal(wsState.swipe.positionPct, 62);
});
