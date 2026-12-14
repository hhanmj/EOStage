import React from "react";
import {
  Check,
  CircleAlert,
  CirclePause,
  CircleQuestionMark,
  CircleSlash,
  Clock3,
  Loader2,
  Pause,
  Replace,
  ShieldAlert,
  ShieldCheck,
  ShieldMinus,
  ShieldQuestion,
  ShieldX,
  Zap,
  type LucideIcon,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n, type MessageKey } from "@/i18n";
import { Badge } from "@/components/ui/badge";

export type AgentStatusTone = "neutral" | "info" | "success" | "warning" | "danger";

export interface AgentStatusPresentation {
  icon: LucideIcon;
  tone: AgentStatusTone;
  labelKey: MessageKey;
}

const STATUS_PRESENTATION: Readonly<Record<string, AgentStatusPresentation>> = {
  pending: { icon: Clock3, tone: "warning", labelKey: "agent.status.pending" },
  queued: { icon: Clock3, tone: "neutral", labelKey: "agent.status.queued" },
  manual: { icon: ShieldQuestion, tone: "warning", labelKey: "agent.confirm.pending" },
  approval_pending: { icon: ShieldQuestion, tone: "warning", labelKey: "agent.confirm.pending" },
  approval_required: { icon: ShieldQuestion, tone: "warning", labelKey: "agent.confirm.pending" },
  running: { icon: Loader2, tone: "info", labelKey: "agent.status.running" },
  transferring: { icon: Zap, tone: "info", labelKey: "agent.status.transferring" },
  paused: { icon: Pause, tone: "warning", labelKey: "agent.status.paused" },
  done: { icon: Check, tone: "success", labelKey: "agent.status.completed" },
  completed: { icon: Check, tone: "success", labelKey: "agent.status.completed" },
  succeeded: { icon: Check, tone: "success", labelKey: "agent.status.completed" },
  success: { icon: Check, tone: "success", labelKey: "agent.status.completed" },
  approved: { icon: ShieldCheck, tone: "success", labelKey: "agent.status.approved" },
  auto_by_mode: { icon: ShieldCheck, tone: "neutral", labelKey: "agent.confirm.autoExecuted" },
  failed: { icon: CircleAlert, tone: "danger", labelKey: "agent.status.failed" },
  failure: { icon: CircleAlert, tone: "danger", labelKey: "agent.status.failure" },
  error: { icon: CircleAlert, tone: "danger", labelKey: "agent.status.failed" },
  cancelled: { icon: CircleSlash, tone: "neutral", labelKey: "agent.status.cancelled" },
  canceled: { icon: CircleSlash, tone: "neutral", labelKey: "agent.status.cancelled" },
  interrupted: { icon: CirclePause, tone: "warning", labelKey: "agent.status.interrupted" },
  rejected: { icon: ShieldX, tone: "danger", labelKey: "agent.status.rejected" },
  denied: { icon: ShieldX, tone: "danger", labelKey: "agent.status.rejected" },
  refused_forbidden: { icon: ShieldX, tone: "danger", labelKey: "agent.status.rejected" },
  forbidden: { icon: ShieldX, tone: "danger", labelKey: "agent.status.rejected" },
  expired: { icon: ShieldMinus, tone: "warning", labelKey: "agent.status.expired" },
  superseded: { icon: Replace, tone: "neutral", labelKey: "agent.confirm.superseded" },
  closed: { icon: ShieldMinus, tone: "neutral", labelKey: "agent.status.expired" },
  unknown: { icon: CircleQuestionMark, tone: "neutral", labelKey: "agent.status.unknown" },
};

const TONE_CLASS: Readonly<Record<AgentStatusTone, string>> = {
  neutral: "border-sp-line bg-sp-surface-muted text-sp-text-secondary",
  info: "border-sp-line bg-sp-hover text-sp-accent-strong",
  success: "border-transparent bg-sp-success-bg text-sp-success-text",
  warning: "border-transparent bg-sp-warning-bg text-sp-warning-text",
  danger: "border-transparent bg-sp-danger-bg text-sp-danger-text",
};

export function resolveAgentStatusPresentation(status: string | null | undefined): AgentStatusPresentation {
  return STATUS_PRESENTATION[(status ?? "").trim().toLowerCase()] ?? STATUS_PRESENTATION.unknown;
}

