import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";

/**
 * Exact cyclic Twilight-shifted colormap stops matching
 * `crates/insar-burst-l2/src/preview.rs:twilight_shifted_rgb`.
 */
const TWILIGHT_SHIFTED_GRADIENT =
  "linear-gradient(to right, #2f1436 0%, #623e92 12.5%, #5986c6 25%, #98c1d9 37.5%, #e2d9e2 50%, #d8a580 62.5%, #bf5c52 75%, #7b264a 87.5%, #2f1436 100%)";

/**
 * Exact perceptually uniform Viridis colormap stops matching
 * `crates/insar-burst-l2/src/preview.rs:viridis_rgb`.
 */
const VIRIDIS_GRADIENT =
  "linear-gradient(to right, #440154 0%, #482878 12.5%, #3e4a89 25%, #31688e 37.5%, #26828e 50%, #1f9e89 62.5%, #35b779 75%, #6dcd59 87.5%, #fde725 100%)";

/**
 * Exact 11-stop `RdBu_r` diverging colormap matching MintPy velocity preview &
 * `crates/insar-burst-l2/src/preview.rs:rdbu_r_rgb`:
 * negative (subsidence / away from radar) = `#053061` (deep blue),
 * zero = `#f7f6f6` (white),
 * positive (uplift / toward radar) = `#67001f` (deep red).
 */
const RDBU_R_GRADIENT =
  "linear-gradient(to right, #053061 0%, #2065ab 10%, #4393c3 20%, #90c4dd 30%, #d1e5f0 40%, #f7f6f6 50%, #fddbc7 60%, #f3a481 70%, #d6604d 80%, #b1182b 90%, #67001f 100%)";

export type InsarBurstColorbarMode = "phase" | "filtered" | "unwrapped" | "los_mm" | "coherence";

export interface InsarBurstColorbarProps {
  mode: InsarBurstColorbarMode;
  wavelengthM?: number | null;
  losClipAbsMm?: number | null;
  className?: string;
  "data-testid"?: string;
}

export function InsarBurstColorbar({
  mode,
  wavelengthM = null,
  losClipAbsMm = null,
  className,
  "data-testid": dataTestId = "insar-burst-colorbar",
}: InsarBurstColorbarProps) {
  const { t } = useI18n();
  const lamM =
    typeof wavelengthM === "number" && Number.isFinite(wavelengthM) && wavelengthM > 0
      ? wavelengthM
      : 0.05546576;
  const halfCycleCm = (lamM * 50.0).toFixed(2);
  const clipMm =
    typeof losClipAbsMm === "number" && Number.isFinite(losClipAbsMm)
      ? Math.max(1.0, Math.abs(losClipAbsMm))
      : 20.0;
  const clipRad = Math.max(1.0, (clipMm * (4.0 * Math.PI)) / (1000.0 * lamM));

  const isCyclic = mode === "phase" || mode === "filtered";
  const isCoh = mode === "coherence";
  const isLos = mode === "los_mm";

  const gradient = isCyclic
    ? TWILIGHT_SHIFTED_GRADIENT
    : isCoh
      ? VIRIDIS_GRADIENT
      : RDBU_R_GRADIENT;

  const caption = isCyclic
    ? t("panels.insarWorkbench.burstColorbarPhaseCaption", { cm: halfCycleCm })
    : isCoh
      ? t("panels.insarWorkbench.burstColorbarCoherenceCaption")
      : isLos
        ? t("panels.insarWorkbench.burstColorbarLosCaption")
        : t("panels.insarWorkbench.burstColorbarUnwrappedCaption");

  const ticks: [string, string, string] = isCyclic
    ? ["-π", "0", "+π"]
    : isCoh
      ? ["0.0", "0.5", "1.0"]
      : isLos
        ? [`-${clipMm.toFixed(1)}`, "0.0", `+${clipMm.toFixed(1)}`]
        : [`-${clipRad.toFixed(1)}`, "0.0", `+${clipRad.toFixed(1)}`];

  return (
    <div
      data-testid={dataTestId}
      data-mode={mode}
      className={cn("space-y-1 pt-2 px-1 text-xs tabular-nums", className)}
    >
      <div className="flex items-center justify-between gap-2 text-sp-text-muted leading-tight">
        <span className="truncate">{caption}</span>
      </div>

      <div
        aria-hidden="true"
        className="h-2.5 w-full rounded-[3px] border border-sp-line/70"
        style={{ background: gradient }}
      />

      <div className="flex items-center justify-between gap-2 font-mono text-xs text-sp-text-secondary leading-tight">
        <span>{ticks[0]}</span>
        <span>{ticks[1]}</span>
        <span>{ticks[2]}</span>
      </div>
    </div>
  );
}
