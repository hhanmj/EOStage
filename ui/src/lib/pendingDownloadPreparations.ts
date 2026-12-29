import type { AccountId, ApplicationTask } from "@/shell/api/types";
import { taskOutputDir } from "@/shell/api/taskLogic";

export interface DownloadTaskItem {
  id: string;
  name: string;
  provider: string;
  dataset: string;
  status: "running" | "paused" | "completed" | "failed" | "queued";
  doneBytes: number;
  totalBytes: number | null;
  speed: string;
  outputDir?: string;
  error?: string | null;
}

/** 「打开目录」交给上层的任务引用：上层按任务保存目录命令打开（不传本机路径）。 */
export type TaskOutputRef = { task_id: string; revision: number };

/** Threshold (ms) after which a still-spinning `preparing` card exposes a manual dismiss escape hatch. */
export const PREPARATION_MANUAL_DISMISS_AFTER_MS = 15_000;

/** Bounded safety fallback (ms) for removing a `createdTaskId`-stamped placeholder if the task is filtered/archived. */
export const PREPARATION_HANDOFF_TIMEOUT_MS = 10_000;

export interface DesktopPendingDownloadPreparation {
  id: string;
  title: string;
  count: number;
  preparedCount?: number;
  phase?: "preparing" | "committing";
  outputRoot: string;
  status: "preparing" | "failed";
  createdAtMs?: number;
  createdTaskId?: string | null;
  createdTaskStampedAtMs?: number | null;
  sourceBatchId?: string | null;
  baselineTaskIds?: readonly string[];
  resourceId?: string | null;
  error?: string | null;
  onRetry?: () => void | Promise<void>;
  actionAccountId?: AccountId | null;
  actionLabel?: string | null;
}

function normalizePreparationOutputDir(raw: string | null | undefined): string {
  const cleaned = String(raw ?? "")
    .trim()
    .replace(/\\+/g, "/")
    .replace(/\/+$/, "");
  return /^[a-zA-Z]:(\/|$)/.test(cleaned) ? cleaned.toLowerCase() : cleaned;
}

function extractDatasetFamilies(tokens: ReadonlyArray<string | null | undefined>): Set<string> {
  const joined = tokens
    .filter((v): v is string => typeof v === "string" && v.trim().length > 0)
    .join(" ")
    .toLowerCase();
  const families = new Set<string>();
  if (!joined) return families;
  if (/sentinel[-_\s]?2|\bs2[ab]?\b/.test(joined)) families.add("sentinel2");
  if (/sentinel[-_\s]?1|\bs1[abcd]?\b|slc[-_\s]?burst/.test(joined)) families.add("sentinel1");
  if (/worldcover/.test(joined)) families.add("worldcover");
  if (/landsat/.test(joined)) families.add("landsat");
  if (/\bhls\b/.test(joined)) families.add("hls");
  if (/nisar/.test(joined)) families.add("nisar");
  if (/alos|palsar/.test(joined)) families.add("alos");
  if (/jrc|gsw|surface[-_\s]?water/.test(joined)) families.add("jrc");
  if (/modis/.test(joined)) families.add("modis");
  if (/sentinel[-_\s]?5p|\bs5p\b/.test(joined)) families.add("sentinel5p");
  if (/era5/.test(joined)) families.add("era5");
  if (/overture/.test(joined)) families.add("overture");
  if (/noaa/.test(joined)) families.add("noaa");
  if (/declass|corona/.test(joined)) families.add("usgs_declass");
  if (/bhoonidhi|eos[-_\s]?04|resourcesat|irs[-_\s]?1a/.test(joined)) families.add("bhoonidhi");
  if (/opera/.test(joined)) families.add("opera");
  if (/\bgem\b|active[-_\s]?fault/.test(joined)) families.add("gem");
  if (/\bgee\b|earth[-_\s]?engine/.test(joined)) families.add("gee");
  if (/xyz|wayback/.test(joined)) families.add("xyz");
  if (/\bdem\b|cop30|cop90|glo[-_\s]?30|glo[-_\s]?90|srtm|aw3d30|nasadem|fabdem|gem[-_\s]?15|aster[-_\s]?gdem|nisar[-_\s]?dem/.test(joined)) families.add("dem");
  if (/orbit|poeorb|resorb/.test(joined)) families.add("orbit");
  if (/gacos/.test(joined)) families.add("gacos");
  if (/licsar|comet/.test(joined)) families.add("licsar");
  if (/seasat/.test(joined)) families.add("seasat");
  if (/terrasar/.test(joined)) families.add("terrasar");
  return families;
}

