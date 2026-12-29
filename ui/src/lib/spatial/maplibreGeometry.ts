import type { FeatureCollection, Geometry, Position } from "geojson";
import type { Bbox } from "../bridge.ts";
import { unwrapDatelineGeometry } from "./globeLayers.ts";

/** Default maximum great-circle segment span (degrees) before geodesic densification. */
export const DEFAULT_GEODESIC_MAX_SEGMENT_DEG = 5;

const EARTH_MEAN_RADIUS_KM = 6371.0088;
const DEG_TO_RAD = Math.PI / 180;
const RAD_TO_DEG = 180 / Math.PI;
const EPS = 1e-12;

type Vec3 = [number, number, number];

function lonLatToVec3(lonDeg: number, latDeg: number): Vec3 {
  const lon = lonDeg * DEG_TO_RAD;
  const lat = latDeg * DEG_TO_RAD;
  const cosLat = Math.cos(lat);
  return [cosLat * Math.cos(lon), cosLat * Math.sin(lon), Math.sin(lat)];
}

function vec3ToLonLat(v: Vec3): [number, number] {
  const horiz = Math.hypot(v[0], v[1]);
  const lon = Math.atan2(v[1], v[0]) * RAD_TO_DEG;
  const lat = Math.atan2(v[2], horiz) * RAD_TO_DEG;
  return [lon, lat];
}

function dot(a: Vec3, b: Vec3): number {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}

function normalize(v: Vec3): Vec3 {
  const len = Math.hypot(v[0], v[1], v[2]);
  if (len <= EPS) return [1, 0, 0];
  return [v[0] / len, v[1] / len, v[2] / len];
}

/** Great-circle angular separation (degrees) between two WGS84 points. */
export function greatCircleAngleDeg(
  a: readonly [number, number],
  b: readonly [number, number],
): number {
  const va = lonLatToVec3(a[0], a[1]);
  const vb = lonLatToVec3(b[0], b[1]);
  const d = Math.max(-1, Math.min(1, dot(va, vb)));
  return Math.acos(d) * RAD_TO_DEG;
}

/**
 * Subdivides a single edge `(a -> b)` along the unit-sphere great circle so no
 * segment exceeds `maxSegmentDeg` degrees. Preserves exact endpoints.
 * Handles meridians, polar crossings, and antimeridian edges smoothly.
 */
export function densifyGeodesicSegment(
  a: Position,
  b: Position,
  maxSegmentDeg = DEFAULT_GEODESIC_MAX_SEGMENT_DEG,
): Position[] {
  const stepDeg = Number.isFinite(maxSegmentDeg) && maxSegmentDeg > 0
    ? maxSegmentDeg
    : DEFAULT_GEODESIC_MAX_SEGMENT_DEG;
  const a2: [number, number] = [Number(a[0]), Number(a[1])];
  const b2: [number, number] = [Number(b[0]), Number(b[1])];
  const angleDeg = greatCircleAngleDeg(a2, b2);
  if (angleDeg <= stepDeg + EPS) return [a, b];

  const segments = Math.max(2, Math.ceil(angleDeg / stepDeg));
  const va = lonLatToVec3(a2[0], a2[1]);
  const vb = lonLatToVec3(b2[0], b2[1]);
  const omega = Math.acos(Math.max(-1, Math.min(1, dot(va, vb))));
  const sinOmega = Math.sin(omega);
  const hasZ = a.length > 2 && b.length > 2 && Number.isFinite(Number(a[2])) && Number.isFinite(Number(b[2]));

  // For nearly identical or antipodal points, fall back to safe linear interpolation.
  const out: Position[] = [a];
  for (let i = 1; i < segments; i += 1) {
    const t = i / segments;
    let lon: number;
    let lat: number;
    if (sinOmega < 1e-9) {
      let dLon = b2[0] - a2[0];
      if (dLon > 180) dLon -= 360;
      if (dLon < -180) dLon += 360;
      lon = a2[0] + dLon * t;
      if (lon > 180) lon -= 360;
      if (lon < -180) lon += 360;
      lat = a2[1] + (b2[1] - a2[1]) * t;
    } else {
      const wa = Math.sin((1 - t) * omega) / sinOmega;
      const wb = Math.sin(t * omega) / sinOmega;
      const v: Vec3 = [
        wa * va[0] + wb * vb[0],
        wa * va[1] + wb * vb[1],
        wa * va[2] + wb * vb[2],
      ];
      [lon, lat] = vec3ToLonLat(normalize(v));
    }
    if (hasZ) {
      const z = Number(a[2]) + (Number(b[2]) - Number(a[2])) * t;
      out.push([lon, lat, z]);
    } else {
      out.push([lon, lat]);
    }
  }
  out.push(b);
  return out;
}

