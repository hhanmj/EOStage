/**
 * EOStage v0.2.0 — Unified Map Layer Manager (`unifiedMapLayerStore`) Domain Types.
 *
 * Pure framework-agnostic types (zero React, DOM, or MapLibre runtime imports)
 * defining the 8-variant `LayerOrigin` union, 8-variant `LayerRenderKind` union,
 * 6-group panel taxonomy, 9-anchor deterministic stack, workspace snapshots,
 * and v2 persistence schema.
 */

export type MapWorkspaceId =
  | "manual"
  | "agent:draft"
  | `agent:${string}`
  | `insar:${string}`
  | `session:${string}`
  | "agent"
  | (string & {});

/** WGS84 bounding box tuple: [west, south, east, north]. */
export type BboxTuple = [number, number, number, number];

export const UNIFIED_ANCHOR_BASEMAP = "eostage-anchor-basemap" as const;
export const UNIFIED_ANCHOR_RASTER_BOTTOM = "eostage-anchor-raster-bottom" as const;
export const UNIFIED_ANCHOR_RASTER_TOP = "eostage-anchor-raster-top" as const;
export const UNIFIED_ANCHOR_SWIPE_CLIP = "eostage-anchor-swipe-clip" as const;
export const UNIFIED_ANCHOR_PLACE_LABELS = "eostage-anchor-place-labels" as const;
export const UNIFIED_ANCHOR_CATALOG_FOOTPRINTS = "eostage-anchor-catalog-footprints" as const;
export const UNIFIED_ANCHOR_VECTOR_TOP = "eostage-anchor-vector-top" as const;
export const UNIFIED_ANCHOR_DECK_TOP = "eostage-anchor-deck-top" as const;
export const UNIFIED_ANCHOR_AOI_TOP = "eostage-anchor-aoi-top" as const;

export const UNIFIED_MAP_LAYER_ANCHOR_IDS = [
  UNIFIED_ANCHOR_BASEMAP,
  UNIFIED_ANCHOR_RASTER_BOTTOM,
  UNIFIED_ANCHOR_RASTER_TOP,
  UNIFIED_ANCHOR_SWIPE_CLIP,
  UNIFIED_ANCHOR_PLACE_LABELS,
  UNIFIED_ANCHOR_CATALOG_FOOTPRINTS,
  UNIFIED_ANCHOR_VECTOR_TOP,
  UNIFIED_ANCHOR_DECK_TOP,
  UNIFIED_ANCHOR_AOI_TOP,
] as const;

export type MapLayerAnchorId = (typeof UNIFIED_MAP_LAYER_ANCHOR_IDS)[number];

export const LAYER_ORIGINS = [
  "local_file",
  "search_footprint",
  "xyz_basemap",
  "gee_cloud",
  "geo_compute",
  "open_science",
  "insar_product",
  "aoi_boundary",
] as const;

export type LayerOrigin = (typeof LAYER_ORIGINS)[number];

export const LAYER_RENDER_KINDS = [
  "xyz_tile",
  "cog_image",
  "hillshade_mdow",
  "geojson_vector",
  "pmtiles_vector",
  "deck_overlay",
  "aoi_outline",
  "terrain_dem",
] as const;

export type LayerRenderKind = (typeof LAYER_RENDER_KINDS)[number];

export const LAYER_GROUP_IDS = [
  "aoi",
  "vectors_top",
  "search_footprints",
  "rasters",
  "terrain_relief",
  "basemap",
] as const;

export type LayerGroupId = (typeof LAYER_GROUP_IDS)[number];

export type LayerBlendMode = "normal" | "multiply";

export type LayerStretchMode =
  | "linear"
  | "percentile_2_98"
  | "std_2"
  | "symmetric_zero"
  | "auto"
  | "symmetric"
  | "asymmetric";

export type LayerHydrationStatus = "ready" | "pending_reattach" | "loading" | "error";

export type LayerFileFormat =
  | "geotiff"
  | "cog"
  | "shapefile"
  | "kml"
  | "kmz"
  | "geojson"
  | "gpkg"
  | "pmtiles"
  | "xyz"
  | "insar";

export interface LayerLegendEntry {
  label: string;
  color: string;
  value?: number;
}

