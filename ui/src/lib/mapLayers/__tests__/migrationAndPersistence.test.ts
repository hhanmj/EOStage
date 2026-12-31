import { describe, it } from "node:test";
import assert from "node:assert/strict";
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
});
