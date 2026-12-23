import { useCallback, useEffect, useMemo, useRef, useState } from "react";

export interface VirtualListItem {
  index: number;
  key: string | number;
  start: number;
  size: number;
  end: number;
}

export interface VirtualRange {
  startIndex: number;
  endIndex: number;
}

export interface ScrollToIndexOptions {
  align?: "auto" | "start" | "center" | "end";
  behavior?: ScrollBehavior;
}

export interface UseVirtualListOptions {
  count: number;
  getScrollElement: () => HTMLElement | null;
  /** Optional reactive scroll container element (from callback ref / state) so listeners rebind across remounts even when `count > 0` stays true. */
  scrollElement?: HTMLElement | null;
  estimateSize: (index: number) => number;
  overscan?: number;
  gap?: number;
  fallbackViewportHeight?: number;
  getItemKey?: (index: number) => string | number;
  /** Maximum number of measured row heights retained in the LRU cache. */
  maxMeasuredCacheSize?: number;
}

export interface VirtualListResult {
  virtualItems: VirtualListItem[];
  totalSize: number;
  range: VirtualRange;
  scrollToIndex: (index: number, options?: ScrollToIndexOptions) => void;
  measureElement: (index: number, el: HTMLElement | null) => void;
  /** Callback ref that tracks DOM node identity and rebinds scroll/ResizeObserver on unmount/remount. */
  scrollElementRef: (el: HTMLElement | null) => void;
}

const DEFAULT_MAX_MEASURED_CACHE_SIZE = 2_000;

/**
 * Pure prefix-sum offset table builder.
 * `offsets[i]` is the start Y position of item `i`; `offsets[count]` is `totalSize`.
 */
export function buildVirtualOffsets(
  count: number,
  getSize: (index: number) => number,
  gap = 0,
): Float64Array {
  const safeCount = Math.max(0, Math.floor(count));
  const offsets = new Float64Array(safeCount + 1);
  let cursor = 0;
  for (let i = 0; i < safeCount; i++) {
    offsets[i] = cursor;
    const raw = getSize(i);
    const size = Number.isFinite(raw) && raw > 0 ? raw : 1;
    cursor += size + (i < safeCount - 1 ? gap : 0);
  }
  offsets[safeCount] = cursor;
  return offsets;
}

/**
 * Pure O(log N) binary search for visible [startIndex, endIndex] inclusive range.
 */
export function computeVirtualRange(
  offsets: Float64Array,
  count: number,
  scrollTop: number,
  viewportHeight: number,
  overscan = 6,
): VirtualRange {
  if (count <= 0) {
    return { startIndex: 0, endIndex: -1 };
  }
  const safeScrollTop = Math.max(0, scrollTop);
  const safeViewport = Math.max(1, viewportHeight);
  const viewBottom = safeScrollTop + safeViewport;

  // Binary search for the first item whose end > safeScrollTop.
  let lo = 0;
  let hi = count - 1;
  let firstVisible = count - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    const itemEnd = offsets[mid + 1];
    if (itemEnd > safeScrollTop) {
      firstVisible = mid;
      hi = mid - 1;
    } else {
      lo = mid + 1;
    }
  }

  // Binary search for the last item whose start < viewBottom.
  lo = firstVisible;
  hi = count - 1;
  let lastVisible = firstVisible;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    const itemStart = offsets[mid];
    if (itemStart < viewBottom) {
      lastVisible = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }

  const safeOverscan = Math.max(0, Math.floor(overscan));
  return {
    startIndex: Math.max(0, firstVisible - safeOverscan),
    endIndex: Math.min(count - 1, lastVisible + safeOverscan),
  };
}

/**
 * Computes the target `scrollTop` for `scrollToIndex`.
 */
