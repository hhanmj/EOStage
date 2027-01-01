import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowLeftRight,
  Download,
  Loader2,
  MapPin,
  Play,
  Trash2,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  computeNiceTimeSeriesTicks,
  formatNiceTickLabel,
} from "@/lib/insarMintpyPlot";
import {
  INSAR_TS_DEFAULT_PROFILE_SAMPLES,
  INSAR_TS_MAX_PROFILE_SAMPLES,
  INSAR_TS_MAX_PROFILE_SWATH_M,
  INSAR_TS_MIN_PROFILE_SAMPLES,
  buildProfilePathSegments,
  extractShellErrorText,
  formatProfileSamplesCsv,
  insarTsQueryProfile,
  isFiniteNumber,
  normalizeYyyyMmDd,
  resolveTsSourcePayloadArgs,
  sanitizeProfileCsvFilename,
  type InsarTsInvariantFlag,
  type InsarTsProfileSample,
  type InsarTsQueryProfileResponse,
  type InsarTsSource,
} from "@/lib/insarTsBridge";
import { emitTopToast } from "@/components/ui/TopCenterToast";

export interface TransectEndpoint {
  lat: number;
  lon: number;
}

export interface InsarProfileTransectPanelProps {
  workspaceDir: string | null;
  mintpyRelDir: string;
  source?: InsarTsSource | null;
  condaEnvPath?: string | null;
  startPoint?: TransectEndpoint | null;
  endPoint?: TransectEndpoint | null;
  onChangeStartPoint?: (pt: TransectEndpoint | null) => void;
  onChangeEndPoint?: (pt: TransectEndpoint | null) => void;
  pickingEndpoint?: "start" | "end" | null;
  onRequestPickEndpoint?: (target: "start" | "end" | null) => void;
  onInvariantFlagsChange?: (flags: InsarTsInvariantFlag[]) => void;
  onProfileResult?: (result: InsarTsQueryProfileResponse | null) => void;
  onExportCsvOverride?: (csv: string, filename: string) => void;
  /** Dense layout for Map Workbench bottom dock so curve + KPIs + controls fit without scrolling. */
  compact?: boolean;
  className?: string;
}

const DEFAULT_CHART_W = 760;
const MIN_CHART_W = 480;
const MAX_CHART_W = 1400;
const CHART_H = 228;
const [PAD_L, PAD_R, PAD_T, PAD_B] = [56, 56, 16, 30];

function clampChartWidth(rawWidth: number): number {
  return Math.max(MIN_CHART_W, Math.min(MAX_CHART_W, Math.round(rawWidth)));
}

function parseFiniteCoord(raw: string, min: number, max: number): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const num = Number(trimmed);
  if (!Number.isFinite(num) || num < min || num > max) return null;
  return num;
}

