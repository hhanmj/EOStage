import type { Bbox } from "../bridge.ts";
import { resolveSceneFocusBbox } from "../nisarSubsetEstimate.ts";
import { globePointerLonLat, type MapLibreProjectionType } from "./globeProtocol.ts";
import { computeBboxSpanDeg, computeSphericalCentroid } from "./maplibreGeometry.ts";

/** Auto-disable 3D Terrain below this zoom in globe mode to avoid low-zoom horizon artifacts. */
export const GLOBE_TERRAIN_MIN_ZOOM = 9;
/** Smoothly reset camera pitch to nadir below this zoom when viewing the 3D globe. */
export const LOW_ZOOM_PITCH_RESET_THRESHOLD = 9;
/** Default ease duration (ms) when resetting bearing/pitch back to North-up flat view. */
export const NORTH_RESET_DURATION_MS = 250;
/** Show the 3D compass reset button only when rotated or tilted past this threshold (deg). */
export const COMPASS_VISIBILITY_THRESHOLD_DEG = 0.5;
/** AOIs spanning more than this angle (deg) use spherical centroid `flyTo` instead of flat `fitBounds`. */
export const SPHERICAL_FLYTO_SPAN_DEG = 90;

export function absNormalizedAngleDeg(deg: number): number {
  if (!Number.isFinite(deg)) return 0;
  let next = deg % 360;
  if (next > 180) next -= 360;
  if (next < -180) next += 360;
  return Math.abs(next);
}

export function resetMapNorth(
  map: {
    stop?: () => unknown;
    easeTo?: (options: { bearing?: number; pitch?: number; duration?: number }) => void;
  },
  reducedMotion?: boolean,
): void {
  const prefersReduced = reducedMotion ?? Boolean(
    typeof window !== "undefined"
    && typeof window.matchMedia === "function"
    && window.matchMedia("(prefers-reduced-motion: reduce)").matches,
  );
  map.stop?.();
  map.easeTo?.({
    bearing: 0,
    pitch: 0,
    duration: prefersReduced ? 0 : NORTH_RESET_DURATION_MS,
  });
}

export function snapMercatorNorthIfSkewed(map: {
  getBearing: () => number;
  getPitch: () => number;
  stop?: () => unknown;
  jumpTo?: (options: { bearing?: number; pitch?: number }) => void;
}): boolean {
  const skewed =
    absNormalizedAngleDeg(map.getBearing()) > 0.01
    || (Number.isFinite(map.getPitch()) && Math.abs(map.getPitch()) > 0.01);
  if (!skewed) return false;
  map.stop?.();
  map.jumpTo?.({ bearing: 0, pitch: 0 });
  return true;
}

/**
 * Returns true when the 3D compass reset button should be visible
 * (strictly in 3D globe mode and rotated or tilted past the threshold).
 */
export function shouldShow3dCompass(opts: {
  globeMode: boolean;
  bearing: number;
  pitch: number;
  thresholdDeg?: number;
}): boolean {
  if (!opts.globeMode) return false;
  const threshold = opts.thresholdDeg ?? COMPASS_VISIBILITY_THRESHOLD_DEG;
  return (
    absNormalizedAngleDeg(opts.bearing) > threshold
    || (Number.isFinite(opts.pitch) && Math.abs(opts.pitch) > threshold)
  );
}

export function shouldEnableTerrain(opts: {
  projection: MapLibreProjectionType;
  terrainRequested: boolean;
  zoom: number;
  minTerrainZoom?: number;
}): boolean {
  if (!opts.terrainRequested) return false;
  if (opts.projection === "mercator") return false;
  if (!Number.isFinite(opts.zoom)) return false;
  const threshold = opts.minTerrainZoom ?? GLOBE_TERRAIN_MIN_ZOOM;
  return opts.zoom >= threshold;
}

export function shouldResetPitchForLowZoomGlobe(opts: {
  projection: MapLibreProjectionType;
  zoom: number;
  pitch: number;
}): boolean {
  if (opts.projection !== "globe") return false;
  if (!Number.isFinite(opts.zoom) || !Number.isFinite(opts.pitch)) return false;
  return opts.zoom < LOW_ZOOM_PITCH_RESET_THRESHOLD && opts.pitch > 1;
}

