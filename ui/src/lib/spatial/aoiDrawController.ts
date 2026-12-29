import type { Feature, FeatureCollection, Geometry } from "geojson";
import type { GeoJSONSource, Map as MapLibreMap } from "maplibre-gl";
import type { Bbox, Json } from "../bridge.ts";
import {
  canonicalLeafletLongitude,
  canonicalizeLeafletPolygonRing,
  canonicalizeLeafletRectangle,
} from "../antimeridian.ts";
import type { MapLibreProjectionType } from "./globeProtocol.ts";
import { unwrapDatelineGeometry } from "./globeLayers.ts";
import {
  computeGeodesicAreaSqKm,
  prepareGlobeGeometry,
} from "./maplibreGeometry.ts";
import {
  computeSceneFocusCamera,
  safeMapPointerLonLat,
  snapMercatorNorthIfSkewed,
} from "./maplibreGuardrails.ts";
import { MAP_DRAG_PAN_OPTIONS } from "./maplibreRuntime.ts";

export const AOI_SOURCE_ID = "aoi";
export const AOI_FILL_LAYER_ID = "aoi-fill";
export const AOI_LINE_CASING_LAYER_ID = "aoi-line-casing";
export const AOI_LINE_LAYER_ID = "aoi-line";
export const AOI_VERTICES_LAYER_ID = "aoi-vertices";
export const AOI_MIDPOINTS_LAYER_ID = "aoi-midpoints";

export type AoiInteractionMode = "idle" | "draw_rect" | "draw_poly" | "edit_vertex";

export type AoiDragTarget =
  | { kind: "vertex"; index: number }
  | { kind: "midpoint"; insertAfterIndex: number };

export interface AoiCommitCallbacks {
  onRectDraw?: (bbox: Bbox) => void;
  onPolygonDraw?: (ring: [number, number][]) => void;
  onPointDraw?: (lat: number, lng: number) => void;
  onAreaChange?: (areaSqKm: number) => void;
  onModeChange?: (mode: AoiInteractionMode) => void;
  onCancel?: () => void;
}

export interface AoiStateSnapshot {
  mode: AoiInteractionMode;
  rectStart: [number, number] | null;
  rectCurrent: [number, number] | null;
  polyVertices: [number, number][];
  hover: [number, number] | null;
  activePolygon: [number, number][] | null;
  activeBbox: Bbox | null;
  point: [number, number] | null;
  dragTarget: AoiDragTarget | null;
  areaSqKm: number;
}

function sameCoord(a: readonly [number, number], b: readonly [number, number]): boolean {
  return Math.abs(a[0] - b[0]) < 1e-12 && Math.abs(a[1] - b[1]) < 1e-12;
}

function segmentsProperlyIntersectOrOverlap(
  a1: readonly [number, number],
  a2: readonly [number, number],
  b1: readonly [number, number],
  b2: readonly [number, number],
): boolean {
  const eps = 1e-10;
  const cross = (o: readonly [number, number], p: readonly [number, number], q: readonly [number, number]) =>
    (p[0] - o[0]) * (q[1] - o[1]) - (p[1] - o[1]) * (q[0] - o[0]);
  const d1 = cross(a1, a2, b1);
  const d2 = cross(a1, a2, b2);
  const d3 = cross(b1, b2, a1);
  const d4 = cross(b1, b2, a2);
  if (((d1 > eps && d2 < -eps) || (d1 < -eps && d2 > eps))
    && ((d3 > eps && d4 < -eps) || (d3 < -eps && d4 > eps))) {
    return true;
  }
  const onSegment = (o: readonly [number, number], p: readonly [number, number], q: readonly [number, number]) =>
    q[0] >= Math.min(o[0], p[0]) - eps
    && q[0] <= Math.max(o[0], p[0]) + eps
    && q[1] >= Math.min(o[1], p[1]) - eps
    && q[1] <= Math.max(o[1], p[1]) + eps;
  if (Math.abs(d1) <= eps && onSegment(a1, a2, b1)) return true;
  if (Math.abs(d2) <= eps && onSegment(a1, a2, b2)) return true;
  if (Math.abs(d3) <= eps && onSegment(b1, b2, a1)) return true;
  if (Math.abs(d4) <= eps && onSegment(b1, b2, a2)) return true;
  return false;
}

/**
 * Detects self-intersections and collinear overlaps in a closed polygon ring.
 * Unwraps longitude across the antimeridian before checking so Pacific rings
 * spanning +-180 deg are tested in their true local plane.
 */
export function hasSelfIntersection(closedRing: readonly (readonly [number, number])[]): boolean {
  const open = openRingFromClosed(closedRing);
  if (open.length < 3) return true;
  const unwrapped: [number, number][] = [[open[0]![0], open[0]![1]]];
  for (let i = 1; i < open.length; i += 1) {
    const prev = unwrapped[i - 1]!;
    let lon = open[i]![0];
    while (lon - prev[0] > 180) lon -= 360;
    while (lon - prev[0] < -180) lon += 360;
    unwrapped.push([lon, open[i]![1]]);
  }
  const n = unwrapped.length;
  for (let i = 0; i < n; i += 1) {
    const a1 = unwrapped[i]!;
    const a2 = unwrapped[(i + 1) % n]!;
    for (let j = i + 1; j < n; j += 1) {
      const adjacent = j === i + 1 || (i === 0 && j === n - 1);
      const b1 = unwrapped[j]!;
      const b2 = unwrapped[(j + 1) % n]!;
      if (adjacent) {
        // Adjacent edges still must not fold back directly over each other.
        const v1x = a2[0] - a1[0];
        const v1y = a2[1] - a1[1];
        const v2x = b2[0] - b1[0];
        const v2y = b2[1] - b1[1];
        const cross = Math.abs(v1x * v2y - v1y * v2x);
        const dot = v1x * v2x + v1y * v2y;
        if (cross < 1e-10 && dot < -1e-10) return true;
        continue;
      }
      if (segmentsProperlyIntersectOrOverlap(a1, a2, b1, b2)) return true;
    }
  }
  return false;
}

