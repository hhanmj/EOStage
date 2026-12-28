import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  getVelocityColormapGradient,
  OSLO_LEGEND_GRADIENT,
  ROMAO_LEGEND_GRADIENT,
  type InsarVelocityColormap,
} from "@/lib/insarMintpyPlot";

export type InsarBurstColorbarMode = "phase" | "filtered" | "unwrapped" | "los_mm" | "coherence";

export interface InsarBurstColorbarProps {
  mode: InsarBurstColorbarMode;
  wavelengthM?: number | null;
  losClipAbsMm?: number | null;
  colormap?: InsarVelocityColormap | string | null;
  className?: string;
  "data-testid"?: string;
}

export function InsarBurstColorbar({
  mode,
  wavelengthM = null,
  losClipAbsMm = null,
  colormap = "roma",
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
      ? Math.max(2.0, Math.abs(losClipAbsMm))
      : 20.0;
  const clipRad = Math.max(1.0, (clipMm * (4.0 * Math.PI)) / (1000.0 * lamM));

  const isCyclic = mode === "phase" || mode === "filtered";
  const isCoh = mode === "coherence";
  const isLos = mode === "los_mm";

  const gradient = isCyclic
    ? ROMAO_LEGEND_GRADIENT
    : isCoh
      ? OSLO_LEGEND_GRADIENT
      : getVelocityColormapGradient(colormap ?? "roma");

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
