import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { GeoJSONSource, ImageSource, Map as MapLibreMap, RasterTileSource } from "maplibre-gl";
import { MapPin } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import type { Bbox, SceneRow } from "@/lib/bridge";
import { loadMapLibreRuntime } from "@/lib/spatial/maplibreRuntime";
import { buildGlobeLayers, imageCoordinates } from "@/lib/spatial/globeLayers";
import { AOI_BOUNDARY_SSOT } from "@/lib/spatial/aoiStyle";
import { INSAR_PREVIEW_PALETTE } from "@/lib/spatial/unifiedMapLibreRenderer";
import {
  ANCHOR_AOI_TOP,
  ANCHOR_BASEMAP,
  ANCHOR_CATALOG_FOOTPRINTS,
  ANCHOR_DECK_TOP,
  ANCHOR_PLACE_LABELS,
  ANCHOR_RASTER_BOTTOM,
  ANCHOR_RASTER_TOP,
  ANCHOR_SWIPE_CLIP,
  ANCHOR_VECTOR_TOP,
  createAnchorLayerSpec,
  ensureMapLayerAnchors,
} from "@/lib/spatial/mapLayerAnchors";
import { parseBoundsLatLonToBbox } from "@/lib/insarMapOverlay";
import { MINTPY_PLOT_COLORS } from "@/lib/insarMintpyPlot";
import { useDeferredMapResize } from "@/hooks/useDeferredMapResize";

export interface InsarPinnedMapMarker {
  id: string;
  label: string;
  color: string;
  lat: number | null | undefined;
  lon: number | null | undefined;
}

export interface InsarMapPreviewProps {
  /** Only mount WebGL MapLibre while route & tab are visible to avoid duplicate contexts. */
  active?: boolean;
  className?: string;
  /** Step 01 mode: Sentinel-1 scene footprints derived from staged scenes. */
  scenes?: readonly SceneRow[];
  /** Optional project AOI WGS84 bbox `[west, south, east, north]` rendered as a dashed AOI frame and fallback fit target. */
  aoiBbox?: readonly number[] | null;
  /** Step 05 mode: geocoded MintPy LOS velocity PNG overlay + lat/lon bounds `[south, west, north, east]`. */
  overlayDataUrl?: string | null;
  overlayBoundsLatLon?: readonly number[] | null;
  overlayOpacity?: number;
  referenceLat?: number | null;
  referenceLon?: number | null;
  activePixelLat?: number | null;
  activePixelLon?: number | null;
  pinnedPoints?: readonly InsarPinnedMapMarker[];
  transectStart?: { lat: number; lon: number } | null;
  transectEnd?: { lat: number; lon: number } | null;
  onClickLatLon?: (lat: number, lon: number) => void;
  testId?: string;
}

export type MapLibreImageCornerTuple = [
  [number, number],
  [number, number],
  [number, number],
  [number, number],
];

type BoundsTuple = [number, number, number, number]; // [west, south, east, north]

export const LIGHT_BASEMAP_TILE =
  "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Light_Gray_Base/MapServer/tile/{z}/{y}/{x}";
export const LIGHT_REFERENCE_TILE =
  "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Light_Gray_Reference/MapServer/tile/{z}/{y}/{x}";
export const DARK_BASEMAP_TILE =
  "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Dark_Gray_Base/MapServer/tile/{z}/{y}/{x}";
export const DARK_REFERENCE_TILE =
  "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Dark_Gray_Reference/MapServer/tile/{z}/{y}/{x}";

function loadOverlayImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    if (typeof Image === "undefined") {
      reject(new Error("Image constructor unavailable"));
      return;
    }
    const img = new Image();
    img.decoding = "async";
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("Failed to decode overlay image"));
    img.src = url;
  });
}

function readIsDarkTheme(): boolean {
  if (typeof document === "undefined") return false;
  const root = document.documentElement;
  return root.classList.contains("dark") || root.getAttribute("data-theme") === "dark";
}

function detectWebGLSupport(): boolean {
  if (typeof document === "undefined") return false;
  try {
    const canvas = document.createElement("canvas");
    const gl = canvas.getContext("webgl2") || canvas.getContext("webgl");
    return Boolean(gl);
  } catch {
    return false;
  }
}

/**
 * Unwraps `imageCoordinates(bbox)` (Position[][]) into the strict 4-corner
 * 2D tuple required by MapLibre GL `ImageSource` (`[[w,n],[e,n],[e,s],[w,s]]`).
 */
export function toMapLibreImageCoordinates(bbox: Bbox): MapLibreImageCornerTuple {
  const ring = imageCoordinates(bbox)[0];
  return [
    [Number(ring[0][0]), Number(ring[0][1])],
    [Number(ring[1][0]), Number(ring[1][1])],
    [Number(ring[2][0]), Number(ring[2][1])],
    [Number(ring[3][0]), Number(ring[3][1])],
  ];
}

