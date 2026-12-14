import assert from "node:assert/strict";
import test from "node:test";
import type { SceneRow } from "../../lib/bridge.ts";
import {
  describeSceneStack,
  isUnconfirmedStackLabel,
  stackKey,
  unconfirmedStackLabel,
} from "./mapLinkLogic.ts";
import { groupScenesByStack, sceneStackGroupKey } from "./resultGrouping.ts";

function makeScene(overrides: Partial<SceneRow>): SceneRow {
  return {
    scene_id: "s-1",
    file_name: "file.zip",
    acquisition_datetime: "2026-11-01T00:00:00Z",
    file_size_remote: 1000,
    ...overrides,
  };
}

test("Sentinel-1 SLC classic Path+Frame scenes group into one confirmed frame stack", () => {
  const scenes: SceneRow[] = [
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20261101",
      file_name: "S1A_IW_SLC__1SDV_20261101.zip",
      dataset: "SENTINEL-1",
      platform: "Sentinel-1A",
      orbit_direction: "ASCENDING",
      relative_orbit: 157,
      path: 157,
      frame: 335,
    }),
    makeScene({
      scene_id: "S1B_IW_SLC__1SDV_20261020",
      file_name: "S1B_IW_SLC__1SDV_20261020.zip",
      dataset: "SENTINEL-1",
      platform: "Sentinel-1B",
      orbit_direction: "ASCENDING",
      relative_orbit: 157,
      path: 157,
      frame: 335,
    }),
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20261015",
      file_name: "S1A_IW_SLC__1SDV_20261015.zip",
      dataset: "SENTINEL-1",
      platform: "Sentinel-1A",
      orbit_direction: "ASCENDING",
      relative_orbit: 157,
      path: 157,
      frame: 336,
    }),
  ];

  const groups = groupScenesByStack(scenes, { sortByStackSize: true });
  assert.equal(groups.length, 2);
  assert.equal(groups[0].confirmed, true);
  assert.equal(groups[0].items.length, 2);
  assert.equal(groups[0].key, sceneStackGroupKey(scenes[0]));
  assert.equal(groups[0].key, sceneStackGroupKey(scenes[1]));
  assert.equal(describeSceneStack(scenes[0]).groupLabel, "ASC · P157 · F335");
});

test("Sentinel-1 SLC Burst scenes group by canonical full burst id (frozen nested metadata)", () => {
  const scenes: SceneRow[] = [
    makeScene({
      scene_id: "S1A_157_335412_IW2_20261101",
      file_name: "S1A_157_335412_IW2_20261101.tiff",
      dataset: "SLC-BURST",
      platform: "Sentinel-1A",
      orbit_direction: "DESCENDING",
      relative_orbit: 157,
      path: 157,
      native_metadata: {
        burst: { full_id: "157_335412_IW2", relative_id: 335412, index: 2, subswath: "IW2" },
      },
    }),
    makeScene({
      scene_id: "S1B_157_335412_IW2_20261020",
      file_name: "S1B_157_335412_IW2_20261020.tiff",
      dataset: "SLC-BURST",
      platform: "Sentinel-1B",
      orbit_direction: "DESCENDING",
      relative_orbit: 157,
      path: 157,
      native_metadata: { full_burst_id: "157_335412_IW2" },
    }),
    makeScene({
      scene_id: "S1A_157_335413_IW2_20261015",
      file_name: "S1A_157_335413_IW2_20261015.tiff",
      dataset: "SLC-BURST",
      platform: "Sentinel-1A",
      orbit_direction: "DESCENDING",
      relative_orbit: 157,
      path: 157,
      native_metadata: { burst: { full_id: "157_335413_IW2" } },
    }),
  ];

  const groups = groupScenesByStack(scenes, { sortByStackSize: true });
  assert.equal(groups.length, 2);
  assert.equal(groups[0].confirmed, true);
  assert.equal(groups[0].items.length, 2);
  assert.equal(groups[0].key, sceneStackGroupKey(scenes[0]));
  assert.equal(groups[0].key, sceneStackGroupKey(scenes[1]));
  assert.equal(describeSceneStack(scenes[0]).groupLabel, "DESC · P157 · 157_335412_IW2");
  assert.ok(!groups[0].label.includes("未确认同幅"));
});

test("Sentinel-1 SLC Burst id parsed from ASF scene id without explicit metadata", () => {
  const scene = makeScene({
    scene_id: "S1B_301495_IW3_20141003T054235_VV_CASE0000-BURST",
    file_name: "S1B_301495_IW3_20141003T054235_VV_CASE0000-BURST",
    dataset: "SLC-BURST",
    platform: "Sentinel-1B",
    orbit_direction: "DESCENDING",
    relative_orbit: 141,
    path: 141,
  });
  assert.equal(stackKey(scene), "SAR:S1:DESC:141:B:141_301495_IW3");
  assert.equal(describeSceneStack(scene).groupLabel, "DESC · P141 · 141_301495_IW3");
});

