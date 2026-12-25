/**
 * Cache-first facade & clean non-Tauri browser/mock fallback for Workspace V2,
 * GeoCompute Provenance/Lineage, SteerQueue, and Pinned Constraints.
 *
 * When running inside Tauri (or with a registered test desktop bridge that
 * implements the corresponding method), calls route directly to the Rust IPC
 * backend. In non-Tauri unit/browser mode, deterministic in-memory state is
 * used so UI components and interaction tests run without Tauri.
 */

import { getDesktopShellBridge } from "./desktopShellBridge.ts";
import type { DesktopAgentBridge } from "../shell/api/agentBridgeTypes.ts";
import type {
  WorkspaceRecord,
  WorkspaceSummaryView,
  WorkspaceDetailView,
  WorkspaceDataMountView,
  WorkspaceSpatialContext,
  PythonEnvView,
  WorkspaceCreatePayload,
  WorkspaceUpdatePayload,
  WorkspaceMountUpsertPayload,
  WorkspaceSpatialUpdatePayload,
  RunManifestView,
  WorkspaceLineageView,
  LineageVerifyView,
  QuicklookDataUrlView,
  ReproScriptExportView,
  SteerChannel,
  SteerItem,
  PinnedConstraint,
  LineageEntry,
} from "../shell/api/workspaceComputeTypes.ts";

function tryGetAgentBridge(): DesktopAgentBridge | null {
  try {
    return getDesktopShellBridge().agent ?? null;
  } catch {
    return null;
  }
}

export function slugifyWorkspaceName(name: string): string {
  const cleaned = name
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9\u4e00-\u9fff\u3040-\u30ff]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned || "workspace";
}

export function validateMountAlias(alias: string): "empty" | "reserved_scratch" | "invalid_chars" | null {
  const trimmed = alias.trim();
  if (!trimmed) return "empty";
  if (trimmed.toLowerCase() === "scratch") return "reserved_scratch";
  if (!/^[a-zA-Z][a-zA-Z0-9_-]{0,63}$/.test(trimmed)) return "invalid_chars";
  return null;
}

// ---------------------------------------------------------------------------
// Cache-first store (eliminates flicker when switching tabs/views)
// ---------------------------------------------------------------------------

let cachedWorkspaceList: WorkspaceSummaryView[] | null = null;
const cachedWorkspaceDetails = new Map<string, WorkspaceDetailView>();
let cachedActiveWorkspaceId: string | null = null;

export function getCachedWorkspaceList(): WorkspaceSummaryView[] | null {
  return cachedWorkspaceList;
}

export function getCachedWorkspaceDetail(workspaceId: string): WorkspaceDetailView | null {
  return cachedWorkspaceDetails.get(workspaceId) ?? null;
}

export function getCachedActiveWorkspaceId(): string | null {
  return cachedActiveWorkspaceId;
}

export function clearWorkspaceComputeCache(): void {
  cachedWorkspaceList = null;
  cachedWorkspaceDetails.clear();
  cachedActiveWorkspaceId = null;
}

// ---------------------------------------------------------------------------
// In-memory mock fallback for non-Tauri browser / unit test environments
// ---------------------------------------------------------------------------

type MockStore = {
  activeWorkspaceId: string;
  workspaces: Map<string, WorkspaceDetailView>;
  lineageByWorkspace: Map<string, LineageEntry[]>;
  steerByRun: Map<string, SteerItem[]>;
  constraintsBySession: Map<string, PinnedConstraint[]>;
  seq: number;
};

function createDefaultMockStore(): MockStore {
  const now = "2026-04-01T00:00:00Z";
  const defaultWorkspace: WorkspaceRecord = {
    workspace_id: "ws-default",
    name: "Default Workspace",
    slug: "default-workspace",
    root_dir: "/tmp/eostage-workspace-default",
    scratch_root: "/tmp/eostage-workspace-default/.eostage/scratch",
    default_target_id: "local",
    manifest_sha256: "a1b2c3d4e5f60000",
    is_default: true,
    archived: false,
    created_at: now,
    updated_at: now,
  };
  const defaultDetail: WorkspaceDetailView = {
    workspace: defaultWorkspace,
    mounts: [],
    spatial_context: null,
    detected_python_envs: [
      { kind: "conda", name: "eostage-geo", python_version: "3.11.9", package_count: 84 },
      { kind: "venv", name: "system-python", python_version: "3.12.2", package_count: 42 },
    ],
    manifest_path: "/tmp/eostage-workspace-default/.eostage/workspace.toml",
    manifest_synced: true,
    active: true,
  };
  const workspaces = new Map<string, WorkspaceDetailView>();
  workspaces.set(defaultWorkspace.workspace_id, defaultDetail);
  return {
    activeWorkspaceId: defaultWorkspace.workspace_id,
    workspaces,
    lineageByWorkspace: new Map(),
    steerByRun: new Map(),
    constraintsBySession: new Map(),
    seq: 1,
  };
}

