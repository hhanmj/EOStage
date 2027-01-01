import { useEffect, useMemo, useRef, useState, type Dispatch, type SetStateAction } from "react";
import {
  AlertTriangle,
  Copy,
  Crosshair,
  MapPinOff,
  Pin,
  RotateCcw,
  Table2,
  TrendingDown,
  TrendingUp,
  X,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  MINTPY_PLOT_COLORS,
  PINNED_SERIES_COLORS,
  computeNiceTimeSeriesTicks,
  formatNiceTickLabel,
  formatPixelSeriesTsv,
  selectTimeSeriesXAxisLabelIndexes,
  type PinnedPixelSeriesInput,
} from "@/lib/insarMintpyPlot";
import {
  extractShellErrorText,
  insarTsAuditInvariants,
  insarTsWorkspaceSummary,
  isFiniteNumber,
  normalizeYyyyMmDd,
  resolveTsSourcePayloadArgs,
  type InsarTsAuditInvariantsResponse,
  type InsarTsFitModel,
  type InsarTsInvariantFlag,
  type InsarTsQueryProfileResponse,
  type InsarTsSource,
  type InsarTsWorkspaceSummaryResponse,
} from "@/lib/insarTsBridge";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import {
  extractCalendarYyyyMmDd,
  parseStrictUtcTimestamp,
  type InsarAtmosphericEpochPoint,
} from "@/shell/api/weather";
import type { MintpyPixelData } from "./InsarMintpyResultPanel";
import { InsarInvariantBadges } from "./InsarInvariantBadges";
import {
  InsarProfileTransectPanel,
  type TransectEndpoint,
} from "./InsarProfileTransectPanel";

export interface InsarTimeSeriesReferencePixel {
  row?: number | null;
  col?: number | null;
  lat?: number | null;
  lon?: number | null;
  dates: string[];
  correctedMm: number[];
}

export interface ReReferencedTimeSeriesResult {
  dates: string[];
  valuesMm: number[];
  trendMm: number[];
  velocityMmYr: number | null;
  reReferenced: boolean;
}

export function normalizeDateKey(raw: string): string {
  const digits = raw.replace(/[^0-9]/g, "");
  return digits.length >= 8 ? digits.slice(0, 8) : raw.trim();
}

function parseEpochYearFraction(raw: string): number | null {
  const clean = raw.replace(/[^0-9]/g, "");
  if (clean.length < 8) return null;
  const y = Number.parseInt(clean.slice(0, 4), 10);
  const m = Number.parseInt(clean.slice(4, 6), 10);
  const d = Number.parseInt(clean.slice(6, 8), 10);
  if (!Number.isFinite(y) || !Number.isFinite(m) || !Number.isFinite(d)) return null;
  return Date.UTC(y, Math.max(0, m - 1), Math.max(1, d)) / (365.25 * 24 * 3600 * 1000);
}

/** Pure TS OLS linear trend (mm/yr) and delta re-referencing by normalized YYYYMMDD date key. */
export function computeReReferencedSeries(
  dates: readonly string[],
  correctedMm: readonly number[],
  referencePixel: InsarTimeSeriesReferencePixel | null,
): ReReferencedTimeSeriesResult {
  const len = Math.min(dates.length, correctedMm.length);
  if (len === 0) {
    return { dates: [], valuesMm: [], trendMm: [], velocityMmYr: null, reReferenced: Boolean(referencePixel) };
  }
  const refByDate = new Map<string, number>();
  if (referencePixel) {
    const rLen = Math.min(referencePixel.dates.length, referencePixel.correctedMm.length);
    for (let i = 0; i < rLen; i += 1) {
      if (isFiniteNumber(referencePixel.correctedMm[i])) {
        refByDate.set(normalizeDateKey(referencePixel.dates[i]), referencePixel.correctedMm[i]);
      }
    }
  }
  const outDates: string[] = [];
  const outValues: number[] = [];
  for (let i = 0; i < len; i += 1) {
    const d = dates[i];
    const v = correctedMm[i];
    if (!isFiniteNumber(v)) continue;
    if (referencePixel) {
      const refVal = refByDate.get(normalizeDateKey(d));
      if (refVal === undefined) continue;
      outDates.push(d);
      outValues.push(v - refVal);
    } else {
      outDates.push(d);
      outValues.push(v);
    }
  }
  const n = outDates.length;
  if (n < 2) {
    return { dates: outDates, valuesMm: outValues, trendMm: [...outValues], velocityMmYr: null, reReferenced: Boolean(referencePixel) };
  }
  const xs = outDates.map((d, idx) => parseEpochYearFraction(d) ?? idx / 12);
  const relX = xs.map((x) => x - xs[0]);
  const meanX = relX.reduce((acc, x) => acc + x, 0) / n;
  const meanY = outValues.reduce((acc, y) => acc + y, 0) / n;
  let sxx = 0;
  let sxy = 0;
  for (let i = 0; i < n; i += 1) {
    const dx = relX[i] - meanX;
    sxx += dx * dx;
    sxy += dx * (outValues[i] - meanY);
  }
  const slope = sxx > 1e-9 ? sxy / sxx : 0;
  const intercept = meanY - slope * meanX;
  return {
    dates: outDates,
    valuesMm: outValues,
    trendMm: relX.map((x) => intercept + slope * x),
    velocityMmYr: Number.isFinite(slope) ? slope : null,
    reReferenced: Boolean(referencePixel),
  };
}

const formatCoord = (lat?: number | null, lon?: number | null) =>
  isFiniteNumber(lat) && isFiniteNumber(lon)
    ? `${lat.toFixed(4)}, ${lon.toFixed(4)}`
    : "--";

const formatShortDate = (raw: string) => {
  const c = raw.replace(/[^0-9]/g, "");
  return c.length >= 8 ? `${c.slice(0, 4)}-${c.slice(4, 6)}-${c.slice(6, 8)}` : raw;
};

const formatAxisDate = (raw: string) => {
  const c = raw.replace(/[^0-9]/g, "");
  return c.length >= 8 ? `${c.slice(2, 4)}-${c.slice(4, 6)}-${c.slice(6, 8)}` : raw;
};

export interface InsarTimeSeriesDrawerProps {
  pixelData: MintpyPixelData | null;
  referencePixel: InsarTimeSeriesReferencePixel | null;
  onSetReferencePixel: (ref: InsarTimeSeriesReferencePixel) => void;
  onResetReferencePixel: () => void;
  fitModel?: InsarTsFitModel;
  onChangeFitModel?: (model: InsarTsFitModel) => void;
  stepDate?: string;
  onChangeStepDate?: (date: string) => void;
  /** Step date actually applied to `pixelData` by the backend; used to invalidate stale step fits on edit. */
  appliedStepDate?: string | null;
  pinnedPoints?: PinnedPixelSeriesInput[];
  onChangePinnedPoints?: Dispatch<SetStateAction<PinnedPixelSeriesInput[]>>;
  workspaceDir?: string | null;
  mintpyRelDir?: string | null;
  source?: InsarTsSource | null;
  condaEnvPath?: string | null;
  activeTab?: "point" | "profile";
  onChangeActiveTab?: (tab: "point" | "profile") => void;
  transectStart?: TransectEndpoint | null;
  transectEnd?: TransectEndpoint | null;
  onChangeTransectStart?: (pt: TransectEndpoint | null) => void;
  onChangeTransectEnd?: (pt: TransectEndpoint | null) => void;
  pickingTransectEndpoint?: "start" | "end" | null;
  onRequestPickTransectEndpoint?: (target: "start" | "end" | null) => void;
  onExportProfileCsvOverride?: (csv: string, filename: string) => void;
  /** Verified per-epoch atmospheric sounding points for optional ERA5 Wet Delay overlay. */
  atmosphericSeries?: readonly InsarAtmosphericEpochPoint[] | null;
  /** Compact layout for the Map Workbench bottom dock so curve + KPIs + actions fit without scroll. */
  compact?: boolean;
  /** Flush edge-to-edge bottom dock appearance (zero outer rounded corners, side/bottom borders, or shadow). */
  docked?: boolean;
  /** Custom empty-state hint (used in Module 05 where no map canvas is directly visible). */
  emptyHint?: string;
  svgTestId?: string;
  onClose?: () => void;
  className?: string;
}

