/**
 * Cache-first facade & clean non-Tauri browser/mock fallback for Workspace V2,
 * GeoCompute Provenance/Lineage, SteerQueue, and Pinned Constraints.
 *
 * When running inside Tauri (`bridge.kind === "tauri"`), calls route strictly to
 * the Rust IPC backend and fail closed on errors or missing handlers (never
 * silently falling back to `mockStore`). In non-Tauri unit/browser mode,
 * deterministic in-memory state is used so UI components and interaction tests
 * run without Tauri.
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
  ReproScriptSaveResult,
  LineageBundleExportResult,
  SteerChannel,
  SteerItem,
  PinnedConstraint,
  LineageEntry,
} from "../shell/api/workspaceComputeTypes.ts";

function resolveBridgeState(): { isTauri: boolean; agent: DesktopAgentBridge | null } {
  try {
    const bridge = getDesktopShellBridge();
    return {
      isTauri: bridge.kind === "tauri",
      agent: bridge.agent ?? null,
    };
  } catch {
    return { isTauri: false, agent: null };
  }
}

function assertNotTauriFallback(isTauri: boolean, methodName: string): void {
  if (isTauri) {
    throw new Error(`Tauri desktop bridge method unavailable: ${methodName}`);
  }
}

/**
 * Deterministic 8-hex fallback hash for non-ASCII workspace names, mirroring
 * Rust `derive_slug` (`ws-<8 hex>` when no ASCII alphanumerics exist).
 */
function fnv1aHex8(input: string): string {
  let hash = 0x811c9dc5;
  for (let i = 0; i < input.length; i += 1) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return (hash >>> 0).toString(16).padStart(8, "0");
}

/**
 * Mirrors Rust `workspace_commands::derive_slug` (ASCII alphanumeric lowercase,
 * non-ASCII-alphanumeric runs collapsed to `-`, max 80 chars, `ws-<8hex>` fallback).
 */
export function slugifyWorkspaceName(name: string): string {
  let slug = "";
  let prevDash = false;
  for (const ch of name.trim()) {
    if (/^[A-Za-z0-9]$/.test(ch)) {
      slug += ch.toLowerCase();
      prevDash = false;
    } else if (!prevDash && slug.length > 0) {
      slug += "-";
      prevDash = true;
    }
  }
  const trimmed = slug.replace(/^-+|-+$/g, "");
  if (!trimmed) {
    return `ws-${fnv1aHex8(name)}`;
  }
  if (trimmed.length > 80) {
    return trimmed.slice(0, 80).replace(/-+$/g, "");
  }
  return trimmed;
}

/**
 * Mirrors Rust `workspace_commands::validate_mount_alias_input`:
 * `^[A-Za-z0-9_-]{1,64}$`, excluding case-insensitive `"scratch"`.
 */
export function validateMountAlias(
  alias: string,
): "empty" | "reserved_scratch" | "invalid_chars" | null {
  const trimmed = alias.trim();
  if (!trimmed) return "empty";
  if (trimmed.length > 64 || !/^[A-Za-z0-9_-]{1,64}$/.test(trimmed)) {
    return "invalid_chars";
  }
  if (trimmed.toLowerCase() === "scratch") return "reserved_scratch";
  return null;
}

/**
 * Middle-truncates long file paths while preserving both prefix and leaf filename.
 */
export function middleTruncatePath(raw: string, maxLen = 52): string {
  if (!raw || raw.length <= maxLen) return raw;
  const keepStart = Math.max(10, Math.floor((maxLen - 1) * 0.42));
  const keepEnd = Math.max(12, maxLen - 1 - keepStart);
  return `${raw.slice(0, keepStart)}…${raw.slice(raw.length - keepEnd)}`;
}

export interface PythonEnvLabelInput {
  kind?: string | null;
  name?: string | null;
  python_version?: string | null;
}

/**
 * Formats the identity portion of a Python environment (`kind · name`),
 * deduplicating identical `kind` and `name` (e.g. `system` + `system` -> `system`).
 */
export function formatPythonEnvIdentity(env: PythonEnvLabelInput): string {
  const kind = (env.kind ?? "").trim();
  const name = (env.name ?? "").trim();
  if (kind && name) {
    if (kind.toLowerCase() === name.toLowerCase()) {
      return name;
    }
    return `${kind} · ${name}`;
  }
  return name || kind;
}

