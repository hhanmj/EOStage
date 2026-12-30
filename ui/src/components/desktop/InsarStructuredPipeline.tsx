import {
  AlertTriangle,
  CheckCircle2,
  Circle,
  Clock,
  Loader2,
  Minus,
  Play,
  Square,
  XCircle,
} from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { SpSelect } from "@/components/ui/SpSelect";
import { formatPipelineDuration } from "@/lib/insarPipelineFormatting";
import type {
  InsarL2EngineKind,
  InsarSopRecipe,
  StageQcReport,
  StageQcStatus,
} from "@/shell/api/insarProject";

const NODE_SHORT_LABEL_KEYS: Record<string, MessageKey> = {
  l1_scene_pairing: "panels.insarPipeline.nodeScenePairing",
  l2_hyp3_cloud_jobs: "panels.insarPipeline.shortHyp3Jobs",
  l1_pair_select: "panels.insarPipeline.shortDinsarPairSelect",
  l2_hyp3_single_pair: "panels.insarPipeline.shortDinsarSinglePair",
  l3_dinsar_map_qc: "panels.insarPipeline.shortDinsarMapQc",
  l1_external_import: "panels.insarPipeline.shortExternalImport",
  l2_stack_prepare: "panels.hyp3.pipelineShortWorkspacePrepare",
  l1_rslc_select: "panels.insarWorkbench.burstShortRslcSelect",
  l1_dem_orbit: "panels.insarWorkbench.burstShortDemOrbit",
  l2_local_coreg_ifg: "panels.insarWorkbench.burstShortCoregIfg",
  l2_local_unwrap: "panels.insarWorkbench.burstShortUnwrap",
  l3_dinsar_geocode_qc: "panels.insarWorkbench.burstShortGeocodeQc",
  l1_rslc_pool: "panels.insarWorkbench.sbasShortRslcPool",
  l1_baseline_plan: "panels.insarWorkbench.sbasShortBaselinePlan",
  l2_local_ifg_stack: "panels.insarWorkbench.sbasShortIfgStack",
  load_data: "panels.hyp3.pipelineShortLoadData",
  modify_network: "panels.hyp3.pipelineShortModifyNetwork",
  reference_point: "panels.hyp3.pipelineShortReferencePoint",
  correct_unwrap_error: "panels.hyp3.pipelineShortUnwrapError",
  invert_network: "panels.hyp3.pipelineShortInvertNetwork",
  correct_troposphere: "panels.hyp3.pipelineShortCorrectTroposphere",
  post_process: "panels.hyp3.pipelineShortPostProcess",
};

export interface InsarStructuredPipelineProps {
  recipe: InsarSopRecipe | null;
  activeL2Engine: InsarL2EngineKind | null;
  onSelectL2Engine: (engine: InsarL2EngineKind) => void;
  qcReports: readonly StageQcReport[];
  staleNodeIds: ReadonlySet<string>;
  selectedNodeId: string | null;
  onSelectNode: (nodeId: string) => void;
  runningPipeline: boolean;
  onRunPipeline: () => void;
  onCancelPipeline: () => void;
  canRunPipeline: boolean;
  canCancelPipeline?: boolean;
  hideRunPipelineButton?: boolean;
  totalOverridesCount?: number;
}

function statusLabelKey(
  status: StageQcStatus,
  isStale: boolean,
  isExternalLinked = false,
): MessageKey {
  if (isStale) return "panels.insarWorkbench.staleBadge";
  if (isExternalLinked && (status === "cached" || status === "pass")) {
    return "panels.insarPipeline.statusExternalCompleted";
  }
  switch (status) {
    case "pass":
      return "panels.insarPipeline.statusPass";
    case "warn":
      return "panels.insarPipeline.statusWarn";
    case "block":
      return "panels.insarPipeline.statusBlock";
    case "cached":
      return "panels.insarPipeline.statusCached";
    case "skipped":
      return "panels.insarPipeline.statusSkipped";
    case "running":
      return "panels.insarPipeline.statusRunning";
    case "planned":
      return "panels.insarPipeline.statusPlanned";
    default:
      return "panels.insarPipeline.statusPending";
  }
}

