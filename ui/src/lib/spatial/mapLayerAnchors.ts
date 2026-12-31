/**
 * Canonical 9-Anchor MapLibre Layer Stack for EOStage v0.2.0.
 *
 * All 9 anchors are zero-cost hidden background layers injected into
 * `buildGlobeMapStyle()`. Every managed layer inserts before its slot anchor,
 * guaranteeing that rasters NEVER bury place labels, catalog footprints,
 * user vectors, deck.gl layers, or the AOI boundary.
 */

import type { BackgroundLayerSpecification } from "maplibre-gl";
import type { MapLayerAnchorSlot } from "../mapLayers/types.ts";

export const ANCHOR_BASEMAP = "eostage-anchor-basemap" as const;
export const ANCHOR_RASTER_BOTTOM = "eostage-anchor-raster-bottom" as const;
export const ANCHOR_RASTER_TOP = "eostage-anchor-raster-top" as const;
export const ANCHOR_SWIPE_CLIP = "eostage-anchor-swipe-clip" as const;
export const ANCHOR_PLACE_LABELS = "eostage-anchor-place-labels" as const;
export const ANCHOR_CATALOG_FOOTPRINTS = "eostage-anchor-catalog-footprints" as const;
export const ANCHOR_VECTOR_TOP = "eostage-anchor-vector-top" as const;
export const ANCHOR_DECK_TOP = "eostage-anchor-deck-top" as const;
export const ANCHOR_AOI_TOP = "eostage-anchor-aoi-top" as const;

export const MAP_LAYER_ANCHOR_IDS = [
  ANCHOR_BASEMAP,
  ANCHOR_RASTER_BOTTOM,
  ANCHOR_RASTER_TOP,
  ANCHOR_SWIPE_CLIP,
  ANCHOR_PLACE_LABELS,
  ANCHOR_CATALOG_FOOTPRINTS,
  ANCHOR_VECTOR_TOP,
  ANCHOR_DECK_TOP,
  ANCHOR_AOI_TOP,
] as const;

/** Canonical bottom-to-top ordering across all 9 MapLibre anchor layers. */
export const ANCHOR_ORDER_BOTTOM_UP: readonly MapLayerAnchorId[] = MAP_LAYER_ANCHOR_IDS;

export type MapLayerAnchorId = (typeof MAP_LAYER_ANCHOR_IDS)[number];

const PRE_LABEL_ANCHOR_SET = new Set<MapLayerAnchorId>([
  ANCHOR_BASEMAP,
  ANCHOR_RASTER_BOTTOM,
  ANCHOR_RASTER_TOP,
  ANCHOR_SWIPE_CLIP,
]);

export function createAnchorLayerSpec(id: MapLayerAnchorId): BackgroundLayerSpecification {
  return {
    id,
    type: "background",
    layout: { visibility: "none" },
    paint: { "background-opacity": 0 },
  };
}

export function resolveBeforeAnchorId(slot: MapLayerAnchorSlot): MapLayerAnchorId {
  switch (slot) {
    case "basemap":
      return ANCHOR_BASEMAP;
    case "raster_bottom":
      return ANCHOR_RASTER_BOTTOM;
    case "raster_top":
      return ANCHOR_RASTER_TOP;
    case "swipe_clip":
      return ANCHOR_SWIPE_CLIP;
    case "place_labels":
      return ANCHOR_PLACE_LABELS;
    case "catalog_footprints":
      return ANCHOR_CATALOG_FOOTPRINTS;
    case "vector_top":
      return ANCHOR_VECTOR_TOP;
    case "deck_top":
      return ANCHOR_DECK_TOP;
    case "aoi_top":
      return ANCHOR_AOI_TOP;
    default:
      return ANCHOR_RASTER_TOP;
  }
}

export interface MinimalAnchorMap {
  getLayer(id: string): unknown;
  addLayer(layer: BackgroundLayerSpecification, beforeId?: string): void;
  getStyle?: () => { layers?: Array<{ id: string; type?: string }> } | undefined;
}

/**
 * Ensures all canonical anchor layers exist on a MapLibre instance in strict
 * bottom-to-top order. On custom styles without pre-inserted anchors, places
 * basemap/raster/swipe anchors strictly below the first existing symbol/label
 * layer so rasters and swipe never bury map labels. Safe to call repeatedly.
 */
export function ensureMapLayerAnchors(map: MinimalAnchorMap): void {
  const styleLayers = typeof map.getStyle === "function" ? map.getStyle()?.layers : undefined;
  const firstSymbolLayerId = Array.isArray(styleLayers)
    ? styleLayers.find((layer) => layer && layer.type === "symbol")?.id
    : undefined;

  for (let i = 0; i < MAP_LAYER_ANCHOR_IDS.length; i += 1) {
    const id = MAP_LAYER_ANCHOR_IDS[i];
    if (map.getLayer(id)) continue;
    let beforeId: string | undefined;
    for (let j = i + 1; j < MAP_LAYER_ANCHOR_IDS.length; j += 1) {
      if (map.getLayer(MAP_LAYER_ANCHOR_IDS[j])) {
        beforeId = MAP_LAYER_ANCHOR_IDS[j];
        break;
      }
    }
    if (!beforeId && firstSymbolLayerId && PRE_LABEL_ANCHOR_SET.has(id)) {
      beforeId = firstSymbolLayerId;
    }
    map.addLayer(createAnchorLayerSpec(id), beforeId);
  }
}

/**
 * Verifies that all 9 canonical anchor layers exist on `map` and, when
 * `map.getStyle()?.layers` is available, appear in strictly ascending
 * bottom-to-top order. Throws an `Error` on the first violation.
 */
export function assertAnchorOrder(map: MinimalAnchorMap): void {
  for (const id of ANCHOR_ORDER_BOTTOM_UP) {
    if (!map.getLayer(id)) {
      throw new Error(`Missing MapLibre anchor layer: ${id}`);
    }
  }
  const styleLayers = typeof map.getStyle === "function" ? map.getStyle()?.layers : undefined;
  if (!Array.isArray(styleLayers)) return;

  let prevIdx = -1;
  let prevId: MapLayerAnchorId | null = null;
  for (const id of ANCHOR_ORDER_BOTTOM_UP) {
    const idx = styleLayers.findIndex((layer) => layer?.id === id);
    if (idx < 0) {
      throw new Error(`Anchor layer missing from style stack: ${id}`);
    }
    if (idx <= prevIdx) {
      throw new Error(
        `MapLibre anchor order violation: ${prevId} (index ${prevIdx}) must be strictly below ${id} (index ${idx})`,
      );
    }
    prevIdx = idx;
    prevId = id;
  }
}
