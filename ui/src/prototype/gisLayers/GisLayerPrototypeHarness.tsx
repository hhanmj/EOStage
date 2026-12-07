import { useCallback, useEffect, useState } from "react";
import { FlaskConical } from "lucide-react";
import type { Bbox, SceneRow } from "@/lib/bridge";
import type { SyncedAgentMapLayer } from "@/components/WorkbenchMap";
import { ManualWorkbench, type ManualWorkbenchProps } from "@/components/desktop/ManualWorkbench";
import { DesktopTitlebar } from "@/components/desktop/DesktopTitlebar";
import { DesktopActivityRail } from "@/components/desktop/DesktopActivityRail";
import { pushGeeMapLayer, resetGeeLayerStoreForTest } from "@/lib/geeCloudSuiteClient";
import { GisLayerPrototypePanel } from "./GisLayerPrototypePanel";
import { normalizePrototypeVariant, type PrototypeVariant } from "./model";

const AOI_GEOMETRY = {
  type: "Polygon",
  coordinates: [
    [
      [110, 30],
      [111, 30],
      [111, 31],
      [110, 31],
      [110, 30],
    ],
  ],
};
const AOI_BBOX: Bbox = { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" };
const footprint = (west: number, south: number, east: number, north: number): Bbox => ({
  west,
  south,
  east,
  north,
  crs: "EPSG:4326",
});

const FIXTURE_SCENES: SceneRow[] = [
  {
    scene_id: "prototype-s1a",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: "2024-04-08T10:01:32Z",
    absolute_orbit: 52001,
    relative_orbit: 69,
    path: 69,
    frame: 450,
    orbit_direction: "ascending",
    has_url: false,
    footprint_bbox: footprint(110.05, 30.05, 110.95, 30.95),
    file_name: "PROTOTYPE_S1A_IW_SLC.SAFE",
  },
  {
    scene_id: "prototype-s1b",
    platform: "Sentinel-1B",
    product_type: "GRD",
    beam_mode: "IW",
    polarization: "VV",
    acquisition_datetime: "2024-04-20T10:02:00Z",
    absolute_orbit: 52002,
    relative_orbit: 69,
    path: 69,
    frame: 450,
    orbit_direction: "ascending",
    has_url: false,
    footprint_bbox: footprint(110.12, 30.12, 111.02, 31.02),
    file_name: "PROTOTYPE_S1B_IW_GRD.SAFE",
  },
  {
    scene_id: "prototype-s1c",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: "2024-03-27T22:03:00Z",
    absolute_orbit: 51999,
    relative_orbit: 158,
    path: 158,
    frame: 450,
    orbit_direction: "descending",
    has_url: false,
    footprint_bbox: footprint(109.92, 29.96, 110.88, 30.96),
    file_name: "PROTOTYPE_S1A_DESC_SLC.SAFE",
  },
];

// Tiny 2x2 transparent-ish SVG data URL so GEE layer renders cleanly offline in the harness
const HARNESS_GEE_PREVIEW_DATA_URL =
  "data:image/svg+xml;utf8," +
  encodeURIComponent(
    '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#8c510a" stop-opacity="0.55"/><stop offset="50%" stop-color="#77b28c" stop-opacity="0.65"/><stop offset="100%" stop-color="#1b6b4a" stop-opacity="0.75"/></linearGradient></defs><rect width="64" height="64" fill="url(#g)"/></svg>',
  );

function readVariant(): PrototypeVariant {
  return normalizePrototypeVariant(new URLSearchParams(window.location.search).get("variant"));
}

/** Disposable DEV-only harness. It never invokes search, download, credentials or persistence APIs. */
export function GisLayerPrototypeHarness({
  dark,
  onToggleDark,
}: {
  dark: boolean;
  onToggleDark: () => void;
}) {
  const [variant, setVariantState] = useState<PrototypeVariant>(readVariant);
  const [aoi, setAoi] = useState<{
    geometry: Record<string, unknown>;
    bbox: Bbox;
    label: string;
  }>({
    geometry: AOI_GEOMETRY,
    bbox: AOI_BBOX,
    label: "鄂西三峡库区（原型夹具）",
  });
  const [selectedSceneId, setSelectedSceneId] = useState<string | null>("prototype-s1a");
  const [drawMode, setDrawMode] = useState<"rect" | "polygon" | "point">("rect");
  const [drawActive, setDrawActive] = useState(false);
  const [layerKey, setLayerKey] = useState<ManualWorkbenchProps["mapLayerKey"]>("arcgisSatellite");
  const [agentLayers, setAgentLayers] = useState<SyncedAgentMapLayer[]>([
    {
      id: "prototype-agent-session",
      sessionId: "prototype-agent-session",
      sessionTitle: "对话同步 · 升降轨筛选",
      batchId: null,
      resourceId: "science.sentinel-1.standard.v1",
      sourceLabel: "Agent 对话快照",
      aoiBbox: AOI_BBOX,
      aoiGeometry: AOI_GEOMETRY,
      aoiLabel: "对话 AOI 夹具",
      scenes: [FIXTURE_SCENES[2]],
      visible: true,
      syncedAtMs: 0,
    },
  ]);
  const [railExpanded, setRailExpanded] = useState(true);

  // Seed a realistic GEE raster layer into the real GEE store for immediate overlay inspection
  useEffect(() => {
    pushGeeMapLayer(
      {
        id: "harness-gee-ndvi",
        title: "Sentinel-2 NDVI 合成",
        datasetId: "COPERNICUS/S2_SR_HARMONIZED",
        operation: "ndvi",
        bbox: [110.05, 30.05, 110.95, 30.95],
        previewDataUrl: HARNESS_GEE_PREVIEW_DATA_URL,
        visMin: -0.2,
        visMax: 0.85,
        palette: ["#8c510a", "#d9d9a3", "#77b28c", "#1b6b4a"],
        unit: "NDVI",
      },
      false,
    );
    return () => {
      resetGeeLayerStoreForTest();
    };
  }, []);

  const setVariant = useCallback((next: PrototypeVariant) => {
    setVariantState(next);
    const url = new URL(window.location.href);
    url.searchParams.set("variant", next);
    window.history.replaceState(null, "", `${url.pathname}${url.search}`);
  }, []);

  const onReplaceAoi = useCallback(
    async (
      geometry: Record<string, unknown> | null,
      label: string,
      tuple: [number, number, number, number] | null,
    ) => {
      setAoi(
        tuple
          ? {
              geometry: geometry!,
              bbox: { west: tuple[0], south: tuple[1], east: tuple[2], north: tuple[3], crs: "EPSG:4326" },
              label,
            }
          : { geometry: geometry!, bbox: AOI_BBOX, label },
      );
    },
    [],
  );

  const props: ManualWorkbenchProps = {
    scientificMode: "sar",
    onScientificModeChange: () => {},
    onResetParams: () => {},
    availableSources: [
      {
        resource_id: "science.sentinel-1.standard.v1",
        display_name_zh: "Sentinel-1",
        family: "sar",
      } as ManualWorkbenchProps["availableSources"][number],
    ],
    activeResourceId: "science.sentinel-1.standard.v1",
    onSelectSource: () => {},
    productType: "SLC",
    onProductTypeChange: () => {},
    polarizations: ["VV+VH"],
    beamModes: ["IW"],
    workingAoi: aoi.bbox,
    workingGeometry: aoi.geometry,
    aoiLabel: aoi.label,
    onReplaceAoi,
    onImportVectorSuccess: () => {},
    startDate: "2024-03-01",
    endDate: "2024-04-30",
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
    onCancelSearch: () => {},
    cancellingSearch: false,
    frozenSearchRequest: {
      resource_id: "science.sentinel-1.standard.v1",
      aoi: aoi.geometry,
      aoi_name: aoi.label,
      time_range: null,
      filters: { dataset: "SENTINEL-1" },
      request_id: "gis-layer-prototype",
    },
    scenes: FIXTURE_SCENES,
    resultTotalCount: FIXTURE_SCENES.length,
    selectedSceneId,
    onSelectScene: setSelectedSceneId,
    checkedSceneIds: new Set(),
    onToggleCheckScene: () => {},
    onToggleCheckAll: () => {},
    onDownloadChecked: () => {},
    downloadBusy: false,
    drawMode,
    drawActive,
    onDrawModeChange: setDrawMode,
    onDrawActiveChange: setDrawActive,
    onClearLayers: () => setDrawActive(false),
    onRectDraw: () => {},
    onPolygonDraw: () => {},
    onPointDraw: () => {},
    mapLayerKey: layerKey,
    onLayerChange: setLayerKey,
    syncedAgentLayers: agentLayers,
    onToggleSyncedAgentLayer: (id) =>
      setAgentLayers((current) =>
        current.map((layer) => (layer.id === id ? { ...layer, visible: !layer.visible } : layer)),
      ),
    onRemoveSyncedAgentLayer: (id) =>
      setAgentLayers((current) => current.filter((layer) => layer.id !== id)),
    mapLayerPanel: ({ focusBounds }) => (
      <GisLayerPrototypePanel
        variant={variant}
        scenes={FIXTURE_SCENES}
        aoiBbox={aoi.bbox}
        aoiLabel={aoi.label}
        agentLayers={agentLayers}
        basemapKey={layerKey}
        onBasemapChange={setLayerKey}
        onToggleAgentLayer={(id) =>
          setAgentLayers((current) =>
            current.map((layer) =>
              layer.id === id ? { ...layer, visible: !layer.visible } : layer,
            ),
          )
        }
        onRemoveAgentLayer={(id) =>
          setAgentLayers((current) => current.filter((layer) => layer.id !== id))
        }
        onFocusBounds={focusBounds}
        onVariantChange={setVariant}
      />
    ),
  };

  return (
    <div
      className="sp-modern flex h-screen min-h-0 w-full flex-col overflow-hidden bg-sp-canvas font-sans text-sp-text"
      data-testid="gis-prototype-harness"
    >
      <DesktopTitlebar
        title="EOStage · GIS 图层面板原型"
        activeRoute="workbench"
        dark={dark}
        onToggleDark={onToggleDark}
        sidebarExpanded={railExpanded}
        onToggleSidebar={() => setRailExpanded((value) => !value)}
        aoiSummary={aoi.label}
        leadingBadge={
          <span className="inline-flex items-center gap-1 rounded-full border border-sp-warning-text/30 bg-sp-warning-bg px-2 py-0.5 text-[11px] text-sp-warning-text">
            <FlaskConical className="h-3 w-3" /> DEV 原型 · 真实 Workbench 挂载
          </span>
        }
      />
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <DesktopActivityRail
          activeRoute="workbench"
          onNavigate={() => {}}
          expanded={railExpanded}
          onToggleExpanded={() => setRailExpanded((value) => !value)}
          dark={dark}
          onToggleDark={onToggleDark}
          activeDataSourceLabel="Sentinel-1 · 原型夹具"
          accountStatus={null}
        />
        <main className="relative flex min-w-0 flex-1 flex-col overflow-hidden bg-sp-surface">
          <div className="flex h-9 shrink-0 items-center gap-2 border-b border-sp-line bg-sp-card px-3 text-xs text-sp-text-secondary">
            <span className="font-medium text-sp-text">地图工作台</span>
            <span>Sentinel-1 + GEE NDVI + 对话同步 · 零网络请求</span>
            <div className="ml-auto flex items-center gap-1" role="group" aria-label="原型变体切换">
              {(
                [
                  { id: "popover", label: "变体 A：右浮叠层栈" },
                  { id: "dock", label: "变体 B：左浮分组抽屉" },
                ] as const
              ).map((item) => (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => setVariant(item.id)}
                  aria-pressed={variant === item.id}
                  className={`rounded-sp-sm px-2.5 py-1 text-xs transition-colors cursor-pointer ${
                    variant === item.id
                      ? "bg-sp-accent-fill font-medium text-sp-accent-ink"
                      : "hover:bg-sp-hover text-sp-text-secondary"
                  }`}
                >
                  {item.label}
                </button>
              ))}
            </div>
          </div>
          <div className="min-h-0 flex-1">
            <ManualWorkbench {...props} />
          </div>
        </main>
      </div>
    </div>
  );
}