let mockStore: MockStore = createDefaultMockStore();

export function resetWorkspaceComputeMockState(): void {
  mockStore = createDefaultMockStore();
  clearWorkspaceComputeCache();
}

function toSummary(detail: WorkspaceDetailView): WorkspaceSummaryView {
  const roCount = detail.mounts.filter((m) => m.zone === "R").length;
  return {
    workspace: detail.workspace,
    mount_count: detail.mounts.length,
    ro_mount_count: roCount,
    has_spatial_context: Boolean(detail.spatial_context && detail.spatial_context.aoi_name),
    manifest_in_sync: detail.manifest_synced,
    active: detail.workspace.workspace_id === mockStore.activeWorkspaceId,
  };
}

function updateCacheFromDetail(detail: WorkspaceDetailView): void {
  cachedWorkspaceDetails.set(detail.workspace.workspace_id, detail);
  if (detail.active) {
    cachedActiveWorkspaceId = detail.workspace.workspace_id;
  }
}

// ---------------------------------------------------------------------------
// Workspace V2 API
// ---------------------------------------------------------------------------

export async function workspaceV2List(includeArchived = false): Promise<WorkspaceSummaryView[]> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2List) {
    const list = await agent.workspaceV2List(includeArchived);
    cachedWorkspaceList = list;
    const active = list.find((item) => item.active);
    if (active) cachedActiveWorkspaceId = active.workspace.workspace_id;
    return list;
  }
  const items = Array.from(mockStore.workspaces.values())
    .filter((d) => includeArchived || !d.workspace.archived)
    .map(toSummary);
  cachedWorkspaceList = items;
  return items;
}

export async function workspaceV2GetDetail(workspaceId: string): Promise<WorkspaceDetailView> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2GetDetail) {
    const detail = await agent.workspaceV2GetDetail(workspaceId);
    updateCacheFromDetail(detail);
    return detail;
  }
  const found = mockStore.workspaces.get(workspaceId);
  if (!found) {
    throw new Error(`Workspace not found: ${workspaceId}`);
  }
  const detail: WorkspaceDetailView = {
    ...found,
    active: found.workspace.workspace_id === mockStore.activeWorkspaceId,
  };
  updateCacheFromDetail(detail);
  return detail;
}

export async function workspaceV2Create(payload: WorkspaceCreatePayload): Promise<WorkspaceDetailView> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2Create) {
    const detail = await agent.workspaceV2Create(payload);
    updateCacheFromDetail(detail);
    cachedWorkspaceList = null;
    return detail;
  }
  const now = new Date().toISOString();
  const id = `ws-${mockStore.seq++}`;
  const slug = slugifyWorkspaceName(payload.name);
  const rootDir = payload.root_dir.trim();
  const scratchRoot = payload.scratch_root?.trim() || `${rootDir}/.eostage/scratch`;
  const record: WorkspaceRecord = {
    workspace_id: id,
    name: payload.name.trim(),
    slug,
    root_dir: rootDir,
    scratch_root: scratchRoot,
    default_target_id: payload.default_target_id ?? "local",
    manifest_sha256: "mocksha2560001",
    is_default: false,
    archived: false,
    created_at: now,
    updated_at: now,
  };
  const mounts: WorkspaceDataMountView[] = (payload.initial_mounts ?? []).map((m, idx) => ({
    mount: {
      mount_id: `mnt-${id}-${idx + 1}`,
      workspace_id: id,
      alias: m.alias,
      uri: m.uri_or_path,
      access_mode: m.access_mode ?? "read_only_mount",
      media_hint: m.media_hint ?? null,
      note: m.note ?? "",
      created_at: now,
      updated_at: now,
    },
    resolved_local_path: m.uri_or_path,
    exists_on_disk: true,
    zone: (m.access_mode ?? "read_only_mount") === "scratch_root" ? "W" : "R",
  }));
  const spatial: WorkspaceSpatialContext | null = payload.initial_spatial
    ? {
        workspace_id: id,
        aoi_name: payload.initial_spatial.aoi_name,
        aoi_bbox_json: payload.initial_spatial.bbox_wgs84
          ? JSON.stringify(payload.initial_spatial.bbox_wgs84)
          : null,
        aoi_geometry_json: payload.initial_spatial.aoi_geometry_json ?? null,
        time_range_json: payload.initial_spatial.time_range
          ? JSON.stringify(payload.initial_spatial.time_range)
          : null,
        active_basemap: payload.initial_spatial.active_basemap ?? "osm",
        viewport_json: payload.initial_spatial.viewport_json ?? null,
        extra_context_json: "{}",
        updated_at: now,
      }
    : null;
  const detail: WorkspaceDetailView = {
    workspace: record,
    mounts,
    spatial_context: spatial,
    detected_python_envs: [
      { kind: "conda", name: payload.initial_conda_env ?? "eostage-geo", python_version: "3.11.9", package_count: 84 },
    ],
    manifest_path: `${rootDir}/.eostage/workspace.toml`,
    manifest_synced: true,
    active: false,
  };
  mockStore.workspaces.set(id, detail);
  updateCacheFromDetail(detail);
  cachedWorkspaceList = null;
  return detail;
}

