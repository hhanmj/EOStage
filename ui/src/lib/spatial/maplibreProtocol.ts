/**
 * MapLibre GL browser-only protocol, basemap styles, and Terrarium 3D terrain configuration.
 * All external tiles route through Tauri IPC (`eostage-tile://`) so WebView CSP stays strict.
 */

import type { StyleSpecification } from "maplibre-gl";
import type { DesktopShellBridge, SpatialOrbitCatalogResponse } from "../desktopShellBridge.ts";
import {
  ENABLED_MAP_PROVIDERS,
  mapProvider,
  mapTileLayer,
  type MapProviderKey,
} from "../mapProviders.ts";

export type SpatialBasemapKey = MapProviderKey;

export type SpatialBasemapDef = {
  key: SpatialBasemapKey;
  labelZh: string;
  labelEn: string;
  labelJa: string;
  tiles: string[];
  attribution: string;
  maxzoom: number;
};

export const SPATIAL_BASEMAP_OPTIONS: readonly SpatialBasemapDef[] = ENABLED_MAP_PROVIDERS.map(
  (provider) => ({
    key: provider.key,
    labelZh: provider.display_name,
    labelEn: provider.display_name,
    labelJa: provider.display_name,
    tiles: [provider.tile_url_template],
    attribution: provider.attribution,
    maxzoom: provider.max_zoom ?? 18,
  }),
);

const TERRARIUM_URL =
  "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png";

export function normalizeSpatialBasemapKey(key?: string | null): SpatialBasemapKey {
  const found = SPATIAL_BASEMAP_OPTIONS.find((item) => item.key === key);
  return found ? found.key : "arcgisSatellite";
}

export function buildSpatialMapStyle(opts: {
  basemapKey?: string | null;
  terrain3d?: boolean;
  hillshade?: boolean;
  terrainExaggeration?: number;
  projection?: "globe" | "mercator";
  useBridgeProtocol?: boolean;
  tiandituToken?: string | null;
}): StyleSpecification {
  const key = normalizeSpatialBasemapKey(opts.basemapKey);
  const provider = mapProvider(key);
  const layer = mapTileLayer(key, opts.tiandituToken);
  const prefix = opts.useBridgeProtocol === false ? "" : "eostage-tile://";
  const rawTiles = provider.subdomains.length
    ? provider.subdomains.map((subdomain) => layer.url.replaceAll("{s}", subdomain))
    : [layer.url];
  const tiles = rawTiles.map((url) => `${prefix}${url}`);

  const sources: StyleSpecification["sources"] = {
    basemap: {
      type: "raster",
      tiles,
      tileSize: 256,
      maxzoom: provider.max_zoom ?? 18,
      attribution: provider.attribution,
    },
    terrarium: {
      type: "raster-dem",
      tiles: [`${prefix}${TERRARIUM_URL}`],
      tileSize: 256,
      maxzoom: 14,
      encoding: "terrarium",
      attribution: "© Mapzen / AWS Open Data Terrarium",
    },
  };

  return {
    version: 8,
    projection: {
      type: opts.projection === "mercator" ? "mercator" : "globe",
    },
    sources,
    layers: [
      {
        id: "spatial-background",
        type: "background",
        paint: {
          "background-color": key === "cartoDark" ? "#0b111c" : "#0e1726",
        },
      },
      {
        id: "spatial-basemap-raster",
        type: "raster",
        source: "basemap",
        paint: {
          "raster-fade-duration": 180,
        },
      },
      {
        id: "spatial-hillshade",
        type: "hillshade",
        source: "terrarium",
        layout: {
          visibility: opts.hillshade ? "visible" : "none",
        },
        paint: {
          "hillshade-exaggeration": 0.45,
          "hillshade-shadow-color": "#090d16",
          "hillshade-highlight-color": "#f8fafc",
        },
      },
    ],
    ...(opts.terrain3d
      ? {
          terrain: {
            source: "terrarium",
            exaggeration: Math.max(1.0, Math.min(3.0, opts.terrainExaggeration ?? 1.4)),
          },
          sky: {
            "sky-color": "#050d1c",
            "horizon-color": "#1c4a7a",
            "fog-color": "#081426",
            "sky-horizon-blend": 0.45,
            "horizon-fog-blend": 0.6,
            "fog-ground-blend": 0.25,
            "atmosphere-blend": ["interpolate", ["linear"], ["zoom"], 0, 1, 4.5, 0.85, 6.5, 0],
          },
        }
      : {
          sky: {
            "sky-color": "#050d1c",
            "horizon-color": "#1c4a7a",
            "fog-color": "#081426",
            "sky-horizon-blend": 0.45,
            "horizon-fog-blend": 0.6,
            "fog-ground-blend": 0.25,
            "atmosphere-blend": ["interpolate", ["linear"], ["zoom"], 0, 0.9, 5, 0.45, 7, 0],
          },
        }),
  };
}