function isValidSimplePolygonRing(ring: readonly (readonly [number, number])[]): boolean {
  if (ring.length < 4) return false;
  if (hasSelfIntersection(ring)) return false;
  return computeGeodesicAreaSqKm(ring) > 0;
}

function bboxToClosedRing(bbox: Bbox): [number, number][] {
  return [
    [bbox.west, bbox.south],
    [bbox.east, bbox.south],
    [bbox.east, bbox.north],
    [bbox.west, bbox.north],
    [bbox.west, bbox.south],
  ];
}

function ringToBbox(ring: readonly (readonly [number, number])[]): Bbox | null {
  if (ring.length < 3) return null;
  let west = Infinity;
  let east = -Infinity;
  let south = Infinity;
  let north = -Infinity;
  for (const [lon, lat] of ring) {
    if (!Number.isFinite(lon) || !Number.isFinite(lat)) return null;
    west = Math.min(west, lon);
    east = Math.max(east, lon);
    south = Math.min(south, lat);
    north = Math.max(north, lat);
  }
  if (!(west < east && south < north)) return null;
  return { west, south, east, north, crs: "EPSG:4326" };
}

function openRingFromClosed(ring: readonly (readonly [number, number])[]): [number, number][] {
  const copy = ring.map(([lon, lat]) => [lon, lat] as [number, number]);
  if (copy.length >= 2 && sameCoord(copy[0]!, copy[copy.length - 1]!)) {
    copy.pop();
  }
  return copy;
}

function midpoint(a: readonly [number, number], b: readonly [number, number]): [number, number] {
  let dLon = b[0] - a[0];
  if (dLon > 180) dLon -= 360;
  if (dLon < -180) dLon += 360;
  let lon = a[0] + dLon * 0.5;
  if (lon > 180) lon -= 360;
  if (lon < -180) lon += 360;
  return [lon, (a[1] + b[1]) * 0.5];
}

function extractExteriorRing(geometry: Json | null | undefined): [number, number][] | null {
  if (!geometry || typeof geometry !== "object") return null;
  const obj = geometry as Record<string, unknown>;
  if (obj.type === "Feature") return extractExteriorRing(obj.geometry as Json | null);
  if (obj.type === "FeatureCollection" && Array.isArray(obj.features)) {
    return extractExteriorRing(obj.features[0] as Json | null);
  }
  if (
    obj.type === "Polygon"
    && Array.isArray(obj.coordinates)
    && obj.coordinates.length === 1
    && Array.isArray(obj.coordinates[0])
  ) {
    const pts = (obj.coordinates[0] as unknown[])
      .filter((p): p is [number, number] => Array.isArray(p) && p.length >= 2)
      .map((p) => [Number(p[0]), Number(p[1])] as [number, number]);
    return canonicalizeLeafletPolygonRing(pts);
  }
  return null;
}

/**
 * Pure, zero-dependency AOI drawing and vertex drag-editing state machine.
 * Supports `idle | draw_rect | draw_poly | edit_vertex`, midpoint insertion,
 * vertex deletion, bidirectional sync with bbox/geometry inputs, and live
 * geodesic area computation.
 */
/**
 * Builds a closed Polygon ring following constant-latitude parallels and
 * meridians so geographic rectangles stay straight-edged on a 3D globe instead
 * of bowing along great-circle arcs.
 */
export function densifyGeographicRectRing(
  west: number,
  south: number,
  east: number,
  north: number,
  maxStepDeg = 2,
): [number, number][] {
  const step = Math.max(0.5, maxStepDeg);
  const interpolateEdge = (
    startLon: number,
    startLat: number,
    endLon: number,
    endLat: number,
  ): [number, number][] => {
    let lonDelta = endLon - startLon;
    if (lonDelta > 180) lonDelta -= 360;
    if (lonDelta < -180) lonDelta += 360;
    const latDelta = endLat - startLat;
    const segments = Math.max(1, Math.ceil(Math.max(Math.abs(lonDelta), Math.abs(latDelta)) / step));
    const pts: [number, number][] = [];
    for (let i = 0; i < segments; i += 1) {
      const t = i / segments;
      let lon = startLon + lonDelta * t;
      if (lon > 180) lon -= 360;
      if (lon < -180) lon += 360;
      pts.push([lon, startLat + latDelta * t]);
    }
    return pts;
  };
  const ring: [number, number][] = [
    ...interpolateEdge(west, south, east, south),
    ...interpolateEdge(east, south, east, north),
    ...interpolateEdge(east, north, west, north),
    ...interpolateEdge(west, north, west, south),
  ];
  ring.push([west, south]);
  return ring;
}

