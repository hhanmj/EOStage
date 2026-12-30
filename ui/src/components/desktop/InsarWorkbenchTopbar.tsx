import { Bot, PanelLeftClose, PanelLeftOpen } from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { SpSelect, type SpSelectOption } from "@/components/ui/SpSelect";
import type {
  InsarEngineSupportState,
  InsarL2EngineKind,
  InsarProjectIndexEntry,
  InsarSopRecipe,
  InsarSopRecipeId,
} from "@/shell/api/insarProject";

export type InsarWorkbenchViewMode = "workbench" | "classic_steps";

export type InsarWorkflowFamily = "dinsar" | "sbas";

const CREATE_PROJECT_OPTION_VALUE = "__create_new_project__";

export interface InsarWorkbenchBackgroundJobStatus {
  activeCount: number;
  unreadSucceeded: number;
  unreadFailed: number;
  authPaused: boolean;
  onOpenJobs: () => void;
}

export interface InsarWorkbenchTopbarProps {
  assetExplorerOpen: boolean;
  onToggleAssetExplorer: () => void;
  projects: readonly InsarProjectIndexEntry[];
  activeProjectId: string | null;
  onSelectProject: (projectId: string) => void;
  onRequestCreateProject: () => void;
  availableRecipes: readonly InsarSopRecipe[];
  activeRecipeId: InsarSopRecipeId | null;
  onSelectRecipe: (recipeId: InsarSopRecipeId) => void;
  activeL2Engine: InsarL2EngineKind | null;
  activeRecipeEngineState?: InsarEngineSupportState | null;
  viewMode: InsarWorkbenchViewMode;
  onChangeViewMode: (mode: InsarWorkbenchViewMode) => void;
  workflowFamily?: InsarWorkflowFamily;
  onChangeWorkflowFamily?: (family: InsarWorkflowFamily) => void;
  earthdataReady: boolean;
  creditsSummary: string;
  mintpyReady: boolean;
  mintpyLabel: string;
  assistantOpen: boolean;
  onToggleAssistant: () => void;
  onOpenAccountSettings: () => void;
  onOpenRuntimeSettings?: () => void;
  backgroundJobStatus?: InsarWorkbenchBackgroundJobStatus | null;
}

export function sopRecipeSortOrder(recipeId: InsarSopRecipeId): number {
  if (recipeId === "sop_05_hyp3_dinsar") return 0;
  if (recipeId === "sop_01_local_dinsar") return 1;
  if (recipeId === "sop_03_hyp3_mintpy_sbas") return 2;
  if (recipeId === "sop_02_local_sbas") return 3;
  return 4;
}

export function sopRecipeTierKey(recipeId: InsarSopRecipeId): MessageKey {
  if (recipeId === "sop_05_hyp3_dinsar") return "panels.hyp3.sopTierRecommendedDinsar";
  if (recipeId === "sop_03_hyp3_mintpy_sbas") return "panels.hyp3.sopTierRecommendedHyp3";
  if (recipeId === "sop_01_local_dinsar") return "panels.hyp3.sopTierExperimentalLocalPair";
  if (recipeId === "sop_02_local_sbas") return "panels.hyp3.sopTierExperimentalLocalSbas";
  return "panels.hyp3.sopTierAdvancedExternal";
}

export function inferInsarWorkflowFamily(
  recipeId: InsarSopRecipeId | null | undefined,
): InsarWorkflowFamily {
  if (recipeId === "sop_05_hyp3_dinsar" || recipeId === "sop_01_local_dinsar") {
    return "dinsar";
  }
  return "sbas";
}

function l2EngineLabelKey(engine: InsarL2EngineKind, isPlanned: boolean): MessageKey {
  if (engine === "hyp3_cloud") return "panels.insarWorkbench.engineShortHyp3";
  if (engine === "nisar_l2_local") return "panels.insarWorkbench.engineShortNisarL2";
  if (engine === "external_ingest") return "panels.insarWorkbench.engineShortExternal";
  if (engine === "remote_ssh_slurm") return "panels.insarWorkbench.engineShortRemoteSshSlurm";
  return isPlanned
    ? "panels.insarWorkbench.engineShortRustLocal"
    : "panels.insarWorkbench.engineShortRustLocalExecutable";
}

