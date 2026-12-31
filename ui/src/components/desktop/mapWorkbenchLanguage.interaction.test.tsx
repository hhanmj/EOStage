import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
Object.assign(window, {
  requestAnimationFrame: (callback: FrameRequestCallback) => window.setTimeout(() => callback(Date.now()), 0),
  cancelAnimationFrame: (handle: number) => window.clearTimeout(handle),
});
import React from "react";
import { act } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale, translate, useI18n, type Locale } from "../../i18n";
import { clearTestDesktopShellBridge, registerTestDesktopShellBridge } from "../../lib/desktopShellBridge";
import { ManualWorkbench, type ManualWorkbenchProps } from "./ManualWorkbench";
import { CatalogWorkbenchDock } from "../CatalogWorkbenchDock";
import { DownloadDestinationConfirmation } from "../DownloadDestinationConfirmation";
import { createDownloadAcquisitionDraft } from "../../lib/downloadDestinationConfirmation";
import { projectCatalogRows } from "../../lib/catalogPreview";
import type { SarProduct } from "../../lib/generated/v3-contracts";
import { WaybackPanel } from "./WaybackPanel";
import { AgentComposerEyebrow } from "./agent/AgentComposerEyebrow";
import { MapSwipeCompareHud, formatCleanSwipeLayerTitle } from "../map/MapSwipeCompareHud";
import { extractGeeErrorMessage } from "./GeeCatalogAutocomplete";
import type { Bbox } from "../../lib/bridge";

const geometry = {
  type: "Polygon",
  coordinates: [[[110, 30], [111, 30], [111, 31], [110, 31], [110, 30]]],
};
const bbox: Bbox = { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" };

const props: ManualWorkbenchProps = {
  scientificMode: "sar",
  onScientificModeChange: () => {},
  onResetParams: () => {},
  availableSources: [{ resource_id: "science.sentinel-1.standard.v1", display_name_zh: "Sentinel-1", family: "sar" } as ManualWorkbenchProps["availableSources"][number]],
  activeResourceId: "science.sentinel-1.standard.v1",
  onSelectSource: () => {},
  productType: "",
  onProductTypeChange: () => {},
  workingAoi: bbox,
  workingGeometry: geometry,
  aoiLabel: "武汉市 · 湖北省",
  onReplaceAoi: async () => {},
  onImportVectorSuccess: () => {},
  startDate: null,
  endDate: null,
  onStartDateChange: () => {},
  onEndDateChange: () => {},
  orbitDirection: "ascending",
  onOrbitDirectionChange: () => {},
  relativeOrbit: null,
  onRelativeOrbitChange: () => {},
  frame: null,
  onFrameChange: () => {},
  searching: false,
  onTriggerSearch: () => {},
  frozenSearchRequest: {
    resource_id: "science.sentinel-1.standard.v1",
    aoi: geometry,
    aoi_name: "武汉市 · 湖北省",
    time_range: null,
    filters: { dataset: "SENTINEL-1", flight_direction: "ASCENDING" },
    request_id: "request-language",
  },
  scenes: [{
    scene_id: "scene-current",
    file_name: "S1A_IW_SLC__1SDV_TEST_PRODUCT.SAFE",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: "2024-04-08T10:01:32Z",
    absolute_orbit: null,
    relative_orbit: 69,
    path: 69,
    frame: 450,
    orbit_direction: "ascending",
    file_size_remote: 4_200_000_000,
    has_url: true,
  }],
  resultTotalCount: 128,
  selectedSceneId: null,
  onSelectScene: () => {},
  checkedSceneIds: new Set(),
  onToggleCheckScene: () => {},
  onToggleCheckAll: () => {},
  onDownloadChecked: () => {},
  downloadBusy: false,
  drawMode: "rect",
  drawActive: false,
  onDrawModeChange: () => {},
  onDrawActiveChange: () => {},
  onClearLayers: () => {},
  onRectDraw: () => {},
  onPolygonDraw: () => {},
  onPointDraw: () => {},
  mapLayerKey: "arcgisSatellite",
  onLayerChange: () => {},
};

function renderIn(locale: Locale) {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, locale);
  return render(
    <I18nProvider>
      <div style={{ width: 1440 }}>
        <ManualWorkbench {...props} layoutWidth={1440} />
      </div>
    </I18nProvider>,
  );
}

test.afterEach(() => {
  cleanup();
  window.localStorage.clear();
  setCurrentLocale("zh-CN");
  document.documentElement.lang = "zh-CN";
});

test("English map workbench labels cover search, column strips, and result rows", () => {
  const view = renderIn("en");
  assert.ok(view.getByRole("button", { name: "Search", exact: true }));
  assert.equal(view.queryByLabelText("Current conditions"), null);
  assert.ok(view.getByRole("button", { name: /^Date/ }));
  assert.ok(view.getByRole("button", { name: "Size" }));
  assert.ok(view.getByRole("button", { name: "Select", exact: true }));
  assert.ok(view.getByRole("button", { name: "Download" }));
  assert.ok(view.getByRole("region", { name: "Map" }));

  fireEvent.click(view.getByRole("button", { name: "Collapse results" }));
  assert.ok(view.getByRole("button", { name: /^Show results sidebar/ }));
  assert.equal(document.documentElement.lang, "en");
});

