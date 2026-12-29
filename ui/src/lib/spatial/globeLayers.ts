import type { Feature, FeatureCollection, Geometry, Position } from "geojson";
import type { Bbox, Json, SceneRow } from "../bridge.ts";
import { sceneProductKey } from "../sarProduct.ts";
import { sceneFootprintRenderModel } from "../sceneFootprint.ts";
import { isContinentalPassSpan } from "../asfFullSceneTask.ts";
import { isOpticalScene, MAP_GENERAL_FOOTPRINT_COLOR, sceneFootprintColor } from "../sceneFootprintColor.ts";

import type { SwipeRasterSpec } from "./maplibreSwipeLayers.ts";

export type GlobeRasterOverlay = {
  id: string;
  bbox: Bbox;
  url?: string | null;
  tileUrlTemplate?: string | null;
  maxZoom?: number;
  attribution?: string;
  opacity?: number;
  /** Optional bottom-to-top unified store rank shared with registry rasters. */
  zIndex?: number;
};

export function rasterSourceId(image: Pick<GlobeRasterOverlay, "id" | "tileUrlTemplate" | "url">) {
  return `globe-image-${image.id}-${image.tileUrlTemplate ?? image.url ?? ""}`;
}

export type GlobeGeeRasterLayer = {
  id: string;
  urlTemplate: string;
  opacity: number;
  maxZoom?: number;
};

export type GlobeExtraVectorLayer = {
  id: string;
  geojson: FeatureCollection;
  strokeColor: string;
  fillColor: string;
  fillOpacity: number;
  lineWidth?: number;
  dashArray?: number[];
  casingColor?: string;
  casingWidth?: number;
  casingOpacity?: number;
  opacity?: number;
  /** Optional layer/anchor id to insert strictly beneath (e.g. `"globe-hovered-halo"`). */
  beforeAnchor?: string;
};

/**
 * Per-kind point styling for an external vector overlay. `kind` matches the
 * feature's `properties.kind`; omit it to describe the fallback style.
 */
export type GlobeExternalVectorPointStyle = {
  kind?: string;
  color: string;
  radius: number;
  strokeColor?: string;
  strokeWidth?: number;
};

/** Persistent point label styling for an external vector overlay. */
export type GlobeExternalVectorLabelStyle = {
  /** Feature property rendered as the persistent label text. */
  field: string;
  color: string;
  haloColor?: string;
  /** Only these `properties.kind` values render a label; omit for every point. */
  kinds?: readonly string[];
  size?: number;
  offset?: readonly [number, number];
};

/** Declarative external vector overlay (geodata, InSAR markers, GEE vectors...). */
export type GlobeExternalVectorLayer = {
  id: string;
  title?: string;
  geojson: unknown;
  opacity: number;
  points?: readonly GlobeExternalVectorPointStyle[];
  label?: GlobeExternalVectorLabelStyle | null;
};

export type GlobeLocalPmTilesLayer = {
  id: string;
  archiveId: string;
  path: string;
  bounds: [number, number, number, number];
  minZoom: number;
  maxZoom: number;
  opacity: number;
  visible: boolean;
};

export type GlobeSwipeSpec = {
  enabled: boolean;
  leftLayer: SwipeRasterSpec | null;
  rightLayer: SwipeRasterSpec | null;
  positionPct: number;
};

export type GlobeLayers = {
  aoi: FeatureCollection;
  scenes: FeatureCollection;
  selectedScenes: FeatureCollection;
  images: GlobeRasterOverlay[];
  /** Declarative external vector overlays (e.g. InSAR velocity polygons) rendered in 2D/3D. */
  externalVectors?: readonly GlobeExternalVectorLayer[];
  geeRasterLayers?: readonly GlobeGeeRasterLayer[];
  geeVectorLayers?: readonly { id: string; title?: string; geojson: unknown; opacity: number }[];
  extraVectorLayers?: readonly GlobeExtraVectorLayer[];
  localPmTiles?: GlobeLocalPmTilesLayer | null;
  swipe?: GlobeSwipeSpec | null;
  aoiVisible?: boolean;
  scenesVisible?: boolean;
  aoiOpacity?: number;
  scenesOpacity?: number;
};

function validBbox(bbox: Bbox | null | undefined): bbox is Bbox {
  return Boolean(bbox && [bbox.west, bbox.east, bbox.south, bbox.north].every(Number.isFinite)
    && bbox.west < bbox.east && bbox.south < bbox.north);
}

