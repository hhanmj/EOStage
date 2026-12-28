import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
Object.assign(window, {
  requestAnimationFrame: (callback: FrameRequestCallback) => window.setTimeout(() => callback(Date.now()), 0),
  cancelAnimationFrame: (handle: number) => window.clearTimeout(handle),
});
import React, { useState } from "react";
import { act, waitFor, within } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { ManualWorkbench, type ManualWorkbenchProps } from "./ManualWorkbench";
import { I18nProvider, useI18n } from "../../i18n";
import { MANUAL_COLUMNS_STORAGE_KEY } from "./manualColumnState";
import type { Bbox } from "../../lib/bridge";

const geometry = {
  type: "Polygon",
  coordinates: [[[110, 30], [111, 30], [111, 31], [110, 31], [110, 30]]],
};
const bbox: Bbox = { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" };
const sampleScene: ManualWorkbenchProps["scenes"][number] = {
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
  has_url: true,
};

function Harness({ width = 1440, ...overrides }: Partial<ManualWorkbenchProps> & { width?: number }) {
  const widthRef = React.useRef(width);
  widthRef.current = width;
  const setContainerNode = React.useCallback((node: HTMLDivElement | null) => {
    if (node) Object.defineProperty(node, "clientWidth", { configurable: true, value: widthRef.current });
  }, []);
  const [aoi, setAoi] = useState({ geometry, bbox, label: "武汉市 · 湖北省" });
  const [orbitDirection, setOrbitDirection] = useState("ascending");
  const [selectedSceneId, setSelectedSceneId] = useState<string | null>(null);
  const props: ManualWorkbenchProps = {
    scientificMode: "sar",
    onScientificModeChange: () => {},
    onResetParams: () => {},
    availableSources: [{ resource_id: "science.sentinel-1.standard.v1", display_name_zh: "Sentinel-1", family: "sar" } as ManualWorkbenchProps["availableSources"][number]],
    activeResourceId: "science.sentinel-1.standard.v1",
    onSelectSource: () => {},
    productType: "",
    onProductTypeChange: () => {},
    workingAoi: aoi.bbox,
    workingGeometry: aoi.geometry,
    aoiLabel: aoi.label,
    onReplaceAoi: async (nextGeometry, label, tuple) => {
      setAoi(tuple ? {
        geometry: nextGeometry!,
        bbox: { west: tuple[0], south: tuple[1], east: tuple[2], north: tuple[3], crs: "EPSG:4326" },
        label,
      } : { geometry: null!, bbox: null!, label });
    },
    onImportVectorSuccess: () => {},
    startDate: null,
    endDate: null,
    onStartDateChange: () => {},
    onEndDateChange: () => {},
    orbitDirection,
    onOrbitDirectionChange: setOrbitDirection,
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
      request_id: "request-test",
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
      has_url: true,
    }],
    resultTotalCount: 128,
    selectedSceneId,
    onSelectScene: setSelectedSceneId,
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
    ...overrides,
  };
  return (
    <div style={{ width }}>
      <ManualWorkbench
        {...props}
        layoutWidth={width}
        onContainerRef={setContainerNode}
        mapFootprintControls={
          overrides.mapFootprintControls ??
          ((selectScene) => (
            <>
              <button type="button" aria-label="地图覆盖框 scene-current" onClick={() => selectScene("scene-current")} />
              <button type="button" aria-label="地图覆盖框 scene-other-page" onClick={() => selectScene("scene-other-page")} />
            </>
          ))
        }
      />
    </div>
  );
}

test.beforeEach(() => {
  window.localStorage.clear();
});
test.afterEach(() => cleanup());

test("manual columns collapse to 0px with topbar toggle icons (zero mid-waist ears) and map remains open", async () => {
  const view = render(<Harness />);
  assert.equal(view.getByRole("region", { name: "检索" }).className.includes("w-0"), false);
  fireEvent.click(view.getByRole("button", { name: "收起检索" }));
  assert.equal(view.queryByRole("region", { name: "检索（已收起）" }), null);
  const expandSearchBtn = view.getByTestId("workbench-toggle-left-panel-btn");
  assert.equal(expandSearchBtn.getAttribute("aria-expanded"), "false");

  fireEvent.click(view.getByRole("button", { name: "收起结果" }));
  assert.equal(view.queryByRole("region", { name: "结果（已收起）" }), null);
  const expandResultsBtn = view.getByTestId("workbench-toggle-right-panel-btn");
  assert.equal(expandResultsBtn.getAttribute("aria-expanded"), "false");

  assert.ok(view.getByRole("region", { name: "地图" }));

  fireEvent.click(expandSearchBtn);
  assert.ok(view.getByRole("region", { name: "检索" }));
  assert.equal(expandSearchBtn.getAttribute("aria-expanded"), "true");

  fireEvent.click(expandResultsBtn);
  assert.ok(view.getByRole("region", { name: "结果" }));
  assert.equal(expandResultsBtn.getAttribute("aria-expanded"), "true");
});
test("splitters support keyboard resize, persisted widths, and double-click reset", async () => {
  const view = render(<Harness />);
  const splitter = view.getByRole("separator", { name: "调整检索与地图宽度" });
  assert.equal(splitter.getAttribute("aria-valuenow"), "320");
  fireEvent.keyDown(splitter, { key: "ArrowRight" });
  assert.equal(splitter.getAttribute("aria-valuenow"), "336");
  assert.ok(window.localStorage.getItem(MANUAL_COLUMNS_STORAGE_KEY)?.includes('"search":336'));
  fireEvent.doubleClick(splitter);
  assert.equal(splitter.getAttribute("aria-valuenow"), "320");

  const resultSplitter = view.getByRole("separator", { name: "调整地图与结果宽度" });
  fireEvent.keyDown(resultSplitter, { key: "ArrowRight" });
  assert.equal(resultSplitter.getAttribute("aria-valuenow"), "424");
  fireEvent.doubleClick(resultSplitter);
  assert.equal(resultSplitter.getAttribute("aria-valuenow"), "440");
});

test("same-frame header stays compact at the default results width and row sizes match the checked total", () => {
  const scenes = [1, 2].map((index) => ({
    scene_id: `s1-group-${index}`,
    file_name: `S1A_GROUP_${index}.SAFE`,
    platform: "Sentinel-1A",
    dataset: "science.sentinel-1.standard.v1",
    provider: "ASF",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: `2024-04-0${index + 7}T10:01:32Z`,
    absolute_orbit: null,
    relative_orbit: 40,
    path: 40,
    frame: 102,
    orbit_direction: "ascending",
    file_size_remote: index * 1024 ** 3,
    has_url: true,
  })) as ManualWorkbenchProps["scenes"];
  const view = render(<Harness scenes={scenes} resultTotalCount={2} checkedSceneIds={new Set(scenes.map((scene) => scene.scene_id))} />);
  fireEvent.click(view.getByTestId("grouping-mode-frame"));
  const group = view.container.querySelector('[data-testid^="sar-stack-group-"]') as HTMLElement;
  assert.ok(group);
  assert.ok(group.textContent?.includes("ASC · P40 · F102"));
  assert.ok(group.textContent?.includes("2 景"));
  assert.ok(view.getByText("1.0 GB"));
  assert.ok(view.getByText("2.0 GB"));
  assert.ok(view.getByText("已勾选 2（3.0 GB）"));
});

test("changing draft filters marks conditionsChanged in both SAR and non-SAR modes without redundant currentConditions bar", () => {
  const sarView = render(<Harness />);
  assert.equal(sarView.queryByLabelText("本次条件"), null);
  assert.equal(sarView.queryByText("条件已更改"), null);
  const orbitGroup = sarView.container.querySelector('[data-condition-group="orbit"]') as HTMLElement;
  assert.ok(orbitGroup);
  fireEvent.click(within(orbitGroup).getByRole("button", { name: "降轨" }));
  assert.ok(sarView.getByText("条件已更改"));
  sarView.unmount();

  const opticalView = render(
    <Harness
      scientificMode="optical"
      activeResourceId="science.sentinel-2.l2a.v1"
      frozenSearchRequest={{
        resource_id: "science.sentinel-2.l2a.v1",
        aoi: geometry,
        aoi_name: "武汉市 · 湖北省",
        time_range: { start: "2025-01-01", end: "2025-02-01" },
        filters: {},
        request_id: "req-optical-1",
      }}
    />,
  );
  assert.ok(opticalView.getByText("条件已更改"));
  opticalView.unmount();
});

test("narrow windows retain the map dialog and Escape dismissal", () => {
  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 920 });
  try {
    const view = render(<Harness width={920} />);
    const mapButton = view.getByRole("button", { name: "地图", exact: true });
    fireEvent.click(mapButton);
    assert.ok(view.getByRole("dialog", { name: "地图" }));
    fireEvent.keyDown(window, { key: "Escape" });
    assert.equal(view.queryByRole("dialog", { name: "地图" }), null);
  } finally {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: originalWidth });
  }
});

test("map footprint selection stays within the current result page", async () => {
  const view = render(<Harness />);
  const footprint = view.getByRole("button", { name: "地图覆盖框 scene-current" });
  const row = view.container.querySelector('[data-scene-id="scene-current"]') as HTMLElement & { scrollIntoView: () => void };
  let scrollCount = 0;
  row.scrollIntoView = () => { scrollCount += 1; };
  fireEvent.click(footprint);
  assert.equal(row.className.includes("bg-sp-selected"), true);
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 60)); });
  assert.equal(scrollCount, 1);
  fireEvent.click(view.getByRole("button", { name: "地图覆盖框 scene-other-page" }));
  assert.equal(view.container.querySelector('[data-scene-id="scene-other-page"]'), null);
  assert.equal(row.className.includes("bg-sp-selected"), true);
});

test("ALOS-2 beam mode WBS restricts polarization to HH and condition tags reflect beam mode and look direction", async () => {
  function Alos2Harness() {
    const [beamModes, setBeamModes] = useState<string[]>(["WBD"]);
    const [lookDirection, setLookDirection] = useState<string | null>("RIGHT");
    const [polarizations, setPolarizations] = useState<string[]>(["HH+HV"]);
    return (
      <ManualWorkbench
        scientificMode="sar"
        onScientificModeChange={() => {}}
        onResetParams={() => {}}
        availableSources={[
          {
            resource_id: "science.alos-2.palsar-2.scansar-l1.1.v1",
            display_name_zh: "ALOS-2 ScanSAR",
            family: "sar",
          } as ManualWorkbenchProps["availableSources"][number],
        ]}
        activeResourceId="science.alos-2.palsar-2.scansar-l1.1.v1"
        onSelectSource={() => {}}
        productType=""
        onProductTypeChange={() => {}}
        polarizations={polarizations}
        onPolarizationsChange={setPolarizations}
        beamModes={beamModes}
        onBeamModesChange={setBeamModes}
        lookDirection={lookDirection}
        onLookDirectionChange={setLookDirection}
        workingAoi={bbox}
        workingGeometry={geometry}
        aoiLabel="武汉市 · 湖北省"
        onReplaceAoi={async () => {}}
        onImportVectorSuccess={() => {}}
        startDate={null}
        endDate={null}
        onStartDateChange={() => {}}
        onEndDateChange={() => {}}
        orbitDirection="all"
        onOrbitDirectionChange={() => {}}
        relativeOrbit={null}
        onRelativeOrbitChange={() => {}}
        path={null}
        onPathChange={() => {}}
        frame={null}
        onFrameChange={() => {}}
        searching={false}
        onTriggerSearch={() => {}}
        frozenSearchRequest={{
          resource_id: "science.alos-2.palsar-2.scansar-l1.1.v1",
          aoi: geometry,
          aoi_name: "武汉市 · 湖北省",
          time_range: null,
          filters: {
            beam_mode: "WBD",
            look_direction: "RIGHT",
            polarizations: ["HH", "HV"],
          },
          request_id: "req-alos2",
        }}
        scenes={[]}
        resultTotalCount={0}
        selectedSceneId={null}
        onSelectScene={() => {}}
        checkedSceneIds={new Set()}
        onToggleCheckScene={() => {}}
        onToggleCheckAll={() => {}}
        onDownloadChecked={() => {}}
        downloadBusy={false}
        drawMode="rect"
        drawActive={false}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        mapLayerKey="arcgisSatellite"
        onLayerChange={() => {}}
      />
    );
  }

  const view = render(<Alos2Harness />);
  assert.equal(view.queryByLabelText("本次条件"), null);

  fireEvent.click(view.getByRole("button", { name: "WBS", exact: true }));
  assert.ok(view.getByText("WBS 单极化仅支持 HH"));
  assert.ok(view.getByText("条件已更改"));
});

