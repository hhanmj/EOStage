import React, { useEffect, useMemo, useState } from "react";
import { Copy, Download, ShieldCheck, X } from "lucide-react";
import { useI18n } from "@/i18n";
import { ModalOverlay } from "@/components/ui/ModalOverlay";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import {
  FIVE_WAY_COLORS,
  FIVE_WAY_KEYS,
  buildScrubbedShareCardPayload,
  formatCompactTokenCount,
  formatReferenceCostUsd,
  formatShareBytes,
  type FiveWayCategoryKey,
  type ScrubbedShareCardPayload,
  type UsageAnalyticsDashboardStats,
  type UsageTimeWindow,
} from "./usageAnalyticsModel";

export type ShareCardAspect = "3:4" | "4:3";
export type ShareCardTheme = "light" | "dark";

export interface ShareCardRenderLabels {
  brandTitle: string;
  windowLabel: string;
  totalTokensLabel: string;
  runsLabel: string;
  cacheHitLabel: string;
  costLabel: string;
  unpricedLabel: string;
  unpricedNote: string | null;
  topModelsHeading: string;
  noModelsLabel: string;
  eoSummaryLabel: string | null;
  footerLabel: string;
  categoryLabels: Record<FiveWayCategoryKey, string>;
}

export interface ShareCardRenderOptions {
  aspect: ShareCardAspect;
  theme: ShareCardTheme;
  includeCost: boolean;
  includeEo: boolean;
  labels: ShareCardRenderLabels;
}

export function getShareCardDimensions(aspect: ShareCardAspect): {
  width: number;
  height: number;
} {
  return aspect === "3:4" ? { width: 900, height: 1200 } : { width: 1200, height: 900 };
}

export function resolveShareCardDpr(devicePixelRatio?: number): number {
  const raw =
    typeof devicePixelRatio === "number" && Number.isFinite(devicePixelRatio)
      ? devicePixelRatio
      : typeof window !== "undefined" && Number.isFinite(window.devicePixelRatio)
        ? window.devicePixelRatio
        : 2;
  return Math.max(2, Math.min(3, Math.ceil(raw || 2)));
}

interface CardPalette {
  bg: string;
  cardBg: string;
  border: string;
  textPrimary: string;
  textSecondary: string;
  textMuted: string;
  trackBg: string;
  accentBar: string;
  pillBg: string;
}

function getCardPalette(theme: ShareCardTheme): CardPalette {
  if (theme === "dark") {
    return {
      bg: "#0e131a",
      cardBg: "#151c26",
      border: "rgba(255,255,255,0.10)",
      textPrimary: "#f1f5f9",
      textSecondary: "#cbd5e1",
      textMuted: "#8b9bb0",
      trackBg: "rgba(255,255,255,0.08)",
      accentBar: "#3b76b8",
      pillBg: "rgba(59,118,184,0.18)",
    };
  }
  return {
    bg: "#f7f8fa",
    cardBg: "#ffffff",
    border: "rgba(15,23,42,0.10)",
    textPrimary: "#0f172a",
    textSecondary: "#334155",
    textMuted: "#64748b",
    trackBg: "rgba(15,23,42,0.08)",
    accentBar: "#3b76b8",
    pillBg: "rgba(59,118,184,0.10)",
  };
}

function drawRoundedRect(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
): void {
  const radius = Math.min(r, w / 2, h / 2);
  ctx.beginPath();
  ctx.moveTo(x + radius, y);
  ctx.arcTo(x + w, y, x + w, y + h, radius);
  ctx.arcTo(x + w, y + h, x, y + h, radius);
  ctx.arcTo(x, y + h, x, y, radius);
  ctx.arcTo(x, y, x + w, y, radius);
  ctx.closePath();
}

/**
 * Pure client-side HTML5 2D Canvas renderer for offline 3:4 (900x1200) and 4:3 (1200x900)
 * scientific telemetry cards. Zero external images or network requests.
 */
