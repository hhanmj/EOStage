import { describe, it } from "node:test";
import assert from "node:assert/strict";

import {
  asfFullSceneTaskItemFromScene,
  countHiddenContinentalPassSwotFootprints,
  isContinentalPassSpan,
  isContinentalPassSwotFootprint,
  isNonGeoreferencedChartPreview,
  isSwotPassVectorProduct,
  isSwotRasterProduct,
  swotScaleKind,
  SWOT_L2_HYDROLOGY_RESOURCE_ID,
} from "./asfFullSceneTask.ts";
import { mapOpenGeodataResponseToScenes } from "./openGeodataSceneMapper.ts";
import { buildSceneRowMetaDisplay } from "./catalogProductInfo.ts";
import {
  taskDataTypeKey,
  normalizeTaskDisplayName,
  normalizeTaskProviderLabel,
  taskDataChannelLabel,
  taskScienceParamSummary,
} from "../components/desktop/downloadFilterLogic.ts";
import { resolveTaskDetailProviderLabel } from "../components/desktop/taskDetailLogic.ts";
import { humanTaskLabel } from "../shell/api/taskCardNaming.ts";
import {
  resolveResultListCapabilities,
  resolveResultListDomain,
} from "../shell/api/resultListContract.ts";

const TEST_BASE = "https://data.podaac.earthdatacloud.nasa.gov/podaac";