test("manual column state survives remount and invalid persisted state fails open", async () => {
  const first = render(<Harness />);
  fireEvent.click(first.getByRole("button", { name: "收起检索" }));
  assert.ok(window.localStorage.getItem(MANUAL_COLUMNS_STORAGE_KEY)?.includes('"search":true'));
  first.unmount();
  const second = render(<Harness />);
  assert.equal(second.getByTestId("workbench-toggle-left-panel-btn").getAttribute("aria-expanded"), "false");
  second.unmount();
  window.localStorage.setItem(MANUAL_COLUMNS_STORAGE_KEY, JSON.stringify({ collapsed: { search: true, map: true, results: true } }));
  const third = render(<Harness />);
  assert.ok(third.getByRole("region", { name: "检索" }));
  assert.ok(third.getByRole("region", { name: "地图" }));
  assert.ok(third.getByRole("region", { name: "结果" }));
});

test("B5/B6/B8: basemap loading pill sits above bottom-left coordinates and source switch clears old preview while keeping AOI and zoom steady", async () => {
  const chengduGeometry = {
    type: "Polygon",
    coordinates: [[[104.04, 30.58], [104.12, 30.58], [104.12, 30.66], [104.04, 30.66], [104.04, 30.58]]],
  };
  const chengduBbox: Bbox = { west: 104.04, south: 30.58, east: 104.12, north: 30.66, crs: "EPSG:4326" };
  const wideSceneFootprint = {
    type: "Polygon",
    coordinates: [[[103.5, 30.0], [105.5, 30.0], [105.5, 31.8], [103.5, 31.8], [103.5, 30.0]]],
  };

  function SourceSwitchHarness() {
    const [resourceId, setResourceId] = useState("science.gee.catalog.v1");
    const [currentAoi, setCurrentAoi] = useState({
      geometry: chengduGeometry,
      bbox: chengduBbox,
      label: "成都市锦江区 · 60.5 km²",
    });
    const isGee = resourceId === "science.gee.catalog.v1";
    return (
      <div style={{ width: 1440, height: 800 }}>
        <button
          type="button"
          onClick={() => setResourceId("insar.comet-licsar.v1")}
        >
          切换到 COMET-LiCSAR
        </button>
        <button
          type="button"
          onClick={() =>
            setCurrentAoi({
              geometry,
              bbox,
              label: "武汉市 · 湖北省",
            })
          }
        >
          切换新 AOI
        </button>
        <ManualWorkbench
          scientificMode="sar"
          onScientificModeChange={() => {}}
          onResetParams={() => {}}
          availableSources={[
            { resource_id: "science.gee.catalog.v1", display_name_zh: "GEE", family: "optical" } as ManualWorkbenchProps["availableSources"][number],
            { resource_id: "insar.comet-licsar.v1", display_name_zh: "COMET-LiCSAR", family: "sar" } as ManualWorkbenchProps["availableSources"][number],
          ]}
          activeResourceId={resourceId}
          onSelectSource={setResourceId}
          productType=""
          onProductTypeChange={() => {}}
          workingAoi={currentAoi.bbox}
          workingGeometry={currentAoi.geometry}
          aoiLabel={currentAoi.label}
          onReplaceAoi={async () => {}}
          onImportVectorSuccess={() => {}}
          startDate={null}
          endDate={null}
          onStartDateChange={() => {}}
          onEndDateChange={() => {}}
          orbitDirection="all"
          onOrbitDirectionChange={() => {}}
          relativeOrbit={null}
          onRelativeOrbitChange={() => {}}
          frame={null}
          onFrameChange={() => {}}
          searching={false}
          onTriggerSearch={() => {}}
          scenes={
            isGee
              ? [
                  {
                    scene_id: "S2C_T48RVU",
                    file_name: "S2C_MSIL2A_20261106_T48RVU",
                    platform: "Sentinel-2C",
                    product_type: "L2A",
                    beam_mode: "",
                    polarization: "",
                    acquisition_datetime: "2026-11-06T03:39:31Z",
                    absolute_orbit: null,
                    relative_orbit: 61,
                    path: 61,
                    frame: null,
                    orbit_direction: "descending",
                    has_url: true,
                    footprint_bbox: { west: 103.5, south: 30.0, east: 105.5, north: 31.8 },
                    footprint_geojson: wideSceneFootprint,
                  },
                ]
              : []
          }
          resultTotalCount={isGee ? 1 : 0}
          selectedSceneId={isGee ? "S2C_T48RVU" : null}
          onSelectScene={() => {}}
          checkedSceneIds={new Set()}
          onToggleCheckScene={() => {}}
          onToggleCheckAll={() => {}}
          onDownloadChecked={() => {}}
          downloadBusy={false}
          geodataRasterOverlay={
            isGee
              ? {
                  id: "S2C_T48RVU",
                  label: "S2C_MSIL2A_20261106_T48RVU",
                  previewDataUrl: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQYV2P4z8BQDwAEgAF/pooBPQAAAABJRU5ErkJggg==",
                  bbox: { west: 104.2, south: 30.1, east: 105.3, north: 31.0 },
                }
              : null
          }
          taskOutcomeNotice={isGee ? { tone: "neutral", text: "GEE：共检索匹配 20 项" } : null}
          drawMode="rect"
          drawActive={false}
          onDrawModeChange={() => {}}
          onDrawActiveChange={() => {}}
          onClearLayers={() => {}}
          onRectDraw={() => {}}
          onPolygonDraw={() => {}}
          onPointDraw={() => {}}
          mapLayerKey="arcgisSatellite"
          onLayerChange={() => {}}
          layoutWidth={1440}
        />
      </div>
    );
  }

  const view = render(<SourceSwitchHarness />);
  const statusPill = view.container.querySelector('[role="status"][data-map-status]') as HTMLElement | null;
  assert.ok(statusPill, "basemap loading status pill renders initially");
  const bottomLeftDock = view.getByTestId("map-bottom-left-dock");
  assert.equal(bottomLeftDock.contains(statusPill), true, "basemap status joins the bottom-left stack");
  assert.equal(bottomLeftDock.className.includes("bottom-11"), true, "basemap stack sits above bottom-left coordinates");
  assert.equal(bottomLeftDock.className.includes("flex-col-reverse"), true);
  assert.equal(bottomLeftDock.className.includes("top-3"), false, "basemap status pill never blocks the top-left toolbar");

  assert.ok(view.getByTestId("btn-toggle-geodata-raster-overlay"));
  assert.ok(view.getByText("GEE：共检索匹配 20 项"));
  assert.ok(view.container.querySelector('[data-aoi-present="true"]'), "bound AOI polygon renders on map");

  const coordBefore = view.getByTestId("map-coordinate-overlay").textContent;
  assert.match(coordBefore ?? "", /104\.0800,\s*30\.6200/);

  fireEvent.click(view.getByRole("button", { name: "切换到 COMET-LiCSAR" }));

  assert.equal(view.queryByTestId("btn-toggle-geodata-raster-overlay"), null, "previous source raster preview cleared");
  assert.equal(view.queryByText("GEE：共检索匹配 20 项"), null, "previous source notice cleared");
  assert.ok(view.container.querySelector('[data-aoi-present="true"]'), "bound AOI polygon remains rendered after source switch");

  const coordAfter = view.getByTestId("map-coordinate-overlay").textContent;
  assert.equal(coordAfter, coordBefore, "map center and zoom stay locked across source switch");

  fireEvent.click(view.getByRole("button", { name: "切换新 AOI" }));
  await waitFor(() => {
    assert.match(view.getByTestId("map-coordinate-overlay").textContent ?? "", /110\.5000,\s*30\.50\d\d/);
  });
});

test("P1-3: hideMultiProviderSelector prevents duplicate provider selector and NISAR subset CTA uses neutral studio tokens", () => {
  const baseProps: ManualWorkbenchProps = {
    scientificMode: "sar",
    onScientificModeChange: () => {},
    onResetParams: () => {},
    availableSources: [
      { resource_id: "science.sentinel-2.l2a.v1", display_name_zh: "Sentinel-2 L2A", family: "optical" } as ManualWorkbenchProps["availableSources"][number],
      { resource_id: "science.nisar.l.rslc.provisional.v1", display_name_zh: "NISAR L-band RSLC", family: "sar" } as ManualWorkbenchProps["availableSources"][number],
    ],
    activeResourceId: "science.sentinel-2.l2a.v1",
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
    orbitDirection: "all",
    onOrbitDirectionChange: () => {},
    relativeOrbit: null,
    onRelativeOrbitChange: () => {},
    frame: null,
    onFrameChange: () => {},
    searching: false,
    onTriggerSearch: () => {},
    scenes: [],
    resultTotalCount: 0,
    selectedSceneId: null,
    onSelectScene: () => {},
    checkedSceneIds: new Set(),
    onToggleCheckScene: () => {},
    onToggleCheckAll: () => {},
    onDownloadChecked: () => {},
    downloadBusy: false,
    onOpenNisarSubsetWorkspace: () => {},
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
    layoutWidth: 1440,
  };

  const standaloneView = render(<ManualWorkbench {...baseProps} />);
  assert.ok(standaloneView.queryByTestId("multi-provider-selector"), "standalone ManualWorkbench renders multi-provider-selector");
  assert.equal(
    standaloneView.getByTestId("provider-option-cdse").className.includes("border-sp-accent"),
    false,
    "active provider option uses neutral studio border",
  );
  standaloneView.unmount();

  const hostedView = render(<ManualWorkbench {...baseProps} hideMultiProviderSelector />);
  assert.equal(hostedView.queryByTestId("multi-provider-selector"), null, "hosted ManualWorkbench suppresses duplicate inline selector");
  hostedView.unmount();

  const emptyNisarView = render(
    <ManualWorkbench
      {...baseProps}
      scenes={[]}
      activeResourceId="science.nisar.l.rslc.provisional.v1"
    />,
  );
  assert.equal(emptyNisarView.queryByTestId("btn-nisar-subset-download"), null, "0-scene state hides batch toolbar");
  emptyNisarView.unmount();

  const nisarView = render(
    <ManualWorkbench
      {...baseProps}
      scenes={[sampleScene]}
      resultTotalCount={1}
      activeResourceId="science.nisar.l.rslc.provisional.v1"
    />,
  );
  const subsetBtn = nisarView.getByTestId("btn-nisar-subset-download");
  assert.equal(subsetBtn.className.includes("border-sp-accent"), false);
  assert.equal(subsetBtn.innerHTML.includes("text-sp-accent"), false);
  assert.equal(nisarView.getByTestId("conditions-header-category-badge").textContent, "SAR");
  nisarView.unmount();

  const emptyOpticalView = render(
    <ManualWorkbench
      {...baseProps}
      scenes={[]}
      activeResourceId="science.sentinel-2.l2a.v1"
      scientificMode="optical"
      canBatchOpticalAoiClip
      onOpenBatchOpticalAoiClip={() => {}}
    />,
  );
  assert.equal(emptyOpticalView.queryByTestId("btn-optical-aoi-clip-batch"), null, "0-scene state hides optical batch clip toolbar");
  emptyOpticalView.unmount();

  const opticalView = render(
    <ManualWorkbench
      {...baseProps}
      scenes={[sampleScene]}
      resultTotalCount={1}
      activeResourceId="science.sentinel-2.l2a.v1"
      scientificMode="optical"
      canBatchOpticalAoiClip
      onOpenBatchOpticalAoiClip={() => {}}
    />,
  );
  assert.equal(opticalView.getByTestId("conditions-header-category-badge").textContent, "光学");
  assert.ok(opticalView.getByTestId("btn-optical-aoi-clip-batch"));
  opticalView.unmount();

  const geeView = render(
    <ManualWorkbench
      {...baseProps}
      activeResourceId="science.gee.catalog.v1"
    />,
  );
  assert.equal(geeView.getByTestId("conditions-header-category-badge").textContent, "GEE");
  geeView.unmount();

  const demView = render(
    <ManualWorkbench
      {...baseProps}
      scientificMode="dem"
      activeResourceId="dem.cop30.v1"
    />,
  );
  assert.equal(demView.getByTestId("conditions-header-category-badge").textContent, "DEM");
  demView.unmount();
});

