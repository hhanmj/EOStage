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

export const MAX_LOG_CHARS = 256 * 1024;
export const MAX_RUN_ID_HISTORY = 32;
export const MAX_SESSIONS = 64;

export interface ScriptRunSessionState {
  scopeKey: string; workspaceId: string; scriptId: string;
  code: string; savedCode: string; lastSucceededCode: string; lastSucceededVersion: number;
  currentVersion: number; parameters: ScriptParameterBinding[];
  runPhase: CodeRunnerPhase; activeRunId: string | null; runStartedAt: number | null;
  elapsedMs: number; exitCode: number | null; errorSummary: string | null; errorLine: number | null;
  findings: CodeRunnerReviewFinding[]; stdoutText: string; stderrText: string;
  logsTruncated: boolean; logsOpen: boolean; lastArtifactEvent: CodeRunnerArtifactUpdatedEvent | null;
  registeredLayerCount: number | null;
  registeredLayerBounds: [number, number, number, number] | null;
  attemptSeq: number; pendingRunStart: boolean; finishedRunIds: string[]; previousRunIds: string[];
  lastSyncedInitialKey: string;
}

const sessions = new Map<string, ScriptRunSessionState>();
const listeners = new Set<() => void>();
const artifactListeners = new Set<(event: CodeRunnerArtifactUpdatedEvent, workspaceId: string) => void>();
let storeRevision = 0;
let globalUnsubscribers: Array<() => void> | null = null;
const cachedRunningIdsByWorkspace = new Map<string, { rev: number; ids: Set<string> }>();

export const makeCodeRunnerScopeKey = (workspaceId: string, scriptId: string) => `${workspaceId}::${scriptId}`;

function capLogTail(text: string): { text: string; truncated: boolean } {
  if (text.length <= MAX_LOG_CHARS) return { text, truncated: false };
  return { text: text.slice(-MAX_LOG_CHARS), truncated: true };
}

function capRunIdHistory(ids: string[]): string[] {
  if (ids.length <= MAX_RUN_ID_HISTORY) return ids;
  return ids.slice(-MAX_RUN_ID_HISTORY);
}

function normalizeSessionBounds(session: ScriptRunSessionState): ScriptRunSessionState {
  const out = capLogTail(session.stdoutText);
  const err = capLogTail(session.stderrText);
  const finishedRunIds = capRunIdHistory(session.finishedRunIds);
  const previousRunIds = capRunIdHistory(session.previousRunIds);
  const logsTruncated = session.logsTruncated || out.truncated || err.truncated;
  if (
    out.text === session.stdoutText &&
    err.text === session.stderrText &&
    finishedRunIds === session.finishedRunIds &&
    previousRunIds === session.previousRunIds &&
    logsTruncated === session.logsTruncated
  ) {
    return session;
  }
  return {
    ...session,
    stdoutText: out.text,
    stderrText: err.text,
    logsTruncated,
    finishedRunIds,
    previousRunIds,
  };
}

function touchAndSetSession(scopeKey: string, session: ScriptRunSessionState): ScriptRunSessionState {
  const normalized = normalizeSessionBounds(session);
  if (sessions.has(scopeKey)) {
    sessions.delete(scopeKey);
  }
  sessions.set(scopeKey, normalized);
  evictIdleSessionsIfNeeded();
  return normalized;
}

