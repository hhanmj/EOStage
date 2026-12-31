import type { AgentStreamEvent } from "@/lib/generated/v3-contracts";
import {
  pushGeeArtifactToMap,
  type GeeArtifactRecord,
} from "./geeCloudSuiteClient.ts";
import { unifiedMapLayerStore } from "./mapLayers/unifiedMapLayerStore.ts";
import type { MapWorkspaceId } from "./mapLayers/unifiedTypes.ts";

export interface DiscoveredSessionArtifact {
  artifactId: string;
  artifactKind: string | null;
  /** Event seq bound to the artifact (originating seq for card-driven executions). */
  eventSeq: number;
  runId: string | null;
  sessionId: string | null;
}

function readPositiveSeq(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.floor(value)
    : null;
}

/**
 * Extracts the artifacts registered by a session's persistent event log so a
 * reopened (already finished) session can replay them into its isolated
 * `agent:<sessionId>` map workspace without re-emitting chat/tool events.
 *
 * Prefers `workspace_sync(artifact_registered)` events (the de-editorized flow)
 * and falls back to legacy `gee_artifact` events for older sessions.
 */
export function extractSessionArtifactsFromEvents(
  events: readonly AgentStreamEvent[],
  minEventSeq = 0,
): DiscoveredSessionArtifact[] {
  const entries = new Map<string, DiscoveredSessionArtifact>();
  const seenArtifactIds = new Set<string>();
  const orderedKeys: string[] = [];

  const push = (entry: DiscoveredSessionArtifact) => {
    if (entry.eventSeq <= 0) return;
    if (minEventSeq > 0 && entry.eventSeq <= minEventSeq) return;
    const key = `${entry.artifactId}::${entry.eventSeq}`;
    if (entries.has(key)) return;
    entries.set(key, entry);
    orderedKeys.push(key);
  };

  for (const ev of events) {
    if (ev.kind !== "workspace_sync") continue;
    const payload = (ev.payload || {}) as Record<string, unknown>;
    if (payload.action !== "artifact_registered") continue;
    const artifactId =
      typeof payload.artifact_id === "string" ? payload.artifact_id.trim() : "";
    if (!artifactId) continue;
    const eventSeq = readPositiveSeq(payload.created_at_event_seq) ?? readPositiveSeq(ev.seq);
    if (eventSeq === null) continue;
    seenArtifactIds.add(artifactId);
    push({
      artifactId,
      artifactKind:
        typeof payload.artifact_kind === "string" && payload.artifact_kind.trim()
          ? payload.artifact_kind.trim()
          : null,
      eventSeq,
      runId: typeof payload.run_id === "string" && payload.run_id.trim() ? payload.run_id.trim() : null,
      sessionId:
        typeof payload.session_id === "string" && payload.session_id.trim()
          ? payload.session_id.trim()
          : null,
    });
  }

  for (const ev of events) {
    if ((ev.kind as string) !== "gee_artifact") continue;
    const payload = (ev.payload || {}) as Record<string, unknown>;
    const summary =
      payload.summary && typeof payload.summary === "object"
        ? (payload.summary as Record<string, unknown>)
        : {};
    const artifactId =
      typeof summary.artifact_id === "string" ? summary.artifact_id.trim() : "";
    if (!artifactId || seenArtifactIds.has(artifactId)) continue;
    const eventSeq = readPositiveSeq(ev.seq);
    if (eventSeq === null) continue;
    seenArtifactIds.add(artifactId);
    push({
      artifactId,
      artifactKind:
        typeof summary.operation === "string" && summary.operation.trim()
          ? summary.operation.trim()
          : typeof payload.tool_id === "string" && payload.tool_id.trim()
            ? payload.tool_id.trim()
            : null,
      eventSeq,
      runId: typeof payload.run_id === "string" && payload.run_id.trim() ? payload.run_id.trim() : null,
      sessionId: null,
    });
  }

  return orderedKeys.map((key) => entries.get(key)!);
}

export function hasHydratedSessionArtifact(
  workspaceId: MapWorkspaceId,
  artifactId: string,
  eventSeq: number,
): boolean {
  if (!artifactId || !Number.isFinite(eventSeq)) return false;
  const ws = unifiedMapLayerStore.getWorkspaceSnapshot(workspaceId);
  return ws.orderedLayerIds.some((id) => {
    const layer = ws.layersById[id];
    return (
      layer?.provenance.artifactId === artifactId &&
      layer?.provenance.agentTurnSeq === eventSeq
    );
  });
}

function artifactHasSwipePair(artifact: GeeArtifactRecord): boolean {
  return Boolean(
    (artifact.before_tile_url_template || artifact.before_preview_data_url) &&
      (artifact.after_tile_url_template || artifact.after_preview_data_url),
  );
}

const inFlightHydrationKeys = new Set<string>();

export interface HydrateSessionArtifactsOptions {
  sessionId: string;
  events: readonly AgentStreamEvent[];
  minEventSeq?: number;
  readArtifact: (sessionId: string, artifactId: string) => Promise<unknown>;
  autoZoom?: boolean;
  isStillCurrent?: () => boolean;
  onHydrated?: (entry: DiscoveredSessionArtifact) => void;
}

/**
 * Idempotently replays a loaded session's persisted artifacts into `agent:<sessionId>`.
 *
 * Dedupes by artifact id + createdAtEventSeq against layers already in the
 * workspace store, so switching sessions back and forth or polling history
 * never duplicates layers or touches chat/tool UI state.
 */
export async function hydrateSessionArtifactsOnLoad(
  options: HydrateSessionArtifactsOptions,
): Promise<number> {
  const { sessionId, events, readArtifact, autoZoom = false, isStillCurrent, onHydrated } = options;
  if (!sessionId) return 0;
  const workspaceId: MapWorkspaceId = `agent:${sessionId}`;
  const entries = extractSessionArtifactsFromEvents(events, options.minEventSeq ?? 0);
  if (entries.length === 0) return 0;

  let hydrated = 0;
  await Promise.all(
    entries.map(async (entry) => {
      const key = `${workspaceId}::${entry.artifactId}::${entry.eventSeq}`;
      if (
        hasHydratedSessionArtifact(workspaceId, entry.artifactId, entry.eventSeq) ||
        inFlightHydrationKeys.has(key)
      ) {
        return;
      }
      inFlightHydrationKeys.add(key);
      try {
        const raw = await readArtifact(sessionId, entry.artifactId);
        if (!raw || typeof raw !== "object") return;
        const artifact = raw as Partial<GeeArtifactRecord>;
        if (typeof artifact.artifact_id !== "string" || !artifact.artifact_id) return;
        if (isStillCurrent && !isStillCurrent()) return;
        if (hasHydratedSessionArtifact(workspaceId, entry.artifactId, entry.eventSeq)) return;
        pushGeeArtifactToMap(
          artifact as GeeArtifactRecord,
          artifactHasSwipePair(artifact as GeeArtifactRecord) ? "swipe" : "single",
          workspaceId,
          { createdAtEventSeq: entry.eventSeq, autoZoom },
        );
        hydrated += 1;
        onHydrated?.(entry);
      } catch {
        // Non-fatal: artifact missing on disk (e.g. deleted/truncated turn) or fixture replay.
      } finally {
        inFlightHydrationKeys.delete(key);
      }
    }),
  );
  return hydrated;
}

/** Test helper: clears in-flight hydration dedupe keys. */
export function resetSessionArtifactHydrationStateForTest(): void {
  inFlightHydrationKeys.clear();
}