import type { Bbox } from "./bridge.ts";
import {
  clearUnpinned as clearRegistryUnpinned,
  copyWorkspaceTo as copyRegistryWorkspaceTo,
  migrateWorkspace as migrateRegistryWorkspace,
  normalizeRegistryWorkspaceId,
  registerLayer as registerRegistryLayer,
  removeLayer as removeRegistryLayer,
  resetMapLayerRegistryForTest,
  requestZoomToBbox as requestRegistryZoomToBbox,
  resetWorkspace as resetRegistryWorkspace,
  selectRegistryOrderedLayers,
  requestZoomToLayer as requestRegistryZoomToLayer,
  setOpacity as setRegistryOpacity,
  setPinned as setRegistryPinned,
  setSwipeState as setRegistrySwipeState,
  setVisibility as setRegistryVisibility,
  subscribeMapLayerRegistry,
  syncWorkspaceLayerOrder as syncRegistryWorkspaceLayerOrder,
  truncateWorkspaceFromSeq as truncateRegistryWorkspaceFromSeq,
  updateLayer as updateRegistryLayer,
} from "./mapLayers/mapLayerRegistry.ts";
import {
  getMapLayerRegistrySnapshot,
  selectWorkspaceBucket as selectRegistryBucket,
} from "./mapLayers/mapLayerRegistry.ts";
import type { MapLayerRecord as RegistryMapLayerRecord } from "./mapLayers/types.ts";
import { legacyCloudLayerToRegistryInput, registryRecordToLegacyCloudLayer } from "./mapLayers/legacyAdapters.ts";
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
  | "local_raster"
  | "local_vector"
  | "insar_deck"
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
  | "external"
  | "insar";

export interface MapLayerLegendItem {
  label: string;
  color: string;
  ringColor?: string;
}