function renderNodeIcon(status: StageQcStatus, isStale: boolean) {
  const cls = "h-3.5 w-3.5 shrink-0";
  if (isStale) return <Clock className={cn(cls, "text-sp-warning-text")} strokeWidth={2} />;
  switch (status) {
    case "pass":
    case "cached":
      return <CheckCircle2 className={cn(cls, "text-sp-success-text")} strokeWidth={1.75} />;
    case "warn":
      return <AlertTriangle className={cn(cls, "text-sp-warning-text")} strokeWidth={1.75} />;
    case "block":
      return <XCircle className={cn(cls, "text-sp-danger-text")} strokeWidth={1.75} />;
    case "running":
      return <Loader2 className={cn(cls, "text-sp-accent animate-spin")} strokeWidth={1.75} />;
    case "skipped":
      return <Minus className={cn(cls, "text-sp-text-muted")} strokeWidth={1.75} />;
    default:
      return <Circle className={cn(cls, "text-sp-text-muted/70")} strokeWidth={1.75} />;
  }
}

function formatNodeDuration(status: StageQcStatus, durationMs: number | null | undefined): string | null {
  if (status === "planned") return null;
  if (status === "skipped" && (!durationMs || durationMs <= 0)) return null;
  if (typeof durationMs !== "number" || !Number.isFinite(durationMs) || durationMs <= 0) return null;
  return formatPipelineDuration(durationMs);
}

/**
 * Controlled L1 -> L2 -> L3 flat segmented pipeline strip.
 * Zero nested bordered white boxes; uses container queries so node titles
 * never collide or truncate durations across desktop and 920px viewports.
 */