export function bboxPolygon(bbox: Bbox): Geometry {
  return {
    type: "Polygon",
    coordinates: [[
      [bbox.west, bbox.south], [bbox.east, bbox.south], [bbox.east, bbox.north],
      [bbox.west, bbox.north], [bbox.west, bbox.south],
    ]],
  };
}

function geometryOf(raw: Json | null | undefined, bbox: Bbox | null | undefined): Geometry | null {
  if (raw && typeof raw === "object" && "type" in raw) {
    const type = raw.type;
    if (type === "Feature" && "geometry" in raw) {
      return geometryOf(raw.geometry as Json | null, bbox);
    }
    if (type === "FeatureCollection" && "features" in raw && Array.isArray(raw.features)) {
      const geometries = raw.features
        .map((feature) => geometryOf(feature as Json | null, undefined))
        .filter((geometry): geometry is Geometry => geometry !== null);
      if (geometries.length === 1) return geometries[0]!;
      if (geometries.length > 1) return { type: "GeometryCollection", geometries };
      return validBbox(bbox) ? bboxPolygon(bbox) : null;
    }
    if (type !== "Feature" && type !== "FeatureCollection" && "coordinates" in raw) {
      return raw as unknown as Geometry;
    }
  }
  return validBbox(bbox) ? bboxPolygon(bbox) : null;
}

function collection(features: Feature[]): FeatureCollection {
  return { type: "FeatureCollection", features };
}

type Ring = Position[];

const RING_EPSILON = 1e-12;
const MAX_MERCATOR_LAT = 85.051129;

function clampMercatorLatitude(lat: number): number {
  return Math.max(-MAX_MERCATOR_LAT, Math.min(MAX_MERCATOR_LAT, lat));
}

function samePosition2D(a: Position, b: Position): boolean {
  return Math.abs(Number(a[0]) - Number(b[0])) <= RING_EPSILON
    && Math.abs(Number(a[1]) - Number(b[1])) <= RING_EPSILON;
}

function openRing(ring: Ring): Ring {
  if (ring.length >= 2 && samePosition2D(ring[0]!, ring[ring.length - 1]!)) {
    return ring.slice(0, -1);
  }
  return ring;
}

function dedupeOpenRing(ring: Ring): Ring {
  const result: Ring = [];
  for (const point of ring) {
    if (result.length === 0 || !samePosition2D(result[result.length - 1]!, point)) {
      result.push(point);
    }
  }
  if (result.length > 1 && samePosition2D(result[0]!, result[result.length - 1]!)) {
    result.pop();
  }
  return result;
}

function ringSignedArea(open: Ring): number {
  if (open.length < 3) return 0;
  let area2 = 0;
  for (let index = 0; index < open.length; index += 1) {
    const a = open[index]!;
    const b = open[(index + 1) % open.length]!;
    area2 += Number(a[0]) * Number(b[1]) - Number(b[0]) * Number(a[1]);
  }
  return area2 * 0.5;
}

function orientOpenRing(open: Ring, orientation: "ccw" | "cw"): Ring {
  const area = ringSignedArea(open);
  if ((orientation === "ccw" && area < 0) || (orientation === "cw" && area > 0)) {
    return [...open].reverse();
  }
  return open;
}

function pointInOpenRing(point: Position, ring: Ring): boolean {
  const px = Number(point[0]);
  const py = Number(point[1]);
  let inside = false;
  for (let i = 0, j = ring.length - 1; i < ring.length; j = i, i += 1) {
    const xi = Number(ring[i]![0]);
    const yi = Number(ring[i]![1]);
    const xj = Number(ring[j]![0]);
    const yj = Number(ring[j]![1]);
    const intersects = ((yi > py) !== (yj > py))
      && (px < ((xj - xi) * (py - yi)) / (yj - yi) + xi);
    if (intersects) inside = !inside;
  }
  return inside;
}

function closeRing(ring: Ring): Ring {
  if (ring.length < 3) return ring;
  const first = ring[0]!;
  const last = ring[ring.length - 1]!;
  return samePosition2D(first, last) ? ring : [...ring, [...first]];
}

