import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Feature, FeatureCollection, Geometry } from "geojson";
import type { GeoJSONSource, ImageSource, Map as MapLibreMap } from "maplibre-gl";
import { Globe, Info, Minus, PencilRuler, Plus, Upload } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import type { Bbox, Json } from "@/lib/bridge";
import { formatSignedLat, formatSignedLon } from "@/lib/geoCoords";
import { DEFAULT_MAP_PROVIDER, mapTileLayer, type MapProviderKey } from "@/lib/mapProviders";
import {
  importVectorFromHtml5Files,
  importVectorFromNativePaths,
  useNativeVectorDropTarget,
} from "@/lib/vectorDropImport";
import { SharedMapLibreView } from "@/components/map/SharedMapLibreView";
import { GlobeCompassButton } from "@/components/map/GlobeCompassButton";
import type { MapLibreProjectionType } from "@/lib/spatial/globeProtocol";
import { imageCoordinates } from "@/lib/spatial/globeLayers";
import { resetMapNorth, shouldShow3dCompass } from "@/lib/spatial/maplibreGuardrails";
import {
  formatGeodesicArea,
  prepareGlobeGeometry,
} from "@/lib/spatial/maplibreGeometry";
import {
  AoiDrawStateMachine,
  attachAoiDrawController,
  AOI_FILL_LAYER_ID,
  type AoiInteractionMode,
  type AttachedAoiController,
} from "@/lib/spatial/aoiDrawController";
import {
  loadMapLibreImage,
  type MapLibreRuntime,
} from "@/lib/spatial/maplibreRuntime";

export type DrawMode = "rect" | "polygon" | "point";

export type AoiDrawMapPreviewOverlay = {
  identity: string;
  url: string | null;
  bbox: Bbox | null;
  geometry?: Json | null;
  label?: string;
};

const DEFAULT_BBOX: Bbox = {
  west: 110.22,
  east: 110.52,
  south: 30.92,
  north: 31.14,
  crs: "EPSG:4326",
};

const OVERLAY_FOOTPRINT_SOURCE = "aoi-draw-footprints";
const OVERLAY_PREVIEW_GEOM_SOURCE = "aoi-draw-preview-geom";
const OVERLAY_PREVIEW_IMG_SOURCE = "aoi-draw-preview-image";
const OVERLAY_REQUESTED_SOURCE = "aoi-draw-requested";
const OVERLAY_EFFECTIVE_SOURCE = "aoi-draw-effective";

function extractGeometries(raw: Json | null | undefined): Geometry[] {
  if (!raw || typeof raw !== "object") return [];
  const obj = raw as Record<string, unknown>;
  if (obj.type === "Feature") return extractGeometries(obj.geometry as Json | null);
  if (obj.type === "FeatureCollection" && Array.isArray(obj.features)) {
    return obj.features.flatMap((f) => extractGeometries(f as Json | null));
  }
  if (obj.type === "GeometryCollection" && Array.isArray(obj.geometries)) {
    return obj.geometries.flatMap((g) => extractGeometries(g as Json | null));
  }
  if (typeof obj.type === "string" && "coordinates" in obj) {
    return [prepareGlobeGeometry(obj as unknown as Geometry)];
  }
  return [];
}

function geometriesToCollection(list: readonly (Json | null | undefined)[]): FeatureCollection {
  const features: Feature[] = [];
  for (const raw of list) {
    for (const geometry of extractGeometries(raw)) {
      features.push({ type: "Feature", properties: {}, geometry });
    }
  }
  return { type: "FeatureCollection", features };
}