function extractAxisAlignedRectBounds(
  ring: readonly [number, number][],
): { west: number; south: number; east: number; north: number } | null {
  if (ring.length !== 5) return null;
  const first = ring[0]!;
  const last = ring[4]!;
  if (Math.abs(first[0] - last[0]) > 1e-9 || Math.abs(first[1] - last[1]) > 1e-9) return null;
  const lons = [ring[0]![0], ring[1]![0], ring[2]![0], ring[3]![0]];
  const lats = [ring[0]![1], ring[1]![1], ring[2]![1], ring[3]![1]];
  if (![...lons, ...lats].every(Number.isFinite)) return null;
  const uniqueLons: number[] = [];
  for (const lon of lons) {
    if (!uniqueLons.some((v) => Math.abs(v - lon) <= 1e-9)) uniqueLons.push(lon);
  }
  const uniqueLats: number[] = [];
  for (const lat of lats) {
    if (!uniqueLats.some((v) => Math.abs(v - lat) <= 1e-9)) uniqueLats.push(lat);
  }
  if (uniqueLons.length !== 2 || uniqueLats.length !== 2) return null;
  const a = uniqueLons[0]!;
  const b = uniqueLons[1]!;
  const eastArc = ((b - a) % 360 + 360) % 360;
  const [west, east] = eastArc > 0 && eastArc <= 180 ? [a, b] : [b, a];
  const south = Math.min(uniqueLats[0]!, uniqueLats[1]!);
  const north = Math.max(uniqueLats[0]!, uniqueLats[1]!);
  if (west === east || south >= north) return null;
  return { west, south, east, north };
}

export function prepareAoiGeometryForProjection(
  geometry: Geometry,
  projection: MapLibreProjectionType,
): Geometry {
  if (projection !== "globe") {
    return unwrapDatelineGeometry(geometry);
  }
  if (geometry.type === "Polygon" && geometry.coordinates.length === 1) {
    const outer = geometry.coordinates[0] as [number, number][];
    const bounds = extractAxisAlignedRectBounds(outer);
    if (bounds) {
      return unwrapDatelineGeometry({
        type: "Polygon",
        coordinates: [densifyGeographicRectRing(bounds.west, bounds.south, bounds.east, bounds.north)],
      });
    }
  }
  if (geometry.type === "MultiPolygon" && geometry.coordinates.length > 0) {
    const subBoundsList: Array<{ west: number; south: number; east: number; north: number }> = [];
    let allAxisAlignedRects = true;
    for (const poly of geometry.coordinates) {
      if (poly.length !== 1) {
        allAxisAlignedRects = false;
        break;
      }
      const subBounds = extractAxisAlignedRectBounds(poly[0] as [number, number][]);
      if (!subBounds) {
        allAxisAlignedRects = false;
        break;
      }
      subBoundsList.push(subBounds);
    }
    if (allAxisAlignedRects) {
      const touchesDateline = subBoundsList.every(
        (b) => Math.abs(Math.abs(b.west) - 180) <= 1e-6 || Math.abs(Math.abs(b.east) - 180) <= 1e-6,
      );
      const sharedLat = subBoundsList.every(
        (b) =>
          Math.abs(b.south - subBoundsList[0]!.south) <= 1e-6 &&
          Math.abs(b.north - subBoundsList[0]!.north) <= 1e-6,
      );
      if (touchesDateline && sharedLat) {
        // Reconstruct the unified antimeridian-crossing rectangle when split
        // cleanly by unwrapDatelineGeometry into eastern [w, 180] and western [-180, e]
        // halves so committed globe AOIs match draw_rect preview point-for-point.
        if (subBoundsList.length === 2) {
          const easternHalf = subBoundsList.find((b) => Math.abs(b.east - 180) <= 1e-6);
          const westernHalf = subBoundsList.find((b) => Math.abs(b.west + 180) <= 1e-6);
          if (easternHalf && westernHalf) {
            return unwrapDatelineGeometry({
              type: "Polygon",
              coordinates: [
                densifyGeographicRectRing(
                  easternHalf.west,
                  easternHalf.south,
                  westernHalf.east,
                  easternHalf.north,
                ),
              ],
            });
          }
        }
        return {
          type: "MultiPolygon",
          coordinates: subBoundsList.map((b) => [
            densifyGeographicRectRing(b.west, b.south, b.east, b.north),
          ]),
        };
      }
    }
  }
  return prepareGlobeGeometry(geometry);
}

export class AoiDrawStateMachine {
  private mode: AoiInteractionMode = "idle";
  private rectStart: [number, number] | null = null;
  private rectCurrent: [number, number] | null = null;
  private polyVertices: [number, number][] = [];
  private hover: [number, number] | null = null;
  private activePolygon: [number, number][] | null = null;
  private activeBbox: Bbox | null = null;
  private point: [number, number] | null = null;
  private dragTarget: AoiDragTarget | null = null;
  private preDragPolygon: [number, number][] | null = null;
  private preDragBbox: Bbox | null = null;

  getMode(): AoiInteractionMode {
    return this.mode;
  }

  setMode(mode: AoiInteractionMode): void {
    if (this.mode === mode) return;
    this.mode = mode;
    this.cancelTransient();
  }

  isDragging(): boolean {
    return this.dragTarget !== null || (this.mode === "draw_rect" && this.rectStart !== null);
  }

  hasActiveTransient(): boolean {
    return this.rectStart !== null || this.polyVertices.length > 0 || this.dragTarget !== null;
  }

