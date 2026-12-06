import { useEffect, useRef, useState } from "react";
import type { GeoJSONSource, ImageSource, Map as MapLibreMap, MapOptions } from "maplibre-gl";
import { useI18n } from "@/i18n";
import type { Bbox } from "@/lib/bridge";
import { buildGlobeMapStyle, globePointerLonLat } from "@/lib/spatial/globeProtocol";
import { buildGlobeLayers, imageCoordinates, type GlobeLayers, type GlobeRasterOverlay } from "@/lib/spatial/globeLayers";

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

function zoomForBbox(bbox: Bbox, width: number): number {
  if (!validBbox(bbox) || width <= 0) return 2;
  const span = Math.max(bbox.east - bbox.west, (bbox.north - bbox.south) * 1.4);
  return Math.max(0, Math.min(12, Math.log2(360 * width / (256 * Math.max(span, 0.01))) - 1));
}

export type GlobeZoomControls = { zoomIn: () => void; zoomOut: () => void };
export type GlobeMapStatus = {
  center: [number, number];
  zoom: number;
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
  loadRuntime = loadGlobeRuntime,
  loadImage = loadGlobeImage,
}: {
  basemapKey: string;
  tiandituToken: string;
  fitBbox: Bbox;
  layers: GlobeLayers;
  onSceneSelect?: (sceneId: string) => void;
  onZoomControlsChange?: (controls: GlobeZoomControls | null) => void;
  onStatusChange?: (status: GlobeMapStatus) => void;
  loadRuntime?: () => Promise<GlobeRuntime>;
  loadImage?: (url: string) => Promise<HTMLImageElement>;
}) {
  const { t } = useI18n();
  const containerRef = useRef<HTMLDivElement | null>(null);
  const mapRef = useRef<MapLibreMap | null>(null);
  const appliedStyleRef = useRef("");
  const styleReadyRef = useRef(false);
  const [mapApi, setMapApi] = useState<MapLibreMap | null>(null);
  const layersRef = useRef(layers);
  const selectRef = useRef(onSceneSelect);
  const zoomControlsCallbackRef = useRef(onZoomControlsChange);
  const statusCallbackRef = useRef(onStatusChange);
  layersRef.current = layers;
  selectRef.current = onSceneSelect;
  zoomControlsCallbackRef.current = onZoomControlsChange;
  statusCallbackRef.current = onStatusChange;
  const [styleVersion, setStyleVersion] = useState(0);
  const [error, setError] = useState(false);

  useEffect(() => {
    let disposed = false;
    let observer: ResizeObserver | null = null;
    void loadRuntime().then((runtime) => {
      if (disposed || !containerRef.current) return;
      try {
        const map = new runtime.Map({
          container: containerRef.current,
          style: buildGlobeMapStyle({ basemapKey, tiandituToken }),
          center: [(fitBbox.west + fitBbox.east) / 2, (fitBbox.south + fitBbox.north) / 2],
          zoom: zoomForBbox(fitBbox, containerRef.current.clientWidth),
          minZoom: 0,
          maxZoom: 18,
          attributionControl: false,
          refreshExpiredTiles: false,
          canvasContextAttributes: { antialias: true },
        });
        mapRef.current = map;
        appliedStyleRef.current = `${basemapKey}\u0000${tiandituToken}`;
        setMapApi(map);
        const reportStatus = (pointer?: [number, number] | null) => {
          const center = map.getCenter();
          statusCallbackRef.current?.({ center: [center.lng, center.lat], zoom: map.getZoom(), pointer });
        };
        zoomControlsCallbackRef.current?.({
          zoomIn: () => map.zoomIn(),
          zoomOut: () => map.zoomOut(),
        });
        reportStatus();
        map.on("move", () => { if (!disposed) reportStatus(); });
        map.on("zoom", () => { if (!disposed) reportStatus(); });
        map.on("load", () => { if (!disposed) reportStatus(); });
        map.on("style.load", () => {
          if (disposed) return;
          styleReadyRef.current = true;
          setStyleVersion((value) => value + 1);
        });
        map.on("mousemove", (event) => {
          if (disposed) return;
          const camera = (map as unknown as { _camera?: { projectedCamera?: Parameters<typeof globePointerLonLat>[0] } })._camera;
          const coordinate = pointerCoordinates(map, camera?.projectedCamera, event.point);
          reportStatus(coordinate);
          map.getCanvas().style.cursor = coordinate === null ? "default" : "";
        });
        map.on("mouseout", () => { if (!disposed) reportStatus(); });
        map.on("click", (event) => {
          const camera = (map as unknown as { _camera?: { projectedCamera?: Parameters<typeof globePointerLonLat>[0] } })._camera;
          if (pointerCoordinates(map, camera?.projectedCamera, event.point) === null) return;
          if (!map.getLayer("globe-scene-fill")) return;
          const features = map.queryRenderedFeatures(event.point, { layers: ["globe-scene-fill"] });
          const sceneId = features[0]?.properties?.sceneId;
          if (typeof sceneId === "string") selectRef.current?.(sceneId);
        });
        observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => map.resize());
        if (observer && containerRef.current) observer.observe(containerRef.current);
      } catch {
        if (!disposed) setError(true);
      }
    }).catch(() => { if (!disposed) setError(true); });
    return () => {
      disposed = true;
      observer?.disconnect();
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
    mapApi.setStyle(buildGlobeMapStyle({ basemapKey, tiandituToken }));
  }, [basemapKey, tiandituToken, mapApi]);

  useEffect(() => {
    if (!mapApi || !validBbox(fitBbox)) return;
    const reducedMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches;
    mapApi.fitBounds(
      [[fitBbox.west, fitBbox.south], [fitBbox.east, fitBbox.north]],
      { padding: 40, duration: reducedMotion ? 0 : 300 },
    );
  }, [mapApi, fitBbox.west, fitBbox.south, fitBbox.east, fitBbox.north]);

  useEffect(() => {
    const map = mapApi;
    if (!map || !styleVersion || !styleReadyRef.current) return;
    const data = layersRef.current;
    syncCollection(map, "globe-aoi", data.aoi, "globe-aoi-fill", "#facc15", "#eab308", 3, 0.12);
    syncCollection(map, "globe-scenes", data.scenes, "globe-scene-fill", "#fbbf24", "#d97706", 1.5, 0.06);
    syncCollection(map, "globe-selected", data.selectedScenes, "globe-selected-fill", "#f97316", "#fb923c", 4, 0.24);
    void syncImages(map, data.images, loadImage, () => styleReadyRef.current);
    // Style rebuilds create fresh sources; styleVersion re-applies the same frozen data.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [layers, styleVersion, mapApi, loadImage]);

  return (
    <div className="absolute inset-0 z-0 bg-[#0b1324]" data-testid="workbench-globe-map" data-map-mode="3d">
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
) {
  const source = map.getSource(sourceId);
  if (source?.type === "geojson") (source as GeoJSONSource).setData(data as never);
  else map.addSource(sourceId, { type: "geojson", data: data as never });
  if (!map.getLayer(layerId)) {
    map.addLayer({
      id: layerId, type: "fill", source: sourceId,
      paint: { "fill-color": fill, "fill-opacity": opacity },
    });
  }
  const lineId = `${layerId}-outline`;
  if (!map.getLayer(lineId)) {
    map.addLayer({
      id: lineId, type: "line", source: sourceId,
      paint: { "line-color": stroke, "line-width": width },
    });
  }
}

const activeImageLayers = new WeakMap<MapLibreMap, Set<string>>();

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
    if (map.getLayer(layerId)) continue;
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
      map.addLayer({ id: layerId, type: "raster", source: sourceId, paint: { "raster-opacity": 1 } });
      // Keep imagery beneath AOI and scene highlights regardless of addition order.
      map.moveLayer(layerId, "globe-aoi-fill");
    }
  }
}
