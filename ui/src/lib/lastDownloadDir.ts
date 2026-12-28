import { nonTemporaryOutputDir } from "./storagePathValidation.ts";
import { getDesktopShellBridge } from "./desktopShellBridge.ts";

export const LAST_DOWNLOAD_DIR_STORAGE_KEY = "eostage.lastDownloadDir.v1";

type LastDownloadDirListener = (dir: string) => void;

/**
 * In-memory state tracking:
 * - `lastValidatedDir`: ONLY the last directory confirmed by the backend
 *   (via hydration or successful `set`) — or set synchronously on non-desktop
 *   hosts that have no backend setter. Never holds an unvalidated optimistic
 *   candidate, so overlapping failed saves and rejected retries always roll
 *   back to the last validated directory (or `""`).
 * - `pendingOptimisticDir`: temporary in-flight candidate while the latest
 *   backend save is pending.
 */
interface OptimisticDirEntry {
  epoch: number;
  activeEpoch: number;
  dir: string;
  previousDir: string;
  failed: boolean;
}

const MAX_OPTIMISTIC_CHAIN = 32;

let lastValidatedDir: string | null = null;
let lastValidatedEpoch = 0;
let pendingOptimisticDir: string | null = null;
let hydrationEpoch = 0;
let optimisticChain: OptimisticDirEntry[] = [];
let rejectedDesktopWriteDirs = new Set<string>();
const changeListeners = new Set<LastDownloadDirListener>();

function notifyListeners(dir: string): void {
  for (const listener of changeListeners) {
    try {
      listener(dir);
    } catch {
      // keep listener errors isolated
    }
  }
}

export function subscribeLastDownloadDirChange(
  listener: LastDownloadDirListener,
): () => void {
  changeListeners.add(listener);
  return () => {
    changeListeners.delete(listener);
  };
}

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

function hasDesktopDirGetter(): boolean {
  try {
    return (
      typeof getDesktopShellBridge()?.application?.desktopLastDownloadDirGet ===
      "function"
    );
  } catch {
    return false;
  }
}