export function InsarProfileTransectPanel({
  workspaceDir,
  mintpyRelDir,
  source = null,
  condaEnvPath = null,
  startPoint = null,
  endPoint = null,
  onChangeStartPoint,
  onChangeEndPoint,
  pickingEndpoint = null,
  onRequestPickEndpoint,
  onInvariantFlagsChange,
  onProfileResult,
  onExportCsvOverride,
  compact = false,
  className,
}: InsarProfileTransectPanelProps) {
  const { t } = useI18n();
  const chartH = compact ? 142 : CHART_H;
  const [startLatText, setStartLatText] = useState(
    startPoint ? startPoint.lat.toFixed(5) : "",
  );
  const [startLonText, setStartLonText] = useState(
    startPoint ? startPoint.lon.toFixed(5) : "",
  );
  const [endLatText, setEndLatText] = useState(
    endPoint ? endPoint.lat.toFixed(5) : "",
  );
  const [endLonText, setEndLonText] = useState(
    endPoint ? endPoint.lon.toFixed(5) : "",
  );
  const [nSamples, setNSamples] = useState<number>(INSAR_TS_DEFAULT_PROFILE_SAMPLES);
  const [swathWidthM, setSwathWidthM] = useState<number>(0);
  const [epochDateText, setEpochDateText] = useState("");
  const [metric, setMetric] = useState<"cumulative_disp_mm" | "velocity_mm_yr">(
    "cumulative_disp_mm",
  );
  const [showDem, setShowDem] = useState(true);
  const [loading, setLoading] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [storedProfile, setStoredProfile] = useState<{
    data: InsarTsQueryProfileResponse;
    key: string;
  } | null>(null);
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [chartWidth, setChartWidth] = useState<number>(DEFAULT_CHART_W);
  const chartContainerRef = useRef<HTMLDivElement | null>(null);
  const requestGenRef = useRef(0);
  const lastCommittedStartRef = useRef<{ lat: number; lon: number } | null>(startPoint);
  const lastCommittedEndRef = useRef<{ lat: number; lon: number } | null>(endPoint);
  const mountedRef = useRef(true);

  const sourceKey =
    source?.kind === "cf_grid"
      ? `cf:${source.cfGridRelPath.trim()}`
      : `mp:${(source?.mintpyRelDir ?? mintpyRelDir) || "mintpy"}`;

  const currentRequestKey = useMemo(
    () =>
      [
        workspaceDir ?? "",
        sourceKey,
        condaEnvPath ?? "",
        startLatText.trim(),
        startLonText.trim(),
        endLatText.trim(),
        endLonText.trim(),
        String(nSamples),
        String(swathWidthM),
        epochDateText.trim(),
      ].join("|"),
    [
      condaEnvPath,
      endLatText,
      endLonText,
      epochDateText,
      sourceKey,
      nSamples,
      startLatText,
      startLonText,
      swathWidthM,
      workspaceDir,
    ],
  );

  // Strict fingerprint binding: editing any parameter immediately invalidates stale profile & CSV export.
  const profile =
    storedProfile && storedProfile.key === currentRequestKey ? storedProfile.data : null;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      requestGenRef.current += 1;
    };
  }, []);

  // Reset in-flight state, loading flag, and stale profile whenever workspace or runtime env changes.
  useEffect(() => {
    requestGenRef.current += 1;
    setLoading(false);
    setErrorMsg(null);
    setStoredProfile(null);
    setHoverIdx(null);
    onInvariantFlagsChange?.([]);
    onProfileResult?.(null);
  }, [condaEnvPath, sourceKey, onInvariantFlagsChange, onProfileResult, workspaceDir]);

  // Clear parent invariant flags whenever inputs diverge from the stored profile key.
  useEffect(() => {
    if (storedProfile && storedProfile.key !== currentRequestKey) {
      onInvariantFlagsChange?.([]);
      onProfileResult?.(null);
    }
  }, [currentRequestKey, onInvariantFlagsChange, onProfileResult, storedProfile]);

  // Sync external map-picked endpoints only when they actually change from what was committed.
  useEffect(() => {
    if (startPoint && isFiniteNumber(startPoint.lat) && isFiniteNumber(startPoint.lon)) {
      const prev = lastCommittedStartRef.current;
      if (
        !prev ||
        Math.abs(prev.lat - startPoint.lat) > 1e-9 ||
        Math.abs(prev.lon - startPoint.lon) > 1e-9
      ) {
        lastCommittedStartRef.current = startPoint;
        setStartLatText(startPoint.lat.toFixed(5));
        setStartLonText(startPoint.lon.toFixed(5));
      }
    } else if (startPoint === null && lastCommittedStartRef.current !== null && onChangeStartPoint) {
      lastCommittedStartRef.current = null;
      setStartLatText("");
      setStartLonText("");
    }
  }, [startPoint, onChangeStartPoint]);

  useEffect(() => {
    if (endPoint && isFiniteNumber(endPoint.lat) && isFiniteNumber(endPoint.lon)) {
      const prev = lastCommittedEndRef.current;
      if (
        !prev ||
        Math.abs(prev.lat - endPoint.lat) > 1e-9 ||
        Math.abs(prev.lon - endPoint.lon) > 1e-9
      ) {
        lastCommittedEndRef.current = endPoint;
        setEndLatText(endPoint.lat.toFixed(5));
        setEndLonText(endPoint.lon.toFixed(5));
      }
    } else if (endPoint === null && lastCommittedEndRef.current !== null && onChangeEndPoint) {
      lastCommittedEndRef.current = null;
      setEndLatText("");
      setEndLonText("");
    }
  }, [endPoint, onChangeEndPoint]);

  useEffect(() => {
    const el = chartContainerRef.current;
    if (!el || !profile) return;
    const updateWidth = (w: number) => {
      if (!Number.isFinite(w) || w <= 0) return;
      const next = clampChartWidth(w);
      setChartWidth((prev) => (prev === next ? prev : next));
    };
    const rect = el.getBoundingClientRect();
    if (rect.width > 0) updateWidth(rect.width);
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (entry) updateWidth(entry.contentRect.width);
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [profile]);

  const commitStart = (latStr: string, lonStr: string) => {
    const lat = parseFiniteCoord(latStr, -90, 90);
    const lon = parseFiniteCoord(lonStr, -180, 180);
    if (lat !== null && lon !== null) {
      const next = { lat, lon };
      lastCommittedStartRef.current = next;
      onChangeStartPoint?.(next);
    }
  };

  const commitEnd = (latStr: string, lonStr: string) => {
    const lat = parseFiniteCoord(latStr, -90, 90);
    const lon = parseFiniteCoord(lonStr, -180, 180);
    if (lat !== null && lon !== null) {
      const next = { lat, lon };
      lastCommittedEndRef.current = next;
      onChangeEndPoint?.(next);
    }
  };

  const handleSwap = () => {
    const nextStartLat = endLatText;
    const nextStartLon = endLonText;
    const nextEndLat = startLatText;
    const nextEndLon = startLonText;
    setStartLatText(nextStartLat);
    setStartLonText(nextStartLon);
    setEndLatText(nextEndLat);
    setEndLonText(nextEndLon);
    commitStart(nextStartLat, nextStartLon);
    commitEnd(nextEndLat, nextEndLon);
  };

  const handleClear = () => {
    requestGenRef.current += 1;
    lastCommittedStartRef.current = null;
    lastCommittedEndRef.current = null;
    setLoading(false);
    setStartLatText("");
    setStartLonText("");
    setEndLatText("");
    setEndLonText("");
    setEpochDateText("");
    setErrorMsg(null);
    setStoredProfile(null);
    setHoverIdx(null);
    onChangeStartPoint?.(null);
    onChangeEndPoint?.(null);
    onRequestPickEndpoint?.(null);
    onInvariantFlagsChange?.([]);
    onProfileResult?.(null);
  };

  const handleRunProfile = async () => {
    setErrorMsg(null);
    if (!workspaceDir || !workspaceDir.trim()) {
      setStoredProfile(null);
      onInvariantFlagsChange?.([]);
      onProfileResult?.(null);
      setErrorMsg(t("panels.hyp3.tsProfileRequiresWorkspace"));
      return;
    }
    const sLat = parseFiniteCoord(startLatText, -90, 90);
    const sLon = parseFiniteCoord(startLonText, -180, 180);
    const eLat = parseFiniteCoord(endLatText, -90, 90);
    const eLon = parseFiniteCoord(endLonText, -180, 180);
    if (
      sLat === null ||
      sLon === null ||
      eLat === null ||
      eLon === null ||
      (Math.abs(sLat - eLat) < 1e-12 && Math.abs(sLon - eLon) < 1e-12)
    ) {
      setStoredProfile(null);
      onInvariantFlagsChange?.([]);
      onProfileResult?.(null);
      setErrorMsg(t("panels.hyp3.tsProfileInvalidCoords"));
      return;
    }
    const trimmedEpoch = epochDateText.trim();
    const normalizedEpoch = trimmedEpoch ? normalizeYyyyMmDd(trimmedEpoch) : null;
    if (trimmedEpoch && !normalizedEpoch) {
      setStoredProfile(null);
      onInvariantFlagsChange?.([]);
      onProfileResult?.(null);
      setErrorMsg(t("panels.hyp3.tsStepDateInvalid"));
      return;
    }

    lastCommittedStartRef.current = { lat: sLat, lon: sLon };
    lastCommittedEndRef.current = { lat: eLat, lon: eLon };
    onChangeStartPoint?.({ lat: sLat, lon: sLon });
    onChangeEndPoint?.({ lat: eLat, lon: eLon });
    onRequestPickEndpoint?.(null);

    const requestKey = currentRequestKey;
    const reqId = (requestGenRef.current += 1);
    setLoading(true);
    try {
      const resp = await insarTsQueryProfile({
        workspace_dir: workspaceDir.trim(),
        conda_env_path: condaEnvPath,
        ...resolveTsSourcePayloadArgs(source, mintpyRelDir),
        start_lat: sLat,
        start_lon: sLon,
        end_lat: eLat,
        end_lon: eLon,
        n_samples: nSamples,
        swath_width_m: swathWidthM,
        ...(normalizedEpoch ? { epoch_date: normalizedEpoch } : {}),
      });
      if (!mountedRef.current || requestGenRef.current !== reqId) return;
      setStoredProfile({ data: resp, key: requestKey });
      setHoverIdx(null);
      onInvariantFlagsChange?.(resp.invariant_flags);
      onProfileResult?.(resp);
    } catch (err) {
      if (!mountedRef.current || requestGenRef.current !== reqId) return;
      setStoredProfile(null);
      setHoverIdx(null);
      onInvariantFlagsChange?.([]);
      onProfileResult?.(null);
      const msg = extractShellErrorText(err);
      setErrorMsg(t("panels.hyp3.tsProfileErrorPrefix", { message: msg }));
    } finally {
      if (mountedRef.current && requestGenRef.current === reqId) {
        setLoading(false);
      }
    }
  };

  const handleExportCsv = () => {
    if (!profile || profile.samples.length === 0) return;
    const csv = formatProfileSamplesCsv(profile);
    const filename = sanitizeProfileCsvFilename(profile.epoch_date);
    if (onExportCsvOverride) {
      onExportCsvOverride(csv, filename);
      emitTopToast({ tone: "success", text: t("panels.hyp3.tsProfileExportCsvDone") });
      return;
    }
    try {
      const blob = new Blob([csv], { type: "text/csv;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = filename;
      a.style.display = "none";
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      URL.revokeObjectURL(url);
      emitTopToast({ tone: "success", text: t("panels.hyp3.tsProfileExportCsvDone") });
    } catch {
      // ignore download errors in headless environment
    }
  };

  const geometry = useMemo(() => {
    if (!profile || profile.samples.length === 0) return null;
    const innerW = chartWidth - PAD_L - PAD_R;
    const innerH = chartH - PAD_T - PAD_B;
    const maxDist = Math.max(
      profile.total_distance_km,
      ...profile.samples.map((s) => (isFiniteNumber(s.distance_km) ? s.distance_km : 0)),
      0.001,
    );
    const mapX = (d: number) => PAD_L + (Math.max(0, d) / maxDist) * innerW;

    const primaryVals = profile.samples
      .filter((s) => s.valid)
      .map((s) => (metric === "velocity_mm_yr" ? s.velocity_mm_yr : s.cumulative_disp_mm))
      .filter(isFiniteNumber);

    const hasPrimary = primaryVals.length > 0;
    const nicePrimary = computeNiceTimeSeriesTicks(
      hasPrimary ? Math.min(...primaryVals, 0) : -5,
      hasPrimary ? Math.max(...primaryVals, 0) : 5,
      5,
    );
    const mapY = (v: number) =>
      PAD_T + ((nicePrimary.max - v) / (nicePrimary.max - nicePrimary.min)) * innerH;

    const demVals = showDem
      ? profile.samples
          .filter((s) => s.valid)
          .map((s) => s.dem_height_m)
          .filter(isFiniteNumber)
      : [];
    const hasDem = demVals.length > 0;
    const niceDem = hasDem
      ? computeNiceTimeSeriesTicks(Math.min(...demVals), Math.max(...demVals), 4)
      : null;
    const mapDemY = (v: number) =>
      niceDem
        ? PAD_T + ((niceDem.max - v) / (niceDem.max - niceDem.min)) * innerH
        : PAD_T + innerH;

    const points = profile.samples.map((s) => {
      const val = metric === "velocity_mm_yr" ? s.velocity_mm_yr : s.cumulative_disp_mm;
      const validPrimary = s.valid && isFiniteNumber(val);
      const validDem = s.valid && isFiniteNumber(s.dem_height_m) && niceDem !== null;
      return {
        sample: s,
        x: mapX(s.distance_km),
        y: validPrimary ? mapY(val) : null,
        value: validPrimary ? val : null,
        demY: validDem ? mapDemY(s.dem_height_m as number) : null,
        demValue: s.valid && isFiniteNumber(s.dem_height_m) ? s.dem_height_m : null,
        validPrimary,
        validDem,
      };
    });

    const primaryPath = buildProfilePathSegments(
      points.map((p) => ({ x: p.x, y: p.y, valid: p.validPrimary })),
    );
    const demPath = hasDem
      ? buildProfilePathSegments(
          points.map((p) => ({ x: p.x, y: p.demY, valid: p.validDem })),
        )
      : "";

    const xTicks = [0, 0.25, 0.5, 0.75, 1].map((frac) => ({
      x: PAD_L + frac * innerW,
      label: (maxDist * frac).toFixed(maxDist >= 10 ? 1 : 2),
    }));

    const yTicks = nicePrimary.ticks.map((v) => ({
      val: v,
      y: mapY(v),
      label: formatNiceTickLabel(v, nicePrimary.step),
    }));

    const demTicks = niceDem
      ? niceDem.ticks.map((v) => ({
          val: v,
          y: mapDemY(v),
          label: formatNiceTickLabel(v, niceDem.step),
        }))
      : [];

    const hasInvalidGaps = profile.samples.some((s) => !s.valid);
    const aliasingPoints = points.filter(
      (p) =>
        p.validPrimary &&
        (p.sample.aliasing_risk === "warn" || p.sample.aliasing_risk === "exceeded"),
    );

    return {
      points,
      primaryPath,
      demPath,
      hasPrimary,
      hasDem,
      xTicks,
      yTicks,
      demTicks,
      zeroY: mapY(0),
      hasInvalidGaps,
      aliasingPoints,
    };
  }, [chartH, chartWidth, metric, profile, showDem]);

  const activeHover: InsarTsProfileSample | null =
    profile && hoverIdx !== null && hoverIdx >= 0 && hoverIdx < profile.samples.length
      ? profile.samples[hoverIdx]
      : null;

  return (
    <div data-testid="insar-profile-transect-panel" className={cn(compact ? "space-y-2" : "space-y-3", className)}>
      {/* Controls Grid */}
      <div className={cn("grid grid-cols-1 lg:grid-cols-[minmax(0,1fr)_auto] rounded-sp-sm border border-sp-line bg-sp-surface", compact ? "gap-1.5 p-2" : "gap-2.5 p-2.5")}>
        <div className="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 gap-2 min-w-0">
          {/* Start endpoint */}
          <div className="min-w-0 space-y-1">
            <div className="flex items-center justify-between gap-1">
              <span className="text-xs font-medium text-sp-text-secondary">
                {t("panels.hyp3.tsProfileStartLabel")}
              </span>
              {onRequestPickEndpoint && (
                <button
                  type="button"
                  data-testid="insar-profile-pick-start-btn"
                  onClick={() =>
                    onRequestPickEndpoint(pickingEndpoint === "start" ? null : "start")
                  }
                  className={cn(
                    "inline-flex items-center gap-0.5 rounded-sp-sm px-1.5 py-0.5 text-xs font-medium cursor-pointer",
                    pickingEndpoint === "start"
                      ? "border border-sp-accent bg-sp-surface text-sp-text underline"
                      : "text-sp-text-muted hover:text-sp-text",
                  )}
                >
                  <MapPin className="h-3 w-3" />
                  <span>
                    {pickingEndpoint === "start"
                      ? t("panels.hyp3.tsProfilePickCancelBtn")
                      : t("panels.hyp3.tsProfilePickStartBtn")}
                  </span>
                </button>
              )}
            </div>
            <div className="grid grid-cols-2 gap-1">
              <input
                type="text"
                inputMode="decimal"
                data-testid="insar-profile-start-lat"
                aria-label={`${t("panels.hyp3.tsProfileStartLabel")} ${t("panels.hyp3.tsProfileLatPlaceholder")}`}
                placeholder={t("panels.hyp3.tsProfileLatPlaceholder")}
                value={startLatText}
                onChange={(e) => setStartLatText(e.target.value)}
                onBlur={() => commitStart(startLatText, startLonText)}
                className="eo-settings-input h-7 w-full min-w-0 px-2 font-mono text-xs tabular-nums"
              />
              <input
                type="text"
                inputMode="decimal"
                data-testid="insar-profile-start-lon"
                aria-label={`${t("panels.hyp3.tsProfileStartLabel")} ${t("panels.hyp3.tsProfileLonPlaceholder")}`}
                placeholder={t("panels.hyp3.tsProfileLonPlaceholder")}
                value={startLonText}
                onChange={(e) => setStartLonText(e.target.value)}
                onBlur={() => commitStart(startLatText, startLonText)}
                className="eo-settings-input h-7 w-full min-w-0 px-2 font-mono text-xs tabular-nums"
              />
            </div>
          </div>

          {/* End endpoint */}
          <div className="min-w-0 space-y-1">
            <div className="flex items-center justify-between gap-1">
              <span className="text-xs font-medium text-sp-text-secondary">
                {t("panels.hyp3.tsProfileEndLabel")}
              </span>
              {onRequestPickEndpoint && (
                <button
                  type="button"
                  data-testid="insar-profile-pick-end-btn"
                  onClick={() =>
                    onRequestPickEndpoint(pickingEndpoint === "end" ? null : "end")
                  }
                  className={cn(
                    "inline-flex items-center gap-0.5 rounded-sp-sm px-1.5 py-0.5 text-xs font-medium cursor-pointer",
                    pickingEndpoint === "end"
                      ? "border border-sp-accent bg-sp-surface text-sp-text underline"
                      : "text-sp-text-muted hover:text-sp-text",
                  )}
                >
                  <MapPin className="h-3 w-3" />
                  <span>
                    {pickingEndpoint === "end"
                      ? t("panels.hyp3.tsProfilePickCancelBtn")
                      : t("panels.hyp3.tsProfilePickEndBtn")}
                  </span>
                </button>
              )}
            </div>
            <div className="grid grid-cols-2 gap-1">
              <input
                type="text"
                inputMode="decimal"
                data-testid="insar-profile-end-lat"
                aria-label={`${t("panels.hyp3.tsProfileEndLabel")} ${t("panels.hyp3.tsProfileLatPlaceholder")}`}
                placeholder={t("panels.hyp3.tsProfileLatPlaceholder")}
                value={endLatText}
                onChange={(e) => setEndLatText(e.target.value)}
                onBlur={() => commitEnd(endLatText, endLonText)}
                className="eo-settings-input h-7 w-full min-w-0 px-2 font-mono text-xs tabular-nums"
              />
              <input
                type="text"
                inputMode="decimal"
                data-testid="insar-profile-end-lon"
                aria-label={`${t("panels.hyp3.tsProfileEndLabel")} ${t("panels.hyp3.tsProfileLonPlaceholder")}`}
                placeholder={t("panels.hyp3.tsProfileLonPlaceholder")}
                value={endLonText}
                onChange={(e) => setEndLonText(e.target.value)}
                onBlur={() => commitEnd(endLatText, endLonText)}
                className="eo-settings-input h-7 w-full min-w-0 px-2 font-mono text-xs tabular-nums"
              />
            </div>
          </div>

          {/* Samples + Swath */}
          <div className="grid grid-cols-2 gap-2 min-w-0">
            <label className="space-y-1">
              <span className="flex items-center justify-between text-xs font-medium text-sp-text-secondary">
                <span>{t("panels.hyp3.tsProfileSamplesLabel")}</span>
                <span className="font-mono tabular-nums text-sp-text">{nSamples}</span>
              </span>
              <input
                type="range"
                data-testid="insar-profile-samples-slider"
                min={INSAR_TS_MIN_PROFILE_SAMPLES}
                max={INSAR_TS_MAX_PROFILE_SAMPLES}
                value={nSamples}
                onChange={(e) => setNSamples(Number(e.target.value))}
                className="w-full accent-sp-accent cursor-pointer"
              />
            </label>
            <label className="space-y-1">
              <span className="flex items-center justify-between gap-1 text-xs font-medium text-sp-text-secondary">
                <span>{t("panels.hyp3.tsProfileSwathLabel")}</span>
                {profile &&
                  isFiniteNumber(profile.effective_swath_width_m) &&
                  Math.abs(profile.effective_swath_width_m - profile.swath_width_m) > 0.5 && (
                    <span
                      data-testid="insar-profile-effective-swath"
                      className="font-mono text-xs text-sp-warning-text tabular-nums"
                    >
                      {t("panels.hyp3.tsProfileEffectiveSwath", {
                        value: profile.effective_swath_width_m.toFixed(0),
                      })}
                    </span>
                  )}
              </span>
              <input
                type="number"
                data-testid="insar-profile-swath-input"
                min={0}
                max={INSAR_TS_MAX_PROFILE_SWATH_M}
                step={50}
                value={swathWidthM}
                onChange={(e) => {
                  const val = Number(e.target.value);
                  setSwathWidthM(
                    Number.isFinite(val)
                      ? Math.max(0, Math.min(INSAR_TS_MAX_PROFILE_SWATH_M, val))
                      : 0,
                  );
                }}
                className="eo-settings-input h-7 w-full px-2 font-mono text-xs tabular-nums"
              />
            </label>
          </div>

          {/* Optional Epoch */}
          <label className="space-y-1">
            <span className="block text-xs font-medium text-sp-text-secondary">
              {t("panels.hyp3.tsProfileEpochLabel")}
            </span>
            <input
              type="text"
              data-testid="insar-profile-epoch-input"
              placeholder={t("panels.hyp3.tsProfileEpochPlaceholder")}
              value={epochDateText}
              onChange={(e) => setEpochDateText(e.target.value)}
              className="eo-settings-input h-7 w-full px-2 font-mono text-xs tabular-nums"
            />
          </label>
        </div>

        {/* Action buttons */}
        <div className="flex flex-wrap lg:flex-col justify-end gap-1.5 shrink-0">
          <button
            type="button"
            data-testid="insar-profile-run-btn"
            disabled={loading}
            onClick={() => void handleRunProfile()}
            className="eo-settings-btn-primary h-7 px-3 text-xs disabled:opacity-50"
          >
            {loading ? (
              <>
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
                <span>{t("panels.hyp3.tsProfileRunningBtn")}</span>
              </>
            ) : (
              <>
                <Play className="h-3.5 w-3.5" strokeWidth={1.75} />
                <span>{t("panels.hyp3.tsProfileRunBtn")}</span>
              </>
            )}
          </button>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              data-testid="insar-profile-swap-btn"
              onClick={handleSwap}
              title={t("panels.hyp3.tsProfileSwapBtn")}
              aria-label={t("panels.hyp3.tsProfileSwapBtn")}
              className="eo-settings-btn-secondary h-7 px-2 text-xs"
            >
              <ArrowLeftRight className="h-3.5 w-3.5" strokeWidth={1.75} />
            </button>
            <button
              type="button"
              data-testid="insar-profile-clear-btn"
              onClick={handleClear}
              title={t("panels.hyp3.tsProfileClearBtn")}
              aria-label={t("panels.hyp3.tsProfileClearBtn")}
              className="eo-settings-btn-secondary h-7 px-2 text-xs"
            >
              <Trash2 className="h-3.5 w-3.5" strokeWidth={1.75} />
            </button>
            <button
              type="button"
              data-testid="insar-profile-export-csv-btn"
              disabled={!profile || profile.samples.length === 0}
              onClick={handleExportCsv}
              className="eo-settings-btn-secondary h-7 px-2.5 text-xs disabled:opacity-45"
            >
              <Download className="h-3.5 w-3.5" strokeWidth={1.75} />
              <span>{t("panels.hyp3.tsProfileExportCsvBtn")}</span>
            </button>
          </div>
        </div>
      </div>

      {pickingEndpoint && (
        <div
          data-testid="insar-profile-picking-hint"
          className="rounded-sp-sm border border-sp-accent bg-sp-surface px-2.5 py-1.5 text-xs font-medium text-sp-text"
        >
          {t("panels.hyp3.tsProfilePickHint", {
            target:
              pickingEndpoint === "start"
                ? t("panels.hyp3.tsProfileStartLabel")
                : t("panels.hyp3.tsProfileEndLabel"),
          })}
        </div>
      )}

      {errorMsg && (
        <div
          role="alert"
          data-testid="insar-profile-error"
          className="rounded-sp-sm border border-sp-danger-strong/40 bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
        >
          {errorMsg}
        </div>
      )}

      {!profile && !errorMsg && (
        <div
          data-testid="insar-profile-empty-state"
          className="rounded-sp-sm border border-dashed border-sp-line bg-sp-surface/50 px-3 py-6 text-center text-xs text-sp-text-muted"
        >
          {t("panels.hyp3.tsProfileEmptyState")}
        </div>
      )}

      {profile && (
        <div className={compact ? "space-y-1.5" : "space-y-2.5"}>
          {/* Summary Bar */}
          <div
            data-testid="insar-profile-summary-bar"
            className={cn("grid grid-cols-2 sm:grid-cols-4 text-xs", compact ? "gap-1.5" : "gap-2")}
          >
            <div className={cn("rounded-sp-sm border border-sp-line bg-sp-surface px-2.5", compact ? "py-1" : "py-1.5")}>
              <div className="text-sp-text-muted">{t("panels.hyp3.tsProfileDistanceLabel")}</div>
              <div
                data-testid="insar-profile-total-distance"
                className="font-mono font-semibold tabular-nums text-sp-text"
              >
                {profile.total_distance_km.toFixed(2)} km
              </div>
            </div>
            <div className={cn("rounded-sp-sm border border-sp-line bg-sp-surface px-2.5", compact ? "py-1" : "py-1.5")}>
              <div className="text-sp-text-muted">{t("panels.hyp3.tsProfileNyquistLabel")}</div>
              <div
                data-testid="insar-profile-nyquist"
                className="font-mono font-semibold tabular-nums text-sp-text"
              >
                {isFiniteNumber(profile.nyquist_gradient_mm_per_px)
                  ? `${profile.nyquist_gradient_mm_per_px.toFixed(2)} mm/px`
                  : "--"}
              </div>
            </div>
            <div className={cn("rounded-sp-sm border border-sp-line bg-sp-surface px-2.5", compact ? "py-1" : "py-1.5")}>
              <div className="text-sp-text-muted">{t("panels.hyp3.tsProfileMaxGradLabel")}</div>
              <div
                data-testid="insar-profile-max-grad"
                className="font-mono font-semibold tabular-nums text-sp-text"
              >
                {isFiniteNumber(profile.max_adjacent_gradient_mm_per_px)
                  ? `${profile.max_adjacent_gradient_mm_per_px.toFixed(2)} mm/px`
                  : "--"}
              </div>
            </div>
            <div
              className={cn(
                "rounded-sp-sm border px-2.5",
                compact ? "py-1" : "py-1.5",
                profile.aliasing_warning_count > 0
                  ? "border-sp-warning-text/40 bg-sp-warning-bg text-sp-warning-text"
                  : "border-sp-line bg-sp-surface text-sp-text",
              )}
            >
              <div className={profile.aliasing_warning_count > 0 ? "opacity-90" : "text-sp-text-muted"}>
                {t("panels.hyp3.tsProfileAliasingCountLabel")}
              </div>
              <div
                data-testid="insar-profile-aliasing-count"
                className="font-mono font-semibold tabular-nums"
              >
                {profile.aliasing_warning_count}
              </div>
            </div>
          </div>

          {profile.aliasing_warning_count > 0 && (
            <div
              data-testid="insar-profile-aliasing-banner"
              className="flex items-start gap-2 rounded-sp-sm border border-sp-warning-text/40 bg-sp-warning-bg px-2.5 py-2 text-xs text-sp-warning-text"
            >
              <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span>
                {t("panels.hyp3.tsProfileAliasingHint", {
                  count: String(profile.aliasing_warning_count),
                })}
              </span>
            </div>
          )}

          {profile.status === "out_of_bounds" && (
            <div
              data-testid="insar-profile-status-oob"
              className="rounded-sp-sm border border-sp-danger-strong/40 bg-sp-danger-bg px-2.5 py-2 text-xs text-sp-danger-text"
            >
              {t("panels.hyp3.tsProfileOobNotice")}
            </div>
          )}

          {profile.status === "masked_nodata" && (
            <div
              data-testid="insar-profile-status-masked"
              className="rounded-sp-sm border border-sp-warning-text/40 bg-sp-warning-bg px-2.5 py-2 text-xs text-sp-warning-text"
            >
              {t("panels.hyp3.tsProfileMaskedNotice")}
            </div>
          )}

          {/* Chart */}
          {geometry && (
            <div className="rounded-sp-sm border border-sp-line bg-sp-surface p-2.5 space-y-1.5">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <div className="flex flex-wrap items-center gap-2">
                  <div className="eo-segmented-track" role="tablist">
                    <button
                      type="button"
                      role="tab"
                      aria-selected={metric === "cumulative_disp_mm"}
                      data-active={metric === "cumulative_disp_mm"}
                      data-testid="insar-profile-metric-disp-btn"
                      onClick={() => setMetric("cumulative_disp_mm")}
                      className="eo-segmented-pill whitespace-nowrap"
                    >
                      {t("panels.hyp3.tsProfileMetricDisplacement")}
                    </button>
                    <button
                      type="button"
                      role="tab"
                      aria-selected={metric === "velocity_mm_yr"}
                      data-active={metric === "velocity_mm_yr"}
                      data-testid="insar-profile-metric-vel-btn"
                      onClick={() => setMetric("velocity_mm_yr")}
                      className="eo-segmented-pill whitespace-nowrap"
                    >
                      {t("panels.hyp3.tsProfileMetricVelocity")}
                    </button>
                  </div>

                  <label className="inline-flex items-center gap-1.5 text-sp-text-secondary cursor-pointer select-none">
                    <input
                      type="checkbox"
                      data-testid="insar-profile-dem-toggle"
                      checked={showDem}
                      onChange={(e) => setShowDem(e.target.checked)}
                      className="accent-sp-accent cursor-pointer"
                    />
                    <span>{t("panels.hyp3.tsProfileShowDemToggle")}</span>
                  </label>
                </div>

                <div className="flex flex-wrap items-center gap-3 text-sp-text-secondary">
                  <span className="inline-flex items-center gap-1.5">
                    <svg className="h-3 w-5 shrink-0" viewBox="0 0 20 12" aria-hidden="true">
                      <line
                        x1={1}
                        y1={6}
                        x2={19}
                        y2={6}
                        stroke="var(--sp-accent)"
                        strokeWidth={2}
                      />
                    </svg>
                    <span>
                      {metric === "velocity_mm_yr"
                        ? t("panels.hyp3.tsProfileLegendVel")
                        : t("panels.hyp3.tsProfileLegendDisp")}
                    </span>
                  </span>
                  {showDem && geometry.hasDem && (
                    <span className="inline-flex items-center gap-1.5">
                      <svg className="h-3 w-5 shrink-0" viewBox="0 0 20 12" aria-hidden="true">
                        <line
                          x1={1}
                          y1={6}
                          x2={19}
                          y2={6}
                          stroke="var(--sp-text-muted)"
                          strokeDasharray="4,3"
                          strokeWidth={1.5}
                        />
                      </svg>
                      <span>{t("panels.hyp3.tsProfileLegendDem")}</span>
                    </span>
                  )}
                  {geometry.aliasingPoints.length > 0 && (
                    <span className="inline-flex items-center gap-1.5 text-sp-warning-text">
                      <svg className="h-3 w-3 shrink-0" viewBox="0 0 12 12" aria-hidden="true">
                        <circle cx={6} cy={6} r={3.5} fill="var(--sp-warning-text)" />
                      </svg>
                      <span>{t("panels.hyp3.tsProfileLegendAliasing")}</span>
                    </span>
                  )}
                </div>
              </div>

              <div ref={chartContainerRef} className="w-full min-w-0">
                <svg
                  data-testid="insar-profile-svg"
                  viewBox={`0 0 ${chartWidth} ${chartH}`}
                  className={cn("block w-full", compact ? "h-[142px]" : "h-[228px]", "select-none")}
                  role="img"
                  aria-label={t("panels.hyp3.tsProfileChartAria")}
                  onMouseLeave={() => setHoverIdx(null)}
                >
                  {geometry.yTicks.map((tick) => {
                    const isZero = Math.abs(tick.val) < 1e-9;
                    return (
                      <g key={`py-${tick.val}`}>
                        <line
                          x1={PAD_L}
                          x2={chartWidth - PAD_R}
                          y1={tick.y}
                          y2={tick.y}
                          stroke="var(--sp-line)"
                          strokeDasharray={isZero ? "3,3" : "2,4"}
                          strokeWidth={isZero ? 1.25 : 1}
                        />
                        <text
                          x={PAD_L - 6}
                          y={tick.y + 4}
                          textAnchor="end"
                          fontSize={11}
                          fill="var(--sp-text-muted)"
                        >
                          {tick.label}
                        </text>
                      </g>
                    );
                  })}

                  {showDem &&
                    geometry.demTicks.map((tick) => (
                      <text
                        key={`pd-${tick.val}`}
                        x={chartWidth - PAD_R + 6}
                        y={tick.y + 4}
                        textAnchor="start"
                        fontSize={10}
                        fill="var(--sp-text-muted)"
                      >
                        {tick.label}
                      </text>
                    ))}

                  {geometry.xTicks.map((tick, idx) => (
                    <text
                      key={`px-${idx}`}
                      x={tick.x}
                      y={chartH - 13}
                      textAnchor={
                        idx === 0
                          ? "start"
                          : idx === geometry.xTicks.length - 1
                            ? "end"
                            : "middle"
                      }
                      fontSize={10}
                      fill="var(--sp-text-muted)"
                    >
                      {tick.label}
                    </text>
                  ))}

                  {showDem && geometry.demPath && (
                    <path
                      data-testid="insar-profile-dem-path"
                      d={geometry.demPath}
                      fill="none"
                      stroke="var(--sp-text-muted)"
                      strokeDasharray="4,3"
                      strokeOpacity={0.75}
                      strokeWidth={1.5}
                    />
                  )}

                  {geometry.primaryPath && (
                    <path
                      data-testid="insar-profile-primary-path"
                      d={geometry.primaryPath}
                      fill="none"
                      stroke="var(--sp-accent)"
                      strokeWidth={2}
                    />
                  )}

                  {geometry.points.map((pt, idx) => {
                    if (!pt.validPrimary || pt.y === null) return null;
                    const risk = pt.sample.aliasing_risk;
                    const fill =
                      risk === "exceeded"
                        ? "var(--sp-danger-strong)"
                        : risk === "warn"
                          ? "var(--sp-warning-text)"
                          : "var(--sp-accent)";
                    const radius =
                      hoverIdx === idx
                        ? 5
                        : risk === "exceeded" || risk === "warn"
                          ? 4
                          : 2.5;
                    return (
                      <circle
                        key={`pt-${pt.sample.index}`}
                        data-testid={`insar-profile-point-${idx}`}
                        data-aliasing-risk={risk}
                        cx={pt.x}
                        cy={pt.y}
                        r={radius}
                        fill={fill}
                        className="cursor-pointer"
                        onMouseEnter={() => setHoverIdx(idx)}
                      />
                    );
                  })}

                  <text
                    x={chartWidth / 2}
                    y={chartH - 2}
                    textAnchor="middle"
                    fontSize={9}
                    fill="var(--sp-text-muted)"
                  >
                    {t("panels.hyp3.tsProfileDistanceAxis")}
                  </text>
                </svg>
              </div>

              <div className="flex flex-wrap items-center justify-between gap-2 text-xs font-mono tabular-nums text-sp-text-secondary">
                {activeHover ? (
                  <div data-testid="insar-profile-tooltip" className="flex flex-wrap gap-x-3 gap-y-0.5">
                    <span>{activeHover.distance_km.toFixed(2)} km</span>
                    <span>
                      ({isFiniteNumber(activeHover.lat) ? activeHover.lat.toFixed(4) : "--"},{" "}
                      {isFiniteNumber(activeHover.lon) ? activeHover.lon.toFixed(4) : "--"})
                    </span>
                    <span className="font-semibold text-sp-text">
                      {metric === "velocity_mm_yr"
                        ? isFiniteNumber(activeHover.velocity_mm_yr)
                          ? `${activeHover.velocity_mm_yr.toFixed(2)} mm/yr`
                          : "--"
                        : isFiniteNumber(activeHover.cumulative_disp_mm)
                          ? `${activeHover.cumulative_disp_mm.toFixed(2)} mm`
                          : "--"}
                    </span>
                    {isFiniteNumber(activeHover.dem_height_m) && (
                      <span>DEM {activeHover.dem_height_m.toFixed(1)} m</span>
                    )}
                    {isFiniteNumber(activeHover.adjacent_gradient_mm_per_px) && (
                      <span>
                        ∇ {activeHover.adjacent_gradient_mm_per_px.toFixed(2)} mm/px
                      </span>
                    )}
                  </div>
                ) : (
                  <span className="text-sp-text-muted">
                    {geometry.hasInvalidGaps ? t("panels.hyp3.tsProfileGapNote") : ""}
                  </span>
                )}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
