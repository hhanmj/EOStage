import { useEffect, useMemo, useRef, useState } from "react";
import type { GeoJSONSource, ImageSource, Map as MapLibreMap } from "maplibre-gl";
import { MapPin } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import type { SceneRow } from "@/lib/bridge";
import { loadMapLibreRuntime } from "@/lib/spatial/maplibreRuntime";
import { imageCoordinates } from "@/lib/spatial/globeLayers";
import { MINTPY_PLOT_COLORS } from "@/lib/insarMintpyPlot";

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
  onClickLatLon?: (lat: number, lon: number) => void;
  testId?: string;
}

type BoundsTuple = [number, number, number, number]; // [west, south, east, north]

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

function sceneToFeature(scene: SceneRow): Record<string, unknown> | null {
  const orbit = String(scene.orbit_direction ?? "").toUpperCase();
  const track = scene.relative_orbit ?? scene.path ?? "";
  const rawGeom = (scene as unknown as { geometry?: unknown }).geometry;
  if (rawGeom && typeof rawGeom === "object") {
    const geom = rawGeom as { type?: string; coordinates?: unknown };
    if (
      (geom.type === "Polygon" || geom.type === "MultiPolygon") &&
      Array.isArray(geom.coordinates)
    ) {
      return {
        type: "Feature",
        geometry: geom,
        properties: {
          scene_id: scene.scene_id,
          orbit,
          track: String(track),
        },
      };
    }
  }
  const bbox = (scene as unknown as { bbox?: number[] }).bbox;
  if (
    Array.isArray(bbox) &&
    bbox.length === 4 &&
    bbox.every((n) => typeof n === "number" && Number.isFinite(n))
  ) {
    const [w, s, e, n] = bbox;
    return {
      type: "Feature",
      geometry: {
        type: "Polygon",
        coordinates: [
          [
            [w, s],
            [e, s],
            [e, n],
            [w, n],
            [w, s],
          ],
        ],
      },
      properties: {
        scene_id: scene.scene_id,
        orbit,
        track: String(track),
      },
    };
  }
  return null;
}

function extendBoundsFromCoords(coords: unknown, acc: { w: number; s: number; e: number; n: number }): void {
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
    const geom = f.geometry as { coordinates?: unknown } | undefined;
    if (geom?.coordinates) extendBoundsFromCoords(geom.coordinates, acc);
  }
  if (!Number.isFinite(acc.w) || !Number.isFinite(acc.s) || !Number.isFinite(acc.e) || !Number.isFinite(acc.n)) {
    return null;
  }
  return [acc.w, acc.s, acc.e, acc.n];
}