function unwrapRing(ring: Ring, shouldClose = true, clampPolarLatitude = false): Ring {
  const source = shouldClose ? openRing(ring) : ring;
  if (source.length === 0) return [];
  const clampOpenLineLat = !shouldClose && clampPolarLatitude;
  const startLat = clampOpenLineLat ? clampMercatorLatitude(Number(source[0]![1])) : Number(source[0]![1]);
  const result: Ring = [[Number(source[0]![0]), startLat, ...source[0]!.slice(2)]];
  for (let index = 1; index < source.length; index += 1) {
    const previous = result[index - 1]!;
    const previousRaw = source[index - 1]!;
    const point = source[index]!;
    const rawDelta = Number(point[0]) - Number(previousRaw[0]);
    let longitude: number;
    if (Math.abs(Math.abs(rawDelta) - 360) <= RING_EPSILON) {
      longitude = Number(previous[0]) + rawDelta;
    } else {
      longitude = Number(point[0]);
      while (longitude - Number(previous[0]) > 180) longitude -= 360;
      while (longitude - Number(previous[0]) < -180) longitude += 360;
    }
    const latitude = clampOpenLineLat ? clampMercatorLatitude(Number(point[1])) : Number(point[1]);
    result.push([longitude, latitude, ...point.slice(2)]);
  }
  if (!shouldClose) return result;
  if (result.length >= 3) {
    const first = result[0]!;
    const last = result[result.length - 1]!;
    const firstRaw = source[0]!;
    const lastRaw = source[source.length - 1]!;
    const closingRawDelta = Number(firstRaw[0]) - Number(lastRaw[0]);
    let closingLon: number;
    if (Math.abs(Math.abs(closingRawDelta) - 360) <= RING_EPSILON) {
      closingLon = Number(last[0]) + closingRawDelta;
    } else {
      closingLon = Number(firstRaw[0]);
      while (closingLon - Number(last[0]) > 180) closingLon -= 360;
      while (closingLon - Number(last[0]) < -180) closingLon += 360;
    }
    // A closed ring whose unwrapped closing vertex winds by ±360° encircles a pole.
    // Close it along the true pole (±90°) before any Mercator latitude-band clipping
    // so vertices beyond ±MAX_MERCATOR_LAT never collapse onto and retrace the cap edge.
    if (Math.abs(closingLon - Number(first[0])) > 180) {
      const avgLat = result.reduce((sum, pt) => sum + Number(pt[1]), 0) / result.length;
      const poleLat = avgLat < 0 ? -90 : 90;
      const startLon = Number(first[0]);
      result.push([closingLon, Number(first[1]), ...first.slice(2)]);
      result.push([closingLon, poleLat]);
      const span = startLon - closingLon;
      const steps = Math.max(1, Math.ceil(Math.abs(span) / 60));
      for (let s = 1; s < steps; s += 1) {
        result.push([closingLon + (span * s) / steps, poleLat]);
      }
      result.push([startLon, poleLat]);
      return closeRing(result);
    }
  }
  return closeRing(result);
}

function shiftRingLongitude(ring: Ring, deltaLon: number, clampToWorld = false): Ring {
  return ring.map((point) => {
    let longitude = Number(point[0]) + deltaLon;
    if (clampToWorld) {
      longitude = Math.max(-180, Math.min(180, longitude));
    }
    return [longitude, ...point.slice(1)];
  });
}

function rotateRing180(ring: Ring): Ring {
  return ring.map((point) => [-Number(point[0]), -Number(point[1]), ...point.slice(2)]);
}

function rotateRing90CW(ring: Ring): Ring {
  return ring.map((point) => [Number(point[1]), -Number(point[0]), ...point.slice(2)]);
}

function rotateRing90CCW(ring: Ring): Ring {
  return ring.map((point) => [-Number(point[1]), Number(point[0]), ...point.slice(2)]);
}

function interpolateLongitudeBoundary(a: Position, b: Position, boundaryX: number): Position {
  const ax = Number(a[0]);
  const bx = Number(b[0]);
  const ay = Number(a[1]);
  const by = Number(b[1]);
  const ratio = bx === ax ? 0 : (boundaryX - ax) / (bx - ax);
  const y = ay + (by - ay) * ratio;
  if (a.length > 2 && b.length > 2 && Number.isFinite(Number(a[2])) && Number.isFinite(Number(b[2]))) {
    const az = Number(a[2]);
    const bz = Number(b[2]);
    return [boundaryX, y, az + (bz - az) * ratio];
  }
  return [boundaryX, y];
}

type OpenPolygon = Ring[]; // [ccwOuter, ...cwHoles], each ring open (no duplicate closing point)

type BoundaryChain = {
  points: Ring;
  entryY: number;
  entryNegSlope: number;
  exitY: number;
  exitNegSlope: number;
};

