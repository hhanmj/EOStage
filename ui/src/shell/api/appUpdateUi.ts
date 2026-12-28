import type { Locale } from "@/i18n/types";
import type { SimpleStorage } from "./shellRoutes";

export interface AppUpdateCheckResultView {
  current_version: string;
  latest_version: string | null;
  has_update: boolean;
  release_url: string | null;
  github_release_url?: string | null;
  gitcode_release_url?: string | null;
  release_notes: string | null;
  published_at?: string | null;
  installer_asset_name?: string | null;
  installer_download_url?: string | null;
  github_download_url?: string | null;
  gitcode_download_url?: string | null;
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
  attempt_id?: string;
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

export type AppUpdateDownloadPhase = "connecting" | "downloading" | "verifying" | "installing";

export type AppUpdateMirror = "gitcode" | "github";

export interface AppUpdateDownloadProgress {
  version: string;
  attempt_id?: string | null;
  sequence?: number;
  phase: AppUpdateDownloadPhase;
  mirror?: AppUpdateMirror | string | null;
  downloaded_bytes: number;
  total_bytes?: number | null;
  bytes_per_second?: number | null;
  speed_bytes_per_sec?: number | null;
  switching_from?: AppUpdateMirror | string | null;
  switch_reason?: string | null;
}

export function shouldAcceptUpdateProgressEvent(
  incoming: AppUpdateDownloadProgress | null | undefined,
  lastAcceptedSeq: number,
  activeVersion: string | null | undefined,
  activeAttemptId?: string | null
): boolean {
  if (!incoming || !activeVersion) return false;
  if (normalizeVersionTag(incoming.version) !== normalizeVersionTag(activeVersion)) {
    return false;
  }
  if (activeAttemptId && incoming.attempt_id && incoming.attempt_id !== activeAttemptId) {
    return false;
  }
  if (typeof incoming.sequence === "number" && incoming.sequence > 0 && incoming.sequence <= lastAcceptedSeq) {
    return false;
  }
  return true;
}

export function mergeUpdateProgressEvent(
  previous: AppUpdateDownloadProgress | null | undefined,
  incoming: AppUpdateDownloadProgress
): AppUpdateDownloadProgress {
  if (incoming.switching_from) {
    return incoming;
  }
  if (
    previous?.switching_from &&
    previous.mirror &&
    incoming.mirror === previous.mirror &&
    incoming.phase !== "installing"
  ) {
    return {
      ...incoming,
      switching_from: previous.switching_from,
      switch_reason: previous.switch_reason ?? incoming.switch_reason ?? null,
    };
  }
  return incoming;
}

export interface AppUpdateCancelResult {
  cancelled: boolean;
  version: string | null;
  attempt_id?: string | null;
}

let updateAttemptCounter = 0;

export function createUpdateAttemptId(): string {
  updateAttemptCounter += 1;
  return `upd-${Date.now().toString(36)}-${updateAttemptCounter}`;
}

export function formatUpdateBytes(bytes: number): string {
  const safe = Number.isFinite(bytes) && bytes > 0 ? bytes : 0;
  if (safe >= 1024 * 1024) {
    return `${(safe / (1024 * 1024)).toFixed(1)} MB`;
  }
  if (safe >= 1024) {
    return `${(safe / 1024).toFixed(0)} KB`;
  }
  return `${Math.round(safe)} B`;
}

export function computeUpdateDownloadPercent(
  progress: AppUpdateDownloadProgress | null | undefined
): number | null {
  if (!progress || progress.phase !== "downloading") return null;
  const total = progress.total_bytes;
  if (typeof total !== "number" || !Number.isFinite(total) || total <= 0) return null;
  const done = Number.isFinite(progress.downloaded_bytes) ? Math.max(0, progress.downloaded_bytes) : 0;
  return Math.min(100, Math.round((done / total) * 100));
}

export type AppUpdateProgressMessageKey =
  | "shell.appUpdate.phaseConnecting"
  | "shell.appUpdate.phaseDownloading"
  | "shell.appUpdate.phaseDownloadingSize"
  | "shell.appUpdate.phaseDownloadingPct"
  | "shell.appUpdate.phaseVerifying"
  | "shell.appUpdate.phaseInstalling"
  | "shell.appUpdate.downloadingBtn"
  | "shell.appUpdate.pillLabel"
  | "shell.appUpdate.pillAria"
  | "shell.appUpdate.pillAriaConnecting"
  | "shell.appUpdate.pillAriaDownloading"
  | "shell.appUpdate.pillAriaDownloadingPct"
  | "shell.appUpdate.pillAriaDownloadingSpeed"
  | "shell.appUpdate.pillAriaDownloadingPctSpeed"
  | "shell.appUpdate.pillAriaVerifying"
  | "shell.appUpdate.pillAriaReady"
  | "shell.appUpdate.pillDownloadingPct"
  | "shell.appUpdate.pillVerifying"
  | "shell.appUpdate.pillConnecting"
  | "shell.appUpdate.pillInstalling"
  | "shell.appUpdate.mirrorGitcode"
  | "shell.appUpdate.mirrorGithub"
  | "shell.appUpdate.mirrorSwitching";

export function formatUpdateMirrorLabel(
  mirror: string | null | undefined,
  translateFn: (key: AppUpdateProgressMessageKey, params?: Record<string, string | number>) => string
): string | null {
  const normalized = (mirror ?? "").trim().toLowerCase();
  if (normalized === "gitcode") {
    return translateFn("shell.appUpdate.mirrorGitcode");
  }
  if (normalized === "github") {
    return translateFn("shell.appUpdate.mirrorGithub");
  }
  return null;
}

export function formatUpdateSwitchNotice(
  progress: AppUpdateDownloadProgress | null | undefined,
  translateFn: (key: AppUpdateProgressMessageKey, params?: Record<string, string | number>) => string
): string | null {
  if (!progress?.switching_from || !progress?.mirror) return null;
  const fromLabel = formatUpdateMirrorLabel(progress.switching_from, translateFn);
  const toLabel = formatUpdateMirrorLabel(progress.mirror, translateFn);
  if (!fromLabel || !toLabel || fromLabel === toLabel) return null;
  return translateFn("shell.appUpdate.mirrorSwitching", { from: fromLabel, to: toLabel });
}

const OFFICIAL_RELEASES_PATH = "/hhanmj/EOStage/releases";
const OFFICIAL_RELEASES_PREFIX = `${OFFICIAL_RELEASES_PATH}/`;
const SAFE_RELEASE_TAG_RE = /^v[0-9A-Za-z._+-]+$/;

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) {
      return true;
    }
  }
  return false;
}

