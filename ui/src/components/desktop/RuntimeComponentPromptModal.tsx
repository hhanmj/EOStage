import { useCallback, useEffect, useRef, useState } from "react";
import { Download, HardDrive, Loader2, Settings2, X } from "lucide-react";
import { useI18n } from "@/i18n";
import {
  cancelRuntimeComponentInstall,
  fetchExtensionRegistry,
  getRuntimeComponents,
  installRuntimeComponent,
  loadPersistedExtensionMirror,
  type ExtensionRegistryEntry,
  type ExtensionRegistryReport,
  type RuntimeComponentInstallRequest,
  type RuntimeComponentInstallResult,
  type RuntimeComponentsReport,
} from "@/lib/bridge";
import {
  resolveComponentEstimatedDiskBytes,
  resolveRegistryPackageForHost,
  type RequiredRuntimeComponentId,
  type RuntimeComponentPromptReason,
} from "@/lib/runtimeComponentRequirement";

export interface RuntimeComponentPromptModalProps {
  open: boolean;
  missingComponents: readonly RequiredRuntimeComponentId[];
  reason: RuntimeComponentPromptReason;
  fallbackActionLabel?: string;
  onFallbackAction?: () => void;
  onOpenRuntimeSettings: () => void;
  onInstalledContinue?: () => void | Promise<void>;
  onClose: () => void;
  fetchRegistryOverride?: (registryUrl?: string) => Promise<ExtensionRegistryReport>;
  getRuntimeComponentsOverride?: () => Promise<RuntimeComponentsReport>;
  installRuntimeComponentOverride?: (
    request: RuntimeComponentInstallRequest,
  ) => Promise<RuntimeComponentInstallResult>;
  cancelRuntimeComponentInstallOverride?: (componentId?: string) => Promise<unknown>;
}

function formatByteSize(bytes: number | undefined): string {
  if (!bytes || bytes <= 0) return "";
  const mb = bytes / (1024 * 1024);
  if (mb >= 10) return `${mb.toFixed(1)} MB`;
  return `${mb.toFixed(2)} MB`;
}

function extractInstallErrorMessage(err: unknown, fallback: string): string {
  if (err instanceof Error && err.message.trim()) {
    return err.message.trim();
  }
  if (typeof err === "object" && err !== null) {
    const rec = err as Record<string, unknown>;
    for (const key of ["context", "message_zh", "message", "error", "detail"] as const) {
      const value = rec[key];
      if (typeof value === "string" && value.trim()) {
        return value.trim();
      }
    }
  }
  if (typeof err === "string" && err.trim()) {
    return err.trim();
  }
  return fallback;
}

function isInstallCancelledError(err: unknown): boolean {
  if (!err) return false;
  if (typeof err === "string") {
    return err.includes("E_COMPONENT_INSTALL_CANCELLED");
  }
  if (err instanceof Error) {
    return err.message.includes("E_COMPONENT_INSTALL_CANCELLED");
  }
  if (typeof err === "object") {
    const rec = err as Record<string, unknown>;
    for (const key of ["code", "context", "message", "error", "detail"] as const) {
      const value = rec[key];
      if (typeof value === "string" && value.includes("E_COMPONENT_INSTALL_CANCELLED")) {
        return true;
      }
    }
  }
  return false;
}

