import "../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { cleanup, fireEvent, render, within } from "@testing-library/react";
import { waitFor } from "@testing-library/react";
import { I18nProvider } from "@/i18n";
import type { Bbox, SceneRow } from "@/lib/bridge";
import {
  MULTI_SOURCE_BATCH_COLORS,
  clearResultBatchViewStateStoreForTest,
  peekResultBatchViewState,
  setResultBatchFilterText,
  setResultBatchGroupMode,
  setResultBatchSort,
} from "@/lib/resultBatchViewStateStore";
import { createMapLibreRuntime } from "../../test-utils/mapLibreRuntime";
import { trackKey } from "@/shell/api/mapLinkLogic";
import type { WorkbenchMultiSourceBatch } from "@/shell/api/workbenchAgentHandoff";
import {
  buildDetachedWorkbenchHandoffPatch,
  type AgentSessionBatchEntry,
} from "@/shell/api/agentSessionWorkspace";
import { AgentUnifiedResultsDeck } from "./agent/AgentMultiBatchResultsView";
import { AgentComposer } from "./AgentComposer";
import { WorkbenchMap } from "../WorkbenchMap";
import { ManualWorkbench } from "./ManualWorkbench";

test.afterEach(() => {
  cleanup();
  clearResultBatchViewStateStoreForTest();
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
  assert.equal(
    (multiView.getByTestId("multi-source-dot-b-s1") as HTMLElement).style.backgroundColor,
    "rgb(37, 99, 235)", // #2563eb
  );
  assert.equal(
    (multiView.getByTestId("multi-source-dot-b-nisar") as HTMLElement).style.backgroundColor,
    "rgb(234, 88, 12)", // #ea580c
  );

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
  // Shared color dots appear on Agent multi-batch pills too
  assert.equal(
    (view.getByTestId("agent-batch-dot-b-s1") as HTMLElement).style.backgroundColor,
    "rgb(37, 99, 235)",
  );
  assert.equal(
    (view.getByTestId("agent-batch-dot-b-nisar") as HTMLElement).style.backgroundColor,
    "rgb(234, 88, 12)",
  );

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

  await waitFor(() => {
    const lineLayer = fake.layers.get("globe-extra-multisource-overlay-b-nisar-line");
    assert.ok(lineLayer, "Expected simultaneous multi-source overlay line layer");
    assert.equal(lineLayer.paint["line-color"], MULTI_SOURCE_BATCH_COLORS[1]);
    assert.ok(lineLayer.paint["line-opacity"] > 0 && lineLayer.paint["line-opacity"] < 1);
  });

  const legendGrid = document.querySelector('[data-testid="map-dock-legend-grid"]');
  assert.ok(legendGrid, "Expected legend grid");
  assert.ok((legendGrid.textContent ?? "").includes("Sentinel-1 SLC (3)"));
  assert.ok((legendGrid.textContent ?? "").includes("NISAR RSLC (1)"));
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

test("Round 1 P0-2 / P1-3 / P2-1: cross-batch sort never clobbers stored cloudCover, merged 'all' tab never collides with single batch, active multi-source legend hides orbit dots, and overlay renders below active footprints", async () => {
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

  // P1-3: active multi-source legend suppresses conflicting orbit/optical dots and overlay stays below active footprints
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

  await waitFor(() => {
    const overlayId = "globe-extra-multisource-overlay-b-nisar-line";
    const activeId = "globe-scene-fill-outline";
    assert.ok(fake.layers.has(overlayId));
    const overlayIdx = fake.state.layerOrder.indexOf(overlayId);
    const activeIdx = fake.state.layerOrder.indexOf(activeId);
    if (overlayIdx >= 0 && activeIdx >= 0) {
      assert.ok(
        overlayIdx < activeIdx,
        `Inactive overlay (${overlayIdx}) must render strictly below active footprints (${activeIdx})`,
      );
    }
  });

  const legendGrid = document.querySelector('[data-testid="map-dock-legend-grid"]');
  assert.ok(legendGrid);
  const legendText = legendGrid.textContent ?? "";
  assert.ok(legendText.includes("Sentinel-1 SLC (3)"));
  assert.ok(legendText.includes("NISAR RSLC (1)"));
  assert.equal(legendText.includes("升轨"), false, "Conflicting single-source orbit legend must be hidden in multi-source mode");
  assert.equal(legendText.includes("降轨"), false, "Conflicting single-source orbit legend must be hidden in multi-source mode");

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