/**
 * Formats a detected Python environment or GeoCompute `env_fingerprint` cleanly:
 * - Deduplicates identical `kind` and `name` (`system` + `system` -> `system`).
 * - Appends `(Python <version>)` ONLY when `python_version.trim()` is non-empty.
 */
export function formatPythonEnvLabel(env: PythonEnvLabelInput): string {
  const identity = formatPythonEnvIdentity(env);
  const rawVersion = (env.python_version ?? "").trim().replace(/^python\s+/i, "").trim();
  if (!identity) {
    return rawVersion ? `Python ${rawVersion}` : "";
  }
  return rawVersion ? `${identity} (Python ${rawVersion})` : identity;
}

/**
 * Builds a `WorkspaceSpatialUpdatePayload` for renaming the AOI while preserving
 * all existing spatial fields (`bbox_wgs84`, `aoi_geometry_json`, `preferred_crs`,
 * `time_range`, `active_basemap`, `viewport_json`) from the current context.
 */
export function buildSpatialRenamePayload(
  existing: WorkspaceSpatialContext | null | undefined,
  nextAoiName: string,
): WorkspaceSpatialUpdatePayload {
  const payload: WorkspaceSpatialUpdatePayload = {
    aoi_name: nextAoiName.trim(),
  };
  if (!existing) return payload;

  if (existing.aoi_bbox_json) {
    try {
      const parsed = JSON.parse(existing.aoi_bbox_json) as unknown;
      if (
        Array.isArray(parsed) &&
        parsed.length === 4 &&
        parsed.every((v) => typeof v === "number" && Number.isFinite(v))
      ) {
        payload.bbox_wgs84 = [parsed[0], parsed[1], parsed[2], parsed[3]];
      } else if (parsed && typeof parsed === "object") {
        const obj = parsed as Record<string, unknown>;
        const nums = [obj.west, obj.south, obj.east, obj.north];
        if (nums.every((v) => typeof v === "number" && Number.isFinite(v))) {
          payload.bbox_wgs84 = nums as [number, number, number, number];
        }
      }
    } catch {
      // leave omitted so backend preserves raw stored bbox_json
    }
  }

  if (existing.aoi_geometry_json) {
    payload.aoi_geometry_json = existing.aoi_geometry_json;
  }

  if (existing.time_range_json) {
    try {
      const parsed = JSON.parse(existing.time_range_json) as unknown;
      if (parsed && typeof parsed === "object") {
        const obj = parsed as Record<string, unknown>;
        if (typeof obj.start === "string" && typeof obj.end === "string") {
          payload.time_range = [obj.start, obj.end];
        }
      }
    } catch {
      // leave omitted so backend preserves raw stored time_range_json
    }
  }

  if (existing.extra_context_json) {
    try {
      const parsed = JSON.parse(existing.extra_context_json) as unknown;
      if (parsed && typeof parsed === "object") {
        const crs = (parsed as Record<string, unknown>).preferred_crs;
        if (typeof crs === "string" && crs.trim()) {
          payload.preferred_crs = crs.trim();
        }
      }
    } catch {
      // leave omitted so backend preserves raw stored extra_context_json
    }
  }

  if (existing.active_basemap && existing.active_basemap.trim()) {
    payload.active_basemap = existing.active_basemap.trim();
  }

  if (existing.viewport_json) {
    payload.viewport_json = existing.viewport_json;
  }

  return payload;
}

