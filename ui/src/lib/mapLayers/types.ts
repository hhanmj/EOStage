/**
 * v0.2.0 Unified Map Layer Management System — Core Domain Types.
 *
 * Single source of truth types shared by MapLayerRegistry, MapLayerReconciler,
 * legacy adapters, and map UI panels.
 */

export type MapWorkspaceId =
  | "manual"
  | "agent:draft"
  | `agent:${string}`
  | `insar:${string}`
  | "agent";

export type MapLayerSourceKind =
  | "local_file"
  | "gee_cloud"
  | "geo_compute"
  | "catalog_overlay"
  | "insar_deck";

export type MapLayerRenderKind =
  | "raster_tiles"
  | "raster_image"
  | "vector_geojson"
  | "deck_layer";

export type MapLayerAnchorSlot =
  | "basemap"
  | "raster_bottom"
  | "raster_top"
  | "place_labels"
  | "catalog_footprints"
  | "vector_top"
  | "deck_top"
  | "aoi_top";

export type MapLayerStatus = "ready" | "loading" | "error";

export type BboxTuple = [number, number, number, number];

export interface MapLayerLegendItem {
  label: string;
  color: string;
}

export interface MapLayerContinuousLegend {
  min: number;
  max: number;
  unit?: string;
  palette: string[];
}

export interface MapLayerLegend {
  items?: MapLayerLegendItem[];
  continuous?: MapLayerContinuousLegend;
  note?: string;
}

export interface MapLayerProvenance {
  agentSessionId?: string | null;
  agentRunId?: string | null;
  agentTurnSeq?: number | null;
  toolName?: string | null;
  localPath?: string | null;
  artifactId?: string | null;
  sceneId?: string | null;
  datasetId?: string | null;
  operation?: string | null;
  insarProjectId?: string | null;
  createdAt: number;
}

export interface MapLayerStyle {
  opacity: number;
  visible: boolean;
  vectorFillColor?: string;
  vectorStrokeColor?: string;
  vectorStrokeWidth?: number;
  vectorFillOpacity?: number;
  vectorPointRadius?: number;
  visMin?: number;
  visMax?: number;
  palette?: string[];
}

export interface RasterTilesRenderSpec {
  renderKind: "raster_tiles";
  tileUrlTemplate: string;
  previewDataUrl?: string | null;
  tileSize?: number;
  minZoom?: number;
  maxZoom?: number;
  attribution?: string;
  bounds?: BboxTuple | null;
}

export interface RasterImageRenderSpec {
  renderKind: "raster_image";
  imageUrl: string;
  bounds: BboxTuple;
  coordinates?: [[number, number], [number, number], [number, number], [number, number]];
}

export interface VectorGeoJsonRenderSpec {
  renderKind: "vector_geojson";
  data: Record<string, unknown>;
  aoiGeometry?: Record<string, unknown> | null;
  aoiGeometryDeferred?: boolean;
  featureCount?: number | null;
  fields?: string[];
  displayField?: string | null;
}

export interface DeckLayerRenderSpec {
  renderKind: "deck_layer";
  deckLayerId: string;
  deckLayerType: string;
  deckProps: Record<string, unknown>;
}

export type MapLayerRenderSpec =
  | RasterTilesRenderSpec
  | RasterImageRenderSpec
  | VectorGeoJsonRenderSpec
  | DeckLayerRenderSpec;

export interface MapLayerRecordBase {
  id: string;
  workspaceId: MapWorkspaceId;
  title: string;
  subtitle?: string;
  renderKind: MapLayerRenderKind;
  renderSpec: MapLayerRenderSpec;
  anchorSlot: MapLayerAnchorSlot;
  bbox: BboxTuple | null;
  visible: boolean;
  opacity: number;
  pinned: boolean;
  removable: boolean;
  reorderable: boolean;
  swipeEligible: boolean;
  zIndex: number;
  status: MapLayerStatus;
  error?: string | null;
  legend: MapLayerLegend;
  provenance: MapLayerProvenance;
  style: MapLayerStyle;
  metadata?: Record<string, unknown>;
}

export interface LocalFileLayerRecord extends MapLayerRecordBase {
  sourceKind: "local_file";
  localSubkind: "local_raster" | "local_vector";
  localPath: string | null;
  crs?: string | null;
}

export interface GeeCloudLayerRecord extends MapLayerRecordBase {
  sourceKind: "gee_cloud";
  datasetId: string;
  operation: string;
  unit: string;
  stats?: Record<string, unknown> | null;
}

