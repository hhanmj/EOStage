import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle, ArrowRight, Check, CheckCircle2, ChevronDown, ChevronRight, Cloud,
  Copy, GitCompare, History, Loader2, MapPin, Maximize2, Minimize2, Play, RotateCcw,
  SlidersHorizontal, Square, Terminal, Wrench,
} from "lucide-react";
import { t } from "../../../i18n/index.ts";
import { middleTruncatePath } from "../../../lib/workspaceComputeBridge.ts";
import {
  codeRunnerCancel, codeRunnerExecute, codeRunnerGetVersionDiff,
  codeRunnerInspectScript, codeRunnerRollback, subscribeCodeRunnerArtifactUpdated,
  subscribeCodeRunnerLogChunk, subscribeCodeRunnerStatus,
} from "../../../lib/codeRunnerClient.ts";
import {
  redactCodeRunnerDiagnosticText,
  type CodeRunnerArtifactUpdatedEvent, type CodeRunnerFixContext,
  type CodeRunnerReviewFinding, type ExecutableScriptArtifact, type LineDiffHunk,
  type ScriptParameterBinding, type ScriptRevisionSnapshot,
} from "../../../shell/api/codeRunnerTypes.ts";
import { parsePythonTracebackLine, type CodeLanguage } from "./liteSyntaxTokenizer.ts";
import { LiteCodeEditor, type LiteCodeEditorHandle } from "./LiteCodeEditor.tsx";

export interface CodeRunnerPanelProps {
  workspaceId: string;
  artifact: ExecutableScriptArtifact;
  initialCode: string;
  revisions?: ScriptRevisionSnapshot[];
  isExpanded?: boolean;
  onToggleExpand?: () => void;
  onSendErrorToAgent?: (context: CodeRunnerFixContext) => void;
  onNavigateToMap?: () => void;
  onArtifactUpdated?: (event: CodeRunnerArtifactUpdatedEvent) => void;
  onVersionChanged?: (version: number, code: string) => void;
}

type RunPhase = "idle" | "inspecting" | "running" | "succeeded" | "failed" | "cancelled" | "timed_out";

function resolveLanguage(artifact: ExecutableScriptArtifact): CodeLanguage {
  if (artifact.target.kind === "cloud_gee" && artifact.target.language === "javascript") return "javascript";
  return artifact.script_rel_path.endsWith(".js") ? "javascript" : "python";
}

function syncInlineParam(code: string, param: ScriptParameterBinding, nextVal: unknown): string {
  if (param.bind_mode !== "inline_const") return code;
  const escaped = param.key.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const lit = param.value_type === "boolean"
    ? (nextVal ? "True" : "False")
    : (param.value_type === "number" || param.value_type === "integer")
      ? String(nextVal ?? param.default_value ?? 0)
      : JSON.stringify(String(nextVal ?? ""));
  return code
    .replace(new RegExp(`^(\\s*#\\s*@param\\s+${escaped}\\s*=\\s*)(.*)$`, "m"), `$1${lit}`)
    .replace(new RegExp(`^(${escaped}\\s*=\\s*)(.+)$`, "m"), `$1${lit}`);
}

function targetSummaryOf(artifact: ExecutableScriptArtifact): string {
  if (artifact.target.kind === "local_python_geo_compute") return `local_python:${artifact.target.env_name}`;
  if (artifact.target.kind === "cloud_gee") return `cloud_gee:${artifact.target.language}`;
  return "cloud_openeo";
}

function snippetAroundLine(code: string, line: number | null): string {
  if (!line || line <= 0) return "";
  const lines = code.split("\n");
  const from = Math.max(0, line - 6);
  return lines.slice(from, Math.min(lines.length, line + 5)).map((ln, i) => `${from + i + 1}: ${ln}`).join("\n");
}

function formatElapsed(ms: number): string {
  return ms < 1000 ? `${Math.max(0, Math.round(ms))}ms` : `${(ms / 1000).toFixed(1)}s`;
}

