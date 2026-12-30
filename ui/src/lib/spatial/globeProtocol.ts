import type { SkySpecification, StyleSpecification } from "maplibre-gl";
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
} from "./mapLayerAnchors.ts";
import { mapProvider, mapTileLayer, type MapProviderKey } from "../mapProviders.ts";
import {
  placeNameLabelProvider,
  placeNameLabelTiles,
  placeNameLabelsEnabled,
  worldBoundaryProvider,
  worldBoundaryTiles,
  type ActivePlaceLabelMode,
  type PlaceLabelMode,
} from "../mapPlaceLabels.ts";

export const GLOBE_PLACE_LABEL_LAYER_IDS: Record<ActivePlaceLabelMode, string> = {
  image: "globe-place-labels",
  vector: "globe-place-labels-vector",
  terrain: "globe-place-labels-terrain",
};

export const GLOBE_WORLD_BOUNDARY_SOURCE_ID = "world-boundary" as const;
export const GLOBE_WORLD_BOUNDARY_LAYER_ID = "globe-world-boundary" as const;

export const GLOBE_SAFE_BASEMAP_FALLBACK = "arcgisSatellite" as const;
export const TERRAIN_SOURCE_ID = "globe-terrain";
export const TERRAIN_TILE_URL = "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png";
export const TERRAIN_ATTRIBUTION = "AWS Terrain Tiles";
export const GLOBE_SKY: SkySpecification = {
  "sky-color": "#050b18",
  "horizon-color": "#254b70",
  "fog-color": "#0b1324",
  "sky-horizon-blend": 0.5,
  "horizon-fog-blend": 0.6,
  "fog-ground-blend": 0.25,
  "atmosphere-blend": ["interpolate", ["linear"], ["zoom"], 0, 1, 6, 0.35, 8.5, 0],
};

export type MapLibreProjectionType = "mercator" | "globe";

export const GCJ02_PROTOCOL_PROVIDER_KEYS = ["gaodeMap", "gaodeSatellite"] as const;
export type Gcj02ProtocolProviderKey = (typeof GCJ02_PROTOCOL_PROVIDER_KEYS)[number];

export function isGcj02ProtocolProvider(key: string): key is Gcj02ProtocolProviderKey {
  return key === "gaodeMap" || key === "gaodeSatellite";
}

/**
 * Returns the custom Tauri URI scheme template for a GCJ-02 provider.
 * WebView2 on Windows maps custom schemes to `http://<scheme>.localhost`;
 * WKWebView on macOS and WebKitGTK on Linux use `<scheme>://localhost`.
 */
export function gcj02TileUrlTemplate(
  sourceKey: Gcj02ProtocolProviderKey,
  options?: { platform?: "windows" | "posix" },
): string {
  const isWindows = options?.platform
    ? options.platform === "windows"
    : typeof navigator !== "undefined" && /\bWindows\b/i.test(navigator.userAgent ?? "");
  const origin = isWindows ? "http://gcj02.localhost" : "gcj02://localhost";
  return `${origin}/${sourceKey}/{z}/{x}/{y}`;
}

/** Scientific overlays are WGS84. Never put a shifted GCJ-02 raster under them directly. */
export function isGlobeSafeBasemap(key: string): key is MapProviderKey {
  return mapProvider(key as MapProviderKey).key === (key as MapProviderKey)
    && mapProvider(key as MapProviderKey).crs === "EPSG:3857";
}

export function resolveGlobeBasemap(key: string): MapProviderKey {
  return isGlobeSafeBasemap(key) ? key : GLOBE_SAFE_BASEMAP_FALLBACK;
}