function resolveTaskBatchId(task: ApplicationTask): string {
  const direct = typeof task.batch_id === "string" ? task.batch_id.trim() : "";
  if (direct) return direct;
  const legacy = (task as { source_batch_id?: unknown }).source_batch_id;
  return typeof legacy === "string" ? legacy.trim() : "";
}

function findReconcilableTaskId(
  prep: DesktopPendingDownloadPreparation,
  tasks: readonly ApplicationTask[],
  claimedTaskIds?: ReadonlySet<string>,
): string | null {
  if (prep.status !== "preparing" || tasks.length === 0) return null;
  const hasBaselineSnapshot = Array.isArray(prep.baselineTaskIds);
  const baselineSet =
    hasBaselineSnapshot && prep.baselineTaskIds && prep.baselineTaskIds.length > 0
      ? new Set(prep.baselineTaskIds)
      : null;

  const explicitTaskId = typeof prep.createdTaskId === "string" ? prep.createdTaskId.trim() : "";
  if (explicitTaskId) {
    const matched = tasks.find(
      (task) =>
        task.task_id === explicitTaskId &&
        !baselineSet?.has(task.task_id) &&
        !claimedTaskIds?.has(task.task_id),
    );
    return matched ? matched.task_id : null;
  }

  const createdAtMs =
    typeof prep.createdAtMs === "number" && Number.isFinite(prep.createdAtMs)
      ? prep.createdAtMs
      : null;
  if (createdAtMs === null) return null;

  const prepDir = normalizePreparationOutputDir(prep.outputRoot);
  const prepBatchId = typeof prep.sourceBatchId === "string" ? prep.sourceBatchId.trim() : "";
  const prepFamilies = extractDatasetFamilies([prep.resourceId, prep.title]);
  if (!prepDir || prepFamilies.size === 0) return null;

  for (const task of tasks) {
    if (baselineSet?.has(task.task_id) || claimedTaskIds?.has(task.task_id)) {
      continue;
    }
    if (prepBatchId) {
      const taskBatchId = resolveTaskBatchId(task);
      if (taskBatchId !== prepBatchId) {
        continue;
      }
    }
    const rawTaskTs = task.created_at || "";
    const taskTsMs = rawTaskTs ? Date.parse(rawTaskTs) : NaN;
    if (!Number.isFinite(taskTsMs)) {
      continue;
    }
    const hasSubsecondPrecision = /T\d{2}:\d{2}:\d{2}\.\d+/.test(rawTaskTs);
    const minAllowedTaskTsMs =
      !hasSubsecondPrecision && hasBaselineSnapshot
        ? Math.floor(createdAtMs / 1_000) * 1_000
        : createdAtMs;
    if (taskTsMs < minAllowedTaskTsMs) {
      continue;
    }
    const taskDir = normalizePreparationOutputDir(taskOutputDir(task));
    if (!taskDir || prepDir !== taskDir) {
      continue;
    }
    const taskFamilies = extractDatasetFamilies([
      task.dataset,
      task.name,
      task.provider,
      task.source_provider_id,
      task.task_type,
    ]);
    for (const fam of prepFamilies) {
      if (taskFamilies.has(fam)) {
        return task.task_id;
      }
    }
  }
  return null;
}

/**
 * Returns true when an active `preparing` placeholder card corresponds to a real
 * task already present in `tasks` (either in the active queue or archived history).
 * Failed preparation cards (`status === "failed"`) are never auto-dismissed.
 */
export function shouldReconcilePendingPreparation(
  prep: DesktopPendingDownloadPreparation,
  tasks: readonly ApplicationTask[],
): boolean {
  return findReconcilableTaskId(prep, tasks) !== null;
}

/**
 * Reconciles active `preparing` placeholder cards against `tasks` with 1-to-1
 * task claiming so a single newly arrived task can never clear multiple
 * concurrent preparation cards targeting the same `(outputRoot, dataset)`.
 */
export function stampPendingPreparationCreatedTask(
  preparations: readonly DesktopPendingDownloadPreparation[],
  prepId: string,
  taskId: string,
  stampedAtMs = Date.now(),
): DesktopPendingDownloadPreparation[] {
  const cleanTaskId = taskId.trim();
  if (!cleanTaskId) return preparations as DesktopPendingDownloadPreparation[];
  let changed = false;
  const next = preparations.map((item) => {
    if (item.id !== prepId) return item;
    changed = true;
    return {
      ...item,
      phase: "committing" as const,
      createdTaskId: cleanTaskId,
      createdTaskStampedAtMs: stampedAtMs,
    };
  });
  return changed ? next : (preparations as DesktopPendingDownloadPreparation[]);
}

