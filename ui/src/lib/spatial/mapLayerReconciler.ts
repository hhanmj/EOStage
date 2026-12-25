/**
 * Idempotent MapLibre Layer Reconciler for EOStage v0.2.0.
 *
 * Reconciles `MapLayerRecord[]` (bottom-to-top) from `MapLayerRegistry` into a
 * MapLibre GL JS instance using the 8 canonical `eostage-anchor-*` layers:
 * - Rasters ALWAYS mount below `eostage-anchor-raster-top` (never burying place
 *   labels, catalog footprints, user vectors, or AOI).
 * - Vectors ALWAYS mount below `eostage-anchor-vector-top` (or
 *   `eostage-anchor-catalog-footprints` for catalog overlays).
 * - `moveLayer` enforces deterministic z-order on drag-reorder.
 * - `onBeforeStyleReload()` + subsequent `reconcile()` rebuilds every layer
 *   cleanly after `map.setStyle()` with ZERO orphan sources or layers.
 */

import type { BboxTuple, MapLayerRecord, MapLayerRenderKind } from "../mapLayers/types.ts";
import {
  ANCHOR_CATALOG_FOOTPRINTS,
  ANCHOR_RASTER_TOP,
  ANCHOR_VECTOR_TOP,
  ensureMapLayerAnchors,
  resolveBeforeAnchorId,
  type MapLayerAnchorId,
} from "./mapLayerAnchors.ts";
import { DeckOverlayBridge, type DeckOverlaySink } from "./deckOverlayBridge.ts";

export interface MapReconcilerTarget {
  getSource(id: string): unknown;
  addSource(id: string, source: Record<string, unknown>): void;
  removeSource(id: string): void;
  getLayer(id: string): unknown;
  addLayer(layer: Record<string, unknown>, beforeId?: string): void;
  removeLayer(id: string): void;
  moveLayer(id: string, beforeId?: string): void;
  setPaintProperty(layerId: string, name: string, value: unknown): void;
  setLayoutProperty(layerId: string, name: string, value: unknown): void;
}

interface OwnedLayerEntry {
  recordId: string;
  renderKind: MapLayerRenderKind;
  sourceId: string;
  layerIds: string[];
  anchorId: MapLayerAnchorId;
  sourceSignature: string;
  geojsonDataRef?: Record<string, unknown>;
}

const SOURCE_PREFIX = "eostage-reg-src-";
const LAYER_PREFIX = "eostage-reg-lyr-";

function sanitizeId(id: string): string {
  return id.replace(/[^a-zA-Z0-9_-]/g, "_");
}

function sourceIdFor(recordId: string): string {
  return `${SOURCE_PREFIX}${sanitizeId(recordId)}`;
}

function layerPrefixFor(recordId: string): string {
  return `${LAYER_PREFIX}${sanitizeId(recordId)}`;
}

function bboxToImageCoordinates(
  bbox: BboxTuple,
): [[number, number], [number, number], [number, number], [number, number]] {
  const [west, south, east, north] = bbox;
  return [
    [west, north],
    [east, north],
    [east, south],
    [west, south],
  ];
}

function computeSourceSignature(record: MapLayerRecord): string {
  const spec = record.renderSpec;
  switch (spec.renderKind) {
    case "raster_tiles":
      return `tiles:${spec.tileUrlTemplate}|${spec.tileSize ?? 256}|${spec.minZoom ?? 0}|${spec.maxZoom ?? 22}|${(spec.bounds ?? []).join(",")}`;
    case "raster_image":
      return `image:${spec.imageUrl}|${(spec.coordinates ?? bboxToImageCoordinates(spec.bounds)).flat().join(",")}`;
    case "vector_geojson":
      return "geojson";
    case "deck_layer":
      return `deck:${spec.deckLayerId}`;
  }
}