function hasControlOrWhitespace(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code <= 0x20 || code === 0x7f) {
      return true;
    }
  }
  return /\s/.test(value);
}

export function sanitizeOfficialReleaseUrl(
  raw: string | null | undefined,
  expectedHost: "github.com" | "gitcode.com"
): string | null {
  if (typeof raw !== "string" || hasControlChar(raw)) {
    return null;
  }
  const trimmed = raw.trim();
  if (!trimmed || hasControlOrWhitespace(trimmed) || trimmed.includes("\\")) {
    return null;
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }
  if (
    parsed.protocol !== "https:" ||
    parsed.username !== "" ||
    parsed.password !== "" ||
    parsed.hostname !== expectedHost ||
    parsed.host !== expectedHost
  ) {
    return null;
  }
  const rawAfterScheme = trimmed.slice("https://".length);
  const pathStart = rawAfterScheme.indexOf("/");
  if (pathStart < 0) {
    return null;
  }
  const rawAuthority = rawAfterScheme.slice(0, pathStart);
  if (rawAuthority.toLowerCase() !== expectedHost) {
    return null;
  }
  const rawPath = rawAfterScheme.slice(pathStart).split(/[?#]/, 1)[0] ?? "";
  let decodedRawPath = rawPath;
  try {
    decodedRawPath = decodeURIComponent(rawPath);
  } catch {
    return null;
  }
  if (
    rawPath.includes("..") ||
    rawPath.includes("//") ||
    rawPath.includes("\\") ||
    decodedRawPath.includes("..") ||
    decodedRawPath.includes("//") ||
    decodedRawPath.includes("\\") ||
    hasControlOrWhitespace(decodedRawPath)
  ) {
    return null;
  }
  const pathname = parsed.pathname;
  if (pathname.includes("..") || pathname.includes("//") || pathname.includes("\\")) {
    return null;
  }
  if (pathname !== OFFICIAL_RELEASES_PATH && !pathname.startsWith(OFFICIAL_RELEASES_PREFIX)) {
    return null;
  }
  return parsed.href;
}

export function sanitizeReleaseTag(raw: string | null | undefined): string | null {
  const displayVersion = formatVersionDisplay(raw);
  if (!displayVersion || displayVersion.includes("..")) {
    return null;
  }
  return SAFE_RELEASE_TAG_RE.test(displayVersion) ? displayVersion : null;
}

export function resolveManualDownloadLinks(
  update: AppUpdateCheckResultView | null | undefined
): { gitcodeUrl: string | null; githubUrl: string | null } {
  if (!update) return { gitcodeUrl: null, githubUrl: null };
  const explicitGitcode = sanitizeOfficialReleaseUrl(update.gitcode_release_url, "gitcode.com");
  const explicitGithub = sanitizeOfficialReleaseUrl(update.github_release_url, "github.com");
  const releaseAsGitcode = sanitizeOfficialReleaseUrl(update.release_url, "gitcode.com");
  const releaseAsGithub = sanitizeOfficialReleaseUrl(update.release_url, "github.com");
  const gitcodeUrl = explicitGitcode ?? releaseAsGitcode;
  const githubUrl = explicitGithub ?? releaseAsGithub;
  return { gitcodeUrl, githubUrl };
}

export const UPDATE_SLOW_CONNECT_THRESHOLD_MS = 5000;

const GITHUB_RELEASES_BASE_URL = ["https:/", "github.com", "hhanmj", "EOStage", "releases"].join("/");
const GITCODE_RELEASES_BASE_URL = ["https:/", "gitcode.com", "hhanmj", "EOStage", "releases"].join("/");

export function resolveDisplayReleaseUrls(
  update: AppUpdateCheckResultView | null | undefined
): { githubUrl: string; gitcodeUrl: string } {
  const manual = resolveManualDownloadLinks(update);
  const safeTag = sanitizeReleaseTag(update?.latest_version);
  const fallbackGithub = safeTag
    ? `${GITHUB_RELEASES_BASE_URL}/tag/${safeTag}`
    : GITHUB_RELEASES_BASE_URL;
  const fallbackGitcode = safeTag
    ? `${GITCODE_RELEASES_BASE_URL}/tag/${safeTag}`
    : GITCODE_RELEASES_BASE_URL;
  return {
    githubUrl: manual.githubUrl ?? fallbackGithub,
    gitcodeUrl: manual.gitcodeUrl ?? fallbackGitcode,
  };
}

export interface AppUpdateProgressParts {
  // Phase/size summary without the transfer rate, e.g. "Downloading 5.8 MB / 20.2 MB (20%)".
  primary: string;
  // Live transfer rate rendered as its own never-truncated element, e.g. "3.1 MB/s".
  speed: string | null;
}

// Transfer rate is split out of the size summary so the dialog and titlebar pill can keep it
// visible instead of letting a truncating summary line swallow the only live feedback.
export function formatUpdateProgressSpeed(
  progress: AppUpdateDownloadProgress | null | undefined
): string | null {
  if (!progress || progress.phase !== "downloading") return null;
  const bps = progress.speed_bytes_per_sec ?? progress.bytes_per_second;
  if (typeof bps !== "number" || !Number.isFinite(bps) || bps <= 0) return null;
  return `${formatUpdateBytes(bps)}/s`;
}

export function formatUpdateProgressParts(
  progress: AppUpdateDownloadProgress | null | undefined,
  translateFn: (key: AppUpdateProgressMessageKey, params?: Record<string, string | number>) => string
): AppUpdateProgressParts {
  if (!progress) {
    return { primary: translateFn("shell.appUpdate.downloadingBtn"), speed: null };
  }
  if (progress.phase === "connecting") {
    return { primary: translateFn("shell.appUpdate.phaseConnecting"), speed: null };
  }
  if (progress.phase === "verifying") {
    return { primary: translateFn("shell.appUpdate.phaseVerifying"), speed: null };
  }
  if (progress.phase === "installing") {
    return { primary: translateFn("shell.appUpdate.phaseInstalling"), speed: null };
  }
  const done = Number.isFinite(progress.downloaded_bytes) ? Math.max(0, progress.downloaded_bytes) : 0;
  const total =
    typeof progress.total_bytes === "number" && Number.isFinite(progress.total_bytes) && progress.total_bytes > 0
      ? progress.total_bytes
      : null;
  const primary =
    total !== null
      ? translateFn("shell.appUpdate.phaseDownloadingPct", {
          downloaded: formatUpdateBytes(done),
          total: formatUpdateBytes(total),
          percent: Math.min(100, Math.round((done / total) * 100)),
        })
      : done > 0
        ? translateFn("shell.appUpdate.phaseDownloadingSize", {
            downloaded: formatUpdateBytes(done),
          })
        : translateFn("shell.appUpdate.phaseDownloading");
  return { primary, speed: formatUpdateProgressSpeed(progress) };
}

export function formatUpdateProgressReadout(
  progress: AppUpdateDownloadProgress | null | undefined,
  translateFn: (key: AppUpdateProgressMessageKey, params?: Record<string, string | number>) => string
): string {
  const { primary, speed } = formatUpdateProgressParts(progress, translateFn);
  return speed ? `${primary} · ${speed}` : primary;
}

// Hover tooltip for the titlebar pill: the same readout plus the active download mirror source.
export function formatUpdateProgressTooltip(
  progress: AppUpdateDownloadProgress | null | undefined,
  translateFn: (key: AppUpdateProgressMessageKey, params?: Record<string, string | number>) => string
): string {
  const readout = formatUpdateProgressReadout(progress, translateFn);
  const mirror = formatUpdateMirrorLabel(progress?.mirror, translateFn);
  return mirror ? `${readout} · ${mirror}` : readout;
}

export function formatUpdatePillLabel(
  busy: boolean,
  progress: AppUpdateDownloadProgress | null | undefined,
  translateFn: (key: AppUpdateProgressMessageKey, params?: Record<string, string | number>) => string
): string {
  if (!busy) {
    return translateFn("shell.appUpdate.pillLabel");
  }
  if (!progress) {
    return translateFn("shell.appUpdate.pillLabel");
  }
  if (progress.phase === "connecting") {
    return translateFn("shell.appUpdate.pillConnecting");
  }
  if (progress.phase === "verifying") {
    return translateFn("shell.appUpdate.pillVerifying");
  }
  if (progress.phase === "installing") {
    return translateFn("shell.appUpdate.pillInstalling");
  }
  const pct = computeUpdateDownloadPercent(progress);
  if (pct !== null) {
    return translateFn("shell.appUpdate.pillDownloadingPct", { percent: pct });
  }
  return translateFn("shell.appUpdate.pillLabel");
}

export function formatUpdatePillAriaLabel(
  version: string,
  busy: boolean,
  progress: AppUpdateDownloadProgress | null | undefined,
  translateFn: (key: AppUpdateProgressMessageKey, params?: Record<string, string | number>) => string
): string {
  if (!busy) {
    return translateFn("shell.appUpdate.pillAria", { version });
  }
  if (!progress || progress.phase === "connecting") {
    return translateFn("shell.appUpdate.pillAriaConnecting", { version });
  }
  if (progress.phase === "verifying") {
    return translateFn("shell.appUpdate.pillAriaVerifying", { version });
  }
  if (progress.phase === "installing" || (progress.phase as string) === "ready") {
    return translateFn("shell.appUpdate.pillAriaReady", { version });
  }
  const pct = computeUpdateDownloadPercent(progress);
  const speed = formatUpdateProgressSpeed(progress);
  if (pct !== null && speed) {
    return translateFn("shell.appUpdate.pillAriaDownloadingPctSpeed", {
      version,
      percent: pct,
      speed,
    });
  }
  if (pct !== null) {
    return translateFn("shell.appUpdate.pillAriaDownloadingPct", { version, percent: pct });
  }
  if (speed) {
    return translateFn("shell.appUpdate.pillAriaDownloadingSpeed", { version, speed });
  }
  return translateFn("shell.appUpdate.pillAriaDownloading", { version });
}

function extractErrorText(err: unknown): string {
  if (!err) return "";
  if (typeof err === "string") return err;
  if (err instanceof Error) return err.message;
  if (typeof err === "object") {
    const rec = err as Record<string, unknown>;
    const nested = rec.update_error ?? rec.updateError;
    const nestedParts =
      nested && typeof nested === "object"
        ? [
            (nested as Record<string, unknown>).code,
            (nested as Record<string, unknown>).technicalDetail,
            (nested as Record<string, unknown>).technical_detail,
          ]
        : [];
    return [rec.code, rec.message, rec.context, rec.detail, ...nestedParts]
      .filter((v): v is string => typeof v === "string")
      .join(" ");
  }
  return String(err);
}

export function isUpdateCancelledError(err: unknown): boolean {
  return extractErrorText(err).includes("UPDATE_DOWNLOAD_CANCELLED");
}

export function isUpdateStalledError(err: unknown): boolean {
  return extractErrorText(err).includes("UPDATE_DOWNLOAD_STALLED");
}

export interface AppUpdateStructuredError {
  code: string;
  stage?: string;
  userHint?: string;
  technicalDetail?: string;
  mirror?: string;
  proxyMode?: string;
}

export type AppUpdateErrorMessageKey =
  | "shell.appUpdate.downloadFailed"
  | "shell.appUpdate.downloadCancelled"
  | "shell.appUpdate.downloadStalled"
  | "shell.appUpdate.errorDnsPoisoned"
  | "shell.appUpdate.errorProxyInvalid"
  | "shell.appUpdate.errorProxyUnreachable"
  | "shell.appUpdate.errorTlsHandshake"
  | "shell.appUpdate.errorSha256Mismatch"
  | "shell.appUpdate.errorInstallerLockedByAv"
  | "shell.appUpdate.errorDiskSpaceInsufficient"
  | "shell.appUpdate.errorDownloadTimeout"
  | "shell.appUpdate.errorHttpError"
  | "shell.appUpdate.errorSsrfBlocked";

const KNOWN_UPDATE_ERROR_CODES: readonly string[] = [
  "UPDATE_DOWNLOAD_CANCELLED",
  "UPDATE_DOWNLOAD_STALLED",
  "UPDATE_DNS_POISONED_OR_LOOPBACK",
  "UPDATE_PROXY_INVALID",
  "UPDATE_PROXY_UNREACHABLE",
  "UPDATE_TLS_HANDSHAKE_FAILED",
  "UPDATE_SHA256_MISMATCH",
  "UPDATE_INSTALLER_LOCKED_BY_AV",
  "UPDATE_DISK_SPACE_INSUFFICIENT",
  "UPDATE_DOWNLOAD_TIMEOUT",
  "UPDATE_DOWNLOAD_HTTP_ERROR",
  "SSRF_FORBIDDEN_RESOLVED_IP",
];

function normalizeStructuredErrorRecord(raw: unknown): AppUpdateStructuredError | null {
  if (!raw || typeof raw !== "object") return null;
  const rec = raw as Record<string, unknown>;
  const code = typeof rec.code === "string" ? rec.code.trim() : "";
  if (!code) return null;
  const stage = typeof rec.stage === "string" && rec.stage.trim() ? rec.stage.trim() : undefined;
  const userHint =
    typeof rec.userHint === "string" && rec.userHint.trim()
      ? rec.userHint.trim()
      : typeof rec.user_hint === "string" && rec.user_hint.trim()
        ? rec.user_hint.trim()
        : undefined;
  const technicalDetail =
    typeof rec.technicalDetail === "string" && rec.technicalDetail.trim()
      ? rec.technicalDetail.trim()
      : typeof rec.technical_detail === "string" && rec.technical_detail.trim()
        ? rec.technical_detail.trim()
        : undefined;
  const mirror = typeof rec.mirror === "string" && rec.mirror.trim() ? rec.mirror.trim() : undefined;
  const proxyMode =
    typeof rec.proxyMode === "string" && rec.proxyMode.trim()
      ? rec.proxyMode.trim()
      : typeof rec.proxy_mode === "string" && rec.proxy_mode.trim()
        ? rec.proxy_mode.trim()
        : undefined;
  return {
    code,
    stage,
    userHint,
    technicalDetail,
    mirror,
    proxyMode,
  };
}

export function parseAppUpdateError(err: unknown): AppUpdateStructuredError | null {
  if (!err) return null;
  if (typeof err === "object") {
    const rec = err as Record<string, unknown>;
    const direct = normalizeStructuredErrorRecord(rec.update_error ?? rec.updateError);
    if (direct) return direct;
    if (typeof rec.context === "string") {
      const trimmedCtx = rec.context.trim();
      if (trimmedCtx.startsWith("{") && trimmedCtx.endsWith("}")) {
        try {
          const parsed = normalizeStructuredErrorRecord(JSON.parse(trimmedCtx));
          if (parsed) return parsed;
        } catch {
          // fall through to plain text extraction
        }
      }
    }
    const selfStructured = normalizeStructuredErrorRecord(rec);
    if (
      selfStructured &&
      (selfStructured.technicalDetail ||
        selfStructured.stage ||
        KNOWN_UPDATE_ERROR_CODES.includes(selfStructured.code))
    ) {
      return {
        ...selfStructured,
        technicalDetail:
          selfStructured.technicalDetail ??
          (typeof rec.context === "string" && rec.context.trim() ? rec.context.trim() : undefined),
      };
    }
  }
  const combined = extractErrorText(err).trim();
  if (!combined) return null;
  const matchedCode = KNOWN_UPDATE_ERROR_CODES.find((c) => combined.includes(c));
  if (matchedCode) {
    return {
      code: matchedCode,
      technicalDetail: combined,
    };
  }
  return {
    code: "APP_UPDATE_INSTALL_FAILED",
    technicalDetail: combined,
  };
}

const UPDATE_ERROR_CODE_TO_I18N_KEY: Record<string, AppUpdateErrorMessageKey> = {
  APP_UPDATE_INSTALL_FAILED: "shell.appUpdate.downloadFailed",
  UPDATE_DOWNLOAD_CANCELLED: "shell.appUpdate.downloadCancelled",
  UPDATE_DOWNLOAD_STALLED: "shell.appUpdate.downloadStalled",
  UPDATE_DNS_POISONED_OR_LOOPBACK: "shell.appUpdate.errorDnsPoisoned",
  UPDATE_PROXY_INVALID: "shell.appUpdate.errorProxyInvalid",
  UPDATE_PROXY_UNREACHABLE: "shell.appUpdate.errorProxyUnreachable",
  UPDATE_TLS_HANDSHAKE_FAILED: "shell.appUpdate.errorTlsHandshake",
  UPDATE_SHA256_MISMATCH: "shell.appUpdate.errorSha256Mismatch",
  UPDATE_INSTALLER_LOCKED_BY_AV: "shell.appUpdate.errorInstallerLockedByAv",
  UPDATE_DISK_SPACE_INSUFFICIENT: "shell.appUpdate.errorDiskSpaceInsufficient",
  UPDATE_DOWNLOAD_TIMEOUT: "shell.appUpdate.errorDownloadTimeout",
  UPDATE_DOWNLOAD_HTTP_ERROR: "shell.appUpdate.errorHttpError",
  SSRF_FORBIDDEN_RESOLVED_IP: "shell.appUpdate.errorSsrfBlocked",
};

export function resolveAppUpdateErrorDisplay(
  err: unknown,
  translateFn: (key: AppUpdateErrorMessageKey) => string
): { text: string; diagnostic?: AppUpdateStructuredError } {
  const parsed = parseAppUpdateError(err);
  if (!parsed) {
    return { text: translateFn("shell.appUpdate.downloadFailed") };
  }
  const mappedKey = UPDATE_ERROR_CODE_TO_I18N_KEY[parsed.code];
  const text = mappedKey
    ? translateFn(mappedKey)
    : translateFn("shell.appUpdate.downloadFailed");
  return {
    text,
    diagnostic: parsed,
  };
}

export function formatAppUpdateDiagnosticText(diag: AppUpdateStructuredError): string {
  const lines: string[] = [`Code: ${diag.code}`];
  if (diag.stage) lines.push(`Stage: ${diag.stage}`);
  if (diag.mirror) lines.push(`Mirror: ${diag.mirror}`);
  if (diag.proxyMode) lines.push(`ProxyMode: ${diag.proxyMode}`);
  if (diag.technicalDetail) lines.push(`Detail: ${diag.technicalDetail}`);
  return lines.join("\n");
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
    (strategy === "macos_app_tar_gz" ||
      strategy === "macos_installer" ||
      strategy === "windows_installer") &&
    Boolean(update.latest_version?.trim()) &&
    Boolean(update.installer_asset_name?.trim()) &&
    Boolean(update.installer_download_url?.trim()) &&
    Boolean(update.installer_sha256?.trim())
  );
}

export type AppUpdateInstallMessageKey =
  | "shell.appUpdate.downloadedFallback"
  | "shell.appUpdate.launchedMacosDmg"
  | "shell.appUpdate.launchedMacosRestart"
  | "shell.appUpdate.launchedWindowsExit"
  | "shell.appUpdate.launchedSuccess";

export function resolveInstallSuccessMessage(
  res: Pick<AppUpdateInstallResult, "launched" | "install_strategy" | "should_exit">,
  translateFn: (key: AppUpdateInstallMessageKey) => string
): string {
  if (!res.launched) {
    return translateFn("shell.appUpdate.downloadedFallback");
  }
  if (res.install_strategy === "macos_app_tar_gz") {
    return translateFn("shell.appUpdate.launchedMacosRestart");
  }
  if (res.install_strategy === "macos_installer") {
    return translateFn("shell.appUpdate.launchedMacosDmg");
  }
  if (res.should_exit || res.install_strategy === "windows_installer") {
    return translateFn("shell.appUpdate.launchedWindowsExit");
  }
  return translateFn("shell.appUpdate.launchedSuccess");
}