export function reconcilePendingPreparations(
  preparations: readonly DesktopPendingDownloadPreparation[],
  tasks: readonly ApplicationTask[],
  externallyClaimedTaskIds?: ReadonlySet<string>,
  nowMs = Date.now(),
): DesktopPendingDownloadPreparation[] {
  if (preparations.length === 0) {
    return preparations as DesktopPendingDownloadPreparation[];
  }
  const preparingItems = preparations.filter((item) => item.status === "preparing");
  if (preparingItems.length === 0) {
    return preparations as DesktopPendingDownloadPreparation[];
  }

  const claimedTaskIds = new Set<string>(externallyClaimedTaskIds ?? []);
  const newlyClaimedTaskIds: string[] = [];
  const reconciledPrepIds = new Set<string>();

  for (const prep of preparingItems) {
    const explicitTaskId = typeof prep.createdTaskId === "string" ? prep.createdTaskId.trim() : "";
    if (!explicitTaskId) continue;
    const matchedTaskId =
      tasks.length > 0 ? findReconcilableTaskId(prep, tasks, claimedTaskIds) : null;
    if (matchedTaskId) {
      claimedTaskIds.add(matchedTaskId);
      newlyClaimedTaskIds.push(matchedTaskId);
      reconciledPrepIds.add(prep.id);
    } else if (
      typeof prep.createdTaskStampedAtMs === "number" &&
      nowMs - prep.createdTaskStampedAtMs >= PREPARATION_HANDOFF_TIMEOUT_MS
    ) {
      reconciledPrepIds.add(prep.id);
    }
  }

  if (tasks.length > 0) {
    const heuristicItems = preparingItems
      .filter((prep) => {
        const explicitTaskId = typeof prep.createdTaskId === "string" ? prep.createdTaskId.trim() : "";
        return !explicitTaskId && !reconciledPrepIds.has(prep.id);
      })
      .slice()
      .sort(
        (a, b) =>
          (a.createdAtMs ?? Number.POSITIVE_INFINITY) - (b.createdAtMs ?? Number.POSITIVE_INFINITY),
      );

    for (const prep of heuristicItems) {
      const matchedTaskId = findReconcilableTaskId(prep, tasks, claimedTaskIds);
      if (matchedTaskId) {
        claimedTaskIds.add(matchedTaskId);
        newlyClaimedTaskIds.push(matchedTaskId);
        reconciledPrepIds.add(prep.id);
      }
    }
  }

  if (reconciledPrepIds.size === 0) {
    return preparations as DesktopPendingDownloadPreparation[];
  }

  return preparations
    .filter((item) => !reconciledPrepIds.has(item.id))
    .map((item) => {
      if (item.status !== "preparing" || newlyClaimedTaskIds.length === 0) {
        return item;
      }
      const existingBaseline = Array.isArray(item.baselineTaskIds) ? item.baselineTaskIds : [];
      const additions = newlyClaimedTaskIds.filter((id) => !existingBaseline.includes(id));
      if (additions.length === 0) {
        return item;
      }
      return {
        ...item,
        baselineTaskIds: [...existingBaseline, ...additions],
      };
    });
}

/**
 * Marks a pending download preparation as `"failed"` and upserts it back into
 * `prev` if it was no longer present, ensuring error details and `Retry` are
 * never silently lost.
 */
export function upsertFailedPendingPreparation(
  prev: readonly DesktopPendingDownloadPreparation[],
  fallback: DesktopPendingDownloadPreparation,
  patch: {
    error: string;
    actionAccountId?: AccountId | null;
    actionLabel?: string | null;
  },
): DesktopPendingDownloadPreparation[] {
  const applyPatch = (
    base: DesktopPendingDownloadPreparation,
  ): DesktopPendingDownloadPreparation => ({
    ...base,
    status: "failed",
    error: patch.error,
    ...(patch.actionAccountId ? { actionAccountId: patch.actionAccountId } : {}),
    ...(patch.actionLabel ? { actionLabel: patch.actionLabel } : {}),
  });
  if (prev.some((item) => item.id === fallback.id)) {
    return prev.map((item) => (item.id === fallback.id ? applyPatch(item) : item));
  }
  return [applyPatch(fallback), ...prev];
}

