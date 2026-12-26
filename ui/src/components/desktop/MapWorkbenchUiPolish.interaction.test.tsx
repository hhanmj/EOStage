import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import React from "react";
import { JSDOM } from "jsdom";
import { cleanup, fireEvent, render, within } from "@testing-library/react";

const dom = new JSDOM("<!doctype html><html><body></body></html>", {
  url: "http://localhost/",
});
globalThis.window = dom.window as unknown as Window & typeof globalThis;
globalThis.document = dom.window.document;
Object.defineProperty(globalThis, "navigator", {
  value: dom.window.navigator,
  configurable: true,
});
globalThis.HTMLElement = dom.window.HTMLElement;
globalThis.Element = dom.window.Element;
globalThis.Node = dom.window.Node;
globalThis.Event = dom.window.Event;
globalThis.MouseEvent = dom.window.MouseEvent;
globalThis.KeyboardEvent = dom.window.KeyboardEvent;
globalThis.CustomEvent = dom.window.CustomEvent;
globalThis.DOMRect = dom.window.DOMRect ?? class DOMRect {} as unknown as typeof DOMRect;
globalThis.ResizeObserver = class ResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
};
globalThis.matchMedia = (() => ({
  matches: false,
  media: "",
  onchange: null,
  addListener() {},
  removeListener() {},
  addEventListener() {},
  removeEventListener() {},
  dispatchEvent() {
    return false;
  },
})) as unknown as typeof window.matchMedia;

const { I18nProvider, LOCALE_STORAGE_KEY } = await import("../../i18n/index");
const { ManualWorkbench } = await import("./ManualWorkbench");
const { ThumbnailSlot } = await import("./ThumbnailSlot");
const { MiddleTruncateText, splitMiddleEllipsis } = await import("../ui/MiddleTruncateText");
import type { SceneRow } from "../../lib/bridge";
import type { ManualWorkbenchProps } from "./ManualWorkbench";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const uiSrcDir = path.resolve(__dirname, "../..");

const sampleBbox = { west: 116.1, south: 39.7, east: 116.7, north: 40.2, crs: "EPSG:4326" };
const sampleGeom = {
  type: "Polygon",
  coordinates: [[[116.1, 39.7], [116.7, 39.7], [116.7, 40.2], [116.1, 40.2], [116.1, 39.7]]],
};

function makeSarScene(idx: number, overrides: Partial<SceneRow> = {}): SceneRow {
  const recentIso = new Date(Date.now() - 2 * 24 * 60 * 60 * 1000).toISOString();
  const sceneId = `S1A_IW_SLC__1SDV_${String(idx).padStart(3, "0")}_20261223T101112_062000_07A1B2_9F1C.SAFE`;
  return {
    product_key: `ASF::SENTINEL-1::${sceneId}`,
    scene_id: sceneId,
    dataset: "science.sentinel-1.standard.v1",
    acquisition_datetime: recentIso,
    orbit_direction: "ASCENDING",
    relative_orbit: 142,
    frame: 489,
    polarization: "VV+VH",
    product_type: "SLC",
    processing_level: "L1",
    bbox: sampleBbox,
    sar_product: {
      product_key: `ASF::SENTINEL-1::${sceneId}`,
      provider: "ASF",
      product_id: sceneId,
      dataset: "SENTINEL-1",
      scene_name: sceneId,
      acquisition_datetime: recentIso,
      orbit_direction: "ASCENDING",
      relative_orbit: 142,
      frame: 489,
      polarization: "VV+VH",
      processing_level: "L1",
      file_size_bytes: 4_200_000_000,
    },
    ...overrides,
  } as SceneRow;
}

