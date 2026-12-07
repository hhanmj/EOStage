import { useEffect, useId, useMemo, useReducer, useState, useSyncExternalStore } from "react";
import { Layers3 } from "lucide-react";
import type { Bbox, SceneRow } from "@/lib/bridge";
import type { LocalPmTilesInfo } from "@/lib/desktopShellBridge";
import {
  clearUnpinnedGeeMapLayers,
  getGeeLayerStoreSnapshot,
  removeGeeMapLayer,
  setGeeSwipeState,
  subscribeGeeLayerStore,
  updateGeeMapLayer,
  zoomToGeeBbox,
} from "@/lib/geeCloudSuiteClient";
import type {
  GeodataRasterOverlaySpec,
  MapLayerKey,
  SyncedAgentMapLayer,
} from "@/components/WorkbenchMap";
import type { PinnedMapPreviewEntry } from "@/hooks/useWorkbenchMapPreview";
import { cn } from "@/lib/utils";
import {
  buildPrototypeLayers,
  initialPrototypeLayerState,
  prototypeLayerReducer,
  prototypeSwipePatch,
  type PrototypeLayer,
  type PrototypeVariant,
} from "./model";
import { VariantPopoverPanel } from "./VariantPopoverPanel";
import { VariantDockPanel } from "./VariantDockPanel";

export interface GisLayerPrototypePanelProps {
  variant: PrototypeVariant;
  scenes: SceneRow[];
  aoiBbox: Bbox | null;
  aoiLabel: string;
  agentLayers: readonly SyncedAgentMapLayer[];
  pinnedPreviews?: readonly PinnedMapPreviewEntry[];
  mapPreviewEnabled?: boolean;
  geodataRasterOverlay?: GeodataRasterOverlaySpec | null;
  localPmTiles?: LocalPmTilesInfo | null;
  basemapKey?: MapLayerKey;
  onBasemapChange?: (key: MapLayerKey) => void;
  tiandituToken?: string;
  onToggleAgentLayer?: (id: string) => void;
  onRemoveAgentLayer?: (id: string) => void;
  onToggleMapPreview?: () => void;
  onClearPinnedPreviews?: () => void;
  onFocusBounds: (bbox: Bbox) => void;
  onClose?: () => void;
  onVariantChange: (variant: PrototypeVariant) => void;
  defaultOpen?: boolean;
}

const STOP_MAP_EVENTS: Record<string, (event: React.SyntheticEvent) => void> = {
  onPointerDown: (event) => event.stopPropagation(),
  onPointerUp: (event) => event.stopPropagation(),
  onMouseDown: (event) => event.stopPropagation(),
  onMouseUp: (event) => event.stopPropagation(),
  onClick: (event) => event.stopPropagation(),
  onDoubleClick: (event) => event.stopPropagation(),
  onWheel: (event) => event.stopPropagation(),
};

