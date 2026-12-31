import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  DEFAULT_LEGACY_STORAGE_KEYS,
  inferFileFormatFromPath,
  inferUnifiedLayerOrigin,
  migrateLegacyStorage,
  migrateLegacyWorkspaceState,
  stripLegacyGeePrefix,
} from "../migration.ts";
import {
  MAX_PERSISTED_FOOTPRINT_FEATURES,
  MAX_PERSISTED_GEOJSON_BYTES,
  UNIFIED_MAP_LAYERS_STORAGE_KEY,
  createDebouncedPersistenceController,
  dehydrateLayer,
  dehydrateStoreSnapshot,
  hydrateStoreFromPersisted,
  type StorageAdapter,
} from "../unifiedPersistence.ts";
import { createUnifiedMapLayerStore } from "../unifiedMapLayerStore.ts";
import {
  UNIFIED_ANCHOR_AOI_TOP,
  UNIFIED_ANCHOR_RASTER_TOP,
  UNIFIED_ANCHOR_VECTOR_TOP,
} from "../unifiedTypes.ts";

function createMemoryStorage(initial: Record<string, string> = {}): StorageAdapter & {
  data: Map<string, string>;
  setCalls: number;
  throwQuotaOnce?: boolean;
} {
  const data = new Map<string, string>(Object.entries(initial));
  const adapter = {
    data,
    setCalls: 0,
    throwQuotaOnce: false,
    getItem(key: string): string | null {
      return data.has(key) ? data.get(key)! : null;
    },
    setItem(key: string, value: string): void {
      adapter.setCalls += 1;
      if (adapter.throwQuotaOnce) {
        adapter.throwQuotaOnce = false;
        throw new Error("QuotaExceededError");
      }
      data.set(key, value);
    },
    removeItem(key: string): void {
      data.delete(key);
    },
  };
  return adapter;
}

describe("migration.ts — Legacy Prefix Stripping, Origin Inference & Workspace Migration", () => {
  it("strips single and nested legacy gee: prefixes without breaking empty edge cases", () => {
    assert.equal(stripLegacyGeePrefix("gee:ndvi-1"), "ndvi-1");
    assert.equal(stripLegacyGeePrefix("gee:gee:local-gis:/a.tif"), "local-gis:/a.tif");
    assert.equal(stripLegacyGeePrefix("plain-id"), "plain-id");
    assert.equal(stripLegacyGeePrefix("gee:"), "gee:");
  });

  it("infers all 8 LayerOrigin types accurately and never mislabels non-GEE layers as gee_cloud", () => {
    assert.equal(inferUnifiedLayerOrigin({ id: "aoi", kind: "aoi" }), "aoi_boundary");
    assert.equal(inferUnifiedLayerOrigin({ id: "base-sat", kind: "basemap" }), "xyz_basemap");
    assert.equal(inferUnifiedLayerOrigin({ id: "labels", kind: "place_labels" }), "xyz_basemap");
    assert.equal(inferUnifiedLayerOrigin({ id: "dem-3d", kind: "terrain" }), "xyz_basemap");
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "gee:local-gis:/tmp/hefei.tif",
        sourceKind: "local_raster",
        localPath: "/tmp/hefei.tif",
      }),
      "local_file",
    );
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "gee:geo-vector:buf-5km",
        datasetId: "geo_vector",
        operation: "geo_vector",
        localPath: "/tmp/buf_5km.geojson",
      }),
      "geo_compute",
    );
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "insar-vel:hefei:01",
        sourceKind: "insar_deck",
      }),
      "insar_product",
    );
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "cat-1",
        sourceKind: "catalog_overlay",
        datasetId: "copernicus_dem_glo30",
      }),
      "open_science",
    );
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "fp-s2",
        sourceKind: "catalog_overlay",
        datasetId: "sentinel-2-l2a",
      }),
      "search_footprint",
    );
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "gee:ndvi-2025",
        datasetId: "COPERNICUS/S2_SR_HARMONIZED",
        operation: "index_ndvi",
      }),
      "gee_cloud",
    );

    assert.equal(inferFileFormatFromPath("/data/scene.cog.tif"), "cog");
    assert.equal(inferFileFormatFromPath("/data/dem.tif"), "geotiff");
    assert.equal(inferFileFormatFromPath("/data/roads.shp"), "shapefile");
    assert.equal(inferFileFormatFromPath("/data/area.kml"), "kml");
    assert.equal(inferFileFormatFromPath("/data/area.kmz"), "kmz");
    assert.equal(inferFileFormatFromPath("/data/parcels.gpkg"), "gpkg");
    assert.equal(inferFileFormatFromPath("/data/tiles.pmtiles"), "pmtiles");
  });

  it("migrates legacy mapLayerStore + geeMapLayerStore records, deduplicates gee: collisions in favor of richer record, and normalizes swipe", () => {
    const migrated = migrateLegacyWorkspaceState({
      workspaceId: "manual",
      orderedLayerIds: ["gee:ndvi-1", "ndvi-1", "gee:local-gis:/data/roads.kml", "aoi-main"],
      layersById: {
        // Sparse duplicate with gee: prefix
        "gee:ndvi-1": {
          id: "gee:ndvi-1",
          title: "NDVI Sparse",
          kind: "gee_raster",
          origin: "gee",
          visible: true,
          opacity: 0.7,
        },
        // Richer bare record
        "ndvi-1": {
          id: "ndvi-1",
          title: "NDVI Rich",
          datasetId: "COPERNICUS/S2_SR_HARMONIZED",
          operation: "index_ndvi",
          tileUrlTemplate: "https://tiles.example.com/{z}/{x}/{y}.png",
          bbox: { west: 116.8, south: 31.5, east: 117.6, north: 32.1 },
          visible: true,
          opacity: 0.85,
          visMin: -0.2,
          visMax: 0.8,
          palette: ["#d73027", "#1a9850"],
        },
        "gee:local-gis:/data/roads.kml": {
          id: "gee:local-gis:/data/roads.kml",
          title: "roads.kml",
          sourceKind: "local_vector",
          localPath: "/data/roads.kml",
          vectorGeoJson: { type: "FeatureCollection", features: [] },
          bbox: [116.8, 31.5, 117.6, 32.1],
          visible: true,
          opacity: 0.9,
        },
        "aoi-main": {
          id: "aoi-main",
          kind: "aoi",
          title: "Study Area",
          source: { bbox: { west: 116.8, south: 31.5, east: 117.6, north: 32.1 } },
        },
      },
      groupVisible: { overlay: false, vector: true },
      swipe: {
        enabled: true,
        leftLayerId: "gee:ndvi-1",
        rightLayerId: "ndvi-2",
        positionPct: 35,
      },
      layers: [
        {
          id: "gee:ndvi-2",
          title: "NDVI 2024",
          datasetId: "COPERNICUS/S2_SR_HARMONIZED",
          operation: "index_ndvi",
          tileUrlTemplate: "https://tiles.example.com/2024/{z}/{x}/{y}.png",
          bbox: [116.8, 31.5, 117.6, 32.1],
          visible: true,
          opacity: 0.9,
        },
      ],
    });

    // Zero gee: prefixes remain anywhere
    assert.ok(migrated.orderedLayerIds.every((id) => !id.startsWith("gee:")));
    assert.equal(migrated.layersById["ndvi-1"]?.title, "NDVI Rich");
    assert.equal(migrated.layersById["ndvi-1"]?.origin, "gee_cloud");
    assert.equal(migrated.layersById["ndvi-1"]?.zSlot, UNIFIED_ANCHOR_RASTER_TOP);
    assert.deepEqual(migrated.layersById["ndvi-1"]?.bbox, [116.8, 31.5, 117.6, 32.1]);

    // Local KML classified as local_file in vectors_top
    const localVec = migrated.layersById["local-gis:/data/roads.kml"];
    assert.ok(localVec);
    assert.equal(localVec.origin, "local_file");
    assert.equal(localVec.zSlot, UNIFIED_ANCHOR_VECTOR_TOP);
    assert.equal(localVec.provenance.fileFormat, "kml");

    // AOI sits at top of strata
    assert.equal(migrated.orderedLayerIds[0], "aoi-main");
    assert.equal(migrated.layersById["aoi-main"]?.zSlot, UNIFIED_ANCHOR_AOI_TOP);

    // Group visibility mapped from legacy overlay/vector
    assert.equal(migrated.groupVisible.rasters, false);
    assert.equal(migrated.groupVisible.vectors_top, true);

    // Swipe normalized from positionPct -> splitRatio with bare IDs
    assert.equal(migrated.swipe.active, true);
    assert.equal(migrated.swipe.leftLayerId, "ndvi-1");
    assert.equal(migrated.swipe.rightLayerId, "ndvi-2");
    assert.equal(migrated.swipe.splitRatio, 0.35);
  });
});

