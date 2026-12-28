import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  Copy,
  FileArchive,
  FileCode2,
  FileImage,
  FileJson2,
  FileSpreadsheet,
  FileText,
  FolderOpen,
  Globe2,
  MoreHorizontal,
  RefreshCw,
  type LucideIcon,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  copyLocalFilePath,
  copyLocalFilesToClipboard,
  generateFileThumbnail,
  openLocalDirInTerminal,
  openLocalFile,
  openLocalFileWith,
  revealLocalDirectory,
  revealLocalFile,
  saveLocalFileAs,
  statLocalFiles,
  type FileArtifactMeta,
  type FileThumbnailResult,
} from "@/lib/bridge";
import type { AgentExportCard } from "@/lib/generated/v3-contracts";
import {
  ArtifactContextMenu,
  MiddleTruncatedFilename,
  formatArtifactSize,
  type ArtifactActionKind,
  type ArtifactContextMenuItem,
} from "./ArtifactContextMenu";

export interface AgentArtifactDeliveryBarProps {
  files: readonly AgentExportCard[];
  onPreviewArtifact?: (file: AgentExportCard) => void;
  onOpenFile?: (path: string) => void | Promise<void>;
  onRevealFile?: (path: string) => void | Promise<void>;
  onRevealDirectory?: (dir: string) => void | Promise<void>;
  onCopyFiles?: (paths: string[]) => Promise<{ ok: boolean; count?: number; error?: string }>;
  onStatFiles?: (paths: string[]) => Promise<{ ok: true; items: FileArtifactMeta[] } | { ok: false; error: string }>;
  onLoadThumbnail?: (path: string, maxEdgePx?: number) => Promise<FileThumbnailResult>;
  onRunAction?: (action: ArtifactActionKind, item: ArtifactContextMenuItem) => void | Promise<void>;
}

const THUMBNAIL_FORMATS = new Set(["png", "jpg", "jpeg", "bmp", "webp", "gif", "tif", "tiff"]);

export function artifactCategoryIcon(format: string): LucideIcon {
  switch (format.toLowerCase()) {
    case "png":
    case "jpg":
    case "jpeg":
    case "bmp":
    case "webp":
    case "gif":
      return FileImage;
    case "tif":
    case "tiff":
    case "geojson":
    case "kml":
    case "gpkg":
    case "shp":
      return Globe2;
    case "csv":
    case "tsv":
    case "xlsx":
    case "xls":
      return FileSpreadsheet;
    case "json":
      return FileJson2;
    case "py":
    case "js":
      return FileCode2;
    case "zip":
    case "tar":
    case "gz":
    case "kmz":
      return FileArchive;
    default:
      return FileText;
  }
}

export function isVisualArtifactFormat(format: string): boolean {
  return THUMBNAIL_FORMATS.has(format.toLowerCase().replace(/^\./, ""));
}

function parentDirectoryOf(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  const idx = normalized.lastIndexOf("/");
  if (idx <= 0) return path;
  return path.slice(0, idx);
}

