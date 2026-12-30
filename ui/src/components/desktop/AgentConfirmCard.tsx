/**
 * AgentConfirmCard.tsx
 * Agent 确认卡独立组件（支持自动执行、超额回落与逐项确认三种呈现模式）
 * 规范：v3-contracts.ts、briefs/w5-2f-permission-ui.md、A1 §3.1.1
 */

import React, { useState, useId, useMemo } from "react";
import { MapPin, Download, FileDown, ChevronRight, RotateCw, ShieldCheck } from "lucide-react";
import { AgentStatusBadge, AgentStatusIcon, resolveAgentStatusPresentation } from "./agent/agentStatusPresentation";
import { cn } from "@/lib/utils";
import type {
  StreamConfirmCardItem,
  StreamProgressCardItem,
} from "../../shell/api/agentStreamLogic";
import type { AgentCardSnapshot } from "../../lib/generated/v3-contracts";
import type { ApplicationTask } from "../../shell/api/types";
import {
  extractLocalFileExportMeta,
  isLocalFileExportSnapshot,
  projectConfirmCard,
  buildConfirmCardTaskModels,
} from "../../shell/api/agentConversationLogic";
import { AgentTaskCard } from "./AgentTaskCard";
import { projectApproval } from "../../shell/api/approvalLogic";
import { truncateMiddle } from "../../shell/api/rowProjection";
import {
  projectOutputDirRow,
  approveOutputDirArg,
  defaultDirOffer,
  validateLocalOutputDir,
} from "../../shell/api/confirmCardOutputDir";
import {
  resolveApprovedOutputDir,
  recallApprovedNisarSubset,
} from "../../shell/api/approvedOutputDirMemory";
import { mappedSourceName } from "../../shell/api/sourceDisplayName";
import { formatByteSize } from "@/lib/formatByteSize";
import { MAP_ASC_COLOR, MAP_DESC_COLOR } from "../WorkbenchMap";
import { useI18n } from "@/i18n";
import { Checkbox } from "@/components/ui/checkbox";
import {
  isSentinel1OrbitApplicable,
  getPreciseOrbitPreference,
  setPreciseOrbitPreference,
} from "@/lib/preciseOrbitPreferences";

interface ConfirmManifestItem {
  id: string;
  title: string;
  date?: string | null;
  orbit?: string | null;
  cloudPct?: number | null;
  sizeBytes?: number | null;
}

function asNonEmptyString(val: unknown): string | null {
  return typeof val === "string" && val.trim().length > 0 ? val.trim() : null;
}

function isSarManifestContext(
  rec: Record<string, unknown>,
  snapshot: Record<string, unknown>
): boolean {
  const sig = [
    asNonEmptyString(rec.product_family),
    asNonEmptyString(rec.dataset),
    asNonEmptyString(rec.platform),
    asNonEmptyString(rec.instrument),
    asNonEmptyString(rec.scene_id),
    asNonEmptyString(rec.item_id),
    asNonEmptyString(rec.title),
    asNonEmptyString(snapshot.resource_id),
    asNonEmptyString(snapshot.source_label),
    asNonEmptyString(snapshot.dataset),
  ]
    .filter(Boolean)
    .join(" ");
  if (!sig) return false;
  if (/sentinel[-_ ]?2|\bs2[a-c]\b|landsat|\blc0[89]\b|\bhls\b|modis|viirs|enmap|swot/i.test(sig)) {
    return false;
  }
  return /sentinel[-_ ]?1|\bs1[a-d]\b|nisar|\bsar\b|alos|palsar|terrasar|radarsat|cosmo/i.test(sig);
}

function extractSnapshotFilterBadges(
  snapshot: Record<string, unknown>,
  t: ReturnType<typeof useI18n>["t"]
): string[] {
  const badges: string[] = [];
  const rawFilters =
    (snapshot.query_filters && typeof snapshot.query_filters === "object"
      ? (snapshot.query_filters as Record<string, unknown>)
      : null) ??
    (snapshot.filters && typeof snapshot.filters === "object"
      ? (snapshot.filters as Record<string, unknown>)
      : null) ??
    (snapshot.range &&
    typeof snapshot.range === "object" &&
    (snapshot.range as Record<string, unknown>).filters &&
    typeof (snapshot.range as Record<string, unknown>).filters === "object"
      ? ((snapshot.range as Record<string, unknown>).filters as Record<string, unknown>)
      : null);
  if (!rawFilters) return badges;

  const cloud =
    typeof rawFilters.cloud_cover_max === "number"
      ? rawFilters.cloud_cover_max
      : typeof rawFilters.max_cloud_cover === "number"
        ? rawFilters.max_cloud_cover
        : typeof rawFilters.cloud_max === "number"
          ? rawFilters.cloud_max
          : null;
  if (cloud !== null && Number.isFinite(cloud)) {
    badges.push(t("agent.confirm.filterCloudMax", { cloud }));
  }

  const productType = asNonEmptyString(rawFilters.product_type);
  if (productType) badges.push(t("agent.confirm.filterProduct", { value: productType }));

  const platformList = Array.isArray(rawFilters.platforms)
    ? rawFilters.platforms.map(asNonEmptyString).filter(Boolean)
    : asNonEmptyString(rawFilters.platform)
      ? [asNonEmptyString(rawFilters.platform)!]
      : [];
  if (platformList.length > 0) {
    badges.push(t("agent.confirm.filterPlatform", { value: platformList.join("/") }));
  }

  const pols = Array.isArray(rawFilters.polarizations)
    ? rawFilters.polarizations.map(asNonEmptyString).filter(Boolean)
    : asNonEmptyString(rawFilters.polarization)
      ? [asNonEmptyString(rawFilters.polarization)!]
      : [];
  if (pols.length > 0) {
    badges.push(t("agent.confirm.filterPolarization", { value: pols.join("+") }));
  }

  const beams = Array.isArray(rawFilters.beam_modes)
    ? rawFilters.beam_modes.map(asNonEmptyString).filter(Boolean)
    : asNonEmptyString(rawFilters.beam_mode)
      ? [asNonEmptyString(rawFilters.beam_mode)!]
      : [];
  if (beams.length > 0) {
    badges.push(t("agent.confirm.filterMode", { value: beams.join("/") }));
  }

  const freq = asNonEmptyString(rawFilters.frequency);
  if (freq) badges.push(t("agent.confirm.filterFrequency", { value: freq }));

  const relOrbit = rawFilters.relative_orbit;
  if (
    (typeof relOrbit === "number" && Number.isFinite(relOrbit)) ||
    (typeof relOrbit === "string" && relOrbit.trim().length > 0)
  ) {
    badges.push(t("agent.confirm.filterRelativeOrbit", { value: String(relOrbit) }));
  }

  const path = rawFilters.path ?? rawFilters.wrs_path;
  const rowVal = rawFilters.row ?? rawFilters.wrs_row;
  if (path !== undefined && path !== null && String(path).trim()) {
    badges.push(
      rowVal !== undefined && rowVal !== null && String(rowVal).trim()
        ? t("agent.confirm.filterSwathPathRow", { path: String(path), row: String(rowVal) })
        : t("agent.confirm.filterSwathPath", { path: String(path) })
    );
  }
  const frame = rawFilters.frame;
  if (frame !== undefined && frame !== null && String(frame).trim()) {
    badges.push(`Frame ${frame}`);
  }
  return badges;
}

