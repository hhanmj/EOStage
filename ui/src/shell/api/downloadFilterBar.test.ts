import test from "node:test";
import assert from "node:assert/strict";
import { setCurrentLocale } from "../../i18n/index.ts";
import {
  burstExtensionSummary,
  computeBurstDisplayCounts,
  eligibleMemberIdsForAction,
  groupBurstCompanionItems,
  isInternalDatasetId,
  isNisarRadarTask,
  isSentinel1BurstTask,
  nisarSubsetPlanSummary,
  nisarTaskHierarchyMeta,
  normalizeTaskDisplayName,
  shouldHideRedundantDatasetToken,
  taskDataTypeKey,
  taskDataTypeLabel,
  taskMultiframeFallbackMeta,
  taskMultiframeSynthesisSummary,
  taskProductBadgeMeta,
  taskScienceParamSummary,
  taskStitchMeta,
} from "../../components/desktop/downloadFilterLogic.ts";
import { formatReadableSceneId, taskPageToSceneItems } from "./sceneProgress.ts";
import { humanTaskLabel } from "./taskCardNaming.ts";

test("taskDataTypeKey 纯逻辑单元测试", async (t) => {
  await t.test("DEM 转换类别恒映射为 'DEM 转换'", () => {
    assert.equal(
      taskDataTypeLabel(taskDataTypeKey({ category: "dem_convert", dataset: "COP30 DEM" })),
      "DEM 转换"
    );
    assert.equal(
      taskDataTypeLabel(taskDataTypeKey({ category: "dem_convert", dataset: "NASADEM", name: "高程转换" })),
      "DEM 转换"
    );
  });

  await t.test("Sentinel-1 家族（SLC / GRD / RAW / OCN / SLC-BURST）统一聚合为单一 'Sentinel-1' 筛选分类", () => {
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "Sentinel-1", name: "Sentinel-1 SLC 5 景批次" }),
      "Sentinel-1"
    );
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "Sentinel-1 SLC", name: "下载任务" }),
      "Sentinel-1"
    );
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "Sentinel-1", name: "Sentinel-1 GRD 3 景批次" }),
      "Sentinel-1"
    );
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "Sentinel-1 GRD", name: "GRD 下载" }),
      "Sentinel-1"
    );
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "SLC-BURST", name: "Sentinel-1" }),
      "Sentinel-1"
    );
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "Sentinel-1", name: "通用观测" }),
      "Sentinel-1"
    );
  });

  await t.test("NISAR 家族（L/S 波段、整景与裁剪、遗留命名）统一聚合为单一 'NISAR' 筛选分类", () => {
    const cases = [
      { category: "scene_download", dataset: "NISAR L", name: "NISAR L波段 2 景批次" },
      { category: "scene_download", dataset: "NISAR", name: "NISAR S波段 1 景" },
      { category: "scene_download", dataset: "sar.nisar.l.rslc.provisional.v1", task_type: "nisar_complete" },
      { category: "scene_download", dataset: "sar.nisar.s.ssar.rslc.v1", task_type: "nisar_subset", name: "NISAR S-Band RSLC · 字节区间裁剪" },
      { category: "scene_download", dataset: "nisar_hdf5_subset", source_provider_id: "nisar_hdf5_subset", name: "NISAR" },
      { category: "scene_download", dataset: "bhoonidhi_sband_products", name: "NISAR S-Band GUNW" },
      { category: "scene_download", dataset: "sar.nisar.l.gslc.v1", task_type: "nisar_subset", name: "NISAR · 字节区间裁剪" },
    ];
    for (const c of cases) {
      assert.equal(taskDataTypeKey(c), "NISAR");
      assert.equal(isNisarRadarTask(c), true);
    }
    assert.notEqual(
      taskDataTypeKey({ category: "dem_convert", dataset: "dem.nisar-dem.v1", name: "NISAR_DEM" }),
      "NISAR",
    );
    assert.equal(
      isNisarRadarTask({ category: "dem_convert", dataset: "dem.nisar-dem.v1", name: "NISAR_DEM" }),
      false,
    );
  });

  await t.test("ALOS-2 映射为 'ALOS-2'", () => {
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "ALOS-2", name: "ALOS-2 PALSAR-2" }),
      "ALOS-2"
    );
  });

  await t.test("无明确数据集时回退至 provider 或 '其他'", () => {
    assert.equal(
      taskDataTypeKey({ category: "scene_download", provider: "ASF", dataset: "" }),
      "ASF"
    );
    assert.equal(
      taskDataTypeLabel(taskDataTypeKey({ category: "scene_download", provider: "", dataset: "" })),
      "其他"
    );
    assert.equal(taskDataTypeLabel(taskDataTypeKey(null)), "其他");
    assert.equal(taskDataTypeLabel(taskDataTypeKey(undefined)), "其他");
  });
});

test("光学数据集内部 ID 不直接作为筛选标签或摘要展示", () => {
  assert.equal(taskDataTypeLabel(taskDataTypeKey({ dataset: "optical.landsat.c2.l2", provider: "MPC" })), "Landsat");
  assert.equal(taskDataTypeLabel(taskDataTypeKey({ dataset: "optical.sentinel-2.l2a" })), "Sentinel-2");
  assert.equal(isInternalDatasetId("optical.landsat.c2.l2"), true);
  assert.equal(isInternalDatasetId("sar.nisar.s.ssar.rslc.v1"), true);
  assert.equal(isInternalDatasetId("Sentinel-1 SLC"), false);
  assert.equal(isInternalDatasetId(""), false);
});

test("taskProductBadgeMeta 与 nisarTaskHierarchyMeta 对称解析 L/S 波段、全部 8 类产品级别与裁剪标志", () => {
  assert.deepEqual(
    taskProductBadgeMeta({
      category: "scene_download",
      dataset: "SENTINEL-1",
      task_type: "sentinel1_slc",
    }),
    { label: "SLC", isSubset: false, modeLabel: null }
  );
  assert.deepEqual(
    taskProductBadgeMeta({
      category: "scene_download",
      dataset: "SENTINEL-1",
      task_type: "sentinel1_grd",
    }),
    { label: "GRD", isSubset: false, modeLabel: null }
  );
  assert.deepEqual(
    taskProductBadgeMeta({
      category: "scene_download",
      dataset: "sar.nisar.s.ssar.rslc.v1",
      task_type: "nisar_subset",
    }),
    { label: "S-Band · RSLC", isSubset: true, modeLabel: null }
  );
  assert.deepEqual(
    taskProductBadgeMeta({
      category: "scene_download",
      dataset: "sar.nisar.l.rslc.provisional.v1",
      task_type: "nisar_complete",
    }),
    { label: "L-Band · RSLC", isSubset: false, modeLabel: null }
  );

  const levels = ["RSLC", "GSLC", "GCOV", "GUNW", "GOFF", "RIFG", "RUNW", "ROFF"] as const;
  for (const level of levels) {
    const lMeta = nisarTaskHierarchyMeta(
      {
        category: "scene_download",
        dataset: "nisar_hdf5_subset",
        task_type: "nisar_subset",
      },
      {
        display_name: `NISAR_L2_PR_${level}_001_002_A_001_2005_DHDH_A_20261213T000000.h5`,
      },
    );
    assert.deepEqual(lMeta, {
      band: "L-Band",
      bands: ["L-Band"],
      productType: level,
      productTypes: [level],
      attributeLabel: `L-Band · ${level}`,
      isSubset: true,
    });

    const sMeta = nisarTaskHierarchyMeta(
      {
        category: "scene_download",
        dataset: "bhoonidhi_sband_products",
        task_type: "nisar_subset",
      },
      {
        metadata: {
          band: "S",
          processing_level: level,
        },
      },
    );
    assert.deepEqual(sMeta, {
      band: "S-Band",
      bands: ["S-Band"],
      productType: level,
      productTypes: [level],
      attributeLabel: `S-Band · ${level}`,
      isSubset: true,
    });
  }

  // Known band without product level omits trailing middot cleanly
  assert.deepEqual(
    nisarTaskHierarchyMeta({
      category: "scene_download",
      dataset: "sar.nisar.l.unknown.v1",
      task_type: "nisar_complete",
    }),
    {
      band: "L-Band",
      bands: ["L-Band"],
      productType: null,
      productTypes: [],
      attributeLabel: "L-Band",
      isSubset: false,
    },
  );
});

test("shouldHideRedundantDatasetToken hides placeholder dashes and blank values", () => {
  assert.equal(shouldHideRedundantDatasetToken("—"), true);
  assert.equal(shouldHideRedundantDatasetToken("-"), true);
  assert.equal(shouldHideRedundantDatasetToken("--"), true);
  assert.equal(shouldHideRedundantDatasetToken("  "), true);
  assert.equal(shouldHideRedundantDatasetToken(null), true);
  assert.equal(shouldHideRedundantDatasetToken("Sentinel-1"), false);
});

test("ALOS PALSAR 25m Mosaic distinguishes from ALOS-2 and normalizes internal IDs", () => {
  assert.equal(
    taskDataTypeKey({ category: "scene_download", dataset: "alos_palsar_mosaic", name: "ALOS PALSAR 25m Mosaic" }),
    "ALOS PALSAR"
  );
  assert.equal(
    taskDataTypeKey({ category: "scene_download", dataset: "ALOS-2", name: "ALOS-2 PALSAR-2" }),
    "ALOS-2"
  );
  assert.equal(
    taskDataTypeKey({ category: "scene_download", dataset: "optical.sentinel-3.standard" }),
    "Sentinel-3"
  );
  assert.equal(normalizeTaskDisplayName({ name: "optical.sentinel-3.standard" }), "Sentinel-3 标准光学产品");
  assert.equal(normalizeTaskDisplayName({ name: "nasa_ecostress" }), "NASA ECOSTRESS 地表温度");
  assert.equal(normalizeTaskDisplayName({ name: "alos_palsar_mosaic" }), "ALOS PALSAR 25m 镶嵌数据集");
  assert.equal(normalizeTaskDisplayName({ name: "dem.aw3d30-ellipsoidal.v1" }), "ALOS World 3D 椭球高 (AW3D30)");
  assert.equal(normalizeTaskDisplayName({ name: "gem15_dtm" }), "GEM-15 DTM 地形高程 (15m)");
  assert.equal(isInternalDatasetId("nasa_ecostress"), true);
  assert.equal(isInternalDatasetId("alos_palsar_mosaic"), true);
  assert.equal(shouldHideRedundantDatasetToken("nasa_ecostress"), true);
});

