/**
 * AcpQuestionCard.tsx
 * Inline structured `ask_user` question card for local ACP Agent sessions.
 *
 * Security & WKWebView dark-mode rules:
 * - Zero visible native `<input type="radio">` or `<input type="checkbox">`;
 *   uses semantic `<button role="radio"|"checkbox" aria-checked=...>` with custom
 *   ring/dot & rounded check indicator capsules.
 * - Uses only `sp-*` design tokens and `lucide-react` icons.
 * - Primary submit button uses high-contrast `bg-sp-accent-fill text-white`.
 */

import React, { useMemo, useState } from "react";
import { Check, CheckCircle2, HelpCircle, Loader2, XCircle } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import type {
  AcpQuestionAnswerDto,
  AcpQuestionEvent,
  AcpQuestionOptionDto,
} from "@/lib/acpClient.ts";
import {
  validateAcpQuestionSubmission,
  type AcpQuestionDraftAnswer,
} from "@/shell/api/acpEventBridge.ts";

export interface AcpQuestionSubmission {
  cancelled: boolean;
  selectedOptionIds: string[];
  freeText?: string;
  answers: AcpQuestionAnswerDto[];
}

export interface AcpQuestionCardProps {
  event: AcpQuestionEvent;
  status: "pending" | "answered" | "cancelled";
  summaryText?: string | null;
  submitting?: boolean;
  errorMessage?: string | null;
  onSubmit: (submission: AcpQuestionSubmission) => void | Promise<void>;
  className?: string;
}

const EMPTY_DRAFT: AcpQuestionDraftAnswer = {
  selectedOptionIds: [],
  freeText: "",
};

function toggleOptionSelection(
  current: readonly string[],
  optionId: string,
  multiSelect: boolean,
): string[] {
  if (!multiSelect) {
    return current.includes(optionId) ? [] : [optionId];
  }
  return current.includes(optionId)
    ? current.filter((id) => id !== optionId)
    : [...current, optionId];
}

function OptionCapsule({
  option,
  selected,
  multiSelect,
  disabled,
  testId,
  onToggle,
}: {
  option: AcpQuestionOptionDto;
  selected: boolean;
  multiSelect: boolean;
  disabled: boolean;
  testId: string;
  onToggle: () => void;
}) {
  return (
    <button
      type="button"
      role={multiSelect ? "checkbox" : "radio"}
      aria-checked={selected}
      disabled={disabled}
      data-testid={testId}
      onClick={onToggle}
      className={cn(
        "flex w-full cursor-pointer items-start gap-3 rounded-sp-sm border px-3 py-2 text-left transition-colors disabled:cursor-not-allowed disabled:opacity-50",
        selected
          ? "border-sp-accent bg-sp-surface-muted text-sp-text"
          : "border-sp-line bg-sp-card text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
      )}
    >
      <span
        aria-hidden="true"
        className={cn(
          "mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center border transition-colors",
          multiSelect ? "rounded-sp-sm" : "rounded-full",
          selected
            ? "border-sp-accent bg-sp-accent-fill"
            : "border-sp-line bg-sp-surface",
        )}
      >
        {selected &&
          (multiSelect ? (
            <Check className="h-3 w-3 text-white" />
          ) : (
            <span className="h-1.5 w-1.5 rounded-full bg-white" />
          ))}
      </span>
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="break-words text-[13px] font-normal text-sp-text">{option.label}</span>
        {option.description && (
          <span className="break-words text-xs text-sp-text-muted">{option.description}</span>
        )}
      </span>
    </button>
  );
}