test("B8 polish: source switch from catalog modal swallows rejected async onSelectSource without unhandledRejection", async () => {
  const unhandled: unknown[] = [];
  const onUnhandled = (reason: unknown) => {
    unhandled.push(reason);
  };
  process.on("unhandledRejection", onUnhandled);
  try {
    let selectedId: string | null = null;
    const view = render(
      <ManualWorkbench
        scientificMode="sar"
        onScientificModeChange={() => {}}
        onResetParams={() => {}}
        availableSources={[
          { resource_id: "science.sentinel-1.standard.v1", display_name_zh: "Sentinel-1", family: "sar" } as ManualWorkbenchProps["availableSources"][number],
          { resource_id: "science.sentinel-2.l2a.v1", display_name_zh: "Sentinel-2 Level-2A", family: "optical" } as ManualWorkbenchProps["availableSources"][number],
        ]}
        activeResourceId="science.sentinel-1.standard.v1"
        onSelectSource={((id: string) => {
          selectedId = id;
          return Promise.reject(new Error("simulated bridge rejection"));
        }) as unknown as (id: string) => void}
        productType="SLC"
        onProductTypeChange={() => {}}
        workingAoi={bbox}
        workingGeometry={geometry}
        aoiLabel="四川省"
        onReplaceAoi={async () => {}}
        onImportVectorSuccess={() => {}}
        startDate={null}
        endDate={null}
        onStartDateChange={() => {}}
        onEndDateChange={() => {}}
        orbitDirection="all"
        onOrbitDirectionChange={() => {}}
        relativeOrbit={null}
        onRelativeOrbitChange={() => {}}
        frame={null}
        onFrameChange={() => {}}
        searching={false}
        onTriggerSearch={() => {}}
        scenes={[]}
        resultTotalCount={0}
        selectedSceneId={null}
        onSelectScene={() => {}}
        checkedSceneIds={new Set()}
        onToggleCheckScene={() => {}}
        onToggleCheckAll={() => {}}
        onDownloadChecked={() => {}}
        downloadBusy={false}
        drawMode="rect"
        drawActive={false}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        mapLayerKey="arcgisSatellite"
        onLayerChange={() => {}}
        layoutWidth={1440}
      />,
    );

    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    const useBtn = await waitFor(() => view.getByRole("button", { name: "使用此数据源" }));
    fireEvent.click(useBtn);
    await new Promise((resolve) => setTimeout(resolve, 30));
    assert.ok(selectedId, "catalog modal invoked onSelectSource");
    assert.equal(unhandled.length, 0, "no unhandled promise rejection escaped");
    view.unmount();
  } finally {
    process.off("unhandledRejection", onUnhandled);
  }
});

test("R2: map remains mounted on narrow viewports down to 920px, expand handle has z-[1001], and re-search expands results", async () => {
  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1024 });
  try {
    const view = render(<Harness width={1024} />);
    // 1. Map remains mounted when viewport is 1024px (< 1280px)
    const mapSection = view.container.querySelector('section[data-column="map"]');
    assert.ok(mapSection, "map column must remain mounted across viewport < 1280px to prevent white screen");

    // 2. Collapse results and verify zero mid-waist white ears + topbar toggle button works
    fireEvent.click(view.getByRole("button", { name: "收起结果" }));
    assert.equal(view.queryByTestId("expand-results-column-btn"), null, "mid-waist right ear must be removed");
    assert.equal(view.queryByTestId("expand-search-column-btn"), null, "mid-waist left ear must be removed");
    const toggleRightBtn = view.getByTestId("workbench-toggle-right-panel-btn");
    assert.equal(toggleRightBtn.getAttribute("aria-expanded"), "false");
    assert.equal(toggleRightBtn.getAttribute("aria-pressed"), "false");

    // 2b. Click topbar right panel toggle to re-expand results column, then collapse again
    fireEvent.click(toggleRightBtn);
    assert.ok(view.getByRole("region", { name: "结果" }), "clicking topbar toggle must re-expand results column");
    assert.equal(toggleRightBtn.getAttribute("aria-expanded"), "true");
    fireEvent.click(view.getByRole("button", { name: "收起结果" }));
    assert.equal(toggleRightBtn.getAttribute("aria-expanded"), "false");

    // 3. Trigger search while results is collapsed -> auto expands results
    const triggerSearchBtn = view.getByTestId("btn-start-search");
    fireEvent.click(triggerSearchBtn);
    await new Promise((r) => setTimeout(r, 20));
    assert.ok(view.getByRole("region", { name: "结果" }), "re-search must auto-expand results column");
  } finally {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: originalWidth });
  }
});

test("Item 14 & ARIA/NISAR polish: sumbar stats nowrap, notice break-words, results scrollTop resets on batch switch, non-RSLC disables subset button", () => {
  const sampleScene = {
    product_key: "aria-scene-1",
    product_id: "aria-scene-1",
    provider: "ASF",
    dataset: "science.aria.s1-gunw.v1",
    file_name: "S1-GUNW-A-R-040-tops-20250101.nc",
    scene_id: "aria-scene-1",
    platform: "Sentinel-1",
    product_type: "GUNW",
    beam_mode: "IW",
    polarization: "VV",
    acquisition_datetime: "2025-01-01T10:00:00Z",
    absolute_orbit: null,
    relative_orbit: 40,
    path: 40,
    frame: null,
    orbit_direction: "ASCENDING",
    has_url: true,
    download_url: "https://example.com/gunw.nc",
    footprint_bbox: { west: -118.4, south: 33.9, east: -118.1, north: 34.1 },
    footprint_geojson: null,
    assets: [],
  };

  const view = render(
    <Harness
      activeResourceId="science.nisar.l.rslc.provisional.v1"
      scenes={[sampleScene as any]}
      resultTotalCount={1}
      checkedSceneIds={new Set(["aria-scene-1"])}
      selectedSceneId="aria-scene-1"
      onOpenNisarSubsetWorkspace={() => {}}
      nisarSubsetDisabledReason="AOI 在线子集裁剪当前仅支持 NISAR L-Band RSLC"
      taskOutcomeNotice={{ tone: "neutral", text: "Copernicus DEM GLO-30 检索完成" }}
    />
  );

  const sceneCountEl = view.getByText("1 / 1 景");
  const checkedCountEl = view.getByText(/已勾选 1/);
  const noticeSpan = view.getByText("Copernicus DEM GLO-30 检索完成");
  assert.ok(sceneCountEl.className.includes("whitespace-nowrap"));
  assert.ok(checkedCountEl.className.includes("whitespace-nowrap"));
  assert.ok(noticeSpan.className.includes("break-words"));
  assert.equal(noticeSpan.className.includes("break-all"), false);

  const subsetBtn = view.getByTestId("btn-nisar-subset-download") as HTMLButtonElement;
  assert.equal(subsetBtn.disabled, true);

  const scrollBox = view.getByTestId("results-scroll-container");
  scrollBox.scrollTop = 120;
  view.rerender(
    <Harness
      activeResourceId="science.aria.s1-gunw.v1"
      scenes={[{ ...sampleScene, scene_id: "aria-scene-2", product_key: "aria-scene-2" } as any]}
      resultTotalCount={1}
      checkedSceneIds={new Set()}
      selectedSceneId="aria-scene-2"
    />
  );
  assert.equal(view.getByTestId("results-scroll-container").scrollTop, 0, "new batch must reset results scrollTop to 0 so Row 1 is never clipped");
  view.unmount();
});

test("GEE scientific mode hides stale NISAR subset and SAR stack grouping controls in results header", () => {
  const view = render(
    <Harness
      scientificMode="gee"
      activeResourceId="science.nisar.l.rslc.provisional.v1"
      scenes={[]}
      resultTotalCount={0}
      checkedSceneIds={new Set()}
      selectedSceneId={null}
      onOpenNisarSubsetWorkspace={() => {}}
    />
  );
  assert.equal(view.queryByTestId("btn-nisar-subset-download"), null);
  assert.equal(view.queryByTestId("result-grouping-dock"), null);
  view.unmount();
});

test("Issue #40: narrow viewport (788px container / 920x620 window) auto-collapses search without polluting localStorage and wraps sumbar/sorthead", async () => {
  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 920 });
  try {
    const view = render(<Harness width={788} />);
    await waitFor(() => {
      assert.equal(view.getByTestId("manual-workbench").getAttribute("data-search-collapsed"), "true");
      assert.equal(view.getByTestId("manual-workbench").getAttribute("data-results-collapsed"), "false");
    });
    assert.ok(view.getByRole("region", { name: "地图" }));
    assert.ok(view.getByRole("region", { name: "结果" }));
    assert.equal(window.localStorage.getItem(MANUAL_COLUMNS_STORAGE_KEY), null, "narrow auto-collapse must not pollute localStorage");

    // Expanding search in narrow mode mutually excludes results
    assert.equal(view.queryByTestId("expand-search-column-btn"), null, "mid-waist left ear must not exist");
    fireEvent.click(view.getByTestId("workbench-toggle-left-panel-btn"));
    await waitFor(() => {
      assert.equal(view.getByTestId("manual-workbench").getAttribute("data-search-collapsed"), "false");
      assert.equal(view.getByTestId("manual-workbench").getAttribute("data-results-collapsed"), "true");
    });
    assert.equal(window.localStorage.getItem(MANUAL_COLUMNS_STORAGE_KEY), null, "narrow expand mutual exclusion must not pollute localStorage");

    // Triggering search in narrow mode expands results and collapses search
    fireEvent.click(view.getByTestId("btn-start-search"));
    await waitFor(() => {
      assert.equal(view.getByTestId("manual-workbench").getAttribute("data-search-collapsed"), "true");
      assert.equal(view.getByTestId("manual-workbench").getAttribute("data-results-collapsed"), "false");
    });

    // Widening back >= 960px restores 3-column layout
    view.rerender(<Harness width={1280} />);
    await waitFor(() => {
      assert.equal(view.getByTestId("manual-workbench").getAttribute("data-search-collapsed"), "false");
      assert.equal(view.getByTestId("manual-workbench").getAttribute("data-results-collapsed"), "false");
    });

    // Verify sumbar & sorthead wrap rather than clip
    const addQueueBtn = view.getByRole("button", { name: /加入下载队列/ });
    const sumbar = addQueueBtn.closest("div.flex-wrap");
    assert.ok(sumbar, "sumbar must allow wrapping on narrow width");
    view.unmount();
  } finally {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: originalWidth });
  }
});

test("Issue #42: DEM planning mode empty state shows DEM planning copy instead of image search copy", () => {
  const view = render(
    <Harness
      scientificMode="dem"
      activeResourceId="elevation.copernicus.glo30.v1"
      availableSources={[
        {
          resource_id: "elevation.copernicus.glo30.v1",
          display_name_zh: "Copernicus DEM GLO-30",
          family: "dem",
        } as ManualWorkbenchProps["availableSources"][number],
      ]}
      frozenSearchRequest={null}
      scenes={[]}
      resultTotalCount={0}
      workingAoi={null}
      workingGeometry={null}
      aoiLabel=""
    />
  );
  assert.ok(view.getByText("尚未开始 DEM 规划"));
  assert.ok(view.queryByText("尚未开始影像检索") === null);

  view.rerender(
    <Harness
      scientificMode="dem"
      activeResourceId="elevation.copernicus.glo30.v1"
      availableSources={[
        {
          resource_id: "elevation.copernicus.glo30.v1",
          display_name_zh: "Copernicus DEM GLO-30",
          family: "dem",
        } as ManualWorkbenchProps["availableSources"][number],
      ]}
      frozenSearchRequest={null}
      scenes={[]}
      resultTotalCount={0}
    />
  );
  assert.ok(view.getByText(/确认左侧 DEM 数据源与高程基准设置后/));
  assert.ok(view.queryByTestId("result-grouping-dock") === null);
  const resultsPane = view.container.querySelector('[data-column="results"]') as HTMLElement;
  assert.ok(within(resultsPane).getByRole("button", { name: "规划 DEM" }));
  const demPreviewBtn = view.getByTestId("dem-preview-plan-btn");
  assert.ok(demPreviewBtn.className.includes("whitespace-nowrap"));
  assert.ok(demPreviewBtn.className.includes("shrink-0"));
  assert.ok(demPreviewBtn.className.includes("min-h-6"));
  assert.equal(/(?:^|\s)h-6(?:\s|$)/.test(demPreviewBtn.className), false);
  view.unmount();
});

test("GEE scientific mode never renders Sentinel-1 POEORB companion badges or ascending orbit labels on GEE rows", () => {
  const geeRows = [
    {
      scene_id: "gee-composite::COPERNICUS/S2_SR_HARMONIZED",
      product_key: "gee-composite::COPERNICUS/S2_SR_HARMONIZED",
      product_id: "gee-composite::COPERNICUS/S2_SR_HARMONIZED",
      provider: "Google Earth Engine",
      dataset: "science.gee.catalog.v1",
      file_name: "哨兵2号 (Sentinel-2) 10米多光谱地表反射率 L2A · AOI 云端合成 (78 景)",
      platform: "COPERNICUS/S2_SR_HARMONIZED",
      product_type: "GEE 合成 (10m)",
      beam_mode: "CLOUD",
      polarization: "有效 78/282 景",
      acquisition_datetime: "2026-11-24",
      absolute_orbit: null,
      relative_orbit: null,
      path: null,
      frame: null,
      orbit_direction: "",
      has_url: true,
    },
    {
      scene_id: "gee-scene::COPERNICUS/S2_SR_HARMONIZED/20261121T025021_T50SMA",
      product_key: "gee-scene::COPERNICUS/S2_SR_HARMONIZED/20261121T025021_T50SMA",
      product_id: "gee-scene::COPERNICUS/S2_SR_HARMONIZED/20261121T025021_T50SMA",
      provider: "Google Earth Engine",
      dataset: "science.gee.catalog.v1",
      file_name: "COPERNICUS/S2_SR_HARMONIZED/20261121T025021_T50SMA",
      platform: "COPERNICUS/S2_SR_HARMONIZED",
      product_type: "GEE 单景 (10m)",
      beam_mode: "IMAGE",
      polarization: "云量 0.0%",
      acquisition_datetime: "2026-11-21T02:59:15Z",
      absolute_orbit: null,
      relative_orbit: null,
      path: null,
      frame: null,
      orbit_direction: "",
      has_url: true,
    },
  ];
  const view = render(
    <Harness
      scientificMode="gee"
      activeResourceId="science.sentinel-1.standard.v1"
      scenes={geeRows as any}
      resultTotalCount={2}
      checkedSceneIds={new Set()}
      selectedSceneId={null}
    />
  );
  assert.equal(view.queryByTestId("row-companion-badge"), null);
  assert.equal(view.queryByText(/POEORB/), null);
  assert.equal(view.queryByText(/升轨/), null);
  view.unmount();
});