describe("SWOT L2 Terrestrial Hydrology (LakeSP / RiverSP / Raster) end-to-end UI logic", () => {
  it("maps PO.DAAC CMR LakeSP / RiverSP / Raster items into SceneRows with footprints and Cycle/Pass metadata", () => {
    const response = {
      ok: true,
      dataset: "swot_l2_hydrology",
      resource_id: SWOT_L2_HYDROLOGY_RESOURCE_ID,
      provider: "NASA PO.DAAC",
      count: 3,
      items: [
        {
          id: "SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip",
          name: "SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip",
          short_name: "SWOT_L2_HR_LakeSP_D",
          collection_concept_id: "C3267335197-POCLOUD",
          subproduct: "LakeSP",
          subtype: "Obs",
          product_type: "LakeSP",
          release_tier: "D",
          cycle: 12,
          pass: 245,
          continent_code: "AS",
          datetime: "2024-03-15T04:12:00Z",
          file_size_bytes: 18_450_120,
          checksum_algorithm: "md5",
          checksum_value: "0123456789abcdef0123456789abcdef",
          download_url: `${TEST_BASE}/SWOT_L2_HR_LakeSP_D/SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip`,
          bbox: [115.0, 29.0, 116.5, 30.2],
          geometry: {
            type: "Polygon",
            coordinates: [
              [
                [115.0, 29.0],
                [116.5, 29.0],
                [116.5, 30.2],
                [115.0, 30.2],
                [115.0, 29.0],
              ],
            ],
          },
        },
        {
          id: "SWOT_L2_HR_RiverSP_Reach_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip",
          name: "SWOT_L2_HR_RiverSP_Reach_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip",
          short_name: "SWOT_L2_HR_RiverSP_D",
          collection_concept_id: "C3267335198-POCLOUD",
          subproduct: "RiverSP",
          subtype: "Reach",
          product_type: "RiverSP",
          release_tier: "D",
          cycle: 12,
          pass: 245,
          continent_code: "AS",
          datetime: "2024-03-15T04:12:00Z",
          file_size_bytes: 9_120_000,
          download_url: `${TEST_BASE}/SWOT_L2_HR_RiverSP_D/SWOT_L2_HR_RiverSP_Reach_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip`,
          bbox: [115.0, 29.0, 116.5, 30.2],
          geometry: {
            type: "Polygon",
            coordinates: [
              [
                [115.2, 29.2],
                [116.1, 29.2],
                [116.1, 30.0],
                [115.2, 30.0],
                [115.2, 29.2],
              ],
            ],
          },
        },
        {
          id: "SWOT_L2_HR_Raster_100m_UTM50R_N_x_x_x_012_245_088F_20240315T041200_20240315T041221_PID0_01.nc",
          name: "SWOT_L2_HR_Raster_100m_UTM50R_N_x_x_x_012_245_088F_20240315T041200_20240315T041221_PID0_01.nc",
          short_name: "SWOT_L2_HR_Raster_D",
          collection_concept_id: "C3267335199-POCLOUD",
          subproduct: "Raster",
          subtype: "100m",
          resolution: "100m",
          product_type: "Raster 100m",
          release_tier: "D",
          cycle: 12,
          pass: 245,
          datetime: "2024-03-15T04:12:00Z",
          file_size_bytes: 0,
          download_url: `${TEST_BASE}/SWOT_L2_HR_Raster_D/SWOT_L2_HR_Raster_100m_UTM50R_N_x_x_x_012_245_088F_20240315T041200_20240315T041221_PID0_01.nc`,
          bbox: [115.0, 29.0, 116.5, 30.2],
          geometry: {
            type: "Polygon",
            coordinates: [
              [
                [115.4, 29.4],
                [116.0, 29.4],
                [116.0, 29.9],
                [115.4, 29.9],
                [115.4, 29.4],
              ],
            ],
          },
        },
      ],
    };

    const scenes = mapOpenGeodataResponseToScenes(
      SWOT_L2_HYDROLOGY_RESOURCE_ID,
      response,
      { west: 115.0, south: 29.0, east: 116.5, north: 30.2 },
      "2024-03-20",
    );
    assert.equal(scenes.length, 3);
    // The mapper must consume the real backend `geometry` field: a broken
    // footprint would silently fall back to the bbox rectangle, so assert the
    // exact first vertex of every granule polygon survives.
    const expectedFirstVertices: Array<[number, number]> = [
      [115.0, 29.0],
      [115.2, 29.2],
      [115.4, 29.4],
    ];
    scenes.forEach((scene, index) => {
      const footprint = scene.footprint_geojson as any;
      assert.equal(footprint?.type, "Polygon");
      const ring = footprint?.coordinates?.[0];
      assert.ok(Array.isArray(ring) && ring.length === 5, `missing geometry ring: ${JSON.stringify(footprint)}`);
      assert.deepEqual(ring[0], expectedFirstVertices[index]);
      assert.deepEqual(ring[4], expectedFirstVertices[index], "ring must stay closed");
    });
    assert.equal(resolveResultListDomain(SWOT_L2_HYDROLOGY_RESOURCE_ID), "sar_orbital");

    const lakeMeta = buildSceneRowMetaDisplay(scenes[0]!);
    assert.equal(lakeMeta.orbitTrackText, "Cycle 12 · Pass 245");

    // Multi-scene single-task payload mapping (including SWOT Raster with unknown/0 remote size)
    const taskItems = scenes.map((s) => asfFullSceneTaskItemFromScene(s));
    assert.equal(taskItems.filter(Boolean).length, 3);
    assert.equal(taskItems[0]?.short_name, "SWOT_L2_HR_LakeSP_D");
    assert.equal(taskItems[0]?.file_size_bytes, 18_450_120);
    assert.equal(taskItems[1]?.short_name, "SWOT_L2_HR_RiverSP_D");
    assert.equal(taskItems[2]?.short_name, "SWOT_L2_HR_Raster_D");
    assert.equal(taskItems[2]?.file_size_bytes, 0);
    assert.equal(taskItems[2]?.release_tier, "D");
    assert.equal(taskItems[0]?.checksum_algorithm, "md5");
    assert.equal(taskItems[0]?.checksum_value, "0123456789abcdef0123456789abcdef");
    assert.equal(taskItems[2]?.checksum_algorithm, null);
  });

  it("classifies SWOT tasks under unified SWOT category even when source_provider is asf.catalog", () => {
    const swotTask = {
      task_id: "task-swot-1",
      name: "SWOT L2 陆地水文 (湖泊 / 河道 / 栅格)",
      dataset: SWOT_L2_HYDROLOGY_RESOURCE_ID,
      source_provider: "asf.catalog",
      provider: "NASA_PODAAC_CMR",
      task_type: "asf_full_scene",
      status: "completed",
      total_items_count: 3,
      completed_items_count: 3,
      card_summary: {
        sar_modes: { values: ["LakeSP", "RiverSP", "Raster 100m"], total_unique_count: 3 },
        relative_orbits: { values: ["245"], total_unique_count: 1 },
      },
    } as any;

    assert.equal(taskDataTypeKey(swotTask), "SWOT");
    assert.equal(taskDataChannelLabel("NASA_PODAAC_CMR"), "NASA PO.DAAC");
    assert.equal(taskDataChannelLabel("nasa.podaac.earthdata"), "NASA PO.DAAC / Earthdata");
    const normalized = normalizeTaskDisplayName({ name: "swot_l2_hydrology" });
    assert.ok(normalized.includes("SWOT"), `expected SWOT in normalized name, got: ${normalized}`);

    const scienceSummary = taskScienceParamSummary(swotTask);
    assert.ok(scienceSummary?.includes("LakeSP"), `expected LakeSP in summary, got: ${scienceSummary}`);
    assert.ok(scienceSummary?.includes("Raster 100m"), `expected Raster 100m in summary, got: ${scienceSummary}`);
    assert.ok(scienceSummary?.includes("Pass 245"), `expected Pass 245 in summary, got: ${scienceSummary}`);
    assert.ok(!scienceSummary?.includes("Track 245"), `SWOT must never display Track: ${scienceSummary}`);

    // Bug A regression: shared asf.catalog worker adapter with legacy/generic task title or provider
    // must still display SWOT L2, NASA PO.DAAC, and Pass <N> (never Sentinel-1, ASF, or Track <N>).
    const label = humanTaskLabel({
      provider_id: "asf.catalog",
      dataset_id: SWOT_L2_HYDROLOGY_RESOURCE_ID,
      selected_count: 1,
      task_id: "task-swot-lakesp-1",
    });
    assert.equal(label.title, "SWOT L2");
    assert.equal(label.subtitle, "NASA PO.DAAC");

    const legacySwotRow = {
      ...swotTask,
      name: "Sentinel-1",
      provider: "ASF",
      source_provider_id: "asf.catalog",
      data_channel: "",
      card_summary: {
        sar_modes: { values: ["LakeSP"], total_unique_count: 1 },
        relative_orbits: { values: ["165"], total_unique_count: 1 },
      },
    } as any;
    assert.equal(normalizeTaskDisplayName(legacySwotRow), "SWOT L2");
    assert.equal(normalizeTaskProviderLabel(legacySwotRow.provider, legacySwotRow), "NASA PO.DAAC");
    assert.equal(
      resolveTaskDetailProviderLabel(legacySwotRow, "science", "未知", "未知渠道"),
      "NASA PO.DAAC",
    );
    assert.equal(taskScienceParamSummary(legacySwotRow), "LakeSP · Pass 165");
  });

  it("uses Pass sort label and hides continental-pass LakeSP/RiverSP boxes by default while keeping Raster tiles visible", () => {
    const caps = resolveResultListCapabilities({
      resourceId: SWOT_L2_HYDROLOGY_RESOURCE_ID,
      sourceFamily: "sar",
      scenes: [],
    });
    const orbitSort = caps.sortKeys.find((k) => k.key === "relativeOrbit");
    assert.equal(orbitSort?.label, "Pass");
    assert.equal(caps.supportsStackGrouping, false);
    assert.equal(caps.supportsTrackGrouping, false);

    const lakespContinental = mapOpenGeodataResponseToScenes(
      SWOT_L2_HYDROLOGY_RESOURCE_ID,
      {
        items: [
          {
            id: "SWOT_L2_HR_LakeSP_Obs_001_165_AF_20230727T022830_20230727T024111_PGD0_01",
            file_name: "SWOT_L2_HR_LakeSP_Obs_001_165_AF_20230727T022830_20230727T024111_PGD0_01.zip",
            subproduct: "LakeSP",
            geometry_source: "bounding_rectangle",
            is_continental_pass: true,
            bbox: [31.72, -28.7, 39.89, 15.01],
          },
          {
            id: "SWOT_L2_HR_RiverSP_Reach_001_193_AF_20230728T022951_20230728T024152_PGD0_01",
            file_name: "SWOT_L2_HR_RiverSP_Reach_001_193_AF_20230728T022951_20230728T024152_PGD0_01.zip",
            subproduct: "RiverSP",
            geometry_source: "bounding_rectangle",
            is_continental_pass: true,
            bbox: [28.45, -32.1, 37.65, 15.54],
          },
          {
            id: "SWOT_L2_HR_Raster_100m_UTM36M_N_x_x_x_001_221_077F_20230729T023743_20230729T023754_PGD0_01",
            file_name: "SWOT_L2_HR_Raster_100m_UTM36M_N_x_x_x_001_221_077F_20230729T023743_20230729T023754_PGD0_01.nc",
            subproduct: "Raster",
            geometry_source: "gpolygon",
            is_continental_pass: false,
            bbox: [31.49, -1.23, 32.8, 0.08],
            geometry: {
              type: "Polygon",
              coordinates: [
                [
                  [31.4906, -1.0614],
                  [32.6285, -1.2292],
                  [32.7951, -0.0838],
                  [31.6574, 0.0838],
                  [31.4906, -1.0614],
                ],
              ],
            },
          },
        ],
      },
      { west: 31.8, south: -1.0, east: 32.4, north: -0.4 },
      "2023-08-01",
    );
    assert.equal(isContinentalPassSwotFootprint(lakespContinental[0]), true);
    assert.equal(isContinentalPassSwotFootprint(lakespContinental[1]), true);
    assert.equal(isContinentalPassSwotFootprint(lakespContinental[2]), false);

    // Hint banner counts only real LakeSP/RiverSP continental-pass products:
    // shown for LakeSP/RiverSP and mixed results, hidden for Raster-only results
    // even when PO.DAAC CMR emits a bogus [-180,-90,180,90] fallback bbox.
    const bogusGlobalRaster = {
      dataset: SWOT_L2_HYDROLOGY_RESOURCE_ID,
      scene_id: "SWOT_L2_HR_Raster_100m_UTM60W_N_x_x_x_060_416_015F_20261218T014839_20261218T014900_PID2_01",
      file_name: "SWOT_L2_HR_Raster_100m_UTM60W_N_x_x_x_060_416_015F_20261218T014839_20261218T014900_PID2_01.nc",
      native_metadata: {
        subproduct: "Raster",
        geometry_source: "bounding_rectangle",
        is_continental_pass: false,
      },
      footprint_bbox: { west: -180, south: -90, east: 180, north: 90, crs: "EPSG:4326" },
      footprint_geojson: null,
    } as any;
    assert.equal(isContinentalPassSwotFootprint(bogusGlobalRaster), true);
    assert.equal(countHiddenContinentalPassSwotFootprints([lakespContinental[2]!]), 0);
    assert.equal(
      countHiddenContinentalPassSwotFootprints([lakespContinental[2]!, bogusGlobalRaster]),
      0,
    );
    assert.equal(
      countHiddenContinentalPassSwotFootprints([lakespContinental[0]!, lakespContinental[1]!]),
      2,
    );
    assert.equal(
      countHiddenContinentalPassSwotFootprints([lakespContinental[0]!, lakespContinental[2]!]),
      1,
    );
  });

  it("extracts SWOT summary without card_summary and handles object/antimeridian footprint_bbox", () => {
    const noSummarySwotTask = {
      task_id: "task-swot-legacy-no-summary",
      name: "SWOT L2",
      dataset: SWOT_L2_HYDROLOGY_RESOURCE_ID,
      source_provider_id: "asf.catalog",
      provider: "asf.catalog",
      task_type: "asf_full_scene",
      status: "completed",
      card_summary: null,
      scene_ids: [
        "SWOT_L2_HR_LakeSP_Obs_022_012_AF_20241001T190247_20241001T191646_PGD0_01.zip",
        "SWOT_L2_HR_Raster_100m_UTM36M_N_x_x_x_022_045_077F_20241001T190247_20241001T190258_PGD0_01.nc",
      ],
    } as any;
    assert.equal(
      taskScienceParamSummary(noSummarySwotTask),
      "LakeSP/Raster 100m · Pass 12/45",
    );

    // Object-shaped footprint_bbox for a compact cross-antimeridian SWOT tile (west > east)
    const compactCross180BboxOnly = {
      dataset: SWOT_L2_HYDROLOGY_RESOURCE_ID,
      scene_id: "SWOT_L2_HR_Raster_100m_UTM01M_N_x_x_x_010_005_010F_20240101T000000_20240101T000010_PGD0_01.nc",
      file_name: "SWOT_L2_HR_Raster_100m_UTM01M_N_x_x_x_010_005_010F_20240101T000000_20240101T000010_PGD0_01.nc",
      native_metadata: { subproduct: "Raster", geometry_source: "bounding_rectangle" },
      footprint_bbox: { west: 179.4, south: -1.0, east: -179.3, north: 0.3, crs: "EPSG:4326" },
      footprint_geojson: null,
    } as any;
    assert.equal(isContinentalPassSwotFootprint(compactCross180BboxOnly), false);

    // Object-shaped footprint_bbox for a tall continental LakeSP granule with no footprint_geojson
    const tallLakespBboxOnly = {
      dataset: SWOT_L2_HYDROLOGY_RESOURCE_ID,
      scene_id: "SWOT_L2_HR_LakeSP_Obs_010_165_AF_20240101T000000_20240101T001200_PGD0_01.zip",
      file_name: "SWOT_L2_HR_LakeSP_Obs_010_165_AF_20240101T000000_20240101T001200_PGD0_01.zip",
      native_metadata: { subproduct: "LakeSP", geometry_source: "bounding_rectangle", is_continental_pass: true },
      footprint_bbox: { west: 31.7, south: -28.7, east: 39.9, north: 15.0, crs: "EPSG:4326" },
      footprint_geojson: null,
    } as any;
    assert.equal(isContinentalPassSwotFootprint(tallLakespBboxOnly), true);

    // Normalized [-179.4, 179.3] bbox backed by a compact cross-180° polygon
    const normalizedCross180WithGeom = {
      dataset: SWOT_L2_HYDROLOGY_RESOURCE_ID,
      scene_id: "SWOT_L2_HR_Raster_100m_UTM01M_N_x_x_x_010_005_010F_20240101T000000_20240101T000010_PGD0_01.nc",
      file_name: "SWOT_L2_HR_Raster_100m_UTM01M_N_x_x_x_010_005_010F_20240101T000000_20240101T000010_PGD0_01.nc",
      native_metadata: { subproduct: "Raster", geometry_source: "bounding_rectangle" },
      footprint_bbox: { west: -179.3, south: -1.0, east: 179.4, north: 0.3, crs: "EPSG:4326" },
      footprint_geojson: {
        type: "Polygon",
        coordinates: [
          [
            [179.4, -1.0],
            [-179.3, -1.0],
            [-179.3, 0.3],
            [179.4, 0.3],
            [179.4, -1.0],
          ],
        ],
      },
    } as any;
    assert.equal(isContinentalPassSwotFootprint(normalizedCross180WithGeom), false);
  });

  it("classifies SWOT chart previews, scale kinds, and >6 deg continental spans", () => {
    const rasterScene = {
      dataset: SWOT_L2_HYDROLOGY_RESOURCE_ID,
      scene_id: "SWOT_L2_HR_Raster_100m_UTM48Q_N_x_x_x_060_396_057F_20261217T085343_20261217T085404_PID2_01",
      file_name: "SWOT_L2_HR_Raster_100m_UTM48Q_N_x_x_x_060_396_057F_20261217T085343_20261217T085404_PID2_01.nc",
      native_metadata: { subproduct: "Raster", resolution: "100m", geometry_source: "gpolygon" },
      footprint_bbox: { west: 102.38, south: 22.77, east: 103.83, north: 24.1, crs: "EPSG:4326" },
      footprint_geojson: null,
    } as any;
    const lakeSpScene = {
      dataset: SWOT_L2_HYDROLOGY_RESOURCE_ID,
      scene_id: "SWOT_L2_HR_LakeSP_Obs_060_396_AS_20261217T085000_20261217T090200_PID2_01",
      file_name: "SWOT_L2_HR_LakeSP_Obs_060_396_AS_20261217T085000_20261217T090200_PID2_01.zip",
      native_metadata: { subproduct: "LakeSP", geometry_source: "bounding_rectangle", is_continental_pass: true },
      footprint_bbox: { west: 98.0, south: 1.0, east: 112.0, north: 48.0, crs: "EPSG:4326" },
      footprint_geojson: null,
    } as any;
    const mediumPassScene = {
      ...rasterScene,
      footprint_bbox: { west: 100.0, south: 20.0, east: 107.0, north: 26.5, crs: "EPSG:4326" },
    } as any;

    assert.equal(isSwotRasterProduct(rasterScene), true);
    assert.equal(isSwotPassVectorProduct(rasterScene), false);
    assert.equal(isNonGeoreferencedChartPreview(rasterScene), true);
    assert.equal(swotScaleKind(rasterScene), "tile_128km");
    assert.equal(isContinentalPassSpan(rasterScene), false);

    assert.equal(isSwotRasterProduct(lakeSpScene), false);
    assert.equal(isSwotPassVectorProduct(lakeSpScene), true);
    assert.equal(isNonGeoreferencedChartPreview(lakeSpScene), true);
    assert.equal(swotScaleKind(lakeSpScene), "continental_pass_vector");
    assert.equal(isContinentalPassSpan(lakeSpScene), true);

    assert.equal(isContinentalPassSpan(mediumPassScene), true);

    // Non-SWOT 10°x10° scenes (e.g. JRC GSW tile or high-latitude Sentinel-1) must NEVER be classified as SWOT continental pass.
    const jrcTileScene = {
      dataset: "science.jrc.gsw.v1",
      scene_id: "occurrence_100E_30Nv1_4_2021",
      file_name: "occurrence_100E_30Nv1_4_2021.tif",
      native_metadata: {},
      footprint_bbox: { west: 100.0, south: 20.0, east: 110.0, north: 30.0, crs: "EPSG:4326" },
      footprint_geojson: null,
    } as any;
    const highLatS1Scene = {
      dataset: "SENTINEL-1",
      scene_id: "S1A_IW_SLC__1SDV_20261201T000000_001",
      file_name: "S1A_IW_SLC__1SDV_20261201T000000_001.SAFE",
      native_metadata: {},
      footprint_bbox: { west: 10.0, south: 76.0, east: 19.0, north: 79.0, crs: "EPSG:4326" },
      footprint_geojson: null,
    } as any;
    assert.equal(isContinentalPassSpan(jrcTileScene), false);
    assert.equal(isContinentalPassSpan(highLatS1Scene), false);
  });
});
