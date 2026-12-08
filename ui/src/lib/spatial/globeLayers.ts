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
  opacity?: number;
};

export type GlobeLayers = {
  aoi: FeatureCollection;
  scenes: FeatureCollection;
  selectedScenes: FeatureCollection;
  images: GlobeRasterOverlay[];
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

function footprintFor(scene: SceneRow): Geometry | null {
  return sceneFootprintRenderModel(scene.footprint_geojson)?.geojson as Geometry | undefined
    ?? geometryOf(scene.footprint_geojson, scene.footprint_bbox);
}

/** Canonical WGS84 layer projection shared by both map renderers. */
export function buildGlobeLayers(input: {
  aoiGeometry?: Json | null;
  aoiBbox?: Bbox | null;
  scenes: readonly SceneRow[];
  selectedSceneId?: string | null;
  hoveredSceneId?: string | null;
  images?: readonly GlobeRasterOverlay[];
  aoiOpacity?: number;
  scenesOpacity?: number;
}): GlobeLayers {
  const aoiGeometry = geometryOf(input.aoiGeometry, input.aoiBbox);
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
    aoi: collection(aoiGeometry ? [{
      type: "Feature", geometry: aoiGeometry, properties: { kind: "aoi" },
    }] : []),
    scenes: collection(sceneFeatures),
    selectedScenes: collection(sceneFeatures.filter((feature) => feature.properties.selected)),
    images: (input.images ?? []).filter((image) => validBbox(image.bbox) && Boolean(image.url || image.tileUrlTemplate)),
    aoiOpacity: input.aoiOpacity,
    scenesOpacity: input.scenesOpacity,
  };
}

export function imageCoordinates(bbox: Bbox): Position[][] {
  return [[
    [bbox.west, bbox.north], [bbox.east, bbox.north], [bbox.east, bbox.south],
    [bbox.west, bbox.south],
  ]];
}
