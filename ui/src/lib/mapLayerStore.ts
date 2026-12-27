import type { Bbox } from "./bridge.ts";
import {
  clearUnpinned as clearRegistryUnpinned,
  copyWorkspaceTo as copyRegistryWorkspaceTo,
  migrateWorkspace as migrateRegistryWorkspace,
  registerLayer as registerRegistryLayer,
  removeLayer as removeRegistryLayer,
  resetMapLayerRegistryForTest,
  resetWorkspace as resetRegistryWorkspace,
  setOpacity as setRegistryOpacity,
  setPinned as setRegistryPinned,
  setSwipeState as setRegistrySwipeState,
  setVisibility as setRegistryVisibility,
  syncWorkspaceLayerOrder as syncRegistryWorkspaceLayerOrder,
  truncateWorkspaceFromSeq as truncateRegistryWorkspaceFromSeq,
  updateLayer as updateRegistryLayer,
} from "./mapLayers/mapLayerRegistry.ts";
import { legacyCloudLayerToRegistryInput } from "./mapLayers/legacyAdapters.ts";
import type { MapWorkspaceId } from "./mapLayers/types.ts";

export type { MapWorkspaceId };

export type MapLayerGroup = "overlay" | "vector";

export type MapLayerPersistence = "system" | "ephemeral" | "persistent";

export type MapLayerKind =
  | "aoi"
  | "scene_footprint"
  | "preview"
  | "dem_geodata"
  | "local_artifact"
  | "agent_synced"
  | "gee_raster"
  | "gee_vector"
  | "basemap"
  | "place_labels"
  | "terrain"
  | "external_raster"
  | "external_vector";

export type MapLayerOrigin =
  | "aoi"
  | "workbench"
  | "preview"
  | "geodata"
  | "local"
  | "agent"
  | "gee"
  | "geo_compute"
  | "external";

export interface MapLayerLegendItem {
  label: string;
  color: string;
}

export interface MapLayerContinuousLegend {
  min: number;
  max: number;
  unit?: string;
  palette: string[];
}

export interface MapLayerLegendSpec {
  items?: MapLayerLegendItem[];
  continuous?: MapLayerContinuousLegend;
}

export interface MapLayerSourceRef {
  bbox?: Bbox | null;
  tileUrlTemplate?: string | null;
  imageUrl?: string | null;
  geojson?: unknown | null;
  maxZoom?: number;
  attribution?: string;
  sceneId?: string | null;
  agentLayerId?: string | null;
  geeLayerId?: string | null;
  externalProviderId?: string | null;
}

export interface MapLayerRecord {
  id: string;
  workspaceId: MapWorkspaceId;
  kind: MapLayerKind;
  group: MapLayerGroup;
  origin: MapLayerOrigin;
  title: string;
  subtitle?: string;
  persistence: MapLayerPersistence;
  visible: boolean;
  opacity: number;
  pinned: boolean;
  removable: boolean;
  reorderable: boolean;
  swipeEligible: boolean;
  status: "ready" | "loading" | "error";
  errorMessage?: string | null;
  capabilities: { flat: boolean; globe: boolean };
  legend: MapLayerLegendSpec;
  source: MapLayerSourceRef;
  /** True when registered via the declarative external overlay API rather than derived props. */
  external?: boolean;
}

export type DerivedMapLayerInput = Omit<MapLayerRecord, "workspaceId" | "external"> & {
  /** When true, the derived `visible` flag is authoritative on every sync (state-driven
   * system layers such as basemap, place labels and 3D terrain follow workbench state). */
  authoritativeVisible?: boolean;
};

/**
 * Declarative extension contract for future overlays (e.g. InSAR LOS velocity,
 * coherence, deformation time-series, or auxiliary vector overlays) so new
 * modules plug into the unified store and 2D/3D renderers without editing
 * WorkbenchMap internals.
 */
export interface ExternalMapLayerDescriptor {
  id: string;
  providerId: string;
  kind: "external_raster" | "external_vector";
  group?: MapLayerGroup;
  title: string;
  subtitle?: string;
  persistence?: MapLayerPersistence;
  visible?: boolean;
  opacity?: number;
  pinned?: boolean;
  removable?: boolean;
  reorderable?: boolean;
  swipeEligible?: boolean;
  status?: "ready" | "loading" | "error";
  errorMessage?: string | null;
  capabilities?: { flat: boolean; globe: boolean };
  legend?: MapLayerLegendSpec;
  source: Omit<MapLayerSourceRef, "externalProviderId">;
}

export interface MapSwipeState {
  enabled: boolean;
  leftLayerId: string | null;
  rightLayerId: string | null;
  positionPct: number;
}

export interface MapViewportCommand {
  nonce: number;
  bbox: Bbox;
  layerId?: string;
}

export interface CloudMapLayerItem {
  id: string;
  title: string;
  datasetId: string;
  operation: string;
  sourceKind?: "gee" | "local_raster" | "local_vector" | "geo_compute";
  localPath?: string | null;
  aoiGeometry?: Record<string, unknown> | null;
  aoiGeometryDeferred?: boolean;
  bbox: [number, number, number, number];
  visible: boolean;
  opacity: number;
  pinned: boolean;
  tileUrlTemplate?: string | null;
  previewDataUrl?: string | null;
  vectorGeoJson?: Record<string, any> | null;
  visMin: number;
  visMax: number;
  palette: string[];
  unit: string;
  stats?: Record<string, any>;
  /** Event sequence in an Agent session that created this cloud/analysis layer (for atomic turn-revert). */
  createdAtEventSeq?: number | null;
  /** Originating session artifact ID when hydrated from session-scoped artifact storage. */
  artifactId?: string | null;
}

export interface CloudSwipeState {
  enabled: boolean;
  positionPct: number;
  leftLayerId: string | null;
  rightLayerId: string | null;
}

export interface CloudZoomTarget {
  bbox: [number, number, number, number];
  nonce: number;
  sourceKind?: CloudMapLayerItem["sourceKind"];
}

export interface CloudLayerStoreSnapshot {
  layers: CloudMapLayerItem[];
  swipe: CloudSwipeState;
  zoomTarget: CloudZoomTarget | null;
}

export interface MapWorkspaceLayerState {
  workspaceId: MapWorkspaceId;
  orderedLayerIds: string[];
  layersById: Record<string, MapLayerRecord>;
  groupVisible: Record<MapLayerGroup, boolean>;
  swipe: MapSwipeState;
  viewportCommand: MapViewportCommand | null;
  cloud: CloudLayerStoreSnapshot;
  revision: number;
}

export interface MapLayerStoreSnapshot {
  schemaVersion: 1;
  workspaces: Record<string, MapWorkspaceLayerState>;
}

export interface RenderableMapLayer extends MapLayerRecord {
  /** Bottom-up rank (0 = lowest content layer). */
  renderRank: number;
  /** Resolved 2D Leaflet zIndex anchored safely between basemap (200) and AOI (635). */
  renderZIndex: number;
}