  cancelTransient(): void {
    if (this.dragTarget !== null && this.preDragPolygon) {
      this.activePolygon = this.preDragPolygon.map((p) => [...p] as [number, number]);
      this.activeBbox = this.preDragBbox ? { ...this.preDragBbox } : ringToBbox(this.activePolygon);
    }
    this.preDragPolygon = null;
    this.preDragBbox = null;
    this.rectStart = null;
    this.rectCurrent = null;
    this.polyVertices = [];
    this.hover = null;
    this.dragTarget = null;
  }

  clear(): void {
    this.cancelTransient();
    this.activePolygon = null;
    this.activeBbox = null;
    this.point = null;
  }

  syncFromExternalBbox(bbox: Bbox | null | undefined): void {
    if (!bbox || !Number.isFinite(bbox.west) || !Number.isFinite(bbox.east)
      || !Number.isFinite(bbox.south) || !Number.isFinite(bbox.north)
      || bbox.west >= bbox.east || bbox.south >= bbox.north) {
      this.activeBbox = null;
      this.activePolygon = null;
      return;
    }
    this.activeBbox = { ...bbox, crs: bbox.crs ?? "EPSG:4326" };
    this.activePolygon = bboxToClosedRing(this.activeBbox);
  }

  syncFromExternalGeometry(geometry: Json | null | undefined): boolean {
    const ring = extractExteriorRing(geometry);
    if (!ring) {
      this.activePolygon = null;
      this.activeBbox = null;
      return false;
    }
    this.activePolygon = ring;
    this.activeBbox = ringToBbox(ring);
    return true;
  }

  pointerDown(
    coord: [number, number],
    hitTarget?: AoiDragTarget | null,
  ): boolean {
    const lon = canonicalLeafletLongitude(coord[0]);
    if (lon === null || !Number.isFinite(coord[1]) || coord[1] < -90 || coord[1] > 90) {
      return false;
    }
    const point: [number, number] = [lon, coord[1]];

    if (this.mode === "draw_rect") {
      this.rectStart = point;
      this.rectCurrent = point;
      return true;
    }

    if (this.mode === "edit_vertex" && this.activePolygon && hitTarget) {
      const open = openRingFromClosed(this.activePolygon);
      if (hitTarget.kind === "vertex") {
        if (hitTarget.index >= 0 && hitTarget.index < open.length) {
          this.preDragPolygon = this.activePolygon.map((p) => [...p] as [number, number]);
          this.preDragBbox = this.activeBbox ? { ...this.activeBbox } : null;
          this.dragTarget = hitTarget;
          return true;
        }
        return false;
      }
      if (hitTarget.kind === "midpoint") {
        const idx = hitTarget.insertAfterIndex;
        if (idx >= 0 && idx < open.length) {
          this.preDragPolygon = this.activePolygon.map((p) => [...p] as [number, number]);
          this.preDragBbox = this.activeBbox ? { ...this.activeBbox } : null;
          open.splice(idx + 1, 0, point);
          this.activePolygon = [...open, [...open[0]!] as [number, number]];
          this.activeBbox = ringToBbox(this.activePolygon);
          this.dragTarget = { kind: "vertex", index: idx + 1 };
          return true;
        }
      }
    }
    return false;
  }

  pointerMove(coord: [number, number] | null): boolean {
    if (!coord) {
      this.hover = null;
      return false;
    }
    const lon = canonicalLeafletLongitude(coord[0]);
    if (lon === null || !Number.isFinite(coord[1]) || coord[1] < -90 || coord[1] > 90) {
      return false;
    }
    const point: [number, number] = [lon, coord[1]];

    if (this.mode === "draw_rect" && this.rectStart) {
      this.rectCurrent = point;
      return true;
    }
    if (this.mode === "draw_poly" && this.polyVertices.length > 0) {
      this.hover = point;
      return true;
    }
    if (this.mode === "edit_vertex" && this.dragTarget?.kind === "vertex" && this.activePolygon) {
      const open = openRingFromClosed(this.activePolygon);
      if (this.dragTarget.index >= 0 && this.dragTarget.index < open.length) {
        open[this.dragTarget.index] = point;
        this.activePolygon = [...open, [...open[0]!] as [number, number]];
        this.activeBbox = ringToBbox(this.activePolygon);
        return true;
      }
    }
    return false;
  }

  pointerUp(coord: [number, number] | null):
    | { kind: "bbox"; bbox: Bbox }
    | { kind: "polygon"; ring: [number, number][] }
    | null {
    if (this.mode === "draw_rect" && this.rectStart) {
      const end = coord ?? this.rectCurrent;
      const start = this.rectStart;
      this.rectStart = null;
      this.rectCurrent = null;
      if (!end) return null;
      const canonical = canonicalizeLeafletRectangle(start, end);
      if (canonical?.kind === "bbox") {
        this.activeBbox = canonical.bbox;
        this.activePolygon = bboxToClosedRing(canonical.bbox);
        return canonical;
      }
      if (canonical?.kind === "polygon") {
        this.activePolygon = canonical.ring;
        this.activeBbox = ringToBbox(canonical.ring);
        return canonical;
      }
      return null;
    }

    if (this.mode === "edit_vertex" && this.dragTarget) {
      if (coord) this.pointerMove(coord);
      const rollbackPolygon = this.preDragPolygon;
      const rollbackBbox = this.preDragBbox;
      this.dragTarget = null;
      this.preDragPolygon = null;
      this.preDragBbox = null;
      if (!this.activePolygon) return null;
      const canonical = canonicalizeLeafletPolygonRing(this.activePolygon);
      if (!canonical || !isValidSimplePolygonRing(canonical)) {
        if (rollbackPolygon) {
          this.activePolygon = rollbackPolygon.map((p) => [...p] as [number, number]);
          this.activeBbox = rollbackBbox ? { ...rollbackBbox } : ringToBbox(this.activePolygon);
        }
        return null;
      }
      this.activePolygon = canonical;
      this.activeBbox = ringToBbox(canonical);
      return { kind: "polygon", ring: canonical };
    }

    return null;
  }