export function computeScrollTopForIndex(
  offsets: Float64Array,
  count: number,
  index: number,
  currentScrollTop: number,
  viewportHeight: number,
  align: "auto" | "start" | "center" | "end" = "auto",
  gap = 0,
): number {
  if (count <= 0) return 0;
  const clampedIndex = Math.max(0, Math.min(count - 1, Math.floor(index)));
  const itemStart = offsets[clampedIndex];
  const rawNext = offsets[clampedIndex + 1];
  const itemEnd = clampedIndex < count - 1 ? rawNext - gap : rawNext;
  const itemSize = Math.max(1, itemEnd - itemStart);
  const totalSize = offsets[count];
  const maxScrollTop = Math.max(0, totalSize - viewportHeight);

  let nextTop = currentScrollTop;
  if (align === "start") {
    nextTop = itemStart;
  } else if (align === "end") {
    nextTop = itemEnd - viewportHeight;
  } else if (align === "center") {
    nextTop = itemStart - (viewportHeight - itemSize) / 2;
  } else {
    // "auto": only scroll if item is outside the current viewport
    if (itemStart < currentScrollTop) {
      nextTop = itemStart;
    } else if (itemEnd > currentScrollTop + viewportHeight) {
      nextTop = itemEnd - viewportHeight;
    }
  }

  return Math.max(0, Math.min(maxScrollTop, Math.round(nextTop)));
}

/**
 * Zero-dependency reusable virtual scrolling hook.
 * Supports flat rows, grouped headers (via per-index `estimateSize`),
 * optional dynamic measurement, `scrollToIndex`, and JSDOM fallback viewport.
 */