const DEFAULT_CHART_W = 760;
const MIN_CHART_W = 480;
const MAX_CHART_W = 1400;
const CHART_H = 220;
const [PAD_L, PAD_R, PAD_T, PAD_B] = [52, 16, 14, 28];

function clampChartWidth(rawWidth: number): number {
  return Math.max(MIN_CHART_W, Math.min(MAX_CHART_W, Math.round(rawWidth)));
}

function mergeInvariantFlags(
  ...groups: Array<readonly InsarTsInvariantFlag[] | undefined>
): InsarTsInvariantFlag[] {
  const seen = new Set<string>();
  const merged: InsarTsInvariantFlag[] = [];
  for (const group of groups) {
    if (!group) continue;
    for (const flag of group) {
      const key = `${flag.code}|${flag.severity}|${flag.message}`;
      if (seen.has(key)) continue;
      seen.add(key);
      merged.push(flag);
    }
  }
  return merged;
}

export function InsarTimeSeriesDrawer({
  pixelData,
  referencePixel,
  onSetReferencePixel,
  onResetReferencePixel,
  fitModel = "linear",
  onChangeFitModel,
  stepDate: controlledStepDate,
  onChangeStepDate,
  appliedStepDate,
  pinnedPoints: controlledPinnedPoints,
  onChangePinnedPoints,
  workspaceDir = null,
  mintpyRelDir = "mintpy",
  source = null,
  condaEnvPath = null,
  activeTab: controlledTab,
  onChangeActiveTab,
  transectStart = null,
  transectEnd = null,
  onChangeTransectStart,
  onChangeTransectEnd,
  pickingTransectEndpoint = null,
  onRequestPickTransectEndpoint,
  onExportProfileCsvOverride,
  atmosphericSeries = null,
  compact = false,
  docked = false,
  emptyHint,
  svgTestId = "insar-pixel-timeseries-svg",
  onClose,
  className,
}: InsarTimeSeriesDrawerProps) {
  const { t } = useI18n();
  const chartH = compact ? 156 : CHART_H;
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [chartWidth, setChartWidth] = useState<number>(DEFAULT_CHART_W);
  const [showDataTable, setShowDataTable] = useState(false);
  const [showEra5Overlay, setShowEra5Overlay] = useState(false);
  const [internalPinnedPoints, setInternalPinnedPoints] = useState<PinnedPixelSeriesInput[]>([]);
  const [internalTab, setInternalTab] = useState<"point" | "profile">("point");
  const [internalStepDate, setInternalStepDate] = useState("");
  const [profileFlags, setProfileFlags] = useState<InsarTsInvariantFlag[]>([]);
  const [activeProfileResult, setActiveProfileResult] =
    useState<InsarTsQueryProfileResponse | null>(null);
  const [auditResult, setAuditResult] = useState<InsarTsAuditInvariantsResponse | null>(null);
  const [workspaceSummary, setWorkspaceSummary] =
    useState<InsarTsWorkspaceSummaryResponse | null>(null);
  const [auditLoading, setAuditLoading] = useState(false);
  const [auditError, setAuditError] = useState<string | null>(null);
  const chartContainerRef = useRef<HTMLDivElement | null>(null);
  const auditGenRef = useRef(0);
  const mountedRef = useRef(true);

  const pinnedPoints = controlledPinnedPoints ?? internalPinnedPoints;
  const setPinnedPoints = onChangePinnedPoints ?? setInternalPinnedPoints;
  const isTabControlled = controlledTab !== undefined;
  const activeTab = isTabControlled ? controlledTab : internalTab;
  const setActiveTab = (tab: "point" | "profile") => {
    if (!isTabControlled) {
      setInternalTab(tab);
    }
    onChangeActiveTab?.(tab);
  };
  const stepDateValue = controlledStepDate ?? internalStepDate;
  const setStepDateValue = onChangeStepDate ?? setInternalStepDate;

  const isMasked = pixelData?.status === "masked_nodata";
  const isOutOfBounds = pixelData?.status === "out_of_bounds";
  const isValidPixel =
    pixelData?.status === "ok" &&
    Array.isArray(pixelData.dates) &&
    Array.isArray(pixelData.corrected_mm) &&
    pixelData.dates.length > 0;

  const resolvedMintpyRelDir = (mintpyRelDir ?? "").trim() || "mintpy";
  const resolvedSourceKey =
    source?.kind === "cf_grid"
      ? `cf:${source.cfGridRelPath.trim()}`
      : `mp:${source?.mintpyRelDir.trim() || resolvedMintpyRelDir}`;

  // Never double-subtract when the backend already applied compare_reference.
  const effectiveLocalRef =
    pixelData?.compare_reference_applied === true ? null : referencePixel;

  useEffect(() => {
    if (!isValidPixel || activeTab !== "point") return;
    const el = chartContainerRef.current;
    if (!el) return;

    const updateWidth = (rawWidth: number) => {
      if (!Number.isFinite(rawWidth) || rawWidth <= 0) return;
      const next = clampChartWidth(rawWidth);
      setChartWidth((prev) => (prev === next ? prev : next));
    };

    const initialRect = el.getBoundingClientRect();
    if (initialRect.width > 0) {
      updateWidth(initialRect.width);
    }

    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (!entry) return;
      updateWidth(entry.contentRect.width);
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [activeTab, isValidPixel]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      auditGenRef.current += 1;
    };
  }, []);

  // Reset audit output, active profile result, and discard in-flight audit requests whenever workspace or env switches.
  useEffect(() => {
    auditGenRef.current += 1;
    setAuditLoading(false);
    setAuditResult(null);
    setWorkspaceSummary(null);
    setAuditError(null);
    setProfileFlags([]);
    setActiveProfileResult(null);
    setShowEra5Overlay(false);
  }, [condaEnvPath, workspaceDir, resolvedSourceKey]);

  const series = useMemo(
    () =>
      isValidPixel && pixelData?.dates && pixelData.corrected_mm
        ? computeReReferencedSeries(pixelData.dates, pixelData.corrected_mm, effectiveLocalRef)
        : null,
    [effectiveLocalRef, isValidPixel, pixelData],
  );

  const rawByDate = useMemo(() => {
    const map = new Map<string, number>();
    if (!pixelData?.dates || !pixelData.raw_mm) return map;
    const len = Math.min(pixelData.dates.length, pixelData.raw_mm.length);
    for (let i = 0; i < len; i += 1) {
      if (isFiniteNumber(pixelData.raw_mm[i])) {
        map.set(normalizeDateKey(pixelData.dates[i]), pixelData.raw_mm[i]);
      }
    }
    return map;
  }, [pixelData?.dates, pixelData?.raw_mm]);

  const normalizedStepDate = stepDateValue.trim() ? normalizeYyyyMmDd(stepDateValue) : null;
  const awaitingValidStepDate = fitModel === "linear_step" && !normalizedStepDate;
  const stepDateMismatch =
    fitModel === "linear_step" &&
    normalizedStepDate !== null &&
    appliedStepDate !== undefined &&
    appliedStepDate !== normalizedStepDate;
  const modelMatchesResponse =
    (!pixelData?.fit_model || pixelData.fit_model === fitModel) && !stepDateMismatch;

  const explicitEmptyBackendFit =
    Array.isArray(pixelData?.fitted_mm) && pixelData.fitted_mm.length === 0;

  const fittedSeries = useMemo(() => {
    if (!series) return [];
    if (awaitingValidStepDate || !modelMatchesResponse) return [];
    if (explicitEmptyBackendFit) return [];
    if (series.reReferenced) return series.trendMm;
    if (Array.isArray(pixelData?.fitted_mm)) {
      // Honor explicit empty or mismatched backend fitted_mm instead of fabricating a local OLS trend.
      if (pixelData.fitted_mm.length !== series.valuesMm.length) return [];
      return pixelData.fitted_mm;
    }
    return series.trendMm;
  }, [awaitingValidStepDate, explicitEmptyBackendFit, modelMatchesResponse, pixelData?.fitted_mm, series]);

  const hasFittedCurve =
    fittedSeries.length > 0 &&
    fittedSeries.length === (series?.valuesMm.length ?? 0) &&
    fittedSeries.every((v) => isFiniteNumber(v));

  const effectiveVelocity = useMemo(() => {
    if (!series) return null;
    if (series.reReferenced) return series.velocityMmYr;
    if (awaitingValidStepDate || !modelMatchesResponse) return null;
    if (isFiniteNumber(pixelData?.fitted_velocity_mm_yr)) {
      return pixelData.fitted_velocity_mm_yr;
    }
    if (isFiniteNumber(pixelData?.velocity_mm_yr)) {
      return pixelData.velocity_mm_yr;
    }
    return hasFittedCurve ? series.velocityMmYr : null;
  }, [
    awaitingValidStepDate,
    hasFittedCurve,
    modelMatchesResponse,
    pixelData?.fitted_velocity_mm_yr,
    pixelData?.velocity_mm_yr,
    series,
  ]);

  const effectiveFitRms = useMemo(() => {
    if (!series) return null;
    if (awaitingValidStepDate || !modelMatchesResponse) return null;
    if (!series.reReferenced && isFiniteNumber(pixelData?.fit_rms_mm)) {
      return pixelData.fit_rms_mm;
    }
    if (!hasFittedCurve) return null;
    const n = series.valuesMm.length;
    if (n < 2) return null;
    let sumSq = 0;
    for (let i = 0; i < n; i += 1) {
      const diff = series.valuesMm[i] - fittedSeries[i];
      sumSq += diff * diff;
    }
    const rms = Math.sqrt(sumSq / n);
    return Number.isFinite(rms) ? rms : null;
  }, [awaitingValidStepDate, fittedSeries, hasFittedCurve, modelMatchesResponse, pixelData?.fit_rms_mm, series]);

  const geometry = useMemo(() => {
    if (!series || series.valuesMm.length === 0) return null;
    const pinnedYValues: number[] = [];
    for (const pin of pinnedPoints) {
      for (const v of pin.correctedMm) {
        if (isFiniteNumber(v)) pinnedYValues.push(v);
      }
    }
    const allY = [...series.valuesMm, ...fittedSeries, ...pinnedYValues, 0];
    const niceAxis = computeNiceTimeSeriesTicks(Math.min(...allY), Math.max(...allY), 5);
    const minY = niceAxis.min;
    const maxY = niceAxis.max;
    const midY = (minY + maxY) / 2;
    const innerW = chartWidth - PAD_L - PAD_R;
    const innerH = chartH - PAD_T - PAD_B;
    const n = series.valuesMm.length;
    const xs = series.dates.map((d, idx) => parseEpochYearFraction(d) ?? idx / 12);
    const xSpan = n > 1 ? xs[n - 1] - xs[0] : 0;
    const mapX = (i: number) =>
      n <= 1
        ? PAD_L + innerW / 2
        : xSpan > 1e-9
          ? PAD_L + ((xs[i] - xs[0]) / xSpan) * innerW
          : PAD_L + (i / (n - 1)) * innerW;
    const mapY = (v: number) => PAD_T + ((maxY - v) / (maxY - minY)) * innerH;
    const yTicks = niceAxis.ticks.map((val) => ({
      valueMm: val,
      y: mapY(val),
      label: formatNiceTickLabel(val, niceAxis.step),
    }));
    const points = series.valuesMm.map((v, i) => {
      const fitV = hasFittedCurve && isFiniteNumber(fittedSeries[i]) ? fittedSeries[i] : null;
      const rawV = series.reReferenced
        ? v
        : (rawByDate.get(normalizeDateKey(series.dates[i])) ?? v);
      return {
        x: mapX(i),
        y: mapY(v),
        trendY: fitV !== null ? mapY(fitV) : null,
        date: series.dates[i],
        axisLabel: formatAxisDate(series.dates[i]),
        rawMm: rawV,
        valueMm: v,
        fittedMm: fitV,
        residualMm: fitV !== null ? v - fitV : null,
      };
    });
    const xByDateKey = new Map<string, number>();
    for (const pt of points) {
      xByDateKey.set(normalizeDateKey(pt.date), pt.x);
    }
    const pinnedPolylines = pinnedPoints
      .map((pin) => {
        const coords: string[] = [];
        const len = Math.min(pin.dates.length, pin.correctedMm.length);
        for (let i = 0; i < len; i += 1) {
          const x = xByDateKey.get(normalizeDateKey(pin.dates[i]));
          const v = pin.correctedMm[i];
          if (x !== undefined && isFiniteNumber(v)) {
            coords.push(`${x.toFixed(1)},${mapY(v).toFixed(1)}`);
          }
        }
        return {
          id: pin.id,
          color: pin.color,
          pointsStr: coords.join(" "),
        };
      })
      .filter((p) => p.pointsStr.length > 0);

    const polyPath = points.map((p, i) => `${i === 0 ? "M" : "L"}${p.x.toFixed(1)},${p.y.toFixed(1)}`).join(" ");
    const trendPath = hasFittedCurve
      ? points
          .filter((p) => p.trendY !== null)
          .map((p, i) => `${i === 0 ? "M" : "L"}${p.x.toFixed(1)},${(p.trendY as number).toFixed(1)}`)
          .join(" ")
      : "";
    const xLabelIndexes = new Set(
      selectTimeSeriesXAxisLabelIndexes(points, { minGapPx: 76, maxLabels: 6 }),
    );
    return {
      points,
      polyPath,
      trendPath,
      pinnedPolylines,
      xLabelIndexes,
      yTicks,
      minY,
      midY,
      maxY,
      midYCoord: mapY(midY),
      zeroY: mapY(0),
    };
  }, [chartH, chartWidth, fittedSeries, pinnedPoints, rawByDate, series]);

  const era5Overlay = useMemo(() => {
    if (!geometry || !atmosphericSeries || atmosphericSeries.length === 0) {
      return null;
    }
    const formatSource = (sources: readonly string[]) => {
      const unique = Array.from(new Set(sources.map((s) => s.trim()).filter(Boolean)));
      if (unique.length !== 1) return "Atmospheric";
      const raw = unique[0];
      if (raw === "arco_era5") return "ARCO-ERA5";
      if (raw === "ecmwf_open_data") return "ECMWF Open Data";
      if (raw === "cds_api_v2") return "CDS ERA5";
      if (raw === "open_meteo_fallback") return "Open-Meteo";
      return raw;
    };

    const zwdByExact = new Map<string, { val: number; source: string }>();
    const zwdExactCollisions = new Set<string>();
    const zwdByDate = new Map<string, Array<{ val: number; source: string; exact: string | null }>>();
    const losByExact = new Map<string, { val: number; source: string }>();
    const losExactCollisions = new Set<string>();
    const losByDate = new Map<string, Array<{ val: number; source: string; exact: string | null }>>();
    for (const s of atmosphericSeries) {
      const key = extractCalendarYyyyMmDd(s.epoch_utc) ?? normalizeDateKey(s.epoch_utc);
      const exact = parseStrictUtcTimestamp(s.epoch_utc);
      if (isFiniteNumber(s.zwd_mm)) {
        if (exact) {
          if (zwdByExact.has(exact)) {
            zwdExactCollisions.add(exact);
            zwdByExact.delete(exact);
          } else if (!zwdExactCollisions.has(exact)) {
            zwdByExact.set(exact, { val: s.zwd_mm, source: s.source });
          }
        }
        const list = zwdByDate.get(key) ?? [];
        list.push({ val: s.zwd_mm, source: s.source, exact });
        zwdByDate.set(key, list);
      }
      if (isFiniteNumber(s.los_delay_est_mm)) {
        if (exact) {
          if (losByExact.has(exact)) {
            losExactCollisions.add(exact);
            losByExact.delete(exact);
          } else if (!losExactCollisions.has(exact)) {
            losByExact.set(exact, { val: s.los_delay_est_mm, source: s.source });
          }
        }
        const list = losByDate.get(key) ?? [];
        list.push({ val: s.los_delay_est_mm, source: s.source, exact });
        losByDate.set(key, list);
      }
    }
    const useZwd = zwdByDate.size > 0;
    const exactMap = useZwd ? zwdByExact : losByExact;
    const exactCollisions = useZwd ? zwdExactCollisions : losExactCollisions;
    const dateMap = useZwd ? zwdByDate : losByDate;
    if (dateMap.size === 0) return null;

    // Map plotted X positions by normalized key (exact UTC when available, else calendar day).
    const pointByExact = new Map<string, (typeof geometry.points)[number]>();
    const pointByDate = new Map<string, (typeof geometry.points)[number]>();
    for (const pt of geometry.points) {
      const ptExact = parseStrictUtcTimestamp(pt.date);
      if (ptExact) pointByExact.set(ptExact, pt);
      pointByDate.set(normalizeDateKey(pt.date), pt);
    }
    const fullTimeline: Array<{ raw: string; key: string; exact: string | null }> = [];
    const seenTimeline = new Set<string>();
    const sourceDates =
      pixelData?.dates && pixelData.dates.length > 0
        ? pixelData.dates
        : geometry.points.map((p) => p.date);
    for (const d of sourceDates) {
      const exact = parseStrictUtcTimestamp(d);
      const dedupeKey = exact ?? normalizeDateKey(d);
      if (!seenTimeline.has(dedupeKey)) {
        seenTimeline.add(dedupeKey);
        fullTimeline.push({ raw: d, key: normalizeDateKey(d), exact });
      }
    }

    const usedSources: string[] = [];
    let ambiguousDayCount = 0;
    const alignedEntries = fullTimeline.map(({ key, exact }) => {
      const pt = exact ? (pointByExact.get(exact) ?? null) : (pointByDate.get(key) ?? null);
      if (!pt) return null;
      let resolved: { val: number; source: string } | null = null;
      if (exact) {
        if (exactCollisions.has(exact)) {
          ambiguousDayCount += 1;
          return null;
        }
        resolved = exactMap.has(exact) ? exactMap.get(exact)! : null;
      } else {
        const sameDay = dateMap.get(key) ?? [];
        if (sameDay.length === 1) {
          resolved = { val: sameDay[0].val, source: sameDay[0].source };
        } else if (sameDay.length > 1) {
          ambiguousDayCount += 1;
          return null;
        }
      }
      if (!resolved || !isFiniteNumber(resolved.val)) {
        return null;
      }
      usedSources.push(resolved.source);
      return { pt, valueMm: resolved.val };
    });
    const finiteVals = alignedEntries
      .filter((e): e is { pt: (typeof geometry.points)[number]; valueMm: number } => e !== null)
      .map((e) => e.valueMm);
    if (finiteVals.length === 0) {
      if (ambiguousDayCount > 0) {
        return {
          path: "",
          points: [] as Array<{ x: number; y: number; valueMm: number; date: string }>,
          minMm: 0,
          maxMm: 0,
          metric: useZwd ? "zwd" : "los",
          sourceLabel: formatSource(
            atmosphericSeries.map((s) => s.source),
          ),
          ambiguousDayCount,
        };
      }
      return null;
    }

    const rawMin = Math.min(...finiteVals);
    const rawMax = Math.max(...finiteVals);
    const span = rawMax - rawMin;
    const minV = span > 1e-9 ? rawMin : rawMin - 1;
    const maxV = span > 1e-9 ? rawMax : rawMax + 1;
    const innerH = chartH - PAD_T - PAD_B;
    const mapEra5Y = (v: number) => PAD_T + ((maxV - v) / (maxV - minV)) * innerH;

    let segOpen = false;
    const dParts: string[] = [];
    const pts: Array<{ x: number; y: number; valueMm: number; date: string }> = [];
    for (const entry of alignedEntries) {
      if (!entry) {
        segOpen = false;
        continue;
      }
      const x = entry.pt.x;
      const y = mapEra5Y(entry.valueMm);
      dParts.push(`${segOpen ? "L" : "M"}${x.toFixed(1)},${y.toFixed(1)}`);
      pts.push({ x, y, valueMm: entry.valueMm, date: entry.pt.date });
      segOpen = true;
    }
    return {
      path: dParts.join(" "),
      points: pts,
      minMm: rawMin,
      maxMm: rawMax,
      metric: useZwd ? "zwd" : "los",
      sourceLabel: formatSource(usedSources),
      ambiguousDayCount,
    };
  }, [atmosphericSeries, chartH, geometry, pixelData?.dates]);

  const combinedFlags = useMemo(
    () =>
      mergeInvariantFlags(
        activeTab === "point" ? pixelData?.invariant_flags : undefined,
        activeTab === "profile" ? profileFlags : undefined,
        auditResult?.invariant_flags,
        workspaceSummary?.invariant_flags,
      ),
    [activeTab, auditResult?.invariant_flags, pixelData?.invariant_flags, profileFlags, workspaceSummary?.invariant_flags],
  );

  // Stay unmounted only when nothing is selected, no workspace is provided, and no explicit status exists.
  if (!isValidPixel && !isMasked && !isOutOfBounds && !workspaceDir && activeTab === "point") {
    return null;
  }

  const activeHover =
    geometry && hoverIdx !== null && hoverIdx >= 0 && hoverIdx < geometry.points.length
      ? geometry.points[hoverIdx]
      : null;

  const isCurrentPixelReference =
    referencePixel?.row != null &&
    pixelData?.row != null &&
    referencePixel.row === pixelData.row &&
    referencePixel.col === pixelData.col;

  const isAlreadyPinned =
    pixelData?.row != null &&
    pixelData?.col != null &&
    pinnedPoints.some((p) => p.row === pixelData.row && p.col === pixelData.col);

  const handleSetAsReference = () => {
    if (!pixelData?.dates || !pixelData.corrected_mm) return;
    onSetReferencePixel({
      row: pixelData.row ?? null,
      col: pixelData.col ?? null,
      lat: pixelData.lat ?? null,
      lon: pixelData.lon ?? null,
      dates: [...pixelData.dates],
      correctedMm: [...pixelData.corrected_mm],
    });
  };

  const handlePinCurrentPixel = () => {
    if (!pixelData || pixelData.row == null || pixelData.col == null || !series || series.dates.length === 0) {
      return;
    }
    if (isAlreadyPinned) {
      setPinnedPoints((prev) =>
        prev.filter((p) => !(p.row === pixelData.row && p.col === pixelData.col)),
      );
      return;
    }
    const nextIdx = pinnedPoints.length % PINNED_SERIES_COLORS.length;
    const id = `pin-${pixelData.row}-${pixelData.col}`;
    const label = `P${pinnedPoints.length + 1} (${pixelData.row}, ${pixelData.col})`;
    const nextPin: PinnedPixelSeriesInput = {
      id,
      label,
      color: PINNED_SERIES_COLORS[nextIdx],
      row: pixelData.row,
      col: pixelData.col,
      lat: pixelData.lat,
      lon: pixelData.lon,
      velocityMmYr: effectiveVelocity,
      velocityStdMmYr: pixelData.velocity_std_mm_yr,
      temporalCoherence: pixelData.temporal_coherence,
      demHeightM: pixelData.dem_height_m,
      dates: series.dates,
      correctedMm: series.valuesMm,
    };
    setPinnedPoints((prev) => [...prev.slice(-3), nextPin]);
  };

  const handleCopyTsv = async () => {
    if (!geometry || !pixelData) return;
    const tsv = formatPixelSeriesTsv({
      row: pixelData.row ?? 0,
      col: pixelData.col ?? 0,
      dates: geometry.points.map((p) => p.date),
      rawMm: geometry.points.map((p) => p.rawMm),
      correctedMm: geometry.points.map((p) => p.valueMm),
      fittedMm: hasFittedCurve ? geometry.points.map((p) => p.fittedMm ?? Number.NaN) : [],
      residualMm: hasFittedCurve ? geometry.points.map((p) => p.residualMm ?? Number.NaN) : [],
      lat: pixelData.lat,
      lon: pixelData.lon,
    });
    try {
      await navigator.clipboard?.writeText(tsv);
      emitTopToast({ tone: "success", text: t("panels.hyp3.inversionCopySeriesSuccess") });
    } catch {
      // Clipboard blocked in non-secure context
    }
  };

  const handleRunAudit = async () => {
    if (!workspaceDir || !workspaceDir.trim()) return;
    const gen = ++auditGenRef.current;
    setAuditLoading(true);
    setAuditError(null);
    try {
      const maxGrad = activeProfileResult?.max_adjacent_gradient_mm_per_px;
      const baseReq = {
        workspace_dir: workspaceDir.trim(),
        conda_env_path: condaEnvPath,
        ...resolveTsSourcePayloadArgs(source, resolvedMintpyRelDir),
      };
      const auditReq = {
        ...baseReq,
        ...(isFiniteNumber(maxGrad) && maxGrad >= 0
          ? { max_adjacent_gradient_mm_per_px: maxGrad }
          : {}),
      };
      const [auditResp, summaryResp] = await Promise.all([
        insarTsAuditInvariants(auditReq),
        insarTsWorkspaceSummary(baseReq),
      ]);
      if (!mountedRef.current || auditGenRef.current !== gen) return;
      setAuditResult(auditResp);
      setWorkspaceSummary(summaryResp);
    } catch (err) {
      if (!mountedRef.current || auditGenRef.current !== gen) return;
      setAuditResult(null);
      setWorkspaceSummary(null);
      setAuditError(extractShellErrorText(err));
    } finally {
      if (mountedRef.current && auditGenRef.current === gen) {
        setAuditLoading(false);
      }
    }
  };

  const stepDateInvalid =
    fitModel === "linear_step" && stepDateValue.trim().length > 0 && !normalizedStepDate;

  const rawLosSign = typeof pixelData?.los_sign === "string" ? pixelData.los_sign.trim() : "";
  const isKnownLosSign =
    rawLosSign === "positive_toward_satellite" || rawLosSign === "positive_away_from_satellite";
  const losSignLabel =
    rawLosSign === "positive_toward_satellite"
      ? t("panels.hyp3.tsLosSignToward")
      : rawLosSign === "positive_away_from_satellite"
        ? t("panels.hyp3.tsLosSignAway")
        : rawLosSign.length > 0
          ? t("panels.hyp3.tsLosSignUnknown", { value: rawLosSign })
          : t("panels.hyp3.tsLosSignMissing");

  const activeFitLegendLabel = series?.reReferenced
    ? t("panels.hyp3.tsFitLegendLinear")
    : fitModel === "linear_seasonal"
      ? t("panels.hyp3.tsFitLegendSeasonal")
      : fitModel === "linear_step"
        ? t("panels.hyp3.tsFitLegendStep")
        : t("panels.hyp3.tsFitLegendLinear");

  return (
    <section
      data-testid="insar-timeseries-drawer"
      aria-label={t("panels.hyp3.tsDrawerTitle")}
      className={cn(
        docked
          ? "w-full rounded-none border-0 shadow-none bg-sp-surface max-h-[45vh] overflow-y-auto px-3 py-2"
          : "rounded-sp-md border border-sp-line bg-sp-card",
        docked ? (compact ? "space-y-1.5" : "space-y-2") : compact ? "p-2.5 space-y-1.5" : "p-3.5 space-y-2.5",
        className,
      )}
    >
      {/* Header Row */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2 min-w-0">
          <h3 className="text-xs font-semibold text-sp-text">{t("panels.hyp3.tsDrawerTitle")}</h3>

          {/* Top-level Point vs Profile tabs */}
          <div role="tablist" aria-label={t("panels.hyp3.tsDrawerTitle")} className="eo-segmented-track">
            <button
              type="button"
              role="tab"
              aria-selected={activeTab === "point"}
              data-active={activeTab === "point"}
              data-testid="insar-ts-tab-point"
              onClick={() => setActiveTab("point")}
              className="eo-segmented-pill whitespace-nowrap"
            >
              {t("panels.hyp3.tsTabPoint")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={activeTab === "profile"}
              data-active={activeTab === "profile"}
              data-testid="insar-ts-tab-profile"
              onClick={() => setActiveTab("profile")}
              className="eo-segmented-pill whitespace-nowrap"
            >
              {t("panels.hyp3.tsTabProfile")}
            </button>
          </div>

          {activeTab === "point" && pixelData && (
            <>
              <span
                data-testid="insar-ts-drawer-coord"
                className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 font-mono text-xs tabular-nums text-sp-text-secondary"
              >
                ({formatCoord(pixelData.lat, pixelData.lon)})
              </span>
              {pixelData.row != null && pixelData.col != null && (
                <span
                  data-testid="insar-ts-drawer-pixel-index"
                  className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 font-mono text-xs tabular-nums text-sp-text-secondary"
                >
                  {t("panels.hyp3.kpiPixelIndex")}: {pixelData.row}, {pixelData.col}
                </span>
              )}
              {series && (
                <span
                  data-testid="insar-ts-drawer-epochs"
                  className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 font-mono text-xs tabular-nums text-sp-text-secondary"
                >
                  {t("panels.hyp3.tsDrawerEpochsLabel")}: {series.dates.length}
                </span>
              )}
              <span
                data-testid="insar-ts-los-sign"
                data-los-sign-known={isKnownLosSign ? "true" : "false"}
                className={cn(
                  "rounded-sp-sm border px-2 py-0.5 text-xs font-medium",
                  isKnownLosSign
                    ? "border-sp-line bg-sp-surface text-sp-text-secondary"
                    : "border-sp-danger-strong/40 bg-sp-danger-bg text-sp-danger-text",
                )}
              >
                {losSignLabel}
              </span>
            </>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {activeTab === "point" && isValidPixel && onChangeFitModel && (
            <div
              role="tablist"
              aria-label={t("panels.hyp3.inversionPixelTitle")}
              className="eo-segmented-track"
            >
              <button
                type="button"
                role="tab"
                aria-selected={fitModel === "linear"}
                data-active={fitModel === "linear"}
                data-testid="insar-fit-linear-btn"
                onClick={() => onChangeFitModel("linear")}
                className="eo-segmented-pill whitespace-nowrap"
              >
                {t("panels.hyp3.inversionFitLinear")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={fitModel === "linear_seasonal"}
                data-active={fitModel === "linear_seasonal"}
                data-testid="insar-fit-seasonal-btn"
                onClick={() => onChangeFitModel("linear_seasonal")}
                className="eo-segmented-pill whitespace-nowrap"
              >
                {t("panels.hyp3.inversionFitSeasonal")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={fitModel === "linear_step"}
                data-active={fitModel === "linear_step"}
                data-testid="insar-fit-step-btn"
                onClick={() => onChangeFitModel("linear_step")}
                className="eo-segmented-pill whitespace-nowrap"
              >
                {t("panels.hyp3.inversionFitStep")}
              </button>
            </div>
          )}

          {activeTab === "point" && isValidPixel && (
            <>
              <button
                type="button"
                data-testid="insar-pin-pixel-btn"
                disabled={pixelData?.row == null || pixelData?.col == null || !geometry}
                onClick={handlePinCurrentPixel}
                title={t("panels.hyp3.inversionPinPixelBtn")}
                className={cn(
                  "eo-settings-btn-secondary h-7 px-2 text-xs disabled:opacity-45",
                  isAlreadyPinned && "border-sp-accent text-sp-accent",
                )}
              >
                <Pin className="h-3.5 w-3.5" strokeWidth={1.75} />
                <span>
                  {isAlreadyPinned
                    ? t("panels.hyp3.inversionUnpinPixelBtn")
                    : t("panels.hyp3.inversionPinPixelBtn")}
                </span>
              </button>

              <button
                type="button"
                data-testid="insar-copy-ts-btn"
                disabled={!geometry}
                onClick={() => void handleCopyTsv()}
                title={t("panels.hyp3.inversionCopySeriesBtn")}
                aria-label={t("panels.hyp3.inversionCopySeriesBtn")}
                className="eo-settings-btn-secondary h-7 px-2 disabled:opacity-45"
              >
                <Copy className="h-3.5 w-3.5" strokeWidth={1.75} />
              </button>

              <button
                type="button"
                data-testid="insar-toggle-ts-table-btn"
                disabled={!geometry}
                aria-expanded={showDataTable}
                onClick={() => setShowDataTable((prev) => !prev)}
                title={t("panels.hyp3.inversionToggleDataTableBtn")}
                aria-label={t("panels.hyp3.inversionToggleDataTableBtn")}
                className={cn(
                  "eo-settings-btn-secondary h-7 px-2 disabled:opacity-45",
                  showDataTable && "bg-sp-selected",
                )}
              >
                <Table2 className="h-3.5 w-3.5" strokeWidth={1.75} />
              </button>

              {era5Overlay && era5Overlay.points.length > 0 && (
                <button
                  type="button"
                  data-testid="insar-ts-era5-overlay-toggle"
                  aria-pressed={showEra5Overlay}
                  onClick={() => setShowEra5Overlay((prev) => !prev)}
                  className={cn(
                    "eo-settings-btn-secondary h-7 px-2 text-xs whitespace-nowrap",
                    showEra5Overlay && "border-sp-warning-text/60 bg-sp-warning-bg text-sp-warning-text",
                  )}
                >
                  <span>
                    {t("panels.hyp3.tsEra5OverlayToggle", {
                      source: era5Overlay.sourceLabel,
                    })}
                  </span>
                </button>
              )}
            </>
          )}

          {onClose && (
            <button
              type="button"
              data-testid="insar-ts-drawer-close-btn"
              onClick={onClose}
              aria-label={t("panels.hyp3.tsDrawerCloseBtn")}
              className="eo-settings-btn-secondary h-7 w-7 !px-0"
            >
              <X className="h-3.5 w-3.5" strokeWidth={1.75} />
            </button>
          )}
        </div>
      </div>

      {/* Optional step date input when linear_step fit model is selected */}
      {activeTab === "point" && fitModel === "linear_step" && (
        <div className="flex flex-wrap items-center gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs">
          <label className="inline-flex items-center gap-2">
            <span className="font-medium text-sp-text-secondary">
              {t("panels.hyp3.tsStepDateLabel")}
            </span>
            <input
              type="text"
              data-testid="insar-fit-step-date-input"
              placeholder={t("panels.hyp3.tsStepDatePlaceholder")}
              value={stepDateValue}
              onChange={(e) => setStepDateValue(e.target.value)}
              className="eo-settings-input h-7 w-32 px-2 font-mono text-xs tabular-nums"
            />
          </label>
          {stepDateInvalid ? (
            <span data-testid="insar-fit-step-date-error" className="text-sp-danger-text">
              {t("panels.hyp3.tsStepDateInvalid")}
            </span>
          ) : awaitingValidStepDate ? (
            <span data-testid="insar-fit-step-date-prompt" className="text-sp-text-muted">
              {t("panels.hyp3.tsStepDatePrompt")}
            </span>
          ) : null}
        </div>
      )}

      {/* TAB 1: Point Time-Series */}
      {activeTab === "point" && (
        <>
          {isMasked ? (
            <div
              data-testid="insar-ts-status-masked"
              className="flex items-start gap-2.5 rounded-sp-sm border border-sp-warning-text/40 bg-sp-warning-bg px-3 py-3 text-xs text-sp-warning-text"
            >
              <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
              <div className="space-y-0.5">
                <div className="font-semibold">{t("panels.hyp3.tsStatusMaskedTitle")}</div>
                <div>{t("panels.hyp3.tsStatusMaskedDesc")}</div>
              </div>
            </div>
          ) : isOutOfBounds ? (
            <div
              data-testid="insar-ts-status-oob"
              className="flex items-start gap-2.5 rounded-sp-sm border border-sp-danger-strong/40 bg-sp-danger-bg px-3 py-3 text-xs text-sp-danger-text"
            >
              <MapPinOff className="mt-0.5 h-4 w-4 shrink-0" />
              <div className="space-y-0.5">
                <div className="font-semibold">{t("panels.hyp3.tsStatusOobTitle")}</div>
                <div>{t("panels.hyp3.tsStatusOobDesc")}</div>
              </div>
            </div>
          ) : isValidPixel && pixelData && series ? (
            <div
              data-testid="insar-ts-drawer-layout"
              className={cn(
                "grid grid-cols-1 items-stretch",
                compact ? "lg:grid-cols-[276px_minmax(0,1fr)] gap-3" : "lg:grid-cols-[260px_minmax(0,1fr)] gap-4",
              )}
            >
              <div className={cn("flex flex-col justify-between", compact ? "gap-1.5" : "gap-2.5")}>
                <div className={compact ? "space-y-1" : "space-y-1.5"}>
                  <div className={cn("flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5", compact ? "py-1" : "py-1.5")}>
                    <span className="text-xs text-sp-text-muted whitespace-nowrap">
                      {t("panels.hyp3.kpiLosVelocity")}
                    </span>
                    <span
                      data-testid="insar-ts-drawer-velocity"
                      className="flex items-center gap-1 font-mono text-xs font-semibold tabular-nums text-sp-text whitespace-nowrap shrink-0"
                    >
                      {effectiveVelocity != null ? (
                        <>
                          {effectiveVelocity < 0 ? (
                            <TrendingDown className="h-3.5 w-3.5 shrink-0 text-sp-danger-text" />
                          ) : (
                            <TrendingUp className="h-3.5 w-3.5 shrink-0 text-sp-accent-fill" />
                          )}
                          <span>{effectiveVelocity.toFixed(2)} mm/yr</span>
                        </>
                      ) : (
                        <span>--</span>
                      )}
                    </span>
                  </div>

                  {!series.reReferenced &&
                    !awaitingValidStepDate &&
                    modelMatchesResponse &&
                    isFiniteNumber(pixelData.seasonal_amplitude_mm) && (
                    <div className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5">
                      <span className="text-xs text-sp-text-muted">
                        {t("panels.hyp3.tsSeasonalAmpLabel")}
                      </span>
                      <span
                        data-testid="insar-ts-drawer-seasonal-amp"
                        className="font-mono text-xs font-semibold tabular-nums text-sp-text"
                      >
                        {pixelData.seasonal_amplitude_mm.toFixed(2)} mm
                      </span>
                    </div>
                  )}

                  {!series.reReferenced &&
                    !awaitingValidStepDate &&
                    modelMatchesResponse &&
                    isFiniteNumber(pixelData.step_offset_mm) && (
                    <div className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5">
                      <span className="text-xs text-sp-text-muted">
                        {t("panels.hyp3.tsStepOffsetLabel")}
                      </span>
                      <span
                        data-testid="insar-ts-drawer-step-offset"
                        className="font-mono text-xs font-semibold tabular-nums text-sp-text"
                      >
                        {pixelData.step_offset_mm.toFixed(2)} mm
                      </span>
                    </div>
                  )}

                  <div className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5">
                    <span className="text-xs text-sp-text-muted">
                      {t("panels.hyp3.kpiTemporalCoherence")}
                    </span>
                    <span
                      data-testid="insar-ts-drawer-coh"
                      className="font-mono text-xs font-semibold tabular-nums text-sp-text"
                    >
                      {isFiniteNumber(pixelData.temporal_coherence)
                        ? pixelData.temporal_coherence.toFixed(3)
                        : "--"}
                    </span>
                  </div>

                  <div className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5">
                    <span className="text-xs text-sp-text-muted">
                      {t("panels.hyp3.kpiFitRms")}
                    </span>
                    <span
                      data-testid="insar-ts-drawer-rms"
                      className="font-mono text-xs font-semibold tabular-nums text-sp-text"
                    >
                      {effectiveFitRms != null ? `${effectiveFitRms.toFixed(2)} mm` : "--"}
                    </span>
                  </div>

                  {isFiniteNumber(pixelData.dem_height_m) && (
                    <div className={cn("flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5", compact ? "py-1" : "py-1.5")}>
                      <span className="text-xs text-sp-text-muted">
                        {t("panels.hyp3.tsDemHeightLabel")}
                      </span>
                      <span
                        data-testid="insar-ts-drawer-dem"
                        className="font-mono text-xs font-semibold tabular-nums text-sp-text"
                      >
                        {pixelData.dem_height_m.toFixed(1)} m
                      </span>
                    </div>
                  )}

                  {(isFiniteNumber(pixelData.wavelength_m) || pixelData.orbit_direction) && (
                    <div className={cn("flex flex-wrap items-center justify-between gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 text-xs font-mono tabular-nums text-sp-text-secondary", compact ? "py-1" : "py-1.5")}>
                      {isFiniteNumber(pixelData.wavelength_m) && (
                        <span data-testid="insar-ts-drawer-wavelength">
                          λ {(pixelData.wavelength_m * 100).toFixed(2)} cm
                        </span>
                      )}
                      {pixelData.orbit_direction && (
                        <span data-testid="insar-ts-drawer-orbit" className="uppercase">
                          {pixelData.orbit_direction}
                        </span>
                      )}
                    </div>
                  )}
                </div>

                <div className={cn("space-y-1.5 rounded-sp-sm border border-sp-line bg-sp-surface", compact ? "p-1.5" : "p-2")}>
                  {referencePixel && (
                    <div
                      data-testid="insar-ts-active-ref-pill"
                      className="inline-flex w-full items-center gap-1 rounded-sp-sm border border-sp-accent-fill/40 bg-sp-selected/50 px-2 py-1 font-mono text-xs tabular-nums text-sp-text"
                    >
                      <Crosshair className="h-3 w-3 shrink-0" strokeWidth={1.75} />
                      <span className="truncate">
                        {t("panels.hyp3.tsDrawerActiveRefPill", {
                          coord: formatCoord(referencePixel.lat, referencePixel.lon),
                        })}
                      </span>
                    </div>
                  )}
                  <div className="flex flex-wrap items-center gap-1.5">
                    <button
                      type="button"
                      data-testid="insar-ts-set-ref-btn"
                      disabled={isCurrentPixelReference}
                      onClick={handleSetAsReference}
                      className="eo-settings-btn-primary h-7 flex-1 px-2.5 text-xs disabled:opacity-45"
                    >
                      <Crosshair className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                      <span className="truncate">{t("panels.hyp3.tsDrawerSetRefBtn")}</span>
                    </button>
                    {referencePixel && (
                      <button
                        type="button"
                        data-testid="insar-ts-reset-ref-btn"
                        onClick={onResetReferencePixel}
                        className="eo-settings-btn-secondary h-7 px-2.5 text-xs"
                      >
                        <RotateCcw className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                        <span>{t("panels.hyp3.tsDrawerResetRefBtn")}</span>
                      </button>
                    )}
                  </div>
                </div>
              </div>

              <div className="min-w-0 flex flex-col justify-between rounded-sp-sm border border-sp-line bg-sp-surface p-2.5">
                {geometry ? (
                  <>
                    <div className="mb-1.5 flex flex-wrap items-center justify-between gap-2 text-xs">
                      <span
                        data-testid="insar-ts-drawer-yaxis-unit"
                        className="font-mono font-medium text-sp-text-secondary"
                      >
                        {t("panels.hyp3.tsDrawerYAxisUnit")}
                      </span>
                      <div className="flex flex-wrap items-center gap-3">
                        <div
                          data-testid="insar-ts-drawer-legend"
                          className="flex flex-wrap items-center gap-3 text-sp-text-secondary"
                        >
                          <span className="inline-flex items-center gap-1.5">
                            <svg className="h-3 w-5 shrink-0" viewBox="0 0 20 12" aria-hidden="true">
                              <line
                                x1={1}
                                y1={6}
                                x2={19}
                                y2={6}
                                stroke={MINTPY_PLOT_COLORS.correctedStroke}
                                strokeWidth={2}
                              />
                              <circle cx={10} cy={6} r={3} fill={MINTPY_PLOT_COLORS.correctedFill} />
                            </svg>
                            <span>{t("panels.hyp3.tsDrawerLegendObserved")}</span>
                          </span>
                          {hasFittedCurve && (
                            <span className="inline-flex items-center gap-1.5">
                              <svg className="h-3 w-5 shrink-0" viewBox="0 0 20 12" aria-hidden="true">
                                <line
                                  x1={1}
                                  y1={6}
                                  x2={19}
                                  y2={6}
                                  stroke={MINTPY_PLOT_COLORS.fittedStroke}
                                  strokeDasharray="4,3"
                                  strokeWidth={1.75}
                                />
                              </svg>
                              <span>{activeFitLegendLabel}</span>
                            </span>
                          )}
                          {era5Overlay && era5Overlay.ambiguousDayCount > 0 && (!showEra5Overlay || era5Overlay.points.length === 0) && (
                            <span
                              data-testid="insar-ts-era5-ambiguous-note"
                              className="text-xs text-sp-warning-text"
                            >
                              {t("panels.hyp3.tsEra5AmbiguousSkipped", {
                                count: era5Overlay.ambiguousDayCount,
                              })}
                            </span>
                          )}
                          {showEra5Overlay && era5Overlay && era5Overlay.points.length > 0 && (
                            <span
                              data-testid="insar-ts-era5-legend"
                              className="inline-flex items-center gap-1.5 text-sp-warning-text"
                            >
                              <svg className="h-3 w-5 shrink-0" viewBox="0 0 20 12" aria-hidden="true">
                                <line
                                  x1={1}
                                  y1={6}
                                  x2={19}
                                  y2={6}
                                  stroke="var(--sp-warning-text)"
                                  strokeDasharray="3,2"
                                  strokeWidth={1.6}
                                />
                              </svg>
                              <span>
                                {era5Overlay.metric === "zwd"
                                  ? t("panels.hyp3.tsEra5OverlayLegendZwd", {
                                      source: era5Overlay.sourceLabel,
                                      min: era5Overlay.minMm.toFixed(1),
                                      max: era5Overlay.maxMm.toFixed(1),
                                    })
                                  : t("panels.hyp3.tsEra5OverlayLegendLos", {
                                      source: era5Overlay.sourceLabel,
                                      min: era5Overlay.minMm.toFixed(1),
                                      max: era5Overlay.maxMm.toFixed(1),
                                    })}
                              </span>
                              {era5Overlay.ambiguousDayCount > 0 && (
                                <span
                                  data-testid="insar-ts-era5-ambiguous-note"
                                  className="text-xs text-sp-warning-text"
                                >
                                  ({t("panels.hyp3.tsEra5AmbiguousSkipped", {
                                    count: era5Overlay.ambiguousDayCount,
                                  })})
                                </span>
                              )}
                            </span>
                          )}
                        </div>
                        {pinnedPoints.length > 0 && (
                          <div className="flex flex-wrap items-center gap-1">
                            {pinnedPoints.map((pin, idx) => (
                              <span
                                key={pin.id}
                                data-testid={`insar-pinned-chip-${idx + 1}`}
                                className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-card px-1.5 py-0.5 font-mono text-xs text-sp-text"
                              >
                                <span
                                  className="inline-block h-2 w-2 rounded-full"
                                  style={{ backgroundColor: pin.color }}
                                />
                                <span>{pin.label}</span>
                                <button
                                  type="button"
                                  onClick={() =>
                                    setPinnedPoints((prev) => prev.filter((p) => p.id !== pin.id))
                                  }
                                  aria-label={pin.label}
                                  className="text-sp-text-muted hover:text-sp-danger-text cursor-pointer"
                                >
                                  <X className="h-3 w-3" />
                                </button>
                              </span>
                            ))}
                          </div>
                        )}
                      </div>
                    </div>

                    <div ref={chartContainerRef} className="w-full min-w-0">
                      <svg
                        data-testid={svgTestId}
                        viewBox={`0 0 ${chartWidth} ${chartH}`}
                        className={cn("block w-full", compact ? "h-[156px]" : "h-[220px]", "select-none")}
                        role="img"
                        aria-label={t("panels.hyp3.tsDrawerChartAria")}
                        onMouseLeave={() => setHoverIdx(null)}
                      >
                        {geometry.yTicks.map((tick) => {
                          const isZero = Math.abs(tick.valueMm) < 1e-9;
                          const isEdge =
                            Math.abs(tick.y - PAD_T) < 1 || Math.abs(tick.y - (chartH - PAD_B)) < 1;
                          return (
                            <g key={`ytick-${tick.valueMm}`}>
                              <line
                                x1={PAD_L}
                                x2={chartWidth - PAD_R}
                                y1={tick.y}
                                y2={tick.y}
                                stroke={isZero ? "var(--sp-text-muted)" : "var(--sp-line)"}
                                strokeDasharray={isZero ? "3,3" : isEdge ? undefined : "2,4"}
                                strokeWidth={1}
                              />
                              <text
                                data-testid="insar-ts-drawer-ytick"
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

                        {geometry.pinnedPolylines.map((pin) => (
                          <polyline
                            key={pin.id}
                            fill="none"
                            stroke={pin.color}
                            strokeWidth={1.6}
                            strokeOpacity={0.85}
                            points={pin.pointsStr}
                          />
                        ))}

                        {geometry.trendPath && (
                          <path
                            data-testid="insar-ts-drawer-trend"
                            d={geometry.trendPath}
                            fill="none"
                            stroke={MINTPY_PLOT_COLORS.fittedStroke}
                            strokeDasharray="4,3"
                            strokeWidth={1.75}
                          />
                        )}
                        {showEra5Overlay && era5Overlay && era5Overlay.path && (
                          <g data-testid="insar-ts-era5-overlay-group">
                            <path
                              data-testid="insar-ts-era5-overlay-path"
                              d={era5Overlay.path}
                              fill="none"
                              stroke="var(--sp-warning-text)"
                              strokeDasharray="3,3"
                              strokeWidth={1.6}
                            />
                            {era5Overlay.points.map((ep, eIdx) => (
                              <circle
                                key={`era5-${ep.date}-${eIdx}`}
                                data-testid={`insar-ts-era5-point-${eIdx}`}
                                cx={ep.x}
                                cy={ep.y}
                                r={2.4}
                                fill="var(--sp-warning-text)"
                              />
                            ))}
                          </g>
                        )}
                        <path
                          data-testid="insar-ts-drawer-line"
                          d={geometry.polyPath}
                          fill="none"
                          stroke={MINTPY_PLOT_COLORS.correctedStroke}
                          strokeWidth={2}
                        />
                        {activeHover && (
                          <line
                            x1={activeHover.x}
                            x2={activeHover.x}
                            y1={PAD_T}
                            y2={chartH - PAD_B}
                            stroke="var(--sp-text-muted)"
                            strokeDasharray="2,2"
                            strokeWidth={1}
                          />
                        )}
                        {geometry.points.map((pt, idx) => (
                          <g key={pt.date}>
                            {geometry.xLabelIndexes.has(idx) && (
                              <text
                                x={pt.x}
                                y={chartH - 10}
                                textAnchor={
                                  idx === 0
                                    ? "start"
                                    : idx === geometry.points.length - 1
                                      ? "end"
                                      : "middle"
                                }
                                fontSize={10}
                                fill="var(--sp-text-muted)"
                              >
                                {pt.axisLabel}
                              </text>
                            )}
                            <circle
                              data-testid={`insar-ts-point-${idx}`}
                              cx={pt.x}
                              cy={pt.y}
                              r={hoverIdx === idx ? 4.5 : 3}
                              fill={MINTPY_PLOT_COLORS.correctedFill}
                              className="cursor-pointer"
                              onMouseEnter={() => setHoverIdx(idx)}
                              onFocus={() => setHoverIdx(idx)}
                            />
                          </g>
                        ))}
                      </svg>
                    </div>

                    <div
                      data-testid={activeHover ? "insar-ts-drawer-tooltip" : "insar-ts-drawer-tooltip-slot"}
                      className="mt-1 flex h-5 items-center justify-between text-xs font-mono tabular-nums text-sp-text-secondary"
                    >
                      {activeHover ? (
                        <>
                          <span>{formatShortDate(activeHover.date)}</span>
                          <span className="font-semibold text-sp-text">
                            {activeHover.valueMm >= 0 ? "+" : ""}
                            {activeHover.valueMm.toFixed(2)} mm
                          </span>
                        </>
                      ) : (
                        <span aria-hidden="true" />
                      )}
                    </div>

                    {showDataTable && (
                      <div
                        data-testid="insar-pixel-data-table"
                        className="mt-2 max-h-40 overflow-y-auto rounded-sp-sm border border-sp-line bg-sp-card"
                      >
                        <table className="w-full text-left font-mono text-xs tabular-nums">
                          <thead className="border-b border-sp-line bg-sp-surface text-sp-text-secondary">
                            <tr>
                              <th className="px-3 py-1.5">{t("panels.hyp3.tableColDate")}</th>
                              <th className="px-3 py-1.5 text-right">{t("panels.hyp3.tableColRaw")}</th>
                              <th className="px-3 py-1.5 text-right">{t("panels.hyp3.tableColCorr")}</th>
                              <th className="px-3 py-1.5 text-right">{t("panels.hyp3.tableColFit")}</th>
                              <th className="px-3 py-1.5 text-right">{t("panels.hyp3.tableColRes")}</th>
                            </tr>
                          </thead>
                          <tbody className="divide-y divide-sp-line">
                            {geometry.points.map((pt) => (
                              <tr key={pt.date} className="hover:bg-sp-hover">
                                <td className="px-3 py-1 text-sp-text">{pt.date}</td>
                                <td className="px-3 py-1 text-right text-sp-text-muted">
                                  {pt.rawMm.toFixed(2)}
                                </td>
                                <td className="px-3 py-1 text-right font-semibold text-sp-text">
                                  {pt.valueMm.toFixed(2)}
                                </td>
                                <td className="px-3 py-1 text-right text-sp-text-muted">
                                  {pt.fittedMm !== null ? pt.fittedMm.toFixed(2) : "--"}
                                </td>
                                <td className="px-3 py-1 text-right text-sp-text-secondary">
                                  {pt.residualMm !== null ? pt.residualMm.toFixed(2) : "--"}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    )}
                  </>
                ) : (
                  <div
                    data-testid="insar-ts-drawer-empty-overlap"
                    className="rounded-sp-sm border border-sp-line bg-sp-warning-bg px-3 py-2 text-xs text-sp-warning-text"
                  >
                    {t("panels.hyp3.tsDrawerEmptyOverlap")}
                  </div>
                )}
              </div>
            </div>
          ) : (
            <div
              data-testid="insar-ts-drawer-empty-prompt"
              className="rounded-sp-sm border border-dashed border-sp-line bg-sp-surface/50 px-3 py-4 text-center text-xs text-sp-text-muted"
            >
              {emptyHint ?? t("panels.hyp3.inversionPixelSelectPrompt")}
            </div>
          )}
        </>
      )}

      {/* TAB 2: Spatial Profile / Transect */}
      {activeTab === "profile" && (
        <InsarProfileTransectPanel
          workspaceDir={workspaceDir}
          mintpyRelDir={resolvedMintpyRelDir}
          source={source}
          condaEnvPath={condaEnvPath}
          startPoint={transectStart}
          endPoint={transectEnd}
          onChangeStartPoint={onChangeTransectStart}
          onChangeEndPoint={onChangeTransectEnd}
          pickingEndpoint={pickingTransectEndpoint}
          onRequestPickEndpoint={onRequestPickTransectEndpoint}
          onInvariantFlagsChange={setProfileFlags}
          onProfileResult={setActiveProfileResult}
          onExportCsvOverride={onExportProfileCsvOverride}
          compact={compact}
        />
      )}

      {/* Physical-Invariant Badge Strip & On-Demand Audit */}
      {(combinedFlags.length > 0 || workspaceDir || auditResult) && (
        <InsarInvariantBadges
          flags={combinedFlags}
          auditResult={auditResult}
          workspaceSummary={workspaceSummary}
          auditLoading={auditLoading}
          auditError={auditError}
          onRunAudit={workspaceDir ? () => void handleRunAudit() : undefined}
        />
      )}
    </section>
  );
}
