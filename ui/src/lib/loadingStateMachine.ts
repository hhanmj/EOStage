import { t, translate } from "../i18n/index.ts";
/**
 * Pure, framework-free state math for loading/waiting rhythms:
 * - 300ms delay / 500ms minimum hold gate (prevents sub-300ms flicker)
 * - Integer full-turn rotation timing (>=640ms/turn so refresh icons finish at rest)
 * - Counted long-work ETA ("估算中…" <1s, formatted remaining time >=1s)
 */

export const LOADING_DELAY_MS = 300;
export const LOADING_MIN_VISIBLE_MS = 500;
export const REFRESH_TURN_MS = 640;
export const LONG_WORK_ENTRY_DELAY_MS = 400;
export const LONG_WORK_REASSURE_MS = 10_000;
export const ETA_WARMUP_MS = 1_000;

/**
 * Computes remaining hold time in ms when `active` stops after the loader has
 * already become visible at `shownAtMs`. Ensures total visible time >= minVisibleMs.
 */
export function computeRemainingVisibleHoldMs(
  shownAtMs: number,
  nowMs: number,
  minVisibleMs: number = LOADING_MIN_VISIBLE_MS
): number {
  const visibleElapsed = Math.max(0, nowMs - shownAtMs);
  return Math.max(0, minVisibleMs - visibleElapsed);
}

/**
 * Computes how many milliseconds remain until an action icon completes an exact
 * integer number of `turnMs` rotations (at least one full turn even for instant answers).
 */
export function computeFullTurnStopMs(
  startedAtMs: number,
  nowMs: number,
  turnMs: number = REFRESH_TURN_MS
): number {
  if (turnMs <= 0) return 0;
  const elapsed = Math.max(0, nowMs - startedAtMs);
  if (elapsed < turnMs) {
    return turnMs - elapsed;
  }
  const remainder = elapsed % turnMs;
  return remainder === 0 ? 0 : turnMs - remainder;
}

export interface EtaEstimateInput {
  startedAtMs: number;
  nowMs: number;
  completed?: number | null;
  total?: number | null;
  ratePerSecond?: number | null;
  baselineCompleted?: number | null;
}

export interface EtaEstimateResult {
  kind: "hidden" | "estimating" | "eta";
  secondsLeft: number | null;
  textZh: string;
}

export function formatTaskEta(result: EtaEstimateResult): string {
  if (result.kind === "hidden") return "";
  return result.secondsLeft === null ? t("downloads.row.etaEstimating") : formatEtaSeconds(result.secondsLeft, t);
}

export function formatEtaSecondsZh(seconds: number): string {
  return formatEtaSeconds(seconds, (key, values) => translate("zh-CN", key, values));
}

function formatEtaSeconds(seconds: number, tr: typeof t): string {
  const safe = Math.max(1, Math.ceil(seconds));
  if (safe < 60) {
    return tr("downloads.row.etaSeconds", { safe });
  }
  const totalMinutes = Math.floor(safe / 60);
  const remSeconds = safe % 60;
  if (totalMinutes < 60) {
    return remSeconds > 0 && totalMinutes < 10
      ? tr("downloads.row.etaMinutesSeconds", { totalMinutes, remSeconds })
      : tr("downloads.row.etaMinutes", { totalMinutes });
  }
  const hours = Math.floor(totalMinutes / 60);
  if (hours >= 24) {
    const days = Math.floor(hours / 24);
    const remHours = hours % 24;
    return remHours > 0 ? tr("downloads.row.etaDaysHours", { days, remHours }) : tr("downloads.row.etaDays", { days });
  }
  const remMinutes = totalMinutes % 60;
  return remMinutes > 0 ? tr("downloads.row.etaHoursMinutes", { hours, remMinutes }) : tr("downloads.row.etaHours", { hours });
}