test("Extended Bhoonidhi datasets classify cleanly and never collapse into NISAR", () => {
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "bhoonidhi_eos04_mrs_l2b" }), "EOS-04 L2B");
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "bhoonidhi_resourcesat_liss4" }), "LISS-4");
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "bhoonidhi_irs1a_liss" }), "IRS-1A");
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "bhoonidhi_eos04_sm" }), "EOS-04 土壤湿度");
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "bhoonidhi_sband_products" }), "NISAR");
  assert.equal(normalizeTaskDisplayName({ name: "bhoonidhi_eos04_mrs_l2b" }), "EOS-04 MRS L2B (ARD)");
  assert.equal(normalizeTaskDisplayName({ name: "bhoonidhi_resourcesat_liss4" }), "ResourceSat-2/2A LISS-4");
  assert.equal(normalizeTaskDisplayName({ name: "bhoonidhi_irs1a_liss" }), "IRS-1A 历史光学 (LISS-1/2)");
  assert.equal(normalizeTaskDisplayName({ name: "bhoonidhi_eos04_sm" }), "EOS-04 500 m 土壤湿度");
});

test("NASA OPERA RTC-S1 classifies as OPERA RTC-S1 instead of colliding into Sentinel-1", () => {
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "opera_rtc_s1" }), "OPERA RTC-S1");
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "science.opera.rtc-s1.v1" }), "OPERA RTC-S1");
  assert.equal(normalizeTaskDisplayName({ name: "opera_rtc_s1" }), "NASA OPERA RTC-S1 (30 m COG)");
});

test("MPC Sentinel-1 RTC classifies as MPC Sentinel-1 RTC instead of colliding into Sentinel-1", () => {
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "mpc_s1_rtc" }), "MPC Sentinel-1 RTC");
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "science.mpc.sentinel-1-rtc.v1" }), "MPC Sentinel-1 RTC");
  assert.equal(normalizeTaskDisplayName({ name: "mpc_s1_rtc" }), "Sentinel-1 RTC (MPC 10m COG)");
});

test("GEM Active Faults taskDataTypeLabel localizes cleanly across zh-CN, en, and ja", () => {
  try {
    setCurrentLocale("zh-CN");
    assert.equal(
      taskDataTypeLabel(taskDataTypeKey({ category: "scene_download", dataset: "gem_active_faults" })),
      "GEM 活动断层",
    );
    setCurrentLocale("en");
    assert.equal(
      taskDataTypeLabel(taskDataTypeKey({ category: "scene_download", dataset: "gem_active_faults" })),
      "GEM Active Faults",
    );
    setCurrentLocale("ja");
    assert.equal(
      taskDataTypeLabel(taskDataTypeKey({ category: "scene_download", dataset: "gem_active_faults" })),
      "GEM 活断層",
    );
  } finally {
    setCurrentLocale("zh-CN");
  }
});

test("asf.catalog NISAR full-scene tasks never misclassify as Sentinel-1 while real Sentinel-1 stays Sentinel-1", () => {
  const nisarFullKey = taskDataTypeKey({
    category: "scene_download",
    dataset: "NISAR",
    source_provider_id: "asf.catalog",
    task_type: "nisar_complete",
    name: "NISAR L-Band SAR · 整景下载 (2个产品)",
  });
  assert.ok(nisarFullKey.startsWith("NISAR"), `expected NISAR badge, got: ${nisarFullKey}`);
  assert.ok(!nisarFullKey.includes("Sentinel-1"));

  const nisarLegacyKey = taskDataTypeKey({
    category: "scene_download",
    dataset: "NISAR",
    source_provider_id: "asf.catalog",
    name: "Sentinel-1 (2个产品)",
    task_type: null,
  });
  assert.equal(nisarLegacyKey, "NISAR");

  const s1Key = taskDataTypeKey({
    category: "scene_download",
    dataset: "SENTINEL-1",
    source_provider_id: "asf.catalog",
    name: "Sentinel-1 (2个产品)",
  });
  assert.equal(s1Key, "Sentinel-1");
});

test("nisarSubsetPlanSummary renders real subset parameters without repeating Range Subset badge copy and localizes across zh-CN/en/ja", () => {
  const canonicalIntentJson = JSON.stringify({
    selected_frequency: "A",
    selected_frequencies: ["A", "B"],
    selected_polarizations: ["HH", "HV"],
  });
  const v2Task = {
    task_type: "nisar_subset",
    dataset: "sar.nisar.l.rslc.validated.v1",
    items: [
      {
        metadata: {
          nisar_subset_prepared_intent_v2_envelope: {
            envelope_contract: "NisarSubsetPreparedIntentEnvelopeV2",
            schema_version: 2,
            canonical_intent_json: canonicalIntentJson,
          },
        },
      },
    ],
  };

  try {
    setCurrentLocale("zh-CN");
    assert.equal(nisarSubsetPlanSummary(v2Task), "频段 A+B · 极化 HH+HV");

    setCurrentLocale("en");
    assert.equal(nisarSubsetPlanSummary(v2Task), "Band A+B · Pol HH+HV");

    setCurrentLocale("ja");
    assert.equal(nisarSubsetPlanSummary(v2Task), "バンド A+B · 偏波 HH+HV");
  } finally {
    setCurrentLocale("zh-CN");
  }

  // Without envelope or metadata parameters, omit line cleanly instead of repeating Range Subset copy
  const withoutEnvelope = nisarSubsetPlanSummary({
    task_type: "nisar_subset",
    dataset: "sar.nisar.l.rslc.validated.v1",
  });
  assert.equal(withoutEnvelope, null);

  // Multi-level subset (e.g. GSLC/GUNW) parameters from metadata
  const multiLevel = nisarSubsetPlanSummary(
    {
      dataset: "nisar_hdf5_subset",
      source_provider_id: "nisar_hdf5_subset",
    },
    {
      metadata: {
        subset_frequencies: ["frequencyA"],
        subset_datasets: ["HH", "HV"],
      },
    },
  );
  assert.equal(multiLevel, "频段 A · 极化 HH+HV");
});

test("normalizeTaskDisplayName normalizes legacy and current NISAR titles strictly to 'NISAR'", () => {
  const rawTitles = [
    "NISAR",
    "NISAR L-Band SAR · 整景下载 (2个产品)",
    "NISAR L-Band 暂行 RSLC · 字节区间裁剪 (2个产品)",
    "NISAR S-Band RSLC · 字节区间裁剪",
    "NISAR S-Band RSLC · 字节区间裁剪 (2个产品)",
    "NISAR_S1_PR_RSLC",
  ];
  for (const name of rawTitles) {
    assert.equal(
      normalizeTaskDisplayName({
        category: "scene_download",
        name,
        dataset: "sar.nisar.s.ssar.rslc.v1",
        task_type: "nisar_subset",
      }),
      "NISAR",
    );
  }

  assert.deepEqual(
    taskProductBadgeMeta({
      category: "scene_download",
      dataset: "sar.nisar.s.rslc.provisional.v1",
      task_type: "nisar_complete",
    }),
    { label: "S-Band · RSLC", isSubset: false, modeLabel: null },
  );
});

test("Mixed-level NISAR task reports combined levels instead of only item 0, and Sentinel-1 S1A/S1B never misclassify as NISAR", () => {
  const mixedMeta = nisarTaskHierarchyMeta(
    {
      category: "scene_download",
      dataset: "NISAR",
      task_type: "nisar_subset",
    },
    [
      { display_name: "NISAR_L1_PR_RSLC_038_038_A_166_2005_DHDH_A_20261213T211139.h5" },
      { display_name: "NISAR_L2_PR_GSLC_038_038_A_166_2005_DHDH_A_20261213T211139.h5" },
    ],
  );
  assert.deepEqual(mixedMeta, {
    band: "L-Band",
    bands: ["L-Band"],
    productType: null,
    productTypes: ["RSLC", "GSLC"],
    attributeLabel: "L-Band · RSLC / GSLC",
    isSubset: true,
  });

  // Sentinel-1 S1A_/S1B_/Sentinel-1 inputs must NEVER be misclassified as NISAR
  const sentinel1Cases = [
    { category: "scene_download", dataset: "S1A_IW_SLC__1SDV_20260101T000000", name: "S1A_IW_SLC__1SDV_20260101T000000" },
    { category: "scene_download", dataset: "S1B_IW_GRDH_1SDV_20260101T000000", name: "Sentinel-1 GRD" },
    { category: "scene_download", dataset: "SENTINEL-1", provider: "ASF", task_type: "sentinel1_slc", name: "S1A_IW_SLC_20260101" },
  ];
  for (const s1 of sentinel1Cases) {
    assert.equal(isNisarRadarTask(s1), false);
    assert.notEqual(taskDataTypeKey(s1), "NISAR");
    assert.equal(nisarTaskHierarchyMeta(s1), null);
  }
});

test("Legacy nisar_sband / nisar_lband and title-only subset rows normalize to NISAR pill, title, band/level, and scissor subset badge", () => {
  const legacySBandTitleOnlySubset = {
    category: "scene_download",
    dataset: "nisar_sband",
    provider: "nisar_sband",
    task_type: null,
    name: "NISAR S-Band RSLC · 字节区间裁剪",
  };
  assert.equal(isNisarRadarTask(legacySBandTitleOnlySubset), true);
  assert.equal(taskDataTypeKey(legacySBandTitleOnlySubset), "NISAR");
  assert.equal(normalizeTaskDisplayName(legacySBandTitleOnlySubset), "NISAR");
  assert.deepEqual(nisarTaskHierarchyMeta(legacySBandTitleOnlySubset), {
    band: "S-Band",
    bands: ["S-Band"],
    productType: "RSLC",
    productTypes: ["RSLC"],
    attributeLabel: "S-Band · RSLC",
    isSubset: true,
  });

  const legacyLBandFull = {
    category: "scene_download",
    dataset: "nisar_lband",
    provider: "ASF",
    task_type: null,
    name: "NISAR L-Band GSLC",
  };
  assert.equal(taskDataTypeKey(legacyLBandFull), "NISAR");
  assert.equal(normalizeTaskDisplayName(legacyLBandFull), "NISAR");
  assert.deepEqual(nisarTaskHierarchyMeta(legacyLBandFull), {
    band: "L-Band",
    bands: ["L-Band"],
    productType: "GSLC",
    productTypes: ["GSLC"],
    attributeLabel: "L-Band · GSLC",
    isSubset: false,
  });
});

