import { Check, ChevronRight } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
export type InsarModuleKey = "01" | "02" | "03" | "04" | "05";

export interface InsarWorkflowStepperProps {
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
  pipelineState: string | null;
  hasResults: boolean;
  /** When true (single-pair D-InSAR), Step 04 shows Skipped and Step 05 unlocks without MintPy. */
  dinsarSinglePairMode?: boolean;
}

interface StepItem {
  key: InsarModuleKey;
  labelKey:
    | "panels.hyp3.workflowStep01Title"
    | "panels.hyp3.workflowStep02Title"
    | "panels.hyp3.workflowStep03Title"
    | "panels.hyp3.workflowStep04Title"
    | "panels.hyp3.workflowStep05Title";
  testId: string;
  badge: string | null;
  done: boolean;
  prereqMissing: boolean;
  prereqTag: string | null;
  skipped?: boolean;
}

/**
 * Sleek top horizontal Stepper (Phase 3) replacing the wide 240px left step rail.
 * Frees ~240px of horizontal canvas width while keeping a single compact
 * Environment Health strip (Earthdata/HyP3 + MintPy) right in the stepper bar.
 */
export function InsarWorkflowStepper({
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
  pipelineState,
  hasResults,
  dinsarSinglePairMode = false,
}: InsarWorkflowStepperProps) {
  const { t } = useI18n();

  const steps: StepItem[] = [
    {
      key: "01",
      labelKey: "panels.hyp3.workflowStep01Title",
      testId: "insar-compose-subview-plan",
      badge: activePairCount > 0 ? `${activePairCount}` : stagedCount > 0 ? `${stagedCount}` : null,
      done: stagedCount > 0 && earthdataReady,
      prereqMissing: !earthdataReady,
      prereqTag: !earthdataReady ? t("panels.hyp3.prereqNeedAccountTag") : null,
    },
    {
      key: "02",
      labelKey: "panels.hyp3.workflowStep02Title",
      testId: "insar-compose-subview-jobs",
      badge:
        activeCloudJobCount > 0
          ? `${activeCloudJobCount}`
          : succeededJobCount > 0
            ? `${succeededJobCount}`
            : null,
      done: succeededJobCount > 0,
      prereqMissing: !earthdataReady,
      prereqTag: !earthdataReady ? t("panels.hyp3.prereqNeedAccountTag") : null,
    },
    {
      key: "03",
      labelKey: "panels.hyp3.workflowStep03Title",
      testId: "insar-module-03-btn",
      badge: stackCount > 0 ? `${stackCount}` : null,
      done: stackCount > 0,
      prereqMissing: false,
      prereqTag: null,
    },
    {
      key: "04",
      labelKey: "panels.hyp3.workflowStep04Title",
      testId: "insar-module-04-btn",
      badge: dinsarSinglePairMode
        ? t("panels.hyp3.step04SkippedSinglePair")
        : pipelineState === "running"
          ? t("panels.hyp3.pipelineStatusRunning")
          : pipelineState === "failed"
            ? t("panels.hyp3.pipelineStatusFailed")
            : pipelineState === "cancelled"
              ? t("panels.hyp3.pipelineStatusCancelled")
              : null,
      done: !dinsarSinglePairMode && pipelineState === "completed",
      skipped: dinsarSinglePairMode,
      prereqMissing: dinsarSinglePairMode ? false : !mintpyReady,
      prereqTag: dinsarSinglePairMode
        ? null
        : !mintpyReady
          ? t("panels.hyp3.prereqNeedMintpyTag")
          : null,
    },
    {
      key: "05",
      labelKey: "panels.hyp3.workflowStep05Title",
      testId: "insar-module-05-btn",
      badge: null,
      done: hasResults,
      prereqMissing: dinsarSinglePairMode ? !hasResults : !mintpyReady || !hasResults,
      prereqTag: dinsarSinglePairMode
        ? !hasResults
          ? t("panels.hyp3.prereqNeedRunTag")
          : null
        : !mintpyReady
          ? t("panels.hyp3.prereqNeedMintpyTag")
          : !hasResults
            ? t("panels.hyp3.prereqNeedRunTag")
            : null,
    },
  ];

  return (
    <nav
      data-testid="insar-workflow-stepper"
      aria-label={t("shell.titlebar.routes.insar")}
      className="h-11 shrink-0 border-b border-sp-line bg-sp-canvas px-3 flex items-center justify-between gap-2 overflow-hidden select-none"
    >
      {/* Left: Compact Horizontal Steps 01 -> 02 -> 03 -> 04 -> 05 */}
      <div
        data-testid="insar-compose-subview-track"
        className="flex items-center gap-1 min-w-0 flex-1 overflow-x-auto no-scrollbar"
      >
        {steps.map((step, idx) => {
          const isActive = activeModule === step.key;
          return (
            <div key={step.key} className="flex items-center gap-1 shrink-0">
              {idx > 0 && (
                <ChevronRight
                  aria-hidden="true"
                  className={cn(
                    "h-3.5 w-3.5 shrink-0",
                    idx === 2 ? "text-sp-text-secondary" : "text-sp-text-muted",
                  )}
                  strokeWidth={1.75}
                />
              )}
              <button
                type="button"
                aria-current={isActive ? "step" : undefined}
                data-active={isActive}
                data-skipped={step.skipped ? "true" : undefined}
                data-prereq-missing={step.prereqMissing ? "true" : undefined}
                data-testid={step.testId}
                onClick={() => onSelectModule(step.key)}
                title={
                  step.prereqTag
                    ? `${step.key} ${t(step.labelKey)} · ${step.prereqTag}`
                    : `${step.key} ${t(step.labelKey)}`
                }
                className={cn(
                  "flex h-8 items-center gap-1.5 rounded-sp-sm border px-2 text-xs transition-colors whitespace-nowrap shrink-0 cursor-pointer",
                  isActive
                    ? "border-sp-accent-fill/60 bg-sp-selected text-sp-text font-semibold"
                    : step.prereqMissing
                      ? "border-transparent text-sp-text-muted opacity-70 hover:opacity-100 hover:bg-sp-hover"
                      : "border-transparent text-sp-text-secondary font-medium hover:bg-sp-hover hover:text-sp-text",
                )}
              >
                <span
                  className={cn(
                    "flex h-5 w-5 shrink-0 items-center justify-center rounded-full border font-mono text-xs font-semibold tabular-nums",
                    isActive
                      ? "border-sp-accent-fill bg-sp-accent-fill text-sp-canvas"
                      : step.done
                        ? "border-sp-success-text/45 bg-sp-success-bg text-sp-success-text"
                        : "border-sp-line bg-sp-surface text-sp-text-secondary",
                  )}
                >
                  {step.key}
                </span>
                <span className="hidden xl:inline">{t(step.labelKey)}</span>
                {step.done && !isActive && (
                  <Check
                    aria-hidden="true"
                    className="h-3 w-3 shrink-0 text-sp-success-text"
                    strokeWidth={2.4}
                  />
                )}
                {step.badge && (
                  <span
                    className={cn(
                      "rounded-sp-sm px-1 py-0.5 font-mono text-xs font-semibold tabular-nums leading-none",
                      step.key === "04" && pipelineState === "failed"
                        ? "bg-sp-danger-bg text-sp-danger-text"
                        : (step.key === "02" && activeCloudJobCount > 0) ||
                            (step.key === "04" && pipelineState === "running")
                          ? "bg-sp-warning-bg text-sp-warning-text"
                          : "border border-sp-line bg-sp-surface text-sp-text-secondary",
                    )}
                  >
                    {step.badge}
                  </span>
                )}
              </button>
            </div>
          );
        })}
      </div>

      {/* Right: Single Compact Environment Health Strip */}
      <div
        data-testid="insar-env-status-panel"
        className="flex items-center gap-2 shrink-0"
      >
        {/* Earthdata / HyP3 Pill */}
        {earthdataReady ? (
          <div
            data-testid="hyp3-credits-badge"
            className="inline-flex h-7 items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 text-xs text-sp-text-secondary whitespace-nowrap shrink-0"
            title={`${t("panels.hyp3.envEarthdataLabel")} · ${creditsSummary}`}
          >
            <span
              aria-hidden="true"
              className="h-2 w-2 rounded-full shrink-0 bg-sp-success-text"
            />
            <span className="font-medium text-sp-text">Earthdata</span>
            <span aria-hidden="true" className="text-sp-divider">·</span>
            <span className="font-mono tabular-nums text-sp-text-secondary whitespace-nowrap">
              {creditsSummary}
            </span>
          </div>
        ) : (
          <button
            type="button"
            data-testid="insar-env-setup-earthdata-btn"
            onClick={onOpenAccountSettings}
            className="inline-flex h-7 max-w-[260px] lg:max-w-none items-center gap-1.5 rounded-sp-sm border border-sp-warning-text/35 bg-sp-warning-bg/70 px-2.5 text-xs font-medium text-sp-warning-text hover:bg-sp-warning-bg whitespace-nowrap shrink-0 cursor-pointer"
            title={`${t("panels.hyp3.envEarthdataLabel")} · ${creditsSummary}`}
          >
            <span
              aria-hidden="true"
              className="h-2 w-2 rounded-full shrink-0 bg-sp-warning-text"
            />
            <span className="shrink-0">Earthdata</span>
            <span data-testid="hyp3-credits-badge" className="min-w-0 truncate font-semibold">
              {creditsSummary}
            </span>
            <span className="hidden xl:inline shrink-0 font-semibold">
              {t("panels.hyp3.envConfigureAction")} →
            </span>
          </button>
        )}

        {/* MintPy Runtime Pill */}
        {probingMintpy ? (
          <div className="inline-flex h-7 items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 text-xs text-sp-text-muted whitespace-nowrap shrink-0">
            <span
              aria-hidden="true"
              className="h-2 w-2 rounded-full shrink-0 bg-sp-text-muted animate-pulse"
            />
            <span className="font-mono">MintPy …</span>
          </div>
        ) : mintpyReady ? (
          <div
            data-testid="insar-stepper-mintpy-pill"
            className="inline-flex h-7 items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 text-xs text-sp-text-secondary whitespace-nowrap shrink-0"
            title={`${t("panels.hyp3.envMintpyLabel")} · ${mintpyLabel || t("panels.hyp3.envStatusReady")}`}
          >
            <span
              aria-hidden="true"
              className="h-2 w-2 rounded-full shrink-0 bg-sp-success-text"
            />
            <span className="font-medium text-sp-text">MintPy</span>
            <span aria-hidden="true" className="text-sp-divider">·</span>
            <span className="font-mono text-sp-success-text font-semibold whitespace-nowrap max-w-[180px] truncate">
              {mintpyLabel || t("panels.hyp3.envStatusReady")}
            </span>
          </div>
        ) : onOpenRuntimeSettings ? (
          <button
            type="button"
            data-testid="insar-env-setup-mintpy-btn"
            onClick={onOpenRuntimeSettings}
            className="inline-flex h-7 items-center gap-1.5 rounded-sp-sm border border-sp-warning-text/35 bg-sp-warning-bg/70 px-2 text-xs font-medium text-sp-warning-text hover:bg-sp-warning-bg whitespace-nowrap cursor-pointer"
            title={t("panels.hyp3.envMintpyLabel")}
          >
            <span
              aria-hidden="true"
              className="h-2 w-2 rounded-full shrink-0 bg-sp-warning-text"
            />
            <span>MintPy</span>
            <span className="hidden xl:inline font-semibold">
              {t("panels.hyp3.envConfigureAction")} →
            </span>
          </button>
        ) : (
          <div className="inline-flex h-7 items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs text-sp-warning-text whitespace-nowrap">
            <span
              aria-hidden="true"
              className="h-2 w-2 rounded-full shrink-0 bg-sp-warning-text"
            />
            <span className="font-mono">MintPy</span>
          </div>
        )}
      </div>
    </nav>
  );
}
