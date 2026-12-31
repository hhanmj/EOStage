import { useCallback, useEffect, useRef, useState } from "react";
import { Columns2, X } from "lucide-react";
import type { Bbox } from "@/lib/bridge";
import { useI18n } from "@/i18n";
import {
  formatCleanSwipeLayerTitle,
  UNIFIED_LAYER_ORIGIN_LABEL_KEYS,
} from "@/lib/mapLayers/layerInputHelpers";
import { unifiedMapLayerStore } from "@/lib/mapLayers/unifiedMapLayerStore";
import { useUnifiedMapLayerWorkspace } from "@/lib/mapLayers/useUnifiedMapLayerStore";
import { isLayerEffectivelyVisible } from "@/lib/mapLayers/unifiedZOrder";
import type {
  LayerOrigin,
  MapWorkspaceId,
} from "@/lib/mapLayers/unifiedTypes";
import { cn } from "@/lib/utils";

export { formatCleanSwipeLayerTitle };

export interface MapSwipeLayerSpec {
  id: string;
  title: string;
  origin?: LayerOrigin | null;
  acquisitionDate?: string | null;
  bbox: Bbox | [number, number, number, number];
  tileUrlTemplate?: string;
  previewDataUrl?: string;
  opacity?: number;
}

export interface MapSwipeCompareHudProps {
  workspaceId?: MapWorkspaceId;
  swipeLeftLayer?: MapSwipeLayerSpec | null;
  swipeRightLayer?: MapSwipeLayerSpec | null;
  swipePosition?: number;
  onSwipePositionChange?: (position: number) => void;
  onClearSwipe?: () => void;
  suppressExpandedStack?: boolean;
  hasExternalTopRightToolbar?: boolean;
}

function originBadgeToneClass(origin: LayerOrigin): string {
  switch (origin) {
    case "local_file":
      return "border-sp-token-aoi-border bg-sp-token-aoi-bg text-sp-token-aoi-ink";
    case "geo_compute":
      return "border-sp-token-skill-border bg-sp-token-skill-bg text-sp-token-skill-ink";
    case "open_science":
    case "search_footprint":
      return "border-sp-token-dataset-border bg-sp-token-dataset-bg text-sp-token-dataset-ink";
    case "gee_cloud":
    case "insar_product":
      return "border-sp-accent/35 bg-sp-accent/15 text-sp-accent";
    case "aoi_boundary":
    case "xyz_basemap":
      return "border-sp-line bg-sp-canvas text-sp-text-muted";
  }
}

/**
 * Origin-agnostic split-screen swipe comparison HUD reading directly from
 * `unifiedMapLayerStore` (or controlled left/right specs for scene comparison).
 * Supports comparing any two swipe-eligible layers across any origin
 * (e.g. Local GeoTIFF vs GEE Cloud, or InSAR Product vs Open Science).
 */