function buildMockSpatialContext(
  workspaceId: string,
  spatial: WorkspaceSpatialUpdatePayload,
  now: string,
  existing?: WorkspaceSpatialContext | null,
): WorkspaceSpatialContext {
  let extra: Record<string, unknown> = {};
  if (existing?.extra_context_json) {
    try {
      const parsed = JSON.parse(existing.extra_context_json) as unknown;
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        extra = { ...(parsed as Record<string, unknown>) };
      }
    } catch {
      extra = {};
    }
  }
  if (spatial.preferred_crs && spatial.preferred_crs.trim()) {
    extra.preferred_crs = spatial.preferred_crs.trim();
  }
  const trimmedName = spatial.aoi_name.trim();
  return {
    workspace_id: workspaceId,
    aoi_name: trimmedName || existing?.aoi_name || "",
    aoi_bbox_json: spatial.bbox_wgs84
      ? JSON.stringify({
          west: spatial.bbox_wgs84[0],
          south: spatial.bbox_wgs84[1],
          east: spatial.bbox_wgs84[2],
          north: spatial.bbox_wgs84[3],
          crs: "EPSG:4326",
        })
      : (existing?.aoi_bbox_json ?? null),
    aoi_geometry_json: spatial.aoi_geometry_json ?? existing?.aoi_geometry_json ?? null,
    time_range_json: spatial.time_range
      ? JSON.stringify({
          start: spatial.time_range[0].trim(),
          end: spatial.time_range[1].trim(),
        })
      : (existing?.time_range_json ?? null),
    active_basemap:
      (spatial.active_basemap && spatial.active_basemap.trim()) ||
      (existing?.active_basemap && existing.active_basemap.trim()) ||
      "osm",
    viewport_json: spatial.viewport_json ?? existing?.viewport_json ?? null,
    extra_context_json: JSON.stringify(extra),
    updated_at: now,
  };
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
    conda_env: null,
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2List) {
    const list = await agent.workspaceV2List(includeArchived);
    cachedWorkspaceList = list;
    const active = list.find((item) => item.active);
    if (active) cachedActiveWorkspaceId = active.workspace.workspace_id;
    return list;
  }
  assertNotTauriFallback(isTauri, "workspaceV2List");
  const items = Array.from(mockStore.workspaces.values())
    .filter((d) => includeArchived || !d.workspace.archived)
    .map(toSummary);
  cachedWorkspaceList = items;
  return items;
}

export async function workspaceV2GetDetail(workspaceId: string): Promise<WorkspaceDetailView> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2GetDetail) {
    const detail = await agent.workspaceV2GetDetail(workspaceId);
    updateCacheFromDetail(detail);
    return detail;
  }
  assertNotTauriFallback(isTauri, "workspaceV2GetDetail");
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2Create) {
    const detail = await agent.workspaceV2Create(payload);
    updateCacheFromDetail(detail);
    cachedWorkspaceList = null;
    return detail;
  }
  assertNotTauriFallback(isTauri, "workspaceV2Create");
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
    ? buildMockSpatialContext(id, payload.initial_spatial, now)
    : null;
  const detail: WorkspaceDetailView = {
    workspace: record,
    mounts,
    spatial_context: spatial,
    detected_python_envs: [
      { kind: "conda", name: payload.initial_conda_env ?? "eostage-geo", python_version: "3.11.9", package_count: 84 },
    ],
    conda_env: payload.initial_conda_env?.trim() || null,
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2Update) {
    const detail = await agent.workspaceV2Update(payload);
    updateCacheFromDetail(detail);
    cachedWorkspaceList = null;
    return detail;
  }
  assertNotTauriFallback(isTauri, "workspaceV2Update");
  const existing = mockStore.workspaces.get(payload.workspace_id);
  if (!existing) throw new Error(`Workspace not found: ${payload.workspace_id}`);
  const nextName = payload.name?.trim() || existing.workspace.name;
  const nextCondaEnv =
    payload.conda_env !== undefined
      ? payload.conda_env?.trim() || null
      : (existing.conda_env ?? null);
  const updated: WorkspaceDetailView = {
    ...existing,
    conda_env: nextCondaEnv,
    workspace: {
      ...existing.workspace,
      name: nextName,
      slug: payload.name ? slugifyWorkspaceName(nextName) : existing.workspace.slug,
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2Archive) {
    const rec = await agent.workspaceV2Archive(workspaceId, archived);
    cachedWorkspaceList = null;
    cachedWorkspaceDetails.delete(workspaceId);
    return rec;
  }
  assertNotTauriFallback(isTauri, "workspaceV2Archive");
  const existing = mockStore.workspaces.get(workspaceId);
  if (!existing) throw new Error(`Workspace not found: ${workspaceId}`);
  const rec: WorkspaceRecord = { ...existing.workspace, archived };
  mockStore.workspaces.set(workspaceId, { ...existing, workspace: rec });
  cachedWorkspaceList = null;
  return rec;
}

