/**
 * ExportedFileCard.tsx
 * 最终回复中的紧凑文件链接与只读预览抽屉。
 * 文件链接只展示文件类型图标和文件名；真实路径仅用于已有的授权原生命令，
 * 不进入可见文案、可访问名称或模型可见轨迹。
 */

import React, { useEffect, useMemo, useState } from "react";
import {
  AlertCircle,
  ExternalLink,
  FileArchive,
  FileJson2,
  FileSpreadsheet,
  FileText,
  Map,
  RotateCcw,
  type LucideIcon,
} from "lucide-react";
import { useI18n } from "@/i18n";
import {
  openLocalFile,
  previewLocalFile,
  revealLocalFile,
  type LocalFilePreviewResult,
} from "@/lib/bridge";
import { Button } from "@/components/ui/button";
import { InspectionDrawer } from "@/components/ui/InspectionDrawer";
import { Skeleton } from "@/components/ui/Skeleton";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";
import type { AgentExportCard } from "@/lib/generated/v3-contracts";
import type { MenuNode } from "@/shell/api/sessionOrganize";
import { SessionActionMenu } from "./SessionActionMenu";
import { AgentMarkdownRenderer } from "./agent/AgentMarkdownRenderer";

import {
  AgentArtifactDeliveryBar,
} from "./artifacts/AgentArtifactDeliveryBar";

export interface ExportedFileCardProps {
  card: AgentExportCard;
  onSelect: () => void;
  expanded?: boolean;
}

export interface AgentExportedFileResultsProps {
  files: readonly AgentExportCard[];
  onOpenFile?: (path: string) => void | Promise<void>;
  onRevealFile?: (path: string) => void | Promise<void>;
  onPreviewFile?: (path: string) => Promise<LocalFilePreviewResult>;
  onPreviewArtifact?: (file: AgentExportCard) => void;
}

type ExternalFileAction = "open" | "reveal";
type PreviewState =
  | { status: "loading" }
  | { status: "ready"; content: string; truncated: boolean }
  | { status: "error"; message: string }
  | { status: "unsupported" };

const TEXT_PREVIEW_FORMATS = new Set(["md", "markdown", "txt", "csv", "json", "geojson", "kml", "xml"]);

function formatBytes(bytes: number | null | undefined): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes < 0) return "—";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function fileTypeIcon(format: string): LucideIcon {
  switch (format.toLowerCase()) {
    case "csv":
    case "xlsx":
      return FileSpreadsheet;
    case "json":
      return FileJson2;
    case "kmz":
    case "shp":
    case "zip":
      return FileArchive;
    case "geojson":
    case "kml":
      return Map;
    default:
      return FileText;
  }
}

function isTextPreviewFormat(format: string): boolean {
  return TEXT_PREVIEW_FORMATS.has(format.toLowerCase());
}

function fileCount(card: AgentExportCard): { kind: "features" | "rows"; count: number } | null {
  if (typeof card.feature_count === "number" && Number.isFinite(card.feature_count)) {
    return { kind: "features", count: card.feature_count };
  }
  if (typeof card.row_count === "number" && Number.isFinite(card.row_count)) {
    return { kind: "rows", count: card.row_count };
  }
  return null;
}

function formatPreviewContent(format: string, content: string): string {
  if (format.toLowerCase() !== "json") return content;
  try {
    return JSON.stringify(JSON.parse(content), null, 2);
  } catch {
    return content;
  }
}

export function ExportedFileCard({ card, onSelect, expanded = false }: ExportedFileCardProps) {
  const { t } = useI18n();
  const filename = typeof card.filename === "string" ? card.filename : "";
  const format = typeof card.format === "string" ? card.format : "";
  const Icon = fileTypeIcon(format);

  return (
    <button
      type="button"
      data-testid="exported-file-link"
      data-format={format}
      aria-label={t("agent.exportedFile.linkAria", { name: filename })}
      aria-haspopup="dialog"
      aria-expanded={expanded}
      title={filename}
      onClick={onSelect}
      className="flex h-7 w-fit max-w-full items-center gap-1.5 rounded-sp-sm px-1.5 text-left text-xs outline-none transition-colors duration-fast ease-sp hover:bg-sp-hover focus-visible:ring-1 focus-visible:ring-sp-accent cursor-pointer"
    >
      <Icon className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" aria-hidden="true" />
      <span className="truncate font-medium text-sp-accent-strong">{filename}</span>
      {format && (
        <span className="shrink-0 font-mono text-xs uppercase text-sp-text-muted" aria-hidden="true">
          {format}
        </span>
      )}
    </button>
  );
}

interface FilePreviewDrawerProps {
  file: AgentExportCard;
  onClose: () => void;
  onOpenFile: (path: string) => void | Promise<void>;
  onRevealFile: (path: string) => void | Promise<void>;
  onPreviewFile: (path: string) => Promise<LocalFilePreviewResult>;
}