export interface LayerLegendSpec {
  title?: string;
  unit?: string;
  minLabel?: string;
  maxLabel?: string;
  min?: number;
  max?: number;
  palette?: string[];
  zeroAnchored?: boolean;
  entries?: LayerLegendEntry[];
  gradientCss?: string;
  note?: string;
}

export interface LayerStyleSpec {
  visible: boolean;
  /** Clamped [0, 1]. */
  opacity: number;
  blendMode: LayerBlendMode;
  colormapId?: string;
  stretchMode?: LayerStretchMode;
  stretchVmin?: number;
  stretchVmax?: number;
  nodataValue?: number;
  /** InSAR reference point [lat, lon] for relative LOS/velocity. */
  referenceLatLon?: [number, number];
  strokeColor?: string;
  strokeWidth?: number;
  fillColor?: string;
  fillOpacity?: number;
  pointRadius?: number;
  legend?: LayerLegendSpec;
}

export interface LayerProvenance {
  filePath?: string;
  jobId?: string;
  datasetId?: string;
  sceneId?: string;
  artifactId?: string;
  sourceUrl?: string;
  fileFormat?: LayerFileFormat;
  operation?: string;
  insarProjectId?: string;
  mintpyWorkspaceDir?: string;
  agentSessionId?: string;
  agentRunId?: string;
  /** Monotonic agent event sequence enabling deterministic turn-revert rollback. */
  agentTurnSeq?: number;
  /** Provenance when pushed via external MCP map-layer-load bridge. */
  mcpToolName?: string;
}

export interface XyzTilePayload {
  renderKind: "xyz_tile";
  tileUrlTemplate: string;
  tileSize?: number;
  minZoom?: number;
  maxZoom?: number;
  attribution?: string;
  bounds?: BboxTuple;
  previewDataUrl?: string;
  isPlaceLabels?: boolean;
}

export interface CogImagePayload {
  renderKind: "cog_image";
  imageUrl?: string;
  tileUrlTemplate?: string;
  bounds: BboxTuple;
  coordinates?: [[number, number], [number, number], [number, number], [number, number]];
  crs?: string;
}

export interface HillshadeMdowPayload {
  renderKind: "hillshade_mdow";
  imageUrl?: string;
  tileUrlTemplate?: string;
  bounds?: BboxTuple;
  coordinates?: [[number, number], [number, number], [number, number], [number, number]];
  azimuths?: number[];
  altitudeDeg?: number;
  zFactor?: number;
}

export interface GeoJsonVectorPayload {
  renderKind: "geojson_vector";
  data?: Record<string, unknown> | null;
  aoiGeometry?: Record<string, unknown> | null;
  aoiGeometryDeferred?: boolean;
  featureCount?: number;
  fields?: string[];
  displayField?: string;
  selectedFeatureId?: string | null;
}

export interface PmTilesVectorPayload {
  renderKind: "pmtiles_vector";
  pmtilesUrl: string;
  sourceLayer?: string;
  bounds?: BboxTuple;
  minZoom?: number;
  maxZoom?: number;
}

export interface DeckOverlayPayload {
  renderKind: "deck_overlay";
  deckLayerId: string;
  deckLayerType: string;
  deckProps: Record<string, unknown>;
}

export interface AoiOutlinePayload {
  renderKind: "aoi_outline";
  geojson?: Record<string, unknown> | null;
  bbox?: BboxTuple;
  promoteSelectedFootprintAboveAoi?: boolean;
}

export interface TerrainDemPayload {
  renderKind: "terrain_dem";
  demUrlTemplate: string;
  encoding?: "terrarium" | "mapbox";
  exaggeration?: number;
  tileSize?: number;
  maxZoom?: number;
}

export type LayerRenderPayload =
  | XyzTilePayload
  | CogImagePayload
  | HillshadeMdowPayload
  | GeoJsonVectorPayload
  | PmTilesVectorPayload
  | DeckOverlayPayload
  | AoiOutlinePayload
  | TerrainDemPayload;

