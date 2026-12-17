/**
 * AgentConclusionCard.tsx
 * Agent 结论卡组件：
 * - 顶部：思考过程折叠条 / 本轮思考用时标题
 * - 中部：Markdown 结论正文 + 可选关联任务卡 +（仅当存在真实引用凭据时）精简引用溯源折叠行
 * - 底部：纯图标单行操作栏（复制、重试、悬停用量图标）
 */

import React, { useMemo, useState } from "react";
import { ChevronRight, ExternalLink, ShieldCheck } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { openExternalUrl } from "@/lib/bridge";
import type { StreamConclusionItem } from "@/shell/api/agentStreamLogic";
import type { ApplicationTask } from "@/shell/api/types";
import type { AgentExportCard } from "@/lib/generated/v3-contracts";
import {
  projectEvidence,
  buildTaskCardModels,
  evidenceSummary,
} from "@/shell/api/agentConversationLogic";
import { splitConclusionJsonBlock } from "@/shell/api/conclusionBodyLogic";
import { splitInlineThink } from "@/shell/api/agentThinkSplitLogic";
import { AgentTaskCard } from "./AgentTaskCard";
import { AgentExportedFileResults } from "./ExportedFileCard";
import { AgentMarkdownRenderer } from "./agent/AgentMarkdownRenderer";
import { AgentThinkingCard } from "./agent/AgentThinkingCard";
import {
  AgentMessageActionBar,
  type ActionBarCitationEvidence,
} from "./agent/AgentMessageActionBar";
import type { RunUsageDetailState } from "./agentRunUsageHooks";

export interface AgentConclusionCardProps {
  item: StreamConclusionItem;
  exportedFiles?: readonly AgentExportCard[];
  agentTasks?: ApplicationTask[];
  isEvidenceExpanded?: boolean;
  onToggleEvidenceExpand?: (runId: string) => void;
  onTaskAction?: (
    taskId: string,
    revision: number,
    action: "pause" | "resume" | "cancel" | "retry"
  ) => Promise<void>;
  showActionBar?: boolean;
  evidenceOnly?: boolean;
  turnIndex?: number;
  isRunning?: boolean;
  onRetryTurn?: (runId?: string, turnIndex?: number) => void | Promise<void>;
  onStopRun?: (runId?: string) => void | Promise<void>;
  onCopy?: (cleanText: string) => void;
  fallbackDurationMs?: number | null;
  suppressThinkingHeader?: boolean;
  usageTotal?: unknown;
  usageDetail?: RunUsageDetailState;
  onRequestUsageDetail?: () => void;
  batchLabelsById?: Readonly<Record<string, string>>;
  onSelectBatchRef?: (batchId: string) => void;
}

