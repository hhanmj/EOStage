import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { isTauriDesktopHost, type SceneRow } from "@/lib/bridge";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import type { IfgStackSummary } from "@/shell/api/ifgManifest";
import {
  computePipelineNodeStaleSet,
  createInsarProject,
  hasInsarProjectTestAdapterForTests,
  inspectInsarProject,
  listInsarProjects,
  openInsarProject,
  openInsarProjectDir,
  updateInsarProjectRecipe,
  type InsarAssetNode,
  type InsarL2EngineKind,
  type InsarProjectCreateRequest,
  type InsarProjectIndexEntry,
  type InsarProjectInspection,
  type InsarSopRecipeId,
} from "@/shell/api/insarProject";
import type { InsarBaselineNetwork } from "@/lib/insarBaselinePlot";
import type { InsarModeQualityVerdict } from "@/shell/api/insarMintpy";
import { InsarWorkbenchTopbar } from "./InsarWorkbenchTopbar";
import { InsarAssetExplorer } from "./InsarAssetExplorer";
import { InsarStructuredPipeline } from "./InsarStructuredPipeline";
import { InsarNodeInspector } from "./InsarNodeInspector";
import { InsarSyncedViewport } from "./InsarSyncedViewport";

export interface InsarStandardWorkbenchViewProps {
  active: boolean;
  onSwitchToClassicStep: (step?: "01" | "02" | "03" | "04" | "05") => void;
  earthdataReady: boolean;
  creditsSummary: string;
  mintpyReady: boolean;
  mintpyLabel: string;
  assistantOpen: boolean;
  onToggleAssistant: () => void;
  onOpenAccountSettings: () => void;
  onOpenRuntimeSettings?: () => void;
  scenes: readonly SceneRow[];
  pairingNetwork: InsarBaselineNetwork | null;
  availableStacks: readonly IfgStackSummary[];
  jobsPanelNode: React.ReactNode;
  pipelineState: string | null;
  hasResults: boolean;
  resultMeta: string | null;
  modeQuality: InsarModeQualityVerdict | null;
  workspaceDir: string | null;
  overviewPreviewDataUrl?: string | null;
  overviewStats?: {
    min_mm_yr?: number | null;
    max_mm_yr?: number | null;
    mean_mm_yr?: number | null;
    p98_abs_mm_yr?: number | null;
    valid_sampled_pixels?: number | null;
  } | null;
  logsTail: readonly string[];
  logsByStep: ReadonlyArray<{ step: string; line: string }>;
  onDiagnoseError?: (summary?: string | null) => void;
  onInterpretResults?: () => void;
  /** External refresh counter incremented when persistent parent records a run or binding. */
  projectRefreshNonce?: number;
  /** Notifies persistent parent of active project inspection so run recording survives view switches. */
  onActiveProjectChange?: (inspection: InsarProjectInspection | null) => void;
  /** Real IPC actions delegated straight to the persistent InsarInversionTab controller. */
  onRequestRunPipeline?: (
    effectiveParams: Record<string, unknown>,
    linkedWorkspaceDir: string | null,
    linkedManifestId: string | null,
  ) => void;
  onRequestCancelPipeline?: (linkedWorkspaceDir: string | null) => void;
  onHydrateWorkspace?: (workspaceDir: string | null) => void;
  onSyncEffectiveParams?: (effectiveParams: Record<string, unknown>) => void;
  onRequestImportLocalDir?: () => void;
  onRequestVerifyStack?: (stackId: string) => void;
  onRequestPrepareWorkspace?: (stackId: string) => void;
  onRequestPushToMap?: () => void;
}

const DEFAULT_FALLBACK_NODE_ID = "l2_stack_prepare";

/**
 * Standardized InSAR Studio Workbench orchestrator (Phase 1 UI skeleton wired
 * to Phase 0 `insar_project` contracts, live HyP3/MintPy runtime state, and
 * embedded MapLibre previews).
 */