test("Japanese map workbench labels cover search, column strips, and result rows", () => {
  const view = renderIn("ja");
  assert.ok((view.getByTestId("btn-start-search").textContent || "").includes("検索"));
  assert.equal(view.queryByLabelText("今回の条件"), null);
  assert.ok(view.getByRole("button", { name: /^日付/ }));
  assert.ok(view.getByRole("button", { name: "サイズ" }));
  assert.ok(view.getByRole("button", { name: "選択", exact: true }));
  assert.ok(view.getByRole("button", { name: "ダウンロード" }));
  assert.ok(view.getByRole("region", { name: "地図" }));

  fireEvent.click(view.getByRole("button", { name: "結果を折りたたむ" }));
  assert.ok(view.getByRole("button", { name: /^検索結果サイドバーを表示/ }));
  assert.equal(document.documentElement.lang, "ja");
});

test("Switching locale live from zh-CN to ja updates mounted ManualWorkbench memos, empty states, NISAR actions, and source tag without Chinese leftovers", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const nisarSourceId = "science.nisar.s.ssar.rslc.v1";

  function Harness() {
    const { setLocale } = useI18n();
    return (
      <div style={{ width: 1440 }} className="flex">
        <button type="button" data-testid="switch-ja" onClick={() => setLocale("ja")}>
          ja
        </button>
        <ManualWorkbench
          {...props}
          layoutWidth={1440}
          availableSources={[
            { resource_id: nisarSourceId, display_name_zh: "NISAR S 波段 SAR", family: "sar" } as ManualWorkbenchProps["availableSources"][number],
          ]}
          activeResourceId={nisarSourceId}
          activeSourceView={{
            resource_id: nisarSourceId,
            batch_id: "batch-nisar-empty",
            searched_at: new Date().toISOString(),
            item_count: 0,
            last_error: null,
          } as ManualWorkbenchProps["activeSourceView"]}
          frozenSearchRequest={{
            resource_id: nisarSourceId,
            aoi: geometry,
            aoi_name: "合肥市",
            time_range: null,
            filters: { dataset: "NISAR" },
            request_id: "request-nisar-ja",
          }}
          scenes={[]}
          resultTotalCount={0}
          onOpenNisarSubsetWorkspace={() => {}}
        />
      </div>
    );
  }

  const view = render(
    <I18nProvider>
      <Harness />
    </I18nProvider>,
  );

  // Starts in Simplified Chinese
  assert.ok(view.getByText("当前条件下未找到匹配影像"));

  // Switch live to Japanese while mounted
  fireEvent.click(view.getByTestId("switch-ja"));
  assert.equal(document.documentElement.lang, "ja");

  const bodyText = view.container.textContent || "";
  for (const forbidden of [
    "当前条件下未找到匹配影像",
    "可尝试放宽云量上限",
    "重置筛选条件",
    "已缓存",
    "本次条件",
    "已勾选 0",
    "AOI 裁剪下载",
    "完整产品下载",
    "任务状态",
    "NISAR S 波段 SAR",
  ]) {
    assert.equal(bodyText.includes(forbidden), false, `must not keep Simplified Chinese leftover: ${forbidden}`);
  }

  assert.ok((view.getByTestId("btn-start-search").textContent || "").includes("検索"));
  assert.equal(bodyText.includes("キャッシュ"), false);
  assert.equal(bodyText.includes("已缓存"), false);
  assert.equal(bodyText.includes("今回の条件"), false);
  assert.ok(bodyText.includes("0 件選択済み"));
  // 0-scene empty state hides disabled batch action toolbar and sort header, while keeping SAR companion trigger accessible
  assert.equal(view.queryByTestId("btn-nisar-subset-download"), null);
  assert.equal(view.getByTestId("results-footer-bar").getAttribute("data-companion-only"), "true");
  assert.equal(view.queryByTestId("btn-download-selected"), null);
  assert.equal(view.queryByTestId("btn-export-links"), null);
  assert.ok(view.getByTestId("btn-companion-download"));
  assert.ok(bodyText.includes("条件に一致する画像が見つかりませんでした"));
  assert.ok(bodyText.includes("条件をリセット"));
  assert.ok(bodyText.includes("NISAR Sバンド SAR"));
  assert.equal(bodyText.includes("軌道 / Frame"), false);
  assert.equal(bodyText.includes("空欄の場合は制限なし"), false);
  assert.equal(translate("ja", "mapWorkbench.helpers.orbitPolarizationGroup"), "軌道 / フレーム / 偏波");
  assert.equal(translate("ja", "mapWorkbench.conditions.noRestriction"), "制限なし");
});