test("stale restored search batch (>24h) shows refresh banner and disables refresh without AOI", () => {
  let refreshCalls = 0;
  const staleIso = new Date(Date.now() - 3 * 24 * 60 * 60 * 1000).toISOString();
  const staleView = {
    resource_id: "isro.nrsc.bhoonidhi.nisar.s.ssar.rslc.v1",
    batch_id: "batch-stale-1",
    searched_at: staleIso,
    item_count: 1,
  } as ManualWorkbenchProps["activeSourceView"];

  const view = render(
    <Harness
      activeSourceView={staleView}
      onRefreshSearch={() => {
        refreshCalls += 1;
      }}
    />,
  );
  const banner = view.getByTestId("stale-batch-banner");
  assert.ok(banner.textContent?.includes("3 天前"));
  const refreshBtn = view.getByTestId("stale-batch-refresh-btn") as HTMLButtonElement;
  assert.equal(refreshBtn.disabled, false);
  fireEvent.click(refreshBtn);
  assert.equal(refreshCalls, 1);

  // Disabled when workingAoi is null
  view.rerender(
    <Harness
      activeSourceView={staleView}
      workingAoi={null}
      onRefreshSearch={() => {
        refreshCalls += 1;
      }}
    />,
  );
  assert.equal((view.getByTestId("stale-batch-refresh-btn") as HTMLButtonElement).disabled, true);

  // Hidden when batch is fresh (<24h)
  const freshView = {
    ...staleView,
    searched_at: new Date(Date.now() - 2 * 60 * 60 * 1000).toISOString(),
  } as ManualWorkbenchProps["activeSourceView"];
  view.rerender(<Harness activeSourceView={freshView} />);
  assert.ok(view.queryByTestId("stale-batch-banner") === null);
  view.unmount();
});

test("adaptive results toolbar hides Path/Frame/Same-Frame on KeyHole & supports Digital/Film quick filter", () => {
  const view = render(
    <Harness
      scientificMode="optical"
      activeResourceId="science.usgs.declass.v1"
      availableSources={[
        {
          resource_id: "science.usgs.declass.v1",
          display_name_zh: "USGS 解密历史卫星档案",
          family: "optical",
        } as ManualWorkbenchProps["availableSources"][number],
      ]}
      frozenSearchRequest={null}
      scenes={[
        {
          scene_id: "DZB_FREE_1",
          file_name: "DZB1211-500060L003001",
          platform: "USGS Declass-2",
          product_type: "Digitized Film",
          beam_mode: "",
          polarization: "",
          acquisition_datetime: "1975-12-21T00:00:00Z",
          absolute_orbit: null,
          relative_orbit: null,
          path: null,
          frame: null,
          orbit_direction: "",
          file_size_remote: 1024 * 1024 * 80,
          has_url: true,
          native_metadata: { downloadable: true },
        },
        {
          scene_id: "DS_PAID_1",
          file_name: "DS1102-1042DF012",
          platform: "CORONA KH-4A",
          product_type: "Film Archive",
          beam_mode: "",
          polarization: "",
          acquisition_datetime: "1967-11-18T00:00:00Z",
          absolute_orbit: null,
          relative_orbit: null,
          path: null,
          frame: null,
          orbit_direction: "",
          file_size_remote: null,
          has_url: false,
          native_metadata: { downloadable: false },
        },
      ]}
      resultTotalCount={2}
    />
  );

  assert.ok(view.queryByTestId("result-grouping-dock") === null, "KeyHole must hide grouping dock");
  assert.ok(view.queryByRole("button", { name: "Path" }) === null, "KeyHole must hide Path");
  assert.ok(view.queryByRole("button", { name: "Frame" }) === null, "KeyHole must hide Frame");
  assert.ok(view.queryByRole("button", { name: "云量" }) === null, "KeyHole without cloud must hide 云量");
  assert.ok(view.getByRole("button", { name: "日期升序" }));
  assert.ok(view.getByRole("button", { name: "大小" }));
  const initialRowIds = Array.from(view.container.querySelectorAll("[data-scene-id]")).map((el) =>
    el.getAttribute("data-scene-id")
  );
  assert.deepEqual(initialRowIds, ["DS_PAID_1", "DZB_FREE_1"], "KeyHole defaults to chronological ascending order");

  const quickBar = view.getByTestId("result-quick-filter-bar");
  const freePill = within(quickBar).getByTestId("result-quick-filter-declass:free");
  const paidPill = within(quickBar).getByTestId("result-quick-filter-declass:paid");
  assert.ok(freePill);
  assert.ok(paidPill);

  fireEvent.click(freePill);
  assert.ok(view.container.querySelector('[data-scene-id="DZB_FREE_1"]') !== null);
  assert.ok(view.container.querySelector('[data-scene-id="DS_PAID_1"]') === null);

  fireEvent.click(within(quickBar).getByTestId("result-quick-filter-all"));
  assert.ok(view.container.querySelector('[data-scene-id="DS_PAID_1"]') !== null);
  view.unmount();
});

test("adaptive results toolbar exposes magnitude sort & M>=5.0 filter for USGS Earthquake", () => {
  const view = render(
    <Harness
      scientificMode="sar"
      activeResourceId="event.usgs.earthquake.v1"
      availableSources={[
        {
          resource_id: "event.usgs.earthquake.v1",
          display_name_zh: "USGS 地震目录",
          family: "sar",
        } as ManualWorkbenchProps["availableSources"][number],
      ]}
      frozenSearchRequest={null}
      scenes={[
        {
          scene_id: "USGS_eq_small_M4.4",
          file_name: "USGS_eq_small_M4.4",
          platform: "USGS Earthquake",
          product_type: "M4.4 · Hefei",
          beam_mode: "",
          polarization: "",
          acquisition_datetime: "2024-03-01T00:00:00Z",
          absolute_orbit: null,
          relative_orbit: null,
          path: null,
          frame: null,
          orbit_direction: "",
          has_url: true,
          native_metadata: { magnitude: 4.4 },
        },
        {
          scene_id: "USGS_eq_large_M5.8",
          file_name: "USGS_eq_large_M5.8",
          platform: "USGS Earthquake",
          product_type: "M5.8 · Anhui",
          beam_mode: "",
          polarization: "",
          acquisition_datetime: "2024-02-01T00:00:00Z",
          absolute_orbit: null,
          relative_orbit: null,
          path: null,
          frame: null,
          orbit_direction: "",
          has_url: true,
          native_metadata: { magnitude: 5.8 },
        },
      ]}
      resultTotalCount={2}
    />
  );

  assert.ok(view.queryByTestId("result-grouping-dock") === null, "Earthquake must hide grouping dock");
  assert.ok(view.queryByRole("button", { name: "Path" }) === null, "Earthquake must hide Path");
  assert.ok(view.queryByRole("button", { name: "Frame" }) === null, "Earthquake must hide Frame");
  assert.ok(view.queryByRole("button", { name: "大小" }) === null, "Unsized earthquake rows hide 大小");

  const magBtn = view.getByRole("button", { name: "震级" });
  fireEvent.click(magBtn);
  const rowsAfterMagSort = Array.from(view.container.querySelectorAll("[data-scene-id]")).map((el) =>
    el.getAttribute("data-scene-id")
  );
  assert.deepEqual(rowsAfterMagSort, ["USGS_eq_large_M5.8", "USGS_eq_small_M4.4"]);

  const mag5Pill = view.getByTestId("result-quick-filter-mag:gte5");
  fireEvent.click(mag5Pill);
  assert.ok(view.container.querySelector('[data-scene-id="USGS_eq_large_M5.8"]') !== null);
  assert.ok(view.container.querySelector('[data-scene-id="USGS_eq_small_M4.4"]') === null);
  view.unmount();
});

test("adaptive results toolbar keeps Same-Frame, Path/Frame and Ascending/Descending filter for Sentinel-1 SAR", () => {
  const view = render(
    <Harness
      scientificMode="sar"
      activeResourceId="science.sentinel-1.standard.v1"
      scenes={[
        {
          scene_id: "s1-asc",
          file_name: "S1A_ASC.SAFE",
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
          file_size_remote: 1024,
          has_url: true,
        },
        {
          scene_id: "s1-desc",
          file_name: "S1A_DESC.SAFE",
          platform: "Sentinel-1A",
          product_type: "SLC",
          beam_mode: "IW",
          polarization: "VV+VH",
          acquisition_datetime: "2024-04-12T22:01:32Z",
          absolute_orbit: null,
          relative_orbit: 142,
          path: 142,
          frame: 120,
          orbit_direction: "descending",
          file_size_remote: 2048,
          has_url: true,
        },
      ]}
      resultTotalCount={2}
    />
  );

  assert.ok(view.getByTestId("result-grouping-dock"));
  assert.ok(view.getByRole("button", { name: "Path" }));
  assert.ok(view.getByRole("button", { name: "Frame" }));
  const ascPill = view.getByTestId("result-quick-filter-orbit:asc");
  const descPill = view.getByTestId("result-quick-filter-orbit:desc");
  assert.ok(ascPill);
  assert.ok(descPill);

  fireEvent.click(descPill);
  assert.ok(view.container.querySelector('[data-scene-id="s1-desc"]') !== null);
  assert.ok(view.container.querySelector('[data-scene-id="s1-asc"]') === null);
  view.unmount();
});