export function resolvePlanHeaderStatus(statuses: readonly string[]): string {
  if (statuses.some((status) => status === "running")) return "running";
  if (statuses.some((status) => status === "failed")) return "failed";
  if (statuses.some((status) => status === "rejected" || status === "denied")) return "rejected";
  if (statuses.some((status) => status === "expired")) return "expired";
  if (statuses.length > 0 && statuses.every((status) => status === "done" || status === "approved" || status === "completed")) {
    return "completed";
  }
  if (
    statuses.length > 0 &&
    statuses.every(
      (status) =>
        status === "done" ||
        status === "approved" ||
        status === "completed" ||
        status === "cancelled" ||
        status === "canceled" ||
        status === "interrupted"
    ) &&
    statuses.some(
      (status) => status === "cancelled" || status === "canceled" || status === "interrupted"
    )
  ) {
    // 终止态优先于 pending 兜底：已停止的计划不能被头部展示为等待执行；
    // 中断比取消更具信息量，混合时以中断为准。
    return statuses.some((status) => status === "interrupted") ? "interrupted" : "cancelled";
  }
  return "pending";
}

export const PERMISSION_MODE_ICONS = {
  confirm_changes: ShieldQuestion,
  auto_approve: ShieldCheck,
  full_access: ShieldAlert,
} as const satisfies Record<string, LucideIcon>;

export function AgentStatusIcon({
  status,
  label,
  className,
  iconClassName,
  animated = true,
  testId,
}: {
  status: string;
  label?: string;
  className?: string;
  iconClassName?: string;
  animated?: boolean;
  testId?: string;
}) {
  const presentation = resolveAgentStatusPresentation(status);
  const Icon = presentation.icon;
  const running = status === "running" && animated;
  return (
    <span
      data-agent-status={status}
      data-status-tone={presentation.tone}
      data-testid={testId}
      className={cn("inline-flex shrink-0 items-center justify-center", className)}
      role={label ? "img" : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
    >
      <Icon
        className={cn(
          "h-3.5 w-3.5 shrink-0 stroke-[1.8]",
          running && "animate-spin motion-reduce:animate-none",
          iconClassName
        )}
        aria-hidden="true"
      />
    </span>
  );
}

export function AgentStatusBadge({
  status,
  label,
  className,
  testId,
}: {
  status: string;
  label?: string;
  className?: string;
  testId?: string;
}) {
  const { t } = useI18n();
  const presentation = resolveAgentStatusPresentation(status);
  const Icon = presentation.icon;
  const text = label ?? t(presentation.labelKey);
  return (
    <Badge
      variant="neutral"
      data-testid={testId}
      data-agent-status={status}
      data-status-tone={presentation.tone}
      className={cn("rounded-sp-sm px-2 py-0.5", TONE_CLASS[presentation.tone], className)}
    >
      <Icon
        className={cn(
          "h-3 w-3 shrink-0 stroke-[1.8]",
          status === "running" && "animate-spin motion-reduce:animate-none"
        )}
        aria-hidden="true"
      />
      <span>{text}</span>
    </Badge>
  );
}

export function AgentToolStepStatus({
  status,
  freshlyDone = false,
}: {
  status: string;
  freshlyDone?: boolean;
}) {
  const { t } = useI18n();
  const presentation = resolveAgentStatusPresentation(status);
  const label = t(presentation.labelKey);

  if (status !== "running" && status !== "done") {
    return (
      <AgentStatusIcon
        status={status}
        label={label}
        testId="agent-tool-step-status"
      />
    );
  }

  return (
    <span
      role="img"
      aria-label={label}
      data-testid="agent-tool-step-morph"
      data-state={status === "done" ? "done" : "running"}
      className="sp-action-icon-morph inline-flex shrink-0 items-center justify-center"
    >
      <Loader2
        className={cn(
          "h-3.5 w-3.5 animate-spin motion-reduce:animate-none",
          EO_STATUS_ICON_CLASS,
          status === "running" ? "is-shown" : "is-hidden"
        )}
        aria-hidden="true"
      />
      <svg
        viewBox="0 0 16 16"
        fill="none"
        className={cn(
          "h-3.5 w-3.5",
          EO_STATUS_ICON_CLASS,
          status === "done" ? "is-shown" : "is-hidden"
        )}
        aria-hidden="true"
      >
        <path
          d="M3.5 8.5L6.5 11.5L12.5 4.5"
          stroke="currentColor"
          strokeWidth="1.6"
          strokeLinecap="round"
          strokeLinejoin="round"
          className={status === "done" && freshlyDone ? "sp-check-draw" : undefined}
        />
      </svg>
    </span>
  );
}

const EO_STATUS_ICON_CLASS = "text-sp-text-muted";
