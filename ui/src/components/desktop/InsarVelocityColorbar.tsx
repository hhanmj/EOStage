import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";

/**
 * Exact matplotlib `RdBu_r` 11-stop diverging colormap matching
 * `src-tauri/src/insar_mintpy_worker.py:render_velocity_rgba` (`plt.get_cmap("RdBu_r")`),
 * where negative values (blue) indicate subsidence / motion away from the satellite
 * and positive values (red) indicate uplift / motion toward the satellite.
 */
const RDBU_R_GRADIENT =
  "linear-gradient(to right, #053061 0%, #2065ab 10%, #4393c3 20%, #90c4dd 30%, #d1e5f0 40%, #f7f6f6 50%, #fddbc7 60%, #f3a481 70%, #d6604d 80%, #b1182b 90%, #67001f 100%)";

export interface InsarVelocityColorbarProps {
  /** Symmetric clip bound used by the worker PNG renderer (`p98_abs_mm_yr`). */
  vabs: number | null | undefined;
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
  scaleTag,
  className,
  "data-testid": dataTestId = "insar-velocity-colorbar",
}: InsarVelocityColorbarProps) {
  const { t } = useI18n();
  if (typeof vabs !== "number" || !Number.isFinite(vabs) || vabs <= 0) {
    return null;
  }

  const bound = formatTick(vabs);

  return (
    <div
      data-testid={dataTestId}
      data-vabs={String(vabs)}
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
        style={{ background: RDBU_R_GRADIENT }}
      />

      <div className="flex items-center justify-between gap-2 font-mono text-xs text-sp-text-secondary leading-tight">
        <span>-{bound}</span>
        <span>0</span>
        <span>+{bound}</span>
      </div>

      <div className="flex items-center justify-between gap-2 text-xs text-sp-text-muted leading-tight">
        <span className="truncate">{t("panels.insarWorkbench.colorbarSubsidence")}</span>
        <span className="truncate text-right">{t("panels.insarWorkbench.colorbarUplift")}</span>
      </div>
    </div>
  );
}
