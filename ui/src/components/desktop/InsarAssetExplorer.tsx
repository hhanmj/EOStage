import { useState } from "react";
import {
  Check,
  ChevronDown,
  ChevronRight,
  FolderOpen,
  FolderPlus,
  GitCompare,
  Layers,
  X,
} from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { pickDirectory, isTauriDesktopHost } from "@/lib/bridge";
import { ModalOverlay } from "@/components/ui/ModalOverlay";
import { SpSelect } from "@/components/ui/SpSelect";
import { sopRecipeSortOrder, sopRecipeTierKey } from "./InsarWorkbenchTopbar";
import type { IfgStackSummary } from "@/shell/api/ifgManifest";
import { resolveRemoteEngineKind } from "@/shell/api/remoteCompute";
import type {
  InsarAssetBucket,
  InsarAssetNode,
  InsarProjectCreateRequest,
  InsarProjectManifest,
  InsarSopRecipe,
  InsarSopRecipeId,
  ProjectAssetTreeSnapshot,
} from "@/shell/api/insarProject";

export interface InsarAssetExplorerProps {
  open: boolean;
  onClose: () => void;
  manifest: InsarProjectManifest | null;
  assets: ProjectAssetTreeSnapshot | null;
  availableRecipes: readonly InsarSopRecipe[];
  availableStacks: readonly IfgStackSummary[];
  selectedAssetId: string | null;
  onSelectAsset: (asset: InsarAssetNode) => void;
  compareMode: boolean;
  onToggleCompareMode: () => void;
  selectedCompareRunIds: readonly string[];
  onToggleCompareRunId: (runId: string) => void;
  onOpenProjectDir: (dirPath: string) => void;
  onCreateProject: (request: InsarProjectCreateRequest) => Promise<void>;
  onAdoptProject: (rootDir: string) => Promise<void>;
  createDialogOpen: boolean;
  onSetCreateDialogOpen: (open: boolean) => void;
  creatingProject?: boolean;
  createProjectError?: string | null;
}

const BUCKET_LABEL_KEYS: Record<string, MessageKey> = {
  "01_inputs": "panels.insarProject.bucketInputs",
  "02_rslc_pool": "panels.insarProject.bucketRslcPool",
  "03_ifg_stacks": "panels.insarProject.bucketIfgStacks",
  "04_inversion_runs": "panels.insarProject.bucketInversionRuns",
};

function middleTruncateFilename(name: string, maxLen = 24): string {
  if (name.length <= maxLen) return name;
  const suffixMatch = /(_3857\.png|\.wgs84\.tif|_wgs84\.tif|\.[a-zA-Z0-9]{1,5})$/.exec(name);
  const tailLen = suffixMatch ? Math.min(Math.max(suffixMatch[1].length + 4, 8), 12) : 8;
  const headLen = Math.max(6, maxLen - tailLen - 1);
  if (headLen + tailLen + 1 >= name.length) return name;
  return `${name.slice(0, headLen)}\u2026${name.slice(name.length - tailLen)}`;
}

const REMOTE_ENGINE_SHORT_LABELS: Record<string, string> = {
  isce2_tops_stack: "ISCE2 TOPS",
  isce2_alos_stack: "ISCE2 ALOS",
  gamma_commercial: "GAMMA",
  isce3_compass_nisar: "ISCE3",
  opera_dolphin: "OPERA Dolphin",
};

const REMOTE_ENGINE_PREFIXES: readonly string[] = [
  "isce2_tops_stack",
  "isce2_alos_stack",
  "gamma_commercial",
  "isce3_compass_nisar",
  "opera_dolphin",
  "isce2_alos",
  "isce2",
  "isce3",
  "gamma",
  "dolphin",
];

