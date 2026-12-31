/**
 * Unified MapLibre Renderer Adapter (2D & 3D) for EOStage v0.2.0.
 *
 * Single deterministic reconciler consuming `UnifiedWorkspaceSnapshot` and
 * `buildRenderPlanBottomUp()` from `ui/src/lib/mapLayers/`. Handles all 8
 * `LayerOrigin` and all 8 `LayerRenderKind` types on a single 9-anchor
 * MapLibre GL JS stack across `mercator` (2D) and `globe` (3D) projections:
 * - Hollow AOI dual-casing (`fill-opacity: 0` invariant, always crisp above
 *   rasters, place labels, catalog footprints, vectors, and deck overlays).
 * - MDOW hillshade anchored at `eostage-anchor-raster-bottom` with pixel-level
 *   Multiply compositing for analytical `cog_image` rasters.
 * - Crameri colormap metadata tracking without flickering tile sources.
 * - Active swipe-clip routing onto `eostage-anchor-swipe-clip`.
 * - Full `style.load` & 2D <-> 3D projection re-hydration (`forceFullSync`).
 * - Idempotent diffing & clean teardown on layer removal / workspace switch.
 */

import type { Geometry } from "geojson";
import type { Bbox } from "../bridge.ts";
import { getCrameriPresetMeta, type CrameriPresetMeta } from "../crameriColormaps.ts";
import {
  type AoiOutlinePayload,
  type BboxTuple,
  type CogImagePayload,
  type GeoJsonVectorPayload,
  type HillshadeMdowPayload,
  type LayerRenderKind,
  type PmTilesVectorPayload,
  type SwipeState,
  type TerrainDemPayload,
  type UnifiedMapLayer,
  type UnifiedWorkspaceSnapshot,
  type XyzTilePayload,
} from "../mapLayers/unifiedTypes.ts";
import {
  buildRenderPlanBottomUp,
  isLayerEffectivelyVisible,
  type RenderPlanEntry,
} from "../mapLayers/unifiedZOrder.ts";
import { prepareAoiGeometryForProjection } from "./aoiDrawController.ts";
import { AOI_BOUNDARY_SSOT } from "./aoiStyle.ts";
import { DeckOverlayBridge, type DeckOverlaySink } from "./deckOverlayBridge.ts";
import { unwrapDatelineGeometry } from "./globeLayers.ts";
import type { MapLibreProjectionType } from "./globeProtocol.ts";
import {
  ANCHOR_AOI_TOP,
  ANCHOR_CATALOG_FOOTPRINTS,
  ANCHOR_ORDER_BOTTOM_UP,
  ANCHOR_SWIPE_CLIP,
  ensureMapLayerAnchors,
  type MapLayerAnchorId,
} from "./mapLayerAnchors.ts";
import {
  encodeReconcilerId,
  type MultiplyCompositeResult,
} from "./mapLayerReconciler.ts";
import type { SwipeRasterSpec } from "./maplibreSwipeLayers.ts";
import { VECTOR_FEATURE_INDEX_PROP } from "./vectorHitResolver.ts";

export const UNIFIED_SOURCE_PREFIX = "eostage-uni-src-" as const;
export const UNIFIED_LAYER_PREFIX = "eostage-uni-lyr-" as const;
export const MAX_MERCATOR_LAT = 85.051129 as const;

/** Frozen scientific preview palette shared with `InsarMapPreview.tsx`. */
export const INSAR_PREVIEW_PALETTE = Object.freeze({
  ascending: "#2563eb",
  descending: "#d97706",
  defaultOrbit: "#0ea5e9",
  pinnedStroke: "#ffffff",
} as const);

const DEFAULT_VECTOR_FILL_COLOR = "#38bdf8";
const DEFAULT_VECTOR_STROKE_COLOR = "#0284c7";
const DEFAULT_VECTOR_STROKE_WIDTH = 2;
const DEFAULT_VECTOR_FILL_OPACITY = 0.28;
const DEFAULT_VECTOR_POINT_RADIUS = 5;
const DEFAULT_FOOTPRINT_STROKE_COLOR = "#0ea5e9";
const DEFAULT_FOOTPRINT_HOVER_COLOR = "#fde047";
const DEFAULT_FOOTPRINT_SELECTED_COLOR = "#38bdf8";
const DEFAULT_FOOTPRINT_STROKE_WIDTH = 1.8;
const DEFAULT_TERRAIN_EXAGGERATION = 1.2;

export interface ActiveHillshadeCandidate {
  imageUrl: string;
  bounds: BboxTuple;
}

export interface UnifiedMultiplyParams {
  foregroundUrl: string;
  hillshadeUrl: string;
  foregroundBounds?: BboxTuple | null;
  hillshadeBounds?: BboxTuple | null;
}

export type UnifiedMultiplyImageCompositor = (
  params: UnifiedMultiplyParams,
) => Promise<MultiplyCompositeResult | null>;

export interface GeoOverlapRects {
  intersection: BboxTuple;
  fgRect: { x: number; y: number; width: number; height: number };
  hsRect: { x: number; y: number; width: number; height: number };
}

/**
 * Returns the geographic intersection `[west, south, east, north]` of two
 * WGS84 bounding boxes, or `null` when invalid or non-overlapping.
 */
export function boundsOverlap(
  a: BboxTuple | null | undefined,
  b: BboxTuple | null | undefined,
): BboxTuple | null {
  if (!isValidBboxTuple(a) || !isValidBboxTuple(b)) return null;
  const west = Math.max(a[0], b[0]);
  const south = Math.max(a[1], b[1]);
  const east = Math.min(a[2], b[2]);
  const north = Math.min(a[3], b[3]);
  if (!(west < east && south < north)) return null;
  return [west, south, east, north];
}

/**
 * Maps the geographic intersection of a foreground raster and a hillshade
 * image into destination `(dx, dy, dw, dh)` and source `(sx, sy, sw, sh)`
 * pixel rectangles. Returns `null` if extents do not overlap.
 */
export function computeGeoOverlapPixelRects(params: {
  foregroundBounds: BboxTuple;
  foregroundWidth: number;
  foregroundHeight: number;
  hillshadeBounds: BboxTuple;
  hillshadeWidth: number;
  hillshadeHeight: number;
}): GeoOverlapRects | null {
  const {
    foregroundBounds,
    foregroundWidth,
    foregroundHeight,
    hillshadeBounds,
    hillshadeWidth,
    hillshadeHeight,
  } = params;
  if (
    foregroundWidth <= 0 ||
    foregroundHeight <= 0 ||
    hillshadeWidth <= 0 ||
    hillshadeHeight <= 0
  ) {
    return null;
  }
  const intersection = boundsOverlap(foregroundBounds, hillshadeBounds);
  if (!intersection) return null;
  const [ixW, ixS, ixE, ixN] = intersection;

  const fgSpanLon = foregroundBounds[2] - foregroundBounds[0];
  const fgSpanLat = foregroundBounds[3] - foregroundBounds[1];
  const dx0 = Math.max(0, Math.min(foregroundWidth, Math.round(((ixW - foregroundBounds[0]) / fgSpanLon) * foregroundWidth)));
  const dx1 = Math.max(0, Math.min(foregroundWidth, Math.round(((ixE - foregroundBounds[0]) / fgSpanLon) * foregroundWidth)));
  const dy0 = Math.max(0, Math.min(foregroundHeight, Math.round(((foregroundBounds[3] - ixN) / fgSpanLat) * foregroundHeight)));
  const dy1 = Math.max(0, Math.min(foregroundHeight, Math.round(((foregroundBounds[3] - ixS) / fgSpanLat) * foregroundHeight)));

  const hsSpanLon = hillshadeBounds[2] - hillshadeBounds[0];
  const hsSpanLat = hillshadeBounds[3] - hillshadeBounds[1];
  const sx0 = Math.max(0, Math.min(hillshadeWidth, Math.round(((ixW - hillshadeBounds[0]) / hsSpanLon) * hillshadeWidth)));
  const sx1 = Math.max(0, Math.min(hillshadeWidth, Math.round(((ixE - hillshadeBounds[0]) / hsSpanLon) * hillshadeWidth)));
  const sy0 = Math.max(0, Math.min(hillshadeHeight, Math.round(((hillshadeBounds[3] - ixN) / hsSpanLat) * hillshadeHeight)));
  const sy1 = Math.max(0, Math.min(hillshadeHeight, Math.round(((hillshadeBounds[3] - ixS) / hsSpanLat) * hillshadeHeight)));

  const fgW = dx1 - dx0;
  const fgH = dy1 - dy0;
  const hsW = sx1 - sx0;
  const hsH = sy1 - sy0;
  if (fgW <= 0 || fgH <= 0 || hsW <= 0 || hsH <= 0) return null;

  return {
    intersection,
    fgRect: { x: dx0, y: dy0, width: fgW, height: fgH },
    hsRect: { x: sx0, y: sy0, width: hsW, height: hsH },
  };
}

/**
 * Multiplies a foreground RGBA buffer by a geographically aligned hillshade
 * RGBA buffer. Only pixels falling inside the geographic intersection are
 * multiplied; non-overlapping foreground pixels are preserved unmodified.
 */
export function multiplyAlignedPixelBuffers(params: {
  fgRgba: Uint8ClampedArray;
  fgWidth: number;
  fgHeight: number;
  fgBounds: BboxTuple;
  hsRgba: Uint8ClampedArray;
  hsWidth: number;
  hsHeight: number;
  hsBounds: BboxTuple;
}): { data: Uint8ClampedArray; applied: boolean; overlap: GeoOverlapRects | null } {
  const { fgRgba, fgWidth, fgHeight, fgBounds, hsRgba, hsWidth, hsHeight, hsBounds } = params;
  const out = new Uint8ClampedArray(fgRgba);
  const overlap = computeGeoOverlapPixelRects({
    foregroundBounds: fgBounds,
    foregroundWidth: fgWidth,
    foregroundHeight: fgHeight,
    hillshadeBounds: hsBounds,
    hillshadeWidth: hsWidth,
    hillshadeHeight: hsHeight,
  });
  if (!overlap) {
    return { data: out, applied: false, overlap: null };
  }

  const fgSpanLon = fgBounds[2] - fgBounds[0];
  const fgSpanLat = fgBounds[3] - fgBounds[1];
  const hsSpanLon = hsBounds[2] - hsBounds[0];
  const hsSpanLat = hsBounds[3] - hsBounds[1];
  const { x: dx0, y: dy0, width: dw, height: dh } = overlap.fgRect;

  for (let dy = dy0; dy < dy0 + dh; dy += 1) {
    const lat = fgBounds[3] - ((dy + 0.5) / fgHeight) * fgSpanLat;
    if (lat < hsBounds[1] || lat > hsBounds[3]) continue;
    const rawSy = Math.floor(((hsBounds[3] - lat) / hsSpanLat) * hsHeight);
    const sy = Math.max(0, Math.min(hsHeight - 1, rawSy));
    for (let dx = dx0; dx < dx0 + dw; dx += 1) {
      const lon = fgBounds[0] + ((dx + 0.5) / fgWidth) * fgSpanLon;
      if (lon < hsBounds[0] || lon > hsBounds[2]) continue;
      const rawSx = Math.floor(((lon - hsBounds[0]) / hsSpanLon) * hsWidth);
      const sx = Math.max(0, Math.min(hsWidth - 1, rawSx));

      const fgIdx = (dy * fgWidth + dx) * 4;
      const hsIdx = (sy * hsWidth + sx) * 4;
      if (fgIdx + 3 >= fgRgba.length || hsIdx + 3 >= hsRgba.length) continue;

      const hr = hsRgba[hsIdx]!;
      const hg = hsRgba[hsIdx + 1]!;
      const hb = hsRgba[hsIdx + 2]!;
      const gray = hr === hg && hg === hb ? hr : Math.round(0.299 * hr + 0.587 * hg + 0.114 * hb);
      out[fgIdx] = Math.round((fgRgba[fgIdx]! * gray) / 255);
      out[fgIdx + 1] = Math.round((fgRgba[fgIdx + 1]! * gray) / 255);
      out[fgIdx + 2] = Math.round((fgRgba[fgIdx + 2]! * gray) / 255);
      out[fgIdx + 3] = fgRgba[fgIdx + 3]!;
    }
  }

  return { data: out, applied: true, overlap };
}

function resolveOverlappingHillshade(
  targetBounds: BboxTuple | null | undefined,
  hillshades: readonly ActiveHillshadeCandidate[],
): ActiveHillshadeCandidate | null {
  if (!isValidBboxTuple(targetBounds)) return null;
  for (let i = hillshades.length - 1; i >= 0; i -= 1) {
    const candidate = hillshades[i]!;
    if (boundsOverlap(targetBounds, candidate.bounds)) {
      return candidate;
    }
  }
  return null;
}

