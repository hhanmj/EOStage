/**
 * workbenchAgentHandoff.ts
 * Explicit, isolated two-way handoff model between Manual Map Workbench and Agent Chat/Map.
 *
 * Isolation invariant:
 * - Manual Workbench search results and AOI NEVER auto-sync into Agent.
 * - A snapshot is only captured when the user explicitly clicks a handoff trigger
 *   ("带入 Agent 提问" or "引用工作台最近检索").
 * - Captured snapshots are detached read-only clones so subsequent Manual Workbench
 *   searches or edits never mutate Agent state.
 */

import type { Bbox, SceneRow } from "../../lib/bridge.ts";
import {
  MAX_COMPOSER_ATTACHMENTS,
  sanitizeAttachmentBasename,
  type WireAgentAttachment,
} from "../../components/desktop/agent/composerAttachments.ts";

export const MAX_HANDOFF_CONTEXT_CHARS = 12_000;
export const MAX_HANDOFF_LISTED_SCENES = 50;

export interface WorkbenchHandoffSnapshot {
  id: string;
  sourceId: string;
  sourceLabel: string;
  totalCount: number;
  scenes: SceneRow[];
  selectedSceneIds: string[];
  workingAoi: Bbox | null;
  workingGeometry: Record<string, unknown> | null;
  aoiLabel: string;
  capturedAtMs: number;
}

export interface ManualWorkbenchHandoffAvailability {
  hasResults: boolean;
  sourceId: string;
  sourceLabel: string;
  loadedCount: number;
  totalCount: number;
  selectedCount: number;
}

export interface CreateWorkbenchHandoffInput {
  sourceId: string;
  sourceLabel: string;
  scenes: readonly SceneRow[];
  totalCount?: number | null;
  checkedSceneIds?: ReadonlySet<string> | readonly string[] | null;
  workingAoi?: Bbox | null;
  workingGeometry?: Record<string, unknown> | null;
  aoiLabel?: string | null;
  nowMs?: number;
}

function cloneBbox(bbox: Bbox | null | undefined): Bbox | null {
  if (!bbox) return null;
  if (
    !Number.isFinite(bbox.west) ||
    !Number.isFinite(bbox.south) ||
    !Number.isFinite(bbox.east) ||
    !Number.isFinite(bbox.north)
  ) {
    return null;
  }
  return {
    west: bbox.west,
    south: bbox.south,
    east: bbox.east,
    north: bbox.north,
    ...(bbox.crs ? { crs: bbox.crs } : {}),
  };
}

function cloneGeometry(
  geometry: Record<string, unknown> | null | undefined
): Record<string, unknown> | null {
  if (!geometry || typeof geometry !== "object" || Array.isArray(geometry)) return null;
  try {
    return JSON.parse(JSON.stringify(geometry)) as Record<string, unknown>;
  } catch {
    return null;
  }
}

function cloneSceneRow(scene: SceneRow): SceneRow {
  return {
    ...scene,
    footprint_bbox: cloneBbox(scene.footprint_bbox),
    footprint_geojson:
      scene.footprint_geojson && typeof scene.footprint_geojson === "object"
        ? (cloneGeometry(scene.footprint_geojson as Record<string, unknown>) as SceneRow["footprint_geojson"])
        : scene.footprint_geojson,
  };
}

