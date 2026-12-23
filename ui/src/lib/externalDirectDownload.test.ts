import assert from "node:assert/strict";
import test from "node:test";

import {
  buildOpenGeodataDownloadBatchRequest,
  canUseExternalDirectBatch,
} from "./externalDirectDownload.ts";
import {
  createTauriDesktopShellBridge,
  type TauriBridgeDependencies,
} from "./desktopShellBridgeTauri.ts";

const SAMPLE_DATASET_MAP: Record<string, string> = {
  "science.aws.sentinel-1-grd.v1": "aws_sentinel1_grd",
  "science.mpc.sentinel-1-rtc.v1": "mpc_s1_rtc",
  "science.noaa.aws-weather.v1": "noaa_aws_weather",
  "science.overture.maps.v1": "overture_maps",
  "science.gee.catalog.v1": "gee_catalog",
  "science.dlr.enmap.l2a.v1": "dlr_enmap",
};

test("canUseExternalDirectBatch enables non-GEE, non-search-only open_geodata sources", () => {
  assert.equal(canUseExternalDirectBatch("science.aws.sentinel-1-grd.v1", SAMPLE_DATASET_MAP), true);
  assert.equal(canUseExternalDirectBatch("science.mpc.sentinel-1-rtc.v1", SAMPLE_DATASET_MAP), true);
  assert.equal(canUseExternalDirectBatch("science.noaa.aws-weather.v1", SAMPLE_DATASET_MAP), true);
  assert.equal(canUseExternalDirectBatch("science.overture.maps.v1", SAMPLE_DATASET_MAP), true);
  assert.equal(canUseExternalDirectBatch("science.gee.catalog.v1", SAMPLE_DATASET_MAP), false);
  assert.equal(canUseExternalDirectBatch("science.dlr.enmap.l2a.v1", SAMPLE_DATASET_MAP), false);
  assert.equal(canUseExternalDirectBatch("sar.sentinel1.asf", SAMPLE_DATASET_MAP), false);
});

test("buildOpenGeodataDownloadBatchRequest packages multi-scene AWS Sentinel-1 GRD into 1 batch task", () => {
  const scenes = new Map([
    [
      "S1A_IW_GRDH_1SDV_20250101T100000_001",
      {
        scene_id: "S1A_IW_GRDH_1SDV_20250101T100000_001",
        title: "S1A_IW_GRDH_1SDV_20250101T100000_001.tiff",
        size_bytes: 746_271_539,
        acquisition_datetime: "2025-01-01T10:00:00Z",
      },
    ],
    [
      "S1A_IW_GRDH_1SDV_20250113T100000_002",
      {
        scene_id: "S1A_IW_GRDH_1SDV_20250113T100000_002",
        size_bytes: 682_100_000,
        acquisition_datetime: "2025-01-13T10:00:00Z",
      },
    ],
  ]);

  const batch = buildOpenGeodataDownloadBatchRequest({
    resourceId: "science.aws.sentinel-1-grd.v1",
    dataset: "aws_sentinel1_grd",
    targetIds: [
      "S1A_IW_GRDH_1SDV_20250101T100000_001",
      "S1A_IW_GRDH_1SDV_20250113T100000_002",
    ],
    outputRoot: "/tmp/eostage/aws-grd",
    aoi: { west: 116.0, south: 39.5, east: 117.0, north: 40.5 },
    startDate: "2025-01-01",
    endDate: "2025-01-31",
    toolOptions: { openGeodataSubProduct: "vv" },
    sceneLookup: (id) => scenes.get(id),
  });

  assert.equal(batch.dataset, "aws_sentinel1_grd");
  assert.equal(batch.output_root, "/tmp/eostage/aws-grd");
  assert.deepEqual(batch.bbox, [116.0, 39.5, 117.0, 40.5]);
  assert.equal(batch.items.length, 2);

  const [first, second] = batch.items;
  assert.equal(first.item_id, "S1A_IW_GRDH_1SDV_20250101T100000_001");
  assert.equal(first.display_name, "S1A_IW_GRDH_1SDV_20250101T100000_001.tiff");
  assert.equal(first.estimated_bytes, 746_271_539);
  assert.equal(first.acquisition_datetime, "2025-01-01T10:00:00Z");
  assert.equal(first.request.dataset, "aws_sentinel1_grd");
  assert.equal(first.request.tool_name, "download");
  assert.equal(first.request.osm_tag, "S1A_IW_GRDH_1SDV_20250101T100000_001");
  assert.equal(first.request.keyword, "2025-01-01..2025-01-31|vv|download");
  assert.equal(first.request.output_path, "/tmp/eostage/aws-grd");

  assert.equal(second.item_id, "S1A_IW_GRDH_1SDV_20250113T100000_002");
  assert.equal(second.estimated_bytes, 682_100_000);
  assert.equal(second.request.tool_name, "download");
});