function extractManifestItems(
  snapshot: Record<string, unknown>,
  t: ReturnType<typeof useI18n>["t"]
): ConfirmManifestItem[] {
  const rawList = Array.isArray(snapshot.selected_items_preview)
    ? snapshot.selected_items_preview
    : Array.isArray(snapshot.selected_items)
      ? snapshot.selected_items
      : [];
  const items: ConfirmManifestItem[] = [];
  for (let i = 0; i < rawList.length; i++) {
    const entry = rawList[i];
    if (typeof entry === "string" && entry.trim().length > 0) {
      items.push({ id: entry.trim(), title: entry.trim() });
      continue;
    }
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) continue;
    const rec = entry as Record<string, unknown>;
    const id =
      asNonEmptyString(rec.item_id) ??
      asNonEmptyString(rec.scene_id) ??
      asNonEmptyString(rec.id) ??
      `item-${i + 1}`;
    const title =
      asNonEmptyString(rec.title) ??
      asNonEmptyString(rec.scene_id) ??
      asNonEmptyString(rec.item_id) ??
      id;
    const date =
      asNonEmptyString(rec.acquisition_date) ??
      asNonEmptyString(rec.acquisition_time) ??
      asNonEmptyString(rec.datetime) ??
      asNonEmptyString(rec.date);
    const orbit =
      asNonEmptyString(rec.orbit_direction) ??
      (typeof rec.relative_orbit === "number"
        ? isSarManifestContext(rec, snapshot)
          ? `Track ${rec.relative_orbit}`
          : t("agent.confirm.manifestRelativeOrbit", { orbit: rec.relative_orbit })
        : undefined);
    const cloudPct =
      typeof rec.cloud_cover === "number" && Number.isFinite(rec.cloud_cover)
        ? rec.cloud_cover
        : typeof rec.cloud_pct === "number" && Number.isFinite(rec.cloud_pct)
          ? rec.cloud_pct
          : null;
    const sizeBytes =
      typeof rec.size_bytes === "number" && Number.isFinite(rec.size_bytes) && rec.size_bytes > 0
        ? rec.size_bytes
        : typeof rec.estimated_bytes === "number" && Number.isFinite(rec.estimated_bytes) && rec.estimated_bytes > 0
          ? rec.estimated_bytes
          : null;
    items.push({ id, title, date, orbit, cloudPct, sizeBytes });
  }
  return items;
}

export interface AgentConfirmCardProps {
  item: StreamConfirmCardItem;
  sourceNames?: Readonly<Record<string, string>>;
  /** 来源显示名（同 run 计划卡披露）；快照 source 是 provider id，不显示 */
  sourceLabel?: string;
  /** 同一 run 检索条件补全徽章（例如云量/传感器/平台等） */
  extraConditionBadges?: string[];
  /** 批准时实际使用的下载目录（卡上所选，见 approvedOutputDirMemory） */
  approvedOutputDir?: string | null;
  subsequentProgress?: StreamProgressCardItem | null;
  createdTaskIds?: string[];
  /** Task IDs owned elsewhere in this turn or an earlier turn (single-owner arbitration). */
  suppressedTaskIds?: ReadonlySet<string> | readonly string[];
  agentTasks?: ApplicationTask[];
  onTaskAction?: (
    taskId: string,
    revision: number,
    action: "pause" | "resume" | "cancel" | "retry"
  ) => Promise<unknown> | unknown;
  autoCancelOutcome?: string | null;
  defaultDownloadDir?: string;
  onPickDirectory?: () => Promise<string | null>;
  onApprove?: (
    planId: string,
    snapshot: AgentCardSnapshot,
    outputDir?: string,
    includePreciseOrbit?: boolean,
    options?: { nisarSubset?: boolean }
  ) => void;
  onPreciseOrbitChange?: (enabled: boolean) => void;
  onReject?: (planId: string) => void;
  onRegeneratePlan?: (item: StreamConfirmCardItem) => void;
  regenerateDisabled?: boolean;
  onViewOnMap?: () => void;
  onCancelAuto?: (runId: string, createdTaskIds: string[]) => void;
}