export async function workspaceV2Delete(workspaceId: string): Promise<void> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2Delete) {
    await agent.workspaceV2Delete(workspaceId);
    cachedWorkspaceList = null;
    cachedWorkspaceDetails.delete(workspaceId);
    return;
  }
  assertNotTauriFallback(isTauri, "workspaceV2Delete");
  mockStore.workspaces.delete(workspaceId);
  cachedWorkspaceList = null;
  cachedWorkspaceDetails.delete(workspaceId);
}

export async function workspaceV2SelectActive(workspaceId: string): Promise<WorkspaceDetailView> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2SelectActive) {
    const detail = await agent.workspaceV2SelectActive(workspaceId);
    updateCacheFromDetail(detail);
    cachedWorkspaceList = null;
    return detail;
  }
  assertNotTauriFallback(isTauri, "workspaceV2SelectActive");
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

let sessionWorkspaceSyncSeq = 0;

/**
 * Synchronizes the active Workspace V2 selection with the active session's
 * `workspace_id`.
 * - If `workspaceId` matches a non-archived V2 project, activates it.
 * - If `workspaceId` is `null` (standalone chat / new chat / legacy-only
 *   project) and a non-default V2 project is currently active, reverts to the
 *   V2 default workspace (`is_default === true`).
 */
export async function syncActiveWorkspaceV2ForSession(
  workspaceId: string | null | undefined,
): Promise<string | null> {
  const reqSeq = ++sessionWorkspaceSyncSeq;
  try {
    const list = await workspaceV2List(false);
    if (reqSeq !== sessionWorkspaceSyncSeq) return null;
    const currentActive = list.find((item) => item.active) ?? null;
    const trimmed = typeof workspaceId === "string" ? workspaceId.trim() : "";
    const target = trimmed
      ? list.find((item) => item.workspace.workspace_id === trimmed) ?? null
      : null;

    if (target) {
      if (currentActive?.workspace.workspace_id !== target.workspace.workspace_id) {
        await workspaceV2SelectActive(target.workspace.workspace_id);
        if (reqSeq !== sessionWorkspaceSyncSeq) return null;
        if (typeof window !== "undefined") {
          window.dispatchEvent(new Event("agent:workspace-sync"));
        }
      }
      return target.workspace.workspace_id;
    }

    const defaultWs = list.find((item) => item.workspace.is_default) ?? null;
    if (defaultWs && currentActive && !currentActive.workspace.is_default) {
      await workspaceV2SelectActive(defaultWs.workspace.workspace_id);
      if (reqSeq !== sessionWorkspaceSyncSeq) return null;
      if (typeof window !== "undefined") {
        window.dispatchEvent(new Event("agent:workspace-sync"));
      }
      return defaultWs.workspace.workspace_id;
    }

    return currentActive?.workspace.workspace_id ?? defaultWs?.workspace.workspace_id ?? null;
  } catch {
    return null;
  }
}

export async function workspaceV2MountsList(workspaceId: string): Promise<WorkspaceDataMountView[]> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2MountsList) {
    return agent.workspaceV2MountsList(workspaceId);
  }
  assertNotTauriFallback(isTauri, "workspaceV2MountsList");
  return mockStore.workspaces.get(workspaceId)?.mounts ?? [];
}

export async function workspaceV2MountUpsert(
  payload: WorkspaceMountUpsertPayload,
): Promise<WorkspaceDataMountView> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2MountUpsert) {
    const view = await agent.workspaceV2MountUpsert(payload);
    cachedWorkspaceDetails.delete(payload.workspace_id);
    cachedWorkspaceList = null;
    return view;
  }
  assertNotTauriFallback(isTauri, "workspaceV2MountUpsert");
  const aliasErr = validateMountAlias(payload.alias);
  if (aliasErr === "reserved_scratch") {
    throw new Error("Alias 'scratch' is reserved for Zone W.");
  }
  if (aliasErr === "invalid_chars" || aliasErr === "empty") {
    throw new Error("Mount alias must match ^[A-Za-z0-9_-]{1,64}$.");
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2MountRemove) {
    const removed = await agent.workspaceV2MountRemove(workspaceId, aliasOrMountId);
    cachedWorkspaceDetails.delete(workspaceId);
    cachedWorkspaceList = null;
    return removed;
  }
  assertNotTauriFallback(isTauri, "workspaceV2MountRemove");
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2SpatialSave) {
    const saved = await agent.workspaceV2SpatialSave(workspaceId, spatial);
    cachedWorkspaceDetails.delete(workspaceId);
    cachedWorkspaceList = null;
    return saved;
  }
  assertNotTauriFallback(isTauri, "workspaceV2SpatialSave");
  const existing = mockStore.workspaces.get(workspaceId);
  if (!existing) throw new Error(`Workspace not found: ${workspaceId}`);
  const ctx = buildMockSpatialContext(
    workspaceId,
    spatial,
    new Date().toISOString(),
    existing.spatial_context,
  );
  mockStore.workspaces.set(workspaceId, { ...existing, spatial_context: ctx });
  cachedWorkspaceDetails.delete(workspaceId);
  cachedWorkspaceList = null;
  return ctx;
}

