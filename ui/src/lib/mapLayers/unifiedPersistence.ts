/**
 * EOStage v0.2.0 — Versioned Per-Workspace Persistence (`eostage.unifiedMapLayers.v2`).
 *
 * Pure framework-agnostic dehydration, hydration, and debounced quota-safe
 * persistence controller. Strips transient `blob:` URLs, oversized GeoJSON
 * payloads (>256 KB), and ephemeral search footprint collections (>500 features)
 * while preserving durable style, ordering, group collapse, and file provenance
 * for lazy reattachment on workspace activation.
 */

import {
  LAYER_GROUP_IDS,
  LAYER_ORIGINS,
  LAYER_RENDER_KINDS,
  type BboxTuple,
  type LayerGroupId,
  type LayerOrigin,
  type LayerRenderKind,
  type LayerRenderPayload,
  type LayerStyleSpec,
  type MapWorkspaceId,
  type PersistedLayerRecord,
  type PersistedUnifiedLayerStateV2,
  type PersistedWorkspaceStateV2,
  type SwipeState,
  type UnifiedMapLayer,
  type UnifiedMapLayerStoreSnapshot,
  type UnifiedWorkspaceSnapshot,
} from "./unifiedTypes.ts";
import {
  isDefaultSwipeEligible,
  isValidAnchorId,
  resolveDefaultGroupAndAnchor,
  sortOrderedLayerIdsByStrata,
} from "./unifiedZOrder.ts";

export const UNIFIED_MAP_LAYERS_STORAGE_KEY = "eostage.unifiedMapLayers.v2" as const;
export const MAX_PERSISTED_GEOJSON_BYTES = 256 * 1024;
export const MAX_PERSISTED_FOOTPRINT_FEATURES = 500;
export const DEFAULT_PERSIST_DEBOUNCE_MS = 250;
export const DEFAULT_MAX_STORAGE_BYTES = 2 * 1024 * 1024;

export interface StorageAdapter {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

const VALID_ORIGINS = new Set<string>(LAYER_ORIGINS);
const VALID_RENDER_KINDS = new Set<string>(LAYER_RENDER_KINDS);
const VALID_GROUPS = new Set<string>(LAYER_GROUP_IDS);

function clamp(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min;
  return Math.max(min, Math.min(max, value));
}

function isBlobUrl(url: unknown): boolean {
  return typeof url === "string" && /^blob:/i.test(url.trim());
}

function estimateJsonByteLength(value: unknown): number {
  try {
    const serialized = JSON.stringify(value);
    if (!serialized) return 0;
    if (typeof TextEncoder !== "undefined") {
      return new TextEncoder().encode(serialized).length;
    }
    return serialized.length * 2;
  } catch {
    return Number.POSITIVE_INFINITY;
  }
}

function stripLegacyPrefix(rawId: string): string {
  let id = rawId;
  while (id.startsWith("gee:") && id.length > 4) {
    id = id.slice(4);
  }
  return id;
}

function isValidBbox(bbox: unknown): bbox is BboxTuple {
  return (
    Array.isArray(bbox) &&
    bbox.length === 4 &&
    bbox.every((n) => typeof n === "number" && Number.isFinite(n)) &&
    bbox[2] >= bbox[0] &&
    bbox[3] >= bbox[1]
  );
}

function toJsonSafeObject(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) return {};
  try {
    return JSON.parse(JSON.stringify(value)) as Record<string, unknown>;
  } catch {
    return {};
  }
}

function countGeoJsonFeatures(data: unknown): number {
  if (!data || typeof data !== "object") return 0;
  const record = data as Record<string, unknown>;
  if (record.type === "FeatureCollection" && Array.isArray(record.features)) {
    return record.features.length;
  }
  if (record.type === "Feature") return 1;
  return 0;
}

export function createDefaultGroupVisibility(): Record<LayerGroupId, boolean> {
  return {
    aoi: true,
    vectors_top: true,
    search_footprints: true,
    rasters: true,
    terrain_relief: true,
    basemap: true,
  };
}

export function createDefaultGroupCollapsed(): Record<LayerGroupId, boolean> {
  return {
    aoi: false,
    vectors_top: false,
    search_footprints: false,
    rasters: false,
    terrain_relief: false,
    basemap: false,
  };
}

export function createDefaultSwipeState(): SwipeState {
  return {
    active: false,
    leftLayerId: null,
    rightLayerId: null,
    splitRatio: 0.5,
  };
}