export function AgentConfirmCard({
  item,
  sourceNames,
  sourceLabel,
  extraConditionBadges = [],
  approvedOutputDir = null,
  subsequentProgress = null,
  createdTaskIds = [],
  suppressedTaskIds,
  agentTasks = [],
  onTaskAction,
  autoCancelOutcome = null,
  defaultDownloadDir,
  onPickDirectory,
  onApprove,
  onPreciseOrbitChange,
  onReject,
  onRegeneratePlan,
  regenerateDisabled = false,
  onViewOnMap,
  onCancelAuto,
}: AgentConfirmCardProps) {
  const { t } = useI18n();
  const inputId = useId();
  const [chosenDir, setChosenDir] = useState<string | null>(null);
  const [manifestExpanded, setManifestExpanded] = useState(false);
  const snapshotRecord = (item.snapshot ?? {}) as unknown as Record<string, unknown>;
  const acpPermissionReq =
    snapshotRecord.acp_permission_request &&
    typeof snapshotRecord.acp_permission_request === "object" &&
    !Array.isArray(snapshotRecord.acp_permission_request)
      ? (snapshotRecord.acp_permission_request as Record<string, unknown>)
      : null;
  const isAcpPermission = Boolean(acpPermissionReq);
  const isLocalExport = !isAcpPermission && isLocalFileExportSnapshot(item.snapshot);
  const localExportMeta = useMemo(
    () => (isLocalExport ? extractLocalFileExportMeta(item.snapshot) : null),
    [isLocalExport, item.snapshot]
  );
  const isSpatialVectorExport = localExportMeta?.exportKind === "export_spatial_vector";
  const acpActionTitle =
    asNonEmptyString(acpPermissionReq?.title) ??
    asNonEmptyString(acpPermissionReq?.toolName) ??
    asNonEmptyString(snapshotRecord.action);
  const acpSummary =
    asNonEmptyString(acpPermissionReq?.summary) ??
    asNonEmptyString(snapshotRecord.summary_zh);
  const acpRiskLevel =
    asNonEmptyString(acpPermissionReq?.riskLevel) ??
    asNonEmptyString(snapshotRecord.risk_level);
  const snapshotDisplayName = asNonEmptyString(snapshotRecord.source_display_name_zh);
  const snapshotResourceId = asNonEmptyString(snapshotRecord.source_resource_id);
  const sourceIdentifier = item.snapshot?.source || snapshotResourceId || sourceLabel || "";
  const productIdentifier = item.snapshot?.range?.product || "";
  const preciseOrbitApplicable = isSentinel1OrbitApplicable(sourceIdentifier, productIdentifier);
  const [includePreciseOrbit, setIncludePreciseOrbit] = useState<boolean>(() =>
    preciseOrbitApplicable
      ? getPreciseOrbitPreference(sourceIdentifier, productIdentifier)
      : false
  );
  const isNisarProduct = useMemo(() => {
    if (snapshotRecord.nisar_subset_available === false) {
      return false;
    }
    if (
      snapshotRecord.nisar_subset_available === true ||
      typeof snapshotRecord.nisar_subset === "boolean" ||
      asNonEmptyString(snapshotRecord.subset_mode) !== null ||
      (typeof snapshotRecord.estimated_subset_bytes === "number" &&
        Number.isFinite(snapshotRecord.estimated_subset_bytes) &&
        snapshotRecord.estimated_subset_bytes > 0)
    ) {
      return true;
    }
    const hay = `${snapshotResourceId ?? ""} ${sourceIdentifier} ${sourceLabel ?? ""} ${productIdentifier}`.toLowerCase();
    return hay.includes("nisar") && hay.includes("rslc");
  }, [
    snapshotRecord.nisar_subset_available,
    snapshotRecord.nisar_subset,
    snapshotRecord.subset_mode,
    snapshotRecord.estimated_subset_bytes,
    snapshotResourceId,
    sourceIdentifier,
    sourceLabel,
    productIdentifier,
  ]);
  const proj = projectConfirmCard(item, subsequentProgress);
  const recalledNisarSubset = recallApprovedNisarSubset(item.plan_id);
  const [includeNisarSubset, setIncludeNisarSubset] = useState<boolean>(() => {
    if (typeof snapshotRecord.nisar_subset === "boolean") {
      return snapshotRecord.nisar_subset;
    }
    if (typeof recalledNisarSubset === "boolean") {
      return recalledNisarSubset;
    }
    // Only default-check AOI subset while awaiting manual confirmation;
    // auto-executed or terminal cards without a recorded subset choice match
    // actual backend execution (full scene).
    return proj.state === "pending" && !item.auto_executed;
  });
  const nisarSubsetFreqLabel = useMemo(() => {
    const freqs = Array.isArray(snapshotRecord.selected_frequencies)
      ? snapshotRecord.selected_frequencies.map(asNonEmptyString).filter((s): s is string => s !== null)
      : [];
    if (freqs.length > 0) return freqs.join("+");
    return asNonEmptyString(snapshotRecord.selected_frequency);
  }, [snapshotRecord.selected_frequencies, snapshotRecord.selected_frequency]);
  const nisarSubsetPolLabel = useMemo(() => {
    const pols = Array.isArray(snapshotRecord.selected_polarizations)
      ? snapshotRecord.selected_polarizations.map(asNonEmptyString).filter((s): s is string => s !== null)
      : [];
    return pols.length > 0 ? pols.join("+") : null;
  }, [snapshotRecord.selected_polarizations]);
  const nisarFullSceneBytes =
    typeof snapshotRecord.full_scene_bytes === "number" &&
    Number.isFinite(snapshotRecord.full_scene_bytes) &&
    snapshotRecord.full_scene_bytes > 0
      ? snapshotRecord.full_scene_bytes
      : null;
  const nisarSubsetEstBytes =
    typeof snapshotRecord.estimated_subset_bytes === "number" &&
    Number.isFinite(snapshotRecord.estimated_subset_bytes) &&
    snapshotRecord.estimated_subset_bytes > 0
      ? snapshotRecord.estimated_subset_bytes
      : null;

  const handlePreciseOrbitToggle = (enabled: boolean) => {
    setIncludePreciseOrbit(enabled);
    setPreciseOrbitPreference(sourceIdentifier, enabled, productIdentifier);
    onPreciseOrbitChange?.(enabled);
  };
  const [dirError, setDirError] = useState<string | null>(null);
  const [editingDir, setEditingDir] = useState<boolean>(false);
  const [dirDraft, setDirDraft] = useState<string>("");

  const trimmedSourceLabel = sourceLabel?.trim() || "";
  const sourceText = proj.hyp3
    ? proj.source
    : (trimmedSourceLabel && trimmedSourceLabel !== t("agent.unknown") ? trimmedSourceLabel : null) ??
    snapshotDisplayName ??
    (snapshotResourceId ? mappedSourceName(snapshotResourceId, sourceNames) : null) ??
    (trimmedSourceLabel || t("agent.unknown"));
  const manifestItems = useMemo(() => extractManifestItems(snapshotRecord, t), [snapshotRecord, t]);
  const allConditionBadges = useMemo(() => {
    const combined = [
      ...proj.conditionBadges,
      ...extractSnapshotFilterBadges(snapshotRecord, t),
      ...extraConditionBadges,
    ];
    const seen = new Set<string>();
    const out: string[] = [];
    for (const b of combined) {
      const clean = b.trim();
      if (!clean || seen.has(clean)) continue;
      seen.add(clean);
      out.push(clean);
    }
    return out;
  }, [proj.conditionBadges, snapshotRecord, extraConditionBadges, t]);
  const effectiveEstimatedSizeZh = useMemo(() => {
    if (isNisarProduct) {
      if (includeNisarSubset && nisarSubsetEstBytes !== null) {
        return nisarFullSceneBytes !== null && nisarFullSceneBytes > nisarSubsetEstBytes
          ? `${formatByteSize(nisarSubsetEstBytes)}${t("agent.confirm.fullSceneApprox", {
              size: formatByteSize(nisarFullSceneBytes),
            })}`
          : formatByteSize(nisarSubsetEstBytes);
      }
      if (!includeNisarSubset && nisarFullSceneBytes !== null) {
        return formatByteSize(nisarFullSceneBytes);
      }
    }
    const hasKnownSnapshotBytes =
      typeof item.snapshot?.estimated_bytes === "number" &&
      Number.isFinite(item.snapshot.estimated_bytes) &&
      item.snapshot.estimated_bytes > 0;
    if (hasKnownSnapshotBytes) {
      return proj.estimatedSizeZh;
    }
    const explicitTotal =
      typeof snapshotRecord.total_bytes === "number" && Number.isFinite(snapshotRecord.total_bytes) && snapshotRecord.total_bytes > 0
        ? snapshotRecord.total_bytes
        : manifestItems.reduce((acc, m) => acc + (m.sizeBytes ?? 0), 0);
    return explicitTotal > 0 ? formatByteSize(explicitTotal) : proj.estimatedSizeZh;
  }, [
    isNisarProduct,
    includeNisarSubset,
    nisarSubsetEstBytes,
    nisarFullSceneBytes,
    item.snapshot?.estimated_bytes,
    proj.estimatedSizeZh,
    snapshotRecord.total_bytes,
    manifestItems,
  ]);

  const effectiveCreatedTaskIds = Array.from(
    new Set([
      ...(Array.isArray(createdTaskIds) ? createdTaskIds : []),
      ...(Array.isArray(subsequentProgress?.created_task_ids)
        ? subsequentProgress.created_task_ids
        : []),
    ])
  );

  // 已批准卡的目录：批准时记下的目录（进程内存，标「卡上选择」）→ 本卡已建任务的保存目录
  // （任务总览 output_root，真实位置；卡上改过目录后重启时快照仍是旧值）→ 快照目录 →「未知」。
  const approved = proj.state === "approved";
  const recalledDir =
    approved && chosenDir === null && approvedOutputDir && approvedOutputDir.trim().length > 0
      ? approvedOutputDir
      : null;
  const baseRow = projectOutputDirRow(item.snapshot, chosenDir ?? recalledDir);
  const taskDir =
    approved && chosenDir === null && recalledDir === null
      ? resolveApprovedOutputDir(null, effectiveCreatedTaskIds, agentTasks)
      : null;
  // 任务目录与快照目录相同时保留快照的来源徽章（默认目录 / 消息中指定的目录）；不同则来源不明，不标
  const row =
    taskDir !== null
      ? {
          ...baseRow,
          dir: taskDir,
          sourceLabel: taskDir === baseRow.dir ? baseRow.sourceLabel : null,
          approveBlocked: false,
          hint: null,
        }
      : baseRow;
  const defaultOffer = defaultDirOffer(defaultDownloadDir, row.dir);

  // 过滤空串、generic 兜底文案（如「该操作需要确认」/ requires_confirmation），
  // 以及目录已定时不再成立的 output_dir_unknown，避免弹出同义反复的黄色警示框。
  const isGenericConfirmReason = (text: string): boolean => {
    const trimmed = text.trim();
    if (!trimmed) return true;
    return (
      trimmed === "tool_requires_confirm" ||
      trimmed === "requires_confirmation" ||
      trimmed === "该操作需要确认" ||
      trimmed === "This operation requires confirmation" ||
      trimmed === "This action requires confirmation" ||
      trimmed === "この操作には確認が必要です"
    );
  };
  const approvalForDisplay = item.approval
    ? {
        ...item.approval,
        card_reasons: (item.approval.card_reasons ?? []).filter((reason) => {
          if ((approved || row.dir !== null) && reason === "output_dir_unknown") {
            return false;
          }
          if (reason === "tool_requires_confirm") {
            return false;
          }
          return true;
        }),
      }
    : item.approval;
  const approvalProj = projectApproval(approvalForDisplay, item.auto_executed);
  const isAuto = approvalProj.kind === "auto";
  const effectiveReasonsZh =
    approvalProj.kind === "reasons"
      ? approvalProj.reasonsZh.filter((reason) => !isGenericConfirmReason(reason))
      : [];
  const hasReasons = approvalProj.kind === "reasons" && effectiveReasonsZh.length > 0;
  const suppressedTaskIdSet = useMemo(() => {
    if (!suppressedTaskIds) return null;
    const normalized = new Set<string>();
    for (const id of suppressedTaskIds) {
      const trimmed = typeof id === "string" ? id.trim() : "";
      if (trimmed) normalized.add(trimmed);
    }
    return normalized;
  }, [suppressedTaskIds]);
  const ownedTaskIds = suppressedTaskIdSet
    ? effectiveCreatedTaskIds.filter((id) => !suppressedTaskIdSet.has(id.trim()))
    : effectiveCreatedTaskIds;
  const approvedTaskModels =
    proj.state === "approved"
      ? buildConfirmCardTaskModels(ownedTaskIds, agentTasks, {
          sourceNames,
          sourceLabel: sourceText,
          estimatedSizeZh: proj.estimatedSizeZh,
          outputDir: proj.outputDir,
        })
      : [];

  const isPendingManual = proj.state === "pending" && !isAuto;
  const confirmStatus = isAuto
    ? "auto_by_mode"
    : proj.state === "pending"
    ? "approval_pending"
    : proj.state;
  const confirmStatusLabel = t(resolveAgentStatusPresentation(confirmStatus).labelKey);

  return (
    <div
      id="agent-confirm-card"
      data-testid="eo-confirm-card"
      className={cn(
        "cds-decision-card",
        isPendingManual ? "eo-concentric-band is-pending-approval" : "eo-concentric-neutral",
        "w-full"
      )}
      aria-label={t("agent.confirm.aria")}
    >
      {/* 同心圆外框眉栏（EOStage ChatArtifactCardEyebrow 风格 + MCP 决策顶栏） */}
      <div className="cds-decision-header flex items-center gap-2 px-3 py-1.5">
        <AgentStatusIcon status={confirmStatus} label={confirmStatusLabel} />
        <span className="text-xs font-semibold text-sp-text flex-1 tracking-tight">
          {isAcpPermission
            ? t("agent.confirm.acpTitle")
            : isLocalExport
              ? t("agent.confirm.exportTitle")
              : proj.hyp3
                ? t("agent.confirm.hyp3Title")
                : t("agent.confirm.title")}
        </span>

        {/* 状态 / 模式徽章 */}
        {isAuto ? (
          <>
            <span className="rounded-full bg-sp-card text-sp-text-secondary border border-sp-line px-2 py-0.5 text-xs font-medium">
              {t("agent.confirm.autoExecuted")}
            </span>
            {approvalProj.modeLabel && (
              <span className="rounded-full bg-sp-card text-sp-text-secondary border border-sp-line px-2 py-0.5 text-xs font-medium">
                {approvalProj.modeLabel}
              </span>
            )}
          </>
        ) : (
          <>
            {proj.state === "pending" && (
              <AgentStatusBadge
                status="approval_pending"
                label={t("agent.confirm.pending")}
                testId="agent-confirm-pending-badge"
              />
            )}
            {proj.state === "approved" && (
              <AgentStatusBadge status="approved" testId="agent-confirm-approved-badge" />
            )}
            {proj.state === "rejected" && (
              <AgentStatusBadge status="rejected" testId="agent-confirm-rejected-badge" />
            )}
            {proj.state === "expired" && (
              <AgentStatusBadge status="expired" testId="agent-confirm-expired-badge" />
            )}
            {proj.state === "superseded" && (
              <AgentStatusBadge
                status="superseded"
                testId="agent-confirm-superseded-badge"
              />
            )}
          </>
        )}
      </div>

      {/* 同心圆内层纯白卡片 */}
      <div className={cn("eo-concentric-inner p-3.5 flex flex-col gap-3", proj.state === "pending" && !isAuto && "eo-artifact-card-pulse")}>
      {/* 事实条目区 */}
      <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-xs items-baseline m-0">
        {!isLocalExport && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.source")}</dt>
            <dd className="m-0 text-sp-text flex flex-wrap gap-1.5 items-center">
              <span>{sourceText}</span>
            </dd>
          </>
        )}

        {isLocalExport && localExportMeta?.filename && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.exportFilename")}</dt>
            <dd className="m-0 text-sp-text font-mono text-xs break-all">
              {localExportMeta.filename}
            </dd>
          </>
        )}

        {isLocalExport && localExportMeta?.format && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.exportFormat")}</dt>
            <dd className="m-0 text-sp-text flex items-center">
              <span className="inline-flex items-center rounded-sp-sm border border-slate-300/80 bg-slate-100/80 px-2 py-0.5 text-xs font-mono font-medium uppercase leading-none text-sp-text dark:border-white/15 dark:bg-white/[0.06]">
                {localExportMeta.format}
              </span>
            </dd>
          </>
        )}

        {!isLocalExport && (allConditionBadges.length > 0 || proj.orbitBadges.length > 0) && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.conditions")}</dt>
            <dd className="m-0 text-sp-text flex flex-wrap gap-1.5 items-center">
              {allConditionBadges.map((badge, bIdx) => (
                <span
                  key={bIdx}
                  className="rounded-sp-sm bg-sp-card px-2 py-1 text-xs text-sp-text"
                >
                  {badge}
                </span>
              ))}
              {proj.orbitBadges.map((ob, obIdx) => (
                <span
                  key={`orbit-${obIdx}`}
                  className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-card px-2 py-1 text-xs text-sp-text"
                >
                  {ob.tone === "asc" && (
                    <span
                      className="w-1.5 h-1.5 rounded-full shrink-0"
                      style={{ backgroundColor: MAP_ASC_COLOR }}
                    />
                  )}
                  {ob.tone === "desc" && (
                    <span
                      className="w-1.5 h-1.5 rounded-full shrink-0"
                      style={{ backgroundColor: MAP_DESC_COLOR }}
                    />
                  )}
                  <span>{ob.label}</span>
                </span>
              ))}
            </dd>
          </>
        )}

        {proj.hyp3 && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.hyp3Deployment")}</dt>
            <dd className="m-0 text-sp-text font-medium">{proj.hyp3.deployment}</dd>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.hyp3Jobs")}</dt>
            <dd className="m-0 text-sp-text font-medium">{t("agent.confirm.hyp3JobCount", { count: proj.hyp3.jobCount })}</dd>
            {proj.hyp3.estimatedCredits !== null && (
              <>
                <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.hyp3Credits")}</dt>
                <dd className="m-0 text-sp-text font-medium tabular-nums">{t("agent.confirm.hyp3CreditCount", { count: proj.hyp3.estimatedCredits })}</dd>
              </>
            )}
            {proj.hyp3.jobId && (
              <>
                <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.hyp3JobId")}</dt>
                <dd className="m-0 text-sp-text break-all">{proj.hyp3.jobId}</dd>
              </>
            )}
            {proj.hyp3.previews.length > 0 && (
              <>
                <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.hyp3Preview")}</dt>
                <dd className="m-0 text-sp-text break-all whitespace-pre-wrap">{proj.hyp3.previews.join("\n")}</dd>
              </>
            )}
          </>
        )}

        {isAcpPermission && acpActionTitle && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.acpActionLabel")}</dt>
            <dd className="m-0 text-sp-text font-medium break-words">{acpActionTitle}</dd>
          </>
        )}

        {isAcpPermission && acpSummary && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.acpSummaryLabel")}</dt>
            <dd className="m-0 text-sp-text break-words whitespace-pre-wrap">{acpSummary}</dd>
          </>
        )}

        {isAcpPermission && acpRiskLevel && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.acpRiskLabel")}</dt>
            <dd className="m-0 text-sp-text font-medium">{acpRiskLevel}</dd>
          </>
        )}

        {!proj.hyp3 && !isAcpPermission && !isLocalExport && proj.resultLine && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.resultCount")}</dt>
            <dd className="m-0 text-sp-text font-medium">{proj.resultLine}</dd>
          </>
        )}

        {!proj.hyp3 && !isAcpPermission && !isLocalExport && proj.aoiLine && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">AOI</dt>
            <dd className="m-0 text-sp-text">{proj.aoiLine}</dd>
          </>
        )}

        {!proj.hyp3 && !isAcpPermission && !isLocalExport && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.estimatedSize")}</dt>
            <dd className="m-0 text-sp-text font-medium">{effectiveEstimatedSizeZh}</dd>
          </>
        )}

        {!isAcpPermission && !isLocalExport && isNisarProduct && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.nisarSubsetLabel")}</dt>
            <dd className="m-0 text-sp-text flex flex-col gap-1">
              <label className="inline-flex items-center gap-2 cursor-pointer">
                <Checkbox
                  data-testid="agent-confirm-nisar-subset"
                  checked={includeNisarSubset}
                  disabled={proj.state !== "pending" || isAuto}
                  onChange={(e) => setIncludeNisarSubset(e.target.checked)}
                />
                <span>{t("agent.confirm.nisarSubsetToggle")}</span>
              </label>
              {includeNisarSubset && (nisarSubsetFreqLabel || nisarSubsetPolLabel) && (
                <div
                  data-testid="agent-confirm-nisar-subset-params"
                  className="flex flex-wrap items-center gap-1.5"
                >
                  {nisarSubsetFreqLabel && (
                    <span className="rounded-sp-sm bg-sp-card border border-sp-line px-2 py-0.5 text-xs font-medium text-sp-text">
                      {t("agent.confirm.nisarFrequencyBadge", { freq: nisarSubsetFreqLabel })}
                    </span>
                  )}
                  {nisarSubsetPolLabel && (
                    <span className="rounded-sp-sm bg-sp-card border border-sp-line px-2 py-0.5 text-xs font-medium text-sp-text">
                      {t("agent.confirm.nisarPolarizationBadge", { pol: nisarSubsetPolLabel })}
                    </span>
                  )}
                </div>
              )}
              <span className="text-xs text-sp-text-muted">
                {includeNisarSubset
                  ? t("agent.confirm.nisarSubsetHintOn")
                  : t("agent.confirm.nisarSubsetHintOff")}
              </span>
            </dd>
          </>
        )}

        {manifestItems.length > 0 && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.manifestLabel")}</dt>
            <dd className="m-0 text-sp-text flex flex-col gap-1.5">
              <button
                type="button"
                data-testid="agent-confirm-manifest-toggle"
                aria-expanded={manifestExpanded}
                onClick={() => setManifestExpanded((prev) => !prev)}
                className="inline-flex items-center gap-1.5 text-xs font-medium text-sp-accent hover:underline cursor-pointer w-fit"
              >
                <ChevronRight
                  className={cn(
                    "h-3.5 w-3.5 transition-transform duration-fast ease-sp",
                    manifestExpanded && "rotate-90"
                  )}
                />
                <span>
                  {manifestExpanded
                    ? t("agent.confirm.manifestCollapse", { count: manifestItems.length })
                    : t("agent.confirm.manifestExpand", { count: manifestItems.length })}
                </span>
              </button>
              {manifestExpanded && (
                <div
                  data-testid="agent-confirm-manifest-list"
                  className="max-h-40 overflow-y-auto rounded-sp-sm border border-sp-line bg-sp-card divide-y divide-sp-divider"
                >
                  {manifestItems.map((m) => (
                    <div
                      key={m.id}
                      className="px-2.5 py-1.5 flex items-center justify-between gap-2 text-xs"
                    >
                      <span className="font-mono text-sp-text truncate" title={m.title}>
                        {truncateMiddle(m.title, 42)}
                      </span>
                      <span className="shrink-0 text-sp-text-muted tabular-nums">
                        {[
                          m.date ? m.date.slice(0, 10) : null,
                          m.orbit,
                          m.cloudPct !== null && m.cloudPct !== undefined
                            ? t("agent.confirm.manifestCloudPct", { pct: Math.round(m.cloudPct) })
                            : null,
                          m.sizeBytes ? formatByteSize(m.sizeBytes) : null,
                        ]
                          .filter(Boolean)
                          .join(" · ") || t("agent.confirm.manifestSelected")}
                      </span>
                    </div>
                  ))}
                </div>
              )}
            </dd>
          </>
        )}

        {!isAcpPermission && preciseOrbitApplicable && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.preciseOrbit")}</dt>
            <dd className="m-0 text-sp-text flex flex-col gap-1">
              <label className="inline-flex items-center gap-2 cursor-pointer">
                <Checkbox
                  aria-label={t("agent.confirm.preciseOrbitOption")}
                  checked={includePreciseOrbit}
                  disabled={proj.state !== "pending" || isAuto}
                  onChange={(e) => handlePreciseOrbitToggle(e.target.checked)}
                />
                <span>{t("agent.confirm.companionOrbit")}</span>
              </label>
            </dd>
          </>
        )}

        {/* 保存位置（非 editable：task_action 或旧快照） */}
        {!isAcpPermission && !row.editable && row.dir && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">{t("agent.confirm.saveLocation")}</dt>
            <dd
              className="m-0 text-sp-text font-mono text-xs break-all"
              title={row.dir}
            >
              {truncateMiddle(row.dir, 40)}
            </dd>
          </>
        )}

        {/* 下载目录（editable：create_task 快照）/ 保存目录（local export 快照） */}
        {!isAcpPermission && row.editable && (
          <>
            <dt className="text-sp-text-muted whitespace-nowrap">
              {t(isLocalExport ? "agent.confirm.saveLocation" : "agent.confirm.downloadDirectory")}
            </dt>
            <dd className="m-0 text-sp-text flex flex-col gap-2 min-w-0">
              <div className="flex min-w-0 items-center justify-between gap-2">
                <div className="flex min-w-0 flex-1 items-center gap-2">
                  {row.dir ? (
                    <span
                      className="min-w-0 flex-1 truncate font-mono text-xs text-sp-text"
                      title={row.dir}
                    >
                      {truncateMiddle(row.dir, 40)}
                    </span>
                  ) : (
                    <span className="text-xs text-sp-text-muted truncate">
                      {t(
                        isLocalExport
                          ? "agent.confirm.useDefault"
                          : approved
                            ? "agent.unknown"
                            : "agent.confirm.notSelected"
                      )}
                    </span>
                  )}
                  {row.sourceLabel && (
                    <span className="shrink-0 rounded-full bg-sp-surface-muted text-sp-text-secondary border border-sp-line px-2 text-xs">
                      {row.sourceLabel}
                    </span>
                  )}
                </div>
                {proj.state === "pending" && !isAuto && !editingDir && (
                  <div className="flex shrink-0 items-center gap-1.5">
                    <button
                      type="button"
                      title={t("agent.confirm.changeDirectory")}
                      onClick={async () => {
                        if (onPickDirectory) {
                          try {
                            const picked = await onPickDirectory();
                            if (picked !== null) {
                              const err = validateLocalOutputDir(picked);
                              if (err) {
                                setDirError(err);
                              } else {
                                setChosenDir(picked);
                                setDirError(null);
                              }
                            }
                          } catch {
                            // 外层处理
                          }
                        } else {
                          setDirDraft(row.dir || "");
                          setDirError(null);
                          setEditingDir(true);
                        }
                      }}
                      className="h-7 shrink-0 px-2.5 rounded-sp-sm border border-sp-line bg-sp-surface text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer transition-colors duration-fast ease-sp"
                    >
                      {t("agent.confirm.change")}
                    </button>
                    {defaultOffer && (
                      <button
                        type="button"
                        title={t("agent.confirm.useDefault")}
                        onClick={() => {
                          setChosenDir(defaultOffer);
                          setDirError(null);
                        }}
                        className="h-7 shrink-0 px-2.5 rounded-sp-sm border border-sp-line bg-sp-surface text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer transition-colors duration-fast ease-sp"
                      >
                        {t("agent.confirm.useDefault")}
                      </button>
                    )}
                  </div>
                )}
              </div>

              {/* 只有在卡片待批且不是自动执行卡时显示操作 */}
              {proj.state === "pending" && !isAuto && (
                <>
                  {editingDir && (
                    <div className="flex flex-wrap items-center gap-2 w-full">
                      <label className="sr-only" htmlFor={inputId}>
                        {t("agent.confirm.downloadDirectory")}
                      </label>
                      <input
                        id={inputId}
                        type="text"
                        className="h-8 px-2 rounded-sp-sm border border-sp-line bg-sp-canvas text-xs font-mono text-sp-text outline-none focus:ring-1 focus:ring-sp-accent flex-1 min-w-0"
                        placeholder={t("agent.confirm.directoryExample")}
                        value={dirDraft}
                        onChange={(e) => setDirDraft(e.target.value)}
                      />
                      <div className="flex items-center gap-2 shrink-0">
                        <button
                          type="button"
                          title={t("agent.confirm.confirmDirectory")}
                          onClick={() => {
                            const err = validateLocalOutputDir(dirDraft);
                            if (err) {
                              setDirError(err);
                            } else {
                              setChosenDir(dirDraft);
                              setDirError(null);
                              setEditingDir(false);
                            }
                          }}
                          className="h-8 px-3 rounded-sp-sm border border-sp-line bg-sp-surface text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer transition-colors duration-fast ease-sp"
                        >
                          {t("agent.confirm.confirmDirectory")}
                        </button>
                        <button
                          type="button"
                          title={t("agent.cancel")}
                          onClick={() => {
                            setEditingDir(false);
                            setDirError(null);
                          }}
                          className="h-8 px-3 rounded-sp-sm border border-sp-line bg-sp-surface text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer transition-colors duration-fast ease-sp"
                        >
                          {t("agent.cancel")}
                        </button>
                      </div>
                    </div>
                  )}

                  {dirError && (
                    <div className="text-xs text-sp-danger-text">
                      {dirError}
                    </div>
                  )}

                  {row.hint && (
                    <div className="text-xs text-sp-warning-text">
                      {row.hint}
                    </div>
                  )}
                </>
              )}
            </dd>
          </>
        )}
      </dl>

      {/* 需要确认的原因（card_reasons，按后端顺序；剔除纯同义反复的通用文案） */}
      {hasReasons && (
        <div className="bg-sp-warning-bg text-sp-warning-text rounded-sp-md p-3 text-xs flex flex-col gap-1">
          <div className="font-medium">{t("agent.confirm.reasons")}</div>
          <div className="flex flex-wrap gap-2 items-center">
            {effectiveReasonsZh.map((itemZh, idx) => (
              <span
                key={idx}
                className="px-2 py-1 rounded bg-sp-surface border border-sp-line text-xs font-medium text-sp-text"
              >
                {itemZh}
              </span>
            ))}
          </div>
        </div>
      )}

      {/* 已批准确认卡关联任务卡（W5-8 P1-6） */}
      {approvedTaskModels.length > 0 && (
        <div className="flex flex-col gap-2 pt-1">
          {approvedTaskModels.map((m) => (
            <AgentTaskCard
              key={m.taskId}
              model={m}
              onTaskAction={onTaskAction}
            />
          ))}
        </div>
      )}

      {/* 底部操作区 */}
      <div className="cds-decision-footer flex items-center justify-between gap-3 pt-1 flex-wrap">
        <span className="text-xs text-sp-text-muted">
          {isAuto
            ? t(isLocalExport ? "agent.confirm.exportAutoNote" : "agent.confirm.autoNote")
            : isAcpPermission
              ? t("agent.confirm.acpManualNote")
              : isLocalExport
                ? t("agent.confirm.exportManualNote")
                : proj.hyp3
                  ? t("agent.confirm.hyp3ManualNote")
                  : proj.state === "expired"
                    ? t("agent.confirm.regeneratePlanHint")
                    : t("agent.confirm.manualNote")}
        </span>

        <div className="flex items-center gap-2 ml-auto">
          {!isAuto &&
            !isAcpPermission &&
            (!isLocalExport || (isSpatialVectorExport && Boolean(localExportMeta?.hasGeometry))) &&
            onViewOnMap && (
            <button
              type="button"
              onClick={onViewOnMap}
              className="cds-secondary-pill flex items-center gap-1.5 px-3 py-1.5 rounded-sp-sm text-xs font-medium text-sp-text cursor-pointer"
            >
              <MapPin className="h-3.5 w-3.5 text-sp-text-secondary" />
              <span>{t("agent.confirm.viewOnMap")}</span>
            </button>
          )}

          {isAuto ? (
            autoCancelOutcome ? (
              <span className="text-xs text-sp-text-muted font-medium">
                {autoCancelOutcome}
              </span>
            ) : (
              <button
                type="button"
                onClick={() => onCancelAuto?.(item.run_id, createdTaskIds)}
                className="cds-secondary-pill h-8 px-3 rounded-sp-sm text-xs font-medium text-sp-text cursor-pointer"
              >
                {t("agent.cancel")}
              </button>
            )
          ) : proj.state === "expired" && onRegeneratePlan ? (
            <button
              type="button"
              data-testid="agent-confirm-regenerate-btn"
              disabled={regenerateDisabled}
              aria-disabled={regenerateDisabled ? "true" : undefined}
              onClick={() => {
                if (regenerateDisabled) return;
                onRegeneratePlan(item);
              }}
              className="cds-btn-squish h-8 px-3.5 gap-1.5 flex items-center rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink text-xs font-semibold shadow-card enabled:hover:opacity-90 disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer transition-opacity duration-fast ease-sp"
            >
              <RotateCw className="h-3.5 w-3.5" />
              <span>{t("agent.confirm.regeneratePlan")}</span>
            </button>
          ) : (
            proj.state === "pending" && (
              <>
                <button
                  type="button"
                  onClick={() => onReject?.(item.plan_id)}
                  className="cds-btn-squish px-3 py-1.5 rounded-sp-sm bg-transparent text-xs font-medium text-sp-danger-text hover:bg-sp-danger-bg cursor-pointer transition-colors duration-fast ease-sp"
                >
                  {t("agent.confirm.reject")}
                </button>
                <button
                  type="button"
                  disabled={!isAcpPermission && row.approveBlocked}
                  aria-disabled={!isAcpPermission && row.approveBlocked ? "true" : undefined}
                  title={!isAcpPermission && row.approveBlocked ? t("agent.confirm.selectDirectoryFirst") : undefined}
                  onClick={() => {
                    if (!isAcpPermission && row.approveBlocked) return;
                    onApprove?.(
                      item.plan_id,
                      item.snapshot,
                      isAcpPermission ? undefined : approveOutputDirArg(item.snapshot, chosenDir),
                      isAcpPermission ? false : includePreciseOrbit,
                      !isAcpPermission && isNisarProduct ? { nisarSubset: includeNisarSubset } : undefined
                    );
                  }}
                  className="cds-btn-squish h-8 px-3.5 gap-2 flex items-center rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink text-xs font-semibold shadow-card enabled:hover:opacity-90 disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer transition-opacity duration-fast ease-sp"
                >
                  {isAcpPermission ? (
                    <ShieldCheck className="h-3.5 w-3.5" />
                  ) : isLocalExport ? (
                    <FileDown className="h-3.5 w-3.5" />
                  ) : (
                    <Download className="h-3.5 w-3.5" />
                  )}
                  <span>
                    {isAcpPermission
                      ? t("agent.confirm.acpApprove")
                      : isLocalExport
                        ? t("agent.confirm.exportApprove")
                        : proj.hyp3
                          ? t("agent.confirm.hyp3Approve")
                          : t("agent.confirm.enqueue")}
                  </span>
                </button>
              </>
            )
          )}
        </div>
      </div>
      </div>
    </div>
  );
}
