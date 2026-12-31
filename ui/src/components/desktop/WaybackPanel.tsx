import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Eye, EyeOff, Layers, Loader2, RefreshCw, ScanSearch, X } from "lucide-react";
import { useI18n } from "@/i18n";
import type { Bbox } from "@/lib/bridge";
import type { GeodataRasterOverlaySpec } from "@/components/WorkbenchMap";
import { SpSelect } from "@/components/ui/SpSelect";
import { cn } from "@/lib/utils";
import {
  type AnnotatedWaybackReleaseCaptureInfo,
  type WaybackPeriodSelection,
  type WaybackScanResult,
  type WaybackSyncedResultsPayload,
  type WaybackVersion,
  annotateWaybackReleaseChanges,
  cancelWaybackPointDates,
  cancelWaybackScan,
  fetchWaybackVersions,
  getWaybackScanStatus,
  inspectWaybackPointDatesWithMeta,
  isValidWaybackVersionId,
  probeWaybackMaxZoom,
  startWaybackScan,
  waybackTileUrlTemplate,
} from "@/lib/waybackClient";

export type { WaybackSyncedResultsPayload };

export interface WaybackTimelineContext {
  activeVersionId: string;
  versions: readonly WaybackVersion[];
  scanResult: WaybackScanResult | null;
  onlyChangedReleases: boolean;
  selectedPeriods: readonly WaybackPeriodSelection[];
  probedMaxZoom: number | null;
  onSelectVersionId: (versionId: string) => void;
  onToggleSelectedPeriod: (releaseNum: string) => void;
  onToggleOnlyChanged: () => void;
}

export interface WaybackPanelProps {
  workingAoi: Bbox | null;
  selectedZooms: number[];
  activeVersionId: string;
  selectedPeriods: WaybackPeriodSelection[];
  probedMaxZoom: number | null;
  previewActive?: boolean;
  onPreviewActiveChange?: (active: boolean) => void;
  onChangeActiveVersionId: (versionId: string) => void;
  onChangeSelectedPeriods: (periods: WaybackPeriodSelection[]) => void;
  onChangeProbedMaxZoom: (maxZoom: number | null) => void;
  onPreviewWaybackOverlay?: (overlay: GeodataRasterOverlaySpec | null) => void;
  onTimelineContextChange?: (context: WaybackTimelineContext | null) => void;
  onSyncWaybackResults?: (payload: WaybackSyncedResultsPayload) => void;
}