export function buildGlobeMapStyle(opts: {
  basemapKey: string;
  tiandituToken?: string | null;
  cartoFallbackActive?: boolean;
  placeLabelsEnabled?: boolean;
  placeLabelMode?: PlaceLabelMode;
  worldBoundaryEnabled?: boolean;
  projection?: MapLibreProjectionType;
  allowGcj02Protocol?: boolean;
  gcj02Platform?: "windows" | "posix";
}): StyleSpecification {
  const useGcj02Bridge = Boolean(opts.allowGcj02Protocol && isGcj02ProtocolProvider(opts.basemapKey));
  const key: MapProviderKey = useGcj02Bridge
    ? (opts.basemapKey as Gcj02ProtocolProviderKey)
    : resolveGlobeBasemap(opts.basemapKey);
  const provider = mapProvider(key);
  const layer = mapTileLayer(key, opts.tiandituToken);
  const useCartoEsriFallback = Boolean(
    opts.cartoFallbackActive && (key === "cartoDark" || key === "cartoLight"),
  );
  const template = layer.url.replaceAll("{r}", "{ratio}");
  const tiles = useCartoEsriFallback
    ? [
        key === "cartoDark"
          ? "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Dark_Gray_Base/MapServer/tile/{z}/{y}/{x}"
          : "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Light_Gray_Base/MapServer/tile/{z}/{y}/{x}",
      ]
    : useGcj02Bridge
      ? [gcj02TileUrlTemplate(opts.basemapKey as Gcj02ProtocolProviderKey, { platform: opts.gcj02Platform })]
      : layer.subdomains.length
        ? layer.subdomains.map((subdomain) => template.replaceAll("{s}", subdomain))
        : [template];
  const basemapAttribution = useCartoEsriFallback ? "© Esri" : provider.attribution;
  const activeLabelMode: PlaceLabelMode =
    opts.placeLabelMode ?? (opts.placeLabelsEnabled === false ? "off" : "image");
  const labelsAllowed = placeNameLabelsEnabled(key);
  const imageLabels = placeNameLabelProvider("image");
  const vectorLabels = placeNameLabelProvider("vector");
  const terrainLabels = placeNameLabelProvider("terrain");
  const worldBoundary = worldBoundaryProvider();
  return {
    version: 8,
    projection: { type: opts.projection ?? "globe" },
    sources: {
      basemap: {
        type: "raster",
        tiles,
        tileSize: 256,
        maxzoom: provider.max_zoom ?? 18,
        attribution: basemapAttribution,
      },
      [GLOBE_WORLD_BOUNDARY_SOURCE_ID]: {
        type: "raster",
        tiles: worldBoundaryTiles(opts.tiandituToken),
        tileSize: 256,
        maxzoom: worldBoundary.max_zoom ?? 10,
        attribution: worldBoundary.attribution,
      },
      "place-labels": {
        type: "raster",
        tiles: placeNameLabelTiles(opts.tiandituToken, "image"),
        tileSize: 256,
        maxzoom: imageLabels.max_zoom ?? 18,
        attribution: imageLabels.attribution,
      },
      "place-labels-vector": {
        type: "raster",
        tiles: placeNameLabelTiles(opts.tiandituToken, "vector"),
        tileSize: 256,
        maxzoom: vectorLabels.max_zoom ?? 18,
        attribution: vectorLabels.attribution,
      },
      "place-labels-terrain": {
        type: "raster",
        tiles: placeNameLabelTiles(opts.tiandituToken, "terrain"),
        tileSize: 256,
        maxzoom: terrainLabels.max_zoom ?? 14,
        attribution: terrainLabels.attribution,
      },
      [TERRAIN_SOURCE_ID]: {
        type: "raster-dem",
        tiles: [TERRAIN_TILE_URL],
        tileSize: 256,
        maxzoom: 12,
        encoding: "terrarium",
        attribution: TERRAIN_ATTRIBUTION,
      },
    },
    layers: [
      { id: "background", type: "background", paint: { "background-color": "#0b1324" } },
      {
        id: "globe-basemap",
        type: "raster",
        source: "basemap",
        paint: { "raster-fade-duration": 150, "raster-opacity": 1, "raster-resampling": "linear" },
      },
      {
        id: "globe-hillshade",
        type: "hillshade",
        source: TERRAIN_SOURCE_ID,
        layout: { visibility: "none" },
        paint: {
          "hillshade-exaggeration": ["interpolate", ["linear"], ["zoom"], 6, 0.22, 11, 0.16, 13, 0],
          "hillshade-shadow-color": "#0f172a",
          "hillshade-highlight-color": "#ffffff",
        },
      },
      createAnchorLayerSpec(ANCHOR_BASEMAP),
      createAnchorLayerSpec(ANCHOR_RASTER_BOTTOM),
      createAnchorLayerSpec(ANCHOR_RASTER_TOP),
      createAnchorLayerSpec(ANCHOR_SWIPE_CLIP),
      {
        id: GLOBE_WORLD_BOUNDARY_LAYER_ID,
        type: "raster",
        source: GLOBE_WORLD_BOUNDARY_SOURCE_ID,
        layout: { visibility: opts.worldBoundaryEnabled ? "visible" : "none" },
        paint: { "raster-fade-duration": 0, "raster-opacity": 0.9 },
      },
      {
        id: GLOBE_PLACE_LABEL_LAYER_IDS.image,
        type: "raster",
        source: "place-labels",
        layout: { visibility: labelsAllowed && activeLabelMode === "image" ? "visible" : "none" },
        paint: { "raster-fade-duration": 0, "raster-opacity": 0.9 },
      },
      {
        id: GLOBE_PLACE_LABEL_LAYER_IDS.vector,
        type: "raster",
        source: "place-labels-vector",
        layout: { visibility: labelsAllowed && activeLabelMode === "vector" ? "visible" : "none" },
        paint: { "raster-fade-duration": 0, "raster-opacity": 0.9 },
      },
      {
        id: GLOBE_PLACE_LABEL_LAYER_IDS.terrain,
        type: "raster",
        source: "place-labels-terrain",
        layout: { visibility: labelsAllowed && activeLabelMode === "terrain" ? "visible" : "none" },
        paint: { "raster-fade-duration": 0, "raster-opacity": 0.9 },
      },
      createAnchorLayerSpec(ANCHOR_PLACE_LABELS),
      createAnchorLayerSpec(ANCHOR_CATALOG_FOOTPRINTS),
      createAnchorLayerSpec(ANCHOR_VECTOR_TOP),
      createAnchorLayerSpec(ANCHOR_DECK_TOP),
      createAnchorLayerSpec(ANCHOR_AOI_TOP),
    ],
    sky: GLOBE_SKY,
  };
}