test("Explicit Sentinel-1 S1A/S1B/S1C datasets named 'NISAR comparison' classify as Sentinel-1, not NISAR", () => {
  const s1aNamedNisar = {
    category: "scene_download",
    dataset: "S1A_IW_SLC__1SDV_20260101T000000",
    provider: "ASF",
    source_provider_id: "asf.sentinel1",
    name: "NISAR comparison",
  };
  assert.equal(isNisarRadarTask(s1aNamedNisar), false);
  assert.equal(taskDataTypeKey(s1aNamedNisar), "Sentinel-1");
  assert.equal(nisarTaskHierarchyMeta(s1aNamedNisar), null);

  const s1bNamedNisar = {
    category: "scene_download",
    dataset: "S1B_IW_GRDH_1SDV_20260101T000000",
    provider: "ASF",
    name: "NISAR comparison",
  };
  assert.equal(isNisarRadarTask(s1bNamedNisar), false);
  assert.equal(taskDataTypeKey(s1bNamedNisar), "Sentinel-1");

  const s1cNamedNisar = {
    category: "scene_download",
    dataset: "Sentinel-1",
    source_provider_id: "asf.catalog",
    task_type: "sentinel1_slc",
    name: "NISAR comparison",
  };
  assert.equal(isNisarRadarTask(s1cNamedNisar), false);
  assert.equal(taskDataTypeKey(s1cNamedNisar), "Sentinel-1");
});

test("Partial-page (>100 items) NISAR task without authoritative task-level product type does not mislabel from page 0", () => {
  const partial120Task = {
    category: "scene_download",
    dataset: "NISAR",
    provider: "ASF",
    source_provider_id: "asf.nasa.earthdata",
    task_type: "nisar_subset",
    items_count: 120,
    name: "NISAR",
  };
  const page0Items = Array.from({ length: 100 }, (_, i) => ({
    display_name: `NISAR_L1_PR_RSLC_038_038_A_${String(i).padStart(3, "0")}.h5`,
  }));
  const partialMeta = nisarTaskHierarchyMeta(partial120Task, page0Items, {
    loadedCount: 100,
    totalCount: 120,
  });
  assert.deepEqual(partialMeta, {
    band: "L-Band",
    bands: ["L-Band"],
    productType: null,
    productTypes: [],
    attributeLabel: "L-Band",
    isSubset: true,
  });
});

test("101-item NISAR task with 100 decodable S-Band RSLC items and 1 opaque item or scene ID never claims single S-Band · RSLC", () => {
  const opaqueFinalItems = [
    ...Array.from({ length: 100 }, (_, i) => ({
      display_name: `NISAR_S1_PR_RSLC_038_038_A_${String(i).padStart(3, "0")}.h5`,
    })),
    { display_name: "opaque-granule-101" },
  ];
  const base101Task = {
    category: "scene_download",
    dataset: "NISAR",
    task_type: "nisar_subset",
    items_count: 101,
    name: "NISAR",
  };
  assert.deepEqual(
    nisarTaskHierarchyMeta(base101Task, opaqueFinalItems, {
      loadedCount: 101,
      totalCount: 101,
    }),
    {
      band: null,
      bands: [],
      productType: null,
      productTypes: [],
      attributeLabel: null,
      isSubset: true,
    },
  );

  // Even when provider identifies Bhoonidhi (S-Band catalog), 100/101 decodable product levels must NOT emit RSLC
  assert.deepEqual(
    nisarTaskHierarchyMeta(
      { ...base101Task, provider: "ISRO Bhoonidhi" },
      opaqueFinalItems,
      { loadedCount: 101, totalCount: 101 },
    ),
    {
      band: "S-Band",
      bands: ["S-Band"],
      productType: null,
      productTypes: [],
      attributeLabel: "S-Band",
      isSubset: true,
    },
  );

  // Opaque entry inside task.scene_ids also blocks single S-Band / RSLC inference
  assert.deepEqual(
    nisarTaskHierarchyMeta({
      ...base101Task,
      scene_ids: [
        ...Array.from({ length: 100 }, (_, i) => `NISAR_S1_PR_RSLC_038_038_A_${String(i).padStart(3, "0")}.h5`),
        "opaque-scene-101",
      ],
    }),
    {
      band: null,
      bands: [],
      productType: null,
      productTypes: [],
      attributeLabel: null,
      isSubset: true,
    },
  );

  // Only when all 101/101 items decode cleanly does item aggregation emit S-Band · RSLC
  assert.deepEqual(
    nisarTaskHierarchyMeta(base101Task, [
      ...opaqueFinalItems.slice(0, 100),
      { display_name: "NISAR_S1_PR_RSLC_038_038_A_100.h5" },
    ]),
    {
      band: "S-Band",
      bands: ["S-Band"],
      productType: "RSLC",
      productTypes: ["RSLC"],
      attributeLabel: "S-Band · RSLC",
      isSubset: true,
    },
  );
});

test("Explicit non-NISAR mission tokens in provider or task_type override free-form 'NISAR comparison' name", () => {
  const nonNisarCases = [
    {
      category: "scene_download",
      provider: "Sentinel-1",
      dataset: "SLC",
      name: "NISAR comparison",
    },
    {
      category: "scene_download",
      provider: "S1C",
      dataset: "SLC",
      name: "NISAR comparison",
    },
    {
      category: "scene_download",
      provider: "Landsat",
      dataset: "SLC",
      name: "NISAR comparison",
    },
    {
      category: "scene_download",
      task_type: "alos2_palsar",
      dataset: "SLC",
      name: "NISAR comparison",
    },
    {
      category: "scene_download",
      provider: "Copernicus DEM",
      dataset: "DEM_30M",
      name: "NISAR comparison",
    },
    {
      category: "scene_download",
      task_type: "viirs_vnp46",
      dataset: "VNP46A1",
      name: "NISAR comparison",
    },
  ];
  for (const task of nonNisarCases) {
    assert.equal(isNisarRadarTask(task), false, `Expected non-NISAR for ${JSON.stringify(task)}`);
    assert.notEqual(taskDataTypeKey(task), "NISAR", `Expected non-NISAR pill for ${JSON.stringify(task)}`);
    assert.equal(nisarTaskHierarchyMeta(task), null);
  }
});

test("Overlapping scene_items and extraItems (100 decodable S-Band RSLC + 1 opaque) never double-count to emit S-Band · RSLC", () => {
  const shared101Items = [
    ...Array.from({ length: 100 }, (_, i) => ({
      item_id: `nisar-s-${i}`,
      display_name: `NISAR_S1_PR_RSLC_038_038_A_${String(i).padStart(3, "0")}.h5`,
    })),
    {
      item_id: "nisar-s-opaque",
      display_name: "opaque-granule-101",
    },
  ];
  const overlappingTask = {
    category: "scene_download",
    dataset: "NISAR",
    task_type: "nisar_subset",
    items_count: 101,
    name: "NISAR",
    scene_items: shared101Items,
    items: shared101Items,
  };
  assert.deepEqual(
    nisarTaskHierarchyMeta(overlappingTask, shared101Items, {
      loadedCount: 101,
      totalCount: 101,
    }),
    {
      band: null,
      bands: [],
      productType: null,
      productTypes: [],
      attributeLabel: null,
      isSubset: true,
    },
  );
  assert.deepEqual(
    nisarTaskHierarchyMeta(
      { ...overlappingTask, provider: "ISRO Bhoonidhi" },
      shared101Items,
      { loadedCount: 101, totalCount: 101 },
    ),
    {
      band: "S-Band",
      bands: ["S-Band"],
      productType: null,
      productTypes: [],
      attributeLabel: "S-Band",
      isSubset: true,
    },
  );
  // Even without explicit items_count / loadedCount, 1 opaque entry in overlapping arrays must remain incomplete
  assert.deepEqual(
    nisarTaskHierarchyMeta(
      {
        category: "scene_download",
        dataset: "NISAR",
        task_type: "nisar_subset",
        name: "NISAR",
        scene_items: shared101Items,
      },
      shared101Items,
    ),
    {
      band: null,
      bands: [],
      productType: null,
      productTypes: [],
      attributeLabel: null,
      isSubset: true,
    },
  );
  // Unequal overlapping sources without explicit totals: 100-item decoded extraItems prefix
  // must NEVER override a 101-item scene_items containing 1 opaque final entry.
  assert.deepEqual(
    nisarTaskHierarchyMeta(
      {
        category: "scene_download",
        dataset: "NISAR",
        task_type: "nisar_subset",
        name: "NISAR",
        scene_items: shared101Items,
      },
      shared101Items.slice(0, 100),
    ),
    {
      band: null,
      bands: [],
      productType: null,
      productTypes: [],
      attributeLabel: null,
      isSubset: true,
    },
  );
});