export function RuntimeComponentPromptModal({
  open,
  missingComponents,
  reason,
  fallbackActionLabel,
  onFallbackAction,
  onOpenRuntimeSettings,
  onInstalledContinue,
  onClose,
  fetchRegistryOverride,
  getRuntimeComponentsOverride,
  installRuntimeComponentOverride,
  cancelRuntimeComponentInstallOverride,
}: RuntimeComponentPromptModalProps) {
  const { t } = useI18n();
  const [registryEntries, setRegistryEntries] = useState<ExtensionRegistryEntry[]>([]);
  const [hostPlatform, setHostPlatform] = useState<string>("");
  const [installing, setInstalling] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [progressText, setProgressText] = useState<string | null>(null);
  const [installError, setInstallError] = useState<string | null>(null);
  const [cancelledNotice, setCancelledNotice] = useState<string | null>(null);
  const cancelledRef = useRef(false);
  const activeComponentIdRef = useRef<string | null>(null);
  const installGenRef = useRef(0);

  const fetchReg = fetchRegistryOverride ?? fetchExtensionRegistry;
  const getRuntime = getRuntimeComponentsOverride ?? getRuntimeComponents;
  const runInstall = installRuntimeComponentOverride ?? installRuntimeComponent;
  const runCancel = cancelRuntimeComponentInstallOverride ?? cancelRuntimeComponentInstall;

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    cancelledRef.current = false;
    activeComponentIdRef.current = null;
    setInstalling(false);
    setCancelling(false);
    setInstallError(null);
    setCancelledNotice(null);
    setProgressText(null);
    const mirrorUrl = loadPersistedExtensionMirror().url || undefined;
    void Promise.all([
      fetchReg(mirrorUrl).catch(() => null),
      getRuntime().catch(() => null),
    ]).then(([reg, rt]) => {
      if (cancelled) return;
      if (reg?.entries) {
        setRegistryEntries(reg.entries);
      }
      if (rt?.host_platform) {
        setHostPlatform(rt.host_platform);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [open, fetchReg, getRuntime]);

  const handleCancelInstall = useCallback(async () => {
    if (!installing) return;
    cancelledRef.current = true;
    installGenRef.current += 1;
    const activeId = activeComponentIdRef.current?.trim() || "";
    setCancelling(true);
    try {
      // Only signal backend cancellation when this modal actually has an
      // in-flight component install; never pass undefined/null while fetching
      // registry.json, which would cancel unrelated Settings installs.
      if (activeId) {
        await runCancel(activeId);
      }
    } catch {
      // Best-effort cancel signal; still release UI immediately so the user is never trapped.
    } finally {
      activeComponentIdRef.current = null;
      setInstalling(false);
      setCancelling(false);
      setProgressText(null);
      setInstallError(null);
      setCancelledNotice(t("shell.runtimeComponentPrompt.cancelledNotice"));
    }
  }, [installing, runCancel, t]);

  const handleCloseOrCancel = useCallback(() => {
    if (installing) {
      cancelledRef.current = true;
      installGenRef.current += 1;
      const activeId = activeComponentIdRef.current?.trim() || "";
      activeComponentIdRef.current = null;
      setInstalling(false);
      setCancelling(false);
      setProgressText(null);
      if (activeId) {
        void Promise.resolve(runCancel(activeId)).catch(() => {});
      }
    }
    onClose();
  }, [installing, onClose, runCancel]);

  useEffect(() => {
    if (!open || missingComponents.length === 0) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        handleCloseOrCancel();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [open, missingComponents.length, handleCloseOrCancel]);

  if (!open || missingComponents.length === 0) {
    return null;
  }

  const labelForComponent = (id: RequiredRuntimeComponentId): { name: string; desc: string } => {
    switch (id) {
      case "native-gis-runtime":
        return {
          name: t("shell.runtimeComponentPrompt.componentNames.nativeGis"),
          desc: t("shell.runtimeComponentPrompt.componentDescs.nativeGis"),
        };
      case "vertical-grid-egm96":
        return {
          name: t("shell.runtimeComponentPrompt.componentNames.egm96"),
          desc: t("shell.runtimeComponentPrompt.componentDescs.egm96"),
        };
      case "vertical-grid-egm2008":
        return {
          name: t("shell.runtimeComponentPrompt.componentNames.egm2008"),
          desc: t("shell.runtimeComponentPrompt.componentDescs.egm2008"),
        };
    }
  };

  const titleText = missingComponents.includes("native-gis-runtime")
    ? t("shell.runtimeComponentPrompt.titleEngineMissing")
    : t("shell.runtimeComponentPrompt.titleGridMissing");

  const reasonText = (() => {
    switch (reason) {
      case "dem_download_convert":
        return t("shell.runtimeComponentPrompt.reasonDemDownloadConvert");
      case "dem_antimeridian":
        return t("shell.runtimeComponentPrompt.reasonDemAntimeridian");
      case "local_dem_convert":
        return t("shell.runtimeComponentPrompt.reasonLocalDemConvert");
      case "optical_aoi_clip":
        return t("shell.runtimeComponentPrompt.reasonOpticalAoiClip");
      case "vector_reproject":
        return t("shell.runtimeComponentPrompt.reasonVectorReproject");
      case "xyz_tile_stitch":
        return t("shell.runtimeComponentPrompt.reasonXyzTileStitch");
      case "xyz_gcj02_rectify":
        return t("shell.runtimeComponentPrompt.reasonXyzGcj02Rectify");
      case "failed_task":
      default:
        return t("shell.runtimeComponentPrompt.reasonFailedTask");
    }
  })();

  const handleInstallAll = async () => {
    if (installing) return;
    cancelledRef.current = false;
    activeComponentIdRef.current = null;
    const currentGen = ++installGenRef.current;
    setInstalling(true);
    setCancelling(false);
    setInstallError(null);
    setCancelledNotice(null);
    try {
      let entries = registryEntries;
      let platform = hostPlatform;
      if (entries.length === 0) {
        const mirrorUrl = loadPersistedExtensionMirror().url || undefined;
        const [reg, rt] = await Promise.all([
          fetchReg(mirrorUrl).catch(() => null),
          platform ? Promise.resolve(null) : getRuntime().catch(() => null),
        ]);
        if (cancelledRef.current || currentGen !== installGenRef.current) {
          return;
        }
        if (reg?.entries) {
          entries = reg.entries;
          setRegistryEntries(reg.entries);
        }
        if (rt?.host_platform) {
          platform = rt.host_platform;
          setHostPlatform(rt.host_platform);
        }
      }

      const total = missingComponents.length;
      for (let i = 0; i < total; i += 1) {
        if (cancelledRef.current || currentGen !== installGenRef.current) {
          return;
        }
        const componentId = missingComponents[i];
        activeComponentIdRef.current = componentId;
        const meta = labelForComponent(componentId);
        setProgressText(
          t("shell.runtimeComponentPrompt.installingStatus", {
            index: String(i + 1),
            total: String(total),
            name: meta.name,
          }),
        );
        const entry = entries.find((item) => item.id === componentId);
        const resolvedPkg = entry ? resolveRegistryPackageForHost(entry, platform) : null;
        if (!resolvedPkg) {
          if (entry && platform && Array.isArray(entry.platforms) && entry.platforms.length > 0) {
            throw new Error(
              t("shell.runtimeComponentPrompt.platformUnavailableNotice", {
                name: meta.name,
                platform,
              }),
            );
          }
          throw new Error(
            t("shell.runtimeComponentPrompt.errorNoRegistryEntry", { id: meta.name }),
          );
        }
        const installRes = await runInstall({
          component_id: componentId,
          source: resolvedPkg.url,
          expected_sha256: resolvedPkg.sha256,
        });
        if (cancelledRef.current || currentGen !== installGenRef.current) {
          return;
        }
        if (!installRes.ok) {
          throw new Error(installRes.detail || t("shell.runtimeComponentPrompt.errorInstallFailed"));
        }
      }

      if (cancelledRef.current || currentGen !== installGenRef.current) {
        return;
      }

      activeComponentIdRef.current = null;
      setProgressText(null);
      onClose();
      if (onInstalledContinue) {
        try {
          await onInstalledContinue();
        } catch (continueErr) {
          console.error("RuntimeComponentPromptModal onInstalledContinue failed:", continueErr);
        }
      }
    } catch (err) {
      if (cancelledRef.current || currentGen !== installGenRef.current || isInstallCancelledError(err)) {
        if (currentGen === installGenRef.current) {
          setInstallError(null);
          setCancelledNotice(t("shell.runtimeComponentPrompt.cancelledNotice"));
          setProgressText(null);
        }
        return;
      }
      setInstallError(
        extractInstallErrorMessage(
          err,
          t("shell.runtimeComponentPrompt.errorInstallFailed"),
        ),
      );
      setProgressText(null);
    } finally {
      if (currentGen === installGenRef.current) {
        activeComponentIdRef.current = null;
        setInstalling(false);
        setCancelling(false);
      }
    }
  };

  const unsupportedPlatformNames = missingComponents
    .filter((id) => {
      if (!hostPlatform) return false;
      const entry = registryEntries.find((item) => item.id === id);
      return Boolean(
        entry &&
          Array.isArray(entry.platforms) &&
          entry.platforms.length > 0 &&
          resolveRegistryPackageForHost(entry, hostPlatform) === null,
      );
    })
    .map((id) => labelForComponent(id).name);
  const hasUnsupportedPlatformComponent = unsupportedPlatformNames.length > 0;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={t("shell.runtimeComponentPrompt.dialogAria")}
      data-testid="runtime-component-prompt-modal"
      className="fixed inset-0 z-[2600] flex items-center justify-center bg-black/20 p-4"
      onClick={() => {
        if (!installing) onClose();
      }}
    >
      <div
        tabIndex={-1}
        className="relative w-full max-w-lg rounded-modal border border-sp-line bg-sp-surface p-6 shadow-modal outline-none"
        onClick={(e) => e.stopPropagation()}
      >
        <button
          type="button"
          data-testid="runtime-prompt-close-btn"
          onClick={handleCloseOrCancel}
          aria-label={t("shell.runtimeComponentPrompt.closeAria")}
          className="absolute right-4 top-4 rounded-sp-sm p-1 text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer"
        >
          <X className="h-4 w-4" />
        </button>

        <div className="flex items-start gap-3 pr-6">
          <div className="mt-1 flex h-9 w-9 shrink-0 items-center justify-center rounded-card border border-sp-line bg-sp-surface-muted text-sp-accent">
            <HardDrive className="h-4 w-4" />
          </div>
          <div className="min-w-0 flex-1 space-y-1">
            <h3 className="text-base font-semibold text-sp-text">{titleText}</h3>
            <p className="text-[13px] leading-relaxed text-sp-text-muted">{reasonText}</p>
          </div>
        </div>

        <div className="mt-4 space-y-2">
          {missingComponents.map((id) => {
            const meta = labelForComponent(id);
            const entry = registryEntries.find((item) => item.id === id);
            const pkg = entry ? resolveRegistryPackageForHost(entry, hostPlatform) : null;
            const estimatedBytes = resolveComponentEstimatedDiskBytes(
              id,
              entry,
              pkg,
              hostPlatform,
            );
            const sizeLabel = formatByteSize(estimatedBytes);
            return (
              <div
                key={id}
                data-testid={`runtime-prompt-item-${id}`}
                className="rounded-card border border-sp-line bg-sp-surface-muted px-3 py-2"
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[13px] font-semibold text-sp-text">{meta.name}</span>
                  {sizeLabel && (
                    <span className="shrink-0 font-mono text-xs text-sp-text-muted">
                      {t("shell.runtimeComponentPrompt.downloadSizeTag", { size: sizeLabel })}
                    </span>
                  )}
                </div>
                <p className="mt-1 text-xs leading-relaxed text-sp-text-muted">{meta.desc}</p>
              </div>
            );
          })}
        </div>

        <p className="mt-3 text-xs text-sp-text-muted">
          {t("shell.runtimeComponentPrompt.reusableNote")}
        </p>

        {progressText && (
          <div
            data-testid="runtime-prompt-progress"
            className="mt-3 flex items-center gap-2 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-3 py-2 text-[13px] text-sp-text"
          >
            <Loader2 className="h-4 w-4 shrink-0 animate-spin text-sp-accent" />
            <span className="min-w-0 flex-1 break-words">{progressText}</span>
          </div>
        )}

        {cancelledNotice && !installing && !installError && (
          <div
            role="status"
            data-testid="runtime-prompt-cancelled-notice"
            className="mt-3 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-3 py-2 text-[13px] text-sp-text-secondary break-words"
          >
            {cancelledNotice}
          </div>
        )}

        {hasUnsupportedPlatformComponent && !installing && !installError && (
          <div
            role="status"
            data-testid="runtime-prompt-platform-unavailable"
            className="mt-3 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-3 py-2 text-[13px] text-sp-text-secondary break-words"
          >
            {t("shell.runtimeComponentPrompt.platformUnavailableNotice", {
              name: unsupportedPlatformNames.join(", "),
              platform: hostPlatform || "",
            })}
          </div>
        )}

        {installError && (
          <div
            role="alert"
            data-testid="runtime-prompt-error"
            className="mt-3 rounded-sp-sm bg-sp-danger-bg px-3 py-2 text-[13px] text-sp-danger-text break-words"
          >
            {installError}
          </div>
        )}

        <div className="mt-5 flex flex-wrap items-center justify-end gap-2">
          {fallbackActionLabel && onFallbackAction && (
            <button
              type="button"
              disabled={installing}
              data-testid="runtime-prompt-fallback-btn"
              onClick={() => {
                onClose();
                onFallbackAction();
              }}
              className="inline-flex h-sp-control items-center rounded-sp-sm border border-sp-line bg-sp-surface px-3 text-[13px] text-sp-text hover:bg-sp-hover disabled:opacity-50 cursor-pointer"
            >
              {fallbackActionLabel}
            </button>
          )}
          <button
            type="button"
            disabled={installing}
            data-testid="runtime-prompt-open-settings-btn"
            onClick={() => {
              onClose();
              onOpenRuntimeSettings();
            }}
            className="inline-flex h-sp-control items-center gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-3 text-[13px] text-sp-text hover:bg-sp-hover disabled:opacity-50 cursor-pointer"
          >
            <Settings2 className="h-3.5 w-3.5" />
            <span>{t("shell.runtimeComponentPrompt.openSettingsBtn")}</span>
          </button>
          {installing ? (
            <button
              type="button"
              disabled={cancelling}
              data-testid="runtime-prompt-cancel-install-btn"
              onClick={() => void handleCancelInstall()}
              className="inline-flex h-sp-control items-center gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-4 text-[13px] font-semibold text-sp-danger-text hover:bg-sp-hover disabled:opacity-60 cursor-pointer"
            >
              {cancelling ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <X className="h-3.5 w-3.5" />
              )}
              <span>
                {cancelling
                  ? t("shell.runtimeComponentPrompt.cancellingBtn")
                  : t("shell.runtimeComponentPrompt.cancelInstallBtn")}
              </span>
            </button>
          ) : (
            <button
              type="button"
              disabled={hasUnsupportedPlatformComponent}
              data-testid="runtime-prompt-install-btn"
              onClick={() => void handleInstallAll()}
              className="inline-flex h-sp-control items-center gap-2 rounded-sp-sm bg-sp-accent-fill px-4 text-[13px] font-semibold text-white hover:opacity-90 disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer"
            >
              <Download className="h-3.5 w-3.5" />
              <span>
                {installError || cancelledNotice
                  ? t("shell.runtimeComponentPrompt.retryInstallBtn")
                  : t("shell.runtimeComponentPrompt.installBtn")}
              </span>
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
