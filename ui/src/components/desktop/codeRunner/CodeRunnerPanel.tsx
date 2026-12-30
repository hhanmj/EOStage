import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle, ArrowRight, Check, CheckCircle2, ChevronDown, ChevronRight, Cloud,
  Copy, GitCompare, History, Info, Loader2, MapPin, Maximize2, Minimize2, Play, RotateCcw,
  SlidersHorizontal, Square, Terminal, Wrench,
} from "lucide-react";
import { useI18n, type MessageKey, type MessageValues } from "@/i18n";
import { middleTruncatePath } from "../../../lib/workspaceComputeBridge.ts";
import {
  codeRunnerCancel, codeRunnerExecute, codeRunnerGetVersionDiff,
  codeRunnerInspectInlineGee, codeRunnerInspectScript, codeRunnerRollback,
} from "../../../lib/codeRunnerClient.ts";
import { geeScriptExecute } from "../../../lib/geeCloudSuiteClient.ts";
import {
  buildCompactUnifiedDiff, reconcileInlineParamsFromCode,
  redactCodeRunnerDiagnosticText, syncInlineParamInCode,
  type CodeRunnerArtifactUpdatedEvent, type CodeRunnerFixContext,
  type CodeRunnerReviewFinding,
  type ExecutableScriptArtifact, type LineDiffHunk,
  type ScriptParameterBinding, type ScriptRevisionSnapshot,
} from "../../../shell/api/codeRunnerTypes.ts";
import { parsePythonTracebackLine, type CodeLanguage } from "./liteSyntaxTokenizer.ts";
import { LiteCodeEditor, type LiteCodeEditorHandle } from "./LiteCodeEditor.tsx";
import {
  emitCodeRunnerArtifactUpdated,
  getScriptSession,
  updateScriptSession,
  useScriptRunSession,
} from "./codeRunnerSessionStore.ts";

export type CodeRunnerExecutionMode =
  | "backend_registered"
  | "inline_gee"
  | "readonly_unregistered";

export interface CodeRunnerPanelProps {
  workspaceId: string;
  artifact: ExecutableScriptArtifact;
  initialCode: string;
  revisions?: ScriptRevisionSnapshot[];
  executionMode?: CodeRunnerExecutionMode;
  sessionId?: string | null;
  isExpanded?: boolean;
  onToggleExpand?: () => void;
  onSendErrorToAgent?: (context: CodeRunnerFixContext) => void;
  onNavigateToMap?: (bounds?: [number, number, number, number] | null) => void;
  onArtifactUpdated?: (event: CodeRunnerArtifactUpdatedEvent) => void;
  onVersionChanged?: (version: number, code: string) => void;
  onRegisterScript?: () => Promise<void> | void;
  isRegisteringScript?: boolean;
  registerScriptError?: string | null;
  registerDisabled?: boolean;
  registerDisabledReason?: string | null;
}

function resolveLanguage(artifact: ExecutableScriptArtifact): CodeLanguage {
  if (artifact.target.kind === "cloud_gee" && artifact.target.language === "javascript") return "javascript";
  return artifact.script_rel_path.endsWith(".js") ? "javascript" : "python";
}

function targetSummaryOf(artifact: ExecutableScriptArtifact): string {
  if (artifact.target.kind === "local_python_geo_compute") {
    return `local_python:${artifact.target.env_name || "auto"}`;
  }
  if (artifact.target.kind === "cloud_gee") return `cloud_gee:${artifact.target.language}`;
  return "cloud_openeo";
}

type TranslateFn = (key: MessageKey, values?: MessageValues) => string;

function targetLabelOf(artifact: ExecutableScriptArtifact, t: TranslateFn): string {
  if (artifact.target.kind === "cloud_gee") return t("agent.codeRunner.targetCloudGee");
  if (artifact.target.kind === "cloud_openeo") return t("agent.codeRunner.targetCloudOpeneo");
  return t("agent.codeRunner.targetLocalPython");
}

