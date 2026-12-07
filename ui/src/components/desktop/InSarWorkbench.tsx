import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Check,
  ChevronDown,
  Copy,
  Download,
  ExternalLink,
  FileCode2,
  FolderOpen,
  ListChecks,
  Plus,
  Radar,
  RefreshCw,
  Trash2,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { EmptyState } from "@/components/ui/EmptyState";
import { Input } from "@/components/ui/input";
import { SpSelect } from "@/components/ui/SpSelect";
import { Textarea } from "@/components/ui/textarea";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  hyp3Client,
  pickHyp3Directory,
  type Hyp3Api,
  type Hyp3Deployment,
  type Hyp3DownloadProgress,
  type Hyp3JobFile,
  type Hyp3MintpyTropoMethod,
  type Hyp3MintpyUnwrapErrorMethod,
  type Hyp3MintpyWorkspaceResult,
  type Hyp3NewJobRequest,
  type Hyp3StatusCode,
  type Hyp3SubmitResponse,
  type Hyp3TrackedJob,
  type Hyp3ValidateResponse,
} from "@/shell/api/hyp3";
import {
  batchSlug,
  buildHyp3Jobs,
  buildReferencePairs,
  extractSentinel1Granules,
  INSAR_PRESETS,
  isSentinel1Granule,
  normalizeGranule,
  pairLabel,
  type InSarJobSettings,
  type InSarPreset,
} from "@/shell/api/insarWorkbenchLogic";
import type { SceneRow } from "@/shell/api/types";

export interface InSarWorkbenchProps {
  api?: Hyp3Api;
  searchScenes?: readonly SceneRow[];
  onOpenGacosRequest?: () => void;
  pickDirectory?: () => Promise<string | null>;
  active?: boolean;
}

const STEP_KEYS: MessageKey[] = [
  "insar.steps.scenes",
  "insar.steps.pairs",
  "insar.steps.monitor",
  "insar.steps.mintpy",
  "insar.steps.results",
];

const TROPO_LABEL_KEYS: Record<Hyp3MintpyTropoMethod, MessageKey> = {
  pyaps: "insar.mintpy.tropo.pyaps",
  opera: "insar.mintpy.tropo.opera",
  gacos: "insar.mintpy.tropo.gacos",
  height_correlation: "insar.mintpy.tropo.height_correlation",
  no: "insar.mintpy.tropo.no",
};

const TROPO_GUIDANCE_KEYS: Record<Hyp3MintpyTropoMethod, MessageKey> = {
  pyaps: "insar.mintpy.tropo.pyapsBadge",
  opera: "insar.mintpy.tropo.operaBadge",
  gacos: "insar.mintpy.tropo.gacosBadge",
  height_correlation: "insar.mintpy.tropo.heightBadge",
  no: "insar.mintpy.tropo.noBadge",
};

const UNWRAP_LABEL_KEYS: Record<Hyp3MintpyUnwrapErrorMethod, MessageKey> = {
  no: "insar.mintpy.unwrap.no",
  bridging: "insar.mintpy.unwrap.bridging",
  phase_closure: "insar.mintpy.unwrap.phase_closure",
  bridging_phase_closure: "insar.mintpy.unwrap.bridging_phase_closure",
};

const TROPO_METHODS: Hyp3MintpyTropoMethod[] = [
  "pyaps",
  "opera",
  "gacos",
  "height_correlation",
  "no",
];
const UNWRAP_METHODS: Hyp3MintpyUnwrapErrorMethod[] = [
  "no",
  "bridging",
  "phase_closure",
  "bridging_phase_closure",
];
const STATUS_LABEL_KEYS: Record<Hyp3StatusCode, MessageKey> = {
  PENDING: "insar.monitor.status.PENDING",
  RUNNING: "insar.monitor.status.RUNNING",
  SUCCEEDED: "insar.monitor.status.SUCCEEDED",
  FAILED: "insar.monitor.status.FAILED",
};

function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === "string") return error;
  try {
    return JSON.stringify(error);
  } catch {
    return String(error);
  }
}

function FieldLabel({ htmlFor, children }: { htmlFor: string; children: React.ReactNode }) {
  return (
    <label htmlFor={htmlFor} className="mb-1.5 block text-xs font-medium text-sp-text-secondary">
      {children}
    </label>
  );
}

function WarningList({ warnings }: { warnings: readonly string[] }) {
  const { t } = useI18n();
  if (warnings.length === 0) {
    return <p className="text-xs text-sp-text-muted">{t("insar.mintpy.noWarnings")}</p>;
  }
  return (
    <ul className="space-y-2" role="list" aria-label={t("insar.mintpy.warnings")}>
      {warnings.map((warning, index) => (
        <li
          key={`${index}-${warning}`}
          className="flex items-start gap-2 rounded-sp-sm border border-sp-status-warning/30 bg-sp-warning-bg px-3 py-2 text-xs leading-relaxed text-sp-warning-text"
        >
          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span>{warning}</span>
        </li>
      ))}
    </ul>
  );
}

function StatusBadge({ status, label }: { status: string; label: string }) {
  const variant = status === "SUCCEEDED" ? "success" : status === "FAILED" ? "warning" : "neutral";
  return <Badge variant={variant}>{label}</Badge>;
}

interface SubmittedBatchStatus {
  batchName: string;
  deployment: Hyp3Deployment;
  response: Hyp3SubmitResponse;
}

function SubmissionStatusBanner({ submissions }: { submissions: readonly SubmittedBatchStatus[] }) {
  const { t } = useI18n();
  if (submissions.length === 0) return null;
  return (
    <div className="space-y-2">
      {submissions.map(({ batchName, deployment, response }, submissionIndex) => {
        const messages: string[] = [];
        if (response.partial_error) {
          messages.push(t("insar.monitor.partialSubmission", { error: response.partial_error }));
        }
        if (response.local_persistence_status === "failed" || response.local_persistence_error) {
          messages.push(
            t("insar.monitor.persistenceFailure", {
              error: response.local_persistence_error ?? response.local_persistence_status,
            }),
          );
        }
        if (response.reconciliation_required || response.reconciliation_chunks.length > 0) {
          messages.push(t("insar.monitor.reconciliationRequired", { count: response.reconciliation_chunks.length }));
        }
        if (messages.length === 0 && response.confirmed_job_ids.length === 0) return null;
        const deploymentLabel = deployment === "plus" ? t("insar.pairs.plus") : t("insar.pairs.basic");
        return (
          <div
            key={`${submissionIndex}:${deployment}:${batchName}:${response.confirmed_job_ids.join(",")}`}
            role={messages.length > 0 ? "alert" : "status"}
            className={cn(
              "space-y-1.5 rounded-sp-md border px-3 py-2 text-xs",
              messages.length > 0
                ? "border-sp-status-warning/30 bg-sp-warning-bg text-sp-warning-text"
                : "border-sp-line bg-sp-surface-muted text-sp-text-secondary",
            )}
          >
            <p className="font-medium">
              {t("insar.monitor.submissionBatch", { batchName, deployment: deploymentLabel })}
            </p>
            {response.confirmed_job_ids.length > 0 && (
              <p className="break-all font-mono text-xs">
                {t("insar.monitor.acceptedJobs", { jobIds: response.confirmed_job_ids.join(", ") })}
              </p>
            )}
            {messages.length > 0 && (
              <>
                <p className="font-medium">{t("insar.monitor.submissionWarning")}</p>
                <ul className="list-disc space-y-1 pl-4">
                  {messages.map((message, index) => <li key={`${index}-${message}`}>{message}</li>)}
                </ul>
                <p>{t("insar.monitor.refreshBeforeResubmit")}</p>
              </>
            )}
          </div>
        );
      })}
    </div>
  );
}

