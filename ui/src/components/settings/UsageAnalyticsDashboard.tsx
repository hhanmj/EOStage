import React, { useEffect, useMemo, useState } from "react";
import {
  Activity,
  ChevronDown,
  ChevronUp,
  Cpu,
  Database,
  Download,
  Globe,
  Layers,
  RotateCcw,
  Share2,
  Wrench,
  ZoomIn,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { EmptyState } from "@/components/ui/EmptyState";
import { EmptyStateIcon } from "@/components/ui/EmptyStateVisuals";
import {
  FIVE_WAY_COLORS,
  FIVE_WAY_KEYS,
  MODEL_FLOW_PALETTE,
  estimateAggregateReferenceCost,
  estimateModelReferenceCost,
  formatCompactTokenCount,
  formatReferenceCostUsd,
  formatShareBytes,
  getUsageDisplayModePref,
  resolveFiveWayTokens,
  resolveSeriesPointFiveWay,
  setUsageDisplayModePref,
  type DailyUsageSeriesPoint,
  type FiveWayCategoryKey,
  type GeeQuotaStatusSummary,
  type ModelUsageBreakdownItem,
  type ProviderDownloadBreakdownRow,
  type ToolUsageBreakdownRow,
  type TopSessionUsageItem,
  type UsageAnalyticsDashboardStats,
  type UsageDisplayMode,
  type UsageTimeWindow,
} from "./usageAnalyticsModel";
import { UsageShareCardModal } from "./UsageShareCardModal";

export type {
  DailyUsageSeriesPoint,
  GeeQuotaStatusSummary,
  ModelUsageBreakdownItem,
  ProviderDownloadBreakdownRow,
  ToolUsageBreakdownRow,
  TopSessionUsageItem,
  UsageAnalyticsDashboardStats,
  UsageDisplayMode,
  UsageTimeWindow,
};

interface UsageAnalyticsDashboardProps {
  stats: UsageAnalyticsDashboardStats | null;
  loading?: boolean;
  timeWindow?: UsageTimeWindow;
  onTimeWindowChange?: (window: UsageTimeWindow) => void;
  displayMode?: UsageDisplayMode;
  onDisplayModeChange?: (mode: UsageDisplayMode) => void;
  onOpenShareCard?: () => void;
  dark?: boolean;
  formatBytes?: (bytes?: number | null) => string;
}

const TIME_WINDOWS: readonly UsageTimeWindow[] = ["day", "week", "month", "year", "all"] as const;

function buildRecentEmptySeries(window: UsageTimeWindow): DailyUsageSeriesPoint[] {
  const days: DailyUsageSeriesPoint[] = [];
  const today = new Date();
  if (window === "day") {
    const dayPrefix = today.toISOString().slice(0, 10);
    for (let h = 0; h < 24; h += 1) {
      days.push({
        date: `${dayPrefix} ${String(h).padStart(2, "0")}:00`,
        prompt_tokens: 0,
        input_new_tokens: 0,
        cached_tokens: 0,
        cache_creation_tokens: 0,
        completion_tokens: 0,
        reasoning_tokens: 0,
        runs: 0,
        download_bytes: 0,
      });
    }
    return days;
  }
  const count = window === "week" ? 7 : window === "year" ? 12 : 30;
  if (window === "year") {
    for (let i = 11; i >= 0; i -= 1) {
      const dt = new Date(Date.UTC(today.getUTCFullYear(), today.getUTCMonth() - i, 1));
      days.push({
        date: dt.toISOString().slice(0, 7),
        prompt_tokens: 0,
        input_new_tokens: 0,
        cached_tokens: 0,
        cache_creation_tokens: 0,
        completion_tokens: 0,
        reasoning_tokens: 0,
        runs: 0,
        download_bytes: 0,
      });
    }
    return days;
  }
  for (let i = count - 1; i >= 0; i -= 1) {
    const dt = new Date(
      Date.UTC(today.getUTCFullYear(), today.getUTCMonth(), today.getUTCDate() - i),
    );
    days.push({
      date: dt.toISOString().slice(0, 10),
      prompt_tokens: 0,
      input_new_tokens: 0,
      cached_tokens: 0,
      cache_creation_tokens: 0,
      completion_tokens: 0,
      reasoning_tokens: 0,
      runs: 0,
      download_bytes: 0,
    });
  }
  return days;
}

function formatAxisLabel(dateKey: string): string {
  if (dateKey.length === 16 && dateKey[10] === " ") {
    return dateKey.slice(11);
  }
  if (dateKey.length === 7) {
    return dateKey;
  }
  return dateKey.slice(5);
}

function formatSessionTimestamp(raw: string): string {
  if (!raw) return "—";
  if (raw.length >= 16 && raw.includes("T")) {
    return `${raw.slice(0, 10)} ${raw.slice(11, 16)}`;
  }
  return raw.slice(0, 16);
}

function buildCubicRibbonPath(
  x0: number,
  y0Top: number,
  y0Bot: number,
  x1: number,
  y1Top: number,
  y1Bot: number,
): string {
  const cx = (x0 + x1) / 2;
  return [
    `M ${x0.toFixed(1)} ${y0Top.toFixed(1)}`,
    `C ${cx.toFixed(1)} ${y0Top.toFixed(1)}, ${cx.toFixed(1)} ${y1Top.toFixed(1)}, ${x1.toFixed(1)} ${y1Top.toFixed(1)}`,
    `L ${x1.toFixed(1)} ${y1Bot.toFixed(1)}`,
    `C ${cx.toFixed(1)} ${y1Bot.toFixed(1)}, ${cx.toFixed(1)} ${y0Bot.toFixed(1)}, ${x0.toFixed(1)} ${y0Bot.toFixed(1)}`,
    "Z",
  ].join(" ");
}

export const UsageAnalyticsDashboard: React.FC<UsageAnalyticsDashboardProps> = ({
  stats,
  loading = false,
  timeWindow,
  onTimeWindowChange,
  displayMode: controlledDisplayMode,
  onDisplayModeChange,
  onOpenShareCard,
  dark = false,
  formatBytes = formatShareBytes,
}) => {
  const { t } = useI18n();
  const [internalWindow, setInternalWindow] = useState<UsageTimeWindow>(
    timeWindow ?? stats?.time_window ?? "month",
  );
  const activeWindow = timeWindow ?? internalWindow;

  const [internalDisplayMode, setInternalDisplayMode] = useState<UsageDisplayMode>(() =>
    getUsageDisplayModePref(),
  );
  const displayMode = controlledDisplayMode ?? internalDisplayMode;

  const [chartMode, setChartMode] = useState<"tokens" | "downloads">("tokens");
  const [hoveredDayIndex, setHoveredDayIndex] = useState<number | null>(null);
  const [brushDragAnchor, setBrushDragAnchor] = useState<number | null>(null);
  const [brushSelection, setBrushSelection] = useState<[number, number] | null>(null);
  const [zoomRange, setZoomRange] = useState<[number, number] | null>(null);

  const [hoveredModelIndex, setHoveredModelIndex] = useState<number | null>(null);
  const [hoveredCategoryKey, setHoveredCategoryKey] = useState<FiveWayCategoryKey | null>(null);
  const [expandProviders, setExpandProviders] = useState(false);
  const [expandTools, setExpandTools] = useState(false);
  const [localShareOpen, setLocalShareOpen] = useState(false);

  useEffect(() => {
    if (brushDragAnchor === null || typeof window === "undefined") return;
    const clearDrag = () => setBrushDragAnchor(null);
    window.addEventListener("mouseup", clearDrag);
    return () => window.removeEventListener("mouseup", clearDrag);
  }, [brushDragAnchor]);

  const handleSelectWindow = (next: UsageTimeWindow) => {
    setBrushSelection(null);
    setZoomRange(null);
    setHoveredDayIndex(null);
    if (onTimeWindowChange) {
      onTimeWindowChange(next);
    } else {
      setInternalWindow(next);
    }
  };

  const handleSelectDisplayMode = (next: UsageDisplayMode) => {
    setUsageDisplayModePref(next);
    if (onDisplayModeChange) {
      onDisplayModeChange(next);
    } else {
      setInternalDisplayMode(next);
    }
  };

  const categoryLabels = useMemo<Record<FiveWayCategoryKey, string>>(
    () => ({
      inputNew: t("settings.usageStats.taxonomyInputNew"),
      cacheRead: t("settings.usageStats.taxonomyCacheRead"),
      cacheCreation: t("settings.usageStats.taxonomyCacheCreation"),
      output: t("settings.usageStats.taxonomyOutput"),
      reasoning: t("settings.usageStats.taxonomyReasoning"),
    }),
    [t],
  );

  const windowPillLabel = (w: UsageTimeWindow): string => {
    switch (w) {
      case "day":
        return t("settings.usageStats.windowDay");
      case "week":
        return t("settings.usageStats.windowWeek");
      case "month":
        return t("settings.usageStats.windowMonth");
      case "year":
        return t("settings.usageStats.windowYear");
      default:
        return t("settings.usageStats.windowAll");
    }
  };

  const emptyChartMessage = useMemo(() => {
    switch (activeWindow) {
      case "day":
        return t("settings.usageStats.emptyWindowDay");
      case "week":
        return t("settings.usageStats.emptyWindowWeek");
      case "year":
        return t("settings.usageStats.emptyWindowYear");
      case "all":
        return t("settings.usageStats.emptyWindowAll");
      default:
        return t("settings.usageStats.emptyDailyChart");
    }
  }, [activeWindow, t]);

  const fiveWay = useMemo(() => resolveFiveWayTokens(stats), [stats]);
  const aggregateCost = useMemo(
    () => estimateAggregateReferenceCost(stats?.model_breakdown),
    [stats?.model_breakdown],
  );

  const fullSeries = useMemo<DailyUsageSeriesPoint[]>(() => {
    if (stats?.daily_series && stats.daily_series.length > 0) {
      return stats.daily_series;
    }
    return buildRecentEmptySeries(activeWindow);
  }, [stats?.daily_series, activeWindow]);

  const effectiveZoom = useMemo<[number, number] | null>(() => {
    if (!zoomRange) return null;
    const maxIdx = Math.max(0, fullSeries.length - 1);
    const start = Math.max(0, Math.min(zoomRange[0], maxIdx));
    const end = Math.max(start, Math.min(zoomRange[1], maxIdx));
    if (start === 0 && end === maxIdx) return null;
    return [start, end];
  }, [zoomRange, fullSeries.length]);

  const series = useMemo<DailyUsageSeriesPoint[]>(() => {
    if (!effectiveZoom) return fullSeries;
    return fullSeries.slice(effectiveZoom[0], effectiveZoom[1] + 1);
  }, [fullSeries, effectiveZoom]);

  const seriesFiveWay = useMemo(
    () => series.map((pt) => resolveSeriesPointFiveWay(pt)),
    [series],
  );

  const hasChartData = useMemo(() => {
    if (chartMode === "tokens") {
      return series.some(
        (d, idx) => seriesFiveWay[idx].total > 0 || d.runs > 0,
      );
    }
    return series.some((d) => d.download_bytes > 0);
  }, [series, seriesFiveWay, chartMode]);

  const maxChartValue = useMemo(() => {
    if (chartMode === "tokens") {
      return Math.max(1, ...seriesFiveWay.map((c) => c.total));
    }
    return Math.max(1, ...series.map((d) => d.download_bytes));
  }, [series, seriesFiveWay, chartMode]);

  const normalizedBrush = useMemo<[number, number] | null>(() => {
    if (!brushSelection || series.length === 0) return null;
    const maxIdx = series.length - 1;
    const lo = Math.max(0, Math.min(brushSelection[0], brushSelection[1], maxIdx));
    const hi = Math.max(0, Math.min(Math.max(brushSelection[0], brushSelection[1]), maxIdx));
    return [lo, hi];
  }, [brushSelection, series.length]);

  const lensSummary = useMemo(() => {
    if (!normalizedBrush) return null;
    const [lo, hi] = normalizedBrush;
    let runs = 0;
    let tokens = 0;
    let promptTotal = 0;
    let cacheRead = 0;
    let downloadBytes = 0;
    for (let i = lo; i <= hi; i += 1) {
      const pt = series[i];
      const fw = seriesFiveWay[i];
      if (!pt || !fw) continue;
      runs += pt.runs;
      tokens += fw.total;
      promptTotal += fw.promptTotal;
      cacheRead += fw.cacheRead;
      downloadBytes += pt.download_bytes;
    }
    const cachePct = promptTotal > 0 ? ((cacheRead / promptTotal) * 100).toFixed(1) : "0.0";
    return {
      startLabel: series[lo]?.date ?? "",
      endLabel: series[hi]?.date ?? "",
      runs,
      tokens,
      cachePct,
      downloadBytes,
      canZoom: hi - lo < series.length - 1,
    };
  }, [normalizedBrush, series, seriesFiveWay]);

  // Confluence flow model nodes (Top 5 + Other)
  const confluenceModels = useMemo(() => {
    const rows = [...(stats?.model_breakdown ?? [])]
      .filter((r) => r.total_tokens > 0)
      .sort((a, b) => b.total_tokens - a.total_tokens);
    if (rows.length === 0) return [];
    const top = rows.slice(0, 5);
    const rest = rows.slice(5);
    const unpricedLabel = t("settings.usageStats.unpricedBadge");
    const items = top.map((r, idx) => {
      const est = estimateModelReferenceCost(r);
      return {
        key: r.route,
        label: r.route,
        tokens: r.total_tokens,
        runs: r.run_count,
        color: MODEL_FLOW_PALETTE[idx % MODEL_FLOW_PALETTE.length],
        costText: formatReferenceCostUsd(est.costUsd, unpricedLabel),
      };
    });
    if (rest.length > 0) {
      const restCost = estimateAggregateReferenceCost(rest);
      items.push({
        key: "__other__",
        label: t("settings.usageStats.otherModels", { count: rest.length }),
        tokens: rest.reduce((acc, r) => acc + r.total_tokens, 0),
        runs: rest.reduce((acc, r) => acc + r.run_count, 0),
        color: MODEL_FLOW_PALETTE[5],
        costText: formatReferenceCostUsd(restCost.pricedCostUsd, unpricedLabel),
      });
    }
    const total = items.reduce((acc, item) => acc + item.tokens, 0);
    return items.map((item) => ({
      ...item,
      ratio: total > 0 ? item.tokens / total : 0,
    }));
  }, [stats?.model_breakdown, t]);

  // Confluence SVG layout computation
  const confluenceLayout = useMemo(() => {
    const svgW = 620;
    const svgH = 216;
    const topPad = 14;
    const usableH = svgH - topPad * 2;
    const leftX = 160;
    const leftNodeW = 10;
    const centerX = 304;
    const centerW = 12;
    const rightX = 450;
    const rightNodeW = 10;

    const totalModelTokens = confluenceModels.reduce((acc, m) => acc + m.tokens, 0);
    const modelGap = 6;
    const modelAvailH = Math.max(40, usableH - modelGap * Math.max(0, confluenceModels.length - 1));
    const rawModelHeights = confluenceModels.map((m) =>
      totalModelTokens > 0 ? Math.max(8, (m.tokens / totalModelTokens) * modelAvailH) : 8,
    );
    const rawModelSum = rawModelHeights.reduce((acc, h) => acc + h, 0);
    const modelScale = rawModelSum > modelAvailH ? modelAvailH / rawModelSum : 1;

    let curLeftY = topPad;
    let curCenterLeftY = topPad;
    const leftNodes = confluenceModels.map((m, idx) => {
      const h = rawModelHeights[idx] * modelScale;
      const cH = totalModelTokens > 0 ? (m.tokens / totalModelTokens) * usableH : 0;
      const node = {
        ...m,
        y0: curLeftY,
        y1: curLeftY + h,
        cy0: curCenterLeftY,
        cy1: curCenterLeftY + cH,
      };
      curLeftY += h + modelGap;
      curCenterLeftY += cH;
      return node;
    });

    const activeCategories = FIVE_WAY_KEYS.map((key) => ({
      key,
      label: categoryLabels[key],
      tokens: fiveWay[key],
      color: FIVE_WAY_COLORS[key],
    })).filter((c) => c.tokens > 0);
    const totalCatTokens = activeCategories.reduce((acc, c) => acc + c.tokens, 0);
    const catGap = 6;
    const catAvailH = Math.max(40, usableH - catGap * Math.max(0, activeCategories.length - 1));
    const rawCatHeights = activeCategories.map((c) =>
      totalCatTokens > 0 ? Math.max(10, (c.tokens / totalCatTokens) * catAvailH) : 10,
    );
    const rawCatSum = rawCatHeights.reduce((acc, h) => acc + h, 0);
    const catScale = rawCatSum > catAvailH ? catAvailH / rawCatSum : 1;

    let curRightY = topPad;
    let curCenterRightY = topPad;
    const rightNodes = activeCategories.map((c, idx) => {
      const h = rawCatHeights[idx] * catScale;
      const cH = totalCatTokens > 0 ? (c.tokens / totalCatTokens) * usableH : 0;
      const node = {
        ...c,
        ratio: totalCatTokens > 0 ? c.tokens / totalCatTokens : 0,
        y0: curRightY,
        y1: curRightY + h,
        cy0: curCenterRightY,
        cy1: curCenterRightY + cH,
      };
      curRightY += h + catGap;
      curCenterRightY += cH;
      return node;
    });

    return {
      svgW,
      svgH,
      topPad,
      usableH,
      leftX,
      leftNodeW,
      centerX,
      centerW,
      rightX,
      rightNodeW,
      leftNodes,
      rightNodes,
    };
  }, [confluenceModels, fiveWay, categoryLabels]);

  const toolRows = useMemo(() => stats?.tool_breakdown ?? [], [stats?.tool_breakdown]);
  const visibleToolRows = expandTools ? toolRows : toolRows.slice(0, 6);
  const maxToolCalls = useMemo(
    () => Math.max(1, ...toolRows.map((item) => item.call_count)),
    [toolRows],
  );

  const providerRows = useMemo(
    () => stats?.provider_download_breakdown ?? [],
    [stats?.provider_download_breakdown],
  );
  const visibleProviderRows = expandProviders ? providerRows : providerRows.slice(0, 3);
  const maxProviderBytes = useMemo(
    () => Math.max(1, ...providerRows.map((p) => p.bytes_transferred)),
    [providerRows],
  );

  const topSessions = useMemo<TopSessionUsageItem[]>(
    () => (stats?.top_sessions ?? []).slice(0, 5),
    [stats?.top_sessions],
  );

  const activePoint =
    hoveredDayIndex !== null && hoveredDayIndex >= 0 && hoveredDayIndex < series.length
      ? series[hoveredDayIndex]
      : null;
  const activePointFiveWay =
    hoveredDayIndex !== null && hoveredDayIndex >= 0 && hoveredDayIndex < seriesFiveWay.length
      ? seriesFiveWay[hoveredDayIndex]
      : null;

  const chartWidth = 640;
  const chartHeight = 180;
  const padLeft = 44;
  const padRight = 10;
  const padTop = 14;
  const padBottom = 26;
  const innerWidth = chartWidth - padLeft - padRight;
  const innerHeight = chartHeight - padTop - padBottom;
  const slotWidth = innerWidth / Math.max(1, series.length);
  const barWidth = Math.max(4, Math.min(18, slotWidth - 4));

  const handleBarMouseDown = (idx: number, shiftKey: boolean) => {
    if (shiftKey && normalizedBrush) {
      setBrushSelection([normalizedBrush[0], idx]);
      setBrushDragAnchor(null);
      return;
    }
    setBrushDragAnchor(idx);
    setBrushSelection([idx, idx]);
  };

  const handleBarMouseEnter = (idx: number) => {
    setHoveredDayIndex(idx);
    if (brushDragAnchor !== null) {
      setBrushSelection([brushDragAnchor, idx]);
    }
  };

  const handleChartMouseUp = () => {
    if (brushDragAnchor !== null) {
      setBrushDragAnchor(null);
    }
  };

  const handleZoomToBrush = () => {
    if (!normalizedBrush) return;
    const baseOffset = effectiveZoom ? effectiveZoom[0] : 0;
    const nextStart = baseOffset + normalizedBrush[0];
    const nextEnd = baseOffset + normalizedBrush[1];
    setZoomRange([nextStart, nextEnd]);
    setBrushSelection(null);
    setHoveredDayIndex(null);
  };

  const handleResetLens = () => {
    setZoomRange(null);
    setBrushSelection(null);
    setBrushDragAnchor(null);
    setHoveredDayIndex(null);
  };

  const unpricedLabel = t("settings.usageStats.unpricedBadge");
  const aggregateCostDisplay = formatReferenceCostUsd(
    aggregateCost.pricedCostUsd,
    unpricedLabel,
  );
  const fiveWayTotal = FIVE_WAY_KEYS.reduce((acc, k) => acc + fiveWay[k], 0);

  return (
    <div
      data-testid="usage-analytics-dashboard"
      className="mt-4 space-y-4"
      onMouseUp={handleChartMouseUp}
    >
      {/* 0. Quiet Scientific Controls Bar: Window Pills + Honest Cost Toggle + Share Card */}
      <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-card border border-sp-line bg-sp-card px-3.5 py-2.5 shadow-card">
        <div
          data-testid="usage-window-selector"
          role="group"
          aria-label={t("settings.categories.usageStats")}
          className="inline-flex items-center rounded-md border border-sp-line bg-sp-surface p-0.5 text-xs"
        >
          {TIME_WINDOWS.map((w) => {
            const active = activeWindow === w;
            return (
              <button
                key={w}
                type="button"
                data-testid={`usage-window-pill-${w}`}
                aria-pressed={active}
                onClick={() => handleSelectWindow(w)}
                className={`px-2.5 py-1 rounded transition-colors tabular-nums ${
                  active
                    ? "bg-sp-card text-sp-text font-semibold shadow-xs border border-sp-line/70"
                    : "text-sp-text-secondary hover:text-sp-text border border-transparent"
                }`}
              >
                {windowPillLabel(w)}
              </button>
            );
          })}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <div
            data-testid="usage-display-mode-toggle"
            role="group"
            aria-label={t("settings.usageStats.displayModeAria")}
            className="inline-flex items-center rounded-md border border-sp-line bg-sp-surface p-0.5 text-xs"
          >
            <button
              type="button"
              data-testid="usage-display-mode-tokens"
              aria-pressed={displayMode === "tokens"}
              onClick={() => handleSelectDisplayMode("tokens")}
              className={`px-2.5 py-1 rounded transition-colors ${
                displayMode === "tokens"
                  ? "bg-sp-card text-sp-text font-semibold shadow-xs border border-sp-line/70"
                  : "text-sp-text-secondary hover:text-sp-text border border-transparent"
              }`}
            >
              {t("settings.usageStats.displayModeTokens")}
            </button>
            <button
              type="button"
              data-testid="usage-display-mode-cost"
              aria-pressed={displayMode === "cost"}
              onClick={() => handleSelectDisplayMode("cost")}
              className={`px-2.5 py-1 rounded transition-colors ${
                displayMode === "cost"
                  ? "bg-sp-card text-sp-text font-semibold shadow-xs border border-sp-line/70"
                  : "text-sp-text-secondary hover:text-sp-text border border-transparent"
              }`}
            >
              {t("settings.usageStats.displayModeCost")}
            </button>
          </div>

          {!onOpenShareCard && (
            <button
              type="button"
              data-testid="usage-open-share-card-btn"
              disabled={!stats}
              onClick={() => setLocalShareOpen(true)}
              className="eo-settings-btn-secondary text-xs py-1 px-2.5 disabled:opacity-50"
            >
              <Share2 className="w-3.5 h-3.5" />
              <span>{t("settings.usageStats.openShareCard")}</span>
            </button>
          )}
        </div>
      </div>

      {/* 0b. 5-Way Token Taxonomy Strip + Honest Cost Readout */}
      <div
        data-testid="usage-five-way-strip"
        className="rounded-card border border-sp-line bg-sp-card p-3.5 shadow-card space-y-3"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2 text-xs">
            <span className="font-semibold text-sp-text tabular-nums font-mono">
              {fiveWay.total.toLocaleString()} Tokens
            </span>
            <span className="rounded-full border border-emerald-600/25 bg-emerald-500/10 px-2 py-0.5 text-[11px] font-mono tabular-nums text-emerald-700 dark:text-emerald-300">
              {t("settings.usageStats.cacheHitRateLabel")}{" "}
              {(fiveWay.cacheHitRatio * 100).toFixed(1)}%
            </span>
          </div>

          {displayMode === "cost" && (
            <div
              data-testid="usage-cost-summary"
              className="flex flex-wrap items-center gap-2 text-xs"
            >
              <span className="text-sp-text-muted">
                {t("settings.usageStats.costSummaryLabel")}:
              </span>
              <span
                data-testid="usage-cost-value"
                className={`font-mono font-semibold tabular-nums ${
                  aggregateCost.allUnpriced
                    ? "rounded px-1.5 py-0.5 bg-amber-500/10 text-amber-700 dark:text-amber-300 border border-amber-500/25"
                    : "text-sp-text"
                }`}
              >
                {aggregateCostDisplay}
              </span>
              {aggregateCost.hasUnpriced && !aggregateCost.allUnpriced && (
                <span
                  data-testid="usage-cost-unpriced-note"
                  className="rounded px-1.5 py-0.5 text-[11px] bg-amber-500/10 text-amber-700 dark:text-amber-300 border border-amber-500/25"
                >
                  {t("settings.usageStats.unpricedModelsNote", {
                    count: aggregateCost.unpricedModels,
                  })}
                </span>
              )}
            </div>
          )}
        </div>

        {/* Quiet 5-way proportion bar */}
        <div className="h-2 w-full rounded-full bg-black/[0.06] dark:bg-white/[0.08] overflow-hidden flex">
          {fiveWayTotal > 0 &&
            FIVE_WAY_KEYS.map((key) => {
              const val = fiveWay[key];
              if (val <= 0) return null;
              return (
                <div
                  key={key}
                  style={{
                    width: `${(val / fiveWayTotal) * 100}%`,
                    backgroundColor: FIVE_WAY_COLORS[key],
                  }}
                />
              );
            })}
        </div>

        {/* 5 canonical taxonomy figures */}
        <div className="grid grid-cols-2 sm:grid-cols-5 gap-2">
          {FIVE_WAY_KEYS.map((key) => {
            const val = fiveWay[key];
            const pct = fiveWayTotal > 0 ? ((val / fiveWayTotal) * 100).toFixed(1) : "0.0";
            return (
              <div
                key={key}
                data-testid={`usage-taxonomy-${key}`}
                className="rounded-sp-sm border border-sp-line/70 bg-sp-surface/60 px-2.5 py-2"
              >
                <div className="flex items-center gap-1.5 text-[11px] text-sp-text-muted">
                  <span
                    className="w-2 h-2 rounded-[2px] shrink-0"
                    style={{ backgroundColor: FIVE_WAY_COLORS[key] }}
                  />
                  <span className="truncate">{categoryLabels[key]}</span>
                </div>
                <div className="mt-1 flex items-baseline justify-between gap-1 font-mono tabular-nums">
                  <span className="text-[13px] font-semibold text-sp-text">
                    {val.toLocaleString()}
                  </span>
                  <span className="text-[10.5px] text-sp-text-muted">{pct}%</span>
                </div>
              </div>
            );
          })}
        </div>

        {displayMode === "cost" && (
          <div
            data-testid="usage-cost-disclaimer"
            className="text-[11px] text-sp-text-muted"
          >
            {t("settings.usageStats.costDisclaimer")}
          </div>
        )}
      </div>

      {/* 1. Hero View: Pure-SVG Brushable Lens Timeline */}
      <div className="rounded-card border border-sp-line bg-sp-card p-3.5 shadow-card">
        <div className="flex flex-wrap items-center justify-between gap-2 mb-3">
          <div className="flex items-center gap-2">
            <Activity className="w-4 h-4 text-[#3b76b8] shrink-0" />
            <div>
              <div className="text-[12.5px] font-semibold text-sp-text">
                {t("settings.usageStats.lensTitle")}
              </div>
              <div className="text-[11px] text-sp-text-muted">
                {chartMode === "tokens"
                  ? t("settings.usageStats.lensTokensSubtitle")
                  : t("settings.usageStats.lensDownloadsSubtitle")}
              </div>
            </div>
          </div>
          <div className="flex items-center gap-2">
            {(effectiveZoom || normalizedBrush) && (
              <button
                type="button"
                data-testid="usage-lens-reset-btn"
                onClick={handleResetLens}
                className="inline-flex items-center gap-1 rounded-md border border-sp-line bg-sp-surface px-2 py-1 text-[11px] text-sp-text-secondary hover:text-sp-text transition-colors"
              >
                <RotateCcw className="w-3 h-3" />
                <span>{t("settings.usageStats.lensResetRange")}</span>
              </button>
            )}
            <div className="inline-flex items-center rounded-md border border-sp-line bg-sp-surface p-0.5 text-[11px]">
              <button
                type="button"
                data-testid="usage-chart-mode-tokens"
                onClick={() => setChartMode("tokens")}
                className={`px-2.5 py-1 rounded transition-colors ${
                  chartMode === "tokens"
                    ? "bg-sp-card text-sp-text font-semibold shadow-xs"
                    : "text-sp-text-secondary hover:text-sp-text"
                }`}
              >
                {t("settings.usageStats.modeTokens")}
              </button>
              <button
                type="button"
                data-testid="usage-chart-mode-downloads"
                onClick={() => setChartMode("downloads")}
                className={`px-2.5 py-1 rounded transition-colors ${
                  chartMode === "downloads"
                    ? "bg-sp-card text-sp-text font-semibold shadow-xs"
                    : "text-sp-text-secondary hover:text-sp-text"
                }`}
              >
                {t("settings.usageStats.modeDownloads")}
              </button>
            </div>
          </div>
        </div>

        <div className="relative" data-testid="usage-analytics-daily-chart">
          <svg
            viewBox={`0 0 ${chartWidth} ${chartHeight}`}
            className="w-full h-44 overflow-visible select-none"
            role="img"
            aria-label={t("settings.usageStats.dailyChartAria")}
          >
            {/* Horizontal grid lines */}
            {[0, 0.5, 1].map((ratio) => {
              const y = padTop + innerHeight * (1 - ratio);
              const val = maxChartValue * ratio;
              const label =
                chartMode === "tokens"
                  ? formatCompactTokenCount(val)
                  : val === 0
                    ? "0"
                    : formatBytes(val);
              return (
                <g key={ratio}>
                  <line
                    x1={padLeft}
                    y1={y}
                    x2={chartWidth - padRight}
                    y2={y}
                    stroke="currentColor"
                    strokeOpacity={0.1}
                    strokeDasharray={ratio === 0 ? undefined : "3 3"}
                  />
                  <text
                    x={padLeft - 6}
                    y={y + 3}
                    textAnchor="end"
                    fontSize="9"
                    fill="currentColor"
                    opacity={0.55}
                    className="font-mono"
                  >
                    {hasChartData ? label : ratio === 0 ? "0" : ""}
                  </text>
                </g>
              );
            })}

            {/* Lens selection capsule */}
            {normalizedBrush && (
              <rect
                data-testid="usage-lens-selection"
                x={padLeft + normalizedBrush[0] * slotWidth}
                y={padTop - 2}
                width={(normalizedBrush[1] - normalizedBrush[0] + 1) * slotWidth}
                height={innerHeight + 4}
                rx={4}
                fill="#3b76b8"
                fillOpacity={0.12}
                stroke="#3b76b8"
                strokeOpacity={0.45}
                strokeWidth={1}
              />
            )}

            {/* Bars */}
            {series.map((pt, idx) => {
              const xCenter = padLeft + idx * slotWidth + slotWidth / 2;
              const x = xCenter - barWidth / 2;
              const baseline = padTop + innerHeight;
              const isHovered = hoveredDayIndex === idx;
              const inBrush =
                normalizedBrush === null ||
                (idx >= normalizedBrush[0] && idx <= normalizedBrush[1]);
              const midIdx = Math.floor((series.length - 1) / 2);
              const showDateLabel =
                idx === 0 || idx === midIdx || idx === series.length - 1;
              const baseOpacity = inBrush ? (isHovered ? 1 : 0.88) : 0.28;

              if (chartMode === "tokens") {
                const counts = seriesFiveWay[idx];
                let currentY = baseline;
                const segments = FIVE_WAY_KEYS.map((key) => {
                  const val = counts[key];
                  const h = hasChartData && val > 0 ? (val / maxChartValue) * innerHeight : 0;
                  const segY = currentY - h;
                  currentY = segY;
                  return { key, h, y: segY };
                });
                const totalH = baseline - currentY;

                return (
                  <g
                    key={pt.date}
                    onMouseDown={(e) => handleBarMouseDown(idx, e.shiftKey)}
                    onMouseEnter={() => handleBarMouseEnter(idx)}
                    onMouseLeave={() => setHoveredDayIndex((cur) => (cur === idx ? null : cur))}
                    onFocus={() => setHoveredDayIndex(idx)}
                    tabIndex={0}
                    className="cursor-crosshair outline-none"
                  >
                    <rect
                      x={padLeft + idx * slotWidth}
                      y={padTop}
                      width={slotWidth}
                      height={innerHeight}
                      fill={isHovered ? "currentColor" : "transparent"}
                      fillOpacity={isHovered ? 0.05 : 0}
                      rx={2}
                    />
                    {counts.total === 0 && (
                      <rect
                        x={x}
                        y={baseline - 1.5}
                        width={barWidth}
                        height={1.5}
                        fill="currentColor"
                        fillOpacity={0.14}
                        rx={0.75}
                      />
                    )}
                    {segments.map((seg) =>
                      seg.h > 0 ? (
                        <rect
                          key={seg.key}
                          x={x}
                          y={seg.y}
                          width={barWidth}
                          height={Math.max(1, seg.h)}
                          fill={FIVE_WAY_COLORS[seg.key]}
                          fillOpacity={baseOpacity}
                        />
                      ) : null,
                    )}
                    {totalH > 0 && isHovered && (
                      <rect
                        x={x - 1}
                        y={baseline - totalH - 1}
                        width={barWidth + 2}
                        height={totalH + 2}
                        fill="none"
                        stroke="currentColor"
                        strokeOpacity={0.4}
                        strokeWidth={1}
                        rx={2}
                      />
                    )}
                    {showDateLabel && (
                      <text
                        x={xCenter}
                        y={chartHeight - 6}
                        textAnchor="middle"
                        fontSize="9"
                        fill="currentColor"
                        opacity={0.55}
                        className="font-mono"
                      >
                        {formatAxisLabel(pt.date)}
                      </text>
                    )}
                  </g>
                );
              }

              const dlH = hasChartData ? (pt.download_bytes / maxChartValue) * innerHeight : 0;
              return (
                <g
                  key={pt.date}
                  onMouseDown={(e) => handleBarMouseDown(idx, e.shiftKey)}
                  onMouseEnter={() => handleBarMouseEnter(idx)}
                  onMouseLeave={() => setHoveredDayIndex((cur) => (cur === idx ? null : cur))}
                  onFocus={() => setHoveredDayIndex(idx)}
                  tabIndex={0}
                  className="cursor-crosshair outline-none"
                >
                  <rect
                    x={padLeft + idx * slotWidth}
                    y={padTop}
                    width={slotWidth}
                    height={innerHeight}
                    fill={isHovered ? "currentColor" : "transparent"}
                    fillOpacity={isHovered ? 0.05 : 0}
                    rx={2}
                  />
                  {pt.download_bytes === 0 ? (
                    <rect
                      x={x}
                      y={baseline - 1.5}
                      width={barWidth}
                      height={1.5}
                      fill="currentColor"
                      fillOpacity={0.14}
                      rx={0.75}
                    />
                  ) : (
                    <rect
                      x={x}
                      y={baseline - Math.max(2, dlH)}
                      width={barWidth}
                      height={Math.max(2, dlH)}
                      fill="#3b76b8"
                      fillOpacity={baseOpacity}
                      rx={2}
                    />
                  )}
                  {showDateLabel && (
                    <text
                      x={xCenter}
                      y={chartHeight - 6}
                      textAnchor="middle"
                      fontSize="9"
                      fill="currentColor"
                      opacity={0.55}
                      className="font-mono"
                    >
                      {formatAxisLabel(pt.date)}
                    </text>
                  )}
                </g>
              );
            })}
          </svg>

          {/* Mini full-period overview track when zoomed */}
          {effectiveZoom && (
            <div className="mt-1.5 h-1.5 w-full rounded-full bg-black/[0.06] dark:bg-white/[0.08] relative overflow-hidden">
              <div
                className="absolute top-0 bottom-0 rounded-full bg-[#3b76b8]/65"
                style={{
                  left: `${(effectiveZoom[0] / Math.max(1, fullSeries.length)) * 100}%`,
                  width: `${
                    ((effectiveZoom[1] - effectiveZoom[0] + 1) / Math.max(1, fullSeries.length)) *
                    100
                  }%`,
                }}
              />
            </div>
          )}

          {/* Active brush selection summary + Zoom button */}
          {lensSummary && (
            <div
              data-testid="usage-lens-summary"
              className="mt-2 flex flex-wrap items-center justify-between gap-2 rounded-md border border-[#3b76b8]/30 bg-[#3b76b8]/8 px-3 py-1.5 text-[11px] text-sp-text tabular-nums"
            >
              <span className="font-mono">
                {chartMode === "tokens"
                  ? t("settings.usageStats.lensSelectionSummary", {
                      start: lensSummary.startLabel,
                      end: lensSummary.endLabel,
                      runs: lensSummary.runs,
                      tokens: lensSummary.tokens.toLocaleString(),
                      cachePct: lensSummary.cachePct,
                    })
                  : t("settings.usageStats.lensSelectionDownloadsSummary", {
                      start: lensSummary.startLabel,
                      end: lensSummary.endLabel,
                      bytes: formatBytes(lensSummary.downloadBytes),
                      runs: lensSummary.runs,
                    })}
              </span>
              {lensSummary.canZoom && (
                <button
                  type="button"
                  data-testid="usage-lens-zoom-btn"
                  onClick={handleZoomToBrush}
                  className="inline-flex items-center gap-1 rounded px-2 py-0.5 font-medium bg-[#3b76b8] text-white hover:opacity-90 transition-opacity"
                >
                  <ZoomIn className="w-3 h-3" />
                  <span>{t("settings.usageStats.lensZoomSelection")}</span>
                </button>
              )}
            </div>
          )}

          {/* Hover Tooltip */}
          {activePoint && activePointFiveWay ? (
            <div
              data-testid="usage-daily-tooltip"
              className="mt-2 flex flex-wrap items-center justify-between gap-2 rounded-md border border-[#3b76b8]/25 bg-[#3b76b8]/6 px-3 py-1.5 text-[11px] text-sp-text tabular-nums"
            >
              <span className="font-mono font-semibold">{activePoint.date}</span>
              {chartMode === "tokens" ? (
                <span className="font-mono">
                  {t("settings.usageStats.lensTooltipFiveWay", {
                    runs: activePoint.runs,
                    prompt: activePointFiveWay.promptTotal.toLocaleString(),
                    inputNew: activePointFiveWay.inputNew.toLocaleString(),
                    cacheRead: activePointFiveWay.cacheRead.toLocaleString(),
                    cacheCreation: activePointFiveWay.cacheCreation.toLocaleString(),
                    completion: activePointFiveWay.output.toLocaleString(),
                    reasoning: activePointFiveWay.reasoning.toLocaleString(),
                  })}
                </span>
              ) : (
                <span className="font-mono">
                  {t("settings.usageStats.tooltipDownloads", {
                    bytes: formatBytes(activePoint.download_bytes),
                    runs: activePoint.runs,
                  })}
                </span>
              )}
            </div>
          ) : !hasChartData && !loading ? (
            <div className="mt-1.5 text-[11px] text-sp-text-muted">{emptyChartMessage}</div>
          ) : (
            <div className="mt-2 flex flex-wrap items-center gap-3 text-[11px] text-sp-text-muted">
              {chartMode === "tokens" ? (
                FIVE_WAY_KEYS.map((key) => (
                  <span key={key} className="inline-flex items-center gap-1.5">
                    <span
                      className="w-2.5 h-2.5 rounded-[2px] inline-block"
                      style={{ backgroundColor: FIVE_WAY_COLORS[key] }}
                    />
                    {categoryLabels[key]}
                  </span>
                ))
              ) : (
                <span className="inline-flex items-center gap-1.5">
                  <span className="w-2.5 h-2.5 rounded-[2px] bg-[#3b76b8] inline-block" />
                  {t("settings.usageStats.legendDailyBytes")}
                </span>
              )}
              <span className="ml-auto opacity-80">{t("settings.usageStats.lensDragHint")}</span>
            </div>
          )}
        </div>
      </div>

      {/* 2. Hero View: Pure-SVG Confluence 5-Way Proportional Flow Ribbon */}
      <div
        data-testid="usage-analytics-model-donut"
        className="rounded-card border border-sp-line bg-sp-card p-3.5 shadow-card space-y-2.5"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Cpu className="w-4 h-4 text-[#199374] shrink-0" />
            <div>
              <div className="text-[12.5px] font-semibold text-sp-text">
                {t("settings.usageStats.confluenceTitle")}
              </div>
              <div className="text-[11px] text-sp-text-muted">
                {t("settings.usageStats.confluenceSubtitle")}
              </div>
            </div>
          </div>
          <span className="text-[11px] text-sp-text-muted">
            {t("settings.usageStats.confluenceHoverHint")}
          </span>
        </div>

        {confluenceLayout.leftNodes.length === 0 ? (
          <EmptyState
            kind="first-use"
            size="card"
            visual={<EmptyStateIcon name="chart" size={22} />}
            title={t("settings.usageStats.donutEmpty")}
          />
        ) : (
          <div className="space-y-2">
            <svg
              data-testid="usage-confluence-ribbon"
              viewBox={`0 0 ${confluenceLayout.svgW} ${confluenceLayout.svgH}`}
              className="w-full h-52 select-none"
              role="img"
              aria-label={t("settings.usageStats.confluenceAria")}
            >
              {/* Left ribbons: Models -> Center Spine */}
              {confluenceLayout.leftNodes.map((node, idx) => {
                const isHighlighted =
                  hoveredModelIndex === idx ||
                  (hoveredModelIndex === null && hoveredCategoryKey === null);
                const d = buildCubicRibbonPath(
                  confluenceLayout.leftX + confluenceLayout.leftNodeW,
                  node.y0,
                  node.y1,
                  confluenceLayout.centerX,
                  node.cy0,
                  node.cy1,
                );
                return (
                  <g
                    key={`m-${node.key}`}
                    tabIndex={0}
                    data-testid={`confluence-model-node-${idx}`}
                    onMouseEnter={() => setHoveredModelIndex(idx)}
                    onMouseLeave={() => setHoveredModelIndex(null)}
                    onFocus={() => setHoveredModelIndex(idx)}
                    onBlur={() => setHoveredModelIndex(null)}
                    className="cursor-pointer outline-none"
                  >
                    <path
                      d={d}
                      fill={node.color}
                      fillOpacity={
                        hoveredModelIndex === idx ? 0.45 : isHighlighted ? 0.22 : 0.06
                      }
                      className="transition-opacity"
                    />
                    <rect
                      x={confluenceLayout.leftX}
                      y={node.y0}
                      width={confluenceLayout.leftNodeW}
                      height={Math.max(4, node.y1 - node.y0)}
                      rx={2}
                      fill={node.color}
                      fillOpacity={isHighlighted ? 0.95 : 0.35}
                    />
                    <text
                      x={confluenceLayout.leftX - 8}
                      y={(node.y0 + node.y1) / 2 + 3}
                      textAnchor="end"
                      fontSize="10"
                      fill="currentColor"
                      opacity={isHighlighted ? 0.9 : 0.45}
                      className="font-mono"
                    >
                      {node.label.length > 22 ? `${node.label.slice(0, 21)}…` : node.label}
                    </text>
                  </g>
                );
              })}

              {/* Center Translucent Accumulator Spine */}
              <rect
                x={confluenceLayout.centerX}
                y={confluenceLayout.topPad}
                width={confluenceLayout.centerW}
                height={confluenceLayout.usableH}
                rx={4}
                fill="currentColor"
                fillOpacity={0.14}
              />

              {/* Right ribbons: Center Spine -> 5-Way Token Categories */}
              {confluenceLayout.rightNodes.map((node) => {
                const isHighlighted =
                  hoveredCategoryKey === node.key ||
                  (hoveredModelIndex === null && hoveredCategoryKey === null);
                const d = buildCubicRibbonPath(
                  confluenceLayout.centerX + confluenceLayout.centerW,
                  node.cy0,
                  node.cy1,
                  confluenceLayout.rightX,
                  node.y0,
                  node.y1,
                );
                return (
                  <g
                    key={`c-${node.key}`}
                    tabIndex={0}
                    data-testid={`confluence-category-node-${node.key}`}
                    onMouseEnter={() => setHoveredCategoryKey(node.key)}
                    onMouseLeave={() => setHoveredCategoryKey(null)}
                    onFocus={() => setHoveredCategoryKey(node.key)}
                    onBlur={() => setHoveredCategoryKey(null)}
                    className="cursor-pointer outline-none"
                  >
                    <path
                      d={d}
                      fill={node.color}
                      fillOpacity={
                        hoveredCategoryKey === node.key ? 0.48 : isHighlighted ? 0.24 : 0.06
                      }
                      className="transition-opacity"
                    />
                    <rect
                      x={confluenceLayout.rightX}
                      y={node.y0}
                      width={confluenceLayout.rightNodeW}
                      height={Math.max(4, node.y1 - node.y0)}
                      rx={2}
                      fill={node.color}
                      fillOpacity={isHighlighted ? 0.95 : 0.35}
                    />
                    <text
                      x={confluenceLayout.rightX + confluenceLayout.rightNodeW + 8}
                      y={(node.y0 + node.y1) / 2 + 3}
                      textAnchor="start"
                      fontSize="10"
                      fill="currentColor"
                      opacity={isHighlighted ? 0.9 : 0.45}
                      className="font-mono"
                    >
                      {`${node.label} ${(node.ratio * 100).toFixed(1)}%`}
                    </text>
                  </g>
                );
              })}
            </svg>

            {/* Confluence Hover Readout */}
            {(hoveredModelIndex !== null || hoveredCategoryKey !== null) && (
              <div
                data-testid="usage-confluence-tooltip"
                className="rounded-md border border-sp-line bg-sp-surface px-3 py-1.5 text-[11px] font-mono tabular-nums text-sp-text"
              >
                {hoveredModelIndex !== null && confluenceLayout.leftNodes[hoveredModelIndex]
                  ? t("settings.usageStats.confluenceTooltipModel", {
                      label: confluenceLayout.leftNodes[hoveredModelIndex].label,
                      tokens:
                        confluenceLayout.leftNodes[hoveredModelIndex].tokens.toLocaleString(),
                      pct: (confluenceLayout.leftNodes[hoveredModelIndex].ratio * 100).toFixed(1),
                      cost: confluenceLayout.leftNodes[hoveredModelIndex].costText,
                    })
                  : (() => {
                      const cat = confluenceLayout.rightNodes.find(
                        (c) => c.key === hoveredCategoryKey,
                      );
                      if (!cat) return "";
                      return t("settings.usageStats.confluenceTooltipCategory", {
                        label: cat.label,
                        tokens: cat.tokens.toLocaleString(),
                        pct: (cat.ratio * 100).toFixed(1),
                      });
                    })()}
              </div>
            )}
          </div>
        )}
      </div>

      {/* 3. Top-5 High-Token Sessions Diagnostic Table */}
      <div
        data-testid="usage-top-sessions"
        className="rounded-card border border-sp-line bg-sp-card p-3.5 shadow-card space-y-2.5"
      >
        <div className="flex items-center gap-2">
          <Layers className="w-4 h-4 text-[#5d64c2] shrink-0" />
          <div>
            <div className="text-[12.5px] font-semibold text-sp-text">
              {t("settings.usageStats.topSessionsTitle")}
            </div>
            <div className="text-[11px] text-sp-text-muted">
              {t("settings.usageStats.topSessionsSubtitle")}
            </div>
          </div>
        </div>
        {topSessions.length === 0 ? (
          <EmptyState
            kind="first-use"
            size="card"
            visual={<EmptyStateIcon name="chart" size={22} />}
            title={t("settings.usageStats.topSessionsEmpty")}
          />
        ) : (
          <div className="overflow-x-auto rounded-sp-sm border border-sp-line bg-sp-surface">
            <table className="w-full text-left text-xs border-collapse tabular-nums">
              <thead>
                <tr className="border-b border-sp-line bg-sp-card text-sp-text-secondary font-semibold">
                  <th className="py-2 px-3">{t("settings.usageStats.topSessionsColTitle")}</th>
                  <th className="py-2 px-3">{t("settings.usageStats.topSessionsColModel")}</th>
                  <th className="py-2 px-3 text-right">
                    {t("settings.usageStats.topSessionsColRuns")}
                  </th>
                  <th className="py-2 px-3 text-right">
                    {t("settings.usageStats.topSessionsColCacheHit")}
                  </th>
                  <th className="py-2 px-3 text-right">
                    {t("settings.usageStats.topSessionsColTokens")}
                  </th>
                  <th className="py-2 px-3 text-right">
                    {t("settings.usageStats.topSessionsColUpdated")}
                  </th>
                </tr>
              </thead>
              <tbody>
                {topSessions.map((sess) => (
                  <tr
                    key={sess.session_id}
                    data-testid={`usage-top-session-row-${sess.session_id}`}
                    className="border-b border-sp-line/50 last:border-b-0"
                  >
                    <td
                      className="py-2 px-3 font-medium text-sp-text max-w-[200px] truncate"
                      title={sess.title}
                    >
                      {sess.title}
                    </td>
                    <td className="py-2 px-3 font-mono text-sp-text-secondary max-w-[160px] truncate">
                      {sess.model}
                    </td>
                    <td className="py-2 px-3 text-right font-mono text-sp-text-secondary">
                      {sess.run_count}
                    </td>
                    <td className="py-2 px-3 text-right font-mono text-sp-text-secondary">
                      {(Math.min(1, Math.max(0, sess.cache_hit_ratio)) * 100).toFixed(1)}%
                    </td>
                    <td className="py-2 px-3 text-right font-mono font-semibold text-sp-text">
                      {sess.total_tokens.toLocaleString()}
                    </td>
                    <td className="py-2 px-3 text-right font-mono text-sp-text-muted">
                      {formatSessionTimestamp(sess.updated_at)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* 4. Compact EO Providers + GEE Status & Agent Tool Calls */}
      <div className="grid grid-cols-1 md:grid-cols-2 gap-3.5">
        {/* Provider Download Breakdown + GEE Status */}
        <div
          data-testid="usage-analytics-providers"
          className="rounded-card border border-sp-line bg-sp-card p-3.5 shadow-card flex flex-col justify-between gap-3"
        >
          <div>
            <div className="flex items-center justify-between gap-2 mb-3">
              <div className="flex items-center gap-2">
                <Download className="w-4 h-4 text-[#3b76b8] shrink-0" />
                <div className="text-[12.5px] font-semibold text-sp-text">
                  {t("settings.usageStats.providersTitle")}
                </div>
              </div>
              {providerRows.length > 3 && (
                <button
                  type="button"
                  onClick={() => setExpandProviders((v) => !v)}
                  className="inline-flex items-center gap-1 text-[11px] text-sp-text-secondary hover:text-sp-text"
                >
                  <span>
                    {expandProviders
                      ? t("settings.usageStats.collapseList")
                      : t("settings.usageStats.expandAll", { count: providerRows.length })}
                  </span>
                  {expandProviders ? (
                    <ChevronUp className="w-3 h-3" />
                  ) : (
                    <ChevronDown className="w-3 h-3" />
                  )}
                </button>
              )}
            </div>
            {providerRows.length === 0 ? (
              <EmptyState
                kind="first-use"
                size="card"
                visual={<EmptyStateIcon name="chart" size={22} />}
                title={t("settings.usageStats.providersEmpty")}
              />
            ) : (
              <div className="space-y-2 tabular-nums">
                {visibleProviderRows.map((prov) => {
                  const pct = Math.max(
                    4,
                    Math.round((prov.bytes_transferred / maxProviderBytes) * 100),
                  );
                  return (
                    <div key={prov.source_id} className="space-y-1">
                      <div className="flex items-center justify-between text-[11px]">
                        <span className="font-medium text-sp-text truncate">
                          {prov.display_name}
                        </span>
                        <span className="font-mono text-sp-text-muted shrink-0">
                          {t("settings.usageStats.providerTaskSummary", {
                            count: prov.task_count,
                            bytes: formatBytes(prov.bytes_transferred),
                          })}
                        </span>
                      </div>
                      <div className="h-1.5 rounded-full bg-black/[0.08] dark:bg-white/[0.1] overflow-hidden">
                        <div
                          className="h-full rounded-full bg-[#3b76b8] transition-all"
                          style={{ width: `${prov.bytes_transferred > 0 ? pct : 0}%` }}
                        />
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>

          {stats?.gee_quota_status && (
            <div
              data-testid="usage-analytics-gee"
              className="pt-2.5 border-t border-sp-line flex flex-wrap items-center justify-between gap-2 text-[11px]"
            >
              <span className="inline-flex items-center gap-1.5 font-medium text-sp-text">
                <Globe className="w-3.5 h-3.5 text-[#199374]" />
                {t("settings.usageStats.geeStatusLabel")}
              </span>
              <span
                className={`px-2 py-0.5 rounded-full font-medium ${
                  stats.gee_quota_status.verified
                    ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                    : stats.gee_quota_status.configured
                      ? "bg-amber-500/15 text-amber-700 dark:text-amber-300"
                      : "bg-neutral-500/15 text-sp-text-muted"
                }`}
              >
                {stats.gee_quota_status.verified
                  ? t("settings.usageStats.geeVerified", {
                      project: stats.gee_quota_status.project_id
                        ? ` (${stats.gee_quota_status.project_id})`
                        : "",
                    })
                  : stats.gee_quota_status.configured
                    ? t("settings.usageStats.geeConfigured", {
                        mode: stats.gee_quota_status.auth_mode,
                      })
                    : t("settings.usageStats.geeUnconfigured")}
              </span>
            </div>
          )}
        </div>

        {/* Agent Tool Calls Breakdown */}
        <div
          data-testid="usage-analytics-tools"
          className="rounded-card border border-sp-line bg-sp-card p-3.5 shadow-card"
        >
          <div className="flex items-center justify-between gap-2 mb-3">
            <div className="flex items-center gap-2">
              <Wrench className="w-4 h-4 text-[#8e63a8] shrink-0" />
              <div className="text-[12.5px] font-semibold text-sp-text">
                {t("settings.usageStats.toolsTitle")}
              </div>
            </div>
            <div className="flex items-center gap-2">
              {toolRows.length > 6 && (
                <button
                  type="button"
                  onClick={() => setExpandTools((v) => !v)}
                  className="inline-flex items-center gap-1 text-[11px] text-sp-text-secondary hover:text-sp-text"
                >
                  <span>
                    {expandTools
                      ? t("settings.usageStats.collapseList")
                      : t("settings.usageStats.expandAll", { count: toolRows.length })}
                  </span>
                </button>
              )}
              <span className="inline-flex items-center gap-1 text-[11px] text-sp-text-muted">
                <Database className="w-3 h-3" />
                {t("settings.usageStats.toolsSourceNote")}
              </span>
            </div>
          </div>
          {toolRows.length === 0 ? (
            <EmptyState
              kind="first-use"
              size="card"
              visual={<EmptyStateIcon name="chart" size={22} />}
              title={t("settings.usageStats.toolsEmpty")}
            />
          ) : (
            <div className="space-y-2 tabular-nums">
              {visibleToolRows.map((tool) => {
                const barPct = Math.max(4, Math.round((tool.call_count / maxToolCalls) * 100));
                const successPct =
                  tool.call_count > 0
                    ? Math.round((tool.success_count / tool.call_count) * 100)
                    : 0;
                return (
                  <div key={tool.tool_id} className="space-y-1">
                    <div className="flex items-center justify-between gap-2 text-[11px]">
                      <span className="font-mono truncate text-sp-text">{tool.tool_id}</span>
                      <span className="shrink-0 font-mono text-sp-text-muted">
                        {t("settings.usageStats.toolCallsSummary", {
                          calls: tool.call_count,
                          success: tool.success_count,
                          pct: successPct,
                        })}
                      </span>
                    </div>
                    <div className="h-1.5 rounded-full bg-black/[0.08] dark:bg-white/[0.1] overflow-hidden">
                      <div
                        className="h-full rounded-full bg-[#8e63a8] transition-all"
                        style={{ width: `${barPct}%` }}
                      />
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>

      {/* Standalone fallback share card modal when mounted outside SettingsModal */}
      {!onOpenShareCard && (
        <UsageShareCardModal
          open={localShareOpen}
          onClose={() => setLocalShareOpen(false)}
          stats={stats}
          timeWindow={activeWindow}
          defaultIncludeCost={displayMode === "cost"}
          defaultTheme={dark ? "dark" : "light"}
          formatBytes={formatBytes}
        />
      )}
    </div>
  );
};
