/**
 * threadStateLedger.ts
 * Single-reconciliation ledger for agent session thread state.
 *
 * Enforces five invariants across live streaming deltas, polling snapshots,
 * and cross-session navigation:
 * 1. Causal proof-to-drop: snapshots only remove existing live records when
 *    explicitly tombstoned or authoritatively fetched after the last live write.
 * 2. Metadata isolation: non-fetch metadata patches never replace message arrays.
 * 3. Abort-generation fence: stale snapshots from an earlier abort generation
 *    cannot revert terminal states written after cancellation.
 * 4. Navigation entry fence: cross-session or pre-navigation fetches cannot
 *    overwrite the currently active session thread.
 * 5. Self-healing retention (VanishGuard): legitimately un-dropped live records
 *    written within the protection window are restored in place with diagnostics.
 */

export type SnapshotApplication = "reconcile" | "block" | "cache-metadata";

export interface SessionLedgerMeta {
  session_id?: string;
  last_seq?: number;
  truncate_epoch?: number;
  server_snapshot_at_ms?: number;
  tombstoned_ids?: readonly string[];
  active_run_id?: string | null;
  abort_generation?: number;
}

export interface LedgerEntryMeta {
  sessionId: string;
  /** Monotonic fence timestamp recorded when navigating into this session (ms). */
  entryFenceMs: number;
  /** Last genuine fetch stamp already applied to avoid redundant reconciliation. */
  lastAppliedFetchStamp?: number;
}

export interface LedgerMessageRecord {
  id: string;
  sessionId: string;
  runId?: string;
  seq?: number;
  role: "user" | "assistant" | "system" | "tool";
  slotId?: string;
  /** Client optimistic placeholder ID echoed back by the server for exact claiming. */
  optimisticId?: string;
  fromNewChatPreview?: boolean;
  approvalDecision?: {
    action: "allow_once" | "allow_workspace" | "deny" | "deny_with_reason" | "expired_revalidated";
    reason?: string;
    decidedAtMs: number;
  };
  payload: unknown;
}

export interface SessionThreadState {
  sessionId: string;
  title?: string;
  isGenerating: boolean;
  lastSeq: number;
  truncateEpoch: number;
  abortGeneration: number;
  activeRunId: string | null;
  messages: LedgerMessageRecord[];
  /** Stamped strictly on genuine server fetch snapshots; never set on cache patches. */
  __fetchRequestedAt?: number;
}

export interface DecideSnapshotInput {
  isGenuineFetch: boolean;
  hasLiveState: boolean;
  isNewChatHandshake: boolean;
  sessionId: string;
  snapshotSessionId?: string | null;
  fetchRequestedAt?: number;
  entryMeta?: LedgerEntryMeta | null;
}

export interface ReconcileSnapshotOptions {
  requestedAt: number;
  entryFenceMs: number;
  ledgerMeta?: SessionLedgerMeta | null;
  nowMs?: number;
  /** Optional hook for structured diagnostics when VanishGuard restores records. */
  onVanishRecovered?: (info: VanishRecoveryReport) => void;
}

export interface ReconcileResult {
  thread: SessionThreadState;
  droppedIds: string[];
  recoveredIds: string[];
  blocked: boolean;
}

export interface VanishRecoveryReport {
  sessionId: string;
  recoveredIds: string[];
  atMs: number;
}

export const VANISH_GUARD_WINDOW_MS = 10 * 60 * 1000;
export const PENDING_REPLACEMENT_TTL_MS = 5 * 60 * 1000;
const OPTIMISTIC_ID_PREFIX = "optimistic-";

export function isOptimisticId(id: string): boolean {
  return id.startsWith(OPTIMISTIC_ID_PREFIX);
}

/**
 * Pure decision table governing whether an incoming snapshot may reconcile
 * messages, patch metadata only, or must be blocked.
 */
