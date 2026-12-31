/**
 * EOStage v0.2.0 — React `useSyncExternalStore` bindings for `unifiedMapLayerStore`.
 *
 * This is the ONLY module in Slice 1 that imports React (`useSyncExternalStore`).
 * All derived selectors are memoized per workspace snapshot identity via `WeakMap`
 * so `useSyncExternalStore` always receives referentially stable snapshots.
 */

import { useSyncExternalStore } from "react";
import {
  unifiedMapLayerStore,
  type UnifiedMapLayerStore,
} from "./unifiedMapLayerStore.ts";
import {
  groupLayersForPanel,
  type UnifiedLayerGroupSection,
} from "./unifiedZOrder.ts";
import { stripLegacyGeePrefix } from "./migration.ts";
import type {
  MapWorkspaceId,
  SwipeState,
  UnifiedMapLayer,
  UnifiedMapLayerStoreSnapshot,
  UnifiedWorkspaceSnapshot,
} from "./unifiedTypes.ts";

const orderedLayersCache = new WeakMap<UnifiedWorkspaceSnapshot, UnifiedMapLayer[]>();
const groupedNonEmptyCache = new WeakMap<UnifiedWorkspaceSnapshot, UnifiedLayerGroupSection[]>();
const groupedAllCache = new WeakMap<UnifiedWorkspaceSnapshot, UnifiedLayerGroupSection[]>();

function getCachedOrderedLayers(ws: UnifiedWorkspaceSnapshot): UnifiedMapLayer[] {
  let cached = orderedLayersCache.get(ws);
  if (!cached) {
    cached = [];
    for (const id of ws.orderedLayerIds) {
      const layer = ws.layersById[id];
      if (layer) cached.push(layer);
    }
    orderedLayersCache.set(ws, cached);
  }
  return cached;
}

function getCachedGroupedLayers(
  ws: UnifiedWorkspaceSnapshot,
  includeEmpty: boolean,
): UnifiedLayerGroupSection[] {
  const cache = includeEmpty ? groupedAllCache : groupedNonEmptyCache;
  let cached = cache.get(ws);
  if (!cached) {
    cached = groupLayersForPanel(ws, { includeEmpty });
    cache.set(ws, cached);
  }
  return cached;
}

/** Subscribes to the full `unifiedMapLayerStore` snapshot. */
export function useUnifiedMapLayerStoreSnapshot(
  store: UnifiedMapLayerStore = unifiedMapLayerStore,
): UnifiedMapLayerStoreSnapshot {
  return useSyncExternalStore(
    store.subscribe,
    store.getSnapshot,
    store.getSnapshot,
  );
}

/** Subscribes to an isolated workspace bucket (`manual`, `agent:draft`, `agent:<id>`, `insar:<id>`). */
export function useUnifiedMapLayerWorkspace(
  workspaceId: MapWorkspaceId = "manual",
  store: UnifiedMapLayerStore = unifiedMapLayerStore,
): UnifiedWorkspaceSnapshot {
  const getWs = () => store.getWorkspaceSnapshot(workspaceId);
  return useSyncExternalStore(store.subscribe, getWs, getWs);
}

/** Subscribes to top-to-bottom ordered layers for `workspaceId`. */
export function useUnifiedMapLayers(
  workspaceId: MapWorkspaceId = "manual",
  store: UnifiedMapLayerStore = unifiedMapLayerStore,
): UnifiedMapLayer[] {
  const getLayers = () => getCachedOrderedLayers(store.getWorkspaceSnapshot(workspaceId));
  return useSyncExternalStore(store.subscribe, getLayers, getLayers);
}

/** Subscribes to the 6-group panel hierarchy for `workspaceId`. */
export function useUnifiedMapLayerGroups(
  workspaceId: MapWorkspaceId = "manual",
  options?: { includeEmpty?: boolean; store?: UnifiedMapLayerStore },
): UnifiedLayerGroupSection[] {
  const store = options?.store ?? unifiedMapLayerStore;
  const includeEmpty = options?.includeEmpty ?? false;
  const getGroups = () =>
    getCachedGroupedLayers(store.getWorkspaceSnapshot(workspaceId), includeEmpty);
  return useSyncExternalStore(store.subscribe, getGroups, getGroups);
}

/** Subscribes to the SSOT swipe compare state for `workspaceId`. */
export function useUnifiedMapLayerSwipe(
  workspaceId: MapWorkspaceId = "manual",
  store: UnifiedMapLayerStore = unifiedMapLayerStore,
): SwipeState {
  const getSwipe = () => store.getWorkspaceSnapshot(workspaceId).swipe;
  return useSyncExternalStore(store.subscribe, getSwipe, getSwipe);
}

/** Subscribes to a single layer record by ID within `workspaceId`. */
export function useUnifiedMapLayer(
  workspaceId: MapWorkspaceId,
  layerId: string | null | undefined,
  store: UnifiedMapLayerStore = unifiedMapLayerStore,
): UnifiedMapLayer | null {
  const normalizedId = layerId ? stripLegacyGeePrefix(layerId) : null;
  const getLayer = () =>
    normalizedId ? (store.getWorkspaceSnapshot(workspaceId).layersById[normalizedId] ?? null) : null;
  return useSyncExternalStore(store.subscribe, getLayer, getLayer);
}