export function useVirtualList(options: UseVirtualListOptions): VirtualListResult {
  const {
    count,
    getScrollElement,
    scrollElement,
    estimateSize,
    overscan = 6,
    gap = 0,
    fallbackViewportHeight = 600,
    getItemKey,
    maxMeasuredCacheSize = DEFAULT_MAX_MEASURED_CACHE_SIZE,
  } = options;

  const [trackedScrollEl, setTrackedScrollEl] = useState<HTMLElement | null>(null);
  const scrollElementRef = useCallback((el: HTMLElement | null) => {
    setTrackedScrollEl((prev) => (prev === el ? prev : el));
  }, []);
  const activeScrollEl = scrollElement !== undefined ? scrollElement : trackedScrollEl;

  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(fallbackViewportHeight);
  const measuredHeightsRef = useRef<Map<string | number, number>>(new Map());
  const [measureVersion, setMeasureVersion] = useState(0);

  const estimateSizeRef = useRef(estimateSize);
  estimateSizeRef.current = estimateSize;
  const getItemKeyRef = useRef(getItemKey);
  getItemKeyRef.current = getItemKey;
  const getScrollElementRef = useRef(getScrollElement);
  getScrollElementRef.current = getScrollElement;
  const activeScrollElRef = useRef<HTMLElement | null>(activeScrollEl);
  activeScrollElRef.current = activeScrollEl;

  // Clear measured height cache when dataset empties so stale keys never accumulate.
  useEffect(() => {
    if (count <= 0 && measuredHeightsRef.current.size > 0) {
      measuredHeightsRef.current.clear();
    }
  }, [count]);

  const setCachedHeight = useCallback(
    (key: string | number, height: number): boolean => {
      const cache = measuredHeightsRef.current;
      const prev = cache.get(key);
      if (prev !== undefined && Math.abs(prev - height) < 1) {
        return false;
      }
      if (prev !== undefined) {
        cache.delete(key);
      }
      cache.set(key, height);
      const limit = Math.max(64, maxMeasuredCacheSize);
      while (cache.size > limit) {
        const oldestKey = cache.keys().next().value;
        if (oldestKey === undefined) break;
        cache.delete(oldestKey);
      }
      return true;
    },
    [maxMeasuredCacheSize],
  );

  // Bind scroll listener + ResizeObserver to the active scroll DOM element.
  // Tracking the actual DOM element guarantees clean detach/rebind when a container
  // unmounts and remounts while `count > 0` remains unchanged.
  useEffect(() => {
    const el = activeScrollEl ?? getScrollElementRef.current();
    if (!el) return;

    const syncMetrics = () => {
      const nextHeight = el.clientHeight > 0 ? el.clientHeight : fallbackViewportHeight;
      setViewportHeight((prev) => (Math.abs(prev - nextHeight) >= 1 ? nextHeight : prev));
      const nextTop = el.scrollTop || 0;
      setScrollTop((prev) => (Math.abs(prev - nextTop) >= 1 ? nextTop : prev));
    };

    syncMetrics();

    let rafId: number | null = null;
    const handleScroll = () => {
      const nextTop = el.scrollTop || 0;
      if (typeof window !== "undefined" && typeof window.requestAnimationFrame === "function") {
        if (rafId !== null) return;
        rafId = window.requestAnimationFrame(() => {
          rafId = null;
          setScrollTop((prev) => (Math.abs(prev - (el.scrollTop || 0)) >= 1 ? el.scrollTop || 0 : prev));
        });
      } else {
        setScrollTop((prev) => (Math.abs(prev - nextTop) >= 1 ? nextTop : prev));
      }
    };

    el.addEventListener("scroll", handleScroll, { passive: true });

    let resizeObserver: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined") {
      resizeObserver = new ResizeObserver(() => {
        const nextHeight = el.clientHeight > 0 ? el.clientHeight : fallbackViewportHeight;
        setViewportHeight((prev) => (Math.abs(prev - nextHeight) >= 1 ? nextHeight : prev));
      });
      resizeObserver.observe(el);
    }

    return () => {
      el.removeEventListener("scroll", handleScroll);
      if (rafId !== null && typeof window !== "undefined" && typeof window.cancelAnimationFrame === "function") {
        window.cancelAnimationFrame(rafId);
      }
      resizeObserver?.disconnect();
    };
  }, [activeScrollEl, count > 0, fallbackViewportHeight]);

  // Build prefix-sum offsets table.
  // Depend on `getItemKey` so equal-length dataset/filter swaps with cached per-key
  // heights recompute offsets immediately instead of reusing previous-order positions.
  const offsets = useMemo(() => {
    void measureVersion;
    const measured = measuredHeightsRef.current;
    return buildVirtualOffsets(
      count,
      (index) => {
        const key = getItemKey ? getItemKey(index) : index;
        const cached = measured.get(key);
        if (typeof cached === "number" && cached > 0) return cached;
        return estimateSizeRef.current(index);
      },
      gap,
    );
  }, [count, gap, measureVersion, estimateSize, getItemKey]);

  const totalSize = offsets[count] ?? 0;

  // Clamp scrollTop if list shrinks so we never render an empty window past the end.
  const effectiveScrollTop = useMemo(() => {
    const maxScroll = Math.max(0, totalSize - viewportHeight);
    return Math.min(scrollTop, maxScroll);
  }, [scrollTop, totalSize, viewportHeight]);

  const range = useMemo(
    () => computeVirtualRange(offsets, count, effectiveScrollTop, viewportHeight, overscan),
    [offsets, count, effectiveScrollTop, viewportHeight, overscan],
  );

  const virtualItems = useMemo<VirtualListItem[]>(() => {
    if (count <= 0 || range.endIndex < range.startIndex) return [];
    const items: VirtualListItem[] = [];
    for (let i = range.startIndex; i <= range.endIndex; i++) {
      const start = offsets[i];
      const rawNext = offsets[i + 1];
      const end = i < count - 1 ? rawNext - gap : rawNext;
      const size = Math.max(1, end - start);
      const key = getItemKey ? getItemKey(i) : i;
      items.push({ index: i, key, start, size, end });
    }
    return items;
  }, [count, range.startIndex, range.endIndex, offsets, gap, getItemKey]);

  const offsetsRef = useRef(offsets);
  offsetsRef.current = offsets;
  const countRef = useRef(count);
  countRef.current = count;
  const viewportHeightRef = useRef(viewportHeight);
  viewportHeightRef.current = viewportHeight;
  const scrollTopRef = useRef(effectiveScrollTop);
  scrollTopRef.current = effectiveScrollTop;

  const scrollToIndex = useCallback(
    (index: number, scrollOptions?: ScrollToIndexOptions) => {
      const el = activeScrollElRef.current ?? getScrollElementRef.current();
      const currentTop = el ? el.scrollTop || scrollTopRef.current : scrollTopRef.current;
      const currentViewport =
        el && el.clientHeight > 0 ? el.clientHeight : viewportHeightRef.current;
      const nextTop = computeScrollTopForIndex(
        offsetsRef.current,
        countRef.current,
        index,
        currentTop,
        currentViewport,
        scrollOptions?.align ?? "auto",
        gap,
      );
      if (el) {
        if (
          scrollOptions?.behavior === "smooth" &&
          typeof el.scrollTo === "function"
        ) {
          el.scrollTo({ top: nextTop, behavior: "smooth" });
        } else {
          el.scrollTop = nextTop;
        }
      }
      // Update state immediately so JSDOM and rapid keyboard navigation reflect
      // the new window without waiting for an async scroll event.
      setScrollTop(nextTop);
    },
    [gap],
  );

  // Shared ResizeObserver for rendered rows so async height growth updates offsets cleanly.
  const rowResizeObserverRef = useRef<ResizeObserver | null>(null);
  const rowKeyByElementRef = useRef<WeakMap<Element, string | number>>(new WeakMap());
  const rowElementByKeyRef = useRef<Map<string | number, Element>>(new Map());

  const ensureRowResizeObserver = useCallback((): ResizeObserver | null => {
    if (typeof ResizeObserver === "undefined") return null;
    if (!rowResizeObserverRef.current) {
      rowResizeObserverRef.current = new ResizeObserver((entries) => {
        let changed = false;
        for (const entry of entries) {
          const el = entry.target as HTMLElement;
          const key = rowKeyByElementRef.current.get(el);
          if (key === undefined) continue;
          const height = el.getBoundingClientRect().height || el.offsetHeight;
          if (!Number.isFinite(height) || height <= 0) continue;
          if (setCachedHeight(key, height)) {
            changed = true;
          }
        }
        if (changed) {
          setMeasureVersion((v) => v + 1);
        }
      });
    }
    return rowResizeObserverRef.current;
  }, [setCachedHeight]);

  useEffect(() => {
    return () => {
      rowResizeObserverRef.current?.disconnect();
      rowResizeObserverRef.current = null;
      rowElementByKeyRef.current.clear();
    };
  }, []);

  const measureElement = useCallback(
    (index: number, el: HTMLElement | null) => {
      const key = getItemKeyRef.current ? getItemKeyRef.current(index) : index;
      const obs = ensureRowResizeObserver();
      if (!el) {
        const prevEl = rowElementByKeyRef.current.get(key);
        if (prevEl) {
          obs?.unobserve(prevEl);
          rowElementByKeyRef.current.delete(key);
        }
        return;
      }
      const prevEl = rowElementByKeyRef.current.get(key);
      if (prevEl && prevEl !== el) {
        obs?.unobserve(prevEl);
      }
      rowKeyByElementRef.current.set(el, key);
      rowElementByKeyRef.current.set(key, el);
      obs?.observe(el);

      const height = el.getBoundingClientRect().height || el.offsetHeight;
      if (!Number.isFinite(height) || height <= 0) return;
      if (setCachedHeight(key, height)) {
        setMeasureVersion((v) => v + 1);
      }
    },
    [ensureRowResizeObserver, setCachedHeight],
  );

  return {
    virtualItems,
    totalSize,
    range,
    scrollToIndex,
    measureElement,
    scrollElementRef,
  };
}