export function decideSnapshotApplication(
  prev: SessionThreadState | null | undefined,
  snapshot: SessionThreadState | null | undefined,
  requestedAt: number | undefined,
  entryFenceMs: number | undefined,
  options?: {
    isGenuineFetch?: boolean;
    isNewChatHandshake?: boolean;
    lastAppliedFetchStamp?: number;
  }
): SnapshotApplication {
  const isGenuineFetch =
    options?.isGenuineFetch ??
    (typeof snapshot?.__fetchRequestedAt === "number" &&
      Number.isFinite(snapshot.__fetchRequestedAt));
  const hasLiveState = Boolean(prev && prev.messages.length > 0);
  const isNewChatHandshake = Boolean(options?.isNewChatHandshake);

  if (prev && snapshot && prev.sessionId !== snapshot.sessionId) {
    return "block";
  }

  if (isGenuineFetch) {
    const effectiveStamp =
      typeof requestedAt === "number" && Number.isFinite(requestedAt)
        ? requestedAt
        : snapshot?.__fetchRequestedAt;
    if (
      typeof effectiveStamp === "number" &&
      typeof entryFenceMs === "number" &&
      effectiveStamp <= entryFenceMs
    ) {
      return "block";
    }
    if (
      typeof effectiveStamp === "number" &&
      typeof options?.lastAppliedFetchStamp === "number" &&
      effectiveStamp <= options.lastAppliedFetchStamp
    ) {
      return "cache-metadata";
    }
    return "reconcile";
  }

  if (!hasLiveState && !isNewChatHandshake) {
    return "block";
  }

  return "cache-metadata";
}

/**
 * Apply metadata-only patches without mutating the active message list.
 */
export function applyCacheMetadata(
  prev: SessionThreadState,
  patch: Partial<
    Pick<
      SessionThreadState,
      "title" | "isGenerating" | "activeRunId" | "lastSeq" | "truncateEpoch" | "abortGeneration"
    >
  >
): SessionThreadState {
  const nextAbortGen =
    typeof patch.abortGeneration === "number"
      ? Math.max(prev.abortGeneration, patch.abortGeneration)
      : prev.abortGeneration;
  return {
    ...prev,
    ...(patch.title !== undefined ? { title: patch.title } : {}),
    ...(patch.isGenerating !== undefined ? { isGenerating: patch.isGenerating } : {}),
    ...(patch.activeRunId !== undefined ? { activeRunId: patch.activeRunId } : {}),
    ...(patch.lastSeq !== undefined ? { lastSeq: Math.max(prev.lastSeq, patch.lastSeq) } : {}),
    ...(patch.truncateEpoch !== undefined
      ? { truncateEpoch: Math.max(prev.truncateEpoch, patch.truncateEpoch) }
      : {}),
    abortGeneration: nextAbortGen,
    messages: prev.messages,
  };
}

/**
 * Merge a held live message back into the target list near its previous neighbor
 * so user prompts or live streaming replies never drift below later turns.
 */
export function mergeHeldMessage(
  nextMessages: LedgerMessageRecord[],
  held: LedgerMessageRecord,
  prevMessages: readonly LedgerMessageRecord[]
): LedgerMessageRecord[] {
  if (nextMessages.some((m) => m.id === held.id)) {
    return nextMessages;
  }
  const prevIdx = prevMessages.findIndex((m) => m.id === held.id);
  if (prevIdx <= 0) {
    return [held, ...nextMessages];
  }
  for (let i = prevIdx - 1; i >= 0; i -= 1) {
    const anchorId = prevMessages[i].id;
    const anchorIdx = nextMessages.findIndex((m) => m.id === anchorId);
    if (anchorIdx >= 0) {
      const out = [...nextMessages];
      out.splice(anchorIdx + 1, 0, held);
      return out;
    }
  }
  return [...nextMessages, held];
}

