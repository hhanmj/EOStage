import type {
  DesktopCoreRestoreSnapshot,
  DesktopNisarConfirmSubsetBatchTaskV2Request,
} from "./desktopShellBridge.ts";
import { projectCoreRestore } from "./coreRestoreProjection.ts";
import type { ApplicationTask } from "../shell/api/types.ts";

/**
 * Compare task output roots across Windows and POSIX representations without
 * altering the canonical path sent to the Store.
 */
export function sameNisarOutputRoot(left: string, right: string): boolean {
  const normalize = (value: string): string => {
    const trimmed = value.trim().replace(/\\/g, "/");
    const withoutTrailing =
      trimmed === "/" || /^[A-Za-z]:\/$/.test(trimmed)
        ? trimmed
        : trimmed.replace(/\/+$/, "");
    return /^[A-Za-z]:/.test(withoutTrailing)
      ? withoutTrailing[0]!.toLowerCase() + withoutTrailing.slice(1)
      : withoutTrailing;
  };
  return normalize(left) === normalize(right);
}

export type NisarSubsetSubmissionOutcome =
  | { ready: true; noticeTone: "neutral" | "danger"; noticeText: string }
  | { ready: false };

function outcomeForStatus(status: string): NisarSubsetSubmissionOutcome {
  if (status === "cancelled") {
    return { ready: false };
  }
  if (status === "paused" || status === "failed") {
    return {
      ready: true,
      noticeTone: "neutral",
      noticeText: "NISAR AOI 裁剪任务已创建，请在下载中心查看当前状态。",
    };
  }
  return {
    ready: true,
    noticeTone: "neutral",
    noticeText: "NISAR AOI 裁剪任务已创建并进入下载队列。",
  };
}

function matchesExpectedOverviewTask(
  task: ApplicationTask,
  expectedOutputRoot: string,
  minSelectedCount: number,
  maxSelectedCount: number,
): boolean {
  return (
    (task.output_dir === undefined ||
      sameNisarOutputRoot(task.output_dir, expectedOutputRoot)) &&
    task.items_count !== undefined &&
    task.items_count >= minSelectedCount &&
    task.items_count <= maxSelectedCount
  );
}

/**
 * Before retrying `startNewlyConfirmedTask` on a previously confirmed
 * submission, reconcile its current backend state via a fresh overview query.
 * Returns a ready outcome when the task already exists in an accepted active
 * or terminal state (`queued`, `running`, `completed`, `failed`) so callers
 * finish cleanly without issuing a failing start command.
 */
export async function reconcileConfirmedNisarSubmissionBeforeStart(params: {
  taskId: string;
  expectedOutputRoot: string;
  minSelectedCount: number;
  maxSelectedCount: number;
  readFreshOverviewTasks: () => Promise<ApplicationTask[]>;
}): Promise<NisarSubsetSubmissionOutcome | null> {
  const {
    taskId,
    expectedOutputRoot,
    minSelectedCount,
    maxSelectedCount,
    readFreshOverviewTasks,
  } = params;
  let freshTasks: ApplicationTask[];
  try {
    freshTasks = await readFreshOverviewTasks();
  } catch {
    return null;
  }
  const overviewTask = freshTasks.find((task) => task.task_id === taskId) ?? null;
  if (
    !overviewTask ||
    !matchesExpectedOverviewTask(overviewTask, expectedOutputRoot, minSelectedCount, maxSelectedCount)
  ) {
    return null;
  }
  if (
    overviewTask.status === "queued" ||
    overviewTask.status === "running" ||
    overviewTask.status === "completed" ||
    overviewTask.status === "failed"
  ) {
    return outcomeForStatus(overviewTask.status);
  }
  return null;
}

/**
 * Confirm that a newly created/started NISAR subset task is present in the
 * returned CoreRestore snapshot (or a genuinely fresh Download Center overview
 * query if CoreRestore projection rejects an unrelated record) and not
 * cancelled. Never trusts cached overview rows after a failed refresh.
 */
export async function verifyNisarSubsetTaskEnteredQueue(params: {
  snapshot: DesktopCoreRestoreSnapshot;
  taskId: string;
  expectedOutputRoot: string;
  minSelectedCount: number;
  maxSelectedCount: number;
  readFreshOverviewTasks: () => Promise<ApplicationTask[]>;
}): Promise<NisarSubsetSubmissionOutcome> {
  const {
    snapshot,
    taskId,
    expectedOutputRoot,
    minSelectedCount,
    maxSelectedCount,
    readFreshOverviewTasks,
  } = params;
  const projected = projectCoreRestore(snapshot);
  const readyTask = projected.ok
    ? projected.core.tasks.find((task) => task.task_id === taskId) ?? null
    : null;
  if (readyTask) {
    if (
      !sameNisarOutputRoot(readyTask.output_root, expectedOutputRoot) ||
      readyTask.selected_count < minSelectedCount ||
      readyTask.selected_count > maxSelectedCount
    ) {
      return { ready: false };
    }
    return outcomeForStatus(readyTask.status);
  }
  if (!projected.ok) {
    let freshTasks: ApplicationTask[];
    try {
      freshTasks = await readFreshOverviewTasks();
    } catch {
      return { ready: false };
    }
    const overviewTask = freshTasks.find((task) => task.task_id === taskId) ?? null;
    if (
      overviewTask &&
      matchesExpectedOverviewTask(overviewTask, expectedOutputRoot, minSelectedCount, maxSelectedCount)
    ) {
      return outcomeForStatus(overviewTask.status);
    }
  }
  return { ready: false };
}

