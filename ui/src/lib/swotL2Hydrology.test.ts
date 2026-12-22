import { describe, it } from "node:test";
import assert from "node:assert/strict";

import { asfFullSceneTaskItemFromScene, SWOT_L2_HYDROLOGY_RESOURCE_ID } from "./asfFullSceneTask.ts";
import { mapOpenGeodataResponseToScenes } from "./openGeodataSceneMapper.ts";
import { buildSceneRowMetaDisplay } from "./catalogProductInfo.ts";
import {
  taskDataTypeKey,
  normalizeTaskDisplayName,
  taskDataChannelLabel,
  taskScienceParamSummary,
} from "../components/desktop/downloadFilterLogic.ts";
import { resolveResultListDomain } from "../shell/api/resultListContract.ts";

const TEST_BASE = "https://example.invalid/podaac";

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
          download_url: `${TEST_BASE}/SWOT_L2_HR_LakeSP_D/SWOT_L2_HR_LakeSP_Obs_012_245_AS_20240315T041200_20240315T041800_PID0_01.zip`,
          footprint_geojson: {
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
          footprint_geojson: {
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
          footprint_geojson: {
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
    assert.equal(resolveResultListDomain(SWOT_L2_HYDROLOGY_RESOURCE_ID), "optical_swath");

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
  });
});
