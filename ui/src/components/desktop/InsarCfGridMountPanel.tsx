import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import {
  AlertTriangle,
  Box,
  ChevronLeft,
  ChevronRight,
  Crosshair,
  Layers,
  Loader2,
  RefreshCw,
  RotateCcw,
  Trash2,
  X,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import type { Bbox } from "@/lib/bridge";
import { FloatingMapCard, type FloatingMapCardInsets } from "./FloatingMapCard";
import {
  extractShellErrorText,
  insarTsListCfGrids,
  insarTsRenderCfGridOverlay,
  isFiniteNumber,
  type CfGridDiscoveryEntry,
  type CfGridRenderLayer,
  type InsarTsRenderCfGridOverlayResponse,
  type InsarTsSource,
} from "@/lib/insarTsBridge";
import {
  buildCfGridUnifiedLayerInput,
  chooseDefaultCfGridLayer,
  extractCfGridRenderParams,
  isCfLayerRenderable,
  makeCfGridLayerId,
  matchesCfGridIdentity,
} from "@/lib/insarCfGridLayer";
import { unifiedMapLayerStore } from "@/lib/mapLayers/unifiedMapLayerStore";
import { useUnifiedMapLayerWorkspace } from "@/lib/mapLayers/useUnifiedMapLayerStore";
import type {
  CfGridActiveTarget,
  CfGridClearMatch,
  CfGridOwnerContext,
} from "@/lib/useCfGridInspection";
import type { MapWorkspaceId, UnifiedMapLayer } from "@/lib/mapLayers/unifiedTypes";

export interface CfGridInspectSelection {
  workspaceDir: string;
  layerId: string;
  source: InsarTsSource;
  entry: CfGridDiscoveryEntry | null;
  overlay: InsarTsRenderCfGridOverlayResponse | null;
}

export interface InsarCfGridMountPanelProps {
  workspaceDir: string | null;
  mapWorkspaceId?: MapWorkspaceId;
  /** Declares which workbench owns this panel so scope resets never clear the other panel's target. */
  ownerContext?: CfGridOwnerContext;
  floating?: boolean;
  /** Optional max-height Tailwind class for the scrollable floating panel body. */
  bodyMaxHeightClass?: string;
  boundsContainerRef?: RefObject<HTMLElement | null>;
  safeInsets?: Partial<FloatingMapCardInsets>;
  insets?: FloatingMapCardInsets;
  onFocusBounds?: (bbox: Bbox) => void;
  /** Authoritative active target from the shared inspection controller. */
  activeTarget?: CfGridActiveTarget | null;
  /** Returns the monotonic shared selection-intent revision to prevent late renders hijacking selection. */
  getSelectionIntentRev?: () => number;
  onSelectInspectSource?: (selection: CfGridInspectSelection | null) => void;
  /** Qualified clear callback preventing a hidden panel from clearing another panel's target. */
  onClearInspectSourceIfMatches?: (match: CfGridClearMatch) => void;
  onOpenDrawer?: () => void;
  onClose?: () => void;
  className?: string;
}

const LAYER_OPTIONS: ReadonlyArray<{
  key: CfGridRenderLayer;
  labelKey:
    | "panels.cfGrid.layerVelocity"
    | "panels.cfGrid.layerCumDisp"
    | "panels.cfGrid.layerTempCoh"
    | "panels.cfGrid.layerDemHeight";
}> = [
  { key: "velocity", labelKey: "panels.cfGrid.layerVelocity" },
  { key: "cum_disp", labelKey: "panels.cfGrid.layerCumDisp" },
  { key: "temp_coh", labelKey: "panels.cfGrid.layerTempCoh" },
  { key: "dem_height", labelKey: "panels.cfGrid.layerDemHeight" },
];

function formatEpochDate(raw: string): string {
  const digits = raw.replace(/[^0-9]/g, "");
  return digits.length >= 8
    ? `${digits.slice(0, 4)}-${digits.slice(4, 6)}-${digits.slice(6, 8)}`
    : raw;
}

export function InsarCfGridMountPanel({
  workspaceDir,
  mapWorkspaceId = "manual",
  ownerContext = undefined,
  floating = false,
  bodyMaxHeightClass,
  boundsContainerRef,
  safeInsets,
  insets,
  onFocusBounds,
  activeTarget = undefined,
  getSelectionIntentRev,
  onSelectInspectSource,
  onClearInspectSourceIfMatches,
  onOpenDrawer,
  onClose,
  className,
}: InsarCfGridMountPanelProps) {
  const { t } = useI18n();
  const workspace = useUnifiedMapLayerWorkspace(mapWorkspaceId);

  const [entriesState, setEntriesState] = useState<{
    scopeDir: string | null;
    entries: CfGridDiscoveryEntry[];
  }>({ scopeDir: null, entries: [] });
  const entries = entriesState.entries;
  const listScopeDir = entriesState.scopeDir;
  const normalizedWorkspaceDir = workspaceDir?.trim() || null;
  const listScopeMatches = listScopeDir !== null && listScopeDir === normalizedWorkspaceDir;
  const [truncated, setTruncated] = useState(false);
  const [rejectedCount, setRejectedCount] = useState(0);
  const [loadingList, setLoadingList] = useState(false);
  const [listError, setListError] = useState<string | null>(null);

  const [activeRelPath, setActiveRelPath] = useState<string | null>(null);
  const [activeLayer, setActiveLayer] = useState<CfGridRenderLayer>("velocity");
  const [activeEpochDate, setActiveEpochDate] = useState<string | null>(null);
  const [useValidMask, setUseValidMask] = useState(true);
  const [minCoherence, setMinCoherence] = useState<number>(0);
  const [rendering, setRendering] = useState(false);
  const [renderError, setRenderError] = useState<string | null>(null);
  const [lastOverlay, setLastOverlay] = useState<InsarTsRenderCfGridOverlayResponse | null>(null);
  const [hydratedLegend, setHydratedLegend] = useState<{
    palette: string[];
    vmin: number;
    vmax: number;
    units: string;
    zeroAnchored: boolean;
  } | null>(null);

  const mountedRef = useRef(true);
  const listGenRef = useRef(0);
  const renderGenRef = useRef(0);
  const renderOpIdRef = useRef(0);
  const activeRenderOpRef = useRef<{ opId: number; layerId: string; relPath: string } | null>(null);
  const intentGenRef = useRef(0);
  const workspaceRef = useRef(workspaceDir);
  const mapWsRef = useRef(mapWorkspaceId);
  const activeRelPathRef = useRef<string | null>(null);
  const onSelectInspectSourceRef = useRef(onSelectInspectSource);
  const onClearIfMatchesRef = useRef(onClearInspectSourceIfMatches);
  const getSelectionIntentRevRef = useRef(getSelectionIntentRev);
  const lastSyncedSigRef = useRef<string | null>(null);
  const ownerContextRef = useRef(ownerContext);
  const prevScopeRef = useRef<{ workspaceDir: string | null; mapWorkspaceId: MapWorkspaceId } | null>(
    null,
  );
  const epochDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const cohDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  workspaceRef.current = workspaceDir;
  mapWsRef.current = mapWorkspaceId;
  activeRelPathRef.current = activeRelPath;
  onSelectInspectSourceRef.current = onSelectInspectSource;
  onClearIfMatchesRef.current = onClearInspectSourceIfMatches;
  getSelectionIntentRevRef.current = getSelectionIntentRev;
  ownerContextRef.current = ownerContext;

  const clearDebounceTimersOnly = useCallback(() => {
    if (epochDebounceRef.current) {
      clearTimeout(epochDebounceRef.current);
      epochDebounceRef.current = null;
    }
    if (cohDebounceRef.current) {
      clearTimeout(cohDebounceRef.current);
      cohDebounceRef.current = null;
    }
  }, []);

  const clearPendingDebounces = useCallback(() => {
    intentGenRef.current += 1;
    clearDebounceTimersOnly();
  }, [clearDebounceTimersOnly]);

  const cancelActiveRender = useCallback(() => {
    renderGenRef.current += 1;
    activeRenderOpRef.current = null;
    setRendering(false);
  }, []);

  const invalidateActiveRender = useCallback(() => {
    clearPendingDebounces();
    cancelActiveRender();
  }, [cancelActiveRender, clearPendingDebounces]);

  const buildLayerSyncSig = useCallback((layer: UnifiedMapLayer | undefined): string | null => {
    if (!layer) return null;
    const meta = extractCfGridRenderParams(layer);
    if (!meta) return null;
    const legend = layer.style.legend;
    return [
      layer.id,
      meta.cfLayer,
      meta.epochDate ?? "",
      meta.minCoherence ?? "",
      meta.useValidMask ? "1" : "0",
      meta.colormapId ?? "",
      meta.vabsOverride ?? "",
      layer.style.colormapId ?? "",
      legend?.min ?? "",
      legend?.max ?? "",
      legend?.unit ?? "",
      legend?.zeroAnchored ?? "",
      Array.isArray(legend?.palette) ? legend.palette.join(",") : "",
    ].join("::");
  }, []);

  const overlayMatchesLiveLayer = useCallback(
    (
      overlay: InsarTsRenderCfGridOverlayResponse | null | undefined,
      layer: UnifiedMapLayer | undefined,
    ): boolean => {
      if (!overlay || !layer) return false;
      const meta = extractCfGridRenderParams(layer);
      const legend = layer.style.legend;
      if (!meta || !legend) return false;
      const livePalette = Array.isArray(legend.palette) ? legend.palette.join(",") : "";
      const overlayPalette = Array.isArray(overlay.palette_hex)
        ? overlay.palette_hex.join(",")
        : "";
      return (
        overlay.layer_used === meta.cfLayer &&
        (overlay.epoch_date ?? null) === (meta.epochDate ?? null) &&
        legend.min === overlay.vmin &&
        legend.max === overlay.vmax &&
        (layer.style.colormapId ?? meta.colormapId ?? "") === overlay.colormap_id &&
        (legend.unit ?? "") === overlay.units_display &&
        Boolean(legend.zeroAnchored) === Boolean(overlay.zero_anchored) &&
        livePalette === overlayPalette
      );
    },
    [],
  );

  const hydrateLegendFromLayer = useCallback((layer: UnifiedMapLayer | undefined) => {
    const legend = layer?.style.legend;
    if (
      legend &&
      Array.isArray(legend.palette) &&
      legend.palette.length > 0 &&
      isFiniteNumber(legend.min) &&
      isFiniteNumber(legend.max)
    ) {
      setHydratedLegend({
        palette: [...legend.palette],
        vmin: legend.min,
        vmax: legend.max,
        units: legend.unit ?? "",
        zeroAnchored: Boolean(legend.zeroAnchored),
      });
    } else {
      setHydratedLegend(null);
    }
  }, []);

  // Index mounted CF-grid layers scoped strictly to the active `workspaceDir`.
  const mountedCfLayers = useMemo(() => {
    const out = new Map<string, UnifiedMapLayer>();
    const ws = workspaceDir?.trim() ?? "";
    if (!ws) return out;
    for (const id of workspace.orderedLayerIds) {
      const layer = workspace.layersById[id];
      const meta = extractCfGridRenderParams(layer);
      if (meta && layer && matchesCfGridIdentity(meta, ws, meta.cfGridRelPath)) {
        out.set(meta.cfGridRelPath, layer);
      }
    }
    return out;
  }, [workspace.layersById, workspace.orderedLayerIds, workspaceDir]);

  const activeEntry = useMemo(
    () => entries.find((e) => e.rel_path === activeRelPath) ?? null,
    [activeRelPath, entries],
  );

  // Clean unmount + cancel all pending timers and async callbacks.
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      listGenRef.current += 1;
      renderGenRef.current += 1;
      clearPendingDebounces();
    };
  }, [clearPendingDebounces]);

  // Sync strictly with unifiedMapLayerStore: external deletion clears local active state
  // and qualifies controller clear so other panel targets are never disturbed.
  useEffect(() => {
    if (!activeRelPath) return;
    if (!mountedCfLayers.has(activeRelPath)) {
      const ws = workspaceRef.current?.trim() ?? "";
      const removedRel = activeRelPath;
      if (activeRenderOpRef.current?.relPath === removedRel) {
        clearPendingDebounces();
        cancelActiveRender();
      }
      setActiveRelPath(null);
      setLastOverlay(null);
      setHydratedLegend(null);
      setRenderError(null);
      if (onClearIfMatchesRef.current) {
        onClearIfMatchesRef.current({ workspaceDir: ws || undefined, cfGridRelPath: removedRel });
      } else {
        onSelectInspectSourceRef.current?.(null);
      }
    }
  }, [activeRelPath, cancelActiveRender, clearPendingDebounces, mountedCfLayers]);

  // Keep local selection UI, applied parameters, and legend aligned with the
  // authoritative shared controller target and live store snapshot.
  useEffect(() => {
    if (activeTarget === undefined) return;
    const ws = workspaceDir?.trim() ?? "";
    if (
      activeTarget &&
      ws &&
      mountedCfLayers.has(activeTarget.cfGridRelPath) &&
      matchesCfGridIdentity(
        { workspaceDir: activeTarget.workspaceDir, cfGridRelPath: activeTarget.cfGridRelPath },
        ws,
        activeTarget.cfGridRelPath,
      )
    ) {
      const layer = mountedCfLayers.get(activeTarget.cfGridRelPath);
      const syncSig = buildLayerSyncSig(layer);
      const targetChanged = activeRelPath !== activeTarget.cfGridRelPath;
      const storeLayerChanged =
        syncSig !== null &&
        syncSig !== lastSyncedSigRef.current &&
        !epochDebounceRef.current &&
        !cohDebounceRef.current;

      if (targetChanged || storeLayerChanged) {
        lastSyncedSigRef.current = syncSig;
        if (targetChanged) {
          setActiveRelPath(activeTarget.cfGridRelPath);
        }
        const persisted = extractCfGridRenderParams(layer);
        if (persisted) {
          setActiveLayer(persisted.cfLayer);
          setActiveEpochDate(persisted.epochDate);
          setUseValidMask(persisted.useValidMask);
          setMinCoherence(persisted.minCoherence ?? 0);
        }
        if (overlayMatchesLiveLayer(activeTarget.overlay, layer)) {
          setLastOverlay(activeTarget.overlay ?? null);
          setHydratedLegend(null);
        } else {
          setLastOverlay(null);
          hydrateLegendFromLayer(layer);
        }
      }
    } else if (activeRelPath !== null && !activeRenderOpRef.current) {
      lastSyncedSigRef.current = null;
      setActiveRelPath(null);
      setLastOverlay(null);
      setHydratedLegend(null);
    }
  }, [
    activeRelPath,
    activeTarget,
    buildLayerSyncSig,
    hydrateLegendFromLayer,
    mountedCfLayers,
    overlayMatchesLiveLayer,
    workspaceDir,
  ]);

  const loadList = useCallback(async () => {
    const ws = workspaceRef.current?.trim() ?? "";
    const gen = (listGenRef.current += 1);
    setListError(null);
    if (!ws) {
      setEntriesState({ scopeDir: null, entries: [] });
      setTruncated(false);
      setRejectedCount(0);
      setLoadingList(false);
      return;
    }
    setLoadingList(true);
    try {
      const resp = await insarTsListCfGrids({ workspace_dir: ws, max_depth: 3 });
      if (!mountedRef.current || listGenRef.current !== gen || workspaceRef.current?.trim() !== ws) {
        return;
      }
      setEntriesState({ scopeDir: ws, entries: resp.entries });
      setTruncated(resp.truncated);
      setRejectedCount(resp.rejected_count);
    } catch (err) {
      if (!mountedRef.current || listGenRef.current !== gen || workspaceRef.current?.trim() !== ws) {
        return;
      }
      setEntriesState({ scopeDir: ws, entries: [] });
      setListError(t("panels.cfGrid.listErrorPrefix", { message: extractShellErrorText(err) }));
    } finally {
      if (mountedRef.current && listGenRef.current === gen) {
        setLoadingList(false);
      }
    }
  }, [t]);

  // Reset and re-scan ONLY when workspaceDir or mapWorkspaceId genuinely changes
  // (never on parent re-renders passing an inline callback).
  useEffect(() => {
    const prev = prevScopeRef.current;
    prevScopeRef.current = { workspaceDir, mapWorkspaceId };
    if (prev && (prev.workspaceDir !== workspaceDir || prev.mapWorkspaceId !== mapWorkspaceId)) {
      listGenRef.current += 1;
      clearPendingDebounces();
      cancelActiveRender();
      setEntriesState({ scopeDir: null, entries: [] });
      setTruncated(false);
      setRejectedCount(0);
      setListError(null);
      setActiveRelPath(null);
      setLastOverlay(null);
      setHydratedLegend(null);
      setRenderError(null);
      const prevWs = prev.workspaceDir?.trim();
      lastSyncedSigRef.current = null;
      if (onClearIfMatchesRef.current) {
        if (prevWs) {
          onClearIfMatchesRef.current({
            workspaceDir: prevWs,
            ownerContext: ownerContextRef.current,
          });
        }
      } else {
        onSelectInspectSourceRef.current?.(null);
      }
    }
    void loadList();
  }, [cancelActiveRender, clearPendingDebounces, loadList, mapWorkspaceId, workspaceDir]);

  const executeRenderAndMount = useCallback(
    async (params: {
      entry: CfGridDiscoveryEntry;
      layer: CfGridRenderLayer;
      epochDate: string | null;
      validMask: boolean;
      cohThreshold: number;
      colormapOverride?: string | null;
      vabsOverride?: number | null;
      targetLayerId?: string | null;
      capturedIntentGen: number;
      autoFocus?: boolean;
      isUpdate?: boolean;
    }) => {
      const ws = workspaceRef.current?.trim() ?? "";
      const targetMapWs = mapWsRef.current;
      if (!ws) return;

      const gen = (renderGenRef.current += 1);
      const opId = (renderOpIdRef.current += 1);
      const resolvedTargetId = params.targetLayerId ?? makeCfGridLayerId(ws, params.entry.rel_path);
      const expectedIntentGen = params.capturedIntentGen;
      const capturedSelectionRev = getSelectionIntentRevRef.current?.() ?? 0;
      activeRenderOpRef.current = {
        opId,
        layerId: resolvedTargetId,
        relPath: params.entry.rel_path,
      };
      setRendering(true);
      setRenderError(null);
      try {
        const useCohFilter = params.entry.available_layers.temp_coh && params.cohThreshold > 0;
        const overlay = await insarTsRenderCfGridOverlay({
          workspace_dir: ws,
          cf_grid_rel_path: params.entry.rel_path,
          layer: params.layer,
          ...(params.layer === "cum_disp" && params.epochDate
            ? { epoch_date: params.epochDate }
            : {}),
          ...(useCohFilter ? { min_coherence: params.cohThreshold } : {}),
          use_valid_mask: params.entry.available_layers.valid_mask ? params.validMask : false,
          ...(params.colormapOverride ? { colormap_override: params.colormapOverride } : {}),
          ...(isFiniteNumber(params.vabsOverride) && params.vabsOverride > 0
            ? { vabs_override: params.vabsOverride }
            : {}),
          max_dim: 512,
        });

        if (
          !mountedRef.current ||
          renderGenRef.current !== gen ||
          intentGenRef.current !== expectedIntentGen ||
          activeRenderOpRef.current?.opId !== opId ||
          workspaceRef.current?.trim() !== ws ||
          mapWsRef.current !== targetMapWs
        ) {
          return;
        }

        const layerId = resolvedTargetId;
        const existingLayer =
          unifiedMapLayerStore.getWorkspaceSnapshot(targetMapWs).layersById[layerId];
        // Never resurrect a layer deleted while an update or reattach was in flight.
        if (params.isUpdate && !existingLayer) {
          return;
        }

        const input = buildCfGridUnifiedLayerInput({
          workspaceDir: ws,
          entry: params.entry,
          overlay,
          minCoherence: useCohFilter ? params.cohThreshold : null,
          useValidMask: params.validMask,
          vabsOverride: params.vabsOverride ?? null,
          existingStyle: existingLayer
            ? { visible: existingLayer.style.visible, opacity: existingLayer.style.opacity }
            : undefined,
        });

        const canClaimSelectionAndFocus =
          (getSelectionIntentRevRef.current?.() ?? 0) === capturedSelectionRev;

        unifiedMapLayerStore.upsertLayer(
          targetMapWs,
          { ...input, id: existingLayer ? existingLayer.id : layerId },
          {
            autoZoom: Boolean(params.autoFocus) && canClaimSelectionAndFocus,
            placeOnTop: !params.isUpdate,
            preserveExistingStyle: false,
          },
        );

        const resolvedId = existingLayer ? existingLayer.id : layerId;
        const committedLayer =
          unifiedMapLayerStore.getWorkspaceSnapshot(targetMapWs).layersById[resolvedId];
        // Only update active selection & focus bounds if no newer selection intent intervened.
        if (canClaimSelectionAndFocus) {
          lastSyncedSigRef.current = buildLayerSyncSig(committedLayer);
          setActiveRelPath(params.entry.rel_path);
          setActiveLayer(overlay.layer_used);
          setActiveEpochDate(overlay.epoch_date ?? params.epochDate ?? null);
          setLastOverlay(overlay);
          setHydratedLegend(null);
          onSelectInspectSourceRef.current?.({
            workspaceDir: ws,
            layerId: resolvedId,
            source: { kind: "cf_grid", cfGridRelPath: params.entry.rel_path },
            entry: params.entry,
            overlay,
          });
          if (params.autoFocus && onFocusBounds) {
            const [west, south, east, north] = overlay.bounds_wgs84;
            onFocusBounds({ west, south, east, north, crs: "EPSG:4326" });
          }
        }
      } catch (err) {
        if (
          !mountedRef.current ||
          renderGenRef.current !== gen ||
          intentGenRef.current !== expectedIntentGen ||
          activeRenderOpRef.current?.opId !== opId
        ) {
          return;
        }
        setRenderError(
          t("panels.cfGrid.renderErrorPrefix", { message: extractShellErrorText(err) }),
        );
      } finally {
        if (activeRenderOpRef.current?.opId === opId) {
          activeRenderOpRef.current = null;
          if (mountedRef.current) {
            setRendering(false);
          }
        }
      }
    },
    [buildLayerSyncSig, onFocusBounds, t],
  );

  const handleMountOrReattach = (entry: CfGridDiscoveryEntry, isReattach: boolean) => {
    clearPendingDebounces();
    const capturedIntentGen = intentGenRef.current;
    const existing = mountedCfLayers.get(entry.rel_path);
    const persisted = extractCfGridRenderParams(existing);
    const nextLayer =
      persisted && isCfLayerRenderable(entry, persisted.cfLayer)
        ? persisted.cfLayer
        : chooseDefaultCfGridLayer(entry);
    const nextEpoch =
      persisted?.epochDate ??
      (entry.dates.length > 0 ? entry.dates[entry.dates.length - 1] : null);
    const nextMask = persisted?.useValidMask ?? true;
    const nextCoh = persisted?.minCoherence ?? 0;

    setActiveLayer(nextLayer);
    setActiveEpochDate(nextEpoch);
    setUseValidMask(nextMask);
    setMinCoherence(nextCoh);

    void executeRenderAndMount({
      entry,
      layer: nextLayer,
      epochDate: nextEpoch,
      validMask: nextMask,
      cohThreshold: nextCoh,
      colormapOverride: persisted?.colormapId ?? null,
      vabsOverride: persisted?.vabsOverride ?? null,
      targetLayerId: existing?.id ?? null,
      capturedIntentGen,
      autoFocus: !isReattach,
      isUpdate: isReattach,
    });
  };

  // Re-activate an already mounted `ready` cube without deleting or re-rendering it,
  // hydrating its legend snapshot directly from the stored layer.
  const handleSelectMounted = (entry: CfGridDiscoveryEntry, layer: UnifiedMapLayer) => {
    clearPendingDebounces();
    cancelActiveRender();
    const ws = workspaceRef.current?.trim() ?? "";
    if (!ws) return;
    const persisted = extractCfGridRenderParams(layer);
    const nextLayer =
      persisted && isCfLayerRenderable(entry, persisted.cfLayer)
        ? persisted.cfLayer
        : chooseDefaultCfGridLayer(entry);
    const nextEpoch =
      persisted?.epochDate ??
      (entry.dates.length > 0 ? entry.dates[entry.dates.length - 1] : null);
    const nextMask = persisted?.useValidMask ?? true;
    const nextCoh = persisted?.minCoherence ?? 0;

    setActiveRelPath(entry.rel_path);
    setActiveLayer(nextLayer);
    setActiveEpochDate(nextEpoch);
    setUseValidMask(nextMask);
    setMinCoherence(nextCoh);
    setRenderError(null);
    setLastOverlay(null);
    hydrateLegendFromLayer(layer);
    onSelectInspectSourceRef.current?.({
      workspaceDir: ws,
      layerId: layer.id,
      source: { kind: "cf_grid", cfGridRelPath: entry.rel_path },
      entry,
      overlay: null,
    });
    if (onFocusBounds && layer.bbox) {
      const [west, south, east, north] = layer.bbox;
      onFocusBounds({ west, south, east, north, crs: "EPSG:4326" });
    }
  };

  const handleUnmount = (relPath: string) => {
    const ws = workspaceRef.current?.trim() ?? "";
    if (!ws) return;
    const existing = mountedCfLayers.get(relPath);
    const layerId = existing?.id ?? makeCfGridLayerId(ws, relPath);
    const affectsActiveRender =
      activeRenderOpRef.current?.layerId === layerId ||
      activeRenderOpRef.current?.relPath === relPath;
    const affectsActiveSelection = activeRelPath === relPath;
    // Only cancel an in-flight render if the removed cube IS the one rendering;
    // removing a previously selected cube while a distinct new cube mounts must
    // clear debounce timers only without bumping intentGenRef.
    if (affectsActiveRender) {
      invalidateActiveRender();
    } else if (affectsActiveSelection) {
      clearDebounceTimersOnly();
    }
    unifiedMapLayerStore.removeLayer(mapWorkspaceId, layerId);
    if (affectsActiveSelection) {
      lastSyncedSigRef.current = null;
      setActiveRelPath(null);
      setLastOverlay(null);
      setHydratedLegend(null);
      setRenderError(null);
    }
    if (onClearIfMatchesRef.current) {
      onClearIfMatchesRef.current({ layerId, workspaceDir: ws, cfGridRelPath: relPath });
    } else if (affectsActiveSelection) {
      onSelectInspectSourceRef.current?.(null);
    }
  };

  const handleSwitchLayer = (layer: CfGridRenderLayer) => {
    if (!activeEntry || !isCfLayerRenderable(activeEntry, layer)) return;
    clearPendingDebounces();
    const capturedIntentGen = intentGenRef.current;
    const existing = mountedCfLayers.get(activeEntry.rel_path);
    const nextEpoch =
      layer === "cum_disp"
        ? activeEpochDate ??
          (activeEntry.dates.length > 0
            ? activeEntry.dates[activeEntry.dates.length - 1]
            : null)
        : activeEpochDate;
    setActiveLayer(layer);
    setActiveEpochDate(nextEpoch);
    void executeRenderAndMount({
      entry: activeEntry,
      layer,
      epochDate: nextEpoch,
      validMask: useValidMask,
      cohThreshold: minCoherence,
      targetLayerId: existing?.id ?? null,
      capturedIntentGen,
      autoFocus: false,
      isUpdate: true,
    });
  };

  const scheduleEpochRender = (entry: CfGridDiscoveryEntry, epochDate: string) => {
    const ws = workspaceRef.current?.trim() ?? "";
    const targetMapWs = mapWsRef.current;
    const targetRelPath = entry.rel_path;
    const existing = mountedCfLayers.get(targetRelPath);
    const persisted = extractCfGridRenderParams(existing);
    clearPendingDebounces();
    const expectedIntent = intentGenRef.current;
    setActiveEpochDate(epochDate);
    epochDebounceRef.current = setTimeout(() => {
      epochDebounceRef.current = null;
      if (
        !mountedRef.current ||
        intentGenRef.current !== expectedIntent ||
        workspaceRef.current?.trim() !== ws ||
        mapWsRef.current !== targetMapWs ||
        activeRelPathRef.current !== targetRelPath
      ) {
        return;
      }
      void executeRenderAndMount({
        entry,
        layer: "cum_disp",
        epochDate,
        validMask: useValidMask,
        cohThreshold: minCoherence,
        colormapOverride: persisted?.colormapId ?? null,
        vabsOverride: persisted?.vabsOverride ?? null,
        targetLayerId: existing?.id ?? null,
        capturedIntentGen: expectedIntent,
        autoFocus: false,
        isUpdate: true,
      });
    }, 150);
  };

  const scheduleCoherenceRender = (entry: CfGridDiscoveryEntry, nextCoh: number) => {
    const ws = workspaceRef.current?.trim() ?? "";
    const targetMapWs = mapWsRef.current;
    const targetRelPath = entry.rel_path;
    const existing = mountedCfLayers.get(targetRelPath);
    const persisted = extractCfGridRenderParams(existing);
    clearPendingDebounces();
    const expectedIntent = intentGenRef.current;
    setMinCoherence(nextCoh);
    cohDebounceRef.current = setTimeout(() => {
      cohDebounceRef.current = null;
      if (
        !mountedRef.current ||
        intentGenRef.current !== expectedIntent ||
        workspaceRef.current?.trim() !== ws ||
        mapWsRef.current !== targetMapWs ||
        activeRelPathRef.current !== targetRelPath
      ) {
        return;
      }
      void executeRenderAndMount({
        entry,
        layer: activeLayer,
        epochDate: activeEpochDate,
        validMask: useValidMask,
        cohThreshold: nextCoh,
        colormapOverride: persisted?.colormapId ?? null,
        vabsOverride: persisted?.vabsOverride ?? null,
        targetLayerId: existing?.id ?? null,
        capturedIntentGen: expectedIntent,
        autoFocus: false,
        isUpdate: true,
      });
    }, 120);
  };

  const activeEpochIdx = useMemo(() => {
    if (!activeEntry || activeEntry.dates.length === 0) return 0;
    const found = activeEpochDate ? activeEntry.dates.indexOf(activeEpochDate) : -1;
    return found >= 0 ? found : activeEntry.dates.length - 1;
  }, [activeEntry, activeEpochDate]);

  const panelBody = (
    <div className="space-y-2.5 text-xs text-sp-text">
      {!workspaceDir?.trim() ? (
        <div
          data-testid="cf-grid-no-workspace"
          className="rounded-sp-sm border border-dashed border-sp-line bg-sp-surface/50 px-3 py-3 text-sp-text-muted"
        >
          {t("panels.cfGrid.noWorkspaceHint")}
        </div>
      ) : (
        <>
          {listError && (
            <div
              role="alert"
              data-testid="cf-grid-list-error"
              className="flex items-start gap-1.5 rounded-sp-sm border border-sp-danger-strong/40 bg-sp-danger-bg px-2.5 py-2 text-sp-danger-text"
            >
              <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span>{listError}</span>
            </div>
          )}

          {loadingList && entries.length === 0 ? (
            <div className="flex items-center gap-2 py-3 text-sp-text-muted">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              <span>{t("panels.cfGrid.refreshBtn")}</span>
            </div>
          ) : entries.length === 0 ? (
            <div
              data-testid="cf-grid-empty-state"
              className="rounded-sp-sm border border-dashed border-sp-line bg-sp-surface/50 px-3 py-3 space-y-1"
            >
              <div className="font-medium text-sp-text">{t("panels.cfGrid.emptyTitle")}</div>
              <div className="text-sp-text-muted">{t("panels.cfGrid.emptyBody")}</div>
            </div>
          ) : (
            <ul data-testid="cf-grid-list" className="space-y-1.5">
              {entries.map((entry) => {
                const mountedLayer = mountedCfLayers.get(entry.rel_path);
                const isMounted = Boolean(mountedLayer);
                const needsReattach = mountedLayer?.hydrationStatus === "pending_reattach";
                const isActive = activeRelPath === entry.rel_path;
                const anyRenderable = LAYER_OPTIONS.some((o) =>
                  isCfLayerRenderable(entry, o.key),
                );
                return (
                  <li
                    key={entry.rel_path}
                    data-testid={`cf-grid-item-${entry.rel_path}`}
                    className={cn(
                      "rounded-sp-sm border px-2.5 py-2 space-y-1.5 transition-colors",
                      isActive
                        ? "border-sp-accent/60 bg-sp-accent/10"
                        : "border-sp-line bg-sp-surface/60",
                    )}
                  >
                    <div className="space-y-1">
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex min-w-0 flex-1 items-center gap-1.5">
                          <span className="truncate font-semibold text-sp-text">
                            {entry.display_name}
                          </span>
                          {isMounted && !needsReattach && (
                            <span className="shrink-0 whitespace-nowrap rounded-sp-sm border border-sp-success-text/30 bg-sp-success-bg px-1.5 py-0.5 text-xs font-medium text-sp-success-text">
                              {t("panels.cfGrid.mountedBadge")}
                            </span>
                          )}
                          {needsReattach && (
                            <span className="shrink-0 whitespace-nowrap rounded-sp-sm border border-sp-warning-text/40 bg-sp-warning-bg px-1.5 py-0.5 text-xs font-medium text-sp-warning-text">
                              {t("panels.cfGrid.pendingReattachBadge")}
                            </span>
                          )}
                          {!entry.compatible && (
                            <span
                              title={entry.warning_code ?? undefined}
                              className="shrink-0 whitespace-nowrap rounded-sp-sm border border-sp-danger-strong/40 bg-sp-danger-bg px-1.5 py-0.5 text-xs font-medium text-sp-danger-text"
                            >
                              {t("panels.cfGrid.incompatibleBadge")}
                            </span>
                          )}
                        </div>
                        <div className="flex shrink-0 items-center gap-1">
                          {isMounted && mountedLayer ? (
                            <>
                              {needsReattach ? (
                                <button
                                  type="button"
                                  data-testid={`cf-grid-reattach-${entry.rel_path}`}
                                  disabled={rendering || !anyRenderable || !listScopeMatches}
                                  onClick={() => handleMountOrReattach(entry, true)}
                                  className="eo-settings-btn-secondary h-7 px-2 text-xs whitespace-nowrap"
                                >
                                  {t("panels.cfGrid.reattachBtn")}
                                </button>
                              ) : (
                                !isActive && (
                                  <button
                                    type="button"
                                    data-testid={`cf-grid-select-${entry.rel_path}`}
                                    disabled={!listScopeMatches}
                                    onClick={() => handleSelectMounted(entry, mountedLayer)}
                                    className="eo-settings-btn-secondary h-7 px-2 text-xs whitespace-nowrap inline-flex items-center gap-1 disabled:opacity-45"
                                  >
                                    <Crosshair className="h-3 w-3 shrink-0" />
                                    <span>{t("panels.cfGrid.selectBtn")}</span>
                                  </button>
                                )
                              )}
                              <button
                                type="button"
                                data-testid={`cf-grid-unmount-${entry.rel_path}`}
                                onClick={() => handleUnmount(entry.rel_path)}
                                aria-label={t("panels.cfGrid.unmountBtn")}
                                title={t("panels.cfGrid.unmountBtn")}
                                className="eo-settings-btn-secondary h-7 px-2 text-xs whitespace-nowrap inline-flex items-center gap-1"
                              >
                                <Trash2 className="h-3 w-3 shrink-0" />
                                <span>{t("panels.cfGrid.unmountBtn")}</span>
                              </button>
                            </>
                          ) : (
                            <button
                              type="button"
                              data-testid={`cf-grid-mount-${entry.rel_path}`}
                              disabled={rendering || !anyRenderable || !listScopeMatches}
                              onClick={() => handleMountOrReattach(entry, false)}
                              className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap disabled:opacity-45 inline-flex items-center gap-1"
                            >
                              <Layers className="h-3 w-3 shrink-0" />
                              <span>{t("panels.cfGrid.mountBtn")}</span>
                            </button>
                          )}
                        </div>
                      </div>
                      <div
                        data-testid={`cf-grid-meta-${entry.rel_path}`}
                        title={[
                          t("panels.cfGrid.metaShape", {
                            rows: String(entry.grid_shape[0]),
                            cols: String(entry.grid_shape[1]),
                          }),
                          t("panels.cfGrid.metaEpochs", { count: String(entry.n_epochs) }),
                          ...(entry.crs_epsg != null
                            ? [t("panels.cfGrid.metaCrs", { epsg: String(entry.crs_epsg) })]
                            : []),
                          t("panels.cfGrid.metaOrbit", { orbit: entry.orbit_direction }),
                        ].join(" · ")}
                        className="flex items-center gap-1.5 whitespace-nowrap overflow-hidden text-ellipsis font-mono text-xs tabular-nums text-sp-text-muted"
                      >
                        <span className="truncate">
                          {[
                            t("panels.cfGrid.metaShape", {
                              rows: String(entry.grid_shape[0]),
                              cols: String(entry.grid_shape[1]),
                            }),
                            t("panels.cfGrid.metaEpochs", { count: String(entry.n_epochs) }),
                            ...(entry.crs_epsg != null
                              ? [t("panels.cfGrid.metaCrs", { epsg: String(entry.crs_epsg) })]
                              : []),
                            t("panels.cfGrid.metaOrbit", { orbit: entry.orbit_direction }),
                          ].join(" · ")}
                        </span>
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}

          {(truncated || rejectedCount > 0) && (
            <div className="flex flex-wrap gap-x-3 gap-y-1 text-xs text-sp-text-muted">
              {truncated && (
                <span>
                  {t("panels.cfGrid.truncatedNote", { count: String(entries.length) })}
                </span>
              )}
              {rejectedCount > 0 && (
                <span>
                  {t("panels.cfGrid.rejectedNote", { count: String(rejectedCount) })}
                </span>
              )}
            </div>
          )}

          {renderError && (
            <div
              role="alert"
              data-testid="cf-grid-render-error"
              className="flex items-start gap-1.5 rounded-sp-sm border border-sp-danger-strong/40 bg-sp-danger-bg px-2.5 py-2 text-sp-danger-text"
            >
              <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span>{renderError}</span>
            </div>
          )}

          {activeEntry && (
            <div
              data-testid="cf-grid-active-controls"
              className="space-y-2 border-t border-sp-line pt-2.5"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div role="tablist" className="eo-segmented-track">
                  {LAYER_OPTIONS.map((opt) => {
                    const available = isCfLayerRenderable(activeEntry, opt.key);
                    const selected = activeLayer === opt.key;
                    return (
                      <button
                        key={opt.key}
                        type="button"
                        role="tab"
                        aria-selected={selected}
                        data-active={selected}
                        data-testid={`cf-grid-layer-${opt.key}`}
                        disabled={!available || rendering}
                        title={available ? undefined : t("panels.cfGrid.layerUnavailable")}
                        onClick={() => handleSwitchLayer(opt.key)}
                        className="eo-segmented-pill whitespace-nowrap disabled:opacity-40"
                      >
                        {t(opt.labelKey)}
                      </button>
                    );
                  })}
                </div>
                {rendering && <Loader2 className="h-3.5 w-3.5 animate-spin text-sp-text-muted" />}
              </div>

              {activeLayer === "cum_disp" && activeEntry.dates.length > 0 && (
                <div
                  data-testid="cf-grid-epoch-scrubber"
                  className="flex items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1.5"
                >
                  <button
                    type="button"
                    data-testid="cf-grid-epoch-prev"
                    aria-label={t("panels.cfGrid.epochPrev")}
                    disabled={activeEpochIdx <= 0}
                    onClick={() => {
                      const prevDate = activeEntry.dates[Math.max(0, activeEpochIdx - 1)];
                      scheduleEpochRender(activeEntry, prevDate);
                    }}
                    className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm hover:bg-sp-hover disabled:opacity-35 cursor-pointer"
                  >
                    <ChevronLeft className="h-3.5 w-3.5" />
                  </button>
                  <input
                    type="range"
                    data-testid="cf-grid-epoch-slider"
                    aria-label={t("panels.cfGrid.epochLabel")}
                    min={0}
                    max={Math.max(0, activeEntry.dates.length - 1)}
                    value={activeEpochIdx}
                    onChange={(e) => {
                      const idx = Number.parseInt(e.target.value, 10);
                      const nextDate = activeEntry.dates[idx];
                      if (nextDate) scheduleEpochRender(activeEntry, nextDate);
                    }}
                    className="sp-range-slider min-w-0 flex-1"
                  />
                  <button
                    type="button"
                    data-testid="cf-grid-epoch-next"
                    aria-label={t("panels.cfGrid.epochNext")}
                    disabled={activeEpochIdx >= activeEntry.dates.length - 1}
                    onClick={() => {
                      const nextDate =
                        activeEntry.dates[
                          Math.min(activeEntry.dates.length - 1, activeEpochIdx + 1)
                        ];
                      scheduleEpochRender(activeEntry, nextDate);
                    }}
                    className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm hover:bg-sp-hover disabled:opacity-35 cursor-pointer"
                  >
                    <ChevronRight className="h-3.5 w-3.5" />
                  </button>
                  <span
                    data-testid="cf-grid-epoch-value"
                    className="w-[82px] shrink-0 text-right font-mono text-xs tabular-nums text-sp-text"
                  >
                    {formatEpochDate(activeEntry.dates[activeEpochIdx] ?? "")}
                  </span>
                </div>
              )}

              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-3">
                  {activeEntry.available_layers.valid_mask && (
                    <label className="inline-flex cursor-pointer items-center gap-1.5 text-xs text-sp-text-secondary">
                      <input
                        type="checkbox"
                        data-testid="cf-grid-valid-mask-toggle"
                        checked={useValidMask}
                        onChange={(e) => {
                          const next = e.target.checked;
                          clearPendingDebounces();
                          const capturedIntentGen = intentGenRef.current;
                          const existing = mountedCfLayers.get(activeEntry.rel_path);
                          const persisted = extractCfGridRenderParams(existing);
                          setUseValidMask(next);
                          void executeRenderAndMount({
                            entry: activeEntry,
                            layer: activeLayer,
                            epochDate: activeEpochDate,
                            validMask: next,
                            cohThreshold: minCoherence,
                            colormapOverride: persisted?.colormapId ?? null,
                            vabsOverride: persisted?.vabsOverride ?? null,
                            targetLayerId: existing?.id ?? null,
                            capturedIntentGen,
                            autoFocus: false,
                            isUpdate: true,
                          });
                        }}
                      />
                      <span>{t("panels.cfGrid.validMaskToggle")}</span>
                    </label>
                  )}

                  {activeEntry.available_layers.temp_coh && (
                    <label className="inline-flex items-center gap-1.5 text-xs text-sp-text-secondary">
                      <span>{t("panels.cfGrid.minCoherenceLabel")}</span>
                      <input
                        type="range"
                        data-testid="cf-grid-min-coh-slider"
                        min="0"
                        max="0.95"
                        step="0.05"
                        value={minCoherence}
                        onChange={(e) => {
                          const next = Number.parseFloat(e.target.value);
                          scheduleCoherenceRender(activeEntry, next);
                        }}
                        className="sp-range-slider w-20"
                      />
                      <span className="w-8 font-mono text-xs tabular-nums text-sp-text">
                        {minCoherence.toFixed(2)}
                      </span>
                    </label>
                  )}
                </div>

                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    data-testid="cf-grid-reset-stretch-btn"
                    disabled={rendering}
                    onClick={() => {
                      clearPendingDebounces();
                      const capturedIntentGen = intentGenRef.current;
                      const existing = mountedCfLayers.get(activeEntry.rel_path);
                      setMinCoherence(0);
                      setUseValidMask(true);
                      void executeRenderAndMount({
                        entry: activeEntry,
                        layer: activeLayer,
                        epochDate: activeEpochDate,
                        validMask: true,
                        cohThreshold: 0,
                        vabsOverride: null,
                        targetLayerId: existing?.id ?? null,
                        capturedIntentGen,
                        autoFocus: false,
                        isUpdate: true,
                      });
                    }}
                    className="eo-settings-btn-secondary h-6 px-2 text-xs inline-flex items-center gap-1"
                  >
                    <RotateCcw className="h-3 w-3 shrink-0" />
                    <span>{t("panels.cfGrid.resetStretchBtn")}</span>
                  </button>
                  {onOpenDrawer && (
                    <button
                      type="button"
                      data-testid="cf-grid-open-drawer-btn"
                      onClick={() => {
                        const ws = workspaceRef.current?.trim() ?? "";
                        const fallbackLayer = mountedCfLayers.get(activeEntry.rel_path);
                        const liveLayer = fallbackLayer
                          ? unifiedMapLayerStore.getWorkspaceSnapshot(mapWsRef.current).layersById[
                              fallbackLayer.id
                            ] ?? fallbackLayer
                          : undefined;
                        if (ws && liveLayer) {
                          const overlayMatchesLive = overlayMatchesLiveLayer(
                            lastOverlay,
                            liveLayer,
                          );
                          onSelectInspectSourceRef.current?.({
                            workspaceDir: ws,
                            layerId: liveLayer.id,
                            source: { kind: "cf_grid", cfGridRelPath: activeEntry.rel_path },
                            entry: activeEntry,
                            overlay: overlayMatchesLive ? lastOverlay : null,
                          });
                        }
                        onOpenDrawer();
                      }}
                      className="eo-settings-btn-secondary h-6 px-2 text-xs"
                    >
                      {t("panels.cfGrid.openDrawerBtn")}
                    </button>
                  )}
                </div>
              </div>

              {(() => {
                const displayLegend = lastOverlay
                  ? {
                      palette: lastOverlay.palette_hex,
                      vmin: lastOverlay.vmin,
                      vmax: lastOverlay.vmax,
                      units: lastOverlay.units_display,
                      zeroAnchored: lastOverlay.zero_anchored,
                    }
                  : hydratedLegend;
                if (!displayLegend) return null;
                return (
                  <div data-testid="cf-grid-legend" className="space-y-1">
                    <div
                      className="h-2.5 w-full rounded-sp-sm border border-sp-line"
                      style={{
                        background: `linear-gradient(to right, ${displayLegend.palette.join(", ")})`,
                      }}
                    />
                    <div className="flex items-center justify-between font-mono text-xs tabular-nums text-sp-text-muted">
                      <span>{displayLegend.vmin.toFixed(2)}</span>
                      <span>
                        {displayLegend.zeroAnchored ? "0.00 · " : ""}
                        {displayLegend.units}
                      </span>
                      <span>{displayLegend.vmax.toFixed(2)}</span>
                    </div>
                  </div>
                );
              })()}

              <p data-testid="cf-grid-inspect-hint" className="text-xs leading-snug text-sp-text-muted">
                {t("panels.cfGrid.clickMapToInspect")}
              </p>
            </div>
          )}
        </>
      )}
    </div>
  );

  if (floating) {
    return (
      <FloatingMapCard
        testId="cf-grid-mount-dock"
        cardTestId="cf-grid-mount-panel"
        defaultAnchor="top-right"
        insets={insets}
        safeInsets={safeInsets}
        boundsContainerRef={boundsContainerRef}
        ariaLabel={t("panels.cfGrid.panelTitle")}
        className={cn(
          "w-[min(404px,calc(100%-24px))] max-h-[calc(100%-24px)] flex flex-col",
          className,
        )}
        expandedClassName="max-h-full"
        headerLeading={
          <div className="flex items-center gap-1.5 min-w-0">
            <Box className="h-3.5 w-3.5 shrink-0 text-sp-accent" />
            <span className="truncate text-xs font-semibold text-sp-text">
              {t("panels.cfGrid.panelTitle")}
            </span>
          </div>
        }
        headerActions={
          <div className="flex items-center gap-1">
            <button
              type="button"
              data-testid="cf-grid-refresh-btn"
              disabled={loadingList}
              onClick={() => void loadList()}
              aria-label={t("panels.cfGrid.refreshBtn")}
              className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
            >
              <RefreshCw className={cn("h-3 w-3", loadingList && "animate-spin")} />
            </button>
            {onClose && (
              <button
                type="button"
                data-testid="cf-grid-close-btn"
                onClick={onClose}
                aria-label={t("shell.pluginsPage.closeBtn")}
                className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>
        }
      >
        <div
          className={cn(
            "p-2.5 pb-3 min-h-0 flex-1 overflow-y-auto",
            bodyMaxHeightClass,
          )}
        >
          {panelBody}
        </div>
      </FloatingMapCard>
    );
  }

  return (
    <section
      data-testid="cf-grid-mount-panel"
      aria-label={t("panels.cfGrid.panelTitle")}
      className={cn("rounded-sp-md border border-sp-line bg-sp-card p-3 space-y-2.5", className)}
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 min-w-0">
          <Box className="h-3.5 w-3.5 shrink-0 text-sp-accent" />
          <h3 className="truncate text-xs font-semibold text-sp-text">
            {t("panels.cfGrid.panelTitle")}
          </h3>
        </div>
        <div className="flex items-center gap-1">
          <button
            type="button"
            data-testid="cf-grid-refresh-btn"
            disabled={loadingList}
            onClick={() => void loadList()}
            className="eo-settings-btn-secondary h-6 px-2 text-xs inline-flex items-center gap-1"
          >
            <RefreshCw className={cn("h-3 w-3", loadingList && "animate-spin")} />
            <span>{t("panels.cfGrid.refreshBtn")}</span>
          </button>
          {onClose && (
            <button
              type="button"
              data-testid="cf-grid-close-btn"
              onClick={onClose}
              aria-label={t("shell.pluginsPage.closeBtn")}
              className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
      </div>
      {panelBody}
    </section>
  );
}
