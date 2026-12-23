import { useState } from "react";
import { ArrowRight, Map as MapIcon, Share2 } from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  buildBaselineNetworkFromIfgStack,
  summarizeStackLayerCompleteness,
  type StackLayerKey,
} from "@/lib/insarPipelineFormatting";
import { InsarMapPreview } from "./InsarMapPreview";
import { InsarBaselineNetworkChart } from "./InsarBaselineNetworkChart";
import { InsarModeQualityCard } from "./InsarModeQualityCard";
import { InsarLogDrawer } from "./InsarLogDrawer";
import { InsarRunCompareView } from "./InsarRunCompareView";
import type { SceneRow } from "@/lib/bridge";
import type { Hyp3TrackedJob } from "@/shell/api/hyp3";
import type { InsarBaselineNetwork } from "@/lib/insarBaselinePlot";
import type { IfgStackSummary } from "@/shell/api/ifgManifest";
import type { InsarModeQualityVerdict } from "@/shell/api/insarMintpy";
import type { InsarProjectRunEntry } from "@/shell/api/insarProject";

const STACK_LAYER_LABEL_KEYS: Record<StackLayerKey, MessageKey> = {
  unw_phase: "panels.hyp3.stackLayerUnwPhase",
  corr: "panels.hyp3.stackLayerCorr",
  dem: "panels.hyp3.stackLayerDem",
  lv_theta: "panels.hyp3.stackLayerLvTheta",
  conncomp: "panels.hyp3.stackLayerConncomp",
};

export interface InsarSyncedViewportProps {
  activeNodeId: string | null;
  compareMode: boolean;
  runs: readonly InsarProjectRunEntry[];
  selectedCompareRunIds: readonly string[];
  scenes: readonly SceneRow[];
  pairingNetwork: InsarBaselineNetwork | null;
  linkedStack: IfgStackSummary | null;
  jobsPanelNode: React.ReactNode;
  modeQuality?: InsarModeQualityVerdict | null;
  hasResults: boolean;
  resultMeta: string | null;
  logs: readonly string[];
  logsByStep?: ReadonlyArray<{ step: string; line: string }>;
  workspaceDir: string | null;
  onOpenClassicStep: (step: "01" | "02" | "03" | "04" | "05") => void;
  onInterpretResults?: () => void;
  onPushToMap?: () => void;
  trackedJobs?: readonly Hyp3TrackedJob[];
}

/**
 * Right synced viewport canvas that projects real map footprints, baseline
 * networks, 5-layer stack completeness, run comparisons, and velocity QC
 * summaries for the currently focused node or selected assets, with a docked
 * sanitized InsarLogDrawer at the bottom.
 */