export async function workspaceV2Update(payload: WorkspaceUpdatePayload): Promise<WorkspaceDetailView> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2Update) {
    const detail = await agent.workspaceV2Update(payload);
    updateCacheFromDetail(detail);
    cachedWorkspaceList = null;
    return detail;
  }
  const existing = mockStore.workspaces.get(payload.workspace_id);
  if (!existing) throw new Error(`Workspace not found: ${payload.workspace_id}`);
  const updated: WorkspaceDetailView = {
    ...existing,
    workspace: {
      ...existing.workspace,
      name: payload.name ?? existing.workspace.name,
      default_target_id: payload.default_target_id ?? existing.workspace.default_target_id,
      updated_at: new Date().toISOString(),
    },
  };
  mockStore.workspaces.set(payload.workspace_id, updated);
  updateCacheFromDetail(updated);
  cachedWorkspaceList = null;
  return updated;
}

export async function workspaceV2Archive(workspaceId: string, archived = true): Promise<WorkspaceRecord> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2Archive) {
    const rec = await agent.workspaceV2Archive(workspaceId, archived);
    cachedWorkspaceList = null;
    cachedWorkspaceDetails.delete(workspaceId);
    return rec;
  }
  const existing = mockStore.workspaces.get(workspaceId);
  if (!existing) throw new Error(`Workspace not found: ${workspaceId}`);
  const rec: WorkspaceRecord = { ...existing.workspace, archived };
  mockStore.workspaces.set(workspaceId, { ...existing, workspace: rec });
  cachedWorkspaceList = null;
  return rec;
}

export async function workspaceV2Delete(workspaceId: string): Promise<void> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2Delete) {
    await agent.workspaceV2Delete(workspaceId);
    cachedWorkspaceList = null;
    cachedWorkspaceDetails.delete(workspaceId);
    return;
  }
  mockStore.workspaces.delete(workspaceId);
  cachedWorkspaceList = null;
  cachedWorkspaceDetails.delete(workspaceId);
}

export async function workspaceV2SelectActive(workspaceId: string): Promise<WorkspaceDetailView> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2SelectActive) {
    const detail = await agent.workspaceV2SelectActive(workspaceId);
    updateCacheFromDetail(detail);
    cachedWorkspaceList = null;
    return detail;
  }
  const existing = mockStore.workspaces.get(workspaceId);
  if (!existing) throw new Error(`Workspace not found: ${workspaceId}`);
  mockStore.activeWorkspaceId = workspaceId;
  for (const [id, detail] of mockStore.workspaces.entries()) {
    mockStore.workspaces.set(id, { ...detail, active: id === workspaceId });
  }
  const activeDetail = mockStore.workspaces.get(workspaceId)!;
  updateCacheFromDetail(activeDetail);
  cachedWorkspaceList = null;
  return activeDetail;
}