function hasDesktopDirSetter(): boolean {
  try {
    return (
      typeof getDesktopShellBridge()?.application?.desktopLastDownloadDirSet ===
      "function"
    );
  } catch {
    return false;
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
 * On desktop hosts before backend disk-validation completes, returns `""`
 * rather than risking a stale/unmounted `localStorage` path on startup.
 */
export function readLastDownloadDir(): string {
  const candidate =
    pendingOptimisticDir !== null
      ? pendingOptimisticDir
      : lastValidatedDir !== null
        ? lastValidatedDir
        : hasDesktopDirGetter()
          ? ""
          : safeReadStorage();
  const clean = nonTemporaryOutputDir(candidate);
  if (!clean) return "";
  return rejectedDesktopWriteDirs.has(normalizeOutputDirForCompare(clean))
    ? ""
    : clean;
}

/**
 * Persist a confirmed non-temporary download directory synchronously into
 * `localStorage` and memory (as validated on non-desktop hosts / tests).
 * Temporary or blank paths are ignored without clearing the existing value.
 */
export function writeLastDownloadDir(rawDir?: string | null): string {
  const clean = nonTemporaryOutputDir(rawDir);
  if (!clean) return "";
  hydrationEpoch += 1;
  optimisticChain = [];
  rejectedDesktopWriteDirs.delete(normalizeOutputDirForCompare(clean));
  lastValidatedDir = clean;
  lastValidatedEpoch = hydrationEpoch;
  pendingOptimisticDir = null;
  safeWriteStorage(clean);
  notifyListeners(clean);
  return clean;
}

function pushOptimisticEntry(entry: OptimisticDirEntry): void {
  if (optimisticChain.length >= MAX_OPTIMISTIC_CHAIN) {
    if (optimisticChain[0].failed && optimisticChain.length > 1) {
      optimisticChain[1].previousDir = optimisticChain[0].previousDir;
    }
    optimisticChain.shift();
  }
  optimisticChain.push(entry);
}

function rememberLastDownloadDirInternal(
  rawDir: string | null | undefined,
  persistDesktop: ((path: string) => Promise<unknown>) | undefined,
  options: { preserveOptimisticChain?: boolean; optimisticPreviousDir?: string } = {},
): { clean: string; epoch: number } {
  const clean = nonTemporaryOutputDir(rawDir);
  if (!clean) return { clean: "", epoch: 0 };

  const hasWriter =
    typeof persistDesktop === "function" || hasDesktopDirSetter();
  const writeEpoch = ++hydrationEpoch;

  if (!options.preserveOptimisticChain) {
    optimisticChain = [];
  }
  if (options.optimisticPreviousDir !== undefined) {
    pushOptimisticEntry({
      epoch: writeEpoch,
      activeEpoch: writeEpoch,
      dir: clean,
      previousDir: options.optimisticPreviousDir,
      failed: false,
    });
  }

  if (!hasWriter) {
    rejectedDesktopWriteDirs.delete(normalizeOutputDirForCompare(clean));
    lastValidatedDir = clean;
    lastValidatedEpoch = writeEpoch;
    pendingOptimisticDir = null;
    safeWriteStorage(clean);
    notifyListeners(clean);
    return { clean, epoch: writeEpoch };
  }

  rejectedDesktopWriteDirs.delete(normalizeOutputDirForCompare(clean));
  pendingOptimisticDir = clean;
  safeWriteStorage(clean);
  notifyListeners(clean);

  // If a listener synchronously wrote a newer directory, do not dispatch stale disk I/O.
  if (hydrationEpoch !== writeEpoch) {
    return { clean, epoch: writeEpoch };
  }

  const writer =
    persistDesktop ??
    ((path: string) => {
      const fn = getDesktopShellBridge()?.application?.desktopLastDownloadDirSet;
      return typeof fn === "function" ? fn(path) : Promise.resolve(path);
    });

  const cleanKey = normalizeOutputDirForCompare(clean);

  const rollbackToValidated = () => {
    const matchingEntry = optimisticChain.find((entry) => entry.epoch === writeEpoch);
    if (matchingEntry) {
      matchingEntry.failed = true;
    }
    // Even if a newer save is still in flight, invalidate lastValidatedDir if
    // this rejected write matches it and no newer save has succeeded since.
    let invalidatedLastValidated = false;
    if (lastValidatedEpoch < writeEpoch) {
      rejectedDesktopWriteDirs.add(cleanKey);
      if (
        lastValidatedDir !== null &&
        normalizeOutputDirForCompare(lastValidatedDir) === cleanKey
      ) {
        lastValidatedDir = "";
        lastValidatedEpoch = writeEpoch;
        invalidatedLastValidated = true;
      }
    }
    if (hydrationEpoch !== writeEpoch) {
      if (invalidatedLastValidated && pendingOptimisticDir === null) {
        safeWriteStorage("");
        notifyListeners("");
      }
      return;
    }
    pendingOptimisticDir = null;
    const safeValidated =
      lastValidatedDir !== null &&
      !rejectedDesktopWriteDirs.has(normalizeOutputDirForCompare(lastValidatedDir))
        ? nonTemporaryOutputDir(lastValidatedDir)
        : "";
    lastValidatedDir = safeValidated;
    safeWriteStorage(safeValidated);
    notifyListeners(safeValidated);
  };

  const recordValidatedSuccess = (validatedDir: string) => {
    const matchingEntry = optimisticChain.find((entry) => entry.epoch === writeEpoch);
    if (matchingEntry) {
      matchingEntry.dir = validatedDir;
    }
    const isLatest = hydrationEpoch === writeEpoch;
    if (writeEpoch > lastValidatedEpoch) {
      lastValidatedDir = validatedDir;
      lastValidatedEpoch = writeEpoch;
      rejectedDesktopWriteDirs.delete(normalizeOutputDirForCompare(validatedDir));
    }
    if (!isLatest) {
      // If a newer save already failed/settled with no pending candidate, sync
      // the newly validated backend directory to localStorage and listeners.
      if (pendingOptimisticDir === null && writeEpoch === lastValidatedEpoch) {
        safeWriteStorage(validatedDir);
        notifyListeners(validatedDir);
      }
      return;
    }
    pendingOptimisticDir = null;
    safeWriteStorage(validatedDir);
    if (validatedDir !== clean) {
      notifyListeners(validatedDir);
    }
  };

  try {
    void Promise.resolve(writer(clean))
      .then((result) => {
        if (typeof result === "string") {
          const canonical = nonTemporaryOutputDir(result);
          if (canonical) {
            recordValidatedSuccess(canonical);
            return;
          }
          rollbackToValidated();
          return;
        }
        if (result === null) {
          rollbackToValidated();
          return;
        }
        // Undefined / opaque success response: promote clean candidate as validated.
        recordValidatedSuccess(clean);
      })
      .catch(() => {
        rollbackToValidated();
      });
  } catch {
    rollbackToValidated();
  }

  return { clean, epoch: writeEpoch };
}

/**
 * Persist a confirmed download directory to both `localStorage` (sync, for
 * zero-flash modal prefill) and `desktop_ui_prefs.v1.json` (durable across
 * WebView origin resets and validated/canonicalized against disk on backend).
 *
 * Only `lastValidatedDir` is ever restored on failure/rejection, so:
 * - overlapping failed saves (A fails, B fails) never resurrect rejected A;
 * - a rejected retry of a stale path clears `localStorage` instead of keeping it.
 *
 * Never modifies Settings `default_output_root` or Agent security roots.
 */
export function rememberLastDownloadDir(
  rawDir?: string | null,
  persistDesktop?: (path: string) => Promise<unknown>,
): string {
  return rememberLastDownloadDirInternal(rawDir, persistDesktop, {
    preserveOptimisticChain: false,
  }).clean;
}

export interface OptimisticLastDownloadDirToken {
  clean: string;
  previousDir: string;
  epoch: number;
}

/**
 * Synchronously persist an optimistic download directory before an async task
 * submission starts, returning a monotonic write-epoch token so the caller can
 * safely roll back on failure without clobbering concurrent confirmations or
 * breaking when backend canonicalization rewrites the path string.
 */
export function beginOptimisticLastDownloadDir(
  rawDir?: string | null,
  persistDesktop?: (path: string) => Promise<unknown>,
): OptimisticLastDownloadDirToken | null {
  const previousDir = readLastDownloadDir();
  const result = rememberLastDownloadDirInternal(rawDir, persistDesktop, {
    preserveOptimisticChain: true,
    optimisticPreviousDir: previousDir,
  });
  if (!result.clean) return null;
  return {
    clean: result.clean,
    previousDir,
    epoch: result.epoch,
  };
}

function clearLastDownloadDirStateAndDisk(
  persistDesktop?: (path: string) => Promise<unknown>,
): void {
  const rollbackEpoch = ++hydrationEpoch;
  optimisticChain = [];
  lastValidatedDir = "";
  lastValidatedEpoch = rollbackEpoch;
  pendingOptimisticDir = null;
  safeWriteStorage("");
  notifyListeners("");

  const hasWriter =
    typeof persistDesktop === "function" || hasDesktopDirSetter();
  if (!hasWriter) return;

  // Guard against any newer synchronous write triggered by a listener before disk clear runs.
  if (hydrationEpoch !== rollbackEpoch) return;

  const writer =
    persistDesktop ??
    ((path: string) => {
      const fn = getDesktopShellBridge()?.application?.desktopLastDownloadDirSet;
      return typeof fn === "function" ? fn(path) : Promise.resolve("");
    });

  try {
    void Promise.resolve(writer("")).catch(() => {
      // Fail-closed local state is already cleared; ignore disk clear errors.
    });
  } catch {
    // Fail-closed local state is already cleared; ignore synchronous writer errors.
  }
}

/**
 * Roll back an optimistic `beginOptimisticLastDownloadDir` write when the
 * caller's submission fails, strictly guarded by monotonic write epoch and
 * optimistic ancestry so:
 * - backend path canonicalization (`..` / symlinks) does not break rollback;
 * - a newer concurrent confirmation (even for the exact same directory) is
 *   never clobbered by an older failing attempt;
 * - overlapping failed optimistic submissions (A fails then B fails) skip
 *   failed predecessors and restore the nearest non-failed ancestor or root
 *   directory;
 * - rolling back to `""` synchronously dispatches `desktopLastDownloadDirSet("")`
 *   so hydration never resurrects the rolled-back path and a stale clear cannot
 *   overtake a subsequent synchronous write.
 */
export function rollbackLastDownloadDirIfEpoch(
  epoch: number,
  previousDir: string,
  persistDesktop?: (path: string) => Promise<unknown>,
): boolean {
  if (!Number.isFinite(epoch) || epoch <= 0) {
    return false;
  }

  const entryIdx = optimisticChain.findIndex((entry) => entry.epoch === epoch);
  if (entryIdx >= 0) {
    const entry = optimisticChain[entryIdx];
    entry.failed = true;
    if (hydrationEpoch !== entry.activeEpoch) {
      return false;
    }

    let ancestorIdx = -1;
    for (let i = entryIdx - 1; i >= 0; i -= 1) {
      const candidate = optimisticChain[i];
      if (candidate.failed) continue;
      const cleanCandidate = nonTemporaryOutputDir(candidate.dir);
      if (
        cleanCandidate &&
        !rejectedDesktopWriteDirs.has(normalizeOutputDirForCompare(cleanCandidate))
      ) {
        ancestorIdx = i;
        break;
      }
    }

    if (ancestorIdx >= 0) {
      const ancestor = optimisticChain[ancestorIdx];
      const restoreDir = nonTemporaryOutputDir(ancestor.dir);
      optimisticChain.length = ancestorIdx + 1;
      // Never keep the rolled-back directory as a validated fallback if restoring fails,
      // and fence any late persistence resolution for the rolled-back write epoch.
      lastValidatedDir = "";
      lastValidatedEpoch = Math.max(lastValidatedEpoch, hydrationEpoch);
      const restored = rememberLastDownloadDirInternal(restoreDir, persistDesktop, {
        preserveOptimisticChain: true,
      });
      if (restored.clean) {
        ancestor.activeEpoch = restored.epoch;
      }
      return true;
    }

    const rootPreviousDir = optimisticChain[0].previousDir;
    optimisticChain = [];
    const cleanRootPrev = nonTemporaryOutputDir(rootPreviousDir);
    if (
      cleanRootPrev &&
      !rejectedDesktopWriteDirs.has(normalizeOutputDirForCompare(cleanRootPrev))
    ) {
      lastValidatedDir = "";
      lastValidatedEpoch = Math.max(lastValidatedEpoch, hydrationEpoch);
      rememberLastDownloadDirInternal(cleanRootPrev, persistDesktop, {
        preserveOptimisticChain: false,
      });
      return true;
    }
    clearLastDownloadDirStateAndDisk(persistDesktop);
    return true;
  }

  if (hydrationEpoch !== epoch) {
    return false;
  }
  const cleanPrev = nonTemporaryOutputDir(previousDir);
  if (
    cleanPrev &&
    !rejectedDesktopWriteDirs.has(normalizeOutputDirForCompare(cleanPrev))
  ) {
    // Never keep the rolled-back directory as a validated fallback if restoring previousDir fails,
    // and fence any late persistence resolution for the rolled-back write epoch.
    lastValidatedDir = "";
    lastValidatedEpoch = Math.max(lastValidatedEpoch, hydrationEpoch);
    rememberLastDownloadDirInternal(cleanPrev, persistDesktop, {
      preserveOptimisticChain: false,
    });
    return true;
  }
  clearLastDownloadDirStateAndDisk(persistDesktop);
  return true;
}

/**
 * Roll back an optimistic `rememberLastDownloadDir` write when the caller's
 * submission fails, only if no newer confirmation has overwritten it since.
 */
export function rollbackLastDownloadDirIfCurrent(
  expectedCurrentDir: string,
  previousDir: string,
  persistDesktop?: (path: string) => Promise<unknown>,
): void {
  const currentKey = normalizeOutputDirForCompare(readLastDownloadDir());
  const expectedKey = normalizeOutputDirForCompare(expectedCurrentDir);
  if (!expectedKey || currentKey !== expectedKey) return;
  const cleanPrev = nonTemporaryOutputDir(previousDir);
  if (cleanPrev) {
    lastValidatedDir = "";
    rememberLastDownloadDir(cleanPrev, persistDesktop);
    return;
  }
  clearLastDownloadDirStateAndDisk(persistDesktop);
}

/**
 * Reconcile the synchronous `localStorage` value with the desktop backend's
 * disk-validated `desktop_last_download_dir_get`. If the saved folder is
 * missing, unmounted, replaced by a file, or symlinked into temp, returns `""`
 * and clears the active cache so modals fall back to Settings `default_output_root`.
 */
export async function hydrateLastDownloadDirFromDesktop(
  loader?: () => Promise<string | null>,
): Promise<string> {
  if (!loader && !hasDesktopDirGetter()) {
    return readLastDownloadDir();
  }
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
    if (clean) {
      rejectedDesktopWriteDirs.delete(normalizeOutputDirForCompare(clean));
    }
    pendingOptimisticDir = null;
    optimisticChain = [];
    lastValidatedDir = clean;
    lastValidatedEpoch = startEpoch;
    safeWriteStorage(clean);
    notifyListeners(clean);
    return clean;
  } catch {
    // Fail closed on desktop validation errors so stale/unmounted paths are not reused.
    if (hydrationEpoch !== startEpoch) {
      return readLastDownloadDir();
    }
    pendingOptimisticDir = null;
    optimisticChain = [];
    lastValidatedDir = "";
    lastValidatedEpoch = startEpoch;
    safeWriteStorage("");
    notifyListeners("");
    return "";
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
  lastValidatedDir = null;
  lastValidatedEpoch = 0;
  pendingOptimisticDir = null;
  hydrationEpoch = 0;
  optimisticChain = [];
  rejectedDesktopWriteDirs = new Set();
  changeListeners.clear();
  safeWriteStorage("");
}
