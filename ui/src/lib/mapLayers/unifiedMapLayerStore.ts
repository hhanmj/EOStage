/**
 * EOStage v0.2.0 — `unifiedMapLayerStore` Single Source of Truth (SSOT) Engine.
 *
 * Pure framework-agnostic store (zero React, DOM, or MapLibre imports) managing
 * all 8 `LayerOrigin` types across isolated workspaces (`manual`, `agent:draft`,
 * `agent:<sessionId>`, `insar:<projectId>`), deterministic 9-anchor Z-order,
 * cross-origin swipe compare, viewport focus commands, atomic workspace lifecycle
 * operations, and debounced v2 per-workspace persistence.
 */

import {
  type BboxTuple,
  type LayerBlendMode,
  type LayerColormapPatch,
  type LayerGroupId,
  type LayerMetaPatch,
  type LayerOrigin,
  type LayerStyleSpec,
  type MapWorkspaceId,
  type SwipeState,
  type UnifiedMapLayer,
  type UnifiedMapLayerInput,
  type UnifiedMapLayerStoreSnapshot,
  type UnifiedWorkspaceSnapshot,
} from "./unifiedTypes.ts";
import {
  buildRenderPlanBottomUp,
  computeMovedByDeltaIds,
  computeReorderedIds,
  enforceSystemSlotConstraints,
  groupLayersForPanel,
  isDefaultSwipeEligible,
  isLayerEffectivelyVisible,
  sortOrderedLayerIdsByStrata,
  type RenderPlanEntry,
  type UnifiedLayerGroupSection,
} from "./unifiedZOrder.ts";
import {
  UNIFIED_MAP_LAYERS_STORAGE_KEY,
  createDebouncedPersistenceController,
  createDefaultGroupCollapsed,
  createDefaultGroupVisibility,
  createDefaultSwipeState,
  getDefaultBrowserStorage,
  isEphemeralUnifiedLayer,
  normalizeUnifiedWorkspaceId,
  type DebouncedPersistenceController,
  type StorageAdapter,
} from "./unifiedPersistence.ts";
import {
  migrateLegacyStorage,
  migrateLegacyWorkspaceState,
  stripLegacyGeePrefix,
  type LegacyWorkspaceMigrationInput,
} from "./migration.ts";

export { normalizeUnifiedWorkspaceId };

export type StoreListener = () => void;

export interface UpsertLayerOptions {
  autoZoom?: boolean;
  placeOnTop?: boolean;
  preserveExistingStyle?: boolean;
  zoomNonce?: number;
}

export interface CopyWorkspaceOptions {
  clearTurnSeq?: boolean;
  autoZoom?: boolean;
}

export interface CreateUnifiedMapLayerStoreOptions {
  storage?: StorageAdapter | null;
  storageKey?: string;
  debounceMs?: number;
  maxStorageBytes?: number;
  autoHydrate?: boolean;
  /** When true, ignore persistence writes/flushes until `hydrateFromStorage()` runs. */
  deferPersistenceUntilHydrated?: boolean;
}

const EMPTY_WORKSPACE_CACHE_MAX_SIZE = 64;

function clamp(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min;
  return Math.max(min, Math.min(max, value));
}

function isValidBbox(bbox: BboxTuple | null | undefined): bbox is BboxTuple {
  return (
    Array.isArray(bbox) &&
    bbox.length === 4 &&
    bbox.every((n) => typeof n === "number" && Number.isFinite(n)) &&
    bbox[2] >= bbox[0] &&
    bbox[3] >= bbox[1]
  );
}

function computeUnionBbox(layers: readonly UnifiedMapLayer[]): BboxTuple | null {
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;
  let found = false;
  for (const layer of layers) {
    if (!isValidBbox(layer.bbox)) continue;
    west = Math.min(west, layer.bbox[0]);
    south = Math.min(south, layer.bbox[1]);
    east = Math.max(east, layer.bbox[2]);
    north = Math.max(north, layer.bbox[3]);
    found = true;
  }
  return found ? [west, south, east, north] : null;
}

function deepClone<T>(value: T): T {
  if (value === null || value === undefined || typeof value !== "object") {
    return value;
  }
  if (typeof structuredClone === "function") {
    try {
      return structuredClone(value);
    } catch {
      // Fallback to JSON clone if a non-cloneable property appears.
    }
  }
  try {
    return JSON.parse(JSON.stringify(value)) as T;
  } catch {
    return value;
  }
}

export function createEmptyWorkspaceSnapshot(
  workspaceId: MapWorkspaceId,
): UnifiedWorkspaceSnapshot {
  return {
    workspaceId,
    orderedLayerIds: [],
    layersById: {},
    groupVisible: createDefaultGroupVisibility(),
    groupCollapsed: createDefaultGroupCollapsed(),
    swipe: createDefaultSwipeState(),
    inspectedLayerId: null,
    probeLayerId: null,
    viewportCommand: null,
    revision: 0,
  };
}

function freezeWorkspaceSnapshot(ws: UnifiedWorkspaceSnapshot): UnifiedWorkspaceSnapshot {
  Object.freeze(ws.orderedLayerIds);
  Object.freeze(ws.layersById);
  Object.freeze(ws.groupVisible);
  Object.freeze(ws.groupCollapsed);
  Object.freeze(ws.swipe);
  return Object.freeze(ws);
}

function sanitizeWorkspaceRefs(
  workspace: UnifiedWorkspaceSnapshot,
): UnifiedWorkspaceSnapshot {
  const hasLayer = (id: string | null): boolean => Boolean(id && workspace.layersById[id]);
  const isSwipeEligibleLayer = (id: string | null): boolean =>
    Boolean(id && workspace.layersById[id]?.swipeEligible);

  let swipe = workspace.swipe;
  const nextLeft = isSwipeEligibleLayer(swipe.leftLayerId) ? swipe.leftLayerId : null;
  const nextRight = isSwipeEligibleLayer(swipe.rightLayerId) ? swipe.rightLayerId : null;
  const nextActive = Boolean(swipe.active && nextLeft && nextRight && nextLeft !== nextRight);

  if (
    nextLeft !== swipe.leftLayerId ||
    nextRight !== swipe.rightLayerId ||
    nextActive !== swipe.active
  ) {
    swipe = {
      ...swipe,
      active: nextActive,
      leftLayerId: nextLeft,
      rightLayerId: nextRight,
    };
  }

  const inspectedLayerId = hasLayer(workspace.inspectedLayerId)
    ? workspace.inspectedLayerId
    : null;
  const probeLayerId = hasLayer(workspace.probeLayerId) ? workspace.probeLayerId : null;

  if (
    swipe === workspace.swipe &&
    inspectedLayerId === workspace.inspectedLayerId &&
    probeLayerId === workspace.probeLayerId
  ) {
    return workspace;
  }

  return {
    ...workspace,
    swipe,
    inspectedLayerId,
    probeLayerId,
  };
}