export type MapLibreGuardrailTarget = {
  getZoom: () => number;
  getPitch: () => number;
  getBearing: () => number;
  isRotating?: () => boolean;
  isPitching?: () => boolean;
  isMoving?: () => boolean;
  stop?: () => unknown;
  jumpTo?: (options: { pitch?: number; bearing?: number }) => void;
  setProjection?: (projection: { type: MapLibreProjectionType }) => void;
  setTerrain?: (terrain: { source: string; exaggeration: number } | null) => void;
  easeTo?: (options: { pitch?: number; bearing?: number; duration?: number }) => void;
  setLayoutProperty?: (layerId: string, name: "visibility", value: "visible" | "none") => unknown;
  getLayer?: (layerId: string) => unknown;
  dragRotate?: { disable?: () => void };
  touchPitch?: { enable?: () => void; disable?: () => void };
  touchZoomRotate?: { enableRotation?: () => void; disableRotation?: () => void };
  keyboard?: { enableRotation?: () => void; disableRotation?: () => void };
};

/**
 * Applies EOStage's MapLibre 2D/3D guardrails on a single map instance:
 * - seamless `mercator` <-> `globe` switching via `setProjection`
 * - keeps 2D rotation/pitch gestures disabled for north-up AOI drawing
 * - cancels inertia and smoothly resets both `bearing: 0` and `pitch: 0` on 3D -> 2D
 * - auto-disable 3D terrain when `zoom < minTerrainZoom` in globe mode (or in mercator)
 * - smooth pitch reset when entering low-zoom globe (always preserving `bearing`!)
 */
export function applyProjectionGuardrails(
  map: MapLibreGuardrailTarget,
  opts: {
    projection: MapLibreProjectionType;
    previousProjection?: MapLibreProjectionType;
    previousTerrainActive?: boolean | null;
    terrainRequested: boolean;
    terrainSourceId: string;
    hillshadeLayerId?: string;
    switchProjection?: boolean;
    reducedMotion?: boolean;
    minTerrainZoom?: number;
  },
): { terrainActive: boolean; pitchReset: boolean } {
  if (opts.switchProjection && typeof map.setProjection === "function") {
    map.setProjection({ type: opts.projection });
  }
  if (opts.switchProjection) {
    map.dragRotate?.disable?.();
    if (opts.projection === "mercator") {
      map.touchPitch?.disable?.();
      map.touchZoomRotate?.disableRotation?.();
      map.keyboard?.disableRotation?.();
    } else {
      map.touchPitch?.enable?.();
      map.touchZoomRotate?.enableRotation?.();
      map.keyboard?.enableRotation?.();
    }
  }
  const zoom = map.getZoom();
  const pitch = map.getPitch();
  const bearing = map.getBearing();
  const terrainActive = shouldEnableTerrain({
    projection: opts.projection,
    terrainRequested: opts.terrainRequested,
    zoom,
    minTerrainZoom: opts.minTerrainZoom,
  });
  // Only push terrain/hillshade updates when effective state changes so zoomend
  // never triggers redundant tile-cache / render-state resets (e.g., Z10 -> Z8).
  const terrainChanged =
    opts.previousTerrainActive === undefined
    || opts.previousTerrainActive === null
    || opts.previousTerrainActive !== terrainActive;
  if (terrainChanged && typeof map.setTerrain === "function") {
    map.setTerrain(
      terrainActive ? { source: opts.terrainSourceId, exaggeration: 1.0 } : null,
    );
  }
  if (terrainChanged && opts.hillshadeLayerId && map.getLayer?.(opts.hillshadeLayerId)) {
    map.setLayoutProperty?.(
      opts.hillshadeLayerId,
      "visibility",
      terrainActive ? "visible" : "none",
    );
  }
  if (opts.projection === "mercator") {
    const leavingGlobe = opts.switchProjection === true && opts.previousProjection === "globe";
    const hasNonZeroBearing = absNormalizedAngleDeg(bearing) > 0.001;
    const hasNonZeroPitch = Number.isFinite(pitch) && Math.abs(pitch) > 0.001;
    const hasPitchPastLegacyThreshold = Number.isFinite(pitch) && pitch > 1;
    const isInFlightInertia = Boolean(
      map.isRotating?.() || map.isPitching?.() || map.isMoving?.(),
    );
    if (hasNonZeroBearing || hasNonZeroPitch || (leavingGlobe && isInFlightInertia)) {
      resetMapNorth(map, opts.reducedMotion);
    }
    return { terrainActive, pitchReset: hasPitchPastLegacyThreshold };
  }
  const pitchReset = shouldResetPitchForLowZoomGlobe({
    projection: opts.projection,
    zoom,
    pitch,
  });
  if (pitchReset && typeof map.easeTo === "function") {
    map.easeTo({
      pitch: 0,
      bearing: map.getBearing(),
      duration: opts.reducedMotion ? 0 : 280,
    });
  }
  return { terrainActive, pitchReset };
}

