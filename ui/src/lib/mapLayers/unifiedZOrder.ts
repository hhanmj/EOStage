/**
 * EOStage v0.2.0 — Deterministic 9-Anchor Z-Order Solver & Grouping Engine.
 *
 * Pure framework-agnostic logic (zero React, DOM, or MapLibre imports) that
 * enforces the canonical 9-anchor visual stack, origin-to-group/anchor routing,
 * reorder slot constraints, and bottom-up MapLibre render plan generation.
 */

import {
  UNIFIED_ANCHOR_AOI_TOP,
  UNIFIED_ANCHOR_BASEMAP,
  UNIFIED_ANCHOR_CATALOG_FOOTPRINTS,
  UNIFIED_ANCHOR_DECK_TOP,
  UNIFIED_ANCHOR_PLACE_LABELS,
  UNIFIED_ANCHOR_RASTER_BOTTOM,
  UNIFIED_ANCHOR_RASTER_TOP,
  UNIFIED_ANCHOR_SWIPE_CLIP,
  UNIFIED_ANCHOR_VECTOR_TOP,
  UNIFIED_MAP_LAYER_ANCHOR_IDS,
  type LayerGroupId,
  type LayerOrigin,
  type LayerRenderKind,
  type MapLayerAnchorId,
  type UnifiedMapLayer,
  type UnifiedWorkspaceSnapshot,
} from "./unifiedTypes.ts";

/** Canonical 9-anchor order from visually lowest (0) to visually highest (8). */
export const ANCHOR_ORDER_BOTTOM_UP: readonly MapLayerAnchorId[] = UNIFIED_MAP_LAYER_ANCHOR_IDS;

/** Rank lookup: 0 = basemap (lowest), 8 = aoi-top (highest). */
export const ANCHOR_RANK_MAP: Readonly<Record<MapLayerAnchorId, number>> = {
  [UNIFIED_ANCHOR_BASEMAP]: 0,
  [UNIFIED_ANCHOR_RASTER_BOTTOM]: 1,
  [UNIFIED_ANCHOR_RASTER_TOP]: 2,
  [UNIFIED_ANCHOR_SWIPE_CLIP]: 3,
  [UNIFIED_ANCHOR_PLACE_LABELS]: 4,
  [UNIFIED_ANCHOR_CATALOG_FOOTPRINTS]: 5,
  [UNIFIED_ANCHOR_VECTOR_TOP]: 6,
  [UNIFIED_ANCHOR_DECK_TOP]: 7,
  [UNIFIED_ANCHOR_AOI_TOP]: 8,
};

/** Canonical Layer Panel group display order from top to bottom. */
export const GROUP_DISPLAY_ORDER_TOP_DOWN: readonly LayerGroupId[] = [
  "aoi",
  "vectors_top",
  "search_footprints",
  "rasters",
  "terrain_relief",
  "basemap",
] as const;

/** Canonical UI badge i18n keys for all 8 LayerOrigin values (zero mislabeling). */
export const ORIGIN_BADGE_I18N_KEYS: Readonly<Record<LayerOrigin, string>> = {
  aoi_boundary: "layerOrigin.aoiBoundary",
  local_file: "layerOrigin.localFile",
  open_science: "layerOrigin.openScience",
  geo_compute: "layerOrigin.geoCompute",
  gee_cloud: "layerOrigin.geeCloud",
  insar_product: "layerOrigin.insarProduct",
  search_footprint: "layerOrigin.searchFootprint",
  xyz_basemap: "layerOrigin.xyzBasemap",
};

export function getAnchorRank(anchorId: MapLayerAnchorId): number {
  return ANCHOR_RANK_MAP[anchorId] ?? ANCHOR_RANK_MAP[UNIFIED_ANCHOR_RASTER_TOP];
}

export function isValidAnchorId(value: unknown): value is MapLayerAnchorId {
  return typeof value === "string" && Object.prototype.hasOwnProperty.call(ANCHOR_RANK_MAP, value);
}

/**
 * Resolves the canonical default `groupId` and `zSlot` anchor ceiling for any
 * `(origin, renderKind)` pair according to the 9-anchor visual stack contract.
 */