export function AgentArtifactDeliveryBar({
  files,
  onPreviewArtifact,
  onOpenFile,
  onRevealFile,
  onRevealDirectory,
  onCopyFiles,
  onStatFiles,
  onLoadThumbnail = generateFileThumbnail,
  onRunAction,
}: AgentArtifactDeliveryBarProps) {
  const { t } = useI18n();
  const uniqueFiles = useMemo(() => {
    const seen = new Set<string>();
    return files.filter((file, index) => {
      const key = file.path || `${file.filename}:${file.format}:${index}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
  }, [files]);

  const [thumbnails, setThumbnails] = useState<Record<string, string | null>>({});
  const [metaMap, setMetaMap] = useState<Record<string, FileArtifactMeta>>({});
  const [refreshNonce, setRefreshNonce] = useState(0);
  const [copiedBanner, setCopiedBanner] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [menuState, setMenuState] = useState<{
    open: boolean;
    x: number;
    y: number;
    item: ArtifactContextMenuItem | null;
  }>({ open: false, x: 0, y: 0, item: null });
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null && typeof window !== "undefined") {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    const visualFiles = uniqueFiles.filter(
      (f) => f.path && isVisualArtifactFormat(f.format || f.filename.split(".").pop() || ""),
    );
    for (const file of visualFiles) {
      if (!file.path) continue;
      void onLoadThumbnail(file.path, 160)
        .then((res) => {
          if (cancelled || !res.ok) return;
          setThumbnails((prev) =>
            prev[file.path] === res.data_url ? prev : { ...prev, [file.path]: res.data_url },
          );
        })
        .catch(() => {
          // Graceful icon fallback
        });
    }
    return () => {
      cancelled = true;
    };
  }, [uniqueFiles, onLoadThumbnail, refreshNonce]);

  const flashCopied = useCallback((message: string) => {
    setCopiedBanner(message);
    if (copyTimerRef.current !== null && typeof window !== "undefined") {
      window.clearTimeout(copyTimerRef.current);
    }
    if (typeof window !== "undefined") {
      copyTimerRef.current = window.setTimeout(() => {
        copyTimerRef.current = null;
        setCopiedBanner(null);
      }, 2200);
    }
  }, []);

  const executeAction = useCallback(
    async (action: ArtifactActionKind, item: ArtifactContextMenuItem) => {
      setActionError(null);
      try {
        if (onRunAction) {
          await onRunAction(action, item);
          return;
        }
        switch (action) {
          case "preview": {
            const matched = uniqueFiles.find((f) => f.path === item.path);
            if (matched && onPreviewArtifact) {
              onPreviewArtifact(matched);
            } else {
              await (onOpenFile ? onOpenFile(item.path) : openLocalFile(item.path));
            }
            break;
          }
          case "open_default": {
            if (onOpenFile) {
              await onOpenFile(item.path);
            } else {
              const res = await openLocalFile(item.path);
              if (!res.ok) setActionError(res.error);
            }
            break;
          }
          case "open_with": {
            const res = await openLocalFileWith(item.path);
            if (!res.ok) setActionError(res.error);
            break;
          }
          case "copy_file": {
            const res = onCopyFiles
              ? await onCopyFiles([item.path])
              : await copyLocalFilesToClipboard([item.path]);
            if (!res.ok) setActionError(res.error ?? "copy failed");
            else flashCopied(t("agent.fileActions.copiedFiles", { count: 1 }));
            break;
          }
          case "copy_path": {
            const res = await copyLocalFilePath(item.path);
            if (!res.ok) setActionError(res.error);
            else flashCopied(t("agent.fileActions.copiedPath"));
            break;
          }
          case "save_as": {
            const res = await saveLocalFileAs(item.path);
            if (!res.ok) setActionError(res.error);
            break;
          }
          case "reveal": {
            if (onRevealFile) {
              await onRevealFile(item.path);
            } else {
              const res = await revealLocalFile(item.path);
              if (!res.ok) setActionError(res.error);
            }
            break;
          }
          case "open_terminal": {
            const res = await openLocalDirInTerminal(item.path);
            if (!res.ok) setActionError(res.error);
            break;
          }
        }
      } catch (error) {
        setActionError(error instanceof Error ? error.message : String(error));
      }
    },
    [
      flashCopied,
      onCopyFiles,
      onOpenFile,
      onPreviewArtifact,
      onRevealFile,
      onRunAction,
      t,
      uniqueFiles,
    ],
  );

  if (uniqueFiles.length === 0) return null;

  const existingPaths = uniqueFiles
    .map((f) => f.path)
    .filter((p): p is string => Boolean(p) && metaMap[p]?.exists !== false);

  const commonDir = existingPaths.length > 0 ? parentDirectoryOf(existingPaths[0]) : "";

  const handleCopyAll = async () => {
    setActionError(null);
    if (existingPaths.length === 0) return;
    const res = onCopyFiles
      ? await onCopyFiles(existingPaths)
      : await copyLocalFilesToClipboard(existingPaths);
    if (!res.ok) {
      setActionError(res.error ?? "copy failed");
      return;
    }
    flashCopied(
      t("agent.fileActions.copiedFiles", { count: res.count ?? existingPaths.length }),
    );
  };

  const handleOpenFolder = async () => {
    setActionError(null);
    if (!commonDir) return;
    if (onRevealDirectory) {
      await onRevealDirectory(commonDir);
      return;
    }
    const res = await revealLocalDirectory(commonDir);
    if (!res.ok) {
      // Fallback to revealing the first verified file directly.
      const fallback = await revealLocalFile(existingPaths[0]);
      if (!fallback.ok) setActionError(fallback.error);
    }
  };

  const handleRefresh = async () => {
    setActionError(null);
    const paths = uniqueFiles.map((f) => f.path).filter(Boolean);
    if (paths.length === 0) return;
    const res = onStatFiles ? await onStatFiles(paths) : await statLocalFiles(paths);
    if (res.ok) {
      const next: Record<string, FileArtifactMeta> = {};
      for (const item of res.items) {
        next[item.path] = item;
      }
      setMetaMap(next);
    }
    setThumbnails({});
    setRefreshNonce((n) => n + 1);
  };

  const openMenuAt = (file: AgentExportCard, x: number, y: number) => {
    const meta = metaMap[file.path];
    setMenuState({
      open: true,
      x,
      y,
      item: {
        path: file.path,
        filename: file.filename,
        format: file.format || meta?.extension || "",
        sizeBytes: meta?.size_bytes ?? file.size_bytes ?? null,
      },
    });
  };

  return (
    <section
      data-testid="agent-exported-file-results"
      aria-label={t("agent.fileActions.deliverablesCount", { count: uniqueFiles.length })}
      className="mt-1 overflow-hidden rounded-sp-card border border-sp-line bg-sp-surface"
    >
      {/* Sleek Top Utility Bar */}
      <div
        data-testid="artifact-delivery-utility-bar"
        className="flex h-7 items-center justify-between gap-2 border-b border-sp-line bg-sp-canvas/50 px-2.5 text-xs text-sp-text-muted"
      >
        <div className="flex min-w-0 items-center gap-2">
          <span className="truncate font-medium text-sp-text-secondary tabular-nums">
            {t("agent.fileActions.deliverablesCount", { count: uniqueFiles.length })}
          </span>
          {copiedBanner && (
            <span
              role="status"
              data-testid="artifact-delivery-copied-pill"
              className="inline-flex shrink-0 items-center gap-1 rounded-full bg-sp-success-bg px-2 py-0.5 text-xs font-medium text-sp-success-text"
            >
              <Check className="h-3 w-3" aria-hidden="true" />
              {copiedBanner}
            </span>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-0.5">
          <button
            type="button"
            data-testid="artifact-bar-copy-all"
            onClick={() => void handleCopyAll()}
            disabled={existingPaths.length === 0}
            className="inline-flex h-5 items-center gap-1 rounded-sp-sm px-1.5 text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-40 cursor-pointer"
          >
            <Copy className="h-3 w-3" aria-hidden="true" />
            <span>{t("agent.fileActions.copyAll")}</span>
          </button>
          <button
            type="button"
            data-testid="artifact-bar-folder"
            onClick={() => void handleOpenFolder()}
            disabled={!commonDir}
            className="inline-flex h-5 items-center gap-1 rounded-sp-sm px-1.5 text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-40 cursor-pointer"
          >
            <FolderOpen className="h-3 w-3" aria-hidden="true" />
            <span>{t("agent.fileActions.folder")}</span>
          </button>
          <button
            type="button"
            data-testid="artifact-bar-refresh"
            onClick={() => void handleRefresh()}
            title={t("agent.fileActions.refresh")}
            aria-label={t("agent.fileActions.refresh")}
            className="inline-flex h-5 w-5 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            <RefreshCw className="h-3 w-3" aria-hidden="true" />
          </button>
        </div>
      </div>

      {actionError && (
        <div
          role="alert"
          data-testid="artifact-delivery-error"
          className="border-b border-sp-line bg-sp-danger-bg px-2.5 py-1 text-xs text-sp-danger-text"
        >
          {actionError}
        </div>
      )}

      {/* Compact Artifact Strip */}
      <div className="flex flex-wrap gap-1.5 p-2">
        {uniqueFiles.map((file, index) => {
          const meta = metaMap[file.path];
          const missing = meta?.exists === false;
          const ext = (file.format || meta?.extension || "").toUpperCase();
          const visual = isVisualArtifactFormat(ext);
          const thumbUrl = thumbnails[file.path] ?? null;
          const Icon = artifactCategoryIcon(ext);
          const sizeBytes = meta?.size_bytes ?? file.size_bytes;

          return (
            <div
              key={file.path || `${file.filename}:${file.format}:${index}`}
              data-testid="exported-file-link"
              data-format={file.format}
              onContextMenu={(event) => {
                event.preventDefault();
                openMenuAt(file, event.clientX, event.clientY);
              }}
              className={cn(
                "group relative flex h-12 min-h-[48px] max-w-[272px] items-center gap-2 rounded-sp-sm border border-sp-line bg-sp-card pl-1.5 pr-1 transition-colors duration-fast ease-sp hover:bg-sp-hover",
                missing && "opacity-55",
              )}
            >
              <button
                type="button"
                aria-label={t("agent.exportedFile.linkAria", { name: file.filename })}
                onClick={() => {
                  if (onPreviewArtifact) {
                    onPreviewArtifact(file);
                  } else {
                    void executeAction("preview", {
                      path: file.path,
                      filename: file.filename,
                      format: file.format,
                      sizeBytes,
                    });
                  }
                }}
                className="flex min-w-0 flex-1 items-center gap-2 text-left outline-none cursor-pointer focus-visible:ring-1 focus-visible:ring-sp-accent rounded-sp-sm"
              >
                {visual && thumbUrl ? (
                  <img
                    src={thumbUrl}
                    alt=""
                    aria-hidden="true"
                    className="h-9 w-9 shrink-0 rounded-sp-sm border border-sp-line object-cover bg-sp-canvas"
                  />
                ) : (
                  <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-sp-sm border border-sp-line/70 bg-sp-surface-muted text-sp-text-secondary">
                    <Icon className="h-4 w-4" aria-hidden="true" />
                  </span>
                )}
                <span className="flex min-w-0 flex-1 flex-col">
                  <MiddleTruncatedFilename
                    filename={file.filename}
                    className="text-[12px] font-medium text-sp-text"
                  />
                  <span className="flex items-center gap-1 text-xs text-sp-text-muted tabular-nums">
                    {ext && <span className="font-mono uppercase">{ext}</span>}
                    {typeof sizeBytes === "number" && (
                      <>
                        <span aria-hidden="true">·</span>
                        <span>{formatArtifactSize(sizeBytes)}</span>
                      </>
                    )}
                    {missing && (
                      <span className="text-sp-danger-text">{t("agent.fileActions.missing")}</span>
                    )}
                  </span>
                </span>
              </button>

              <button
                type="button"
                data-testid="artifact-card-menu-trigger"
                aria-label={t("agent.exportedFile.moreActions")}
                onClick={(event) => {
                  const rect = event.currentTarget.getBoundingClientRect();
                  openMenuAt(file, rect.right, rect.bottom + 4);
                }}
                className="flex h-6 w-6 shrink-0 items-center justify-center rounded-sp-sm text-sp-text-muted opacity-0 transition-opacity hover:bg-sp-surface hover:text-sp-text focus-visible:opacity-100 group-hover:opacity-100 cursor-pointer"
              >
                <MoreHorizontal className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </div>
          );
        })}
      </div>

      <ArtifactContextMenu
        open={menuState.open}
        anchorX={menuState.x}
        anchorY={menuState.y}
        item={menuState.item}
        onClose={() => setMenuState((prev) => ({ ...prev, open: false }))}
        onAction={(action, item) => void executeAction(action, item)}
      />
    </section>
  );
}