function formatRevisionSource(source: ScriptRevisionSnapshot["source"], t: TranslateFn): string {
  if (source === "agent_generated") return t("agent.codeRunner.sourceAgentGenerated");
  if (source === "user_edited") return t("agent.codeRunner.sourceUserEdited");
  if (source === "agent_fix") return t("agent.codeRunner.sourceAgentFix");
  if (source === "rollback") return t("agent.codeRunner.sourceRollback");
  return source;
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

function formatErrorSummaryDisplay(raw: string): { code: string | null; message: string } {
  const trimmed = raw.trim();
  const match = /^([A-Z][A-Z0-9_]{2,63}):\s+(.+)$/s.exec(trimmed);
  if (!match) return { code: null, message: trimmed };
  return { code: match[1], message: match[2].trim() };
}

function formatParamInputValue(param: ScriptParameterBinding): string {
  if (param.value_type === "bbox" || param.value_type === "date_range") {
    return Array.isArray(param.value) ? JSON.stringify(param.value) : String(param.value ?? "");
  }
  return String(param.value ?? "");
}

function formatHunksAsUnifiedDiff(hunks: LineDiffHunk[], maxBytes = 4096): string {
  const out: string[] = [];
  let bytes = 0;
  for (const hunk of hunks) {
    for (const line of hunk.lines) {
      if (line.kind === "context") continue;
      const prefix = line.kind === "added" ? `+L${line.new_line ?? 0}: ` : `-L${line.old_line ?? 0}: `;
      const row = `${prefix}${line.text}`;
      if (bytes + row.length + 1 > maxBytes) {
        out.push("... [diff truncated]");
        return out.join("\n");
      }
      out.push(row);
      bytes += row.length + 1;
    }
  }
  return out.join("\n");
}

function normalizeGeeFindings(raw: unknown): CodeRunnerReviewFinding[] {
  if (!Array.isArray(raw)) return [];
  return raw
    .filter((item): item is Record<string, unknown> => Boolean(item && typeof item === "object"))
    .map((item) => ({
      severity: typeof item.severity === "string" ? item.severity : "WARN",
      line: typeof item.line === "number" && Number.isFinite(item.line) ? item.line : 0,
      code: typeof item.code === "string" ? item.code : typeof item.rule_id === "string" ? item.rule_id : "gee_inspect",
      message: typeof item.message === "string" ? item.message : "",
    }))
    .filter((f) => f.message.length > 0);
}

export function CodeRunnerPanel({
  workspaceId, artifact, initialCode, revisions = [],
  executionMode = "backend_registered", sessionId = null,
  isExpanded = false, onToggleExpand, onSendErrorToAgent,
  onNavigateToMap, onArtifactUpdated, onVersionChanged,
  onRegisterScript, isRegisteringScript = false, registerScriptError = null,
  registerDisabled = false, registerDisabledReason = null,
}: CodeRunnerPanelProps) {
  const { t } = useI18n();
  const editorRef = useRef<LiteCodeEditorHandle | null>(null);
  const activeScopeRef = useRef<{ workspaceId: string; scriptId: string }>({ workspaceId, scriptId: artifact.script_id });
  activeScopeRef.current = { workspaceId, scriptId: artifact.script_id };
  const notifiedArtifactKeyRef = useRef<string | null>(null);

  const session = useScriptRunSession(workspaceId, artifact, initialCode);
  const {
    code, savedCode, lastSucceededCode, lastSucceededVersion, parameters, currentVersion,
    runPhase, activeRunId, runStartedAt, elapsedMs, exitCode, errorSummary, errorLine,
    findings, stdoutText, stderrText, logsTruncated, logsOpen, lastArtifactEvent,
    registeredLayerCount, registeredLayerBounds,
  } = session;

  const [paramDrafts, setParamDrafts] = useState<Record<string, string>>({});
  const [paramsOpen, setParamsOpen] = useState(artifact.parameters.length > 0);
  const [copiedLogs, setCopiedLogs] = useState(false);
  const [versionMenuOpen, setVersionMenuOpen] = useState(false);
  const [viewMode, setViewMode] = useState<"edit" | "diff">("edit");
  const [diffCompareVersion, setDiffCompareVersion] = useState<number | null>(null);
  const [diffHunks, setDiffHunks] = useState<LineDiffHunk[] | null>(null);
  const [diffStats, setDiffStats] = useState<{ added: number; removed: number } | null>(null);
  const [liveNowMs, setLiveNowMs] = useState<number>(() => Date.now());

  useEffect(() => {
    setParamDrafts({});
    setParamsOpen(artifact.parameters.length > 0);
    setVersionMenuOpen(false);
    setViewMode("edit");
    setDiffHunks(null);
    setDiffCompareVersion(null);
    setDiffStats(null);
  }, [workspaceId, artifact.script_id]);

  useEffect(() => {
    if (!lastArtifactEvent || !onArtifactUpdated) return;
    const key = `${lastArtifactEvent.script_id}::${lastArtifactEvent.run_id}::${lastArtifactEvent.lineage_entry_id ?? ""}`;
    if (notifiedArtifactKeyRef.current === key) return;
    notifiedArtifactKeyRef.current = key;
    onArtifactUpdated(lastArtifactEvent);
  }, [lastArtifactEvent, onArtifactUpdated]);

  const language = resolveLanguage(artifact);
  const isDirty = code !== savedCode;
  const isBusy = runPhase === "inspecting" || runPhase === "running";
  const isCloudTarget = artifact.target.kind === "cloud_gee" || artifact.target.kind === "cloud_openeo";
  const isInlineGee = executionMode === "inline_gee";
  const isReadonlyUnregistered = executionMode === "readonly_unregistered";
  const isUnsupportedJsGee = artifact.target.kind === "cloud_gee" && language === "javascript";
  const canRun = !isBusy && !isUnsupportedJsGee && !isReadonlyUnregistered;
  const historyDisabled = isInlineGee || isReadonlyUnregistered;
  const displayElapsedMs =
    runPhase === "running" && runStartedAt !== null ? Math.max(elapsedMs, liveNowMs - runStartedAt) : elapsedMs;

  const detectedErrorLine = useMemo(
    () =>
      errorLine ??
      parsePythonTracebackLine(stderrText, artifact.script_rel_path) ??
      findings.find((f) => f.severity.toUpperCase() === "ERROR" && f.line > 0)?.line ??
      null,
    [errorLine, stderrText, artifact.script_rel_path, findings],
  );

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
    setLiveNowMs(Date.now());
    const id = window.setInterval(() => setLiveNowMs(Date.now()), 100);
    return () => window.clearInterval(id);
  }, [runPhase]);

  useEffect(() => {
    if (!versionMenuOpen) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setVersionMenuOpen(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [versionMenuOpen]);

  const setCode = useCallback((next: string | ((prev: string) => string)) => {
    if (isReadonlyUnregistered) return;
    updateScriptSession(workspaceId, artifact.script_id, (prev) => ({
      ...prev,
      code: typeof next === "function" ? next(prev.code) : next,
    }));
  }, [workspaceId, artifact.script_id, isReadonlyUnregistered]);

  const setLogsOpen = useCallback((next: boolean | ((prev: boolean) => boolean)) => {
    updateScriptSession(workspaceId, artifact.script_id, (prev) => ({
      ...prev,
      logsOpen: typeof next === "function" ? next(prev.logsOpen) : next,
    }));
  }, [workspaceId, artifact.script_id]);

  const handleRun = useCallback(async () => {
    if (!canRun) return;
    const targetWs = workspaceId;
    const targetScriptId = artifact.script_id;
    const cur = getScriptSession(targetWs, targetScriptId);
    if (!cur) return;

    const reconciledParams = reconcileInlineParamsFromCode(cur.code, cur.parameters, language);
    const attemptSeq = cur.attemptSeq + 1;
    const prevIds = [...cur.previousRunIds];
    if (cur.activeRunId && !prevIds.includes(cur.activeRunId)) prevIds.push(cur.activeRunId);
    for (const fid of cur.finishedRunIds) {
      if (!prevIds.includes(fid)) prevIds.push(fid);
    }

    setParamDrafts({});
    setViewMode("edit");
    updateScriptSession(targetWs, targetScriptId, (prev) => ({
      ...prev,
      parameters: reconciledParams,
      attemptSeq,
      pendingRunStart: false,
      activeRunId: null,
      finishedRunIds: [],
      previousRunIds: prevIds,
      runPhase: "inspecting",
      errorSummary: null,
      errorLine: null,
      exitCode: null,
      findings: [],
      stdoutText: "",
      stderrText: "",
      logsTruncated: false,
      logsOpen: true,
    }));

    const codeToRun = cur.code;

    // Ephemeral inline CloudGee execution path via dedicated Tauri inspect command + geeCloudSuiteClient execute
    if (isInlineGee) {
      const startedAt = Date.now();
      const geeTarget = artifact.target.kind === "cloud_gee" ? artifact.target : null;
      const bbox = geeTarget?.bbox;
      const effectiveSessionId = sessionId ?? (artifact.session_id || null);

      try {
        const inspectRes = await codeRunnerInspectInlineGee(codeToRun);
        const afterInspect = getScriptSession(targetWs, targetScriptId);
        if (!afterInspect || afterInspect.attemptSeq !== attemptSeq) return;

        const blockedReasons: string[] = Array.isArray(inspectRes?.blocked_reasons)
          ? inspectRes.blocked_reasons.filter((x: unknown): x is string => typeof x === "string" && x.trim().length > 0)
          : [];
        const geeFindings = normalizeGeeFindings(inspectRes?.findings);
        const approvalId = typeof inspectRes?.approval_id === "string" ? inspectRes.approval_id : "";

        if (blockedReasons.length > 0 || !approvalId) {
          const firstErrorFinding = geeFindings.find((f) => f.severity.toUpperCase() === "ERROR")?.message;
          const reason = blockedReasons.length > 0
            ? blockedReasons.join("; ")
            : firstErrorFinding || geeFindings[0]?.message || "GEE script inspection did not issue an approval token";
          updateScriptSession(targetWs, targetScriptId, (prev) => ({
            ...prev,
            findings: geeFindings,
            runPhase: "failed",
            errorSummary: reason,
            stderrText: blockedReasons.length > 0 ? blockedReasons.join("\n") : reason,
            logsOpen: true,
          }));
          return;
        }

        const inlineRunId = `gee_inline_${Date.now().toString(36)}`;
        updateScriptSession(targetWs, targetScriptId, (prev) => ({
          ...prev,
          findings: geeFindings,
          runStartedAt: startedAt,
          elapsedMs: 0,
          activeRunId: inlineRunId,
          runPhase: "running",
        }));

        const execRes = await geeScriptExecute(approvalId, codeToRun, bbox, {
          sessionId: effectiveSessionId,
        });
        const afterExec = getScriptSession(targetWs, targetScriptId);
        if (!afterExec || afterExec.attemptSeq !== attemptSeq) return;

        const durationMs = Math.max(0, Date.now() - startedAt);
        const nextVersion = afterExec.currentVersion + (codeToRun !== afterExec.savedCode ? 1 : 0);
        const stdoutLines: string[] = [];
        if (typeof execRes?.stdout === "string" && execRes.stdout.trim()) stdoutLines.push(execRes.stdout.trim());
        if (typeof execRes?.summary === "string" && execRes.summary.trim()) stdoutLines.push(execRes.summary.trim());
        if (execRes?.stats && typeof execRes.stats === "object") {
          stdoutLines.push(JSON.stringify(execRes.stats));
        }

        const layerRecord: Record<string, unknown> = {
          layer_key: "gee_layer_0",
          title: (typeof execRes?.title === "string" && execRes.title.trim()) || artifact.title,
          tile_url_template: execRes?.tile_url_template ?? null,
          preview_data_url: execRes?.preview_data_url ?? null,
          geojson: execRes?.vector_geojson ?? execRes?.geojson ?? null,
          bbox: Array.isArray(execRes?.bbox) ? execRes.bbox : bbox ?? null,
          stats: execRes?.stats ?? null,
          dataset_id: typeof execRes?.dataset_id === "string" ? execRes.dataset_id : "gee_script",
          operation: typeof execRes?.operation === "string" ? execRes.operation : "gee_script_run",
          unit: typeof execRes?.unit === "string" ? execRes.unit : "",
        };
        const hasRenderableLayer = Boolean(
          (typeof layerRecord.tile_url_template === "string" && layerRecord.tile_url_template.trim()) ||
          layerRecord.geojson ||
          (typeof layerRecord.preview_data_url === "string" && layerRecord.preview_data_url.trim() && Array.isArray(layerRecord.bbox)),
        );

        const artifactEvent: CodeRunnerArtifactUpdatedEvent = {
          run_id: inlineRunId,
          script_id: targetScriptId,
          source_kind: "gee_cloud",
          files: [],
          layer_records: hasRenderableLayer ? [layerRecord] : [],
          lineage_entry_id: typeof execRes?.artifact_id === "string" ? execRes.artifact_id : inlineRunId,
        };

        updateScriptSession(targetWs, targetScriptId, (prev) => ({
          ...prev,
          currentVersion: nextVersion,
          savedCode: codeToRun,
          lastSucceededCode: codeToRun,
          lastSucceededVersion: nextVersion,
          elapsedMs: durationMs,
          exitCode: 0,
          activeRunId: null,
          runPhase: "succeeded",
          logsOpen: false,
          stdoutText: stdoutLines.join("\n"),
          finishedRunIds: prev.finishedRunIds.includes(inlineRunId)
            ? prev.finishedRunIds
            : [...prev.finishedRunIds, inlineRunId],
        }));

        emitCodeRunnerArtifactUpdated(targetWs, artifactEvent);
        onVersionChanged?.(nextVersion, codeToRun);
      } catch (err) {
        const afterErr = getScriptSession(targetWs, targetScriptId);
        if (!afterErr || afterErr.attemptSeq !== attemptSeq) return;
        const msg = err instanceof Error ? err.message : String(err);
        updateScriptSession(targetWs, targetScriptId, (prev) => ({
          ...prev,
          activeRunId: null,
          pendingRunStart: false,
          runPhase: "failed",
          errorSummary: msg,
          stderrText: prev.stderrText ? `${prev.stderrText}\n${msg}` : msg,
          logsOpen: true,
        }));
      }
      return;
    }

    try {
      const inspect = await codeRunnerInspectScript(targetWs, targetScriptId, codeToRun);
      const afterInspect = getScriptSession(targetWs, targetScriptId);
      if (!afterInspect || afterInspect.attemptSeq !== attemptSeq) return;
      if (inspect.blocked_reasons?.length) {
        updateScriptSession(targetWs, targetScriptId, (prev) => ({
          ...prev,
          findings: inspect.findings ?? [],
          runPhase: "failed",
          errorSummary: inspect.blocked_reasons.join("; "),
          stderrText: inspect.blocked_reasons.join("\n"),
          logsOpen: true,
        }));
        return;
      }

      updateScriptSession(targetWs, targetScriptId, (prev) => ({
        ...prev,
        findings: inspect.findings ?? [],
        runStartedAt: Date.now(),
        elapsedMs: 0,
        runPhase: "running",
        pendingRunStart: true,
      }));

      const exec = await codeRunnerExecute(
        targetWs,
        targetScriptId,
        codeToRun,
        reconciledParams,
        artifact.timeout_sec,
        inspect.approval_id ?? null,
      );

      const afterExec = getScriptSession(targetWs, targetScriptId);
      if (!afterExec || afterExec.attemptSeq !== attemptSeq) return;
      const alreadyFinished = afterExec.finishedRunIds.includes(exec.run_id);
      updateScriptSession(targetWs, targetScriptId, (prev) => ({
        ...prev,
        pendingRunStart: false,
        currentVersion: exec.version,
        savedCode: codeToRun,
        activeRunId: alreadyFinished ? null : exec.run_id,
      }));
      onVersionChanged?.(exec.version, codeToRun);
    } catch (err) {
      const afterErr = getScriptSession(targetWs, targetScriptId);
      if (!afterErr || afterErr.attemptSeq !== attemptSeq) return;
      const msg = err instanceof Error ? err.message : String(err);
      updateScriptSession(targetWs, targetScriptId, (prev) => ({
        ...prev,
        pendingRunStart: false,
        runPhase: "failed",
        errorSummary: msg,
        stderrText: prev.stderrText ? `${prev.stderrText}\n${msg}` : msg,
        logsOpen: true,
      }));
    }
  }, [canRun, isInlineGee, workspaceId, artifact, sessionId, language, onVersionChanged]);

  const handleCancel = useCallback(async () => {
    if (!activeRunId || isInlineGee) return;
    try { await codeRunnerCancel(activeRunId); } catch { /* reconciled by status event */ }
  }, [activeRunId, isInlineGee]);

  const openDiffForVersion = useCallback(async (fromVersion: number) => {
    if (historyDisabled) return;
    const targetWorkspaceId = workspaceId;
    const targetScriptId = artifact.script_id;
    const startAttempt = getScriptSession(targetWorkspaceId, targetScriptId)?.attemptSeq ?? 0;
    try {
      const res = await codeRunnerGetVersionDiff(targetWorkspaceId, targetScriptId, fromVersion, currentVersion);
      const curAttempt = getScriptSession(targetWorkspaceId, targetScriptId)?.attemptSeq ?? 0;
      if (
        curAttempt !== startAttempt ||
        activeScopeRef.current.workspaceId !== targetWorkspaceId ||
        activeScopeRef.current.scriptId !== targetScriptId
      ) return;
      setDiffCompareVersion(fromVersion); setDiffHunks(res.hunks ?? []);
      setDiffStats({ added: res.added_lines ?? 0, removed: res.removed_lines ?? 0 }); setViewMode("diff"); setVersionMenuOpen(false);
    } catch (err) {
      if (
        activeScopeRef.current.workspaceId !== targetWorkspaceId ||
        activeScopeRef.current.scriptId !== targetScriptId
      ) return;
      updateScriptSession(targetWorkspaceId, targetScriptId, (prev) => ({
        ...prev,
        errorSummary: err instanceof Error ? err.message : String(err),
        logsOpen: true,
      }));
    }
  }, [historyDisabled, workspaceId, artifact.script_id, currentVersion]);

  const handleRollback = useCallback(async (targetVersion: number) => {
    if (historyDisabled) return;
    const targetWorkspaceId = workspaceId;
    const targetScriptId = artifact.script_id;
    const startAttempt = getScriptSession(targetWorkspaceId, targetScriptId)?.attemptSeq ?? 0;
    try {
      const res = await codeRunnerRollback(targetWorkspaceId, targetScriptId, targetVersion);
      const curAttempt = getScriptSession(targetWorkspaceId, targetScriptId)?.attemptSeq ?? 0;
      if (
        curAttempt !== startAttempt ||
        activeScopeRef.current.workspaceId !== targetWorkspaceId ||
        activeScopeRef.current.scriptId !== targetScriptId
      ) return;
      updateScriptSession(targetWorkspaceId, targetScriptId, (prev) => ({
        ...prev,
        code: res.code,
        savedCode: res.code,
        currentVersion: res.new_version,
        parameters: reconcileInlineParamsFromCode(res.code, res.parameters ?? prev.parameters, language),
      }));
      setParamDrafts({});
      setViewMode("edit"); setVersionMenuOpen(false); onVersionChanged?.(res.new_version, res.code);
    } catch (err) {
      if (
        activeScopeRef.current.workspaceId !== targetWorkspaceId ||
        activeScopeRef.current.scriptId !== targetScriptId
      ) return;
      updateScriptSession(targetWorkspaceId, targetScriptId, (prev) => ({
        ...prev,
        errorSummary: err instanceof Error ? err.message : String(err),
        logsOpen: true,
      }));
    }
  }, [historyDisabled, workspaceId, artifact.script_id, language, onVersionChanged]);

  const handleParamChange = (param: ScriptParameterBinding, rawVal: string | boolean) => {
    if (isReadonlyUnregistered) return;
    if (param.value_type === "boolean") {
      const nextBool = Boolean(rawVal);
      updateScriptSession(workspaceId, artifact.script_id, (prev) => ({
        ...prev,
        parameters: prev.parameters.map((p) => (p.key === param.key ? { ...p, value: nextBool } : p)),
        code: syncInlineParamInCode(prev.code, param, nextBool, language),
      }));
      return;
    }
    const text = String(rawVal);
    if (param.value_type === "integer" || param.value_type === "number") {
      setParamDrafts((prev) => ({ ...prev, [param.key]: text }));
      const trimmed = text.trim();
      if (!trimmed || trimmed === "-" || trimmed === "+" || trimmed === "." || trimmed === "-.") return;
      if (param.value_type === "integer") {
        if (!/^[+-]?\d+$/.test(trimmed)) return;
        const parsed = Number.parseInt(trimmed, 10);
        if (!Number.isSafeInteger(parsed)) return;
        updateScriptSession(workspaceId, artifact.script_id, (prev) => ({
          ...prev,
          parameters: prev.parameters.map((p) => (p.key === param.key ? { ...p, value: parsed } : p)),
          code: syncInlineParamInCode(prev.code, param, parsed, language),
        }));
        return;
      }
      if (trimmed.endsWith(".") || /[eE][+-]?$/.test(trimmed)) return;
      const parsed = Number(trimmed);
      if (!Number.isFinite(parsed)) return;
      updateScriptSession(workspaceId, artifact.script_id, (prev) => ({
        ...prev,
        parameters: prev.parameters.map((p) => (p.key === param.key ? { ...p, value: parsed } : p)),
        code: syncInlineParamInCode(prev.code, param, parsed, language),
      }));
      return;
    }
    if (param.value_type === "bbox" || param.value_type === "date_range") {
      setParamDrafts((prev) => ({ ...prev, [param.key]: text }));
      try {
        const parsed: unknown = JSON.parse(text);
        if (Array.isArray(parsed)) {
          updateScriptSession(workspaceId, artifact.script_id, (prev) => ({
            ...prev,
            parameters: prev.parameters.map((p) => (p.key === param.key ? { ...p, value: parsed } : p)),
            code: syncInlineParamInCode(prev.code, param, parsed, language),
          }));
        }
      } catch { /* keep draft until valid JSON array */ }
      return;
    }
    updateScriptSession(workspaceId, artifact.script_id, (prev) => ({
      ...prev,
      parameters: prev.parameters.map((p) => (p.key === param.key ? { ...p, value: text } : p)),
      code: syncInlineParamInCode(prev.code, param, text, language),
    }));
  };

  const handleSendToAgent = () => {
    if (!onSendErrorToAgent) return;
    const diffBase = lastSucceededCode !== code ? lastSucceededCode : savedCode;
    const localDiff = buildCompactUnifiedDiff(diffBase, code, 4096);
    const buildPayload = (unifiedDiff: string): CodeRunnerFixContext => ({
      scriptId: artifact.script_id,
      scriptRelPath: artifact.script_rel_path,
      version: currentVersion,
      targetSummary: targetSummaryOf(artifact),
      errorLine: detectedErrorLine,
      errorSummary: redactCodeRunnerDiagnosticText(errorSummary || t("agent.codeRunner.statusFailed")),
      stderrExcerpt: redactCodeRunnerDiagnosticText(stderrText.split("\n").slice(-60).join("\n")).slice(-4096),
      codeSnippetAroundError: redactCodeRunnerDiagnosticText(snippetAroundLine(code, detectedErrorLine)).slice(0, 2048),
      unifiedDiff: redactCodeRunnerDiagnosticText(unifiedDiff),
    });

    if (localDiff.length > 0 || currentVersion <= 1 || executionMode !== "backend_registered") {
      onSendErrorToAgent(buildPayload(localDiff));
      return;
    }

    const fromVer = lastSucceededVersion < currentVersion ? lastSucceededVersion : currentVersion - 1;
    void codeRunnerGetVersionDiff(workspaceId, artifact.script_id, Math.max(1, fromVer), currentVersion)
      .then((res) => onSendErrorToAgent(buildPayload(formatHunksAsUnifiedDiff(res.hunks ?? [], 4096))))
      .catch(() => onSendErrorToAgent(buildPayload("")));
  };

  const hasErrorState = runPhase === "failed" || runPhase === "timed_out" || runPhase === "cancelled";
  const statusLabel = runPhase === "running" || runPhase === "inspecting" ? t("agent.codeRunner.statusRunning")
    : runPhase === "succeeded" ? t("agent.codeRunner.statusSucceeded")
    : runPhase === "failed" ? t("agent.codeRunner.statusFailed")
    : runPhase === "cancelled" ? t("agent.codeRunner.statusCancelled")
    : runPhase === "timed_out" ? t("agent.codeRunner.statusTimedOut")
    : t("agent.codeRunner.statusIdle");

  const runDisabledTooltip = isUnsupportedJsGee
    ? t("agent.codeRunner.jsCloudGeeUnsupported")
    : isReadonlyUnregistered
      ? t("agent.codeRunner.readonlyUnregisteredNotice")
      : undefined;

  const modeNoticeText = isUnsupportedJsGee
    ? t("agent.codeRunner.jsCloudGeeUnsupported")
    : isReadonlyUnregistered
      ? t("agent.codeRunner.readonlyUnregisteredNotice")
      : null;

  const displayedLayerCount =
    typeof registeredLayerCount === "number"
      ? registeredLayerCount
      : (lastArtifactEvent?.layer_records ?? []).length;

  return (
    <section
      className="@container flex h-full min-h-0 flex-col bg-sp-surface text-sp-text"
      data-testid="code-runner-panel"
      data-run-phase={runPhase}
      data-dirty={isDirty ? "true" : "false"}
      data-execution-mode={executionMode}
    >
      <div className="flex h-10 shrink-0 flex-nowrap items-center gap-1.5 border-b border-sp-line bg-sp-surface-muted px-2.5">
        <div className="flex min-w-0 flex-1 items-center gap-1.5">
          <span title={artifact.script_rel_path} className="truncate font-mono text-xs font-medium text-sp-text" data-testid="code-runner-filename">
            {middleTruncatePath(artifact.script_rel_path, 48)}
          </span>
          {isDirty && <span className="h-2 w-2 shrink-0 rounded-full bg-sp-warning-text" title={t("agent.codeRunner.unsavedIndicator")} data-testid="code-runner-dirty-dot" />}
          <span className="inline-flex shrink-0 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs text-sp-text-secondary" data-testid="code-runner-target-badge">
            {isCloudTarget ? <Cloud className="h-3 w-3 shrink-0 text-sp-accent" /> : <Terminal className="h-3 w-3 shrink-0 text-sp-text-secondary" />}
            <span className="hidden @[440px]:inline">{targetLabelOf(artifact, t)}</span>
          </span>
        </div>

        <div className="relative flex shrink-0 items-center gap-1">
          <button
            type="button"
            disabled={historyDisabled}
            onClick={() => setVersionMenuOpen((v) => !v)}
            aria-label={t("agent.codeRunner.versionSelectorAria")}
            aria-expanded={versionMenuOpen}
            title={historyDisabled ? t("agent.codeRunner.historyUnavailableTooltip") : t("agent.codeRunner.versionSelectorAria")}
            data-testid="code-runner-version-btn"
            className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-45 disabled:cursor-not-allowed"
          >
            <History className="h-3 w-3 shrink-0" />
            <span className="tabular-nums">v{currentVersion}</span>
            <ChevronDown className="h-3 w-3 shrink-0" />
          </button>

          {versionMenuOpen && !historyDisabled && (
            <div role="menu" data-testid="code-runner-version-menu" className="absolute top-8 right-0 z-30 w-56 rounded-sp-md border border-sp-line bg-sp-elevated p-1 shadow-sp-overlay">
              {revisions.length === 0 ? <div className="px-2 py-1.5 text-xs text-sp-text-muted">v{currentVersion}</div> : revisions.map((rev) => (
                <div key={rev.version} className="flex items-center justify-between gap-1.5 rounded-sp-sm px-2 py-1.5 text-xs hover:bg-sp-hover">
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      if (rev.version === currentVersion) {
                        setViewMode("edit");
                        setVersionMenuOpen(false);
                      } else {
                        void openDiffForVersion(rev.version);
                      }
                    }}
                    className="min-w-0 flex-1 truncate text-left text-xs text-sp-text"
                  >
                    <span className="font-mono font-medium">v{rev.version}</span>
                    <span className="ml-1.5 text-sp-text-muted">{formatRevisionSource(rev.source, t)}</span>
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

          <button
            type="button"
            disabled={historyDisabled}
            onClick={() => (viewMode === "diff" ? setViewMode("edit") : void openDiffForVersion(Math.max(1, currentVersion - 1)))}
            aria-label={t("agent.codeRunner.diffBtn")}
            aria-pressed={viewMode === "diff"}
            title={historyDisabled ? t("agent.codeRunner.historyUnavailableTooltip") : t("agent.codeRunner.diffBtn")}
            data-testid="code-runner-diff-btn"
            className={`inline-flex h-7 items-center gap-1 rounded-sp-sm border px-2 text-xs font-medium disabled:opacity-45 disabled:cursor-not-allowed ${viewMode === "diff" ? "border-sp-accent bg-sp-selected text-sp-text" : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"}`}
          >
            <GitCompare className="h-3 w-3 shrink-0" />
            <span>{t("agent.codeRunner.diffBtn")}</span>
          </button>

          {onToggleExpand && (
            <button type="button" onClick={onToggleExpand} aria-label={isExpanded ? t("agent.codeRunner.restoreSplitBtn") : t("agent.codeRunner.expandFullBtn")} title={isExpanded ? t("agent.codeRunner.restoreSplitBtn") : t("agent.codeRunner.expandFullBtn")} data-testid="code-runner-expand-btn" className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text">
              {isExpanded ? <Minimize2 className="h-3.5 w-3.5" /> : <Maximize2 className="h-3.5 w-3.5" />}
            </button>
          )}

          {isBusy && activeRunId && !isInlineGee && (
            <button type="button" onClick={() => void handleCancel()} aria-label={t("agent.codeRunner.cancelBtn")} data-testid="code-runner-cancel-btn" className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs font-medium text-sp-danger-text hover:bg-sp-danger-bg">
              <Square className="h-3 w-3 shrink-0" />
              <span>{t("agent.codeRunner.cancelBtn")}</span>
            </button>
          )}

          <button
            type="button"
            onClick={() => void handleRun()}
            disabled={!canRun}
            title={runDisabledTooltip}
            aria-label={isDirty ? t("agent.codeRunner.rerunBtn") : t("agent.codeRunner.runBtn")}
            data-testid="code-runner-run-btn"
            className="inline-flex h-7 items-center gap-1 rounded-sp-sm bg-sp-accent-fill px-2.5 text-xs font-semibold text-sp-accent-ink hover:opacity-90 disabled:opacity-50 disabled:cursor-not-allowed"
          >
            {isBusy ? <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" /> : <Play className="h-3 w-3 shrink-0" />}
            <span>{isDirty ? t("agent.codeRunner.rerunBtn") : t("agent.codeRunner.runBtn")}</span>
          </button>
        </div>
      </div>

      {modeNoticeText && (
        <div
          data-testid="code-runner-mode-notice"
          className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-sp-line bg-sp-surface-muted/80 px-2.5 py-1.5 text-xs text-sp-text-secondary"
        >
          <div className="flex min-w-0 flex-1 items-center gap-1.5">
            <Info className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" aria-hidden="true" />
            <span className="truncate">{modeNoticeText}</span>
          </div>
          {isReadonlyUnregistered && onRegisterScript && (
            <button
              type="button"
              disabled={isRegisteringScript || registerDisabled}
              title={registerDisabled && registerDisabledReason ? registerDisabledReason : undefined}
              onClick={() => {
                if (registerDisabled) return;
                void onRegisterScript();
              }}
              data-testid="code-runner-register-script-btn"
              className="inline-flex h-6 shrink-0 items-center gap-1 rounded-sp-sm border border-sp-accent/40 bg-sp-surface px-2 text-xs font-medium text-sp-accent hover:bg-sp-hover disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer"
            >
              {isRegisteringScript && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
              <span>
                {isRegisteringScript
                  ? t("agent.codeRunner.registeringScript")
                  : t("agent.codeRunner.registerAndEnableEditingBtn")}
              </span>
            </button>
          )}
          {isReadonlyUnregistered && registerDisabled && registerDisabledReason && (
            <p
              data-testid="code-runner-register-disabled-note"
              className="m-0 w-full break-words text-xs text-sp-warning-text"
            >
              {registerDisabledReason}
            </p>
          )}
          {registerScriptError && (
            <span
              data-testid="code-runner-register-error"
              className="w-full break-words text-xs text-sp-danger-text"
            >
              {t("agent.codeRunner.registerScriptFailed", { error: registerScriptError })}
            </span>
          )}
        </div>
      )}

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
                    <input type="checkbox" disabled={isReadonlyUnregistered} checked={Boolean(param.value)} onChange={(e) => handleParamChange(param, e.target.checked)} className="h-3.5 w-3.5 rounded border-sp-line" />
                  ) : (
                    <input
                      type={param.value_type === "number" || param.value_type === "integer" ? "number" : "text"}
                      disabled={isReadonlyUnregistered}
                      value={paramDrafts[param.key] !== undefined ? paramDrafts[param.key] : formatParamInputValue(param)}
                      min={param.min ?? undefined}
                      max={param.max ?? undefined}
                      onChange={(e) => handleParamChange(param, e.target.value)}
                      onBlur={() => setParamDrafts((prev) => {
                        if (!(param.key in prev)) return prev;
                        const next = { ...prev };
                        delete next[param.key];
                        return next;
                      })}
                      data-testid={`code-runner-param-${param.key}`}
                      className="h-6 w-20 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 font-mono text-xs text-sp-text outline-none focus:border-sp-accent disabled:opacity-60"
                    />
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
        <LiteCodeEditor
          ref={editorRef}
          value={code}
          onChange={setCode}
          language={language}
          readOnly={isBusy || isReadonlyUnregistered}
          diagnosticLines={diagnosticLines}
          onRunShortcut={canRun ? () => void handleRun() : undefined}
          viewMode={viewMode}
          diffHunks={diffHunks}
          ariaLabel={t("agent.codeRunner.editorAria", { file: artifact.script_rel_path })}
          emptyDiffText={t("agent.codeRunner.diffEmpty")}
        />
      </div>

      <div className="shrink-0 border-t border-sp-line bg-sp-surface-muted" data-testid="code-runner-log-drawer">
        <div className="flex items-center justify-between gap-2 px-2.5 py-1.5">
          <button type="button" onClick={() => setLogsOpen((v) => !v)} aria-expanded={logsOpen} data-testid="code-runner-log-toggle" className="inline-flex min-w-0 items-center gap-1.5 text-xs font-medium text-sp-text">
            {logsOpen ? <ChevronDown className="h-3.5 w-3.5 shrink-0" /> : <ChevronRight className="h-3.5 w-3.5 shrink-0" />}
            {runPhase === "succeeded" ? <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-sp-success-text" /> : hasErrorState ? <AlertCircle className="h-3.5 w-3.5 shrink-0 text-sp-danger-text" /> : isBusy ? <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-sp-accent" /> : <Terminal className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />}
            <span className="truncate">{t("agent.codeRunner.logsTitle")} · {statusLabel}</span>
            {(isBusy || displayElapsedMs > 0) && <span className="shrink-0 font-mono text-xs tabular-nums text-sp-text-muted" data-testid="code-runner-timer">{formatElapsed(displayElapsedMs)}</span>}
            {exitCode !== null && <span className="shrink-0 font-mono text-xs tabular-nums text-sp-text-muted">({t("agent.codeRunner.exitCode", { code: exitCode })})</span>}
          </button>

          <div className="flex shrink-0 items-center gap-1.5">
            {(stdoutText || stderrText || (hasErrorState && errorSummary)) && (
              <button type="button" onClick={async () => { try { const textToCopy = [stdoutText, stderrText].filter(Boolean).join("\n") || (errorSummary ?? ""); await navigator.clipboard?.writeText(textToCopy); setCopiedLogs(true); window.setTimeout(() => setCopiedLogs(false), 1500); } catch { /* ignore */ } }} aria-label={t("agent.codeRunner.copyLogsBtn")} className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text">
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

        {logsOpen && (() => {
          const formattedError = errorSummary ? formatErrorSummaryDisplay(errorSummary) : null;
          const showStderrBlock =
            Boolean(stderrText) &&
            !(hasErrorState && errorSummary && stderrText.trim() === errorSummary.trim());
          return (
            <div role={hasErrorState ? "alert" : undefined} data-testid="code-runner-log-body" className="max-h-44 overflow-auto border-t border-sp-divider bg-sp-surface px-3 py-2 font-mono text-xs leading-[18px]">
              {hasErrorState && (detectedErrorLine || formattedError) && (
                <div
                  data-testid="code-runner-error-summary"
                  title={errorSummary ?? undefined}
                  className="mb-1.5 flex items-start gap-2 rounded-sp-sm bg-sp-danger-bg/60 px-2 py-1 text-xs text-sp-danger-text"
                >
                  {detectedErrorLine ? (
                    <button type="button" onClick={() => editorRef.current?.focusLine(detectedErrorLine)} data-testid="code-runner-jump-line-btn" className="inline-flex shrink-0 items-center gap-1 rounded-sp-sm bg-sp-danger-bg px-2 py-0.5 text-xs font-semibold text-sp-danger-text hover:opacity-90">
                      {t("agent.codeRunner.jumpToLine", { line: detectedErrorLine })}
                    </button>
                  ) : (
                    <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-sp-danger-text" aria-hidden="true" />
                  )}
                  {formattedError && (
                    <div className="min-w-0 flex-1 break-words text-xs font-medium text-sp-danger-text">
                      <span>{formattedError.message}</span>
                      {formattedError.code && (
                        <span className="ml-1.5 inline-block font-mono text-xs font-normal opacity-75">
                          ({formattedError.code})
                        </span>
                      )}
                    </div>
                  )}
                </div>
              )}
              {stdoutText && <pre className="m-0 whitespace-pre-wrap text-sp-text-secondary">{stdoutText}</pre>}
              {showStderrBlock && <pre data-testid="code-runner-stderr-pre" className="m-0 whitespace-pre-wrap text-sp-danger-text">{stderrText}</pre>}
              {!stdoutText && !stderrText && !(hasErrorState && errorSummary) && <span className="text-xs text-sp-text-muted">{t("agent.codeRunner.logsEmpty")}</span>}
              {logsTruncated && <div className="mt-1 text-xs text-sp-warning-text">{t("agent.codeRunner.logsTruncated")}</div>}
            </div>
          );
        })()}
      </div>

      {runPhase === "succeeded" && lastArtifactEvent && (
        <div className="flex shrink-0 items-center justify-between gap-2 border-t border-sp-line bg-sp-success-bg/60 px-2.5 py-1.5 text-xs" data-testid="code-runner-artifact-strip">
          <div className="flex min-w-0 items-center gap-1.5 text-sp-success-text">
            <MapPin className="h-3.5 w-3.5 shrink-0" />
            <span className="truncate font-medium">
              {t("agent.codeRunner.artifactSummary", {
                files: (lastArtifactEvent.files ?? []).length,
                layers: displayedLayerCount,
              })}
            </span>
          </div>
          {onNavigateToMap && (
            <button type="button" onClick={() => onNavigateToMap(registeredLayerBounds ?? null)} data-testid="code-runner-goto-map-btn" className="inline-flex shrink-0 items-center gap-1 rounded-sp-sm border border-sp-success-text/30 bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-success-text hover:bg-sp-hover">
              <span>{t("agent.codeRunner.layerRefreshedGoMap")}</span>
              <ArrowRight className="h-3 w-3 shrink-0" />
            </button>
          )}
        </div>
      )}
    </section>
  );
}
