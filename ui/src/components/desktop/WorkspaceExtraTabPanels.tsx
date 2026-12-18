/**
 * WorkspaceExtraTabPanels.tsx
 * Agent 右侧工作区「附加标签页」的呈现：新建标签页起始页、文件页签、浏览器页签。
 * 三个地理特色核心页签（地图 / 结果清单 / 任务与成果）仍由 DesktopAgentWorkbench 本体渲染。
 */

import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ExternalLink,
  FileImage,
  FileSpreadsheet,
  FileText,
  FolderOpen,
  Globe,
  RotateCcw,
  X,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import {
  openExternalUrl,
  openLocalFile,
  pickHostLocalFiles,
  previewLocalFile,
  previewLocalImage,
  revealLocalFile,
} from "@/lib/bridge";
import { Button } from "@/components/ui/button";
import { EmptyState } from "@/components/ui/EmptyState";
import { EmptyStateIcon } from "@/components/ui/EmptyStateVisuals";
import { Skeleton } from "@/components/ui/Skeleton";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";
import type { AgentExportCard } from "@/lib/generated/v3-contracts";
import type { AgentVerifiedWebSource } from "@/shell/api/agentStreamLogic";
import {
  fileExtensionOf,
  fileNameOf,
  previewKindOf,
  WORKSPACE_TAB_CATALOG,
  type WorkspaceTab,
  type WorkspaceTabKind,
} from "@/shell/api/workspaceTabs";
import { AgentMarkdownRenderer } from "./agent/AgentMarkdownRenderer";

/** Dialog filters: text previews, raster images, and everything else via external open. */
const FILE_PICKER_FILTERS = [
  "Supported preview (csv;json;md;markdown;txt;geojson;kml;xml;png;jpg;jpeg;webp;gif;bmp;pdf;docx;xlsx;pptx;tif;tiff;zip;shp;kmz)",
  "All files (*.*)",
];

function fileIconFor(kind: "text" | "image" | "external"): React.ComponentType<{ className?: string }> {
  if (kind === "image") return FileImage;
  if (kind === "text") return FileText;
  return FileSpreadsheet;
}

export interface WorkspaceTabStarterProps {
  /** 会话里已产出的文件（导出卡片），作为「最近打开」的快捷入口。 */
  recentFiles: readonly AgentExportCard[];
  onOpenKind: (kind: WorkspaceTabKind) => void;
  onOpenFile: (path: string) => void;
  onDismiss: () => void;
}

