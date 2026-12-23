import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { isTauriDesktopHost, type SceneRow } from "@/lib/bridge";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import { ifgManifestOpenDir, type IfgStackSummary } from "@/shell/api/ifgManifest";
import {
  computePipelineNodeStaleSet,
  createInsarProject,
  hasInsarProjectTestAdapterForTests,
  inspectInsarProject,
  listInsarProjects,
  openInsarProject,
  recordInsarProjectRun,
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
  runId: string | null;
  pairCount: number;
  epochCount: number;
  hasResults: boolean;
  resultMeta: string | null;
  modeQuality: InsarModeQualityVerdict | null;
  workspaceDir: string | null;
  logsTail: readonly string[];
  logsByStep: ReadonlyArray<{ step: string; line: string }>;
  onDiagnoseError?: (summary?: string | null) => void;
  onInterpretResults?: () => void;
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
  runId,
  pairCount,
  epochCount,
  hasResults,
  resultMeta,
  modeQuality,
  workspaceDir,
  logsTail,
  logsByStep,
  onDiagnoseError,
  onInterpretResults,
}: InsarStandardWorkbenchViewProps) {
  const { t } = useI18n();
  const [projects, setProjects] = useState<InsarProjectIndexEntry[]>([]);
  const [inspection, setInspection] = useState<InsarProjectInspection | null>(null);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(DEFAULT_FALLBACK_NODE_ID);
  const [selectedAssetId, setSelectedAssetId] = useState<string | null>(null);
  const [assetExplorerOpen, setAssetExplorerOpen] = useState<boolean>(() =>
    typeof window !== "undefined" ? window.innerWidth >= 1180 : true,
  );
  const [mobilePane, setMobilePane] = useState<"inspector" | "viewport">("inspector");
  const [compareMode, setCompareMode] = useState(false);
  const [selectedCompareRunIds, setSelectedCompareRunIds] = useState<string[]>([]);
  const [createDialogOpen, setCreateDialogOpen] = useState(false);
  const [creatingProject, setCreatingProject] = useState(false);
  const [createProjectError, setCreateProjectError] = useState<string | null>(null);
  const prevPipelineStateRef = useRef<string | null>(null);

  const canCallProjectApi = isTauriDesktopHost() || hasInsarProjectTestAdapterForTests();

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
          setInspection(next);
          setSelectedNodeId((prev) =>
            prev && next.recipe.nodes.some((n) => n.node_id === prev)
              ? prev
              : (next.recipe.nodes[0]?.node_id ?? null),
          );
        }
      } catch {
        // Non-fatal; empty state remains visible.
      }
    },
    [canCallProjectApi, inspection?.manifest.project_id],
  );

  useEffect(() => {
    if (!active) return;
    void refreshProjectListAndActive();
  }, [active]); // eslint-disable-line react-hooks/exhaustive-deps

  // Auto-record settled MintPy runs into active project (best-effort, zero fake metrics).
  useEffect(() => {
    const prev = prevPipelineStateRef.current;
    prevPipelineStateRef.current = pipelineState;
    if (!canCallProjectApi || !inspection) return;
    const settled =
      pipelineState === "completed" ||
      pipelineState === "failed" ||
      pipelineState === "cancelled";
    if (prev !== "running" || !settled) return;

    const projectId = inspection.manifest.project_id;
    const effectiveRunId = runId || `run_${Date.now()}`;
    void recordInsarProjectRun({
      project_id: projectId,
      run: {
        run_id: effectiveRunId,
        recipe_id: inspection.manifest.active_recipe_id,
        l2_engine: inspection.manifest.active_l2_engine,
        created_at: new Date().toISOString(),
        finished_at: new Date().toISOString(),
        final_state: pipelineState,
        workspace_dir: workspaceDir,
        mintpy_dir: workspaceDir ? `${workspaceDir}/mintpy` : null,
        snapshot_dir: null,
        param_overrides_snapshot: { ...inspection.manifest.param_overrides },
        metrics: {
          pair_count: pairCount > 0 ? pairCount : null,
          epoch_count: epochCount > 0 ? epochCount : null,
          min_mm_yr: null,
          max_mm_yr: null,
          mean_mm_yr: null,
          p98_abs_mm_yr: null,
          valid_sampled_pixels: null,
          duration_ms_total: null,
        },
        mode_quality_status: modeQuality?.status ?? null,
        mode_quality_verdict_id: modeQuality?.verdict_id ?? null,
        preview_png_path: null,
        map_overlay_png_path: null,
        map_overlay_bounds_latlon: null,
        timeseries_base_sha256: null,
      },
    })
      .then(() => inspectInsarProject({ project_id: projectId }))
      .then((updated) => setInspection(updated))
      .catch(() => {
        // Best-effort run recording must never disrupt pipeline completion.
      });
  }, [
    canCallProjectApi,
    epochCount,
    inspection,
    modeQuality?.status,
    modeQuality?.verdict_id,
    pairCount,
    pipelineState,
    runId,
    workspaceDir,
  ]);

  const handleSelectProject = useCallback(
    async (projectId: string) => {
      if (!canCallProjectApi) return;
      try {
        await openInsarProject({ project_id: projectId });
        const next = await inspectInsarProject({ project_id: projectId });
        setInspection(next);
        setSelectedAssetId(null);
        setSelectedCompareRunIds([]);
        setCompareMode(false);
        setSelectedNodeId(next.recipe.nodes[0]?.node_id ?? null);
      } catch {
        // Keep current selection intact on failure.
      }
    },
    [canCallProjectApi],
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
        setInspection(next);
        setSelectedNodeId(next.recipe.nodes[0]?.node_id ?? null);
        setCreateDialogOpen(false);
        emitTopToast({
          tone: "success",
          text: t("panels.insarWorkbench.projectCreatedToast", {
            name: manifest.name,
          }),
        });
      } catch (err) {
        setCreateProjectError(
          err instanceof Error ? err.message : t("panels.insarWorkbench.createProjectError"),
        );
      } finally {
        setCreatingProject(false);
      }
    },
    [canCallProjectApi, t],
  );

  const handleSelectRecipe = useCallback(
    async (recipeId: InsarSopRecipeId) => {
      if (!canCallProjectApi || !inspection) return;
      try {
        const next = await updateInsarProjectRecipe({
          project_id: inspection.manifest.project_id,
          active_recipe_id: recipeId,
        });
        setInspection(next);
        setSelectedNodeId(next.recipe.nodes[0]?.node_id ?? null);
      } catch {
        // Preserve previous recipe on backend rejection.
      }
    },
    [canCallProjectApi, inspection],
  );

  const handleSelectL2Engine = useCallback(
    async (engine: InsarL2EngineKind) => {
      if (!canCallProjectApi || !inspection) return;
      try {
        const next = await updateInsarProjectRecipe({
          project_id: inspection.manifest.project_id,
          active_l2_engine: engine,
        });
        setInspection(next);
      } catch {
        // Preserve previous engine on backend rejection.
      }
    },
    [canCallProjectApi, inspection],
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
        setInspection(next);
      } catch {
        // Locked parameter rejections keep state truthful.
      }
    },
    [canCallProjectApi, inspection],
  );

  const handleResetSopDefaults = useCallback(async () => {
    if (!canCallProjectApi || !inspection) return;
    try {
      const next = await updateInsarProjectRecipe({
        project_id: inspection.manifest.project_id,
        param_overrides: {},
      });
      setInspection(next);
    } catch {
      // Preserve previous overrides on failure.
    }
  }, [canCallProjectApi, inspection]);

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

  const handleOpenDir = useCallback((dirPath: string) => {
    if (!isTauriDesktopHost()) return;
    void ifgManifestOpenDir({ dir_path: dirPath }).catch(() => {
      // Best-effort OS reveal
    });
  }, []);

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

  const linkedStack = useMemo(() => {
    const mid = inspection?.manifest.linked_manifest_id;
    if (mid) {
      const matched = availableStacks.find((st) => st.stack_id === mid);
      if (matched) return matched;
    }
    return availableStacks[0] ?? null;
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

  const canRunCurrentPipeline =
    Boolean(inspection) &&
    inspection?.manifest.active_l2_engine !== "rust_local" &&
    inspection?.recipe.engine_support_state === "executable" &&
    mintpyReady;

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
        onRequestCreateProject={() => setCreateDialogOpen(true)}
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
        onRunPipeline={() => onSwitchToClassicStep("04")}
        onCancelPipeline={() => onSwitchToClassicStep("04")}
        canRunPipeline={canRunCurrentPipeline}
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
            compareMode={compareMode}
            runs={inspection?.manifest.runs ?? []}
            selectedCompareRunIds={selectedCompareRunIds}
            scenes={scenes}
            pairingNetwork={pairingNetwork}
            linkedStack={linkedStack}
            jobsPanelNode={jobsPanelNode}
            modeQuality={modeQuality}
            hasResults={hasResults}
            resultMeta={resultMeta}
            logs={logsTail}
            logsByStep={logsByStep}
            workspaceDir={workspaceDir}
            onOpenClassicStep={(step) => onSwitchToClassicStep(step)}
            onInterpretResults={onInterpretResults}
          />
        </div>
      </div>
    </div>
  );
}
