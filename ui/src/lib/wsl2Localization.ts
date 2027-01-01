/**
 * Localization helpers for LocalWSL2 status enums, sandbox enforcement modes,
 * warning tokens, and WSL2_* blocker/error codes.
 *
 * Keeps raw uppercase backend codes and snake_case tokens out of primary
 * user-facing text while preserving raw diagnostics for tooltip/details display.
 */

export const WSL2_DISTRO_STATE_KEYS = [
  "running",
  "stopped",
  "installing",
  "converting",
  "uninstalling",
  "not_installed",
  "unavailable",
  "available",
  "ready",
  "installed",
  "degraded",
  "unsupported",
  "unknown",
] as const;

export type Wsl2DistroStateKey = (typeof WSL2_DISTRO_STATE_KEYS)[number];

export const WSL2_SANDBOX_STATE_KEYS = [
  "bwrap_ro_zone_r",
  "bwrap_ro_enforced",
  "wsl2_unconfined_warning",
  "unavailable",
] as const;

export type Wsl2SandboxStateKey = (typeof WSL2_SANDBOX_STATE_KEYS)[number];

export const WSL2_LOCALIZED_BLOCKER_CODES = [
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
  "WSL2_INVALID_DISTRO_NAME",
  "WSL2_TRANSPORT_INIT",
  "WSL2_INVALID_INSTALL_DIR",
  "WSL2_INVALID_RUN_ID",
  "LOCAL_WSL2_REQUIRES_WSL2_RUNNER",
] as const;

export type Wsl2LocalizedBlockerCode = (typeof WSL2_LOCALIZED_BLOCKER_CODES)[number];

const DISTRO_STATE_SET: ReadonlySet<string> = new Set(WSL2_DISTRO_STATE_KEYS);
const SANDBOX_STATE_SET: ReadonlySet<string> = new Set(WSL2_SANDBOX_STATE_KEYS);
const BLOCKER_CODE_SET: ReadonlySet<string> = new Set(WSL2_LOCALIZED_BLOCKER_CODES);

type TranslateFn = (key: string, params?: Record<string, string | number>) => string;

export function extractAnyWsl2Code(text: string): string | null {
  const match = text.match(/\b((?:LOCAL_)?WSL2_[A-Z0-9_]+)\b/);
  return match ? match[1] : null;
}

export function formatWsl2DistroStateLabel(
  rawState: string | null | undefined,
  t: TranslateFn,
): string {
  const normalized = (rawState ?? "").trim().toLowerCase();
  if (normalized && DISTRO_STATE_SET.has(normalized)) {
    return t(`settings.remoteCompute.wsl2.distroStates.${normalized}`);
  }
  return t("settings.remoteCompute.wsl2.distroStates.unknown");
}

export function formatWsl2SandboxStateLabel(
  rawState: string | null | undefined,
  t: TranslateFn,
): string {
  const normalized = (rawState ?? "").trim().toLowerCase();
  if (normalized && SANDBOX_STATE_SET.has(normalized)) {
    return t(`settings.remoteCompute.wsl2.sandboxStates.${normalized}`);
  }
  return t("settings.remoteCompute.wsl2.sandboxStates.unavailable");
}

export interface LocalizedWsl2Diagnostic {
  code: string | null;
  message: string;
  raw: string;
}

export function formatWsl2BlockerMessage(
  rawBlocker: string,
  t: TranslateFn,
  distroName = "EOStage-ISCE3",
): LocalizedWsl2Diagnostic {
  const raw = rawBlocker.trim();
  const code = extractAnyWsl2Code(raw);
  if (code && BLOCKER_CODE_SET.has(code)) {
    return {
      code,
      message: t(`settings.remoteCompute.wsl2.blockers.${code}`, { distro: distroName }),
      raw,
    };
  }
  if (code) {
    return {
      code,
      message: t("settings.remoteCompute.wsl2.blockers.GENERIC", { distro: distroName }),
      raw,
    };
  }
  return {
    code: null,
    message: raw || t("settings.remoteCompute.wsl2.blockers.GENERIC", { distro: distroName }),
    raw,
  };
}

export function isWsl2DiagnosticCode(code: string | null | undefined): boolean {
  return Boolean(code && /^(?:LOCAL_)?WSL2_/.test(code.trim()));
}

export function formatWsl2WarningMessage(
  rawWarning: string,
  t: TranslateFn,
  distroName = "EOStage-ISCE3",
): LocalizedWsl2Diagnostic {
  const raw = rawWarning.trim();
  const lower = raw.toLowerCase();
  if (lower.includes("wsl2_unconfined_warning")) {
    return {
      code: "wsl2_unconfined_warning",
      message: t("settings.remoteCompute.wsl2.warnings.wsl2_unconfined_warning"),
      raw,
    };
  }
  if (/gpu\s*passthrough|falling\s+back\s+to\s+cpu/i.test(raw)) {
    return {
      code: "gpu_fallback_cpu",
      message: t("settings.remoteCompute.wsl2.warnings.gpuFallbackCpu"),
      raw,
    };
  }
  if (/wsl\s+default\s+version\s+is\s+1/i.test(raw)) {
    return {
      code: "wsl_default_version_1",
      message: t("settings.remoteCompute.wsl2.warnings.wslDefaultVersion1"),
      raw,
    };
  }
  const code = extractAnyWsl2Code(raw);
  if (code) {
    return formatWsl2BlockerMessage(raw, t, distroName);
  }
  return {
    code: null,
    message: raw,
    raw,
  };
}
