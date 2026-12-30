/**
 * AgentToolGroupCard.tsx
 * 执行过程语义工具流组件：
 * - 统一接入 `agentToolSemantics` 4 类语义图标与人话简短说明（覆盖全部 18 核心工具 + GEE + GIS + 技能 + MCP）；
 * - 折叠态呈现关键空间/检索/任务胶囊（支持定位地图 / 在地图查看）；
 * - 展开态呈现纵向连续导轨时间线（节点图标 + 简短说明 + 单步耗时 + 完成对勾自绘，点击单步可展开完整摘要）。
 */

import React, { useEffect, useMemo, useRef, useState } from "react";
import { GeoComputeCard, parseGeoComputeOutput } from "./compute/GeoComputeCard";
import type { GeoComputeOutput } from "@/shell/api/workspaceComputeTypes";
import { Bot, ChevronRight, ExternalLink, FileText, LockKeyhole, MapPin } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { openExternalUrl } from "@/lib/bridge";
import { CollapsiblePanel } from "@/components/ui/CollapsiblePanel";
import type { AgentToolRoundPayload } from "@/lib/generated/v3-contracts";
import type { StreamToolGroupItem, StreamToolRoundPayload } from "@/shell/api/agentStreamLogic";
import { resolveAgentToolDisplayName } from "@/shell/api/agentLogic";
import {
  projectToolGroup,
  type ProjectToolGroupOptions,
} from "@/shell/api/agentConversationLogic";
import {
  getWorkStepsPrefs,
  shouldExpandToolGroupByDefault,
  subscribeWorkStepsPrefs,
  type AgentStepDetailMode,
  type WorkStepsCollapseTiming,
} from "@/lib/performanceAndUsagePrefs";
import {
  renderToolSemanticGlyph,
  resolveToolDefaultBrief,
  isLocalControlledExecutionTool,
  isFileReadOrInspectTool,
  isSubagentTool,
  extractConciseFileLabel,
  EO_MONOCHROME_ICON_CLASS,
} from "./agent/agentToolSemantics";
import {
  AgentStatusIcon,
  AgentToolStepStatus,
  resolveAgentStatusPresentation,
} from "./agent/agentStatusPresentation";
import {
  formatThinkingElapsed,
  formatWorkElapsed,
  renderWidthLockedTimerText,
} from "./agent/AgentThinkingCard";

const LOCATABLE_TOOL_IDS = new Set([
  "working_aoi_set",
  "admin_boundary_search",
  "map_workspace_action",
]);

function isValidLocateBbox(bbox: unknown): bbox is [number, number, number, number] {
  if (!Array.isArray(bbox) || bbox.length !== 4) return false;
  const [west, south, east, north] = bbox.map(Number);
  return (
    [west, south, east, north].every(Number.isFinite) &&
    west >= -180 &&
    east <= 180 &&
    south >= -90 &&
    north <= 90 &&
    west < east &&
    south < north
  );
}

export function canLocateToolRoundOnMap(
  round: AgentToolRoundPayload | undefined,
  rowStatus: string
): boolean {
  if (!round || !round.tool_id || !LOCATABLE_TOOL_IDS.has(round.tool_id)) {
    return false;
  }
  const rawRec = round as Record<string, unknown>;
  if (rowStatus !== "done" || round.status !== "done" || rawRec.ok === false) {
    return false;
  }
  if (round.tool_id === "working_aoi_set") {
    const inputRec =
      rawRec.input && typeof rawRec.input === "object"
        ? (rawRec.input as Record<string, unknown>)
        : null;
    if (
      rawRec.clear === true ||
      inputRec?.clear === true ||
      rawRec.state === "none" ||
      (typeof rawRec.input_summary === "string" &&
        /\bclear\s*[:=]\s*true\b/i.test(rawRec.input_summary)) ||
      (typeof rawRec.output_summary === "string" &&
        rawRec.output_summary.includes("已清空"))
    ) {
      return false;
    }
    return true;
  }
  if (round.tool_id === "admin_boundary_search") {
    if (round.result_count === 0) return false;
    return isValidLocateBbox(round.preview_bbox);
  }
  return true;
}

const PILL_HIGHLIGHT_TOOL_IDS = new Set([
  "working_aoi_set",
  "admin_boundary_search",
  "search_start",
  "search_progress",
  "map_workspace_action",
  "create_task",
  "nisar_create_subset_task",
  "gee_cloud_analyze",
  "gee_chunked_download",
  "hyp3_submit_jobs",
  "hyp3_download_job",
  "gis_local_process",
]);

function parseOptionalTimestampMs(value: unknown): number | null {
  if (typeof value === "number" && Number.isFinite(value) && value > 0) {
    return value;
  }
  if (typeof value === "string" && value.trim()) {
    const numeric = Number(value);
    if (Number.isFinite(numeric) && numeric > 0) return numeric;
    const parsed = Date.parse(value);
    if (Number.isFinite(parsed) && parsed > 0) return parsed;
  }
  return null;
}