export function InsarStructuredPipeline({
  recipe,
  activeL2Engine,
  onSelectL2Engine,
  qcReports,
  staleNodeIds,
  selectedNodeId,
  onSelectNode,
  runningPipeline,
  onRunPipeline,
  onCancelPipeline,
  canRunPipeline,
  canCancelPipeline = true,
  hideRunPipelineButton = false,
  totalOverridesCount = 0,
}: InsarStructuredPipelineProps) {
  const { t } = useI18n();

  if (!recipe) {
    return null;
  }

  const qcByNodeId = new Map<string, StageQcReport>();
  for (const report of qcReports) {
    qcByNodeId.set(report.node_id, report);
  }

  const isLocalRustExecutable =
    recipe.recipe_id === "sop_01_local_dinsar" || recipe.recipe_id === "sop_02_local_sbas";
  const isPlannedEngine =
    recipe.engine_support_state === "planned_l2" ||
    (activeL2Engine === "rust_local" && !isLocalRustExecutable);
  const hasStaleNodes = staleNodeIds.size > 0;
  const blockedCount = qcReports.filter((r) => r.status === "block").length;
  const warnCount = qcReports.filter((r) => r.status === "warn").length;

  const engineOptions = recipe.allowed_l2_engines.map((opt) => ({
    value: opt.engine,
    label:
      opt.support_state === "planned_l2"
        ? `${t(opt.label_key as MessageKey)} · ${t("panels.insarPipeline.statusPlanned")}`
        : t(opt.label_key as MessageKey),
  }));

  const overallQcStatus: StageQcStatus = isPlannedEngine
    ? "planned"
    : blockedCount > 0
      ? "block"
      : warnCount > 0
        ? "warn"
        : qcReports.some((r) => r.status === "running")
          ? "running"
          : qcReports.some((r) => r.status === "pass" || r.status === "cached")
            ? "pass"
            : "pending";

  return (
    <section
      data-testid="insar-structured-pipeline"
      className="shrink-0 border-b border-sp-line bg-sp-canvas px-4 pt-2 pb-0 @container"
    >
      {/* Top 28px Micro-Bar: Layer Zones + Inline L2 Engine Selector + Run Status */}
      <div className="mb-1.5 flex flex-wrap items-center justify-between gap-2 text-xs">
        <div className="flex flex-wrap items-center gap-3 min-w-0">
          <span className="font-medium text-sp-text-muted whitespace-nowrap">
            {t("panels.insarWorkbench.zoneL1")}
          </span>
          <span className="text-sp-divider" aria-hidden="true">
            ·
          </span>
          <div className="flex items-center gap-1.5 min-w-0">
            <span className="font-medium text-sp-text-muted whitespace-nowrap">
              {t("panels.insarWorkbench.zoneL2")}
            </span>
            <div className="min-w-[232px] max-w-full shrink-0">
              <SpSelect
                data-testid="insar-l2-engine-select"
                value={activeL2Engine ?? recipe.default_l2_engine}
                options={engineOptions}
                onChange={(val) => onSelectL2Engine(val as InsarL2EngineKind)}
              />
            </div>
          </div>
          <span className="text-sp-divider" aria-hidden="true">
            ·
          </span>
          <span className="font-medium text-sp-text-muted whitespace-nowrap">
            {t("panels.insarWorkbench.zoneL3")}
          </span>
        </div>

        <div className="flex items-center gap-2 shrink-0">
          {totalOverridesCount > 0 && !isPlannedEngine && (
            <span
              data-testid="insar-pipeline-overrides-badge"
              className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-warning-bg px-2 py-0.5 text-xs font-medium text-sp-warning-text tabular-nums whitespace-nowrap"
            >
              <span className="h-1.5 w-1.5 rounded-full bg-sp-warning-text" aria-hidden="true" />
              {t("panels.insarWorkbench.projectOverridesBadge", {
                count: String(totalOverridesCount),
              })}
            </span>
          )}

          <span
            data-testid="insar-pipeline-overall-qc"
            data-status={overallQcStatus}
            className={cn(
              "inline-flex items-center gap-1 rounded-sp-sm px-2 py-0.5 text-xs font-medium tabular-nums whitespace-nowrap",
              overallQcStatus === "block"
                ? "bg-sp-danger-bg text-sp-danger-text"
                : overallQcStatus === "warn"
                  ? "bg-sp-warning-bg text-sp-warning-text"
                  : overallQcStatus === "pass"
                    ? "bg-sp-success-bg text-sp-success-text"
                    : "bg-sp-card text-sp-text-muted",
            )}
          >
            <span>{t("panels.insarWorkbench.overallQcPrefix")}:</span>
            <span>{t(statusLabelKey(overallQcStatus, false))}</span>
          </span>

          {runningPipeline ? (
            canCancelPipeline ? (
              <button
                type="button"
                data-testid="insar-pipeline-quick-cancel-btn"
                onClick={onCancelPipeline}
                className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap"
              >
                <Square className="h-3 w-3 shrink-0" strokeWidth={1.75} />
                <span>{t("panels.insarWorkbench.cancelRunBtn")}</span>
              </button>
            ) : (
              <button
                type="button"
                data-testid="insar-pipeline-running-status"
                disabled
                aria-busy="true"
                className="eo-settings-btn-secondary h-7 px-2.5 text-xs whitespace-nowrap opacity-75 cursor-not-allowed"
              >
                <Loader2 className="h-3 w-3 shrink-0 animate-spin" strokeWidth={1.75} />
                <span>{`${t("panels.insarPipeline.statusRunning")}…`}</span>
              </button>
            )
          ) : !hideRunPipelineButton ? (
            <button
              type="button"
              data-testid="insar-pipeline-quick-run-btn"
              disabled={!canRunPipeline || isPlannedEngine}
              onClick={onRunPipeline}
              className="eo-settings-btn-primary h-7 px-2.5 text-xs whitespace-nowrap disabled:opacity-45 dark:disabled:bg-white/10 dark:disabled:text-white/40"
            >
              <Play className="h-3 w-3 shrink-0" strokeWidth={1.75} />
              <span>
                {hasStaleNodes
                  ? t("panels.insarWorkbench.runStaleBtn")
                  : t("panels.insarWorkbench.runPipelineBtn")}
              </span>
            </button>
          ) : null}
        </div>
      </div>

      {/* Flat Segmented Node Rail (Row 1: icon + name ONLY; Row 2: status + right-aligned duration) */}
      <div
        role="tablist"
        aria-label={t(recipe.label_key as MessageKey)}
        className={cn(
          "flex overflow-x-auto pb-0.5 @[700px]:grid @[700px]:grid-cols-5 @[1060px]:flex @[1060px]:items-stretch -mx-4 px-4",
          isPlannedEngine ? "gap-1.5 py-1.5" : "divide-x divide-sp-divider/60",
        )}
      >
        {recipe.nodes.map((node) => {
          const report = qcByNodeId.get(node.node_id);
          const rawStatus: StageQcStatus = report?.status ?? (isPlannedEngine ? "planned" : "pending");
          const isExternalLinked = Boolean(report?.metrics?.external_linked);
          const isStale = !isPlannedEngine && (staleNodeIds.has(node.node_id) || Boolean(report?.stale_due_to_override));
          const isSelected = selectedNodeId === node.node_id;
          const isDashedPlanned = rawStatus === "planned";
          const isMuted = rawStatus === "skipped" || isDashedPlanned;
          const durationText = formatNodeDuration(rawStatus, report?.duration_ms);

          return (
            <button
              key={node.node_id}
              type="button"
              role="tab"
              aria-selected={isSelected}
              data-testid={`insar-pipeline-node-${node.node_id}`}
              data-layer={node.layer}
              data-status={rawStatus}
              data-stale={isStale ? "true" : "false"}
              title={t(node.label_key as MessageKey)}
              onClick={() => onSelectNode(node.node_id)}
              className={cn(
                "group flex-1 min-w-[96px] px-2 py-2 text-left transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-sp-text/30",
                isDashedPlanned
                  ? cn(
                      "rounded-sp-sm border border-dashed",
                      isSelected
                        ? "border-sp-accent-fill bg-sp-selected/60"
                        : "border-sp-text-muted/45 bg-sp-card/40 hover:bg-sp-hover",
                    )
                  : cn(
                      "border-b-2",
                      isSelected
                        ? "border-b-sp-accent-fill bg-sp-selected/70"
                        : rawStatus === "running"
                          ? "border-b-sp-accent bg-sp-selected/40"
                          : rawStatus === "block"
                            ? "border-b-sp-danger-text bg-sp-danger-bg/40"
                            : isStale
                              ? "border-b-sp-warning-text bg-sp-warning-bg/25"
                              : "border-b-transparent hover:bg-sp-hover",
                    ),
                isMuted && !isSelected && "opacity-70",
              )}
            >
              {/* Row 1: Icon + concise localized node name ONLY */}
              <div className="flex items-center gap-1.5 min-w-0">
                {renderNodeIcon(rawStatus, isStale)}
                <span className="text-xs font-semibold text-sp-text truncate">
                  {t(NODE_SHORT_LABEL_KEYS[node.node_id] ?? (node.label_key as MessageKey))}
                </span>
              </div>

              {/* Row 2: Status caption + right-aligned tabular-nums duration */}
              <div className="mt-0.5 flex items-center justify-between gap-1 text-xs min-w-0">
                <span
                  className={cn(
                    "truncate",
                    isStale
                      ? "text-sp-warning-text font-medium"
                      : rawStatus === "block"
                        ? "text-sp-danger-text font-medium"
                        : rawStatus === "pass" || rawStatus === "cached"
                          ? "text-sp-success-text"
                          : "text-sp-text-muted",
                  )}
                >
                  {t(statusLabelKey(rawStatus, isStale, isExternalLinked))}
                </span>
                {durationText && (
                  <span className="font-mono text-xs tabular-nums text-sp-text-muted shrink-0">
                    {durationText}
                  </span>
                )}
              </div>
            </button>
          );
        })}
      </div>
    </section>
  );
}
