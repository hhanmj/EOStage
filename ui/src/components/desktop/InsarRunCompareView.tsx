import { useMemo, useState } from "react";
import { GitCompare } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  formatPipelineDuration,
  formatSanitizedDirDisplay,
} from "@/lib/insarPipelineFormatting";
import { InsarVelocityColorbar } from "./InsarVelocityColorbar";
import type { InsarProjectRunEntry } from "@/shell/api/insarProject";

export interface InsarRunCompareViewProps {
  runs: readonly InsarProjectRunEntry[];
  selectedRunIds: readonly string[];
}

function formatMaybeNumber(val: number | null | undefined, digits = 2): string {
  return typeof val === "number" && Number.isFinite(val) ? val.toFixed(digits) : "—";
}

function formatMaybeInt(val: number | null | undefined, withGrouping = false): string {
  if (typeof val !== "number" || !Number.isFinite(val)) return "—";
  return withGrouping ? val.toLocaleString("en-US") : String(val);
}

function isPositiveFinite(val: number | null | undefined): val is number {
  return typeof val === "number" && Number.isFinite(val) && val > 0;
}

function localizeRunState(state: string, t: ReturnType<typeof useI18n>["t"]): string {
  switch (state.trim().toLowerCase()) {
    case "completed":
      return t("panels.insarProject.runStatusCompleted");
    case "running":
      return t("panels.insarProject.runStatusRunning");
    case "failed":
      return t("panels.insarProject.runStatusFailed");
    case "cancelled":
    case "canceled":
      return t("panels.insarProject.runStatusCancelled");
    default:
      return state;
  }
}

function formatParamValue(val: unknown): string {
  if (val === undefined) return "—";
  if (val === null) return "null";
  if (typeof val === "string") return val.length === 0 ? "\"\"" : val;
  if (typeof val === "boolean" || typeof val === "number") return String(val);
  try {
    return JSON.stringify(val);
  } catch {
    return String(val);
  }
}

function isSafePngDataUrl(raw: string | null | undefined): boolean {
  if (!raw) return false;
  return /^data:image\/png;base64,[A-Za-z0-9+/=]+$/.test(raw.trim());
}

/**
 * Side-by-side / A-B comparison view for exactly two historical InSAR runs.
 * Displays ONLY differing parameters and strictly real metrics (`—` for null).
 */