/**
 * Computes aggregate wall-clock span for a group of parallel subagent rounds:
 * - Uses max(endedAt) - min(startedAt) when timestamps are present;
 * - Otherwise falls back to max(duration_ms) instead of linearly summing parallel runs.
 */
export function computeSubagentGroupWallClockMs(
  rounds: Array<AgentToolRoundPayload | undefined>
): number {
  let minStart = Infinity;
  let maxEnd = -Infinity;
  let timestampedCount = 0;
  let maxDurationMs = 0;

  for (const round of rounds) {
    if (!round) continue;
    const d =
      typeof round.duration_ms === "number" && Number.isFinite(round.duration_ms) && round.duration_ms > 0
        ? round.duration_ms
        : 0;
    if (d > maxDurationMs) maxDurationMs = d;

    const rec = round as Record<string, unknown>;
    const startMs =
      parseOptionalTimestampMs(rec.started_at_ms) ??
      parseOptionalTimestampMs(rec.started_at) ??
      parseOptionalTimestampMs(rec.created_at_ms) ??
      parseOptionalTimestampMs(rec.created_at);
    const explicitEndMs =
      parseOptionalTimestampMs(rec.ended_at_ms) ??
      parseOptionalTimestampMs(rec.ended_at) ??
      parseOptionalTimestampMs(rec.completed_at_ms) ??
      parseOptionalTimestampMs(rec.completed_at) ??
      parseOptionalTimestampMs(rec.finished_at_ms) ??
      parseOptionalTimestampMs(rec.finished_at);
    const endMs = explicitEndMs ?? (startMs !== null && d > 0 ? startMs + d : null);

    if (startMs !== null && endMs !== null && endMs >= startMs) {
      minStart = Math.min(minStart, startMs);
      maxEnd = Math.max(maxEnd, endMs);
      timestampedCount += 1;
    }
  }

  if (timestampedCount >= 2 && Number.isFinite(minStart) && Number.isFinite(maxEnd) && maxEnd > minStart) {
    return Math.max(maxDurationMs, maxEnd - minStart);
  }
  return maxDurationMs;
}

export interface AgentToolGroupCardProps {
  item: StreamToolGroupItem;
  options?: ProjectToolGroupOptions;
  resolveToolName?: (toolId: string) => string;
  isExpanded?: boolean;
  defaultExpanded?: boolean;
  /** 嵌入在轮次统一「思考中 / 已思考」时间线内时隐藏二级「执行过程 N 步」外壳，直接平铺工具步骤行 */
  headless?: boolean;
  onToggleExpand?: () => void;
  stepDetailMode?: AgentStepDetailMode;
  collapseTiming?: WorkStepsCollapseTiming;
  hasSubsequentUserInput?: boolean;
  onOpenWorkStepsSettings?: () => void;
  onLocateOnMap?: (round: AgentToolRoundPayload) => void;
  onViewOnMap?: (round: AgentToolRoundPayload) => void;
  onOpenLineage?: (workspaceId: string, runId: string) => void;
  onOpenGeoComputeInCodeRunner?: (output: GeoComputeOutput) => void;
}

