import type { Bbox, SceneRow } from "@/lib/bridge";
import type { GeeMapLayerItem, GeeSwipeState } from "@/lib/geeCloudSuiteClient";
import type { LocalPmTilesInfo } from "@/lib/desktopShellBridge";
import type {
  GeodataRasterOverlaySpec,
  MapLayerKey,
  SyncedAgentMapLayer,
} from "@/components/WorkbenchMap";
import type { PinnedMapPreviewEntry } from "@/hooks/useWorkbenchMapPreview";

export type PrototypeVariant = "popover" | "dock";
export type LayerGroup = "overlay" | "vector";
export type LayerPersistence = "system" | "ephemeral" | "persistent";
export type LayerOrigin =
  | "workbench"
  | "aoi"
  | "preview"
  | "geodata"
  | "local"
  | "agent"
  | "gee"
  | "mock";
export type LayerKind =
  | "scene_footprint"
  | "aoi"
  | "preview"
  | "dem_geodata"
  | "local_artifact"
  | "agent_synced"
  | "gee_raster"
  | "gee_vector";

export interface BasemapOption {
  key: MapLayerKey;
  label: string;
  shortLabel: string;
  requiresToken?: boolean;
  globeSupported: boolean;
}

export const PROTOTYPE_BASEMAP_OPTIONS: readonly BasemapOption[] = [
  { key: "arcgisSatellite", label: "ArcGIS 卫星影像", shortLabel: "影像", globeSupported: true },
  { key: "cartoLight", label: "Carto 浅色底图", shortLabel: "浅色", globeSupported: true },
  { key: "cartoDark", label: "Carto 暗色底图", shortLabel: "暗色", globeSupported: true },
  { key: "osm", label: "OpenStreetMap 街道", shortLabel: "街道", globeSupported: true },
  { key: "eoxSentinel2", label: "EOX Sentinel-2 无云", shortLabel: "S2", globeSupported: true },
  { key: "tiandituSatellite", label: "天地图影像", shortLabel: "天地图", requiresToken: true, globeSupported: true },
];

export function normalizePrototypeVariant(raw: string | null | undefined): PrototypeVariant {
  if (!raw) return "popover";
  const value = raw.trim().toLowerCase();
  if (value === "dock" || value === "drawer" || value === "b") return "dock";
  return "popover";
}

export interface PrototypeLayer {
  id: string;
  title: string;
  subtitle: string;
  kind: LayerKind;
  group: LayerGroup;
  origin: LayerOrigin;
  persistence: LayerPersistence;
  visible: boolean;
  opacity: number;
  pinned: boolean;
  removable: boolean;
  reorderable: boolean;
  swipeEligible: boolean;
  status: "ready" | "loading" | "error";
  errorMessage?: string;
  capabilities: { flat: boolean; globe: boolean };
  bbox: Bbox | null;
  legend: { label: string; color: string }[];
  continuousLegend?: { min: number; max: number; unit?: string; palette: string[] };
  scenes?: SceneRow[];
  agentLayerId?: string;
  geeLayerId?: string;
  previewSceneId?: string;
}

export interface PrototypeLayerState {
  layers: PrototypeLayer[];
  expandedId: string | null;
  selectedId: string | null;
  leftId: string | null;
  rightId: string | null;
  swipeEnabled: boolean;
  swipePosition: number;
  notice: string;
  removedIds: string[];
}

export type PrototypeLayerAction =
  | { type: "sync-real"; layers: PrototypeLayer[] }
  | { type: "hydrate"; layers: PrototypeLayer[] }
  | { type: "expand"; id: string | null }
  | { type: "select"; id: string }
  | { type: "visibility"; id: string; visible: boolean }
  | { type: "opacity"; id: string; opacity: number }
  | { type: "pin"; id: string; pinned: boolean }
  | { type: "move"; id: string; direction: -1 | 1 }
  | { type: "reorder"; fromId: string; toId: string }
  | { type: "remove"; id: string }
  | { type: "clear-ephemeral" }
  | { type: "retry-layer"; id: string }
  | { type: "swipe-left"; id: string | null }
  | { type: "swipe-right"; id: string | null }
  | { type: "swipe-enabled"; enabled: boolean }
  | { type: "swipe-position"; position: number }
  | { type: "swipe-clear" }
  | { type: "notice"; notice: string }
  | { type: "add-mock" };

export const initialPrototypeLayerState: PrototypeLayerState = {
  layers: [],
  expandedId: null,
  selectedId: null,
  leftId: null,
  rightId: null,
  swipeEnabled: false,
  swipePosition: 50,
  notice: "",
  removedIds: [],
};