function densifyRing(ring: Position[], maxSegmentDeg: number): Position[] {
  if (ring.length < 2) return ring;
  const result: Position[] = [];
  for (let i = 0; i < ring.length - 1; i += 1) {
    const seg = densifyGeodesicSegment(ring[i]!, ring[i + 1]!, maxSegmentDeg);
    for (let j = 0; j < seg.length - 1; j += 1) {
      result.push(seg[j]!);
    }
  }
  result.push(ring[ring.length - 1]!);
  return result;
}

/**
 * Applies geodesic densification for long edges (`> maxSegmentDeg`, default 5°)
 * followed by RFC 7946 `±180°` antimeridian splitting so polar and Pacific
 * footprints never tear across the MapLibre globe or mercator viewport.
 */
export function prepareGlobeGeometry(
  geometry: Geometry,
  maxSegmentDeg = DEFAULT_GEODESIC_MAX_SEGMENT_DEG,
): Geometry {
  let densified: Geometry;
  switch (geometry.type) {
    case "Polygon":
      densified = {
        type: "Polygon",
        coordinates: geometry.coordinates.map((ring) => densifyRing(ring, maxSegmentDeg)),
      };
      break;
    case "MultiPolygon":
      densified = {
        type: "MultiPolygon",
        coordinates: geometry.coordinates.map((poly) =>
          poly.map((ring) => densifyRing(ring, maxSegmentDeg)),
        ),
      };
      break;
    case "LineString":
      densified = {
        type: "LineString",
        coordinates: densifyRing(geometry.coordinates, maxSegmentDeg),
      };
      break;
    case "MultiLineString":
      densified = {
        type: "MultiLineString",
        coordinates: geometry.coordinates.map((line) => densifyRing(line, maxSegmentDeg)),
      };
      break;
    case "GeometryCollection":
      return {
        type: "GeometryCollection",
        geometries: geometry.geometries.map((child) => prepareGlobeGeometry(child, maxSegmentDeg)),
      };
    default:
      return geometry;
  }
  return unwrapDatelineGeometry(densified);
}

/**
 * Returns `true` when `ring` is a closed 4-corner axis-aligned WGS84 rectangle
 * (`[west,south], [east,south], [east,north], [west,north], [west,south]` in any
 * winding order starting from any corner).
 */
export function isAxisAlignedRectRing(ring: readonly Position[]): boolean {
  if (ring.length !== 5) return false;
  const first = ring[0]!;
  const last = ring[4]!;
  if (Math.abs(Number(first[0]) - Number(last[0])) > EPS || Math.abs(Number(first[1]) - Number(last[1])) > EPS) {
    return false;
  }
  const lons = new Set<string>();
  const lats = new Set<string>();
  for (let i = 0; i < 4; i += 1) {
    const lon = Number(ring[i]![0]);
    const lat = Number(ring[i]![1]);
    if (!Number.isFinite(lon) || !Number.isFinite(lat)) return false;
    lons.add(lon.toFixed(9));
    lats.add(lat.toFixed(9));
  }
  if (lons.size !== 2 || lats.size !== 2) return false;
  // Consecutive edges must be horizontal or vertical (no diagonal crossings).
  for (let i = 0; i < 4; i += 1) {
    const a = ring[i]!;
    const b = ring[i + 1]!;
    const sameLon = Math.abs(Number(a[0]) - Number(b[0])) <= EPS;
    const sameLat = Math.abs(Number(a[1]) - Number(b[1])) <= EPS;
    if (sameLon === sameLat) return false;
  }
  return true;
}

function densifyParallelEdge(
  a: Position,
  b: Position,
  maxSegmentDeg: number,
): Position[] {
  const stepDeg = Number.isFinite(maxSegmentDeg) && maxSegmentDeg > 0
    ? maxSegmentDeg
    : DEFAULT_GEODESIC_MAX_SEGMENT_DEG;
  let dLon = Number(b[0]) - Number(a[0]);
  if (dLon > 180) dLon -= 360;
  if (dLon < -180) dLon += 360;
  const dLat = Number(b[1]) - Number(a[1]);
  const span = Math.max(Math.abs(dLon), Math.abs(dLat));
  if (span <= stepDeg + EPS) return [a, b];
  const segments = Math.max(2, Math.ceil(span / stepDeg));
  const out: Position[] = [a];
  for (let i = 1; i < segments; i += 1) {
    const t = i / segments;
    let lon = Number(a[0]) + dLon * t;
    if (lon > 180) lon -= 360;
    if (lon < -180) lon += 360;
    out.push([lon, Number(a[1]) + dLat * t]);
  }
  out.push(b);
  return out;
}

