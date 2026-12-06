import React, { useCallback, useEffect, useState } from "react";
import { ChevronLeft, ChevronRight, Download, RotateCcw, X, ZoomIn, ZoomOut } from "lucide-react";
import { ModalOverlay } from "./ModalOverlay";
import { cn } from "@/lib/utils";

export interface LightboxImageItem {
  src: string;
  alt?: string;
  name?: string;
}

export interface ImageLightboxModalProps {
  images: LightboxImageItem[];
  initialIndex?: number;
  open: boolean;
  onClose: () => void;
}

const MIN_ZOOM = 0.25;
const MAX_ZOOM = 5;
const ZOOM_STEP = 0.25;

export function ImageLightboxModal({
  images,
  initialIndex = 0,
  open,
  onClose,
}: ImageLightboxModalProps) {
  const safeCount = images.length;
  const clampedInitial = safeCount > 0 ? Math.max(0, Math.min(initialIndex, safeCount - 1)) : 0;
  const [index, setIndex] = useState(clampedInitial);
  const [zoom, setZoom] = useState(1);

  useEffect(() => {
    if (open) {
      setIndex(clampedInitial);
      setZoom(1);
    }
  }, [open, clampedInitial]);

  const handleZoomIn = useCallback(() => {
    setZoom((prev) => Math.min(MAX_ZOOM, Number((prev + ZOOM_STEP).toFixed(2))));
  }, []);

  const handleZoomOut = useCallback(() => {
    setZoom((prev) => Math.max(MIN_ZOOM, Number((prev - ZOOM_STEP).toFixed(2))));
  }, []);

  const handleResetZoom = useCallback(() => {
    setZoom(1);
  }, []);

  const handlePrev = useCallback(() => {
    if (safeCount <= 1) return;
    setIndex((prev) => (prev - 1 + safeCount) % safeCount);
    setZoom(1);
  }, [safeCount]);

  const handleNext = useCallback(() => {
    if (safeCount <= 1) return;
    setIndex((prev) => (prev + 1) % safeCount);
    setZoom(1);
  }, [safeCount]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        handlePrev();
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        handleNext();
      } else if (e.key === "+" || e.key === "=") {
        e.preventDefault();
        handleZoomIn();
      } else if (e.key === "-") {
        e.preventDefault();
        handleZoomOut();
      } else if (e.key === "0") {
        e.preventDefault();
        handleResetZoom();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose, handlePrev, handleNext, handleZoomIn, handleZoomOut, handleResetZoom]);

  if (!open || safeCount === 0) return null;

  const current = images[index] ?? images[0];
  const displayName = current.name || current.alt || `image-${index + 1}.png`;

  const handleDownload = () => {
    try {
      const link = document.createElement("a");
      link.href = current.src;
      link.download = displayName;
      document.body.appendChild(link);
      link.click();
      document.body.removeChild(link);
    } catch {
      // ignore download errors in headless test environments
    }
  };

  const handleWheel = (e: React.WheelEvent<HTMLDivElement>) => {
    e.stopPropagation();
    if (e.deltaY < 0) {
      handleZoomIn();
    } else if (e.deltaY > 0) {
      handleZoomOut();
    }
  };

  return (
    <ModalOverlay
      closeOnBackdropClick
      onClose={onClose}
      role="dialog"
      aria-modal
      aria-label={displayName}
      data-testid="image-lightbox-modal"
      className="items-center justify-center p-4"
    >
      <div
        onClick={(e) => e.stopPropagation()}
        onWheel={handleWheel}
        className="relative flex max-h-[90vh] max-w-[92vw] flex-col items-center justify-center gap-3 rounded-sp-card border border-sp-line bg-sp-surface/95 p-3 shadow-2xl backdrop-blur-md"
      >
        {/* 顶部工具栏 */}
        <div className="flex w-full min-w-[280px] items-center justify-between gap-3 border-b border-sp-divider pb-2">
          <div className="flex min-w-0 items-center gap-2 text-xs text-sp-text">
            <span className="truncate font-medium max-w-[360px]" title={displayName}>
              {displayName}
            </span>
            {safeCount > 1 && (
              <span className="shrink-0 rounded-full bg-sp-surface-muted px-2 py-0.5 text-[11px] text-sp-text-secondary tabular-nums">
                {index + 1} / {safeCount}
              </span>
            )}
          </div>
          <div className="flex items-center gap-1 shrink-0">
            <button
              type="button"
              data-testid="lightbox-zoom-out"
              onClick={handleZoomOut}
              disabled={zoom <= MIN_ZOOM}
              title="缩小 (-)"
              aria-label="缩小"
              className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-40 cursor-pointer"
            >
              <ZoomOut className="h-3.5 w-3.5" />
            </button>
            <span
              data-testid="lightbox-zoom-label"
              className="min-w-[44px] text-center text-xs text-sp-text-secondary tabular-nums select-none"
            >
              {Math.round(zoom * 100)}%
            </span>
            <button
              type="button"
              data-testid="lightbox-zoom-in"
              onClick={handleZoomIn}
              disabled={zoom >= MAX_ZOOM}
              title="放大 (+)"
              aria-label="放大"
              className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-40 cursor-pointer"
            >
              <ZoomIn className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              data-testid="lightbox-zoom-reset"
              onClick={handleResetZoom}
              title="重置 1:1 (0)"
              aria-label="重置缩放"
              className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
            >
              <RotateCcw className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              data-testid="lightbox-download"
              onClick={handleDownload}
              title="下载图片"
              aria-label="下载图片"
              className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
            >
              <Download className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              data-testid="lightbox-close"
              onClick={onClose}
              title="关闭 (ESC)"
              aria-label="关闭预览"
              className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        {/* 主画布区 */}
        <div className="relative flex max-h-[72vh] max-w-[88vw] min-w-[280px] min-h-[180px] items-center justify-center overflow-auto rounded-sp-sm bg-black/20 p-2">
          {safeCount > 1 && (
            <button
              type="button"
              data-testid="lightbox-prev"
              onClick={handlePrev}
              aria-label="上一张"
              className="absolute left-2 top-1/2 z-10 -translate-y-1/2 inline-flex h-8 w-8 items-center justify-center rounded-full bg-black/55 text-white hover:bg-black/75 cursor-pointer"
            >
              <ChevronLeft className="h-4 w-4" />
            </button>
          )}
          <img
            data-testid="lightbox-image"
            src={current.src}
            alt={displayName}
            style={{
              transform: `scale(${zoom})`,
              transformOrigin: "center center",
            }}
            className={cn(
              "max-h-[68vh] max-w-[82vw] object-contain transition-transform duration-150 select-none"
            )}
          />
          {safeCount > 1 && (
            <button
              type="button"
              data-testid="lightbox-next"
              onClick={handleNext}
              aria-label="下一张"
              className="absolute right-2 top-1/2 z-10 -translate-y-1/2 inline-flex h-8 w-8 items-center justify-center rounded-full bg-black/55 text-white hover:bg-black/75 cursor-pointer"
            >
              <ChevronRight className="h-4 w-4" />
            </button>
          )}
        </div>

        {/* 多图缩略指示条 */}
        {safeCount > 1 && (
          <div className="flex max-w-full items-center gap-1.5 overflow-x-auto pt-0.5">
            {images.map((img, i) => (
              <button
                key={`${img.name || i}-${i}`}
                type="button"
                onClick={() => {
                  setIndex(i);
                  setZoom(1);
                }}
                className={cn(
                  "h-10 w-10 shrink-0 overflow-hidden rounded border transition-all cursor-pointer",
                  i === index
                    ? "border-sp-accent-fill ring-2 ring-sp-accent-fill/40 opacity-100"
                    : "border-sp-line opacity-65 hover:opacity-100"
                )}
              >
                <img
                  src={img.src}
                  alt={img.alt || img.name || `thumb-${i + 1}`}
                  className="h-full w-full object-cover"
                />
              </button>
            ))}
          </div>
        )}
      </div>
    </ModalOverlay>
  );
}