/**
 * Extracts valid GeoJSON footprint features from real `SceneRow` records by
 * reusing `buildGlobeLayers` (handles `footprint_geojson` Feature/Collection/Geometry,
 * `footprint_bbox`, and dateline unwrapping).
 */
export function extractSceneFootprintFeatures(
  scenes: readonly SceneRow[] | undefined,
): Array<Record<string, unknown>> {
  if (!scenes || scenes.length === 0) return [];
  const orbitByKey = new Map<string, string>();
  const built = buildGlobeLayers({ scenes });
  for (let i = 0; i < scenes.length; i += 1) {
    const scene = scenes[i];
    const key = scene.product_key || scene.scene_id;
    if (key) {
      orbitByKey.set(key, String(scene.orbit_direction ?? "").toUpperCase());
    }
  }
  return built.scenes.features.map((feature) => {
    const props = (feature.properties ?? {}) as Record<string, unknown>;
    const sceneKey = String(props.sceneId ?? props.sceneLabel ?? "");
    const orbit = orbitByKey.get(sceneKey) ?? orbitByKey.get(String(props.sceneLabel ?? "")) ?? "";
    return {
      type: "Feature",
      id: feature.id,
      geometry: feature.geometry,
      properties: {
        ...props,
        orbit,
      },
    };
  });
}

function extendBoundsFromCoords(
  coords: unknown,
  acc: { w: number; s: number; e: number; n: number },
): void {
  if (!Array.isArray(coords)) return;
  if (coords.length >= 2 && typeof coords[0] === "number" && typeof coords[1] === "number") {
    const [lon, lat] = coords as [number, number];
    if (Number.isFinite(lon) && Number.isFinite(lat)) {
      acc.w = Math.min(acc.w, lon);
      acc.s = Math.min(acc.s, lat);
      acc.e = Math.max(acc.e, lon);
      acc.n = Math.max(acc.n, lat);
    }
    return;
  }
  for (const child of coords) {
    extendBoundsFromCoords(child, acc);
  }
}

function computeFeaturesBounds(features: readonly Record<string, unknown>[]): BoundsTuple | null {
  const acc = { w: Infinity, s: Infinity, e: -Infinity, n: -Infinity };
  for (const f of features) {
    const geom = f.geometry as { coordinates?: unknown; geometries?: unknown[] } | undefined;
    if (!geom) continue;
    if (Array.isArray(geom.geometries)) {
      for (const child of geom.geometries) {
        const g = child as { coordinates?: unknown } | undefined;
        if (g?.coordinates) extendBoundsFromCoords(g.coordinates, acc);
      }
    } else if (geom.coordinates) {
      extendBoundsFromCoords(geom.coordinates, acc);
    }
  }
  if (
    !Number.isFinite(acc.w) ||
    !Number.isFinite(acc.s) ||
    !Number.isFinite(acc.e) ||
    !Number.isFinite(acc.n)
  ) {
    return null;
  }
  if (!(acc.w < acc.e && acc.s < acc.n)) return null;
  return [acc.w, acc.s, acc.e, acc.n];
}

function buildMarkerCollection(
  refLat: number | null | undefined,
  refLon: number | null | undefined,
  pxLat: number | null | undefined,
  pxLon: number | null | undefined,
  pinnedPoints: readonly InsarPinnedMapMarker[] | undefined,
  transectStart?: { lat: number; lon: number } | null,
  transectEnd?: { lat: number; lon: number } | null,
): Record<string, unknown> {
  const features: Array<Record<string, unknown>> = [];
  const hasStart =
    transectStart != null &&
    Number.isFinite(transectStart.lat) &&
    Number.isFinite(transectStart.lon);
  const hasEnd =
    transectEnd != null &&
    Number.isFinite(transectEnd.lat) &&
    Number.isFinite(transectEnd.lon);
  if (hasStart && hasEnd) {
    features.push({
      type: "Feature",
      geometry: {
        type: "LineString",
        coordinates: [
          [transectStart.lon, transectStart.lat],
          [transectEnd.lon, transectEnd.lat],
        ],
      },
      properties: { kind: "insar_transect_line" },
    });
  }
  if (hasStart) {
    features.push({
      type: "Feature",
      geometry: { type: "Point", coordinates: [transectStart.lon, transectStart.lat] },
      properties: { kind: "insar_transect_endpoint", endpoint: "start" },
    });
  }
  if (hasEnd) {
    features.push({
      type: "Feature",
      geometry: { type: "Point", coordinates: [transectEnd.lon, transectEnd.lat] },
      properties: { kind: "insar_transect_endpoint", endpoint: "end" },
    });
  }
  if (refLat != null && refLon != null && Number.isFinite(refLat) && Number.isFinite(refLon)) {
    features.push({
      type: "Feature",
      geometry: { type: "Point", coordinates: [refLon, refLat] },
      properties: { kind: "insar_reference", label: "Ref ★" },
    });
  }
  if (pinnedPoints && pinnedPoints.length > 0) {
    for (const pin of pinnedPoints) {
      if (
        pin.lat != null &&
        pin.lon != null &&
        Number.isFinite(pin.lat) &&
        Number.isFinite(pin.lon)
      ) {
        features.push({
          type: "Feature",
          geometry: { type: "Point", coordinates: [pin.lon, pin.lat] },
          properties: {
            kind: "insar_pinned",
            id: pin.id,
            label: pin.label,
            color: pin.color,
          },
        });
      }
    }
  }
  if (pxLat != null && pxLon != null && Number.isFinite(pxLat) && Number.isFinite(pxLon)) {
    features.push({
      type: "Feature",
      geometry: { type: "Point", coordinates: [pxLon, pxLat] },
      properties: { kind: "insar_pixel", label: "" },
    });
  }
  return { type: "FeatureCollection", features };
}

