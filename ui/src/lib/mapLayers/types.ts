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
  | `session:${string}`
  | "agent"
  | (string & {});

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
  | "deck_layer"
  | "hillshade_mdow";

export type MapLayerAnchorSlot =
  | "basemap"
  | "raster_bottom"
  | "raster_top"
  | "swipe_clip"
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
  ringColor?: string;
}

export interface MapLayerContinuousLegend {
  min: number;
  max: number;
  unit?: string;
  palette: string[];
  colormapId?: string | null;
  zeroAnchored?: boolean;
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

/**
 * Raster blend mode for deformation overlays composited over a terrain
 * hillshade basemap. `multiply` darkens the deformation raster against the
 * MDOW shading so valley ridges read clearly through the color ramp.
 */
export type MapLayerBlendMode = "normal" | "multiply";

export interface MapLayerStyle {
  opacity: number;
  visible: boolean;
  /** Raster blend mode used when compositing over the terrain hillshade. */
  blendMode?: MapLayerBlendMode;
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

/**
 * Multi-Directional Oblique Weighting (MDOW) hillshade basemap spec.
 *
 * Follows Mark (1992): four illumination azimuths weighted by slope aspect,
 * composited into a single 8-bit grayscale WebMercator overlay placed directly
 * beneath deformation rasters so Multiply blending reads terrain structure
 * cleanly.
 */
export interface HillshadeMdowRenderSpec {
  renderKind: "hillshade_mdow";
  imageUrl: string;
  bounds: BboxTuple;
  coordinates?: [[number, number], [number, number], [number, number], [number, number]];
  /** Illumination azimuths in degrees (default [225, 270, 315, 360]). */
  azimuths?: number[];
  /** Sun altitude in degrees (default 35). */
  altitudeDeg?: number;
  /** Vertical exaggeration applied to the DEM before shading. */
  zFactor?: number;
}

export type MapLayerRenderSpec =
  | RasterTilesRenderSpec
  | RasterImageRenderSpec
  | VectorGeoJsonRenderSpec
  | DeckLayerRenderSpec
  | HillshadeMdowRenderSpec;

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
  colormapId?: string | null;
  stretchVmin?: number | null;
  stretchVmax?: number | null;
  zeroAnchored?: boolean;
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
  colormapId?: string | null;
  stretchVmin?: number | null;
  stretchVmax?: number | null;
  zeroAnchored?: boolean;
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
  /** Study-area empirical preset that produced this deck layer. */
  presetId?: string;
  /** Reference point used for deformation sign convention (lat, lon). */
  referenceLatLon?: [number, number];
  /** Symmetric colormap ceiling in mm/yr for balanced red-blue ramps. */
  colormapSymmetricMaxMmYr?: number;
  /** Canonical Crameri v8.0.1 colormap identifier synced from overlay controls. */
  colormapId?: string;
  /** Active stretch mode (`auto` | `symmetric` | `asymmetric`). */
  stretchMode?: "auto" | "symmetric" | "asymmetric";
  /** Active lower bound in mm/yr for asymmetric/symmetric stretch metadata. */
  stretchVmin?: number | null;
  /** Active upper bound in mm/yr for asymmetric/symmetric stretch metadata. */
  stretchVmax?: number | null;
  /** MintPy workspace backing this deck layer (for time-series probes). */
  mintpyWorkspaceDir?: string;
}

export type MapLayerRecord =
  | LocalFileLayerRecord
  | GeeCloudLayerRecord
  | GeoComputeLayerRecord
  | CatalogOverlayLayerRecord
  | InsarDeckLayerRecord;

type MapLayerInputOptionalFields =
  | "anchorSlot"
  | "status"
  | "style"
  | "visible"
  | "opacity"
  | "pinned"
  | "removable"
  | "reorderable"
  | "swipeEligible"
  | "legend";

type MapLayerInputVariant<T extends MapLayerRecordBase> =
  Omit<T, "workspaceId" | "zIndex" | "provenance" | MapLayerInputOptionalFields> &
    Partial<Pick<T, MapLayerInputOptionalFields>> & {
      provenance?: Partial<MapLayerProvenance>;
    };

export type MapLayerInput =
  | MapLayerInputVariant<LocalFileLayerRecord>
  | MapLayerInputVariant<GeeCloudLayerRecord>
  | MapLayerInputVariant<GeoComputeLayerRecord>
  | MapLayerInputVariant<CatalogOverlayLayerRecord>
  | MapLayerInputVariant<InsarDeckLayerRecord>;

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
  renderSpec?: MapLayerRenderSpec;
  colormapId?: string | null;
  stretchMode?: "auto" | "symmetric" | "asymmetric";
  stretchVmin?: number | null;
  stretchVmax?: number | null;
  zeroAnchored?: boolean;
  colormapSymmetricMaxMmYr?: number;
  referenceLatLon?: [number, number];
};
