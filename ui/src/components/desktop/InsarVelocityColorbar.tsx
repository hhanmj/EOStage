import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  computeAsymmetricZeroPct,
  getColormapPolarityInfo,
  getVelocityColormapGradient,
  isValidAsymmetricRange,
  normalizeVelocityColormap,
  type InsarStretchMode,
  type InsarVelocityColormap,
} from "@/lib/insarMintpyPlot";

export interface InsarVelocityColorbarProps {
  /** Symmetric clip bound used by the worker PNG renderer (`p95`/`p98`/`override`). */
  vabs: number | null | undefined;
  /** Active velocity colormap (canonical Crameri v8.0.1 ID or legacy alias). */
  colormap?: InsarVelocityColormap | string | null;
  /** Optional stretch mode (`auto` | `symmetric` | `asymmetric`). */
  stretchMode?: InsarStretchMode | null;
  /** Optional explicit lower bound in mm/yr for asymmetric stretch. */
  vmin?: number | null;
  /** Optional explicit upper bound in mm/yr for asymmetric stretch. */
  vmax?: number | null;
  /** Optional honest scale label (e.g. shared vs independent scale in compare view). */
  scaleTag?: string;
  className?: string;
  "data-testid"?: string;
}

function formatTick(value: number): string {
  const clean = Object.is(value, -0) ? 0 : value;
  const rounded = Math.abs(clean) >= 100 ? clean.toFixed(0) : clean.toFixed(1);
  return rounded.replace(/\.0$/, "");
}

function resolvePolarityCaptionKeys(negativeKey: string | null, positiveKey: string | null): {
  neg: MessageKey;
  pos: MessageKey;
} | null {
  if (!negativeKey || !positiveKey) return null;
  const negMap: Record<string, MessageKey> = {
    red: "panels.insarWorkbench.colorbarSubsidenceClassic",
    blue: "panels.insarWorkbench.colorbarSubsidenceBlue",
    magenta: "panels.insarWorkbench.colorbarSubsidenceMagenta",
    green: "panels.insarWorkbench.colorbarSubsidenceGreen",
    olive_brown: "panels.insarWorkbench.colorbarSubsidenceOlive",
  };
  const posMap: Record<string, MessageKey> = {
    blue: "panels.insarWorkbench.colorbarUpliftClassic",
    red: "panels.insarWorkbench.colorbarUpliftRed",
    green: "panels.insarWorkbench.colorbarUpliftGreen",
    magenta: "panels.insarWorkbench.colorbarUpliftMagenta",
    olive_brown: "panels.insarWorkbench.colorbarUpliftOlive",
  };
  return {
    neg: negMap[negativeKey] ?? "panels.insarWorkbench.colorbarSubsidenceClassic",
    pos: posMap[positiveKey] ?? "panels.insarWorkbench.colorbarUpliftClassic",
  };
}