export interface UnifiedMapLayerStore {
  subscribe(listener: StoreListener): () => void;
  getSnapshot(): UnifiedMapLayerStoreSnapshot;
  getWorkspaceSnapshot(workspaceId?: MapWorkspaceId): UnifiedWorkspaceSnapshot;

  // CRUD
  upsertLayer(
    workspaceId: MapWorkspaceId,
    input: UnifiedMapLayerInput,
    options?: UpsertLayerOptions,
  ): UnifiedMapLayer;
  updateLayerStyle(
    workspaceId: MapWorkspaceId,
    layerId: string,
    patch: Partial<LayerStyleSpec>,
  ): boolean;
  updateLayerMeta(
    workspaceId: MapWorkspaceId,
    layerId: string,
    patch: LayerMetaPatch,
  ): boolean;
  removeLayer(workspaceId: MapWorkspaceId, layerId: string): boolean;
  clearUnpinnedLayers(workspaceId: MapWorkspaceId): string[];

  // Visibility, opacity & groups
  setLayerVisibility(workspaceId: MapWorkspaceId, layerId: string, visible: boolean): boolean;
  setLayerOpacity(workspaceId: MapWorkspaceId, layerId: string, opacity: number): boolean;
  setGroupVisibility(workspaceId: MapWorkspaceId, groupId: LayerGroupId, visible: boolean): boolean;
  toggleGroupCollapsed(workspaceId: MapWorkspaceId, groupId: LayerGroupId): boolean;
  setGroupCollapsed(workspaceId: MapWorkspaceId, groupId: LayerGroupId, collapsed: boolean): boolean;

  // Blend, colormap & InSAR reference point
  setLayerBlendMode(
    workspaceId: MapWorkspaceId,
    layerId: string,
    blendMode: LayerBlendMode,
  ): boolean;
  setLayerColormap(
    workspaceId: MapWorkspaceId,
    layerId: string,
    patch: LayerColormapPatch,
  ): boolean;
  setLayerReferencePoint(
    workspaceId: MapWorkspaceId,
    layerId: string,
    latLon: [number, number] | undefined,
  ): boolean;

  // Reorder (drag-and-drop + up/down)
  reorderLayer(workspaceId: MapWorkspaceId, layerId: string, targetIndex: number): boolean;
  moveLayerByDelta(workspaceId: MapWorkspaceId, layerId: string, delta: -1 | 1): boolean;

  // Swipe compare (single SSOT)
  setSwipeState(workspaceId: MapWorkspaceId, patch: Partial<SwipeState>): boolean;
  clearSwipe(workspaceId: MapWorkspaceId): boolean;

  // Inspector & pixel probe
  setInspectedLayer(workspaceId: MapWorkspaceId, layerId: string | null): boolean;
  setProbeLayer(workspaceId: MapWorkspaceId, layerId: string | null): boolean;

  // Viewport commands
  requestZoomToLayer(workspaceId: MapWorkspaceId, layerId: string): boolean;
  requestZoomToBbox(
    workspaceId: MapWorkspaceId,
    bbox: BboxTuple,
    layerId?: string | null,
    nonce?: number,
  ): boolean;
  clearViewportCommand(workspaceId: MapWorkspaceId): boolean;

  // Workspace lifecycle
  resetWorkspace(workspaceId: MapWorkspaceId): boolean;
  migrateWorkspace(fromWorkspaceId: MapWorkspaceId, toWorkspaceId: MapWorkspaceId): boolean;
  copyWorkspaceTo(
    fromWorkspaceId: MapWorkspaceId,
    toWorkspaceId: MapWorkspaceId,
    options?: CopyWorkspaceOptions,
  ): number;
  truncateWorkspaceFromSeq(workspaceId: MapWorkspaceId, beforeSeq: number): string[];

  // Persistence & legacy migration
  hydrateFromStorage(): boolean;
  hydrateFromLegacy(
    workspaceId: MapWorkspaceId,
    legacyInput: LegacyWorkspaceMigrationInput,
  ): UnifiedWorkspaceSnapshot;
  flushPersistence(): boolean;
  dispose(): void;
  resetForTest(): void;
}