export class ThreadStateLedger {
  private liveWriteAtMs = new Map<string, number>();
  private tombstones = new Set<string>();
  private pathDroppedAtMs = new Map<string, number>();
  private pendingReplacements = new Map<string, number>();
  private consumedHandshakeSessions = new Set<string>();
  private entryFenceBySession = new Map<string, number>();
  private lastAppliedFetchBySession = new Map<string, number>();
  private abortGenerationBySession = new Map<string, number>();

  private clock: () => number;

  constructor(clock: () => number = () => Date.now()) {
    this.clock = clock;
  }

  /** Record a live write timestamp for a message or event ID. */
  markLiveWrite(id: string, atMs?: number): void {
    const trimmed = id.trim();
    if (!trimmed) return;
    const stamp = typeof atMs === "number" && Number.isFinite(atMs) ? atMs : this.clock();
    const prev = this.liveWriteAtMs.get(trimmed) ?? -Infinity;
    if (stamp >= prev) {
      this.liveWriteAtMs.set(trimmed, stamp);
    }
  }

  getLiveWriteTime(id: string): number {
    return this.liveWriteAtMs.get(id) ?? 0;
  }

  /** Mark an ID as explicitly deleted/reverted so snapshots never resurrect it. */
  addTombstone(id: string): void {
    const trimmed = id.trim();
    if (!trimmed) return;
    this.tombstones.add(trimmed);
    this.pendingReplacements.delete(trimmed);
  }

  addTombstones(ids: readonly string[] | undefined): void {
    if (!ids) return;
    for (const id of ids) {
      this.addTombstone(id);
    }
  }

  isTombstoned(id: string): boolean {
    return this.tombstones.has(id);
  }

  /** Mark an ID as intentionally being replaced (e.g., retry or rewrite, TTL 5 min). */
  markPendingReplacement(id: string, atMs?: number): void {
    const trimmed = id.trim();
    if (!trimmed) return;
    const stamp = typeof atMs === "number" && Number.isFinite(atMs) ? atMs : this.clock();
    this.pendingReplacements.set(trimmed, stamp);
  }

  clearPendingReplacement(id: string): void {
    this.pendingReplacements.delete(id.trim());
  }

  isPendingReplacement(id: string, nowMs?: number): boolean {
    const recorded = this.pendingReplacements.get(id);
    if (recorded === undefined) return false;
    const now = typeof nowMs === "number" ? nowMs : this.clock();
    if (now - recorded > PENDING_REPLACEMENT_TTL_MS) {
      this.pendingReplacements.delete(id);
      return false;
    }
    return true;
  }

  isPathDropped(id: string): boolean {
    return this.pathDroppedAtMs.has(id);
  }

  /** Advance the navigation entry fence when switching into a session. */
  recordSessionEntry(sessionId: string, fenceMs?: number): number {
    const now = typeof fenceMs === "number" && Number.isFinite(fenceMs) ? fenceMs : this.clock();
    const prev = this.entryFenceBySession.get(sessionId) ?? 0;
    const next = Math.max(prev, now);
    this.entryFenceBySession.set(sessionId, next);
    return next;
  }

  getSessionEntryFence(sessionId: string): number {
    return this.entryFenceBySession.get(sessionId) ?? 0;
  }

  getLastAppliedFetchStamp(sessionId: string): number | undefined {
    return this.lastAppliedFetchBySession.get(sessionId);
  }

  /**
   * One-shot handshake exemption for newly created sessions so initial preview
   * state can render once before the first genuine backend fetch settles.
   */
  claimNewChatHandshake(sessionId: string): boolean {
    if (!sessionId || this.consumedHandshakeSessions.has(sessionId)) {
      return false;
    }
    this.consumedHandshakeSessions.add(sessionId);
    return true;
  }

  releaseNewChatHandshake(sessionId: string): void {
    if (!sessionId) return;
    this.consumedHandshakeSessions.add(sessionId);
  }