export async function workspaceV2MountsList(workspaceId: string): Promise<WorkspaceDataMountView[]> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2MountsList) {
    return agent.workspaceV2MountsList(workspaceId);
  }
  return mockStore.workspaces.get(workspaceId)?.mounts ?? [];
}

export async function workspaceV2MountUpsert(
  payload: WorkspaceMountUpsertPayload,
): Promise<WorkspaceDataMountView> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2MountUpsert) {
    const view = await agent.workspaceV2MountUpsert(payload);
    cachedWorkspaceDetails.delete(payload.workspace_id);
    cachedWorkspaceList = null;
    return view;
  }
  const aliasErr = validateMountAlias(payload.alias);
  if (aliasErr === "reserved_scratch") {
    throw new Error("Alias 'scratch' is reserved for Zone W.");
  }
  const existing = mockStore.workspaces.get(payload.workspace_id);
  if (!existing) throw new Error(`Workspace not found: ${payload.workspace_id}`);
  const now = new Date().toISOString();
  const mode = payload.access_mode ?? "read_only_mount";
  const view: WorkspaceDataMountView = {
    mount: {
      mount_id: `mnt-${mockStore.seq++}`,
      workspace_id: payload.workspace_id,
      alias: payload.alias.trim(),
      uri: payload.uri_or_path.trim(),
      access_mode: mode,
      media_hint: payload.media_hint ?? null,
      note: payload.note ?? "",
      created_at: now,
      updated_at: now,
    },
    resolved_local_path: payload.uri_or_path.trim(),
    exists_on_disk: true,
    zone: mode === "scratch_root" ? "W" : "R",
  };
  const filtered = existing.mounts.filter((m) => m.mount.alias !== view.mount.alias);
  const updated: WorkspaceDetailView = { ...existing, mounts: [...filtered, view] };
  mockStore.workspaces.set(payload.workspace_id, updated);
  updateCacheFromDetail(updated);
  cachedWorkspaceList = null;
  return view;
}

export async function workspaceV2MountRemove(
  workspaceId: string,
  aliasOrMountId: string,
): Promise<boolean> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2MountRemove) {
    const removed = await agent.workspaceV2MountRemove(workspaceId, aliasOrMountId);
    cachedWorkspaceDetails.delete(workspaceId);
    cachedWorkspaceList = null;
    return removed;
  }
  const existing = mockStore.workspaces.get(workspaceId);
  if (!existing) return false;
  const nextMounts = existing.mounts.filter(
    (m) => m.mount.alias !== aliasOrMountId && m.mount.mount_id !== aliasOrMountId,
  );
  const removed = nextMounts.length !== existing.mounts.length;
  mockStore.workspaces.set(workspaceId, { ...existing, mounts: nextMounts });
  cachedWorkspaceDetails.delete(workspaceId);
  cachedWorkspaceList = null;
  return removed;
}

export async function workspaceV2SpatialSave(
  workspaceId: string,
  spatial: WorkspaceSpatialUpdatePayload,
): Promise<WorkspaceSpatialContext> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2SpatialSave) {
    const saved = await agent.workspaceV2SpatialSave(workspaceId, spatial);
    cachedWorkspaceDetails.delete(workspaceId);
    cachedWorkspaceList = null;
    return saved;
  }
  const existing = mockStore.workspaces.get(workspaceId);
  if (!existing) throw new Error(`Workspace not found: ${workspaceId}`);
  const ctx: WorkspaceSpatialContext = {
    workspace_id: workspaceId,
    aoi_name: spatial.aoi_name,
    aoi_bbox_json: spatial.bbox_wgs84 ? JSON.stringify(spatial.bbox_wgs84) : null,
    aoi_geometry_json: spatial.aoi_geometry_json ?? null,
    time_range_json: spatial.time_range ? JSON.stringify(spatial.time_range) : null,
    active_basemap: spatial.active_basemap ?? "osm",
    viewport_json: spatial.viewport_json ?? null,
    extra_context_json: "{}",
    updated_at: new Date().toISOString(),
  };
  mockStore.workspaces.set(workspaceId, { ...existing, spatial_context: ctx });
  cachedWorkspaceDetails.delete(workspaceId);
  cachedWorkspaceList = null;
  return ctx;
}