export function InSarWorkbench({
  api = hyp3Client,
  searchScenes = [],
  onOpenGacosRequest,
  pickDirectory = pickHyp3Directory,
  active = true,
}: InSarWorkbenchProps) {
  const { t } = useI18n();
  const [step, setStep] = useState(1);
  const [granules, setGranules] = useState<string[]>([]);
  const [manualGranules, setManualGranules] = useState("");
  const [deployment, setDeployment] = useState<"basic" | "plus">("basic");
  const [batchName, setBatchName] = useState("");
  const [preset, setPreset] = useState<InSarPreset>("standard");
  const [settings, setSettings] = useState<InSarJobSettings>({ ...INSAR_PRESETS.standard });
  const [referenceGranule, setReferenceGranule] = useState("");
  const [pairs, setPairs] = useState<Array<[string, string]>>([]);
  const [validation, setValidation] = useState<Hyp3ValidateResponse | null>(null);
  const [submittedJobIds, setSubmittedJobIds] = useState<string[]>([]);
  const [submissions, setSubmissions] = useState<SubmittedBatchStatus[]>([]);
  const [jobs, setJobs] = useState<Hyp3TrackedJob[]>([]);
  const [activeDownloads, setActiveDownloads] = useState<Hyp3DownloadProgress[]>([]);
  const [outputDir, setOutputDir] = useState("");
  const [workspaceDir, setWorkspaceDir] = useState("");
  const [tropoMethod, setTropoMethod] = useState<Hyp3MintpyTropoMethod>("pyaps");
  const [unwrapMethod, setUnwrapMethod] = useState<Hyp3MintpyUnwrapErrorMethod>("no");
  const [coherence, setCoherence] = useState(0.4);
  const [referenceLalo, setReferenceLalo] = useState("");
  const [mintpyResult, setMintpyResult] = useState<Hyp3MintpyWorkspaceResult | null>(null);
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [busy, setBusy] = useState<Record<string, boolean>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [copiedCommand, setCopiedCommand] = useState<string | null>(null);
  const validationGenRef = useRef(0);
  const prepareGenRef = useRef(0);
  const mountedRef = useRef(true);
  const latestBatchNameRef = useRef(batchName);
  const latestDeploymentRef = useRef(deployment);
  latestBatchNameRef.current = batchName;
  latestDeploymentRef.current = deployment;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const searchGranules = useMemo(() => extractSentinel1Granules(searchScenes), [searchScenes]);
  const burstMode = granules.length > 0 && granules.every((granule) => granule.includes("-BURST"));

  useEffect(() => {
    let cancelled = false;
    void api
      .getState()
      .then((snapshot) => {
        if (cancelled) return;
        setDeployment(snapshot.prefs.deployment);
        if (snapshot.prefs.default_output_dir) {
          setOutputDir((previous) => previous || snapshot.prefs.default_output_dir || "");
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [api]);

  const jobsForBatch = useMemo(() => {
    const normalizedBatch = batchName.trim();
    return jobs.filter((tracked) => {
      if (tracked.deployment !== deployment) return false;
      if (!normalizedBatch) return true;
      return (
        tracked.local_project_name === normalizedBatch ||
        tracked.job.name === normalizedBatch ||
        submittedJobIds.includes(tracked.job.job_id)
      );
    });
  }, [jobs, deployment, batchName, submittedJobIds]);

  const currentJobs = useMemo<Hyp3NewJobRequest[]>(() => {
    if (!batchName.trim() || pairs.length === 0) return [];
    try {
      return buildHyp3Jobs({ batchName: batchName.trim(), pairs, settings });
    } catch {
      return [];
    }
  }, [batchName, pairs, settings]);
  const jobsSignature = JSON.stringify(currentJobs);

  useLayoutEffect(() => {
    validationGenRef.current += 1;
    setValidation(null);
    setSubmittedJobIds([]);
    setBusy((previous) => ({ ...previous, validate: false }));
  }, [deployment, jobsSignature]);

  useLayoutEffect(() => {
    prepareGenRef.current += 1;
    setMintpyResult(null);
    setBusy((previous) => ({ ...previous, prepare: false }));
  }, [
    batchName,
    coherence,
    deployment,
    referenceLalo,
    tropoMethod,
    unwrapMethod,
    workspaceDir,
  ]);

  useEffect(() => {
    if (!workspaceDir && outputDir.trim() && batchName.trim()) {
      const root = outputDir.trim().replace(/[\\/]+$/g, "");
      setWorkspaceDir(`${root}/mintpy_${batchSlug(batchName)}`);
    }
  }, [workspaceDir, outputDir, batchName]);

  const setBusyFlag = useCallback((key: string, value: boolean) => {
    setBusy((previous) => ({ ...previous, [key]: value }));
  }, []);

  const setError = useCallback((key: string, value: string | null) => {
    setErrors((previous) => {
      const next = { ...previous };
      if (value) next[key] = value;
      else delete next[key];
      return next;
    });
  }, []);

  const refreshSnapshot = useCallback(async () => {
    const snapshot = await api.getState();
    setJobs(snapshot.jobs);
    setActiveDownloads(snapshot.active_downloads);
  }, [api]);

  const refreshMonitor = useCallback(async () => {
    setBusyFlag("monitor", true);
    setError("monitor", null);
    let firstError: string | null = null;
    try {
      const synced = await api.syncJobs(deployment, batchName.trim() || null);
      setJobs(synced.jobs);
    } catch (error) {
      firstError = errorMessage(error);
    }
    try {
      await refreshSnapshot();
    } catch (error) {
      firstError ??= errorMessage(error);
    }
    if (firstError) setError("monitor", firstError);
    setBusyFlag("monitor", false);
  }, [api, batchName, deployment, refreshSnapshot, setBusyFlag, setError]);

  useEffect(() => {
    if (step === 3 && active) void refreshMonitor();
  }, [active, refreshMonitor, step]);

  const hasActiveDownloads = activeDownloads.some(
    (progress) => progress.status === "downloading" || progress.status === "queued",
  );
  useEffect(() => {
    if (step !== 3 || !active || !hasActiveDownloads) return;
    const timer = window.setInterval(() => {
      void refreshSnapshot().catch(() => {});
    }, 1200);
    return () => window.clearInterval(timer);
  }, [active, hasActiveDownloads, refreshSnapshot, step]);

  const addGranules = (rawGranules: string[]) => {
    const normalized = rawGranules.map(normalizeGranule).filter(Boolean);
    const invalid = normalized.filter((granule) => !isSentinel1Granule(granule));
    const valid = normalized.filter((granule) => isSentinel1Granule(granule));
    setGranules((previous) => Array.from(new Set([...previous, ...valid])));
    setReferenceGranule((previous) => previous || valid[0] || "");
    setPairs([]);
    setValidation(null);
    setError("scenes", invalid.length > 0 ? t("insar.scenes.invalid", { granule: invalid[0] }) : null);
    return valid.length;
  };

  const importSearchSelection = () => {
    const added = addGranules(searchGranules);
    if (added > 0) setError("scenes", null);
  };

  const generatePairs = () => {
    if (!referenceGranule || granules.length < 2) return;
    setPairs(buildReferencePairs(granules, referenceGranule));
    setValidation(null);
  };

  const applyPreset = (nextPreset: InSarPreset) => {
    setPreset(nextPreset);
    setSettings({ ...INSAR_PRESETS[nextPreset] });
  };

  const changeDeployment = (nextDeployment: "basic" | "plus") => {
    validationGenRef.current += 1;
    prepareGenRef.current += 1;
    setValidation(null);
    setSubmittedJobIds([]);
    setMintpyResult(null);
    setDeployment(nextDeployment);
  };

  const validateBatch = async () => {
    if (currentJobs.length === 0) return;
    const generation = ++validationGenRef.current;
    const requestDeployment = deployment;
    const requestJobs = currentJobs;
    setBusyFlag("validate", true);
    setError("validate", null);
    try {
      const response = await api.validateJobs(requestDeployment, requestJobs);
      if (generation !== validationGenRef.current) return;
      setValidation(response);
    } catch (error) {
      if (generation !== validationGenRef.current) return;
      setValidation(null);
      setError("validate", errorMessage(error));
    } finally {
      if (generation === validationGenRef.current) setBusyFlag("validate", false);
    }
  };

  const submitBatch = async () => {
    if (!validation || currentJobs.length === 0) return;
    const requestBatchName = batchName.trim();
    const requestDeployment = deployment;
    const requestJobs = currentJobs;
    setBusyFlag("submit", true);
    setError("submit", null);
    try {
      const response = await api.submitJobs(requestDeployment, requestJobs);
      if (!mountedRef.current) return;
      setSubmissions((previous) => [
        ...previous,
        { batchName: requestBatchName, deployment: requestDeployment, response },
      ]);
      const contextStillMatches =
        latestBatchNameRef.current.trim() === requestBatchName &&
        latestDeploymentRef.current === requestDeployment;
      if (contextStillMatches) {
        setSubmittedJobIds(response.confirmed_job_ids);
        setStep(3);
        void refreshMonitor();
      }
    } catch (error) {
      if (mountedRef.current) setError("submit", errorMessage(error));
    } finally {
      if (mountedRef.current) setBusyFlag("submit", false);
    }
  };

  const downloadOne = async (tracked: Hyp3TrackedJob, file: Hyp3JobFile) => {
    const key = `${tracked.job.job_id}:${file.filename}`;
    setBusyFlag(key, true);
    setError(key, null);
    try {
      const response = await api.downloadFile(
        tracked.deployment,
        tracked.job.job_id,
        file.filename,
        outputDir.trim() || null,
      );
      if (response.task_record_error) setError(key, response.task_record_error);
      await refreshSnapshot();
    } catch (error) {
      setError(key, errorMessage(error));
    } finally {
      setBusyFlag(key, false);
    }
  };

  const retryDownload = async (progress: Hyp3DownloadProgress) => {
    const tracked = jobsForBatch.find((job) => job.job.job_id === progress.job_id);
    const file = tracked?.job.files.find((item) => item.filename === progress.filename);
    if (!tracked || !file) {
      setError(`${progress.job_id}:${progress.filename}`, t("insar.monitor.retryUnavailable"));
      return;
    }
    await downloadOne(tracked, file);
  };

  const downloadAll = async () => {
    const successful = jobsForBatch.filter((tracked) => tracked.job.status_code === "SUCCEEDED");
    setBusyFlag("downloadAll", true);
    setError("downloadAll", null);
    let firstError: string | null = null;
    for (const tracked of successful) {
      for (const file of tracked.job.files) {
        try {
          const response = await api.downloadFile(
            tracked.deployment,
            tracked.job.job_id,
            file.filename,
            outputDir.trim() || null,
          );
          if (response.task_record_error) {
            setError(`${tracked.job.job_id}:${file.filename}`, response.task_record_error);
          }
        } catch (error) {
          firstError ??= errorMessage(error);
        }
      }
    }
    try {
      await refreshSnapshot();
    } catch (error) {
      firstError ??= errorMessage(error);
    }
    if (firstError) setError("downloadAll", firstError);
    setBusyFlag("downloadAll", false);
  };

  const cancelDownload = async (progress: Hyp3DownloadProgress) => {
    const key = `${progress.job_id}:${progress.filename}`;
    setBusyFlag(key, true);
    try {
      await api.cancelDownload(progress.deployment, progress.job_id, progress.filename);
      await refreshSnapshot();
    } catch (error) {
      setError(key, errorMessage(error));
    } finally {
      setBusyFlag(key, false);
    }
  };

  const chooseDirectory = async (key: "output" | "workspace") => {
    setBusyFlag(key, true);
    setError(key, null);
    try {
      const selected = await pickDirectory();
      if (selected) {
        if (key === "output") setOutputDir(selected);
        else setWorkspaceDir(selected);
      }
    } catch (error) {
      setError(key, errorMessage(error));
    } finally {
      setBusyFlag(key, false);
    }
  };

  const openDirectory = async (path: string, key: string) => {
    if (!path.trim()) return;
    setBusyFlag(key, true);
    setError(key, null);
    try {
      await api.openOutputDir({
        deployment,
        workspace_dir: path.trim(),
      });
    } catch (error) {
      setError(key, errorMessage(error));
    } finally {
      setBusyFlag(key, false);
    }
  };

  const firstDownloadedJob = jobsForBatch.find((tracked) =>
    Object.values(tracked.local_downloads).some((record) => record.exists_on_disk),
  );
  const openDownloadDirectory = async () => {
    if (!firstDownloadedJob) return;
    setBusyFlag("openOutput", true);
    setError("openOutput", null);
    try {
      await api.openOutputDir({
        deployment,
        job_id: firstDownloadedJob.job.job_id,
      });
    } catch (error) {
      setError("openOutput", errorMessage(error));
    } finally {
      setBusyFlag("openOutput", false);
    }
  };

  const prepareWorkspace = async () => {
    if (!batchName.trim()) {
      setError("prepare", t("insar.mintpy.requiredBatch"));
      return;
    }
    if (!workspaceDir.trim()) {
      setError("prepare", t("insar.mintpy.requiredWorkspace"));
      return;
    }
    if (!Number.isFinite(coherence) || coherence <= 0 || coherence > 1) {
      setError("prepare", t("insar.mintpy.invalidCoherence"));
      return;
    }
    const generation = ++prepareGenRef.current;
    const request = {
      deployment,
      batch_name: batchName.trim(),
      workspace_dir: workspaceDir.trim(),
      use_gacos: tropoMethod === "gacos",
      tropo_method: tropoMethod,
      unwrap_error_method: unwrapMethod,
      coherence_threshold: coherence,
      reference_lalo: referenceLalo.trim() || null,
    };
    setBusyFlag("prepare", true);
    setError("prepare", null);
    try {
      const result = await api.prepareMintpyWorkspace(request);
      if (generation !== prepareGenRef.current) return;
      setMintpyResult(result);
    } catch (error) {
      if (generation !== prepareGenRef.current) return;
      setMintpyResult(null);
      setError("prepare", errorMessage(error));
    } finally {
      if (generation === prepareGenRef.current) setBusyFlag("prepare", false);
    }
  };

  const copyCommand = async (command: string) => {
    setError("copy", null);
    try {
      await navigator.clipboard.writeText(command);
      setCopiedCommand(command);
    } catch (error) {
      setError("copy", errorMessage(error));
    }
  };

  const renderScenesStep = () => (
    <section aria-labelledby="insar-scenes-title" className="space-y-4">
      <div>
        <h2 id="insar-scenes-title" className="text-base font-semibold text-sp-text">{t("insar.scenes.title")}</h2>
        <p className="mt-1 text-xs leading-relaxed text-sp-text-secondary">{t("insar.scenes.description")}</p>
      </div>

      <div className="rounded-sp-md border border-sp-line bg-sp-surface-muted p-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="text-xs text-sp-text-secondary">
            {t("insar.scenes.searchSelection")} · {t("insar.scenes.selectedCount", { count: searchGranules.length })}
          </div>
          <Button type="button" size="sm" variant="outline" onClick={importSearchSelection} disabled={searchGranules.length === 0}>
            <Plus className="h-3.5 w-3.5" aria-hidden="true" />
            {t("insar.scenes.importSelected")}
          </Button>
        </div>
      </div>

      <div>
        <FieldLabel htmlFor="insar-manual-granules">{t("insar.scenes.manual")}</FieldLabel>
        <Textarea
          id="insar-manual-granules"
          value={manualGranules}
          onChange={(event) => setManualGranules(event.target.value)}
          placeholder={t("insar.scenes.placeholder")}
          spellCheck={false}
        />
        <div className="mt-2 flex items-center gap-2">
          <Button
            type="button"
            size="sm"
            onClick={() => {
              if (addGranules(manualGranules.split(/\r?\n/)) > 0) setManualGranules("");
            }}
            disabled={!manualGranules.trim()}
          >
            {t("insar.scenes.add")}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="ghost"
            onClick={() => {
              setGranules([]);
              setReferenceGranule("");
              setPairs([]);
              setValidation(null);
            }}
            disabled={granules.length === 0}
          >
            {t("insar.scenes.clear")}
          </Button>
        </div>
      </div>

      {errors.scenes && <p role="alert" className="text-xs text-sp-status-danger">{errors.scenes}</p>}

      <div className="space-y-2">
        {granules.length === 0 ? (
          <p className="rounded-sp-sm border border-dashed border-sp-line px-3 py-6 text-center text-xs text-sp-text-muted">
            {t("insar.scenes.empty")}
          </p>
        ) : (
          <ul className="space-y-1.5" aria-label={t("insar.scenes.title")}>
            {granules.map((granule) => (
              <li key={granule} className="flex items-center justify-between gap-3 rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-2">
                <span className="min-w-0 truncate font-mono text-xs text-sp-text" title={granule}>{granule}</span>
                <Button
                  type="button"
                  size="icon"
                  variant="ghost"
                  aria-label={t("insar.scenes.remove", { granule })}
                  onClick={() => {
                    setGranules((previous) => previous.filter((item) => item !== granule));
                    if (referenceGranule === granule) setReferenceGranule("");
                    setPairs([]);
                  }}
                >
                  <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                </Button>
              </li>
            ))}
          </ul>
        )}
      </div>

      <div className="flex justify-end">
        <Button type="button" onClick={() => setStep(2)} disabled={granules.length < 2}>
          {t("insar.scenes.next")}
          <ArrowRight className="h-4 w-4" aria-hidden="true" />
        </Button>
      </div>
    </section>
  );

  const renderPairsStep = () => (
    <section aria-labelledby="insar-pairs-title" className="space-y-4">
      <div>
        <h2 id="insar-pairs-title" className="text-base font-semibold text-sp-text">{t("insar.pairs.title")}</h2>
      </div>

      <div className="grid gap-3 md:grid-cols-2">
        <div>
          <FieldLabel htmlFor="insar-deployment">{t("insar.pairs.deployment")}</FieldLabel>
          <SpSelect
            value={deployment}
            onChange={(value) => changeDeployment(value as "basic" | "plus")}
            options={[
              { value: "basic", label: t("insar.pairs.basic") },
              { value: "plus", label: t("insar.pairs.plus") },
            ]}
            aria-label={t("insar.pairs.deployment")}
            data-testid="insar-deployment"
          />
        </div>
        <div>
          <FieldLabel htmlFor="insar-batch-name">{t("insar.pairs.batchName")}</FieldLabel>
          <Input
            id="insar-batch-name"
            value={batchName}
            onChange={(event) => setBatchName(event.target.value)}
            placeholder={t("insar.pairs.batchNamePlaceholder")}
          />
        </div>
      </div>

      <div className="rounded-sp-md border border-sp-line bg-sp-surface-muted p-3">
        <p className="mb-2 text-xs font-medium text-sp-text-secondary">{t("insar.pairs.presets")}</p>
        <div className="flex flex-wrap gap-2">
          <Button type="button" size="sm" variant={preset === "quick" ? "default" : "outline"} onClick={() => applyPreset("quick")}>
            {t("insar.pairs.quick")}
          </Button>
          <Button type="button" size="sm" variant={preset === "standard" ? "default" : "outline"} onClick={() => applyPreset("standard")}>
            {t("insar.pairs.standard")}
          </Button>
        </div>
      </div>

      <div className="grid gap-3 md:grid-cols-2">
        <div>
          <FieldLabel htmlFor="insar-looks">{t("insar.pairs.looks")}</FieldLabel>
          <Input
            id="insar-looks"
            value={settings.looks}
            onChange={(event) => setSettings((previous) => ({ ...previous, looks: event.target.value }))}
          />
        </div>
        <label className="flex items-center gap-2 self-end rounded-sp-sm border border-sp-line px-3 py-2 text-xs text-sp-text">
          <input
            type="checkbox"
            checked={settings.applyWaterMask}
            onChange={(event) => setSettings((previous) => ({ ...previous, applyWaterMask: event.target.checked }))}
            className="h-3.5 w-3.5 accent-[var(--sp-accent)]"
          />
          {t("insar.pairs.waterMask")}
        </label>
      </div>

      {!burstMode && (
        <div>
          <Button type="button" size="sm" variant="ghost" aria-expanded={advancedOpen} onClick={() => setAdvancedOpen((previous) => !previous)}>
            {t("insar.pairs.advanced")}
            <ChevronDown
              className={cn(
                "h-3.5 w-3.5 transition-transform duration-fast motion-reduce:transition-none",
                advancedOpen && "rotate-180 motion-reduce:rotate-0",
              )}
              aria-hidden="true"
            />
          </Button>
          {advancedOpen && (
            <div className="mt-2 grid gap-3 rounded-sp-sm border border-sp-line p-3 md:grid-cols-2">
              <div>
                <FieldLabel htmlFor="insar-phase-filter">{t("insar.pairs.phaseFilter")}</FieldLabel>
                <Input
                  id="insar-phase-filter"
                  type="number"
                  min={0}
                  max={1}
                  step={0.05}
                  value={settings.phaseFilter}
                  onChange={(event) => setSettings((previous) => ({ ...previous, phaseFilter: Number(event.target.value) }))}
                />
              </div>
              {([
                ["includeDem", "insar.pairs.includeDem"],
                ["includeIncMap", "insar.pairs.includeIncMap"],
                ["includeLookVectors", "insar.pairs.includeLookVectors"],
                ["includeLosDisplacement", "insar.pairs.includeLosDisplacement"],
                ["includeDisplacementMaps", "insar.pairs.includeDisplacementMaps"],
                ["includeWrappedPhase", "insar.pairs.includeWrappedPhase"],
              ] as const).map(([key, labelKey]) => (
                <label key={key} className="flex items-center gap-2 text-xs text-sp-text">
                  <input
                    type="checkbox"
                    checked={settings[key]}
                    onChange={(event) => setSettings((previous) => ({ ...previous, [key]: event.target.checked }))}
                    className="h-3.5 w-3.5 accent-[var(--sp-accent)]"
                  />
                  {t(labelKey)}
                </label>
              ))}
            </div>
          )}
        </div>
      )}

      <div className="grid gap-3 md:grid-cols-[minmax(0,1fr)_auto] md:items-end">
        <div>
          <FieldLabel htmlFor="insar-reference">{t("insar.pairs.reference")}</FieldLabel>
          <SpSelect
            value={referenceGranule}
            onChange={(value) => {
              setReferenceGranule(value);
              setPairs([]);
            }}
            options={granules.map((granule) => ({ value: granule, label: granule }))}
            aria-label={t("insar.pairs.reference")}
            data-testid="insar-reference"
          />
        </div>
        <Button type="button" variant="outline" onClick={generatePairs} disabled={!referenceGranule || granules.length < 2}>
          <ListChecks className="h-4 w-4" aria-hidden="true" />
          {t("insar.pairs.generatePairs")}
        </Button>
      </div>

      <div>
        <p className="mb-2 text-xs font-medium text-sp-text-secondary">{t("insar.pairs.pairList")}</p>
        {pairs.length === 0 ? (
          <p className="rounded-sp-sm border border-dashed border-sp-line px-3 py-4 text-center text-xs text-sp-text-muted">{t("insar.pairs.noPairs")}</p>
        ) : (
          <ul className="space-y-1.5">
            {pairs.map((pair) => {
              const label = pairLabel(pair);
              return (
                <li key={`${pair[0]}|${pair[1]}`} className="flex items-center justify-between gap-3 rounded-sp-sm border border-sp-line px-3 py-2 text-xs">
                  <span className="min-w-0 truncate font-mono" title={`${pair[0]} → ${pair[1]}`}>{label}</span>
                  <Button
                    type="button"
                    size="icon"
                    variant="ghost"
                    aria-label={t("insar.pairs.removePair", { pair: label })}
                    onClick={() => setPairs((previous) => previous.filter((item) => item[0] !== pair[0] || item[1] !== pair[1]))}
                  >
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  </Button>
                </li>
              );
            })}
          </ul>
        )}
      </div>

      <SubmissionStatusBanner submissions={submissions} />
      {validation && (
        <p role="status" className="rounded-sp-sm border border-sp-status-success/30 bg-sp-success-bg px-3 py-2 text-xs text-sp-success-text">
          {t("insar.pairs.validated", { credits: validation.validation.total_credits.toFixed(2) })}
        </p>
      )}
      {errors.validate && <p role="alert" className="text-xs text-sp-status-danger">{t("insar.pairs.validationFailed")}: {errors.validate}</p>}
      {errors.submit && <p role="alert" className="text-xs text-sp-status-danger">{t("insar.pairs.submitFailed")}: {errors.submit}</p>}

      <div className="flex flex-wrap items-center justify-between gap-2">
        <Button type="button" variant="ghost" onClick={() => setStep(1)}>
          <ArrowLeft className="h-4 w-4" aria-hidden="true" />
          {t("insar.common.back")}
        </Button>
        <div className="flex flex-wrap gap-2">
          <Button type="button" variant="outline" onClick={() => void validateBatch()} disabled={currentJobs.length === 0 || Boolean(busy.validate)}>
            {busy.validate ? t("insar.common.loading") : t("insar.pairs.validate")}
          </Button>
          <Button type="button" onClick={() => void submitBatch()} disabled={!validation || currentJobs.length === 0 || Boolean(busy.submit)}>
            {busy.submit ? t("insar.common.loading") : t("insar.pairs.submit", { count: currentJobs.length })}
          </Button>
        </div>
      </div>
    </section>
  );

  const renderMonitorStep = () => (
    <section aria-labelledby="insar-monitor-title" className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="insar-monitor-title" className="text-base font-semibold text-sp-text">{t("insar.monitor.title")}</h2>
        <Button type="button" size="sm" variant="outline" onClick={() => void refreshMonitor()} disabled={Boolean(busy.monitor)}>
          <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
          {busy.monitor ? t("insar.common.loading") : t("insar.monitor.refresh")}
        </Button>
      </div>

      <SubmissionStatusBanner submissions={submissions} />

      <div className="grid gap-2 md:grid-cols-[minmax(0,1fr)_auto_auto] md:items-end">
        <div>
          <FieldLabel htmlFor="insar-output-dir">{t("insar.monitor.outputDir")}</FieldLabel>
          <Input id="insar-output-dir" value={outputDir} onChange={(event) => setOutputDir(event.target.value)} />
        </div>
        <Button type="button" variant="outline" onClick={() => void chooseDirectory("output")} disabled={Boolean(busy.output)}>
          <FolderOpen className="h-4 w-4" aria-hidden="true" />
          {t("insar.monitor.pick")}
        </Button>
        <Button type="button" variant="outline" onClick={() => void openDownloadDirectory()} disabled={!firstDownloadedJob || Boolean(busy.openOutput)}>
          {t("insar.monitor.openFolder")}
        </Button>
      </div>
      {errors.output && <p role="alert" className="text-xs text-sp-status-danger">{errors.output}</p>}
      {errors.openOutput && <p role="alert" className="text-xs text-sp-status-danger">{errors.openOutput}</p>}
      {errors.monitor && <p role="alert" className="text-xs text-sp-status-danger">{t("insar.monitor.syncFailed")}: {errors.monitor}</p>}

      {activeDownloads.length > 0 && (
        <div className="space-y-1.5">
          {activeDownloads.map((progress) => {
            const percent = progress.total_bytes ? Math.round((progress.bytes_downloaded / progress.total_bytes) * 100) : 0;
            const key = `${progress.job_id}:${progress.filename}`;
            const isActive = progress.status === "downloading" || progress.status === "queued";
            const isFailed = progress.status === "failed";
            const isCancelled = progress.status === "cancelled";
            const isCompleted = progress.status === "completed" || progress.status === "completed_with_task_error";
            const statusLabel =
              progress.status === "queued"
                ? t("insar.monitor.queued")
                : isActive
                  ? t("insar.monitor.downloading", { percent })
                  : isFailed
                    ? t("insar.monitor.downloadFailed")
                    : isCancelled
                      ? t("insar.monitor.cancelled")
                      : isCompleted
                        ? t("insar.monitor.completed")
                        : progress.status;
            return (
              <div key={key} className="space-y-1 rounded-sp-sm border border-sp-line px-3 py-2 text-xs">
                <div className="flex items-center justify-between gap-3">
                  <span className="min-w-0 truncate">{progress.filename} · {statusLabel}</span>
                  {isActive && (
                    <Button type="button" size="sm" variant="ghost" onClick={() => void cancelDownload(progress)} disabled={Boolean(busy[key])}>
                      {t("insar.monitor.cancel")}
                    </Button>
                  )}
                  {(isFailed || isCancelled) && (
                    <Button type="button" size="sm" variant="outline" onClick={() => void retryDownload(progress)} disabled={Boolean(busy[key])}>
                      {t("insar.monitor.retry")}
                    </Button>
                  )}
                </div>
                {progress.error && <p role="alert" className="text-sp-status-danger">{progress.error}</p>}
                {progress.task_record_error && (
                  <p role="alert" className="text-sp-warning-text">
                    {t("insar.monitor.taskRecordError", { error: progress.task_record_error })}
                  </p>
                )}
                {errors[key] && errors[key] !== progress.task_record_error && (
                  <p role="alert" className="text-sp-status-danger">{errors[key]}</p>
                )}
              </div>
            );
          })}
        </div>
      )}

      {jobsForBatch.length === 0 ? (
        <EmptyState kind="first-use" size="card" title={t("insar.monitor.noJobs")} />
      ) : (
        <ul className="space-y-2">
          {jobsForBatch.map((tracked) => (
            <li key={`${tracked.deployment}:${tracked.job.job_id}`} className="rounded-sp-md border border-sp-line bg-sp-surface p-3">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="min-w-0">
                  <p className="truncate font-mono text-xs font-medium text-sp-text" title={tracked.job.job_id}>{tracked.job.job_id}</p>
                  <p className="mt-0.5 truncate text-xs text-sp-text-muted">{tracked.job.name ?? tracked.job.job_type}</p>
                </div>
                <StatusBadge status={tracked.job.status_code} label={t(STATUS_LABEL_KEYS[tracked.job.status_code])} />
              </div>
              {tracked.job.files.length > 0 && (
                <ul className="mt-2 space-y-1 border-t border-sp-line pt-2">
                  {tracked.job.files.map((file) => {
                    const key = `${tracked.job.job_id}:${file.filename}`;
                    const downloaded = Boolean(tracked.local_downloads[file.filename]?.exists_on_disk);
                    return (
                      <li key={file.filename} className="flex flex-wrap items-center justify-between gap-2 text-xs">
                        <span className="min-w-0 flex-1 truncate font-mono" title={file.filename}>{file.filename}</span>
                        {downloaded ? (
                          <Badge variant="success">{t("insar.monitor.downloaded")}</Badge>
                        ) : (
                          <Button
                            type="button"
                            size="sm"
                            variant="outline"
                            onClick={() => void downloadOne(tracked, file)}
                            disabled={tracked.job.status_code !== "SUCCEEDED" || Boolean(busy[key])}
                          >
                            <Download className="h-3.5 w-3.5" aria-hidden="true" />
                            {busy[key] ? t("insar.common.loading") : t("insar.monitor.download")}
                          </Button>
                        )}
                        {errors[key] && <p role="alert" className="w-full text-sp-status-danger">{errors[key]}</p>}
                      </li>
                    );
                  })}
                </ul>
              )}
            </li>
          ))}
        </ul>
      )}

      {errors.downloadAll && <p role="alert" className="text-xs text-sp-status-danger">{t("insar.monitor.downloadFailed")}: {errors.downloadAll}</p>}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Button type="button" variant="ghost" onClick={() => setStep(2)}>
          <ArrowLeft className="h-4 w-4" aria-hidden="true" />
          {t("insar.common.back")}
        </Button>
        <div className="flex flex-wrap gap-2">
          <Button
            type="button"
            variant="outline"
            onClick={() => void downloadAll()}
            disabled={!jobsForBatch.some((tracked) => tracked.job.status_code === "SUCCEEDED") || Boolean(busy.downloadAll)}
          >
            <Download className="h-4 w-4" aria-hidden="true" />
            {busy.downloadAll ? t("insar.common.loading") : t("insar.monitor.downloadAll")}
          </Button>
          <Button type="button" onClick={() => setStep(4)}>
            {t("insar.monitor.next")}
            <ArrowRight className="h-4 w-4" aria-hidden="true" />
          </Button>
        </div>
      </div>
    </section>
  );

  const renderMintpyStep = () => (
    <section aria-labelledby="insar-mintpy-title" className="space-y-4">
      <div>
        <h2 id="insar-mintpy-title" className="text-base font-semibold text-sp-text">{t("insar.mintpy.title")}</h2>
      </div>

      <div className="grid gap-2 md:grid-cols-[minmax(0,1fr)_auto] md:items-end">
        <div>
          <FieldLabel htmlFor="insar-workspace-dir">{t("insar.mintpy.workspaceDir")}</FieldLabel>
          <Input id="insar-workspace-dir" value={workspaceDir} onChange={(event) => setWorkspaceDir(event.target.value)} />
        </div>
        <Button type="button" variant="outline" onClick={() => void chooseDirectory("workspace")} disabled={Boolean(busy.workspace)}>
          <FolderOpen className="h-4 w-4" aria-hidden="true" />
          {t("insar.mintpy.pick")}
        </Button>
      </div>
      {errors.workspace && <p role="alert" className="text-xs text-sp-status-danger">{errors.workspace}</p>}

      <div className="grid gap-3 md:grid-cols-2">
        <div>
          <FieldLabel htmlFor="insar-tropo">{t("insar.mintpy.tropoMethod")}</FieldLabel>
          <SpSelect
            value={tropoMethod}
            onChange={(value) => setTropoMethod(value as Hyp3MintpyTropoMethod)}
            options={TROPO_METHODS.map((method) => ({ value: method, label: t(TROPO_LABEL_KEYS[method]) }))}
            aria-label={t("insar.mintpy.tropoMethod")}
            data-testid="insar-tropo-method"
          />
          <div className="mt-2 flex flex-wrap items-center gap-2">
            <Badge variant={tropoMethod === "height_correlation" ? "warning" : "neutral"}>{t(TROPO_GUIDANCE_KEYS[tropoMethod])}</Badge>
            {tropoMethod === "gacos" && onOpenGacosRequest && (
              <Button type="button" size="sm" variant="ghost" onClick={onOpenGacosRequest}>
                <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
                {t("insar.mintpy.tropo.openGacos")}
              </Button>
            )}
          </div>
        </div>
        <div>
          <FieldLabel htmlFor="insar-unwrap">{t("insar.mintpy.unwrapMethod")}</FieldLabel>
          <SpSelect
            value={unwrapMethod}
            onChange={(value) => setUnwrapMethod(value as Hyp3MintpyUnwrapErrorMethod)}
            options={UNWRAP_METHODS.map((method) => ({ value: method, label: t(UNWRAP_LABEL_KEYS[method]) }))}
            aria-label={t("insar.mintpy.unwrapMethod")}
            data-testid="insar-unwrap-method"
          />
          {(unwrapMethod === "bridging" || unwrapMethod === "bridging_phase_closure") && (
            <p className="mt-2 rounded-sp-sm border border-sp-status-warning/30 bg-sp-warning-bg px-2.5 py-2 text-xs leading-relaxed text-sp-warning-text">
              {t("insar.mintpy.unwrapCaution")}
            </p>
          )}
        </div>
      </div>

      <div className="grid gap-3 md:grid-cols-2">
        <div>
          <FieldLabel htmlFor="insar-coherence">{t("insar.mintpy.coherence")}</FieldLabel>
          <Input
            id="insar-coherence"
            type="number"
            min={0.01}
            max={1}
            step={0.01}
            value={coherence}
            onChange={(event) => setCoherence(Number(event.target.value))}
          />
        </div>
        <div>
          <FieldLabel htmlFor="insar-reference-lalo">{t("insar.mintpy.reference")}</FieldLabel>
          <Input
            id="insar-reference-lalo"
            value={referenceLalo}
            onChange={(event) => setReferenceLalo(event.target.value)}
            placeholder={t("insar.mintpy.referencePlaceholder")}
          />
        </div>
      </div>

      {errors.prepare && <p role="alert" className="text-xs text-sp-status-danger">{t("insar.mintpy.prepareFailed")}: {errors.prepare}</p>}
      {mintpyResult && (
        <div className="space-y-3 rounded-sp-md border border-sp-line bg-sp-surface-muted p-3">
          <p role="status" className="text-xs font-medium text-sp-success-text">
            {t("insar.mintpy.prepared", { pairs: mintpyResult.unpacked_pair_count, bperp: mintpyResult.valid_bperp_count })}
          </p>
          <div>
            <p className="mb-1.5 text-xs font-medium text-sp-text-secondary">{t("insar.mintpy.generated")}</p>
            <ul className="grid gap-1 text-xs text-sp-text md:grid-cols-2">
              {mintpyResult.generated_files.map((file) => (
                <li key={file} className="flex items-center gap-1.5 truncate" title={file}>
                  <FileCode2 className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" aria-hidden="true" />
                  <span className="truncate font-mono">{file}</span>
                </li>
              ))}
            </ul>
          </div>
          <div>
            <p className="mb-1.5 text-xs font-medium text-sp-text-secondary">{t("insar.mintpy.warnings")}</p>
            <WarningList warnings={mintpyResult.warnings} />
          </div>
        </div>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2">
        <Button type="button" variant="ghost" onClick={() => setStep(3)}>
          <ArrowLeft className="h-4 w-4" aria-hidden="true" />
          {t("insar.common.back")}
        </Button>
        <div className="flex flex-wrap gap-2">
          <Button type="button" variant="outline" onClick={() => void prepareWorkspace()} disabled={!batchName.trim() || !workspaceDir.trim() || Boolean(busy.prepare)}>
            {busy.prepare ? t("insar.common.loading") : t("insar.mintpy.prepare")}
          </Button>
          {mintpyResult && (
            <Button type="button" onClick={() => setStep(5)}>
              {t("insar.mintpy.next")}
              <ArrowRight className="h-4 w-4" aria-hidden="true" />
            </Button>
          )}
        </div>
      </div>
    </section>
  );

  const renderResultsStep = () => {
    if (!mintpyResult) {
      return (
        <section aria-labelledby="insar-results-title" className="space-y-4">
          <h2 id="insar-results-title" className="text-base font-semibold text-sp-text">{t("insar.results.title")}</h2>
          <EmptyState
            kind="first-use"
            size="card"
            title={t("insar.results.empty")}
            primaryAction={{ label: t("insar.common.back"), onClick: () => setStep(4) }}
          />
        </section>
      );
    }
    const generated = [
      ["smallbaselineApp.cfg", mintpyResult.cfg_path],
      ["prepare_hyp3_for_mintpy.py", mintpyResult.prep_script_path],
      ["run_mintpy.sh", mintpyResult.run_script_sh_path],
      ["run_mintpy.ps1", mintpyResult.run_script_ps1_path],
      ["bperp_file.txt", mintpyResult.bperp_file_path],
      ["plot_baseline_network.py", mintpyResult.plot_script_path],
    ] as const;
    const commands = [
      "bash run_mintpy.sh",
      "powershell -ExecutionPolicy Bypass -File .\\run_mintpy.ps1",
    ];
    return (
      <section aria-labelledby="insar-results-title" className="space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 id="insar-results-title" className="text-base font-semibold text-sp-text">{t("insar.results.title")}</h2>
          <Button type="button" size="sm" variant="outline" onClick={() => void openDirectory(mintpyResult.workspace_dir, "openResult")} disabled={Boolean(busy.openResult)}>
            <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
            {t("insar.results.openFolder")}
          </Button>
        </div>
        {errors.openResult && <p role="alert" className="text-xs text-sp-status-danger">{errors.openResult}</p>}

        <div>
          <p className="mb-1 text-xs font-medium text-sp-text-secondary">{t("insar.results.workspace")}</p>
          <p className="break-all rounded-sp-sm border border-sp-line bg-sp-surface-muted px-3 py-2 font-mono text-xs text-sp-text">{mintpyResult.workspace_dir}</p>
        </div>

        <div>
          <p className="mb-2 text-xs font-medium text-sp-text-secondary">{t("insar.results.generated")}</p>
          <ul className="grid gap-1.5 md:grid-cols-2">
            {generated.map(([name, path]) => (
              <li key={name} className="rounded-sp-sm border border-sp-line px-3 py-2" title={path}>
                <p className="flex items-center gap-1.5 text-xs font-medium text-sp-text">
                  <FileCode2 className="h-3.5 w-3.5 text-sp-text-muted" aria-hidden="true" />
                  {name}
                </p>
                <p className="mt-1 truncate font-mono text-xs text-sp-text-muted">{path}</p>
              </li>
            ))}
          </ul>
        </div>

        <div>
          <p className="mb-2 text-xs font-medium text-sp-text-secondary">{t("insar.results.runCommands")}</p>
          <div className="space-y-2">
            {commands.map((command) => (
              <div key={command} className="flex items-center gap-2 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-3 py-2">
                <code className="min-w-0 flex-1 overflow-x-auto whitespace-nowrap font-mono text-xs text-sp-text">{command}</code>
                <Button type="button" size="sm" variant="ghost" onClick={() => void copyCommand(command)}>
                  {copiedCommand === command ? <Check className="h-3.5 w-3.5" aria-hidden="true" /> : <Copy className="h-3.5 w-3.5" aria-hidden="true" />}
                  {copiedCommand === command ? t("insar.results.copied") : t("insar.results.copy")}
                </Button>
              </div>
            ))}
          </div>
          {errors.copy && <p role="alert" className="mt-1 text-xs text-sp-status-danger">{t("insar.results.copyFailed")}: {errors.copy}</p>}
        </div>

        <div>
          <p className="mb-2 text-xs font-medium text-sp-text-secondary">{t("insar.results.warnings")}</p>
          <WarningList warnings={mintpyResult.warnings} />
        </div>

        <div>
          <p className="mb-2 text-xs font-medium text-sp-text-secondary">{t("insar.results.outputPreview")}</p>
          <EmptyState kind="first-use" size="card" title={t("insar.results.notRun")} />
        </div>

        <div className="flex justify-start">
          <Button type="button" variant="ghost" onClick={() => setStep(4)}>
            <ArrowLeft className="h-4 w-4" aria-hidden="true" />
            {t("insar.common.back")}
          </Button>
        </div>
      </section>
    );
  };

  const completedSteps = new Set<number>();
  if (granules.length >= 2) completedSteps.add(1);
  if (
    submittedJobIds.length > 0 ||
    submissions.some(
      (entry) =>
        entry.batchName === batchName.trim() &&
        entry.deployment === deployment &&
        entry.response.confirmed_job_ids.length > 0,
    )
  ) {
    completedSteps.add(2);
  }
  if (
    jobsForBatch.some((tracked) =>
      Object.values(tracked.local_downloads).some((record) => record.exists_on_disk),
    )
  ) {
    completedSteps.add(3);
  }
  if (mintpyResult) completedSteps.add(4);

  const deploymentLabel = deployment === "plus" ? t("insar.pairs.plus") : t("insar.pairs.basic");
  const stepStatus = (stepNumber: number): string => {
    switch (stepNumber) {
      case 1:
        return t("insar.stepStatus.scenes", { count: granules.length });
      case 2:
        return t("insar.stepStatus.pairs", { deployment: deploymentLabel, count: pairs.length });
      case 3:
        return t("insar.stepStatus.monitor", { count: jobsForBatch.length });
      case 4:
        return t("insar.stepStatus.mintpy", {
          tropo: t(TROPO_LABEL_KEYS[tropoMethod]),
          unwrap: t(UNWRAP_LABEL_KEYS[unwrapMethod]),
        });
      case 5:
        return t(mintpyResult ? "insar.stepStatus.ready" : "insar.stepStatus.pending");
      default:
        return "";
    }
  };

  return (
    <div className="flex h-full min-h-0 w-full flex-1 bg-sp-canvas text-sp-text" data-testid="insar-workbench">
      <aside className="flex w-60 shrink-0 flex-col border-r border-sp-line bg-sp-surface">
        <div className="shrink-0 border-b border-sp-line px-4 py-3">
          <div className="flex flex-wrap items-center gap-2">
            <Radar className="h-4 w-4 text-sp-accent" aria-hidden="true" />
            <h1 className="text-sm font-semibold text-sp-text">{t("insar.title")}</h1>
            <Badge variant="outline" className="border-sp-accent/30 bg-sp-accent/10 text-sp-accent">{t("insar.beta")}</Badge>
          </div>
          <p className="mt-1 text-xs text-sp-text-muted">{t("insar.subtitle")}</p>
        </div>
        <nav aria-label={t("insar.title")} className="min-h-0 flex-1 overflow-y-auto p-2">
          <ol className="space-y-1">
            {STEP_KEYS.map((key, index) => {
              const stepNumber = index + 1;
              const active = step === stepNumber;
              const completed = completedSteps.has(stepNumber);
              return (
                <li key={key}>
                  <button
                    type="button"
                    data-testid={`insar-step-${stepNumber}`}
                    onClick={() => setStep(stepNumber)}
                    aria-current={active ? "step" : undefined}
                    className={cn(
                      "flex w-full items-start gap-2.5 rounded-sp-md px-2.5 py-2 text-left transition-colors",
                      active && "bg-sp-accent-fill text-white",
                      !active && "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                    )}
                  >
                    <span
                      className={cn(
                        "flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-xs font-semibold",
                        active
                          ? "bg-white/20 text-white"
                          : completed
                            ? "bg-sp-status-success/15 text-sp-success-text"
                            : "bg-sp-surface-muted text-sp-text-muted",
                      )}
                    >
                      {completed ? <Check className="h-3 w-3" aria-hidden="true" /> : stepNumber}
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-xs font-medium">{t(key)}</span>
                      <span
                        className={cn(
                          "mt-0.5 block truncate text-xs",
                          active ? "text-white/75" : "text-sp-text-muted",
                        )}
                      >
                        {stepStatus(stepNumber)}
                      </span>
                    </span>
                  </button>
                </li>
              );
            })}
          </ol>
        </nav>
      </aside>

      <main className="min-h-0 min-w-0 flex-1 overflow-y-auto p-4">
        <div className="mx-auto max-w-5xl">
          {step === 1 && renderScenesStep()}
          {step === 2 && renderPairsStep()}
          {step === 3 && renderMonitorStep()}
          {step === 4 && renderMintpyStep()}
          {step === 5 && renderResultsStep()}
        </div>
      </main>
    </div>
  );
}
