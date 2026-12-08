export const MAP_RESIZE_SETTLE_EVENT = "eostage:map-resize-settle";
export const DEFERRED_MAP_RESIZE_MS = 150;

export type DeferredMapResizeScheduler = {
  request: () => void;
  flush: () => void;
  setSuspended: (suspended: boolean) => void;
  cancel: () => void;
};

/** Coalesces container resize notifications into one framebuffer resize. */
export function createDeferredMapResizeScheduler(
  onResize: () => void,
  options: {
    debounceMs?: number;
    setTimeout?: (callback: () => void, delay: number) => unknown;
    clearTimeout?: (handle: unknown) => void;
  } = {},
): DeferredMapResizeScheduler {
  const debounceMs = options.debounceMs ?? DEFERRED_MAP_RESIZE_MS;
  const setTimer = options.setTimeout ?? ((callback: () => void, delay: number) => globalThis.setTimeout(callback, delay));
  const clearTimer = options.clearTimeout ?? ((handle: unknown) => globalThis.clearTimeout(handle as ReturnType<typeof setTimeout>));
  let timer: unknown = null;
  let pending = false;
  let suspended = false;

  const clear = () => {
    if (timer !== null) clearTimer(timer);
    timer = null;
  };
  const flush = () => {
    if (!pending || suspended) return;
    clear();
    pending = false;
    onResize();
  };

  return {
    request() {
      pending = true;
      if (suspended) return;
      clear();
      timer = setTimer(flush, debounceMs);
    },
    flush,
    setSuspended(next) {
      if (suspended === next) return;
      suspended = next;
      if (suspended) {
        if (timer !== null) {
          clear();
          pending = true;
        }
        return;
      }
      if (pending) flush();
    },
    cancel() {
      pending = false;
      clear();
    },
  };
}

export function notifyMapResizeSettled(): void {
  if (typeof window !== "undefined") {
    window.dispatchEvent(new Event(MAP_RESIZE_SETTLE_EVENT));
  }
}

export function notifyMapResizeSettledNextFrame(): void {
  if (typeof window === "undefined") return;
  if (typeof window.requestAnimationFrame === "function") {
    window.requestAnimationFrame(() => notifyMapResizeSettled());
    return;
  }
  window.setTimeout(() => notifyMapResizeSettled(), 0);
}