export interface InsarPreviewSyncData {
  footprintFeatures: readonly Record<string, unknown>[];
  aoiBbox?: BoundsTuple | null;
  overlayDataUrl: string | null;
  overlayImage?: HTMLImageElement | null;
  validOverlayBbox: Bbox | null;
  overlayOpacity: number;
  referenceLat: number | null | undefined;
  referenceLon: number | null | undefined;
  activePixelLat: number | null | undefined;
  activePixelLon: number | null | undefined;
  pinnedPoints: readonly InsarPinnedMapMarker[] | undefined;
  transectStart?: { lat: number; lon: number } | null;
  transectEnd?: { lat: number; lon: number } | null;
  targetBounds: BoundsTuple | null;
  isDark: boolean;
}

export interface InsarPreviewSyncState {
  lastFittedBoundsKey: string | null;
  lastBasemapDark: boolean | null;
  lastOverlayImage?: HTMLImageElement | null;
  lastOverlayCoordsKey?: string | null;
}

/**
 * Pure idempotent synchronizer for the embedded MapLibre preview instance.
 * Exported for unit testing exact `ImageSource` 4-corner coordinates, dynamic
 * layer creation/removal, pre-decoded `HTMLImageElement` dedup, opacity updates,
 * marker ordering, and `fitBounds`.
 */