  click(
    coord: [number, number],
    options?: { closeLoop?: boolean; legacyPointMode?: boolean },
  ):
    | { kind: "point"; lat: number; lng: number }
    | { kind: "polygon"; ring: [number, number][] }
    | { kind: "vertex_added"; count: number }
    | null {
    const lon = canonicalLeafletLongitude(coord[0]);
    if (lon === null || !Number.isFinite(coord[1]) || coord[1] < -90 || coord[1] > 90) {
      return null;
    }
    const point: [number, number] = [lon, coord[1]];

    if (options?.legacyPointMode) {
      this.point = point;
      return { kind: "point", lat: point[1], lng: point[0] };
    }

    if (this.mode !== "draw_poly") return null;

    if (options?.closeLoop && this.polyVertices.length >= 3) {
      const finished = this.finishPolygon();
      return finished ? { kind: "polygon", ring: finished } : null;
    }

    const last = this.polyVertices[this.polyVertices.length - 1];
    if (last && sameCoord(last, point)) return null;
    this.polyVertices = [...this.polyVertices, point];
    this.hover = null;
    return { kind: "vertex_added", count: this.polyVertices.length };
  }

  finishPolygon(extra?: [number, number]): [number, number][] | null {
    const raw = this.polyVertices.slice();
    if (extra) {
      const lon = canonicalLeafletLongitude(extra[0]);
      if (lon !== null && Number.isFinite(extra[1]) && extra[1] >= -90 && extra[1] <= 90) {
        const pt: [number, number] = [lon, extra[1]];
        const last = raw[raw.length - 1];
        const first = raw[0];
        if ((!last || !sameCoord(last, pt)) && (!first || !sameCoord(first, pt))) {
          raw.push(pt);
        }
      }
    }
    while (raw.length >= 2 && sameCoord(raw[raw.length - 1]!, raw[raw.length - 2]!)) {
      raw.pop();
    }
    this.polyVertices = [];
    this.hover = null;
    if (raw.length < 3) return null;
    const ring = canonicalizeLeafletPolygonRing(raw);
    if (!ring || !isValidSimplePolygonRing(ring)) return null;
    this.activePolygon = ring;
    this.activeBbox = ringToBbox(ring);
    return ring;
  }

  deleteVertex(index: number): [number, number][] | null {
    if (!this.activePolygon) return null;
    const open = openRingFromClosed(this.activePolygon);
    if (open.length <= 3 || index < 0 || index >= open.length) return null;
    open.splice(index, 1);
    const ring = canonicalizeLeafletPolygonRing(open);
    if (!ring || !isValidSimplePolygonRing(ring)) return null;
    this.activePolygon = ring;
    this.activeBbox = ringToBbox(ring);
    return ring;
  }

  getAreaSqKm(): number {
    if (this.mode === "draw_rect" && this.rectStart && this.rectCurrent) {
      const west = Math.min(this.rectStart[0], this.rectCurrent[0]);
      const east = Math.max(this.rectStart[0], this.rectCurrent[0]);
      const south = Math.min(this.rectStart[1], this.rectCurrent[1]);
      const north = Math.max(this.rectStart[1], this.rectCurrent[1]);
      return computeGeodesicAreaSqKm({ west, south, east, north });
    }
    if (this.mode === "draw_poly" && this.polyVertices.length >= 3) {
      return computeGeodesicAreaSqKm(this.polyVertices);
    }
    if (this.activePolygon) {
      return computeGeodesicAreaSqKm(this.activePolygon);
    }
    if (this.activeBbox) {
      return computeGeodesicAreaSqKm(this.activeBbox);
    }
    return 0;
  }

  snapshot(): AoiStateSnapshot {
    return {
      mode: this.mode,
      rectStart: this.rectStart,
      rectCurrent: this.rectCurrent,
      polyVertices: this.polyVertices.map((p) => [...p] as [number, number]),
      hover: this.hover ? [...this.hover] as [number, number] : null,
      activePolygon: this.activePolygon ? this.activePolygon.map((p) => [...p] as [number, number]) : null,
      activeBbox: this.activeBbox ? { ...this.activeBbox } : null,
      point: this.point ? [...this.point] as [number, number] : null,
      dragTarget: this.dragTarget ? { ...this.dragTarget } : null,
      areaSqKm: this.getAreaSqKm(),
    };
  }

