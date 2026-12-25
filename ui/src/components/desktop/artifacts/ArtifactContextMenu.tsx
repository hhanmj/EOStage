import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  AppWindow,
  Copy,
  Download,
  ExternalLink,
  Eye,
  FolderOpen,
  Link2,
  Terminal,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { IntentionalMenuSurface } from "../IntentionalMenuSurface";

export type ArtifactActionKind =
  | "preview"
  | "open_default"
  | "open_with"
  | "copy_file"
  | "copy_path"
  | "save_as"
  | "reveal"
  | "open_terminal";

export interface ArtifactContextMenuItem {
  path: string;
  filename: string;
  format: string;
  sizeBytes?: number | null;
}

export interface ArtifactContextMenuProps {
  open: boolean;
  anchorX: number;
  anchorY: number;
  item: ArtifactContextMenuItem | null;
  onClose: () => void;
  onAction: (action: ArtifactActionKind, item: ArtifactContextMenuItem) => void | Promise<void>;
}

const VIEWPORT_PADDING = 8;
const ESTIMATED_MENU_WIDTH = 272;
const ESTIMATED_MENU_HEIGHT = 336;

/**
 * Split a filename into a truncatable stem and an indivisible extension tail so
 * narrow cards preserve critical extensions (`.csv`, `.tif`, `.nc`, `.png`, `.md`).
 */
export function splitFilenameForMiddleTruncate(filename: string): { stem: string; tail: string } {
  const dotIdx = filename.lastIndexOf(".");
  if (dotIdx <= 0 || dotIdx >= filename.length - 1) {
    return { stem: filename, tail: "" };
  }
  const ext = filename.slice(dotIdx);
  if (ext.length > 10) {
    return { stem: filename, tail: "" };
  }
  return { stem: filename.slice(0, dotIdx), tail: ext };
}

export function MiddleTruncatedFilename({
  filename,
  className,
  title,
}: {
  filename: string;
  className?: string;
  title?: string;
}) {
  const { stem, tail } = splitFilenameForMiddleTruncate(filename);
  return (
    <span
      className={cn("flex min-w-0 items-baseline overflow-hidden whitespace-nowrap", className)}
      title={title ?? filename}
    >
      <span className="min-w-0 truncate">{stem}</span>
      {tail && <span className="shrink-0">{tail}</span>}
    </span>
  );
}

export function formatArtifactSize(bytes: number | null | undefined): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes < 0) return "—";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function clampContextMenuPosition(
  anchorX: number,
  anchorY: number,
  menuWidth: number,
  menuHeight: number,
  viewportWidth: number,
  viewportHeight: number,
): { left: number; top: number } {
  const safeW = Math.max(menuWidth, 120);
  const safeH = Math.max(menuHeight, 120);
  let left = anchorX;
  let top = anchorY;

  if (left + safeW + VIEWPORT_PADDING > viewportWidth) {
    left = anchorX - safeW;
  }
  if (top + safeH + VIEWPORT_PADDING > viewportHeight) {
    top = anchorY - safeH;
  }

  left = Math.max(VIEWPORT_PADDING, Math.min(left, viewportWidth - safeW - VIEWPORT_PADDING));
  top = Math.max(VIEWPORT_PADDING, Math.min(top, viewportHeight - safeH - VIEWPORT_PADDING));
  return { left: Math.round(left), top: Math.round(top) };
}

function isMacHost(): boolean {
  if (typeof navigator === "undefined") return false;
  return /mac/i.test(navigator.platform || navigator.userAgent || "");
}

