import React, { useMemo, useState } from "react";
import {
  CheckCircle2,
  FolderLock,
  FolderOpen,
  HardDrive,
  Plus,
  RefreshCw,
  Trash2,
  AlertTriangle,
  X,
} from "lucide-react";
import { t } from "../../../i18n/index.ts";
import {
  validateMountAlias,
  workspaceV2MountRemove,
  workspaceV2MountUpsert,
  workspaceV2PickDirectory,
  workspaceV2SyncManifest,
  workspaceV2GetDetail,
} from "../../../lib/workspaceComputeBridge.ts";
import type { WorkspaceDetailView } from "../../../shell/api/workspaceComputeTypes.ts";

export interface WorkspaceMountManagerProps {
  open: boolean;
  detail: WorkspaceDetailView | null;
  onClose: () => void;
  onUpdated: (detail: WorkspaceDetailView) => void;
}

export function WorkspaceMountManager({
  open,
  detail,
  onClose,
  onUpdated,
}: WorkspaceMountManagerProps) {
  const [alias, setAlias] = useState("");
  const [uriOrPath, setUriOrPath] = useState("");
  const [mediaHint, setMediaHint] = useState("");
  const [busy, setBusy] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const aliasValidation = useMemo(() => {
    if (!alias) return null;
    return validateMountAlias(alias);
  }, [alias]);

  if (!open || !detail) return null;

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

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-sp-canvas/70 p-4"
      role="dialog"
      aria-modal="true"
      aria-label={t("agent.workspaceV2.mountsTitle")}
      data-testid="workspace-v2-mount-manager"
    >
      <div className="flex max-h-[85vh] w-full max-w-xl flex-col rounded-modal border border-sp-line bg-sp-surface shadow-sp-lg">
        <div className="flex items-center justify-between border-b border-sp-line px-5 py-4">
          <div className="min-w-0">
            <h2 className="truncate text-sm font-semibold text-sp-text">
              {detail.workspace.name}
            </h2>
            <p className="mt-0.5 text-xs text-sp-text-muted">
              {t("agent.workspaceV2.mountsTitle")}
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label={t("agent.workspaceV2.close")}
            className="rounded-sp-sm p-1.5 text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="flex-1 space-y-4 overflow-y-auto px-5 py-4">
          {/* Zone W Writable Root + workspace.toml Sync */}
          <section className="rounded-card border border-sp-line bg-sp-card p-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-sp-text">
                <HardDrive className="h-3.5 w-3.5 text-sp-accent" />
                {t("agent.workspaceV2.zoneWLabel")}
              </span>
              <div className="flex items-center gap-2">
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
                <button
                  type="button"
                  onClick={() => void handleSyncManifest()}
                  disabled={syncing}
                  className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover disabled:opacity-50"
                >
                  <RefreshCw className={`h-3 w-3 ${syncing ? "animate-spin" : ""}`} />
                  {syncing
                    ? t("agent.workspaceV2.syncingManifest")
                    : t("agent.workspaceV2.syncManifest")}
                </button>
              </div>
            </div>
            <div className="mt-2 truncate font-mono text-xs text-sp-text-secondary">
              {detail.workspace.root_dir || detail.workspace.scratch_root}
            </div>
            {detail.manifest_path && (
              <div className="mt-1 truncate font-mono text-xs text-sp-text-muted">
                {detail.manifest_path}
              </div>
            )}
          </section>

          {/* Zone R Read-Only Mounts */}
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
              <div className="rounded-card border border-dashed border-sp-line bg-sp-card/50 px-3.5 py-3 text-xs text-sp-text-muted">
                {t("agent.workspaceV2.noMounts")}
              </div>
            ) : (
              <ul className="space-y-2" data-testid="workspace-v2-ro-mounts-list">
                {roMounts.map((item) => (
                  <li
                    key={item.mount.mount_id}
                    className="flex items-start justify-between gap-3 rounded-card border border-sp-line bg-sp-card px-3.5 py-2.5"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-mono text-xs font-semibold text-sp-text">
                          {item.mount.alias}
                        </span>
                        {item.mount.media_hint && (
                          <span className="rounded-full border border-sp-line bg-sp-surface px-2 py-0.5 text-xs text-sp-text-secondary">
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
                      <div className="mt-1 truncate font-mono text-xs text-sp-text-muted">
                        {item.resolved_local_path || item.mount.uri}
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={() => void handleRemoveMount(item.mount.alias)}
                      disabled={busy}
                      aria-label={t("agent.workspaceV2.mountRemoveBtn")}
                      title={t("agent.workspaceV2.mountRemoveBtn")}
                      className="rounded-sp-sm p-1.5 text-sp-text-muted transition-colors hover:bg-sp-danger-bg hover:text-sp-danger-text disabled:opacity-50"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>

          {/* Add Read-Only Mount Form */}
          <form
            onSubmit={handleAddMount}
            className="space-y-3 rounded-card border border-sp-line bg-sp-card p-3.5"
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
                  placeholder={t("agent.workspaceV2.mountAliasPlaceholder")}
                  className="w-full rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 font-mono text-xs text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none"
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
                  className="w-full rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none"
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
                  className="min-w-0 flex-1 rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 font-mono text-xs text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none"
                />
                <button
                  type="button"
                  onClick={() => void handlePickMountPath()}
                  className="inline-flex shrink-0 items-center gap-1 rounded-sp-md border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover"
                >
                  <FolderOpen className="h-3.5 w-3.5 text-sp-accent" />
                  {t("agent.workspaceV2.browseFolder")}
                </button>
              </div>
            </div>

            <div className="flex justify-end">
              <button
                type="submit"
                disabled={!canAdd}
                className="inline-flex items-center gap-1.5 rounded-sp-md bg-sp-accent px-3 py-1.5 text-xs font-medium text-sp-accent-ink transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
              >
                <Plus className="h-3.5 w-3.5" />
                {t("agent.workspaceV2.mountAddBtn")}
              </button>
            </div>
          </form>

          {error && (
            <div className="rounded-sp-md border border-sp-danger-text/30 bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text">
              {error}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