export type UnprojectableMap = {
  _camera?: { projectedCamera?: Parameters<typeof globePointerLonLat>[0] };
  unproject: (point: [number, number]) => { lng: number; lat: number } | null;
};

/**
 * Globe-disk-safe pointer-to-WGS84 unprojection.
 * Returns `null` for rays that miss the visible globe sphere so outer-space
 * hover/clicks never report clamped horizon coordinates.
 */
export function safeMapPointerLonLat(opts: {
  map: UnprojectableMap;
  projection: MapLibreProjectionType;
  point: { x: number; y: number };
}): [number, number] | null {
  const { map, projection, point } = opts;
  if (!Number.isFinite(point.x) || !Number.isFinite(point.y)) return null;
  const camera = map._camera?.projectedCamera;
  if (projection === "globe" && camera && (
    camera.projection === "vertical-perspective"
    || (camera.projection === "globe" && (camera.globeness ?? 0) > 0)
  )) {
    return globePointerLonLat(camera, point);
  }
  const raw = map.unproject([point.x, point.y]);
  if (!raw || !Number.isFinite(raw.lng) || !Number.isFinite(raw.lat)) return null;
  if (raw.lat < -90 || raw.lat > 90) return null;
  let lon = raw.lng;
  while (lon > 180) lon -= 360;
  while (lon < -180) lon += 360;
  return [lon, raw.lat];
}

export type MapLibrePadding =
  | number
  | { top: number; right: number; bottom: number; left: number };

export type SceneFocusCommand =
  | {
      kind: "flyTo";
      center: [number, number];
      zoom: number;
      bearing: number;
      duration: number;
    }
  | {
      kind: "fitBounds";
      bounds: [[number, number], [number, number]];
      padding: MapLibrePadding;
      maxZoom: number;
      bearing: number;
      duration: number;
    };

function extractPositions(geojson: unknown): [number, number][] {
  const out: [number, number][] = [];
  const walk = (node: unknown) => {
    if (!node || typeof node !== "object") return;
    const obj = node as Record<string, unknown>;
    if (obj.type === "Feature") {
      walk(obj.geometry);
      return;
    }
    if (obj.type === "FeatureCollection" && Array.isArray(obj.features)) {
      for (const f of obj.features) walk(f);
      return;
    }
    if (obj.type === "GeometryCollection" && Array.isArray(obj.geometries)) {
      for (const g of obj.geometries) walk(g);
      return;
    }
    if (obj.type === "Point" && Array.isArray(obj.coordinates)) {
      out.push([Number(obj.coordinates[0]), Number(obj.coordinates[1])]);
    } else if (obj.type === "LineString" && Array.isArray(obj.coordinates)) {
      for (const p of obj.coordinates) {
        if (Array.isArray(p)) out.push([Number(p[0]), Number(p[1])]);
      }
    } else if (obj.type === "Polygon" && Array.isArray(obj.coordinates)) {
      for (const ring of obj.coordinates) {
        if (Array.isArray(ring)) {
          for (const p of ring) {
            if (Array.isArray(p)) out.push([Number(p[0]), Number(p[1])]);
          }
        }
      }
    } else if (obj.type === "MultiPolygon" && Array.isArray(obj.coordinates)) {
      for (const poly of obj.coordinates) {
        if (Array.isArray(poly)) {
          for (const ring of poly) {
            if (Array.isArray(ring)) {
              for (const p of ring) {
                if (Array.isArray(p)) out.push([Number(p[0]), Number(p[1])]);
              }
            }
          }
        }
      }
    }
  };
  walk(geojson);
  return out;
}

const MAX_POLAR_LAT_OVERSHOOT_DEG = 90.5;
const MAX_VALID_LON_DEG = 360;

function clampLatitudeDeg(lat: number): number {
  return Math.max(-90, Math.min(90, lat));
}

