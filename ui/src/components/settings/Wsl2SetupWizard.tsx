import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  Cpu,
  Download,
  FolderOpen,
  HardDrive,
  Info,
  Loader2,
  RefreshCw,
  ShieldCheck,
  Trash2,
  XCircle,
} from "lucide-react";
import { useI18n } from "../../i18n";
import {
  listRemoteProfiles,
  upsertRemoteProfile,
  type RemoteSshProfileRecord,
} from "../../shell/api/remoteCompute";
import {
  DEFAULT_WSL2_CONDA_ENV_DIR,
  DEFAULT_WSL2_DISTRO_NAME,
  DEFAULT_WSL2_PROFILE_DISPLAY_NAME,
  DEFAULT_WSL2_PROFILE_ID,
  DEFAULT_WSL2_SLURM_PARTITION_SENTINEL,
  DEFAULT_WSL2_WORK_ROOT_POSIX,
  detectIsWindowsPlatform,
  extractWsl2Error,
  hasWsl2KernelAtLeast,
  installWsl2Rootfs,
  MIN_WSL2_KERNEL_VERSION,
  pickWsl2InstallDir,
  pickWsl2OfflineArchive,
  preflightWsl2Runtime,
  uninstallWsl2Rootfs,
  type Wsl2BootstrapPreflightReport,
  type Wsl2InstallReceipt,
} from "../../shell/api/wsl2Runtime";
import {
  formatWsl2BlockerMessage,
  formatWsl2DistroStateLabel,
  formatWsl2SandboxStateLabel,
  formatWsl2WarningMessage,
} from "../../lib/wsl2Localization";

export interface Wsl2SetupWizardProps {
  compact?: boolean;
  onReadyChange?: (ready: boolean) => void;
  onProfileSynced?: (profile: RemoteSshProfileRecord) => void;
  initialInstallDir?: string;
}

type StepState = "pass" | "warn" | "fail" | "pending";
type InstallStage = "preflight" | "verify_sha256" | "import_rootfs" | "harden_verify";

const INSTALL_STAGE_ORDER: readonly InstallStage[] = [
  "preflight",
  "verify_sha256",
  "import_rootfs",
  "harden_verify",
];

interface ActiveWsl2InstallState {
  attemptId: number;
  promise: Promise<Wsl2InstallReceipt>;
  installDir: string;
}

// Module-level single-flight install tracker so remounting after a tab/modal switch
// re-attaches to the running `wsl --import` instead of unlocking concurrent races.
let activeWsl2Install: ActiveWsl2InstallState | null = null;
let wsl2InstallAttemptCounter = 0;

export function resetWsl2InstallStateForTests(): void {
  activeWsl2Install = null;
  wsl2InstallAttemptCounter = 0;
}

export function buildLocalWsl2ProfileRecord(
  report: Pick<Wsl2BootstrapPreflightReport, "target_distro" | "gpu_available">,
  installDirWin: string,
  existing?: RemoteSshProfileRecord | null,
  opts?: { overrideInstallDir?: boolean },
): RemoteSshProfileRecord {
  const existingTarget = existing?.wsl2_target;
  const distroName =
    report.target_distro?.trim() || existingTarget?.distro_name?.trim() || DEFAULT_WSL2_DISTRO_NAME;
  const resolvedInstallDir =
    opts?.overrideInstallDir && installDirWin.trim()
      ? installDirWin.trim()
      : existingTarget?.install_dir_win?.trim() ||
        installDirWin.trim() ||
        "C:\\EOStage\\wsl2-isce3";
  const resolvedWorkRoot =
    existingTarget?.work_root_posix?.trim() ||
    existing?.default_zone_w_root?.trim() ||
    DEFAULT_WSL2_WORK_ROOT_POSIX;
  const resolvedCondaEnv =
    existingTarget?.conda_env_dir?.trim() || DEFAULT_WSL2_CONDA_ENV_DIR;
  return {
    profile_id: existing?.profile_id?.trim() || DEFAULT_WSL2_PROFILE_ID,
    display_name: existing?.display_name?.trim() || DEFAULT_WSL2_PROFILE_DISPLAY_NAME,
    target_kind: "local_wsl2",
    wsl2_target: {
      id: existingTarget?.id?.trim() || `local_wsl2:${distroName}`,
      distro_name: distroName,
      install_dir_win: resolvedInstallDir,
      work_root_posix: resolvedWorkRoot,
      conda_env_dir: resolvedCondaEnv,
      gpu_enabled: Boolean(report.gpu_available),
      network_policy: existingTarget?.network_policy ?? "deny",
    },
    host: existing?.host ?? "",
    port: existing?.port ?? 22,
    user: existing?.user ?? "",
    auth: existing?.auth ?? { mode: "ssh_agent" },
    host_key_policy: existing?.host_key_policy ?? "strict_yes",
    known_hosts_file: existing?.known_hosts_file ?? null,
    proxy_jump: existing?.proxy_jump ?? null,
    default_zone_r_root: existing?.default_zone_r_root ?? null,
    default_zone_w_root: existing?.default_zone_w_root ?? resolvedWorkRoot,
    default_partition:
      existing?.default_partition?.trim() || DEFAULT_WSL2_SLURM_PARTITION_SENTINEL,
    default_account: existing?.default_account ?? null,
    connect_timeout_secs: existing?.connect_timeout_secs ?? 20,
  };
}

