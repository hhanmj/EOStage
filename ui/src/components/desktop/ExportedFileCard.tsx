/**
 * ExportedFileCard.tsx
 * 导出文件结果卡片：在最终助手回复中呈现文件名、格式、数量、大小与真实路径，
 * 并提供主操作「打开文件」、次操作「打开所在文件夹」以及右键/键盘菜单兜底。
 */

import React from "react";
import { createPortal } from "react-dom";
import { FileText, FolderOpen, MoreHorizontal } from "lucide-react";
import { useI18n } from "@/i18n";
import { openLocalFile, revealLocalFile } from "@/lib/bridge";
import { Button } from "@/components/ui/button";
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

const MENU_VIEWPORT_PAD = 8;

export function ExportedFileCard({
  card,
  onOpenFile,
  onRevealFile,
}: ExportedFileCardProps) {
  const { t } = useI18n();
  const [error, setError] = React.useState<string | null>(null);
  const [menuPosition, setMenuPosition] = React.useState<{ x: number; y: number } | null>(null);
  const cardRef = React.useRef<HTMLDivElement | null>(null);
  const menuRef = React.useRef<HTMLDivElement | null>(null);
  const moreButtonRef = React.useRef<HTMLButtonElement | null>(null);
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

  const openMenu = (x: number, y: number) => {
    setMenuPosition({ x, y });
  };

  React.useLayoutEffect(() => {
    if (!menuPosition) return;
    const menu = menuRef.current;
    if (!menu) return;
    const rect = menu.getBoundingClientRect();
    const maxX = Math.max(MENU_VIEWPORT_PAD, window.innerWidth - rect.width - MENU_VIEWPORT_PAD);
    const maxY = Math.max(MENU_VIEWPORT_PAD, window.innerHeight - rect.height - MENU_VIEWPORT_PAD);
    menu.style.left = `${Math.min(menuPosition.x, maxX)}px`;
    menu.style.top = `${Math.min(menuPosition.y, maxY)}px`;
    menu.querySelector<HTMLButtonElement>('[role="menuitem"]')?.focus();
  }, [menuPosition]);

  React.useEffect(() => {
    if (!menuPosition) return;
    const handlePointerDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (menuRef.current?.contains(target) || cardRef.current?.contains(target)) return;
      setMenuPosition(null);
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        setMenuPosition(null);
        moreButtonRef.current?.focus();
      }
    };
    const handleViewportChange = () => setMenuPosition(null);
    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown);
    window.addEventListener("resize", handleViewportChange);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("resize", handleViewportChange);
    };
  }, [menuPosition]);

  const runMenuAction = (action: () => Promise<void>) => {
    setMenuPosition(null);
    void action();
  };

  return (
    <>
      <div
        ref={cardRef}
        data-testid="exported-file-card"
        role="group"
        aria-label={t("agent.exportedFile.cardAria", { name: filename })}
        onContextMenu={(event) => {
          event.preventDefault();
          event.stopPropagation();
          openMenu(event.clientX, event.clientY);
        }}
        className="flex flex-col gap-3 rounded-sp-card border border-sp-line bg-sp-card p-3 text-xs shadow-card"
      >
        <div className="flex min-w-0 items-start gap-3">
          <FileText className="mt-0.5 h-4 w-4 shrink-0 text-sp-accent" aria-hidden="true" />
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="break-all font-medium text-sp-text" title={filename}>
                {filename}
              </span>
              <span
                data-testid="exported-file-format-badge"
                className="shrink-0 rounded-sp-sm bg-sp-surface-muted px-1.5 py-0.5 font-mono text-xs uppercase text-sp-text-secondary"
              >
                {format}
              </span>
            </div>
            <div className="mt-1 flex flex-wrap items-center gap-2 text-sp-text-muted tabular-nums">
              <span>{countLabel}</span>
              <span aria-hidden="true">·</span>
              <span data-testid="exported-file-size">
                {t("agent.exportedFile.size", { size: formatBytes(card.size_bytes) })}
              </span>
              {card.renamed_from_existing === true && (
                <span className="text-sp-text-secondary">
                  {t("agent.exportedFile.renamed", { name: filename })}
                </span>
              )}
            </div>
            <div
              data-testid="exported-file-path"
              className="mt-1 break-all font-mono text-xs text-sp-text-muted select-text"
              title={path}
            >
              {path}
            </div>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2 pl-7">
          <Button
            type="button"
            variant="default"
            size="sm"
            data-testid="btn-export-card-open"
            onClick={() => void handleOpen()}
          >
            <FileText className="h-3.5 w-3.5" aria-hidden="true" />
            <span>{t("agent.exportedFile.open")}</span>
          </Button>
          <Button
            type="button"
            variant="outline"
            size="sm"
            data-testid="btn-export-card-reveal"
            onClick={() => void handleReveal()}
          >
            <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
            <span>{t("agent.exportedFile.reveal")}</span>
          </Button>
          <Button
            ref={moreButtonRef}
            type="button"
            variant="ghost"
            size="icon"
            aria-label={t("agent.exportedFile.moreActions")}
            title={t("agent.exportedFile.moreActions")}
            aria-haspopup="menu"
            aria-expanded={menuPosition !== null}
            data-testid="btn-export-card-more"
            className="h-8 w-8"
            onClick={(event) => {
              const rect = event.currentTarget.getBoundingClientRect();
              if (menuPosition) setMenuPosition(null);
              else openMenu(rect.left, rect.bottom + 4);
            }}
          >
            <MoreHorizontal className="h-4 w-4" aria-hidden="true" />
          </Button>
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
      {menuPosition &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={menuRef}
            role="menu"
            aria-label={t("agent.exportedFile.moreActions")}
            data-testid="exported-file-context-menu"
            style={{ left: menuPosition.x, top: menuPosition.y }}
            onKeyDown={(event) => {
              const items = Array.from(
                menuRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]') ?? [],
              );
              const index = items.indexOf(document.activeElement as HTMLButtonElement);
              if (event.key === "ArrowDown") {
                event.preventDefault();
                items[(index + 1) % items.length]?.focus();
              } else if (event.key === "ArrowUp") {
                event.preventDefault();
                items[(index - 1 + items.length) % items.length]?.focus();
              }
            }}
            className="fixed z-[1200] min-w-[184px] rounded-sp-md border border-sp-line bg-sp-surface p-1.5 text-xs text-sp-text shadow-overlay"
          >
            <button
              type="button"
              role="menuitem"
              data-testid="menu-export-card-open"
              onClick={() => runMenuAction(handleOpen)}
              className="flex h-8 w-full items-center gap-2 rounded-sp-sm px-2.5 text-left hover:bg-sp-hover focus-visible:bg-sp-hover focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-sp-accent cursor-pointer"
            >
              <FileText className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{t("agent.exportedFile.open")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              data-testid="menu-export-card-reveal"
              onClick={() => runMenuAction(handleReveal)}
              className="flex h-8 w-full items-center gap-2 rounded-sp-sm px-2.5 text-left hover:bg-sp-hover focus-visible:bg-sp-hover focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-sp-accent cursor-pointer"
            >
              <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{t("agent.exportedFile.reveal")}</span>
            </button>
          </div>,
          document.body,
        )}
    </>
  );
}

export function AgentExportedFileResults({ files }: { files: readonly AgentExportCard[] }) {
  const { t } = useI18n();
  if (files.length === 0) return null;
  return (
    <section
      data-testid="agent-exported-file-results"
      aria-label={t("agent.exportedFile.title")}
      className="flex flex-col gap-2 pt-1"
    >
      <h3 className="m-0 text-xs font-semibold text-sp-text-secondary">
        {t("agent.exportedFile.title")}
      </h3>
      <div className="flex flex-col gap-2">
        {files.map((file, index) => (
          <ExportedFileCard key={`${file.path}:${file.filename}:${index}`} card={file} />
        ))}
      </div>
    </section>
  );
}