function formatAssetMetadataHint(
  hint: string,
  t: ReturnType<typeof useI18n>["t"],
): string | null {
  if (!hint.startsWith("manifest:")) return hint;
  const rawId = hint.slice("manifest:".length).trim();
  if (!rawId) return null;

  const hpcMatch = /^remote_hpc:([^:]+):(.+)$/i.exec(rawId);
  if (hpcMatch) {
    const engineKind = resolveRemoteEngineKind(hpcMatch[1]);
    const engineLabel = engineKind
      ? REMOTE_ENGINE_SHORT_LABELS[engineKind]
      : t("panels.insarWorkbench.engineShortRemoteSshSlurm");
    return `${engineLabel} · ${hpcMatch[2]}`;
  }

  const remoteMatch = /^remote_(.+)$/i.exec(rawId);
  if (remoteMatch) {
    const body = remoteMatch[1];
    const lower = body.toLowerCase();
    for (const prefix of REMOTE_ENGINE_PREFIXES) {
      if (lower === prefix || lower.startsWith(`${prefix}_`) || lower.startsWith(`${prefix}-`) || lower.startsWith(`${prefix}:`)) {
        const engineKind = resolveRemoteEngineKind(prefix);
        const engineLabel = engineKind
          ? REMOTE_ENGINE_SHORT_LABELS[engineKind]
          : t("panels.insarWorkbench.engineShortRemoteSshSlurm");
        const suffix = body.slice(prefix.length).replace(/^[_:-]+/, "").trim();
        return suffix ? `${engineLabel} · ${suffix}` : engineLabel;
      }
    }
    return `${t("panels.insarWorkbench.engineShortRemoteSshSlurm")} · ${body}`;
  }

  return rawId;
}

function localizeAssetDisplay(
  item: InsarAssetNode,
  t: ReturnType<typeof useI18n>["t"],
): { title: string; subtitle: string | null; statusBadge: string | null } {
  const statusMap: Record<string, MessageKey> = {
    completed: "panels.insarProject.runStatusCompleted",
    running: "panels.insarProject.runStatusRunning",
    failed: "panels.insarProject.runStatusFailed",
    cancelled: "panels.insarProject.runStatusCancelled",
    canceled: "panels.insarProject.runStatusCancelled",
  };
  const qcMap: Record<string, MessageKey> = {
    PASS: "panels.insarProject.qualityStatusPass",
    RISK: "panels.insarProject.qualityStatusRisk",
    FAIL: "panels.insarProject.qualityStatusFail",
    WARN: "panels.insarProject.qualityStatusWarn",
  };

  if (item.label === "linked_mintpy_workspace") {
    return {
      title: t("panels.insarProject.linkedWorkspaceLabel"),
      subtitle:
        item.metadata_hint === "linked_reference"
          ? t("panels.insarProject.linkedReferenceHint")
          : item.metadata_hint ?? null,
      statusBadge: null,
    };
  }

  const runMatch = /^(.+?)\s*\[([a-zA-Z_]+)\]$/.exec(item.label);
  if (runMatch && statusMap[runMatch[2].toLowerCase()]) {
    const localizedQc =
      item.metadata_hint && qcMap[item.metadata_hint.toUpperCase()]
        ? t(qcMap[item.metadata_hint.toUpperCase()])
        : item.metadata_hint ?? null;
    return {
      title: runMatch[1],
      subtitle: localizedQc,
      statusBadge: t(statusMap[runMatch[2].toLowerCase()]),
    };
  }

  const localizedHint =
    item.metadata_hint === "linked_reference"
      ? t("panels.insarProject.linkedReferenceHint")
      : item.metadata_hint && qcMap[item.metadata_hint.toUpperCase()]
        ? t(qcMap[item.metadata_hint.toUpperCase()])
        : item.metadata_hint
          ? formatAssetMetadataHint(item.metadata_hint, t)
          : null;

  if (
    (item.bucket === "02_rslc_pool" || item.bucket === "03_ifg_stacks") &&
    item.label.includes("/")
  ) {
    const slashIdx = item.label.lastIndexOf("/");
    const parent = item.label.slice(0, slashIdx);
    const basename = item.label.slice(slashIdx + 1);
    if (parent && basename) {
      const multiSwMatch =
        /^(\d{8})_(\d{8})_(?:(?:VV|VH|HH|HV)_)?((?:IW[123])(?:_IW[123]){1,2})_sw[23](?:_[0-9a-f]{8})?$/i.exec(
          parent,
        );
      const pairMatch = /^(\d{8})_(\d{8})_(IW[123]|EW[1-5])(?:_.*)?$/i.exec(parent);
      const compactMultiSw = multiSwMatch
        ? (() => {
            const parts = multiSwMatch[3].toUpperCase().split("_");
            if (parts.length === 3 && parts[0] === "IW1" && parts[1] === "IW2" && parts[2] === "IW3") {
              return "IW1/2/3";
            }
            return parts.join("+");
          })()
        : null;
      const compactParent = multiSwMatch && compactMultiSw
        ? `${multiSwMatch[1]}→${multiSwMatch[2]} · ${compactMultiSw}`
        : pairMatch
          ? `${pairMatch[1]}→${pairMatch[2]} · ${pairMatch[3].toUpperCase()}`
          : parent;
      return {
        title: middleTruncateFilename(basename, 24),
        subtitle: compactParent,
        statusBadge: null,
      };
    }
  }

  return { title: item.label, subtitle: localizedHint, statusBadge: null };
}

