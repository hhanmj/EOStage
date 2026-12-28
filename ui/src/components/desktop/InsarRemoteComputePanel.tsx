import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  Download,
  HardDrive,
  Loader2,
  Play,
  RefreshCw,
  Server,
  ShieldCheck,
  Square,
} from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { SpSelect } from "@/components/ui/SpSelect";
import {
  DEFAULT_MAX_PULLBACK_BYTES,
  REMOTE_ENGINE_OPTIONS,
  bboxWgs84ToSnwe,
  cancelRemoteComputeJob,
  estimateRemoteResources,
  formatBytesCompact,
  isTerminalJobState,
  listRemoteComputeJobs,
  listRemoteProfiles,
  pollRemoteComputeJob,
  preflightRemoteCompute,
  pullbackRemoteComputeJob,
  registerRemotePullbackLayer,
  snweToBboxWgs84,
  submitRemoteComputeJob,
  type ComputeJobState,
  type InsarStackJobSpec,
  type RemoteInsarEngineKind,
  type RemoteJobRecord,
  type RemotePreflightResponse,
  type RemotePullbackLandReceipt,
  type RemoteSshProfileRecord,
  type SlurmReconcileResult,
  type SubmittedJobHandle,
} from "@/shell/api/remoteCompute";

export interface InsarRemoteComputePanelProps {
  projectId: string | null;
  projectRoot?: string | null;
  projectAoiBbox?: [number, number, number, number] | null;
  activeRecipeId?: string | null;
  onPullbackComplete?: (receipt: RemotePullbackLandReceipt) => void;
}

const POLL_INTERVAL_MS = 10_000;

function jobStateBadgeClass(state: ComputeJobState): string {
  switch (state) {
    case "succeeded":
      return "bg-sp-success-bg text-sp-success-text";
    case "running":
    case "queued":
    case "pending":
      return "bg-sp-warning-bg text-sp-warning-text";
    case "failed":
    case "timed_out":
      return "bg-sp-danger-bg text-sp-danger-text";
    case "cancelled":
    default:
      return "bg-sp-card text-sp-text-muted";
  }
}

function makeRunId(): string {
  const now = new Date();
  const stamp = [
    now.getUTCFullYear(),
    String(now.getUTCMonth() + 1).padStart(2, "0"),
    String(now.getUTCDate()).padStart(2, "0"),
    String(now.getUTCHours()).padStart(2, "0"),
    String(now.getUTCMinutes()).padStart(2, "0"),
  ].join("");
  return `remote-${stamp}`;
}

