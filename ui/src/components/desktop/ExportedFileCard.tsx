/**
 * ExportedFileCard.tsx
 * 导出文件结果卡片：Agent 导出工具（export_local_table / write_local_document /
 * export_spatial_vector）成功后在工具行内渲染一张 crisp 文件卡：
 * 文件名 + 格式徽章 + 行/要素数 + 文件大小 + 路径，并提供
 * 「打开文件 / 打开所在文件夹」操作（本地化 zh-CN / en / ja）。
 */

import React from "react";
import { FileText, FolderOpen } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { openLocalFile, revealLocalFile } from "@/lib/bridge";
import type { AgentExportCard } from "@/lib/generated/v3-contracts";

export interface ExportedFileCardProps {
  card: AgentExportCard;
  /** 测试或宿主注入的打开/揭示动作（默认走桌面桥命令）。 */
  onOpenFile?: (path: string) => void | Promise<void>;
  onRevealFile?: (path: string) => void | Promise<void>;
}

function formatBytes(bytes: number | null | undefined): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes < 0) return "—";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function ExportedFileCard({
  card,
  onOpenFile,
  onRevealFile,
}: ExportedFileCardProps) {
  const { t } = useI18n();
  const [error, setError] = React.useState<string | null>(null);
  const path = typeof card.path === "string" ? card.path : "";
  const filename = typeof card.filename === "string" ? card.filename : "";
  const format = typeof card.format === "string" ? card.format : "";
  const count =
    typeof card.row_count === "number"
      ? card.row_count
      : typeof card.feature_count === "number"
        ? card.feature_count
        : null;
  const countLabel =
    typeof card.feature_count === "number"
      ? t("agent.exportedFile.features", { count: card.feature_count })
      : t("agent.exportedFile.rows", { count: count ?? 0 });

  const handleOpen = async () => {
    setError(null);
    try {
      if (onOpenFile) {
        await onOpenFile(path);
        return;
      }
      const result = await openLocalFile(path);
      if (!result.ok) {
        setError(result.error);
      }
    } catch (error) {
      setError(error instanceof Error ? error.message : String(error));
    }
  };
  const handleReveal = async () => {
    setError(null);
    try {
      if (onRevealFile) {
        await onRevealFile(path);
        return;
      }
      const result = await revealLocalFile(path);
      if (!result.ok) {
        setError(result.error);
      }
    } catch (error) {
      setError(error instanceof Error ? error.message : String(error));
    }
  };

  return (
    <div
      data-testid="exported-file-card"
      className="mt-1.5 flex flex-col gap-2 rounded-md border border-sp-line bg-sp-card/70 px-2.5 py-2 text-xs"
    >
      <div className="flex min-w-0 items-center gap-2">
        <FileText
          className={cn("h-4 w-4 shrink-0 text-sp-accent")}
          aria-hidden="true"
        />
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-1.5 min-w-0">
            <span className="truncate font-medium text-sp-text" title={filename}>
              {filename}
            </span>
            <span
              data-testid="exported-file-format-badge"
              className="shrink-0 rounded-sp-sm bg-sp-surface-muted px-1.5 py-0.5 font-mono text-xs uppercase text-sp-text-secondary"
            >
              {format}
            </span>
          </div>
          <div className="mt-0.5 flex items-center gap-2 text-sp-text-muted tabular-nums">
            <span>{countLabel}</span>
            <span>·</span>
            <span data-testid="exported-file-size">
              {t("agent.exportedFile.size", { size: formatBytes(card.size_bytes) })}
            </span>
            {card.renamed_from_existing === true && (
              <span className="truncate italic text-sp-text-secondary">
                {t("agent.exportedFile.renamed", { name: filename })}
              </span>
            )}
          </div>
          <div
            data-testid="exported-file-path"
            className="mt-0.5 truncate font-mono text-xs text-sp-text-muted"
            title={path}
          >
            {path}
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            data-testid="btn-export-card-open"
            onClick={handleOpen}
            className="inline-flex items-center gap-1 rounded-full border border-sp-line bg-sp-card px-2 py-0.5 text-xs font-medium text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover cursor-pointer"
          >
            <FileText className="h-3 w-3 shrink-0" />
            <span>{t("agent.exportedFile.open")}</span>
          </button>
          <button
            type="button"
            data-testid="btn-export-card-reveal"
            onClick={handleReveal}
            className="inline-flex items-center gap-1 rounded-full border border-sp-line bg-sp-card px-2 py-0.5 text-xs font-medium text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover cursor-pointer"
          >
            <FolderOpen className="h-3 w-3 shrink-0" />
            <span>{t("agent.exportedFile.reveal")}</span>
          </button>
        </div>
      </div>
      {error && (
        <div
          role="alert"
          data-testid="exported-file-card-error"
          className="rounded-sp-sm bg-sp-danger-bg px-2 py-1 text-xs text-sp-danger-text"
        >
          {error}
        </div>
      )}
    </div>
  );
}
