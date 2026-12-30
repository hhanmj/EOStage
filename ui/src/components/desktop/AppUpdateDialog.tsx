import React, { useEffect, useRef, useState } from "react";
import {
  Calendar,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Copy,
  ExternalLink,
  Loader2,
  X,
} from "lucide-react";
import { ModalOverlay } from "@/components/ui/ModalOverlay";
import {
  cancelAppUpdateDownload,
  downloadAndApplyAppUpdate,
  openExternalUrl,
} from "@/lib/bridge";
import { subscribeDesktopHostEvent } from "@/lib/desktopHostEvents";
import { useI18n } from "@/i18n";
import {
  type AppUpdateCheckResultView,
  type AppUpdateDownloadProgress,
  type AppUpdateStructuredError,
  UPDATE_SLOW_CONNECT_THRESHOLD_MS,
  canInstallInApp,
  computeUpdateDownloadPercent,
  createUpdateAttemptId,
  formatAppUpdateDiagnosticText,
  formatReleaseDate,
  formatUpdateMirrorLabel,
  formatUpdateProgressParts,
  formatUpdateSwitchNotice,
  formatVersionDisplay,
  isUpdateCancelledError,
  mergeUpdateProgressEvent,
  normalizeVersionTag,
  readAutoUpdateEnabled,
  resolveAppUpdateErrorDisplay,
  resolveDisplayReleaseUrls,
  resolveInstallSuccessMessage,
  resolveManualDownloadLinks,
  shouldAcceptUpdateProgressEvent,
  subscribeAutoUpdatePreferenceChanged,
  writeAutoUpdateEnabled,
} from "@/shell/api/appUpdateUi";

export interface AppUpdateDialogStatusMessage {
  kind: "success" | "error" | "info";
  text: string;
  version?: string;
  diagnostic?: AppUpdateStructuredError;
}

export interface AppUpdateDialogProps {
  open: boolean;
  update: AppUpdateCheckResultView | null;
  downloading?: boolean;
  downloadingVersion?: string | null;
  downloadProgress?: AppUpdateDownloadProgress | null;
  exiting?: boolean;
  statusMessage?: AppUpdateDialogStatusMessage | null;
  statusByVersion?: Record<string, AppUpdateDialogStatusMessage>;
  onStartDownload?: (snapshot: AppUpdateCheckResultView) => Promise<void> | void;
  onCancelDownload?: (
    version: string,
    options?: { silent?: boolean }
  ) => Promise<void> | void;
  slowConnectThresholdMs?: number;
  onClose: () => void;
  onSkipVersion: (version: string) => void;
}

// Fallback version-scoped single-flight state when AppUpdateDialog is rendered standalone without controlled props.
let standaloneDownloadingVersion: string | null = null;
let standaloneDownloadingAttemptId: string | null = null;
let standaloneDownloadProgressSeq = 0;
let standaloneDownloadProgress: AppUpdateDownloadProgress | null = null;
let standaloneDownloadGen = 0;
let standaloneExitingForUpdate = false;
const standaloneStatusByVersion: Record<string, AppUpdateDialogStatusMessage> = {};
const standaloneStateListeners = new Set<() => void>();

function EOStageSymbolMark({ isDark }: { isDark: boolean }) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="-1 -8.5 117 117"
      fill="none"
      role="img"
      aria-label="EOStage"
      data-testid="update-dialog-logo"
      data-theme-mode={isDark ? "dark" : "light"}
      className="h-7 w-7 shrink-0"
      style={{ color: isDark ? "#F5F5F3" : "#141413" }}
    >
      <g fill="currentColor">
        <path d="M59 5 C28.5 32.5, 10.5 70, 18.2 84.8 C25.2 96.8, 54.5 82, 77.8 51.2 L74.4 47.8 C53.2 75.2, 27.2 87.2, 22.5 79 C17.5 70, 33 34, 59 5 Z" />
        <path d="M75 4 C76.4 30, 84.5 46.8, 114 50 C84.5 53.2, 76.4 70, 75 96 C73.6 70, 69.2 54.5, 63 50 C69.2 45.5, 73.6 30, 75 4 Z" />
        <polygon points="41.00,20.00 52.06,18.90 75,18.90 75,21.10 52.06,21.10" />
        <polygon points="50.00,26.00 58.50,24.95 75,24.95 75,27.05 58.50,27.05" />
        <polygon points="58.00,32.00 63.78,31.00 75,31.00 75,33.00 63.78,33.00" />
        <polygon points="45.00,38.00 55.20,36.85 75,36.85 75,39.15 55.20,39.15" />
        <polygon points="23.00,44.00 35.79,42.70 75,42.70 75,45.30 35.79,45.30" />
        <polygon points="1.00,50.00 15.90,48.40 75,48.40 75,51.60 15.90,51.60" />
        <polygon points="23.00,56.00 35.79,54.70 75,54.70 75,57.30 35.79,57.30" />
        <polygon points="45.00,62.00 55.20,60.85 75,60.85 75,63.15 55.20,63.15" />
        <polygon points="58.00,68.00 63.78,67.00 75,67.00 75,69.00 63.78,69.00" />
        <polygon points="50.00,74.00 58.50,72.95 75,72.95 75,75.05 58.50,75.05" />
        <polygon points="41.00,80.00 52.06,78.90 75,78.90 75,81.10 52.06,81.10" />
      </g>
    </svg>
  );
}

