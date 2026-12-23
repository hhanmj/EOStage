import { ChevronRight } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { INSAR_PIPELINE_DISPLAY_STAGE_COUNT } from "@/lib/insarPipelineStages";

export type InsarModuleKey = "01" | "02" | "03" | "04" | "05";

export interface InsarWorkflowPhase1RailProps {
  activeModule: InsarModuleKey;
  onSelectModule: (mod: InsarModuleKey) => void;
  earthdataReady: boolean;
  creditsSummary: string;
  mintpyReady: boolean;
  mintpyLabel: string;
  probingMintpy?: boolean;
  onOpenAccountSettings: () => void;
  onOpenRuntimeSettings?: () => void;
  stagedCount: number;
  activePairCount: number;
  succeededJobCount: number;
  activeCloudJobCount: number;
  stackCount: number;
  activeStackName: string | null;
  pipelineState: string | null;
  hasResults: boolean;
  resultMeta: string | null;
}

export function InsarWorkflowPhase1Rail({
  activeModule,
  onSelectModule,
  earthdataReady,
  creditsSummary,
  mintpyReady,
  mintpyLabel,
  probingMintpy = false,
  onOpenAccountSettings,
  onOpenRuntimeSettings,
  stagedCount,
  activePairCount,
  succeededJobCount,
  activeCloudJobCount,
  stackCount,
  activeStackName,
  pipelineState,
  hasResults,
  resultMeta,
}: InsarWorkflowPhase1RailProps) {
  const { t } = useI18n();
  const step01Meta =
    stagedCount > 0
      ? t("panels.hyp3.workflowStep01SummaryMeta", {
          scenes: String(stagedCount),
          pairs: String(activePairCount),
        })
      : t("panels.hyp3.workflowStep01EmptyMeta");

  const step02Meta = t("panels.hyp3.workflowStep02SummaryMeta", {
    ready: String(succeededJobCount),
    active: String(activeCloudJobCount),
  });

  const step03Meta = activeStackName
    ? `${activeStackName} (${stackCount})`
    : `${t("panels.hyp3.manifestTitle")} (${stackCount})`;

  const step04Meta =
    pipelineState === "completed"
      ? t("panels.hyp3.workflowStep04CompletedMeta", {
          done: String(INSAR_PIPELINE_DISPLAY_STAGE_COUNT),
          total: String(INSAR_PIPELINE_DISPLAY_STAGE_COUNT),
        })
      : pipelineState === "running"
        ? t("panels.hyp3.pipelineStatusRunning")
        : pipelineState === "failed"
          ? t("panels.hyp3.pipelineStatusFailed")
          : pipelineState === "cancelled"
            ? t("panels.hyp3.pipelineStatusCancelled")
            : t("panels.hyp3.workflowStep04PendingMeta", {
                count: String(INSAR_PIPELINE_DISPLAY_STAGE_COUNT),
              });

  const step05Meta = hasResults && resultMeta ? resultMeta : t("panels.hyp3.workflowStep05PendingMeta");

  const prereqMissing01 = !earthdataReady;
  const prereqMissing02 = !earthdataReady;
  const prereqMissing04 = !mintpyReady;
  const prereqMissing05 = !mintpyReady || !hasResults;

  return (
    <div
      data-testid="insar-workflow-phase-rail"
      className="flex flex-col select-none"
    >
      {/* Entry Prerequisite Status Monitor (Earthdata/HyP3 + MintPy) */}
      <section
        data-testid="insar-env-status-panel"
        className="border-b border-sp-line bg-sp-surface/70 px-3 py-2 space-y-1.5"
      >
        <div className="text-xs font-semibold uppercase tracking-wide text-sp-text-muted">
          {t("panels.hyp3.envStatusTitle")}
        </div>

        {/* Row 1: Earthdata / HyP3 */}
        <div className="flex items-center justify-between gap-2 text-xs">
          <div className="flex items-center gap-1.5 min-w-0">
            <span
              aria-hidden="true"
              className={cn(
                "h-2 w-2 rounded-full shrink-0",
                earthdataReady ? "bg-sp-success-text" : "bg-sp-warning-text"
              )}
            />
            <span className="font-medium text-sp-text truncate">
              {t("panels.hyp3.envEarthdataLabel")}
            </span>
          </div>
          {earthdataReady ? (
            <span className="font-mono text-xs text-sp-text-secondary tabular-nums shrink-0 truncate max-w-[125px]">
              {creditsSummary}
            </span>
          ) : (
            <button
              type="button"
              data-testid="insar-env-setup-earthdata-btn"
              onClick={onOpenAccountSettings}
              className="text-xs font-semibold text-sp-warning-text hover:underline shrink-0 cursor-pointer"
            >
              {t("panels.hyp3.envConfigureAction")} →
            </button>
          )}
        </div>

        {/* Row 2: MintPy Runtime */}
        <div className="flex items-center justify-between gap-2 text-xs">
          <div className="flex items-center gap-1.5 min-w-0">
            <span
              aria-hidden="true"
              className={cn(
                "h-2 w-2 rounded-full shrink-0",
                mintpyReady ? "bg-sp-success-text" : "bg-sp-warning-text"
              )}
            />
            <span className="font-medium text-sp-text truncate">
              {t("panels.hyp3.envMintpyLabel")}
            </span>
          </div>
          {probingMintpy ? (
            <span className="font-mono text-xs text-sp-text-muted shrink-0">…</span>
          ) : mintpyReady ? (
            <span className="font-mono text-xs text-sp-success-text font-semibold truncate max-w-[95px] shrink-0">
              {mintpyLabel || t("panels.hyp3.envStatusReady")}
            </span>
          ) : onOpenRuntimeSettings ? (
            <button
              type="button"
              data-testid="insar-env-setup-mintpy-btn"
              onClick={onOpenRuntimeSettings}
              className="text-xs font-semibold text-sp-warning-text hover:underline shrink-0 cursor-pointer"
            >
              {t("panels.hyp3.envConfigureAction")} →
            </button>
          ) : (
            <span className="font-mono text-xs text-sp-warning-text shrink-0">
              {t("panels.hyp3.envStatusMissing")}
            </span>
          )}
        </div>
      </section>

      {/* Phase I Modular Section Label */}
      <div className="w-full flex items-center justify-between gap-2 px-3 py-1.5 border-b border-sp-line bg-sp-surface/50">
        <span className="text-xs font-semibold uppercase tracking-wide text-sp-text-muted truncate">
          {t("panels.hyp3.workflowPhase1Label")}
        </span>
        {activeCloudJobCount > 0 && (
          <span className="rounded-sp-sm bg-sp-warning-bg px-1.5 py-0.5 font-mono text-xs font-semibold tabular-nums text-sp-warning-text shrink-0">
            {activeCloudJobCount}
          </span>
        )}
      </div>

      {/* Phase I Steps: 01 -> 02 */}
      <div
        role="tablist"
        aria-label={t("panels.hyp3.tabCompose")}
        data-testid="insar-compose-subview-track"
        className="relative flex flex-col divide-y divide-sp-line bg-sp-canvas"
      >
        <span
          aria-hidden="true"
          className="pointer-events-none absolute left-[21px] top-5 bottom-5 w-px bg-sp-line"
        />

        {/* Step 01: Pairing & Submission */}
        <button
          type="button"
          role="tab"
          aria-selected={activeModule === "01"}
          data-active={activeModule === "01"}
          data-prereq-missing={prereqMissing01 ? "true" : undefined}
          data-testid="insar-compose-subview-plan"
          onClick={() => onSelectModule("01")}
          className={cn(
            "relative w-full flex items-start gap-2.5 px-3 py-2.5 text-left transition-colors cursor-pointer border-l-2",
            activeModule === "01"
              ? "border-l-sp-accent-fill bg-sp-selected"
              : prereqMissing01
                ? "border-l-transparent opacity-55 hover:opacity-85 hover:bg-sp-hover"
                : "border-l-transparent hover:bg-sp-hover"
          )}
        >
          <span
            className={cn(
              "relative z-10 mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full border font-mono text-xs font-semibold tabular-nums",
              activeModule === "01"
                ? "border-sp-accent-fill bg-sp-accent-fill text-sp-canvas"
                : stagedCount > 0 && earthdataReady
                  ? "border-sp-line bg-sp-success-bg text-sp-success-text"
                  : "border-sp-line bg-sp-surface text-sp-text-secondary"
            )}
          >
            01
          </span>
          <div className="min-w-0 flex-1 space-y-0.5">
            <div className="flex items-center justify-between gap-1.5">
              <span
                className={cn(
                  "text-[12px] truncate",
                  activeModule === "01"
                    ? "font-semibold text-sp-text"
                    : "font-medium text-sp-text-secondary"
                )}
              >
                {t("panels.hyp3.workflowStep01Title")}
              </span>
              {prereqMissing01 ? (
                <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1 py-0.5 text-[9.5px] font-medium text-sp-text-muted shrink-0">
                  {t("panels.hyp3.prereqNeedAccountTag")}
                </span>
              ) : (
                <ChevronRight
                  className={cn(
                    "h-3 w-3 shrink-0 transition-opacity",
                    activeModule === "01"
                      ? "text-sp-text opacity-100"
                      : "text-sp-text-muted opacity-40"
                  )}
                  strokeWidth={1.75}
                />
              )}
            </div>
            <div className="font-mono text-xs text-sp-text-muted tabular-nums truncate">
              {step01Meta}
            </div>
          </div>
        </button>

        {/* Step 02: Cloud Jobs & Sync */}
        <button
          type="button"
          role="tab"
          aria-selected={activeModule === "02"}
          data-active={activeModule === "02"}
          data-prereq-missing={prereqMissing02 ? "true" : undefined}
          data-testid="insar-compose-subview-jobs"
          onClick={() => onSelectModule("02")}
          className={cn(
            "relative w-full flex items-start gap-2.5 px-3 py-2.5 text-left transition-colors cursor-pointer border-l-2",
            activeModule === "02"
              ? "border-l-sp-accent-fill bg-sp-selected"
              : prereqMissing02
                ? "border-l-transparent opacity-55 hover:opacity-85 hover:bg-sp-hover"
                : "border-l-transparent hover:bg-sp-hover"
          )}
        >
          <span
            className={cn(
              "relative z-10 mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full border font-mono text-xs font-semibold tabular-nums",
              activeModule === "02"
                ? "border-sp-accent-fill bg-sp-accent-fill text-sp-canvas"
                : succeededJobCount > 0
                  ? "border-sp-line bg-sp-success-bg text-sp-success-text"
                  : "border-sp-line bg-sp-surface text-sp-text-secondary"
            )}
          >
            02
          </span>
          <div className="min-w-0 flex-1 space-y-0.5">
            <div className="flex items-center justify-between gap-1.5">
              <span
                className={cn(
                  "text-[12px] truncate",
                  activeModule === "02"
                    ? "font-semibold text-sp-text"
                    : "font-medium text-sp-text-secondary"
                )}
              >
                {t("panels.hyp3.workflowStep02Title")}
              </span>
              {prereqMissing02 ? (
                <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1 py-0.5 text-[9.5px] font-medium text-sp-text-muted shrink-0">
                  {t("panels.hyp3.prereqNeedAccountTag")}
                </span>
              ) : activeCloudJobCount > 0 ? (
                <span className="rounded-sp-sm bg-sp-warning-bg px-1 py-0.5 font-mono text-xs font-semibold tabular-nums text-sp-warning-text shrink-0">
                  {activeCloudJobCount}
                </span>
              ) : (
                <ChevronRight
                  className={cn(
                    "h-3 w-3 shrink-0 transition-opacity",
                    activeModule === "02"
                      ? "text-sp-text opacity-100"
                      : "text-sp-text-muted opacity-40"
                  )}
                  strokeWidth={1.75}
                />
              )}
            </div>
            <div className="font-mono text-xs text-sp-text-muted tabular-nums truncate">
              {step02Meta}
            </div>
          </div>
        </button>
      </div>

      {/* Phase II Modular Section Label */}
      <div className="w-full flex items-center justify-between gap-2 px-3 py-1.5 border-t border-b border-sp-line bg-sp-surface/50">
        <span className="text-xs font-semibold uppercase tracking-wide text-sp-text-muted truncate">
          {t("panels.hyp3.workflowPhase2Label")}
        </span>
      </div>

      {/* Phase II Steps: 03 -> 04 -> 05 */}
      <div className="relative flex flex-col divide-y divide-sp-line bg-sp-canvas">
        <span
          aria-hidden="true"
          className="pointer-events-none absolute left-[21px] top-5 bottom-5 w-px bg-sp-line"
        />

        {/* Step 03: Stack & Grid Audit */}
        <button
          type="button"
          data-testid="insar-module-03-btn"
          data-active={activeModule === "03"}
          onClick={() => onSelectModule("03")}
          className={cn(
            "relative w-full flex items-start gap-2.5 px-3 py-2.5 text-left transition-colors cursor-pointer border-l-2",
            activeModule === "03"
              ? "border-l-sp-accent-fill bg-sp-selected"
              : "border-l-transparent hover:bg-sp-hover"
          )}
        >
          <span
            className={cn(
              "relative z-10 mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full border font-mono text-xs font-semibold tabular-nums",
              activeModule === "03"
                ? "border-sp-accent-fill bg-sp-accent-fill text-sp-canvas"
                : stackCount > 0
                  ? "border-sp-line bg-sp-success-bg text-sp-success-text"
                  : "border-sp-line bg-sp-surface text-sp-text-secondary"
            )}
          >
            03
          </span>
          <div className="min-w-0 flex-1 space-y-0.5">
            <div className="flex items-center justify-between gap-1.5">
              <span
                className={cn(
                  "text-[12px] truncate",
                  activeModule === "03"
                    ? "font-semibold text-sp-text"
                    : "font-medium text-sp-text-secondary"
                )}
              >
                {t("panels.hyp3.workflowStep03Title")}
              </span>
              <ChevronRight
                className={cn(
                  "h-3 w-3 shrink-0 transition-opacity",
                  activeModule === "03"
                    ? "text-sp-text opacity-100"
                    : "text-sp-text-muted opacity-40"
                )}
                strokeWidth={1.75}
              />
            </div>
            <div className="font-mono text-xs text-sp-text-muted tabular-nums truncate">
              {step03Meta}
            </div>
          </div>
        </button>

        {/* Step 04: Inversion Pipeline */}
        <button
          type="button"
          data-testid="insar-module-04-btn"
          data-active={activeModule === "04"}
          data-prereq-missing={prereqMissing04 ? "true" : undefined}
          onClick={() => onSelectModule("04")}
          className={cn(
            "relative w-full flex items-start gap-2.5 px-3 py-2.5 text-left transition-colors cursor-pointer border-l-2",
            activeModule === "04"
              ? "border-l-sp-accent-fill bg-sp-selected"
              : prereqMissing04
                ? "border-l-transparent opacity-55 hover:opacity-85 hover:bg-sp-hover"
                : "border-l-transparent hover:bg-sp-hover"
          )}
        >
          <span
            className={cn(
              "relative z-10 mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full border font-mono text-xs font-semibold tabular-nums",
              activeModule === "04"
                ? "border-sp-accent-fill bg-sp-accent-fill text-sp-canvas"
                : pipelineState === "completed"
                  ? "border-sp-line bg-sp-success-bg text-sp-success-text"
                  : "border-sp-line bg-sp-surface text-sp-text-secondary"
            )}
          >
            04
          </span>
          <div className="min-w-0 flex-1 space-y-0.5">
            <div className="flex items-center justify-between gap-1.5">
              <span
                className={cn(
                  "text-[12px] truncate",
                  activeModule === "04"
                    ? "font-semibold text-sp-text"
                    : "font-medium text-sp-text-secondary"
                )}
              >
                {t("panels.hyp3.workflowStep04Title")}
              </span>
              {prereqMissing04 ? (
                <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1 py-0.5 text-[9.5px] font-medium text-sp-text-muted shrink-0">
                  {t("panels.hyp3.prereqNeedMintpyTag")}
                </span>
              ) : (
                <ChevronRight
                  className={cn(
                    "h-3 w-3 shrink-0 transition-opacity",
                    activeModule === "04"
                      ? "text-sp-text opacity-100"
                      : "text-sp-text-muted opacity-40"
                  )}
                  strokeWidth={1.75}
                />
              )}
            </div>
            <div className="font-mono text-xs text-sp-text-muted tabular-nums truncate">
              {step04Meta}
            </div>
          </div>
        </button>

        {/* Step 05: Deformation & Export */}
        <button
          type="button"
          data-testid="insar-module-05-btn"
          data-active={activeModule === "05"}
          data-prereq-missing={prereqMissing05 ? "true" : undefined}
          onClick={() => onSelectModule("05")}
          className={cn(
            "relative w-full flex items-start gap-2.5 px-3 py-2.5 text-left transition-colors cursor-pointer border-l-2",
            activeModule === "05"
              ? "border-l-sp-accent-fill bg-sp-selected"
              : prereqMissing05
                ? "border-l-transparent opacity-55 hover:opacity-85 hover:bg-sp-hover"
                : "border-l-transparent hover:bg-sp-hover"
          )}
        >
          <span
            className={cn(
              "relative z-10 mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full border font-mono text-xs font-semibold tabular-nums",
              activeModule === "05"
                ? "border-sp-accent-fill bg-sp-accent-fill text-sp-canvas"
                : hasResults
                  ? "border-sp-line bg-sp-success-bg text-sp-success-text"
                  : "border-sp-line bg-sp-surface text-sp-text-secondary"
            )}
          >
            05
          </span>
          <div className="min-w-0 flex-1 space-y-0.5">
            <div className="flex items-center justify-between gap-1.5">
              <span
                className={cn(
                  "text-[12px] truncate",
                  activeModule === "05"
                    ? "font-semibold text-sp-text"
                    : "font-medium text-sp-text-secondary"
                )}
              >
                {t("panels.hyp3.workflowStep05Title")}
              </span>
              {!mintpyReady ? (
                <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1 py-0.5 text-[9.5px] font-medium text-sp-text-muted shrink-0">
                  {t("panels.hyp3.prereqNeedMintpyTag")}
                </span>
              ) : !hasResults ? (
                <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-1 py-0.5 text-[9.5px] font-medium text-sp-text-muted shrink-0">
                  {t("panels.hyp3.prereqNeedRunTag")}
                </span>
              ) : (
                <ChevronRight
                  className={cn(
                    "h-3 w-3 shrink-0 transition-opacity",
                    activeModule === "05"
                      ? "text-sp-text opacity-100"
                      : "text-sp-text-muted opacity-40"
                  )}
                  strokeWidth={1.75}
                />
              )}
            </div>
            <div className="font-mono text-xs text-sp-text-muted tabular-nums truncate">
              {step05Meta}
            </div>
          </div>
        </button>
      </div>
    </div>
  );
}