export interface DedicatedDownloadPreparationRunnerOptions {
  prepId: string;
  title: string;
  count: number;
  outputRoot: string;
  resourceId: string;
  snapshotBaselineTaskIds: () => readonly string[];
  setPendingPreparations: (
    updater: (
      prev: DesktopPendingDownloadPreparation[],
    ) => DesktopPendingDownloadPreparation[],
  ) => void;
  setDownloadBusy: (busy: boolean) => void;
  clearLastTriggerError: () => void;
  getLastTriggerError: () => string | null;
  fallbackErrorText: string;
  formatError: (cause: unknown) => string;
  resolveAccountAction: (
    errOrMsg: unknown,
    resourceId: string,
  ) => { actionAccountId?: AccountId | null; actionLabel?: string | null };
  execute: () => Promise<boolean | "deferred">;
  isMounted: () => boolean;
  isStaleContext: () => boolean;
  onSuccess: () => void;
  onErrorNotice: (message: string) => void;
}

/**
 * Runs a dedicated non-blocking download preparation (e.g. DEM or Orbit) with
 * an immediate optimistic `preparing` card, stale-context/unmount guards,
 * automatic cleanup on success, and `upsertFailedPendingPreparation` with
 * retry + account-action recovery on failure or exception.
 */
export function runDedicatedDownloadPreparation(
  options: DedicatedDownloadPreparationRunnerOptions,
): Promise<boolean> {
  let prepSettledAsFailed = false;
  const baselineTaskIds = options.snapshotBaselineTaskIds();
  const preparation: DesktopPendingDownloadPreparation = {
    id: options.prepId,
    title: options.title,
    count: options.count,
    outputRoot: options.outputRoot,
    status: "preparing",
    createdAtMs: Date.now(),
    baselineTaskIds,
    resourceId: options.resourceId,
    error: undefined,
    onRetry: () => {
      void runDedicatedDownloadPreparation(options);
    },
  };

  // Synchronously insert the optimistic card before any await so the Download
  // Drawer renders it on the very first frame.
  options.setPendingPreparations((prev) =>
    prev.some((item) => item.id === options.prepId)
      ? prev.map((item) => (item.id === options.prepId ? preparation : item))
      : [preparation, ...prev],
  );
  options.clearLastTriggerError();
  options.setDownloadBusy(true);

  return (async () => {
    try {
      const outcome = await options.execute();
      if (!options.isMounted()) return false;
      if (options.isStaleContext() || outcome === "deferred") {
        options.setPendingPreparations((prev) =>
          prev.filter((item) => item.id !== options.prepId),
        );
        return false;
      }
      const ok = Boolean(outcome);
      if (!ok) {
        const errMsg = options.getLastTriggerError() || options.fallbackErrorText;
        const accountAction = options.resolveAccountAction(errMsg, options.resourceId);
        prepSettledAsFailed = true;
        options.setPendingPreparations((prev) =>
          upsertFailedPendingPreparation(prev, preparation, {
            error: errMsg,
            actionAccountId: accountAction.actionAccountId,
            actionLabel: accountAction.actionLabel,
          }),
        );
        options.onErrorNotice(errMsg);
        return false;
      }
      options.setPendingPreparations((prev) =>
        prev.filter((item) => {
          if (item.id !== options.prepId) return true;
          return typeof item.createdTaskId === "string" && item.createdTaskId.trim().length > 0;
        }),
      );
      options.onSuccess();
      return true;
    } catch (cause) {
      if (!options.isMounted()) return false;
      if (options.isStaleContext()) {
        options.setPendingPreparations((prev) =>
          prev.filter((item) => item.id !== options.prepId),
        );
        return false;
      }
      const message =
        cause instanceof Error && cause.message.trim()
          ? cause.message.trim()
          : options.formatError(cause);
      const accountAction = options.resolveAccountAction(cause, options.resourceId);
      prepSettledAsFailed = true;
      options.setPendingPreparations((prev) =>
        upsertFailedPendingPreparation(prev, preparation, {
          error: message,
          actionAccountId: accountAction.actionAccountId,
          actionLabel: accountAction.actionLabel,
        }),
      );
      options.onErrorNotice(message);
      return false;
    } finally {
      if (!prepSettledAsFailed && options.isMounted()) {
        options.setPendingPreparations((prev) =>
          prev.filter((item) => {
            if (item.id !== options.prepId || item.status !== "preparing") return true;
            // Preserve placeholders stamped with createdTaskId so reconciliation
            // hands off atomically when the real task row mounts (zero flicker).
            return typeof item.createdTaskId === "string" && item.createdTaskId.trim().length > 0;
          }),
        );
      }
      if (options.isMounted()) {
        options.setDownloadBusy(false);
      }
    }
  })();
}