type BoundaryEvent = {
  y: number;
  negSlope: number;
  kind: "entry" | "exit";
  chainIndex: number;
};

function clipSinglePolygonLeft(polygon: OpenPolygon, boundaryX: number): OpenPolygon[] {
  const chains: BoundaryChain[] = [];
  const untouchedOuters: Ring[] = [];
  const untouchedHoles: Ring[] = [];

  for (let ringIndex = 0; ringIndex < polygon.length; ringIndex += 1) {
    const open = dedupeOpenRing(polygon[ringIndex]!);
    if (open.length < 3) continue;
    const isOuter = ringIndex === 0;
    const oriented = orientOpenRing(open, isOuter ? "ccw" : "cw");

    const strictlyInside = oriented.map((point) => Number(point[0]) < boundaryX - RING_EPSILON);
    const hasInside = strictlyInside.some(Boolean);
    if (!hasInside) continue;
    const firstOutside = strictlyInside.findIndex((inside) => !inside);
    if (firstOutside === -1) {
      if (isOuter) untouchedOuters.push(oriented);
      else untouchedHoles.push(oriented);
      continue;
    }

    // Walk starting at a vertex on/outside the cut line so no inside chain wraps around index 0.
    const count = oriented.length;
    let currentPoints: Ring | null = null;
    let entryY = 0;
    let entryNegSlope = 0;
    for (let step = 0; step < count; step += 1) {
      const prevIdx = (firstOutside + step) % count;
      const currIdx = (firstOutside + step + 1) % count;
      const prev = oriented[prevIdx]!;
      const curr = oriented[currIdx]!;
      const prevIn = strictlyInside[prevIdx]!;
      const currIn = strictlyInside[currIdx]!;

      if (!prevIn && currIn) {
        const entry = interpolateLongitudeBoundary(prev, curr, boundaryX);
        const slope = (Number(curr[1]) - Number(prev[1])) / (Number(curr[0]) - Number(prev[0]));
        entryY = Number(entry[1]);
        entryNegSlope = -slope;
        currentPoints = [entry, [...curr]];
      } else if (prevIn && currIn) {
        currentPoints?.push([...curr]);
      } else if (prevIn && !currIn && currentPoints) {
        const exit = interpolateLongitudeBoundary(prev, curr, boundaryX);
        const slope = (Number(curr[1]) - Number(prev[1])) / (Number(curr[0]) - Number(prev[0]));
        currentPoints.push(exit);
        chains.push({
          points: currentPoints,
          entryY,
          entryNegSlope,
          exitY: Number(exit[1]),
          exitNegSlope: -slope,
        });
        currentPoints = null;
      }
    }
  }

  const outerRings: Ring[] = [...untouchedOuters];
  const holeRings: Ring[] = [...untouchedHoles];

  if (chains.length > 0) {
    const events: BoundaryEvent[] = [];
    for (let chainIndex = 0; chainIndex < chains.length; chainIndex += 1) {
      const chain = chains[chainIndex]!;
      events.push({
        y: chain.entryY,
        negSlope: chain.entryNegSlope,
        kind: "entry",
        chainIndex,
      });
      events.push({
        y: chain.exitY,
        negSlope: chain.exitNegSlope,
        kind: "exit",
        chainIndex,
      });
    }
    // Order along x = boundaryX ascending in y; simulation of simplicity (L - eps) breaks y-ties via -slope.
    events.sort((a, b) => {
      if (Math.abs(a.y - b.y) > RING_EPSILON) return a.y - b.y;
      if (Math.abs(a.negSlope - b.negSlope) > RING_EPSILON) return a.negSlope - b.negSlope;
      if (a.kind !== b.kind) return a.kind === "exit" ? -1 : 1;
      return a.chainIndex - b.chainIndex;
    });

    const nextChain = new Map<number, number>();
    let parityValid = true;
    for (let index = 0; index < events.length; index += 2) {
      const first = events[index]!;
      const second = events[index + 1]!;
      if (first.kind !== "exit" || second.kind !== "entry") {
        parityValid = false;
        break;
      }
      nextChain.set(first.chainIndex, second.chainIndex);
    }

    if (parityValid) {
      const visited = new Set<number>();
      for (let start = 0; start < chains.length; start += 1) {
        if (visited.has(start)) continue;
        const traced: Ring = [];
        let cursor: number | undefined = start;
        while (cursor !== undefined && !visited.has(cursor)) {
          visited.add(cursor);
          for (const point of chains[cursor]!.points) {
            traced.push(point);
          }
          cursor = nextChain.get(cursor);
        }
        const cleaned = dedupeOpenRing(traced);
        const signedArea = ringSignedArea(cleaned);
        if (cleaned.length >= 3 && Math.abs(signedArea) > RING_EPSILON) {
          if (signedArea > 0) outerRings.push(cleaned);
          else holeRings.push(cleaned);
        }
      }
    }
  }

  if (outerRings.length === 0) return [];
  const outerEntries = outerRings.map((ring) => ({
    outer: ring,
    area: Math.abs(ringSignedArea(ring)),
    holes: [] as Ring[],
  }));

  for (const hole of holeRings) {
    if (outerEntries.length === 1) {
      outerEntries[0]!.holes.push(hole);
      continue;
    }
    const sample = hole[0]!;
    let bestIndex = -1;
    let bestArea = Number.POSITIVE_INFINITY;
    for (let index = 0; index < outerEntries.length; index += 1) {
      const candidate = outerEntries[index]!;
      if (candidate.area < bestArea && pointInOpenRing(sample, candidate.outer)) {
        bestArea = candidate.area;
        bestIndex = index;
      }
    }
    if (bestIndex >= 0) {
      outerEntries[bestIndex]!.holes.push(hole);
    }
  }

  return outerEntries.map((entry) => [entry.outer, ...entry.holes]);
}