/**
 * Densifies a closed geographic rectangle ring along constant-latitude parallels
 * (east-west edges) and constant-longitude meridians (north-south edges) so
 * rectangles stay true latitude/longitude boxes on MapLibre 3D globe projection
 * instead of bowing along great circles.
 */
export function densifyParallelRectRing(
  west: number,
  south: number,
  east: number,
  north: number,
  maxSegmentDeg = DEFAULT_GEODESIC_MAX_SEGMENT_DEG,
): Position[] {
  const corners: Position[] = [
    [west, south],
    [east, south],
    [east, north],
    [west, north],
    [west, south],
  ];
  const result: Position[] = [];
  for (let i = 0; i < corners.length - 1; i += 1) {
    const seg = densifyParallelEdge(corners[i]!, corners[i + 1]!, maxSegmentDeg);
    for (let j = 0; j < seg.length - 1; j += 1) {
      result.push(seg[j]!);
    }
  }
  result.push(corners[corners.length - 1]!);
  return result;
}

function densifyParallelRing(ring: readonly Position[], maxSegmentDeg: number): Position[] {
  const result: Position[] = [];
  for (let i = 0; i < ring.length - 1; i += 1) {
    const seg = densifyParallelEdge(ring[i]!, ring[i + 1]!, maxSegmentDeg);
    for (let j = 0; j < seg.length - 1; j += 1) {
      result.push(seg[j]!);
    }
  }
  result.push(ring[ring.length - 1]!);
  return result;
}

/**
 * Prepares an AOI geometry for the active MapLibre projection:
 * - `"mercator"`: preserves exact straight lat/lon edges (zero great-circle bowing).
 * - `"globe"`: densifies axis-aligned rectangles along constant-latitude parallels
 *   and constant-longitude meridians, and uses geodesic densification for arbitrary
 *   polygons/lines.
 */
export function prepareAoiGeometryForProjection(
  geometry: Geometry,
  projection: "mercator" | "globe",
  maxSegmentDeg = DEFAULT_GEODESIC_MAX_SEGMENT_DEG,
): Geometry {
  if (projection !== "globe") {
    return unwrapDatelineGeometry(geometry);
  }
  if (geometry.type === "Polygon") {
    const rings = geometry.coordinates.map((ring) =>
      isAxisAlignedRectRing(ring)
        ? densifyParallelRing(ring, maxSegmentDeg)
        : densifyRing(ring, maxSegmentDeg),
    );
    return unwrapDatelineGeometry({ type: "Polygon", coordinates: rings });
  }
  if (geometry.type === "MultiPolygon") {
    const polys = geometry.coordinates.map((poly) =>
      poly.map((ring) =>
        isAxisAlignedRectRing(ring)
          ? densifyParallelRing(ring, maxSegmentDeg)
          : densifyRing(ring, maxSegmentDeg),
      ),
    );
    return unwrapDatelineGeometry({ type: "MultiPolygon", coordinates: polys });
  }
  return prepareGlobeGeometry(geometry, maxSegmentDeg);
}

/**
 * Applies `prepareAoiGeometryForProjection` to every feature in an AOI `FeatureCollection`.
 */
export function prepareAoiCollectionForProjection(
  collection: FeatureCollection,
  projection: "mercator" | "globe",
  maxSegmentDeg = DEFAULT_GEODESIC_MAX_SEGMENT_DEG,
): FeatureCollection {
  if (projection !== "globe" || !collection.features?.length) {
    return collection;
  }
  return {
    ...collection,
    features: collection.features.map((feature) =>
      feature.geometry
        ? {
            ...feature,
            geometry: prepareAoiGeometryForProjection(feature.geometry, projection, maxSegmentDeg),
          }
        : feature,
    ),
  };
}

/** Computes the normalized spherical centroid `[lon, lat]` of a list of WGS84 positions. */
export function computeSphericalCentroid(positions: readonly (readonly [number, number])[]): [number, number] | null {
  let sx = 0;
  let sy = 0;
  let sz = 0;
  let count = 0;
  for (const pos of positions) {
    const lon = Number(pos[0]);
    const lat = Number(pos[1]);
    if (!Number.isFinite(lon) || !Number.isFinite(lat)) continue;
    const v = lonLatToVec3(lon, lat);
    sx += v[0];
    sy += v[1];
    sz += v[2];
    count += 1;
  }
  if (count === 0) return null;
  const len = Math.hypot(sx, sy, sz);
  if (len <= 1e-9) {
    // Symmetric antipodal ring: fall back to arithmetic mean latitude and first longitude.
    const first = positions[0]!;
    return [Number(first[0]), Number(first[1])];
  }
  return vec3ToLonLat([sx / len, sy / len, sz / len]);
}

