import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Cloud,
  Download,
  Eye,
  FolderOpen,
  Loader2,
  Map as MapIcon,
  RefreshCw,
  Search,
  XCircle,
} from "lucide-react";
import { InsarAssistantTrigger } from "./InsarAssistantTrigger";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { pickDirectory } from "@/lib/bridge";
import { extractPairDatesFromFilename } from "@/lib/insarMintpyPlot";
import { formatBytes } from "@/shell/api/rowProjection";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";
import { EmptyState } from "@/components/ui/EmptyState";
import { EmptyStateIcon } from "@/components/ui/EmptyStateVisuals";
import {
  computeExpirationBadge,
  extractHyp3ErrorMessage,
  hyp3CancelDownload,
  hyp3DownloadFile,
  hyp3GetState,
  hyp3InspectLocalProduct,
  hyp3OpenOutputDir,
  hyp3RefreshAccountAndCosts,
  hyp3SavePrefs,
  hyp3SyncJobs,
  isHyp3UnauthorizedError,
  type Hyp3Deployment,
  type Hyp3AccountAndCosts,
  type Hyp3DownloadProgress,
  type Hyp3EarthdataReadiness,
  type Hyp3LocalProductDetails,
  type Hyp3Prefs,
  type Hyp3StatusCode,
  type Hyp3TrackedJob,
  type Hyp3UserProfile,
} from "@/shell/api/hyp3";

export interface Hyp3JobsPanelProps {
  active: boolean;
  /** Parent-owned live deployment; keeps the panel in sync without stale prefs. */
  deployment?: Hyp3Deployment;
  hideHeader?: boolean;
  onOpenAccountSettings?: () => void;
  onDownloadCompleted?: () => void;
  onSendToInversion?: (batchName: string, jobs: Hyp3TrackedJob[]) => void;
  /** Open a downloaded single-pair INSAR_GAMMA / INSAR_ISCE_BURST job directly on the D-InSAR map. */
  onOpenDinsarMap?: (job: Hyp3TrackedJob, savedPath: string) => void | Promise<void>;
  /** Job ID currently preparing for D-InSAR map visualization. */
  openingDinsarJobId?: string | null;
  /** WS2: keep the parent-owned job list in sync after every local load / remote sync. */
  onJobsChange?: (jobs: Hyp3TrackedJob[]) => void;
  /** WS2: keep the parent-owned account/credits in sync after a remote sync. */
  onAccountChange?: (account: Hyp3AccountAndCosts | null) => void;
  /** Open the docked InSAR Assistant to diagnose a failed HyP3 job. */
  onDiagnoseFailedJob?: (job: Hyp3TrackedJob) => void;
  /** Reports whether this panel's foreground 15s remote polling interval is currently active. */
  onPollingActiveChange?: (polling: boolean) => void;
}

type JobFilter = "all" | "active" | "succeeded" | "failed";

function extractSortablePairKey(tracked: Hyp3TrackedJob): string | null {
  for (const file of tracked.job.files ?? []) {
    const parsed = extractPairDatesFromFilename(file.filename);
    if (parsed) {
      return `${parsed.refDate}_${parsed.secDate}`;
    }
  }
  const granules = (tracked.job.job_parameters as { granules?: unknown } | undefined)?.granules;
  if (Array.isArray(granules) && granules.length >= 2) {
    const joined = granules.filter((g): g is string => typeof g === "string").join("_");
    const parsed = extractPairDatesFromFilename(joined);
    if (parsed) {
      return `${parsed.refDate}_${parsed.secDate}`;
    }
  }
  return null;
}

/**
 * Deterministic chronological ordering for HyP3 jobs:
 * 1. When both jobs have SAR pair dates, sort by refDate then secDate ascending
 *    so interferogram pairs read chronologically from earliest to latest.
 * 2. Otherwise fall back to request_time descending (newest first), then job_id.
 */
export function compareHyp3TrackedJobsChronologically(
  a: Hyp3TrackedJob,
  b: Hyp3TrackedJob,
): number {
  const pairA = extractSortablePairKey(a);
  const pairB = extractSortablePairKey(b);
  if (pairA && pairB && pairA !== pairB) {
    return pairA.localeCompare(pairB);
  }
  if (pairA && !pairB) return -1;
  if (!pairA && pairB) return 1;
  const reqA = a.job.request_time ?? "";
  const reqB = b.job.request_time ?? "";
  if (reqA !== reqB) {
    return reqB.localeCompare(reqA);
  }
  return a.job.job_id.localeCompare(b.job.job_id);
}

function mergeTrackedJobs(
  existing: readonly Hyp3TrackedJob[],
  incoming: readonly Hyp3TrackedJob[],
): Hyp3TrackedJob[] {
  const byKey = new Map<string, Hyp3TrackedJob>();
  for (const item of existing) {
    byKey.set(`${item.deployment}:${item.job.job_id}`, item);
  }
  for (const item of incoming) {
    byKey.set(`${item.deployment}:${item.job.job_id}`, item);
  }
  return Array.from(byKey.values());
}

