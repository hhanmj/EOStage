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
import { resolveResultListCapabilities } from "./resultListContract.ts";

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
  assert.equal(describeSceneStack(scenes[0]).groupLabel, "ASC · P40 · 040_084321_IW1");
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

test("M2: OPERA burst confirms grouping via embedded track when numeric orbit is absent", () => {
  const scenes: SceneRow[] = [
    makeScene({
      scene_id: "OPERA_L2_RTC-S1_V1_20261101-T040-084321-IW1",
      file_name: "opera_l2_rtc-s1_v1_20261101-t040-084321_iw1.nc",
      dataset: "OPERA_L2_RTC-S1_V1",
      platform: "Sentinel-1C",
      orbit_direction: "ASCENDING",
      relative_orbit: null,
      path: null,
      native_metadata: { burst_id: "T040-084321-IW1" },
    }),
    makeScene({
      scene_id: "OPERA_L2_RTC-S1_V1_20261020-T040-084321-IW1",
      file_name: "opera_l2_rtc-s1_v1_20261020-t040-084321_iw1.nc",
      dataset: "OPERA_L2_RTC-S1_V1",
      platform: "Sentinel-1C",
      orbit_direction: "ASCENDING",
      relative_orbit: null,
      path: null,
      native_metadata: { OPERA_BURST_ID: "T040-084321-IW1" },
    }),
  ] as SceneRow[];

  assert.equal(stackKey(scenes[0]), stackKey(scenes[1]));
  assert.ok(stackKey(scenes[0]));
  const groups = groupScenesByStack(scenes);
  assert.equal(groups.length, 1);
  assert.equal(groups[0].confirmed, true);
  assert.equal(describeSceneStack(scenes[0]).groupLabel, "ASC · P40 · 040_084321_IW1");
});

test("M2: OPERA DISP frame id confirms grouping without a redundant numeric path", () => {
  const scene = makeScene({
    scene_id: "OPERA_L3_DISP-S1_IW_F11116_VV_20261101",
    file_name: "OPERA_L3_DISP-S1_IW_F11116_VV_20261101.nc",
    dataset: "OPERA_L3_DISP-S1_V1",
    platform: "Sentinel-1B",
    orbit_direction: "DESCENDING",
    relative_orbit: null,
    path: null,
  });
  assert.equal(stackKey(scene), "SAR:S1:DESC:OPERA:F:11116");
  assert.equal(describeSceneStack(scene).groupLabel, "F11116");
});

test("M3: T prefix and leading-zero drift never split identical burst units", () => {
  const base = {
    dataset: "OPERA_L2_RTC-S1_V1",
    platform: "Sentinel-1C",
    orbit_direction: "ASCENDING",
    relative_orbit: 40,
  };
  const withT = makeScene({ ...base, scene_id: "a", full_burst_id: "T040-084321-IW1" });
  const plain = makeScene({ ...base, scene_id: "b", full_burst_id: "040_084321_IW1" });
  const unpadded = makeScene({ ...base, scene_id: "c", full_burst_id: "40_084321_IW1" });
  assert.equal(stackKey(withT), stackKey(plain));
  assert.equal(stackKey(plain), stackKey(unpadded));
});

test("M3: OPERA F01234 and numeric 1234 canonicalize to the same frame key", () => {
  const base = {
    dataset: "OPERA_L3_DISP-S1_V1",
    platform: "Sentinel-1B",
    orbit_direction: "DESCENDING",
    relative_orbit: 70,
  };
  const fPrefixed = makeScene({ ...base, scene_id: "a", asf_frame: "F01234" });
  const numeric = makeScene({ ...base, scene_id: "b", frame: 1234 });
  assert.equal(stackKey(fPrefixed), stackKey(numeric));
});

