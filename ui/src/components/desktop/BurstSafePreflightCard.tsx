import { useEffect, useRef, useState } from "react";
import {
  Check,
  CheckCircle2,
  Clipboard,
  Cloud,
  Download,
  Info,
  LoaderCircle,
  Settings2,
  ShieldCheck,
  TriangleAlert,
  Wrench,
  X,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  insarBurstSafeCancel,
  insarBurstSafeExport,
  insarBurstSafeProbe,
  insarBurstSafeValidate,
  type BurstSafeExportRequest,
  type BurstSafeProbeRequest,
  type BurstSafeProbeResponse,
  type BurstSafeCancelResponse,
  type BurstSafeExportResponse,
  type ProcessorStatus,
  type SafePreflightMode,
  type SafePreflightReport,
  type SafePreflightRequest,
} from "@/shell/api/burstSafe";

export interface BurstSafeApi {
  probe(request: BurstSafeProbeRequest): Promise<BurstSafeProbeResponse>;
  export(request: BurstSafeExportRequest): Promise<BurstSafeExportResponse>;
  validate(request: SafePreflightRequest): Promise<SafePreflightReport>;
  cancel(runKey: string): Promise<BurstSafeCancelResponse>;
}

const defaultBurstSafeApi: BurstSafeApi = {
  probe: insarBurstSafeProbe,
  export: insarBurstSafeExport,
  validate: insarBurstSafeValidate,
  cancel: insarBurstSafeCancel,
};

export interface BurstSafeLabels {
  title: string;
  subtitle: string;
  localStatusTitle: string;
  checking: string;
  available: string;
  validPairs: string;
  incompleteDirs: string;
  unavailable: string;
  installHint: string;
  copyInstall: string;
  copied: string;
  openRuntimeSettings: string;
  openHyp3: string;
  cloudShortcut: string;
  burstInput: string;
  safeOutput: string;
  export: string;
  exporting: string;
  cancel: string;
  verify: string;
  inspecting: string;
  modeInspectOnly: string;
  modeInspectAndPatch: string;
  reportTitle: string;
  overallOk: string;
  overallNotOk: string;
  patchedFiles: string;
  sourcePreserved: string;
  swathTitle: string;
  colSwath: string;
  colTiffWidth: string;
  colNumberOfSamples: string;
  colSamplesPerBurst: string;
  colXmlPatch: string;
  colGmtsarXml: string;
  aligned: string;
  patched: string;
  notPatched: string;
  notNeeded: string;
  sliceClosed: string;
  sliceSelfClosing: string;
  slicePatched: string;
  processorTitle: string;
  processorIsce2: string;
  processorGamma: string;
  processorGmtsar: string;
  processorSnap: string;
  statusReady: string;
  statusPatchable: string;
  statusBlocked: string;
  statusAdvisory: string;
  issuesTitle: string;
  noIssues: string;
  exportComplete: string;
  multiSafeExportSummary: string;
  cancelComplete: string;
  cancelFailed: string;
  clipboardUnavailable: string;
  probeFailed: string;
  exportFailed: string;
  validateFailed: string;
  safeDirRequired: string;
  burstDirRequired: string;
}

export interface BurstSafePreflightCardProps {
  apiOverride?: BurstSafeApi | null;
  burstInputDir?: string | null;
  initialSafeDir?: string | null;
  onOpenRuntimeSettings?: () => void;
  onOpenInsarHyp3?: () => void;
  labels?: Partial<BurstSafeLabels>;
  className?: string;
}