/**
 * Returns the default browser `localStorage` adapter if available, or `null`
 * in non-browser / headless environments (Node unit tests, SSR).
 */
export function getDefaultBrowserStorage(): StorageAdapter | null {
  try {
    const candidate = (globalThis as { localStorage?: StorageAdapter }).localStorage;
    if (
      candidate &&
      typeof candidate.getItem === "function" &&
      typeof candidate.setItem === "function" &&
      typeof candidate.removeItem === "function"
    ) {
      return candidate;
    }
  } catch {
    // Restricted storage contexts (e.g., private browsing) fail silently.
  }
  return null;
}

/**
 * Dehydrates a single `UnifiedMapLayer` into a JSON-safe `PersistedLayerRecord`.
 * Returns `null` if the layer is ephemeral and should not be persisted (e.g.,
 * large `search_footprint` arrays > 500 features).
 */
export function dehydrateLayer(layer: UnifiedMapLayer): PersistedLayerRecord | null {
  let requiresReattach = layer.hydrationStatus === "pending_reattach";
  let payload: LayerRenderPayload;

  switch (layer.payload.renderKind) {
    case "cog_image": {
      const strippedBlob = isBlobUrl(layer.payload.imageUrl);
      if (strippedBlob) {
        requiresReattach = true;
      }
      payload = {
        ...layer.payload,
        imageUrl: strippedBlob ? undefined : layer.payload.imageUrl,
      };
      break;
    }
    case "hillshade_mdow": {
      const strippedBlob = isBlobUrl(layer.payload.imageUrl);
      if (strippedBlob) {
        requiresReattach = true;
      }
      payload = {
        ...layer.payload,
        imageUrl: strippedBlob ? undefined : layer.payload.imageUrl,
      };
      break;
    }
    case "xyz_tile": {
      const strippedPreview = isBlobUrl(layer.payload.previewDataUrl);
      const strippedTile = isBlobUrl(layer.payload.tileUrlTemplate);
      if (strippedTile) requiresReattach = true;
      payload = {
        ...layer.payload,
        tileUrlTemplate: strippedTile ? "" : layer.payload.tileUrlTemplate,
        previewDataUrl: strippedPreview ? undefined : layer.payload.previewDataUrl,
      };
      break;
    }
    case "geojson_vector": {
      const featureCount =
        layer.payload.featureCount ?? countGeoJsonFeatures(layer.payload.data);
      if (
        layer.origin === "search_footprint" &&
        featureCount > MAX_PERSISTED_FOOTPRINT_FEATURES
      ) {
        return null;
      }
      const dataBytes = layer.payload.data
        ? estimateJsonByteLength(layer.payload.data)
        : 0;
      const oversized = dataBytes > MAX_PERSISTED_GEOJSON_BYTES;
      if (oversized) {
        if (layer.provenance.filePath) {
          requiresReattach = true;
        }
        payload = {
          renderKind: "geojson_vector",
          data: null,
          aoiGeometry: null,
          aoiGeometryDeferred: Boolean(layer.payload.aoiGeometryDeferred),
          featureCount,
          fields: layer.payload.fields ? [...layer.payload.fields] : undefined,
          displayField: layer.payload.displayField,
          selectedFeatureId: layer.payload.selectedFeatureId ?? null,
        };
      } else {
        payload = {
          ...layer.payload,
          data: layer.payload.data ? toJsonSafeObject(layer.payload.data) : null,
          aoiGeometry: layer.payload.aoiGeometry
            ? toJsonSafeObject(layer.payload.aoiGeometry)
            : null,
        };
      }
      break;
    }
    case "deck_overlay": {
      if (layer.provenance.filePath || layer.provenance.mintpyWorkspaceDir) {
        requiresReattach = true;
      }
      payload = {
        renderKind: "deck_overlay",
        deckLayerId: layer.payload.deckLayerId,
        deckLayerType: layer.payload.deckLayerType,
        deckProps: toJsonSafeObject(layer.payload.deckProps),
      };
      break;
    }
    case "aoi_outline": {
      const geojsonBytes = layer.payload.geojson
        ? estimateJsonByteLength(layer.payload.geojson)
        : 0;
      payload = {
        renderKind: "aoi_outline",
        geojson:
          layer.payload.geojson && geojsonBytes <= MAX_PERSISTED_GEOJSON_BYTES
            ? toJsonSafeObject(layer.payload.geojson)
            : null,
        bbox: layer.payload.bbox ? ([...layer.payload.bbox] as BboxTuple) : undefined,
        promoteSelectedFootprintAboveAoi: layer.payload.promoteSelectedFootprintAboveAoi,
      };
      break;
    }
    case "pmtiles_vector": {
      const strippedBlob = isBlobUrl(layer.payload.pmtilesUrl);
      if (strippedBlob) requiresReattach = true;
      payload = {
        ...layer.payload,
        pmtilesUrl: strippedBlob ? "" : layer.payload.pmtilesUrl,
      };
      break;
    }
    case "terrain_dem": {
      payload = { ...layer.payload };
      break;
    }
  }

  // Local file-backed rasters/vectors with stripped handles always reattach lazily.
  if (
    layer.provenance.filePath &&
    (layer.origin === "local_file" ||
      layer.origin === "open_science" ||
      layer.origin === "insar_product") &&
    (payload.renderKind === "cog_image" && !payload.imageUrl && !payload.tileUrlTemplate)
  ) {
    requiresReattach = true;
  }

  return {
    id: stripLegacyPrefix(layer.id),
    origin: layer.origin,
    renderKind: layer.renderKind,
    groupId: layer.groupId,
    zSlot: layer.zSlot,
    title: layer.title,
    ...(layer.subtitle !== undefined ? { subtitle: layer.subtitle } : {}),
    pinned: layer.pinned,
    removable: layer.removable,
    reorderable: layer.reorderable,
    swipeEligible: layer.swipeEligible,
    ...(requiresReattach ? { requiresReattach: true } : {}),
    ...(layer.bbox ? { bbox: [...layer.bbox] as BboxTuple } : {}),
    style: {
      ...layer.style,
      opacity: clamp(layer.style.opacity, 0, 1),
      blendMode: layer.style.blendMode === "multiply" ? "multiply" : "normal",
    },
    provenance: { ...layer.provenance },
    payload,
    ...(layer.metadata ? { metadata: toJsonSafeObject(layer.metadata) } : {}),
    createdAt: layer.createdAt,
    updatedAt: layer.updatedAt,
  };
}