function baseWorkbenchProps(overrides: Partial<ManualWorkbenchProps> = {}): ManualWorkbenchProps {
  return {
    layoutWidth: 1440,
    scientificMode: "sar",
    onScientificModeChange: () => {},
    availableSources: [
      {
        resource_id: "science.sentinel-1.standard.v1",
        display_name_zh: "Sentinel-1 SAR",
        family: "sar",
      } as ManualWorkbenchProps["availableSources"][number],
    ],
    activeResourceId: "science.sentinel-1.standard.v1",
    onSelectSource: () => {},
    platforms: ["Sentinel-1A", "Sentinel-1C"],
    onPlatformsChange: () => {},
    productType: "SLC",
    onProductTypeChange: () => {},
    workingAoi: sampleBbox,
    workingGeometry: sampleGeom,
    aoiLabel: "北京市海淀区",
    onReplaceAoi: async () => {},
    startDate: "2026-12-01",
    endDate: "2026-12-25",
    onStartDateChange: () => {},
    onEndDateChange: () => {},
    orbitDirection: "all",
    onOrbitDirectionChange: () => {},
    relativeOrbit: "",
    onRelativeOrbitChange: () => {},
    path: "",
    onPathChange: () => {},
    frame: "",
    onFrameChange: () => {},
    searching: false,
    onTriggerSearch: () => {},
    scenes: [],
    resultTotalCount: 0,
    checkedSceneIds: new Set<string>(),
    onToggleCheckScene: () => {},
    onToggleCheckAll: () => {},
    onDownloadChecked: () => {},
    onRowAction: () => {},
    onSendToAgent: () => {},
    drawMode: "rect",
    onDrawModeChange: () => {},
    drawActive: false,
    onDrawActiveChange: () => {},
    onDrawComplete: () => {},
    onMapViewChange: () => {},
    ...overrides,
  };
}

test.afterEach(() => {
  cleanup();
  window.localStorage.clear();
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
});

test("Left panel localizes Ascending/Descending in zh-CN, renders non-truncated AOI area badge, soft platform pills, and bottom scroll fade", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const view = render(
    <I18nProvider>
      <ManualWorkbench {...baseWorkbenchProps()} />
    </I18nProvider>,
  );

  // 1a: Orbit direction buttons use Chinese 升轨 / 降轨 instead of Ascending / Descending
  const orbitGroup = view.container.querySelector('[data-condition-group="orbit"]') as HTMLElement;
  assert.ok(orbitGroup, "orbit condition group should render");
  assert.ok(within(orbitGroup).getByRole("button", { name: "升轨" }));
  assert.ok(within(orbitGroup).getByRole("button", { name: "降轨" }));
  assert.equal(orbitGroup.textContent?.includes("Ascending"), false);
  assert.equal(orbitGroup.textContent?.includes("Descending"), false);

  // 1b: Explicit non-truncated AOI area badge below extent input (never inside input value)
  const areaBadge = view.getByTestId("aoi-area-badge");
  assert.ok(areaBadge.textContent?.includes("km²"), `expected km² in aoi-area-badge, got ${areaBadge.textContent}`);
  assert.equal(areaBadge.className.includes("tabular-nums"), true);
  assert.equal(areaBadge.className.includes("whitespace-nowrap"), true);
  assert.equal(areaBadge.className.includes("truncate"), false);
  const extentInput = view.getByLabelText("空间范围") as HTMLInputElement;
  assert.equal(extentInput.value.includes("km²"), false, "AOI input must not stuff km² inside input value");

  // 1c: Bottom fade overlay matches panel surface (#fafafa / #141416) & Chinese+number spacing on date presets
  const bottomFade = view.getByTestId("conditions-bottom-fade");
  assert.ok(bottomFade.className.includes("from-[#fafafa]"));
  assert.ok(bottomFade.className.includes("dark:from-[#141416]"));
  assert.equal(bottomFade.className.includes("from-sp-canvas"), false);
  assert.ok(view.getByRole("button", { name: "近 3 月" }));
  assert.ok(view.getByRole("button", { name: "近 1 年" }));

  // 2b: S1 platform pills use restrained neutral bg-sp-selected instead of solid-brick bg-sp-accent-fill
  const platFilter = view.getByTestId("sar-platform-filter");
  const s1aBtn = within(platFilter).getByRole("button", { name: "Sentinel-1A" });
  assert.equal(s1aBtn.className.includes("bg-sp-accent-fill"), false);
  assert.equal(s1aBtn.className.includes("bg-sp-selected"), true);
});

