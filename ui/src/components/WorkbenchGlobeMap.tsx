import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Feature, FeatureCollection } from "geojson";
import type { GeoJSONSource, ImageSource, Map as MapLibreMap } from "maplibre-gl";
import type { SceneHoverStore } from "@/lib/sceneHoverStore";
import type { Bbox } from "@/lib/bridge";
import { getDesktopShellBridge } from "@/lib/desktopShellBridge";
import { defaultMapFitReporter } from "@/shell/api/mapFitReporter";
import type { PlaceLabelMode } from "@/lib/mapPlaceLabels";
import { sampleMapLibreMetersPerPixel as computeMapLibreMetersPerPixel } from "@/lib/mapScale";
import { isUiSmokeMode, markUiSmoke } from "@/lib/uiSmoke";
import {
  type GlobeExternalVectorLayer,
  type GlobeExternalVectorPointStyle,
  type GlobeExtraVectorLayer,
  type GlobeGeeRasterLayer,
  type GlobeLayers,
  type GlobeLocalPmTilesLayer,
  type GlobeRasterOverlay,
  imageCoordinates,
  isSafeQuicklookOverlayBbox,
  rasterSourceId,
  unwrapDatelineGeometry,
} from "@/lib/spatial/globeLayers";
import {
  type MapLibreProjectionType,
} from "@/lib/spatial/globeProtocol";
import { GLOBE_ZOOM_CONFIG } from "@/lib/spatial/globeCamera";
import { resolveSceneFocusBbox } from "@/lib/nisarSubsetEstimate";
import { MAP_GENERAL_FOOTPRINT_COLOR } from "@/lib/sceneFootprintColor";
import {
  absNormalizedAngleDeg,
  computeSceneFocusCamera,
  resetMapNorth,
  safeMapPointerLonLat,
  snapMercatorNorthIfSkewed,
} from "@/lib/spatial/maplibreGuardrails";
import {
  AoiDrawStateMachine,
  AOI_FILL_LAYER_ID,
  AOI_LINE_CASING_LAYER_ID,
  AOI_LINE_LAYER_ID,
  AOI_MIDPOINTS_LAYER_ID,
  AOI_VERTICES_LAYER_ID,
  attachAoiDrawController,
  prepareAoiGeometryForProjection,
  type AoiInteractionMode,
  type AttachedAoiController,
} from "@/lib/spatial/aoiDrawController";
import { MapLibreSwipeController } from "@/lib/spatial/maplibreSwipeLayers";
import {
  loadMapLibreImage,
  loadMapLibreRuntime,
  MAP_DRAG_PAN_OPTIONS,
  type MapLibreRuntime,
} from "@/lib/spatial/maplibreRuntime";
import { SharedMapLibreView } from "@/components/map/SharedMapLibreView";
import type { MapLayerRecord } from "@/lib/mapLayers";
import type { UnifiedWorkspaceSnapshot } from "@/lib/mapLayers/unifiedTypes";
import { AOI_BOUNDARY_SSOT } from "@/lib/spatial/aoiStyle";
import {
  ANCHOR_AOI_TOP,
  ANCHOR_CATALOG_FOOTPRINTS,
  ANCHOR_RASTER_TOP,
  ANCHOR_SWIPE_CLIP,
  ANCHOR_VECTOR_TOP,
  ensureMapLayerAnchors,
} from "@/lib/spatial/mapLayerAnchors";
import {
  computeOrderedRasterLayerIds,
  makeReconcilerBaseLayerId,
  MapLayerReconciler,
} from "@/lib/spatial/mapLayerReconciler";
import {
  computeUnifiedBaseLayerId,
  computeUnifiedSourceId,
  ensureUnifiedAoiOnTop,
  isUnifiedMapLayerId,
  UnifiedMapLibreRenderer,
  type UnifiedRasterStyleMeta,
} from "@/lib/spatial/unifiedMapLibreRenderer";
import type { DeckOverlaySink } from "@/lib/spatial/deckOverlayBridge";
import {
  findMatchingVectorLayerSource,
  normalizeVectorFeatureProps,
  resolveOriginalVectorFeature,
  stripInternalVectorFeatureProps,
  VECTOR_FEATURE_INDEX_PROP,
} from "@/lib/spatial/vectorHitResolver";

export type GlobeRuntime = MapLibreRuntime;

export type GlobeZoomControls = {
  zoomIn: () => void;
  zoomOut: () => void;
  togglePitch: () => void;
  resetNorth: () => void;
  centerAt: (lng: number, lat: number) => void;
};

export type GlobeMapStatus = {
  center: [number, number];
  zoom: number;
  pitch: number;
  bearing: number;
  resolution: number;
  pointer?: [number, number] | null;
};

export const GLOBE_DRAG_PAN_OPTIONS = MAP_DRAG_PAN_OPTIONS;
export const loadGlobeImage = loadMapLibreImage;

const PMTILES_PROTOCOL_NAME = "eostage-pmtiles";
const UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID = "ui-smoke-local-tile-error";
const UI_SMOKE_LOCAL_TILE_ERROR_URL = "./__insar_studio_ui_smoke_missing_tile__/{z}/{x}/{y}.png";
const registeredPmTilesRuntimes = new WeakSet<object>();

function ensurePmTilesProtocol(runtime: MapLibreRuntime): void {
  const rt = runtime as unknown as {
    addProtocol?: (
      name: string,
      handler: (params: { url: string }) => Promise<{ data: ArrayBuffer }>,
    ) => void;
  };
  if (typeof rt.addProtocol !== "function" || registeredPmTilesRuntimes.has(runtime)) return;
  registeredPmTilesRuntimes.add(runtime);
  try {
    rt.addProtocol(PMTILES_PROTOCOL_NAME, async (params) => {
      const parsed = new URL(params.url.replace(`${PMTILES_PROTOCOL_NAME}://`, "https://pmtiles.local/"));
      const archiveId = parsed.searchParams.get("archiveId") ?? parsed.searchParams.get("path") ?? "";
      const z = Number(parsed.searchParams.get("z") ?? "0");
      const x = Number(parsed.searchParams.get("x") ?? "0");
      const y = Number(parsed.searchParams.get("y") ?? "0");
      const readTile = getDesktopShellBridge()?.application?.readLocalPmTilesTile;
      if (!readTile || !archiveId) return { data: new ArrayBuffer(0) };
      const res = await readTile(archiveId, z, x, y);
      if (!res?.data_base64) return { data: new ArrayBuffer(0) };
      const raw = atob(res.data_base64);
      const bytes = new Uint8Array(raw.length);
      for (let i = 0; i < raw.length; i += 1) bytes[i] = raw.charCodeAt(i);
      return { data: bytes.buffer };
    });
  } catch {
    // Protocol may already be registered in shared runtime.
  }
}

const FOCUS_FIT_PADDING = { top: 48, right: 48, bottom: 56, left: 76 } as const;

function validBbox(bbox: Bbox | null | undefined): bbox is Bbox {
  return Boolean(
    bbox
    && [bbox.west, bbox.east, bbox.south, bbox.north].every(Number.isFinite)
    && bbox.west < bbox.east
    && bbox.south < bbox.north,
  );
}

function bboxSignature(bbox: Bbox): string {
  return `${bbox.west.toFixed(6)},${bbox.south.toFixed(6)},${bbox.east.toFixed(6)},${bbox.north.toFixed(6)}`;
}

function bboxFromGeometry(geometry: unknown): Bbox | null {
  let west = Infinity;
  let east = -Infinity;
  let south = Infinity;
  let north = -Infinity;
  const walk = (node: unknown) => {
    if (!node) return;
    if (Array.isArray(node)) {
      if (node.length >= 2 && typeof node[0] === "number" && typeof node[1] === "number") {
        west = Math.min(west, node[0]);
        east = Math.max(east, node[0]);
        south = Math.min(south, node[1]);
        north = Math.max(north, node[1]);
      } else {
        for (const item of node) walk(item);
      }
      return;
    }
    if (typeof node === "object" && "coordinates" in (node as Record<string, unknown>)) {
      walk((node as { coordinates: unknown }).coordinates);
    }
  };
  walk(geometry);
  if (![west, east, south, north].every(Number.isFinite) || west >= east || south >= north) {
    return null;
  }
  if (
    Math.abs(south) > 90.5 ||
    Math.abs(north) > 90.5 ||
    Math.abs(west) > 360 ||
    Math.abs(east) > 360
  ) {
    return null;
  }
  const clampedSouth = Math.max(-90, Math.min(90, south));
  const clampedNorth = Math.max(-90, Math.min(90, north));
  if (clampedSouth >= clampedNorth) {
    return null;
  }
  return { west, south: clampedSouth, east, north: clampedNorth, crs: "EPSG:4326" };
}

function normalizeOrbitBearing(bearing: number): number {
  let next = bearing;
  while (next > 180) next -= 360;
  while (next < -180) next += 360;
  if (Object.is(next, -0)) next = 0;
  return next;
}

function clampOrbitPitch(pitch: number): number {
  return Math.max(0, Math.min(75, pitch));
}