/**
 * Dehydrates the full store snapshot into the versioned v2 persistence payload.
 */
export function dehydrateStoreSnapshot(
  snapshot: UnifiedMapLayerStoreSnapshot,
  now = Date.now(),
): PersistedUnifiedLayerStateV2 {
  const workspaces: Record<string, PersistedWorkspaceStateV2> = {};

  for (const [workspaceId, ws] of Object.entries(snapshot.workspaces)) {
    const persistedLayers: PersistedLayerRecord[] = [];
    const keptIds = new Set<string>();

    for (const id of ws.orderedLayerIds) {
      const layer = ws.layersById[id];
      if (!layer) continue;
      const dehydrated = dehydrateLayer(layer);
      if (!dehydrated) continue;
      persistedLayers.push(dehydrated);
      keptIds.add(dehydrated.id);
    }

    const left =
      ws.swipe.leftLayerId && keptIds.has(stripLegacyPrefix(ws.swipe.leftLayerId))
        ? stripLegacyPrefix(ws.swipe.leftLayerId)
        : null;
    const right =
      ws.swipe.rightLayerId && keptIds.has(stripLegacyPrefix(ws.swipe.rightLayerId))
        ? stripLegacyPrefix(ws.swipe.rightLayerId)
        : null;

    workspaces[workspaceId] = {
      orderedLayerIds: persistedLayers.map((layer) => layer.id),
      layers: persistedLayers,
      groupVisible: { ...createDefaultGroupVisibility(), ...ws.groupVisible },
      groupCollapsed: { ...createDefaultGroupCollapsed(), ...ws.groupCollapsed },
      swipe: {
        active: Boolean(ws.swipe.active && left && right && left !== right),
        leftLayerId: left,
        rightLayerId: right,
        splitRatio: clamp(ws.swipe.splitRatio, 0.02, 0.98),
      },
    };
  }

  return {
    schemaVersion: 2,
    savedAt: now,
    workspaces,
  };
}