function evictIdleSessionsIfNeeded(): void {
  if (sessions.size <= MAX_SESSIONS) return;
  for (const [key, s] of sessions.entries()) {
    if (sessions.size <= MAX_SESSIONS) break;
    if (s.runPhase === "running" || s.runPhase === "inspecting") continue;
    sessions.delete(key);
  }
}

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
    for (const [key, s] of Array.from(sessions.entries())) {
      if (s.scriptId !== ev.script_id || !acceptRunEvent(s, ev.run_id)) continue;
      touchAndSetSession(key, {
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
    for (const [key, s] of Array.from(sessions.entries())) {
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

      touchAndSetSession(key, {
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
    const matchedWorkspaces: string[] = [];
    for (const [key, s] of Array.from(sessions.entries())) {
      if (s.scriptId !== ev.script_id || !acceptRunEvent(s, ev.run_id, true)) continue;
      touchAndSetSession(key, {
        ...s,
        lastArtifactEvent: ev,
        registeredLayerCount: null,
        registeredLayerBounds: null,
      });
      matchedWorkspaces.push(s.workspaceId);
    }
    if (matchedWorkspaces.length > 0) {
      emitChange();
      for (const wsId of matchedWorkspaces) {
        for (const cb of artifactListeners) cb(ev, wsId);
      }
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
      return touchAndSetSession(scopeKey, {
        ...existing,
        code: initialCode,
        savedCode: initialCode,
        currentVersion: artifact.current_version,
        parameters: artifact.parameters,
        lastSyncedInitialKey: initialKey,
      });
    }
    // Touch for LRU ordering without mutating state reference
    sessions.delete(scopeKey);
    sessions.set(scopeKey, existing);
    return existing;
  }

  const created: ScriptRunSessionState = {
    scopeKey, workspaceId, scriptId: artifact.script_id,
    code: initialCode, savedCode: initialCode, lastSucceededCode: initialCode,
    lastSucceededVersion: artifact.current_version, currentVersion: artifact.current_version,
    parameters: artifact.parameters, runPhase: "idle", activeRunId: null, runStartedAt: null,
    elapsedMs: 0, exitCode: null, errorSummary: null, errorLine: null, findings: [],
    stdoutText: "", stderrText: "", logsTruncated: false, logsOpen: false, lastArtifactEvent: null,
    registeredLayerCount: null, registeredLayerBounds: null,
    attemptSeq: 0, pendingRunStart: false, finishedRunIds: [], previousRunIds: [],
    lastSyncedInitialKey: initialKey,
  };
  return touchAndSetSession(scopeKey, created);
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
  const stored = touchAndSetSession(scopeKey, next);
  emitChange();
  return stored;
}

export function emitCodeRunnerArtifactUpdated(
  workspaceId: string,
  event: CodeRunnerArtifactUpdatedEvent,
): void {
  ensureGlobalSubscriptions();
  const scopeKey = makeCodeRunnerScopeKey(workspaceId, event.script_id);
  const prev = sessions.get(scopeKey);
  if (prev) {
    touchAndSetSession(scopeKey, {
      ...prev,
      lastArtifactEvent: event,
      registeredLayerCount: null,
      registeredLayerBounds: null,
    });
    emitChange();
  }
  for (const cb of artifactListeners) cb(event, workspaceId);
}

export function setScriptRegisteredLayers(
  workspaceId: string,
  scriptId: string,
  count: number,
  bounds?: [number, number, number, number] | null,
): void {
  const scopeKey = makeCodeRunnerScopeKey(workspaceId, scriptId);
  const prev = sessions.get(scopeKey);
  if (!prev) return;
  const nextBounds = bounds ?? null;
  if (prev.registeredLayerCount === count && prev.registeredLayerBounds === nextBounds) return;
  touchAndSetSession(scopeKey, {
    ...prev,
    registeredLayerCount: count,
    registeredLayerBounds: nextBounds,
  });
  emitChange();
}

export function subscribeCodeRunnerSessionStore(listener: () => void): () => void {
  ensureGlobalSubscriptions();
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function subscribeGlobalCodeRunnerArtifactUpdated(
  listener: (event: CodeRunnerArtifactUpdatedEvent, workspaceId: string) => void,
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

function getRunningScriptIdsSnapshot(workspaceId?: string | null): Set<string> {
  const cacheKey = workspaceId ?? "__all__";
  const cached = cachedRunningIdsByWorkspace.get(cacheKey);
  if (cached && cached.rev === storeRevision) {
    return cached.ids;
  }
  const next = new Set<string>();
  for (const s of sessions.values()) {
    if (workspaceId && s.workspaceId !== workspaceId) continue;
    if (s.runPhase === "running" || s.runPhase === "inspecting") next.add(s.scriptId);
  }
  cachedRunningIdsByWorkspace.set(cacheKey, { rev: storeRevision, ids: next });
  return next;
}

export function useActiveRunningScriptIds(workspaceId?: string | null): Set<string> {
  return useSyncExternalStore(
    subscribeCodeRunnerSessionStore,
    () => getRunningScriptIdsSnapshot(workspaceId),
    () => getRunningScriptIdsSnapshot(workspaceId),
  );
}

export function getSessionCountForTest(): number {
  return sessions.size;
}

export function resetCodeRunnerSessionStoreForTest(): void {
  sessions.clear();
  artifactListeners.clear();
  if (globalUnsubscribers) {
    for (const unsub of globalUnsubscribers) unsub();
    globalUnsubscribers = null;
  }
  cachedRunningIdsByWorkspace.clear();
  emitChange();
}

registerCodeRunnerTestResetHook(resetCodeRunnerSessionStoreForTest);
