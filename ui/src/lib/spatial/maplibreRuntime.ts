import type { Map as MapLibreMap, MapOptions } from "maplibre-gl";

export const MAP_DRAG_PAN_OPTIONS = { linearity: 0.35, maxSpeed: 900, deceleration: 3600 };

export type MapLibreRuntime = {
  Map: new (options: MapOptions) => MapLibreMap;
};

/**
 * Shared dynamic MapLibre GL JS runtime loader with Vite worker URL wiring.
 * Reused by both `WorkbenchGlobeMap` and `SharedMapLibreView`.
 */
export async function loadMapLibreRuntime(): Promise<MapLibreRuntime> {
  const maplibre = await import("maplibre-gl");
  if (typeof maplibre.setWorkerUrl === "function") {
    try {
      const worker = await import("maplibre-gl/dist/maplibre-gl-worker.mjs?url");
      if (worker.default) maplibre.setWorkerUrl(worker.default);
    } catch {
      // MapLibre's bundled worker remains the browser fallback.
    }
  }
  return maplibre as MapLibreRuntime;
}

export async function loadMapLibreImage(
  url: string,
  image: HTMLImageElement = new Image(),
): Promise<HTMLImageElement> {
  if (/^https?:\/\//i.test(url)) image.crossOrigin = "anonymous";
  return new Promise((resolve, reject) => {
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error("Map overlay image failed to load"));
    image.src = url;
  });
}
