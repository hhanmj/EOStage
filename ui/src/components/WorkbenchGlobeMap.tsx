import { useCallback, useEffect, useRef, useState } from "react";
import { useDeferredMapResize } from "@/hooks/useDeferredMapResize";
import type { GeoJSONSource, ImageSource, Map as MapLibreMap, MapOptions } from "maplibre-gl";
import { useI18n } from "@/i18n";
import type { Bbox } from "@/lib/bridge";
import { buildGlobeMapStyle, GLOBE_PLACE_LABEL_LAYER_IDS, globePointerLonLat, GLOBE_SKY, TERRAIN_SOURCE_ID } from "@/lib/spatial/globeProtocol";
import { buildGlobeLayers, imageCoordinates, type GlobeLayers, type GlobeRasterOverlay } from "@/lib/spatial/globeLayers";
import { MAP_GENERAL_FOOTPRINT_COLOR } from "@/lib/sceneFootprintColor";
import type { PlaceLabelMode } from "@/lib/mapPlaceLabels";
import { canonicalizeLeafletPolygonRing, canonicalizeLeafletRectangle } from "@/lib/antimeridian";
import { sampleMapLibreMetersPerPixel } from "@/lib/mapScale";
import { resolveSceneFocusBbox } from "@/lib/nisarSubsetEstimate";
import {
  computeGlobeButtonTargetZoom,
  configureGlobeZoomHandlers,
  easeOutCubic,
  GLOBE_MAP_BEARING_SNAP_DEG,
  GLOBE_ZOOM_CONFIG,
  type PendingButtonZoom,
} from "@/lib/spatial/globeCamera";

export const GLOBE_DRAG_PAN_OPTIONS = { linearity: 0.35, maxSpeed: 900, deceleration: 3600 };

export type GlobeRuntime = {
  Map: new (options: MapOptions) => MapLibreMap;
};

export async function loadGlobeRuntime(): Promise<GlobeRuntime> {
  const maplibre = await import("maplibre-gl");
  if (typeof maplibre.setWorkerUrl === "function") {
    try {
      const worker = await import("maplibre-gl/dist/maplibre-gl-worker.mjs?url");
      if (worker.default) maplibre.setWorkerUrl(worker.default);
    } catch {
      // MapLibre's bundled worker remains the browser fallback.
    }
  }
  return maplibre as GlobeRuntime;
}

export async function loadGlobeImage(url: string, image: HTMLImageElement = new Image()): Promise<HTMLImageElement> {
  if (/^https?:\/\//i.test(url)) image.crossOrigin = "anonymous";
  return new Promise((resolve, reject) => {
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error("Globe overlay image failed to load"));
    image.src = url;
  });
}

function validBbox(bbox: Bbox): boolean {
  return [bbox.west, bbox.east, bbox.south, bbox.north].every(Number.isFinite)
    && bbox.west < bbox.east && bbox.south < bbox.north;
}

export function resolveGlobeFocusBbox(bbox: Bbox, geojson?: unknown): Bbox | null {
  const resolved = resolveSceneFocusBbox({
    footprint_bbox: bbox,
    footprint_geojson: geojson,
  });
  return resolved && validBbox(resolved) ? resolved : null;
}

function zoomForBbox(bbox: Bbox, width: number): number {
  const target = resolveGlobeFocusBbox(bbox);
  if (!target || width <= 0) return 2;
  const span = Math.max(target.east - target.west, (target.north - target.south) * 1.4);
  return Math.max(0, Math.min(12, Math.log2(360 * width / (256 * Math.max(span, 0.01))) - 1));
}

type GlobeDrawState = {
  start: [number, number] | null;
  current: [number, number] | null;
  vertices: [number, number][];
  hover: [number, number] | null;
};

function emptyDrawState(): GlobeDrawState {
  return { start: null, current: null, vertices: [], hover: null };
}

function drawPreviewData(state: GlobeDrawState, mode: "rect" | "polygon" | "point") {
  const features: any[] = [];
  if (mode === "rect" && state.start && state.current) {
    const [west, south] = state.start;
    const [east, north] = state.current;
    const coordinates = [[
      [west, south], [east, south], [east, north], [west, north], [west, south],
    ]];
    features.push({ type: "Feature", properties: { kind: "polygon" }, geometry: { type: "Polygon", coordinates } });
  }
  if (mode === "polygon" && state.vertices.length > 0) {
    const vertices = state.hover ? [...state.vertices, state.hover] : state.vertices;
    if (vertices.length > 1) {
      features.push({
        type: "Feature", properties: { kind: "line" },
        geometry: { type: "LineString", coordinates: vertices },
      });
    }
    if (state.vertices.length >= 3) {
      features.push({
        type: "Feature", properties: { kind: "polygon" },
        geometry: { type: "Polygon", coordinates: [[...state.vertices, state.vertices[0]]] },
      });
    }
    features.push({
      type: "Feature", properties: { kind: "vertices" },
      geometry: { type: "MultiPoint", coordinates: state.vertices },
    });
  }
  return { type: "FeatureCollection", features };
}