test("Right panel 0-scene empty state hides batch toolbars & non-SAR footer, while keeping SAR companion trigger accessible and resetting stale popover", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const opticalEmpty = render(
    <I18nProvider>
      <ManualWorkbench
        {...baseWorkbenchProps({
          activeResourceId: "science.sentinel-2.l2a.v1",
          availableSources: [
            {
              resource_id: "science.sentinel-2.l2a.v1",
              display_name_zh: "Sentinel-2 L2A",
              family: "optical",
            } as ManualWorkbenchProps["availableSources"][number],
          ],
          scenes: [],
          resultTotalCount: 0,
          activeSourceView: {
            resource_id: "science.sentinel-2.l2a.v1",
            batch_id: "batch-empty-opt",
            searched_at: new Date().toISOString(),
            item_count: 0,
            last_error: null,
          } as ManualWorkbenchProps["activeSourceView"],
        })}
      />
    </I18nProvider>,
  );
  assert.equal(opticalEmpty.queryByTestId("btn-send-workbench-to-agent"), null);
  assert.equal(opticalEmpty.queryByTestId("select-current-page"), null);
  assert.equal(opticalEmpty.queryByTestId("result-quick-filter-bar"), null);
  assert.equal(opticalEmpty.queryByTestId("results-footer-bar"), null);
  assert.equal(opticalEmpty.queryByLabelText("本次条件"), null);
  assert.ok(opticalEmpty.getByText("当前条件下未找到匹配影像"));
  cleanup();
  window.localStorage.clear();
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");

  // SAR 0-scene keeps minimal companion-only footer so standalone 30m DEM AOI download & Jump-to-GACOS remain accessible
  const sarProps = baseWorkbenchProps({
    scenes: [makeSarScene(1)],
    resultTotalCount: 1,
    onTriggerStandaloneCompanion: () => {},
    onJumpToGacos: () => {},
  });
  const sarView = render(
    <I18nProvider>
      <ManualWorkbench {...sarProps} />
    </I18nProvider>,
  );
  fireEvent.click(sarView.getByTestId("btn-companion-download"));
  assert.ok(sarView.getByTestId("companion-download-popover"));

  // Transitioning to 0 scenes resets stale companionPopoverOpen to false while keeping btn-companion-download accessible
  sarView.rerender(
    <I18nProvider>
      <ManualWorkbench
        {...sarProps}
        scenes={[]}
        resultTotalCount={0}
        activeSourceView={{
          resource_id: "science.sentinel-1.standard.v1",
          batch_id: "batch-empty-sar",
          searched_at: new Date().toISOString(),
          item_count: 0,
          last_error: null,
        } as ManualWorkbenchProps["activeSourceView"]}
      />
    </I18nProvider>,
  );
  assert.equal(sarView.queryByTestId("companion-download-popover"), null, "stale popover resets when scenes drop to 0");
  assert.equal(sarView.queryByTestId("btn-send-workbench-to-agent"), null);
  const companionFooter = sarView.getByTestId("results-footer-bar");
  assert.equal(companionFooter.getAttribute("data-companion-only"), "true");
  fireEvent.click(sarView.getByTestId("btn-companion-download"));
  assert.ok(sarView.getByTestId("companion-download-popover"), "0-scene SAR companion popover still opens on click");
  assert.ok(sarView.getByTestId("btn-jump-to-gacos"));
});

