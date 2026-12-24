import { useSyncExternalStore } from "react";

type Listener = () => void;

const listeners = new Set<Listener>();
let timerId: ReturnType<typeof setInterval> | null = null;
let currentNowMs = Date.now();

function startTickerIfNeeded(): void {
  if (timerId !== null || listeners.size === 0) return;
  currentNowMs = Date.now();
  timerId = setInterval(() => {
    currentNowMs = Date.now();
    for (const listener of listeners) {
      listener();
    }
  }, 1_000);
}

function stopTickerIfIdle(): void {
  if (timerId === null || listeners.size > 0) return;
  clearInterval(timerId);
  timerId = null;
}

/**
 * Subscribe to the shared 1-second clock ticker.
 * The underlying `setInterval` starts lazily on the first subscriber and is
 * cleared immediately when the last subscriber unsubscribes.
 */
export function subscribeSecondTicker(listener: Listener): () => void {
  listeners.add(listener);
  startTickerIfNeeded();
  return () => {
    listeners.delete(listener);
    stopTickerIfIdle();
  };
}

function subscribeNoop(): () => void {
  return () => {};
}

function getSnapshot(): number {
  return currentNowMs;
}

/**
 * React hook returning a 1-second-resolution timestamp while `enabled` is true.
 * When `enabled` is false, zero timers or subscriptions are held and a stable
 * snapshot is returned so `useSyncExternalStore` never triggers spurious re-renders.
 */
export function useSharedSecondNow(enabled: boolean): number {
  return useSyncExternalStore(
    enabled ? subscribeSecondTicker : subscribeNoop,
    getSnapshot,
    getSnapshot,
  );
}

/** Diagnostic helper for unit/interaction tests: returns 0 or 1 active intervals. */
export function getActiveSecondTickerCount(): number {
  return timerId === null ? 0 : 1;
}

/** Diagnostic helper for unit/interaction tests: returns active subscriber count. */
export function getActiveSecondTickerSubscriberCount(): number {
  return listeners.size;
}