function normalizeStyle(raw: unknown): LayerStyleSpec {
  const s = (raw && typeof raw === "object" ? raw : {}) as Partial<LayerStyleSpec>;
  return {
    visible: typeof s.visible === "boolean" ? s.visible : true,
    opacity: typeof s.opacity === "number" ? clamp(s.opacity, 0, 1) : 1,
    blendMode: s.blendMode === "multiply" ? "multiply" : "normal",
    ...(typeof s.colormapId === "string" ? { colormapId: s.colormapId } : {}),
    ...(typeof s.stretchMode === "string" ? { stretchMode: s.stretchMode } : {}),
    ...(typeof s.stretchVmin === "number" && Number.isFinite(s.stretchVmin)
      ? { stretchVmin: s.stretchVmin }
      : {}),
    ...(typeof s.stretchVmax === "number" && Number.isFinite(s.stretchVmax)
      ? { stretchVmax: s.stretchVmax }
      : {}),
    ...(typeof s.nodataValue === "number" && Number.isFinite(s.nodataValue)
      ? { nodataValue: s.nodataValue }
      : {}),
    ...(Array.isArray(s.referenceLatLon) &&
    s.referenceLatLon.length === 2 &&
    Number.isFinite(s.referenceLatLon[0]) &&
    Number.isFinite(s.referenceLatLon[1])
      ? { referenceLatLon: [s.referenceLatLon[0], s.referenceLatLon[1]] as [number, number] }
      : {}),
    ...(typeof s.strokeColor === "string" ? { strokeColor: s.strokeColor } : {}),
    ...(typeof s.strokeWidth === "number" && Number.isFinite(s.strokeWidth)
      ? { strokeWidth: s.strokeWidth }
      : {}),
    ...(typeof s.fillColor === "string" ? { fillColor: s.fillColor } : {}),
    ...(typeof s.fillOpacity === "number" && Number.isFinite(s.fillOpacity)
      ? { fillOpacity: clamp(s.fillOpacity, 0, 1) }
      : {}),
    ...(typeof s.pointRadius === "number" && Number.isFinite(s.pointRadius)
      ? { pointRadius: s.pointRadius }
      : {}),
    ...(s.legend && typeof s.legend === "object" ? { legend: { ...s.legend } } : {}),
  };
}

/**
 * Hydrates a single workspace from a persisted v2 workspace record.
 */
