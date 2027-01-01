import { useEffect, useMemo, useState } from "react";
import { ChevronDown, ChevronUp, Palette } from "lucide-react";
import { useI18n } from "@/i18n";
import {
  CRAMERI_CANONICAL_BASES,
  CRAMERI_LEGACY_ALIASES,
  getCrameriLegendGradient,
  isCrameriZeroAnchored,
} from "@/lib/crameriColormaps";

export interface RasterColorbarLegendEntry {
  id: string;
  title: string;
  palette: string[];
  min: number;
  max: number;
  unit?: string;
  colormapId?: string | null;
  zeroAnchored?: boolean;
}

export interface RasterColorbarLegendCardProps {
  entries: RasterColorbarLegendEntry[];
  /** Bottom offset in px so the card never collides with bottom-left dock/scale bars. */
  bottomOffsetPx?: number;
}

const STATIC_DEM_PATTERN =
  /\b(?:dem|dsm|dtm|glo[-_]?30|glo[-_]?90|srtm|nasadem|fabdem|aw3d30|aster[\s_-]*gdem|merit[\s_-]*dem|elevation)\b|哥白尼.*高程|数字高程|高程模型/i;

const REDUCER_TOKEN_PATTERN = /^(?:median|mean|mosaic|min|max|first|mode|sum|中值|均值|镶嵌)$/i;

const SPECTRAL_METRIC_PATTERNS: ReadonlyArray<{ re: RegExp; label: string }> = [
  { re: /\bdnbr\b/i, label: "dNBR" },
  { re: /\bmndwi\b/i, label: "MNDWI" },
  { re: /\bndvi\b/i, label: "NDVI" },
  { re: /\bndwi\b/i, label: "NDWI" },
  { re: /\bndbi\b/i, label: "NDBI" },
  { re: /\bndmi\b/i, label: "NDMI" },
  { re: /\bndsi\b/i, label: "NDSI" },
  { re: /\bsavi\b/i, label: "SAVI" },
  { re: /\bevi\b/i, label: "EVI" },
  { re: /\bnbr\b/i, label: "NBR" },
  { re: /\bbsi\b/i, label: "BSI" },
  { re: /\blst\b/i, label: "LST" },
  { re: /\brvi\b/i, label: "RVI" },
  { re: /\bchm\b/i, label: "CHM" },
  { re: /\blai\b/i, label: "LAI" },
];

export function isStaticElevationDataset(titleOrId: string): boolean {
  return STATIC_DEM_PATTERN.test(titleOrId);
}

/**
 * Strips temporal reducer suffixes such as `(median)` / `(mean)` / `(mosaic)`
 * from static elevation datasets (Copernicus DEM, SRTM, NASADEM, FABDEM, etc.).
 */
export function stripStaticDemReducerSuffix(
  title: string,
  datasetId?: string | null,
): string {
  const trimmed = (title ?? "").trim();
  if (!trimmed) return "";
  if (
    !isStaticElevationDataset(trimmed) &&
    !(datasetId && isStaticElevationDataset(datasetId))
  ) {
    return trimmed;
  }
  const cleaned = trimmed
    .replace(/\s*[（(]([^()（）]+)[）)]/g, (full, inner: string) => {
      const parts = inner
        .split(/\s*[·•,，/]\s*/)
        .map((part) => part.trim())
        .filter((part) => part.length > 0 && !REDUCER_TOKEN_PATTERN.test(part));
      if (parts.length === 0) return "";
      return ` (${parts.join(" · ")})`;
    })
    .replace(/\s{2,}/g, " ")
    .trim();
  return cleaned || trimmed;
}

/**
 * Derives a concise, human-readable semantic tab label for the raster colorbar
 * switcher without ever middle-truncating metric tokens (e.g. `NDVI`, `COP30 DEM`).
 */
export function formatColorbarTabLabel(title: string): string {
  const clean = stripStaticDemReducerSuffix(title);
  if (!clean) return "";

  if (/(?:copernicus|哥白尼).*?(?:glo[-_]?30|30\s*m)/i.test(clean) || /\bcop30\b/i.test(clean)) {
    return "COP30 DEM";
  }
  if (/(?:copernicus|哥白尼).*?(?:glo[-_]?90|90\s*m)/i.test(clean) || /\bcop90\b/i.test(clean)) {
    return "COP90 DEM";
  }
  if (/(?:copernicus|哥白尼).*?\bdem\b/i.test(clean)) {
    return "COP30 DEM";
  }
  if (/\bnasadem\b/i.test(clean)) return "NASADEM";
  if (/\bfabdem\b/i.test(clean)) return "FABDEM";
  if (/\bsrtm\b/i.test(clean)) return "SRTM DEM";
  if (/\baw3d30\b/i.test(clean)) return "AW3D30 DEM";
  if (/\baster[\s_-]*gdem\b/i.test(clean)) return "ASTER GDEM";
  if (/\bmerit[\s_-]*dem\b/i.test(clean)) return "MERIT DEM";

  for (const { re, label } of SPECTRAL_METRIC_PATTERNS) {
    if (re.test(clean)) {
      return label;
    }
  }

  const beforeParen = clean.replace(/\s*[（(][^()（）]*[）)]\s*$/, "").trim();
  return beforeParen || clean;
}