function extractMetaDashArray(layer: UnifiedMapLayer): number[] | undefined {
  const raw = layer.metadata?.dashArray;
  if (!Array.isArray(raw) || raw.length < 2) return undefined;
  const nums = raw.filter((v): v is number => typeof v === "number" && Number.isFinite(v) && v >= 0);
  return nums.length >= 2 ? nums : undefined;
}

interface MetaPointStyle {
  kind?: string;
  color: string;
  radius: number;
  strokeColor?: string;
  strokeWidth?: number;
}

interface MetaLabelStyle {
  field: string;
  color: string;
  haloColor?: string;
  kinds?: readonly string[];
  size?: number;
  offset?: readonly [number, number];
}

function extractMetaPointStyles(layer: UnifiedMapLayer): MetaPointStyle[] | null {
  const raw = layer.metadata?.pointStyles;
  if (!Array.isArray(raw) || raw.length === 0) return null;
  const valid: MetaPointStyle[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object" || Array.isArray(item)) continue;
    const rec = item as Record<string, unknown>;
    if (typeof rec.color !== "string" || typeof rec.radius !== "number" || !Number.isFinite(rec.radius)) {
      continue;
    }
    valid.push({
      ...(typeof rec.kind === "string" && rec.kind ? { kind: rec.kind } : {}),
      color: rec.color,
      radius: rec.radius,
      ...(typeof rec.strokeColor === "string" ? { strokeColor: rec.strokeColor } : {}),
      ...(typeof rec.strokeWidth === "number" && Number.isFinite(rec.strokeWidth)
        ? { strokeWidth: rec.strokeWidth }
        : {}),
    });
  }
  return valid.length > 0 ? valid : null;
}

function extractMetaLabelStyle(layer: UnifiedMapLayer): MetaLabelStyle | null {
  const raw = layer.metadata?.labelStyle;
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const rec = raw as Record<string, unknown>;
  if (typeof rec.field !== "string" || !rec.field || typeof rec.color !== "string") return null;
  const kinds = Array.isArray(rec.kinds)
    ? rec.kinds.filter((k): k is string => typeof k === "string" && k.length > 0)
    : undefined;
  const offset =
    Array.isArray(rec.offset) &&
    rec.offset.length === 2 &&
    typeof rec.offset[0] === "number" &&
    typeof rec.offset[1] === "number"
      ? ([rec.offset[0], rec.offset[1]] as const)
      : undefined;
  return {
    field: rec.field,
    color: rec.color,
    ...(typeof rec.haloColor === "string" ? { haloColor: rec.haloColor } : {}),
    ...(kinds && kinds.length > 0 ? { kinds } : {}),
    ...(typeof rec.size === "number" && Number.isFinite(rec.size) ? { size: rec.size } : {}),
    ...(offset ? { offset } : {}),
  };
}

function buildKindMatchExpression<T>(
  styles: readonly MetaPointStyle[] | null,
  pick: (style: MetaPointStyle) => T,
  fallback: T,
): unknown {
  if (!styles || styles.length === 0) return fallback;
  const defaultEntry = styles.find((s) => !s.kind);
  const defaultValue = defaultEntry ? pick(defaultEntry) : fallback;
  const pairs: unknown[] = [];
  for (const s of styles) {
    if (!s.kind) continue;
    pairs.push(s.kind, pick(s));
  }
  if (pairs.length === 0) return defaultValue;
  return ["match", ["get", "kind"], ...pairs, defaultValue];
}

function buildFootprintLinePaint(
  strokeColor: string,
  strokeWidth: number,
  opacity: number,
): {
  lineColor: unknown;
  lineWidth: unknown;
  lineOpacity: unknown;
  dashedLineOpacity: unknown;
  dashedLineWidth: unknown;
  hoverHaloOpacity: unknown;
} {
  const isHoveredExpr = ["boolean", ["feature-state", "hover"], false];
  const isSelectedExpr = ["boolean", ["feature-state", "selected"], false];
  return {
    lineColor: ["coalesce", ["get", "color"], strokeColor],
    lineWidth: [
      "case",
      ["any", isSelectedExpr, isHoveredExpr],
      Math.max(3.2, strokeWidth * 1.6),
      strokeWidth,
    ],
    lineOpacity: [
      "case",
      ["any", isSelectedExpr, isHoveredExpr],
      clampOpacity(0.95 * opacity),
      clampOpacity(opacity),
    ],
    dashedLineWidth: [
      "case",
      ["any", isHoveredExpr, isSelectedExpr],
      2.4,
      1.6,
    ],
    dashedLineOpacity: [
      "case",
      ["any", isHoveredExpr, isSelectedExpr],
      clampOpacity(0.72 * opacity),
      clampOpacity(0.48 * opacity),
    ],
    hoverHaloOpacity: [
      "case",
      ["all", isHoveredExpr, ["!", isSelectedExpr]],
      clampOpacity(0.9 * opacity),
      0,
    ],
  };
}

export interface UnifiedMapLibreTarget {
  getSource(id: string): unknown;
  addSource(id: string, source: Record<string, unknown>): void;
  removeSource(id: string): void;
  getLayer(id: string): unknown;
  addLayer(layer: Record<string, unknown>, beforeId?: string): void;
  removeLayer(id: string): void;
  moveLayer(id: string, beforeId?: string): void;
  setPaintProperty(layerId: string, name: string, value: unknown): void;
  setLayoutProperty(layerId: string, name: string, value: unknown): void;
  getStyle?: () => { layers?: Array<{ id: string; type?: string }> } | undefined;
  setProjection?: (projection: { type: MapLibreProjectionType }) => void;
  setTerrain?: (terrain: { source: string; exaggeration: number } | null) => void;
  triggerRepaint?: () => void;
}

export interface UnifiedRasterStyleMeta {
  layerId: string;
  colormapId: string | null;
  crameriMeta: CrameriPresetMeta | null;
  stretchMode: string | null;
  stretchVmin: number | null;
  stretchVmax: number | null;
  nodataValue: number | null;
  referenceLatLon: [number, number] | null;
}

export interface UnifiedSwipeRouting {
  active: boolean;
  leftLayerId: string | null;
  rightLayerId: string | null;
  leftSpec: SwipeRasterSpec | null;
  rightSpec: SwipeRasterSpec | null;
  rightMapLayerIds: string[];
  splitRatio: number;
  beforeAnchorId: MapLayerAnchorId;
}

export interface UnifiedSwipeSink {
  sync(routing: UnifiedSwipeRouting, swipe: SwipeState): void;
  clear?(): void;
}

export interface UnifiedReconcileOptions {
  /** Force full teardown/re-mount & re-ordering (e.g. after `style.load`). */
  forceFullSync?: boolean;
  /** Active MapLibre projection (`"mercator"` or `"globe"`). */
  projection?: MapLibreProjectionType;
  /** When true and `projection` changes, calls `map.setProjection({ type })`. */
  applyProjection?: boolean;
  /** When true, hides committed unified AOI outline sub-layers (e.g. during vertex edit). */
  hideAoiLayers?: boolean;
}

interface OwnedUnifiedEntry {
  layerId: string;
  renderKind: LayerRenderKind;
  origin: UnifiedMapLayer["origin"];
  sourceId: string;
  mapLayerIds: string[];
  beforeAnchorId: MapLayerAnchorId;
  sourceSignature: string;
  projection?: MapLibreProjectionType;
  geojsonDataRef?: unknown;
  blendKey?: string;
  rasterStyleKey?: string;
  terrainExaggeration?: number;
  lastVisibility?: "visible" | "none";
  lastOpacity?: number;
  lastStyleSignature?: string;
}

export function computeUnifiedSourceId(layerId: string): string {
  return `${UNIFIED_SOURCE_PREFIX}${encodeReconcilerId(layerId)}`;
}

export function computeUnifiedBaseLayerId(layerId: string): string {
  return `${UNIFIED_LAYER_PREFIX}${encodeReconcilerId(layerId)}`;
}

export function isUnifiedMapLayerId(mapLayerId: string): boolean {
  return mapLayerId.startsWith(UNIFIED_LAYER_PREFIX);
}

/**
 * Ensures any unified AOI outline layers stay strictly crisp and hollow
 * (`fill-opacity: 0`) immediately beneath `eostage-anchor-aoi-top`, and
 * optionally ensures additional AOI/edit handle layers stay ordered above them
 * beneath the same anchor ceiling.
 */
const footprintLayerIdsByMap = new WeakMap<object, Set<string>>();

const LEGACY_FOOTPRINT_ORDER_IDS: readonly string[] = [
  "globe-hovered-halo",
  "globe-scene-fill",
  "globe-scene-fill-outline",
  "globe-scene-fill-outline-dashed",
  "globe-selected-fill",
  "globe-selected-halo",
  "globe-selected-fill-outline",
  "globe-selected-fill-outline-dashed",
];

/**
 * Ensures hollow AOI boundary layers keep `fill-opacity: 0` strictly BELOW
 * catalog search footprints + hovered/selected halos (`eostage-anchor-catalog-footprints`),
 * while placing active AOI edit handles above everything beneath `eostage-anchor-aoi-top`.
 */
export function ensureUnifiedAoiOnTop(
  map: Pick<UnifiedMapLibreTarget, "getLayer" | "moveLayer" | "setPaintProperty" | "getStyle">,
  options?: {
    aoiLayerIds?: readonly string[];
    footprintLayerIds?: readonly string[];
    editHandleLayerIds?: readonly string[];
  },
): void {
  const aoiEditBeforeId = map.getLayer(ANCHOR_AOI_TOP) ? ANCHOR_AOI_TOP : undefined;
  const catalogBeforeId = map.getLayer(ANCHOR_CATALOG_FOOTPRINTS)
    ? ANCHOR_CATALOG_FOOTPRINTS
    : aoiEditBeforeId;
  const collectedAoiIds: string[] = [];
  const styleLayers = typeof map.getStyle === "function" ? map.getStyle()?.layers : undefined;

  if (options?.aoiLayerIds && options.aoiLayerIds.length > 0) {
    collectedAoiIds.push(...options.aoiLayerIds);
  } else if (Array.isArray(styleLayers)) {
    for (const lyr of styleLayers) {
      if (
        lyr?.id &&
        lyr.id.startsWith(UNIFIED_LAYER_PREFIX) &&
        (lyr.id.endsWith("-aoi-fill") ||
          lyr.id.endsWith("-aoi-casing") ||
          lyr.id.endsWith("-aoi-outline"))
      ) {
        collectedAoiIds.push(lyr.id);
      }
    }
  }

  const aoiSet = new Set(collectedAoiIds);
  const trackedFootprints = footprintLayerIdsByMap.get(map as object);
  const footprintSet = new Set<string>(LEGACY_FOOTPRINT_ORDER_IDS);
  if (options?.footprintLayerIds) {
    for (const id of options.footprintLayerIds) footprintSet.add(id);
  }
  if (trackedFootprints) {
    for (const id of trackedFootprints) footprintSet.add(id);
  }
  if (Array.isArray(styleLayers)) {
    for (const lyr of styleLayers) {
      if (
        lyr?.id &&
        lyr.id.startsWith(UNIFIED_LAYER_PREFIX) &&
        (lyr.id.endsWith("-hover-halo") || lyr.id.endsWith("-line-dashed"))
      ) {
        footprintSet.add(lyr.id);
      }
    }
  }

  const isVisibleFootprintLayer = (id: string): boolean => {
    if (aoiSet.has(id)) return false;
    if (id.startsWith(UNIFIED_LAYER_PREFIX) && id.endsWith("-fill")) return false;
    if (id === "globe-scene-fill") return false;
    return footprintSet.has(id);
  };

  let firstFootprintLayerId: string | undefined;
  if (Array.isArray(styleLayers)) {
    for (const lyr of styleLayers) {
      if (!lyr?.id || !isVisibleFootprintLayer(lyr.id)) continue;
      if (map.getLayer(lyr.id)) {
        firstFootprintLayerId = lyr.id;
        break;
      }
    }
  } else {
    for (const candidate of footprintSet) {
      if (isVisibleFootprintLayer(candidate) && map.getLayer(candidate)) {
        firstFootprintLayerId = candidate;
        break;
      }
    }
  }

  const passiveAoiBeforeId = firstFootprintLayerId ?? catalogBeforeId;
  for (const id of collectedAoiIds) {
    if (!map.getLayer(id)) continue;
    if (id.endsWith("-aoi-fill")) {
      try {
        map.setPaintProperty(id, "fill-opacity", 0);
      } catch {
        // Ignore paint errors during style teardown.
      }
    }
    try {
      map.moveLayer(id, passiveAoiBeforeId);
    } catch {
      // Ignore ordering errors during style teardown.
    }
  }

  if (options?.editHandleLayerIds) {
    for (const id of options.editHandleLayerIds) {
      if (!map.getLayer(id)) continue;
      try {
        map.moveLayer(id, aoiEditBeforeId);
      } catch {
        // Ignore ordering errors during style teardown.
      }
    }
  }
}