function bucketEmptyLabel(bucket: InsarAssetBucket, t: ReturnType<typeof useI18n>["t"]): string {
  switch (bucket.empty_reason) {
    case "no_local_rslc":
      return t("panels.insarWorkbench.emptyRslcPlannedHint");
    case "no_inputs":
      return t("panels.insarProject.emptyNoInputs");
    case "no_ifg_stacks":
      return t("panels.insarProject.emptyNoIfgStacks");
    case "no_inversion_runs":
      return t("panels.insarProject.emptyNoInversionRuns");
    default:
      return t("panels.insarWorkbench.emptyBucketHint");
  }
}

export function InsarAssetExplorer({
  open,
  onClose,
  manifest,
  assets,
  availableRecipes,
  availableStacks,
  selectedAssetId,
  onSelectAsset,
  compareMode,
  onToggleCompareMode,
  selectedCompareRunIds,
  onToggleCompareRunId,
  onOpenProjectDir,
  onCreateProject,
  onAdoptProject,
  createDialogOpen,
  onSetCreateDialogOpen,
  creatingProject = false,
  createProjectError = null,
}: InsarAssetExplorerProps) {
  const { t } = useI18n();
  const [collapsedBuckets, setCollapsedBuckets] = useState<Record<string, boolean>>({});
  const [dialogMode, setDialogMode] = useState<"create" | "adopt">("create");
  const [draftName, setDraftName] = useState("");
  const [draftRootDir, setDraftRootDir] = useState("");
  const [draftRecipeId, setDraftRecipeId] = useState<InsarSopRecipeId>("sop_03_hyp3_mintpy_sbas");
  const [draftManifestId, setDraftManifestId] = useState<string>("");
  const [draftMintpyWs, setDraftMintpyWs] = useState<string>("");

  const toggleBucket = (key: string) => {
    setCollapsedBuckets((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  const handlePickRootDir = async () => {
    if (!isTauriDesktopHost()) return;
    try {
      const picked = await pickDirectory();
      if (picked.ok && picked.path) setDraftRootDir(picked.path);
    } catch {
      // User cancelled or picker unavailable
    }
  };

  const handlePickWorkspaceDir = async () => {
    if (!isTauriDesktopHost()) return;
    try {
      const picked = await pickDirectory();
      if (picked.ok && picked.path) setDraftMintpyWs(picked.path);
    } catch {
      // User cancelled or picker unavailable
    }
  };

  const handleSubmitCreate = async (event: React.FormEvent) => {
    event.preventDefault();
    const trimmedRoot = draftRootDir.trim();
    if (!trimmedRoot) return;
    if (dialogMode === "adopt") {
      await onAdoptProject(trimmedRoot);
      return;
    }
    const trimmedName = draftName.trim();
    if (!trimmedName) return;
    await onCreateProject({
      name: trimmedName,
      root_dir: trimmedRoot,
      active_recipe_id: draftRecipeId,
      linked_manifest_id: draftManifestId.trim() || null,
      linked_mintpy_workspace_dir: draftMintpyWs.trim() || null,
    });
  };

  const FALLBACK_SOP_OPTIONS: ReadonlyArray<{ value: InsarSopRecipeId; labelKey: MessageKey }> = [
    { value: "sop_05_hyp3_dinsar", labelKey: "panels.insarSop.sop05Label" },
    { value: "sop_01_local_dinsar", labelKey: "panels.insarSop.sop01Label" },
    { value: "sop_02_local_sbas", labelKey: "panels.insarSop.sop02Label" },
    { value: "sop_03_hyp3_mintpy_sbas", labelKey: "panels.insarSop.sop03Label" },
    { value: "sop_04_external_timeseries", labelKey: "panels.insarSop.sop04Label" },
  ];

  const recipeSelectOptions = (
    availableRecipes.length > 0
      ? availableRecipes.map((r) => ({
          value: r.recipe_id,
          label: t(r.label_key as MessageKey),
          description: t(sopRecipeTierKey(r.recipe_id)),
        }))
      : FALLBACK_SOP_OPTIONS.map((opt) => ({
          value: opt.value,
          label: t(opt.labelKey),
          description: t(sopRecipeTierKey(opt.value)),
        }))
  ).sort((a, b) => sopRecipeSortOrder(a.value) - sopRecipeSortOrder(b.value));

  const manifestSelectOptions = [
    { value: "", label: t("panels.insarWorkbench.projectLinkNone") },
    ...availableStacks.map((st) => ({
      value: st.stack_id,
      label: `${st.name} (${st.ready_product_count})`,
    })),
  ];

  const treeContent = (
    <aside
      data-testid="insar-asset-explorer"
      aria-label={t("panels.insarWorkbench.assetExplorerTitle")}
      className="w-[232px] shrink-0 h-full border-r border-sp-line bg-sp-card flex flex-col min-h-0"
    >
      <div className="h-9 shrink-0 border-b border-sp-divider px-3 flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 min-w-0">
          <Layers className="h-3.5 w-3.5 text-sp-text-secondary shrink-0" strokeWidth={1.75} />
          <span className="text-xs font-semibold text-sp-text truncate">
            {t("panels.insarWorkbench.assetExplorerTitle")}
          </span>
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label={t("panels.insarWorkbench.assetExplorerToggle")}
          className="h-6 w-6 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer xl:hidden"
        >
          <X className="h-3.5 w-3.5" strokeWidth={1.75} />
        </button>
      </div>

      <div className="flex-1 min-h-0 overflow-y-auto px-2 py-2 space-y-2">
        {!assets ? (
          <div className="px-2 py-4 space-y-2 text-xs text-sp-text-muted">
            <p className="font-medium text-sp-text-secondary">
              {t("panels.insarWorkbench.noProjectBannerTitle")}
            </p>
            <p className="leading-relaxed">
              {t("panels.insarWorkbench.noProjectBannerDesc")}
            </p>
          </div>
        ) : (
          assets.buckets.map((bucket) => {
            const isCollapsed = Boolean(collapsedBuckets[bucket.bucket_key]);
            const isRunsBucket = bucket.bucket_key === "04_inversion_runs";
            const runItemsCount = bucket.items.filter((it) => Boolean(it.run_id)).length;
            return (
              <section
                key={bucket.bucket_key}
                data-testid={`insar-asset-bucket-${bucket.bucket_key}`}
                className="space-y-1"
              >
                <div className="flex items-center justify-between gap-1 px-1">
                  <button
                    type="button"
                    onClick={() => toggleBucket(bucket.bucket_key)}
                    aria-expanded={!isCollapsed}
                    className="flex items-center gap-1 min-w-0 flex-1 py-1 text-left text-xs font-semibold text-sp-text-secondary hover:text-sp-text cursor-pointer"
                  >
                    {isCollapsed ? (
                      <ChevronRight className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                    ) : (
                      <ChevronDown className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                    )}
                    <span className="truncate">
                      {t(BUCKET_LABEL_KEYS[bucket.bucket_key] ?? "panels.insarProject.bucketInputs")}
                    </span>
                  </button>
                  <span
                    data-testid={`insar-asset-bucket-count-${bucket.bucket_key}`}
                    className="font-mono text-xs tabular-nums text-sp-text-muted shrink-0 px-1"
                  >
                    {bucket.items.length}
                  </span>
                </div>

                {isRunsBucket && runItemsCount >= 2 && !isCollapsed && (
                  <div className="px-2 pb-1 flex items-center justify-between gap-1">
                    <button
                      type="button"
                      data-testid="insar-compare-runs-toggle"
                      aria-pressed={compareMode}
                      onClick={onToggleCompareMode}
                      className={cn(
                        "inline-flex items-center gap-1 rounded-sp-sm border px-2 py-0.5 text-xs font-medium cursor-pointer transition-colors",
                        compareMode
                          ? "border-sp-accent-fill bg-sp-selected text-sp-text"
                          : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text",
                      )}
                    >
                      <GitCompare className="h-3 w-3 shrink-0" strokeWidth={1.75} />
                      <span>
                        {compareMode
                          ? t("panels.insarWorkbench.compareRunsDone")
                          : t("panels.insarWorkbench.compareRunsToggle")}
                      </span>
                    </button>
                    {compareMode && (
                      <span className="font-mono text-xs tabular-nums text-sp-text-muted">
                        {selectedCompareRunIds.length}/2
                      </span>
                    )}
                  </div>
                )}

                {!isCollapsed && (
                  <div className="space-y-0.5 pl-2">
                    {bucket.items.length === 0 ? (
                      <p
                        data-testid={`insar-asset-empty-${bucket.bucket_key}`}
                        className="px-2 py-1 text-xs text-sp-text-muted"
                      >
                        {bucketEmptyLabel(bucket, t)}
                      </p>
                    ) : (
                      bucket.items.map((item) => {
                        const isSelected = selectedAssetId === item.asset_id;
                        const runId = item.run_id ?? null;
                        const isChecked =
                          runId !== null && selectedCompareRunIds.includes(runId);
                        const checkDisabled =
                          !isChecked && selectedCompareRunIds.length >= 2;
                        return (
                          <div
                            key={item.asset_id}
                            className="flex items-center gap-1 min-w-0"
                          >
                            {compareMode && isRunsBucket && runId && (
                              <button
                                type="button"
                                role="checkbox"
                                aria-checked={isChecked}
                                aria-label={item.label}
                                data-testid={`insar-compare-run-checkbox-${runId}`}
                                disabled={checkDisabled}
                                onClick={() => onToggleCompareRunId(runId)}
                                className={cn(
                                  "h-4 w-4 shrink-0 rounded-sp-sm border inline-flex items-center justify-center cursor-pointer disabled:opacity-40",
                                  isChecked
                                    ? "border-sp-accent-fill bg-sp-accent-fill text-sp-surface"
                                    : "border-sp-line bg-sp-surface",
                                )}
                              >
                                {isChecked && <Check className="h-3 w-3" strokeWidth={2.5} />}
                              </button>
                            )}
                            <button
                              type="button"
                              data-testid={`insar-asset-item-${item.asset_id}`}
                              onClick={() => onSelectAsset(item)}
                              title={
                                (item.bucket === "02_rslc_pool" || item.bucket === "03_ifg_stacks") &&
                                item.label.includes("/")
                                  ? item.label
                                  : item.abs_path || item.label
                              }
                              className={cn(
                                "flex-1 min-w-0 rounded-sp-sm px-2 py-1 text-left text-xs transition-colors cursor-pointer",
                                isSelected
                                  ? "bg-sp-selected font-semibold text-sp-text"
                                  : "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                                !item.exists_on_disk && "opacity-60",
                              )}
                            >
                              {(() => {
                                const display = localizeAssetDisplay(item, t);
                                return (
                                  <>
                                    <div className="flex items-center justify-between gap-1.5 min-w-0">
                                      <span className="truncate min-w-0">{display.title}</span>
                                      {display.statusBadge && (
                                        <span className="rounded-sp-sm bg-sp-surface border border-sp-line px-1.5 py-0 text-xs font-normal text-sp-text-secondary shrink-0 whitespace-nowrap">
                                          {display.statusBadge}
                                        </span>
                                      )}
                                    </div>
                                    {display.subtitle && (
                                      <div className="truncate text-xs text-sp-text-muted">
                                        {display.subtitle}
                                      </div>
                                    )}
                                  </>
                                );
                              })()}
                            </button>
                          </div>
                        );
                      })
                    )}
                  </div>
                )}
              </section>
            );
          })
        )}
      </div>

      <footer className="shrink-0 border-t border-sp-divider p-2 flex items-center gap-1.5">
        <button
          type="button"
          data-testid="insar-project-create-btn"
          onClick={() => onSetCreateDialogOpen(true)}
          className={cn(
            manifest ? "eo-settings-btn-primary" : "eo-settings-btn-secondary",
            "h-7 flex-1 min-w-0 px-2 text-xs whitespace-nowrap",
          )}
        >
          <FolderPlus className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
          <span className="truncate">{t("panels.insarWorkbench.createAdoptProject")}</span>
        </button>
        <button
          type="button"
          data-testid="insar-project-open-dir-btn"
          disabled={!manifest?.root_dir}
          onClick={() => {
            if (manifest?.root_dir) onOpenProjectDir(manifest.root_dir);
          }}
          title={t("panels.insarWorkbench.openFolder")}
          aria-label={t("panels.insarWorkbench.openFolder")}
          className="eo-settings-btn-secondary h-7 w-7 !px-0 shrink-0 disabled:opacity-45"
        >
          <FolderOpen className="h-3.5 w-3.5" strokeWidth={1.75} />
        </button>
      </footer>
    </aside>
  );

  return (
    <>
      {open && (
        <>
          <div
            data-testid="insar-asset-explorer-overlay"
            className="absolute inset-y-0 left-0 z-30 flex h-full shrink-0 shadow-lg min-[1180px]:relative min-[1180px]:inset-auto min-[1180px]:z-auto min-[1180px]:shadow-none"
          >
            {treeContent}
          </div>
          <button
            type="button"
            aria-label={t("panels.insarWorkbench.assetExplorerToggle")}
            onClick={onClose}
            className="min-[1180px]:hidden absolute inset-0 z-20 bg-black/30 cursor-pointer"
          />
        </>
      )}

      {createDialogOpen && (
        <ModalOverlay
          onClose={() => onSetCreateDialogOpen(false)}
          closeOnBackdropClick={false}
          aria-label={t("panels.insarWorkbench.createAdoptProject")}
        >
          <form
            data-testid="insar-project-create-dialog"
            onSubmit={(e) => void handleSubmitCreate(e)}
            className="w-[min(460px,92vw)] rounded-sp-modal border border-sp-line bg-sp-surface p-5 space-y-4 shadow-sp-modal"
          >
            <div className="flex items-center justify-between gap-2">
              <h2 className="text-sm font-semibold text-sp-text">
                {t("panels.insarWorkbench.createAdoptProject")}
              </h2>
              <button
                type="button"
                onClick={() => onSetCreateDialogOpen(false)}
                aria-label={t("panels.insarWorkbench.cancelBtn")}
                className="h-7 w-7 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer"
              >
                <X className="h-4 w-4" strokeWidth={1.75} />
              </button>
            </div>

            <div
              role="tablist"
              className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card p-0.5 text-xs"
            >
              <button
                type="button"
                role="tab"
                data-testid="insar-project-mode-create-tab"
                aria-selected={dialogMode === "create"}
                onClick={() => setDialogMode("create")}
                className={cn(
                  "h-6 rounded-sp-sm px-2.5 font-medium cursor-pointer",
                  dialogMode === "create"
                    ? "bg-sp-surface text-sp-text"
                    : "text-sp-text-secondary hover:text-sp-text",
                )}
              >
                {t("panels.insarWorkbench.createTabNew")}
              </button>
              <button
                type="button"
                role="tab"
                data-testid="insar-project-mode-adopt-tab"
                aria-selected={dialogMode === "adopt"}
                onClick={() => setDialogMode("adopt")}
                className={cn(
                  "h-6 rounded-sp-sm px-2.5 font-medium cursor-pointer",
                  dialogMode === "adopt"
                    ? "bg-sp-surface text-sp-text"
                    : "text-sp-text-secondary hover:text-sp-text",
                )}
              >
                {t("panels.insarWorkbench.createTabAdopt")}
              </button>
            </div>

            <div className="space-y-3 text-xs">
              {dialogMode === "create" && (
                <label className="block space-y-1">
                  <span className="font-medium text-sp-text-secondary">
                    {t("panels.insarWorkbench.projectNameLabel")}
                  </span>
                  <input
                    type="text"
                    data-testid="insar-project-name-input"
                    value={draftName}
                    onChange={(e) => setDraftName(e.target.value)}
                    placeholder={t("panels.insarWorkbench.projectNamePlaceholder")}
                    required
                    className="eo-settings-input h-8 w-full text-xs"
                  />
                </label>
              )}

              <label className="block space-y-1">
                <span className="font-medium text-sp-text-secondary">
                  {t("panels.insarWorkbench.projectRootLabel")}
                </span>
                <div className="flex items-center gap-2">
                  <input
                    type="text"
                    data-testid="insar-project-root-input"
                    value={draftRootDir}
                    onChange={(e) => setDraftRootDir(e.target.value)}
                    placeholder={t("panels.insarWorkbench.projectRootPlaceholder")}
                    required
                    className="eo-settings-input h-8 flex-1 min-w-0 font-mono text-xs"
                  />
                  <button
                    type="button"
                    onClick={() => void handlePickRootDir()}
                    className="eo-settings-btn-secondary h-8 px-2.5 text-xs shrink-0"
                  >
                    {t("panels.insarWorkbench.browseDirBtn")}
                  </button>
                </div>
              </label>

              {dialogMode === "create" && (
                <>
                  <div className="space-y-1">
                    <span className="block font-medium text-sp-text-secondary">
                      {t("panels.insarWorkbench.initialSopLabel")}
                    </span>
                    <SpSelect
                      data-testid="insar-project-initial-sop-select"
                      value={draftRecipeId}
                      options={recipeSelectOptions}
                      onChange={(val) => setDraftRecipeId(val as InsarSopRecipeId)}
                    />
                  </div>

                  {availableStacks.length > 0 && (
                    <div className="space-y-1">
                      <span className="block font-medium text-sp-text-secondary">
                        {t("panels.insarWorkbench.linkManifestLabel")}
                      </span>
                      <SpSelect
                        data-testid="insar-project-link-manifest-select"
                        value={draftManifestId}
                        options={manifestSelectOptions}
                        onChange={setDraftManifestId}
                      />
                    </div>
                  )}

                  <label className="block space-y-1">
                    <span className="font-medium text-sp-text-secondary">
                      {t("panels.insarWorkbench.linkWorkspaceLabel")}
                    </span>
                    <div className="flex items-center gap-2">
                      <input
                        type="text"
                        data-testid="insar-project-link-ws-input"
                        value={draftMintpyWs}
                        onChange={(e) => setDraftMintpyWs(e.target.value)}
                        placeholder={t("panels.insarWorkbench.projectLinkNone")}
                        className="eo-settings-input h-8 flex-1 min-w-0 font-mono text-xs"
                      />
                      <button
                        type="button"
                        onClick={() => void handlePickWorkspaceDir()}
                        className="eo-settings-btn-secondary h-8 px-2.5 text-xs shrink-0"
                      >
                        {t("panels.insarWorkbench.browseDirBtn")}
                      </button>
                    </div>
                  </label>
                </>
              )}

              {createProjectError && (
                <div
                  role="alert"
                  className="rounded-sp-sm border border-sp-line bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
                >
                  {createProjectError}
                </div>
              )}
            </div>

            <div className="flex items-center justify-end gap-2 pt-1">
              <button
                type="button"
                onClick={() => onSetCreateDialogOpen(false)}
                className="eo-settings-btn-secondary h-8 px-3 text-xs"
              >
                {t("panels.insarWorkbench.cancelBtn")}
              </button>
              <button
                type="submit"
                data-testid="insar-project-create-submit-btn"
                disabled={
                  creatingProject ||
                  !draftRootDir.trim() ||
                  (dialogMode === "create" && !draftName.trim())
                }
                className="eo-settings-btn-primary h-8 px-3 text-xs disabled:opacity-45"
              >
                {dialogMode === "adopt"
                  ? t("panels.insarWorkbench.confirmOpenBtn")
                  : t("panels.insarWorkbench.confirmCreateBtn")}
              </button>
            </div>
          </form>
        </ModalOverlay>
      )}
    </>
  );
}