function resolveAnchorForRecord(record: MapLayerRecord): MapLayerAnchorId {
  if (record.renderKind === "raster_tiles" || record.renderKind === "raster_image") {
    return ANCHOR_RASTER_TOP;
  }
  if (record.renderKind === "vector_geojson") {
    return record.anchorSlot === "catalog_footprints"
      ? ANCHOR_CATALOG_FOOTPRINTS
      : ANCHOR_VECTOR_TOP;
  }
  return resolveBeforeAnchorId(record.anchorSlot);
}

export class MapLayerReconciler {
  private owned = new Map<string, OwnedLayerEntry>();
  private deckBridge: DeckOverlayBridge;

  constructor(options?: { deckSink?: DeckOverlaySink | null }) {
    this.deckBridge = new DeckOverlayBridge(options?.deckSink ?? null);
  }

  setDeckSink(sink: DeckOverlaySink | null): void {
    this.deckBridge.setSink(sink);
  }

  getOwnedSourceIds(): string[] {
    return Array.from(this.owned.values()).map((entry) => entry.sourceId);
  }

  getOwnedLayerIds(): string[] {
    const ids: string[] = [];
    for (const entry of this.owned.values()) {
      ids.push(...entry.layerIds);
    }
    return ids;
  }

  getDeckBridge(): DeckOverlayBridge {
    return this.deckBridge;
  }

  /**
   * Call immediately before `map.setStyle(...)` so internal tracking resets
   * cleanly and the next `reconcile()` on `style.load` rebuilds from scratch.
   */
  onBeforeStyleReload(): void {
    this.owned.clear();
    this.deckBridge.reset();
  }

  /**
   * Removes all owned MapLibre layers & sources from `map` and resets tracking.
   */
  dispose(map: MapReconcilerTarget | null | undefined): void {
    if (map) {
      for (const entry of this.owned.values()) {
        this.teardownEntry(map, entry);
      }
    }
    this.owned.clear();
    this.deckBridge.reset();
  }

  /**
   * Idempotently reconciles `recordsBottomUp` (ordered bottom-to-top) onto `map`.
   */
  reconcile(map: MapReconcilerTarget, recordsBottomUp: readonly MapLayerRecord[]): void {
    ensureMapLayerAnchors(map as never);

    const mapLibreRecords: MapLayerRecord[] = [];
    const deckRecords: MapLayerRecord[] = [];
    for (const record of recordsBottomUp) {
      if (record.renderKind === "deck_layer") {
        deckRecords.push(record);
      } else {
        mapLibreRecords.push(record);
      }
    }

    this.deckBridge.reconcile(deckRecords);

    const desiredIds = new Set(mapLibreRecords.map((r) => r.id));

    // 1. Remove stale entries no longer in desired set
    for (const [recordId, entry] of Array.from(this.owned.entries())) {
      if (!desiredIds.has(recordId)) {
        this.teardownEntry(map, entry);
        this.owned.delete(recordId);
      }
    }

    // 2. Mount or update each desired MapLibre record
    for (const record of mapLibreRecords) {
      const existing = this.owned.get(record.id);
      const nextSig = computeSourceSignature(record);
      const nextAnchor = resolveAnchorForRecord(record);

      const mapStillHasEntry =
        existing !== undefined &&
        Boolean(map.getSource(existing.sourceId)) &&
        existing.layerIds.every((id) => Boolean(map.getLayer(id)));

      if (
        existing &&
        mapStillHasEntry &&
        existing.renderKind === record.renderKind &&
        existing.sourceSignature === nextSig &&
        existing.anchorId === nextAnchor
      ) {
        this.updateExistingEntry(map, existing, record);
      } else {
        if (existing) {
          this.teardownEntry(map, existing);
          this.owned.delete(record.id);
        }
        const mounted = this.mountEntry(map, record, nextAnchor, nextSig);
        if (mounted) {
          this.owned.set(record.id, mounted);
        }
      }
    }

    // 3. Enforce deterministic z-order within each anchor band via moveLayer
    this.syncAnchorBandOrder(map, mapLibreRecords);
  }

