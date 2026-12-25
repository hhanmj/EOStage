/**
 * Canonical 8-Anchor MapLibre Layer Stack for EOStage v0.2.0.
 *
 * All 8 anchors are zero-cost hidden background layers injected into
 * `buildGlobeMapStyle()`. Every managed layer inserts before its slot anchor,
 * guaranteeing that rasters NEVER bury place labels, catalog footprints,
 * user vectors, deck.gl layers, or the AOI boundary.
 */

import type { BackgroundLayerSpecification } from "maplibre-gl";
import type { MapLayerAnchorSlot } from "../mapLayers/types.ts";

export const ANCHOR_BASEMAP = "eostage-anchor-basemap" as const;
export const ANCHOR_RASTER_BOTTOM = "eostage-anchor-raster-bottom" as const;
export const ANCHOR_RASTER_TOP = "eostage-anchor-raster-top" as const;
export const ANCHOR_PLACE_LABELS = "eostage-anchor-place-labels" as const;
export const ANCHOR_CATALOG_FOOTPRINTS = "eostage-anchor-catalog-footprints" as const;
export const ANCHOR_VECTOR_TOP = "eostage-anchor-vector-top" as const;
export const ANCHOR_DECK_TOP = "eostage-anchor-deck-top" as const;
export const ANCHOR_AOI_TOP = "eostage-anchor-aoi-top" as const;

export const MAP_LAYER_ANCHOR_IDS = [
  ANCHOR_BASEMAP,
  ANCHOR_RASTER_BOTTOM,
  ANCHOR_RASTER_TOP,
  ANCHOR_PLACE_LABELS,
  ANCHOR_CATALOG_FOOTPRINTS,
  ANCHOR_VECTOR_TOP,
  ANCHOR_DECK_TOP,
  ANCHOR_AOI_TOP,
] as const;

export type MapLayerAnchorId = (typeof MAP_LAYER_ANCHOR_IDS)[number];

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
    case "raster_top":
      return ANCHOR_RASTER_TOP;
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
}

/**
 * Ensures all 8 canonical anchor layers exist on a MapLibre instance in order.
 * Safe to call repeatedly (idempotent).
 */
export function ensureMapLayerAnchors(map: MinimalAnchorMap): void {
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
    map.addLayer(createAnchorLayerSpec(id), beforeId);
  }
}