export function renderShareCardToCanvas(
  ctx: CanvasRenderingContext2D,
  payload: ScrubbedShareCardPayload,
  options: ShareCardRenderOptions,
): void {
  const { width, height } = getShareCardDimensions(options.aspect);
  const pal = getCardPalette(options.theme);
  const isPortrait = options.aspect === "3:4";
  const pad = isPortrait ? 56 : 52;
  const fontSans =
    'ui-sans-serif, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif';
  const fontMono = 'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace';

  // Canvas backdrop
  ctx.fillStyle = pal.bg;
  ctx.fillRect(0, 0, width, height);

  // Outer frame card
  drawRoundedRect(ctx, pad - 16, pad - 16, width - (pad - 16) * 2, height - (pad - 16) * 2, 24);
  ctx.fillStyle = pal.cardBg;
  ctx.fill();
  ctx.strokeStyle = pal.border;
  ctx.lineWidth = 1.5;
  ctx.stroke();

  // Header row
  const contentX = pad + 16;
  const contentW = width - contentX * 2;
  let cursorY = pad + 34;

  ctx.fillStyle = pal.textPrimary;
  ctx.font = `700 26px ${fontSans}`;
  ctx.fillText(options.labels.brandTitle, contentX, cursorY);

  // Window badge on right
  ctx.font = `600 18px ${fontSans}`;
  const pillText = options.labels.windowLabel;
  const pillW = ctx.measureText(pillText).width + 32;
  drawRoundedRect(ctx, contentX + contentW - pillW, cursorY - 26, pillW, 36, 18);
  ctx.fillStyle = pal.pillBg;
  ctx.fill();
  ctx.fillStyle = pal.accentBar;
  ctx.fillText(pillText, contentX + contentW - pillW + 16, cursorY - 2);

  cursorY += 28;
  ctx.strokeStyle = pal.border;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(contentX, cursorY);
  ctx.lineTo(contentX + contentW, cursorY);
  ctx.stroke();

  // Hero metric row
  cursorY += 56;
  ctx.fillStyle = pal.textMuted;
  ctx.font = `500 18px ${fontSans}`;
  ctx.fillText(options.labels.totalTokensLabel, contentX, cursorY);

  cursorY += 62;
  ctx.fillStyle = pal.textPrimary;
  ctx.font = `700 ${isPortrait ? 64 : 58}px ${fontMono}`;
  ctx.fillText(payload.totalTokens.toLocaleString("en-US"), contentX, cursorY);

  // Secondary hero metrics (runs, cache hit %, optional reference cost)
  cursorY += 40;
  ctx.font = `500 20px ${fontMono}`;
  ctx.fillStyle = pal.textSecondary;
  const metaParts: string[] = [
    options.labels.runsLabel,
    `${options.labels.cacheHitLabel} ${payload.cacheHitPct.toFixed(1)}%`,
  ];
  if (options.includeCost) {
    const costDisplay = formatReferenceCostUsd(
      payload.costEstimate.pricedCostUsd,
      options.labels.unpricedLabel,
    );
    metaParts.push(`${options.labels.costLabel} ${costDisplay}`);
  }
  ctx.fillText(metaParts.join("   ·   "), contentX, cursorY);

  if (options.includeCost && options.labels.unpricedNote) {
    cursorY += 28;
    ctx.font = `400 15px ${fontSans}`;
    ctx.fillStyle = pal.textMuted;
    ctx.fillText(options.labels.unpricedNote, contentX, cursorY);
  }

  // 5-way stacked composition bar
  cursorY += isPortrait ? 48 : 36;
  const barH = 22;
  drawRoundedRect(ctx, contentX, cursorY, contentW, barH, 11);
  ctx.fillStyle = pal.trackBg;
  ctx.fill();

  const totalFive = FIVE_WAY_KEYS.reduce((acc, k) => acc + payload.fiveWay[k], 0);
  if (totalFive > 0) {
    ctx.save();
    drawRoundedRect(ctx, contentX, cursorY, contentW, barH, 11);
    ctx.clip();
    let xPos = contentX;
    for (const key of FIVE_WAY_KEYS) {
      const val = payload.fiveWay[key];
      if (val <= 0) continue;
      const segW = (val / totalFive) * contentW;
      ctx.fillStyle = FIVE_WAY_COLORS[key];
      ctx.fillRect(xPos, cursorY, Math.max(2, segW), barH);
      xPos += segW;
    }
    ctx.restore();
  }

  // 5-way legend grid (3-col / 2-row for 3:4 portrait, 5-col / 1-row for 4:3 landscape)
  cursorY += isPortrait ? 40 : 42;
  const cols = isPortrait ? 3 : 5;
  const colW = contentW / cols;
  const legendRowStep = 52;
  FIVE_WAY_KEYS.forEach((key, idx) => {
    const col = idx % cols;
    const row = Math.floor(idx / cols);
    const cellX = contentX + col * colW;
    const cellY = cursorY + row * legendRowStep;
    const val = payload.fiveWay[key];
    const pct = totalFive > 0 ? ((val / totalFive) * 100).toFixed(1) : "0.0";

    ctx.fillStyle = FIVE_WAY_COLORS[key];
    drawRoundedRect(ctx, cellX, cellY - 11, 11, 11, 3);
    ctx.fill();

    ctx.fillStyle = pal.textMuted;
    ctx.font = `500 15px ${fontSans}`;
    ctx.fillText(options.labels.categoryLabels[key], cellX + 18, cellY);

    ctx.fillStyle = pal.textPrimary;
    ctx.font = `600 ${isPortrait ? 16 : 15}px ${fontMono}`;
    ctx.fillText(
      `${formatCompactTokenCount(val)} (${pct}%)`,
      cellX + (isPortrait ? 18 : 0),
      cellY + 22,
      colW - (isPortrait ? 24 : 8),
    );
  });

  cursorY += isPortrait ? legendRowStep * 2 + 22 : 70;

  // Two-column bottom body for 4:3, stacked for 3:4
  const sparkH = isPortrait ? 140 : 140;
  if (isPortrait) {
    // Sparkline card
    drawSparklineSection(ctx, contentX, cursorY, contentW, sparkH, payload.sparkline, pal);
    cursorY += sparkH + 34;

    // Top models section
    drawTopModelsSection(
      ctx,
      contentX,
      cursorY,
      contentW,
      payload,
      pal,
      options.labels.topModelsHeading,
      options.labels.noModelsLabel,
      fontSans,
      fontMono,
    );
  } else {
    const leftW = Math.round(contentW * 0.56);
    const rightW = contentW - leftW - 32;
    drawSparklineSection(ctx, contentX, cursorY, leftW, sparkH + 40, payload.sparkline, pal);
    drawTopModelsSection(
      ctx,
      contentX + leftW + 32,
      cursorY + 14,
      rightW,
      payload,
      pal,
      options.labels.topModelsHeading,
      options.labels.noModelsLabel,
      fontSans,
      fontMono,
    );
  }

  // Footer with optional EO transfer summary
  const footerBaseY = height - pad - 24;
  ctx.strokeStyle = pal.border;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(contentX, footerBaseY - 46);
  ctx.lineTo(contentX + contentW, footerBaseY - 46);
  ctx.stroke();

  if (options.includeEo && options.labels.eoSummaryLabel) {
    ctx.fillStyle = pal.textSecondary;
    ctx.font = `500 17px ${fontMono}`;
    ctx.fillText(options.labels.eoSummaryLabel, contentX, footerBaseY - 18);
  }

  ctx.fillStyle = pal.textMuted;
  ctx.font = `400 15px ${fontSans}`;
  ctx.fillText(options.labels.footerLabel, contentX, footerBaseY + 10);
}

