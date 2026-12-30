import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { render, cleanup, fireEvent } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import { computeFittedHeadWidth, MiddleTruncateText, splitMiddleEllipsis } from "../ui/MiddleTruncateText";
import {
  ScenePopup,
  PROVIDER_TO_XYZ_DOWNLOAD_SOURCE,
  extractPolygonGeometryFromGeoJson,
  isSarTrackScene,
} from "../WorkbenchMap";
import { AgentPlanCard } from "./AgentPlanCard";
import { AgentQuestionCard, type AgentQuestionAnswer } from "./agent/AgentQuestionCard";
import type { SceneRow } from "../../lib/bridge";

test.afterEach(() => {
  cleanup();
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
  setCurrentLocale("zh-CN");
});

test("P1-1 interaction: MiddleTruncateText renders overflow-hidden root and clipped tail span", () => {
  const view = render(
    <MiddleTruncateText text="S2A_MSIL2A_20250615T030541_N0511_R075_T49RGP_20250615T071255.SAFE" />,
  );
  const root = view.container.firstElementChild as HTMLElement | null;
  assert.ok(root, "MiddleTruncateText root should render");
  assert.ok(root.className.includes("overflow-hidden"), "root must include overflow-hidden");
  const spans = root.querySelectorAll("span");
  assert.equal(spans.length, 2);
  assert.ok(spans[1].className.includes("max-w-full"), "tail span must include max-w-full");
  assert.ok(spans[1].className.includes("truncate"), "tail span must include truncate");
});

test("P1-2 runtime: extractPolygonGeometryFromGeoJson preserves Polygon/MultiPolygon and returns null for Point", () => {
  const polyFc = {
    type: "FeatureCollection",
    features: [
      {
        type: "Feature",
        properties: { name: "basin" },
        geometry: {
          type: "Polygon",
          coordinates: [
            [
              [103.5, 31.2],
              [104.2, 31.2],
              [104.0, 31.8],
              [103.5, 31.2],
            ],
          ],
        },
      },
    ],
  };
  const extracted = extractPolygonGeometryFromGeoJson(polyFc);
  assert.ok(extracted, "should extract polygon from FeatureCollection");
  assert.equal(extracted.geometry.type, "Polygon");
  assert.deepEqual(extracted.bbox, {
    west: 103.5,
    south: 31.2,
    east: 104.2,
    north: 31.8,
    crs: "EPSG:4326",
  });

  const multiPolyFc = {
    type: "FeatureCollection",
    features: [
      {
        type: "Feature",
        geometry: {
          type: "Polygon",
          coordinates: [[[100, 30], [101, 30], [101, 31], [100, 30]]],
        },
      },
      {
        type: "Feature",
        geometry: {
          type: "Polygon",
          coordinates: [[[102, 32], [103, 32], [103, 33], [102, 32]]],
        },
      },
    ],
  };
  const multi = extractPolygonGeometryFromGeoJson(multiPolyFc);
  assert.ok(multi);
  assert.equal(multi.geometry.type, "MultiPolygon");

  const pointOnly = {
    type: "FeatureCollection",
    features: [{ type: "Feature", geometry: { type: "Point", coordinates: [103.5, 31.2] } }],
  };
  assert.equal(extractPolygonGeometryFromGeoJson(pointOnly), null);
});

test("P1-3 runtime: 6 scientific basemaps mapped in PROVIDER_TO_XYZ_DOWNLOAD_SOURCE", () => {
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.arcgisHillshade, "arcgis_hillshade");
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.arcgisHillshadeDark, "arcgis_hillshade_dark");
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.arcgisLightGray, "arcgis_light_gray");
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.arcgisDarkGray, "arcgis_dark_gray");
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.arcgisOcean, "arcgis_ocean");
  assert.equal(PROVIDER_TO_XYZ_DOWNLOAD_SOURCE.eoxBlackMarble, "eox_black_marble");
});