export function Hyp3JobsPanel({
  active,
  deployment,
  hideHeader = false,
  onOpenAccountSettings,
  onDownloadCompleted,
  onSendToInversion,
  onOpenDinsarMap,
  openingDinsarJobId = null,
  onJobsChange,
  onAccountChange,
  onDiagnoseFailedJob,
  onPollingActiveChange,
}: Hyp3JobsPanelProps) {
  const { t } = useI18n();
  const [readiness, setReadiness] = useState<Hyp3EarthdataReadiness>("missing");
  const [prefs, setPrefs] = useState<Hyp3Prefs>({
    deployment: "basic",
    default_output_dir: null,
  });
  const activeDeployment = deployment ?? prefs.deployment;
  const [jobs, setJobs] = useState<Hyp3TrackedJob[]>([]);
  const jobsRef = useRef<Hyp3TrackedJob[]>([]);
  jobsRef.current = jobs;
  const [activeDownloads, setActiveDownloads] = useState<Hyp3DownloadProgress[]>([]);
  const [userProfile, setUserProfile] = useState<Hyp3UserProfile | null>(null);
  const [filter, setFilter] = useState<JobFilter>("all");
  const [searchText, setSearchText] = useState("");
  const [remoteNameFilter, setRemoteNameFilter] = useState("");
  const [syncTruncated, setSyncTruncated] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [unauthorizedStopped, setUnauthorizedStopped] = useState(false);
  const [batchQueue, setBatchQueue] = useState<Array<{ jobId: string; filename: string }>>([]);
  const [inspectedByKey, setInspectedByKey] = useState<Record<string, Hyp3LocalProductDetails>>({});
  const [inspectExpandedByKey, setInspectExpandedByKey] = useState<Record<string, boolean>>({});
  const [inspectLoadingKey, setInspectLoadingKey] = useState<string | null>(null);
  const [inspectErrorByKey, setInspectErrorByKey] = useState<Record<string, string>>({});
  const [collapsedBatches, setCollapsedBatches] = useState<Record<string, boolean>>({});
  const batchDispatchingRef = useRef(false);
  const showSyncSpinner = useDelayedFlag(syncing, 300);

  const completedKeysRef = useRef<Set<string>>(new Set());
  // De-dupe parent job notifications by a stable signature so a parent re-render
  // (or a redundant local getState) cannot bounce back into a setState loop.
  const lastReportedJobsSigRef = useRef<string | null>(null);
  const reportJobs = useCallback(
    (next: Hyp3TrackedJob[]) => {
      if (!onJobsChange) return;
      const signature = next
        .map(
          (item) =>
            `${item.deployment}|${item.job.job_id}|${item.job.status_code}|${item.last_synced_at}`,
        )
        .join("\n");
      if (signature === lastReportedJobsSigRef.current) return;
      lastReportedJobsSigRef.current = signature;
      onJobsChange(next);
    },
    [onJobsChange],
  );

  const applySnapshot = useCallback(
    (snap: {
      earthdata_readiness: Hyp3EarthdataReadiness;
      prefs: Hyp3Prefs;
      jobs: Hyp3TrackedJob[];
      active_downloads: Hyp3DownloadProgress[];
    }) => {
      setReadiness(snap.earthdata_readiness);
      setPrefs({ ...snap.prefs, ...(deployment ? { deployment } : {}) });
      setJobs(snap.jobs);
      setActiveDownloads(snap.active_downloads);
      reportJobs(snap.jobs);

      let sawNewComplete = false;
      for (const dl of snap.active_downloads) {
        const key = `${dl.deployment}:${dl.job_id}:${dl.filename}`;
        if (dl.status === "downloading") {
          completedKeysRef.current.delete(key);
        } else if (dl.status === "completed" && !completedKeysRef.current.has(key)) {
          completedKeysRef.current.add(key);
          sawNewComplete = true;
        }
      }
      if (sawNewComplete) {
        onDownloadCompleted?.();
      }
    },
    [deployment, onDownloadCompleted, reportJobs]
  );

  useEffect(() => {
    if (!deployment) return;
    setPrefs((prev) =>
      prev.deployment === deployment ? prev : { ...prev, deployment }
    );
  }, [deployment]);

  const loadLocalState = useCallback(async () => {
    try {
      const snap = await hyp3GetState();
      applySnapshot(snap);
    } catch (err) {
      setErrorMsg(extractHyp3ErrorMessage(err));
    }
  }, [applySnapshot]);

  useEffect(() => {
    if (!active) return;
    void loadLocalState();
  }, [active, loadLocalState]);

  const handleSync = useCallback(
    async (targetDeployment: Hyp3Deployment, nameFilterOverride?: string | null) => {
      setSyncing(true);
      setErrorMsg(null);
      const effectiveName = (nameFilterOverride ?? "").trim() || null;
      try {
        const [syncRes, accountRes] = await Promise.all([
          hyp3SyncJobs(targetDeployment, effectiveName),
          hyp3RefreshAccountAndCosts(targetDeployment).catch(() => null),
        ]);
        if (effectiveName !== null) {
          // Project-filtered sync returns only the matching subset from backend;
          // fetch the full persisted store and merge incoming updates so other
          // running batches stay tracked by the parent and background monitor.
          const fullSnap = await hyp3GetState().catch(() => null);
          const mergedJobs = mergeTrackedJobs(
            fullSnap?.jobs ?? jobsRef.current,
            syncRes.jobs,
          );
          setJobs(mergedJobs);
          reportJobs(mergedJobs);
        } else {
          setJobs(syncRes.jobs);
          reportJobs(syncRes.jobs);
        }
        setSyncTruncated(Boolean(syncRes.truncated));
        if (accountRes) {
          setUserProfile(accountRes.user);
          onAccountChange?.(accountRes);
        }
        setUnauthorizedStopped(false);
      } catch (err) {
        setErrorMsg(extractHyp3ErrorMessage(err));
        if (isHyp3UnauthorizedError(err)) {
          setUnauthorizedStopped(true);
        }
      } finally {
        setSyncing(false);
      }
    },
    [onAccountChange, reportJobs]
  );

  const hasNonTerminalJobs = useMemo(
    () =>
      jobs.some(
        (item) =>
          item.deployment === activeDeployment &&
          (item.job.status_code === "PENDING" || item.job.status_code === "RUNNING")
      ),
    [jobs, activeDeployment]
  );

  const hasActiveDownloads = useMemo(
    () => activeDownloads.some((d) => d.status === "downloading"),
    [activeDownloads]
  );

  const isRemotePollingActive =
    active && readiness === "ready" && hasNonTerminalJobs && !unauthorizedStopped;

  useEffect(() => {
    onPollingActiveChange?.(isRemotePollingActive);
    return () => {
      onPollingActiveChange?.(false);
    };
  }, [isRemotePollingActive, onPollingActiveChange]);

  // 15s smart remote polling ONLY while mounted/active, Earthdata ready, non-terminal jobs exist, and not 401
  useEffect(() => {
    if (!isRemotePollingActive) {
      return;
    }
    const timer = window.setInterval(() => {
      void handleSync(activeDeployment);
    }, 15000);
    return () => window.clearInterval(timer);
  }, [isRemotePollingActive, handleSync, activeDeployment]);

  // Fast 1s local state refresh ONLY while a file download is actively streaming
  useEffect(() => {
    if (!active || !hasActiveDownloads) return;
    const timer = window.setInterval(() => {
      void loadLocalState();
    }, 1000);
    return () => window.clearInterval(timer);
  }, [active, hasActiveDownloads, loadLocalState]);

  const handleBrowseOutputDir = async () => {
    setErrorMsg(null);
    const picked = await pickDirectory(t("panels.hyp3.defaultDirLabel"));
    if (!picked?.ok || !picked.path) return;
    try {
      const saved = await hyp3SavePrefs({
        ...prefs,
        deployment: activeDeployment,
        default_output_dir: picked.path,
      });
      setPrefs(saved);
    } catch (err) {
      setErrorMsg(extractHyp3ErrorMessage(err));
    }
  };

  const handleStartDownload = async (jobId: string, filename: string) => {
    setErrorMsg(null);
    try {
      let dir = prefs.default_output_dir;
      if (!dir) {
        const picked = await pickDirectory(t("panels.hyp3.defaultDirLabel"));
        if (!picked?.ok || !picked.path) return;
        const saved = await hyp3SavePrefs({
          ...prefs,
          deployment: activeDeployment,
          default_output_dir: picked.path,
        });
        setPrefs(saved);
        dir = saved.default_output_dir;
      }
      await hyp3DownloadFile(activeDeployment, jobId, filename, dir);
      await loadLocalState();
    } catch (err) {
      setErrorMsg(extractHyp3ErrorMessage(err));
    }
  };

  const handleCancelDownload = async (jobId: string, filename: string) => {
    try {
      await hyp3CancelDownload(activeDeployment, jobId, filename);
      await loadLocalState();
    } catch (err) {
      setErrorMsg(extractHyp3ErrorMessage(err));
    }
  };

  const handleOpenFolder = async (jobId: string) => {
    setErrorMsg(null);
    try {
      await hyp3OpenOutputDir(activeDeployment, jobId);
    } catch (err) {
      setErrorMsg(extractHyp3ErrorMessage(err));
    }
  };

  const handleInspectProduct = async (jobId: string, filename: string) => {
    const key = `${activeDeployment}:${jobId}:${filename}`;
    if (inspectExpandedByKey[key]) {
      setInspectExpandedByKey((prev) => ({ ...prev, [key]: false }));
      return;
    }
    setInspectExpandedByKey((prev) => ({ ...prev, [key]: true }));
    if (inspectedByKey[key]) return;
    setInspectLoadingKey(key);
    setInspectErrorByKey((prev) => {
      const next = { ...prev };
      delete next[key];
      return next;
    });
    try {
      const details = await hyp3InspectLocalProduct(activeDeployment, jobId, filename);
      setInspectedByKey((prev) => ({ ...prev, [key]: details }));
    } catch (err) {
      setInspectErrorByKey((prev) => ({
        ...prev,
        [key]: extractHyp3ErrorMessage(err),
      }));
    } finally {
      setInspectLoadingKey((cur) => (cur === key ? null : cur));
    }
  };

  const deploymentJobs = useMemo(
    () => jobs.filter((item) => item.deployment === activeDeployment),
    [jobs, activeDeployment]
  );

  const filterCounts = useMemo(() => {
    let active = 0;
    let succeeded = 0;
    let failed = 0;
    for (const item of deploymentJobs) {
      const st = item.job.status_code;
      if (st === "PENDING" || st === "RUNNING") active += 1;
      else if (st === "SUCCEEDED") succeeded += 1;
      else if (st === "FAILED") failed += 1;
    }
    return {
      all: deploymentJobs.length,
      active,
      succeeded,
      failed,
    };
  }, [deploymentJobs]);

  const readyBatches = useMemo(() => {
    const groups = new Map<
      string,
      {
        name: string;
        totalJobs: number;
        readyCount: number;
        totalBytes: number;
        hasConncomp: boolean;
      }
    >();
    for (const item of deploymentJobs) {
      const name =
        item.local_project_name?.trim() || item.job.name?.trim() || item.job.job_id;
      const g = groups.get(name) ?? {
        name,
        totalJobs: 0,
        readyCount: 0,
        totalBytes: 0,
        hasConncomp: false,
      };
      g.totalJobs += 1;
      for (const file of item.job.files ?? []) {
        const rec = item.local_downloads?.[file.filename];
        if (rec?.exists_on_disk && rec.product_manifest?.mintpy_ready) {
          g.readyCount += 1;
          g.totalBytes += rec.bytes_written ?? file.size ?? 0;
          if (rec.product_manifest.mintpy_has_conncomp) {
            g.hasConncomp = true;
          }
        }
      }
      groups.set(name, g);
    }
    return Array.from(groups.values())
      .filter((g) => g.readyCount > 0)
      .sort((a, b) => b.readyCount - a.readyCount || a.name.localeCompare(b.name));
  }, [deploymentJobs]);

  const filteredJobs = useMemo(() => {
    const q = searchText.trim().toLowerCase();
    return deploymentJobs.filter((item) => {
      const st = item.job.status_code;
      if (filter === "active" && st !== "PENDING" && st !== "RUNNING") return false;
      if (filter === "succeeded" && st !== "SUCCEEDED") return false;
      if (filter === "failed" && st !== "FAILED") return false;
      if (q) {
        const hay = `${item.local_project_name || ""} ${item.job.name || ""} ${item.job.job_id} ${item.job.job_type}`.toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    });
  }, [deploymentJobs, filter, searchText]);

  const projectNameSuggestions = useMemo(() => {
    const names = new Set<string>();
    for (const n of userProfile?.job_names ?? []) {
      if (n && n.trim()) names.add(n.trim());
    }
    for (const item of jobs) {
      const displayName = item.local_project_name?.trim() || item.job.name?.trim();
      if (item.deployment === activeDeployment && displayName) {
        names.add(displayName);
      }
    }
    return [...names].slice(0, 20);
  }, [jobs, activeDeployment, userProfile?.job_names]);

  const pendingBatchItems = useMemo(() => {
    const list: Array<{ jobId: string; filename: string }> = [];
    for (const { job, local_downloads } of filteredJobs) {
      if (job.status_code !== "SUCCEEDED") continue;
      if (computeExpirationBadge(job.expiration_time).status === "expired") continue;
      for (const file of job.files) {
        const isOnDisk = Boolean(local_downloads[file.filename]?.exists_on_disk);
        const isDownloading = activeDownloads.some(
          (d) =>
            d.deployment === activeDeployment &&
            d.job_id === job.job_id &&
            d.filename === file.filename &&
            d.status === "downloading"
        );
        if (!isOnDisk && !isDownloading) {
          list.push({ jobId: job.job_id, filename: file.filename });
        }
      }
    }
    return list;
  }, [activeDownloads, filteredJobs, activeDeployment]);

  useEffect(() => {
    if (!active || batchQueue.length === 0 || batchDispatchingRef.current) return;
    const activeCount = activeDownloads.filter(
      (d) => d.deployment === activeDeployment && d.status === "downloading"
    ).length;
    if (activeCount >= 2) return;
    const dir = prefs.default_output_dir;
    if (!dir) return;

    const slots = 2 - activeCount;
    const nextSlice = batchQueue.slice(0, slots);
    const restSlice = batchQueue.slice(slots);
    batchDispatchingRef.current = true;
    void (async () => {
      try {
        for (const item of nextSlice) {
          await hyp3DownloadFile(activeDeployment, item.jobId, item.filename, dir);
        }
        setBatchQueue(restSlice);
        await loadLocalState();
      } catch (err) {
        setErrorMsg(extractHyp3ErrorMessage(err));
        setBatchQueue([]);
      } finally {
        batchDispatchingRef.current = false;
      }
    })();
  }, [
    active,
    activeDownloads,
    batchQueue,
    loadLocalState,
    prefs.default_output_dir,
    activeDeployment,
  ]);

  const handleStartBatchDownload = async () => {
    if (pendingBatchItems.length === 0) return;
    setErrorMsg(null);
    let dir = prefs.default_output_dir;
    if (!dir) {
      const picked = await pickDirectory(t("panels.hyp3.defaultDirLabel"));
      if (!picked?.ok || !picked.path) return;
      try {
        const saved = await hyp3SavePrefs({
          ...prefs,
          deployment: activeDeployment,
          default_output_dir: picked.path,
        });
        setPrefs(saved);
        dir = saved.default_output_dir;
      } catch (err) {
        setErrorMsg(extractHyp3ErrorMessage(err));
        return;
      }
    }
    if (!dir) return;
    setBatchQueue(pendingBatchItems);
  };

  const groupedBatches = useMemo(() => {
    const map = new Map<
      string,
      {
        name: string;
        items: Hyp3TrackedJob[];
        jobTypes: string[];
        succeededCount: number;
        totalBytes: number;
        totalCredits: number;
      }
    >();
    for (const item of filteredJobs) {
      const name =
        item.local_project_name?.trim() || item.job.name?.trim() || item.job.job_id;
      const existing = map.get(name) ?? {
        name,
        items: [],
        jobTypes: [],
        succeededCount: 0,
        totalBytes: 0,
        totalCredits: 0,
      };
      existing.items.push(item);
      if (!existing.jobTypes.includes(item.job.job_type)) {
        existing.jobTypes.push(item.job.job_type);
      }
      if (item.job.status_code === "SUCCEEDED") {
        existing.succeededCount += 1;
      }
      if (typeof item.job.credit_cost === "number") {
        existing.totalCredits += item.job.credit_cost;
      }
      for (const f of item.job.files ?? []) {
        const rec = item.local_downloads?.[f.filename];
        existing.totalBytes += rec?.bytes_written ?? f.size ?? 0;
      }
      map.set(name, existing);
    }
    const groups = Array.from(map.values());
    for (const group of groups) {
      group.items.sort(compareHyp3TrackedJobsChronologically);
    }
    groups.sort((a, b) => {
      const latestA = a.items.reduce(
        (acc, it) => ((it.job.request_time ?? "") > acc ? (it.job.request_time ?? "") : acc),
        "",
      );
      const latestB = b.items.reduce(
        (acc, it) => ((it.job.request_time ?? "") > acc ? (it.job.request_time ?? "") : acc),
        "",
      );
      if (latestA !== latestB) return latestB.localeCompare(latestA);
      return a.name.localeCompare(b.name);
    });
    return groups;
  }, [filteredJobs]);

  const statusLabel = (status: Hyp3StatusCode) => {
    switch (status) {
      case "PENDING":
        return t("panels.hyp3.statusPending");
      case "RUNNING":
        return t("panels.hyp3.statusRunning");
      case "SUCCEEDED":
        return t("panels.hyp3.statusSucceeded");
      case "FAILED":
        return t("panels.hyp3.statusFailed");
    }
  };

  return (
    <div
      data-testid="hyp3-jobs-panel"
      className="flex-1 min-h-0 flex flex-col overflow-hidden bg-sp-surface"
    >
      {/* Compact Top Control Bar */}
      <div className="shrink-0 border-b border-sp-line bg-sp-canvas px-4 py-2 space-y-2">
        {!hideHeader && (
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Cloud className="w-4 h-4 text-sp-text-secondary shrink-0" strokeWidth={1.75} />
              <span className="text-[14px] font-bold text-sp-text">
                {t("panels.hyp3.panelTitle")}
              </span>
            </div>
          </div>
        )}

        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2 min-w-0 flex-1">
            <button
              type="button"
              data-testid="hyp3-sync-jobs-btn"
              disabled={readiness !== "ready" || syncing}
              onClick={() => void handleSync(activeDeployment, remoteNameFilter)}
              className="eo-settings-btn-secondary h-7 px-2.5 text-[12px] shrink-0 disabled:opacity-50 disabled:cursor-not-allowed"
            >
              <RefreshCw className={cn("w-3.5 h-3.5", showSyncSpinner && "animate-spin")} strokeWidth={1.75} />
              <span>{syncing ? t("panels.hyp3.syncingBtn") : t("panels.hyp3.syncNowBtn")}</span>
            </button>

            <div className="flex items-center gap-1.5 min-w-[200px] flex-1">
              <input
                type="text"
                list="hyp3-project-name-suggestions"
                data-testid="hyp3-sync-project-input"
                value={remoteNameFilter}
                onChange={(e) => setRemoteNameFilter(e.target.value)}
                placeholder={t("panels.hyp3.syncByProjectPlaceholder")}
                autoCapitalize="none"
                autoCorrect="off"
                spellCheck={false}
                className="eo-settings-input h-7 flex-1 min-w-0 text-[12px]"
              />
              <datalist id="hyp3-project-name-suggestions">
                {projectNameSuggestions.map((name) => (
                  <option key={name} value={name} />
                ))}
              </datalist>
              <button
                type="button"
                data-testid="hyp3-sync-project-btn"
                disabled={readiness !== "ready" || syncing}
                onClick={() => void handleSync(activeDeployment, remoteNameFilter)}
                className="eo-settings-btn-secondary h-7 px-2.5 text-[12px] shrink-0 disabled:opacity-50 disabled:cursor-not-allowed"
              >
                {t("panels.hyp3.syncByProjectBtn")}
              </button>
            </div>
          </div>

          {batchQueue.length > 0 ? (
            <button
              type="button"
              data-testid="hyp3-stop-batch-download-btn"
              onClick={() => setBatchQueue([])}
              className="eo-settings-btn-secondary h-7 px-2.5 text-[12px] text-sp-danger-text shrink-0"
            >
              <XCircle className="w-3.5 h-3.5" strokeWidth={1.75} />
              <span>
                {t("panels.hyp3.stopBatchDownloadBtn")} (
                {t("panels.hyp3.downloadingBatchStatus", {
                  remaining: String(batchQueue.length),
                })}
                )
              </span>
            </button>
          ) : (
            pendingBatchItems.length > 0 && (
              <button
                type="button"
                data-testid="hyp3-download-all-btn"
                onClick={() => void handleStartBatchDownload()}
                className="eo-settings-btn-primary h-7 px-3 text-[12px] shrink-0"
              >
                <Download className="w-3.5 h-3.5" strokeWidth={1.75} />
                <span>
                  {t("panels.hyp3.downloadAllBtn", {
                    count: String(pendingBatchItems.length),
                  })}
                </span>
              </button>
            )
          )}
        </div>

        {/* Filter, Search & Default Output Directory Row */}
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="eo-segmented-track">
            {(
              [
                ["all", t("panels.hyp3.filterAll")],
                ["active", t("panels.hyp3.filterActive")],
                ["succeeded", t("panels.hyp3.filterSucceeded")],
                ["failed", t("panels.hyp3.filterFailed")],
              ] as const
            ).map(([key, label]) => (
              <button
                key={key}
                type="button"
                data-active={filter === key}
                onClick={() => setFilter(key)}
                className="eo-segmented-pill text-[12px]"
              >
                <span>{label}</span>
                {key === "active" && filterCounts[key] > 0 && (
                  <span className="text-sp-text-muted font-normal tabular-nums">
                    {filterCounts[key]}
                  </span>
                )}
              </button>
            ))}
          </div>

          <div className="flex flex-wrap items-center gap-2 min-w-0 flex-1 justify-end">
            <div className="flex items-center gap-1.5 min-w-0 max-w-[340px]">
              <span className="text-xs font-medium text-sp-text-secondary shrink-0">
                {t("panels.hyp3.defaultDirLabel")}:
              </span>
              <span
                data-testid="hyp3-default-dir-display"
                className="font-mono text-xs text-sp-text-secondary truncate"
                title={prefs.default_output_dir || t("panels.hyp3.defaultDirNotSet")}
              >
                {prefs.default_output_dir || t("panels.hyp3.defaultDirNotSet")}
              </span>
              <button
                type="button"
                data-testid="hyp3-browse-default-dir-btn"
                onClick={() => void handleBrowseOutputDir()}
                className="eo-settings-btn-secondary h-7 px-2 text-xs shrink-0"
              >
                <FolderOpen className="w-3.5 h-3.5" strokeWidth={1.75} />
                <span>{t("panels.hyp3.changeDirBtn")}</span>
              </button>
            </div>

            <div className="relative min-w-[170px] max-w-[240px] flex-1">
              <Search className="w-3.5 h-3.5 text-sp-text-muted absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
              <input
                type="text"
                value={searchText}
                onChange={(e) => setSearchText(e.target.value)}
                placeholder={t("panels.hyp3.searchNamePlaceholder")}
                style={{ paddingLeft: 28 }}
                className="eo-settings-input h-7 w-full pr-2.5 text-[12px]"
              />
            </div>
          </div>
        </div>
      </div>

      {/* Scrollable Grouped Batch Ledger Body */}
      <div className="flex-1 min-h-0 overflow-y-auto px-4 py-3 space-y-3">
        {readiness !== "ready" && (
          <div className="rounded-sp-md border border-sp-line bg-sp-warning-bg px-3 py-2 flex items-center justify-between gap-3">
            <div className="space-y-0.5 min-w-0">
              <div className="text-[12px] font-semibold text-sp-warning-text">
                {t("panels.hyp3.earthdataMissingTitle")}
              </div>
              <div className="text-[12px] text-sp-text-secondary">
                {t("panels.hyp3.earthdataMissingDesc")}
              </div>
            </div>
            {onOpenAccountSettings && (
              <button
                type="button"
                onClick={onOpenAccountSettings}
                className="eo-settings-btn-primary h-7 px-2.5 text-[12px] shrink-0"
              >
                {t("panels.hyp3.openAccountSettings")}
              </button>
            )}
          </div>
        )}

        {errorMsg && (
          <div
            role="alert"
            className="rounded-sp-md border border-sp-line bg-sp-danger-bg px-3 py-2 text-[12px] text-sp-danger-text flex items-start gap-2"
          >
            <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
            <span>{errorMsg}</span>
          </div>
        )}

        {syncTruncated && (
          <div
            role="status"
            data-testid="hyp3-sync-truncated-banner"
            className="rounded-sp-md border border-sp-line bg-sp-warning-bg px-3 py-2 text-[12px] text-sp-warning-text flex items-start gap-2"
          >
            <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
            <span>{t("panels.hyp3.syncTruncatedHint")}</span>
          </div>
        )}

        {/* Slim MintPy-Ready Batch Handoff Strip */}
        {readyBatches.length > 0 && onSendToInversion && (
          <div
            data-testid="hyp3-ready-batches-banner"
            className="rounded-sp-md border border-sp-line bg-sp-card px-3 py-2 space-y-1.5"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="text-[12px] font-semibold text-sp-text">
                {t("panels.hyp3.readyBatchesTitle")}
              </span>
              <span className="font-mono text-xs text-sp-text-muted tabular-nums">
                {readyBatches.length}
              </span>
            </div>
            <div className="divide-y divide-sp-line rounded-sp-sm border border-sp-line bg-sp-surface">
              {readyBatches.map((batch) => (
                <div
                  key={batch.name}
                  className="flex flex-wrap items-center justify-between gap-2 px-2.5 py-1.5"
                >
                  <div className="flex flex-wrap items-center gap-2 min-w-0 flex-1">
                    <span className="font-mono text-[12px] font-semibold text-sp-text truncate">
                      {batch.name}
                    </span>
                    {batch.hasConncomp && (
                      <span className="rounded-sp-sm bg-sp-success-bg px-1.5 py-0.5 font-mono text-xs font-semibold text-sp-success-text">
                        CONNCOMP
                      </span>
                    )}
                    <span className="text-xs text-sp-text-secondary tabular-nums">
                      {t("panels.hyp3.readyBatchesItemSummary", {
                        ready: String(batch.readyCount),
                        total: String(batch.totalJobs),
                        size: formatBytes(batch.totalBytes),
                      })}
                    </span>
                  </div>
                  <button
                    type="button"
                    data-testid={`hyp3-ready-batch-send-${batch.name}`}
                    onClick={() => onSendToInversion(batch.name, jobs)}
                    className="eo-settings-btn-primary h-7 px-2.5 text-[12px] shrink-0"
                  >
                    <span>{t("panels.hyp3.sendToInversionBtn")}</span>
                    <ArrowRight className="w-3.5 h-3.5" strokeWidth={1.75} />
                  </button>
                </div>
              ))}
            </div>
          </div>
        )}

        {/* Grouped Compact Job Ledger */}
        {filteredJobs.length === 0 ? (
          <EmptyState
            kind={jobs.length > 0 ? "no-results" : "first-use"}
            size="page"
            visual={<EmptyStateIcon name="layers" size={22} />}
            title={t("panels.hyp3.emptyJobsTitle")}
            description={t("panels.hyp3.emptyJobsDesc")}
          />
        ) : (
          <div className="space-y-2.5">
            {groupedBatches.map((group) => {
              const isCollapsed = Boolean(collapsedBatches[group.name]);
              const groupHasReady = group.items.some(({ local_downloads }) =>
                Object.values(local_downloads).some((r) =>
                  Boolean(r?.exists_on_disk && r?.product_manifest?.mintpy_ready)
                )
              );
              return (
                <section
                  key={group.name}
                  data-testid={`hyp3-jobs-batch-group-${group.name}`}
                  className="rounded-sp-md border border-sp-line bg-sp-surface overflow-hidden"
                >
                  {/* Group Batch Header */}
                  <div className="bg-sp-canvas px-3 py-1.5 border-b border-sp-line flex flex-wrap items-center justify-between gap-2">
                    <button
                      type="button"
                      data-testid={`hyp3-jobs-batch-toggle-${group.name}`}
                      onClick={() =>
                        setCollapsedBatches((prev) => ({
                          ...prev,
                          [group.name]: !prev[group.name],
                        }))
                      }
                      aria-expanded={!isCollapsed}
                      className="flex items-center gap-2 min-w-0 text-left cursor-pointer"
                    >
                      {isCollapsed ? (
                        <ChevronRight className="w-3.5 h-3.5 text-sp-text-muted shrink-0" strokeWidth={1.75} />
                      ) : (
                        <ChevronDown className="w-3.5 h-3.5 text-sp-text-muted shrink-0" strokeWidth={1.75} />
                      )}
                      <span className="font-mono text-[12px] font-bold text-sp-text truncate">
                        {group.name}
                      </span>
                      {group.jobTypes.map((jt) => (
                        <span
                          key={jt}
                          className="rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono text-xs text-sp-text-secondary shrink-0"
                        >
                          {jt}
                        </span>
                      ))}
                    </button>

                    <div className="flex items-center gap-2.5 font-mono text-xs text-sp-text-muted tabular-nums shrink-0">
                      <span>
                        {t("panels.hyp3.jobsBatchSummary", {
                          succeeded: String(group.succeededCount),
                          total: String(group.items.length),
                          size: formatBytes(group.totalBytes),
                        })}
                      </span>
                      {group.totalCredits > 0 && (
                        <span>
                          {t("panels.hyp3.creditsCostLabel", {
                            cost: String(group.totalCredits),
                          })}
                        </span>
                      )}
                      {groupHasReady && onSendToInversion && (
                        <button
                          type="button"
                          data-testid={`hyp3-group-send-${group.name}`}
                          onClick={() => onSendToInversion(group.name, jobs)}
                          className="eo-settings-btn-secondary h-6 px-2 font-sans text-xs font-medium"
                        >
                          <span>{t("panels.hyp3.sendToInversionBtn")}</span>
                          <ArrowRight className="w-3 h-3" strokeWidth={1.75} />
                        </button>
                      )}
                    </div>
                  </div>

                  {/* Dense Single-Line Job Rows */}
                  {!isCollapsed && (
                    <div className="divide-y divide-sp-line">
                      {group.items.map((tracked) => {
                        const { job, local_project_name, local_downloads } = tracked;
                        const expInfo = computeExpirationBadge(job.expiration_time);
                        const isExpired = expInfo.status === "expired";
                        const displayProjectName =
                          local_project_name?.trim() || job.name?.trim() || job.job_id;

                        return (
                          <div
                            key={`${activeDeployment}:${job.job_id}`}
                            data-testid={`hyp3-job-card-${job.job_id}`}
                            className="px-3 py-2 hover:bg-sp-hover/60 transition-colors space-y-1.5"
                          >
                            {/* Top Meta Row when job has no files yet (pending/running/failed) */}
                            {job.files.length === 0 ? (
                              <div className="flex flex-wrap items-center justify-between gap-2">
                                <div className="flex flex-wrap items-center gap-2 min-w-0 flex-1">
                                  <span
                                    className={cn(
                                      "rounded-sp-sm px-1.5 py-0.5 text-xs font-semibold shrink-0",
                                      job.status_code === "SUCCEEDED"
                                        ? "bg-sp-success-bg text-sp-success-text"
                                        : job.status_code === "FAILED"
                                        ? "bg-sp-danger-bg text-sp-danger-text"
                                        : "bg-sp-warning-bg text-sp-warning-text"
                                    )}
                                  >
                                    {statusLabel(job.status_code)}
                                  </span>
                                  <span className="font-mono text-[12px] text-sp-text truncate">
                                    {displayProjectName}
                                  </span>
                                  <span className="font-mono text-xs text-sp-text-muted truncate">
                                    ID: {job.job_id.slice(0, 12)}
                                    {job.request_time
                                      ? ` · ${job.request_time.slice(0, 19).replace("T", " ")}`
                                      : ""}
                                  </span>
                                </div>
                                <div className="flex items-center gap-2 text-xs font-mono text-sp-text-muted tabular-nums shrink-0">
                                  {typeof job.credit_cost === "number" && (
                                    <span>
                                      {t("panels.hyp3.creditsCostLabel", {
                                        cost: String(job.credit_cost),
                                      })}
                                    </span>
                                  )}
                                </div>
                              </div>
                            ) : (
                              <div className="space-y-1.5">
                                {job.files.map((file) => {
                                  const activeDl = activeDownloads.find(
                                    (d) =>
                                      d.deployment === activeDeployment &&
                                      d.job_id === job.job_id &&
                                      d.filename === file.filename
                                  );
                                  const isDownloading = activeDl?.status === "downloading";
                                  const localRec = local_downloads[file.filename];
                                  const isOnDisk = Boolean(localRec?.exists_on_disk);
                                  const wasDeleted = Boolean(localRec && !localRec.exists_on_disk);
                                  const isMintpyReady = Boolean(
                                    isOnDisk && localRec?.product_manifest?.mintpy_ready
                                  );
                                  const pct =
                                    isDownloading && activeDl?.total_bytes
                                      ? Math.min(
                                          100,
                                          Math.round(
                                            (activeDl.bytes_downloaded / activeDl.total_bytes) * 100
                                          )
                                        )
                                      : null;
                                  const pairDates = extractPairDatesFromFilename(file.filename);
                                  const inspectKey = `${activeDeployment}:${job.job_id}:${file.filename}`;

                                  return (
                                    <div key={file.filename} className="space-y-1.5">
                                      <div className="flex flex-wrap items-center justify-between gap-2">
                                        <div className="flex flex-wrap items-center gap-2 min-w-0 flex-1">
                                          <span
                                            className={cn(
                                              "rounded-sp-sm px-1.5 py-0.5 text-xs font-semibold shrink-0",
                                              job.status_code === "SUCCEEDED"
                                                ? "bg-sp-success-bg text-sp-success-text"
                                                : job.status_code === "FAILED"
                                                ? "bg-sp-danger-bg text-sp-danger-text"
                                                : "bg-sp-warning-bg text-sp-warning-text"
                                            )}
                                          >
                                            {statusLabel(job.status_code)}
                                          </span>

                                          {pairDates && (
                                            <span
                                              data-testid={`hyp3-file-pair-dates-${job.job_id}`}
                                              className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-canvas px-1.5 py-0.5 font-mono text-xs text-sp-text tabular-nums shrink-0"
                                            >
                                              {pairDates.refDate} → {pairDates.secDate}
                                              {pairDates.temporalDays !== null
                                                ? ` · ${pairDates.temporalDays}d`
                                                : ""}
                                            </span>
                                          )}

                                          <span
                                            className="font-mono text-[12px] font-medium text-sp-text truncate min-w-[200px] flex-1"
                                            title={`${file.filename} · ID: ${job.job_id}`}
                                          >
                                            {file.filename}
                                          </span>

                                          <span className="font-mono text-xs text-sp-text-muted tabular-nums shrink-0">
                                            {typeof file.size === "number" ? formatBytes(file.size) : "—"}
                                            {wasDeleted ? ` · ${t("panels.hyp3.fileDeletedHint")}` : ""}
                                            {isDownloading && activeDl
                                              ? ` · ${formatBytes(activeDl.bytes_downloaded)} (${formatBytes(activeDl.speed_bps)}/s)`
                                              : ""}
                                          </span>

                                          {isOnDisk && localRec?.product_manifest && (
                                            <span
                                              data-testid={`hyp3-manifest-badge-${job.job_id}`}
                                              className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-success-bg px-1.5 py-0.5 text-xs font-semibold text-sp-success-text shrink-0"
                                            >
                                              <CheckCircle2 className="w-3 h-3 shrink-0" />
                                              <span>
                                                {localRec.product_manifest.mintpy_ready
                                                  ? localRec.product_manifest.mintpy_has_conncomp
                                                    ? t("panels.hyp3.manifestMintpyReady")
                                                    : t("panels.hyp3.manifestMintpyDegraded")
                                                  : t("panels.hyp3.manifestVerified")}
                                              </span>
                                            </span>
                                          )}

                                          {expInfo.status === "expired" && (
                                            <span
                                              data-testid={`hyp3-expired-badge-${job.job_id}`}
                                              className="rounded-sp-sm bg-sp-danger-bg px-1.5 py-0.5 text-xs font-semibold text-sp-danger-text shrink-0"
                                            >
                                              {t("panels.hyp3.expiredBadge")}
                                            </span>
                                          )}
                                          {(expInfo.status === "expiring_soon" ||
                                            expInfo.status === "active") &&
                                            expInfo.remainingDays !== null && (
                                              <span
                                                className={cn(
                                                  "rounded-sp-sm px-1.5 py-0.5 text-xs font-semibold tabular-nums shrink-0",
                                                  expInfo.status === "expiring_soon"
                                                    ? "bg-sp-warning-bg text-sp-warning-text"
                                                    : "border border-sp-line bg-sp-canvas text-sp-text-muted"
                                                )}
                                              >
                                                {t("panels.hyp3.expiresInDays", {
                                                  days: String(expInfo.remainingDays),
                                                })}
                                              </span>
                                            )}
                                        </div>

                                        <div className="flex flex-wrap items-center gap-1.5 shrink-0">
                                          {isDownloading ? (
                                            <button
                                              type="button"
                                              data-testid={`hyp3-cancel-dl-${job.job_id}`}
                                              onClick={() =>
                                                void handleCancelDownload(job.job_id, file.filename)
                                              }
                                              className="eo-settings-btn-secondary h-7 px-2 text-xs text-sp-danger-text"
                                            >
                                              <XCircle className="w-3.5 h-3.5" strokeWidth={1.75} />
                                              <span>{t("panels.hyp3.cancelDownloadBtn")}</span>
                                            </button>
                                          ) : (
                                            <>
                                              {isOnDisk &&
                                                onOpenDinsarMap &&
                                                (job.job_type === "INSAR_GAMMA" ||
                                                  job.job_type === "INSAR_ISCE_BURST" ||
                                                  job.job_type === "INSAR_ISCE_MULTI_BURST") &&
                                                localRec?.saved_path && (
                                                  <button
                                                    type="button"
                                                    data-testid={`hyp3-open-dinsar-map-${job.job_id}`}
                                                    disabled={openingDinsarJobId === job.job_id}
                                                    onClick={() =>
                                                      void onOpenDinsarMap(
                                                        tracked,
                                                        localRec.saved_path,
                                                      )
                                                    }
                                                    className="eo-settings-btn-primary h-7 px-2 text-xs whitespace-nowrap disabled:opacity-45"
                                                  >
                                                    {openingDinsarJobId === job.job_id ? (
                                                      <Loader2 className="w-3.5 h-3.5 animate-spin" />
                                                    ) : (
                                                      <MapIcon className="w-3.5 h-3.5" strokeWidth={1.75} />
                                                    )}
                                                    <span>
                                                      {openingDinsarJobId === job.job_id
                                                        ? t("panels.hyp3.openingDinsarMapBtn")
                                                        : t("panels.hyp3.openDinsarMapBtn")}
                                                    </span>
                                                  </button>
                                                )}
                                              {isMintpyReady && onSendToInversion && (
                                                <button
                                                  type="button"
                                                  data-testid={`hyp3-send-to-inversion-${job.job_id}`}
                                                  title={t("panels.hyp3.sendToInversionBtn")}
                                                  aria-label={t("panels.hyp3.sendToInversionBtn")}
                                                  onClick={() =>
                                                    onSendToInversion(displayProjectName, jobs)
                                                  }
                                                  className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                                                >
                                                  <ArrowRight
                                                    className="w-3.5 h-3.5"
                                                    strokeWidth={1.75}
                                                  />
                                                </button>
                                              )}
                                              {isOnDisk && (
                                                <>
                                                  <button
                                                    type="button"
                                                    data-testid={`hyp3-inspect-product-${job.job_id}`}
                                                    onClick={() =>
                                                      void handleInspectProduct(
                                                        job.job_id,
                                                        file.filename
                                                      )
                                                    }
                                                    className="eo-settings-btn-secondary h-7 px-2 text-xs"
                                                  >
                                                    <Eye className="w-3.5 h-3.5" strokeWidth={1.75} />
                                                    <span>
                                                      {inspectExpandedByKey[inspectKey]
                                                        ? t("panels.hyp3.hideProductBtn")
                                                        : t("panels.hyp3.inspectProductBtn")}
                                                    </span>
                                                  </button>
                                                  <button
                                                    type="button"
                                                    data-testid={`hyp3-open-dir-${job.job_id}`}
                                                    onClick={() => void handleOpenFolder(job.job_id)}
                                                    className="eo-settings-btn-secondary h-7 px-2 text-xs"
                                                  >
                                                    <FolderOpen
                                                      className="w-3.5 h-3.5"
                                                      strokeWidth={1.75}
                                                    />
                                                    <span>{t("panels.hyp3.openFolderBtn")}</span>
                                                  </button>
                                                </>
                                              )}
                                              {!isOnDisk && (
                                                <button
                                                  type="button"
                                                  data-testid={`hyp3-download-file-${job.job_id}`}
                                                  disabled={isExpired}
                                                  onClick={() =>
                                                    void handleStartDownload(
                                                      job.job_id,
                                                      file.filename
                                                    )
                                                  }
                                                  className="eo-settings-btn-primary h-7 px-2.5 text-xs disabled:opacity-45 disabled:cursor-not-allowed"
                                                >
                                                  <Download
                                                    className="w-3.5 h-3.5"
                                                    strokeWidth={1.75}
                                                  />
                                                  <span>
                                                    {wasDeleted
                                                      ? t("panels.hyp3.redownloadFileBtn")
                                                      : t("panels.hyp3.downloadFileBtn")}
                                                  </span>
                                                </button>
                                              )}
                                            </>
                                          )}
                                        </div>
                                      </div>

                                      {isDownloading && (
                                        <div className="h-1.5 w-full overflow-hidden rounded-full bg-sp-hover">
                                          <div
                                            className="h-full rounded-full bg-sp-accent transition-[width] duration-200"
                                            style={{ width: `${pct ?? 15}%` }}
                                          />
                                        </div>
                                      )}

                                      {activeDl?.status === "failed" && activeDl.error && (
                                        <div role="alert" className="text-xs text-sp-danger-text">
                                          {activeDl.error}
                                        </div>
                                      )}

                                      {inspectExpandedByKey[inspectKey] && (() => {
                                        const isInspecting = inspectLoadingKey === inspectKey;
                                        const inspectErr = inspectErrorByKey[inspectKey];
                                        const details = inspectedByKey[inspectKey];

                                        return (
                                          <div
                                            data-testid={`hyp3-inspect-panel-${job.job_id}`}
                                            className="rounded-sp-md border border-sp-line bg-sp-canvas p-3 space-y-3"
                                          >
                                            {isInspecting ? (
                                              <div className="text-[12px] text-sp-text-secondary">
                                                {t("panels.hyp3.inspectProductLoading")}
                                              </div>
                                            ) : inspectErr ? (
                                              <div
                                                role="alert"
                                                className="text-[12px] text-sp-danger-text"
                                              >
                                                {inspectErr}
                                              </div>
                                            ) : details ? (
                                              <div className="grid grid-cols-1 gap-4 md:grid-cols-[220px_minmax(0,1fr)]">
                                                <div className="space-y-1">
                                                  {details.quicklook_png_data_url ? (
                                                    <img
                                                      src={details.quicklook_png_data_url}
                                                      alt={details.filename}
                                                      data-testid={`hyp3-inspect-quicklook-${job.job_id}`}
                                                      className="w-full max-h-52 object-contain rounded-sp-sm border border-sp-line bg-sp-surface"
                                                    />
                                                  ) : (
                                                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-6 text-center text-[12px] text-sp-text-muted">
                                                      {t("panels.hyp3.inspectNoQuicklook")}
                                                    </div>
                                                  )}
                                                </div>

                                                <div className="space-y-2 min-w-0">
                                                  <div className="grid grid-cols-2 gap-2 sm:grid-cols-3 text-[12px]">
                                                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1">
                                                      <div className="text-sp-text-muted">Bperp</div>
                                                      <div className="font-mono font-semibold text-sp-text tabular-nums">
                                                        {typeof details.bperp_m === "number"
                                                          ? `${details.bperp_m.toFixed(2)} m`
                                                          : "—"}
                                                      </div>
                                                    </div>
                                                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1">
                                                      <div className="text-sp-text-muted">
                                                        {t("panels.hyp3.inspectFieldDates")}
                                                      </div>
                                                      <div className="font-mono font-semibold text-sp-text truncate tabular-nums">
                                                        {details.reference_date || "—"} →{" "}
                                                        {details.secondary_date || "—"}
                                                      </div>
                                                    </div>
                                                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1">
                                                      <div className="text-sp-text-muted">
                                                        {t("panels.hyp3.inspectFieldLooks")}
                                                      </div>
                                                      <div className="font-mono font-semibold text-sp-text">
                                                        {details.looks || "—"}
                                                        {details.pass_direction
                                                          ? ` · ${details.pass_direction}`
                                                          : ""}
                                                      </div>
                                                    </div>
                                                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1">
                                                      <div className="text-sp-text-muted">
                                                        {t("panels.hyp3.inspectFieldDem")}
                                                      </div>
                                                      <div className="font-mono font-semibold text-sp-text truncate">
                                                        {details.dem_source || "—"}
                                                      </div>
                                                    </div>
                                                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1">
                                                      <div className="text-sp-text-muted">
                                                        {t("panels.hyp3.inspectFieldUnwrap")}
                                                      </div>
                                                      <div className="font-mono font-semibold text-sp-text truncate">
                                                        {details.unwrapping_type || "—"}
                                                      </div>
                                                    </div>
                                                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1">
                                                      <div className="text-sp-text-muted">
                                                        {t("panels.hyp3.inspectFieldGrid")}
                                                      </div>
                                                      <div className="font-mono font-semibold text-sp-text tabular-nums">
                                                        {details.radar_samples && details.radar_lines
                                                          ? `${details.radar_samples} × ${details.radar_lines}`
                                                          : typeof details.heading_deg === "number"
                                                          ? `${details.heading_deg.toFixed(1)}°`
                                                          : "—"}
                                                      </div>
                                                    </div>
                                                  </div>

                                                  {details.product_manifest &&
                                                    details.product_manifest.layers.length > 0 && (
                                                      <div className="text-xs text-sp-text-secondary">
                                                        <div className="font-semibold text-sp-text mb-1">
                                                          {t("panels.hyp3.inspectEntriesTitle", {
                                                            count: String(
                                                              details.product_manifest.total_entries ||
                                                                details.product_manifest.layers.length
                                                            ),
                                                          })}
                                                        </div>
                                                        <div className="max-h-24 overflow-y-auto font-mono space-y-0.5 rounded-sp-sm border border-sp-line bg-sp-surface p-2">
                                                          {details.product_manifest.layers.map((layer) => (
                                                            <div
                                                              key={layer.archive_path}
                                                              className="truncate"
                                                            >
                                                              {layer.archive_path}
                                                            </div>
                                                          ))}
                                                        </div>
                                                      </div>
                                                    )}
                                                </div>
                                              </div>
                                            ) : null}
                                          </div>
                                        );
                                      })()}
                                    </div>
                                  );
                                })}
                              </div>
                            )}

                            {job.status_code === "FAILED" && (
                              <div
                                role="alert"
                                data-testid={`hyp3-failed-job-notice-${job.job_id}`}
                                className="rounded-sp-sm border border-sp-line bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text flex flex-wrap items-center justify-between gap-2"
                              >
                                <div className="flex items-start gap-2 min-w-0">
                                  <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                                  <span>{t("panels.hyp3.failedJobHint")}</span>
                                </div>
                                {onDiagnoseFailedJob && (
                                  <InsarAssistantTrigger
                                    scenario="failed_job"
                                    onTrigger={() => onDiagnoseFailedJob(tracked)}
                                  />
                                )}
                              </div>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  )}
                </section>
              );
            })}
          </div>
        )}
      </div>

      {/* Scientific status summary bar */}
      <footer
        data-testid="hyp3-jobs-status-bar"
        className="h-7 shrink-0 border-t border-sp-line bg-sp-canvas px-3 flex items-center justify-between gap-3 text-xs text-sp-text-secondary"
      >
        <div className="flex items-center gap-3 min-w-0 truncate">
          <span>{t("panels.hyp3.statusSummaryBatches", { count: String(groupedBatches.length) })}</span>
          <span>
            {t("panels.hyp3.statusSummaryJobCounts", {
              total: String(filterCounts.all),
              active: String(filterCounts.active),
              succeeded: String(filterCounts.succeeded),
            })}
          </span>
          {readyBatches.length > 0 && (
            <span>{t("panels.hyp3.statusSummaryReadyBatches", { count: String(readyBatches.length) })}</span>
          )}
        </div>
        {filterCounts.failed > 0 || errorMsg ? (
          <details
            data-testid="hyp3-jobs-diagnostics-details"
            className="shrink-0 relative"
          >
            <summary
              className={cn(
                "cursor-pointer font-semibold select-none",
                "text-sp-danger-text"
              )}
            >
              {t("panels.hyp3.statusBarDiagCount", {
                count: String(filterCounts.failed + (errorMsg ? 1 : 0)),
              })}
            </summary>
            <div className="absolute right-0 bottom-6 z-20 w-56 rounded-sp-sm border border-sp-line bg-sp-surface p-2 space-y-1 text-xs text-sp-text-secondary shadow-overlay tabular-nums">
              <div>{t("panels.hyp3.statusSummaryJobCounts", {
                total: String(filterCounts.all),
                active: String(filterCounts.active),
                succeeded: String(filterCounts.succeeded),
              })}</div>
              <div>{t("panels.hyp3.filterFailed")}: {filterCounts.failed}</div>
            </div>
          </details>
        ) : (
          <span className="shrink-0 text-sp-text-muted">{t("panels.hyp3.statusSummaryReady")}</span>
        )}
      </footer>
    </div>
  );
}