export function resolveDefaultGroupAndAnchor(
  origin: LayerOrigin,
  renderKind: LayerRenderKind,
  options?: { isPlaceLabels?: boolean },
): { groupId: LayerGroupId; zSlot: MapLayerAnchorId } {
  if (origin === "aoi_boundary" || renderKind === "aoi_outline") {
    return { groupId: "aoi", zSlot: UNIFIED_ANCHOR_AOI_TOP };
  }

  if (renderKind === "deck_overlay") {
    return { groupId: "vectors_top", zSlot: UNIFIED_ANCHOR_DECK_TOP };
  }

  if (renderKind === "hillshade_mdow" || renderKind === "terrain_dem") {
    return { groupId: "terrain_relief", zSlot: UNIFIED_ANCHOR_RASTER_BOTTOM };
  }

  if (origin === "xyz_basemap") {
    if (options?.isPlaceLabels) {
      return { groupId: "basemap", zSlot: UNIFIED_ANCHOR_PLACE_LABELS };
    }
    return { groupId: "basemap", zSlot: UNIFIED_ANCHOR_BASEMAP };
  }

  if (origin === "search_footprint") {
    return { groupId: "search_footprints", zSlot: UNIFIED_ANCHOR_CATALOG_FOOTPRINTS };
  }

  if (renderKind === "geojson_vector" || renderKind === "pmtiles_vector") {
    return { groupId: "vectors_top", zSlot: UNIFIED_ANCHOR_VECTOR_TOP };
  }

  return { groupId: "rasters", zSlot: UNIFIED_ANCHOR_RASTER_TOP };
}

const BASEMAP_ALLOWED_SLOTS: ReadonlySet<MapLayerAnchorId> = new Set([
  UNIFIED_ANCHOR_BASEMAP,
  UNIFIED_ANCHOR_PLACE_LABELS,
  UNIFIED_ANCHOR_RASTER_BOTTOM,
]);

/**
 * Enforces system-locked `groupId` and `zSlot` invariants for `aoi_boundary`
 * (always `aoi` / `eostage-anchor-aoi-top`) and `xyz_basemap` (restricted to
 * basemap / place-labels / raster-bottom strata) across upsert, update, and hydrate.
 */
export function enforceSystemSlotConstraints(
  origin: LayerOrigin,
  renderKind: LayerRenderKind,
  candidateGroupId?: LayerGroupId,
  candidateZSlot?: MapLayerAnchorId,
  options?: { isPlaceLabels?: boolean },
): { groupId: LayerGroupId; zSlot: MapLayerAnchorId } {
  const defaults = resolveDefaultGroupAndAnchor(origin, renderKind, options);

  if (origin === "aoi_boundary" || renderKind === "aoi_outline") {
    return { groupId: "aoi", zSlot: UNIFIED_ANCHOR_AOI_TOP };
  }

  if (origin === "xyz_basemap") {
    const zSlot =
      candidateZSlot && BASEMAP_ALLOWED_SLOTS.has(candidateZSlot)
        ? candidateZSlot
        : defaults.zSlot;
    const groupId: LayerGroupId =
      zSlot === UNIFIED_ANCHOR_RASTER_BOTTOM &&
      (renderKind === "terrain_dem" || renderKind === "hillshade_mdow")
        ? "terrain_relief"
        : "basemap";
    return { groupId, zSlot };
  }

  return {
    groupId: candidateGroupId ?? defaults.groupId,
    zSlot: candidateZSlot ?? defaults.zSlot,
  };
}

/**
 * Determines whether a layer is eligible for side-by-side swipe comparison.
 * Any two raster/imagery layers across any analytical origin (`local_file`,
 * `gee_cloud`, `geo_compute`, `open_science`, `insar_product`) are eligible.
 */
export function isDefaultSwipeEligible(
  origin: LayerOrigin,
  renderKind: LayerRenderKind,
): boolean {
  if (origin === "xyz_basemap" || origin === "aoi_boundary" || origin === "search_footprint") {
    return false;
  }
  return renderKind === "xyz_tile" || renderKind === "cog_image";
}

/**
 * Returns true if `source` and `target` may be reordered relative to each other.
 * Both layers must be marked `reorderable` and belong to the exact same `zSlot`
 * stratum (e.g. a local GeoTIFF can freely reorder above/below a GEE or InSAR
 * raster in `eostage-anchor-raster-top`, while AOI and basemaps cannot cross
 * into analytical rasters).
 */
export function canReorderLayers(
  source: Pick<UnifiedMapLayer, "reorderable" | "zSlot">,
  target: Pick<UnifiedMapLayer, "reorderable" | "zSlot">,
): boolean {
  if (!source.reorderable || !target.reorderable) return false;
  return source.zSlot === target.zSlot;
}

/**
 * Deterministically sorts a top-to-bottom `orderedLayerIds` array so that higher
 * anchor strata ALWAYS appear above lower anchor strata, while preserving the
 * exact user-defined relative order within each `zSlot`.
 *
 * Also deduplicates IDs and drops any ID missing from `layersById`.
 */
