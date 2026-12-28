import { useEffect, useMemo, useRef, useState } from "react";
import { Crosshair, RotateCcw, TrendingDown, TrendingUp, X } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { MINTPY_PLOT_COLORS } from "@/lib/insarMintpyPlot";
import type { MintpyPixelData } from "./InsarMintpyResultPanel";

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
      if (Number.isFinite(referencePixel.correctedMm[i])) {
        refByDate.set(normalizeDateKey(referencePixel.dates[i]), referencePixel.correctedMm[i]);
      }
    }
  }
  const outDates: string[] = [];
  const outValues: number[] = [];
  for (let i = 0; i < len; i += 1) {
    const d = dates[i];
    const v = correctedMm[i];
    if (!Number.isFinite(v)) continue;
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
  lat != null && lon != null && Number.isFinite(lat) && Number.isFinite(lon)
    ? `${lat.toFixed(4)}, ${lon.toFixed(4)}`
    : "--";

const formatShortDate = (raw: string) => {
  const c = raw.replace(/[^0-9]/g, "");
  return c.length >= 8 ? `${c.slice(0, 4)}-${c.slice(4, 6)}-${c.slice(6, 8)}` : raw;
};

export interface InsarTimeSeriesDrawerProps {
  pixelData: MintpyPixelData | null;
  referencePixel: InsarTimeSeriesReferencePixel | null;
  onSetReferencePixel: (ref: InsarTimeSeriesReferencePixel) => void;
  onResetReferencePixel: () => void;
  onClose?: () => void;
  className?: string;
}

const DEFAULT_CHART_W = 760;
const MIN_CHART_W = 480;
const MAX_CHART_W = 1400;
const CHART_H = 184;
const [PAD_L, PAD_R, PAD_T, PAD_B] = [52, 16, 14, 26];

function clampChartWidth(rawWidth: number): number {
  return Math.max(MIN_CHART_W, Math.min(MAX_CHART_W, Math.round(rawWidth)));
}

export function InsarTimeSeriesDrawer({
  pixelData,
  referencePixel,
  onSetReferencePixel,
  onResetReferencePixel,
  onClose,
  className,
}: InsarTimeSeriesDrawerProps) {
  const { t } = useI18n();
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [chartWidth, setChartWidth] = useState<number>(DEFAULT_CHART_W);
  const chartContainerRef = useRef<HTMLDivElement | null>(null);

  const isValidPixel =
    pixelData?.status === "ok" &&
    Array.isArray(pixelData.dates) &&
    Array.isArray(pixelData.corrected_mm) &&
    pixelData.dates.length > 0;

  useEffect(() => {
    if (!isValidPixel) return;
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
  }, [isValidPixel]);

  const series = useMemo(
    () =>
      isValidPixel && pixelData?.dates && pixelData.corrected_mm
        ? computeReReferencedSeries(pixelData.dates, pixelData.corrected_mm, referencePixel)
        : null,
    [isValidPixel, pixelData, referencePixel],
  );

  const effectiveVelocity = useMemo(() => {
    if (!series) return null;
    if (series.reReferenced) return series.velocityMmYr;
    return pixelData?.velocity_mm_yr != null && Number.isFinite(pixelData.velocity_mm_yr)
      ? pixelData.velocity_mm_yr
      : series.velocityMmYr;
  }, [pixelData?.velocity_mm_yr, series]);

  const effectiveFitRms = useMemo(() => {
    if (!series) return null;
    if (
      !series.reReferenced &&
      pixelData?.fit_rms_mm != null &&
      Number.isFinite(pixelData.fit_rms_mm)
    ) {
      return pixelData.fit_rms_mm;
    }
    const n = series.valuesMm.length;
    if (n < 2) return null;
    let sumSq = 0;
    for (let i = 0; i < n; i += 1) {
      const diff = series.valuesMm[i] - (series.trendMm[i] ?? series.valuesMm[i]);
      sumSq += diff * diff;
    }
    const rms = Math.sqrt(sumSq / n);
    return Number.isFinite(rms) ? rms : null;
  }, [pixelData?.fit_rms_mm, series]);

  const geometry = useMemo(() => {
    if (!series || series.valuesMm.length === 0) return null;
    const allY = [...series.valuesMm, ...series.trendMm, 0];
    let minY = Math.min(...allY);
    let maxY = Math.max(...allY);
    const pad = Math.abs(maxY - minY) < 1e-6 ? 5 : (maxY - minY) * 0.12;
    minY -= pad;
    maxY += pad;
    const midY = (minY + maxY) / 2;
    const innerW = chartWidth - PAD_L - PAD_R;
    const innerH = CHART_H - PAD_T - PAD_B;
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
    const points = series.valuesMm.map((v, i) => ({
      x: mapX(i),
      y: mapY(v),
      trendY: mapY(series.trendMm[i] ?? v),
      date: series.dates[i],
      valueMm: v,
    }));
    const polyPath = points.map((p, i) => `${i === 0 ? "M" : "L"}${p.x.toFixed(1)},${p.y.toFixed(1)}`).join(" ");
    const trendPath = points.map((p, i) => `${i === 0 ? "M" : "L"}${p.x.toFixed(1)},${p.trendY.toFixed(1)}`).join(" ");
    const midDateIdx = n >= 3 ? Math.floor(n / 2) : null;
    return {
      points,
      polyPath,
      trendPath,
      minY,
      midY,
      maxY,
      midYCoord: mapY(midY),
      zeroY: mapY(0),
      midDateLabel: midDateIdx != null ? formatShortDate(series.dates[midDateIdx]) : null,
      midDateX: midDateIdx != null ? points[midDateIdx].x : null,
    };
  }, [chartWidth, series]);

  if (!isValidPixel || !pixelData || !series) return null;

  const activeHover =
    geometry && hoverIdx !== null && hoverIdx >= 0 && hoverIdx < geometry.points.length
      ? geometry.points[hoverIdx]
      : null;

  const isCurrentPixelReference =
    referencePixel?.row != null &&
    pixelData.row != null &&
    referencePixel.row === pixelData.row &&
    referencePixel.col === pixelData.col;

  const handleSetAsReference = () => {
    if (!pixelData.dates || !pixelData.corrected_mm) return;
    onSetReferencePixel({
      row: pixelData.row ?? null,
      col: pixelData.col ?? null,
      lat: pixelData.lat ?? null,
      lon: pixelData.lon ?? null,
      dates: [...pixelData.dates],
      correctedMm: [...pixelData.corrected_mm],
    });
  };

  return (
    <section
      data-testid="insar-timeseries-drawer"
      aria-label={t("panels.hyp3.tsDrawerTitle")}
      className={cn("rounded-sp-md border border-sp-line bg-sp-card p-3.5 space-y-2.5", className)}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2 min-w-0">
          <h3 className="text-xs font-semibold text-sp-text">{t("panels.hyp3.tsDrawerTitle")}</h3>
          <span
            data-testid="insar-ts-drawer-coord"
            className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 font-mono text-xs tabular-nums text-sp-text-secondary"
          >
            ({formatCoord(pixelData.lat, pixelData.lon)})
          </span>
          <span
            data-testid="insar-ts-drawer-epochs"
            className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 font-mono text-xs tabular-nums text-sp-text-secondary"
          >
            {t("panels.hyp3.tsDrawerEpochsLabel")}: {series.dates.length}
          </span>
        </div>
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

      <div
        data-testid="insar-ts-drawer-layout"
        className="grid grid-cols-1 lg:grid-cols-[260px_minmax(0,1fr)] gap-4 items-stretch"
      >
        <div className="flex flex-col justify-between gap-2.5">
          <div className="space-y-1.5">
            <div className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5">
              <span className="text-xs text-sp-text-muted">{t("panels.hyp3.tsDrawerVelocityLabel")}</span>
              <span
                data-testid="insar-ts-drawer-velocity"
                className="flex items-center gap-1 font-mono text-xs font-semibold tabular-nums text-sp-text"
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

            <div className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5">
              <span className="text-xs text-sp-text-muted">{t("panels.hyp3.tsDrawerTempCohLabel")}</span>
              <span
                data-testid="insar-ts-drawer-coh"
                className="font-mono text-xs font-semibold tabular-nums text-sp-text"
              >
                {pixelData.temporal_coherence != null && Number.isFinite(pixelData.temporal_coherence)
                  ? pixelData.temporal_coherence.toFixed(3)
                  : "--"}
              </span>
            </div>

            <div className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5">
              <span className="text-xs text-sp-text-muted">{t("panels.hyp3.tsDrawerFitRmsLabel")}</span>
              <span
                data-testid="insar-ts-drawer-rms"
                className="font-mono text-xs font-semibold tabular-nums text-sp-text"
              >
                {effectiveFitRms != null ? `${effectiveFitRms.toFixed(2)} mm` : "--"}
              </span>
            </div>
          </div>

          <div className="space-y-1.5 rounded-sp-sm border border-sp-line bg-sp-surface p-2">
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
                    <span>{t("panels.hyp3.tsDrawerLegendTrend")}</span>
                  </span>
                </div>
              </div>

              <div ref={chartContainerRef} className="w-full min-w-0">
                <svg
                  data-testid="insar-ts-drawer-svg"
                  viewBox={`0 0 ${chartWidth} ${CHART_H}`}
                  className="block w-full h-[184px] select-none"
                  role="img"
                  aria-label={t("panels.hyp3.tsDrawerChartAria")}
                  onMouseLeave={() => setHoverIdx(null)}
                >
                  <line
                    x1={PAD_L}
                    x2={chartWidth - PAD_R}
                    y1={PAD_T}
                    y2={PAD_T}
                    stroke={MINTPY_PLOT_COLORS.grid}
                    strokeWidth={1}
                  />
                  <line
                    x1={PAD_L}
                    x2={chartWidth - PAD_R}
                    y1={geometry.midYCoord}
                    y2={geometry.midYCoord}
                    stroke={MINTPY_PLOT_COLORS.grid}
                    strokeDasharray="2,4"
                    strokeWidth={1}
                  />
                  <line
                    x1={PAD_L}
                    x2={chartWidth - PAD_R}
                    y1={CHART_H - PAD_B}
                    y2={CHART_H - PAD_B}
                    stroke={MINTPY_PLOT_COLORS.grid}
                    strokeWidth={1}
                  />
                  {geometry.zeroY >= PAD_T && geometry.zeroY <= CHART_H - PAD_B && (
                    <line
                      x1={PAD_L}
                      x2={chartWidth - PAD_R}
                      y1={geometry.zeroY}
                      y2={geometry.zeroY}
                      stroke={MINTPY_PLOT_COLORS.zeroLine}
                      strokeDasharray="3,3"
                      strokeWidth={1}
                    />
                  )}
                  <text
                    x={PAD_L - 6}
                    y={PAD_T + 4}
                    textAnchor="end"
                    fontSize={11}
                    fill={MINTPY_PLOT_COLORS.axis}
                  >
                    {geometry.maxY.toFixed(1)}
                  </text>
                  <text
                    x={PAD_L - 6}
                    y={geometry.midYCoord + 4}
                    textAnchor="end"
                    fontSize={11}
                    fill={MINTPY_PLOT_COLORS.axis}
                  >
                    {geometry.midY.toFixed(1)}
                  </text>
                  <text
                    x={PAD_L - 6}
                    y={CHART_H - PAD_B + 3}
                    textAnchor="end"
                    fontSize={11}
                    fill={MINTPY_PLOT_COLORS.axis}
                  >
                    {geometry.minY.toFixed(1)}
                  </text>
                  <text
                    x={PAD_L}
                    y={CHART_H - 6}
                    textAnchor="start"
                    fontSize={11}
                    fill={MINTPY_PLOT_COLORS.axis}
                  >
                    {formatShortDate(series.dates[0])}
                  </text>
                  {geometry.midDateLabel && geometry.midDateX != null && (
                    <text
                      x={geometry.midDateX}
                      y={CHART_H - 6}
                      textAnchor="middle"
                      fontSize={11}
                      fill={MINTPY_PLOT_COLORS.axis}
                    >
                      {geometry.midDateLabel}
                    </text>
                  )}
                  <text
                    x={chartWidth - PAD_R}
                    y={CHART_H - 6}
                    textAnchor="end"
                    fontSize={11}
                    fill={MINTPY_PLOT_COLORS.axis}
                  >
                    {formatShortDate(series.dates[series.dates.length - 1])}
                  </text>
                  <path
                    data-testid="insar-ts-drawer-trend"
                    d={geometry.trendPath}
                    fill="none"
                    stroke={MINTPY_PLOT_COLORS.fittedStroke}
                    strokeDasharray="4,3"
                    strokeWidth={1.75}
                  />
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
                      y2={CHART_H - PAD_B}
                      stroke={MINTPY_PLOT_COLORS.hoverLine}
                      strokeDasharray="2,2"
                      strokeWidth={1}
                    />
                  )}
                  {geometry.points.map((pt, idx) => (
                    <circle
                      key={pt.date}
                      data-testid={`insar-ts-point-${idx}`}
                      cx={pt.x}
                      cy={pt.y}
                      r={hoverIdx === idx ? 4.5 : 3}
                      fill={MINTPY_PLOT_COLORS.correctedFill}
                      className="cursor-pointer"
                      onMouseEnter={() => setHoverIdx(idx)}
                      onFocus={() => setHoverIdx(idx)}
                    />
                  ))}
                </svg>
              </div>

              {activeHover && (
                <div
                  data-testid="insar-ts-drawer-tooltip"
                  className="mt-1 flex items-center justify-between text-xs font-mono tabular-nums text-sp-text-secondary"
                >
                  <span>{formatShortDate(activeHover.date)}</span>
                  <span className="font-semibold text-sp-text">
                    {activeHover.valueMm >= 0 ? "+" : ""}
                    {activeHover.valueMm.toFixed(2)} mm
                  </span>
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
    </section>
  );
}