function syncOverlayGeoJson(
  map: MapLibreMap,
  sourceId: string,
  data: FeatureCollection,
  style: {
    color: string;
    fillColor: string;
    fillOpacity: number;
    dashArray?: number[];
    width?: number;
  },
) {
  const existing = map.getSource(sourceId);
  if (existing?.type === "geojson") {
    (existing as GeoJSONSource).setData(data as never);
  } else {
    map.addSource(sourceId, { type: "geojson", data: data as never });
  }
  const fillId = `${sourceId}-fill`;
  const lineId = `${sourceId}-line`;
  if (!map.getLayer(fillId)) {
    map.addLayer({
      id: fillId,
      type: "fill",
      source: sourceId,
      paint: { "fill-color": style.fillColor, "fill-opacity": style.fillOpacity },
    });
  } else {
    map.setPaintProperty(fillId, "fill-opacity", style.fillOpacity);
  }
  if (!map.getLayer(lineId)) {
    map.addLayer({
      id: lineId,
      type: "line",
      source: sourceId,
      paint: {
        "line-color": style.color,
        "line-width": style.width ?? 2,
        ...(style.dashArray ? { "line-dasharray": style.dashArray } : {}),
      },
    });
  }
  if (map.getLayer(AOI_FILL_LAYER_ID)) {
    map.moveLayer(fillId, AOI_FILL_LAYER_ID);
    map.moveLayer(lineId, AOI_FILL_LAYER_ID);
  }
}

function removeSourceAndLayers(map: MapLibreMap, sourceId: string) {
  for (const layerId of [`${sourceId}-fill`, `${sourceId}-line`, sourceId]) {
    if (map.getLayer(layerId)) map.removeLayer(layerId);
  }
  if (map.getSource(sourceId)) map.removeSource(sourceId);
}

function modeToInteraction(mode: DrawMode, drawActive: boolean, editingVertices: boolean): AoiInteractionMode {
  if (!drawActive) return "idle";
  if (editingVertices) return "edit_vertex";
  if (mode === "rect") return "draw_rect";
  if (mode === "polygon") return "draw_poly";
  return "idle";
}