function syncDrawPreview(map: MapLibreMap, state: GlobeDrawState, mode: "rect" | "polygon" | "point") {
  const source = map.getSource("globe-draw-preview");
  const data = drawPreviewData(state, mode);
  if (source?.type === "geojson") (source as GeoJSONSource).setData(data as never);
  else map.addSource("globe-draw-preview", { type: "geojson", data: data as never });
  if (!map.getLayer("globe-draw-fill")) {
    map.addLayer({
      id: "globe-draw-fill", type: "fill", source: "globe-draw-preview",
      filter: ["==", ["get", "kind"], "polygon"],
      paint: { "fill-color": "#eab308", "fill-opacity": 0.12 },
    });
  }
  if (!map.getLayer("globe-draw-line")) {
    map.addLayer({
      id: "globe-draw-line", type: "line", source: "globe-draw-preview",
      filter: ["in", ["get", "kind"], ["literal", ["polygon", "line"]]],
      paint: { "line-color": "#facc15", "line-width": 3 },
    });
  }
  if (!map.getLayer("globe-draw-vertices")) {
    map.addLayer({
      id: "globe-draw-vertices", type: "circle", source: "globe-draw-preview",
      filter: ["==", ["get", "kind"], "vertices"],
      paint: { "circle-color": "#facc15", "circle-radius": 5, "circle-stroke-color": "#ffffff", "circle-stroke-width": 1 },
    });
  }
}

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
  resolution?: number;
  pointer?: [number, number] | null;
};