export function GisLayerPrototypePanel(props: GisLayerPrototypePanelProps) {
  const panelId = useId();
  const [open, setOpen] = useState(props.defaultOpen ?? true);
  const [placeLabelsEnabled, setPlaceLabelsEnabled] = useState(true);
  const [terrainEnabled, setTerrainEnabled] = useState(true);

  const geeSnapshot = useSyncExternalStore(
    subscribeGeeLayerStore,
    getGeeLayerStoreSnapshot,
    getGeeLayerStoreSnapshot,
  );

  const realLayers = useMemo(
    () =>
      buildPrototypeLayers({
        scenes: props.scenes,
        aoiBbox: props.aoiBbox,
        aoiLabel: props.aoiLabel,
        agentLayers: props.agentLayers,
        geeLayers: geeSnapshot.layers,
        pinnedPreviews: props.pinnedPreviews,
        mapPreviewEnabled: props.mapPreviewEnabled,
        geodataRasterOverlay: props.geodataRasterOverlay,
        localPmTiles: props.localPmTiles,
      }),
    [
      props.scenes,
      props.aoiBbox,
      props.aoiLabel,
      props.agentLayers,
      geeSnapshot.layers,
      props.pinnedPreviews,
      props.mapPreviewEnabled,
      props.geodataRasterOverlay,
      props.localPmTiles,
    ],
  );

  const [state, dispatch] = useReducer(prototypeLayerReducer, realLayers, (initialLayers) => ({
    ...initialPrototypeLayerState,
    layers: initialLayers,
    selectedId: initialLayers[0]?.id ?? null,
  }));

  useEffect(() => {
    dispatch({ type: "sync-real", layers: realLayers });
  }, [realLayers]);

  // Esc closes the floating panel without interfering with inputs
  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable)
      ) {
        return;
      }
      setOpen(false);
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [open]);

  const visibleCount = state.layers.filter((layer) => layer.visible).length;
  const ephemeralUnpinnedCount = state.layers.filter(
    (layer) => layer.persistence === "ephemeral" && !layer.pinned,
  ).length;
  const basemapKey: MapLayerKey = props.basemapKey ?? "arcgisSatellite";

  const handleToggleVisible = (layer: PrototypeLayer) => {
    const nextVisible = !layer.visible;
    dispatch({ type: "visibility", id: layer.id, visible: nextVisible });
    if (layer.geeLayerId) updateGeeMapLayer(layer.geeLayerId, { visible: nextVisible });
    if (layer.agentLayerId) props.onToggleAgentLayer?.(layer.agentLayerId);
    if (layer.previewSceneId) props.onToggleMapPreview?.();
  };

  const handleChangeOpacity = (layer: PrototypeLayer, opacity: number) => {
    dispatch({ type: "opacity", id: layer.id, opacity });
    if (layer.geeLayerId) updateGeeMapLayer(layer.geeLayerId, { opacity });
  };

  const handleTogglePin = (layer: PrototypeLayer) => {
    const nextPinned = !layer.pinned;
    dispatch({ type: "pin", id: layer.id, pinned: nextPinned });
    if (layer.geeLayerId) updateGeeMapLayer(layer.geeLayerId, { pinned: nextPinned });
  };

  const handleRemove = (layer: PrototypeLayer) => {
    dispatch({ type: "remove", id: layer.id });
    if (layer.geeLayerId) removeGeeMapLayer(layer.geeLayerId);
    if (layer.agentLayerId) props.onRemoveAgentLayer?.(layer.agentLayerId);
    if (layer.previewSceneId) props.onClearPinnedPreviews?.();
  };

  const handleClearEphemeral = () => {
    dispatch({ type: "clear-ephemeral" });
    clearUnpinnedGeeMapLayers();
    if ((props.pinnedPreviews?.length ?? 0) > 0) {
      props.onClearPinnedPreviews?.();
    }
  };

  const handleFocus = (layer: PrototypeLayer) => {
    if (!layer.bbox) {
      dispatch({ type: "notice", notice: `「${layer.title}」暂无空间范围` });
      return;
    }
    props.onFocusBounds(layer.bbox);
    if (layer.geeLayerId) {
      zoomToGeeBbox([layer.bbox.west, layer.bbox.south, layer.bbox.east, layer.bbox.north]);
    }
    dispatch({ type: "notice", notice: `已缩放到「${layer.title}」` });
  };

  const handleAssignSwipe = (side: "left" | "right", id: string | null) => {
    const action =
      side === "left" ? ({ type: "swipe-left", id } as const) : ({ type: "swipe-right", id } as const);
    const nextState = prototypeLayerReducer(state, action);
    dispatch(action);
    const geePatch = prototypeSwipePatch(nextState);
    if (geePatch) setGeeSwipeState(geePatch);
  };

  const handleSwipePosition = (position: number) => {
    const action = { type: "swipe-position", position } as const;
    const nextState = prototypeLayerReducer(state, action);
    dispatch(action);
    const geePatch = prototypeSwipePatch(nextState);
    if (geePatch) setGeeSwipeState(geePatch);
  };

  const handleClearSwipe = () => {
    dispatch({ type: "swipe-clear" });
    setGeeSwipeState({ enabled: false, leftLayerId: null, rightLayerId: null, positionPct: 50 });
  };

  const handleBasemapChange = (key: MapLayerKey) => {
    props.onBasemapChange?.(key);
    dispatch({ type: "notice", notice: `底图已切换为 ${key}` });
  };

  const handleTogglePlaceLabels = () => {
    setPlaceLabelsEnabled((prev) => {
      const next = !prev;
      dispatch({ type: "notice", notice: next ? "已开启天地图地名注记" : "已关闭天地图地名注记" });
      return next;
    });
  };

  const handleToggleTerrain = () => {
    setTerrainEnabled((prev) => {
      const next = !prev;
      dispatch({ type: "notice", notice: next ? "已开启 3D 球面地形" : "已关闭 3D 球面地形" });
      return next;
    });
  };

  if (!open) {
    return (
      <div
        data-testid="gis-layer-prototype"
        data-variant={props.variant}
        data-collapsed="true"
        {...STOP_MAP_EVENTS}
        className={cn(
          "pointer-events-auto absolute z-[840]",
          props.variant === "popover" ? "right-3 top-12" : "left-3 top-3",
        )}
      >
        <button
          type="button"
          onClick={() => setOpen(true)}
          aria-label="打开图层面板"
          className="inline-flex h-8 items-center gap-1.5 rounded-sp-md border border-sp-line bg-sp-surface/95 px-2.5 text-xs font-medium text-sp-text shadow-overlay backdrop-blur-md hover:bg-sp-hover cursor-pointer"
        >
          <Layers3 className="h-3.5 w-3.5 text-sp-accent" />
          <span>图层</span>
          <span className="rounded-full bg-sp-card px-1.5 py-0.5 text-[10px] tabular-nums text-sp-text-muted">
            {visibleCount}
          </span>
        </button>
      </div>
    );
  }

  const sharedViewProps = {
    panelId,
    variant: props.variant,
    state,
    visibleCount,
    ephemeralUnpinnedCount,
    basemapKey,
    onBasemapChange: handleBasemapChange,
    placeLabelsEnabled,
    onTogglePlaceLabels: handleTogglePlaceLabels,
    terrainEnabled,
    onToggleTerrain: handleToggleTerrain,
    hasTiandituToken: Boolean(props.tiandituToken?.trim()),
    onCollapse: () => {
      setOpen(false);
      props.onClose?.();
    },
    onVariantChange: props.onVariantChange,
    onSelect: (id: string) => dispatch({ type: "select", id }),
    onExpand: (id: string | null) => dispatch({ type: "expand", id }),
    onToggleVisible: handleToggleVisible,
    onChangeOpacity: handleChangeOpacity,
    onTogglePin: handleTogglePin,
    onMove: (id: string, direction: -1 | 1) => dispatch({ type: "move", id, direction }),
    onReorder: (fromId: string, toId: string) => dispatch({ type: "reorder", fromId, toId }),
    onFocus: handleFocus,
    onRemove: handleRemove,
    onClearEphemeral: handleClearEphemeral,
    onRetryLayer: (id: string) => dispatch({ type: "retry-layer", id }),
    onAssignSwipe: handleAssignSwipe,
    onSwipePosition: handleSwipePosition,
    onClearSwipe: handleClearSwipe,
    onAddMock: () => dispatch({ type: "add-mock" }),
    stopMapEvents: STOP_MAP_EVENTS,
  };

  return props.variant === "dock" ? (
    <VariantDockPanel {...sharedViewProps} />
  ) : (
    <VariantPopoverPanel {...sharedViewProps} />
  );
}