function drawSparklineSection(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  sparkline: number[],
  pal: CardPalette,
): void {
  drawRoundedRect(ctx, x, y, w, h, 14);
  ctx.fillStyle = pal.bg;
  ctx.fill();
  ctx.strokeStyle = pal.border;
  ctx.lineWidth = 1;
  ctx.stroke();

  const innerPad = 18;
  const plotW = w - innerPad * 2;
  const plotH = h - innerPad * 2;
  const count = Math.max(1, sparkline.length);
  const slot = plotW / count;
  const barW = Math.max(3, Math.min(18, slot - 3));

  for (let i = 0; i < sparkline.length; i += 1) {
    const norm = sparkline[i];
    const bx = x + innerPad + i * slot + (slot - barW) / 2;
    const bh = norm > 0 ? Math.max(4, norm * plotH) : 2;
    const by = y + innerPad + (plotH - bh);
    ctx.fillStyle = norm > 0 ? pal.accentBar : pal.trackBg;
    drawRoundedRect(ctx, bx, by, barW, bh, 2);
    ctx.fill();
  }
}

function drawTopModelsSection(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  payload: ScrubbedShareCardPayload,
  pal: CardPalette,
  heading: string,
  emptyLabel: string,
  fontSans: string,
  fontMono: string,
): void {
  ctx.fillStyle = pal.textMuted;
  ctx.font = `600 16px ${fontSans}`;
  ctx.fillText(heading, x, y);

  if (payload.topModels.length === 0) {
    ctx.fillStyle = pal.textMuted;
    ctx.font = `400 16px ${fontSans}`;
    ctx.fillText(emptyLabel, x, y + 36);
    return;
  }

  let rowY = y + 34;
  for (const row of payload.topModels) {
    const pctText = `${formatCompactTokenCount(row.tokens)} (${(row.ratio * 100).toFixed(1)}%)`;
    ctx.font = `500 16px ${fontMono}`;
    const pctW = ctx.measureText(pctText).width;

    ctx.fillStyle = pal.textPrimary;
    ctx.font = `600 17px ${fontMono}`;
    const maxLabelW = Math.max(40, w - pctW - 16);
    ctx.fillText(row.label, x, rowY, maxLabelW);

    ctx.fillStyle = pal.textSecondary;
    ctx.font = `500 16px ${fontMono}`;
    ctx.fillText(pctText, x + w - pctW, rowY);

    drawRoundedRect(ctx, x, rowY + 8, w, 6, 3);
    ctx.fillStyle = pal.trackBg;
    ctx.fill();

    drawRoundedRect(ctx, x, rowY + 8, Math.max(4, w * row.ratio), 6, 3);
    ctx.fillStyle = pal.accentBar;
    ctx.fill();

    rowY += 36;
  }
}