function prefersReducedMotion(): boolean {
  return typeof window !== "undefined"
    && typeof window.matchMedia === "function"
    && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

export function sampleMapLibreMetersPerPixel(map: MapLibreMap): number {
  const center = map.getCenter();
  const container = map.getContainer?.();
  const width = container?.clientWidth || 0;
  const height = container?.clientHeight || 0;
  return computeMapLibreMetersPerPixel({
    width,
    height,
    unproject: (pt) => map.unproject(pt),
    fallbackLatitude: center.lat,
    fallbackZoom: map.getZoom(),
  });
}

/**
 * Resolves and normalizes a focus bbox (including antimeridian / split-dateline
 * geometries) for the unified MapLibre camera.
 */
export function resolveGlobeFocusBbox(bbox: Bbox | null | undefined, geojson?: unknown): Bbox | null {
  if (!bbox) return null;
  const resolved = resolveSceneFocusBbox({
    footprint_bbox: bbox,
    footprint_geojson: geojson,
  });
  return resolved && validBbox(resolved) ? resolved : null;
}

function syncCollection(
  map: MapLibreMap,
  sourceId: string,
  layerId: string,
  data: FeatureCollection,
  style: { fill: string; fillOpacity: number; line: string; width: number; lineOpacity?: number },
  visible = true,
) {
  const existing = map.getSource(sourceId);
  if (existing?.type === "geojson") {
    (existing as GeoJSONSource).setData(data as never);
  } else {
    map.addSource(sourceId, { type: "geojson", data: data as never });
  }
  const isAoi = layerId === "globe-aoi-fill";
  const casingId = `${layerId}-casing`;
  const outlineId = `${layerId}-outline`;
  const vis = visible ? "visible" : "none";
  const effectiveLineOpacity = visible ? (style.lineOpacity ?? 1) : 0;
  if (!map.getLayer(layerId)) {
    map.addLayer({
      id: layerId,
      type: "fill",
      source: sourceId,
      layout: { visibility: vis },
      paint: { "fill-color": style.fill, "fill-opacity": style.fillOpacity },
    });
  } else {
    map.setLayoutProperty(layerId, "visibility", vis);
    map.setPaintProperty(layerId, "fill-opacity", style.fillOpacity);
  }
  if (isAoi) {
    const casingOpacity = AOI_BOUNDARY_SSOT.casingOpacity * effectiveLineOpacity;
    if (!map.getLayer(casingId)) {
      map.addLayer({
        id: casingId,
        type: "line",
        source: sourceId,
        layout: {
          visibility: vis,
          "line-join": AOI_BOUNDARY_SSOT.lineJoin,
          "line-cap": AOI_BOUNDARY_SSOT.lineCap,
        },
        paint: {
          "line-color": AOI_BOUNDARY_SSOT.casingColor,
          "line-width": AOI_BOUNDARY_SSOT.casingWidth,
          "line-opacity": casingOpacity,
        },
      });
    } else {
      map.setLayoutProperty(casingId, "visibility", vis);
      map.setPaintProperty(casingId, "line-opacity", casingOpacity);
    }
  }
  if (!map.getLayer(outlineId)) {
    map.addLayer({
      id: outlineId,
      type: "line",
      source: sourceId,
      layout: isAoi
        ? {
            visibility: vis,
            "line-join": AOI_BOUNDARY_SSOT.lineJoin,
            "line-cap": AOI_BOUNDARY_SSOT.lineCap,
          }
        : { visibility: vis },
      paint: {
        "line-color": isAoi ? AOI_BOUNDARY_SSOT.outlineColor : style.line,
        "line-width": isAoi ? AOI_BOUNDARY_SSOT.outlineWidth : style.width,
        "line-opacity": effectiveLineOpacity,
      },
    });
  } else {
    map.setLayoutProperty(outlineId, "visibility", vis);
    map.setPaintProperty(outlineId, "line-opacity", effectiveLineOpacity);
  }
}

const GLOBE_SCENES_SOURCE_ID = "globe-scenes";

function safeSetSceneFeatureState(
  map: MapLibreMap | null,
  sceneId: string | null | undefined,
  state: { hover?: boolean; selected?: boolean },
): void {
  if (!map || !sceneId) return;
  if (typeof map.setFeatureState !== "function") return;
  if (!map.getSource(GLOBE_SCENES_SOURCE_ID)) return;
  try {
    map.setFeatureState({ source: GLOBE_SCENES_SOURCE_ID, id: sceneId }, state);
  } catch {
    // Style may be mid-reload or feature may not exist in current source.
  }
}

function syncSceneCollection(
  map: MapLibreMap,
  data: FeatureCollection,
  opacityScale = 1,
  visible = true,
) {
  const sourceId = GLOBE_SCENES_SOURCE_ID;
  const layerId = "globe-scene-fill";
  const outlineId = `${layerId}-outline`;
  const hoveredHaloId = "globe-hovered-halo";
  const colorExpr = ["coalesce", ["get", "color"], MAP_GENERAL_FOOTPRINT_COLOR];
  const sceneScale = Math.max(0, Math.min(1, opacityScale));
  const vis = visible ? "visible" : "none";
  const isHoveredExpr = ["boolean", ["feature-state", "hover"], false];
  const isSelectedExpr = ["boolean", ["feature-state", "selected"], false];

  const existing = map.getSource(sourceId);
  if (existing?.type === "geojson") {
    (existing as GeoJSONSource).setData(data as never);
    // GeoJSONSource.setData does not clear MapLibre SourceCache feature-state.
    if (typeof map.removeFeatureState === "function") {
      try {
        map.removeFeatureState({ source: sourceId });
      } catch {
        // Style may be mid-reload or runtime mock may not implement removal.
      }
    }
  } else {
    map.addSource(sourceId, { type: "geojson", data: data as never, promoteId: "sceneId" });
  }
  const fillOpacityExpr = 0;
  if (!map.getLayer(layerId)) {
    map.addLayer({
      id: layerId,
      type: "fill",
      source: sourceId,
      layout: { visibility: vis },
      paint: {
        "fill-color": colorExpr as never,
        "fill-opacity": fillOpacityExpr as never,
      },
    });
  } else {
    map.setLayoutProperty(layerId, "visibility", vis);
    map.setPaintProperty(layerId, "fill-opacity", fillOpacityExpr as never);
  }
  const hoveredHaloWidthExpr = [
    "case",
    ["all", isHoveredExpr, ["!", isSelectedExpr]],
    7,
    0,
  ];
  if (!map.getLayer(hoveredHaloId)) {
    map.addLayer({
      id: hoveredHaloId,
      type: "line",
      source: sourceId,
      layout: { visibility: vis },
      paint: {
        "line-color": "#fde047",
        "line-width": hoveredHaloWidthExpr as never,
        "line-opacity": 0.9 * sceneScale,
      },
    });
  } else {
    map.setLayoutProperty(hoveredHaloId, "visibility", vis);
    map.setPaintProperty(hoveredHaloId, "line-width", hoveredHaloWidthExpr as never);
    map.setPaintProperty(hoveredHaloId, "line-opacity", 0.9 * sceneScale);
  }
  const lineOpacityExpr = [
    "case",
    ["any", isHoveredExpr, isSelectedExpr],
    0.95 * sceneScale,
    ["boolean", ["get", "isGeneral"], false],
    0.92 * sceneScale,
    0.82 * sceneScale,
  ];
  const lineWidthExpr = [
    "case",
    ["any", isHoveredExpr, isSelectedExpr],
    3.2,
    ["boolean", ["get", "isGeneral"], false],
    2.2,
    1.8,
  ];
  const outlineDashedId = `${layerId}-outline-dashed`;
  const nonContinentalFilter = ["!", ["boolean", ["get", "isContinentalPass"], false]];
  const continentalFilter = ["boolean", ["get", "isContinentalPass"], false];
  if (!map.getLayer(outlineId)) {
    map.addLayer({
      id: outlineId,
      type: "line",
      source: sourceId,
      filter: nonContinentalFilter as never,
      layout: { visibility: vis },
      paint: {
        "line-color": colorExpr as never,
        "line-width": lineWidthExpr as never,
        "line-opacity": lineOpacityExpr as never,
      },
    });
  } else {
    map.setLayoutProperty(outlineId, "visibility", vis);
    map.setPaintProperty(outlineId, "line-width", lineWidthExpr as never);
    map.setPaintProperty(outlineId, "line-opacity", lineOpacityExpr as never);
  }
  const dashedLineWidthExpr = [
    "case",
    ["any", isHoveredExpr, isSelectedExpr],
    2.4,
    1.6,
  ];
  const dashedLineOpacityExpr = [
    "case",
    ["any", isHoveredExpr, isSelectedExpr],
    0.72 * sceneScale,
    0.48 * sceneScale,
  ];
  if (!map.getLayer(outlineDashedId)) {
    map.addLayer({
      id: outlineDashedId,
      type: "line",
      source: sourceId,
      filter: continentalFilter as never,
      layout: { visibility: vis },
      paint: {
        "line-color": colorExpr as never,
        "line-width": dashedLineWidthExpr as never,
        "line-opacity": dashedLineOpacityExpr as never,
        "line-dasharray": [5, 4] as never,
      },
    });
  } else {
    map.setLayoutProperty(outlineDashedId, "visibility", vis);
    map.setPaintProperty(outlineDashedId, "line-width", dashedLineWidthExpr as never);
    map.setPaintProperty(outlineDashedId, "line-opacity", dashedLineOpacityExpr as never);
  }
}

function syncSelectedSceneCollection(
  map: MapLibreMap,
  data: FeatureCollection,
  opacityScale = 1,
  visible = true,
) {
  const sourceId = "globe-selected";
  const layerId = "globe-selected-fill";
  const haloId = "globe-selected-halo";
  const outlineId = `${layerId}-outline`;
  const colorExpr = ["coalesce", ["get", "color"], MAP_GENERAL_FOOTPRINT_COLOR];
  const sceneScale = Math.max(0, Math.min(1, opacityScale));
  const vis = visible ? "visible" : "none";

  const existing = map.getSource(sourceId);
  if (existing?.type === "geojson") {
    (existing as GeoJSONSource).setData(data as never);
  } else {
    map.addSource(sourceId, { type: "geojson", data: data as never });
  }
  const selectedFillOpacity = 0;
  if (!map.getLayer(layerId)) {
    map.addLayer({
      id: layerId,
      type: "fill",
      source: sourceId,
      layout: { visibility: vis },
      paint: {
        "fill-color": colorExpr as never,
        "fill-opacity": selectedFillOpacity as never,
      },
    });
  } else {
    map.setLayoutProperty(layerId, "visibility", vis);
    map.setPaintProperty(layerId, "fill-opacity", selectedFillOpacity as never);
  }
  const outlineDashedId = `${layerId}-outline-dashed`;
  const nonContinentalFilter = ["!", ["boolean", ["get", "isContinentalPass"], false]];
  const continentalFilter = ["boolean", ["get", "isContinentalPass"], false];
  if (!map.getLayer(haloId)) {
    map.addLayer({
      id: haloId,
      type: "line",
      source: sourceId,
      filter: nonContinentalFilter as never,
      layout: { visibility: vis },
      paint: { "line-color": "#ffffff", "line-width": 9, "line-opacity": 0.92 * sceneScale },
    });
  } else {
    map.setLayoutProperty(haloId, "visibility", vis);
    map.setPaintProperty(haloId, "line-opacity", 0.92 * sceneScale);
  }
  if (!map.getLayer(outlineId)) {
    map.addLayer({
      id: outlineId,
      type: "line",
      source: sourceId,
      filter: nonContinentalFilter as never,
      layout: { visibility: vis },
      paint: {
        "line-color": colorExpr as never,
        "line-width": 4.8,
        "line-opacity": sceneScale,
      },
    });
  } else {
    map.setLayoutProperty(outlineId, "visibility", vis);
    map.setPaintProperty(outlineId, "line-opacity", sceneScale);
  }
  if (!map.getLayer(outlineDashedId)) {
    map.addLayer({
      id: outlineDashedId,
      type: "line",
      source: sourceId,
      filter: continentalFilter as never,
      layout: { visibility: vis },
      paint: {
        "line-color": colorExpr as never,
        "line-width": 2.4,
        "line-opacity": 0.72 * sceneScale,
        "line-dasharray": [5, 4] as never,
      },
    });
  } else {
    map.setLayoutProperty(outlineDashedId, "visibility", vis);
    map.setPaintProperty(outlineDashedId, "line-opacity", 0.72 * sceneScale);
  }
}

function withVectorFeatureIndex(feature: any, idx: number): any {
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

function normalizeVectorGeoJson(raw: unknown): FeatureCollection {
  if (!raw || typeof raw !== "object") return { type: "FeatureCollection", features: [] };
  const obj = raw as Record<string, unknown>;
  if (obj.type === "FeatureCollection" && Array.isArray(obj.features)) {
    return {
      type: "FeatureCollection",
      features: obj.features.map((f: any, idx: number) => (
        f?.geometry ? withVectorFeatureIndex({ ...f, geometry: unwrapDatelineGeometry(f.geometry) }, idx) : f
      )),
    };
  }
  if (obj.type === "Feature" && obj.geometry) {
    return {
      type: "FeatureCollection",
      features: [withVectorFeatureIndex({ ...(obj as any), geometry: unwrapDatelineGeometry(obj.geometry as any) }, 0)],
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

/**
 * Builds a MapLibre expression that picks a value per `properties.kind`.
 * Falls back to the kind-less point style, then to the caller default.
 */
function externalVectorKindExpression(
  points: readonly GlobeExternalVectorPointStyle[] | undefined,
  pick: (style: GlobeExternalVectorPointStyle) => string | number,
  fallback: string | number,
): string | number | unknown[] {
  const kinded = (points ?? []).filter(
    (style): style is GlobeExternalVectorPointStyle & { kind: string } =>
      typeof style.kind === "string" && style.kind.length > 0,
  );
  const defaultStyle = (points ?? []).find((style) => !style.kind);
  const defaultValue = defaultStyle ? pick(defaultStyle) : fallback;
  if (kinded.length === 0) return defaultValue;
  return [
    "match",
    ["get", "kind"],
    ...kinded.flatMap((style) => [style.kind, pick(style)]),
    defaultValue,
  ];
}

function syncExternalVectors(
  map: MapLibreMap,
  vectors: readonly GlobeExternalVectorLayer[],
  activeIds: Set<string>,
  prefix = "globe-external-vector:",
  colors = { fill: "#8b5cf6", line: "#8b5cf6", point: "#8b5cf6" },
) {
  const nextIds = new Set<string>();
  const anchor = map.getLayer(ANCHOR_VECTOR_TOP)
    ? ANCHOR_VECTOR_TOP
    : map.getLayer("globe-aoi-fill")
      ? "globe-aoi-fill"
      : undefined;

  for (const vec of vectors) {
    const sourceId = `${prefix}${vec.id}`;
    const fillId = sourceId;
    const outlineId = `${sourceId}-outline`;
    const pointId = `${sourceId}-point`;
    const labelId = `${sourceId}-label`;
    nextIds.add(sourceId);
    const data = normalizeVectorGeoJson(vec.geojson);
    const opacity = Math.max(0, Math.min(1, vec.opacity ?? 1));
    const fillOpacity = opacity * 0.35;
    const pointColor = externalVectorKindExpression(vec.points, (style) => style.color, colors.point);
    const pointRadius = externalVectorKindExpression(vec.points, (style) => style.radius, 5);
    const pointStrokeColor = externalVectorKindExpression(
      vec.points,
      (style) => style.strokeColor ?? "#ffffff",
      "#ffffff",
    );
    const pointStrokeWidth = externalVectorKindExpression(
      vec.points,
      (style) => style.strokeWidth ?? 1.5,
      1.5,
    );

    const existing = map.getSource(sourceId);
    if (existing?.type === "geojson") {
      (existing as GeoJSONSource).setData(data as never);
    } else {
      map.addSource(sourceId, { type: "geojson", data: data as never });
    }
    if (!map.getLayer(fillId)) {
      map.addLayer(
        {
          id: fillId,
          type: "fill",
          source: sourceId,
          paint: { "fill-color": colors.fill, "fill-opacity": fillOpacity },
        },
        anchor,
      );
    } else {
      map.setPaintProperty(fillId, "fill-opacity", fillOpacity);
    }
    if (!map.getLayer(outlineId)) {
      map.addLayer(
        {
          id: outlineId,
          type: "line",
          source: sourceId,
          paint: { "line-color": colors.line, "line-width": 2, "line-opacity": opacity },
        },
        anchor,
      );
    } else {
      map.setPaintProperty(outlineId, "line-opacity", opacity);
    }
    if (!map.getLayer(pointId)) {
      map.addLayer(
        {
          id: pointId,
          type: "circle",
          source: sourceId,
          filter: ["==", ["geometry-type"], "Point"],
          paint: {
            "circle-radius": pointRadius as never,
            "circle-color": pointColor as never,
            "circle-opacity": opacity,
            "circle-stroke-color": pointStrokeColor as never,
            "circle-stroke-width": pointStrokeWidth as never,
          },
        },
        anchor,
      );
    } else {
      map.setPaintProperty(pointId, "circle-opacity", opacity);
    }
    if (vec.label) {
      const labelFilter = (
        vec.label.kinds && vec.label.kinds.length > 0
          ? [
              "all",
              ["==", ["geometry-type"], "Point"],
              ["in", ["get", "kind"], ["literal", [...vec.label.kinds]]],
            ]
          : ["==", ["geometry-type"], "Point"]
      ) as never;
      if (!map.getLayer(labelId)) {
        map.addLayer(
          {
            id: labelId,
            type: "symbol",
            source: sourceId,
            filter: labelFilter,
            layout: {
              "text-field": ["to-string", ["get", vec.label.field]],
              "text-size": vec.label.size ?? 11,
              "text-offset": [...(vec.label.offset ?? [0, -1.25])],
              "text-anchor": "bottom",
              "text-allow-overlap": true,
              "text-ignore-placement": true,
            },
            paint: {
              "text-color": vec.label.color,
              "text-halo-color": vec.label.haloColor ?? "#ffffff",
              "text-halo-width": 2.2,
              "text-halo-blur": 0.5,
            },
          },
          anchor,
        );
      }
    }
  }

  for (const staleId of Array.from(activeIds)) {
    if (nextIds.has(staleId)) continue;
    for (const lid of [`${staleId}-label`, `${staleId}-point`, `${staleId}-outline`, staleId]) {
      if (map.getLayer(lid)) map.removeLayer(lid);
    }
    if (map.getSource(staleId)) map.removeSource(staleId);
    activeIds.delete(staleId);
  }
  for (const id of nextIds) activeIds.add(id);
}

const dashedExtraLineIdsByMap = new WeakMap<MapLibreMap, Set<string>>();

function getDashedExtraLineIds(map: MapLibreMap): Set<string> {
  let set = dashedExtraLineIdsByMap.get(map);
  if (!set) {
    set = new Set<string>();
    dashedExtraLineIdsByMap.set(map, set);
  }
  return set;
}

function syncExtraVectorLayers(
  map: MapLibreMap,
  layers: readonly GlobeExtraVectorLayer[],
  activeIds: Set<string>,
) {
  const nextIds = new Set<string>();
  const defaultAnchor = map.getLayer(ANCHOR_VECTOR_TOP)
    ? ANCHOR_VECTOR_TOP
    : map.getLayer("globe-aoi-fill")
      ? "globe-aoi-fill"
      : undefined;
  const aoiAnchor = map.getLayer(ANCHOR_CATALOG_FOOTPRINTS)
    ? ANCHOR_CATALOG_FOOTPRINTS
    : defaultAnchor;

  for (const layer of layers) {
    const sourceId = `globe-extra-${layer.id}`;
    const fillId = `${sourceId}-fill`;
    const casingId = `${sourceId}-casing`;
    const lineId = `${sourceId}-line`;
    const anchor =
      layer.beforeAnchor && map.getLayer(layer.beforeAnchor)
        ? layer.beforeAnchor
        : layer.id === "admin-boundary-preview"
          ? aoiAnchor
          : defaultAnchor;
    nextIds.add(sourceId);
    const data = normalizeVectorGeoJson(layer.geojson);
    const opacity = Math.max(0, Math.min(1, layer.opacity ?? 1));

    const existing = map.getSource(sourceId);
    if (existing?.type === "geojson") {
      (existing as GeoJSONSource).setData(data as never);
    } else {
      map.addSource(sourceId, { type: "geojson", data: data as never });
    }
    const effectiveFillOpacity = layer.fillOpacity > 0 ? layer.fillOpacity * opacity : 0;
    if (!map.getLayer(fillId)) {
      map.addLayer(
        {
          id: fillId,
          type: "fill",
          source: sourceId,
          paint: {
            "fill-color": layer.fillColor,
            "fill-opacity": effectiveFillOpacity,
          },
        },
        anchor,
      );
    } else {
      map.setPaintProperty(fillId, "fill-color", layer.fillColor);
      map.setPaintProperty(fillId, "fill-opacity", effectiveFillOpacity);
    }
    if (layer.casingColor) {
      const casingWidth = layer.casingWidth ?? (layer.lineWidth ?? 2) + 2;
      const casingOpacity = (layer.casingOpacity ?? 0.65) * opacity;
      const casingBefore = map.getLayer(lineId) ? lineId : anchor;
      if (!map.getLayer(casingId)) {
        map.addLayer(
          {
            id: casingId,
            type: "line",
            source: sourceId,
            layout: {
              "line-join": "round",
              "line-cap": "round",
            },
            paint: {
              "line-color": layer.casingColor,
              "line-width": casingWidth,
              "line-opacity": casingOpacity,
            },
          },
          casingBefore,
        );
      } else {
        map.setPaintProperty(casingId, "line-color", layer.casingColor);
        map.setPaintProperty(casingId, "line-width", casingWidth);
        map.setPaintProperty(casingId, "line-opacity", casingOpacity);
      }
    } else if (map.getLayer(casingId)) {
      map.removeLayer(casingId);
    }
    const dashedLineIds = getDashedExtraLineIds(map);
    const nextDash =
      Array.isArray(layer.dashArray) && layer.dashArray.length > 0 ? layer.dashArray : null;
    const wantsDash = nextDash !== null;
    if (!map.getLayer(lineId)) {
      map.addLayer(
        {
          id: lineId,
          type: "line",
          source: sourceId,
          layout: {
            "line-join": "round",
            "line-cap": "round",
          },
          paint: {
            "line-color": layer.strokeColor,
            "line-width": layer.lineWidth ?? 2,
            "line-opacity": opacity,
            ...(nextDash ? { "line-dasharray": nextDash } : {}),
          },
        },
        anchor,
      );
      if (wantsDash) dashedLineIds.add(lineId);
      else dashedLineIds.delete(lineId);
    } else {
      const hadDash = dashedLineIds.has(lineId);
      if (hadDash !== wantsDash) {
        map.removeLayer(lineId);
        map.addLayer(
          {
            id: lineId,
            type: "line",
            source: sourceId,
            layout: {
              "line-join": "round",
              "line-cap": "round",
            },
            paint: {
              "line-color": layer.strokeColor,
              "line-width": layer.lineWidth ?? 2,
              "line-opacity": opacity,
              ...(nextDash ? { "line-dasharray": nextDash } : {}),
            },
          },
          anchor,
        );
        if (wantsDash) dashedLineIds.add(lineId);
        else dashedLineIds.delete(lineId);
      } else {
        map.setPaintProperty(lineId, "line-color", layer.strokeColor);
        map.setPaintProperty(lineId, "line-width", layer.lineWidth ?? 2);
        map.setPaintProperty(lineId, "line-opacity", opacity);
        if (nextDash) {
          map.setPaintProperty(lineId, "line-dasharray", nextDash);
        }
      }
      if (layer.beforeAnchor && anchor && typeof map.moveLayer === "function") {
        try {
          if (map.getLayer(fillId)) map.moveLayer(fillId, anchor);
          if (map.getLayer(casingId)) map.moveLayer(casingId, anchor);
          if (map.getLayer(lineId)) map.moveLayer(lineId, anchor);
        } catch {
          // Ignore ordering errors during style transitions.
        }
      }
    }
  }

  for (const staleId of Array.from(activeIds)) {
    if (nextIds.has(staleId)) continue;
    getDashedExtraLineIds(map).delete(`${staleId}-line`);
    for (const lid of [`${staleId}-line`, `${staleId}-casing`, `${staleId}-fill`]) {
      if (map.getLayer(lid)) map.removeLayer(lid);
    }
    if (map.getSource(staleId)) map.removeSource(staleId);
    activeIds.delete(staleId);
  }
  for (const id of nextIds) activeIds.add(id);
}

function syncGeeRasterLayers(
  map: MapLibreMap,
  layers: readonly GlobeGeeRasterLayer[],
  activeUrls: Map<string, string>,
) {
  const nextIds = new Set<string>();
  const anchor = map.getLayer(ANCHOR_RASTER_TOP)
    ? ANCHOR_RASTER_TOP
    : map.getLayer("globe-aoi-fill")
      ? "globe-aoi-fill"
      : undefined;

  for (const layer of layers) {
    const sourceId = `globe-gee-raster-${layer.id}`;
    nextIds.add(sourceId);
    const opacity = Math.max(0, Math.min(1, layer.opacity ?? 0.9));
    const prevUrl = activeUrls.get(sourceId);
    const existingSource = map.getSource(sourceId);

    if (existingSource && prevUrl && prevUrl !== layer.urlTemplate) {
      // Dynamic restyle updated tileUrlTemplate on the same layer id: reload tiles immediately.
      const maybeSetTiles = (existingSource as unknown as { setTiles?: (tiles: string[]) => void }).setTiles;
      if (typeof maybeSetTiles === "function") {
        try {
          maybeSetTiles.call(existingSource, [layer.urlTemplate]);
          activeUrls.set(sourceId, layer.urlTemplate);
        } catch {
          if (map.getLayer(sourceId)) map.removeLayer(sourceId);
          map.removeSource(sourceId);
        }
      } else {
        if (map.getLayer(sourceId)) map.removeLayer(sourceId);
        map.removeSource(sourceId);
      }
    }

    if (!map.getSource(sourceId)) {
      map.addSource(sourceId, {
        type: "raster",
        tiles: [layer.urlTemplate],
        tileSize: 256,
        maxzoom: layer.maxZoom ?? 18,
      });
      activeUrls.set(sourceId, layer.urlTemplate);
    } else if (!prevUrl) {
      activeUrls.set(sourceId, layer.urlTemplate);
    }
    if (!map.getLayer(sourceId)) {
      map.addLayer(
        {
          id: sourceId,
          type: "raster",
          source: sourceId,
          paint: { "raster-opacity": opacity, "raster-fade-duration": 0 },
        },
        anchor,
      );
    } else {
      map.setPaintProperty(sourceId, "raster-opacity", opacity);
      if (anchor && map.getLayer(anchor)) {
        try {
          map.moveLayer(sourceId, anchor);
        } catch {
          // Ignore ordering race during style reload.
        }
      }
    }
  }

  for (const staleId of Array.from(activeUrls.keys())) {
    if (nextIds.has(staleId)) continue;
    if (map.getLayer(staleId)) map.removeLayer(staleId);
    if (map.getSource(staleId)) map.removeSource(staleId);
    activeUrls.delete(staleId);
  }
}

function syncLocalPmTilesLayer(
  map: MapLibreMap,
  pmtiles: GlobeLocalPmTilesLayer | null | undefined,
  activeSignatureRef: { current: string },
) {
  const sourceId = "globe-local-pmtiles";
  if (!pmtiles || !pmtiles.visible) {
    if (map.getLayer(sourceId)) map.removeLayer(sourceId);
    if (map.getSource(sourceId)) map.removeSource(sourceId);
    activeSignatureRef.current = "";
    return;
  }
  const archiveId = pmtiles.archiveId || pmtiles.id;
  const sig = `${pmtiles.id}\u0000${archiveId}\u0000${pmtiles.path}`;
  const anchor = map.getLayer(ANCHOR_RASTER_TOP)
    ? ANCHOR_RASTER_TOP
    : map.getLayer("globe-aoi-fill")
      ? "globe-aoi-fill"
      : undefined;
  const opacity = Math.max(0, Math.min(1, pmtiles.opacity ?? 0.95));

  if (activeSignatureRef.current !== sig || !map.getSource(sourceId)) {
    if (map.getLayer(sourceId)) map.removeLayer(sourceId);
    if (map.getSource(sourceId)) map.removeSource(sourceId);
    const encodedArchiveId = encodeURIComponent(archiveId);
    map.addSource(sourceId, {
      type: "raster",
      tiles: [`${PMTILES_PROTOCOL_NAME}://tile?archiveId=${encodedArchiveId}&z={z}&x={x}&y={y}`],
      tileSize: 256,
      bounds: pmtiles.bounds,
      minzoom: Math.max(0, pmtiles.minZoom),
      maxzoom: Math.min(22, pmtiles.maxZoom),
    });
    activeSignatureRef.current = sig;
  }
  if (!map.getLayer(sourceId)) {
    map.addLayer(
      {
        id: sourceId,
        type: "raster",
        source: sourceId,
        paint: { "raster-opacity": opacity, "raster-fade-duration": 0 },
      },
      anchor,
    );
  } else {
    map.setPaintProperty(sourceId, "raster-opacity", opacity);
  }
}

function orderRasterLayers(
  map: MapLibreMap,
  layers: GlobeLayers,
  registryLayers?: readonly MapLayerRecord[],
) {
  // Keep the transparent scene click/hit fill below raster quicklook previews,
  // registry rasters, external vectors, and the hollow AOI outline so preview
  // tiles and registry rasters share one reconciled bottom-to-top order under
  // `ANCHOR_RASTER_TOP` while visible scene outlines remain above the AOI.
  const anchor = map.getLayer(ANCHOR_RASTER_TOP)
    ? ANCHOR_RASTER_TOP
    : (layers.externalVectors?.map(vector => `globe-external-vector:${vector.id}`)
      .find(id => map.getLayer(id)) ?? (map.getLayer("globe-aoi-fill") ? "globe-aoi-fill" : undefined));
  if (map.getLayer("globe-scene-fill") && anchor) {
    map.moveLayer("globe-scene-fill", anchor);
  }
  for (const id of computeOrderedRasterLayerIds(layers.images, registryLayers)) {
    if (map.getLayer(id)) map.moveLayer(id, anchor);
  }
}

export function ensureAoiOnTop(map: MapLibreMap): void {
  // Authoritative bottom -> top Z-order across 2D, 3D, and Agent split maps:
  //   1. Basemap & rasters (<= ANCHOR_RASTER_TOP) & Swipe (<= ANCHOR_SWIPE_CLIP)
  //   2. Place labels (<= ANCHOR_PLACE_LABELS)
  //   3. Hollow AOI (deep charcoal outer casing + pure white outline) + catalog footprint outlines & hover/selected halos
  //      (<= ANCHOR_CATALOG_FOOTPRINTS, strictly below user vectors, deck, and edit handles)
  //   4. User vectors (<= ANCHOR_VECTOR_TOP) & deck.gl overlays (<= ANCHOR_DECK_TOP)
  //   5. Active AOI draw/edit handles (<= ANCHOR_AOI_TOP)
  const footprintBeforeId = map.getLayer(ANCHOR_CATALOG_FOOTPRINTS)
    ? ANCHOR_CATALOG_FOOTPRINTS
    : undefined;
  const legacyAoiOrder = [
    "globe-aoi-fill",
    "globe-aoi-fill-casing",
    "globe-aoi-fill-outline",
  ];
  for (const id of legacyAoiOrder) {
    if (map.getLayer(id)) {
      try {
        if (footprintBeforeId) {
          map.moveLayer(id, footprintBeforeId);
        } else {
          map.moveLayer(id);
        }
      } catch {
        // Ignore ordering errors during style transitions.
      }
    }
  }
  const footprintOrder = [
    "globe-hovered-halo",
    "globe-scene-fill-outline",
    "globe-scene-fill-outline-dashed",
    "globe-selected-fill",
    "globe-selected-halo",
    "globe-selected-fill-outline",
    "globe-selected-fill-outline-dashed",
  ];
  for (const id of footprintOrder) {
    if (map.getLayer(id)) {
      try {
        if (footprintBeforeId) {
          map.moveLayer(id, footprintBeforeId);
        } else {
          map.moveLayer(id);
        }
      } catch {
        // Ignore ordering errors during style transitions.
      }
    }
  }

  // Keep hollow unified AOI layers strictly below footprints & hover/selected halos.
  ensureUnifiedAoiOnTop(map as never);

  const aoiBeforeId = map.getLayer(ANCHOR_AOI_TOP) ? ANCHOR_AOI_TOP : undefined;
  const aoiEditOrder = [
    AOI_FILL_LAYER_ID,
    AOI_LINE_CASING_LAYER_ID,
    AOI_LINE_LAYER_ID,
    AOI_MIDPOINTS_LAYER_ID,
    AOI_VERTICES_LAYER_ID,
  ];
  for (const id of aoiEditOrder) {
    if (map.getLayer(id)) {
      try {
        if (aoiBeforeId) {
          map.moveLayer(id, aoiBeforeId);
        } else {
          map.moveLayer(id);
        }
      } catch {
        // Ignore ordering errors during style transitions.
      }
    }
  }
}

function drawModeToInteraction(
  drawMode: "rect" | "polygon" | "point" | "edit",
  drawActive: boolean,
): AoiInteractionMode {
  if (!drawActive) return "idle";
  if (drawMode === "edit") return "edit_vertex";
  if (drawMode === "rect") return "draw_rect";
  if (drawMode === "polygon") return "draw_poly";
  return "idle";
}

export function WorkbenchGlobeMap({
  projection = "globe",
  basemapKey,
  basemapVisible = true,
  tiandituToken = "",
  cartoFallbackActive = false,
  allowGcj02Protocol = true,
  fitBbox,
  fitResetEpoch = 0,
  layers,
  registryLayers,
  unifiedWorkspace = null,
  deckSink = null,
  onRasterStyleChange = null,
  selectedSceneId = null,
  hoveredSceneId = null,
  hoverStore = null,
  swipePosition,
  onSceneSelect,
  onMapClick,
  onSceneDoubleClick,
  onSceneHover,
  onAoiHover,
  onZoomControlsChange,
  onStatusChange,
  onContextMenuChange,
  onBaseTileEvent,
  onPreviewTileEvent,
  onImageOverlayError,
  terrainEnabled = true,
  minTerrainZoom,
  placeLabelMode = "image",
  worldBoundaryEnabled = false,
  drawMode = "rect",
  drawActive = false,
  clearEpoch = 0,
  onRectDraw,
  onPolygonDraw,
  onPointDraw,
  onDrawActiveChange,
  probeModeActive = false,
  onMapProbeClick,
  onVectorFeatureClick,
  loadRuntime = loadMapLibreRuntime,
  loadImage = loadMapLibreImage,
  isVisible = true,
  resizeSuspended = false,
  focusBoundsRequest = null,
  focusPadding,
  focusMaxZoom,
  focusDurationMs,
  onError,
}: {
  projection?: MapLibreProjectionType;
  basemapKey: string;
  basemapVisible?: boolean;
  tiandituToken?: string;
  cartoFallbackActive?: boolean;
  allowGcj02Protocol?: boolean;
  fitBbox?: Bbox | null;
  fitResetEpoch?: number;
  layers: GlobeLayers;
  registryLayers?: readonly MapLayerRecord[];
  unifiedWorkspace?: UnifiedWorkspaceSnapshot | null;
  deckSink?: DeckOverlaySink | null;
  onRasterStyleChange?: ((meta: UnifiedRasterStyleMeta) => void) | null;
  selectedSceneId?: string | null;
  hoveredSceneId?: string | null;
  hoverStore?: SceneHoverStore | null;
  swipePosition?: number;
  onSceneSelect?: (sceneId: string) => void;
  onMapClick?: (lat: number, lng: number) => void;
  onSceneDoubleClick?: (sceneId: string) => void;
  onSceneHover?: (sceneId: string | null, point: { x: number; y: number } | null) => void;
  onAoiHover?: (point: { x: number; y: number } | null) => void;
  onZoomControlsChange?: (controls: GlobeZoomControls | null) => void;
  onStatusChange?: (status: GlobeMapStatus | null) => void;
  onContextMenuChange?: (menu: { lat: number; lng: number; x: number; y: number } | null) => void;
  onPreviewTileEvent?: (sourceId: string, kind: "tileload" | "load" | "tileerror") => void;
  onBaseTileEvent?: (kind: "tileload" | "load" | "tileerror") => void;
  onImageOverlayError?: (overlayId: string) => void;
  terrainEnabled?: boolean;
  minTerrainZoom?: number;
  placeLabelMode?: PlaceLabelMode;
  worldBoundaryEnabled?: boolean;
  drawMode?: "rect" | "polygon" | "point" | "edit";
  drawActive?: boolean;
  clearEpoch?: number;
  onRectDraw?: (bbox: Bbox) => void;
  onPolygonDraw?: (ring: [number, number][]) => void;
  onPointDraw?: (lat: number, lng: number) => void;
  onDrawActiveChange?: (active: boolean) => void;
  probeModeActive?: boolean;
  onMapProbeClick?: (coord: {
    lon: number;
    lat: number;
    point: { x: number; y: number };
    queriedFeatures?: Array<{
      layerId: string;
      geometryType?: string;
      properties: Record<string, unknown>;
    }>;
  }) => void;
  onVectorFeatureClick?: (
    hit: {
      layerId: string;
      layerTitle: string;
      geometryType?: string;
      properties: Record<string, unknown>;
      lon: number;
      lat: number;
      geometry?: Record<string, unknown> | null;
    } | null,
  ) => void;
  loadRuntime?: () => Promise<GlobeRuntime>;
  loadImage?: (url: string) => Promise<HTMLImageElement>;
  isVisible?: boolean;
  resizeSuspended?: boolean;
  focusBoundsRequest?: { bbox: Bbox; nonce?: number; seq?: number } | null;
  focusPadding?: { top: number; right: number; bottom: number; left: number };
  focusMaxZoom?: number;
  focusDurationMs?: number;
  onError?: () => void;
}) {
  const mapRef = useRef<MapLibreMap | null>(null);
  const styleReadyRef = useRef(false);
  const [styleVersion, setStyleVersion] = useState(0);

  // O(1) lookup map from sceneId -> GeoJSON Feature[] so multi-feature scenes all glow.
  const sceneFeatureByIdMap = useMemo(() => {
    const lookup = new Map<string, Feature[]>();
    for (const feat of layers.scenes.features) {
      const id = (feat.properties as { sceneId?: unknown } | null)?.sceneId;
      if (typeof id === "string" && id.length > 0) {
        const existing = lookup.get(id);
        if (existing) {
          existing.push(feat);
        } else {
          lookup.set(id, [feat]);
        }
      }
    }
    return lookup;
  }, [layers.scenes]);
  const sceneFeatureByIdRef = useRef(sceneFeatureByIdMap);
  sceneFeatureByIdRef.current = sceneFeatureByIdMap;

  const selectedSceneIdRef = useRef<string | null>(selectedSceneId ?? null);
  const hoveredSceneIdRef = useRef<string | null>(
    hoverStore ? hoverStore.getSnapshot() : (hoveredSceneId ?? null),
  );
  const appliedSelectedIdRef = useRef<string | null>(null);
  const appliedHoveredIdRef = useRef<string | null>(null);
  const swipePositionRef = useRef<number | undefined>(swipePosition);
  swipePositionRef.current = swipePosition;

  const findUnifiedSceneFeaturesById = useCallback((selId: string): Feature[] => {
    const ws = unifiedWorkspaceRef.current;
    if (!ws) return [];
    const matched: Feature[] = [];
    for (const layer of Object.values(ws.layersById)) {
      if (layer.origin !== "search_footprint" || layer.payload.renderKind !== "geojson_vector") {
        continue;
      }
      const raw = layer.payload.data as { type?: string; features?: Feature[] } | null | undefined;
      if (!raw || !Array.isArray(raw.features)) continue;
      for (const feat of raw.features) {
        if ((feat?.properties as Record<string, unknown> | undefined)?.sceneId === selId) {
          matched.push(feat);
        }
      }
    }
    return matched;
  }, []);

  const safeSetUnifiedSceneFeatureState = useCallback(
    (
      map: MapLibreMap,
      sceneId: string | null | undefined,
      state: { hover?: boolean; selected?: boolean },
    ): void => {
      if (!sceneId || typeof map.setFeatureState !== "function") return;
      const ws = unifiedWorkspaceRef.current;
      if (!ws) return;
      for (const layer of Object.values(ws.layersById)) {
        if (layer.origin !== "search_footprint") continue;
        const srcId = computeUnifiedSourceId(layer.id);
        if (!map.getSource(srcId)) continue;
        try {
          map.setFeatureState({ source: srcId, id: sceneId }, state);
        } catch {
          // Style may be mid-reload or feature may not exist in this footprint source.
        }
      }
    },
    [],
  );

  const buildSelectedOverlayCollection = useCallback(
    (selId: string | null): FeatureCollection => {
      if (selId) {
        const matched = sceneFeatureByIdRef.current.get(selId);
        if (matched && matched.length > 0) {
          return { type: "FeatureCollection", features: matched };
        }
        const unifiedMatched = findUnifiedSceneFeaturesById(selId);
        if (unifiedMatched.length > 0) {
          return { type: "FeatureCollection", features: unifiedMatched };
        }
      }
      return layersRef.current.selectedScenes;
    },
    [findUnifiedSceneFeaturesById],
  );

  const applySelectedInteractionState = useCallback((map: MapLibreMap, nextSelectedId: string | null) => {
    const prevSelectedId = appliedSelectedIdRef.current;
    const isUnified = Boolean(unifiedWorkspaceRef.current);
    if (prevSelectedId && prevSelectedId !== nextSelectedId) {
      if (isUnified) {
        safeSetUnifiedSceneFeatureState(map, prevSelectedId, { selected: false });
      }
      safeSetSceneFeatureState(map, prevSelectedId, { selected: false });
    }
    if (nextSelectedId) {
      if (isUnified) {
        safeSetUnifiedSceneFeatureState(map, nextSelectedId, { selected: true });
      }
      safeSetSceneFeatureState(map, nextSelectedId, { selected: true });
    }
    appliedSelectedIdRef.current = nextSelectedId;
    const cur = layersRef.current;
    const ws = unifiedWorkspaceRef.current;
    const scenesVisible = ws
      ? Object.values(ws.layersById).some((layer) => layer.origin === "search_footprint" && layer.style.visible)
      : (cur.scenesVisible ?? true);
    const scenesOpacity = cur.scenesOpacity ?? 1;
    const hadSelectedOutline = Boolean(map.getLayer("globe-selected-fill-outline"));
    syncSelectedSceneCollection(map, buildSelectedOverlayCollection(nextSelectedId), scenesOpacity, scenesVisible);
    if (!hadSelectedOutline) {
      ensureAoiOnTop(map);
    }
  }, [buildSelectedOverlayCollection, safeSetUnifiedSceneFeatureState]);

  const applyHoveredInteractionState = useCallback((map: MapLibreMap, nextHoveredId: string | null) => {
    const prevHoveredId = appliedHoveredIdRef.current;
    const isUnified = Boolean(unifiedWorkspaceRef.current);
    if (prevHoveredId && prevHoveredId !== nextHoveredId) {
      if (isUnified) {
        safeSetUnifiedSceneFeatureState(map, prevHoveredId, { hover: false });
      }
      safeSetSceneFeatureState(map, prevHoveredId, { hover: false });
    }
    if (nextHoveredId) {
      if (isUnified) {
        safeSetUnifiedSceneFeatureState(map, nextHoveredId, { hover: true });
      }
      safeSetSceneFeatureState(map, nextHoveredId, { hover: true });
    }
    appliedHoveredIdRef.current = nextHoveredId;
  }, [safeSetUnifiedSceneFeatureState]);

  const projectionRef = useRef<MapLibreProjectionType>(projection);
  const isVisibleRef = useRef(isVisible);
  const layersRef = useRef(layers);
  const registryLayersRef = useRef<readonly MapLayerRecord[] | undefined>(registryLayers);
  const unifiedWorkspaceRef = useRef<UnifiedWorkspaceSnapshot | null>(unifiedWorkspace);
  const drawModeRef = useRef(drawMode);
  const drawActiveRef = useRef(drawActive);
  const pointerRef = useRef<[number, number] | null | undefined>(undefined);
  const onSceneSelectRef = useRef(onSceneSelect);
  const onMapClickRef = useRef(onMapClick);
  const onSceneDoubleClickRef = useRef(onSceneDoubleClick);
  const onSceneHoverRef = useRef(onSceneHover);
  const onAoiHoverRef = useRef(onAoiHover);
  const onStatusChangeRef = useRef(onStatusChange);
  const onContextMenuChangeRef = useRef(onContextMenuChange);
  const onPreviewTileEventRef = useRef(onPreviewTileEvent);
  const onBaseTileEventRef = useRef(onBaseTileEvent);
  const onImageOverlayErrorRef = useRef(onImageOverlayError);
  const onRectDrawRef = useRef(onRectDraw);
  const onPolygonDrawRef = useRef(onPolygonDraw);
  const onPointDrawRef = useRef(onPointDraw);
  const onDrawActiveChangeRef = useRef(onDrawActiveChange);
  const probeModeActiveRef = useRef(probeModeActive);
  const onMapProbeClickRef = useRef(onMapProbeClick);
  const onVectorFeatureClickRef = useRef(onVectorFeatureClick);
  const onZoomControlsChangeRef = useRef(onZoomControlsChange);

  const machineRef = useRef<AoiDrawStateMachine>(new AoiDrawStateMachine());
  const aoiControllerRef = useRef<AttachedAoiController | null>(null);
  const swipeControllerRef = useRef<MapLibreSwipeController | null>(null);
  const reconcilerRef = useRef<MapLayerReconciler>(new MapLayerReconciler({ loadImage, deckSink }));
  reconcilerRef.current.setImageLoader(loadImage);
  reconcilerRef.current.setDeckSink(deckSink);
  const unifiedRendererRef = useRef<UnifiedMapLibreRenderer>(
    new UnifiedMapLibreRenderer({
      loadImage,
      deckSink,
      onRasterStyleChange,
      initialProjection: projection,
    }),
  );
  unifiedRendererRef.current.setImageLoader(loadImage);
  unifiedRendererRef.current.setDeckSink(deckSink);
  unifiedRendererRef.current.setOnRasterStyleChange(onRasterStyleChange);
  unifiedRendererRef.current.setOnImageOverlayError((layerId) => {
    onImageOverlayErrorRef.current?.(layerId);
  });

  const activeImageIdsRef = useRef<Map<string, string>>(new Map());
  const activeImageCoordsRef = useRef<Map<string, string>>(new Map());
  const nextImageLoadTokenRef = useRef(0);
  const imageLoadTokenRef = useRef<Map<string, number>>(new Map());
  const inflightImageLoadsRef = useRef<Map<string, { url: string; token: number; epoch: number }>>(new Map());
  const styleEpochRef = useRef(0);
  const activeExtVectorIdsRef = useRef<Set<string>>(new Set());
  const activeGeeVectorIdsRef = useRef<Set<string>>(new Set());
  const activeExtraVectorIdsRef = useRef<Set<string>>(new Set());
  const activeGeeRasterIdsRef = useRef<Map<string, string>>(new Map());
  const activePmTilesSigRef = useRef("");
  const lastFitSigRef = useRef("");
  const lastFocusSeqRef = useRef(-1);
  const prevVisibleRef = useRef(isVisible);
  const pendingResizeFocusRef = useRef(false);
  const [resizeFocusTick, setResizeFocusTick] = useState(0);
  const pendingZoomTargetRef = useRef<number | null>(null);
  const pendingDblClickFocusTimerRef = useRef<ReturnType<typeof globalThis.setTimeout> | null>(null);
  const cleanupListenersRef = useRef<(() => void) | null>(null);

  projectionRef.current = projection;
  isVisibleRef.current = isVisible;
  layersRef.current = layers;
  registryLayersRef.current = registryLayers;
  unifiedWorkspaceRef.current = unifiedWorkspace;
  drawModeRef.current = drawMode;
  drawActiveRef.current = drawActive;
  onSceneSelectRef.current = onSceneSelect;
  onMapClickRef.current = onMapClick;
  onSceneDoubleClickRef.current = onSceneDoubleClick;
  onSceneHoverRef.current = onSceneHover;
  onAoiHoverRef.current = onAoiHover;
  onStatusChangeRef.current = onStatusChange;
  onContextMenuChangeRef.current = onContextMenuChange;
  onPreviewTileEventRef.current = onPreviewTileEvent;
  onBaseTileEventRef.current = onBaseTileEvent;
  onImageOverlayErrorRef.current = onImageOverlayError;
  onRectDrawRef.current = onRectDraw;
  onPolygonDrawRef.current = onPolygonDraw;
  onPointDrawRef.current = onPointDraw;
  onDrawActiveChangeRef.current = onDrawActiveChange;
  probeModeActiveRef.current = probeModeActive;
  onMapProbeClickRef.current = onMapProbeClick;
  onVectorFeatureClickRef.current = onVectorFeatureClick;
  onZoomControlsChangeRef.current = onZoomControlsChange;

  const wrappedLoadRuntime = useCallback(async () => {
    const rt = await loadRuntime();
    ensurePmTilesProtocol(rt);
    return rt;
  }, [loadRuntime]);

  const emitStatus = useCallback((map: MapLibreMap) => {
    const center = map.getCenter();
    const zoom = map.getZoom();
    const pitch = map.getPitch();
    const bearing = map.getBearing();
    onStatusChangeRef.current?.({
      center: [center.lng, center.lat],
      zoom,
      pitch,
      bearing,
      resolution: sampleMapLibreMetersPerPixel(map),
      pointer: pointerRef.current,
    });
  }, []);

  const applyCameraFocus = useCallback((map: MapLibreMap, targetBbox: Bbox, geojson?: unknown, durationOverride?: number) => {
    pendingZoomTargetRef.current = null;
    const container = map.getContainer?.();
    const width = container?.clientWidth || 640;
    const effectivePadding = focusPadding ?? FOCUS_FIT_PADDING;
    const effectiveMaxZoom = focusMaxZoom ?? 13;
    const reduced = durationOverride === 0 || prefersReducedMotion();
    const effectiveDuration = durationOverride ?? (reduced ? 0 : focusDurationMs);
    const isMercator = projectionRef.current === "mercator";
    const cmd = computeSceneFocusCamera({
      bbox: targetBbox,
      geojson,
      currentBearing: isMercator ? 0 : map.getBearing(),
      width,
      maxZoom: effectiveMaxZoom,
      padding: effectivePadding,
      reducedMotion: reduced,
    });
    if (!cmd) return;
    const targetBearing = isMercator ? 0 : cmd.bearing;
    const mercatorPitch = isMercator ? { pitch: 0 } : {};
    try {
      if (cmd.kind === "flyTo" && typeof map.flyTo === "function") {
        map.flyTo({
          center: cmd.center,
          zoom: cmd.zoom,
          bearing: targetBearing,
          ...mercatorPitch,
          duration: effectiveDuration ?? cmd.duration,
        });
      } else if (cmd.kind === "fitBounds") {
        map.fitBounds(cmd.bounds, {
          padding: cmd.padding,
          maxZoom: cmd.maxZoom,
          bearing: targetBearing,
          ...mercatorPitch,
          duration: effectiveDuration ?? cmd.duration,
        });
      } else {
        const clampedSouth = Math.max(-90, Math.min(90, targetBbox.south));
        const clampedNorth = Math.max(-90, Math.min(90, targetBbox.north));
        if (
          Math.abs(targetBbox.south) > 90.5 ||
          Math.abs(targetBbox.north) > 90.5 ||
          clampedSouth >= clampedNorth
        ) {
          return;
        }
        map.fitBounds(
          [[targetBbox.west, clampedSouth], [targetBbox.east, clampedNorth]],
          {
            padding: effectivePadding,
            maxZoom: effectiveMaxZoom,
            bearing: isMercator ? 0 : map.getBearing(),
            ...mercatorPitch,
            duration: effectiveDuration ?? 0,
          },
        );
      }
    } catch {
      return;
    }
    const center = map.getCenter();
    defaultMapFitReporter.reportFit({
      center: { lat: center.lat, lng: center.lng },
      zoom: map.getZoom(),
      bbox: {
        west: targetBbox.west,
        south: targetBbox.south,
        east: targetBbox.east,
        north: targetBbox.north,
      },
    });
  }, [focusDurationMs, focusMaxZoom, focusPadding]);

  const syncRasterImages = useCallback(
    (map: MapLibreMap, images: readonly GlobeRasterOverlay[]) => {
      const epoch = styleEpochRef.current;
      const desired = new Map<string, GlobeRasterOverlay>();
      for (const img of images) {
        const key = rasterSourceId(img);
        desired.set(key, img);
      }

      // Remove stale image/tile sources & layers and cancel their pending loads.
      for (const [sourceId] of Array.from(activeImageIdsRef.current.entries())) {
        if (desired.has(sourceId)) continue;
        imageLoadTokenRef.current.delete(sourceId);
        inflightImageLoadsRef.current.delete(sourceId);
        if (map.getLayer(sourceId)) map.removeLayer(sourceId);
        if (map.getSource(sourceId)) map.removeSource(sourceId);
        activeImageIdsRef.current.delete(sourceId);
        activeImageCoordsRef.current.delete(sourceId);
      }
      for (const [sourceId] of Array.from(inflightImageLoadsRef.current.entries())) {
        if (desired.has(sourceId)) continue;
        imageLoadTokenRef.current.delete(sourceId);
        inflightImageLoadsRef.current.delete(sourceId);
      }

      const anchor = map.getLayer(ANCHOR_RASTER_TOP)
        ? ANCHOR_RASTER_TOP
        : map.getLayer("globe-aoi-fill")
          ? "globe-aoi-fill"
          : undefined;
      const clampTileBounds = (bbox: Bbox): [number, number, number, number] => {
        const south = Math.max(-85.051129, Math.min(85.051129, bbox.south));
        const north = Math.max(-85.051129, Math.min(85.051129, bbox.north));
        if (bbox.east - bbox.west >= 360) {
          return [-180, south, 180, north];
        }
        const normLon = (lon: number) => {
          let v = ((lon + 180) % 360 + 360) % 360 - 180;
          if (v === -180 && lon > 0) v = 180;
          return v;
        };
        const west = normLon(bbox.west);
        const east = normLon(bbox.east);
        if (west >= east) {
          return [-180, south, 180, north];
        }
        return [west, south, east, north];
      };

      // Sync desired overlays in exact store order.
      for (const [sourceId, img] of desired.entries()) {
        const opacity = Math.max(0, Math.min(1, img.opacity ?? 0.92));
        const isPreviewOverlay = img.id.startsWith("preview:") || img.id.startsWith("catalog-");
        if (img.tileUrlTemplate) {
          if (!map.getSource(sourceId)) {
            map.addSource(sourceId, {
              type: "raster",
              tiles: [img.tileUrlTemplate],
              tileSize: 256,
              bounds: clampTileBounds(img.bbox),
              maxzoom: img.maxZoom ?? 18,
              attribution: img.attribution,
            });
          }
          if (!map.getLayer(sourceId)) {
            map.addLayer(
              {
                id: sourceId,
                type: "raster",
                source: sourceId,
                paint: { "raster-opacity": opacity, "raster-fade-duration": 0 },
              },
              anchor,
            );
          } else {
            map.setPaintProperty(sourceId, "raster-opacity", opacity);
          }
          activeImageIdsRef.current.set(sourceId, img.tileUrlTemplate);
          continue;
        }

        if (!img.url) continue;
        if (isPreviewOverlay && !isSafeQuicklookOverlayBbox(img.bbox)) {
          continue;
        }
        const coords = imageCoordinates(img.bbox)[0]!.slice(0, 4);
        const coordsSig = coords.map((pt) => `${pt[0]},${pt[1]}`).join(";");
        if (activeImageIdsRef.current.get(sourceId) === img.url && map.getSource(sourceId)) {
          if (activeImageCoordsRef.current.get(sourceId) !== coordsSig) {
            const existing = map.getSource(sourceId);
            if (existing?.type === "image") {
              (existing as ImageSource).setCoordinates?.(coords as never);
              activeImageCoordsRef.current.set(sourceId, coordsSig);
            }
          }
          if (map.getLayer(sourceId)) {
            map.setPaintProperty(sourceId, "raster-opacity", opacity);
          }
          continue;
        }

        // Keep an identical in-flight image load alive across unrelated layer syncs
        // (e.g. hover/selection updates or GIS store revision bumps).
        const inflight = inflightImageLoadsRef.current.get(sourceId);
        if (inflight && inflight.url === img.url && inflight.epoch === epoch) {
          continue;
        }

        nextImageLoadTokenRef.current += 1;
        const token = nextImageLoadTokenRef.current;
        imageLoadTokenRef.current.set(sourceId, token);
        inflightImageLoadsRef.current.set(sourceId, { url: img.url, token, epoch });
        activeImageIdsRef.current.set(sourceId, img.url);
        void loadImage(img.url)
          .then((loaded) => {
            if (
              epoch !== styleEpochRef.current
              || imageLoadTokenRef.current.get(sourceId) !== token
              || !styleReadyRef.current
              || !mapRef.current
            ) {
              return;
            }
            imageLoadTokenRef.current.delete(sourceId);
            inflightImageLoadsRef.current.delete(sourceId);
            const liveImg = layersRef.current.images.find((candidate) => rasterSourceId(candidate) === sourceId);
            if (!liveImg || !activeImageIdsRef.current.has(sourceId)) return;
            if (!liveImg.tileUrlTemplate && (liveImg.id.startsWith("preview:") || liveImg.id.startsWith("catalog-")) && !isSafeQuicklookOverlayBbox(liveImg.bbox)) {
              return;
            }
            const liveOpacity = Math.max(0, Math.min(1, liveImg.opacity ?? 0.92));
            const liveCoords = imageCoordinates(liveImg.bbox)[0]!.slice(0, 4);
            const liveCoordsSig = liveCoords.map((pt) => `${pt[0]},${pt[1]}`).join(";");
            const live = mapRef.current;
            const liveAnchor = live.getLayer(ANCHOR_RASTER_TOP)
              ? ANCHOR_RASTER_TOP
              : live.getLayer("globe-aoi-fill")
                ? "globe-aoi-fill"
                : undefined;
            const existing = live.getSource(sourceId);
            if (existing?.type === "image") {
              (existing as ImageSource).updateImage({ image: loaded, coordinates: liveCoords as never });
            } else {
              live.addSource(sourceId, {
                type: "image",
                coordinates: liveCoords as never,
              });
              (live.getSource(sourceId) as ImageSource | undefined)?.updateImage({ image: loaded });
            }
            activeImageCoordsRef.current.set(sourceId, liveCoordsSig);
            if (!live.getLayer(sourceId)) {
              live.addLayer(
                {
                  id: sourceId,
                  type: "raster",
                  source: sourceId,
                  paint: { "raster-opacity": liveOpacity, "raster-fade-duration": 0 },
                },
                liveAnchor,
              );
            } else {
              live.setPaintProperty(sourceId, "raster-opacity", liveOpacity);
            }
            // Loading order is independent of the store. Re-stack every
            // mounted raster (legacy previews, tiles, and registry rasters) in
            // this generation's unified bottom-to-top order.
            orderRasterLayers(live, layersRef.current, registryLayersRef.current);
            ensureAoiOnTop(live);
            live.triggerRepaint?.();
          })
          .catch(() => {
            const isCurrent =
              epoch === styleEpochRef.current
              && imageLoadTokenRef.current.get(sourceId) === token;
            if (imageLoadTokenRef.current.get(sourceId) === token) {
              imageLoadTokenRef.current.delete(sourceId);
            }
            if (inflightImageLoadsRef.current.get(sourceId)?.token === token) {
              inflightImageLoadsRef.current.delete(sourceId);
              if (!mapRef.current?.getSource(sourceId)) {
                activeImageIdsRef.current.delete(sourceId);
              }
            }
            if (isCurrent) {
              onImageOverlayErrorRef.current?.(img.id);
            }
          });
      }
    },
    [loadImage],
  );

  const cleanupLegacyGlobePipeline = useCallback(
    (map: MapLibreMap, options?: { preserveSelectedOverlay?: boolean }) => {
      const preserveSelected = Boolean(options?.preserveSelectedOverlay);
      const legacyLayerIds = [
        "globe-aoi-fill",
        "globe-aoi-fill-casing",
        "globe-aoi-fill-outline",
        "globe-hovered-halo",
        "globe-scene-fill",
        "globe-scene-fill-outline",
        "globe-scene-fill-outline-dashed",
        ...(preserveSelected
          ? []
          : [
              "globe-selected-fill",
              "globe-selected-halo",
              "globe-selected-fill-outline",
              "globe-selected-fill-outline-dashed",
            ]),
        "globe-local-pmtiles",
      ];
      for (const id of legacyLayerIds) {
        if (map.getLayer(id)) {
          try {
            map.removeLayer(id);
          } catch {
            // Ignore teardown errors during transitions.
          }
        }
      }
      const legacySourceIds = [
        "globe-aoi",
        GLOBE_SCENES_SOURCE_ID,
        ...(preserveSelected ? [] : ["globe-selected"]),
        "globe-local-pmtiles",
      ];
    for (const id of legacySourceIds) {
      if (map.getSource(id)) {
        try {
          map.removeSource(id);
        } catch {
          // Ignore teardown errors during transitions.
        }
      }
    }
    for (const id of Array.from(activeImageIdsRef.current.keys())) {
      imageLoadTokenRef.current.delete(id);
      inflightImageLoadsRef.current.delete(id);
      if (map.getLayer(id)) map.removeLayer(id);
      if (map.getSource(id)) map.removeSource(id);
    }
    activeImageIdsRef.current.clear();
    activeImageCoordsRef.current.clear();
    inflightImageLoadsRef.current.clear();
    imageLoadTokenRef.current.clear();
    for (const id of Array.from(activeGeeRasterIdsRef.current.keys())) {
      if (map.getLayer(id)) map.removeLayer(id);
      if (map.getSource(id)) map.removeSource(id);
    }
    activeGeeRasterIdsRef.current.clear();
    for (const id of Array.from(activeExtVectorIdsRef.current)) {
      for (const lid of [`${id}-label`, `${id}-point`, `${id}-outline`, id]) {
        if (map.getLayer(lid)) map.removeLayer(lid);
      }
      if (map.getSource(id)) map.removeSource(id);
    }
    activeExtVectorIdsRef.current.clear();
    for (const id of Array.from(activeGeeVectorIdsRef.current)) {
      for (const lid of [`${id}-label`, `${id}-point`, `${id}-outline`, id]) {
        if (map.getLayer(lid)) map.removeLayer(lid);
      }
      if (map.getSource(id)) map.removeSource(id);
    }
    activeGeeVectorIdsRef.current.clear();
    for (const id of Array.from(activeExtraVectorIdsRef.current)) {
      for (const lid of [`${id}-line`, `${id}-casing`, `${id}-fill`]) {
        if (map.getLayer(lid)) map.removeLayer(lid);
      }
      if (map.getSource(id)) map.removeSource(id);
    }
    activeExtraVectorIdsRef.current.clear();
    activePmTilesSigRef.current = "";
    if (
      reconcilerRef.current.getOwnedSourceIds().length > 0 ||
      reconcilerRef.current.getDeckBridge().getDescriptors().length > 0
    ) {
      reconcilerRef.current.dispose(map as never);
    }
  }, []);

  const syncAllLayers = useCallback(
    (map: MapLibreMap) => {
      if (!styleReadyRef.current) return;
      ensureMapLayerAnchors(map as never);
      const cur = layersRef.current;
      const aoiOpacity = Math.max(0, Math.min(1, cur.aoiOpacity ?? 1));
      const hasEditableAoiPolygon = Boolean(machineRef.current.snapshot().activePolygon);
      const isAoiEditing = drawActiveRef.current && drawModeRef.current === "edit" && hasEditableAoiPolygon;
      const aoiVisible = cur.aoiVisible !== false && !isAoiEditing;
      const scenesVisible = cur.scenesVisible !== false;
      const scenesOpacity = cur.scenesOpacity ?? 1;

      if (isUiSmokeMode()) {
        if (!map.getSource(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID)) {
          map.addSource(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID, {
            type: "raster",
            tiles: [UI_SMOKE_LOCAL_TILE_ERROR_URL],
            tileSize: 256,
            maxzoom: 18,
          });
        }
        if (!map.getLayer(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID)) {
          map.addLayer({
            id: UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID,
            type: "raster",
            source: UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID,
            paint: { "raster-opacity": 0, "raster-fade-duration": 0 },
          });
        }
      } else {
        if (map.getLayer(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID)) {
          map.removeLayer(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID);
        }
        if (map.getSource(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID)) {
          map.removeSource(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID);
        }
      }

      const activeUnifiedWorkspace = unifiedWorkspaceRef.current;
      if (activeUnifiedWorkspace) {
        // Consolidated single-pipeline path: clean up legacy layers while
        // preserving the selected-scene highlight overlay across reconciles.
        cleanupLegacyGlobePipeline(map, { preserveSelectedOverlay: true });
        unifiedRendererRef.current.reconcile(map as never, activeUnifiedWorkspace, {
          projection: projectionRef.current,
          hideAoiLayers: isAoiEditing,
        });
        // Re-apply O(1) feature-state highlights and selected overlay on
        // unified scene footprint sources after every reconciliation pass.
        appliedSelectedIdRef.current = null;
        appliedHoveredIdRef.current = null;
        applySelectedInteractionState(map, selectedSceneIdRef.current);
        applyHoveredInteractionState(map, hoveredSceneIdRef.current);
        if (drawActiveRef.current) {
          aoiControllerRef.current?.syncVisuals();
        }
        ensureAoiOnTop(map);
        markUiSmoke(
          "aoi_overlay_rendered",
          Object.values(activeUnifiedWorkspace.layersById).some(
            (layer) => layer.origin === "aoi_boundary" && layer.style.visible,
          ),
        );
        return;
      }

      if (
        unifiedRendererRef.current.getOwnedSourceIds().length > 0 ||
        unifiedRendererRef.current.getDeckBridge().getDescriptors().length > 0
      ) {
        unifiedRendererRef.current.dispose(map as never);
      }

      const aoiForProjection: FeatureCollection =
        projectionRef.current === "globe"
          ? {
              ...cur.aoi,
              features: cur.aoi.features.map((feature) => ({
                ...feature,
                geometry: feature.geometry
                  ? prepareAoiGeometryForProjection(feature.geometry, "globe")
                  : feature.geometry,
              })),
            }
          : cur.aoi;

      syncCollection(
        map,
        "globe-aoi",
        "globe-aoi-fill",
        aoiForProjection,
        {
          fill: "#ffffff",
          fillOpacity: 0,
          line: "#ffffff",
          width: 2.5,
          lineOpacity: aoiOpacity,
        },
        aoiVisible,
      );
      syncSceneCollection(map, cur.scenes, scenesOpacity, scenesVisible);
      // Re-apply O(1) feature-state and tiny 1-feature selected overlay after
      // source creation, geometry update, or basemap style.load reload.
      appliedSelectedIdRef.current = null;
      appliedHoveredIdRef.current = null;
      applySelectedInteractionState(map, selectedSceneIdRef.current);
      applyHoveredInteractionState(map, hoveredSceneIdRef.current);
      const ownedRegistryRasterIds = new Set<string>();
      const ownedRegistryVectorIds = new Set<string>();
      if (registryLayersRef.current) {
        for (const rec of registryLayersRef.current) {
          if (rec.renderKind === "vector_geojson") {
            ownedRegistryVectorIds.add(rec.id);
          } else if (rec.renderKind === "raster_tiles" || rec.renderKind === "raster_image") {
            ownedRegistryRasterIds.add(rec.id);
          }
        }
      }
      const dedupedImages = ownedRegistryRasterIds.size > 0
        ? cur.images.filter((img) => !img.id.startsWith("gee-preview-") || !ownedRegistryRasterIds.has(img.id.slice("gee-preview-".length)))
        : cur.images;
      const dedupedGeeRasters = ownedRegistryRasterIds.size > 0
        ? (cur.geeRasterLayers ?? []).filter((layer) => !ownedRegistryRasterIds.has(layer.id))
        : (cur.geeRasterLayers ?? []);
      const dedupedGeeVectors = ownedRegistryVectorIds.size > 0
        ? (cur.geeVectorLayers ?? []).filter((layer) => !ownedRegistryVectorIds.has(layer.id))
        : (cur.geeVectorLayers ?? []);

      syncRasterImages(map, dedupedImages);
      syncGeeRasterLayers(map, dedupedGeeRasters, activeGeeRasterIdsRef.current);
      syncLocalPmTilesLayer(map, cur.localPmTiles, activePmTilesSigRef);
      syncExternalVectors(map, cur.externalVectors ?? [], activeExtVectorIdsRef.current);
      syncExternalVectors(
        map,
        dedupedGeeVectors,
        activeGeeVectorIdsRef.current,
        "globe-gee-vec-",
        { fill: "#38bdf8", line: "#0284c7", point: "#0ea5e9" },
      );
      syncExtraVectorLayers(map, cur.extraVectorLayers ?? [], activeExtraVectorIdsRef.current);
      ensureAoiOnTop(map);

      if (swipeControllerRef.current) {
        const swipe = cur.swipe;
        const swipeBeforeLayerId = map.getLayer(ANCHOR_SWIPE_CLIP)
          ? ANCHOR_SWIPE_CLIP
          : map.getLayer(ANCHOR_RASTER_TOP)
            ? ANCHOR_RASTER_TOP
            : "globe-aoi-fill";
        swipeControllerRef.current.sync({
          enabled: Boolean(swipe?.enabled),
          leftLayer: swipe?.leftLayer ?? null,
          rightLayer: swipe?.rightLayer ?? null,
          positionPct: typeof swipePositionRef.current === "number" ? swipePositionRef.current : (swipe?.positionPct ?? 50),
          beforeLayerId: swipeBeforeLayerId,
        });
      }

      if (registryLayersRef.current) {
        reconcilerRef.current.reconcile(map as never, registryLayersRef.current);
      }

      if (isUiSmokeMode()) {
        if (!map.getSource(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID)) {
          map.addSource(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID, {
            type: "raster",
            tiles: [UI_SMOKE_LOCAL_TILE_ERROR_URL],
            tileSize: 256,
            maxzoom: 18,
          });
        }
        if (!map.getLayer(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID)) {
          map.addLayer({
            id: UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID,
            type: "raster",
            source: UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID,
            paint: { "raster-opacity": 0, "raster-fade-duration": 0 },
          });
        }
      } else {
        if (map.getLayer(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID)) {
          map.removeLayer(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID);
        }
        if (map.getSource(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID)) {
          map.removeSource(UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID);
        }
      }

      // Keep AOI draw/edit handles synced when active.
      if (drawActiveRef.current) {
        aoiControllerRef.current?.syncVisuals();
      }
      orderRasterLayers(map, { ...cur, images: dedupedImages }, registryLayersRef.current);
      ensureAoiOnTop(map);
      markUiSmoke("aoi_overlay_rendered", cur.aoi.features.length > 0);
    },
    [syncRasterImages, cleanupLegacyGlobePipeline, applySelectedInteractionState, applyHoveredInteractionState],
  );

  const handleMapReady = useCallback(
    (map: MapLibreMap) => {
      mapRef.current = map;
      styleEpochRef.current += 1;
      activeImageIdsRef.current.clear();
      activeImageCoordsRef.current.clear();
      inflightImageLoadsRef.current.clear();
      imageLoadTokenRef.current.clear();
      activeExtVectorIdsRef.current.clear();
      activeGeeVectorIdsRef.current.clear();
      activeExtraVectorIdsRef.current.clear();
      activeGeeRasterIdsRef.current.clear();
      activePmTilesSigRef.current = "";

      markUiSmoke("leaflet_initialized", true);
      const container = map.getContainer?.();
      if (container) {
        const rect = container.getBoundingClientRect();
        markUiSmoke("map_width", Math.round(rect.width || container.clientWidth || 0));
        markUiSmoke("map_height", Math.round(rect.height || container.clientHeight || 0));
      }

      swipeControllerRef.current?.dispose();
      swipeControllerRef.current = new MapLibreSwipeController(map, { loadImage });
      unifiedRendererRef.current.setSwipeSink({
        sync: (routing) => {
          if (!routing.leftSpec || !routing.rightSpec) return;
          swipeControllerRef.current?.sync({
            enabled: true,
            leftLayer: routing.leftSpec,
            rightLayer: routing.rightSpec,
            positionPct:
              typeof swipePositionRef.current === "number"
                ? swipePositionRef.current
                : routing.splitRatio * 100,
            beforeLayerId: routing.beforeAnchorId,
          });
        },
        clear: () => {
          swipeControllerRef.current?.dispose();
        },
      });

      aoiControllerRef.current?.detach();
      aoiControllerRef.current = attachAoiDrawController(map, machineRef.current, {
        getProjection: () => projectionRef.current,
        legacyPointMode: drawActiveRef.current && drawModeRef.current === "point",
        isStyleReady: () => styleReadyRef.current,
        isInteractive: () => isVisibleRef.current,
        callbacks: {
          onRectDraw: (bbox) => {
            if (validBbox(bbox)) {
              lastFitSigRef.current = bboxSignature(bbox);
            }
            onRectDrawRef.current?.(bbox);
            onDrawActiveChangeRef.current?.(false);
          },
          onPolygonDraw: (ring) => {
            const emittedBbox = bboxFromGeometry({ type: "Polygon", coordinates: [ring] });
            if (emittedBbox) {
              lastFitSigRef.current = bboxSignature(emittedBbox);
            }
            onPolygonDrawRef.current?.(ring);
            if (drawModeRef.current !== "edit") {
              onDrawActiveChangeRef.current?.(false);
            }
          },
          onPointDraw: (lat, lng) => {
            onPointDrawRef.current?.(lat, lng);
            onDrawActiveChangeRef.current?.(false);
          },
          onCancel: () => {
            onDrawActiveChangeRef.current?.(false);
          },
        },
      });

      const mercatorFlatGuard = () => (
        projectionRef.current === "mercator"
        && (absNormalizedAngleDeg(map.getBearing()) > 0.001 || Math.abs(map.getPitch()) > 0.001)
          ? { bearing: 0, pitch: 0 }
          : {}
      );

      const stepZoom = (direction: 1 | -1) => {
        const step = projectionRef.current === "globe" ? GLOBE_ZOOM_CONFIG.buttonStep : 1;
        const base = pendingZoomTargetRef.current ?? map.getZoom();
        const nextZoom = Math.max(
          GLOBE_ZOOM_CONFIG.minZoom,
          Math.min(21, Number((base + direction * step).toFixed(4))),
        );
        // easeTo can synchronously end the previous animation. Record the
        // new target after that cancellation, only for animated steps.
        const duration = prefersReducedMotion() ? 0 : GLOBE_ZOOM_CONFIG.buttonDurationMs;
        map.easeTo({ zoom: nextZoom, ...mercatorFlatGuard(), duration });
        pendingZoomTargetRef.current = duration ? nextZoom : null;
      };

      onZoomControlsChangeRef.current?.({
        zoomIn: () => stepZoom(1),
        zoomOut: () => stepZoom(-1),
        togglePitch: () => {
          const nextPitch = map.getPitch() > 5 ? 0 : 55;
          map.easeTo({
            pitch: nextPitch,
            duration: prefersReducedMotion() ? 0 : 380,
          });
        },
        resetNorth: () => {
          resetMapNorth(map, prefersReducedMotion());
        },
        centerAt: (lng: number, lat: number) => {
          map.easeTo({
            center: [lng, lat],
            ...mercatorFlatGuard(),
            duration: prefersReducedMotion() ? 0 : 380,
          });
        },
      });

      // Skip duplicate emitStatus work when jumpTo/easeTo fires move+rotate+pitch
      // synchronously with identical camera state.
      let lastEmittedSig = "";
      const onMoveOrZoom = () => {
        const c = map.getCenter();
        const p = pointerRef.current;
        const pSig = p === undefined ? "u" : p === null ? "n" : `${p[0].toFixed(5)},${p[1].toFixed(5)}`;
        const sig = `${c.lng.toFixed(5)},${c.lat.toFixed(5)}|${map.getZoom().toFixed(4)}|${map.getBearing().toFixed(3)}|${map.getPitch().toFixed(3)}|${pSig}`;
        if (sig === lastEmittedSig) return;
        lastEmittedSig = sig;
        emitStatus(map);
      };
      const collectUnifiedFootprintLayerIds = (): string[] => {
        const ws = unifiedWorkspaceRef.current;
        if (!ws) return [];
        const ids: string[] = [];
        for (const layer of Object.values(ws.layersById)) {
          if (layer.origin !== "search_footprint" || !layer.style.visible) continue;
          const base = computeUnifiedBaseLayerId(layer.id);
          for (const candidate of [`${base}-fill`, `${base}-line`]) {
            if (map.getLayer(candidate)) ids.push(candidate);
          }
        }
        return ids;
      };

      const collectUnifiedAoiLayerIds = (): string[] => {
        const ws = unifiedWorkspaceRef.current;
        if (!ws) return [];
        const ids: string[] = [];
        for (const layer of Object.values(ws.layersById)) {
          if (layer.origin !== "aoi_boundary" || !layer.style.visible) continue;
          const base = computeUnifiedBaseLayerId(layer.id);
          for (const candidate of [`${base}-aoi-fill`, `${base}-aoi-casing`, `${base}-aoi-outline`]) {
            if (map.getLayer(candidate)) ids.push(candidate);
          }
        }
        return ids;
      };

      const findUnifiedSceneFeature = (sceneId: string): Feature | undefined => {
        const ws = unifiedWorkspaceRef.current;
        if (!ws) return undefined;
        for (const layer of Object.values(ws.layersById)) {
          if (layer.origin !== "search_footprint" || layer.payload.renderKind !== "geojson_vector") continue;
          const raw = layer.payload.data as { type?: string; features?: Feature[] } | null | undefined;
          if (!raw || !Array.isArray(raw.features)) continue;
          const found = raw.features.find(
            (f) => (f?.properties as Record<string, unknown> | undefined)?.sceneId === sceneId,
          );
          if (found) return found;
        }
        return undefined;
      };

      const onMouseMove = (event: { point: { x: number; y: number } }) => {
        const coord = safeMapPointerLonLat({
          map: map as never,
          projection: projectionRef.current,
          point: event.point,
        });
        pointerRef.current = coord ? [coord[0], coord[1]] : null;
        emitStatus(map);

        if (!drawActiveRef.current && coord && styleReadyRef.current) {
          let hitSceneId: string | null = null;
          const footprintLayers = unifiedWorkspaceRef.current
            ? collectUnifiedFootprintLayerIds()
            : (map.getLayer("globe-scene-fill") ? ["globe-scene-fill"] : []);
          if (footprintLayers.length > 0) {
            const hits = map.queryRenderedFeatures(event.point as never, { layers: footprintLayers });
            const sceneId = (hits[0]?.properties as Record<string, unknown> | undefined)?.sceneId;
            hitSceneId = typeof sceneId === "string" ? sceneId : null;
          }
          onSceneHoverRef.current?.(hitSceneId, event.point);
          if (hitSceneId) {
            onAoiHoverRef.current?.(null);
          } else {
            const aoiLayers = ["globe-aoi-fill", "globe-aoi-fill-casing", "globe-aoi-fill-outline"].filter((id) => Boolean(map.getLayer(id)));
            const effectiveAoiLayers = unifiedWorkspaceRef.current
              ? collectUnifiedAoiLayerIds()
              : aoiLayers;
            const aoiHits = effectiveAoiLayers.length > 0
              ? map.queryRenderedFeatures(event.point as never, { layers: effectiveAoiLayers })
              : [];
            onAoiHoverRef.current?.(aoiHits.length > 0 ? { x: event.point.x, y: event.point.y } : null);
          }
        } else {
          onSceneHoverRef.current?.(null, null);
          onAoiHoverRef.current?.(null);
        }
      };

      const onMouseOut = () => {
        pointerRef.current = undefined;
        onSceneHoverRef.current?.(null, null);
        onAoiHoverRef.current?.(null);
        emitStatus(map);
      };

      const collectVectorInspectorLayerIds = (): string[] => {
        const ids: string[] = [];
        const candidateIds = new Set<string>();
        const ws = unifiedWorkspaceRef.current;
        const allowedUnifiedBases = new Set<string>();
        if (ws) {
          for (const layer of Object.values(ws.layersById)) {
            if (layer.groupId === "vectors_top" && layer.origin !== "aoi_boundary" && layer.origin !== "search_footprint") {
              allowedUnifiedBases.add(computeUnifiedBaseLayerId(layer.id));
            }
          }
        }
        const styleLayers = (map as unknown as { getStyle?: () => { layers?: Array<{ id?: string }> } }).getStyle?.()?.layers ?? [];
        for (const lyr of styleLayers) {
          const id = lyr?.id;
          if (!id) continue;
          if (isUnifiedMapLayerId(id)) {
            // Never let hollow AOI or search footprint layers hijack vector inspection.
            if (id.endsWith("-aoi-fill") || id.endsWith("-aoi-casing") || id.endsWith("-aoi-outline")) {
              continue;
            }
            const isVectorSuffix =
              id.endsWith("-fill") ||
              id.endsWith("-line") ||
              id.endsWith("-outline") ||
              id.endsWith("-point") ||
              id.endsWith("-circle");
            if (!isVectorSuffix) continue;
            if (ws) {
              const base = id.replace(/-(?:fill|line|outline|point|circle)$/, "");
              if (!allowedUnifiedBases.has(base)) continue;
            }
            candidateIds.add(id);
          } else if (
            id.startsWith("eostage-reg-lyr-") &&
            (id.endsWith("-fill") ||
              id.endsWith("-line") ||
              id.endsWith("-outline") ||
              id.endsWith("-point") ||
              id.endsWith("-circle"))
          ) {
            candidateIds.add(id);
          } else if (id.startsWith("globe-gee-vec-") || id.startsWith("globe-external-vector:")) {
            candidateIds.add(id);
          }
        }
        for (const id of candidateIds) {
          if (map.getLayer(id)) ids.push(id);
        }
        return ids;
      };

      const resolveVectorLayerMatch = (
        mapLayerId: string,
      ): { layerId: string; title: string; rawGeoJson?: unknown } => {
        const unifiedWs = unifiedWorkspaceRef.current;
        if (unifiedWs && isUnifiedMapLayerId(mapLayerId)) {
          for (const layer of Object.values(unifiedWs.layersById)) {
            const base = computeUnifiedBaseLayerId(layer.id);
            if (
              mapLayerId === `${base}-fill` ||
              mapLayerId === `${base}-line` ||
              mapLayerId === `${base}-outline` ||
              mapLayerId === `${base}-point` ||
              mapLayerId === `${base}-circle` ||
              mapLayerId === base
            ) {
              return {
                layerId: layer.id,
                title: layer.title || "",
                rawGeoJson:
                  layer.payload.renderKind === "geojson_vector" ? layer.payload.data : undefined,
              };
            }
          }
        }
        const regs = registryLayersRef.current ?? [];
        for (const rec of regs) {
          const base = makeReconcilerBaseLayerId(rec.id);
          if (
            mapLayerId === `${base}-fill` ||
            mapLayerId === `${base}-line` ||
            mapLayerId === `${base}-outline` ||
            mapLayerId === `${base}-point` ||
            mapLayerId === `${base}-circle` ||
            mapLayerId === base
          ) {
            return {
              layerId: rec.id,
              title: rec.title || "",
              rawGeoJson:
                rec.renderSpec.renderKind === "vector_geojson" ? rec.renderSpec.data : undefined,
            };
          }
        }
        const geeVec = findMatchingVectorLayerSource(
          mapLayerId,
          "globe-gee-vec-",
          layersRef.current.geeVectorLayers,
        );
        if (geeVec) {
          return { layerId: geeVec.id, title: geeVec.title || "", rawGeoJson: geeVec.geojson };
        }
        const extVec = findMatchingVectorLayerSource(
          mapLayerId,
          "globe-external-vector:",
          layersRef.current.externalVectors,
        );
        if (extVec) {
          return { layerId: extVec.id, title: extVec.title || "", rawGeoJson: extVec.geojson };
        }
        return { layerId: mapLayerId, title: "" };
      };

      const normalizeFeatureProps = (raw: unknown): Record<string, unknown> =>
        stripInternalVectorFeatureProps(normalizeVectorFeatureProps(raw));

      const onClick = (event: { point: { x: number; y: number }; originalEvent?: { detail?: number } }) => {
        if ((event.originalEvent?.detail ?? 1) >= 2) return;
        if (drawActiveRef.current) return;
        const coord = safeMapPointerLonLat({
          map: map as never,
          projection: projectionRef.current,
          point: event.point,
        });
        if (!coord) return;
        if (probeModeActiveRef.current && onMapProbeClickRef.current) {
          let queriedFeatures: Array<{ layerId: string; geometryType?: string; properties: Record<string, unknown> }> = [];
          if (styleReadyRef.current && typeof map.queryRenderedFeatures === "function") {
            const vectorLayerIds = collectVectorInspectorLayerIds();
            if (vectorLayerIds.length > 0) {
              try {
                const rawHits = map.queryRenderedFeatures(event.point as never, { layers: vectorLayerIds }) ?? [];
                queriedFeatures = rawHits
                  .slice(0, 8)
                  .map((feat: any) => ({
                    layerId: String(feat?.layer?.id ?? ""),
                    geometryType: typeof feat?.geometry?.type === "string" ? feat.geometry.type : undefined,
                    properties: normalizeFeatureProps(feat?.properties),
                  }))
                  .filter((feat) =>
                    Object.keys(feat.properties).some((key) => !key.startsWith("__")),
                  );
              } catch {
                queriedFeatures = [];
              }
            }
          }
          onMapProbeClickRef.current({ lon: coord[0], lat: coord[1], point: event.point, queriedFeatures });
          return;
        }
        if (onMapClickRef.current) {
          onMapClickRef.current(coord[1], coord[0]);
          return;
        }
        if (drawActiveRef.current) return;
        if (!styleReadyRef.current) return;
        if (onVectorFeatureClickRef.current && typeof map.queryRenderedFeatures === "function") {
          const vectorLayerIds = collectVectorInspectorLayerIds();
          if (vectorLayerIds.length > 0) {
            try {
              const vecHits = map.queryRenderedFeatures(event.point as never, { layers: vectorLayerIds }) ?? [];
              const topHit = vecHits[0] as any;
              if (topHit) {
                const rawMapLayerId = String(topHit?.layer?.id ?? vectorLayerIds[0] ?? "");
                const resolved = resolveVectorLayerMatch(rawMapLayerId);
                const originalFeature = resolveOriginalVectorFeature(
                  resolved.rawGeoJson,
                  topHit,
                  [coord[0], coord[1]],
                );
                const resolvedGeometry =
                  originalFeature?.geometry ??
                  (topHit?.geometry && typeof topHit.geometry === "object" ? topHit.geometry : null);
                const resolvedGeometryType =
                  typeof resolvedGeometry?.type === "string"
                    ? resolvedGeometry.type
                    : typeof topHit?.geometry?.type === "string"
                      ? topHit.geometry.type
                      : undefined;
                const cleanHitProps = normalizeFeatureProps(topHit?.properties);
                const resolvedProps = originalFeature
                  ? {
                      ...cleanHitProps,
                      ...stripInternalVectorFeatureProps(originalFeature.properties),
                    }
                  : cleanHitProps;
                onVectorFeatureClickRef.current({
                  layerId: resolved.layerId,
                  layerTitle: resolved.title,
                  geometryType: resolvedGeometryType,
                  properties: resolvedProps,
                  lon: coord[0],
                  lat: coord[1],
                  geometry: resolvedGeometry,
                });
                return;
              }
            } catch {
              // Ignore query errors during style transitions.
            }
          }
          onVectorFeatureClickRef.current(null);
        }
        const sceneSelectLayers = unifiedWorkspaceRef.current
          ? collectUnifiedFootprintLayerIds()
          : (map.getLayer("globe-scene-fill") ? ["globe-scene-fill"] : []);
        if (sceneSelectLayers.length > 0) {
          const hits = map.queryRenderedFeatures(event.point as never, { layers: sceneSelectLayers });
          const sceneId = (hits[0]?.properties as Record<string, unknown> | undefined)?.sceneId;
          if (typeof sceneId === "string" && sceneId) {
            onSceneSelectRef.current?.(sceneId);
          }
        }
      };

      // Scene footprint double-click zoom-to-focus (preserved alongside AOI vertex drag-edit!)
      const onDblClick = (event: {
        point: { x: number; y: number };
        preventDefault?: () => void;
        originalEvent?: { preventDefault?: () => void };
      }) => {
        if (drawActiveRef.current && drawModeRef.current === "polygon") return;
        const coord = safeMapPointerLonLat({
          map: map as never,
          projection: projectionRef.current,
          point: event.point,
        });
        if (!coord || !styleReadyRef.current) return;
        const hitLayers = unifiedWorkspaceRef.current
          ? collectUnifiedFootprintLayerIds()
          : ["globe-selected-fill", "globe-scene-fill"].filter((id) => Boolean(map.getLayer(id)));
        if (hitLayers.length === 0) return;
        const hits = map.queryRenderedFeatures(event.point as never, { layers: hitLayers });
        const sceneId = (hits[0]?.properties as Record<string, unknown> | undefined)?.sceneId;
        if (typeof sceneId !== "string" || !sceneId) return;

        event.preventDefault?.();
        event.originalEvent?.preventDefault?.();
        const feature =
          layersRef.current.scenes.features.find(
            (f) => (f.properties as Record<string, unknown> | undefined)?.sceneId === sceneId,
          ) ?? findUnifiedSceneFeature(sceneId);
        const isContinentalPass =
          (feature?.properties as Record<string, unknown> | undefined)?.isContinentalPass === true;
        const hasActiveAoi =
          layersRef.current.aoi.features.length > 0 ||
          Boolean(
            unifiedWorkspaceRef.current &&
            Object.values(unifiedWorkspaceRef.current.layersById).some(
              (layer) => layer.origin === "aoi_boundary" && layer.style.visible,
            ),
          );
        if (isContinentalPass && hasActiveAoi) {
          onSceneDoubleClickRef.current?.(sceneId);
          return;
        }
        const propBbox = (feature?.properties as Record<string, unknown> | undefined)?.bbox as
          | [number, number, number, number]
          | null
          | undefined;
        const rawPropBbox: Bbox | null =
          Array.isArray(propBbox) && propBbox.length === 4
            ? { west: propBbox[0], south: propBbox[1], east: propBbox[2], north: propBbox[3], crs: "EPSG:4326" }
            : null;
        const targetBbox: Bbox | null =
          resolveGlobeFocusBbox(rawPropBbox, feature?.geometry) ??
          bboxFromGeometry(feature?.geometry);
        if (pendingDblClickFocusTimerRef.current !== null) {
          globalThis.clearTimeout(pendingDblClickFocusTimerRef.current);
          pendingDblClickFocusTimerRef.current = null;
        }
        if (targetBbox) {
          // Defer camera focus past MapLibre's synchronous dblclick handler dispatch:
          // HandlerManager calls map.stop() immediately after synchronous event dispatch,
          // which would cancel a synchronous flyTo/fitBounds animation on frame 0.
          const focusGeometry = feature?.geometry;
          pendingDblClickFocusTimerRef.current = globalThis.setTimeout(() => {
            pendingDblClickFocusTimerRef.current = null;
            if (mapRef.current !== map || !styleReadyRef.current) return;
            applyCameraFocus(map, targetBbox, focusGeometry);
          }, 0);
        }
        onSceneDoubleClickRef.current?.(sceneId);
      };

      const onCameraMoveStart = () => {
        onContextMenuChangeRef.current?.(null);
      };

      const onContextMenu = (event: {
        point: { x: number; y: number };
        preventDefault?: () => void;
        originalEvent?: { clientX?: number; clientY?: number; preventDefault?: () => void };
      }) => {
        const coord = safeMapPointerLonLat({
          map: map as never,
          projection: projectionRef.current,
          point: event.point,
        });
        if (!coord) return;
        event.preventDefault?.();
        event.originalEvent?.preventDefault?.();
        const hostContainer = map.getContainer?.();
        const containerRect = hostContainer?.getBoundingClientRect?.();
        const containerWidth = hostContainer?.clientWidth || containerRect?.width || 1000;
        const containerHeight = hostContainer?.clientHeight || containerRect?.height || 600;
        const menuWidth = 242;
        const menuHeight = 112;
        const clampedX = Math.max(8, Math.min(event.point.x, Math.max(8, containerWidth - menuWidth - 8)));
        const clampedY = Math.max(8, Math.min(event.point.y, Math.max(8, containerHeight - menuHeight - 8)));
        onContextMenuChangeRef.current?.({
          lat: coord[1],
          lng: coord[0],
          x: clampedX,
          y: clampedY,
        });
      };

      const onSourceData = (event: { sourceId?: string; isSourceLoaded?: boolean; tile?: { state?: string } }) => {
        const sid = event?.sourceId;
        if (sid && (sid.startsWith("globe-image-catalog-") || sid.startsWith("eostage-uni-src-transient_catalog-preview"))) {
          if (event.tile?.state === "loaded") onPreviewTileEventRef.current?.(sid, "tileload");
          if (event.isSourceLoaded) onPreviewTileEventRef.current?.(sid, "load");
        }
        if (event?.sourceId === "basemap") {
          if (event.tile || event.isSourceLoaded) {
            onBaseTileEventRef.current?.("tileload");
          }
          if (event.isSourceLoaded) {
            onBaseTileEventRef.current?.("load");
          }
        }
      };

      const onMapError = (event: { sourceId?: string }) => {
        if (event?.sourceId === UI_SMOKE_LOCAL_TILE_ERROR_SOURCE_ID) {
          markUiSmoke("tile_error_handled", true);
          return;
        }
        if (event?.sourceId && (event.sourceId.startsWith("globe-image-catalog-") || event.sourceId.startsWith("eostage-uni-src-transient_catalog-preview"))) {
          onPreviewTileEventRef.current?.(event.sourceId, "tileerror");
        }
        if (!event?.sourceId || event.sourceId === "basemap") {
          markUiSmoke("tile_error_handled", true);
          onBaseTileEventRef.current?.("tileerror");
        }
      };

      // Middle-mouse or Shift/Alt+left-click direct orbit in 3D globe mode
      const canvas = map.getCanvas();
      let orbitStart: { x: number; y: number; bearing: number; pitch: number; dragWasEnabled: boolean } | null = null;
      const resetButtonZoom = () => {
        pendingZoomTargetRef.current = null;
      };
      const onCanvasPointerDown = (e: MouseEvent) => {
        if (projectionRef.current !== "globe") return;
        const isMiddle = e.button === 1;
        const isModifiedLeft = e.button === 0 && (e.shiftKey || e.altKey);
        if (!isMiddle && !isModifiedLeft) return;
        e.preventDefault?.();
        e.stopImmediatePropagation?.();
        const dragWasEnabled = Boolean(map.dragPan?.isEnabled?.());
        if (dragWasEnabled) map.dragPan?.disable?.();
        orbitStart = {
          x: e.clientX,
          y: e.clientY,
          bearing: map.getBearing(),
          pitch: map.getPitch(),
          dragWasEnabled,
        };
      };
      const onCanvasAuxClick = (e: MouseEvent) => {
        if (e.button === 1) {
          e.preventDefault?.();
          e.stopImmediatePropagation?.();
        }
      };
      const onWindowPointerMove = (e: MouseEvent) => {
        if (!orbitStart) return;
        if (projectionRef.current !== "globe") {
          const restoreDrag = orbitStart.dragWasEnabled;
          orbitStart = null;
          if (restoreDrag && !drawActiveRef.current) {
            map.dragPan?.enable?.(GLOBE_DRAG_PAN_OPTIONS);
          }
          return;
        }
        const dx = e.clientX - orbitStart.x;
        const dy = e.clientY - orbitStart.y;
        map.jumpTo({
          bearing: normalizeOrbitBearing(orbitStart.bearing + dx * 0.26),
          pitch: clampOrbitPitch(orbitStart.pitch - dy * 0.22),
        });
      };
      const onWindowPointerUp = () => {
        if (!orbitStart) return;
        const restoreDrag = orbitStart.dragWasEnabled;
        orbitStart = null;
        if (restoreDrag && !drawActiveRef.current) {
          map.dragPan?.enable?.(GLOBE_DRAG_PAN_OPTIONS);
        }
      };

      const onMapResize = () => {
        if (!pendingResizeFocusRef.current) return;
        pendingResizeFocusRef.current = false;
        setResizeFocusTick((tick) => tick + 1);
      };
      map.on("move", onMoveOrZoom as never);
      map.on("zoom", onMoveOrZoom as never);
      map.on("rotate", onMoveOrZoom as never);
      map.on("pitch", onMoveOrZoom as never);
      map.on("resize", onMapResize as never);
      map.on("zoomend", resetButtonZoom);
      map.on("moveend", resetButtonZoom);
      map.on("zoomstart", resetButtonZoom);
      canvas?.addEventListener("touchstart", resetButtonZoom, { passive: true });
      map.on("movestart", onCameraMoveStart as never);
      map.on("zoomstart", onCameraMoveStart as never);
      map.on("rotatestart", onCameraMoveStart as never);
      map.on("pitchstart", onCameraMoveStart as never);
      map.on("mousemove", onMouseMove as never);
      map.on("mouseout", onMouseOut as never);
      map.on("click", onClick as never);
      map.on("dblclick", onDblClick as never);
      map.on("contextmenu", onContextMenu as never);
      map.on("sourcedata", onSourceData as never);
      map.on("error", onMapError as never);
      canvas?.addEventListener("wheel", resetButtonZoom, { passive: true } as AddEventListenerOptions);
      canvas?.addEventListener("mousedown", onCanvasPointerDown as EventListener);
      canvas?.addEventListener("auxclick", onCanvasAuxClick as EventListener);
      window.addEventListener("mousemove", onWindowPointerMove);
      window.addEventListener("mouseup", onWindowPointerUp);
      window.addEventListener("pointerup", onWindowPointerUp);

      emitStatus(map);

      cleanupListenersRef.current = () => {
        if (pendingDblClickFocusTimerRef.current !== null) {
          globalThis.clearTimeout(pendingDblClickFocusTimerRef.current);
          pendingDblClickFocusTimerRef.current = null;
        }
        map.off?.("move", onMoveOrZoom as never);
        map.off?.("zoom", onMoveOrZoom as never);
        map.off?.("rotate", onMoveOrZoom as never);
        map.off?.("pitch", onMoveOrZoom as never);
        map.off?.("resize", onMapResize as never);
        map.off?.("zoomend", resetButtonZoom);
        map.off?.("moveend", resetButtonZoom);
        map.off?.("zoomstart", resetButtonZoom);
        canvas?.removeEventListener("touchstart", resetButtonZoom);
        resetButtonZoom();
        map.off?.("movestart", onCameraMoveStart as never);
        map.off?.("zoomstart", onCameraMoveStart as never);
        map.off?.("rotatestart", onCameraMoveStart as never);
        map.off?.("pitchstart", onCameraMoveStart as never);
        map.off?.("mousemove", onMouseMove as never);
        map.off?.("mouseout", onMouseOut as never);
        map.off?.("click", onClick as never);
        map.off?.("dblclick", onDblClick as never);
        map.off?.("contextmenu", onContextMenu as never);
        map.off?.("sourcedata", onSourceData as never);
        map.off?.("error", onMapError as never);
        canvas?.removeEventListener("wheel", resetButtonZoom);
        canvas?.removeEventListener("mousedown", onCanvasPointerDown as EventListener);
        canvas?.removeEventListener("auxclick", onCanvasAuxClick as EventListener);
        window.removeEventListener("mousemove", onWindowPointerMove);
        window.removeEventListener("mouseup", onWindowPointerUp);
        window.removeEventListener("pointerup", onWindowPointerUp);
      };
    },
    [applyCameraFocus, emitStatus, loadImage],
  );

  const handleBeforeStyleReload = useCallback(() => {
    styleReadyRef.current = false;
    reconcilerRef.current.onBeforeStyleReload();
    unifiedRendererRef.current.onBeforeStyleReload();
  }, []);

  const handleStyleReady = useCallback(
    (map: MapLibreMap, nextStyleVersion: number) => {
      styleReadyRef.current = true;
      styleEpochRef.current += 1;
      activeImageIdsRef.current.clear();
      activeImageCoordsRef.current.clear();
      inflightImageLoadsRef.current.clear();
      imageLoadTokenRef.current.clear();
      activeExtVectorIdsRef.current.clear();
      activeGeeVectorIdsRef.current.clear();
      activeExtraVectorIdsRef.current.clear();
      activeGeeRasterIdsRef.current.clear();
      activePmTilesSigRef.current = "";
      reconcilerRef.current.onBeforeStyleReload();
      unifiedRendererRef.current.onBeforeStyleReload();
      if (unifiedWorkspaceRef.current) {
        const hasEditableAoiPolygon = Boolean(machineRef.current.snapshot().activePolygon);
        const isAoiEditing = drawActiveRef.current && drawModeRef.current === "edit" && hasEditableAoiPolygon;
        unifiedRendererRef.current.reconcile(map as never, unifiedWorkspaceRef.current, {
          forceFullSync: true,
          projection: projectionRef.current,
          hideAoiLayers: isAoiEditing,
        });
        appliedSelectedIdRef.current = null;
        appliedHoveredIdRef.current = null;
        applySelectedInteractionState(map, selectedSceneIdRef.current);
        applyHoveredInteractionState(map, hoveredSceneIdRef.current);
        ensureAoiOnTop(map);
      } else {
        syncAllLayers(map);
      }
      emitStatus(map);
      setStyleVersion(nextStyleVersion);
    },
    [syncAllLayers, emitStatus, applySelectedInteractionState, applyHoveredInteractionState],
  );

  const handleMapDispose = useCallback(() => {
    if (pendingDblClickFocusTimerRef.current !== null) {
      globalThis.clearTimeout(pendingDblClickFocusTimerRef.current);
      pendingDblClickFocusTimerRef.current = null;
    }
    styleEpochRef.current += 1;
    activeImageIdsRef.current.clear();
    activeImageCoordsRef.current.clear();
    inflightImageLoadsRef.current.clear();
    imageLoadTokenRef.current.clear();
    reconcilerRef.current.dispose(mapRef.current as never);
    unifiedRendererRef.current.setSwipeSink(null);
    unifiedRendererRef.current.dispose(mapRef.current as never);
    cleanupListenersRef.current?.();
    cleanupListenersRef.current = null;
    aoiControllerRef.current?.detach();
    aoiControllerRef.current = null;
    swipeControllerRef.current?.dispose();
    swipeControllerRef.current = null;
    onZoomControlsChangeRef.current?.(null);
    onStatusChangeRef.current?.(null);
    mapRef.current = null;
    styleReadyRef.current = false;
  }, []);

  useEffect(() => () => {
    if (pendingDblClickFocusTimerRef.current !== null) {
      globalThis.clearTimeout(pendingDblClickFocusTimerRef.current);
      pendingDblClickFocusTimerRef.current = null;
    }
  }, []);

  // Re-sync layers whenever `layers`, `registryLayers`, `unifiedWorkspace`, or `styleVersion` changes.
  useEffect(() => {
    const map = mapRef.current;
    if (!map || !styleReadyRef.current) return;
    syncAllLayers(map);
  }, [layers, registryLayers, unifiedWorkspace, styleVersion, syncAllLayers]);

  // O(1) selected scene highlight via feature-state + tiny 1-feature overlay (zero setData on globe-scenes).
  useEffect(() => {
    const nextSelected = selectedSceneId ?? null;
    selectedSceneIdRef.current = nextSelected;
    const map = mapRef.current;
    if (!map || !styleReadyRef.current) return;
    applySelectedInteractionState(map, nextSelected);
  }, [selectedSceneId, styleVersion, applySelectedInteractionState]);

  // O(1) hovered scene highlight via feature-state (zero setData on any GeoJSON source).
  // When `hoverStore` is provided it is the sole authoritative live channel, preventing
  // dual-source fallback back to a stale scene ID on pointer leave.
  useEffect(() => {
    const resolvedHover = hoverStore ? hoverStore.getSnapshot() : (hoveredSceneId ?? null);
    hoveredSceneIdRef.current = resolvedHover;
    const map = mapRef.current;
    if (map && styleReadyRef.current) {
      applyHoveredInteractionState(map, resolvedHover);
    }
    if (!hoverStore) return;
    return hoverStore.subscribe(() => {
      const nextHover = hoverStore.getSnapshot();
      hoveredSceneIdRef.current = nextHover;
      const activeMap = mapRef.current;
      if (!activeMap || !styleReadyRef.current) return;
      applyHoveredInteractionState(activeMap, nextHover);
    });
  }, [hoveredSceneId, hoverStore, styleVersion, applyHoveredInteractionState]);

  // Fast-path swipe split slider update without rebuilding GeoJSON sources.
  const swipeActive = Boolean(unifiedWorkspace?.swipe.active || layers.swipe?.enabled);
  const effectiveSwipePosition = typeof swipePosition === "number"
    ? swipePosition
    : (unifiedWorkspace?.swipe.active
        ? unifiedWorkspace.swipe.splitRatio * 100
        : (layers.swipe?.positionPct ?? 50));
  useEffect(() => {
    if (!swipeControllerRef.current || !swipeActive) return;
    swipeControllerRef.current.setSplitPosition(effectiveSwipePosition);
  }, [swipeActive, effectiveSwipePosition]);

  // Sync AOI draw / edit mode onto PR1's `aoiDrawController` and re-sync
  // external `layers.aoi` (or unified workspace `aoi_boundary`) edits whenever not dragging.
  useEffect(() => {
    const controller = aoiControllerRef.current;
    if (!controller) return;
    let editSynced = false;
    if (drawActive && drawMode === "edit") {
      if (!machineRef.current.isDragging()) {
        let aoiGeometry: unknown = layers.aoi.features[0]?.geometry;
        if (!aoiGeometry && unifiedWorkspaceRef.current) {
          const aoiLayer = Object.values(unifiedWorkspaceRef.current.layersById).find(
            (layer) => layer.origin === "aoi_boundary" && layer.style.visible,
          );
          if (aoiLayer?.payload.renderKind === "aoi_outline") {
            if (aoiLayer.payload.geojson) {
              const raw = aoiLayer.payload.geojson as { type?: string; features?: Array<{ geometry?: unknown }>; geometry?: unknown };
              if (raw.type === "FeatureCollection" && Array.isArray(raw.features)) {
                aoiGeometry = raw.features[0]?.geometry;
              } else if (raw.type === "Feature" && raw.geometry) {
                aoiGeometry = raw.geometry;
              } else if (raw.type) {
                aoiGeometry = raw;
              }
            }
            const fallbackBbox = aoiLayer.payload.bbox ?? aoiLayer.bbox;
            if (!aoiGeometry && fallbackBbox && fallbackBbox.length === 4) {
              const [w, s, e, n] = fallbackBbox;
              aoiGeometry = {
                type: "Polygon",
                coordinates: [[[w, s], [e, s], [e, n], [w, n], [w, s]]],
              };
            }
          }
        }
        if (aoiGeometry) {
          editSynced = machineRef.current.syncFromExternalGeometry(aoiGeometry as never);
          if (!editSynced) {
            machineRef.current.clear();
          }
        } else {
          machineRef.current.clear();
        }
      } else {
        editSynced = Boolean(machineRef.current.snapshot().activePolygon);
      }
    } else if (!drawActive) {
      machineRef.current.clear();
    }
    const nextMode = drawActive && drawMode === "edit" && !editSynced
      ? "idle"
      : drawModeToInteraction(drawMode, drawActive);
    if (drawActive && projectionRef.current === "mercator" && mapRef.current) {
      snapMercatorNorthIfSkewed(mapRef.current);
    }
    controller.setMode(nextMode);
    controller.setLegacyPointMode(drawActive && drawMode === "point");
    if (mapRef.current && styleReadyRef.current) {
      syncAllLayers(mapRef.current);
      ensureAoiOnTop(mapRef.current);
    }
  }, [drawMode, drawActive, layers.aoi, unifiedWorkspace, styleVersion, syncAllLayers]);

  useEffect(() => {
    const map = mapRef.current as (MapLibreMap & { getCanvas?: () => HTMLCanvasElement | null }) | null;
    const canvas = typeof map?.getCanvas === "function" ? map.getCanvas() : null;
    if (!canvas) return;
    if (probeModeActive) {
      canvas.style.cursor = "crosshair";
    } else if (canvas.style.cursor === "crosshair") {
      canvas.style.cursor = "";
    }
    return () => {
      if (canvas.style.cursor === "crosshair") {
        canvas.style.cursor = "";
      }
    };
  }, [probeModeActive, styleVersion]);

  // Update projection in AOI controller when toggling 2D <-> 3D and refresh
  // mounted ImageSource coordinates so static quicklooks re-project cleanly.
  useEffect(() => {
    aoiControllerRef.current?.setProjection(projection);
    if (mapRef.current && styleReadyRef.current) {
      if (unifiedWorkspaceRef.current) {
        const hasEditableAoiPolygon = Boolean(machineRef.current.snapshot().activePolygon);
        const isAoiEditing = drawActiveRef.current && drawModeRef.current === "edit" && hasEditableAoiPolygon;
        unifiedRendererRef.current.reconcile(mapRef.current as never, unifiedWorkspaceRef.current, {
          projection,
          hideAoiLayers: isAoiEditing,
        });
        appliedSelectedIdRef.current = null;
        appliedHoveredIdRef.current = null;
        applySelectedInteractionState(mapRef.current, selectedSceneIdRef.current);
        applyHoveredInteractionState(mapRef.current, hoveredSceneIdRef.current);
        ensureAoiOnTop(mapRef.current);
      } else {
        syncAllLayers(mapRef.current);
      }
    }
    pendingZoomTargetRef.current = null;
    const map = mapRef.current;
    if (map && styleReadyRef.current && !unifiedWorkspaceRef.current) {
      for (const img of layersRef.current.images) {
        if (img.tileUrlTemplate || !img.url) continue;
        const sourceId = rasterSourceId(img);
        if ((img.id.startsWith("preview:") || img.id.startsWith("catalog-")) && !isSafeQuicklookOverlayBbox(img.bbox)) {
          continue;
        }
        const existing = map.getSource(sourceId);
        if (existing?.type === "image") {
          const coords = imageCoordinates(img.bbox)[0]!.slice(0, 4);
          (existing as ImageSource).setCoordinates?.(coords as never);
        }
      }
      map.triggerRepaint?.();
    }
    if (map) emitStatus(map);
  }, [projection, emitStatus]);

  // Clear transient drawing when clearEpoch increments.
  useEffect(() => {
    if (clearEpoch <= 0) return;
    machineRef.current.clear();
    aoiControllerRef.current?.syncVisuals();
  }, [clearEpoch]);

  // Allow one fresh initial camera fit when switching Agent sessions / workspaces.
  useEffect(() => {
    if (fitResetEpoch <= 0) return;
    lastFitSigRef.current = "";
  }, [fitResetEpoch]);

  // Focus camera when `fitBbox` or `focusBoundsRequest` updates (wait until visible so
  // hidden mounted views like ManualWorkbench do not consume a focus token at width=0).
  useEffect(() => {
    const map = mapRef.current;
    if (!isVisible) {
      prevVisibleRef.current = false;
      return;
    }
    if (!map || !styleReadyRef.current) return;
    const becameVisible = !prevVisibleRef.current;
    const focusToken = focusBoundsRequest ? (focusBoundsRequest.nonce ?? focusBoundsRequest.seq ?? 0) : -1;
    const resolvedFocusBbox = focusBoundsRequest
      ? resolveGlobeFocusBbox(focusBoundsRequest.bbox)
      : null;
    const resolvedFitBbox = resolveGlobeFocusBbox(fitBbox);
    const hasPendingFocus = Boolean(
      focusBoundsRequest && focusToken !== lastFocusSeqRef.current && resolvedFocusBbox,
    );
    const fitSig = resolvedFitBbox ? bboxSignature(resolvedFitBbox) : "";
    const hasPendingFit = Boolean(
      fitSig && fitSig !== lastFitSigRef.current && !(drawActiveRef.current && drawModeRef.current === "edit"),
    );
    const container = map.getContainer?.();
    const rect = container?.getBoundingClientRect?.();
    const rectW = Math.round(container?.clientWidth || rect?.width || 0);
    const rectH = Math.round(container?.clientHeight || rect?.height || 0);
    const canvas = map.getCanvas?.() as
      | (HTMLCanvasElement & { width?: number; height?: number; clientWidth?: number; clientHeight?: number })
      | undefined;
    const hasRealCanvas = typeof canvas?.width === "number";
    const padW = FOCUS_FIT_PADDING.left + FOCUS_FIT_PADDING.right;
    const padH = FOCUS_FIT_PADDING.top + FOCUS_FIT_PADDING.bottom;
    if (!hasPendingFocus && !hasPendingFit) {
      // Child-before-parent effect order: if we just flipped visible while parent focus
      // hasn't arrived yet, resize now so the incoming fitBounds uses real viewport dims.
      // Keep prevVisibleRef false if the real canvas is still 0x0 / smaller than padding.
      if (becameVisible) {
        if (hasRealCanvas && (rectW <= padW || rectH <= padH)) {
          pendingResizeFocusRef.current = true;
          return;
        }
        if (rectW > 0 && rectH > 0 && typeof map.resize === "function") {
          const canvasCssW = parseFloat(canvas?.style?.width || "") || canvas?.clientWidth || 0;
          const canvasCssH = parseFloat(canvas?.style?.height || "") || canvas?.clientHeight || 0;
          if (
            !hasRealCanvas ||
            canvasCssW === 0 ||
            canvasCssH === 0 ||
            Math.abs(canvasCssW - rectW) > 2 ||
            Math.abs(canvasCssH - rectH) > 2
          ) {
            pendingResizeFocusRef.current = false;
            map.resize();
          }
        }
      }
      prevVisibleRef.current = true;
      return;
    }

    // Ensure a map pre-mounted inside a hidden container (`display: none`) is resized to its
    // real viewport BEFORE computing `fitBounds` — otherwise MapLibre uses stale 400x300 or
    // 0x0 dimensions and either fits at the wrong zoom or silently drops the fit.
    if (hasRealCanvas && (rectW <= padW || rectH <= padH)) {
      pendingResizeFocusRef.current = true;
      return;
    }
    if (rectW > 0 && rectH > 0 && typeof map.resize === "function") {
      const canvasCssW = parseFloat(canvas?.style?.width || "") || canvas?.clientWidth || 0;
      const canvasCssH = parseFloat(canvas?.style?.height || "") || canvas?.clientHeight || 0;
      if (
        becameVisible ||
        (hasRealCanvas && (canvasCssW === 0 || canvasCssH === 0 || Math.abs(canvasCssW - rectW) > 2 || Math.abs(canvasCssH - rectH) > 2))
      ) {
        pendingResizeFocusRef.current = false;
        map.resize();
      }
    }
    prevVisibleRef.current = true;
    pendingResizeFocusRef.current = false;

    if (hasPendingFocus && focusBoundsRequest && resolvedFocusBbox) {
      lastFocusSeqRef.current = focusToken;
      if (resolvedFitBbox) lastFitSigRef.current = bboxSignature(resolvedFitBbox);
      applyCameraFocus(map, resolvedFocusBbox);
      return;
    }
    if (hasPendingFit && resolvedFitBbox) {
      lastFitSigRef.current = fitSig;
      applyCameraFocus(map, resolvedFitBbox);
    }
  }, [fitBbox, fitResetEpoch, focusBoundsRequest, isVisible, styleVersion, resizeFocusTick, applyCameraFocus]);

  return (
    <SharedMapLibreView
      basemapKey={basemapKey}
      basemapVisible={basemapVisible}
      tiandituToken={tiandituToken}
      cartoFallbackActive={cartoFallbackActive}
      projection={projection}
      placeLabelMode={placeLabelMode}
      worldBoundaryEnabled={worldBoundaryEnabled}
      terrainEnabled={terrainEnabled}
      minTerrainZoom={minTerrainZoom}
      allowGcj02Protocol={allowGcj02Protocol}
      initialBbox={resolveGlobeFocusBbox(focusBoundsRequest?.bbox ?? fitBbox)}
      className="relative z-0 isolate h-full w-full"
      resizeSuspended={resizeSuspended}
      loadRuntime={wrappedLoadRuntime}
      onMapReady={handleMapReady}
      onBeforeStyleReload={handleBeforeStyleReload}
      onStyleReady={handleStyleReady}
      onMapDispose={handleMapDispose}
      onError={onError}
      testId={projection === "globe" ? "workbench-globe-map" : "workbench-maplibre-map"}
    />
  );
}
