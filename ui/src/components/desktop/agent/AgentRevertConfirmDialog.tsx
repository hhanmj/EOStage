/**
 * AgentRevertConfirmDialog.tsx
 * Clean confirmation dialog when clicking "撤回并编辑" on a user message.
 */

import React, { useEffect, useState } from "react";
import { AlertTriangle, X } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";

export interface AgentRevertConfirmDialogProps {
  open: boolean;
  isRunning?: boolean;
  previewText?: string;
  onCancel: () => void;
  onConfirm: (restoreWorkspace: boolean) => void | Promise<void>;
}

export function AgentRevertConfirmDialog({
  open,
  isRunning = false,
  previewText,
  onCancel,
  onConfirm,
}: AgentRevertConfirmDialogProps) {
  const { t } = useI18n();
  const [restoreWorkspace, setRestoreWorkspace] = useState(true);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (open) {
      setRestoreWorkspace(true);
      setBusy(false);
    }
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        if (!busy) onCancel();
      } else if (e.key === "Enter" && !busy) {
        const tag = (e.target as HTMLElement | null)?.tagName;
        if (tag !== "INPUT" && tag !== "BUTTON") {
          e.preventDefault();
          void handleConfirmClick();
        }
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, busy, restoreWorkspace, onCancel]);

  if (!open) return null;

  const handleConfirmClick = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await onConfirm(restoreWorkspace);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="agent-revert-dialog-title"
      data-testid="agent-revert-confirm-dialog"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/45 px-4"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget && !busy) {
          onCancel();
        }
      }}
    >
      <div className="w-full max-w-[440px] rounded-2xl border border-sp-line bg-sp-surface p-5 shadow-overlay flex flex-col gap-4">
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-center gap-2 min-w-0">
            <AlertTriangle className="h-4 w-4 shrink-0 text-sp-accent" />
            <h2
              id="agent-revert-dialog-title"
              className="text-base font-semibold text-sp-text leading-tight"
            >
              {t("agent.actions.revertConfirmTitle")}
            </h2>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={onCancel}
            aria-label={t("agent.actions.revertConfirmCancel")}
            className="inline-flex h-7 w-7 items-center justify-center rounded-lg text-sp-text-muted hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast cursor-pointer disabled:opacity-45"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="flex flex-col gap-2 text-xs leading-[1.6] text-sp-text-secondary">
          <p>{t("agent.actions.revertConfirmBody")}</p>
          {isRunning && (
            <p className="rounded-lg border border-sp-accent/35 bg-sp-accent/10 px-2.5 py-1.5 text-sp-text font-medium">
              {t("agent.actions.revertConfirmRunningNotice")}
            </p>
          )}
          {previewText && previewText.trim().length > 0 && (
            <div className="rounded-lg border border-sp-line bg-sp-card px-2.5 py-1.5 text-xs text-sp-text truncate">
              {previewText.trim()}
            </div>
          )}
        </div>

        <label className="flex items-start gap-2.5 rounded-xl border border-sp-line bg-sp-card px-3 py-2.5 text-xs text-sp-text cursor-pointer select-none hover:bg-sp-hover/60 transition-colors duration-fast">
          <input
            type="checkbox"
            data-testid="agent-revert-restore-workspace-checkbox"
            checked={restoreWorkspace}
            disabled={busy}
            onChange={(e) => setRestoreWorkspace(e.target.checked)}
            className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-[var(--sp-accent)] cursor-pointer"
          />
          <span className="leading-[1.5]">
            {t("agent.actions.revertConfirmRestoreWorkspace")}
          </span>
        </label>

        <div className="flex items-center justify-end gap-2 pt-1">
          <button
            type="button"
            data-testid="btn-cancel-revert-confirm"
            disabled={busy}
            onClick={onCancel}
            className={cn(
              "inline-flex items-center justify-center rounded-lg border border-sp-line bg-sp-surface-muted px-3.5 py-1.5 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast cursor-pointer",
              busy && "opacity-45 cursor-not-allowed"
            )}
          >
            {t("agent.actions.revertConfirmCancel")}
          </button>
          <button
            type="button"
            data-testid="btn-confirm-revert-action"
            disabled={busy}
            onClick={() => void handleConfirmClick()}
            className={cn(
              "inline-flex items-center justify-center rounded-lg bg-sp-accent px-4 py-1.5 text-xs font-semibold text-sp-canvas hover:bg-sp-accent-strong transition-colors duration-fast cursor-pointer",
              busy && "opacity-45 cursor-not-allowed"
            )}
          >
            {t("agent.actions.revertConfirmOk")}
          </button>
        </div>
      </div>
    </div>
  );
}
