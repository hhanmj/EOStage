import "../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { cleanup, fireEvent, render, within } from "@testing-library/react";
import { waitFor } from "@testing-library/react";
import {
  computeUnifiedBaseLayerId,
  computeUnifiedSourceId,
} from "@/lib/spatial/unifiedMapLibreRenderer";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale } from "@/i18n";
import type { Bbox, SceneRow } from "@/lib/bridge";
import type { SourceDescriptor } from "@/shell/api/types";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import {
  MULTI_SOURCE_BATCH_COLORS,
  agentBatchViewKey,
  agentMergedBatchViewKey,
  clearResultBatchViewStateStoreForTest,
  peekResultBatchViewState,
  setResultBatchCheckedIds,
  setResultBatchFilterText,
  setResultBatchGroupMode,
  setResultBatchSort,
  workbenchBatchViewKey,
} from "@/lib/resultBatchViewStateStore";
import { createMapLibreRuntime } from "../../test-utils/mapLibreRuntime";
import { MAP_ASC_COLOR, MAP_DESC_COLOR } from "@/lib/sceneFootprintColor";
import { trackKey } from "@/shell/api/mapLinkLogic";
import {
  findMatchingMultiSourceBatchIndex,
  type WorkbenchMultiSourceBatch,
} from "@/shell/api/workbenchAgentHandoff";
import {
  buildDetachedWorkbenchHandoffPatch,
  clearAgentSessionWorkspaceCache,
  setAgentSessionWorkspaceState,
  type AgentSessionBatchEntry,
} from "@/shell/api/agentSessionWorkspace";
import { AgentUnifiedResultsDeck } from "./agent/AgentMultiBatchResultsView";
import { AgentComposer } from "./AgentComposer";
import { WorkbenchMap } from "../WorkbenchMap";
import { ManualWorkbench } from "./ManualWorkbench";
import { updateWorkbenchToolOptions } from "./ManualConditionsPanel";

