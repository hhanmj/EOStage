/**
 * EOStage v0.2.0 — Versioned Per-Workspace Persistence (`eostage.unifiedMapLayers.v2`).
 *
 * Pure framework-agnostic dehydration, hydration, and debounced quota-safe
 * persistence controller. Strips transient `blob:` URLs, oversized inline
 * `data:` URLs (>32 KB or backed by a durable file/tile source), oversized
 * GeoJSON payloads (>256 KB), oversized metadata blobs (>32 KB), and ephemeral
 * search footprint collections (>500 features) while preserving durable style,
 * ordering, group collapse, and file provenance for lazy reattachment.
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
  enforceSystemSlotConstraints,
  isDefaultSwipeEligible,
  isValidAnchorId,
  sortOrderedLayerIdsByStrata,
} from "./unifiedZOrder.ts";

export const UNIFIED_MAP_LAYERS_STORAGE_KEY = "eostage.unifiedMapLayers.v2" as const;
export const MAX_PERSISTED_GEOJSON_BYTES = 256 * 1024;
export const MAX_INLINE_DATA_URL_BYTES = 32 * 1024;
export const MAX_PERSISTED_METADATA_BYTES = 32 * 1024;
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

function isDataUrl(url: unknown): boolean {
  return typeof url === "string" && /^data:/i.test(url.trim());
}

function estimateStringByteLength(value: string): number {
  if (!value) return 0;
  if (typeof TextEncoder !== "undefined") {
    return new TextEncoder().encode(value).length;
  }
  return value.length * 2;
}

function estimateJsonByteLength(value: unknown): number {
  try {
    const serialized = JSON.stringify(value);
    if (!serialized) return 0;
    return estimateStringByteLength(serialized);
  } catch {
    return Number.POSITIVE_INFINITY;
  }
}

function shouldStripDataUrl(url: unknown, hasDurableSource: boolean): boolean {
  if (!isDataUrl(url)) return false;
  if (hasDurableSource) return true;
  return estimateStringByteLength(url as string) > MAX_INLINE_DATA_URL_BYTES;
}

function stripLegacyPrefix(rawId: string): string {
  let id = rawId;
  while (id.startsWith("gee:") && id.length > 4) {
    id = id.slice(4);
  }
  return id;
}

/**
 * Normalizes workspace IDs with 100% parity to legacy workspace bucketing:
 * preserves arbitrary non-empty namespaces while rejecting empty strings and
 * bare empty-suffix prefixes (`agent:`, `insar:`, `session:`).
 */
