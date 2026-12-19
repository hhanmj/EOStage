import type { Locale } from "@/i18n/types";
import type { SimpleStorage } from "./shellRoutes";

export interface AppUpdateCheckResultView {
  current_version: string;
  latest_version: string | null;
  has_update: boolean;
  release_url: string | null;
  release_notes: string | null;
  published_at?: string | null;
  installer_asset_name?: string | null;
  installer_download_url?: string | null;
  installer_sha256?: string | null;
  installer_size_bytes?: number | null;
  install_strategy?: string | null;
  checked_at: string;
  status: string;
  message_zh: string;
}

export type CoordinatedUpdateCheckOutcome =
  | { stale: true }
  | { stale: false; result: AppUpdateCheckResultView | null };

export function isCoordinatedUpdateOutcome(
  value: unknown
): value is CoordinatedUpdateCheckOutcome {
  return (
    Boolean(value) &&
    typeof value === "object" &&
    "stale" in (value as Record<string, unknown>) &&
    typeof (value as Record<string, unknown>).stale === "boolean"
  );
}

export interface AppUpdateInstallRequest {
  version: string;
  asset_name?: string;
  expected_sha256?: string;
  launch_after_download?: boolean;
}

export interface AppUpdateInstallResult {
  downloaded_path: string;
  sha256: string;
  size_bytes: number;
  launched: boolean;
  should_exit?: boolean;
  install_strategy: string;
  message_zh: string;
}

export interface ParsedChangelogSection {
  title: string;
  items: string[];
}

export const UPDATE_SKIPPED_VERSION_STORAGE_KEY = "eostage.update.skippedVersion.v1";
export const UPDATE_AUTO_CHECK_STORAGE_KEY = "eostage.update.autoCheck.v1";
export const UPDATE_AUTO_INSTALL_STORAGE_KEY = "eostage.update.autoDownloadInstall.v1";
export const UPDATE_LAST_CHECK_AT_STORAGE_KEY = "eostage.update.lastCheckAt.v1";
export const UPDATE_LAST_AUTO_TRIGGERED_VERSION_STORAGE_KEY =
  "eostage.update.lastAutoTriggeredVersion.v1";
export const UPDATE_SEEN_NOTIFICATION_VERSION_STORAGE_KEY =
  "eostage.update.seenNotificationVersion.v1";
export const UPDATE_CHECK_COOLDOWN_MS = 6 * 60 * 60 * 1000;
export const UPDATE_CHECK_STARTUP_DELAY_MS = 2500;
export const UPDATE_CHECK_ERROR_BACKOFF_BASE_MS = 5 * 60 * 1000;
export const UPDATE_CHECK_ERROR_BACKOFF_MAX_MS = 60 * 60 * 1000;
export const AUTO_UPDATE_PREF_EVENT = "eostage:auto-update-pref-changed";

function getDefaultStorage(): SimpleStorage | null {
  try {
    return typeof window !== "undefined" && window.localStorage ? window.localStorage : null;
  } catch {
    return null;
  }
}

export function normalizeVersionTag(raw: string | null | undefined): string {
  return (raw ?? "").trim().replace(/^[vV]/, "");
}

export function formatVersionDisplay(raw: string | null | undefined): string {
  const clean = normalizeVersionTag(raw);
  return clean ? `v${clean}` : "";
}

export function readSkippedUpdateVersion(storage?: SimpleStorage | null): string | null {
  const s = storage ?? getDefaultStorage();
  if (!s) return null;
  try {
    const val = s.getItem(UPDATE_SKIPPED_VERSION_STORAGE_KEY);
    const clean = normalizeVersionTag(val);
    return clean || null;
  } catch {
    return null;
  }
}

export function writeSkippedUpdateVersion(
  version: string | null,
  storage?: SimpleStorage | null
): void {
  const s = storage ?? getDefaultStorage();
  if (!s) return;
  try {
    const clean = normalizeVersionTag(version);
    if (!clean) {
      s.setItem(UPDATE_SKIPPED_VERSION_STORAGE_KEY, "");
    } else {
      s.setItem(UPDATE_SKIPPED_VERSION_STORAGE_KEY, clean);
    }
  } catch {
    // ignore storage failures
  }
}

export function isVersionSkipped(
  candidateVersion: string | null | undefined,
  skippedVersion: string | null | undefined
): boolean {
  const a = normalizeVersionTag(candidateVersion);
  const b = normalizeVersionTag(skippedVersion);
  return Boolean(a && b && a === b);
}

export function readAutoCheckEnabled(storage?: SimpleStorage | null): boolean {
  const s = storage ?? getDefaultStorage();
  if (!s) return true;
  try {
    const val = s.getItem(UPDATE_AUTO_CHECK_STORAGE_KEY);
    if (val === null || val === "") return true;
    return val !== "0" && val !== "false";
  } catch {
    return true;
  }
}