const DEFAULT_LABELS: BurstSafeLabels = {
  title: "Burst → SAFE 预检",
  subtitle: "导出本地 SAFE，或校验并修补已有 SAFE 的几何元数据。",
  localStatusTitle: "本地 Burst 组件",
  checking: "正在检查本地 burst2safe…",
  available: "已检测到 Conda burst2safe {version}",
  validPairs: "有效 Burst 对",
  incompleteDirs: "不完整目录",
  unavailable: "未安装可选的本地 burst2safe 组件。已有 SAFE 仍可直接校验或自动修补。",
  installHint: "conda install -c conda-forge burst2safe",
  copyInstall: "复制安装命令",
  copied: "已复制",
  openRuntimeSettings: "运行时设置",
  openHyp3: "ASF HyP3 云端",
  cloudShortcut: "只需干涉图或时序结果时，可改用 ASF HyP3 云端处理。",
  burstInput: "Burst 输入目录",
  safeOutput: "SAFE 输出目录",
  export: "导出本地 SAFE",
  exporting: "正在导出本地 SAFE…",
  cancel: "取消",
  verify: "校验 / 自动修补已有 SAFE",
  inspecting: "正在校验 SAFE…",
  modeInspectOnly: "仅检查",
  modeInspectAndPatch: "自动修补",
  reportTitle: "SAFE 预检报告",
  overallOk: "通过",
  overallNotOk: "存在问题",
  patchedFiles: "已修补文件：{count}",
  sourcePreserved: "原始 Burst 文件已保留",
  swathTitle: "Swath 宽度与 GMTSAR XML",
  colSwath: "Swath",
  colTiffWidth: "TIFF ImageWidth",
  colNumberOfSamples: "numberOfSamples",
  colSamplesPerBurst: "samplesPerBurst",
  colXmlPatch: "XML 宽度",
  colGmtsarXml: "GMTSAR sliceList",
  aligned: "已对齐",
  patched: "已修补",
  notPatched: "未修补",
  notNeeded: "无需修补",
  sliceClosed: "规范闭合",
  sliceSelfClosing: "检测到自闭合",
  slicePatched: "已规范化",
  processorTitle: "处理器就绪矩阵",
  processorIsce2: "ISCE2",
  processorGamma: "GAMMA",
  processorGmtsar: "GMTSAR",
  processorSnap: "SNAP",
  statusReady: "就绪",
  statusPatchable: "可修补",
  statusBlocked: "阻塞",
  statusAdvisory: "建议性 / 未测试",
  issuesTitle: "问题",
  noIssues: "未报告问题。",
  exportComplete: "SAFE 导出完成。",
  multiSafeExportSummary: "已导出 {count} 个 SAFE 产品。",
  cancelComplete: "已请求取消 SAFE 导出。",
  cancelFailed: "取消未生效；导出可能仍在运行。",
  clipboardUnavailable: "当前运行时无法访问剪贴板，请手动复制安装命令。",
  probeFailed: "本地 Burst 组件检查失败。",
  exportFailed: "本地 SAFE 导出失败。",
  validateFailed: "SAFE 预检失败。",
  safeDirRequired: "请先填写 SAFE 目录。",
  burstDirRequired: "请先提供 Burst 输入目录。",
};

type LabelKey = keyof BurstSafeLabels;

function getReadableError(error: unknown): string {
  if (error instanceof Error && error.message.trim()) return error.message.trim();
  if (typeof error === "string" && error.trim()) return error.trim();
  if (error && typeof error === "object") {
    const record = error as Record<string, unknown>;
    for (const key of ["context", "message_zh", "message", "error", "detail"] as const) {
      const value = record[key];
      if (typeof value === "string" && value.trim()) return value.trim();
      if (value && typeof value === "object" && value !== error) {
        const nested = getReadableError(value);
        if (nested !== "Unknown error") return nested;
      }
    }
    if (typeof record.code === "string" && record.code.trim()) return record.code.trim();
  }
  return "Unknown error";
}

function formatLabel(template: string, values: Record<string, string | number>): string {
  return template.replace(/\{([A-Za-z0-9_]+)\}/g, (match, key: string) =>
    Object.prototype.hasOwnProperty.call(values, key) ? String(values[key]) : match,
  );
}

const PROCESSOR_KEYS = ["isce2", "gamma", "gmtsar", "snap"] as const;
type ProcessorKey = (typeof PROCESSOR_KEYS)[number];

const PROCESSOR_LABEL_KEYS: Record<ProcessorKey, LabelKey> = {
  isce2: "processorIsce2",
  gamma: "processorGamma",
  gmtsar: "processorGmtsar",
  snap: "processorSnap",
};