export function normalizeUnifiedWorkspaceId(
  workspaceId?: MapWorkspaceId | string | null,
): MapWorkspaceId {
  const raw = typeof workspaceId === "string" ? workspaceId.trim() : "";
  if (!raw || raw === "manual") return "manual";
  if (/^(?:agent|insar|session):$/i.test(raw)) return "manual";
  return raw as MapWorkspaceId;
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

function sanitizePersistedMetadata(
  raw: Record<string, unknown> | undefined,
): Record<string, unknown> | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return undefined;
  const safe = toJsonSafeObject(raw);
  const cleaned: Record<string, unknown> = {};

  for (const [key, val] of Object.entries(safe)) {
    if (typeof val === "string") {
      if (isBlobUrl(val)) continue;
      if (isDataUrl(val) && (key === "legacyPreviewDataUrl" || estimateStringByteLength(val) > MAX_INLINE_DATA_URL_BYTES)) {
        continue;
      }
    }
    cleaned[key] = val;
  }

  if (estimateJsonByteLength(cleaned) <= MAX_PERSISTED_METADATA_BYTES) {
    return Object.keys(cleaned).length > 0 ? cleaned : undefined;
  }

  // Drop largest entries first until metadata fits within MAX_PERSISTED_METADATA_BYTES.
  const sizedEntries = Object.entries(cleaned)
    .map(([k, v]) => ({ key: k, bytes: estimateJsonByteLength(v) }))
    .sort((a, b) => b.bytes - a.bytes);

  for (const entry of sizedEntries) {
    delete cleaned[entry.key];
    if (estimateJsonByteLength(cleaned) <= MAX_PERSISTED_METADATA_BYTES) {
      break;
    }
  }

  return Object.keys(cleaned).length > 0 ? cleaned : undefined;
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

export const RESERVED_EPHEMERAL_LAYER_IDS: ReadonlySet<string> = new Set([
  "aoi:active",
  "workbench:scene-footprints",
  "geodata:active",
  "local:pmtiles",
  "xyz:tile-coverage-extent",
]);

const RESERVED_EPHEMERAL_PREFIXES: readonly string[] = [
  "multisource-overlay:",
  "agent:",
  "preview:",
  "transient:",
  "system:",
];

/**
 * Returns true when a layer ID belongs to WorkbenchMap's reserved derived,
 * transient, or system overlay namespaces (even on legacy snapshots lacking
 * `metadata.derivedByWorkbenchMap`).
 */
export function isReservedEphemeralLayerId(rawId: string): boolean {
  const id = stripLegacyPrefix(rawId.trim());
  return (
    RESERVED_EPHEMERAL_LAYER_IDS.has(id) ||
    RESERVED_EPHEMERAL_PREFIXES.some((prefix) => id.startsWith(prefix))
  );
}

/**
 * Returns true when a layer is runtime-derived, transient, or system chrome
 * managed by `WorkbenchMap` and must never be persisted to storage or copied
 * across workspaces.
 */
export function isEphemeralUnifiedLayer(layer: {
  id: string;
  metadata?: Record<string, unknown>;
}): boolean {
  return (
    layer.metadata?.derivedByWorkbenchMap === true ||
    layer.metadata?.ephemeral === true ||
    isReservedEphemeralLayerId(layer.id)
  );
}

/**
 * Dehydrates a single `UnifiedMapLayer` into a JSON-safe `PersistedLayerRecord`.
 * Returns `null` if the layer is ephemeral and should not be persisted (e.g.,
 * runtime-derived/transient/system layers or large `search_footprint` arrays > 500 features).
 */
export function dehydrateLayer(layer: UnifiedMapLayer): PersistedLayerRecord | null {
  if (isEphemeralUnifiedLayer(layer)) {
    return null;
  }
  let requiresReattach = layer.hydrationStatus === "pending_reattach";
  const hasFilePath = Boolean(layer.provenance.filePath);
  let payload: LayerRenderPayload;

  switch (layer.payload.renderKind) {
    case "cog_image": {
      const hasTileTemplate = Boolean(
        layer.payload.tileUrlTemplate &&
          !isBlobUrl(layer.payload.tileUrlTemplate) &&
          !isDataUrl(layer.payload.tileUrlTemplate),
      );
      const strippedBlob = isBlobUrl(layer.payload.imageUrl);
      const strippedData = shouldStripDataUrl(
        layer.payload.imageUrl,
        hasFilePath || hasTileTemplate,
      );
      if (strippedBlob || (strippedData && hasFilePath && !hasTileTemplate)) {
        requiresReattach = true;
      }
      payload = {
        ...layer.payload,
        imageUrl: strippedBlob || strippedData ? undefined : layer.payload.imageUrl,
      };
      break;
    }
    case "hillshade_mdow": {
      const hasTileTemplate = Boolean(
        layer.payload.tileUrlTemplate &&
          !isBlobUrl(layer.payload.tileUrlTemplate) &&
          !isDataUrl(layer.payload.tileUrlTemplate),
      );
      const strippedBlob = isBlobUrl(layer.payload.imageUrl);
      const strippedData = shouldStripDataUrl(
        layer.payload.imageUrl,
        hasFilePath || hasTileTemplate,
      );
      if (strippedBlob || (strippedData && hasFilePath && !hasTileTemplate)) {
        requiresReattach = true;
      }
      payload = {
        ...layer.payload,
        imageUrl: strippedBlob || strippedData ? undefined : layer.payload.imageUrl,
      };
      break;
    }
    case "xyz_tile": {
      const strippedTile =
        isBlobUrl(layer.payload.tileUrlTemplate) ||
        shouldStripDataUrl(layer.payload.tileUrlTemplate, hasFilePath);
      const hasTileTemplate = Boolean(layer.payload.tileUrlTemplate) && !strippedTile;
      const strippedPreview =
        isBlobUrl(layer.payload.previewDataUrl) ||
        shouldStripDataUrl(layer.payload.previewDataUrl, hasFilePath || hasTileTemplate);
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
        if (hasFilePath) {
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
        const aoiBytes = layer.payload.aoiGeometry
          ? estimateJsonByteLength(layer.payload.aoiGeometry)
          : 0;
        payload = {
          ...layer.payload,
          data: layer.payload.data ? toJsonSafeObject(layer.payload.data) : null,
          aoiGeometry:
            layer.payload.aoiGeometry && aoiBytes <= MAX_PERSISTED_GEOJSON_BYTES
              ? toJsonSafeObject(layer.payload.aoiGeometry)
              : null,
        };
      }
      break;
    }
    case "deck_overlay": {
      if (hasFilePath || layer.provenance.mintpyWorkspaceDir) {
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

  // Local file-backed rasters with stripped handles always reattach lazily.
  if (
    hasFilePath &&
    (layer.origin === "local_file" ||
      layer.origin === "open_science" ||
      layer.origin === "insar_product") &&
    ((payload.renderKind === "cog_image" && !payload.imageUrl && !payload.tileUrlTemplate) ||
      (payload.renderKind === "hillshade_mdow" && !payload.imageUrl && !payload.tileUrlTemplate))
  ) {
    requiresReattach = true;
  }

  const sanitizedMetadata = sanitizePersistedMetadata(layer.metadata);

  return {
    id: stripLegacyPrefix(layer.id),
    origin: layer.origin,
    renderKind: payload.renderKind,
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
    ...(sanitizedMetadata ? { metadata: sanitizedMetadata } : {}),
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
    const keptById = new Map<string, PersistedLayerRecord>();

    for (const id of ws.orderedLayerIds) {
      const layer = ws.layersById[id];
      if (!layer) continue;
      const dehydrated = dehydrateLayer(layer);
      if (!dehydrated) continue;
      persistedLayers.push(dehydrated);
      keptById.set(dehydrated.id, dehydrated);
    }

    const leftCandidate = ws.swipe.leftLayerId ? stripLegacyPrefix(ws.swipe.leftLayerId) : null;
    const rightCandidate = ws.swipe.rightLayerId ? stripLegacyPrefix(ws.swipe.rightLayerId) : null;
    const left = leftCandidate && keptById.get(leftCandidate)?.swipeEligible ? leftCandidate : null;
    const right = rightCandidate && keptById.get(rightCandidate)?.swipeEligible ? rightCandidate : null;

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

function normalizeStyle(raw: unknown, isAoi = false): LayerStyleSpec {
  const s = (raw && typeof raw === "object" && !Array.isArray(raw) ? raw : {}) as Partial<LayerStyleSpec>;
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
    typeof s.referenceLatLon[0] === "number" &&
    typeof s.referenceLatLon[1] === "number" &&
    Number.isFinite(s.referenceLatLon[0]) &&
    Number.isFinite(s.referenceLatLon[1])
      ? { referenceLatLon: [s.referenceLatLon[0], s.referenceLatLon[1]] as [number, number] }
      : {}),
    ...(typeof s.strokeColor === "string" ? { strokeColor: s.strokeColor } : {}),
    ...(typeof s.strokeWidth === "number" && Number.isFinite(s.strokeWidth)
      ? { strokeWidth: s.strokeWidth }
      : {}),
    ...(typeof s.fillColor === "string" ? { fillColor: s.fillColor } : {}),
    ...(isAoi
      ? { fillOpacity: 0 }
      : typeof s.fillOpacity === "number" && Number.isFinite(s.fillOpacity)
        ? { fillOpacity: clamp(s.fillOpacity, 0, 1) }
        : {}),
    ...(typeof s.pointRadius === "number" && Number.isFinite(s.pointRadius)
      ? { pointRadius: s.pointRadius }
      : {}),
    ...(s.legend && typeof s.legend === "object" && !Array.isArray(s.legend)
      ? { legend: { ...s.legend } }
      : {}),
  };
}

function buildFallbackPayloadForRenderKind(
  renderKind: LayerRenderKind,
  id: string,
  bbox?: BboxTuple,
): LayerRenderPayload {
  switch (renderKind) {
    case "xyz_tile":
      return { renderKind: "xyz_tile", tileUrlTemplate: "", ...(bbox ? { bounds: bbox } : {}) };
    case "cog_image":
      return { renderKind: "cog_image", bounds: bbox ?? [0, 0, 0, 0] };
    case "hillshade_mdow":
      return { renderKind: "hillshade_mdow", ...(bbox ? { bounds: bbox } : {}) };
    case "geojson_vector":
      return { renderKind: "geojson_vector", data: null };
    case "pmtiles_vector":
      return { renderKind: "pmtiles_vector", pmtilesUrl: "", ...(bbox ? { bounds: bbox } : {}) };
    case "deck_overlay":
      return {
        renderKind: "deck_overlay",
        deckLayerId: id,
        deckLayerType: "ScatterplotLayer",
        deckProps: {},
      };
    case "aoi_outline":
      return { renderKind: "aoi_outline", geojson: null, ...(bbox ? { bbox } : {}) };
    case "terrain_dem":
      return { renderKind: "terrain_dem", demUrlTemplate: "" };
  }
}

function normalizeBooleanGroupMap(
  raw: unknown,
  defaults: Record<LayerGroupId, boolean>,
): Record<LayerGroupId, boolean> {
  const result: Record<LayerGroupId, boolean> = { ...defaults };
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return result;
  }
  const candidate = raw as Record<string, unknown>;
  for (const groupId of LAYER_GROUP_IDS) {
    if (typeof candidate[groupId] === "boolean") {
      result[groupId] = candidate[groupId] as boolean;
    }
  }
  return result;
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
    if (
      isEphemeralUnifiedLayer({
        id,
        metadata:
          item.metadata && typeof item.metadata === "object" && !Array.isArray(item.metadata)
            ? (item.metadata as Record<string, unknown>)
            : undefined,
      })
    ) {
      continue;
    }
    const origin: LayerOrigin = VALID_ORIGINS.has(item.origin)
      ? item.origin
      : "local_file";
    const bbox = isValidBbox(item.bbox) ? ([...item.bbox] as BboxTuple) : undefined;

    // Enforce invariant: layer.renderKind === layer.payload.renderKind
    const hasValidPayload =
      Boolean(item.payload) &&
      typeof item.payload === "object" &&
      !Array.isArray(item.payload) &&
      VALID_RENDER_KINDS.has(item.payload.renderKind);
    const declaredRenderKind: LayerRenderKind = VALID_RENDER_KINDS.has(item.renderKind)
      ? item.renderKind
      : "cog_image";
    const payload: LayerRenderPayload = hasValidPayload
      ? (item.payload as LayerRenderPayload)
      : buildFallbackPayloadForRenderKind(declaredRenderKind, id, bbox);
    const renderKind: LayerRenderKind = payload.renderKind;

    const isPlaceLabels =
      payload.renderKind === "xyz_tile" ? Boolean(payload.isPlaceLabels) : false;
    const candidateGroupId = VALID_GROUPS.has(item.groupId) ? item.groupId : undefined;
    const candidateZSlot = isValidAnchorId(item.zSlot) ? item.zSlot : undefined;
    const { groupId, zSlot } = enforceSystemSlotConstraints(
      origin,
      renderKind,
      candidateGroupId,
      candidateZSlot,
      { isPlaceLabels },
    );

    const isSystemLocked = origin === "aoi_boundary" || origin === "xyz_basemap";
    const isAoi = origin === "aoi_boundary" || renderKind === "aoi_outline";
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
      removable: typeof item.removable === "boolean" ? item.removable : !isSystemLocked,
      reorderable: typeof item.reorderable === "boolean" ? item.reorderable : !isSystemLocked,
      swipeEligible:
        typeof item.swipeEligible === "boolean"
          ? item.swipeEligible
          : isDefaultSwipeEligible(origin, renderKind),
      hydrationStatus,
      ...(bbox ? { bbox } : {}),
      style: normalizeStyle(item.style, isAoi),
      provenance:
        item.provenance && typeof item.provenance === "object" && !Array.isArray(item.provenance)
          ? { ...item.provenance }
          : {},
      payload,
      ...(item.metadata && typeof item.metadata === "object" && !Array.isArray(item.metadata)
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
    ? raw.orderedLayerIds
        .filter((id): id is string => typeof id === "string" && id.trim().length > 0)
        .map((id) => stripLegacyPrefix(id.trim()))
    : Object.keys(layersById);
  const orderedLayerIds = sortOrderedLayerIdsByStrata(rawOrder, layersById);

  const groupVisible = normalizeBooleanGroupMap(
    raw.groupVisible,
    createDefaultGroupVisibility(),
  );
  const groupCollapsed = normalizeBooleanGroupMap(
    raw.groupCollapsed,
    createDefaultGroupCollapsed(),
  );

  const rawSwipe =
    raw.swipe && typeof raw.swipe === "object" && !Array.isArray(raw.swipe)
      ? raw.swipe
      : createDefaultSwipeState();
  const left =
    typeof rawSwipe.leftLayerId === "string"
      ? stripLegacyPrefix(rawSwipe.leftLayerId)
      : null;
  const right =
    typeof rawSwipe.rightLayerId === "string"
      ? stripLegacyPrefix(rawSwipe.rightLayerId)
      : null;
  const validLeft = left && layersById[left]?.swipeEligible ? left : null;
  const validRight = right && layersById[right]?.swipeEligible ? right : null;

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
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const obj = raw as Partial<PersistedUnifiedLayerStateV2>;
  if (
    obj.schemaVersion !== 2 ||
    !obj.workspaces ||
    typeof obj.workspaces !== "object" ||
    Array.isArray(obj.workspaces)
  ) {
    return null;
  }
  const workspaces: Record<string, UnifiedWorkspaceSnapshot> = {};
  for (const [wsId, wsRaw] of Object.entries(obj.workspaces)) {
    if (!wsRaw || typeof wsRaw !== "object" || Array.isArray(wsRaw)) continue;
    const normalizedWsId = normalizeUnifiedWorkspaceId(wsId);
    workspaces[normalizedWsId] = hydrateWorkspaceFromPersisted(normalizedWsId, wsRaw);
  }
  return {
    schemaVersion: 2,
    version: 1,
    workspaces,
  };
}

function stripHeavyFieldsFromLayer(layer: PersistedLayerRecord, stripMetadata: boolean): void {
  const hasFilePath = Boolean(layer.provenance.filePath);

  switch (layer.payload.renderKind) {
    case "geojson_vector":
      if (layer.payload.data) {
        layer.payload.data = null;
        if (hasFilePath) layer.requiresReattach = true;
      }
      if (layer.payload.aoiGeometry) {
        layer.payload.aoiGeometry = null;
      }
      break;
    case "aoi_outline":
      if (layer.payload.geojson) {
        layer.payload.geojson = null;
      }
      break;
    case "cog_image":
      if (isDataUrl(layer.payload.imageUrl)) {
        layer.payload.imageUrl = undefined;
        if (hasFilePath && !layer.payload.tileUrlTemplate) layer.requiresReattach = true;
      }
      break;
    case "hillshade_mdow":
      if (isDataUrl(layer.payload.imageUrl)) {
        layer.payload.imageUrl = undefined;
        if (hasFilePath && !layer.payload.tileUrlTemplate) layer.requiresReattach = true;
      }
      break;
    case "xyz_tile":
      if (isDataUrl(layer.payload.previewDataUrl)) {
        layer.payload.previewDataUrl = undefined;
      }
      break;
    case "deck_overlay":
      if (stripMetadata && Object.keys(layer.payload.deckProps).length > 0) {
        layer.payload.deckProps = {};
        if (hasFilePath || layer.provenance.mintpyWorkspaceDir) layer.requiresReattach = true;
      }
      break;
    case "pmtiles_vector":
    case "terrain_dem":
      break;
  }

  if (stripMetadata && layer.metadata) {
    delete layer.metadata;
  }
}

function truncatePersistedForQuota(
  persisted: PersistedUnifiedLayerStateV2,
  maxBytes: number,
): PersistedUnifiedLayerStateV2 {
  if (estimateJsonByteLength(persisted) <= maxBytes) return persisted;

  const cloned: PersistedUnifiedLayerStateV2 = JSON.parse(JSON.stringify(persisted));

  // Tier 1: Strip inline GeoJSON, inline data: URLs, and metadata from unpinned layers first.
  for (const ws of Object.values(cloned.workspaces)) {
    for (const layer of ws.layers) {
      if (!layer.pinned) {
        stripHeavyFieldsFromLayer(layer, true);
      }
    }
  }
  if (estimateJsonByteLength(cloned) <= maxBytes) return cloned;

  // Tier 2: Drop unpinned removable layers incrementally, oldest-first (createdAt ascending).
  const dropCandidates: Array<{ wsKey: string; layerId: string; createdAt: number }> = [];
  for (const [wsKey, ws] of Object.entries(cloned.workspaces)) {
    for (const layer of ws.layers) {
      if (!layer.pinned && layer.removable) {
        dropCandidates.push({
          wsKey,
          layerId: layer.id,
          createdAt: Number.isFinite(layer.createdAt) ? layer.createdAt : 0,
        });
      }
    }
  }
  dropCandidates.sort((a, b) => {
    if (a.createdAt !== b.createdAt) return a.createdAt - b.createdAt;
    if (a.wsKey !== b.wsKey) return a.wsKey.localeCompare(b.wsKey);
    return a.layerId.localeCompare(b.layerId);
  });

  for (const candidate of dropCandidates) {
    const ws = cloned.workspaces[candidate.wsKey];
    if (!ws) continue;
    ws.layers = ws.layers.filter((l) => l.id !== candidate.layerId);
    ws.orderedLayerIds = ws.orderedLayerIds.filter((id) => id !== candidate.layerId);
    if (ws.swipe.leftLayerId === candidate.layerId) {
      ws.swipe.leftLayerId = null;
      ws.swipe.active = false;
    }
    if (ws.swipe.rightLayerId === candidate.layerId) {
      ws.swipe.rightLayerId = null;
      ws.swipe.active = false;
    }
    if (estimateJsonByteLength(cloned) <= maxBytes) return cloned;
  }

  // Tier 3 (Emergency quota tier): Strip inline data: URLs, inline GeoJSON, and
  // non-essential metadata on remaining/pinned layers while preserving IDs,
  // ordering, style, and provenance paths so QuotaExceededError recovery succeeds.
  for (const ws of Object.values(cloned.workspaces)) {
    for (const layer of ws.layers) {
      stripHeavyFieldsFromLayer(layer, true);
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
      // QuotaExceededError fallback: shrink aggressively into emergency tier.
      try {
        const currentBytes = estimateJsonByteLength(bounded);
        const retryBudget = Math.min(
          Math.floor(maxBytes / 4),
          Math.max(256, Math.floor(currentBytes / 2)),
        );
        const aggressive = truncatePersistedForQuota(bounded, retryBudget);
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