const scopedSource = (url: string) =>
  `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
const hooks = registerHooks({
  load(url, context, nextLoad) {
    if (url.endsWith("/DesktopWorkbench.tsx") || url.endsWith("/DesktopAgentWorkbench.tsx")) {
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(scopedSource(url), {
          loader: "tsx",
          format: "esm",
          jsx: "automatic",
        }).code,
      };
    }
    return nextLoad(url, context);
  },
});
const { DesktopWorkbench } = await import("./DesktopWorkbench");
hooks.deregister();

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  clearAgentSessionWorkspaceCache();
  clearResultBatchViewStateStoreForTest();
  window.localStorage.clear();
  window.location.hash = "";
  setCurrentLocale("zh-CN");
  updateWorkbenchToolOptions({
    nisarProductLevel: "RSLC",
    nisarReleaseTiers: ["validated", "provisional"],
  });
});

const WUHAN_BBOX: Bbox = { west: 113.7, south: 29.9, east: 115.1, north: 31.3, crs: "EPSG:4326" };
const WUHAN_GEO = {
  type: "Polygon",
  coordinates: [[[113.7, 29.9], [115.1, 29.9], [115.1, 31.3], [113.7, 31.3], [113.7, 29.9]]],
};

const S1_SCENES: SceneRow[] = [
  {
    scene_id: "s1-t113-f19-a",
    file_name: "S1A_IW_SLC__1SDV_20261201T100000_001.zip",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    orbit_direction: "ASCENDING",
    relative_orbit: 113,
    path: 113,
    frame: 19,
    acquisition_datetime: "2026-12-01T10:00:00Z",
    has_url: true,
    file_size_remote: 4_100_000_000,
    footprint_bbox: { west: 114.0, south: 30.2, east: 114.6, north: 30.8, crs: "EPSG:4326" },
    footprint_geojson: WUHAN_GEO,
  },
  {
    scene_id: "s1-t113-f20-b",
    file_name: "S1A_IW_SLC__1SDV_20261213T100030_002.zip",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    orbit_direction: "ASCENDING",
    relative_orbit: 113,
    path: 113,
    frame: 20,
    acquisition_datetime: "2026-12-13T10:00:30Z",
    has_url: true,
    file_size_remote: 4_200_000_000,
    footprint_bbox: { west: 114.0, south: 30.6, east: 114.6, north: 31.1, crs: "EPSG:4326" },
    footprint_geojson: WUHAN_GEO,
  },
  {
    scene_id: "s1-t40-f10-c",
    file_name: "S1B_IW_SLC__1SDV_20261205T220000_003.zip",
    platform: "Sentinel-1B",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    orbit_direction: "DESCENDING",
    relative_orbit: 40,
    path: 40,
    frame: 10,
    acquisition_datetime: "2026-12-05T22:00:00Z",
    has_url: true,
    file_size_remote: 3_900_000_000,
    footprint_bbox: { west: 113.8, south: 30.1, east: 114.4, north: 30.7, crs: "EPSG:4326" },
    footprint_geojson: WUHAN_GEO,
  },
];

const NISAR_SCENES: SceneRow[] = [
  {
    scene_id: "nisar-t84-f50-a",
    file_name: "NISAR_L1_PR_RSLC_001_WUHAN.h5",
    platform: "NISAR",
    product_type: "RSLC",
    beam_mode: "LSAR",
    polarization: "HH+HV",
    orbit_direction: "ASCENDING",
    relative_orbit: 84,
    path: 84,
    frame: 50,
    acquisition_datetime: "2026-12-10T11:00:00Z",
    has_url: true,
    file_size_remote: 12_000_000_000,
    footprint_bbox: { west: 114.1, south: 30.3, east: 114.9, north: 31.0, crs: "EPSG:4326" },
    footprint_geojson: WUHAN_GEO,
  },
];

function makeInitialMultiBatches(): WorkbenchMultiSourceBatch[] {
  return [
    {
      batchId: "b-s1",
      resourceId: "science.sentinel-1.standard.v1",
      sourceLabel: "Sentinel-1 SLC",
      revision: 1,
      scenes: S1_SCENES,
      totalCount: S1_SCENES.length,
      rowStates: new Map(),
      visible: true,
      color: MULTI_SOURCE_BATCH_COLORS[0],
      searchParams: { productType: "SLC", nisarProductLevel: null, startDate: "2026-12-01", endDate: "2026-12-13" },
      updatedAtMs: 1,
    },
    {
      batchId: "b-nisar",
      resourceId: "science.nisar.l.rslc.provisional.v1",
      sourceLabel: "NISAR RSLC",
      revision: 1,
      scenes: NISAR_SCENES,
      totalCount: NISAR_SCENES.length,
      rowStates: new Map(),
      visible: true,
      color: MULTI_SOURCE_BATCH_COLORS[1],
      searchParams: { productType: "RSLC", nisarProductLevel: "RSLC", startDate: "2026-12-10", endDate: "2026-12-10" },
      updatedAtMs: 2,
    },
  ];
}

test("ManualWorkbench hides multi-source bar for single source and renders capsule bar + independent eye toggles for N>=2", () => {
  function WorkbenchHarness({ initialBatches }: { initialBatches: WorkbenchMultiSourceBatch[] }) {
    const [batches, setBatches] = useState(initialBatches);
    const [activeId, setActiveId] = useState<string | null>(initialBatches[0]?.batchId ?? null);
    const active = batches.find((b) => b.batchId === activeId) ?? batches[0];
    const [checked, setChecked] = useState<Set<string>>(() => new Set());
    return (
      <I18nProvider>
        <div style={{ width: 1400, height: 800 }}>
          <div data-testid="probe-active-batch">{active?.batchId ?? ""}</div>
          <div data-testid="probe-active-resource">{active?.resourceId ?? ""}</div>
          <ManualWorkbench
            isVisible={true}
            scientificMode="sar"
            onScientificModeChange={() => {}}
            onResetParams={() => {}}
            availableSources={[
              { resource_id: "science.sentinel-1.standard.v1", display_name: "Sentinel-1" } as any,
              { resource_id: "science.nisar.l.rslc.provisional.v1", display_name: "NISAR L-Band" } as any,
            ]}
            activeResourceId={active?.resourceId ?? "science.sentinel-1.standard.v1"}
            onSelectSource={() => {}}
            productType={active?.searchParams.productType ?? "SLC"}
            onProductTypeChange={() => {}}
            workingAoi={WUHAN_BBOX}
            workingGeometry={WUHAN_GEO}
            aoiLabel="武汉市"
            onReplaceAoi={async () => {}}
            onImportVectorSuccess={() => {}}
            startDate={active?.searchParams.startDate ?? "2026-12-01"}
            endDate={active?.searchParams.endDate ?? "2026-12-13"}
            onStartDateChange={() => {}}
            onEndDateChange={() => {}}
            orbitDirection="all"
            onOrbitDirectionChange={() => {}}
            relativeOrbit=""
            onRelativeOrbitChange={() => {}}
            frame=""
            onFrameChange={() => {}}
            searching={false}
            onTriggerSearch={() => {}}
            activeSourceView={
              active
                ? {
                    resource_id: active.resourceId,
                    batch_id: active.batchId,
                    revision: active.revision,
                    item_count: active.totalCount,
                    searched_at: "2026-12-13T10:00:00Z",
                    pending_request_id: null,
                    last_error: null,
                  }
                : null
            }
            scenes={active?.scenes ?? []}
            resultTotalCount={active?.totalCount ?? 0}
            selectedSceneId={null}
            onSelectScene={() => {}}
            checkedSceneIds={checked}
            onToggleCheckScene={(id) =>
              setChecked((prev) => {
                const next = new Set(prev);
                if (next.has(id)) next.delete(id);
                else next.add(id);
                return next;
              })
            }
            onToggleCheckAll={() => {}}
            onRowAction={() => {}}
            onDownloadChecked={() => {}}
            downloadBusy={false}
            creatingItemIds={new Set()}
            batchCreating={false}
            drawMode="none"
            drawActive={false}
            onDrawModeChange={() => {}}
            onDrawActiveChange={() => {}}
            onClearLayers={() => {}}
            onRectDraw={() => {}}
            onPolygonDraw={() => {}}
            onPointDraw={() => {}}
            mapLayerKey="osm"
            onLayerChange={() => {}}
            multiSourceBatches={batches}
            activeMultiSourceBatchId={activeId}
            onSelectMultiSourceBatch={(id) => setActiveId(id)}
            onToggleMultiSourceBatchVisibility={(id) =>
              setBatches((prev) =>
                prev.map((b) => (b.batchId === id ? { ...b, visible: !b.visible } : b))
              )
            }
            onRemoveMultiSourceBatch={(id) =>
              setBatches((prev) => prev.filter((b) => b.batchId !== id))
            }
          />
        </div>
      </I18nProvider>
    );
  }

  // 1. Single source (N=1) -> zero switcher bar noise
  const singleView = render(<WorkbenchHarness initialBatches={[makeInitialMultiBatches()[0]]} />);
  assert.ok(singleView.queryByTestId("workbench-multi-source-bar") === null);
  cleanup();

  // 2. Multi-source (N=2) -> capsule bar renders with matching colors, eye toggle does not switch active batch
  const multiView = render(<WorkbenchHarness initialBatches={makeInitialMultiBatches()} />);
  const bar = multiView.getByTestId("workbench-multi-source-bar");
  assert.ok(bar !== null);
  assert.ok(bar.className.includes("flex-wrap"), "multi-source bar must wrap instead of scrolling horizontally");
  assert.equal(bar.className.includes("overflow-x-auto"), false, "multi-source bar must not introduce horizontal scrollbar");
  assert.equal(bar.className.includes("no-scrollbar"), false);
  const s1Capsule = multiView.getByTestId("workbench-multi-source-capsule-b-s1");
  assert.ok(s1Capsule.className.includes("px-2 py-1"));
  const s1Tab = multiView.getByTestId("btn-select-multi-source-b-s1");
  assert.equal(s1Tab.getAttribute("title"), "Sentinel-1 SLC");
  const s1Label = within(s1Tab).getByText("Sentinel-1 SLC");
  assert.ok(s1Label.className.includes("max-w-[10.5rem]"));
  assert.ok(s1Label.className.includes("truncate"));
  assert.equal(s1Label.getAttribute("title"), "Sentinel-1 SLC");
  assert.ok(multiView.getByTestId("btn-toggle-multi-source-eye-b-s1").className.includes("shrink-0"));
  assert.ok(multiView.getByTestId("btn-remove-multi-source-b-s1").className.includes("shrink-0"));
  assert.ok((bar.textContent ?? "").includes("Sentinel-1 SLC"));
  assert.ok((bar.textContent ?? "").includes("NISAR RSLC"));
  const s1Dot = multiView.getByTestId("multi-source-dot-b-s1") as HTMLElement;
  const nisarDot = multiView.getByTestId("multi-source-dot-b-nisar") as HTMLElement;
  assert.equal(s1Dot.getAttribute("data-indicator-kind"), "active-solid");
  assert.equal(s1Dot.style.backgroundColor, "", "active capsule must use neutral solid indicator, not blue/orange dot");
  assert.equal(nisarDot.getAttribute("data-indicator-kind"), "overlay-dashed");
  assert.equal(nisarDot.style.borderColor, "rgb(5, 150, 105)"); // #059669 non-blue/non-orange dashed swatch

  // Toggle eye on non-active NISAR capsule -> active batch stays Sentinel-1
  const nisarEye = multiView.getByTestId("btn-toggle-multi-source-eye-b-nisar");
  fireEvent.click(nisarEye);
  assert.equal(nisarEye.getAttribute("aria-pressed"), "true");
  assert.equal(multiView.getByTestId("probe-active-batch").textContent, "b-s1");

  // Configure "同轨" + collapse Track 113 on Sentinel-1
  const s1TrackKey = trackKey(S1_SCENES[0])!;
  fireEvent.click(multiView.getByTestId("grouping-mode-track"));
  const track113Header = multiView.getByTestId(`sar-stack-group-${s1TrackKey}`);
  const track113CollapseBtn = within(track113Header).getByRole("button", { expanded: true });
  fireEvent.click(track113CollapseBtn);
  assert.equal(track113CollapseBtn.getAttribute("aria-expanded"), "false");

  // Click NISAR capsule -> switches active batch & resourceId
  fireEvent.click(multiView.getByTestId("btn-select-multi-source-b-nisar"));
  assert.equal(multiView.getByTestId("probe-active-batch").textContent, "b-nisar");
  assert.equal(
    multiView.getByTestId("probe-active-resource").textContent,
    "science.nisar.l.rslc.provisional.v1",
  );

  // Switch back to Sentinel-1 -> "同轨" mode & collapsed Track 113 MUST remain intact!
  fireEvent.click(multiView.getByTestId("btn-select-multi-source-b-s1"));
  assert.equal(
    multiView.getByTestId("grouping-mode-track").getAttribute("aria-pressed"),
    "true",
  );
  const restoredHeader = multiView.getByTestId(`sar-stack-group-${s1TrackKey}`);
  const restoredCollapseBtn = within(restoredHeader).getByRole("button", { expanded: false });
  assert.equal(restoredCollapseBtn.getAttribute("aria-expanded"), "false");
});

test("Per-batch view state persists across AgentUnifiedResultsDeck tab switches and carries into Map Workbench", () => {
  const agentBatches: AgentSessionBatchEntry[] = [
    {
      batchId: "b-s1",
      resourceId: "science.sentinel-1.standard.v1",
      revision: 1,
      scenes: S1_SCENES,
      rowStates: new Map(),
      totalCount: S1_SCENES.length,
      updatedAtMs: 1,
    },
    {
      batchId: "b-nisar",
      resourceId: "science.nisar.l.rslc.provisional.v1",
      revision: 1,
      scenes: NISAR_SCENES,
      rowStates: new Map(),
      totalCount: NISAR_SCENES.length,
      updatedAtMs: 2,
    },
  ];

  function AgentDeckHarness() {
    const [activeFilter, setActiveFilter] = useState<"all" | string>("b-s1");
    const activeBatch = agentBatches.find((b) => b.batchId === activeFilter) ?? agentBatches[0];
    return (
      <I18nProvider>
        <AgentUnifiedResultsDeck
          scenes={activeBatch.scenes}
          totalCount={activeBatch.totalCount}
          batches={agentBatches}
          activeFilter={activeFilter}
          combinedCount={4}
          onSelectFilter={setActiveFilter}
          defaultBatchId={activeBatch.batchId}
          checkedSceneIds={new Set()}
          creatingItemIds={new Set()}
        />
      </I18nProvider>
    );
  }

  const view = render(<AgentDeckHarness />);
  const agentBar = view.getByTestId("agent-multi-batch-bar");
  assert.ok(agentBar.className.includes("flex-wrap"), "agent-multi-batch-bar must wrap on narrow panes");
  assert.equal(agentBar.className.includes("overflow-x-auto"), false, "agent-multi-batch-bar must not clip behind horizontal scroll");
  assert.equal(agentBar.className.includes("no-scrollbar"), false);
  // Single-source mode in Agent split-screen: selected source is active-solid, hidden source is inactive-hidden (never misleading overlay-dashed)
  const agentS1Dot = view.getByTestId("agent-batch-dot-b-s1") as HTMLElement;
  const agentNisarDot = view.getByTestId("agent-batch-dot-b-nisar") as HTMLElement;
  assert.equal(agentS1Dot.getAttribute("data-indicator-kind"), "active-solid");
  assert.equal(agentS1Dot.style.backgroundColor, "");
  assert.equal(agentNisarDot.getAttribute("data-indicator-kind"), "inactive-hidden");
  assert.equal(agentNisarDot.style.borderColor, "");

  // Default "all" mode: every dataset pill is visible on map with neutral active-solid indicator
  fireEvent.click(view.getByTestId("agent-batch-pill-all"));
  assert.equal(view.getByTestId("agent-batch-dot-b-s1").getAttribute("data-indicator-kind"), "active-solid");
  assert.equal(view.getByTestId("agent-batch-dot-b-nisar").getAttribute("data-indicator-kind"), "active-solid");
  fireEvent.click(view.getByTestId("agent-batch-pill-b-s1"));

  // Switch Sentinel-1 to "同轨" and collapse Track 113
  const s1TrackKey = trackKey(S1_SCENES[0])!;
  fireEvent.click(view.getByTestId("grouping-mode-track"));
  const header = view.getByTestId(`sar-stack-group-${s1TrackKey}`);
  fireEvent.click(within(header).getByRole("button", { expanded: true }));

  // Switch to NISAR tab and back to Sentinel-1
  fireEvent.click(view.getByTestId("agent-batch-pill-b-nisar"));
  fireEvent.click(view.getByTestId("agent-batch-pill-b-s1"));

  assert.equal(view.getByTestId("grouping-mode-track").getAttribute("aria-pressed"), "true");
  const restored = view.getByTestId(`sar-stack-group-${s1TrackKey}`);
  assert.equal(within(restored).getByRole("button", { expanded: false }).getAttribute("aria-expanded"), "false");

  const stored = peekResultBatchViewState("b-s1");
  assert.equal(stored?.groupMode, "track");
  assert.deepEqual(stored?.collapsedGroupKeys, [s1TrackKey]);

  // Verify pre-seeded store state survives immediately on a fresh ManualWorkbench mount
  setResultBatchGroupMode("b-nisar", "frame");
  assert.equal(peekResultBatchViewState("b-nisar")?.groupMode, "frame");
});

test("WorkbenchMap renders simultaneous non-active multi-source overlay layers with matching legend entries", async () => {
  const fake = createMapLibreRuntime();
  render(
    <I18nProvider>
      <div style={{ width: 900, height: 600 }}>
        <WorkbenchMap
          isVisible={true}
          declutter
          chrome="panel"
          bbox={WUHAN_BBOX}
          aoiBbox={WUHAN_BBOX}
          aoiGeometry={WUHAN_GEO}
          aoiName="武汉市"
          scenes={S1_SCENES}
          globeRuntimeLoader={async () => fake.runtime}
          multiSourceActiveLegend={{
            batchId: "b-s1",
            sourceLabel: "Sentinel-1 SLC",
            color: MULTI_SOURCE_BATCH_COLORS[0],
            sceneCount: S1_SCENES.length,
            visible: true,
          }}
          multiSourceOverlayLayers={[
            {
              batchId: "b-nisar",
              resourceId: "science.nisar.l.rslc.provisional.v1",
              sourceLabel: "NISAR RSLC",
              color: MULTI_SOURCE_BATCH_COLORS[1],
              scenes: NISAR_SCENES,
              visible: true,
            },
          ]}
        />
      </div>
    </I18nProvider>,
  );

  const overlayLineId = `${computeUnifiedBaseLayerId("multisource-overlay:b-nisar")}-line`;
  const scenesSrcId = computeUnifiedSourceId("workbench:scene-footprints");
  await waitFor(() => {
    const lineLayer = fake.layers.get(overlayLineId);
    assert.ok(lineLayer, "Expected simultaneous multi-source overlay line layer");
    const lc = lineLayer.paint["line-color"];
    const baseColor = Array.isArray(lc)
      ? (Array.isArray(lc[lc.length - 1]) ? lc[lc.length - 1][lc[lc.length - 1].length - 1] : lc[lc.length - 1])
      : lc;
    assert.equal(baseColor, MULTI_SOURCE_BATCH_COLORS[1]);
    assert.deepEqual(lineLayer.paint["line-dasharray"], [3, 2]);
    const lo = lineLayer.paint["line-opacity"];
    const baseOp = Array.isArray(lo) ? Number(lo[lo.length - 1]) : Number(lo);
    assert.ok(baseOp > 0 && baseOp < 1);

    // Active source footprints MUST preserve native Asc (blue) / Desc (orange) semantic colors!
    const scenesSource = fake.sources.get(scenesSrcId);
    assert.ok(scenesSource, "Expected active globe-scenes source");
    const features = (scenesSource.data as { features: Array<{ properties: { sceneLabel: string; color: string } }> }).features;
    const ascFeature = features.find((f) => f.properties.sceneLabel === "s1-t113-f19-a");
    const descFeature = features.find((f) => f.properties.sceneLabel === "s1-t40-f10-c");
    assert.equal(ascFeature?.properties.color, MAP_ASC_COLOR, "Active Ascending scene must keep native blue");
    assert.equal(descFeature?.properties.color, MAP_DESC_COLOR, "Active Descending scene must keep native orange");
  });

  const legendGrid = document.querySelector('[data-testid="map-dock-legend-grid"]');
  assert.ok(legendGrid, "Expected legend grid");
  const legendText = legendGrid.textContent ?? "";
  assert.ok(legendText.includes("升轨"), "Legend must show native Ascending swatch for active source");
  assert.ok(legendText.includes("降轨"), "Legend must show native Descending swatch for active source");
  assert.ok(legendText.includes("Sentinel-1 SLC (3)"));
  assert.ok(legendText.includes("NISAR RSLC (1)"));
  // Orbit swatches render as solid lines matching map outlines, separated by a divider from multi-source rows
  const ascSwatch = document.querySelector('[data-testid="legend-orbit-asc-swatch"]') as HTMLElement | null;
  const descSwatch = document.querySelector('[data-testid="legend-orbit-desc-swatch"]') as HTMLElement | null;
  assert.ok(ascSwatch && ascSwatch.className.includes("border-solid"), "Asc legend swatch must be a solid line");
  assert.ok(descSwatch && descSwatch.className.includes("border-solid"), "Desc legend swatch must be a solid line");
  assert.ok(document.querySelector('[data-testid="map-dock-legend-primary-section"]'), "Expected primary legend section");
  assert.ok(document.querySelector('[data-testid="map-dock-legend-multisource-divider"]'), "Expected divider before multi-source section");
  assert.ok(document.querySelector('[data-testid="map-dock-legend-multisource-section"]'), "Expected multi-source legend section");
  assert.ok(document.querySelector('[data-testid="legend-ms-active-swatch"]'), "Expected solid neutral active-source swatch");
  const overlayLegendSwatch = document.querySelector('[data-testid="legend-ms-overlay-swatch-b-nisar"]') as HTMLElement | null;
  assert.ok(overlayLegendSwatch, "Expected dashed overlay legend swatch");
  assert.ok(overlayLegendSwatch.className.includes("border-dashed"));
  assert.equal(overlayLegendSwatch.style.borderColor, "rgb(5, 150, 105)");
});

test("AgentComposer respects smart referenceMode labels and hides cleanly when mode is hidden", () => {
  const baseProps = {
    value: "",
    onInputChange: () => {},
    onSubmit: () => {},
    channelReadiness: { ready: true, disabled: false, reason_zh: "" },
    channels: [],
    sessionId: "sess-1",
    permissionView: null,
    permissionStatus: "ready" as const,
    onPermissionSelect: () => {},
    onPermissionSetGlobal: () => {},
    onPullFromManualWorkbench: () => {},
  };

  // Hidden
  const hiddenView = render(
    <I18nProvider>
      <AgentComposer
        {...baseProps}
        manualWorkbenchHandoff={{
          hasResults: true,
          sourceLabel: "Sentinel-1",
          totalCount: 12,
          selectedCount: 0,
          referenceMode: "hidden",
        }}
      />
    </I18nProvider>,
  );
  assert.ok(hiddenView.queryByTestId("btn-pull-workbench-handoff") === null);
  cleanup();

  // New batch
  const newBatchView = render(
    <I18nProvider>
      <AgentComposer
        {...baseProps}
        manualWorkbenchHandoff={{
          hasResults: true,
          sourceLabel: "NISAR RSLC",
          totalCount: 8,
          selectedCount: 0,
          referenceMode: "new_batch",
        }}
      />
    </I18nProvider>,
  );
  const newBatchBtn = newBatchView.getByTestId("btn-pull-workbench-handoff");
  assert.ok((newBatchBtn.textContent ?? "").includes("引用工作台新检索"));
  cleanup();

  // New selection
  const newSelView = render(
    <I18nProvider>
      <AgentComposer
        {...baseProps}
        manualWorkbenchHandoff={{
          hasResults: true,
          sourceLabel: "Sentinel-1",
          totalCount: 12,
          selectedCount: 5,
          referenceMode: "new_selection",
        }}
      />
    </I18nProvider>,
  );
  const newSelBtn = newSelView.getByTestId("btn-pull-workbench-handoff");
  assert.ok((newSelBtn.textContent ?? "").includes("引用工作台已选 5 景"));
});

test("Round 1 P0-2 / P1-3 / P2-1 & Option 1: cross-batch sort never clobbers stored cloudCover, merged 'all' tab never collides with single batch, active 3D/2D footprints keep Asc/Desc semantics while dashed overlay stays below", async () => {
  // P0-2: pre-seed b-s1 with relativeOrbit asc and b-s2 (optical) with cloudCover asc
  setResultBatchSort("b-s1", "relativeOrbit", "asc");
  setResultBatchSort("b-s2", "cloudCover", "asc");
  setResultBatchGroupMode("b-nisar", "track");
  setResultBatchFilterText("b-s1", "asc");

  const s2Scene: SceneRow = {
    scene_id: "s2-cloud-1",
    file_name: "S2A_MSIL2A_20261205T030000_001.SAFE",
    platform: "Sentinel-2A",
    product_type: "L2A",
    acquisition_datetime: "2026-12-05T03:00:00Z",
    has_url: true,
    file_size_remote: 800_000_000,
    native_metadata: { "eo:cloud_cover": 12.5 },
    footprint_bbox: { west: 114.0, south: 30.2, east: 114.6, north: 30.8, crs: "EPSG:4326" },
    footprint_geojson: WUHAN_GEO,
  };
  const batches: AgentSessionBatchEntry[] = [
    {
      batchId: "b-s1",
      resourceId: "science.sentinel-1.standard.v1",
      revision: 1,
      scenes: S1_SCENES,
      rowStates: new Map(),
      totalCount: S1_SCENES.length,
      updatedAtMs: 1,
    },
    {
      batchId: "b-s2",
      resourceId: "science.sentinel-2.l2a.v1",
      revision: 1,
      scenes: [s2Scene],
      rowStates: new Map(),
      totalCount: 1,
      updatedAtMs: 2,
    },
    {
      batchId: "b-nisar",
      resourceId: "science.nisar.l.rslc.provisional.v1",
      revision: 1,
      scenes: NISAR_SCENES,
      rowStates: new Map(),
      totalCount: NISAR_SCENES.length,
      updatedAtMs: 3,
    },
  ];

  function SortIsolationHarness() {
    const [filter, setFilter] = useState<"all" | string>("b-s1");
    const active = batches.find((b) => b.batchId === filter);
    return (
      <I18nProvider>
        <AgentUnifiedResultsDeck
          scenes={active ? active.scenes : batches.flatMap((b) => b.scenes)}
          totalCount={active ? active.totalCount : 5}
          batches={batches}
          activeFilter={filter}
          combinedCount={5}
          onSelectFilter={setFilter}
          defaultBatchId="b-nisar"
          checkedSceneIds={new Set()}
          creatingItemIds={new Set()}
        />
      </I18nProvider>
    );
  }

  const deckView = render(<SortIsolationHarness />);
  // Switch b-s1 (relativeOrbit) -> b-s2 (cloudCover): b-s2 MUST keep cloudCover in store!
  fireEvent.click(deckView.getByTestId("agent-batch-pill-b-s2"));
  assert.equal(peekResultBatchViewState("b-s2")?.sortBy, "cloudCover");
  assert.equal(peekResultBatchViewState("b-s2")?.sortDir, "asc");

  // Switch to merged "all" tab and change grouping to flat: b-nisar MUST keep "track"!
  fireEvent.click(deckView.getByTestId("agent-batch-pill-all"));
  fireEvent.click(deckView.getByTestId("grouping-mode-flat"));
  assert.equal(peekResultBatchViewState("b-nisar")?.groupMode, "track");
  cleanup();

  // Option 1 (3D Globe): active source preserves native Asc/Desc solid colors & legend entries while dashed non-blue/non-orange overlay stays strictly below active footprints
  const fake = createMapLibreRuntime();
  render(
    <I18nProvider>
      <div style={{ width: 900, height: 600 }}>
        <WorkbenchMap
          isVisible={true}
          declutter
          chrome="panel"
          globeMode={true}
          bbox={WUHAN_BBOX}
          aoiBbox={WUHAN_BBOX}
          aoiGeometry={WUHAN_GEO}
          aoiName="武汉市"
          scenes={S1_SCENES}
          globeRuntimeLoader={async () => fake.runtime}
          multiSourceActiveLegend={{
            batchId: "b-s1",
            sourceLabel: "Sentinel-1 SLC",
            color: MULTI_SOURCE_BATCH_COLORS[0],
            sceneCount: S1_SCENES.length,
            visible: true,
          }}
          multiSourceOverlayLayers={[
            {
              batchId: "b-nisar",
              resourceId: "science.nisar.l.rslc.provisional.v1",
              sourceLabel: "NISAR RSLC",
              color: MULTI_SOURCE_BATCH_COLORS[1],
              scenes: NISAR_SCENES,
              visible: true,
            },
          ]}
        />
      </div>
    </I18nProvider>,
  );

  await waitFor(() => {
    const overlayId = `${computeUnifiedBaseLayerId("multisource-overlay:b-nisar")}-line`;
    const activeId = `${computeUnifiedBaseLayerId("workbench:scene-footprints")}-line`;
    assert.ok(fake.layers.has(overlayId));
    const overlayLayer = fake.layers.get(overlayId)!;
    const overlayLc = overlayLayer.paint["line-color"];
    const overlayBaseColor = Array.isArray(overlayLc)
      ? (Array.isArray(overlayLc[overlayLc.length - 1])
          ? overlayLc[overlayLc.length - 1][overlayLc[overlayLc.length - 1].length - 1]
          : overlayLc[overlayLc.length - 1])
      : overlayLc;
    assert.equal(overlayBaseColor, MULTI_SOURCE_BATCH_COLORS[1]);
    assert.deepEqual(overlayLayer.paint["line-dasharray"], [3, 2]);
    const overlayIdx = fake.state.layerOrder.indexOf(overlayId);
    const activeIdx = fake.state.layerOrder.indexOf(activeId);
    if (overlayIdx >= 0 && activeIdx >= 0) {
      assert.ok(
        overlayIdx < activeIdx,
        `Inactive overlay (${overlayIdx}) must render strictly below active footprints (${activeIdx})`,
      );
    }
    const scenesSource = fake.sources.get(computeUnifiedSourceId("workbench:scene-footprints"));
    assert.ok(scenesSource);
    const features = (scenesSource.data as { features: Array<{ properties: { sceneLabel: string; color: string } }> }).features;
    assert.equal(features.find((f) => f.properties.sceneLabel === "s1-t113-f19-a")?.properties.color, MAP_ASC_COLOR);
    assert.equal(features.find((f) => f.properties.sceneLabel === "s1-t40-f10-c")?.properties.color, MAP_DESC_COLOR);
  });

  const legendGrid = document.querySelector('[data-testid="map-dock-legend-grid"]');
  assert.ok(legendGrid);
  const legendText = legendGrid.textContent ?? "";
  assert.ok(legendText.includes("升轨"), "Option 1: active source Ascending legend entry must remain visible");
  assert.ok(legendText.includes("降轨"), "Option 1: active source Descending legend entry must remain visible");
  assert.ok(legendText.includes("Sentinel-1 SLC (3)"));
  assert.ok(legendText.includes("NISAR RSLC (1)"));

  // P2-1: filterText remains intact in SSOT store
  assert.equal(peekResultBatchViewState("b-s1")?.filterText, "asc");
});

test("Round 2 R2-P1-2 & R2-P2-1: controlled AgentUnifiedResultsDeck restores stored sort when sortState={null} on remount, and ManualWorkbench keeps visible overlays when activeMultiSourceBatch is null", async () => {
  // R2-P1-2: seed b-s1 with size ascending sort, render in controlled mode with initial sortState={null}
  setResultBatchSort("b-s1", "size", "asc");
  const controlledUpdates: Array<unknown> = [];
  const view = render(
    <I18nProvider>
      <AgentUnifiedResultsDeck
        scenes={S1_SCENES}
        totalCount={S1_SCENES.length}
        batches={[
          {
            batchId: "b-s1",
            resourceId: "science.sentinel-1.standard.v1",
            revision: 1,
            scenes: S1_SCENES,
            rowStates: new Map(),
            totalCount: S1_SCENES.length,
            updatedAtMs: 1,
          },
        ]}
        activeFilter="b-s1"
        combinedCount={S1_SCENES.length}
        onSelectFilter={() => {}}
        checkedSceneIds={new Set()}
        creatingItemIds={new Set()}
        sortState={null}
        onSortStateChange={(next) => controlledUpdates.push(next)}
      />
    </I18nProvider>,
  );
  // Size ascending: 3.9GB (s1-t40-f10-c) -> 4.1GB (s1-t113-f19-a) -> 4.2GB (s1-t113-f20-b)
  const orderedIds = Array.from(view.container.querySelectorAll("[data-scene-id]")).map((el) =>
    el.getAttribute("data-scene-id"),
  );
  assert.deepEqual(orderedIds, ["s1-t40-f10-c", "s1-t113-f19-a", "s1-t113-f20-b"]);
  assert.equal(controlledUpdates.length, 0);
  cleanup();

  // R2-P2-1: activeMultiSourceBatchId === null & activeResourceId is an unsearched 3rd sensor
  const fake = createMapLibreRuntime();
  render(
    <I18nProvider>
      <div style={{ width: 1400, height: 800 }}>
        <ManualWorkbench
          isVisible={true}
          scientificMode="sar"
          onScientificModeChange={() => {}}
          onResetParams={() => {}}
          availableSources={[
            { resource_id: "science.sentinel-1.standard.v1", display_name: "Sentinel-1" } as any,
            { resource_id: "science.nisar.l.rslc.provisional.v1", display_name: "NISAR L-Band" } as any,
            { resource_id: "science.landsat.c2-l2.v1", display_name: "Landsat C2 L2" } as any,
          ]}
          activeResourceId="science.landsat.c2-l2.v1"
          onSelectSource={() => {}}
          productType=""
          onProductTypeChange={() => {}}
          workingAoi={WUHAN_BBOX}
          workingGeometry={WUHAN_GEO}
          aoiLabel="武汉市"
          onReplaceAoi={async () => {}}
          onImportVectorSuccess={() => {}}
          startDate="2026-12-01"
          endDate="2026-12-13"
          onStartDateChange={() => {}}
          onEndDateChange={() => {}}
          orbitDirection="all"
          onOrbitDirectionChange={() => {}}
          relativeOrbit=""
          onRelativeOrbitChange={() => {}}
          frame=""
          onFrameChange={() => {}}
          searching={false}
          onTriggerSearch={() => {}}
          activeSourceView={null}
          scenes={[]}
          resultTotalCount={0}
          selectedSceneId={null}
          onSelectScene={() => {}}
          checkedSceneIds={new Set()}
          onToggleCheckScene={() => {}}
          onToggleCheckAll={() => {}}
          onRowAction={() => {}}
          onDownloadChecked={() => {}}
          downloadBusy={false}
          creatingItemIds={new Set()}
          batchCreating={false}
          drawMode="none"
          drawActive={false}
          onDrawModeChange={() => {}}
          onDrawActiveChange={() => {}}
          onClearLayers={() => {}}
          onRectDraw={() => {}}
          onPolygonDraw={() => {}}
          onPointDraw={() => {}}
          mapLayerKey="osm"
          onLayerChange={() => {}}
          multiSourceBatches={makeInitialMultiBatches()}
          activeMultiSourceBatchId={null}
          onSelectMultiSourceBatch={() => {}}
          onToggleMultiSourceBatchVisibility={() => {}}
          onRemoveMultiSourceBatch={() => {}}
        />
      </div>
    </I18nProvider>,
  );

  // Both capsules stay visible and rendered with zero active highlight!
  const s1Capsule = document.querySelector('[data-testid="workbench-multi-source-capsule-b-s1"]');
  const nisarCapsule = document.querySelector('[data-testid="workbench-multi-source-capsule-b-nisar"]');
  assert.ok(s1Capsule && s1Capsule.getAttribute("data-active") === "false");
  assert.ok(nisarCapsule && nisarCapsule.getAttribute("data-active") === "false");
  // Legend keeps both visible overlay layers even when activeMultiSourceBatch === null
  await waitFor(() => {
    const legend = document.querySelector('[data-testid="map-dock-legend-grid"]');
    assert.ok(legend);
    const text = legend.textContent ?? "";
    assert.ok(text.includes("Sentinel-1 SLC (3)"), `Expected S1 overlay legend, got: ${text}`);
    assert.ok(text.includes("NISAR RSLC (1)"), `Expected NISAR overlay legend, got: ${text}`);
  });
  void fake;
});

test("Round 2 R2-P1-3: buildDetachedWorkbenchHandoffPatch atomically detaches multiple imported batch IDs", () => {
  const preExisting: AgentSessionBatchEntry = {
    batchId: "agent-own-1",
    resourceId: "science.sentinel-2.l2a.v1",
    revision: 1,
    scenes: [S1_SCENES[0]],
    rowStates: new Map(),
    totalCount: 1,
    updatedAtMs: 1,
  };
  const importedA: AgentSessionBatchEntry = {
    batchId: "imp-s1",
    resourceId: "science.sentinel-1.standard.v1",
    revision: 1,
    scenes: [S1_SCENES[1]],
    rowStates: new Map(),
    totalCount: 1,
    updatedAtMs: 2,
  };
  const importedB: AgentSessionBatchEntry = {
    batchId: "imp-nisar",
    resourceId: "science.nisar.l.rslc.provisional.v1",
    revision: 1,
    scenes: NISAR_SCENES,
    rowStates: new Map(),
    totalCount: 1,
    updatedAtMs: 3,
  };
  const hefeiAoi: Bbox = { west: 116.7, south: 31.1, east: 117.9, north: 32.5, crs: "EPSG:4326" };
  const patch = buildDetachedWorkbenchHandoffPatch(
    {
      sessionId: "sess-1",
      workingAoi: WUHAN_BBOX,
      workingGeometry: null,
      aoiLabel: "武汉市",
      batchId: "imp-nisar",
      resourceId: "science.nisar.l.rslc.provisional.v1",
      scenes: [...preExisting.scenes, ...importedA.scenes, ...importedB.scenes],
      batches: [preExisting, importedA, importedB],
      activeBatchFilter: "imp-nisar",
    },
    ["imp-s1", "imp-nisar"],
    {
      workingAoi: hefeiAoi,
      workingGeometry: null,
      aoiLabel: "合肥市",
      activeBatchFilter: "agent-own-1",
    },
  );
  assert.deepEqual(patch.batches?.map((b) => b.batchId), ["agent-own-1"]);
  assert.equal(patch.batchId, "agent-own-1");
  assert.equal(patch.aoiLabel, "合肥市");
});

test("Codex P1: two capsules sharing the same resourceId (NISAR A & B) prefer exact batchId match and never overwrite A when B reloads or updates", async () => {
  const nisarResourceId = "science.nisar.l.rslc.provisional.v1";
  const s1ResourceId = "science.sentinel-1.standard.v1";
  const nisarSceneA: SceneRow = {
    ...NISAR_SCENES[0],
    scene_id: "NISAR_L1_PR_RSLC_001_BATCH_A",
    file_name: "NISAR_L1_PR_RSLC_001_BATCH_A.h5",
    product_type: "RSLC",
    acquisition_datetime: "2026-12-01T11:00:00Z",
  };
  const nisarSceneB: SceneRow = {
    ...NISAR_SCENES[0],
    scene_id: "NISAR_L2_PR_GSLC_001_BATCH_B",
    file_name: "NISAR_L2_PR_GSLC_001_BATCH_B.h5",
    product_type: "GSLC",
    acquisition_datetime: "2026-12-10T11:00:00Z",
  };

  // 1. Direct helper contract: exact batchId beats earlier same-resourceId capsule
  const twoSameResourceBatches: WorkbenchMultiSourceBatch[] = [
    {
      batchId: "batch-nisar-a",
      resourceId: nisarResourceId,
      sourceLabel: "NISAR RSLC",
      revision: 1,
      scenes: [nisarSceneA],
      totalCount: 1,
      rowStates: new Map(),
      visible: true,
      color: MULTI_SOURCE_BATCH_COLORS[0],
      searchParams: { productType: "RSLC", nisarProductLevel: "RSLC", startDate: "2026-12-01", endDate: "2026-12-01" },
      updatedAtMs: 1,
    },
    {
      batchId: "batch-nisar-b",
      resourceId: nisarResourceId,
      sourceLabel: "NISAR GSLC",
      revision: 1,
      scenes: [nisarSceneB],
      totalCount: 1,
      rowStates: new Map(),
      visible: true,
      color: MULTI_SOURCE_BATCH_COLORS[1],
      searchParams: { productType: "GSLC", nisarProductLevel: "GSLC", startDate: "2026-12-10", endDate: "2026-12-10" },
      updatedAtMs: 2,
    },
  ];
  assert.equal(
    findMatchingMultiSourceBatchIndex(twoSameResourceBatches, "batch-nisar-b", nisarResourceId, null),
    1,
    "exact batchId B must match index 1 instead of earlier same-resource capsule A",
  );
  assert.equal(
    findMatchingMultiSourceBatchIndex(twoSameResourceBatches, "batch-nisar-b", nisarResourceId, "batch-nisar-a"),
    1,
    "exact batchId B must win even when capsule A is active",
  );
  assert.equal(
    findMatchingMultiSourceBatchIndex(twoSameResourceBatches, "batch-nisar-b-v2", nisarResourceId, "batch-nisar-b"),
    1,
    "brand-new batch for active same-resource capsule B must update B instead of A",
  );
  assert.equal(
    findMatchingMultiSourceBatchIndex(twoSameResourceBatches, "batch-nisar-new", nisarResourceId, null),
    0,
    "resourceId fallback applies only when no exact batchId or active same-resource match exists",
  );
  assert.equal(
    findMatchingMultiSourceBatchIndex(twoSameResourceBatches, "batch-s1-new", s1ResourceId, "batch-nisar-b"),
    -1,
    "unmatched batchId and resourceId returns -1 so caller appends a new capsule",
  );

  // 2. End-to-end DesktopWorkbench interaction: sync A & B -> switch away/back via source selector
  //    (applyFirstBatchPage loads B) -> dedicated NISAR search updates B -> A remains intact!
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
  const originalScrollTo = HTMLElement.prototype.scrollTo;
  HTMLElement.prototype.scrollIntoView = () => {};
  HTMLElement.prototype.scrollTo = () => {};
  try {
    const session = {
      session_id: "sess-nisar-dual",
      title: "NISAR 双产品检索",
      created_at: "2026-12-20T05:00:00Z",
      updated_at: "2026-12-20T05:10:00Z",
      run_ids: ["run-1"],
    };
    const events = [
      {
        seq: 1,
        ts: "2026-12-20T05:00:01Z",
        kind: "message",
        payload: { run_id: "run-1", role: "user", text: "检索 NISAR RSLC 和 GSLC", context: null },
      },
      {
        seq: 2,
        ts: "2026-12-20T05:00:10Z",
        kind: "message",
        payload: { run_id: "run-1", role: "assistant", text: "已检索两批 NISAR 数据。", context: null },
      },
    ];
    const agentBridge = {
      channelsGet: async () => [
        {
          id: "main",
          protocol: "chat_completions",
          base_url: "",
          model: "test-model",
          reasoning_mode: "default",
          models: [{ id: "test-model", name: "Test Model", context_window: 128000, input_types: ["text"], reasoning_levels: [] }],
          key_ready: true,
          is_default: true,
        },
      ],
      channelsModels: async () => ["test-model"],
      channelsProbeDraft: async () => ({ result: { ok: true, code: null, status: null, model_count: 1 }, models: ["test-model"] }),
      channelsSave: async () => [],
      channelsTest: async () => ({ ok: true, code: null, status: null, model_count: 1 }),
      channelsTestDraft: async () => ({ ok: true, code: null, status: null, model_count: 1 }),
      channelsSetDefault: async () => [],
      channelsDelete: async () => [],
      sessionsList: async () => [session],
      sessionsCreate: async () => session,
      sessionsDelete: async () => {},
      sessionsRename: async (sid: string, title: string) => ({ ...session, session_id: sid, title }),
      sessionsSetPinned: async () => session,
      sessionsSetArchived: async () => session,
      sessionsMove: async () => session,
      sessionsExport: async () => ({ format: "markdown", content: "", filename: "export.md" }),
      sessionsExportTo: async () => "/tmp/export.md",
      workspacesList: async () => [],
      workspacesCreate: async (name: string) => ({ workspace_id: "ws-1", name, folder: null }),
      workspacesUpdate: async (workspaceId: string) => ({ workspace_id: workspaceId, name: "ws", folder: null }),
      workspacesDelete: async () => {},
      sessionTruncate: async (_sid: string, beforeSeq: number) => ({ session, cursor: Math.max(0, beforeSeq - 1), aoi_restored: false }),
      send: async () => "run-1",
      runCancel: async () => true,
      stopAll: async () => ({ requested_at: "2026-12-20T05:00:00Z", cancelled_runs: [], cancelled_tasks: [], errors: [] }),
      streamPoll: async (_sid: string, cursor: number) => ({ events: events.filter((e) => e.seq > cursor), cursor: events.length }),
      planApprove: async () => {},
      planReject: async () => {},
      runsList: async () => [],
      runsOpen: async () => ({ run_id: "run-1", session_id: session.session_id, status: "completed", started_at: "2026-12-20T05:00:00Z", ended_at: "2026-12-20T05:00:12Z", steps: [] }),
      sessionWork: async () => [],
      permissionModeGet: async () => ({ effective: "auto_approve" }),
      permissionModeSet: async () => ({ effective: "auto_approve" }),
      answerQuestion: async () => ({ ok: true, question_id: "q-1" }),
      skillsList: async () => [],
      pluginsList: async () => [],
      mcpList: async () => [],
    } as unknown as DesktopAgentBridge;

    const nisarSource: SourceDescriptor = {
      resource_id: nisarResourceId,
      group_id: "nisar",
      display_name_zh: "NISAR L 波段 SAR",
      family: "sar",
      search_mode: "sar",
      filter_schema_id: null,
      filter_schema_revision: null,
      result_cap: 250,
      accounts: ["earthdata"],
      network_default: "direct",
      availability: "available",
      availability_reason_zh: null,
    };
    const s1Source: SourceDescriptor = {
      ...nisarSource,
      resource_id: s1ResourceId,
      group_id: "sentinel-1",
      display_name_zh: "Sentinel-1 SAR",
    };

    const base = createWorkbenchTestDesktopShellBridge();
    registerTestDesktopShellBridge({
      ...base,
      agent: agentBridge,
      application: {
        ...base.application,
        getWorkingAoi: async () => ({
          state: "working",
          source_kind: "drawn",
          geometry: WUHAN_GEO,
          bbox: [WUHAN_BBOX.west, WUHAN_BBOX.south, WUHAN_BBOX.east, WUHAN_BBOX.north],
          crs: "EPSG:4326",
          display_name: "武汉市",
        }),
        setWorkingAoi: async (req: any) => ({
          state: "working",
          source_kind: req.source_kind,
          geometry: req.geometry,
          bbox: req.bbox,
          crs: req.crs,
          display_name: req.display_name,
        }),
        openGeodataQuery: async (req: Record<string, unknown>) => {
          if (req.dataset !== "nisar_products") {
            return base.application.openGeodataQuery(req as never);
          }
          return {
            ok: true,
            dataset: "nisar_products",
            count: 1,
            items: [
              {
                id: "NISAR_L2_PR_GSLC_002_BATCH_B_UPDATED",
                title: "NISAR_L2_PR_GSLC_002_BATCH_B_UPDATED",
                datetime: "2026-12-18T11:00:00Z",
                product_level: "GSLC",
                product_type: "GSLC",
                release_tier: "validated",
                short_name: "NISAR_L2_GSLC_V1",
                collection_concept_id: "C3622236985-ASF",
                href: "",
                size_bytes: 12_000_000_000,
                bbox: [WUHAN_BBOX.west, WUHAN_BBOX.south, WUHAN_BBOX.east, WUHAN_BBOX.north],
              },
            ],
          };
        },
        unified: {
          ...base.application.unified,
          listSources: async () => [s1Source, nisarSource],
          sourceViews: async () => [
            {
              resource_id: nisarResourceId,
              batch_id: "batch-nisar-b",
              revision: 1,
              item_count: 1,
              searched_at: "2026-12-20T05:10:00Z",
              pending_request_id: null,
              last_error: null,
            },
          ],
          batchPage: async (requestedBatchId, requestedRevision, page, pageSize) => {
            const row = requestedBatchId === "batch-nisar-a" ? nisarSceneA : nisarSceneB;
            return {
              batch_id: requestedBatchId,
              revision: requestedRevision,
              page,
              page_size: pageSize,
              total_count: 1,
              items: [
                {
                  item_id: row.scene_id,
                  provider_id: "asf",
                  display_name: row.scene_id,
                  acquisition_datetime: row.acquisition_datetime,
                  footprint_geojson: WUHAN_GEO,
                  metadata: {
                    logical_dataset: "sar.nisar.l.rslc.provisional.v1",
                    product_kind: "sar_scene",
                    product_type: row.product_type,
                    platform: "NISAR",
                    beam_mode: "LSAR",
                    polarization: "HH+HV",
                    orbit_direction: "ASCENDING",
                    path: 84,
                    frame: 50,
                    properties: {},
                  },
                  payload: {},
                  asset_access: { expected_size_bytes: 12_000_000_000 },
                  execution_policy: null,
                },
              ],
              rows: [],
            };
          },
          recordSourceViewBatch: async (req: any) => ({
            persisted: true,
            view: {
              resource_id: req.resource_id,
              batch_id: "batch-nisar-b-v2",
              revision: 2,
              item_count: req.candidates.length,
              searched_at: "2026-12-20T06:00:00Z",
              pending_request_id: null,
              last_error: null,
            },
          }),
        },
      },
    });

    await setAgentSessionWorkspaceState(session.session_id, {
      workingAoi: WUHAN_BBOX,
      workingGeometry: WUHAN_GEO,
      aoiLabel: "武汉市",
      resourceId: nisarResourceId,
      batchId: "batch-nisar-b",
      scenes: [nisarSceneA, nisarSceneB],
      batchTotalCount: 2,
      batches: [
        {
          batchId: "batch-nisar-a",
          resourceId: nisarResourceId,
          revision: 1,
          scenes: [nisarSceneA],
          rowStates: new Map(),
          totalCount: 1,
          updatedAtMs: 1,
        },
        {
          batchId: "batch-nisar-b",
          resourceId: nisarResourceId,
          revision: 1,
          scenes: [nisarSceneB],
          rowStates: new Map(),
          totalCount: 1,
          updatedAtMs: 2,
        },
      ],
    });

    window.location.hash = "#/agent";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );

    fireEvent.click(await waitFor(() => view.getByText(/NISAR 双产品检索/)));
    await waitFor(() => {
      const pill = view.queryByTestId("agent-context-batch-pill");
      if (pill) fireEvent.click(pill);
      assert.ok(view.queryByTestId("btn-sync-agent-to-workbench") !== null);
    });
    fireEvent.click(view.getByTestId("btn-sync-agent-to-workbench"));

    // Both NISAR capsules A and B coexist in Map Workbench.
    await waitFor(() => {
      assert.ok(view.queryByTestId("workbench-multi-source-capsule-batch-nisar-a") !== null);
      assert.ok(view.queryByTestId("workbench-multi-source-capsule-batch-nisar-b") !== null);
    });

    // Switch away to Sentinel-1 and back to NISAR via the left-panel source selector:
    // handleSelectSource loads batch-nisar-b via applyFirstBatchPage.
    const sourceSelect = view.getByLabelText("来源") as HTMLSelectElement;
    fireEvent.change(sourceSelect, { target: { value: s1ResourceId } });
    await waitFor(() => assert.equal(sourceSelect.value, s1ResourceId));
    fireEvent.change(sourceSelect, { target: { value: nisarResourceId } });

    await waitFor(() => {
      assert.ok(view.container.querySelector('[data-scene-id="NISAR_L2_PR_GSLC_001_BATCH_B"]') !== null);
      const capA = view.getByTestId("workbench-multi-source-capsule-batch-nisar-a");
      const capB = view.getByTestId("workbench-multi-source-capsule-batch-nisar-b");
      assert.equal(capA.getAttribute("data-active"), "false");
      assert.equal(capB.getAttribute("data-active"), "true");
    });
    assert.equal(
      view.container.querySelectorAll('[data-testid="workbench-multi-source-capsule-batch-nisar-b"]').length,
      1,
      "must never leave duplicate batch-nisar-b capsules",
    );

    // Clicking capsule A proves A's original results were NEVER overwritten by B.
    fireEvent.click(view.getByTestId("btn-select-multi-source-batch-nisar-a"));
    await waitFor(() => {
      assert.ok(view.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_001_BATCH_A"]') !== null);
    });

    // Select capsule B and run a dedicated NISAR search update (persistOrRetireNonBatchSourceView):
    // must update B -> batch-nisar-b-v2 while preserving A intact!
    fireEvent.click(view.getByTestId("btn-select-multi-source-batch-nisar-b"));
    await waitFor(() => {
      assert.ok(view.container.querySelector('[data-scene-id="NISAR_L2_PR_GSLC_001_BATCH_B"]') !== null);
    });
    fireEvent.click(view.getByTestId("btn-start-search"));
    await waitFor(() => {
      assert.ok(view.container.querySelector('[data-scene-id="NISAR_L2_PR_GSLC_002_BATCH_B_UPDATED"]') !== null);
      assert.ok(view.queryByTestId("workbench-multi-source-capsule-batch-nisar-a") !== null);
      assert.ok(view.queryByTestId("workbench-multi-source-capsule-batch-nisar-b-v2") !== null);
    });
    fireEvent.click(view.getByTestId("btn-select-multi-source-batch-nisar-a"));
    await waitFor(() => {
      assert.ok(view.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_001_BATCH_A"]') !== null);
    });
  } finally {
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
    HTMLElement.prototype.scrollTo = originalScrollTo;
  }
});

test("Carbon delta P1-1 / P2-1 / P2-2: Agent default all mode wraps with neutral indicators, optical active source keeps #8b5cf6 solid swatch, and empty visible scenes hides active legend row", async () => {
  const s2Scene: SceneRow = {
    scene_id: "S2A_MSIL2A_20261205T030000_001",
    file_name: "S2A_MSIL2A_20261205T030000_001.SAFE",
    platform: "Sentinel-2A",
    product_type: "L2A",
    acquisition_datetime: "2026-12-05T03:00:00Z",
    has_url: true,
    file_size_remote: 800_000_000,
    native_metadata: { "eo:cloud_cover": 8.2 },
    footprint_bbox: { west: 114.0, south: 30.2, east: 114.6, north: 30.8, crs: "EPSG:4326" },
    footprint_geojson: WUHAN_GEO,
  };
  const agentBatches: AgentSessionBatchEntry[] = [
    {
      batchId: "b-s2",
      resourceId: "science.sentinel-2.l2a.v1",
      revision: 1,
      scenes: [s2Scene],
      rowStates: new Map(),
      totalCount: 1,
      updatedAtMs: 1,
    },
    {
      batchId: "b-nisar",
      resourceId: "science.nisar.l.rslc.provisional.v1",
      revision: 1,
      scenes: NISAR_SCENES,
      rowStates: new Map(),
      totalCount: NISAR_SCENES.length,
      updatedAtMs: 2,
    },
  ];

  // 1. Agent default "all" mode: wraps cleanly (no overflow-x-auto), all pills show active-solid (never overlay-dashed), labels have truncate + title
  const deck = render(
    <I18nProvider>
      <AgentUnifiedResultsDeck
        scenes={[s2Scene, ...NISAR_SCENES]}
        totalCount={2}
        batches={agentBatches}
        activeFilter="all"
        combinedCount={2}
        onSelectFilter={() => {}}
        checkedSceneIds={new Set()}
        creatingItemIds={new Set()}
      />
    </I18nProvider>,
  );
  const bar = deck.getByTestId("agent-multi-batch-bar");
  assert.ok(bar.className.includes("flex-wrap"));
  assert.equal(bar.className.includes("overflow-x-auto"), false);
  assert.equal(deck.getByTestId("agent-batch-dot-b-s2").getAttribute("data-indicator-kind"), "active-solid");
  assert.equal(deck.getByTestId("agent-batch-dot-b-nisar").getAttribute("data-indicator-kind"), "active-solid");
  assert.equal(deck.container.querySelector('[data-indicator-kind="overlay-dashed"]'), null);
  const s2Pill = deck.getByTestId("agent-batch-pill-b-s2");
  assert.ok(Boolean(s2Pill.getAttribute("title")));
  assert.ok(s2Pill.querySelector(".truncate") !== null);
  cleanup();

  // 2. Multi-source optical active source preserves #8b5cf6 solid footprints + solid-line optical legend swatch + split divider
  const fakeOptical = createMapLibreRuntime();
  render(
    <I18nProvider>
      <div style={{ width: 900, height: 600 }}>
        <WorkbenchMap
          isVisible={true}
          declutter
          chrome="panel"
          bbox={WUHAN_BBOX}
          aoiBbox={WUHAN_BBOX}
          aoiGeometry={WUHAN_GEO}
          aoiName="武汉市"
          scenes={[s2Scene]}
          globeRuntimeLoader={async () => fakeOptical.runtime}
          multiSourceActiveLegend={{
            batchId: "b-s2",
            sourceLabel: "Sentinel-2 L2A",
            color: MULTI_SOURCE_BATCH_COLORS[0],
            sceneCount: 1,
            visible: true,
          }}
          multiSourceOverlayLayers={[
            {
              batchId: "b-nisar",
              resourceId: "science.nisar.l.rslc.provisional.v1",
              sourceLabel: "NISAR RSLC",
              color: MULTI_SOURCE_BATCH_COLORS[1],
              scenes: NISAR_SCENES,
              visible: true,
            },
          ]}
        />
      </div>
    </I18nProvider>,
  );

  await waitFor(() => {
    const scenesSource = fakeOptical.sources.get(computeUnifiedSourceId("workbench:scene-footprints"));
    assert.ok(scenesSource);
    const features = (scenesSource.data as { features: Array<{ properties: { sceneLabel: string; color: string } }> }).features;
    assert.equal(features[0]?.properties.color, "#8b5cf6", "Optical active source must keep native #8b5cf6");
    const overlayLayer = fakeOptical.layers.get(`${computeUnifiedBaseLayerId("multisource-overlay:b-nisar")}-line`);
    assert.ok(overlayLayer);
    const overlayLo = overlayLayer.paint["line-opacity"];
    const overlayBaseOp = Array.isArray(overlayLo) ? Number(overlayLo[overlayLo.length - 1]) : Number(overlayLo);
    assert.ok(overlayBaseOp >= 0.85, "Overlay line opacity must stay >= 0.85 for strong contrast");
  });
  const optSwatch = document.querySelector('[data-testid="legend-optical-swatch"]') as HTMLElement | null;
  assert.ok(optSwatch && optSwatch.className.includes("border-solid"));
  assert.equal(optSwatch.style.borderColor, "rgb(139, 92, 246)"); // #8b5cf6
  assert.ok(document.querySelector('[data-testid="map-dock-legend-primary-section"]') !== null);
  assert.ok(document.querySelector('[data-testid="map-dock-legend-multisource-divider"]') !== null);
  assert.ok(document.querySelector('[data-testid="map-dock-legend-multisource-section"]') !== null);
  cleanup();

  // 3. Empty visible scenes (all orbit groups hidden) hides active-source legend row while keeping background dashed overlay
  const fakeEmpty = createMapLibreRuntime();
  render(
    <I18nProvider>
      <div style={{ width: 900, height: 600 }}>
        <WorkbenchMap
          isVisible={true}
          declutter
          chrome="panel"
          bbox={WUHAN_BBOX}
          aoiBbox={WUHAN_BBOX}
          aoiGeometry={WUHAN_GEO}
          aoiName="武汉市"
          scenes={[]}
          globeRuntimeLoader={async () => fakeEmpty.runtime}
          multiSourceActiveLegend={{
            batchId: "b-s1",
            sourceLabel: "Sentinel-1 SLC",
            color: MULTI_SOURCE_BATCH_COLORS[0],
            sceneCount: S1_SCENES.length,
            visible: true,
          }}
          multiSourceOverlayLayers={[
            {
              batchId: "b-nisar",
              resourceId: "science.nisar.l.rslc.provisional.v1",
              sourceLabel: "NISAR RSLC",
              color: MULTI_SOURCE_BATCH_COLORS[1],
              scenes: NISAR_SCENES,
              visible: true,
            },
          ]}
        />
      </div>
    </I18nProvider>,
  );
  await waitFor(() => {
    const legendGrid = document.querySelector('[data-testid="map-dock-legend-grid"]');
    assert.ok(legendGrid);
    const text = legendGrid.textContent ?? "";
    assert.equal(text.includes("Sentinel-1 SLC"), false, "Active source legend must be hidden when mapVisibleScenes is empty");
    assert.equal(document.querySelector('[data-testid="legend-ms-active-swatch"]'), null);
    assert.ok(text.includes("NISAR RSLC (1)"), "Visible background overlay legend must remain visible");
  });
});

test("P1-11: ManualWorkbench preserves per-orbit Eye/Solo map filters across multi-source capsule switches", () => {
  function OrbitEyeHarness() {
    const [batches] = useState(makeInitialMultiBatches);
    const [activeId, setActiveId] = useState<string | null>("b-s1");
    const active = batches.find((b) => b.batchId === activeId) ?? batches[0];
    return (
      <I18nProvider>
        <div style={{ width: 1400, height: 800 }}>
          <ManualWorkbench
            isVisible={true}
            scientificMode="sar"
            onScientificModeChange={() => {}}
            onResetParams={() => {}}
            availableSources={[
              { resource_id: "science.sentinel-1.standard.v1", display_name: "Sentinel-1" } as any,
              { resource_id: "science.nisar.l.rslc.provisional.v1", display_name: "NISAR L-Band" } as any,
            ]}
            activeResourceId={active.resourceId}
            onSelectSource={() => {}}
            productType={active.searchParams.productType ?? "SLC"}
            onProductTypeChange={() => {}}
            workingAoi={WUHAN_BBOX}
            workingGeometry={WUHAN_GEO}
            aoiLabel="武汉市"
            onReplaceAoi={async () => {}}
            onImportVectorSuccess={() => {}}
            startDate="2026-12-01"
            endDate="2026-12-13"
            onStartDateChange={() => {}}
            onEndDateChange={() => {}}
            orbitDirection="all"
            onOrbitDirectionChange={() => {}}
            relativeOrbit=""
            onRelativeOrbitChange={() => {}}
            frame=""
            onFrameChange={() => {}}
            searching={false}
            onTriggerSearch={() => {}}
            activeSourceView={{
              resource_id: active.resourceId,
              batch_id: active.batchId,
              revision: active.revision,
              item_count: active.totalCount,
              searched_at: "2026-12-13T10:00:00Z",
              pending_request_id: null,
              last_error: null,
            }}
            scenes={active.scenes}
            resultTotalCount={active.totalCount}
            selectedSceneId={null}
            onSelectScene={() => {}}
            checkedSceneIds={new Set()}
            onToggleCheckScene={() => {}}
            onToggleCheckAll={() => {}}
            onRowAction={() => {}}
            onDownloadChecked={() => {}}
            downloadBusy={false}
            creatingItemIds={new Set()}
            batchCreating={false}
            drawMode="none"
            drawActive={false}
            onDrawModeChange={() => {}}
            onDrawActiveChange={() => {}}
            onClearLayers={() => {}}
            onRectDraw={() => {}}
            onPolygonDraw={() => {}}
            onPointDraw={() => {}}
            mapLayerKey="osm"
            onLayerChange={() => {}}
            multiSourceBatches={batches}
            activeMultiSourceBatchId={activeId}
            onSelectMultiSourceBatch={(id) => setActiveId(id)}
            onToggleMultiSourceBatchVisibility={() => {}}
            onRemoveMultiSourceBatch={() => {}}
          />
        </div>
      </I18nProvider>
    );
  }

  const view = render(<OrbitEyeHarness />);
  const s1TrackKey = trackKey(S1_SCENES[0])!;

  // Switch Sentinel-1 to "同轨" and hide Track 113 on the map via Eye toggle
  fireEvent.click(view.getByTestId("grouping-mode-track"));
  fireEvent.click(view.getByTestId(`group-map-eye-${s1TrackKey}`));
  assert.equal(
    view.getByTestId(`sar-stack-group-${s1TrackKey}`).getAttribute("data-map-hidden"),
    "true",
  );
  assert.deepEqual(
    peekResultBatchViewState(workbenchBatchViewKey("b-s1"))?.hiddenGroupKeys,
    [s1TrackKey],
  );

  // Switch to NISAR capsule (different resourceId & flat mode) and back to Sentinel-1
  fireEvent.click(view.getByTestId("btn-select-multi-source-b-nisar"));
  fireEvent.click(view.getByTestId("btn-select-multi-source-b-s1"));

  // Per-orbit Eye map filter MUST remain persisted on Sentinel-1
  assert.equal(
    view.getByTestId(`sar-stack-group-${s1TrackKey}`).getAttribute("data-map-hidden"),
    "true",
  );
  assert.ok(view.queryByTestId("map-hidden-groups-banner") !== null);
  assert.deepEqual(
    peekResultBatchViewState(workbenchBatchViewKey("b-s1"))?.hiddenGroupKeys,
    [s1TrackKey],
  );
});

test("P1-11: DesktopWorkbench cold Agent session restore re-hydrates checkedSceneIds and session deletion never wipes Map Workbench state", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
  const originalScrollTo = HTMLElement.prototype.scrollTo;
  HTMLElement.prototype.scrollIntoView = () => {};
  HTMLElement.prototype.scrollTo = () => {};

  try {
    const s1ResourceId = "science.sentinel-1.standard.v1";
    const session = {
      session_id: "sess-cold-restore",
      title: "冷恢复勾选测试",
      created_at: "2026-12-20T05:00:00Z",
      updated_at: "2026-12-20T05:10:00Z",
      run_ids: ["run-1"],
    };
    const events = [
      {
        seq: 1,
        ts: "2026-12-20T05:00:01Z",
        kind: "message",
        payload: { run_id: "run-1", role: "user", text: "检索 Sentinel-1 影像", context: null },
      },
      {
        seq: 2,
        ts: "2026-12-20T05:00:10Z",
        kind: "message",
        payload: { run_id: "run-1", role: "assistant", text: "已找到 3 景 Sentinel-1 影像。", context: null },
      },
    ];
    const agentBridge = {
      channelsGet: async () => [
        {
          id: "main",
          protocol: "chat_completions",
          base_url: "",
          model: "test-model",
          reasoning_mode: "default",
          models: [{ id: "test-model", name: "Test Model", context_window: 128000, input_types: ["text"], reasoning_levels: [] }],
          key_ready: true,
          is_default: true,
        },
      ],
      channelsModels: async () => ["test-model"],
      channelsProbeDraft: async () => ({ result: { ok: true, code: null, status: null, model_count: 1 }, models: ["test-model"] }),
      channelsSave: async () => [],
      channelsTest: async () => ({ ok: true, code: null, status: null, model_count: 1 }),
      channelsTestDraft: async () => ({ ok: true, code: null, status: null, model_count: 1 }),
      channelsSetDefault: async () => [],
      channelsDelete: async () => [],
      sessionsList: async () => [session],
      sessionsCreate: async () => session,
      sessionsDelete: async () => {},
      sessionsRename: async (sid: string, title: string) => ({ ...session, session_id: sid, title }),
      sessionsSetPinned: async () => session,
      sessionsSetArchived: async () => session,
      sessionsMove: async () => session,
      sessionsExport: async () => ({ format: "markdown", content: "", filename: "export.md" }),
      sessionsExportTo: async () => "/tmp/export.md",
      workspacesList: async () => [],
      workspacesCreate: async (name: string) => ({ workspace_id: "ws-1", name, folder: null }),
      workspacesUpdate: async (workspaceId: string) => ({ workspace_id: workspaceId, name: "ws", folder: null }),
      workspacesDelete: async () => {},
      sessionTruncate: async (_sid: string, beforeSeq: number) => ({ session, cursor: Math.max(0, beforeSeq - 1), aoi_restored: false }),
      send: async () => "run-1",
      runCancel: async () => true,
      stopAll: async () => ({ requested_at: "2026-12-20T05:00:00Z", cancelled_runs: [], cancelled_tasks: [], errors: [] }),
      streamPoll: async (_sid: string, cursor: number) => ({ events: events.filter((e) => e.seq > cursor), cursor: events.length }),
      planApprove: async () => {},
      planReject: async () => {},
      runsList: async () => [],
      runsOpen: async () => ({ run_id: "run-1", session_id: session.session_id, status: "completed", started_at: "2026-12-20T05:00:00Z", ended_at: "2026-12-20T05:00:12Z", steps: [] }),
      sessionWork: async () => [],
      permissionModeGet: async () => ({ effective: "auto_approve" }),
      permissionModeSet: async () => ({ effective: "auto_approve" }),
      answerQuestion: async () => ({ ok: true, question_id: "q-1" }),
      skillsList: async () => [],
      pluginsList: async () => [],
      mcpList: async () => [],
    } as unknown as DesktopAgentBridge;

    const s1Source: SourceDescriptor = {
      resource_id: s1ResourceId,
      group_id: "sentinel-1",
      display_name_zh: "Sentinel-1 SAR",
      family: "sar",
      search_mode: "sar",
      filter_schema_id: null,
      filter_schema_revision: null,
      result_cap: 250,
      accounts: ["earthdata"],
      network_default: "direct",
      availability: "available",
      availability_reason_zh: null,
    };

    const base = createWorkbenchTestDesktopShellBridge();
    registerTestDesktopShellBridge({
      ...base,
      agent: agentBridge,
      application: {
        ...base.application,
        getWorkingAoi: async () => ({
          state: "working",
          source_kind: "drawn",
          geometry: WUHAN_GEO,
          bbox: [WUHAN_BBOX.west, WUHAN_BBOX.south, WUHAN_BBOX.east, WUHAN_BBOX.north],
          crs: "EPSG:4326",
          display_name: "武汉市",
        }),
        unified: {
          ...base.application.unified,
          listSources: async () => [s1Source],
          sourceViews: async () => [],
          batchPage: async (requestedBatchId, requestedRevision, page, pageSize) => ({
            batch_id: requestedBatchId,
            revision: requestedRevision,
            page,
            page_size: pageSize,
            total_count: S1_SCENES.length,
            items: S1_SCENES.map((row) => ({
              item_id: row.scene_id,
              provider_id: "asf",
              display_name: row.scene_id,
              acquisition_datetime: row.acquisition_datetime,
              footprint_geojson: WUHAN_GEO,
              metadata: {
                logical_dataset: s1ResourceId,
                product_kind: "sar_scene",
                product_type: row.product_type,
                platform: row.platform,
                beam_mode: row.beam_mode,
                polarization: row.polarization,
                orbit_direction: row.orbit_direction,
                path: row.path,
                frame: row.frame,
                properties: {},
              },
              payload: {},
              asset_access: { expected_size_bytes: row.file_size_remote },
              execution_policy: null,
            })),
            rows: [],
          }),
        },
      },
    });

    // Seed persisted Agent session workspace with batchId + EMPTY scenes (cold state
    // requiring async hydrateAgentSessionBatch to load scenes from batchPage!)
    await setAgentSessionWorkspaceState(session.session_id, {
      workingAoi: WUHAN_BBOX,
      workingGeometry: WUHAN_GEO,
      aoiLabel: "武汉市",
      resourceId: s1ResourceId,
      batchId: "batch-cold-1",
      scenes: [],
      batchTotalCount: S1_SCENES.length,
      batches: [],
    });

    // Pre-seed namespaced Agent checked scene & Map Workbench view state sharing raw batchId
    setResultBatchCheckedIds(agentBatchViewKey(session.session_id, "batch-cold-1"), ["s1-t113-f19-a"]);
    setResultBatchGroupMode(agentMergedBatchViewKey(session.session_id), "track");
    setResultBatchGroupMode(workbenchBatchViewKey("batch-cold-1"), "track");
    setResultBatchCheckedIds(workbenchBatchViewKey("batch-cold-1"), ["s1-t40-f10-c"]);

    window.location.hash = "#/agent";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );

    fireEvent.click(await waitFor(() => view.getByText(/冷恢复勾选测试/)));
    await waitFor(() => {
      const checkedPill = view.queryByTestId("agent-context-checked-pill");
      assert.ok(
        checkedPill !== null && (checkedPill.textContent ?? "").includes("1"),
        `Cold Agent session restore must restore checkedSceneIds after hydrateAgentSessionBatch, got: ${checkedPill?.textContent}`,
      );
    });

    // Map Workbench namespaced view state remains completely isolated from Agent
    assert.deepEqual(
      peekResultBatchViewState(workbenchBatchViewKey("batch-cold-1"))?.checkedSceneIds,
      ["s1-t40-f10-c"],
    );
  } finally {
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
    HTMLElement.prototype.scrollTo = originalScrollTo;
  }
});