export function hydrateWorkspaceFromPersisted(
  workspaceId: MapWorkspaceId,
  raw: PersistedWorkspaceStateV2,
): UnifiedWorkspaceSnapshot {
  const layersById: Record<string, UnifiedMapLayer> = {};
  const rawLayers = Array.isArray(raw.layers) ? raw.layers : [];

  for (const item of rawLayers) {
    if (!item || typeof item !== "object" || typeof item.id !== "string" || !item.id.trim()) {
      continue;
    }
    const id = stripLegacyPrefix(item.id.trim());
    const origin: LayerOrigin = VALID_ORIGINS.has(item.origin)
      ? item.origin
      : "local_file";
    const renderKind: LayerRenderKind = VALID_RENDER_KINDS.has(item.renderKind)
      ? item.renderKind
      : "cog_image";
    const defaults = resolveDefaultGroupAndAnchor(origin, renderKind, {
      isPlaceLabels:
        item.payload?.renderKind === "xyz_tile" ? item.payload.isPlaceLabels : false,
    });
    const groupId: LayerGroupId = VALID_GROUPS.has(item.groupId)
      ? item.groupId
      : defaults.groupId;
    const zSlot = isValidAnchorId(item.zSlot) ? item.zSlot : defaults.zSlot;
    const payload: LayerRenderPayload =
      item.payload && typeof item.payload === "object" && VALID_RENDER_KINDS.has(item.payload.renderKind)
        ? item.payload
        : ({ renderKind: "cog_image", bounds: [0, 0, 0, 0] } as LayerRenderPayload);
    const hydrationStatus = item.requiresReattach ? "pending_reattach" : "ready";
    const now = Date.now();

    layersById[id] = {
      id,
      workspaceId,
      origin,
      renderKind,
      groupId,
      zSlot,
      title: typeof item.title === "string" && item.title.trim() ? item.title : id,
      ...(typeof item.subtitle === "string" ? { subtitle: item.subtitle } : {}),
      pinned: Boolean(item.pinned),
      removable: typeof item.removable === "boolean" ? item.removable : true,
      reorderable: typeof item.reorderable === "boolean" ? item.reorderable : true,
      swipeEligible:
        typeof item.swipeEligible === "boolean"
          ? item.swipeEligible
          : isDefaultSwipeEligible(origin, renderKind),
      hydrationStatus,
      ...(isValidBbox(item.bbox) ? { bbox: [...item.bbox] as BboxTuple } : {}),
      style: normalizeStyle(item.style),
      provenance:
        item.provenance && typeof item.provenance === "object" ? { ...item.provenance } : {},
      payload,
      ...(item.metadata && typeof item.metadata === "object"
        ? { metadata: { ...item.metadata } }
        : {}),
      createdAt:
        typeof item.createdAt === "number" && Number.isFinite(item.createdAt)
          ? item.createdAt
          : now,
      updatedAt:
        typeof item.updatedAt === "number" && Number.isFinite(item.updatedAt)
          ? item.updatedAt
          : now,
    };
  }

  const rawOrder = Array.isArray(raw.orderedLayerIds)
    ? raw.orderedLayerIds.map((id) => stripLegacyPrefix(String(id)))
    : Object.keys(layersById);
  const orderedLayerIds = sortOrderedLayerIdsByStrata(rawOrder, layersById);

  const groupVisible: Record<LayerGroupId, boolean> = {
    ...createDefaultGroupVisibility(),
    ...(raw.groupVisible && typeof raw.groupVisible === "object" ? raw.groupVisible : {}),
  };
  const groupCollapsed: Record<LayerGroupId, boolean> = {
    ...createDefaultGroupCollapsed(),
    ...(raw.groupCollapsed && typeof raw.groupCollapsed === "object" ? raw.groupCollapsed : {}),
  };

  const rawSwipe = raw.swipe && typeof raw.swipe === "object" ? raw.swipe : createDefaultSwipeState();
  const left =
    typeof rawSwipe.leftLayerId === "string"
      ? stripLegacyPrefix(rawSwipe.leftLayerId)
      : null;
  const right =
    typeof rawSwipe.rightLayerId === "string"
      ? stripLegacyPrefix(rawSwipe.rightLayerId)
      : null;
  const validLeft = left && layersById[left] ? left : null;
  const validRight = right && layersById[right] ? right : null;

  return {
    workspaceId,
    orderedLayerIds,
    layersById,
    groupVisible,
    groupCollapsed,
    swipe: {
      active: Boolean(rawSwipe.active && validLeft && validRight && validLeft !== validRight),
      leftLayerId: validLeft,
      rightLayerId: validRight,
      splitRatio:
        typeof rawSwipe.splitRatio === "number"
          ? clamp(rawSwipe.splitRatio, 0.02, 0.98)
          : 0.5,
    },
    inspectedLayerId: null,
    probeLayerId: null,
    viewportCommand: null,
    revision: 0,
  };
}

/**
 * Parses and hydrates a persisted v2 JSON object into a `UnifiedMapLayerStoreSnapshot`.
 * Returns `null` if the payload is malformed or not schemaVersion 2.
 */
export function hydrateStoreFromPersisted(raw: unknown): UnifiedMapLayerStoreSnapshot | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Partial<PersistedUnifiedLayerStateV2>;
  if (obj.schemaVersion !== 2 || !obj.workspaces || typeof obj.workspaces !== "object") {
    return null;
  }
  const workspaces: Record<string, UnifiedWorkspaceSnapshot> = {};
  for (const [wsId, wsRaw] of Object.entries(obj.workspaces)) {
    if (!wsId.trim() || !wsRaw || typeof wsRaw !== "object") continue;
    workspaces[wsId] = hydrateWorkspaceFromPersisted(wsId as MapWorkspaceId, wsRaw);
  }
  return {
    schemaVersion: 2,
    version: 1,
    workspaces,
  };
}

