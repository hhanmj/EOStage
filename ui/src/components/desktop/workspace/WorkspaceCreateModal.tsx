import React, { useEffect, useMemo, useState } from "react";
import { ChevronDown, FolderOpen, Layers, Terminal, X } from "lucide-react";
import { t } from "../../../i18n/index.ts";
import {
  formatPythonEnvIdentity,
  formatPythonEnvLabel,
  slugifyWorkspaceName,
  workspaceV2Create,
  workspaceV2ListPythonEnvs,
  workspaceV2PickDirectory,
  workspaceV2SelectActive,
} from "../../../lib/workspaceComputeBridge.ts";
import type { PythonEnvView, WorkspaceDetailView } from "../../../shell/api/workspaceComputeTypes.ts";

export interface WorkspaceCreateModalProps {
  open: boolean;
  onClose: () => void;
  onCreated: (detail: WorkspaceDetailView) => void;
}

export function WorkspaceCreateModal({ open, onClose, onCreated }: WorkspaceCreateModalProps) {
  const [name, setName] = useState("");
  const [rootDir, setRootDir] = useState("");
  const [aoiName, setAoiName] = useState("");
  const [selectedEnv, setSelectedEnv] = useState<string>("");
  const [envMenuOpen, setEnvMenuOpen] = useState(false);
  const [envs, setEnvs] = useState<PythonEnvView[]>([]);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const slug = useMemo(() => slugifyWorkspaceName(name), [name]);

  useEffect(() => {
    if (!open) return;
    let active = true;
    setError(null);
    void workspaceV2ListPythonEnvs()
      .then((list) => {
        if (active) setEnvs(list);
      })
      .catch(() => {
        if (active) setEnvs([]);
      });
    return () => {
      active = false;
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      }
    };
    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  const canSubmit = name.trim().length > 0 && rootDir.trim().length > 0 && !submitting;

  const handlePickFolder = async () => {
    setError(null);
    try {
      const picked = await workspaceV2PickDirectory(
        t("agent.workspaceV2.rootDirLabel"),
        rootDir.trim() || null,
      );
      if (picked) setRootDir(picked);
    } catch (err) {
      setError(
        t("agent.workspaceV2.createError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    }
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
        initial_conda_env: selectedEnv || null,
        initial_spatial: aoiName.trim() ? { aoi_name: aoiName.trim() } : null,
      });
      const activeDetail = await workspaceV2SelectActive(created.workspace.workspace_id);
      setName("");
      setRootDir("");
      setAoiName("");
      setSelectedEnv("");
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

  const matchedEnv = selectedEnv ? envs.find((item) => item.name === selectedEnv) : null;
  const selectedEnvLabel = selectedEnv
    ? matchedEnv
      ? formatPythonEnvLabel(matchedEnv)
      : selectedEnv
    : t("agent.workspaceV2.pythonEnvDefault");

  return (
    <div
      className="fixed inset-0 z-[1200] flex items-center justify-center bg-sp-canvas/70 p-4"
      role="dialog"
      aria-modal="true"
      aria-label={t("agent.workspaceV2.createTitle")}
      data-testid="workspace-v2-create-modal"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="w-full max-w-lg rounded-sp-modal border border-sp-line bg-sp-surface shadow-sp-modal">
        <div className="flex items-start justify-between border-b border-sp-line px-5 py-4">
          <div className="min-w-0">
            <h2 className="text-sm font-semibold text-sp-text">
              {t("agent.workspaceV2.createTitle")}
            </h2>
            <p className="mt-1 text-xs text-sp-text-muted">
              {t("agent.workspaceV2.createSubtitle")}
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

        <form onSubmit={handleSubmit} className="space-y-4 px-5 py-4">
          <div>
            <label
              htmlFor="ws-v2-name"
              className="mb-1.5 block text-xs font-medium text-sp-text-secondary"
            >
              {t("agent.workspaceV2.nameLabel")}
            </label>
            <input
              id="ws-v2-name"
              type="text"
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={t("agent.workspaceV2.namePlaceholder")}
              className="w-full rounded-sp-md border border-sp-line bg-sp-card px-3 py-2 text-xs text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none"
            />
            <div
              className="mt-1 text-xs text-sp-text-muted"
              data-testid="workspace-v2-slug-preview"
            >
              {t("agent.workspaceV2.slugPreview", { slug })}
            </div>
          </div>

          <div>
            <label
              htmlFor="ws-v2-root-dir"
              className="mb-1.5 block text-xs font-medium text-sp-text-secondary"
            >
              {t("agent.workspaceV2.rootDirLabel")}
            </label>
            <div className="flex items-center gap-2">
              <input
                id="ws-v2-root-dir"
                type="text"
                value={rootDir}
                onChange={(e) => setRootDir(e.target.value)}
                placeholder={t("agent.workspaceV2.rootDirPlaceholder")}
                className="min-w-0 flex-1 rounded-sp-md border border-sp-line bg-sp-card px-3 py-2 font-mono text-xs text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none"
              />
              <button
                type="button"
                onClick={() => void handlePickFolder()}
                className="inline-flex shrink-0 items-center gap-1.5 rounded-sp-md border border-sp-line bg-sp-card px-3 py-2 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover"
              >
                <FolderOpen className="h-3.5 w-3.5 text-sp-accent" />
                {t("agent.workspaceV2.browseFolder")}
              </button>
            </div>
          </div>

          <div className="relative">
            <span className="mb-1.5 block text-xs font-medium text-sp-text-secondary">
              {t("agent.workspaceV2.pythonEnvLabel")}
            </span>
            <button
              type="button"
              onClick={() => setEnvMenuOpen((v) => !v)}
              aria-expanded={envMenuOpen}
              className="flex w-full items-center justify-between rounded-sp-md border border-sp-line bg-sp-card px-3 py-2 text-left text-xs text-sp-text transition-colors hover:bg-sp-hover"
            >
              <span className="inline-flex min-w-0 items-center gap-2 truncate">
                <Terminal className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">{selectedEnvLabel}</span>
              </span>
              <ChevronDown className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
            </button>
            {envMenuOpen && (
              <div className="absolute left-0 right-0 z-10 mt-1 max-h-44 overflow-y-auto rounded-sp-md border border-sp-line bg-sp-surface p-1 shadow-sp-overlay">
                <button
                  type="button"
                  onClick={() => {
                    setSelectedEnv("");
                    setEnvMenuOpen(false);
                  }}
                  className={`flex w-full items-center justify-between rounded-sp-sm px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-sp-hover ${
                    selectedEnv === "" ? "bg-sp-hover font-medium text-sp-accent" : "text-sp-text"
                  }`}
                >
                  <span>{t("agent.workspaceV2.pythonEnvDefault")}</span>
                </button>
                {envs.map((env) => {
                  const version = env.python_version.trim().replace(/^python\s+/i, "").trim();
                  return (
                    <button
                      key={`${env.kind}:${env.name}`}
                      type="button"
                      onClick={() => {
                        setSelectedEnv(env.name);
                        setEnvMenuOpen(false);
                      }}
                      className={`flex w-full items-center justify-between rounded-sp-sm px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-sp-hover ${
                        selectedEnv === env.name
                          ? "bg-sp-hover font-medium text-sp-accent"
                          : "text-sp-text"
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
                })}
              </div>
            )}
          </div>

          <div>
            <label
              htmlFor="ws-v2-aoi"
              className="mb-1.5 block text-xs font-medium text-sp-text-secondary"
            >
              {t("agent.workspaceV2.aoiLabel")}
            </label>
            <div className="relative">
              <Layers className="pointer-events-none absolute left-3 top-2.5 h-3.5 w-3.5 text-sp-text-muted" />
              <input
                id="ws-v2-aoi"
                type="text"
                value={aoiName}
                onChange={(e) => setAoiName(e.target.value)}
                placeholder={t("agent.workspaceV2.aoiPlaceholder")}
                className="w-full rounded-sp-md border border-sp-line bg-sp-card py-2 pl-8 pr-3 text-xs text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none"
              />
            </div>
          </div>

          {error && (
            <div className="rounded-sp-md border border-sp-danger-text/30 bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text">
              {error}
            </div>
          )}

          <div className="flex items-center justify-end gap-2 border-t border-sp-line pt-3">
            <button
              type="button"
              onClick={onClose}
              className="rounded-sp-md border border-sp-line bg-sp-card px-3 py-1.5 text-xs font-medium text-sp-text-secondary transition-colors hover:bg-sp-hover hover:text-sp-text"
            >
              {t("agent.workspaceV2.cancel")}
            </button>
            <button
              type="submit"
              disabled={!canSubmit}
              className="rounded-sp-md bg-sp-accent-fill px-3.5 py-1.5 text-xs font-medium text-sp-accent-ink transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
            >
              {submitting
                ? t("agent.workspaceV2.creating")
                : t("agent.workspaceV2.createAndSwitch")}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
