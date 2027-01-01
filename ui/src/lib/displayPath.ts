/**
 * Display-only path formatting helpers.
 *
 * Never pass the output of these functions back to IPC commands, persistence,
 * or filesystem APIs — they exist strictly to keep UI labels readable.
 */

export interface PlatformProbeEnv {
  userAgentDataPlatform?: string | null;
  platform?: string | null;
  userAgent?: string | null;
}

/**
 * Strip Windows verbatim path prefixes (`\\?\` and `\\?\UNC\`) for UI display.
 * Leaves normal POSIX, Windows drive, UNC, and non-matching paths untouched.
 */
export function stripWindowsVerbatimPrefix(raw: string): string {
  if (!raw) return "";
  if (/^\\\\\?\\UNC\\/i.test(raw)) {
    return `\\\\${raw.slice(8)}`;
  }
  if (/^\\\\\?\\[A-Za-z]:[\\/]/.test(raw)) {
    return raw.slice(4);
  }
  return raw;
}

/**
 * Format a runtime/component `install_root` for display.
 * Maps `"."` and `""` (or whitespace-only) to the localized bundled label;
 * otherwise strips any Windows verbatim prefix.
 */
export function formatInstallPathForDisplay(
  raw: string | null | undefined,
  bundledLabel: string,
): string {
  const value = typeof raw === "string" ? raw : "";
  const trimmed = value.trim();
  if (trimmed === "" || trimmed === ".") {
    return bundledLabel;
  }
  return stripWindowsVerbatimPrefix(trimmed);
}

/**
 * Detect whether the current runtime/WebView is running on Windows.
 */
export function detectIsWindowsPlatform(env?: PlatformProbeEnv): boolean {
  let uaDataPlatform = env?.userAgentDataPlatform;
  let platform = env?.platform;
  let userAgent = env?.userAgent;

  if (!env && typeof navigator !== "undefined") {
    const navWithUaData = navigator as Navigator & {
      userAgentData?: { platform?: string };
    };
    uaDataPlatform = navWithUaData.userAgentData?.platform ?? "";
    platform = navigator.platform ?? "";
    userAgent = navigator.userAgent ?? "";
  }

  const normUaData = (uaDataPlatform ?? "").trim();
  if (normUaData) {
    return /\bwindows\b/i.test(normUaData);
  }
  const normPlatform = (platform ?? "").trim();
  if (normPlatform) {
    return /^win(?:dows|32|64|ce)/i.test(normPlatform);
  }
  const normUa = (userAgent ?? "").trim();
  if (normUa) {
    return /windows nt|win64|win32|wow64/i.test(normUa);
  }
  return false;
}
