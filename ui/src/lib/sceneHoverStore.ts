import { useCallback, useSyncExternalStore } from "react";

export interface SceneHoverStore {
  getSnapshot: () => string | null;
  setHoveredSceneId: (sceneId: string | null) => void;
  subscribe: (listener: () => void) => () => void;
  getSubscriberCount: () => number;
}

/**
 * Lightweight external store for high-frequency scene hover state.
 * Keeps pointer-move hover transitions out of top-level React `useState`
 * so hovering across 1,500+ scenes never re-renders the whole workbench tree.
 */
export function createSceneHoverStore(initialSceneId: string | null = null): SceneHoverStore {
  let current: string | null = initialSceneId;
  const listeners = new Set<() => void>();

  return {
    getSnapshot: () => current,
    setHoveredSceneId: (next: string | null) => {
      const normalized = next || null;
      if (normalized === current) return;
      current = normalized;
      for (const listener of listeners) {
        listener();
      }
    },
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    getSubscriberCount: () => listeners.size,
  };
}

function subscribeNoop(): () => void {
  return () => {};
}

function getNullSnapshot(): null {
  return null;
}

export function useSceneHoverId(store: SceneHoverStore | null | undefined): string | null {
  return useSyncExternalStore(
    store ? store.subscribe : subscribeNoop,
    store ? store.getSnapshot : getNullSnapshot,
    getNullSnapshot,
  );
}

/**
 * Subscribes a single row to only its own boolean hover state.
 * Because `useSyncExternalStore` compares snapshots with `Object.is`,
 * only the 1-2 rows whose boolean value flips re-render on hover changes.
 */
export function useIsSceneHovered(
  store: SceneHoverStore | null | undefined,
  sceneId: string,
): boolean {
  const getRowSnapshot = useCallback(
    () => (store ? store.getSnapshot() === sceneId : false),
    [store, sceneId],
  );
  return useSyncExternalStore(
    store ? store.subscribe : subscribeNoop,
    getRowSnapshot,
    () => false,
  );
}