export interface MapLayerContinuousLegend {
  min: number;
  max: number;
  unit?: string;
  palette: string[];
  colormapId?: string | null;
  zeroAnchored?: boolean;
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
  subtitle?: string;
  datasetId: string;
  operation: string;
  sourceKind?: "gee" | "local_raster" | "local_vector" | "geo_compute" | "insar_deck";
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
  colormapId?: string | null;
  stretchVmin?: number | null;
  stretchVmax?: number | null;
  zeroAnchored?: boolean;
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

/**
 * Derives the legacy-compatible cloud snapshot DIRECTLY from
 * MapLayerRegistry (single source of truth). There is no independent
 * `workspace.cloud` storage anymore: every push / restyle / remove / swipe
 * mutation lands in the registry first, and this view is recomputed on read
 * so the two can never drift. Results are memoized per registry version so
 * `useSyncExternalStore` consumers receive a stable snapshot identity.
 */
const cloudSnapshotCache = new Map<string, { version: number; snapshot: CloudLayerStoreSnapshot }>();

/**
 * True for records that entered the registry through the legacy cloud facade
 * (GEE, local GIS, geo-compute and catalog pushes).
 */
function isLegacyCloudFacadeRecord(record: RegistryMapLayerRecord): boolean {
  return record.metadata?.legacyCloudFacade === true;
}

/**
 * Standard raster records registered directly through `registerLayer`
 * (`gee_cloud` / `local_file` / `geo_compute` / `insar_deck` with raster
 * render kinds) must surface in the derived cloud view too — WorkbenchMap's
 * legend card, pixel probe and swipe HUD read this snapshot. Facade records
 * are excluded here to avoid duplicate entries with the facade set below.
 */
function isStandardSurfacableRaster(record: RegistryMapLayerRecord): boolean {
  if (isLegacyCloudFacadeRecord(record)) return false;
  if (record.sourceKind !== "gee_cloud" && record.sourceKind !== "local_file" &&
      record.sourceKind !== "geo_compute" && record.sourceKind !== "insar_deck") {
    return false;
  }
  return record.renderKind === "raster_tiles" || record.renderKind === "raster_image";
}

function deriveCloudSnapshot(workspaceId: MapWorkspaceId): CloudLayerStoreSnapshot {
  const regSnap = getMapLayerRegistrySnapshot();
  // Cache keys are normalized so "" / " manual " / "agent:" cannot create
  // redundant entries that resetWorkspace / migrateWorkspace would miss.
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const cached = cloudSnapshotCache.get(key);
  if (cached && cached.version === regSnap.version) {
    return cached.snapshot;
  }
  const bucket = selectRegistryBucket(regSnap, key);
  const layers = selectRegistryOrderedLayers(regSnap, key)
    .filter(
      (record) =>
        isLegacyCloudFacadeRecord(record) || isStandardSurfacableRaster(record),
    )
    .map((record) => registryRecordToLegacyCloudLayer(record) as CloudMapLayerItem);
  const validCloudIds = new Set(layers.map((layer) => layer.id));
  const leftLayerId =
    bucket.swipe.leftLayerId && validCloudIds.has(bucket.swipe.leftLayerId)
      ? bucket.swipe.leftLayerId
      : null;
  const rightLayerId =
    bucket.swipe.rightLayerId && validCloudIds.has(bucket.swipe.rightLayerId)
      ? bucket.swipe.rightLayerId
      : null;
  const enabled = Boolean(
    bucket.swipe.enabled && leftLayerId && rightLayerId && leftLayerId !== rightLayerId,
  );
  const zoomCommand = bucket.zoomCommand;
  const snapshot: CloudLayerStoreSnapshot = {
    layers,
    swipe: { enabled, leftLayerId, rightLayerId, positionPct: bucket.swipe.positionPct },
    zoomTarget: zoomCommand
      ? {
          bbox: [...zoomCommand.bbox] as [number, number, number, number],
          nonce: zoomCommand.nonce,
          sourceKind:
            (zoomCommand.layerId
              ? layers.find((layer) => layer.id === zoomCommand.layerId)?.sourceKind
              : undefined) ?? layers[0]?.sourceKind,
        }
      : null,
  };
  cloudSnapshotCache.set(key, { version: regSnap.version, snapshot });
  return snapshot;
}

/** Drops derived-view cache entries so stale snapshots can never survive a
 * workspace reset or migration. */
function invalidateCloudSnapshotCache(workspaceIds: MapWorkspaceId[]): void {
  for (const workspaceId of workspaceIds) {
    cloudSnapshotCache.delete(normalizeRegistryWorkspaceId(workspaceId));
  }
}

/**
 * Projects the unified store swipe onto the registry bucket so GEE-side
 * consumers see the same L/R pair. Store slots use the `gee:<id>` shell while
 * registry keys are bare; non-cloud slots are dropped from the projection.
 * Written atomically inside the same updater that mutates the store, so the
 * two views can never drift apart.
 */
function mirrorSwipeToRegistry(workspaceId: MapWorkspaceId, swipe: MapSwipeState): void {
  const regLayersById = selectRegistryBucket(getMapLayerRegistrySnapshot(), workspaceId).layersById;
  const toRegistrySlot = (id: string | null): string | null => {
    if (!id) return null;
    if (id.startsWith(GEE_LAYER_ID_PREFIX)) {
      const bare = id.slice(GEE_LAYER_ID_PREFIX.length);
      return bare.length > 0 ? bare : null;
    }
    if (regLayersById[id]) return id;
    return null;
  };
  const left = toRegistrySlot(swipe.leftLayerId);
  const right = toRegistrySlot(swipe.rightLayerId);
  setRegistrySwipeState(workspaceId, {
    enabled: Boolean(swipe.enabled && left && right && left !== right),
    leftLayerId: left,
    rightLayerId: right,
    positionPct: swipe.positionPct,
  });
}

/**
 * Maps a bare registry swipe slot ID to the canonical ID used in `workspace.swipe`:
 * store-backed / legacy cloud facade / `gee_cloud` layers keep the `gee:<id>` shell,
 * while registry-native non-GEE layers (e.g. `geo_compute`, `local_file`, `insar_deck`)
 * keep their canonical bare registry key.
 */
function resolveStoreSwipeSlotFromRegistry(
  regSlotId: string | null,
  regLayersById: Record<string, RegistryMapLayerRecord>,
  storeLayersById: Record<string, MapLayerRecord>,
): string | null {
  if (!regSlotId) return null;
  const prefixed = mapLayerIdFromCloudId(regSlotId);
  if (prefixed && storeLayersById[prefixed]) return prefixed;
  const regRec = regLayersById[regSlotId];
  if (regRec && !isLegacyCloudFacadeRecord(regRec) && regRec.sourceKind !== "gee_cloud") {
    return regSlotId;
  }
  return prefixed;
}

/**
 * Derives the latest swipe baseline from MapLayerRegistry when the registry
 * holds an active or partially assigned cloud/registry swipe state (e.g. immediately
 * after `migrateWorkspaceCloudLayers`), falling back to `currentSwipe` for
 * store-only swipe pairs.
 */
function resolveSwipeMergeBaseline(
  workspaceId: MapWorkspaceId,
  currentSwipe: MapSwipeState,
  storeLayersById: Record<string, MapLayerRecord> = {},
): MapSwipeState {
  const regBucket = selectRegistryBucket(getMapLayerRegistrySnapshot(), workspaceId);
  const regSwipe = regBucket.swipe;
  const hasRegistrySwipe = Boolean(
    regSwipe.enabled || regSwipe.leftLayerId || regSwipe.rightLayerId,
  );
  if (!hasRegistrySwipe) return currentSwipe;
  const leftLayerId =
    resolveStoreSwipeSlotFromRegistry(regSwipe.leftLayerId, regBucket.layersById, storeLayersById) ??
    (currentSwipe.leftLayerId && !currentSwipe.leftLayerId.startsWith(GEE_LAYER_ID_PREFIX)
      ? currentSwipe.leftLayerId
      : null);
  const rightLayerId =
    resolveStoreSwipeSlotFromRegistry(regSwipe.rightLayerId, regBucket.layersById, storeLayersById) ??
    (currentSwipe.rightLayerId && !currentSwipe.rightLayerId.startsWith(GEE_LAYER_ID_PREFIX)
      ? currentSwipe.rightLayerId
      : null);
  return {
    enabled: Boolean(leftLayerId && rightLayerId && leftLayerId !== rightLayerId) || regSwipe.enabled,
    leftLayerId,
    rightLayerId,
    positionPct: regSwipe.positionPct,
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

/**
 * Bridge subscription: MapLayerRegistry is the single source of truth, so ANY
 * direct registry write (`registerLayer`, `updateLayer`, `setBlendMode`,
 * `reorderLayer`, `removeLayer`, `setSwipeState`, `migrateWorkspace`, ...)
 * must notify unified-store subscribers — and through them
 * `subscribeGeeLayerStore` subscribers — with the FRESH snapshot.
 *
 * Compound store updaters that write the registry inside their body raise
 * `registryMutationDepth` so the bridge stays silent until the updater has
 * finished both writes and emits exactly once (never a stale intermediate).
 */
let registryMutationDepth = 0;

function runRegistryBatch<T>(fn: () => T): T {
  const isOuter = registryMutationDepth === 0;
  const beforeStore = isOuter ? storeSnapshot : null;
  const beforeRegVersion = isOuter ? getMapLayerRegistrySnapshot().version : -1;
  registryMutationDepth += 1;
  try {
    return fn();
  } finally {
    registryMutationDepth -= 1;
    if (
      isOuter &&
      (storeSnapshot !== beforeStore ||
        getMapLayerRegistrySnapshot().version !== beforeRegVersion)
    ) {
      emitChange();
    }
  }
}

subscribeMapLayerRegistry(() => {
  if (registryMutationDepth > 0) return;
  emitChange();
});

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
  const stamped: MapWorkspaceLayerState = {
    ...updated,
    revision: current.revision + 1,
  };
  storeSnapshot = {
    ...storeSnapshot,
    workspaces: {
      ...storeSnapshot.workspaces,
      [workspaceId]: stamped,
    },
  };
  if (registryMutationDepth === 0) {
    emitChange();
  }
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
    // Registry is the source of truth for cloud-backed rows.
    setRegistryVisibility(workspaceId, cloudId, visible);
  } else {
    const ws = storeSnapshot.workspaces[workspaceId];
    if (!ws || !ws.layersById[layerId]) {
      // Registry-native row (bare id, no unified-store counterpart): route
      // straight to the registry so panel CRUD never silently no-ops.
      setRegistryVisibility(workspaceId, layerId, visible);
      return;
    }
  }
  updateWorkspace(workspaceId, (current) => {
    const layer = current.layersById[layerId];
    if (!layer || layer.visible === visible) return null;
    return {
      ...current,
      layersById: {
        ...current.layersById,
        [layerId]: { ...layer, visible },
      },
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
    // Registry is the source of truth for cloud-backed rows.
    setRegistryOpacity(workspaceId, cloudId, clamped);
  } else {
    const ws = storeSnapshot.workspaces[workspaceId];
    if (!ws || !ws.layersById[layerId]) {
      // Registry-native row (bare id): route straight to the registry.
      setRegistryOpacity(workspaceId, layerId, clamped);
      return;
    }
  }
  updateWorkspace(workspaceId, (current) => {
    const layer = current.layersById[layerId];
    if (!layer || layer.opacity === clamped) return null;
    return {
      ...current,
      layersById: {
        ...current.layersById,
        [layerId]: { ...layer, opacity: clamped },
      },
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
    // Registry is the source of truth for cloud-backed rows.
    setRegistryPinned(workspaceId, cloudId, pinned);
  } else {
    const ws = storeSnapshot.workspaces[workspaceId];
    if (!ws || !ws.layersById[layerId]) {
      // Registry-native row (bare id): route straight to the registry.
      setRegistryPinned(workspaceId, layerId, pinned);
      return;
    }
  }
  updateWorkspace(workspaceId, (current) => {
    const layer = current.layersById[layerId];
    if (!layer || layer.persistence !== "ephemeral" || layer.pinned === pinned) return null;
    // Pin is strictly clear-protection and never mutates orderedLayerIds.
    return {
      ...current,
      layersById: {
        ...current.layersById,
        [layerId]: { ...layer, pinned },
      },
    };
  });
}

export function moveLayerByDelta(
  workspaceId: MapWorkspaceId,
  layerId: string,
  delta: -1 | 1,
): boolean {
  let nextCloudOrder: string[] | null = null;
  // Registry FIRST (single source of truth), then the unified view, so
  // subscribers never observe a stale pre-mutation snapshot.
  return runRegistryBatch(() => {
    const current = storeSnapshot.workspaces[workspaceId] ?? createEmptyWorkspace(workspaceId);
    const idx = current.orderedLayerIds.indexOf(layerId);
    const targetIdx = idx + delta;
    if (idx < 0 || targetIdx < 0 || targetIdx >= current.orderedLayerIds.length) return false;
    const targetId = current.orderedLayerIds[targetIdx];
    const sourceLayer = current.layersById[layerId];
    const targetLayer = current.layersById[targetId];
    if (!sourceLayer?.reorderable || !targetLayer?.reorderable) return false;
    const nextOrder = [...current.orderedLayerIds];
    [nextOrder[idx], nextOrder[targetIdx]] = [nextOrder[targetIdx], nextOrder[idx]];
    nextCloudOrder = nextOrder
      .map((id) => cloudIdFromMapLayerId(id))
      .filter((id): id is string => Boolean(id));
    if (nextCloudOrder.length >= 2) {
      syncRegistryWorkspaceLayerOrder(workspaceId, nextCloudOrder);
    }
    updateWorkspace(workspaceId, (cur) => ({ ...cur, orderedLayerIds: nextOrder }));
    return true;
  });
}

export function reorderLayer(
  workspaceId: MapWorkspaceId,
  fromId: string,
  toId: string,
): boolean {
  if (fromId === toId) return false;
  let nextCloudOrder: string[] | null = null;
  // Registry FIRST (single source of truth), then the unified view.
  return runRegistryBatch(() => {
    const current = storeSnapshot.workspaces[workspaceId] ?? createEmptyWorkspace(workspaceId);
    const fromIdx = current.orderedLayerIds.indexOf(fromId);
    const toIdx = current.orderedLayerIds.indexOf(toId);
    if (fromIdx < 0 || toIdx < 0) return false;
    const fromLayer = current.layersById[fromId];
    const toLayer = current.layersById[toId];
    if (!fromLayer?.reorderable || !toLayer?.reorderable) return false;
    const nextOrder = [...current.orderedLayerIds];
    const [item] = nextOrder.splice(fromIdx, 1);
    nextOrder.splice(toIdx, 0, item);
    nextCloudOrder = nextOrder
      .map((id) => cloudIdFromMapLayerId(id))
      .filter((id): id is string => Boolean(id));
    if (nextCloudOrder.length >= 2) {
      syncRegistryWorkspaceLayerOrder(workspaceId, nextCloudOrder);
    }
    updateWorkspace(workspaceId, (cur) => ({ ...cur, orderedLayerIds: nextOrder }));
    return true;
  });
}

export function removeLayer(workspaceId: MapWorkspaceId, layerId: string): boolean {
  // Registry FIRST (bare id for native rows, cloud id for shell ids), then
  // the unified view, so subscribers never observe a stale pre-mutation state.
  return runRegistryBatch(() => {
    const current = storeSnapshot.workspaces[workspaceId] ?? createEmptyWorkspace(workspaceId);
    const layer = current.layersById[layerId];
    if (!layer || !layer.removable) {
      // Registry-native row (bare id, no store counterpart): route straight to
      // the registry so panel remove never silently no-ops.
      if (!cloudIdFromMapLayerId(layerId)) {
        return removeRegistryLayer(workspaceId, layerId);
      }
      return false;
    }
    removeRegistryLayer(workspaceId, cloudIdFromMapLayerId(layerId) ?? layerId);
    updateWorkspace(workspaceId, (cur) => {
      const nextLayersById = { ...cur.layersById };
      delete nextLayersById[layerId];
      return {
        ...cur,
        orderedLayerIds: cur.orderedLayerIds.filter((id) => id !== layerId),
        layersById: nextLayersById,
        swipe: reconcileSwipe(cur.swipe, nextLayersById),
      };
    });
    return true;
  });
}

export function clearEphemeralLayers(workspaceId: MapWorkspaceId): string[] {
  const removedIds: string[] = [];
  // Registry FIRST: unpinned registry layers must never resurrect on the next
  // derived re-sync; then sweep the unified view.
  return runRegistryBatch(() => {
    const registryRemoved = clearRegistryUnpinned(workspaceId);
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
    const removedSet = new Set(removedIds);
    for (const regId of registryRemoved) {
      if (!removedSet.has(regId) && !removedSet.has(`${GEE_LAYER_ID_PREFIX}${regId}`)) {
        removedIds.push(regId);
        removedSet.add(regId);
      }
    }
    return removedIds;
  });
}

export function assignSwipeSlot(
  workspaceId: MapWorkspaceId,
  side: "left" | "right",
  layerId: string | null,
): void {
  // Registry projection FIRST, then the unified-view emission, so subscribers
  // reading derived cloud snapshots inside the callback see fresh state.
  runRegistryBatch(() => {
    const current = storeSnapshot.workspaces[workspaceId] ?? createEmptyWorkspace(workspaceId);
    if (layerId) {
      const target = current.layersById[layerId];
      if (!target || !target.swipeEligible) return;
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
    const nextSwipe = {
      ...current.swipe,
      leftLayerId: nextLeft,
      rightLayerId: nextRight,
      enabled,
    };
    mirrorSwipeToRegistry(workspaceId, nextSwipe);
    updateWorkspace(workspaceId, (cur) => ({ ...cur, swipe: nextSwipe }));
  });
}

export function setSwipePosition(workspaceId: MapWorkspaceId, positionPct: number): void {
  const clamped = clamp(positionPct, 2, 98);
  runRegistryBatch(() => {
    const current = storeSnapshot.workspaces[workspaceId] ?? createEmptyWorkspace(workspaceId);
    const baseSwipe = resolveSwipeMergeBaseline(workspaceId, current.swipe, current.layersById);
    if (baseSwipe.positionPct === clamped && sameMapSwipe(current.swipe, baseSwipe)) return;
    const nextSwipe = { ...baseSwipe, positionPct: clamped };
    mirrorSwipeToRegistry(workspaceId, nextSwipe);
    updateWorkspace(workspaceId, (cur) =>
      sameMapSwipe(cur.swipe, nextSwipe) ? null : { ...cur, swipe: nextSwipe },
    );
  });
}

export function clearSwipe(workspaceId: MapWorkspaceId): void {
  runRegistryBatch(() => {
    const current = storeSnapshot.workspaces[workspaceId] ?? createEmptyWorkspace(workspaceId);
    const baseSwipe = resolveSwipeMergeBaseline(workspaceId, current.swipe, current.layersById);
    if (
      !baseSwipe.enabled &&
      baseSwipe.leftLayerId === null &&
      baseSwipe.rightLayerId === null &&
      baseSwipe.positionPct === 50 &&
      sameMapSwipe(current.swipe, baseSwipe)
    ) {
      return;
    }
    const nextSwipe = {
      enabled: false,
      leftLayerId: null,
      rightLayerId: null,
      positionPct: 50,
    };
    mirrorSwipeToRegistry(workspaceId, nextSwipe);
    updateWorkspace(workspaceId, (cur) =>
      sameMapSwipe(cur.swipe, nextSwipe) ? null : { ...cur, swipe: nextSwipe },
    );
  });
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
  if (layer?.source.bbox) {
    requestZoomToBbox(workspaceId, layer.source.bbox, layerId);
    return true;
  }
  // Registry-native row (bare id): route the focus request to the registry.
  if (!cloudIdFromMapLayerId(layerId) && !layer) {
    return requestRegistryZoomToLayer(workspaceId, layerId);
  }
  return false;
}

export function getWorkspaceCloudSnapshot(
  workspaceId: MapWorkspaceId = "manual",
): CloudLayerStoreSnapshot {
  return deriveCloudSnapshot(workspaceId);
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
  // Single source of truth: the registry owns the record with an explicit
  // sourceKind resolved by the legacy adapter (local GIS files are classified
  // as `local_file`, never smuggled behind a `gee:` shell); this function
  // returns the same input shape while every read derives from the registry.
  // The zoom nonce shares the store focus sequence so cross-store requests
  // resolve newest-wins exactly like the legacy dual-write did.
  const zoomNonce = nextFocusSequence();
  registerRegistryLayer(
    workspaceId,
    legacyCloudLayerToRegistryInput({
      ...nextLayer,
      tileUrlTemplate: nextLayer.tileUrlTemplate ?? null,
    }),
    { autoZoom, placeOnTop: true, zoomNonce },
  );
  // The registry bridge notifies store subscribers with the fresh snapshot.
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
  // Registry FIRST (single source of truth) inside the transactional batch
  // so subscribers receive exactly ONE notification after swipe & zoom settle.
  runRegistryBatch(() => {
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
      { autoZoom: false, placeOnTop: true },
    );
    // Unified swipe view carries the `gee:<id>` shell; mapLayerIdFromCloudId
    // avoids double-prefixing ids that already carry the legacy shell.
    // The registry projection keeps bare cloud ids.
    const leftLayerId = mapLayerIdFromCloudId(clonedBefore.id);
    const rightLayerId = mapLayerIdFromCloudId(clonedAfter.id);
    const nextSwipe = {
      enabled: Boolean(leftLayerId && rightLayerId && leftLayerId !== rightLayerId),
      positionPct: 50,
      leftLayerId,
      rightLayerId,
    };
    mirrorSwipeToRegistry(workspaceId, nextSwipe);
    updateWorkspace(workspaceId, (current) => ({ ...current, swipe: nextSwipe }));
    if (autoZoom) {
      // Focus on the requested swipe extent with the SHARED focus sequence so
      // resolveEffectiveFocusRequest never treats this request as stale.
      requestRegistryZoomToBbox(workspaceId, bbox, null, nextFocusSequence());
    }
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
  // Legacy callers may hold persisted `gee:<id>` shells; registry keys are bare.
  const normalizedId = cloudIdFromMapLayerId(id) ?? id;
  const regSnap = getMapLayerRegistrySnapshot();
  const existing = selectRegistryOrderedLayers(regSnap, workspaceId).find(
    (layer) =>
      layer.id === normalizedId &&
      (isLegacyCloudFacadeRecord(layer) || isStandardSurfacableRaster(layer)),
  );
  const nextPalette =
    patch.palette !== undefined
      ? [...patch.palette]
      : (existing?.style.palette ?? existing?.legend.continuous?.palette);
  const nextVisMin =
    patch.visMin !== undefined
      ? patch.visMin
      : (existing?.style.visMin ?? existing?.legend.continuous?.min);
  const nextVisMax =
    patch.visMax !== undefined
      ? patch.visMax
      : (existing?.style.visMax ?? existing?.legend.continuous?.max);
  const hasLegendPatch =
    patch.visMin !== undefined || patch.visMax !== undefined || patch.palette !== undefined;
  updateRegistryLayer(workspaceId, normalizedId, {
    ...(patch.title !== undefined ? { title: patch.title } : {}),
    ...(patch.visible !== undefined ? { visible: patch.visible } : {}),
    ...(patch.opacity !== undefined ? { opacity: patch.opacity } : {}),
    ...(patch.pinned !== undefined ? { pinned: patch.pinned } : {}),
    ...(typeof patch.tileUrlTemplate === "string" && patch.tileUrlTemplate.length > 0
      ? {
          renderSpec: {
            renderKind: "raster_tiles" as const,
            tileUrlTemplate: patch.tileUrlTemplate,
            previewDataUrl: existing?.renderSpec.renderKind === "raster_image"
              ? existing.renderSpec.imageUrl
              : ((existing?.metadata?.legacyPreviewDataUrl as string | null | undefined) ?? null),
            bounds: existing?.bbox ?? undefined,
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
                    unit: existing?.legend.continuous?.unit,
                    palette: [...nextPalette],
                  },
                },
              }
            : {}),
        }
      : {}),
  });
  // The registry bridge notifies store subscribers with the fresh snapshot.
}

export function removeWorkspaceCloudLayer(
  id: string,
  workspaceId: MapWorkspaceId = "manual",
): void {
  // Legacy callers may hold persisted `gee:<id>` shells; registry keys are bare.
  removeRegistryLayer(workspaceId, cloudIdFromMapLayerId(id) ?? id);
}

export function clearUnpinnedWorkspaceCloudLayers(
  workspaceId: MapWorkspaceId = "manual",
): void {
  clearRegistryUnpinned(workspaceId);
}

export function setWorkspaceCloudSwipeState(
  patch: Partial<CloudSwipeState>,
  workspaceId: MapWorkspaceId = "manual",
): void {
  runRegistryBatch(() => {
    const current = storeSnapshot.workspaces[workspaceId] ?? createEmptyWorkspace(workspaceId);
    const baseSwipe = resolveSwipeMergeBaseline(workspaceId, current.swipe, current.layersById);
    const regSnap = getMapLayerRegistrySnapshot();
    const rasterCloudSlots = selectRegistryOrderedLayers(regSnap, workspaceId)
      .filter(
        (record) =>
          isLegacyCloudFacadeRecord(record) || isStandardSurfacableRaster(record),
      )
      .filter((record) => record.renderKind === "raster_tiles" || record.renderKind === "raster_image")
      .map((record) => `gee:${record.id}`);
    const merged: MapSwipeState = {
      ...baseSwipe,
      enabled: patch.enabled ?? baseSwipe.enabled,
      leftLayerId:
        patch.leftLayerId === undefined
          ? baseSwipe.leftLayerId
          : mapLayerIdFromCloudId(patch.leftLayerId),
      rightLayerId:
        patch.rightLayerId === undefined
          ? baseSwipe.rightLayerId
          : mapLayerIdFromCloudId(patch.rightLayerId),
      positionPct:
        typeof patch.positionPct === "number"
          ? clamp(patch.positionPct, 2, 98)
          : baseSwipe.positionPct,
    };
    // Auto-hydrate the L/R pair from raster cloud layers when enabling without
    // explicit slots (mirrors the previous cloud-side auto-fill behavior).
    if (
      merged.enabled &&
      (!merged.leftLayerId || !merged.rightLayerId) &&
      rasterCloudSlots.length >= 2
    ) {
      merged.leftLayerId = merged.leftLayerId ?? rasterCloudSlots[1];
      merged.rightLayerId = merged.rightLayerId ?? rasterCloudSlots[0];
    }
    const enabled = Boolean(
      merged.enabled &&
      merged.leftLayerId &&
      merged.rightLayerId &&
      merged.leftLayerId !== merged.rightLayerId,
    );
    const nextSwipe: MapSwipeState = {
      ...merged,
      enabled,
    };
    // Registry FIRST, then unified view inside runRegistryBatch so subscribers
    // fire ONCE with the fresh swipe state.
    mirrorSwipeToRegistry(workspaceId, nextSwipe);
    updateWorkspace(workspaceId, (cur) =>
      sameMapSwipe(cur.swipe, nextSwipe) ? null : { ...cur, swipe: nextSwipe },
    );
  });
}

export function zoomToWorkspaceCloudBbox(
  bbox: [number, number, number, number],
  workspaceId: MapWorkspaceId = "manual",
): void {
  requestRegistryZoomToBbox(workspaceId, bbox, null, nextFocusSequence());
}

export function resetWorkspaceCloudLayers(workspaceId: MapWorkspaceId): void {
  invalidateCloudSnapshotCache([workspaceId]);
  resetRegistryWorkspace(workspaceId);
}

export function migrateWorkspaceCloudLayers(
  fromWorkspaceId: MapWorkspaceId,
  toWorkspaceId: MapWorkspaceId,
): void {
  if (fromWorkspaceId === toWorkspaceId) return;
  // Registry migration moves every layer (cloud, local, compute, InSAR deck)
  // plus swipe and zoom state atomically; the derived cloud view follows and
  // its cache entries are dropped so stale snapshots can never survive.
  invalidateCloudSnapshotCache([fromWorkspaceId, toWorkspaceId]);
  migrateRegistryWorkspace(fromWorkspaceId, toWorkspaceId);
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

/**
 * Explicit Copy-on-Handoff helper: deep-clones cloud / vector / local GIS layers
 * (and active swipe pair if present) from an Agent session workspace into `"manual"`
 * with zero shared mutable references. Subsequent edits, deletions, or turn-reverts
 * in the source Agent workspace never affect `"manual"`.
 */
export function copyWorkspaceCloudLayersToManual(
  sourceWorkspaceId: MapWorkspaceId,
): number {
  if (sourceWorkspaceId === "manual") return 0;
  // Registry copy-on-handoff deep-clones every layer (cloud, local, compute,
  // InSAR deck) plus swipe state into "manual" with zero shared references.
  const copiedCount = copyRegistryWorkspaceTo(sourceWorkspaceId, "manual", {
    clearTurnSeq: true,
  });
  if (copiedCount === 0) return 0;
  // Focus the manual viewport on the copied extent (store-level zoom command).
  const manualCloud = deriveCloudSnapshot("manual");
  const unionBbox = computeUnionCloudBbox(manualCloud.layers);
  if (unionBbox) {
    requestZoomToBbox(
      "manual",
      {
        west: unionBbox[0],
        south: unionBbox[1],
        east: unionBbox[2],
        north: unionBbox[3],
        crs: "EPSG:4326",
      } as Bbox,
      manualCloud.layers[0]?.id ?? null,
    );
  }
  // The registry bridge notifies store subscribers with the fresh snapshot.
  return copiedCount;
}

/**
 * Atomic turn-revert rollback for session-scoped layers across ALL sourceKinds:
 * Removes all layers in `workspaceId` whose `createdAtEventSeq / agentTurnSeq >= beforeSeq`
 * (registry single source of truth) and drops the matching unified-stack rows so
 * no dangling swipe or inspector references survive.
 */
export function truncateWorkspaceCloudLayersFromSeq(
  workspaceId: MapWorkspaceId,
  beforeSeq: number,
): string[] {
  if (!Number.isFinite(beforeSeq) || beforeSeq < 0) return [];
  const registryRemoved = truncateRegistryWorkspaceFromSeq(workspaceId, beforeSeq);
  const removedSet = new Set<string>(registryRemoved);
  if (removedSet.size > 0) {
    updateWorkspace(workspaceId, (current) => {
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
      };
    });
  }
  return Array.from(removedSet);
}

export function resetWorkspaceLayers(workspaceId: MapWorkspaceId): void {
  resetRegistryWorkspace(workspaceId);
  updateWorkspace(workspaceId, () => createEmptyWorkspace(workspaceId));
}

export function resetMapLayerStoreForTest(): void {
  resetMapLayerRegistryForTest();
  cloudSnapshotCache.clear();
  storeSnapshot = {
    schemaVersion: 1,
    workspaces: {
      manual: createEmptyWorkspace("manual"),
    },
  };
  emitChange();
}
