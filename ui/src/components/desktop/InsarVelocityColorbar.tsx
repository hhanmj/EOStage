import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  getVelocityColormapGradient,
  normalizeVelocityColormap,
  type InsarVelocityColormap,
} from "@/lib/insarMintpyPlot";

export interface InsarVelocityColorbarProps {
  /** Symmetric clip bound used by the worker PNG renderer (`p95`/`p98`/`override`). */
  vabs: number | null | undefined;
  /** Active velocity colormap (`turbo_r` default, `jet_r`, or `rdbu_r`). */
  colormap?: InsarVelocityColormap | string | null;
  /** Optional honest scale label (e.g. shared vs independent scale in compare view). */
  scaleTag?: string;
  className?: string;
  "data-testid"?: string;
}

function formatTick(value: number): string {
  const rounded = Math.abs(value) >= 100 ? value.toFixed(0) : value.toFixed(1);
  return rounded.replace(/\.0$/, "");
}

export function InsarVelocityColorbar({
  vabs,
  colormap = "roma",
  scaleTag,
  className,
  "data-testid": dataTestId = "insar-velocity-colorbar",
}: InsarVelocityColorbarProps) {
  const { t } = useI18n();
  if (typeof vabs !== "number" || !Number.isFinite(vabs) || vabs <= 0) {
    return null;
  }

  const resolvedColormap = normalizeVelocityColormap(colormap);
  const gradient = getVelocityColormapGradient(resolvedColormap);
  const isRedSubsidence =
    resolvedColormap !== "vik" &&
    resolvedColormap !== "roma_r" &&
    resolvedColormap !== "berlin" &&
    resolvedColormap !== "broc" &&
    resolvedColormap !== "cork";
  const showNeutralMid = resolvedColormap === "roma";
  const bound = formatTick(vabs);

  return (
    <div
      data-testid={dataTestId}
      data-vabs={String(vabs)}
      data-colormap={resolvedColormap}
      className={cn("space-y-0.5 text-xs tabular-nums", className)}
    >
      <div className="flex items-center justify-between gap-2 text-sp-text-muted leading-tight">
        <span className="truncate">{t("panels.insarWorkbench.colorbarUnitLabel")}</span>
        {scaleTag && (
          <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0 text-xs font-medium text-sp-text-secondary shrink-0 whitespace-nowrap">
            {scaleTag}
          </span>
        )}
      </div>

      <div
        aria-hidden="true"
        className="h-2 w-full rounded-[3px] border border-sp-line/70"
        style={{ background: gradient }}
      />

      <div className="flex items-center justify-between gap-2 font-mono text-xs text-sp-text-secondary leading-tight">
        <span>-{bound}</span>
        <span>0</span>
        <span>+{bound}</span>
      </div>

      <div className="flex items-center justify-between gap-2 text-xs text-sp-text-muted leading-tight">
        <span className="truncate">
          {t(
            isRedSubsidence
              ? "panels.insarWorkbench.colorbarSubsidenceClassic"
              : "panels.insarWorkbench.colorbarSubsidence",
          )}
        </span>
        {showNeutralMid && (
          <span className="truncate text-center">
            {t("panels.insarWorkbench.colorbarStableClassic")}
          </span>
        )}
        <span className="truncate text-right">
          {t(
            isRedSubsidence
              ? "panels.insarWorkbench.colorbarUpliftClassic"
              : "panels.insarWorkbench.colorbarUplift",
          )}
        </span>
      </div>
    </div>
  );
}