test("taskScienceParamSummary extracts real scientific parameters across all categories and locales without cloud cover or hallucinated defaults", () => {
  try {
    // 1. Multi-scene full-scene NISAR RSLC (DHDH) & S-Band (CRNA)
    const fullNisarL = {
      category: "scene_download",
      dataset: "NISAR",
      source_provider_id: "asf.catalog",
      task_type: "nisar_complete",
      items_count: 2,
      scene_ids: [
        "NISAR_L1_PR_RSLC_034_112_A_018_2005_DHDH_A_20261213T211139_20261213T211213_P05036_N_F_J_001.h5",
        "NISAR_L1_PR_RSLC_034_112_A_019_2005_DHDH_A_20261213T211213_20261213T211247_P05036_N_F_J_001.h5",
      ],
    };
    setCurrentLocale("zh-CN");
    assert.equal(taskScienceParamSummary(fullNisarL), "频段 A+B · 极化 HH+HV · 升轨 · Track 112");
    setCurrentLocale("en");
    assert.equal(taskScienceParamSummary(fullNisarL), "Band A+B · Pol HH+HV · Ascending · Track 112");
    setCurrentLocale("ja");
    assert.equal(taskScienceParamSummary(fullNisarL), "バンド A+B · 偏波 HH+HV · 昇交軌道 · Track 112");

    setCurrentLocale("zh-CN");
    const fullNisarS = {
      category: "scene_download",
      dataset: "bhoonidhi_sband_products",
      source_provider_id: "open_geodata.bhoonidhi_sband_products",
      task_type: "nisar_complete",
      items_count: 1,
      items: [
        {
          display_name: "NISAR_S1_PR_RSLC_029_077_D_086_2500_CRNA_A_20260830T132132.h5",
          metadata: { properties: { Polarization: "CP", Node: "Descending", Track: 77 } },
        },
      ],
    };
    assert.equal(taskScienceParamSummary(fullNisarS), "频段 A · 极化 RH+RV · 降轨 · Track 77");

    // Verify all official NISAR 4-char polarization codes
    const polCases: Array<[string, string]> = [
      ["DHNA", "频段 A · 极化 HH+HV"],
      ["DVDV", "频段 A+B · 极化 VV+VH"],
      ["DVNA", "频段 A · 极化 VV+VH"],
      ["SHNA", "频段 A · 极化 HH"],
      ["SHSH", "频段 A+B · 极化 HH"],
      ["SVNA", "频段 A · 极化 VV"],
      ["SVSV", "频段 A+B · 极化 VV"],
      ["QPDH", "频段 A+B · 极化 HH+HV+VH+VV"],
      ["QPNA", "频段 A · 极化 HH+HV+VH+VV"],
      ["QPSH", "频段 A+B · 极化 HH+HV+VH+VV"],
      ["CLNA", "频段 A · 极化 LH+LV"],
    ];
    for (const [code, expectedPrefix] of polCases) {
      const res = taskScienceParamSummary({
        category: "scene_download",
        dataset: "NISAR",
        task_type: "nisar_complete",
        scene_ids: [`NISAR_L1_PR_RSLC_034_112_A_018_2005_${code}_A_20261213T211139.h5`],
      });
      assert.ok(res?.startsWith(expectedPrefix), `Expected ${code} -> ${expectedPrefix}, got ${res}`);
    }

    // 2. Multi-scene mixed NISAR subset
    const mixedSubset = taskScienceParamSummary({
      category: "scene_download",
      dataset: "NISAR",
      task_type: "nisar_subset",
      items: [
        { metadata: { subset_frequencies: ["frequencyA"], subset_polarizations: ["HH"] } },
        { metadata: { subset_frequencies: ["frequencyA", "frequencyB"], subset_polarizations: ["HH", "HV"] } },
      ],
    });
    assert.equal(mixedSubset, "频段 A/A+B · 极化 HH/HH+HV");

    // 3. Sentinel-1 & Other SAR (single & multi-scene, Burst, OPERA, ALOS-2)
    assert.equal(
      taskScienceParamSummary({
        category: "scene_download",
        dataset: "SAR.SENTINEL-1.SLC",
        task_type: "sentinel1_slc",
        scene_ids: ["S1D_IW_SLC__1SDV_20261201T000000"],
      }),
      "模式 IW · 极化 VV+VH",
    );
    assert.equal(
      taskScienceParamSummary({
        category: "scene_download",
        dataset: "SENTINEL-1",
        task_type: "sentinel1_slc",
        items: [
          {
            display_name: "S1A_IW_SLC__1SDV_20261201T000000",
            metadata: { flight_direction: "ASCENDING", relative_orbit: 128 },
          },
          {
            display_name: "S1B_IW_SLC__1SSV_20261207T000000",
            metadata: { flight_direction: "ASCENDING", relative_orbit: 128 },
          },
        ],
      }),
      "模式 IW · 极化 VV+VH/VV · 升轨 · Track 128",
    );
    assert.equal(
      taskScienceParamSummary({
        category: "scene_download",
        dataset: "opera_rtc_s1",
        source_provider_id: "science.opera.rtc-s1.v1",
        items: [
          {
            display_name: "OPERA_L2_RTC-S1_T040-084321-IW1_20230615T000000",
            metadata: { polarizations: ["VV", "VH"], flight_direction: "DESCENDING" },
          },
        ],
      }),
      "模式 IW · 条带 IW1 · 极化 VV+VH · 降轨 · Track 40",
    );
    assert.equal(
      taskScienceParamSummary({
        category: "scene_download",
        dataset: "ALOS-2",
        items: [
          {
            display_name: "ALOS2123456789-260101",
            metadata: { beam_mode: "WBD", polarizations: ["HH", "HV"], flight_direction: "ASCENDING", path: 42 },
          },
        ],
      }),
      "模式 WBD · 极化 HH+HV · 升轨 · Track 42",
    );

    // 4. Optical (Sentinel-2, Landsat) — strictly NO cloud cover!
    const landsatMulti = taskScienceParamSummary({
      category: "scene_download",
      dataset: "optical.landsat.c2.l2",
      source_provider_id: "optical.landsat.c2.l2",
      frozen_search_params: {
        resource_id: "science.landsat.c2-l2.v1",
        aoi_name: "Study",
        filters: { cloud_cover_lte: 20 },
      },
      items: [
        {
          display_name: "LC08_L2SP_123039_20261101_20261108_02_T1",
          metadata: { spacecraft: "landsat_8", cloud_cover: 12.5, "eo:cloud_cover": 12.5 },
        },
        {
          display_name: "LC09_L2SP_123039_20261109_20261116_02_T1",
          metadata: { spacecraft: "landsat_9", cloud_cover: 4.2, "eo:cloud_cover": 4.2 },
        },
      ],
    });
    assert.equal(landsatMulti, "平台 L8/L9 · 全波段");
    assert.ok(!landsatMulti?.includes("云量") && !landsatMulti?.toLowerCase().includes("cloud"));
    assert.ok(!landsatMulti?.includes("12.5") && !landsatMulti?.includes("4.2") && !landsatMulti?.includes("20"));

    const s2BandSubset = taskScienceParamSummary({
      category: "scene_download",
      dataset: "optical.sentinel-2.l2a",
      task_type: "sentinel2_band_subset",
      items_unit: "files",
      items: [
        { display_name: "S2A_MSIL2A_20261201_B02_10m.jp2", metadata: { delivery_asset_key: "B2", cloud_cover: 9.5 } },
        { display_name: "S2A_MSIL2A_20261201_B03_10m.jp2", metadata: { delivery_asset_key: "B3", cloud_cover: 9.5 } },
        { display_name: "S2A_MSIL2A_20261201_B04_10m.jp2", metadata: { delivery_asset_key: "B4", cloud_cover: 9.5 } },
        { display_name: "S2A_MSIL2A_20261201_B08_10m.jp2", metadata: { delivery_asset_key: "B8", cloud_cover: 9.5 } },
      ],
    });
    assert.equal(s2BandSubset, "平台 S2A · 波段 B2/B3/B4/B8");

    // Optical subset with no loaded items must NOT guess bands or full bands
    assert.equal(
      taskScienceParamSummary({
        category: "scene_download",
        dataset: "optical.sentinel-2.l2a",
        task_type: "sentinel2_band_subset",
      }),
      null,
    );

    // 5. DEM (resolution, explicit vertical datum, output formats)
    assert.equal(
      taskScienceParamSummary({ category: "dem_convert", dataset: "SRTM_GL1_ELLIPSOIDAL" }),
      "30m · 椭球高 (WGS84)",
    );
    assert.equal(
      taskScienceParamSummary({
        category: "dem_convert",
        dataset: "COP30",
        items: [
          {
            metadata: {
              convert_to_wgs84_ellipsoid: true,
              export_sarscape: true,
              dem_deliverables: [
                { role: "raw_dem", path: "/tmp/cop30.tif", size_bytes: 1024 },
                { role: "ellipsoid_dem", path: "/tmp/cop30_ell.tif", size_bytes: 1024 },
                { role: "sarscape_dem", path: "/tmp/cop30_dem", size_bytes: 2048 },
              ],
            },
          },
        ],
      }),
      "30m · 椭球高 (WGS84) · GeoTIFF/SARscape",
    );
    assert.equal(
      taskScienceParamSummary({
        category: "dem_convert",
        dataset: "COP30",
        items: [{ metadata: { convert_to_wgs84_ellipsoid: false, export_sarscape: false } }],
      }),
      "30m · 正高 (EGM2008)",
    );
    assert.equal(
      taskScienceParamSummary({
        category: "dem_convert",
        dataset: "COP30",
        items: [{ metadata: { convert_to_wgs84_ellipsoid: false, export_sarscape: false, output_mode: "raw" } }],
      }),
      "30m · 正高 (EGM2008) · GeoTIFF",
    );
    assert.equal(taskScienceParamSummary({ category: "dem_convert", dataset: "COP90" }), "90m");

    // 6. Atmosphere (GACOS & ERA5)
    assert.equal(
      taskScienceParamSummary({
        category: "scene_download",
        source_provider_id: "gacos.webform",
        dataset: "GACOS",
        items: [
          {
            payload: { hour: 6, minute: 0, output_format: "geotiff", dates: ["2026-11-01", "2026-11-13"] },
          },
        ],
      }),
      "06:00 UTC · GeoTIFF · 2 个日期",
    );
    assert.equal(
      taskScienceParamSummary({
        category: "scene_download",
        dataset: "atmospheric.era5.reanalysis.v1",
        items: [
          {
            metadata: { variables: ["2m_temperature", "total_precipitation"], utc_hour: 12, dates: ["2026-11-01"] },
          },
        ],
      }),
      "变量 2m_temperature/total_precipitation · 12:00 UTC · 1 个日期",
    );

    // 7. Mixed >3 unique values truncation across zh-CN / en / ja
    const manyTracksTask = {
      category: "scene_download",
      dataset: "SENTINEL-1",
      task_type: "sentinel1_slc",
      items: [
        { display_name: "S1A_IW_SLC__1SDV_20260101", metadata: { relative_orbit: 10 } },
        { display_name: "S1A_IW_SLC__1SDV_20260102", metadata: { relative_orbit: 20 } },
        { display_name: "S1A_IW_SLC__1SDV_20260103", metadata: { relative_orbit: 30 } },
        { display_name: "S1A_IW_SLC__1SDV_20260104", metadata: { relative_orbit: 40 } },
      ],
    };
    setCurrentLocale("zh-CN");
    assert.equal(taskScienceParamSummary(manyTracksTask), "模式 IW · 极化 VV+VH · Track 10/20 等 2 项");
    setCurrentLocale("en");
    assert.equal(taskScienceParamSummary(manyTracksTask), "Mode IW · Pol VV+VH · Track 10/20 +2 more");
    setCurrentLocale("ja");
    assert.equal(taskScienceParamSummary(manyTracksTask), "モード IW · 偏波 VV+VH · Track 10/20 ほか 2 件");
    setCurrentLocale("zh-CN");

    // 8. Companion orbit POEORB returns null
    assert.equal(
      taskScienceParamSummary({
        category: "scene_download",
        dataset: "POEORB",
        auxiliary_kind: "AUX_POEORB",
        source_provider_id: "orbit.sentinel-1.poeorb.v1",
        scene_ids: ["S1A_OPER_AUX_POEORB_OPOD_20261201T000000.EOF"],
      }),
      null,
    );

    // 9. Codex review negative/regression cases:
    // 9a. ERA5 strips cloud-cover variables (total_cloud_cover / cloud_cover / cloud_cover_low)
    const era5WithCloud = taskScienceParamSummary({
      category: "scene_download",
      dataset: "atmospheric.era5.reanalysis.v1",
      frozen_search_params: { selected_variables: ["cloud_cover_low"] },
      items: [
        {
          metadata: {
            variables: ["2m_temperature", "total_cloud_cover", "cloud_cover", "total_precipitation"],
            utc_hour: 12,
            dates: ["2026-11-01"],
          },
        },
      ],
    });
    assert.equal(era5WithCloud, "变量 2m_temperature/total_precipitation · 12:00 UTC · 1 个日期");
    assert.ok(!era5WithCloud?.toLowerCase().includes("cloud"));
    assert.equal(
      taskScienceParamSummary({
        category: "scene_download",
        dataset: "atmospheric.era5.reanalysis.v1",
        items: [{ metadata: { variables: ["total_cloud_cover"], utc_hour: 6 } }],
      }),
      "06:00 UTC",
    );

    // 9b. Single Sentinel-2 band assets (_B04_10m.jp2, _B8A_20m.jp2, _SCL_20m.jp2) must NOT be labeled 全波段
    const s2SingleBandFile = taskScienceParamSummary({
      category: "scene_download",
      dataset: "optical.sentinel-2.l2a",
      items: [
        {
          display_name: "S2A_MSIL2A_20261201T000000_N0511_R001_T50RKU_20261201T030000_B04_10m.jp2",
        },
      ],
    });
    assert.equal(s2SingleBandFile, "平台 S2A · 波段 B04");
    assert.ok(!s2SingleBandFile?.includes("全波段"));

    const s2MultiBandFiles = taskScienceParamSummary({
      category: "scene_download",
      dataset: "optical.sentinel-2.l2a",
      scene_ids: [
        "S2A_MSIL2A_20261201T000000_N0511_R001_T50RKU_20261201T030000_B08_10m.jp2",
        "S2A_MSIL2A_20261201T000000_N0511_R001_T50RKU_20261201T030000_B8A_20m.jp2",
        "S2A_MSIL2A_20261201T000000_N0511_R001_T50RKU_20261201T030000_SCL_20m.jp2",
      ],
    });
    assert.equal(s2MultiBandFiles, "平台 S2A · 波段 B08/B8A/SCL");
    assert.ok(!s2MultiBandFiles?.includes("全波段"));

    // Genuine full Sentinel-2 archive (.SAFE.zip) IS labeled 全波段
    assert.equal(
      taskScienceParamSummary({
        category: "scene_download",
        dataset: "optical.sentinel-2.l2a",
        items: [
          {
            display_name: "S2A_MSIL2A_20261201T000000_N0511_R001_T50RKU_20261201T030000.SAFE.zip",
          },
        ],
      }),
      "平台 S2A · 全波段",
    );

    // 9c. Landsat SR_B4.TIF / ST_B10.TIF must extract ONLY SR_B4 / ST_B10, never B4/SR_B4
    const landsatBandFiles = taskScienceParamSummary({
      category: "scene_download",
      dataset: "optical.landsat.c2.l2",
      items: [
        { display_name: "LC08_L2SP_123039_20261101_20261108_02_T1_SR_B4.TIF" },
        { display_name: "LC08_L2SP_123039_20261101_20261108_02_T1_ST_B10.TIF" },
      ],
    });
    assert.equal(landsatBandFiles, "平台 L8 · 波段 SR_B4/ST_B10");
    assert.ok(!landsatBandFiles?.includes("全波段"));

    // 9d. Mixed-resolution DEM items (10m + 30m, COP30 + COP90) must render both resolutions
    assert.equal(
      taskScienceParamSummary({
        category: "dem_convert",
        dataset: "COP30",
        items: [
          { metadata: { resolution_m: 10 } },
          { metadata: { resolution_m: 30 } },
        ],
      }),
      "10m/30m",
    );
    assert.equal(
      taskScienceParamSummary({
        category: "dem_convert",
        dataset: "COP30",
        items: [
          { metadata: { dataset: "COP30", convert_to_wgs84_ellipsoid: true } },
          { metadata: { dataset: "COP90", convert_to_wgs84_ellipsoid: true } },
        ],
      }),
      "30m/90m · 椭球高 (WGS84) · GeoTIFF",
    );
  } finally {
    setCurrentLocale("zh-CN");
  }
});