export function AoiDrawMap({
  bbox = DEFAULT_BBOX,
  boundBbox,
  mode = "rect",
  drawActive = true,
  minHeight = 520,
  providerKey = DEFAULT_MAP_PROVIDER.key,
  footprintGeometries = [],
  requestedGeometry = null,
  effectiveGeometries = [],
  previewOverlay = null,
  onRectDraw,
  onPolygonDraw,
  onPointDraw,
  onGeometryImport,
  allowGcj02Protocol = true,
  loadRuntime,
  loadImage = loadMapLibreImage,
}: {
  bbox?: Bbox;
  boundBbox?: Bbox | null;
  mode?: DrawMode;
  drawActive?: boolean;
  minHeight?: number;
  providerKey?: MapProviderKey;
  footprintGeometries?: readonly Json[];
  requestedGeometry?: Json | null;
  effectiveGeometries?: readonly Json[];
  previewOverlay?: AoiDrawMapPreviewOverlay | null;
  onRectDraw?: (bbox: Bbox) => void;
  onPolygonDraw?: (ring: [number, number][]) => void;
  onPointDraw?: (lat: number, lng: number) => void;
  onGeometryImport?: (payload: { bbox: Bbox; geometry: Json; label: string }) => void;
  allowGcj02Protocol?: boolean;
  loadRuntime?: () => Promise<MapLibreRuntime>;
  loadImage?: (url: string) => Promise<HTMLImageElement>;
}) {
  const { t } = useI18n();
  const display = previewOverlay?.bbox ?? boundBbox ?? bbox;
  const tileLayer = mapTileLayer(providerKey);
  const [projection, setProjection] = useState<MapLibreProjectionType>("mercator");
  const [editingVertices, setEditingVertices] = useState(false);
  const [areaSqKm, setAreaSqKm] = useState(0);
  const [mapReadyVersion, setMapReadyVersion] = useState(0);
  const [attributionOpen, setAttributionOpen] = useState(false);
  const [attributionHovered, setAttributionHovered] = useState(false);
  const attributionRef = useRef<HTMLDivElement | null>(null);
  const attributionButtonRef = useRef<HTMLButtonElement | null>(null);
  const [htmlDragActive, setHtmlDragActive] = useState(false);
  const [nativeDragActive, setNativeDragActive] = useState(false);
  const [dropBusy, setDropBusy] = useState(false);
  const [dropError, setDropError] = useState<string | null>(null);
  const dragDepthRef = useRef(0);
  const drawContainerRef = useRef<HTMLDivElement | null>(null);
  const mapRef = useRef<MapLibreMap | null>(null);
  const styleReadyRef = useRef(false);
  const machineRef = useRef<AoiDrawStateMachine>(new AoiDrawStateMachine());
  const controllerRef = useRef<AttachedAoiController | null>(null);
  const projectionRef = useRef<MapLibreProjectionType>(projection);
  const compassNeedleRef = useRef<SVGSVGElement | null>(null);
  const lastBearingRef = useRef(0);
  const lastPitchRef = useRef(0);
  const show3dCompassRef = useRef(false);
  const [show3dCompass, setShow3dCompass] = useState(false);
  const cleanupCameraListenersRef = useRef<(() => void) | null>(null);
  const callbacksRef = useRef({ onRectDraw, onPolygonDraw, onPointDraw });
  const imageSeqRef = useRef(0);

  projectionRef.current = projection;
  callbacksRef.current = { onRectDraw, onPolygonDraw, onPointDraw };

  const cleanedAttribution = useMemo(
    () => (tileLayer.attribution || "").replaceAll("&copy;", "©").replaceAll("&amp;", "&").trim(),
    [tileLayer.attribution],
  );
  const attributionCreditsText = cleanedAttribution
    ? `MapLibre · ${cleanedAttribution}`
    : "MapLibre";

  useEffect(() => {
    if (!attributionOpen || attributionHovered) return;
    const timer = window.setTimeout(() => setAttributionOpen(false), 4000);
    return () => window.clearTimeout(timer);
  }, [attributionOpen, attributionHovered]);

  useEffect(() => {
    if (!attributionOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setAttributionOpen(false);
    };
    const onPointerDown = (e: MouseEvent | TouchEvent) => {
      if (
        attributionRef.current &&
        !attributionRef.current.contains(e.target as Node) &&
        attributionButtonRef.current &&
        !attributionButtonRef.current.contains(e.target as Node)
      ) {
        setAttributionOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    document.addEventListener("pointerdown", onPointerDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPointerDown);
    };
  }, [attributionOpen]);

  const applyImportResult = useCallback(
    (res: Awaited<ReturnType<typeof importVectorFromNativePaths>>) => {
      if (!res.ok) {
        setDropError(res.error);
        return;
      }
      setDropError(null);
      machineRef.current.syncFromExternalGeometry(res.geometry as Json);
      controllerRef.current?.syncVisuals();
      onGeometryImport?.({
        bbox: res.bbox,
        geometry: res.geometry as Json,
        label: res.label,
      });
    },
    [onGeometryImport],
  );

  useNativeVectorDropTarget({
    enabled: drawActive && Boolean(onGeometryImport),
    priority: 20,
    containerRef: drawContainerRef,
    onHoverChange: setNativeDragActive,
    onPathsDropped: (paths) => {
      setDropBusy(true);
      void importVectorFromNativePaths(paths, { persistWorkingAoi: false })
        .then(applyImportResult)
        .finally(() => setDropBusy(false));
    },
  });

  const handleMapReady = useCallback((map: MapLibreMap) => {
    mapRef.current = map;
    cleanupCameraListenersRef.current?.();
    const syncCompass = () => {
      const bearing = map.getBearing();
      const pitch = map.getPitch();
      lastBearingRef.current = bearing;
      lastPitchRef.current = pitch;
      if (compassNeedleRef.current) {
        compassNeedleRef.current.style.transform = `rotate(${-bearing}deg)`;
      }
      const nextShow = shouldShow3dCompass({
        globeMode: projectionRef.current === "globe",
        bearing,
        pitch,
      });
      if (show3dCompassRef.current !== nextShow) {
        show3dCompassRef.current = nextShow;
        setShow3dCompass(nextShow);
      }
    };
    map.on("move", syncCompass as never);
    map.on("rotate", syncCompass as never);
    map.on("pitch", syncCompass as never);
    cleanupCameraListenersRef.current = () => {
      map.off?.("move", syncCompass as never);
      map.off?.("rotate", syncCompass as never);
      map.off?.("pitch", syncCompass as never);
    };
    syncCompass();
    controllerRef.current?.detach();
    controllerRef.current = attachAoiDrawController(map, machineRef.current, {
      getProjection: () => projectionRef.current,
      legacyPointMode: drawActive && mode === "point" && !editingVertices,
      isStyleReady: () => styleReadyRef.current,
      callbacks: {
        onRectDraw: (next) => callbacksRef.current.onRectDraw?.(next),
        onPolygonDraw: (ring) => callbacksRef.current.onPolygonDraw?.(ring),
        onPointDraw: (lat, lng) => callbacksRef.current.onPointDraw?.(lat, lng),
        onAreaChange: (nextArea) => setAreaSqKm(nextArea),
      },
    });
  }, [drawActive, mode, editingVertices]);

  const handleMapDispose = useCallback(() => {
    cleanupCameraListenersRef.current?.();
    cleanupCameraListenersRef.current = null;
    lastBearingRef.current = 0;
    lastPitchRef.current = 0;
    if (show3dCompassRef.current) {
      show3dCompassRef.current = false;
      setShow3dCompass(false);
    }
    controllerRef.current?.detach();
    controllerRef.current = null;
    mapRef.current = null;
    styleReadyRef.current = false;
  }, []);

  const syncAllOverlays = useCallback(
    (map: MapLibreMap) => {
      if (!styleReadyRef.current) return;
      syncOverlayGeoJson(map, OVERLAY_FOOTPRINT_SOURCE, geometriesToCollection(footprintGeometries), {
        color: "#f59e0b",
        fillColor: "#f59e0b",
        fillOpacity: 0.05,
        dashArray: [4, 2.5],
      });
      syncOverlayGeoJson(
        map,
        OVERLAY_PREVIEW_GEOM_SOURCE,
        geometriesToCollection(previewOverlay?.geometry ? [previewOverlay.geometry] : []),
        {
          color: "#06b6d4",
          fillColor: "#06b6d4",
          fillOpacity: previewOverlay?.url ? 0 : 0.14,
        },
      );
      syncOverlayGeoJson(
        map,
        OVERLAY_REQUESTED_SOURCE,
        geometriesToCollection(requestedGeometry ? [requestedGeometry] : []),
        {
          color: "#2563eb",
          fillColor: "#2563eb",
          fillOpacity: previewOverlay?.url ? 0 : 0.08,
          dashArray: [3, 2],
        },
      );
      syncOverlayGeoJson(
        map,
        OVERLAY_EFFECTIVE_SOURCE,
        geometriesToCollection(effectiveGeometries),
        {
          color: "#16a34a",
          fillColor: "#22c55e",
          fillOpacity: 0.18,
        },
      );
      controllerRef.current?.syncVisuals();
    },
    [footprintGeometries, previewOverlay, requestedGeometry, effectiveGeometries],
  );

  const syncMachineFromExternalProps = useCallback(() => {
    const machine = machineRef.current;
    if (boundBbox) {
      machine.syncFromExternalBbox(boundBbox);
    } else if (requestedGeometry && machine.syncFromExternalGeometry(requestedGeometry)) {
      // Seeded cleanly from requestedGeometry.
    } else {
      machine.syncFromExternalBbox(bbox);
    }
    controllerRef.current?.syncVisuals();
  }, [boundBbox, requestedGeometry, bbox]);

  const handleStyleReady = useCallback(
    (map: MapLibreMap) => {
      styleReadyRef.current = true;
      syncMachineFromExternalProps();
      syncAllOverlays(map);
      controllerRef.current?.setMode(modeToInteraction(mode, drawActive, editingVertices));
      controllerRef.current?.setLegacyPointMode(drawActive && mode === "point" && !editingVertices);
      setMapReadyVersion((v) => v + 1);
    },
    [syncMachineFromExternalProps, drawActive, mode, editingVertices, syncAllOverlays],
  );

  // Sync external `boundBbox ?? requestedGeometry ?? bbox` changes bidirectionally
  // into the single AOI source (and clear any stale drawn shape on reset).
  const externalSyncKey = useMemo(
    () => JSON.stringify([boundBbox ?? null, requestedGeometry ?? null, bbox ?? null]),
    [boundBbox, requestedGeometry, bbox],
  );
  useEffect(() => {
    machineRef.current.cancelTransient();
    syncMachineFromExternalProps();
  }, [externalSyncKey, mapReadyVersion, syncMachineFromExternalProps]);

  // Sync interaction mode & projection onto the attached controller.
  useEffect(() => {
    if (mode !== "polygon" && editingVertices) setEditingVertices(false);
    controllerRef.current?.setMode(modeToInteraction(mode, drawActive, mode === "polygon" && editingVertices));
    controllerRef.current?.setLegacyPointMode(drawActive && mode === "point");
  }, [mode, drawActive, editingVertices, mapReadyVersion]);

  useEffect(() => {
    controllerRef.current?.setProjection(projection);
    const nextShow = shouldShow3dCompass({
      globeMode: projection === "globe",
      bearing: lastBearingRef.current,
      pitch: lastPitchRef.current,
    });
    if (show3dCompassRef.current !== nextShow) {
      show3dCompassRef.current = nextShow;
      setShow3dCompass(nextShow);
    }
  }, [projection]);

  useEffect(() => {
    if (show3dCompass && compassNeedleRef.current) {
      compassNeedleRef.current.style.transform = `rotate(${-lastBearingRef.current}deg)`;
    }
  }, [show3dCompass]);

  // Sync overlay vector layers when props change.
  useEffect(() => {
    const map = mapRef.current;
    if (!map || !styleReadyRef.current) return;
    syncAllOverlays(map);
  }, [syncAllOverlays, mapReadyVersion]);

  // Sync raster preview overlay image source.
  useEffect(() => {
    const map = mapRef.current;
    if (!map || !styleReadyRef.current) return;
    const seq = ++imageSeqRef.current;
    if (!previewOverlay?.url || !previewOverlay?.bbox) {
      removeSourceAndLayers(map, OVERLAY_PREVIEW_IMG_SOURCE);
      return;
    }
    const coords = imageCoordinates(previewOverlay.bbox)[0]!.slice(0, 4);
    void loadImage(previewOverlay.url)
      .then((image) => {
        if (seq !== imageSeqRef.current || !styleReadyRef.current || !mapRef.current) return;
        const live = mapRef.current;
        const existing = live.getSource(OVERLAY_PREVIEW_IMG_SOURCE);
        if (existing?.type === "image") {
          (existing as ImageSource).updateImage({ image, coordinates: coords as never });
        } else {
          live.addSource(OVERLAY_PREVIEW_IMG_SOURCE, {
            type: "image",
            coordinates: coords as never,
          });
          (live.getSource(OVERLAY_PREVIEW_IMG_SOURCE) as ImageSource | undefined)?.updateImage({ image });
        }
        if (!live.getLayer(OVERLAY_PREVIEW_IMG_SOURCE)) {
          live.addLayer({
            id: OVERLAY_PREVIEW_IMG_SOURCE,
            type: "raster",
            source: OVERLAY_PREVIEW_IMG_SOURCE,
            paint: { "raster-opacity": 0.9, "raster-fade-duration": 0 },
          });
        }
        if (live.getLayer(AOI_FILL_LAYER_ID)) {
          live.moveLayer(OVERLAY_PREVIEW_IMG_SOURCE, AOI_FILL_LAYER_ID);
        }
      })
      .catch(() => {
        // Preview load failure leaves footprint outlines visible without breaking the map.
      });
  }, [previewOverlay?.identity, previewOverlay?.url, previewOverlay?.bbox, loadImage, mapReadyVersion]);

  // Focus camera when target display bbox changes (with dateline wrap guard).
  useEffect(() => {
    controllerRef.current?.focusBbox(display, previewOverlay?.geometry ?? requestedGeometry);
  }, [display.west, display.south, display.east, display.north, mapReadyVersion]);

  const modeHint = useMemo(() => {
    if (!drawActive) return "只读范围";
    if (editingVertices) return "拖拽顶点或中点编辑";
    if (mode === "rect") return "拖拽绘制矩形";
    if (mode === "polygon") return "点击加点，双击完成";
    return "单击设置中心点";
  }, [drawActive, mode, editingVertices]);

  const areaLabel = useMemo(() => {
    const fallback = areaSqKm > 0 ? areaSqKm : 0;
    return fallback > 0 ? formatGeodesicArea(fallback) : null;
  }, [areaSqKm]);

  return (
    <div
      ref={drawContainerRef}
      data-testid="aoi-draw-map"
      data-map-engine="maplibre"
      className="relative h-full w-full overflow-hidden rounded-lg border bg-[linear-gradient(0deg,rgba(13,148,136,0.08)_1px,transparent_1px),linear-gradient(90deg,rgba(13,148,136,0.08)_1px,transparent_1px)] bg-[size:32px_32px]"
      onDragEnter={(e) => {
        if (!drawActive || !onGeometryImport) return;
        dragDepthRef.current += 1;
        e.preventDefault();
        setHtmlDragActive(true);
      }}
      onDragOver={(e) => {
        if (!drawActive || !onGeometryImport) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = "copy";
      }}
      onDragLeave={() => {
        if (!drawActive || !onGeometryImport) return;
        dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
        if (dragDepthRef.current === 0) setHtmlDragActive(false);
      }}
      onDrop={(e) => {
        if (!drawActive || !onGeometryImport) return;
        dragDepthRef.current = 0;
        setHtmlDragActive(false);
        const files = e.dataTransfer?.files;
        if (!files || files.length === 0) return;
        e.preventDefault();
        e.stopPropagation();
        setDropBusy(true);
        void importVectorFromHtml5Files(files, { persistWorkingAoi: false })
          .then(applyImportResult)
          .finally(() => setDropBusy(false));
      }}
    >
      <SharedMapLibreView
        basemapKey={providerKey}
        projection={projection}
        allowGcj02Protocol={allowGcj02Protocol}
        initialBbox={display}
        minHeight={minHeight}
        className={cn("relative z-0 isolate h-full w-full", drawActive && "cursor-crosshair")}
        loadRuntime={loadRuntime}
        onMapReady={handleMapReady}
        onStyleReady={handleStyleReady}
        onMapDispose={handleMapDispose}
        testId="aoi-draw-map-canvas"
      />

      {/* Compact top-right zoom & 2D/3D projection controls */}
      <div className="pointer-events-auto absolute right-3 top-3 z-[510] flex flex-col gap-1.5">
        <div className="flex flex-col overflow-hidden rounded-full border border-sp-line bg-sp-surface/95 shadow-subtle backdrop-blur-sm">
          <button
            type="button"
            data-testid="aoi-draw-map-zoom-in"
            aria-label="放大"
            title="放大"
            onClick={() => mapRef.current?.zoomIn()}
            className="flex h-7 w-7 cursor-pointer items-center justify-center text-sp-text-secondary transition-colors hover:bg-sp-hover hover:text-sp-text"
          >
            <Plus className="h-3.5 w-3.5" />
          </button>
          <div className="h-px bg-sp-line" />
          <button
            type="button"
            data-testid="aoi-draw-map-zoom-out"
            aria-label="缩小"
            title="缩小"
            onClick={() => mapRef.current?.zoomOut()}
            className="flex h-7 w-7 cursor-pointer items-center justify-center text-sp-text-secondary transition-colors hover:bg-sp-hover hover:text-sp-text"
          >
            <Minus className="h-3.5 w-3.5" />
          </button>
        </div>
        <button
          type="button"
          data-testid="aoi-draw-map-projection-toggle"
          aria-pressed={projection === "globe"}
          aria-label={projection === "globe" ? "切换平面地图" : "切换三维地球"}
          title={projection === "globe" ? "切换平面地图" : "切换三维地球"}
          onClick={() => setProjection((prev) => (prev === "mercator" ? "globe" : "mercator"))}
          className={cn(
            "flex h-7 w-7 cursor-pointer items-center justify-center rounded-full border border-sp-line bg-sp-surface/95 text-sp-text-secondary shadow-subtle backdrop-blur-sm transition-colors hover:bg-sp-hover hover:text-sp-text",
            projection === "globe" && "border-sp-accent/50 text-sp-accent",
          )}
        >
          <Globe className="h-3.5 w-3.5" />
        </button>
        {drawActive && mode === "polygon" && (
          <button
            type="button"
            data-testid="aoi-draw-map-edit-vertex-btn"
            aria-pressed={editingVertices}
            aria-label={editingVertices ? "返回绘制多边形" : "编辑顶点"}
            title={editingVertices ? "返回绘制多边形" : "编辑顶点"}
            onClick={() => setEditingVertices((prev) => !prev)}
            className={cn(
              "flex h-7 w-7 cursor-pointer items-center justify-center rounded-full border border-sp-line bg-sp-surface/95 text-sp-text-secondary shadow-subtle backdrop-blur-sm transition-colors hover:bg-sp-hover hover:text-sp-text",
              editingVertices && "border-sp-accent/50 text-sp-accent",
            )}
          >
            <PencilRuler className="h-3.5 w-3.5" />
          </button>
        )}
      </div>

      {(footprintGeometries.length > 0 || requestedGeometry || effectiveGeometries.length > 0 || previewOverlay) && (
        <div
          role="list"
          data-testid="aoi-draw-map-legend"
          aria-label="裁剪地图图层"
          className="pointer-events-none absolute bottom-3 left-3 z-[500] flex max-w-[calc(100%-3.5rem)] flex-wrap items-center gap-3 rounded-full border border-sp-line bg-sp-surface/95 px-3 py-1.5 text-[11px] font-medium text-sp-text shadow-subtle backdrop-blur-sm"
        >
          {footprintGeometries.length > 0 && (
            <span role="listitem" className="inline-flex items-center gap-1.5 text-sp-warning-text">
              <span className="h-2 w-2 rounded-full bg-[#f59e0b]" />
              影像覆盖
            </span>
          )}
          {previewOverlay && (
            <span role="listitem" className="inline-flex items-center gap-1.5 text-cyan-600 dark:text-cyan-400">
              <span className="h-2 w-2 rounded-full bg-[#06b6d4]" />
              当前预览影像框
            </span>
          )}
          {requestedGeometry && (
            <span role="listitem" className="inline-flex items-center gap-1.5 text-sp-accent">
              <span className="h-2 w-2 rounded-full bg-[#2563eb]" />
              请求范围
            </span>
          )}
          {effectiveGeometries.length > 0 && (
            <span role="listitem" className="inline-flex items-center gap-1.5 text-sp-success-text">
              <span className="h-2 w-2 rounded-full bg-[#16a34a]" />
              实际相交范围
            </span>
          )}
        </div>
      )}

      {projection === "globe" && show3dCompass && (
        <div className="pointer-events-auto absolute bottom-12 right-3 z-[520]">
          <GlobeCompassButton
            needleRef={compassNeedleRef}
            initialBearing={lastBearingRef.current}
            onResetNorth={() => {
              if (mapRef.current) resetMapNorth(mapRef.current);
            }}
            testId="aoi-draw-map-compass"
            buttonClassName="h-7 w-7"
          />
        </div>
      )}

      <div
        ref={attributionRef}
        onMouseEnter={() => setAttributionHovered(true)}
        onMouseLeave={() => setAttributionHovered(false)}
        onMouseDown={(e) => e.stopPropagation()}
        onPointerDown={(e) => e.stopPropagation()}
        onClick={(e) => e.stopPropagation()}
        className="pointer-events-auto absolute bottom-3 right-3 z-[520] flex max-w-[calc(100%-1.5rem)] items-center justify-end gap-2 select-none"
      >
        {attributionOpen && (
          <div
            data-testid="aoi-draw-map-attribution-popover"
            className="sp-popover-blur-in origin-right flex h-7 min-w-0 max-w-[20rem] items-center gap-1 rounded-full border border-sp-line bg-sp-surface/95 px-2.5 text-xs text-sp-text-secondary shadow-overlay backdrop-blur-sm select-none"
            title={attributionCreditsText}
          >
            <a
              href="https://maplibre.org"
              target="_blank"
              rel="noopener noreferrer"
              className="shrink-0 text-sp-text hover:underline cursor-pointer"
              onClick={(e) => e.stopPropagation()}
            >
              MapLibre
            </a>
            {cleanedAttribution && (
              <span className="min-w-0 truncate"> · {cleanedAttribution}</span>
            )}
          </div>
        )}
        <button
          ref={attributionButtonRef}
          type="button"
          data-testid="aoi-draw-map-attribution-btn"
          title={t("panels.map.mapAttribution")}
          aria-label={t("panels.map.mapAttribution")}
          aria-expanded={attributionOpen}
          onClick={(e) => {
            e.stopPropagation();
            setAttributionOpen((prev) => !prev);
          }}
          className={cn(
            "pointer-events-auto flex h-7 w-7 cursor-pointer items-center justify-center rounded-full border border-sp-line bg-sp-surface/95 text-sp-text-secondary shadow-overlay backdrop-blur-sm transition-colors duration-fast ease-sp hover:bg-sp-surface hover:text-sp-text",
            attributionOpen && "bg-sp-surface text-sp-text",
          )}
        >
          <Info className="h-3.5 w-3.5" />
        </button>
      </div>

      <div className="pointer-events-none absolute left-3 top-3 z-[500] rounded-sp-md border border-sp-line bg-sp-surface/95 px-3 py-1.5 text-xs shadow-subtle backdrop-blur-sm">
        <div className="flex items-center gap-2 font-semibold text-sp-text">
          <span>裁剪空间视图 · {modeHint}</span>
          {areaLabel && (
            <span
              data-testid="aoi-draw-map-area-readout"
              className="rounded bg-sp-hover px-1.5 py-0.5 font-mono text-[10px] font-medium tabular-nums text-sp-text-secondary"
            >
              {areaLabel}
            </span>
          )}
        </div>
        <div className="mt-0.5 font-mono text-xs text-sp-text-muted">
          {formatSignedLon(display.west)} · {formatSignedLat(display.south)} · {formatSignedLon(display.east)} · {formatSignedLat(display.north)}
        </div>
      </div>

      {(htmlDragActive || nativeDragActive || dropBusy) && (
        <div
          data-testid="aoi-draw-map-vector-drop-overlay"
          className="pointer-events-none absolute inset-0 z-[800] flex items-center justify-center bg-sp-surface/75 backdrop-blur-xs border-2 border-dashed border-sp-accent rounded-lg p-4 text-center"
        >
          <div className="flex flex-col items-center gap-1.5 text-xs font-medium text-sp-text">
            <Upload className="h-5 w-5 text-sp-accent" />
            <span>{dropBusy ? "正在解析矢量研究区边界…" : "释放以导入矢量研究区 (.shp / .zip / .geojson / .kml)"}</span>
          </div>
        </div>
      )}

      {dropError && !htmlDragActive && !nativeDragActive && (
        <div className="pointer-events-auto absolute bottom-3 left-3 right-3 z-[800] flex items-center justify-between gap-2 rounded-sp-md border border-sp-danger-text/30 bg-sp-surface/95 px-3 py-1.5 text-xs text-sp-danger-text shadow-subtle">
          <span className="truncate">{dropError}</span>
          <button
            type="button"
            onClick={() => setDropError(null)}
            className="shrink-0 text-sp-text-muted hover:text-sp-text cursor-pointer"
          >
            关闭
          </button>
        </div>
      )}
    </div>
  );
}