  /** Bump the local abort generation for a session when cancellation is triggered. */
  bumpAbortGeneration(sessionId: string, serverGeneration?: number): number {
    const current = this.abortGenerationBySession.get(sessionId) ?? 0;
    const next =
      typeof serverGeneration === "number" && Number.isFinite(serverGeneration)
        ? Math.max(current, serverGeneration)
        : current + 1;
    this.abortGenerationBySession.set(sessionId, next);
    return next;
  }

  getAbortGeneration(sessionId: string): number {
    return this.abortGenerationBySession.get(sessionId) ?? 0;
  }

  /** Reset transient per-session markers without dropping persistent tombstones. */
  resetSessionFence(sessionId: string, entryFenceMs?: number): void {
    this.recordSessionEntry(sessionId, entryFenceMs);
    this.lastAppliedFetchBySession.delete(sessionId);
  }

  /**
   * Expose pure decision delegating to `decideSnapshotApplication`.
   */
  decideSnapshotApplication(
    prev: SessionThreadState | null | undefined,
    snapshot: SessionThreadState | null | undefined,
    requestedAt: number | undefined,
    entryFenceMs: number | undefined,
    options?: { isGenuineFetch?: boolean; isNewChatHandshake?: boolean }
  ): SnapshotApplication {
    const targetSessionId = snapshot?.sessionId ?? prev?.sessionId ?? "";
    return decideSnapshotApplication(prev, snapshot, requestedAt, entryFenceMs, {
      ...options,
      lastAppliedFetchStamp: targetSessionId
        ? this.lastAppliedFetchBySession.get(targetSessionId)
        : undefined,
    });
  }

