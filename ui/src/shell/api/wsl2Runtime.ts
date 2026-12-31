/**
 * Typed Tauri IPC wrappers for the Dockerless Local WSL2 ISCE3 runtime
 * (`wsl2_preflight`, `wsl2_install_rootfs`, `wsl2_uninstall_rootfs`,
 * `wsl2_cancel_run`).
 */

export const DEFAULT_WSL2_DISTRO_NAME = "EOStage-ISCE3" as const;
export const DEFAULT_WSL2_PROFILE_ID = "local-wsl2-eostage-isce3" as const;
export const DEFAULT_WSL2_PROFILE_DISPLAY_NAME = "Local WSL2 (EOStage-ISCE3)" as const;
export const DEFAULT_WSL2_TARGET_ID = "local_wsl2:EOStage-ISCE3" as const;
export const DEFAULT_WSL2_WORK_ROOT_POSIX = "/var/eostage" as const;
export const DEFAULT_WSL2_CONDA_ENV_DIR = "/opt/eostage-env" as const;
export const DEFAULT_WSL2_SLURM_PARTITION_SENTINEL = "wsl2-local" as const;
export const MIN_WSL2_KERNEL_VERSION = "5.15.0" as const;
export const MIN_WSL2_KERNEL_SEMVER: readonly [number, number, number] = [5, 15, 0];

export type Wsl2DistroState =
  | "running"
  | "stopped"
  | "installing"
  | "converting"
  | "uninstalling"
  | "not_installed"
  | "unknown";

export type Wsl2SandboxEnforcement =
  | "bwrap_ro_zone_r"
  | "wsl2_unconfined_warning"
  | "unavailable"
  | (string & {});

export interface Wsl2DistroInfo {
  name: string;
  state: Wsl2DistroState;
  version: number;
  is_default: boolean;
}

export interface Wsl2HostStatus {
  default_distribution?: string | null;
  default_version?: number | null;
  wsl_version?: string | null;
  kernel_version?: string | null;
  kernel_semver?: [number, number, number] | null;
  virtualization_disabled: boolean;
}

export interface Wsl2PreflightReport {
  available: boolean;
  host_supported: boolean;
  target_distro: string;
  distro_state: Wsl2DistroState;
  distro_version?: number | null;
  host_status?: Wsl2HostStatus | null;
  installed_distros: Wsl2DistroInfo[];
  supports_gpu: boolean;
  supports_dockerless_linux: boolean;
  blockers: string[];
  warnings: string[];
}

export interface Wsl2BootstrapPreflightReport {
  available: boolean;
  host_supported: boolean;
  target_distro: string;
  distro_state: Wsl2DistroState;
  distro_version?: number | null;
  sandbox_enforcement: Wsl2SandboxEnforcement;
  bwrap_ro_verified: boolean;
  wsl_conf_hardened: boolean;
  ext4_free_gb?: number | null;
  gpu_available: boolean;
  gpu_model?: string | null;
  detected_packages: Record<string, string>;
  host_report: Wsl2PreflightReport;
  blockers: string[];
  warnings: string[];
}

export interface Wsl2PreflightRequest {
  distro_name?: string;
  allow_unconfined_fallback?: boolean;
}

export interface Wsl2InstallRequest {
  install_dir: string;
  offline_archive_path?: string;
  download_url?: string;
  expected_sha256?: string;
  expected_uncompressed_tar_sha256?: string;
  reinstall?: boolean;
}

export interface Wsl2InstallReceipt {
  distro_name: string;
  install_dir: string;
  rootfs_version: string;
  verified_sha256: string;
  archive_bytes: number;
  offline_import: boolean;
  reinstalled: boolean;
  wsl_conf_hardened: boolean;
  detected_packages: Record<string, string>;
}

export interface Wsl2UninstallRequest {
  distro_name?: string;
  install_dir?: string;
}

export interface Wsl2UninstallReceipt {
  distro_name: string;
  terminated: boolean;
  unregistered: boolean;
  install_dir_removed: boolean;
}

export interface Wsl2CancelRequest {
  run_id: string;
  distro_name?: string;
  pgid?: number;
  zone_w_run_dir?: string;
}

export interface Wsl2CancelReceipt {
  run_id: string;
  distro_name: string;
  pgid?: number | null;
  sigterm_sent: boolean;
  sigkill_sent: boolean;
  distro_terminated: boolean;
  already_exited: boolean;
  elapsed_ms: number;
}