function normalizeSelectedIds(
  checkedSceneIds: ReadonlySet<string> | readonly string[] | null | undefined
): string[] {
  if (!checkedSceneIds) return [];
  const raw = Array.isArray(checkedSceneIds)
    ? checkedSceneIds
    : Array.from(checkedSceneIds);
  const seen = new Set<string>();
  const out: string[] = [];
  for (const id of raw) {
    const trimmed = typeof id === "string" ? id.trim() : "";
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}

let handoffSeq = 0;

/**
 * Captures a detached, immutable snapshot of Manual Workbench results for explicit Agent handoff.
 * Returns `null` when Manual Workbench currently has no loaded scenes.
 */
export function createWorkbenchHandoffSnapshot(
  input: CreateWorkbenchHandoffInput
): WorkbenchHandoffSnapshot | null {
  if (!input.scenes || input.scenes.length === 0) return null;
  const nowMs = typeof input.nowMs === "number" && Number.isFinite(input.nowMs) ? input.nowMs : Date.now();
  handoffSeq += 1;
  const clonedScenes = input.scenes.map(cloneSceneRow);
  const loadedCount = clonedScenes.length;
  const rawTotal =
    typeof input.totalCount === "number" && Number.isFinite(input.totalCount) && input.totalCount > 0
      ? Math.floor(input.totalCount)
      : loadedCount;
  const totalCount = Math.max(loadedCount, rawTotal);
  const selectedSceneIds = normalizeSelectedIds(input.checkedSceneIds);

  return {
    id: `wb-handoff-${nowMs.toString(36)}-${handoffSeq}`,
    sourceId: (input.sourceId || "").trim(),
    sourceLabel: (input.sourceLabel || input.sourceId || "").trim(),
    totalCount,
    scenes: clonedScenes,
    selectedSceneIds,
    workingAoi: cloneBbox(input.workingAoi),
    workingGeometry: cloneGeometry(input.workingGeometry),
    aoiLabel: (input.aoiLabel || "").trim(),
    capturedAtMs: nowMs,
  };
}

/**
 * Computes lightweight metadata for deciding whether to show/enable handoff triggers
 * without leaking any scene payloads into Agent state.
 */
export function computeManualWorkbenchHandoffAvailability(input: {
  sourceId: string;
  sourceLabel: string;
  loadedCount: number;
  totalCount?: number | null;
  selectedCount?: number | null;
}): ManualWorkbenchHandoffAvailability {
  const loaded = Math.max(0, Math.floor(input.loadedCount || 0));
  const rawTotal =
    typeof input.totalCount === "number" && Number.isFinite(input.totalCount) && input.totalCount > 0
      ? Math.floor(input.totalCount)
      : loaded;
  const totalCount = loaded > 0 ? Math.max(loaded, rawTotal) : 0;
  const selectedCount = loaded > 0 ? Math.max(0, Math.floor(input.selectedCount || 0)) : 0;
  return {
    hasResults: loaded > 0,
    sourceId: (input.sourceId || "").trim(),
    sourceLabel: (input.sourceLabel || input.sourceId || "").trim(),
    loadedCount: loaded,
    totalCount,
    selectedCount,
  };
}

/**
 * Resolves the canonical total scene count for the Agent composer eyebrow chip so it
 * always aligns with the map bottom bar and backend pagination total (e.g. 265, never
 * a partially loaded/deduped subset count like 253).
 */
export function resolveAgentComposerTotalSceneCount(input: {
  effectiveBatchTotalCount?: number | null;
  effectiveScenesLength: number;
}): number {
  const loaded = Math.max(0, Math.floor(input.effectiveScenesLength || 0));
  const total =
    typeof input.effectiveBatchTotalCount === "number" &&
    Number.isFinite(input.effectiveBatchTotalCount) &&
    input.effectiveBatchTotalCount > 0
      ? Math.floor(input.effectiveBatchTotalCount)
      : 0;
  if (loaded === 0 && total === 0) return 0;
  return Math.max(total, loaded);
}

function extractDatePart(iso: string | null | undefined): string | null {
  if (!iso || typeof iso !== "string") return null;
  const trimmed = iso.trim();
  if (!trimmed) return null;
  const m = /^(\d{4}-\d{2}-\d{2})/.exec(trimmed);
  return m ? m[1] : trimmed.slice(0, 10);
}

function formatBytesCompact(bytes: number | null | undefined): string | null {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) return null;
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(0)} MB`;
  }
  return `${Math.round(bytes / 1024)} KB`;
}

function extractCloudCover(scene: SceneRow): number | null {
  const direct = (scene as unknown as Record<string, unknown>).cloud_cover;
  if (typeof direct === "number" && Number.isFinite(direct)) return direct;
  const meta =
    scene.native_metadata && typeof scene.native_metadata === "object" && !Array.isArray(scene.native_metadata)
      ? (scene.native_metadata as Record<string, unknown>)
      : null;
  if (!meta) return null;
  const props =
    meta.properties && typeof meta.properties === "object" && !Array.isArray(meta.properties)
      ? (meta.properties as Record<string, unknown>)
      : null;
  const candidates = [
    meta.cloud_cover,
    meta["eo:cloud_cover"],
    meta.cloudCover,
    props?.cloud_cover,
    props?.["eo:cloud_cover"],
    props?.cloudCover,
  ];
  for (const val of candidates) {
    if (typeof val === "number" && Number.isFinite(val)) return val;
    if (typeof val === "string" && val.trim() !== "") {
      const parsed = Number(val);
      if (Number.isFinite(parsed)) return parsed;
    }
  }
  return null;
}

function formatSceneCompactLine(scene: SceneRow, isSelected: boolean): string {
  const parts: string[] = [];
  const id = (scene.scene_id || scene.file_name || scene.product_key || "").trim();
  parts.push(isSelected ? `[SELECTED] ${id}` : id);

  const date = extractDatePart(scene.acquisition_datetime);
  if (date) parts.push(`date=${date}`);

  const sat = (scene.platform || "").trim();
  if (sat) parts.push(`platform=${sat}`);

  const ptype = (scene.product_type || "").trim();
  if (ptype) parts.push(`type=${ptype}`);

  const cloud = extractCloudCover(scene);
  if (cloud !== null) {
    parts.push(`cloud=${cloud.toFixed(1)}%`);
  }

  const orbit = (scene.orbit_direction || "").trim();
  if (orbit) parts.push(`orbit=${orbit}`);

  const pathNum =
    typeof scene.relative_orbit === "number" && Number.isFinite(scene.relative_orbit)
      ? scene.relative_orbit
      : typeof scene.path === "number" && Number.isFinite(scene.path)
        ? scene.path
        : null;
  if (pathNum !== null) {
    const framePart =
      typeof scene.frame === "number" && Number.isFinite(scene.frame)
        ? `/${scene.frame}`
        : "";
    parts.push(`path/frame=${pathNum}${framePart}`);
  }

  const pol = (scene.polarization || "").trim();
  if (pol) parts.push(`pol=${pol}`);

  const beam = (scene.beam_mode || "").trim();
  if (beam) parts.push(`beam=${beam}`);

  const size = formatBytesCompact(scene.file_size_remote);
  if (size) parts.push(`size=${size}`);

  return `- ${parts.join(" | ")}`;
}

/**
 * Builds a concise, information-dense, bounded Markdown summary of the handed-off
 * Manual Workbench results so the Agent can answer filtering, cloud-cover, or InSAR
 * suitability questions accurately without blowing up token limits.
 */
export function formatWorkbenchHandoffContextText(
  snapshot: WorkbenchHandoffSnapshot,
  options?: {
    maxListedScenes?: number;
    maxChars?: number;
  }
): string {
  const maxListed = Math.max(
    1,
    Math.min(
      options?.maxListedScenes ?? MAX_HANDOFF_LISTED_SCENES,
      MAX_HANDOFF_LISTED_SCENES
    )
  );
  const maxChars = Math.max(
    512,
    Math.min(options?.maxChars ?? MAX_HANDOFF_CONTEXT_CHARS, MAX_HANDOFF_CONTEXT_CHARS)
  );

  const selectedSet = new Set(snapshot.selectedSceneIds);
  const lines: string[] = [];

  lines.push(`# Manual Workbench Search Handoff`);
  lines.push(`- Source: ${snapshot.sourceLabel || snapshot.sourceId}${snapshot.sourceId ? ` (${snapshot.sourceId})` : ""}`);
  lines.push(
    `- Counts: total_matched=${snapshot.totalCount}, loaded=${snapshot.scenes.length}, selected=${snapshot.selectedSceneIds.length}`
  );

  if (snapshot.workingAoi) {
    const { west, south, east, north } = snapshot.workingAoi;
    const labelPart = snapshot.aoiLabel ? `${snapshot.aoiLabel} · ` : "";
    lines.push(
      `- AOI: ${labelPart}bbox=[${west.toFixed(4)}, ${south.toFixed(4)}, ${east.toFixed(4)}, ${north.toFixed(4)}]`
    );
  } else if (snapshot.aoiLabel) {
    lines.push(`- AOI: ${snapshot.aoiLabel}`);
  }

  const dates = snapshot.scenes
    .map((sc) => extractDatePart(sc.acquisition_datetime))
    .filter((d): d is string => Boolean(d))
    .sort();
  if (dates.length > 0) {
    lines.push(`- Acquisition date range (loaded): ${dates[0]} to ${dates[dates.length - 1]}`);
  }

  // Orbit / path summary (especially useful for InSAR suitability)
  const orbitCounts = new Map<string, number>();
  const pathCounts = new Map<number, number>();
  const cloudValues: number[] = [];
  for (const sc of snapshot.scenes) {
    const orb = (sc.orbit_direction || "").trim().toUpperCase();
    if (orb) orbitCounts.set(orb, (orbitCounts.get(orb) ?? 0) + 1);
    const pNum =
      typeof sc.relative_orbit === "number" && Number.isFinite(sc.relative_orbit)
        ? sc.relative_orbit
        : typeof sc.path === "number" && Number.isFinite(sc.path)
          ? sc.path
          : null;
    if (pNum !== null) {
      pathCounts.set(pNum, (pathCounts.get(pNum) ?? 0) + 1);
    }
    const cloud = extractCloudCover(sc);
    if (cloud !== null) {
      cloudValues.push(cloud);
    }
  }
  if (orbitCounts.size > 0) {
    const orbSummary = Array.from(orbitCounts.entries())
      .map(([k, v]) => `${k}:${v}`)
      .join(", ");
    lines.push(`- Orbit directions (loaded): ${orbSummary}`);
  }
  if (pathCounts.size > 0) {
    const topPaths = Array.from(pathCounts.entries())
      .sort((a, b) => b[1] - a[1])
      .slice(0, 8)
      .map(([p, c]) => `Path ${p}(${c})`)
      .join(", ");
    lines.push(`- Relative orbits / Paths (loaded): ${topPaths}${pathCounts.size > 8 ? ` (+${pathCounts.size - 8} more)` : ""}`);
  }
  if (cloudValues.length > 0) {
    cloudValues.sort((a, b) => a - b);
    const minC = cloudValues[0];
    const medC = cloudValues[Math.floor(cloudValues.length / 2)];
    const maxC = cloudValues[cloudValues.length - 1];
    lines.push(
      `- Cloud cover (loaded): min=${minC.toFixed(1)}%, median=${medC.toFixed(1)}%, max=${maxC.toFixed(1)}%`
    );
  }

  // Order scenes: explicitly checked/selected scenes first, then remaining scenes in order.
  const selectedScenes: SceneRow[] = [];
  const otherScenes: SceneRow[] = [];
  for (const sc of snapshot.scenes) {
    if (selectedSet.has(sc.scene_id) || (sc.product_key && selectedSet.has(sc.product_key))) {
      selectedScenes.push(sc);
    } else {
      otherScenes.push(sc);
    }
  }
  const ordered = [...selectedScenes, ...otherScenes];
  const listed = ordered.slice(0, maxListed);

  lines.push("");
  lines.push(
    selectedScenes.length > 0
      ? `## Scenes (${listed.length} listed; ${selectedScenes.length} user-selected prioritized first)`
      : `## Scenes (${listed.length} of ${snapshot.scenes.length} loaded / ${snapshot.totalCount} total)`
  );

  const truncationReserve = 120;
  let truncatedByBudget = false;
  let includedCount = 0;

  for (const sc of listed) {
    const isSel = selectedSet.has(sc.scene_id) || Boolean(sc.product_key && selectedSet.has(sc.product_key));
    const rowLine = formatSceneCompactLine(sc, isSel);
    const projectedLen = lines.join("\n").length + 1 + rowLine.length;
    if (projectedLen > maxChars - truncationReserve) {
      truncatedByBudget = true;
      break;
    }
    lines.push(rowLine);
    includedCount += 1;
  }

  if (truncatedByBudget || snapshot.scenes.length > includedCount || snapshot.totalCount > includedCount) {
    lines.push(
      `... [Truncated: listed ${includedCount} of ${snapshot.scenes.length} loaded (${snapshot.totalCount} total matched) to stay within context budget.]`
    );
  }

  const joined = lines.join("\n");
  if (joined.length <= maxChars) {
    return joined;
  }
  const suffix = "\n... [Truncated to stay within context budget]";
  return `${joined.slice(0, Math.max(0, maxChars - suffix.length))}${suffix}`;
}

