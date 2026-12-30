import { useCallback, useEffect, useRef, useState } from "react";
import type { Map as MapLibreMap } from "maplibre-gl";
import { useDeferredMapResize } from "@/hooks/useDeferredMapResize";
import type { Bbox } from "@/lib/bridge";
import type { PlaceLabelMode } from "@/lib/mapPlaceLabels";
import { markUiSmoke } from "@/lib/uiSmoke";
import {
  buildGlobeMapStyle,
  GLOBE_PLACE_LABEL_LAYER_IDS,
  GLOBE_SKY,
  GLOBE_WORLD_BOUNDARY_LAYER_ID,
  TERRAIN_ATTRIBUTION,
  TERRAIN_SOURCE_ID,
  TERRAIN_TILE_URL,
  type MapLibreProjectionType,
} from "@/lib/spatial/globeProtocol";
import {
  configureGlobeZoomHandlers,
  GLOBE_MAP_BEARING_SNAP_DEG,
  GLOBE_ZOOM_CONFIG,
} from "@/lib/spatial/globeCamera";
import {
  absNormalizedAngleDeg,
  applyProjectionGuardrails,
  computeSceneFocusCamera,
} from "@/lib/spatial/maplibreGuardrails";
import {
  loadMapLibreRuntime,
  MAP_DRAG_PAN_OPTIONS,
  type MapLibreRuntime,
} from "@/lib/spatial/maplibreRuntime";

export interface SharedMapLibreViewProps {
  basemapKey: string;
  basemapVisible?: boolean;
  tiandituToken?: string;
  cartoFallbackActive?: boolean;
  projection?: MapLibreProjectionType;
  placeLabelMode?: PlaceLabelMode;
  worldBoundaryEnabled?: boolean;
  terrainEnabled?: boolean;
  minTerrainZoom?: number;
  allowGcj02Protocol?: boolean;
  initialBbox?: Bbox | null;
  minHeight?: number;
  className?: string;
  resizeSuspended?: boolean;
  loadRuntime?: () => Promise<MapLibreRuntime>;
  onMapReady?: (map: MapLibreMap) => void;
  onBeforeStyleReload?: (map: MapLibreMap) => void;
  onStyleReady?: (map: MapLibreMap, styleVersion: number) => void;
  onMapDispose?: () => void;
  onError?: () => void;
  testId?: string;
}

/**
 * Shared single-instance MapLibre GL JS 2D/3D engine.
 * Supports seamless `mercator` <-> `globe` switching via `map.setProjection`
 * without recreating the WebGL context, preserving EOStage's zoom feel,
 * zero north-snapping (`bearingSnap: 0`), and all three production guardrails.
 */