export function InsarRemoteComputePanel({
  projectId,
  projectRoot = null,
  projectAoiBbox = null,
  activeRecipeId = null,
  onPullbackComplete,
}: InsarRemoteComputePanelProps) {
  const { t } = useI18n();
  const effectiveProjectId = projectId?.trim() || "default-project";
  const aoiSnwe = useMemo(() => bboxWgs84ToSnwe(projectAoiBbox), [projectAoiBbox]);
  const aoiBboxWgs84 = useMemo(() => snweToBboxWgs84(aoiSnwe), [aoiSnwe]);

  const [profiles, setProfiles] = useState<RemoteSshProfileRecord[]>([]);
  const [loadingProfiles, setLoadingProfiles] = useState(true);
  const [selectedProfileId, setSelectedProfileId] = useState<string>("");

  const [engine, setEngine] = useState<RemoteInsarEngineKind>("isce2_tops_stack");
  const [zoneRSlcDir, setZoneRSlcDir] = useState<string>("");
  const [zoneRDemPath, setZoneRDemPath] = useState<string>("");
  const [zoneWRunDir, setZoneWRunDir] = useState<string>("");
  const [slurmPartition, setSlurmPartition] = useState<string>("");
  const [cpusPerTask, setCpusPerTask] = useState<number>(8);
  const [memGb, setMemGb] = useState<number>(32);
  const [gpus, setGpus] = useState<number>(0);
  const [walltimeHours, setWalltimeHours] = useState<number>(12);
  const [maxPullbackMb, setMaxPullbackMb] = useState<number>(
    Math.round(DEFAULT_MAX_PULLBACK_BYTES / (1024 * 1024)),
  );
  const [runId] = useState<string>(() => makeRunId());

  const [preflightBusy, setPreflightBusy] = useState(false);
  const [preflightResult, setPreflightResult] = useState<RemotePreflightResponse | null>(null);
  const [submitBusy, setSubmitBusy] = useState(false);
  const [submittedHandle, setSubmittedHandle] = useState<SubmittedJobHandle | null>(null);

  const [jobs, setJobs] = useState<RemoteJobRecord[]>([]);
  const [activeToken, setActiveToken] = useState<string | null>(null);
  const [latestPoll, setLatestPoll] = useState<SlurmReconcileResult | null>(null);
  const [refreshingJobs, setRefreshingJobs] = useState(false);
  const [cancelConfirmArmed, setCancelConfirmArmed] = useState(false);
  const [cancelBusy, setCancelBusy] = useState(false);
  const [pullbackBusy, setPullbackBusy] = useState(false);
  const [pullbackReceipt, setPullbackReceipt] = useState<RemotePullbackLandReceipt | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const selectedProfile = useMemo(
    () => profiles.find((p) => p.profile_id === selectedProfileId) ?? null,
    [profiles, selectedProfileId],
  );

  const applyProfileDefaults = useCallback(
    (profile: RemoteSshProfileRecord, overwrite = false) => {
      setZoneRSlcDir((prev) => {
        if (!overwrite && prev.trim()) return prev;
        return profile.default_zone_r_root ? `${profile.default_zone_r_root.replace(/\/+$/, "")}/slc` : "";
      });
      setZoneRDemPath((prev) => {
        if (!overwrite && prev.trim()) return prev;
        return profile.default_zone_r_root ? `${profile.default_zone_r_root.replace(/\/+$/, "")}/dem.tif` : "";
      });
      setZoneWRunDir((prev) => {
        if (!overwrite && prev.trim()) return prev;
        return profile.default_zone_w_root
          ? `${profile.default_zone_w_root.replace(/\/+$/, "")}/${effectiveProjectId}/${runId}`
          : "";
      });
      setSlurmPartition((prev) => {
        if (!overwrite && prev.trim()) return prev;
        return profile.default_partition ?? "";
      });
    },
    [effectiveProjectId, runId],
  );

  const loadProfilesAndJobs = useCallback(
    async (reconcileActive: boolean) => {
      setRefreshingJobs(true);
      try {
        const [profileList, jobRes] = await Promise.all([
          listRemoteProfiles(),
          listRemoteComputeJobs({ reconcileActive }),
        ]);
        if (!mountedRef.current) return;
        setProfiles(profileList);
        if (profileList.length > 0) {
          setSelectedProfileId((prev) => {
            const existing = profileList.find((p) => p.profile_id === prev);
            const chosen = existing ?? profileList[0];
            applyProfileDefaults(chosen, false);
            return chosen.profile_id;
          });
        }
        const projectJobs = jobRes.jobs
          .filter((j) => !projectId || j.project_id === projectId)
          .sort((a, b) => b.updated_at_epoch_ms - a.updated_at_epoch_ms);
        setJobs(projectJobs);
        if (projectJobs.length > 0) {
          setActiveToken((prev) =>
            prev && projectJobs.some((j) => j.client_submission_token === prev)
              ? prev
              : projectJobs[0].client_submission_token,
          );
        }
      } catch (err) {
        if (!mountedRef.current) return;
        setErrorMessage(
          t("panels.insarRemote.errorPrefix", {
            error: err instanceof Error ? err.message : String(err),
          }),
        );
      } finally {
        if (mountedRef.current) {
          setLoadingProfiles(false);
          setRefreshingJobs(false);
        }
      }
    },
    [applyProfileDefaults, projectId, t],
  );

  useEffect(() => {
    void loadProfilesAndJobs(true);
  }, [loadProfilesAndJobs]);

  const activeJob = useMemo(
    () => jobs.find((j) => j.client_submission_token === activeToken) ?? jobs[0] ?? null,
    [activeToken, jobs],
  );

  const activeJobState: ComputeJobState | null =
    latestPoll && activeJob && latestPoll.client_submission_token === activeJob.client_submission_token
      ? latestPoll.state
      : (activeJob?.state ?? null);

  const isReconnected = Boolean(
    (activeJob && activeJob.reconnect_history.length > 0) ||
      (latestPoll &&
        activeJob &&
        latestPoll.client_submission_token === activeJob.client_submission_token &&
        latestPoll.reconnected),
  );

  // Periodic polling while active job is non-terminal
  useEffect(() => {
    if (!activeJob || !activeJobState || isTerminalJobState(activeJobState)) {
      return;
    }
    const timer = window.setInterval(() => {
      void pollRemoteComputeJob(activeJob.profile_id, activeJob.client_submission_token)
        .then((res) => {
          if (!mountedRef.current) return;
          setLatestPoll(res);
          setJobs((prev) =>
            prev.map((j) =>
              j.client_submission_token === res.client_submission_token
                ? {
                    ...j,
                    state: res.state,
                    slurm_job_id: res.slurm_job_id ?? j.slurm_job_id,
                    last_exit_code: res.exit_code ?? j.last_exit_code,
                    last_reason: res.reason ?? j.last_reason,
                    updated_at_epoch_ms: Date.now(),
                  }
                : j,
            ),
          );
        })
        .catch(() => undefined);
    }, POLL_INTERVAL_MS);
    return () => window.clearInterval(timer);
  }, [activeJob, activeJobState]);

  const buildSpec = useCallback((): InsarStackJobSpec => {
    const engineMeta =
      REMOTE_ENGINE_OPTIONS.find((opt) => opt.engine === engine) ?? REMOTE_ENGINE_OPTIONS[0];
    return {
      target_profile_id: selectedProfileId,
      project_id: effectiveProjectId,
      run_id: activeJob?.run_id ?? runId,
      engine,
      sensor: engineMeta.defaultSensor,
      aoi_bbox_snwe: aoiSnwe,
      zone_r_slc_dir: zoneRSlcDir.trim(),
      zone_r_dem_path: zoneRDemPath.trim(),
      zone_w_run_dir: zoneWRunDir.trim(),
      slurm_partition: slurmPartition.trim(),
      slurm_account: selectedProfile?.default_account ?? null,
      cpus_per_task: Math.max(1, Math.trunc(cpusPerTask) || 1),
      mem_gb: Math.max(1, Math.trunc(memGb) || 1),
      gpus: Math.max(0, Math.trunc(gpus) || 0),
      walltime_hours: Math.max(1, Math.trunc(walltimeHours) || 1),
      engine_params: {},
      run_remote_mintpy: false,
      max_pullback_bytes: Math.max(1, Math.round(maxPullbackMb)) * 1024 * 1024,
    };
  }, [
    activeJob?.run_id,
    aoiSnwe,
    cpusPerTask,
    effectiveProjectId,
    engine,
    gpus,
    maxPullbackMb,
    memGb,
    runId,
    selectedProfile?.default_account,
    selectedProfileId,
    slurmPartition,
    walltimeHours,
    zoneRDemPath,
    zoneRSlcDir,
    zoneWRunDir,
  ]);

  const estimate = useMemo(
    () =>
      estimateRemoteResources(
        {
          cpus_per_task: cpusPerTask,
          gpus,
          walltime_hours: walltimeHours,
          max_pullback_bytes: maxPullbackMb * 1024 * 1024,
        },
        preflightResult?.plan ?? null,
      ),
    [cpusPerTask, gpus, maxPullbackMb, preflightResult?.plan, walltimeHours],
  );

  const handleEngineChange = (nextEngine: string) => {
    const typed = nextEngine as RemoteInsarEngineKind;
    setEngine(typed);
    const meta = REMOTE_ENGINE_OPTIONS.find((o) => o.engine === typed);
    if (meta?.requiresGpu && gpus === 0) {
      setGpus(1);
    }
    setPreflightResult(null);
  };

  const handleProfileChange = (nextProfileId: string) => {
    setSelectedProfileId(nextProfileId);
    const found = profiles.find((p) => p.profile_id === nextProfileId);
    if (found) {
      applyProfileDefaults(found, true);
    }
    setPreflightResult(null);
  };

  const handlePreflight = async () => {
    setErrorMessage(null);
    if (!selectedProfileId || !zoneRSlcDir.trim() || !zoneRDemPath.trim() || !zoneWRunDir.trim() || !slurmPartition.trim()) {
      setErrorMessage(t("panels.insarRemote.validationPathsRequired"));
      return;
    }
    setPreflightBusy(true);
    try {
      const resp = await preflightRemoteCompute(buildSpec());
      if (!mountedRef.current) return;
      setPreflightResult(resp);
    } catch (err) {
      if (!mountedRef.current) return;
      setErrorMessage(
        t("panels.insarRemote.errorPrefix", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      if (mountedRef.current) setPreflightBusy(false);
    }
  };

  const handleConfirmSubmit = async () => {
    if (!preflightResult || !preflightResult.preflight.passed) return;
    setErrorMessage(null);
    setSubmitBusy(true);
    try {
      const spec = buildSpec();
      const handle = await submitRemoteComputeJob({
        spec,
        plan: preflightResult.plan,
        expectedPlanDigestSha256: preflightResult.plan.plan_digest_sha256,
      });
      if (!mountedRef.current) return;
      setSubmittedHandle(handle);
      const now = Date.now();
      const syntheticRecord: RemoteJobRecord = {
        client_submission_token: handle.client_submission_token,
        project_id: handle.project_id,
        run_id: handle.run_id,
        profile_id: spec.target_profile_id,
        plan_digest_sha256: handle.plan_digest_sha256,
        slurm_job_name: handle.slurm_job_name,
        slurm_job_id: handle.slurm_job_id,
        dependent_job_ids: handle.dependent_job_ids,
        zone_w_run_dir: handle.zone_w_run_dir,
        state: "queued",
        created_at_epoch_ms: now,
        updated_at_epoch_ms: now,
        reconnect_history: [],
      };
      setJobs((prev) => [
        syntheticRecord,
        ...prev.filter((j) => j.client_submission_token !== handle.client_submission_token),
      ]);
      setActiveToken(handle.client_submission_token);
      setPreflightResult(null);
    } catch (err) {
      if (!mountedRef.current) return;
      setErrorMessage(
        t("panels.insarRemote.errorPrefix", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      if (mountedRef.current) setSubmitBusy(false);
    }
  };

  const handleManualPoll = async () => {
    if (!activeJob) {
      await loadProfilesAndJobs(true);
      return;
    }
    setRefreshingJobs(true);
    setErrorMessage(null);
    try {
      const res = await pollRemoteComputeJob(
        activeJob.profile_id,
        activeJob.client_submission_token,
      );
      if (!mountedRef.current) return;
      setLatestPoll(res);
      setJobs((prev) =>
        prev.map((j) =>
          j.client_submission_token === res.client_submission_token
            ? {
                ...j,
                state: res.state,
                slurm_job_id: res.slurm_job_id ?? j.slurm_job_id,
                last_exit_code: res.exit_code ?? j.last_exit_code,
                last_reason: res.reason ?? j.last_reason,
                updated_at_epoch_ms: Date.now(),
              }
            : j,
        ),
      );
    } catch (err) {
      if (!mountedRef.current) return;
      setErrorMessage(
        t("panels.insarRemote.errorPrefix", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      if (mountedRef.current) setRefreshingJobs(false);
    }
  };

  const handleCancelJob = async () => {
    if (!activeJob) return;
    if (!cancelConfirmArmed) {
      setCancelConfirmArmed(true);
      return;
    }
    setCancelBusy(true);
    setErrorMessage(null);
    try {
      await cancelRemoteComputeJob(activeJob.profile_id, activeJob.client_submission_token);
      if (!mountedRef.current) return;
      setCancelConfirmArmed(false);
      setJobs((prev) =>
        prev.map((j) =>
          j.client_submission_token === activeJob.client_submission_token
            ? { ...j, state: "cancelled", updated_at_epoch_ms: Date.now() }
            : j,
        ),
      );
      setLatestPoll((prev) =>
        prev && prev.client_submission_token === activeJob.client_submission_token
          ? { ...prev, state: "cancelled" }
          : prev,
      );
    } catch (err) {
      if (!mountedRef.current) return;
      setErrorMessage(
        t("panels.insarRemote.errorPrefix", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      if (mountedRef.current) setCancelBusy(false);
    }
  };

  const handlePullback = async () => {
    if (!activeJob) return;
    setPullbackBusy(true);
    setErrorMessage(null);
    try {
      const spec = buildSpec();
      const handle: SubmittedJobHandle =
        submittedHandle && submittedHandle.client_submission_token === activeJob.client_submission_token
          ? submittedHandle
          : {
              engine: spec.engine,
              project_id: activeJob.project_id,
              run_id: activeJob.run_id,
              plan_digest_sha256: activeJob.plan_digest_sha256,
              client_submission_token: activeJob.client_submission_token,
              slurm_job_id: activeJob.slurm_job_id ?? "",
              slurm_job_name: activeJob.slurm_job_name,
              dependent_job_ids: activeJob.dependent_job_ids,
              zone_w_run_dir: activeJob.zone_w_run_dir,
              reused_existing_job: false,
            };
      const receipt = await pullbackRemoteComputeJob({
        spec: {
          ...spec,
          target_profile_id: activeJob.profile_id,
          project_id: activeJob.project_id,
          run_id: activeJob.run_id,
          zone_w_run_dir: activeJob.zone_w_run_dir,
        },
        handle,
        project_root: projectRoot?.trim() || `.`,
        recipe_id: activeRecipeId,
      });
      if (!mountedRef.current) return;
      setPullbackReceipt(receipt);
      const quicklook = receipt.quicklook_png_paths[0] ?? null;
      if (quicklook) {
        registerRemotePullbackLayer({
          projectId: receipt.project_id ?? activeJob.project_id,
          stackId: receipt.stack_id,
          runId: activeJob.run_id,
          quicklookPath: quicklook,
          bboxWgs84: aoiBboxWgs84,
          totalBytes: receipt.total_bytes,
          qcSummaryPath: receipt.qc_summary_path,
          verifiedFilesCount: receipt.verified_files.length,
        });
      }
      onPullbackComplete?.(receipt);
    } catch (err) {
      if (!mountedRef.current) return;
      setErrorMessage(
        t("panels.insarRemote.errorPrefix", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      if (mountedRef.current) setPullbackBusy(false);
    }
  };

  return (
    <div
      data-testid="insar-remote-compute-panel"
      className="space-y-3 border-b border-sp-divider pb-3 text-xs"
    >
      {/* Header */}
      <div className="space-y-1">
        <div className="flex items-center gap-1.5 font-semibold text-sp-text">
          <Server className="h-3.5 w-3.5 text-sp-text-secondary shrink-0" strokeWidth={1.75} />
          <span className="truncate">{t("panels.insarRemote.title")}</span>
        </div>
        <p className="text-xs text-sp-text-secondary leading-relaxed">
          {t("panels.insarRemote.subtitle")}
        </p>
      </div>

      {/* No profile notice */}
      {!loadingProfiles && profiles.length === 0 && (
        <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-2 text-xs text-sp-text-secondary leading-relaxed">
          {t("panels.insarRemote.noProfileHint")}
        </div>
      )}

      {/* Cluster & Engine selectors */}
      {profiles.length > 0 && (
        <div className="space-y-2">
          <div className="space-y-1">
            <span className="block text-xs font-medium text-sp-text-secondary">
              {t("panels.insarRemote.profileLabel")}
            </span>
            <SpSelect
              data-testid="remote-panel-profile-select"
              value={selectedProfileId}
              options={profiles.map((p) => ({
                value: p.profile_id,
                label: `${p.display_name} (${p.user}@${p.host})`,
              }))}
              onChange={handleProfileChange}
            />
          </div>

          <div className="space-y-1">
            <span className="block text-xs font-medium text-sp-text-secondary">
              {t("panels.insarRemote.engineLabel")}
            </span>
            <SpSelect
              data-testid="remote-panel-engine-select"
              value={engine}
              options={REMOTE_ENGINE_OPTIONS.map((opt) => ({
                value: opt.engine,
                label: t(`panels.insarRemote.engines.${opt.engine}` as MessageKey),
              }))}
              onChange={handleEngineChange}
            />
          </div>

          {/* Zone-R / Zone-W paths */}
          <div className="space-y-1.5">
            <label className="block space-y-1">
              <span className="text-xs text-sp-text-secondary">
                {t("panels.insarRemote.zoneRSlcLabel")}
              </span>
              <input
                type="text"
                data-testid="remote-panel-zone-r-slc"
                value={zoneRSlcDir}
                onChange={(e) => {
                  setZoneRSlcDir(e.target.value);
                  setPreflightResult(null);
                }}
                placeholder="/data/sar/slc"
                className="eo-settings-input h-7 w-full font-mono text-xs"
              />
            </label>

            <label className="block space-y-1">
              <span className="text-xs text-sp-text-secondary">
                {t("panels.insarRemote.zoneRDemLabel")}
              </span>
              <input
                type="text"
                data-testid="remote-panel-zone-r-dem"
                value={zoneRDemPath}
                onChange={(e) => {
                  setZoneRDemPath(e.target.value);
                  setPreflightResult(null);
                }}
                placeholder="/data/dem/copernicus_30m.tif"
                className="eo-settings-input h-7 w-full font-mono text-xs"
              />
            </label>

            <label className="block space-y-1">
              <span className="text-xs text-sp-text-secondary">
                {t("panels.insarRemote.zoneWRunLabel")}
              </span>
              <input
                type="text"
                data-testid="remote-panel-zone-w-run"
                value={zoneWRunDir}
                onChange={(e) => {
                  setZoneWRunDir(e.target.value);
                  setPreflightResult(null);
                }}
                placeholder="/scratch/insar/run_001"
                className="eo-settings-input h-7 w-full font-mono text-xs"
              />
            </label>
          </div>

          {/* SLURM resource grid */}
          <div className="grid grid-cols-2 gap-2">
            <label className="block space-y-1 col-span-2">
              <span className="text-xs text-sp-text-secondary">
                {t("panels.insarRemote.partitionLabel")}
              </span>
              <input
                type="text"
                data-testid="remote-panel-partition"
                value={slurmPartition}
                onChange={(e) => {
                  setSlurmPartition(e.target.value);
                  setPreflightResult(null);
                }}
                placeholder="compute"
                className="eo-settings-input h-7 w-full font-mono text-xs"
              />
            </label>

            <label className="block space-y-1">
              <span className="text-xs text-sp-text-secondary">
                {t("panels.insarRemote.cpusLabel")}
              </span>
              <input
                type="number"
                min={1}
                max={256}
                value={cpusPerTask}
                onChange={(e) => {
                  setCpusPerTask(Number.parseInt(e.target.value, 10) || 1);
                  setPreflightResult(null);
                }}
                className="eo-settings-input h-7 w-full font-mono text-xs tabular-nums"
              />
            </label>

            <label className="block space-y-1">
              <span className="text-xs text-sp-text-secondary">
                {t("panels.insarRemote.memGbLabel")}
              </span>
              <input
                type="number"
                min={1}
                max={2048}
                value={memGb}
                onChange={(e) => {
                  setMemGb(Number.parseInt(e.target.value, 10) || 1);
                  setPreflightResult(null);
                }}
                className="eo-settings-input h-7 w-full font-mono text-xs tabular-nums"
              />
            </label>

            <label className="block space-y-1">
              <span className="text-xs text-sp-text-secondary">
                {t("panels.insarRemote.gpusLabel")}
              </span>
              <input
                type="number"
                min={0}
                max={16}
                value={gpus}
                onChange={(e) => {
                  setGpus(Math.max(0, Number.parseInt(e.target.value, 10) || 0));
                  setPreflightResult(null);
                }}
                className="eo-settings-input h-7 w-full font-mono text-xs tabular-nums"
              />
            </label>

            <label className="block space-y-1">
              <span className="text-xs text-sp-text-secondary">
                {t("panels.insarRemote.walltimeLabel")}
              </span>
              <input
                type="number"
                min={1}
                max={168}
                value={walltimeHours}
                onChange={(e) => {
                  setWalltimeHours(Number.parseInt(e.target.value, 10) || 1);
                  setPreflightResult(null);
                }}
                className="eo-settings-input h-7 w-full font-mono text-xs tabular-nums"
              />
            </label>

            <label className="block space-y-1 col-span-2">
              <span className="text-xs text-sp-text-secondary">
                {t("panels.insarRemote.maxPullbackLabel")}
              </span>
              <input
                type="number"
                min={8}
                max={4096}
                value={maxPullbackMb}
                onChange={(e) => {
                  setMaxPullbackMb(Number.parseInt(e.target.value, 10) || 256);
                  setPreflightResult(null);
                }}
                className="eo-settings-input h-7 w-full font-mono text-xs tabular-nums"
              />
            </label>
          </div>

          {/* AOI Extent readout */}
          <div className="flex items-center justify-between gap-2 rounded-sp-sm bg-sp-card px-2 py-1 text-xs">
            <span className="text-sp-text-muted shrink-0">
              {t("panels.insarRemote.aoiExtentLabel")}
            </span>
            <span className="font-mono text-sp-text truncate tabular-nums">
              {aoiSnwe.map((n) => n.toFixed(2)).join(", ")}
            </span>
          </div>

          {/* Zero-write preflight action */}
          <button
            type="button"
            data-testid="remote-panel-preflight-btn"
            disabled={preflightBusy}
            onClick={() => void handlePreflight()}
            className="eo-settings-btn-secondary h-8 w-full justify-center px-3 text-xs disabled:opacity-50"
          >
            {preflightBusy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" strokeWidth={1.75} />
            ) : (
              <ShieldCheck className="h-3.5 w-3.5" strokeWidth={1.75} />
            )}
            <span>
              {preflightBusy
                ? t("panels.insarRemote.preflightingBtn")
                : t("panels.insarRemote.preflightBtn")}
            </span>
          </button>
        </div>
      )}

      {/* Error banner */}
      {errorMessage && (
        <div
          role="alert"
          data-testid="remote-panel-error"
          className="flex items-start gap-2 rounded-sp-sm bg-sp-danger-bg px-2.5 py-2 text-xs text-sp-danger-text"
        >
          <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" strokeWidth={1.75} />
          <span className="break-words">{errorMessage}</span>
        </div>
      )}

      {/* Preflight blocked feedback */}
      {preflightResult && !preflightResult.preflight.passed && (
        <div
          data-testid="remote-preflight-blocked"
          className="rounded-sp-sm bg-sp-danger-bg px-2.5 py-2 space-y-1 text-xs text-sp-danger-text"
        >
          <div className="font-semibold">{t("panels.insarRemote.preflightBlocked")}</div>
          {preflightResult.preflight.blockers.map((b, i) => (
            <div key={i} className="break-words">
              • {b}
            </div>
          ))}
        </div>
      )}

      {/* Inline submit confirmation card (core-hours + pullback volume cap + digest) */}
      {preflightResult && preflightResult.preflight.passed && (
        <div
          data-testid="remote-submit-confirm-card"
          className="rounded-sp-sm border border-sp-line bg-sp-card p-2.5 space-y-2 text-xs"
        >
          <div className="flex items-center justify-between gap-2">
            <span className="inline-flex items-center gap-1.5 font-semibold text-sp-success-text">
              <CheckCircle2 className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
              <span>{t("panels.insarRemote.submitConfirmTitle")}</span>
            </span>
          </div>

          <div className="flex flex-wrap gap-1.5 text-xs text-sp-text-secondary">
            <span className="rounded-sp-sm bg-sp-surface px-1.5 py-0.5 font-mono">
              {t("panels.insarRemote.preflightZoneW", {
                gb: preflightResult.preflight.zone_w_free_gb.toFixed(0),
              })}
            </span>
            <span className="rounded-sp-sm bg-sp-surface px-1.5 py-0.5 font-mono">
              {t("panels.insarRemote.preflightStages", {
                count: String(preflightResult.plan.stage_chain_count),
              })}
            </span>
            <span className="rounded-sp-sm bg-sp-surface px-1.5 py-0.5 font-mono">
              {t("panels.insarRemote.preflightDisk", {
                gb: estimate.estimatedDiskGb.toFixed(1),
              })}
            </span>
            {preflightResult.plan.empirical_guardrails_applied.length > 0 && (
              <span className="rounded-sp-sm bg-sp-surface px-1.5 py-0.5 font-mono">
                {t("panels.insarRemote.preflightGuardrails", {
                  count: String(preflightResult.plan.empirical_guardrails_applied.length),
                })}
              </span>
            )}
          </div>

          <dl className="divide-y divide-sp-divider/60 tabular-nums">
            <div className="flex items-center justify-between gap-2 py-1">
              <dt className="text-sp-text-muted">{t("panels.insarRemote.estCoreHoursLabel")}</dt>
              <dd
                data-testid="remote-est-core-hours"
                className="font-mono font-semibold text-sp-text"
              >
                {estimate.gpuHours > 0
                  ? t("panels.insarRemote.estCoreHoursGpuValue", {
                      cpu: String(estimate.cpuCoreHours),
                      gpu: String(estimate.gpuHours),
                    })
                  : t("panels.insarRemote.estCoreHoursValue", {
                      cpu: String(estimate.cpuCoreHours),
                    })}
              </dd>
            </div>
            <div className="flex items-center justify-between gap-2 py-1">
              <dt className="text-sp-text-muted">{t("panels.insarRemote.estPullbackLabel")}</dt>
              <dd
                data-testid="remote-est-pullback-mb"
                className="font-mono font-semibold text-sp-text"
              >
                {t("panels.insarRemote.estPullbackValue", {
                  mb: String(estimate.pullbackCapMb),
                })}
              </dd>
            </div>
            <div className="flex items-center justify-between gap-2 py-1">
              <dt className="text-sp-text-muted">{t("panels.insarRemote.planDigestLabel")}</dt>
              <dd className="font-mono text-sp-text-secondary">
                {preflightResult.plan.plan_digest_sha256.slice(0, 12)}
              </dd>
            </div>
          </dl>

          <button
            type="button"
            data-testid="remote-submit-confirm-btn"
            disabled={submitBusy}
            onClick={() => void handleConfirmSubmit()}
            className="eo-settings-btn-primary h-8 w-full justify-center px-3 text-xs disabled:opacity-50"
          >
            {submitBusy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" strokeWidth={1.75} />
            ) : (
              <Play className="h-3.5 w-3.5" strokeWidth={1.75} />
            )}
            <span>
              {submitBusy
                ? t("panels.insarRemote.submittingBtn")
                : t("panels.insarRemote.submitConfirmBtn")}
            </span>
          </button>
        </div>
      )}

      {/* Remote job supervisor card */}
      {activeJob && activeJobState && (
        <div
          data-testid="remote-job-supervisor-card"
          className="rounded-sp-sm border border-sp-line bg-sp-card p-2.5 space-y-2 text-xs"
        >
          <div className="flex items-center justify-between gap-2">
            <span className="font-semibold text-sp-text truncate">
              {t("panels.insarRemote.supervisorTitle")}
            </span>
            <div className="flex items-center gap-1.5 shrink-0">
              {isReconnected && (
                <span
                  data-testid="remote-job-reconnect-badge"
                  className="inline-flex items-center rounded-sp-sm bg-sp-warning-bg px-1.5 py-0.5 text-xs font-medium text-sp-warning-text"
                >
                  {t("panels.insarRemote.reconnectedBadge")}
                </span>
              )}
              <span
                data-testid="remote-job-state-pill"
                className={cn(
                  "inline-flex items-center rounded-sp-sm px-1.5 py-0.5 text-xs font-medium",
                  jobStateBadgeClass(activeJobState),
                )}
              >
                {t(`panels.insarRemote.states.${activeJobState}` as MessageKey)}
              </span>
            </div>
          </div>

          {submittedHandle?.reused_existing_job &&
            submittedHandle.client_submission_token === activeJob.client_submission_token && (
              <div className="text-xs text-sp-text-secondary">
                {t("panels.insarRemote.reusedJobBadge")}
              </div>
            )}

          <dl className="divide-y divide-sp-divider/60 tabular-nums">
            <div className="flex items-center justify-between gap-2 py-1">
              <dt className="text-sp-text-muted">{t("panels.insarRemote.jobIdLabel")}</dt>
              <dd className="font-mono text-sp-text">{activeJob.slurm_job_id || "—"}</dd>
            </div>
            {latestPoll?.elapsed && (
              <div className="flex items-center justify-between gap-2 py-1">
                <dt className="text-sp-text-muted">{t("panels.insarRemote.elapsedLabel")}</dt>
                <dd className="font-mono text-sp-text">{latestPoll.elapsed}</dd>
              </div>
            )}
            {latestPoll?.source && (
              <div className="flex items-center justify-between gap-2 py-1">
                <dt className="text-sp-text-muted">{t("panels.insarRemote.sourceLabel")}</dt>
                <dd className="font-mono text-sp-text-secondary">{latestPoll.source}</dd>
              </div>
            )}
          </dl>

          <div className="flex items-center gap-2">
            <button
              type="button"
              data-testid="remote-job-refresh-btn"
              disabled={refreshingJobs}
              onClick={() => void handleManualPoll()}
              className="eo-settings-btn-secondary h-7 px-2.5 text-xs disabled:opacity-50"
            >
              <RefreshCw
                className={cn("h-3.5 w-3.5", refreshingJobs && "animate-spin")}
                strokeWidth={1.75}
              />
              <span>{t("panels.insarRemote.refreshJobsBtn")}</span>
            </button>

            {!isTerminalJobState(activeJobState) && (
              <button
                type="button"
                data-testid="remote-job-cancel-btn"
                disabled={cancelBusy}
                onClick={() => void handleCancelJob()}
                className="eo-settings-btn-secondary h-7 flex-1 justify-center px-2.5 text-xs text-sp-danger-text disabled:opacity-50"
              >
                <Square className="h-3 w-3" strokeWidth={1.75} />
                <span>
                  {cancelBusy
                    ? t("panels.insarRemote.cancellingBtn")
                    : cancelConfirmArmed
                      ? t("panels.insarRemote.cancelConfirmBtn")
                      : t("panels.insarRemote.cancelBtn")}
                </span>
              </button>
            )}
          </div>

          {activeJobState === "succeeded" && (
            <button
              type="button"
              data-testid="remote-pullback-load-btn"
              disabled={pullbackBusy}
              onClick={() => void handlePullback()}
              className="eo-settings-btn-primary h-8 w-full justify-center px-3 text-xs disabled:opacity-50"
            >
              {pullbackBusy ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" strokeWidth={1.75} />
              ) : (
                <Download className="h-3.5 w-3.5" strokeWidth={1.75} />
              )}
              <span>
                {pullbackBusy
                  ? t("panels.insarRemote.pullingBackBtn")
                  : t("panels.insarRemote.pullbackBtn")}
              </span>
            </button>
          )}

          {pullbackReceipt && (
            <div
              data-testid="remote-pullback-receipt"
              className="rounded-sp-sm bg-sp-success-bg px-2.5 py-2 space-y-1 text-xs text-sp-success-text"
            >
              <div className="flex items-center gap-1.5 font-medium">
                <HardDrive className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
                <span>
                  {pullbackReceipt.quicklook_png_paths.length > 0
                    ? t("panels.insarRemote.pullbackDoneNotice", {
                        files: String(pullbackReceipt.verified_files.length),
                        size: formatBytesCompact(pullbackReceipt.total_bytes),
                      })
                    : t("panels.insarRemote.pullbackNoQuicklookNotice", {
                        files: String(pullbackReceipt.verified_files.length),
                        size: formatBytesCompact(pullbackReceipt.total_bytes),
                      })}
                </span>
              </div>
              <div className="font-mono text-xs truncate" title={pullbackReceipt.qc_summary_path}>
                {t("panels.insarRemote.qcSummaryLabel")}: {pullbackReceipt.stack_id}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
