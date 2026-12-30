/**
 * AgentPlanCard.tsx
 * Agent 计划卡独立组件（支持自动执行徽章、模式名称、专属工具语义图标与步骤检索披露）
 * 规范：v3-contracts.ts、EOStage 权限三档规范
 */

import React from "react";
import { Globe } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import type { StreamPlanCardItem } from "../../shell/api/agentStreamLogic";
import { resolveAgentToolDisplayName } from "../../shell/api/agentLogic";
import { projectApproval } from "../../shell/api/approvalLogic";
import { disclosureLine } from "../../shell/api/planDisclosure";
import {
  classifyPlanKind,
  projectPlanStepStatus,
  planStepStatusLabelZh,
} from "../../shell/api/agentConversationLogic";
import { renderToolSemanticGlyph } from "./agent/agentToolSemantics";
import {
  AgentStatusIcon,
  resolveAgentStatusPresentation,
  resolvePlanHeaderStatus,
} from "./agent/agentStatusPresentation";

export interface AgentPlanCardProps {
  item: StreamPlanCardItem;
  sourceNames?: Readonly<Record<string, string>>;
  progressStatus?: string | null;
  progressCode?: string | null;
  /** 按步骤索引投影的独立状态数组（由 projectPlanStepStatuses 计算）；优先于全局 progressStatus */
  stepStatuses?: ReadonlyArray<string>;
}

export function AgentPlanCard({
  item,
  sourceNames,
  progressStatus = null,
  progressCode = null,
  stepStatuses,
}: AgentPlanCardProps) {
  const { t, locale } = useI18n();
  const approvalProj = projectApproval(
    item.approval,
    item.auto_executed
  );
  const isAuto = approvalProj.kind === "auto";
  const effectiveStepStatuses = item.steps.map((st, sIdx) =>
    stepStatuses && typeof stepStatuses[sIdx] === "string"
      ? stepStatuses[sIdx]
      : projectPlanStepStatus(st.status, progressStatus, progressCode)
  );
  const isRunning = effectiveStepStatuses.some((status) => status === "running");
  const headerStatus = resolvePlanHeaderStatus(effectiveStepStatuses);
  const headerStatusLabel = t(resolveAgentStatusPresentation(headerStatus).labelKey);
  const planKind = classifyPlanKind(item.steps);
  const planTitle =
    planKind === "export"
      ? t("agent.plan.exportTitle")
      : planKind === "mixed"
        ? t("agent.plan.mixedTitle")
        : t("agent.plan.retrievalTitle");

  return (
    <div
      data-testid="eo-plan-card"
      className={cn(
        "cds-decision-card",
        isRunning ? "eo-concentric-band eo-artifact-card-pulse" : "eo-concentric-neutral",
        "w-full"
      )}
      aria-label={t("agent.planCard.ariaLabel")}
    >
      {/* Concentric Top Eyebrow Header */}
      <div className="cds-decision-header flex items-center justify-between gap-2 px-3 py-1.5">
        <div className="flex min-w-0 items-center gap-2">
          <AgentStatusIcon
            status={headerStatus}
            label={headerStatusLabel}
            animated={false}
          />
          <span className="truncate text-xs font-semibold text-sp-text tracking-tight">
            {planTitle}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <span className="text-xs font-mono text-sp-text-muted tabular-nums">
            {t("agent.planCard.stepsCount", { count: item.steps.length })}
          </span>
          {isAuto && (
            <>
              <span className="rounded-full bg-sp-card text-sp-text-secondary border border-sp-line px-2 py-0.5 text-xs font-medium">
                {t("agent.planCard.autoExecuted")}
              </span>
              {approvalProj.modeLabel && (
                <span className="rounded-full bg-sp-card text-sp-text-secondary border border-sp-line px-2 py-0.5 text-xs font-medium">
                  {approvalProj.modeLabel}
                </span>
              )}
            </>
          )}
        </div>
      </div>

      {/* Concentric Inner Surface */}
      <div className={cn("eo-concentric-inner p-3 space-y-1", isRunning && "eo-artifact-card-pulse")}>
        {item.steps.map((st, sIdx) => {
          const disclosureText = disclosureLine(st.disclosure, sourceNames);
          const effectiveStatus = effectiveStepStatuses[sIdx] ?? "pending";
          const statusLabel = planStepStatusLabelZh(effectiveStatus);
          return (
            <div
              key={sIdx}
              data-tool-id={st.tool_id}
              className={cn(
                "sp-row-balanced flex items-start justify-between gap-2 rounded-[7px] px-2.5 text-xs transition-colors hover:bg-sp-hover",
                effectiveStatus === "running" && "sp-task-shimmer-line"
              )}
            >
              <div className="flex items-start gap-2 min-w-0 flex-1">
                <span className="mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center">
                  {renderToolSemanticGlyph(st.tool_id, {
                    status: effectiveStatus,
                    className: "h-3.5 w-3.5 shrink-0",
                  })}
                </span>
                <div className="flex flex-col gap-0.5 min-w-0 flex-1">
                  <span className="text-sp-text font-medium break-words">
                    {locale === "zh-CN"
                      ? st.label_zh || resolveAgentToolDisplayName(st.tool_id)
                      : resolveAgentToolDisplayName(st.tool_id)}
                  </span>
                  {disclosureText && (
                    <div className="flex items-center gap-1 text-xs text-sp-text-muted break-words">
                      <Globe className="h-3 w-3 shrink-0" aria-hidden="true" />
                      <span>{disclosureText}</span>
                    </div>
                  )}
                </div>
              </div>
              <span
                className={cn(
                  "inline-flex items-center gap-1 text-xs shrink-0 whitespace-nowrap tabular-nums",
                  effectiveStatus === "done" || effectiveStatus === "approved"
                    ? "text-sp-success-text font-medium"
                    : effectiveStatus === "failed" || effectiveStatus === "rejected"
                    ? "text-sp-danger-text font-medium"
                    : effectiveStatus === "expired" || effectiveStatus === "interrupted"
                    ? "text-sp-warning-text font-medium"
                    : effectiveStatus === "running"
                    ? "text-sp-accent font-medium"
                    : "text-sp-text-muted"
                )}
              >
                {effectiveStatus === "running" ? (
                  <span
                    data-testid="plan-step-quiet-dots"
                    className="timeline-quiet-dots"
                    aria-hidden="true"
                  >
                    <span />
                    <span />
                    <span />
                  </span>
                ) : (
                  <AgentStatusIcon status={effectiveStatus} label={statusLabel} />
                )}
                <span>{statusLabel}</span>
              </span>
            </div>
          );
        })}
      </div>
    </div>
  );
}
