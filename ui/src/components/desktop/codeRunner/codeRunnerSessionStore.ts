import { useSyncExternalStore } from "react";
import {
  registerCodeRunnerTestResetHook,
  subscribeCodeRunnerArtifactUpdated,
  subscribeCodeRunnerLogChunk,
  subscribeCodeRunnerStatus,
} from "../../../lib/codeRunnerClient.ts";
import type {
  CodeRunnerArtifactUpdatedEvent,
  CodeRunnerReviewFinding,
  ExecutableScriptArtifact,
  ScriptParameterBinding,
} from "../../../shell/api/codeRunnerTypes.ts";

export type CodeRunnerPhase =
  | "idle" | "inspecting" | "running" | "succeeded" | "failed" | "cancelled" | "timed_out";

export interface ScriptRunSessionState {
  scopeKey: string; workspaceId: string; scriptId: string;
  code: string; savedCode: string; lastSucceededCode: string; lastSucceededVersion: number;
  currentVersion: number; parameters: ScriptParameterBinding[];
  runPhase: CodeRunnerPhase; activeRunId: string | null; runStartedAt: number | null;
  elapsedMs: number; exitCode: number | null; errorSummary: string | null; errorLine: number | null;
  findings: CodeRunnerReviewFinding[]; stdoutText: string; stderrText: string;
  logsTruncated: boolean; logsOpen: boolean; lastArtifactEvent: CodeRunnerArtifactUpdatedEvent | null;
  attemptSeq: number; pendingRunStart: boolean; finishedRunIds: string[]; previousRunIds: string[];
  lastSyncedInitialKey: string;
}

const sessions = new Map<string, ScriptRunSessionState>();
const listeners = new Set<() => void>();
const artifactListeners = new Set<(event: CodeRunnerArtifactUpdatedEvent) => void>();
let storeRevision = 0;
let globalUnsubscribers: Array<() => void> | null = null;
let cachedRunningIdsRev = -1;
let cachedRunningIds: Set<string> = new Set();

export const makeCodeRunnerScopeKey = (workspaceId: string, scriptId: string) => `${workspaceId}::${scriptId}`;

function emitChange(): void {
  storeRevision += 1;
  for (const listener of listeners) listener();
}

function acceptRunEvent(session: ScriptRunSessionState, runId: string, allowFinished = false): boolean {
  if (!runId || session.previousRunIds.includes(runId)) return false;
  if (session.activeRunId) return runId === session.activeRunId;
  if (allowFinished && session.finishedRunIds.includes(runId)) return true;
  return session.pendingRunStart;
}

function ensureGlobalSubscriptions(): void {
  if (globalUnsubscribers || typeof window === "undefined") return;
  const u1 = subscribeCodeRunnerLogChunk((ev) => {
    let changed = false;
    for (const [key, s] of sessions.entries()) {
      if (s.scriptId !== ev.script_id || !acceptRunEvent(s, ev.run_id)) continue;
      sessions.set(key, {
        ...s,
        stdoutText: ev.stream === "stderr" ? s.stdoutText : s.stdoutText + ev.text,
        stderrText: ev.stream === "stderr" ? s.stderrText + ev.text : s.stderrText,
        logsTruncated: s.logsTruncated || Boolean(ev.truncated),
      });
      changed = true;
    }
    if (changed) emitChange();
  });

  const u2 = subscribeCodeRunnerStatus((ev) => {
    let changed = false;
    for (const [key, s] of sessions.entries()) {
      if (s.scriptId !== ev.script_id || !acceptRunEvent(s, ev.run_id)) continue;
      const nextVersion = typeof ev.version === "number" && ev.version > 0 ? ev.version : s.currentVersion;
      let runPhase: CodeRunnerPhase = s.runPhase;
      let activeRunId = s.activeRunId;
      let logsOpen = s.logsOpen;
      let finishedRunIds = s.finishedRunIds;
      let lastSucceededCode = s.lastSucceededCode;
      let lastSucceededVersion = s.lastSucceededVersion;

      if (ev.status === "succeeded") {
        if (!finishedRunIds.includes(ev.run_id)) finishedRunIds = [...finishedRunIds, ev.run_id];
        runPhase = "succeeded"; activeRunId = null; logsOpen = false;
        lastSucceededCode = s.savedCode; lastSucceededVersion = nextVersion;
      } else if (ev.status === "failed" || ev.status === "cancelled" || ev.status === "timed_out") {
        if (!finishedRunIds.includes(ev.run_id)) finishedRunIds = [...finishedRunIds, ev.run_id];
        runPhase = ev.status; activeRunId = null; logsOpen = true;
      } else if (ev.status === "running") {
        runPhase = "running"; logsOpen = true;
      }

      sessions.set(key, {
        ...s,
        currentVersion: nextVersion,
        elapsedMs: typeof ev.duration_ms === "number" ? ev.duration_ms : s.elapsedMs,
        exitCode: typeof ev.exit_code === "number" ? ev.exit_code : s.exitCode,
        errorLine: ev.error_line ?? s.errorLine,
        errorSummary: ev.error_summary ?? s.errorSummary,
        runPhase, activeRunId, logsOpen, finishedRunIds, lastSucceededCode, lastSucceededVersion,
      });
      changed = true;
    }
    if (changed) emitChange();
  });

  const u3 = subscribeCodeRunnerArtifactUpdated((ev) => {
    let matched = false;
    for (const [key, s] of sessions.entries()) {
      if (s.scriptId !== ev.script_id || !acceptRunEvent(s, ev.run_id, true)) continue;
      sessions.set(key, { ...s, lastArtifactEvent: ev });
      matched = true;
    }
    if (matched) {
      emitChange();
      for (const cb of artifactListeners) cb(ev);
    }
  });

  globalUnsubscribers = [u1, u2, u3];
}