function clipPolygonsVerticalHalfPlane(
  polygons: OpenPolygon[],
  boundaryX: number,
  keepSide: "lte" | "gte",
): OpenPolygon[] {
  if (keepSide === "lte") {
    return polygons.flatMap((polygon) => clipSinglePolygonLeft(polygon, boundaryX));
  }
  // 180-degree rotation (x, y) -> (-x, -y) preserves ring orientation and maps x >= L to x' <= -L.
  const rotated = polygons.map((polygon) => polygon.map(rotateRing180));
  const clipped = rotated.flatMap((polygon) => clipSinglePolygonLeft(polygon, -boundaryX));
  return clipped.map((polygon) => polygon.map(rotateRing180));
}

function densifyLongHorizontalEdges(open: Ring, maxLonStep = 60): Ring {
  if (open.length < 3) return open;
  const result: Ring = [];
  for (let index = 0; index < open.length; index += 1) {
    const curr = open[index]!;
    const next = open[(index + 1) % open.length]!;
    result.push(curr);
    const dx = Number(next[0]) - Number(curr[0]);
    const dy = Number(next[1]) - Number(curr[1]);
    if (Math.abs(dy) <= RING_EPSILON && Math.abs(dx) > maxLonStep) {
      const steps = Math.ceil(Math.abs(dx) / maxLonStep);
      for (let step = 1; step < steps; step += 1) {
        result.push([Number(curr[0]) + (dx * step) / steps, Number(curr[1])]);
      }
    }
  }
  return result;
}

function clipPolygonsHorizontalHalfPlane(
  polygons: OpenPolygon[],
  boundaryY: number,
  keepSide: "lte" | "gte",
): OpenPolygon[] {
  if (keepSide === "lte") {
    // 90-degree CW rotation (x, y) -> (y, -x) preserves ring orientation and maps y <= L to x' <= L.
    const rotated = polygons.map((polygon) => polygon.map(rotateRing90CW));
    const clipped = rotated.flatMap((polygon) => clipSinglePolygonLeft(polygon, boundaryY));
    return clipped.map((polygon) => polygon.map((ring) => densifyLongHorizontalEdges(rotateRing90CCW(ring))));
  }
  // 90-degree CCW rotation (x, y) -> (-y, x) preserves ring orientation and maps y >= L to x' <= -L.
  const rotated = polygons.map((polygon) => polygon.map(rotateRing90CCW));
  const clipped = rotated.flatMap((polygon) => clipSinglePolygonLeft(polygon, -boundaryY));
  return clipped.map((polygon) => polygon.map((ring) => densifyLongHorizontalEdges(rotateRing90CW(ring))));
}