  /**
   * Reconcile an incoming authoritative snapshot against the live thread state.
   * Respects optional `SessionLedgerMeta` fields while degrading cleanly when absent.
   */
  reconcileSnapshot(
    prev: SessionThreadState | null,
    snapshot: SessionThreadState,
    options: ReconcileSnapshotOptions
  ): ReconcileResult {
    const now = typeof options.nowMs === "number" ? options.nowMs : this.clock();
    const meta = options.ledgerMeta ?? null;

    if (meta?.tombstoned_ids?.length) {
      this.addTombstones(meta.tombstoned_ids);
    }

    const effectiveRequestedAt =
      typeof meta?.server_snapshot_at_ms === "number" && Number.isFinite(meta.server_snapshot_at_ms)
        ? Math.max(options.requestedAt, meta.server_snapshot_at_ms)
        : options.requestedAt;

    // Cross-session stale response guard.
    if (prev && prev.sessionId !== snapshot.sessionId) {
      if (effectiveRequestedAt <= options.entryFenceMs) {
        return { thread: prev, droppedIds: [], recoveredIds: [], blocked: true };
      }
      // Genuine navigation into a different session: accept snapshot minus tombstones.
      const filtered = snapshot.messages.filter((m) => !this.isTombstoned(m.id));
      for (const m of filtered) {
        this.markLiveWrite(m.id, effectiveRequestedAt);
      }
      this.lastAppliedFetchBySession.set(snapshot.sessionId, effectiveRequestedAt);
      if (typeof meta?.abort_generation === "number") {
        this.bumpAbortGeneration(snapshot.sessionId, meta.abort_generation);
      }
      return {
        thread: {
          ...snapshot,
          abortGeneration: Math.max(
            snapshot.abortGeneration ?? 0,
            this.getAbortGeneration(snapshot.sessionId)
          ),
          messages: filtered,
          __fetchRequestedAt: effectiveRequestedAt,
        },
        droppedIds: [],
        recoveredIds: [],
        blocked: false,
      };
    }

    // Same-session entry fence check.
    if (prev && effectiveRequestedAt <= options.entryFenceMs) {
      return { thread: prev, droppedIds: [], recoveredIds: [], blocked: true };
    }

    // Abort-generation fence: block stale snapshots carrying an older abort generation.
    const knownAbortGen = Math.max(
      prev?.abortGeneration ?? 0,
      this.getAbortGeneration(snapshot.sessionId)
    );
    const snapAbortGen =
      typeof meta?.abort_generation === "number"
        ? meta.abort_generation
        : (snapshot.abortGeneration ?? 0);
    if (prev && snapAbortGen < knownAbortGen) {
      return { thread: prev, droppedIds: [], recoveredIds: [], blocked: true };
    }
    if (snapAbortGen > knownAbortGen) {
      this.abortGenerationBySession.set(snapshot.sessionId, snapAbortGen);
    }

    // First load for this session.
    if (!prev) {
      const filtered = snapshot.messages.filter((m) => !this.isTombstoned(m.id));
      for (const m of filtered) {
        this.markLiveWrite(m.id, effectiveRequestedAt);
      }
      if (filtered.some((m) => !isOptimisticId(m.id))) {
        this.releaseNewChatHandshake(snapshot.sessionId);
      }
      this.lastAppliedFetchBySession.set(snapshot.sessionId, effectiveRequestedAt);
      return {
        thread: {
          ...snapshot,
          abortGeneration: Math.max(knownAbortGen, snapAbortGen),
          messages: filtered,
          __fetchRequestedAt: effectiveRequestedAt,
        },
        droppedIds: [],
        recoveredIds: [],
        blocked: false,
      };
    }

    const prevById = new Map<string, LedgerMessageRecord>();
    for (const msg of prev.messages) {
      prevById.set(msg.id, msg);
    }

    const effectiveSnapLastSeq =
      typeof meta?.last_seq === "number" && Number.isFinite(meta.last_seq)
        ? Math.max(snapshot.lastSeq, meta.last_seq)
        : snapshot.lastSeq;
    const effectiveTruncateEpoch =
      typeof meta?.truncate_epoch === "number" && Number.isFinite(meta.truncate_epoch)
        ? Math.max(snapshot.truncateEpoch, meta.truncate_epoch)
        : snapshot.truncateEpoch;

    const claimedOptimisticIds = new Set<string>();
    const claimedSlotsByRole = new Map<string, LedgerMessageRecord>();
    const nextMessages: LedgerMessageRecord[] = [];
    const seenIds = new Set<string>();

    for (const snapMsg of snapshot.messages) {
      if (this.isTombstoned(snapMsg.id) || seenIds.has(snapMsg.id)) {
        continue;
      }
      seenIds.add(snapMsg.id);
      if (snapMsg.optimisticId) {
        claimedOptimisticIds.add(snapMsg.optimisticId);
      }
      if (snapMsg.slotId) {
        claimedSlotsByRole.set(`${snapMsg.role}::${snapMsg.slotId}`, snapMsg);
      }

      const liveCopy = prevById.get(snapMsg.id);
      if (liveCopy) {
        const liveTime = this.getLiveWriteTime(liveCopy.id);
        const liveSeqNewer =
          typeof liveCopy.seq === "number" && liveCopy.seq > effectiveSnapLastSeq;
        if (liveTime > effectiveRequestedAt || liveSeqNewer) {
          nextMessages.push(liveCopy);
          continue;
        }
        nextMessages.push({
          ...snapMsg,
          ...(liveCopy.slotId && !snapMsg.slotId ? { slotId: liveCopy.slotId } : {}),
          ...(liveCopy.approvalDecision && !snapMsg.approvalDecision
            ? { approvalDecision: liveCopy.approvalDecision }
            : {}),
        });
      } else {
        nextMessages.push(snapMsg);
        this.markLiveWrite(snapMsg.id, effectiveRequestedAt);
      }
    }

    const droppedIds: string[] = [];
    let merged = nextMessages;

    for (const liveMsg of prev.messages) {
      if (seenIds.has(liveMsg.id)) continue;

      if (this.isTombstoned(liveMsg.id)) {
        droppedIds.push(liveMsg.id);
        continue;
      }

      if (isOptimisticId(liveMsg.id)) {
        const claimedById = claimedOptimisticIds.has(liveMsg.id);
        const claimedBySlot =
          Boolean(liveMsg.slotId) &&
          claimedSlotsByRole.has(`${liveMsg.role}::${liveMsg.slotId}`);
        if (claimedById || claimedBySlot) {
          droppedIds.push(liveMsg.id);
        } else {
          merged = mergeHeldMessage(merged, liveMsg, prev.messages);
        }
        continue;
      }

      const liveTime = this.getLiveWriteTime(liveMsg.id);
      const liveSeqNewer =
        typeof liveMsg.seq === "number" && liveMsg.seq > effectiveSnapLastSeq;
      if (liveTime > effectiveRequestedAt || liveSeqNewer) {
        merged = mergeHeldMessage(merged, liveMsg, prev.messages);
        continue;
      }

      // Server had an authoritative opportunity after the live write and omitted this ID.
      this.pathDroppedAtMs.set(liveMsg.id, now);
      droppedIds.push(liveMsg.id);
    }

    if (merged.some((m) => !isOptimisticId(m.id))) {
      this.releaseNewChatHandshake(snapshot.sessionId);
    }

    this.lastAppliedFetchBySession.set(snapshot.sessionId, effectiveRequestedAt);

    const candidate: SessionThreadState = {
      ...prev,
      ...snapshot,
      lastSeq: Math.max(prev.lastSeq, effectiveSnapLastSeq),
      truncateEpoch: Math.max(prev.truncateEpoch, effectiveTruncateEpoch),
      abortGeneration: Math.max(knownAbortGen, snapAbortGen),
      messages: merged,
      __fetchRequestedAt: effectiveRequestedAt,
    };

    const committed = this.commitThreadTransition(prev, candidate, {
      nowMs: now,
      onVanishRecovered: options.onVanishRecovered,
    });

    return {
      thread: committed.thread,
      droppedIds,
      recoveredIds: committed.recoveredIds,
      blocked: false,
    };
  }