export async function workspaceV2SyncManifest(workspaceId: string): Promise<WorkspaceDetailView> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2SyncManifest) {
    const detail = await agent.workspaceV2SyncManifest(workspaceId);
    updateCacheFromDetail(detail);
    cachedWorkspaceList = null;
    return detail;
  }
  assertNotTauriFallback(isTauri, "workspaceV2SyncManifest");
  const existing = mockStore.workspaces.get(workspaceId);
  if (!existing) throw new Error(`Workspace not found: ${workspaceId}`);
  const synced: WorkspaceDetailView = { ...existing, manifest_synced: true };
  mockStore.workspaces.set(workspaceId, synced);
  updateCacheFromDetail(synced);
  cachedWorkspaceList = null;
  return synced;
}

export async function workspaceV2ListPythonEnvs(workspaceId?: string | null): Promise<PythonEnvView[]> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2ListPythonEnvs) {
    return agent.workspaceV2ListPythonEnvs(workspaceId ?? null);
  }
  assertNotTauriFallback(isTauri, "workspaceV2ListPythonEnvs");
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.workspaceV2PickDirectory) {
    return agent.workspaceV2PickDirectory(title ?? null, defaultPath ?? null);
  }
  assertNotTauriFallback(isTauri, "workspaceV2PickDirectory");
  return defaultPath ?? null;
}

// ---------------------------------------------------------------------------
// GeoCompute Provenance & Lineage API
// ---------------------------------------------------------------------------

export async function computeReadRunManifest(
  workspaceId: string,
  runId: string,
): Promise<RunManifestView> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.computeReadRunManifest) {
    return agent.computeReadRunManifest(workspaceId, runId);
  }
  assertNotTauriFallback(isTauri, "computeReadRunManifest");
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.computeReadWorkspaceLineage) {
    return agent.computeReadWorkspaceLineage(workspaceId, limit ?? null);
  }
  assertNotTauriFallback(isTauri, "computeReadWorkspaceLineage");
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.computeVerifyLineageChain) {
    return agent.computeVerifyLineageChain(workspaceId);
  }
  assertNotTauriFallback(isTauri, "computeVerifyLineageChain");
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.computeReadQuicklookDataUrl) {
    return agent.computeReadQuicklookDataUrl(workspaceId, pngRelPath);
  }
  assertNotTauriFallback(isTauri, "computeReadQuicklookDataUrl");
  throw new Error(`Quicklook unavailable in browser mode: ${pngRelPath}`);
}

export async function computeExportReproScript(
  workspaceId: string,
  runId: string,
): Promise<ReproScriptExportView> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.computeExportReproScript) {
    return agent.computeExportReproScript(workspaceId, runId);
  }
  assertNotTauriFallback(isTauri, "computeExportReproScript");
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

export async function computeSaveReproScript(
  workspaceId: string,
  runId: string,
): Promise<ReproScriptSaveResult> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.computeSaveReproScript) {
    return agent.computeSaveReproScript(workspaceId, runId);
  }
  assertNotTauriFallback(isTauri, "computeSaveReproScript");
  const exported = await computeExportReproScript(workspaceId, runId);
  return {
    ok: true,
    cancelled: false,
    destination: exported.filename,
    bytes_written: exported.python_script.length,
  };
}