export type GlobeRayCamera = {
  projection: "vertical-perspective";
  cameraPosition: ArrayLike<number>;
  inverseModelViewProjectionMatrix: ArrayLike<number>;
  width: number;
  height: number;
};

type ProjectedCamera = GlobeRayCamera | {
  projection: "mercator" | "globe";
  globeness?: number;
  verticalPerspective?: GlobeRayCamera;
};

export type GlobePointer = readonly [number, number] | { x: number; y: number };

/**
 * MapLibre reports the horizon for pointer positions outside a globe. Intersect
 * the actual camera ray with the unit sphere first; only then unproject to WGS84.
 */
export function globePointerLonLat(
  camera: ProjectedCamera | null | undefined,
  point: GlobePointer,
): [number, number] | null {
  if (!camera) return null;
  if (camera.projection === "mercator" || (camera.projection === "globe" && (camera.globeness ?? 0) <= 0)) {
    return null; // Mercator conversion belongs to the map API, not the globe ray helper.
  }
  const rayCamera: GlobeRayCamera | undefined = camera.projection === "vertical-perspective" ? camera : camera.verticalPerspective;
  if (!rayCamera) return null;
  const { width, height, cameraPosition: origin, inverseModelViewProjectionMatrix: m } = rayCamera;
  if (![width, height].every(Number.isFinite) || width <= 0 || height <= 0 || m.length < 16) return null;
  const x = "x" in point ? point.x : point[0];
  const y = "x" in point ? point.y : point[1];
  if (![x, y].every(Number.isFinite)) return null;
  const cx = (x / width) * 2 - 1;
  const cy = 1 - (y / height) * 2;
  const unproject = (offset: number) => (
    m[offset] * cx + m[offset + 4] * cy + m[offset + 8] + m[offset + 12]
  ) / (m[3] * cx + m[7] * cy + m[11] + m[15]);
  const tx = unproject(0);
  const ty = unproject(1);
  const tz = unproject(2);
  const length = Math.hypot(tx - origin[0], ty - origin[1], tz - origin[2]);
  if (!Number.isFinite(length) || length === 0) return null;
  const dx = (tx - origin[0]) / length;
  const dy = (ty - origin[1]) / length;
  const dz = (tz - origin[2]) / length;
  const b = origin[0] * dx + origin[1] * dy + origin[2] * dz;
  const c = origin[0] ** 2 + origin[1] ** 2 + origin[2] ** 2 - 1;
  const discriminant = b * b - c;
  if (discriminant < 0) return null;
  const distance = -b - Math.sqrt(discriminant);
  if (distance < 0) return null;
  const hx = origin[0] + distance * dx;
  const hy = origin[1] + distance * dy;
  const hz = origin[2] + distance * dz;
  const horizontal = Math.hypot(hx, hz);
  const lon = Math.atan2(hx, hz) * 180 / Math.PI;
  const lat = Math.atan2(hy, horizontal) * 180 / Math.PI;
  return Number.isFinite(lon) && Number.isFinite(lat) ? [lon, lat] : null;
}