const RAW_BATCH_UUID_RE = /^(?:批次\s*#?)?batch-[0-9a-f-]{16,}$/i;
const RAW_TASK_UUID_RE = /^(?:任务\s*#?)?task-[0-9a-f-]{12,}$/i;

function formatHumanEvidenceRefLabel(
  rf: { kind: string; id: string; label: string; responseZh: string | null },
  index: number,
  batchLabelsById: Readonly<Record<string, string>> | undefined,
  agentTasks: ApplicationTask[]
): string {
  const rawLabel = (rf.label || "").trim();
  if (rf.kind === "batch") {
    const mapped = batchLabelsById?.[rf.id]?.trim();
    if (mapped) return mapped;
    if (rawLabel && !RAW_BATCH_UUID_RE.test(rawLabel)) {
      return rawLabel;
    }
    return rf.responseZh
      ? `数据检索记录 #${index + 1}（${rf.responseZh}）`
      : `数据检索记录 #${index + 1}`;
  }
  if (rf.kind === "task") {
    const matched = agentTasks.find(
      (tk) => tk.task_id === rf.id || (tk as { id?: string }).id === rf.id
    );
    if (matched?.name?.trim()) {
      return matched.name.trim();
    }
    if (rawLabel && !RAW_TASK_UUID_RE.test(rawLabel)) {
      return rawLabel;
    }
    return `下载任务记录 #${index + 1}`;
  }
  return rawLabel || rf.id;
}

export function AgentConclusionCard({
  item,
  exportedFiles = [],
  agentTasks = [],
  onTaskAction,
  showActionBar,
  evidenceOnly = false,
  turnIndex,
  isRunning = false,
  onRetryTurn,
  onStopRun,
  onCopy,
  fallbackDurationMs = null,
  suppressThinkingHeader = false,
  usageTotal,
  usageDetail,
  onRequestUsageDetail,
  batchLabelsById,
  onSelectBatchRef,
}: AgentConclusionCardProps) {
  const { t } = useI18n();
  const [detailsExpanded, setDetailsExpanded] = useState(false);
  const inlineSplit = splitInlineThink(item.text);
  const { body: conclusionBody, jsonBlocks } = splitConclusionJsonBlock(item.text);
  const resolvedThinkingText =
    typeof item.thinking_text === "string" && item.thinking_text.trim().length > 0
      ? item.thinking_text
      : inlineSplit.thinkingText;

  const effectiveDurationMs =
    typeof item.thinking_ms === "number" && Number.isFinite(item.thinking_ms) && item.thinking_ms > 0
      ? item.thinking_ms
      : fallbackDurationMs;

  const projEvidence = projectEvidence(item);
  const displayEvidenceRefs = useMemo(() => {
    const seen = new Set<string>();
    const out: typeof projEvidence.refs = [];
    for (const rf of projEvidence.refs) {
      const dedupeKey = `${rf.kind}::${rf.id}::${rf.label}`;
      if (seen.has(dedupeKey)) continue;
      seen.add(dedupeKey);
      out.push(rf);
    }
    return out;
  }, [projEvidence.refs]);
  const summary = evidenceSummary(item);
  const citationEvidence: ActionBarCitationEvidence | null = useMemo(() => {
    if (
      projEvidence.status !== "uncited" &&
      (displayEvidenceRefs.length > 0 || (item.claims?.length ?? 0) > 0)
    ) {
      return {
        status: summary.status,
        statusLabel: summary.labelZh,
        count: displayEvidenceRefs.length,
        reason: summary.reasonZh,
        uncitedClaims: summary.uncitedClaims,
        refs: displayEvidenceRefs.map((rf, rIdx) => ({
          label: formatHumanEvidenceRefLabel(rf, rIdx, batchLabelsById, agentTasks),
          kindZh: rf.kind_zh,
          verified: rf.verified,
          reasonZh: rf.reasonZh,
          batchId: rf.kind === "batch" && rf.id ? rf.id : null,
        })),
      };
    }
    return null;
  }, [agentTasks, batchLabelsById, displayEvidenceRefs, item.claims, projEvidence.status, summary]);

  const taskRefs = projEvidence.refs.filter((r) => r.kind === "task");
  const taskModels = buildTaskCardModels(taskRefs, agentTasks);
  const shouldRenderActionBar =
    showActionBar ?? Boolean(onRetryTurn || onStopRun || usageTotal || citationEvidence);

  return (
    <div
      id="agent-conclusion-card"
      data-testid="eo-conclusion-card"
      className="group flex flex-col gap-2.5 w-full select-text"
    >
      {/* 顶部：思考过程折叠条 / 本轮思考耗时 */}
      {!suppressThinkingHeader && (
        <AgentThinkingCard
          status="done"
          thinkingText={resolvedThinkingText}
          durationMs={effectiveDurationMs}
          showElapsedWithoutText
        />
      )}

      {/* 结论 Markdown 正文 */}
      <AgentMarkdownRenderer content={conclusionBody} />

      {/* 宿主机 SourceLedger 核验的外部检索来源胶囊（防模型臆造 URL） */}
      {item.web_sources && item.web_sources.length > 0 && (
        <div
          data-testid="agent-verified-web-sources"
          className="flex flex-col gap-1.5 pt-1"
        >
          <div className="inline-flex items-center gap-1.5 text-xs text-sp-text-secondary">
            <ShieldCheck className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" aria-hidden="true" />
            <span>{t("agent.conclusion.verifiedSources")}</span>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {[...item.web_sources]
              .sort((a, b) => Number(Boolean(b.cited)) - Number(Boolean(a.cited)))
              .map((src) => (
                <button
                  key={src.source_id}
                  type="button"
                  data-testid={`verified-web-source-${src.source_id}`}
                  data-cited={src.cited ? "true" : "false"}
                  title={`${src.title} — ${src.url}`}
                  onClick={() => {
                    if (/^https?:\/\//i.test(src.url)) {
                      void openExternalUrl(src.url);
                    }
                  }}
                  className={cn(
                    "inline-flex max-w-full items-center gap-1.5 rounded-sp-sm border px-2 py-1 text-xs transition-colors cursor-pointer",
                    src.cited
                      ? "border-sp-accent/60 bg-sp-surface text-sp-text hover:border-sp-accent"
                      : "border-sp-line bg-sp-canvas text-sp-text-secondary hover:text-sp-text hover:border-sp-accent/50"
                  )}
                >
                  <code className="font-mono text-xs font-semibold text-sp-text">
                    [{src.source_id}]
                  </code>
                  <span className="max-w-44 truncate">{src.domain}</span>
                  {src.title && src.title !== src.domain && (
                    <span className="max-w-52 truncate text-sp-text-muted">
                      · {src.title}
                    </span>
                  )}
                  {src.fetched && (
                    <span className="rounded-sp-sm border border-sp-line px-1 text-xs text-sp-text-muted">
                      {t("agent.conclusion.fetchedBadge")}
                    </span>
                  )}
                  <ExternalLink className="h-3 w-3 shrink-0 text-sp-text-muted" aria-hidden="true" />
                </button>
              ))}
          </div>
        </div>
      )}

      {/* 最终回复拥有紧凑文件链接与预览入口；工作步骤只记录文件活动 */}
      <AgentExportedFileResults files={exportedFiles} />

      {/* 折叠的重复 JSON 代码块 */}
      {jsonBlocks.length > 0 && (
        <div className="flex flex-col gap-1.5">
          <button
            type="button"
            aria-expanded={detailsExpanded}
            onClick={() => setDetailsExpanded((v) => !v)}
            className="flex items-center gap-1.5 text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer w-fit"
          >
            <ChevronRight
              className={cn(
                "h-3 w-3 text-sp-text-muted transition-transform duration-fast ease-sp",
                detailsExpanded && "rotate-90"
              )}
            />
            <span>{t(detailsExpanded ? "agent.conclusion.collapseDetails" : "agent.conclusion.expandDetails")}</span>
          </button>
          {detailsExpanded && (
            <div className="flex flex-col gap-2">
              {jsonBlocks.map((block, bIdx) => (
                <pre
                  key={bIdx}
                  className="font-mono text-xs text-sp-text-muted bg-sp-canvas border border-sp-line rounded-sp-sm p-2 overflow-x-auto whitespace-pre-wrap break-all m-0 select-text"
                >
                  {block}
                </pre>
              ))}
            </div>
          )}
        </div>
      )}

      {/* 关联任务卡 */}
      {taskModels.length > 0 && (
        <div className="space-y-3 pt-1">
          {taskModels.map((m) => (
            <AgentTaskCard
              key={m.taskId}
              model={m}
              onTaskAction={onTaskAction}
            />
          ))}
        </div>
      )}

      {/* 助手轮次单行纯图标操作栏（复制 · 重试 · 悬停用量图标 · 引用核验图标） */}
      {shouldRenderActionBar && (
        <AgentMessageActionBar
          role="assistant"
          content={conclusionBody}
          runId={item.run_id}
          turnIndex={turnIndex}
          isRunning={isRunning}
          onRetryTurn={onRetryTurn}
          onStopRun={onStopRun}
          onCopy={onCopy}
          usageTotal={usageTotal}
          usageDetail={usageDetail}
          onRequestUsageDetail={onRequestUsageDetail}
          citationEvidence={citationEvidence}
          onSelectBatchRef={onSelectBatchRef}
          evidenceOnly={evidenceOnly}
        />
      )}
    </div>
  );
}
