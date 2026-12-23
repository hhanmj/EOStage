import { useSyncExternalStore } from "react";
import type { AgentLiveDeltaPayload } from "@/shell/api/agentBridgeTypes";

export interface LiveDeltaState {
  sessionId?: string | null;
  runId: string;
  stepIndex: number;
  thinkingStatus: "idle" | "thinking" | "done";
  thinkingText: string;
  startedAtMs: number | null;
  durationMs: number | null;
  assistantText: string;
}

export interface LiveDeltaStore {
  getSnapshot: () => LiveDeltaState | null;
  subscribe: (listener: () => void) => () => void;
  applyDelta: (
    payload: AgentLiveDeltaPayload,
    ensureStartedAt: (runId: string, candidate: number | null) => number
  ) => void;
  setImmediate: (
    updater:
      | LiveDeltaState
      | null
      | ((prev: LiveDeltaState | null) => LiveDeltaState | null)
  ) => void;
  flush: () => void;
  dispose: () => void;
}

type FrameHandle =
  | { kind: "raf"; id: number }
  | { kind: "timeout"; id: ReturnType<typeof setTimeout> };

function scheduleFrame(cb: () => void): FrameHandle {
  if (
    typeof window !== "undefined" &&
    typeof window.requestAnimationFrame === "function"
  ) {
    return { kind: "raf", id: window.requestAnimationFrame(() => cb()) };
  }
  return { kind: "timeout", id: setTimeout(cb, 16) };
}

function cancelFrame(handle: FrameHandle | null): void {
  if (!handle) return;
  if (
    handle.kind === "raf" &&
    typeof window !== "undefined" &&
    typeof window.cancelAnimationFrame === "function"
  ) {
    window.cancelAnimationFrame(handle.id);
    return;
  }
  if (handle.kind === "timeout") {
    clearTimeout(handle.id);
  }
}

export function reduceLiveDelta(
  prev: LiveDeltaState | null,
  payload: AgentLiveDeltaPayload,
  ensureStartedAt: (runId: string, candidate: number | null) => number
): LiveDeltaState {
  const payloadSessionId = payload.session_id ?? null;
  const sameStep =
    prev !== null &&
    (prev.sessionId ?? null) === payloadSessionId &&
    prev.runId === payload.run_id &&
    prev.stepIndex === payload.step_index;
  const base: LiveDeltaState = sameStep
    ? prev
    : {
        sessionId: payloadSessionId,
        runId: payload.run_id,
        stepIndex: payload.step_index,
        thinkingStatus: "idle",
        thinkingText: "",
        startedAtMs: payload.started_at_ms ?? Date.now(),
        durationMs: null,
        assistantText: "",
      };

  if (payload.kind === "thinking_start") {
    const started = ensureStartedAt(
      payload.run_id,
      payload.started_at_ms ?? base.startedAtMs
    );
    return {
      ...base,
      thinkingStatus: "thinking",
      startedAtMs: started,
    };
  }
  if (payload.kind === "thinking") {
    const started = ensureStartedAt(
      payload.run_id,
      payload.started_at_ms ?? base.startedAtMs
    );
    return {
      ...base,
      thinkingStatus: "thinking",
      thinkingText: base.thinkingText + (payload.delta || ""),
      startedAtMs: started,
    };
  }
  if (payload.kind === "thinking_end") {
    return {
      ...base,
      thinkingStatus: "done",
      durationMs: payload.duration_ms ?? base.durationMs,
    };
  }
  if (payload.kind === "text") {
    return {
      ...base,
      thinkingStatus:
        base.thinkingStatus === "thinking" ? "done" : base.thinkingStatus,
      assistantText: base.assistantText + (payload.delta || ""),
    };
  }
  return base;
}

/**
 * External store for high-frequency streaming deltas with requestAnimationFrame
 * (16ms) batch coalescing. Only active streaming leaf components subscribe via
 * `useSyncExternalStore`, preventing top-level workbench re-renders.
 */
export function createLiveDeltaStore(): LiveDeltaStore {
  let committed: LiveDeltaState | null = null;
  let pending: LiveDeltaState | null = null;
  let hasPending = false;
  let frameHandle: FrameHandle | null = null;
  const listeners = new Set<() => void>();

  const notify = () => {
    for (const listener of listeners) {
      listener();
    }
  };

  const commitPending = () => {
    frameHandle = null;
    if (!hasPending) return;
    hasPending = false;
    if (committed === pending) return;
    committed = pending;
    notify();
  };

  return {
    getSnapshot() {
      return committed;
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    applyDelta(payload, ensureStartedAt) {
      const current = hasPending ? pending : committed;
      const next = reduceLiveDelta(current, payload, ensureStartedAt);
      if (next === current) return;
      pending = next;
      hasPending = true;
      if (!frameHandle) {
        frameHandle = scheduleFrame(commitPending);
      }
    },
    setImmediate(updater) {
      if (frameHandle) {
        cancelFrame(frameHandle);
        frameHandle = null;
      }
      const current = hasPending ? pending : committed;
      const next =
        typeof updater === "function" ? updater(current) : updater;
      pending = next;
      hasPending = false;
      if (committed === next) return;
      committed = next;
      notify();
    },
    flush() {
      if (frameHandle) {
        cancelFrame(frameHandle);
        frameHandle = null;
      }
      commitPending();
    },
    dispose() {
      if (frameHandle) {
        cancelFrame(frameHandle);
        frameHandle = null;
      }
      hasPending = false;
    },
  };
}

export function useLiveDelta(store: LiveDeltaStore): LiveDeltaState | null {
  return useSyncExternalStore(
    store.subscribe,
    store.getSnapshot,
    store.getSnapshot
  );
}

export function hasLiveDeltaContent(
  delta: LiveDeltaState | null,
  activeRunId: string | null,
  activeSessionId?: string | null
): boolean {
  return Boolean(
    activeRunId &&
      delta &&
      delta.runId === activeRunId &&
      (!activeSessionId || !delta.sessionId || delta.sessionId === activeSessionId) &&
      (delta.thinkingStatus === "thinking" ||
        delta.thinkingText.trim().length > 0 ||
        delta.assistantText.trim().length > 0)
  );
}

export function extractLiveSummaryPreview(
  delta: LiveDeltaState | null,
  expectedRunId?: string | null,
  expectedSessionId?: string | null
): string | null {
  if (!delta || delta.thinkingText.trim().length === 0) return null;
  if (expectedRunId !== undefined && (!expectedRunId || delta.runId !== expectedRunId)) {
    return null;
  }
  if (
    expectedSessionId !== undefined &&
    delta.sessionId != null &&
    (!expectedSessionId || delta.sessionId !== expectedSessionId)
  ) {
    return null;
  }
  return (
    delta.thinkingText
      .trim()
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter(Boolean)
      .slice(-1)[0] ?? null
  );
}