function clampOpacity(value: number): number {
  if (!Number.isFinite(value)) return 1;
  return Math.max(0, Math.min(1, value));
}

function clampMercatorLat(lat: number): number {
  return Math.max(-MAX_MERCATOR_LAT, Math.min(MAX_MERCATOR_LAT, lat));
}

function isValidBboxTuple(bbox: unknown): bbox is BboxTuple {
  return (
    Array.isArray(bbox) &&
    bbox.length === 4 &&
    bbox.every((n) => typeof n === "number" && Number.isFinite(n)) &&
    bbox[0]! < bbox[2]! &&
    bbox[1]! < bbox[3]!
  );
}

function bboxTupleToObj(bbox: unknown): Bbox | null {
  if (!isValidBboxTuple(bbox)) return null;
  return {
    west: bbox[0],
    south: bbox[1],
    east: bbox[2],
    north: bbox[3],
    crs: "EPSG:4326",
  };
}

function bboxToImageCoordinates(
  bbox: BboxTuple | null | undefined,
): [[number, number], [number, number], [number, number], [number, number]] | null {
  if (!isValidBboxTuple(bbox)) return null;
  const [west, rawSouth, east, rawNorth] = bbox;
  const south = clampMercatorLat(rawSouth);
  const north = clampMercatorLat(rawNorth);
  if (!(south < north)) return null;
  return [
    [west, north],
    [east, north],
    [east, south],
    [west, south],
  ];
}

function clampImageCoordinates(
  coords: [[number, number], [number, number], [number, number], [number, number]] | undefined,
): [[number, number], [number, number], [number, number], [number, number]] | null {
  if (!Array.isArray(coords) || coords.length !== 4) return null;
  const out: Array<[number, number]> = [];
  for (const pt of coords) {
    if (!Array.isArray(pt) || pt.length < 2 || !Number.isFinite(pt[0]) || !Number.isFinite(pt[1])) {
      return null;
    }
    out.push([pt[0], clampMercatorLat(pt[1])]);
  }
  return out as [[number, number], [number, number], [number, number], [number, number]];
}

function buildSwipeRasterSpec(layer: UnifiedMapLayer | undefined): SwipeRasterSpec | null {
  if (!layer) return null;
  const payload = layer.payload;
  let url = "";
  let bbox: Bbox | null = bboxTupleToObj(layer.bbox);
  let maxZoom: number | undefined;
  if (payload.renderKind === "xyz_tile") {
    url = payload.tileUrlTemplate;
    bbox = bboxTupleToObj(payload.bounds) ?? bbox;
    maxZoom = payload.maxZoom;
  } else if (payload.renderKind === "cog_image") {
    url = payload.tileUrlTemplate ?? payload.imageUrl ?? "";
    bbox = bboxTupleToObj(payload.bounds) ?? bbox;
  } else {
    return null;
  }
  if (!url) return null;
  return {
    id: layer.id,
    label: layer.title || layer.id,
    url,
    bbox,
    opacity: clampOpacity(layer.style.opacity),
    maxZoom,
  };
}

function bboxToPolygonGeometry(bbox: BboxTuple): Geometry {
  const [west, south, east, north] = bbox;
  return {
    type: "Polygon",
    coordinates: [
      [
        [west, south],
        [east, south],
        [east, north],
        [west, north],
        [west, south],
      ],
    ],
  };
}

function withFeatureIndex(feature: Record<string, unknown>, idx: number): Record<string, unknown> {
  const rawProps = feature.properties;
  const baseProps =
    rawProps && typeof rawProps === "object" && !Array.isArray(rawProps)
      ? (rawProps as Record<string, unknown>)
      : {};
  return {
    ...feature,
    properties: {
      ...baseProps,
      [VECTOR_FEATURE_INDEX_PROP]: idx,
    },
  };
}

function normalizeVectorGeoJson(
  raw: unknown,
  options?: { projection?: MapLibreProjectionType; isAoi?: boolean; preserveWorldCopy?: boolean },
): Record<string, unknown> {
  if (!raw || typeof raw !== "object") {
    return { type: "FeatureCollection", features: [] };
  }
  const transform = (geom: Geometry): Geometry =>
    options?.preserveWorldCopy
      ? geom
      : options?.isAoi && options?.projection
        ? prepareAoiGeometryForProjection(geom, options.projection)
        : unwrapDatelineGeometry(geom);

  const obj = raw as Record<string, unknown>;
  if (obj.type === "FeatureCollection" && Array.isArray(obj.features)) {
    return {
      ...obj,
      type: "FeatureCollection",
      features: obj.features.map((item, idx) => {
        if (!item || typeof item !== "object") return item;
        const feat = item as Record<string, unknown>;
        const geom = feat.geometry as Geometry | undefined;
        const nextFeat = geom ? { ...feat, geometry: transform(geom) } : feat;
        return options?.isAoi ? nextFeat : withFeatureIndex(nextFeat, idx);
      }),
    };
  }
  if (obj.type === "Feature" && obj.geometry && typeof obj.geometry === "object") {
    const nextFeat = { ...obj, geometry: transform(obj.geometry as Geometry) };
    return {
      type: "FeatureCollection",
      features: [options?.isAoi ? nextFeat : withFeatureIndex(nextFeat, 0)],
    };
  }
  if (typeof obj.type === "string" && ("coordinates" in obj || "geometries" in obj)) {
    return {
      type: "FeatureCollection",
      features: [
        {
          type: "Feature",
          properties: options?.isAoi ? {} : { [VECTOR_FEATURE_INDEX_PROP]: 0 },
          geometry: transform(obj as unknown as Geometry),
        },
      ],
    };
  }
  return { type: "FeatureCollection", features: [] };
}

function buildAoiGeoJson(
  payload: AoiOutlinePayload,
  fallbackBbox: BboxTuple | undefined,
  projection: MapLibreProjectionType,
  preserveWorldCopy = false,
): Record<string, unknown> {
  if (payload.geojson && typeof payload.geojson === "object") {
    return normalizeVectorGeoJson(payload.geojson, { projection, isAoi: true, preserveWorldCopy });
  }
  const bbox = payload.bbox ?? fallbackBbox;
  if (bbox && bbox.length === 4 && bbox.every(Number.isFinite)) {
    return normalizeVectorGeoJson(bboxToPolygonGeometry(bbox), { projection, isAoi: true, preserveWorldCopy });
  }
  return { type: "FeatureCollection", features: [] };
}

function isRasterPmTilesTemplate(payload: PmTilesVectorPayload): boolean {
  return (
    !payload.sourceLayer &&
    payload.pmtilesUrl.startsWith("eostage-pmtiles://") &&
    payload.pmtilesUrl.includes("{z}") &&
    payload.pmtilesUrl.includes("{x}") &&
    payload.pmtilesUrl.includes("{y}")
  );
}

function computeSourceSignature(layer: UnifiedMapLayer, projection: MapLibreProjectionType): string {
  const payload = layer.payload;
  switch (payload.renderKind) {
    case "xyz_tile":
      return `xyz:${payload.tileUrlTemplate}|${payload.tileSize ?? 256}|${payload.minZoom ?? 0}|${payload.maxZoom ?? 22}|${Array.isArray(payload.bounds) ? payload.bounds.join(",") : ""}`;
    case "cog_image":
      if (payload.tileUrlTemplate) {
        return `cog-tiles:${payload.tileUrlTemplate}|${Array.isArray(payload.bounds) ? payload.bounds.join(",") : ""}`;
      }
      return `cog-img:${payload.imageUrl ?? ""}|${(clampImageCoordinates(payload.coordinates) ?? bboxToImageCoordinates(payload.bounds) ?? []).flat().join(",")}`;
    case "hillshade_mdow":
      if (payload.tileUrlTemplate) {
        return `mdow-tiles:${payload.tileUrlTemplate}|${Array.isArray(payload.bounds) ? payload.bounds.join(",") : ""}`;
      }
      return `mdow-img:${payload.imageUrl ?? ""}|${(clampImageCoordinates(payload.coordinates) ?? bboxToImageCoordinates(payload.bounds) ?? []).flat().join(",")}`;
    case "geojson_vector": {
      const hasCasing =
        typeof layer.metadata?.casingColor === "string" &&
        layer.metadata.casingColor.length > 0 &&
        typeof layer.metadata?.casingWidth === "number" &&
        layer.metadata.casingWidth > 0;
      const casingOpacity =
        typeof layer.metadata?.casingOpacity === "number" ? layer.metadata.casingOpacity : 1;
      const hasDash = Array.isArray(layer.metadata?.dashArray) && layer.metadata.dashArray.length >= 2;
      const labelStyle = extractMetaLabelStyle(layer);
      const pointStyles = extractMetaPointStyles(layer);
      return `geojson:${layer.origin}|c:${hasCasing ? "1" : "0"}|co:${casingOpacity}|d:${hasDash ? "1" : "0"}|l:${labelStyle ? labelStyle.field : "0"}|p:${pointStyles ? pointStyles.length : "0"}`;
    }
    case "pmtiles_vector":
      return `pmtiles:${payload.pmtilesUrl}|${payload.sourceLayer ?? ""}|${payload.minZoom ?? 0}|${payload.maxZoom ?? 22}|${Array.isArray(payload.bounds) ? payload.bounds.join(",") : ""}`;
    case "deck_overlay":
      return `deck:${payload.deckLayerId}|${payload.deckLayerType}`;
    case "aoi_outline":
      return `aoi:${projection}|${Array.isArray(payload.bbox ?? layer.bbox) ? (payload.bbox ?? layer.bbox)!.join(",") : ""}`;
    case "terrain_dem":
      return `terrain:${payload.demUrlTemplate}|${payload.encoding ?? "terrarium"}|${payload.tileSize ?? 256}|${payload.maxZoom ?? 12}`;
  }
}

function buildRasterStyleMeta(layer: UnifiedMapLayer): UnifiedRasterStyleMeta {
  const colormapId = layer.style.colormapId ?? null;
  let crameriMeta: CrameriPresetMeta | null = null;
  if (colormapId) {
    try {
      const baseMeta = getCrameriPresetMeta(colormapId);
      const wantsReversed = colormapId.trim().toLowerCase().endsWith("_r");
      crameriMeta = wantsReversed && !baseMeta.reversed
        ? { ...baseMeta, id: `${baseMeta.base}_r`, reversed: true }
        : baseMeta;
    } catch {
      crameriMeta = null;
    }
  }
  return {
    layerId: layer.id,
    colormapId,
    crameriMeta,
    stretchMode: layer.style.stretchMode ?? null,
    stretchVmin:
      typeof layer.style.stretchVmin === "number" && Number.isFinite(layer.style.stretchVmin)
        ? layer.style.stretchVmin
        : null,
    stretchVmax:
      typeof layer.style.stretchVmax === "number" && Number.isFinite(layer.style.stretchVmax)
        ? layer.style.stretchVmax
        : null,
    nodataValue:
      typeof layer.style.nodataValue === "number" && Number.isFinite(layer.style.nodataValue)
        ? layer.style.nodataValue
        : null,
    referenceLatLon: layer.style.referenceLatLon ? [...layer.style.referenceLatLon] : null,
  };
}