export function WaybackPanel({
  workingAoi,
  selectedZooms,
  activeVersionId,
  selectedPeriods,
  probedMaxZoom,
  previewActive,
  onPreviewActiveChange,
  onChangeActiveVersionId,
  onChangeSelectedPeriods,
  onChangeProbedMaxZoom,
  onPreviewWaybackOverlay,
  onTimelineContextChange,
  onSyncWaybackResults,
}: WaybackPanelProps) {
  const { t } = useI18n();
  const [versions, setVersions] = useState<WaybackVersion[]>([]);
  const [versionsLoading, setVersionsLoading] = useState<boolean>(false);
  const [versionsError, setVersionsError] = useState<string | null>(null);
  const [versionsCacheSource, setVersionsCacheSource] = useState<string>("");

  const [probingZoom, setProbingZoom] = useState<boolean>(false);
  const [probeError, setProbeError] = useState<string | null>(null);
  const [internalPreviewEnabled, setInternalPreviewEnabled] = useState<boolean>(false);
  const isPreviewControlled = previewActive !== undefined && onPreviewActiveChange !== undefined;
  const previewEnabled = isPreviewControlled ? Boolean(previewActive) : internalPreviewEnabled;
  const setPreviewEnabled = useCallback(
    (nextOrUpdater: boolean | ((prev: boolean) => boolean)) => {
      if (isPreviewControlled) {
        const nextVal =
          typeof nextOrUpdater === "function"
            ? nextOrUpdater(Boolean(previewActive))
            : nextOrUpdater;
        onPreviewActiveChange?.(nextVal);
      } else {
        setInternalPreviewEnabled(nextOrUpdater);
      }
    },
    [isPreviewControlled, previewActive, onPreviewActiveChange],
  );

  const [scanMode, setScanMode] = useState<"fast" | "fine" | "official">("fast");
  const [scanId, setScanId] = useState<string | null>(null);
  const [scanStatus, setScanStatus] = useState<"idle" | "running" | "completed" | "cancelled" | "failed">("idle");
  const [scanCompleted, setScanCompleted] = useState<number>(0);
  const [scanTotal, setScanTotal] = useState<number>(0);
  const [scanEffectiveLayer, setScanEffectiveLayer] = useState<number | null>(null);
  const [scanFromCache, setScanFromCache] = useState<boolean>(false);
  const [scanError, setScanError] = useState<string | null>(null);
  const [scanResult, setScanResult] = useState<WaybackScanResult | null>(null);
  const [onlyChangedReleases, setOnlyChangedReleases] = useState<boolean>(false);
  const [pointDatesLoading, setPointDatesLoading] = useState<boolean>(false);
  const [pointDatesQueried, setPointDatesQueried] = useState<boolean>(false);
  const [pointDates, setPointDates] = useState<AnnotatedWaybackReleaseCaptureInfo[]>([]);
  const [pointDatesNotice, setPointDatesNotice] = useState<string | null>(null);

  const mountedRef = useRef<boolean>(true);
  const versionsGenRef = useRef<number>(0);
  const probeGenRef = useRef<number>(0);
  const scanGenRef = useRef<number>(0);
  const pointDatesGenRef = useRef<number>(0);
  const activePointDatesReqIdRef = useRef<string | null>(null);
  const activeScanIdRef = useRef<string | null>(null);
  const pollTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const clearPollTimer = useCallback(() => {
    if (pollTimerRef.current !== null) {
      clearTimeout(pollTimerRef.current);
      pollTimerRef.current = null;
    }
  }, []);

  const aoiKey = workingAoi
    ? `${workingAoi.west.toFixed(5)},${workingAoi.south.toFixed(5)},${workingAoi.east.toFixed(5)},${workingAoi.north.toFixed(5)}`
    : "";

  const loadVersions = useCallback(
    async (forceRefresh = false) => {
      const gen = ++versionsGenRef.current;
      setVersionsLoading(true);
      setVersionsError(null);
      try {
        const res = await fetchWaybackVersions(forceRefresh);
        if (!mountedRef.current || gen !== versionsGenRef.current) return;
        const list = Array.isArray(res.versions) ? res.versions : [];
        setVersions(list);
        setVersionsCacheSource(res.cache_source || "");
        if (list.length > 0 && !isValidWaybackVersionId(activeVersionId)) {
          const newest = list[0];
          onChangeActiveVersionId(newest.release_num);
          if (selectedPeriods.length === 0) {
            onChangeSelectedPeriods([
              {
                releaseNum: newest.release_num,
                dateLabel: newest.release_date || newest.release_num,
                label: newest.label,
              },
            ]);
          }
        }
      } catch (err) {
        if (!mountedRef.current || gen !== versionsGenRef.current) return;
        setVersionsError(err instanceof Error ? err.message : String(err));
      } finally {
        if (mountedRef.current && gen === versionsGenRef.current) {
          setVersionsLoading(false);
        }
      }
    },
    [activeVersionId, onChangeActiveVersionId, onChangeSelectedPeriods, selectedPeriods.length],
  );

  useEffect(() => {
    void loadVersions(false);
    // Only fetch on mount (refresh handled via button).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const runZoomProbe = useCallback(async () => {
    const gen = ++probeGenRef.current;
    if (!workingAoi) {
      onChangeProbedMaxZoom(null);
      setProbeError(null);
      return;
    }
    setProbingZoom(true);
    setProbeError(null);
    try {
      const res = await probeWaybackMaxZoom(
        [workingAoi.west, workingAoi.south, workingAoi.east, workingAoi.north],
        isValidWaybackVersionId(activeVersionId) ? activeVersionId : undefined,
      );
      if (!mountedRef.current || gen !== probeGenRef.current) return;
      if (typeof res.max_zoom === "number" && Number.isFinite(res.max_zoom)) {
        onChangeProbedMaxZoom(res.max_zoom);
      }
    } catch (err) {
      if (!mountedRef.current || gen !== probeGenRef.current) return;
      setProbeError(err instanceof Error ? err.message : String(err));
    } finally {
      if (mountedRef.current && gen === probeGenRef.current) {
        setProbingZoom(false);
      }
    }
  }, [workingAoi, activeVersionId, onChangeProbedMaxZoom]);

  const prevProbeAoiKeyRef = useRef<string>("");

  // Reset scan state on AOI changes and re-probe maxZoom on AOI or activeVersionId changes.
  useEffect(() => {
    let cancelled = false;
    const probeGen = ++probeGenRef.current;
    const aoiChanged = prevProbeAoiKeyRef.current !== aoiKey;
    prevProbeAoiKeyRef.current = aoiKey;

    if (aoiChanged) {
      scanGenRef.current += 1;
      clearPollTimer();
      const prevScanId = activeScanIdRef.current;
      if (prevScanId) {
        activeScanIdRef.current = null;
        void cancelWaybackScan(prevScanId);
      }
      setScanId(null);
      setScanStatus("idle");
      setScanCompleted(0);
      setScanTotal(0);
      setScanResult(null);
      setScanError(null);
      setScanFromCache(false);
      setScanEffectiveLayer(null);
      pointDatesGenRef.current += 1;
      const pendingPointReq = activePointDatesReqIdRef.current;
      if (pendingPointReq) {
        activePointDatesReqIdRef.current = null;
        void cancelWaybackPointDates(pendingPointReq);
      }
      setPointDatesLoading(false);
      setPointDatesQueried(false);
      setPointDates([]);
      setPointDatesNotice(null);
    }
    onChangeProbedMaxZoom(null);

    if (!workingAoi) {
      setProbeError(null);
      return;
    }

    setProbingZoom(true);
    setProbeError(null);
    void probeWaybackMaxZoom(
      [workingAoi.west, workingAoi.south, workingAoi.east, workingAoi.north],
      isValidWaybackVersionId(activeVersionId) ? activeVersionId : undefined,
    )
      .then((res) => {
        if (cancelled || !mountedRef.current || probeGen !== probeGenRef.current) return;
        if (typeof res.max_zoom === "number" && Number.isFinite(res.max_zoom)) {
          onChangeProbedMaxZoom(res.max_zoom);
        }
      })
      .catch((err) => {
        if (cancelled || !mountedRef.current || probeGen !== probeGenRef.current) return;
        setProbeError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (!cancelled && mountedRef.current && probeGen === probeGenRef.current) {
          setProbingZoom(false);
        }
      });

    return () => {
      cancelled = true;
    };
    // Triggered by AOI or selected Wayback version changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [aoiKey, activeVersionId]);

  // Keep map preview overlay synchronized with toggle & activeVersionId, and clean up on unmount.
  useEffect(() => {
    if (!onPreviewWaybackOverlay) return;
    if (!previewEnabled || !isValidWaybackVersionId(activeVersionId)) {
      onPreviewWaybackOverlay(null);
      return;
    }
    const ver = versions.find((v) => v.release_num === activeVersionId);
    onPreviewWaybackOverlay({
      id: `wayback-preview-${activeVersionId}`,
      label: ver
        ? `Esri Wayback ${ver.release_date || activeVersionId} (#${activeVersionId})`
        : `Esri Wayback #${activeVersionId}`,
      tileUrlTemplate: waybackTileUrlTemplate(activeVersionId),
      bbox: workingAoi,
      attribution: "Esri World Imagery Wayback",
      maxZoom: probedMaxZoom ?? 20,
    });
  }, [
    previewEnabled,
    activeVersionId,
    versions,
    workingAoi,
    probedMaxZoom,
    onPreviewWaybackOverlay,
  ]);

  useEffect(() => {
    return () => {
      mountedRef.current = false;
      versionsGenRef.current += 1;
      probeGenRef.current += 1;
      scanGenRef.current += 1;
      pointDatesGenRef.current += 1;
      const pendingPointReq = activePointDatesReqIdRef.current;
      if (pendingPointReq) {
        activePointDatesReqIdRef.current = null;
        void cancelWaybackPointDates(pendingPointReq);
      }
      clearPollTimer();
      const pendingScanId = activeScanIdRef.current;
      if (pendingScanId) {
        activeScanIdRef.current = null;
        void cancelWaybackScan(pendingScanId);
      }
      // 仅当由非受控宿主（如单测）卸载且不再处于受控激活状态时重置覆盖层；
      // 主工作台折起左侧搜索栏时由 ManualWorkbench/DesktopWorkbench 按当前数据源门控保留预览与时间轴。
      if (!isPreviewControlled) {
        onPreviewWaybackOverlay?.(null);
        onChangeProbedMaxZoom(null);
        onTimelineContextChange?.(null);
      }
    };
    // Unmount cleanup only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const versionOptions = useMemo(() => {
    if (versions.length === 0) {
      return isValidWaybackVersionId(activeVersionId)
        ? [{ value: activeVersionId, label: `Wayback #${activeVersionId}` }]
        : [{ value: "", label: t("mapWorkbench.wayback.loadingVersions") }];
    }
    return versions.map((v) => ({
      value: v.release_num,
      label: `${v.release_date || t("mapWorkbench.wayback.unknownDate")} · #${v.release_num}`,
    }));
  }, [versions, activeVersionId, t]);

  const selectedPeriodIds = useMemo(
    () => new Set(selectedPeriods.map((p) => p.releaseNum)),
    [selectedPeriods],
  );

  const latestPropsRef = useRef({
    versions,
    scanResult,
    selectedPeriods,
    selectedPeriodIds,
    onChangeActiveVersionId,
    onChangeProbedMaxZoom,
    onChangeSelectedPeriods,
    onTimelineContextChange,
    setPreviewEnabled,
  });
  latestPropsRef.current = {
    versions,
    scanResult,
    selectedPeriods,
    selectedPeriodIds,
    onChangeActiveVersionId,
    onChangeProbedMaxZoom,
    onChangeSelectedPeriods,
    onTimelineContextChange,
    setPreviewEnabled,
  };

  const togglePeriodSelection = useCallback((entry: WaybackPeriodSelection) => {
    const cur = latestPropsRef.current;
    const exists = cur.selectedPeriodIds.has(entry.releaseNum);
    if (exists) {
      cur.onChangeSelectedPeriods(cur.selectedPeriods.filter((p) => p.releaseNum !== entry.releaseNum));
    } else {
      cur.onChangeSelectedPeriods([...cur.selectedPeriods, entry]);
    }
  }, []);

  const handleSelectDropdownVersion = useCallback((nextId: string) => {
    const cur = latestPropsRef.current;
    probeGenRef.current += 1;
    cur.onChangeProbedMaxZoom(null);
    cur.onChangeActiveVersionId(nextId);
    if (!isValidWaybackVersionId(nextId)) return;
    const ver = cur.versions.find((v) => v.release_num === nextId);
    const nextPeriod: WaybackPeriodSelection = {
      releaseNum: nextId,
      dateLabel: ver?.release_date || nextId,
      label: ver?.label,
    };
    if (cur.selectedPeriods.length <= 1) {
      cur.onChangeSelectedPeriods([nextPeriod]);
    } else if (!cur.selectedPeriodIds.has(nextId)) {
      cur.onChangeSelectedPeriods([nextPeriod, ...cur.selectedPeriods]);
    }
  }, []);

  const handleTimelineSelectVersion = useCallback((nextId: string) => {
    const cur = latestPropsRef.current;
    probeGenRef.current += 1;
    cur.onChangeProbedMaxZoom(null);
    cur.onChangeActiveVersionId(nextId);
    if (isValidWaybackVersionId(nextId)) {
      cur.setPreviewEnabled(true);
    }
  }, []);

  const handleTimelineTogglePeriod = useCallback((releaseNum: string) => {
    const cur = latestPropsRef.current;
    const clean = String(releaseNum ?? "").trim();
    if (!isValidWaybackVersionId(clean)) return;
    const fromScan = cur.scanResult?.release_summaries.find((r) => r.release_num === clean);
    const fromVersions = cur.versions.find((v) => v.release_num === clean);
    togglePeriodSelection({
      releaseNum: clean,
      dateLabel:
        fromScan?.capture_dates[0] ||
        fromScan?.release_date ||
        fromVersions?.release_date ||
        clean,
      label: fromScan?.label || fromVersions?.label,
    });
  }, [togglePeriodSelection]);

  const handleToggleOnlyChanged = useCallback(() => {
    setOnlyChangedReleases((prev) => !prev);
  }, []);

  useEffect(() => {
    const publish = latestPropsRef.current.onTimelineContextChange;
    if (!publish) return;
    publish({
      activeVersionId,
      versions,
      scanResult,
      onlyChangedReleases,
      selectedPeriods,
      probedMaxZoom,
      onSelectVersionId: handleTimelineSelectVersion,
      onToggleSelectedPeriod: handleTimelineTogglePeriod,
      onToggleOnlyChanged: handleToggleOnlyChanged,
    });
  }, [
    activeVersionId,
    versions,
    scanResult,
    onlyChangedReleases,
    selectedPeriods,
    probedMaxZoom,
    handleTimelineSelectVersion,
    handleTimelineTogglePeriod,
    handleToggleOnlyChanged,
  ]);

  const activeVersionIdRef = useRef(activeVersionId);
  activeVersionIdRef.current = activeVersionId;
  const onlyChangedReleasesRef = useRef(onlyChangedReleases);
  onlyChangedReleasesRef.current = onlyChangedReleases;

  useEffect(() => {
    if (!onSyncWaybackResults || versions.length === 0) return;
    onSyncWaybackResults({
      versions,
      scanResult,
      activeVersionId: activeVersionIdRef.current,
      onlyChangedReleases: onlyChangedReleasesRef.current,
    });
  }, [onSyncWaybackResults, versions, scanResult]);

  const pollScanProgress = useCallback(
    async (id: string, scanGen: number) => {
      if (scanGen !== scanGenRef.current || activeScanIdRef.current !== id) return;
      try {
        const st = await getWaybackScanStatus(id);
        if (!mountedRef.current || scanGen !== scanGenRef.current || activeScanIdRef.current !== id) {
          return;
        }
        setScanCompleted(st.completed ?? 0);
        setScanTotal(st.total ?? 0);
        if (typeof st.effective_layer === "number") {
          setScanEffectiveLayer(st.effective_layer);
        }
        setScanFromCache(Boolean(st.from_cache));

        if (st.status === "completed") {
          activeScanIdRef.current = null;
          setScanStatus("completed");
          setScanResult(st.result ?? null);
          return;
        }
        if (st.status === "cancelled" || st.status === "failed" || st.status === "not_found") {
          activeScanIdRef.current = null;
          setScanStatus(st.status === "failed" ? "failed" : "cancelled");
          if (st.error) {
            setScanError(st.error);
          }
          return;
        }
        pollTimerRef.current = setTimeout(() => {
          void pollScanProgress(id, scanGen);
        }, 400);
      } catch (err) {
        if (!mountedRef.current || scanGen !== scanGenRef.current || activeScanIdRef.current !== id) {
          return;
        }
        activeScanIdRef.current = null;
        setScanStatus("failed");
        setScanError(err instanceof Error ? err.message : String(err));
      }
    },
    [],
  );

  const handleStartScan = useCallback(
    async (forceRefresh = false) => {
      if (!workingAoi) return;
      const scanGen = ++scanGenRef.current;
      clearPollTimer();
      if (activeScanIdRef.current) {
        void cancelWaybackScan(activeScanIdRef.current);
      }
      setScanStatus("running");
      setScanError(null);
      setScanCompleted(0);
      setScanTotal(versions.length);

      const scanZoom = Math.min(20, Math.max(10, selectedZooms[selectedZooms.length - 1] ?? probedMaxZoom ?? 18));
      try {
        const res = await startWaybackScan(
          [workingAoi.west, workingAoi.south, workingAoi.east, workingAoi.north],
          scanZoom,
          scanMode,
          forceRefresh,
        );
        if (!mountedRef.current || scanGen !== scanGenRef.current) {
          if (res?.scan_id) {
            void cancelWaybackScan(res.scan_id);
          }
          return;
        }
        setScanId(res.scan_id);
        setScanCompleted(res.completed ?? 0);
        setScanTotal(res.total ?? versions.length);
        setScanFromCache(Boolean(res.from_cache));
        if (typeof res.effective_layer === "number") {
          setScanEffectiveLayer(res.effective_layer);
        }
        if (res.status === "completed" && res.result) {
          activeScanIdRef.current = null;
          setScanStatus("completed");
          setScanResult(res.result);
        } else {
          activeScanIdRef.current = res.scan_id;
          pollTimerRef.current = setTimeout(() => {
            void pollScanProgress(res.scan_id, scanGen);
          }, 350);
        }
      } catch (err) {
        if (!mountedRef.current || scanGen !== scanGenRef.current) return;
        activeScanIdRef.current = null;
        setScanStatus("failed");
        setScanError(err instanceof Error ? err.message : String(err));
      }
    },
    [workingAoi, clearPollTimer, versions.length, selectedZooms, probedMaxZoom, scanMode, pollScanProgress],
  );

  const handleCancelScan = useCallback(() => {
    scanGenRef.current += 1;
    clearPollTimer();
    const currentId = activeScanIdRef.current ?? scanId;
    activeScanIdRef.current = null;
    setScanStatus("cancelled");
    if (currentId) {
      void cancelWaybackScan(currentId);
    }
  }, [clearPollTimer, scanId]);

  const handleCancelPointDates = useCallback(() => {
    pointDatesGenRef.current += 1;
    const currentReqId = activePointDatesReqIdRef.current;
    activePointDatesReqIdRef.current = null;
    if (currentReqId) {
      void cancelWaybackPointDates(currentReqId);
    }
    setPointDatesLoading(false);
    setPointDatesNotice(t("mapWorkbench.wayback.pointDatesCancelledNotice"));
  }, [t]);

  const handleInspectPointDates = useCallback(async () => {
    if (!workingAoi || versions.length === 0) return;
    const gen = ++pointDatesGenRef.current;
    const prevReqId = activePointDatesReqIdRef.current;
    if (prevReqId) {
      void cancelWaybackPointDates(prevReqId);
    }
    const reqId = `wb-pt-${Date.now()}-${gen}`;
    activePointDatesReqIdRef.current = reqId;
    setPointDatesLoading(true);
    setPointDatesQueried(false);
    setPointDatesNotice(null);
    const centerLon = (workingAoi.west + workingAoi.east) / 2;
    const centerLat = (workingAoi.south + workingAoi.north) / 2;
    const zoom = Math.min(20, Math.max(10, selectedZooms[selectedZooms.length - 1] ?? probedMaxZoom ?? 18));
    const candidateIds: number[] = [];
    const activeNum = Number(activeVersionId);
    if (Number.isFinite(activeNum) && activeNum > 0) {
      candidateIds.push(activeNum);
    }
    for (const v of versions.slice(0, 24)) {
      const n = Number(v.release_num);
      if (Number.isFinite(n) && n > 0 && !candidateIds.includes(n)) {
        candidateIds.push(n);
      }
    }
    try {
      const res = await inspectWaybackPointDatesWithMeta({
        lon: centerLon,
        lat: centerLat,
        zoom,
        releaseIds: candidateIds,
        requestId: reqId,
      });
      if (!mountedRef.current || gen !== pointDatesGenRef.current) return;
      activePointDatesReqIdRef.current = null;
      const failedCount = res.failed_count ?? 0;
      const totalCount = res.total_count || candidateIds.length;
      const hasAllFailed =
        res.items.length === 0 && (Boolean(res.error) || (failedCount > 0 && failedCount >= totalCount));
      setPointDates(annotateWaybackReleaseChanges(res.items));
      setPointDatesQueried(!hasAllFailed);
      if (res.cancelled) {
        setPointDatesNotice(t("mapWorkbench.wayback.pointDatesCancelledNotice"));
      } else if (hasAllFailed) {
        setPointDatesNotice(t("mapWorkbench.wayback.pointDatesFailedNotice"));
      } else if (failedCount > 0) {
        setPointDatesNotice(
          t("mapWorkbench.wayback.pointDatesPartialFailedNotice", {
            inspected: res.inspected_count,
            total: totalCount,
            failed: failedCount,
          }),
        );
      } else if (res.timed_out || res.partial) {
        setPointDatesNotice(
          t("mapWorkbench.wayback.pointDatesPartialNotice", {
            inspected: res.inspected_count,
            total: totalCount,
          }),
        );
      }
    } catch {
      if (!mountedRef.current || gen !== pointDatesGenRef.current) return;
      activePointDatesReqIdRef.current = null;
      setPointDates([]);
      setPointDatesQueried(false);
      setPointDatesNotice(t("mapWorkbench.wayback.pointDatesFailedNotice"));
    } finally {
      if (mountedRef.current && gen === pointDatesGenRef.current) {
        activePointDatesReqIdRef.current = null;
        setPointDatesLoading(false);
      }
    }
  }, [workingAoi, versions, activeVersionId, selectedZooms, probedMaxZoom, t]);

  const activeVersionMeta = useMemo(
    () => versions.find((v) => v.release_num === activeVersionId) ?? null,
    [versions, activeVersionId],
  );

  return (
    <div
      data-testid="wayback-panel"
      className="flex flex-col gap-2.5 rounded-sp-md border border-sp-line bg-sp-surface p-2.5"
    >
      <div className="flex items-center justify-between gap-1.5">
        <div className="flex items-center gap-1.5 min-w-0">
          <Layers className="h-3.5 w-3.5 text-sp-text-secondary shrink-0" />
          <span
            className="text-xs font-medium text-sp-text truncate"
            title={t("mapWorkbench.wayback.titleTooltip")}
          >
            {t("mapWorkbench.wayback.title")}
          </span>
          {versions.length > 0 && (
            <span
              data-testid="wayback-version-count"
              className="rounded-sp-sm bg-sp-surface-muted px-1.5 py-0.5 font-mono text-xs tabular-nums text-sp-text-muted whitespace-nowrap shrink-0"
            >
              {t("mapWorkbench.wayback.versionCount", { count: versions.length })}
            </span>
          )}
        </div>
        <button
          type="button"
          data-testid="wayback-refresh-versions"
          onClick={() => void loadVersions(true)}
          disabled={versionsLoading}
          title={
            versionsCacheSource
              ? t("mapWorkbench.wayback.refreshSourceTitle", { source: versionsCacheSource })
              : t("mapWorkbench.wayback.refreshTitle")
          }
          className="h-6 px-2 rounded-sp-sm border border-sp-line bg-sp-surface text-xs text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover disabled:opacity-50 inline-flex items-center gap-1 cursor-pointer whitespace-nowrap shrink-0"
        >
          <RefreshCw className={cn("h-3 w-3", versionsLoading && "animate-spin")} />
          <span>{t("mapWorkbench.wayback.refresh")}</span>
        </button>
      </div>

      {versionsError && (
        <p data-testid="wayback-versions-error" className="text-xs text-sp-danger-text leading-snug">
          {versionsError}
        </p>
      )}

      <div className="flex items-center gap-1.5">
        <div className="flex-1 min-w-0">
          <SpSelect
            value={activeVersionId}
            onChange={handleSelectDropdownVersion}
            options={versionOptions}
            aria-label={t("mapWorkbench.wayback.selectReleaseAria")}
          />
        </div>
        <button
          type="button"
          data-testid="wayback-toggle-preview"
          disabled={!isValidWaybackVersionId(activeVersionId)}
          onClick={() => setPreviewEnabled((prev) => !prev)}
          title={
            previewEnabled
              ? t("mapWorkbench.wayback.previewOffTitle")
              : t("mapWorkbench.wayback.previewOnTitle")
          }
          className={cn(
            "h-8 px-2.5 rounded-sp-sm border text-xs inline-flex items-center gap-1 whitespace-nowrap shrink-0 transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed",
            previewEnabled
              ? "border-sp-text bg-sp-selected text-sp-text font-medium"
              : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover",
          )}
        >
          {previewEnabled ? <Eye className="h-3.5 w-3.5" /> : <EyeOff className="h-3.5 w-3.5" />}
          <span>{previewEnabled ? t("mapWorkbench.wayback.previewing") : t("mapWorkbench.wayback.preview")}</span>
        </button>
      </div>

      {/* Real per-AOI maxZoom probe indicator */}
      <div className="flex items-center justify-between gap-2 text-xs">
        <div className="flex items-center gap-1.5 min-w-0">
          {probingZoom ? (
            <>
              <Loader2 className="h-3 w-3 animate-spin text-sp-text-muted shrink-0" />
              <span className="text-sp-text-muted">{t("mapWorkbench.wayback.probingZoom")}</span>
            </>
          ) : probeError ? (
            <span data-testid="wayback-probe-error" className="text-sp-danger-text truncate" title={probeError}>
              {t("mapWorkbench.wayback.probeFailed", { error: probeError })}
            </span>
          ) : probedMaxZoom !== null ? (
            <span data-testid="wayback-probed-max-zoom" className="text-sp-text-secondary tabular-nums">
              {t("mapWorkbench.wayback.probedMaxZoomPrefix")}{" "}
              <strong className="font-mono text-sp-text">Z{probedMaxZoom}</strong>
              {activeVersionMeta?.release_date && (
                <span className="inline-block whitespace-nowrap">
                  {" · "}
                  {t("mapWorkbench.wayback.currentReleaseLabel", {
                    date: activeVersionMeta.release_date,
                  })}
                </span>
              )}
            </span>
          ) : (
            <span className="text-sp-text-muted">{t("mapWorkbench.wayback.bindAoiToProbeHint")}</span>
          )}
        </div>
        {workingAoi && (
          <button
            type="button"
            data-testid="wayback-reprobe-zoom"
            onClick={() => void runZoomProbe()}
            disabled={probingZoom}
            className="text-xs text-sp-text-muted hover:text-sp-text underline underline-offset-2 shrink-0 cursor-pointer disabled:opacity-50"
          >
            {t("mapWorkbench.wayback.reprobeZoom")}
          </button>
        )}
      </div>

      {/* Metadata change scan controls */}
      <div className="flex flex-col gap-1.5 border-t border-sp-line pt-2">
        <div className="flex flex-wrap items-center justify-between gap-1.5">
          <div className="flex flex-wrap items-center gap-1">
            {(
              [
                { id: "fast", label: t("mapWorkbench.wayback.modeFast") },
                { id: "fine", label: t("mapWorkbench.wayback.modeFine") },
                { id: "official", label: t("mapWorkbench.wayback.modeOfficial") },
              ] as const
            ).map((m) => (
              <button
                key={m.id}
                type="button"
                data-testid={`wayback-scan-mode-${m.id}`}
                onClick={() => setScanMode(m.id)}
                className={cn(
                  "h-6 px-2 rounded-sp-sm border text-xs transition-colors cursor-pointer whitespace-nowrap shrink-0",
                  scanMode === m.id
                    ? "border-sp-text bg-sp-selected text-sp-text font-medium"
                    : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover",
                )}
              >
                {m.label}
              </button>
            ))}
          </div>

          {scanStatus === "running" ? (
            <button
              type="button"
              data-testid="wayback-cancel-scan"
              onClick={handleCancelScan}
              className="h-6 px-2 rounded-sp-sm border border-sp-line bg-sp-surface text-xs text-sp-text hover:bg-sp-hover inline-flex items-center gap-1 cursor-pointer whitespace-nowrap shrink-0"
            >
              <X className="h-3 w-3 shrink-0" />
              <span>{t("mapWorkbench.wayback.cancel")}</span>
            </button>
          ) : (
            <button
              type="button"
              data-testid="wayback-start-scan"
              disabled={!workingAoi}
              onClick={() => void handleStartScan(false)}
              className="h-6 px-2.5 rounded-sp-sm border border-sp-line bg-sp-surface text-xs font-medium text-sp-text hover:bg-sp-hover disabled:opacity-50 disabled:cursor-not-allowed inline-flex items-center gap-1 cursor-pointer whitespace-nowrap shrink-0"
            >
              <ScanSearch className="h-3 w-3 shrink-0" />
              <span>{t("mapWorkbench.wayback.scanLocalChanges")}</span>
            </button>
          )}
        </div>

        {scanStatus === "running" && (
          <div data-testid="wayback-scan-progress" className="flex flex-col gap-1">
            <div className="flex items-center justify-between text-xs text-sp-text-muted tabular-nums">
              <span>{t("mapWorkbench.wayback.scanningProgress")}</span>
              <span className="font-mono">
                {scanCompleted}/{scanTotal || "?"}
                {scanEffectiveLayer !== null ? ` · L${scanEffectiveLayer}` : ""}
              </span>
            </div>
            <div className="h-1 w-full rounded-full bg-sp-surface-muted overflow-hidden">
              <div
                className="h-full bg-sp-text transition-all duration-150"
                style={{
                  width: `${scanTotal > 0 ? Math.min(100, Math.round((scanCompleted / scanTotal) * 100)) : 8}%`,
                }}
              />
            </div>
          </div>
        )}

        {scanError && (
          <p data-testid="wayback-scan-error" className="text-xs text-sp-danger-text leading-snug">
            {scanError}
          </p>
        )}

        {scanResult && (
          <div
            data-testid="wayback-scan-results"
            className="flex flex-wrap items-center justify-between gap-1 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2 py-1.5 text-xs text-sp-text-secondary tabular-nums"
          >
            <span>
              {t("mapWorkbench.wayback.scanResultsSyncedHint", {
                changed: scanResult.changed_releases_count,
                captures: scanResult.unique_captures_count,
              })}
            </span>
            <span className="font-mono text-sp-text-muted">
              L{scanResult.effective_layer}
              {scanResult.used_fallback_layer ? t("mapWorkbench.wayback.fallbackLayerTag") : ""}
              {scanFromCache ? t("mapWorkbench.wayback.cacheTag") : ""}
            </span>
          </div>
        )}

        {/* Release Date vs. Local Capture Date comparison at AOI centroid */}
        {workingAoi && versions.length > 0 && (
          <div className="flex flex-col gap-1.5 pt-1">
            <div className="flex flex-col gap-1">
              <span className="text-xs font-medium text-sp-text-secondary leading-snug">
                {t("mapWorkbench.wayback.pointDatesTitle")}
              </span>
              <div className="flex items-center gap-1.5 flex-wrap">
                <button
                  type="button"
                  data-testid="wayback-inspect-point-dates"
                  disabled={pointDatesLoading}
                  onClick={() => void handleInspectPointDates()}
                  className="h-6 px-2.5 rounded-sp-sm border border-sp-line bg-sp-surface text-xs text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover disabled:opacity-50 inline-flex items-center gap-1 cursor-pointer whitespace-nowrap shrink-0"
                >
                  {pointDatesLoading ? (
                    <Loader2 className="h-3 w-3 animate-spin shrink-0" />
                  ) : (
                    <ScanSearch className="h-3 w-3 shrink-0" />
                  )}
                  <span>
                    {pointDatesLoading
                      ? t("mapWorkbench.wayback.inspectingPointDates")
                      : t("mapWorkbench.wayback.inspectPointDatesBtn")}
                  </span>
                </button>
                {pointDatesLoading && (
                  <button
                    type="button"
                    data-testid="wayback-cancel-point-dates"
                    onClick={handleCancelPointDates}
                    className="h-6 px-2 rounded-sp-sm border border-sp-line bg-sp-surface text-xs text-sp-text hover:bg-sp-hover inline-flex items-center gap-1 cursor-pointer whitespace-nowrap shrink-0"
                  >
                    <X className="h-3 w-3 shrink-0" />
                    <span>{t("mapWorkbench.wayback.cancel")}</span>
                  </button>
                )}
              </div>
            </div>

            {pointDatesNotice && (
              <span
                data-testid="wayback-point-dates-notice"
                className="text-xs text-sp-warning-text leading-snug"
              >
                {pointDatesNotice}
              </span>
            )}

            {pointDates.length > 0 && (
              <div
                data-testid="wayback-point-dates-table"
                className="max-h-40 overflow-y-auto rounded-sp-sm border border-sp-line bg-sp-card divide-y divide-sp-line text-xs"
              >
                <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1.1fr)_minmax(0,1fr)] gap-1.5 bg-sp-surface-muted px-2 py-1 text-xs font-medium text-sp-text-muted">
                  <span>{t("mapWorkbench.wayback.pointDatesReleaseCol")}</span>
                  <span>{t("mapWorkbench.wayback.pointDatesCaptureCol")}</span>
                  <span>{t("mapWorkbench.wayback.pointDatesSensorCol")}</span>
                </div>
                {pointDates.map((item) => {
                  const captureLabel = item.capture_date
                    ? item.capture_date_end && item.capture_date_end !== item.capture_date
                      ? `${item.capture_date}–${item.capture_date_end}`
                      : item.capture_date
                    : t("mapWorkbench.wayback.unknownDate");
                  const sensorLabel = [
                    item.source_desc || "",
                    typeof item.resolution_m === "number" && Number.isFinite(item.resolution_m)
                      ? `${item.resolution_m.toFixed(2)}m`
                      : "",
                  ]
                    .filter(Boolean)
                    .join(" · ");
                  return (
                    <button
                      key={item.release_id}
                      type="button"
                      data-testid={`wayback-point-date-row-${item.release_id}`}
                      onClick={() => handleSelectDropdownVersion(String(item.release_id))}
                      className={cn(
                        "w-full text-left grid grid-cols-[minmax(0,1fr)_minmax(0,1.1fr)_minmax(0,1fr)] gap-1.5 px-2 py-1 font-mono tabular-nums hover:bg-sp-hover cursor-pointer transition-colors",
                        item.has_local_change
                          ? "bg-sp-accent/5 text-sp-text"
                          : "text-sp-text-muted",
                      )}
                    >
                      <span className="truncate">{item.release_date || `#${item.release_id}`}</span>
                      <span className="flex items-center gap-1 min-w-0">
                        <span className="truncate">{captureLabel}</span>
                        {item.has_local_change ? (
                          <span
                            data-testid="wayback-point-date-changed"
                            className="shrink-0 rounded-sp-xs bg-sp-accent/15 px-1 py-0 text-xs font-sans font-semibold text-sp-accent"
                          >
                            {t("mapWorkbench.wayback.hasChangeBadge")}
                          </span>
                        ) : item.capture_date ? (
                          <span className="shrink-0 text-xs font-sans text-sp-text-disabled">
                            {t("mapWorkbench.wayback.pointDatesUnchanged")}
                          </span>
                        ) : null}
                      </span>
                      <span className="truncate font-sans" title={sensorLabel || undefined}>
                        {sensorLabel || "—"}
                      </span>
                    </button>
                  );
                })}
              </div>
            )}

            {pointDatesQueried && pointDates.length === 0 && !pointDatesLoading && !pointDatesNotice && (
              <span data-testid="wayback-point-dates-empty" className="text-xs text-sp-text-muted">
                {t("mapWorkbench.wayback.pointDatesEmpty")}
              </span>
            )}
          </div>
        )}
      </div>

      {/* Selected batch periods summary */}
      <div className="flex items-center justify-between gap-2 border-t border-sp-line pt-1.5 text-xs">
        <span data-testid="wayback-selected-periods-count" className="text-sp-text-secondary tabular-nums">
          {t("mapWorkbench.wayback.selectedPeriodsLabel")}{" "}
          <strong className="font-mono text-sp-text">{selectedPeriods.length}</strong>{" "}
          {t("mapWorkbench.wayback.selectedPeriodsUnit")}
        </span>
        {selectedPeriods.length > 0 && (
          <button
            type="button"
            data-testid="wayback-clear-periods"
            onClick={() => onChangeSelectedPeriods([])}
            className="text-xs text-sp-text-muted hover:text-sp-text underline underline-offset-2 cursor-pointer"
          >
            {t("mapWorkbench.wayback.clearPeriods")}
          </button>
        )}
      </div>
    </div>
  );
}