export function AcpQuestionCard({
  event,
  status,
  summaryText = null,
  submitting = false,
  errorMessage = null,
  onSubmit,
  className,
}: AcpQuestionCardProps) {
  const { t } = useI18n();
  const isMultiQuestion = event.questions.length > 0;
  const [singleDraft, setSingleDraft] = useState<AcpQuestionDraftAnswer>(EMPTY_DRAFT);
  const [multiDrafts, setMultiDrafts] = useState<Record<string, AcpQuestionDraftAnswer>>({});
  const [validationError, setValidationError] = useState<string | null>(null);

  const validationPreview = useMemo(
    () =>
      validateAcpQuestionSubmission(event, {
        single: singleDraft,
        byQuestionId: multiDrafts,
      }),
    [event, multiDrafts, singleDraft],
  );

  const formatValidationError = (code: string): string => {
    switch (code) {
      case "free_text_too_long":
        return t("agent.acp.questionFreeTextTooLong");
      case "free_text_disallowed":
        return t("agent.acp.questionFreeTextDisallowed");
      case "too_many_options":
        return t("agent.acp.questionTooManyOptions");
      default:
        return t("agent.acp.questionAnswerRequired");
    }
  };

  if (status !== "pending") {
    return (
      <div
        data-testid={`acp-question-card-${event.requestId}`}
        data-status={status}
        className={cn(
          "flex items-center gap-2 rounded-card border border-sp-line bg-sp-surface-muted px-3 py-2 text-xs text-sp-text-secondary",
          className,
        )}
      >
        {status === "answered" ? (
          <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-sp-success-text" />
        ) : (
          <XCircle className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
        )}
        <span className="truncate font-semibold text-sp-text">
          {event.title || t("agent.acp.questionCardTitle")}
        </span>
        <span className="min-w-0 flex-1 truncate text-sp-text-muted">
          {summaryText ||
            (status === "answered"
              ? t("agent.acp.questionAnswered")
              : t("agent.acp.questionCancelled"))}
        </span>
      </div>
    );
  }

  const handleSubmitClick = () => {
    const check = validateAcpQuestionSubmission(event, {
      single: singleDraft,
      byQuestionId: multiDrafts,
    });
    if (!check.ok) {
      setValidationError(formatValidationError(check.code));
      return;
    }
    setValidationError(null);
    void onSubmit({
      cancelled: false,
      selectedOptionIds: check.selectedOptionIds,
      ...(check.freeText !== undefined ? { freeText: check.freeText } : {}),
      answers: check.answers,
    });
  };

  const handleCancelClick = () => {
    setValidationError(null);
    void onSubmit({
      cancelled: true,
      selectedOptionIds: [],
      answers: [],
    });
  };

  return (
    <div
      data-testid={`acp-question-card-${event.requestId}`}
      data-status="pending"
      role="region"
      aria-label={event.title || t("agent.acp.questionCardTitle")}
      className={cn(
        "space-y-3 rounded-card border border-sp-line bg-sp-card p-3",
        className,
      )}
    >
      <div className="flex items-start gap-2">
        <HelpCircle className="mt-0.5 h-4 w-4 shrink-0 text-sp-accent" />
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-[13px] font-semibold text-sp-text">
              {event.title || t("agent.acp.questionCardTitle")}
            </span>
            <span className="rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2 py-0.5 text-xs text-sp-text-secondary">
              ACP
            </span>
          </div>
          {event.prompt && (
            <p className="break-words text-[13px] text-sp-text-secondary">{event.prompt}</p>
          )}
        </div>
      </div>

      <div
        data-testid={`acp-question-scroll-body-${event.requestId}`}
        className="max-h-[min(42vh,380px)] space-y-3 overflow-y-auto eo-visible-scrollbar pr-1"
      >
      {!isMultiQuestion ? (
        <div className="space-y-2">
          {event.options.length > 0 && (
            <div
              role={event.multiSelect ? "group" : "radiogroup"}
              aria-label={event.prompt || event.title || t("agent.acp.questionCardTitle")}
              className="flex flex-col gap-2"
            >
              {event.options.map((opt) => (
                <OptionCapsule
                  key={opt.id}
                  option={opt}
                  selected={singleDraft.selectedOptionIds.includes(opt.id)}
                  multiSelect={event.multiSelect}
                  disabled={submitting || !event.expectsResponse}
                  testId={`acp-question-option-${opt.id}`}
                  onToggle={() => {
                    setValidationError(null);
                    setSingleDraft((prev) => ({
                      ...prev,
                      selectedOptionIds: toggleOptionSelection(
                        prev.selectedOptionIds,
                        opt.id,
                        event.multiSelect,
                      ),
                    }));
                  }}
                />
              ))}
            </div>
          )}

          {event.allowFreeText && event.expectsResponse && (
            <div className="flex flex-col gap-1">
              <label
                htmlFor={`acp-q-free-${event.requestId}`}
                className="text-xs text-sp-text-muted"
              >
                {t("agent.acp.questionFreeTextLabel")}
              </label>
              <input
                id={`acp-q-free-${event.requestId}`}
                data-testid={`acp-question-freetext-${event.requestId}`}
                type="text"
                disabled={submitting}
                value={singleDraft.freeText}
                onChange={(e) => {
                  setValidationError(null);
                  setSingleDraft((prev) => ({ ...prev, freeText: e.target.value }));
                }}
                placeholder={t("agent.acp.questionFreeTextPlaceholder")}
                className="h-9 w-full rounded-sp-sm border border-sp-line bg-sp-surface px-3 text-[13px] text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none"
              />
            </div>
          )}
        </div>
      ) : (
        <div className="space-y-3">
          {event.questions.map((item, idx) => {
            const itemDraft = multiDrafts[item.id] ?? EMPTY_DRAFT;
            return (
              <div
                key={item.id}
                data-testid={`acp-question-item-${item.id}`}
                className="space-y-2 rounded-sp-sm border border-sp-line bg-sp-surface-muted p-3"
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-xs font-semibold text-sp-text-muted">
                    {idx + 1}/{event.questions.length}
                  </span>
                  {item.header && (
                    <span className="text-xs font-semibold text-sp-text">
                      {item.header}
                    </span>
                  )}
                  <span className="text-xs text-sp-text-muted">
                    {item.multiSelect
                      ? t("agent.acp.questionMultiSelectHint")
                      : t("agent.acp.questionSingleSelectHint")}
                  </span>
                </div>
                <p className="break-words text-[13px] text-sp-text">{item.question}</p>

                {item.options.length > 0 && (
                  <div
                    role={item.multiSelect ? "group" : "radiogroup"}
                    aria-label={item.question}
                    className="flex flex-col gap-2"
                  >
                    {item.options.map((opt) => (
                      <OptionCapsule
                        key={opt.id}
                        option={opt}
                        selected={itemDraft.selectedOptionIds.includes(opt.id)}
                        multiSelect={item.multiSelect}
                        disabled={submitting || !event.expectsResponse}
                        testId={`acp-question-option-${item.id}-${opt.id}`}
                        onToggle={() => {
                          setValidationError(null);
                          setMultiDrafts((prev) => {
                            const cur = prev[item.id] ?? EMPTY_DRAFT;
                            return {
                              ...prev,
                              [item.id]: {
                                ...cur,
                                selectedOptionIds: toggleOptionSelection(
                                  cur.selectedOptionIds,
                                  opt.id,
                                  item.multiSelect,
                                ),
                              },
                            };
                          });
                        }}
                      />
                    ))}
                  </div>
                )}

                {item.allowFreeText && event.expectsResponse && (
                  <div className="flex flex-col gap-1">
                    <label
                      htmlFor={`acp-q-free-${event.requestId}-${item.id}`}
                      className="text-xs text-sp-text-muted"
                    >
                      {t("agent.acp.questionFreeTextLabel")}
                    </label>
                    <input
                      id={`acp-q-free-${event.requestId}-${item.id}`}
                      data-testid={`acp-question-freetext-${item.id}`}
                      type="text"
                      disabled={submitting}
                      value={itemDraft.freeText}
                      onChange={(e) => {
                        setValidationError(null);
                        setMultiDrafts((prev) => {
                          const cur = prev[item.id] ?? EMPTY_DRAFT;
                          return {
                            ...prev,
                            [item.id]: { ...cur, freeText: e.target.value },
                          };
                        });
                      }}
                      placeholder={t("agent.acp.questionFreeTextPlaceholder")}
                      className="h-9 w-full rounded-sp-sm border border-sp-line bg-sp-surface px-3 text-[13px] text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none"
                    />
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
      </div>

      {(validationError || errorMessage) && (
        <p role="alert" data-testid={`acp-question-error-${event.requestId}`} className="text-xs text-sp-danger-text">
          {validationError || errorMessage}
        </p>
      )}

      {event.expectsResponse ? (
        <div className="flex items-center justify-end gap-2">
          <button
            type="button"
            data-testid={`acp-question-cancel-${event.requestId}`}
            disabled={submitting}
            onClick={handleCancelClick}
            className="inline-flex h-8 cursor-pointer items-center justify-center rounded-sp-sm border border-sp-line bg-sp-card px-3 text-[13px] text-sp-text-secondary hover:bg-sp-hover disabled:cursor-not-allowed disabled:opacity-50"
          >
            {t("agent.acp.questionCancel")}
          </button>
          <button
            type="button"
            data-testid={`acp-question-submit-${event.requestId}`}
            disabled={submitting || !validationPreview.ok}
            aria-busy={submitting}
            onClick={handleSubmitClick}
            className="inline-flex h-8 cursor-pointer items-center justify-center gap-2 rounded-sp-sm bg-sp-accent-fill px-3 text-[13px] font-semibold text-white hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
          >
            {submitting && <Loader2 className="h-3 w-3 shrink-0 animate-spin" />}
            <span>{t("agent.acp.questionSubmit")}</span>
          </button>
        </div>
      ) : (
        <p className="text-xs text-sp-text-muted">
          {t("agent.acp.questionNotificationOnly")}
        </p>
      )}
    </div>
  );
}