test("buildOpenGeodataDownloadBatchRequest preserves MPC Sentinel-1 RTC composite row identity", () => {
  const batch = buildOpenGeodataDownloadBatchRequest({
    resourceId: "science.mpc.sentinel-1-rtc.v1",
    dataset: "mpc_s1_rtc",
    targetIds: ["mpc-rtc::S1A_IW_GRDH_1SDV_20250201_RTC"],
    outputRoot: "/tmp/eostage/mpc-rtc",
    aoi: { west: 120.0, south: 30.0, east: 121.0, north: 31.0 },
    startDate: "2025-02-01",
    endDate: "2025-02-28",
    orbitDirection: "descending",
    toolOptions: {
      openGeodataSubProduct: "VH",
      mpcS1RtcPlatform: "sentinel-1a",
      derivedSarTrack: "69",
    },
    datasetAliases: { "mpc-rtc::S1A_IW_GRDH_1SDV_20250201_RTC": "sentinel-1-rtc" },
    rawItemIds: { "mpc-rtc::S1A_IW_GRDH_1SDV_20250201_RTC": "S1A_IW_GRDH_1SDV_20250201_RTC" },
  });

  assert.equal(batch.dataset, "mpc_s1_rtc");
  assert.equal(batch.items.length, 1);
  const [item] = batch.items;
  assert.equal(item.request.code, "sentinel-1-rtc");
  assert.equal(item.request.osm_tag, "S1A_IW_GRDH_1SDV_20250201_RTC");
  assert.equal(item.request.tool_name, "download");
  assert.equal(
    item.request.keyword,
    "2025-02-01..2025-02-28|pol:VH|DESCENDING|track:69|platform:sentinel-1a|download",
  );
});

test("openGeodataSubmitDownloadBatch wraps payload inside { request } for Tauri IPC", async () => {
  const recorded: Array<{ cmd: string; args: unknown }> = [];
  const deps: TauriBridgeDependencies = {
    invoke: async <T = unknown>(cmd: string, args?: unknown) => {
      recorded.push({ cmd, args });
      return { ok: true, queued: true, task_id: "geodata-aws_sentinel1_grd-test" } as T;
    },
    getCurrentWindow: () => ({
      minimize: async () => undefined,
      toggleMaximize: async () => undefined,
      close: async () => undefined,
      innerSize: async () => ({ width: 100, height: 100 }),
      startResizeDragging: async () => undefined,
    }),
    open: async () => null,
  };

  const bridge = createTauriDesktopShellBridge(deps, "tauri://localhost/", false);
  const payload = buildOpenGeodataDownloadBatchRequest({
    resourceId: "science.aws.sentinel-1-grd.v1",
    dataset: "aws_sentinel1_grd",
    targetIds: ["S1A_TEST_SCENE"],
    outputRoot: "/tmp/out",
    aoi: { west: 0, south: 0, east: 1, north: 1 },
    startDate: "2025-01-01",
    endDate: "2025-01-02",
  });

  const res = await bridge.application!.openGeodataSubmitDownloadBatch!(payload);
  assert.equal(res.ok, true);
  assert.equal(res.queued, true);
  assert.equal(recorded.length, 1);
  assert.equal(recorded[0].cmd, "application_open_geodata_submit_download_batch");
  assert.deepEqual(recorded[0].args, { request: payload });
});

test("buildOpenGeodataDownloadBatchRequest reads file_size_remote and file_name from SceneRow hints", () => {
  const payload = buildOpenGeodataDownloadBatchRequest({
    resourceId: "science.aws.sentinel-1-grd.v1",
    dataset: "aws_sentinel1_grd",
    targetIds: ["S1A_GRD_REMOTE_SIZE", "S1A_GRD_NATIVE_SIZE"],
    outputRoot: "/tmp/out",
    aoi: { west: 116, south: 39, east: 117, north: 40 },
    startDate: "2025-01-01",
    endDate: "2025-01-02",
    sceneLookup: (id) => {
      if (id === "S1A_GRD_REMOTE_SIZE") {
        return {
          scene_id: id,
          file_name: "S1A_IW_GRDH_1SDV_VV.tiff",
          file_size_remote: 746_271_539,
        };
      }
      return {
        scene_id: id,
        native_metadata: {
          file_name: "S1A_IW_GRDH_1SDV_VH.tiff",
          file_size_remote: 612_000_000,
        },
      };
    },
  });

  assert.equal(payload.items[0].display_name, "S1A_IW_GRDH_1SDV_VV.tiff");
  assert.equal(payload.items[0].estimated_bytes, 746_271_539);
  assert.equal(payload.items[1].display_name, "S1A_IW_GRDH_1SDV_VH.tiff");
  assert.equal(payload.items[1].estimated_bytes, 612_000_000);
});