export function CodeRunnerPanel({
  workspaceId, artifact, initialCode, revisions = [], isExpanded = false,
  onToggleExpand, onSendErrorToAgent, onNavigateToMap, onArtifactUpdated, onVersionChanged,
}: CodeRunnerPanelProps) {
  const editorRef = useRef<LiteCodeEditorHandle | null>(null);
  const activeRunIdRef = useRef<string | null>(null);
  const runStartedAtRef = useRef<number | null>(null);

  const [code, setCode] = useState(initialCode);
  const [savedCode, setSavedCode] = useState(initialCode);
  const [parameters, setParameters] = useState<ScriptParameterBinding[]>(artifact.parameters);
  const [currentVersion, setCurrentVersion] = useState<number>(artifact.current_version);
  const [runPhase, setRunPhase] = useState<RunPhase>("idle");
  const [activeRunId, setActiveRunId] = useState<string | null>(null);
  const [elapsedMs, setElapsedMs] = useState(0);
  const [exitCode, setExitCode] = useState<number | null>(null);
  const [errorSummary, setErrorSummary] = useState<string | null>(null);
  const [errorLine, setErrorLine] = useState<number | null>(null);
  const [findings, setFindings] = useState<CodeRunnerReviewFinding[]>([]);
  const [stdoutText, setStdoutText] = useState("");
  const [stderrText, setStderrText] = useState("");
  const [logsTruncated, setLogsTruncated] = useState(false);
  const [logsOpen, setLogsOpen] = useState(false);
  const [paramsOpen, setParamsOpen] = useState(artifact.parameters.length > 0);
  const [copiedLogs, setCopiedLogs] = useState(false);
  const [versionMenuOpen, setVersionMenuOpen] = useState(false);
  const [viewMode, setViewMode] = useState<"edit" | "diff">("edit");
  const [diffCompareVersion, setDiffCompareVersion] = useState<number | null>(null);
  const [diffHunks, setDiffHunks] = useState<LineDiffHunk[] | null>(null);
  const [diffStats, setDiffStats] = useState<{ added: number; removed: number } | null>(null);
  const [lastArtifactEvent, setLastArtifactEvent] = useState<CodeRunnerArtifactUpdatedEvent | null>(null);

  useEffect(() => {
    setCode(initialCode);
    setSavedCode(initialCode);
    setParameters(artifact.parameters);
    setCurrentVersion(artifact.current_version);
    setViewMode("edit");
    setDiffHunks(null);
    setDiffCompareVersion(null);
  }, [artifact.script_id, artifact.current_version, initialCode]);

  const isDirty = code !== savedCode;
  const isBusy = runPhase === "inspecting" || runPhase === "running";
  const isGeeTarget = artifact.target.kind === "cloud_gee";
  const detectedErrorLine = useMemo(() => errorLine ?? parsePythonTracebackLine(stderrText), [errorLine, stderrText]);

  const diagnosticLines = useMemo(() => {
    const map = new Map<number, "error" | "warn">();
    for (const f of findings) {
      if (f.line > 0) {
        const sev = f.severity.toUpperCase() === "ERROR" ? "error" : "warn";
        if (sev === "error" || !map.has(f.line)) map.set(f.line, sev);
      }
    }
    if (detectedErrorLine && detectedErrorLine > 0) map.set(detectedErrorLine, "error");
    return map;
  }, [findings, detectedErrorLine]);

  useEffect(() => {
    if (runPhase !== "running") return;
    const id = window.setInterval(() => {
      if (runStartedAtRef.current !== null) setElapsedMs(Date.now() - runStartedAtRef.current);
    }, 100);
    return () => window.clearInterval(id);
  }, [runPhase]);

  useEffect(() => {
    if (!versionMenuOpen) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setVersionMenuOpen(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [versionMenuOpen]);

  useEffect(() => {
    const u1 = subscribeCodeRunnerLogChunk((ev) => {
      if (activeRunIdRef.current && ev.run_id !== activeRunIdRef.current) return;
      if (ev.stream === "stderr") setStderrText((p) => p + ev.text);
      else setStdoutText((p) => p + ev.text);
      if (ev.truncated) setLogsTruncated(true);
    }, { scriptId: artifact.script_id });

    const u2 = subscribeCodeRunnerStatus((ev) => {
      if (activeRunIdRef.current && ev.run_id !== activeRunIdRef.current) return;
      if (typeof ev.version === "number" && ev.version > 0) setCurrentVersion(ev.version);
      if (typeof ev.duration_ms === "number") setElapsedMs(ev.duration_ms);
      if (typeof ev.exit_code === "number") setExitCode(ev.exit_code);
      if (ev.error_line) setErrorLine(ev.error_line);
      if (ev.error_summary) setErrorSummary(ev.error_summary);
      if (ev.status === "succeeded") {
        setRunPhase("succeeded"); activeRunIdRef.current = null; setActiveRunId(null); setLogsOpen(false);
      } else if (ev.status === "failed" || ev.status === "cancelled" || ev.status === "timed_out") {
        setRunPhase(ev.status); activeRunIdRef.current = null; setActiveRunId(null); setLogsOpen(true);
      } else if (ev.status === "running") {
        setRunPhase("running"); setLogsOpen(true);
      }
    }, { scriptId: artifact.script_id });

    const u3 = subscribeCodeRunnerArtifactUpdated((ev) => {
      setLastArtifactEvent(ev);
      onArtifactUpdated?.(ev);
    }, { scriptId: artifact.script_id });

    return () => { u1(); u2(); u3(); };
  }, [artifact.script_id, onArtifactUpdated]);

  const handleRun = useCallback(async () => {
    if (isBusy) return;
    setViewMode("edit"); setRunPhase("inspecting"); setErrorSummary(null); setErrorLine(null);
    setExitCode(null); setFindings([]); setStdoutText(""); setStderrText(""); setLogsTruncated(false); setLogsOpen(true);
    try {
      const inspect = await codeRunnerInspectScript(workspaceId, artifact.script_id, code);
      setFindings(inspect.findings ?? []);
      if (inspect.blocked_reasons?.length) {
        setRunPhase("failed"); setErrorSummary(inspect.blocked_reasons.join("; ")); setStderrText(inspect.blocked_reasons.join("\n"));
        return;
      }
      runStartedAtRef.current = Date.now(); setElapsedMs(0); setRunPhase("running");
      const exec = await codeRunnerExecute(workspaceId, artifact.script_id, code, parameters, artifact.timeout_sec, inspect.approval_id ?? null);
      activeRunIdRef.current = exec.run_id; setActiveRunId(exec.run_id); setCurrentVersion(exec.version); setSavedCode(code);
      onVersionChanged?.(exec.version, code);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setRunPhase("failed"); setErrorSummary(msg); setStderrText((p) => (p ? `${p}\n${msg}` : msg)); setLogsOpen(true);
    }
  }, [isBusy, workspaceId, artifact.script_id, artifact.timeout_sec, code, parameters, onVersionChanged]);

  const handleCancel = useCallback(async () => {
    if (!activeRunIdRef.current) return;
    try { await codeRunnerCancel(activeRunIdRef.current); } catch { /* reconciled by status event */ }
  }, []);

  const openDiffForVersion = useCallback(async (fromVersion: number) => {
    try {
      const res = await codeRunnerGetVersionDiff(workspaceId, artifact.script_id, fromVersion, currentVersion);
      setDiffCompareVersion(fromVersion); setDiffHunks(res.hunks ?? []);
      setDiffStats({ added: res.added, removed: res.removed }); setViewMode("diff"); setVersionMenuOpen(false);
    } catch (err) {
      setErrorSummary(err instanceof Error ? err.message : String(err)); setLogsOpen(true);
    }
  }, [workspaceId, artifact.script_id, currentVersion]);

  const handleRollback = useCallback(async (targetVersion: number) => {
    try {
      const res = await codeRunnerRollback(workspaceId, artifact.script_id, targetVersion);
      setCode(res.code); setSavedCode(res.code); setCurrentVersion(res.new_version);
      setViewMode("edit"); setVersionMenuOpen(false); onVersionChanged?.(res.new_version, res.code);
    } catch (err) {
      setErrorSummary(err instanceof Error ? err.message : String(err)); setLogsOpen(true);
    }
  }, [workspaceId, artifact.script_id, onVersionChanged]);

  const handleParamChange = (param: ScriptParameterBinding, rawVal: string | boolean) => {
    const parsed = param.value_type === "number" && typeof rawVal === "string"
      ? (Number.isFinite(Number(rawVal)) ? Number(rawVal) : rawVal)
      : param.value_type === "integer" && typeof rawVal === "string"
        ? (Number.isFinite(Number.parseInt(rawVal, 10)) ? Number.parseInt(rawVal, 10) : rawVal)
        : rawVal;
    setParameters((prev) => prev.map((p) => (p.key === param.key ? { ...p, value: parsed } : p)));
    setCode((prev) => syncInlineParam(prev, param, parsed));
  };

  const handleSendToAgent = () => {
    if (!onSendErrorToAgent) return;
    onSendErrorToAgent({
      scriptId: artifact.script_id,
      scriptRelPath: artifact.script_rel_path,
      version: currentVersion,
      targetSummary: targetSummaryOf(artifact),
      errorLine: detectedErrorLine,
      errorSummary: redactCodeRunnerDiagnosticText(errorSummary || t("agent.codeRunner.statusFailed")),
      stderrExcerpt: redactCodeRunnerDiagnosticText(stderrText.split("\n").slice(-60).join("\n")).slice(-4096),
      codeSnippetAroundError: redactCodeRunnerDiagnosticText(snippetAroundLine(code, detectedErrorLine)).slice(0, 2048),
    });
  };

  const hasErrorState = runPhase === "failed" || runPhase === "timed_out" || runPhase === "cancelled";
  const statusLabel = runPhase === "running" || runPhase === "inspecting" ? t("agent.codeRunner.statusRunning")
    : runPhase === "succeeded" ? t("agent.codeRunner.statusSucceeded")
    : runPhase === "failed" ? t("agent.codeRunner.statusFailed")
    : runPhase === "cancelled" ? t("agent.codeRunner.statusCancelled")
    : runPhase === "timed_out" ? t("agent.codeRunner.statusTimedOut")
    : t("agent.codeRunner.statusIdle");

  return (
    <section className="flex h-full min-h-0 flex-col bg-sp-surface text-sp-text" data-testid="code-runner-panel" data-run-phase={runPhase} data-dirty={isDirty ? "true" : "false"}>
      <div className="flex h-10 shrink-0 flex-nowrap items-center gap-1.5 border-b border-sp-line bg-sp-surface-muted px-2.5">
        <div className="flex min-w-0 flex-1 items-center gap-1.5">
          <span title={artifact.script_rel_path} className="truncate font-mono text-xs font-medium text-sp-text" data-testid="code-runner-filename">
            {middleTruncatePath(artifact.script_rel_path, 26)}
          </span>
          {isDirty && <span className="h-2 w-2 shrink-0 rounded-full bg-sp-warning-text" title={t("agent.codeRunner.unsavedIndicator")} data-testid="code-runner-dirty-dot" />}
          <span className="inline-flex shrink-0 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs text-sp-text-secondary" data-testid="code-runner-target-badge">
            {isGeeTarget ? <Cloud className="h-3 w-3 shrink-0 text-sp-accent" /> : <Terminal className="h-3 w-3 shrink-0 text-sp-text-secondary" />}
            <span className="hidden sm:inline">{isGeeTarget ? t("agent.codeRunner.targetCloudGee") : t("agent.codeRunner.targetLocalPython")}</span>
          </span>
        </div>

        <div className="relative flex shrink-0 items-center gap-1">
          <button type="button" onClick={() => setVersionMenuOpen((v) => !v)} aria-label={t("agent.codeRunner.versionSelectorAria")} aria-expanded={versionMenuOpen} title={t("agent.codeRunner.versionSelectorAria")} data-testid="code-runner-version-btn" className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text">
            <History className="h-3 w-3 shrink-0" />
            <span className="tabular-nums">v{currentVersion}</span>
            <ChevronDown className="h-3 w-3 shrink-0" />
          </button>

          {versionMenuOpen && (
            <div role="menu" data-testid="code-runner-version-menu" className="absolute top-8 right-0 z-30 w-56 rounded-sp-md border border-sp-line bg-sp-elevated p-1 shadow-sp-overlay">
              {revisions.length === 0 ? <div className="px-2 py-1.5 text-xs text-sp-text-muted">v{currentVersion}</div> : revisions.map((rev) => (
                <div key={rev.version} className="flex items-center justify-between gap-1.5 rounded-sp-sm px-2 py-1.5 text-xs hover:bg-sp-hover">
                  <button type="button" role="menuitem" onClick={() => void openDiffForVersion(rev.version)} className="min-w-0 flex-1 truncate text-left text-xs text-sp-text">
                    <span className="font-mono font-medium">v{rev.version}</span>
                    <span className="ml-1.5 text-sp-text-muted">{rev.source}</span>
                  </button>
                  {rev.version !== currentVersion && (
                    <button type="button" onClick={() => void handleRollback(rev.version)} title={t("agent.codeRunner.rollbackBtn")} data-testid={`code-runner-rollback-v${rev.version}`} className="inline-flex shrink-0 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs text-sp-text-secondary hover:text-sp-text">
                      <RotateCcw className="h-3 w-3" />
                      {t("agent.codeRunner.rollbackShort")}
                    </button>
                  )}
                </div>
              ))}
            </div>
          )}

          <button type="button" onClick={() => (viewMode === "diff" ? setViewMode("edit") : void openDiffForVersion(Math.max(1, currentVersion - 1)))} aria-label={t("agent.codeRunner.diffBtn")} aria-pressed={viewMode === "diff"} title={t("agent.codeRunner.diffBtn")} data-testid="code-runner-diff-btn" className={`inline-flex h-7 items-center gap-1 rounded-sp-sm border px-2 text-xs font-medium ${viewMode === "diff" ? "border-sp-accent bg-sp-selected text-sp-text" : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"}`}>
            <GitCompare className="h-3 w-3 shrink-0" />
            <span>{t("agent.codeRunner.diffBtn")}</span>
          </button>

          {onToggleExpand && (
            <button type="button" onClick={onToggleExpand} aria-label={isExpanded ? t("agent.codeRunner.restoreSplitBtn") : t("agent.codeRunner.expandFullBtn")} title={isExpanded ? t("agent.codeRunner.restoreSplitBtn") : t("agent.codeRunner.expandFullBtn")} data-testid="code-runner-expand-btn" className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text">
              {isExpanded ? <Minimize2 className="h-3.5 w-3.5" /> : <Maximize2 className="h-3.5 w-3.5" />}
            </button>
          )}

          {isBusy && activeRunId && (
            <button type="button" onClick={() => void handleCancel()} aria-label={t("agent.codeRunner.cancelBtn")} data-testid="code-runner-cancel-btn" className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs font-medium text-sp-danger-text hover:bg-sp-danger-bg">
              <Square className="h-3 w-3 shrink-0" />
              <span>{t("agent.codeRunner.cancelBtn")}</span>
            </button>
          )}

          <button type="button" onClick={() => void handleRun()} disabled={isBusy} aria-label={isDirty ? t("agent.codeRunner.rerunBtn") : t("agent.codeRunner.runBtn")} data-testid="code-runner-run-btn" className="inline-flex h-7 items-center gap-1 rounded-sp-sm bg-sp-accent-fill px-2.5 text-xs font-semibold text-sp-accent-ink hover:opacity-90 disabled:opacity-60">
            {isBusy ? <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" /> : <Play className="h-3 w-3 shrink-0" />}
            <span>{isDirty ? t("agent.codeRunner.rerunBtn") : t("agent.codeRunner.runBtn")}</span>
          </button>
        </div>
      </div>

      {parameters.length > 0 && (
        <div className="shrink-0 border-b border-sp-line bg-sp-surface-muted/60 px-2.5 py-1.5" data-testid="code-runner-params-bar">
          <button type="button" onClick={() => setParamsOpen((v) => !v)} className="inline-flex items-center gap-1 text-xs font-medium text-sp-text-secondary hover:text-sp-text">
            {paramsOpen ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
            <SlidersHorizontal className="h-3 w-3" />
            <span>{t("agent.codeRunner.paramsTitle", { count: parameters.length })}</span>
          </button>
          {paramsOpen && (
            <div className="mt-1.5 flex flex-wrap items-center gap-2">
              {parameters.map((param) => (
                <label key={param.key} className="inline-flex items-center gap-1.5 text-xs text-sp-text-secondary">
                  <span className="font-mono text-xs text-sp-text">{param.label || param.key}</span>
                  {param.value_type === "boolean" ? (
                    <input type="checkbox" checked={Boolean(param.value)} onChange={(e) => handleParamChange(param, e.target.checked)} className="h-3.5 w-3.5 rounded border-sp-line" />
                  ) : (
                    <input type={param.value_type === "number" || param.value_type === "integer" ? "number" : "text"} value={String(param.value ?? "")} min={param.min ?? undefined} max={param.max ?? undefined} onChange={(e) => handleParamChange(param, e.target.value)} data-testid={`code-runner-param-${param.key}`} className="h-6 w-20 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 font-mono text-xs text-sp-text outline-none focus:border-sp-accent" />
                  )}
                  {param.unit && <span className="text-xs text-sp-text-muted">{param.unit}</span>}
                </label>
              ))}
            </div>
          )}
        </div>
      )}

      {viewMode === "diff" && diffCompareVersion !== null && (
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-sp-line bg-sp-surface-muted px-2.5 py-1.5 text-xs" data-testid="code-runner-diff-banner">
          <span className="truncate text-sp-text-secondary">
            {t("agent.codeRunner.diffComparing", { from: diffCompareVersion, to: currentVersion, added: diffStats?.added ?? 0, removed: diffStats?.removed ?? 0 })}
          </span>
          <div className="flex shrink-0 items-center gap-1.5">
            {diffCompareVersion !== currentVersion && (
              <button type="button" onClick={() => void handleRollback(diffCompareVersion)} data-testid="code-runner-diff-rollback-btn" className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text hover:bg-sp-hover">
                <RotateCcw className="h-3 w-3" />{t("agent.codeRunner.rollbackBtn")}
              </button>
            )}
            <button type="button" onClick={() => setViewMode("edit")} className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs text-sp-text-secondary hover:text-sp-text">
              {t("agent.codeRunner.exitDiffBtn")}
            </button>
          </div>
        </div>
      )}

      <div className="min-h-0 flex-1 overflow-hidden">
        <LiteCodeEditor ref={editorRef} value={code} onChange={setCode} language={resolveLanguage(artifact)} readOnly={isBusy} diagnosticLines={diagnosticLines} onRunShortcut={() => void handleRun()} viewMode={viewMode} diffHunks={diffHunks} ariaLabel={t("agent.codeRunner.editorAria", { file: artifact.script_rel_path })} emptyDiffText={t("agent.codeRunner.diffEmpty")} />
      </div>

      <div className="shrink-0 border-t border-sp-line bg-sp-surface-muted" data-testid="code-runner-log-drawer">
        <div className="flex items-center justify-between gap-2 px-2.5 py-1.5">
          <button type="button" onClick={() => setLogsOpen((v) => !v)} aria-expanded={logsOpen} data-testid="code-runner-log-toggle" className="inline-flex min-w-0 items-center gap-1.5 text-xs font-medium text-sp-text">
            {logsOpen ? <ChevronDown className="h-3.5 w-3.5 shrink-0" /> : <ChevronRight className="h-3.5 w-3.5 shrink-0" />}
            {runPhase === "succeeded" ? <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-sp-success-text" /> : hasErrorState ? <AlertCircle className="h-3.5 w-3.5 shrink-0 text-sp-danger-text" /> : isBusy ? <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-sp-accent" /> : <Terminal className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />}
            <span className="truncate">{t("agent.codeRunner.logsTitle")} · {statusLabel}</span>
            {(isBusy || elapsedMs > 0) && <span className="shrink-0 font-mono text-xs tabular-nums text-sp-text-muted" data-testid="code-runner-timer">{formatElapsed(elapsedMs)}</span>}
            {exitCode !== null && <span className="shrink-0 font-mono text-xs tabular-nums text-sp-text-muted">({t("agent.codeRunner.exitCode", { code: exitCode })})</span>}
          </button>

          <div className="flex shrink-0 items-center gap-1.5">
            {(stdoutText || stderrText) && (
              <button type="button" onClick={async () => { try { await navigator.clipboard?.writeText([stdoutText, stderrText].filter(Boolean).join("\n")); setCopiedLogs(true); window.setTimeout(() => setCopiedLogs(false), 1500); } catch { /* ignore */ } }} aria-label={t("agent.codeRunner.copyLogsBtn")} className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text">
                {copiedLogs ? <Check className="h-3 w-3 text-sp-success-text" /> : <Copy className="h-3 w-3" />}
                <span>{copiedLogs ? t("agent.codeRunner.copiedLabel") : t("agent.codeRunner.copyLogsBtn")}</span>
              </button>
            )}
            {hasErrorState && onSendErrorToAgent && (
              <button type="button" onClick={handleSendToAgent} data-testid="code-runner-fix-agent-btn" className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text hover:bg-sp-hover">
                <Wrench className="h-3 w-3 shrink-0" />
                <span>{t("agent.codeRunner.sendToAgentFixBtn")}</span>
              </button>
            )}
          </div>
        </div>

        {logsOpen && (
          <div role={hasErrorState ? "alert" : undefined} data-testid="code-runner-log-body" className="max-h-44 overflow-auto border-t border-sp-divider bg-sp-surface px-3 py-2 font-mono text-xs leading-[18px]">
            {detectedErrorLine && hasErrorState && (
              <div className="mb-1.5 flex items-center gap-2">
                <button type="button" onClick={() => editorRef.current?.focusLine(detectedErrorLine)} data-testid="code-runner-jump-line-btn" className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-danger-bg px-2 py-0.5 text-xs font-semibold text-sp-danger-text hover:opacity-90">
                  {t("agent.codeRunner.jumpToLine", { line: detectedErrorLine })}
                </button>
                {errorSummary && <span className="truncate text-xs text-sp-danger-text">{errorSummary}</span>}
              </div>
            )}
            {stdoutText && <pre className="m-0 whitespace-pre-wrap text-sp-text-secondary">{stdoutText}</pre>}
            {stderrText && <pre className="m-0 whitespace-pre-wrap text-sp-danger-text">{stderrText}</pre>}
            {!stdoutText && !stderrText && <span className="text-xs text-sp-text-muted">{t("agent.codeRunner.logsEmpty")}</span>}
            {logsTruncated && <div className="mt-1 text-xs text-sp-warning-text">{t("agent.codeRunner.logsTruncated")}</div>}
          </div>
        )}
      </div>

      {runPhase === "succeeded" && lastArtifactEvent && (
        <div className="flex shrink-0 items-center justify-between gap-2 border-t border-sp-line bg-sp-success-bg/60 px-2.5 py-1.5 text-xs" data-testid="code-runner-artifact-strip">
          <div className="flex min-w-0 items-center gap-1.5 text-sp-success-text">
            <MapPin className="h-3.5 w-3.5 shrink-0" />
            <span className="truncate font-medium">
              {t("agent.codeRunner.artifactSummary", { files: lastArtifactEvent.files.length, layers: lastArtifactEvent.layer_records.length })}
            </span>
          </div>
          {onNavigateToMap && (
            <button type="button" onClick={onNavigateToMap} data-testid="code-runner-goto-map-btn" className="inline-flex shrink-0 items-center gap-1 rounded-sp-sm border border-sp-success-text/30 bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-success-text hover:bg-sp-hover">
              <span>{t("agent.codeRunner.layerRefreshedGoMap")}</span>
              <ArrowRight className="h-3 w-3 shrink-0" />
            </button>
          )}
        </div>
      )}
    </section>
  );
}