  /**
   * Detect records written within the protection window that disappeared
   * without a tombstone, authoritative path drop, pending replacement, or slot swap.
   */
  findIllegitimatelyLostMessages(
    prev: SessionThreadState,
    next: SessionThreadState,
    nowMs?: number
  ): LedgerMessageRecord[] {
    if (prev.sessionId !== next.sessionId) return [];
    const now = typeof nowMs === "number" ? nowMs : this.clock();
    const nextIds = new Set(next.messages.map((m) => m.id));
    const nextSlots = new Set(
      next.messages
        .filter((m) => Boolean(m.slotId))
        .map((m) => `${m.role}::${m.slotId}`)
    );
    const nextClaimedOptimistic = new Set(
      next.messages.map((m) => m.optimisticId).filter((v): v is string => Boolean(v))
    );

    const lost: LedgerMessageRecord[] = [];
    for (const msg of prev.messages) {
      if (nextIds.has(msg.id)) continue;
      if (isOptimisticId(msg.id)) continue;
      if (this.isTombstoned(msg.id)) continue;
      if (this.isPathDropped(msg.id)) continue;
      if (this.isPendingReplacement(msg.id, now)) continue;
      if (nextClaimedOptimistic.has(msg.id)) continue;
      if (msg.slotId && nextSlots.has(`${msg.role}::${msg.slotId}`)) continue;

      const writeTime = this.getLiveWriteTime(msg.id);
      if (writeTime > 0 && now - writeTime <= VANISH_GUARD_WINDOW_MS) {
        lost.push(msg);
      }
    }
    return lost;
  }

  /**
   * Restore lost records into their original relative ordering.
   */
  restoreLostMessages(
    prev: SessionThreadState,
    next: SessionThreadState,
    lost: readonly LedgerMessageRecord[]
  ): SessionThreadState {
    if (lost.length === 0) return next;
    let restored = next.messages;
    for (const msg of lost) {
      restored = mergeHeldMessage(restored, msg, prev.messages);
    }
    return {
      ...next,
      messages: restored,
    };
  }

