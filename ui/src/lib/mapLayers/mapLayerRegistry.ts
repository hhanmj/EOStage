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
  MapLayerBlendMode,
  MapLayerInput,
  MapLayerLegend,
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

/**
 * Legacy store-side id shell (`gee:<cloudId>`) that must never leak into the
 * registry: registry keys are bare cloud ids so GEE, local, compute and InSAR
 * layers share one flat id space without prefix smuggling.
 */
const GEE_LAYER_ID_PREFIX = "gee:";

function normalizeRegistryLayerId(rawId: string): string {
  if (!rawId.startsWith(GEE_LAYER_ID_PREFIX)) return rawId;
  const stripped = rawId.slice(GEE_LAYER_ID_PREFIX.length);
  return stripped.length > 0 ? stripped : rawId;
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
  if (renderKind === "hillshade_mdow") {
    // MDOW terrain shading sits directly beneath deformation rasters.
    return "raster_bottom";
  }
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

/**
 * Canonical layer-manager groups in display order. Geo-compute outputs and
 * catalog overlays share one "GeoCompute & Catalog" group because both are
 * analysis/search products rendered in the same stack band.
 */
export type RegistryLayerGroupKey =
  | "insar_deck"
  | "local_file"
  | "gee_cloud"
  | "geo_catalog";

export interface RegistryLayerGroup {
  key: RegistryLayerGroupKey;
  /** Source kinds folded into this group (for badge + filter consumers). */
  sourceKinds: readonly MapLayerSourceKind[];
  /** Top-to-bottom ordered layers; empty groups are omitted cleanly. */
  layers: MapLayerRecord[];
}

const REGISTRY_GROUP_ORDER: readonly { key: RegistryLayerGroupKey; sourceKinds: readonly MapLayerSourceKind[] }[] = [
  { key: "insar_deck", sourceKinds: ["insar_deck"] },
  { key: "local_file", sourceKinds: ["local_file"] },
  { key: "gee_cloud", sourceKinds: ["gee_cloud"] },
  { key: "geo_catalog", sourceKinds: ["geo_compute", "catalog_overlay"] },
];

/**
 * Standard 4-group selector for the Layer Manager UI:
 *   1. insar_deck        -> InSAR products
 *   2. local_file        -> local raster & vector
 *   3. gee_cloud         -> GEE cloud layers
 *   4. geo_catalog       -> GeoCompute & Catalog overlays
 * Empty groups are omitted so callers render only populated sections.
 */
export function selectRegistryGroupedLayers(
  snapshot: MapLayerRegistrySnapshot,
  workspaceId: MapWorkspaceId = "manual",
): RegistryLayerGroup[] {
  const ordered = selectRegistryOrderedLayers(snapshot, workspaceId);
  const groups: RegistryLayerGroup[] = [];
  for (const spec of REGISTRY_GROUP_ORDER) {
    const layers = ordered.filter((layer) => spec.sourceKinds.includes(layer.sourceKind));
    if (layers.length === 0) continue;
    groups.push({ key: spec.key, sourceKinds: [...spec.sourceKinds], layers });
  }
  return groups;
}

/** True when the record is a raster product eligible for Multiply blending. */
export function isRegistryRasterLayer(layer: MapLayerRecord): boolean {
  return layer.renderKind === "raster_tiles" || layer.renderKind === "raster_image";
}

export function registerLayer(
  workspaceId: MapWorkspaceId,
  input: MapLayerInput,
  options?: {
    autoZoom?: boolean;
    placeOnTop?: boolean;
    preserveExistingStyle?: boolean;
    /** Explicit zoom nonce so cross-store requests share one sequence counter. */
    zoomNonce?: number;
  },
): MapLayerRecord {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const autoZoom = options?.autoZoom ?? false;
  const placeOnTop = options?.placeOnTop ?? true;
  const preserveExistingStyle = options?.preserveExistingStyle ?? false;
  // Strip the legacy `gee:` store-side shell so registry ids stay bare for
  // every source kind; an existing persisted record under either spelling
  // keeps its data (migrated to the bare id) instead of being duplicated.
  const rawId = input.id;
  const storedId = normalizeRegistryLayerId(rawId);
  let stored!: MapLayerRecord;

  commitWorkspace(key, (bucket) => {
    const legacyShellRecord = rawId !== storedId ? bucket.layersById[rawId] : undefined;
    const existing = bucket.layersById[storedId] ?? legacyShellRecord;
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
      id: storedId,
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

    const nextLayersById = { ...bucket.layersById };
    if (legacyShellRecord && legacyShellRecord.id !== storedId) {
      delete nextLayersById[rawId];
    }
    nextLayersById[storedId] = record;
    const nextOrder = existing
      ? placeOnTop
        ? [storedId, ...bucket.order.filter((id) => id !== storedId && id !== rawId)]
        : (() => {
            const seen = new Set<string>();
            const out: string[] = [];
            for (const id of bucket.order) {
              const mapped = id === rawId ? storedId : id;
              if (seen.has(mapped)) continue;
              seen.add(mapped);
              out.push(mapped);
            }
            if (!seen.has(storedId)) {
              out.unshift(storedId);
            }
            return out;
          })()
      : [storedId, ...bucket.order.filter((id) => id !== rawId)];
    const mergedLayersById = recomputeZIndices(nextOrder, nextLayersById);
    stored = mergedLayersById[storedId];

    // When a legacy `gee:<id>` shell record migrates to its bare id, rewrite
    // every bucket reference (swipe L/R, inspector, probe) so an active swipe
    // or probe session survives the migration instead of being wiped by
    // sanitizeBucketRefs.
    let refs = bucket.swipe;
    let inspectedLayerId = bucket.inspectedLayerId;
    let probeLayerId = bucket.probeLayerId;
    if (legacyShellRecord && legacyShellRecord.id !== storedId) {
      const rewrite = (id: string | null): string | null =>
        id === rawId ? storedId : id;
      refs = {
        ...refs,
        leftLayerId: rewrite(refs.leftLayerId),
        rightLayerId: rewrite(refs.rightLayerId),
      };
      inspectedLayerId = rewrite(inspectedLayerId);
      probeLayerId = rewrite(probeLayerId);
    }

    const zoomCommand =
      autoZoom && isValidBbox(record.bbox)
        ? {
            nonce: options?.zoomNonce ?? zoomNonce++,
            layerId: storedId,
            bbox: [...record.bbox] as BboxTuple,
          }
        : bucket.zoomCommand;

    return {
      ...bucket,
      order: nextOrder,
      layersById: mergedLayersById,
      swipe: refs,
      inspectedLayerId,
      probeLayerId,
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
  // Legacy callers may still hold persisted `gee:<id>` shells; registry keys
  // are bare so normalize before lookup.
  const normalizedId = normalizeRegistryLayerId(layerId);
  let updated = false;
  commitWorkspace(key, (bucket) => {
    const existing = bucket.layersById[normalizedId];
    if (!existing) return bucket;
    updated = true;
    const nextVisible = patch.visible ?? existing.visible;
    const nextOpacity =
      patch.opacity !== undefined ? clampOpacity(patch.opacity) : existing.opacity;
    const nextRenderSpec = patch.renderSpec ? deepCloneValue(patch.renderSpec) : existing.renderSpec;
    const {
      colormapId,
      stretchMode,
      stretchVmin,
      stretchVmax,
      zeroAnchored,
      colormapSymmetricMaxMmYr,
      referenceLatLon,
      ...basePatch
    } = patch;
    const sharedUpdates = {
      ...basePatch,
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
    const nextLayer: MapLayerRecord =
      existing.sourceKind === "insar_deck"
        ? {
            ...existing,
            ...sharedUpdates,
            ...(colormapId !== undefined && colormapId !== null ? { colormapId } : {}),
            ...(stretchMode !== undefined ? { stretchMode } : {}),
            ...(stretchVmin !== undefined ? { stretchVmin } : {}),
            ...(stretchVmax !== undefined ? { stretchVmax } : {}),
            ...(colormapSymmetricMaxMmYr !== undefined ? { colormapSymmetricMaxMmYr } : {}),
            ...(referenceLatLon !== undefined ? { referenceLatLon } : {}),
          }
        : existing.sourceKind === "local_file" || existing.sourceKind === "geo_compute"
          ? {
              ...existing,
              ...sharedUpdates,
              ...(colormapId !== undefined ? { colormapId } : {}),
              ...(stretchVmin !== undefined ? { stretchVmin } : {}),
              ...(stretchVmax !== undefined ? { stretchVmax } : {}),
              ...(zeroAnchored !== undefined ? { zeroAnchored } : {}),
            }
          : {
              ...existing,
              ...sharedUpdates,
            };
    return {
      ...bucket,
      layersById: {
        ...bucket.layersById,
        [normalizedId]: nextLayer,
      },
    };
  });
  return updated;
}

export interface InsarRegistryDisplaySyncInput {
  id: string;
  colormap?: string | null;
  stretchMode?: "auto" | "symmetric" | "asymmetric";
  vabsOverrideMmYr?: number | null;
  p98AbsMmYr?: number | null;
  vminMmYr?: number | null;
  vmaxMmYr?: number | null;
  referenceLat?: number | null;
  referenceLon?: number | null;
}

export interface InsarRegistryUpsertInput extends InsarRegistryDisplaySyncInput {
  title: string;
  subtitle?: string;
  insarProjectId?: string | null;
  productKind?: string;
  workspaceDir?: string | null;
  boundsWgs84?: BboxTuple | null;
  unit?: string;
  visible?: boolean;
  opacity?: number;
  sourceKind?: string | null;
  referenceLat?: number | null;
  referenceLon?: number | null;
  operation?: string | null;
  managedByInsarMapBinding?: boolean;
}

function computeInsarDisplayFields(
  layer: InsarRegistryDisplaySyncInput,
  existing?: MapLayerRecord,
): {
  colormapId: string;
  stretchMode: "auto" | "symmetric" | "asymmetric";
  stretchVmin: number | null;
  stretchVmax: number | null;
  symMax: number | undefined;
} {
  const existingColormap =
    existing && existing.sourceKind === "insar_deck" ? existing.colormapId : undefined;
  const existingSymMax =
    existing && existing.sourceKind === "insar_deck"
      ? existing.colormapSymmetricMaxMmYr
      : undefined;
  const colormapId = layer.colormap?.trim() || existingColormap || "roma";
  const stretchMode: "auto" | "symmetric" | "asymmetric" =
    layer.stretchMode ??
    (layer.vabsOverrideMmYr != null &&
    Number.isFinite(layer.vabsOverrideMmYr) &&
    layer.vabsOverrideMmYr > 0
      ? "symmetric"
      : "auto");
  const fallbackAbs =
    typeof layer.vabsOverrideMmYr === "number" &&
    Number.isFinite(layer.vabsOverrideMmYr) &&
    layer.vabsOverrideMmYr > 0
      ? layer.vabsOverrideMmYr
      : typeof layer.p98AbsMmYr === "number" &&
          Number.isFinite(layer.p98AbsMmYr) &&
          layer.p98AbsMmYr > 0
        ? layer.p98AbsMmYr
        : null;
  const hasAsym =
    stretchMode === "asymmetric" &&
    typeof layer.vminMmYr === "number" &&
    Number.isFinite(layer.vminMmYr) &&
    typeof layer.vmaxMmYr === "number" &&
    Number.isFinite(layer.vmaxMmYr) &&
    layer.vminMmYr < layer.vmaxMmYr;

  const stretchVmin = hasAsym
    ? (layer.vminMmYr as number)
    : fallbackAbs !== null
      ? -fallbackAbs
      : null;
  const stretchVmax = hasAsym
    ? (layer.vmaxMmYr as number)
    : fallbackAbs !== null
      ? fallbackAbs
      : null;
  const symMax = hasAsym
    ? Math.max(Math.abs(stretchVmin as number), Math.abs(stretchVmax as number))
    : fallbackAbs ?? existingSymMax;

  return { colormapId, stretchMode, stretchVmin, stretchVmax, symMax };
}

/**
 * Keeps an existing `insar_deck` record in MapLayerRegistry synchronized across
 * top-level display fields (`colormapId`, `stretchMode`, `stretchVmin`, `stretchVmax`,
 * `colormapSymmetricMaxMmYr`), `metadata.*`, and continuous legend/style bounds.
 */
export function syncInsarOverlayToMapLayerRegistry(
  workspaceId: MapWorkspaceId,
  layer: InsarRegistryDisplaySyncInput,
): boolean {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const normalizedId = normalizeRegistryLayerId(layer.id);
  const existing = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), key).layersById[normalizedId];
  if (!existing || existing.sourceKind !== "insar_deck") {
    return false;
  }

  const { colormapId, stretchMode, stretchVmin, stretchVmax, symMax } =
    computeInsarDisplayFields(layer, existing);

  const nextLegend =
    existing.legend.continuous && stretchVmin !== null && stretchVmax !== null
      ? {
          ...existing.legend,
          continuous: {
            ...existing.legend.continuous,
            min: stretchVmin,
            max: stretchVmax,
          },
        }
      : existing.legend;

  const referenceLatLon: [number, number] | undefined =
    layer.referenceLat != null &&
    layer.referenceLon != null &&
    Number.isFinite(layer.referenceLat) &&
    Number.isFinite(layer.referenceLon)
      ? [layer.referenceLat, layer.referenceLon]
      : undefined;

  return updateLayer(key, normalizedId, {
    colormapId,
    stretchMode,
    stretchVmin,
    stretchVmax,
    ...(symMax !== undefined ? { colormapSymmetricMaxMmYr: symMax } : {}),
    ...(referenceLatLon !== undefined ? { referenceLatLon } : {}),
    legend: nextLegend,
    style: {
      ...(stretchVmin !== null ? { visMin: stretchVmin } : {}),
      ...(stretchVmax !== null ? { visMax: stretchVmax } : {}),
    },
    metadata: {
      ...existing.metadata,
      colormapId,
      stretchMode,
      stretchVmin,
      stretchVmax,
    },
  });
}

/**
 * Registers a first-class `insar_deck` record for a HyP3->MintPy or local
 * single-pair Burst overlay in MapLayerRegistry, or updates it in place if
 * already present. Uses `renderKind: "deck_layer"` so MapLibre does not
 * double-render layers already drawn by `insarMapBinding`, while keeping
 * visibility, opacity, removal, and Crameri display metadata unified in
 * `GisLayerManagerPanel`.
 */
export function upsertInsarOverlayInMapLayerRegistry(
  workspaceId: MapWorkspaceId,
  input: InsarRegistryUpsertInput,
): MapLayerRecord {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const normalizedId = normalizeRegistryLayerId(input.id);
  const existing = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), key).layersById[normalizedId];
  const { colormapId, stretchMode, stretchVmin, stretchVmax, symMax } =
    computeInsarDisplayFields(input, existing);
  const referenceLatLon: [number, number] | undefined =
    input.referenceLat != null &&
    input.referenceLon != null &&
    Number.isFinite(input.referenceLat) &&
    Number.isFinite(input.referenceLon)
      ? [input.referenceLat, input.referenceLon]
      : existing && existing.sourceKind === "insar_deck"
        ? existing.referenceLatLon
        : undefined;
  const unit = input.unit ?? "mm/yr";
  const nextBbox = isValidBbox(input.boundsWgs84)
    ? ([...input.boundsWgs84] as BboxTuple)
    : existing?.bbox ?? null;
  const nextVisible = input.visible ?? existing?.visible ?? true;
  const nextOpacity = clampOpacity(input.opacity ?? existing?.opacity ?? 0.85);
  const existingLegendCont = existing?.legend.continuous;
  const legend: MapLayerLegend =
    stretchVmin !== null && stretchVmax !== null
      ? {
          ...(existing?.legend ?? {}),
          continuous: {
            min: stretchVmin,
            max: stretchVmax,
            unit: existingLegendCont?.unit ?? unit,
            palette: existingLegendCont?.palette ?? [],
          },
        }
      : existing?.legend ?? {};
  const projectId =
    input.insarProjectId?.trim() ||
    (existing && existing.sourceKind === "insar_deck" ? existing.insarProjectId : "") ||
    input.workspaceDir?.trim() ||
    normalizedId;
  const managedFlag = input.managedByInsarMapBinding ?? true;
  const metadata: Record<string, unknown> = {
    ...(existing?.metadata ?? {}),
    ...(input.sourceKind ? { source_kind: input.sourceKind } : {}),
    colormapId,
    stretchMode,
    stretchVmin,
    stretchVmax,
    ...(managedFlag ? { managedByInsarMapBinding: true } : {}),
  };

  if (existing && existing.sourceKind === "insar_deck") {
    updateLayer(key, normalizedId, {
      title: input.title || existing.title,
      ...(input.subtitle !== undefined ? { subtitle: input.subtitle } : {}),
      bbox: nextBbox,
      visible: nextVisible,
      opacity: nextOpacity,
      colormapId,
      stretchMode,
      stretchVmin,
      stretchVmax,
      ...(symMax !== undefined ? { colormapSymmetricMaxMmYr: symMax } : {}),
      legend,
      style: {
        ...(stretchVmin !== null ? { visMin: stretchVmin } : {}),
        ...(stretchVmax !== null ? { visMax: stretchVmax } : {}),
      },
      metadata,
    });
    return selectWorkspaceBucket(getMapLayerRegistrySnapshot(), key).layersById[normalizedId];
  }

  return registerLayer(
    key,
    {
      id: normalizedId,
      sourceKind: "insar_deck",
      insarProjectId: projectId,
      productKind: input.productKind ?? "los_velocity",
      ...(referenceLatLon ? { referenceLatLon } : {}),
      ...(symMax !== undefined ? { colormapSymmetricMaxMmYr: symMax } : {}),
      colormapId,
      stretchMode,
      stretchVmin,
      stretchVmax,
      ...(input.workspaceDir ? { mintpyWorkspaceDir: input.workspaceDir } : {}),
      title: input.title,
      ...(input.subtitle !== undefined ? { subtitle: input.subtitle } : {}),
      renderKind: "deck_layer",
      renderSpec: {
        renderKind: "deck_layer",
        deckLayerId: normalizedId,
        deckLayerType: "insar_overlay",
        deckProps: managedFlag ? { managedByInsarMapBinding: true } : {},
      },
      bbox: nextBbox,
      visible: nextVisible,
      opacity: nextOpacity,
      removable: true,
      swipeEligible: false,
      legend,
      style: {
        visible: nextVisible,
        opacity: nextOpacity,
        ...(stretchVmin !== null ? { visMin: stretchVmin } : {}),
        ...(stretchVmax !== null ? { visMax: stretchVmax } : {}),
      },
      provenance: {
        insarProjectId: projectId,
        localPath: input.workspaceDir ?? null,
        operation: input.operation ?? input.sourceKind ?? "insar_overlay",
        createdAt: Date.now(),
      },
      metadata,
    },
    { autoZoom: false, placeOnTop: true },
  );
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

/**
 * Atomically toggles the raster blend mode used when compositing a deformation
 * layer over the terrain hillshade basemap. Only `normal` / `multiply` are
 * accepted; unknown values are rejected without touching state.
 */
export function setBlendMode(
  workspaceId: MapWorkspaceId,
  layerId: string,
  blendMode: MapLayerBlendMode,
): boolean {
  if (blendMode !== "normal" && blendMode !== "multiply") return false;
  return updateLayer(workspaceId, layerId, { style: { blendMode } });
}

export function removeLayer(workspaceId: MapWorkspaceId, layerId: string): boolean {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const normalizedId = normalizeRegistryLayerId(layerId);
  let removed = false;
  commitWorkspace(key, (bucket) => {
    const existing = bucket.layersById[normalizedId];
    if (!existing || !existing.removable) return bucket;
    removed = true;
    const nextOrder = bucket.order.filter((id) => id !== normalizedId);
    const nextLayersById = { ...bucket.layersById };
    delete nextLayersById[normalizedId];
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
  const normalizedSourceId = normalizeRegistryLayerId(sourceId);
  const normalizedTargetId = normalizeRegistryLayerId(targetId);
  let moved = false;
  commitWorkspace(key, (bucket) => {
    const src = bucket.layersById[normalizedSourceId];
    const dst = bucket.layersById[normalizedTargetId];
    if (!src || !dst || !src.reorderable || !dst.reorderable) return bucket;
    const fromIdx = bucket.order.indexOf(normalizedSourceId);
    const toIdx = bucket.order.indexOf(normalizedTargetId);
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
  // Normalize every caller-supplied id (legacy `gee:` shells included).
  const normalizedDesired = desiredTopDownOrder.map(normalizeRegistryLayerId);
  let changed = false;
  commitWorkspace(key, (bucket) => {
    const validDesired = normalizedDesired.filter((id) => Boolean(bucket.layersById[id]));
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
  const normalizedId = normalizeRegistryLayerId(layerId);
  const idx = bucket.order.indexOf(normalizedId);
  if (idx <= 0) return false;
  return reorderLayer(workspaceId, normalizedId, bucket.order[idx - 1]);
}

/** Moves a layer 1 step toward the bottom of the visual stack (index + 1 in top-down order). */
export function moveLayerDown(workspaceId: MapWorkspaceId, layerId: string): boolean {
  const bucket = getBucket(workspaceId);
  const normalizedId = normalizeRegistryLayerId(layerId);
  const idx = bucket.order.indexOf(normalizedId);
  if (idx < 0 || idx >= bucket.order.length - 1) return false;
  return reorderLayer(workspaceId, normalizedId, bucket.order[idx + 1]);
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
        patch.leftLayerId !== undefined
          ? (patch.leftLayerId ? normalizeRegistryLayerId(patch.leftLayerId) : null)
          : bucket.swipe.leftLayerId,
      rightLayerId:
        patch.rightLayerId !== undefined
          ? (patch.rightLayerId ? normalizeRegistryLayerId(patch.rightLayerId) : null)
          : bucket.swipe.rightLayerId,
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
  const normalizedId = layerId ? normalizeRegistryLayerId(layerId) : null;
  commitWorkspace(key, (bucket) => ({
    ...bucket,
    inspectedLayerId: normalizedId && bucket.layersById[normalizedId] ? normalizedId : null,
  }));
}

export function setProbeLayer(
  workspaceId: MapWorkspaceId,
  layerId: string | null,
): void {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const normalizedId = layerId ? normalizeRegistryLayerId(layerId) : null;
  commitWorkspace(key, (bucket) => ({
    ...bucket,
    probeLayerId: normalizedId && bucket.layersById[normalizedId] ? normalizedId : null,
  }));
}

export function requestZoomToLayer(
  workspaceId: MapWorkspaceId,
  layerId: string,
): boolean {
  const key = normalizeRegistryWorkspaceId(workspaceId);
  const normalizedId = normalizeRegistryLayerId(layerId);
  const bucket = getBucket(key);
  const layer = bucket.layersById[normalizedId];
  if (!layer || !isValidBbox(layer.bbox)) return false;
  commitWorkspace(key, (cur) => ({
    ...cur,
    zoomCommand: {
      nonce: zoomNonce++,
      layerId: normalizedId,
      bbox: [...layer.bbox!] as BboxTuple,
    },
  }));
  return true;
}

export function requestZoomToBbox(
  workspaceId: MapWorkspaceId,
  bbox: BboxTuple,
  layerId: string | null = null,
  nonce?: number,
): boolean {
  if (!isValidBbox(bbox)) return false;
  const key = normalizeRegistryWorkspaceId(workspaceId);
  commitWorkspace(key, (cur) => ({
    ...cur,
    zoomCommand: {
      nonce: nonce ?? zoomNonce++,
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