export const KNOWN_WSL2_ERROR_CODES: ReadonlySet<string> = new Set([
  "WSL2_REQUIRES_WINDOWS_HOST",
  "WSL2_NOT_ENABLED",
  "WSL2_VERSION_1_UNSUPPORTED",
  "WSL2_KERNEL_TOO_OLD",
  "WSL2_DISTRO_NOT_INSTALLED",
  "WSL2_ROOTFS_SHA256_MISMATCH",
  "WSL2_ROOTFS_SHA256_UNPINNED",
  "WSL2_UNTRUSTED_ORIGIN",
  "WSL2_DISTRO_ALREADY_EXISTS",
  "WSL2_INSUFFICIENT_DISK_SPACE",
  "WSL2_UNINSTALL_FORBIDDEN_DISTRO",
  "WSL2_UNINSTALL_DIR_UNVERIFIED",
  "WSL2_INTEROP_NOT_HARDENED",
  "WSL2_EXT4_LOW_DISK",
  "WSL2_SANDBOX_UNAVAILABLE",
  "WSL2_CANCELLED",
  "WSL2_TIMEOUT",
  "WSL2_DOWNLOAD_FAILED",
  "WSL2_POST_IMPORT_VERIFY_FAILED",
  "WSL2_PACKAGE_MISSING",
  "WSL2_INVALID_CONTRACT",
  "WSL2_INVALID_REQUEST",
  "WSL2_SECURITY_REJECTED",
  "WSL2_ARCHIVE_TOO_LARGE",
  "WSL2_COMMAND_FAILED",
  "WSL2_IO_ERROR",
  "WSL2_TASK_JOIN",
]);

export interface ParsedWsl2Error {
  code: string | null;
  message: string;
}

export function extractWsl2BlockerCode(text: string): string | null {
  const match = text.match(/\b(WSL2_[A-Z0-9_]+)\b/);
  return match ? match[1] : null;
}

export function extractWsl2Error(err: unknown): ParsedWsl2Error {
  if (err && typeof err === "object" && !(err instanceof Error)) {
    const rec = err as Record<string, unknown>;
    const rawCode =
      typeof rec.code === "string" && rec.code.trim().length > 0
        ? rec.code.trim()
        : null;
    const rawMsg =
      (typeof rec.context === "string" && rec.context.trim()) ||
      (typeof rec.message === "string" && rec.message.trim()) ||
      null;
    const code = rawCode ?? (rawMsg ? extractWsl2BlockerCode(rawMsg) : null);
    if (code || rawMsg) {
      const message =
        code && rawMsg
          ? rawMsg.includes(code)
            ? rawMsg
            : `${code}: ${rawMsg}`
          : (rawMsg ?? code ?? "Unknown WSL2 error");
      return { code, message };
    }
  }
  if (err instanceof Error) {
    const raw = err.message.trim();
    if (raw.startsWith("{") && raw.endsWith("}")) {
      try {
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed === "object") {
          return extractWsl2Error(parsed);
        }
      } catch {
        // Fall through to plain message.
      }
    }
    return {
      code: extractWsl2BlockerCode(raw),
      message: raw || err.name || "Unknown WSL2 error",
    };
  }
  if (typeof err === "string") {
    const raw = err.trim();
    if (raw.startsWith("{") && raw.endsWith("}")) {
      try {
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed === "object") {
          return extractWsl2Error(parsed);
        }
      } catch {
        // Fall through to plain string.
      }
    }
    return {
      code: extractWsl2BlockerCode(raw),
      message: raw || "Unknown WSL2 error",
    };
  }
  return { code: null, message: String(err ?? "Unknown WSL2 error") };
}

export function hasWsl2KernelAtLeast(
  semver?: readonly [number, number, number] | null,
  minSemver: readonly [number, number, number] = MIN_WSL2_KERNEL_SEMVER,
): boolean | null {
  if (!semver || semver.length !== 3) return null;
  for (let i = 0; i < 3; i += 1) {
    if (semver[i] > minSemver[i]) return true;
    if (semver[i] < minSemver[i]) return false;
  }
  return true;
}

let platformOverrideForTests: boolean | null = null;

export function setWsl2PlatformOverrideForTests(isWindows: boolean | null): void {
  platformOverrideForTests = isWindows;
}

