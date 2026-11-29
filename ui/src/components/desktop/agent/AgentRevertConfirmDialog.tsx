/**
 * AgentRevertConfirmDialog.tsx
 * Clean confirmation dialog when clicking "撤回并编辑" on a user message.
 */

import React, { useEffect, useState } from "react";
import { X } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { ModalOverlay } from "@/components/ui/ModalOverlay";

export interface AgentRevertConfirmDialogProps {
  open: boolean;
  isRunning?: boolean;
  /** @deprecated No longer displayed inside the simplified undo confirmation dialog. */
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
    <ModalOverlay
      role="dialog"
      aria-modal={true}
      aria-labelledby="agent-revert-dialog-title"
      data-testid="agent-revert-confirm-dialog"
      closeOnBackdropClick={false}
      onClose={() => {
        if (!busy) onCancel();
      }}
      className="z-50"
    >
      <div
        className="w-full max-w-[400px] rounded-[16px] border border-sp-line bg-sp-surface p-5 shadow-modal flex flex-col gap-3.5"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between gap-3">
          <h2
            id="agent-revert-dialog-title"
            className="text-[15px] font-semibold text-sp-text leading-tight"
          >
            {t("agent.actions.revertConfirmTitle")}
          </h2>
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

        <p className="text-xs leading-[1.6] text-sp-text-secondary">
          {t("agent.actions.revertConfirmBody")}
        </p>

        {isRunning && (
          <p className="rounded-lg border border-sp-accent/35 bg-sp-accent/10 px-2.5 py-1.5 text-xs text-sp-text font-medium">
            {t("agent.actions.revertConfirmRunningNotice")}
          </p>
        )}

        <label className="flex items-center gap-2.5 py-1 text-xs text-sp-text cursor-pointer select-none">
          <input
            type="checkbox"
            data-testid="agent-revert-restore-workspace-checkbox"
            checked={restoreWorkspace}
            disabled={busy}
            onChange={(e) => setRestoreWorkspace(e.target.checked)}
            className="h-4 w-4 shrink-0 rounded border border-sp-line accent-[var(--sp-accent)] cursor-pointer"
          />
          <span className="leading-snug">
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
              "inline-flex items-center justify-center rounded-full px-3.5 py-1.5 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast cursor-pointer",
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
              "inline-flex items-center justify-center gap-1.5 rounded-full bg-sp-accent px-4 py-1.5 text-xs font-semibold text-white hover:opacity-95 transition-opacity duration-fast cursor-pointer",
              busy && "opacity-45 cursor-not-allowed"
            )}
          >
            <span>{t("agent.actions.revertConfirmOk")}</span>
            <span aria-hidden="true" className="text-xs opacity-85">↵</span>
          </button>
        </div>
      </div>
    </ModalOverlay>
  );
}
