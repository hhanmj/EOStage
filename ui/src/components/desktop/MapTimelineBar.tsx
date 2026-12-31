import React, { useCallback, useMemo, useRef, useState } from "react";
import {
  ChevronLeft,
  ChevronRight,
  ChevronsLeft,
  ChevronsRight,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  computeTimelineYearMarkers,
  stepTimelineIndex,
  type MapTimelineItem,
} from "@/lib/mapTimelineLogic";

export interface MapTimelineBarProps {
  waybackItems: readonly MapTimelineItem[];
  activeWaybackId: string | null;
  onSelectWaybackId: (releaseNum: string) => void;
  onlyChanged?: boolean;
  changedCount?: number;
  onToggleOnlyChanged?: () => void;
}

export function MapTimelineBar({
  waybackItems,
  activeWaybackId,
  onSelectWaybackId,
  onlyChanged = false,
  changedCount = 0,
  onToggleOnlyChanged,
}: MapTimelineBarProps) {
  const { t } = useI18n();
  const rulerRef = useRef<HTMLDivElement | null>(null);
  const draggingRef = useRef(false);
  const [hoverIndex, setHoverIndex] = useState<number | null>(null);

  const items = waybackItems;

  const activeIndex = useMemo(() => {
    if (items.length === 0) return 0;
    if (activeWaybackId) {
      const idx = items.findIndex((item) => item.id === activeWaybackId);
      if (idx >= 0) return idx;
    }
    return items.length - 1;
  }, [items, activeWaybackId]);

  const activeItem = items[activeIndex] ?? null;
  const yearMarkers = useMemo(() => computeTimelineYearMarkers(items), [items]);
  const yearStartIndices = useMemo(
    () => new Set(yearMarkers.map((m) => m.index)),
    [yearMarkers],
  );

  const selectIndex = useCallback(
    (nextIndex: number) => {
      const clamped = Math.min(items.length - 1, Math.max(0, Math.round(nextIndex)));
      const item = items[clamped];
      if (!item) return;
      onSelectWaybackId(item.waybackReleaseNum ?? item.id);
    },
    [items, onSelectWaybackId],
  );

  const indexFromClientX = useCallback(
    (clientX: number): number | null => {
      const el = rulerRef.current;
      if (!el || items.length < 2) return null;
      const rect = el.getBoundingClientRect();
      if (!rect || rect.width <= 0) return null;
      const ratio = Math.min(1, Math.max(0, (clientX - rect.left) / rect.width));
      return Math.round(ratio * (items.length - 1));
    },
    [items.length],
  );

  if (!activeItem || items.length < 2) {
    return null;
  }

  const hoverItem = hoverIndex !== null ? items[hoverIndex] ?? null : null;

  const stepDelta = (delta: -1 | 1) => {
    const next = stepTimelineIndex(activeIndex, items.length, delta, false);
    selectIndex(next);
  };

  const handleRulerKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if ((e.nativeEvent as KeyboardEvent | undefined)?.isComposing) return;
    if (e.key === "ArrowLeft") {
      e.preventDefault();
      stepDelta(-1);
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      stepDelta(1);
    } else if (e.key === "Home") {
      e.preventDefault();
      selectIndex(0);
    } else if (e.key === "End") {
      e.preventDefault();
      selectIndex(items.length - 1);
    }
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 && e.pointerType === "mouse") return;
    draggingRef.current = true;
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // JSDOM or synthetic pointer events may not implement capture
    }
    const idx = indexFromClientX(e.clientX);
    if (idx !== null) {
      selectIndex(idx);
      setHoverIndex(idx);
    }
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const idx = indexFromClientX(e.clientX);
    if (idx !== null) {
      setHoverIndex(idx);
      if (draggingRef.current) {
        selectIndex(idx);
      }
    }
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (draggingRef.current) {
      draggingRef.current = false;
      try {
        if (e.currentTarget.hasPointerCapture?.(e.pointerId)) {
          e.currentTarget.releasePointerCapture(e.pointerId);
        }
      } catch {
        // Ignore if capture already released
      }
    }
  };

  return (
    <div
      data-testid="map-timeline-bar"
      className="shrink-0 w-full border-t border-sp-line bg-sp-surface text-sp-text shadow-[inset_0_1px_0_var(--sp-glass-rim)] px-4 py-2 flex flex-col gap-1.5 select-none"
    >
      {/* Header row: bold active date + recessed counter pill on left, concentric stepper well on right */}
      <div className="flex items-center justify-between gap-2 min-w-0">
        <div className="flex items-center gap-2 min-w-0">
          <span
            data-testid="map-timeline-active-date"
            className="font-mono text-sm font-semibold tracking-tight text-sp-text tabular-nums whitespace-nowrap"
          >
            {activeItem.dateLabel}
          </span>
          <span
            data-testid="map-timeline-position"
            className="inline-flex h-5 items-center rounded-sp-sm border border-sp-line bg-sp-card px-2 font-mono text-xs font-medium text-sp-text-secondary tabular-nums whitespace-nowrap"
          >
            {activeIndex + 1} / {items.length}
          </span>
          {changedCount > 0 && onToggleOnlyChanged && (
            <button
              type="button"
              data-testid="map-timeline-only-changed"
              aria-pressed={onlyChanged}
              onClick={onToggleOnlyChanged}
              className={cn(
                "h-6 px-2.5 rounded-sp-sm border text-xs font-medium inline-flex items-center gap-1.5 transition-colors cursor-pointer whitespace-nowrap",
                onlyChanged
                  ? "border-[var(--sp-token-aoi-border)] bg-[var(--sp-token-aoi-bg)] text-[var(--sp-token-aoi-ink)] shadow-xs"
                  : "border-sp-line bg-sp-card text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover",
              )}
            >
              <span
                className={cn(
                  "h-1.5 w-1.5 rounded-full shrink-0",
                  onlyChanged ? "bg-[var(--sp-sem-teal-dot)]" : "bg-sp-text-muted/60",
                )}
                aria-hidden="true"
              />
              <span>
                {onlyChanged
                  ? t("mapWorkbench.timeline.onlyChangedToggle", { count: changedCount })
                  : t("mapWorkbench.timeline.allReleasesToggle")}
              </span>
            </button>
          )}
          {hoverItem && hoverItem.id !== activeItem.id && (
            <span className="hidden sm:inline-flex h-5 items-center rounded-sp-sm bg-sp-card/80 px-1.5 font-mono text-xs text-sp-text-muted tabular-nums whitespace-nowrap">
              {hoverItem.dateLabel}
            </span>
          )}
        </div>

        <div className="inline-flex items-center gap-0.5 rounded-sp-sm border border-sp-line bg-sp-card p-0.5 shadow-[inset_0_1px_1px_var(--sp-well-shade)] shrink-0">
          <button
            type="button"
            data-testid="map-timeline-first"
            onClick={() => selectIndex(0)}
            disabled={activeIndex <= 0}
            aria-label={t("mapWorkbench.timeline.firstAria")}
            title={t("mapWorkbench.timeline.firstAria")}
            className="h-6 w-6 rounded-[4px] text-sp-text-secondary hover:text-sp-text hover:bg-sp-surface disabled:opacity-35 disabled:cursor-not-allowed inline-flex items-center justify-center cursor-pointer transition-colors"
          >
            <ChevronsLeft className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            data-testid="map-timeline-prev"
            onClick={() => stepDelta(-1)}
            disabled={activeIndex <= 0}
            aria-label={t("mapWorkbench.timeline.prevAria")}
            title={t("mapWorkbench.timeline.prevAria")}
            className="h-6 w-6 rounded-[4px] text-sp-text-secondary hover:text-sp-text hover:bg-sp-surface disabled:opacity-35 disabled:cursor-not-allowed inline-flex items-center justify-center cursor-pointer transition-colors"
          >
            <ChevronLeft className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            data-testid="map-timeline-next"
            onClick={() => stepDelta(1)}
            disabled={activeIndex >= items.length - 1}
            aria-label={t("mapWorkbench.timeline.nextAria")}
            title={t("mapWorkbench.timeline.nextAria")}
            className="h-6 w-6 rounded-[4px] text-sp-text-secondary hover:text-sp-text hover:bg-sp-surface disabled:opacity-35 disabled:cursor-not-allowed inline-flex items-center justify-center cursor-pointer transition-colors"
          >
            <ChevronRight className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            data-testid="map-timeline-last"
            onClick={() => selectIndex(items.length - 1)}
            disabled={activeIndex >= items.length - 1}
            aria-label={t("mapWorkbench.timeline.lastAria")}
            title={t("mapWorkbench.timeline.lastAria")}
            className="h-6 w-6 rounded-[4px] text-sp-text-secondary hover:text-sp-text hover:bg-sp-surface disabled:opacity-35 disabled:cursor-not-allowed inline-flex items-center justify-center cursor-pointer transition-colors"
          >
            <ChevronsRight className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      {/* Recessed Solid Glass ruler well */}
      <div className="rounded-sp-md border border-sp-line/80 bg-sp-card/70 shadow-[inset_0_1px_2px_var(--sp-well-shade)] px-3 py-1.5 flex flex-col gap-0.5">
        {/* Year markers row */}
        <div className="relative h-4 w-full" aria-hidden="true">
          {yearMarkers.map((marker, idx) => {
            const isFirst = idx === 0;
            const isLastRightAligned =
              idx === yearMarkers.length - 1 && yearMarkers.length > 1 && marker.positionPct >= 96;
            return (
              <span
                key={marker.year}
                style={{ left: `${marker.positionPct}%` }}
                className={cn(
                  "absolute top-0 font-mono text-xs leading-4 text-sp-text-muted tabular-nums whitespace-nowrap",
                  isFirst ? "translate-x-0" : isLastRightAligned ? "-translate-x-full" : "-translate-x-1/2",
                )}
              >
                {marker.year}
              </span>
            );
          })}
        </div>

        {/* Precision vertical-tick ruler track (zero horizontal padding for exact clientX scrub alignment) */}
        <div
          ref={rulerRef}
          role="slider"
          tabIndex={0}
          data-testid="map-timeline-ruler"
          aria-label={t("mapWorkbench.timeline.sliderAria")}
          aria-valuemin={1}
          aria-valuemax={items.length}
          aria-valuenow={activeIndex + 1}
          aria-valuetext={activeItem.dateLabel}
          onKeyDown={handleRulerKeyDown}
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
          onPointerCancel={handlePointerUp}
          onPointerLeave={() => setHoverIndex(null)}
          className="relative w-full h-5 flex items-end touch-none cursor-ew-resize outline-none focus-visible:ring-1 focus-visible:ring-sp-accent rounded-sp-sm"
        >
          {items.map((item, idx) => {
            const isActive = idx === activeIndex;
            const isYearStart = yearStartIndices.has(idx);
            const isChanged = Boolean(item.isChanged);
            return (
              <button
                key={item.id}
                type="button"
                tabIndex={-1}
                data-testid={`map-timeline-tick-${item.id}`}
                aria-label={`${item.dateLabel} #${item.waybackReleaseNum ?? item.id}`}
                title={`${item.dateLabel} · #${item.waybackReleaseNum ?? item.id}`}
                onClick={() => selectIndex(idx)}
                className="relative flex-1 min-w-0 h-full flex flex-col items-center justify-end cursor-ew-resize focus:outline-none p-0 bg-transparent border-0"
              >
                {isActive && (
                  <span
                    className="mb-0.5 h-1.5 w-1.5 rounded-full bg-sp-accent-fill shrink-0"
                    aria-hidden="true"
                  />
                )}
                <span
                  data-testid={isActive ? "map-timeline-active-needle" : undefined}
                  className={cn(
                    "block rounded-full transition-colors",
                    isActive
                      ? "w-[2.5px] h-4 bg-sp-accent-fill"
                      : isChanged
                        ? "w-[1.5px] h-3 bg-[var(--sp-sem-teal-dot)]/85"
                        : isYearStart
                          ? "w-px h-3 bg-sp-text-secondary/50"
                          : "w-px h-2 bg-sp-text-muted/35",
                  )}
                />
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
}
