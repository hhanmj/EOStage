import React, { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import {
  Columns2,
  Crosshair,
  Eye,
  EyeOff,
  Layers,
  Loader2,
  LocateFixed,
  MapPinned,
  Palette,
  Pin,
  PinOff,
  Trash2,
  X,
} from "lucide-react";
import type { Bbox } from "@/lib/bridge";
import { getCurrentLocale, translate, useI18n } from "@/i18n";
import type { MapWorkspaceId } from "@/lib/mapLayerStore";
import { getLayerSourceBadgeKind } from "@/lib/mapLayers/legacyAdapters";
import { cn } from "@/lib/utils";
import {
  GEE_PALETTE_PRESETS,
  geeRestyleLayer,
  getGeeLayerStoreSnapshot,
  removeGeeMapLayer,
  resolveSessionIdFromWorkspaceId,
  setGeeSwipeState,
  subscribeGeeLayerStore,
  updateGeeMapLayer,
  zoomToGeeBbox,
  type GeeMapLayerItem,
} from "@/lib/geeCloudSuiteClient";

export interface MapSwipeLayerSpec {
  id: string;
  title: string;
  acquisitionDate?: string | null;
  bbox: Bbox | [number, number, number, number];
  tileUrlTemplate?: string;
  previewDataUrl?: string;
  opacity?: number;
}

function useGeeLayerStore(workspaceId: MapWorkspaceId = "manual") {
  const getSnap = useCallback(() => getGeeLayerStoreSnapshot(workspaceId), [workspaceId]);
  return useSyncExternalStore(subscribeGeeLayerStore, getSnap, getSnap);
}

/**
 * Strips internal technical `PROVIDER::...::COLLECTION::...::ITEM::` prefixes and domain slugs
 * so swipe HUD badges and status bars display human-readable sensor/scene/date labels.
 */
export function formatCleanSwipeLayerTitle(
  rawTitle: string,
  acquisitionDate?: string | null,
  fallbackLabel?: string,
): string {
  let cleaned = (rawTitle ?? "").trim();
  if (!cleaned) {
    return acquisitionDate ? String(acquisitionDate) : "";
  }

  const lowerRaw = cleaned.toLowerCase();
  const fallbackSensor =
    lowerRaw.includes("sentinel-2") || /\bs2[abc]_/i.test(cleaned)
      ? "Sentinel-2"
      : lowerRaw.includes("sentinel-1") || /\bs1[ab]_/i.test(cleaned)
        ? "Sentinel-1"
        : lowerRaw.includes("landsat") || /\bl[ce]0[89]_/i.test(cleaned)
          ? "Landsat"
          : lowerRaw.includes("nisar")
            ? "NISAR"
            : lowerRaw.includes("copernicus")
              ? "Sentinel"
              : fallbackLabel ?? translate(getCurrentLocale(), "mapWorkbench.gee.fallbackLayerTitle");

  if (cleaned.includes("::ITEM::")) {
    cleaned = cleaned.split("::ITEM::").pop()?.trim() ?? cleaned;
  }

  cleaned = cleaned
    .replace(
      /(?:PROVIDER|COLLECTION)::[A-Za-z0-9._-]+(?:::(?:PROVIDER|COLLECTION|ITEM)::[A-Za-z0-9._-]+)*(?:::|\.\.\.|…|\s+|-|\/|:)?/gi,
      ""
    )
    .replace(/(?:PROVIDER|COLLECTION)::[A-Za-z0-9._-]*(?:\.\.\.|…)?/gi, "")
    .replace(
      /\b(?:copernicus\.dataspace(?:\.[a-z0-9_-]+)*|microsoft\.planetary-computer(?:\.[a-z0-9_-]+)*|usgs\.eros(?:\.[a-z0-9_-]+)*|asf\.nasa(?:\.[a-z0-9_-]+)*|asf\.catalog(?:\.[a-z0-9_-]+)*|element84\.earth-search(?:\.[a-z0-9_-]+)*|science\.[a-z0-9._-]+)\b(?:\.\.\.|…)?[:/\s-]*/gi,
      ""
    )
    .replace(/^[:/\s._-]+|[:/\s._-]+$/g, "")
    .trim();

  const s2Match = cleaned.match(
    /^(S2[ABC])_MSIL(1C|2A)_(\d{4})(\d{2})(\d{2})T\d+_N\d+_R\d+_(T[0-9A-Z]{5})_/i
  );
  if (s2Match) {
    const [, sat, level, yyyy, mm, dd, tile] = s2Match;
    const dateStr = acquisitionDate || `${yyyy}-${mm}-${dd}`;
    return `${sat.toUpperCase()} L${level.toUpperCase()} ${tile.toUpperCase()} (${dateStr})`;
  }

  const s1Match = cleaned.match(
    /^(S1[AB])_([A-Z0-9]+)_([A-Z0-9]+)(?:_[A-Z0-9]+)?_(\d{4})(\d{2})(\d{2})T\d+/i
  );
  if (s1Match) {
    const [, sat, mode, prod, yyyy, mm, dd] = s1Match;
    const dateStr = acquisitionDate || `${yyyy}-${mm}-${dd}`;
    return `${sat.toUpperCase()} ${mode.toUpperCase()} ${prod.toUpperCase()} (${dateStr})`;
  }

  const licsarMatch = cleaned.match(
    /^LiCSAR_(\d{3}[AD]_\d{5}_\d{6})(?:_[0-9a-f]{12,})?_(\d{4})(\d{2})(\d{2})_(\d{4})(\d{2})(\d{2})(?:[._-](?:geo\.)?([a-z0-9]+))?/i
  );
  if (licsarMatch) {
    const [, frameId, y1, m1, d1, y2, m2, d2, subtype] = licsarMatch;
    const shortFrame = frameId.split("_").slice(0, 2).join("_");
    const pairStr = `${y1}-${m1}-${d1}→${y2 === y1 ? `${m2}-${d2}` : `${y2}-${m2}-${d2}`}`;
    return subtype
      ? `${shortFrame} ${pairStr} (${subtype.toLowerCase()})`
      : `${shortFrame} ${pairStr}`;
  }

  const landsatMatch = cleaned.match(
    /^(L[CE]0[89])_(L[12][A-Z]+)_(\d{6})_(\d{4})(\d{2})(\d{2})_/i
  );
  if (landsatMatch) {
    const [, sat, level, pathRow, yyyy, mm, dd] = landsatMatch;
    const dateStr = acquisitionDate || `${yyyy}-${mm}-${dd}`;
    return `${sat.toUpperCase()} ${level.toUpperCase()} ${pathRow} (${dateStr})`;
  }

  if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(cleaned)) {
    cleaned = cleaned.slice(0, 8);
  }

  if (!cleaned || cleaned === "..." || cleaned === "…") {
    cleaned = fallbackSensor;
  }

  if (
    /\b(?:dem|dsm|dtm|glo[-_]?30|glo[-_]?90|srtm|nasadem|fabdem|aw3d30|aster[\s_-]*gdem|merit[\s_-]*dem|elevation)\b|哥白尼.*高程|数字高程|高程模型/i.test(
      cleaned
    )
  ) {
    cleaned = cleaned
      .replace(/\s*[（(]([^()（）]+)[）)]/g, (_full, inner: string) => {
        const parts = inner
          .split(/\s*[·•,，/]\s*/)
          .map((part) => part.trim())
          .filter(
            (part) =>
              part.length > 0 &&
              !/^(?:median|mean|mosaic|min|max|first|mode|sum|中值|均值|镶嵌)$/i.test(part)
          );
        return parts.length === 0 ? "" : ` (${parts.join(" · ")})`;
      })
      .replace(/\s{2,}/g, " ")
      .trim();
  }

  if (acquisitionDate && !cleaned.includes(acquisitionDate)) {
    return `${cleaned} (${acquisitionDate})`;
  }
  return cleaned;
}

