import type { Feature, FeatureCollection, Geometry, Position } from "geojson";
import type { Bbox, Json, SceneRow } from "../bridge.ts";
import { sceneProductKey } from "../sarProduct.ts";
import { sceneFootprintRenderModel } from "../sceneFootprint.ts";

export type GlobeRasterOverlay = {
  id: string;
  bbox: Bbox;
  url?: string | null;
  tileUrlTemplate?: string | null;
  maxZoom?: number;
  attribution?: string;
};

export type GlobeLayers = {
  aoi: FeatureCollection;
  scenes: FeatureCollection;
  selectedScenes: FeatureCollection;
  images: GlobeRasterOverlay[];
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

function ringAreaAbs(open: Ring): number {
  if (open.length < 3) return 0;
  let area2 = 0;
  for (let index = 0; index < open.length; index += 1) {
    const a = open[index]!;
    const b = open[(index + 1) % open.length]!;
    area2 += Number(a[0]) * Number(b[1]) - Number(b[0]) * Number(a[1]);
  }
  return Math.abs(area2) * 0.5;
}

function closeRing(ring: Ring): Ring {
  if (ring.length < 3) return ring;
  const first = ring[0]!;
  const last = ring[ring.length - 1]!;
  return samePosition2D(first, last) ? ring : [...ring, [...first]];
}

function unwrapRing(ring: Ring, shouldClose = true): Ring {
  const source = shouldClose ? openRing(ring) : ring;
  if (source.length === 0) return [];
  const result: Ring = [[...source[0]!]];
  for (let index = 1; index < source.length; index += 1) {
    const previous = result[index - 1]!;
    const point = source[index]!;
    let longitude = Number(point[0]);
    while (longitude - Number(previous[0]) > 180) longitude -= 360;
    while (longitude - Number(previous[0]) < -180) longitude += 360;
    result.push([longitude, ...point.slice(1)]);
  }
  return shouldClose ? closeRing(result) : result;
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

function clipOpenRingHalfPlane(open: Ring, boundaryX: number, keepSide: "gte" | "lte"): Ring {
  if (open.length === 0) return [];
  const isInside = (point: Position) =>
    keepSide === "gte" ? Number(point[0]) >= boundaryX : Number(point[0]) <= boundaryX;
  const output: Ring = [];
  let previous = open[open.length - 1]!;
  let previousInside = isInside(previous);
  for (const current of open) {
    const currentInside = isInside(current);
    if (currentInside !== previousInside) {
      output.push(interpolateLongitudeBoundary(previous, current, boundaryX));
    }
    if (currentInside) output.push([...current]);
    previous = current;
    previousInside = currentInside;
  }
  return dedupeOpenRing(output);
}

function clipRingVertical(ring: Ring, west: number, east: number): Ring | null {
  const open = dedupeOpenRing(openRing(ring));
  if (open.length < 3) return null;
  const clippedWest = clipOpenRingHalfPlane(open, west, "gte");
  if (clippedWest.length < 3) return null;
  const clippedEast = clipOpenRingHalfPlane(clippedWest, east, "lte");
  if (clippedEast.length < 3 || ringAreaAbs(clippedEast) <= RING_EPSILON) return null;
  return closeRing(clippedEast);
}

function splitPolygonAtDateline(coordinates: Position[][]): Position[][][] | null {
  if (!coordinates[0] || coordinates[0]!.length < 3) return null;
  const outer = unwrapRing(coordinates[0]!);
  if (outer.length < 4) return null;
  const outerLongitudes = outer.map((point) => Number(point[0]));
  const outerCenter = (Math.min(...outerLongitudes) + Math.max(...outerLongitudes)) / 2;

  const holes = coordinates.slice(1).flatMap((rawHole) => {
    if (rawHole.length < 3) return [];
    const unwrappedHole = unwrapRing(rawHole);
    if (unwrappedHole.length < 4) return [];
    const holeLongitudes = unwrappedHole.map((point) => Number(point[0]));
    const holeCenter = (Math.min(...holeLongitudes) + Math.max(...holeLongitudes)) / 2;
    const shiftCycles = Math.round((outerCenter - holeCenter) / 360);
    return [shiftCycles === 0 ? unwrappedHole : closeRing(shiftRingLongitude(openRing(unwrappedHole), shiftCycles * 360))];
  });
  const rings = [outer, ...holes];
  const longitudes = rings.flatMap((ring) => ring.map((point) => Number(point[0])));
  const west = Math.min(...longitudes);
  const east = Math.max(...longitudes);
  if (west >= -180 && east <= 180) return [rings];

  const polygons: Position[][][] = [];
  const firstWindow = Math.floor((west + 180) / 360);
  const lastWindow = Math.floor((east + 180) / 360);
  for (let windowIndex = firstWindow; windowIndex <= lastWindow; windowIndex += 1) {
    const windowWest = windowIndex * 360 - 180;
    const windowEast = windowWest + 360;
    const clippedOuter = clipRingVertical(outer, windowWest, windowEast);
    if (!clippedOuter) continue;
    const shift = -windowIndex * 360;
    const normalizedOuter = closeRing(shiftRingLongitude(openRing(clippedOuter), shift, true));
    const normalizedHoles = holes.flatMap((hole) => {
      const clippedHole = clipRingVertical(hole, windowWest, windowEast);
      return clippedHole ? [closeRing(shiftRingLongitude(openRing(clippedHole), shift, true))] : [];
    });
    polygons.push([normalizedOuter, ...normalizedHoles]);
  }
  return polygons.length > 0 ? polygons : null;
}

/** Splits ±180° polygons into world-local pieces before MapLibre sees them. */
export function unwrapDatelineGeometry(geometry: Geometry): Geometry {
  switch (geometry.type) {
    case "Polygon": {
      const polygons = splitPolygonAtDateline(geometry.coordinates);
      if (!polygons) return geometry;
      return polygons.length === 1 ? { type: "Polygon", coordinates: polygons[0]! } : { type: "MultiPolygon", coordinates: polygons };
    }
    case "MultiPolygon": {
      const polygons = geometry.coordinates.flatMap((polygon) => splitPolygonAtDateline(polygon) ?? []);
      return { type: "MultiPolygon", coordinates: polygons };
    }
    case "GeometryCollection":
      return { type: "GeometryCollection", geometries: geometry.geometries.map(unwrapDatelineGeometry) };
    case "LineString":
      return { type: "LineString", coordinates: unwrapRing(geometry.coordinates, false) };
    case "MultiLineString":
      return { type: "MultiLineString", coordinates: geometry.coordinates.map((ring) => unwrapRing(ring, false)) };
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
  aoiGeometry?: Json | null;
  aoiBbox?: Bbox | null;
  scenes: readonly SceneRow[];
  selectedSceneId?: string | null;
  hoveredSceneId?: string | null;
  images?: readonly GlobeRasterOverlay[];
}): GlobeLayers {
  const aoiGeometry = geometryOf(input.aoiGeometry, input.aoiBbox);
  const displayAoiGeometry = aoiGeometry ? unwrapDatelineGeometry(aoiGeometry) : null;
  const sceneFeatures = input.scenes.flatMap((scene) => {
    const geometry = footprintFor(scene);
    if (!geometry) return [];
    const id = sceneProductKey(scene);
    return [{
      type: "Feature" as const,
      id,
      geometry,
      properties: {
        sceneId: id,
        sceneLabel: scene.scene_id,
        selected: id === input.selectedSceneId,
        hovered: id === input.hoveredSceneId,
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
  };
}

export function imageCoordinates(bbox: Bbox): Position[][] {
  return [[
    [bbox.west, bbox.north], [bbox.east, bbox.north], [bbox.east, bbox.south],
    [bbox.west, bbox.south],
  ]];
}
