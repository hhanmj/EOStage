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

function loadImageElement(
  src: string,
  image: HTMLImageElement,
  setCrossOrigin: boolean,
): Promise<HTMLImageElement> {
  if (setCrossOrigin) image.crossOrigin = "anonymous";
  return new Promise((resolve, reject) => {
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error("Map overlay image failed to load"));
    image.src = src;
  });
}

export async function loadMapLibreImage(
  url: string,
  image: HTMLImageElement = new Image(),
): Promise<HTMLImageElement> {
  const isHttp = /^https?:\/\//i.test(url);
  try {
    return await loadImageElement(url, image, isHttp);
  } catch (initialError) {
    if (
      !isHttp
      || typeof fetch !== "function"
      || typeof URL?.createObjectURL !== "function"
      || typeof Image !== "function"
    ) {
      throw initialError;
    }
    // Bypass poisoned non-CORS <img> HTTP cache entries in WKWebView/WebView2.
    const resp = await fetch(url, { mode: "cors", cache: "reload" });
    if (!resp.ok) {
      throw new Error(`Map overlay image fetch failed (${resp.status})`);
    }
    const blob = await resp.blob();
    const objectUrl = URL.createObjectURL(blob);
    const fallbackImage = new Image();
    return new Promise<HTMLImageElement>((resolve, reject) => {
      const revoke = () => {
        try {
          URL.revokeObjectURL?.(objectUrl);
        } catch {
          // Ignore revoke errors in constrained environments.
        }
      };
      fallbackImage.onload = () => {
        revoke();
        resolve(fallbackImage);
      };
      fallbackImage.onerror = () => {
        revoke();
        reject(new Error("Map overlay image failed to decode"));
      };
      try {
        fallbackImage.src = objectUrl;
      } catch (err) {
        revoke();
        reject(err);
      }
    });
  }
}