export interface GeoComputeLayerRecord extends MapLayerRecordBase {
  sourceKind: "geo_compute";
  operation: string;
  outputPath?: string | null;
  stats?: Record<string, unknown> | null;
}

export interface CatalogOverlayLayerRecord extends MapLayerRecordBase {
  sourceKind: "catalog_overlay";
  sceneId?: string | null;
  collectionId?: string | null;
}

export interface InsarDeckLayerRecord extends MapLayerRecordBase {
  sourceKind: "insar_deck";
  insarProjectId: string;
  productKind?: string;
}

export type MapLayerRecord =
  | LocalFileLayerRecord
  | GeeCloudLayerRecord
  | GeoComputeLayerRecord
  | CatalogOverlayLayerRecord
  | InsarDeckLayerRecord;

export type MapLayerInput =
  | (Omit<LocalFileLayerRecord, "workspaceId" | "anchorSlot" | "zIndex" | "status" | "style" | "provenance" | "visible" | "opacity" | "pinned" | "removable" | "reorderable" | "swipeEligible" | "legend"> &
      Partial<Pick<LocalFileLayerRecord, "anchorSlot" | "status" | "style" | "provenance" | "visible" | "opacity" | "pinned" | "removable" | "reorderable" | "swipeEligible" | "legend">>)
  | (Omit<GeeCloudLayerRecord, "workspaceId" | "anchorSlot" | "zIndex" | "status" | "style" | "provenance" | "visible" | "opacity" | "pinned" | "removable" | "reorderable" | "swipeEligible" | "legend"> &
      Partial<Pick<GeeCloudLayerRecord, "anchorSlot" | "status" | "style" | "provenance" | "visible" | "opacity" | "pinned" | "removable" | "reorderable" | "swipeEligible" | "legend">>)
  | (Omit<GeoComputeLayerRecord, "workspaceId" | "anchorSlot" | "zIndex" | "status" | "style" | "provenance" | "visible" | "opacity" | "pinned" | "removable" | "reorderable" | "swipeEligible" | "legend"> &
      Partial<Pick<GeoComputeLayerRecord, "anchorSlot" | "status" | "style" | "provenance" | "visible" | "opacity" | "pinned" | "removable" | "reorderable" | "swipeEligible" | "legend">>)
  | (Omit<CatalogOverlayLayerRecord, "workspaceId" | "anchorSlot" | "zIndex" | "status" | "style" | "provenance" | "visible" | "opacity" | "pinned" | "removable" | "reorderable" | "swipeEligible" | "legend"> &
      Partial<Pick<CatalogOverlayLayerRecord, "anchorSlot" | "status" | "style" | "provenance" | "visible" | "opacity" | "pinned" | "removable" | "reorderable" | "swipeEligible" | "legend">>)
  | (Omit<InsarDeckLayerRecord, "workspaceId" | "anchorSlot" | "zIndex" | "status" | "style" | "provenance" | "visible" | "opacity" | "pinned" | "removable" | "reorderable" | "swipeEligible" | "legend"> &
      Partial<Pick<InsarDeckLayerRecord, "anchorSlot" | "status" | "style" | "provenance" | "visible" | "opacity" | "pinned" | "removable" | "reorderable" | "swipeEligible" | "legend">>);

export interface MapWorkspaceSwipeState {
  enabled: boolean;
  leftLayerId: string | null;
  rightLayerId: string | null;
  positionPct: number;
}

export interface MapWorkspaceZoomCommand {
  nonce: number;
  layerId: string | null;
  bbox: BboxTuple;
}

export interface MapWorkspaceRegistryBucket {
  workspaceId: MapWorkspaceId;
  /** Top-to-bottom display order (index 0 = topmost layer). */
  order: string[];
  layersById: Record<string, MapLayerRecord>;
  swipe: MapWorkspaceSwipeState;
  inspectedLayerId: string | null;
  probeLayerId: string | null;
  zoomCommand: MapWorkspaceZoomCommand | null;
}

export interface MapLayerRegistrySnapshot {
  version: number;
  workspaces: Record<string, MapWorkspaceRegistryBucket>;
}

export type MapLayerUpdatePatch = Partial<
  Pick<
    MapLayerRecordBase,
    | "title"
    | "subtitle"
    | "visible"
    | "opacity"
    | "pinned"
    | "status"
    | "error"
    | "legend"
    | "bbox"
    | "metadata"
  >
> & {
  style?: Partial<MapLayerStyle>;
};
