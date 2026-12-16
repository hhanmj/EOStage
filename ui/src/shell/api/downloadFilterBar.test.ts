import test from "node:test";
import assert from "node:assert/strict";
import { setCurrentLocale } from "../../i18n/index.ts";
import {
  isInternalDatasetId,
  nisarSubsetPlanSummary,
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

  await t.test("NISAR 家族细分 L 与 S 波段", () => {
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "NISAR L", name: "NISAR L波段 2 景批次" }),
      "NISAR L"
    );
    assert.equal(
      taskDataTypeKey({ category: "scene_download", dataset: "NISAR", name: "NISAR S波段 1 景" }),
      "NISAR S"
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

test("taskProductBadgeMeta 细分 Sentinel-1 SLC/GRD 与 NISAR S/L 裁剪/完整标识", () => {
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
    { label: "NISAR S · 字节区间裁剪", isSubset: true, modeLabel: "字节区间裁剪 (HTTP Range Subset)" }
  );
  assert.deepEqual(
    taskProductBadgeMeta({
      category: "scene_download",
      dataset: "sar.nisar.l.rslc.provisional.v1",
      task_type: "nisar_complete",
    }),
    { label: "NISAR L · 整景下载", isSubset: false, modeLabel: "整景下载 (Full Archive)" }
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

test("Extended Bhoonidhi datasets classify cleanly and never collapse into NISAR S", () => {
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "bhoonidhi_eos04_mrs_l2b" }), "EOS-04 L2B");
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "bhoonidhi_resourcesat_liss4" }), "LISS-4");
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "bhoonidhi_irs1a_liss" }), "IRS-1A");
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "bhoonidhi_eos04_sm" }), "EOS-04 土壤湿度");
  assert.equal(taskDataTypeKey({ category: "scene_download", dataset: "bhoonidhi_sband_products" }), "NISAR S");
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

test("nisarSubsetPlanSummary decodes canonical_intent_json frequency/polarization and avoids dead detail copy", () => {
  const canonicalIntentJson = JSON.stringify({
    selected_frequency: "A",
    selected_frequencies: ["A", "B"],
    selected_polarizations: ["HH", "HV"],
  });
  const withCanonical = nisarSubsetPlanSummary({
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
  });
  assert.equal(
    withCanonical,
    "字节区间裁剪 (HTTP Range Subset) · 频段 A+B · 极化 HH+HV",
  );

  const withoutEnvelope = nisarSubsetPlanSummary({
    task_type: "nisar_subset",
    dataset: "sar.nisar.l.rslc.validated.v1",
  });
  assert.equal(withoutEnvelope, "字节区间裁剪 (HTTP Range Subset)");
  assert.ok(!withoutEnvelope!.includes("见任务详情"));
});

test("NISAR S-Band complete download uses 整景下载 wording instead of 整档下载", () => {
  assert.deepEqual(
    taskProductBadgeMeta({
      category: "scene_download",
      dataset: "sar.nisar.s.rslc.provisional.v1",
      task_type: "nisar_complete",
    }),
    { label: "NISAR S · 整景下载", isSubset: false, modeLabel: "整景下载 (Full Archive)" },
  );
});