const EMPTY_CLOUD_SWIPE_STATE: CloudSwipeState = Object.freeze({
  enabled: false,
  positionPct: 50,
  leftLayerId: null,
  rightLayerId: null,
});

const EMPTY_CLOUD_SNAPSHOT: CloudLayerStoreSnapshot = Object.freeze({
  layers: [],
  swipe: EMPTY_CLOUD_SWIPE_STATE,
  zoomTarget: null,
});

function createEmptyCloudSnapshot(): CloudLayerStoreSnapshot {
  return {
    layers: [],
    swipe: { ...EMPTY_CLOUD_SWIPE_STATE },
    zoomTarget: null,
  };
}

function deepCloneValue<T>(value: T): T {
  if (value === null || value === undefined || typeof value !== "object") {
    return value;
  }
  if (typeof structuredClone === "function") {
    try {
      return structuredClone(value);
    } catch {
      // Fallback to manual recursive clone if a non-cloneable field appears
    }
  }
  if (Array.isArray(value)) {
    return value.map((item) => deepCloneValue(item)) as unknown as T;
  }
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
    out[k] = deepCloneValue(v);
  }
  return out as T;
}

export function deepCloneCloudLayer(layer: CloudMapLayerItem): CloudMapLayerItem {
  return deepCloneValue(layer);
}

function reconcileCloudSwipe(
  swipe: CloudSwipeState,
  layers: readonly CloudMapLayerItem[],
): CloudSwipeState {
  const validIds = new Set(layers.map((l) => l.id));
  const nextLeft = swipe.leftLayerId && validIds.has(swipe.leftLayerId) ? swipe.leftLayerId : null;
  const nextRight =
    swipe.rightLayerId && validIds.has(swipe.rightLayerId) ? swipe.rightLayerId : null;
  const enabled = Boolean(swipe.enabled && nextLeft && nextRight && nextLeft !== nextRight);
  if (
    nextLeft === swipe.leftLayerId &&
    nextRight === swipe.rightLayerId &&
    enabled === swipe.enabled
  ) {
    return swipe;
  }
  return {
    ...swipe,
    leftLayerId: nextLeft,
    rightLayerId: nextRight,
    enabled,
  };
}

function clamp(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min;
  return Math.max(min, Math.min(max, value));
}

const GEE_LAYER_ID_PREFIX = "gee:";

function cloudIdFromMapLayerId(layerId: string | null | undefined): string | null {
  if (!layerId || !layerId.startsWith(GEE_LAYER_ID_PREFIX)) return null;
  const id = layerId.slice(GEE_LAYER_ID_PREFIX.length);
  return id.length > 0 ? id : null;
}

function mapLayerIdFromCloudId(cloudId: string | null | undefined): string | null {
  if (!cloudId) return null;
  return cloudId.startsWith(GEE_LAYER_ID_PREFIX)
    ? cloudId
    : `${GEE_LAYER_ID_PREFIX}${cloudId}`;
}

function isGeeMapLayerId(layerId: string | null | undefined): boolean {
  return Boolean(layerId && layerId.startsWith(GEE_LAYER_ID_PREFIX));
}

function sameMapSwipe(a: MapSwipeState, b: MapSwipeState): boolean {
  return (
    a.enabled === b.enabled &&
    a.leftLayerId === b.leftLayerId &&
    a.rightLayerId === b.rightLayerId &&
    a.positionPct === b.positionPct
  );
}

function sameCloudSwipe(a: CloudSwipeState, b: CloudSwipeState): boolean {
  return (
    a.enabled === b.enabled &&
    a.leftLayerId === b.leftLayerId &&
    a.rightLayerId === b.rightLayerId &&
    a.positionPct === b.positionPct
  );
}

/**
 * Keeps `workspace.swipe` (generic map-layer panel) and `workspace.cloud.swipe`
 * (GEE layer stack HUD / cloud renderer) as two views over one swipe state.
 *
 * - A change in `workspace.swipe` rewrites `cloud.swipe` from its `gee:<id>` slots;
 *   when neither side is a GEE cloud layer `cloud.swipe.enabled` is cleared (the
 *   both-null case that used to be skipped).
 * - A change in `cloud.swipe` (auto-hydrated dual swipe or GeeLayerStackHud edits)
 *   rewrites the matching `gee:<id>` slots in `workspace.swipe`, so
 *   GisLayerManagerPanel always shows the same L/R pair.
 */
function synchronizeDualSwipeStates(
  current: MapWorkspaceLayerState,
  next: MapWorkspaceLayerState,
): MapWorkspaceLayerState {
  const swipeChanged = !sameMapSwipe(current.swipe, next.swipe);
  const cloudSwipeChanged = !sameCloudSwipe(current.cloud.swipe, next.cloud.swipe);
  if (!swipeChanged || !cloudSwipeChanged) {
    if (swipeChanged) {
      const leftCloudId = cloudIdFromMapLayerId(next.swipe.leftLayerId);
      const rightCloudId = cloudIdFromMapLayerId(next.swipe.rightLayerId);
      const nextCloudSwipe: CloudSwipeState = {
        enabled: Boolean(
          next.swipe.enabled && leftCloudId && rightCloudId && leftCloudId !== rightCloudId,
        ),
        positionPct: next.swipe.positionPct,
        leftLayerId: leftCloudId,
        rightLayerId: rightCloudId,
      };
      if (sameCloudSwipe(current.cloud.swipe, nextCloudSwipe)) {
        return next;
      }
      return {
        ...next,
        cloud: { ...next.cloud, swipe: nextCloudSwipe },
      };
    }
    if (cloudSwipeChanged) {
      const cloudSwipe = next.cloud.swipe;
      const leftLayerId = mapLayerIdFromCloudId(cloudSwipe.leftLayerId);
      const rightLayerId = mapLayerIdFromCloudId(cloudSwipe.rightLayerId);
      let nextWorkspaceSwipe: MapSwipeState;
      if (cloudSwipe.enabled && leftLayerId && rightLayerId && leftLayerId !== rightLayerId) {
        nextWorkspaceSwipe = {
          enabled: true,
          leftLayerId,
          rightLayerId,
          positionPct: cloudSwipe.positionPct,
        };
      } else if (!cloudSwipe.leftLayerId && !cloudSwipe.rightLayerId) {
        // Cloud swipe disabled/cleared: drop only GEE slots; keep a non-GEE pair intact.
        const keptLeft = isGeeMapLayerId(next.swipe.leftLayerId) ? null : next.swipe.leftLayerId;
        const keptRight = isGeeMapLayerId(next.swipe.rightLayerId) ? null : next.swipe.rightLayerId;
        nextWorkspaceSwipe = {
          enabled: Boolean(
            next.swipe.enabled && keptLeft && keptRight && keptLeft !== keptRight,
          ),
          leftLayerId: keptLeft,
          rightLayerId: keptRight,
          positionPct: cloudSwipe.positionPct,
        };
      } else {
        nextWorkspaceSwipe = {
          enabled: Boolean(
            cloudSwipe.enabled && leftLayerId && rightLayerId && leftLayerId !== rightLayerId,
          ),
          leftLayerId,
          rightLayerId,
          positionPct: cloudSwipe.positionPct,
        };
      }
      if (sameMapSwipe(current.swipe, nextWorkspaceSwipe)) {
        return next;
      }
      return {
        ...next,
        swipe: nextWorkspaceSwipe,
      };
    }
    return next;
  }
  // Both changed in one atomic updater (e.g. truncate rollback): trust its own
  // reconciliation of both views.
  return next;
}