test("quick filter scopes header checkAll, hides select-all-matching, clamps page 2+, syncs timeline, and resets on source switch", () => {
  const sarScenes: ManualWorkbenchProps["scenes"] = Array.from({ length: 260 }, (_, idx) => ({
    scene_id: `s1-${String(idx).padStart(3, "0")}`,
    file_name: `S1A_${idx}.SAFE`,
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: new Date(Date.UTC(2024, 0, 1) + idx * 3600_000).toISOString(),
    absolute_orbit: null,
    relative_orbit: idx + 1,
    path: idx + 1,
    frame: 450,
    orbit_direction: idx < 5 ? "descending" : "ascending",
    file_size_remote: 1024 + idx,
    has_url: true,
  }));

  function StatefulSelectionHarness() {
    const [resourceId, setResourceId] = useState("science.sentinel-1.standard.v1");
    const [scenes, setScenes] = useState<ManualWorkbenchProps["scenes"]>(sarScenes);
    const [checkedIds, setCheckedIds] = useState<Set<string>>(new Set());
    const [allMatchingSelected, setAllMatchingSelected] = useState(false);
    const [loadMoreCalls, setLoadMoreCalls] = useState(0);

    const togglePageIds = (ids: string[]) => {
      setCheckedIds((prev) => {
        const next = new Set(prev);
        const allChecked = ids.length > 0 && ids.every((id) => next.has(id));
        for (const id of ids) {
          if (allChecked) next.delete(id);
          else next.add(id);
        }
        return next;
      });
    };

    const toggleAll = () => {
      setCheckedIds((prev) => {
        const allIds = scenes.map((s) => s.scene_id);
        const allChecked = allIds.every((id) => prev.has(id));
        return allChecked ? new Set() : new Set(allIds);
      });
    };

    return (
      <div>
        <button
          type="button"
          data-testid="switch-to-keyhole-btn"
          onClick={() => {
            setResourceId("science.usgs.declass.v1");
            setCheckedIds(new Set());
            setScenes([
              {
                scene_id: "DS_OLD",
                file_name: "DS1102",
                platform: "CORONA",
                product_type: "Digitized Film",
                beam_mode: "",
                polarization: "",
                acquisition_datetime: "1967-05-01T00:00:00Z",
                absolute_orbit: null,
                relative_orbit: null,
                path: null,
                frame: null,
                orbit_direction: "",
                has_url: true,
              },
              {
                scene_id: "DZB_NEW",
                file_name: "DZB1211",
                platform: "KH-9",
                product_type: "Digitized Film",
                beam_mode: "",
                polarization: "",
                acquisition_datetime: "1976-08-01T00:00:00Z",
                absolute_orbit: null,
                relative_orbit: null,
                path: null,
                frame: null,
                orbit_direction: "",
                has_url: true,
              },
            ]);
          }}
        >
          switch-keyhole
        </button>
        <span data-testid="checked-count-probe">{checkedIds.size}</span>
        <span data-testid="load-more-probe">{loadMoreCalls}</span>
        <Harness
          activeResourceId={resourceId}
          availableSources={[
            { resource_id: "science.sentinel-1.standard.v1", display_name_zh: "Sentinel-1", family: "sar" } as ManualWorkbenchProps["availableSources"][number],
            { resource_id: "science.usgs.declass.v1", display_name_zh: "USGS KeyHole", family: "optical" } as ManualWorkbenchProps["availableSources"][number],
          ]}
          scenes={scenes}
          resultTotalCount={scenes.length}
          checkedSceneIds={checkedIds}
          allMatchingSelected={allMatchingSelected}
          onToggleCheckScene={(id) => togglePageIds([id])}
          onToggleSelectCurrentPage={togglePageIds}
          onToggleCheckAll={toggleAll}
          onToggleSelectAllMatching={() => setAllMatchingSelected((v) => !v)}
          onLoadMore={() => setLoadMoreCalls((c) => c + 1)}
        />
      </div>
    );
  }

  const view = render(<StatefulSelectionHarness />);
  // 1. User-refactored paging displays accumulated count / total in header without legacy 第 1 / 2 页 local pager
  assert.ok(view.getByText("260 / 260 景"));
  assert.ok(view.queryByText(/第 \d+ \/ \d+ 页/) === null);
  fireEvent.click(view.getByRole("button", { name: "Path" }));
  assert.ok(view.getByRole("button", { name: "Path升序" }));
  assert.ok(view.getByTestId("select-all-matching"));

  // 2. Activate orbit:desc quick filter (5 items -> visible list shrinks cleanly, hides select-all-matching)
  fireEvent.click(view.getByTestId("result-quick-filter-orbit:desc"));
  assert.ok(view.queryByTestId("select-all-matching") === null, "filtered subset must hide unfiltered 全选全部");
  assert.equal(view.container.querySelectorAll("[data-scene-id]").length, 5, "orbit:desc quick filter shrinks visible list to 5 matching rows");
  assert.equal(view.getByTestId("load-more-probe").textContent, "0", "filtered page must not trigger spurious onLoadMore");

  // Non-Wayback sources (SAR / KeyHole) must never display the bottom Wayback timeline bar
  assert.ok(view.queryByTestId("map-timeline-bar") === null);

  // 3. Header 全选已加载 selects ONLY the 5 filtered scenes and marks header checkbox checked
  const selectAllLoadedBtn = view.getByRole("button", { name: "全选已加载" });
  fireEvent.click(selectAllLoadedBtn);
  assert.equal(view.getByTestId("checked-count-probe").textContent, "5", "header selectAll must toggle only the 5 visible filtered rows");
  assert.equal(selectAllLoadedBtn.getAttribute("aria-checked"), "true");

  // 4. Switch from SAR (with active filter + pruned Path asc sort) -> KeyHole
  fireEvent.click(view.getByTestId("switch-to-keyhole-btn"));
  assert.ok(view.queryByTestId("map-timeline-bar") === null);
  assert.ok(view.queryByTestId("result-quick-filter-orbit:desc") === null);
  assert.ok(view.queryByRole("button", { name: /Path/ }) === null);
  // Pruned Path(asc) normalizes cleanly to KeyHole domain default 日期升序 without dead first-click
  const dateAscBtn = view.getByRole("button", { name: "日期升序" });
  assert.ok(dateAscBtn);
  fireEvent.click(dateAscBtn);
  assert.ok(view.getByRole("button", { name: "日期降序" }), "first click on normalized Date must flip immediately without dead click");
  view.unmount();
});

test("quick filter filters map footprints in lockstep and static JRC GSW hides time filter + auto-pins single preview without double overlay", async () => {
  const gswPng = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQYV2P4z8BQDwAEgAF/pooBPQAAAABJRU5ErkJggg==";
  const view = render(
    <Harness
      scientificMode="optical"
      activeResourceId="science.usgs.declass.v1"
      availableSources={[
        {
          resource_id: "science.usgs.declass.v1",
          display_name_zh: "USGS 解密历史卫星档案",
          family: "optical",
        } as ManualWorkbenchProps["availableSources"][number],
        {
          resource_id: "science.jrc.gsw.v1",
          display_name_zh: "JRC 全球地表水体动态分布 (GSW)",
          family: "optical",
        } as ManualWorkbenchProps["availableSources"][number],
      ]}
      frozenSearchRequest={null}
      scenes={[
        {
          scene_id: "DZB_FREE_MAP",
          file_name: "DZB1211-500060L003001",
          platform: "USGS Declass-2",
          product_type: "Digitized Film",
          beam_mode: "",
          polarization: "",
          acquisition_datetime: "1975-12-21T00:00:00Z",
          absolute_orbit: null,
          relative_orbit: null,
          path: null,
          frame: null,
          orbit_direction: "",
          has_url: true,
          footprint_bbox: { west: 117.1, south: 31.1, east: 117.6, north: 31.6, crs: "EPSG:4326" },
          footprint_geojson: {
            type: "Polygon",
            coordinates: [[[117.1, 31.1], [117.6, 31.1], [117.6, 31.6], [117.1, 31.6], [117.1, 31.1]]],
          },
          native_metadata: { downloadable: true },
        },
        {
          scene_id: "DS_PAID_MAP",
          file_name: "DS1102-1042DF012",
          platform: "CORONA KH-4A",
          product_type: "Film Archive",
          beam_mode: "",
          polarization: "",
          acquisition_datetime: "1967-11-18T00:00:00Z",
          absolute_orbit: null,
          relative_orbit: null,
          path: null,
          frame: null,
          orbit_direction: "",
          has_url: false,
          footprint_bbox: { west: 116.5, south: 30.8, east: 117.0, north: 31.3, crs: "EPSG:4326" },
          footprint_geojson: {
            type: "Polygon",
            coordinates: [[[116.5, 30.8], [117.0, 30.8], [117.0, 31.3], [116.5, 31.3], [116.5, 30.8]]],
          },
          native_metadata: { downloadable: false },
        },
      ]}
      resultTotalCount={2}
    />
  );

  // All 2 footprints appear in map initially (outside/inside declutter)
  await waitFor(() => {
    const mapRoot = view.container.querySelector("[data-scene-count]");
    assert.equal(mapRoot?.getAttribute("data-scene-count"), "2", "expected 2 initial footprints on map");
  });

  // Activate Free filter -> map footprints must filter down to 1 matching scene
  fireEvent.click(within(view.getByTestId("result-quick-filter-declass:free")).getByText(/Free/));
  await waitFor(() => {
    const mapRoot = view.container.querySelector("[data-scene-count]");
    assert.equal(mapRoot?.getAttribute("data-scene-count"), "1", "expected only 1 footprint on map after Free filter");
  });
  view.unmount();

  // Static dataset JRC GSW: hides time filter + auto-pins single previewable scene cleanly
  const jrcView = render(
    <Harness
      scientificMode="sar"
      activeResourceId="science.jrc.gsw.v1"
      availableSources={[
        {
          resource_id: "science.jrc.gsw.v1",
          display_name_zh: "JRC 全球地表水体动态分布 (GSW)",
          family: "sar",
        } as ManualWorkbenchProps["availableSources"][number],
      ]}
      frozenSearchRequest={null}
      startDate="2026-08-30"
      endDate="2026-11-30"
      scenes={[
        {
          scene_id: "110E_40Nv1_3_2020",
          file_name: "110E_40Nv1_3_2020",
          platform: "JRC GSW",
          product_type: "occurrence",
          beam_mode: "",
          polarization: "",
          acquisition_datetime: "2020-07-01T00:00:00Z",
          absolute_orbit: null,
          relative_orbit: null,
          path: null,
          frame: null,
          orbit_direction: "",
          has_url: true,
          footprint_bbox: { west: 110, south: 30, east: 120, north: 40, crs: "EPSG:4326" },
          footprint_geojson: {
            type: "Polygon",
            coordinates: [[[110, 30], [120, 30], [120, 40], [110, 40], [110, 30]]],
          },
          native_metadata: { preview_data_url: gswPng },
        },
      ]}
      resultTotalCount={1}
      geodataRasterOverlay={{
        id: "110E_40Nv1_3_2020",
        label: "JRC 全球地表水体动态分布 (GSW)",
        previewDataUrl: gswPng,
        bbox: { west: 110, south: 30, east: 120, north: 40, crs: "EPSG:4326" },
      }}
    />
  );

  // JRC GSW must NOT show generic date-range filter group or "93 天"
  assert.strictEqual(jrcView.container.querySelector('[data-condition-group="time"]'), null);
  assert.strictEqual(jrcView.container.textContent?.includes("93 天"), false);

  // Auto-pinned single scene starts with active highlighted 预览 button,
  // shows the map preview pill WITHOUT a redundant circular × clear button,
  // and deduplicates geodataRasterOverlay.
  await waitFor(() => {
    const previewBtn = jrcView.getByTestId("row-preview-toggle");
    assert.equal(previewBtn.getAttribute("aria-pressed"), "true");
    assert.ok(jrcView.queryByTestId("btn-toggle-map-preview") !== null, "map preview pill must be visible");
    assert.strictEqual(jrcView.queryByTestId("btn-clear-map-preview"), null, "redundant circular × clear button next to map preview pill must be removed");
    assert.ok(jrcView.queryByTestId("btn-toggle-geodata-raster-overlay") === null, "duplicate geodataRasterOverlay chip must be suppressed");
  });

  // Clicking the map preview pill toggles preview visibility cleanly without needing a separate × button
  fireEvent.click(jrcView.getByTestId("btn-toggle-map-preview"));
  await waitFor(() => {
    assert.ok(jrcView.getByTestId("btn-toggle-map-preview").getAttribute("title"));
    assert.strictEqual(jrcView.queryByTestId("btn-clear-map-preview"), null);
  });
  fireEvent.click(jrcView.getByTestId("btn-toggle-map-preview"));

  // Clicking row 预览 toggles OFF cleanly with zero stuck/second overlay
  fireEvent.click(jrcView.getByTestId("row-preview-toggle"));
  await waitFor(() => {
    assert.equal(jrcView.getByTestId("row-preview-toggle").getAttribute("aria-pressed"), "false");
    assert.ok(jrcView.queryByTestId("btn-toggle-map-preview") === null);
  });
  jrcView.unmount();
});

test("Issue #2 stack grouping renders icon-only expand/collapse-all button in quick-filter bar only when multiple groups exist", async () => {
  const twoGroupScenes: ManualWorkbenchProps["scenes"] = [
    {
      scene_id: "s1-g1-a",
      file_name: "S1A_IW_SLC_G1_A.zip",
      platform: "Sentinel-1A",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2024-04-08T10:01:32Z",
      absolute_orbit: null,
      relative_orbit: 84,
      path: 84,
      frame: 88,
      orbit_direction: "ascending",
      file_size_remote: 1024,
      has_url: true,
    },
    {
      scene_id: "s1-g1-b",
      file_name: "S1A_IW_SLC_G1_B.zip",
      platform: "Sentinel-1A",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2024-03-27T10:01:32Z",
      absolute_orbit: null,
      relative_orbit: 84,
      path: 84,
      frame: 88,
      orbit_direction: "ascending",
      file_size_remote: 1024,
      has_url: true,
    },
    {
      scene_id: "s1-g2-a",
      file_name: "S1A_IW_SLC_G2_A.zip",
      platform: "Sentinel-1A",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2024-04-12T22:01:32Z",
      absolute_orbit: null,
      relative_orbit: 142,
      path: 142,
      frame: 120,
      orbit_direction: "descending",
      file_size_remote: 2048,
      has_url: true,
    },
  ];

  const multiView = render(<Harness scenes={twoGroupScenes} resultTotalCount={3} />);
  // Enable 同幅归组 via Row 2 fixed dock
  fireEvent.click(multiView.getByTestId("grouping-mode-frame"));

  const quickBar = multiView.getByTestId("result-quick-filter-bar");
  const toggleBtn = within(quickBar).getByTestId("toggle-all-stack-groups-btn") as HTMLButtonElement;
  assert.equal(toggleBtn.disabled, false);
  assert.ok(toggleBtn.querySelector("svg") !== null, "button must render an SVG icon");
  assert.equal((toggleBtn.textContent ?? "").trim(), "", "button must be icon-only with no text label");

  // Initially all groups are expanded -> both scenes visible; click collapses all groups
  assert.ok(multiView.container.querySelector('[data-scene-id="s1-g1-a"]') !== null);
  assert.ok(multiView.container.querySelector('[data-scene-id="s1-g2-a"]') !== null);
  fireEvent.click(toggleBtn);
  assert.ok(multiView.container.querySelector('[data-scene-id="s1-g1-a"]') === null);
  assert.ok(multiView.container.querySelector('[data-scene-id="s1-g2-a"]') === null);

  // Clicking again expands all groups back
  fireEvent.click(toggleBtn);
  assert.ok(multiView.container.querySelector('[data-scene-id="s1-g1-a"]') !== null);
  assert.ok(multiView.container.querySelector('[data-scene-id="s1-g2-a"]') !== null);
  multiView.unmount();

  // Single group keeps the fixed-width collapse button in place as disabled (zero layout shift)
  const singleGroupView = render(<Harness scenes={[twoGroupScenes[0], twoGroupScenes[1]]} resultTotalCount={2} />);
  fireEvent.click(singleGroupView.getByTestId("grouping-mode-frame"));
  const singleToggleBtn = singleGroupView.getByTestId("toggle-all-stack-groups-btn") as HTMLButtonElement;
  assert.equal(singleToggleBtn.disabled, true);
  singleGroupView.unmount();
});

