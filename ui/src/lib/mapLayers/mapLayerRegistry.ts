/**
 * v0.2.0 Unified Map Layer Management System — MapLayerRegistry (Single Source of Truth).
 *
 * Manages all map layers across all source kinds (`local_file`, `gee_cloud`,
 * `geo_compute`, `catalog_overlay`, `insar_deck`) with strict `MapWorkspaceId`
 * isolation, atomic workspace migration, full-source sequence truncation, and
 * deterministic z-order operations.
 */

import type {
  BboxTuple,
  MapLayerAnchorSlot,
  MapLayerInput,
  MapLayerRecord,
  MapLayerRegistrySnapshot,
  MapLayerRenderKind,
  MapLayerSourceKind,
  MapLayerUpdatePatch,
  MapWorkspaceId,
  MapWorkspaceRegistryBucket,
  MapWorkspaceSwipeState,
} from "./types.ts";

type Listener = () => void;

const listeners = new Set<Listener>();
let zoomNonce = 1;

function createEmptySwipe(): MapWorkspaceSwipeState {
  return {
    enabled: false,
    leftLayerId: null,
    rightLayerId: null,
    positionPct: 50,
  };
}

function createEmptyBucket(workspaceId: MapWorkspaceId): MapWorkspaceRegistryBucket {
  return {
    workspaceId,
    order: [],
    layersById: {},
    swipe: createEmptySwipe(),
    inspectedLayerId: null,
    probeLayerId: null,
    zoomCommand: null,
  };
}

let state: MapLayerRegistrySnapshot = {
  version: 0,
  workspaces: {
    manual: createEmptyBucket("manual"),
    "agent:draft": createEmptyBucket("agent:draft"),
  },
};

function notify(): void {
  for (const listener of listeners) {
    try {
      listener();
    } catch {
      // Listener errors must never break registry updates.
    }
  }
}

export function normalizeRegistryWorkspaceId(workspaceId?: MapWorkspaceId | string | null): MapWorkspaceId {
  const raw = typeof workspaceId === "string" ? workspaceId.trim() : "";
  if (!raw || raw === "manual") return "manual";
  // Reject empty-suffix structured prefixes (e.g. "agent:", "insar:", "session:").
  if (/^(?:agent|insar|session):$/i.test(raw)) return "manual";
  // Preserve arbitrary valid non-empty workspace namespaces verbatim to maintain
  // 100% bucketing parity with mapLayerStore.ts.
  return raw as MapWorkspaceId;
}

function clampOpacity(value: number): number {
  if (!Number.isFinite(value)) return 1;
  return Math.max(0, Math.min(1, value));
}

function clampSwipePct(value: number): number {
  if (!Number.isFinite(value)) return 50;
  return Math.max(2, Math.min(98, Math.round(value)));
}

function deepCloneValue<T>(value: T): T {
  if (value === null || value === undefined || typeof value !== "object") {
    return value;
  }
  if (typeof structuredClone === "function") {
    try {
      return structuredClone(value);
    } catch {
      // Fall back to JSON clone for plain data structures.
    }
  }
  try {
    return JSON.parse(JSON.stringify(value)) as T;
  } catch {
    return value;
  }
}

