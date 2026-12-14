/**
 * AgentMessageActionBar.tsx
 * Icon-only per-turn message action bar for user and assistant messages:
 * - User turn (`[data-testid="agent-user-turn-actions"]`): Icon-only Copy, Edit & Resend (with inline editor), Revert Turn.
 * - Assistant turn (`[data-testid="agent-assistant-turn-actions"]`): Icon-only Copy, Retry/Stop, and EOStage-style hover Usage Icon on the same row.
 */

import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  ArrowUpRight,
  BarChart2,
  Check,
  Copy,
  Pencil,
  RotateCcw,
  Send,
  ShieldAlert,
  ShieldCheck,
  Square,
  Undo2,
  X,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { cleanCopyableMarkdown } from "@/shell/api/agentThinkSplitLogic";
import { turnUsageText } from "@/shell/api/agentUsage";
import type { RunUsageDetailState } from "../agentRunUsageHooks";

export interface ActionBarCitationRef {
  label: string;
  kindZh: string;
  verified: boolean | null;
  reasonZh?: string | null;
  batchId?: string | null;
}

export interface ActionBarCitationEvidence {
  status: "verified" | "partial" | "unverified" | "uncited";
  statusLabel: string;
  count: number;
  reason?: string | null;
  uncitedClaims?: number;
  refs: ActionBarCitationRef[];
}

export async function copyTextToClipboard(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fallback for non-secure or headless test environments
    }
  }
  if (typeof document !== "undefined") {
    try {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.setAttribute("readonly", "true");
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      const ok = typeof document.execCommand === "function" ? document.execCommand("copy") : true;
      document.body.removeChild(ta);
      return ok;
    } catch {
      return false;
    }
  }
  return false;
}

export interface AgentMessageActionBarProps {
  role: "user" | "assistant";
  content: string;
  turnIndex?: number;
  runId?: string;
  isRunning?: boolean;
  onEditResend?: (newText: string, turnIndex?: number) => void | Promise<void>;
  onRevertTurn?: (turnIndex?: number) => void | Promise<void>;
  isEditing?: boolean;
  onEditingChange?: (editing: boolean) => void;
  onRetryTurn?: (runId?: string, turnIndex?: number) => void | Promise<void>;
  onStopRun?: (runId?: string) => void | Promise<void>;
  onCopy?: (copiedCleanText: string) => void;
  usageTotal?: unknown;
  usageDetail?: RunUsageDetailState;
  onRequestUsageDetail?: () => void;
  citationEvidence?: ActionBarCitationEvidence | null;
  onSelectBatchRef?: (batchId: string) => void;
  evidenceOnly?: boolean;
  className?: string;
}

const ICON_BTN_CLASS =
  "inline-flex h-7 w-7 items-center justify-center rounded-md text-sp-text-muted hover:bg-sp-hover hover:text-sp-text disabled:opacity-45 disabled:cursor-not-allowed transition-colors duration-fast ease-sp cursor-pointer";

