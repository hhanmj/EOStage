import React, { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  AlertTriangle,
  Archive,
  ArchiveRestore,
  CheckCircle2,
  ChevronDown,
  FolderLock,
  FolderOpen,
  HardDrive,
  Layers,
  Plus,
  RefreshCw,
  Save,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { t } from "../../../i18n/index.ts";
import { revealLocalDirectory } from "../../../lib/bridge.ts";
import { getDesktopShellBridge, isTauriDesktopHost } from "../../../lib/desktopShellBridge.ts";
import { notifySessionsChanged } from "../useSessionOrganizer.ts";
import {
  buildSpatialRenamePayload,
  formatPythonEnvIdentity,
  formatPythonEnvLabel,
  middleTruncatePath,
  validateMountAlias,
  workspaceV2Archive,
  workspaceV2Delete,
  workspaceV2GetDetail,
  workspaceV2ListPythonEnvs,
  workspaceV2MountRemove,
  workspaceV2MountUpsert,
  workspaceV2PickDirectory,
  workspaceV2SpatialSave,
  workspaceV2SyncManifest,
  workspaceV2Update,
} from "../../../lib/workspaceComputeBridge.ts";
import type {
  PythonEnvView,
  WorkspaceDetailView,
} from "../../../shell/api/workspaceComputeTypes.ts";

function isMacPlatform(): boolean {
  if (typeof navigator === "undefined") return true;
  const platform =
    (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData?.platform ||
    navigator.platform ||
    navigator.userAgent ||
    "";
  return /mac/i.test(platform);
}

async function collectWorkspaceSessionIds(workspaceId: string): Promise<string[]> {
  if (!isTauriDesktopHost()) return [];
  try {
    const agent = getDesktopShellBridge()?.agent;
    if (!agent?.sessionsList) return [];
    const allSessions = await agent.sessionsList({ includeArchived: true });
    return allSessions
      .filter((s) => s.workspace_id === workspaceId)
      .map((s) => s.session_id);
  } catch {
    return [];
  }
}

async function detachWorkspaceSessionIds(sessionIds: readonly string[]): Promise<void> {
  if (!isTauriDesktopHost()) return;
  try {
    const agent = getDesktopShellBridge()?.agent;
    if (!agent?.sessionsMove) return;
    if (sessionIds.length > 0) {
      await Promise.all(
        sessionIds.map((sessionId) => agent.sessionsMove(sessionId, null).catch(() => null)),
      );
    }
    notifySessionsChanged();
  } catch {
    // non-fatal
  }
}

export interface WorkspaceMountManagerProps {
  open: boolean;
  detail: WorkspaceDetailView | null;
  onClose: () => void;
  onUpdated: (detail: WorkspaceDetailView) => void;
  onRemovedOrArchived?: () => void;
  onRenameOverride?: (workspaceId: string, nextName: string) => Promise<boolean>;
  isLegacyOnly?: boolean;
  onLegacyPickFolder?: (workspaceId: string) => Promise<boolean>;
  onLegacyUnbindFolder?: (workspaceId: string) => Promise<boolean>;
  onLegacyDelete?: (workspaceId: string) => Promise<boolean>;
}

export function WorkspaceMountManager({
  open,
  detail,
  onClose,
  onUpdated,
  onRemovedOrArchived,
  onRenameOverride,
  isLegacyOnly = false,
  onLegacyPickFolder,
  onLegacyUnbindFolder,
  onLegacyDelete,
}: WorkspaceMountManagerProps) {
  const [alias, setAlias] = useState("");
  const [aliasTouched, setAliasTouched] = useState(false);
  const [uriOrPath, setUriOrPath] = useState("");
  const [mediaHint, setMediaHint] = useState("");
  const [editName, setEditName] = useState("");
  const [editAoiName, setEditAoiName] = useState("");
  const [envs, setEnvs] = useState<PythonEnvView[]>([]);
  const [selectedEnv, setSelectedEnv] = useState<string>("");
  const [envMenuOpen, setEnvMenuOpen] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [busy, setBusy] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const envDropdownRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open || !detail) return;
    setEditName(detail.workspace.name);
    setEditAoiName(detail.spatial_context?.aoi_name ?? "");
    setEnvs(detail.detected_python_envs ?? []);
    setSelectedEnv(detail.conda_env ?? "");
    setEnvMenuOpen(false);
    setConfirmDelete(false);
    setAliasTouched(false);
    setError(null);
    if (isLegacyOnly) return;
    let active = true;
    void workspaceV2ListPythonEnvs(detail.workspace.workspace_id)
      .then((list) => {
        if (active && list.length > 0) setEnvs(list);
      })
      .catch(() => {
        // retain detected_python_envs from detail
      });
    return () => {
      active = false;
    };
  }, [
    open,
    isLegacyOnly,
    detail?.workspace.workspace_id,
    detail?.workspace.name,
    detail?.spatial_context?.aoi_name,
    detail?.conda_env,
  ]);

  useEffect(() => {
    if (!open || !envMenuOpen) return;
    const handlePointerDown = (e: MouseEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (envDropdownRef.current?.contains(target)) return;
      setEnvMenuOpen(false);
    };
    document.addEventListener("mousedown", handlePointerDown);
    return () => document.removeEventListener("mousedown", handlePointerDown);
  }, [open, envMenuOpen]);

  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
      if (e.key === "Escape") {
        if (busy || syncing) return;
        e.preventDefault();
        e.stopImmediatePropagation();
        if (envMenuOpen) {
          setEnvMenuOpen(false);
          return;
        }
        if (confirmDelete) {
          setConfirmDelete(false);
          return;
        }
        onClose();
      }
    };
    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, [open, onClose, busy, syncing, envMenuOpen, confirmDelete]);

  const aliasValidation = useMemo(() => {
    if (!aliasTouched || !alias) return null;
    return validateMountAlias(alias);
  }, [alias, aliasTouched]);

  if (!open || !detail || typeof document === "undefined") return null;

  const roMounts = detail.mounts.filter((m) => m.zone === "R");
  const aliasErrorText =
    aliasValidation === "reserved_scratch"
      ? t("agent.workspaceV2.aliasReservedScratchError")
      : aliasValidation === "invalid_chars"
        ? t("agent.workspaceV2.aliasInvalidCharsError")
        : null;

  const canAdd =
    alias.trim().length > 0 &&
    uriOrPath.trim().length > 0 &&
    validateMountAlias(alias) === null &&
    !busy;

  const handleOpenSourceFolder = async () => {
    const target = detail.workspace.root_dir || detail.workspace.scratch_root;
    if (!target) return;
    setError(null);
    try {
      const res = await revealLocalDirectory(target);
      if (res && res.ok === false && res.error) {
        setError(res.error);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handlePickMountPath = async () => {
    try {
      const picked = await workspaceV2PickDirectory(
        t("agent.workspaceV2.mountPathLabel"),
        uriOrPath.trim() || null,
      );
      if (picked) setUriOrPath(picked);
    } catch (err) {
      setError(
        t("agent.workspaceV2.mountError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    }
  };

  const handleAddMount = async (e: React.FormEvent) => {
    e.preventDefault();
    setAliasTouched(true);
    const errCode = validateMountAlias(alias);
    if (errCode === "empty") {
      setError(t("agent.workspaceV2.aliasEmptyError"));
      return;
    }
    if (errCode === "reserved_scratch") {
      setError(t("agent.workspaceV2.aliasReservedScratchError"));
      return;
    }
    if (errCode === "invalid_chars") {
      setError(t("agent.workspaceV2.aliasInvalidCharsError"));
      return;
    }
    if (!uriOrPath.trim()) return;

    setBusy(true);
    setError(null);
    try {
      await workspaceV2MountUpsert({
        workspace_id: detail.workspace.workspace_id,
        alias: alias.trim(),
        uri_or_path: uriOrPath.trim(),
        access_mode: "read_only_mount",
        media_hint: mediaHint.trim() || null,
      });
      const refreshed = await workspaceV2GetDetail(detail.workspace.workspace_id);
      setAlias("");
      setAliasTouched(false);
      setUriOrPath("");
      setMediaHint("");
      onUpdated(refreshed);
    } catch (err) {
      setError(
        t("agent.workspaceV2.mountError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleRemoveMount = async (mountAlias: string) => {
    setBusy(true);
    setError(null);
    try {
      await workspaceV2MountRemove(detail.workspace.workspace_id, mountAlias);
      const refreshed = await workspaceV2GetDetail(detail.workspace.workspace_id);
      onUpdated(refreshed);
    } catch (err) {
      setError(
        t("agent.workspaceV2.mountError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleSyncManifest = async () => {
    setSyncing(true);
    setError(null);
    try {
      const synced = await workspaceV2SyncManifest(detail.workspace.workspace_id);
      onUpdated(synced);
    } catch (err) {
      setError(
        t("agent.workspaceV2.syncError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setSyncing(false);
    }
  };

  const handleSaveName = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = editName.trim();
    if (!trimmed || trimmed === detail.workspace.name || busy) return;
    setBusy(true);
    setError(null);
    try {
      if (onRenameOverride) {
        const ok = await onRenameOverride(detail.workspace.workspace_id, trimmed);
        if (ok) {
          onUpdated({
            ...detail,
            workspace: { ...detail.workspace, name: trimmed },
          });
        }
      } else {
        const updated = await workspaceV2Update({
          workspace_id: detail.workspace.workspace_id,
          name: trimmed,
        });
        onUpdated(updated);
      }
    } catch (err) {
      setError(
        t("agent.workspaceV2.updateError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleSaveCondaEnv = async (e: React.FormEvent) => {
    e.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const updated = await workspaceV2Update({
        workspace_id: detail.workspace.workspace_id,
        conda_env: selectedEnv,
      });
      onUpdated(updated);
    } catch (err) {
      setError(
        t("agent.workspaceV2.updateError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleSaveSpatial = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = editAoiName.trim();
    if (!trimmed || busy) return;
    setBusy(true);
    setError(null);
    try {
      await workspaceV2SpatialSave(
        detail.workspace.workspace_id,
        buildSpatialRenamePayload(detail.spatial_context, trimmed),
      );
      const refreshed = await workspaceV2GetDetail(detail.workspace.workspace_id);
      onUpdated(refreshed);
    } catch (err) {
      setError(
        t("agent.workspaceV2.updateError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleLegacyPickFolder = async () => {
    if (!onLegacyPickFolder || busy) return;
    setBusy(true);
    setError(null);
    try {
      await onLegacyPickFolder(detail.workspace.workspace_id);
    } catch (err) {
      setError(
        t("agent.workspaceV2.updateError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleLegacyUnbindFolder = async () => {
    if (!onLegacyUnbindFolder || busy) return;
    setBusy(true);
    setError(null);
    try {
      await onLegacyUnbindFolder(detail.workspace.workspace_id);
    } catch (err) {
      setError(
        t("agent.workspaceV2.updateError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleToggleArchiveWorkspace = async () => {
    if (busy || detail.workspace.is_default || isLegacyOnly) return;
    const nextArchived = !detail.workspace.archived;
    setBusy(true);
    setError(null);
    try {
      const affectedSessionIds = nextArchived
        ? await collectWorkspaceSessionIds(detail.workspace.workspace_id)
        : [];
      await workspaceV2Archive(detail.workspace.workspace_id, nextArchived);
      if (nextArchived) {
        await detachWorkspaceSessionIds(affectedSessionIds);
        onRemovedOrArchived?.();
      } else {
        const refreshed = await workspaceV2GetDetail(detail.workspace.workspace_id);
        onUpdated(refreshed);
      }
    } catch (err) {
      setError(
        t("agent.workspaceV2.archiveError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleDeleteWorkspace = async () => {
    if (busy || detail.workspace.is_default) return;
    if (!confirmDelete) {
      setConfirmDelete(true);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      if (isLegacyOnly) {
        if (!onLegacyDelete) return;
        const ok = await onLegacyDelete(detail.workspace.workspace_id);
        if (ok) {
          onRemovedOrArchived?.();
        } else {
          setError(
            t("agent.workspaceV2.deleteError", {
              error: t("shell.sessions.errors.workspaceDelete"),
            }),
          );
        }
        return;
      }
      const affectedSessionIds = await collectWorkspaceSessionIds(detail.workspace.workspace_id);
      await workspaceV2Delete(detail.workspace.workspace_id);
      await detachWorkspaceSessionIds(affectedSessionIds);
      onRemovedOrArchived?.();
    } catch (err) {
      setError(
        t("agent.workspaceV2.deleteError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setBusy(false);
    }
  };

  const rootDisplay = detail.workspace.root_dir || detail.workspace.scratch_root;
  const openFolderLabel = isMacPlatform()
    ? t("agent.workspaceV2.openInFinder")
    : t("agent.workspaceV2.openInExplorer");
  const matchedEnv = selectedEnv ? envs.find((item) => item.name === selectedEnv) : null;
  const selectedEnvLabel = selectedEnv
    ? matchedEnv
      ? formatPythonEnvLabel(matchedEnv)
      : selectedEnv
    : t("agent.workspaceV2.pythonEnvDefault");

  return createPortal(
    <div
      className="fixed inset-0 z-[1200] flex items-center justify-center bg-black/45 p-4 backdrop-blur-[2px] dark:bg-black/65"
      role="dialog"
      aria-modal="true"
      aria-label={t("agent.workspaceV2.projectSettingsTitle")}
      data-testid="workspace-v2-mount-manager"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget && !busy && !syncing) onClose();
      }}
    >
      <div className="flex max-h-[85vh] w-full max-w-xl flex-col rounded-sp-modal border border-sp-line bg-sp-surface shadow-sp-modal dark:bg-sp-card">
        <div className="flex items-center justify-between border-b border-sp-line px-5 py-4">
          <div className="min-w-0">
            <h2 className="truncate text-[15px] font-semibold tracking-[-0.01em] text-sp-text">
              {t("agent.workspaceV2.projectSettingsTitle")}
            </h2>
            <p className="mt-0.5 truncate text-xs text-sp-text-muted">
              {detail.workspace.name}
            </p>
          </div>
          <button
            type="button"
            disabled={busy || syncing}
            onClick={() => {
              if (!busy && !syncing) onClose();
            }}
            aria-label={t("agent.workspaceV2.close")}
            className="rounded-sp-sm p-1.5 text-sp-text-muted outline-none transition-colors hover:bg-sp-hover hover:text-sp-text focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:cursor-not-allowed disabled:opacity-45 cursor-pointer"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="flex-1 space-y-4 overflow-y-auto px-5 py-4">
          {/* 项目名称 */}
          <section className="space-y-2 rounded-sp-card border border-sp-line bg-sp-card p-3.5 dark:bg-sp-surface/60">
            <label
              htmlFor="ws-v2-edit-name"
              className="block text-xs font-semibold text-sp-text"
            >
              {t("agent.workspaceV2.nameLabel")}
            </label>
            <form onSubmit={handleSaveName} className="flex items-center gap-2">
              <input
                id="ws-v2-edit-name"
                type="text"
                value={editName}
                onChange={(e) => setEditName(e.target.value)}
                aria-label={t("agent.workspaceV2.nameLabel")}
                data-testid="workspace-v2-edit-name-input"
                className="min-w-0 flex-1 rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs text-sp-text outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary dark:bg-sp-card"
              />
              <button
                type="submit"
                disabled={busy || !editName.trim() || editName.trim() === detail.workspace.name}
                data-testid="workspace-v2-save-name-btn"
                className="inline-flex shrink-0 items-center gap-1 rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs font-medium text-sp-text outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:opacity-50 cursor-pointer dark:bg-sp-card"
              >
                <Save className="h-3 w-3" />
                {t("agent.workspaceV2.saveWorkspaceBtn")}
              </button>
            </form>
          </section>

          {/* 源文件夹（可写 Zone-W）+ workspace.toml 同步（旧版项目仅显示文件夹绑定与打开） */}
          <section className="rounded-sp-card border border-sp-line bg-sp-card p-3.5 dark:bg-sp-surface/60">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-sp-text">
                <HardDrive className="h-3.5 w-3.5 text-sp-text-secondary" />
                {t("agent.workspaceV2.zoneWLabel")}
              </span>
              <div className="flex flex-wrap items-center gap-1.5">
                {!isLegacyOnly && (
                  <span
                    className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-xs font-medium ${
                      detail.manifest_synced
                        ? "bg-sp-success-bg text-sp-success-text"
                        : "bg-sp-warning-bg text-sp-warning-text"
                    }`}
                    data-testid="workspace-v2-manifest-badge"
                  >
                    {detail.manifest_synced ? (
                      <CheckCircle2 className="h-3 w-3" />
                    ) : (
                      <AlertTriangle className="h-3 w-3" />
                    )}
                    {detail.manifest_synced
                      ? t("agent.workspaceV2.manifestSynced")
                      : t("agent.workspaceV2.manifestOutOfSync")}
                  </span>
                )}
                {isLegacyOnly && onLegacyPickFolder && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void handleLegacyPickFolder()}
                    data-testid="workspace-v2-legacy-pick-folder-btn"
                    className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:cursor-not-allowed disabled:opacity-45 cursor-pointer dark:bg-sp-card"
                  >
                    <FolderOpen className="h-3 w-3" />
                    {rootDisplay ? t("shell.sessions.changeFolder") : t("shell.sessions.setFolder")}
                  </button>
                )}
                {isLegacyOnly && rootDisplay && onLegacyUnbindFolder && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void handleLegacyUnbindFolder()}
                    data-testid="workspace-v2-legacy-unbind-folder-btn"
                    className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text-secondary outline-none transition-colors hover:bg-sp-hover hover:text-sp-text focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:cursor-not-allowed disabled:opacity-45 cursor-pointer dark:bg-sp-card"
                  >
                    {t("shell.sessions.unbindFolder")}
                  </button>
                )}
                <button
                  type="button"
                  disabled={busy || !rootDisplay}
                  onClick={() => void handleOpenSourceFolder()}
                  data-testid="workspace-v2-open-folder-btn"
                  className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:cursor-not-allowed disabled:opacity-45 cursor-pointer dark:bg-sp-card"
                >
                  <FolderOpen className="h-3 w-3" />
                  {openFolderLabel}
                </button>
                {!isLegacyOnly && (
                  <button
                    type="button"
                    onClick={() => void handleSyncManifest()}
                    disabled={syncing}
                    data-testid="workspace-v2-sync-manifest-btn"
                    className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:opacity-50 cursor-pointer dark:bg-sp-card"
                  >
                    <RefreshCw className={`h-3 w-3 ${syncing ? "animate-spin" : ""}`} />
                    {syncing
                      ? t("agent.workspaceV2.syncingManifest")
                      : t("agent.workspaceV2.syncManifest")}
                  </button>
                )}
              </div>
            </div>
            {rootDisplay ? (
              <div
                title={rootDisplay}
                className="mt-2 truncate font-mono text-xs text-sp-text-secondary"
              >
                {middleTruncatePath(rootDisplay)}
              </div>
            ) : (
              <div className="mt-2 text-xs text-sp-text-muted">
                {t("shell.sessions.openFolderUnavailable")}
              </div>
            )}
            {!isLegacyOnly && detail.manifest_path && (
              <div
                title={detail.manifest_path}
                className="mt-1 truncate font-mono text-xs text-sp-text-muted"
              >
                {middleTruncatePath(detail.manifest_path)}
              </div>
            )}
          </section>

          {!isLegacyOnly && (
            <>
          {/* 只读挂载外部原始数据目录（Zone-R） */}
          <section className="space-y-2">
            <div className="flex items-center justify-between">
              <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-sp-text">
                <FolderLock className="h-3.5 w-3.5 text-sp-text-secondary" />
                {t("agent.workspaceV2.zoneRLabel")}
              </span>
              <span className="text-xs text-sp-text-muted">
                {t("agent.workspaceV2.mountsCount", { count: roMounts.length })}
              </span>
            </div>

            {roMounts.length === 0 ? (
              <div className="rounded-sp-card border border-dashed border-sp-line bg-sp-card/50 px-3.5 py-3 text-xs text-sp-text-muted">
                {t("agent.workspaceV2.noMounts")}
              </div>
            ) : (
              <ul className="space-y-2" data-testid="workspace-v2-ro-mounts-list">
                {roMounts.map((item) => {
                  const fullPath = item.resolved_local_path || item.mount.uri;
                  return (
                    <li
                      key={item.mount.mount_id}
                      className="flex items-start justify-between gap-3 rounded-sp-card border border-sp-line bg-sp-card px-3.5 py-2.5 dark:bg-sp-surface/60"
                    >
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-mono text-xs font-semibold text-sp-text">
                            {item.mount.alias}
                          </span>
                          <span className="rounded-full border border-sp-line bg-sp-surface px-2 py-0.5 text-xs text-sp-text-secondary dark:bg-sp-card">
                            {t("agent.workspaceV2.readOnlyMountBadge")}
                          </span>
                          {item.mount.media_hint && (
                            <span className="rounded-full border border-sp-line bg-sp-surface px-2 py-0.5 text-xs text-sp-text-secondary dark:bg-sp-card">
                              {item.mount.media_hint}
                            </span>
                          )}
                          <span
                            className={`inline-flex items-center gap-1 text-xs ${
                              item.exists_on_disk
                                ? "text-sp-success-text"
                                : "text-sp-warning-text"
                            }`}
                          >
                            {item.exists_on_disk
                              ? t("agent.workspaceV2.mountExists")
                              : t("agent.workspaceV2.mountMissing")}
                          </span>
                        </div>
                        <div
                          title={fullPath}
                          className="mt-1 truncate font-mono text-xs text-sp-text-muted"
                        >
                          {middleTruncatePath(fullPath)}
                        </div>
                      </div>
                      <button
                        type="button"
                        onClick={() => void handleRemoveMount(item.mount.alias)}
                        disabled={busy}
                        aria-label={t("agent.workspaceV2.mountRemoveBtn")}
                        title={t("agent.workspaceV2.mountRemoveBtn")}
                        className="rounded-sp-sm p-1.5 text-sp-text-muted outline-none transition-colors hover:bg-sp-danger-bg hover:text-sp-danger-text focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:opacity-50 cursor-pointer"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
          </section>

          {/* 添加只读数据挂载表单 */}
          <form
            onSubmit={handleAddMount}
            className="space-y-3 rounded-sp-card border border-sp-line bg-sp-card p-3.5 dark:bg-sp-surface/60"
          >
            <div className="text-xs font-semibold text-sp-text">
              {t("agent.workspaceV2.addMountTitle")}
            </div>
            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
              <div>
                <label
                  htmlFor="ws-v2-mount-alias"
                  className="mb-1 block text-xs text-sp-text-secondary"
                >
                  {t("agent.workspaceV2.mountAliasLabel")}
                </label>
                <input
                  id="ws-v2-mount-alias"
                  type="text"
                  value={alias}
                  onChange={(e) => setAlias(e.target.value)}
                  onBlur={() => setAliasTouched(true)}
                  placeholder={t("agent.workspaceV2.mountAliasPlaceholder")}
                  className="w-full rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 font-mono text-xs text-sp-text placeholder:text-sp-text-muted outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary dark:bg-sp-card"
                />
              </div>
              <div>
                <label
                  htmlFor="ws-v2-mount-hint"
                  className="mb-1 block text-xs text-sp-text-secondary"
                >
                  {t("agent.workspaceV2.mountMediaHintLabel")}
                </label>
                <input
                  id="ws-v2-mount-hint"
                  type="text"
                  value={mediaHint}
                  onChange={(e) => setMediaHint(e.target.value)}
                  placeholder={t("agent.workspaceV2.mountMediaHintPlaceholder")}
                  className="w-full rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs text-sp-text placeholder:text-sp-text-muted outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary dark:bg-sp-card"
                />
              </div>
            </div>

            {aliasErrorText && (
              <div
                className="text-xs text-sp-danger-text"
                data-testid="workspace-v2-alias-error"
              >
                {aliasErrorText}
              </div>
            )}

            <div>
              <label
                htmlFor="ws-v2-mount-path"
                className="mb-1 block text-xs text-sp-text-secondary"
              >
                {t("agent.workspaceV2.mountPathLabel")}
              </label>
              <div className="flex items-center gap-2">
                <input
                  id="ws-v2-mount-path"
                  type="text"
                  value={uriOrPath}
                  onChange={(e) => setUriOrPath(e.target.value)}
                  placeholder={t("agent.workspaceV2.mountPathPlaceholder")}
                  className="min-w-0 flex-1 rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 font-mono text-xs text-sp-text placeholder:text-sp-text-muted outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary dark:bg-sp-card"
                />
                <button
                  type="button"
                  onClick={() => void handlePickMountPath()}
                  className="inline-flex shrink-0 items-center gap-1 rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs font-medium text-sp-text outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer dark:bg-sp-card"
                >
                  <FolderOpen className="h-3.5 w-3.5 text-sp-text-secondary" />
                  {t("agent.workspaceV2.browseFolder")}
                </button>
              </div>
            </div>

            <div className="flex justify-end">
              <button
                type="submit"
                disabled={!canAdd}
                className="inline-flex items-center gap-1.5 rounded-full bg-zinc-900 px-3.5 py-1.5 text-xs font-medium text-white outline-none transition-opacity hover:opacity-90 focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:cursor-not-allowed disabled:opacity-45 cursor-pointer dark:bg-white dark:text-zinc-900"
              >
                <Plus className="h-3.5 w-3.5" />
                {t("agent.workspaceV2.mountAddBtn")}
              </button>
            </div>
          </form>

            </>
          )}

          {/* 计算环境、研究范围与生命周期 */}
          {(!isLegacyOnly || !detail.workspace.is_default) && (
          <section className="space-y-3 rounded-sp-card border border-sp-line bg-sp-card p-3.5 dark:bg-sp-surface/60">
            <div className="text-xs font-semibold text-sp-text">
              {t("agent.workspaceV2.editWorkspaceHeading")}
            </div>

            {!isLegacyOnly && (
              <>
            <form onSubmit={handleSaveCondaEnv} className="flex items-center gap-2">
              <div ref={envDropdownRef} className="relative min-w-0 flex-1">
                <button
                  type="button"
                  onClick={() => setEnvMenuOpen((v) => !v)}
                  aria-expanded={envMenuOpen}
                  aria-label={t("agent.workspaceV2.pythonEnvLabel")}
                  data-testid="workspace-v2-env-trigger"
                  className="flex w-full items-center justify-between rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 text-left text-xs text-sp-text outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer dark:bg-sp-card"
                >
                  <span className="inline-flex min-w-0 items-center gap-1.5 truncate">
                    <Terminal className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                    <span className="truncate">{selectedEnvLabel}</span>
                  </span>
                  <ChevronDown className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                </button>
                {envMenuOpen && (
                  <div
                    className="absolute left-0 right-0 z-10 mt-1 max-h-40 overflow-y-auto rounded-sp-md border border-sp-line bg-sp-surface p-1 shadow-sp-overlay dark:bg-sp-card"
                    data-testid="workspace-v2-env-menu"
                  >
                    <button
                      type="button"
                      onClick={() => {
                        setSelectedEnv("");
                        setEnvMenuOpen(false);
                      }}
                      className={`flex w-full items-center justify-between rounded-sp-sm px-2.5 py-1.5 text-left text-xs outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer ${
                        selectedEnv === ""
                          ? "bg-sp-hover font-medium text-sp-text"
                          : "text-sp-text-secondary"
                      }`}
                    >
                      <span>{t("agent.workspaceV2.pythonEnvDefault")}</span>
                    </button>
                    {(() => {
                      const dedupedEnvs: typeof envs = [];
                      const seenNames = new Set<string>();
                      for (const candidate of envs) {
                        const keyName = `${candidate.kind}:${candidate.name}`.toLowerCase();
                        if (seenNames.has(keyName)) continue;
                        seenNames.add(keyName);
                        dedupedEnvs.push(candidate);
                      }
                      return dedupedEnvs.map((env, idx) => {
                        const version = env.python_version.trim().replace(/^python\s+/i, "").trim();
                        return (
                          <button
                            key={`${env.kind}:${env.name}:${idx}`}
                            type="button"
                            onClick={() => {
                              setSelectedEnv(env.name);
                              setEnvMenuOpen(false);
                            }}
                            className={`flex w-full items-center justify-between rounded-sp-sm px-2.5 py-1.5 text-left text-xs outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer ${
                              selectedEnv === env.name
                                ? "bg-sp-hover font-medium text-sp-text"
                                : "text-sp-text-secondary"
                            }`}
                          >
                            <span className="truncate">{formatPythonEnvIdentity(env)}</span>
                            {version && (
                              <span className="shrink-0 font-mono text-xs text-sp-text-muted">
                                Python {version}
                              </span>
                            )}
                          </button>
                        );
                      });
                    })()}
                  </div>
                )}
              </div>
              <button
                type="submit"
                disabled={busy}
                data-testid="workspace-v2-save-env-btn"
                className="inline-flex shrink-0 items-center gap-1 rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs font-medium text-sp-text outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:opacity-50 cursor-pointer dark:bg-sp-card"
              >
                <Save className="h-3 w-3" />
                {t("agent.workspaceV2.savePythonEnvBtn")}
              </button>
            </form>

            <form onSubmit={handleSaveSpatial} className="flex items-center gap-2">
              <div className="relative min-w-0 flex-1">
                <Layers className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-sp-text-muted" />
                <input
                  type="text"
                  value={editAoiName}
                  onChange={(e) => setEditAoiName(e.target.value)}
                  placeholder={t("agent.workspaceV2.aoiPlaceholder")}
                  aria-label={t("agent.workspaceV2.spatialHeading")}
                  data-testid="workspace-v2-edit-aoi-input"
                  className="w-full rounded-sp-md border border-sp-line bg-sp-surface py-1.5 pl-8 pr-2.5 text-xs text-sp-text placeholder:text-sp-text-muted outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary dark:bg-sp-card"
                />
              </div>
              <button
                type="submit"
                disabled={busy || !editAoiName.trim()}
                data-testid="workspace-v2-save-aoi-btn"
                className="inline-flex shrink-0 items-center gap-1 rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs font-medium text-sp-text outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:opacity-50 cursor-pointer dark:bg-sp-card"
              >
                <Save className="h-3 w-3" />
                {t("agent.workspaceV2.saveSpatialBtn")}
              </button>
            </form>
              </>
            )}

            {!detail.workspace.is_default && (
              <div
                className={`flex flex-wrap items-center justify-end gap-2 ${
                  isLegacyOnly ? "" : "border-t border-sp-line pt-2.5"
                }`}
              >
                {!isLegacyOnly && (
                  <button
                    type="button"
                    onClick={() => void handleToggleArchiveWorkspace()}
                    disabled={busy}
                    data-testid={
                      detail.workspace.archived
                        ? "workspace-v2-restore-btn"
                        : "workspace-v2-archive-btn"
                    }
                    className="inline-flex items-center gap-1 rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs font-medium text-sp-text-secondary outline-none transition-colors hover:bg-sp-hover hover:text-sp-text focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:opacity-50 cursor-pointer dark:bg-sp-card"
                  >
                    {detail.workspace.archived ? (
                      <ArchiveRestore className="h-3.5 w-3.5" />
                    ) : (
                      <Archive className="h-3.5 w-3.5" />
                    )}
                    {detail.workspace.archived
                      ? t("agent.workspaceV2.restoreWorkspaceBtn")
                      : t("agent.workspaceV2.archiveWorkspaceBtn")}
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => void handleDeleteWorkspace()}
                  disabled={busy}
                  data-testid="workspace-v2-delete-btn"
                  className="inline-flex items-center gap-1 rounded-sp-md border border-sp-danger-text/30 bg-sp-danger-bg px-2.5 py-1.5 text-xs font-medium text-sp-danger-text outline-none transition-opacity hover:opacity-90 focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:opacity-50 cursor-pointer"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  {confirmDelete
                    ? t("agent.workspaceV2.confirmDeleteBtn")
                    : t("agent.workspaceV2.deleteWorkspaceBtn")}
                </button>
              </div>
            )}
          </section>
          )}

          {error && (
            <div className="rounded-sp-md border border-sp-danger-text/30 bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text">
              {error}
            </div>
          )}
        </div>
      </div>
    </div>,
    document.body,
  );
}