test("P1-4 interaction: AgentPlanCard renders localized English and Japanese labels without hardcoded Chinese", () => {
  const planItem = {
    kind: "plan_card" as const,
    plan_id: "plan-1",
    run_id: "run-1",
    approval: { level: "auto", mode: "auto" },
    auto_executed: true,
    steps: [
      {
        tool_id: "search_catalog",
        label_zh: "检索多源遥感目录",
        status: "done",
        disclosure: null,
      },
    ],
  } as Parameters<typeof AgentPlanCard>[0]["item"];

  for (const locale of ["en", "ja"] as const) {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, locale);
    setCurrentLocale(locale);
    const view = render(
      <I18nProvider>
        <AgentPlanCard item={planItem} />
      </I18nProvider>,
    );
    const card = view.container.querySelector('[data-testid="eo-plan-card"]') as HTMLElement | null;
    assert.ok(card);
    assert.notEqual(card.getAttribute("aria-label"), "计划卡");
    assert.ok(!card.textContent?.includes("已自动执行"), `${locale} must not render 已自动执行`);
    assert.ok(!card.textContent?.includes("步)"), `${locale} must not render Chinese 步)`);
    assert.ok(!card.textContent?.includes("检索多源遥感目录"), `${locale} must not render label_zh`);
    cleanup();
  }
});

test("P1-5 interaction: ScenePopup uses same-frame wording for SAR and overlapping-scenes wording for Sentinel-2", () => {
  const s1Scene = {
    scene_id: "S1A_IW_SLC__1SDV_20250601",
    platform: "Sentinel-1A",
    dataset: "Sentinel-1",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: "2025-06-01T10:00:00Z",
    absolute_orbit: 50000,
    relative_orbit: 128,
    path: null,
    frame: 100,
    orbit_direction: "ASCENDING",
  } as SceneRow;

  const s2Scene = {
    scene_id: "S2A_MSIL2A_20250615T030541_N0511_R075_T49RGP",
    platform: "Sentinel-2A",
    dataset: "Sentinel-2 L2A",
    product_type: "S2MSI2A",
    beam_mode: "",
    polarization: "",
    acquisition_datetime: "2025-06-15T03:05:41Z",
    absolute_orbit: 52000,
    relative_orbit: 75,
    path: null,
    frame: null,
    orbit_direction: "DESCENDING",
  } as SceneRow;

  assert.equal(isSarTrackScene(s1Scene), true);
  assert.equal(isSarTrackScene(s2Scene), false);

  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  setCurrentLocale("en");
  const s1View = render(
    <I18nProvider>
      <ScenePopup scene={s1Scene} index={0} stackSize={3} />
    </I18nProvider>,
  );
  assert.ok(s1View.container.textContent?.includes("same-frame stack"));
  assert.ok(s1View.container.textContent?.includes("Track"));
  cleanup();

  const s2View = render(
    <I18nProvider>
      <ScenePopup scene={s2Scene} index={0} stackSize={3} />
    </I18nProvider>,
  );
  assert.ok(s2View.container.textContent?.includes("Overlapping scenes (3)"));
  assert.ok(s2View.container.textContent?.includes("Relative orbit"));
  assert.ok(!s2View.container.textContent?.includes("Track"));
});

test("Carbon R1 P1-1 interaction: extractPolygonGeometryFromGeoJson validates all rings, strips 3D, auto-closes, and rejects malformed inner rings safely", () => {
  const unclosed3d = {
    type: "Polygon",
    coordinates: [
      [
        [100, 30, 500],
        [101, 30, 510],
        [101, 31, 520],
        [100, 31, 530],
      ],
    ],
  };
  const res3d = extractPolygonGeometryFromGeoJson(unclosed3d);
  assert.ok(res3d, "unclosed 3D polygon should normalize cleanly");
  const ring = (res3d!.geometry.coordinates as number[][][])[0]!;
  assert.equal(ring.length, 5, "unclosed ring should be auto-closed");
  assert.deepEqual(ring[0], [100, 30]);
  assert.deepEqual(ring[4], [100, 30]);
  assert.ok(ring.every((pt) => pt.length === 2), "3D z-coordinate must be stripped to 2D");

  const malformedHole = {
    type: "FeatureCollection",
    features: [
      {
        type: "Feature",
        geometry: {
          type: "Polygon",
          coordinates: [
            [[10, 10], [11, 10], [11, 11], [10, 11], [10, 10]],
            null,
          ],
        },
      },
      {
        type: "Feature",
        geometry: {
          type: "Polygon",
          coordinates: [
            [[20, 20], [21, 20], [21, 21], [20, 21], [20, 20]],
          ],
        },
      },
    ],
  };
  const resMixed = extractPolygonGeometryFromGeoJson(malformedHole);
  assert.ok(resMixed, "valid sibling polygon should still be extracted when another feature has a malformed hole");
  assert.equal(resMixed!.geometry.type, "Polygon");
  assert.deepEqual(resMixed!.bbox, { west: 20, south: 20, east: 21, north: 21, crs: "EPSG:4326" });

  const collinear = {
    type: "Polygon",
    coordinates: [[[0, 0], [1, 0], [2, 0], [0, 0]]],
  };
  assert.equal(extractPolygonGeometryFromGeoJson(collinear), null);
});