/**
 * Projects a WorkbenchHandoffSnapshot into a backend-compliant `WireAgentAttachment`
 * (`SendAttachment` with `deny_unknown_fields`: ONLY `kind`, `name`, `mime_type`, `text_content`, `size_bytes`).
 */
export function buildWorkbenchHandoffWireAttachment(
  snapshot: WorkbenchHandoffSnapshot,
  chipLabel: string
): WireAgentAttachment {
  const textContent = formatWorkbenchHandoffContextText(snapshot);
  const sizeBytes = new TextEncoder().encode(textContent).length;
  return {
    kind: "text",
    name: sanitizeAttachmentBasename(chipLabel, "workbench-search-context.md"),
    mime_type: "text/markdown",
    text_content: textContent,
    size_bytes: sizeBytes,
  };
}

/**
 * Session-scoped pending handoff state so a handoff attached in session A can never
 * leak into session B or an unrelated draft, and conditional dismissal by snapshot ID
 * prevents an in-flight send from erasing a newer handoff.
 */
export interface ScopedWorkbenchHandoff {
  /** `null` for a brand-new draft, or the bound Agent session ID. */
  scopeSessionId: string | null;
  snapshot: WorkbenchHandoffSnapshot;
}

export function resolvePendingWorkbenchHandoffForSession(
  scoped: ScopedWorkbenchHandoff | null,
  activeSessionId: string | null
): WorkbenchHandoffSnapshot | null {
  if (!scoped) return null;
  return scoped.scopeSessionId === activeSessionId ? scoped.snapshot : null;
}