export function AgentMessageActionBar({
  role,
  content,
  turnIndex,
  runId,
  isRunning = false,
  onEditResend,
  onRevertTurn,
  isEditing: controlledEditing,
  onEditingChange,
  onRetryTurn,
  onStopRun,
  onCopy,
  usageTotal,
  usageDetail,
  onRequestUsageDetail,
  citationEvidence = null,
  onSelectBatchRef,
  evidenceOnly = false,
  className,
}: AgentMessageActionBarProps) {
  const { t } = useI18n();
  const [copied, setCopied] = useState(false);
  const [internalEditing, setInternalEditing] = useState(false);
  const [draftText, setDraftText] = useState(content);
  const [usageHovered, setUsageHovered] = useState(false);
  const [usagePinned, setUsagePinned] = useState(false);
  const [citationHovered, setCitationHovered] = useState(false);
  const [citationPinned, setCitationPinned] = useState(false);
  const usageWrapRef = useRef<HTMLDivElement | null>(null);
  const citationWrapRef = useRef<HTMLDivElement | null>(null);
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const isEditing = controlledEditing !== undefined ? controlledEditing : internalEditing;
  const usageSummary = role === "assistant" ? turnUsageText(usageTotal) : null;
  const cachedHitLabel = (() => {
    if (!usageTotal || typeof usageTotal !== "object" || Array.isArray(usageTotal)) return null;
    const u = usageTotal as Record<string, unknown>;
    const cached =
      typeof u.cached === "number" && Number.isSafeInteger(u.cached) && u.cached > 0
        ? u.cached
        : typeof u.cached_tokens === "number" && Number.isSafeInteger(u.cached_tokens) && u.cached_tokens > 0
          ? u.cached_tokens
          : 0;
    if (cached <= 0) return null;
    const formatted = String(cached).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
    return `命中缓存 ${formatted}`;
  })();
  const showUsagePopover = usageSummary !== null && (usageHovered || usagePinned);
  const hasCitations = Boolean(
    role === "assistant" && citationEvidence && citationEvidence.status !== "uncited"
  );
  const showCitationPopover = hasCitations && (citationHovered || citationPinned);
  void usageDetail;

  const setEditing = useCallback(
    (next: boolean) => {
      if (onEditingChange) {
        onEditingChange(next);
      } else {
        setInternalEditing(next);
      }
    },
    [onEditingChange]
  );

  useEffect(() => {
    setDraftText(content);
  }, [content]);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
    };
  }, []);

  useEffect(() => {
    if (!usagePinned && !citationPinned) return;
    const handleOutside = (e: MouseEvent) => {
      if (usagePinned && usageWrapRef.current && !usageWrapRef.current.contains(e.target as Node)) {
        setUsagePinned(false);
      }
      if (
        citationPinned &&
        citationWrapRef.current &&
        !citationWrapRef.current.contains(e.target as Node)
      ) {
        setCitationPinned(false);
      }
    };
    const handleEsc = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setUsagePinned(false);
        setCitationPinned(false);
      }
    };
    document.addEventListener("mousedown", handleOutside);
    document.addEventListener("keydown", handleEsc);
    return () => {
      document.removeEventListener("mousedown", handleOutside);
      document.removeEventListener("keydown", handleEsc);
    };
  }, [citationPinned, usagePinned]);

  const handleCopy = useCallback(async () => {
    const cleanText = role === "assistant" ? cleanCopyableMarkdown(content) : content.trim();
    await copyTextToClipboard(cleanText);
    onCopy?.(cleanText);
    setCopied(true);
    if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
    copyTimerRef.current = setTimeout(() => setCopied(false), 1800);
  }, [content, onCopy, role]);

  const handleOpenEdit = useCallback(() => {
    setDraftText(content);
    setEditing(true);
  }, [content, setEditing]);

  const handleCancelEdit = useCallback(() => {
    setDraftText(content);
    setEditing(false);
  }, [content, setEditing]);

  const handleConfirmEdit = useCallback(async () => {
    const trimmed = draftText.trim();
    if (!trimmed || !onEditResend) return;
    setEditing(false);
    await onEditResend(trimmed, turnIndex);
  }, [draftText, onEditResend, setEditing, turnIndex]);

  if (role === "user") {
    return (
      <div className={cn("flex flex-col items-end gap-2 w-full", className)}>
        {isEditing && (
          <div
            data-testid="agent-inline-edit-box"
            className="w-full rounded-xl border border-sp-accent bg-sp-card p-3 shadow-card flex flex-col gap-2"
          >
            <textarea
              data-testid="agent-edit-textarea"
              value={draftText}
              onChange={(e) => setDraftText(e.target.value)}
              placeholder={t("agent.actions.editPlaceholder")}
              rows={3}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  e.preventDefault();
                  handleCancelEdit();
                } else if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                  e.preventDefault();
                  void handleConfirmEdit();
                }
              }}
              className="w-full resize-y rounded-lg border border-sp-line bg-sp-canvas px-3 py-2 text-sm text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none select-text"
            />
            <div className="flex items-center justify-end gap-2">
              <button
                type="button"
                data-testid="btn-cancel-edit-msg"
                onClick={handleCancelEdit}
                className="inline-flex items-center gap-1 rounded-lg border border-sp-line bg-sp-surface-muted px-2.5 py-1 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
                <span>{t("agent.actions.cancelEdit")}</span>
              </button>
              <button
                type="button"
                data-testid="btn-confirm-edit-resend"
                disabled={draftText.trim().length === 0 || isRunning}
                onClick={() => void handleConfirmEdit()}
                className="inline-flex items-center gap-1 rounded-lg bg-sp-accent px-3 py-1 text-xs font-medium text-sp-canvas hover:bg-sp-accent-strong disabled:opacity-50 disabled:cursor-not-allowed transition-colors duration-fast ease-sp cursor-pointer"
              >
                <Send className="h-3.5 w-3.5" />
                <span>{t("agent.actions.confirmEditResend")}</span>
              </button>
            </div>
          </div>
        )}

        <div
          data-testid="agent-user-turn-actions"
          className="flex items-center justify-end gap-0.5 opacity-80 group-hover:opacity-100 focus-within:opacity-100 transition-opacity duration-fast select-none"
        >
          <button
            type="button"
            data-testid="btn-copy-user-msg"
            data-copied={copied ? "true" : "false"}
            onClick={() => void handleCopy()}
            title={copied ? t("agent.actions.copied") : t("agent.actions.copyMessage")}
            aria-label={copied ? t("agent.actions.copied") : t("agent.actions.copyMessage")}
            className={ICON_BTN_CLASS}
          >
            {copied ? (
              <Check className="h-3.5 w-3.5 text-sp-status-success" />
            ) : (
              <Copy className="h-3.5 w-3.5" />
            )}
          </button>

          {onEditResend && (
            <button
              type="button"
              data-testid="btn-edit-resend-msg"
              disabled={isRunning}
              onClick={handleOpenEdit}
              title={t("agent.actions.editResend")}
              aria-label={t("agent.actions.editResend")}
              className={ICON_BTN_CLASS}
            >
              <Pencil className="h-3.5 w-3.5" />
            </button>
          )}

          {onRevertTurn && (
            <button
              type="button"
              data-testid="btn-revert-turn"
              onClick={() => void onRevertTurn(turnIndex)}
              title={
                onEditResend
                  ? t("agent.actions.revertTurn")
                  : t("agent.actions.revertAndEdit")
              }
              aria-label={
                onEditResend
                  ? t("agent.actions.revertTurn")
                  : t("agent.actions.revertAndEdit")
              }
              className={ICON_BTN_CLASS}
            >
              <Undo2 className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
      </div>
    );
  }

  return (
    <div
      data-testid={
        evidenceOnly ? "agent-assistant-evidence-actions" : "agent-assistant-turn-actions"
      }
      className={cn(
        "flex items-center justify-start gap-0.5 opacity-80 group-hover:opacity-100 focus-within:opacity-100 transition-opacity duration-fast select-none",
        className
      )}
    >
      {!evidenceOnly && (
        <button
          type="button"
          data-testid="btn-copy-assistant-msg"
          data-copied={copied ? "true" : "false"}
          onClick={() => void handleCopy()}
          title={copied ? t("agent.actions.copied") : t("agent.actions.copyMessage")}
          aria-label={copied ? t("agent.actions.copied") : t("agent.actions.copyMessage")}
          className={ICON_BTN_CLASS}
        >
          {copied ? (
            <Check className="h-3.5 w-3.5 text-sp-status-success" />
          ) : (
            <Copy className="h-3.5 w-3.5" />
          )}
        </button>
      )}

      {!evidenceOnly && (isRunning
        ? onStopRun && (
            <button
              type="button"
              data-testid="btn-stop-run"
              onClick={() => void onStopRun(runId)}
              title={t("agent.actions.stopRun")}
              aria-label={t("agent.actions.stopRun")}
              className="inline-flex h-7 w-7 items-center justify-center rounded-md text-sp-danger-text bg-sp-danger-bg hover:opacity-90 transition-opacity duration-fast ease-sp cursor-pointer"
            >
              <Square className="h-3 w-3 fill-current" />
            </button>
          )
        : onRetryTurn && (
            <button
              type="button"
              data-testid="btn-retry-turn"
              onClick={() => void onRetryTurn(runId, turnIndex)}
              title={t("agent.actions.retryTurn")}
              aria-label={t("agent.actions.retryTurn")}
              className={ICON_BTN_CLASS}
            >
              <RotateCcw className="h-3.5 w-3.5" />
            </button>
          ))}

      {!evidenceOnly && usageSummary !== null && (
        <div
          ref={usageWrapRef}
          className="relative inline-flex"
          onMouseEnter={() => {
            onRequestUsageDetail?.();
            setUsageHovered(true);
          }}
          onMouseLeave={() => setUsageHovered(false)}
        >
          <button
            type="button"
            data-testid="btn-turn-usage-icon"
            aria-label={t("agent.actions.turnUsage")}
            aria-expanded={showUsagePopover}
            onFocus={() => {
              onRequestUsageDetail?.();
              setUsageHovered(true);
            }}
            onBlur={() => setUsageHovered(false)}
            onClick={() => {
              onRequestUsageDetail?.();
              setUsagePinned((prev) => !prev);
            }}
            className={cn(
              ICON_BTN_CLASS,
              showUsagePopover && "bg-sp-hover text-sp-text"
            )}
          >
            <BarChart2 className="h-3.5 w-3.5" />
          </button>

          {showUsagePopover && (
            <div
              role="tooltip"
              data-testid="turn-usage-popover"
              className="absolute -bottom-1.5 left-[calc(100%+8px)] z-50 w-max min-w-[220px] max-w-[380px] rounded-lg border border-sp-line bg-sp-surface px-3 py-1.5 text-xs text-sp-text shadow-overlay dark:bg-sp-card select-text"
            >
              <div className="flex items-center justify-between gap-3 leading-5 whitespace-nowrap">
                <span className="font-semibold text-sp-text">
                  {t("agent.actions.turnUsageTitle")}
                </span>
                <span className="text-sp-text-secondary tabular-nums">
                  {usageSummary.replace(/^本轮用量\s*/, "")}
                  {cachedHitLabel ? ` · ${cachedHitLabel}` : ""}
                </span>
              </div>
            </div>
          )}
        </div>
      )}

      {hasCitations && citationEvidence && (
        <div
          ref={citationWrapRef}
          className="relative inline-flex"
          onMouseEnter={() => setCitationHovered(true)}
          onMouseLeave={() => setCitationHovered(false)}
        >
          <button
            type="button"
            data-testid="btn-turn-citations"
            aria-label={`${t("agent.conclusion.evidence")} · ${citationEvidence.statusLabel} (${citationEvidence.count})`}
            title={`${t("agent.conclusion.evidence")} · ${citationEvidence.statusLabel}`}
            aria-expanded={showCitationPopover}
            onFocus={() => setCitationHovered(true)}
            onBlur={() => setCitationHovered(false)}
            onClick={() => setCitationPinned((prev) => !prev)}
            className={cn(
              ICON_BTN_CLASS,
              showCitationPopover && "bg-sp-hover text-sp-text"
            )}
          >
            {citationEvidence.status === "verified" ? (
              <ShieldCheck className="h-3.5 w-3.5 text-sp-success-text" />
            ) : (
              <ShieldAlert className="h-3.5 w-3.5 text-sp-warning-text" />
            )}
          </button>

          {showCitationPopover && (
            <div
              role="dialog"
              aria-label={t("agent.conclusion.evidence")}
              data-testid="turn-citations-popover"
              className="absolute -bottom-1.5 left-[calc(100%+8px)] z-50 w-[300px] max-w-[80vw] rounded-lg border border-sp-line bg-sp-surface p-2.5 text-xs text-sp-text shadow-overlay dark:bg-sp-card select-text"
            >
              <div className="flex items-center justify-between gap-2 pb-1.5 border-b border-sp-divider">
                <span className="inline-flex items-center gap-1.5 font-semibold">
                  {citationEvidence.status === "verified" ? (
                    <ShieldCheck className="h-3.5 w-3.5 text-sp-success-text shrink-0" />
                  ) : (
                    <ShieldAlert className="h-3.5 w-3.5 text-sp-warning-text shrink-0" />
                  )}
                  <span>{citationEvidence.statusLabel}</span>
                </span>
                <span className="text-sp-text-muted">
                  {t("agent.conclusion.referenceCount", { count: citationEvidence.count })}
                </span>
              </div>
              {citationEvidence.reason && citationEvidence.status !== "verified" && (
                <p className="mt-1.5 text-xs leading-snug text-sp-text-secondary">
                  {citationEvidence.reason}
                </p>
              )}
              {citationEvidence.refs.length > 0 && (
                <div className="mt-2 max-h-48 overflow-y-auto space-y-1">
                  {citationEvidence.refs.map((rf, idx) => (
                    <div
                      key={idx}
                      className="flex items-center justify-between gap-2 rounded-md bg-sp-card/80 border border-sp-line px-2 py-1"
                    >
                      <div className="flex items-center gap-1.5 min-w-0">
                        <span className="px-1 py-0.5 rounded bg-sp-surface-muted text-xs text-sp-text-secondary border border-sp-line shrink-0">
                          {rf.kindZh}
                        </span>
                        {onSelectBatchRef && rf.batchId ? (
                          <button
                            type="button"
                            onClick={() => {
                              onSelectBatchRef(rf.batchId!);
                              setCitationPinned(false);
                              setCitationHovered(false);
                            }}
                            className="inline-flex items-center gap-0.5 min-w-0 text-xs font-medium text-sp-text hover:text-sp-accent cursor-pointer"
                          >
                            <span className="truncate">{rf.label}</span>
                            <ArrowUpRight className="h-3 w-3 shrink-0 text-sp-text-muted" />
                          </button>
                        ) : (
                          <span className="truncate font-medium text-sp-text">{rf.label}</span>
                        )}
                      </div>
                      <span
                        title={rf.reasonZh ?? undefined}
                        className={cn(
                          "text-xs font-medium shrink-0",
                          rf.verified === true
                            ? "text-sp-success-text"
                            : "text-sp-text-muted"
                        )}
                      >
                        {rf.verified === true
                          ? t("agent.conclusion.verified")
                          : rf.verified === false
                            ? t("agent.conclusion.unverified")
                            : t("agent.conclusion.unknown")}
                      </span>
                    </div>
                  ))}
                </div>
              )}
              {typeof citationEvidence.uncitedClaims === "number" &&
                citationEvidence.uncitedClaims > 0 && (
                  <p className="mt-1.5 text-xs text-sp-text-muted">
                    {t("agent.conclusion.uncitedClaims", {
                      count: citationEvidence.uncitedClaims,
                    })}
                  </p>
                )}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