export function createUnifiedMapLayerStore(
  options?: CreateUnifiedMapLayerStoreOptions,
): UnifiedMapLayerStore {
  const listeners = new Set<StoreListener>();
  const emptyWorkspaceCache = new Map<string, UnifiedWorkspaceSnapshot>();
  let focusSequence = 1;

  const resolvedStorage =
    options?.storage !== undefined ? options.storage : getDefaultBrowserStorage();
  const storageKey = options?.storageKey ?? UNIFIED_MAP_LAYERS_STORAGE_KEY;
  const persistence: DebouncedPersistenceController = createDebouncedPersistenceController({
    storage: resolvedStorage,
    storageKey,
    debounceMs: options?.debounceMs,
    maxBytes: options?.maxStorageBytes,
  });

  let state: UnifiedMapLayerStoreSnapshot = {
    schemaVersion: 2,
    version: 0,
    workspaces: {
      manual: createEmptyWorkspaceSnapshot("manual"),
      "agent:draft": createEmptyWorkspaceSnapshot("agent:draft"),
    },
  };

  let hydrated = Boolean(options?.autoHydrate) || !options?.deferPersistenceUntilHydrated;

  const notify = (shouldPersist = true): void => {
    if (shouldPersist && hydrated) {
      persistence.scheduleSave(state);
    }
    for (const listener of listeners) {
      try {
        listener();
      } catch {
        // Listener errors must never break store state propagation.
      }
    }
  };

  const commitWorkspace = (
    workspaceId: MapWorkspaceId,
    updater: (current: UnifiedWorkspaceSnapshot) => UnifiedWorkspaceSnapshot | null,
    shouldPersist = true,
  ): UnifiedWorkspaceSnapshot => {
    const key = normalizeUnifiedWorkspaceId(workspaceId);
    const current = state.workspaces[key] ?? createEmptyWorkspaceSnapshot(key);
    const nextRaw = updater(current);
    if (!nextRaw || nextRaw === current) {
      return current;
    }
    const sanitized = sanitizeWorkspaceRefs(nextRaw);
    const stamped: UnifiedWorkspaceSnapshot = {
      ...sanitized,
      revision: current.revision + 1,
    };
    emptyWorkspaceCache.delete(key);
    state = {
      schemaVersion: 2,
      version: state.version + 1,
      workspaces: {
        ...state.workspaces,
        [key]: stamped,
      },
    };
    notify(shouldPersist);
    return stamped;
  };

  const hydrateFromStorage = (): boolean => {
    // Cancel any pending debounced save before applying freshly hydrated disk state.
    persistence.dispose();
    hydrated = true;
    const loaded =
      persistence.load() ??
      (resolvedStorage ? migrateLegacyStorage(resolvedStorage, undefined, storageKey) : null);
    if (!loaded) return false;
    for (const wsKey of Object.keys(loaded.workspaces)) {
      emptyWorkspaceCache.delete(wsKey);
    }
    state = {
      schemaVersion: 2,
      version: state.version + 1,
      workspaces: {
        manual: createEmptyWorkspaceSnapshot("manual"),
        "agent:draft": createEmptyWorkspaceSnapshot("agent:draft"),
        ...loaded.workspaces,
      },
    };
    notify(false);
    return true;
  };

  if (options?.autoHydrate) {
    hydrateFromStorage();
  }

  return {
    subscribe(listener: StoreListener): () => void {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },

    getSnapshot(): UnifiedMapLayerStoreSnapshot {
      return state;
    },

    getWorkspaceSnapshot(workspaceId: MapWorkspaceId = "manual"): UnifiedWorkspaceSnapshot {
      const key = normalizeUnifiedWorkspaceId(workspaceId);
      const existing = state.workspaces[key];
      if (existing) return existing;
      let cachedEmpty = emptyWorkspaceCache.get(key);
      if (!cachedEmpty) {
        if (emptyWorkspaceCache.size >= EMPTY_WORKSPACE_CACHE_MAX_SIZE) {
          const oldestKey = emptyWorkspaceCache.keys().next().value;
          if (oldestKey !== undefined) {
            emptyWorkspaceCache.delete(oldestKey);
          }
        }
        cachedEmpty = freezeWorkspaceSnapshot(createEmptyWorkspaceSnapshot(key));
        emptyWorkspaceCache.set(key, cachedEmpty);
      }
      return cachedEmpty;
    },

    upsertLayer(
      workspaceId: MapWorkspaceId,
      input: UnifiedMapLayerInput,
      upsertOptions?: UpsertLayerOptions,
    ): UnifiedMapLayer {
      const key = normalizeUnifiedWorkspaceId(workspaceId);
      const id = stripLegacyGeePrefix(input.id);
      const placeOnTop = upsertOptions?.placeOnTop ?? true;
      const autoZoom = upsertOptions?.autoZoom ?? false;
      const preserveExistingStyle = upsertOptions?.preserveExistingStyle ?? false;
      const now = Date.now();
      let stored!: UnifiedMapLayer;

      commitWorkspace(key, (current) => {
        const existing = current.layersById[id];
        // Enforce invariant: layer.renderKind === layer.payload.renderKind
        const renderKind = input.payload.renderKind;
        const isPlaceLabels =
          input.payload.renderKind === "xyz_tile" ? Boolean(input.payload.isPlaceLabels) : false;
        const { groupId, zSlot } = enforceSystemSlotConstraints(
          input.origin,
          renderKind,
          input.groupId,
          input.zSlot,
          { isPlaceLabels },
        );
        const isSystemLocked =
          input.origin === "aoi_boundary" || input.origin === "xyz_basemap";
        const isAoi = input.origin === "aoi_boundary" || renderKind === "aoi_outline";

        const baseStyle: LayerStyleSpec = {
          visible: true,
          opacity: 1,
          blendMode: "normal",
        };
        const mergedStyle: LayerStyleSpec = preserveExistingStyle && existing
          ? {
              ...baseStyle,
              ...(input.style ?? {}),
              visible: existing.style.visible,
              opacity: existing.style.opacity,
              blendMode: existing.style.blendMode,
            }
          : {
              ...baseStyle,
              ...(existing?.style ?? {}),
              ...(input.style ?? {}),
            };
        mergedStyle.opacity = clamp(mergedStyle.opacity, 0, 1);
        mergedStyle.blendMode = mergedStyle.blendMode === "multiply" ? "multiply" : "normal";
        if (isAoi) {
          mergedStyle.fillOpacity = 0;
        }

        const bbox = isValidBbox(input.bbox)
          ? ([...input.bbox] as BboxTuple)
          : existing?.bbox
            ? ([...existing.bbox] as BboxTuple)
            : undefined;

        const record: UnifiedMapLayer = {
          id,
          workspaceId: key,
          origin: input.origin,
          renderKind,
          groupId,
          zSlot,
          title: input.title.trim() || id,
          ...(input.subtitle !== undefined
            ? { subtitle: input.subtitle }
            : existing?.subtitle !== undefined
              ? { subtitle: existing.subtitle }
              : {}),
          pinned:
            preserveExistingStyle && existing
              ? existing.pinned
              : (input.pinned ?? existing?.pinned ?? false),
          removable: input.removable ?? existing?.removable ?? !isSystemLocked,
          reorderable: input.reorderable ?? existing?.reorderable ?? !isSystemLocked,
          swipeEligible:
            input.swipeEligible ??
            (existing &&
            input.origin === existing.origin &&
            renderKind === existing.renderKind
              ? existing.swipeEligible
              : isDefaultSwipeEligible(input.origin, renderKind)),
          hydrationStatus: input.hydrationStatus ?? "ready",
          ...(input.errorMessage !== undefined ? { errorMessage: input.errorMessage } : {}),
          ...(bbox ? { bbox } : {}),
          style: mergedStyle,
          provenance: {
            ...(existing?.provenance ?? {}),
            ...(input.provenance ?? {}),
          },
          payload: deepClone(input.payload),
          ...(input.metadata !== undefined
            ? { metadata: deepClone(input.metadata) }
            : existing?.metadata !== undefined
              ? { metadata: existing.metadata }
              : {}),
          createdAt: input.createdAt ?? existing?.createdAt ?? now,
          updatedAt: input.updatedAt ?? now,
        };

        const nextLayersById = {
          ...current.layersById,
          [id]: record,
        };

        const rawOrder = existing
          ? placeOnTop
            ? [id, ...current.orderedLayerIds.filter((existingId) => existingId !== id)]
            : [...current.orderedLayerIds]
          : [id, ...current.orderedLayerIds];

        const nextOrder = sortOrderedLayerIdsByStrata(rawOrder, nextLayersById);
        stored = record;

        const nextViewportCommand =
          autoZoom && isValidBbox(record.bbox)
            ? {
                nonce: upsertOptions?.zoomNonce ?? focusSequence++,
                bbox: [...record.bbox] as BboxTuple,
                layerId: id,
              }
            : current.viewportCommand;

        return {
          ...current,
          orderedLayerIds: nextOrder,
          layersById: nextLayersById,
          viewportCommand: nextViewportCommand,
        };
      });

      return stored;
    },

    updateLayerStyle(
      workspaceId: MapWorkspaceId,
      layerId: string,
      patch: Partial<LayerStyleSpec>,
    ): boolean {
      const id = stripLegacyGeePrefix(layerId);
      let updated = false;
      commitWorkspace(workspaceId, (current) => {
        const existing = current.layersById[id];
        if (!existing) return null;
        updated = true;
        const isAoi = existing.origin === "aoi_boundary" || existing.renderKind === "aoi_outline";
        const nextStyle: LayerStyleSpec = {
          ...existing.style,
          ...patch,
          opacity:
            patch.opacity !== undefined
              ? clamp(patch.opacity, 0, 1)
              : existing.style.opacity,
          blendMode:
            patch.blendMode !== undefined
              ? patch.blendMode === "multiply"
                ? "multiply"
                : "normal"
              : existing.style.blendMode,
          ...(isAoi ? { fillOpacity: 0 } : {}),
        };
        return {
          ...current,
          layersById: {
            ...current.layersById,
            [id]: {
              ...existing,
              style: nextStyle,
              updatedAt: Date.now(),
            },
          },
        };
      });
      return updated;
    },

    updateLayerMeta(
      workspaceId: MapWorkspaceId,
      layerId: string,
      patch: LayerMetaPatch,
    ): boolean {
      const id = stripLegacyGeePrefix(layerId);
      let updated = false;
      commitWorkspace(workspaceId, (current) => {
        const existing = current.layersById[id];
        if (!existing) return null;
        updated = true;

        const nextPayload = patch.payload ? deepClone(patch.payload) : existing.payload;
        const renderKindChanged = nextPayload.renderKind !== existing.renderKind;
        const isPlaceLabels =
          nextPayload.renderKind === "xyz_tile" ? Boolean(nextPayload.isPlaceLabels) : false;
        const prevIsPlaceLabels =
          existing.payload.renderKind === "xyz_tile" ? Boolean(existing.payload.isPlaceLabels) : false;

        let nextGroupId = existing.groupId;
        let nextZSlot = existing.zSlot;
        let nextSwipeEligible =
          patch.swipeEligible !== undefined ? patch.swipeEligible : existing.swipeEligible;

        if (renderKindChanged || isPlaceLabels !== prevIsPlaceLabels) {
          const resolved = enforceSystemSlotConstraints(
            existing.origin,
            nextPayload.renderKind,
            undefined,
            undefined,
            { isPlaceLabels },
          );
          nextGroupId = resolved.groupId;
          nextZSlot = resolved.zSlot;
          if (renderKindChanged && patch.swipeEligible === undefined) {
            nextSwipeEligible = isDefaultSwipeEligible(existing.origin, nextPayload.renderKind);
          }
        }

        const isAoi =
          existing.origin === "aoi_boundary" || nextPayload.renderKind === "aoi_outline";
        const nextStyle =
          isAoi && existing.style.fillOpacity !== 0
            ? { ...existing.style, fillOpacity: 0 }
            : existing.style;

        const nextLayer: UnifiedMapLayer = {
          ...existing,
          renderKind: nextPayload.renderKind,
          groupId: nextGroupId,
          zSlot: nextZSlot,
          swipeEligible: nextSwipeEligible,
          style: nextStyle,
          ...(patch.title !== undefined ? { title: patch.title } : {}),
          ...(patch.subtitle !== undefined ? { subtitle: patch.subtitle } : {}),
          ...(patch.pinned !== undefined ? { pinned: patch.pinned } : {}),
          ...(patch.removable !== undefined ? { removable: patch.removable } : {}),
          ...(patch.reorderable !== undefined ? { reorderable: patch.reorderable } : {}),
          ...(patch.hydrationStatus !== undefined
            ? { hydrationStatus: patch.hydrationStatus }
            : {}),
          ...(patch.errorMessage !== undefined ? { errorMessage: patch.errorMessage } : {}),
          ...(patch.bbox !== undefined && isValidBbox(patch.bbox)
            ? { bbox: [...patch.bbox] as BboxTuple }
            : {}),
          ...(patch.provenance
            ? { provenance: { ...existing.provenance, ...patch.provenance } }
            : {}),
          payload: nextPayload,
          ...(patch.metadata !== undefined ? { metadata: deepClone(patch.metadata) } : {}),
          updatedAt: Date.now(),
        };

        const nextLayersById = {
          ...current.layersById,
          [id]: nextLayer,
        };
        const nextOrderedLayerIds =
          nextZSlot !== existing.zSlot
            ? sortOrderedLayerIdsByStrata(current.orderedLayerIds, nextLayersById)
            : current.orderedLayerIds;

        return {
          ...current,
          orderedLayerIds: nextOrderedLayerIds,
          layersById: nextLayersById,
        };
      });
      return updated;
    },

    removeLayer(workspaceId: MapWorkspaceId, layerId: string): boolean {
      const id = stripLegacyGeePrefix(layerId);
      let removed = false;
      commitWorkspace(workspaceId, (current) => {
        const existing = current.layersById[id];
        if (!existing || !existing.removable) return null;
        removed = true;
        const nextLayersById = { ...current.layersById };
        delete nextLayersById[id];
        return {
          ...current,
          orderedLayerIds: current.orderedLayerIds.filter((existingId) => existingId !== id),
          layersById: nextLayersById,
        };
      });
      return removed;
    },

    clearUnpinnedLayers(workspaceId: MapWorkspaceId): string[] {
      const removedIds: string[] = [];
      commitWorkspace(workspaceId, (current) => {
        const nextOrder: string[] = [];
        const nextLayersById: Record<string, UnifiedMapLayer> = {};
        for (const id of current.orderedLayerIds) {
          const layer = current.layersById[id];
          if (!layer) continue;
          if (layer.removable && !layer.pinned) {
            removedIds.push(id);
          } else {
            nextOrder.push(id);
            nextLayersById[id] = layer;
          }
        }
        if (removedIds.length === 0) return null;
        return {
          ...current,
          orderedLayerIds: nextOrder,
          layersById: nextLayersById,
        };
      });
      return removedIds;
    },

    setLayerVisibility(workspaceId: MapWorkspaceId, layerId: string, visible: boolean): boolean {
      const id = stripLegacyGeePrefix(layerId);
      let changed = false;
      commitWorkspace(workspaceId, (current) => {
        const existing = current.layersById[id];
        if (!existing || existing.style.visible === visible) return null;
        changed = true;
        return {
          ...current,
          layersById: {
            ...current.layersById,
            [id]: {
              ...existing,
              style: { ...existing.style, visible },
              updatedAt: Date.now(),
            },
          },
        };
      });
      return changed;
    },

    setLayerOpacity(workspaceId: MapWorkspaceId, layerId: string, opacity: number): boolean {
      const id = stripLegacyGeePrefix(layerId);
      const clamped = clamp(opacity, 0, 1);
      let changed = false;
      commitWorkspace(workspaceId, (current) => {
        const existing = current.layersById[id];
        if (!existing || existing.style.opacity === clamped) return null;
        changed = true;
        return {
          ...current,
          layersById: {
            ...current.layersById,
            [id]: {
              ...existing,
              style: { ...existing.style, opacity: clamped },
              updatedAt: Date.now(),
            },
          },
        };
      });
      return changed;
    },

    setGroupVisibility(
      workspaceId: MapWorkspaceId,
      groupId: LayerGroupId,
      visible: boolean,
    ): boolean {
      let changed = false;
      commitWorkspace(workspaceId, (current) => {
        if (current.groupVisible[groupId] === visible) return null;
        changed = true;
        return {
          ...current,
          groupVisible: {
            ...current.groupVisible,
            [groupId]: visible,
          },
        };
      });
      return changed;
    },

    toggleGroupCollapsed(workspaceId: MapWorkspaceId, groupId: LayerGroupId): boolean {
      let nextCollapsed = false;
      commitWorkspace(workspaceId, (current) => {
        nextCollapsed = !current.groupCollapsed[groupId];
        return {
          ...current,
          groupCollapsed: {
            ...current.groupCollapsed,
            [groupId]: nextCollapsed,
          },
        };
      });
      return nextCollapsed;
    },

    setGroupCollapsed(
      workspaceId: MapWorkspaceId,
      groupId: LayerGroupId,
      collapsed: boolean,
    ): boolean {
      let changed = false;
      commitWorkspace(workspaceId, (current) => {
        if (current.groupCollapsed[groupId] === collapsed) return null;
        changed = true;
        return {
          ...current,
          groupCollapsed: {
            ...current.groupCollapsed,
            [groupId]: collapsed,
          },
        };
      });
      return changed;
    },

    setLayerBlendMode(
      workspaceId: MapWorkspaceId,
      layerId: string,
      blendMode: LayerBlendMode,
    ): boolean {
      if (blendMode !== "normal" && blendMode !== "multiply") return false;
      const id = stripLegacyGeePrefix(layerId);
      let changed = false;
      commitWorkspace(workspaceId, (current) => {
        const existing = current.layersById[id];
        if (!existing || existing.style.blendMode === blendMode) return null;
        changed = true;
        return {
          ...current,
          layersById: {
            ...current.layersById,
            [id]: {
              ...existing,
              style: { ...existing.style, blendMode },
              updatedAt: Date.now(),
            },
          },
        };
      });
      return changed;
    },

    setLayerColormap(
      workspaceId: MapWorkspaceId,
      layerId: string,
      patch: LayerColormapPatch,
    ): boolean {
      const id = stripLegacyGeePrefix(layerId);
      let changed = false;
      commitWorkspace(workspaceId, (current) => {
        const existing = current.layersById[id];
        if (!existing) return null;
        changed = true;
        const nextLegend = existing.style.legend
          ? {
              ...existing.style.legend,
              ...(patch.stretchVmin !== undefined ? { min: patch.stretchVmin } : {}),
              ...(patch.stretchVmax !== undefined ? { max: patch.stretchVmax } : {}),
            }
          : existing.style.legend;
        return {
          ...current,
          layersById: {
            ...current.layersById,
            [id]: {
              ...existing,
              style: {
                ...existing.style,
                ...(patch.colormapId !== undefined ? { colormapId: patch.colormapId } : {}),
                ...(patch.stretchMode !== undefined ? { stretchMode: patch.stretchMode } : {}),
                ...(patch.stretchVmin !== undefined ? { stretchVmin: patch.stretchVmin } : {}),
                ...(patch.stretchVmax !== undefined ? { stretchVmax: patch.stretchVmax } : {}),
                ...(patch.nodataValue !== undefined ? { nodataValue: patch.nodataValue } : {}),
                ...(nextLegend ? { legend: nextLegend } : {}),
              },
              updatedAt: Date.now(),
            },
          },
        };
      });
      return changed;
    },

    setLayerReferencePoint(
      workspaceId: MapWorkspaceId,
      layerId: string,
      latLon: [number, number] | undefined,
    ): boolean {
      const id = stripLegacyGeePrefix(layerId);
      if (
        latLon !== undefined &&
        (!Array.isArray(latLon) ||
          latLon.length !== 2 ||
          !Number.isFinite(latLon[0]) ||
          !Number.isFinite(latLon[1]))
      ) {
        return false;
      }
      let changed = false;
      commitWorkspace(workspaceId, (current) => {
        const existing = current.layersById[id];
        if (!existing) return null;
        changed = true;
        const nextStyle: LayerStyleSpec = { ...existing.style };
        if (latLon) {
          nextStyle.referenceLatLon = [latLon[0], latLon[1]];
        } else {
          delete nextStyle.referenceLatLon;
        }
        return {
          ...current,
          layersById: {
            ...current.layersById,
            [id]: {
              ...existing,
              style: nextStyle,
              updatedAt: Date.now(),
            },
          },
        };
      });
      return changed;
    },

    reorderLayer(workspaceId: MapWorkspaceId, layerId: string, targetIndex: number): boolean {
      const id = stripLegacyGeePrefix(layerId);
      let moved = false;
      commitWorkspace(workspaceId, (current) => {
        const nextOrder = computeReorderedIds(
          current.orderedLayerIds,
          current.layersById,
          id,
          targetIndex,
        );
        if (!nextOrder) return null;
        moved = true;
        return {
          ...current,
          orderedLayerIds: nextOrder,
        };
      });
      return moved;
    },

    moveLayerByDelta(workspaceId: MapWorkspaceId, layerId: string, delta: -1 | 1): boolean {
      const id = stripLegacyGeePrefix(layerId);
      let moved = false;
      commitWorkspace(workspaceId, (current) => {
        const nextOrder = computeMovedByDeltaIds(
          current.orderedLayerIds,
          current.layersById,
          id,
          delta,
        );
        if (!nextOrder) return null;
        moved = true;
        return {
          ...current,
          orderedLayerIds: nextOrder,
        };
      });
      return moved;
    },

    setSwipeState(workspaceId: MapWorkspaceId, patch: Partial<SwipeState>): boolean {
      let changed = false;
      commitWorkspace(workspaceId, (current) => {
        const rawLeft =
          patch.leftLayerId !== undefined
            ? patch.leftLayerId
              ? stripLegacyGeePrefix(patch.leftLayerId)
              : null
            : current.swipe.leftLayerId;
        const rawRight =
          patch.rightLayerId !== undefined
            ? patch.rightLayerId
              ? stripLegacyGeePrefix(patch.rightLayerId)
              : null
            : current.swipe.rightLayerId;

        const left =
          rawLeft && current.layersById[rawLeft]?.swipeEligible ? rawLeft : null;
        const right =
          rawRight && current.layersById[rawRight]?.swipeEligible ? rawRight : null;
        const splitRatio =
          patch.splitRatio !== undefined
            ? clamp(patch.splitRatio, 0.02, 0.98)
            : current.swipe.splitRatio;
        const activeRequested = patch.active ?? current.swipe.active;
        const active = Boolean(activeRequested && left && right && left !== right);

        if (
          active === current.swipe.active &&
          left === current.swipe.leftLayerId &&
          right === current.swipe.rightLayerId &&
          splitRatio === current.swipe.splitRatio
        ) {
          return null;
        }
        changed = true;
        return {
          ...current,
          swipe: {
            active,
            leftLayerId: left,
            rightLayerId: right,
            splitRatio,
          },
        };
      });
      return changed;
    },

    clearSwipe(workspaceId: MapWorkspaceId): boolean {
      let changed = false;
      commitWorkspace(workspaceId, (current) => {
        if (
          !current.swipe.active &&
          current.swipe.leftLayerId === null &&
          current.swipe.rightLayerId === null &&
          current.swipe.splitRatio === 0.5
        ) {
          return null;
        }
        changed = true;
        return {
          ...current,
          swipe: createDefaultSwipeState(),
        };
      });
      return changed;
    },

    setInspectedLayer(workspaceId: MapWorkspaceId, layerId: string | null): boolean {
      const normalized = layerId ? stripLegacyGeePrefix(layerId) : null;
      let changed = false;
      commitWorkspace(workspaceId, (current) => {
        const nextId = normalized && current.layersById[normalized] ? normalized : null;
        if (nextId === current.inspectedLayerId) return null;
        changed = true;
        return { ...current, inspectedLayerId: nextId };
      }, false);
      return changed;
    },

    setProbeLayer(workspaceId: MapWorkspaceId, layerId: string | null): boolean {
      const normalized = layerId ? stripLegacyGeePrefix(layerId) : null;
      let changed = false;
      commitWorkspace(workspaceId, (current) => {
        const nextId = normalized && current.layersById[normalized] ? normalized : null;
        if (nextId === current.probeLayerId) return null;
        changed = true;
        return { ...current, probeLayerId: nextId };
      }, false);
      return changed;
    },

    requestZoomToLayer(workspaceId: MapWorkspaceId, layerId: string): boolean {
      const key = normalizeUnifiedWorkspaceId(workspaceId);
      const id = stripLegacyGeePrefix(layerId);
      const current = state.workspaces[key];
      const layer = current?.layersById[id];
      if (!layer || !isValidBbox(layer.bbox)) return false;
      commitWorkspace(
        key,
        (ws) => ({
          ...ws,
          viewportCommand: {
            nonce: focusSequence++,
            bbox: [...layer.bbox!] as BboxTuple,
            layerId: id,
          },
        }),
        false,
      );
      return true;
    },

    requestZoomToBbox(
      workspaceId: MapWorkspaceId,
      bbox: BboxTuple,
      layerId: string | null = null,
      nonce?: number,
    ): boolean {
      if (!isValidBbox(bbox)) return false;
      const normalizedId = layerId ? stripLegacyGeePrefix(layerId) : null;
      commitWorkspace(
        workspaceId,
        (ws) => ({
          ...ws,
          viewportCommand: {
            nonce: nonce ?? focusSequence++,
            bbox: [...bbox] as BboxTuple,
            layerId: normalizedId,
          },
        }),
        false,
      );
      return true;
    },

    clearViewportCommand(workspaceId: MapWorkspaceId): boolean {
      let changed = false;
      commitWorkspace(
        workspaceId,
        (ws) => {
          if (!ws.viewportCommand) return null;
          changed = true;
          return { ...ws, viewportCommand: null };
        },
        false,
      );
      return changed;
    },

    resetWorkspace(workspaceId: MapWorkspaceId): boolean {
      const key = normalizeUnifiedWorkspaceId(workspaceId);
      const existing = state.workspaces[key];
      if (
        !existing ||
        (existing.orderedLayerIds.length === 0 &&
          !existing.swipe.active &&
          existing.inspectedLayerId === null &&
          existing.probeLayerId === null &&
          existing.viewportCommand === null)
      ) {
        return false;
      }
      emptyWorkspaceCache.delete(key);
      state = {
        schemaVersion: 2,
        version: state.version + 1,
        workspaces: {
          ...state.workspaces,
          [key]: {
            ...createEmptyWorkspaceSnapshot(key),
            revision: existing.revision + 1,
          },
        },
      };
      notify(true);
      return true;
    },

    migrateWorkspace(
      fromWorkspaceId: MapWorkspaceId,
      toWorkspaceId: MapWorkspaceId,
    ): boolean {
      const fromKey = normalizeUnifiedWorkspaceId(fromWorkspaceId);
      const toKey = normalizeUnifiedWorkspaceId(toWorkspaceId);
      if (fromKey === toKey) return false;
      const source = state.workspaces[fromKey];
      if (
        !source ||
        (source.orderedLayerIds.length === 0 && !source.swipe.active && !source.viewportCommand)
      ) {
        return false;
      }
      const target = state.workspaces[toKey] ?? createEmptyWorkspaceSnapshot(toKey);
      const mergedLayersById: Record<string, UnifiedMapLayer> = { ...target.layersById };
      const promotedIds: string[] = [];
      for (const id of source.orderedLayerIds) {
        const layer = source.layersById[id];
        if (!layer || isEphemeralUnifiedLayer(layer)) continue;
        mergedLayersById[id] = {
          ...layer,
          workspaceId: toKey,
        };
        promotedIds.push(id);
      }
      if (promotedIds.length === 0 && !source.swipe.active && !source.viewportCommand) {
        return false;
      }
      const promotedSet = new Set(promotedIds);
      const mergedOrder = sortOrderedLayerIdsByStrata(
        [
          ...promotedIds,
          ...target.orderedLayerIds.filter((id) => !promotedSet.has(id)),
        ],
        mergedLayersById,
      );
      const nextTarget = sanitizeWorkspaceRefs({
        workspaceId: toKey,
        orderedLayerIds: mergedOrder,
        layersById: mergedLayersById,
        groupVisible: { ...target.groupVisible, ...source.groupVisible },
        groupCollapsed: { ...target.groupCollapsed, ...source.groupCollapsed },
        swipe: source.swipe.active ? { ...source.swipe } : { ...target.swipe },
        inspectedLayerId: source.inspectedLayerId ?? target.inspectedLayerId,
        probeLayerId: source.probeLayerId ?? target.probeLayerId,
        viewportCommand: source.viewportCommand
          ? { ...source.viewportCommand }
          : target.viewportCommand,
        revision: target.revision + 1,
      });

      emptyWorkspaceCache.delete(fromKey);
      emptyWorkspaceCache.delete(toKey);
      state = {
        schemaVersion: 2,
        version: state.version + 1,
        workspaces: {
          ...state.workspaces,
          [fromKey]: {
            ...createEmptyWorkspaceSnapshot(fromKey),
            revision: source.revision + 1,
          },
          [toKey]: nextTarget,
        },
      };
      notify(true);
      return true;
    },

    copyWorkspaceTo(
      fromWorkspaceId: MapWorkspaceId,
      toWorkspaceId: MapWorkspaceId,
      copyOptions?: CopyWorkspaceOptions,
    ): number {
      const fromKey = normalizeUnifiedWorkspaceId(fromWorkspaceId);
      const toKey = normalizeUnifiedWorkspaceId(toWorkspaceId);
      if (fromKey === toKey) return 0;
      const source = state.workspaces[fromKey];
      if (!source || source.orderedLayerIds.length === 0) return 0;

      const clearTurnSeq = copyOptions?.clearTurnSeq ?? true;
      const autoZoom = copyOptions?.autoZoom ?? true;
      const target = state.workspaces[toKey] ?? createEmptyWorkspaceSnapshot(toKey);
      const nextLayersById: Record<string, UnifiedMapLayer> = { ...target.layersById };
      const clonedLayers: UnifiedMapLayer[] = [];

      for (const id of source.orderedLayerIds) {
        const orig = source.layersById[id];
        if (!orig || isEphemeralUnifiedLayer(orig)) continue;
        const cloned = deepClone(orig);
        cloned.workspaceId = toKey;
        if (clearTurnSeq) {
          delete cloned.provenance.agentTurnSeq;
        }
        nextLayersById[id] = cloned;
        clonedLayers.push(cloned);
      }

      if (clonedLayers.length === 0) return 0;

      const copiedIdSet = new Set(clonedLayers.map((layer) => layer.id));
      const nextOrder = sortOrderedLayerIdsByStrata(
        [
          ...source.orderedLayerIds.filter((id) => copiedIdSet.has(id)),
          ...target.orderedLayerIds.filter((id) => !copiedIdSet.has(id)),
        ],
        nextLayersById,
      );

      const unionBbox = autoZoom ? computeUnionBbox(clonedLayers) : null;
      const nextViewport = unionBbox
        ? {
            nonce: focusSequence++,
            bbox: unionBbox,
            layerId: clonedLayers[0]?.id ?? null,
          }
        : target.viewportCommand;

      const nextSwipe =
        source.swipe.active &&
        source.swipe.leftLayerId &&
        source.swipe.rightLayerId &&
        nextLayersById[source.swipe.leftLayerId]?.swipeEligible &&
        nextLayersById[source.swipe.rightLayerId]?.swipeEligible
          ? { ...source.swipe }
          : target.swipe;

      emptyWorkspaceCache.delete(toKey);
      state = {
        schemaVersion: 2,
        version: state.version + 1,
        workspaces: {
          ...state.workspaces,
          [toKey]: sanitizeWorkspaceRefs({
            ...target,
            orderedLayerIds: nextOrder,
            layersById: nextLayersById,
            swipe: nextSwipe,
            viewportCommand: nextViewport,
            revision: target.revision + 1,
          }),
        },
      };
      notify(true);
      return clonedLayers.length;
    },

    truncateWorkspaceFromSeq(workspaceId: MapWorkspaceId, beforeSeq: number): string[] {
      if (!Number.isFinite(beforeSeq) || beforeSeq < 0) return [];
      const removedIds: string[] = [];
      commitWorkspace(workspaceId, (current) => {
        const nextOrder: string[] = [];
        const nextLayersById: Record<string, UnifiedMapLayer> = {};
        for (const id of current.orderedLayerIds) {
          const layer = current.layersById[id];
          if (!layer) continue;
          const seq = layer.provenance.agentTurnSeq;
          if (typeof seq === "number" && Number.isFinite(seq) && seq >= beforeSeq) {
            removedIds.push(id);
          } else {
            nextOrder.push(id);
            nextLayersById[id] = layer;
          }
        }
        if (removedIds.length === 0) return null;
        return {
          ...current,
          orderedLayerIds: nextOrder,
          layersById: nextLayersById,
        };
      });
      return removedIds;
    },

    hydrateFromStorage,

    hydrateFromLegacy(
      workspaceId: MapWorkspaceId,
      legacyInput: LegacyWorkspaceMigrationInput,
    ): UnifiedWorkspaceSnapshot {
      const key = normalizeUnifiedWorkspaceId(workspaceId);
      const migrated = migrateLegacyWorkspaceState({
        ...legacyInput,
        workspaceId: key,
      });
      return commitWorkspace(key, () => migrated, true);
    },

    flushPersistence(): boolean {
      if (!hydrated) return false;
      return persistence.flush(state);
    },

    dispose(): void {
      persistence.dispose();
    },

    resetForTest(): void {
      persistence.dispose();
      emptyWorkspaceCache.clear();
      focusSequence = 1;
      hydrated = !options?.deferPersistenceUntilHydrated;
      state = {
        schemaVersion: 2,
        version: 0,
        workspaces: {
          manual: createEmptyWorkspaceSnapshot("manual"),
          "agent:draft": createEmptyWorkspaceSnapshot("agent:draft"),
        },
      };
      notify(false);
    },
  };
}