/**
 * Single 44px unified topbar for the standardized InSAR workbench.
 * Keeps project selector, SOP recipe selector, L2 engine status, view-mode
 * switch, environment dots, and docked assistant toggle on one non-wrapping row.
 */
export function InsarWorkbenchTopbar({
  assetExplorerOpen,
  onToggleAssetExplorer,
  projects,
  activeProjectId,
  onSelectProject,
  onRequestCreateProject,
  availableRecipes,
  activeRecipeId,
  onSelectRecipe,
  activeL2Engine,
  activeRecipeEngineState = null,
  viewMode,
  onChangeViewMode,
  workflowFamily,
  onChangeWorkflowFamily,
  earthdataReady,
  creditsSummary,
  mintpyReady,
  mintpyLabel,
  assistantOpen,
  onToggleAssistant,
  onOpenAccountSettings,
  onOpenRuntimeSettings,
  backgroundJobStatus = null,
}: InsarWorkbenchTopbarProps) {
  const { t } = useI18n();

  const projectOptions: SpSelectOption[] = [
    ...projects.map((proj) => ({
      value: proj.project_id,
      label: proj.exists_on_disk
        ? proj.name
        : `${proj.name} (${t("panels.insarProject.missingOnDisk")})`,
    })),
    {
      value: CREATE_PROJECT_OPTION_VALUE,
      label: `+ ${t("panels.insarWorkbench.createAdoptProject")}`,
    },
  ];

  const recipeOptions: SpSelectOption[] = [...availableRecipes]
    .sort((a, b) => sopRecipeSortOrder(a.recipe_id) - sopRecipeSortOrder(b.recipe_id))
    .map((recipe) => ({
      value: recipe.recipe_id,
      label: t(recipe.label_key as MessageKey),
      description: t(sopRecipeTierKey(recipe.recipe_id)),
    }));

  const isLocalRustExecutableRecipe =
    activeRecipeId === "sop_01_local_dinsar" || activeRecipeId === "sop_02_local_sbas";
  const isPlanned =
    activeRecipeEngineState === "planned_l2" ||
    (activeL2Engine === "rust_local" && !isLocalRustExecutableRecipe);

  const effectiveFamily: InsarWorkflowFamily =
    workflowFamily ?? inferInsarWorkflowFamily(activeRecipeId);

  const handleSelectWorkflowFamily = (nextFamily: InsarWorkflowFamily) => {
    onChangeWorkflowFamily?.(nextFamily);
    if (availableRecipes.length > 0) {
      const preferredIds: InsarSopRecipeId[] =
        nextFamily === "dinsar"
          ? ["sop_05_hyp3_dinsar", "sop_01_local_dinsar"]
          : ["sop_03_hyp3_mintpy_sbas", "sop_02_local_sbas"];
      const matched = preferredIds.find((id) =>
        availableRecipes.some((r) => r.recipe_id === id),
      );
      if (matched && matched !== activeRecipeId) {
        onSelectRecipe(matched);
      }
    }
  };

  return (
    <header
      data-testid="insar-workbench-topbar"
      className="min-h-11 shrink-0 border-b border-sp-line bg-sp-canvas px-3 py-1.5 flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5"
    >
      {/* Row 1 / Left Cluster: Explorer Toggle + Project Select + SOP Select (+ L2 Engine Pill on xl+)
          NOTE: Must NOT use flex-1 (flex-basis: 0%) inside flex-wrap, or Row 1 collapses below
          its children's min-width and collides with Row 2 at 720px (1080px - 360px drawer). */}
      <div className="flex flex-nowrap items-center gap-2 shrink-0 max-w-full min-w-0">
        <button
          type="button"
          data-testid="insar-asset-explorer-toggle"
          aria-expanded={assetExplorerOpen}
          aria-label={t("panels.insarWorkbench.assetExplorerToggle")}
          title={t("panels.insarWorkbench.assetExplorerToggle")}
          onClick={onToggleAssetExplorer}
          className={cn(
            "eo-settings-btn-secondary h-7 w-7 !px-0 shrink-0",
            assetExplorerOpen && "bg-sp-selected border-sp-text-muted",
          )}
        >
          {assetExplorerOpen ? (
            <PanelLeftClose className="h-3.5 w-3.5" strokeWidth={1.75} />
          ) : (
            <PanelLeftOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
          )}
        </button>

        <span
          data-testid="insar-header-beta-badge"
          className="shrink-0 rounded-sp-sm border border-sp-accent/30 bg-sp-accent/10 px-1.5 py-0.5 text-xs font-semibold uppercase tracking-wide leading-none text-sp-accent"
        >
          {t("panels.hyp3.betaBadge")}
        </span>

        <div className="w-[152px] min-w-[120px] shrink">
          <SpSelect
            data-testid="insar-project-select"
            value={activeProjectId ?? ""}
            placeholder={t("panels.insarWorkbench.projectSelectPlaceholder")}
            options={projectOptions}
            onChange={(value) => {
              if (value === CREATE_PROJECT_OPTION_VALUE) {
                onRequestCreateProject();
                return;
              }
              if (value) onSelectProject(value);
            }}
          />
        </div>

        <span className="h-4 w-px bg-sp-divider shrink-0 hidden xl:inline-block" aria-hidden="true" />

        <div
          role="tablist"
          aria-label={t("panels.hyp3.workflowFamilyAriaLabel")}
          data-testid="insar-workflow-family-switch"
          className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card p-0.5 shrink-0"
        >
          <button
            type="button"
            role="tab"
            data-testid="insar-workflow-family-dinsar-btn"
            aria-selected={effectiveFamily === "dinsar"}
            onClick={() => handleSelectWorkflowFamily("dinsar")}
            className={cn(
              "h-6 rounded-sp-sm px-2 text-xs font-medium whitespace-nowrap transition-colors cursor-pointer",
              effectiveFamily === "dinsar"
                ? "bg-sp-surface text-sp-text shadow-xs"
                : "text-sp-text-secondary hover:text-sp-text",
            )}
          >
            {t("panels.hyp3.workflowFamilyDinsar")}
          </button>
          <button
            type="button"
            role="tab"
            data-testid="insar-workflow-family-sbas-btn"
            aria-selected={effectiveFamily === "sbas"}
            onClick={() => handleSelectWorkflowFamily("sbas")}
            className={cn(
              "h-6 rounded-sp-sm px-2 text-xs font-medium whitespace-nowrap transition-colors cursor-pointer",
              effectiveFamily === "sbas"
                ? "bg-sp-surface text-sp-text shadow-xs"
                : "text-sp-text-secondary hover:text-sp-text",
            )}
          >
            {t("panels.hyp3.workflowFamilySbas")}
          </button>
        </div>

        <div className="w-[184px] min-w-[132px] shrink">
          <SpSelect
            data-testid="insar-sop-select"
            value={activeRecipeId ?? ""}
            placeholder={t("panels.insarSop.title")}
            options={recipeOptions}
            disabled={availableRecipes.length === 0}
            onChange={(value) => {
              if (value) onSelectRecipe(value as InsarSopRecipeId);
            }}
          />
        </div>

        {activeL2Engine && (
          <span
            data-testid="insar-l2-engine-pill"
            data-planned={isPlanned ? "true" : "false"}
            aria-label={
              activeL2Engine === "rust_local"
                ? t(
                    isPlanned
                      ? "panels.insarWorkbench.burstEnginePlannedAria"
                      : "panels.insarWorkbench.burstEngineExecutableAria",
                  )
                : t(l2EngineLabelKey(activeL2Engine, isPlanned))
            }
            className={cn(
              "hidden xl:inline-flex h-6 items-center rounded-sp-sm border px-2 text-xs font-medium whitespace-nowrap shrink-0",
              isPlanned
                ? "border-dashed border-sp-text-muted/60 bg-sp-surface text-sp-text-muted"
                : "border-sp-line bg-sp-surface text-sp-text-secondary",
            )}
          >
            {t(l2EngineLabelKey(activeL2Engine, isPlanned))}
          </span>
        )}
      </div>

      {/* Row 2 / Right Cluster: Live HyP3 Status + 2-Segment Mode Switch + Env Readiness + Assistant Toggle */}
      <div className="flex flex-nowrap items-center gap-2 shrink-0 max-w-full">
        {backgroundJobStatus &&
          (backgroundJobStatus.authPaused ||
            backgroundJobStatus.unreadFailed > 0 ||
            backgroundJobStatus.unreadSucceeded > 0 ||
            backgroundJobStatus.activeCount > 0) && (
            <button
              type="button"
              data-testid="insar-bg-hyp3-status-pill"
              onClick={backgroundJobStatus.onOpenJobs}
              title={t("panels.hyp3.bgJobsViewAction")}
              className={cn(
                "inline-flex h-7 items-center gap-1.5 rounded-sp-sm border px-2 text-xs font-medium whitespace-nowrap shrink-0 cursor-pointer transition-colors",
                backgroundJobStatus.authPaused || backgroundJobStatus.unreadFailed > 0
                  ? "border-sp-danger-text/30 bg-sp-danger-bg text-sp-danger-text hover:opacity-90"
                  : backgroundJobStatus.unreadSucceeded > 0
                    ? "border-sp-success-text/30 bg-sp-success-bg text-sp-success-text hover:opacity-90"
                    : "border-sp-accent/30 bg-sp-accent/10 text-sp-accent hover:opacity-90",
              )}
            >
              <span
                className={cn(
                  "h-1.5 w-1.5 rounded-full shrink-0",
                  backgroundJobStatus.authPaused || backgroundJobStatus.unreadFailed > 0
                    ? "bg-sp-danger-text"
                    : backgroundJobStatus.unreadSucceeded > 0
                      ? "bg-sp-success-text"
                      : "bg-sp-accent animate-pulse",
                )}
                aria-hidden="true"
              />
              <span className="tabular-nums">
                {backgroundJobStatus.authPaused
                  ? t("panels.hyp3.bgJobsPollingPaused401")
                  : backgroundJobStatus.unreadFailed > 0
                    ? t("panels.hyp3.bgJobsFailedPill", {
                        count: String(backgroundJobStatus.unreadFailed),
                      })
                    : backgroundJobStatus.unreadSucceeded > 0
                      ? t("panels.hyp3.bgJobsCompletedPill", {
                          count: String(backgroundJobStatus.unreadSucceeded),
                        })
                      : t("panels.hyp3.bgJobsRunningPill", {
                          count: String(backgroundJobStatus.activeCount),
                        })}
              </span>
            </button>
          )}
        <div
          role="tablist"
          data-testid="insar-workbench-mode-switch"
          className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card p-0.5 shrink-0"
        >
          <button
            type="button"
            role="tab"
            data-testid="insar-mode-workbench-btn"
            aria-selected={viewMode === "workbench"}
            onClick={() => onChangeViewMode("workbench")}
            className={cn(
              "h-6 rounded-sp-sm px-2.5 text-xs font-medium whitespace-nowrap transition-colors cursor-pointer",
              viewMode === "workbench"
                ? "bg-sp-surface text-sp-text shadow-xs"
                : "text-sp-text-secondary hover:text-sp-text",
            )}
          >
            {t("panels.insarWorkbench.modeWorkbench")}
          </button>
          <button
            type="button"
            role="tab"
            data-testid="insar-mode-classic-btn"
            aria-selected={viewMode === "classic_steps"}
            onClick={() => onChangeViewMode("classic_steps")}
            className={cn(
              "h-6 rounded-sp-sm px-2.5 text-xs font-medium whitespace-nowrap transition-colors cursor-pointer",
              viewMode === "classic_steps"
                ? "bg-sp-surface text-sp-text shadow-xs"
                : "text-sp-text-secondary hover:text-sp-text",
            )}
          >
            {t("panels.insarWorkbench.modeClassicSteps")}
          </button>
        </div>

        {activeRecipeId === "sop_01_local_dinsar" &&
        activeL2Engine === "rust_local" &&
        !isPlanned ? (
          <div
            data-testid="insar-env-rust-ready-pill"
            className="inline-flex h-7 items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-success-bg/70 px-2.5 text-xs font-medium text-sp-success-text whitespace-nowrap shrink-0"
          >
            <span className="h-2 w-2 rounded-full bg-sp-success-text shrink-0" aria-hidden="true" />
            <span>{t("panels.insarWorkbench.envRustLocalReady")}</span>
          </div>
        ) : activeRecipeId === "sop_02_local_sbas" &&
          activeL2Engine === "rust_local" &&
          !isPlanned ? (
          <div
            data-testid="insar-env-sbas-ready-pill"
            className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-card/60 px-1.5 shrink-0"
          >
            <span
              data-testid="insar-env-rust-ready-pill"
              className="inline-flex h-5 items-center gap-1.5 rounded-[4px] bg-sp-success-bg/70 px-1.5 text-xs font-medium text-sp-success-text whitespace-nowrap"
            >
              <span className="h-2 w-2 rounded-full bg-sp-success-text shrink-0" aria-hidden="true" />
              <span>{t("panels.insarWorkbench.envRustLocalReady")}</span>
            </span>
            <button
              type="button"
              data-testid="insar-env-mintpy-btn"
              onClick={onOpenRuntimeSettings}
              disabled={!onOpenRuntimeSettings}
              title={`${mintpyReady ? t("panels.insarWorkbench.envMintpyReady") : t("panels.insarWorkbench.envMintpyMissing")} · ${mintpyLabel}`}
              aria-label={mintpyReady ? t("panels.insarWorkbench.envMintpyReady") : t("panels.insarWorkbench.envMintpyMissing")}
              className={cn(
                "inline-flex h-5 items-center gap-1.5 rounded-[4px] px-1.5 text-xs transition-colors cursor-pointer disabled:cursor-default whitespace-nowrap",
                mintpyReady
                  ? "text-sp-text-secondary hover:bg-sp-hover"
                  : "bg-sp-warning-bg/70 text-sp-warning-text hover:bg-sp-warning-bg",
              )}
            >
              <span
                className={cn(
                  "h-2 w-2 rounded-full shrink-0",
                  mintpyReady ? "bg-sp-success-text" : "bg-sp-warning-text",
                )}
                aria-hidden="true"
              />
              <span>
                {mintpyReady
                  ? t("panels.insarWorkbench.envMintpyReady")
                  : `${t("panels.insarWorkbench.envMintpyMissing")} →`}
              </span>
            </button>
          </div>
        ) : activeRecipeId === "sop_05_hyp3_dinsar" ||
          (!activeRecipeId && effectiveFamily === "dinsar") ? (
          <div
            data-testid="insar-env-readiness-pill"
            className="inline-flex h-7 items-center gap-0.5 rounded-sp-sm border border-sp-line bg-sp-card/60 px-1 shrink-0"
            title={`${earthdataReady ? t("panels.insarWorkbench.envEarthdataReady") : t("panels.insarWorkbench.envEarthdataMissing")} · ${creditsSummary}`}
          >
            <button
              type="button"
              data-testid="insar-env-earthdata-btn"
              onClick={onOpenAccountSettings}
              title={`${earthdataReady ? t("panels.insarWorkbench.envEarthdataReady") : t("panels.insarWorkbench.envEarthdataMissing")} · ${creditsSummary}`}
              aria-label={earthdataReady ? t("panels.insarWorkbench.envEarthdataReady") : t("panels.insarWorkbench.envEarthdataMissing")}
              className={cn(
                "inline-flex h-5 items-center gap-1.5 rounded-[4px] px-1.5 text-xs transition-colors cursor-pointer whitespace-nowrap",
                earthdataReady
                  ? "text-sp-text-secondary hover:bg-sp-hover"
                  : "bg-sp-warning-bg/70 text-sp-warning-text hover:bg-sp-warning-bg",
              )}
            >
              <span
                className={cn(
                  "h-2 w-2 rounded-full shrink-0",
                  earthdataReady ? "bg-sp-success-text" : "bg-sp-warning-text",
                )}
                aria-hidden="true"
              />
              <span className="hidden md:inline whitespace-nowrap">
                {earthdataReady
                  ? t("panels.insarWorkbench.envEarthdataReady")
                  : `${t("panels.insarWorkbench.envEarthdataMissing")} →`}
              </span>
            </button>

            <span
              data-testid="insar-env-ready-count"
              className="md:hidden pr-1 font-mono text-xs tabular-nums text-sp-text-secondary whitespace-nowrap"
              aria-hidden="true"
            >
              {t("panels.insarWorkbench.envReadyShort", {
                ready: String(earthdataReady ? 1 : 0),
                total: "1",
              })}
            </span>
          </div>
        ) : (
        <div
          data-testid="insar-env-readiness-pill"
          className="inline-flex h-7 items-center gap-0.5 rounded-sp-sm border border-sp-line bg-sp-card/60 px-1 shrink-0"
          title={t("panels.insarWorkbench.envReadinessTooltip", {
            earthdata: earthdataReady
              ? t("panels.insarWorkbench.envEarthdataReady")
              : t("panels.insarWorkbench.envEarthdataMissing"),
            mintpy: mintpyReady
              ? t("panels.insarWorkbench.envMintpyReady")
              : t("panels.insarWorkbench.envMintpyMissing"),
          })}
        >
          <button
            type="button"
            data-testid="insar-env-earthdata-btn"
            onClick={onOpenAccountSettings}
            title={`${earthdataReady ? t("panels.insarWorkbench.envEarthdataReady") : t("panels.insarWorkbench.envEarthdataMissing")} · ${creditsSummary}`}
            aria-label={earthdataReady ? t("panels.insarWorkbench.envEarthdataReady") : t("panels.insarWorkbench.envEarthdataMissing")}
            className={cn(
              "inline-flex h-5 items-center gap-1.5 rounded-[4px] px-1.5 text-xs transition-colors cursor-pointer whitespace-nowrap",
              earthdataReady
                ? "text-sp-text-secondary hover:bg-sp-hover"
                : "bg-sp-warning-bg/70 text-sp-warning-text hover:bg-sp-warning-bg",
            )}
          >
            <span
              className={cn(
                "h-2 w-2 rounded-full shrink-0",
                earthdataReady ? "bg-sp-success-text" : "bg-sp-warning-text",
              )}
              aria-hidden="true"
            />
            <span className="hidden md:inline whitespace-nowrap">
              {earthdataReady
                ? t("panels.insarWorkbench.envEarthdataReady")
                : `${t("panels.insarWorkbench.envEarthdataMissing")} →`}
            </span>
          </button>

          <button
            type="button"
            data-testid="insar-env-mintpy-btn"
            onClick={onOpenRuntimeSettings}
            disabled={!onOpenRuntimeSettings}
            title={`${mintpyReady ? t("panels.insarWorkbench.envMintpyReady") : t("panels.insarWorkbench.envMintpyMissing")} · ${mintpyLabel}`}
            aria-label={mintpyReady ? t("panels.insarWorkbench.envMintpyReady") : t("panels.insarWorkbench.envMintpyMissing")}
            className={cn(
              "inline-flex h-5 items-center gap-1.5 rounded-[4px] px-1.5 text-xs transition-colors cursor-pointer disabled:cursor-default whitespace-nowrap",
              mintpyReady
                ? "text-sp-text-secondary hover:bg-sp-hover"
                : "bg-sp-warning-bg/70 text-sp-warning-text hover:bg-sp-warning-bg",
            )}
          >
            <span
              className={cn(
                "h-2 w-2 rounded-full shrink-0",
                mintpyReady ? "bg-sp-success-text" : "bg-sp-warning-text",
              )}
              aria-hidden="true"
            />
            <span className="hidden md:inline whitespace-nowrap">
              {mintpyReady
                ? t("panels.insarWorkbench.envMintpyReady")
                : `${t("panels.insarWorkbench.envMintpyMissing")} →`}
            </span>
          </button>

          <span
            data-testid="insar-env-ready-count"
            className="md:hidden pr-1 font-mono text-xs tabular-nums text-sp-text-secondary whitespace-nowrap"
            aria-hidden="true"
          >
            {t("panels.insarWorkbench.envReadyShort", {
              ready: String((earthdataReady ? 1 : 0) + (mintpyReady ? 1 : 0)),
              total: "2",
            })}
          </span>
        </div>
        )}

        <button
          type="button"
          data-testid="insar-assistant-trigger"
          data-active={assistantOpen ? "true" : undefined}
          aria-expanded={assistantOpen}
          aria-label={t("panels.hyp3.insarAssistantTriggerLabel")}
          onClick={onToggleAssistant}
          className={cn(
            "eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap shrink-0",
            assistantOpen && "border-sp-accent-fill bg-sp-selected text-sp-text",
          )}
        >
          <Bot className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
          <span className="hidden lg:inline">{t("panels.hyp3.insarAssistantTriggerLabel")}</span>
        </button>
      </div>
    </header>
  );
}