export function MapSwipeCompareHud({
  workspaceId = "manual",
  swipeLeftLayer = null,
  swipeRightLayer = null,
  swipePosition = 50,
  onSwipePositionChange,
  onClearSwipe,
  suppressExpandedStack = false,
  hasExternalTopRightToolbar = false,
}: MapSwipeCompareHudProps) {
  const { t } = useI18n();
  const ws = useUnifiedMapLayerWorkspace(workspaceId);
  const [hasTopSplitHeader, setHasTopSplitHeader] = useState(false);
  const overlayTrackRef = useRef<HTMLDivElement | null>(null);
  const draggingRef = useRef(false);

  const hasControlledPair = Boolean(
    swipeLeftLayer && swipeRightLayer && swipeLeftLayer.id !== swipeRightLayer.id,
  );
  const hasControlledPin = Boolean(swipeLeftLayer || swipeRightLayer);

  useEffect(() => {
    const track = overlayTrackRef.current;
    if (!track) return;
    const hostScope = track.closest("aside") ?? track.parentElement?.parentElement;
    setHasTopSplitHeader(
      Boolean(hostScope?.querySelector?.('[data-testid="agent-split-panel-header"]')),
    );
  }, [ws.orderedLayerIds.length, hasControlledPin]);

  const storeLeft =
    ws.swipe.active && ws.swipe.leftLayerId ? ws.layersById[ws.swipe.leftLayerId] ?? null : null;
  const storeRight =
    ws.swipe.active && ws.swipe.rightLayerId ? ws.layersById[ws.swipe.rightLayerId] ?? null : null;

  const leftSpec: { id: string; title: string; origin?: LayerOrigin | null; acquisitionDate?: string | null } | null =
    hasControlledPair
      ? swipeLeftLayer
      : storeLeft && isLayerEffectivelyVisible(ws, storeLeft)
        ? { id: storeLeft.id, title: storeLeft.title, origin: storeLeft.origin }
        : null;

  const rightSpec: { id: string; title: string; origin?: LayerOrigin | null; acquisitionDate?: string | null } | null =
    hasControlledPair
      ? swipeRightLayer
      : storeRight && isLayerEffectivelyVisible(ws, storeRight)
        ? { id: storeRight.id, title: storeRight.title, origin: storeRight.origin }
        : null;

  const activeSwipePair = Boolean(leftSpec && rightSpec && leftSpec.id !== rightSpec.id);
  const positionPct = hasControlledPair
    ? Math.min(98, Math.max(2, swipePosition))
    : Math.min(98, Math.max(2, Math.round(ws.swipe.splitRatio * 100)));

  const commitSwipePosition = useCallback(
    (nextPct: number) => {
      const clamped = Math.min(98, Math.max(2, nextPct));
      if (hasControlledPair && onSwipePositionChange) {
        onSwipePositionChange(clamped);
      } else {
        unifiedMapLayerStore.setSwipeState(workspaceId, { splitRatio: clamped / 100 });
      }
    },
    [hasControlledPair, onSwipePositionChange, workspaceId],
  );

  const updatePctFromClientX = useCallback(
    (clientX: number) => {
      const track = overlayTrackRef.current;
      if (!track) return;
      const rect = track.getBoundingClientRect();
      if (rect.width <= 0) return;
      commitSwipePosition(((clientX - rect.left) / rect.width) * 100);
    },
    [commitSwipePosition],
  );

  const handleClear = useCallback(() => {
    if (onClearSwipe) {
      onClearSwipe();
      return;
    }
    unifiedMapLayerStore.clearSwipe(workspaceId);
  }, [onClearSwipe, workspaceId]);

  if (!activeSwipePair && !hasControlledPin) {
    return null;
  }

  const formatTitle = (item: { title: string; acquisitionDate?: string | null }) =>
    formatCleanSwipeLayerTitle(
      item.title,
      item.acquisitionDate,
      t("panels.map.swipeHudFallbackLayerTitle"),
    );

  const showSwipeStatusBar = Boolean((hasControlledPin || activeSwipePair) && (onClearSwipe || activeSwipePair));
  const statusBarOverlapsLayerStackRow = hasExternalTopRightToolbar || hasTopSplitHeader;
  const swipeBadgesTopClass = hasExternalTopRightToolbar
    ? showSwipeStatusBar
      ? "top-[8.5rem]"
      : "top-24"
    : hasTopSplitHeader && showSwipeStatusBar
      ? "top-24"
      : "top-14";

  const statusLeft = hasControlledPin ? swipeLeftLayer : leftSpec;
  const statusRight = hasControlledPin ? swipeRightLayer : rightSpec;

  return (
    <div
      ref={overlayTrackRef}
      className="pointer-events-none absolute inset-0 z-[620]"
      data-testid="map-swipe-compare-hud"
    >
      {activeSwipePair && leftSpec && rightSpec && (
        <>
          {!showSwipeStatusBar && (
            <>
              <div
                className={cn(
                  "pointer-events-none absolute z-[625] flex items-center gap-1 truncate rounded-full border border-sp-line bg-sp-surface px-3 py-1 text-xs font-semibold text-sp-text shadow-overlay backdrop-blur-md transition-[left,max-width] duration-fast ease-sp",
                  suppressExpandedStack
                    ? "left-[420px] max-w-[calc(50%-27rem)]"
                    : "left-16 max-w-[calc(50%-5rem)]",
                  swipeBadgesTopClass,
                )}
                data-testid="map-swipe-left-badge"
                title={formatTitle(leftSpec)}
              >
                {leftSpec.origin && (
                  <span
                    data-testid="map-swipe-left-origin"
                    className={cn(
                      "inline-flex shrink-0 items-center rounded-full border px-2 py-1 text-xs font-semibold leading-none",
                      originBadgeToneClass(leftSpec.origin),
                    )}
                  >
                    {t(UNIFIED_LAYER_ORIGIN_LABEL_KEYS[leftSpec.origin])}
                  </span>
                )}
                <span className="truncate">
                  {t("panels.map.swipeHudLeftBadge", { title: formatTitle(leftSpec) })}
                </span>
              </div>
              <div
                className={cn(
                  "pointer-events-none absolute right-16 z-[625] flex items-center gap-1 max-w-[calc(50%-5rem)] truncate rounded-full border border-sp-line bg-sp-surface px-3 py-1 text-xs font-semibold text-sp-text shadow-overlay backdrop-blur-md",
                  swipeBadgesTopClass,
                )}
                data-testid="map-swipe-right-badge"
                title={formatTitle(rightSpec)}
              >
                {rightSpec.origin && (
                  <span
                    data-testid="map-swipe-right-origin"
                    className={cn(
                      "inline-flex shrink-0 items-center rounded-full border px-2 py-1 text-xs font-semibold leading-none",
                      originBadgeToneClass(rightSpec.origin),
                    )}
                  >
                    {t(UNIFIED_LAYER_ORIGIN_LABEL_KEYS[rightSpec.origin])}
                  </span>
                )}
                <span className="truncate">
                  {t("panels.map.swipeHudRightBadge", { title: formatTitle(rightSpec) })}
                </span>
              </div>
            </>
          )}
          <div
            role="slider"
            tabIndex={0}
            data-testid="map-swipe-divider"
            aria-label={t("panels.map.swipeHudDividerAria")}
            aria-valuemin={2}
            aria-valuemax={98}
            aria-valuenow={Math.round(positionPct)}
            style={{ left: `${positionPct}%` }}
            onPointerDown={(e) => {
              e.stopPropagation();
              draggingRef.current = true;
              try {
                e.currentTarget.setPointerCapture(e.pointerId);
              } catch {
                // Ignore synthetic pointer events
              }
            }}
            onPointerMove={(e) => {
              if (!draggingRef.current) return;
              e.stopPropagation();
              updatePctFromClientX(e.clientX);
            }}
            onPointerUp={(e) => {
              if (!draggingRef.current) return;
              e.stopPropagation();
              draggingRef.current = false;
              try {
                e.currentTarget.releasePointerCapture(e.pointerId);
              } catch {
                // Ignore synthetic pointer events
              }
            }}
            onKeyDown={(e) => {
              if (e.key === "ArrowLeft") {
                e.preventDefault();
                e.stopPropagation();
                commitSwipePosition(positionPct - 5);
              } else if (e.key === "ArrowRight") {
                e.preventDefault();
                e.stopPropagation();
                commitSwipePosition(positionPct + 5);
              }
            }}
            className="pointer-events-auto absolute top-0 bottom-0 -ml-[11px] w-[22px] cursor-ew-resize flex items-center justify-center focus:outline-none group"
          >
            <div className="h-full w-[2px] bg-sp-surface shadow-overlay" />
            <div className="absolute top-1/2 -translate-y-1/2 h-8 w-8 rounded-full border border-sp-line bg-sp-surface text-sp-text shadow-overlay flex items-center justify-center group-hover:scale-105 transition-transform">
              <Columns2 className="h-4 w-4 text-sp-accent" />
            </div>
          </div>
        </>
      )}

      {showSwipeStatusBar && (
        <div
          className={cn(
            "pointer-events-none absolute z-[630] flex justify-center transition-[left] duration-fast ease-sp",
            suppressExpandedStack && statusBarOverlapsLayerStackRow
              ? "left-[420px] right-16"
              : "left-16 right-36",
            hasExternalTopRightToolbar ? "top-24" : hasTopSplitHeader ? "top-14" : "top-3",
          )}
        >
          <div
            data-testid="scene-swipe-status-bar"
            className="pointer-events-auto flex max-w-full min-w-0 items-center gap-2 rounded-full border border-sp-line bg-sp-surface px-3 py-1 text-xs text-sp-text shadow-overlay backdrop-blur-md"
            onPointerDown={(e) => e.stopPropagation()}
            onMouseDown={(e) => e.stopPropagation()}
          >
            <Columns2 className="h-3.5 w-3.5 text-sp-accent shrink-0" />
            <span
              className="flex min-w-0 items-center gap-1 max-w-[340px]"
              title={statusLeft ? formatTitle(statusLeft) : undefined}
            >
              {statusLeft?.origin && (
                <span
                  data-testid="scene-swipe-left-origin"
                  className={cn(
                    "inline-flex shrink-0 items-center rounded-full border px-2 py-1 text-xs font-semibold leading-none",
                    originBadgeToneClass(statusLeft.origin),
                  )}
                >
                  {t(UNIFIED_LAYER_ORIGIN_LABEL_KEYS[statusLeft.origin])}
                </span>
              )}
              <span className="min-w-0 truncate">
                {t("panels.map.swipeHudBeforePrefix")}
                {statusLeft ? formatTitle(statusLeft) : t("panels.map.swipeHudWaitRightHint")}
              </span>
            </span>
            <span className="text-sp-text-muted">|</span>
            <span
              className="flex min-w-0 items-center gap-1 max-w-[340px]"
              title={statusRight ? formatTitle(statusRight) : undefined}
            >
              {statusRight?.origin && (
                <span
                  data-testid="scene-swipe-right-origin"
                  className={cn(
                    "inline-flex shrink-0 items-center rounded-full border px-2 py-1 text-xs font-semibold leading-none",
                    originBadgeToneClass(statusRight.origin),
                  )}
                >
                  {t(UNIFIED_LAYER_ORIGIN_LABEL_KEYS[statusRight.origin])}
                </span>
              )}
              <span className="min-w-0 truncate">
                {t("panels.map.swipeHudAfterPrefix")}
                {statusRight ? formatTitle(statusRight) : t("panels.map.swipeHudWaitCompareHint")}
              </span>
            </span>
            <button
              type="button"
              data-testid="scene-swipe-clear"
              onClick={handleClear}
              aria-label={t("panels.map.swipeHudExitAria")}
              className="h-4 w-4 rounded-full inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
            >
              <X className="h-3 w-3" />
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
