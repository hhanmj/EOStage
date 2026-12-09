import React, { useEffect, useId, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  Terminal,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  buildLocal2SafeCommandForTask,
  isCompletedAsfBurstTask,
  type BurstCommandShell,
} from "@/lib/burstLocal2SafeCommand";
import type { ApplicationTask } from "@/shell/api/types";
import { BurstSafePreflightCard } from "./BurstSafePreflightCard";

export interface BurstLocal2SafeActionBarProps {
  task: ApplicationTask;
  compact?: boolean;
  onOpenRuntimeSettings?: () => void;
  onOpenInsarHyp3?: () => void;
}

type CopyState = "idle" | "copied" | "failed";

interface CopyFeedback {
  key: string;
  state: CopyState;
}

function initialShell(): BurstCommandShell {
  if (typeof navigator === "undefined") return "posix";
  const platform = `${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`;
  return /windows|win32|win64/i.test(platform) ? "powershell" : "posix";
}

function taskOutputDirKey(task: ApplicationTask): string {
  const restoredPath = (task as ApplicationTask & { output_path?: unknown }).output_path;
  const value = task.output_dir ?? restoredPath;
  return typeof value === "string" ? value : "";
}

export function BurstLocal2SafeActionBar({
  task,
  compact = false,
  onOpenRuntimeSettings,
  onOpenInsarHyp3,
}: BurstLocal2SafeActionBarProps) {
  if (!isCompletedAsfBurstTask(task)) return null;
  return (
    <BurstLocal2SafeActionBarContent
      task={task}
      compact={compact}
      onOpenRuntimeSettings={onOpenRuntimeSettings}
      onOpenInsarHyp3={onOpenInsarHyp3}
    />
  );
}

