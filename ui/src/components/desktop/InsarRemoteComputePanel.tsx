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
import { Wsl2SetupWizard } from "@/components/settings/Wsl2SetupWizard";
import type { RemoteComputeProjectBinding } from "@/shell/api/insarProject";
import { DEFAULT_WSL2_SLURM_PARTITION_SENTINEL } from "@/shell/api/wsl2Runtime";
import {
  extractAnyWsl2Code,
  formatWsl2BlockerMessage,
  isWsl2DiagnosticCode,
} from "@/lib/wsl2Localization";
import {
  DEFAULT_MAX_PULLBACK_BYTES,
  DOLPHIN_BANDWIDTH_OPTIONS,
  DOLPHIN_POLARIZATION_OPTIONS,
  MAX_PULLBACK_MB,
  REMOTE_ENGINE_OPTIONS,
  bboxWgs84ToSnwe,
  cancelRemoteComputeJob,
  deriveFreshRemoteRunDir,
  deriveIsce2TopsAuxOrbitDirs,
  estimateRemoteResources,
  formatBytesCompact,
  formatRemoteComputeError,
  isTerminalJobState,
  listRemoteComputeJobs,
  listRemoteProfiles,
  pollRemoteComputeJob,
  preflightRemoteCompute,
  pullbackRemoteComputeJob,
  registerRemotePullbackLayer,
  resolveDolphinSensor,
  resolveRemoteEngineKind,
  snweToBboxWgs84,
  submitRemoteComputeJob,
  type ComputeJobState,
  type DolphinBandwidthMode,
  type DolphinPolarization,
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
  remoteComputeBinding?: RemoteComputeProjectBinding | null;
  onPullbackComplete?: (receipt: RemotePullbackLandReceipt) => void;
}

const POLL_INTERVAL_MS = 10_000;
export const REMOTE_JOB_SPECS_STORAGE_KEY = "eostage.remoteCompute.jobSpecs.v1";

interface PersistedJobSpecSnapshot {
  engine: RemoteInsarEngineKind;
  sensor?: string;
  engine_params?: Record<string, unknown>;
  zone_r_slc_dir: string;
  zone_r_dem_path: string;
  slurm_partition: string;
  zone_w_run_dir: string;
  max_pullback_bytes: number;
}

function resolveBindingEngine(
  binding: RemoteComputeProjectBinding | null | undefined,
): RemoteInsarEngineKind | null {
  return resolveRemoteEngineKind(binding?.engine_kind ?? binding?.engine);
}

function readJobSpecSnapshots(): Record<string, PersistedJobSpecSnapshot> {
  try {
    if (typeof window === "undefined" || !window.localStorage) return {};
    const raw = window.localStorage.getItem(REMOTE_JOB_SPECS_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    return parsed as Record<string, PersistedJobSpecSnapshot>;
  } catch {
    return {};
  }
}

function saveJobSpecSnapshot(token: string, snapshot: PersistedJobSpecSnapshot): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    const store = readJobSpecSnapshots();
    store[token] = snapshot;
    const keys = Object.keys(store);
    if (keys.length > 50) {
      for (const oldKey of keys.slice(0, keys.length - 50)) {
        delete store[oldKey];
      }
    }
    window.localStorage.setItem(REMOTE_JOB_SPECS_STORAGE_KEY, JSON.stringify(store));
  } catch {
    // Ignore storage quota or restricted context errors
  }
}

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
    String(now.getUTCSeconds()).padStart(2, "0"),
  ].join("");
  const rand = Math.random().toString(36).slice(2, 6);
  return `remote-${stamp}-${rand}`;
}