function serializeRasterStyleKey(meta: UnifiedRasterStyleMeta): string {
  return JSON.stringify([
    meta.colormapId,
    meta.crameriMeta?.id ?? null,
    meta.stretchMode,
    meta.stretchVmin,
    meta.stretchVmax,
    meta.nodataValue,
    meta.referenceLatLon,
  ]);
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

function extractLayerImageCoords(
  payload: CogImagePayload | HillshadeMdowPayload,
): [[number, number], [number, number], [number, number], [number, number]] | null {
  return clampImageCoordinates(payload.coordinates) ?? bboxToImageCoordinates(payload.bounds);
}

export class UnifiedMapLibreRenderer {
  private owned = new Map<string, OwnedUnifiedEntry>();
  private deckBridge: DeckOverlayBridge;
  private swipeSink: UnifiedSwipeSink | null;
  private imageLoader: ((url: string) => Promise<unknown>) | null;
  private multiplyCompositor: UnifiedMultiplyImageCompositor | null;
  private onRasterStyleChange: ((meta: UnifiedRasterStyleMeta) => void) | null;
  private onImageOverlayError: ((layerId: string) => void) | null;
  private rasterStyleMetas = new Map<string, UnifiedRasterStyleMeta>();
  private activeWorkspaceId: string | null = null;
  private lastProjection: MapLibreProjectionType = "mercator";
  private ownedTerrainSourceId: string | null = null;
  private appliedTerrainExaggeration: number | null = null;
  private styleEpoch = 0;
  private nextImageToken = 0;
  private imageLoadTokens = new Map<string, number>();

  constructor(options?: {
    deckSink?: DeckOverlaySink | null;
    swipeSink?: UnifiedSwipeSink | null;
    loadImage?: ((url: string) => Promise<unknown>) | null;
    compositeMultiplyImage?: UnifiedMultiplyImageCompositor | null;
    onRasterStyleChange?: ((meta: UnifiedRasterStyleMeta) => void) | null;
  onImageOverlayError?: ((layerId: string) => void) | null;
    initialProjection?: MapLibreProjectionType;
  }) {
    this.deckBridge = new DeckOverlayBridge(options?.deckSink ?? null);
    this.swipeSink = options?.swipeSink ?? null;
    this.imageLoader = options?.loadImage ?? null;
    this.multiplyCompositor = options?.compositeMultiplyImage ?? null;
    this.onRasterStyleChange = options?.onRasterStyleChange ?? null;
    this.onImageOverlayError = options?.onImageOverlayError ?? null;
    this.lastProjection = options?.initialProjection ?? "mercator";
  }

  setDeckSink(sink: DeckOverlaySink | null): void {
    this.deckBridge.setSink(sink);
  }

  setSwipeSink(sink: UnifiedSwipeSink | null): void {
    if (this.swipeSink && this.swipeSink !== sink) {
      this.swipeSink.clear?.();
    }
    this.swipeSink = sink;
  }

  setImageLoader(loader: ((url: string) => Promise<unknown>) | null): void {
    this.imageLoader = loader;
  }

  setMultiplyCompositor(compositor: UnifiedMultiplyImageCompositor | null): void {
    this.multiplyCompositor = compositor;
  }

  setOnRasterStyleChange(handler: ((meta: UnifiedRasterStyleMeta) => void) | null): void {
    this.onRasterStyleChange = handler;
  }

  setOnImageOverlayError(handler: ((layerId: string) => void) | null): void {
    this.onImageOverlayError = handler;
  }

  getDeckBridge(): DeckOverlayBridge {
    return this.deckBridge;
  }

  getActiveWorkspaceId(): string | null {
    return this.activeWorkspaceId;
  }

  getActiveProjection(): MapLibreProjectionType {
    return this.lastProjection;
  }

  getOwnedSourceIds(): string[] {
    return Array.from(this.owned.values()).map((entry) => entry.sourceId);
  }

  getOwnedLayerIds(): string[] {
    const ids: string[] = [];
    for (const entry of this.owned.values()) {
      ids.push(...entry.mapLayerIds);
    }
    return ids;
  }

  getOwnedMapLayerIdsForLayer(layerId: string): string[] {
    const entry = this.owned.get(layerId);
    return entry ? [...entry.mapLayerIds] : [];
  }

  getActiveRasterStyleMeta(layerId: string): UnifiedRasterStyleMeta | null {
    return this.rasterStyleMetas.get(layerId) ?? null;
  }

  getActiveSwipeRouting(snapshot: UnifiedWorkspaceSnapshot): UnifiedSwipeRouting {
    const plan = buildRenderPlanBottomUp(snapshot);
    const rightEntry = plan.find((entry) => entry.beforeAnchorId === ANCHOR_SWIPE_CLIP);
    if (!rightEntry || !snapshot.swipe.active || !snapshot.swipe.leftLayerId) {
      return {
        active: false,
        leftLayerId: null,
        rightLayerId: null,
        leftSpec: null,
        rightSpec: null,
        rightMapLayerIds: [],
        splitRatio: snapshot.swipe.splitRatio,
        beforeAnchorId: ANCHOR_SWIPE_CLIP,
      };
    }
    const leftLayer = snapshot.layersById[snapshot.swipe.leftLayerId];
    const leftSpec = buildSwipeRasterSpec(leftLayer);
    const rightSpec = buildSwipeRasterSpec(rightEntry.layer);
    const ownedRight = this.owned.get(rightEntry.layer.id);
    return {
      active: true,
      leftLayerId: snapshot.swipe.leftLayerId,
      rightLayerId: rightEntry.layer.id,
      leftSpec,
      rightSpec,
      rightMapLayerIds: ownedRight ? [...ownedRight.mapLayerIds] : [],
      splitRatio: snapshot.swipe.splitRatio,
      beforeAnchorId: ANCHOR_SWIPE_CLIP,
    };
  }

  /**
   * Call immediately before `map.setStyle(...)` so internal state resets cleanly
   * and the next `reconcile(map, snapshot, { forceFullSync: true })` rebuilds
   * every source, layer, terrain, and deck overlay from scratch.
   */
  onBeforeStyleReload(): void {
    this.styleEpoch += 1;
    this.imageLoadTokens.clear();
    this.owned.clear();
    this.ownedTerrainSourceId = null;
    this.appliedTerrainExaggeration = null;
    this.deckBridge.reset();
    this.swipeSink?.clear?.();
  }

  /**
   * Removes all owned MapLibre layers, sources, terrain, and overlays from `map`.
   */
  dispose(map: UnifiedMapLibreTarget | null | undefined): void {
    this.styleEpoch += 1;
    this.imageLoadTokens.clear();
    if (map) {
      this.releaseOwnedTerrain(map);
      for (const entry of this.owned.values()) {
        this.teardownEntry(map, entry);
      }
    }
    this.owned.clear();
    this.rasterStyleMetas.clear();
    this.activeWorkspaceId = null;
    this.ownedTerrainSourceId = null;
    this.appliedTerrainExaggeration = null;
    this.deckBridge.reset();
    this.swipeSink?.clear?.();
  }

  /**
   * Idempotently reconciles a `UnifiedWorkspaceSnapshot` onto `map` using the
   * deterministic 9-anchor stack produced by `buildRenderPlanBottomUp()`.
   */
  reconcile(
    map: UnifiedMapLibreTarget,
    snapshot: UnifiedWorkspaceSnapshot,
    options?: UnifiedReconcileOptions,
  ): RenderPlanEntry[] {
    const forceFullSync = Boolean(options?.forceFullSync);
    const hideAoiLayers = Boolean(options?.hideAoiLayers);
    const nextProjection = options?.projection ?? this.lastProjection;
    const projectionChanged = nextProjection !== this.lastProjection;
    const workspaceChanged =
      this.activeWorkspaceId !== null && this.activeWorkspaceId !== snapshot.workspaceId;

    if (options?.applyProjection && projectionChanged && typeof map.setProjection === "function") {
      try {
        map.setProjection({ type: nextProjection });
      } catch {
        // Projection switch may be unsupported on degraded renderers.
      }
    }

    this.lastProjection = nextProjection;
    this.activeWorkspaceId = snapshot.workspaceId;

    if (forceFullSync) {
      this.styleEpoch += 1;
      this.imageLoadTokens.clear();
      this.releaseOwnedTerrain(map);
      for (const entry of this.owned.values()) {
        this.teardownEntry(map, entry);
      }
      this.owned.clear();
    }

    ensureMapLayerAnchors(map as never);

    const plan = buildRenderPlanBottomUp(snapshot);

    // Separate Deck overlays, Terrain DEM, and native MapLibre layers.
    const nativePlan: RenderPlanEntry[] = [];
    const deckLayers: UnifiedMapLayer[] = [];
    let activeTerrainEntry: RenderPlanEntry | null = null;

    for (const entry of plan) {
      if (entry.layer.renderKind === "deck_overlay") {
        deckLayers.push(entry.layer);
      } else if (entry.layer.renderKind === "terrain_dem") {
        activeTerrainEntry = entry;
        nativePlan.push(entry);
      } else {
        nativePlan.push(entry);
      }
    }

    // Reconcile deck.gl overlays anchored strictly at `eostage-anchor-deck-top`.
    this.deckBridge.reconcileUnified(deckLayers);

    // Collect all visible MDOW hillshade candidates with valid geographic bounds
    // for geographically aligned Multiply compositing (bottom-to-top order).
    const activeHillshades: ActiveHillshadeCandidate[] = [];
    for (let i = 0; i < nativePlan.length; i += 1) {
      const layer = nativePlan[i]!.layer;
      if (
        layer.payload.renderKind === "hillshade_mdow" &&
        layer.payload.imageUrl &&
        isLayerEffectivelyVisible(snapshot, layer)
      ) {
        const hsBounds = isValidBboxTuple(layer.payload.bounds)
          ? layer.payload.bounds
          : isValidBboxTuple(layer.bbox)
            ? layer.bbox
            : null;
        if (hsBounds) {
          activeHillshades.push({
            imageUrl: layer.payload.imageUrl,
            bounds: hsBounds,
          });
        }
      }
    }

    const desiredIds = new Set(nativePlan.map((entry) => entry.layer.id));

    // 1. Remove stale layers (removed layers or workspace switch leftovers).
    for (const [layerId, entry] of Array.from(this.owned.entries())) {
      if (!desiredIds.has(layerId)) {
        if (entry.sourceId === this.ownedTerrainSourceId) {
          this.releaseOwnedTerrain(map);
        }
        this.teardownEntry(map, entry);
        this.owned.delete(layerId);
        this.rasterStyleMetas.delete(layerId);
      }
    }

    // 2. Mount or update each planned native MapLibre layer with per-layer fault isolation.
    const aoiLayerIds: string[] = [];
    const footprintLayerIds: string[] = [];
    for (const item of nativePlan) {
      const { layer, beforeAnchorId } = item;
      try {
        const existing = this.owned.get(layer.id);
        const nextSig = computeSourceSignature(layer, nextProjection);

        const mapStillHasEntry =
          existing !== undefined &&
          Boolean(map.getSource(existing.sourceId)) &&
          existing.mapLayerIds.every((id) => Boolean(map.getLayer(id)));

        const needsRemount =
          !existing ||
          !mapStillHasEntry ||
          workspaceChanged ||
          existing.renderKind !== layer.renderKind ||
          existing.sourceSignature !== nextSig ||
          (layer.renderKind === "aoi_outline" && existing.projection !== nextProjection);

        if (needsRemount) {
          if (existing) {
            if (existing.sourceId === this.ownedTerrainSourceId) {
              this.releaseOwnedTerrain(map);
            }
            this.teardownEntry(map, existing);
            this.owned.delete(layer.id);
          }
          const mounted = this.mountEntry(
            map,
            layer,
            beforeAnchorId,
            nextSig,
            nextProjection,
            activeHillshades,
            hideAoiLayers,
          );
          if (mounted) {
            this.owned.set(layer.id, mounted);
            if (layer.origin === "aoi_boundary" || layer.renderKind === "aoi_outline") {
              aoiLayerIds.push(...mounted.mapLayerIds);
            } else if (layer.origin === "search_footprint" && layer.renderKind === "geojson_vector") {
              footprintLayerIds.push(...mounted.mapLayerIds);
            }
          }
        } else {
          existing.beforeAnchorId = beforeAnchorId;
          this.updateExistingEntry(
            map,
            existing,
            layer,
            nextProjection,
            activeHillshades,
            projectionChanged,
            hideAoiLayers,
          );
          if (layer.origin === "aoi_boundary" || layer.renderKind === "aoi_outline") {
            aoiLayerIds.push(...existing.mapLayerIds);
          } else if (layer.origin === "search_footprint" && layer.renderKind === "geojson_vector") {
            footprintLayerIds.push(...existing.mapLayerIds);
          }
        }
      } catch {
        this.cleanupPartialMount(map, layer.id);
      }
    }

    if (footprintLayerIds.length > 0) {
      footprintLayerIdsByMap.set(map as object, new Set(footprintLayerIds));
    } else {
      footprintLayerIdsByMap.delete(map as object);
    }

    // 3. Apply or release 3D terrain DEM strictly on globe projection.
    this.syncTerrain(map, activeTerrainEntry, nextProjection);

    // 4. Enforce exact deterministic bottom-to-top stacking across all 9 anchors.
    this.syncStackOrder(map, nativePlan, forceFullSync || projectionChanged);

    // 5. Guarantee hollow AOI sits strictly below search footprints & hover/selected halos.
    if (aoiLayerIds.length > 0) {
      ensureUnifiedAoiOnTop(map, { aoiLayerIds, footprintLayerIds });
    }

    // 6. Sync swipe sink and hide unclipped native raster layers while scissor sink is active.
    const routing = this.getActiveSwipeRouting(snapshot);
    const scissorActive = Boolean(
      this.swipeSink && routing.active && routing.leftSpec && routing.rightSpec,
    );
    const hiddenBySwipeIds = scissorActive
      ? new Set<string>([routing.leftLayerId!, routing.rightLayerId!])
      : null;

    for (const [layerId, entry] of this.owned.entries()) {
      if (entry.renderKind === "aoi_outline" || entry.renderKind === "terrain_dem") continue;
      const desiredVis: "visible" | "none" =
        hiddenBySwipeIds?.has(layerId) ? "none" : "visible";
      if (entry.lastVisibility !== desiredVis) {
        for (const mapLayerId of entry.mapLayerIds) {
          if (!map.getLayer(mapLayerId)) continue;
          try {
            map.setLayoutProperty(mapLayerId, "visibility", desiredVis);
          } catch {
            // Ignore layout transition failures on disposed styles.
          }
        }
        entry.lastVisibility = desiredVis;
      }
    }

    if (this.swipeSink) {
      if (scissorActive) {
        this.swipeSink.sync(routing, snapshot.swipe);
      } else {
        this.swipeSink.clear?.();
      }
    }

    if ((forceFullSync || projectionChanged) && typeof map.triggerRepaint === "function") {
      map.triggerRepaint();
    }

    return plan;
  }

  private cleanupPartialMount(map: UnifiedMapLibreTarget, layerId: string): void {
    this.imageLoadTokens.delete(layerId);
    const sourceId = computeUnifiedSourceId(layerId);
    const baseLayerId = computeUnifiedBaseLayerId(layerId);
    const candidateLayers = [
      baseLayerId,
      `${baseLayerId}-fill`,
      `${baseLayerId}-casing`,
      `${baseLayerId}-hover-halo`,
      `${baseLayerId}-line`,
      `${baseLayerId}-line-dashed`,
      `${baseLayerId}-point`,
      `${baseLayerId}-label`,
      `${baseLayerId}-aoi-fill`,
      `${baseLayerId}-aoi-casing`,
      `${baseLayerId}-aoi-outline`,
    ];
    for (const id of candidateLayers) {
      try {
        if (map.getLayer(id)) {
          map.removeLayer(id);
        }
      } catch {
        // Ignore cleanup errors during fault recovery.
      }
    }
    try {
      if (map.getSource(sourceId)) {
        map.removeSource(sourceId);
      }
    } catch {
      // Ignore cleanup errors during fault recovery.
    }
    if (this.ownedTerrainSourceId === sourceId) {
      this.releaseOwnedTerrain(map);
    }
    this.owned.delete(layerId);
    this.rasterStyleMetas.delete(layerId);
  }

  private teardownEntry(map: UnifiedMapLibreTarget, entry: OwnedUnifiedEntry): void {
    this.imageLoadTokens.delete(entry.layerId);
    for (const id of entry.mapLayerIds) {
      try {
        if (map.getLayer(id)) {
          map.removeLayer(id);
        }
      } catch {
        // Ignore teardown errors during style reload.
      }
    }
    try {
      if (map.getSource(entry.sourceId)) {
        map.removeSource(entry.sourceId);
      }
    } catch {
      // Ignore teardown errors during style reload.
    }
  }

  private releaseOwnedTerrain(map: UnifiedMapLibreTarget): void {
    if (!this.ownedTerrainSourceId) return;
    this.ownedTerrainSourceId = null;
    this.appliedTerrainExaggeration = null;
    if (typeof map.setTerrain === "function") {
      try {
        map.setTerrain(null);
      } catch {
        // Ignore terrain reset errors on disposed styles.
      }
    }
  }

  private syncTerrain(
    map: UnifiedMapLibreTarget,
    activeTerrainEntry: RenderPlanEntry | null,
    projection: MapLibreProjectionType,
  ): void {
    if (projection !== "globe" || !activeTerrainEntry) {
      this.releaseOwnedTerrain(map);
      return;
    }
    const owned = this.owned.get(activeTerrainEntry.layer.id);
    if (!owned || !map.getSource(owned.sourceId)) {
      this.releaseOwnedTerrain(map);
      return;
    }
    const payload = activeTerrainEntry.layer.payload as TerrainDemPayload;
    const exaggeration =
      typeof payload.exaggeration === "number" && Number.isFinite(payload.exaggeration)
        ? Math.max(0, payload.exaggeration)
        : DEFAULT_TERRAIN_EXAGGERATION;
    owned.terrainExaggeration = exaggeration;
    if (
      this.ownedTerrainSourceId === owned.sourceId &&
      this.appliedTerrainExaggeration === exaggeration
    ) {
      return;
    }
    if (typeof map.setTerrain === "function") {
      try {
        map.setTerrain({ source: owned.sourceId, exaggeration });
        this.ownedTerrainSourceId = owned.sourceId;
        this.appliedTerrainExaggeration = exaggeration;
      } catch {
        // Ignore terrain failures in degraded WebGL environments.
      }
    }
  }

  private trackRasterStyleMeta(layer: UnifiedMapLayer, prevKey?: string): string {
    const meta = buildRasterStyleMeta(layer);
    const key = serializeRasterStyleKey(meta);
    this.rasterStyleMetas.set(layer.id, meta);
    if (prevKey !== key && this.onRasterStyleChange) {
      this.onRasterStyleChange(meta);
    }
    return key;
  }

  private mountEntry(
    map: UnifiedMapLibreTarget,
    layer: UnifiedMapLayer,
    beforeAnchorId: MapLayerAnchorId,
    sourceSignature: string,
    projection: MapLibreProjectionType,
    activeHillshades: readonly ActiveHillshadeCandidate[],
    hideAoiLayers = false,
  ): OwnedUnifiedEntry | null {
    const sourceId = computeUnifiedSourceId(layer.id);
    const baseLayerId = computeUnifiedBaseLayerId(layer.id);
    const opacity = clampOpacity(layer.style.opacity);
    const beforeId = map.getLayer(beforeAnchorId) ? beforeAnchorId : undefined;
    const payload = layer.payload;

    if (payload.renderKind === "terrain_dem") {
      if (!payload.demUrlTemplate) return null;
      if (!map.getSource(sourceId)) {
        map.addSource(sourceId, {
          type: "raster-dem",
          tiles: [payload.demUrlTemplate],
          tileSize: payload.tileSize ?? 256,
          maxzoom: payload.maxZoom ?? 12,
          encoding: payload.encoding ?? "terrarium",
        });
      }
      return {
        layerId: layer.id,
        renderKind: layer.renderKind,
        origin: layer.origin,
        sourceId,
        mapLayerIds: [],
        beforeAnchorId,
        sourceSignature,
        projection,
      };
    }

    if (payload.renderKind === "xyz_tile") {
      return this.mountRasterTileEntry(
        map,
        layer,
        payload,
        sourceId,
        baseLayerId,
        beforeAnchorId,
        beforeId,
        sourceSignature,
        projection,
        opacity,
      );
    }

    if (payload.renderKind === "cog_image" || payload.renderKind === "hillshade_mdow") {
      if (payload.tileUrlTemplate) {
        return this.mountRasterTileEntry(
          map,
          layer,
          {
            renderKind: "xyz_tile",
            tileUrlTemplate: payload.tileUrlTemplate,
            bounds: payload.bounds,
            tileSize: 256,
          },
          sourceId,
          baseLayerId,
          beforeAnchorId,
          beforeId,
          sourceSignature,
          projection,
          opacity,
        );
      }
      const imageUrl = payload.imageUrl;
      const coordinates = extractLayerImageCoords(payload);
      if (!imageUrl || !coordinates) return null;
      const fgBounds = isValidBboxTuple(payload.bounds)
        ? payload.bounds
        : isValidBboxTuple(layer.bbox)
          ? layer.bbox
          : null;
      const matchedHillshade =
        payload.renderKind === "cog_image" && layer.style.blendMode === "multiply"
          ? resolveOverlappingHillshade(fgBounds, activeHillshades)
          : null;
      const shouldMultiply = matchedHillshade !== null && fgBounds !== null;
      const blendKey = shouldMultiply
        ? `multiply:${matchedHillshade.imageUrl}:${matchedHillshade.bounds.join(",")}`
        : "normal";
      const rasterStyleKey = this.trackRasterStyleMeta(layer);

      if (!map.getSource(sourceId)) {
        if (this.imageLoader && !shouldMultiply) {
          map.addSource(sourceId, {
            type: "image",
            coordinates,
          });
          this.scheduleImageDecode(map, layer.id, sourceId, imageUrl, coordinates);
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
            layout: { visibility: "visible" },
            paint: {
              "raster-opacity": opacity,
              "raster-fade-duration": 0,
            },
          },
          beforeId,
        );
      }
      const entry: OwnedUnifiedEntry = {
        layerId: layer.id,
        renderKind: layer.renderKind,
        origin: layer.origin,
        sourceId,
        mapLayerIds: [baseLayerId],
        beforeAnchorId,
        sourceSignature,
        projection,
        blendKey,
        rasterStyleKey,
        lastVisibility: "visible",
        lastOpacity: opacity,
      };
      if (shouldMultiply && matchedHillshade && fgBounds) {
        this.applyMultiplyComposite(
          map,
          entry,
          imageUrl,
          coordinates,
          fgBounds,
          matchedHillshade,
          opacity,
        );
      }
      return entry;
    }

    if (payload.renderKind === "aoi_outline") {
      const fillId = `${baseLayerId}-aoi-fill`;
      const casingId = `${baseLayerId}-aoi-casing`;
      const outlineId = `${baseLayerId}-aoi-outline`;
      const strokeColor = layer.style.strokeColor ?? AOI_BOUNDARY_SSOT.outlineColor;
      const strokeWidth = layer.style.strokeWidth ?? AOI_BOUNDARY_SSOT.outlineWidth;
      const geojson = buildAoiGeoJson(payload, layer.bbox, projection, layer.metadata?.preserveWorldCopy === true);
      const aoiVisibility: "visible" | "none" = hideAoiLayers ? "none" : "visible";

      if (!map.getSource(sourceId)) {
        map.addSource(sourceId, {
          type: "geojson",
          data: geojson,
        });
      }
      // Hollow AOI invariant: fill-opacity MUST stay 0 regardless of style overrides.
      if (!map.getLayer(fillId)) {
        map.addLayer(
          {
            id: fillId,
            type: "fill",
            source: sourceId,
            layout: { visibility: aoiVisibility },
            paint: {
              "fill-color": AOI_BOUNDARY_SSOT.fillColor,
              "fill-opacity": 0,
            },
          },
          beforeId,
        );
      }
      if (!map.getLayer(casingId)) {
        map.addLayer(
          {
            id: casingId,
            type: "line",
            source: sourceId,
            layout: {
              visibility: aoiVisibility,
              "line-join": AOI_BOUNDARY_SSOT.lineJoin,
              "line-cap": AOI_BOUNDARY_SSOT.lineCap,
            },
            paint: {
              "line-color": AOI_BOUNDARY_SSOT.casingColor,
              "line-width": AOI_BOUNDARY_SSOT.casingWidth,
              "line-opacity": AOI_BOUNDARY_SSOT.casingOpacity * opacity,
            },
          },
          beforeId,
        );
      }
      if (!map.getLayer(outlineId)) {
        map.addLayer(
          {
            id: outlineId,
            type: "line",
            source: sourceId,
            layout: {
              visibility: aoiVisibility,
              "line-join": AOI_BOUNDARY_SSOT.lineJoin,
              "line-cap": AOI_BOUNDARY_SSOT.lineCap,
            },
            paint: {
              "line-color": strokeColor,
              "line-width": strokeWidth,
              "line-opacity": opacity,
            },
          },
          beforeId,
        );
      }
      return {
        layerId: layer.id,
        renderKind: layer.renderKind,
        origin: layer.origin,
        sourceId,
        mapLayerIds: [fillId, casingId, outlineId],
        beforeAnchorId,
        sourceSignature,
        projection,
        geojsonDataRef: payload.geojson,
        lastVisibility: aoiVisibility,
        lastOpacity: opacity,
        lastStyleSignature: `${strokeColor}|${strokeWidth}|${opacity}`,
      };
    }

    if (payload.renderKind === "geojson_vector") {
      return this.mountGeoJsonVectorEntry(
        map,
        layer,
        payload,
        sourceId,
        baseLayerId,
        beforeAnchorId,
        beforeId,
        sourceSignature,
        projection,
        opacity,
      );
    }

    if (payload.renderKind === "pmtiles_vector") {
      return this.mountPmTilesEntry(
        map,
        layer,
        payload,
        sourceId,
        baseLayerId,
        beforeAnchorId,
        beforeId,
        sourceSignature,
        projection,
        opacity,
      );
    }

    return null;
  }

  private mountRasterTileEntry(
    map: UnifiedMapLibreTarget,
    layer: UnifiedMapLayer,
    payload: XyzTilePayload,
    sourceId: string,
    baseLayerId: string,
    beforeAnchorId: MapLayerAnchorId,
    beforeId: string | undefined,
    sourceSignature: string,
    projection: MapLibreProjectionType,
    opacity: number,
  ): OwnedUnifiedEntry | null {
    if (!payload.tileUrlTemplate) return null;
    const sourceDef: Record<string, unknown> = {
      type: "raster",
      tiles: [payload.tileUrlTemplate],
      tileSize: payload.tileSize ?? 256,
      minzoom: payload.minZoom ?? 0,
      maxzoom: payload.maxZoom ?? 22,
    };
    if (Array.isArray(payload.bounds) && payload.bounds.length === 4) {
      const [w, s, e, n] = payload.bounds;
      sourceDef.bounds = [
        w,
        Math.max(-85.051129, Math.min(85.051129, s)),
        e,
        Math.max(-85.051129, Math.min(85.051129, n)),
      ];
    }
    if (payload.attribution) sourceDef.attribution = payload.attribution;
    if (!map.getSource(sourceId)) {
      map.addSource(sourceId, sourceDef);
    }
    if (!map.getLayer(baseLayerId)) {
      map.addLayer(
        {
          id: baseLayerId,
          type: "raster",
          source: sourceId,
          layout: { visibility: "visible" },
          paint: {
            "raster-opacity": opacity,
            "raster-fade-duration": 0,
          },
        },
        beforeId,
      );
    }
    const rasterStyleKey = this.trackRasterStyleMeta(layer);
    return {
      layerId: layer.id,
      renderKind: layer.renderKind,
      origin: layer.origin,
      sourceId,
      mapLayerIds: [baseLayerId],
      beforeAnchorId,
      sourceSignature,
      projection,
      rasterStyleKey,
      lastVisibility: "visible",
      lastOpacity: opacity,
    };
  }

  private mountGeoJsonVectorEntry(
    map: UnifiedMapLibreTarget,
    layer: UnifiedMapLayer,
    payload: GeoJsonVectorPayload,
    sourceId: string,
    baseLayerId: string,
    beforeAnchorId: MapLayerAnchorId,
    beforeId: string | undefined,
    sourceSignature: string,
    projection: MapLibreProjectionType,
    opacity: number,
  ): OwnedUnifiedEntry {
    const isFootprint = layer.origin === "search_footprint";
    const fillId = `${baseLayerId}-fill`;
    const casingId = `${baseLayerId}-casing`;
    const hoverHaloId = `${baseLayerId}-hover-halo`;
    const lineId = `${baseLayerId}-line`;
    const lineDashedId = `${baseLayerId}-line-dashed`;
    const pointId = `${baseLayerId}-point`;
    const fillColor = layer.style.fillColor ?? DEFAULT_VECTOR_FILL_COLOR;
    const strokeColor =
      layer.style.strokeColor ??
      (isFootprint ? DEFAULT_FOOTPRINT_STROKE_COLOR : DEFAULT_VECTOR_STROKE_COLOR);
    const strokeWidth =
      layer.style.strokeWidth ??
      (isFootprint ? DEFAULT_FOOTPRINT_STROKE_WIDTH : DEFAULT_VECTOR_STROKE_WIDTH);
    const rawFillOpacity = layer.style.fillOpacity ?? (isFootprint ? 0 : DEFAULT_VECTOR_FILL_OPACITY);
    const fillOpacity = clampOpacity(rawFillOpacity * opacity);
    const pointRadius = layer.style.pointRadius ?? DEFAULT_VECTOR_POINT_RADIUS;
    const dashArray = extractMetaDashArray(layer);
    const casingColor =
      typeof layer.metadata?.casingColor === "string" ? layer.metadata.casingColor : null;
    const casingWidth =
      typeof layer.metadata?.casingWidth === "number" ? layer.metadata.casingWidth : null;
    const casingOpacity =
      typeof layer.metadata?.casingOpacity === "number" ? layer.metadata.casingOpacity : 1;

    if (!map.getSource(sourceId)) {
      const srcSpec: Record<string, unknown> = {
        type: "geojson",
        data: normalizeVectorGeoJson(payload.data, { preserveWorldCopy: layer.metadata?.preserveWorldCopy === true }),
      };
      if (isFootprint) {
        srcSpec.promoteId = "sceneId";
      }
      map.addSource(sourceId, srcSpec);
    }
    if (!map.getLayer(fillId)) {
      map.addLayer(
        {
          id: fillId,
          type: "fill",
          source: sourceId,
          filter: ["in", ["geometry-type"], ["literal", ["Polygon", "MultiPolygon"]]],
          layout: { visibility: "visible" },
          paint: {
            "fill-color": fillColor,
            "fill-opacity": fillOpacity,
          },
        },
        beforeId,
      );
    }
    const mountedLayerIds: string[] = [fillId];
    if (casingColor && casingWidth !== null && casingWidth > 0) {
      if (!map.getLayer(casingId)) {
        map.addLayer(
          {
            id: casingId,
            type: "line",
            source: sourceId,
            layout: { visibility: "visible", "line-join": "round", "line-cap": "round" },
            paint: {
              "line-color": casingColor,
              "line-width": casingWidth,
              "line-opacity": clampOpacity(casingOpacity * opacity),
            },
          },
          beforeId,
        );
      }
      mountedLayerIds.push(casingId);
    }
    const footprintLinePaint = isFootprint
      ? buildFootprintLinePaint(strokeColor, strokeWidth, opacity)
      : null;
    if (isFootprint && footprintLinePaint) {
      if (!map.getLayer(hoverHaloId)) {
        map.addLayer(
          {
            id: hoverHaloId,
            type: "line",
            source: sourceId,
            layout: { visibility: "visible", "line-join": "round", "line-cap": "round" },
            paint: {
              "line-color": DEFAULT_FOOTPRINT_HOVER_COLOR,
              "line-width": 7,
              "line-opacity": footprintLinePaint.hoverHaloOpacity,
            },
          },
          beforeId,
        );
      }
      mountedLayerIds.push(hoverHaloId);
    }
    if (!map.getLayer(lineId)) {
      const linePaint: Record<string, unknown> = {
        "line-color": footprintLinePaint ? footprintLinePaint.lineColor : strokeColor,
        "line-width": footprintLinePaint ? footprintLinePaint.lineWidth : strokeWidth,
        "line-opacity": footprintLinePaint ? footprintLinePaint.lineOpacity : opacity,
      };
      if (dashArray) {
        linePaint["line-dasharray"] = dashArray;
      }
      const lineSpec: Record<string, unknown> = {
        id: lineId,
        type: "line",
        source: sourceId,
        layout: { visibility: "visible" },
        paint: linePaint,
      };
      if (isFootprint && !dashArray) {
        lineSpec.filter = ["!", ["boolean", ["get", "isContinentalPass"], false]];
      }
      map.addLayer(lineSpec, beforeId);
    }
    mountedLayerIds.push(lineId);
    if (isFootprint && footprintLinePaint && !dashArray) {
      if (!map.getLayer(lineDashedId)) {
        map.addLayer(
          {
            id: lineDashedId,
            type: "line",
            source: sourceId,
            filter: ["boolean", ["get", "isContinentalPass"], false],
            layout: { visibility: "visible" },
            paint: {
              "line-color": footprintLinePaint.lineColor,
              "line-width": footprintLinePaint.dashedLineWidth,
              "line-opacity": footprintLinePaint.dashedLineOpacity,
              "line-dasharray": [5, 4],
            },
          },
          beforeId,
        );
      }
      mountedLayerIds.push(lineDashedId);
    }
    const pointStyles = extractMetaPointStyles(layer);
    const labelStyle = extractMetaLabelStyle(layer);
    const pointColorExpr = buildKindMatchExpression(pointStyles, (s) => s.color, fillColor);
    const pointRadiusExpr = buildKindMatchExpression(pointStyles, (s) => s.radius, pointRadius);
    const pointStrokeColorExpr = buildKindMatchExpression(
      pointStyles,
      (s) => s.strokeColor ?? strokeColor,
      strokeColor,
    );
    const pointStrokeWidthExpr = buildKindMatchExpression(
      pointStyles,
      (s) => s.strokeWidth ?? 1.5,
      1.5,
    );
    const labelId = `${baseLayerId}-label`;
    if (!map.getLayer(pointId)) {
      map.addLayer(
        {
          id: pointId,
          type: "circle",
          source: sourceId,
          filter: ["in", ["geometry-type"], ["literal", ["Point", "MultiPoint"]]],
          layout: { visibility: "visible" },
          paint: {
            "circle-radius": pointRadiusExpr,
            "circle-color": pointColorExpr,
            "circle-stroke-color": pointStrokeColorExpr,
            "circle-stroke-width": pointStrokeWidthExpr,
            "circle-opacity": opacity,
            "circle-stroke-opacity": opacity,
          },
        },
        beforeId,
      );
    }
    mountedLayerIds.push(pointId);
    if (labelStyle) {
      const labelFilter =
        labelStyle.kinds && labelStyle.kinds.length > 0
          ? [
              "all",
              ["in", ["geometry-type"], ["literal", ["Point", "MultiPoint"]]],
              ["in", ["get", "kind"], ["literal", [...labelStyle.kinds]]],
            ]
          : ["in", ["geometry-type"], ["literal", ["Point", "MultiPoint"]]];
      if (!map.getLayer(labelId)) {
        map.addLayer(
          {
            id: labelId,
            type: "symbol",
            source: sourceId,
            filter: labelFilter,
            layout: {
              visibility: "visible",
              "text-field": ["to-string", ["get", labelStyle.field]],
              "text-size": labelStyle.size ?? 11,
              "text-offset": [...(labelStyle.offset ?? [0, -1.25])],
              "text-anchor": "bottom",
              "text-allow-overlap": true,
              "text-ignore-placement": true,
            },
            paint: {
              "text-color": labelStyle.color,
              "text-halo-color": labelStyle.haloColor ?? INSAR_PREVIEW_PALETTE.pinnedStroke,
              "text-halo-width": 2.2,
              "text-halo-blur": 0.5,
              "text-opacity": opacity,
            },
          },
          beforeId,
        );
      }
      mountedLayerIds.push(labelId);
    }
    return {
      layerId: layer.id,
      renderKind: layer.renderKind,
      origin: layer.origin,
      sourceId,
      mapLayerIds: mountedLayerIds,
      beforeAnchorId,
      sourceSignature,
      projection,
      geojsonDataRef: payload.data,
      lastVisibility: "visible",
      lastOpacity: opacity,
      lastStyleSignature: `${fillColor}|${strokeColor}|${strokeWidth}|${fillOpacity}|${pointRadius}|${opacity}|${dashArray?.join(",") ?? ""}|${casingColor ?? ""}|${casingWidth ?? ""}|${casingOpacity}|${JSON.stringify(pointStyles ?? null)}|${JSON.stringify(labelStyle ?? null)}`,
    };
  }

  private mountPmTilesEntry(
    map: UnifiedMapLibreTarget,
    layer: UnifiedMapLayer,
    payload: PmTilesVectorPayload,
    sourceId: string,
    baseLayerId: string,
    beforeAnchorId: MapLayerAnchorId,
    beforeId: string | undefined,
    sourceSignature: string,
    projection: MapLibreProjectionType,
    opacity: number,
  ): OwnedUnifiedEntry | null {
    if (!payload.pmtilesUrl) return null;

    if (isRasterPmTilesTemplate(payload)) {
      const sourceDef: Record<string, unknown> = {
        type: "raster",
        tiles: [payload.pmtilesUrl],
        tileSize: 256,
        minzoom: payload.minZoom ?? 0,
        maxzoom: payload.maxZoom ?? 22,
      };
      if (Array.isArray(payload.bounds) && payload.bounds.length === 4) {
        const [w, s, e, n] = payload.bounds;
        sourceDef.bounds = [
          w,
          Math.max(-85.051129, Math.min(85.051129, s)),
          e,
          Math.max(-85.051129, Math.min(85.051129, n)),
        ];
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
            layout: { visibility: "visible" },
            paint: {
              "raster-opacity": opacity,
              "raster-fade-duration": 0,
            },
          },
          beforeId,
        );
      }
      return {
        layerId: layer.id,
        renderKind: layer.renderKind,
        origin: layer.origin,
        sourceId,
        mapLayerIds: [baseLayerId],
        beforeAnchorId,
        sourceSignature,
        projection,
        lastVisibility: "visible",
        lastOpacity: opacity,
      };
    }

    // MapLibre strictly requires `source-layer` on every vector tile layer.
    // Validate before calling `addSource` so missing metadata never orphans a source.
    const sourceLayer = typeof payload.sourceLayer === "string" ? payload.sourceLayer.trim() : "";
    if (!sourceLayer) return null;

    const sourceDef: Record<string, unknown> = {
      type: "vector",
      url: payload.pmtilesUrl,
    };
    if (Array.isArray(payload.bounds) && payload.bounds.length === 4) {
      const [w, s, e, n] = payload.bounds;
      sourceDef.bounds = [
        w,
        Math.max(-85.051129, Math.min(85.051129, s)),
        e,
        Math.max(-85.051129, Math.min(85.051129, n)),
      ];
    }
    if (typeof payload.minZoom === "number") sourceDef.minzoom = payload.minZoom;
    if (typeof payload.maxZoom === "number") sourceDef.maxzoom = payload.maxZoom;
    if (!map.getSource(sourceId)) {
      map.addSource(sourceId, sourceDef);
    }

    const fillId = `${baseLayerId}-fill`;
    const lineId = `${baseLayerId}-line`;
    const pointId = `${baseLayerId}-point`;
    const fillColor = layer.style.fillColor ?? DEFAULT_VECTOR_FILL_COLOR;
    const strokeColor = layer.style.strokeColor ?? DEFAULT_VECTOR_STROKE_COLOR;
    const strokeWidth = layer.style.strokeWidth ?? DEFAULT_VECTOR_STROKE_WIDTH;
    const fillOpacity = clampOpacity((layer.style.fillOpacity ?? DEFAULT_VECTOR_FILL_OPACITY) * opacity);
    const pointRadius = layer.style.pointRadius ?? DEFAULT_VECTOR_POINT_RADIUS;
    const sourceLayerProp = { "source-layer": sourceLayer };

    if (!map.getLayer(fillId)) {
      map.addLayer(
        {
          id: fillId,
          type: "fill",
          source: sourceId,
          ...sourceLayerProp,
          filter: ["in", ["geometry-type"], ["literal", ["Polygon", "MultiPolygon"]]],
          layout: { visibility: "visible" },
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
          ...sourceLayerProp,
          layout: { visibility: "visible" },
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
          ...sourceLayerProp,
          filter: ["in", ["geometry-type"], ["literal", ["Point", "MultiPoint"]]],
          layout: { visibility: "visible" },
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
      layerId: layer.id,
      renderKind: layer.renderKind,
      origin: layer.origin,
      sourceId,
      mapLayerIds: [fillId, lineId, pointId],
      beforeAnchorId,
      sourceSignature,
      projection,
      lastVisibility: "visible",
      lastOpacity: opacity,
      lastStyleSignature: `${fillColor}|${strokeColor}|${strokeWidth}|${fillOpacity}|${pointRadius}|${opacity}`,
    };
  }

  private updateExistingEntry(
    map: UnifiedMapLibreTarget,
    entry: OwnedUnifiedEntry,
    layer: UnifiedMapLayer,
    projection: MapLibreProjectionType,
    activeHillshades: readonly ActiveHillshadeCandidate[],
    projectionChanged: boolean,
    hideAoiLayers = false,
  ): void {
    const opacity = clampOpacity(layer.style.opacity);
    const payload = layer.payload;

    if (payload.renderKind === "terrain_dem") {
      entry.projection = projection;
      return;
    }

    if (
      payload.renderKind === "xyz_tile" ||
      payload.renderKind === "cog_image" ||
      payload.renderKind === "hillshade_mdow" ||
      (payload.renderKind === "pmtiles_vector" && entry.mapLayerIds.length === 1)
    ) {
      const mapLayerId = entry.mapLayerIds[0];
      if (mapLayerId && entry.lastOpacity !== opacity) {
        map.setPaintProperty(mapLayerId, "raster-opacity", opacity);
        entry.lastOpacity = opacity;
      }
      if (mapLayerId && entry.lastVisibility !== "visible") {
        map.setLayoutProperty(mapLayerId, "visibility", "visible");
        entry.lastVisibility = "visible";
      }
      if (payload.renderKind !== "pmtiles_vector") {
        entry.rasterStyleKey = this.trackRasterStyleMeta(layer, entry.rasterStyleKey);
      }
      if (
        (payload.renderKind === "cog_image" || payload.renderKind === "hillshade_mdow") &&
        !payload.tileUrlTemplate &&
        projectionChanged
      ) {
        const coords = extractLayerImageCoords(payload);
        const src = map.getSource(entry.sourceId) as
          | { setCoordinates?: (c: unknown) => void }
          | undefined;
        if (coords && src?.setCoordinates) {
          src.setCoordinates(coords);
        }
      }
      if (payload.renderKind === "cog_image" && !payload.tileUrlTemplate && payload.imageUrl) {
        const fgBounds = isValidBboxTuple(payload.bounds)
          ? payload.bounds
          : isValidBboxTuple(layer.bbox)
            ? layer.bbox
            : null;
        const matchedHillshade =
          layer.style.blendMode === "multiply"
            ? resolveOverlappingHillshade(fgBounds, activeHillshades)
            : null;
        const shouldMultiply = matchedHillshade !== null && fgBounds !== null;
        const nextBlendKey = shouldMultiply
          ? `multiply:${matchedHillshade.imageUrl}:${matchedHillshade.bounds.join(",")}`
          : "normal";
        if ((entry.blendKey ?? "normal") !== nextBlendKey) {
          entry.blendKey = nextBlendKey;
          const coords = extractLayerImageCoords(payload);
          if (coords) {
            if (shouldMultiply && matchedHillshade && fgBounds) {
              this.applyMultiplyComposite(
                map,
                entry,
                payload.imageUrl,
                coords,
                fgBounds,
                matchedHillshade,
                opacity,
              );
            } else {
              this.restoreOriginalImage(map, entry, payload.imageUrl, coords, opacity);
            }
          }
        }
      }
      entry.projection = projection;
      return;
    }

    if (payload.renderKind === "aoi_outline") {
      const [fillId, casingId, outlineId] = entry.mapLayerIds;
      const strokeColor = layer.style.strokeColor ?? AOI_BOUNDARY_SSOT.outlineColor;
      const strokeWidth = layer.style.strokeWidth ?? AOI_BOUNDARY_SSOT.outlineWidth;
      const aoiVisibility: "visible" | "none" = hideAoiLayers ? "none" : "visible";
      const sig = `${strokeColor}|${strokeWidth}|${opacity}`;
      if (entry.geojsonDataRef !== payload.geojson || entry.projection !== projection) {
        const src = map.getSource(entry.sourceId) as { setData?: (d: unknown) => void } | undefined;
        src?.setData?.(buildAoiGeoJson(payload, layer.bbox, projection, layer.metadata?.preserveWorldCopy === true));
        entry.geojsonDataRef = payload.geojson;
      }
      if (entry.lastVisibility !== aoiVisibility) {
        for (const id of entry.mapLayerIds) {
          if (map.getLayer(id)) {
            map.setLayoutProperty(id, "visibility", aoiVisibility);
          }
        }
        entry.lastVisibility = aoiVisibility;
      }
      if (entry.lastStyleSignature !== sig) {
        if (fillId) map.setPaintProperty(fillId, "fill-opacity", 0);
        if (casingId) {
          map.setPaintProperty(
            casingId,
            "line-opacity",
            AOI_BOUNDARY_SSOT.casingOpacity * opacity,
          );
        }
        if (outlineId) {
          map.setPaintProperty(outlineId, "line-color", strokeColor);
          map.setPaintProperty(outlineId, "line-width", strokeWidth);
          map.setPaintProperty(outlineId, "line-opacity", opacity);
        }
        entry.lastStyleSignature = sig;
        entry.lastOpacity = opacity;
      }
      entry.projection = projection;
      return;
    }

    if (payload.renderKind === "geojson_vector" || payload.renderKind === "pmtiles_vector") {
      if (payload.renderKind === "geojson_vector" && entry.geojsonDataRef !== payload.data) {
        const src = map.getSource(entry.sourceId) as { setData?: (d: unknown) => void } | undefined;
        src?.setData?.(normalizeVectorGeoJson(payload.data, { preserveWorldCopy: layer.metadata?.preserveWorldCopy === true }));
        entry.geojsonDataRef = payload.data;
      }
      const isFootprint = layer.origin === "search_footprint";
      const fillColor = layer.style.fillColor ?? DEFAULT_VECTOR_FILL_COLOR;
      const strokeColor =
        layer.style.strokeColor ??
        (isFootprint ? DEFAULT_FOOTPRINT_STROKE_COLOR : DEFAULT_VECTOR_STROKE_COLOR);
      const strokeWidth =
        layer.style.strokeWidth ??
        (isFootprint ? DEFAULT_FOOTPRINT_STROKE_WIDTH : DEFAULT_VECTOR_STROKE_WIDTH);
      const rawFillOpacity =
        layer.style.fillOpacity ?? (isFootprint ? 0 : DEFAULT_VECTOR_FILL_OPACITY);
      const fillOpacity = clampOpacity(rawFillOpacity * opacity);
      const pointRadius = layer.style.pointRadius ?? DEFAULT_VECTOR_POINT_RADIUS;
      const dashArray = extractMetaDashArray(layer);
      const casingColor =
        typeof layer.metadata?.casingColor === "string" ? layer.metadata.casingColor : null;
      const casingWidth =
        typeof layer.metadata?.casingWidth === "number" ? layer.metadata.casingWidth : null;
      const casingOpacity =
        typeof layer.metadata?.casingOpacity === "number" ? layer.metadata.casingOpacity : 1;
      const pointStyles = extractMetaPointStyles(layer);
      const labelStyle = extractMetaLabelStyle(layer);
      const sig = `${fillColor}|${strokeColor}|${strokeWidth}|${fillOpacity}|${pointRadius}|${opacity}|${dashArray?.join(",") ?? ""}|${casingColor ?? ""}|${casingWidth ?? ""}|${casingOpacity}|${JSON.stringify(pointStyles ?? null)}|${JSON.stringify(labelStyle ?? null)}`;
      if (entry.lastStyleSignature !== sig) {
        const fillId = entry.mapLayerIds.find((id) => id.endsWith("-fill"));
        const casingId = entry.mapLayerIds.find((id) => id.endsWith("-casing"));
        const hoverHaloId = entry.mapLayerIds.find((id) => id.endsWith("-hover-halo"));
        const lineId = entry.mapLayerIds.find((id) => id.endsWith("-line"));
        const lineDashedId = entry.mapLayerIds.find((id) => id.endsWith("-line-dashed"));
        const pointId = entry.mapLayerIds.find((id) => id.endsWith("-point"));
        const labelId = entry.mapLayerIds.find((id) => id.endsWith("-label"));
        const footprintLinePaint = isFootprint
          ? buildFootprintLinePaint(strokeColor, strokeWidth, opacity)
          : null;
        if (fillId) {
          map.setPaintProperty(fillId, "fill-color", fillColor);
          map.setPaintProperty(fillId, "fill-opacity", fillOpacity);
        }
        if (casingId && casingColor && casingWidth !== null) {
          map.setPaintProperty(casingId, "line-color", casingColor);
          map.setPaintProperty(casingId, "line-width", casingWidth);
          map.setPaintProperty(casingId, "line-opacity", clampOpacity(casingOpacity * opacity));
        }
        if (hoverHaloId && footprintLinePaint) {
          map.setPaintProperty(hoverHaloId, "line-color", DEFAULT_FOOTPRINT_HOVER_COLOR);
          map.setPaintProperty(hoverHaloId, "line-width", 7);
          map.setPaintProperty(hoverHaloId, "line-opacity", footprintLinePaint.hoverHaloOpacity);
        }
        if (lineId) {
          if (footprintLinePaint) {
            map.setPaintProperty(lineId, "line-color", footprintLinePaint.lineColor);
            map.setPaintProperty(lineId, "line-width", footprintLinePaint.lineWidth);
            map.setPaintProperty(lineId, "line-opacity", footprintLinePaint.lineOpacity);
          } else {
            map.setPaintProperty(lineId, "line-color", strokeColor);
            map.setPaintProperty(lineId, "line-width", strokeWidth);
            map.setPaintProperty(lineId, "line-opacity", opacity);
          }
          if (dashArray) {
            map.setPaintProperty(lineId, "line-dasharray", dashArray);
          } else {
            map.setPaintProperty(lineId, "line-dasharray", undefined);
          }
        }
        if (lineDashedId && footprintLinePaint) {
          map.setPaintProperty(lineDashedId, "line-color", footprintLinePaint.lineColor);
          map.setPaintProperty(lineDashedId, "line-width", footprintLinePaint.dashedLineWidth);
          map.setPaintProperty(lineDashedId, "line-opacity", footprintLinePaint.dashedLineOpacity);
        }
        if (pointId) {
          map.setPaintProperty(pointId, "circle-radius", buildKindMatchExpression(pointStyles, (s) => s.radius, pointRadius));
          map.setPaintProperty(pointId, "circle-color", buildKindMatchExpression(pointStyles, (s) => s.color, fillColor));
          map.setPaintProperty(pointId, "circle-stroke-color", buildKindMatchExpression(pointStyles, (s) => s.strokeColor ?? strokeColor, strokeColor));
          map.setPaintProperty(pointId, "circle-stroke-width", buildKindMatchExpression(pointStyles, (s) => s.strokeWidth ?? 1.5, 1.5));
          map.setPaintProperty(pointId, "circle-opacity", opacity);
          map.setPaintProperty(pointId, "circle-stroke-opacity", opacity);
        }
        if (labelId && labelStyle) {
          map.setPaintProperty(labelId, "text-color", labelStyle.color);
          map.setPaintProperty(labelId, "text-halo-color", labelStyle.haloColor ?? INSAR_PREVIEW_PALETTE.pinnedStroke);
          map.setPaintProperty(labelId, "text-opacity", opacity);
        }
        entry.lastStyleSignature = sig;
        entry.lastOpacity = opacity;
      }
      entry.projection = projection;
    }
  }

  private scheduleImageDecode(
    map: UnifiedMapLibreTarget,
    layerId: string,
    sourceId: string,
    imageUrl: string,
    coordinates: [[number, number], [number, number], [number, number], [number, number]],
  ): void {
    if (!this.imageLoader) return;
    const epoch = this.styleEpoch;
    this.nextImageToken += 1;
    const token = this.nextImageToken;
    this.imageLoadTokens.set(layerId, token);
    void this.imageLoader(imageUrl)
      .then((loaded) => {
        if (
          epoch !== this.styleEpoch ||
          this.imageLoadTokens.get(layerId) !== token ||
          !this.owned.has(layerId)
        ) {
          return;
        }
        const liveSource = map.getSource(sourceId) as
          | { updateImage?: (update: { image: unknown; coordinates?: unknown }) => void }
          | undefined;
        liveSource?.updateImage?.({ image: loaded, coordinates });
      })
      .catch(() => {
        if (
          epoch !== this.styleEpoch ||
          this.imageLoadTokens.get(layerId) !== token ||
          !this.owned.has(layerId)
        ) {
          return;
        }
        this.onImageOverlayError?.(layerId);
      });
  }

  private applyImageUpdate(
    map: UnifiedMapLibreTarget,
    entry: OwnedUnifiedEntry,
    coordinates: [[number, number], [number, number], [number, number], [number, number]],
    update: MultiplyCompositeResult,
    opacity: number,
  ): void {
    const liveSource = map.getSource(entry.sourceId) as
      | { updateImage?: (opts: { url?: string; image?: unknown; coordinates?: unknown }) => void }
      | undefined;
    if (liveSource?.updateImage) {
      liveSource.updateImage({
        ...(update.url !== undefined ? { url: update.url } : {}),
        ...(update.image !== undefined ? { image: update.image } : {}),
        coordinates,
      });
      return;
    }
    if (update.url === undefined) return;
    const baseLayerId = entry.mapLayerIds[0];
    const beforeId = map.getLayer(entry.beforeAnchorId) ? entry.beforeAnchorId : undefined;
    try {
      if (baseLayerId && map.getLayer(baseLayerId)) map.removeLayer(baseLayerId);
      if (map.getSource(entry.sourceId)) map.removeSource(entry.sourceId);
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
            layout: { visibility: "visible" },
            paint: { "raster-opacity": opacity, "raster-fade-duration": 0 },
          },
          beforeId,
        );
      }
    } catch {
      // Ignore teardown races.
    }
  }

  private restoreOriginalImage(
    map: UnifiedMapLibreTarget,
    entry: OwnedUnifiedEntry,
    imageUrl: string,
    coordinates: [[number, number], [number, number], [number, number], [number, number]],
    opacity: number,
  ): void {
    const epoch = this.styleEpoch;
    this.nextImageToken += 1;
    const token = this.nextImageToken;
    this.imageLoadTokens.set(entry.layerId, token);
    if (this.imageLoader) {
      void this.imageLoader(imageUrl)
        .then((loaded) => {
          if (
            epoch !== this.styleEpoch ||
            this.imageLoadTokens.get(entry.layerId) !== token ||
            !this.owned.has(entry.layerId)
          ) {
            return;
          }
          this.applyImageUpdate(map, entry, coordinates, { image: loaded }, opacity);
        })
        .catch(() => {
          // Non-fatal restore error.
        });
      return;
    }
    this.applyImageUpdate(map, entry, coordinates, { url: imageUrl }, opacity);
  }

  private applyMultiplyComposite(
    map: UnifiedMapLibreTarget,
    entry: OwnedUnifiedEntry,
    foregroundUrl: string,
    coordinates: [[number, number], [number, number], [number, number], [number, number]],
    foregroundBounds: BboxTuple,
    hillshade: ActiveHillshadeCandidate,
    opacity: number,
  ): void {
    const epoch = this.styleEpoch;
    this.nextImageToken += 1;
    const token = this.nextImageToken;
    this.imageLoadTokens.set(entry.layerId, token);
    const compositor =
      this.multiplyCompositor ?? ((params) => this.defaultCompositeMultiply(params));
    void compositor({
      foregroundUrl,
      hillshadeUrl: hillshade.imageUrl,
      foregroundBounds,
      hillshadeBounds: hillshade.bounds,
    })
      .then((result) => {
        if (
          !result ||
          epoch !== this.styleEpoch ||
          this.imageLoadTokens.get(entry.layerId) !== token ||
          !this.owned.has(entry.layerId)
        ) {
          return;
        }
        this.applyImageUpdate(map, entry, coordinates, result, opacity);
      })
      .catch(() => {
        // Leave original image source intact on blend failure.
      });
  }

  private async defaultCompositeMultiply(
    params: UnifiedMultiplyParams,
  ): Promise<MultiplyCompositeResult | null> {
    try {
      if (!isValidBboxTuple(params.foregroundBounds) || !isValidBboxTuple(params.hillshadeBounds)) {
        return null;
      }
      if (!boundsOverlap(params.foregroundBounds, params.hillshadeBounds)) {
        return null;
      }
      const load = this.imageLoader ?? loadBrowserImage;
      const [fgImg, hsImg] = await Promise.all([
        load(params.foregroundUrl),
        load(params.hillshadeUrl),
      ]);
      if (!fgImg || !hsImg) return null;
      const fg = fgImg as {
        naturalWidth?: number;
        naturalHeight?: number;
        width?: number;
        height?: number;
      };
      const hs = hsImg as {
        naturalWidth?: number;
        naturalHeight?: number;
        width?: number;
        height?: number;
      };
      const fgWidth = fg.naturalWidth || fg.width || 0;
      const fgHeight = fg.naturalHeight || fg.height || 0;
      const hsWidth = hs.naturalWidth || hs.width || 0;
      const hsHeight = hs.naturalHeight || hs.height || 0;
      if (fgWidth <= 0 || fgHeight <= 0 || hsWidth <= 0 || hsHeight <= 0) return null;

      const makeCanvas = (w: number, h: number): { canvas: any; isHtml: boolean } | null => {
        if (typeof document !== "undefined" && typeof document.createElement === "function") {
          const c = document.createElement("canvas");
          c.width = w;
          c.height = h;
          return { canvas: c, isHtml: true };
        }
        if (typeof OffscreenCanvas !== "undefined") {
          return { canvas: new OffscreenCanvas(w, h), isHtml: false };
        }
        return null;
      };

      const fgTarget = makeCanvas(fgWidth, fgHeight);
      const hsTarget = makeCanvas(hsWidth, hsHeight);
      if (!fgTarget || !hsTarget) return null;
      const fgCtx = typeof fgTarget.canvas.getContext === "function" ? fgTarget.canvas.getContext("2d") : null;
      const hsCtx = typeof hsTarget.canvas.getContext === "function" ? hsTarget.canvas.getContext("2d") : null;
      if (
        !fgCtx ||
        !hsCtx ||
        typeof fgCtx.getImageData !== "function" ||
        typeof fgCtx.putImageData !== "function" ||
        typeof hsCtx.getImageData !== "function"
      ) {
        return null;
      }

      fgCtx.clearRect(0, 0, fgWidth, fgHeight);
      fgCtx.drawImage(fgImg, 0, 0, fgWidth, fgHeight);
      const fgData = fgCtx.getImageData(0, 0, fgWidth, fgHeight);

      hsCtx.clearRect(0, 0, hsWidth, hsHeight);
      hsCtx.drawImage(hsImg, 0, 0, hsWidth, hsHeight);
      const hsData = hsCtx.getImageData(0, 0, hsWidth, hsHeight);

      const aligned = multiplyAlignedPixelBuffers({
        fgRgba: fgData.data,
        fgWidth,
        fgHeight,
        fgBounds: params.foregroundBounds,
        hsRgba: hsData.data,
        hsWidth,
        hsHeight,
        hsBounds: params.hillshadeBounds,
      });
      if (!aligned.applied) return null;

      const outData =
        typeof fgCtx.createImageData === "function"
          ? fgCtx.createImageData(fgWidth, fgHeight)
          : { data: aligned.data, width: fgWidth, height: fgHeight };
      if (outData.data && outData.data !== aligned.data) {
        outData.data.set(aligned.data);
      }
      fgCtx.putImageData(outData, 0, 0);

      if (fgTarget.isHtml && typeof fgTarget.canvas.toDataURL === "function") {
        return { url: fgTarget.canvas.toDataURL("image/png") };
      }
      if (typeof fgTarget.canvas.transferToImageBitmap === "function") {
        return { image: fgTarget.canvas.transferToImageBitmap() };
      }
      return { image: fgTarget.canvas };
    } catch {
      return null;
    }
  }

  /**
   * Moves owned layers bottom-to-top strictly beneath their planned anchor.
   * Skips redundant `moveLayer` calls when `map.getStyle().layers` already
   * satisfies the exact sequence and `force` is false.
   */
  private syncStackOrder(
    map: UnifiedMapLibreTarget,
    nativePlan: readonly RenderPlanEntry[],
    force: boolean,
  ): void {
    const byAnchor = new Map<MapLayerAnchorId, OwnedUnifiedEntry[]>();
    const passiveAoiEntries: OwnedUnifiedEntry[] = [];
    for (const item of nativePlan) {
      const entry = this.owned.get(item.layer.id);
      if (!entry || entry.mapLayerIds.length === 0) continue;
      // Hollow passive AOI layers sit strictly below catalog footprints (only edit handles occupy ANCHOR_AOI_TOP).
      if (item.layer.origin === "aoi_boundary" || item.layer.renderKind === "aoi_outline") {
        passiveAoiEntries.push(entry);
        continue;
      }
      const list = byAnchor.get(item.beforeAnchorId) ?? [];
      list.push(entry);
      byAnchor.set(item.beforeAnchorId, list);
    }
    if (passiveAoiEntries.length > 0) {
      const existingFootprints = byAnchor.get(ANCHOR_CATALOG_FOOTPRINTS) ?? [];
      byAnchor.set(ANCHOR_CATALOG_FOOTPRINTS, [...passiveAoiEntries, ...existingFootprints]);
    }

    const styleLayers =
      !force && typeof map.getStyle === "function" ? map.getStyle()?.layers : undefined;
    const indexOfLayer = Array.isArray(styleLayers)
      ? new Map(styleLayers.map((l, idx) => [l.id, idx]))
      : null;

    for (const [anchorId, entries] of byAnchor.entries()) {
      if (!map.getLayer(anchorId)) continue;
      const orderedIds: string[] = [];
      if (anchorId === ANCHOR_CATALOG_FOOTPRINTS) {
        // Inside ANCHOR_CATALOG_FOOTPRINTS: transparent hit-capture `-fill` < hollow passive AOI < visible footprint outlines/halos.
        const hitCaptureFills: string[] = [];
        const passiveAoiIds: string[] = [];
        const visibleFootprintIds: string[] = [];
        for (const entry of entries) {
          const isAoi = entry.origin === "aoi_boundary" || entry.renderKind === "aoi_outline";
          for (const mapLayerId of entry.mapLayerIds) {
            if (!map.getLayer(mapLayerId)) continue;
            if (isAoi) {
              passiveAoiIds.push(mapLayerId);
            } else if (mapLayerId.endsWith("-fill")) {
              hitCaptureFills.push(mapLayerId);
            } else {
              visibleFootprintIds.push(mapLayerId);
            }
          }
        }
        orderedIds.push(...hitCaptureFills, ...passiveAoiIds, ...visibleFootprintIds);
      } else {
        for (const entry of entries) {
          for (const mapLayerId of entry.mapLayerIds) {
            if (map.getLayer(mapLayerId)) orderedIds.push(mapLayerId);
          }
        }
      }
      if (orderedIds.length === 0) continue;

      if (indexOfLayer) {
        const anchorIdx = indexOfLayer.get(anchorId);
        const anchorPos = ANCHOR_ORDER_BOTTOM_UP.indexOf(anchorId);
        const prevAnchorId = anchorPos > 0 ? ANCHOR_ORDER_BOTTOM_UP[anchorPos - 1] : null;
        const lowerBoundIdx = prevAnchorId ? (indexOfLayer.get(prevAnchorId) ?? -1) : -1;
        if (anchorIdx !== undefined) {
          let prevIdx = lowerBoundIdx;
          let inOrder = true;
          for (const id of orderedIds) {
            const idx = indexOfLayer.get(id);
            if (idx === undefined || idx <= prevIdx || idx >= anchorIdx) {
              inOrder = false;
              break;
            }
            prevIdx = idx;
          }
          if (inOrder) continue;
        }
      }

      for (const id of orderedIds) {
        try {
          map.moveLayer(id, anchorId);
        } catch {
          // Ignore ordering errors during style teardown.
        }
      }
    }
  }
}
