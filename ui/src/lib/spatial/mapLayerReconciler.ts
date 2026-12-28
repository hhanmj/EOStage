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
  ANCHOR_RASTER_BOTTOM,
  ANCHOR_RASTER_TOP,
  ANCHOR_VECTOR_TOP,
  ensureMapLayerAnchors,
  resolveBeforeAnchorId,
  type MapLayerAnchorId,
} from "./mapLayerAnchors.ts";
import { DeckOverlayBridge, type DeckOverlaySink } from "./deckOverlayBridge.ts";
import { rasterSourceId, unwrapDatelineGeometry, type GlobeRasterOverlay } from "./globeLayers.ts";
import { VECTOR_FEATURE_INDEX_PROP } from "./vectorHitResolver.ts";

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

export interface MultiplyCompositeResult {
  url?: string;
  image?: unknown;
}

export type MultiplyImageCompositor = (params: {
  foregroundUrl: string;
  hillshadeUrl: string;
}) => Promise<MultiplyCompositeResult | null>;

interface OwnedLayerEntry {
  recordId: string;
  renderKind: MapLayerRenderKind;
  sourceId: string;
  layerIds: string[];
  anchorId: MapLayerAnchorId;
  sourceSignature: string;
  geojsonDataRef?: Record<string, unknown>;
  blendKey?: string;
}

/**
 * Pixel-level Multiply compositing for foreground RGBA over hillshade RGBA:
 * `out_rgb = Math.round((fg_rgb * hillshade_gray) / 255)`, preserving foreground alpha.
 */
export function multiplyPixelBuffers(
  fgRgba: Uint8ClampedArray,
  hillshadeRgba: Uint8ClampedArray,
): Uint8ClampedArray {
  const len = Math.min(fgRgba.length, hillshadeRgba.length);
  const out = new Uint8ClampedArray(len);
  for (let i = 0; i + 3 < len; i += 4) {
    const fgAlpha = fgRgba[i + 3]!;
    if (fgAlpha === 0) {
      out[i] = 0;
      out[i + 1] = 0;
      out[i + 2] = 0;
      out[i + 3] = 0;
      continue;
    }
    const hr = hillshadeRgba[i]!;
    const hg = hillshadeRgba[i + 1]!;
    const hb = hillshadeRgba[i + 2]!;
    const gray = hr === hg && hg === hb ? hr : Math.round(0.299 * hr + 0.587 * hg + 0.114 * hb);
    out[i] = Math.round((fgRgba[i]! * gray) / 255);
    out[i + 1] = Math.round((fgRgba[i + 1]! * gray) / 255);
    out[i + 2] = Math.round((fgRgba[i + 2]! * gray) / 255);
    out[i + 3] = fgAlpha;
  }
  return out;
}

function loadBrowserImage(url: string): Promise<unknown> {
  return new Promise((resolve, reject) => {
    if (typeof Image === "undefined") {
      resolve(null);
      return;
    }
    const img = new Image();
    img.crossOrigin = "anonymous";
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error(`Failed to load image: ${url}`));
    img.src = url;
  });
}

const SOURCE_PREFIX = "eostage-reg-src-";
const LAYER_PREFIX = "eostage-reg-lyr-";

/**
 * Deterministic 64-bit FNV-1a hash over full UTF-8 bytes of `raw`.
 * Guarantees injective encoding for CJK/Unicode/punctuated IDs.
 */
function fnv1a64Hex(raw: string): string {
  let hash = 0xcbf29ce484222325n;
  const prime = 0x100000001b3n;
  const mask = 0xffffffffffffffffn;
  const bytes = new TextEncoder().encode(raw);
  for (let i = 0; i < bytes.length; i += 1) {
    hash ^= BigInt(bytes[i]);
    hash = (hash * prime) & mask;
  }
  return hash.toString(16).padStart(16, "0");
}

/**
 * Injective deterministic MapLibre-safe identifier encoding:
 * readable ASCII slug prefix + 64-bit FNV-1a hex digest of the exact raw `id`.
 */
export function encodeReconcilerId(id: string): string {
  const slug = id.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 32) || "layer";
  return `${slug}-${fnv1a64Hex(id)}`;
}

export function makeReconcilerSourceId(recordId: string): string {
  return `${SOURCE_PREFIX}${encodeReconcilerId(recordId)}`;
}

export function makeReconcilerBaseLayerId(recordId: string): string {
  return `${LAYER_PREFIX}${encodeReconcilerId(recordId)}`;
}