export function InsarStandardWorkbenchView({
  active,
  onSwitchToClassicStep,
  earthdataReady,
  creditsSummary,
  mintpyReady,
  mintpyLabel,
  assistantOpen,
  onToggleAssistant,
  onOpenAccountSettings,
  onOpenRuntimeSettings,
  scenes,
  pairingNetwork,
  availableStacks,
  jobsPanelNode,
  pipelineState,
  hasResults,
  resultMeta,
  modeQuality,
  workspaceDir,
  overviewPreviewDataUrl = null,
  overviewStats = null,
  logsTail,
  logsByStep,
  onDiagnoseError,
  onInterpretResults,
  projectRefreshNonce = 0,
  onActiveProjectChange,
  onRequestRunPipeline,
  onRequestCancelPipeline,
  onHydrateWorkspace,
  onSyncEffectiveParams,
  onRequestImportLocalDir,
  onRequestVerifyStack,
  onRequestPrepareWorkspace,
  onRequestPushToMap,
}: InsarStandardWorkbenchViewProps) {
  const { t } = useI18n();
  const [projects, setProjects] = useState<InsarProjectIndexEntry[]>([]);
  const [inspection, setInspection] = useState<InsarProjectInspection | null>(null);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(DEFAULT_FALLBACK_NODE_ID);
  const [selectedAssetId, setSelectedAssetId] = useState<string | null>(null);
  const [assetExplorerOpen, setAssetExplorerOpen] = useState<boolean>(() =>
    typeof window !== "undefined" ? window.innerWidth >= 1024 : true,
  );

  // [P2 #7] Auto-collapse Asset Explorer on live resize below 1024px so backdrop never traps viewport.
  useEffect(() => {
    if (typeof window === "undefined") return;
    const handleResize = () => {
      setAssetExplorerOpen(window.innerWidth >= 1024);
    };
    window.addEventListener("resize", handleResize);
    if (typeof window.matchMedia === "function") {
      const mql = window.matchMedia("(min-width: 1024px)");
      const handleMedia = (e: MediaQueryListEvent) => setAssetExplorerOpen(e.matches);
      mql.addEventListener?.("change", handleMedia);
      return () => {
        window.removeEventListener("resize", handleResize);
        mql.removeEventListener?.("change", handleMedia);
      };
    }
    return () => {
      window.removeEventListener("resize", handleResize);
    };
  }, []);
  const [mobilePane, setMobilePane] = useState<"inspector" | "viewport">("inspector");
  const [compareMode, setCompareMode] = useState(false);
  const [selectedCompareRunIds, setSelectedCompareRunIds] = useState<string[]>([]);
  const [createDialogOpen, setCreateDialogOpen] = useState(false);
  const [creatingProject, setCreatingProject] = useState(false);
  const [createProjectError, setCreateProjectError] = useState<string | null>(null);
  const lastHydratedKeyRef = useRef<string | null>(null);

  const canCallProjectApi = isTauriDesktopHost() || hasInsarProjectTestAdapterForTests();

  const applyInspection = useCallback(
    (next: InsarProjectInspection | null, resetNode = false) => {
      setInspection(next);
      onActiveProjectChange?.(next);
      if (next) {
        onSyncEffectiveParams?.(next.effective_params);
        if (resetNode) {
          setSelectedNodeId(next.recipe.nodes[0]?.node_id ?? null);
        } else {
          setSelectedNodeId((prev) =>
            prev && next.recipe.nodes.some((n) => n.node_id === prev)
              ? prev
              : (next.recipe.nodes[0]?.node_id ?? null),
          );
        }
        const ws = next.manifest.linked_mintpy_workspace_dir?.trim() || null;
        const hydrateKey = `${next.manifest.project_id}::${ws ?? ""}`;
        if (hydrateKey !== lastHydratedKeyRef.current) {
          lastHydratedKeyRef.current = hydrateKey;
          onHydrateWorkspace?.(ws);
        }
      } else if (lastHydratedKeyRef.current !== null) {
        lastHydratedKeyRef.current = null;
        onHydrateWorkspace?.(null);
      }
    },
    [onActiveProjectChange, onHydrateWorkspace, onSyncEffectiveParams],
  );

  // Mutual exclusion with right assistant drawer on <1440px viewports.
  useEffect(() => {
    if (assistantOpen && typeof window !== "undefined" && window.innerWidth < 1440) {
      setAssetExplorerOpen(false);
    }
  }, [assistantOpen]);

  const refreshProjectListAndActive = useCallback(
    async (preferProjectId?: string | null) => {
      if (!canCallProjectApi) return;
      try {
        const list = await listInsarProjects();
        setProjects(list);
        const targetId =
          preferProjectId ??
          inspection?.manifest.project_id ??
          list.find((p) => p.exists_on_disk)?.project_id ??
          null;
        if (targetId) {
          const next = await inspectInsarProject({ project_id: targetId });
          applyInspection(next);
        }
      } catch {
        // Non-fatal; empty state remains visible.
      }
    },
    [applyInspection, canCallProjectApi, inspection?.manifest.project_id],
  );

  useEffect(() => {
    if (!active) return;
    void refreshProjectListAndActive();
  }, [active, projectRefreshNonce]); // eslint-disable-line react-hooks/exhaustive-deps

  const handleSelectProject = useCallback(
    async (projectId: string) => {
      if (!canCallProjectApi) return;
      try {
        await openInsarProject({ project_id: projectId });
        const next = await inspectInsarProject({ project_id: projectId });
        lastHydratedKeyRef.current = null;
        setSelectedAssetId(null);
        setSelectedCompareRunIds([]);
        setCompareMode(false);
        applyInspection(next, true);
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text:
            err instanceof Error
              ? err.message
              : t("panels.insarWorkbench.openProjectError"),
        });
      }
    },
    [applyInspection, canCallProjectApi, t],
  );

  const handleCreateProject = useCallback(
    async (request: InsarProjectCreateRequest) => {
      if (!canCallProjectApi) {
        setCreateProjectError(t("panels.insarWorkbench.createProjectError"));
        return;
      }
      setCreatingProject(true);
      setCreateProjectError(null);
      try {
        const manifest = await createInsarProject(request);
        const list = await listInsarProjects();
        const next = await inspectInsarProject({ project_id: manifest.project_id });
        setProjects(list);
        lastHydratedKeyRef.current = null;
        applyInspection(next, true);
        setCreateDialogOpen(false);
        emitTopToast({
          tone: "success",
          text: t("panels.insarWorkbench.projectCreatedToast", {
            name: manifest.name,
          }),
        });
      } catch (err) {
        setCreateProjectError(
          err instanceof Error
            ? err.message
            : t("panels.insarWorkbench.createProjectError"),
        );
      } finally {
        setCreatingProject(false);
      }
    },
    [applyInspection, canCallProjectApi, t],
  );

  const handleAdoptProject = useCallback(
    async (rootDir: string) => {
      if (!canCallProjectApi) {
        setCreateProjectError(t("panels.insarWorkbench.openProjectError"));
        return;
      }
      setCreatingProject(true);
      setCreateProjectError(null);
      try {
        const manifest = await openInsarProject({ root_dir: rootDir });
        const list = await listInsarProjects();
        const next = await inspectInsarProject({ project_id: manifest.project_id });
        setProjects(list);
        lastHydratedKeyRef.current = null;
        setSelectedAssetId(null);
        setSelectedCompareRunIds([]);
        setCompareMode(false);
        applyInspection(next, true);
        setCreateDialogOpen(false);
        emitTopToast({
          tone: "success",
          text: t("panels.insarWorkbench.projectOpenedToast", {
            name: manifest.name,
          }),
        });
      } catch (err) {
        setCreateProjectError(
          err instanceof Error
            ? err.message
            : t("panels.insarWorkbench.openProjectError"),
        );
      } finally {
        setCreatingProject(false);
      }
    },
    [applyInspection, canCallProjectApi, t],
  );

  const handleSelectRecipe = useCallback(
    async (recipeId: InsarSopRecipeId) => {
      if (!canCallProjectApi || !inspection) return;
      try {
        const next = await updateInsarProjectRecipe({
          project_id: inspection.manifest.project_id,
          active_recipe_id: recipeId,
        });
        applyInspection(next, true);
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text: err instanceof Error ? err.message : t("panels.insarWorkbench.openProjectError"),
        });
      }
    },
    [applyInspection, canCallProjectApi, inspection, t],
  );

  const handleSelectL2Engine = useCallback(
    async (engine: InsarL2EngineKind) => {
      if (!canCallProjectApi || !inspection) return;
      try {
        const next = await updateInsarProjectRecipe({
          project_id: inspection.manifest.project_id,
          active_l2_engine: engine,
        });
        applyInspection(next);
      } catch {
        // Preserve previous engine on backend rejection.
      }
    },
    [applyInspection, canCallProjectApi, inspection],
  );

  const handleUpdateParam = useCallback(
    async (key: string, value: unknown) => {
      if (!canCallProjectApi || !inspection) return;
      const merged = { ...inspection.manifest.param_overrides, [key]: value };
      try {
        const next = await updateInsarProjectRecipe({
          project_id: inspection.manifest.project_id,
          param_overrides: merged,
        });
        applyInspection(next);
      } catch {
        // Locked parameter rejections keep state truthful.
      }
    },
    [applyInspection, canCallProjectApi, inspection],
  );

  const handleResetSopDefaults = useCallback(async () => {
    if (!canCallProjectApi || !inspection) return;
    try {
      const next = await updateInsarProjectRecipe({
        project_id: inspection.manifest.project_id,
        param_overrides: {},
      });
      applyInspection(next);
    } catch {
      // Preserve previous overrides on failure.
    }
  }, [applyInspection, canCallProjectApi, inspection]);

  const handleBindStack = useCallback(
    async (manifestId: string | null) => {
      if (!canCallProjectApi || !inspection) return;
      try {
        const next = await updateInsarProjectRecipe({
          project_id: inspection.manifest.project_id,
          linked_manifest_id: manifestId,
        });
        applyInspection(next);
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text: err instanceof Error ? err.message : t("panels.insarWorkbench.openProjectError"),
        });
      }
    },
    [applyInspection, canCallProjectApi, inspection, t],
  );

  const handleBindWorkspace = useCallback(
    async (nextWs: string | null) => {
      if (!canCallProjectApi || !inspection) return;
      try {
        const next = await updateInsarProjectRecipe({
          project_id: inspection.manifest.project_id,
          linked_mintpy_workspace_dir: nextWs,
        });
        lastHydratedKeyRef.current = null;
        applyInspection(next);
      } catch (err) {
        emitTopToast({
          tone: "danger",
          text: err instanceof Error ? err.message : t("panels.insarWorkbench.openProjectError"),
        });
      }
    },
    [applyInspection, canCallProjectApi, inspection, t],
  );

  const handleSelectAsset = useCallback((asset: InsarAssetNode) => {
    setSelectedAssetId(asset.asset_id);
    if (asset.producer_node_id) {
      setSelectedNodeId(asset.producer_node_id);
    }
    setMobilePane("viewport");
  }, []);

  const handleToggleCompareMode = useCallback(() => {
    setCompareMode((prev) => {
      if (prev) setSelectedCompareRunIds([]);
      return !prev;
    });
  }, []);

  const handleToggleCompareRunId = useCallback((targetRunId: string) => {
    setSelectedCompareRunIds((prev) => {
      if (prev.includes(targetRunId)) {
        return prev.filter((id) => id !== targetRunId);
      }
      if (prev.length >= 2) return prev;
      return [...prev, targetRunId];
    });
  }, []);

  const handleOpenDir = useCallback(
    (targetPath: string) => {
      if (!canCallProjectApi || !inspection) return;
      void openInsarProjectDir({
        project_id: inspection.manifest.project_id,
        target_path: targetPath || null,
      }).catch((err) => {
        emitTopToast({
          tone: "danger",
          text:
            err instanceof Error
              ? err.message
              : t("panels.insarWorkbench.openDirError"),
        });
      });
    },
    [canCallProjectApi, inspection, t],
  );

  const activeRecipe = inspection?.recipe ?? null;
  const activeNode = useMemo(() => {
    if (!activeRecipe) return null;
    return (
      activeRecipe.nodes.find((n) => n.node_id === selectedNodeId) ??
      activeRecipe.nodes[0] ??
      null
    );
  }, [activeRecipe, selectedNodeId]);

  const staleNodeIds = useMemo(() => {
    if (!activeRecipe || !inspection) return new Set<string>();
    return computePipelineNodeStaleSet(
      activeRecipe,
      inspection.manifest.param_overrides,
      inspection.qc_reports,
    );
  }, [activeRecipe, inspection]);

  const activeQcReport = useMemo(() => {
    if (!inspection || !activeNode) return null;
    return inspection.qc_reports.find((r) => r.node_id === activeNode.node_id) ?? null;
  }, [activeNode, inspection]);

  // STRICTLY bound to manifest.linked_manifest_id — never silently fall back to availableStacks[0].
  const linkedStack = useMemo(() => {
    const mid = inspection?.manifest.linked_manifest_id;
    if (!mid) return null;
    return availableStacks.find((st) => st.stack_id === mid) ?? null;
  }, [availableStacks, inspection?.manifest.linked_manifest_id]);

  const handleSwitchToHyp3Cloud = useCallback(() => {
    if (!inspection) return;
    if (
      inspection.recipe.allowed_l2_engines.some((o) => o.engine === "hyp3_cloud")
    ) {
      void handleSelectL2Engine("hyp3_cloud");
    } else {
      void handleSelectRecipe("sop_03_hyp3_mintpy_sbas");
    }
  }, [handleSelectL2Engine, handleSelectRecipe, inspection]);

  const hasBoundSource = Boolean(
    inspection?.manifest.linked_manifest_id?.trim() ||
      inspection?.manifest.linked_mintpy_workspace_dir?.trim(),
  );

  const canRunCurrentPipeline =
    Boolean(inspection) &&
    inspection?.manifest.active_l2_engine !== "rust_local" &&
    inspection?.recipe.engine_support_state === "executable" &&
    mintpyReady &&
    hasBoundSource &&
    pipelineState !== "running";

  const isPlannedEngine = Boolean(
    inspection?.manifest.active_l2_engine === "rust_local" ||
      activeRecipe?.engine_support_state === "planned_l2",
  );

  const isCurrentNodePlanned = Boolean(
    activeNode && (isPlannedEngine || activeQcReport?.status === "planned"),
  );

  const totalOverridesCount = Object.keys(inspection?.manifest.param_overrides ?? {}).length;

  return (
    <div
      data-testid="insar-standard-workbench"
      className="flex flex-1 min-w-0 flex-col h-full overflow-hidden bg-sp-surface text-sp-text"
    >
      {/* Single 44px Unified Topbar */}
      <InsarWorkbenchTopbar
        assetExplorerOpen={assetExplorerOpen}
        onToggleAssetExplorer={() => setAssetExplorerOpen((prev) => !prev)}
        projects={projects}
        activeProjectId={inspection?.manifest.project_id ?? null}
        onSelectProject={(id) => void handleSelectProject(id)}
        onRequestCreateProject={() => {
          setCreateProjectError(null);
          setCreateDialogOpen(true);
        }}
        availableRecipes={inspection?.available_recipes ?? []}
        activeRecipeId={inspection?.manifest.active_recipe_id ?? null}
        onSelectRecipe={(id) => void handleSelectRecipe(id)}
        activeL2Engine={inspection?.manifest.active_l2_engine ?? null}
        viewMode="workbench"
        onChangeViewMode={(mode) => {
          if (mode === "classic_steps") onSwitchToClassicStep();
        }}
        earthdataReady={earthdataReady}
        creditsSummary={creditsSummary}
        mintpyReady={mintpyReady}
        mintpyLabel={mintpyLabel}
        assistantOpen={assistantOpen}
        onToggleAssistant={onToggleAssistant}
        onOpenAccountSettings={onOpenAccountSettings}
        onOpenRuntimeSettings={onOpenRuntimeSettings}
      />

      {/* L1 -> L2 -> L3 Flat Segmented Pipeline Strip */}
      <InsarStructuredPipeline
        recipe={activeRecipe}
        activeL2Engine={inspection?.manifest.active_l2_engine ?? null}
        onSelectL2Engine={(eng) => void handleSelectL2Engine(eng)}
        qcReports={inspection?.qc_reports ?? []}
        staleNodeIds={staleNodeIds}
        selectedNodeId={activeNode?.node_id ?? null}
        onSelectNode={(nid) => setSelectedNodeId(nid)}
        runningPipeline={pipelineState === "running"}
        onRunPipeline={() => {
          if (!inspection || !onRequestRunPipeline) return;
          onRequestRunPipeline(
            inspection.effective_params,
            inspection.manifest.linked_mintpy_workspace_dir ?? null,
            inspection.manifest.linked_manifest_id ?? null,
          );
        }}
        onCancelPipeline={() => {
          if (!onRequestCancelPipeline) return;
          onRequestCancelPipeline(
            inspection?.manifest.linked_mintpy_workspace_dir ?? workspaceDir,
          );
        }}
        canRunPipeline={canRunCurrentPipeline}
        totalOverridesCount={totalOverridesCount}
      />

      {/* Compact <1080px Inspector | Viewport Switch */}
      <div className="min-[1080px]:hidden shrink-0 border-b border-sp-divider bg-sp-canvas/50 px-3 py-1 flex items-center gap-2 text-xs">
        <button
          type="button"
          data-testid="insar-mobile-tab-inspector"
          onClick={() => setMobilePane("inspector")}
          className={cn(
            "h-6 rounded-sp-sm px-2.5 font-medium cursor-pointer",
            mobilePane === "inspector"
              ? "bg-sp-surface text-sp-text border border-sp-line"
              : "text-sp-text-secondary",
          )}
        >
          {t("panels.insarWorkbench.mobileTabInspector")}
        </button>
        <button
          type="button"
          data-testid="insar-mobile-tab-viewport"
          onClick={() => setMobilePane("viewport")}
          className={cn(
            "h-6 rounded-sp-sm px-2.5 font-medium cursor-pointer",
            mobilePane === "viewport"
              ? "bg-sp-surface text-sp-text border border-sp-line"
              : "text-sp-text-secondary",
          )}
        >
          {t("panels.insarWorkbench.mobileTabViewport")}
        </button>
      </div>

      {/* Main 3-Pane Split Body */}
      <div className="relative flex-1 min-h-0 flex overflow-hidden">
        <InsarAssetExplorer
          open={assetExplorerOpen}
          onClose={() => setAssetExplorerOpen(false)}
          manifest={inspection?.manifest ?? null}
          assets={inspection?.assets ?? null}
          availableRecipes={inspection?.available_recipes ?? []}
          availableStacks={availableStacks}
          selectedAssetId={selectedAssetId}
          onSelectAsset={handleSelectAsset}
          compareMode={compareMode}
          onToggleCompareMode={handleToggleCompareMode}
          selectedCompareRunIds={selectedCompareRunIds}
          onToggleCompareRunId={handleToggleCompareRunId}
          onOpenProjectDir={handleOpenDir}
          onCreateProject={handleCreateProject}
          onAdoptProject={handleAdoptProject}
          createDialogOpen={createDialogOpen}
          onSetCreateDialogOpen={setCreateDialogOpen}
          creatingProject={creatingProject}
          createProjectError={createProjectError}
        />

        {/* Desktop >=1080px shows Inspector + Viewport side by side; <1080px switches cleanly */}
        <div
          className={cn(
            "min-[1080px]:flex h-full shrink-0",
            mobilePane === "inspector" ? "flex flex-1 min-[1080px]:flex-none" : "hidden",
          )}
        >
          <InsarNodeInspector
            recipe={activeRecipe}
            node={activeNode}
            activeL2Engine={inspection?.manifest.active_l2_engine ?? null}
            qcReport={activeQcReport}
            isStale={activeNode ? staleNodeIds.has(activeNode.node_id) : false}
            paramOverrides={inspection?.manifest.param_overrides ?? {}}
            effectiveParams={inspection?.effective_params ?? {}}
            onUpdateParam={(k, v) => void handleUpdateParam(k, v)}
            onResetSopDefaults={() => void handleResetSopDefaults()}
            onSwitchToHyp3Cloud={handleSwitchToHyp3Cloud}
            onOpenClassicStep={(step) => onSwitchToClassicStep(step)}
            onOpenEvidenceDir={handleOpenDir}
            onDiagnoseError={onDiagnoseError}
            onInterpretResults={onInterpretResults}
            modeQuality={modeQuality}
            availableStacks={availableStacks}
            linkedManifestId={inspection?.manifest.linked_manifest_id ?? null}
            linkedWorkspaceDir={inspection?.manifest.linked_mintpy_workspace_dir ?? null}
            onBindStack={(mid) => void handleBindStack(mid)}
            onBindWorkspace={(ws) => void handleBindWorkspace(ws)}
            onImportLocalDir={onRequestImportLocalDir}
            onVerifyBoundStack={
              linkedStack && onRequestVerifyStack
                ? () => onRequestVerifyStack(linkedStack.stack_id)
                : undefined
            }
            onPrepareBoundWorkspace={
              linkedStack && onRequestPrepareWorkspace
                ? () => onRequestPrepareWorkspace(linkedStack.stack_id)
                : undefined
            }
          />
        </div>

        <div
          className={cn(
            "min-[1080px]:flex flex-1 min-w-0 h-full flex-col overflow-hidden",
            mobilePane === "viewport" ? "flex" : "hidden",
          )}
        >
          <InsarSyncedViewport
            activeNodeId={activeNode?.node_id ?? null}
            isPlannedNode={isCurrentNodePlanned}
            onSwitchToHyp3Cloud={handleSwitchToHyp3Cloud}
            compareMode={compareMode}
            runs={inspection?.manifest.runs ?? []}
            selectedCompareRunIds={selectedCompareRunIds}
            scenes={scenes}
            pairingNetwork={pairingNetwork}
            linkedStack={linkedStack}
            linkedWorkspaceDir={inspection?.manifest.linked_mintpy_workspace_dir ?? null}
            jobsPanelNode={jobsPanelNode}
            modeQuality={modeQuality}
            hasResults={hasResults}
            resultMeta={resultMeta}
            overviewPreviewDataUrl={overviewPreviewDataUrl}
            overviewStats={overviewStats}
            logs={isPlannedEngine ? [] : logsTail}
            logsByStep={isPlannedEngine ? [] : logsByStep}
            logEmptyLabel={
              isPlannedEngine ? t("panels.insarWorkbench.plannedLogEmpty") : undefined
            }
            workspaceDir={isPlannedEngine ? null : workspaceDir}
            onOpenClassicStep={(step) => onSwitchToClassicStep(step)}
            onInterpretResults={onInterpretResults}
            onPushToMap={onRequestPushToMap}
          />
        </div>
      </div>
    </div>
  );
}