function splitPolygonAtDateline(
  coordinates: Position[][],
  options?: { clampPolarLatitude?: boolean },
): Position[][][] | null {
  if (!coordinates[0] || coordinates[0]!.length < 3) return null;
  const clampPolar = Boolean(options?.clampPolarLatitude);
  const outer = unwrapRing(coordinates[0]!, true, false);
  if (outer.length < 4) return null;
  const outerLongitudes = outer.map((point) => Number(point[0]));
  const outerCenter = (Math.min(...outerLongitudes) + Math.max(...outerLongitudes)) / 2;

  const holes = coordinates.slice(1).flatMap((rawHole) => {
    if (rawHole.length < 3) return [];
    const unwrappedHole = unwrapRing(rawHole, true, false);
    if (unwrappedHole.length < 4) return [];
    const holeLongitudes = unwrappedHole.map((point) => Number(point[0]));
    const holeCenter = (Math.min(...holeLongitudes) + Math.max(...holeLongitudes)) / 2;
    const shiftCycles = Math.round((outerCenter - holeCenter) / 360);
    return [shiftCycles === 0 ? unwrappedHole : closeRing(shiftRingLongitude(openRing(unwrappedHole), shiftCycles * 360))];
  });
  const rings = [outer, ...holes];
  const longitudes = rings.flatMap((ring) => ring.map((point) => Number(point[0])));
  const latitudes = rings.flatMap((ring) => ring.map((point) => Number(point[1])));
  const west = Math.min(...longitudes);
  const east = Math.max(...longitudes);
  const south = Math.min(...latitudes);
  const north = Math.max(...latitudes);
  const needsLatClip = clampPolar && (south < -MAX_MERCATOR_LAT - RING_EPSILON || north > MAX_MERCATOR_LAT + RING_EPSILON);
  const needsPoleClip = !clampPolar && (south <= -90 + RING_EPSILON || north >= 90 - RING_EPSILON);
  const needsDatelineSplit = west < -180 || east > 180;
  if (!needsLatClip && !needsPoleClip && !needsDatelineSplit) return [rings];

  const basePolygon: OpenPolygon = [
    orientOpenRing(dedupeOpenRing(openRing(outer)), "ccw"),
    ...holes.map((hole) => orientOpenRing(dedupeOpenRing(openRing(hole)), "cw")),
  ];

  let workingPolygons: OpenPolygon[] = [basePolygon];
  if (needsLatClip) {
    workingPolygons = clipPolygonsHorizontalHalfPlane(workingPolygons, MAX_MERCATOR_LAT, "lte");
    if (workingPolygons.length === 0) return [];
    workingPolygons = clipPolygonsHorizontalHalfPlane(workingPolygons, -MAX_MERCATOR_LAT, "gte");
    if (workingPolygons.length === 0) return [];
  } else if (needsPoleClip) {
    workingPolygons = clipPolygonsHorizontalHalfPlane(workingPolygons, 90, "lte");
    if (workingPolygons.length === 0) return [];
    workingPolygons = clipPolygonsHorizontalHalfPlane(workingPolygons, -90, "gte");
    if (workingPolygons.length === 0) return [];
  }

  const clippedLongitudes = workingPolygons.flatMap((poly) => poly.flatMap((ring) => ring.map((point) => Number(point[0]))));
  const clippedWest = Math.min(...clippedLongitudes);
  const clippedEast = Math.max(...clippedLongitudes);
  if (clippedWest >= -180 && clippedEast <= 180) {
    return workingPolygons.map((component) => component.map((ring) => closeRing(ring)));
  }

  const polygons: Position[][][] = [];
  const firstWindow = Math.floor((clippedWest + 180) / 360);
  const lastWindow = Math.floor((clippedEast + 180) / 360);
  for (let windowIndex = firstWindow; windowIndex <= lastWindow; windowIndex += 1) {
    const windowWest = windowIndex * 360 - 180;
    const windowEast = windowWest + 360;
    const afterWest = clipPolygonsVerticalHalfPlane(workingPolygons, windowWest, "gte");
    if (afterWest.length === 0) continue;
    const clipped = clipPolygonsVerticalHalfPlane(afterWest, windowEast, "lte");
    if (clipped.length === 0) continue;
    const shift = -windowIndex * 360;
    for (const component of clipped) {
      const normalized = component.map((ring) => closeRing(shiftRingLongitude(ring, shift, true)));
      polygons.push(normalized);
    }
  }
  return polygons;
}