function buildMarkerCollection(
  refLat: number | null | undefined,
  refLon: number | null | undefined,
  pxLat: number | null | undefined,
  pxLon: number | null | undefined,
): Record<string, unknown> {
  const features: Array<Record<string, unknown>> = [];
  if (refLat != null && refLon != null && Number.isFinite(refLat) && Number.isFinite(refLon)) {
    features.push({
      type: "Feature",
      geometry: { type: "Point", coordinates: [refLon, refLat] },
      properties: { kind: "insar_reference", label: "Ref ★" },
    });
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

/**
 * Lightweight embedded MapLibre GL preview for InSAR Step 01 (Sentinel-1 footprints)
 * and Step 05 (geocoded MintPy LOS velocity raster overlay + reference/pixel markers).
 * Safely unmounts WebGL on route/tab exit and degrades cleanly without WebGL.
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
  onClickLatLon,
  testId = "insar-map-preview",
}: InsarMapPreviewProps) {
  const { t } = useI18n();
  const containerRef = useRef<HTMLDivElement | null>(null);
  const mapRef = useRef<MapLibreMap | null>(null);
  const clickCbRef = useRef(onClickLatLon);
  clickCbRef.current = onClickLatLon;
  const [mapError, setMapError] = useState(false);

  const webglAvailable = useMemo(() => detectWebGLSupport(), []);

  const footprintFeatures = useMemo(() => {
    if (!scenes || scenes.length === 0) return [];
    const out: Array<Record<string, unknown>> = [];
    for (const scene of scenes) {
      const feat = sceneToFeature(scene);
      if (feat) out.push(feat);
    }
    return out;
  }, [scenes]);

  const validOverlayBounds = useMemo<BoundsTuple | null>(() => {
    if (
      !overlayBoundsLatLon ||
      overlayBoundsLatLon.length !== 4 ||
      !overlayBoundsLatLon.every((n) => typeof n === "number" && Number.isFinite(n))
    ) {
      return null;
    }
    const [south, west, north, east] = overlayBoundsLatLon;
    return [west, south, east, north];
  }, [overlayBoundsLatLon]);

  const targetBounds = useMemo<BoundsTuple | null>(() => {
    if (validOverlayBounds) return validOverlayBounds;
    if (footprintFeatures.length > 0) return computeFeaturesBounds(footprintFeatures);
    return null;
  }, [footprintFeatures, validOverlayBounds]);

  useEffect(() => {
    if (!active || !webglAvailable || !containerRef.current) return;
    let cancelled = false;
    let instance: MapLibreMap | null = null;

    const init = async () => {
      try {
        const maplibre = await loadMapLibreRuntime();
        if (cancelled || !containerRef.current) return;
        const map = new maplibre.Map({
          container: containerRef.current,
          attributionControl: false,
          style: {
            version: 8,
            sources: {
              basemap: {
                type: "raster",
                tiles: ["https://a.basemaps.cartocdn.com/light_all/{z}/{x}/{y}.png"],
                tileSize: 256,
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
            ],
          },
          center: targetBounds
            ? [(targetBounds[0] + targetBounds[2]) / 2, (targetBounds[1] + targetBounds[3]) / 2]
            : [0, 20],
          zoom: targetBounds ? 8 : 1.5,
        });
        instance = map;
        mapRef.current = map;

        map.on("load", () => {
          if (cancelled) return;
          if (targetBounds) {
            try {
              map.fitBounds(
                [
                  [targetBounds[0], targetBounds[1]],
                  [targetBounds[2], targetBounds[3]],
                ],
                { padding: 28, duration: 0, maxZoom: 14 },
              );
            } catch {
              // ignore fitBounds error for degenerate box
            }
          }

          if (!map.getSource("insar-preview-footprints")) {
            map.addSource("insar-preview-footprints", {
              type: "geojson",
              data: { type: "FeatureCollection", features: footprintFeatures } as never,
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

          if (overlayDataUrl && validOverlayBounds && !map.getSource("insar-preview-overlay")) {
            const [w, s, e, n] = validOverlayBounds;
            map.addSource("insar-preview-overlay", {
              type: "image",
              url: overlayDataUrl,
              coordinates: imageCoordinates({ west: w, south: s, east: e, north: n }) as never,
            });
            map.addLayer({
              id: "insar-preview-overlay-layer",
              type: "raster",
              source: "insar-preview-overlay",
              paint: { "raster-opacity": overlayOpacity },
            });
          }

          if (!map.getSource("insar-preview-markers")) {
            map.addSource("insar-preview-markers", {
              type: "geojson",
              data: buildMarkerCollection(
                referenceLat,
                referenceLon,
                activePixelLat,
                activePixelLon,
              ) as never,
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
      if (instance) {
        try {
          instance.remove();
        } catch {
          // ignore remove errors during unmount
        }
      }
      mapRef.current = null;
    };
    // Initialize/teardown strictly on active/webgl lifecycle; data updates sync in effect below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, webglAvailable]);

  // Synchronize live footprints / overlay / markers onto mounted MapLibre instance
  useEffect(() => {
    const map = mapRef.current;
    if (!map || !map.isStyleLoaded?.()) return;

    const fpSource = map.getSource("insar-preview-footprints") as GeoJSONSource | undefined;
    if (fpSource) {
      fpSource.setData({ type: "FeatureCollection", features: footprintFeatures } as never);
    }

    const overlaySource = map.getSource("insar-preview-overlay") as ImageSource | undefined;
    if (overlaySource && overlayDataUrl && validOverlayBounds) {
      const [w, s, e, n] = validOverlayBounds;
      overlaySource.updateImage({
        url: overlayDataUrl,
        coordinates: imageCoordinates({ west: w, south: s, east: e, north: n }) as never,
      });
    }

    const markerSource = map.getSource("insar-preview-markers") as GeoJSONSource | undefined;
    if (markerSource) {
      markerSource.setData(
        buildMarkerCollection(referenceLat, referenceLon, activePixelLat, activePixelLon) as never,
      );
    }
  }, [
    footprintFeatures,
    overlayDataUrl,
    validOverlayBounds,
    referenceLat,
    referenceLon,
    activePixelLat,
    activePixelLon,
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
      <div className="pointer-events-none absolute top-2 left-2 rounded-sp-xs border border-sp-line bg-sp-card/90 px-2 py-0.5 text-xs font-medium text-sp-text-secondary backdrop-blur-xs">
        {overlayDataUrl
          ? "MapLibre · LOS"
          : t("panels.hyp3.mapPreviewSceneCount", { count: String(footprintFeatures.length) })}
      </div>
    </div>
  );
}