export function sortOrderedLayerIdsByStrata(
  orderedLayerIds: readonly string[],
  layersById: Readonly<Record<string, UnifiedMapLayer>>,
): string[] {
  const seen = new Set<string>();
  const indexed: Array<{ id: string; rank: number; originalIndex: number }> = [];

  for (let i = 0; i < orderedLayerIds.length; i += 1) {
    const id = orderedLayerIds[i];
    if (seen.has(id)) continue;
    const layer = layersById[id];
    if (!layer) continue;
    seen.add(id);
    indexed.push({
      id,
      rank: getAnchorRank(layer.zSlot),
      originalIndex: indexed.length,
    });
  }

  // Append any layers present in layersById that were missing from orderedLayerIds
  for (const id of Object.keys(layersById)) {
    if (seen.has(id)) continue;
    const layer = layersById[id];
    if (!layer) continue;
    seen.add(id);
    indexed.push({
      id,
      rank: getAnchorRank(layer.zSlot),
      originalIndex: indexed.length,
    });
  }

  // Descending rank (top-to-bottom display order), tie-broken by originalIndex
  indexed.sort((a, b) => {
    if (b.rank !== a.rank) return b.rank - a.rank;
    return a.originalIndex - b.originalIndex;
  });

  return indexed.map((entry) => entry.id);
}

/**
 * Returns the contiguous `[startIndex, endIndex]` (inclusive) slice in
 * `orderedLayerIds` occupied by layers sharing `zSlot`.
 */
export function getSlotIndexRange(
  orderedLayerIds: readonly string[],
  layersById: Readonly<Record<string, UnifiedMapLayer>>,
  zSlot: MapLayerAnchorId,
): { start: number; end: number } | null {
  let start = -1;
  let end = -1;
  for (let i = 0; i < orderedLayerIds.length; i += 1) {
    const layer = layersById[orderedLayerIds[i]];
    if (layer?.zSlot === zSlot) {
      if (start === -1) start = i;
      end = i;
    }
  }
  return start === -1 ? null : { start, end };
}

/**
 * Computes a new `orderedLayerIds` array after moving `layerId` to `targetIndex`
 * (in top-to-bottom coordinates). Rejects cross-slot moves and non-reorderable
 * targets by returning `null`.
 */
export function computeReorderedIds(
  orderedLayerIds: readonly string[],
  layersById: Readonly<Record<string, UnifiedMapLayer>>,
  layerId: string,
  targetIndex: number,
): string[] | null {
  const fromIdx = orderedLayerIds.indexOf(layerId);
  if (fromIdx < 0) return null;
  if (!Number.isInteger(targetIndex) || targetIndex < 0 || targetIndex >= orderedLayerIds.length) {
    return null;
  }
  if (fromIdx === targetIndex) return null;

  const source = layersById[layerId];
  const target = layersById[orderedLayerIds[targetIndex]];
  if (!source || !target) return null;
  if (!canReorderLayers(source, target)) return null;

  const next = [...orderedLayerIds];
  const [moved] = next.splice(fromIdx, 1);
  next.splice(targetIndex, 0, moved);
  return sortOrderedLayerIdsByStrata(next, layersById);
}

/**
 * Moves `layerId` one step up (`delta = -1`, visually higher) or down (`delta = 1`,
 * visually lower) within its compatible `zSlot` stratum. Returns `null` if blocked
 * by a slot boundary or non-reorderable neighbor.
 */
export function computeMovedByDeltaIds(
  orderedLayerIds: readonly string[],
  layersById: Readonly<Record<string, UnifiedMapLayer>>,
  layerId: string,
  delta: -1 | 1,
): string[] | null {
  const fromIdx = orderedLayerIds.indexOf(layerId);
  if (fromIdx < 0) return null;
  const targetIdx = fromIdx + delta;
  return computeReorderedIds(orderedLayerIds, layersById, layerId, targetIdx);
}

/** True when both the layer itself and its parent group are visible. */
export function isLayerEffectivelyVisible(
  workspace: Pick<UnifiedWorkspaceSnapshot, "groupVisible">,
  layer: Pick<UnifiedMapLayer, "groupId" | "style" | "hydrationStatus">,
): boolean {
  if (layer.hydrationStatus === "error") return false;
  return Boolean(layer.style.visible && workspace.groupVisible[layer.groupId]);
}

export interface RenderPlanEntry {
  layer: UnifiedMapLayer;
  /** MapLibre anchor ID to pass as `beforeId` to `map.moveLayer(id, beforeAnchorId)`. */
  beforeAnchorId: MapLayerAnchorId;
  /** Bottom-up rank across the entire rendered stack (0 = lowest). */
  renderRank: number;
  /** Bottom-up rank within `beforeAnchorId` (0 = lowest within slot). */
  intraSlotRank: number;
}