function ringNeedsPolarOrDatelineNormalization(ring: Ring): boolean {
  const open = openRing(ring);
  if (open.length < 3) return false;
  let unwrappedLon = Number(open[0]![0]);
  const startLon = unwrappedLon;
  for (let index = 0; index < open.length; index += 1) {
    const pt = open[index]!;
    const lon = Number(pt[0]);
    const lat = Number(pt[1]);
    if (!Number.isFinite(lon) || !Number.isFinite(lat)) continue;
    if (Math.abs(lat) > MAX_MERCATOR_LAT + RING_EPSILON) return true;
    if (index > 0) {
      const prevLon = Number(open[index - 1]![0]);
      const rawDelta = lon - prevLon;
      if (Math.abs(rawDelta) > 180 && Math.abs(Math.abs(rawDelta) - 360) > RING_EPSILON) {
        return true;
      }
      let nextUnwrapped = lon;
      while (nextUnwrapped - unwrappedLon > 180) nextUnwrapped -= 360;
      while (nextUnwrapped - unwrappedLon < -180) nextUnwrapped += 360;
      unwrappedLon = nextUnwrapped;
    }
  }
  const closingRawDelta = Number(open[0]![0]) - Number(open[open.length - 1]![0]);
  if (Math.abs(closingRawDelta) > 180 && Math.abs(Math.abs(closingRawDelta) - 360) > RING_EPSILON) {
    return true;
  }
  let closingLon = Number(open[0]![0]);
  while (closingLon - unwrappedLon > 180) closingLon -= 360;
  while (closingLon - unwrappedLon < -180) closingLon += 360;
  if (Math.abs(closingLon - startLon) > 180) return true;
  return false;
}

function geometryNeedsPolarOrDatelineNormalization(geometry: Geometry): boolean {
  switch (geometry.type) {
    case "Polygon":
      return geometry.coordinates.some(ringNeedsPolarOrDatelineNormalization);
    case "MultiPolygon":
      return geometry.coordinates.some((poly) => poly.some(ringNeedsPolarOrDatelineNormalization));
    case "GeometryCollection":
      return geometry.geometries.some(geometryNeedsPolarOrDatelineNormalization);
    default:
      return false;
  }
}

/** Splits ±180° polygons into world-local pieces before MapLibre sees them. */
export function unwrapDatelineGeometry(
  geometry: Geometry,
  options?: { clampPolarLatitude?: boolean },
): Geometry {
  const clampPolar = Boolean(options?.clampPolarLatitude);
  switch (geometry.type) {
    case "Polygon": {
      const polygons = splitPolygonAtDateline(geometry.coordinates, options);
      if (!polygons) return geometry;
      return polygons.length === 1 ? { type: "Polygon", coordinates: polygons[0]! } : { type: "MultiPolygon", coordinates: polygons };
    }
    case "MultiPolygon": {
      const polygons = geometry.coordinates.flatMap((polygon) => splitPolygonAtDateline(polygon, options) ?? []);
      return { type: "MultiPolygon", coordinates: polygons };
    }
    case "GeometryCollection":
      return {
        type: "GeometryCollection",
        geometries: geometry.geometries.map((child) => unwrapDatelineGeometry(child, options)),
      };
    case "LineString":
      return { type: "LineString", coordinates: unwrapRing(geometry.coordinates, false, clampPolar) };
    case "MultiLineString":
      return {
        type: "MultiLineString",
        coordinates: geometry.coordinates.map((ring) => unwrapRing(ring, false, clampPolar)),
      };
    default:
      return geometry;
  }
}

function footprintFor(scene: SceneRow): Geometry | null {
  const geometry = sceneFootprintRenderModel(scene.footprint_geojson)?.geojson as Geometry | undefined
    ?? geometryOf(scene.footprint_geojson, scene.footprint_bbox);
  return geometry ? unwrapDatelineGeometry(geometry) : null;
}