/** 新建标签页起始页：地址输入 + 「打开」类型清单 + 最近文件。 */
export function WorkspaceTabStarter({
  recentFiles,
  onOpenKind,
  onOpenFile,
  onDismiss,
}: WorkspaceTabStarterProps) {
  const { t } = useI18n();
  const [address, setAddress] = useState("");
  const inputRef = useRef<HTMLInputElement | null>(null);
  useEffect(() => {
    inputRef.current?.focus();
  }, []);
  const kindDescriptions: Record<WorkspaceTabKind, { label: string; description: string; icon: React.ReactNode }> = useMemo(
    () => ({
      files: {
        label: t("agent.workspaceTabs.kindFiles"),
        description: t("agent.workspaceTabs.kindFilesDesc"),
        icon: <FolderOpen className="h-4 w-4" aria-hidden="true" />,
      },
      browser: {
        label: t("agent.workspaceTabs.kindBrowser"),
        description: t("agent.workspaceTabs.kindBrowserDesc"),
        icon: <Globe className="h-4 w-4" aria-hidden="true" />,
      },
    }),
    [t],
  );
  const normalizedAddress = address.trim();
  const looksLikeUrl = /^https?:\/\//i.test(normalizedAddress) || /^[\w.-]+\.[a-z]{2,}(?:\/.*)?$/i.test(normalizedAddress);
  const suggestBrowser = normalizedAddress.length > 0 && looksLikeUrl;
  const uniqueRecent = useMemo(() => {
    const seen = new Set<string>();
    return recentFiles.filter((file) => {
      const key = `${file.filename}:${file.format}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    }).slice(0, 8);
  }, [recentFiles]);
  return (
    <div
      data-testid="agent-workspace-tab-starter"
      className="flex flex-col gap-4 rounded-lg border border-sp-line bg-sp-card p-4"
    >
      <div className="flex items-center justify-between">
        <h3 className="m-0 text-sm font-semibold text-sp-text">{t("agent.workspaceTabs.starterTitle")}</h3>
        <button
          type="button"
          aria-label={t("agent.workspaceTabs.dismissStarter")}
          onClick={onDismiss}
          className="inline-flex h-6 w-6 items-center justify-center rounded-full text-sp-text-secondary hover:bg-sp-hover cursor-pointer"
        >
          <X className="h-3.5 w-3.5" aria-hidden="true" />
        </button>
      </div>
      <form
        className="flex items-center gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          if (suggestBrowser) onOpenKind("browser");
          else if (normalizedAddress) onOpenFile(normalizedAddress);
        }}
      >
        <input
          ref={inputRef}
          data-testid="agent-workspace-starter-address"
          type="text"
          value={address}
          onChange={(event) => setAddress(event.target.value)}
          placeholder={t("agent.workspaceTabs.starterPlaceholder")}
          className="h-8 min-w-0 flex-1 rounded-full border border-sp-line bg-sp-surface px-3 text-xs text-sp-text outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
        />
      </form>
      <div className="flex flex-col gap-2">
        <span className="text-xs font-medium text-sp-text-muted">{t("agent.workspaceTabs.openSection")}</span>
        <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
          {WORKSPACE_TAB_CATALOG.map((kind) => {
            const meta = kindDescriptions[kind];
            return (
              <button
                key={kind}
                type="button"
                data-testid={`agent-workspace-open-${kind}`}
                onClick={() => onOpenKind(kind)}
                className="flex items-start gap-2 rounded-sp-card border border-sp-line bg-sp-surface p-3 text-left hover:bg-sp-hover cursor-pointer"
              >
                <span className="mt-0.5 text-sp-text-secondary">{meta.icon}</span>
                <span className="flex min-w-0 flex-col gap-0.5">
                  <span className="text-xs font-medium text-sp-text">{meta.label}</span>
                  <span className="text-xs leading-snug text-sp-text-muted">{meta.description}</span>
                </span>
              </button>
            );
          })}
        </div>
      </div>
      {uniqueRecent.length > 0 && (
        <div className="flex flex-col gap-1.5">
          <span className="text-xs font-medium text-sp-text-muted">{t("agent.workspaceTabs.recentFiles")}</span>
          <div className="flex flex-wrap gap-1.5">
            {uniqueRecent.map((file) => (
              <button
                key={`${file.path || file.filename}`}
                type="button"
                data-testid={`agent-workspace-recent-${file.filename}`}
                title={file.filename}
                onClick={() => onOpenFile(file.path)}
                className="inline-flex max-w-[14rem] items-center gap-1.5 rounded-full border border-sp-line bg-sp-surface px-2.5 py-1 text-xs text-sp-text hover:bg-sp-hover cursor-pointer"
              >
                <FileText className="h-3 w-3 shrink-0 text-sp-text-secondary" aria-hidden="true" />
                <span className="truncate">{file.filename}</span>
              </button>
            ))}
          </div>
        </div>
      )}
      <p className="m-0 text-xs leading-relaxed text-sp-text-muted">
        {t("agent.workspaceTabs.securityNote")}
      </p>
    </div>
  );
}

export interface WorkspaceFilesPanelProps {
  tab: WorkspaceTab;
  exportedFiles: readonly AgentExportCard[];
  onTabChange: (patch: { title?: string; path?: string | null }) => void;
}

type FilesPreviewState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "text"; content: string; truncated: boolean }
  | { status: "image"; dataUrl: string }
  | { status: "external" }
  | { status: "error"; message: string };

/** 文件页签：原生选择器选文件 / 点「最近」里的会话产物 → 文本或图片内联预览，其余外部打开。 */
export function WorkspaceFilesPanel({
  tab,
  exportedFiles,
  onTabChange,
}: WorkspaceFilesPanelProps) {
  const { t } = useI18n();
  const path = tab.path ?? "";
  const kind = path ? previewKindOf(path) : "external";
  const [preview, setPreview] = useState<FilesPreviewState>({ status: "idle" });
  const [error, setError] = useState<string | null>(null);
  const [loadingPick, setLoadingPick] = useState(false);
  const [reloadNonce, setReloadNonce] = useState(0);
  const showLoading = useDelayedFlag(preview.status === "loading");
  const pickAndApply = useCallback(async () => {
    setError(null);
    setLoadingPick(true);
    try {
      const picked = await pickHostLocalFiles(t("agent.workspaceTabs.pickFileTitle"), FILE_PICKER_FILTERS);
      if (!picked.ok) {
        if (picked.error) setError(picked.error);
        return;
      }
      const first = picked.paths && picked.paths.length > 0 ? picked.paths[0] : picked.path;
      if (!first) return;
      onTabChange({ title: fileNameOf(first), path: first });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingPick(false);
    }
  }, [onTabChange, t]);

  useEffect(() => {
    if (!path || kind === "external") {
      setPreview(kind === "external" ? { status: "external" } : { status: "idle" });
      return;
    }
    let cancelled = false;
    setPreview({ status: "loading" });
    if (kind === "text") {
      void previewLocalFile(path)
        .then((result) => {
          if (cancelled) return;
          if (!result.ok) {
            setPreview({ status: "error", message: result.error });
            return;
          }
          setPreview({ status: "text", content: result.content, truncated: result.truncated });
        })
        .catch((err: unknown) => {
          if (!cancelled) setPreview({ status: "error", message: err instanceof Error ? err.message : String(err) });
        });
    } else {
      void previewLocalImage(path)
        .then((result) => {
          if (cancelled) return;
          if (!result.ok) {
            setPreview({ status: "error", message: result.error });
            return;
          }
          setPreview({ status: "image", dataUrl: `data:${result.mime_type};base64,${result.data_base64}` });
        })
        .catch((err: unknown) => {
          if (!cancelled) setPreview({ status: "error", message: err instanceof Error ? err.message : String(err) });
        });
    }
    return () => {
      cancelled = true;
    };
  }, [path, kind, reloadNonce]);

  const runOpen = async () => {
    if (!path) return;
    setError(null);
    const result = await openLocalFile(path);
    if (!result.ok) setError(result.error || "");
  };
  const runReveal = async () => {
    if (!path) return;
    setError(null);
    const result = await revealLocalFile(path);
    if (!result.ok) setError(result.error || "");
  };

  const uniqueRecent = useMemo(() => {
    const seen = new Set<string>();
    return exportedFiles.filter((file) => {
      if (!file.path || seen.has(file.path)) return false;
      seen.add(file.path);
      return true;
    });
  }, [exportedFiles]);

  return (
    <div data-testid="agent-workspace-files-panel" className="flex min-h-0 flex-1 flex-col gap-2 overflow-hidden">
      <div className="flex shrink-0 flex-wrap items-center gap-1.5">
        <Button type="button" size="sm" variant="outline" onClick={() => void pickAndApply()} disabled={loadingPick} data-testid="agent-workspace-files-pick">
          <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
          {t("agent.workspaceTabs.pickFile")}
        </Button>
        {path && (
          <>
            <Button type="button" size="sm" variant="ghost" onClick={() => void runOpen()} data-testid="agent-workspace-files-open-external">
              <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
              {t("agent.exportedFile.open")}
            </Button>
            <Button type="button" size="sm" variant="ghost" onClick={() => void runReveal()} data-testid="agent-workspace-files-reveal">
              {t("agent.exportedFile.reveal")}
            </Button>
          </>
        )}
      </div>
      {error && (
        <div role="alert" data-testid="agent-workspace-files-error" className="rounded-sp-sm bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text">
          {error}
        </div>
      )}
      {!path ? (
        <div className="flex flex-1 flex-col gap-3 overflow-y-auto">
          <div className="rounded-sp-card border border-sp-line bg-sp-surface p-3 text-xs text-sp-text-secondary">
            {t("agent.workspaceTabs.filesEmptyHint")}
          </div>
          {uniqueRecent.length > 0 && (
            <div className="flex flex-col gap-1">
              <span className="text-xs font-medium text-sp-text-muted">{t("agent.workspaceTabs.recentFiles")}</span>
              {uniqueRecent.slice(0, 20).map((file) => (
                <button
                  key={file.path}
                  type="button"
                  data-testid={`agent-workspace-files-recent-${file.filename}`}
                  onClick={() => onTabChange({ title: file.filename, path: file.path })}
                  className="flex items-center gap-2 rounded-sp-sm px-2 py-1.5 text-left text-xs text-sp-text hover:bg-sp-hover cursor-pointer"
                >
                  <FileText className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" aria-hidden="true" />
                  <span className="min-w-0 flex-1 truncate">{file.filename}</span>
                  <span className="shrink-0 font-mono text-xs uppercase text-sp-text-muted">{file.format}</span>
                </button>
              ))}
            </div>
          )}
        </div>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-hidden">
          <div className="flex items-center gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1.5">
            <span
              data-testid="agent-workspace-files-kind"
              data-preview-kind={kind}
              className="text-sp-text-secondary"
            >
              {React.createElement(fileIconFor(kind), { className: "h-3.5 w-3.5" })}
            </span>
            <span className="min-w-0 flex-1 truncate text-xs font-medium text-sp-text" title={path}>
              {fileNameOf(path)}
            </span>
            <span className="shrink-0 font-mono text-xs uppercase text-sp-text-muted">{fileExtensionOf(path)}</span>
          </div>
          {preview.status === "loading" && (
            <div aria-busy="true" className="min-h-32 space-y-2 p-1">
              {showLoading
                ? [90, 72, 80, 64, 86].map((w, i) => <Skeleton key={i} className="h-3" style={{ width: `${w}%` }} />)
                : null}
            </div>
          )}
          {preview.status === "text" && (
            <div className="min-h-0 flex-1 overflow-auto" data-testid="agent-workspace-files-text-preview">
              {preview.truncated && (
                <p className="m-0 mb-2 rounded-sp-sm bg-sp-surface-muted px-3 py-2 text-xs text-sp-text-secondary">
                  {t("agent.exportedFile.previewTruncated")}
                </p>
              )}
              {fileExtensionOf(path) === "md" || fileExtensionOf(path) === "markdown" ? (
                <AgentMarkdownRenderer content={preview.content} />
              ) : (
                <pre className="m-0 whitespace-pre-wrap break-words rounded-sp-sm border border-sp-line bg-sp-canvas p-3 font-mono text-xs leading-relaxed text-sp-text">
                  {preview.content}
                </pre>
              )}
            </div>
          )}
          {preview.status === "image" && (
            <div className="flex min-h-0 flex-1 items-center justify-center overflow-auto rounded-sp-sm border border-sp-line bg-sp-canvas p-2" data-testid="agent-workspace-files-image-preview">
              <img src={preview.dataUrl} alt={fileNameOf(path)} className="max-h-full max-w-full object-contain" />
            </div>
          )}
          {preview.status === "external" && (
            <div className="flex flex-1 flex-col items-start gap-3 rounded-sp-card border border-sp-line bg-sp-card p-4" data-testid="agent-workspace-files-external">
              <p className="m-0 text-xs leading-relaxed text-sp-text-secondary">
                {t("agent.workspaceTabs.previewExternalHint", { format: fileExtensionOf(path).toUpperCase() || "?" })}
              </p>
              <Button type="button" size="sm" variant="outline" onClick={() => void runOpen()}>
                <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
                {t("agent.exportedFile.open")}
              </Button>
            </div>
          )}
          {preview.status === "error" && (
            <div role="alert" className="flex flex-col items-start gap-2 rounded-sp-card border border-sp-line bg-sp-card p-4" data-testid="agent-workspace-files-preview-error">
              <p className="m-0 text-xs text-sp-danger-text">{preview.message}</p>
              <Button type="button" size="sm" variant="outline" onClick={() => setReloadNonce((n) => n + 1)}>
                <RotateCcw className="h-3.5 w-3.5" aria-hidden="true" />
                {t("agent.exportedFile.retry")}
              </Button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

export interface WorkspaceBrowserPanelProps {
  tab: WorkspaceTab;
  sources: readonly AgentVerifiedWebSource[];
  onTabChange: (patch: { title?: string; url?: string | null; sourceId?: string | null }) => void;
}

/**
 * 浏览器页签：
 * 1) 受 Tauri CSP 限制（`frame-src 'none'`），不在应用内嵌第三方网页；
 * 2) 提供地址栏 → 用系统浏览器打开，并列出本会话已核验的网页来源（`web_search`/`web_fetch` 的 [S1]... 作为「最近打开」）。
 */
export function WorkspaceBrowserPanel({ tab, sources, onTabChange }: WorkspaceBrowserPanelProps) {
  const { t } = useI18n();
  const [address, setAddress] = useState(tab.url ?? "");
  const [error, setError] = useState<string | null>(null);
  const [opening, setOpening] = useState(false);
  useEffect(() => {
    setAddress(tab.url ?? "");
  }, [tab.id, tab.url]);
  const normalize = (raw: string): string | null => {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    const candidate = /^https?:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`;
    try {
      const parsed = new URL(candidate);
      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
      return parsed.toString();
    } catch {
      return null;
    }
  };
  const open = async (raw: string, title?: string, sourceId?: string | null) => {
    setError(null);
    const url = normalize(raw);
    if (!url) {
      setError(t("agent.workspaceTabs.invalidUrl"));
      return;
    }
    setOpening(true);
    try {
      const result = await openExternalUrl(url);
      if (!result.ok) {
        setError(result.error || t("agent.workspaceTabs.openUrlFailed"));
        return;
      }
      onTabChange({ url, title: title?.trim() || url, sourceId: sourceId ?? null });
    } finally {
      setOpening(false);
    }
  };
  const uniqueSources = useMemo(() => {
    const seen = new Set<string>();
    return sources.filter((source) => {
      if (seen.has(source.url)) return false;
      seen.add(source.url);
      return true;
    });
  }, [sources]);
  return (
    <div data-testid="agent-workspace-browser-panel" className="flex min-h-0 flex-1 flex-col gap-2 overflow-hidden">
      <form
        className="flex shrink-0 items-center gap-1.5"
        onSubmit={(event) => {
          event.preventDefault();
          void open(address, undefined, tab.sourceId ?? null);
        }}
      >
        <input
          data-testid="agent-workspace-browser-address"
          type="text"
          value={address}
          onChange={(event) => setAddress(event.target.value)}
          placeholder={t("agent.workspaceTabs.browserPlaceholder")}
          className="h-8 min-w-0 flex-1 rounded-full border border-sp-line bg-sp-surface px-3 text-xs text-sp-text outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
        />
        <Button type="submit" size="sm" variant="outline" disabled={opening} data-testid="agent-workspace-browser-go">
          <Globe className="h-3.5 w-3.5" aria-hidden="true" />
          {t("agent.workspaceTabs.browserOpen")}
        </Button>
      </form>
      {error && (
        <div role="alert" data-testid="agent-workspace-browser-error" className="rounded-sp-sm bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text">
          {error}
        </div>
      )}
      <p className="m-0 shrink-0 rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-2 text-xs leading-relaxed text-sp-text-secondary" data-testid="agent-workspace-browser-note">
        {t("agent.workspaceTabs.browserExternalNote")}
      </p>
      <div className="flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto">
        <span className="text-xs font-medium text-sp-text-muted">
          {t("agent.workspaceTabs.verifiedSources", { count: uniqueSources.length })}
        </span>
        {uniqueSources.length === 0 ? (
          <EmptyState
            kind="first-use"
            size="card"
            visual={<EmptyStateIcon name="search" size={22} />}
            title={t("agent.workspaceTabs.noSourcesTitle")}
            description={t("agent.workspaceTabs.noSourcesDesc")}
            className="w-full"
          />
        ) : (
          uniqueSources.map((source) => (
            <button
              key={source.source_id}
              type="button"
              data-testid={`agent-workspace-source-${source.source_id}`}
              onClick={() => void open(source.url, source.title, source.source_id)}
              className="flex min-w-0 flex-col gap-0.5 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-2 text-left hover:bg-sp-hover cursor-pointer"
            >
              <span className="flex items-center gap-1.5 text-xs font-medium text-sp-text">
                <span className="shrink-0 font-mono text-sp-text-muted">[{source.source_id}]</span>
                <span className="truncate">{source.title}</span>
              </span>
              <span className="truncate font-mono text-xs text-sp-text-muted">{source.url}</span>
            </button>
          ))
        )}
      </div>
    </div>
  );
}