/**
 * Rendered outside `<MapContainer>` inside `WorkbenchMap`'s root relative container.
 * Provides the Multi-Layer Stack Manager + Interactive Split-Screen Swipe Divider.
 */
export function GeeLayerStackHud({
  workspaceId = "manual",
  swipeLeftLayer = null,
  swipeRightLayer = null,
  swipePosition = 50,
  onSwipePositionChange,
  onClearSwipe,
  onSetLayerAsAoi,
  probeModeActive = false,
  onToggleProbeMode,
  bottomOffsetPx = 44,
  bottomOffsetClassName,
  suppressExpandedStack = false,
  hideFloatingStack = false,
  onRequestExpandStack,
  hasExternalTopRightToolbar = false,
}: {
  workspaceId?: MapWorkspaceId;
  swipeLeftLayer?: MapSwipeLayerSpec | null;
  swipeRightLayer?: MapSwipeLayerSpec | null;
  swipePosition?: number;
  onSwipePositionChange?: (position: number) => void;
  onClearSwipe?: () => void;
  onSetLayerAsAoi?: (layer: GeeMapLayerItem) => void;
  probeModeActive?: boolean;
  onToggleProbeMode?: () => void;
  bottomOffsetPx?: number;
  bottomOffsetClassName?: string;
  suppressExpandedStack?: boolean;
  /** When true, renders only the swipe divider & status bar (zero competing floating layer stack). */
  hideFloatingStack?: boolean;
  onRequestExpandStack?: () => void;
  hasExternalTopRightToolbar?: boolean;
} = {}) {
  const { t } = useI18n();
  const { layers, swipe } = useGeeLayerStore(workspaceId);
  const [panelOpen, setPanelOpen] = useState(true);
  const [hasTopSplitHeader, setHasTopSplitHeader] = useState(false);
  const [restyleOpenId, setRestyleOpenId] = useState<string | null>(null);
  const [restyleMin, setRestyleMin] = useState<string>("");
  const [restyleMax, setRestyleMax] = useState<string>("");
  const [restylePalette, setRestylePalette] = useState<string[]>([]);
  const [restyleBusyId, setRestyleBusyId] = useState<string | null>(null);
  const [restyleError, setRestyleError] = useState<string | null>(null);
  const overlayTrackRef = useRef<HTMLDivElement | null>(null);
  const draggingRef = useRef(false);
  const restyleReqSeqRef = useRef(0);
  const restyleOpenIdRef = useRef<string | null>(null);
  restyleOpenIdRef.current = restyleOpenId;
  const sessionId = resolveSessionIdFromWorkspaceId(workspaceId);
  const hasProbeableLayer = layers.some(
    (l) =>
      l.visible &&
      Boolean(l.artifactId) &&
      l.operation !== "before" &&
      l.operation !== "after"
  );

  const openRestyleFor = (layer: GeeMapLayerItem) => {
    if (layer.operation === "before" || layer.operation === "after") {
      return;
    }
    if (restyleOpenId === layer.id) {
      setRestyleOpenId(null);
      setRestyleError(null);
      return;
    }
    setRestyleOpenId(layer.id);
    setRestyleMin(String(Number(layer.visMin ?? 0).toFixed(2)));
    setRestyleMax(String(Number(layer.visMax ?? 1).toFixed(2)));
    // Preserve empty palette on multi-band RGB composites so stretch-only restyle
    // never injects single-band paletteColors (which fails GEE /maps with HTTP 400).
    setRestylePalette(
      Array.isArray(layer.palette) && layer.palette.length >= 2 ? [...layer.palette] : []
    );
    setRestyleError(null);
  };

  const applyRestyle = async (layer: GeeMapLayerItem, paletteOverride?: string[]) => {
    if (!layer.artifactId || layer.operation === "before" || layer.operation === "after") return;
    const nextMin = Number.parseFloat(restyleMin.trim());
    const nextMax = Number.parseFloat(restyleMax.trim());
    if (!Number.isFinite(nextMin) || !Number.isFinite(nextMax) || nextMin >= nextMax) {
      setRestyleError(t("mapWorkbench.gee.restyleInvalidRange"));
      return;
    }
    const isRgbComposite = !Array.isArray(layer.palette) || layer.palette.length < 2;
    const nextPalette = isRgbComposite ? [] : paletteOverride ?? restylePalette;
    const reqSeq = ++restyleReqSeqRef.current;
    setRestyleBusyId(layer.id);
    setRestyleError(null);
    try {
      const res = await geeRestyleLayer({
        artifactId: layer.artifactId,
        sessionId,
        visMin: nextMin,
        visMax: nextMax,
        palette: nextPalette.length >= 2 ? nextPalette : undefined,
      });
      // Always update the originating layer's tile source/legend in store,
      // but only update drawer form state if this request is still the latest for the open layer.
      updateGeeMapLayer(
        layer.id,
        {
          tileUrlTemplate: res.tile_url_template,
          visMin: res.vis_min,
          visMax: res.vis_max,
          palette: res.palette,
        },
        workspaceId
      );
      if (restyleReqSeqRef.current === reqSeq && restyleOpenIdRef.current === layer.id) {
        setRestylePalette(res.palette);
        setRestyleMin(String(res.vis_min));
        setRestyleMax(String(res.vis_max));
      }
    } catch (err: any) {
      if (restyleReqSeqRef.current === reqSeq && restyleOpenIdRef.current === layer.id) {
        setRestyleError(err?.message || t("mapWorkbench.gee.errorCallFailed"));
      }
    } finally {
      if (restyleReqSeqRef.current === reqSeq) {
        setRestyleBusyId(null);
      }
    }
  };

  const hasControlledPair = Boolean(
    swipeLeftLayer &&
    swipeRightLayer &&
    swipeLeftLayer.id !== swipeRightLayer.id
  );
  const hasControlledPin = Boolean(swipeLeftLayer || swipeRightLayer);

  useEffect(() => {
    const track = overlayTrackRef.current;
    if (!track) return;
    const hostScope = track.closest("aside") ?? track.parentElement?.parentElement;
    const foundSplitHeader = Boolean(
      hostScope?.querySelector?.('[data-testid="agent-split-panel-header"]')
    );
    setHasTopSplitHeader(foundSplitHeader);
  }, [layers.length, hasControlledPin]);

  const storeLeft = swipe.enabled
    ? layers.find((l) => l.id === swipe.leftLayerId && l.visible) ?? null
    : null;
  const storeRight = swipe.enabled
    ? layers.find((l) => l.id === swipe.rightLayerId && l.visible) ?? null
    : null;

  const leftLayer = hasControlledPair ? swipeLeftLayer : storeLeft;
  const rightLayer = hasControlledPair ? swipeRightLayer : storeRight;
  const activeSwipePair = Boolean(leftLayer && rightLayer && leftLayer.id !== rightLayer.id);
  const positionPct = hasControlledPair
    ? Math.min(98, Math.max(2, swipePosition))
    : swipe.positionPct;

  const commitSwipePosition = useCallback(
    (nextPct: number) => {
      const clamped = Math.min(98, Math.max(2, nextPct));
      if (hasControlledPair && onSwipePositionChange) {
        onSwipePositionChange(clamped);
      } else {
        setGeeSwipeState({ positionPct: clamped }, workspaceId);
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
      const pct = ((clientX - rect.left) / rect.width) * 100;
      commitSwipePosition(pct);
    },
    [commitSwipePosition],
  );

  if (layers.length === 0 && !hasControlledPin) {
    return null;
  }

  const formatLayerBadgeTitle = (item: Pick<MapSwipeLayerSpec, "title" | "acquisitionDate">) =>
    formatCleanSwipeLayerTitle(item.title, item.acquisitionDate);

  const swipeableLayers = layers.filter(
    (l) => Boolean(l.tileUrlTemplate || l.previewDataUrl)
  );
  const hasLocalLayers = layers.some(
    (l) => getLayerSourceBadgeKind(l) !== "gee_cloud"
  );
  const showSwipeStatusBar = Boolean(hasControlledPin && onClearSwipe);
  const statusBarOverlapsLayerStackRow = hasExternalTopRightToolbar || hasTopSplitHeader;
  const swipeBadgesTopClass = hasExternalTopRightToolbar
    ? showSwipeStatusBar
      ? "top-[8.5rem]"
      : "top-24"
    : hasTopSplitHeader && showSwipeStatusBar
      ? "top-24"
      : "top-14";
  const effectivePanelOpen = panelOpen && !suppressExpandedStack;

  return (
    <div
      ref={overlayTrackRef}
      className="pointer-events-none absolute inset-0 z-[620]"
      data-testid="gee-map-hud"
    >
      {/* Interactive Split-Screen Swipe Vertical Divider */}
      {activeSwipePair && leftLayer && rightLayer && (
        <>
          {/* Deduplicate map-edge L/R pills whenever the top-center swipe status bar is rendered
              so swipe labels do not repeat in 3 places or collide behind an open Layer Stack drawer. */}
          {!showSwipeStatusBar && (
            <>
              <div
                className={cn(
                  "pointer-events-none absolute z-[625] truncate rounded-full border border-sp-line bg-sp-surface px-3 py-1 text-xs font-semibold text-sp-text shadow-overlay backdrop-blur-md transition-[left,max-width] duration-fast ease-sp",
                  suppressExpandedStack
                    ? "left-[420px] max-w-[calc(50%-27rem)]"
                    : "left-16 max-w-[calc(50%-5rem)]",
                  swipeBadgesTopClass
                )}
                data-testid="gee-swipe-left-badge"
                title={formatLayerBadgeTitle(leftLayer as MapSwipeLayerSpec)}
              >
                {t("mapWorkbench.gee.swipeLeftBadge", {
                  title: formatLayerBadgeTitle(leftLayer as MapSwipeLayerSpec),
                })}
              </div>
              <div
                className={cn(
                  "pointer-events-none absolute right-16 z-[625] max-w-[calc(50%-5rem)] truncate rounded-full border border-sp-line bg-sp-surface px-3 py-1 text-xs font-semibold text-sp-text shadow-overlay backdrop-blur-md",
                  swipeBadgesTopClass
                )}
                data-testid="gee-swipe-right-badge"
                title={formatLayerBadgeTitle(rightLayer as MapSwipeLayerSpec)}
              >
                {t("mapWorkbench.gee.swipeRightBadge", {
                  title: formatLayerBadgeTitle(rightLayer as MapSwipeLayerSpec),
                })}
              </div>
            </>
          )}
          <div
            role="slider"
            tabIndex={0}
            data-testid="gee-swipe-divider"
            aria-label={t("mapWorkbench.gee.swipeDividerAria")}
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
                // Ignore in synthetic jsdom pointer events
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
                // Ignore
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
            hasExternalTopRightToolbar ? "top-24" : hasTopSplitHeader ? "top-14" : "top-3"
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
              className="min-w-0 truncate max-w-[340px]"
              title={
                swipeLeftLayer
                  ? formatCleanSwipeLayerTitle(swipeLeftLayer.title, swipeLeftLayer.acquisitionDate, t("mapWorkbench.gee.fallbackLayerTitle"))
                  : undefined
              }
            >
              {t("mapWorkbench.gee.swipeBeforePrefix")}
              {swipeLeftLayer
                ? formatCleanSwipeLayerTitle(swipeLeftLayer.title, swipeLeftLayer.acquisitionDate, t("mapWorkbench.gee.fallbackLayerTitle"))
                : t("mapWorkbench.gee.swipeWaitRightHint")}
            </span>
            <span className="text-sp-text-muted">|</span>
            <span
              className="min-w-0 truncate max-w-[340px]"
              title={
                swipeRightLayer
                  ? formatCleanSwipeLayerTitle(swipeRightLayer.title, swipeRightLayer.acquisitionDate, t("mapWorkbench.gee.fallbackLayerTitle"))
                  : undefined
              }
            >
              {t("mapWorkbench.gee.swipeAfterPrefix")}
              {swipeRightLayer
                ? formatCleanSwipeLayerTitle(swipeRightLayer.title, swipeRightLayer.acquisitionDate, t("mapWorkbench.gee.fallbackLayerTitle"))
                : t("mapWorkbench.gee.swipeWaitCompareHint")}
            </span>
            <button
              type="button"
              data-testid="scene-swipe-clear"
              onClick={onClearSwipe}
              aria-label={t("mapWorkbench.gee.exitSwipeAria")}
              className="h-4 w-4 rounded-full inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
            >
              <X className="h-3 w-3" />
            </button>
          </div>
        </div>
      )}

      {!hideFloatingStack && layers.length > 0 && (
      <div
        data-testid="gee-layer-stack-container"
        style={bottomOffsetClassName ? undefined : { bottom: `${Math.max(36, Math.round(bottomOffsetPx))}px` }}
        className={cn(
          "pointer-events-auto absolute left-3 z-[630] flex flex-col items-start gap-2",
          bottomOffsetClassName,
        )}
        onPointerDown={(e) => e.stopPropagation()}
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => e.stopPropagation()}
        onDoubleClick={(e) => e.stopPropagation()}
        onWheel={(e) => e.stopPropagation()}
      >
        {effectivePanelOpen && (
          <div
            data-testid="gee-layer-stack-panel"
            className="w-[328px] max-h-[min(360px,calc(100vh-14rem))] overflow-y-auto rounded-sp-modal border border-sp-line bg-sp-surface/95 p-3 shadow-overlay backdrop-blur-xl flex flex-col gap-2"
          >
            <div className="flex items-center justify-between gap-2 border-b border-sp-line pb-2">
              <div className="flex items-center gap-1 min-w-0 text-xs font-semibold text-sp-text">
                <Layers className="h-3.5 w-3.5 text-sp-accent shrink-0" />
                <span className="truncate">
                  {hasLocalLayers
                    ? t("mapWorkbench.gee.unifiedLayerStackHeading", { count: layers.length })
                    : t("mapWorkbench.gee.layerStackHeading", { count: layers.length })}
                </span>
              </div>
              <div className="flex items-center gap-1 shrink-0">
                {onToggleProbeMode && hasProbeableLayer && (
                  <button
                    type="button"
                    data-testid="gee-toggle-probe-btn"
                    aria-pressed={probeModeActive}
                    aria-label={t("mapWorkbench.gee.probeToggleAria")}
                    title={t("mapWorkbench.gee.probeToggleTitle")}
                    onClick={onToggleProbeMode}
                    className={cn(
                      "h-6 px-2 rounded-full text-[13px] font-semibold border transition-colors cursor-pointer inline-flex items-center gap-1",
                      probeModeActive
                        ? "border-sp-accent bg-sp-accent/15 text-sp-accent"
                        : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover"
                    )}
                  >
                    <Crosshair className="h-3 w-3" />
                    <span>{t("mapWorkbench.gee.probeToggleBtn")}</span>
                  </button>
                )}
                {swipeableLayers.length >= 2 && (
                  <button
                    type="button"
                    data-testid="gee-toggle-swipe-btn"
                    onClick={() =>
                      setGeeSwipeState(
                        {
                          enabled: !swipe.enabled,
                          leftLayerId: swipe.leftLayerId ?? swipeableLayers[1]?.id ?? null,
                          rightLayerId: swipe.rightLayerId ?? swipeableLayers[0]?.id ?? null,
                        },
                        workspaceId
                      )
                    }
                    className={cn(
                      "h-6 px-2 rounded-full text-[13px] font-semibold border transition-colors cursor-pointer inline-flex items-center gap-1 whitespace-nowrap shrink-0",
                      swipe.enabled
                        ? "border-sp-accent bg-sp-accent/12 text-sp-accent"
                        : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover"
                    )}
                  >
                    <Columns2 className="h-3 w-3 shrink-0" />
                    <span className="whitespace-nowrap">{t("mapWorkbench.gee.swipeToggleBtn")}</span>
                  </button>
                )}
                <button
                  type="button"
                  aria-label={t("mapWorkbench.gee.collapseLayerStackAria")}
                  onClick={() => setPanelOpen(false)}
                  className="h-6 w-6 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              </div>
            </div>

            <div className="flex flex-col gap-2">
              {layers.map((layer) => {
                const isPeriodLayer = layer.operation === "before" || layer.operation === "after";
                const isLeft = swipe.enabled && swipe.leftLayerId === layer.id;
                const isRight = swipe.enabled && swipe.rightLayerId === layer.id;
                const sourceBadgeKind = getLayerSourceBadgeKind(layer);
                const sourceBadgeLabel =
                  sourceBadgeKind === "local_file"
                    ? t("mapWorkbench.gee.sourceBadgeLocalFile")
                    : sourceBadgeKind === "geo_compute"
                      ? t("mapWorkbench.gee.sourceBadgeGeoCompute")
                      : sourceBadgeKind === "catalog_overlay"
                        ? t("mapWorkbench.gee.sourceBadgeCatalogOverlay")
                        : sourceBadgeKind === "insar_deck"
                          ? t("mapWorkbench.gee.sourceBadgeInsarDeck")
                          : t("mapWorkbench.gee.sourceBadgeGeeCloud");
                const sourceBadgeToneClass =
                  sourceBadgeKind === "gee_cloud"
                    ? "border-sp-accent/35 bg-sp-accent/15 text-sp-accent"
                    : sourceBadgeKind === "geo_compute"
                      ? "border-sp-token-skill-border bg-sp-token-skill-bg text-sp-token-skill-ink"
                      : sourceBadgeKind === "local_file"
                        ? "border-sp-token-aoi-border bg-sp-token-aoi-bg text-sp-token-aoi-ink"
                        : "border-sp-token-dataset-border bg-sp-token-dataset-bg text-sp-token-dataset-ink";
                const gradientCss =
                  layer.palette && layer.palette.length >= 2
                    ? `linear-gradient(to right, ${layer.palette.join(", ")})`
                    : null;

                return (
                  <div
                    key={layer.id}
                    data-testid={`gee-layer-item-${layer.id}`}
                    className="rounded-sp-card border border-sp-line bg-sp-surface p-2 flex flex-col gap-2"
                  >
                    <div className="flex items-center gap-1 min-w-0">
                      <button
                        type="button"
                        aria-label={
                          layer.visible
                            ? t("mapWorkbench.gee.hideLayerAria", { title: layer.title })
                            : t("mapWorkbench.gee.showLayerAria", { title: layer.title })
                        }
                        onClick={() =>
                          updateGeeMapLayer(layer.id, { visible: !layer.visible }, workspaceId)
                        }
                        className="h-5 w-5 rounded-sp-sm inline-flex items-center justify-center text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover cursor-pointer shrink-0 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                      >
                        {layer.visible ? (
                          <Eye className="h-3.5 w-3.5 text-sp-accent" />
                        ) : (
                          <EyeOff className="h-3.5 w-3.5 text-sp-text-muted" />
                        )}
                      </button>
                      <span
                        className="text-xs font-semibold text-sp-text truncate flex-1 min-w-0"
                        title={formatCleanSwipeLayerTitle(layer.title)}
                      >
                        {formatCleanSwipeLayerTitle(layer.title)}
                      </span>
                      <span
                        data-testid={`gee-layer-source-badge-${layer.id}`}
                        className={cn(
                          "shrink-0 rounded-full border px-2 py-1 text-xs font-semibold leading-none",
                          sourceBadgeToneClass
                        )}
                      >
                        {sourceBadgeLabel}
                      </span>
                      {layer.artifactId && layer.tileUrlTemplate && !isPeriodLayer && (
                        <button
                          type="button"
                          data-testid={`gee-restyle-toggle-${layer.id}`}
                          title={t("mapWorkbench.gee.restyleToggleTitle")}
                          aria-label={t("mapWorkbench.gee.restyleToggleAria", { title: layer.title })}
                          aria-expanded={restyleOpenId === layer.id}
                          onClick={() => openRestyleFor(layer)}
                          className={cn(
                            "h-5 w-5 rounded-sp-sm inline-flex items-center justify-center hover:bg-sp-hover cursor-pointer shrink-0 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                            restyleOpenId === layer.id ? "text-sp-accent" : "text-sp-text-muted"
                          )}
                        >
                          <Palette className="h-3 w-3" />
                        </button>
                      )}
                      <button
                        type="button"
                        title={
                          layer.pinned
                            ? t("mapWorkbench.gee.pinnedTitle")
                            : t("mapWorkbench.gee.unpinnedTitle")
                        }
                        aria-label={
                          layer.pinned
                            ? t("mapWorkbench.gee.unpinLayerAria")
                            : t("mapWorkbench.gee.pinLayerAria")
                        }
                        onClick={() =>
                          updateGeeMapLayer(layer.id, { pinned: !layer.pinned }, workspaceId)
                        }
                        className={cn(
                          "h-5 w-5 rounded-sp-sm inline-flex items-center justify-center hover:bg-sp-hover cursor-pointer shrink-0 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                          layer.pinned ? "text-sp-accent" : "text-sp-text-muted"
                        )}
                      >
                        {layer.pinned ? <Pin className="h-3 w-3" /> : <PinOff className="h-3 w-3" />}
                      </button>
                      {onSetLayerAsAoi &&
                        Array.isArray(layer.bbox) &&
                        layer.bbox.length === 4 &&
                        layer.bbox.every((n) => typeof n === "number" && Number.isFinite(n)) &&
                        layer.bbox[0] < layer.bbox[2] &&
                        layer.bbox[1] < layer.bbox[3] && (
                        <button
                          type="button"
                          data-testid={`gee-layer-set-aoi-${layer.id}`}
                          title={t("mapWorkbench.gee.setLayerAsAoiTitle")}
                          aria-label={t("mapWorkbench.gee.setLayerAsAoiAria", { title: layer.title })}
                          onClick={() => onSetLayerAsAoi(layer)}
                          className="h-5 w-5 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-accent hover:bg-sp-hover cursor-pointer shrink-0 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                        >
                          <MapPinned className="h-3 w-3" />
                        </button>
                      )}
                      <button
                        type="button"
                        title={t("mapWorkbench.gee.zoomToLayerTitle")}
                        aria-label={t("mapWorkbench.gee.zoomToLayerAria", { title: layer.title })}
                        onClick={() => zoomToGeeBbox(layer.bbox, workspaceId)}
                        className="h-5 w-5 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer shrink-0 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                      >
                        <LocateFixed className="h-3 w-3" />
                      </button>
                      <button
                        type="button"
                        title={t("mapWorkbench.gee.removeLayerTitle")}
                        aria-label={t("mapWorkbench.gee.removeLayerAria", { title: layer.title })}
                        onClick={() => removeGeeMapLayer(layer.id, workspaceId)}
                        className="h-5 w-5 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-danger-text hover:bg-sp-hover cursor-pointer shrink-0 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                      >
                        <Trash2 className="h-3 w-3" />
                      </button>
                    </div>

                    {/* Opacity Slider & Swipe Side Selector */}
                    <div className="flex items-center gap-2 text-xs text-sp-text-secondary">
                      <span className="shrink-0">{t("mapWorkbench.gee.opacityLabel")}</span>
                      <input
                        type="range"
                        min={0}
                        max={100}
                        value={Math.round(layer.opacity * 100)}
                        aria-label={t("mapWorkbench.gee.layerOpacityAria", { title: layer.title })}
                        onChange={(e) =>
                          updateGeeMapLayer(
                            layer.id,
                            { opacity: Number(e.currentTarget.value) / 100 },
                            workspaceId
                          )
                        }
                        className="flex-1 accent-sp-accent cursor-pointer h-1.5"
                      />
                      <span className="w-8 text-right font-mono tabular-nums">
                        {Math.round(layer.opacity * 100)}%
                      </span>
                    </div>

                    {swipeableLayers.length >= 2 &&
                      Boolean(layer.tileUrlTemplate || layer.previewDataUrl) && (
                      <div className="flex items-center gap-1">
                        <button
                          type="button"
                          onClick={() =>
                            setGeeSwipeState(
                              {
                                enabled: true,
                                leftLayerId: layer.id,
                                rightLayerId:
                                  swipe.rightLayerId && swipe.rightLayerId !== layer.id
                                    ? swipe.rightLayerId
                                    : swipeableLayers.find((l) => l.id !== layer.id)?.id ?? null,
                              },
                              workspaceId
                            )
                          }
                          className={cn(
                            "px-2 py-1 rounded-sp-sm text-[13px] border cursor-pointer",
                            isLeft
                              ? "border-sp-accent bg-sp-accent/12 text-sp-accent font-semibold"
                              : "border-sp-line text-sp-text-muted hover:text-sp-text"
                          )}
                        >
                          {t("mapWorkbench.gee.swipeLeftBtn")}
                        </button>
                        <button
                          type="button"
                          onClick={() =>
                            setGeeSwipeState(
                              {
                                enabled: true,
                                rightLayerId: layer.id,
                                leftLayerId:
                                  swipe.leftLayerId && swipe.leftLayerId !== layer.id
                                    ? swipe.leftLayerId
                                    : swipeableLayers.find((l) => l.id !== layer.id)?.id ?? null,
                              },
                              workspaceId
                            )
                          }
                          className={cn(
                            "px-2 py-1 rounded-sp-sm text-[13px] border cursor-pointer",
                            isRight
                              ? "border-sp-accent bg-sp-accent/12 text-sp-accent font-semibold"
                              : "border-sp-line text-sp-text-muted hover:text-sp-text"
                          )}
                        >
                          {t("mapWorkbench.gee.swipeRightBtn")}
                        </button>
                      </div>
                    )}

                    {/* Continuous Color-Ramp Legend */}
                    {gradientCss && (
                      <div className="flex flex-col gap-1 pt-1">
                        <div
                          className="h-2 w-full rounded-full border border-sp-line"
                          style={{ background: gradientCss }}
                        />
                        <div className="flex items-center justify-between text-xs font-mono tabular-nums text-sp-text-muted">
                          <span>{Number(layer.visMin).toFixed(2)}</span>
                          {layer.unit && <span>{layer.unit}</span>}
                          <span>{Number(layer.visMax).toFixed(2)}</span>
                        </div>
                      </div>
                    )}

                    {/* Dynamic Restyle Controls (reuses cached expression_dag on /maps) */}
                    {restyleOpenId === layer.id && layer.artifactId && !isPeriodLayer && (
                      <div
                        data-testid={`gee-restyle-panel-${layer.id}`}
                        className="mt-1 rounded-sp-sm border border-sp-line bg-sp-surface-muted p-2 flex flex-col gap-2 text-xs"
                      >
                        {Array.isArray(layer.palette) && layer.palette.length >= 2 && (
                          <div className="flex flex-wrap items-center gap-1">
                            <span className="text-sp-text-secondary shrink-0">
                              {t("mapWorkbench.gee.restylePaletteLabel")}
                            </span>
                            {GEE_PALETTE_PRESETS.map((preset) => (
                              <button
                                key={preset.id}
                                type="button"
                                data-testid={`gee-restyle-palette-${preset.id}`}
                                disabled={restyleBusyId === layer.id}
                                onClick={() => {
                                  setRestylePalette([...preset.colors]);
                                  void applyRestyle(layer, [...preset.colors]);
                                }}
                                title={preset.label}
                                className={cn(
                                  "h-5 rounded-sp-sm border px-2 inline-flex items-center gap-1 cursor-pointer hover:border-sp-accent disabled:opacity-50",
                                  restylePalette.join(",") === preset.colors.join(",")
                                    ? "border-sp-accent bg-sp-accent/10 text-sp-accent"
                                    : "border-sp-line bg-sp-surface text-sp-text-secondary"
                                )}
                              >
                                <span
                                  className="h-2 w-5 rounded-full"
                                  style={{
                                    background: `linear-gradient(to right, ${preset.colors.join(", ")})`,
                                  }}
                                />
                                <span className="text-xs">{preset.label}</span>
                              </button>
                            ))}
                          </div>
                        )}
                        <div className="flex items-center gap-1">
                          <input
                            type="number"
                            step="any"
                            aria-label={t("mapWorkbench.gee.restyleMinLabel")}
                            data-testid={`gee-restyle-min-${layer.id}`}
                            value={restyleMin}
                            onChange={(e) => setRestyleMin(e.currentTarget.value)}
                            className="w-16 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 font-mono text-[13px] text-sp-text"
                          />
                          <span className="text-sp-text-muted">–</span>
                          <input
                            type="number"
                            step="any"
                            aria-label={t("mapWorkbench.gee.restyleMaxLabel")}
                            data-testid={`gee-restyle-max-${layer.id}`}
                            value={restyleMax}
                            onChange={(e) => setRestyleMax(e.currentTarget.value)}
                            className="w-16 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 font-mono text-[13px] text-sp-text"
                          />
                          <button
                            type="button"
                            data-testid={`gee-restyle-apply-${layer.id}`}
                            disabled={restyleBusyId === layer.id}
                            onClick={() => void applyRestyle(layer)}
                            className="ml-auto h-6 rounded-sp-sm bg-sp-accent-fill px-2 text-[13px] font-semibold text-sp-accent-ink hover:opacity-90 disabled:opacity-50 inline-flex items-center gap-1 cursor-pointer"
                          >
                            {restyleBusyId === layer.id && (
                              <Loader2 className="h-3 w-3 animate-spin" />
                            )}
                            <span>{t("mapWorkbench.gee.restyleApplyBtn")}</span>
                          </button>
                        </div>
                        {restyleError && (
                          <div role="alert" className="text-xs text-sp-danger-text">
                            {restyleError}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        )}

        {!effectivePanelOpen && (
          <button
            type="button"
            data-testid="gee-layer-stack-pill"
            onClick={() => {
              setPanelOpen(true);
              onRequestExpandStack?.();
            }}
            className="h-7 rounded-full border border-sp-line bg-sp-surface/92 px-3 text-[13px] font-semibold text-sp-text shadow-overlay hover:bg-sp-surface inline-flex items-center gap-2 cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
          >
            <Layers className="h-3.5 w-3.5 text-sp-accent" />
            <span className="tabular-nums">{t("mapWorkbench.gee.layerPillLabel", { count: layers.length })}</span>
            {activeSwipePair && (
              <span className="text-sp-accent">{t("mapWorkbench.gee.swipingTag")}</span>
            )}
          </button>
        )}
      </div>
      )}
    </div>
  );
}