  /**
   * Guard every state transition through VanishGuard.
   */
  commitThreadTransition(
    prev: SessionThreadState | null,
    next: SessionThreadState,
    options?: {
      nowMs?: number;
      onVanishRecovered?: (report: VanishRecoveryReport) => void;
    }
  ): { thread: SessionThreadState; recoveredIds: string[] } {
    if (!prev || prev.sessionId !== next.sessionId) {
      return { thread: next, recoveredIds: [] };
    }
    const now = typeof options?.nowMs === "number" ? options.nowMs : this.clock();
    const lost = this.findIllegitimatelyLostMessages(prev, next, now);
    if (lost.length === 0) {
      return { thread: next, recoveredIds: [] };
    }
    const recoveredIds = lost.map((m) => m.id);
    const healed = this.restoreLostMessages(prev, next, lost);
    const report: VanishRecoveryReport = {
      sessionId: next.sessionId,
      recoveredIds,
      atMs: now,
    };
    if (options?.onVanishRecovered) {
      options.onVanishRecovered(report);
    } else if (typeof console !== "undefined" && typeof console.error === "function") {
      console.error("[EOStage:VanishGuard] Restored unexpectedly dropped records", report);
    }
    return { thread: healed, recoveredIds };
  }
}

/**
 * Helper to derive a stable record key for raw AgentStreamEvent objects so the
 * ledger can reconcile polling pages against existing in-memory events even when
 * optional `SessionLedgerMeta` fields are absent.
 */
export function streamEventLedgerKey(event: {
  seq?: number;
  kind?: string;
  payload?: unknown;
}): string {
  const payload =
    event.payload && typeof event.payload === "object"
      ? (event.payload as Record<string, unknown>)
      : null;
  if (typeof payload?.id === "string" && payload.id.trim()) {
    return payload.id.trim();
  }
  if (typeof event.seq === "number" && Number.isFinite(event.seq)) {
    return `seq:${event.seq}`;
  }
  return `${event.kind ?? "event"}:${String(payload?.run_id ?? "")}`;
}

/**
 * Reconcile raw stream poll event arrays through a `ThreadStateLedger` instance.
 * Preserves existing live events on stale polls while respecting optional
 * `SessionLedgerMeta` (server timestamp, abort generation, tombstones).
 */