function BurstLocal2SafeActionBarContent({
  task,
  compact,
  onOpenRuntimeSettings,
  onOpenInsarHyp3,
}: Required<Pick<BurstLocal2SafeActionBarProps, "compact">> &
  Pick<
    BurstLocal2SafeActionBarProps,
    "task" | "onOpenRuntimeSettings" | "onOpenInsarHyp3"
  >) {
  const { t } = useI18n();
  const commandPreviewId = useId();
  const [safePreflightOpen, setSafePreflightOpen] = useState(false);
  const [shell, setShell] = useState<BurstCommandShell>(initialShell);
  const [previewOpen, setPreviewOpen] = useState(false);
  const result = useMemo(
    () => buildLocal2SafeCommandForTask(task, shell),
    [task, shell],
  );
  const outputDirKey = taskOutputDirKey(task);
  const identityKey = `${task.task_id}\u0000${shell}\u0000${outputDirKey}`;
  const [copyFeedback, setCopyFeedback] = useState<CopyFeedback>(() => ({
    key: identityKey,
    state: "idle",
  }));
  const copyGenerationRef = useRef(0);
  const resetTimerRef = useRef<number | null>(null);
  const copyState = copyFeedback.key === identityKey ? copyFeedback.state : "idle";

  useEffect(() => {
    copyGenerationRef.current += 1;
    setCopyFeedback({ key: identityKey, state: "idle" });
    return () => {
      copyGenerationRef.current += 1;
      if (resetTimerRef.current !== null) {
        window.clearTimeout(resetTimerRef.current);
        resetTimerRef.current = null;
      }
    };
  }, [identityKey]);

  const scheduleCopyReset = (key: string) => {
    if (resetTimerRef.current !== null) window.clearTimeout(resetTimerRef.current);
    resetTimerRef.current = window.setTimeout(() => {
      resetTimerRef.current = null;
      setCopyFeedback({ key, state: "idle" });
    }, 3000);
  };

  const copyCommand = async () => {
    if (!result.ok) return;
    const command = result.command;
    const key = identityKey;
    const generation = ++copyGenerationRef.current;
    setCopyFeedback({ key, state: "idle" });
    try {
      const clipboard = typeof navigator !== "undefined" ? navigator.clipboard : undefined;
      if (!clipboard || typeof clipboard.writeText !== "function") {
        throw new Error("clipboard unavailable");
      }
      await clipboard.writeText(command);
      if (generation !== copyGenerationRef.current) return;
      setCopyFeedback({ key, state: "copied" });
      scheduleCopyReset(key);
    } catch {
      if (generation !== copyGenerationRef.current) return;
      setCopyFeedback({ key, state: "failed" });
      scheduleCopyReset(key);
    }
  };

  const copyLabel = t(
    copyState === "copied"
      ? "downloads.local2Safe.copied"
      : copyState === "failed"
        ? "downloads.local2Safe.copyFailed"
        : result.ok
          ? "downloads.local2Safe.copy"
          : "downloads.local2Safe.copyUnavailable",
  );
  const CopyIcon = copyState === "copied" ? Check : copyState === "failed" ? AlertCircle : Copy;

  return (
    <section
      data-testid="burst-local2safe-action-bar"
      aria-label={t("downloads.local2Safe.title")}
      className={cn(
        "rounded-sp-sm border border-sp-line bg-sp-surface-muted text-sp-text",
        compact ? "p-2" : "p-3",
      )}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <Terminal className="h-4 w-4 shrink-0 text-sp-text-secondary" aria-hidden="true" />
          <h3 className="text-xs font-semibold text-sp-text">
            {t("downloads.local2Safe.title")}
          </h3>
        </div>
        <div
          role="group"
          aria-label={t("downloads.local2Safe.shellAria")}
          className="inline-flex items-center rounded-sp-sm bg-sp-hover p-0.5"
        >
          {([
            ["posix", "downloads.local2Safe.shellPosix"],
            ["powershell", "downloads.local2Safe.shellPowerShell"],
          ] as const).map(([value, labelKey]) => (
            <button
              key={value}
              type="button"
              aria-pressed={shell === value}
              onClick={() => setShell(value)}
              className={cn(
                "inline-flex h-7 items-center rounded-sp-sm px-2 text-xs font-medium transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                shell === value
                  ? "bg-sp-surface text-sp-text shadow-card"
                  : "text-sp-text-secondary hover:text-sp-text",
              )}
            >
              {t(labelKey)}
            </button>
          ))}
        </div>
      </div>

      {!result.ok ? (
        <div
          role="alert"
          data-testid="burst-local2safe-warning"
          className="mt-2 flex items-start gap-2 rounded-sp-sm border border-sp-warning-text/30 bg-sp-warning-bg p-2 text-xs text-sp-warning-text"
        >
          <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <div className="min-w-0">
            <div className="font-semibold">{t("downloads.local2Safe.warningTitle")}</div>
            <div className="mt-1 break-words">{result.reason}</div>
          </div>
        </div>
      ) : (
        <>
          <div className="mt-2 flex flex-wrap items-center gap-2">
            <button
              type="button"
              data-testid="burst-local2safe-copy"
              aria-live="polite"
              onClick={() => void copyCommand()}
              className={cn(
                "inline-flex h-sp-control shrink-0 items-center gap-1.5 rounded-sp-sm px-3 text-xs font-semibold transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                copyState === "failed"
                  ? "bg-sp-danger-bg text-sp-danger-text hover:opacity-90"
                  : "bg-sp-accent-fill text-sp-accent-ink hover:opacity-90",
              )}
            >
              <CopyIcon className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{copyLabel}</span>
            </button>
            <button
              type="button"
              data-testid="burst-local2safe-preview-toggle"
              aria-expanded={previewOpen}
              aria-controls={commandPreviewId}
              onClick={() => setPreviewOpen((open) => !open)}
              className="inline-flex h-sp-control shrink-0 items-center gap-1 rounded-sp-sm px-2 text-xs font-medium text-sp-text-secondary transition-colors duration-fast ease-sp hover:bg-sp-hover hover:text-sp-text cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
            >
              {previewOpen ? (
                <ChevronUp className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              <span>
                {t(previewOpen ? "downloads.local2Safe.hideCommand" : "downloads.local2Safe.showCommand")}
              </span>
            </button>
          </div>

          {previewOpen && (
            <pre
              id={commandPreviewId}
              data-testid="burst-local2safe-command-preview"
              className="mt-2 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded-sp-sm border border-sp-line bg-sp-canvas p-2 font-mono text-xs leading-relaxed text-sp-text-secondary select-all"
            >
              {result.command}
            </pre>
          )}

          <p className="mt-2 text-xs leading-relaxed text-sp-text-muted">
            {t("downloads.local2Safe.notice")}
          </p>
          {onOpenInsarHyp3 && (
            <button
              type="button"
              onClick={onOpenInsarHyp3}
              className="mt-1 rounded-sp-sm px-1 text-xs font-semibold text-sp-accent-strong hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
            >
              {t("downloads.local2Safe.openHyp3")}
            </button>
          )}
        </>
      )}

      {!result.ok && (
        <button
          type="button"
          data-testid="burst-local2safe-copy"
          disabled
          className="mt-2 inline-flex h-sp-control shrink-0 items-center gap-1.5 rounded-sp-sm bg-sp-accent-fill px-3 text-xs font-semibold text-sp-accent-ink opacity-50 cursor-not-allowed"
        >
          <Copy className="h-3.5 w-3.5" aria-hidden="true" />
          <span>{copyLabel}</span>
        </button>
      )}

      <details
        data-testid="burst-local2safe-preflight-details"
        className="mt-3 border-t border-sp-line pt-2"
        onToggle={(event) => setSafePreflightOpen(event.currentTarget.open)}
      >
        <summary className="cursor-pointer text-xs font-semibold text-sp-text-secondary select-none">
          {t("downloads.local2Safe.localSafeExportTitle")}
        </summary>
        {safePreflightOpen && (
          <div className="mt-2">
            <BurstSafePreflightCard
              burstInputDir={outputDirKey || null}
              onOpenRuntimeSettings={onOpenRuntimeSettings}
              onOpenInsarHyp3={onOpenInsarHyp3}
            />
          </div>
        )}
      </details>
    </section>
  );
}
