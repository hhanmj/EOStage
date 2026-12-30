import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  hyp3RefreshAccountAndCosts,
  hyp3SyncJobs,
  isHyp3UnauthorizedError,
  type Hyp3AccountAndCosts,
  type Hyp3Deployment,
  type Hyp3EarthdataReadiness,
  type Hyp3StatusCode,
  type Hyp3TrackedJob,
} from "@/shell/api/hyp3";

export const HYP3_BG_POLL_BASE_MS = 30_000;
export const HYP3_BG_POLL_MAX_BACKOFF_MS = 240_000;

export interface Hyp3JobTransitionSummary {
  succeededCount: number;
  failedCount: number;
  lastSucceededIds: string[];
  lastFailedIds: string[];
}

export interface Hyp3BackgroundStatus {
  activeCount: number;
  unreadSucceeded: number;
  unreadFailed: number;
  authPaused: boolean;
  lastSyncedAt: string | null;
}

export interface UseHyp3BackgroundMonitorOptions {
  jobs: readonly Hyp3TrackedJob[];
  /** Set true after initial local state snapshot finishes loading so historical jobs do not emit fake completion alerts. */
  initialized: boolean;
  deployment: Hyp3Deployment;
  readiness: Hyp3EarthdataReadiness;
  /** Pause the background timer while foreground Hyp3JobsPanel is already polling. */
  paused?: boolean;
  /** True while the user is actively viewing Hyp3JobsPanel in either classic Step 02 or workbench l2_hyp3_cloud_jobs. */
  viewingJobsPanel?: boolean;
  /** Base polling interval in milliseconds (default 30s). */
  baseIntervalMs?: number;
  /** Maximum exponential backoff delay in milliseconds (default 240s). */
  maxBackoffMs?: number;
  onJobsSynced: (jobs: Hyp3TrackedJob[]) => void;
  onAccountSynced?: (account: Hyp3AccountAndCosts | null) => void;
  onJobTransitions?: (summary: Hyp3JobTransitionSummary) => void;
  syncFn?: typeof hyp3SyncJobs;
  refreshAccountFn?: typeof hyp3RefreshAccountAndCosts;
}

function isNonTerminalStatus(status: Hyp3StatusCode): boolean {
  return status === "PENDING" || status === "RUNNING";
}

function jobKey(item: Hyp3TrackedJob): string {
  return `${item.deployment}:${item.job.job_id}`;
}