export function InsarVelocityColorbar({
  vabs,
  colormap = "roma",
  stretchMode = "auto",
  vmin = null,
  vmax = null,
  scaleTag,
  className,
  "data-testid": dataTestId = "insar-velocity-colorbar",
}: InsarVelocityColorbarProps) {
  const { t } = useI18n();

  const useAsymmetric =
    stretchMode === "asymmetric" && isValidAsymmetricRange(vmin, vmax);

  if (!useAsymmetric && (typeof vabs !== "number" || !Number.isFinite(vabs) || vabs <= 0)) {
    return null;
  }

  const resolvedColormap = normalizeVelocityColormap(colormap);
  const polarity = getColormapPolarityInfo(resolvedColormap);
  const zeroPct = useAsymmetric ? computeAsymmetricZeroPct(vmin, vmax) : null;
  const gradient = useAsymmetric
    ? getVelocityColormapGradient(resolvedColormap, { mode: "asymmetric", vmin, vmax })
    : getVelocityColormapGradient(resolvedColormap);

  const polarityKeys = resolvePolarityCaptionKeys(
    polarity.negativeColorKey,
    polarity.positiveColorKey,
  );
  const showNeutralMid = resolvedColormap === "roma" && !useAsymmetric;
  const bound = typeof vabs === "number" && Number.isFinite(vabs) && vabs > 0 ? formatTick(vabs) : "";
  const leftLabel = useAsymmetric ? formatTick(vmin as number) : `-${bound}`;
  const rightLabel = useAsymmetric ? formatTick(vmax as number) : `+${bound}`;
  const showZeroTick = !useAsymmetric || (zeroPct !== null && polarity.zeroAnchored);

  return (
    <div
      data-testid={dataTestId}
      data-vabs={String(vabs ?? "")}
      data-colormap={resolvedColormap}
      data-stretch-mode={useAsymmetric ? "asymmetric" : stretchMode ?? "auto"}
      data-vmin={useAsymmetric ? String(vmin) : undefined}
      data-vmax={useAsymmetric ? String(vmax) : undefined}
      data-zero-pct={zeroPct !== null ? zeroPct.toFixed(2) : undefined}
      className={cn("space-y-0.5 text-xs tabular-nums", className)}
    >
      <div className="flex items-center justify-between gap-2 text-sp-text-muted leading-tight">
        <span className="truncate">{t("panels.insarWorkbench.colorbarUnitLabel")}</span>
        <div className="flex items-center gap-1.5 shrink-0">
          {useAsymmetric && zeroPct !== null && polarity.zeroAnchored && (
            <span
              data-testid={`${dataTestId}-zero-anchor-tag`}
              title={t("panels.insarWorkbench.colorbarZeroAnchorTooltip")}
              className="rounded-sp-sm border border-sp-line bg-sp-surface px-1 py-0 text-xs font-medium text-sp-text-secondary whitespace-nowrap"
            >
              {t("panels.insarWorkbench.stretchZeroAnchoredBadge")}
            </span>
          )}
          {scaleTag && (
            <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0 text-xs font-medium text-sp-text-secondary shrink-0 whitespace-nowrap">
              {scaleTag}
            </span>
          )}
        </div>
      </div>

      <div
        aria-hidden="true"
        className="relative h-2 w-full rounded-[3px] border border-sp-line/70"
        style={{ background: gradient }}
      >
        {useAsymmetric && zeroPct !== null && polarity.zeroAnchored && (
          <span
            data-testid={`${dataTestId}-zero-marker`}
            className="absolute top-0 bottom-0 w-px bg-sp-text/70"
            style={{ left: `${zeroPct}%` }}
          />
        )}
      </div>

      {useAsymmetric && zeroPct !== null && polarity.zeroAnchored ? (
        <div className="relative flex items-center justify-between font-mono text-xs text-sp-text-secondary leading-tight">
          <span>{leftLabel}</span>
          {zeroPct >= 10 && zeroPct <= 90 && (
            <span
              data-testid={`${dataTestId}-zero-tick`}
              className="absolute top-0 -translate-x-1/2"
              style={{ left: `${zeroPct}%` }}
            >
              0
            </span>
          )}
          <span>{rightLabel}</span>
        </div>
      ) : (
        <div className="flex items-center justify-between gap-2 font-mono text-xs text-sp-text-secondary leading-tight">
          <span>{leftLabel}</span>
          {showZeroTick && <span>0</span>}
          <span>{rightLabel}</span>
        </div>
      )}

      {(() => {
        const straddlesZero = !useAsymmetric || zeroPct !== null;
        if (polarityKeys) {
          if (!straddlesZero) return null;
          return (
            <div
              data-testid={`${dataTestId}-polarity-caption`}
              className="flex items-center justify-between gap-2 text-xs text-sp-text-muted leading-tight"
            >
              <span className="truncate">{t(polarityKeys.neg)}</span>
              {showNeutralMid && (
                <span className="truncate text-center">
                  {t("panels.insarWorkbench.colorbarStableClassic")}
                </span>
              )}
              <span className="truncate text-right">{t(polarityKeys.pos)}</span>
            </div>
          );
        }
        return (
          <div className="flex items-center justify-between gap-2 text-xs text-sp-text-muted leading-tight">
            <span className="truncate font-mono text-xs text-sp-text-muted">
              {resolvedColormap} · {t("panels.insarWorkbench.cmapAttribution")}
            </span>
          </div>
        );
      })()}
    </div>
  );
}