function notifyStandaloneStateListeners() {
  for (const listener of standaloneStateListeners) {
    listener();
  }
}

export function AppUpdateDialog({
  open,
  update,
  downloading: controlledDownloading,
  downloadingVersion: controlledDownloadingVersion,
  downloadProgress: controlledDownloadProgress,
  exiting: controlledExiting,
  statusMessage: controlledStatusMessage,
  statusByVersion: controlledStatusByVersion,
  onStartDownload,
  onCancelDownload,
  slowConnectThresholdMs = UPDATE_SLOW_CONNECT_THRESHOLD_MS,
  onClose,
  onSkipVersion,
}: AppUpdateDialogProps) {
  const { t, locale } = useI18n();
  // Redline #4: Freeze an immutable snapshot when the dialog opens so background refreshes cannot mutate download targets mid-flow.
  const [frozenUpdate, setFrozenUpdate] = useState<AppUpdateCheckResultView | null>(null);
  const [autoInstall, setAutoInstall] = useState<boolean>(() => readAutoUpdateEnabled());
  const [isDark, setIsDark] = useState(false);
  const [localDownloadingVer, setLocalDownloadingVer] = useState<string | null>(
    () => standaloneDownloadingVersion,
  );
  const [localDownloadProgress, setLocalDownloadProgress] =
    useState<AppUpdateDownloadProgress | null>(() => standaloneDownloadProgress);
  const [localExiting, setLocalExiting] = useState<boolean>(() => standaloneExitingForUpdate);
  const [localStatusByVersion, setLocalStatusByVersion] = useState<
    Record<string, AppUpdateDialogStatusMessage>
  >(() => ({ ...standaloneStatusByVersion }));

  const activeSnapshot = frozenUpdate ?? (open ? update : null);
  const activeVersionKey = normalizeVersionTag(activeSnapshot?.latest_version);
  const isControlledDownload = typeof onStartDownload === "function";
  const hasScopedDownloadingVersion = controlledDownloadingVersion !== undefined;
  const activeStandaloneDownloadingVer = localDownloadingVer;
  const effectiveDownloading = isControlledDownload
    ? hasScopedDownloadingVersion
      ? Boolean(
          controlledDownloadingVersion &&
            activeVersionKey &&
            normalizeVersionTag(controlledDownloadingVersion) === activeVersionKey
        )
      : Boolean(controlledDownloading)
    : Boolean(activeStandaloneDownloadingVer && activeVersionKey && activeStandaloneDownloadingVer === activeVersionKey);
  const effectiveExiting = isControlledDownload ? Boolean(controlledExiting) : localExiting;
  const anyControlledDownloadInFlight = isControlledDownload
    ? Boolean(controlledDownloading || controlledDownloadingVersion || controlledExiting)
    : Boolean(activeStandaloneDownloadingVer || localExiting);

  const rawProgress = isControlledDownload ? controlledDownloadProgress : localDownloadProgress;
  const effectiveProgress =
    effectiveDownloading &&
    rawProgress &&
    (!activeVersionKey ||
      !rawProgress.version ||
      normalizeVersionTag(rawProgress.version) === activeVersionKey)
      ? rawProgress
      : null;

  const scopedVersionStatus =
    controlledStatusByVersion && activeVersionKey
      ? controlledStatusByVersion[activeVersionKey] ?? null
      : null;
  const matchingControlledStatus =
    scopedVersionStatus ??
    (controlledStatusMessage &&
    (!controlledStatusMessage.version ||
      !activeSnapshot?.latest_version ||
      normalizeVersionTag(controlledStatusMessage.version) === activeVersionKey)
      ? controlledStatusMessage
      : null);
  const scopedStandaloneStatus = activeVersionKey
    ? (localStatusByVersion[activeVersionKey] ?? null)
    : null;
  const effectiveStatusMessage = isControlledDownload
    ? matchingControlledStatus
    : scopedStandaloneStatus;
  const [diagnosticsExpanded, setDiagnosticsExpanded] = useState(false);
  const [diagnosticsCopied, setDiagnosticsCopied] = useState(false);
  const [copiedUrlTarget, setCopiedUrlTarget] = useState<"github" | "gitcode" | null>(null);
  const [showSlowConnectEscape, setShowSlowConnectEscape] = useState(false);
  const copiedTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const urlCopiedTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const isConnectingPhase =
    open && effectiveDownloading && (!effectiveProgress || effectiveProgress.phase === "connecting");

  useEffect(() => {
    setDiagnosticsExpanded(false);
    setDiagnosticsCopied(false);
    setCopiedUrlTarget(null);
    if (copiedTimerRef.current) {
      clearTimeout(copiedTimerRef.current);
      copiedTimerRef.current = null;
    }
    if (urlCopiedTimerRef.current) {
      clearTimeout(urlCopiedTimerRef.current);
      urlCopiedTimerRef.current = null;
    }
  }, [open, effectiveStatusMessage?.text, effectiveStatusMessage?.diagnostic?.code]);

  useEffect(() => {
    setShowSlowConnectEscape(false);
    if (!isConnectingPhase) {
      return;
    }
    const delayMs = Math.max(0, slowConnectThresholdMs);
    const timer = setTimeout(() => {
      setShowSlowConnectEscape(true);
    }, delayMs);
    return () => clearTimeout(timer);
  }, [
    isConnectingPhase,
    slowConnectThresholdMs,
    effectiveProgress?.attempt_id,
    effectiveProgress?.mirror,
    activeVersionKey,
  ]);

  useEffect(() => {
    return () => {
      if (copiedTimerRef.current) {
        clearTimeout(copiedTimerRef.current);
      }
      if (urlCopiedTimerRef.current) {
        clearTimeout(urlCopiedTimerRef.current);
      }
    };
  }, []);

  const handleCopyDiagnostics = async (diag: AppUpdateStructuredError) => {
    const text = formatAppUpdateDiagnosticText(diag);
    try {
      if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
      }
      setDiagnosticsCopied(true);
      if (copiedTimerRef.current) {
        clearTimeout(copiedTimerRef.current);
      }
      copiedTimerRef.current = setTimeout(() => {
        setDiagnosticsCopied(false);
        copiedTimerRef.current = null;
      }, 2000);
    } catch {
      // Ignore clipboard write errors in restricted webviews
    }
  };

  const handleCopyReleaseUrl = async (target: "github" | "gitcode", url: string) => {
    try {
      if (typeof navigator === "undefined" || !navigator.clipboard?.writeText) {
        return;
      }
      await navigator.clipboard.writeText(url);
      setCopiedUrlTarget(target);
      if (urlCopiedTimerRef.current) {
        clearTimeout(urlCopiedTimerRef.current);
      }
      urlCopiedTimerRef.current = setTimeout(() => {
        setCopiedUrlTarget(null);
        urlCopiedTimerRef.current = null;
      }, 2000);
    } catch {
      // Ignore clipboard write errors in restricted webviews without false copied state
    }
  };

  useEffect(() => {
    if (!open || typeof document === "undefined") return;
    const syncTheme = () => {
      const root = document.documentElement;
      setIsDark(
        root.classList.contains("dark") || root.getAttribute("data-theme") === "dark"
      );
    };
    syncTheme();
    const observer = new MutationObserver(syncTheme);
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["class", "data-theme"],
    });
    return () => observer.disconnect();
  }, [open]);

  useEffect(() => {
    if (isControlledDownload) return;
    const syncStandaloneState = () => {
      setLocalDownloadingVer(standaloneDownloadingVersion);
      setLocalDownloadProgress(standaloneDownloadProgress);
      setLocalExiting(standaloneExitingForUpdate);
      setLocalStatusByVersion({ ...standaloneStatusByVersion });
    };
    standaloneStateListeners.add(syncStandaloneState);
    syncStandaloneState();
    return () => {
      standaloneStateListeners.delete(syncStandaloneState);
    };
  }, [isControlledDownload]);

  useEffect(() => {
    if (isControlledDownload) return;
    return subscribeDesktopHostEvent<AppUpdateDownloadProgress>(
      "app-update:download-progress",
      (payload) => {
        if (
          !shouldAcceptUpdateProgressEvent(
            payload,
            standaloneDownloadProgressSeq,
            standaloneDownloadingVersion,
            standaloneDownloadingAttemptId
          )
        ) {
          return;
        }
        if (typeof payload.sequence === "number" && payload.sequence > 0) {
          standaloneDownloadProgressSeq = payload.sequence;
        }
        standaloneDownloadProgress = mergeUpdateProgressEvent(standaloneDownloadProgress, payload);
        notifyStandaloneStateListeners();
      }
    );
  }, [isControlledDownload]);

  useEffect(() => {
    return subscribeAutoUpdatePreferenceChanged(() => {
      setAutoInstall(readAutoUpdateEnabled());
    });
  }, []);

  useEffect(() => {
    if (open) {
      setFrozenUpdate((prev) => prev ?? (update ? { ...update } : null));
      setAutoInstall(readAutoUpdateEnabled());
      if (!isControlledDownload) {
        setLocalDownloadingVer(standaloneDownloadingVersion);
        setLocalDownloadProgress(standaloneDownloadProgress);
        setLocalStatusByVersion({ ...standaloneStatusByVersion });
      }
    } else {
      setFrozenUpdate(null);
      if (!isControlledDownload) {
        setLocalDownloadingVer(standaloneDownloadingVersion);
        setLocalDownloadProgress(standaloneDownloadProgress);
        setLocalStatusByVersion({ ...standaloneStatusByVersion });
      }
    }
  }, [open, isControlledDownload, update]);

  useEffect(() => {
    if (!open || typeof window === "undefined") return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open || !activeSnapshot) return null;

  const displayVersion = formatVersionDisplay(activeSnapshot.latest_version);
  const releaseDateText = formatReleaseDate(activeSnapshot.published_at, locale);
  const progressPercent = computeUpdateDownloadPercent(effectiveProgress);
  const progressParts = formatUpdateProgressParts(effectiveProgress, t);
  const mirrorLabel = formatUpdateMirrorLabel(effectiveProgress?.mirror, t);
  const mirrorSwitchNotice = formatUpdateSwitchNotice(effectiveProgress, t);
  const manualLinks = resolveManualDownloadLinks(activeSnapshot);
  const releaseDisplayUrls = resolveDisplayReleaseUrls(activeSnapshot);
  const canStartInApp = canInstallInApp(activeSnapshot);
  const canDownloadInBackgroundOnClick =
    !effectiveDownloading && !anyControlledDownloadInFlight && canStartInApp;

  const handleToggleAutoInstall = (checked: boolean) => {
    setAutoInstall(checked);
    writeAutoUpdateEnabled(checked);
  };

  const cancelActiveDownload = (targetVersion: string, recordCancelledNotice: boolean) => {
    if (isControlledDownload) {
      if (onCancelDownload) {
        void onCancelDownload(targetVersion, { silent: !recordCancelledNotice });
      } else {
        void cancelAppUpdateDownload({ version: targetVersion });
      }
      return;
    }
    const targetVersionKey = normalizeVersionTag(targetVersion) || "__unknown__";
    const activeAttemptId = standaloneDownloadingAttemptId;
    standaloneDownloadGen += 1;
    if (standaloneDownloadingVersion === targetVersionKey) {
      standaloneDownloadingVersion = null;
      standaloneDownloadingAttemptId = null;
      standaloneDownloadProgressSeq = 0;
      standaloneDownloadProgress = null;
    }
    if (recordCancelledNotice) {
      standaloneStatusByVersion[targetVersionKey] = {
        kind: "info",
        version: targetVersionKey,
        text: t("shell.appUpdate.downloadCancelled"),
      };
    } else {
      delete standaloneStatusByVersion[targetVersionKey];
    }
    notifyStandaloneStateListeners();
    void cancelAppUpdateDownload({
      version: targetVersion,
      attempt_id: activeAttemptId ?? undefined,
    });
  };

  const handleSkip = () => {
    if (effectiveDownloading && activeSnapshot.latest_version) {
      cancelActiveDownload(activeSnapshot.latest_version, false);
    }
    if (activeSnapshot.latest_version) {
      onSkipVersion(activeSnapshot.latest_version);
    }
    onClose();
  };

  const handleCancelDownload = () => {
    if (!effectiveDownloading || !activeSnapshot.latest_version) return;
    cancelActiveDownload(activeSnapshot.latest_version, true);
  };

  const handleCloseSafe = () => {
    onClose();
  };

  const startDownloadFlow = async () => {
    if (anyControlledDownloadInFlight) return;
    if (isControlledDownload && onStartDownload) {
      await onStartDownload(activeSnapshot);
      return;
    }
    if (canInstallInApp(activeSnapshot)) {
      const targetVersionKey = normalizeVersionTag(activeSnapshot.latest_version) || "__unknown__";
      if (standaloneDownloadingVersion) {
        if (standaloneDownloadingVersion !== targetVersionKey) {
          const busyMsg: AppUpdateDialogStatusMessage = {
            kind: "error",
            version: targetVersionKey,
            text: t("shell.appUpdate.alreadyInProgress"),
          };
          standaloneStatusByVersion[targetVersionKey] = busyMsg;
          notifyStandaloneStateListeners();
        }
        return;
      }
      const msgFailed = t("shell.appUpdate.downloadFailed");
      const myGen = ++standaloneDownloadGen;
      const attemptId = createUpdateAttemptId();
      standaloneDownloadingVersion = targetVersionKey;
      standaloneDownloadingAttemptId = attemptId;
      standaloneDownloadProgressSeq = 0;
      standaloneDownloadProgress = {
        version: targetVersionKey,
        attempt_id: attemptId,
        sequence: 0,
        phase: "connecting",
        mirror: activeSnapshot.gitcode_download_url ? "gitcode" : activeSnapshot.github_download_url ? "github" : undefined,
        downloaded_bytes: 0,
        total_bytes: activeSnapshot.installer_size_bytes ?? null,
        bytes_per_second: null,
        speed_bytes_per_sec: null,
      };
      delete standaloneStatusByVersion[targetVersionKey];
      notifyStandaloneStateListeners();
      try {
        const res = await downloadAndApplyAppUpdate({
          version: activeSnapshot.latest_version!,
          attempt_id: attemptId,
          asset_name: activeSnapshot.installer_asset_name ?? undefined,
          expected_sha256: activeSnapshot.installer_sha256 ?? undefined,
          launch_after_download: true,
        });
        if (myGen !== standaloneDownloadGen) return;
        if (!res) {
          standaloneStatusByVersion[targetVersionKey] = {
            kind: "error",
            version: targetVersionKey,
            text: msgFailed,
          };
          return;
        }
        if (res.should_exit) {
          standaloneExitingForUpdate = true;
          setTimeout(() => {
            standaloneExitingForUpdate = false;
            notifyStandaloneStateListeners();
          }, 2000);
        }
        standaloneStatusByVersion[targetVersionKey] = {
          kind: "success",
          version: targetVersionKey,
          text: resolveInstallSuccessMessage(res, t),
        };
      } catch (err) {
        if (myGen !== standaloneDownloadGen) return;
        if (isUpdateCancelledError(err)) {
          standaloneStatusByVersion[targetVersionKey] = {
            kind: "info",
            version: targetVersionKey,
            text: t("shell.appUpdate.downloadCancelled"),
          };
        } else {
          const resolved = resolveAppUpdateErrorDisplay(err, t);
          standaloneStatusByVersion[targetVersionKey] = {
            kind: "error",
            version: targetVersionKey,
            text: resolved.text,
            diagnostic: resolved.diagnostic,
          };
        }
      } finally {
        if (myGen === standaloneDownloadGen) {
          standaloneDownloadingVersion = null;
          standaloneDownloadingAttemptId = null;
          standaloneDownloadProgressSeq = 0;
          standaloneDownloadProgress = null;
          notifyStandaloneStateListeners();
        }
      }
      return;
    }

    if (activeSnapshot.release_url) {
      void openExternalUrl(activeSnapshot.release_url);
    }
    onClose();
  };

  const handleBackgroundAction = () => {
    if (effectiveDownloading) {
      onClose();
      return;
    }
    if (canDownloadInBackgroundOnClick) {
      void startDownloadFlow();
      onClose();
      return;
    }
    onClose();
  };

  const showBackgroundLabel = effectiveDownloading || canDownloadInBackgroundOnClick;

  return (
    <ModalOverlay
      closeOnBackdropClick={true}
      onClose={handleCloseSafe}
      role="dialog"
      aria-modal={true}
      aria-label={t("shell.appUpdate.modalAria")}
      data-testid="app-update-dialog-overlay"
      className="fixed inset-0 z-[2600] flex items-center justify-center p-4 bg-black/35"
    >
      <div
        data-testid="app-update-dialog"
        className="relative flex w-full max-w-[460px] flex-col rounded-card border border-sp-line bg-sp-card p-5 text-sp-text shadow-modal"
        onClick={(e) => e.stopPropagation()}
      >
        <button
          type="button"
          data-testid="update-dialog-close-btn"
          aria-label={t("shell.about.closeAria")}
          onClick={handleCloseSafe}
          className="absolute right-3.5 top-3.5 flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
        >
          <X className="h-4 w-4" />
        </button>

        {/* Identity Row */}
        <div className="flex items-center gap-3.5 pr-8">
          <div className="flex h-11 w-11 shrink-0 items-center justify-center rounded-[10px] border border-sp-line bg-sp-surface">
            <EOStageSymbolMark isDark={isDark} />
          </div>
          <div className="min-w-0 flex flex-col gap-1">
            <h2
              data-testid="update-dialog-title"
              className="text-[15px] font-semibold leading-snug text-sp-text truncate"
            >
              {t("shell.appUpdate.foundTitle", { version: displayVersion })}
            </h2>
            {releaseDateText && (
              <div
                data-testid="update-dialog-release-date"
                className="flex items-center gap-1.5 text-xs text-sp-text-muted tabular-nums"
              >
                <Calendar className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                <span>{releaseDateText}</span>
              </div>
            )}
          </div>
        </div>

        {/* Auto-update Opt-In Checkbox (shown only on platforms that support in-app downloads) */}
        {canStartInApp && (
          <label className="mt-5 inline-flex w-fit items-center gap-2.5 text-[13px] text-sp-text select-none cursor-pointer">
            <span className="relative inline-flex h-4 w-4 shrink-0 items-center justify-center">
              <input
                type="checkbox"
                data-testid="update-dialog-auto-checkbox"
                checked={autoInstall}
                onChange={(e) => handleToggleAutoInstall(e.target.checked)}
                className="peer h-4 w-4 appearance-none rounded-[4px] border border-sp-line bg-sp-surface transition-colors checked:border-sp-text checked:bg-sp-text focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sp-accent cursor-pointer"
              />
              <Check
                aria-hidden="true"
                strokeWidth={3}
                className="pointer-events-none absolute h-3 w-3 text-sp-card opacity-0 transition-opacity peer-checked:opacity-100"
              />
            </span>
            <span>{t("shell.appUpdate.autoInstallLabel")}</span>
          </label>
        )}

        {/* Live Download & Verification Progress */}
        {effectiveDownloading && (
          <div
            data-testid="update-dialog-progress"
            className="mt-4 rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-2.5 space-y-2"
          >
            {/* The mirror badge and cancel affordance sit on the header row; the readout gets the
                full row width so size, percentage and live rate never get truncated. */}
            <div className="flex items-center justify-between gap-2 text-xs">
              {mirrorLabel ? (
                <span
                  data-testid="update-dialog-mirror-badge"
                  className="min-w-0 shrink rounded-[4px] border border-sp-line bg-sp-card px-1.5 py-0.5 text-xs font-medium text-sp-text-secondary break-words"
                >
                  {mirrorLabel}
                </span>
              ) : (
                <span aria-hidden="true" />
              )}
              <button
                type="button"
                data-testid="update-dialog-cancel-btn"
                onClick={handleCancelDownload}
                className="shrink-0 text-xs font-medium text-sp-text-muted hover:text-sp-text underline-offset-2 hover:underline cursor-pointer"
              >
                {t("shell.appUpdate.cancelDownloadBtn")}
              </button>
            </div>
            <div
              data-testid="update-dialog-progress-text"
              className="text-xs leading-snug text-sp-text whitespace-normal break-words"
            >
              <span className="tabular-nums">{progressParts.primary}</span>
              {progressParts.speed && (
                <span
                  data-testid="update-dialog-progress-speed"
                  className="ml-1.5 whitespace-nowrap font-medium text-sp-text-secondary tabular-nums"
                >
                  {`· ${progressParts.speed}`}
                </span>
              )}
            </div>
            {mirrorSwitchNotice && (
              <div
                data-testid="update-dialog-mirror-switch"
                className="text-xs leading-snug text-sp-text-muted"
              >
                {mirrorSwitchNotice}
              </div>
            )}
            <div className="h-1.5 w-full overflow-hidden rounded-full bg-sp-line">
              {progressPercent !== null ? (
                <div
                  data-testid="update-dialog-progress-bar"
                  data-progress-mode="determinate"
                  className="h-full rounded-full bg-sp-accent transition-[width] duration-200"
                  style={{ width: `${progressPercent}%` }}
                />
              ) : (
                <div
                  data-testid="update-dialog-progress-bar"
                  data-progress-mode="indeterminate"
                  className="h-full w-2/5 animate-pulse rounded-full bg-sp-accent"
                />
              )}
            </div>
            {showSlowConnectEscape && (
              <div
                data-testid="update-dialog-slow-connect-manual"
                className="flex flex-wrap items-center justify-between gap-2 border-t border-sp-line/60 pt-2 text-xs text-sp-text-muted"
              >
                <span>{t("shell.appUpdate.slowConnectHint")}</span>
                <div className="flex items-center gap-2.5">
                  <button
                    type="button"
                    data-testid="update-dialog-slow-connect-github"
                    onClick={() => void openExternalUrl(releaseDisplayUrls.githubUrl)}
                    className="inline-flex items-center gap-1 font-medium text-sp-text-secondary hover:text-sp-text underline underline-offset-2 cursor-pointer"
                  >
                    <ExternalLink className="h-3 w-3 shrink-0" />
                    <span>GitHub</span>
                  </button>
                  <button
                    type="button"
                    data-testid="update-dialog-slow-connect-gitcode"
                    onClick={() => void openExternalUrl(releaseDisplayUrls.gitcodeUrl)}
                    className="inline-flex items-center gap-1 font-medium text-sp-text-secondary hover:text-sp-text underline underline-offset-2 cursor-pointer"
                  >
                    <ExternalLink className="h-3 w-3 shrink-0" />
                    <span>GitCode</span>
                  </button>
                </div>
              </div>
            )}
          </div>
        )}

        {/* Download / Error Feedback */}
        {effectiveStatusMessage && (
          <div
            role="status"
            data-testid="update-dialog-status"
            className={
              effectiveStatusMessage.kind === "success"
                ? "mt-3 flex items-start gap-2 rounded-sp-sm border border-sp-line bg-sp-success-bg px-3 py-2 text-xs text-sp-success-text"
                : effectiveStatusMessage.kind === "info"
                  ? "mt-3 flex items-start gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-2 text-xs text-sp-text-secondary"
                  : "mt-3 flex flex-col gap-2 rounded-sp-sm border border-sp-line bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
            }
          >
            <div className="flex items-start gap-2">
              {effectiveStatusMessage.kind === "success" && (
                <CheckCircle2 className="h-3.5 w-3.5 mt-0.5 shrink-0" strokeWidth={1.75} />
              )}
              <span className="leading-relaxed">{effectiveStatusMessage.text}</span>
            </div>
            {effectiveStatusMessage.kind === "error" && effectiveStatusMessage.diagnostic && (
              <div className="flex flex-col gap-1.5">
                <button
                  type="button"
                  data-testid="update-dialog-diagnostics-toggle"
                  aria-expanded={diagnosticsExpanded}
                  onClick={() => setDiagnosticsExpanded((prev) => !prev)}
                  className="inline-flex w-fit items-center gap-1 text-xs font-medium opacity-90 hover:opacity-100 underline underline-offset-2 cursor-pointer"
                >
                  {diagnosticsExpanded ? (
                    <ChevronUp className="h-3 w-3 shrink-0" />
                  ) : (
                    <ChevronDown className="h-3 w-3 shrink-0" />
                  )}
                  <span>
                    {diagnosticsExpanded
                      ? t("shell.appUpdate.diagnosticsToggleHide")
                      : t("shell.appUpdate.diagnosticsToggleShow")}
                  </span>
                </button>
                {diagnosticsExpanded && (
                  <div
                    data-testid="update-dialog-diagnostics-panel"
                    className="rounded-sp-sm border border-sp-line/70 bg-sp-surface/80 p-2 text-xs text-sp-text-secondary space-y-1"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <span className="font-mono font-medium text-sp-text">
                        {t("shell.appUpdate.diagnosticsCodeLabel")}: {effectiveStatusMessage.diagnostic.code}
                      </span>
                      <button
                        type="button"
                        data-testid="update-dialog-diagnostics-copy"
                        onClick={() => void handleCopyDiagnostics(effectiveStatusMessage.diagnostic!)}
                        className="inline-flex items-center gap-1 rounded border border-sp-line bg-sp-card px-1.5 py-0.5 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
                      >
                        {diagnosticsCopied ? (
                          <Check className="h-3 w-3 shrink-0" />
                        ) : (
                          <Copy className="h-3 w-3 shrink-0" />
                        )}
                        <span>
                          {diagnosticsCopied
                            ? t("shell.appUpdate.diagnosticsCopied")
                            : t("shell.appUpdate.diagnosticsCopyBtn")}
                        </span>
                      </button>
                    </div>
                    <div className="flex flex-wrap gap-x-3 gap-y-0.5 text-xs">
                      {effectiveStatusMessage.diagnostic.stage && (
                        <span>
                          {t("shell.appUpdate.diagnosticsStageLabel")}:{" "}
                          <span className="font-mono">{effectiveStatusMessage.diagnostic.stage}</span>
                        </span>
                      )}
                      {effectiveStatusMessage.diagnostic.mirror && (
                        <span>
                          {t("shell.appUpdate.diagnosticsMirrorLabel")}:{" "}
                          <span className="font-mono">{effectiveStatusMessage.diagnostic.mirror}</span>
                        </span>
                      )}
                      {effectiveStatusMessage.diagnostic.proxyMode && (
                        <span>
                          {t("shell.appUpdate.diagnosticsProxyModeLabel")}:{" "}
                          <span className="font-mono">{effectiveStatusMessage.diagnostic.proxyMode}</span>
                        </span>
                      )}
                    </div>
                    {effectiveStatusMessage.diagnostic.technicalDetail && (
                      <pre
                        data-testid="update-dialog-diagnostics-detail"
                        className="max-h-24 overflow-auto whitespace-pre-wrap break-all font-mono text-xs leading-snug text-sp-text-muted"
                      >
                        {effectiveStatusMessage.diagnostic.technicalDetail}
                      </pre>
                    )}
                  </div>
                )}
              </div>
            )}
            {effectiveStatusMessage.kind === "error" &&
              (manualLinks.gitcodeUrl || manualLinks.githubUrl) && (
                <div className="flex flex-wrap items-center gap-3">
                  {manualLinks.gitcodeUrl && (
                    <button
                      type="button"
                      data-testid="update-dialog-manual-gitcode-btn"
                      onClick={() => {
                        if (manualLinks.gitcodeUrl) {
                          void openExternalUrl(manualLinks.gitcodeUrl);
                        }
                      }}
                      className="inline-flex w-fit items-center gap-1 font-medium underline underline-offset-2 hover:opacity-80 cursor-pointer"
                    >
                      <ExternalLink className="h-3 w-3 shrink-0" />
                      <span>{t("shell.appUpdate.manualDownloadGitcodeBtn")}</span>
                    </button>
                  )}
                  {manualLinks.githubUrl && (
                    <button
                      type="button"
                      data-testid="update-dialog-manual-download-btn"
                      onClick={() => {
                        if (manualLinks.githubUrl) {
                          void openExternalUrl(manualLinks.githubUrl);
                        }
                      }}
                      className="inline-flex w-fit items-center gap-1 font-medium underline underline-offset-2 hover:opacity-80 cursor-pointer"
                    >
                      <ExternalLink className="h-3 w-3 shrink-0" />
                      <span>
                        {manualLinks.gitcodeUrl
                          ? t("shell.appUpdate.manualDownloadGithubBtn")
                          : t("shell.appUpdate.manualDownloadBtn")}
                      </span>
                    </button>
                  )}
                </div>
              )}
            {effectiveStatusMessage.kind === "error" && (
              <div className="flex flex-col gap-1.5 rounded-sp-sm border border-sp-line/70 bg-sp-surface/80 p-2 text-sp-text-secondary">
                <div className="flex items-center gap-2">
                  <span className="w-14 shrink-0 text-xs font-medium text-sp-text-muted">
                    GitHub
                  </span>
                  <button
                    type="button"
                    data-testid="update-dialog-release-url-github"
                    title={releaseDisplayUrls.githubUrl}
                    onClick={() => void openExternalUrl(releaseDisplayUrls.githubUrl)}
                    className="min-w-0 flex-1 truncate text-left font-mono text-xs text-sp-text hover:underline underline-offset-2 cursor-pointer"
                  >
                    {releaseDisplayUrls.githubUrl}
                  </button>
                  <button
                    type="button"
                    data-testid="update-dialog-copy-url-github"
                    aria-label={t("shell.appUpdate.copyUrlAria", { source: "GitHub" })}
                    onClick={() => void handleCopyReleaseUrl("github", releaseDisplayUrls.githubUrl)}
                    className="inline-flex shrink-0 items-center gap-1 rounded border border-sp-line bg-sp-card px-1.5 py-0.5 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
                  >
                    {copiedUrlTarget === "github" ? (
                      <Check className="h-3 w-3 shrink-0" />
                    ) : (
                      <Copy className="h-3 w-3 shrink-0" />
                    )}
                    <span>
                      {copiedUrlTarget === "github"
                        ? t("shell.appUpdate.urlCopied")
                        : t("shell.appUpdate.copyUrlBtn")}
                    </span>
                  </button>
                </div>
                <div className="flex items-center gap-2">
                  <span className="w-14 shrink-0 text-xs font-medium text-sp-text-muted">
                    GitCode
                  </span>
                  <button
                    type="button"
                    data-testid="update-dialog-release-url-gitcode"
                    title={releaseDisplayUrls.gitcodeUrl}
                    onClick={() => void openExternalUrl(releaseDisplayUrls.gitcodeUrl)}
                    className="min-w-0 flex-1 truncate text-left font-mono text-xs text-sp-text hover:underline underline-offset-2 cursor-pointer"
                  >
                    {releaseDisplayUrls.gitcodeUrl}
                  </button>
                  <button
                    type="button"
                    data-testid="update-dialog-copy-url-gitcode"
                    aria-label={t("shell.appUpdate.copyUrlAria", { source: "GitCode" })}
                    onClick={() => void handleCopyReleaseUrl("gitcode", releaseDisplayUrls.gitcodeUrl)}
                    className="inline-flex shrink-0 items-center gap-1 rounded border border-sp-line bg-sp-card px-1.5 py-0.5 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
                  >
                    {copiedUrlTarget === "gitcode" ? (
                      <Check className="h-3 w-3 shrink-0" />
                    ) : (
                      <Copy className="h-3 w-3 shrink-0" />
                    )}
                    <span>
                      {copiedUrlTarget === "gitcode"
                        ? t("shell.appUpdate.urlCopied")
                        : t("shell.appUpdate.copyUrlBtn")}
                    </span>
                  </button>
                </div>
              </div>
            )}
          </div>
        )}

        {/* Footer Actions */}
        <div className="mt-6 flex items-center justify-between gap-3">
          <button
            type="button"
            data-testid="update-dialog-skip-btn"
            onClick={handleSkip}
            className="eo-settings-btn-secondary h-8 px-3 text-xs whitespace-nowrap"
          >
            {t("shell.appUpdate.skipVersionBtn")}
          </button>

          <div className="flex items-center gap-2">
            <button
              type="button"
              data-testid="update-dialog-later-btn"
              onClick={handleBackgroundAction}
              className="eo-settings-btn-secondary h-8 px-3 text-xs whitespace-nowrap"
            >
              {showBackgroundLabel ? t("shell.appUpdate.backgroundBtn") : t("shell.appUpdate.laterBtn")}
            </button>
            <button
              type="button"
              data-testid="update-dialog-download-btn"
              disabled={anyControlledDownloadInFlight}
              onClick={() => void startDownloadFlow()}
              className="inline-flex h-8 items-center gap-1.5 rounded-sp-sm bg-[#18181b] px-3.5 text-xs font-medium text-white transition-colors hover:bg-[#27272a] cursor-pointer disabled:opacity-60 whitespace-nowrap dark:bg-[#f4f4f5] dark:text-[#18181b] dark:hover:bg-[#e4e4e7]"
            >
              {effectiveDownloading && <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" />}
              <span>
                {effectiveDownloading
                  ? progressPercent !== null
                    ? t("shell.appUpdate.pillDownloadingPct", { percent: progressPercent })
                    : t("shell.appUpdate.downloadingBtn")
                  : effectiveStatusMessage?.kind === "error"
                    ? t("shell.appUpdate.retryBtn")
                    : canStartInApp
                      ? t("shell.appUpdate.downloadUpdateBtn")
                      : t("shell.about.openReleasePage")}
              </span>
            </button>
          </div>
        </div>
      </div>
    </ModalOverlay>
  );
}
