import React, { useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import {
  ChevronDown,
  ChevronRight,
  Folder,
  FolderLock,
  FolderOpen,
  FolderPlus,
  Plus,
  Trash2,
  X,
} from "lucide-react";
import { t } from "../../../i18n/index.ts";
import {
  middleTruncatePath,
  slugifyWorkspaceName,
  validateMountAlias,
  workspaceV2Create,
  workspaceV2PickDirectory,
  workspaceV2SelectActive,
} from "../../../lib/workspaceComputeBridge.ts";
import type {
  WorkspaceDetailView,
  WorkspaceMountInput,
} from "../../../shell/api/workspaceComputeTypes.ts";

export interface WorkspaceCreateModalProps {
  open: boolean;
  onClose: () => void;
  onCreated: (detail: WorkspaceDetailView) => void;
}

export function WorkspaceCreateModal({ open, onClose, onCreated }: WorkspaceCreateModalProps) {
  const [name, setName] = useState("");
  const [rootDir, setRootDir] = useState("");
  const [mountsExpanded, setMountsExpanded] = useState(false);
  const [mounts, setMounts] = useState<WorkspaceMountInput[]>([]);
  const [mountAlias, setMountAlias] = useState("");
  const [mountAliasTouched, setMountAliasTouched] = useState(false);
  const [mountPath, setMountPath] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const slug = useMemo(() => slugifyWorkspaceName(name), [name]);

  const aliasValidation = useMemo(() => {
    if (!mountAliasTouched || !mountAlias) return null;
    return validateMountAlias(mountAlias);
  }, [mountAlias, mountAliasTouched]);

  const aliasErrorText =
    aliasValidation === "reserved_scratch"
      ? t("agent.workspaceV2.aliasReservedScratchError")
      : aliasValidation === "invalid_chars"
        ? t("agent.workspaceV2.aliasInvalidCharsError")
        : null;

  useEffect(() => {
    if (!open) return;
    setError(null);
    setMountsExpanded(false);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
      if (e.key === "Escape") {
        if (submitting) return;
        e.preventDefault();
        e.stopImmediatePropagation();
        onClose();
      }
    };
    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, [open, onClose, submitting]);

  if (!open || typeof document === "undefined") return null;

  const canSubmit = name.trim().length > 0 && rootDir.trim().length > 0 && !submitting;
  const canAddMount =
    mountAlias.trim().length > 0 &&
    mountPath.trim().length > 0 &&
    validateMountAlias(mountAlias) === null;

  const handlePickFolder = async () => {
    setError(null);
    try {
      const picked = await workspaceV2PickDirectory(
        t("agent.workspaceV2.sourceFolderLabel"),
        rootDir.trim() || null,
      );
      if (picked && picked.trim().length > 0) {
        setRootDir(picked.trim());
      }
    } catch (err) {
      setError(
        t("agent.workspaceV2.createError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    }
  };

  const handlePickMountFolder = async () => {
    setError(null);
    try {
      const picked = await workspaceV2PickDirectory(
        t("agent.workspaceV2.mountPathLabel"),
        mountPath.trim() || null,
      );
      if (picked && picked.trim().length > 0) {
        const trimmed = picked.trim();
        setMountPath(trimmed);
        if (!mountAlias.trim()) {
          const leaf = trimmed.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || "data";
          const derived = slugifyWorkspaceName(leaf).slice(0, 64);
          setMountAlias(derived && derived.toLowerCase() !== "scratch" ? derived : "raw-data");
        }
      }
    } catch (err) {
      setError(
        t("agent.workspaceV2.mountError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    }
  };

  const handleAddPendingMount = () => {
    setMountAliasTouched(true);
    const errCode = validateMountAlias(mountAlias);
    if (errCode !== null || !mountPath.trim()) return;
    const trimmedAlias = mountAlias.trim();
    const trimmedPath = mountPath.trim();
    setMounts((prev) => [
      ...prev.filter((item) => item.alias !== trimmedAlias),
      {
        alias: trimmedAlias,
        uri_or_path: trimmedPath,
        access_mode: "read_only_mount",
      },
    ]);
    setMountAlias("");
    setMountAliasTouched(false);
    setMountPath("");
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canSubmit) return;
    setSubmitting(true);
    setError(null);
    try {
      const created = await workspaceV2Create({
        name: name.trim(),
        root_dir: rootDir.trim(),
        initial_mounts: mounts.length > 0 ? mounts : undefined,
      });
      const activeDetail = await workspaceV2SelectActive(created.workspace.workspace_id);
      setName("");
      setRootDir("");
      setMounts([]);
      setMountAlias("");
      setMountAliasTouched(false);
      setMountPath("");
      setMountsExpanded(false);
      onCreated(activeDetail);
      onClose();
    } catch (err) {
      setError(
        t("agent.workspaceV2.createError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      setSubmitting(false);
    }
  };

  return createPortal(
    <div
      className="fixed inset-0 z-[1200] flex items-center justify-center bg-black/45 p-4 backdrop-blur-[2px] dark:bg-black/65"
      role="dialog"
      aria-modal="true"
      aria-label={t("agent.workspaceV2.createTitle")}
      data-testid="workspace-v2-create-modal"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget && !submitting) onClose();
      }}
    >
      <div className="w-full max-w-[480px] rounded-sp-modal border border-sp-line bg-sp-surface shadow-sp-modal dark:bg-sp-card">
        <div className="flex items-center justify-between px-5 pt-5 pb-3">
          <h2 className="text-[15px] font-semibold tracking-[-0.01em] text-sp-text">
            {t("agent.workspaceV2.createTitle")}
          </h2>
          <button
            type="button"
            disabled={submitting}
            onClick={() => {
              if (!submitting) onClose();
            }}
            aria-label={t("agent.workspaceV2.close")}
            className="rounded-sp-sm p-1 text-sp-text-muted outline-none transition-colors hover:bg-sp-hover hover:text-sp-text focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:cursor-not-allowed disabled:opacity-45 cursor-pointer"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <form onSubmit={handleSubmit} className="space-y-4 px-5 pb-5">
          {/* 项目名称 */}
          <div>
            <label
              htmlFor="ws-v2-name"
              className="mb-1.5 block text-xs font-medium text-sp-text-secondary"
            >
              {t("agent.workspaceV2.nameLabel")}
            </label>
            <div className="flex items-center overflow-hidden rounded-sp-md border border-sp-line bg-sp-card transition-colors focus-within:ring-1 focus-within:ring-sp-text-secondary dark:bg-sp-surface">
              <span
                aria-hidden="true"
                className="flex h-9 w-9 shrink-0 items-center justify-center border-r border-sp-line/70 text-sp-text-muted"
              >
                <Folder className="h-4 w-4" />
              </span>
              <input
                id="ws-v2-name"
                type="text"
                autoFocus
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={t("agent.workspaceV2.namePlaceholder")}
                className="h-9 min-w-0 flex-1 bg-transparent px-3 text-xs text-sp-text placeholder:text-sp-text-muted outline-none"
              />
            </div>
            {name.trim().length > 0 && (
              <div
                className="mt-1 text-xs text-sp-text-muted"
                data-testid="workspace-v2-slug-preview"
              >
                {t("agent.workspaceV2.slugPreview", { slug })}
              </div>
            )}
          </div>

          {/* 源文件夹 */}
          <div>
            <span className="mb-1.5 block text-xs font-medium text-sp-text-secondary">
              {t("agent.workspaceV2.sourceFolderLabel")}
            </span>
            <div
              data-testid="workspace-v2-source-folder-box"
              className="rounded-sp-card border border-sp-line bg-sp-card/60 px-4 py-5 dark:bg-sp-surface/60"
            >
              {rootDir.trim().length === 0 ? (
                <div className="flex flex-col items-center justify-center gap-3 text-center">
                  <div className="inline-flex items-center gap-1 text-xs text-sp-text-secondary">
                    <span>{t("agent.workspaceV2.addFolderOnComputer")}</span>
                    <ChevronDown className="h-3.5 w-3.5 text-sp-text-muted" aria-hidden="true" />
                  </div>
                  <button
                    type="button"
                    data-testid="workspace-v2-pick-source-folder-btn"
                    onClick={() => void handlePickFolder()}
                    className="inline-flex items-center gap-1.5 rounded-sp-md border border-sp-line bg-sp-surface px-3.5 py-1.5 text-xs font-medium text-sp-text outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer dark:bg-sp-card"
                  >
                    <FolderPlus className="h-3.5 w-3.5 text-sp-text-secondary" aria-hidden="true" />
                    <span>{t("agent.workspaceV2.addFolderBtn")}</span>
                  </button>
                </div>
              ) : (
                <div className="flex items-center justify-between gap-2.5">
                  <div className="flex min-w-0 flex-1 items-center gap-2">
                    <FolderOpen
                      className="h-4 w-4 shrink-0 text-sp-text-secondary"
                      aria-hidden="true"
                    />
                    <span
                      title={rootDir}
                      data-testid="workspace-v2-selected-source-folder"
                      className="min-w-0 truncate font-mono text-xs text-sp-text"
                    >
                      {middleTruncatePath(rootDir, 44)}
                    </span>
                  </div>
                  <div className="flex shrink-0 items-center gap-1.5">
                    <button
                      type="button"
                      data-testid="workspace-v2-change-source-folder-btn"
                      onClick={() => void handlePickFolder()}
                      className="rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer dark:bg-sp-card"
                    >
                      {t("agent.workspaceV2.changeFolderBtn")}
                    </button>
                    <button
                      type="button"
                      data-testid="workspace-v2-clear-source-folder-btn"
                      onClick={() => setRootDir("")}
                      className="rounded-sp-sm px-2 py-1 text-xs text-sp-text-muted outline-none transition-colors hover:bg-sp-hover hover:text-sp-text focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer"
                    >
                      {t("agent.workspaceV2.clearFolderBtn")}
                    </button>
                  </div>
                </div>
              )}
            </div>
          </div>

          {/* 外部原始数据只读挂载（可选，默认折叠） */}
          <div>
            <button
              type="button"
              data-testid="workspace-v2-optional-mounts-toggle"
              aria-expanded={mountsExpanded}
              onClick={() => setMountsExpanded((prev) => !prev)}
              className="inline-flex items-center gap-1.5 rounded-sp-sm py-1 text-xs text-sp-text-muted outline-none transition-colors hover:text-sp-text focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer"
            >
              {mountsExpanded ? (
                <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              <span>{t("agent.workspaceV2.optionalMountsToggle")}</span>
              {mounts.length > 0 && (
                <span className="rounded-full bg-sp-hover px-1.5 py-0.5 text-xs font-medium text-sp-text-secondary">
                  {mounts.length}
                </span>
              )}
            </button>

            {mountsExpanded && (
              <div
                data-testid="workspace-v2-optional-mounts-panel"
                className="mt-2 space-y-2.5 rounded-sp-card border border-sp-line bg-sp-card/60 p-3 dark:bg-sp-surface/60"
              >
                {mounts.length > 0 && (
                  <ul className="space-y-1.5" data-testid="workspace-v2-pending-mounts-list">
                    {mounts.map((m) => (
                      <li
                        key={m.alias}
                        className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs dark:bg-sp-card"
                      >
                        <div className="flex min-w-0 items-center gap-1.5">
                          <FolderLock className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                          <span className="shrink-0 font-mono font-medium text-sp-text">
                            {m.alias}
                          </span>
                          <span
                            title={m.uri_or_path}
                            className="min-w-0 truncate font-mono text-sp-text-muted"
                          >
                            {middleTruncatePath(m.uri_or_path, 34)}
                          </span>
                        </div>
                        <button
                          type="button"
                          onClick={() =>
                            setMounts((prev) => prev.filter((item) => item.alias !== m.alias))
                          }
                          aria-label={t("agent.workspaceV2.mountRemoveBtn")}
                          className="rounded-sp-sm p-1 text-sp-text-muted outline-none transition-colors hover:bg-sp-danger-bg hover:text-sp-danger-text focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </li>
                    ))}
                  </ul>
                )}

                <div className="grid grid-cols-1 gap-2 sm:grid-cols-[140px_minmax(0,1fr)]">
                  <input
                    type="text"
                    value={mountAlias}
                    onChange={(e) => setMountAlias(e.target.value)}
                    onBlur={() => setMountAliasTouched(true)}
                    aria-label={t("agent.workspaceV2.mountAliasLabel")}
                    placeholder={t("agent.workspaceV2.mountAliasPlaceholder")}
                    className="h-8 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 font-mono text-xs text-sp-text placeholder:text-sp-text-muted outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary dark:bg-sp-card"
                  />
                  <div className="flex items-center gap-1.5">
                    <input
                      type="text"
                      value={mountPath}
                      onChange={(e) => setMountPath(e.target.value)}
                      aria-label={t("agent.workspaceV2.mountPathLabel")}
                      placeholder={t("agent.workspaceV2.mountPathPlaceholder")}
                      className="h-8 min-w-0 flex-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 font-mono text-xs text-sp-text placeholder:text-sp-text-muted outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary dark:bg-sp-card"
                    />
                    <button
                      type="button"
                      onClick={() => void handlePickMountFolder()}
                      aria-label={t("agent.workspaceV2.browseFolder")}
                      title={t("agent.workspaceV2.browseFolder")}
                      className="flex h-8 w-8 shrink-0 items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text-secondary outline-none transition-colors hover:bg-sp-hover hover:text-sp-text focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer dark:bg-sp-card"
                    >
                      <FolderOpen className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>

                {aliasErrorText && (
                  <div
                    className="text-xs text-sp-danger-text"
                    data-testid="workspace-v2-create-alias-error"
                  >
                    {aliasErrorText}
                  </div>
                )}

                <div className="flex justify-end">
                  <button
                    type="button"
                    disabled={!canAddMount}
                    onClick={handleAddPendingMount}
                    data-testid="workspace-v2-add-pending-mount-btn"
                    className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-xs font-medium text-sp-text outline-none transition-colors hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:cursor-not-allowed disabled:opacity-45 cursor-pointer dark:bg-sp-card"
                  >
                    <Plus className="h-3.5 w-3.5" />
                    <span>{t("agent.workspaceV2.mountAddBtn")}</span>
                  </button>
                </div>
              </div>
            )}
          </div>

          {error && (
            <div className="rounded-sp-md border border-sp-danger-text/30 bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text">
              {error}
            </div>
          )}

          <div className="flex items-center justify-end pt-1">
            <button
              type="submit"
              disabled={!canSubmit}
              data-testid="workspace-v2-create-submit-btn"
              className="rounded-full bg-zinc-900 px-5 py-2 text-xs font-medium text-white outline-none transition-opacity hover:opacity-90 focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:cursor-not-allowed disabled:opacity-40 cursor-pointer dark:bg-white dark:text-zinc-900"
            >
              {submitting
                ? t("agent.workspaceV2.creating")
                : t("agent.workspaceV2.createProjectBtn")}
            </button>
          </div>
        </form>
      </div>
    </div>,
    document.body,
  );
}
