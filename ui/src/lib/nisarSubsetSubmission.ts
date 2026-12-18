import type { DesktopCoreRestoreSnapshot } from "./desktopShellBridge.ts";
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

/**
 * Confirm that a newly created/started NISAR subset task is present in the
 * returned CoreRestore snapshot (or Download Center overview if CoreRestore
 * projection rejects an unrelated record) and not cancelled.
 */
export async function verifyNisarSubsetTaskEnteredQueue(params: {
  snapshot: DesktopCoreRestoreSnapshot;
  taskId: string;
  expectedOutputRoot: string;
  minSelectedCount: number;
  maxSelectedCount: number;
  refreshOverview: () => Promise<void>;
  getLatestOverviewTasks: () => ApplicationTask[] | null;
}): Promise<NisarSubsetSubmissionOutcome> {
  const {
    snapshot,
    taskId,
    expectedOutputRoot,
    minSelectedCount,
    maxSelectedCount,
    refreshOverview,
    getLatestOverviewTasks,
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
    await refreshOverview().catch(() => {});
    const overviewTask = getLatestOverviewTasks()?.find((task) => task.task_id === taskId) ?? null;
    if (
      overviewTask &&
      (overviewTask.output_dir === undefined ||
        sameNisarOutputRoot(overviewTask.output_dir, expectedOutputRoot)) &&
      overviewTask.items_count !== undefined &&
      overviewTask.items_count >= minSelectedCount &&
      overviewTask.items_count <= maxSelectedCount
    ) {
      return outcomeForStatus(overviewTask.status);
    }
  }
  return { ready: false };
}