function tupleToBbox(tuple: [number, number, number, number] | null | undefined): Bbox | null {
  if (!tuple || tuple.length !== 4) return null;
  return { west: tuple[0], south: tuple[1], east: tuple[2], north: tuple[3], crs: "EPSG:4326" };
}

function scenesEnvelopeBbox(scenes: readonly SceneRow[]): Bbox | null {
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;
  for (const scene of scenes) {
    const b = scene.footprint_bbox;
    if (!b) continue;
    if (b.west < west) west = b.west;
    if (b.south < south) south = b.south;
    if (b.east > east) east = b.east;
    if (b.north > north) north = b.north;
  }
  if (!Number.isFinite(west) || !Number.isFinite(east) || west >= east || south >= north) {
    return null;
  }
  return { west, south, east, north, crs: "EPSG:4326" };
}

export function buildPrototypeLayers(input: {
  scenes: SceneRow[];
  aoiBbox: Bbox | null;
  aoiLabel: string;
  agentLayers: readonly SyncedAgentMapLayer[];
  geeLayers: readonly GeeMapLayerItem[];
  pinnedPreviews?: readonly PinnedMapPreviewEntry[];
  mapPreviewEnabled?: boolean;
  geodataRasterOverlay?: GeodataRasterOverlaySpec | null;
  localPmTiles?: LocalPmTilesInfo | null;
}): PrototypeLayer[] {
  const layers: PrototypeLayer[] = [];

  // 1. System top anchor: AOI
  if (input.aoiBbox) {
    layers.push({
      id: "aoi",
      title: input.aoiLabel || "当前工作区 AOI",
      subtitle: "系统层 · 工作区空间边界",
      kind: "aoi",
      group: "vector",
      origin: "aoi",
      persistence: "system",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      bbox: input.aoiBbox,
      legend: [{ label: "AOI 边界", color: "#eab308" }],
    });
  }

  // 2. Real GEE store layers (top-down order from store)
  for (const gee of input.geeLayers) {
    const isVector = Boolean(gee.vectorGeoJson && !gee.tileUrlTemplate && !gee.previewDataUrl);
    const hasRenderable = Boolean(gee.tileUrlTemplate || gee.previewDataUrl || gee.vectorGeoJson);
    const palette = gee.palette.length ? gee.palette : ["#1d4ed8", "#10b981", "#f59e0b"];
    layers.push({
      id: `gee:${gee.id}`,
      title: gee.title,
      subtitle: `GEE 分析 · ${gee.datasetId}`,
      kind: isVector ? "gee_vector" : "gee_raster",
      group: isVector ? "vector" : "overlay",
      origin: "gee",
      persistence: "ephemeral",
      visible: gee.visible,
      opacity: gee.opacity,
      pinned: gee.pinned,
      removable: true,
      reorderable: true,
      swipeEligible: !isVector && hasRenderable,
      status: "ready",
      capabilities: { flat: hasRenderable, globe: hasRenderable },
      bbox: tupleToBbox(gee.bbox),
      legend: palette.slice(0, 5).map((color, i) => ({
        label: gee.unit ? `${gee.unit} ${i + 1}` : `色阶 ${i + 1}`,
        color,
      })),
      continuousLegend: !isVector
        ? {
            min: gee.visMin,
            max: gee.visMax,
            unit: gee.unit,
            palette,
          }
        : undefined,
      geeLayerId: gee.id,
    });
  }

  // 3. Real Quicklook / Tile Pinned Previews
  const previews = input.pinnedPreviews ?? [];
  for (const preview of previews) {
    layers.push({
      id: `preview:${preview.sceneId}`,
      title: `快视预览 · ${preview.productKey || preview.sceneId}`,
      subtitle: `临时预览 · ${preview.sceneId}`,
      kind: "preview",
      group: "overlay",
      origin: "preview",
      persistence: "ephemeral",
      visible: input.mapPreviewEnabled ?? true,
      opacity: 1,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      bbox: preview.bbox ?? null,
      legend: [{ label: "快视影像", color: "#0284c7" }],
      previewSceneId: preview.sceneId,
    });
  }

  // 4. Real DEM / Geodata raster overlay
  if (input.geodataRasterOverlay) {
    layers.push({
      id: "geodata:active",
      title: input.geodataRasterOverlay.label || "DEM / Geodata 栅格",
      subtitle: "本地高程/栅格叠加",
      kind: "dem_geodata",
      group: "overlay",
      origin: "geodata",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.88,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      bbox: input.geodataRasterOverlay.bbox ?? null,
      legend: [
        { label: "低值", color: "#2563eb" },
        { label: "中值", color: "#22c55e" },
        { label: "高值", color: "#f97316" },
      ],
      continuousLegend: {
        min: 0,
        max: 1,
        unit: "高程/数值",
        palette: ["#1e3a8a", "#22c55e", "#eab308", "#ea580c"],
      },
    });
  }

  // 5. Real Local PMTiles artifact
  if (input.localPmTiles) {
    layers.push({
      id: `local:pmtiles:${input.localPmTiles.name || "archive"}`,
      title: input.localPmTiles.name || "本地 PMTiles 成果",
      subtitle: "持久本地成果 · PMTiles",
      kind: "local_artifact",
      group: "overlay",
      origin: "local",
      persistence: "persistent",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: false },
      bbox: tupleToBbox(input.localPmTiles.bounds ?? null),
      legend: [{ label: "本地瓦片", color: "#0d9488" }],
    });
  }

  // 6. Real Agent Synced Footprint Layers (persistent, pinned)
  for (const agent of input.agentLayers) {
    layers.push({
      id: `agent:${agent.id}`,
      title: agent.sessionTitle,
      subtitle: `对话同步 · ${agent.sourceLabel} · ${agent.scenes.length} 景`,
      kind: "agent_synced",
      group: "vector",
      origin: "agent",
      persistence: "persistent",
      visible: agent.visible,
      opacity: 1,
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      bbox: agent.aoiBbox ?? scenesEnvelopeBbox(agent.scenes),
      legend: [{ label: "对话同步足迹", color: "#8b5cf6" }],
      scenes: agent.scenes,
      agentLayerId: agent.id,
    });
  }

  // 7. System Search Footprints
  if (input.scenes.length > 0) {
    layers.push({
      id: "workbench-footprints",
      title: "工作台检索足迹",
      subtitle: `系统层 · ${input.scenes.length} 景`,
      kind: "scene_footprint",
      group: "vector",
      origin: "workbench",
      persistence: "system",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      bbox: scenesEnvelopeBbox(input.scenes) ?? input.aoiBbox,
      legend: [
        { label: "升轨", color: "#2563eb" },
        { label: "降轨", color: "#d97706" },
      ],
      scenes: input.scenes,
    });
  }

  return layers;
}

