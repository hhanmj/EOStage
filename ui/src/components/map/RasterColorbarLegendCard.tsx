import { useEffect, useMemo, useState } from "react";
import { ChevronDown, ChevronUp, Palette } from "lucide-react";
import { useI18n } from "@/i18n";
import { splitFilenameMiddle } from "@/lib/filenameTruncate";

export interface RasterColorbarLegendEntry {
  id: string;
  title: string;
  palette: string[];
  min: number;
  max: number;
  unit?: string;
}

export interface RasterColorbarLegendCardProps {
  entries: RasterColorbarLegendEntry[];
  /** Bottom offset in px so the card never collides with bottom-left dock/scale bars. */
  bottomOffsetPx?: number;
}

export function formatColorbarTickValue(value: number): string {
  if (!Number.isFinite(value)) return "—";
  const abs = Math.abs(value);
  if (abs >= 1000) return value.toFixed(0);
  if (abs >= 10) return value.toFixed(1);
  if (abs >= 0.01 || abs === 0) return value.toFixed(2);
  return value.toExponential(1);
}

function normalizePaletteColor(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return "#71717a";
  if (trimmed.startsWith("#") || trimmed.startsWith("rgb") || trimmed.startsWith("hsl")) {
    return trimmed;
  }
  return `#${trimmed}`;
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
      entries.filter(
        (entry) =>
          Array.isArray(entry.palette) &&
          entry.palette.length >= 2 &&
          entry.palette.every((color) => typeof color === "string" && color.trim().length > 0) &&
          Number.isFinite(entry.min) &&
          Number.isFinite(entry.max),
      ),
    [entries],
  );

  useEffect(() => {
    if (validEntries.length === 0) {
      setSelectedId(null);
      return;
    }
    if (!selectedId || !validEntries.some((entry) => entry.id === selectedId)) {
      setSelectedId(validEntries[0].id);
    }
  }, [validEntries, selectedId]);

  if (validEntries.length === 0) return null;

  const active =
    validEntries.find((entry) => entry.id === selectedId) ?? validEntries[0];
  const gradientCss = `linear-gradient(90deg, ${active.palette.map(normalizePaletteColor).join(", ")})`;
  const midValue = active.min / 2 + active.max / 2;
  const [head, tail] = splitFilenameMiddle(active.title);

  return (
    <div
      data-testid="raster-colorbar-legend-card"
      style={{ bottom: `${bottomOffsetPx}px` }}
      className="pointer-events-auto absolute left-3 z-[540] w-[240px] max-w-[calc(100%-1.5rem)] rounded-sp-card border border-sp-line bg-sp-surface/95 text-sp-text shadow-overlay backdrop-blur-md"
      onPointerDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
    >
      <div className="flex items-center justify-between gap-1.5 px-2.5 py-1.5">
        <div className="min-w-0 flex items-center gap-1.5">
          <Palette className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
          <span
            className="min-w-0 flex items-baseline text-xs font-medium text-sp-text"
            title={active.title}
            data-testid="raster-colorbar-legend-title"
          >
            <span className="truncate">{head}</span>
            {tail && <span className="shrink-0 whitespace-nowrap">{tail}</span>}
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
                const [eHead, eTail] = splitFilenameMiddle(entry.title);
                return (
                  <button
                    key={entry.id}
                    type="button"
                    data-testid={`raster-colorbar-legend-tab-${entry.id}`}
                    aria-pressed={isSelected}
                    title={entry.title}
                    onClick={() => setSelectedId(entry.id)}
                    className={`max-w-[100px] inline-flex items-baseline rounded-sp-xs border px-1.5 py-0.5 text-xs outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer transition-colors ${
                      isSelected
                        ? "border-sp-text/30 bg-sp-hover font-medium text-sp-text"
                        : "border-transparent text-sp-text-muted hover:border-sp-line hover:text-sp-text"
                    }`}
                  >
                    <span className="truncate">{eHead}</span>
                    {eTail && <span className="shrink-0 whitespace-nowrap">{eTail}</span>}
                  </button>
                );
              })}
            </div>
          )}

          <div
            data-testid="raster-colorbar-gradient"
            className="h-2.5 w-full rounded-full border border-sp-line/70"
            style={{ background: gradientCss }}
          />

          <div className="flex items-center justify-between gap-2 text-xs font-mono tabular-nums text-sp-text-secondary">
            <span data-testid="raster-colorbar-min">{formatColorbarTickValue(active.min)}</span>
            <span className="text-sp-text-muted">{formatColorbarTickValue(midValue)}</span>
            <span data-testid="raster-colorbar-max">
              {formatColorbarTickValue(active.max)}
              {active.unit ? ` ${active.unit}` : ""}
            </span>
          </div>
        </div>
      )}
    </div>
  );
}