// ============================================================================
// Pure Selectors
// ============================================================================

export function selectWorkspaceSnapshot(
  snapshot: UnifiedMapLayerStoreSnapshot,
  workspaceId: MapWorkspaceId = "manual",
): UnifiedWorkspaceSnapshot {
  const key = normalizeUnifiedWorkspaceId(workspaceId);
  return snapshot.workspaces[key] ?? createEmptyWorkspaceSnapshot(key);
}

/** Top-to-bottom ordered layers for the Layer Manager UI. */
export function selectOrderedLayers(
  snapshot: UnifiedMapLayerStoreSnapshot,
  workspaceId: MapWorkspaceId = "manual",
): UnifiedMapLayer[] {
  const ws = selectWorkspaceSnapshot(snapshot, workspaceId);
  const out: UnifiedMapLayer[] = [];
  for (const id of ws.orderedLayerIds) {
    const layer = ws.layersById[id];
    if (layer) out.push(layer);
  }
  return out;
}

export function selectLayersByOrigin(
  snapshot: UnifiedMapLayerStoreSnapshot,
  workspaceId: MapWorkspaceId,
  origin: LayerOrigin,
): UnifiedMapLayer[] {
  return selectOrderedLayers(snapshot, workspaceId).filter(
    (layer) => layer.origin === origin,
  );
}

