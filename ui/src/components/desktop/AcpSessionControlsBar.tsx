/**
 * AcpSessionControlsBar.tsx
 * Compact ACP-only controls bar rendered above the composer:
 * - Persisted local ACP History popover ("本机 ACP 历史 (N)") with resume + inline delete confirm
 * - In-session ACP sub-model selector pill (when active session exposes availableModels)
 * - Read-only transcript banner with 1-click "New ACP session" action when resume falls back
 *
 * Uses custom popover buttons (zero native `<select>` / `window.confirm`),
 * `sp-*` semantic tokens, and `lucide-react` icons only.
 */

import React, { useEffect, useRef, useState } from "react";
import {
  Check,
  ChevronDown,
  Cpu,
  History,
  Info,
  Loader2,
  Play,
  Plus,
  RefreshCw,
  Trash2,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import type { AcpHistorySessionMetadata, AcpModelInfo } from "@/lib/acpClient.ts";
import { describeAcpReadOnlyReasonKey } from "@/shell/api/acpEventBridge.ts";

export interface AcpSessionControlsBarProps {
  showHistoryTrigger: boolean;
  availableModels: readonly AcpModelInfo[];
  currentModelId: string | null;
  switchingModel: boolean;
  onSelectModel: (modelId: string) => void | Promise<void>;
  historyItems: readonly AcpHistorySessionMetadata[];
  historyLoading: boolean;
  resumingHistoryId: string | null;
  deletingHistoryId: string | null;
  onRefreshHistory: () => void;
  onResumeHistory: (historySessionId: string) => void | Promise<void>;
  onDeleteHistory: (historySessionId: string) => void | Promise<void>;
  readOnlyNotice: { reason?: string; adapterLabel: string } | null;
  onStartNewAcpSession?: () => void;
  className?: string;
}

function formatHistoryTimestamp(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "";
  try {
    return new Date(ms).toLocaleString(undefined, {
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return "";
  }
}

export function AcpSessionControlsBar({
  showHistoryTrigger,
  availableModels,
  currentModelId,
  switchingModel,
  onSelectModel,
  historyItems,
  historyLoading,
  resumingHistoryId,
  deletingHistoryId,
  onRefreshHistory,
  onResumeHistory,
  onDeleteHistory,
  readOnlyNotice,
  onStartNewAcpSession,
  className,
}: AcpSessionControlsBarProps) {
  const { t } = useI18n();
  const [historyOpen, setHistoryOpen] = useState(false);
  const [modelsOpen, setModelsOpen] = useState(false);
  const [historyOpenDown, setHistoryOpenDown] = useState(false);
  const [modelsOpenDown, setModelsOpenDown] = useState(false);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const historyTriggerRef = useRef<HTMLButtonElement | null>(null);
  const modelsTriggerRef = useRef<HTMLButtonElement | null>(null);

  const shouldOpenDownward = (el: HTMLElement | null): boolean => {
    if (!el) return false;
    const rect = el.getBoundingClientRect();
    return rect.top < 340;
  };

  useEffect(() => {
    if (!historyOpen && !modelsOpen) return;
    const onPointerDown = (ev: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(ev.target as Node)) {
        setHistoryOpen(false);
        setModelsOpen(false);
        setConfirmDeleteId(null);
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        setHistoryOpen(false);
        setModelsOpen(false);
        setConfirmDeleteId(null);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [historyOpen, modelsOpen]);

  const showModelPicker = availableModels.length > 0;
  const shouldRenderRow = showHistoryTrigger || showModelPicker || Boolean(readOnlyNotice);
  if (!shouldRenderRow) return null;

  const activeModelObj = availableModels.find((m) => m.modelId === currentModelId);
  const activeModelLabel =
    activeModelObj?.name || currentModelId || t("agent.acp.subModelPlaceholder");

  return (
    <div ref={rootRef} className={cn("flex flex-col gap-2", className)}>
      {readOnlyNotice && (
        <div
          role="status"
          data-testid="acp-readonly-transcript-banner"
          className="flex flex-wrap items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-3 py-2 text-xs text-sp-text-secondary"
        >
          <div className="flex min-w-0 flex-1 items-center gap-2">
            <Info className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
            <span className="min-w-0">
              {t(describeAcpReadOnlyReasonKey(readOnlyNotice.reason), {
                name: readOnlyNotice.adapterLabel,
              })}
            </span>
          </div>
          {onStartNewAcpSession && (
            <button
              type="button"
              data-testid="acp-readonly-new-session-btn"
              onClick={onStartNewAcpSession}
              className="inline-flex h-7 shrink-0 cursor-pointer items-center gap-1 rounded-sp-sm bg-sp-accent-fill px-2 text-xs font-semibold text-white hover:opacity-90"
            >
              <Plus className="h-3 w-3 shrink-0" />
              <span>{t("agent.acp.newSessionFromTranscript")}</span>
            </button>
          )}
        </div>
      )}

      {(showHistoryTrigger || showModelPicker) && (
        <div className="relative flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            {showHistoryTrigger && (
              <div className="relative">
                <button
                  ref={historyTriggerRef}
                  type="button"
                  data-testid="acp-history-trigger"
                  aria-expanded={historyOpen}
                  onClick={() => {
                    const next = !historyOpen;
                    if (next) {
                      setHistoryOpenDown(shouldOpenDownward(historyTriggerRef.current));
                    }
                    setHistoryOpen(next);
                    setModelsOpen(false);
                    setConfirmDeleteId(null);
                    if (next) onRefreshHistory();
                  }}
                  className="inline-flex h-7 cursor-pointer items-center gap-2 rounded-sp-sm border border-sp-line bg-sp-card px-2 text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
                >
                  <History className="h-3 w-3 shrink-0" />
                  <span>
                    {t("agent.acp.historyButton", { count: historyItems.length })}
                  </span>
                  <ChevronDown className="h-3 w-3 shrink-0" />
                </button>

                {historyOpen && (
                  <div
                    data-testid="acp-history-popover"
                    data-placement={historyOpenDown ? "down" : "up"}
                    role="dialog"
                    aria-label={t("agent.acp.historyTitle")}
                    className={cn(
                      "absolute left-0 z-30 w-[360px] max-w-[90vw] rounded-card border border-sp-line bg-sp-card p-2 shadow-modal",
                      historyOpenDown ? "top-full mt-2" : "bottom-full mb-2",
                    )}
                  >
                    <div className="flex items-center justify-between gap-2 border-b border-sp-divider px-2 pb-2">
                      <span className="text-xs font-semibold text-sp-text">
                        {t("agent.acp.historyTitle")}
                      </span>
                      <button
                        type="button"
                        data-testid="acp-history-refresh-btn"
                        disabled={historyLoading}
                        onClick={onRefreshHistory}
                        className="inline-flex h-6 cursor-pointer items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs text-sp-text-secondary hover:bg-sp-hover disabled:opacity-50"
                      >
                        <RefreshCw
                          className={cn("h-3 w-3 shrink-0", historyLoading && "animate-spin")}
                        />
                        <span>{t("agent.acp.historyRefresh")}</span>
                      </button>
                    </div>

                    <div className="mt-2 max-h-[260px] space-y-1 overflow-y-auto eo-visible-scrollbar pr-1">
                      {historyLoading && historyItems.length === 0 ? (
                        <div className="flex items-center gap-2 px-2 py-4 text-xs text-sp-text-muted">
                          <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
                          <span>{t("agent.acp.historyLoading")}</span>
                        </div>
                      ) : historyItems.length === 0 ? (
                        <p className="px-2 py-4 text-xs text-sp-text-muted">
                          {t("agent.acp.historyEmpty")}
                        </p>
                      ) : (
                        historyItems.map((item) => {
                          const isResuming = resumingHistoryId === item.id;
                          const isDeleting = deletingHistoryId === item.id;
                          const anyBusy = resumingHistoryId !== null || deletingHistoryId !== null;
                          const confirmingDelete = confirmDeleteId === item.id;
                          return (
                            <div
                              key={item.id}
                              data-testid={`acp-history-row-${item.id}`}
                              className="space-y-2 rounded-sp-sm border border-sp-line bg-sp-surface p-2"
                            >
                              <div className="flex flex-col gap-1">
                                <span className="truncate text-[13px] text-sp-text">
                                  {item.title}
                                </span>
                                <div className="flex flex-wrap items-center gap-2 text-xs text-sp-text-muted">
                                  <span>{item.adapterLabel}</span>
                                  {item.modelId && (
                                    <span className="rounded-sp-sm border border-sp-line bg-sp-surface-muted px-1 font-mono text-xs text-sp-text-secondary">
                                      {item.modelId}
                                    </span>
                                  )}
                                  {item.updatedAtMs > 0 && (
                                    <span>{formatHistoryTimestamp(item.updatedAtMs)}</span>
                                  )}
                                </div>
                              </div>

                              <div className="flex items-center justify-end gap-2">
                                {!confirmingDelete ? (
                                  <>
                                    <button
                                      type="button"
                                      data-testid={`acp-history-delete-${item.id}`}
                                      disabled={anyBusy}
                                      onClick={() => setConfirmDeleteId(item.id)}
                                      className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-card px-2 text-xs text-sp-danger-text hover:bg-sp-hover disabled:opacity-50"
                                    >
                                      <Trash2 className="h-3 w-3 shrink-0" />
                                      <span>{t("agent.acp.historyDelete")}</span>
                                    </button>
                                    <button
                                      type="button"
                                      data-testid={`acp-history-resume-${item.id}`}
                                      disabled={anyBusy}
                                      aria-busy={isResuming}
                                      onClick={() => {
                                        setHistoryOpen(false);
                                        void onResumeHistory(item.id);
                                      }}
                                      className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-sp-sm bg-sp-accent-fill px-2 text-xs font-semibold text-white hover:opacity-90 disabled:opacity-50"
                                    >
                                      {isResuming ? (
                                        <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
                                      ) : (
                                        <Play className="h-3 w-3 shrink-0" />
                                      )}
                                      <span>{t("agent.acp.historyResume")}</span>
                                    </button>
                                  </>
                                ) : (
                                  <>
                                    <span className="mr-auto text-xs text-sp-danger-text">
                                      {t("agent.acp.historyDeleteConfirm")}
                                    </span>
                                    <button
                                      type="button"
                                      data-testid={`acp-history-delete-cancel-${item.id}`}
                                      onClick={() => setConfirmDeleteId(null)}
                                      className="inline-flex h-7 cursor-pointer items-center rounded-sp-sm border border-sp-line bg-sp-card px-2 text-xs text-sp-text-secondary hover:bg-sp-hover"
                                    >
                                      {t("agent.acp.questionCancel")}
                                    </button>
                                    <button
                                      type="button"
                                      data-testid={`acp-history-delete-confirm-${item.id}`}
                                      disabled={anyBusy || isDeleting}
                                      onClick={() => {
                                        setConfirmDeleteId(null);
                                        void onDeleteHistory(item.id);
                                      }}
                                      className="inline-flex h-7 cursor-pointer items-center rounded-sp-sm bg-sp-danger-strong px-2 text-xs font-semibold text-white hover:opacity-90 disabled:opacity-50"
                                    >
                                      {t("agent.acp.historyDeleteConfirmBtn")}
                                    </button>
                                  </>
                                )}
                              </div>
                            </div>
                          );
                        })
                      )}
                    </div>
                  </div>
                )}
              </div>
            )}

            {showModelPicker && (
              <div className="relative">
                <button
                  ref={modelsTriggerRef}
                  type="button"
                  data-testid="acp-submodel-trigger"
                  aria-expanded={modelsOpen}
                  disabled={switchingModel}
                  onClick={() => {
                    const next = !modelsOpen;
                    if (next) {
                      setModelsOpenDown(shouldOpenDownward(modelsTriggerRef.current));
                    }
                    setModelsOpen(next);
                    setHistoryOpen(false);
                  }}
                  className="inline-flex h-7 cursor-pointer items-center gap-2 rounded-sp-sm border border-sp-line bg-sp-card px-2 text-xs text-sp-text hover:bg-sp-hover disabled:opacity-50"
                >
                  {switchingModel ? (
                    <Loader2 className="h-3 w-3 shrink-0 animate-spin text-sp-accent" />
                  ) : (
                    <Cpu className="h-3 w-3 shrink-0 text-sp-text-muted" />
                  )}
                  <span className="max-w-[180px] truncate">{activeModelLabel}</span>
                  <ChevronDown className="h-3 w-3 shrink-0 text-sp-text-muted" />
                </button>

                {modelsOpen && (
                  <div
                    data-testid="acp-submodel-popover"
                    data-placement={modelsOpenDown ? "down" : "up"}
                    role="listbox"
                    aria-label={t("agent.acp.subModelLabel")}
                    className={cn(
                      "absolute left-0 z-30 min-w-[220px] max-w-[320px] rounded-card border border-sp-line bg-sp-card p-1 shadow-modal",
                      modelsOpenDown ? "top-full mt-2" : "bottom-full mb-2",
                    )}
                  >
                    <div className="px-2 py-1 text-xs font-semibold text-sp-text-muted">
                      {t("agent.acp.subModelLabel")}
                    </div>
                    <div className="max-h-[216px] overflow-y-auto eo-visible-scrollbar">
                      {availableModels.map((model) => {
                        const active = model.modelId === currentModelId;
                        return (
                          <button
                            key={model.modelId}
                            type="button"
                            role="option"
                            aria-selected={active}
                            data-testid={`acp-submodel-option-${model.modelId}`}
                            onClick={() => {
                              setModelsOpen(false);
                              if (!active) {
                                void onSelectModel(model.modelId);
                              }
                            }}
                            className={cn(
                              "flex w-full cursor-pointer items-center justify-between gap-2 rounded-sp-sm px-2 py-2 text-left text-[13px] transition-colors",
                              active
                                ? "bg-sp-surface-muted font-semibold text-sp-text"
                                : "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                            )}
                          >
                            <span className="flex min-w-0 flex-1 flex-col">
                              <span className="truncate">{model.name || model.modelId}</span>
                              {model.description && (
                                <span className="truncate text-xs font-normal text-sp-text-muted">
                                  {model.description}
                                </span>
                              )}
                            </span>
                            {active && <Check className="h-3.5 w-3.5 shrink-0 text-sp-accent" />}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
