import React, { useEffect, useRef, useState } from "react";
import { Calendar, CheckCircle2, Loader2, X } from "lucide-react";
import { ModalOverlay } from "@/components/ui/ModalOverlay";
import { downloadAndApplyAppUpdate, openExternalUrl } from "@/lib/bridge";
import { useI18n } from "@/i18n";
import {
  type AppUpdateCheckResultView,
  canInstallInApp,
  formatReleaseDate,
  formatVersionDisplay,
  normalizeVersionTag,
  readAutoUpdateEnabled,
  subscribeAutoUpdatePreferenceChanged,
  writeAutoUpdateEnabled,
} from "@/shell/api/appUpdateUi";

export interface AppUpdateDialogStatusMessage {
  kind: "success" | "error";
  text: string;
  version?: string;
}

export interface AppUpdateDialogProps {
  open: boolean;
  update: AppUpdateCheckResultView | null;
  downloading?: boolean;
  downloadingVersion?: string | null;
  statusMessage?: AppUpdateDialogStatusMessage | null;
  statusByVersion?: Record<string, AppUpdateDialogStatusMessage>;
  onStartDownload?: (snapshot: AppUpdateCheckResultView) => Promise<void> | void;
  onClose: () => void;
  onSkipVersion: (version: string) => void;
}

// Fallback version-scoped single-flight state when AppUpdateDialog is rendered standalone without controlled props.
let standaloneDownloadingVersion: string | null = null;
const standaloneStatusByVersion: Record<string, AppUpdateDialogStatusMessage> = {};