export interface UnstartedNisarSubmission {
  sessionKey: string;
  taskId: string;
  createdAt: string;
  confirmedRequest: DesktopNisarConfirmSubsetBatchTaskV2Request | null;
  /** True once a submit call that may persist a paused task before starting it has been dispatched. */
  mayHavePersistedTask?: boolean;
}

export type AbandonNisarSubmissionResult =
  | { outcome: "none" }
  | { outcome: "cancelled"; noticeText: string }
  | { outcome: "already_active"; noticeText: string }
  | { outcome: "cancel_failed"; errorText: string };

/**
 * Clean up or reconcile a confirmed-but-unstarted NISAR subset retry task when
 * the user edits parameters or closes the modal. Only cancels tasks whose fresh
 * backend state is still `paused`; never cancels a task that has already
 * entered the queue/running/completed state and never silently discards a task
 * when fresh state lookup or cancellation fails.
 */
export async function abandonUnstartedNisarSubmission(params: {
  submission: UnstartedNisarSubmission | null;
  readFreshOverviewTasks: () => Promise<ApplicationTask[]>;
  cancelTask: (taskId: string, revision: number) => Promise<void>;
  refreshOverview: () => Promise<void>;
  onError?: (err: unknown) => string;
}): Promise<AbandonNisarSubmissionResult> {
  const { submission, readFreshOverviewTasks, cancelTask, refreshOverview, onError } = params;
  if (!submission?.confirmedRequest && !submission?.mayHavePersistedTask) {
    return { outcome: "none" };
  }
  const { taskId } = submission;
  let freshTasks: ApplicationTask[];
  try {
    freshTasks = await readFreshOverviewTasks();
  } catch (err) {
    await refreshOverview().catch(() => {});
    const reason = onError ? onError(err) : String(err);
    return {
      outcome: "cancel_failed",
      errorText: `无法确认已创建但未启动的 NISAR 裁剪任务状态（${reason}），请在下载中心检查后再试。`,
    };
  }
  const task = freshTasks.find((candidate) => candidate.task_id === taskId) ?? null;
  if (!task) {
    await refreshOverview().catch(() => {});
    return { outcome: "none" };
  }
  if (task.status === "cancelled") {
    await refreshOverview().catch(() => {});
    return {
      outcome: "cancelled",
      noticeText: "已清理未启动的 NISAR AOI 裁剪任务。",
    };
  }
  if (task.status === "queued" || task.status === "running" || task.status === "completed") {
    await refreshOverview().catch(() => {});
    return {
      outcome: "already_active",
      noticeText: "上一笔 NISAR AOI 裁剪任务已进入下载队列，请在下载中心查看。",
    };
  }
  if (task.status === "failed") {
    await refreshOverview().catch(() => {});
    return {
      outcome: "already_active",
      noticeText: "上一笔 NISAR AOI 裁剪任务已存在，请在下载中心查看当前状态。",
    };
  }
  if (task.status === "paused") {
    if (typeof task.revision !== "number" || !Number.isInteger(task.revision) || task.revision < 0) {
      await refreshOverview().catch(() => {});
      return {
        outcome: "cancel_failed",
        errorText: "无法自动取消已确认但未启动的 NISAR 裁剪任务（缺少有效修订号），请在下载中心手动处理。",
      };
    }
    try {
      await cancelTask(taskId, task.revision);
      await refreshOverview().catch(() => {});
      return {
        outcome: "cancelled",
        noticeText: "已取消未启动的 NISAR AOI 裁剪任务。",
      };
    } catch (err) {
      await refreshOverview().catch(() => {});
      const reason = onError ? onError(err) : String(err);
      return {
        outcome: "cancel_failed",
        errorText: `无法自动取消已确认但未启动的 NISAR 裁剪任务（${reason}），请在下载中心手动处理。`,
      };
    }
  }
  await refreshOverview().catch(() => {});
  return {
    outcome: "cancel_failed",
    errorText: "无法确认已创建但未启动的 NISAR 裁剪任务状态，请在下载中心手动处理。",
  };
}