test("taskStitchMeta detects L2 mosaic & RSLC concat for canonical NISAR outputs and explicit flags while rejecting arbitrary non-NISAR names and distinguishing frames from scenes", () => {
  // 1. L2 mosaic cropped with canonical collision-safe filename
  assert.deepEqual(
    taskStitchMeta({
      dataset: "NISAR",
      task_type: "nisar_subset",
      items: [
        {
          destination:
            "/tmp/NISAR_L2_PR_GSLC_037_163_D_F073-074_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001_MOSAIC_SUBSET-a1b2c3d4.h5",
          metadata: {
            mosaic_adjacent_frames: true,
            eostage_mosaic_frames: ["073", "074"],
          },
        },
      ],
    }),
    {
      mode: "l2_mosaic",
      constituentFrames: ["073", "074"],
      frameSpan: "F073-074",
      frameCount: 2,
      sceneCount: null,
    },
  );

  // 2. RSLC concat via V2 envelope flag (even before output filename exists)
  assert.deepEqual(
    taskStitchMeta({
      dataset: "NISAR",
      task_type: "nisar_subset",
      items: [
        {
          metadata: {
            nisar_subset_prepared_intent_v2_envelope: {
              intent: { concat_adjacent_rslc_frames: true },
            },
          },
        },
      ],
    }),
    {
      mode: "rslc_concat",
      constituentFrames: [],
      frameSpan: null,
      frameCount: null,
      sceneCount: null,
    },
  );

  // 3. Future uncropped canonical NISAR stitched filenames (*_MOSAIC.h5 / *_CONCAT.h5)
  assert.deepEqual(
    taskStitchMeta({
      dataset: "NISAR",
      task_type: "nisar_full_scene",
      scene_ids: [
        "NISAR_L1_PR_RSLC_037_112_A_F016-017_4005_DHDH_A_20261206T225743_P05036_N_P_J_001_CONCAT.h5",
      ],
    }),
    {
      mode: "rslc_concat",
      constituentFrames: [],
      frameSpan: "F016-017",
      frameCount: 2,
      sceneCount: null,
    },
  );

  assert.deepEqual(
    taskStitchMeta({
      dataset: "NISAR",
      task_type: "nisar_full_scene",
      scene_ids: [
        "NISAR_L2_PR_GCOV_037_163_D_F073-074_2005_DHDH_A_20261206T225743_MOSAIC.h5",
      ],
    }),
    {
      mode: "l2_mosaic",
      constituentFrames: [],
      frameSpan: "F073-074",
      frameCount: 2,
      sceneCount: null,
    },
  );

  // 4. Multi-date same-frame scenes MUST report distinct frameCount=1 and sceneCount=2 (never conflate!)
  assert.deepEqual(
    taskStitchMeta({
      dataset: "NISAR",
      task_type: "nisar_subset",
      scene_ids: [
        "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001.h5",
        "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261218T225743_20261218T225818_P05036_N_F_J_001.h5",
      ],
      items: [
        {
          metadata: { mosaic_adjacent_frames: true },
        },
      ],
    }),
    {
      mode: "l2_mosaic",
      constituentFrames: ["073"],
      frameSpan: null,
      frameCount: 1,
      sceneCount: 2,
    },
  );

  // 5. Negative: ALOS_PALSAR_MOSAIC and arbitrary non-NISAR *_mosaic*.tif / *_concat*.h5 MUST NOT be classified as stitched
  assert.equal(
    taskStitchMeta({
      dataset: "ALOS_PALSAR_MOSAIC",
      task_type: "scene_download",
      name: "ALOS_PALSAR_MOSAIC_2020",
      scene_ids: ["ALOS_PALSAR_MOSAIC_N30E120"],
    }),
    null,
  );
  assert.equal(
    taskStitchMeta({
      dataset: "COP30",
      task_type: "dem_download",
      name: "region_MOSAIC.h5",
      scene_ids: ["region_mosaic_2025.tif"],
      items: [
        {
          destination: "/tmp/dem_output_mosaic_clip.tif",
          display_name: "custom_concat_output.h5",
        },
      ],
    }),
    null,
  );
});