export function AgentToolGroupCard({
  item,
  options,
  resolveToolName,
  isExpanded: controlledExpanded,
  defaultExpanded = false,
  headless = false,
  onToggleExpand,
  stepDetailMode: propStepMode,
  collapseTiming: propCollapseTiming,
  hasSubsequentUserInput = false,
  onLocateOnMap,
  onViewOnMap: _onViewOnMap,
  onOpenLineage,
  onOpenGeoComputeInCodeRunner,
}: AgentToolGroupCardProps) {
  const { t, locale } = useI18n();
  const [workStepsPrefs, setWorkStepsPrefsState] = useState(() => getWorkStepsPrefs());
  const [userToggled, setUserToggled] = useState(false);
  const [toggledRowIndices, setToggledRowIndices] = useState<Set<number>>(new Set());

  const effectiveStepMode = propStepMode ?? workStepsPrefs.stepDetailMode;
  const effectiveCollapseTiming = propCollapseTiming ?? workStepsPrefs.collapseTiming;
  const isDetailed = effectiveStepMode === "detailed";

  useEffect(() => {
    setToggledRowIndices(new Set());
  }, [effectiveStepMode]);

  const autoExpanded = shouldExpandToolGroupByDefault({
    stepDetailMode: effectiveStepMode,
    collapseTiming: effectiveCollapseTiming,
    itemStatus: item.status,
    hasSubsequentUserInput,
    defaultExpanded,
  });

  const [internalExpanded, setInternalExpanded] = useState(autoExpanded);

  useEffect(() => {
    return subscribeWorkStepsPrefs((prefs) => {
      setWorkStepsPrefsState((prev) => {
        if (
          prev.stepDetailMode !== prefs.stepDetailMode ||
          prev.collapseTiming !== prefs.collapseTiming
        ) {
          setUserToggled(false);
          setInternalExpanded(
            shouldExpandToolGroupByDefault({
              stepDetailMode: propStepMode ?? prefs.stepDetailMode,
              collapseTiming: propCollapseTiming ?? prefs.collapseTiming,
              itemStatus: item.status,
              hasSubsequentUserInput,
              defaultExpanded,
            })
          );
        }
        return prefs;
      });
    });
  }, [defaultExpanded, hasSubsequentUserInput, item.status, propCollapseTiming, propStepMode]);

  const [expandedSubagentGroups, setExpandedSubagentGroups] = useState<Set<string>>(() => new Set());
  const toggleSubagentGroup = (groupKey: string) => {
    setExpandedSubagentGroups((prev) => {
      const next = new Set(prev);
      if (next.has(groupKey)) next.delete(groupKey);
      else next.add(groupKey);
      return next;
    });
  };
  const isExpanded = headless
    ? true
    : controlledExpanded !== undefined
      ? controlledExpanded
      : userToggled
        ? internalExpanded
        : autoExpanded;

  const toggle =
    onToggleExpand ??
    (() => {
      setUserToggled(true);
      setInternalExpanded(!isExpanded);
    });

  const toggleRowDetail = (idx: number) => {
    setToggledRowIndices((prev) => {
      const next = new Set(prev);
      if (next.has(idx)) next.delete(idx);
      else next.add(idx);
      return next;
    });
  };

  const effectiveResolveToolName = resolveToolName ?? resolveAgentToolDisplayName;
  const proj = projectToolGroup(item, effectiveResolveToolName, options);
  const rawRounds = item.rounds || [];

  // 防闪烁对勾守卫：仅在步骤由 running 实时跃迁为 done 时播放一次 sp-check-draw；展开已完成折叠条时保持静止不重播
  const prevRowStatusesRef = useRef<Map<string, string>>(new Map());
  const freshlyDoneRowKeys = useMemo(() => {
    const fresh = new Set<string>();
    proj.rows.forEach((row, idx) => {
      const key = rawRounds[idx]?.call_id || `row-${idx}`;
      const prev = prevRowStatusesRef.current.get(key);
      if (prev !== undefined && prev !== "done" && row.status === "done") {
        fresh.add(key);
      }
    });
    return fresh;
  }, [proj.rows, rawRounds]);

  useEffect(() => {
    const next = new Map<string, string>();
    proj.rows.forEach((row, idx) => {
      const key = rawRounds[idx]?.call_id || `row-${idx}`;
      next.set(key, row.status);
    });
    prevRowStatusesRef.current = next;
  }, [proj.rows, rawRounds]);
  const runningRowIdx = proj.rows.findIndex((r) => r.status === "running");
  const hasRunningRow = runningRowIdx >= 0;
  const isRunningGroup = item.status === "running" || hasRunningRow;
  const failedCount = proj.rows.filter((r) => r.status === "failed").length;
  const groupStatus = failedCount > 0 ? "failed" : isRunningGroup ? "running" : item.status;
  const groupStatusLabel = t(resolveAgentStatusPresentation(groupStatus).labelKey);

  const totalDurationMs = rawRounds.reduce(
    (sum, r) => (typeof r?.duration_ms === "number" && r.duration_ms > 0 ? sum + r.duration_ms : sum),
    0
  );
  const totalDurationLabel =
    !isRunningGroup && totalDurationMs > 0
      ? totalDurationMs >= 1000
        ? formatThinkingElapsed(totalDurationMs, t, false)
        : t("agent.conversation.milliseconds", { count: Math.round(totalDurationMs) })
      : null;

  const activeStepHint =
    hasRunningRow && proj.rows[runningRowIdx]
      ? proj.rows[runningRowIdx].name_zh
      : null;

  const pillEntries = proj.rows
    .map((row, rIdx) => ({ row, rawRound: rawRounds[rIdx], rIdx }))
    .filter(
      ({ row, rawRound }) =>
        rawRound &&
        (PILL_HIGHLIGHT_TOOL_IDS.has(rawRound.tool_id) ||
          row.status === "failed" ||
          rawRound.result_count === 0)
    );

  const collapsedGeoComputeOutputs = !isExpanded
    ? rawRounds
        .map((rawRound) => {
          const rawRec = rawRound as Record<string, unknown> | undefined;
          return (
            parseGeoComputeOutput(rawRec?.geo_compute_output) ??
            parseGeoComputeOutput(rawRec?.output) ??
            parseGeoComputeOutput(rawRec?.result) ??
            parseGeoComputeOutput(rawRec?.output_summary)
          );
        })
        .filter(
          (out): out is NonNullable<ReturnType<typeof parseGeoComputeOutput>> => Boolean(out)
        )
    : [];

  return (
    <div
      data-testid="agent-tool-group-card"
      data-step-detail-mode={effectiveStepMode}
      data-collapse-timing={effectiveCollapseTiming}
      data-expanded={isExpanded ? "true" : "false"}
      data-headless={headless ? "true" : "false"}
      className="sp-tool-group-card group/tool-card flex flex-col gap-1 w-full select-text"
    >
      {/* 顶部单行静默摘要头（仅独立渲染时显示；嵌入统一思考时间线时由顶部「思考中 / 已思考」统一收纳） */}
      {!headless && (
        <div className="flex items-center justify-between gap-2 min-h-[28px]">
          <button
            type="button"
            onClick={toggle}
            aria-expanded={isExpanded}
            className="cds-btn-squish flex items-center gap-2 h-7 px-2 -ml-2 rounded-md text-xs text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp cursor-pointer max-w-full select-none"
          >
            <ChevronRight
              className={cn(
                "h-3.5 w-3.5 text-sp-text-muted transition-transform duration-fast ease-sp shrink-0",
                isExpanded && "rotate-90"
              )}
            />
            {isRunningGroup && (
              <span
                data-testid="tool-group-quiet-dots"
                data-glyph-mode="circuit"
                className="timeline-quiet-dots"
                aria-hidden="true"
              >
                <span />
                <span />
                <span />
              </span>
            )}
            {!isRunningGroup && (
              <AgentStatusIcon status={groupStatus} label={groupStatusLabel} />
            )}
            <span className="font-medium shrink-0">
              {t("agent.toolSteps.groupTitle", { count: proj.count })}
            </span>
            {activeStepHint ? (
              <span className="truncate text-sp-text-muted">
                · {t("agent.toolSteps.runningStep", { step: activeStepHint })}
              </span>
            ) : totalDurationLabel ? (
              <span className="shrink-0 tabular-nums text-sp-text-muted">
                · {renderWidthLockedTimerText(totalDurationLabel)}
              </span>
            ) : null}
            {failedCount > 0 && (
              <span className="inline-flex shrink-0 items-center gap-1 text-xs text-sp-danger-text">
                <AgentStatusIcon status="failed" />
                <span>{t("agent.toolSteps.failedCount", { count: failedCount })}</span>
              </span>
            )}
            <span className="shrink-0 text-sp-text-muted">
              {isExpanded ? t("agent.toolSteps.expanded") : t("agent.toolSteps.collapsed")}
            </span>
            {isDetailed && (
              <span className="shrink-0 rounded-sp-sm bg-sp-surface-muted border border-sp-line px-1.5 py-0.5 text-xs text-sp-text-secondary">
                {t("agent.toolSteps.badge")}
              </span>
            )}
          </button>
        </div>
      )}

      {/* 折叠态：关键空间 / 检索 / 交付胶囊 */}
      {!headless && !isExpanded && pillEntries.length > 0 && (
        <div
          data-testid="agent-tool-pills-strip"
          className="flex flex-wrap items-center gap-1.5 pl-5 py-0.5"
        >
          {pillEntries.map(({ row, rawRound, rIdx }) => {
            const toolId = rawRound.tool_id;
            const pillBrief = row.summaryZh || resolveToolDefaultBrief(toolId, locale);
            const canLocate = Boolean(
              onLocateOnMap && canLocateToolRoundOnMap(rawRound, row.status)
            );
            return (
              <div
                key={`${rawRound.call_id || rIdx}`}
                data-testid="agent-tool-pill"
                data-tool-id={toolId}
                data-tool-status={row.status}
                className="inline-flex items-center gap-1.5 rounded-full border border-sp-line bg-sp-card/85 px-2.5 py-1 text-xs text-sp-text-secondary"
              >
                {renderToolSemanticGlyph(toolId, {
                  status: row.status,
                  resultCount: rawRound.result_count,
                })}
                <span className="font-medium text-sp-text">{row.name_zh}</span>
                {pillBrief && (
                  <span className="max-w-[240px] truncate text-sp-text-muted">
                    {pillBrief}
                  </span>
                )}
                {row.resultCountZh && (
                  <span className="text-xs text-sp-text-muted tabular-nums">
                    · {row.resultCountZh}
                  </span>
                )}
                {canLocate && (
                  <button
                    type="button"
                    data-testid="btn-tool-locate-map"
                    onClick={() => onLocateOnMap?.(rawRound)}
                    className="inline-flex items-center gap-1 rounded-full bg-sp-surface-muted px-2 py-0.5 text-xs font-medium text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover cursor-pointer select-none"
                  >
                    <MapPin className={cn("h-3 w-3 shrink-0", EO_MONOCHROME_ICON_CLASS)} />
                    <span>{t("agent.toolSteps.locateOnMap")}</span>
                  </button>
                )}
              </div>
            );
          })}
        </div>
      )}

      {!headless && !isExpanded && proj.count > 0 && (
        <div
          aria-hidden="true"
          data-testid="agent-tool-folder-peek"
          className="sp-tool-folder-peek"
        />
      )}

      {/* 展开态：EOStage 单色裸线条图标对齐轴 + 简短说明 + 单步耗时 */}
      <CollapsiblePanel open={isExpanded}>
        <div
          data-testid="agent-tool-drawer"
          className={cn("flex items-stretch", !headless && "pl-1 pt-0.5")}
        >
          {!headless && (
            <button
              type="button"
              data-testid="eo-tool-collapse-rail"
              aria-label={t("agent.toolSteps.collapseRailAria")}
              onClick={toggle}
              className="group/collapse-rail flex w-3 shrink-0 cursor-pointer items-stretch justify-start py-1 outline-none"
            >
              <span className="eo-collapse-rail h-full" />
            </button>
          )}

          <div className="min-w-0 flex-1 space-y-0.5">
            {(() => {
              type RowSegment =
                | { kind: "single"; rowIndex: number }
                | { kind: "subagent_group"; groupKey: string; rowIndices: number[] };

              const segments: RowSegment[] = [];
              let segCursor = 0;
              while (segCursor < proj.rows.length) {
                if (isSubagentTool(rawRounds[segCursor]?.tool_id)) {
                  const runIndices: number[] = [];
                  let j = segCursor;
                  while (j < proj.rows.length && isSubagentTool(rawRounds[j]?.tool_id)) {
                    runIndices.push(j);
                    j += 1;
                  }
                  if (runIndices.length >= 2) {
                    segments.push({
                      kind: "subagent_group",
                      groupKey: rawRounds[segCursor]?.call_id || `subagent-group-${segCursor}`,
                      rowIndices: runIndices,
                    });
                  } else {
                    segments.push({ kind: "single", rowIndex: segCursor });
                  }
                  segCursor = j;
                } else {
                  segments.push({ kind: "single", rowIndex: segCursor });
                  segCursor += 1;
                }
              }

              const ariaSep = locale === "zh-CN" ? "，" : locale === "ja" ? "、" : ", ";

              const renderToolRow = (row: (typeof proj.rows)[number], rIdx: number) => {
                const rawRound = rawRounds[rIdx];
                const toolId = rawRound?.tool_id;
                const isLocalExecution = isLocalControlledExecutionTool(toolId);
                const isFileRead = isFileReadOrInspectTool(toolId);
                const localScopeLabel = isLocalExecution
                  ? t("agent.toolSteps.localControlledScope")
                  : null;
                const rowStatusLabel = t(resolveAgentStatusPresentation(row.status).labelKey);
                const isRowDetailOpen = toggledRowIndices.has(rIdx) ? !isDetailed : isDetailed;
                const rawRec = rawRound as Record<string, unknown> | undefined;
                const exportCard =
                  rawRec && typeof rawRec.export_card === "object" && rawRec.export_card
                    ? (rawRec.export_card as { filename?: unknown })
                    : null;
                const exportedFilename =
                  exportCard && typeof exportCard.filename === "string" ? exportCard.filename : "";
                const targetLabel =
                  row.targetLabel ??
                  (typeof rawRec?.target_label === "string" && rawRec.target_label.trim()
                    ? rawRec.target_label.trim()
                    : null);
                const inputSummary =
                  row.inputSummary ??
                  (typeof rawRec?.input_summary === "string" && rawRec.input_summary.trim()
                    ? rawRec.input_summary.trim()
                    : null);
                const commandPreview = isLocalExecution
                  ? inputSummary ?? targetLabel
                  : null;
                const outputSummary =
                  row.outputSummary ??
                  (typeof rawRec?.output_summary === "string" && rawRec.output_summary.trim()
                    ? rawRec.output_summary.trim()
                    : null);
                const geoComputeOutput =
                  parseGeoComputeOutput(rawRec?.geo_compute_output) ??
                  parseGeoComputeOutput(rawRec?.output) ??
                  parseGeoComputeOutput(rawRec?.result) ??
                  parseGeoComputeOutput(outputSummary);
                const geoComputeScriptPath = geoComputeOutput?.script?.rel_path?.trim() || null;
                const displayBrief =
                  row.summaryZh || geoComputeScriptPath || resolveToolDefaultBrief(toolId, locale);
                const rawRoundWithSources = rawRound as StreamToolRoundPayload | undefined;
                const rowWebSources = Array.isArray(rawRoundWithSources?.web_sources)
                  ? rawRoundWithSources.web_sources
                  : [];
                const hasExpandableDetail = Boolean(
                  inputSummary ||
                    outputSummary ||
                    geoComputeOutput ||
                    rowWebSources.length > 0 ||
                    (row.summaryZh && row.summaryZh.trim().length > 0) ||
                    (displayBrief && displayBrief.trim().length > 0)
                );
                const canLocate = Boolean(
                  onLocateOnMap && canLocateToolRoundOnMap(rawRound, row.status)
                );
                const conciseFileTarget = isFileRead
                  ? extractConciseFileLabel(targetLabel)
                  : null;
                const readFileTemplate = conciseFileTarget
                  ? t("agent.toolSteps.readFileSummary", { name: "__EO_FILE__" })
                  : null;
                const [readPrefix, readSuffix] = readFileTemplate
                  ? readFileTemplate.split("__EO_FILE__")
                  : ["", ""];
                const fullRowTooltip = conciseFileTarget
                  ? t("agent.toolSteps.readFileSummary", { name: targetLabel || conciseFileTarget })
                  : [row.name_zh, commandPreview || targetLabel || displayBrief]
                      .filter(Boolean)
                      .join(" · ");

                return (
                  <div
                    key={rIdx}
                    data-testid="eo-chat-event-item"
                    data-timeline-kind={isSubagentTool(toolId) ? "subagent" : isFileRead ? "file_read" : "tool"}
                    data-tool-id={toolId}
                    data-tool-status={row.status}
                    style={{ "--sp-step-idx": rIdx } as React.CSSProperties}
                    className={cn(
                      "sp-tool-step-card relative flex items-start gap-2 rounded-md px-1.5 -ml-1.5 py-0.5 text-[12.5px] leading-5 transition-colors duration-150",
                      "hover:bg-black/[0.03] dark:hover:bg-white/[0.04]",
                      row.status === "running" && "sp-task-shimmer-line bg-black/[0.02] dark:bg-white/[0.03]"
                    )}
                  >
                    {/* 统一 14px 单色语义图标列（与思考行 Brain 严格垂直对齐） */}
                    <div className="flex h-5 w-3.5 shrink-0 items-center justify-center">
                      {renderToolSemanticGlyph(toolId, {
                        status: row.status,
                        resultCount: rawRound?.result_count,
                        className: "h-3.5 w-3.5 shrink-0 text-zinc-500 dark:text-zinc-400",
                      })}
                    </div>

                    {/* 单行简洁摘要 + 右侧轻量化耗时与折叠箭头 */}
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center justify-between gap-2 min-h-[22px]">
                        {(() => {
                          const triggerInner = (
                            <>
                              <div
                                title={fullRowTooltip}
                                className="flex items-center gap-1.5 min-w-0 flex-1"
                              >
                                {conciseFileTarget ? (
                                  <span className="inline-flex items-baseline gap-0.5 min-w-0 truncate text-zinc-700 dark:text-zinc-300">
                                    {readPrefix && (
                                      <span className="shrink-0 text-zinc-600 dark:text-zinc-400">
                                        {readPrefix}
                                      </span>
                                    )}
                                    <span
                                      data-testid="agent-tool-target-label"
                                      title={targetLabel ?? conciseFileTarget}
                                      className="min-w-0 truncate font-mono text-[12px] text-zinc-800 dark:text-zinc-200"
                                    >
                                      {conciseFileTarget}
                                    </span>
                                    {readSuffix && (
                                      <span className="shrink-0 text-zinc-600 dark:text-zinc-400">
                                        {readSuffix}
                                      </span>
                                    )}
                                  </span>
                                ) : (
                                  <>
                                    <span
                                      title={row.name_zh}
                                      className="max-w-64 min-w-0 truncate font-normal text-zinc-700 dark:text-zinc-300"
                                    >
                                      {row.name_zh}
                                    </span>
                                    {localScopeLabel && (
                                      <span
                                        data-testid="agent-tool-local-scope"
                                        title={localScopeLabel}
                                        className="inline-flex max-w-36 shrink-0 items-center gap-1 text-xs text-zinc-500 dark:text-zinc-400"
                                      >
                                        <LockKeyhole className="h-3 w-3 shrink-0 text-zinc-400 dark:text-zinc-500" />
                                        <span className="truncate">{localScopeLabel}</span>
                                      </span>
                                    )}
                                    {commandPreview && (
                                      <code
                                        data-testid="agent-tool-command-preview"
                                        title={commandPreview}
                                        className="max-w-72 min-w-0 truncate font-mono text-xs text-zinc-600 dark:text-zinc-400"
                                      >
                                        {commandPreview}
                                      </code>
                                    )}
                                    {targetLabel && (
                                      <code
                                        data-testid="agent-tool-target-label"
                                        title={targetLabel}
                                        className="max-w-64 min-w-0 truncate font-mono text-xs text-zinc-700 dark:text-zinc-300"
                                      >
                                        {targetLabel}
                                      </code>
                                    )}
                                    {isDetailed && toolId && (
                                      <code
                                        title={toolId}
                                        className="max-w-44 truncate font-mono text-xs text-zinc-500 dark:text-zinc-400"
                                      >
                                        {toolId}
                                      </code>
                                    )}
                                    {!isRowDetailOpen && displayBrief && !commandPreview && !targetLabel && (
                                      <span className="min-w-0 truncate text-zinc-500 dark:text-zinc-400">
                                        {displayBrief}
                                      </span>
                                    )}
                                  </>
                                )}
                                {row.status === "failed" && (
                                  <span className="shrink-0 text-xs text-zinc-500 dark:text-zinc-400 underline decoration-zinc-400/50 underline-offset-2">
                                    {t("agent.status.failure")}
                                  </span>
                                )}
                                {row.status === "running" && (
                                  <span className="shrink-0 text-xs text-zinc-500 dark:text-zinc-400">
                                    {t("agent.status.running")}
                                  </span>
                                )}
                              </div>

                              <div className="flex items-center gap-2 text-xs text-zinc-400 dark:text-zinc-500 shrink-0 tabular-nums">
                                {row.resultCountZh && (
                                  <span className="text-zinc-500 dark:text-zinc-400 tabular-nums">
                                    {row.resultCountZh}
                                  </span>
                                )}
                                <span
                                  data-testid="agent-tool-left-duration"
                                  className="shrink-0 text-right font-mono text-xs tabular-nums text-zinc-400 dark:text-zinc-500"
                                >
                                  {row.durationZh
                                    ? renderWidthLockedTimerText(row.durationZh)
                                    : row.status === "running"
                                      ? "…"
                                      : ""}
                                </span>
                                {isDetailed && row.timeZh && <span>{row.timeZh}</span>}

                                {hasExpandableDetail && (
                                  <ChevronRight
                                    className={cn(
                                      "h-3 w-3 text-zinc-400 dark:text-zinc-500 transition-transform duration-150 shrink-0",
                                      isRowDetailOpen && "rotate-90"
                                    )}
                                  />
                                )}

                                <AgentToolStepStatus
                                  status={row.status}
                                  freshlyDone={freshlyDoneRowKeys.has(rawRound?.call_id || `row-${rIdx}`)}
                                />
                              </div>
                            </>
                          );
                          return hasExpandableDetail ? (
                            <button
                              type="button"
                              onClick={() => toggleRowDetail(rIdx)}
                              aria-expanded={isRowDetailOpen}
                              aria-label={[row.name_zh, rowStatusLabel, localScopeLabel].filter(Boolean).join(ariaSep)}
                              data-testid="agent-tool-row-trigger"
                              className="flex min-w-0 flex-1 items-center justify-between gap-2 text-left cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-sp-accent rounded"
                            >
                              {triggerInner}
                            </button>
                          ) : (
                            <div
                              data-testid="agent-tool-row-trigger"
                              className="flex min-w-0 flex-1 items-center justify-between gap-2"
                            >
                              {triggerInner}
                            </div>
                          );
                        })()}

                        {canLocate && rawRound && (
                          <div className="flex items-center gap-1.5 shrink-0">
                            <button
                              type="button"
                              data-testid="btn-tool-locate-map"
                              onClick={(e) => {
                                e.stopPropagation();
                                onLocateOnMap?.(rawRound);
                              }}
                              className="inline-flex items-center gap-1 rounded-full border border-black/10 dark:border-white/10 bg-transparent px-2 py-0.5 text-xs font-normal text-zinc-600 dark:text-zinc-300 hover:text-zinc-900 dark:hover:text-zinc-100 hover:bg-black/[0.04] dark:hover:bg-white/[0.06] cursor-pointer select-none"
                            >
                              <MapPin className={cn("h-3 w-3 shrink-0", EO_MONOCHROME_ICON_CLASS)} />
                              <span>{t("agent.toolSteps.locateOnMap")}</span>
                            </button>
                          </div>
                        )}
                      </div>

                      <CollapsiblePanel
                        open={Boolean(
                          (isRowDetailOpen || Boolean(geoComputeOutput)) &&
                            (inputSummary ||
                              outputSummary ||
                              geoComputeOutput ||
                              displayBrief ||
                              row.summaryZh ||
                              rowWebSources.length > 0)
                        )}
                        duration="fast"
                      >
                        <div
                          data-testid="agent-tool-row-detail-drawer"
                          className="mt-1 mb-1.5 rounded-md border border-black/[0.08] dark:border-white/[0.08] bg-black/[0.02] dark:bg-white/[0.03] px-2.5 py-2 space-y-1 text-[12px] leading-relaxed text-zinc-600 dark:text-zinc-300 break-words whitespace-normal select-text"
                        >
                          {geoComputeOutput ? (
                            <GeoComputeCard
                              output={geoComputeOutput}
                              onOpenLineage={onOpenLineage}
                              onOpenInCodeRunner={onOpenGeoComputeInCodeRunner}
                            />
                          ) : (
                            <>
                              {inputSummary && (
                                <div>
                                  <span className="font-medium text-zinc-500 dark:text-zinc-400 mr-1.5">
                                    {t("agent.toolSteps.inputParamsLabel")}
                                  </span>
                                  <code className="font-mono break-all text-zinc-800 dark:text-zinc-200">
                                    {inputSummary}
                                  </code>
                                </div>
                              )}
                              {(outputSummary || displayBrief) && (
                                <div>
                                  <span className="font-medium text-zinc-500 dark:text-zinc-400 mr-1.5">
                                    {t("agent.toolSteps.outputResultLabel")}
                                  </span>
                                  <span className="text-zinc-800 dark:text-zinc-200">
                                    {outputSummary || displayBrief}
                                  </span>
                                </div>
                              )}
                            </>
                          )}
                          {rowWebSources.length > 0 && (
                            <div className="flex flex-wrap gap-1 pt-1">
                              {rowWebSources.map((src) => (
                                <button
                                  key={src.source_id}
                                  type="button"
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    if (/^https?:\/\//i.test(src.url)) {
                                      void openExternalUrl(src.url);
                                    }
                                  }}
                                  title={`${src.title} — ${src.url}`}
                                  className="inline-flex items-center gap-1 rounded border border-black/10 dark:border-white/10 bg-transparent px-1.5 py-0.5 text-xs text-zinc-600 dark:text-zinc-300 hover:text-zinc-900 dark:hover:text-zinc-100 cursor-pointer"
                                >
                                  <code className="font-mono text-xs font-medium text-zinc-800 dark:text-zinc-200">
                                    [{src.source_id}]
                                  </code>
                                  <span className="max-w-36 truncate">{src.domain}</span>
                                  <ExternalLink className="h-2.5 w-2.5 shrink-0" aria-hidden="true" />
                                </button>
                              ))}
                            </div>
                          )}
                        </div>
                      </CollapsiblePanel>
                      {exportedFilename && (
                        <div
                          data-testid="agent-tool-file-activity"
                          className="mt-1 flex min-w-0 items-center gap-1.5 text-[12px] text-zinc-500 dark:text-zinc-400"
                        >
                          <FileText className="h-3 w-3 shrink-0" aria-hidden="true" />
                          <span className="truncate" title={exportedFilename}>
                            {t("agent.exportedFile.activity", { name: exportedFilename })}
                          </span>
                        </div>
                      )}
                    </div>
                  </div>
                );
              };

              return segments.map((seg) => {
                if (seg.kind === "single") {
                  return renderToolRow(proj.rows[seg.rowIndex], seg.rowIndex);
                }
                const subagentRunningCount = seg.rowIndices.filter(
                  (idx) => proj.rows[idx]?.status === "running"
                ).length;
                const subagentFailedCount = seg.rowIndices.filter(
                  (idx) => proj.rows[idx]?.status === "failed"
                ).length;
                const subagentDoneCount = Math.max(
                  0,
                  seg.rowIndices.length - subagentRunningCount - subagentFailedCount
                );
                const subagentDurationMs = computeSubagentGroupWallClockMs(
                  seg.rowIndices.map((idx) => rawRounds[idx])
                );
                const subagentSummaryParts = [
                  t("agent.toolSteps.subagentGroupSummary", { count: seg.rowIndices.length }),
                  ...(subagentRunningCount > 0
                    ? [t("agent.toolSteps.subagentRunningCount", { count: subagentRunningCount })]
                    : []),
                  ...(subagentDoneCount > 0 && subagentRunningCount === 0
                    ? [t("agent.toolSteps.subagentDoneCount", { count: subagentDoneCount })]
                    : []),
                  ...(subagentFailedCount > 0
                    ? [t("agent.toolSteps.subagentFailedCount", { count: subagentFailedCount })]
                    : []),
                  ...(subagentDurationMs > 0
                    ? [formatWorkElapsed(subagentDurationMs, t, subagentRunningCount > 0)]
                    : []),
                ];
                const subagentGroupSummaryText = subagentSummaryParts.join(" · ");
                const isGroupExpanded = expandedSubagentGroups.has(seg.groupKey);

                return (
                  <div
                    key={seg.groupKey}
                    data-testid="agent-subagent-group"
                    className="flex flex-col w-full"
                  >
                    <button
                      type="button"
                      data-testid="agent-subagent-group-toggle"
                      aria-expanded={isGroupExpanded}
                      title={subagentGroupSummaryText}
                      onClick={() => toggleSubagentGroup(seg.groupKey)}
                      className={cn(
                        "group inline-flex items-center gap-2 min-h-[26px] py-0.5 px-1.5 -ml-1.5 rounded-md text-left w-fit max-w-full cursor-pointer select-none",
                        "text-[12.5px] leading-5 text-zinc-700 dark:text-zinc-300",
                        "hover:text-zinc-900 dark:hover:text-zinc-100",
                        "hover:bg-black/[0.03] dark:hover:bg-white/[0.04]",
                        "transition-colors duration-150"
                      )}
                    >
                      <Bot
                        className="h-3.5 w-3.5 shrink-0 stroke-[1.7] text-zinc-500 dark:text-zinc-400"
                        aria-hidden="true"
                      />
                      <span className="truncate">{subagentGroupSummaryText}</span>
                      <ChevronRight
                        className={cn(
                          "h-3 w-3 shrink-0 text-zinc-400 dark:text-zinc-500 transition-transform duration-150",
                          isGroupExpanded && "rotate-90"
                        )}
                        aria-hidden="true"
                      />
                    </button>
                    {isGroupExpanded && (
                      <div className="ml-[6px] border-l border-black/10 dark:border-white/10 pl-3.5 pt-0.5 flex flex-col gap-0.5">
                        {seg.rowIndices.map((idx) => renderToolRow(proj.rows[idx], idx))}
                      </div>
                    )}
                  </div>
                );
              });
            })()}
          </div>
        </div>
      </CollapsiblePanel>
      {collapsedGeoComputeOutputs.length > 0 && (
        <div className="mt-1 space-y-2">
          {collapsedGeoComputeOutputs.map((out) => (
            <GeoComputeCard
              key={`${out.workspace_id}:${out.run_id}`}
              output={out}
              onOpenLineage={onOpenLineage}
              onOpenInCodeRunner={onOpenGeoComputeInCodeRunner}
            />
          ))}
        </div>
      )}
    </div>
  );
}