test("unconfirmed same-frame groups render the unconfirmed indicator exactly once (never duplicated)", async () => {
  const unconfirmedScenes: ManualWorkbenchProps["scenes"] = [
    {
      scene_id: "s1-unconfirmed-a",
      file_name: "S1A_IW_SLC_UNC_A.zip",
      platform: "Sentinel-1A",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2024-04-08T10:01:32Z",
      absolute_orbit: null,
      relative_orbit: 84,
      path: 84,
      frame: null,
      orbit_direction: "ascending",
      file_size_remote: 1024,
      has_url: true,
    },
    {
      scene_id: "s1-unconfirmed-b",
      file_name: "S1B_IW_SLC_UNC_B.zip",
      platform: "Sentinel-1B",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2024-03-27T10:01:32Z",
      absolute_orbit: null,
      relative_orbit: 84,
      path: 84,
      frame: null,
      orbit_direction: "ascending",
      file_size_remote: 1024,
      has_url: true,
    },
  ];

  const view = render(<Harness scenes={unconfirmedScenes} resultTotalCount={2} />);
  fireEvent.click(view.getByTestId("grouping-mode-frame"));

  const headers = view.container.querySelectorAll('[data-testid^="sar-stack-group-"]');
  assert.equal(headers.length, 2, "each unconfirmed scene stays in its own group");
  for (const header of headers) {
    const text = header.textContent ?? "";
    const occurrences = text.split("未确认同幅").length - 1;
    assert.equal(occurrences, 1, "group header must show 未确认同幅 exactly once, never twice");
    assert.ok(text.includes("ASC"), "header keeps the honest orbit prefix");
  }
  view.unmount();
});

test("m1: group titles refresh immediately when the UI language switches", async () => {
  function LocaleHarness({ scenes }: { scenes: ManualWorkbenchProps["scenes"] }) {
    return (
      <I18nProvider>
        <LocaleSwitch target="ja" />
        <LocaleSwitch target="zh-CN" />
        <ManualWorkbench
          {...({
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
            aoiLabel: "AOI",
            onReplaceAoi: () => {},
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
              aoi_name: "AOI",
              time_range: null,
              filters: { dataset: "SENTINEL-1", flight_direction: "ASCENDING" },
              request_id: "request-locale-test",
            },
            scenes,
            resultTotalCount: scenes.length,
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
          } as ManualWorkbenchProps)}
          layoutWidth={1440}
          onContainerRef={() => {}}
          mapFootprintControls={() => null}
        />
      </I18nProvider>
    );
  }

  function LocaleSwitch({ target = "ja" }: { target?: "ja" | "zh-CN" }) {
    const { setLocale } = useI18n();
    return (
      <button type="button" data-testid={`switch-locale-${target}`} onClick={() => setLocale(target)}>
        switch
      </button>
    );
  }

  const mixedScenes: ManualWorkbenchProps["scenes"] = [
    {
      scene_id: "s1-confirmed-a",
      file_name: "S1A_IW_SLC_G1_A.zip",
      platform: "Sentinel-1A",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2024-04-08T10:01:32Z",
      absolute_orbit: null,
      relative_orbit: 84,
      path: 84,
      frame: 88,
      orbit_direction: "ascending",
      file_size_remote: 1024,
      has_url: true,
    },
    {
      scene_id: "s1-unconfirmed-locale",
      file_name: "S1A_IW_SLC_UNC.zip",
      platform: "Sentinel-1A",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2024-03-27T10:01:32Z",
      absolute_orbit: null,
      relative_orbit: 85,
      path: 85,
      frame: null,
      orbit_direction: "ascending",
      file_size_remote: 1024,
      has_url: true,
    },
  ];

  const view = render(<LocaleHarness scenes={mixedScenes} />);
  fireEvent.click(view.getByTestId("grouping-mode-frame"));

  const unconfirmedHeader = view.container.querySelector('[data-testid="sar-stack-group-unconfirmed:s1-unconfirmed-locale"]');
  assert.ok(unconfirmedHeader, "unconfirmed group header must render");
  assert.ok(
    (unconfirmedHeader.textContent ?? "").includes("未确认同幅"),
    "group title must render in the default Chinese before the language switch"
  );

  fireEvent.click(view.getByTestId("switch-locale-ja"));
  assert.ok(
    (unconfirmedHeader.textContent ?? "").includes("未確認の同フレーム"),
    "group title must refresh immediately after switching to Japanese"
  );
  assert.ok(
    !(unconfirmedHeader.textContent ?? "").includes("未确认同幅"),
    "no stale Chinese title may remain after the language switch"
  );
  fireEvent.click(view.getByTestId("switch-locale-zh-CN"));
  view.unmount();
});

test("splitter drag cleans up body cursor, userSelect, and listeners on blur, lostpointercapture, pointercancel, and unmount", async () => {
  const view = render(<Harness />);
  const splitter = view.getByRole("separator", { name: "调整检索与地图宽度" });
  const initialValue = Number(splitter.getAttribute("aria-valuenow"));

  const beginDrag = () => {
    fireEvent.pointerDown(splitter, { button: 0, clientX: 320, pointerId: 1 });
    assert.equal(document.body.style.cursor, "col-resize");
    assert.equal(document.body.style.userSelect, "none");
  };

  // 1. window blur aborts drag cleanly and detaches pointermove
  beginDrag();
  act(() => { window.dispatchEvent(new Event("blur")); });
  assert.equal(document.body.style.cursor, "");
  assert.equal(document.body.style.userSelect, "");
  act(() => { window.dispatchEvent(new window.MouseEvent("pointermove", { clientX: 400 })); });
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
  assert.equal(Number(splitter.getAttribute("aria-valuenow")), initialValue);

  // 2. lostpointercapture on handle aborts drag cleanly
  beginDrag();
  act(() => { splitter.dispatchEvent(new Event("lostpointercapture")); });
  assert.equal(document.body.style.cursor, "");
  assert.equal(document.body.style.userSelect, "");

  // 3. pointercancel on window aborts drag cleanly
  beginDrag();
  act(() => { window.dispatchEvent(new Event("pointercancel")); });
  assert.equal(document.body.style.cursor, "");
  assert.equal(document.body.style.userSelect, "");

  // 4. component unmount mid-drag restores body styles and detaches window listeners
  beginDrag();
  view.unmount();
  assert.equal(document.body.style.cursor, "");
  assert.equal(document.body.style.userSelect, "");
  act(() => { window.dispatchEvent(new window.MouseEvent("pointermove", { clientX: 440 })); });
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
});

test("Major-2: workbench sumbar uses semantic sp-surface token and maintains identical row structure for 0 vs N selected", () => {
  const sampleScene = {
    product_key: "s1-sumbar-1",
    product_id: "s1-sumbar-1",
    provider: "ASF",
    dataset: "SENTINEL-1",
    file_name: "S1A_IW_SLC__1SDV_20250101T100000.SAFE",
    scene_id: "s1-sumbar-1",
    platform: "Sentinel-1",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: "2025-01-01T10:00:00Z",
    absolute_orbit: 50000,
    relative_orbit: 40,
    path: 40,
    frame: 100,
    orbit_direction: "ASCENDING",
    has_url: true,
    download_url: "https://example.com/s1.zip",
    file_size_remote: 4_200_000_000,
    footprint_bbox: { west: -118.4, south: 33.9, east: -118.1, north: 34.1 },
    footprint_geojson: null,
    assets: [],
  };

  const view = render(
    <Harness
      width={1280}
      scenes={[sampleScene as any]}
      resultTotalCount={1}
      checkedSceneIds={new Set()}
      selectedSceneId={null}
      onSendToAgent={() => {}}
    />,
  );
  const sumbarZero = view.getByTestId("workbench-sumbar");
  assert.ok(sumbarZero.className.includes("bg-sp-surface"));
  assert.equal(sumbarZero.className.includes("bg-[#fafafa]"), false);
  assert.equal(sumbarZero.className.includes("dark:bg-[#141416]"), false);
  assert.equal(sumbarZero.children.length, 2);

  view.rerender(
    <Harness
      width={1280}
      scenes={[sampleScene as any]}
      resultTotalCount={1}
      checkedSceneIds={new Set(["s1-sumbar-1"])}
      selectedSceneId="s1-sumbar-1"
      onSendToAgent={() => {}}
    />,
  );
  const sumbarSelected = view.getByTestId("workbench-sumbar");
  assert.equal(sumbarSelected.children.length, 2);
  assert.equal(sumbarSelected.className, sumbarZero.className);
  view.unmount();
});