  private teardownEntry(map: MapReconcilerTarget, entry: OwnedLayerEntry): void {
    for (const layerId of entry.layerIds) {
      try {
        if (map.getLayer(layerId)) {
          map.removeLayer(layerId);
        }
      } catch {
        // Ignore already-disposed style teardown errors.
      }
    }
    try {
      if (map.getSource(entry.sourceId)) {
        map.removeSource(entry.sourceId);
      }
    } catch {
      // Ignore already-disposed style teardown errors.
    }
  }

  private mountEntry(
    map: MapReconcilerTarget,
    record: MapLayerRecord,
    anchorId: MapLayerAnchorId,
    sourceSignature: string,
  ): OwnedLayerEntry | null {
    const sourceId = sourceIdFor(record.id);
    const baseLayerId = layerPrefixFor(record.id);
    const visibility = record.visible ? "visible" : "none";
    const opacity = Math.max(0, Math.min(1, record.opacity));
    const beforeId = map.getLayer(anchorId) ? anchorId : undefined;

    if (record.renderSpec.renderKind === "raster_tiles") {
      if (!record.renderSpec.tileUrlTemplate) return null;
      const sourceDef: Record<string, unknown> = {
        type: "raster",
        tiles: [record.renderSpec.tileUrlTemplate],
        tileSize: record.renderSpec.tileSize ?? 256,
        minzoom: record.renderSpec.minZoom ?? 0,
        maxzoom: record.renderSpec.maxZoom ?? 22,
      };
      if (record.renderSpec.bounds) {
        sourceDef.bounds = record.renderSpec.bounds;
      }
      if (!map.getSource(sourceId)) {
        map.addSource(sourceId, sourceDef);
      }
      if (!map.getLayer(baseLayerId)) {
        map.addLayer(
          {
            id: baseLayerId,
            type: "raster",
            source: sourceId,
            layout: { visibility },
            paint: {
              "raster-opacity": opacity,
              "raster-fade-duration": 0,
            },
          },
          beforeId,
        );
      }
      return {
        recordId: record.id,
        renderKind: record.renderKind,
        sourceId,
        layerIds: [baseLayerId],
        anchorId,
        sourceSignature,
      };
    }

    if (record.renderSpec.renderKind === "raster_image") {
      if (!record.renderSpec.imageUrl) return null;
      const coordinates =
        record.renderSpec.coordinates ?? bboxToImageCoordinates(record.renderSpec.bounds);
      if (!map.getSource(sourceId)) {
        map.addSource(sourceId, {
          type: "image",
          url: record.renderSpec.imageUrl,
          coordinates,
        });
      }
      if (!map.getLayer(baseLayerId)) {
        map.addLayer(
          {
            id: baseLayerId,
            type: "raster",
            source: sourceId,
            layout: { visibility },
            paint: {
              "raster-opacity": opacity,
              "raster-fade-duration": 0,
            },
          },
          beforeId,
        );
      }
      return {
        recordId: record.id,
        renderKind: record.renderKind,
        sourceId,
        layerIds: [baseLayerId],
        anchorId,
        sourceSignature,
      };
    }

    if (record.renderSpec.renderKind === "vector_geojson") {
      const fillId = `${baseLayerId}-fill`;
      const lineId = `${baseLayerId}-line`;
      const pointId = `${baseLayerId}-point`;
      const fillColor = record.style.vectorFillColor ?? "#38bdf8";
      const strokeColor = record.style.vectorStrokeColor ?? "#0284c7";
      const strokeWidth = record.style.vectorStrokeWidth ?? 2;
      const fillOpacity = Math.max(0, Math.min(1, (record.style.vectorFillOpacity ?? 0.28) * opacity));
      const pointRadius = record.style.vectorPointRadius ?? 5;

      if (!map.getSource(sourceId)) {
        map.addSource(sourceId, {
          type: "geojson",
          data: record.renderSpec.data,
        });
      }
      if (!map.getLayer(fillId)) {
        map.addLayer(
          {
            id: fillId,
            type: "fill",
            source: sourceId,
            filter: ["in", ["geometry-type"], ["literal", ["Polygon", "MultiPolygon"]]],
            layout: { visibility },
            paint: {
              "fill-color": fillColor,
              "fill-opacity": fillOpacity,
            },
          },
          beforeId,
        );
      }
      if (!map.getLayer(lineId)) {
        map.addLayer(
          {
            id: lineId,
            type: "line",
            source: sourceId,
            layout: { visibility },
            paint: {
              "line-color": strokeColor,
              "line-width": strokeWidth,
              "line-opacity": opacity,
            },
          },
          beforeId,
        );
      }
      if (!map.getLayer(pointId)) {
        map.addLayer(
          {
            id: pointId,
            type: "circle",
            source: sourceId,
            filter: ["in", ["geometry-type"], ["literal", ["Point", "MultiPoint"]]],
            layout: { visibility },
            paint: {
              "circle-radius": pointRadius,
              "circle-color": fillColor,
              "circle-stroke-color": strokeColor,
              "circle-stroke-width": 1.5,
              "circle-opacity": opacity,
            },
          },
          beforeId,
        );
      }
      return {
        recordId: record.id,
        renderKind: record.renderKind,
        sourceId,
        layerIds: [fillId, lineId, pointId],
        anchorId,
        sourceSignature,
        geojsonDataRef: record.renderSpec.data,
      };
    }

    return null;
  }