export async function workspaceV2SyncManifest(workspaceId: string): Promise<WorkspaceDetailView> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2SyncManifest) {
    const detail = await agent.workspaceV2SyncManifest(workspaceId);
    updateCacheFromDetail(detail);
    cachedWorkspaceList = null;
    return detail;
  }
  const existing = mockStore.workspaces.get(workspaceId);
  if (!existing) throw new Error(`Workspace not found: ${workspaceId}`);
  const synced: WorkspaceDetailView = { ...existing, manifest_synced: true };
  mockStore.workspaces.set(workspaceId, synced);
  updateCacheFromDetail(synced);
  cachedWorkspaceList = null;
  return synced;
}

export async function workspaceV2ListPythonEnvs(workspaceId?: string | null): Promise<PythonEnvView[]> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2ListPythonEnvs) {
    return agent.workspaceV2ListPythonEnvs(workspaceId ?? null);
  }
  const detail = workspaceId ? mockStore.workspaces.get(workspaceId) : undefined;
  return (
    detail?.detected_python_envs ?? [
      { kind: "conda", name: "eostage-geo", python_version: "3.11.9", package_count: 84 },
    ]
  );
}

export async function workspaceV2PickDirectory(
  title?: string | null,
  defaultPath?: string | null,
): Promise<string | null> {
  const agent = tryGetAgentBridge();
  if (agent?.workspaceV2PickDirectory) {
    return agent.workspaceV2PickDirectory(title ?? null, defaultPath ?? null);
  }
  return defaultPath ?? null;
}

// ---------------------------------------------------------------------------
// GeoCompute Provenance & Lineage API
// ---------------------------------------------------------------------------

export async function computeReadRunManifest(
  workspaceId: string,
  runId: string,
): Promise<RunManifestView> {
  const agent = tryGetAgentBridge();
  if (agent?.computeReadRunManifest) {
    return agent.computeReadRunManifest(workspaceId, runId);
  }
  const entries = mockStore.lineageByWorkspace.get(workspaceId) ?? [];
  const entry = entries.find((e) => e.run_id === runId) ?? null;
  if (!entry) {
    throw new Error(`Run manifest not found: ${runId}`);
  }
  return {
    workspace_id: workspaceId,
    run_id: runId,
    manifest: { run_id: runId, workspace_id: workspaceId, script: entry.script.rel_path },
    lineage_entry: entry,
    chain_verified: true,
    repro_script: `#!/usr/bin/env python3\n# Repro script for ${runId}\n`,
  };
}

export async function computeReadWorkspaceLineage(
  workspaceId: string,
  limit?: number | null,
): Promise<WorkspaceLineageView> {
  const agent = tryGetAgentBridge();
  if (agent?.computeReadWorkspaceLineage) {
    return agent.computeReadWorkspaceLineage(workspaceId, limit ?? null);
  }
  const entries = mockStore.lineageByWorkspace.get(workspaceId) ?? [];
  const sliced = typeof limit === "number" && limit > 0 ? entries.slice(-limit) : entries;
  return {
    workspace_id: workspaceId,
    entries: sliced,
    total_entries: entries.length,
    chain_verified: true,
    chain_error: null,
  };
}

export async function computeVerifyLineageChain(workspaceId: string): Promise<LineageVerifyView> {
  const agent = tryGetAgentBridge();
  if (agent?.computeVerifyLineageChain) {
    return agent.computeVerifyLineageChain(workspaceId);
  }
  const entries = mockStore.lineageByWorkspace.get(workspaceId) ?? [];
  return {
    workspace_id: workspaceId,
    verified: true,
    entry_count: entries.length,
    error: null,
  };
}

export async function computeReadQuicklookDataUrl(
  workspaceId: string,
  pngRelPath: string,
): Promise<QuicklookDataUrlView> {
  const agent = tryGetAgentBridge();
  if (agent?.computeReadQuicklookDataUrl) {
    return agent.computeReadQuicklookDataUrl(workspaceId, pngRelPath);
  }
  throw new Error(`Quicklook unavailable in browser mode: ${pngRelPath}`);
}

export async function computeExportReproScript(
  workspaceId: string,
  runId: string,
): Promise<ReproScriptExportView> {
  const agent = tryGetAgentBridge();
  if (agent?.computeExportReproScript) {
    return agent.computeExportReproScript(workspaceId, runId);
  }
  const entries = mockStore.lineageByWorkspace.get(workspaceId) ?? [];
  const entry = entries.find((e) => e.run_id === runId);
  if (!entry) {
    throw new Error(`Run not found for repro export: ${runId}`);
  }
  return {
    workspace_id: workspaceId,
    run_id: runId,
    filename: `repro_${runId}.py`,
    python_script: `#!/usr/bin/env python3\n# Standalone repro for ${runId}\n`,
    script_sha256: entry.script.sha256,
    embedded_source: true,
  };
}