/**
 * Estimates time left for counted progress (bytes or items).
 * Shows "估算中…" during the first 1 second (or before measurable rate), then
 * returns remaining seconds & formatted text.
 *
 * When `ratePerSecond` is a finite number <= 0 (or non-finite number), it is treated
 * as authoritative zero live speed and immediately returns "估算中…".
 * Only when `ratePerSecond` is null/undefined (e.g. item-count or LongWork progress
 * without byte-rate telemetry) is fallback rate derived from strictly positive
 * progress completed since `baselineCompleted` in the current session.
 */
export function estimateRemainingEta(input: EtaEstimateInput): EtaEstimateResult {
  const { startedAtMs, nowMs, completed, total, ratePerSecond, baselineCompleted } = input;
  if (total == null || !Number.isFinite(total) || total <= 0) {
    return { kind: "hidden", secondsLeft: null, textZh: "" };
  }
  const done = completed != null && Number.isFinite(completed) ? Math.max(0, completed) : 0;
  if (done >= total) {
    return { kind: "hidden", secondsLeft: 0, textZh: "" };
  }

  const elapsedMs = Math.max(0, nowMs - startedAtMs);
  if (elapsedMs < ETA_WARMUP_MS) {
    return { kind: "estimating", secondsLeft: null, textZh: "估算中…" };
  }

  if (typeof ratePerSecond === "number") {
    if (!Number.isFinite(ratePerSecond) || ratePerSecond <= 0) {
      return { kind: "estimating", secondsLeft: null, textZh: "估算中…" };
    }
    const remainingUnits = total - done;
    const secondsLeft = Math.max(1, Math.ceil(remainingUnits / ratePerSecond));
    return {
      kind: "eta",
      secondsLeft,
      textZh: formatEtaSecondsZh(secondsLeft),
    };
  }

  const baseline =
    baselineCompleted != null && Number.isFinite(baselineCompleted)
      ? Math.max(0, Math.min(done, baselineCompleted))
      : 0;
  const sessionDelta = Math.max(0, done - baseline);
  const measuredRate = sessionDelta > 0 ? sessionDelta / (elapsedMs / 1000) : 0;

  if (!Number.isFinite(measuredRate) || measuredRate <= 0) {
    return { kind: "estimating", secondsLeft: null, textZh: "估算中…" };
  }

  const remainingUnits = total - done;
  const secondsLeft = Math.max(1, Math.ceil(remainingUnits / measuredRate));
  return {
    kind: "eta",
    secondsLeft,
    textZh: formatEtaSecondsZh(secondsLeft),
  };
}

export interface TaskEtaLike {
  task_id: string;
  status: string;
  done_bytes: number;
  total_bytes?: number | null;
  bytes_reported?: false;
  bytes_per_second?: number;
  items_count?: number;
  completed_items_count?: number;
}

export interface TaskEtaBaseline {
  doneBytes?: number | null;
  completedItems?: number | null;
}

/**
 * Estimates remaining ETA for a running download/transfer task from bytes first
 * (when reliable total_bytes exists) and falls back to item count (>1 items).
 */
export function estimateDownloadTaskEta(
  task: TaskEtaLike,
  runningStartedAtMs: number | null,
  nowMs: number,
  baseline?: TaskEtaBaseline
): EtaEstimateResult {
  if (task.status !== "running" || runningStartedAtMs == null) {
    return { kind: "hidden", secondsLeft: null, textZh: "" };
  }
  const hasBytes =
    typeof task.total_bytes === "number" &&
    task.total_bytes > 0 &&
    task.bytes_reported !== false;
  if (hasBytes) {
    return estimateRemainingEta({
      startedAtMs: runningStartedAtMs,
      nowMs,
      completed: task.done_bytes,
      total: task.total_bytes,
      ratePerSecond:
        typeof task.bytes_per_second === "number" ? task.bytes_per_second : null,
      baselineCompleted: baseline?.doneBytes ?? 0,
    });
  }
  if (typeof task.items_count === "number" && task.items_count > 1) {
    return estimateRemainingEta({
      startedAtMs: runningStartedAtMs,
      nowMs,
      completed: task.completed_items_count ?? 0,
      total: task.items_count,
      baselineCompleted: baseline?.completedItems ?? 0,
    });
  }
  return { kind: "hidden", secondsLeft: null, textZh: "" };
}
