import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { GeoJSONSource, ImageSource, Map as MapLibreMap, RasterTileSource } from "maplibre-gl";
import { MapPin } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import type { Bbox, SceneRow } from "@/lib/bridge";
import { loadMapLibreRuntime } from "@/lib/spatial/maplibreRuntime";
import { buildGlobeLayers, imageCoordinates } from "@/lib/spatial/globeLayers";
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
  /** Step 05 mode: geocoded MintPy LOS velocity PNG overlay + lat/lon bounds `[south, west, north, east]`. */
  overlayDataUrl?: string | null;
  overlayBoundsLatLon?: readonly number[] | null;
  overlayOpacity?: number;
  referenceLat?: number | null;
  referenceLon?: number | null;
  activePixelLat?: number | null;
  activePixelLon?: number | null;
  pinnedPoints?: readonly InsarPinnedMapMarker[];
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
): Record<string, unknown> {
  const features: Array<Record<string, unknown>> = [];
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
  overlayDataUrl: string | null;
  overlayImage?: HTMLImageElement | null;
  validOverlayBbox: Bbox | null;
  overlayOpacity: number;
  referenceLat: number | null | undefined;
  referenceLon: number | null | undefined;
  activePixelLat: number | null | undefined;
  activePixelLon: number | null | undefined;
  pinnedPoints: readonly InsarPinnedMapMarker[] | undefined;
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
  > & { triggerRepaint?: () => void },
  data: InsarPreviewSyncData,
  state: InsarPreviewSyncState,
): void {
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

  // 1. Footprints GeoJSON source + layers
  const fpSource = map.getSource("insar-preview-footprints") as GeoJSONSource | undefined;
  const fpData = { type: "FeatureCollection", features: data.footprintFeatures };
  if (fpSource) {
    fpSource.setData(fpData as never);
  } else {
    map.addSource("insar-preview-footprints", {
      type: "geojson",
      data: fpData as never,
    });
    map.addLayer({
      id: "insar-preview-footprints-fill",
      type: "fill",
      source: "insar-preview-footprints",
      paint: {
        "fill-color": [
          "match",
          ["get", "orbit"],
          "ASCENDING",
          "#2563eb",
          "DESCENDING",
          "#d97706",
          "#0ea5e9",
        ],
        "fill-opacity": 0.14,
      },
    });
    map.addLayer({
      id: "insar-preview-footprints-line",
      type: "line",
      source: "insar-preview-footprints",
      paint: {
        "line-color": [
          "match",
          ["get", "orbit"],
          "ASCENDING",
          "#2563eb",
          "DESCENDING",
          "#d97706",
          "#0ea5e9",
        ],
        "line-width": 1.6,
        "line-opacity": 0.85,
      },
    });
  }

  // 2. Ensure marker source/layers exist BEFORE inserting overlay so markers stay on top
  const markerData = buildMarkerCollection(
    data.referenceLat,
    data.referenceLon,
    data.activePixelLat,
    data.activePixelLon,
    data.pinnedPoints,
  );
  const markerSource = map.getSource("insar-preview-markers") as GeoJSONSource | undefined;
  if (markerSource) {
    markerSource.setData(markerData as never);
  } else {
    map.addSource("insar-preview-markers", {
      type: "geojson",
      data: markerData as never,
    });
    map.addLayer({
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
    });
    map.addLayer({
      id: "insar-preview-markers-pinned",
      type: "circle",
      source: "insar-preview-markers",
      filter: ["==", ["get", "kind"], "insar_pinned"],
      paint: {
        "circle-color": ["get", "color"],
        "circle-radius": 5,
        "circle-stroke-color": "#ffffff",
        "circle-stroke-width": 1.8,
      },
    });
    map.addLayer({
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
    });
  }

  // 3. Dynamically add / update / remove raster overlay BELOW marker layers.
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
        const beforeId = map.getLayer("insar-preview-markers-ref")
          ? "insar-preview-markers-ref"
          : undefined;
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

  // 4. Re-fit camera whenever target bounds change
  const boundsKey = data.targetBounds
    ? data.targetBounds.map((v) => v.toFixed(6)).join(",")
    : null;
  if (boundsKey && boundsKey !== state.lastFittedBoundsKey && data.targetBounds) {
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
  overlayDataUrl = null,
  overlayBoundsLatLon = null,
  overlayOpacity = 0.85,
  referenceLat = null,
  referenceLon = null,
  activePixelLat = null,
  activePixelLon = null,
  pinnedPoints,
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
    return null;
  }, [footprintFeatures, validOverlayBbox]);

  // Always keep latest rendered props in a ref so async map.on("load") never reads stale closures.
  const latestDataRef = useRef<InsarPreviewSyncData>({
    footprintFeatures,
    overlayDataUrl,
    overlayImage: activeOverlayImage,
    validOverlayBbox,
    overlayOpacity,
    referenceLat,
    referenceLon,
    activePixelLat,
    activePixelLon,
    pinnedPoints,
    targetBounds,
    isDark,
  });
  latestDataRef.current = {
    footprintFeatures,
    overlayDataUrl,
    overlayImage: activeOverlayImage,
    validOverlayBbox,
    overlayOpacity,
    referenceLat,
    referenceLon,
    activePixelLat,
    activePixelLon,
    pinnedPoints,
    targetBounds,
    isDark,
  };

  const handleResize = useCallback(() => {
    const map = mapRef.current;
    if (!map) return;
    try {
      map.resize();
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
              {
                id: "basemap-labels",
                type: "raster",
                source: "basemap-labels",
                minzoom: 0,
                maxzoom: 19,
              },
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

        map.on("load", () => {
          if (cancelled) return;
          styleLoadedRef.current = true;
          syncStateRef.current.lastBasemapDark = initData.isDark;
          syncInsarPreviewMap(map, latestDataRef.current, syncStateRef.current);
        });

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
    overlayDataUrl,
    activeOverlayImage,
    validOverlayBbox,
    overlayOpacity,
    referenceLat,
    referenceLon,
    activePixelLat,
    activePixelLon,
    pinnedPoints,
    targetBounds,
    isDark,
  ]);

  if (!webglAvailable || mapError) {
    return (
      <div
        data-testid={testId}
        data-fallback="no-webgl"
        className={cn(
          "flex flex-col items-center justify-center gap-2 rounded-sp-sm border border-sp-line bg-sp-surface-muted/70 px-4 py-6 text-center text-xs text-sp-text-secondary",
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
        "relative w-full overflow-hidden rounded-sp-sm border border-sp-line bg-sp-surface",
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