export function detectIsWindowsPlatform(): boolean {
  if (platformOverrideForTests !== null) {
    return platformOverrideForTests;
  }
  if (typeof navigator !== "undefined") {
    const nav = navigator as Navigator & {
      userAgentData?: { platform?: string };
    };
    const uaPlatform = nav.userAgentData?.platform ?? nav.platform ?? "";
    if (/win/i.test(uaPlatform)) return true;
    if (/mac|linux|darwin|x11/i.test(uaPlatform)) return false;
    if (/windows/i.test(nav.userAgent ?? "")) return true;
    return false;
  }
  const nodeProc = (globalThis as unknown as { process?: { platform?: string } }).process;
  if (nodeProc && typeof nodeProc.platform === "string") {
    return nodeProc.platform === "win32";
  }
  return false;
}

export interface Wsl2RuntimeTestAdapter {
  preflight?: (request?: Wsl2PreflightRequest) => Promise<Wsl2BootstrapPreflightReport>;
  install?: (request: Wsl2InstallRequest) => Promise<Wsl2InstallReceipt>;
  uninstall?: (request?: Wsl2UninstallRequest) => Promise<Wsl2UninstallReceipt>;
  cancelRun?: (request: Wsl2CancelRequest) => Promise<Wsl2CancelReceipt>;
  pickInstallDir?: () => Promise<string | null>;
  pickOfflineArchive?: () => Promise<string | null>;
}

let wsl2TestAdapter: Wsl2RuntimeTestAdapter | null = null;

export function setWsl2RuntimeTestAdapterForTests(
  adapter: Wsl2RuntimeTestAdapter | null,
): void {
  wsl2TestAdapter = adapter;
}

export function hasWsl2RuntimeTestAdapterForTests(): boolean {
  return wsl2TestAdapter !== null;
}

async function invokeTauri<T>(
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(command, args);
}

export async function preflightWsl2Runtime(
  request?: Wsl2PreflightRequest,
): Promise<Wsl2BootstrapPreflightReport> {
  if (wsl2TestAdapter?.preflight) {
    return wsl2TestAdapter.preflight(request);
  }
  return invokeTauri<Wsl2BootstrapPreflightReport>("wsl2_preflight", {
    request: request ?? {},
  });
}

export async function installWsl2Rootfs(
  request: Wsl2InstallRequest,
): Promise<Wsl2InstallReceipt> {
  const installDir = request.install_dir.trim();
  if (!installDir) {
    throw new Error("WSL2_INVALID_INSTALL_DIR: install_dir must be non-empty.");
  }
  const normalized: Wsl2InstallRequest = {
    ...request,
    install_dir: installDir,
  };
  if (wsl2TestAdapter?.install) {
    return wsl2TestAdapter.install(normalized);
  }
  return invokeTauri<Wsl2InstallReceipt>("wsl2_install_rootfs", {
    request: normalized,
  });
}

export async function uninstallWsl2Rootfs(
  request?: Wsl2UninstallRequest,
): Promise<Wsl2UninstallReceipt> {
  if (wsl2TestAdapter?.uninstall) {
    return wsl2TestAdapter.uninstall(request);
  }
  return invokeTauri<Wsl2UninstallReceipt>("wsl2_uninstall_rootfs", {
    request: request ?? {},
  });
}

export async function cancelWsl2Run(
  request: Wsl2CancelRequest,
): Promise<Wsl2CancelReceipt> {
  const runId = request.run_id.trim();
  if (!runId) {
    throw new Error("WSL2_INVALID_RUN_ID: run_id must be non-empty.");
  }
  const normalized: Wsl2CancelRequest = {
    ...request,
    run_id: runId,
  };
  if (wsl2TestAdapter?.cancelRun) {
    return wsl2TestAdapter.cancelRun(normalized);
  }
  return invokeTauri<Wsl2CancelReceipt>("wsl2_cancel_run", {
    request: normalized,
  });
}

export async function pickWsl2InstallDir(): Promise<string | null> {
  if (wsl2TestAdapter?.pickInstallDir) {
    return wsl2TestAdapter.pickInstallDir();
  }
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({ multiple: false, directory: true });
    return typeof picked === "string" && picked.trim() ? picked.trim() : null;
  } catch {
    return null;
  }
}

export async function pickWsl2OfflineArchive(): Promise<string | null> {
  if (wsl2TestAdapter?.pickOfflineArchive) {
    return wsl2TestAdapter.pickOfflineArchive();
  }
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({
      multiple: false,
      directory: false,
      filters: [{ name: "WSL2 Rootfs Archive", extensions: ["zst", "tar", "gz", "tgz"] }],
    });
    return typeof picked === "string" && picked.trim() ? picked.trim() : null;
  } catch {
    return null;
  }
}
