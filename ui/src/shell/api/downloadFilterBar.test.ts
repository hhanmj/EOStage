import test from "node:test";
import assert from "node:assert/strict";
import { setCurrentLocale } from "../../i18n/index.ts";
import {
  isInternalDatasetId,
  isNisarRadarTask,
  nisarSubsetPlanSummary,
  nisarTaskHierarchyMeta,
  normalizeTaskDisplayName,
  shouldHideRedundantDatasetToken,
  taskDataTypeKey,
  taskDataTypeLabel,
  taskProductBadgeMeta,
} from "../../components/desktop/downloadFilterLogic.ts";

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

  await t.test("Sentinel-1 家族细分 SLC 与 GRD", () => {
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "Sentinel-1", name: "Sentinel-1 SLC 5 景批次" }),
      "Sentinel-1 SLC"
    );
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "Sentinel-1 SLC", name: "下载任务" }),
      "Sentinel-1 SLC"
    );
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "Sentinel-1", name: "Sentinel-1 GRD 3 景批次" }),
      "Sentinel-1 GRD"
    );
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "Sentinel-1 GRD", name: "GRD 下载" }),
      "Sentinel-1 GRD"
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
    { label: "Sentinel-1 SLC", isSubset: false, modeLabel: null }
  );
  assert.deepEqual(
    taskProductBadgeMeta({
      category: "scene_download",
      dataset: "SENTINEL-1",
      task_type: "sentinel1_grd",
    }),
    { label: "Sentinel-1 GRD", isSubset: false, modeLabel: null }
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
  assert.equal(taskDataTypeKey(s1aNamedNisar), "Sentinel-1 SLC");
  assert.equal(nisarTaskHierarchyMeta(s1aNamedNisar), null);

  const s1bNamedNisar = {
    category: "scene_download",
    dataset: "S1B_IW_GRDH_1SDV_20260101T000000",
    provider: "ASF",
    name: "NISAR comparison",
  };
  assert.equal(isNisarRadarTask(s1bNamedNisar), false);
  assert.equal(taskDataTypeKey(s1bNamedNisar), "Sentinel-1 GRD");

  const s1cNamedNisar = {
    category: "scene_download",
    dataset: "Sentinel-1",
    source_provider_id: "asf.catalog",
    task_type: "sentinel1_slc",
    name: "NISAR comparison",
  };
  assert.equal(isNisarRadarTask(s1cNamedNisar), false);
  assert.equal(taskDataTypeKey(s1cNamedNisar), "Sentinel-1 SLC");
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
