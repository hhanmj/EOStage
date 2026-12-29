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
 *
 * All per-record state (`liveWriteAtMs`, `tombstones`, `pathDroppedAtMs`,
 * `pendingReplacements`) is strictly partitioned per `sessionId` so `seq:N`
 * values never collide across sessions, with LRU eviction for inactive sessions.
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
  execution_track?: "native_harness" | "acp_local";
  acp_adapter_id?: string;
}

export interface LedgerEntryMeta {
  sessionId: string;
  /** Monotonic fence value recorded when navigating into this session. */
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
  /** Explicit authoritative reset (e.g. user-initiated revert/clear) bypasses VanishGuard. */
  isAuthoritativeReset?: boolean;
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
export const MAX_INACTIVE_SESSION_BUCKETS = 32;
const OPTIMISTIC_ID_PREFIX = "optimistic-";
const DEFAULT_BUCKET_SESSION = "__default__";

interface SessionLedgerBucket {
  liveWriteAtMs: Map<string, number>;
  tombstones: Set<string>;
  pathDroppedAtMs: Map<string, number>;
  pendingReplacements: Map<string, number>;
  lastTouchedSeq: number;
}

function createEmptyBucket(touchSeq: number): SessionLedgerBucket {
  return {
    liveWriteAtMs: new Map<string, number>(),
    tombstones: new Set<string>(),
    pathDroppedAtMs: new Map<string, number>(),
    pendingReplacements: new Map<string, number>(),
    lastTouchedSeq: touchSeq,
  };
}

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
  private buckets = new Map<string, SessionLedgerBucket>();
  private consumedHandshakeSessions = new Set<string>();
  private entryFenceBySession = new Map<string, number>();
  private lastAppliedFetchBySession = new Map<string, number>();
  private abortGenerationBySession = new Map<string, number>();
  private activeSessionId: string | null = null;
  private touchSeq = 0;
  private monotonicFenceSeq = 0;
  private maxInactiveBuckets: number;
  private clock: () => number;

  constructor(
    clock: () => number = () => Date.now(),
    options?: { maxInactiveBuckets?: number }
  ) {
    this.clock = clock;
    this.maxInactiveBuckets =
      typeof options?.maxInactiveBuckets === "number" && options.maxInactiveBuckets >= 0
        ? Math.floor(options.maxInactiveBuckets)
        : MAX_INACTIVE_SESSION_BUCKETS;
  }

  private resolveSessionId(sessionId?: string): string {
    const trimmed = sessionId?.trim();
    return trimmed && trimmed.length > 0 ? trimmed : DEFAULT_BUCKET_SESSION;
  }

  private getBucket(sessionId?: string, create = false): SessionLedgerBucket | undefined {
    const sid = this.resolveSessionId(sessionId);
    const existing = this.buckets.get(sid);
    if (existing) {
      existing.lastTouchedSeq = ++this.touchSeq;
      return existing;
    }
    if (!create) return undefined;
    const created = createEmptyBucket(++this.touchSeq);
    this.buckets.set(sid, created);
    this.pruneInactiveBuckets();
    return created;
  }

  private pruneInactiveBuckets(): void {
    if (this.buckets.size <= this.maxInactiveBuckets + (this.activeSessionId ? 1 : 0)) {
      return;
    }
    const candidates: Array<{ sid: string; lastTouchedSeq: number }> = [];
    for (const [sid, bucket] of this.buckets.entries()) {
      if (sid === this.activeSessionId) continue;
      candidates.push({ sid, lastTouchedSeq: bucket.lastTouchedSeq });
    }
    if (candidates.length <= this.maxInactiveBuckets) return;
    candidates.sort((a, b) => a.lastTouchedSeq - b.lastTouchedSeq);
    const toRemove = candidates.length - this.maxInactiveBuckets;
    for (let i = 0; i < toRemove; i += 1) {
      this.evictSession(candidates[i].sid);
    }
  }