export function writeAutoCheckEnabled(
  enabled: boolean,
  storage?: SimpleStorage | null
): void {
  const s = storage ?? getDefaultStorage();
  if (!s) return;
  try {
    s.setItem(UPDATE_AUTO_CHECK_STORAGE_KEY, enabled ? "1" : "0");
    if (!storage) {
      notifyAutoUpdatePreferenceChanged();
    }
  } catch {
    // ignore storage failures
  }
}

export function readAutoUpdateEnabled(storage?: SimpleStorage | null): boolean {
  const s = storage ?? getDefaultStorage();
  if (!s) return false;
  try {
    return s.getItem(UPDATE_AUTO_INSTALL_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

export function readSeenUpdateNotificationVersion(storage?: SimpleStorage | null): string | null {
  const s = storage ?? getDefaultStorage();
  if (!s) return null;
  try {
    const clean = normalizeVersionTag(s.getItem(UPDATE_SEEN_NOTIFICATION_VERSION_STORAGE_KEY));
    return clean || null;
  } catch {
    return null;
  }
}

export function writeSeenUpdateNotificationVersion(
  version: string | null,
  storage?: SimpleStorage | null
): void {
  const s = storage ?? getDefaultStorage();
  if (!s) return;
  try {
    const clean = normalizeVersionTag(version);
    s.setItem(UPDATE_SEEN_NOTIFICATION_VERSION_STORAGE_KEY, clean);
  } catch {
    // ignore storage failures
  }
}

export function shouldRecordUpdateCheckCooldown(status: string | null | undefined): boolean {
  return status === "update_available" || status === "up_to_date";
}

export function shouldRunPeriodicUpdateCheck(
  nowMs: number,
  lastCheckAtMs: number,
  cooldownMs: number = UPDATE_CHECK_COOLDOWN_MS
): boolean {
  return lastCheckAtMs <= 0 || nowMs - lastCheckAtMs >= cooldownMs;
}

export function computeNextUpdateCheckDelayMs(
  nowMs: number,
  lastSuccessfulCheckAtMs: number,
  consecutiveFailures: number = 0,
  minDelayMs: number = UPDATE_CHECK_STARTUP_DELAY_MS,
  cooldownMs: number = UPDATE_CHECK_COOLDOWN_MS
): number {
  if (lastSuccessfulCheckAtMs > 0 && nowMs - lastSuccessfulCheckAtMs < cooldownMs) {
    return Math.max(minDelayMs, lastSuccessfulCheckAtMs + cooldownMs - nowMs);
  }
  if (consecutiveFailures > 0) {
    const exponent = Math.min(consecutiveFailures - 1, 6);
    const backoff = Math.min(
      UPDATE_CHECK_ERROR_BACKOFF_MAX_MS,
      UPDATE_CHECK_ERROR_BACKOFF_BASE_MS * 2 ** exponent
    );
    return Math.max(minDelayMs, backoff);
  }
  return minDelayMs;
}

export function notifyAutoUpdatePreferenceChanged(): void {
  if (typeof window !== "undefined") {
    const EventCtor =
      typeof window.CustomEvent === "function" ? window.CustomEvent : CustomEvent;
    window.dispatchEvent(new EventCtor(AUTO_UPDATE_PREF_EVENT));
  }
}

export function subscribeAutoUpdatePreferenceChanged(listener: () => void): () => void {
  if (typeof window === "undefined") {
    return () => {};
  }
  window.addEventListener(AUTO_UPDATE_PREF_EVENT, listener);
  return () => window.removeEventListener(AUTO_UPDATE_PREF_EVENT, listener);
}

export function writeAutoUpdateEnabled(
  enabled: boolean,
  storage?: SimpleStorage | null
): void {
  const s = storage ?? getDefaultStorage();
  if (!s) return;
  try {
    s.setItem(UPDATE_AUTO_INSTALL_STORAGE_KEY, enabled ? "1" : "0");
    if (!storage) {
      notifyAutoUpdatePreferenceChanged();
    }
  } catch {
    // ignore storage failures
  }
}

export function readLastAutoTriggeredVersion(storage?: SimpleStorage | null): string | null {
  const s = storage ?? getDefaultStorage();
  if (!s) return null;
  try {
    const clean = normalizeVersionTag(s.getItem(UPDATE_LAST_AUTO_TRIGGERED_VERSION_STORAGE_KEY));
    return clean || null;
  } catch {
    return null;
  }
}

export function writeLastAutoTriggeredVersion(
  version: string | null,
  storage?: SimpleStorage | null
): void {
  const s = storage ?? getDefaultStorage();
  if (!s) return;
  try {
    const clean = normalizeVersionTag(version);
    s.setItem(UPDATE_LAST_AUTO_TRIGGERED_VERSION_STORAGE_KEY, clean);
  } catch {
    // ignore storage failures
  }
}

export function readLastUpdateCheckAt(storage?: SimpleStorage | null): number {
  const s = storage ?? getDefaultStorage();
  if (!s) return 0;
  try {
    const raw = s.getItem(UPDATE_LAST_CHECK_AT_STORAGE_KEY);
    const num = Number(raw);
    return Number.isFinite(num) && num > 0 ? num : 0;
  } catch {
    return 0;
  }
}

export function writeLastUpdateCheckAt(
  timestampMs: number,
  storage?: SimpleStorage | null
): void {
  const s = storage ?? getDefaultStorage();
  if (!s) return;
  try {
    s.setItem(UPDATE_LAST_CHECK_AT_STORAGE_KEY, String(Math.floor(timestampMs)));
  } catch {
    // ignore storage failures
  }
}

export function formatReleaseDate(
  isoOrDate: string | null | undefined,
  locale: Locale
): string {
  const raw = (isoOrDate ?? "").trim();
  if (!raw) return "";
  const dt = new Date(raw);
  if (Number.isNaN(dt.getTime())) {
    return raw.slice(0, 10);
  }
  try {
    const intlLocale = locale === "en" ? "en-US" : locale === "ja" ? "ja-JP" : "zh-CN";
    return new Intl.DateTimeFormat(intlLocale, {
      year: "numeric",
      month: locale === "en" ? "short" : "long",
      day: "numeric",
      timeZone: "UTC",
    }).format(dt);
  } catch {
    return dt.toISOString().slice(0, 10);
  }
}

export function parseReleaseChangelogSections(
  releaseNotes: string | null | undefined,
  fallbackSectionTitle: string,
  emptyFallbackItem?: string
): ParsedChangelogSection[] {
  const text = (releaseNotes ?? "").trim();
  if (!text) {
    return emptyFallbackItem
      ? [{ title: fallbackSectionTitle, items: [emptyFallbackItem] }]
      : [];
  }

  const sections: ParsedChangelogSection[] = [];
  let current: ParsedChangelogSection | null = null;

  for (const rawLine of text.split(/\r?\n/)) {
    const trimmed = rawLine.trim();
    if (!trimmed) continue;

    const headingMatch = /^#{1,4}\s+(.+)$/.exec(trimmed);
    if (headingMatch) {
      const title = headingMatch[1].replace(/[*`]/g, "").trim();
      if (title) {
        current = { title, items: [] };
        sections.push(current);
      }
      continue;
    }

    const bulletMatch = /^(?:[-*•+]|\d+[.)])\s+(.+)$/.exec(trimmed);
    const content = (bulletMatch ? bulletMatch[1] : trimmed).trim();
    if (!content) continue;
    // Skip checksum table lines in changelog popover
    if (/^[0-9a-f]{64}\b/i.test(content) || /^\|[-\s|:]+\|$/.test(content)) {
      continue;
    }

    if (!current) {
      current = { title: fallbackSectionTitle, items: [] };
      sections.push(current);
    }
    if (current.items.length < 16) {
      current.items.push(content);
    }
  }

  return sections.filter((s) => s.items.length > 0);
}

export function canInstallInApp(update: AppUpdateCheckResultView | null | undefined): boolean {
  if (!update) return false;
  const strategy = (update.install_strategy ?? "").trim();
  return (
    (strategy === "macos_installer" || strategy === "windows_installer") &&
    Boolean(update.latest_version?.trim()) &&
    Boolean(update.installer_asset_name?.trim()) &&
    Boolean(update.installer_download_url?.trim()) &&
    Boolean(update.installer_sha256?.trim())
  );
}

export type AppUpdateInstallMessageKey =
  | "shell.appUpdate.downloadedFallback"
  | "shell.appUpdate.launchedMacosDmg"
  | "shell.appUpdate.launchedWindowsExit"
  | "shell.appUpdate.launchedSuccess";

export function resolveInstallSuccessMessage(
  res: Pick<AppUpdateInstallResult, "launched" | "install_strategy" | "should_exit">,
  translateFn: (key: AppUpdateInstallMessageKey) => string
): string {
  if (!res.launched) {
    return translateFn("shell.appUpdate.downloadedFallback");
  }
  if (res.install_strategy === "macos_installer") {
    return translateFn("shell.appUpdate.launchedMacosDmg");
  }
  if (res.should_exit || res.install_strategy === "windows_installer") {
    return translateFn("shell.appUpdate.launchedWindowsExit");
  }
  return translateFn("shell.appUpdate.launchedSuccess");
}