/** Returns shortest-arc longitude span and latitude span in degrees for a bbox. */
export function computeBboxSpanDeg(bbox: Bbox): { lonSpan: number; latSpan: number; crossesAntimeridian: boolean } {
  const latSpan = Math.abs(bbox.north - bbox.south);
  const rawLonSpan = bbox.east - bbox.west;
  if (rawLonSpan > 180) {
    return { lonSpan: Math.max(0, 360 - rawLonSpan), latSpan, crossesAntimeridian: true };
  }
  return { lonSpan: Math.max(0, rawLonSpan), latSpan, crossesAntimeridian: false };
}

/**
 * Computes the geodesic area (km²) of a single closed WGS84 ring using the
 * Chamberlain-Duquette spherical excess approximation on the mean Earth sphere.
 */
export function computeRingGeodesicAreaSqKm(ring: readonly (readonly [number, number])[]): number {
  if (ring.length < 3) return 0;
  const first = ring[0]!;
  const last = ring[ring.length - 1]!;
  const closed = Math.abs(first[0] - last[0]) < EPS && Math.abs(first[1] - last[1]) < EPS
    ? ring
    : [...ring, first];
  const n = closed.length - 1;
  if (n < 3) return 0;

  let total = 0;
  for (let i = 0; i < n; i += 1) {
    const p1 = closed[i]!;
    const p2 = closed[(i + 1) % n]!;
    const lon1 = Number(p1[0]) * DEG_TO_RAD;
    const lat1 = Math.max(-90, Math.min(90, Number(p1[1]))) * DEG_TO_RAD;
    const lon2 = Number(p2[0]) * DEG_TO_RAD;
    const lat2 = Math.max(-90, Math.min(90, Number(p2[1]))) * DEG_TO_RAD;
    let dLon = lon2 - lon1;
    if (dLon > Math.PI) dLon -= 2 * Math.PI;
    if (dLon < -Math.PI) dLon += 2 * Math.PI;
    total += dLon * (2 + Math.sin(lat1) + Math.sin(lat2));
  }
  return Math.abs(total * EARTH_MEAN_RADIUS_KM * EARTH_MEAN_RADIUS_KM / 2);
}

/** Computes total geodesic area (km²) of a Polygon, MultiPolygon, or open/closed ring. */
export function computeGeodesicAreaSqKm(
  target: Geometry | readonly (readonly [number, number])[] | Bbox | null | undefined,
): number {
  if (!target) return 0;
  if (Array.isArray(target)) {
    return computeRingGeodesicAreaSqKm(target as readonly (readonly [number, number])[]);
  }
  if ("west" in target && "east" in target && "south" in target && "north" in target) {
    const b = target as Bbox;
    if (![b.west, b.east, b.south, b.north].every(Number.isFinite)) return 0;
    return computeRingGeodesicAreaSqKm([
      [b.west, b.south],
      [b.east, b.south],
      [b.east, b.north],
      [b.west, b.north],
      [b.west, b.south],
    ]);
  }
  const geom = target as Geometry;
  if (geom.type === "Polygon") {
    const outer = geom.coordinates[0] ? computeRingGeodesicAreaSqKm(geom.coordinates[0] as [number, number][]) : 0;
    const holes = geom.coordinates.slice(1).reduce(
      (sum, hole) => sum + computeRingGeodesicAreaSqKm(hole as [number, number][]),
      0,
    );
    return Math.max(0, outer - holes);
  }
  if (geom.type === "MultiPolygon") {
    return geom.coordinates.reduce((sum, poly) => {
      const outer = poly[0] ? computeRingGeodesicAreaSqKm(poly[0] as [number, number][]) : 0;
      const holes = poly.slice(1).reduce(
        (hSum, hole) => hSum + computeRingGeodesicAreaSqKm(hole as [number, number][]),
        0,
      );
      return sum + Math.max(0, outer - holes);
    }, 0);
  }
  return 0;
}

/** Formats a geodesic area readout cleanly for compact UI badges. */
export function formatGeodesicArea(areaSqKm: number): string {
  if (!Number.isFinite(areaSqKm) || areaSqKm <= 0) return "0 km²";
  if (areaSqKm < 0.01) return `${Math.round(areaSqKm * 1_000_000).toLocaleString("en-US")} m²`;
  if (areaSqKm < 10) return `${areaSqKm.toFixed(2)} km²`;
  if (areaSqKm < 1000) return `${areaSqKm.toFixed(1)} km²`;
  return `${Math.round(areaSqKm).toLocaleString("en-US")} km²`;
}
