import React, { useEffect, useRef } from "react";
import { X } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { ModalOverlay } from "./ModalOverlay";

export interface InspectionDrawerProps {
  open: boolean;
  onClose: () => void;
  title: string;
  children: React.ReactNode;
  actions?: React.ReactNode;
  className?: string;
  testId?: string;
  closeLabel?: string;
}

/**
 * Read-only right-side inspector built on the shared ModalOverlay stack.
 * It is non-modal: the workbench remains visible and keyboard-reachable,
 * while the transparent shield catches accidental outside interaction.
 */
export function InspectionDrawer({
  open,
  onClose,
  title,
  children,
  actions,
  className,
  testId = "inspection-drawer",
  closeLabel,
}: InspectionDrawerProps) {
  const { t } = useI18n();
  const closeRef = useRef<HTMLButtonElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) return;
    const previous = typeof document !== "undefined" ? document.activeElement : null;
    const timer = window.setTimeout(() => closeRef.current?.focus(), 0);
    return () => {
      window.clearTimeout(timer);
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, [open]);

  if (!open) return null;

  return (
    <ModalOverlay
      role="dialog"
      aria-modal={false}
      aria-label={title}
      data-testid={testId}
      transparentBackdrop
      closeOnBackdropClick
      onClose={() => onCloseRef.current()}
      className="justify-end p-0"
    >
      <div
        data-testid={`${testId}-panel`}
        className={cn(
          "flex h-full w-sp-inspector max-w-[92vw] flex-col border-l border-sp-line bg-sp-surface text-sp-text shadow-modal",
          className,
        )}
        onKeyDown={(event) => {
          if (
            event.key !== "Escape" ||
            event.defaultPrevented ||
            (event.nativeEvent as KeyboardEvent).isComposing
          ) return;
          event.preventDefault();
          event.stopPropagation();
          onCloseRef.current();
        }}
      >
        <header className="flex min-h-12 shrink-0 items-center gap-3 border-b border-sp-line px-4 py-2">
          <h2 className="min-w-0 flex-1 truncate text-sm font-semibold" title={title}>
            {title}
          </h2>
          {actions}
          <button
            ref={closeRef}
            type="button"
            onClick={() => onCloseRef.current()}
            aria-label={closeLabel ?? t("agent.exportedFile.closePreview")}
            title={closeLabel ?? t("agent.exportedFile.closePreview")}
            data-testid={`${testId}-close`}
            className="flex h-7 w-7 shrink-0 items-center justify-center rounded-sp-sm text-sp-text-muted outline-none transition-colors duration-fast ease-sp hover:bg-sp-hover hover:text-sp-text focus-visible:ring-1 focus-visible:ring-sp-accent cursor-pointer"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </header>
        <div className="min-h-0 flex-1 overflow-y-auto p-4">{children}</div>
      </div>
    </ModalOverlay>
  );
}