test("Single-scene SAR card eliminates batch orbit copy & duplicate blue dot, uses Radar placeholder, and softens companion button border", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const scene = makeSarScene(1);
  const view = render(
    <I18nProvider>
      <ManualWorkbench
        {...baseWorkbenchProps({
          scenes: [scene],
          resultTotalCount: 1,
        })}
      />
    </I18nProvider>,
  );

  // 2c: No redundant "本次条件" bar & bottom scroll spacer present
  assert.equal(view.queryByLabelText("本次条件"), null);
  assert.ok(view.getByTestId("results-scroll-bottom-spacer"));

  // 2b: Companion download button does not use harsh border-sp-text
  const companionBtn = view.getByTestId("btn-companion-download");
  assert.equal(/\bborder-sp-text\b(?![/])/.test(companionBtn.className), false);

  // 3a: Single-scene companion badge uses compact copy without batch plural text or second blue dot
  const badge = view.getByTestId("row-companion-badge");
  assert.equal(badge.textContent?.includes("POEORB 待发布"), true, `got: ${badge.textContent}`);
  assert.equal(badge.textContent?.includes("1 景尚未发布"), false);
  assert.equal(badge.querySelector(".bg-sp-accent"), null, "companion badge must not render a second blue dot");

  // 3b: SAR scene without quicklook renders calm Radar placeholder (not ImageOff)
  const sarThumb = view.getByTestId("thumbnail-sar-placeholder");
  assert.ok(sarThumb.querySelector(".lucide-radar"), "SAR placeholder should render Radar icon");
  assert.equal(sarThumb.querySelector(".lucide-image-off"), null);

  // 5a: Directional collapse icons (PanelLeftClose & PanelRightClose)
  assert.ok(view.container.querySelector(".lucide-panel-left-close"));
  assert.ok(view.container.querySelector(".lucide-panel-right-close"));
});

test("Select-all deduplicates 全选本页 when all results are already loaded (loaded === total)", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const scenes = Array.from({ length: 260 }, (_, i) => makeSarScene(i + 1));

  // All 260/260 loaded -> only select-all-matching, no redundant select-current-page
  const fullView = render(
    <I18nProvider>
      <ManualWorkbench
        {...baseWorkbenchProps({
          scenes,
          resultTotalCount: 260,
          hasMoreResults: false,
          onToggleSelectAllMatching: () => {},
        })}
      />
    </I18nProvider>,
  );
  assert.ok(fullView.getByTestId("select-all-matching"));
  assert.equal(fullView.queryByTestId("select-current-page"), null);
  cleanup();
  window.localStorage.clear();
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");

  // Partial 260/380 loaded (hasMoreResults = true) -> both select-current-page and select-all-matching render
  const partialView = render(
    <I18nProvider>
      <ManualWorkbench
        {...baseWorkbenchProps({
          scenes,
          resultTotalCount: 380,
          hasMoreResults: true,
          onToggleSelectAllMatching: () => {},
        })}
      />
    </I18nProvider>,
  );
  assert.ok(partialView.getByTestId("select-all-matching"));
  assert.ok(partialView.getByTestId("select-current-page"));
});

test("MiddleTruncateText preserves extensions, ignores decimal titles, and keeps NFD grapheme clusters intact", () => {
  const filename = "S1A_IW_SLC__1SDV_20261223T101112_062000_07A1B2_9F1C.SAFE.zip";
  const [head, tail] = splitMiddleEllipsis(filename, 12);
  assert.ok(head.length > 0 && tail.endsWith(".zip"));
  assert.equal(/^\s/.test(tail), false, "tail must never start with a stray space");
  assert.equal(head + tail, filename);

  const spaced = "SWOT_L2_HR_RiverSP_Reach_025_014_AS  20261223_v2.nc";
  const [h2, t2] = splitMiddleEllipsis(spaced, 16);
  assert.equal(/^\s/.test(t2), false, "tail must strip/shift past leading whitespace");
  assert.equal(h2 + t2, spaced);

  // Decimal earthquake title must NOT be misclassified as a file extension
  const quakeTitle = "M 5.8 - 14.5 km NNW of Ridgecrest";
  const [qHead, qTail] = splitMiddleEllipsis(quakeTitle, 10);
  assert.equal(qHead + qTail, quakeTitle);
  assert.equal(qTail.length <= 10, true, `decimal title tail should stay within suffixLength, got: ${qTail}`);

  // macOS NFD combining dakuten (\u3099) must never be orphaned at the start of tail
  const nfdJapanese = "データ_か\u3099き\u3099く\u3099け\u3099こ\u3099_さ\u3099し\u3099す\u3099せ\u3099そ\u3099_2026.tif";
  const [jHead, jTail] = splitMiddleEllipsis(nfdJapanese, 10);
  assert.equal(jHead + jTail, nfdJapanese);
  assert.equal(/^[\u3099\u309A]/.test(jTail), false, "tail must never start with a stray combining mark");

  const view = render(<MiddleTruncateText text={filename} />);
  assert.equal(view.container.textContent, filename);
});