/** Canonical WGS84 layer projection shared by both map renderers. */
export function buildGlobeLayers(input: {
  /** Validated continuous WGS84 copies for the flat map, already placed in the AOI world. */
  preserveWorldCopy?: boolean;
  aoiGeometry?: Json | null;
  aoiBbox?: Bbox | null;
  scenes: readonly SceneRow[];
  selectedSceneId?: string | null;
  hoveredSceneId?: string | null;
  images?: readonly GlobeRasterOverlay[];
  externalVectors?: readonly GlobeExternalVectorLayer[];
  geeRasterLayers?: readonly GlobeGeeRasterLayer[];
  geeVectorLayers?: readonly { id: string; title?: string; geojson: unknown; opacity: number }[];
  extraVectorLayers?: readonly GlobeExtraVectorLayer[];
  localPmTiles?: GlobeLocalPmTilesLayer | null;
  swipe?: GlobeSwipeSpec | null;
  aoiVisible?: boolean;
  scenesVisible?: boolean;
  aoiOpacity?: number;
  scenesOpacity?: number;
  /** Overrides per-scene orbit/optical color when multi-source mode is active so capsule dot, map footprints, and legend match 1:1. */
  activeBatchColor?: string | null;
}): GlobeLayers {
  const aoiGeometry = geometryOf(input.aoiGeometry, input.aoiBbox);
  const displayAoiGeometry = aoiGeometry && !input.preserveWorldCopy ? unwrapDatelineGeometry(aoiGeometry) : aoiGeometry;
  const activeColorOverride =
    typeof input.activeBatchColor === "string" && input.activeBatchColor.trim().length > 0
      ? input.activeBatchColor.trim()
      : null;
  const sceneFeatures = input.scenes.flatMap((scene) => {
    let geometry = input.preserveWorldCopy
      ? geometryOf(scene.footprint_geojson, scene.footprint_bbox)
      : footprintFor(scene);
    if (geometry && input.preserveWorldCopy && geometryNeedsPolarOrDatelineNormalization(geometry)) {
      geometry = unwrapDatelineGeometry(geometry, { clampPolarLatitude: true });
    }
    if (!geometry) return [];
    const id = sceneProductKey(scene);
    const color = activeColorOverride ?? sceneFootprintColor(scene);
    const isGeneral = !activeColorOverride && !isOpticalScene(scene) && color === MAP_GENERAL_FOOTPRINT_COLOR;
    return [{
      type: "Feature" as const,
      id,
      geometry,
      properties: {
        sceneId: id,
        sceneLabel: scene.scene_id,
        selected: id === input.selectedSceneId,
        hovered: id === input.hoveredSceneId,
        color,
        isGeneral,
        isContinentalPass: isContinentalPassSpan(scene),
        bbox: (() => {
          const fb = scene.footprint_bbox;
          if (
            fb &&
            [fb.west, fb.south, fb.east, fb.north].every(Number.isFinite) &&
            fb.south < fb.north &&
            fb.west !== fb.east
          ) {
            return [fb.west, fb.south, fb.east, fb.north];
          }
          return null;
        })(),
      },
    }];
  });
  return {
    aoi: collection(displayAoiGeometry ? [{
      type: "Feature", geometry: displayAoiGeometry, properties: { kind: "aoi" },
    }] : []),
    scenes: collection(sceneFeatures),
    selectedScenes: collection(sceneFeatures.filter((feature) => feature.properties.selected)),
    images: (input.images ?? []).filter((image) => validBbox(image.bbox) && Boolean(image.url || image.tileUrlTemplate)),
    externalVectors: input.externalVectors ?? [],
    geeRasterLayers: input.geeRasterLayers ?? [],
    geeVectorLayers: input.geeVectorLayers ?? [],
    extraVectorLayers: input.extraVectorLayers ?? [],
    localPmTiles: input.localPmTiles ?? null,
    swipe: input.swipe ?? null,
    aoiVisible: input.aoiVisible ?? true,
    scenesVisible: input.scenesVisible ?? true,
    aoiOpacity: input.aoiOpacity,
    scenesOpacity: input.scenesOpacity,
  };
}

export const DEFAULT_QUICKLOOK_OVERLAY_OPACITY = 0.85;
export const MAX_QUICKLOOK_LON_SPAN_DEG = 60;
export const MAX_QUICKLOOK_LAT_SPAN_DEG = 60;

/**
 * Guards static single-scene quicklook / preview raster overlays against
 * antimeridian-wrapped (`west >= east` or `[-179, +179]`) or globe-spanning
 * bounding boxes that would otherwise stretch across the entire map.
 */
export function isSafeQuicklookOverlayBbox(bbox: Bbox | null | undefined): bbox is Bbox {
  if (!bbox) return false;
  if (![bbox.west, bbox.south, bbox.east, bbox.north].every(Number.isFinite)) return false;
  if (bbox.west < -540 || bbox.east > 540 || bbox.south < -90 || bbox.north > 90) return false;
  if (bbox.west >= bbox.east || bbox.south >= bbox.north) return false;
  if (bbox.east - bbox.west > MAX_QUICKLOOK_LON_SPAN_DEG) return false;
  if (bbox.north - bbox.south > MAX_QUICKLOOK_LAT_SPAN_DEG) return false;
  return true;
}

export function imageCoordinates(bbox: Bbox): Position[][] {
  const north = clampMercatorLatitude(bbox.north);
  const south = clampMercatorLatitude(bbox.south);
  return [[
    [bbox.west, north], [bbox.east, north], [bbox.east, south],
    [bbox.west, south],
  ]];
}
