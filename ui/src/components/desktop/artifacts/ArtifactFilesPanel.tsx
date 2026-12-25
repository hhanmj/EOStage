import React, { useCallback, useEffect, useMemo, useState } from "react";
import {
  AlertCircle,
  Check,
  Copy,
  Download,
  ExternalLink,
  FolderOpen,
  Maximize2,
  Minimize2,
  MoreHorizontal,
  RefreshCw,
  RotateCcw,
  Search,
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
  previewFileArtifact,
  revealLocalFile,
  saveLocalFileAs,
  statLocalFiles,
  type FileArtifactMeta,
  type FilePreviewPayloadResult,
} from "@/lib/bridge";
import type { AgentExportCard } from "@/lib/generated/v3-contracts";
import { AgentMarkdownRenderer } from "../agent/AgentMarkdownRenderer";
import {
  artifactCategoryIcon,
  isVisualArtifactFormat,
} from "./AgentArtifactDeliveryBar";
import {
  ArtifactContextMenu,
  MiddleTruncatedFilename,
  formatArtifactSize,
  type ArtifactActionKind,
  type ArtifactContextMenuItem,
} from "./ArtifactContextMenu";

export type ArtifactFilterCategory = "all" | "image" | "geo" | "table" | "document";

export interface ArtifactFilesPanelProps {
  files: readonly AgentExportCard[];
  selectedPath: string | null;
  onSelectPath: (path: string) => void;
  onPreviewFile?: (path: string) => Promise<FilePreviewPayloadResult>;
  onStatFiles?: (paths: string[]) => Promise<{ ok: true; items: FileArtifactMeta[] } | { ok: false; error: string }>;
  onLoadThumbnail?: (path: string, maxEdgePx?: number) => Promise<{ ok: true; data_url: string | null } | { ok: false; error: string }>;
}

function fileFormatOf(file: Pick<AgentExportCard, "format" | "filename">): string {
  const explicit = (file.format || "").trim().replace(/^\./, "");
  if (explicit) return explicit;
  const idx = (file.filename || "").lastIndexOf(".");
  return idx >= 0 && idx + 1 < file.filename.length ? file.filename.slice(idx + 1) : "";
}

function isMacHost(): boolean {
  if (typeof navigator === "undefined") return false;
  return /mac/i.test(navigator.platform || navigator.userAgent || "");
}

function matchesCategory(format: string, filter: ArtifactFilterCategory): boolean {
  if (filter === "all") return true;
  const ext = format.toLowerCase().replace(/^\./, "");
  switch (filter) {
    case "image":
      return ["png", "jpg", "jpeg", "bmp", "webp", "gif"].includes(ext);
    case "geo":
      return ["tif", "tiff", "img", "vrt", "geojson", "kml", "kmz", "shp", "gpkg", "nc", "h5"].includes(ext);
    case "table":
      return ["csv", "tsv", "xlsx", "xls", "parquet"].includes(ext);
    case "document":
      return ["md", "markdown", "txt", "pdf", "json", "xml", "log", "yaml", "yml"].includes(ext);
  }
}