export function InsarRunCompareView({
  runs,
  selectedRunIds,
}: InsarRunCompareViewProps) {
  const { t } = useI18n();
  const [previewLayout, setPreviewLayout] = useState<"side_by_side" | "toggle">("side_by_side");
  const [activeToggleSide, setActiveToggleSide] = useState<"a" | "b">("a");

  const runA = runs.find((r) => r.run_id === selectedRunIds[0]) ?? null;
  const runB = runs.find((r) => r.run_id === selectedRunIds[1]) ?? null;

  const diffParams = useMemo(() => {
    if (!runA || !runB) return [];
    const allKeys = new Set<string>([
      ...Object.keys(runA.param_overrides_snapshot ?? {}),
      ...Object.keys(runB.param_overrides_snapshot ?? {}),
    ]);
    const rows: Array<{ key: string; a: string; b: string }> = [];
    for (const key of Array.from(allKeys).sort()) {
      const va = formatParamValue(runA.param_overrides_snapshot?.[key]);
      const vb = formatParamValue(runB.param_overrides_snapshot?.[key]);
      if (va !== vb) {
        rows.push({ key, a: va, b: vb });
      }
    }
    return rows;
  }, [runA, runB]);

  if (!runA || !runB) {
    return (
      <div
        data-testid="insar-run-compare-empty"
        className="flex flex-1 flex-col items-center justify-center gap-2 p-8 text-center text-xs text-sp-text-muted"
      >
        <GitCompare className="h-5 w-5 text-sp-text-muted" strokeWidth={1.75} />
        <p>{t("panels.insarWorkbench.runCompareEmptyHint")}</p>
      </div>
    );
  }

  const metricRows: Array<{ label: string; a: string; b: string }> = [
    {
      label: t("panels.insarCompare.metricPairEpoch"),
      a: `${formatMaybeInt(runA.metrics.pair_count)} / ${formatMaybeInt(runA.metrics.epoch_count)}`,
      b: `${formatMaybeInt(runB.metrics.pair_count)} / ${formatMaybeInt(runB.metrics.epoch_count)}`,
    },
    {
      label: t("panels.insarWorkbench.metricMinMaxVelocity"),
      a: `${formatMaybeNumber(runA.metrics.min_mm_yr)} / ${formatMaybeNumber(runA.metrics.max_mm_yr)}`,
      b: `${formatMaybeNumber(runB.metrics.min_mm_yr)} / ${formatMaybeNumber(runB.metrics.max_mm_yr)}`,
    },
    {
      label: t("panels.insarWorkbench.metricP98Abs"),
      a: formatMaybeNumber(runA.metrics.p98_abs_mm_yr),
      b: formatMaybeNumber(runB.metrics.p98_abs_mm_yr),
    },
    {
      label: t("panels.insarCompare.metricValidPixels"),
      a: formatMaybeInt(runA.metrics.valid_sampled_pixels, true),
      b: formatMaybeInt(runB.metrics.valid_sampled_pixels, true),
    },
    {
      label: t("panels.insarWorkbench.metricDurationTotal"),
      a: runA.metrics.duration_ms_total ? formatPipelineDuration(runA.metrics.duration_ms_total) : "—",
      b: runB.metrics.duration_ms_total ? formatPipelineDuration(runB.metrics.duration_ms_total) : "—",
    },
    {
      label: t("panels.insarCompare.metricQualityStatus"),
      a: runA.mode_quality_status ?? "—",
      b: runB.mode_quality_status ?? "—",
    },
  ];

  const vabsA = runA.metrics.p98_abs_mm_yr;
  const vabsB = runB.metrics.p98_abs_mm_yr;
  const bothHaveColorbar = isPositiveFinite(vabsA) && isPositiveFinite(vabsB);
  const sharedColorbar = bothHaveColorbar && Math.abs(vabsA - vabsB) < 0.01;
  const colorbarScaleTag = bothHaveColorbar
    ? t(
        sharedColorbar
          ? "panels.insarWorkbench.colorbarSharedScale"
          : "panels.insarWorkbench.colorbarIndependentScale",
      )
    : undefined;

  const renderPreviewBox = (run: InsarProjectRunEntry, tag: string) => {
    // Strictly allow only backend-validated PNG data URLs under Tauri's CSP.
    const imgSrc = isSafePngDataUrl(run.preview_png_data_url)
      ? run.preview_png_data_url!.trim()
      : null;
    return (
      <div className="min-w-0 space-y-1.5">
        <div className="flex items-center justify-between gap-2 text-xs">
          <span className="font-semibold text-sp-text truncate">
            {tag}: <span className="font-mono">{run.run_id}</span>
          </span>
          <span className="text-sp-text-muted shrink-0">
            {localizeRunState(run.final_state, t)}
          </span>
        </div>
        {imgSrc ? (
          <div className="space-y-1">
            <img
              src={imgSrc}
              data-testid={`insar-run-compare-img-${run.run_id}`}
              alt={run.run_id}
              className={cn(
                "w-full object-contain rounded-sp-sm border border-sp-line bg-sp-canvas",
                previewLayout === "side_by_side" ? "max-h-[180px]" : "max-h-[240px]",
              )}
            />
            <InsarVelocityColorbar
              vabs={run.metrics.p98_abs_mm_yr}
              colormap={run.metrics.colormap ?? "rdbu_r"}
              scaleTag={colorbarScaleTag}
              data-testid={`insar-run-compare-colorbar-${run.run_id}`}
            />
          </div>
        ) : (
          <div className="flex h-[180px] flex-col items-center justify-center gap-1 rounded-sp-sm border border-dashed border-sp-line bg-sp-canvas px-4 text-center text-xs text-sp-text-muted">
            <span>{t("panels.insarWorkbench.noPreviewAvailable")}</span>
            {run.preview_png_path && (
              <span className="font-mono truncate max-w-full" title={run.preview_png_path}>
                {formatSanitizedDirDisplay(run.preview_png_path)}
              </span>
            )}
          </div>
        )}
      </div>
    );
  };

  return (
    <div
      data-testid="insar-run-compare-view"
      className="flex-1 min-h-0 overflow-y-auto px-4 pt-3 pb-6 space-y-3 bg-sp-surface"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-sp-divider pb-2">
        <div className="flex items-center gap-2 min-w-0">
          <GitCompare className="h-4 w-4 text-sp-text-secondary shrink-0" strokeWidth={1.75} />
          <h2 className="text-sm font-semibold text-sp-text truncate">
            {t("panels.insarCompare.title")}
          </h2>
          <span className="font-mono text-xs text-sp-text-muted truncate">
            {runA.run_id} vs {runB.run_id}
          </span>
        </div>
        <div className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card p-0.5 text-xs">
          <button
            type="button"
            onClick={() => setPreviewLayout("side_by_side")}
            className={cn(
              "h-6 rounded-sp-sm px-2 cursor-pointer",
              previewLayout === "side_by_side"
                ? "bg-sp-surface font-medium text-sp-text"
                : "text-sp-text-secondary",
            )}
          >
            {t("panels.insarWorkbench.previewModeSideBySide")}
          </button>
          <button
            type="button"
            onClick={() => setPreviewLayout("toggle")}
            className={cn(
              "h-6 rounded-sp-sm px-2 cursor-pointer",
              previewLayout === "toggle"
                ? "bg-sp-surface font-medium text-sp-text"
                : "text-sp-text-secondary",
            )}
          >
            {t("panels.insarWorkbench.previewModeToggle")}
          </button>
        </div>
      </div>

      {/* Preview Region */}
      {previewLayout === "side_by_side" ? (
        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          {renderPreviewBox(runA, "A")}
          {renderPreviewBox(runB, "B")}
        </div>
      ) : (
        <div className="space-y-2">
          <div className="inline-flex items-center gap-1.5 text-xs">
            <button
              type="button"
              onClick={() => setActiveToggleSide("a")}
              className={cn(
                "eo-settings-btn-secondary h-7 px-2.5 text-xs",
                activeToggleSide === "a" && "border-sp-accent-fill bg-sp-selected",
              )}
            >
              A: {runA.run_id}
            </button>
            <button
              type="button"
              onClick={() => setActiveToggleSide("b")}
              className={cn(
                "eo-settings-btn-secondary h-7 px-2.5 text-xs",
                activeToggleSide === "b" && "border-sp-accent-fill bg-sp-selected",
              )}
            >
              B: {runB.run_id}
            </button>
          </div>
          {activeToggleSide === "a"
            ? renderPreviewBox(runA, "A")
            : renderPreviewBox(runB, "B")}
        </div>
      )}

      {/* Parameter Diff Table (ONLY differing keys) */}
      <section className="space-y-2">
        <h3 className="text-xs font-semibold text-sp-text-secondary">
          {t("panels.insarCompare.paramDiffTitle")}
        </h3>
        {diffParams.length === 0 ? (
          <p
            data-testid="insar-run-compare-no-param-diff"
            className="text-xs text-sp-text-muted py-2 border-t border-sp-divider/60"
          >
            {t("panels.insarCompare.noParamDiff")}
          </p>
        ) : (
          <table
            data-testid="insar-run-compare-param-table"
            className="w-full text-xs border-collapse"
          >
            <thead>
              <tr className="border-b border-sp-line text-left text-sp-text-muted">
                <th className="py-1.5 pr-3 font-medium">{t("panels.insarWorkbench.runCompareParamKey")}</th>
                <th className="py-1.5 pr-3 font-mono font-medium">A ({runA.run_id})</th>
                <th className="py-1.5 font-mono font-medium">B ({runB.run_id})</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-sp-divider/60">
              {diffParams.map((row) => (
                <tr key={row.key}>
                  <td className="py-1.5 pr-3 font-mono text-sp-text">{row.key}</td>
                  <td className="py-1.5 pr-3 font-mono text-sp-text-secondary tabular-nums">{row.a}</td>
                  <td className="py-1.5 font-mono text-sp-warning-text font-medium tabular-nums">{row.b}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>

      {/* Metrics Comparison Table */}
      <section className="space-y-2">
        <h3 className="text-xs font-semibold text-sp-text-secondary">
          {t("panels.insarWorkbench.tabQc")}
        </h3>
        <table
          data-testid="insar-run-compare-metrics-table"
          className="w-full text-xs border-collapse tabular-nums"
        >
          <thead>
            <tr className="border-b border-sp-line text-left text-sp-text-muted">
              <th className="py-1.5 pr-3 font-medium">{t("panels.insarWorkbench.runCompareMetricKey")}</th>
              <th className="py-1.5 pr-3 font-mono font-medium">A ({runA.run_id})</th>
              <th className="py-1.5 font-mono font-medium">B ({runB.run_id})</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-sp-divider/60">
            {metricRows.map((row) => (
              <tr key={row.label}>
                <td className="py-1.5 pr-3 text-sp-text-secondary">{row.label}</td>
                <td className="py-1.5 pr-3 font-mono text-sp-text">{row.a}</td>
                <td className="py-1.5 font-mono text-sp-text">{row.b}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>
    </div>
  );
}