  /** Number of currently retained session buckets (useful for tests/diagnostics). */
  getSessionBucketCount(): number {
    return this.buckets.size;
  }

  /** Explicitly remove all ledger state for a deleted/closed session. */
  evictSession(sessionId: string): void {
    const trimmed = sessionId.trim();
    if (!trimmed) return;
    this.buckets.delete(trimmed);
    this.entryFenceBySession.delete(trimmed);
    this.lastAppliedFetchBySession.delete(trimmed);
    this.abortGenerationBySession.delete(trimmed);
    this.consumedHandshakeSessions.delete(trimmed);
    if (this.activeSessionId === trimmed) {
      this.activeSessionId = null;
    }
  }

  /** Record a strictly monotonic epoch-ms request stamp for causal fencing. */
  nextMonotonicStamp(): number {
    const now = this.clock();
    this.monotonicFenceSeq = now > this.monotonicFenceSeq ? now : this.monotonicFenceSeq + 1;
    return this.monotonicFenceSeq;
  }

  /** Record a live write timestamp for a message or event ID inside a session bucket. */
  markLiveWrite(id: string, atMs?: number, sessionId?: string): void {
    const trimmed = id.trim();
    if (!trimmed) return;
    const bucket = this.getBucket(sessionId, true)!;
    const stamp = typeof atMs === "number" && Number.isFinite(atMs) ? atMs : this.clock();
    const prev = bucket.liveWriteAtMs.get(trimmed) ?? -Infinity;
    if (stamp >= prev) {
      bucket.liveWriteAtMs.set(trimmed, stamp);
    }
  }

  getLiveWriteTime(id: string, sessionId?: string): number {
    const bucket = this.getBucket(sessionId, false);
    return bucket?.liveWriteAtMs.get(id) ?? 0;
  }

  /** Mark an ID as explicitly deleted/reverted so snapshots never resurrect it. */
  addTombstone(id: string, sessionId?: string): void {
    const trimmed = id.trim();
    if (!trimmed) return;
    const bucket = this.getBucket(sessionId, true)!;
    bucket.tombstones.add(trimmed);
    bucket.pendingReplacements.delete(trimmed);
  }

  clearTombstone(id: string, sessionId?: string): void {
    const bucket = this.getBucket(sessionId, false);
    bucket?.tombstones.delete(id.trim());
  }

  addTombstones(ids: readonly string[] | undefined, sessionId?: string): void {
    if (!ids) return;
    for (const id of ids) {
      this.addTombstone(id, sessionId);
    }
  }

  isTombstoned(id: string, sessionId?: string): boolean {
    const bucket = this.getBucket(sessionId, false);
    return bucket?.tombstones.has(id) ?? false;
  }

  /** Mark an ID as intentionally being replaced (e.g., retry or rewrite, TTL 5 min). */
  markPendingReplacement(id: string, atMs?: number, sessionId?: string): void {
    const trimmed = id.trim();
    if (!trimmed) return;
    const bucket = this.getBucket(sessionId, true)!;
    const stamp = typeof atMs === "number" && Number.isFinite(atMs) ? atMs : this.clock();
    bucket.pendingReplacements.set(trimmed, stamp);
  }

  clearPendingReplacement(id: string, sessionId?: string): void {
    const bucket = this.getBucket(sessionId, false);
    bucket?.pendingReplacements.delete(id.trim());
  }

  isPendingReplacement(id: string, nowMs?: number, sessionId?: string): boolean {
    const bucket = this.getBucket(sessionId, false);
    const recorded = bucket?.pendingReplacements.get(id);
    if (recorded === undefined || !bucket) return false;
    const now = typeof nowMs === "number" ? nowMs : this.clock();
    if (now - recorded > PENDING_REPLACEMENT_TTL_MS) {
      bucket.pendingReplacements.delete(id);
      return false;
    }
    return true;
  }

  isPathDropped(id: string, sessionId?: string): boolean {
    const bucket = this.getBucket(sessionId, false);
    return bucket?.pathDroppedAtMs.has(id) ?? false;
  }

