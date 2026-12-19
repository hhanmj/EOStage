import { nonTemporaryOutputDir } from "./storagePathValidation.ts";
import { getDesktopShellBridge } from "./desktopShellBridge.ts";

export const LAST_DOWNLOAD_DIR_STORAGE_KEY = "eostage.lastDownloadDir.v1";

/**
 * In-memory flag tracking whether the backend `desktop_ui_prefs.v1.json` has
 * already validated the saved directory on disk. When hydration completes and
 * reports `null` (unset or unmounted/deleted folder), stale `localStorage` is
 * cleared so modals fall back cleanly to Settings `default_output_root`.
 */
let hydratedDirOverride: string | null = null;
let hydrationEpoch = 0;

function safeReadStorage(): string {
  if (typeof window === "undefined" || !window.localStorage) return "";
  try {
    return window.localStorage.getItem(LAST_DOWNLOAD_DIR_STORAGE_KEY) || "";
  } catch {
    return "";
  }
}

function safeWriteStorage(value: string): void {
  if (typeof window === "undefined" || !window.localStorage) return;
  try {
    if (value) {
      window.localStorage.setItem(LAST_DOWNLOAD_DIR_STORAGE_KEY, value);
    } else {
      window.localStorage.removeItem(LAST_DOWNLOAD_DIR_STORAGE_KEY);
    }
  } catch {
    // ignore storage quota or privacy-mode errors
  }
}

/**
 * Normalize a directory string purely for equality checks (collapsing trailing
 * slashes and unifying slash direction without altering case-sensitive POSIX paths).
 */
export function normalizeOutputDirForCompare(rawPath?: string | null): string {
  const trimmed = (rawPath || "").trim();
  if (!trimmed) return "";
  const unified = trimmed.replace(/\\/g, "/");
  // Preserve root slash `/` or Windows drive root `C:/`.
  if (unified === "/" || /^[A-Za-z]:\/+$/.test(unified)) {
    return unified.replace(/\/+$/, "/");
  }
  return unified.replace(/\/+$/, "");
}

/**
 * Read the last confirmed non-temporary download directory synchronously.
 * Returns `""` when unset, temporary, or invalidated by desktop disk check.
 */
export function readLastDownloadDir(): string {
  if (hydratedDirOverride !== null) {
    return nonTemporaryOutputDir(hydratedDirOverride);
  }
  return nonTemporaryOutputDir(safeReadStorage());
}

/**
 * Persist a confirmed non-temporary download directory synchronously into
 * `localStorage` and memory. Temporary or blank paths are ignored without
 * clearing the existing remembered directory.
 */
export function writeLastDownloadDir(rawDir?: string | null): string {
  const clean = nonTemporaryOutputDir(rawDir);
  if (!clean) return "";
  hydrationEpoch += 1;
  hydratedDirOverride = clean;
  safeWriteStorage(clean);
  return clean;
}

/**
 * Persist a confirmed download directory to both `localStorage` (sync, for
 * zero-flash modal prefill) and `desktop_ui_prefs.v1.json` (durable across
 * WebView origin resets and validated against disk on startup).
 *
 * Never modifies Settings `default_output_root` or Agent security roots.
 */
export function rememberLastDownloadDir(
  rawDir?: string | null,
  persistDesktop?: (path: string) => Promise<unknown>,
): string {
  const clean = writeLastDownloadDir(rawDir);
  if (!clean) return "";
  const writer =
    persistDesktop ??
    ((path: string) => {
      const fn = getDesktopShellBridge()?.application?.desktopLastDownloadDirSet;
      return typeof fn === "function" ? fn(path) : Promise.resolve(null);
    });
  void writer(clean).catch(() => {
    // localStorage remains updated even when desktop IPC is unavailable
  });
  return clean;
}

/**
 * Reconcile the synchronous `localStorage` value with the desktop backend's
 * disk-validated `desktop_last_download_dir_get`. If the saved folder is
 * missing or unmounted, returns `""` and clears the active cache so modals
 * fall back to Settings `default_output_root`.
 */
export async function hydrateLastDownloadDirFromDesktop(
  loader?: () => Promise<string | null>,
): Promise<string> {
  const startEpoch = hydrationEpoch;
  const reader =
    loader ??
    (() => {
      const fn = getDesktopShellBridge()?.application?.desktopLastDownloadDirGet;
      return typeof fn === "function" ? fn() : Promise.resolve(null);
    });
  try {
    const raw = await reader();
    // Ignore stale response if the user confirmed a new directory mid-flight.
    if (hydrationEpoch !== startEpoch) {
      return readLastDownloadDir();
    }
    const clean = nonTemporaryOutputDir(raw);
    hydratedDirOverride = clean;
    safeWriteStorage(clean);
    return clean;
  } catch {
    return readLastDownloadDir();
  }
}

/**
 * Unified destination resolution order for all workbench download, subset,
 * and clip modals:
 *   1. explicit override (task outputDir, same-batch confirmed edit, etc.)
 *   2. valid non-temporary `last_output_dir`
 *   3. Settings `default_output_root` (or `storageRootPath`)
 *   4. `""`
 */
export function resolvePreferredDownloadDir(options: {
  explicitDir?: string | null;
  defaultRoot?: string | null;
  lastDir?: string | null;
}): string {
  const explicit = nonTemporaryOutputDir(options.explicitDir);
  if (explicit) return explicit;
  const last =
    options.lastDir !== undefined
      ? nonTemporaryOutputDir(options.lastDir)
      : readLastDownloadDir();
  if (last) return last;
  return nonTemporaryOutputDir(options.defaultRoot);
}

/**
 * Show the subtle "Reset to default" button only when Settings has a non-empty
 * non-temporary `default_output_root` and the current directory differs from it.
 */
export function shouldShowResetToDefaultDir(
  currentDir?: string | null,
  defaultRoot?: string | null,
): boolean {
  const cleanDefault = nonTemporaryOutputDir(defaultRoot);
  if (!cleanDefault) return false;
  return (
    normalizeOutputDirForCompare(currentDir) !==
    normalizeOutputDirForCompare(cleanDefault)
  );
}

export function resetLastDownloadDirCacheForTests(): void {
  hydratedDirOverride = null;
  hydrationEpoch = 0;
  safeWriteStorage("");
}
