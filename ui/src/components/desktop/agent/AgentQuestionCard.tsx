/**
 * AgentQuestionCard.tsx
 * Unified interactive clarification & filter-confirmation card for `ask_user_question`.
 * - Supports 1..4 structured questions (single or multi-select + custom "Other" note).
 * - Parks the current run while active ("waiting"), and permanently locks as read-only
 *   once answered, skipped, superseded, cancelled, or marked readOnly in message history.
 */

import React, { useMemo, useState } from "react";
import { Check, HelpCircle, Lock, MessageSquarePlus } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import type {
  AgentQuestionAnswer,
  AgentQuestionItem,
  AgentQuestionOption,
  AgentQuestionStatus,
} from "@/lib/generated/v3-contracts";

export function isPassiveDismissQuestionOption(
  value: string,
  labelZh?: string
): boolean {
  const haystack = `${value ?? ""} ${labelZh ?? ""}`.trim().toLowerCase();
  if (!haystack) return false;
  return (
    haystack.includes("暂不下载") ||
    haystack.includes("先不下载") ||
    haystack.includes("先保留检索结果") ||
    haystack.includes("保留检索结果") ||
    haystack.includes("仅保留") ||
    haystack.includes("稍后再说") ||
    /\b(skip|cancel|keep_only|no_download|dismiss)\b/.test(haystack) ||
    haystack === "取消"
  );
}

export interface AgentQuestionCardProps {
  questionZh: string;
  options: AgentQuestionOption[];
  runId?: string;
  questionId?: string | null;
  titleZh?: string | null;
  selectedValue?: string | null;
  selectedValues?: string[];
  multiSelect?: boolean;
  allowCustom?: boolean;
  status?: AgentQuestionStatus | null;
  questions?: AgentQuestionItem[] | null;
  answers?: AgentQuestionAnswer[] | null;
  answerSummaryZh?: string | null;
  readOnly?: boolean;
  submitting?: boolean;
  variant?: "inline" | "docked";
  disabled?: boolean;
  dismissed?: boolean;
  onSelectOption?: (value: string, option: AgentQuestionOption) => void;
  onSubmitMulti?: (values: string[], options: AgentQuestionOption[]) => void;
  onSubmitAnswers?: (answers: AgentQuestionAnswer[], summaryZh: string) => void | Promise<void>;
  onDismiss?: () => void | Promise<void>;
  className?: string;
}

interface QuestionDraft {
  values: string[];
  customActive: boolean;
  customText: string;
}