const STATUS_LABEL_KEYS: Record<ProcessorStatus, LabelKey> = {
  ready: "statusReady",
  patchable: "statusPatchable",
  blocked: "statusBlocked",
  advisory_untested: "statusAdvisory",
};

function processorStatusClass(status: ProcessorStatus): string {
  if (status === "ready") return "border-sp-line bg-sp-success-bg text-sp-success-text";
  if (status === "patchable") return "border-sp-line bg-sp-warning-bg text-sp-warning-text";
  if (status === "blocked") return "border-sp-line bg-sp-danger-bg text-sp-danger-text";
  return "border-sp-line bg-sp-card text-sp-text-muted";
}

function ProcessorStatusIcon({ status }: { status: ProcessorStatus }) {
  if (status === "ready") return <CheckCircle2 className="h-3.5 w-3.5" strokeWidth={1.75} />;
  if (status === "patchable") return <Wrench className="h-3.5 w-3.5" strokeWidth={1.75} />;
  if (status === "blocked") return <X className="h-3.5 w-3.5" strokeWidth={1.75} />;
  return <Info className="h-3.5 w-3.5" strokeWidth={1.75} />;
}

export function BurstSafePreflightCard({
  apiOverride,
  burstInputDir,
  initialSafeDir,
  onOpenRuntimeSettings,
  onOpenInsarHyp3,
  labels,
  className,
}: BurstSafePreflightCardProps) {
  const { t } = useI18n();
  const api = apiOverride ?? defaultBurstSafeApi;
  const apiRef = useRef(api);
  apiRef.current = api;

  const [safeDirText, setSafeDirText] = useState(initialSafeDir ?? "");
  const [mode, setMode] = useState<SafePreflightMode>("inspect_only");
  const [probe, setProbe] = useState<BurstSafeProbeResponse | null>(null);
  const [probeBusy, setProbeBusy] = useState(true);
  const [probeError, setProbeError] = useState<string | null>(null);
  const [report, setReport] = useState<SafePreflightReport | null>(null);
  const [validateBusy, setValidateBusy] = useState(false);
  const [exportBusy, setExportBusy] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  const requestGenRef = useRef(0);
  const validateAttemptRef = useRef(0);
  const exportAttemptRef = useRef(0);
  const activeRunKeyRef = useRef<string | null>(null);
  const cancelRequestedRef = useRef<string | null>(null);
  const copyResetTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const label = (key: LabelKey, values?: Record<string, string | number>): string => {
    const override = labels?.[key];
    let value = override;
    if (!value) {
      try {
        const translated = t(`downloads.burstSafe.${key}` as Parameters<typeof t>[0]);
        value = translated && translated !== `downloads.burstSafe.${key}`
          ? translated
          : DEFAULT_LABELS[key];
      } catch {
        value = DEFAULT_LABELS[key];
      }
    }
    return values ? formatLabel(value, values) : value;
  };

  const cancelActiveRunBestEffort = () => {
    const runKey = activeRunKeyRef.current;
    if (!runKey || cancelRequestedRef.current === runKey) return;
    cancelRequestedRef.current = runKey;
    void Promise.resolve()
      .then(() => apiRef.current.cancel(runKey))
      .catch(() => {})
      .finally(() => {
        if (cancelRequestedRef.current === runKey) cancelRequestedRef.current = null;
      });
    activeRunKeyRef.current = null;
  };

  useEffect(() => {
    return () => {
      requestGenRef.current += 1;
      validateAttemptRef.current += 1;
      cancelActiveRunBestEffort();
      activeRunKeyRef.current = null;
      cancelRequestedRef.current = null;
      if (copyResetTimerRef.current) clearTimeout(copyResetTimerRef.current);
    };
    // Cancel only the active run owned by this mounted card.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const gen = ++requestGenRef.current;
    validateAttemptRef.current += 1;
    cancelActiveRunBestEffort();
    activeRunKeyRef.current = null;
    cancelRequestedRef.current = null;
    setSafeDirText(initialSafeDir ?? "");
    setProbe(null);
    setProbeError(null);
    setReport(null);
    setActionError(null);
    setStatusMessage(null);
    setValidateBusy(false);
    setExportBusy(false);
    setCancelling(false);
    setProbeBusy(true);

    void apiRef.current
      .probe({ burst_input_dir: burstInputDir?.trim() || null })
      .then((response) => {
        if (requestGenRef.current !== gen) return;
        setProbe(response);
        setProbeError(null);
      })
      .catch((error: unknown) => {
        if (requestGenRef.current !== gen) return;
        setProbe(null);
        setProbeError(`${label("probeFailed")} ${getReadableError(error)}`);
      })
      .finally(() => {
        if (requestGenRef.current === gen) setProbeBusy(false);
      });

    return () => {
      if (requestGenRef.current === gen) {
        requestGenRef.current += 1;
        cancelActiveRunBestEffort();
      }
    };
    // The source identity is the async boundary; label overrides must not restart probes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [burstInputDir, initialSafeDir]);

  const busy = validateBusy || exportBusy || cancelling;
  const canExport =
    Boolean(probe?.burst2safe_available) &&
    (probe?.valid_burst_pairs ?? 0) > 0 &&
    Boolean(burstInputDir?.trim()) &&
    Boolean(safeDirText.trim()) &&
    !busy;

  const handleExport = async () => {
    if (!burstInputDir?.trim()) {
      setActionError(label("burstDirRequired"));
      return;
    }
    if (!safeDirText.trim()) {
      setActionError(label("safeDirRequired"));
      return;
    }

    const gen = requestGenRef.current;
    const runKey = `burst-safe-${Date.now()}-${++exportAttemptRef.current}`;
    activeRunKeyRef.current = runKey;
    cancelRequestedRef.current = null;
    setExportBusy(true);
    setActionError(null);
    setStatusMessage(null);
    setReport(null);

    try {
      const response = await apiRef.current.export({
        burst_input_dir: burstInputDir.trim(),
        output_dir: safeDirText.trim(),
        conda_env_path: probe?.conda_env_path ?? null,
        run_key: runKey,
      });
      if (requestGenRef.current !== gen) return;
      setReport(response.preflight);
      setSafeDirText(response.safe_dir);
      const safeDirCount = response.safe_dirs?.length || (response.safe_dir ? 1 : 0);
      const multiOrbitSummary = safeDirCount > 1
        ? ` ${label("multiSafeExportSummary", { count: safeDirCount })}`
        : "";
      setStatusMessage(
        `${label("exportComplete")}${multiOrbitSummary}${
          response.source_files_preserved ? ` ${label("sourcePreserved")}` : ""
        }`,
      );
    } catch (error: unknown) {
      if (requestGenRef.current !== gen || cancelRequestedRef.current === runKey) return;
      setActionError(`${label("exportFailed")} ${getReadableError(error)}`);
    } finally {
      if (requestGenRef.current === gen) {
        if (activeRunKeyRef.current === runKey) activeRunKeyRef.current = null;
        setExportBusy(false);
      }
    }
  };

  const handleCancelExport = async () => {
    const runKey = activeRunKeyRef.current;
    if (!runKey || cancelling) return;
    const gen = requestGenRef.current;
    cancelRequestedRef.current = runKey;
    setCancelling(true);
    setActionError(null);
    try {
      const response = await apiRef.current.cancel(runKey);
      if (requestGenRef.current !== gen) return;
      if (activeRunKeyRef.current !== null && activeRunKeyRef.current !== runKey) return;
      if (activeRunKeyRef.current !== runKey) {
        if (!response.cancelled) {
          setStatusMessage(null);
          setActionError(label("cancelFailed"));
        }
        return;
      }
      if (!response.cancelled) {
        cancelRequestedRef.current = null;
        setStatusMessage(null);
        setActionError(label("cancelFailed"));
        return;
      }
      requestGenRef.current += 1;
      cancelRequestedRef.current = null;
      activeRunKeyRef.current = null;
      setExportBusy(false);
      setStatusMessage(label("cancelComplete"));
    } catch (error: unknown) {
      if (requestGenRef.current !== gen) return;
      if (activeRunKeyRef.current !== null && activeRunKeyRef.current !== runKey) return;
      cancelRequestedRef.current = null;
      setStatusMessage(null);
      setActionError(`${label("cancelFailed")} ${getReadableError(error)}`);
    } finally {
      if (requestGenRef.current === gen || requestGenRef.current === gen + 1) {
        setCancelling(false);
      }
    }
  };

  const handleValidate = async () => {
    if (!safeDirText.trim()) {
      setActionError(label("safeDirRequired"));
      return;
    }
    const gen = requestGenRef.current;
    const attempt = ++validateAttemptRef.current;
    setValidateBusy(true);
    setActionError(null);
    setStatusMessage(null);
    setReport(null);
    try {
      const response = await apiRef.current.validate({
        safe_dir: safeDirText.trim(),
        mode,
      });
      if (requestGenRef.current !== gen || validateAttemptRef.current !== attempt) return;
      setReport(response);
    } catch (error: unknown) {
      if (requestGenRef.current !== gen || validateAttemptRef.current !== attempt) return;
      setActionError(`${label("validateFailed")} ${getReadableError(error)}`);
    } finally {
      if (requestGenRef.current === gen && validateAttemptRef.current === attempt) {
        setValidateBusy(false);
      }
    }
  };

  const handleModeChange = (nextMode: SafePreflightMode) => {
    if (nextMode === mode) return;
    validateAttemptRef.current += 1;
    setMode(nextMode);
    setValidateBusy(false);
    setReport(null);
    setActionError(null);
    setStatusMessage(null);
  };

  const handleCopyInstall = async () => {
    const command = probe?.install_hint || label("installHint");
    try {
      if (typeof navigator === "undefined" || !navigator.clipboard?.writeText) {
        setActionError(label("clipboardUnavailable"));
        return;
      }
      await navigator.clipboard.writeText(command);
      setCopied(true);
      setActionError(null);
      if (copyResetTimerRef.current) clearTimeout(copyResetTimerRef.current);
      copyResetTimerRef.current = setTimeout(() => setCopied(false), 1600);
    } catch (error: unknown) {
      setActionError(`${label("clipboardUnavailable")} ${getReadableError(error)}`);
    }
  };

  const renderProcessor = (key: ProcessorKey, rawStatus: ProcessorStatus) => {
    const status = key === "snap" && rawStatus === "ready" ? "advisory_untested" : rawStatus;
    return (
      <div
        key={key}
        data-testid={`burst-safe-processor-${key}`}
        data-status={status}
        className="flex items-center justify-between gap-3 rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-2"
      >
        <span className="font-mono text-xs font-semibold tabular-nums text-sp-text">
          {label(PROCESSOR_LABEL_KEYS[key])}
        </span>
        <span
          className={cn(
            "inline-flex items-center gap-1 whitespace-nowrap rounded-sp-sm border px-2 py-0.5 text-xs font-medium",
            processorStatusClass(status),
          )}
        >
          <ProcessorStatusIcon status={status} />
          {label(STATUS_LABEL_KEYS[status])}
        </span>
      </div>
    );
  };

  return (
    <section
      data-testid="burst-safe-preflight-card"
      className={cn(
        "rounded-sp-card border border-sp-line bg-sp-card p-4 text-sp-text",
        className,
      )}
    >
      <header className="space-y-1">
        <h2 className="text-sm font-semibold text-sp-text">{label("title")}</h2>
        <p className="text-xs text-sp-text-secondary">{label("subtitle")}</p>
      </header>

      <div className="mt-4 space-y-4">
        <section
          data-testid="burst-safe-probe-status"
          aria-live="polite"
          className="rounded-sp-md border border-sp-line bg-sp-surface p-3"
        >
          <div className="mb-2 flex items-center gap-2 text-xs font-semibold text-sp-text-secondary">
            <Info className="h-3.5 w-3.5" strokeWidth={1.75} />
            <span>{label("localStatusTitle")}</span>
          </div>
          {probeBusy && !probe && !probeError && (
            <p className="text-xs text-sp-text-muted">{label("checking")}</p>
          )}
          {probeError && (
            <p role="alert" className="text-xs text-sp-danger-text">
              {probeError}
            </p>
          )}
          {probe?.burst2safe_available && (
            <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-sp-text-secondary">
              <span className="inline-flex items-center gap-1.5 text-sp-success-text">
                <CheckCircle2 className="h-3.5 w-3.5" strokeWidth={1.75} />
                {label("available", { version: probe.burst2safe_version || "unknown" })}
              </span>
              <span className="tabular-nums">
                {label("validPairs")}: {probe.valid_burst_pairs} · {label("incompleteDirs")}: {probe.incomplete_burst_dirs}
              </span>
            </div>
          )}
          {probe && !probe.burst2safe_available && (
            <div data-testid="burst-safe-missing-burst2safe" className="space-y-3">
              <p className="text-xs text-sp-text-secondary">{label("unavailable")}</p>
              <div className="flex flex-wrap items-center gap-2">
                <code className="min-w-0 flex-1 break-all rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1 font-mono text-xs text-sp-text">
                  {probe.install_hint || label("installHint")}
                </code>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  data-testid="burst-safe-copy-install"
                  onClick={() => void handleCopyInstall()}
                >
                  {copied ? <Check className="h-3.5 w-3.5" /> : <Clipboard className="h-3.5 w-3.5" />}
                  {copied ? label("copied") : label("copyInstall")}
                </Button>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {onOpenRuntimeSettings && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    data-testid="burst-safe-open-runtime-settings"
                    onClick={onOpenRuntimeSettings}
                  >
                    <Settings2 className="h-3.5 w-3.5" strokeWidth={1.75} />
                    {label("openRuntimeSettings")}
                  </Button>
                )}
                {onOpenInsarHyp3 && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    data-testid="burst-safe-open-hyp3"
                    onClick={onOpenInsarHyp3}
                  >
                    <Cloud className="h-3.5 w-3.5" strokeWidth={1.75} />
                    {label("openHyp3")}
                  </Button>
                )}
              </div>
              {onOpenInsarHyp3 && (
                <p className="text-xs text-sp-text-muted">{label("cloudShortcut")}</p>
              )}
            </div>
          )}
        </section>

        <section className="space-y-3">
          <div className="grid gap-3 md:grid-cols-2">
            <label className="space-y-1 text-xs font-medium text-sp-text-secondary">
              <span>{label("burstInput")}</span>
              <code className="block min-h-8 break-all rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 font-mono text-xs font-normal text-sp-text">
                {burstInputDir || "—"}
              </code>
            </label>
            <label className="space-y-1 text-xs font-medium text-sp-text-secondary">
              <span>{label("safeOutput")}</span>
              <Input
                data-testid="burst-safe-safe-dir-input"
                value={safeDirText}
                onChange={(event) => setSafeDirText(event.target.value)}
                disabled={exportBusy || validateBusy}
                placeholder="/data/s1/safe"
                className="font-mono text-xs"
              />
            </label>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <Button
              type="button"
              size="sm"
              data-testid="burst-safe-export"
              disabled={!canExport}
              onClick={() => void handleExport()}
            >
              {exportBusy ? (
                <LoaderCircle className="h-3.5 w-3.5 animate-spin motion-reduce:animate-none" />
              ) : (
                <Download className="h-3.5 w-3.5" strokeWidth={1.75} />
              )}
              {exportBusy ? label("exporting") : label("export")}
            </Button>
            {exportBusy && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                data-testid="burst-safe-cancel-export"
                disabled={cancelling}
                onClick={() => void handleCancelExport()}
              >
                <X className="h-3.5 w-3.5" strokeWidth={1.75} />
                {cancelling ? label("cancel") : label("cancel")}
              </Button>
            )}
          </div>
          {exportBusy && (
            <p role="status" aria-live="polite" className="text-xs text-sp-text-secondary">
              {label("exporting")}
            </p>
          )}

          <div className="flex flex-wrap items-end gap-2 border-t border-sp-line pt-3">
            <div
              role="group"
              aria-label={label("verify")}
              className="inline-flex rounded-sp-sm border border-sp-line bg-sp-surface p-0.5"
            >
              <button
                type="button"
                data-testid="burst-safe-mode-inspect-only"
                aria-pressed={mode === "inspect_only"}
                disabled={busy}
                onClick={() => handleModeChange("inspect_only")}
                className={cn(
                  "h-7 rounded-sp-sm px-2 text-xs font-medium transition-colors disabled:opacity-50",
                  mode === "inspect_only"
                    ? "bg-sp-selected text-sp-text"
                    : "text-sp-text-secondary hover:bg-sp-hover",
                )}
              >
                {label("modeInspectOnly")}
              </button>
              <button
                type="button"
                data-testid="burst-safe-mode-inspect-and-patch"
                aria-pressed={mode === "inspect_and_patch"}
                disabled={busy}
                onClick={() => handleModeChange("inspect_and_patch")}
                className={cn(
                  "h-7 rounded-sp-sm px-2 text-xs font-medium transition-colors disabled:opacity-50",
                  mode === "inspect_and_patch"
                    ? "bg-sp-selected text-sp-text"
                    : "text-sp-text-secondary hover:bg-sp-hover",
                )}
              >
                {label("modeInspectAndPatch")}
              </button>
            </div>
            <Button
              type="button"
              size="sm"
              variant="outline"
              data-testid="burst-safe-validate"
              disabled={!safeDirText.trim() || busy}
              onClick={() => void handleValidate()}
            >
              {validateBusy ? (
                <LoaderCircle className="h-3.5 w-3.5 animate-spin motion-reduce:animate-none" />
              ) : (
                <ShieldCheck className="h-3.5 w-3.5" strokeWidth={1.75} />
              )}
              {validateBusy ? label("inspecting") : label("verify")}
            </Button>
          </div>
        </section>

        {actionError && (
          <div
            role="alert"
            data-testid="burst-safe-action-error"
            className="flex items-start gap-2 rounded-sp-md border border-sp-line bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
          >
            <TriangleAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" strokeWidth={1.75} />
            <span>{actionError}</span>
          </div>
        )}
        {statusMessage && (
          <div
            role="status"
            aria-live="polite"
            data-testid="burst-safe-status-message"
            className="rounded-sp-md border border-sp-line bg-sp-success-bg px-3 py-2 text-xs text-sp-success-text"
          >
            {statusMessage}
          </div>
        )}

        {report && (
          <section data-testid="burst-safe-report" className="space-y-4 border-t border-sp-line pt-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="text-sm font-semibold text-sp-text">{label("reportTitle")}</h3>
              <span
                data-testid="burst-safe-report-overall"
                data-status={report.overall_ok ? "ready" : "blocked"}
                className={cn(
                  "inline-flex items-center gap-1 rounded-sp-sm border border-sp-line px-2 py-0.5 text-xs font-medium",
                  report.overall_ok
                    ? "bg-sp-success-bg text-sp-success-text"
                    : "bg-sp-danger-bg text-sp-danger-text",
                )}
              >
                {report.overall_ok ? (
                  <CheckCircle2 className="h-3.5 w-3.5" strokeWidth={1.75} />
                ) : (
                  <TriangleAlert className="h-3.5 w-3.5" strokeWidth={1.75} />
                )}
                {report.overall_ok ? label("overallOk") : label("overallNotOk")}
              </span>
            </div>
            <div className="space-y-1 text-xs text-sp-text-secondary">
              <p className="break-all font-mono tabular-nums">{report.safe_dir}</p>
              <p className="tabular-nums">{label("patchedFiles", { count: report.patched_file_count })}</p>
            </div>

            <div className="space-y-2">
              <h4 className="text-xs font-semibold text-sp-text-secondary">{label("swathTitle")}</h4>
              <div className="overflow-x-auto rounded-sp-md border border-sp-line">
                <table
                  data-testid="burst-safe-swath-table"
                  className="w-full min-w-[720px] border-collapse text-left text-xs"
                >
                  <thead className="bg-sp-surface text-sp-text-secondary">
                    <tr>
                      <th className="px-3 py-2 font-medium">{label("colSwath")}</th>
                      <th className="px-3 py-2 font-medium tabular-nums">{label("colTiffWidth")}</th>
                      <th className="px-3 py-2 font-medium tabular-nums">{label("colNumberOfSamples")}</th>
                      <th className="px-3 py-2 font-medium tabular-nums">{label("colSamplesPerBurst")}</th>
                      <th className="px-3 py-2 font-medium">{label("colXmlPatch")}</th>
                      <th className="px-3 py-2 font-medium">{label("colGmtsarXml")}</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-sp-line bg-sp-card">
                    {report.swaths.map((swath) => (
                      <tr key={swath.swath_stem} data-testid={`burst-safe-swath-${swath.swath_stem}`}>
                        <td className="px-3 py-2 font-mono text-sp-text">{swath.swath_stem}</td>
                        <td className="px-3 py-2 tabular-nums text-sp-text">{swath.tiff_image_width}</td>
                        <td className="px-3 py-2 tabular-nums text-sp-text">{swath.xml_number_of_samples ?? "—"}</td>
                        <td className="px-3 py-2 tabular-nums text-sp-text">{swath.xml_samples_per_burst ?? "—"}</td>
                        <td className="px-3 py-2">
                          {swath.number_of_samples_patched ? (
                            <span className="inline-flex items-center gap-1 font-medium text-sp-warning-text">
                              <Wrench className="h-3.5 w-3.5" strokeWidth={1.75} />
                              {label("patched")}
                            </span>
                          ) : (
                            <span
                              className={cn(
                                "inline-flex items-center gap-1",
                                swath.width_aligned
                                  ? "text-sp-text-secondary"
                                  : "text-sp-warning-text",
                              )}
                            >
                              {swath.width_aligned ? (
                                <Check className="h-3.5 w-3.5" strokeWidth={1.75} />
                              ) : (
                                <TriangleAlert className="h-3.5 w-3.5" strokeWidth={1.75} />
                              )}
                              {swath.width_aligned ? label("aligned") : label("notPatched")}
                            </span>
                          )}
                        </td>
                        <td className="px-3 py-2">
                          <span
                            className={cn(
                              "inline-flex items-center gap-1",
                              swath.slice_list_self_closing_detected && !swath.slice_list_patched
                                ? "text-sp-warning-text"
                                : "text-sp-text-secondary",
                            )}
                          >
                            {swath.slice_list_patched
                              ? label("slicePatched")
                              : swath.slice_list_self_closing_detected
                                ? label("sliceSelfClosing")
                                : label("sliceClosed")}
                          </span>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>

            <div className="space-y-2">
              <h4 className="text-xs font-semibold text-sp-text-secondary">{label("processorTitle")}</h4>
              <div data-testid="burst-safe-processor-matrix" className="grid gap-2 sm:grid-cols-2">
                {PROCESSOR_KEYS.map((key) => renderProcessor(key, report.processors[key]))}
              </div>
            </div>

            <div className="space-y-2">
              <h4 className="text-xs font-semibold text-sp-text-secondary">{label("issuesTitle")}</h4>
              {report.issues.length === 0 ? (
                <p className="text-xs text-sp-text-muted">{label("noIssues")}</p>
              ) : (
                <ul className="space-y-1">
                  {report.issues.map((issue, index) => (
                    <li
                      key={`${issue.code}-${issue.swath_stem ?? "all"}-${index}`}
                      className={cn(
                        "rounded-sp-sm border border-sp-line px-2 py-1 text-xs",
                        issue.severity === "error"
                          ? "bg-sp-danger-bg text-sp-danger-text"
                          : issue.severity === "warning"
                            ? "bg-sp-warning-bg text-sp-warning-text"
                            : "bg-sp-surface text-sp-text-secondary",
                      )}
                    >
                      <span className="font-mono">{issue.code}</span>
                      {issue.swath_stem ? ` · ${issue.swath_stem}` : ""}: {issue.message}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </section>
        )}
      </div>
    </section>
  );
}