export function InsarSyncedViewport({
  activeNodeId,
  compareMode,
  runs,
  selectedCompareRunIds,
  scenes,
  pairingNetwork,
  linkedStack,
  jobsPanelNode,
  modeQuality = null,
  hasResults,
  resultMeta,
  logs,
  logsByStep,
  workspaceDir,
  onOpenClassicStep,
  onInterpretResults,
  onPushToMap,
}: InsarSyncedViewportProps) {
  const { t } = useI18n();
  const [l1View, setL1View] = useState<"map" | "baseline">("map");

  const renderMainCanvas = () => {
    if (compareMode && selectedCompareRunIds.length >= 2) {
      return (
        <InsarRunCompareView
          runs={runs}
          selectedRunIds={selectedCompareRunIds}
        />
      );
    }

    if (activeNodeId === "l2_hyp3_cloud_jobs") {
      return (
        <div
          data-testid="insar-viewport-cloud-jobs"
          className="flex-1 min-h-0 flex flex-col overflow-hidden"
        >
          {jobsPanelNode}
        </div>
      );
    }

    if (activeNodeId === "l1_scene_pairing" || activeNodeId === "l1_rslc_select" || activeNodeId === "l1_rslc_pool") {
      return (
        <div
          data-testid="insar-viewport-l1"
          className="flex-1 min-h-0 flex flex-col overflow-hidden"
        >
          <div className="h-9 shrink-0 border-b border-sp-divider px-4 flex items-center justify-between gap-2 bg-sp-canvas/50">
            <div className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card p-0.5 text-xs">
              <button
                type="button"
                data-testid="insar-viewport-l1-map-btn"
                onClick={() => setL1View("map")}
                className={cn(
                  "inline-flex items-center gap-1 h-6 rounded-sp-sm px-2.5 cursor-pointer",
                  l1View === "map"
                    ? "bg-sp-surface font-medium text-sp-text"
                    : "text-sp-text-secondary hover:text-sp-text",
                )}
              >
                <MapIcon className="h-3.5 w-3.5" strokeWidth={1.75} />
                <span>{t("panels.insarWorkbench.viewportFootprintMap")}</span>
              </button>
              <button
                type="button"
                data-testid="insar-viewport-l1-baseline-btn"
                onClick={() => setL1View("baseline")}
                className={cn(
                  "inline-flex items-center gap-1 h-6 rounded-sp-sm px-2.5 cursor-pointer",
                  l1View === "baseline"
                    ? "bg-sp-surface font-medium text-sp-text"
                    : "text-sp-text-secondary hover:text-sp-text",
                )}
              >
                <Share2 className="h-3.5 w-3.5" strokeWidth={1.75} />
                <span>{t("panels.insarWorkbench.viewportBaselineChart")}</span>
              </button>
            </div>
            <button
              type="button"
              onClick={() => onOpenClassicStep("01")}
              className="inline-flex items-center gap-1 text-xs font-medium text-sp-text-secondary hover:text-sp-text cursor-pointer"
            >
              <span>{t("panels.insarWorkbench.openDetailStepBtn")}</span>
              <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.75} />
            </button>
          </div>
          <div className="flex-1 min-h-0 overflow-hidden p-3">
            {l1View === "map" ? (
              <InsarMapPreview
                active={true}
                scenes={scenes}
                testId="insar-viewport-footprint-map"
              />
            ) : pairingNetwork ? (
              <div className="h-full overflow-y-auto">
                <InsarBaselineNetworkChart network={pairingNetwork} framed={false} />
              </div>
            ) : (
              <div className="flex h-full items-center justify-center text-xs text-sp-text-muted">
                {t("panels.hyp3.stackBaselineEmptyHint")}
              </div>
            )}
          </div>
        </div>
      );
    }

    if (activeNodeId === "l2_stack_prepare" || activeNodeId === "l1_external_import") {
      const layerItems = linkedStack ? summarizeStackLayerCompleteness(linkedStack) : [];
      const stackNetwork = linkedStack ? buildBaselineNetworkFromIfgStack(linkedStack) : null;
      return (
        <div
          data-testid="insar-viewport-stack"
          className="flex-1 min-h-0 overflow-y-auto p-4 space-y-4 bg-sp-surface"
        >
          <div className="flex items-center justify-between gap-2 border-b border-sp-divider pb-2">
            <h3 className="text-sm font-semibold text-sp-text">
              {linkedStack ? linkedStack.name : t("panels.insarWorkbench.layerCompletenessLabel")}
            </h3>
            <button
              type="button"
              onClick={() => onOpenClassicStep("03")}
              className="inline-flex items-center gap-1 text-xs font-medium text-sp-text-secondary hover:text-sp-text cursor-pointer"
            >
              <span>{t("panels.insarWorkbench.openDetailStepBtn")}</span>
              <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.75} />
            </button>
          </div>

          {linkedStack ? (
            <>
              <div className="flex flex-wrap items-center gap-2">
                {layerItems.map((item) => (
                  <span
                    key={item.key}
                    className={cn(
                      "inline-flex items-center gap-1.5 rounded-sp-sm px-2.5 py-1 text-xs font-medium tabular-nums",
                      item.complete
                        ? "bg-sp-success-bg text-sp-success-text"
                        : item.required
                          ? "bg-sp-danger-bg text-sp-danger-text"
                          : "bg-sp-warning-bg text-sp-warning-text",
                    )}
                  >
                    <span>{t(STACK_LAYER_LABEL_KEYS[item.key])}</span>
                    <span className="font-mono">
                      {item.present}/{item.total}
                    </span>
                  </span>
                ))}
              </div>
              {!linkedStack.has_conncomp_all && (
                <p
                  data-testid="insar-viewport-conncomp-warning"
                  className="rounded-sp-sm bg-sp-warning-bg px-3 py-2 text-xs text-sp-warning-text"
                >
                  {t("panels.hyp3.stackConncompMissingCallout")}
                </p>
              )}
              {stackNetwork ? (
                <InsarBaselineNetworkChart network={stackNetwork} framed={false} />
              ) : (
                <p className="text-xs text-sp-text-muted">
                  {t("panels.hyp3.stackBaselineEmptyHint")}
                </p>
              )}
            </>
          ) : (
            <p
              data-testid="insar-viewport-unbound-stack-hint"
              className="text-xs text-sp-text-muted"
            >
              {t("panels.insarWorkbench.unboundStackHint")}
            </p>
          )}
        </div>
      );
    }

    // L3 Inversion / post_process / default canvas
    return (
      <div
        data-testid="insar-viewport-inversion"
        className="flex-1 min-h-0 overflow-y-auto p-4 space-y-4 bg-sp-surface"
      >
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-sp-divider pb-2">
          <div className="space-y-0.5 min-w-0">
            <h3 className="text-sm font-semibold text-sp-text truncate">
              {t("panels.hyp3.inversionResultTitle")}
            </h3>
            {resultMeta && (
              <p className="font-mono text-xs text-sp-text-muted tabular-nums truncate">
                {resultMeta}
              </p>
            )}
          </div>
          <div className="flex items-center gap-2 shrink-0">
            {onPushToMap && hasResults && (
              <button
                type="button"
                data-testid="insar-viewport-push-to-map-btn"
                onClick={onPushToMap}
                className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap"
              >
                {t("panels.hyp3.pushToMapBtn")}
              </button>
            )}
            <button
              type="button"
              data-testid="insar-viewport-open-analysis-btn"
              onClick={() => onOpenClassicStep(hasResults ? "05" : "04")}
              className="eo-settings-btn-primary h-7 px-3 text-xs whitespace-nowrap"
            >
              <span>
                {hasResults
                  ? t("panels.insarWorkbench.openFullAnalysisBtn")
                  : t("panels.insarWorkbench.openDetailStepBtn")}
              </span>
              <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.75} />
            </button>
          </div>
        </div>

        {modeQuality && (
          <InsarModeQualityCard
            verdict={modeQuality}
            variant="flat"
            onInterpretResults={onInterpretResults}
          />
        )}

        {!hasResults && !modeQuality && (
          <div className="py-12 text-center text-xs text-sp-text-muted space-y-2">
            <p>{t("panels.insarWorkbench.noQcMetricsYet")}</p>
            {linkedStack && (
              <p className="font-mono text-xs">
                {linkedStack.name} · {linkedStack.ready_product_count} pairs
              </p>
            )}
          </div>
        )}
      </div>
    );
  };

  return (
    <main
      data-testid="insar-synced-viewport"
      className="flex-1 min-w-0 flex flex-col overflow-hidden bg-sp-surface"
    >
      {renderMainCanvas()}
      <InsarLogDrawer
        logs={logs}
        logsByStep={logsByStep}
        workspaceDir={workspaceDir}
        selectedStageKey={activeNodeId ?? "workspace_prepare"}
      />
    </main>
  );
}