test("M4: single-pol OPERA burst VV and VH stay separate; dual-pol classic S1 SLC stays consistent", () => {
  const vv = makeScene({
    scene_id: "opera-burst-vv",
    dataset: "OPERA_L2_RTC-S1_V1",
    platform: "Sentinel-1C",
    orbit_direction: "ASCENDING",
    relative_orbit: 40,
    polarization: "VV",
    native_metadata: { burst_id: "T040_084321_IW1" },
  });
  const vh = makeScene({
    scene_id: "opera-burst-vh",
    dataset: "OPERA_L2_RTC-S1_V1",
    platform: "Sentinel-1C",
    orbit_direction: "ASCENDING",
    relative_orbit: 40,
    polarization: "VH",
    native_metadata: { burst_id: "T040_084321_IW1" },
  });
  const dual1 = makeScene({
    scene_id: "s1-dual-1",
    dataset: "SENTINEL-1",
    platform: "Sentinel-1A",
    orbit_direction: "ASCENDING",
    relative_orbit: 84,
    frame: 100,
    polarization: "VV+VH",
  });
  const dual2 = makeScene({
    scene_id: "s1-dual-2",
    dataset: "SENTINEL-1",
    platform: "Sentinel-1A",
    orbit_direction: "ASCENDING",
    relative_orbit: 84,
    frame: 100,
    polarization: "VV",
  });

  assert.notEqual(stackKey(vv), stackKey(vh));
  assert.equal(stackKey(dual1), stackKey(dual2));
  const groups = groupScenesByStack([vv, vh, dual1, dual2]);
  assert.equal(groups.length, 3);
  assert.ok(describeSceneStack(vv).groupLabel.includes("VV"));
  assert.ok(describeSceneStack(vh).groupLabel.includes("VH"));
});

test("M1: datasets whose backend projects no spatial key hide the same-frame toggle", () => {
  const noKeyScenes: SceneRow[] = [
    makeScene({
      scene_id: "no-key-scene",
      dataset: "SAR",
      platform: "Sentinel-1",
      orbit_direction: "ASCENDING",
      relative_orbit: 40,
      frame: null,
    }),
  ] as SceneRow[];
  for (const rid of [
    "science.aria.s1-gunw.v1",
    "science.aws.sentinel-1-grd.v1",
    "science.mpc.sentinel-1-rtc.v1",
    "science.isro.eos04.mrs-l2b.v1",
  ]) {
    const caps = resolveResultListCapabilities({ resourceId: rid, scenes: noKeyScenes });
    assert.equal(caps.supportsStackGrouping, false, `${rid} must hide the grouping toggle`);
  }

  // 后端实际投影出真实空间键时仍允许归组（防御性）
  const withKey = resolveResultListCapabilities({
    resourceId: "science.aria.s1-gunw.v1",
    scenes: [
      makeScene({
        scene_id: "has-key",
        dataset: "SAR",
        orbit_direction: "ASCENDING",
        relative_orbit: 40,
        frame: 100,
      }),
    ],
  });
  assert.equal(withKey.supportsStackGrouping, true);
});

test("P2: burst id without a track prefix and no numeric orbit stays unconfirmed (never Pnull)", () => {
  const scene = makeScene({
    scene_id: "s1-burst-no-track",
    file_name: "S1A_301495_IW3.tiff",
    dataset: "SLC-BURST",
    platform: "Sentinel-1",
    orbit_direction: "ASCENDING",
    relative_orbit: null,
    path: null,
    full_burst_id: "301495_IW3",
  });
  assert.equal(stackKey(scene), null, "track-less burst id with no numeric orbit must not confirm");
  const groups = groupScenesByStack([scene]);
  assert.equal(groups.length, 1);
  assert.equal(groups[0].confirmed, false);
  assert.equal(groups[0].key, "unconfirmed:s1-burst-no-track");
  const label = describeSceneStack(scene).groupLabel;
  assert.ok(!label.includes("Pnull"), "group header must never render Pnull");
  assert.ok(isUnconfirmedStackLabel(label));
});