// ---------------------------------------------------------------------------
// SteerQueue & Pinned Constraints API
// ---------------------------------------------------------------------------

export async function agentRunSteer(
  sessionId: string,
  runId: string,
  channel: SteerChannel,
  text: string,
  optimisticId?: string | null,
): Promise<SteerItem> {
  const agent = tryGetAgentBridge();
  if (agent?.runSteer) {
    return agent.runSteer(sessionId, runId, channel, text, optimisticId ?? null);
  }
  const key = `${sessionId}:${runId}`;
  const item: SteerItem = {
    steer_id: `steer-${mockStore.seq++}`,
    channel,
    text,
    optimistic_id: optimisticId ?? null,
    enqueued_at_ms: Date.now(),
  };
  const list = mockStore.steerByRun.get(key) ?? [];
  mockStore.steerByRun.set(key, [...list, item]);
  return item;
}

export async function agentRunSteerList(
  sessionId: string,
  runId: string,
  channel?: SteerChannel | null,
): Promise<SteerItem[]> {
  const agent = tryGetAgentBridge();
  if (agent?.runSteerList) {
    return agent.runSteerList(sessionId, runId, channel ?? null);
  }
  const key = `${sessionId}:${runId}`;
  const list = mockStore.steerByRun.get(key) ?? [];
  return channel ? list.filter((item) => item.channel === channel) : list;
}

export async function agentRunSteerWithdraw(
  sessionId: string,
  runId: string,
  steerId: string,
): Promise<boolean> {
  const agent = tryGetAgentBridge();
  if (agent?.runSteerWithdraw) {
    return agent.runSteerWithdraw(sessionId, runId, steerId);
  }
  const key = `${sessionId}:${runId}`;
  const list = mockStore.steerByRun.get(key) ?? [];
  const next = list.filter((item) => item.steer_id !== steerId);
  mockStore.steerByRun.set(key, next);
  return next.length !== list.length;
}

export async function agentRunSteerClear(
  sessionId: string,
  runId: string,
  channel?: SteerChannel | null,
): Promise<number> {
  const agent = tryGetAgentBridge();
  if (agent?.runSteerClear) {
    return agent.runSteerClear(sessionId, runId, channel ?? null);
  }
  const key = `${sessionId}:${runId}`;
  const list = mockStore.steerByRun.get(key) ?? [];
  if (!channel) {
    mockStore.steerByRun.set(key, []);
    return list.length;
  }
  const kept = list.filter((item) => item.channel !== channel);
  mockStore.steerByRun.set(key, kept);
  return list.length - kept.length;
}

export async function agentSessionPinnedConstraintsList(
  sessionId: string,
): Promise<PinnedConstraint[]> {
  const agent = tryGetAgentBridge();
  if (agent?.sessionPinnedConstraintsList) {
    return agent.sessionPinnedConstraintsList(sessionId);
  }
  return mockStore.constraintsBySession.get(sessionId) ?? [];
}

export async function agentSessionPinnedConstraintsUpsert(
  sessionId: string,
  constraint: PinnedConstraint,
): Promise<PinnedConstraint[]> {
  const agent = tryGetAgentBridge();
  if (agent?.sessionPinnedConstraintsUpsert) {
    return agent.sessionPinnedConstraintsUpsert(sessionId, constraint);
  }
  const list = mockStore.constraintsBySession.get(sessionId) ?? [];
  const next = [...list.filter((c) => c.constraint_id !== constraint.constraint_id), constraint];
  mockStore.constraintsBySession.set(sessionId, next);
  return next;
}

export async function agentSessionPinnedConstraintsRemove(
  sessionId: string,
  constraintId: string,
): Promise<PinnedConstraint[]> {
  const agent = tryGetAgentBridge();
  if (agent?.sessionPinnedConstraintsRemove) {
    return agent.sessionPinnedConstraintsRemove(sessionId, constraintId);
  }
  const list = mockStore.constraintsBySession.get(sessionId) ?? [];
  const next = list.filter((c) => c.constraint_id !== constraintId);
  mockStore.constraintsBySession.set(sessionId, next);
  return next;
}