export function InsarRemoteComputePanel({
  projectId,
  projectRoot = null,
  projectAoiBbox = null,
  activeRecipeId = null,
  remoteComputeBinding = null,
  onPullbackComplete,
}: InsarRemoteComputePanelProps) {
  const { t } = useI18n();
  const effectiveProjectId = projectId?.trim() || "default-project";
  const trimmedProjectRoot = projectRoot?.trim() || "";
  const hasProjectRoot = trimmedProjectRoot.length > 0;
  const aoiSnwe = useMemo(() => bboxWgs84ToSnwe(projectAoiBbox), [projectAoiBbox]);
  const aoiBboxWgs84 = useMemo(() => snweToBboxWgs84(aoiSnwe), [aoiSnwe]);
  const formattedSnwe = useMemo(
    () => aoiSnwe.map((n) => n.toFixed(2)).join(", "),
    [aoiSnwe],
  );

  const [targetMode, setTargetMode] = useState<"remote_ssh_slurm" | "local_wsl2">(
    "remote_ssh_slurm",
  );
  const [wsl2Ready, setWsl2Ready] = useState(false);
  const [profiles, setProfiles] = useState<RemoteSshProfileRecord[]>([]);
  const [loadingProfiles, setLoadingProfiles] = useState(true);
  const [selectedProfileId, setSelectedProfileId] = useState<string>(
    remoteComputeBinding?.profile_id?.trim() || "",
  );
  const targetModeRef = useRef(targetMode);
  targetModeRef.current = targetMode;

  const [engine, setEngine] = useState<RemoteInsarEngineKind>(
    resolveBindingEngine(remoteComputeBinding) ?? "isce2_tops_stack",
  );
  const [dolphinBandwidthMode, setDolphinBandwidthMode] =
    useState<DolphinBandwidthMode>("opera_s1_cslc");
  const [dolphinPolarization, setDolphinPolarization] =
    useState<DolphinPolarization>("VV");
  const [runId, setRunId] = useState<string>(() => makeRunId());
  const [zoneRSlcDir, setZoneRSlcDir] = useState<string>(
    remoteComputeBinding?.zone_r_slc_dir?.trim() || "",
  );
  const [zoneRDemPath, setZoneRDemPath] = useState<string>(
    remoteComputeBinding?.zone_r_dem_path?.trim() || "",
  );
  const [zoneWRunDir, setZoneWRunDir] = useState<string>(() => {
    const rawRoot =
      remoteComputeBinding?.remote_work_root?.trim() ||
      remoteComputeBinding?.zone_w_run_dir?.trim() ||
      "";
    if (!rawRoot) return "";
    return deriveFreshRemoteRunDir(rawRoot, runId, remoteComputeBinding?.last_run_id);
  });
  const [slurmPartition, setSlurmPartition] = useState<string>(
    remoteComputeBinding?.slurm_partition?.trim() || "",
  );
  const [cpusPerTask, setCpusPerTask] = useState<number>(8);
  const [memGb, setMemGb] = useState<number>(32);
  const [gpus, setGpus] = useState<number>(0);
  const [walltimeHours, setWalltimeHours] = useState<number>(12);
  const [maxPullbackMb, setMaxPullbackMb] = useState<number>(
    Math.min(MAX_PULLBACK_MB, Math.round(DEFAULT_MAX_PULLBACK_BYTES / (1024 * 1024))),
  );

  const [preflightBusy, setPreflightBusy] = useState(false);
  const [preflightResult, setPreflightResult] = useState<RemotePreflightResponse | null>(null);
  const [submitBusy, setSubmitBusy] = useState(false);
  const [submittedHandle, setSubmittedHandle] = useState<SubmittedJobHandle | null>(null);

  const [jobs, setJobs] = useState<RemoteJobRecord[]>([]);
  const [reconcileWarnings, setReconcileWarnings] = useState<string[]>([]);
  const [activeToken, setActiveToken] = useState<string | null>(null);
  const [latestPoll, setLatestPoll] = useState<SlurmReconcileResult | null>(null);
  const [refreshingJobs, setRefreshingJobs] = useState(false);
  const [cancelConfirmArmed, setCancelConfirmArmed] = useState(false);
  const [cancelBusy, setCancelBusy] = useState(false);
  const [pullbackBusy, setPullbackBusy] = useState(false);
  const [pullbackReceipt, setPullbackReceipt] = useState<RemotePullbackLandReceipt | null>(null);
  const [errorState, setErrorState] = useState<
    | { kind: "raw"; err: unknown }
    | { kind: "validation"; text: string }
    | null
  >(null);

  const activeDistroName =
    profiles.find((p) => p.profile_id === selectedProfileId)?.wsl2_target?.distro_name?.trim() ||
    undefined;

  const resolvedError = useMemo(() => {
    if (!errorState) return null;
    if (errorState.kind === "validation") {
      return { text: errorState.text, code: null as string | null, detail: null as string | null };
    }
    const formatted = formatRemoteComputeError(
      errorState.err,
      t as (key: string, params?: Record<string, string | number>) => string,
      { distroName: activeDistroName },
    );
    return {
      text: t("panels.insarRemote.errorPrefix", { error: formatted.summary }),
      code: formatted.code,
      detail: formatted.detail,
    };
  }, [activeDistroName, errorState, t]);

  const mountedRef = useRef(true);
  const requestSeqRef = useRef(0);
  const preflightReqSeqRef = useRef(0);
  const preflightSpecSigRef = useRef<string | null>(null);
  const currentSpecSigRef = useRef<string>("");
  const prevProjectIdRef = useRef<string>(effectiveProjectId);
  const effectiveProjectIdRef = useRef<string>(effectiveProjectId);
  effectiveProjectIdRef.current = effectiveProjectId;
  const runIdRef = useRef(runId);
  runIdRef.current = runId;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // Reset per-project form & preflight state if projectId switches while panel remains mounted.
  useEffect(() => {
    if (prevProjectIdRef.current === effectiveProjectId) return;
    prevProjectIdRef.current = effectiveProjectId;
    preflightReqSeqRef.current += 1;
    preflightSpecSigRef.current = null;
    const nextRunId = makeRunId();
    runIdRef.current = nextRunId;
    setRunId(nextRunId);
    setSelectedProfileId(remoteComputeBinding?.profile_id?.trim() || "");
    setEngine(resolveBindingEngine(remoteComputeBinding) ?? "isce2_tops_stack");
    setZoneRSlcDir(remoteComputeBinding?.zone_r_slc_dir?.trim() || "");
    setZoneRDemPath(remoteComputeBinding?.zone_r_dem_path?.trim() || "");
    const rawRoot =
      remoteComputeBinding?.remote_work_root?.trim() ||
      remoteComputeBinding?.zone_w_run_dir?.trim() ||
      "";
    setZoneWRunDir(
      rawRoot
        ? deriveFreshRemoteRunDir(rawRoot, nextRunId, remoteComputeBinding?.last_run_id)
        : "",
    );
    setSlurmPartition(remoteComputeBinding?.slurm_partition?.trim() || "");
    setPreflightBusy(false);
    setPreflightResult(null);
    setSubmittedHandle(null);
    setLatestPoll(null);
    setPullbackReceipt(null);
    setCancelConfirmArmed(false);
    setErrorState(null);
  }, [effectiveProjectId, remoteComputeBinding]);

  useEffect(() => {
    setCancelConfirmArmed(false);
  }, [activeToken]);

  const isLocalWsl2Mode = targetMode === "local_wsl2";

  const modeProfiles = useMemo(
    () => profiles.filter((p) => (p.target_kind === "local_wsl2") === isLocalWsl2Mode),
    [profiles, isLocalWsl2Mode],
  );

  const selectedProfile = useMemo(
    () =>
      modeProfiles.find((p) => p.profile_id === selectedProfileId) ??
      profiles.find((p) => p.profile_id === selectedProfileId) ??
      null,
    [modeProfiles, profiles, selectedProfileId],
  );

  const isSelectedLocalWsl2 = isLocalWsl2Mode || selectedProfile?.target_kind === "local_wsl2";
  const effectiveEngine: RemoteInsarEngineKind = isLocalWsl2Mode
    ? "isce3_compass_nisar"
    : engine;

  const applyProfileDefaults = useCallback(
    (profile: RemoteSshProfileRecord, overwrite = false) => {
      setZoneRSlcDir((prev) => {
        if (!overwrite && prev.trim()) return prev;
        return profile.default_zone_r_root
          ? `${profile.default_zone_r_root.replace(/\/+$/, "")}/slc`
          : "";
      });
      setZoneRDemPath((prev) => {
        if (!overwrite && prev.trim()) return prev;
        return profile.default_zone_r_root
          ? `${profile.default_zone_r_root.replace(/\/+$/, "")}/dem.tif`
          : "";
      });
      setZoneWRunDir((prev) => {
        if (!overwrite && prev.trim()) return prev;
        return profile.default_zone_w_root
          ? `${profile.default_zone_w_root.replace(/\/+$/, "")}/${effectiveProjectId}/${runIdRef.current}`
          : "";
      });
      setSlurmPartition((prev) => {
        if (!overwrite && prev.trim()) return prev;
        return profile.default_partition ?? "";
      });
    },
    [effectiveProjectId],
  );

  const handleWsl2ProfileSynced = useCallback(
    (synced: RemoteSshProfileRecord) => {
      setProfiles((prev) => {
        const idx = prev.findIndex((p) => p.profile_id === synced.profile_id);
        if (idx >= 0) {
          const next = [...prev];
          next[idx] = synced;
          return next;
        }
        return [...prev, synced];
      });
      if (targetModeRef.current === "local_wsl2") {
        setSelectedProfileId(synced.profile_id);
        applyProfileDefaults(synced, false);
      }
    },
    [applyProfileDefaults],
  );

  const handleTargetModeChange = useCallback(
    (nextMode: "remote_ssh_slurm" | "local_wsl2") => {
      setTargetMode(nextMode);
      setPreflightResult(null);
      setErrorState(null);
      const wantWsl2 = nextMode === "local_wsl2";
      if (wantWsl2) {
        setEngine("isce3_compass_nisar");
      }
      const matching = profiles.filter((p) => (p.target_kind === "local_wsl2") === wantWsl2);
      if (matching.length > 0) {
        setSelectedProfileId(matching[0].profile_id);
        applyProfileDefaults(matching[0], true);
      } else {
        setSelectedProfileId("");
      }
    },
    [applyProfileDefaults, profiles],
  );

  const loadProfilesAndJobs = useCallback(
    async (reconcileActive: boolean) => {
      const reqSeq = ++requestSeqRef.current;
      setRefreshingJobs(true);
      try {
        const [profileList, jobRes] = await Promise.all([
          listRemoteProfiles(),
          listRemoteComputeJobs({ reconcileActive }),
        ]);
        if (!mountedRef.current || reqSeq !== requestSeqRef.current) return;
        setProfiles(profileList);
        const wantWsl2 = targetModeRef.current === "local_wsl2";
        const modeList = profileList.filter((p) => (p.target_kind === "local_wsl2") === wantWsl2);
        if (modeList.length > 0) {
          setSelectedProfileId((prev) => {
            const existing = modeList.find((p) => p.profile_id === prev);
            const fromBinding = remoteComputeBinding?.profile_id
              ? modeList.find((p) => p.profile_id === remoteComputeBinding.profile_id)
              : undefined;
            const chosen = existing ?? fromBinding ?? modeList[0];
            applyProfileDefaults(chosen, false);
            return chosen.profile_id;
          });
        }
        setReconcileWarnings(jobRes.reconcile_warnings ?? []);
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
        } else {
          setActiveToken(null);
        }
      } catch (err) {
        if (!mountedRef.current || reqSeq !== requestSeqRef.current) return;
        setErrorState({ kind: "raw", err });
      } finally {
        if (mountedRef.current && reqSeq === requestSeqRef.current) {
          setLoadingProfiles(false);
          setRefreshingJobs(false);
        }
      }
    },
    [applyProfileDefaults, projectId, remoteComputeBinding?.profile_id, t],
  );

  useEffect(() => {
    void loadProfilesAndJobs(true);
  }, [loadProfilesAndJobs]);

  const modeJobs = useMemo(() => {
    const wsl2Ids = new Set(
      profiles.filter((p) => p.target_kind === "local_wsl2").map((p) => p.profile_id),
    );
    return jobs.filter((j) => {
      const isWsl2Job = wsl2Ids.has(j.profile_id) || j.profile_id.startsWith("local-wsl2");
      return isLocalWsl2Mode ? isWsl2Job : !isWsl2Job;
    });
  }, [isLocalWsl2Mode, jobs, profiles]);

  const activeJob = useMemo(
    () => modeJobs.find((j) => j.client_submission_token === activeToken) ?? modeJobs[0] ?? null,
    [activeToken, modeJobs],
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

  const clampedPullbackMb = Math.max(1, Math.min(MAX_PULLBACK_MB, Math.round(maxPullbackMb) || 1));

  // Always uses fresh independent `runId` for new preflight/submit (never reuses activeJob.run_id).
  const buildSpec = useCallback((): InsarStackJobSpec => {
    const engineMeta =
      REMOTE_ENGINE_OPTIONS.find((opt) => opt.engine === effectiveEngine) ??
      REMOTE_ENGINE_OPTIONS[0];
    const slcTrimmed = zoneRSlcDir.trim();
    const topsAuxOrbit =
      effectiveEngine === "isce2_tops_stack"
        ? deriveIsce2TopsAuxOrbitDirs({
            zoneRSlcDir: slcTrimmed,
            zoneRRoot: slcTrimmed ? null : selectedProfile?.default_zone_r_root,
          })
        : null;
    const isDolphin = effectiveEngine === "opera_dolphin";
    const resolvedSensor = isDolphin
      ? resolveDolphinSensor(dolphinBandwidthMode)
      : engineMeta.defaultSensor;
    const resolvedEngineParams: Record<string, unknown> = isDolphin
      ? {
          bandwidth_mode: dolphinBandwidthMode,
          polarization: dolphinPolarization,
        }
      : {};
    return {
      target_profile_id: selectedProfileId,
      project_id: effectiveProjectId,
      run_id: runId,
      engine: effectiveEngine,
      sensor: resolvedSensor,
      aoi_bbox_snwe: aoiSnwe,
      zone_r_slc_dir: slcTrimmed,
      zone_r_dem_path: zoneRDemPath.trim(),
      ...(topsAuxOrbit
        ? {
            zone_r_aux_dir: topsAuxOrbit.zone_r_aux_dir,
            zone_r_orbit_dir: topsAuxOrbit.zone_r_orbit_dir,
          }
        : {}),
      zone_w_run_dir: zoneWRunDir.trim(),
      slurm_partition: isSelectedLocalWsl2
        ? (slurmPartition.trim() || DEFAULT_WSL2_SLURM_PARTITION_SENTINEL)
        : slurmPartition.trim(),
      slurm_account: isSelectedLocalWsl2 ? null : (selectedProfile?.default_account ?? null),
      cpus_per_task: Math.max(1, Math.trunc(cpusPerTask) || 1),
      mem_gb: Math.max(1, Math.trunc(memGb) || 1),
      gpus: Math.max(0, Math.trunc(gpus) || 0),
      walltime_hours: Math.max(1, Math.trunc(walltimeHours) || 1),
      engine_params: resolvedEngineParams,
      run_remote_mintpy: false,
      max_pullback_bytes: clampedPullbackMb * 1024 * 1024,
    };
  }, [
    aoiSnwe,
    clampedPullbackMb,
    cpusPerTask,
    dolphinBandwidthMode,
    dolphinPolarization,
    effectiveEngine,
    effectiveProjectId,
    gpus,
    isSelectedLocalWsl2,
    memGb,
    runId,
    selectedProfile?.default_account,
    selectedProfile?.default_zone_r_root,
    selectedProfileId,
    slurmPartition,
    walltimeHours,
    zoneRDemPath,
    zoneRSlcDir,
    zoneWRunDir,
  ]);

  const currentSpecSig = useMemo(() => JSON.stringify(buildSpec()), [buildSpec]);
  currentSpecSigRef.current = currentSpecSig;

  // Invalidate any cached or in-flight preflight whenever ANY buildSpec() input changes
  // (paths, AOI, Slurm resources, Dolphin params, profile defaults, or project switch) so
  // a stale plan_digest_sha256 can never be submitted.
  useEffect(() => {
    preflightReqSeqRef.current += 1;
    setPreflightBusy(false);
    if (preflightSpecSigRef.current !== null && preflightSpecSigRef.current !== currentSpecSig) {
      preflightSpecSigRef.current = null;
      setPreflightResult(null);
    }
  }, [currentSpecSig]);

  const estimate = useMemo(
    () =>
      estimateRemoteResources(
        {
          cpus_per_task: cpusPerTask,
          gpus,
          walltime_hours: walltimeHours,
          max_pullback_bytes: clampedPullbackMb * 1024 * 1024,
        },
        preflightResult?.plan ?? null,
      ),
    [clampedPullbackMb, cpusPerTask, gpus, preflightResult?.plan, walltimeHours],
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
    setErrorState(null);
    if (
      !selectedProfileId ||
      !zoneRSlcDir.trim() ||
      !zoneRDemPath.trim() ||
      !zoneWRunDir.trim() ||
      (!isSelectedLocalWsl2 && !slurmPartition.trim())
    ) {
      setErrorState({ kind: "validation", text: t("panels.insarRemote.validationPathsRequired") });
      return;
    }
    const spec = buildSpec();
    const specSig = JSON.stringify(spec);
    const preflightSeq = ++preflightReqSeqRef.current;
    setPreflightBusy(true);
    try {
      const resp = await preflightRemoteCompute(spec);
      if (
        !mountedRef.current ||
        preflightReqSeqRef.current !== preflightSeq ||
        currentSpecSigRef.current !== specSig
      ) {
        return;
      }
      preflightSpecSigRef.current = specSig;
      setPreflightResult(resp);
    } catch (err) {
      if (!mountedRef.current || preflightReqSeqRef.current !== preflightSeq) return;
      setErrorState({ kind: "raw", err });
    } finally {
      if (mountedRef.current && preflightReqSeqRef.current === preflightSeq) {
        setPreflightBusy(false);
      }
    }
  };

  const handleConfirmSubmit = async () => {
    if (!preflightResult || !preflightResult.preflight.passed) return;
    const spec = buildSpec();
    const specSig = JSON.stringify(spec);
    if (preflightSpecSigRef.current !== specSig) {
      preflightSpecSigRef.current = null;
      setPreflightResult(null);
      return;
    }
    const capturedProjectId = effectiveProjectIdRef.current;
    setErrorState(null);
    setSubmitBusy(true);
    try {
      const submittedRunId = spec.run_id;
      const handle = await submitRemoteComputeJob({
        spec,
        plan: preflightResult.plan,
        expectedPlanDigestSha256: preflightResult.plan.plan_digest_sha256,
      });
      if (!mountedRef.current || effectiveProjectIdRef.current !== capturedProjectId) return;

      saveJobSpecSnapshot(handle.client_submission_token, {
        engine: handle.engine ?? spec.engine,
        sensor: spec.sensor,
        engine_params: spec.engine_params,
        zone_r_slc_dir: spec.zone_r_slc_dir,
        zone_r_dem_path: spec.zone_r_dem_path,
        slurm_partition: spec.slurm_partition,
        zone_w_run_dir: handle.zone_w_run_dir || spec.zone_w_run_dir,
        max_pullback_bytes: spec.max_pullback_bytes ?? DEFAULT_MAX_PULLBACK_BYTES,
      });

      setSubmittedHandle(handle);
      const now = Date.now();
      const handleState = (handle as SubmittedJobHandle & { state?: ComputeJobState }).state;
      setJobs((prev) => {
        const existing = prev.find(
          (j) => j.client_submission_token === handle.client_submission_token,
        );
        const nextState: ComputeJobState =
          handleState ??
          (handle.reused_existing_job && existing ? existing.state : "pending");
        const record: RemoteJobRecord = {
          client_submission_token: handle.client_submission_token,
          project_id: handle.project_id,
          run_id: handle.run_id,
          profile_id: spec.target_profile_id,
          plan_digest_sha256: handle.plan_digest_sha256,
          slurm_job_name: handle.slurm_job_name,
          slurm_job_id: handle.slurm_job_id,
          dependent_job_ids: handle.dependent_job_ids,
          zone_w_run_dir: handle.zone_w_run_dir,
          state: nextState,
          created_at_epoch_ms: existing?.created_at_epoch_ms ?? now,
          updated_at_epoch_ms: now,
          reconnect_history: existing?.reconnect_history ?? [],
        };
        return [
          record,
          ...prev.filter((j) => j.client_submission_token !== handle.client_submission_token),
        ];
      });
      setActiveToken(handle.client_submission_token);
      preflightSpecSigRef.current = null;
      setPreflightResult(null);

      // Roll a fresh runId for the next submission and keep default zoneWRunDir in sync.
      const nextRunId = makeRunId();
      setRunId(nextRunId);
      setZoneWRunDir((prev) => {
        const trimmed = prev.trim();
        if (trimmed.endsWith(`/${submittedRunId}`)) {
          return `${trimmed.slice(0, -submittedRunId.length)}${nextRunId}`;
        }
        return prev;
      });
    } catch (err) {
      if (!mountedRef.current) return;
      setErrorState({ kind: "raw", err });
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
    setErrorState(null);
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
      setErrorState({ kind: "raw", err });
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
    setErrorState(null);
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
      setErrorState({ kind: "raw", err });
    } finally {
      if (mountedRef.current) setCancelBusy(false);
    }
  };

  const handlePullback = async () => {
    if (!activeJob || !hasProjectRoot) return;
    setPullbackBusy(true);
    setErrorState(null);
    try {
      const baseSpec = buildSpec();
      const snapshots = readJobSpecSnapshots();
      const savedSnap = snapshots[activeJob.client_submission_token] ?? null;
      const jobProfile =
        profiles.find((p) => p.profile_id === activeJob.profile_id) ?? selectedProfile;
      const resolvedEngine: RemoteInsarEngineKind =
        savedSnap?.engine ??
        (submittedHandle &&
        submittedHandle.client_submission_token === activeJob.client_submission_token
          ? submittedHandle.engine
          : null) ??
        resolveBindingEngine(remoteComputeBinding) ??
        baseSpec.engine;
      const engineMeta =
        REMOTE_ENGINE_OPTIONS.find((opt) => opt.engine === resolvedEngine) ??
        REMOTE_ENGINE_OPTIONS[0];
      const profileZoneR = jobProfile?.default_zone_r_root?.replace(/\/+$/, "") || "";
      const resolvedSlcDir =
        savedSnap?.zone_r_slc_dir ||
        remoteComputeBinding?.zone_r_slc_dir?.trim() ||
        baseSpec.zone_r_slc_dir ||
        (profileZoneR ? `${profileZoneR}/slc` : "");
      const resolvedTopsAuxOrbit =
        resolvedEngine === "isce2_tops_stack"
          ? deriveIsce2TopsAuxOrbitDirs({
              zoneRSlcDir: resolvedSlcDir,
              zoneRRoot: resolvedSlcDir ? null : profileZoneR,
            })
          : null;
      const resolvedEngineParams: Record<string, unknown> =
        savedSnap?.engine_params ??
        (resolvedEngine === "opera_dolphin"
          ? engine === "opera_dolphin"
            ? {
                bandwidth_mode: dolphinBandwidthMode,
                polarization: dolphinPolarization,
              }
            : {
                bandwidth_mode: "opera_s1_cslc",
                polarization: "VV",
              }
          : {});
      const resolvedSensor: string =
        savedSnap?.sensor ??
        (resolvedEngine === "opera_dolphin"
          ? resolveDolphinSensor(
              ((resolvedEngineParams.bandwidth_mode as DolphinBandwidthMode | undefined) ??
                "opera_s1_cslc"),
            )
          : engineMeta.defaultSensor);
      const resolvedSpec: InsarStackJobSpec = {
        ...baseSpec,
        target_profile_id: activeJob.profile_id,
        project_id: activeJob.project_id,
        run_id: activeJob.run_id,
        engine: resolvedEngine,
        sensor: resolvedSensor,
        engine_params: resolvedEngineParams,
        zone_r_slc_dir: resolvedSlcDir,
        zone_r_dem_path:
          savedSnap?.zone_r_dem_path ||
          remoteComputeBinding?.zone_r_dem_path?.trim() ||
          baseSpec.zone_r_dem_path ||
          (profileZoneR ? `${profileZoneR}/dem.tif` : ""),
        zone_r_aux_dir: resolvedTopsAuxOrbit?.zone_r_aux_dir ?? baseSpec.zone_r_aux_dir,
        zone_r_orbit_dir: resolvedTopsAuxOrbit?.zone_r_orbit_dir ?? baseSpec.zone_r_orbit_dir,
        slurm_partition:
          savedSnap?.slurm_partition ||
          remoteComputeBinding?.slurm_partition?.trim() ||
          baseSpec.slurm_partition ||
          jobProfile?.default_partition ||
          ((activeJob as RemoteJobRecord & { target_kind?: string }).target_kind === "local_wsl2" ||
          jobProfile?.target_kind === "local_wsl2" ||
          isSelectedLocalWsl2
            ? DEFAULT_WSL2_SLURM_PARTITION_SENTINEL
            : "compute"),
        zone_w_run_dir:
          activeJob.zone_w_run_dir ||
          savedSnap?.zone_w_run_dir ||
          remoteComputeBinding?.remote_work_root?.trim() ||
          baseSpec.zone_w_run_dir,
        max_pullback_bytes: Math.min(
          DEFAULT_MAX_PULLBACK_BYTES,
          savedSnap?.max_pullback_bytes ?? baseSpec.max_pullback_bytes ?? DEFAULT_MAX_PULLBACK_BYTES,
        ),
      };

      const handle: SubmittedJobHandle =
        submittedHandle &&
        submittedHandle.client_submission_token === activeJob.client_submission_token
          ? submittedHandle
          : {
              engine: resolvedEngine,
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
        spec: resolvedSpec,
        handle,
        project_root: trimmedProjectRoot,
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
      setErrorState({ kind: "raw", err });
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

      {/* Compute Target Switcher: Remote SSH/SLURM vs Local WSL2 */}
      <div
        role="tablist"
        aria-label={t("panels.insarRemote.targetModeLabel")}
        data-testid="remote-panel-target-switcher"
        className="grid grid-cols-2 gap-1 rounded-sp-sm border border-sp-line bg-sp-card p-0.5"
      >
        <button
          type="button"
          role="tab"
          data-testid="remote-panel-target-ssh"
          aria-selected={targetMode === "remote_ssh_slurm"}
          onClick={() => handleTargetModeChange("remote_ssh_slurm")}
          className={cn(
            "h-7 rounded-sp-sm px-2 text-xs font-medium transition-colors cursor-pointer truncate",
            targetMode === "remote_ssh_slurm"
              ? "bg-sp-surface text-sp-text shadow-xs"
              : "text-sp-text-muted hover:text-sp-text",
          )}
        >
          {t("panels.insarRemote.targetModeSshSlurm")}
        </button>
        <button
          type="button"
          role="tab"
          data-testid="remote-panel-target-wsl2"
          aria-selected={targetMode === "local_wsl2"}
          onClick={() => handleTargetModeChange("local_wsl2")}
          className={cn(
            "h-7 rounded-sp-sm px-2 text-xs font-medium transition-colors cursor-pointer truncate",
            targetMode === "local_wsl2"
              ? "bg-sp-surface text-sp-text shadow-xs"
              : "text-sp-text-muted hover:text-sp-text",
          )}
        >
          {t("panels.insarRemote.targetModeLocalWsl2")}
        </button>
      </div>

      {isLocalWsl2Mode && (
        <Wsl2SetupWizard
          compact
          onReadyChange={setWsl2Ready}
          onProfileSynced={handleWsl2ProfileSynced}
        />
      )}

      {(!isLocalWsl2Mode || wsl2Ready || modeProfiles.length > 0 || modeJobs.length > 0) && (
        <>
      {/* Reconcile warnings banner */}
      {reconcileWarnings.length > 0 && (
        <div
          role="status"
          data-testid="remote-reconcile-warnings"
          className="rounded-sp-sm bg-sp-warning-bg px-2.5 py-2 space-y-1 text-xs text-sp-warning-text"
        >
          <div className="flex items-center gap-1.5 font-semibold">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
            <span>{t("panels.insarRemote.reconcileWarningsTitle")}</span>
          </div>
          {reconcileWarnings.map((w, idx) => (
            <div key={idx} className="break-words">
              • {w}
            </div>
          ))}
        </div>
      )}

      {/* No profile notice */}
      {!isLocalWsl2Mode && !loadingProfiles && modeProfiles.length === 0 && (
        <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-2 text-xs text-sp-text-secondary leading-relaxed">
          {t("panels.insarRemote.noProfileHint")}
        </div>
      )}

      {/* Cluster / Local WSL2 Target & Engine selectors */}
      {modeProfiles.length > 0 && (!isLocalWsl2Mode || wsl2Ready || modeProfiles.some((p) => p.target_kind === "local_wsl2")) && (
        <div className="space-y-2">
          <div className="space-y-1">
            <span className="block text-xs font-medium text-sp-text-secondary">
              {t("panels.insarRemote.profileLabel")}
            </span>
            <SpSelect
              data-testid="remote-panel-profile-select"
              value={selectedProfileId}
              options={modeProfiles.map((p) => ({
                value: p.profile_id,
                label:
                  p.target_kind === "local_wsl2"
                    ? `${p.display_name} (WSL2 · ${p.wsl2_target?.distro_name ?? "EOStage-ISCE3"})`
                    : `${p.display_name} (${p.user}@${p.host})`,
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
              value={effectiveEngine}
              options={(
                isLocalWsl2Mode
                  ? REMOTE_ENGINE_OPTIONS.filter((opt) => opt.engine === "isce3_compass_nisar")
                  : REMOTE_ENGINE_OPTIONS
              ).map((opt) => ({
                value: opt.engine,
                label: t(`panels.insarRemote.engines.${opt.engine}` as MessageKey),
              }))}
              onChange={handleEngineChange}
            />
          </div>

          {!isLocalWsl2Mode && effectiveEngine === "opera_dolphin" && (
            <div className="grid grid-cols-2 gap-2">
              <div className="space-y-1 min-w-0">
                <span className="block text-xs text-sp-text-secondary">
                  {t("panels.insarRemote.dolphinModeLabel")}
                </span>
                <SpSelect
                  data-testid="remote-panel-dolphin-mode-select"
                  value={dolphinBandwidthMode}
                  options={DOLPHIN_BANDWIDTH_OPTIONS.map((opt) => ({
                    value: opt.value,
                    label: t(`panels.insarRemote.dolphinModes.${opt.value}` as MessageKey),
                  }))}
                  onChange={(val) => {
                    const nextMode = val as DolphinBandwidthMode;
                    const modeMeta = DOLPHIN_BANDWIDTH_OPTIONS.find(
                      (opt) => opt.value === nextMode,
                    );
                    setDolphinBandwidthMode(nextMode);
                    if (modeMeta) {
                      setDolphinPolarization(modeMeta.defaultPolarization);
                    }
                    setPreflightResult(null);
                  }}
                />
              </div>
              <div className="space-y-1 min-w-0">
                <span className="block text-xs text-sp-text-secondary">
                  {t("panels.insarRemote.dolphinPolLabel")}
                </span>
                <SpSelect
                  data-testid="remote-panel-dolphin-pol-select"
                  value={dolphinPolarization}
                  options={DOLPHIN_POLARIZATION_OPTIONS.map((pol) => ({
                    value: pol,
                    label: pol,
                  }))}
                  onChange={(val) => {
                    setDolphinPolarization(val as DolphinPolarization);
                    setPreflightResult(null);
                  }}
                />
              </div>
            </div>
          )}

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

          {/* Resource grid (SLURM partition hidden in Local WSL2 mode) */}
          <div className="grid grid-cols-2 gap-2">
            {!isLocalWsl2Mode && (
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
            )}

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
                data-testid="remote-panel-max-pullback"
                min={8}
                max={MAX_PULLBACK_MB}
                value={maxPullbackMb}
                onChange={(e) => {
                  const parsed = Number.parseInt(e.target.value, 10);
                  setMaxPullbackMb(
                    Number.isFinite(parsed)
                      ? Math.max(1, Math.min(MAX_PULLBACK_MB, parsed))
                      : MAX_PULLBACK_MB,
                  );
                  setPreflightResult(null);
                }}
                className="eo-settings-input h-7 w-full font-mono text-xs tabular-nums"
              />
            </label>
          </div>

          {/* AOI Extent readout */}
          <div
            className="flex flex-col gap-0.5 rounded-sp-sm bg-sp-card px-2 py-1.5 text-xs"
            title={`SNWE: ${formattedSnwe}`}
          >
            <span className="text-sp-text-muted">
              {t("panels.insarRemote.aoiExtentLabel")}
            </span>
            <span
              data-testid="remote-panel-aoi-snwe"
              className="font-mono text-sp-text tabular-nums leading-snug break-words"
            >
              {formattedSnwe}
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
      {resolvedError && (() => {
        const isWsl2Err = isWsl2DiagnosticCode(resolvedError.code);
        const rawDiag = resolvedError.detail ?? resolvedError.code ?? undefined;
        return (
          <div
            role="alert"
            data-testid="remote-panel-error"
            title={rawDiag}
            className="flex items-start gap-2 rounded-sp-sm bg-sp-danger-bg px-2.5 py-2 text-xs text-sp-danger-text"
          >
            <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" strokeWidth={1.75} />
            <div className="min-w-0 flex-1 space-y-1">
              <div className="flex flex-wrap items-center gap-1.5 min-w-0">
                <span className="break-words">{resolvedError.text}</span>
                {resolvedError.code && !isWsl2Err && (
                  <code
                    data-testid="remote-panel-error-code"
                    className="rounded-sp-sm border border-sp-danger-text/20 bg-sp-surface/60 px-1.5 py-0.5 font-mono text-xs text-sp-text-muted shrink-0"
                  >
                    {resolvedError.code}
                  </code>
                )}
              </div>
              {isWsl2Err && rawDiag && (
                <details className="text-sp-text-muted">
                  <summary className="cursor-pointer select-none text-xs hover:text-sp-text-secondary">
                    {t("settings.remoteCompute.wsl2.diagnosticCodeLabel")}
                  </summary>
                  <code
                    data-testid="remote-panel-error-code"
                    className="mt-1 block font-mono text-xs break-all"
                  >
                    {rawDiag}
                  </code>
                </details>
              )}
            </div>
          </div>
        );
      })()}

      {/* Preflight blocked feedback */}
      {preflightResult && !preflightResult.preflight.passed && (() => {
        const translateDynamic = t as (key: string, params?: Record<string, string | number>) => string;
        const localizedBlockers = preflightResult.preflight.blockers.map((b) => {
          const wsl2Code = extractAnyWsl2Code(b);
          return wsl2Code
            ? formatWsl2BlockerMessage(b, translateDynamic, activeDistroName)
            : { code: null as string | null, message: b, raw: b };
        });
        const rawWsl2Diagnostics = localizedBlockers
          .filter((entry) => Boolean(entry.code))
          .map((entry) => entry.raw);
        return (
          <div
            data-testid="remote-preflight-blocked"
            className="rounded-sp-sm bg-sp-danger-bg px-2.5 py-2 space-y-1 text-xs text-sp-danger-text"
          >
            <div className="font-semibold">{t("panels.insarRemote.preflightBlocked")}</div>
            {localizedBlockers.map((entry, i) => (
              <div
                key={i}
                className="break-words"
                title={entry.code ? entry.raw : undefined}
                data-blocker-code={entry.code ?? undefined}
              >
                • {entry.message}
              </div>
            ))}
            {rawWsl2Diagnostics.length > 0 && (
              <details className="pt-0.5 text-sp-text-muted">
                <summary className="cursor-pointer select-none text-xs hover:text-sp-text-secondary">
                  {t("settings.remoteCompute.wsl2.diagnosticCodeLabel")}
                </summary>
                <ul className="mt-1 space-y-0.5 font-mono text-xs break-all">
                  {rawWsl2Diagnostics.map((raw, i) => (
                    <li key={i}>{raw}</li>
                  ))}
                </ul>
              </details>
            )}
          </div>
        );
      })()}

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

          {modeJobs.length > 1 && (
            <div className="space-y-1">
              <span className="block text-xs text-sp-text-muted">
                {t("panels.insarRemote.activeJobSelectLabel")}
              </span>
              <SpSelect
                data-testid="remote-job-select"
                aria-label={t("panels.insarRemote.activeJobSelectLabel")}
                value={activeJob.client_submission_token}
                options={modeJobs.map((job) => {
                  const stateLabel = t(`panels.insarRemote.states.${job.state}` as MessageKey);
                  const idPart = job.slurm_job_id ? `#${job.slurm_job_id}` : job.run_id;
                  return {
                    value: job.client_submission_token,
                    label: `${job.run_id} (${idPart}) · ${stateLabel}`,
                  };
                })}
                onChange={(nextToken) => {
                  setActiveToken(nextToken);
                  setLatestPoll((prev) =>
                    prev?.client_submission_token === nextToken ? prev : null,
                  );
                  setPullbackReceipt(null);
                  setErrorState(null);
                }}
              />
            </div>
          )}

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
            <div className="space-y-1.5">
              <button
                type="button"
                data-testid="remote-pullback-load-btn"
                disabled={pullbackBusy || !hasProjectRoot}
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
              {!hasProjectRoot && (
                <p
                  data-testid="remote-pullback-missing-root-hint"
                  className="text-xs text-sp-warning-text"
                >
                  {t("panels.insarRemote.pullbackMissingProjectRoot")}
                </p>
              )}
            </div>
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
        </>
      )}
    </div>
  );
}