export function ArtifactFilesPanel({
  files,
  selectedPath,
  onSelectPath,
  onPreviewFile = previewFileArtifact,
  onStatFiles,
  onLoadThumbnail = generateFileThumbnail,
}: ArtifactFilesPanelProps) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<ArtifactFilterCategory>("all");
  const [metaMap, setMetaMap] = useState<Record<string, FileArtifactMeta>>({});
  const [thumbs, setThumbs] = useState<Record<string, string | null>>({});
  const [preview, setPreview] = useState<
    | { status: "idle" }
    | { status: "loading" }
    | { status: "ready"; payload: Extract<FilePreviewPayloadResult, { ok: true }> }
    | { status: "error"; message: string }
  >({ status: "idle" });
  const [zoomFull, setZoomFull] = useState(false);
  const [reloadNonce, setReloadNonce] = useState(0);
  const [statusNotice, setStatusNotice] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [menuState, setMenuState] = useState<{
    open: boolean;
    x: number;
    y: number;
    item: ArtifactContextMenuItem | null;
  }>({ open: false, x: 0, y: 0, item: null });

  const uniqueFiles = useMemo(() => {
    const seen = new Set<string>();
    return files.filter((f) => {
      if (!f.path || seen.has(f.path)) return false;
      seen.add(f.path);
      return true;
    });
  }, [files]);

  const filteredFiles = useMemo(() => {
    const q = query.trim().toLowerCase();
    return uniqueFiles.filter((f) => {
      const ext = fileFormatOf(f);
      if (!matchesCategory(ext, category)) return false;
      if (!q) return true;
      return (
        f.filename.toLowerCase().includes(q) ||
        ext.toLowerCase().includes(q) ||
        f.path.toLowerCase().includes(q)
      );
    });
  }, [uniqueFiles, query, category]);

  const activeFile = useMemo(() => {
    if (selectedPath) {
      const match = uniqueFiles.find((f) => f.path === selectedPath);
      if (match) return match;
    }
    return filteredFiles[0] ?? uniqueFiles[0] ?? null;
  }, [selectedPath, uniqueFiles, filteredFiles]);

  const refreshMetadata = useCallback(async () => {
    const paths = uniqueFiles.map((f) => f.path).filter(Boolean);
    if (paths.length === 0) return;
    const res = onStatFiles ? await onStatFiles(paths) : await statLocalFiles(paths);
    if (res.ok) {
      const next: Record<string, FileArtifactMeta> = {};
      for (const item of res.items) next[item.path] = item;
      setMetaMap(next);
    }
    setThumbs({});
    setReloadNonce((n) => n + 1);
  }, [onStatFiles, uniqueFiles]);

  useEffect(() => {
    let cancelled = false;
    for (const file of uniqueFiles) {
      if (!isVisualArtifactFormat(fileFormatOf(file))) continue;
      void onLoadThumbnail(file.path, 96)
        .then((res) => {
          if (cancelled || !res.ok) return;
          setThumbs((prev) => ({ ...prev, [file.path]: res.data_url }));
        })
        .catch(() => {});
    }
    return () => {
      cancelled = true;
    };
  }, [onLoadThumbnail, uniqueFiles, reloadNonce]);

  useEffect(() => {
    if (!activeFile) {
      setPreview({ status: "idle" });
      return;
    }
    let cancelled = false;
    setPreview({ status: "loading" });
    setZoomFull(false);
    void onPreviewFile(activeFile.path)
      .then((res) => {
        if (cancelled) return;
        if (!res.ok) {
          setPreview({ status: "error", message: res.error });
          return;
        }
        setPreview({ status: "ready", payload: res });
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        setPreview({
          status: "error",
          message: error instanceof Error ? error.message : String(error),
        });
      });
    return () => {
      cancelled = true;
    };
  }, [activeFile?.path, onPreviewFile, reloadNonce]);

  const flashNotice = (msg: string) => {
    setStatusNotice(msg);
    if (typeof window !== "undefined") {
      window.setTimeout(() => setStatusNotice(null), 2000);
    }
  };

  const runAction = async (action: ArtifactActionKind, item: ArtifactContextMenuItem) => {
    setActionError(null);
    try {
      switch (action) {
        case "preview":
          onSelectPath(item.path);
          break;
        case "open_default": {
          const res = await openLocalFile(item.path);
          if (!res.ok) setActionError(res.error);
          break;
        }
        case "open_with": {
          const res = await openLocalFileWith(item.path);
          if (!res.ok) setActionError(res.error);
          break;
        }
        case "copy_file": {
          const res = await copyLocalFilesToClipboard([item.path]);
          if (!res.ok) setActionError(res.error);
          else flashNotice(t("agent.fileActions.copiedFiles", { count: 1 }));
          break;
        }
        case "copy_path": {
          const res = await copyLocalFilePath(item.path);
          if (!res.ok) setActionError(res.error);
          else flashNotice(t("agent.fileActions.copiedPath"));
          break;
        }
        case "save_as": {
          const res = await saveLocalFileAs(item.path);
          if (!res.ok) setActionError(res.error);
          break;
        }
        case "reveal": {
          const res = await revealLocalFile(item.path);
          if (!res.ok) setActionError(res.error);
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
  };

  const categories: Array<{ id: ArtifactFilterCategory; label: string }> = [
    { id: "all", label: t("agent.filesPanel.filterAll") },
    { id: "image", label: t("agent.filesPanel.filterImage") },
    { id: "geo", label: t("agent.filesPanel.filterGeo") },
    { id: "table", label: t("agent.filesPanel.filterTable") },
    { id: "document", label: t("agent.filesPanel.filterDocument") },
  ];

  const handleCopyAllVisible = async () => {
    const paths = filteredFiles
      .map((f) => f.path)
      .filter((p) => metaMap[p]?.exists !== false);
    if (paths.length === 0) return;
    const res = await copyLocalFilesToClipboard(paths);
    if (!res.ok) setActionError(res.error);
    else flashNotice(t("agent.fileActions.copiedFiles", { count: res.count }));
  };

  return (
    <div
      data-testid="agent-files-panel"
      className="flex flex-1 min-h-0 flex-col overflow-hidden rounded-lg border border-sp-line bg-sp-card"
    >
      {/* Top Search & Filter Toolbar */}
      <div className="shrink-0 space-y-2 border-b border-sp-line bg-sp-surface p-2.5">
        <div className="flex items-center gap-1.5">
          <div className="relative flex-1">
            <Search
              className="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-sp-text-muted"
              aria-hidden="true"
            />
            <input
              type="text"
              data-testid="files-panel-search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("agent.filesPanel.searchPlaceholder")}
              className="h-7 w-full rounded-sp-sm border border-sp-line bg-sp-canvas pl-7 pr-2 text-xs text-sp-text placeholder:text-sp-text-muted outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
            />
          </div>
          <button
            type="button"
            onClick={() => void handleCopyAllVisible()}
            disabled={filteredFiles.length === 0}
            title={t("agent.fileActions.copyAll")}
            className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-40 cursor-pointer"
          >
            <Copy className="h-3 w-3" aria-hidden="true" />
            <span>{t("agent.fileActions.copyAll")}</span>
          </button>
          <button
            type="button"
            onClick={() => void refreshMetadata()}
            title={t("agent.fileActions.refresh")}
            aria-label={t("agent.fileActions.refresh")}
            className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
        <div className="flex flex-wrap items-center gap-1">
          {categories.map((cat) => (
            <button
              key={cat.id}
              type="button"
              onClick={() => setCategory(cat.id)}
              className={cn(
                "rounded-full px-2 py-0.5 text-xs transition-colors cursor-pointer",
                category === cat.id
                  ? "bg-sp-accent/15 font-medium text-sp-accent-strong"
                  : "bg-sp-hover text-sp-text-secondary hover:text-sp-text",
              )}
            >
              {cat.label}
            </button>
          ))}
          {statusNotice && (
            <span className="ml-auto inline-flex items-center gap-1 text-xs text-sp-success-text">
              <Check className="h-3 w-3" aria-hidden="true" />
              {statusNotice}
            </span>
          )}
        </div>
      </div>

      {/* Artifact List */}
      <div className="max-h-[40%] shrink-0 overflow-y-auto border-b border-sp-line p-1.5">
        {filteredFiles.length === 0 ? (
          <div className="px-3 py-6 text-center text-xs text-sp-text-muted">
            {uniqueFiles.length === 0
              ? t("agent.filesPanel.emptySession")
              : t("agent.filesPanel.emptySearch")}
          </div>
        ) : (
          <ul className="flex flex-col gap-0.5">
            {filteredFiles.map((file) => {
              const meta = metaMap[file.path];
              const missing = meta?.exists === false;
              const isSelected = activeFile?.path === file.path;
              const Icon = artifactCategoryIcon(fileFormatOf(file));
              const thumb = thumbs[file.path] ?? null;
              const displayFormat = fileFormatOf(file) || meta?.extension || "";

              return (
                <li key={file.path}>
                  <button
                    type="button"
                    data-testid="files-panel-list-item"
                    aria-pressed={isSelected}
                    onClick={() => onSelectPath(file.path)}
                    onContextMenu={(event) => {
                      event.preventDefault();
                      setMenuState({
                        open: true,
                        x: event.clientX,
                        y: event.clientY,
                        item: {
                          path: file.path,
                          filename: file.filename,
                          format: file.format || meta?.extension || "",
                          sizeBytes: meta?.size_bytes ?? file.size_bytes ?? null,
                        },
                      });
                    }}
                    className={cn(
                      "flex w-full items-center gap-2 rounded-sp-sm px-2 py-1.5 text-left text-xs transition-colors cursor-pointer",
                      isSelected
                        ? "bg-sp-selected text-sp-text font-medium"
                        : "hover:bg-sp-hover text-sp-text-secondary",
                      missing && "opacity-55",
                    )}
                  >
                    {thumb ? (
                      <img
                        src={thumb}
                        alt=""
                        aria-hidden="true"
                        className="h-7 w-7 shrink-0 rounded-sp-sm border border-sp-line object-cover"
                      />
                    ) : (
                      <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-sp-sm bg-sp-surface-muted text-sp-text-secondary">
                        <Icon className="h-3.5 w-3.5" aria-hidden="true" />
                      </span>
                    )}
                    <span className="min-w-0 flex-1">
                      <MiddleTruncatedFilename
                        filename={file.filename}
                        className="text-sp-text"
                      />
                      <span className="block truncate text-xs text-sp-text-muted tabular-nums">
                        {displayFormat.toUpperCase()} ·{" "}
                        {formatArtifactSize(meta?.size_bytes ?? file.size_bytes)}
                        {missing ? ` · ${t("agent.fileActions.missing")}` : ""}
                      </span>
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>

      {/* Bottom Split: In-App Artifact Previewer */}
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {activeFile && (
          <div className="flex h-9 shrink-0 items-center justify-between gap-2 border-b border-sp-line bg-sp-surface px-2.5">
            <MiddleTruncatedFilename
              filename={activeFile.filename}
              title={activeFile.path}
              className="flex-1 text-xs font-medium text-sp-text"
            />
            <div className="flex shrink-0 items-center gap-0.5">
              <button
                type="button"
                title={t("agent.fileActions.openDefault")}
                onClick={() =>
                  void runAction("open_default", {
                    path: activeFile.path,
                    filename: activeFile.filename,
                    format: activeFile.format,
                    sizeBytes: activeFile.size_bytes,
                  })
                }
                className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
              >
                <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
              <button
                type="button"
                title={t("agent.fileActions.copyFile")}
                onClick={() =>
                  void runAction("copy_file", {
                    path: activeFile.path,
                    filename: activeFile.filename,
                    format: activeFile.format,
                    sizeBytes: activeFile.size_bytes,
                  })
                }
                className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
              >
                <Copy className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
              <button
                type="button"
                title={t("agent.fileActions.saveAs")}
                onClick={() =>
                  void runAction("save_as", {
                    path: activeFile.path,
                    filename: activeFile.filename,
                    format: activeFile.format,
                    sizeBytes: activeFile.size_bytes,
                  })
                }
                className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
              >
                <Download className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
              <button
                type="button"
                title={isMacHost() ? t("agent.fileActions.revealMac") : t("agent.fileActions.revealWin")}
                onClick={() =>
                  void runAction("reveal", {
                    path: activeFile.path,
                    filename: activeFile.filename,
                    format: fileFormatOf(activeFile),
                    sizeBytes: activeFile.size_bytes,
                  })
                }
                className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
              >
                <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
              <button
                type="button"
                title={t("agent.exportedFile.moreActions")}
                onClick={(event) => {
                  const rect = event.currentTarget.getBoundingClientRect();
                  setMenuState({
                    open: true,
                    x: rect.right,
                    y: rect.bottom + 4,
                    item: {
                      path: activeFile.path,
                      filename: activeFile.filename,
                      format: activeFile.format,
                      sizeBytes: metaMap[activeFile.path]?.size_bytes ?? activeFile.size_bytes,
                    },
                  });
                }}
                className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
              >
                <MoreHorizontal className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </div>
          </div>
        )}

        {actionError && (
          <div className="shrink-0 bg-sp-danger-bg px-3 py-1.5 text-xs text-sp-danger-text">
            {actionError}
          </div>
        )}

        <div className="min-h-0 flex-1 overflow-auto p-3">
          {!activeFile && (
            <div className="flex h-full items-center justify-center text-xs text-sp-text-muted">
              {t("agent.filesPanel.selectToPreview")}
            </div>
          )}

          {activeFile && preview.status === "loading" && (
            <div className="flex h-full items-center justify-center text-xs text-sp-text-muted">
              {t("agent.exportedFile.loadingPreview")}
            </div>
          )}

          {activeFile && preview.status === "error" && (
            <div className="flex flex-col items-start gap-2 rounded-sp-card border border-sp-line bg-sp-surface p-3 text-xs">
              <div className="flex items-center gap-1.5 font-medium text-sp-danger-text">
                <AlertCircle className="h-4 w-4" aria-hidden="true" />
                {t("agent.exportedFile.previewLoadFailed")}
              </div>
              <p className="m-0 break-words text-sp-text-secondary">{preview.message}</p>
              <button
                type="button"
                onClick={() => setReloadNonce((n) => n + 1)}
                className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line px-2 text-sp-text hover:bg-sp-hover cursor-pointer"
              >
                <RotateCcw className="h-3 w-3" aria-hidden="true" />
                {t("agent.exportedFile.retry")}
              </button>
            </div>
          )}

          {activeFile && preview.status === "ready" && preview.payload.kind === "image" && (
            <div className="flex flex-col gap-2">
              <div className="flex items-center justify-between text-xs text-sp-text-muted tabular-nums">
                <span>
                  {preview.payload.natural_width > 0
                    ? `${preview.payload.natural_width} × ${preview.payload.natural_height}`
                    : "—"}
                  {" · "}
                  {formatArtifactSize(preview.payload.size_bytes)}
                </span>
                <button
                  type="button"
                  onClick={() => setZoomFull((z) => !z)}
                  className="inline-flex items-center gap-1 rounded-sp-sm px-1.5 py-0.5 text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                >
                  {zoomFull ? (
                    <Minimize2 className="h-3 w-3" aria-hidden="true" />
                  ) : (
                    <Maximize2 className="h-3 w-3" aria-hidden="true" />
                  )}
                  <span>{zoomFull ? t("agent.filesPanel.zoomFit") : t("agent.filesPanel.zoomActual")}</span>
                </button>
              </div>
              <div
                className="overflow-auto rounded-sp-sm border border-sp-line p-2"
                style={{
                  backgroundImage:
                    "repeating-conic-gradient(rgba(128,128,128,0.12) 0% 25%, transparent 0% 50%)",
                  backgroundSize: "16px 16px",
                }}
              >
                <img
                  src={preview.payload.data_url}
                  alt={activeFile.filename}
                  className={cn(
                    "mx-auto block rounded-sp-sm",
                    zoomFull ? "max-w-none" : "max-h-[420px] max-w-full object-contain",
                  )}
                />
              </div>
            </div>
          )}

          {activeFile && preview.status === "ready" && preview.payload.kind === "table" && (
            <div className="flex flex-col gap-2">
              <div className="flex items-center justify-between text-xs text-sp-text-muted tabular-nums">
                <span>
                  {t("agent.filesPanel.tableStats", {
                    cols: preview.payload.headers.length,
                    rows: preview.payload.rows.length,
                  })}
                </span>
                {preview.payload.truncated && (
                  <span className="rounded-sp-sm bg-sp-surface-muted px-1.5 py-0.5">
                    {t("agent.filesPanel.tableTruncated")}
                  </span>
                )}
              </div>
              <div className="max-h-[460px] overflow-auto rounded-sp-sm border border-sp-line">
                <table className="w-full border-collapse text-left text-xs">
                  <thead className="sticky top-0 bg-sp-surface text-sp-text">
                    <tr>
                      {preview.payload.headers.map((h, i) => (
                        <th
                          key={i}
                          className="border-b border-sp-line px-2 py-1 font-medium whitespace-nowrap"
                        >
                          {h}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-sp-line font-mono text-sp-text-secondary">
                    {preview.payload.rows.map((row, ri) => (
                      <tr key={ri} className="hover:bg-sp-hover/60">
                        {row.map((cell, ci) => (
                          <td key={ci} className="max-w-[200px] truncate px-2 py-1" title={cell}>
                            {cell}
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {activeFile && preview.status === "ready" && preview.payload.kind === "text" && (
            <div className="flex flex-col gap-2">
              {preview.payload.truncated && (
                <p className="m-0 rounded-sp-sm bg-sp-surface-muted px-2.5 py-1 text-xs text-sp-text-secondary">
                  {t("agent.exportedFile.previewTruncated")}
                </p>
              )}
              {preview.payload.language_hint === "markdown" ? (
                <AgentMarkdownRenderer content={preview.payload.content} />
              ) : (
                <pre className="m-0 overflow-x-auto whitespace-pre-wrap break-words rounded-sp-sm border border-sp-line bg-sp-canvas p-2.5 font-mono text-xs leading-relaxed text-sp-text">
                  {preview.payload.content}
                </pre>
              )}
            </div>
          )}

          {activeFile && preview.status === "ready" && preview.payload.kind === "geo_quicklook" && (
            <div className="flex flex-col gap-2.5">
              <div className="flex flex-wrap items-center gap-1.5 text-xs">
                <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 font-medium text-sp-text">
                  {preview.payload.summary}
                </span>
                {preview.payload.crs && (
                  <span className="rounded-sp-sm bg-sp-surface-muted px-2 py-0.5 font-mono text-sp-text-secondary">
                    {preview.payload.crs}
                  </span>
                )}
              </div>
              {preview.payload.bounds && (
                <div className="font-mono text-xs text-sp-text-muted tabular-nums">
                  BBox: [{preview.payload.bounds.map((v) => v.toFixed(4)).join(", ")}]
                </div>
              )}
              {preview.payload.data_url ? (
                <img
                  src={preview.payload.data_url}
                  alt={activeFile.filename}
                  className="max-h-[380px] w-full rounded-sp-sm border border-sp-line bg-sp-canvas object-contain"
                />
              ) : (
                <div className="rounded-sp-sm border border-sp-line bg-sp-surface p-3 text-xs text-sp-text-secondary">
                  {t("agent.filesPanel.geoNoQuicklook")}
                </div>
              )}
            </div>
          )}

          {activeFile &&
            preview.status === "ready" &&
            preview.payload.kind === "unsupported" &&
            (() => {
              const unsupported = preview.payload;
              return (
                <div className="flex flex-col items-start gap-2 rounded-sp-card border border-sp-line bg-sp-surface p-4 text-xs text-sp-text-secondary">
                  <p className="m-0">
                    {t("agent.exportedFile.previewUnsupported", {
                      format: fileFormatOf(activeFile).toUpperCase(),
                    })}
                  </p>
                  <button
                    type="button"
                    onClick={() =>
                      void runAction("open_default", {
                        path: activeFile.path,
                        filename: activeFile.filename,
                        format: activeFile.format,
                        sizeBytes: unsupported.size_bytes,
                      })
                    }
                    className="inline-flex h-7 items-center gap-1.5 rounded-sp-sm border border-sp-line px-2.5 text-sp-text hover:bg-sp-hover cursor-pointer"
                  >
                    <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
                    {t("agent.fileActions.openDefault")}
                  </button>
                </div>
              );
            })()}
        </div>
      </div>

      <ArtifactContextMenu
        open={menuState.open}
        anchorX={menuState.x}
        anchorY={menuState.y}
        item={menuState.item}
        onClose={() => setMenuState((prev) => ({ ...prev, open: false }))}
        onAction={(action, item) => void runAction(action, item)}
      />
    </div>
  );
}
