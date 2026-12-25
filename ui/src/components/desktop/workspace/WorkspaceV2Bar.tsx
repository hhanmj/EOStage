import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  Check,
  ChevronDown,
  FolderGit2,
  FolderLock,
  Layers,
  Plus,
  Settings2,
} from "lucide-react";
import { t } from "../../../i18n/index.ts";
import {
  getCachedActiveWorkspaceId,
  getCachedWorkspaceDetail,
  getCachedWorkspaceList,
  workspaceV2GetDetail,
  workspaceV2List,
  workspaceV2SelectActive,
} from "../../../lib/workspaceComputeBridge.ts";
import type {
  WorkspaceDetailView,
  WorkspaceSummaryView,
} from "../../../shell/api/workspaceComputeTypes.ts";
import { WorkspaceCreateModal } from "./WorkspaceCreateModal.tsx";
import { WorkspaceMountManager } from "./WorkspaceMountManager.tsx";

export interface WorkspaceV2BarProps {
  onActiveWorkspaceChange?: (detail: WorkspaceDetailView) => void;
}

export function WorkspaceV2Bar({ onActiveWorkspaceChange }: WorkspaceV2BarProps) {
  const initialList = getCachedWorkspaceList() ?? [];
  const initialActiveId =
    getCachedActiveWorkspaceId() ??
    initialList.find((item) => item.active)?.workspace.workspace_id ??
    null;
  const initialDetail = initialActiveId ? getCachedWorkspaceDetail(initialActiveId) : null;

  const [workspaces, setWorkspaces] = useState<WorkspaceSummaryView[]>(initialList);
  const [activeDetail, setActiveDetail] = useState<WorkspaceDetailView | null>(initialDetail);
  const [menuOpen, setMenuOpen] = useState(false);
  const [createOpen, setCreateOpen] = useState(false);
  const [mountsOpen, setMountsOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);

  const refresh = useCallback(async () => {
    try {
      const list = await workspaceV2List(false);
      setWorkspaces(list);
      const activeSummary = list.find((item) => item.active) ?? list[0] ?? null;
      if (activeSummary) {
        const detail = await workspaceV2GetDetail(activeSummary.workspace.workspace_id);
        setActiveDetail(detail);
        onActiveWorkspaceChange?.(detail);
      }
      setError(null);
    } catch (err) {
      setError(
        t("agent.workspaceV2.loadError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    }
  }, [onActiveWorkspaceChange]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    if (!menuOpen) return;
    const handleOutside = (event: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(event.target as Node)) {
        setMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", handleOutside);
    return () => document.removeEventListener("mousedown", handleOutside);
  }, [menuOpen]);

  const handleSelectWorkspace = async (workspaceId: string) => {
    setMenuOpen(false);
    try {
      const detail = await workspaceV2SelectActive(workspaceId);
      setActiveDetail(detail);
      onActiveWorkspaceChange?.(detail);
      const list = await workspaceV2List(false);
      setWorkspaces(list);
      setError(null);
    } catch (err) {
      setError(
        t("agent.workspaceV2.loadError", {
          error: err instanceof Error ? err.message : String(err),
        }),
      );
    }
  };

  const activeName =
    activeDetail?.workspace.name ??
    workspaces.find((w) => w.active)?.workspace.name ??
    t("agent.workspaceV2.title");
  const roCount =
    activeDetail?.mounts.filter((m) => m.zone === "R").length ??
    workspaces.find((w) => w.active)?.ro_mount_count ??
    0;
  const aoiName = activeDetail?.spatial_context?.aoi_name?.trim() || "";

  return (
    <div ref={containerRef} className="relative inline-flex items-center gap-1.5" data-testid="workspace-v2-bar">
      <button
        type="button"
        onClick={() => setMenuOpen((v) => !v)}
        aria-expanded={menuOpen}
        aria-label={t("agent.workspaceV2.switchWorkspace")}
        className="inline-flex max-w-[220px] items-center gap-1.5 rounded-sp-md border border-sp-line bg-sp-card px-2.5 py-1 text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover"
      >
        <FolderGit2 className="h-3.5 w-3.5 shrink-0 text-sp-accent" />
        <span className="truncate">{activeName}</span>
        <ChevronDown className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
      </button>

      {aoiName && (
        <span
          className="hidden items-center gap-1 rounded-full border border-sp-line bg-sp-card px-2 py-0.5 text-xs text-sp-text-secondary sm:inline-flex"
          data-testid="workspace-v2-aoi-badge"
        >
          <Layers className="h-3 w-3 text-sp-accent" />
          <span className="max-w-[140px] truncate">
            {t("agent.workspaceV2.aoiBoundBadge", { name: aoiName })}
          </span>
        </span>
      )}

      {roCount > 0 && (
        <button
          type="button"
          onClick={() => setMountsOpen(true)}
          className="hidden items-center gap-1 rounded-full border border-sp-line bg-sp-card px-2 py-0.5 text-xs text-sp-text-secondary transition-colors hover:bg-sp-hover md:inline-flex"
          data-testid="workspace-v2-ro-count-badge"
        >
          <FolderLock className="h-3 w-3 text-sp-text-muted" />
          <span>{t("agent.workspaceV2.mountsCount", { count: roCount })}</span>
        </button>
      )}

      {menuOpen && (
        <div
          className="absolute left-0 top-full z-40 mt-1.5 w-72 rounded-card border border-sp-line bg-sp-surface p-1.5 shadow-sp-lg"
          data-testid="workspace-v2-popover"
        >
          <div className="px-2 py-1 text-xs font-medium text-sp-text-muted">
            {t("agent.workspaceV2.switchWorkspace")}
          </div>

          <div className="max-h-56 space-y-0.5 overflow-y-auto">
            {workspaces.map((item) => {
              const isSelected =
                item.workspace.workspace_id === activeDetail?.workspace.workspace_id ||
                item.active;
              return (
                <button
                  key={item.workspace.workspace_id}
                  type="button"
                  onClick={() => void handleSelectWorkspace(item.workspace.workspace_id)}
                  className={`flex w-full items-center justify-between gap-2 rounded-sp-sm px-2.5 py-2 text-left text-xs transition-colors hover:bg-sp-hover ${
                    isSelected ? "bg-sp-hover text-sp-text" : "text-sp-text-secondary"
                  }`}
                >
                  <div className="min-w-0 flex-1">
                    <div className="truncate font-medium text-sp-text">
                      {item.workspace.name}
                    </div>
                    {item.workspace.root_dir && (
                      <div className="truncate font-mono text-xs text-sp-text-muted">
                        {item.workspace.root_dir}
                      </div>
                    )}
                  </div>
                  {isSelected && <Check className="h-3.5 w-3.5 shrink-0 text-sp-accent" />}
                </button>
              );
            })}
          </div>

          {error && (
            <div className="mt-1 rounded-sp-sm bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text">
              {error}
            </div>
          )}

          <div className="mt-1.5 space-y-1 border-t border-sp-line pt-1.5">
            {activeDetail && (
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false);
                  setMountsOpen(true);
                }}
                className="flex w-full items-center gap-2 rounded-sp-sm px-2.5 py-1.5 text-left text-xs font-medium text-sp-text transition-colors hover:bg-sp-hover"
              >
                <Settings2 className="h-3.5 w-3.5 text-sp-text-muted" />
                {t("agent.workspaceV2.manageMounts")}
              </button>
            )}
            <button
              type="button"
              onClick={() => {
                setMenuOpen(false);
                setCreateOpen(true);
              }}
              className="flex w-full items-center gap-2 rounded-sp-sm px-2.5 py-1.5 text-left text-xs font-medium text-sp-accent transition-colors hover:bg-sp-hover"
            >
              <Plus className="h-3.5 w-3.5" />
              {t("agent.workspaceV2.newWorkspace")}
            </button>
          </div>
        </div>
      )}

      <WorkspaceCreateModal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        onCreated={(detail) => {
          setActiveDetail(detail);
          onActiveWorkspaceChange?.(detail);
          void workspaceV2List(false).then(setWorkspaces).catch(() => {});
        }}
      />

      <WorkspaceMountManager
        open={mountsOpen}
        detail={activeDetail}
        onClose={() => setMountsOpen(false)}
        onUpdated={(detail) => {
          setActiveDetail(detail);
          onActiveWorkspaceChange?.(detail);
          void workspaceV2List(false).then(setWorkspaces).catch(() => {});
        }}
      />
    </div>
  );
}