export function selectGroupedLayers(
  snapshot: UnifiedMapLayerStoreSnapshot,
  workspaceId: MapWorkspaceId = "manual",
  options?: { includeEmpty?: boolean },
): UnifiedLayerGroupSection[] {
  return groupLayersForPanel(selectWorkspaceSnapshot(snapshot, workspaceId), options);
}

export function selectRenderPlanBottomUp(
  snapshot: UnifiedMapLayerStoreSnapshot,
  workspaceId: MapWorkspaceId = "manual",
): RenderPlanEntry[] {
  return buildRenderPlanBottomUp(selectWorkspaceSnapshot(snapshot, workspaceId));
}

export function selectActiveSwipePair(
  snapshot: UnifiedMapLayerStoreSnapshot,
  workspaceId: MapWorkspaceId = "manual",
): { left: UnifiedMapLayer; right: UnifiedMapLayer; splitRatio: number } | null {
  const ws = selectWorkspaceSnapshot(snapshot, workspaceId);
  if (!ws.swipe.active || !ws.swipe.leftLayerId || !ws.swipe.rightLayerId) return null;
  if (ws.swipe.leftLayerId === ws.swipe.rightLayerId) return null;
  const left = ws.layersById[ws.swipe.leftLayerId];
  const right = ws.layersById[ws.swipe.rightLayerId];
  if (!left || !right || !left.swipeEligible || !right.swipeEligible) return null;
  if (!isLayerEffectivelyVisible(ws, left) || !isLayerEffectivelyVisible(ws, right)) {
    return null;
  }
  return {
    left,
    right,
    splitRatio: clamp(ws.swipe.splitRatio, 0.02, 0.98),
  };
}

export { isLayerEffectivelyVisible };

// ============================================================================
// Default Singleton Store Instance & Named Convenience Exports
// ============================================================================

export const unifiedMapLayerStore: UnifiedMapLayerStore = createUnifiedMapLayerStore({
  autoHydrate: false,
  deferPersistenceUntilHydrated: true,
});