test("Carbon R1/R2 P1-1 & P2-2 interaction: AgentQuestionCard localizes all 5 decision_axes in en/ja and preserves free-form CJK/Kanji prompts without leaking raw keys", () => {
  const decisionAxisQuestions = [
    {
      id: "purpose",
      header_zh: "研究目的（根决策）",
      question_zh: "请选择您的研究目的",
      multi_select: false,
      options: [
        {
          value: "insar_deformation",
          label_zh: "InSAR 地表形变与干涉测量",
        },
      ],
    },
    {
      id: "sar_product_level",
      header_zh: "SAR 产品级别与相位能力",
      question_zh: "请选择 SAR 产品级别",
      multi_select: false,
      options: [{ value: "SLC", label_zh: "Sentinel-1 SLC（保留复数相位）" }],
    },
    {
      id: "sar_sensor_family",
      header_zh: "SAR 传感器家族",
      question_zh: "请选择 SAR 传感器",
      multi_select: false,
      options: [{ value: "sentinel-1", label_zh: "Sentinel-1（C 波段）" }],
    },
    {
      id: "optical_sensor_route",
      header_zh: "光学传感器与获取路线",
      question_zh: "请选择光学路线",
      multi_select: false,
      options: [{ value: "sentinel-2-l2a", label_zh: "Sentinel-2 L2A（10m 整景下载）" }],
    },
    {
      id: "time_window",
      header_zh: "检索时间窗口",
      question_zh: "请选择时间范围",
      multi_select: true,
      options: [
        { value: "recent_3m", label_zh: "最近 3 个月" },
        { value: "recent_6m", label_zh: "最近 6 个月" },
      ],
    },
  ];

  for (const loc of ["en", "ja"] as const) {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, loc);
    setCurrentLocale(loc);
    const submitted: Array<{ answers: AgentQuestionAnswer[]; summary: string }> = [];
    const view = render(
      <I18nProvider>
        <AgentQuestionCard
          questionZh=""
          options={[]}
          questions={decisionAxisQuestions}
          onSubmitAnswers={(answers, summary) => {
            submitted.push({ answers, summary });
          }}
        />
      </I18nProvider>,
    );
    const text = view.container.textContent ?? "";
    assert.ok(!text.includes("研究目的（根决策）"), `${loc} must not leak zh-CN axis header`);
    assert.ok(!text.includes("地表形变"), `${loc} must not leak zh-CN option label`);
    assert.ok(!text.includes("请选择您的研究目的"), `${loc} must localize known axis prompt`);
    if (loc === "en") {
      assert.ok(text.includes("Research Purpose"));
      assert.ok(text.includes("What is the primary analysis goal for this data search?"));
      assert.ok(text.includes("InSAR Surface Deformation & Interferometry"));
    } else {
      assert.ok(text.includes("研究目的"));
      assert.ok(text.includes("このデータ検索の主な解析目的は何ですか？"));
      assert.ok(text.includes("InSAR 地表変動・干渉解析"));
    }
    fireEvent.click(view.container.querySelector('[data-option-value="insar_deformation"]') as HTMLButtonElement);
    fireEvent.click(view.container.querySelector('[data-option-value="SLC"]') as HTMLButtonElement);
    fireEvent.click(view.container.querySelector('[data-option-value="sentinel-1"]') as HTMLButtonElement);
    fireEvent.click(view.container.querySelector('[data-option-value="sentinel-2-l2a"]') as HTMLButtonElement);
    fireEvent.click(view.container.querySelector('[data-option-value="recent_3m"]') as HTMLButtonElement);
    fireEvent.click(view.container.querySelector('[data-option-value="recent_6m"]') as HTMLButtonElement);
    fireEvent.click(view.container.querySelector('[data-testid="agent-question-submit-btn"]') as HTMLButtonElement);
    assert.equal(submitted.length, 1);
    assert.ok(!submitted[0]!.summary.includes("："), `${loc} summary must not use fullwidth Chinese colon`);
    assert.ok(!submitted[0]!.summary.includes("、"), `${loc} summary must not use Chinese enumeration comma`);
    assert.ok(submitted[0]!.summary.includes(": "), `${loc} summary must use locale colon separator`);
    assert.ok(submitted[0]!.summary.includes(", "), `${loc} summary must use locale list separator`);
    cleanup();
  }

  // ja: free-form prompt and Kanji admin region options must stay intact
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "ja");
  setCurrentLocale("ja");
  const jaFreeView = render(
    <I18nProvider>
      <AgentQuestionCard
        titleZh="対象地域の確認"
        questionZh="どの行政区域を対象にしますか？"
        options={[
          { value: "nominatim:1543125", label_zh: "東京都 千代田区", description_zh: "都心部の研究エリア" },
          { value: "opt_1", label_zh: "大阪府 大阪市" },
        ]}
      />
    </I18nProvider>,
  );
  const jaText = jaFreeView.container.textContent ?? "";
  assert.ok(jaText.includes("対象地域の確認"), "ja free-form title with Kanji must be preserved");
  assert.ok(jaText.includes("どの行政区域を対象にしますか？"), "ja free-form prompt with Kanji must be preserved");
  assert.ok(jaText.includes("東京都 千代田区"), "ja Kanji option label must be preserved");
  assert.ok(jaText.includes("都心部の研究エリア"), "ja Kanji description must be preserved");
  assert.ok(!jaText.includes("nominatim:1543125"), "ja must never degrade Kanji option to nominatim raw key");
  assert.ok(!jaText.includes("opt_1"), "ja must never degrade Kanji option to opt_1");
  cleanup();

  // en: free-form CJK prompt & admin options must never become null or expose datav:/nominatim: raw keys
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  setCurrentLocale("en");
  const enFreeView = render(
    <I18nProvider>
      <AgentQuestionCard
        titleZh="行政区划确认"
        questionZh="请选择要分析的武汉具体辖区"
        options={[
          { value: "datav:420100", label_zh: "湖北省 武汉市", description_zh: "市域完整边界" },
          { value: "nominatim:998877", label_zh: "武汉市 武昌区" },
        ]}
      />
    </I18nProvider>,
  );
  const enPrompt = enFreeView.container.querySelector('[data-testid="agent-question-prompt"]');
  assert.ok(enPrompt, "en free-form prompt must not be nulled out");
  assert.ok(enPrompt!.textContent?.includes("请选择要分析的武汉具体辖区"));
  const enText = enFreeView.container.textContent ?? "";
  assert.ok(enText.includes("湖北省 武汉市"), "en unmatched label_zh must be preserved instead of exposing datav: key");
  assert.ok(!enText.includes("datav:420100"), "en must never expose datav: raw key");
  assert.ok(!enText.includes("nominatim:998877"), "en must never expose nominatim: raw key");
  cleanup();
});