  /**
   * Builds a single RFC 7946 `FeatureCollection` backing the unified `"aoi"`
   * GeoJSON source and its native fill / line / vertex / midpoint layers.
   */
  toGeoJson(projection: MapLibreProjectionType = "mercator"): FeatureCollection {
    const features: Feature[] = [];

    if (this.mode === "draw_rect" && this.rectStart && this.rectCurrent) {
      const canonical = canonicalizeLeafletRectangle(this.rectStart, this.rectCurrent);
      let ring: [number, number][];
      if (canonical?.kind === "polygon") {
        ring = canonical.ring;
      } else if (canonical?.kind === "bbox") {
        const { west, south, east, north } = canonical.bbox;
        ring = [[west, south], [east, south], [east, north], [west, north], [west, south]];
      } else {
        const sLon = this.rectStart[0];
        const eLon = this.rectCurrent[0];
        const eastArc = ((eLon - sLon) % 360 + 360) % 360;
        const [west, east] = eastArc > 0 && eastArc <= 180 ? [sLon, eLon] : [eLon, sLon];
        const south = Math.min(this.rectStart[1], this.rectCurrent[1]);
        const north = Math.max(this.rectStart[1], this.rectCurrent[1]);
        ring = [[west, south], [east, south], [east, north], [west, north], [west, south]];
      }
      features.push({
        type: "Feature",
        properties: { kind: "aoi-fill", sketch: true },
        geometry: prepareAoiGeometryForProjection({ type: "Polygon", coordinates: [ring] }, projection),
      });
    } else if (this.mode === "draw_poly" && this.polyVertices.length > 0) {
      const chain = this.hover ? [...this.polyVertices, this.hover] : this.polyVertices;
      if (chain.length >= 2) {
        features.push({
          type: "Feature",
          properties: { kind: "aoi-line", sketch: true },
          geometry: prepareAoiGeometryForProjection({ type: "LineString", coordinates: chain }, projection),
        });
      }
      if (this.polyVertices.length >= 3) {
        features.push({
          type: "Feature",
          properties: { kind: "aoi-fill", sketch: true },
          geometry: prepareAoiGeometryForProjection({
            type: "Polygon",
            coordinates: [[...this.polyVertices, this.polyVertices[0]!]],
          }, projection),
        });
      }
      for (let i = 0; i < this.polyVertices.length; i += 1) {
        features.push({
          type: "Feature",
          properties: { kind: "vertex", index: i },
          geometry: { type: "Point", coordinates: this.polyVertices[i]! },
        });
      }
    } else if (this.activePolygon) {
      features.push({
        type: "Feature",
        properties: { kind: "aoi-fill", sketch: false },
        geometry: prepareAoiGeometryForProjection({ type: "Polygon", coordinates: [this.activePolygon] }, projection),
      });
      if (this.mode === "edit_vertex") {
        const open = openRingFromClosed(this.activePolygon);
        for (let i = 0; i < open.length; i += 1) {
          const curr = open[i]!;
          const next = open[(i + 1) % open.length]!;
          features.push({
            type: "Feature",
            properties: { kind: "vertex", index: i },
            geometry: { type: "Point", coordinates: curr },
          });
          features.push({
            type: "Feature",
            properties: { kind: "midpoint", insertAfterIndex: i },
            geometry: { type: "Point", coordinates: midpoint(curr, next) },
          });
        }
      }
    }

    if (this.point) {
      features.push({
        type: "Feature",
        properties: { kind: "point" },
        geometry: { type: "Point", coordinates: this.point },
      });
    }

    return { type: "FeatureCollection", features };
  }
}

/** Ensures the single `"aoi"` source and its fill/line/vertex/midpoint layers exist. */
export function syncAoiLayers(map: MapLibreMap, data: FeatureCollection): void {
  const existing = map.getSource(AOI_SOURCE_ID);
  if (existing?.type === "geojson") {
    (existing as GeoJSONSource).setData(data as never);
  } else {
    map.addSource(AOI_SOURCE_ID, { type: "geojson", data: data as never });
  }
  if (!map.getLayer(AOI_FILL_LAYER_ID)) {
    map.addLayer({
      id: AOI_FILL_LAYER_ID,
      type: "fill",
      source: AOI_SOURCE_ID,
      filter: ["==", ["get", "kind"], "aoi-fill"],
      paint: { "fill-color": "#ffffff", "fill-opacity": 0 },
    });
  }
  if (!map.getLayer(AOI_LINE_CASING_LAYER_ID)) {
    map.addLayer({
      id: AOI_LINE_CASING_LAYER_ID,
      type: "line",
      source: AOI_SOURCE_ID,
      filter: ["in", ["get", "kind"], ["literal", ["aoi-fill", "aoi-line"]]],
      layout: { "line-join": "round", "line-cap": "round" },
      paint: { "line-color": "#0f172a", "line-width": 5, "line-opacity": 0.88 },
    });
  }
  if (!map.getLayer(AOI_LINE_LAYER_ID)) {
    map.addLayer({
      id: AOI_LINE_LAYER_ID,
      type: "line",
      source: AOI_SOURCE_ID,
      filter: ["in", ["get", "kind"], ["literal", ["aoi-fill", "aoi-line"]]],
      layout: { "line-join": "round", "line-cap": "round" },
      paint: { "line-color": "#ffffff", "line-width": 2.5 },
    });
  }
  if (!map.getLayer(AOI_MIDPOINTS_LAYER_ID)) {
    map.addLayer({
      id: AOI_MIDPOINTS_LAYER_ID,
      type: "circle",
      source: AOI_SOURCE_ID,
      filter: ["==", ["get", "kind"], "midpoint"],
      paint: {
        "circle-radius": 4.5,
        "circle-color": "#ffffff",
        "circle-opacity": 0.9,
        "circle-stroke-color": "#0f172a",
        "circle-stroke-width": 1.5,
      },
    });
  }
  if (!map.getLayer(AOI_VERTICES_LAYER_ID)) {
    map.addLayer({
      id: AOI_VERTICES_LAYER_ID,
      type: "circle",
      source: AOI_SOURCE_ID,
      filter: ["in", ["get", "kind"], ["literal", ["vertex", "point"]]],
      paint: {
        "circle-radius": 6,
        "circle-color": "#ffffff",
        "circle-stroke-color": "#0f172a",
        "circle-stroke-width": 2,
      },
    });
  }
}