export function dismissScopedWorkbenchHandoff(
  scoped: ScopedWorkbenchHandoff | null,
  expectedSnapshotId?: string
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  if (expectedSnapshotId && scoped.snapshot.id !== expectedSnapshotId) {
    return scoped;
  }
  return null;
}

export function reconcileScopedWorkbenchHandoffOnSessionChange(
  scoped: ScopedWorkbenchHandoff | null,
  nextSessionId: string | null
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  return scoped.scopeSessionId === nextSessionId ? scoped : null;
}

export function rebindScopedWorkbenchHandoffOnSessionCreated(
  scoped: ScopedWorkbenchHandoff | null,
  newSessionId: string
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  if (scoped.scopeSessionId === null) {
    return { scopeSessionId: newSessionId, snapshot: scoped.snapshot };
  }
  return scoped;
}

export function clearScopedWorkbenchHandoffForSession(
  scoped: ScopedWorkbenchHandoff | null,
  sessionId: string | null
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  return scoped.scopeSessionId === sessionId ? null : scoped;
}

/**
 * Restores a failed queued/steering handoff snapshot for `activeSessionId` ONLY if
 * no newer handoff is currently pending for that session.
 */
export function restoreScopedWorkbenchHandoffIfEmpty(
  current: ScopedWorkbenchHandoff | null,
  snapshot: WorkbenchHandoffSnapshot,
  activeSessionId: string | null
): ScopedWorkbenchHandoff {
  if (current && current.scopeSessionId === activeSessionId) {
    return current;
  }
  return { scopeSessionId: activeSessionId, snapshot };
}