export async function computeExportLineageBundle(
  workspaceId: string,
  runId?: string | null,
  outputDir?: string | null,
): Promise<LineageBundleExportResult> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.computeExportLineageBundle) {
    return agent.computeExportLineageBundle(workspaceId, runId ?? null, outputDir ?? null);
  }
  assertNotTauriFallback(isTauri, "computeExportLineageBundle");
  const entries = mockStore.lineageByWorkspace.get(workspaceId) ?? [];
  const filtered = runId ? entries.filter((e) => e.run_id === runId) : entries;
  if (filtered.length === 0) {
    throw new Error(`No lineage entries found for workspace ${workspaceId}`);
  }
  const baseDir = outputDir?.trim() || `/tmp/eostage-lineage-${workspaceId}`;
  return {
    ok: true,
    cancelled: false,
    workspace_id: workspaceId,
    run_id: runId ?? null,
    out_dir: baseDir,
    prov_jsonld_path: `${baseDir}/provenance/prov.jsonld`,
    stac_processing_path: `${baseDir}/provenance/stac_processing.json`,
    repro_manifest_path: `${baseDir}/repro_manifest.json`,
    mounts_example_path: `${baseDir}/mounts.example.json`,
    reproduce_py_path: `${baseDir}/reproduce.py`,
    reproduce_sh_path: `${baseDir}/reproduce.sh`,
    copied_scripts: filtered.map((e) => e.script.rel_path),
    entry_count: filtered.length,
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.runSteer) {
    return agent.runSteer(sessionId, runId, channel, text, optimisticId ?? null);
  }
  assertNotTauriFallback(isTauri, "runSteer");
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.runSteerList) {
    return agent.runSteerList(sessionId, runId, channel ?? null);
  }
  assertNotTauriFallback(isTauri, "runSteerList");
  const key = `${sessionId}:${runId}`;
  const list = mockStore.steerByRun.get(key) ?? [];
  return channel ? list.filter((item) => item.channel === channel) : list;
}

export async function agentRunSteerWithdraw(
  sessionId: string,
  runId: string,
  steerId: string,
): Promise<boolean> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.runSteerWithdraw) {
    return agent.runSteerWithdraw(sessionId, runId, steerId);
  }
  assertNotTauriFallback(isTauri, "runSteerWithdraw");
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.runSteerClear) {
    return agent.runSteerClear(sessionId, runId, channel ?? null);
  }
  assertNotTauriFallback(isTauri, "runSteerClear");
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
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.sessionPinnedConstraintsList) {
    return agent.sessionPinnedConstraintsList(sessionId);
  }
  assertNotTauriFallback(isTauri, "sessionPinnedConstraintsList");
  return mockStore.constraintsBySession.get(sessionId) ?? [];
}

export async function agentSessionPinnedConstraintsUpsert(
  sessionId: string,
  constraint: PinnedConstraint,
): Promise<PinnedConstraint[]> {
  const { isTauri, agent } = resolveBridgeState();
  const normalized: PinnedConstraint = {
    id: constraint.id.trim(),
    text: constraint.text.trim(),
    scope: constraint.scope?.trim() || "session",
    created_at: constraint.created_at || new Date().toISOString(),
  };
  if (agent?.sessionPinnedConstraintsUpsert) {
    return agent.sessionPinnedConstraintsUpsert(sessionId, normalized);
  }
  assertNotTauriFallback(isTauri, "sessionPinnedConstraintsUpsert");
  const list = mockStore.constraintsBySession.get(sessionId) ?? [];
  const next = [...list.filter((c) => c.id !== normalized.id), normalized];
  mockStore.constraintsBySession.set(sessionId, next);
  return next;
}

export async function agentSessionPinnedConstraintsRemove(
  sessionId: string,
  constraintId: string,
): Promise<PinnedConstraint[]> {
  const { isTauri, agent } = resolveBridgeState();
  if (agent?.sessionPinnedConstraintsRemove) {
    return agent.sessionPinnedConstraintsRemove(sessionId, constraintId);
  }
  assertNotTauriFallback(isTauri, "sessionPinnedConstraintsRemove");
  const list = mockStore.constraintsBySession.get(sessionId) ?? [];
  const next = list.filter((c) => c.id !== constraintId);
  mockStore.constraintsBySession.set(sessionId, next);
  return next;
}
