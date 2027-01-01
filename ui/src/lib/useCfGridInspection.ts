/**
 * Shared CF-1.8 `.nc` cube inspection controller hook owning pixel query,
 * fit model, step date, compare reference, pinned series, two-click transect
 * picking, explicit click-mode arbitration, source-context scope ownership,
 * strict generation/identity interlocks, and single-owner one-shot reload
 * auto-reattach for `pending_reattach` layers in `unifiedMapLayerStore`.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  extractShellErrorText,
  insarTsQueryPoint,
  insarTsRenderCfGridOverlay,
  isFiniteNumber,
  normalizeYyyyMmDd,
  type CfGridDiscoveryEntry,
  type InsarTsFitModel,
  type InsarTsRenderCfGridOverlayResponse,
  type InsarTsSource,
} from "./insarTsBridge";
import {
  buildCfGridUnifiedLayerInput,
  extractCfGridRenderParams,
  matchesCfGridIdentity,
  normalizeCfWorkspaceDir,
} from "./insarCfGridLayer";
import { unifiedMapLayerStore } from "./mapLayers/unifiedMapLayerStore";
import { useUnifiedMapLayerWorkspace } from "./mapLayers/useUnifiedMapLayerStore";
import type { MapWorkspaceId } from "./mapLayers/unifiedTypes";
import type { PinnedPixelSeriesInput } from "./insarMintpyPlot";
import type { MintpyPixelData } from "@/components/desktop/InsarMintpyResultPanel";
import type { InsarTimeSeriesReferencePixel } from "@/components/desktop/InsarTimeSeriesDrawer";
import type { TransectEndpoint } from "@/components/desktop/InsarProfileTransectPanel";

export type CfGridOwnerContext = "map" | "insar";

export interface CfGridActiveTarget {
  workspaceDir: string;
  cfGridRelPath: string;
  layerId: string;
  ownerContext?: CfGridOwnerContext;
  displayName?: string;
  entry?: CfGridDiscoveryEntry | null;
  overlay?: InsarTsRenderCfGridOverlayResponse | null;
}

export interface CfGridClearMatch {
  layerId?: string;
  workspaceDir?: string;
  cfGridRelPath?: string;
  ownerContext?: CfGridOwnerContext;
}

export interface UseCfGridInspectionOptions {
  mapWorkspaceId: MapWorkspaceId;
  /** Legacy alias for `currentMapWorkspaceDir` when a single workspace scope applies. */
  currentWorkspaceDir?: string | null;
  /** Active Map Workbench workspace identity (invalidates targets owned by `"map"`). */
  currentMapWorkspaceDir?: string | null;
  /** Active InSAR Module 05 workspace identity (invalidates targets owned by `"insar"`). */
  currentInsarWorkspaceDir?: string | null;
  authorizedWorkspaceDirs?: readonly string[];
}

export type CfGridInspectionController = ReturnType<typeof useCfGridInspection>;

function sameRefPixel(
  a: InsarTimeSeriesReferencePixel | null,
  b: InsarTimeSeriesReferencePixel | null,
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.lat === b.lat && a.lon === b.lon;
}

function buildPendingParamsSignature(params: {
  workspaceDir: string;
  cfGridRelPath: string;
  cfLayer: string;
  epochDate: string | null;
  minCoherence: number | null;
  useValidMask: boolean;
  colormapId: string;
  vabsOverride: number | null;
}): string {
  return [
    params.workspaceDir,
    params.cfGridRelPath,
    params.cfLayer,
    params.epochDate ?? "",
    params.minCoherence ?? "",
    params.useValidMask ? "1" : "0",
    params.colormapId,
    params.vabsOverride ?? "",
  ].join("::");
}