export interface AttachedAoiController {
  syncVisuals: () => void;
  setMode: (mode: AoiInteractionMode) => void;
  setLegacyPointMode: (enabled: boolean) => void;
  setProjection: (projection: MapLibreProjectionType) => void;
  focusBbox: (bbox: Bbox, geojson?: unknown) => void;
  detach: () => void;
}

/**
 * Attaches an `AoiDrawStateMachine` to a MapLibre map instance with globe-horizon
 * click guarding, vertex/midpoint drag-editing, keyboard completion/cancel, and
 * clean teardown.
 */
export function attachAoiDrawController(
  map: MapLibreMap,
  machine: AoiDrawStateMachine,
  options: {
    getProjection: () => MapLibreProjectionType;
    legacyPointMode?: boolean;
    callbacks: AoiCommitCallbacks;
    isStyleReady: () => boolean;
    isInteractive?: () => boolean;
  },
): AttachedAoiController {
  let legacyPointMode = Boolean(options.legacyPointMode);
  let projection = options.getProjection();
  let dragRestore: boolean | null = null;
  let dblClickRestore: boolean | null = null;

  const syncVisuals = () => {
    if (!options.isStyleReady()) return;
    syncAoiLayers(map, machine.toGeoJson(projection));
    options.callbacks.onAreaChange?.(machine.getAreaSqKm());
  };

  const restoreInteraction = () => {
    if (dragRestore !== null) {
      if (dragRestore) map.dragPan.enable(MAP_DRAG_PAN_OPTIONS);
      else map.dragPan.disable();
      dragRestore = null;
    }
    if (dblClickRestore !== null) {
      if (dblClickRestore) map.doubleClickZoom.enable();
      else map.doubleClickZoom.disable();
      dblClickRestore = null;
    }
  };

  const applyInteractionForMode = () => {
    const mode = machine.getMode();
    if (mode === "draw_rect" || mode === "draw_poly") {
      if (dragRestore === null) dragRestore = map.dragPan.isEnabled();
      map.dragPan.disable();
      if (mode === "draw_poly") {
        if (dblClickRestore === null) dblClickRestore = map.doubleClickZoom.isEnabled();
        map.doubleClickZoom.disable();
      } else if (dblClickRestore !== null) {
        if (dblClickRestore) map.doubleClickZoom.enable();
        else map.doubleClickZoom.disable();
        dblClickRestore = null;
      }
      map.getCanvas().style.cursor = "crosshair";
    } else if (mode === "edit_vertex") {
      restoreInteraction();
      map.getCanvas().style.cursor = "grab";
    } else {
      restoreInteraction();
      map.getCanvas().style.cursor = "";
    }
  };

  const pointToCoord = (point: { x: number; y: number }): [number, number] | null =>
    safeMapPointerLonLat({ map: map as never, projection, point });

  const hitTestHandle = (point: { x: number; y: number }): AoiDragTarget | null => {
    if (machine.getMode() !== "edit_vertex" || !options.isStyleReady()) return null;
    const layers = [AOI_VERTICES_LAYER_ID, AOI_MIDPOINTS_LAYER_ID].filter((id) => Boolean(map.getLayer(id)));
    if (layers.length === 0) return null;
    const features = map.queryRenderedFeatures(point as never, { layers });
    const top = features[0]?.properties as Record<string, unknown> | undefined;
    if (!top) return null;
    if (top.kind === "vertex" && typeof top.index === "number") {
      return { kind: "vertex", index: top.index };
    }
    if (top.kind === "midpoint" && typeof top.insertAfterIndex === "number") {
      return { kind: "midpoint", insertAfterIndex: top.insertAfterIndex };
    }
    return null;
  };

  const onMouseDown = (event: { point: { x: number; y: number }; preventDefault?: () => void }) => {
    const coord = pointToCoord(event.point);
    if (!coord) return;
    const mode = machine.getMode();
    if (mode === "draw_rect") {
      event.preventDefault?.();
      if (machine.pointerDown(coord)) syncVisuals();
      return;
    }
    if (mode === "edit_vertex") {
      const target = hitTestHandle(event.point);
      if (target && machine.pointerDown(coord, target)) {
        event.preventDefault?.();
        if (dragRestore === null) dragRestore = map.dragPan.isEnabled();
        map.dragPan.disable();
        map.getCanvas().style.cursor = "grabbing";
        syncVisuals();
      }
    }
  };

  const onMouseMove = (event: { point: { x: number; y: number } }) => {
    const coord = pointToCoord(event.point);
    if (machine.pointerMove(coord)) {
      syncVisuals();
      return;
    }
    if (machine.getMode() !== "idle") {
      map.getCanvas().style.cursor = coord === null ? "not-allowed" : machine.getMode() === "edit_vertex" ? "grab" : "crosshair";
    }
  };

  const onMouseUp = (event: { point: { x: number; y: number } }) => {
    if (!machine.isDragging()) return;
    const coord = pointToCoord(event.point);
    const result = machine.pointerUp(coord);
    if (machine.getMode() === "edit_vertex") {
      restoreInteraction();
      map.getCanvas().style.cursor = "grab";
    }
    syncVisuals();
    if (result?.kind === "bbox") options.callbacks.onRectDraw?.(result.bbox);
    if (result?.kind === "polygon") options.callbacks.onPolygonDraw?.(result.ring);
  };

  const onClick = (event: { point: { x: number; y: number }; originalEvent?: { detail?: number } }) => {
    const coord = pointToCoord(event.point);
    if (!coord) return;
    if (machine.getMode() === "draw_poly" && (event.originalEvent?.detail ?? 1) <= 1) {
      const snap = machine.snapshot();
      let closeLoop = false;
      if (snap.polyVertices.length >= 3) {
        const firstScreen = map.project(snap.polyVertices[0]!);
        if (Math.hypot(firstScreen.x - event.point.x, firstScreen.y - event.point.y) <= 10) {
          closeLoop = true;
        }
      }
      const res = machine.click(coord, { closeLoop });
      syncVisuals();
      if (res?.kind === "polygon") options.callbacks.onPolygonDraw?.(res.ring);
      return;
    }
    if (legacyPointMode) {
      const res = machine.click(coord, { legacyPointMode: true });
      syncVisuals();
      if (res?.kind === "point") options.callbacks.onPointDraw?.(res.lat, res.lng);
    }
  };

  const onDblClick = (event: { point: { x: number; y: number }; preventDefault?: () => void }) => {
    if (machine.getMode() !== "draw_poly") return;
    event.preventDefault?.();
    const coord = pointToCoord(event.point);
    const ring = machine.finishPolygon(coord ?? undefined);
    syncVisuals();
    if (ring) options.callbacks.onPolygonDraw?.(ring);
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (options.isInteractive && !options.isInteractive()) return;
    if (event.key === "Escape") {
      // Only consume Escape while an in-flight sketch/drag is active so idle
      // maps allow parent modals to close normally.
      if (!machine.hasActiveTransient()) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      machine.cancelTransient();
      if (machine.getMode() === "edit_vertex") {
        restoreInteraction();
        map.getCanvas().style.cursor = "grab";
      }
      syncVisuals();
      options.callbacks.onCancel?.();
    } else if (event.key === "Enter" && machine.getMode() === "draw_poly" && machine.hasActiveTransient()) {
      event.preventDefault();
      event.stopImmediatePropagation();
      const ring = machine.finishPolygon();
      syncVisuals();
      if (ring) options.callbacks.onPolygonDraw?.(ring);
    }
  };

  const onWindowRelease = (event: Event) => {
    if (options.isInteractive && !options.isInteractive()) return;
    if (!machine.isDragging()) return;
    if (event.type !== "blur") {
      const target = event.target;
      const container = map.getContainer();
      if (target instanceof Node && container?.contains(target)) return;
    }
    machine.cancelTransient();
    if (machine.getMode() === "edit_vertex") {
      restoreInteraction();
      map.getCanvas().style.cursor = "grab";
    } else {
      applyInteractionForMode();
    }
    syncVisuals();
  };

  map.on("mousedown", onMouseDown as never);
  map.on("mousemove", onMouseMove as never);
  map.on("mouseup", onMouseUp as never);
  map.on("click", onClick as never);
  map.on("dblclick", onDblClick as never);
  window.addEventListener("keydown", onKeyDown, true);
  window.addEventListener("pointerup", onWindowRelease);
  window.addEventListener("mouseup", onWindowRelease);
  window.addEventListener("blur", onWindowRelease);
  applyInteractionForMode();

  return {
    syncVisuals,
    setMode(mode: AoiInteractionMode) {
      if (mode !== "idle" && projection === "mercator") {
        snapMercatorNorthIfSkewed(map);
      }
      machine.setMode(mode);
      applyInteractionForMode();
      syncVisuals();
      options.callbacks.onModeChange?.(mode);
    },
    setLegacyPointMode(enabled: boolean) {
      legacyPointMode = enabled;
    },
    setProjection(next: MapLibreProjectionType) {
      if (projection === next) return;
      projection = next;
      syncVisuals();
    },
    focusBbox(bbox: Bbox, geojson?: unknown) {
      const isMercator = projection === "mercator";
      const cmd = computeSceneFocusCamera({
        bbox,
        geojson,
        currentBearing: isMercator ? 0 : map.getBearing(),
        width: map.getContainer()?.clientWidth ?? 640,
        maxZoom: 12,
        padding: 28,
        reducedMotion: Boolean(
          typeof window !== "undefined"
          && window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches,
        ),
      });
      if (!cmd) return;
      const targetBearing = isMercator ? 0 : cmd.bearing;
      const mercatorPitch = isMercator ? { pitch: 0 } : {};
      if (cmd.kind === "flyTo") {
        map.flyTo({
          center: cmd.center,
          zoom: cmd.zoom,
          bearing: targetBearing,
          ...mercatorPitch,
          duration: cmd.duration,
        });
      } else {
        map.fitBounds(cmd.bounds, {
          padding: cmd.padding,
          maxZoom: cmd.maxZoom,
          bearing: targetBearing,
          ...mercatorPitch,
          duration: cmd.duration,
        });
      }
    },
    detach() {
      map.off?.("mousedown", onMouseDown as never);
      map.off?.("mousemove", onMouseMove as never);
      map.off?.("mouseup", onMouseUp as never);
      map.off?.("click", onClick as never);
      map.off?.("dblclick", onDblClick as never);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("pointerup", onWindowRelease);
      window.removeEventListener("mouseup", onWindowRelease);
      window.removeEventListener("blur", onWindowRelease);
      restoreInteraction();
    },
  };
}