export interface AgentDraftWorkspaceLike {
  workingAoi: Bbox | null;
  workingGeometry: Record<string, unknown> | null;
  aoiLabel: string;
  scenes?: SceneRow[];
  batchTotalCount?: number;
  resourceId?: string | null;
}

/**
 * Resolves AOI, scenes, and resourceId for reverse sync ("同步到地图工作台") from either
 * an active Agent session or a brand-new draft that received a handoff.
 */
export function resolveAgentReverseSyncFromWorkspace(input: {
  sessionId: string | null;
  sessionWorkspace: {
    workingAoi: Bbox | null;
    workingGeometry: Record<string, unknown> | null;
    aoiLabel: string;
    resourceId: string | null;
    batchId: string | null;
    scenes?: SceneRow[];
    batches?: Array<{
      batchId: string;
      resourceId: string | null;
      revision: number;
      scenes: SceneRow[];
    }>;
  } | null;
  draftWorkspace: AgentDraftWorkspaceLike;
  targetResourceId?: string | null;
  targetBatchId?: string | null;
}): {
  targetAoi: Bbox | null;
  targetGeo: Record<string, unknown> | null;
  targetLabel: string;
  resolvedBatchEntry: {
    batchId: string;
    resourceId: string | null;
    revision: number;
    scenes: SceneRow[];
  } | null;
  resolvedResourceId: string | null;
  resolvedBatchId: string | null;
  syncedScenes: SceneRow[];
} {
  const { sessionId: sid, sessionWorkspace: ws, draftWorkspace: draft, targetResourceId, targetBatchId } = input;
  const targetAoi = sid ? (ws?.workingAoi ?? null) : draft.workingAoi;
  const targetGeo = sid ? (ws?.workingGeometry ?? null) : draft.workingGeometry;
  const targetLabel = sid ? (ws?.aoiLabel ?? "") : draft.aoiLabel;
  const resolvedBatchEntry = targetBatchId
    ? ws?.batches?.find((b) => b.batchId === targetBatchId) ?? null
    : (ws?.batches?.find((b) => b.batchId === ws?.batchId) ?? null);
  const resolvedResourceId =
    targetResourceId ??
    resolvedBatchEntry?.resourceId ??
    (sid ? ws?.resourceId : draft.resourceId) ??
    null;
  const resolvedBatchId =
    targetBatchId ??
    resolvedBatchEntry?.batchId ??
    ws?.batchId ??
    null;
  const syncedScenes =
    resolvedBatchEntry?.scenes ?? (sid ? (ws?.scenes ?? []) : (draft.scenes ?? []));
  return {
    targetAoi,
    targetGeo,
    targetLabel,
    resolvedBatchEntry,
    resolvedResourceId,
    resolvedBatchId,
    syncedScenes,
  };
}

export type CombineAttachmentsResult<T> =
  | { ok: true; attachments: T[] }
  | { ok: false; reason: "attachment_limit_exceeded"; maxCount: number };

/**
 * Combines user-selected attachments with an optional handoff attachment WITHOUT ever
 * silently dropping or evicting any user attachment. Fails closed when the combined
 * count exceeds the backend hard limit (`MAX_COMPOSER_ATTACHMENTS` = 6).
 */
export function combineAttachmentsWithHandoff<T>(
  existing: readonly T[],
  handoffAttachment: T | null | undefined,
  maxCount: number = MAX_COMPOSER_ATTACHMENTS
): CombineAttachmentsResult<T> {
  if (!handoffAttachment) {
    if (existing.length > maxCount) {
      return { ok: false, reason: "attachment_limit_exceeded", maxCount };
    }
    return { ok: true, attachments: [...existing] };
  }
  if (existing.length + 1 > maxCount) {
    return { ok: false, reason: "attachment_limit_exceeded", maxCount };
  }
  return { ok: true, attachments: [...existing, handoffAttachment] };
}