export function WorkbenchGlobeMap({
  basemapKey,
  tiandituToken,
  fitBbox,
  layers,
  onSceneSelect,
  onZoomControlsChange,
  onStatusChange,
  onContextMenuChange,
  terrainEnabled,
  placeLabelMode,
  placeLabelsEnabled,
  drawMode,
  drawActive,
  clearEpoch,
  onRectDraw,
  onPolygonDraw,
  onDrawActiveChange,
  loadRuntime = loadGlobeRuntime,
  loadImage = loadGlobeImage,
  resizeSuspended = false,
  focusBoundsRequest = null,
}: {
  basemapKey: string;
  tiandituToken: string;
  fitBbox: Bbox;
  layers: GlobeLayers;
  onSceneSelect?: (sceneId: string) => void;
  onZoomControlsChange?: (controls: GlobeZoomControls | null) => void;
  onStatusChange?: (status: GlobeMapStatus) => void;
  onContextMenuChange?: (menu: { x: number; y: number; lat: number; lng: number } | null) => void;
  terrainEnabled: boolean;
  placeLabelMode?: PlaceLabelMode;
  placeLabelsEnabled?: boolean;
  drawMode: "rect" | "polygon" | "point";
  drawActive: boolean;
  clearEpoch: number;
  onRectDraw: (bbox: Bbox) => void;
  onPolygonDraw: (ring: [number, number][]) => void;
  onDrawActiveChange: (active: boolean) => void;
  loadRuntime?: () => Promise<GlobeRuntime>;
  loadImage?: (url: string) => Promise<HTMLImageElement>;
  resizeSuspended?: boolean;
  /** One-shot Zoom-to-Layer fit request keyed by nonce; newer nonces always win. */
  focusBoundsRequest?: { bbox: Bbox; nonce: number; geojson?: unknown } | null;
}) {
  const resolvedPlaceLabelMode: PlaceLabelMode =
    placeLabelMode ?? (placeLabelsEnabled === false ? "off" : "image");
  const resolvedPlaceLabelModeRef = useRef(resolvedPlaceLabelMode);
  resolvedPlaceLabelModeRef.current = resolvedPlaceLabelMode;
  const { t } = useI18n();
  const containerRef = useRef<HTMLDivElement | null>(null);
  const mapRef = useRef<MapLibreMap | null>(null);
  const appliedStyleRef = useRef("");
  const styleReadyRef = useRef(false);
  const [mapApi, setMapApi] = useState<MapLibreMap | null>(null);
  const layersRef = useRef(layers);
  const appliedFocusRequestRef = useRef<{ bbox: Bbox; nonce: number } | null>(null);
  const selectRef = useRef(onSceneSelect);
  const zoomControlsCallbackRef = useRef(onZoomControlsChange);
  const statusCallbackRef = useRef(onStatusChange);
  const contextMenuCallbackRef = useRef(onContextMenuChange);
  const drawConfigRef = useRef({ drawMode, drawActive, onRectDraw, onPolygonDraw, onDrawActiveChange });
  const drawStateRef = useRef<GlobeDrawState>(emptyDrawState());
  const resetDrawRef = useRef<() => void>(() => {});
  const pendingButtonZoomRef = useRef<PendingButtonZoom | null>(null);
  layersRef.current = layers;
  selectRef.current = onSceneSelect;
  zoomControlsCallbackRef.current = onZoomControlsChange;
  statusCallbackRef.current = onStatusChange;
  contextMenuCallbackRef.current = onContextMenuChange;
  drawConfigRef.current = { drawMode, drawActive, onRectDraw, onPolygonDraw, onDrawActiveChange };
  const [styleVersion, setStyleVersion] = useState(0);
  const [error, setError] = useState(false);

  useEffect(() => {
    let disposed = false;
    let removeDrawListeners = () => {};
    let removeOrbitListeners = () => {};
    void loadRuntime().then((runtime) => {
      if (disposed || !containerRef.current) return;
      try {
        const map = new runtime.Map({
          container: containerRef.current,
          style: buildGlobeMapStyle({ basemapKey, tiandituToken, placeLabelMode: resolvedPlaceLabelModeRef.current }),
          center: [(fitBbox.west + fitBbox.east) / 2, (fitBbox.south + fitBbox.north) / 2],
          zoom: zoomForBbox(fitBbox, containerRef.current.clientWidth),
          minZoom: GLOBE_ZOOM_CONFIG.minZoom,
          maxZoom: GLOBE_ZOOM_CONFIG.maxZoom,
          maxPitch: 75,
          bearingSnap: GLOBE_MAP_BEARING_SNAP_DEG,
          dragRotate: false,
          pitchWithRotate: true,
          touchPitch: true,
          dragPan: GLOBE_DRAG_PAN_OPTIONS,
          attributionControl: false,
          refreshExpiredTiles: false,
          trackResize: false,
          canvasContextAttributes: { antialias: true },
        });
        configureGlobeZoomHandlers(map);
        mapRef.current = map;
        appliedStyleRef.current = `${basemapKey}\u0000${tiandituToken}`;
        setMapApi(map);
        const sampleResolution = (centerLat: number, zoom: number): number => {
          const width = containerRef.current?.clientWidth ?? 0;
          const height = containerRef.current?.clientHeight ?? 0;
          const camera = (map as unknown as {
            _camera?: { projectedCamera?: Parameters<typeof globePointerLonLat>[0] };
          })._camera?.projectedCamera;
          const checkGlobeRay = Boolean(
            camera && (
              camera.projection === "vertical-perspective"
              || (camera.projection === "globe" && (camera.globeness ?? 0) > 0)
            ),
          );
          return sampleMapLibreMetersPerPixel({
            width,
            height,
            unproject: (point) => {
              if (checkGlobeRay && !globePointerLonLat(camera, { x: point[0], y: point[1] })) {
                return null;
              }
              return map.unproject(point);
            },
            fallbackLatitude: centerLat,
            fallbackZoom: zoom,
          });
        };
        const reportStatus = (pointer?: [number, number] | null) => {
          const center = map.getCenter();
          const zoom = map.getZoom();
          statusCallbackRef.current?.({
            center: [center.lng, center.lat],
            zoom,
            pitch: map.getPitch(),
            bearing: map.getBearing(),
            resolution: sampleResolution(center.lat, zoom),
            pointer,
          });
        };
        const clearPendingButtonZoom = () => {
          pendingButtonZoomRef.current = null;
        };
        const stepGlobeZoom = (direction: 1 | -1) => {
          const targetZoom = computeGlobeButtonTargetZoom({
            currentZoom: map.getZoom(),
            direction,
            pendingTarget: pendingButtonZoomRef.current,
          });
          const reducedMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches;
          const duration = reducedMotion ? 0 : GLOBE_ZOOM_CONFIG.buttonDurationMs;
          pendingButtonZoomRef.current = duration > 0
            ? { zoom: targetZoom, expiresAt: Date.now() + duration + 80 }
            : null;
          map.easeTo({
            zoom: targetZoom,
            duration,
            easing: easeOutCubic,
          });
        };
        zoomControlsCallbackRef.current?.({
          zoomIn: () => stepGlobeZoom(1),
          zoomOut: () => stepGlobeZoom(-1),
          togglePitch: () => {
            clearPendingButtonZoom();
            map.easeTo({ pitch: map.getPitch() > 5 ? 0 : 55, duration: 380 });
          },
          resetNorth: () => {
            clearPendingButtonZoom();
            map.easeTo({ bearing: 0, pitch: 0, duration: 380 });
          },
          centerAt: (lng, lat) => {
            clearPendingButtonZoom();
            map.easeTo({ center: [lng, lat], duration: 380 });
          },
        });
        reportStatus();
        map.on("move", () => {
          if (disposed) return;
          contextMenuCallbackRef.current?.(null);
          reportStatus();
        });
        map.on("zoom", () => {
          if (disposed) return;
          contextMenuCallbackRef.current?.(null);
          reportStatus();
        });
        map.on("rotate", () => { if (!disposed) reportStatus(); });
        map.on("pitch", () => { if (!disposed) reportStatus(); });
        map.on("resize", () => { if (!disposed) reportStatus(); });
        map.on("load", () => { if (!disposed) reportStatus(); });
        map.on("style.load", () => {
          if (disposed) return;
          styleReadyRef.current = true;
          setStyleVersion((value) => value + 1);
        });
        const eventCoordinate = (event: { point: { x: number; y: number } }) => {
          const camera = (map as unknown as { _camera?: { projectedCamera?: Parameters<typeof globePointerLonLat>[0] } })._camera;
          return pointerCoordinates(map, camera?.projectedCamera, event.point);
        };
        const resetDraw = () => {
          drawStateRef.current = emptyDrawState();
          if (styleReadyRef.current) syncDrawPreview(map, drawStateRef.current, drawConfigRef.current.drawMode);
        };
        resetDrawRef.current = resetDraw;
        const appendUnique = (point: [number, number]) => {
          const vertices = drawStateRef.current.vertices;
          const last = vertices[vertices.length - 1];
          if (last) {
            const a = map.project(last);
            const b = map.project(point);
            if (Math.hypot(a.x - b.x, a.y - b.y) < 2) return;
          }
          drawStateRef.current.vertices = [...vertices, point];
        };
        const finishRect = () => {
          const state = drawStateRef.current;
          if (!state.start || !state.current) return;
          const authoritative = canonicalizeLeafletRectangle(state.start, state.current);
          resetDraw();
          if (authoritative?.kind === "bbox") drawConfigRef.current.onRectDraw(authoritative.bbox);
          if (authoritative?.kind === "polygon") drawConfigRef.current.onPolygonDraw(authoritative.ring);
        };
        const finishPolygon = () => {
          const vertices = drawStateRef.current.vertices;
          if (vertices.length < 3) {
            resetDraw();
            return;
          }
          const ring = canonicalizeLeafletPolygonRing(vertices);
          resetDraw();
          if (ring) drawConfigRef.current.onPolygonDraw(ring);
        };
        let orbit: { x: number; y: number; bearing: number; pitch: number; dragWasEnabled: boolean } | null = null;
        const endOrbit = () => {
          if (!orbit) return;
          const dragWasEnabled = orbit.dragWasEnabled;
          orbit = null;
          if (dragWasEnabled) map.dragPan.enable(GLOBE_DRAG_PAN_OPTIONS);
          else map.dragPan.disable();
          map.getCanvas().style.cursor = "";
        };
        const updateOrbit = (event: MouseEvent | PointerEvent) => {
          if (!orbit) return;
          event.preventDefault();
          const bearing = orbit.bearing + (event.clientX - orbit.x) * 0.26;
          const pitch = Math.max(0, Math.min(75, orbit.pitch - (event.clientY - orbit.y) * 0.22));
          map.jumpTo({ bearing, pitch });
        };
        const onCanvasMouseDown = (event: MouseEvent) => {
          clearPendingButtonZoom();
          if (drawConfigRef.current.drawActive) return;
          const middle = event.button === 1;
          const modifiedLeft = event.button === 0 && (event.shiftKey || event.altKey);
          if (!middle && !modifiedLeft) return;
          event.preventDefault();
          event.stopImmediatePropagation();
          orbit = {
            x: event.clientX, y: event.clientY,
            bearing: map.getBearing(), pitch: map.getPitch(),
            dragWasEnabled: map.dragPan.isEnabled(),
          };
          map.dragPan.disable();
          map.getCanvas().style.cursor = "grabbing";
        };
        const onAuxClick = (event: MouseEvent) => {
          if (event.button === 1) {
            event.preventDefault();
            event.stopImmediatePropagation();
          }
        };
        const canvas = map.getCanvas();
        canvas.addEventListener("mousedown", onCanvasMouseDown, true);
        canvas.addEventListener("auxclick", onAuxClick, true);
        canvas.addEventListener("wheel", clearPendingButtonZoom, { capture: true, passive: true });
        canvas.addEventListener("touchstart", clearPendingButtonZoom, { capture: true, passive: true });
        window.addEventListener("mousemove", updateOrbit);
        window.addEventListener("pointermove", updateOrbit);
        window.addEventListener("mouseup", endOrbit);
        window.addEventListener("pointerup", endOrbit);
        window.addEventListener("blur", endOrbit);
        removeOrbitListeners = () => {
          canvas.removeEventListener("mousedown", onCanvasMouseDown, true);
          canvas.removeEventListener("auxclick", onAuxClick, true);
          canvas.removeEventListener("wheel", clearPendingButtonZoom, true);
          canvas.removeEventListener("touchstart", clearPendingButtonZoom, true);
          window.removeEventListener("mousemove", updateOrbit);
          window.removeEventListener("pointermove", updateOrbit);
          window.removeEventListener("mouseup", endOrbit);
          window.removeEventListener("pointerup", endOrbit);
          window.removeEventListener("blur", endOrbit);
          endOrbit();
        };
        const onKeyDown = (event: KeyboardEvent) => {
          if (!drawConfigRef.current.drawActive) return;
          if (event.key === "Escape") {
            resetDraw();
            drawConfigRef.current.onDrawActiveChange(false);
          }
          if (event.key === "Enter" && drawConfigRef.current.drawMode === "polygon") finishPolygon();
        };
        const onWindowPointerUp = (event: PointerEvent) => {
          if (!drawConfigRef.current.drawActive || drawConfigRef.current.drawMode !== "rect") return;
          // MapLibre's mouseup owns in-canvas completion so it can ray-check the
          // final pointer position and use the exact release coordinate.
          if (event.target instanceof Node && containerRef.current?.contains(event.target)) return;
          resetDraw();
        };
        window.addEventListener("keydown", onKeyDown);
        window.addEventListener("pointerup", onWindowPointerUp);
        removeDrawListeners = () => {
          window.removeEventListener("keydown", onKeyDown);
          window.removeEventListener("pointerup", onWindowPointerUp);
        };
        map.on("mousemove", (event) => {
          if (disposed) return;
          const coordinate = eventCoordinate(event);
          reportStatus(coordinate);
          const config = drawConfigRef.current;
          if (config.drawActive && coordinate) {
            if (config.drawMode === "rect" && drawStateRef.current.start) {
              drawStateRef.current.current = coordinate;
            } else if (config.drawMode === "polygon" && drawStateRef.current.vertices.length) {
              drawStateRef.current.hover = coordinate;
            }
            if (styleReadyRef.current) syncDrawPreview(map, drawStateRef.current, config.drawMode);
          }
          map.getCanvas().style.cursor = coordinate === null
            ? config.drawActive ? "not-allowed" : "default"
            : config.drawActive ? "crosshair" : "";
        });
        map.on("mouseout", () => { if (!disposed) reportStatus(); });
        map.on("mousedown", (event) => {
          const config = drawConfigRef.current;
          if (!config.drawActive || config.drawMode !== "rect") return;
          const coordinate = eventCoordinate(event);
          if (!coordinate) return;
          event.preventDefault();
          drawStateRef.current = { start: coordinate, current: coordinate, vertices: [], hover: null };
          if (styleReadyRef.current) syncDrawPreview(map, drawStateRef.current, config.drawMode);
        });
        map.on("mouseup", (event) => {
          const config = drawConfigRef.current;
          if (!config.drawActive || config.drawMode !== "rect" || !drawStateRef.current.start) return;
          const coordinate = eventCoordinate(event);
          if (!coordinate) {
            resetDraw();
            return;
          }
          drawStateRef.current.current = coordinate;
          finishRect();
        });
        map.on("click", (event) => {
          const config = drawConfigRef.current;
          const coordinate = eventCoordinate(event);
          if (!coordinate) return;
          if (config.drawActive) {
            if (config.drawMode === "polygon" && (event.originalEvent?.detail ?? 1) <= 1) {
              const first = drawStateRef.current.vertices[0];
              if (first && drawStateRef.current.vertices.length >= 3) {
                const a = map.project(first);
                if (Math.hypot(a.x - event.point.x, a.y - event.point.y) <= 10) {
                  finishPolygon();
                  return;
                }
              }
              appendUnique(coordinate);
              drawStateRef.current.hover = null;
              if (styleReadyRef.current) syncDrawPreview(map, drawStateRef.current, config.drawMode);
            }
            return;
          }
          if (!map.getLayer("globe-scene-fill")) return;
          const features = map.queryRenderedFeatures(event.point, { layers: ["globe-scene-fill"] });
          const sceneId = features[0]?.properties?.sceneId;
          if (typeof sceneId === "string") selectRef.current?.(sceneId);
        });
        map.on("contextmenu", (event) => {
          event.preventDefault();
          const coordinate = eventCoordinate(event);
          if (!coordinate || !containerRef.current) return;
          const width = containerRef.current.clientWidth;
          const height = containerRef.current.clientHeight;
          const x = Math.max(8, Math.min(event.point.x, Math.max(8, width - 242 - 8)));
          const y = Math.max(8, Math.min(event.point.y, Math.max(8, height - 112 - 8)));
          contextMenuCallbackRef.current?.({ x, y, lat: coordinate[1], lng: coordinate[0] });
        });
        map.on("dblclick", (event) => {
          const config = drawConfigRef.current;
          if (!config.drawActive || config.drawMode !== "polygon") return;
          event.preventDefault();
          finishPolygon();
        });
      } catch {
        if (!disposed) setError(true);
      }
    }).catch(() => { if (!disposed) setError(true); });
    return () => {
      disposed = true;
      removeDrawListeners();
      removeOrbitListeners();
      mapRef.current?.remove();
      mapRef.current = null;
      styleReadyRef.current = false;
      zoomControlsCallbackRef.current?.(null);
    };
    // The map is created once; style changes are handled below without losing overlays.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const signature = `${basemapKey}\u0000${tiandituToken}`;
    if (!mapApi || appliedStyleRef.current === signature) return;
    appliedStyleRef.current = signature;
    styleReadyRef.current = false;
    mapApi.setStyle(buildGlobeMapStyle({ basemapKey, tiandituToken, placeLabelMode: resolvedPlaceLabelModeRef.current }));
  }, [basemapKey, tiandituToken, mapApi]);

  useEffect(() => {
    if (!mapApi || !styleVersion || !styleReadyRef.current) return;
    const effectiveMode: PlaceLabelMode = basemapKey === "googleHybrid" ? "off" : resolvedPlaceLabelMode;
    const entries: Array<[string, Exclude<PlaceLabelMode, "off">]> = [
      [GLOBE_PLACE_LABEL_LAYER_IDS.image, "image"],
      [GLOBE_PLACE_LABEL_LAYER_IDS.vector, "vector"],
      [GLOBE_PLACE_LABEL_LAYER_IDS.terrain, "terrain"],
    ];
    for (const [layerId, mode] of entries) {
      if (!mapApi.getLayer(layerId)) continue;
      mapApi.setLayoutProperty(layerId, "visibility", effectiveMode === mode ? "visible" : "none");
    }
  }, [mapApi, styleVersion, basemapKey, resolvedPlaceLabelMode]);

  useEffect(() => {
    if (!mapApi || !focusBoundsRequest) return;
    if (appliedFocusRequestRef.current === focusBoundsRequest) return;
    appliedFocusRequestRef.current = focusBoundsRequest;
    const targetBbox = resolveGlobeFocusBbox(focusBoundsRequest.bbox, focusBoundsRequest.geojson);
    if (!targetBbox) return;
    pendingButtonZoomRef.current = null;
    const reducedMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches;
    mapApi.fitBounds(
      [[targetBbox.west, targetBbox.south], [targetBbox.east, targetBbox.north]],
      { padding: 40, maxZoom: 13, duration: reducedMotion ? 0 : 300, bearing: mapApi.getBearing() },
    );
  }, [mapApi, focusBoundsRequest]);

  useEffect(() => {
    if (!mapApi || !validBbox(fitBbox)) return;
    pendingButtonZoomRef.current = null;
    const reducedMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches;
    mapApi.fitBounds(
      [[fitBbox.west, fitBbox.south], [fitBbox.east, fitBbox.north]],
      { padding: 40, duration: reducedMotion ? 0 : 300, bearing: mapApi.getBearing() },
    );
  }, [mapApi, fitBbox.west, fitBbox.south, fitBbox.east, fitBbox.north]);

  useEffect(() => {
    resetDrawRef.current();
    if (!mapApi) return;
    const dragWasEnabled = mapApi.dragPan.isEnabled();
    const doubleClickWasEnabled = mapApi.doubleClickZoom.isEnabled();
    if (drawActive && (drawMode === "rect" || drawMode === "polygon")) mapApi.dragPan.disable();
    if (drawActive && drawMode === "polygon") mapApi.doubleClickZoom.disable();
    mapApi.getCanvas().style.cursor = drawActive ? "crosshair" : "";
    return () => {
      if (dragWasEnabled) mapApi.dragPan.enable(GLOBE_DRAG_PAN_OPTIONS);
      else mapApi.dragPan.disable();
      if (doubleClickWasEnabled) mapApi.doubleClickZoom.enable();
      else mapApi.doubleClickZoom.disable();
    };
  }, [mapApi, drawActive, drawMode, clearEpoch]);

  useEffect(() => {
    const map = mapApi;
    if (!map || !styleVersion || !styleReadyRef.current) return;
    try {
      if (!map.getSource(TERRAIN_SOURCE_ID)) {
        map.addSource(TERRAIN_SOURCE_ID, {
          type: "raster-dem",
          tiles: ["https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png"],
          tileSize: 256,
          maxzoom: 12,
          encoding: "terrarium",
          attribution: "AWS Terrain Tiles",
        });
      }
      map.setTerrain(terrainEnabled ? { source: TERRAIN_SOURCE_ID, exaggeration: 1.0 } : null);
      if (map.getLayer("globe-hillshade")) {
        map.setLayoutProperty("globe-hillshade", "visibility", terrainEnabled ? "visible" : "none");
      }
      if (typeof map.setSky === "function") map.setSky(GLOBE_SKY);
    } catch {
      // Terrain is an enhancement; a blocked or malformed DEM must not break the globe.
    }
  }, [mapApi, styleVersion, terrainEnabled]);

  useEffect(() => {
    const map = mapApi;
    if (!map || !styleVersion || !styleReadyRef.current) return;
    const data = layersRef.current;
    const aoiScale = typeof data.aoiOpacity === "number" ? Math.max(0, Math.min(1, data.aoiOpacity)) : 1;
    syncCollection(map, "globe-aoi", data.aoi, "globe-aoi-fill", "#facc15", "#eab308", 3, 0.12 * aoiScale, aoiScale);
    syncSceneCollection(map, "globe-scenes", data.scenes, "globe-scene-fill", data.scenesOpacity);
    syncSelectedSceneCollection(map, "globe-selected", data.selectedScenes, "globe-selected-fill", data.scenesOpacity);
    void syncImages(map, data.images, loadImage, () => styleReadyRef.current);
    syncExternalVectors(map, data.externalVectors ?? []);
    syncDrawPreview(map, drawStateRef.current, drawConfigRef.current.drawMode);
    // Style rebuilds create fresh sources; styleVersion re-applies the same frozen data.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [layers, styleVersion, mapApi, loadImage]);

  const resizeGlobe = useCallback(() => { mapApi?.resize(); }, [mapApi]);
  useDeferredMapResize(mapApi, resizeGlobe, resizeSuspended);

  return (
    <div className={`absolute inset-0 z-0 bg-[#0b1324] ${drawActive ? "cursor-crosshair" : ""}`} data-testid="workbench-globe-map" data-map-mode="3d">
      <div ref={containerRef} className="h-full w-full" />
      {error ? (
        <div role="alert" className="absolute inset-x-4 top-4 rounded-sp-md border border-sp-line bg-sp-surface p-3 text-sm text-sp-text">
          {t("panels.map.globeUnavailable")}
        </div>
      ) : null}
    </div>
  );
}

function pointerCoordinates(
  map: MapLibreMap,
  camera: Parameters<typeof globePointerLonLat>[0],
  point: { x: number; y: number },
): [number, number] | null {
  // At high zoom the globe projection is intentionally flat; unproject is exact there.
  if (camera?.projection === "globe" && (camera.globeness ?? 0) <= 0) {
    const coordinate = map.unproject([point.x, point.y]);
    return [coordinate.lng, coordinate.lat];
  }
  return globePointerLonLat(camera, point);
}

function syncCollection(
  map: MapLibreMap,
  sourceId: string,
  data: GlobeLayers["aoi"],
  layerId: string,
  stroke: string,
  fill: string,
  width: number,
  opacity: number,
  lineOpacity = 1,
) {
  const source = map.getSource(sourceId);
  if (source?.type === "geojson") (source as GeoJSONSource).setData(data as never);
  else map.addSource(sourceId, { type: "geojson", data: data as never });
  if (!map.getLayer(layerId)) {
    map.addLayer({
      id: layerId, type: "fill", source: sourceId,
      paint: { "fill-color": fill, "fill-opacity": opacity },
    });
  } else {
    map.setPaintProperty(layerId, "fill-opacity", opacity);
  }
  const lineId = `${layerId}-outline`;
  if (!map.getLayer(lineId)) {
    map.addLayer({
      id: lineId, type: "line", source: sourceId,
      paint: { "line-color": stroke, "line-width": width, "line-opacity": lineOpacity },
    });
  } else {
    map.setPaintProperty(lineId, "line-opacity", lineOpacity);
  }
}

function syncSceneCollection(
  map: MapLibreMap,
  sourceId: string,
  data: GlobeLayers["scenes"],
  layerId: string,
  scenesOpacity?: number,
) {
  const source = map.getSource(sourceId);
  if (source?.type === "geojson") (source as GeoJSONSource).setData(data as never);
  else map.addSource(sourceId, { type: "geojson", data: data as never });
  const colorExpr = ["coalesce", ["get", "color"], MAP_GENERAL_FOOTPRINT_COLOR];
  const sceneScale = typeof scenesOpacity === "number" ? Math.max(0, Math.min(1, scenesOpacity)) : 1;
  if (!map.getLayer(layerId)) {
    map.addLayer({
      id: layerId,
      type: "fill",
      source: sourceId,
      paint: {
        "fill-color": colorExpr as never,
        "fill-opacity": [
          "case",
          ["boolean", ["get", "selected"], false],
          0 * sceneScale,
          ["boolean", ["get", "isGeneral"], false],
          ["case", ["boolean", ["get", "hovered"], false], 0.14 * sceneScale, 0.08 * sceneScale],
          0 * sceneScale,
        ] as never,
      },
    });
  } else {
    // Always update so 100% -> 20% -> 100% restores full opacity and 0% hides outlines
    map.setPaintProperty(layerId, "fill-opacity", [
      "case",
      ["boolean", ["get", "selected"], false],
      0 * sceneScale,
      ["boolean", ["get", "isGeneral"], false],
      ["case", ["boolean", ["get", "hovered"], false], 0.14 * sceneScale, 0.08 * sceneScale],
      0 * sceneScale,
    ] as never);
  }
  const hoverHaloId = "globe-hovered-halo";
  if (!map.getLayer(hoverHaloId)) {
    map.addLayer({
      id: hoverHaloId,
      type: "line",
      source: sourceId,
      filter: ["all", ["==", ["get", "hovered"], true], ["!=", ["get", "selected"], true]],
      paint: {
        "line-color": "#fde047",
        "line-width": 7,
        "line-opacity": 0.9 * sceneScale,
      },
    });
  } else {
    // Always update so 100% -> 20% -> 100% restores full opacity and 0% hides the halo
    map.setPaintProperty(hoverHaloId, "line-opacity", 0.9 * sceneScale);
  }
  const lineId = `${layerId}-outline`;
  if (!map.getLayer(lineId)) {
    map.addLayer({
      id: lineId,
      type: "line",
      source: sourceId,
      paint: {
        "line-color": colorExpr as never,
        "line-width": [
          "case",
          ["boolean", ["get", "hovered"], false],
          3.2,
          ["boolean", ["get", "isGeneral"], false],
          2.2,
          1.8,
        ] as never,
        "line-opacity": [
          "case",
          ["boolean", ["get", "hovered"], false],
          0.95 * sceneScale,
          ["boolean", ["get", "isGeneral"], false],
          0.92 * sceneScale,
          0.82 * sceneScale,
        ] as never,
      },
    });
  } else {
    // Always update so 100% -> 20% -> 100% restores full opacity and 0% hides outlines
    map.setPaintProperty(lineId, "line-opacity", [
      "case",
      ["boolean", ["get", "hovered"], false],
      0.95 * sceneScale,
      ["boolean", ["get", "isGeneral"], false],
      0.92 * sceneScale,
      0.82 * sceneScale,
    ] as never);
  }
}

function syncSelectedSceneCollection(
  map: MapLibreMap,
  sourceId: string,
  data: GlobeLayers["selectedScenes"],
  layerId: string,
  scenesOpacity?: number,
) {
  const source = map.getSource(sourceId);
  if (source?.type === "geojson") (source as GeoJSONSource).setData(data as never);
  else map.addSource(sourceId, { type: "geojson", data: data as never });
  const colorExpr = ["coalesce", ["get", "color"], MAP_GENERAL_FOOTPRINT_COLOR];
  const sceneScale = typeof scenesOpacity === "number" ? Math.max(0, Math.min(1, scenesOpacity)) : 1;
  if (!map.getLayer(layerId)) {
    map.addLayer({
      id: layerId,
      type: "fill",
      source: sourceId,
      paint: {
        "fill-color": colorExpr as never,
        "fill-opacity": [
          "case",
          ["boolean", ["get", "isGeneral"], false],
          0.14 * sceneScale,
          0 * sceneScale,
        ] as never,
      },
    });
  } else {
    // Always update so 100% -> 20% -> 100% restores full opacity and 0% hides the fill
    map.setPaintProperty(layerId, "fill-opacity", [
      "case",
      ["boolean", ["get", "isGeneral"], false],
      0.14 * sceneScale,
      0 * sceneScale,
    ] as never);
  }
  const haloId = "globe-selected-halo";
  if (!map.getLayer(haloId)) {
    map.addLayer({
      id: haloId,
      type: "line",
      source: sourceId,
      paint: {
        "line-color": "#ffffff",
        "line-width": 9,
        "line-opacity": 0.92 * sceneScale,
      },
    });
  } else {
    // Always update so 100% -> 20% -> 100% restores full opacity and 0% hides the halo
    map.setPaintProperty(haloId, "line-opacity", 0.92 * sceneScale);
  }
  const lineId = `${layerId}-outline`;
  if (!map.getLayer(lineId)) {
    map.addLayer({
      id: lineId,
      type: "line",
      source: sourceId,
      paint: {
        "line-color": colorExpr as never,
        "line-width": 4.8,
        "line-opacity": sceneScale,
      },
    });
  } else {
    // Always update so 100% -> 20% -> 100% restores full opacity and 0% hides outlines
    map.setPaintProperty(lineId, "line-opacity", sceneScale);
  }
}

const activeImageLayers = new WeakMap<MapLibreMap, Set<string>>();

/**
 * Declarative external vector overlays (e.g. InSAR velocity polygons) rendered in
 * 3D by the live store order; later entries stack above earlier ones.
 */
const externalVectorState = new WeakMap<MapLibreMap, Map<string, { opacity: number; fillOpacity: number; data: unknown }>>();

function syncExternalVectors(map: MapLibreMap, vectors: readonly { id: string; geojson: unknown; opacity: number }[]) {
  const desiredFillIds = new Set(vectors.map((entry) => `globe-external-vector:${entry.id}`));
  // Real MapLibre refuses removeSource while any layer still references it, so
  // remove ALL dependent layers (fill + outline) before removing sources.
  const removedSourceIds = new Set<string>();
  for (const layer of map.getStyle().layers) {
    if (!layer.id.startsWith("globe-external-vector:")) continue;
    const isOutline = layer.id.endsWith("-outline");
    const baseId = isOutline ? layer.id.slice(0, -"-outline".length) : layer.id;
    if (!desiredFillIds.has(baseId)) {
      map.removeLayer(layer.id);
      if (!isOutline) removedSourceIds.add(layer.id);
    }
  }
  for (const sourceId of removedSourceIds) {
    if (map.getSource(sourceId)) map.removeSource(sourceId);
  }
  let state = externalVectorState.get(map);
  if (!state) {
    state = new Map();
    externalVectorState.set(map, state);
  }
  for (const entry of vectors) {
    const sourceId = `globe-external-vector:${entry.id}`;
    const fillOpacity = entry.opacity * 0.35;
    const prev = state.get(sourceId);
    if (!map.getSource(sourceId)) {
      map.addSource(sourceId, { type: "geojson", data: entry.geojson as never });
    } else if (prev && prev.data !== entry.geojson) {
      (map.getSource(sourceId) as GeoJSONSource | undefined)?.setData(entry.geojson as never);
    }
    if (!map.getLayer(sourceId)) {
      map.addLayer({
        id: sourceId,
        type: "fill",
        source: sourceId,
        paint: { "fill-color": "#8b5cf6", "fill-opacity": fillOpacity },
      });
    } else if (prev && prev.fillOpacity !== fillOpacity) {
      map.setPaintProperty(sourceId, "fill-opacity", fillOpacity);
    }
    if (!map.getLayer(`${sourceId}-outline`)) {
      map.addLayer({
        id: `${sourceId}-outline`,
        type: "line",
        source: sourceId,
        paint: { "line-color": "#8b5cf6", "line-width": 1.5, "line-opacity": entry.opacity },
      });
    } else if (prev && prev.opacity !== entry.opacity) {
      map.setPaintProperty(`${sourceId}-outline`, "line-opacity", entry.opacity);
    }
    state.set(sourceId, { opacity: entry.opacity, fillOpacity, data: entry.geojson });
    if (map.getLayer("globe-aoi-fill")) {
      map.moveLayer(sourceId, "globe-aoi-fill");
      map.moveLayer(`${sourceId}-outline`, "globe-aoi-fill");
    }
  }
}

async function syncImages(
  map: MapLibreMap,
  images: readonly GlobeRasterOverlay[],
  loadImage: (url: string) => Promise<HTMLImageElement>,
  isStyleReady: () => boolean,
) {
  if (!isStyleReady()) return;
  const layerIdFor = (image: GlobeRasterOverlay) => {
    const signature = JSON.stringify([image.url, image.tileUrlTemplate, image.bbox, image.maxZoom]);
    let hash = 2166136261;
    for (let index = 0; index < signature.length; index += 1) {
      hash = Math.imul(hash ^ signature.charCodeAt(index), 16777619);
    }
    return `globe-image-${image.id}-${(hash >>> 0).toString(36)}`;
  };
  const desired = new Set(images.map(layerIdFor));
  activeImageLayers.set(map, desired);
  for (const layer of map.getStyle().layers) {
    if (layer.id.startsWith("globe-image-") && !desired.has(layer.id)) {
      map.removeLayer(layer.id);
      if (map.getSource(layer.id)) map.removeSource(layer.id);
    }
  }
  for (const image of images) {
    const layerId = layerIdFor(image);
    const sourceId = layerId;
    const rasterOpacity =
      typeof image.opacity === "number" && Number.isFinite(image.opacity)
        ? Math.max(0, Math.min(1, image.opacity))
        : 1;
    if (map.getLayer(layerId)) {
      map.setPaintProperty(layerId, "raster-opacity", rasterOpacity);
      if (map.getLayer("globe-aoi-fill")) {
        map.moveLayer(layerId, "globe-aoi-fill");
      }
      continue;
    }
    const geometry = { type: "Polygon" as const, coordinates: imageCoordinates(image.bbox) };
    if (image.tileUrlTemplate) {
      if (!map.getSource(sourceId)) {
        map.addSource(sourceId, {
          type: "raster", tiles: [image.tileUrlTemplate], tileSize: 256,
          bounds: [image.bbox.west, image.bbox.south, image.bbox.east, image.bbox.north],
          minzoom: 0, maxzoom: image.maxZoom ?? 18, attribution: image.attribution,
        });
      }
    } else if (image.url) {
      let loaded: HTMLImageElement;
      try {
        loaded = await loadImage(image.url);
      } catch {
        continue;
      }
      if (!activeImageLayers.get(map)?.has(layerId) || !isStyleReady() || map.getLayer(layerId)) continue;
      const existing = map.getSource(sourceId);
      if (existing?.type === "image") {
        (existing as ImageSource).updateImage({ image: loaded });
      } else if (!existing) {
        map.addSource(sourceId, {
          type: "image", coordinates: geometry.coordinates[0]!.slice(0, 4) as never,
        });
        (map.getSource(sourceId) as ImageSource | undefined)?.updateImage({ image: loaded });
      }
    }
    if (map.getSource(sourceId)) {
      map.addLayer({
        id: layerId,
        type: "raster",
        source: sourceId,
        paint: { "raster-opacity": rasterOpacity },
      });
    }
    // Enforce store z-order (bottom-up list order) among image overlays
    // and keep all imagery beneath the AOI fill layer.
    if (map.getLayer(layerId) && map.getLayer("globe-aoi-fill")) {
      map.moveLayer(layerId, "globe-aoi-fill");
    }
  }
}