function FilePreviewDrawer({
  file,
  onClose,
  onOpenFile,
  onRevealFile,
  onPreviewFile,
}: FilePreviewDrawerProps) {
  const { t } = useI18n();
  const supported = isTextPreviewFormat(file.format);
  const [preview, setPreview] = useState<PreviewState>(() =>
    supported ? { status: "loading" } : { status: "unsupported" },
  );
  const [reloadNonce, setReloadNonce] = useState(0);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionPending, setActionPending] = useState<ExternalFileAction | null>(null);
  const showPreviewLoading = useDelayedFlag(preview.status === "loading");
  const count = fileCount(file);
  const Icon = fileTypeIcon(file.format);
  const format = file.format.toUpperCase();

  useEffect(() => {
    if (!supported) {
      setPreview({ status: "unsupported" });
      return;
    }
    let cancelled = false;
    setPreview({ status: "loading" });
    void onPreviewFile(file.path)
      .then((result) => {
        if (cancelled) return;
        if (!result.ok) {
          setPreview({ status: "error", message: result.error });
          return;
        }
        setPreview({
          status: "ready",
          content: formatPreviewContent(file.format, result.content),
          truncated: result.truncated,
        });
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
  }, [file.format, file.path, onPreviewFile, reloadNonce, supported]);

  const runExternalAction = async (action: ExternalFileAction) => {
    setActionError(null);
    setActionPending(action);
    try {
      if (action === "open") await onOpenFile(file.path);
      else await onRevealFile(file.path);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setActionPending(null);
    }
  };

  const menuItems: MenuNode<ExternalFileAction>[] = [
    { id: "open", label: t("agent.exportedFile.open"), action: "open" },
    { id: "reveal", label: t("agent.exportedFile.reveal"), action: "reveal" },
  ];

  return (
    <InspectionDrawer
      open
      onClose={onClose}
      title={file.filename}
      testId="agent-file-preview-drawer"
      actions={
        <SessionActionMenu<ExternalFileAction>
          items={menuItems}
          label={t("agent.exportedFile.moreActions")}
          onSelect={(action) => void runExternalAction(action)}
          revealClassName="opacity-100"
          menuClassName="z-[1300]"
          className="h-7 w-7"
        />
      }
    >
      <div className="flex min-h-full flex-col gap-4">
        <dl className="grid shrink-0 grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 rounded-sp-card border border-sp-line bg-sp-card p-3 text-xs">
          <dt className="text-sp-text-muted">{t("agent.exportedFile.formatLabel")}</dt>
          <dd className="m-0 break-all font-mono text-sp-text">{format || "—"}</dd>
          {count && (
            <>
              <dt className="text-sp-text-muted">
                {t(count.kind === "features" ? "agent.exportedFile.featuresLabel" : "agent.exportedFile.rowsLabel")}
              </dt>
              <dd className="m-0 tabular-nums text-sp-text">{count.count}</dd>
            </>
          )}
          <dt className="text-sp-text-muted">{t("agent.exportedFile.sizeLabel")}</dt>
          <dd className="m-0 tabular-nums text-sp-text">
            {t("agent.exportedFile.size", { size: formatBytes(file.size_bytes) })}
          </dd>
        </dl>

        {actionError && (
          <div
            role="alert"
            data-testid="file-preview-action-error"
            className="rounded-sp-sm bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
          >
            {actionError}
          </div>
        )}

        {preview.status === "loading" && (
          <div
            aria-busy="true"
            aria-label={t("agent.exportedFile.loadingPreview")}
            data-testid="file-preview-loading"
            className="min-h-64"
          >
            {showPreviewLoading ? (
              <div className="space-y-3" aria-hidden="true">
                {[92, 76, 84, 64, 88, 72, 80, 56].map((width, index) => (
                  <Skeleton key={index} className="h-3" style={{ width: `${width}%` }} />
                ))}
              </div>
            ) : null}
          </div>
        )}

        {preview.status === "ready" && (
          <div className="flex min-w-0 flex-col gap-2" data-testid="file-preview-content">
            {preview.truncated && (
              <p className="m-0 rounded-sp-sm bg-sp-surface-muted px-3 py-2 text-xs text-sp-text-secondary">
                {t("agent.exportedFile.previewTruncated")}
              </p>
            )}
            {preview.content.length === 0 ? (
              <p className="m-0 text-xs text-sp-text-muted">{t("agent.exportedFile.previewEmpty")}</p>
            ) : file.format.toLowerCase() === "md" || file.format.toLowerCase() === "markdown" ? (
              <div
                role="region"
                aria-label={t("agent.exportedFile.previewRegionAria", { name: file.filename })}
                tabIndex={0}
                className="min-w-0 rounded-sp-sm outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
              >
                <AgentMarkdownRenderer content={preview.content} />
              </div>
            ) : (
              <pre
                tabIndex={0}
                aria-label={t("agent.exportedFile.previewRegionAria", { name: file.filename })}
                data-testid="file-preview-text"
                className="m-0 min-w-0 overflow-x-auto whitespace-pre-wrap break-words rounded-sp-sm border border-sp-line bg-sp-canvas p-3 font-mono text-xs leading-relaxed text-sp-text outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
              >
                {preview.content}
              </pre>
            )}
          </div>
        )}

        {preview.status === "unsupported" && (
          <div
            data-testid="file-preview-unsupported"
            className="flex flex-col items-start gap-3 rounded-sp-card border border-sp-line bg-sp-card p-4"
          >
            <Icon className="h-5 w-5 text-sp-text-secondary" aria-hidden="true" />
            <p className="m-0 text-sm text-sp-text-secondary">
              {t("agent.exportedFile.previewUnsupported", { format: format || file.format })}
            </p>
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => void runExternalAction("open")}
              disabled={actionPending !== null}
              data-testid="file-preview-open-externally"
            >
              <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
              {t("agent.exportedFile.open")}
            </Button>
          </div>
        )}

        {preview.status === "error" && (
          <div
            role="alert"
            data-testid="file-preview-error"
            className="flex flex-col items-start gap-3 rounded-sp-card border border-sp-line bg-sp-card p-4"
          >
            <AlertCircle className="h-5 w-5 text-sp-danger-text" aria-hidden="true" />
            <div className="space-y-1">
              <p className="m-0 text-sm font-medium text-sp-text">
                {t("agent.exportedFile.previewLoadFailed")}
              </p>
              <p className="m-0 break-words text-xs text-sp-text-secondary">{preview.message}</p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => setReloadNonce((value) => value + 1)}
              >
                <RotateCcw className="h-3.5 w-3.5" aria-hidden="true" />
                {t("agent.exportedFile.retry")}
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => void runExternalAction("open")}
                disabled={actionPending !== null}
              >
                <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
                {t("agent.exportedFile.open")}
              </Button>
            </div>
          </div>
        )}
      </div>
    </InspectionDrawer>
  );
}

