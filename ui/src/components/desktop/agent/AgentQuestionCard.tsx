/**
 * AgentQuestionCard.tsx
 * Unified interactive inline clarification & filter-confirmation card for `ask_user_question`.
 * - Renders inline at the exact chronological position in the conversation stream.
 * - Supports 1..4 structured questions (single or multi-select + inline custom "Other" note)
 *   with vertical numbered option rows, subtle hover/selected states, and keyboard selection.
 * - Smoothly settles in place into a compact read-only Q&A summary once answered, skipped,
 *   superseded, cancelled, or viewed in history.
 */

import React, { useMemo, useRef, useState } from "react";
import { Check, CheckCircle2, CornerDownLeft, HelpCircle, Lock, MessageSquarePlus, MinusCircle } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import type {
  AgentQuestionAnswer,
  AgentQuestionItem,
  AgentQuestionOption,
  AgentQuestionStatus,
} from "@/lib/generated/v3-contracts";

type OptionWithOptionalDescription = AgentQuestionOption & {
  description_zh?: string | null;
  description?: string | null;
};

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
  const [activeOptionIdx, setActiveOptionIdx] = useState<number>(-1);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);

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
  const hasAnyDraft = Object.values(draftByQid).some(
    (d) => d.customActive || d.values.length > 0
  );
  const showSubmitAction =
    isStructuredSubmitMode &&
    !isLocked &&
    (isMultiQuestion || Boolean(normalizedQuestions[0]?.multi_select) || hasAnyDraft);
  const showFooterBar =
    !isLocked &&
    ((isStructuredSubmitMode && (showSubmitAction || Boolean(onDismiss))) ||
      (!onSubmitAnswers && Boolean(normalizedQuestions[0]?.multi_select || multiSelect)) ||
      (!isMultiQuestion && normalizedQuestions[0]?.options.length > 0));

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

  const handleCardKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (interactionDisabled || isMultiQuestion) return;
    const target = e.target as HTMLElement | null;
    if (
      target &&
      (target.tagName === "INPUT" ||
        target.tagName === "TEXTAREA" ||
        target.isContentEditable)
    ) {
      return;
    }
    const q = normalizedQuestions[0];
    if (!q || q.options.length === 0) return;

    if (e.key === "ArrowDown") {
      e.preventDefault();
      const nextIdx = activeOptionIdx < 0 ? 0 : (activeOptionIdx + 1) % q.options.length;
      setActiveOptionIdx(nextIdx);
      optionRefs.current[nextIdx]?.focus();
      return;
    }
    if (e.key === "ArrowUp") {
      e.preventDefault();
      const nextIdx =
        activeOptionIdx < 0
          ? q.options.length - 1
          : (activeOptionIdx - 1 + q.options.length) % q.options.length;
      setActiveOptionIdx(nextIdx);
      optionRefs.current[nextIdx]?.focus();
      return;
    }
    if (
      e.key === "Enter" &&
      !e.repeat &&
      !e.nativeEvent.isComposing &&
      e.target === e.currentTarget &&
      activeOptionIdx >= 0
    ) {
      e.preventDefault();
      handleOptionClick(q, q.options[activeOptionIdx]);
      return;
    }
    if (!e.ctrlKey && !e.metaKey && !e.altKey && /^[1-9]$/.test(e.key)) {
      const idx = Number(e.key) - 1;
      if (idx >= 0 && idx < q.options.length) {
        e.preventDefault();
        setActiveOptionIdx(idx);
        handleOptionClick(q, q.options[idx]);
      }
    }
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

  const resolvedSelectedForQuestion = (
    q: AgentQuestionItem
  ): { values: string[]; customText: string | null } => {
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
        values: effectiveSelected
          .split(",")
          .map((v) => v.trim())
          .filter(Boolean),
        customText: null,
      };
    }
    const draft = getDraft(q.id);
    return {
      values: draft.values,
      customText: null,
    };
  };

  const settledIcon =
    dismissed || settledStatus === "dismissed" ? (
      <MinusCircle className="h-4 w-4 text-sp-text-muted shrink-0" />
    ) : settledStatus === "answered" ? (
      <CheckCircle2 className="h-4 w-4 text-sp-accent shrink-0" />
    ) : (
      <Lock className="h-3.5 w-3.5 text-sp-text-muted shrink-0" />
    );

  const isDismissed = Boolean(dismissed || settledStatus === "dismissed");
  const headerTitleText =
    titleZh && titleZh.trim().length > 0 ? titleZh : t("agent.question.badge");
  const normalizedSummary = answerSummaryZh?.trim() ?? "";

  return (
    <div
      data-testid="agent-question-card"
      data-variant={variant}
      data-status={settledStatus ?? (readOnly ? "readonly" : "waiting")}
      data-question-id={questionId ?? undefined}
      data-readonly={isLocked ? "true" : "false"}
      data-dismissed={isDismissed ? "true" : "false"}
      tabIndex={isLocked ? undefined : -1}
      onKeyDown={handleCardKeyDown}
      className={cn(
        "flex flex-col w-full rounded-xl border overflow-hidden transition-colors duration-fast ease-sp focus:outline-none focus-visible:ring-1 focus-visible:ring-sp-accent/50",
        isLocked
          ? "border-sp-line/80 bg-sp-surface/60"
          : isDocked
            ? "border-sp-text-muted/35 bg-sp-card shadow-overlay"
            : "border-sp-line bg-sp-card shadow-card",
        className
      )}
    >
      {/* Header */}
      <div
        className={cn(
          "flex items-center justify-between gap-2.5",
          isLocked
            ? "px-3.5 py-2.5"
            : "px-4 py-2.5 border-b border-sp-line/70 bg-sp-surface/50"
        )}
      >
        <div className="flex items-center gap-2 min-w-0 flex-1">
          {isLocked ? (
            settledIcon
          ) : (
            <HelpCircle className="h-4 w-4 text-sp-accent shrink-0" />
          )}
          <span
            className={cn(
              "text-xs font-semibold truncate",
              isLocked ? "text-sp-text-secondary" : "text-sp-text"
            )}
          >
            {headerTitleText}
          </span>
          {!isLocked && !isMultiQuestion && (multiSelect || normalizedQuestions[0]?.multi_select) && (
            <span className="shrink-0 rounded-md bg-sp-surface-muted px-1.5 py-0.5 text-xs font-medium text-sp-text-muted border border-sp-line/60">
              {t("agent.question.multiSelectHint")}
            </span>
          )}
        </div>

        <div className="flex items-center gap-2 shrink-0">
          {isLocked && !isDismissed && normalizedSummary.length > 0 && (
            <span
              data-testid="agent-question-answer-summary"
              className="max-w-[320px] truncate rounded-md border border-sp-accent/25 bg-sp-accent/10 px-2 py-0.5 text-xs font-medium text-sp-text select-text"
              title={t("agent.question.selected", { label: normalizedSummary })}
            >
              {t("agent.question.selected", { label: normalizedSummary })}
            </span>
          )}
          {statusBadge && (
            <span
              data-testid={statusBadge.testId}
              className="text-xs font-medium text-sp-text-muted shrink-0"
            >
              {statusBadge.text}
            </span>
          )}
        </div>
      </div>

      {/* Body */}
      <div
        className={cn(
          "flex flex-col",
          isLocked ? "px-3.5 pb-2.5 pt-0.5 gap-2" : "px-4 py-3 gap-3.5"
        )}
      >
        {normalizedQuestions.map((q, qIdx) => {
          const { values: qSelectedValues, customText: settledCustomText } =
            resolvedSelectedForQuestion(q);
          const draft = getDraft(q.id);
          const qMulti = Boolean(
            q.multi_select || (normalizedQuestions.length === 1 && multiSelect)
          );
          const qAllowCustom = q.allow_custom !== false && allowCustom !== false;
          const showPrompt =
            q.question_zh &&
            (isMultiQuestion || !titleZh || q.question_zh.trim() !== titleZh.trim());

          return (
            <div
              key={`${q.id}-${qIdx}`}
              data-testid={`agent-question-item-${qIdx}`}
              className={cn(
                "flex flex-col",
                isLocked ? "gap-1.5" : "gap-2.5",
                isMultiQuestion && qIdx > 0 && "pt-2.5 border-t border-sp-line/70"
              )}
            >
              {(isMultiQuestion || (!isLocked && q.header_zh) || showPrompt) && (
                <div className="flex flex-wrap items-baseline gap-2">
                  {isMultiQuestion && (
                    <span className="inline-flex items-center rounded-md bg-sp-surface-muted border border-sp-line/60 px-1.5 py-0.5 text-xs font-semibold text-sp-text-secondary tabular-nums">
                      {qIdx + 1}. {q.header_zh || ""}
                    </span>
                  )}
                  {!isMultiQuestion && !isLocked && q.header_zh && q.header_zh !== headerTitleText && (
                    <span className="text-xs font-medium text-sp-text-secondary">
                      {q.header_zh}
                    </span>
                  )}
                  {showPrompt && (
                    <div
                      data-testid={qIdx === 0 ? "agent-question-prompt" : undefined}
                      className={cn(
                        "leading-[1.55] select-text break-words",
                        isLocked ? "text-xs text-sp-text-secondary" : "text-sm text-sp-text"
                      )}
                    >
                      {q.question_zh}
                    </div>
                  )}
                </div>
              )}

              {q.options.length > 0 && (
                <div
                  data-testid={qIdx === 0 ? "agent-question-options" : undefined}
                  className={cn(
                    isLocked
                      ? "flex flex-wrap items-center gap-1.5"
                      : "flex flex-col gap-1.5"
                  )}
                >
                  {q.options.map((rawOpt, idx) => {
                    const opt = rawOpt as OptionWithOptionalDescription;
                    const isSelected = qSelectedValues.includes(opt.value);
                    const isKeyFocused =
                      !isLocked && !isMultiQuestion && qIdx === 0 && activeOptionIdx === idx;
                    const optDesc =
                      typeof opt.description_zh === "string" && opt.description_zh.trim()
                        ? opt.description_zh.trim()
                        : typeof opt.description === "string" && opt.description.trim()
                          ? opt.description.trim()
                          : null;
                    const testId =
                      qIdx === 0
                        ? `agent-question-option-${idx}`
                        : `agent-question-${qIdx}-option-${idx}`;

                    if (isLocked) {
                      return (
                        <button
                          key={`${opt.value}-${idx}`}
                          type="button"
                          data-testid={testId}
                          data-option-value={opt.value}
                          aria-pressed={isSelected}
                          disabled
                          className={cn(
                            "inline-flex items-center gap-1.5 rounded-md border px-2 py-0.5 text-xs cursor-default",
                            isSelected
                              ? "border-sp-accent/35 bg-sp-accent/10 text-sp-text font-medium"
                              : "border-transparent bg-sp-surface-muted/50 text-sp-text-muted"
                          )}
                        >
                          {isSelected && (
                            <Check className="h-3 w-3 shrink-0 text-sp-accent" />
                          )}
                          <span>{opt.label_zh}</span>
                        </button>
                      );
                    }

                    return (
                      <button
                        key={`${opt.value}-${idx}`}
                        ref={(el) => {
                          if (qIdx === 0) optionRefs.current[idx] = el;
                        }}
                        type="button"
                        data-testid={testId}
                        data-option-value={opt.value}
                        aria-pressed={isSelected}
                        disabled={interactionDisabled}
                        onFocus={() => {
                          if (!isMultiQuestion && qIdx === 0) setActiveOptionIdx(idx);
                        }}
                        onMouseEnter={() => {
                          if (!isMultiQuestion && qIdx === 0) setActiveOptionIdx(idx);
                        }}
                        onClick={() => handleOptionClick(q, opt)}
                        className={cn(
                          "group flex w-full items-start gap-2.5 rounded-lg border px-3 py-2 text-left transition-colors duration-fast ease-sp focus:outline-none focus-visible:ring-1 focus-visible:ring-sp-accent/50",
                          !interactionDisabled && "cursor-pointer",
                          interactionDisabled && "cursor-not-allowed opacity-55",
                          isSelected
                            ? "border-sp-accent bg-sp-accent/10 text-sp-text"
                            : isKeyFocused
                              ? "border-sp-accent/45 bg-sp-hover text-sp-text"
                              : "border-sp-line bg-sp-surface/40 text-sp-text hover:border-sp-text-muted/40 hover:bg-sp-hover"
                        )}
                      >
                        <span
                          aria-hidden="true"
                          className={cn(
                            "mt-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center border text-xs font-medium tabular-nums transition-colors duration-fast",
                            qMulti ? "rounded-[5px]" : "rounded-md",
                            isSelected
                              ? "border-sp-accent bg-sp-accent text-sp-canvas"
                              : "border-sp-line bg-sp-card text-sp-text-secondary group-hover:border-sp-text-muted/45 group-hover:text-sp-text"
                          )}
                        >
                          {isSelected ? (
                            <Check className="h-3 w-3 shrink-0" />
                          ) : (
                            idx + 1
                          )}
                        </span>
                        <span className="flex-1 min-w-0 flex flex-col gap-0.5">
                          <span className="flex flex-wrap items-center gap-2">
                            <span className="text-xs font-medium leading-[1.45] text-sp-text">
                              {opt.label_zh}
                            </span>
                            {!hasAnySettledSelection && opt.recommended && !isSelected && (
                              <span className="inline-flex items-center rounded bg-sp-accent/10 px-1.5 py-0.5 text-xs font-medium text-sp-accent leading-none">
                                {t("agent.question.recommended")}
                              </span>
                            )}
                          </span>
                          {optDesc && (
                            <span className="text-xs leading-[1.45] text-sp-text-muted">
                              {optDesc}
                            </span>
                          )}
                        </span>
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
                        "flex w-full items-center gap-2.5 rounded-lg border border-dashed px-3 py-2 text-left text-xs font-medium transition-colors duration-fast ease-sp cursor-pointer",
                        draft.customActive
                          ? "border-sp-accent bg-sp-accent/10 text-sp-accent"
                          : "border-sp-text-muted/40 bg-transparent text-sp-text-secondary hover:border-sp-accent/45 hover:bg-sp-hover hover:text-sp-text",
                        interactionDisabled && "opacity-55 cursor-not-allowed"
                      )}
                    >
                      <MessageSquarePlus className="h-4 w-4 shrink-0" />
                      <span>{t("agent.question.otherOption")}</span>
                    </button>
                  )}
                </div>
              )}

              {isStructuredSubmitMode && !isLocked && draft.customActive && (
                <div className="flex items-center gap-2 pt-0.5">
                  <input
                    type="text"
                    autoFocus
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
                    className="flex-1 min-w-0 rounded-lg border border-sp-line bg-sp-canvas px-3 py-1.5 text-xs text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none select-text"
                  />
                  {!isMultiQuestion && !qMulti && (
                    <button
                      type="button"
                      disabled={interactionDisabled || currentAnswers.length === 0}
                      onClick={handleSubmitStructured}
                      className="inline-flex items-center gap-1 rounded-lg bg-sp-accent px-3 py-1.5 text-xs font-medium text-sp-canvas hover:opacity-95 disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed shrink-0 transition-opacity duration-fast"
                    >
                      <CornerDownLeft className="h-3.5 w-3.5 shrink-0" />
                      <span>{t("agent.question.sendCustom")}</span>
                    </button>
                  )}
                </div>
              )}

              {isLocked &&
                settledCustomText &&
                settledCustomText.trim() !== normalizedSummary && (
                  <div className="text-xs text-sp-text-secondary bg-sp-surface-muted/70 rounded-md px-2.5 py-1 select-text">
                    {t("agent.question.selected", { label: settledCustomText })}
                  </div>
                )}
            </div>
          );
        })}
      </div>

      {/* Footer action bar */}
      {showFooterBar && (
        <div className="flex items-center justify-between gap-2 px-4 py-2 border-t border-sp-line/70 bg-sp-surface/50">
          <span className="text-xs text-sp-text-muted select-none">
            {!isMultiQuestion && normalizedQuestions[0]?.options.length > 0
              ? t("agent.question.keyboardHint")
              : ""}
          </span>
          <div className="flex items-center gap-2">
            {isStructuredSubmitMode && onDismiss && (
              <button
                type="button"
                data-testid="agent-question-skip-btn"
                disabled={interactionDisabled}
                onClick={() => void onDismiss()}
                className="inline-flex items-center rounded-lg border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed transition-colors duration-fast"
              >
                {t("agent.question.skipButton")}
              </button>
            )}
            {!onSubmitAnswers && (multiSelect || normalizedQuestions[0]?.multi_select) && (
              <button
                type="button"
                data-testid="agent-question-submit-multi"
                disabled={interactionDisabled || effectiveMulti.length === 0}
                onClick={handleConfirmLegacyMulti}
                className="inline-flex items-center gap-1 rounded-lg bg-sp-accent px-3 py-1 text-xs font-semibold text-sp-canvas hover:opacity-95 disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed transition-opacity duration-fast"
              >
                {t("agent.question.submitMultiCount", { count: effectiveMulti.length })}
              </button>
            )}
            {showSubmitAction && (
              <button
                type="button"
                data-testid="agent-question-submit-btn"
                disabled={interactionDisabled || answeredCount === 0}
                onClick={handleSubmitStructured}
                className="inline-flex items-center gap-1 rounded-lg bg-sp-accent px-3 py-1 text-xs font-semibold text-sp-canvas hover:opacity-95 disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed transition-opacity duration-fast"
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
        </div>
      )}
    </div>
  );
}