export const MOCK_PROTOTYPE_LAYERS: PrototypeLayer[] = [
  {
    id: "mock:ndvi",
    title: "NDVI 植被指数（示例）",
    subtitle: "DEV Mock · GEE 栅格连续色带",
    kind: "gee_raster",
    group: "overlay",
    origin: "mock",
    persistence: "ephemeral",
    visible: true,
    opacity: 0.82,
    pinned: false,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    status: "ready",
    capabilities: { flat: true, globe: true },
    bbox: { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" },
    legend: [
      { label: "低植被", color: "#d9d9a3" },
      { label: "中植被", color: "#77b28c" },
      { label: "高植被", color: "#1b6b4a" },
    ],
    continuousLegend: {
      min: -0.2,
      max: 0.85,
      unit: "NDVI",
      palette: ["#8c510a", "#d9d9a3", "#77b28c", "#1b6b4a"],
    },
  },
  {
    id: "mock:swipe-before",
    title: "Sentinel-2 前期合成（示例）",
    subtitle: "DEV Mock · 卷帘左侧候选",
    kind: "preview",
    group: "overlay",
    origin: "mock",
    persistence: "ephemeral",
    visible: true,
    opacity: 0.88,
    pinned: false,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    status: "ready",
    capabilities: { flat: true, globe: false },
    bbox: { west: 110.1, south: 30.1, east: 110.9, north: 30.9, crs: "EPSG:4326" },
    legend: [{ label: "2024-03 前期", color: "#3b82f6" }],
  },
  {
    id: "mock:tile-error",
    title: "失败瓦片层（错误态示例）",
    subtitle: "DEV Mock · 演示 status=error 保留与重试",
    kind: "dem_geodata",
    group: "overlay",
    origin: "mock",
    persistence: "ephemeral",
    visible: true,
    opacity: 0.88,
    pinned: false,
    removable: true,
    reorderable: true,
    swipeEligible: false,
    status: "error",
    errorMessage: "瓦片服务超时（HTTP 504），可重试或移除",
    capabilities: { flat: true, globe: true },
    bbox: { west: 110.1, south: 30.1, east: 110.9, north: 30.9, crs: "EPSG:4326" },
    legend: [{ label: "加载失败", color: "#ef4444" }],
  },
];

function cleanupSelectionAndSwipe(
  state: PrototypeLayerState,
  nextLayers: PrototypeLayer[],
): PrototypeLayerState {
  const validIds = new Set(nextLayers.map((l) => l.id));
  const leftId = state.leftId && validIds.has(state.leftId) ? state.leftId : null;
  const rightId = state.rightId && validIds.has(state.rightId) ? state.rightId : null;
  const selectedId =
    state.selectedId && validIds.has(state.selectedId)
      ? state.selectedId
      : (nextLayers[0]?.id ?? null);
  const expandedId = state.expandedId && validIds.has(state.expandedId) ? state.expandedId : null;
  return {
    ...state,
    layers: nextLayers,
    selectedId,
    expandedId,
    leftId,
    rightId,
    swipeEnabled: Boolean(state.swipeEnabled && leftId && rightId && leftId !== rightId),
  };
}

export function prototypeLayerReducer(
  state: PrototypeLayerState,
  action: PrototypeLayerAction,
): PrototypeLayerState {
  switch (action.type) {
    case "hydrate": {
      return cleanupSelectionAndSwipe(state, action.layers);
    }
    case "sync-real": {
      const removed = new Set(state.removedIds);
      const existingById = new Map(state.layers.map((l) => [l.id, l]));
      const incomingById = new Map(
        action.layers.filter((l) => !removed.has(l.id)).map((l) => [l.id, l]),
      );

      // Keep user's current order for existing layers (including mocks), updating authoritative fields.
      const merged: PrototypeLayer[] = [];
      const seen = new Set<string>();
      for (const existing of state.layers) {
        if (existing.origin === "mock") {
          merged.push(existing);
          seen.add(existing.id);
          continue;
        }
        const fresh = incomingById.get(existing.id);
        if (!fresh) continue;
        merged.push({
          ...fresh,
          // Preserve prototype-local opacity/pin/visibility when not authoritatively controlled
          visible:
            fresh.origin === "gee" || fresh.origin === "agent" || fresh.origin === "preview"
              ? fresh.visible
              : existing.visible,
          opacity: fresh.origin === "gee" ? fresh.opacity : existing.opacity,
          pinned: fresh.origin === "gee" ? fresh.pinned : existing.pinned,
        });
        seen.add(existing.id);
      }

      // Append any newly arrived real layers that weren't in state yet
      for (const fresh of incomingById.values()) {
        if (!seen.has(fresh.id) && !existingById.has(fresh.id)) {
          merged.push(fresh);
        }
      }

      return cleanupSelectionAndSwipe(state, merged);
    }
    case "expand":
      return { ...state, expandedId: action.id, selectedId: action.id ?? state.selectedId };
    case "select":
      return { ...state, selectedId: action.id };
    case "visibility":
      return {
        ...state,
        layers: state.layers.map((layer) =>
          layer.id === action.id ? { ...layer, visible: action.visible } : layer,
        ),
      };
    case "opacity": {
      const clamped = Math.max(0, Math.min(1, action.opacity));
      return {
        ...state,
        layers: state.layers.map((layer) =>
          layer.id === action.id ? { ...layer, opacity: clamped } : layer,
        ),
      };
    }
    case "pin": {
      // Pin is strictly clear-protection ("防清理锁") and never reorders the list.
      const target = state.layers.find((l) => l.id === action.id);
      if (!target || target.persistence !== "ephemeral") return state;
      return {
        ...state,
        layers: state.layers.map((layer) =>
          layer.id === action.id ? { ...layer, pinned: action.pinned } : layer,
        ),
        notice: action.pinned
          ? `已固定「${target.title}」（清空临时图层时保留）`
          : `已取消固定「${target.title}」`,
      };
    }
    case "move": {
      const index = state.layers.findIndex((layer) => layer.id === action.id);
      const target = index + action.direction;
      if (index < 0 || target < 0 || target >= state.layers.length) return state;
      if (!state.layers[index].reorderable || !state.layers[target].reorderable) return state;
      const layers = [...state.layers];
      [layers[index], layers[target]] = [layers[target], layers[index]];
      return { ...state, layers, notice: `已调整「${state.layers[index].title}」叠放顺序` };
    }
    case "reorder": {
      if (action.fromId === action.toId) return state;
      const fromIdx = state.layers.findIndex((l) => l.id === action.fromId);
      const toIdx = state.layers.findIndex((l) => l.id === action.toId);
      if (fromIdx < 0 || toIdx < 0) return state;
      if (!state.layers[fromIdx].reorderable || !state.layers[toIdx].reorderable) return state;
      const layers = [...state.layers];
      const [moved] = layers.splice(fromIdx, 1);
      layers.splice(toIdx, 0, moved);
      return { ...state, layers, notice: `已拖拽移动「${moved.title}」` };
    }
    case "remove": {
      const target = state.layers.find((l) => l.id === action.id);
      if (!target || !target.removable) return state;
      const nextLayers = state.layers.filter((layer) => layer.id !== action.id);
      return {
        ...cleanupSelectionAndSwipe(state, nextLayers),
        removedIds: [...new Set([...state.removedIds, action.id])],
        notice: `已移除「${target.title}」`,
      };
    }
    case "clear-ephemeral": {
      const cleared = state.layers.filter(
        (layer) => layer.persistence === "ephemeral" && !layer.pinned,
      );
      if (cleared.length === 0) {
        return { ...state, notice: "没有可清空的未固定临时图层" };
      }
      const clearedIds = new Set(cleared.map((l) => l.id));
      const nextLayers = state.layers.filter((l) => !clearedIds.has(l.id));
      return {
        ...cleanupSelectionAndSwipe(state, nextLayers),
        removedIds: [...new Set([...state.removedIds, ...clearedIds])],
        notice: `已清空 ${cleared.length} 个未固定临时图层（系统/持久/已固定图层保留）`,
      };
    }
    case "retry-layer": {
      const target = state.layers.find((l) => l.id === action.id);
      if (!target) return state;
      return {
        ...state,
        layers: state.layers.map((layer) =>
          layer.id === action.id
            ? { ...layer, status: "ready", errorMessage: undefined, swipeEligible: true }
            : layer,
        ),
        notice: `已重试加载「${target.title}」`,
      };
    }
    case "swipe-left": {
      const nextLeft = action.id || null;
      const nextRight = nextLeft && nextLeft === state.rightId ? null : state.rightId;
      const enabled = Boolean(nextLeft && nextRight && nextLeft !== nextRight);
      const title = nextLeft ? state.layers.find((l) => l.id === nextLeft)?.title ?? nextLeft : null;
      return {
        ...state,
        leftId: nextLeft,
        rightId: nextRight,
        swipeEnabled: enabled,
        notice: title ? `卷帘左侧已设为：${title}` : "已清除卷帘左侧",
      };
    }
    case "swipe-right": {
      const nextRight = action.id || null;
      const nextLeft = nextRight && nextRight === state.leftId ? null : state.leftId;
      const enabled = Boolean(nextLeft && nextRight && nextLeft !== nextRight);
      const title = nextRight ? state.layers.find((l) => l.id === nextRight)?.title ?? nextRight : null;
      return {
        ...state,
        leftId: nextLeft,
        rightId: nextRight,
        swipeEnabled: enabled,
        notice: title ? `卷帘右侧已设为：${title}` : "已清除卷帘右侧",
      };
    }
    case "swipe-enabled":
      return {
        ...state,
        swipeEnabled:
          action.enabled && Boolean(state.leftId && state.rightId && state.leftId !== state.rightId),
      };
    case "swipe-position":
      return { ...state, swipePosition: Math.max(2, Math.min(98, action.position)) };
    case "swipe-clear":
      return {
        ...state,
        leftId: null,
        rightId: null,
        swipeEnabled: false,
        swipePosition: 50,
        notice: "已清除卷帘对比",
      };
    case "notice":
      return { ...state, notice: action.notice };
    case "add-mock": {
      const additions = MOCK_PROTOTYPE_LAYERS.filter(
        (mock) => !state.layers.some((layer) => layer.id === mock.id),
      );
      if (additions.length === 0) {
        return { ...state, notice: "示例叠加图层已全部加入" };
      }
      // Insert mock overlays right after AOI (index 1) so they appear naturally in the overlay stack
      const aoiIndex = state.layers.findIndex((l) => l.id === "aoi");
      const nextLayers = [...state.layers];
      nextLayers.splice(aoiIndex >= 0 ? aoiIndex + 1 : 0, 0, ...additions);
      return {
        ...cleanupSelectionAndSwipe(state, nextLayers),
        selectedId: additions[0].id,
        notice: `已加入 ${additions.length} 个示例叠加图层（含错误态与卷帘候选）`,
      };
    }
  }
}

export function prototypeSwipePatch(state: PrototypeLayerState): Partial<GeeSwipeState> | null {
  if (state.leftId?.startsWith("gee:") || state.rightId?.startsWith("gee:")) {
    return {
      enabled:
        state.swipeEnabled &&
        Boolean(state.leftId && state.rightId && state.leftId !== state.rightId),
      positionPct: state.swipePosition,
      leftLayerId: state.leftId?.replace(/^gee:/, "") ?? null,
      rightLayerId: state.rightId?.replace(/^gee:/, "") ?? null,
    };
  }
  return null;
}