test("Sentinel-2 L2A optical workbench & result rows translate filters, preview buttons, and AX attributes to ja with zero Simplified Chinese leftovers", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  const s2SourceId = "science.sentinel-2.l2a.v1";

  function OpticalHarness() {
    const { setLocale } = useI18n();
    return (
      <div style={{ width: 1440 }} className="flex">
        <button type="button" data-testid="switch-s2-ja" onClick={() => setLocale("ja")}>
          ja
        </button>
        <ManualWorkbench
          {...props}
          scientificMode="sar"
          layoutWidth={1440}
          availableSources={[
            {
              resource_id: s2SourceId,
              display_name_zh: "Sentinel-2 L2A",
              family: "optical",
              filter_schema_id: "search.optical.sentinel-2.l2a.v1",
            } as ManualWorkbenchProps["availableSources"][number],
          ]}
          activeResourceId={s2SourceId}
          activeSourceView={{
            resource_id: s2SourceId,
            batch_id: "batch-s2-ja",
            searched_at: new Date().toISOString(),
            item_count: 1,
            last_error: null,
          } as ManualWorkbenchProps["activeSourceView"]}
          frozenSearchRequest={{
            resource_id: s2SourceId,
            aoi: geometry,
            aoi_name: "合肥市",
            time_range: null,
            filters: { dataset: "SENTINEL-2-L2A", cloud_cover_lte: 20, spacecraft: ["SENTINEL-2A"] },
            request_id: "request-s2-ja",
          }}
          scenes={[
            {
              ...props.scenes[0],
              scene_id: "S2A_MSIL2A_20261126T025039_N0513_R132_T50SMA_20261126T050354.SAFE",
              file_name: "S2A_MSIL2A_20261126T025039_N0513_R132_T50SMA_20261126T050354.SAFE",
              dataset: s2SourceId,
              platform: "Sentinel-2A",
              product_type: "S2MSI2A",
              beam_mode: "",
              polarization: "",
              orbit_direction: "",
              relative_orbit: null,
              absolute_orbit: null,
              path: null,
              frame: null,
              acquisition_datetime: "2026-11-26T02:50:39Z",
              cloud_cover: 0,
              has_url: true,
              footprint_bbox: { west: 117.0, south: 31.0, east: 118.0, north: 32.0, crs: "EPSG:4326" },
              native_metadata: {
                preview_data_url: "data:image/png;base64,iVBORw0KGgo=",
              },
            },
          ]}
          resultTotalCount={1}
          geodataRasterOverlay={{
            id: "s1-grd-preview",
            label: "Sentinel-1 GRD (AWS Open Data)",
            previewDataUrl: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQYV2P4z8BQDwAEgAF/pooBPQAAAABJRU5ErkJggg==",
            bbox,
          }}
        />
      </div>
    );
  }

  const view = render(
    <I18nProvider>
      <OpticalHarness />
    </I18nProvider>,
  );

  // Starts in Simplified Chinese
  assert.ok(view.getByText("最大云量"));
  assert.ok(view.getByText("平台"));
  assert.ok(view.getByText("预览"));

  // Switch live to Japanese while mounted
  fireEvent.click(view.getByTestId("switch-s2-ja"));
  assert.equal(document.documentElement.lang, "ja");

  const bodyText = view.container.textContent || "";
  const attrValues = Array.from(view.container.querySelectorAll("*"))
    .flatMap((el) => [
      el.getAttribute("aria-label") || "",
      el.getAttribute("title") || "",
      el.getAttribute("placeholder") || "",
    ])
    .filter(Boolean)
    .join("\n");

  for (const forbidden of [
    "预览",
    "最大云量",
    "留空不限制",
    "平台",
    "查看并复制影像元数据",
    "打开行政区划边界检索弹窗",
    "清除空间范围",
    "行政区检索历史",
    "范围收藏夹",
    "已替换范围",
  ]) {
    assert.equal(bodyText.includes(forbidden), false, `visible text leaked Simplified Chinese: ${forbidden}`);
    assert.equal(attrValues.includes(forbidden), false, `AX/attribute leaked Simplified Chinese: ${forbidden}`);
  }

  assert.ok(bodyText.includes("プレビュー"));
  assert.ok(bodyText.includes("最大雲量"));
  assert.ok(bodyText.includes("プラットフォーム"));
  assert.ok(bodyText.includes("制限なし"));
  assert.ok(attrValues.includes("画像メタデータを表示・コピー"));
  assert.ok(attrValues.includes("空間範囲をクリア"));
  assert.ok(attrValues.includes("制限なし"));
  assert.equal(attrValues.includes("空欄の場合は制限なし"), false);
  assert.equal(attrValues.includes("最大云量を削除"), false);
  assert.equal(attrValues.includes("平台を削除"), false);

  // Raster overlay toggle chip renders in Japanese (ラスタ表示中 -> ラスタ非表示)
  const rasterToggleBtn = view.getByTestId("btn-toggle-geodata-raster-overlay");
  assert.equal(rasterToggleBtn.textContent?.includes("ラスタ表示中"), true);
  assert.equal(rasterToggleBtn.textContent?.includes("栅格图层已开"), false);
  assert.equal((rasterToggleBtn.getAttribute("title") || "").includes("地図ラスタ表示を隠す"), true);
  assert.equal((rasterToggleBtn.getAttribute("title") || "").includes("隐藏地图栅格叠加"), false);
  fireEvent.click(rasterToggleBtn);
  assert.equal(rasterToggleBtn.textContent?.includes("ラスタ非表示"), true);
  assert.equal(rasterToggleBtn.textContent?.includes("栅格图层已关"), false);
  assert.equal((rasterToggleBtn.getAttribute("title") || "").includes("地図ラスタ表示をオン"), true);

  // Basemap switcher renders localized Japanese basemap & annotation titles and tooltips (zero Simplified Chinese)
  const layersBtn = view.getByTestId("map-tool-btn-layers");
  fireEvent.click(layersBtn);
  fireEvent.click(view.getByTestId("gis-basemap-tiles-toggle"));
  const fullTextAfterLayers = view.container.textContent || "";
  const fullTitlesAfterLayers = Array.from(view.container.querySelectorAll("*"))
    .map((el) => el.getAttribute("title") || "")
    .filter(Boolean)
    .join("\n");
  for (const expectedJaLabel of [
    "ArcGIS 衛星",
    "ArcGIS 道路",
    "Google 衛星",
    "Google マップ",
    "Google ハイブリッド",
    "高徳地図",
    "高徳衛星",
    "天地図 衛星",
    "天地図 ベクタ",
    "注記",
  ]) {
    assert.equal(fullTextAfterLayers.includes(expectedJaLabel), true, `basemap switcher missing ja label: ${expectedJaLabel}`);
  }
  for (const forbiddenBasemapLeak of [
    "ArcGIS 卫星",
    "ArcGIS 街道",
    "Google 卫星",
    "Google 地图",
    "Google 混合",
    "高德地图",
    "高德卫星",
    "天地图卫星",
    "天地图矢量",
    "部分网络不可达",
    "GCJ-02 图源",
  ]) {
    assert.equal(fullTextAfterLayers.includes(forbiddenBasemapLeak), false, `basemap switcher visible text leaked Simplified Chinese: ${forbiddenBasemapLeak}`);
    assert.equal(fullTitlesAfterLayers.includes(forbiddenBasemapLeak), false, `basemap switcher title leaked Simplified Chinese: ${forbiddenBasemapLeak}`);
  }
  // Clicking map attribution toggle (`地図ソース`) after selecting AMap never leaks Simplified Chinese
  fireEvent.click(view.getByText("高徳地図"));
  const attrToggleBtn = view.getByRole("button", { name: "地図ソース" });
  fireEvent.click(attrToggleBtn);
  const attrText = view.container.textContent || "";
  assert.ok(attrText.includes("MapLibre"));
  assert.equal(attrText.includes("天地图"), false, "map attribution leaked Simplified Chinese 天地图");
  assert.equal(attrText.includes("高德地图"), false, "map attribution leaked Simplified Chinese 高德地图");
  assert.equal(translate("ja", "panels.mapAttribution.tianditu"), "天地図");
  assert.equal(translate("ja", "panels.mapAttribution.amap"), "高徳地図");
  assert.equal(translate("en", "panels.mapAttribution.tianditu"), "Tianditu");
  assert.equal(translate("en", "panels.mapAttribution.amap"), "AMap");
  view.unmount();

  // Dedicated search summary & NISAR band-level strings under ja have zero Simplified Chinese
  const jaNisarTitle = translate("ja", "mapWorkbench.desktop.nisarBandLevelTitle", {
    band: translate("ja", "mapWorkbench.desktop.nisarLBandLabel"),
    level: "RSLC",
  });
  const jaNisarSummary = translate("ja", "mapWorkbench.desktop.dedicatedSearchMatched", {
    source: jaNisarTitle,
    count: 22,
    hint: "",
  });
  assert.equal(jaNisarSummary, "NISAR Lバンド RSLC：22 件一致");
  assert.equal(jaNisarSummary.includes("共检索匹配"), false);
  assert.equal(jaNisarSummary.includes("波段"), false);

  const jaS1Summary = translate("ja", "mapWorkbench.desktop.dedicatedSearchMatched", {
    source: "Sentinel-1 GRD (AWS Open Data)",
    count: 20,
    hint: "",
  });
  assert.equal(jaS1Summary, "Sentinel-1 GRD (AWS Open Data)：20 件一致");
  assert.equal(jaS1Summary.includes("共检索匹配"), false);

  // SAR row info popover (`i`) under ja uses Japanese summary labels & Ascending (not 升轨 / 轨道信息)
  const sarView = renderIn("ja");
  fireEvent.focus(sarView.getByTestId("row-info-copy"));
  const infoPopover = sarView.getByTestId("row-info-popover");
  const popoverText = infoPopover.textContent || "";
  assert.equal(popoverText.includes("升轨"), false, "SAR i popover must not leak 升轨");
  assert.equal(popoverText.includes("轨道信息"), false, "SAR i popover must not leak 轨道信息");
  assert.equal(popoverText.includes("点击 i 复制"), false, "SAR i popover footer must not leak Chinese");
  assert.ok(popoverText.includes("軌道情報"));
  assert.ok(popoverText.includes("上昇軌道"));
  assert.ok(popoverText.includes("i をクリックして標準英語メタデータをコピー"));
});