test("Item 108: taskMultiframeFallbackMeta uses strict static-code allowlist, suppresses arbitrary secrets/paths with spaces, and hides taskStitchMeta", () => {
  // 1. Known static codes map cleanly across zh-CN, en, and ja.
  for (const [locale, expectedIo, expectedGrid, expectedPhase] of [
    ["zh-CN", /读写|HDF5/, /网格/, /相位/],
    ["en", /I\/O|HDF5/, /grid/i, /phase/i],
    ["ja", /入出力|HDF5/, /グリッド/, /位相/],
  ] as const) {
    setCurrentLocale(locale);
    assert.match(
      taskMultiframeFallbackMeta({
        dataset: "NISAR_L1_RSLC",
        task_type: "nisar_subset",
        frozen_search_params: {
          concat_adjacent_rslc_frames: true,
          multiframe_status: "fallback_separate",
          code: "NISAR_RSLC_CONCAT_IO",
        },
      })?.reason ?? "",
      expectedIo,
    );
    assert.match(
      taskMultiframeFallbackMeta({
        dataset: "NISAR_L1_RSLC",
        task_type: "nisar_subset",
        frozen_search_params: {
          concat_adjacent_rslc_frames: true,
          multiframe_status: "fallback_separate",
          code: "NISAR_RSLC_CONCAT_GRID_MISMATCH",
        },
      })?.reason ?? "",
      expectedGrid,
    );
    assert.match(
      taskMultiframeFallbackMeta({
        dataset: "NISAR_L1_RSLC",
        task_type: "nisar_subset",
        frozen_search_params: {
          concat_adjacent_rslc_frames: true,
          multiframe_status: "fallback_separate",
          code: "NISAR_RSLC_CONCAT_PHASE_MISMATCH",
        },
      })?.reason ?? "",
      expectedPhase,
    );
  }
  setCurrentLocale("zh-CN");

  // 2. Arbitrary strings containing bearer tokens, paths with spaces, or URLs MUST be 100% suppressed.
  const hostileStrings = [
    "Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.secret",
    "Failed opening /data/my user/My Downloads/f14.h5",
    "Failed writing C:\\My Docs\\secret folder\\f14.h5",
    "GET https://earthdata.example/granule.h5?token=supersecret",
  ];
  for (const hostile of hostileStrings) {
    const meta = taskMultiframeFallbackMeta({
      dataset: "NISAR_L1_RSLC",
      task_type: "nisar_subset",
      items: [
        {
          destination: "/data/F013_SUBSET.h5",
          metadata: {
            nisar_subset_prepared_intent_v2_envelope: {
              intent: { concat_adjacent_rslc_frames: true },
            },
            multiframe_status: "fallback_separate",
            multiframe_diagnostic: hostile,
          },
        },
      ],
    });
    assert.ok(meta !== null);
    assert.equal(meta.code, null);
    assert.equal(meta.reason, "跨帧一致性校验未通过或合并过程未完成");
    assert.equal(meta.reason.includes("Bearer"), false);
    assert.equal(meta.reason.includes("eyJ"), false);
    assert.equal(meta.reason.includes("my user"), false);
    assert.equal(meta.reason.includes("My Docs"), false);
    assert.equal(meta.reason.includes("supersecret"), false);
    assert.equal(taskStitchMeta({
      dataset: "NISAR_L1_RSLC",
      task_type: "nisar_subset",
      items: [
        {
          metadata: {
            nisar_subset_prepared_intent_v2_envelope: {
              intent: { concat_adjacent_rslc_frames: true },
            },
            multiframe_status: "fallback_separate",
          },
        },
      ],
    }), null);
  }

  // 3. Static code inside persisted task event or live event payload maps cleanly & hides stitch badge.
  const taskWithManifestAndEvent = {
    dataset: "NISAR_L2_GSLC",
    task_type: "nisar_subset",
    frozen_search_params: { mosaic_adjacent_frames: true },
  };
  const evMeta = taskMultiframeFallbackMeta(taskWithManifestAndEvent, null, [
    {
      event_kind: "updated",
      code: "NISAR_L2_MOSAIC_GRID_MISMATCH",
      message_zh: "跨帧合成已自动回退为分景输出 (fallback_separate)",
    },
  ]);
  assert.deepEqual(evMeta, {
    mode: "l2_mosaic",
    code: "NISAR_L2_MOSAIC_GRID_MISMATCH",
    reason: "相邻帧斜距或像元网格不一致",
    frameSpan: null,
    constituentFrames: [],
    fallbackGroupCount: 1,
    completedGroupCount: 0,
    isMixed: false,
  });
  assert.equal(
    taskStitchMeta(taskWithManifestAndEvent, null, [
      { payload: { fallback_separate: true } },
    ]),
    null,
  );
});

test("Sentinel-1 Burst tasks normalize to clean Sentinel-1 title, SLC-BURST badge, canonical IDs, and paired rows", () => {
  const canonicalId = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_ABCD-BURST";
  const burstTask = {
    category: "scene_download",
    dataset: "SLC-BURST",
    provider: "ASF",
    source_provider_id: "asf.catalog",
    name: "Sentinel-1 (132个产品)",
    items_count: 132,
  };

  assert.equal(isSentinel1BurstTask(burstTask), true);
  assert.equal(normalizeTaskDisplayName(burstTask), "Sentinel-1");
  assert.equal(taskDataTypeKey(burstTask), "Sentinel-1");
  assert.deepEqual(taskProductBadgeMeta(burstTask), {
    label: "SLC-BURST",
    isSubset: false,
    modeLabel: null,
  });

  // Newly created Burst task titles never include "(132个产品)".
  const label = humanTaskLabel({
    provider_id: "asf.catalog",
    dataset_id: "SLC-BURST",
    selected_count: 132,
  });
  assert.equal(label.title, "Sentinel-1");

  // All other dataset families omit "(N个产品)" too, and legacy stored suffixes are stripped on render.
  for (const params of [
    { provider_id: "asf.catalog", dataset_id: "SENTINEL-1", task_type: "sentinel1_slc", selected_count: 28, expected: "Sentinel-1" },
    { provider_id: "asf.catalog", dataset_id: "SENTINEL-1", task_type: "sentinel1_grd", selected_count: 6, expected: "Sentinel-1" },
    { provider_id: "nisar_hdf5_subset", dataset_id: "NISAR", selected_count: 4, expected: "NISAR" },
    { provider_id: "podaac.swot", dataset_id: "SWOT", selected_count: 9, expected: "SWOT L2" },
    { provider_id: "sentinel1.orbit", dataset_id: "POEORB", task_type: "orbit", selected_count: 12, expected: "Sentinel-1 精密轨道" },
    { provider_id: "compat.dem", dataset_id: "COP30", selected_count: 4, expected: "Copernicus DEM 30m (GLO-30)" },
    { provider_id: "cdse.odata", dataset_id: "optical.sentinel-2.l2a", selected_count: 5, expected: "Sentinel-2 L2A" },
    { provider_id: "gacos.webform", dataset_id: "GACOS", selected_count: 8, expected: "GACOS 大气延迟申请" },
  ]) {
    assert.equal(humanTaskLabel(params).title, params.expected, `dataset=${params.dataset_id}`);
  }
  assert.equal(
    normalizeTaskDisplayName({ category: "scene_download", name: "Sentinel-1 SLC (28个产品)", dataset: "SENTINEL-1" }),
    "Sentinel-1 SLC",
  );
  assert.equal(
    normalizeTaskDisplayName({ category: "scene_download", name: "Sentinel-2 L2A (5 products)", dataset: "optical.sentinel-2.l2a" }),
    "Sentinel-2 L2A",
  );
  assert.equal(
    normalizeTaskDisplayName({ category: "dem_convert", name: "Copernicus DEM 30m (GLO-30) (4個のプロダクト)", dataset: "COP30" }),
    "Copernicus DEM 30m (GLO-30)",
  );

  // Legacy Store row where dataset is "SENTINEL-1" and only item metadata identifies Burst.
  const legacyTask = {
    category: "scene_download",
    dataset: "SENTINEL-1",
    provider: "ASF",
    source_provider_id: "asf.catalog",
    name: "Sentinel-1 (132个产品)",
    items_count: 132,
  };
  const legacyItems = [
    {
      item_id: "burst-tiff-1",
      display_name: "3.tiff",
      destination: `/downloads/${canonicalId}/3.tiff`,
      metadata: {
        dataset: "SLC-BURST",
        product_family: "BURST",
        product_id: canonicalId,
        asset_basename: "3.tiff",
      },
    },
  ];
  assert.equal(normalizeTaskDisplayName(legacyTask, legacyItems), "Sentinel-1");
  assert.equal(taskProductBadgeMeta(legacyTask, legacyItems).label, "SLC-BURST");

  // Legacy bare filename fallback via destination parent *-BURST folder (no metadata needed).
  assert.equal(
    formatReadableSceneId("3.tiff", null, "item-1", `/downloads/${canonicalId}/3.tiff`),
    canonicalId,
  );
  assert.equal(
    formatReadableSceneId("3.xml", null, "item-2", `/downloads/${canonicalId}/3.xml`),
    canonicalId,
  );

  // Paired grouping merges .tiff + .xml into 1 logical Burst row with combined bytes and member IDs.
  const mapped = taskPageToSceneItems({
    items: [
      {
        status: "active",
        bytes_completed: 5_900_000,
        total_bytes: 121_300_000,
        source_total_bytes: null,
        orbit_recheck: null,
        failure: null,
        destination: `/downloads/${canonicalId}/3.tiff`,
        item: {
          item_id: "burst-item-tiff",
          display_name: "3.tiff",
          metadata: {
            dataset: "SLC-BURST",
            product_family: "BURST",
            product_id: canonicalId,
            asset_basename: "3.tiff",
          },
        },
      },
      {
        status: "completed",
        bytes_completed: 42_000,
        total_bytes: 42_000,
        source_total_bytes: null,
        orbit_recheck: null,
        failure: null,
        destination: `/downloads/${canonicalId}/3.xml`,
        item: {
          item_id: "burst-item-xml",
          display_name: "3.xml",
          metadata: {
            dataset: "SLC-BURST",
            product_family: "BURST",
            product_id: canonicalId,
            asset_basename: "3.xml",
          },
        },
      },
    ],
  });
  const grouped = groupBurstCompanionItems(mapped);
  assert.equal(grouped.length, 1);
  assert.equal(grouped[0]!.scene_id, canonicalId);
  assert.equal(grouped[0]!.status, "running");
  assert.equal(grouped[0]!.done_bytes, 5_942_000);
  assert.equal(grouped[0]!.total_bytes, 121_342_000);
  assert.deepEqual(grouped[0]!.member_item_ids, ["burst-item-tiff", "burst-item-xml"]);
  assert.equal(burstExtensionSummary(grouped[0]!.asset_basenames), ".tiff + .xml");

  // Mixed-state member eligibility: never send retry to completed .tiff when only .xml failed.
  const mixedGrouped = groupBurstCompanionItems([
    {
      ...mapped[0]!,
      status: "completed",
    },
    {
      ...mapped[1]!,
      status: "failed",
    },
  ]);
  assert.deepEqual(eligibleMemberIdsForAction(mixedGrouped[0]!, "retry"), ["burst-item-xml"]);
  assert.deepEqual(eligibleMemberIdsForAction(mixedGrouped[0]!, "pause"), []);
  assert.deepEqual(eligibleMemberIdsForAction(mixedGrouped[0]!, "resume"), []);
  assert.deepEqual(eligibleMemberIdsForAction(mixedGrouped[0]!, "cancel"), []);

  // .tiff completed + .xml cancelled must NEVER report completed; retry targets only .xml.
  const cancelledPair = groupBurstCompanionItems([
    {
      ...mapped[0]!,
      status: "completed",
    },
    {
      ...mapped[1]!,
      status: "cancelled",
    },
  ]);
  assert.equal(cancelledPair[0]!.status, "cancelled");
  assert.deepEqual(eligibleMemberIdsForAction(cancelledPair[0]!, "retry"), ["burst-item-xml"]);

  // Under a paused parent task every non-terminal member is paused: resumable,
  // never pausable, and a failed sibling stays retryable.
  const pausedPair = groupBurstCompanionItems([
    {
      ...mapped[0]!,
      status: "failed",
    },
    {
      ...mapped[1]!,
      status: "queued",
    },
  ]);
  const pausedOptions = { parentPaused: true };
  assert.deepEqual(eligibleMemberIdsForAction(pausedPair[0]!, "pause", pausedOptions), []);
  assert.deepEqual(eligibleMemberIdsForAction(pausedPair[0]!, "resume", pausedOptions), ["burst-item-xml"]);
  assert.deepEqual(eligibleMemberIdsForAction(pausedPair[0]!, "retry", pausedOptions), ["burst-item-tiff"]);
  assert.deepEqual(eligibleMemberIdsForAction(pausedPair[0]!, "resume"), []);
  assert.deepEqual(eligibleMemberIdsForAction(pausedPair[0]!, "pause"), ["burst-item-xml"]);

  // Multi-page Burst task (132 raw items = 66 logical Bursts):
  // when only 2 raw files completed (e.g. Burst A .tiff + Burst B .tiff), NEVER
  // misreport floor(2/2) = 1 completed Burst scene — honestly report 2/132 files!
  const page0Raw = Array.from({ length: 100 }, (_, idx) => {
    const burstIndex = Math.floor(idx / 2);
    const isXml = idx % 2 === 1;
    const gid = `S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_B${String(burstIndex).padStart(3, "0")}-BURST`;
    return {
      item_id: `b-${burstIndex}-${isXml ? "xml" : "tiff"}`,
      scene_id: gid,
      burst_group_key: gid,
      is_burst_asset: true,
      asset_basenames: [isXml ? "3.xml" : "3.tiff"],
      status: !isXml && burstIndex < 2 ? ("completed" as const) : ("queued" as const),
      done_bytes: 0,
      total_bytes: isXml ? null : 100_000_000,
    };
  });
  const page0Grouped = groupBurstCompanionItems(page0Raw);
  assert.equal(page0Grouped.length, 50);
  assert.equal(page0Grouped.filter((item) => item.status === "completed").length, 0);
  assert.deepEqual(
    computeBurstDisplayCounts({
      itemsCount: 132,
      completedItemsCount: 2,
      taskStatus: "running",
      itemsUnit: null,
      isOrbitTask: false,
      isBurstTask: true,
      rawSceneItems: page0Raw,
      groupedSceneItems: page0Grouped,
      hiddenCount: 32,
    }),
    { done: 2, total: 132, unit: "files" },
  );
  // Once the entire multi-page task is completed, exact pair total (66/66 scenes) is known.
  assert.deepEqual(
    computeBurstDisplayCounts({
      itemsCount: 132,
      completedItemsCount: 132,
      taskStatus: "completed",
      itemsUnit: null,
      isOrbitTask: false,
      isBurstTask: true,
      rawSceneItems: page0Raw,
      groupedSceneItems: page0Grouped,
      hiddenCount: 32,
    }),
    { done: 66, total: 66, unit: "scenes" },
  );
  // Non-uniform member count safely falls back to full file count instead of a wrong division.
  assert.deepEqual(
    computeBurstDisplayCounts({
      itemsCount: 131,
      completedItemsCount: 2,
      taskStatus: "running",
      itemsUnit: null,
      isOrbitTask: false,
      isBurstTask: true,
      rawSceneItems: page0Raw,
      groupedSceneItems: page0Grouped,
      hiddenCount: 31,
    }),
    { done: 2, total: 131, unit: "files" },
  );
  // Materialized card_summary burst logical counts resolve collapsed cards accurately with zero IPC.
  assert.deepEqual(
    computeBurstDisplayCounts({
      itemsCount: 6,
      completedItemsCount: 6,
      taskStatus: "completed",
      itemsUnit: "files",
      isOrbitTask: false,
      isBurstTask: true,
      rawSceneItems: undefined,
      groupedSceneItems: undefined,
      hiddenCount: 0,
      burstLogicalCount: 3,
      burstCompletedCount: 3,
    }),
    { done: 3, total: 3, unit: "scenes" },
  );
  // Partial completion uses authoritative burstCompletedCount (0/3 scenes, NOT floor(2/2)=1).
  assert.deepEqual(
    computeBurstDisplayCounts({
      itemsCount: 6,
      completedItemsCount: 2,
      taskStatus: "running",
      itemsUnit: "files",
      isOrbitTask: false,
      isBurstTask: true,
      rawSceneItems: undefined,
      groupedSceneItems: undefined,
      hiddenCount: 0,
      burstLogicalCount: 3,
      burstCompletedCount: 0,
    }),
    { done: 0, total: 3, unit: "scenes" },
  );
  assert.deepEqual(
    computeBurstDisplayCounts({
      itemsCount: 6,
      completedItemsCount: 3,
      taskStatus: "running",
      itemsUnit: "files",
      isOrbitTask: false,
      isBurstTask: true,
      rawSceneItems: undefined,
      groupedSceneItems: undefined,
      hiddenCount: 0,
      burstLogicalCount: 3,
      burstCompletedCount: 1,
    }),
    { done: 1, total: 3, unit: "scenes" },
  );
  // Single-asset burst policy (3 tiffs = 3 logical bursts).
  assert.deepEqual(
    computeBurstDisplayCounts({
      itemsCount: 3,
      completedItemsCount: 2,
      taskStatus: "running",
      itemsUnit: "files",
      isOrbitTask: false,
      isBurstTask: true,
      rawSceneItems: undefined,
      groupedSceneItems: undefined,
      hiddenCount: 0,
      burstLogicalCount: 3,
      burstCompletedCount: 2,
    }),
    { done: 2, total: 3, unit: "scenes" },
  );
});