export interface UsageShareCardModalProps {
  open: boolean;
  onClose: () => void;
  stats: UsageAnalyticsDashboardStats | null;
  timeWindow: UsageTimeWindow;
  defaultIncludeCost?: boolean;
  defaultTheme?: ShareCardTheme;
  formatBytes?: (bytes?: number | null) => string;
}

export const UsageShareCardModal: React.FC<UsageShareCardModalProps> = ({
  open,
  onClose,
  stats,
  timeWindow,
  defaultIncludeCost = false,
  defaultTheme = "light",
  formatBytes = formatShareBytes,
}) => {
  const { t } = useI18n();
  const [aspect, setAspect] = useState<ShareCardAspect>("3:4");
  const [theme, setTheme] = useState<ShareCardTheme>(defaultTheme);
  const [includeCost, setIncludeCost] = useState<boolean>(defaultIncludeCost);
  const [includeEo, setIncludeEo] = useState<boolean>(true);
  const [exporting, setExporting] = useState(false);

  useEffect(() => {
    setTheme(defaultTheme);
  }, [defaultTheme]);

  useEffect(() => {
    setIncludeCost(defaultIncludeCost);
  }, [defaultIncludeCost]);

  // Capture-phase Escape handler ensures Escape closes ONLY this share card modal
  // before reaching SettingsModal's bubble-phase window Escape listener.
  useEffect(() => {
    if (!open) return;
    const handleCaptureKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.isComposing || event.keyCode === 229) return;
      event.preventDefault();
      event.stopPropagation();
      onClose();
    };
    window.addEventListener("keydown", handleCaptureKeyDown, true);
    return () => window.removeEventListener("keydown", handleCaptureKeyDown, true);
  }, [open, onClose]);

  const payload = useMemo(
    () => buildScrubbedShareCardPayload(stats, timeWindow),
    [stats, timeWindow],
  );

  const windowRangeLabel = useMemo(() => {
    switch (timeWindow) {
      case "day":
        return t("settings.usageStats.windowRangeLabelDay");
      case "week":
        return t("settings.usageStats.windowRangeLabelWeek");
      case "month":
        return t("settings.usageStats.windowRangeLabelMonth");
      case "year":
        return t("settings.usageStats.windowRangeLabelYear");
      default:
        return t("settings.usageStats.windowRangeLabelAll");
    }
  }, [t, timeWindow]);

  const renderLabels = useMemo<ShareCardRenderLabels>(() => {
    const unpricedNote =
      payload.costEstimate.hasUnpriced && !payload.costEstimate.allUnpriced
        ? t("settings.usageStats.unpricedModelsNote", {
            count: payload.costEstimate.unpricedModels,
          })
        : null;
    return {
      brandTitle: "EOStage",
      windowLabel: windowRangeLabel,
      totalTokensLabel: t("settings.usageStats.tokensTitle"),
      runsLabel: t("settings.usageStats.shareCardRunsMetric", {
        runs: payload.runCount.toLocaleString(),
      }),
      cacheHitLabel: t("settings.usageStats.cacheHitRateLabel"),
      costLabel: t("settings.usageStats.colRefCost"),
      unpricedLabel: t("settings.usageStats.unpricedBadge"),
      unpricedNote,
      topModelsHeading: t("settings.usageStats.shareCardTopModelsHeading"),
      noModelsLabel: t("settings.usageStats.shareCardNoModels"),
      eoSummaryLabel: t("settings.usageStats.shareCardEoSummary", {
        tasks: payload.downloadTasks,
        bytes: formatBytes(payload.downloadBytes),
      }),
      footerLabel: t("settings.usageStats.shareCardBrandFooter"),
      categoryLabels: {
        inputNew: t("settings.usageStats.taxonomyInputNew"),
        cacheRead: t("settings.usageStats.taxonomyCacheRead"),
        cacheCreation: t("settings.usageStats.taxonomyCacheCreation"),
        output: t("settings.usageStats.taxonomyOutput"),
        reasoning: t("settings.usageStats.taxonomyReasoning"),
      },
    };
  }, [t, windowRangeLabel, payload, formatBytes]);

  if (!open) return null;

  const dims = getShareCardDimensions(aspect);
  const pal = getCardPalette(theme);
  const totalFive = FIVE_WAY_KEYS.reduce((acc, k) => acc + payload.fiveWay[k], 0);
  const costDisplay = formatReferenceCostUsd(
    payload.costEstimate.pricedCostUsd,
    renderLabels.unpricedLabel,
  );

  const buildPngBlob = async (): Promise<Blob | null> => {
    const canvas = document.createElement("canvas");
    const dpr = resolveShareCardDpr();
    canvas.width = dims.width * dpr;
    canvas.height = dims.height * dpr;
    const ctx = canvas.getContext("2d");
    if (!ctx) return null;
    ctx.scale(dpr, dpr);
    renderShareCardToCanvas(ctx, payload, {
      aspect,
      theme,
      includeCost,
      includeEo,
      labels: renderLabels,
    });
    return await new Promise<Blob | null>((resolve) => {
      canvas.toBlob((blob) => resolve(blob), "image/png");
    });
  };

  const handleDownloadPng = async () => {
    setExporting(true);
    let url: string | null = null;
    try {
      const blob = await buildPngBlob();
      if (!blob) {
        emitTopToast({ text: t("settings.usageStats.shareCardExportFailed"), tone: "danger" });
        return;
      }
      url = URL.createObjectURL(blob);
      const anchor = document.createElement("a");
      anchor.href = url;
      anchor.download = `eostage-usage-${timeWindow}-${aspect.replace(":", "x")}.png`;
      document.body.appendChild(anchor);
      anchor.click();
      anchor.remove();
      emitTopToast({ text: t("settings.usageStats.shareCardDownloaded"), tone: "success" });
    } catch {
      emitTopToast({ text: t("settings.usageStats.shareCardExportFailed"), tone: "danger" });
    } finally {
      if (url) {
        const revokeTarget = url;
        window.setTimeout(() => URL.revokeObjectURL(revokeTarget), 1000);
      }
      setExporting(false);
    }
  };

  const handleCopyPng = async () => {
    setExporting(true);
    try {
      const ClipboardItemCtor = (globalThis as { ClipboardItem?: typeof ClipboardItem })
        .ClipboardItem;
      if (
        typeof navigator === "undefined" ||
        !navigator.clipboard ||
        typeof navigator.clipboard.write !== "function" ||
        typeof ClipboardItemCtor !== "function"
      ) {
        emitTopToast({
          text: t("settings.usageStats.shareCardCopyUnsupported"),
          tone: "neutral",
        });
        return;
      }
      const blob = await buildPngBlob();
      if (!blob) {
        emitTopToast({ text: t("settings.usageStats.shareCardExportFailed"), tone: "danger" });
        return;
      }
      await navigator.clipboard.write([new ClipboardItemCtor({ "image/png": blob })]);
      emitTopToast({ text: t("settings.usageStats.shareCardCopied"), tone: "success" });
    } catch {
      emitTopToast({ text: t("settings.usageStats.shareCardCopyUnsupported"), tone: "neutral" });
    } finally {
      setExporting(false);
    }
  };

  return (
    <ModalOverlay
      closeOnBackdropClick={false}
      closeOnEscape={true}
      onClose={onClose}
      role="dialog"
      aria-modal={true}
      aria-label={t("settings.usageStats.shareCardTitle")}
      data-testid="usage-share-card-modal"
    >
      <div className="w-full max-w-3xl max-h-[90vh] overflow-y-auto rounded-card border border-sp-line bg-sp-card shadow-xl p-5 space-y-4">
        {/* Header */}
        <div className="flex items-start justify-between gap-3">
          <div className="space-y-1">
            <div className="flex items-center gap-2">
              <h3 className="text-base font-semibold text-sp-text">
                {t("settings.usageStats.shareCardTitle")}
              </h3>
              <span className="inline-flex items-center gap-1 rounded-full border border-emerald-600/25 bg-emerald-500/10 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
                <ShieldCheck className="w-3 h-3" />
                {t("settings.usageStats.shareCardPrivacyPill")}
              </span>
            </div>
            <p className="text-xs text-sp-text-secondary">
              {t("settings.usageStats.shareCardSubtitle")}
            </p>
          </div>
          <button
            type="button"
            data-testid="share-card-close-btn"
            onClick={onClose}
            aria-label={t("settings.usageStats.shareCardClose")}
            className="rounded-md p-1.5 text-sp-text-muted hover:text-sp-text hover:bg-sp-surface transition-colors"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* Controls */}
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-sp-sm border border-sp-line bg-sp-surface px-3.5 py-2.5">
          <div className="flex flex-wrap items-center gap-2">
            <div className="inline-flex rounded-md border border-sp-line bg-sp-card p-0.5 text-xs">
              <button
                type="button"
                data-testid="share-card-aspect-3x4"
                aria-pressed={aspect === "3:4"}
                onClick={() => setAspect("3:4")}
                className={`px-2.5 py-1 rounded transition-colors ${
                  aspect === "3:4"
                    ? "bg-sp-text text-sp-card font-semibold"
                    : "text-sp-text-secondary hover:text-sp-text"
                }`}
              >
                {t("settings.usageStats.shareCardAspect3x4")}
              </button>
              <button
                type="button"
                data-testid="share-card-aspect-4x3"
                aria-pressed={aspect === "4:3"}
                onClick={() => setAspect("4:3")}
                className={`px-2.5 py-1 rounded transition-colors ${
                  aspect === "4:3"
                    ? "bg-sp-text text-sp-card font-semibold"
                    : "text-sp-text-secondary hover:text-sp-text"
                }`}
              >
                {t("settings.usageStats.shareCardAspect4x3")}
              </button>
            </div>

            <div className="inline-flex rounded-md border border-sp-line bg-sp-card p-0.5 text-xs">
              <button
                type="button"
                data-testid="share-card-theme-light"
                aria-pressed={theme === "light"}
                onClick={() => setTheme("light")}
                className={`px-2.5 py-1 rounded transition-colors ${
                  theme === "light"
                    ? "bg-sp-text text-sp-card font-semibold"
                    : "text-sp-text-secondary hover:text-sp-text"
                }`}
              >
                {t("settings.usageStats.shareCardThemeLight")}
              </button>
              <button
                type="button"
                data-testid="share-card-theme-dark"
                aria-pressed={theme === "dark"}
                onClick={() => setTheme("dark")}
                className={`px-2.5 py-1 rounded transition-colors ${
                  theme === "dark"
                    ? "bg-sp-text text-sp-card font-semibold"
                    : "text-sp-text-secondary hover:text-sp-text"
                }`}
              >
                {t("settings.usageStats.shareCardThemeDark")}
              </button>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-4 text-xs text-sp-text-secondary">
            <label className="inline-flex items-center gap-1.5 cursor-pointer select-none">
              <input
                type="checkbox"
                data-testid="share-card-toggle-cost"
                checked={includeCost}
                onChange={(e) => setIncludeCost(e.target.checked)}
                className="rounded border-sp-line"
              />
              <span>{t("settings.usageStats.shareCardToggleCost")}</span>
            </label>
            <label className="inline-flex items-center gap-1.5 cursor-pointer select-none">
              <input
                type="checkbox"
                data-testid="share-card-toggle-eo"
                checked={includeEo}
                onChange={(e) => setIncludeEo(e.target.checked)}
                className="rounded border-sp-line"
              />
              <span>{t("settings.usageStats.shareCardToggleEo")}</span>
            </label>
          </div>
        </div>

        {/* Pure-SVG live preview matching Canvas layout */}
        <div
          data-testid="usage-share-card-preview"
          data-aspect={aspect}
          data-card-theme={theme}
          className="flex items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface/60 p-4"
        >
          <div
            className="w-full overflow-hidden rounded-xl shadow-md border transition-all"
            style={{
              maxWidth: aspect === "3:4" ? 360 : 520,
              aspectRatio: aspect === "3:4" ? "3 / 4" : "4 / 3",
              backgroundColor: pal.bg,
              borderColor: pal.border,
              color: pal.textPrimary,
            }}
          >
            <div
              className="h-full w-full flex flex-col justify-between p-4"
              style={{ backgroundColor: pal.cardBg }}
            >
              {/* Card Header */}
              <div className={aspect === "3:4" ? "space-y-2" : "space-y-2.5"}>
                <div
                  className="flex items-center justify-between pb-2 border-b"
                  style={{ borderColor: pal.border }}
                >
                  <span className="text-sm font-bold tracking-tight">EOStage</span>
                  <span
                    className="rounded-full px-2.5 py-0.5 text-[10px] font-semibold"
                    style={{ backgroundColor: pal.pillBg, color: pal.accentBar }}
                  >
                    {windowRangeLabel}
                  </span>
                </div>

                {/* Hero total */}
                <div>
                  <div className="text-[10px]" style={{ color: pal.textMuted }}>
                    {renderLabels.totalTokensLabel}
                  </div>
                  <div
                    className={`mt-0.5 font-bold font-mono tabular-nums tracking-tight leading-tight ${
                      aspect === "3:4" ? "text-[22px]" : "text-2xl"
                    }`}
                  >
                    {payload.totalTokens.toLocaleString()}
                  </div>
                  <div
                    className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[10px] font-mono tabular-nums"
                    style={{ color: pal.textSecondary }}
                  >
                    <span className="whitespace-nowrap">{renderLabels.runsLabel}</span>
                    <span className="whitespace-nowrap">
                      {renderLabels.cacheHitLabel} {payload.cacheHitPct.toFixed(1)}%
                    </span>
                    {includeCost && (
                      <span data-testid="share-card-preview-cost" className="whitespace-nowrap">
                        {renderLabels.costLabel} {costDisplay}
                      </span>
                    )}
                  </div>
                </div>

                {/* 5-way composition bar */}
                <div
                  className="h-2 w-full rounded-full overflow-hidden flex"
                  style={{ backgroundColor: pal.trackBg }}
                >
                  {totalFive > 0 &&
                    FIVE_WAY_KEYS.map((key) => {
                      const val = payload.fiveWay[key];
                      if (val <= 0) return null;
                      return (
                        <div
                          key={key}
                          style={{
                            width: `${(val / totalFive) * 100}%`,
                            backgroundColor: FIVE_WAY_COLORS[key],
                          }}
                        />
                      );
                    })}
                </div>

                {/* 5-way breakdown: compact 3-col / 2-row for 3:4, 5-col / 1-row for 4:3 */}
                <div
                  data-testid="share-card-preview-legend"
                  className={`grid ${
                    aspect === "3:4"
                      ? "grid-cols-3 gap-x-2 gap-y-1 text-[9.5px]"
                      : "grid-cols-5 gap-x-1.5 gap-y-1 text-[9.5px]"
                  }`}
                >
                  {FIVE_WAY_KEYS.map((key) => {
                    const val = payload.fiveWay[key];
                    const pct = totalFive > 0 ? ((val / totalFive) * 100).toFixed(1) : "0.0";
                    return (
                      <div key={key} className="min-w-0 leading-tight">
                        <div
                          className="flex items-center gap-1 truncate"
                          style={{ color: pal.textMuted }}
                        >
                          <span
                            className="w-1.5 h-1.5 rounded-[2px] shrink-0"
                            style={{ backgroundColor: FIVE_WAY_COLORS[key] }}
                          />
                          <span className="truncate">{renderLabels.categoryLabels[key]}</span>
                        </div>
                        <div
                          className={`font-mono tabular-nums font-semibold whitespace-nowrap ${
                            aspect === "3:4" ? "pl-2.5 text-[9.5px]" : "text-[9px]"
                          }`}
                        >
                          {formatCompactTokenCount(val)}{" "}
                          <span style={{ color: pal.textMuted }}>({pct}%)</span>
                        </div>
                      </div>
                    );
                  })}
                </div>
              </div>

              {/* Sparkline + Top Models */}
              <div
                data-testid="share-card-preview-body"
                className={
                  aspect === "3:4"
                    ? "space-y-2.5 my-1"
                    : "grid grid-cols-2 gap-3.5 items-start my-1"
                }
              >
                <div
                  className={`rounded-lg border ${aspect === "3:4" ? "p-2" : "p-2.5"}`}
                  style={{ backgroundColor: pal.bg, borderColor: pal.border }}
                >
                  <svg
                    viewBox="0 0 240 44"
                    className={aspect === "3:4" ? "w-full h-9" : "w-full h-20"}
                    aria-hidden="true"
                  >
                    {payload.sparkline.map((norm, i) => {
                      const slot = 240 / Math.max(1, payload.sparkline.length);
                      const bw = Math.max(2, Math.min(8, slot - 1.5));
                      const bh = norm > 0 ? Math.max(3, norm * 38) : 1.5;
                      return (
                        <rect
                          key={i}
                          x={i * slot + (slot - bw) / 2}
                          y={42 - bh}
                          width={bw}
                          height={bh}
                          rx={1}
                          fill={norm > 0 ? pal.accentBar : pal.trackBg}
                        />
                      );
                    })}
                  </svg>
                </div>

                <div className="space-y-1">
                  <div className="text-[10px] font-semibold leading-tight" style={{ color: pal.textMuted }}>
                    {renderLabels.topModelsHeading}
                  </div>
                  {payload.topModels.length === 0 ? (
                    <div className="text-[10px]" style={{ color: pal.textMuted }}>
                      {renderLabels.noModelsLabel}
                    </div>
                  ) : (
                    payload.topModels.slice(0, 4).map((m, idx) => (
                      <div key={`${m.label}-${idx}`} className="space-y-0.5 text-[9.5px] leading-tight">
                        <div className="flex items-center justify-between gap-2 font-mono tabular-nums">
                          <span className="truncate font-medium">{m.label}</span>
                          <span className="shrink-0 whitespace-nowrap" style={{ color: pal.textSecondary }}>
                            {(m.ratio * 100).toFixed(1)}%
                          </span>
                        </div>
                        <div
                          className="h-1 rounded-full overflow-hidden"
                          style={{ backgroundColor: pal.trackBg }}
                        >
                          <div
                            className="h-full rounded-full"
                            style={{
                              width: `${Math.max(4, m.ratio * 100)}%`,
                              backgroundColor: pal.accentBar,
                            }}
                          />
                        </div>
                      </div>
                    ))
                  )}
                </div>
              </div>

              {/* Footer */}
              <div
                data-testid="share-card-preview-footer"
                className="pt-2 border-t space-y-0.5 shrink-0"
                style={{ borderColor: pal.border }}
              >
                {includeEo && (
                  <div
                    data-testid="share-card-preview-eo"
                    className="text-[9.5px] font-mono tabular-nums truncate"
                    style={{ color: pal.textSecondary }}
                  >
                    {renderLabels.eoSummaryLabel}
                  </div>
                )}
                <div className="text-[9px] truncate" style={{ color: pal.textMuted }}>
                  {renderLabels.footerLabel}
                </div>
              </div>
            </div>
          </div>
        </div>

        {/* Action footer */}
        <div className="flex flex-wrap items-center justify-end gap-2 pt-1">
          <button
            type="button"
            data-testid="share-card-copy-btn"
            disabled={exporting}
            onClick={() => void handleCopyPng()}
            className="eo-settings-btn-secondary disabled:opacity-50"
          >
            <Copy className="w-3.5 h-3.5" />
            <span>{t("settings.usageStats.shareCardCopyPng")}</span>
          </button>
          <button
            type="button"
            data-testid="share-card-download-btn"
            disabled={exporting}
            onClick={() => void handleDownloadPng()}
            className="eo-settings-btn-primary disabled:opacity-50"
          >
            <Download className="w-3.5 h-3.5" />
            <span>{t("settings.usageStats.shareCardDownloadPng")}</span>
          </button>
        </div>
      </div>
    </ModalOverlay>
  );
};
