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

export interface InsarBurstColorbarProps {
  mode: "phase" | "coherence";
  wavelengthM?: number | null;
  className?: string;
  "data-testid"?: string;
}

export function InsarBurstColorbar({
  mode,
  wavelengthM = null,
  className,
  "data-testid": dataTestId = "insar-burst-colorbar",
}: InsarBurstColorbarProps) {
  const { t } = useI18n();
  const isPhase = mode === "phase";
  const lamM =
    typeof wavelengthM === "number" && Number.isFinite(wavelengthM) && wavelengthM > 0
      ? wavelengthM
      : 0.05546576;
  const halfCycleCm = (lamM * 50.0).toFixed(2);

  return (
    <div
      data-testid={dataTestId}
      data-mode={mode}
      className={cn("space-y-1 pt-2 px-1 text-xs tabular-nums", className)}
    >
      <div className="flex items-center justify-between gap-2 text-sp-text-muted leading-tight">
        <span className="truncate">
          {isPhase
            ? t("panels.insarWorkbench.burstColorbarPhaseCaption", { cm: halfCycleCm })
            : t("panels.insarWorkbench.burstColorbarCoherenceCaption")}
        </span>
      </div>

      <div
        aria-hidden="true"
        className="h-2.5 w-full rounded-[3px] border border-sp-line/70"
        style={{ background: isPhase ? TWILIGHT_SHIFTED_GRADIENT : VIRIDIS_GRADIENT }}
      />

      <div className="flex items-center justify-between gap-2 font-mono text-xs text-sp-text-secondary leading-tight">
        <span>{isPhase ? "-π" : "0.0"}</span>
        <span>{isPhase ? "0" : "0.5"}</span>
        <span>{isPhase ? "+π" : "1.0"}</span>
      </div>
    </div>
  );
}