export function ensureScriptSession(
  workspaceId: string,
  artifact: ExecutableScriptArtifact,
  initialCode: string,
): ScriptRunSessionState {
  ensureGlobalSubscriptions();
  const scopeKey = makeCodeRunnerScopeKey(workspaceId, artifact.script_id);
  const initialKey = `${artifact.current_version}::${initialCode}`;
  const existing = sessions.get(scopeKey);
  if (existing) {
    if (
      existing.lastSyncedInitialKey !== initialKey &&
      existing.runPhase !== "running" &&
      existing.runPhase !== "inspecting" &&
      artifact.current_version > existing.currentVersion
    ) {
      const updated: ScriptRunSessionState = {
        ...existing,
        code: initialCode,
        savedCode: initialCode,
        currentVersion: artifact.current_version,
        parameters: artifact.parameters,
        lastSyncedInitialKey: initialKey,
      };
      sessions.set(scopeKey, updated);
      return updated;
    }
    return existing;
  }

  const created: ScriptRunSessionState = {
    scopeKey, workspaceId, scriptId: artifact.script_id,
    code: initialCode, savedCode: initialCode, lastSucceededCode: initialCode,
    lastSucceededVersion: artifact.current_version, currentVersion: artifact.current_version,
    parameters: artifact.parameters, runPhase: "idle", activeRunId: null, runStartedAt: null,
    elapsedMs: 0, exitCode: null, errorSummary: null, errorLine: null, findings: [],
    stdoutText: "", stderrText: "", logsTruncated: false, logsOpen: false, lastArtifactEvent: null,
    attemptSeq: 0, pendingRunStart: false, finishedRunIds: [], previousRunIds: [],
    lastSyncedInitialKey: initialKey,
  };
  sessions.set(scopeKey, created);
  return created;
}

export const getScriptSession = (workspaceId: string, scriptId: string) =>
  sessions.get(makeCodeRunnerScopeKey(workspaceId, scriptId));

export function updateScriptSession(
  workspaceId: string,
  scriptId: string,
  updater: (prev: ScriptRunSessionState) => ScriptRunSessionState,
): ScriptRunSessionState | undefined {
  const scopeKey = makeCodeRunnerScopeKey(workspaceId, scriptId);
  const prev = sessions.get(scopeKey);
  if (!prev) return undefined;
  const next = updater(prev);
  if (next === prev) return prev;
  sessions.set(scopeKey, next);
  emitChange();
  return next;
}

export function subscribeCodeRunnerSessionStore(listener: () => void): () => void {
  ensureGlobalSubscriptions();
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function subscribeGlobalCodeRunnerArtifactUpdated(
  listener: (event: CodeRunnerArtifactUpdatedEvent) => void,
): () => void {
  ensureGlobalSubscriptions();
  artifactListeners.add(listener);
  return () => { artifactListeners.delete(listener); };
}

export function useScriptRunSession(
  workspaceId: string,
  artifact: ExecutableScriptArtifact,
  initialCode: string,
): ScriptRunSessionState {
  const fallback = ensureScriptSession(workspaceId, artifact, initialCode);
  return useSyncExternalStore(
    subscribeCodeRunnerSessionStore,
    () => sessions.get(fallback.scopeKey) ?? fallback,
    () => sessions.get(fallback.scopeKey) ?? fallback,
  );
}

export function useActiveRunningScriptIds(): Set<string> {
  return useSyncExternalStore(
    subscribeCodeRunnerSessionStore,
    () => {
      if (cachedRunningIdsRev !== storeRevision) {
        const next = new Set<string>();
        for (const s of sessions.values()) {
          if (s.runPhase === "running" || s.runPhase === "inspecting") next.add(s.scriptId);
        }
        cachedRunningIds = next;
        cachedRunningIdsRev = storeRevision;
      }
      return cachedRunningIds;
    },
    () => cachedRunningIds,
  );
}

export function resetCodeRunnerSessionStoreForTest(): void {
  sessions.clear();
  artifactListeners.clear();
  if (globalUnsubscribers) {
    for (const unsub of globalUnsubscribers) unsub();
    globalUnsubscribers = null;
  }
  cachedRunningIds = new Set();
  cachedRunningIdsRev = -1;
  emitChange();
}

registerCodeRunnerTestResetHook(resetCodeRunnerSessionStoreForTest);