test("Round 3: fixed-code allowlist rejects unknown prefix codes, latest event per group_id supersedes stale fallback, and mixed groups stay accurate", () => {
  setCurrentLocale("zh-CN");
  try {
    const baseTask = {
      dataset: "NISAR_L1_RSLC",
      task_type: "nisar_subset",
      frozen_search_params: { concat_adjacent_rslc_frames: true },
    };

    // Unknown prefix-only codes must be rejected (mapped to generic reason, code=null).
    const bogusMeta = taskMultiframeFallbackMeta(baseTask, null, [
      {
        sequence: 1,
        item_label: "g1",
        event_kind: "updated",
        code: "NISAR_RSLC_CONCAT_ARBITRARY_SECRET_123",
        message_zh: "跨帧合成已自动回退为分景输出 (fallback_separate)",
      },
    ]);
    assert.ok(bogusMeta !== null);
    assert.equal(bogusMeta.code, null);
    assert.equal(bogusMeta.reason.includes("ARBITRARY_SECRET"), false);

    // Retry succeeding on group g1 supersedes an earlier fallback_separate on g1.
    const retriedEvents = [
      {
        sequence: 20,
        item_label: "g1",
        event_kind: "updated",
        code: null,
        message_zh: "跨帧合成已完成",
      },
      {
        sequence: 10,
        item_label: "g1",
        event_kind: "updated",
        code: "NISAR_RSLC_CONCAT_LOW_OVERLAP_COHERENCE",
        message_zh: "跨帧合成已自动回退为分景输出 (fallback_separate)",
      },
    ];
    const retriedSummary = taskMultiframeSynthesisSummary(baseTask, null, retriedEvents);
    assert.equal(retriedSummary.hasAnyFallback, false);
    assert.equal(retriedSummary.hasAnyCompleted, true);
    assert.equal(retriedSummary.isMixed, false);
    assert.equal(taskMultiframeFallbackMeta(baseTask, null, retriedEvents), null);
    assert.ok(taskStitchMeta(baseTask, null, retriedEvents) !== null);

    // Mixed groups: g1 completed + g2 fallback keeps BOTH stitch badge AND fallback meta.
    const mixedEvents = [
      {
        sequence: 30,
        item_label: "g2",
        event_kind: "updated",
        code: "NISAR_RSLC_CONCAT_INCOMPLETE_GROUP",
        message_zh: "跨帧合成已自动回退为分景输出 (fallback_separate)",
      },
      {
        sequence: 25,
        item_label: "g1",
        event_kind: "updated",
        code: null,
        message_zh: "跨帧合成已完成",
      },
      {
        sequence: 10,
        item_label: "g1",
        event_kind: "updated",
        code: "NISAR_RSLC_CONCAT_LOW_OVERLAP_COHERENCE",
        message_zh: "跨帧合成已自动回退为分景输出 (fallback_separate)",
      },
    ];
    const mixedSummary = taskMultiframeSynthesisSummary(baseTask, null, mixedEvents);
    assert.equal(mixedSummary.hasAnyFallback, true);
    assert.equal(mixedSummary.hasAnyCompleted, true);
    assert.equal(mixedSummary.isMixed, true);
    assert.equal(mixedSummary.completedGroupCount, 1);
    assert.equal(mixedSummary.fallbackGroupCount, 1);
    assert.equal(mixedSummary.fallbackMeta?.code, "NISAR_RSLC_CONCAT_INCOMPLETE_GROUP");
    assert.ok(taskStitchMeta(baseTask, null, mixedEvents) !== null);

    // Round-1 Finding 6: code-only completion events without frozen flags, filename,
    // payload.mode, or message_zh must still resolve taskStitchMeta cleanly.
    const plainTask = {
      task_id: "nisar-code-only-completion",
      items_count: 2,
      scene_ids: [],
    };
    const rslcCodeOnly = taskStitchMeta(plainTask, null, [{ sequence: 1, code: "rslc_concat_completed" }]);
    assert.ok(rslcCodeOnly !== null);
    assert.equal(rslcCodeOnly.mode, "rslc_concat");

    const l2CodeOnly = taskStitchMeta(plainTask, null, [{ sequence: 1, code: "l2_mosaic_completed" }]);
    assert.ok(l2CodeOnly !== null);
    assert.equal(l2CodeOnly.mode, "l2_mosaic");

    assert.equal(
      taskStitchMeta(plainTask, null, [{ sequence: 1, code: "fallback_separate" }]),
      null,
    );
  } finally {
    setCurrentLocale("zh-CN");
  }
});