function createEmptyWorkspace(workspaceId: MapWorkspaceId): MapWorkspaceLayerState {
  return {
    workspaceId,
    orderedLayerIds: [],
    layersById: {},
    groupVisible: { overlay: true, vector: true },
    swipe: {
      enabled: false,
      leftLayerId: null,
      rightLayerId: null,
      positionPct: 50,
    },
    viewportCommand: null,
    cloud: createEmptyCloudSnapshot(),
    revision: 0,
  };
}

let storeSnapshot: MapLayerStoreSnapshot = {
  schemaVersion: 1,
  workspaces: {
    manual: createEmptyWorkspace("manual"),
  },
};

const listeners = new Set<() => void>();

function emitChange(): void {
  for (const listener of listeners) {
    listener();
  }
}

export function subscribeMapLayerStore(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function getMapLayerStoreSnapshot(): MapLayerStoreSnapshot {
  return storeSnapshot;
}

export function selectWorkspaceState(
  snapshot: MapLayerStoreSnapshot,
  workspaceId: MapWorkspaceId,
): MapWorkspaceLayerState {
  return snapshot.workspaces[workspaceId] ?? createEmptyWorkspace(workspaceId);
}

function updateWorkspace(
  workspaceId: MapWorkspaceId,
  updater: (current: MapWorkspaceLayerState) => MapWorkspaceLayerState | null,
): MapWorkspaceLayerState {
  const current = storeSnapshot.workspaces[workspaceId] ?? createEmptyWorkspace(workspaceId);
  const updated = updater(current);
  if (!updated || updated === current) {
    return current;
  }
  const next = synchronizeDualSwipeStates(current, updated);
  const stamped: MapWorkspaceLayerState = {
    ...next,
    revision: current.revision + 1,
  };
  storeSnapshot = {
    ...storeSnapshot,
    workspaces: {
      ...storeSnapshot.workspaces,
      [workspaceId]: stamped,
    },
  };
  emitChange();
  return stamped;
}

function reconcileSwipe(
  swipe: MapSwipeState,
  layersById: Record<string, MapLayerRecord>,
): MapSwipeState {
  const left = swipe.leftLayerId && layersById[swipe.leftLayerId] ? swipe.leftLayerId : null;
  const right = swipe.rightLayerId && layersById[swipe.rightLayerId] ? swipe.rightLayerId : null;
  const enabled = Boolean(swipe.enabled && left && right && left !== right);
  if (left === swipe.leftLayerId && right === swipe.rightLayerId && enabled === swipe.enabled) {
    return swipe;
  }
  return {
    ...swipe,
    leftLayerId: left,
    rightLayerId: right,
    enabled,
  };
}

export function isLayerEffectivelyVisible(
  workspace: MapWorkspaceLayerState,
  layer: MapLayerRecord,
): boolean {
  return layer.visible && workspace.groupVisible[layer.group];
}

export function selectOrderedLayers(
  snapshot: MapLayerStoreSnapshot,
  workspaceId: MapWorkspaceId,
): MapLayerRecord[] {
  const ws = selectWorkspaceState(snapshot, workspaceId);
  const out: MapLayerRecord[] = [];
  for (const id of ws.orderedLayerIds) {
    const layer = ws.layersById[id];
    if (layer) out.push(layer);
  }
  return out;
}

export function selectRenderableLayersBottomUp(
  snapshot: MapLayerStoreSnapshot,
  workspaceId: MapWorkspaceId,
): RenderableMapLayer[] {
  const ws = selectWorkspaceState(snapshot, workspaceId);
  const ordered = selectOrderedLayers(snapshot, workspaceId);
  const bottomUp = [...ordered]
    .reverse()
    .filter((layer) => isLayerEffectivelyVisible(ws, layer) && layer.status !== "error");

  return bottomUp.map((layer, index) => {
    let renderZIndex: number;
    if (layer.kind === "aoi") {
      renderZIndex = 635;
    } else if (layer.group === "vector") {
      renderZIndex = 627;
    } else {
      // Content overlays map cleanly across 610..626 (beneath vector 627 and swipe 628/629)
      renderZIndex = Math.min(626, 610 + index);
    }
    return {
      ...layer,
      renderRank: index,
      renderZIndex,
    };
  });
}

export function selectExternalRenderableLayersBottomUp(
  snapshot: MapLayerStoreSnapshot,
  workspaceId: MapWorkspaceId,
): RenderableMapLayer[] {
  return selectRenderableLayersBottomUp(snapshot, workspaceId).filter((layer) => layer.external);
}

export function selectActiveSwipePair(
  snapshot: MapLayerStoreSnapshot,
  workspaceId: MapWorkspaceId,
): { left: MapLayerRecord; right: MapLayerRecord; positionPct: number } | null {
  const ws = selectWorkspaceState(snapshot, workspaceId);
  if (!ws.swipe.enabled || !ws.swipe.leftLayerId || !ws.swipe.rightLayerId) return null;
  if (ws.swipe.leftLayerId === ws.swipe.rightLayerId) return null;
  const left = ws.layersById[ws.swipe.leftLayerId];
  const right = ws.layersById[ws.swipe.rightLayerId];
  if (!left || !right) return null;
  if (!left.swipeEligible || !right.swipeEligible) return null;
  if (!isLayerEffectivelyVisible(ws, left) || !isLayerEffectivelyVisible(ws, right)) return null;
  return {
    left,
    right,
    positionPct: clamp(ws.swipe.positionPct, 2, 98),
  };
}

function isDeepEqualJsonValue(a: unknown, b: unknown, depth = 0): boolean {
  if (Object.is(a, b)) return true;
  if (a == null || b == null) return a == null && b == null;
  if (typeof a !== typeof b) return false;
  if (typeof a !== "object") return false;
  if (depth > 32) return false;
  const aIsArray = Array.isArray(a);
  const bIsArray = Array.isArray(b);
  if (aIsArray !== bIsArray) return false;
  if (aIsArray) {
    const arrA = a as unknown[];
    const arrB = b as unknown[];
    if (arrA.length !== arrB.length) return false;
    for (let i = 0; i < arrA.length; i += 1) {
      if (!isDeepEqualJsonValue(arrA[i], arrB[i], depth + 1)) return false;
    }
    return true;
  }
  const objA = a as Record<string, unknown>;
  const objB = b as Record<string, unknown>;
  const keysA = Object.keys(objA);
  const keysB = Object.keys(objB);
  if (keysA.length !== keysB.length) return false;
  for (let i = 0; i < keysA.length; i += 1) {
    const key = keysA[i];
    if (!Object.prototype.hasOwnProperty.call(objB, key)) return false;
    if (!isDeepEqualJsonValue(objA[key], objB[key], depth + 1)) return false;
  }
  return true;
}

/**
 * Synchronizes derived Workbench layers (AOI, search footprints, pinned previews,
 * GEE overlays, Agent synced layers, DEM/geodata, local PMTiles) into the workspace
 * store while preserving user-adjusted ordering, opacity, visibility, and external layers.
 */
export function syncDerivedMapLayers(
  workspaceId: MapWorkspaceId,
  derivedInputs: readonly DerivedMapLayerInput[],
): MapWorkspaceLayerState {
  return updateWorkspace(workspaceId, (current) => {
    const incomingById = new Map<string, DerivedMapLayerInput>();
    for (const item of derivedInputs) {
      incomingById.set(item.id, item);
    }

    const nextLayersById: Record<string, MapLayerRecord> = {};
    const nextOrder: string[] = [];
    const seen = new Set<string>();

    // 1. Preserve existing order for layers that still exist (or are externally registered)
    for (const id of current.orderedLayerIds) {
      const existing = current.layersById[id];
      if (!existing) continue;
      if (existing.external) {
        nextLayersById[id] = existing;
        nextOrder.push(id);
        seen.add(id);
        continue;
      }
      const fresh = incomingById.get(id);
      if (!fresh) continue;

      const isCloudBacked = isGeeMapLayerId(fresh.id) || fresh.origin === "gee" || fresh.origin === "geo_compute";
      const authoritativeVisible =
        fresh.authoritativeVisible === true ||
        isCloudBacked ||
        fresh.origin === "agent" ||
        fresh.origin === "geodata" ||
        fresh.origin === "local"
          ? fresh.visible
          : existing.visible;
      const authoritativeOpacity = isCloudBacked ? fresh.opacity : existing.opacity;
      const authoritativePinned = isCloudBacked ? fresh.pinned : existing.pinned;

      nextLayersById[id] = {
        ...fresh,
        workspaceId,
        visible: authoritativeVisible,
        opacity: clamp(authoritativeOpacity, 0, 1),
        pinned: authoritativePinned,
        external: false,
      };
      nextOrder.push(id);
      seen.add(id);
    }

    // 2. Insert newly arrived derived layers preserving their input order:
    // AOI at top, new overlays right below AOI, other new layers appended.
    const newOverlays: string[] = [];
    for (const fresh of derivedInputs) {
      if (seen.has(fresh.id)) continue;
      const record: MapLayerRecord = {
        ...fresh,
        workspaceId,
        opacity: clamp(fresh.opacity, 0, 1),
        external: false,
      };
      nextLayersById[record.id] = record;
      if (record.kind === "aoi") {
        nextOrder.unshift(record.id);
      } else if (record.group === "overlay") {
        newOverlays.push(record.id);
      } else {
        nextOrder.push(record.id);
      }
      seen.add(record.id);
    }
    if (newOverlays.length > 0) {
      const aoiIdx = nextOrder.findIndex((id) => nextLayersById[id]?.kind === "aoi");
      nextOrder.splice(aoiIdx >= 0 ? aoiIdx + 1 : 0, 0, ...newOverlays);
    }

    // Avoid unnecessary state churn when nothing semantically changed
    if (
      nextOrder.length === current.orderedLayerIds.length &&
      nextOrder.every((id, idx) => {
        if (current.orderedLayerIds[idx] !== id) return false;
        const a = current.layersById[id];
        const b = nextLayersById[id];
        if (!a || !b) return false;
        return (
          a.kind === b.kind &&
          a.title === b.title &&
          a.subtitle === b.subtitle &&
          a.visible === b.visible &&
          a.opacity === b.opacity &&
          a.pinned === b.pinned &&
          a.status === b.status &&
          a.errorMessage === b.errorMessage &&
          a.swipeEligible === b.swipeEligible &&
          a.source.imageUrl === b.source.imageUrl &&
          a.source.tileUrlTemplate === b.source.tileUrlTemplate &&
          a.source.bbox?.west === b.source.bbox?.west &&
          a.source.bbox?.east === b.source.bbox?.east &&
          a.source.bbox?.south === b.source.bbox?.south &&
          a.source.bbox?.north === b.source.bbox?.north &&
          isDeepEqualJsonValue(a.source.geojson, b.source.geojson)
        );
      })
    ) {
      return null;
    }

    return {
      ...current,
      orderedLayerIds: nextOrder,
      layersById: nextLayersById,
      swipe: reconcileSwipe(current.swipe, nextLayersById),
    };
  });
}

export function registerExternalMapLayer(
  workspaceId: MapWorkspaceId,
  descriptor: ExternalMapLayerDescriptor,
): MapLayerRecord {
  const isRaster = descriptor.kind === "external_raster";
  const group: MapLayerGroup = descriptor.group ?? (isRaster ? "overlay" : "vector");
  const record: MapLayerRecord = {
    id: descriptor.id,
    workspaceId,
    kind: descriptor.kind,
    group,
    origin: "external",
    title: descriptor.title,
    subtitle: descriptor.subtitle,
    persistence: descriptor.persistence ?? "ephemeral",
    visible: descriptor.visible ?? true,
    opacity: clamp(descriptor.opacity ?? (isRaster ? 0.88 : 1), 0, 1),
    pinned: descriptor.pinned ?? false,
    removable: descriptor.removable ?? true,
    reorderable: descriptor.reorderable ?? true,
    swipeEligible: descriptor.swipeEligible ?? isRaster,
    status: descriptor.status ?? "ready",
    errorMessage: descriptor.errorMessage ?? null,
    capabilities: descriptor.capabilities ?? { flat: true, globe: true },
    legend: descriptor.legend ?? {},
    source: {
      ...descriptor.source,
      externalProviderId: descriptor.providerId,
    },
    external: true,
  };

  updateWorkspace(workspaceId, (current) => {
    const exists = Boolean(current.layersById[record.id]);
    const nextOrder = exists
      ? current.orderedLayerIds
      : (() => {
          const copy = [...current.orderedLayerIds];
          const aoiIdx = copy.findIndex((id) => current.layersById[id]?.kind === "aoi");
          copy.splice(aoiIdx >= 0 ? aoiIdx + 1 : 0, 0, record.id);
          return copy;
        })();
    return {
      ...current,
      orderedLayerIds: nextOrder,
      layersById: {
        ...current.layersById,
        [record.id]: record,
      },
    };
  });

  return record;
}

export function unregisterExternalMapLayer(
  workspaceId: MapWorkspaceId,
  layerId: string,
): boolean {
  let removed = false;
  updateWorkspace(workspaceId, (current) => {
    const existing = current.layersById[layerId];
    if (!existing || !existing.external) return null;
    removed = true;
    const nextLayersById = { ...current.layersById };
    delete nextLayersById[layerId];
    return {
      ...current,
      orderedLayerIds: current.orderedLayerIds.filter((id) => id !== layerId),
      layersById: nextLayersById,
      swipe: reconcileSwipe(current.swipe, nextLayersById),
    };
  });
  return removed;
}

export function setLayerVisibility(
  workspaceId: MapWorkspaceId,
  layerId: string,
  visible: boolean,
): void {
  const cloudId = cloudIdFromMapLayerId(layerId);
  if (cloudId) {
    setRegistryVisibility(workspaceId, cloudId, visible);
  }
  updateWorkspace(workspaceId, (current) => {
    const layer = current.layersById[layerId];
    if (!layer || layer.visible === visible) return null;
    const nextCloudLayers = cloudId
      ? current.cloud.layers.map((item) => (item.id === cloudId ? { ...item, visible } : item))
      : current.cloud.layers;
    return {
      ...current,
      layersById: {
        ...current.layersById,
        [layerId]: { ...layer, visible },
      },
      cloud: cloudId ? { ...current.cloud, layers: nextCloudLayers } : current.cloud,
    };
  });
}

export function setGroupVisibility(
  workspaceId: MapWorkspaceId,
  group: MapLayerGroup,
  visible: boolean,
): void {
  updateWorkspace(workspaceId, (current) => {
    if (current.groupVisible[group] === visible) return null;
    return {
      ...current,
      groupVisible: {
        ...current.groupVisible,
        [group]: visible,
      },
    };
  });
}

export function setLayerOpacity(
  workspaceId: MapWorkspaceId,
  layerId: string,
  opacity: number,
): void {
  const clamped = clamp(opacity, 0, 1);
  const cloudId = cloudIdFromMapLayerId(layerId);
  if (cloudId) {
    setRegistryOpacity(workspaceId, cloudId, clamped);
  }
  updateWorkspace(workspaceId, (current) => {
    const layer = current.layersById[layerId];
    if (!layer || layer.opacity === clamped) return null;
    const nextCloudLayers = cloudId
      ? current.cloud.layers.map((item) => (item.id === cloudId ? { ...item, opacity: clamped } : item))
      : current.cloud.layers;
    return {
      ...current,
      layersById: {
        ...current.layersById,
        [layerId]: { ...layer, opacity: clamped },
      },
      cloud: cloudId ? { ...current.cloud, layers: nextCloudLayers } : current.cloud,
    };
  });
}

export function setLayerPinned(
  workspaceId: MapWorkspaceId,
  layerId: string,
  pinned: boolean,
): void {
  const cloudId = cloudIdFromMapLayerId(layerId);
  if (cloudId) {
    setRegistryPinned(workspaceId, cloudId, pinned);
  }
  updateWorkspace(workspaceId, (current) => {
    const layer = current.layersById[layerId];
    if (!layer || layer.persistence !== "ephemeral" || layer.pinned === pinned) return null;
    const nextCloudLayers = cloudId
      ? current.cloud.layers.map((item) => (item.id === cloudId ? { ...item, pinned } : item))
      : current.cloud.layers;
    // Pin is strictly clear-protection and never mutates orderedLayerIds.
    return {
      ...current,
      layersById: {
        ...current.layersById,
        [layerId]: { ...layer, pinned },
      },
      cloud: cloudId ? { ...current.cloud, layers: nextCloudLayers } : current.cloud,
    };
  });
}

function sortCloudLayersByOrder(
  layers: readonly CloudMapLayerItem[],
  orderedCloudIds: readonly string[],
): CloudMapLayerItem[] {
  if (layers.length < 2 || orderedCloudIds.length === 0) return [...layers];
  const rank = new Map<string, number>();
  orderedCloudIds.forEach((id, idx) => rank.set(id, idx));
  return [...layers].sort((a, b) => {
    const ra = rank.get(a.id) ?? Number.MAX_SAFE_INTEGER;
    const rb = rank.get(b.id) ?? Number.MAX_SAFE_INTEGER;
    return ra - rb;
  });
}

export function moveLayerByDelta(
  workspaceId: MapWorkspaceId,
  layerId: string,
  delta: -1 | 1,
): boolean {
  let moved = false;
  let nextCloudOrder: string[] | null = null;
  updateWorkspace(workspaceId, (current) => {
    const idx = current.orderedLayerIds.indexOf(layerId);
    const targetIdx = idx + delta;
    if (idx < 0 || targetIdx < 0 || targetIdx >= current.orderedLayerIds.length) return null;
    const targetId = current.orderedLayerIds[targetIdx];
    const sourceLayer = current.layersById[layerId];
    const targetLayer = current.layersById[targetId];
    if (!sourceLayer?.reorderable || !targetLayer?.reorderable) return null;
    const nextOrder = [...current.orderedLayerIds];
    [nextOrder[idx], nextOrder[targetIdx]] = [nextOrder[targetIdx], nextOrder[idx]];
    moved = true;
    nextCloudOrder = nextOrder
      .map((id) => cloudIdFromMapLayerId(id))
      .filter((id): id is string => Boolean(id));
    return {
      ...current,
      orderedLayerIds: nextOrder,
      cloud:
        nextCloudOrder.length >= 2
          ? {
              ...current.cloud,
              layers: sortCloudLayersByOrder(current.cloud.layers, nextCloudOrder),
            }
          : current.cloud,
    };
  });
  if (moved && nextCloudOrder && (nextCloudOrder as string[]).length >= 2) {
    syncRegistryWorkspaceLayerOrder(workspaceId, nextCloudOrder);
  }
  return moved;
}

export function reorderLayer(
  workspaceId: MapWorkspaceId,
  fromId: string,
  toId: string,
): boolean {
  if (fromId === toId) return false;
  let moved = false;
  let nextCloudOrder: string[] | null = null;
  updateWorkspace(workspaceId, (current) => {
    const fromIdx = current.orderedLayerIds.indexOf(fromId);
    const toIdx = current.orderedLayerIds.indexOf(toId);
    if (fromIdx < 0 || toIdx < 0) return null;
    const fromLayer = current.layersById[fromId];
    const toLayer = current.layersById[toId];
    if (!fromLayer?.reorderable || !toLayer?.reorderable) return null;
    const nextOrder = [...current.orderedLayerIds];
    const [item] = nextOrder.splice(fromIdx, 1);
    nextOrder.splice(toIdx, 0, item);
    moved = true;
    nextCloudOrder = nextOrder
      .map((id) => cloudIdFromMapLayerId(id))
      .filter((id): id is string => Boolean(id));
    return {
      ...current,
      orderedLayerIds: nextOrder,
      cloud:
        nextCloudOrder.length >= 2
          ? {
              ...current.cloud,
              layers: sortCloudLayersByOrder(current.cloud.layers, nextCloudOrder),
            }
          : current.cloud,
    };
  });
  if (moved && nextCloudOrder && (nextCloudOrder as string[]).length >= 2) {
    syncRegistryWorkspaceLayerOrder(workspaceId, nextCloudOrder);
  }
  return moved;
}

export function removeLayer(workspaceId: MapWorkspaceId, layerId: string): boolean {
  const cloudId = cloudIdFromMapLayerId(layerId);
  let removed = false;
  updateWorkspace(workspaceId, (current) => {
    const layer = current.layersById[layerId];
    if (!layer || !layer.removable) return null;
    const nextLayersById = { ...current.layersById };
    delete nextLayersById[layerId];
    const nextCloudLayers = cloudId
      ? current.cloud.layers.filter((item) => item.id !== cloudId)
      : current.cloud.layers;
    removed = true;
    return {
      ...current,
      orderedLayerIds: current.orderedLayerIds.filter((id) => id !== layerId),
      layersById: nextLayersById,
      swipe: reconcileSwipe(current.swipe, nextLayersById),
      cloud: cloudId
        ? {
            ...current.cloud,
            layers: nextCloudLayers,
            swipe: reconcileCloudSwipe(current.cloud.swipe, nextCloudLayers),
          }
        : current.cloud,
    };
  });
  if (removed && cloudId) {
    removeRegistryLayer(workspaceId, cloudId);
  }
  return removed;
}

export function clearEphemeralLayers(workspaceId: MapWorkspaceId): string[] {
  const removedIds: string[] = [];
  updateWorkspace(workspaceId, (current) => {
    const toRemove = new Set<string>();
    for (const id of current.orderedLayerIds) {
      const layer = current.layersById[id];
      if (layer && layer.persistence === "ephemeral" && !layer.pinned) {
        toRemove.add(id);
        removedIds.push(id);
      }
    }
    if (toRemove.size === 0) return null;
    const nextLayersById: Record<string, MapLayerRecord> = {};
    for (const [id, layer] of Object.entries(current.layersById)) {
      if (!toRemove.has(id)) nextLayersById[id] = layer;
    }
    return {
      ...current,
      orderedLayerIds: current.orderedLayerIds.filter((id) => !toRemove.has(id)),
      layersById: nextLayersById,
      swipe: reconcileSwipe(current.swipe, nextLayersById),
    };
  });
  return removedIds;
}

export function assignSwipeSlot(
  workspaceId: MapWorkspaceId,
  side: "left" | "right",
  layerId: string | null,
): void {
  const next = updateWorkspace(workspaceId, (current) => {
    if (layerId) {
      const target = current.layersById[layerId];
      if (!target || !target.swipeEligible) return null;
    }
    const nextLeft =
      side === "left"
        ? layerId
        : layerId && current.swipe.leftLayerId === layerId
          ? null
          : current.swipe.leftLayerId;
    const nextRight =
      side === "right"
        ? layerId
        : layerId && current.swipe.rightLayerId === layerId
          ? null
          : current.swipe.rightLayerId;
    const enabled = Boolean(nextLeft && nextRight && nextLeft !== nextRight);
    return {
      ...current,
      swipe: {
        ...current.swipe,
        leftLayerId: nextLeft,
        rightLayerId: nextRight,
        enabled,
      },
    };
  });
  setRegistrySwipeState(workspaceId, next.cloud.swipe);
}

export function setSwipePosition(workspaceId: MapWorkspaceId, positionPct: number): void {
  const clamped = clamp(positionPct, 2, 98);
  const next = updateWorkspace(workspaceId, (current) => {
    if (current.swipe.positionPct === clamped) return null;
    return {
      ...current,
      swipe: {
        ...current.swipe,
        positionPct: clamped,
      },
    };
  });
  setRegistrySwipeState(workspaceId, next.cloud.swipe);
}

export function clearSwipe(workspaceId: MapWorkspaceId): void {
  const next = updateWorkspace(workspaceId, (current) => {
    if (
      !current.swipe.enabled &&
      current.swipe.leftLayerId === null &&
      current.swipe.rightLayerId === null &&
      current.swipe.positionPct === 50
    ) {
      return null;
    }
    return {
      ...current,
      swipe: {
        enabled: false,
        leftLayerId: null,
        rightLayerId: null,
        positionPct: 50,
      },
    };
  });
  setRegistrySwipeState(workspaceId, next.cloud.swipe);
}

let focusSequence = 0;

/**
 * Shared monotonic sequence counter across parent, panel and store zoom-to-layer
 * requests, so the newest request ALWAYS wins regardless of which source
 * produced it (a store request must not lose to an older parent nonce).
 */
export function nextFocusSequence(): number {
  focusSequence += 1;
  return focusSequence;
}

export function requestZoomToBbox(
  workspaceId: MapWorkspaceId,
  bbox: Bbox,
  layerId?: string,
): void {
  updateWorkspace(workspaceId, (current) => ({
    ...current,
    viewportCommand: {
      nonce: nextFocusSequence(),
      bbox,
      layerId,
    },
  }));
}

export function requestZoomToLayer(workspaceId: MapWorkspaceId, layerId: string): boolean {
  const ws = selectWorkspaceState(storeSnapshot, workspaceId);
  const layer = ws.layersById[layerId];
  if (!layer?.source.bbox) return false;
  requestZoomToBbox(workspaceId, layer.source.bbox, layerId);
  return true;
}

export function getWorkspaceCloudSnapshot(
  workspaceId: MapWorkspaceId = "manual",
): CloudLayerStoreSnapshot {
  return storeSnapshot.workspaces[workspaceId]?.cloud ?? EMPTY_CLOUD_SNAPSHOT;
}

export function pushWorkspaceCloudLayer(
  input: Omit<CloudMapLayerItem, "visible" | "opacity" | "pinned"> & {
    visible?: boolean;
    opacity?: number;
    pinned?: boolean;
  },
  autoZoom = true,
  workspaceId: MapWorkspaceId = "manual",
): CloudMapLayerItem {
  const nextLayer: CloudMapLayerItem = deepCloneCloudLayer({
    ...input,
    visible: input.visible ?? true,
    opacity: clamp(input.opacity ?? 0.88, 0, 1),
    pinned: input.pinned ?? false,
  });
  registerRegistryLayer(
    workspaceId,
    legacyCloudLayerToRegistryInput({
      ...nextLayer,
      tileUrlTemplate: nextLayer.tileUrlTemplate ?? null,
    }),
    { autoZoom, placeOnTop: true },
  );
  updateWorkspace(workspaceId, (current) => {
    const filtered = current.cloud.layers.filter((item) => item.id !== nextLayer.id);
    const layers = [nextLayer, ...filtered];
    return {
      ...current,
      cloud: {
        ...current.cloud,
        layers,
        zoomTarget: autoZoom
          ? {
              bbox: [...nextLayer.bbox] as [number, number, number, number],
              nonce: nextFocusSequence(),
              sourceKind: nextLayer.sourceKind,
            }
          : current.cloud.zoomTarget,
      },
    };
  });
  return nextLayer;
}

export function setWorkspaceCloudSwipePair(
  beforeLayer: CloudMapLayerItem,
  afterLayer: CloudMapLayerItem,
  bbox: [number, number, number, number],
  workspaceId: MapWorkspaceId = "manual",
  autoZoom = true,
): void {
  const clonedBefore = deepCloneCloudLayer(beforeLayer);
  const clonedAfter = deepCloneCloudLayer(afterLayer);
  registerRegistryLayer(
    workspaceId,
    legacyCloudLayerToRegistryInput({
      ...clonedBefore,
      tileUrlTemplate: clonedBefore.tileUrlTemplate ?? null,
    }),
    { autoZoom: false, placeOnTop: true },
  );
  registerRegistryLayer(
    workspaceId,
    legacyCloudLayerToRegistryInput({
      ...clonedAfter,
      tileUrlTemplate: clonedAfter.tileUrlTemplate ?? null,
    }),
    { autoZoom, placeOnTop: true },
  );
  setRegistrySwipeState(workspaceId, {
    enabled: true,
    positionPct: 50,
    leftLayerId: clonedBefore.id,
    rightLayerId: clonedAfter.id,
  });
  updateWorkspace(workspaceId, (current) => {
    const rest = current.cloud.layers.filter(
      (l) => l.id !== clonedBefore.id && l.id !== clonedAfter.id,
    );
    return {
      ...current,
      cloud: {
        layers: [clonedAfter, clonedBefore, ...rest],
        swipe: {
          enabled: true,
          positionPct: 50,
          leftLayerId: clonedBefore.id,
          rightLayerId: clonedAfter.id,
        },
        zoomTarget: autoZoom
          ? {
              bbox: [...bbox] as [number, number, number, number],
              nonce: nextFocusSequence(),
            }
          : current.cloud.zoomTarget,
      },
    };
  });
}

export function updateWorkspaceCloudLayer(
  id: string,
  patch: Partial<
    Pick<
      CloudMapLayerItem,
      "visible" | "opacity" | "pinned" | "title" | "tileUrlTemplate" | "visMin" | "visMax" | "palette"
    >
  >,
  workspaceId: MapWorkspaceId = "manual",
): void {
  const existing = storeSnapshot.workspaces[workspaceId]?.cloud.layers.find((l) => l.id === id);
  const nextPalette = patch.palette !== undefined ? [...patch.palette] : existing?.palette;
  const nextVisMin = patch.visMin !== undefined ? patch.visMin : existing?.visMin;
  const nextVisMax = patch.visMax !== undefined ? patch.visMax : existing?.visMax;
  const hasLegendPatch =
    patch.visMin !== undefined || patch.visMax !== undefined || patch.palette !== undefined;
  updateRegistryLayer(workspaceId, id, {
    ...(patch.title !== undefined ? { title: patch.title } : {}),
    ...(patch.visible !== undefined ? { visible: patch.visible } : {}),
    ...(patch.opacity !== undefined ? { opacity: patch.opacity } : {}),
    ...(patch.pinned !== undefined ? { pinned: patch.pinned } : {}),
    ...(typeof patch.tileUrlTemplate === "string" && patch.tileUrlTemplate.length > 0
      ? {
          renderSpec: {
            renderKind: "raster_tiles" as const,
            tileUrlTemplate: patch.tileUrlTemplate,
            previewDataUrl: existing?.previewDataUrl ?? null,
            bounds: existing?.bbox,
          },
        }
      : {}),
    ...(hasLegendPatch
      ? {
          style: {
            ...(patch.visMin !== undefined ? { visMin: patch.visMin } : {}),
            ...(patch.visMax !== undefined ? { visMax: patch.visMax } : {}),
            ...(patch.palette !== undefined ? { palette: [...patch.palette] } : {}),
          },
          ...(nextPalette && nextPalette.length > 0
            ? {
                legend: {
                  continuous: {
                    min: nextVisMin ?? 0,
                    max: nextVisMax ?? 1,
                    unit: existing?.unit || undefined,
                    palette: [...nextPalette],
                  },
                },
              }
            : {}),
        }
      : {}),
  });
  updateWorkspace(workspaceId, (current) => {
    let changed = false;
    const nextLayers = current.cloud.layers.map((layer) => {
      if (layer.id !== id) return layer;
      changed = true;
      return {
        ...layer,
        ...patch,
        opacity:
          typeof patch.opacity === "number" ? clamp(patch.opacity, 0, 1) : layer.opacity,
      };
    });
    if (!changed) return null;
    return {
      ...current,
      cloud: {
        ...current.cloud,
        layers: nextLayers,
      },
    };
  });
}

export function removeWorkspaceCloudLayer(
  id: string,
  workspaceId: MapWorkspaceId = "manual",
): void {
  removeRegistryLayer(workspaceId, id);
  updateWorkspace(workspaceId, (current) => {
    const nextLayers = current.cloud.layers.filter((layer) => layer.id !== id);
    if (nextLayers.length === current.cloud.layers.length) return null;
    return {
      ...current,
      cloud: {
        ...current.cloud,
        layers: nextLayers,
        swipe: reconcileCloudSwipe(current.cloud.swipe, nextLayers),
      },
    };
  });
}

export function clearUnpinnedWorkspaceCloudLayers(
  workspaceId: MapWorkspaceId = "manual",
): void {
  clearRegistryUnpinned(workspaceId);
  updateWorkspace(workspaceId, (current) => {
    const kept = current.cloud.layers.filter((layer) => layer.pinned);
    if (kept.length === current.cloud.layers.length) return null;
    return {
      ...current,
      cloud: {
        ...current.cloud,
        layers: kept,
        swipe: reconcileCloudSwipe(current.cloud.swipe, kept),
      },
    };
  });
}

export function setWorkspaceCloudSwipeState(
  patch: Partial<CloudSwipeState>,
  workspaceId: MapWorkspaceId = "manual",
): void {
  let finalSwipe: CloudSwipeState | null = null;
  updateWorkspace(workspaceId, (current) => {
    const merged: CloudSwipeState = {
      ...current.cloud.swipe,
      ...patch,
      positionPct:
        typeof patch.positionPct === "number"
          ? clamp(patch.positionPct, 2, 98)
          : current.cloud.swipe.positionPct,
    };
    const swipeableLayers = current.cloud.layers.filter((l) =>
      Boolean(l.tileUrlTemplate || l.previewDataUrl),
    );
    if (
      merged.enabled &&
      (!merged.leftLayerId || !merged.rightLayerId) &&
      swipeableLayers.length >= 2
    ) {
      merged.leftLayerId = merged.leftLayerId ?? swipeableLayers[1].id;
      merged.rightLayerId = merged.rightLayerId ?? swipeableLayers[0].id;
    }
    finalSwipe = merged;
    return {
      ...current,
      cloud: {
        ...current.cloud,
        swipe: merged,
      },
    };
  });
  if (finalSwipe) {
    setRegistrySwipeState(workspaceId, finalSwipe);
  }
}

export function zoomToWorkspaceCloudBbox(
  bbox: [number, number, number, number],
  workspaceId: MapWorkspaceId = "manual",
): void {
  updateWorkspace(workspaceId, (current) => ({
    ...current,
    cloud: {
      ...current.cloud,
      zoomTarget: {
        bbox: [...bbox] as [number, number, number, number],
        nonce: nextFocusSequence(),
      },
    },
  }));
}

export function resetWorkspaceCloudLayers(workspaceId: MapWorkspaceId): void {
  resetRegistryWorkspace(workspaceId);
  if (!storeSnapshot.workspaces[workspaceId]) return;
  updateWorkspace(workspaceId, (current) => ({
    ...current,
    cloud: createEmptyCloudSnapshot(),
  }));
}

export function migrateWorkspaceCloudLayers(
  fromWorkspaceId: MapWorkspaceId,
  toWorkspaceId: MapWorkspaceId,
): void {
  if (fromWorkspaceId === toWorkspaceId) return;
  migrateRegistryWorkspace(fromWorkspaceId, toWorkspaceId);
  const src = getWorkspaceCloudSnapshot(fromWorkspaceId);
  if (src.layers.length === 0) return;
  const clonedSrcLayers = src.layers.map(deepCloneCloudLayer);
  const srcIds = new Set(clonedSrcLayers.map((l) => l.id));
  updateWorkspace(toWorkspaceId, (dst) => {
    const mergedLayers = [
      ...clonedSrcLayers,
      ...dst.cloud.layers.filter((l) => !srcIds.has(l.id)),
    ];
    return {
      ...dst,
      cloud: {
        layers: mergedLayers,
        swipe: src.swipe.enabled ? { ...src.swipe } : dst.cloud.swipe,
        zoomTarget: src.zoomTarget
          ? {
              ...src.zoomTarget,
              bbox: [...src.zoomTarget.bbox] as [number, number, number, number],
            }
          : dst.cloud.zoomTarget,
      },
    };
  });
  // Clear only the legacy cloud bucket of fromWorkspaceId (registry already migrated atomically)
  if (storeSnapshot.workspaces[fromWorkspaceId]) {
    updateWorkspace(fromWorkspaceId, (current) => ({
      ...current,
      cloud: createEmptyCloudSnapshot(),
    }));
  }
}

/**
 * Explicit Copy-on-Handoff helper: deep-clones cloud / vector / local GIS layers
 * (and active swipe pair if present) from an Agent session workspace into `"manual"`
 * with zero shared mutable references. Subsequent edits, deletions, or turn-reverts
 * in the source Agent workspace never affect `"manual"`.
 */
function computeUnionCloudBbox(
  layers: CloudMapLayerItem[],
): [number, number, number, number] | null {
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;
  for (const layer of layers) {
    const b = layer.bbox;
    if (
      !Array.isArray(b) ||
      b.length !== 4 ||
      !b.every((n) => typeof n === "number" && Number.isFinite(n)) ||
      b[0] >= b[2] ||
      b[1] >= b[3]
    ) {
      continue;
    }
    if (b[0] < west) west = b[0];
    if (b[1] < south) south = b[1];
    if (b[2] > east) east = b[2];
    if (b[3] > north) north = b[3];
  }
  return Number.isFinite(west) && west < east && south < north
    ? [west, south, east, north]
    : null;
}

export function copyWorkspaceCloudLayersToManual(
  sourceWorkspaceId: MapWorkspaceId,
): number {
  if (sourceWorkspaceId === "manual") return 0;
  copyRegistryWorkspaceTo(sourceWorkspaceId, "manual", { clearTurnSeq: true });
  const src = getWorkspaceCloudSnapshot(sourceWorkspaceId);
  if (src.layers.length === 0) return 0;
  const clonedLayers: CloudMapLayerItem[] = src.layers.map((layer) => {
    const copy = deepCloneCloudLayer(layer);
    copy.createdAtEventSeq = null;
    return copy;
  });
  const copiedIds = new Set(clonedLayers.map((l) => l.id));
  const unionBbox = computeUnionCloudBbox(clonedLayers);
  updateWorkspace("manual", (dst) => {
    const remainingDst = dst.cloud.layers.filter((l) => !copiedIds.has(l.id));
    const nextSwipe = src.swipe.enabled ? { ...src.swipe } : dst.cloud.swipe;
    const focusNonce = unionBbox ? nextFocusSequence() : 0;
    const nextZoomTarget = unionBbox
      ? {
          bbox: unionBbox,
          nonce: focusNonce,
          sourceKind: clonedLayers[0]?.sourceKind,
        }
      : dst.cloud.zoomTarget;
    const nextViewportCommand = unionBbox
      ? {
          nonce: focusNonce,
          bbox: {
            west: unionBbox[0],
            south: unionBbox[1],
            east: unionBbox[2],
            north: unionBbox[3],
            crs: "EPSG:4326",
          },
          layerId: clonedLayers[0]?.id,
        }
      : dst.viewportCommand;
    return {
      ...dst,
      viewportCommand: nextViewportCommand,
      cloud: {
        layers: [...clonedLayers, ...remainingDst],
        swipe: nextSwipe,
        zoomTarget: nextZoomTarget,
      },
    };
  });
  return clonedLayers.length;
}

/**
 * Atomic turn-revert rollback for session-scoped layers across ALL sourceKinds:
 * Removes all layers in `workspaceId` whose `createdAtEventSeq / agentTurnSeq >= beforeSeq`
 * and clears any dangling swipe references pointing to removed layers.
 */
export function truncateWorkspaceCloudLayersFromSeq(
  workspaceId: MapWorkspaceId,
  beforeSeq: number,
): string[] {
  if (!Number.isFinite(beforeSeq) || beforeSeq < 0) return [];
  const registryRemoved = truncateRegistryWorkspaceFromSeq(workspaceId, beforeSeq);
  const removedSet = new Set<string>(registryRemoved);
  updateWorkspace(workspaceId, (current) => {
    const kept: CloudMapLayerItem[] = [];
    let cloudRemoved = false;
    for (const layer of current.cloud.layers) {
      if (
        typeof layer.createdAtEventSeq === "number" &&
        Number.isFinite(layer.createdAtEventSeq) &&
        layer.createdAtEventSeq >= beforeSeq
      ) {
        removedSet.add(layer.id);
        cloudRemoved = true;
      } else {
        kept.push(layer);
      }
    }
    if (!cloudRemoved && removedSet.size === 0) return null;
    const nextLayersById: Record<string, MapLayerRecord> = {};
    for (const [id, rec] of Object.entries(current.layersById)) {
      if (
        removedSet.has(id) ||
        (rec.source.geeLayerId && removedSet.has(rec.source.geeLayerId))
      ) {
        continue;
      }
      nextLayersById[id] = rec;
    }
    const nextOrdered = current.orderedLayerIds.filter((id) => Boolean(nextLayersById[id]));
    return {
      ...current,
      orderedLayerIds: nextOrdered,
      layersById: nextLayersById,
      swipe: reconcileSwipe(current.swipe, nextLayersById),
      cloud: {
        ...current.cloud,
        layers: kept,
        swipe: reconcileCloudSwipe(current.cloud.swipe, kept),
      },
    };
  });
  return Array.from(removedSet);
}

export function resetWorkspaceLayers(workspaceId: MapWorkspaceId): void {
  resetRegistryWorkspace(workspaceId);
  updateWorkspace(workspaceId, () => createEmptyWorkspace(workspaceId));
}

export function resetMapLayerStoreForTest(): void {
  resetMapLayerRegistryForTest();
  storeSnapshot = {
    schemaVersion: 1,
    workspaces: {
      manual: createEmptyWorkspace("manual"),
    },
  };
  emitChange();
}