/**
 * Produces the deterministic bottom-to-top MapLibre render plan for a workspace.
 *
 * Iterating this array in order and placing each layer immediately before its
 * `beforeAnchorId` yields the exact same MapLibre layer stack regardless of
 * async tile load timing. When swipe compare is active, the right-side layer
 * routes to `eostage-anchor-swipe-clip` only if both layers exist, are
 * `swipeEligible`, and are effectively visible.
 */
export function buildRenderPlanBottomUp(
  workspace: UnifiedWorkspaceSnapshot,
): RenderPlanEntry[] {
  const sortedTopDown = sortOrderedLayerIdsByStrata(
    workspace.orderedLayerIds,
    workspace.layersById,
  );
  const leftSwipeLayer = workspace.swipe.leftLayerId
    ? workspace.layersById[workspace.swipe.leftLayerId]
    : undefined;
  const rightSwipeLayer = workspace.swipe.rightLayerId
    ? workspace.layersById[workspace.swipe.rightLayerId]
    : undefined;
  const activeSwipeRightId =
    workspace.swipe.active &&
    leftSwipeLayer &&
    rightSwipeLayer &&
    leftSwipeLayer.id !== rightSwipeLayer.id &&
    leftSwipeLayer.swipeEligible &&
    rightSwipeLayer.swipeEligible &&
    isLayerEffectivelyVisible(workspace, leftSwipeLayer) &&
    isLayerEffectivelyVisible(workspace, rightSwipeLayer)
      ? rightSwipeLayer.id
      : null;

  // Reverse top-down -> bottom-up so lower anchors & lower intra-slot layers come first.
  const visibleBottomUp: Array<{ layer: UnifiedMapLayer; beforeAnchorId: MapLayerAnchorId }> = [];
  for (let i = sortedTopDown.length - 1; i >= 0; i -= 1) {
    const layer = workspace.layersById[sortedTopDown[i]];
    if (!layer) continue;
    if (!isLayerEffectivelyVisible(workspace, layer)) continue;
    const beforeAnchorId =
      activeSwipeRightId && layer.id === activeSwipeRightId
        ? UNIFIED_ANCHOR_SWIPE_CLIP
        : layer.zSlot;
    visibleBottomUp.push({ layer, beforeAnchorId });
  }

  // Re-sort stably by effective beforeAnchorId ascending (so swipe-clip sits strictly
  // between raster-top and place-labels).
  const withIndex = visibleBottomUp.map((entry, idx) => ({ ...entry, idx }));
  withIndex.sort((a, b) => {
    const rankDiff = getAnchorRank(a.beforeAnchorId) - getAnchorRank(b.beforeAnchorId);
    return rankDiff !== 0 ? rankDiff : a.idx - b.idx;
  });

  const slotCounters = new Map<MapLayerAnchorId, number>();
  return withIndex.map((entry, renderRank) => {
    const intraSlotRank = slotCounters.get(entry.beforeAnchorId) ?? 0;
    slotCounters.set(entry.beforeAnchorId, intraSlotRank + 1);
    return {
      layer: entry.layer,
      beforeAnchorId: entry.beforeAnchorId,
      renderRank,
      intraSlotRank,
    };
  });
}

export interface UnifiedLayerGroupSection {
  groupId: LayerGroupId;
  visible: boolean;
  collapsed: boolean;
  /** Top-to-bottom ordered layers belonging to this group. */
  layers: UnifiedMapLayer[];
}

/**
 * Groups workspace layers into the 6 canonical panel sections in top-to-bottom order.
 * Pass `includeEmpty: true` to return all 6 groups even when empty.
 */
export function groupLayersForPanel(
  workspace: UnifiedWorkspaceSnapshot,
  options?: { includeEmpty?: boolean },
): UnifiedLayerGroupSection[] {
  const includeEmpty = options?.includeEmpty ?? false;
  const buckets = new Map<LayerGroupId, UnifiedMapLayer[]>();
  for (const groupId of GROUP_DISPLAY_ORDER_TOP_DOWN) {
    buckets.set(groupId, []);
  }

  const sortedTopDown = sortOrderedLayerIdsByStrata(
    workspace.orderedLayerIds,
    workspace.layersById,
  );
  for (const id of sortedTopDown) {
    const layer = workspace.layersById[id];
    if (!layer) continue;
    const list = buckets.get(layer.groupId);
    if (list) list.push(layer);
  }

  const sections: UnifiedLayerGroupSection[] = [];
  for (const groupId of GROUP_DISPLAY_ORDER_TOP_DOWN) {
    const layers = buckets.get(groupId) ?? [];
    if (!includeEmpty && layers.length === 0) continue;
    sections.push({
      groupId,
      visible: workspace.groupVisible[groupId] ?? true,
      collapsed: workspace.groupCollapsed[groupId] ?? false,
      layers,
    });
  }
  return sections;
}