function sanitizeFocusBbox(bbox: Bbox): Bbox | null {
  if (![bbox.west, bbox.east, bbox.south, bbox.north].every(Number.isFinite)) {
    return null;
  }
  if (
    Math.abs(bbox.south) > MAX_POLAR_LAT_OVERSHOOT_DEG ||
    Math.abs(bbox.north) > MAX_POLAR_LAT_OVERSHOOT_DEG ||
    Math.abs(bbox.west) > MAX_VALID_LON_DEG ||
    Math.abs(bbox.east) > MAX_VALID_LON_DEG
  ) {
    return null;
  }
  const south = clampLatitudeDeg(bbox.south);
  const north = clampLatitudeDeg(bbox.north);
  if (south >= north) return null;
  return { ...bbox, south, north };
}

/**
 * Computes the camera focus command for an AOI or scene footprint, preserving
 * EOStage's no-auto-north-reset (`bearing`), handling dateline wrap, and using
 * spherical-centroid `flyTo` whenever the AOI spans `> 90°`.
 */
export function computeSceneFocusCamera(opts: {
  bbox: Bbox;
  geojson?: unknown;
  currentBearing: number;
  width: number;
  maxZoom?: number;
  padding?: MapLibrePadding;
  reducedMotion?: boolean;
}): SceneFocusCommand | null {
  const { bbox, geojson, currentBearing, width, maxZoom = 13, padding = 40, reducedMotion = false } = opts;
  const fromResolver = resolveSceneFocusBbox({ footprint_bbox: bbox, footprint_geojson: geojson });
  const resolved =
    (fromResolver ? sanitizeFocusBbox(fromResolver) : null) ?? sanitizeFocusBbox(bbox);
  if (!resolved) {
    return null;
  }

  const span = computeBboxSpanDeg(resolved);
  const duration = reducedMotion ? 0 : 300;
  const bearing = Number.isFinite(currentBearing) ? currentBearing : 0;

  // Opposite edges of a full world coincide on the sphere. Treating them
  // as a narrow seam makes its centroid degenerate to the first corner.
  if (resolved.east - resolved.west === 360) {
    return {
      kind: "fitBounds",
      bounds: [[resolved.west, resolved.south], [resolved.east, resolved.north]],
      padding, maxZoom, bearing, duration,
    };
  }

  // Wide AOIs (>90° span) or antimeridian-crossing bboxes fly to their spherical centroid.
  if (span.lonSpan > SPHERICAL_FLYTO_SPAN_DEG || span.latSpan > SPHERICAL_FLYTO_SPAN_DEG || span.crossesAntimeridian) {
    const geomPts = (geojson ? extractPositions(geojson) : [])
      .filter(
        ([lon, lat]) =>
          Number.isFinite(lon) &&
          Number.isFinite(lat) &&
          Math.abs(lat) <= MAX_POLAR_LAT_OVERSHOOT_DEG &&
          Math.abs(lon) <= MAX_VALID_LON_DEG,
      )
      .map(([lon, lat]): [number, number] => [lon, clampLatitudeDeg(lat)]);
    const fallbackPts: [number, number][] = span.crossesAntimeridian
      ? [
          [resolved.west, resolved.south],
          [resolved.west, resolved.north],
          [resolved.east, resolved.south],
          [resolved.east, resolved.north],
        ]
      : [
          [resolved.west, resolved.south],
          [(resolved.west + resolved.east) / 2, resolved.south],
          [resolved.east, resolved.south],
          [resolved.east, resolved.north],
          [(resolved.west + resolved.east) / 2, resolved.north],
          [resolved.west, resolved.north],
        ];
    const rawCenter = computeSphericalCentroid(geomPts.length > 0 ? geomPts : fallbackPts) ?? [0, 0];
    const center: [number, number] = [rawCenter[0], clampLatitudeDeg(rawCenter[1])];
    const dominantSpan = Math.max(span.lonSpan, span.latSpan * 1.4, 1);
    const effectiveWidth = Math.max(256, width || 640);
    const zoom = Math.max(0.5, Math.min(maxZoom, Math.log2((360 * effectiveWidth) / (256 * dominantSpan)) - 0.8));
    return {
      kind: "flyTo",
      center,
      zoom,
      bearing,
      duration,
    };
  }

  if (resolved.west >= resolved.east) return null;
  return {
    kind: "fitBounds",
    bounds: [
      [resolved.west, resolved.south],
      [resolved.east, resolved.north],
    ],
    padding,
    maxZoom,
    bearing,
    duration,
  };
}