export function AgentExportedFileResults({
  files,
  onOpenFile,
  onRevealFile,
  onPreviewFile = previewLocalFile,
  onPreviewArtifact,
}: AgentExportedFileResultsProps) {
  const { t } = useI18n();
  const [selectedPath, setSelectedPath] = useState<string | null>(() => {
    if (typeof import.meta.env === "undefined" || !import.meta.env.DEV || typeof window === "undefined") {
      return null;
    }
    const hashQuery = window.location.hash.includes("?")
      ? window.location.hash.slice(window.location.hash.indexOf("?") + 1)
      : "";
    const requested = new URLSearchParams(hashQuery || window.location.search).get("previewFile");
    return requested ? files.find((file) => file.filename === requested)?.path ?? null : null;
  });
  const uniqueFiles = useMemo(() => {
    const seen = new Set<string>();
    return files.filter((file, index) => {
      const key = file.path || `${file.filename}:${file.format}:${index}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
  }, [files]);
  const selectedFile = selectedPath
    ? uniqueFiles.find((file) => file.path === selectedPath) ?? null
    : null;

  useEffect(() => {
    if (selectedPath && !selectedFile) setSelectedPath(null);
  }, [selectedFile, selectedPath]);

  if (uniqueFiles.length === 0) return null;

  if (onPreviewArtifact) {
    return (
      <AgentArtifactDeliveryBar
        files={uniqueFiles}
        onPreviewArtifact={onPreviewArtifact}
        onOpenFile={onOpenFile}
        onRevealFile={onRevealFile}
      />
    );
  }

  const openFile = async (path: string) => {
    if (onOpenFile) {
      await onOpenFile(path);
      return;
    }
    const result = await openLocalFile(path);
    if (!result.ok) throw new Error(result.error);
  };
  const revealFile = async (path: string) => {
    if (onRevealFile) {
      await onRevealFile(path);
      return;
    }
    const result = await revealLocalFile(path);
    if (!result.ok) throw new Error(result.error);
  };

  return (
    <section
      data-testid="agent-exported-file-results"
      aria-label={t("agent.exportedFile.title")}
      className="flex flex-col gap-0.5 pt-1"
    >
      {uniqueFiles.map((file, index) => (
        <ExportedFileCard
          key={file.path || `${file.filename}:${file.format}:${index}`}
          card={file}
          expanded={selectedPath === file.path}
          onSelect={() => setSelectedPath(file.path)}
        />
      ))}
      {selectedFile && (
        <FilePreviewDrawer
          key={selectedFile.path}
          file={selectedFile}
          onClose={() => setSelectedPath(null)}
          onOpenFile={openFile}
          onRevealFile={revealFile}
          onPreviewFile={onPreviewFile}
        />
      )}
    </section>
  );
}
