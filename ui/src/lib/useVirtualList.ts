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
  estimateSize: (index: number) => number;
  overscan?: number;
  gap?: number;
  fallbackViewportHeight?: number;
  getItemKey?: (index: number) => string | number;
}

export interface VirtualListResult {
  virtualItems: VirtualListItem[];
  totalSize: number;
  range: VirtualRange;
  scrollToIndex: (index: number, options?: ScrollToIndexOptions) => void;
  measureElement: (index: number, el: HTMLElement | null) => void;
}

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
    estimateSize,
    overscan = 6,
    gap = 0,
    fallbackViewportHeight = 600,
    getItemKey,
  } = options;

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

  // Bind scroll listener + ResizeObserver to the scroll element.
  useEffect(() => {
    const el = getScrollElementRef.current();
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
  }, [count > 0, fallbackViewportHeight]);

  // Build prefix-sum offsets table.
  const offsets = useMemo(() => {
    void measureVersion;
    const measured = measuredHeightsRef.current;
    return buildVirtualOffsets(
      count,
      (index) => {
        const key = getItemKeyRef.current ? getItemKeyRef.current(index) : index;
        const cached = measured.get(key);
        if (typeof cached === "number" && cached > 0) return cached;
        return estimateSizeRef.current(index);
      },
      gap,
    );
  }, [count, gap, measureVersion, estimateSize]);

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
      const key = getItemKeyRef.current ? getItemKeyRef.current(i) : i;
      items.push({ index: i, key, start, size, end });
    }
    return items;
  }, [count, range.startIndex, range.endIndex, offsets, gap]);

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
      const el = getScrollElementRef.current();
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

  const measureElement = useCallback((index: number, el: HTMLElement | null) => {
    if (!el) return;
    const height = el.getBoundingClientRect().height || el.offsetHeight;
    if (!Number.isFinite(height) || height <= 0) return;
    const key = getItemKeyRef.current ? getItemKeyRef.current(index) : index;
    const prev = measuredHeightsRef.current.get(key);
    if (prev === undefined || Math.abs(prev - height) >= 1) {
      measuredHeightsRef.current.set(key, height);
      setMeasureVersion((v) => v + 1);
    }
  }, []);

  return {
    virtualItems,
    totalSize,
    range,
    scrollToIndex,
    measureElement,
  };
}