test("WaybackPanel translates visible controls, headers, ARIA/title attributes, error fallbacks, and keeps currentRelease non-breaking across ja and en", async () => {
  cleanup();
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");

  let failVersionsFetch = false;
  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req?.dataset === "esri_wayback_versions") {
          if (failVersionsFetch) return { ok: false };
          return {
            ok: true,
            versions: [
              {
                release_num: "3692",
                release_date: "2026-11-18",
                label: "Wayback 2026-11-18",
                tile_url_template: "https://example.test/{z}/{y}/{x}",
              },
            ],
            cache_source: "memory",
          };
        }
        return { ok: true };
      },
    },
  } as any);

  function WaybackHarness() {
    const { setLocale } = useI18n();
    return (
      <div>
        <button type="button" data-testid="wb-switch-ja" onClick={() => setLocale("ja")}>
          ja
        </button>
        <button type="button" data-testid="wb-switch-en" onClick={() => setLocale("en")}>
          en
        </button>
        <WaybackPanel
          workingAoi={null}
          selectedZooms={[18]}
          activeVersionId="3692"
          selectedPeriods={[{ releaseNum: "3692", dateLabel: "2026-11-18", label: "Wayback 2026-11-18" }]}
          probedMaxZoom={19}
          onChangeActiveVersionId={() => {}}
          onChangeSelectedPeriods={() => {}}
          onChangeProbedMaxZoom={() => {}}
        />
      </div>
    );
  }

  try {
    let view!: ReturnType<typeof render>;
    await act(async () => {
      view = render(
        <I18nProvider>
          <WaybackHarness />
        </I18nProvider>,
      );
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    // Initial zh-CN labels and non-breaking currentReleaseLabel
    assert.ok((view.getByTestId("wayback-panel").textContent || "").includes("Wayback 历史档案"));
    assert.ok((view.getByTestId("wayback-start-scan").textContent || "").includes("扫描当地变更"));
    const zhReleaseWrap = view.getByTestId("wayback-probed-max-zoom").querySelector("span.whitespace-nowrap");
    assert.ok(zhReleaseWrap !== null, "zh currentRelease span must be mounted");
    assert.ok((zhReleaseWrap?.textContent || "").includes("当前期次 2026-11-18"));

    // Switch live to Japanese and verify mounted controls + currentRelease + error fallback
    await act(async () => {
      fireEvent.click(view.getByTestId("wb-switch-ja"));
    });
    const jaPanel = view.getByTestId("wayback-panel");
    const jaText = jaPanel.textContent || "";
    const jaAttrs = Array.from(jaPanel.querySelectorAll("[title], [aria-label]"))
      .map((el) => `${el.getAttribute("title") || ""} ${el.getAttribute("aria-label") || ""}`)
      .join("\n");

    const jaReleaseWrap = view.getByTestId("wayback-probed-max-zoom").querySelector("span.whitespace-nowrap");
    assert.ok(jaReleaseWrap !== null, "ja currentRelease span must be mounted");
    assert.ok((jaReleaseWrap?.textContent || "").includes("選択期 2026-11-18"));

    failVersionsFetch = true;
    const jaRefreshBtn = view.getByTestId("wayback-refresh-versions");
    assert.ok((jaRefreshBtn.getAttribute("title") || "").includes("リリース一覧ソース：memory"));
    await act(async () => {
      fireEvent.click(jaRefreshBtn);
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const jaErrText = view.getByTestId("wayback-versions-error").textContent || "";
    assert.strictEqual(jaErrText, "Esri Wayback リリース一覧の取得に失敗しました");

    const jaFullText = jaPanel.textContent || "";
    for (const forbiddenZh of [
      "Wayback 历史档案",
      "刷新",
      "预览",
      "扫描当地变更",
      "快速",
      "精细",
      "官方全量",
      "已选下载期次",
      "清空期次",
      "研究区实测最高可用",
      "绑定研究区后自动探测最高可用切片层级",
      "选择 Esri Wayback 历史发布期次",
      "Esri Wayback 历史版本档案",
      "在主地图叠加预览",
      "获取 Esri Wayback 版本清单失败",
    ]) {
      assert.equal(jaText.includes(forbiddenZh), false, `WaybackPanel ja text leaked zh-CN: ${forbiddenZh}`);
      assert.equal(jaFullText.includes(forbiddenZh), false, `WaybackPanel ja error text leaked zh-CN: ${forbiddenZh}`);
      assert.equal(jaAttrs.includes(forbiddenZh), false, `WaybackPanel ja attrs leaked zh-CN: ${forbiddenZh}`);
    }
    assert.ok(jaFullText.includes("Wayback 履歴アーカイブ"));
    assert.ok(jaFullText.includes("現地変化をスキャン"));
    assert.ok(jaFullText.includes("選択中の取得期："));
    assert.ok(jaAttrs.includes("Esri Wayback リリース期を選択"));

    // Switch live to English and verify mounted controls + currentRelease + error fallback
    await act(async () => {
      fireEvent.click(view.getByTestId("wb-switch-en"));
    });
    const enPanel = view.getByTestId("wayback-panel");
    const enReleaseWrap = view.getByTestId("wayback-probed-max-zoom").querySelector("span.whitespace-nowrap");
    assert.ok(enReleaseWrap !== null, "en currentRelease span must be mounted");
    assert.ok((enReleaseWrap?.textContent || "").includes("Release 2026-11-18"));

    const enRefreshBtn = view.getByTestId("wayback-refresh-versions");
    assert.ok((enRefreshBtn.getAttribute("title") || "").includes("Release list source: memory"));
    await act(async () => {
      fireEvent.click(enRefreshBtn);
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const enErrText = view.getByTestId("wayback-versions-error").textContent || "";
    assert.strictEqual(enErrText, "Failed to load Esri Wayback release list");

    const enText = enPanel.textContent || "";
    const enAttrs = Array.from(enPanel.querySelectorAll("[title], [aria-label]"))
      .map((el) => `${el.getAttribute("title") || ""} ${el.getAttribute("aria-label") || ""}`)
      .join("\n");
    assert.equal(/[\u4e00-\u9fff]/.test(enText), false, `WaybackPanel en text leaked CJK: ${enText}`);
    assert.equal(/[\u4e00-\u9fff]/.test(enAttrs), false, `WaybackPanel en attrs leaked CJK: ${enAttrs}`);
    assert.ok(enText.includes("Wayback Archive"));
    assert.ok(enText.includes("Scan Local Changes"));
    assert.ok(enText.includes("Selected releases:"));
  } finally {
    clearTestDesktopShellBridge();
    cleanup();
    setCurrentLocale("zh-CN");
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  }
});

test("Admin modal examples/placeholders in en and ja never leak Simplified Chinese place names", () => {
  const enPlaceholder = translate("en", "mapWorkbench.admin.placeholder");
  const enRequired = translate("en", "mapWorkbench.admin.queryRequired");
  assert.equal(/[\u4e00-\u9fff]/.test(enPlaceholder), false, `en admin placeholder leaked CJK: ${enPlaceholder}`);
  assert.equal(/[\u4e00-\u9fff]/.test(enRequired), false, `en admin queryRequired leaked CJK: ${enRequired}`);

  const jaPlaceholder = translate("ja", "mapWorkbench.admin.placeholder");
  const jaRequired = translate("ja", "mapWorkbench.admin.queryRequired");
  assert.equal(/[云冈东]/.test(jaPlaceholder), false, `ja admin placeholder leaked Simplified Chinese: ${jaPlaceholder}`);
  assert.equal(/[云冈东]/.test(jaRequired), false, `ja admin queryRequired leaked Simplified Chinese: ${jaRequired}`);
});

test("ManualWorkbench renders actionable localized BHOONIDHI_RESPONSE_INVALID guidance and retry action in empty & retained-batch banners", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  const bhoonidhiErr = {
    code: "BHOONIDHI_RESPONSE_INVALID",
    message_zh: "Bhoonidhi 上游服务返回了异常或未就绪的响应，本次未导入不完整结果，请稍后点击重试",
    retryable: true,
    needs_account: null,
    needs_user_confirmation: false,
  };
  let retryClicks = 0;

  try {
    // 1) Empty result failure state shows clear guidance in zh-CN & en
    const emptyView = render(
      <I18nProvider>
        <ManualWorkbench
          {...props}
          layoutWidth={1440}
          activeResourceId="science.nisar.s.ssar.rslc.v1"
          activeSourceView={{
            resource_id: "science.nisar.s.ssar.rslc.v1",
            batch_id: null,
            searched_at: null,
            item_count: 0,
            last_error: bhoonidhiErr,
          } as ManualWorkbenchProps["activeSourceView"]}
          scenes={[]}
          resultTotalCount={0}
          onTriggerSearch={() => {
            retryClicks += 1;
          }}
        />
      </I18nProvider>,
    );
    assert.ok(emptyView.getByText(/Bhoonidhi 上游服务返回了异常或未就绪的响应/));
    assert.equal(emptyView.queryByText(/检索失败，请查看错误码与诊断/), null);
    emptyView.unmount();

    // 2) Retained previous batch banner exposes retained-batch-retry-btn and localized English error
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    setCurrentLocale("en");
    const retainedView = render(
      <I18nProvider>
        <ManualWorkbench
          {...props}
          layoutWidth={1440}
          activeResourceId="science.nisar.s.ssar.rslc.v1"
          activeSourceView={{
            resource_id: "science.nisar.s.ssar.rslc.v1",
            batch_id: "batch-prev-nisar",
            searched_at: new Date().toISOString(),
            item_count: 1,
            last_error: bhoonidhiErr,
          } as ManualWorkbenchProps["activeSourceView"]}
          scenes={[
            {
              ...props.scenes[0],
              scene_id: "NISAR_PREV_1",
              file_name: "NISAR_S1_PR_RSLC_030_019_TEST.h5",
              acquisition_datetime: "2026-09-07T12:40:48Z",
            },
          ]}
          resultTotalCount={1}
          onTriggerSearch={() => {
            retryClicks += 1;
          }}
        />
      </I18nProvider>,
    );
    const banner = retainedView.getByTestId("retained-batch-error-banner");
    const bannerText = banner.textContent || "";
    assert.ok(bannerText.includes("Bhoonidhi returned an abnormal or incomplete upstream response"));
    assert.equal(/[\u4e00-\u9fff]/.test(bannerText), false, `en retained banner leaked CJK: ${bannerText}`);
    fireEvent.click(retainedView.getByTestId("retained-batch-retry-btn"));
    assert.equal(retryClicks, 1);
    retainedView.unmount();
  } finally {
    cleanup();
    setCurrentLocale("zh-CN");
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  }
});

test("AgentComposerEyebrow renders localized ja and en live-context pills without Simplified Chinese leftovers", () => {
  try {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "ja");
    setCurrentLocale("ja");
    const jaView = render(
      <I18nProvider>
        <AgentComposerEyebrow
          hasBoundAoi={true}
          aoiLabel="東京都"
          onOpenMap={() => {}}
          onClearAoi={() => {}}
          sourceLabel="Sentinel-2 L2A"
          scenesCount={11}
          checkedCount={3}
          onOpenResults={() => {}}
          activeTaskCount={1}
          completedTaskCount={2}
          onOpenTasks={() => {}}
          queuedMessages={[]}
          onSteerQueued={() => {}}
          onEditQueued={() => {}}
          onRemoveQueued={() => {}}
        />
      </I18nProvider>,
    );
    const jaText = jaView.container.textContent || "";
    assert.ok(jaText.includes("対象領域：東京都"));
    assert.ok(jaText.includes("Sentinel-2 L2A · 11 シーン"));
    assert.ok(jaText.includes("3 シーン選択中"));
    assert.ok(jaText.includes("ダウンロード中 1 · 完了 2"));
    for (const forbidden of ["研究区：", "已勾选", "下载中", "已完成", "清除研究区"]) {
      assert.equal(jaText.includes(forbidden), false, `ja eyebrow leaked zh-CN: ${forbidden}`);
    }
    assert.equal(jaView.getByTestId("btn-clear-context-aoi").getAttribute("title"), "対象領域をクリア");
    jaView.unmount();

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    setCurrentLocale("en");
    const enView = render(
      <I18nProvider>
        <AgentComposerEyebrow
          hasBoundAoi={false}
          onOpenMap={() => {}}
          scenesCount={0}
          checkedCount={0}
          onOpenResults={() => {}}
          activeTaskCount={0}
          completedTaskCount={4}
          onOpenTasks={() => {}}
          queuedMessages={[]}
          onSteerQueued={() => {}}
          onEditQueued={() => {}}
          onRemoveQueued={() => {}}
        />
      </I18nProvider>,
    );
    const enText = enView.container.textContent || "";
    assert.ok(enText.includes("Global view · Select AOI"));
    assert.ok(enText.includes("Completed tasks 4"));
    assert.equal(/[\u4e00-\u9fff]/.test(enText), false, `en eyebrow leaked CJK: ${enText}`);
    enView.unmount();
  } finally {
    cleanup();
    setCurrentLocale("zh-CN");
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  }
});

test("Japanese Map Workbench, CatalogWorkbenchDock, and DownloadDestinationConfirmation have zero hardcoded Chinese leakage", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "ja");
  setCurrentLocale("ja");
  try {
    const view = render(
      <I18nProvider>
        <div style={{ width: 1440 }}>
          <ManualWorkbench
            {...props}
            layoutWidth={1440}
            syncedAgentLayers={[
              {
                id: "layer-ja-1",
                sessionTitle: "Tokyo Survey",
                sourceLabel: "Sentinel-1",
                visible: true,
                scenes: props.scenes,
              },
            ]}
          />
        </div>
      </I18nProvider>,
    );

    const provenanceText = view.getByTestId("workbench-layer-provenance-bar").textContent || "";
    assert.ok(provenanceText.includes("ワークベンチ検索 · 1 シーン"), `Unexpected provenance chip: ${provenanceText}`);
    assert.ok(provenanceText.includes("チャット「Tokyo Survey」· 1 シーン"), `Unexpected synced chip: ${provenanceText}`);
    assert.equal(/工作台检索|来自对话|隐藏该对话图层|移出该对话图层/.test(provenanceText), false);
    const workbenchText = view.container.textContent || "";
    assert.ok(workbenchText.includes("上昇軌道"));
    assert.ok(workbenchText.includes("下降軌道"));
    assert.equal(workbenchText.includes("Ascending"), false, "ja ManualWorkbench must not show untranslated Ascending");
    assert.equal(workbenchText.includes("Descending"), false, "ja ManualWorkbench must not show untranslated Descending");
    assert.equal(workbenchText.includes("升轨"), false);
    cleanup();

    const sarProduct: SarProduct = {
      product_key: "s1-ja-1",
      product_id: "S1A_IW_SLC__JA_TEST",
      scene_id: "S1A_IW_SLC__JA_TEST",
      provider: "asf",
      dataset: "SENTINEL-1",
      platform: "Sentinel-1A",
      instrument: "C-SAR",
      processing_level: "SLC",
      product_family: "sar",
      beam_mode: "IW",
      beam_swath: null,
      polarization: "VV+VH",
      flight_direction: "ASCENDING",
      look_direction: "RIGHT",
      relative_orbit: 69,
      absolute_orbit: 50000,
      frame: 450,
      asf_frame: 450,
      path: 69,
      acquisition_start: "2024-04-08T10:01:32Z",
      acquisition_stop: null,
      footprint_geojson: null,
      footprint_bbox: null,
      download_url: "https://example.invalid/s1.zip",
      file_name: "S1A_IW_SLC__JA_TEST.zip",
      file_size_remote: 4200000000,
      checksum: null,
      local_path: null,
      burst: null,
      native_metadata: {},
      assets: [],
    };
    const dockView = render(
      <I18nProvider>
        <CatalogWorkbenchDock
          products={[sarProduct]}
          rows={projectCatalogRows([sarProduct], new Set(), null)}
          selectedProductKeys={new Set()}
          activeDownloadProductKeys={new Set()}
          pausedDownloadProductKeys={new Set()}
          taskProductKeys={new Set()}
          demTasks={[]}
          preview={{ product_key: sarProduct.product_key, status: "idle", descriptor: null, url: null, message: "" }}
          activePreviewProductKey={null}
          previewProductLabel={sarProduct.product_id}
          filterQuery=""
          pageIndex={0}
          pageSize={100}
          preferences={{ tab: "results", context: "catalog", heightMode: "normal", heightPx: 300 }}
          onPreferencesChange={() => {}}
          onFilterQueryChange={() => {}}
          onPageIndexChange={() => {}}
          onActivateProduct={() => {}}
          onToggleProduct={() => {}}
          onShowProductInfo={() => {}}
          onHideProductInfo={() => {}}
          onCopyProductInfo={() => {}}
          onAssetDetailsProduct={() => {}}
          onVisibleProductKeysChange={() => {}}
          onPauseProduct={() => {}}
          onResumeProduct={() => {}}
          onDownloadProduct={() => {}}
          onSelectAll={() => {}}
          onClearSelection={() => {}}
          onDownloadSelected={() => {}}
        />
      </I18nProvider>,
    );
    const dockText = dockView.container.textContent || "";
    assert.ok(dockText.includes("カタログ結果"));
    assert.ok(dockText.includes("全選択"));
    assert.ok(dockText.includes("ダウンロード"));
    assert.equal(/目录结果|下载所选|清空筛选|暂无可展示/.test(dockText), false, `CatalogWorkbenchDock leaked zh-CN: ${dockText}`);
    cleanup();

    const confirmView = render(
      <I18nProvider>
        <DownloadDestinationConfirmation
          draft={createDownloadAcquisitionDraft({
            sourceBatchId: "batch-ja-confirm",
            sourceBatchRevision: 1,
            selectionScope: "checked",
            selectedProductIds: ["NISAR_L_RSLC_JA_TEST"],
            selectedProductCount: 1,
            destinationPrefill: "/tmp/downloads",
            layout: "sar_dataset_processing",
            taskPolicy: "manual",
            concurrency: 2,
            selectedScenes: [
              {
                scene_id: "NISAR_L_RSLC_JA_TEST",
                file_name: "NISAR_L_RSLC_JA_TEST.h5",
                platform: "NISAR",
                product_type: "RSLC",
                beam_mode: null,
                polarization: "HH+HV",
                acquisition_datetime: "2025-05-01T00:00:00Z",
                absolute_orbit: null,
                relative_orbit: 12,
                path: 12,
                frame: 34,
                orbit_direction: "ascending",
                file_size_remote: 1024 * 1024 * 1024,
                has_url: true,
              },
            ],
            acquisition: {
              kind: "nisar_subset",
              frozenParameters: {
                subset_aoi: geometry,
                frequency: "A",
                transfer_mode: "subset_only",
                polarizations: ["HH", "HV"],
              },
            },
          })}
          chooseDirectory={async () => null}
          selectedScenes={[
            {
              scene_id: "NISAR_L_RSLC_JA_TEST",
              file_name: "NISAR_L_RSLC_JA_TEST.h5",
              platform: "NISAR",
              product_type: "RSLC",
              beam_mode: null,
              polarization: "HH+HV",
              acquisition_datetime: "2025-05-01T00:00:00Z",
              absolute_orbit: null,
              relative_orbit: 12,
              path: 12,
              frame: 34,
              orbit_direction: "ascending",
              file_size_remote: 1024 * 1024 * 1024,
              has_url: true,
            },
          ]}
          onCancel={() => {}}
          onConfirm={async () => {}}
          onConfirmNisarSubset={async () => {}}
        />
      </I18nProvider>,
    );
    const confirmText = confirmView.container.textContent || "";
    assert.ok(confirmText.includes("配信方式"));
    assert.ok(confirmText.includes("選択済みシーン一覧（1 シーン）"));
    assert.equal(/交付方式|已选景清单|整景原包下载|频段 \(Frequency\)|极化通道/.test(confirmText), false, `DownloadDestinationConfirmation leaked zh-CN: ${confirmText}`);
  } finally {
    cleanup();
    setCurrentLocale("zh-CN");
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  }
});