function stepIcon(state: StepState): React.ReactNode {
  switch (state) {
    case "pass":
      return <CheckCircle2 className="h-3.5 w-3.5 text-sp-success-text shrink-0" />;
    case "warn":
      return <AlertTriangle className="h-3.5 w-3.5 text-sp-warning-text shrink-0" />;
    case "fail":
      return <XCircle className="h-3.5 w-3.5 text-sp-danger-text shrink-0" />;
    default:
      return <span className="h-2.5 w-2.5 rounded-full bg-sp-text-muted shrink-0 mx-0.5" />;
  }
}

function hasCode(codes: readonly string[], code: string): boolean {
  return codes.some((entry) => entry.includes(code));
}

export const Wsl2SetupWizard: React.FC<Wsl2SetupWizardProps> = ({
  compact = false,
  onReadyChange,
  onProfileSynced,
  initialInstallDir = "C:\\EOStage\\wsl2-isce3",
}) => {
  const { t } = useI18n();
  const isWindows = detectIsWindowsPlatform();

  const [preflightLoading, setPreflightLoading] = useState(false);
  const [report, setReport] = useState<Wsl2BootstrapPreflightReport | null>(null);
  const [errorText, setErrorText] = useState<string | null>(null);
  const [errorCode, setErrorCode] = useState<string | null>(null);

  const [installDir, setInstallDir] = useState(
    () => activeWsl2Install?.installDir ?? initialInstallDir,
  );
  const [offlineArchivePath, setOfflineArchivePath] = useState("");
  const [expectedSha256, setExpectedSha256] = useState("");
  const [showAdvancedSource, setShowAdvancedSource] = useState(false);

  const [installing, setInstalling] = useState(() => activeWsl2Install !== null);
  const [installStageIdx, setInstallStageIdx] = useState(() =>
    activeWsl2Install !== null ? 2 : 0,
  );
  const [installReceipt, setInstallReceipt] = useState<Wsl2InstallReceipt | null>(null);

  const [uninstallConfirmArmed, setUninstallConfirmArmed] = useState(false);
  const [uninstalling, setUninstalling] = useState(false);
  const [statusNotice, setStatusNotice] = useState<string | null>(null);

  const isMountedRef = useRef(true);
  const installAttemptIdRef = useRef<number>(activeWsl2Install?.attemptId ?? 0);
  const stageTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const installDirRef = useRef(installDir);
  installDirRef.current = installDir;
  const lastSyncedProfileSigRef = useRef<string | null>(null);
  const onReadyChangeRef = useRef(onReadyChange);
  onReadyChangeRef.current = onReadyChange;
  const onProfileSyncedRef = useRef(onProfileSynced);
  onProfileSyncedRef.current = onProfileSynced;

  const stopStageTimer = useCallback(() => {
    if (stageTimerRef.current) {
      clearInterval(stageTimerRef.current);
      stageTimerRef.current = null;
    }
  }, []);

  const startStageTimer = useCallback(() => {
    stopStageTimer();
    stageTimerRef.current = setInterval(() => {
      if (!isMountedRef.current) return;
      setInstallStageIdx((prev) =>
        prev < INSTALL_STAGE_ORDER.length - 1 ? prev + 1 : prev,
      );
    }, 900);
  }, [stopStageTimer]);

  const syncLocalWsl2Profile = useCallback(
    async (
      nextReport: Wsl2BootstrapPreflightReport,
      dirOverride?: string,
    ): Promise<void> => {
      if (!nextReport.available) return;
      try {
        let existing: RemoteSshProfileRecord | null = null;
        try {
          const profiles = await listRemoteProfiles();
          existing =
            profiles.find(
              (p) => p.profile_id === DEFAULT_WSL2_PROFILE_ID || p.target_kind === "local_wsl2",
            ) ?? null;
        } catch {
          existing = null;
        }
        if (!isMountedRef.current) return;
        const hasExplicitOverride = Boolean(dirOverride && dirOverride.trim());
        const profile = buildLocalWsl2ProfileRecord(
          nextReport,
          dirOverride ?? installDirRef.current,
          existing,
          { overrideInstallDir: hasExplicitOverride },
        );
        const sig = JSON.stringify(profile);
        if (lastSyncedProfileSigRef.current === sig) return;
        if (existing && JSON.stringify(existing) === sig) {
          lastSyncedProfileSigRef.current = sig;
          onProfileSyncedRef.current?.(existing);
          return;
        }
        const saved = await upsertRemoteProfile(profile);
        if (!isMountedRef.current) return;
        lastSyncedProfileSigRef.current = sig;
        onProfileSyncedRef.current?.(saved);
      } catch {
        // Non-fatal in non-Tauri environments or unit tests without remoteCompute mock.
      }
    },
    [],
  );

  const runPreflight = useCallback(
    async (dirOverride?: string) => {
      if (!isWindows) return;
      setPreflightLoading(true);
      setErrorText(null);
      setErrorCode(null);
      try {
        const next = await preflightWsl2Runtime({ distro_name: DEFAULT_WSL2_DISTRO_NAME });
        if (!isMountedRef.current) return;
        setReport(next);
        onReadyChangeRef.current?.(next.available);
        if (next.available) {
          await syncLocalWsl2Profile(next, dirOverride);
        }
      } catch (err) {
        if (!isMountedRef.current) return;
        const parsed = extractWsl2Error(err);
        setErrorText(parsed.message);
        setErrorCode(parsed.code);
        onReadyChangeRef.current?.(false);
      } finally {
        if (isMountedRef.current) {
          setPreflightLoading(false);
        }
      }
    },
    [isWindows, syncLocalWsl2Profile],
  );

  const attachToActiveInstall = useCallback(
    (active: ActiveWsl2InstallState) => {
      installAttemptIdRef.current = active.attemptId;
      setInstalling(true);
      startStageTimer();
      active.promise
        .then(async (receipt) => {
          if (activeWsl2Install?.attemptId === active.attemptId) {
            activeWsl2Install = null;
          }
          if (!isMountedRef.current || installAttemptIdRef.current !== active.attemptId) {
            return;
          }
          stopStageTimer();
          setInstallStageIdx(INSTALL_STAGE_ORDER.length - 1);
          setInstallReceipt(receipt);
          setInstalling(false);
          setStatusNotice(
            t("settings.remoteCompute.wsl2.installSuccessNotice", {
              distro: receipt.distro_name,
              sha: receipt.verified_sha256.slice(0, 12),
            }),
          );
          await runPreflight(receipt.install_dir || active.installDir);
        })
        .catch((err) => {
          if (activeWsl2Install?.attemptId === active.attemptId) {
            activeWsl2Install = null;
          }
          if (!isMountedRef.current || installAttemptIdRef.current !== active.attemptId) {
            return;
          }
          stopStageTimer();
          setInstalling(false);
          const parsed = extractWsl2Error(err);
          setErrorText(parsed.message);
          setErrorCode(parsed.code);
        });
    },
    [runPreflight, startStageTimer, stopStageTimer, t],
  );

  useEffect(() => {
    isMountedRef.current = true;
    if (isWindows && activeWsl2Install !== null) {
      attachToActiveInstall(activeWsl2Install);
    }
    return () => {
      isMountedRef.current = false;
      stopStageTimer();
    };
  }, [attachToActiveInstall, isWindows, stopStageTimer]);

  useEffect(() => {
    if (isWindows) {
      void runPreflight();
    } else {
      onReadyChangeRef.current?.(false);
    }
  }, [isWindows, runPreflight]);

  const handleInstall = () => {
    if (activeWsl2Install !== null || installing || uninstalling) return;
    const trimmedDir = installDir.trim();
    if (!trimmedDir) {
      setErrorText(t("settings.remoteCompute.wsl2.validationInstallDir"));
      setErrorCode(null);
      return;
    }
    const attemptId = ++wsl2InstallAttemptCounter;
    setInstallStageIdx(0);
    setErrorText(null);
    setErrorCode(null);
    setStatusNotice(null);

    const promise = installWsl2Rootfs({
      install_dir: trimmedDir,
      ...(offlineArchivePath.trim()
        ? { offline_archive_path: offlineArchivePath.trim() }
        : {}),
      ...(expectedSha256.trim()
        ? { expected_sha256: expectedSha256.trim() }
        : {}),
      reinstall: report !== null && report.distro_state !== "not_installed",
    });

    const active: ActiveWsl2InstallState = {
      attemptId,
      promise,
      installDir: trimmedDir,
    };
    activeWsl2Install = active;
    attachToActiveInstall(active);
  };

  const handleConfirmUninstall = async () => {
    if (activeWsl2Install !== null || installing || uninstalling) return;
    setUninstalling(true);
    setErrorText(null);
    setErrorCode(null);
    setStatusNotice(null);
    try {
      const receipt = await uninstallWsl2Rootfs({
        distro_name: report?.target_distro ?? DEFAULT_WSL2_DISTRO_NAME,
        install_dir: installDir.trim() || undefined,
      });
      if (!isMountedRef.current) return;
      lastSyncedProfileSigRef.current = null;
      setUninstallConfirmArmed(false);
      setInstallReceipt(null);
      setStatusNotice(
        t("settings.remoteCompute.wsl2.uninstallSuccessNotice", {
          distro: receipt.distro_name,
        }),
      );
      await runPreflight();
    } catch (err) {
      if (!isMountedRef.current) return;
      const parsed = extractWsl2Error(err);
      setErrorText(parsed.message);
      setErrorCode(parsed.code);
    } finally {
      if (isMountedRef.current) {
        setUninstalling(false);
      }
    }
  };

  const steps = useMemo(() => {
    if (!report) {
      return {
        host: "pending" as StepState,
        kernel: "pending" as StepState,
        distro: "pending" as StepState,
        sandbox: "pending" as StepState,
        sha256: "pending" as StepState,
      };
    }
    const allBlockers = [...report.blockers, ...report.host_report.blockers];
    const hostOk =
      report.host_supported &&
      !report.host_report.host_status?.virtualization_disabled &&
      !hasCode(allBlockers, "WSL2_NOT_ENABLED") &&
      !hasCode(allBlockers, "WSL2_VERSION_1_UNSUPPORTED");

    const kernelCheck = hasWsl2KernelAtLeast(report.host_report.host_status?.kernel_semver);
    const kernelTooOld =
      hasCode(allBlockers, "WSL2_KERNEL_TOO_OLD") || kernelCheck === false;
    const kernelState: StepState = !hostOk
      ? "pending"
      : kernelTooOld
        ? "fail"
        : kernelCheck === true
          ? "pass"
          : "warn";

    const distroInstalled =
      report.distro_state === "running" || report.distro_state === "stopped";
    const distroState: StepState = !hostOk
      ? "pending"
      : distroInstalled
        ? "pass"
        : hasCode(allBlockers, "WSL2_DISTRO_NOT_INSTALLED") ||
            report.distro_state === "not_installed"
          ? "warn"
          : "fail";

    const sandboxState: StepState = !distroInstalled
      ? "pending"
      : report.bwrap_ro_verified && report.wsl_conf_hardened
        ? "pass"
        : hasCode(allBlockers, "WSL2_SANDBOX_UNAVAILABLE") ||
            hasCode(allBlockers, "WSL2_INTEROP_NOT_HARDENED")
          ? "fail"
          : "warn";

    const shaMismatch =
      errorCode === "WSL2_ROOTFS_SHA256_MISMATCH" ||
      hasCode(allBlockers, "WSL2_ROOTFS_SHA256_MISMATCH");
    const shaState: StepState = shaMismatch
      ? "fail"
      : installReceipt?.verified_sha256 || (distroInstalled && report.available)
        ? "pass"
        : "pending";

    return {
      host: hostOk ? ("pass" as StepState) : ("fail" as StepState),
      kernel: kernelState,
      distro: distroState,
      sandbox: sandboxState,
      sha256: shaState,
    };
  }, [errorCode, installReceipt, report]);

  const distroInstalled =
    report !== null &&
    (report.distro_state === "running" || report.distro_state === "stopped");
  const allBlockers = report ? [...report.blockers, ...report.host_report.blockers] : [];
  const hostReadyForInstall =
    report !== null &&
    report.host_supported &&
    !report.host_report.host_status?.virtualization_disabled &&
    !hasCode(allBlockers, "WSL2_NOT_ENABLED") &&
    !hasCode(allBlockers, "WSL2_VERSION_1_UNSUPPORTED") &&
    !hasCode(allBlockers, "WSL2_KERNEL_TOO_OLD") &&
    hasWsl2KernelAtLeast(report.host_report.host_status?.kernel_semver) !== false;

  const currentInstallStage = INSTALL_STAGE_ORDER[installStageIdx] ?? "preflight";

  return (
    <section
      data-testid="wsl2-setup-wizard"
      className={
        compact
          ? "space-y-2.5 text-xs text-sp-text"
          : "rounded-xl border border-sp-line bg-sp-surface p-4 space-y-3 text-xs text-sp-text"
      }
    >
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="space-y-0.5 min-w-0">
          <div className="flex items-center gap-1.5 font-semibold text-sp-text">
            <HardDrive className="h-3.5 w-3.5 text-sp-text-secondary shrink-0" />
            <span className="truncate">{t("settings.remoteCompute.wsl2.title")}</span>
            {report?.available && isWindows && (
              <span
                data-testid="wsl2-ready-badge"
                className="inline-flex items-center rounded-sp-sm bg-sp-success-bg px-1.5 py-0.5 text-xs font-medium text-sp-success-text"
              >
                {t("settings.remoteCompute.wsl2.readyBadge")}
              </span>
            )}
          </div>
          <p className="text-xs text-sp-text-muted leading-relaxed">
            {t("settings.remoteCompute.wsl2.subtitle")}
          </p>
        </div>

        {isWindows && (
          <button
            type="button"
            data-testid="wsl2-preflight-refresh-btn"
            disabled={preflightLoading || installing || uninstalling}
            onClick={() => void runPreflight()}
            className="eo-settings-btn-secondary inline-flex items-center gap-1 rounded-lg px-2.5 py-1 text-xs disabled:opacity-50 shrink-0"
          >
            <RefreshCw
              className={`h-3 w-3 ${preflightLoading ? "animate-spin" : ""}`}
            />
            <span>{t("settings.remoteCompute.wsl2.recheckBtn")}</span>
          </button>
        )}
      </div>

      {/* Zone-R Read-Only Data Mount Notice */}
      <div
        data-testid="wsl2-zone-r-notice"
        className="flex items-start gap-2 rounded-lg border border-sp-line bg-sp-success-bg px-2.5 py-2 text-xs text-sp-success-text"
      >
        <ShieldCheck className="h-3.5 w-3.5 shrink-0 mt-0.5" />
        <span>{t("settings.remoteCompute.wsl2.zoneRReadOnlyNotice")}</span>
      </div>

      {/* Graceful Non-Windows Display */}
      {!isWindows && (
        <div
          data-testid="wsl2-non-windows-notice"
          className="flex items-start gap-2 rounded-lg border border-sp-line bg-sp-card px-3 py-2.5 text-xs text-sp-text-secondary"
        >
          <Info className="h-4 w-4 shrink-0 mt-0.5 text-sp-text-muted" />
          <div className="space-y-1">
            <div className="font-medium text-sp-text">
              {t("settings.remoteCompute.wsl2.nonWindowsBadge")}
            </div>
            <p className="text-sp-text-muted leading-relaxed">
              {t("settings.remoteCompute.wsl2.nonWindowsHint")}
            </p>
          </div>
        </div>
      )}

      {/* Windows Preflight & Lifecycle Controls */}
      {isWindows && (
        <div className="space-y-3">
          {/* Step-by-step Preflight Checklist */}
          <ul
            data-testid="wsl2-preflight-checklist"
            className="divide-y divide-sp-divider/60 rounded-lg border border-sp-line bg-sp-card px-2.5"
          >
            <li
              data-testid="wsl2-step-host"
              data-state={steps.host}
              className="flex items-center justify-between gap-2 py-2"
            >
              <span className="inline-flex items-center gap-2 min-w-0">
                {stepIcon(steps.host)}
                <span className="truncate">{t("settings.remoteCompute.wsl2.stepHostLabel")}</span>
              </span>
              <span className="font-mono text-sp-text-secondary shrink-0">
                {report?.host_report.host_status?.wsl_version ??
                  (steps.host === "pass"
                    ? "WSL2"
                    : steps.host === "fail"
                      ? t("settings.remoteCompute.wsl2.stateMissing")
                      : "—")}
              </span>
            </li>

            <li
              data-testid="wsl2-step-kernel"
              data-state={steps.kernel}
              className="flex items-center justify-between gap-2 py-2"
            >
              <span className="inline-flex items-center gap-2 min-w-0">
                {stepIcon(steps.kernel)}
                <span className="truncate">
                  {t("settings.remoteCompute.wsl2.stepKernelLabel", {
                    min: MIN_WSL2_KERNEL_VERSION,
                  })}
                </span>
              </span>
              <span className="font-mono text-sp-text-secondary shrink-0">
                {report?.host_report.host_status?.kernel_version ?? "—"}
              </span>
            </li>

            <li
              data-testid="wsl2-step-distro"
              data-state={steps.distro}
              className="flex items-center justify-between gap-2 py-2"
            >
              <span className="inline-flex items-center gap-2 min-w-0">
                {stepIcon(steps.distro)}
                <span className="truncate">
                  {t("settings.remoteCompute.wsl2.stepDistroLabel", {
                    distro: report?.target_distro ?? DEFAULT_WSL2_DISTRO_NAME,
                  })}
                </span>
              </span>
              <span
                className="text-sp-text-secondary shrink-0"
                data-raw-state={report?.distro_state ?? undefined}
                title={report?.distro_state ?? undefined}
              >
                {report
                  ? formatWsl2DistroStateLabel(
                      report.distro_state,
                      t as (key: string, params?: Record<string, string | number>) => string,
                    )
                  : "—"}
              </span>
            </li>

            <li
              data-testid="wsl2-step-sandbox"
              data-state={steps.sandbox}
              className="flex items-center justify-between gap-2 py-2"
            >
              <span className="inline-flex items-center gap-2 min-w-0">
                {stepIcon(steps.sandbox)}
                <span className="truncate">{t("settings.remoteCompute.wsl2.stepSandboxLabel")}</span>
              </span>
              <span
                className="text-sp-text-secondary shrink-0"
                data-raw-state={report?.sandbox_enforcement ?? undefined}
                title={report?.sandbox_enforcement ?? undefined}
              >
                {report
                  ? report.bwrap_ro_verified && report.wsl_conf_hardened
                    ? t("settings.remoteCompute.wsl2.sandboxVerified")
                    : formatWsl2SandboxStateLabel(
                        report.sandbox_enforcement,
                        t as (key: string, params?: Record<string, string | number>) => string,
                      )
                  : "—"}
              </span>
            </li>

            <li
              data-testid="wsl2-step-sha256"
              data-state={steps.sha256}
              className="flex items-center justify-between gap-2 py-2"
            >
              <span className="inline-flex items-center gap-2 min-w-0">
                {stepIcon(steps.sha256)}
                <span className="truncate">{t("settings.remoteCompute.wsl2.stepSha256Label")}</span>
              </span>
              <span className="font-mono text-sp-text-secondary shrink-0">
                {installReceipt?.verified_sha256
                  ? `${installReceipt.verified_sha256.slice(0, 12)}…`
                  : steps.sha256 === "pass"
                    ? t("settings.remoteCompute.wsl2.sha256Verified")
                    : steps.sha256 === "fail"
                      ? t("settings.remoteCompute.wsl2.sha256Mismatch")
                      : t("settings.remoteCompute.wsl2.sha256Pending")}
              </span>
            </li>
          </ul>

          {/* Hardware & Disk Pills */}
          {report && (
            <div className="flex flex-wrap items-center gap-1.5 text-xs text-sp-text-secondary">
              <span className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-card px-2 py-0.5 font-mono">
                <Cpu className="h-3 w-3 text-sp-text-muted" />
                {report.gpu_available
                  ? report.gpu_model ?? "GPU"
                  : t("settings.remoteCompute.wsl2.cpuOnlyBadge")}
              </span>
              {typeof report.ext4_free_gb === "number" && (
                <span className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card px-2 py-0.5 font-mono tabular-nums">
                  {t("settings.remoteCompute.wsl2.ext4FreeLabel", {
                    gb: report.ext4_free_gb.toFixed(1),
                  })}
                </span>
              )}
              {Object.keys(report.detected_packages).length > 0 && (
                <span className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card px-2 py-0.5 font-mono">
                  {Object.entries(report.detected_packages)
                    .map(([k, v]) => `${k} ${v}`)
                    .join(" · ")}
                </span>
              )}
            </div>
          )}

          {/* Blockers */}
          {allBlockers.length > 0 && (() => {
            const targetDistroName = report?.target_distro ?? DEFAULT_WSL2_DISTRO_NAME;
            const translateDynamic = t as (key: string, params?: Record<string, string | number>) => string;
            const uniqueBlockers = Array.from(new Set(allBlockers));
            const localizedBlockers = uniqueBlockers.map((blocker) =>
              formatWsl2BlockerMessage(blocker, translateDynamic, targetDistroName),
            );
            const rawCodes = localizedBlockers
              .map((entry) => entry.raw)
              .filter(Boolean);
            return (
              <div
                role="alert"
                data-testid="wsl2-blockers-box"
                className="rounded-lg border border-sp-line bg-sp-danger-bg px-3 py-2 space-y-1 text-xs text-sp-danger-text"
              >
                <div className="font-semibold">
                  {t("settings.remoteCompute.wsl2.blockersHeading")}
                </div>
                <ul className="list-disc pl-4 space-y-0.5">
                  {localizedBlockers.map((entry, idx) => (
                    <li
                      key={idx}
                      className="break-words"
                      title={entry.raw}
                      data-blocker-code={entry.code ?? undefined}
                    >
                      {entry.message}
                    </li>
                  ))}
                </ul>
                {rawCodes.length > 0 && (
                  <details className="pt-1 text-sp-text-muted">
                    <summary className="cursor-pointer select-none text-xs hover:text-sp-text-secondary">
                      {t("settings.remoteCompute.wsl2.diagnosticCodeLabel")}
                    </summary>
                    <ul className="mt-1 space-y-0.5 font-mono text-xs break-all">
                      {rawCodes.map((raw, idx) => (
                        <li key={idx}>{raw}</li>
                      ))}
                    </ul>
                  </details>
                )}
              </div>
            );
          })()}

          {/* Warnings */}
          {report && report.warnings.length > 0 && (
            <div
              data-testid="wsl2-warnings-box"
              className="rounded-lg border border-sp-line bg-sp-warning-bg px-3 py-2 space-y-1 text-xs text-sp-warning-text"
            >
              {report.warnings.map((w, idx) => {
                const localized = formatWsl2WarningMessage(
                  w,
                  t as (key: string, params?: Record<string, string | number>) => string,
                );
                return (
                  <div key={idx} className="break-words" title={localized.raw}>
                    • {localized.message}
                  </div>
                );
              })}
            </div>
          )}

          {/* Status Notice */}
          {statusNotice && (
            <div
              role="status"
              data-testid="wsl2-status-notice"
              className="rounded-lg border border-sp-line bg-sp-success-bg px-3 py-2 text-xs text-sp-success-text"
            >
              {statusNotice}
            </div>
          )}

          {/* Error Banner */}
          {errorText && (() => {
            const targetDistroName = report?.target_distro ?? DEFAULT_WSL2_DISTRO_NAME;
            const translateDynamic = t as (key: string, params?: Record<string, string | number>) => string;
            const localizedError = formatWsl2BlockerMessage(
              errorCode || errorText,
              translateDynamic,
              targetDistroName,
            );
            const primaryText = localizedError.code ? localizedError.message : errorText;
            const rawDetail = errorCode && errorText && errorText !== errorCode
              ? `${errorCode}: ${errorText}`
              : (errorCode ?? errorText);
            return (
              <div
                role="alert"
                data-testid="wsl2-error-banner"
                title={rawDetail}
                className="rounded-lg border border-sp-line bg-sp-danger-bg px-3 py-2 space-y-1 text-xs text-sp-danger-text"
              >
                <div className="break-words">{primaryText}</div>
                {localizedError.code && (
                  <details className="text-sp-text-muted">
                    <summary className="cursor-pointer select-none text-xs hover:text-sp-text-secondary">
                      {t("settings.remoteCompute.wsl2.diagnosticCodeLabel")}
                    </summary>
                    <code className="mt-1 block font-mono text-xs break-all">
                      {rawDetail}
                    </code>
                  </details>
                )}
              </div>
            );
          })()}

          {/* Install Progress — mutating actions remain locked until active import settles */}
          {installing && (
            <div
              data-testid="wsl2-install-progress"
              className="rounded-lg border border-sp-line bg-sp-card p-3 space-y-2"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="inline-flex items-center gap-2 font-medium text-sp-text">
                  <Loader2 className="h-3.5 w-3.5 animate-spin text-sp-text-secondary shrink-0" />
                  <span>
                    {t(
                      `settings.remoteCompute.wsl2.stages.${currentInstallStage}` as
                        | "settings.remoteCompute.wsl2.stages.preflight"
                        | "settings.remoteCompute.wsl2.stages.verify_sha256"
                        | "settings.remoteCompute.wsl2.stages.import_rootfs"
                        | "settings.remoteCompute.wsl2.stages.harden_verify",
                    )}
                  </span>
                </span>
              </div>
              <div className="h-1.5 w-full overflow-hidden rounded-full bg-sp-surface">
                <div
                  className="h-full bg-sp-accent-fill transition-all duration-300"
                  style={{
                    width: `${Math.round(((installStageIdx + 1) / INSTALL_STAGE_ORDER.length) * 100)}%`,
                  }}
                />
              </div>
              <p
                data-testid="wsl2-install-waiting-notice"
                className="text-xs text-sp-text-muted leading-relaxed"
              >
                {t("settings.remoteCompute.wsl2.installInFlightWaitingNotice")}
              </p>
            </div>
          )}

          {/* Install Configuration & Actions */}
          {!installing && (
            <div className="space-y-2">
              <div className="space-y-1">
                <label
                  htmlFor="wsl2-install-dir"
                  className="block text-xs font-medium text-sp-text-secondary"
                >
                  {t("settings.remoteCompute.wsl2.installDirLabel")}
                </label>
                <div className="flex items-center gap-1.5">
                  <input
                    id="wsl2-install-dir"
                    data-testid="wsl2-install-dir-input"
                    type="text"
                    disabled={uninstalling}
                    value={installDir}
                    onChange={(e) => setInstallDir(e.target.value)}
                    placeholder="C:\EOStage\wsl2-isce3"
                    className="eo-settings-input h-7 flex-1 min-w-0 font-mono text-xs disabled:opacity-50"
                  />
                  <button
                    type="button"
                    data-testid="wsl2-browse-dir-btn"
                    aria-label={t("settings.remoteCompute.wsl2.browseInstallDirAria")}
                    title={t("settings.remoteCompute.wsl2.browseInstallDirAria")}
                    disabled={uninstalling}
                    onClick={() => {
                      void pickWsl2InstallDir().then((picked) => {
                        if (picked && isMountedRef.current) setInstallDir(picked);
                      });
                    }}
                    className="eo-settings-btn-secondary h-7 px-2 text-xs shrink-0 disabled:opacity-50"
                  >
                    <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                </div>
              </div>

              <button
                type="button"
                data-testid="wsl2-advanced-source-toggle"
                onClick={() => setShowAdvancedSource((prev) => !prev)}
                className="text-xs text-sp-text-muted hover:text-sp-text cursor-pointer"
              >
                {showAdvancedSource
                  ? t("settings.remoteCompute.wsl2.hideOfflineOptions")
                  : t("settings.remoteCompute.wsl2.showOfflineOptions")}
              </button>

              {showAdvancedSource && (
                <div className="space-y-2 rounded-lg border border-sp-line bg-sp-card p-2.5">
                  <div className="space-y-1">
                    <label
                      htmlFor="wsl2-offline-archive"
                      className="block text-xs text-sp-text-secondary"
                    >
                      {t("settings.remoteCompute.wsl2.offlineArchiveLabel")}
                    </label>
                    <div className="flex items-center gap-1.5">
                      <input
                        id="wsl2-offline-archive"
                        data-testid="wsl2-offline-archive-input"
                        type="text"
                        disabled={uninstalling}
                        value={offlineArchivePath}
                        onChange={(e) => setOfflineArchivePath(e.target.value)}
                        placeholder="C:\Downloads\eostage-isce3-rootfs.tar.zst"
                        className="eo-settings-input h-7 flex-1 min-w-0 font-mono text-xs disabled:opacity-50"
                      />
                      <button
                        type="button"
                        aria-label={t("settings.remoteCompute.wsl2.browseOfflineArchiveAria")}
                        title={t("settings.remoteCompute.wsl2.browseOfflineArchiveAria")}
                        disabled={uninstalling}
                        onClick={() => {
                          void pickWsl2OfflineArchive().then((picked) => {
                            if (picked && isMountedRef.current) setOfflineArchivePath(picked);
                          });
                        }}
                        className="eo-settings-btn-secondary h-7 px-2 text-xs shrink-0 disabled:opacity-50"
                      >
                        <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    </div>
                  </div>
                  <div className="space-y-1">
                    <label
                      htmlFor="wsl2-expected-sha256"
                      className="block text-xs text-sp-text-secondary"
                    >
                      {t("settings.remoteCompute.wsl2.expectedSha256Label")}
                    </label>
                    <input
                      id="wsl2-expected-sha256"
                      data-testid="wsl2-sha256-input"
                      type="text"
                      disabled={uninstalling}
                      value={expectedSha256}
                      onChange={(e) => setExpectedSha256(e.target.value)}
                      placeholder="64-hex SHA-256"
                      className="eo-settings-input h-7 w-full font-mono text-xs disabled:opacity-50"
                    />
                  </div>
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2 pt-1">
                <button
                  type="button"
                  data-testid="wsl2-install-btn"
                  disabled={!hostReadyForInstall || preflightLoading || uninstalling}
                  onClick={handleInstall}
                  className="eo-settings-btn-primary inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium disabled:opacity-50"
                >
                  <Download className="h-3.5 w-3.5" />
                  <span>
                    {distroInstalled
                      ? t("settings.remoteCompute.wsl2.reinstallBtn")
                      : t("settings.remoteCompute.wsl2.installBtn")}
                  </span>
                </button>

                {distroInstalled && !uninstallConfirmArmed && (
                  <button
                    type="button"
                    data-testid="wsl2-uninstall-btn"
                    disabled={uninstalling}
                    onClick={() => setUninstallConfirmArmed(true)}
                    className="eo-settings-btn-secondary inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs text-sp-danger-text disabled:opacity-50"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                    <span>{t("settings.remoteCompute.wsl2.uninstallBtn")}</span>
                  </button>
                )}
              </div>
            </div>
          )}

          {/* Two-step Uninstall Confirmation */}
          {uninstallConfirmArmed && !installing && (
            <div
              data-testid="wsl2-uninstall-confirm-panel"
              className="rounded-lg border border-sp-line bg-sp-warning-bg p-3 space-y-2"
            >
              <div className="flex items-start gap-2 text-xs text-sp-warning-text">
                <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" />
                <span>
                  {t("settings.remoteCompute.wsl2.uninstallConfirmPrompt", {
                    distro: report?.target_distro ?? DEFAULT_WSL2_DISTRO_NAME,
                  })}
                </span>
              </div>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  data-testid="wsl2-uninstall-confirm-btn"
                  disabled={uninstalling}
                  onClick={() => void handleConfirmUninstall()}
                  className="rounded-lg border border-sp-danger-text/40 bg-sp-danger-bg px-3 py-1 text-xs font-medium text-sp-danger-text hover:opacity-90 disabled:opacity-50"
                >
                  {uninstalling
                    ? t("settings.remoteCompute.wsl2.uninstallingBtn")
                    : t("settings.remoteCompute.wsl2.uninstallConfirmBtn")}
                </button>
                <button
                  type="button"
                  data-testid="wsl2-uninstall-cancel-btn"
                  disabled={uninstalling}
                  onClick={() => setUninstallConfirmArmed(false)}
                  className="eo-settings-btn-secondary rounded-lg px-3 py-1 text-xs"
                >
                  {t("settings.remoteCompute.cancelBtn")}
                </button>
              </div>
            </div>
          )}
        </div>
      )}
    </section>
  );
};