export function SharedMapLibreView({
  basemapKey,
  basemapVisible = true,
  tiandituToken = "",
  cartoFallbackActive = false,
  projection = "mercator",
  placeLabelMode = "off",
  worldBoundaryEnabled = false,
  terrainEnabled = false,
  minTerrainZoom,
  allowGcj02Protocol = false,
  initialBbox = null,
  minHeight,
  className = "h-full w-full",
  resizeSuspended = false,
  loadRuntime = loadMapLibreRuntime,
  onMapReady,
  onBeforeStyleReload,
  onStyleReady,
  onMapDispose,
  onError,
  testId,
}: SharedMapLibreViewProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const mapRef = useRef<MapLibreMap | null>(null);
  const appliedStyleRef = useRef("");
  const styleReadyRef = useRef(false);
  const projectionRef = useRef<MapLibreProjectionType>(projection);
  const prevProjectionRef = useRef<MapLibreProjectionType>(projection);
  const appliedTerrainActiveRef = useRef<boolean | null>(null);
  const appliedSkyProjectionRef = useRef<MapLibreProjectionType | null>(null);
  const terrainRef = useRef(terrainEnabled);
  const minTerrainZoomRef = useRef(minTerrainZoom);
  const basemapVisibleRef = useRef(basemapVisible);
  const placeLabelModeRef = useRef<PlaceLabelMode>(placeLabelMode);
  const worldBoundaryEnabledRef = useRef<boolean>(worldBoundaryEnabled);
  const basemapKeyRef = useRef(basemapKey);
  const onMapReadyRef = useRef(onMapReady);
  const onBeforeStyleReloadRef = useRef(onBeforeStyleReload);
  const onStyleReadyRef = useRef(onStyleReady);
  const onMapDisposeRef = useRef(onMapDispose);
  const onErrorRef = useRef(onError);
  const [mapApi, setMapApi] = useState<MapLibreMap | null>(null);
  const [styleVersion, setStyleVersion] = useState(0);

  projectionRef.current = projection;
  terrainRef.current = terrainEnabled;
  minTerrainZoomRef.current = minTerrainZoom;
  basemapVisibleRef.current = basemapVisible;
  placeLabelModeRef.current = placeLabelMode;
  worldBoundaryEnabledRef.current = worldBoundaryEnabled;
  basemapKeyRef.current = basemapKey;
  onMapReadyRef.current = onMapReady;
  onBeforeStyleReloadRef.current = onBeforeStyleReload;
  onStyleReadyRef.current = onStyleReady;
  onMapDisposeRef.current = onMapDispose;
  onErrorRef.current = onError;

  const ensureTerrainSource = useCallback((map: MapLibreMap) => {
    try {
      if (!map.getSource(TERRAIN_SOURCE_ID)) {
        map.addSource(TERRAIN_SOURCE_ID, {
          type: "raster-dem",
          tiles: [TERRAIN_TILE_URL],
          tileSize: 256,
          maxzoom: 12,
          encoding: "terrarium",
          attribution: TERRAIN_ATTRIBUTION,
        });
      }
    } catch {
      // Blocked or malformed DEM must never break the map canvas.
    }
  }, []);

  const syncGuardrails = useCallback(
    (map: MapLibreMap, switchProjection: boolean) => {
      try {
        const reducedMotion = Boolean(
          typeof window !== "undefined"
          && window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches,
        );
        if (terrainRef.current && projectionRef.current === "globe") {
          ensureTerrainSource(map);
        }
        const previousProjection = prevProjectionRef.current;
        const result = applyProjectionGuardrails(map, {
          projection: projectionRef.current,
          previousProjection,
          previousTerrainActive: appliedTerrainActiveRef.current,
          terrainRequested: terrainRef.current,
          terrainSourceId: TERRAIN_SOURCE_ID,
          hillshadeLayerId: "globe-hillshade",
          switchProjection,
          reducedMotion,
          minTerrainZoom: minTerrainZoomRef.current,
        });
        appliedTerrainActiveRef.current = result.terrainActive;
        if (switchProjection) {
          prevProjectionRef.current = projectionRef.current;
        }
        if (typeof map.setSky === "function") {
          if (projectionRef.current === "globe" && appliedSkyProjectionRef.current !== "globe") {
            map.setSky(GLOBE_SKY);
            appliedSkyProjectionRef.current = "globe";
          } else if (projectionRef.current === "mercator" && appliedSkyProjectionRef.current === "globe") {
            map.setSky(undefined as never);
            appliedSkyProjectionRef.current = "mercator";
          }
        }
        if (map.getLayer("globe-basemap")) {
          map.setLayoutProperty("globe-basemap", "visibility", basemapVisibleRef.current ? "visible" : "none");
        }
      } catch {
        // Projection/terrain transitions must fail softly inside degraded WebGL environments.
      }
    },
    [ensureTerrainSource],
  );

  useEffect(() => {
    let disposed = false;
    void loadRuntime()
      .then((runtime) => {
        if (disposed || !containerRef.current) return;
        try {
          const initialCenter: [number, number] = initialBbox
            ? [(initialBbox.west + initialBbox.east) / 2, (initialBbox.south + initialBbox.north) / 2]
            : [110.37, 31.03];
          const map = new runtime.Map({
            container: containerRef.current,
            style: buildGlobeMapStyle({
              basemapKey,
              tiandituToken,
              cartoFallbackActive,
              placeLabelMode: placeLabelModeRef.current,
              worldBoundaryEnabled: worldBoundaryEnabledRef.current,
              projection: projectionRef.current,
              allowGcj02Protocol,
            }),
            center: initialCenter,
            zoom: 6,
            minZoom: GLOBE_ZOOM_CONFIG.minZoom,
            maxZoom: 21,
            maxPitch: 75,
            bearingSnap: GLOBE_MAP_BEARING_SNAP_DEG,
            dragRotate: false,
            pitchWithRotate: true,
            touchPitch: true,
            dragPan: MAP_DRAG_PAN_OPTIONS,
            attributionControl: false,
            refreshExpiredTiles: false,
            maxTileCacheSize: 512,
            trackResize: false,
            canvasContextAttributes: { antialias: true },
          });
          configureGlobeZoomHandlers(map);
          mapRef.current = map;
          appliedStyleRef.current = `${basemapKey}\u0000${tiandituToken}\u0000${allowGcj02Protocol ? "gcj" : "wgs"}\u0000${cartoFallbackActive ? "cf" : "ncf"}`;
          setMapApi(map);

          if (containerRef.current) {
            const initRect = containerRef.current.getBoundingClientRect();
            const initWidth = Math.round(initRect.width || containerRef.current.clientWidth || 0);
            const initHeight = Math.round(initRect.height || containerRef.current.clientHeight || 0);
            if (initWidth > 0 && initHeight > 0) {
              markUiSmoke("map_width", initWidth);
              markUiSmoke("map_height", initHeight);
              markUiSmoke("map_resized", true);
            }
          }

          if (initialBbox) {
            const cmd = computeSceneFocusCamera({
              bbox: initialBbox,
              currentBearing: map.getBearing(),
              width: containerRef.current.clientWidth || 640,
              maxZoom: 12,
              padding: 28,
              reducedMotion: true,
            });
            if (cmd?.kind === "flyTo") {
              map.jumpTo({ center: cmd.center, zoom: cmd.zoom, bearing: cmd.bearing });
            } else if (cmd?.kind === "fitBounds") {
              map.fitBounds(cmd.bounds, {
                padding: cmd.padding,
                maxZoom: cmd.maxZoom,
                bearing: cmd.bearing,
                duration: 0,
              });
            }
          }

          map.on("style.load", () => {
            if (disposed) return;
            styleReadyRef.current = true;
            appliedTerrainActiveRef.current = null;
            appliedSkyProjectionRef.current = null;
            syncGuardrails(map, true);
            setStyleVersion((v) => v + 1);
          });

          map.on("zoomend", () => {
            if (disposed || !styleReadyRef.current) return;
            syncGuardrails(map, false);
          });

          map.on("moveend", () => {
            if (disposed || !styleReadyRef.current) return;
            if (projectionRef.current !== "mercator") return;
            if (
              absNormalizedAngleDeg(map.getBearing()) > 0.001
              || Math.abs(map.getPitch()) > 0.001
            ) {
              syncGuardrails(map, false);
            }
          });

          onMapReadyRef.current?.(map);
        } catch {
          if (!disposed) onErrorRef.current?.();
        }
      })
      .catch(() => {
        if (!disposed) onErrorRef.current?.();
      });

    return () => {
      disposed = true;
      onMapDisposeRef.current?.();
      mapRef.current?.remove();
      mapRef.current = null;
      styleReadyRef.current = false;
    };
    // Single-instance map lifecycle: style, projection, and terrain update in place below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const signature = `${basemapKey}\u0000${tiandituToken}\u0000${allowGcj02Protocol ? "gcj" : "wgs"}\u0000${cartoFallbackActive ? "cf" : "ncf"}`;
    if (!mapApi || appliedStyleRef.current === signature) return;
    appliedStyleRef.current = signature;
    styleReadyRef.current = false;
    appliedTerrainActiveRef.current = null;
    appliedSkyProjectionRef.current = null;
    onBeforeStyleReloadRef.current?.(mapApi);
    mapApi.setStyle(
      buildGlobeMapStyle({
        basemapKey,
        tiandituToken,
        cartoFallbackActive,
        placeLabelMode: placeLabelModeRef.current,
        worldBoundaryEnabled: worldBoundaryEnabledRef.current,
        projection: projectionRef.current,
        allowGcj02Protocol,
      }),
    );
  }, [mapApi, basemapKey, tiandituToken, allowGcj02Protocol, cartoFallbackActive]);

  useEffect(() => {
    if (!mapApi || !styleReadyRef.current) return;
    syncGuardrails(mapApi, true);
  }, [mapApi, projection, terrainEnabled, basemapVisible, syncGuardrails]);

  useEffect(() => {
    if (!mapApi || !styleVersion || !styleReadyRef.current) return;
    const effectiveMode: PlaceLabelMode = basemapKeyRef.current === "googleHybrid" ? "off" : placeLabelMode;
    const entries: Array<[string, Exclude<PlaceLabelMode, "off">]> = [
      [GLOBE_PLACE_LABEL_LAYER_IDS.image, "image"],
      [GLOBE_PLACE_LABEL_LAYER_IDS.vector, "vector"],
      [GLOBE_PLACE_LABEL_LAYER_IDS.terrain, "terrain"],
    ];
    for (const [layerId, mode] of entries) {
      if (!mapApi.getLayer(layerId)) continue;
      mapApi.setLayoutProperty(layerId, "visibility", effectiveMode === mode ? "visible" : "none");
    }
    if (mapApi.getLayer(GLOBE_WORLD_BOUNDARY_LAYER_ID)) {
      mapApi.setLayoutProperty(
        GLOBE_WORLD_BOUNDARY_LAYER_ID,
        "visibility",
        worldBoundaryEnabled ? "visible" : "none",
      );
    }
  }, [mapApi, styleVersion, placeLabelMode, worldBoundaryEnabled, basemapKey]);

  useEffect(() => {
    if (!mapApi || !styleVersion || !styleReadyRef.current) return;
    onStyleReadyRef.current?.(mapApi, styleVersion);
  }, [mapApi, styleVersion]);

  const resize = useCallback(() => {
    const el = containerRef.current;
    let width = 0;
    let height = 0;
    if (el) {
      const rect = el.getBoundingClientRect();
      width = Math.round(rect.width || el.clientWidth || 0);
      height = Math.round(rect.height || el.clientHeight || 0);
      // Guard against hidden session containers (display:none -> 0x0) causing WebGL 0x0 resize glitches.
      if (width === 0 && height === 0) {
        return;
      }
    }
    mapApi?.resize();
    if (width > 0 && height > 0) {
      markUiSmoke("map_width", width);
      markUiSmoke("map_height", height);
      markUiSmoke("map_resized", true);
    }
  }, [mapApi]);
  useDeferredMapResize(mapApi, resize, resizeSuspended);

  return (
    <div
      ref={containerRef}
      data-testid={testId}
      data-map-projection={projection}
      className={className}
      style={minHeight ? { minHeight } : undefined}
    />
  );
}