/**
 * Computes a single unified bottom-to-top MapLibre layer ID order across both
 * legacy raster overlays (`layers.images`) and registry-managed rasters
 * (`raster_tiles` / `raster_image`) so both share the `ANCHOR_RASTER_TOP` band
 * without either pass blindly overriding the other.
 *
 * - Legacy images without a store `zIndex` (e.g., untracked fallback
 *   `catalog-preview` quicklooks) stack beneath store/registry rasters while
 *   preserving their original array order.
 * - Layers with a numeric `zIndex` (from `mapLayerStore`'s monotonic
 *   `renderRank`) interleave strictly ascending so moving a local GeoTIFF or
 *   quicklook up/down in the Layer Manager immediately re-stacks them.
 */
export function computeOrderedRasterLayerIds(
  legacyImages: readonly Pick<GlobeRasterOverlay, "id" | "tileUrlTemplate" | "url" | "zIndex">[],
  registryLayers?: readonly Pick<MapLayerRecord, "id" | "renderKind" | "zIndex">[],
): string[] {
  const entries: Array<{
    layerId: string;
    hasStoreZ: boolean;
    zIndex: number;
    tieBreak: number;
  }> = [];

  for (let i = 0; i < legacyImages.length; i += 1) {
    const image = legacyImages[i]!;
    const hasStoreZ = typeof image.zIndex === "number" && Number.isFinite(image.zIndex);
    entries.push({
      layerId: rasterSourceId(image),
      hasStoreZ,
      zIndex: hasStoreZ ? image.zIndex! : -1,
      tieBreak: i,
    });
  }

  if (registryLayers) {
    const offset = legacyImages.length;
    for (let i = 0; i < registryLayers.length; i += 1) {
      const record = registryLayers[i]!;
      if (
        record.renderKind !== "raster_tiles" &&
        record.renderKind !== "raster_image"
      ) {
        continue;
      }
      const hasStoreZ = typeof record.zIndex === "number" && Number.isFinite(record.zIndex);
      entries.push({
        layerId: makeReconcilerBaseLayerId(record.id),
        hasStoreZ: true,
        zIndex: hasStoreZ ? record.zIndex : i,
        tieBreak: offset + i,
      });
    }
  }

  entries.sort((a, b) => {
    if (a.hasStoreZ !== b.hasStoreZ) return a.hasStoreZ ? 1 : -1;
    if (a.zIndex !== b.zIndex) return a.zIndex - b.zIndex;
    return a.tieBreak - b.tieBreak;
  });

  return entries.map((entry) => entry.layerId);
}

function withFeatureIndex(feature: any, idx: number): any {
  const baseProps =
    feature?.properties && typeof feature.properties === "object" && !Array.isArray(feature.properties)
      ? feature.properties
      : {};
  return {
    ...feature,
    properties: {
      ...baseProps,
      [VECTOR_FEATURE_INDEX_PROP]: idx,
    },
  };
}

function normalizeVectorGeoJson(raw: unknown): Record<string, unknown> {
  if (!raw || typeof raw !== "object") {
    return { type: "FeatureCollection", features: [] };
  }
  const obj = raw as Record<string, unknown>;
  if (obj.type === "FeatureCollection" && Array.isArray(obj.features)) {
    return {
      ...obj,
      type: "FeatureCollection",
      features: obj.features.map((f: any, idx: number) =>
        f?.geometry ? withFeatureIndex({ ...f, geometry: unwrapDatelineGeometry(f.geometry) }, idx) : f,
      ),
    };
  }
  if (obj.type === "Feature" && obj.geometry) {
    return {
      type: "FeatureCollection",
      features: [withFeatureIndex({ ...obj, geometry: unwrapDatelineGeometry(obj.geometry as any) }, 0)],
    };
  }
  if (typeof obj.type === "string" && ("coordinates" in obj || "geometries" in obj)) {
    return {
      type: "FeatureCollection",
      features: [
        {
          type: "Feature",
          properties: { [VECTOR_FEATURE_INDEX_PROP]: 0 },
          geometry: unwrapDatelineGeometry(obj as any),
        },
      ],
    };
  }
  return { type: "FeatureCollection", features: [] };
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
    case "hillshade_mdow":
      return `mdow:${spec.imageUrl}|${(spec.coordinates ?? bboxToImageCoordinates(spec.bounds)).flat().join(",")}`;
  }
}