export function reconcileStreamEventsWithLedger(
  ledger: ThreadStateLedger,
  sessionId: string,
  prevEvents: ReadonlyArray<{ seq: number; kind: string; payload?: unknown }>,
  incomingEvents: ReadonlyArray<{ seq: number; kind: string; payload?: unknown }>,
  options: {
    requestedAt: number;
    entryFenceMs: number;
    mode: "full" | "incremental";
    ledgerMeta?: SessionLedgerMeta | null;
    nowMs?: number;
    onVanishRecovered?: (report: VanishRecoveryReport) => void;
  }
): {
  events: Array<{ seq: number; kind: string; payload?: unknown }>;
  blocked: boolean;
  recoveredIds: string[];
} {
  const meta = options.ledgerMeta ?? null;
  if (meta?.tombstoned_ids?.length) {
    ledger.addTombstones(meta.tombstoned_ids);
  }

  const effectiveRequestedAt =
    typeof meta?.server_snapshot_at_ms === "number" && Number.isFinite(meta.server_snapshot_at_ms)
      ? Math.max(options.requestedAt, meta.server_snapshot_at_ms)
      : options.requestedAt;

  if (effectiveRequestedAt <= options.entryFenceMs) {
    return {
      events: [...prevEvents],
      blocked: true,
      recoveredIds: [],
    };
  }

  if (
    typeof meta?.abort_generation === "number" &&
    meta.abort_generation < ledger.getAbortGeneration(sessionId)
  ) {
    return {
      events: [...prevEvents],
      blocked: true,
      recoveredIds: [],
    };
  }
  if (typeof meta?.abort_generation === "number") {
    ledger.bumpAbortGeneration(sessionId, meta.abort_generation);
  }

  const toRecord = (
    ev: { seq: number; kind: string; payload?: unknown },
    idx: number
  ): LedgerMessageRecord => {
    const payload =
      ev.payload && typeof ev.payload === "object"
        ? (ev.payload as Record<string, unknown>)
        : {};
    const role: LedgerMessageRecord["role"] =
      ev.kind === "message" && payload.role === "user"
        ? "user"
        : ev.kind === "message" && payload.role === "assistant"
          ? "assistant"
          : ev.kind === "tool_round"
            ? "tool"
            : "system";
    return {
      id: streamEventLedgerKey(ev) || `idx:${idx}`,
      sessionId,
      runId: typeof payload.run_id === "string" ? payload.run_id : undefined,
      seq: typeof ev.seq === "number" ? ev.seq : undefined,
      role,
      optimisticId:
        typeof payload.optimistic_id === "string" ? payload.optimistic_id : undefined,
      payload: ev,
    };
  };

  if (options.mode === "incremental") {
    const filteredPrev = prevEvents.filter((e) => !ledger.isTombstoned(streamEventLedgerKey(e)));
    const removedAny = filteredPrev.length !== prevEvents.length;
    const seen = new Set(filteredPrev.map((e) => streamEventLedgerKey(e)));
    let addedAny = false;
    const next = removedAny ? filteredPrev : [...prevEvents];
    for (const ev of incomingEvents) {
      const key = streamEventLedgerKey(ev);
      if (ledger.isTombstoned(key) || seen.has(key)) continue;
      seen.add(key);
      next.push(ev);
      addedAny = true;
      ledger.markLiveWrite(key, options.nowMs ?? effectiveRequestedAt);
    }
    return {
      events: removedAny || addedAny ? next : (prevEvents as Array<{ seq: number; kind: string; payload?: unknown }>),
      blocked: false,
      recoveredIds: [],
    };
  }

  const prevLastSeq = prevEvents.reduce(
    (acc, e) => (typeof e.seq === "number" && e.seq > acc ? e.seq : acc),
    0
  );
  const nextLastSeq = incomingEvents.reduce(
    (acc, e) => (typeof e.seq === "number" && e.seq > acc ? e.seq : acc),
    0
  );

  const prevState: SessionThreadState = {
    sessionId,
    isGenerating: false,
    lastSeq: prevLastSeq,
    truncateEpoch: 0,
    abortGeneration: ledger.getAbortGeneration(sessionId),
    activeRunId: null,
    messages: prevEvents.map(toRecord),
  };
  const snapState: SessionThreadState = {
    sessionId,
    isGenerating: false,
    lastSeq: Math.max(nextLastSeq, meta?.last_seq ?? 0),
    truncateEpoch: meta?.truncate_epoch ?? 0,
    abortGeneration: meta?.abort_generation ?? ledger.getAbortGeneration(sessionId),
    activeRunId: meta?.active_run_id ?? null,
    messages: incomingEvents.map(toRecord),
    __fetchRequestedAt: effectiveRequestedAt,
  };

  const result = ledger.reconcileSnapshot(prevEvents.length > 0 ? prevState : null, snapState, {
    requestedAt: effectiveRequestedAt,
    entryFenceMs: options.entryFenceMs,
    ledgerMeta: meta,
    nowMs: options.nowMs,
    onVanishRecovered: options.onVanishRecovered,
  });

  if (result.blocked) {
    return { events: [...prevEvents], blocked: true, recoveredIds: [] };
  }

  return {
    events: result.thread.messages.map(
      (m) => m.payload as { seq: number; kind: string; payload?: unknown }
    ),
    blocked: false,
    recoveredIds: result.recoveredIds,
  };
}