export interface UnifiedMapLayer {
  /** Canonical prefix-free ID (never `gee:`-prefixed). */
  id: string;
  workspaceId: MapWorkspaceId;
  origin: LayerOrigin;
  renderKind: LayerRenderKind;
  groupId: LayerGroupId;
  /** Deterministic MapLibre anchor ceiling. */
  zSlot: MapLayerAnchorId;
  title: string;
  subtitle?: string;
  /** Survives `clearUnpinnedLayers()`. */
  pinned: boolean;
  /** False for system basemap or primary AOI slot. */
  removable: boolean;
  /** True within compatible `zSlot` / `groupId`. */
  reorderable: boolean;
  /** True for raster/imagery layers eligible for side-by-side swipe compare. */
  swipeEligible: boolean;
  hydrationStatus: LayerHydrationStatus;
  errorMessage?: string;
  bbox?: BboxTuple;
  style: LayerStyleSpec;
  provenance: LayerProvenance;
  payload: LayerRenderPayload;
  metadata?: Record<string, unknown>;
  createdAt: number;
  updatedAt: number;
}

export interface UnifiedMapLayerInput {
  id: string;
  origin: LayerOrigin;
  renderKind: LayerRenderKind;
  title: string;
  subtitle?: string;
  groupId?: LayerGroupId;
  zSlot?: MapLayerAnchorId;
  pinned?: boolean;
  removable?: boolean;
  reorderable?: boolean;
  swipeEligible?: boolean;
  hydrationStatus?: LayerHydrationStatus;
  errorMessage?: string;
  bbox?: BboxTuple;
  style?: Partial<LayerStyleSpec>;
  provenance?: Partial<LayerProvenance>;
  payload: LayerRenderPayload;
  metadata?: Record<string, unknown>;
  createdAt?: number;
  updatedAt?: number;
}

export interface LayerColormapPatch {
  colormapId?: string;
  stretchMode?: LayerStretchMode;
  stretchVmin?: number;
  stretchVmax?: number;
  nodataValue?: number;
}

export interface LayerMetaPatch {
  title?: string;
  subtitle?: string;
  pinned?: boolean;
  removable?: boolean;
  reorderable?: boolean;
  swipeEligible?: boolean;
  hydrationStatus?: LayerHydrationStatus;
  errorMessage?: string;
  bbox?: BboxTuple;
  provenance?: Partial<LayerProvenance>;
  payload?: LayerRenderPayload;
  metadata?: Record<string, unknown>;
}

export interface SwipeState {
  active: boolean;
  leftLayerId: string | null;
  rightLayerId: string | null;
  /** Clamped [0.02, 0.98], default 0.5. */
  splitRatio: number;
}

export interface ViewportCommand {
  nonce: number;
  bbox: BboxTuple;
  layerId: string | null;
}

export interface UnifiedWorkspaceSnapshot {
  workspaceId: MapWorkspaceId;
  /** Top-to-bottom display order (index 0 = topmost layer). */
  orderedLayerIds: string[];
  layersById: Record<string, UnifiedMapLayer>;
  groupVisible: Record<LayerGroupId, boolean>;
  groupCollapsed: Record<LayerGroupId, boolean>;
  swipe: SwipeState;
  inspectedLayerId: string | null;
  probeLayerId: string | null;
  viewportCommand: ViewportCommand | null;
  revision: number;
}

export interface UnifiedMapLayerStoreSnapshot {
  schemaVersion: 2;
  version: number;
  workspaces: Record<string, UnifiedWorkspaceSnapshot>;
}

export interface PersistedLayerRecord {
  id: string;
  origin: LayerOrigin;
  renderKind: LayerRenderKind;
  groupId: LayerGroupId;
  zSlot: MapLayerAnchorId;
  title: string;
  subtitle?: string;
  pinned: boolean;
  removable: boolean;
  reorderable: boolean;
  swipeEligible: boolean;
  requiresReattach?: boolean;
  bbox?: BboxTuple;
  style: LayerStyleSpec;
  provenance: LayerProvenance;
  payload: LayerRenderPayload;
  metadata?: Record<string, unknown>;
  createdAt: number;
  updatedAt: number;
}

export interface PersistedWorkspaceStateV2 {
  orderedLayerIds: string[];
  layers: PersistedLayerRecord[];
  groupVisible: Record<LayerGroupId, boolean>;
  groupCollapsed: Record<LayerGroupId, boolean>;
  swipe: SwipeState;
}

export interface PersistedUnifiedLayerStateV2 {
  schemaVersion: 2;
  savedAt: number;
  workspaces: Record<string, PersistedWorkspaceStateV2>;
}