export function AppUpdateDialog({
  open,
  update,
  downloading: controlledDownloading,
  downloadingVersion: controlledDownloadingVersion,
  statusMessage: controlledStatusMessage,
  statusByVersion: controlledStatusByVersion,
  onStartDownload,
  onClose,
  onSkipVersion,
}: AppUpdateDialogProps) {
  const { t, locale } = useI18n();
  // Redline #4: Freeze an immutable snapshot when the dialog opens so background refreshes cannot mutate download targets mid-flow.
  const [frozenUpdate, setFrozenUpdate] = useState<AppUpdateCheckResultView | null>(null);
  const [autoInstall, setAutoInstall] = useState<boolean>(() => readAutoUpdateEnabled());
  const [localDownloadingVer, setLocalDownloadingVer] = useState<string | null>(
    () => standaloneDownloadingVersion,
  );
  const [localStatusByVersion, setLocalStatusByVersion] = useState<
    Record<string, AppUpdateDialogStatusMessage>
  >(() => ({ ...standaloneStatusByVersion }));
  const downloadGenRef = useRef(0);
  const mountedRef = useRef(true);

  const activeSnapshot = frozenUpdate ?? (open ? update : null);
  const activeVersionKey = normalizeVersionTag(activeSnapshot?.latest_version);
  const isControlledDownload = typeof onStartDownload === "function";
  const hasScopedDownloadingVersion = controlledDownloadingVersion !== undefined;
  const activeStandaloneDownloadingVer = localDownloadingVer ?? standaloneDownloadingVersion;
  const effectiveDownloading = isControlledDownload
    ? hasScopedDownloadingVersion
      ? Boolean(
          controlledDownloadingVersion &&
            activeVersionKey &&
            normalizeVersionTag(controlledDownloadingVersion) === activeVersionKey
        )
      : Boolean(controlledDownloading)
    : Boolean(activeStandaloneDownloadingVer && activeVersionKey && activeStandaloneDownloadingVer === activeVersionKey);
  const anyControlledDownloadInFlight = isControlledDownload
    ? Boolean(controlledDownloading || controlledDownloadingVersion)
    : Boolean(activeStandaloneDownloadingVer);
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
    ? (localStatusByVersion[activeVersionKey] ?? standaloneStatusByVersion[activeVersionKey] ?? null)
    : null;
  const effectiveStatusMessage = isControlledDownload
    ? matchingControlledStatus
    : scopedStandaloneStatus;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      downloadGenRef.current += 1;
    };
  }, []);

  useEffect(() => {
    return subscribeAutoUpdatePreferenceChanged(() => {
      setAutoInstall(readAutoUpdateEnabled());
    });
  }, []);

  useEffect(() => {
    if (open) {
      setFrozenUpdate(update ? { ...update } : null);
      setAutoInstall(readAutoUpdateEnabled());
      if (!isControlledDownload) {
        setLocalDownloadingVer(standaloneDownloadingVersion);
        setLocalStatusByVersion({ ...standaloneStatusByVersion });
      }
      if (!standaloneDownloadingVersion) {
        downloadGenRef.current += 1;
      }
    } else {
      if (!standaloneDownloadingVersion) {
        downloadGenRef.current += 1;
      }
      if (!isControlledDownload) {
        setLocalDownloadingVer(standaloneDownloadingVersion);
      }
    }
  }, [open, isControlledDownload]);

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

  const handleToggleAutoInstall = (checked: boolean) => {
    setAutoInstall(checked);
    writeAutoUpdateEnabled(checked);
  };

  const handleSkip = () => {
    if (effectiveDownloading) return;
    if (activeSnapshot.latest_version) {
      onSkipVersion(activeSnapshot.latest_version);
    }
    onClose();
  };

  const handleCloseSafe = () => {
    onClose();
  };

  const handleDownload = async () => {
    if (anyControlledDownloadInFlight) return;
    if (isControlledDownload && onStartDownload) {
      await onStartDownload(activeSnapshot);
      return;
    }
    if (canInstallInApp(activeSnapshot)) {
      const targetVersionKey = normalizeVersionTag(activeSnapshot.latest_version) || "__unknown__";
      if (standaloneDownloadingVersion) {
        const busyMsg: AppUpdateDialogStatusMessage = {
          kind: "error",
          version: targetVersionKey,
          text: t("shell.appUpdate.alreadyInProgress"),
        };
        standaloneStatusByVersion[targetVersionKey] = busyMsg;
        setLocalStatusByVersion({ ...standaloneStatusByVersion });
        return;
      }
      const gen = ++downloadGenRef.current;
      standaloneDownloadingVersion = targetVersionKey;
      delete standaloneStatusByVersion[targetVersionKey];
      setLocalDownloadingVer(targetVersionKey);
      setLocalStatusByVersion({ ...standaloneStatusByVersion });
      try {
        const res = await downloadAndApplyAppUpdate({
          version: activeSnapshot.latest_version!,
          asset_name: activeSnapshot.installer_asset_name ?? undefined,
          expected_sha256: activeSnapshot.installer_sha256 ?? undefined,
          launch_after_download: true,
        });
        if (!mountedRef.current || downloadGenRef.current !== gen) return;
        const nextMsg: AppUpdateDialogStatusMessage = !res
          ? {
              kind: "error",
              version: targetVersionKey,
              text: t("shell.appUpdate.downloadFailed"),
            }
          : {
              kind: "success",
              version: targetVersionKey,
              text: res.launched
                ? t("shell.appUpdate.launchedSuccess")
                : t("shell.appUpdate.downloadedFallback"),
            };
        standaloneStatusByVersion[targetVersionKey] = nextMsg;
        setLocalStatusByVersion({ ...standaloneStatusByVersion });
      } catch {
        if (!mountedRef.current || downloadGenRef.current !== gen) return;
        standaloneStatusByVersion[targetVersionKey] = {
          kind: "error",
          version: targetVersionKey,
          text: t("shell.appUpdate.downloadFailed"),
        };
        setLocalStatusByVersion({ ...standaloneStatusByVersion });
      } finally {
        standaloneDownloadingVersion = null;
        if (mountedRef.current) {
          setLocalDownloadingVer(null);
        }
      }
      return;
    }

    if (activeSnapshot.release_url) {
      void openExternalUrl(activeSnapshot.release_url);
    }
    onClose();
  };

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
        className="relative flex w-full max-w-[440px] flex-col rounded-card border border-sp-line bg-sp-card p-5 text-sp-text shadow-modal"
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
          <img
            src="/app-symbol-64.png"
            alt="EOStage"
            className="h-11 w-11 shrink-0 rounded-[10px] border border-sp-line object-contain bg-sp-surface p-1"
          />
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

        {/* Auto-update Opt-In Checkbox */}
        <label className="mt-5 flex items-center gap-2.5 text-[13px] text-sp-text select-none cursor-pointer">
          <input
            type="checkbox"
            data-testid="update-dialog-auto-checkbox"
            checked={autoInstall}
            onChange={(e) => handleToggleAutoInstall(e.target.checked)}
            className="h-4 w-4 rounded border-sp-line accent-sp-accent cursor-pointer"
          />
          <span>{t("shell.appUpdate.autoInstallLabel")}</span>
        </label>

        {/* Download / Error Feedback */}
        {effectiveStatusMessage && (
          <div
            role="status"
            data-testid="update-dialog-status"
            className={
              effectiveStatusMessage.kind === "success"
                ? "mt-3 flex items-start gap-2 rounded-sp-sm border border-sp-line bg-sp-success-bg px-3 py-2 text-xs text-sp-success-text"
                : "mt-3 flex items-start gap-2 rounded-sp-sm border border-sp-line bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
            }
          >
            {effectiveStatusMessage.kind === "success" && (
              <CheckCircle2 className="h-3.5 w-3.5 mt-0.5 shrink-0" strokeWidth={1.75} />
            )}
            <span className="leading-relaxed">{effectiveStatusMessage.text}</span>
          </div>
        )}

        {/* Footer Actions */}
        <div className="mt-6 flex items-center justify-between gap-3">
          <button
            type="button"
            data-testid="update-dialog-skip-btn"
            onClick={handleSkip}
            disabled={effectiveDownloading}
            className="eo-settings-btn-secondary h-8 px-3 text-xs whitespace-nowrap disabled:opacity-50"
          >
            {t("shell.appUpdate.skipVersionBtn")}
          </button>

          <div className="flex items-center gap-2">
            <button
              type="button"
              data-testid="update-dialog-later-btn"
              onClick={handleCloseSafe}
              className="eo-settings-btn-secondary h-8 px-3 text-xs whitespace-nowrap"
            >
              {effectiveDownloading ? t("shell.appUpdate.backgroundBtn") : t("shell.appUpdate.laterBtn")}
            </button>
            <button
              type="button"
              data-testid="update-dialog-download-btn"
              disabled={anyControlledDownloadInFlight}
              onClick={() => void handleDownload()}
              className="inline-flex h-8 items-center gap-1.5 rounded-sp-sm bg-[#18181b] px-3.5 text-xs font-medium text-white transition-colors hover:bg-[#27272a] cursor-pointer disabled:opacity-60 whitespace-nowrap dark:bg-[#f4f4f5] dark:text-[#18181b] dark:hover:bg-[#e4e4e7]"
            >
              {effectiveDownloading && <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" />}
              <span>
                {effectiveDownloading
                  ? t("shell.appUpdate.downloadingBtn")
                  : t("shell.appUpdate.downloadUpdateBtn")}
              </span>
            </button>
          </div>
        </div>
      </div>
    </ModalOverlay>
  );
}