export function AgentQuestionCard({
  questionZh,
  options,
  questionId,
  titleZh,
  selectedValue: controlledSelected,
  selectedValues: controlledMultiSelected,
  multiSelect = false,
  allowCustom = true,
  status = null,
  questions = null,
  answers = null,
  answerSummaryZh = null,
  readOnly = false,
  submitting = false,
  variant = "inline",
  disabled = false,
  dismissed = false,
  onSelectOption,
  onSubmitMulti,
  onSubmitAnswers,
  onDismiss,
  className,
}: AgentQuestionCardProps) {
  const { t } = useI18n();
  const [internalSelected, setInternalSelected] = useState<string | null>(null);
  const [internalMulti, setInternalMulti] = useState<string[]>([]);
  const [draftByQid, setDraftByQid] = useState<Record<string, QuestionDraft>>({});

  const normalizedQuestions: AgentQuestionItem[] = useMemo(() => {
    if (questions && questions.length > 0) {
      return questions;
    }
    return [
      {
        id: "q1",
        header_zh: titleZh ?? null,
        question_zh: questionZh,
        multi_select: multiSelect,
        allow_custom: allowCustom,
        options,
      },
    ];
  }, [allowCustom, multiSelect, options, questionZh, questions, titleZh]);

  const isMultiQuestion = normalizedQuestions.length > 1;
  const settledStatus: AgentQuestionStatus | null =
    status && status !== "waiting"
      ? status
      : dismissed
        ? "dismissed"
        : answers && answers.length > 0
          ? "answered"
          : null;
  const isLocked = Boolean(readOnly || settledStatus !== null);
  const interactionDisabled = Boolean(isLocked || disabled || submitting);

  const effectiveSelected =
    controlledSelected !== undefined ? controlledSelected : internalSelected;
  const effectiveMulti =
    controlledMultiSelected !== undefined ? controlledMultiSelected : internalMulti;

  const hasLegacySelection = multiSelect
    ? effectiveMulti.length > 0
    : Boolean(effectiveSelected && effectiveSelected.trim().length > 0);
  const hasAnySettledSelection = isLocked || hasLegacySelection;

  const isStructuredSubmitMode = Boolean(onSubmitAnswers);
  const needsCustomOrFooter =
    isStructuredSubmitMode &&
    !isLocked &&
    (isMultiQuestion ||
      Boolean(normalizedQuestions[0]?.multi_select) ||
      Object.values(draftByQid).some((d) => d.customActive || d.values.length > 0) ||
      Boolean(onDismiss));

  const getDraft = (qid: string): QuestionDraft =>
    draftByQid[qid] ?? { values: [], customActive: false, customText: "" };

  const buildStructuredAnswers = (
    overrideMap?: Record<string, QuestionDraft>
  ): { list: AgentQuestionAnswer[]; summary: string; answeredCount: number } => {
    const source = overrideMap ?? draftByQid;
    const list: AgentQuestionAnswer[] = [];
    const summaryParts: string[] = [];
    let answeredCount = 0;

    for (const q of normalizedQuestions) {
      const draft = source[q.id] ?? { values: [], customActive: false, customText: "" };
      const chosenOpts = q.options.filter((opt) => draft.values.includes(opt.value));
      const labelsZh = chosenOpts.map((opt) => opt.label_zh || opt.value);
      const customTrimmed = draft.customActive ? draft.customText.trim() : "";
      if (chosenOpts.length > 0 || customTrimmed.length > 0) {
        answeredCount += 1;
        list.push({
          question_id: q.id,
          values: chosenOpts.map((opt) => opt.value),
          labels_zh: labelsZh,
          custom_text: customTrimmed.length > 0 ? customTrimmed : null,
        });
        const itemParts = [...labelsZh];
        if (customTrimmed.length > 0) itemParts.push(customTrimmed);
        const prefix = q.header_zh ? `${q.header_zh}：` : "";
        summaryParts.push(`${prefix}${itemParts.join("、")}`);
      }
    }
    return {
      list,
      summary: summaryParts.join("；"),
      answeredCount,
    };
  };

  const { answeredCount, list: currentAnswers, summary: currentSummary } = useMemo(
    () => buildStructuredAnswers(),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [draftByQid, normalizedQuestions]
  );

  const handleOptionClick = (q: AgentQuestionItem, opt: AgentQuestionOption) => {
    if (interactionDisabled) return;

    if (!onSubmitAnswers) {
      if (q.multi_select || multiSelect) {
        setInternalMulti((prev) =>
          prev.includes(opt.value)
            ? prev.filter((item) => item !== opt.value)
            : [...prev, opt.value]
        );
        return;
      }
      setInternalSelected(opt.value);
      onSelectOption?.(opt.value, opt);
      return;
    }

    const qMulti = Boolean(q.multi_select);
    if (!isMultiQuestion && !qMulti && !getDraft(q.id).customActive) {
      const nextDraft: QuestionDraft = {
        values: [opt.value],
        customActive: false,
        customText: "",
      };
      setDraftByQid((prev) => ({ ...prev, [q.id]: nextDraft }));
      const answer: AgentQuestionAnswer = {
        question_id: q.id,
        values: [opt.value],
        labels_zh: [opt.label_zh || opt.value],
        custom_text: null,
      };
      void onSubmitAnswers([answer], opt.label_zh || opt.value);
      return;
    }

    setDraftByQid((prev) => {
      const cur = prev[q.id] ?? { values: [], customActive: false, customText: "" };
      const nextValues = qMulti
        ? cur.values.includes(opt.value)
          ? cur.values.filter((v) => v !== opt.value)
          : [...cur.values, opt.value]
        : [opt.value];
      return {
        ...prev,
        [q.id]: {
          ...cur,
          values: nextValues,
        },
      };
    });
  };

  const handleToggleCustom = (q: AgentQuestionItem) => {
    if (interactionDisabled) return;
    setDraftByQid((prev) => {
      const cur = prev[q.id] ?? { values: [], customActive: false, customText: "" };
      return {
        ...prev,
        [q.id]: {
          ...cur,
          customActive: !cur.customActive,
        },
      };
    });
  };

  const handleCustomTextChange = (qid: string, text: string) => {
    if (interactionDisabled) return;
    setDraftByQid((prev) => {
      const cur = prev[qid] ?? { values: [], customActive: true, customText: "" };
      return {
        ...prev,
        [qid]: {
          ...cur,
          customActive: true,
          customText: text,
        },
      };
    });
  };

  const handleConfirmLegacyMulti = () => {
    if (interactionDisabled || effectiveMulti.length === 0) return;
    const chosen = options.filter((opt) => effectiveMulti.includes(opt.value));
    onSubmitMulti?.(effectiveMulti, chosen);
  };

  const handleSubmitStructured = () => {
    if (interactionDisabled || !onSubmitAnswers || currentAnswers.length === 0) return;
    void onSubmitAnswers(currentAnswers, currentSummary);
  };

  const isDocked = variant === "docked";

  const statusBadge = (() => {
    if (dismissed || settledStatus === "dismissed") {
      return { testId: "agent-question-settled-badge", text: t("agent.question.dismissedBadge") };
    }
    if (settledStatus === "answered") {
      return { testId: "agent-question-settled-badge", text: t("agent.question.answeredBadge") };
    }
    if (settledStatus === "superseded") {
      return { testId: "agent-question-settled-badge", text: t("agent.question.supersededBadge") };
    }
    if (settledStatus === "cancelled") {
      return { testId: "agent-question-settled-badge", text: t("agent.question.cancelledBadge") };
    }
    if (readOnly) {
      return { testId: "agent-question-settled-badge", text: t("agent.question.answeredBadge") };
    }
    return null;
  })();

  const resolvedSelectedForQuestion = (q: AgentQuestionItem): { values: string[]; customText: string | null } => {
    const settledAns = answers?.find((a) => a.question_id === q.id);
    if (settledAns) {
      return {
        values: settledAns.values ?? [],
        customText: settledAns.custom_text ?? null,
      };
    }
    if (!onSubmitAnswers && normalizedQuestions.length === 1) {
      if (q.multi_select || multiSelect) {
        return { values: effectiveMulti, customText: null };
      }
      return {
        values: effectiveSelected ? [effectiveSelected] : [],
        customText: null,
      };
    }
    if (normalizedQuestions.length === 1 && effectiveSelected && isLocked) {
      return {
        values: effectiveSelected.split(",").map((v) => v.trim()).filter(Boolean),
        customText: null,
      };
    }
    const draft = getDraft(q.id);
    return {
      values: draft.values,
      customText: null,
    };
  };

  return (
    <div
      data-testid="agent-question-card"
      data-variant={variant}
      data-status={settledStatus ?? (readOnly ? "readonly" : "waiting")}
      data-question-id={questionId ?? undefined}
      data-readonly={isLocked ? "true" : "false"}
      data-dismissed={dismissed || settledStatus === "dismissed" ? "true" : "false"}
      className={cn(
        "border bg-sp-card flex flex-col w-full",
        isDocked
          ? "sp-popover-spring-in rounded-t-xl rounded-b-lg border-sp-accent/35 bg-sp-surface/95 backdrop-blur-sm px-3.5 py-3 gap-2.5 shadow-overlay"
          : "rounded-xl border-sp-line shadow-card p-3.5 gap-3",
        isLocked && !isDocked && "opacity-90",
        className
      )}
    >
      <div className="flex items-start gap-2.5">
        {isLocked ? (
          <Lock className="h-3.5 w-3.5 text-sp-text-muted shrink-0 mt-0.5" />
        ) : (
          <HelpCircle className="h-4 w-4 text-sp-accent shrink-0 mt-0.5" />
        )}
        <div className="flex-1 min-w-0 flex flex-col gap-1">
          <div className="flex items-center justify-between gap-2">
            <span
              className={cn(
                "text-xs font-semibold",
                isLocked ? "text-sp-text-secondary" : "text-sp-accent"
              )}
            >
              {titleZh && titleZh.trim().length > 0 ? titleZh : t("agent.question.badge")}
            </span>
            {statusBadge ? (
              <span
                data-testid={statusBadge.testId}
                className="text-xs text-sp-text-muted"
              >
                {statusBadge.text}
              </span>
            ) : !isMultiQuestion && (multiSelect || normalizedQuestions[0]?.multi_select) ? (
              <span className="text-xs text-sp-text-muted">
                {t("agent.question.multiSelectHint")}
              </span>
            ) : isDocked && !isMultiQuestion ? (
              <span className="text-xs text-sp-text-muted">
                {t("agent.question.clickConfirmHint")}
              </span>
            ) : null}
          </div>
        </div>
      </div>

      <div className={cn("flex flex-col gap-3", isDocked ? "pl-0.5" : "pl-6")}>
        {normalizedQuestions.map((q, qIdx) => {
          const { values: qSelectedValues, customText: settledCustomText } =
            resolvedSelectedForQuestion(q);
          const draft = getDraft(q.id);
          const qMulti = Boolean(q.multi_select || (normalizedQuestions.length === 1 && multiSelect));
          const qAllowCustom = q.allow_custom !== false && allowCustom !== false;
          const showPrompt =
            q.question_zh &&
            (isMultiQuestion || !titleZh || q.question_zh.trim() !== titleZh.trim());

          return (
            <div
              key={`${q.id}-${qIdx}`}
              data-testid={`agent-question-item-${qIdx}`}
              className={cn(
                "flex flex-col gap-2",
                isMultiQuestion && qIdx > 0 && "pt-2 border-t border-sp-line/70"
              )}
            >
              <div className="flex flex-wrap items-baseline gap-1.5">
                {isMultiQuestion && (
                  <span className="inline-flex items-center rounded bg-sp-surface-muted px-1.5 py-0.5 text-xs font-semibold text-sp-text-secondary">
                    {qIdx + 1}. {q.header_zh || ""}
                  </span>
                )}
                {!isMultiQuestion && q.header_zh && (
                  <span className="text-xs font-medium text-sp-text-secondary">
                    {q.header_zh}
                  </span>
                )}
                {showPrompt && (
                  <div
                    data-testid={qIdx === 0 ? "agent-question-prompt" : undefined}
                    className="text-sm leading-[1.55] text-sp-text select-text break-words"
                  >
                    {q.question_zh}
                  </div>
                )}
              </div>

              {q.options.length > 0 && (
                <div
                  data-testid={qIdx === 0 ? "agent-question-options" : undefined}
                  className="flex flex-wrap items-center gap-2"
                >
                  {q.options.map((opt, idx) => {
                    const isSelected = qSelectedValues.includes(opt.value);
                    const testId =
                      qIdx === 0
                        ? `agent-question-option-${idx}`
                        : `agent-question-${qIdx}-option-${idx}`;
                    return (
                      <button
                        key={`${opt.value}-${idx}`}
                        type="button"
                        data-testid={testId}
                        data-option-value={opt.value}
                        aria-pressed={isSelected}
                        disabled={interactionDisabled}
                        onClick={() => handleOptionClick(q, opt)}
                        className={cn(
                          "inline-flex items-center gap-1.5 border px-3 py-1.5 text-xs font-medium transition-colors duration-fast ease-sp",
                          !interactionDisabled && "cds-btn-squish cursor-pointer",
                          interactionDisabled && "cursor-default",
                          isDocked ? "rounded-lg" : "rounded-full",
                          isSelected
                            ? "border-sp-accent bg-sp-accent text-sp-canvas"
                            : !hasAnySettledSelection && opt.recommended
                              ? "border-sp-accent bg-sp-surface-muted text-sp-text hover:bg-sp-hover"
                              : "border-sp-line bg-sp-surface-muted text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                          (disabled || submitting) && !isSelected && "opacity-55",
                          isLocked && !isSelected && "opacity-65 hover:bg-sp-surface-muted hover:text-sp-text-secondary"
                        )}
                      >
                        <span
                          aria-hidden="true"
                          className={cn(
                            "inline-flex h-3.5 w-3.5 shrink-0 items-center justify-center border",
                            qMulti ? "rounded-[4px]" : "rounded-full",
                            isSelected
                              ? "border-current bg-current/15"
                              : "border-sp-line-strong"
                          )}
                        >
                          {isSelected && <Check className="h-2.5 w-2.5 shrink-0" />}
                        </span>
                        <span>{opt.label_zh}</span>
                        {!hasAnySettledSelection && opt.recommended && !isSelected && (
                          <span className="rounded-full bg-sp-hover px-1.5 py-0.5 text-xs text-sp-accent font-semibold">
                            {t("agent.question.recommended")}
                          </span>
                        )}
                      </button>
                    );
                  })}

                  {isStructuredSubmitMode && qAllowCustom && !isLocked && (
                    <button
                      type="button"
                      data-testid={`agent-question-${qIdx}-other-toggle`}
                      aria-pressed={draft.customActive}
                      disabled={interactionDisabled}
                      onClick={() => handleToggleCustom(q)}
                      className={cn(
                        "inline-flex items-center gap-1.5 border px-3 py-1.5 text-xs font-medium transition-colors duration-fast ease-sp cursor-pointer",
                        isDocked ? "rounded-lg" : "rounded-full",
                        draft.customActive
                          ? "border-sp-accent bg-sp-accent/15 text-sp-accent"
                          : "border-dashed border-sp-line-strong bg-transparent text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                        interactionDisabled && "opacity-55 cursor-not-allowed"
                      )}
                    >
                      <MessageSquarePlus className="h-3.5 w-3.5 shrink-0" />
                      <span>{t("agent.question.otherOption")}</span>
                    </button>
                  )}

                  {!onSubmitAnswers && qIdx === 0 && qMulti && !isLocked && (
                    <button
                      type="button"
                      data-testid="agent-question-submit-multi"
                      disabled={interactionDisabled || effectiveMulti.length === 0}
                      onClick={handleConfirmLegacyMulti}
                      className="ml-auto inline-flex items-center gap-1 rounded-lg bg-sp-accent-fill px-3 py-1.5 text-xs font-medium text-sp-accent-ink hover:opacity-95 disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed"
                    >
                      {t("agent.question.submitButton")}（{effectiveMulti.length}）
                    </button>
                  )}
                </div>
              )}

              {isStructuredSubmitMode && !isLocked && draft.customActive && (
                <div className="flex items-center gap-2">
                  <input
                    type="text"
                    data-testid={`agent-question-${qIdx}-custom-input`}
                    value={draft.customText}
                    disabled={interactionDisabled}
                    onChange={(e) => handleCustomTextChange(q.id, e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && !isMultiQuestion && currentAnswers.length > 0) {
                        e.preventDefault();
                        handleSubmitStructured();
                      }
                    }}
                    placeholder={t("agent.question.customPlaceholder")}
                    className="flex-1 min-w-0 rounded-lg border border-sp-line bg-sp-canvas px-2.5 py-1.5 text-xs text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none select-text"
                  />
                </div>
              )}

              {isLocked && settledCustomText && (
                <div className="text-xs text-sp-text-secondary bg-sp-surface-muted/70 rounded-lg px-2.5 py-1.5 select-text">
                  {t("agent.question.selected", { label: settledCustomText })}
                </div>
              )}
            </div>
          );
        })}

        {isLocked && answerSummaryZh && answerSummaryZh.trim().length > 0 && (
          <div
            data-testid="agent-question-answer-summary"
            className="text-xs text-sp-text-secondary border-t border-sp-line/60 pt-2 select-text"
          >
            {t("agent.question.selected", { label: answerSummaryZh })}
          </div>
        )}

        {needsCustomOrFooter && (
          <div className="flex items-center justify-end gap-2 pt-1 border-t border-sp-line/60">
            {onDismiss && (
              <button
                type="button"
                data-testid="agent-question-skip-btn"
                disabled={interactionDisabled}
                onClick={() => void onDismiss()}
                className="inline-flex items-center rounded-lg border border-sp-line bg-sp-surface-muted px-3 py-1.5 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed transition-colors duration-fast"
              >
                {t("agent.question.skipButton")}
              </button>
            )}
            {(isMultiQuestion ||
              Boolean(normalizedQuestions[0]?.multi_select) ||
              Object.values(draftByQid).some((d) => d.customActive || d.values.length > 0)) && (
              <button
                type="button"
                data-testid="agent-question-submit-btn"
                disabled={interactionDisabled || answeredCount === 0}
                onClick={handleSubmitStructured}
                className="inline-flex items-center gap-1 rounded-lg bg-sp-accent px-3.5 py-1.5 text-xs font-semibold text-sp-canvas hover:bg-sp-accent-strong disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed transition-colors duration-fast"
              >
                {submitting
                  ? t("agent.question.submitting")
                  : isMultiQuestion
                    ? t("agent.question.submitProgressButton", {
                        answered: answeredCount,
                        total: normalizedQuestions.length,
                      })
                    : t("agent.question.submitButton")}
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