test("OPERA RTC-S1 / CSLC-S1 scenes group by canonical OPERA burst id", () => {
  const scenes: SceneRow[] = [
    makeScene({
      scene_id: "OPERA_L2_RTC-S1_V1_20261101-T040_084321_IW1",
      file_name: "opera_l2_rtc-s1_v1_20261101-t040_084321_iw1.nc",
      dataset: "OPERA_L2_RTC-S1_V1",
      platform: "Sentinel-1C",
      orbit_direction: "ASCENDING",
      relative_orbit: 40,
      path: 40,
      native_metadata: { burst_id: "T040_084321_IW1", frame: "T040_084321_IW1" },
    }),
    makeScene({
      scene_id: "OPERA_L2_RTC-S1_V1_20261020-T040_084321_IW1",
      file_name: "opera_l2_rtc-s1_v1_20261020-t040_084321_iw1.nc",
      dataset: "OPERA_L2_RTC-S1_V1",
      platform: "Sentinel-1C",
      orbit_direction: "ASCENDING",
      relative_orbit: 40,
      path: 40,
      native_metadata: { OPERA_BURST_ID: "T040-084321-IW1" },
    }),
    makeScene({
      scene_id: "OPERA_L2_CSLC-S1_V1_20261015-T040_084322_IW1",
      file_name: "opera_l2_cslc-s1_v1_20261015-t040_084322_iw1.nc",
      dataset: "OPERA_L2_CSLC-S1_V1",
      platform: "Sentinel-1C",
      orbit_direction: "ASCENDING",
      relative_orbit: 40,
      path: 40,
      native_metadata: { burst_id: "T040_084322_IW1" },
    }),
  ];

  const groups = groupScenesByStack(scenes, { sortByStackSize: true });
  assert.equal(groups.length, 2);
  assert.equal(groups[0].confirmed, true);
  assert.equal(groups[0].items.length, 2);
  assert.equal(groups[0].key, sceneStackGroupKey(scenes[0]));
  assert.equal(groups[0].key, sceneStackGroupKey(scenes[1]));
  assert.equal(describeSceneStack(scenes[0]).groupLabel, "ASC · P40 · T040_084321_IW1");
});

test("OPERA DISP-S1 scenes group by canonical frame id parsed from granule id", () => {
  const scenes: SceneRow[] = [
    makeScene({
      scene_id: "OPERA_L3_DISP-S1_IW_F11116_VV_20261101",
      file_name: "OPERA_L3_DISP-S1_IW_F11116_VV_20261101.nc",
      dataset: "OPERA_L3_DISP-S1_V1",
      platform: "Sentinel-1B",
      orbit_direction: "DESCENDING",
      relative_orbit: 70,
      path: 70,
    }),
    makeScene({
      scene_id: "OPERA_L3_DISP-S1_IW_F11116_VV_20261020",
      file_name: "OPERA_L3_DISP-S1_IW_F11116_VV_20261020.nc",
      dataset: "OPERA_L3_DISP-S1_V1",
      platform: "Sentinel-1B",
      orbit_direction: "DESCENDING",
      relative_orbit: 70,
      path: 70,
    }),
    makeScene({
      scene_id: "OPERA_L3_DISP-S1_IW_F11117_VV_20261015",
      file_name: "OPERA_L3_DISP-S1_IW_F11117_VV_20261015.nc",
      dataset: "OPERA_L3_DISP-S1_V1",
      platform: "Sentinel-1B",
      orbit_direction: "DESCENDING",
      relative_orbit: 70,
      path: 70,
    }),
  ];

  const groups = groupScenesByStack(scenes, { sortByStackSize: true });
  assert.equal(groups.length, 2);
  assert.equal(groups[0].confirmed, true);
  assert.equal(groups[0].items.length, 2);
  assert.equal(groups[0].key, sceneStackGroupKey(scenes[0]));
  assert.equal(describeSceneStack(scenes[0]).groupLabel, "DESC · P70 · F11116");
});

test("NISAR track+frame scenes group per band family", () => {
  const lBand = makeScene({
    scene_id: "NISAR_L1_20261101",
    dataset: "NISAR L",
    platform: "NISAR",
    orbit_direction: "ASCENDING",
    relative_orbit: 84,
    frame: 100,
    band: "L",
  });
  const sBand = makeScene({
    scene_id: "NISAR_S1_20261101",
    dataset: "NISAR S",
    platform: "NISAR",
    orbit_direction: "ASCENDING",
    relative_orbit: 84,
    frame: 100,
    band: "S",
  });
  assert.notEqual(stackKey(lBand), stackKey(sBand));
  assert.equal(describeSceneStack(lBand).groupLabel, "ASC · P84 · F100");
});

test("genuinely unknown-frame scenes stay unconfirmed with a single clean indicator", () => {
  const scene = makeScene({
    scene_id: "unknown-frame-1",
    file_name: "mystery.tif",
    dataset: "nisar_gslc",
    platform: "NISAR",
    orbit_direction: "ASCENDING",
    relative_orbit: 84,
    frame: null,
  });
  const groups = groupScenesByStack([scene]);
  assert.equal(groups.length, 1);
  assert.equal(groups[0].confirmed, false);
  assert.equal(groups[0].key, "unconfirmed:unknown-frame-1");
  assert.ok(isUnconfirmedStackLabel(groups[0].label));
  // 标题只出现一次「未确认同幅」，不得重复
  const occurrences = groups[0].label.split(unconfirmedStackLabel()).length - 1;
  assert.equal(occurrences, 1);
  assert.equal(describeSceneStack(scene).groupLabel, "ASC · P84 · 未确认同幅");
  assert.equal(
    describeSceneStack({ scene_id: "x", orbit_direction: "ASCENDING", relative_orbit: 11 }).groupLabel,
    "ASC · P11 · 未确认同幅",
  );
  // 无任何轨道信息时同样只渲染一次
  const bare = describeSceneStack({ scene_id: "y" });
  assert.ok(isUnconfirmedStackLabel(bare.groupLabel));
  assert.equal(bare.groupLabel.split(unconfirmedStackLabel()).length - 1, 1);
});