describe("unifiedPersistence.ts — Dehydrate, Hydrate, Debounce & Legacy Storage Migration", () => {
  it("strips blob: URLs (marking pending_reattach), oversized GeoJSON (>256 KB), and >500 search footprints", () => {
    const store = createUnifiedMapLayerStore({ storage: null });

    // 1. Local GeoTIFF with ephemeral blob: URL
    const blobLayer = store.upsertLayer("manual", {
      id: "local-dem",
      origin: "local_file",
      renderKind: "cog_image",
      title: "hefei_dem.tif",
      bbox: [116.8, 31.5, 117.6, 32.1],
      provenance: { filePath: "/data/hefei_dem.tif", fileFormat: "geotiff" },
      payload: {
        renderKind: "cog_image",
        imageUrl: "blob:http://localhost:5173/abc-123",
        bounds: [116.8, 31.5, 117.6, 32.1],
      },
      style: { opacity: 0.72, blendMode: "multiply", colormapId: "batlow" },
    });

    // 2. Oversized GeoJSON (>256 KB) backed by local file
    const hugePadding = "x".repeat(MAX_PERSISTED_GEOJSON_BYTES + 2048);
    store.upsertLayer("manual", {
      id: "local-big-vec",
      origin: "local_file",
      renderKind: "geojson_vector",
      title: "big.geojson",
      provenance: { filePath: "/data/big.geojson", fileFormat: "geojson" },
      payload: {
        renderKind: "geojson_vector",
        data: { type: "FeatureCollection", features: [{ type: "Feature", properties: { pad: hugePadding }, geometry: null }] },
      },
    });

    // 3. Ephemeral search_footprint with > 500 features (must be omitted from persisted layers)
    const manyFeatures = Array.from({ length: MAX_PERSISTED_FOOTPRINT_FEATURES + 5 }, (_, idx) => ({
      type: "Feature",
      id: `s-${idx}`,
      properties: {},
      geometry: null,
    }));
    const bigFootprint = store.upsertLayer("manual", {
      id: "fp-big",
      origin: "search_footprint",
      renderKind: "geojson_vector",
      title: "Search Results",
      payload: {
        renderKind: "geojson_vector",
        data: { type: "FeatureCollection", features: manyFeatures },
        featureCount: manyFeatures.length,
      },
    });

    // 4. Small AOI + GEE cloud layer (must persist completely)
    store.upsertLayer("manual", {
      id: "aoi-1",
      origin: "aoi_boundary",
      renderKind: "aoi_outline",
      title: "AOI",
      payload: {
        renderKind: "aoi_outline",
        geojson: { type: "Polygon", coordinates: [[[116, 31], [117, 31], [117, 32], [116, 32], [116, 31]]] },
      },
    });

    assert.equal(dehydrateLayer(bigFootprint), null);
    const dehydratedBlob = dehydrateLayer(blobLayer);
    assert.ok(dehydratedBlob);
    assert.equal(dehydratedBlob.requiresReattach, true);
    assert.equal(
      dehydratedBlob.payload.renderKind === "cog_image" ? dehydratedBlob.payload.imageUrl : "err",
      undefined,
    );

    store.setGroupCollapsed("manual", "rasters", true);
    const persisted = dehydrateStoreSnapshot(store.getSnapshot());
    assert.equal(persisted.schemaVersion, 2);

    const hydrated = hydrateStoreFromPersisted(JSON.parse(JSON.stringify(persisted)));
    assert.ok(hydrated);
    const ws = hydrated.workspaces.manual;
    assert.equal(ws.groupCollapsed.rasters, true);
    assert.equal(ws.layersById["fp-big"], undefined);
    assert.equal(ws.layersById["local-dem"]?.hydrationStatus, "pending_reattach");
    assert.equal(ws.layersById["local-dem"]?.style.opacity, 0.72);
    assert.equal(ws.layersById["local-dem"]?.style.blendMode, "multiply");
    assert.equal(ws.layersById["local-dem"]?.style.colormapId, "batlow");
    assert.equal(ws.layersById["local-big-vec"]?.hydrationStatus, "pending_reattach");
    assert.equal(
      ws.layersById["local-big-vec"]?.payload.renderKind === "geojson_vector"
        ? ws.layersById["local-big-vec"].payload.data
        : "err",
      null,
    );
    assert.equal(ws.layersById["aoi-1"]?.hydrationStatus, "ready");
    assert.ok(
      ws.layersById["aoi-1"]?.payload.renderKind === "aoi_outline" &&
        ws.layersById["aoi-1"].payload.geojson !== null,
    );
  });

  it("debounces persistence writes, flushes cleanly, and recovers from QuotaExceededError", async () => {
    const storage = createMemoryStorage();
    const controller = createDebouncedPersistenceController({
      storage,
      debounceMs: 20,
    });
    const store = createUnifiedMapLayerStore({ storage: null });
    store.upsertLayer("manual", {
      id: "gee-1",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "NDVI",
      pinned: true,
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "https://t/{z}/{x}/{y}.png" },
    });

    // Rapid scheduleSave calls coalesce into a single write
    controller.scheduleSave(store.getSnapshot());
    controller.scheduleSave(store.getSnapshot());
    controller.scheduleSave(store.getSnapshot());
    assert.equal(storage.setCalls, 0);

    await new Promise((resolve) => setTimeout(resolve, 45));
    assert.equal(storage.setCalls, 1);

    // QuotaExceededError fallback retries cleanly without throwing
    storage.throwQuotaOnce = true;
    assert.equal(controller.flush(store.getSnapshot()), true);
    assert.ok(storage.getItem(UNIFIED_MAP_LAYERS_STORAGE_KEY));
    controller.dispose();
  });

  it("migrateLegacyStorage upgrades v1 storage into eostage.unifiedMapLayers.v2 while leaving legacy key intact", () => {
    const legacyKey = DEFAULT_LEGACY_STORAGE_KEYS[0];
    const legacyPayload = JSON.stringify({
      schemaVersion: 1,
      workspaces: {
        manual: {
          orderedLayerIds: ["gee:local-gis:/data/city.tif"],
          layersById: {
            "gee:local-gis:/data/city.tif": {
              id: "gee:local-gis:/data/city.tif",
              title: "city.tif",
              sourceKind: "local_raster",
              localPath: "/data/city.tif",
              bbox: [116, 31, 117, 32],
              visible: true,
              opacity: 0.8,
            },
          },
        },
      },
    });

    const storage = createMemoryStorage({ [legacyKey]: legacyPayload });
    const migrated = migrateLegacyStorage(storage);
    assert.ok(migrated);
    const layer = migrated.workspaces.manual?.layersById["local-gis:/data/city.tif"];
    assert.ok(layer);
    assert.equal(layer.origin, "local_file");

    // v2 key written AND legacy key preserved untouched for safe rollback
    assert.ok(storage.getItem(UNIFIED_MAP_LAYERS_STORAGE_KEY));
    assert.equal(storage.getItem(legacyKey), legacyPayload);
  });

  it("P0-1: guards stripLegacyGeePrefix, migrateLegacyWorkspaceState, and migrateLegacyStorage against malformed/corrupted payloads", () => {
    assert.equal(stripLegacyGeePrefix(null), "");
    assert.equal(stripLegacyGeePrefix(undefined), "");
    assert.equal(stripLegacyGeePrefix(42), "");
    assert.equal(stripLegacyGeePrefix({}), "");

    // Null / non-object workspace input returns clean empty workspace
    const fromNull = migrateLegacyWorkspaceState(null as never);
    assert.equal(fromNull.workspaceId, "manual");
    assert.deepEqual(fromNull.orderedLayerIds, []);

    // Malformed orderedLayerIds, layersById, layers, style, provenance, metadata
    const messy = migrateLegacyWorkspaceState({
      workspaceId: "agent:",
      orderedLayerIds: "not-an-array" as never,
      layersById: {
        bad1: null as never,
        bad2: [] as never,
        valid: {
          id: "gee:local-gis:/data/ok.tif",
          localPath: "/data/ok.tif",
          style: "broken" as never,
          provenance: "broken" as never,
          metadata: "broken" as never,
          referenceLatLon: [Number.NaN, 12] as [number, number],
        },
      },
      layers: [null as never, { id: 123 as never }, { id: "" }],
      groupCollapsed: { rasters: "yes" as never, aoi: true },
    });
    assert.equal(messy.workspaceId, "manual");
    assert.deepEqual(messy.orderedLayerIds, ["local-gis:/data/ok.tif"]);
    assert.equal(messy.layersById["local-gis:/data/ok.tif"]?.style.referenceLatLon, undefined);
    assert.equal(messy.groupCollapsed.rasters, false);
    assert.equal(messy.groupCollapsed.aoi, true);

    // Corrupted first legacy key does not block migration from second legacy key
    const storage = createMemoryStorage({
      [DEFAULT_LEGACY_STORAGE_KEYS[0]]: JSON.stringify({ workspaces: { broken: null } }),
      [DEFAULT_LEGACY_STORAGE_KEYS[1]]: JSON.stringify({
        workspaces: {
          "  agent:sess-2  ": {
            orderedLayerIds: ["gee:local-gis:/data/ok.tif"],
            layersById: {
              "gee:local-gis:/data/ok.tif": {
                id: "gee:local-gis:/data/ok.tif",
                localPath: "/data/ok.tif",
              },
            },
          },
        },
      }),
    });
    const migrated = migrateLegacyStorage(storage);
    assert.ok(migrated);
    assert.ok(migrated.workspaces["agent:sess-2"]?.layersById["local-gis:/data/ok.tif"]);
  });

  it("P1-1: accurately infers InSAR, GeoCompute, Open Science/NTAD/DOIs, footprints, non-GEE fallbacks, and local:pmtiles", () => {
    // InSAR variants
    assert.equal(
      inferUnifiedLayerOrigin({ id: "remote-hpc-01", localPath: "/tmp/out.tif" }),
      "insar_product",
    );
    assert.equal(
      inferUnifiedLayerOrigin({ id: "vel-1", insarProjectId: "proj-mx", localPath: "/tmp/v.tif" }),
      "insar_product",
    );
    assert.equal(
      inferUnifiedLayerOrigin({ id: "ts-1", mintpyWorkspaceDir: "/tmp/mintpy", localPath: "/tmp/v.h5" }),
      "insar_product",
    );
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "unw-1",
        metadata: { legacyOperation: "hyp3_dinsar" },
        localPath: "/tmp/phase.unw",
      }),
      "insar_product",
    );

    // GeoCompute variants
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "code-runner:plot-1",
        localPath: "/tmp/plot.tif",
      }),
      "geo_compute",
    );
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "script-out-1",
        metadata: { legacyOperation: "python_script_ndvi", legacySourceKind: "geo_compute" },
      }),
      "geo_compute",
    );

    // Open Science / Open Geodata / ArcGIS / NTAD / Phase 2 DOIs / paths
    assert.equal(inferUnifiedLayerOrigin({ id: "os-arcgis:roads" }), "open_science");
    assert.equal(inferUnifiedLayerOrigin({ id: "arcgis:parcels" }), "open_science");
    assert.equal(inferUnifiedLayerOrigin({ id: "ntad_rail" }), "open_science");
    assert.equal(
      inferUnifiedLayerOrigin({ id: "layer-1", metadata: { source: "arcgis_feature" } }),
      "open_science",
    );
    assert.equal(
      inferUnifiedLayerOrigin({ id: "layer-2", datasetId: "opera_disp_s1" }),
      "open_science",
    );
    assert.equal(
      inferUnifiedLayerOrigin({ id: "layer-3", datasetId: "nasa_black_marble" }),
      "open_science",
    );
    assert.equal(
      inferUnifiedLayerOrigin({ id: "layer-4", datasetId: "bhoonidhi_eos04_sm" }),
      "open_science",
    );
    assert.equal(
      inferUnifiedLayerOrigin({ id: "layer-5", datasetId: "10.5281/zenodo.123456" }),
      "open_science",
    );
    assert.equal(
      inferUnifiedLayerOrigin({ id: "layer-6", metadata: { provider: "figshare" } }),
      "open_science",
    );
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "layer-7",
        localPath: "/data/downloads/open_science/faults.geojson",
      }),
      "open_science",
    );
    // gee_catalog must remain gee_cloud, NOT open_science
    assert.equal(
      inferUnifiedLayerOrigin({ id: "gee-cat-1", datasetId: "gee_catalog" }),
      "gee_cloud",
    );

    // Legacy preview / agent_synced / tile-coverage-extent / workbench / external -> non-GEE
    assert.equal(inferUnifiedLayerOrigin({ id: "prev-1", kind: "preview" }), "search_footprint");
    assert.equal(inferUnifiedLayerOrigin({ id: "ag-1", kind: "agent_synced" }), "search_footprint");
    assert.equal(inferUnifiedLayerOrigin({ id: "xyz:tile-coverage-extent" }), "search_footprint");
    assert.equal(inferUnifiedLayerOrigin({ id: "wb-1", origin: "workbench" }), "local_file");
    assert.equal(inferUnifiedLayerOrigin({ id: "ext-1", origin: "external" }), "open_science");
    assert.equal(inferUnifiedLayerOrigin({ id: "unknown-1" }), "local_file");

    // Genuine GEE tile URL -> gee_cloud
    const geeHost = ["earthengine", "googleapis", "com"].join(".");
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "gee-1",
        tileUrlTemplate: `${geeHost}/v1/projects/x/maps/y/tiles/{z}/{x}/{y}`,
      }),
      "gee_cloud",
    );

    // local:pmtiles with subtitle path -> pmtiles_vector at vector-top with provenance.filePath
    const wsPm = migrateLegacyWorkspaceState({
      workspaceId: "manual",
      layers: [
        {
          id: "local:pmtiles",
          title: "Buildings",
          subtitle: "/data/buildings.pmtiles",
        },
      ],
    });
    const pm = wsPm.layersById["local:pmtiles"];
    assert.ok(pm);
    assert.equal(pm.origin, "local_file");
    assert.equal(pm.renderKind, "pmtiles_vector");
    assert.equal(pm.zSlot, UNIFIED_ANCHOR_VECTOR_TOP);
    assert.equal(pm.provenance.filePath, "/data/buildings.pmtiles");
  });

  it("P1-2 & P2-1: enforces swipeEligible, locked AOI/basemap, renderKind===payload.renderKind, and workspace key normalization on hydrate", () => {
    const rawPersisted = {
      schemaVersion: 2,
      savedAt: Date.now(),
      workspaces: {
        "agent:": {
          orderedLayerIds: ["aoi-1", "base-1", "vec-1", "ras-1"],
          layers: [
            {
              id: "aoi-1",
              origin: "aoi_boundary",
              renderKind: "aoi_outline",
              groupId: "rasters", // tampered
              zSlot: UNIFIED_ANCHOR_RASTER_TOP, // tampered
              title: "AOI",
              pinned: false,
              swipeEligible: false,
              style: { visible: true, opacity: 1, blendMode: "normal", fillOpacity: 0.7 },
              provenance: {},
              payload: { renderKind: "aoi_outline", geojson: null },
              createdAt: 1,
              updatedAt: 1,
            },
            {
              id: "base-1",
              origin: "xyz_basemap",
              renderKind: "xyz_tile",
              groupId: "vectors_top", // tampered
              zSlot: UNIFIED_ANCHOR_VECTOR_TOP, // tampered
              title: "Satellite",
              pinned: false,
              swipeEligible: false,
              style: { visible: true, opacity: 1, blendMode: "normal" },
              provenance: {},
              payload: { renderKind: "xyz_tile", tileUrlTemplate: "/base/{z}/{x}/{y}.png" },
              createdAt: 1,
              updatedAt: 1,
            },
            {
              id: "vec-1",
              origin: "local_file",
              renderKind: "cog_image", // mismatches payload.renderKind
              groupId: "vectors_top",
              zSlot: UNIFIED_ANCHOR_VECTOR_TOP,
              title: "Vec",
              pinned: false,
              removable: true,
              reorderable: true,
              swipeEligible: false,
              style: { visible: true, opacity: 1, blendMode: "normal" },
              provenance: {},
              payload: { renderKind: "geojson_vector", data: null },
              createdAt: 1,
              updatedAt: 1,
            },
            {
              id: "ras-1",
              origin: "gee_cloud",
              renderKind: "xyz_tile",
              groupId: "rasters",
              zSlot: UNIFIED_ANCHOR_RASTER_TOP,
              title: "Ras",
              pinned: false,
              removable: true,
              reorderable: true,
              swipeEligible: true,
              style: { visible: true, opacity: 1, blendMode: "normal" },
              provenance: {},
              payload: { renderKind: "xyz_tile", tileUrlTemplate: "/tiles/{z}/{x}/{y}.png" },
              createdAt: 1,
              updatedAt: 1,
            },
          ],
          groupVisible: { rasters: "bad" as never, aoi: false },
          groupCollapsed: { rasters: 123 as never, basemap: true },
          swipe: { active: true, leftLayerId: "vec-1", rightLayerId: "ras-1", splitRatio: 0.5 },
        },
      },
    };

    const hydrated = hydrateStoreFromPersisted(rawPersisted);
    assert.ok(hydrated);
    const ws = hydrated.workspaces.manual;
    assert.ok(ws);
    assert.equal(ws.layersById["aoi-1"]?.zSlot, UNIFIED_ANCHOR_AOI_TOP);
    assert.equal(ws.layersById["aoi-1"]?.groupId, "aoi");
    assert.equal(ws.layersById["aoi-1"]?.style.fillOpacity, 0);
    assert.equal(ws.layersById["aoi-1"]?.removable, false);
    assert.equal(ws.layersById["base-1"]?.groupId, "basemap");
    assert.equal(ws.layersById["base-1"]?.removable, false);
    assert.equal(ws.layersById["base-1"]?.reorderable, false);
    assert.equal(ws.layersById["vec-1"]?.renderKind, "geojson_vector");
    assert.equal(ws.swipe.active, false);
    assert.equal(ws.swipe.leftLayerId, null);
    assert.equal(ws.groupVisible.rasters, true);
    assert.equal(ws.groupVisible.aoi, false);
    assert.equal(ws.groupCollapsed.rasters, false);
    assert.equal(ws.groupCollapsed.basemap, true);
  });

  it("P1-3: strips oversized/redundant data: URLs & metadata blobs, drops oldest unpinned incrementally, and recovers via emergency pinned tier", () => {
    const store = createUnifiedMapLayerStore({ storage: null });
    const dataPrefix = ["data", "image/png;base64,"].join(":");
    const bigDataUrl = `${dataPrefix}${"A".repeat(40 * 1024)}`;
    const smallDataUrl = `${dataPrefix}iVBORw0KGgo=`;

    // File-backed cog_image with small data: URL -> stripped + requiresReattach
    const fileBacked = store.upsertLayer("manual", {
      id: "file-data-url",
      origin: "local_file",
      renderKind: "cog_image",
      title: "File Backed",
      provenance: { filePath: "/data/a.tif" },
      payload: { renderKind: "cog_image", imageUrl: smallDataUrl, bounds: [0, 0, 1, 1] },
      metadata: {
        keep: "small",
        hugeBlob: "Z".repeat(40 * 1024),
        legacyPreviewDataUrl: smallDataUrl,
      },
    });
    const deh = dehydrateLayer(fileBacked);
    assert.ok(deh);
    assert.equal(deh.requiresReattach, true);
    assert.equal(deh.payload.renderKind === "cog_image" ? deh.payload.imageUrl : "err", undefined);
    assert.equal(deh.metadata?.keep, "small");
    assert.equal(deh.metadata?.hugeBlob, undefined);
    assert.equal(deh.metadata?.legacyPreviewDataUrl, undefined);

    // Non-file-backed oversized data: URL (>32KB) -> stripped
    const memBig = store.upsertLayer("manual", {
      id: "mem-big-data",
      origin: "geo_compute",
      renderKind: "cog_image",
      title: "Memory Big",
      payload: { renderKind: "cog_image", imageUrl: bigDataUrl, bounds: [0, 0, 1, 1] },
    });
    const dehBig = dehydrateLayer(memBig);
    assert.ok(dehBig);
    assert.equal(dehBig.payload.renderKind === "cog_image" ? dehBig.payload.imageUrl : "err", undefined);

    // Incremental oldest-first eviction + emergency pinned tier under tight UTF-8 byte budget
    const tightStore = createUnifiedMapLayerStore({ storage: null });
    tightStore.upsertLayer("manual", {
      id: "pinned-vec",
      origin: "local_file",
      renderKind: "geojson_vector",
      title: "Pinned",
      pinned: true,
      createdAt: 100,
      provenance: { filePath: "/data/pinned.geojson" },
      payload: {
        renderKind: "geojson_vector",
        data: { type: "FeatureCollection", features: [{ type: "Feature", properties: { label: "地图数据".repeat(400) }, geometry: null }] },
      },
      metadata: { note: "extra".repeat(300) },
    });
    tightStore.upsertLayer("manual", {
      id: "unpinned-old",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "Old",
      pinned: false,
      createdAt: 200,
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "/old/{z}/{x}/{y}.png" },
    });
    tightStore.upsertLayer("manual", {
      id: "unpinned-new",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "New",
      pinned: false,
      createdAt: 500,
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "/new/{z}/{x}/{y}.png" },
    });

    const storage = createMemoryStorage();
    const ctrl = createDebouncedPersistenceController({
      storage,
      debounceMs: 0,
      maxBytes: 1200,
    });
    assert.equal(ctrl.flush(tightStore.getSnapshot()), true);
    const saved = JSON.parse(storage.getItem(UNIFIED_MAP_LAYERS_STORAGE_KEY)!);
    const savedLayers = saved.workspaces.manual.layers as Array<{ id: string; payload: { data?: unknown }; metadata?: unknown }>;
    // Pinned layer survived, with heavy geojson & metadata stripped in emergency tier
    const pinnedSaved = savedLayers.find((l) => l.id === "pinned-vec");
    assert.ok(pinnedSaved);
    assert.equal(pinnedSaved.payload.data, null);
    assert.equal(pinnedSaved.metadata, undefined);
    // Oldest unpinned layer dropped before newest
    assert.equal(savedLayers.some((l) => l.id === "unpinned-old"), false);
  });

  it("preserves pinned: true across duplicate collision when richer unpinned record is absorbed before poorer pinned gee: duplicate", () => {
    const migrated = migrateLegacyWorkspaceState({
      workspaceId: "manual",
      orderedLayerIds: ["ndvi-1", "gee:ndvi-1"],
      layersById: {
        // Richer unpinned record absorbed first
        "ndvi-1": {
          id: "ndvi-1",
          title: "NDVI Rich",
          datasetId: "COPERNICUS/S2_SR_HARMONIZED",
          operation: "index_ndvi",
          tileUrlTemplate: "/tiles/rich/{z}/{x}/{y}.png",
          bbox: [116.8, 31.5, 117.6, 32.1],
          pinned: false,
          visMin: -0.2,
          visMax: 0.8,
          palette: ["#d73027", "#1a9850"],
        },
        // Poorer pinned gee: duplicate absorbed second
        "gee:ndvi-1": {
          id: "gee:ndvi-1",
          title: "NDVI Sparse Pinned",
          kind: "gee_raster",
          origin: "gee",
          pinned: true,
        },
      },
    });

    const winner = migrated.layersById["ndvi-1"];
    assert.ok(winner);
    assert.equal(winner.title, "NDVI Rich");
    assert.equal(winner.pinned, true);
    assert.equal(
      winner.payload.renderKind === "xyz_tile" ? winner.payload.tileUrlTemplate : "",
      "/tiles/rich/{z}/{x}/{y}.png",
    );
  });

  it("P0-1: guards unhydrated production store against clobbering localStorage until hydrateFromStorage runs", () => {
    const storage = createMemoryStorage();
    const writer = createUnifiedMapLayerStore({ storage, debounceMs: 0, autoHydrate: false });
    writer.upsertLayer("manual", {
      id: "persisted-geotiff",
      origin: "local_file",
      renderKind: "cog_image",
      title: "Saved DEM",
      provenance: { filePath: "/data/dem.tif" },
      payload: { renderKind: "cog_image", bounds: [10, 20, 11, 21] },
    });
    const rawBefore = storage.getItem(UNIFIED_MAP_LAYERS_STORAGE_KEY);
    assert.ok(rawBefore && rawBefore.includes("persisted-geotiff"));

    const guarded = createUnifiedMapLayerStore({
      storage,
      debounceMs: 0,
      autoHydrate: false,
      deferPersistenceUntilHydrated: true,
    });
    // Pre-hydration write (e.g. mount-time derived layer upsert) must NOT clobber storage.
    guarded.upsertLayer("manual", {
      id: "pre-hydrate-layer",
      origin: "local_file",
      renderKind: "cog_image",
      title: "Transient",
      payload: { renderKind: "cog_image", bounds: [0, 0, 1, 1] },
    });
    assert.equal(guarded.flushPersistence(), false);
    assert.equal(storage.getItem(UNIFIED_MAP_LAYERS_STORAGE_KEY), rawBefore);

    // Once hydrated, persisted layer loads and subsequent writes persist cleanly.
    assert.equal(guarded.hydrateFromStorage(), true);
    assert.ok(guarded.getWorkspaceSnapshot("manual").layersById["persisted-geotiff"]);
    assert.equal(guarded.getWorkspaceSnapshot("manual").layersById["pre-hydrate-layer"], undefined);

    guarded.upsertLayer("manual", {
      id: "post-hydrate-layer",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "After Hydrate",
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "https://example.com/{z}/{x}/{y}.png" },
    });
    const rawAfter = storage.getItem(UNIFIED_MAP_LAYERS_STORAGE_KEY) ?? "";
    assert.ok(rawAfter.includes("persisted-geotiff"));
    assert.ok(rawAfter.includes("post-hydrate-layer"));
  });

  it("P0-1: migrateLegacyStorage merges and deduplicates ALL legacy storage buckets without dropping later keys", () => {
    const storage = createMemoryStorage();
    storage.setItem(
      "eostage.mapLayers.v1",
      JSON.stringify({
        workspaces: {
          manual: {
            layers: [
              { id: "shared-id", title: "From Primary Bucket", kind: "local_raster", origin: "local_file", localPath: "/a.tif", bbox: [10, 20, 11, 21] },
              { id: "only-in-v1", title: "Primary Only", kind: "local_raster", origin: "local_file", localPath: "/b.tif" },
            ],
          },
        },
      }),
    );
    storage.setItem(
      "eostage.geeMapLayers.v1",
      JSON.stringify({
        workspaces: {
          manual: {
            layers: [
              { id: "gee:shared-id", title: "From Secondary Bucket", kind: "gee_raster", origin: "gee_cloud", tileUrlTemplate: "https://earthengine.googleapis.com/v1/x/{z}/{x}/{y}" },
              { id: "gee:only-in-gee", title: "GEE Only", kind: "gee_raster", origin: "gee_cloud", tileUrlTemplate: "https://earthengine.googleapis.com/v1/y/{z}/{x}/{y}" },
            ],
          },
          "agent:sess-2": {
            layers: [
              { id: "gee:agent-layer", title: "Agent GEE", kind: "gee_raster", origin: "gee_cloud", tileUrlTemplate: "https://earthengine.googleapis.com/v1/z/{z}/{x}/{y}" },
            ],
          },
        },
      }),
    );

    const migrated = migrateLegacyStorage(storage);
    assert.ok(migrated);
    const manual = migrated.workspaces["manual"];
    assert.ok(manual);
    assert.equal(manual.layersById["shared-id"]?.title, "From Primary Bucket");
    assert.ok(manual.layersById["only-in-v1"]);
    assert.ok(manual.layersById["only-in-gee"]);
    assert.equal(manual.layersById["only-in-gee"]?.origin, "gee_cloud");
    assert.ok(migrated.workspaces["agent:sess-2"]?.layersById["agent-layer"]);
  });

  it("P0-1: migrates GEE Code Runner records with script filePath and genuine EE tile URL as gee_cloud", () => {
    const geeHost = ["earthengine", "googleapis", "com"].join(".");
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "code-runner:ee-ndvi-1",
        operation: "python_script_gee_ndvi",
        provenance: { filePath: "/workspace/scripts/ndvi.py" },
        tileUrlTemplate: `https://${geeHost}/v1/projects/demo/maps/abc/tiles/{z}/{x}/{y}`,
      } as never),
      "gee_cloud",
    );
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "ee-tile-with-script",
        localPath: "/workspace/scripts/run.py",
        tileUrlTemplate: `https://${geeHost}/v1/projects/demo/maps/xyz/tiles/{z}/{x}/{y}`,
      }),
      "gee_cloud",
    );
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "code-runner:local-dem-1",
        operation: "python_script_slope",
        localPath: "/workspace/outputs/slope.tif",
      }),
      "geo_compute",
    );
  });

  it("P1-B: dehydrateStoreSnapshot and hydrateWorkspaceFromPersisted exclude ephemeral, derived, transient, and system layers", () => {
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("manual", {
      id: "user-layer",
      origin: "local_file",
      renderKind: "cog_image",
      title: "User GeoTIFF",
      provenance: { filePath: "/data/user.tif" },
      payload: { renderKind: "cog_image", bounds: [0, 0, 1, 1] },
    });
    store.upsertLayer("manual", {
      id: "derived-aoi",
      origin: "aoi_boundary",
      renderKind: "aoi_outline",
      title: "AOI",
      metadata: { derivedByWorkbenchMap: true, ephemeral: true },
      payload: { renderKind: "aoi_outline", geojson: null, bbox: [0, 0, 1, 1] },
    });
    store.upsertLayer("manual", {
      id: "transient:admin-boundary-preview",
      origin: "aoi_boundary",
      renderKind: "geojson_vector",
      title: "Admin Preview",
      payload: { renderKind: "geojson_vector", data: null },
    });
    store.upsertLayer("manual", {
      id: "system:terrain",
      origin: "xyz_basemap",
      renderKind: "terrain_dem",
      title: "Terrain",
      payload: { renderKind: "terrain_dem", demUrlTemplate: "" },
    });

    const dehydrated = dehydrateStoreSnapshot(store.getSnapshot());
    const ids = dehydrated.workspaces["manual"]?.orderedLayerIds ?? [];
    assert.deepEqual(ids, ["user-layer"]);
  });

  it("R2b P0-1: both main.tsx and tauriMain.tsx hydrate unifiedMapLayerStore before React render", () => {
    for (const relPath of ["../../../main.tsx", "../../../tauriMain.tsx"]) {
      const src = readFileSync(new URL(relPath, import.meta.url), "utf8");
      const hydrateIdx = src.indexOf("unifiedMapLayerStore.hydrateFromStorage()");
      const renderIdx = src.indexOf("ReactDOM.createRoot(");
      assert.ok(hydrateIdx >= 0, `${relPath} must call unifiedMapLayerStore.hydrateFromStorage()`);
      assert.ok(renderIdx >= 0, `${relPath} must call ReactDOM.createRoot(`);
      assert.ok(
        hydrateIdx < renderIdx,
        `${relPath} must hydrate unifiedMapLayerStore strictly before first render`,
      );
    }
  });

  it("R2b P1-1: cross-bucket migration uses richness/pinned merge and classifies GEE Code Runner vs local borrow-shell accurately", () => {
    // (a) Cross-bucket duplicate: bucket 1 is empty/unpinned stub, bucket 2 has tile URL + pinned: true
    const storage = createMemoryStorage();
    storage.setItem(
      "eostage.mapLayers.v1",
      JSON.stringify({
        workspaces: {
          manual: {
            layers: [
              { id: "ndvi-dup", title: "Empty Stub", kind: "gee_raster", origin: "gee", pinned: false },
            ],
          },
        },
      }),
    );
    storage.setItem(
      "eostage.geeMapLayers.v1",
      JSON.stringify({
        workspaces: {
          manual: {
            layers: [
              {
                id: "gee:ndvi-dup",
                title: "Rich Pinned NDVI",
                kind: "gee_raster",
                origin: "gee_cloud",
                pinned: true,
                tileUrlTemplate: "https://earthengine.googleapis.com/v1/p/m/tiles/{z}/{x}/{y}",
                bbox: [110, 30, 111, 31],
              },
            ],
          },
        },
      }),
    );
    const migrated = migrateLegacyStorage(storage);
    const winner = migrated?.workspaces["manual"]?.layersById["ndvi-dup"];
    assert.ok(winner);
    assert.equal(winner.title, "Rich Pinned NDVI");
    assert.equal(winner.pinned, true);
    assert.equal(winner.origin, "gee_cloud");
    assert.equal(
      winner.payload.renderKind === "xyz_tile" ? winner.payload.tileUrlTemplate : "",
      "https://earthengine.googleapis.com/v1/p/m/tiles/{z}/{x}/{y}",
    );

    // (b) GEE Code Runner record without EE tile URL -> gee_cloud
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "code-runner:gee-script-1",
        origin: "gee",
        operation: "python_script_gee_ndvi",
        provenance: { filePath: "/scripts/ndvi.py" },
      } as never),
      "gee_cloud",
    );
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "code-runner:gee-meta-1",
        metadata: { runner: "gee" },
        localPath: "/scripts/export.py",
      }),
      "gee_cloud",
    );

    // (c) Sparse legacy local borrow-shell with localPath and weak gee tag only -> local_file
    assert.equal(
      inferUnifiedLayerOrigin({
        id: "legacy-dem-1",
        kind: "gee_raster",
        origin: "gee",
        provenance: { localPath: "/data/foo.tif" },
      } as never),
      "local_file",
    );
  });

  it("R2b P1-2: strips unflagged legacy reserved ephemeral IDs during hydrate and migrateLegacyStorage", () => {
    const reserved = [
      "aoi:active",
      "workbench:scene-footprints",
      "geodata:active",
      "local:pmtiles",
      "xyz:tile-coverage-extent",
      "multisource-overlay:batch-1",
      "agent:extra-1",
      "preview:scene-123",
      "transient:insar-markers",
      "system:terrain",
    ];

    const v2Payload = {
      schemaVersion: 2,
      savedAt: Date.now(),
      workspaces: {
        manual: {
          orderedLayerIds: [...reserved, "real-user-layer"],
          layers: [
            ...reserved.map((id) => ({
              id,
              origin: "local_file",
              renderKind: "cog_image",
              groupId: "rasters",
              zSlot: "eostage-anchor-raster-top",
              title: id,
              pinned: false,
              removable: true,
              reorderable: true,
              swipeEligible: false,
              style: { visible: true, opacity: 1, blendMode: "normal" },
              provenance: {},
              payload: { renderKind: "cog_image", bounds: [0, 0, 1, 1] },
              createdAt: 1,
              updatedAt: 1,
            })),
            {
              id: "real-user-layer",
              origin: "local_file",
              renderKind: "cog_image",
              groupId: "rasters",
              zSlot: "eostage-anchor-raster-top",
              title: "Real DEM",
              pinned: true,
              removable: true,
              reorderable: true,
              swipeEligible: true,
              style: { visible: true, opacity: 1, blendMode: "normal" },
              provenance: { filePath: "/data/real.tif" },
              payload: { renderKind: "cog_image", bounds: [0, 0, 1, 1] },
              createdAt: 1,
              updatedAt: 1,
            },
          ],
        },
      },
    };
    const hydrated = hydrateStoreFromPersisted(v2Payload);
    assert.deepEqual(hydrated?.workspaces["manual"]?.orderedLayerIds, ["real-user-layer"]);

    const storage = createMemoryStorage();
    storage.setItem(
      "eostage.mapLayers.v1",
      JSON.stringify({
        workspaces: {
          manual: {
            layers: [
              ...reserved.map((id) => ({ id, title: id, kind: "local_raster", origin: "local_file" })),
              { id: "real-v1-layer", title: "Real V1", kind: "local_raster", origin: "local_file", localPath: "/data/v1.tif" },
            ],
          },
        },
      }),
    );
    const migrated = migrateLegacyStorage(storage);
    assert.deepEqual(migrated?.workspaces["manual"]?.orderedLayerIds, ["real-v1-layer"]);

    // Verify unflagged legacy preview:scene-123 is also stripped in copyWorkspaceTo & migrateWorkspace
    const store = createUnifiedMapLayerStore({ storage: null, autoHydrate: false });
    store.upsertLayer("agent:draft", {
      id: "preview:scene-123",
      origin: "search_footprint",
      renderKind: "cog_image",
      title: "Legacy Quicklook Preview",
      payload: { renderKind: "cog_image", imageUrl: "https://example.test/ql.png", bounds: [0, 0, 1, 1] },
    });
    store.upsertLayer("agent:draft", {
      id: "durable-user-layer",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "Durable NDVI",
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "https://example.test/{z}/{x}/{y}.png" },
    });
    assert.equal(store.copyWorkspaceTo("agent:draft", "manual"), 1);
    assert.deepEqual(store.getWorkspaceSnapshot("manual").orderedLayerIds, ["durable-user-layer"]);
    assert.equal(store.migrateWorkspace("agent:draft", "agent:sess-preview-test"), true);
    assert.deepEqual(
      store.getWorkspaceSnapshot("agent:sess-preview-test").orderedLayerIds,
      ["durable-user-layer"],
    );
  });
});