export function syncInsarPreviewMap(
  map: Pick<
    MapLibreMap,
    | "getSource"
    | "addSource"
    | "removeSource"
    | "getLayer"
    | "addLayer"
    | "removeLayer"
    | "setPaintProperty"
    | "fitBounds"
  > & {
    moveLayer?: MapLibreMap["moveLayer"];
    getStyle?: MapLibreMap["getStyle"];
    triggerRepaint?: () => void;
    getContainer?: () => { clientWidth: number; clientHeight: number } | null;
  },
  data: InsarPreviewSyncData,
  state: InsarPreviewSyncState,
): void {
  // Ensure the canonical 9-anchor skeleton exists on live MapLibre instances
  // (skipped safely on minimal test doubles that omit `getStyle`).
  if (typeof map.getStyle === "function") {
    ensureMapLayerAnchors(map as never);
  }
  const anchorBefore = (id: string): string | undefined =>
    map.getLayer(id) ? id : undefined;

  // 0. Sync keyless Esri light/dark basemap & reference label tiles when theme toggles
  if (state.lastBasemapDark !== null && state.lastBasemapDark !== data.isDark) {
    const basemapSource = map.getSource("basemap") as RasterTileSource | undefined;
    const tileUrl = data.isDark ? DARK_BASEMAP_TILE : LIGHT_BASEMAP_TILE;
    if (basemapSource && typeof basemapSource.setTiles === "function") {
      basemapSource.setTiles([tileUrl]);
    }
    const labelSource = map.getSource("basemap-labels") as RasterTileSource | undefined;
    const labelUrl = data.isDark ? DARK_REFERENCE_TILE : LIGHT_REFERENCE_TILE;
    if (labelSource && typeof labelSource.setTiles === "function") {
      labelSource.setTiles([labelUrl]);
    }
  }
  state.lastBasemapDark = data.isDark;

  // 1. Footprints GeoJSON source + layers (anchored beneath catalog footprints slot)
  const footprintBeforeId = anchorBefore(ANCHOR_CATALOG_FOOTPRINTS);
  const fpSource = map.getSource("insar-preview-footprints") as GeoJSONSource | undefined;
  const fpData = { type: "FeatureCollection", features: data.footprintFeatures };
  if (fpSource) {
    fpSource.setData(fpData as never);
  } else {
    map.addSource("insar-preview-footprints", {
      type: "geojson",
      data: fpData as never,
    });
    map.addLayer(
      {
        id: "insar-preview-footprints-fill",
        type: "fill",
        source: "insar-preview-footprints",
        paint: {
          "fill-color": [
            "match",
            ["get", "orbit"],
            "ASCENDING",
            INSAR_PREVIEW_PALETTE.ascending,
            "DESCENDING",
            INSAR_PREVIEW_PALETTE.descending,
            INSAR_PREVIEW_PALETTE.defaultOrbit,
          ],
          "fill-opacity": 0.14,
        },
      },
      footprintBeforeId,
    );
    map.addLayer(
      {
        id: "insar-preview-footprints-line",
        type: "line",
        source: "insar-preview-footprints",
        paint: {
          "line-color": [
            "match",
            ["get", "orbit"],
            "ASCENDING",
            INSAR_PREVIEW_PALETTE.ascending,
            "DESCENDING",
            INSAR_PREVIEW_PALETTE.descending,
            INSAR_PREVIEW_PALETTE.defaultOrbit,
          ],
          "line-width": 1.6,
          "line-opacity": 0.85,
        },
      },
      footprintBeforeId,
    );
  }

  // 1b. Optional project AOI hollow dual-casing outline (anchored beneath AOI top slot)
  const aoiBeforeId = anchorBefore(ANCHOR_AOI_TOP);
  const aoiFeatures = data.aoiBbox
    ? [
        {
          type: "Feature",
          geometry: {
            type: "Polygon",
            coordinates: [
              [
                [data.aoiBbox[0], data.aoiBbox[1]],
                [data.aoiBbox[2], data.aoiBbox[1]],
                [data.aoiBbox[2], data.aoiBbox[3]],
                [data.aoiBbox[0], data.aoiBbox[3]],
                [data.aoiBbox[0], data.aoiBbox[1]],
              ],
            ],
          },
          properties: { kind: "insar_aoi" },
        },
      ]
    : [];
  const aoiSource = map.getSource("insar-preview-aoi") as GeoJSONSource | undefined;
  const aoiData = { type: "FeatureCollection", features: aoiFeatures };
  if (aoiSource) {
    aoiSource.setData(aoiData as never);
  } else if (aoiFeatures.length > 0) {
    map.addSource("insar-preview-aoi", {
      type: "geojson",
      data: aoiData as never,
    });
    map.addLayer(
      {
        id: "insar-preview-aoi-casing",
        type: "line",
        source: "insar-preview-aoi",
        layout: {
          "line-join": AOI_BOUNDARY_SSOT.lineJoin,
          "line-cap": AOI_BOUNDARY_SSOT.lineCap,
        },
        paint: {
          "line-color": AOI_BOUNDARY_SSOT.casingColor,
          "line-width": AOI_BOUNDARY_SSOT.casingWidth,
          "line-opacity": AOI_BOUNDARY_SSOT.casingOpacity,
        },
      },
      aoiBeforeId,
    );
    map.addLayer(
      {
        id: "insar-preview-aoi-line",
        type: "line",
        source: "insar-preview-aoi",
        layout: {
          "line-join": AOI_BOUNDARY_SSOT.lineJoin,
          "line-cap": AOI_BOUNDARY_SSOT.lineCap,
        },
        paint: {
          "line-color": AOI_BOUNDARY_SSOT.outlineColor,
          "line-width": AOI_BOUNDARY_SSOT.outlineWidth,
          "line-dasharray": [4, 2],
          "line-opacity": AOI_BOUNDARY_SSOT.outlineOpacity,
        },
      },
      aoiBeforeId,
    );
  }

  // 2. Ensure marker source/layers exist under vector-top anchor BEFORE inserting overlay
  const markerBeforeId = anchorBefore(ANCHOR_VECTOR_TOP);
  const markerData = buildMarkerCollection(
    data.referenceLat,
    data.referenceLon,
    data.activePixelLat,
    data.activePixelLon,
    data.pinnedPoints,
    data.transectStart,
    data.transectEnd,
  );
  const markerSource = map.getSource("insar-preview-markers") as GeoJSONSource | undefined;
  if (markerSource) {
    markerSource.setData(markerData as never);
  } else {
    map.addSource("insar-preview-markers", {
      type: "geojson",
      data: markerData as never,
    });
    map.addLayer(
      {
        id: "insar-preview-markers-ref",
        type: "circle",
        source: "insar-preview-markers",
        filter: ["==", ["get", "kind"], "insar_reference"],
        paint: {
          "circle-color": MINTPY_PLOT_COLORS.referenceStar,
          "circle-radius": 6,
          "circle-stroke-color": MINTPY_PLOT_COLORS.referenceStarStroke,
          "circle-stroke-width": 2,
        },
      },
      markerBeforeId,
    );
    map.addLayer(
      {
        id: "insar-preview-markers-pinned",
        type: "circle",
        source: "insar-preview-markers",
        filter: ["==", ["get", "kind"], "insar_pinned"],
        paint: {
          "circle-color": ["get", "color"],
          "circle-radius": 5,
          "circle-stroke-color": INSAR_PREVIEW_PALETTE.pinnedStroke,
          "circle-stroke-width": 1.8,
        },
      },
      markerBeforeId,
    );
    map.addLayer(
      {
        id: "insar-preview-transect-line",
        type: "line",
        source: "insar-preview-markers",
        filter: ["==", ["get", "kind"], "insar_transect_line"],
        paint: {
          "line-color": MINTPY_PLOT_COLORS.correctedStroke,
          "line-width": 2.2,
          "line-dasharray": [3, 2],
        },
      },
      markerBeforeId,
    );
    map.addLayer(
      {
        id: "insar-preview-transect-endpoints",
        type: "circle",
        source: "insar-preview-markers",
        filter: ["==", ["get", "kind"], "insar_transect_endpoint"],
        paint: {
          "circle-color": MINTPY_PLOT_COLORS.correctedFill,
          "circle-radius": 5.5,
          "circle-stroke-color": MINTPY_PLOT_COLORS.crosshairRing,
          "circle-stroke-width": 2,
        },
      },
      markerBeforeId,
    );
    map.addLayer(
      {
        id: "insar-preview-markers-pixel",
        type: "circle",
        source: "insar-preview-markers",
        filter: ["==", ["get", "kind"], "insar_pixel"],
        paint: {
          "circle-color": MINTPY_PLOT_COLORS.crosshair,
          "circle-radius": 5,
          "circle-stroke-color": MINTPY_PLOT_COLORS.crosshairRing,
          "circle-stroke-width": 2,
        },
      },
      markerBeforeId,
    );
  }

  // 3. Dynamically add / update / remove raster overlay BELOW marker layers (and raster-top anchor).
  // Always upload a pre-decoded HTMLImageElement (never a raw `data:` URL) so
  // WKWebView CSP `connect-src` cannot block MapLibre's internal image fetch.
  const existingOverlay = map.getSource("insar-preview-overlay") as ImageSource | undefined;
  if (data.overlayDataUrl && data.validOverlayBbox) {
    if (data.overlayImage) {
      const coords = toMapLibreImageCoordinates(data.validOverlayBbox);
      const coordsKey = coords.map((pt) => `${pt[0].toFixed(6)},${pt[1].toFixed(6)}`).join(";");
      const overlayChanged =
        state.lastOverlayImage !== data.overlayImage || state.lastOverlayCoordsKey !== coordsKey;
      if (existingOverlay) {
        if (overlayChanged) {
          existingOverlay.updateImage({
            image: data.overlayImage,
            coordinates: coords,
          } as never);
          state.lastOverlayImage = data.overlayImage;
          state.lastOverlayCoordsKey = coordsKey;
          map.triggerRepaint?.();
        }
        if (map.getLayer("insar-preview-overlay-layer")) {
          map.setPaintProperty("insar-preview-overlay-layer", "raster-opacity", data.overlayOpacity);
        }
      } else {
        map.addSource("insar-preview-overlay", {
          type: "image",
          coordinates: coords,
        } as never);
        const created = map.getSource("insar-preview-overlay") as ImageSource | undefined;
        created?.updateImage({
          image: data.overlayImage,
          coordinates: coords,
        } as never);
        const beforeId =
          anchorBefore(ANCHOR_RASTER_TOP) ??
          (map.getLayer("insar-preview-markers-ref") ? "insar-preview-markers-ref" : undefined);
        map.addLayer(
          {
            id: "insar-preview-overlay-layer",
            type: "raster",
            source: "insar-preview-overlay",
            paint: { "raster-opacity": data.overlayOpacity, "raster-fade-duration": 0 },
          },
          beforeId,
        );
        state.lastOverlayImage = data.overlayImage;
        state.lastOverlayCoordsKey = coordsKey;
        map.triggerRepaint?.();
      }
    }
  } else {
    if (map.getLayer("insar-preview-overlay-layer")) {
      map.removeLayer("insar-preview-overlay-layer");
    }
    if (existingOverlay) {
      map.removeSource("insar-preview-overlay");
    }
    state.lastOverlayImage = null;
    state.lastOverlayCoordsKey = null;
  }

  // 3b. Enforce deterministic 9-anchor ordering when live MapLibre supports `moveLayer`.
  const moveLayerFn = map.moveLayer;
  if (typeof moveLayerFn === "function") {
    const moveBefore = (layerIds: readonly string[], anchorId: string) => {
      const target = anchorBefore(anchorId);
      if (!target) return;
      for (const id of layerIds) {
        if (map.getLayer(id)) moveLayerFn.call(map, id, target);
      }
    };
    moveBefore(["insar-preview-overlay-layer"], ANCHOR_RASTER_TOP);
    moveBefore(["insar-preview-footprints-fill", "insar-preview-footprints-line"], ANCHOR_CATALOG_FOOTPRINTS);
    moveBefore(
      [
        "insar-preview-transect-line",
        "insar-preview-transect-endpoints",
        "insar-preview-markers-ref",
        "insar-preview-markers-pinned",
        "insar-preview-markers-pixel",
      ],
      ANCHOR_VECTOR_TOP,
    );
    moveBefore(["insar-preview-aoi-casing", "insar-preview-aoi-line"], ANCHOR_AOI_TOP);
  }

  // 4. Re-fit camera whenever target bounds change (defer when container is hidden at 0x0)
  const boundsKey = data.targetBounds
    ? data.targetBounds.map((v) => v.toFixed(6)).join(",")
    : null;
  if (boundsKey && boundsKey !== state.lastFittedBoundsKey && data.targetBounds) {
    const containerEl = map.getContainer?.();
    const hasNonZeroViewport =
      !containerEl || (containerEl.clientWidth > 0 && containerEl.clientHeight > 0);
    if (hasNonZeroViewport) {
      state.lastFittedBoundsKey = boundsKey;
      try {
        map.fitBounds(
          [
            [data.targetBounds[0], data.targetBounds[1]],
            [data.targetBounds[2], data.targetBounds[3]],
          ],
          { padding: 28, duration: 0, maxZoom: 14 },
        );
      } catch {
        // ignore fitBounds error for degenerate viewport
      }
    }
  }
}