function resolveAnchorForRecord(record: MapLayerRecord): MapLayerAnchorId {
  // MDOW terrain hillshade basemap anchors at the very bottom of the raster
  // band so deformation rasters composite above it.
  if (
    record.renderKind === "raster_tiles" ||
    record.renderKind === "raster_image" ||
    record.renderKind === "hillshade_mdow"
  ) {
    return record.renderKind === "hillshade_mdow"
      ? ANCHOR_RASTER_BOTTOM
      : ANCHOR_RASTER_TOP;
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
  private imageLoader: ((url: string) => Promise<unknown>) | null;
  private multiplyCompositor: MultiplyImageCompositor | null;
  private styleEpoch = 0;
  private nextImageToken = 0;
  private imageLoadTokens = new Map<string, number>();

  constructor(options?: {
    deckSink?: DeckOverlaySink | null;
    loadImage?: ((url: string) => Promise<unknown>) | null;
    compositeMultiplyImage?: MultiplyImageCompositor | null;
  }) {
    this.deckBridge = new DeckOverlayBridge(options?.deckSink ?? null);
    this.imageLoader = options?.loadImage ?? null;
    this.multiplyCompositor = options?.compositeMultiplyImage ?? null;
  }

  setDeckSink(sink: DeckOverlaySink | null): void {
    this.deckBridge.setSink(sink);
  }

  setImageLoader(loader: ((url: string) => Promise<unknown>) | null): void {
    this.imageLoader = loader;
  }

  setMultiplyCompositor(compositor: MultiplyImageCompositor | null): void {
    this.multiplyCompositor = compositor;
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
    this.styleEpoch += 1;
    this.imageLoadTokens.clear();
    this.owned.clear();
    this.deckBridge.reset();
  }

  /**
   * Removes all owned MapLibre layers & sources from `map` and resets tracking.
   */
  dispose(map: MapReconcilerTarget | null | undefined): void {
    this.styleEpoch += 1;
    this.imageLoadTokens.clear();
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

    // Find the topmost visible MDOW hillshade layer for pixel-level Multiply compositing.
    let activeHillshadeUrl: string | null = null;
    for (let i = mapLibreRecords.length - 1; i >= 0; i -= 1) {
      const rec = mapLibreRecords[i]!;
      if (
        rec.renderSpec.renderKind === "hillshade_mdow" &&
        rec.visible &&
        Boolean(rec.renderSpec.imageUrl)
      ) {
        activeHillshadeUrl = rec.renderSpec.imageUrl;
        break;
      }
    }

    // When at least one visible foreground raster_image uses Multiply compositing,
    // MDOW relief is baked directly into valid foreground pixels (fgAlpha > 0).
    // Suppress the raw north-up hillshade_mdow backdrop opacity to 0 so it never
    // paints a gray rectangular frame in the transparent corners around inclined swaths.
    const suppressHillshadeBackdrop =
      activeHillshadeUrl !== null &&
      mapLibreRecords.some(
        (rec) =>
          rec.renderSpec.renderKind === "raster_image" &&
          rec.visible &&
          rec.style.blendMode === "multiply",
      );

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
        this.updateExistingEntry(
          map,
          existing,
          record,
          activeHillshadeUrl,
          suppressHillshadeBackdrop,
        );
      } else {
        if (existing) {
          this.teardownEntry(map, existing);
          this.owned.delete(record.id);
        }
        const mounted = this.mountEntry(
          map,
          record,
          nextAnchor,
          nextSig,
          activeHillshadeUrl,
          suppressHillshadeBackdrop,
        );
        if (mounted) {
          this.owned.set(record.id, mounted);
        }
      }
    }

    // 3. Enforce deterministic z-order within each anchor band via moveLayer
    this.syncAnchorBandOrder(map, mapLibreRecords);
  }

  private teardownEntry(map: MapReconcilerTarget, entry: OwnedLayerEntry): void {
    this.imageLoadTokens.delete(entry.recordId);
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
    activeHillshadeUrl: string | null,
    suppressHillshadeBackdrop: boolean,
  ): OwnedLayerEntry | null {
    const sourceId = makeReconcilerSourceId(record.id);
    const baseLayerId = makeReconcilerBaseLayerId(record.id);
    const visibility = record.visible ? "visible" : "none";
    const opacity = Math.max(0, Math.min(1, record.opacity));
    const effectiveRasterOpacity =
      record.renderSpec.renderKind === "hillshade_mdow" && suppressHillshadeBackdrop
        ? 0
        : opacity;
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

    if (
      record.renderSpec.renderKind === "raster_image" ||
      record.renderSpec.renderKind === "hillshade_mdow"
    ) {
      if (!record.renderSpec.imageUrl) return null;
      const imageUrl = record.renderSpec.imageUrl;
      const coordinates =
        record.renderSpec.coordinates ?? bboxToImageCoordinates(record.renderSpec.bounds);
      const shouldMultiply =
        record.renderSpec.renderKind === "raster_image" &&
        record.style.blendMode === "multiply" &&
        activeHillshadeUrl !== null;
      const blendKey = shouldMultiply ? `multiply:${activeHillshadeUrl}` : "normal";
      if (!map.getSource(sourceId)) {
        if (this.imageLoader) {
          map.addSource(sourceId, {
            type: "image",
            coordinates,
          });
          if (!shouldMultiply) {
            const epoch = this.styleEpoch;
            this.nextImageToken += 1;
            const token = this.nextImageToken;
            this.imageLoadTokens.set(record.id, token);
            void this.imageLoader(imageUrl)
              .then((loaded) => {
                if (epoch !== this.styleEpoch || this.imageLoadTokens.get(record.id) !== token) {
                  return;
                }
                const liveSource = map.getSource(sourceId) as
                  | { updateImage?: (update: { image: unknown; coordinates?: unknown }) => void }
                  | undefined;
                liveSource?.updateImage?.({ image: loaded, coordinates });
              })
              .catch(() => {
                // Ignore failed image decodes; layer remains safely non-fatal.
              });
          }
        } else {
          map.addSource(sourceId, {
            type: "image",
            url: imageUrl,
            coordinates,
          });
        }
      }
      if (!map.getLayer(baseLayerId)) {
        map.addLayer(
          {
            id: baseLayerId,
            type: "raster",
            source: sourceId,
            layout: { visibility },
            paint: {
              "raster-opacity": effectiveRasterOpacity,
              "raster-fade-duration": 0,
            },
          },
          beforeId,
        );
      }
      const entry: OwnedLayerEntry = {
        recordId: record.id,
        renderKind: record.renderKind,
        sourceId,
        layerIds: [baseLayerId],
        anchorId,
        sourceSignature,
        blendKey,
      };
      if (shouldMultiply && activeHillshadeUrl) {
        this.applyMultiplyComposite(map, entry, record, coordinates, activeHillshadeUrl);
      }
      return entry;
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
          data: normalizeVectorGeoJson(record.renderSpec.data),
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
              "circle-stroke-opacity": opacity,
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
    activeHillshadeUrl: string | null,
    suppressHillshadeBackdrop: boolean,
  ): void {
    const visibility = record.visible ? "visible" : "none";
    const opacity = Math.max(0, Math.min(1, record.opacity));
    const effectiveRasterOpacity =
      record.renderSpec.renderKind === "hillshade_mdow" && suppressHillshadeBackdrop
        ? 0
        : opacity;

    if (
      record.renderSpec.renderKind === "raster_tiles" ||
      record.renderSpec.renderKind === "raster_image" ||
      record.renderSpec.renderKind === "hillshade_mdow"
    ) {
      const layerId = entry.layerIds[0];
      map.setLayoutProperty(layerId, "visibility", visibility);
      map.setPaintProperty(layerId, "raster-opacity", effectiveRasterOpacity);
      if (record.renderSpec.renderKind === "raster_image") {
        const shouldMultiply =
          record.style.blendMode === "multiply" && activeHillshadeUrl !== null;
        const nextBlendKey = shouldMultiply ? `multiply:${activeHillshadeUrl}` : "normal";
        if ((entry.blendKey ?? "normal") !== nextBlendKey) {
          entry.blendKey = nextBlendKey;
          const coordinates =
            record.renderSpec.coordinates ?? bboxToImageCoordinates(record.renderSpec.bounds);
          if (shouldMultiply && activeHillshadeUrl) {
            this.applyMultiplyComposite(map, entry, record, coordinates, activeHillshadeUrl);
          } else {
            this.restoreOriginalRasterImage(map, entry, record, coordinates);
          }
        }
      }
      return;
    }

    if (record.renderSpec.renderKind === "vector_geojson") {
      if (entry.geojsonDataRef !== record.renderSpec.data) {
        const src = map.getSource(entry.sourceId) as { setData?: (d: unknown) => void } | undefined;
        src?.setData?.(normalizeVectorGeoJson(record.renderSpec.data));
        entry.geojsonDataRef = record.renderSpec.data;
      }
      const [fillId, lineId, pointId] = entry.layerIds;
      const fillColor = record.style.vectorFillColor ?? "#38bdf8";
      const strokeColor = record.style.vectorStrokeColor ?? "#0284c7";
      const strokeWidth = record.style.vectorStrokeWidth ?? 2;
      const fillOpacity = Math.max(0, Math.min(1, (record.style.vectorFillOpacity ?? 0.28) * opacity));
      const pointRadius = record.style.vectorPointRadius ?? 5;
      map.setLayoutProperty(fillId, "visibility", visibility);
      map.setPaintProperty(fillId, "fill-color", fillColor);
      map.setPaintProperty(fillId, "fill-opacity", fillOpacity);
      map.setLayoutProperty(lineId, "visibility", visibility);
      map.setPaintProperty(lineId, "line-color", strokeColor);
      map.setPaintProperty(lineId, "line-width", strokeWidth);
      map.setPaintProperty(lineId, "line-opacity", opacity);
      map.setLayoutProperty(pointId, "visibility", visibility);
      map.setPaintProperty(pointId, "circle-radius", pointRadius);
      map.setPaintProperty(pointId, "circle-color", fillColor);
      map.setPaintProperty(pointId, "circle-stroke-color", strokeColor);
      map.setPaintProperty(pointId, "circle-opacity", opacity);
      map.setPaintProperty(pointId, "circle-stroke-opacity", opacity);
    }
  }

  private applyImageSourceUpdate(
    map: MapReconcilerTarget,
    entry: OwnedLayerEntry,
    record: MapLayerRecord,
    coordinates: [[number, number], [number, number], [number, number], [number, number]],
    update: MultiplyCompositeResult,
  ): void {
    const liveSource = map.getSource(entry.sourceId) as
      | { updateImage?: (opts: { url?: string; image?: unknown; coordinates?: unknown }) => void }
      | undefined;
    if (liveSource?.updateImage) {
      if (update.image !== undefined) {
        liveSource.updateImage({
          image: update.image,
          coordinates,
        });
        return;
      }
      if (update.url !== undefined) {
        liveSource.updateImage({
          url: update.url,
          coordinates,
        });
      }
      return;
    }
    if (update.url === undefined) return;
    const baseLayerId = entry.layerIds[0];
    const visibility = record.visible ? "visible" : "none";
    const opacity = Math.max(0, Math.min(1, record.opacity));
    const beforeId = map.getLayer(entry.anchorId) ? entry.anchorId : undefined;
    try {
      if (baseLayerId && map.getLayer(baseLayerId)) {
        map.removeLayer(baseLayerId);
      }
      if (map.getSource(entry.sourceId)) {
        map.removeSource(entry.sourceId);
      }
      map.addSource(entry.sourceId, {
        type: "image",
        url: update.url,
        coordinates,
      });
      if (baseLayerId) {
        map.addLayer(
          {
            id: baseLayerId,
            type: "raster",
            source: entry.sourceId,
            layout: { visibility },
            paint: {
              "raster-opacity": opacity,
              "raster-fade-duration": 0,
            },
          },
          beforeId,
        );
      }
    } catch {
      // Ignore style teardown race errors.
    }
  }

  private restoreOriginalRasterImage(
    map: MapReconcilerTarget,
    entry: OwnedLayerEntry,
    record: MapLayerRecord,
    coordinates: [[number, number], [number, number], [number, number], [number, number]],
  ): void {
    if (record.renderSpec.renderKind !== "raster_image") return;
    const imageUrl = record.renderSpec.imageUrl;
    const epoch = this.styleEpoch;
    this.nextImageToken += 1;
    const token = this.nextImageToken;
    this.imageLoadTokens.set(record.id, token);
    if (this.imageLoader) {
      void this.imageLoader(imageUrl)
        .then((loaded) => {
          if (
            epoch !== this.styleEpoch ||
            this.imageLoadTokens.get(record.id) !== token ||
            !this.owned.has(record.id)
          ) {
            return;
          }
          this.applyImageSourceUpdate(map, entry, record, coordinates, { image: loaded });
        })
        .catch(() => {
          // Ignore failed restore decode.
        });
      return;
    }
    this.applyImageSourceUpdate(map, entry, record, coordinates, { url: imageUrl });
  }

  private applyMultiplyComposite(
    map: MapReconcilerTarget,
    entry: OwnedLayerEntry,
    record: MapLayerRecord,
    coordinates: [[number, number], [number, number], [number, number], [number, number]],
    hillshadeUrl: string,
  ): void {
    if (record.renderSpec.renderKind !== "raster_image") return;
    const foregroundUrl = record.renderSpec.imageUrl;
    const epoch = this.styleEpoch;
    this.nextImageToken += 1;
    const token = this.nextImageToken;
    this.imageLoadTokens.set(record.id, token);
    const compositor =
      this.multiplyCompositor ?? ((params) => this.defaultCompositeMultiplyImage(params));
    void compositor({ foregroundUrl, hillshadeUrl })
      .then((result) => {
        if (
          epoch !== this.styleEpoch ||
          this.imageLoadTokens.get(record.id) !== token ||
          !this.owned.has(record.id)
        ) {
          return;
        }
        if (!result) {
          if (this.imageLoader) {
            this.restoreOriginalRasterImage(map, entry, record, coordinates);
          }
          return;
        }
        if (result.image !== undefined) {
          this.applyImageSourceUpdate(map, entry, record, coordinates, { image: result.image });
          return;
        }
        if (result.url !== undefined && this.imageLoader && /^data:/i.test(result.url)) {
          void this.imageLoader(result.url)
            .then((loaded) => {
              if (
                epoch !== this.styleEpoch ||
                this.imageLoadTokens.get(record.id) !== token ||
                !this.owned.has(record.id)
              ) {
                return;
              }
              this.applyImageSourceUpdate(map, entry, record, coordinates, { image: loaded });
            })
            .catch(() => {
              if (
                epoch === this.styleEpoch &&
                this.imageLoadTokens.get(record.id) === token &&
                this.owned.has(record.id)
              ) {
                this.restoreOriginalRasterImage(map, entry, record, coordinates);
              }
            });
          return;
        }
        this.applyImageSourceUpdate(map, entry, record, coordinates, result);
      })
      .catch(() => {
        // Safe fallback: restore original raster when imageLoader is active.
        if (
          this.imageLoader &&
          epoch === this.styleEpoch &&
          this.imageLoadTokens.get(record.id) === token &&
          this.owned.has(record.id)
        ) {
          this.restoreOriginalRasterImage(map, entry, record, coordinates);
        }
      });
  }

  private async defaultCompositeMultiplyImage(params: {
    foregroundUrl: string;
    hillshadeUrl: string;
  }): Promise<MultiplyCompositeResult | null> {
    try {
      const load = this.imageLoader ?? loadBrowserImage;
      const [fgImg, hsImg] = await Promise.all([
        load(params.foregroundUrl),
        load(params.hillshadeUrl),
      ]);
      if (!fgImg || !hsImg) return null;
      const fg = fgImg as { naturalWidth?: number; naturalHeight?: number; width?: number; height?: number };
      const width = fg.naturalWidth || fg.width || 0;
      const height = fg.naturalHeight || fg.height || 0;
      if (width <= 0 || height <= 0) return null;

      let canvas: any = null;
      let isHtmlCanvas = false;
      if (typeof document !== "undefined" && typeof document.createElement === "function") {
        canvas = document.createElement("canvas");
        canvas.width = width;
        canvas.height = height;
        isHtmlCanvas = true;
      } else if (typeof OffscreenCanvas !== "undefined") {
        canvas = new OffscreenCanvas(width, height);
      } else {
        return null;
      }

      const ctx = typeof canvas.getContext === "function" ? canvas.getContext("2d") : null;
      if (!ctx || typeof ctx.getImageData !== "function" || typeof ctx.putImageData !== "function") {
        return null;
      }

      ctx.clearRect(0, 0, width, height);
      ctx.drawImage(fgImg, 0, 0, width, height);
      const fgData = ctx.getImageData(0, 0, width, height);

      ctx.clearRect(0, 0, width, height);
      ctx.drawImage(hsImg, 0, 0, width, height);
      const hsData = ctx.getImageData(0, 0, width, height);

      const blended = multiplyPixelBuffers(fgData.data, hsData.data);
      const outImageData =
        typeof ctx.createImageData === "function"
          ? ctx.createImageData(width, height)
          : { data: blended, width, height };
      if (outImageData.data && outImageData.data !== blended) {
        outImageData.data.set(blended);
      }
      ctx.putImageData(outImageData, 0, 0);

      if (isHtmlCanvas) {
        return { image: canvas };
      }
      if (typeof canvas.transferToImageBitmap === "function") {
        return { image: canvas.transferToImageBitmap() };
      }
      return { image: canvas };
    } catch {
      return null;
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