export function formatColorbarTickValue(value: number): string {
  if (!Number.isFinite(value)) return "—";
  const abs = Math.abs(value);
  if (abs >= 1000) return value.toFixed(0);
  if (abs >= 10) return value.toFixed(1);
  if (abs >= 0.01 || abs === 0) return value.toFixed(2);
  return value.toExponential(1);
}

export function normalizePaletteColor(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return "#71717a";
  if (trimmed.startsWith("#") || trimmed.startsWith("rgb") || trimmed.startsWith("hsl")) {
    return trimmed;
  }
  return `#${trimmed}`;
}

function isKnownCrameriColormapId(raw: string | null | undefined): raw is string {
  const trimmed = typeof raw === "string" ? raw.trim() : "";
  if (!trimmed || trimmed.toLowerCase() === "gdal_palette") return false;
  const aliased = CRAMERI_LEGACY_ALIASES[trimmed.toLowerCase()] ?? trimmed;
  const baseCandidate =
    aliased.endsWith("_r") || aliased.endsWith("_R") ? aliased.slice(0, -2) : aliased;
  return Boolean(CRAMERI_CANONICAL_BASES[baseCandidate.toLowerCase()]);
}

export interface ContinuousLegendVisual {
  gradientCss: string;
  zeroPct: number | null;
  isZeroAnchored: boolean;
}

/**
 * Computes the physically accurate CSS gradient and zero-anchor tick position
 * for both linear palettes and zero-anchored Crameri ramps (`oleron`, `cork`,
 * `cork_r`, `roma`, etc.). When `zeroAnchored` is active and `min < 0 < max`,
 * `0` is positioned at `zeroPct = (-min / (max - min)) * 100` so asymmetric
 * ranges (e.g. coastal topo-bathy DEM `[-250, +1400]`) pin sea level `0` to
 * the true ramp pivot instead of mislabeling `(min + max) / 2`.
 */
export function buildContinuousLegendVisual(entry: {
  palette: string[];
  min: number;
  max: number;
  colormapId?: string | null;
  zeroAnchored?: boolean;
}): ContinuousLegendVisual {
  const hasCrameri = isKnownCrameriColormapId(entry.colormapId);
  const straddlesZero =
    Number.isFinite(entry.min) &&
    Number.isFinite(entry.max) &&
    entry.min < 0 &&
    entry.max > 0;
  const isZeroAnchored =
    straddlesZero &&
    (entry.zeroAnchored === true ||
      (entry.zeroAnchored !== false && hasCrameri && isCrameriZeroAnchored(entry.colormapId!)));
  const zeroPct = isZeroAnchored ? ((-entry.min) / (entry.max - entry.min)) * 100 : null;
  const useExactPaletteStops = entry.palette.length >= 32;
  const gradientCss =
    !useExactPaletteStops && hasCrameri
      ? getCrameriLegendGradient(entry.colormapId!, zeroPct)
      : `linear-gradient(90deg, ${entry.palette.map(normalizePaletteColor).join(", ")})`;
  return { gradientCss, zeroPct, isZeroAnchored };
}