export function useCfGridInspection(options: UseCfGridInspectionOptions) {
  const {
    mapWorkspaceId,
    currentWorkspaceDir,
    currentMapWorkspaceDir,
    currentInsarWorkspaceDir,
    authorizedWorkspaceDirs,
  } = options;
  const effectiveMapWorkspaceDir =
    currentMapWorkspaceDir !== undefined ? currentMapWorkspaceDir : currentWorkspaceDir;
  const workspace = useUnifiedMapLayerWorkspace(mapWorkspaceId);

  const [activeTarget, setActiveTarget] = useState<CfGridActiveTarget | null>(null);
  const [inspectActive, setInspectActive] = useState(false);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [pixelData, setPixelData] = useState<MintpyPixelData | null>(null);
  const [lastPickedLatLon, setLastPickedLatLon] = useState<{ lat: number; lon: number } | null>(
    null,
  );
  const [fitModel, setFitModel] = useState<InsarTsFitModel>("linear");
  const [appliedFitModel, setAppliedFitModel] = useState<InsarTsFitModel>("linear");
  const [stepDate, setStepDate] = useState("");
  const [appliedStepDate, setAppliedStepDate] = useState<string | null>(null);
  const [referencePixel, setReferencePixel] = useState<InsarTimeSeriesReferencePixel | null>(null);
  const [appliedCompareRef, setAppliedCompareRef] =
    useState<InsarTimeSeriesReferencePixel | null>(null);
  const [pinnedPoints, setPinnedPoints] = useState<PinnedPixelSeriesInput[]>([]);
  const [transectStart, setTransectStart] = useState<TransectEndpoint | null>(null);
  const [transectEnd, setTransectEnd] = useState<TransectEndpoint | null>(null);
  const [pickingTransectEndpoint, setPickingTransectEndpoint] = useState<"start" | "end" | null>(
    null,
  );
  const [pointLoading, setPointLoading] = useState(false);
  const [pointError, setPointError] = useState<string | null>(null);

  const mountedRef = useRef(true);
  const pointGenRef = useRef(0);
  const selectionIntentRevRef = useRef(0);
  const activeTargetRef = useRef<CfGridActiveTarget | null>(null);
  const lastPickedRef = useRef<{ lat: number; lon: number } | null>(null);
  const appliedFitRef = useRef<InsarTsFitModel>("linear");
  const appliedStepRef = useRef<string | null>(null);
  const appliedCompareRefObj = useRef<InsarTimeSeriesReferencePixel | null>(null);
  const hasAnyStateRef = useRef(false);
  const prevMapWorkspaceRef = useRef<string | null>(
    effectiveMapWorkspaceDir ? normalizeCfWorkspaceDir(effectiveMapWorkspaceDir) : null,
  );
  const prevInsarWorkspaceRef = useRef<string | null>(
    currentInsarWorkspaceDir ? normalizeCfWorkspaceDir(currentInsarWorkspaceDir) : null,
  );
  const attemptedReattachKeysRef = useRef<Set<string>>(new Set());
  const allowedWorkspaceDirsRef = useRef<Set<string>>(new Set());

  const allowedWorkspaceDirs = useMemo(() => {
    const out = new Set<string>();
    for (const raw of authorizedWorkspaceDirs ?? []) {
      const norm = normalizeCfWorkspaceDir(raw);
      if (norm) out.add(norm);
    }
    return out;
  }, [authorizedWorkspaceDirs]);

  activeTargetRef.current = activeTarget;
  lastPickedRef.current = lastPickedLatLon;
  appliedFitRef.current = appliedFitModel;
  appliedStepRef.current = appliedStepDate;
  appliedCompareRefObj.current = appliedCompareRef;
  allowedWorkspaceDirsRef.current = allowedWorkspaceDirs;
  hasAnyStateRef.current = Boolean(
    activeTarget ||
      inspectActive ||
      drawerOpen ||
      pixelData ||
      lastPickedLatLon ||
      referencePixel ||
      pinnedPoints.length > 0 ||
      transectStart ||
      transectEnd ||
      pickingTransectEndpoint ||
      pointLoading ||
      pointError,
  );

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      pointGenRef.current += 1;
    };
  }, []);

  const resetInspectionState = useCallback(() => {
    pointGenRef.current += 1;
    setPixelData(null);
    setLastPickedLatLon(null);
    setFitModel("linear");
    setAppliedFitModel("linear");
    setStepDate("");
    setAppliedStepDate(null);
    setReferencePixel(null);
    setAppliedCompareRef(null);
    setPinnedPoints([]);
    setTransectStart(null);
    setTransectEnd(null);
    setPickingTransectEndpoint(null);
    setPointLoading(false);
    setPointError(null);
  }, []);

  const getSelectionIntentRev = useCallback(() => selectionIntentRevRef.current, []);

  const clearTargetNow = useCallback(() => {
    selectionIntentRevRef.current += 1;
    resetInspectionState();
    setActiveTarget(null);
    setDrawerOpen(false);
    setInspectActive(false);
  }, [resetInspectionState]);

  const clearTargetIfMatches = useCallback(
    (match: CfGridClearMatch) => {
      const cur = activeTargetRef.current;
      if (!cur) return;
      if (match.ownerContext && (cur.ownerContext ?? "map") !== match.ownerContext) {
        return;
      }
      if (match.layerId && cur.layerId !== match.layerId) {
        return;
      }
      if (match.workspaceDir && !match.cfGridRelPath) {
        if (normalizeCfWorkspaceDir(cur.workspaceDir) !== normalizeCfWorkspaceDir(match.workspaceDir)) {
          return;
        }
      } else if (match.workspaceDir && match.cfGridRelPath) {
        if (
          !matchesCfGridIdentity(
            { workspaceDir: cur.workspaceDir, cfGridRelPath: cur.cfGridRelPath },
            match.workspaceDir,
            match.cfGridRelPath,
          )
        ) {
          return;
        }
      } else if (match.cfGridRelPath && cur.cfGridRelPath !== match.cfGridRelPath) {
        return;
      }
      clearTargetNow();
    },
    [clearTargetNow],
  );

  const openDrawer = useCallback(() => {
    if (!activeTargetRef.current) return;
    selectionIntentRevRef.current += 1;
    setInspectActive(true);
    setDrawerOpen(true);
  }, []);

  const closeInspection = useCallback(() => {
    selectionIntentRevRef.current += 1;
    setDrawerOpen(false);
    setPickingTransectEndpoint(null);
    setInspectActive(false);
  }, []);

  const selectTarget = useCallback(
    (next: CfGridActiveTarget | null, selectOptions?: { passiveRefresh?: boolean }) => {
      const prev = activeTargetRef.current;
      // Strict idempotency: clearing an already-empty target performs zero state updates.
      if (!next) {
        if (!prev && !hasAnyStateRef.current) return;
        clearTargetNow();
        return;
      }
      if (!selectOptions?.passiveRefresh) {
        selectionIntentRevRef.current += 1;
      }
      const sameIdentity = Boolean(
        prev &&
          prev.layerId === next.layerId &&
          matchesCfGridIdentity(
            { workspaceDir: prev.workspaceDir, cfGridRelPath: prev.cfGridRelPath },
            next.workspaceDir,
            next.cfGridRelPath,
          ),
      );
      if (sameIdentity) {
        setInspectActive(true);
        // Only update metadata object when display/owner/entry/overlay actually changed.
        if (
          prev?.ownerContext !== next.ownerContext ||
          prev?.displayName !== next.displayName ||
          prev?.entry !== next.entry ||
          prev?.overlay !== next.overlay
        ) {
          setActiveTarget(next);
        }
        return;
      }
      resetInspectionState();
      setActiveTarget(next);
      setInspectActive(true);
    },
    [clearTargetNow, resetInspectionState],
  );

  // Reset active inspection when the Map Workbench workspace changes (for `"map"`-owned targets).
  useEffect(() => {
    if (effectiveMapWorkspaceDir === undefined) return;
    const norm = effectiveMapWorkspaceDir ? normalizeCfWorkspaceDir(effectiveMapWorkspaceDir) : null;
    if (prevMapWorkspaceRef.current === norm) return;
    prevMapWorkspaceRef.current = norm;
    const curTarget = activeTargetRef.current;
    if (
      curTarget &&
      (curTarget.ownerContext ?? "map") === "map" &&
      (!norm || normalizeCfWorkspaceDir(curTarget.workspaceDir) !== norm)
    ) {
      clearTargetNow();
    }
  }, [clearTargetNow, effectiveMapWorkspaceDir]);

  // Reset active inspection when the InSAR Module 05 workspace changes (for `"insar"`-owned targets),
  // even when the Module 05 inline panel is closed.
  useEffect(() => {
    if (currentInsarWorkspaceDir === undefined) return;
    const norm = currentInsarWorkspaceDir ? normalizeCfWorkspaceDir(currentInsarWorkspaceDir) : null;
    if (prevInsarWorkspaceRef.current === norm) return;
    prevInsarWorkspaceRef.current = norm;
    const curTarget = activeTargetRef.current;
    if (
      curTarget &&
      curTarget.ownerContext === "insar" &&
      (!norm || normalizeCfWorkspaceDir(curTarget.workspaceDir) !== norm)
    ) {
      clearTargetNow();
    }
  }, [clearTargetNow, currentInsarWorkspaceDir]);

  // Invalidate active target if its workspace directory is removed from the authorized roster.
  useEffect(() => {
    if (authorizedWorkspaceDirs === undefined) return;
    const curTarget = activeTargetRef.current;
    if (!curTarget) return;
    const normTargetWs = normalizeCfWorkspaceDir(curTarget.workspaceDir);
    if (!allowedWorkspaceDirs.has(normTargetWs)) {
      clearTargetNow();
    }
  }, [allowedWorkspaceDirs, authorizedWorkspaceDirs, clearTargetNow]);

  // Sync with unifiedMapLayerStore: if the active layer is deleted externally
  // or its workspace metadata no longer matches, clear all CF inspection state.
  useEffect(() => {
    if (!activeTarget) return;
    const liveLayer = workspace.layersById[activeTarget.layerId];
    const params = extractCfGridRenderParams(liveLayer);
    const validMatch =
      Boolean(liveLayer) &&
      Boolean(params) &&
      matchesCfGridIdentity(params, activeTarget.workspaceDir, activeTarget.cfGridRelPath);
    if (!validMatch) {
      clearTargetNow();
    }
  }, [activeTarget, clearTargetNow, workspace.layersById]);

  // Single-owner idempotent reload recovery for `pending_reattach` CF-grid layers.
  useEffect(() => {
    if (allowedWorkspaceDirs.size === 0) return;

    for (const id of workspace.orderedLayerIds) {
      const layer = workspace.layersById[id];
      if (!layer || layer.hydrationStatus !== "pending_reattach") continue;
      const params = extractCfGridRenderParams(layer);
      if (!params) continue;
      const paramsSig = buildPendingParamsSignature(params);
      // Key strictly on layer lifetime (`createdAt`) + render params (never `updatedAt`).
      const attemptKey = `${layer.id}::${layer.createdAt}::${paramsSig}`;
      if (attemptedReattachKeysRef.current.has(attemptKey)) continue;
      if (!allowedWorkspaceDirs.has(params.workspaceDir)) continue;

      attemptedReattachKeysRef.current.add(attemptKey);
      const snapshot = {
        layerId: layer.id,
        createdAt: layer.createdAt,
        workspaceDir: params.workspaceDir,
        cfGridRelPath: params.cfGridRelPath,
        cfLayer: params.cfLayer,
        epochDate: params.epochDate,
        displayName: params.displayName,
        minCoherence: params.minCoherence,
        useValidMask: params.useValidMask,
        colormapId: params.colormapId,
        vabsOverride: params.vabsOverride,
      };
      void insarTsRenderCfGridOverlay({
        workspace_dir: snapshot.workspaceDir,
        cf_grid_rel_path: snapshot.cfGridRelPath,
        layer: snapshot.cfLayer,
        ...(snapshot.cfLayer === "cum_disp" && snapshot.epochDate
          ? { epoch_date: snapshot.epochDate }
          : {}),
        ...(snapshot.minCoherence != null && snapshot.minCoherence > 0
          ? { min_coherence: snapshot.minCoherence }
          : {}),
        use_valid_mask: snapshot.useValidMask,
        ...(snapshot.colormapId ? { colormap_override: snapshot.colormapId } : {}),
        ...(snapshot.vabsOverride != null && snapshot.vabsOverride > 0
          ? { vabs_override: snapshot.vabsOverride }
          : {}),
        max_dim: 512,
      })
        .then((overlay) => {
          if (!mountedRef.current) return;
          if (!allowedWorkspaceDirsRef.current.has(snapshot.workspaceDir)) return;
          const liveLayer =
            unifiedMapLayerStore.getWorkspaceSnapshot(mapWorkspaceId).layersById[
              snapshot.layerId
            ];
          // Commit only if the exact same pending layer instance + ALL render params still match.
          if (
            !liveLayer ||
            liveLayer.hydrationStatus !== "pending_reattach" ||
            liveLayer.createdAt !== snapshot.createdAt
          ) {
            return;
          }
          const liveParams = extractCfGridRenderParams(liveLayer);
          if (
            !liveParams ||
            liveParams.workspaceDir !== snapshot.workspaceDir ||
            liveParams.cfGridRelPath !== snapshot.cfGridRelPath ||
            liveParams.cfLayer !== snapshot.cfLayer ||
            (liveParams.epochDate ?? null) !== (snapshot.epochDate ?? null) ||
            (liveParams.minCoherence ?? null) !== (snapshot.minCoherence ?? null) ||
            liveParams.useValidMask !== snapshot.useValidMask ||
            liveParams.colormapId !== snapshot.colormapId ||
            (liveParams.vabsOverride ?? null) !== (snapshot.vabsOverride ?? null)
          ) {
            return;
          }
          const input = buildCfGridUnifiedLayerInput({
            workspaceDir: snapshot.workspaceDir,
            entry: { rel_path: snapshot.cfGridRelPath, display_name: snapshot.displayName },
            overlay,
            minCoherence: snapshot.minCoherence,
            useValidMask: snapshot.useValidMask,
            vabsOverride: snapshot.vabsOverride,
            existingStyle: {
              visible: liveLayer.style.visible,
              opacity: liveLayer.style.opacity,
            },
          });
          // Preserve the live layer ID so legacy R1 layers update cleanly in place.
          unifiedMapLayerStore.upsertLayer(
            mapWorkspaceId,
            { ...input, id: liveLayer.id },
            { autoZoom: false, placeOnTop: false, preserveExistingStyle: false },
          );
        })
        .catch(() => {
          // Leave layer in `pending_reattach` for explicit manual Re-render or Remove.
        });
    }
  }, [allowedWorkspaceDirs, mapWorkspaceId, workspace.layersById, workspace.orderedLayerIds]);

  const queryPoint = useCallback(
    async (
      lat: number,
      lon: number,
      overrides?: {
        fitModel?: InsarTsFitModel;
        stepDate?: string;
        referencePixel?: InsarTimeSeriesReferencePixel | null;
      },
    ) => {
      const target = activeTargetRef.current;
      if (!target) return null;

      const effectiveFit = overrides?.fitModel ?? fitModel;
      const rawStep = overrides?.stepDate ?? stepDate;
      const normalizedStep = rawStep.trim() ? normalizeYyyyMmDd(rawStep) : null;
      const effectiveRef =
        overrides?.referencePixel !== undefined ? overrides.referencePixel : referencePixel;
      const effectiveAppliedStep = effectiveFit === "linear_step" ? normalizedStep : null;

      const prevPicked = lastPickedRef.current;
      const requestChangedBasis =
        !prevPicked ||
        prevPicked.lat !== lat ||
        prevPicked.lon !== lon ||
        appliedFitRef.current !== effectiveFit ||
        appliedStepRef.current !== effectiveAppliedStep ||
        !sameRefPixel(appliedCompareRefObj.current, effectiveRef);

      const gen = (pointGenRef.current += 1);
      setLastPickedLatLon({ lat, lon });
      if (requestChangedBasis) {
        setPixelData(null);
      }
      setPointLoading(true);
      setPointError(null);
      setInspectActive(true);
      setDrawerOpen(true);

      try {
        const resp = await insarTsQueryPoint({
          workspace_dir: target.workspaceDir,
          cf_grid_rel_path: target.cfGridRelPath,
          lat,
          lon,
          fit_model: effectiveFit,
          ...(effectiveFit === "linear_step" && normalizedStep
            ? { step_date: normalizedStep }
            : {}),
          ...(effectiveRef &&
          isFiniteNumber(effectiveRef.lat) &&
          isFiniteNumber(effectiveRef.lon)
            ? { compare_ref_lat: effectiveRef.lat, compare_ref_lon: effectiveRef.lon }
            : {}),
        });

        const cur = activeTargetRef.current;
        if (
          !mountedRef.current ||
          pointGenRef.current !== gen ||
          !cur ||
          !matchesCfGridIdentity(
            { workspaceDir: cur.workspaceDir, cfGridRelPath: cur.cfGridRelPath },
            target.workspaceDir,
            target.cfGridRelPath,
          )
        ) {
          return null;
        }
        setPixelData(resp as unknown as MintpyPixelData);
        setAppliedFitModel(effectiveFit);
        setAppliedStepDate(effectiveAppliedStep);
        setAppliedCompareRef(effectiveRef ?? null);
        return resp;
      } catch (err) {
        if (!mountedRef.current || pointGenRef.current !== gen) return null;
        // Clear stale curves so failed requests never masquerade under new inputs.
        setPixelData(null);
        setPointError(extractShellErrorText(err));
        return null;
      } finally {
        if (mountedRef.current && pointGenRef.current === gen) {
          setPointLoading(false);
        }
      }
    },
    [fitModel, referencePixel, stepDate],
  );

  const handleMapClick = useCallback(
    (lat: number, lon: number): boolean => {
      if (!activeTargetRef.current) return false;
      if (pickingTransectEndpoint === "start") {
        setTransectStart({ lat, lon });
        setPickingTransectEndpoint("end");
        setInspectActive(true);
        setDrawerOpen(true);
        return true;
      }
      if (pickingTransectEndpoint === "end") {
        setTransectEnd({ lat, lon });
        setPickingTransectEndpoint(null);
        setInspectActive(true);
        setDrawerOpen(true);
        return true;
      }
      if (!inspectActive) return false;
      void queryPoint(lat, lon);
      return true;
    },
    [inspectActive, pickingTransectEndpoint, queryPoint],
  );

  const handleChangeFitModel = useCallback(
    (nextModel: InsarTsFitModel) => {
      setFitModel(nextModel);
      if (lastPickedLatLon) {
        if (nextModel !== "linear_step" || normalizeYyyyMmDd(stepDate)) {
          void queryPoint(lastPickedLatLon.lat, lastPickedLatLon.lon, {
            fitModel: nextModel,
            stepDate,
          });
        }
      }
    },
    [lastPickedLatLon, queryPoint, stepDate],
  );

  const handleChangeStepDate = useCallback(
    (nextDate: string) => {
      setStepDate(nextDate);
      if (fitModel === "linear_step" && normalizeYyyyMmDd(nextDate) && lastPickedLatLon) {
        void queryPoint(lastPickedLatLon.lat, lastPickedLatLon.lon, {
          fitModel: "linear_step",
          stepDate: nextDate,
        });
      }
    },
    [fitModel, lastPickedLatLon, queryPoint],
  );

  const handleSetReferencePixel = useCallback(
    (ref: InsarTimeSeriesReferencePixel) => {
      // Clear pinned comparison snapshots so mixed reference bases never coexist.
      setPinnedPoints([]);
      setReferencePixel(ref);
      if (lastPickedLatLon && isFiniteNumber(ref.lat) && isFiniteNumber(ref.lon)) {
        void queryPoint(lastPickedLatLon.lat, lastPickedLatLon.lon, {
          referencePixel: ref,
        });
      }
    },
    [lastPickedLatLon, queryPoint],
  );

  const handleResetReferencePixel = useCallback(() => {
    setPinnedPoints([]);
    setReferencePixel(null);
    if (lastPickedLatLon) {
      void queryPoint(lastPickedLatLon.lat, lastPickedLatLon.lon, {
        referencePixel: null,
      });
    }
  }, [lastPickedLatLon, queryPoint]);

  const requestPickTransectEndpoint = useCallback(
    (endpoint: "start" | "end" | null) => {
      setPickingTransectEndpoint(endpoint);
      if (endpoint !== null) {
        setInspectActive(true);
      }
    },
    [],
  );

  const activeSource: InsarTsSource | null = useMemo(
    () =>
      activeTarget
        ? { kind: "cf_grid", cfGridRelPath: activeTarget.cfGridRelPath }
        : null,
    [activeTarget],
  );

  const activeLayerVisible = useMemo(() => {
    if (!activeTarget) return false;
    const layer = workspace.layersById[activeTarget.layerId];
    return Boolean(layer && layer.style.visible && layer.hydrationStatus === "ready");
  }, [activeTarget, workspace.layersById]);

  const transectGeoJson = useMemo(() => {
    const features: Array<Record<string, unknown>> = [];
    if (transectStart) {
      features.push({
        type: "Feature",
        geometry: { type: "Point", coordinates: [transectStart.lon, transectStart.lat] },
        properties: { kind: "transect_start", label: "A" },
      });
    }
    if (transectEnd) {
      features.push({
        type: "Feature",
        geometry: { type: "Point", coordinates: [transectEnd.lon, transectEnd.lat] },
        properties: { kind: "transect_end", label: "B" },
      });
    }
    if (transectStart && transectEnd) {
      features.push({
        type: "Feature",
        geometry: {
          type: "LineString",
          coordinates: [
            [transectStart.lon, transectStart.lat],
            [transectEnd.lon, transectEnd.lat],
          ],
        },
        properties: { kind: "transect_line" },
      });
    }
    return features.length > 0 ? { type: "FeatureCollection", features } : null;
  }, [transectEnd, transectStart]);

  return {
    activeTarget,
    activeSource,
    activeLayerVisible,
    inspectActive,
    setInspectActive,
    drawerOpen,
    setDrawerOpen,
    openDrawer,
    closeInspection,
    selectTarget,
    clearTargetIfMatches,
    getSelectionIntentRev,
    resetInspectionState,
    pixelData,
    fitModel,
    appliedFitModel,
    stepDate,
    appliedStepDate,
    referencePixel,
    appliedCompareRef,
    pinnedPoints,
    setPinnedPoints,
    transectStart,
    setTransectStart,
    transectEnd,
    setTransectEnd,
    pickingTransectEndpoint,
    setPickingTransectEndpoint: requestPickTransectEndpoint,
    transectGeoJson,
    pointLoading,
    pointError,
    queryPoint,
    handleMapClick,
    handleChangeFitModel,
    handleChangeStepDate,
    handleSetReferencePixel,
    handleResetReferencePixel,
  };
}