test("fixed Row 2 grouping dock, same-track grouping, Eye/Solo map visibility filter, and zh-CN/en/ja i18n", () => {
  const makePoly = (lon: number, lat: number) => ({
    type: "Polygon",
    coordinates: [
      [
        [lon, lat],
        [lon + 0.5, lat],
        [lon + 0.5, lat + 0.5],
        [lon, lat + 0.5],
        [lon, lat],
      ],
    ],
  });
  const trackScenes: ManualWorkbenchProps["scenes"] = [
    {
      scene_id: "s1-t113-f19",
      file_name: "S1A_IW_SLC__1SDV_20261101_F19.zip",
      platform: "Sentinel-1A",
      dataset: "science.sentinel-1.standard.v1",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2026-11-01T10:00:00Z",
      absolute_orbit: null,
      relative_orbit: 113,
      path: 113,
      frame: 19,
      orbit_direction: "ASCENDING",
      file_size_remote: 1024 ** 3,
      has_url: true,
      footprint_geojson: makePoly(100, 30),
    },
    {
      scene_id: "s1-t113-f20",
      file_name: "S1A_IW_SLC__1SDV_20261101_F20.zip",
      platform: "Sentinel-1A",
      dataset: "science.sentinel-1.standard.v1",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2026-11-01T10:00:25Z",
      absolute_orbit: null,
      relative_orbit: 113,
      path: 113,
      frame: 20,
      orbit_direction: "ASCENDING",
      file_size_remote: 1024 ** 3,
      has_url: true,
      footprint_geojson: makePoly(100, 30.6),
    },
    {
      scene_id: "s1-t40-f405",
      file_name: "S1B_IW_SLC__1SDV_20261030_F405.zip",
      platform: "Sentinel-1B",
      dataset: "science.sentinel-1.standard.v1",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2026-10-30T22:00:00Z",
      absolute_orbit: null,
      relative_orbit: 40,
      path: 40,
      frame: 405,
      orbit_direction: "DESCENDING",
      file_size_remote: 2 * 1024 ** 3,
      has_url: true,
      footprint_geojson: makePoly(101, 30),
    },
  ];

  function GroupingDockLocaleSwitch({ target }: { target: "zh-CN" | "en" | "ja" }) {
    const { setLocale } = useI18n();
    return (
      <button type="button" data-testid={`switch-locale-${target}`} onClick={() => setLocale(target)}>
        switch-{target}
      </button>
    );
  }

  const checkedHistory: string[][] = [];
  const view = render(
    <I18nProvider>
      <GroupingDockLocaleSwitch target="en" />
      <GroupingDockLocaleSwitch target="ja" />
      <GroupingDockLocaleSwitch target="zh-CN" />
      <Harness
        scenes={trackScenes}
        resultTotalCount={3}
        onToggleSelectCurrentPage={(ids) => checkedHistory.push(ids)}
      />
    </I18nProvider>
  );

  // 1. Row 1 no longer has legacy toggle-sar-stack-grouping; Row 2 has permanently pinned dock
  assert.equal(view.queryByTestId("toggle-sar-stack-grouping"), null);
  const row2 = view.getByTestId("result-quick-filter-bar");
  const dock = within(row2).getByTestId("result-grouping-dock");
  const flatBtn = within(dock).getByTestId("grouping-mode-flat");
  const frameBtn = within(dock).getByTestId("grouping-mode-frame");
  const trackBtn = within(dock).getByTestId("grouping-mode-track");
  const collapseAllBtn = within(dock).getByTestId("toggle-all-stack-groups-btn") as HTMLButtonElement;

  assert.equal(flatBtn.getAttribute("aria-pressed"), "true");
  assert.equal(collapseAllBtn.disabled, true, "collapse-all button stays pinned and disabled in flat mode");
  assert.ok(collapseAllBtn.querySelector("svg") !== null, "uses lucide-react SVG icon");

  const mapSceneCount = () => {
    const el = view.container.querySelector("[data-scene-count]");
    return el ? Number(el.getAttribute("data-scene-count")) : -1;
  };
  assert.equal(mapSceneCount(), 3);

  // 2. Switch to 同轨 (track) mode -> Track 113 F19 + F20 merge into 1 group, Track 40 stays separate
  fireEvent.click(trackBtn);
  assert.equal(trackBtn.getAttribute("aria-pressed"), "true");
  assert.equal(collapseAllBtn.disabled, false);

  const groups = Array.from(view.container.querySelectorAll('[data-testid^="sar-stack-group-"]')) as HTMLElement[];
  assert.equal(groups.length, 2);
  const t113Group = groups.find((g) => (g.textContent ?? "").includes("Track 113"))!;
  const t40Group = groups.find((g) => (g.textContent ?? "").includes("Track 40"))!;
  assert.ok(t113Group);
  assert.ok(t40Group);
  assert.ok((t113Group.textContent ?? "").includes("Track 113 · 升轨 · F19/F20"));
  assert.ok((t113Group.textContent ?? "").includes("2 景"));
  assert.ok(view.container.textContent?.includes("Frame 19"));
  assert.ok(view.container.textContent?.includes("Frame 20"));

  // Group-level checkbox selects the entire Track 113 in one click
  const t113Key = t113Group.getAttribute("data-testid")!.replace("sar-stack-group-", "");
  const t40Key = t40Group.getAttribute("data-testid")!.replace("sar-stack-group-", "");
  fireEvent.click(view.getByTestId(`group-select-checkbox-${t113Key}`));
  assert.deepEqual(checkedHistory.at(-1), ["s1-t113-f20", "s1-t113-f19"]);

  // 3. Eye toggle hides Track 113 extents (范围) on map while keeping list rows intact + shows banner
  const eyeBtn = view.getByTestId(`group-map-eye-${t113Key}`);
  assert.ok(eyeBtn.querySelector("svg") !== null);
  fireEvent.click(eyeBtn);
  assert.equal(mapSceneCount(), 1, "only Track 40 extent remains visible on map");
  assert.equal(t113Group.getAttribute("data-map-hidden"), "true");
  assert.ok(view.container.querySelector('[data-scene-id="s1-t113-f19"]') !== null, "scene row stays in list");
  const banner = view.getByTestId("map-hidden-groups-banner");
  assert.ok((banner.textContent ?? "").includes("地图已隐藏 1 组范围"));

  // Restore all restores map extents and hides banner
  fireEvent.click(view.getByTestId("btn-restore-all-map-groups"));
  assert.equal(mapSceneCount(), 3);
  assert.equal(view.queryByTestId("map-hidden-groups-banner"), null);

  // 4. Solo toggle isolates Track 113 on map (2 extents) and hides Track 40
  const soloBtn = view.getByTestId(`group-map-solo-${t113Key}`);
  assert.ok(soloBtn.querySelector("svg") !== null);
  fireEvent.click(soloBtn);
  assert.equal(mapSceneCount(), 2);
  assert.equal(t113Group.getAttribute("data-map-solo"), "true");
  assert.equal(t40Group.getAttribute("data-map-hidden"), "true");
  assert.ok(view.getByTestId("map-hidden-groups-banner").textContent?.includes("地图仅显示 1 组范围（已隐藏 1 组）"));

  // 5. Locale switching to EN and JA updates dock, track header, tooltips, and banner with zero Chinese
  fireEvent.click(view.getByTestId("switch-locale-en"));
  assert.equal(flatBtn.textContent, "Flat");
  assert.equal(frameBtn.textContent, "Frame");
  assert.equal(trackBtn.textContent, "Track");
  assert.ok((t113Group.textContent ?? "").includes("Track 113 · Ascending · F19/F20"));
  assert.ok(view.getByTestId("map-hidden-groups-banner").textContent?.includes("Soloing 1 group on map (1 hidden)"));
  assert.equal(/[\u4e00-\u9fff]/.test(view.getByTestId("map-hidden-groups-banner").textContent ?? ""), false);
  assert.equal(/[\u4e00-\u9fff]/.test(soloBtn.getAttribute("aria-label") ?? ""), false);

  fireEvent.click(view.getByTestId("switch-locale-ja"));
  assert.equal(flatBtn.textContent, "フラット");
  assert.equal(frameBtn.textContent, "同フレーム");
  assert.equal(trackBtn.textContent, "同軌道");
  assert.ok((t113Group.textContent ?? "").includes("Track 113 · 上昇軌道 · F19/F20"));
  assert.ok(view.getByTestId("map-hidden-groups-banner").textContent?.includes("地図で 1 グループのみ表示中（1 グループ非表示）"));

  // Clicking Solo again restores all footprints
  fireEvent.click(soloBtn);
  assert.equal(mapSceneCount(), 3);
  assert.equal(view.queryByTestId("map-hidden-groups-banner"), null);
  fireEvent.click(view.getByTestId("switch-locale-zh-CN"));
  view.unmount();

  // 6. HLS without track/path metadata shows Flat | Frame only (no Track segment)
  const hlsView = render(
    <Harness
      scientificMode="optical"
      activeResourceId="science.hls.v1"
      availableSources={[
        {
          resource_id: "science.hls.v1",
          group_id: "hls",
          display_name_zh: "HLS v2.0",
          family: "optical",
          search_mode: "catalogue_intent",
          filter_schema_id: null,
          filter_schema_revision: null,
          result_cap: 100,
          accounts: [],
          network_default: "direct",
          availability: "available",
          availability_reason_zh: null,
        },
      ]}
      scenes={[
        {
          scene_id: "HLS.S30.T50SNA.2026306T030000.v2.0",
          file_name: "HLS.S30.T50SNA.2026306T030000.v2.0",
          platform: "HLS",
          product_type: "S30",
          beam_mode: "",
          polarization: "",
          acquisition_datetime: "2026-11-02T03:00:00Z",
          absolute_orbit: null,
          relative_orbit: null,
          path: null,
          frame: null,
          orbit_direction: "",
          has_url: true,
        },
      ]}
      resultTotalCount={1}
    />
  );
  const hlsDock = hlsView.getByTestId("result-grouping-dock");
  assert.ok(within(hlsDock).getByTestId("grouping-mode-flat"));
  assert.ok(within(hlsDock).getByTestId("grouping-mode-frame"));
  assert.equal(within(hlsDock).queryByTestId("grouping-mode-track"), null);
  hlsView.unmount();

  // 7. DEM and optical_swath render no grouping dock
  const demView = render(
    <Harness
      scientificMode="dem"
      activeResourceId="dem.copernicus.glo30.v1"
      availableSources={[
        {
          resource_id: "dem.copernicus.glo30.v1",
          group_id: "dem",
          display_name_zh: "Copernicus DEM GLO-30",
          family: "dem",
          search_mode: "catalogue_intent",
          filter_schema_id: null,
          filter_schema_revision: null,
          result_cap: 100,
          accounts: [],
          network_default: "direct",
          availability: "available",
          availability_reason_zh: null,
        },
      ]}
      scenes={[]}
      resultTotalCount={0}
    />
  );
  assert.equal(demView.queryByTestId("result-grouping-dock"), null);
  demView.unmount();

  const swathView = render(
    <Harness
      scientificMode="optical"
      activeResourceId="science.modis.ndvi.v1"
      availableSources={[
        {
          resource_id: "science.modis.ndvi.v1",
          group_id: "modis",
          display_name_zh: "MODIS NDVI",
          family: "optical",
          search_mode: "catalogue_intent",
          filter_schema_id: null,
          filter_schema_revision: null,
          result_cap: 100,
          accounts: [],
          network_default: "direct",
          availability: "available",
          availability_reason_zh: null,
        },
      ]}
      scenes={[]}
      resultTotalCount={0}
    />
  );
  assert.equal(swathView.queryByTestId("result-grouping-dock"), null);
  swathView.unmount();
});

test("track mode EyeOff/Solo filters hidden scenes out of stackScenesFor passed to WorkbenchMap", async () => {
  const makePoly = (lon: number, lat: number) => ({
    type: "Polygon",
    coordinates: [[[lon, lat], [lon + 0.5, lat], [lon + 0.5, lat + 0.5], [lon, lat + 0.5], [lon, lat]]],
  });
  // Two OPERA DISP-S1 rows share the same stackKey (F11116) while lacking track numbers,
  // so in 同轨 (track) mode each falls into its own unconfirmed-track:<id> group.
  const sharedStackScenes: ManualWorkbenchProps["scenes"] = [
    {
      scene_id: "OPERA_L3_DISP-S1_IW_F11116_VV_20260101T000000Z_20260113T000000Z_v1.0",
      file_name: "OPERA_L3_DISP-S1_IW_F11116_VV_20260101T000000Z_20260113T000000Z_v1.0.nc",
      platform: "OPERA-S1",
      dataset: "OPERA_L3_DISP-S1_V1",
      product_type: "DISP-S1",
      beam_mode: "IW",
      polarization: "VV",
      acquisition_datetime: "2026-01-13T00:00:00Z",
      absolute_orbit: null,
      relative_orbit: null,
      path: null,
      frame: null,
      orbit_direction: "ASCENDING",
      file_size_remote: 512 * 1024 * 1024,
      has_url: true,
      footprint_geojson: makePoly(100, 30),
    },
    {
      scene_id: "OPERA_L3_DISP-S1_IW_F11116_VV_20260113T000000Z_20260125T000000Z_v1.0",
      file_name: "OPERA_L3_DISP-S1_IW_F11116_VV_20260113T000000Z_20260125T000000Z_v1.0.nc",
      platform: "OPERA-S1",
      dataset: "OPERA_L3_DISP-S1_V1",
      product_type: "DISP-S1",
      beam_mode: "IW",
      polarization: "VV",
      acquisition_datetime: "2026-01-25T00:00:00Z",
      absolute_orbit: null,
      relative_orbit: null,
      path: null,
      frame: null,
      orbit_direction: "ASCENDING",
      file_size_remote: 512 * 1024 * 1024,
      has_url: true,
      footprint_geojson: makePoly(100, 30),
    },
  ];
  const sceneAId = sharedStackScenes[0]!.scene_id;
  const sceneBId = sharedStackScenes[1]!.scene_id;
  let capturedVisibleStackScenesFor: ((sceneId: string) => ManualWorkbenchProps["scenes"]) | undefined;

  const view = render(
    <I18nProvider>
      <Harness
        scenes={sharedStackScenes}
        resultTotalCount={2}
        mapFootprintControls={(_selectScene, visibleStackScenesFor) => {
          capturedVisibleStackScenesFor = visibleStackScenesFor;
          return null;
        }}
      />
    </I18nProvider>
  );

  // Switch to 同轨 (track) mode -> two separate unconfirmed-track groups
  fireEvent.click(view.getByTestId("grouping-mode-track"));
  const groups = Array.from(view.container.querySelectorAll('[data-testid^="sar-stack-group-"]')) as HTMLElement[];
  assert.equal(groups.length, 2, "each trackless OPERA DISP-S1 scene forms its own unconfirmed-track group");

  // Both visible -> stackScenesFor(B) returns both [A, B]
  assert.ok(capturedVisibleStackScenesFor, "visibleStackScenesFor must be wired to WorkbenchMap");
  assert.equal(
    capturedVisibleStackScenesFor!(sceneBId).map((s) => s.scene_id).sort().join(","),
    [sceneAId, sceneBId].sort().join(","),
    "both visible scenes are returned in stack before hiding"
  );

  // Hide Scene A via EyeOff -> stackScenesFor(B) must exclude A and collapse to [] (< 2 visible)
  fireEvent.click(view.getByTestId(`group-map-eye-unconfirmed-track:${sceneAId}`));
  assert.equal(
    view.container.querySelector("[data-scene-count]")?.getAttribute("data-scene-count"),
    "1",
    "only Scene B remains visible on the map"
  );
  assert.deepEqual(
    capturedVisibleStackScenesFor!(sceneBId),
    [],
    "hidden Scene A must never leak into visibleStackScenesFor(B) after EyeOff"
  );

  // Restore all -> both visible again
  fireEvent.click(view.getByTestId("btn-restore-all-map-groups"));
  assert.equal(capturedVisibleStackScenesFor!(sceneBId).length, 2);

  // Solo Scene B -> Scene A is hidden, stackScenesFor(B) must return [] for direct single-scene selection
  fireEvent.click(view.getByTestId(`group-map-solo-unconfirmed-track:${sceneBId}`));
  assert.equal(
    view.container.querySelector("[data-scene-count]")?.getAttribute("data-scene-count"),
    "1",
    "only soloed Scene B remains visible on the map"
  );
  assert.deepEqual(
    capturedVisibleStackScenesFor!(sceneBId),
    [],
    "hidden Scene A must never leak into visibleStackScenesFor(B) after Solo"
  );
  view.unmount();
});