export function RasterColorbarLegendCard({
  entries,
  bottomOffsetPx = 44,
}: RasterColorbarLegendCardProps) {
  const { t } = useI18n();
  const [collapsed, setCollapsed] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);

  const validEntries = useMemo(
    () =>
      entries
        .filter(
          (entry) =>
            Array.isArray(entry.palette) &&
            entry.palette.length >= 2 &&
            entry.palette.every((color) => typeof color === "string" && color.trim().length > 0) &&
            Number.isFinite(entry.min) &&
            Number.isFinite(entry.max),
        )
        .map((entry) => ({
          ...entry,
          title: stripStaticDemReducerSuffix(entry.title),
        })),
    [entries],
  );

  const tabLabelsById = useMemo(() => {
    const baseLabels = validEntries.map((entry) => ({
      id: entry.id,
      title: entry.title,
      base: formatColorbarTabLabel(entry.title),
    }));
    const counts = new Map<string, number>();
    for (const item of baseLabels) {
      counts.set(item.base, (counts.get(item.base) ?? 0) + 1);
    }
    const resolved = new Map<string, string>();
    for (const item of baseLabels) {
      if ((counts.get(item.base) ?? 0) <= 1) {
        resolved.set(item.id, item.base);
      } else {
        const parenMatch = item.title.match(/[（(]([^()（）]+)[）)]\s*$/);
        const qualifier = parenMatch?.[1]?.trim();
        resolved.set(item.id, qualifier ? `${item.base} ${qualifier}` : item.title);
      }
    }
    return resolved;
  }, [validEntries]);

  useEffect(() => {
    if (selectedId && !validEntries.some((entry) => entry.id === selectedId)) {
      setSelectedId(null);
    }
  }, [validEntries, selectedId]);

  if (validEntries.length === 0) return null;

  const active =
    validEntries.find((entry) => entry.id === selectedId) ?? validEntries[0];
  const visual = buildContinuousLegendVisual(active);
  const midValue = active.min / 2 + active.max / 2;

  return (
    <div
      data-testid="raster-colorbar-legend-card"
      style={{ bottom: `${bottomOffsetPx}px` }}
      className="pointer-events-auto absolute left-[58px] z-[540] w-[240px] max-w-[calc(100%-4.5rem)] rounded-sp-card border border-sp-line bg-sp-surface/95 text-sp-text shadow-overlay backdrop-blur-md"
      onPointerDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
    >
      <div className="flex items-center justify-between gap-1.5 px-2.5 py-1.5">
        <div className="min-w-0 flex items-center gap-1.5">
          <Palette className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
          <span
            className="min-w-0 truncate text-xs font-medium text-sp-text"
            title={active.title}
            data-testid="raster-colorbar-legend-title"
          >
            {active.title}
          </span>
        </div>
        <button
          type="button"
          data-testid="raster-colorbar-legend-toggle"
          aria-expanded={!collapsed}
          aria-label={
            collapsed
              ? t("panels.map.rasterLegendExpand")
              : t("panels.map.rasterLegendCollapse")
          }
          title={
            collapsed
              ? t("panels.map.rasterLegendExpand")
              : t("panels.map.rasterLegendCollapse")
          }
          onClick={() => setCollapsed((prev) => !prev)}
          className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer transition-colors"
        >
          {collapsed ? (
            <ChevronUp className="h-3.5 w-3.5" />
          ) : (
            <ChevronDown className="h-3.5 w-3.5" />
          )}
        </button>
      </div>

      {!collapsed && (
        <div className="border-t border-sp-divider px-2.5 py-2 space-y-1.5">
          {validEntries.length > 1 && (
            <div className="flex flex-wrap gap-1">
              {validEntries.map((entry) => {
                const isSelected = entry.id === active.id;
                const tabLabel = tabLabelsById.get(entry.id) ?? entry.title;
                return (
                  <button
                    key={entry.id}
                    type="button"
                    data-testid={`raster-colorbar-legend-tab-${entry.id}`}
                    aria-pressed={isSelected}
                    title={entry.title}
                    onClick={() => setSelectedId(entry.id)}
                    className={`max-w-[120px] inline-flex items-center rounded-sp-xs border px-1.5 py-0.5 text-xs outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer transition-colors ${
                      isSelected
                        ? "border-sp-text/30 bg-sp-hover font-medium text-sp-text"
                        : "border-transparent text-sp-text-muted hover:border-sp-line hover:text-sp-text"
                    }`}
                  >
                    <span className="truncate">{tabLabel}</span>
                  </button>
                );
              })}
            </div>
          )}

          <div
            data-testid="raster-colorbar-gradient"
            data-colormap={active.colormapId ?? undefined}
            data-zero-pct={visual.zeroPct !== null ? visual.zeroPct.toFixed(2) : undefined}
            className="relative h-2.5 w-full rounded-full border border-sp-line/70"
            style={{ background: visual.gradientCss }}
          >
            {visual.isZeroAnchored && visual.zeroPct !== null && (
              <span
                data-testid="raster-colorbar-zero-marker"
                className="pointer-events-none absolute top-0 bottom-0 w-px bg-sp-text/75"
                style={{ left: `${visual.zeroPct}%` }}
              />
            )}
          </div>

          {visual.isZeroAnchored && visual.zeroPct !== null ? (
            <div className="relative flex items-center justify-between gap-2 text-xs font-mono tabular-nums text-sp-text-secondary">
              <span data-testid="raster-colorbar-min">{formatColorbarTickValue(active.min)}</span>
              {visual.zeroPct >= 10 && visual.zeroPct <= 90 && (
                <span
                  data-testid="raster-colorbar-zero-tick"
                  className="absolute top-0 -translate-x-1/2 text-sp-text-muted"
                  style={{ left: `${visual.zeroPct}%` }}
                >
                  0
                </span>
              )}
              <span data-testid="raster-colorbar-max">
                {formatColorbarTickValue(active.max)}
                {active.unit ? ` ${active.unit}` : ""}
              </span>
            </div>
          ) : (
            <div className="flex items-center justify-between gap-2 text-xs font-mono tabular-nums text-sp-text-secondary">
              <span data-testid="raster-colorbar-min">{formatColorbarTickValue(active.min)}</span>
              <span className="text-sp-text-muted">{formatColorbarTickValue(midValue)}</span>
              <span data-testid="raster-colorbar-max">
                {formatColorbarTickValue(active.max)}
                {active.unit ? ` ${active.unit}` : ""}
              </span>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