function truncatePersistedForQuota(
  persisted: PersistedUnifiedLayerStateV2,
  maxBytes: number,
): PersistedUnifiedLayerStateV2 {
  const serialized = JSON.stringify(persisted);
  if (serialized.length <= maxBytes) return persisted;

  // Step 1: Strip inline GeoJSON data from unpinned layers first.
  const cloned: PersistedUnifiedLayerStateV2 = JSON.parse(serialized);
  for (const ws of Object.values(cloned.workspaces)) {
    for (const layer of ws.layers) {
      if (!layer.pinned && layer.payload.renderKind === "geojson_vector" && layer.payload.data) {
        layer.payload.data = null;
        if (layer.provenance.filePath) layer.requiresReattach = true;
      }
    }
  }
  if (JSON.stringify(cloned).length <= maxBytes) return cloned;

  // Step 2: Drop oldest unpinned layers across workspaces until under budget.
  for (const ws of Object.values(cloned.workspaces)) {
    const pinned = ws.layers.filter((l) => l.pinned || !l.removable);
    ws.layers = pinned;
    const kept = new Set(pinned.map((l) => l.id));
    ws.orderedLayerIds = ws.orderedLayerIds.filter((id) => kept.has(id));
    if (ws.swipe.leftLayerId && !kept.has(ws.swipe.leftLayerId)) {
      ws.swipe.leftLayerId = null;
      ws.swipe.active = false;
    }
    if (ws.swipe.rightLayerId && !kept.has(ws.swipe.rightLayerId)) {
      ws.swipe.rightLayerId = null;
      ws.swipe.active = false;
    }
  }
  return cloned;
}

export interface DebouncedPersistenceController {
  scheduleSave(snapshot: UnifiedMapLayerStoreSnapshot): void;
  flush(snapshot?: UnifiedMapLayerStoreSnapshot): boolean;
  load(): UnifiedMapLayerStoreSnapshot | null;
  clear(): void;
  dispose(): void;
}

/**
 * Creates a debounced, quota-safe persistence controller backed by any
 * `StorageAdapter` (defaults to `window.localStorage` when available).
 */
export function createDebouncedPersistenceController(options?: {
  storage?: StorageAdapter | null;
  storageKey?: string;
  debounceMs?: number;
  maxBytes?: number;
}): DebouncedPersistenceController {
  const storage =
    options?.storage !== undefined ? options.storage : getDefaultBrowserStorage();
  const storageKey = options?.storageKey ?? UNIFIED_MAP_LAYERS_STORAGE_KEY;
  const debounceMs = options?.debounceMs ?? DEFAULT_PERSIST_DEBOUNCE_MS;
  const maxBytes = options?.maxBytes ?? DEFAULT_MAX_STORAGE_BYTES;

  let timer: ReturnType<typeof setTimeout> | null = null;
  let pendingSnapshot: UnifiedMapLayerStoreSnapshot | null = null;

  const writeNow = (snapshot: UnifiedMapLayerStoreSnapshot): boolean => {
    if (!storage) return false;
    const persisted = dehydrateStoreSnapshot(snapshot);
    const bounded = truncatePersistedForQuota(persisted, maxBytes);
    try {
      storage.setItem(storageKey, JSON.stringify(bounded));
      return true;
    } catch {
      // QuotaExceededError fallback: retry with pinned/essential layers only.
      try {
        const aggressive = truncatePersistedForQuota(bounded, Math.floor(maxBytes / 4));
        storage.setItem(storageKey, JSON.stringify(aggressive));
        return true;
      } catch {
        return false;
      }
    }
  };

  return {
    scheduleSave(snapshot: UnifiedMapLayerStoreSnapshot): void {
      if (!storage) return;
      pendingSnapshot = snapshot;
      if (debounceMs <= 0) {
        pendingSnapshot = null;
        writeNow(snapshot);
        return;
      }
      if (timer !== null) {
        clearTimeout(timer);
      }
      timer = setTimeout(() => {
        timer = null;
        const toWrite = pendingSnapshot;
        pendingSnapshot = null;
        if (toWrite) writeNow(toWrite);
      }, debounceMs);
    },

    flush(snapshot?: UnifiedMapLayerStoreSnapshot): boolean {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      const target = snapshot ?? pendingSnapshot;
      pendingSnapshot = null;
      if (!target) return false;
      return writeNow(target);
    },

    load(): UnifiedMapLayerStoreSnapshot | null {
      if (!storage) return null;
      try {
        const rawText = storage.getItem(storageKey);
        if (!rawText) return null;
        const parsed: unknown = JSON.parse(rawText);
        return hydrateStoreFromPersisted(parsed);
      } catch {
        return null;
      }
    },

    clear(): void {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      pendingSnapshot = null;
      if (!storage) return;
      try {
        storage.removeItem(storageKey);
      } catch {
        // Ignore storage removal errors.
      }
    },

    dispose(): void {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      pendingSnapshot = null;
    },
  };
}
