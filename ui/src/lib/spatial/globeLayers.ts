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

function closeRing(ring: Ring): Ring {
  if (ring.length < 3) return ring;
  const first = ring[0]!;
  const last = ring[ring.length - 1]!;
  return first[0] === last[0] && first[1] === last[1] ? ring : [...ring, [...first]];
}

function unwrapRing(ring: Ring, shouldClose = true): Ring {
  if (ring.length === 0) return ring;
  const result: Ring = [[...ring[0]!]];
  for (let index = 1; index < ring.length; index += 1) {
    const previous = result[index - 1]!;
    const point = ring[index]!;
    let longitude = Number(point[0]);
    while (longitude - Number(previous[0]) > 180) longitude -= 360;
    while (longitude - Number(previous[0]) < -180) longitude += 360;
    result.push([longitude, ...point.slice(1)]);
  }
  return shouldClose ? closeRing(result) : result;
}

function clipRingVertical(ring: Ring, west: number, east: number): Ring {
  if (ring.length === 0) return ring;
  const output: Ring = [];
  let previous = ring[ring.length - 1]!;
  let previousInside = Number(previous[0]) >= west && Number(previous[0]) <= east;
  for (const current of ring) {
    const currentInside = Number(current[0]) >= west && Number(current[0]) <= east;
    if (currentInside !== previousInside) {
      const boundary = currentInside ? west : east;
      const previousX = Number(previous[0]);
      const currentX = Number(current[0]);
      const ratio = currentX === previousX ? 0 : (boundary - previousX) / (currentX - previousX);
      output.push([
        boundary,
        Number(previous[1]) + (Number(current[1]) - Number(previous[1])) * ratio,
        ...current.slice(2),
      ]);
    }
    if (currentInside) output.push([...current]);
    previous = current;
    previousInside = currentInside;
  }
  return closeRing(output);
}

function splitPolygonAtDateline(coordinates: Position[][]): Position[][][] | null {
  if (!coordinates[0] || coordinates[0]!.length < 3) return null;
  const rings = coordinates.map((ring) => unwrapRing(ring));
  const longitudes = rings.flatMap((ring) => ring.map((point) => Number(point[0])));
  const west = Math.min(...longitudes);
  const east = Math.max(...longitudes);
  if (east - west <= 180 && west >= -180 && east <= 180) return [rings];

  const polygons: Position[][][] = [];
  const firstWindow = Math.floor((west + 180) / 360);
  const lastWindow = Math.floor((east + 180) / 360);
  for (let windowIndex = firstWindow; windowIndex <= lastWindow; windowIndex += 1) {
    const windowWest = windowIndex * 360 - 180;
    const windowEast = windowWest + 360;
    const clipped = rings.map((ring) => clipRingVertical(ring, windowWest, windowEast));
    if (clipped[0]!.length < 4) continue;
    const shift = windowIndex * 360;
    const normalized = clipped.map((ring) => closeRing(ring.map((point) => [
      Number(point[0]) - shift,
      ...point.slice(1),
    ])));
    polygons.push(normalized);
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