test("M1 & M2: MapSwipeCompareHud swipe status bar and extractGeeErrorMessage localize cleanly in ja and en", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "ja");
  setCurrentLocale("ja");
  try {
    assert.equal(
      formatCleanSwipeLayerTitle("PROVIDER::UNKNOWN::ITEM::", null),
      "リモートセンシングレイヤー",
    );

    const swipeJa = render(
      <I18nProvider>
        <MapSwipeCompareHud
          swipeLeftLayer={{
            id: "left-1",
            title: "PROVIDER::UNKNOWN::ITEM::LEFT",
            bbox: [110, 30, 111, 31],
            acquisitionDate: "2024-04-01",
          }}
          swipeRightLayer={null}
          onClearSwipe={() => {}}
        />
      </I18nProvider>,
    );
    const swipeBar = swipeJa.getByTestId("scene-swipe-status-bar");
    const swipeText = swipeBar.textContent || "";
    assert.ok(swipeText.includes("左:"));
    assert.ok(swipeText.includes("右:"));
    assert.ok(swipeText.includes("右レイヤーを選択"));
    assert.equal(
      swipeJa.getByTestId("scene-swipe-clear").getAttribute("aria-label"),
      "スワイプ比較を終了",
    );
    assert.equal(/待选右图|待选对比景|退出卷帘对比|遥感图层/.test(swipeText), false, `ja swipe bar leaked zh-CN: ${swipeText}`);
    cleanup();

    const jaErrNull = extractGeeErrorMessage(null, 0, "ja");
    const jaErrObj = extractGeeErrorMessage("[object Object]", 0, "ja");
    const jaErrCode = extractGeeErrorMessage({ code: "GEE_QUOTA" }, 0, "ja");
    const jaErrMixed = extractGeeErrorMessage({ message_zh: "中文错误", message: "Quota exceeded" }, 0, "ja");
    assert.ok(jaErrNull.includes("GEE サービスの呼び出しに失敗しました"));
    assert.ok(jaErrObj.includes("非テキストのエラーオブジェクト"));
    assert.equal(jaErrCode, "GEE エラー (GEE_QUOTA)");
    assert.equal(jaErrMixed, "Quota exceeded");
    for (const msg of [jaErrNull, jaErrObj, jaErrCode]) {
      assert.equal(/服务调用失败|研究区范围|错误/.test(msg), false, `ja GEE error leaked zh-CN: ${msg}`);
    }

    const enErrNull = extractGeeErrorMessage(null, 0, "en");
    assert.ok(enErrNull.includes("GEE service call failed"));
    assert.equal(/[\u4e00-\u9fff]/.test(enErrNull), false);
  } finally {
    cleanup();
    setCurrentLocale("zh-CN");
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  }
});