test("optical tiled track mode merges Landsat WRS-2 Path and Sentinel-2 Relative Orbit with Eye/Solo filtering", async () => {
  const makePoly = (lon: number, lat: number) => ({
    type: "Polygon",
    coordinates: [[[lon, lat], [lon + 0.5, lat], [lon + 0.5, lat + 0.5], [lon, lat + 0.5], [lon, lat]]],
  });

  // 1. Landsat WRS-2: Path 123 (R034 + R035) merges into 1 group, Path 124 stays separate
  const landsatView = render(
    <I18nProvider>
      <Harness
        scientificMode="optical"
        activeResourceId="science.landsat.c2l2.v1"
        availableSources={[
          {
            resource_id: "science.landsat.c2l2.v1",
            group_id: "landsat",
            display_name_zh: "Landsat C2L2",
            family: "optical",
            search_mode: "catalogue_intent",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 100,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          },
        ]}
        scenes={[
          {
            scene_id: "LC09_L2SP_123034_20260501_02_T1",
            file_name: "LC09_L2SP_123034_20260501_02_T1",
            dataset: "science.landsat.c2l2.v1",
            platform: "Landsat-9",
            product_type: "L2SP",
            beam_mode: "",
            polarization: "",
            acquisition_datetime: "2026-05-01T02:50:00Z",
            absolute_orbit: null,
            relative_orbit: null,
            path: null,
            frame: null,
            orbit_direction: "",
            has_url: true,
            native_metadata: { wrs_path: 123, wrs_row: 34 },
            footprint_geojson: makePoly(116, 37),
          },
          {
            scene_id: "LC09_L2SP_123035_20260501_02_T1",
            file_name: "LC09_L2SP_123035_20260501_02_T1",
            dataset: "science.landsat.c2l2.v1",
            platform: "Landsat-9",
            product_type: "L2SP",
            beam_mode: "",
            polarization: "",
            acquisition_datetime: "2026-05-01T02:50:24Z",
            absolute_orbit: null,
            relative_orbit: null,
            path: null,
            frame: null,
            orbit_direction: "",
            has_url: true,
            native_metadata: { wrs_path: 123, wrs_row: 35 },
            footprint_geojson: makePoly(115.5, 35.5),
          },
          {
            scene_id: "LC08_L2SP_124034_20260502_02_T1",
            file_name: "LC08_L2SP_124034_20260502_02_T1",
            dataset: "science.landsat.c2l2.v1",
            platform: "Landsat-8",
            product_type: "L2SP",
            beam_mode: "",
            polarization: "",
            acquisition_datetime: "2026-05-02T02:56:00Z",
            absolute_orbit: null,
            relative_orbit: null,
            path: null,
            frame: null,
            orbit_direction: "",
            has_url: true,
            native_metadata: { wrs_path: 124, wrs_row: 34 },
            footprint_geojson: makePoly(114.5, 37),
          },
        ]}
        resultTotalCount={3}
      />
    </I18nProvider>
  );
  const landsatDock = landsatView.getByTestId("result-grouping-dock");
  const landsatTrackBtn = within(landsatDock).getByTestId("grouping-mode-track");
  fireEvent.click(landsatTrackBtn);

  const landsatGroups = Array.from(
    landsatView.container.querySelectorAll('[data-testid^="sar-stack-group-"]')
  ) as HTMLElement[];
  assert.equal(landsatGroups.length, 2);
  assert.ok((landsatGroups[0]!.textContent ?? "").includes("WRS-2 Path 123 · R034/R035"));

  const p123Eye = landsatView.getByTestId("group-map-eye-WRS-PATH:123");
  fireEvent.click(p123Eye);
  assert.equal(landsatView.container.querySelector("[data-scene-count]")?.getAttribute("data-scene-count"), "1");
  assert.ok((landsatView.getByTestId("map-hidden-groups-banner").textContent ?? "").includes("地图已隐藏 1 组范围"));
  fireEvent.click(landsatView.getByTestId("group-map-solo-WRS-PATH:123"));
  assert.equal(landsatView.container.querySelector("[data-scene-count]")?.getAttribute("data-scene-count"), "2");
  assert.ok(
    (landsatView.getByTestId("map-hidden-groups-banner").textContent ?? "").includes("地图仅显示 1 组范围（已隐藏 1 组）")
  );
  landsatView.unmount();

  // 2. Sentinel-2: _R104_ (T47SQV + T47SQU) merges into 1 group, _R061_ stays separate
  const s2View = render(
    <I18nProvider>
      <Harness
        scientificMode="optical"
        activeResourceId="science.sentinel-2.l2a.v1"
        availableSources={[
          {
            resource_id: "science.sentinel-2.l2a.v1",
            group_id: "sentinel-2",
            display_name_zh: "Sentinel-2 L2A",
            family: "optical",
            search_mode: "catalogue_intent",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 100,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          },
        ]}
        scenes={[
          {
            scene_id: "S2A_MSIL2A_20260501T032541_N0511_R104_T47SQV_20260501",
            file_name: "S2A_MSIL2A_20260501T032541_N0511_R104_T47SQV_20260501.SAFE",
            dataset: "science.sentinel-2.l2a.v1",
            platform: "Sentinel-2A",
            product_type: "L2A",
            beam_mode: "",
            polarization: "",
            acquisition_datetime: "2026-05-01T03:25:41Z",
            absolute_orbit: null,
            relative_orbit: 104,
            path: 104,
            frame: null,
            orbit_direction: "DESCENDING",
            has_url: true,
            footprint_geojson: makePoly(101, 31),
          },
          {
            scene_id: "S2B_MSIL2A_20260506T032539_N0511_R104_T47SQU_20260506",
            file_name: "S2B_MSIL2A_20260506T032539_N0511_R104_T47SQU_20260506.SAFE",
            dataset: "science.sentinel-2.l2a.v1",
            platform: "Sentinel-2B",
            product_type: "L2A",
            beam_mode: "",
            polarization: "",
            acquisition_datetime: "2026-05-06T03:25:39Z",
            absolute_orbit: null,
            relative_orbit: 104,
            path: 104,
            frame: null,
            orbit_direction: "DESCENDING",
            has_url: true,
            footprint_geojson: makePoly(101, 30),
          },
          {
            scene_id: "S2A_MSIL2A_20260504T033541_N0511_R061_T47SQV_20260504",
            file_name: "S2A_MSIL2A_20260504T033541_N0511_R061_T47SQV_20260504.SAFE",
            dataset: "science.sentinel-2.l2a.v1",
            platform: "Sentinel-2A",
            product_type: "L2A",
            beam_mode: "",
            polarization: "",
            acquisition_datetime: "2026-05-04T03:35:41Z",
            absolute_orbit: null,
            relative_orbit: 61,
            path: 61,
            frame: null,
            orbit_direction: "DESCENDING",
            has_url: true,
            footprint_geojson: makePoly(101, 31),
          },
        ]}
        resultTotalCount={3}
      />
    </I18nProvider>
  );
  const s2Dock = s2View.getByTestId("result-grouping-dock");
  fireEvent.click(within(s2Dock).getByTestId("grouping-mode-track"));

  const s2Groups = Array.from(
    s2View.container.querySelectorAll('[data-testid^="sar-stack-group-"]')
  ) as HTMLElement[];
  assert.equal(s2Groups.length, 2);
  assert.ok((s2Groups[0]!.textContent ?? "").includes("Track 104 · T47SQU/T47SQV"));

  fireEvent.click(s2View.getByTestId("group-map-eye-S2-TRACK:104"));
  assert.equal(s2View.container.querySelector("[data-scene-count]")?.getAttribute("data-scene-count"), "1");
  fireEvent.click(s2View.getByTestId("group-map-solo-S2-TRACK:104"));
  assert.equal(s2View.container.querySelector("[data-scene-count]")?.getAttribute("data-scene-count"), "2");
  s2View.unmount();
});

test("Map workbench sidebar toggles support Cmd/Ctrl+[ and Cmd/Ctrl+], skip input focus, show collapsed badge, and render zero mid-waist ears", async () => {
  window.localStorage.removeItem(MANUAL_COLUMNS_STORAGE_KEY);
  const view = render(
    <Harness
      width={1440}
      resultTotalCount={24}
      scenes={[
        {
          product_key: "s1-badge-1",
          product_id: "s1-badge-1",
          provider: "ASF",
          dataset: "science.sentinel-1.standard.v1",
          file_name: "S1A_IW_SLC_20250101.zip",
          scene_id: "s1-badge-1",
          platform: "Sentinel-1",
          product_type: "SLC",
          beam_mode: "IW",
          polarization: "VV",
          acquisition_datetime: "2025-01-01T10:00:00Z",
          absolute_orbit: null,
          relative_orbit: 40,
          path: 40,
          frame: 100,
          orbit_direction: "ASCENDING",
          has_url: false,
          download_url: null,
          footprint_bbox: { west: 116, south: 39, east: 117, north: 40 },
          footprint_geojson: null,
          assets: [],
        } as any,
      ]}
    />
  );

  try {
    const wb = view.getByTestId("manual-workbench");
    assert.equal(wb.getAttribute("data-search-collapsed"), "false");
    assert.equal(wb.getAttribute("data-results-collapsed"), "false");
    assert.equal(view.queryByTestId("expand-search-column-btn"), null);
    assert.equal(view.queryByTestId("expand-results-column-btn"), null);

    // Cmd+[ toggles left search sidebar
    fireEvent.keyDown(window, { key: "[", metaKey: true });
    await waitFor(() => {
      assert.equal(wb.getAttribute("data-search-collapsed"), "true");
    });
    assert.equal(view.queryByTestId("expand-search-column-btn"), null, "no mid-waist left ear when collapsed");
    assert.equal(view.getByTestId("workbench-toggle-left-panel-btn").getAttribute("aria-expanded"), "false");

    // Ctrl+] toggles right results sidebar and shows collapsed numeric micro-badge
    fireEvent.keyDown(window, { key: "]", ctrlKey: true });
    await waitFor(() => {
      assert.equal(wb.getAttribute("data-results-collapsed"), "true");
    });
    assert.equal(view.queryByTestId("expand-results-column-btn"), null, "no mid-waist right ear when collapsed");
    const badge = view.getByTestId("workbench-right-panel-badge");
    assert.equal(badge.textContent?.trim(), "24");

    // Input focus and contenteditable variants must NOT be hijacked by Cmd+[ or Ctrl+]
    const input = document.createElement("input");
    document.body.appendChild(input);
    input.focus();
    fireEvent.keyDown(input, { key: "[", metaKey: true });
    fireEvent.keyDown(input, { key: "]", ctrlKey: true });
    assert.equal(wb.getAttribute("data-search-collapsed"), "true", "input focus must not hijack Cmd+[");
    assert.equal(wb.getAttribute("data-results-collapsed"), "true", "input focus must not hijack Ctrl+]");
    document.body.removeChild(input);

    const editableHost = document.createElement("div");
    editableHost.setAttribute("contenteditable", "plaintext-only");
    const editableChild = document.createElement("span");
    editableHost.appendChild(editableChild);
    document.body.appendChild(editableHost);
    fireEvent.keyDown(editableChild, { key: "[", metaKey: true });
    fireEvent.keyDown(editableChild, { key: "]", ctrlKey: true });
    assert.equal(wb.getAttribute("data-search-collapsed"), "true", "contenteditable='plaintext-only' must not hijack Cmd+[");
    assert.equal(wb.getAttribute("data-results-collapsed"), "true", "contenteditable='plaintext-only' must not hijack Ctrl+]");
    document.body.removeChild(editableHost);

    // Pressing Cmd+[ and Cmd+] inside contenteditable="false" still toggles normally
    const nonEditableHost = document.createElement("div");
    nonEditableHost.setAttribute("contenteditable", "false");
    document.body.appendChild(nonEditableHost);
    fireEvent.keyDown(nonEditableHost, { key: "[", metaKey: true });
    fireEvent.keyDown(nonEditableHost, { key: "]", metaKey: true });
    await waitFor(() => {
      assert.equal(wb.getAttribute("data-search-collapsed"), "false");
      assert.equal(wb.getAttribute("data-results-collapsed"), "false");
    });
    document.body.removeChild(nonEditableHost);
    assert.equal(view.queryByTestId("workbench-right-panel-badge"), null, "badge hides when right panel is expanded");
  } finally {
    window.localStorage.removeItem(MANUAL_COLUMNS_STORAGE_KEY);
    view.unmount();
  }
});
