import React, { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { LineChart, Maximize2, Minimize2, X, Loader2, ImageOff } from "lucide-react";
import { useI18n } from "@/i18n";
import type { SceneRow } from "@/lib/bridge";
import { formatBytes } from "@/shell/api/rowProjection";
import {
  isAllowedByCsp,
  isProxyablePreviewUrl,
} from "@/shell/api/thumbnailLogic";
import { swotChartImageUrlFor } from "@/hooks/useWorkbenchMapPreview";
import { sharedGeodataPreviewQueue } from "@/shell/api/geodataPreviewLoader";
import { cn } from "@/lib/utils";

export interface SwotChartLightboxModalProps {
  scene: SceneRow;
  open: boolean;
  onClose: () => void;
}

function readMetaString(meta: Record<string, unknown>, key: string): string | null {
  const val = meta[key];
  return typeof val === "string" && val.trim() ? val.trim() : null;
}

function readMetaNumber(meta: Record<string, unknown>, key: string): number | null {
  const val = meta[key];
  if (typeof val === "number" && Number.isFinite(val)) return val;
  if (typeof val === "string" && val.trim()) {
    const parsed = Number(val.trim());
    if (Number.isFinite(parsed)) return parsed;
  }
  return null;
}

export function SwotChartLightboxModal({
  scene,
  open,
  onClose,
}: SwotChartLightboxModalProps) {
  const { t } = useI18n();
  const [zoomed, setZoomed] = useState(false);
  const closeBtnRef = useRef<HTMLButtonElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const rawUrl = swotChartImageUrlFor(scene);
  const isAllowed = Boolean(rawUrl && isAllowedByCsp(rawUrl));
  const isProxyable = Boolean(rawUrl && !isAllowed && isProxyablePreviewUrl(rawUrl));
  const [proxiedUrl, setProxiedUrl] = useState<string | null>(() =>
    rawUrl && isProxyable ? (sharedGeodataPreviewQueue.getCachedUrl(rawUrl) ?? null) : null,
  );
  const [loadState, setLoadState] = useState<"idle" | "loading" | "loaded" | "failed">(() => {
    if (!rawUrl) return "failed";
    if (isAllowed) return "loaded";
    if (isProxyable) {
      return sharedGeodataPreviewQueue.getCachedUrl(rawUrl) ? "loaded" : "loading";
    }
    return "failed";
  });

  useEffect(() => {
    if (!open) return;
    setZoomed(false);
  }, [open, scene.scene_id]);

  useEffect(() => {
    if (!open || typeof document === "undefined") return;
    previouslyFocusedRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    closeBtnRef.current?.focus();
    return () => {
      const prev = previouslyFocusedRef.current;
      previouslyFocusedRef.current = null;
      if (prev && prev.isConnected) {
        prev.focus();
      }
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose]);

  useEffect(() => {
    if (!open) return;
    if (!rawUrl) {
      setProxiedUrl(null);
      setLoadState("failed");
      return;
    }
    if (isAllowed) {
      setProxiedUrl(null);
      setLoadState("loaded");
      return;
    }
    if (!isProxyable) {
      setProxiedUrl(null);
      setLoadState("failed");
      return;
    }
    const cached = sharedGeodataPreviewQueue.getCachedUrl(rawUrl);
    if (cached) {
      setProxiedUrl(cached);
      setLoadState("loaded");
      return;
    }
    let cancelled = false;
    setProxiedUrl(null);
    setLoadState("loading");
    void sharedGeodataPreviewQueue.enqueue(rawUrl).then((res) => {
      if (cancelled) return;
      if (res.dataUrl && res.status === "loaded") {
        setProxiedUrl(res.dataUrl);
        setLoadState("loaded");
      } else {
        setProxiedUrl(null);
        setLoadState("failed");
      }
    });
    return () => {
      cancelled = true;
    };
  }, [open, rawUrl, isAllowed, isProxyable]);

  if (!open || typeof document === "undefined") return null;

  const meta = (scene.native_metadata ?? {}) as Record<string, unknown>;
  const granuleId =
    readMetaString(meta, "file_name") ??
    scene.file_name ??
    readMetaString(meta, "granule_ur") ??
    scene.scene_id;
  const resolution =
    readMetaString(meta, "resolution") ??
    (/100m/i.test(granuleId) ? "100m" : /250m/i.test(granuleId) ? "250m" : null);
  const cycle = readMetaNumber(meta, "cycle");
  const pass = readMetaNumber(meta, "pass") ?? readMetaNumber(meta, "track");
  const sizeBytes =
    typeof scene.file_size_remote === "number" && Number.isFinite(scene.file_size_remote) && scene.file_size_remote > 0
      ? scene.file_size_remote
      : readMetaNumber(meta, "size_bytes");
  const acqDate =
    scene.acquisition_datetime?.replace("T", " ").slice(0, 16) ??
    readMetaString(meta, "datetime")?.replace("T", " ").slice(0, 16) ??
    null;
  const displayUrl = isAllowed ? rawUrl : proxiedUrl;

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label={t("mapWorkbench.swotPreview.dialogLabel")}
      data-testid="swot-chart-lightbox-modal"
      className="fixed inset-0 z-[10050] flex items-center justify-center bg-black/70 p-6 backdrop-blur-sm"
      onClick={(e) => {
        e.stopPropagation();
        onClose();
      }}
    >
      <div
        className="flex max-h-[90vh] w-full max-w-5xl flex-col overflow-hidden rounded-sp-lg border border-sp-line bg-sp-surface text-sp-text shadow-overlay"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-start justify-between gap-4 border-b border-sp-divider px-5 py-3.5">
          <div className="min-w-0 flex-1 space-y-1">
            <div className="flex items-center gap-2">
              <LineChart className="h-4 w-4 shrink-0 text-sp-accent" aria-hidden="true" />
              <h2 className="truncate font-mono text-sm font-semibold text-sp-text" title={granuleId}>
                {granuleId}
              </h2>
            </div>
            <p
              data-testid="swot-chart-lightbox-subtitle"
              className="text-xs font-medium text-sp-text-secondary"
            >
              {t("mapWorkbench.swotPreview.subtitle")}
            </p>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              data-testid="swot-chart-lightbox-zoom-toggle"
              onClick={() => setZoomed((prev) => !prev)}
              disabled={loadState !== "loaded" || !displayUrl}
              className="inline-flex h-8 items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-card px-2.5 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:cursor-not-allowed disabled:opacity-50 cursor-pointer"
            >
              {zoomed ? (
                <>
                  <Minimize2 className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{t("mapWorkbench.swotPreview.fitView")}</span>
                </>
              ) : (
                <>
                  <Maximize2 className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{t("mapWorkbench.swotPreview.zoomIn")}</span>
                </>
              )}
            </button>
            <button
              ref={closeBtnRef}
              type="button"
              data-testid="swot-chart-lightbox-close"
              aria-label={t("mapWorkbench.swotPreview.close")}
              title={t("mapWorkbench.swotPreview.close")}
              onClick={onClose}
              className="inline-flex h-8 w-8 items-center justify-center rounded-sp-sm border border-sp-line bg-sp-card text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
            >
              <X className="h-4 w-4" aria-hidden="true" />
            </button>
          </div>
        </div>

        {/* Metadata chips */}
        <div className="flex flex-wrap items-center gap-2 border-b border-sp-divider bg-sp-surface-muted/60 px-5 py-2 text-xs text-sp-text-secondary">
          {acqDate && (
            <span className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-card px-2 py-0.5 ring-1 ring-sp-line tabular-nums">
              <span className="text-sp-text-muted">{t("mapWorkbench.swotPreview.dateLabel")}:</span>
              <span className="font-mono text-sp-text">{acqDate} UTC</span>
            </span>
          )}
          {resolution && (
            <span className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-card px-2 py-0.5 ring-1 ring-sp-line">
              <span className="text-sp-text-muted">{t("mapWorkbench.swotPreview.resolutionLabel")}:</span>
              <span className="font-mono font-medium text-sp-text">{resolution}</span>
            </span>
          )}
          {cycle !== null && cycle > 0 && (
            <span className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-card px-2 py-0.5 ring-1 ring-sp-line tabular-nums">
              <span className="text-sp-text-muted">{t("mapWorkbench.swotPreview.cycleLabel")}:</span>
              <span className="font-mono text-sp-text">{cycle}</span>
            </span>
          )}
          {pass !== null && pass > 0 && (
            <span className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-card px-2 py-0.5 ring-1 ring-sp-line tabular-nums">
              <span className="text-sp-text-muted">{t("mapWorkbench.swotPreview.passLabel")}:</span>
              <span className="font-mono text-sp-text">{pass}</span>
            </span>
          )}
          {sizeBytes !== null && sizeBytes > 0 && (
            <span className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-card px-2 py-0.5 ring-1 ring-sp-line tabular-nums">
              <span className="text-sp-text-muted">{t("mapWorkbench.swotPreview.sizeLabel")}:</span>
              <span className="font-mono text-sp-text">{formatBytes(sizeBytes)}</span>
            </span>
          )}
        </div>

        {/* Chart stage */}
        <div
          className={cn(
            "flex-1 bg-sp-card/80 p-4",
            zoomed ? "overflow-auto" : "flex items-center justify-center overflow-hidden",
          )}
        >
          {loadState === "loading" && (
            <div className="flex flex-col items-center gap-2 py-16 text-xs text-sp-text-secondary">
              <Loader2 className="h-6 w-6 animate-spin text-sp-accent" aria-hidden="true" />
              <span>{t("mapWorkbench.swotPreview.loading")}</span>
            </div>
          )}
          {loadState === "failed" && (
            <div className="flex flex-col items-center gap-2 py-16 text-xs text-sp-text-muted">
              <ImageOff className="h-7 w-7 opacity-70" aria-hidden="true" />
              <span>{t("mapWorkbench.swotPreview.loadFailed")}</span>
            </div>
          )}
          {loadState === "loaded" && displayUrl && (
            <img
              src={displayUrl}
              alt={granuleId}
              onError={() => setLoadState("failed")}
              className={cn(
                "rounded-sp-sm bg-white shadow-sm",
                zoomed
                  ? "max-w-none cursor-zoom-out"
                  : "max-h-[70vh] w-auto max-w-full cursor-zoom-in object-contain",
              )}
              onClick={() => setZoomed((prev) => !prev)}
            />
          )}
        </div>
      </div>
    </div>,
    document.body,
  );
}