export async function fetchSpatialOrbitCatalogWithDevFallback(
  bridge: DesktopShellBridge | null,
  forceRefresh = false,
): Promise<SpatialOrbitCatalogResponse> {
  const spatial = bridge?.application?.spatial;
  if (spatial) {
    return spatial.orbitCatalog(forceRefresh);
  }
  const env = (import.meta as unknown as { env?: { DEV?: boolean } }).env;
  if (env?.DEV && typeof fetch === "function") {
    const url = forceRefresh ? "/__dev_spatial/celestrak?force=1" : "/__dev_spatial/celestrak";
    const resp = await fetch(url);
    if (!resp.ok) {
      throw new Error(`Dev CelesTrak proxy HTTP ${resp.status}`);
    }
    return (await resp.json()) as SpatialOrbitCatalogResponse;
  }
  throw new Error("Spatial bridge unavailable");
}

export function isWebGlAvailable(): boolean {
  if (typeof document === "undefined") return false;
  try {
    const canvas = document.createElement("canvas");
    return Boolean(canvas.getContext("webgl2") || canvas.getContext("webgl"));
  } catch {
    return false;
  }
}

function decodeBase64ToArrayBuffer(b64: string): ArrayBuffer {
  const binary = atob(b64);
  const len = binary.length;
  const bytes = new Uint8Array(len);
  for (let i = 0; i < len; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes.buffer;
}

let protocolRegistered = false;
let workerConfigured = false;
let latestBridgeRef: DesktopShellBridge | null = null;

export async function loadMapLibreRuntime(bridge: DesktopShellBridge | null) {
  latestBridgeRef = bridge;
  const maplibregl = await import("maplibre-gl");

  if (!workerConfigured && typeof maplibregl.setWorkerUrl === "function") {
    try {
      const workerMod = await import("maplibre-gl/dist/maplibre-gl-worker.mjs?url");
      if (workerMod?.default) {
        maplibregl.setWorkerUrl(workerMod.default);
        workerConfigured = true;
      }
    } catch {
      // Fallback: MapLibre will try blob/default worker if Vite ?url is unavailable in test envs
    }
  }

  if (!protocolRegistered && typeof maplibregl.addProtocol === "function") {
    maplibregl.addProtocol("eostage-tile", async (params, abortController) => {
      const rawUrl = params.url.replace(/^eostage-tile:\/\//, "");
      const spatialBridge = latestBridgeRef?.application?.spatial;
      if (spatialBridge) {
        const res = await spatialBridge.fetchTile(rawUrl);
        return { data: decodeBase64ToArrayBuffer(res.data_base64) };
      }
      const resp = await fetch(rawUrl, { signal: abortController.signal });
      if (!resp.ok) {
        throw new Error(`Tile HTTP ${resp.status}`);
      }
      return { data: await resp.arrayBuffer() };
    });
    protocolRegistered = true;
  }

  return maplibregl;
}