test("Round-1 Finding 3: resolveSceneFocusBbox normalizes antimeridian/dateline footprints to minimal continuous span", async () => {
  const { resolveSceneFocusBbox } = await import("../../lib/nisarSubsetEstimate.ts");

  // Explicit wrapped bbox [west: 179, east: -179] -> [179, 181] (2 deg span, not globe).
  const wrappedBbox = resolveSceneFocusBbox({
    footprint_bbox: { west: 179.0, south: -17.0, east: -179.0, north: -15.0 },
  });
  assert.ok(wrappedBbox !== null);
  assert.equal(wrappedBbox.west, 179.0);
  assert.equal(wrappedBbox.east, 181.0);
  assert.equal(wrappedBbox.south, -17.0);
  assert.equal(wrappedBbox.north, -15.0);

  // GeoJSON Polygon straddling +/-180 deg -> minimal wrapped span [179, 181].
  const geoWrapped = resolveSceneFocusBbox({
    footprint_geojson: {
      type: "Polygon",
      coordinates: [[[179.0, -17.0], [-179.0, -17.0], [-179.0, -15.0], [179.0, -15.0], [179.0, -17.0]]],
    },
  });
  assert.ok(geoWrapped !== null);
  assert.equal(geoWrapped.west, 179.0);
  assert.equal(geoWrapped.east, 181.0);
  assert.equal(geoWrapped.east - geoWrapped.west, 2.0);

  // Ordinary mid-latitude bbox stays untouched.
  const normal = resolveSceneFocusBbox({
    footprint_bbox: { west: 114.0, south: 30.0, east: 115.5, north: 31.2 },
  });
  assert.deepEqual(normal, { west: 114.0, south: 30.0, east: 115.5, north: 31.2, crs: "EPSG:4326" });

  // Invalid latitude fails closed.
  assert.equal(
    resolveSceneFocusBbox({ footprint_bbox: { west: 10, south: -95, east: 12, north: 10 } }),
    null,
  );

  // Round-2 Finding 5: split dateline bbox [-180, 180] with antimeridian GeoJSON
  // MUST resolve to [179, 181] from GeoJSON instead of collapsing to [180, 180].
  const splitWithGeo = resolveSceneFocusBbox({
    footprint_bbox: { west: -180.0, south: 10.0, east: 180.0, north: 15.0 },
    footprint_geojson: {
      type: "Polygon",
      coordinates: [[[179.0, 10.0], [-179.0, 10.0], [-179.0, 15.0], [179.0, 15.0], [179.0, 10.0]]],
    },
  });
  assert.ok(splitWithGeo !== null);
  assert.equal(splitWithGeo.west, 179.0);
  assert.equal(splitWithGeo.east, 181.0);
  assert.equal(splitWithGeo.south, 10.0);
  assert.equal(splitWithGeo.north, 15.0);

  // Split dateline bbox [-180, 180] inside a Feature wrapper also resolves properly.
  const splitWithFeature = resolveSceneFocusBbox({
    footprint_bbox: { west: -180.0, south: 10.0, east: 180.0, north: 15.0 },
    footprint_geojson: {
      type: "Feature",
      properties: {},
      geometry: {
        type: "Polygon",
        coordinates: [[[178.5, 10.0], [-178.5, 10.0], [-178.5, 14.0], [178.5, 14.0], [178.5, 10.0]]],
      },
    },
  });
  assert.ok(splitWithFeature !== null);
  assert.equal(splitWithFeature.west, 178.5);
  assert.equal(splitWithFeature.east, 181.5);

  // Split dateline bbox [-180, 180] without GeoJSON must NOT collapse to [180, 180].
  const splitNoGeo = resolveSceneFocusBbox({
    footprint_bbox: { west: -180.0, south: 10.0, east: 180.0, north: 15.0 },
  });
  assert.ok(splitNoGeo !== null);
  assert.equal(splitNoGeo.west, -180.0);
  assert.equal(splitNoGeo.east, 180.0);

  // Collapsed [180, 180] bbox falls through to GeoJSON when available.
  const collapsedWithGeo = resolveSceneFocusBbox({
    footprint_bbox: { west: 180.0, south: 10.0, east: 180.0, north: 15.0 },
    footprint_geojson: {
      type: "Polygon",
      coordinates: [[[179.0, 10.0], [-179.0, 10.0], [-179.0, 15.0], [179.0, 15.0], [179.0, 10.0]]],
    },
  });
  assert.ok(collapsedWithGeo !== null);
  assert.equal(collapsedWithGeo.west, 179.0);
  assert.equal(collapsedWithGeo.east, 181.0);

  // Round-3 Finding 2: polygon using strictly -180 and 180 longitudes must NOT
  // wrap to [180, 180] zero span; preserve [-180, 180].
  const antimeridianOnly = resolveSceneFocusBbox({
    footprint_geojson: {
      type: "Polygon",
      coordinates: [[[-180.0, 10.0], [180.0, 10.0], [180.0, 15.0], [-180.0, 15.0], [-180.0, 10.0]]],
    },
  });
  assert.ok(antimeridianOnly !== null);
  assert.equal(antimeridianOnly.west, -180.0);
  assert.equal(antimeridianOnly.east, 180.0);
  assert.equal(antimeridianOnly.south, 10.0);
  assert.equal(antimeridianOnly.north, 15.0);
});

test("PR #106 P1: NISAR L-Band download_url survives source_views round-trip while stripping credential query params", async () => {
  const {
    sceneRowToSnapshotItem,
    projectSnapshotItemToSceneRow,
    sanitizeDownloadUrlForPersistence,
  } = await import("./rowProjection.ts");
  const { asfFullSceneTaskItemFromScene } = await import("../../lib/asfFullSceneTask.ts");

  const cleanUrl =
    "https://datapool.asf.alaska.edu/NISAR_L1_PR_RSLC/NISAR_L1_PR_RSLC_037_155_A_013_20261209.h5";
  const scene = {
    scene_id: "NISAR_L1_PR_RSLC_037_155_A_013_20261209",
    product_key: "NISAR_L1_PR_RSLC_037_155_A_013_20261209",
    product_id: "NISAR_L1_PR_RSLC_037_155_A_013_20261209",
    provider: "asf.nasa.earthdata",
    file_name: "NISAR_L1_PR_RSLC_037_155_A_013_20261209.h5",
    acquisition_datetime: "2026-12-09T22:31:04Z",
    platform: "NISAR",
    product_type: "NISAR_RSLC",
    beam_mode: "",
    polarization: "HH+HV",
    orbit_direction: "Ascending",
    relative_orbit: 37,
    path: 37,
    frame: 13,
    file_size_remote: 1_234_567_890,
    download_url: cleanUrl,
    has_url: true,
    native_metadata: {
      release_tier: "validated",
      product_level: "RSLC",
      short_name: "NISAR_L1_RSLC_BETA_V1",
      collection_concept_id: "C2853145197-ASF",
    },
  };

  // Serialize -> restore -> full-scene task confirmation must succeed cleanly.
  const snapshot = sceneRowToSnapshotItem(scene as any, "asf.nasa.earthdata");
  assert.equal((snapshot.metadata as Record<string, unknown>).download_url, cleanUrl);

  const restored = projectSnapshotItemToSceneRow(snapshot);
  assert.equal(restored.download_url, cleanUrl);
  assert.equal(restored.has_url, true);

  const taskItem = asfFullSceneTaskItemFromScene(restored as any);
  assert.ok(taskItem !== null, "restored NISAR L-Band row must pass asfFullSceneTaskItemFromScene");
  assert.equal(taskItem.download_url, cleanUrl);
  assert.equal(taskItem.file_size_bytes, 1_234_567_890);

  // Credential/token/signature query params and userinfo MUST be stripped while keeping clean path.
  const dirtyUrl =
    "https://user:pass@datapool.asf.alaska.edu/NISAR_L1_PR_RSLC/test.h5?version=1&access_token=secret123&X-Amz-Signature=deadbeef&sig=xyz";
  const sanitized = sanitizeDownloadUrlForPersistence(dirtyUrl);
  assert.equal(sanitized, "https://datapool.asf.alaska.edu/NISAR_L1_PR_RSLC/test.h5?version=1");
  assert.equal(sanitizeDownloadUrlForPersistence("javascript:alert(1)"), null);

  const dirtySnapshot = sceneRowToSnapshotItem(
    { ...scene, download_url: dirtyUrl, native_metadata: { ...scene.native_metadata, download_url: dirtyUrl } } as any,
    "asf.nasa.earthdata",
  );
  assert.equal(
    (dirtySnapshot.metadata as Record<string, unknown>).download_url,
    "https://datapool.asf.alaska.edu/NISAR_L1_PR_RSLC/test.h5?version=1",
  );
});

test("groupBurstCompanionItems disambiguates duplicate readable burst IDs without merging distinct bursts", () => {
  const dupId = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_DUP-BURST";

  // Two distinct .tiff + .xml pairs sharing the same readable burst ID: must stay 2 separate groups with unique keys.
  const twoPairs = groupBurstCompanionItems([
    {
      item_id: "pairA-tiff",
      scene_id: dupId,
      burst_group_key: dupId,
      is_burst_asset: true,
      asset_basenames: ["3.tiff"],
      destination: "/out/slotA/3.tiff",
      status: "completed",
      done_bytes: 100,
      total_bytes: 100,
    },
    {
      item_id: "pairA-xml",
      scene_id: dupId,
      burst_group_key: dupId,
      is_burst_asset: true,
      asset_basenames: ["3.xml"],
      destination: "/out/slotA/3.xml",
      status: "completed",
      done_bytes: 10,
      total_bytes: 10,
    },
    {
      item_id: "pairB-tiff",
      scene_id: dupId,
      burst_group_key: dupId,
      is_burst_asset: true,
      asset_basenames: ["3.tiff"],
      destination: "/out/slotB/3.tiff",
      status: "running",
      done_bytes: 40,
      total_bytes: 100,
    },
    {
      item_id: "pairB-xml",
      scene_id: dupId,
      burst_group_key: dupId,
      is_burst_asset: true,
      asset_basenames: ["3.xml"],
      destination: "/out/slotB/3.xml",
      status: "queued",
      done_bytes: 0,
      total_bytes: 10,
    },
  ]);
  assert.equal(twoPairs.length, 2);
  assert.deepEqual(twoPairs[0]!.member_item_ids, ["pairA-tiff", "pairA-xml"]);
  assert.deepEqual(twoPairs[1]!.member_item_ids, ["pairB-tiff", "pairB-xml"]);
  assert.notEqual(twoPairs[0]!.burst_group_key, twoPairs[1]!.burst_group_key);

  // Two distinct standalone .tiff bursts sharing the same readable ID (no destinations yet) must NOT merge.
  const twoTiffs = groupBurstCompanionItems([
    {
      item_id: "solo-1-tiff",
      scene_id: dupId,
      burst_group_key: dupId,
      is_burst_asset: true,
      asset_basenames: ["3.tiff"],
      status: "completed",
      done_bytes: 100,
      total_bytes: 100,
    },
    {
      item_id: "solo-2-tiff",
      scene_id: dupId,
      burst_group_key: dupId,
      is_burst_asset: true,
      asset_basenames: ["3.tiff"],
      status: "queued",
      done_bytes: 0,
      total_bytes: 100,
    },
  ]);
  assert.equal(twoTiffs.length, 2);
  assert.notEqual(twoTiffs[0]!.burst_group_key, twoTiffs[1]!.burst_group_key);
});