  private updateExistingEntry(
    map: MapReconcilerTarget,
    entry: OwnedLayerEntry,
    record: MapLayerRecord,
  ): void {
    const visibility = record.visible ? "visible" : "none";
    const opacity = Math.max(0, Math.min(1, record.opacity));

    if (record.renderSpec.renderKind === "raster_tiles" || record.renderSpec.renderKind === "raster_image") {
      const layerId = entry.layerIds[0];
      map.setLayoutProperty(layerId, "visibility", visibility);
      map.setPaintProperty(layerId, "raster-opacity", opacity);
      return;
    }

    if (record.renderSpec.renderKind === "vector_geojson") {
      if (entry.geojsonDataRef !== record.renderSpec.data) {
        const src = map.getSource(entry.sourceId) as { setData?: (d: unknown) => void } | undefined;
        src?.setData?.(record.renderSpec.data);
        entry.geojsonDataRef = record.renderSpec.data;
      }
      const [fillId, lineId, pointId] = entry.layerIds;
      const fillOpacity = Math.max(0, Math.min(1, (record.style.vectorFillOpacity ?? 0.28) * opacity));
      map.setLayoutProperty(fillId, "visibility", visibility);
      map.setPaintProperty(fillId, "fill-opacity", fillOpacity);
      map.setLayoutProperty(lineId, "visibility", visibility);
      map.setPaintProperty(lineId, "line-opacity", opacity);
      map.setLayoutProperty(pointId, "visibility", visibility);
      map.setPaintProperty(pointId, "circle-opacity", opacity);
    }
  }

  /**
   * Re-applies exact bottom-to-top stacking order within each anchor band by
   * calling `map.moveLayer(layerId, anchorId)` in ascending z-order.
   */
  private syncAnchorBandOrder(map: MapReconcilerTarget, recordsBottomUp: MapLayerRecord[]): void {
    const byAnchor = new Map<MapLayerAnchorId, OwnedLayerEntry[]>();
    for (const record of recordsBottomUp) {
      const entry = this.owned.get(record.id);
      if (!entry) continue;
      const list = byAnchor.get(entry.anchorId) ?? [];
      list.push(entry);
      byAnchor.set(entry.anchorId, list);
    }

    for (const [anchorId, entries] of byAnchor.entries()) {
      if (!map.getLayer(anchorId)) continue;
      // Moving each layer right before `anchorId` in bottom-to-top order
      // places entries[0] lowest and entries[n-1] highest right below `anchorId`.
      for (const entry of entries) {
        for (const layerId of entry.layerIds) {
          if (map.getLayer(layerId)) {
            map.moveLayer(layerId, anchorId);
          }
        }
      }
    }
  }
}