/**
 * Lightweight embedded MapLibre GL preview for InSAR Step 01 (Sentinel-1 footprints)
 * and Step 05 (geocoded MintPy LOS velocity raster overlay + reference/pinned/pixel markers).
 * Safely unmounts WebGL on route/tab exit, tracks ResizeObserver & theme, and degrades
 * cleanly when WebGL is unavailable.
 */
export function InsarMapPreview({
  active = true,
  className,
  scenes,
  aoiBbox = null,
  overlayDataUrl = null,
  overlayBoundsLatLon = null,
  overlayOpacity = 0.85,
  referenceLat = null,
  referenceLon = null,
  activePixelLat = null,
  activePixelLon = null,
  pinnedPoints,
  transectStart = null,
  transectEnd = null,
  onClickLatLon,
  testId = "insar-map-preview",
}: InsarMapPreviewProps) {
  const { t } = useI18n();
  const containerRef = useRef<HTMLDivElement | null>(null);
  const mapRef = useRef<MapLibreMap | null>(null);
  const [mapInstance, setMapInstance] = useState<MapLibreMap | null>(null);
  const styleLoadedRef = useRef(false);
  const syncStateRef = useRef<InsarPreviewSyncState>({
    lastFittedBoundsKey: null,
    lastBasemapDark: null,
  });
  const clickCbRef = useRef(onClickLatLon);
  clickCbRef.current = onClickLatLon;
  const [mapError, setMapError] = useState(false);
  const [isDark, setIsDark] = useState<boolean>(() => readIsDarkTheme());
  const webglAvailable = useMemo(() => detectWebGLSupport(), []);
  const overlayLoadTokenRef = useRef(0);
  const [decodedOverlay, setDecodedOverlay] = useState<{
    url: string;
    image: HTMLImageElement;
  } | null>(null);

  useEffect(() => {
    if (!active || !webglAvailable || !overlayDataUrl) {
      overlayLoadTokenRef.current += 1;
      setDecodedOverlay(null);
      return;
    }
    const token = (overlayLoadTokenRef.current += 1);
    void loadOverlayImage(overlayDataUrl)
      .then((image) => {
        if (overlayLoadTokenRef.current !== token) return;
        setDecodedOverlay({ url: overlayDataUrl, image });
      })
      .catch(() => {
        if (overlayLoadTokenRef.current !== token) return;
        setDecodedOverlay(null);
      });
    return () => {
      if (overlayLoadTokenRef.current === token) {
        overlayLoadTokenRef.current += 1;
      }
    };
  }, [active, webglAvailable, overlayDataUrl]);

  const activeOverlayImage =
    overlayDataUrl && decodedOverlay && decodedOverlay.url === overlayDataUrl
      ? decodedOverlay.image
      : null;

  useEffect(() => {
    if (typeof document === "undefined" || typeof MutationObserver === "undefined") return;
    const root = document.documentElement;
    const sync = () => setIsDark(readIsDarkTheme());
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(root, { attributes: true, attributeFilter: ["class", "data-theme"] });
    return () => observer.disconnect();
  }, []);

  const footprintFeatures = useMemo(() => extractSceneFootprintFeatures(scenes), [scenes]);

  const validAoiBounds = useMemo<BoundsTuple | null>(() => {
    if (!Array.isArray(aoiBbox) || aoiBbox.length < 4) return null;
    const [w, s, e, n] = aoiBbox.map(Number);
    if (![w, s, e, n].every(Number.isFinite)) return null;
    if (!(w < e && s < n) || Math.abs(s) > 90 || Math.abs(n) > 90) return null;
    return [w, s, e, n];
  }, [aoiBbox]);

  const validOverlayBbox = useMemo<Bbox | null>(
    () => parseBoundsLatLonToBbox(overlayBoundsLatLon),
    [overlayBoundsLatLon],
  );

  const targetBounds = useMemo<BoundsTuple | null>(() => {
    if (validOverlayBbox) {
      return [
        validOverlayBbox.west,
        validOverlayBbox.south,
        validOverlayBbox.east,
        validOverlayBbox.north,
      ];
    }
    if (footprintFeatures.length > 0) return computeFeaturesBounds(footprintFeatures);
    if (validAoiBounds) return validAoiBounds;
    return null;
  }, [footprintFeatures, validOverlayBbox, validAoiBounds]);

  // Always keep latest rendered props in a ref so async map.on("load") never reads stale closures.
  const latestDataRef = useRef<InsarPreviewSyncData>({
    footprintFeatures,
    aoiBbox: validAoiBounds,
    overlayDataUrl,
    overlayImage: activeOverlayImage,
    validOverlayBbox,
    overlayOpacity,
    referenceLat,
    referenceLon,
    activePixelLat,
    activePixelLon,
    pinnedPoints,
    transectStart,
    transectEnd,
    targetBounds,
    isDark,
  });
  latestDataRef.current = {
    footprintFeatures,
    aoiBbox: validAoiBounds,
    overlayDataUrl,
    overlayImage: activeOverlayImage,
    validOverlayBbox,
    overlayOpacity,
    referenceLat,
    referenceLon,
    activePixelLat,
    activePixelLon,
    pinnedPoints,
    transectStart,
    transectEnd,
    targetBounds,
    isDark,
  };

  const handleResize = useCallback(() => {
    const map = mapRef.current;
    if (!map) return;
    try {
      map.resize();
      if (styleLoadedRef.current && latestDataRef.current.targetBounds) {
        const container = containerRef.current;
        if (container && container.clientWidth > 0 && container.clientHeight > 0) {
          syncInsarPreviewMap(map, latestDataRef.current, syncStateRef.current);
        }
      }
    } catch {
      // ignore resize race during teardown
    }
  }, []);

  useDeferredMapResize(mapInstance, handleResize, !active);

  useEffect(() => {
    if (!active || !webglAvailable || !containerRef.current) return;
    let cancelled = false;
    let instance: MapLibreMap | null = null;
    styleLoadedRef.current = false;
    syncStateRef.current = {
      lastFittedBoundsKey: null,
      lastBasemapDark: null,
      lastOverlayImage: null,
      lastOverlayCoordsKey: null,
    };

    const init = async () => {
      try {
        const maplibre = await loadMapLibreRuntime();
        if (cancelled || !containerRef.current) return;
        const initData = latestDataRef.current;
        const map = new maplibre.Map({
          container: containerRef.current,
          attributionControl: false,
          style: {
            version: 8,
            sources: {
              basemap: {
                type: "raster",
                tiles: [initData.isDark ? DARK_BASEMAP_TILE : LIGHT_BASEMAP_TILE],
                tileSize: 256,
                maxzoom: 16,
              },
              "basemap-labels": {
                type: "raster",
                tiles: [initData.isDark ? DARK_REFERENCE_TILE : LIGHT_REFERENCE_TILE],
                tileSize: 256,
                maxzoom: 16,
              },
            },
            layers: [
              {
                id: "basemap",
                type: "raster",
                source: "basemap",
                minzoom: 0,
                maxzoom: 19,
              },
              createAnchorLayerSpec(ANCHOR_BASEMAP),
              createAnchorLayerSpec(ANCHOR_RASTER_BOTTOM),
              createAnchorLayerSpec(ANCHOR_RASTER_TOP),
              createAnchorLayerSpec(ANCHOR_SWIPE_CLIP),
              {
                id: "basemap-labels",
                type: "raster",
                source: "basemap-labels",
                minzoom: 0,
                maxzoom: 19,
              },
              createAnchorLayerSpec(ANCHOR_PLACE_LABELS),
              createAnchorLayerSpec(ANCHOR_CATALOG_FOOTPRINTS),
              createAnchorLayerSpec(ANCHOR_VECTOR_TOP),
              createAnchorLayerSpec(ANCHOR_DECK_TOP),
              createAnchorLayerSpec(ANCHOR_AOI_TOP),
            ],
          },
          center: initData.targetBounds
            ? [
                (initData.targetBounds[0] + initData.targetBounds[2]) / 2,
                (initData.targetBounds[1] + initData.targetBounds[3]) / 2,
              ]
            : [0, 20],
          zoom: initData.targetBounds ? 8 : 1.5,
        });
        instance = map;
        mapRef.current = map;
        setMapInstance(map);

        const syncOnReady = () => {
          if (cancelled) return;
          styleLoadedRef.current = true;
          if (syncStateRef.current.lastBasemapDark === null) {
            syncStateRef.current.lastBasemapDark = initData.isDark;
          }
          try {
            map.resize();
          } catch {
            // ignore resize race
          }
          syncInsarPreviewMap(map, latestDataRef.current, syncStateRef.current);
        };

        // Sync immediately on style.load (never block footprints/AOI/overlay behind slow external tiles)
        map.on("style.load", syncOnReady);
        map.on("load", syncOnReady);
        if (typeof map.isStyleLoaded === "function" && map.isStyleLoaded()) {
          syncOnReady();
        }
        if (typeof window !== "undefined" && typeof window.requestAnimationFrame === "function") {
          window.requestAnimationFrame(() => {
            if (!cancelled && mapRef.current === map) {
              try {
                map.resize();
              } catch {
                // ignore
              }
            }
          });
        }

        map.on("click", (ev) => {
          if (clickCbRef.current && ev?.lngLat) {
            clickCbRef.current(ev.lngLat.lat, ev.lngLat.lng);
          }
        });
      } catch {
        if (!cancelled) setMapError(true);
      }
    };

    void init();

    return () => {
      cancelled = true;
      styleLoadedRef.current = false;
      syncStateRef.current = {
        lastFittedBoundsKey: null,
        lastBasemapDark: null,
        lastOverlayImage: null,
        lastOverlayCoordsKey: null,
      };
      if (instance) {
        try {
          instance.remove();
        } catch {
          // ignore remove errors during unmount
        }
      }
      mapRef.current = null;
      setMapInstance(null);
    };
  }, [active, webglAvailable]);

  // Synchronize live footprints / overlay / opacity / markers / theme / bounds onto mounted map
  useEffect(() => {
    const map = mapRef.current;
    if (!map || !styleLoadedRef.current) return;
    syncInsarPreviewMap(map, latestDataRef.current, syncStateRef.current);
  }, [
    footprintFeatures,
    validAoiBounds,
    overlayDataUrl,
    activeOverlayImage,
    validOverlayBbox,
    overlayOpacity,
    referenceLat,
    referenceLon,
    activePixelLat,
    activePixelLon,
    pinnedPoints,
    transectStart,
    transectEnd,
    targetBounds,
    isDark,
  ]);

  if (!webglAvailable || mapError) {
    return (
      <div
        data-testid={testId}
        data-fallback="no-webgl"
        className={cn(
          "flex h-full min-h-[280px] flex-col items-center justify-center gap-2 rounded-sp-sm border border-sp-line bg-sp-surface-muted/70 px-4 py-6 text-center text-xs text-sp-text-secondary",
          className,
        )}
      >
        <MapPin className="h-5 w-5 text-sp-accent shrink-0" strokeWidth={1.75} />
        <div className="font-medium text-sp-text">
          {t("panels.hyp3.mapPreviewUnavailable")}
        </div>
        {footprintFeatures.length > 0 && (
          <div className="font-mono text-sp-text-secondary">
            {t("panels.hyp3.mapPreviewSceneCount", { count: String(footprintFeatures.length) })}
          </div>
        )}
        {targetBounds ? (
          <div className="font-mono text-xs text-sp-text-muted tabular-nums">
            [{targetBounds.map((v) => v.toFixed(3)).join(", ")}]
          </div>
        ) : (
          <div className="text-sp-text-muted">{t("panels.hyp3.mapPreviewNoBounds")}</div>
        )}
        {referenceLat != null && referenceLon != null && (
          <div className="font-mono text-xs text-sp-text-muted tabular-nums">
            {t("panels.hyp3.mapPreviewRefPoint")}: {referenceLat.toFixed(4)}, {referenceLon.toFixed(4)}
          </div>
        )}
      </div>
    );
  }

  return (
    <div
      data-testid={testId}
      data-engine="maplibre"
      className={cn(
        "relative h-full min-h-[280px] w-full overflow-hidden rounded-sp-sm border border-sp-line bg-sp-surface",
        className,
      )}
    >
      <div ref={containerRef} className="h-full w-full" />
      <div className="pointer-events-none absolute top-2 left-2 rounded-sp-sm border border-sp-line bg-sp-card/90 px-2 py-0.5 text-xs font-medium text-sp-text-secondary backdrop-blur-xs">
        {overlayDataUrl
          ? "MapLibre · LOS"
          : t("panels.hyp3.mapPreviewSceneCount", { count: String(footprintFeatures.length) })}
      </div>
    </div>
  );
}