test("Notice deduplication hides inlineToolResult when results column is expanded and message matches, but preserves distinct messages and collapsed fallback", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const msg = "当前区域无可用归档（归档起始于 2024-01）";
  const view = render(
    <I18nProvider>
      <ManualWorkbench
        {...baseWorkbenchProps({
          layoutWidth: 1440,
          inlineToolResult: { ok: true, message: msg },
          taskOutcomeNotice: { tone: "neutral", text: msg },
        })}
      />
    </I18nProvider>,
  );
  // Expanded 2-column layout: duplicate notice appears exactly once (in right panel, not duplicated in left panel)
  assert.equal(view.getAllByText(msg).length, 1);

  // Collapse results column: left panel fallback shows inlineToolResult so feedback is never lost
  fireEvent.click(view.getByRole("button", { name: "收起结果" }));
  assert.equal(view.getAllByText(msg).length, 1);

  cleanup();
  window.localStorage.clear();
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");

  // Distinct messages must both stay visible when results column is expanded
  const distinctNotice = "已创建 Sentinel-1 下载任务";
  const distinctDemError = "DEM 下载失败：请先配置凭据";
  const distinctView = render(
    <I18nProvider>
      <ManualWorkbench
        {...baseWorkbenchProps({
          layoutWidth: 1440,
          inlineToolResult: { ok: false, message: distinctDemError },
          taskOutcomeNotice: { tone: "neutral", text: distinctNotice },
        })}
      />
    </I18nProvider>,
  );
  assert.equal(distinctView.getAllByText(distinctNotice).length, 1);
  assert.equal(distinctView.getAllByText(distinctDemError).length, 1);
});

test("ThumbnailSlot renders calm Radar glyph for SAR scenes without quicklooks", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const view = render(
    <I18nProvider>
      <ThumbnailSlot scene={makeSarScene(99)} />
    </I18nProvider>,
  );
  const slot = view.getByTestId("thumbnail-sar-placeholder");
  assert.ok(slot.querySelector(".lucide-radar"));
  assert.equal(slot.querySelector(".lucide-image-off"), null);
});

test("Static hygiene: notice deduplication in ManualWorkbench, dark-mode disabled button uses muted zinc, and map legend spacing refined", () => {
  const manualSrc = fs.readFileSync(path.join(uiSrcDir, "components/desktop/ManualWorkbench.tsx"), "utf8");
  assert.ok(
    manualSrc.includes("inlineToolResult.message.trim() === taskOutcomeNotice.text.trim()"),
    "ManualWorkbench must suppress duplicate inlineToolResult only when its message matches taskOutcomeNotice while results column is expanded",
  );

  const cssSrc = fs.readFileSync(path.join(uiSrcDir, "index.css"), "utf8");
  assert.ok(
    cssSrc.includes(".dark .eo-tactile-primary:disabled") && cssSrc.includes("background-color: #27272a"),
    "index.css must style dark-mode disabled primary buttons with muted dark-zinc surface",
  );

  const mapSrc = fs.readFileSync(path.join(uiSrcDir, "components/WorkbenchMap.tsx"), "utf8");
  assert.ok(
    mapSrc.includes("grid gap-x-3 gap-y-1 px-2.5 pb-2 pt-1.5"),
    "WorkbenchMap legend grid should have refined spacing",
  );
});