test("Visual QA P1 #2 regression: MiddleTruncateText eliminates stray slack gap between ellipsis and tail", () => {
  const swotName = "SWOT_L2_HR_LakeSP_Prior_020_345_NA_20250615T012345_20250615T012355_PID2_01.zip";
  const [head, tail] = splitMiddleEllipsis(swotName, 12);
  assert.equal(head + tail, swotName);
  assert.equal(tail, "_PID2_01.zip");
  assert.ok(!/\s$/.test(head) && !/^\s/.test(tail), "split boundary must have zero whitespace");

  const monoMeasure = (s: string) => Array.from(s).length * 8;
  const fitted = computeFittedHeadWidth(head, 118, monoMeasure);
  assert.ok(fitted !== null, "overflowing head must compute tight fitted maxWidth");
  assert.ok(
    fitted! >= 112 && fitted! <= 113,
    `fitted maxWidth should hug rendered ellipsis (112..113px) instead of leaving 6px slack at 118px, got ${fitted}`,
  );

  const spaced = "Sentinel-1     Orbit_Track_128_20250615";
  const fittedSpaced = computeFittedHeadWidth(spaced, 108, monoMeasure);
  assert.ok(fittedSpaced !== null && fittedSpaced <= 89, `trailing spaces before ellipsis must be stripped, got ${fittedSpaced}`);
});