  /**
   * Advance the navigation entry fence when switching into a session.
   * When `fenceValue` is omitted, allocates a strictly monotonic sequence value
   * so same-millisecond switches never collide with newly started requests.
   */
  recordSessionEntry(sessionId: string, fenceValue?: number): number {
    const trimmed = sessionId.trim();
    if (!trimmed) return 0;
    this.activeSessionId = trimmed;
    this.getBucket(trimmed, true);
    const next =
      typeof fenceValue === "number" && Number.isFinite(fenceValue)
        ? Math.max(this.entryFenceBySession.get(trimmed) ?? 0, fenceValue)
        : this.nextMonotonicStamp();
    this.entryFenceBySession.set(trimmed, next);
    if (next > this.monotonicFenceSeq) {
      this.monotonicFenceSeq = next;
    }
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
   * Reset transient ledger state for truncated events (`seq >= beforeSeq`)
   * without adding recycled per-epoch `"seq:N"` keys to permanent tombstones.
   *
   * Backend `session_truncate` resets `last_seq` to `< beforeSeq`, so the very
   * next retried/edited/reverted turn re-mints `seq = beforeSeq, beforeSeq+1, ...`.
   * Advancing the session fence blocks any in-flight pre-truncate poll while
   * deleting only transient records lets the recycled turn reconcile cleanly.
   */
  truncateSessionEventsFrom(
    sessionId: string,
    events: ReadonlyArray<{ seq: number; kind: string; payload?: unknown }>,
    beforeSeq: number
  ): number {
    const trimmed = sessionId.trim();
    const bucket = this.getBucket(trimmed, true)!;
    const fence = this.recordSessionEntry(trimmed);
    this.lastAppliedFetchBySession.delete(trimmed);

    for (const ev of events) {
      if (typeof ev.seq === "number" && ev.seq >= beforeSeq) {
        const key = streamEventLedgerKey(ev);
        bucket.liveWriteAtMs.delete(key);
        bucket.pathDroppedAtMs.delete(key);
        bucket.pendingReplacements.delete(key);
      }
    }
    return fence;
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
    const sessionId = snapshot.sessionId;
    const bucket = this.getBucket(sessionId, true)!;

    if (meta?.tombstoned_ids?.length) {
      this.addTombstones(meta.tombstoned_ids, sessionId);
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
      const filtered = snapshot.messages.filter((m) => !this.isTombstoned(m.id, sessionId));
      for (const m of filtered) {
        this.markLiveWrite(m.id, effectiveRequestedAt, sessionId);
      }
      this.lastAppliedFetchBySession.set(sessionId, effectiveRequestedAt);
      if (typeof meta?.abort_generation === "number") {
        this.bumpAbortGeneration(sessionId, meta.abort_generation);
      }
      return {
        thread: {
          ...snapshot,
          abortGeneration: Math.max(
            snapshot.abortGeneration ?? 0,
            this.getAbortGeneration(sessionId)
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
      this.getAbortGeneration(sessionId)
    );
    const snapAbortGen =
      typeof meta?.abort_generation === "number"
        ? meta.abort_generation
        : (snapshot.abortGeneration ?? 0);
    if (prev && snapAbortGen < knownAbortGen) {
      return { thread: prev, droppedIds: [], recoveredIds: [], blocked: true };
    }
    if (snapAbortGen > knownAbortGen) {
      this.abortGenerationBySession.set(sessionId, snapAbortGen);
    }

    // First load OR explicit authoritative reset (e.g. revert/clear).
    if (!prev || options.isAuthoritativeReset) {
      const filtered = snapshot.messages.filter((m) => !this.isTombstoned(m.id, sessionId));
      if (options.isAuthoritativeReset) {
        bucket.liveWriteAtMs.clear();
        bucket.pathDroppedAtMs.clear();
        bucket.pendingReplacements.clear();
      }
      for (const m of filtered) {
        this.markLiveWrite(m.id, effectiveRequestedAt, sessionId);
      }
      if (filtered.some((m) => !isOptimisticId(m.id))) {
        this.releaseNewChatHandshake(sessionId);
      }
      this.lastAppliedFetchBySession.set(sessionId, effectiveRequestedAt);
      const droppedIds =
        prev && options.isAuthoritativeReset
          ? prev.messages
              .filter((m) => !filtered.some((f) => f.id === m.id))
              .map((m) => m.id)
          : [];
      return {
        thread: {
          ...snapshot,
          abortGeneration: Math.max(knownAbortGen, snapAbortGen),
          messages: filtered,
          __fetchRequestedAt: effectiveRequestedAt,
        },
        droppedIds,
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
      if (this.isTombstoned(snapMsg.id, sessionId) || seenIds.has(snapMsg.id)) {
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
        const liveTime = this.getLiveWriteTime(liveCopy.id, sessionId);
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
        this.markLiveWrite(snapMsg.id, effectiveRequestedAt, sessionId);
      }
    }

    const droppedIds: string[] = [];
    let merged = nextMessages;

    for (const liveMsg of prev.messages) {
      if (seenIds.has(liveMsg.id)) continue;

      if (this.isTombstoned(liveMsg.id, sessionId)) {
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

      const liveTime = this.getLiveWriteTime(liveMsg.id, sessionId);
      const liveSeqNewer =
        typeof liveMsg.seq === "number" && liveMsg.seq > effectiveSnapLastSeq;
      if (liveTime > effectiveRequestedAt || liveSeqNewer) {
        merged = mergeHeldMessage(merged, liveMsg, prev.messages);
        continue;
      }

      // Server had an authoritative opportunity after the live write and omitted this ID.
      bucket.pathDroppedAtMs.set(liveMsg.id, now);
      droppedIds.push(liveMsg.id);
    }

    if (merged.some((m) => !isOptimisticId(m.id))) {
      this.releaseNewChatHandshake(sessionId);
    }

    this.lastAppliedFetchBySession.set(sessionId, effectiveRequestedAt);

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
    const sessionId = prev.sessionId;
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
      if (this.isTombstoned(msg.id, sessionId)) continue;
      if (this.isPathDropped(msg.id, sessionId)) continue;
      if (this.isPendingReplacement(msg.id, now, sessionId)) continue;
      if (nextClaimedOptimistic.has(msg.id)) continue;
      if (msg.slotId && nextSlots.has(`${msg.role}::${msg.slotId}`)) continue;

      const writeTime = this.getLiveWriteTime(msg.id, sessionId);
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
    isAuthoritativeReset?: boolean;
    onVanishRecovered?: (report: VanishRecoveryReport) => void;
  }
): {
  events: Array<{ seq: number; kind: string; payload?: unknown }>;
  blocked: boolean;
  recoveredIds: string[];
} {
  const meta = options.ledgerMeta ?? null;
  if (meta?.tombstoned_ids?.length) {
    ledger.addTombstones(meta.tombstoned_ids, sessionId);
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
    const filteredPrev = prevEvents.filter(
      (e) => !ledger.isTombstoned(streamEventLedgerKey(e), sessionId)
    );
    const removedAny = filteredPrev.length !== prevEvents.length;
    const seen = new Set(filteredPrev.map((e) => streamEventLedgerKey(e)));
    let addedAny = false;
    const next = removedAny ? filteredPrev : [...prevEvents];
    for (const ev of incomingEvents) {
      const key = streamEventLedgerKey(ev);
      if (ledger.isTombstoned(key, sessionId) || seen.has(key)) continue;
      seen.add(key);
      next.push(ev);
      addedAny = true;
      ledger.markLiveWrite(key, options.nowMs ?? effectiveRequestedAt, sessionId);
    }
    return {
      events:
        removedAny || addedAny
          ? next
          : (prevEvents as Array<{ seq: number; kind: string; payload?: unknown }>),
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
    isAuthoritativeReset: options.isAuthoritativeReset,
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