export function defaultAnchorSlotForLayer(
  sourceKind: MapLayerSourceKind,
  renderKind: MapLayerRenderKind,
): MapLayerAnchorSlot {
  if (renderKind === "deck_layer" || sourceKind === "insar_deck") {
    return "deck_top";
  }
  if (sourceKind === "catalog_overlay" && renderKind === "vector_geojson") {
    return "catalog_footprints";
  }
  if (renderKind === "vector_geojson") {
    return "vector_top";
  }
  return "raster_top";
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

function computeUnionBbox(layers: MapLayerRecord[]): BboxTuple | null {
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

function recomputeZIndices(
  order: string[],
  layersById: Record<string, MapLayerRecord>,
): Record<string, MapLayerRecord> {
  const next: Record<string, MapLayerRecord> = {};
  const count = order.length;
  for (let i = 0; i < count; i += 1) {
    const id = order[i];
    const layer = layersById[id];
    if (!layer) continue;
    const zIndex = count - i; // bottom-most = 1, top-most = count
    next[id] = layer.zIndex === zIndex ? layer : { ...layer, zIndex };
  }
  return next;
}

function sanitizeBucketRefs(bucket: MapWorkspaceRegistryBucket): MapWorkspaceRegistryBucket {
  const hasLayer = (id: string | null) => Boolean(id && bucket.layersById[id]);
  let swipe = bucket.swipe;
  const leftExists = hasLayer(swipe.leftLayerId);
  const rightExists = hasLayer(swipe.rightLayerId);
  if (!leftExists || !rightExists) {
    swipe = {
      enabled: false,
      leftLayerId: leftExists ? swipe.leftLayerId : null,
      rightLayerId: rightExists ? swipe.rightLayerId : null,
      positionPct: swipe.positionPct,
    };
  }
  const inspectedLayerId = hasLayer(bucket.inspectedLayerId) ? bucket.inspectedLayerId : null;
  const probeLayerId = hasLayer(bucket.probeLayerId) ? bucket.probeLayerId : null;
  if (
    swipe === bucket.swipe &&
    inspectedLayerId === bucket.inspectedLayerId &&
    probeLayerId === bucket.probeLayerId
  ) {
    return bucket;
  }
  return {
    ...bucket,
    swipe,
    inspectedLayerId,
    probeLayerId,
  };
}

function getBucket(workspaceId: MapWorkspaceId): MapWorkspaceRegistryBucket {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  return state.workspaces[key] ?? createEmptyBucket(key);
}

function commitWorkspace(
  workspaceId: MapWorkspaceId,
  updater: (bucket: MapWorkspaceRegistryBucket) => MapWorkspaceRegistryBucket,
): void {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const current = state.workspaces[key] ?? createEmptyBucket(key);
  const next = sanitizeBucketRefs(updater(current));
  if (next === current && state.workspaces[key]) return;
  state = {
    version: state.version + 1,
    workspaces: {
      ...state.workspaces,
      [key]: next,
    },
  };
  notify();
}

export function subscribeMapLayerRegistry(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function getMapLayerRegistrySnapshot(): MapLayerRegistrySnapshot {
  return state;
}

export function selectWorkspaceBucket(
  snapshot: MapLayerRegistrySnapshot,
  workspaceId: MapWorkspaceId = "manual",
): MapWorkspaceRegistryBucket {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  return snapshot.workspaces[key] ?? createEmptyBucket(key);
}

/** Top-to-bottom ordered layers for Layer Manager UI. */
export function selectRegistryOrderedLayers(
  snapshot: MapLayerRegistrySnapshot,
  workspaceId: MapWorkspaceId = "manual",
): MapLayerRecord[] {
  const bucket = selectWorkspaceBucket(snapshot, workspaceId);
  const result: MapLayerRecord[] = [];
  for (const id of bucket.order) {
    const layer = bucket.layersById[id];
    if (layer) result.push(layer);
  }
  return result;
}

/** Bottom-to-top visible layers for MapLibre reconciler. */
export function selectRegistryRenderableLayersBottomUp(
  snapshot: MapLayerRegistrySnapshot,
  workspaceId: MapWorkspaceId = "manual",
): MapLayerRecord[] {
  const ordered = selectRegistryOrderedLayers(snapshot, workspaceId);
  const result: MapLayerRecord[] = [];
  for (let i = ordered.length - 1; i >= 0; i -= 1) {
    if (ordered[i].visible) {
      result.push(ordered[i]);
    }
  }
  return result;
}

export function selectRegistryLayersBySourceKind(
  snapshot: MapLayerRegistrySnapshot,
  workspaceId: MapWorkspaceId,
  sourceKind: MapLayerSourceKind,
): MapLayerRecord[] {
  return selectRegistryOrderedLayers(snapshot, workspaceId).filter(
    (layer) => layer.sourceKind === sourceKind,
  );
}

export function selectRegistryActiveSwipePair(
  snapshot: MapLayerRegistrySnapshot,
  workspaceId: MapWorkspaceId = "manual",
): { left: MapLayerRecord; right: MapLayerRecord; positionPct: number } | null {
  const bucket = selectWorkspaceBucket(snapshot, workspaceId);
  if (!bucket.swipe.enabled || !bucket.swipe.leftLayerId || !bucket.swipe.rightLayerId) {
    return null;
  }
  const left = bucket.layersById[bucket.swipe.leftLayerId];
  const right = bucket.layersById[bucket.swipe.rightLayerId];
  if (!left || !right || left.id === right.id) return null;
  return {
    left,
    right,
    positionPct: bucket.swipe.positionPct,
  };
}

export function registerLayer(
  workspaceId: MapWorkspaceId,
  input: MapLayerInput,
  options?: { autoZoom?: boolean; placeOnTop?: boolean; preserveExistingStyle?: boolean },
): MapLayerRecord {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const autoZoom = options?.autoZoom ?? false;
  const placeOnTop = options?.placeOnTop ?? true;
  const preserveExistingStyle = options?.preserveExistingStyle ?? false;
  let stored!: MapLayerRecord;

  commitWorkspace(key, (bucket) => {
    const existing = bucket.layersById[input.id];
    const visible =
      preserveExistingStyle && existing ? existing.visible : (input.visible ?? true);
    const opacity = clampOpacity(
      preserveExistingStyle && existing ? existing.opacity : (input.opacity ?? 1),
    );
    const pinned =
      preserveExistingStyle && existing ? existing.pinned : (input.pinned ?? false);
    const anchorSlot =
      input.anchorSlot ?? defaultAnchorSlotForLayer(input.sourceKind, input.renderKind);
    const createdAt = input.provenance?.createdAt ?? existing?.provenance.createdAt ?? Date.now();

    const record: MapLayerRecord = {
      ...input,
      workspaceId: key,
      anchorSlot,
      visible,
      opacity,
      pinned,
      removable: input.removable ?? true,
      reorderable: input.reorderable ?? true,
      swipeEligible:
        input.swipeEligible ??
        (input.renderKind === "raster_tiles" || input.renderKind === "raster_image"),
      zIndex: existing?.zIndex ?? bucket.order.length + 1,
      status: input.status ?? "ready",
      legend: input.legend ?? {},
      provenance: {
        ...(input.provenance ?? {}),
        createdAt,
      },
      style: {
        ...(input.style ?? {}),
        opacity,
        visible,
      },
    } as MapLayerRecord;

    const nextOrder = existing
      ? placeOnTop
        ? [input.id, ...bucket.order.filter((id) => id !== input.id)]
        : [...bucket.order]
      : [input.id, ...bucket.order];

    const nextLayersById = recomputeZIndices(nextOrder, {
      ...bucket.layersById,
      [input.id]: record,
    });
    stored = nextLayersById[input.id];

    const zoomCommand =
      autoZoom && isValidBbox(record.bbox)
        ? { nonce: zoomNonce++, layerId: record.id, bbox: [...record.bbox] as BboxTuple }
        : bucket.zoomCommand;

    return {
      ...bucket,
      order: nextOrder,
      layersById: nextLayersById,
      zoomCommand,
    };
  });

  return stored;
}

export function updateLayer(
  workspaceId: MapWorkspaceId,
  layerId: string,
  patch: MapLayerUpdatePatch,
): boolean {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  let updated = false;
  commitWorkspace(key, (bucket) => {
    const existing = bucket.layersById[layerId];
    if (!existing) return bucket;
    updated = true;
    const nextVisible = patch.visible ?? existing.visible;
    const nextOpacity =
      patch.opacity !== undefined ? clampOpacity(patch.opacity) : existing.opacity;
    const nextRenderSpec = patch.renderSpec ? deepCloneValue(patch.renderSpec) : existing.renderSpec;
    const nextLayer: MapLayerRecord = {
      ...existing,
      ...patch,
      renderKind: nextRenderSpec.renderKind,
      renderSpec: nextRenderSpec,
      visible: nextVisible,
      opacity: nextOpacity,
      style: {
        ...existing.style,
        ...(patch.style ?? {}),
        visible: nextVisible,
        opacity: nextOpacity,
      },
    };
    return {
      ...bucket,
      layersById: {
        ...bucket.layersById,
        [layerId]: nextLayer,
      },
    };
  });
  return updated;
}

export function setVisibility(
  workspaceId: MapWorkspaceId,
  layerId: string,
  visible: boolean,
): boolean {
  return updateLayer(workspaceId, layerId, { visible });
}

export function setOpacity(
  workspaceId: MapWorkspaceId,
  layerId: string,
  opacity: number,
): boolean {
  return updateLayer(workspaceId, layerId, { opacity: clampOpacity(opacity) });
}

export function setPinned(
  workspaceId: MapWorkspaceId,
  layerId: string,
  pinned: boolean,
): boolean {
  return updateLayer(workspaceId, layerId, { pinned });
}

export function removeLayer(workspaceId: MapWorkspaceId, layerId: string): boolean {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  let removed = false;
  commitWorkspace(key, (bucket) => {
    const existing = bucket.layersById[layerId];
    if (!existing || !existing.removable) return bucket;
    removed = true;
    const nextOrder = bucket.order.filter((id) => id !== layerId);
    const nextLayersById = { ...bucket.layersById };
    delete nextLayersById[layerId];
    return {
      ...bucket,
      order: nextOrder,
      layersById: recomputeZIndices(nextOrder, nextLayersById),
    };
  });
  return removed;
}

export function reorderLayer(
  workspaceId: MapWorkspaceId,
  sourceId: string,
  targetId: string,
): boolean {
  if (sourceId === targetId) return false;
  const key = normalizeRegistryWorkspaceId(workspaceId);
  let moved = false;
  commitWorkspace(key, (bucket) => {
    const src = bucket.layersById[sourceId];
    const dst = bucket.layersById[targetId];
    if (!src || !dst || !src.reorderable || !dst.reorderable) return bucket;
    const fromIdx = bucket.order.indexOf(sourceId);
    const toIdx = bucket.order.indexOf(targetId);
    if (fromIdx < 0 || toIdx < 0 || fromIdx === toIdx) return bucket;
    const nextOrder = [...bucket.order];
    const [item] = nextOrder.splice(fromIdx, 1);
    nextOrder.splice(toIdx, 0, item);
    moved = true;
    return {
      ...bucket,
      order: nextOrder,
      layersById: recomputeZIndices(nextOrder, bucket.layersById),
    };
  });
  return moved;
}

/**
 * Reorders a subset of layers in `workspaceId` to match `desiredTopDownOrder`,
 * preserving any other registry layers in their relative positions.
 */
export function syncWorkspaceLayerOrder(
  workspaceId: MapWorkspaceId,
  desiredTopDownOrder: readonly string[],
): boolean {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  let changed = false;
  commitWorkspace(key, (bucket) => {
    const validDesired = desiredTopDownOrder.filter((id) => Boolean(bucket.layersById[id]));
    if (validDesired.length < 2) return bucket;
    const desiredSet = new Set(validDesired);
    let cursor = 0;
    const nextOrder = bucket.order.map((id) => {
      if (!desiredSet.has(id)) return id;
      const replacement = validDesired[cursor];
      cursor += 1;
      return replacement ?? id;
    });
    if (nextOrder.every((id, idx) => id === bucket.order[idx])) {
      return bucket;
    }
    changed = true;
    return {
      ...bucket,
      order: nextOrder,
      layersById: recomputeZIndices(nextOrder, bucket.layersById),
    };
  });
  return changed;
}

/** Moves a layer 1 step toward the top of the visual stack (index - 1 in top-down order). */
export function moveLayerUp(workspaceId: MapWorkspaceId, layerId: string): boolean {
  const bucket = getBucket(workspaceId);
  const idx = bucket.order.indexOf(layerId);
  if (idx <= 0) return false;
  return reorderLayer(workspaceId, layerId, bucket.order[idx - 1]);
}

/** Moves a layer 1 step toward the bottom of the visual stack (index + 1 in top-down order). */
export function moveLayerDown(workspaceId: MapWorkspaceId, layerId: string): boolean {
  const bucket = getBucket(workspaceId);
  const idx = bucket.order.indexOf(layerId);
  if (idx < 0 || idx >= bucket.order.length - 1) return false;
  return reorderLayer(workspaceId, layerId, bucket.order[idx + 1]);
}

export function clearUnpinned(workspaceId: MapWorkspaceId): string[] {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const removedIds: string[] = [];
  commitWorkspace(key, (bucket) => {
    const nextOrder: string[] = [];
    const nextLayersById: Record<string, MapLayerRecord> = {};
    for (const id of bucket.order) {
      const layer = bucket.layersById[id];
      if (!layer) continue;
      if (layer.removable && !layer.pinned) {
        removedIds.push(id);
      } else {
        nextOrder.push(id);
        nextLayersById[id] = layer;
      }
    }
    if (removedIds.length === 0) return bucket;
    return {
      ...bucket,
      order: nextOrder,
      layersById: recomputeZIndices(nextOrder, nextLayersById),
    };
  });
  return removedIds;
}

export function resetWorkspace(workspaceId: MapWorkspaceId): void {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const current = state.workspaces[key];
  if (
    !current ||
    (current.order.length === 0 &&
      !current.swipe.enabled &&
      current.inspectedLayerId === null &&
      current.probeLayerId === null &&
      current.zoomCommand === null)
  ) {
    return;
  }
  state = {
    version: state.version + 1,
    workspaces: {
      ...state.workspaces,
      [key]: createEmptyBucket(key),
    },
  };
  notify();
}

/**
 * Atomically moves ALL layers (across all sourceKinds), swipe state, inspector,
 * probe, and zoom command from `fromWorkspaceId` to `toWorkspaceId`.
 */
export function migrateWorkspace(
  fromWorkspaceId: MapWorkspaceId,
  toWorkspaceId: MapWorkspaceId,
): boolean {
  const fromKey = normalizeRegistryWorkspaceId(fromWorkspaceId);
  const toKey = normalizeRegistryWorkspaceId(toWorkspaceId);
  if (fromKey === toKey) return false;
  const source = state.workspaces[fromKey];
  if (!source || (source.order.length === 0 && !source.swipe.enabled && !source.zoomCommand)) {
    return false;
  }
  const target = state.workspaces[toKey] ?? createEmptyBucket(toKey);
  const mergedOrder = [
    ...source.order,
    ...target.order.filter((id) => !source.layersById[id]),
  ];
  const mergedLayersById: Record<string, MapLayerRecord> = { ...target.layersById };
  for (const id of source.order) {
    const layer = source.layersById[id];
    if (!layer) continue;
    mergedLayersById[id] = {
      ...layer,
      workspaceId: toKey,
    };
  }
  const nextTarget = sanitizeBucketRefs({
    workspaceId: toKey,
    order: mergedOrder,
    layersById: recomputeZIndices(mergedOrder, mergedLayersById),
    swipe: source.swipe.enabled ? { ...source.swipe } : { ...target.swipe },
    inspectedLayerId: source.inspectedLayerId ?? target.inspectedLayerId,
    probeLayerId: source.probeLayerId ?? target.probeLayerId,
    zoomCommand: source.zoomCommand ? { ...source.zoomCommand } : target.zoomCommand,
  });

  state = {
    version: state.version + 1,
    workspaces: {
      ...state.workspaces,
      [fromKey]: createEmptyBucket(fromKey),
      [toKey]: nextTarget,
    },
  };
  notify();
  return true;
}

/**
 * Deep-clones all layers from `fromWorkspaceId` into `toWorkspaceId` with zero
 * shared mutable references (used for Agent -> Manual Copy-on-Handoff).
 */
export function copyWorkspaceTo(
  fromWorkspaceId: MapWorkspaceId,
  toWorkspaceId: MapWorkspaceId,
  options?: { clearTurnSeq?: boolean },
): number {
  const fromKey = normalizeRegistryWorkspaceId(fromWorkspaceId);
  const toKey = normalizeRegistryWorkspaceId(toWorkspaceId);
  if (fromKey === toKey) return 0;
  const source = state.workspaces[fromKey];
  if (!source || source.order.length === 0) return 0;

  const clearTurnSeq = options?.clearTurnSeq ?? true;
  const target = state.workspaces[toKey] ?? createEmptyBucket(toKey);
  const clonedLayers: MapLayerRecord[] = [];
  const nextLayersById: Record<string, MapLayerRecord> = { ...target.layersById };

  for (const id of source.order) {
    const orig = source.layersById[id];
    if (!orig) continue;
    const cloned = deepCloneValue(orig);
    cloned.workspaceId = toKey;
    if (clearTurnSeq) {
      cloned.provenance = {
        ...cloned.provenance,
        agentTurnSeq: null,
      };
    }
    nextLayersById[id] = cloned;
    clonedLayers.push(cloned);
  }

  const nextOrder = [
    ...source.order.filter((id) => Boolean(nextLayersById[id])),
    ...target.order.filter((id) => !source.layersById[id]),
  ];
  const unionBbox = computeUnionBbox(clonedLayers);
  const nextZoomCommand = unionBbox
    ? { nonce: zoomNonce++, layerId: clonedLayers[0]?.id ?? null, bbox: unionBbox }
    : target.zoomCommand;

  const nextSwipe =
    source.swipe.enabled &&
    source.swipe.leftLayerId &&
    source.swipe.rightLayerId &&
    nextLayersById[source.swipe.leftLayerId] &&
    nextLayersById[source.swipe.rightLayerId]
      ? { ...source.swipe }
      : target.swipe;

  state = {
    version: state.version + 1,
    workspaces: {
      ...state.workspaces,
      [toKey]: sanitizeBucketRefs({
        ...target,
        order: nextOrder,
        layersById: recomputeZIndices(nextOrder, nextLayersById),
        swipe: nextSwipe,
        zoomCommand: nextZoomCommand,
      }),
    },
  };
  notify();
  return clonedLayers.length;
}

/**
 * Removes ALL layers across ALL sourceKinds (`local_file`, `gee_cloud`,
 * `geo_compute`, `catalog_overlay`, `insar_deck`) whose `provenance.agentTurnSeq >= beforeSeq`,
 * and atomically cleans up dangling swipe / inspector / probe references.
 */
export function truncateWorkspaceFromSeq(
  workspaceId: MapWorkspaceId,
  beforeSeq: number,
): string[] {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  if (!Number.isFinite(beforeSeq) || beforeSeq < 0) return [];
  const removedIds: string[] = [];

  commitWorkspace(key, (bucket) => {
    const nextOrder: string[] = [];
    const nextLayersById: Record<string, MapLayerRecord> = {};
    for (const id of bucket.order) {
      const layer = bucket.layersById[id];
      if (!layer) continue;
      const seq = layer.provenance.agentTurnSeq;
      if (typeof seq === "number" && Number.isFinite(seq) && seq >= beforeSeq) {
        removedIds.push(id);
      } else {
        nextOrder.push(id);
        nextLayersById[id] = layer;
      }
    }
    if (removedIds.length === 0) return bucket;
    return {
      ...bucket,
      order: nextOrder,
      layersById: recomputeZIndices(nextOrder, nextLayersById),
    };
  });

  return removedIds;
}

export function setSwipeState(
  workspaceId: MapWorkspaceId,
  patch: Partial<MapWorkspaceSwipeState>,
): void {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  commitWorkspace(key, (bucket) => {
    const nextSwipe: MapWorkspaceSwipeState = {
      enabled: patch.enabled ?? bucket.swipe.enabled,
      leftLayerId:
        patch.leftLayerId !== undefined ? patch.leftLayerId : bucket.swipe.leftLayerId,
      rightLayerId:
        patch.rightLayerId !== undefined ? patch.rightLayerId : bucket.swipe.rightLayerId,
      positionPct:
        patch.positionPct !== undefined
          ? clampSwipePct(patch.positionPct)
          : bucket.swipe.positionPct,
    };
    return {
      ...bucket,
      swipe: nextSwipe,
    };
  });
}

export function clearSwipe(workspaceId: MapWorkspaceId): void {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  commitWorkspace(key, (bucket) => ({
    ...bucket,
    swipe: createEmptySwipe(),
  }));
}

export function setInspectedLayer(
  workspaceId: MapWorkspaceId,
  layerId: string | null,
): void {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  commitWorkspace(key, (bucket) => ({
    ...bucket,
    inspectedLayerId: layerId && bucket.layersById[layerId] ? layerId : null,
  }));
}

export function setProbeLayer(
  workspaceId: MapWorkspaceId,
  layerId: string | null,
): void {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  commitWorkspace(key, (bucket) => ({
    ...bucket,
    probeLayerId: layerId && bucket.layersById[layerId] ? layerId : null,
  }));
}

export function requestZoomToLayer(
  workspaceId: MapWorkspaceId,
  layerId: string,
): boolean {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const bucket = getBucket(key);
  const layer = bucket.layersById[layerId];
  if (!layer || !isValidBbox(layer.bbox)) return false;
  commitWorkspace(key, (cur) => ({
    ...cur,
    zoomCommand: {
      nonce: zoomNonce++,
      layerId,
      bbox: [...layer.bbox!] as BboxTuple,
    },
  }));
  return true;
}

export function requestZoomToBbox(
  workspaceId: MapWorkspaceId,
  bbox: BboxTuple,
  layerId: string | null = null,
): boolean {
  if (!isValidBbox(bbox)) return false;
  const key = normalizeRegistryWorkspaceId(workspaceId);
  commitWorkspace(key, (cur) => ({
    ...cur,
    zoomCommand: {
      nonce: zoomNonce++,
      layerId,
      bbox: [...bbox] as BboxTuple,
    },
  }));
  return true;
}

export function clearZoomCommand(workspaceId: MapWorkspaceId): void {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  commitWorkspace(key, (cur) => (cur.zoomCommand ? { ...cur, zoomCommand: null } : cur));
}

export function resetMapLayerRegistryForTest(): void {
  zoomNonce = 1;
  state = {
    version: 0,
    workspaces: {
      manual: createEmptyBucket("manual"),
      "agent:draft": createEmptyBucket("agent:draft"),
    },
  };
  notify();
}