export function useHyp3BackgroundMonitor({
  jobs,
  initialized,
  deployment,
  readiness,
  paused = false,
  viewingJobsPanel = false,
  baseIntervalMs = HYP3_BG_POLL_BASE_MS,
  maxBackoffMs = HYP3_BG_POLL_MAX_BACKOFF_MS,
  onJobsSynced,
  onAccountSynced,
  onJobTransitions,
  syncFn = hyp3SyncJobs,
  refreshAccountFn = hyp3RefreshAccountAndCosts,
}: UseHyp3BackgroundMonitorOptions): Hyp3BackgroundStatus & {
  clearUnread: () => void;
} {
  const [unreadSucceeded, setUnreadSucceeded] = useState(0);
  const [unreadFailed, setUnreadFailed] = useState(0);
  const [authPaused, setAuthPaused] = useState(false);
  const [lastSyncedAt, setLastSyncedAt] = useState<string | null>(null);

  const prevStatusRef = useRef<Map<string, Hyp3StatusCode>>(new Map());
  const seededRef = useRef(false);
  const backoffMsRef = useRef(baseIntervalMs);
  const generationRef = useRef(0);
  const mountedRef = useRef(true);
  const accountRefreshEpochRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      accountRefreshEpochRef.current += 1;
    };
  }, []);

  useEffect(() => {
    accountRefreshEpochRef.current += 1;
  }, [deployment]);

  const onJobsSyncedRef = useRef(onJobsSynced);
  onJobsSyncedRef.current = onJobsSynced;
  const onAccountSyncedRef = useRef(onAccountSynced);
  onAccountSyncedRef.current = onAccountSynced;
  const onJobTransitionsRef = useRef(onJobTransitions);
  onJobTransitionsRef.current = onJobTransitions;
  const syncFnRef = useRef(syncFn);
  syncFnRef.current = syncFn;
  const refreshAccountFnRef = useRef(refreshAccountFn);
  refreshAccountFnRef.current = refreshAccountFn;

  const activeCount = useMemo(
    () =>
      jobs.filter(
        (item) =>
          item.deployment === deployment && isNonTerminalStatus(item.job.status_code),
      ).length,
    [jobs, deployment],
  );

  // Detect live PENDING/RUNNING -> SUCCEEDED/FAILED transitions from either foreground or background syncs.
  useEffect(() => {
    if (!initialized) return;
    const prevMap = prevStatusRef.current;
    if (!seededRef.current) {
      prevMap.clear();
      for (const item of jobs) {
        prevMap.set(jobKey(item), item.job.status_code);
      }
      seededRef.current = true;
      return;
    }

    const lastSucceededIds: string[] = [];
    const lastFailedIds: string[] = [];
    // Incremental merge keeps baselines for previously tracked jobs if a partial snapshot ever arrives.
    const nextMap = new Map<string, Hyp3StatusCode>(prevMap);
    for (const item of jobs) {
      const key = jobKey(item);
      const nextStatus = item.job.status_code;
      const prevStatus = prevMap.get(key);
      nextMap.set(key, nextStatus);
      if (
        item.deployment === deployment &&
        prevStatus &&
        isNonTerminalStatus(prevStatus)
      ) {
        if (nextStatus === "SUCCEEDED") {
          lastSucceededIds.push(item.job.job_id);
        } else if (nextStatus === "FAILED") {
          lastFailedIds.push(item.job.job_id);
        }
      }
    }
    prevStatusRef.current = nextMap;

    // Suppress unread badge increments and background redirect toasts when the user is already viewing the Jobs panel.
    if (!viewingJobsPanel && (lastSucceededIds.length > 0 || lastFailedIds.length > 0)) {
      if (lastSucceededIds.length > 0) {
        setUnreadSucceeded((prev) => prev + lastSucceededIds.length);
      }
      if (lastFailedIds.length > 0) {
        setUnreadFailed((prev) => prev + lastFailedIds.length);
      }
      onJobTransitionsRef.current?.({
        succeededCount: lastSucceededIds.length,
        failedCount: lastFailedIds.length,
        lastSucceededIds,
        lastFailedIds,
      });
    }
  }, [jobs, initialized, deployment, viewingJobsPanel]);

  // Reset auth-paused & backoff when deployment or readiness changes.
  useEffect(() => {
    setAuthPaused(false);
    backoffMsRef.current = baseIntervalMs;
  }, [deployment, readiness, baseIntervalMs]);

  // Reset unread indicators once user is actively viewing the Jobs panel.
  const clearUnread = useCallback(() => {
    setUnreadSucceeded(0);
    setUnreadFailed(0);
  }, []);

  useEffect(() => {
    if (viewingJobsPanel) {
      clearUnread();
    }
  }, [viewingJobsPanel, clearUnread]);

  // Resilient generation-guarded background polling loop with exponential backoff.
  useEffect(() => {
    if (
      !initialized ||
      paused ||
      readiness !== "ready" ||
      activeCount === 0 ||
      authPaused
    ) {
      return;
    }

    let cancelled = false;
    let inFlight = false;
    let timerId: number | null = null;
    const effectGen = ++generationRef.current;

    const scheduleNext = (delayMs: number) => {
      if (cancelled || generationRef.current !== effectGen) return;
      timerId = window.setTimeout(() => {
        void runTick();
      }, delayMs);
    };

    const runTick = async () => {
      if (cancelled || generationRef.current !== effectGen || inFlight) {
        return;
      }
      inFlight = true;
      try {
        const res = await syncFnRef.current(deployment, null);
        if (cancelled || generationRef.current !== effectGen) return;
        backoffMsRef.current = baseIntervalMs;
        setAuthPaused(false);
        setLastSyncedAt(new Date().toISOString());
        const accountRefreshEpoch = accountRefreshEpochRef.current;
        onJobsSyncedRef.current(res.jobs);

        const stillActive = res.jobs.some(
          (item) =>
            item.deployment === deployment && isNonTerminalStatus(item.job.status_code),
        );
        if (!stillActive) {
          // Refresh account credits once after active jobs finish so header credits stay accurate.
          // Guard with unmount/deployment epoch (decoupled from activeCount effect cleanup, which
          // immediately fires when onJobsSynced drops activeCount from >0 to 0).
          refreshAccountFnRef
            .current(deployment)
            .then((acc) => {
              if (mountedRef.current && accountRefreshEpochRef.current === accountRefreshEpoch) {
                onAccountSyncedRef.current?.(acc);
              }
            })
            .catch(() => {});
          return;
        }
        scheduleNext(baseIntervalMs);
      } catch (err) {
        if (cancelled || generationRef.current !== effectGen) return;
        if (isHyp3UnauthorizedError(err)) {
          setAuthPaused(true);
          return;
        }
        const nextDelay = Math.min(backoffMsRef.current * 2, maxBackoffMs);
        backoffMsRef.current = nextDelay;
        scheduleNext(nextDelay);
      } finally {
        inFlight = false;
      }
    };

    scheduleNext(baseIntervalMs);

    return () => {
      cancelled = true;
      if (generationRef.current === effectGen) {
        generationRef.current += 1;
      }
      if (timerId !== null) {
        window.clearTimeout(timerId);
      }
    };
  }, [
    initialized,
    paused,
    readiness,
    activeCount,
    authPaused,
    deployment,
    baseIntervalMs,
    maxBackoffMs,
  ]);

  return {
    activeCount,
    unreadSucceeded,
    unreadFailed,
    authPaused,
    lastSyncedAt,
    clearUnread,
  };
}
