import { useEffect, useRef } from "react";
import {
  createDeferredMapResizeScheduler,
  MAP_RESIZE_SETTLE_EVENT,
  type DeferredMapResizeScheduler,
} from "@/lib/deferredMapResize";

export function useDeferredMapResize(
  map: unknown,
  onResize: () => void,
  suspended = false,
): void {
  const schedulerRef = useRef<DeferredMapResizeScheduler | null>(null);
  const suspendedRef = useRef(suspended);
  suspendedRef.current = suspended;

  useEffect(() => {
    if (!map || typeof ResizeObserver === "undefined") return;
    const container =
      typeof (map as { getContainer?: unknown }).getContainer === "function"
        ? (map as { getContainer: () => HTMLElement }).getContainer()
        : null;
    const scheduler = createDeferredMapResizeScheduler(onResize);
    scheduler.setSuspended(suspendedRef.current);
    schedulerRef.current = scheduler;
    const observer = new ResizeObserver(() => scheduler.request());
    if (container) observer.observe(container);
    window.addEventListener("resize", scheduler.request);
    window.addEventListener(MAP_RESIZE_SETTLE_EVENT, scheduler.flush);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", scheduler.request);
      window.removeEventListener(MAP_RESIZE_SETTLE_EVENT, scheduler.flush);
      scheduler.cancel();
      schedulerRef.current = null;
    };
  }, [map, onResize]);

  useEffect(() => {
    schedulerRef.current?.setSuspended(suspended);
  }, [suspended]);
}