export function ArtifactContextMenu({
  open,
  anchorX,
  anchorY,
  item,
  onClose,
  onAction,
}: ArtifactContextMenuProps) {
  const { t } = useI18n();
  const panelRef = useRef<HTMLDivElement | null>(null);
  const [coords, setCoords] = useState<{ left: number; top: number }>(() => {
    const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
    const vh = typeof window !== "undefined" ? window.innerHeight : 800;
    return clampContextMenuPosition(
      anchorX,
      anchorY,
      ESTIMATED_MENU_WIDTH,
      ESTIMATED_MENU_HEIGHT,
      vw,
      vh,
    );
  });

  useLayoutEffect(() => {
    if (!open || typeof window === "undefined") return;
    const rect = panelRef.current?.getBoundingClientRect();
    const menuW = rect && rect.width > 0 ? rect.width : ESTIMATED_MENU_WIDTH;
    const menuH = rect && rect.height > 0 ? rect.height : ESTIMATED_MENU_HEIGHT;
    setCoords(
      clampContextMenuPosition(
        anchorX,
        anchorY,
        menuW,
        menuH,
        window.innerWidth,
        window.innerHeight,
      ),
    );
  }, [open, anchorX, anchorY, item?.path]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: MouseEvent) => {
      if (panelRef.current && !panelRef.current.contains(event.target as Node)) {
        onClose();
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      }
    };
    const onBlurOrScroll = () => onClose();
    const onScroll = (event: Event) => {
      if (panelRef.current && event.target instanceof Node && panelRef.current.contains(event.target)) {
        return;
      }
      onClose();
    };

    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onBlurOrScroll);
    window.addEventListener("blur", onBlurOrScroll);
    window.addEventListener("scroll", onScroll, { capture: true, passive: true });
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onBlurOrScroll);
      window.removeEventListener("blur", onBlurOrScroll);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [open, onClose]);

  if (typeof document === "undefined" || !item) return null;

  const extLabel = (item.format || item.filename.split(".").pop() || "").toUpperCase() || "FILE";
  const revealLabel = isMacHost()
    ? t("agent.fileActions.revealMac")
    : t("agent.fileActions.revealWin");

  const groups: Array<
    Array<{
      id: ArtifactActionKind;
      label: string;
      hint?: string;
      icon: React.ComponentType<{ className?: string }>;
    }>
  > = [
    [
      { id: "preview", label: t("agent.fileActions.previewInPane"), icon: Eye },
      { id: "open_default", label: t("agent.fileActions.openDefault"), icon: ExternalLink },
      { id: "open_with", label: t("agent.fileActions.openWith"), icon: AppWindow },
    ],
    [
      {
        id: "copy_file",
        label: t("agent.fileActions.copyFile"),
        hint: t("agent.fileActions.copyFileHint"),
        icon: Copy,
      },
      { id: "copy_path", label: t("agent.fileActions.copyPath"), icon: Link2 },
      { id: "save_as", label: t("agent.fileActions.saveAs"), icon: Download },
    ],
    [
      { id: "reveal", label: revealLabel, icon: FolderOpen },
      { id: "open_terminal", label: t("agent.fileActions.openInTerminal"), icon: Terminal },
    ],
  ];

  const handleSelect = (action: ArtifactActionKind) => {
    onClose();
    void onAction(action, item);
  };

  return createPortal(
    <IntentionalMenuSurface
      open={open}
      panelRef={panelRef}
      role="menu"
      data-testid="artifact-context-menu"
      aria-label={item.filename}
      style={{
        position: "fixed",
        left: `${coords.left}px`,
        top: `${coords.top}px`,
        zIndex: 1600,
        width: `${ESTIMATED_MENU_WIDTH}px`,
      }}
      className="overflow-hidden rounded-sp-card border border-sp-line bg-sp-surface text-sp-text shadow-elevated select-none"
      onContextMenu={(e) => e.preventDefault()}
    >
      <div
        data-testid="artifact-context-menu-header"
        className="border-b border-sp-line bg-sp-canvas/60 px-3 py-2"
      >
        <MiddleTruncatedFilename
          filename={item.filename}
          title={item.path || item.filename}
          className="text-[12px] font-medium text-sp-text"
        />
        <div className="mt-0.5 flex items-center gap-1.5 text-xs text-sp-text-muted tabular-nums">
          <span className="font-mono uppercase">{extLabel}</span>
          <span aria-hidden="true">·</span>
          <span>{formatArtifactSize(item.sizeBytes)}</span>
        </div>
      </div>

      <div className="py-1">
        {groups.map((group, groupIndex) => (
          <React.Fragment key={groupIndex}>
            {groupIndex > 0 && <div className="my-1 border-t border-sp-line" role="separator" />}
            {group.map((entry) => {
              const Icon = entry.icon;
              return (
                <button
                  key={entry.id}
                  type="button"
                  role="menuitem"
                  data-testid={`artifact-menu-action-${entry.id}`}
                  title={entry.hint}
                  onClick={() => handleSelect(entry.id)}
                  className={cn(
                    "flex w-full items-center gap-2.5 px-3 py-1.5 text-left text-[12px] text-sp-text-secondary",
                    "hover:bg-sp-hover hover:text-sp-text focus-visible:bg-sp-hover focus-visible:text-sp-text",
                    "outline-none cursor-pointer",
                  )}
                >
                  <Icon className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" aria-hidden="true" />
                  <span className="min-w-0 flex-1 truncate">{entry.label}</span>
                  {entry.hint && (
                    <span className="shrink-0 text-xs text-sp-text-muted">{entry.hint}</span>
                  )}
                </button>
              );
            })}
          </React.Fragment>
        ))}
      </div>
    </IntentionalMenuSurface>,
    document.body,
  );
}
