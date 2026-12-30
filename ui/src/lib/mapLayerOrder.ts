/**
 * @deprecated Legacy Leaflet pane z-index constants.
 * New MapLibre GL JS layers MUST use the 8-anchor stack in
 * `ui/src/lib/spatial/mapLayerAnchors.ts` and `MapLayerReconciler`
 * (`ui/src/lib/spatial/mapLayerReconciler.ts`).
 */
export const MAP_TILE_Z_INDEX = {
  base: 0,
  imageAnnotation: 10,
  terrainAnnotation: 15,
  vectorAnnotation: 20,
  preview: 30,
} as const;

export const MAP_PREVIEW_PANE_Z_INDEX = 620;
/** Keep AOI fill/boundary above base previews (620..622) yet strictly below scene footprints (625/627). */
export const MAP_AOI_BOUNDARY_PANE_Z_INDEX = MAP_PREVIEW_PANE_Z_INDEX + 4;
export const MAP_SCENE_FOOTPRINTS_PANE_Z_INDEX = MAP_PREVIEW_PANE_Z_INDEX + 5;

export type AnnotationOverlayPreference = {
  image: boolean;
  vector: boolean;
  terrain: boolean;
  boundary?: boolean;
};

export function effectiveAnnotationOverlays(
  preference: AnnotationOverlayPreference,
  baseLayerContainsLabels: boolean,
): AnnotationOverlayPreference {
  if (!baseLayerContainsLabels) return { ...preference };
  return {
    image: false,
    vector: false,
    terrain: false,
    ...(preference.boundary !== undefined ? { boundary: preference.boundary } : {}),
  };
}

export type MapSummaryBbox = {
  west: number;
  east: number;
  south: number;
  north: number;
  crs?: string;
};

function isUsableSummaryBbox(value: MapSummaryBbox | null | undefined): value is MapSummaryBbox {
  return Boolean(
    value &&
      Number.isFinite(value.west) &&
      Number.isFinite(value.east) &&
      Number.isFinite(value.south) &&
      Number.isFinite(value.north) &&
      value.west < value.east &&
      value.south < value.north,
  );
}

export function mapSummaryBbox<T extends MapSummaryBbox>(
  mapFocus: T,
  aoiBbox: T | null | undefined,
): T {
  return isUsableSummaryBbox(aoiBbox) ? aoiBbox : mapFocus;
}
