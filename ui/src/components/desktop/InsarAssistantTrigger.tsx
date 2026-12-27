import { Bot, SlidersHorizontal, Stethoscope } from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { sanitizeInsarLiveContextText } from "@/lib/insarLiveContext";
import { cn } from "@/lib/utils";

export type InsarAssistantScenario =
  | "network"
  | "failed_job"
  | "tropo_mode"
  | "pipeline_error"
  | "interpret_result"
  | "local_qc_diagnose"
  | "local_l2_orchestrate";

export interface InsarAssistantTriggerProps {
  scenario: InsarAssistantScenario;
  onTrigger: () => void;
  disabled?: boolean;
  size?: "xs" | "sm";
  variant?: "subtle" | "danger";
  testId?: string;
  className?: string;
}

const SCENARIO_LABEL_KEY: Record<InsarAssistantScenario, MessageKey> = {
  network: "panels.hyp3.insarAssistantTriggerNetwork",
  failed_job: "panels.hyp3.insarAssistantTriggerFailedJob",
  tropo_mode: "panels.hyp3.insarAssistantTriggerTropoMode",
  pipeline_error: "panels.hyp3.insarAssistantTriggerPipelineError",
  interpret_result: "panels.hyp3.insarAssistantTriggerInterpretResult",
  local_qc_diagnose: "panels.hyp3.insarAssistantTriggerLocalQcDiagnose",
  local_l2_orchestrate: "panels.hyp3.insarAssistantTriggerLocalL2Orchestrate",
};

const SCENARIO_PROMPT_KEY: Record<InsarAssistantScenario, MessageKey> = {
  network: "panels.hyp3.insarAssistantScenarioPromptNetwork",
  failed_job: "panels.hyp3.insarAssistantScenarioPromptFailedJob",
  tropo_mode: "panels.hyp3.insarAssistantScenarioPromptTropoMode",
  pipeline_error: "panels.hyp3.insarAssistantScenarioPromptPipelineError",
  interpret_result: "panels.hyp3.insarAssistantScenarioPromptInterpretResult",
  local_qc_diagnose: "panels.hyp3.insarAssistantScenarioPromptLocalQcDiagnose",
  local_l2_orchestrate: "panels.hyp3.insarAssistantScenarioPromptLocalL2Orchestrate",
};

export function buildInsarScenarioPrompt(
  scenario: InsarAssistantScenario,
  t: ReturnType<typeof useI18n>["t"],
  detail?: string | null,
): string {
  const base = t(SCENARIO_PROMPT_KEY[scenario]);
  const raw = detail?.trim();
  if (!raw) return base;
  const clean = sanitizeInsarLiveContextText(raw, 240).trim();
  if (!clean) return base;
  return `${base}\n\n[Diagnostic summary: ${clean}]`;
}

/**
 * 轻量级 InSAR 上下文诊断触发芯片：
 * 嵌入在关键科研决策点（基线网络、失败作业、对流层选型、报错处方、质量结论卡），
 * 点击后携带当前实时 InSAR 上下文与场景提问唤起右侧停靠式诊断助手抽屉。
 */
export function InsarAssistantTrigger({
  scenario,
  onTrigger,
  disabled = false,
  size = "xs",
  variant = "subtle",
  testId,
  className,
}: InsarAssistantTriggerProps) {
  const { t } = useI18n();
  const label = t(SCENARIO_LABEL_KEY[scenario]);
  const isDiagnostic =
    scenario === "failed_job" ||
    scenario === "pipeline_error" ||
    scenario === "local_qc_diagnose";
  const Icon = isDiagnostic
    ? Stethoscope
    : scenario === "local_l2_orchestrate"
      ? SlidersHorizontal
      : Bot;

  return (
    <button
      type="button"
      data-testid={testId ?? `insar-assistant-trigger-${scenario}`}
      data-scenario={scenario}
      disabled={disabled}
      onClick={onTrigger}
      title={label}
      className={cn(
        "inline-flex items-center gap-1 rounded-sp-sm border font-medium transition-colors whitespace-nowrap shrink-0 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed",
        size === "xs" ? "h-6 px-2 text-xs" : "h-7 px-2.5 text-xs",
        variant === "danger"
          ? "border-sp-danger-text/35 bg-sp-danger-bg/60 text-sp-danger-text hover:bg-sp-danger-bg"
          : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
        className,
      )}
    >
      <Icon className="h-3 w-3 shrink-0" strokeWidth={1.75} />
      <span>{label}</span>
    </button>
  );
}
