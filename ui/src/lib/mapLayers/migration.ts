/**
 * EOStage v0.2.0 — Backward-Compatible Legacy Layer Migration (`migrateLegacyWorkspaceState`).
 *
 * Pure framework-agnostic migration functions (zero React, DOM, or MapLibre imports)
 * that convert legacy `mapLayerStore.ts` (v1), `mapLayerRegistry.ts`, and
 * `geeMapLayerStore` snapshots into the canonical `UnifiedWorkspaceSnapshot` (v2):
 *  - Strips all legacy `gee:` ID prefixes across layer IDs, ordering, swipe, and inspector refs.
 *  - Deduplicates collisions (e.g. `foo` + `gee:foo`) in favor of the richer record.
 *  - Infers the true 8-variant `LayerOrigin` so local files, GeoCompute, Open Science,
 *    and InSAR layers are never mislabeled as `gee_cloud`.
 *  - Safely migrates legacy storage keys into `eostage.unifiedMapLayers.v2` while
 *    leaving legacy keys untouched for safe rollback.
 */

import {
  LAYER_GROUP_IDS,
  LAYER_ORIGINS,
  type BboxTuple,
  type LayerFileFormat,
  type LayerGroupId,
  type LayerLegendSpec,
  type LayerOrigin,
  type LayerProvenance,
  type LayerRenderKind,
  type LayerRenderPayload,
  type LayerStyleSpec,
  type MapWorkspaceId,
  type SwipeState,
  type UnifiedMapLayer,
  type UnifiedMapLayerStoreSnapshot,
  type UnifiedWorkspaceSnapshot,
} from "./unifiedTypes.ts";
import {
  enforceSystemSlotConstraints,
  isDefaultSwipeEligible,
  sortOrderedLayerIdsByStrata,
} from "./unifiedZOrder.ts";
import {
  UNIFIED_MAP_LAYERS_STORAGE_KEY,
  createDefaultGroupCollapsed,
  createDefaultGroupVisibility,
  createDefaultSwipeState,
  dehydrateStoreSnapshot,
  hydrateStoreFromPersisted,
  isEphemeralUnifiedLayer,
  normalizeUnifiedWorkspaceId,
  type StorageAdapter,
} from "./unifiedPersistence.ts";

const VALID_UNIFIED_ORIGINS = new Set<string>(LAYER_ORIGINS);

/**
 * Canonical non-GEE Open Geodata / Open Science dataset IDs (exact parity with
 * `OPEN_GEODATA_RESOURCE_TO_DATASET`, explicitly excluding `gee_catalog`).
 */
const OPEN_GEODATA_DATASET_IDS: ReadonlySet<string> = new Set([
  "esa_worldcover",
  "jrc_gsw",
  "alos_palsar_mosaic",
  "modis_ndvi",
  "sentinel_5p",
  "opera_disp_s1",
  "opera_rtc_s1",
  "mpc_s1_rtc",
  "aria_s1_gunw",
  "comet_licsar",
  "usgs_earthquake",
  "ngl_gnss",
  "gem_active_faults",
  "nisar_orbit_oe",
  "copernicus_pod_orbit",
  "open_meteo_era5",
  "ionospheric_ionex",
  "whu_clcd",
  "tum_eot20",
  "gebco_2026",
  "noaa_etopo_2022",
  "nasa_black_marble",
  "nasa_emit",
  "nasa_ecostress",
  "swot_l2_hydrology",
  "dlr_enmap",
  "aws_sentinel1_grd",
  "noaa_aws_weather",
  "overture_maps",
  "usgs_declass",
  "bhoonidhi_eos04_mrs_l2b",
  "bhoonidhi_resourcesat_liss4",
  "bhoonidhi_irs1a_liss",
  "bhoonidhi_eos04_sm",
  "bts_ntad",
  "zenodo",
  "figshare",
  "datacite",
  "stac_index",
  "owid",
  "ckan",
]);

/** Known Open Science / Open Geodata dataset prefixes, NTAD, and DOI patterns. */
const OPEN_SCIENCE_DATASET_PATTERNS: readonly RegExp[] = [
  /^open[_-]?(?:science|geodata)/i,
  /^copernicus[_-]?dem/i,
  /^glo[_-]?(?:30|90)/i,
  /^aw3d30/i,
  /^aster[_-]?gdem/i,
  /^merit[_-]?dem/i,
  /^srtm/i,
  /^nasadem/i,
  /^fabdem/i,
  /^worldcover/i,
  /^esa[_-]?worldcover/i,
  /^overture/i,
  /^hydro(?:basins|rivers|sheds)/i,
  /^gadm/i,
  /^ntad[_-]/i,
  /^bts[_-]?ntad/i,
  /^(?:zenodo|figshare|datacite|stac_index|owid|ckan)(?:$|[.:_/-])/i,
  /^10\.\d{4,9}\//,
];

const OPEN_SCIENCE_SOURCES: ReadonlySet<string> = new Set([
  "arcgis_feature",
  "bts_ntad",
  "zenodo",
  "figshare",
  "datacite",
  "stac_index",
  "owid",
  "ckan",
  "open_science",
  "open_geodata",
]);

const INSAR_OPERATION_NAMES: ReadonlySet<string> = new Set([
  "remote_hpc_pullback",
  "hyp3_dinsar",
  "local_burst_dinsar",
  "insar_overlay",
  "insar_velocity",
  "insar_timeseries",
  "mintpy_velocity",
]);

const GEE_ASSET_PATH_PREFIX_RE =
  /^(?:COPERNICUS|LANDSAT|MODIS|USGS|ECMWF|NASA|JAXA|ESA|UCSB-CHG|GOOGLE|NOAA|JRC|FAO|UMD|TIGER|projects)\//i;

export const DEFAULT_LEGACY_STORAGE_KEYS: readonly string[] = [
  "eostage.mapLayers.v1",
  "eostage.mapLayerStore.v1",
  "eostage.geeMapLayers.v1",
];

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

/**
 * Strips one or more leading legacy `gee:` prefixes from a layer ID.
 * Defensively returns `""` for non-string inputs and preserves the original
 * string if stripping would yield an empty ID.
 */
export function stripLegacyGeePrefix(rawId: unknown): string {
  if (typeof rawId !== "string") return "";
  let current = rawId.trim();
  while (current.startsWith("gee:") && current.length > 4) {
    current = current.slice(4);
  }
  return current.length > 0 ? current : rawId;
}

/**
 * Infers a `LayerFileFormat` from a local file path extension.
 */
export function inferFileFormatFromPath(filePath?: string | null): LayerFileFormat | undefined {
  if (!filePath || typeof filePath !== "string") return undefined;
  const lower = filePath.trim().toLowerCase();
  if (!lower) return undefined;
  if (lower.endsWith(".cog.tif") || lower.endsWith(".cog.tiff")) return "cog";
  if (lower.endsWith(".tif") || lower.endsWith(".tiff") || lower.endsWith(".vrt")) return "geotiff";
  if (lower.endsWith(".shp")) return "shapefile";
  if (lower.endsWith(".kml")) return "kml";
  if (lower.endsWith(".kmz")) return "kmz";
  if (lower.endsWith(".geojson") || lower.endsWith(".json")) return "geojson";
  if (lower.endsWith(".gpkg")) return "gpkg";
  if (lower.endsWith(".pmtiles")) return "pmtiles";
  if (lower.endsWith(".h5") || lower.endsWith(".he5") || lower.endsWith(".unw")) return "insar";
  return undefined;
}

function clamp(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min;
  return Math.max(min, Math.min(max, value));
}

function normalizeBbox(raw: unknown): BboxTuple | undefined {
  if (Array.isArray(raw) && raw.length === 4) {
    const nums = raw.map(Number);
    if (nums.every((n) => Number.isFinite(n)) && nums[2] >= nums[0] && nums[3] >= nums[1]) {
      return [nums[0], nums[1], nums[2], nums[3]];
    }
    return undefined;
  }
  if (raw && typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    const west = Number(obj.west);
    const south = Number(obj.south);
    const east = Number(obj.east);
    const north = Number(obj.north);
    if (
      Number.isFinite(west) &&
      Number.isFinite(south) &&
      Number.isFinite(east) &&
      Number.isFinite(north) &&
      east >= west &&
      north >= south
    ) {
      return [west, south, east, north];
    }
  }
  return undefined;
}

function isOpenScienceDataset(datasetId?: string | null): boolean {
  if (!datasetId || typeof datasetId !== "string") return false;
  const trimmed = datasetId.trim();
  if (!trimmed) return false;
  const lower = trimmed.toLowerCase();
  if (lower === "gee_catalog") return false;
  if (OPEN_GEODATA_DATASET_IDS.has(lower)) return true;
  return OPEN_SCIENCE_DATASET_PATTERNS.some((pattern) => pattern.test(trimmed));
}

function isOpenScienceSourceString(value?: string | null): boolean {
  if (!value || typeof value !== "string") return false;
  const trimmed = value.trim();
  if (!trimmed) return false;
  const lower = trimmed.toLowerCase();
  if (OPEN_SCIENCE_SOURCES.has(lower)) return true;
  if (/^10\.\d{4,9}\//.test(trimmed)) return true;
  if (/(?:zenodo|figshare|datacite|stac_index|owid|ckan|arcgis_feature|bts_ntad)/i.test(trimmed)) {
    return true;
  }
  return false;
}

function isOpenScienceFilePath(filePath?: string | null): boolean {
  if (!filePath || typeof filePath !== "string") return false;
  return /(?:^|[\\/])downloads[\\/]open_science(?:[\\/]|$)/i.test(filePath);
}

function isInsarOperation(operation?: string | null): boolean {
  if (!operation || typeof operation !== "string") return false;
  const lower = operation.trim().toLowerCase();
  if (!lower) return false;
  if (INSAR_OPERATION_NAMES.has(lower)) return true;
  return /^(?:insar|mintpy|hyp3|remote_hpc)_/i.test(lower);
}

function isGenuineGeeAssetOrTile(
  bareId: string,
  origin?: string,
  sourceKind?: string,
  kind?: string,
  datasetId?: string,
  tileUrl?: string | null,
  geeLayerId?: string | null,
): boolean {
  if (origin === "gee" || origin === "gee_cloud") return true;
  if (sourceKind === "gee_cloud") return true;
  if (kind === "gee_raster" || kind === "gee_vector") return true;
  if (datasetId && datasetId.trim().toLowerCase() === "gee_catalog") return true;
  if (bareId.startsWith("gee-cloud:")) return true;
  if (typeof geeLayerId === "string" && geeLayerId.trim().length > 0) return true;
  if (typeof tileUrl === "string" && /earthengine\.googleapis\.com/i.test(tileUrl)) return true;
  if (typeof datasetId === "string" && GEE_ASSET_PATH_PREFIX_RE.test(datasetId.trim())) return true;
  return false;
}

/**
 * Flexible input shape covering legacy `mapLayerStore.ts` `MapLayerRecord`,
 * `mapLayerRegistry.ts` `MapLayerRecord`, and `geeMapLayerStore` `CloudMapLayerItem`.
 */
export interface LegacyLayerRecordLike {
  id: string;
  title?: string;
  subtitle?: string;
  // Legacy mapLayerStore fields
  kind?: string;
  group?: string;
  origin?: string;
  persistence?: string;
  source?: {
    bbox?: unknown;
    tileUrlTemplate?: string | null;
    imageUrl?: string | null;
    geojson?: unknown | null;
    maxZoom?: number;
    attribution?: string;
    sceneId?: string | null;
    agentLayerId?: string | null;
    geeLayerId?: string | null;
    externalProviderId?: string | null;
  };
  // Legacy mapLayerRegistry fields
  sourceKind?: string;
  localSubkind?: string;
  renderKind?: string;
  renderSpec?: Record<string, unknown>;
  anchorSlot?: string;
  localPath?: string | null;
  outputPath?: string | null;
  datasetId?: string;
  operation?: string;
  unit?: string;
  sceneId?: string | null;
  collectionId?: string | null;
  insarProjectId?: string;
  mintpyWorkspaceDir?: string;
  colormapId?: string | null;
  stretchMode?: string;
  stretchVmin?: number | null;
  stretchVmax?: number | null;
  zeroAnchored?: boolean;
  referenceLatLon?: [number, number];
  // Legacy CloudMapLayerItem / GeeMapLayerItem fields
  tileUrlTemplate?: string | null;
  previewDataUrl?: string | null;
  vectorGeoJson?: Record<string, unknown> | null;
  aoiGeometry?: Record<string, unknown> | null;
  aoiGeometryDeferred?: boolean;
  visMin?: number;
  visMax?: number;
  palette?: string[];
  stats?: Record<string, unknown> | null;
  createdAtEventSeq?: number | null;
  artifactId?: string | null;
  // Shared fields
  bbox?: unknown;
  visible?: boolean;
  opacity?: number;
  pinned?: boolean;
  removable?: boolean;
  reorderable?: boolean;
  swipeEligible?: boolean;
  status?: string;
  error?: string | null;
  errorMessage?: string | null;
  style?: Record<string, unknown>;
  legend?: Record<string, unknown>;
  provenance?: Record<string, unknown>;
  metadata?: Record<string, unknown>;
  createdAt?: number;
  updatedAt?: number;
}

/**
 * Infers the exact 8-variant `LayerOrigin` for any legacy record, guaranteeing
 * local files, GeoCompute/GeoVector, Open Science, InSAR, AOI, search footprints,
 * and basemap layers are NEVER mislabeled as `gee_cloud`.
 */
export function inferUnifiedLayerOrigin(legacy: LegacyLayerRecordLike): LayerOrigin {
  const bareId = stripLegacyGeePrefix(legacy.id);
  const prov = asRecord(legacy.provenance);
  const meta = asRecord(legacy.metadata);
  const src = asRecord(legacy.source);

  const kind = typeof legacy.kind === "string" ? legacy.kind : undefined;
  const sourceKind =
    typeof legacy.sourceKind === "string"
      ? legacy.sourceKind
      : typeof meta.legacySourceKind === "string"
        ? meta.legacySourceKind
        : undefined;
  const origin = typeof legacy.origin === "string" ? legacy.origin : undefined;
  const datasetId =
    (typeof legacy.datasetId === "string" ? legacy.datasetId : undefined) ??
    (typeof prov.datasetId === "string" ? prov.datasetId : undefined) ??
    (typeof meta.legacyDatasetId === "string" ? meta.legacyDatasetId : undefined) ??
    (typeof meta.datasetId === "string" ? meta.datasetId : undefined);
  const operation =
    (typeof legacy.operation === "string" ? legacy.operation : undefined) ??
    (typeof prov.operation === "string" ? prov.operation : undefined) ??
    (typeof meta.legacyOperation === "string" ? meta.legacyOperation : undefined);
  const filePath =
    (typeof legacy.localPath === "string" ? legacy.localPath : undefined) ??
    (typeof legacy.outputPath === "string" ? legacy.outputPath : undefined) ??
    (typeof prov.localPath === "string" ? prov.localPath : undefined) ??
    (typeof prov.filePath === "string" ? prov.filePath : undefined);
  const insarProjectId =
    (typeof legacy.insarProjectId === "string" && legacy.insarProjectId.trim()
      ? legacy.insarProjectId
      : undefined) ??
    (typeof prov.insarProjectId === "string" && prov.insarProjectId.trim()
      ? prov.insarProjectId
      : undefined);
  const mintpyWorkspaceDir =
    (typeof legacy.mintpyWorkspaceDir === "string" && legacy.mintpyWorkspaceDir.trim()
      ? legacy.mintpyWorkspaceDir
      : undefined) ??
    (typeof prov.mintpyWorkspaceDir === "string" && prov.mintpyWorkspaceDir.trim()
      ? prov.mintpyWorkspaceDir
      : undefined);
  const metaSource = typeof meta.source === "string" ? meta.source : undefined;
  const metaProvider = typeof meta.provider === "string" ? meta.provider : undefined;
  const metaDoi = typeof meta.doi === "string" ? meta.doi : undefined;
  const externalProviderId =
    typeof src.externalProviderId === "string" ? src.externalProviderId : undefined;
  const tileUrl =
    (typeof legacy.tileUrlTemplate === "string" ? legacy.tileUrlTemplate : undefined) ??
    (typeof src.tileUrlTemplate === "string" ? src.tileUrlTemplate : undefined);
  const geeLayerId = typeof src.geeLayerId === "string" ? src.geeLayerId : undefined;
  const hasExplicitGeeTileOrAsset =
    (typeof tileUrl === "string" && /earthengine\.googleapis\.com/i.test(tileUrl)) ||
    (typeof datasetId === "string" && datasetId.trim().toLowerCase() === "gee_catalog") ||
    (typeof datasetId === "string" && GEE_ASSET_PATH_PREFIX_RE.test(datasetId.trim()));
  const metaRunner = typeof meta.runner === "string" ? meta.runner.toLowerCase() : undefined;
  const metaCloud = typeof meta.cloud === "string" ? meta.cloud.toLowerCase() : undefined;
  const isGeeCodeRunner =
    (bareId.startsWith("code-runner:") &&
      (hasExplicitGeeTileOrAsset ||
        origin === "gee" ||
        origin === "gee_cloud" ||
        sourceKind === "gee_cloud" ||
        kind === "gee_raster" ||
        kind === "gee_vector" ||
        metaRunner === "gee" ||
        metaCloud === "gee" ||
        (typeof operation === "string" && /\b(?:gee|earth[_\s-]?engine|ee)\b/i.test(operation)))) ||
    (typeof operation === "string" && /^(?:gee[_-]|python_script_gee)/i.test(operation.trim()));
  const hasWeakGenericGeeTagOnly =
    !hasExplicitGeeTileOrAsset &&
    !isGeeCodeRunner &&
    !bareId.startsWith("gee-cloud:");

  // 1. Explicit AOI
  if (kind === "aoi" || origin === "aoi" || origin === "aoi_boundary" || bareId === "aoi") {
    return "aoi_boundary";
  }

  // 2. Basemap / Place labels / Terrain
  if (
    kind === "basemap" ||
    kind === "place_labels" ||
    kind === "terrain" ||
    origin === "xyz_basemap"
  ) {
    return "xyz_basemap";
  }

  // 3. InSAR products (explicitly checked before generic local_file)
  if (
    sourceKind === "insar_deck" ||
    kind === "insar_deck" ||
    origin === "insar" ||
    origin === "insar_product" ||
    datasetId === "insar_deck" ||
    Boolean(insarProjectId) ||
    Boolean(mintpyWorkspaceDir) ||
    bareId.startsWith("insar-") ||
    bareId.startsWith("insar_") ||
    bareId.startsWith("remote-hpc-") ||
    inferFileFormatFromPath(filePath) === "insar" ||
    isInsarOperation(operation)
  ) {
    return "insar_product";
  }

  // 4. GeoCompute / GeoVector / CodeRunner (must precede generic localPath check!)
  // Genuine GEE Code Runner outputs carrying explicit GEE provenance or EE tile URLs stay `gee_cloud`.
  if (
    !hasExplicitGeeTileOrAsset &&
    !isGeeCodeRunner &&
    (sourceKind === "geo_compute" ||
      origin === "geo_compute" ||
      datasetId === "geo_compute" ||
      datasetId === "geo_vector" ||
      operation === "geo_vector" ||
      (typeof operation === "string" && operation.startsWith("python_script_")) ||
      bareId.startsWith("geo-vector:") ||
      bareId.startsWith("geo-compute:") ||
      bareId.startsWith("code-runner:"))
  ) {
    return "geo_compute";
  }

  // 5. Open Science / Open Geodata / ArcGIS / NTAD / Phase-2 DOIs (before generic local_file)
  if (
    origin === "open_science" ||
    origin === "geodata" ||
    origin === "external" ||
    kind === "dem_geodata" ||
    kind === "external_vector" ||
    kind === "external_raster" ||
    bareId.startsWith("open-science:") ||
    bareId.startsWith("open-geodata:") ||
    bareId.startsWith("os-arcgis:") ||
    bareId.startsWith("arcgis:") ||
    bareId.startsWith("ntad_") ||
    bareId.startsWith("bts_ntad") ||
    isOpenScienceDataset(datasetId) ||
    isOpenScienceSourceString(metaSource) ||
    isOpenScienceSourceString(metaProvider) ||
    isOpenScienceSourceString(metaDoi) ||
    isOpenScienceSourceString(externalProviderId) ||
    isOpenScienceFilePath(filePath)
  ) {
    return "open_science";
  }

  // 6. Search footprints / Catalog overlays / Preview / Agent-synced / Tile coverage extent
  if (
    sourceKind === "catalog_overlay" ||
    kind === "scene_footprint" ||
    kind === "preview" ||
    kind === "agent_synced" ||
    origin === "search_footprint" ||
    origin === "preview" ||
    origin === "agent" ||
    bareId === "xyz:tile-coverage-extent"
  ) {
    return "search_footprint";
  }

  // 7. Explicit local file markers OR sparse legacy local borrow-shell records
  // carrying `filePath` with only weak generic `gee`/`gee_raster` tags and no EE URL/asset.
  if (
    sourceKind === "local_file" ||
    sourceKind === "local_raster" ||
    sourceKind === "local_vector" ||
    kind === "local_raster" ||
    kind === "local_vector" ||
    kind === "local_artifact" ||
    origin === "local" ||
    origin === "local_file" ||
    origin === "workbench" ||
    bareId.startsWith("local-gis:") ||
    bareId.startsWith("local:") ||
    (Boolean(filePath) && hasWeakGenericGeeTagOnly)
  ) {
    return "local_file";
  }

  // 8. Genuine Google Earth Engine cloud assets / tiles / GEE Code Runner records.
  if (
    isGeeCodeRunner ||
    isGenuineGeeAssetOrTile(
      bareId,
      origin,
      sourceKind,
      kind,
      datasetId,
      tileUrl,
      geeLayerId,
    )
  ) {
    return "gee_cloud";
  }

  // 9. Already a valid unified origin
  if (origin && VALID_UNIFIED_ORIGINS.has(origin)) {
    return origin as LayerOrigin;
  }

  // 10. Implicit local file fallback when a durable file path exists.
  if (Boolean(filePath)) {
    return "local_file";
  }

  // Never default ambiguous/unknown records to gee_cloud.
  return "local_file";
}

function buildUnifiedPayload(
  legacy: LegacyLayerRecordLike,
  origin: LayerOrigin,
  bbox?: BboxTuple,
): { renderKind: LayerRenderKind; payload: LayerRenderPayload; isPlaceLabels: boolean } {
  const bareId = stripLegacyGeePrefix(legacy.id);
  const isPlaceLabels = legacy.kind === "place_labels";
  const spec = asRecord(legacy.renderSpec);
  const src = asRecord(legacy.source);

  if (origin === "aoi_boundary") {
    const geojson =
      (src.geojson && typeof src.geojson === "object"
        ? (src.geojson as Record<string, unknown>)
        : null) ??
      (spec.renderKind === "vector_geojson" && spec.data && typeof spec.data === "object"
        ? (spec.data as Record<string, unknown>)
        : null) ??
      (legacy.vectorGeoJson && typeof legacy.vectorGeoJson === "object"
        ? legacy.vectorGeoJson
        : null);
    return {
      renderKind: "aoi_outline",
      payload: {
        renderKind: "aoi_outline",
        geojson,
        ...(bbox ? { bbox } : {}),
      },
      isPlaceLabels: false,
    };
  }

  if (legacy.kind === "terrain") {
    return {
      renderKind: "terrain_dem",
      payload: {
        renderKind: "terrain_dem",
        demUrlTemplate:
          (typeof src.tileUrlTemplate === "string" ? src.tileUrlTemplate : undefined) ??
          (typeof legacy.tileUrlTemplate === "string" ? legacy.tileUrlTemplate : undefined) ??
          "",
      },
      isPlaceLabels: false,
    };
  }

  // Map legacy MapLayerRegistry renderSpec kinds
  if (typeof spec.renderKind === "string") {
    switch (spec.renderKind) {
      case "hillshade_mdow":
        return {
          renderKind: "hillshade_mdow",
          payload: {
            renderKind: "hillshade_mdow",
            imageUrl: typeof spec.imageUrl === "string" ? spec.imageUrl : undefined,
            bounds: normalizeBbox(spec.bounds) ?? bbox,
            azimuths: Array.isArray(spec.azimuths) ? (spec.azimuths as number[]) : undefined,
            altitudeDeg: typeof spec.altitudeDeg === "number" ? spec.altitudeDeg : undefined,
            zFactor: typeof spec.zFactor === "number" ? spec.zFactor : undefined,
          },
          isPlaceLabels: false,
        };
      case "deck_layer":
      case "deck_overlay":
        return {
          renderKind: "deck_overlay",
          payload: {
            renderKind: "deck_overlay",
            deckLayerId:
              typeof spec.deckLayerId === "string"
                ? stripLegacyGeePrefix(spec.deckLayerId)
                : bareId,
            deckLayerType:
              typeof spec.deckLayerType === "string" ? spec.deckLayerType : "ScatterplotLayer",
            deckProps:
              spec.deckProps && typeof spec.deckProps === "object" && !Array.isArray(spec.deckProps)
                ? { ...(spec.deckProps as Record<string, unknown>) }
                : {},
          },
          isPlaceLabels: false,
        };
      case "vector_geojson":
      case "geojson_vector":
        return {
          renderKind: "geojson_vector",
          payload: {
            renderKind: "geojson_vector",
            data:
              spec.data && typeof spec.data === "object"
                ? (spec.data as Record<string, unknown>)
                : null,
            aoiGeometry:
              spec.aoiGeometry && typeof spec.aoiGeometry === "object"
                ? (spec.aoiGeometry as Record<string, unknown>)
                : null,
            aoiGeometryDeferred: Boolean(spec.aoiGeometryDeferred),
            featureCount: typeof spec.featureCount === "number" ? spec.featureCount : undefined,
            fields: Array.isArray(spec.fields) ? (spec.fields as string[]) : undefined,
            displayField: typeof spec.displayField === "string" ? spec.displayField : undefined,
          },
          isPlaceLabels: false,
        };
      case "raster_image":
      case "cog_image":
        return {
          renderKind: "cog_image",
          payload: {
            renderKind: "cog_image",
            imageUrl: typeof spec.imageUrl === "string" ? spec.imageUrl : undefined,
            tileUrlTemplate:
              typeof spec.tileUrlTemplate === "string" ? spec.tileUrlTemplate : undefined,
            bounds: normalizeBbox(spec.bounds) ?? bbox ?? [0, 0, 0, 0],
            coordinates: Array.isArray(spec.coordinates)
              ? (spec.coordinates as [[number, number], [number, number], [number, number], [number, number]])
              : undefined,
          },
          isPlaceLabels: false,
        };
      case "raster_tiles":
      case "xyz_tile":
        return {
          renderKind: "xyz_tile",
          payload: {
            renderKind: "xyz_tile",
            tileUrlTemplate: typeof spec.tileUrlTemplate === "string" ? spec.tileUrlTemplate : "",
            previewDataUrl:
              typeof spec.previewDataUrl === "string" ? spec.previewDataUrl : undefined,
            tileSize: typeof spec.tileSize === "number" ? spec.tileSize : undefined,
            minZoom: typeof spec.minZoom === "number" ? spec.minZoom : undefined,
            maxZoom: typeof spec.maxZoom === "number" ? spec.maxZoom : undefined,
            attribution: typeof spec.attribution === "string" ? spec.attribution : undefined,
            bounds: normalizeBbox(spec.bounds) ?? bbox,
            ...(isPlaceLabels ? { isPlaceLabels: true } : {}),
          },
          isPlaceLabels,
        };
      case "pmtiles_vector":
        return {
          renderKind: "pmtiles_vector",
          payload: {
            renderKind: "pmtiles_vector",
            pmtilesUrl: typeof spec.pmtilesUrl === "string" ? spec.pmtilesUrl : "",
            sourceLayer: typeof spec.sourceLayer === "string" ? spec.sourceLayer : undefined,
            bounds: normalizeBbox(spec.bounds) ?? bbox,
          },
          isPlaceLabels: false,
        };
    }
  }

  // Fallback for legacy CloudMapLayerItem / mapLayerStore.ts records without renderSpec
  const tileUrl =
    (typeof legacy.tileUrlTemplate === "string" ? legacy.tileUrlTemplate : null) ??
    (typeof src.tileUrlTemplate === "string" ? src.tileUrlTemplate : null);
  const imageUrl =
    (typeof legacy.previewDataUrl === "string" ? legacy.previewDataUrl : null) ??
    (typeof src.imageUrl === "string" ? src.imageUrl : null);
  const geojson =
    (legacy.vectorGeoJson && typeof legacy.vectorGeoJson === "object"
      ? legacy.vectorGeoJson
      : null) ??
    (src.geojson && typeof src.geojson === "object"
      ? (src.geojson as Record<string, unknown>)
      : null);

  const filePath =
    (typeof legacy.localPath === "string" ? legacy.localPath : undefined) ??
    (typeof legacy.outputPath === "string" ? legacy.outputPath : undefined);
  const subtitleTrimmed = typeof legacy.subtitle === "string" ? legacy.subtitle.trim() : "";
  const isPmTiles =
    bareId === "local:pmtiles" ||
    Boolean(filePath && filePath.toLowerCase().endsWith(".pmtiles")) ||
    subtitleTrimmed.toLowerCase().endsWith(".pmtiles");

  if (isPmTiles) {
    return {
      renderKind: "pmtiles_vector",
      payload: {
        renderKind: "pmtiles_vector",
        pmtilesUrl: filePath ?? subtitleTrimmed,
        ...(bbox ? { bounds: bbox } : {}),
      },
      isPlaceLabels: false,
    };
  }

  if (geojson && !tileUrl && !imageUrl) {
    return {
      renderKind: "geojson_vector",
      payload: {
        renderKind: "geojson_vector",
        data: geojson,
        aoiGeometry: legacy.aoiGeometry ?? null,
        aoiGeometryDeferred: Boolean(legacy.aoiGeometryDeferred),
      },
      isPlaceLabels: false,
    };
  }

  if (tileUrl) {
    return {
      renderKind: "xyz_tile",
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: tileUrl,
        ...(imageUrl ? { previewDataUrl: imageUrl } : {}),
        ...(typeof src.maxZoom === "number" ? { maxZoom: src.maxZoom } : {}),
        ...(typeof src.attribution === "string" && src.attribution
          ? { attribution: src.attribution }
          : {}),
        ...(bbox ? { bounds: bbox } : {}),
        ...(isPlaceLabels ? { isPlaceLabels: true } : {}),
      },
      isPlaceLabels,
    };
  }

  if (imageUrl) {
    return {
      renderKind: "cog_image",
      payload: {
        renderKind: "cog_image",
        imageUrl,
        bounds: bbox ?? [0, 0, 0, 0],
      },
      isPlaceLabels: false,
    };
  }

  if (
    legacy.kind === "local_vector" ||
    legacy.kind === "gee_vector" ||
    legacy.kind === "external_vector" ||
    legacy.kind === "scene_footprint" ||
    legacy.sourceKind === "local_vector" ||
    legacy.localSubkind === "local_vector" ||
    geojson
  ) {
    return {
      renderKind: "geojson_vector",
      payload: {
        renderKind: "geojson_vector",
        data: geojson,
        aoiGeometry: legacy.aoiGeometry ?? null,
        aoiGeometryDeferred: Boolean(legacy.aoiGeometryDeferred),
      },
      isPlaceLabels: false,
    };
  }

  return {
    renderKind: "xyz_tile",
    payload: {
      renderKind: "xyz_tile",
      tileUrlTemplate: "",
      ...(bbox ? { bounds: bbox } : {}),
      ...(isPlaceLabels ? { isPlaceLabels: true } : {}),
    },
    isPlaceLabels,
  };
}

function migrateLegend(legacy: LegacyLayerRecordLike): LayerLegendSpec | undefined {
  const rawLegend = asRecord(legacy.legend);
  const legacyStyle = asRecord(legacy.style);
  const continuous =
    rawLegend.continuous && typeof rawLegend.continuous === "object" && !Array.isArray(rawLegend.continuous)
      ? (rawLegend.continuous as Record<string, unknown>)
      : null;
  const items = Array.isArray(rawLegend.items) ? rawLegend.items : null;
  const palette =
    (Array.isArray(continuous?.palette) ? (continuous.palette as string[]) : undefined) ??
    (Array.isArray(legacy.palette) && legacy.palette.length > 0 ? [...legacy.palette] : undefined) ??
    (Array.isArray(legacyStyle.palette) ? (legacyStyle.palette as string[]) : undefined);

  if (!continuous && !items && !palette) return undefined;

  const legend: LayerLegendSpec = {};
  if (typeof continuous?.unit === "string" && continuous.unit) {
    legend.unit = continuous.unit;
  } else if (typeof legacy.unit === "string" && legacy.unit) {
    legend.unit = legacy.unit;
  }
  if (typeof continuous?.min === "number" && Number.isFinite(continuous.min)) {
    legend.min = continuous.min;
  } else if (typeof legacy.visMin === "number" && Number.isFinite(legacy.visMin)) {
    legend.min = legacy.visMin;
  }
  if (typeof continuous?.max === "number" && Number.isFinite(continuous.max)) {
    legend.max = continuous.max;
  } else if (typeof legacy.visMax === "number" && Number.isFinite(legacy.visMax)) {
    legend.max = legacy.visMax;
  }
  if (palette && palette.length > 0) {
    legend.palette = [...palette];
  }
  if (typeof continuous?.zeroAnchored === "boolean") {
    legend.zeroAnchored = continuous.zeroAnchored;
  } else if (typeof legacy.zeroAnchored === "boolean") {
    legend.zeroAnchored = legacy.zeroAnchored;
  }
  if (items && items.length > 0) {
    legend.entries = items
      .filter((entry): entry is Record<string, unknown> => Boolean(entry && typeof entry === "object"))
      .map((entry) => ({
        label: String(entry.label ?? ""),
        color: String(entry.color ?? ""),
      }));
  }
  if (typeof rawLegend.note === "string") {
    legend.note = rawLegend.note;
  }
  return legend;
}

/**
 * Converts a single legacy layer record into a canonical `UnifiedMapLayer`.
 */
export function migrateLegacyLayerRecord(
  workspaceId: MapWorkspaceId,
  legacy: LegacyLayerRecordLike,
  now = Date.now(),
): UnifiedMapLayer {
  const id = stripLegacyGeePrefix(legacy.id);
  const origin = inferUnifiedLayerOrigin(legacy);
  const src = asRecord(legacy.source);
  const bbox = normalizeBbox(legacy.bbox) ?? normalizeBbox(src.bbox);
  const { renderKind, payload, isPlaceLabels } = buildUnifiedPayload(legacy, origin, bbox);
  const { groupId, zSlot } = enforceSystemSlotConstraints(
    origin,
    renderKind,
    undefined,
    undefined,
    { isPlaceLabels },
  );

  const legacyStyle = asRecord(legacy.style);
  const rawMeta = asRecord(legacy.metadata);
  const visible =
    typeof legacy.visible === "boolean"
      ? legacy.visible
      : typeof legacyStyle.visible === "boolean"
        ? legacyStyle.visible
        : true;
  const rawOpacity =
    typeof legacy.opacity === "number"
      ? legacy.opacity
      : typeof legacyStyle.opacity === "number"
        ? legacyStyle.opacity
        : 1;
  const blendMode = legacyStyle.blendMode === "multiply" ? "multiply" : "normal";
  const colormapId =
    (typeof legacy.colormapId === "string" ? legacy.colormapId : undefined) ??
    (typeof rawMeta.colormapId === "string" ? rawMeta.colormapId : undefined) ??
    undefined;
  const stretchVmin =
    typeof legacy.stretchVmin === "number" && Number.isFinite(legacy.stretchVmin)
      ? legacy.stretchVmin
      : typeof legacyStyle.visMin === "number" && Number.isFinite(legacyStyle.visMin)
        ? legacyStyle.visMin
        : typeof legacy.visMin === "number" && Number.isFinite(legacy.visMin)
          ? legacy.visMin
          : undefined;
  const stretchVmax =
    typeof legacy.stretchVmax === "number" && Number.isFinite(legacy.stretchVmax)
      ? legacy.stretchVmax
      : typeof legacyStyle.visMax === "number" && Number.isFinite(legacyStyle.visMax)
        ? legacyStyle.visMax
        : typeof legacy.visMax === "number" && Number.isFinite(legacy.visMax)
          ? legacy.visMax
          : undefined;
  const legend = migrateLegend(legacy);
  const isAoi = origin === "aoi_boundary" || renderKind === "aoi_outline";

  const validRefLatLon =
    Array.isArray(legacy.referenceLatLon) &&
    legacy.referenceLatLon.length === 2 &&
    typeof legacy.referenceLatLon[0] === "number" &&
    typeof legacy.referenceLatLon[1] === "number" &&
    Number.isFinite(legacy.referenceLatLon[0]) &&
    Number.isFinite(legacy.referenceLatLon[1])
      ? ([legacy.referenceLatLon[0], legacy.referenceLatLon[1]] as [number, number])
      : undefined;

  const style: LayerStyleSpec = {
    visible,
    opacity: clamp(rawOpacity, 0, 1),
    blendMode,
    ...(colormapId ? { colormapId } : {}),
    ...(typeof legacy.stretchMode === "string"
      ? { stretchMode: legacy.stretchMode as LayerStyleSpec["stretchMode"] }
      : {}),
    ...(stretchVmin !== undefined ? { stretchVmin } : {}),
    ...(stretchVmax !== undefined ? { stretchVmax } : {}),
    ...(validRefLatLon ? { referenceLatLon: validRefLatLon } : {}),
    ...(typeof legacyStyle.vectorStrokeColor === "string"
      ? { strokeColor: legacyStyle.vectorStrokeColor }
      : {}),
    ...(typeof legacyStyle.vectorStrokeWidth === "number" && Number.isFinite(legacyStyle.vectorStrokeWidth)
      ? { strokeWidth: legacyStyle.vectorStrokeWidth }
      : {}),
    ...(typeof legacyStyle.vectorFillColor === "string"
      ? { fillColor: legacyStyle.vectorFillColor }
      : {}),
    ...(isAoi
      ? { fillOpacity: 0 }
      : typeof legacyStyle.vectorFillOpacity === "number" && Number.isFinite(legacyStyle.vectorFillOpacity)
        ? { fillOpacity: clamp(legacyStyle.vectorFillOpacity, 0, 1) }
        : {}),
    ...(typeof legacyStyle.vectorPointRadius === "number" && Number.isFinite(legacyStyle.vectorPointRadius)
      ? { pointRadius: legacyStyle.vectorPointRadius }
      : {}),
    ...(legend ? { legend } : {}),
  };

  const rawProv = asRecord(legacy.provenance);
  const subtitleTrimmed = typeof legacy.subtitle === "string" ? legacy.subtitle.trim() : "";
  const filePath =
    (typeof legacy.localPath === "string" && legacy.localPath.trim() ? legacy.localPath : undefined) ??
    (typeof legacy.outputPath === "string" && legacy.outputPath.trim() ? legacy.outputPath : undefined) ??
    (typeof rawProv.localPath === "string" && rawProv.localPath.trim() ? rawProv.localPath : undefined) ??
    (typeof rawProv.filePath === "string" && rawProv.filePath.trim() ? rawProv.filePath : undefined) ??
    (subtitleTrimmed.toLowerCase().endsWith(".pmtiles") ? subtitleTrimmed : undefined);
  const agentTurnSeq =
    typeof rawProv.agentTurnSeq === "number" && Number.isFinite(rawProv.agentTurnSeq)
      ? rawProv.agentTurnSeq
      : typeof legacy.createdAtEventSeq === "number" && Number.isFinite(legacy.createdAtEventSeq)
        ? legacy.createdAtEventSeq
        : undefined;
  const datasetId =
    (typeof legacy.datasetId === "string" ? legacy.datasetId : undefined) ??
    (typeof rawProv.datasetId === "string" ? rawProv.datasetId : undefined) ??
    (typeof rawMeta.legacyDatasetId === "string" ? rawMeta.legacyDatasetId : undefined);
  const sceneId =
    (typeof legacy.sceneId === "string" ? legacy.sceneId : undefined) ??
    (typeof src.sceneId === "string" ? src.sceneId : undefined) ??
    (typeof rawProv.sceneId === "string" ? rawProv.sceneId : undefined) ??
    undefined;
  const artifactId =
    (typeof legacy.artifactId === "string" ? legacy.artifactId : undefined) ??
    (typeof rawProv.artifactId === "string" ? rawProv.artifactId : undefined);
  const operation =
    (typeof legacy.operation === "string" ? legacy.operation : undefined) ??
    (typeof rawProv.operation === "string" ? rawProv.operation : undefined) ??
    (typeof rawMeta.legacyOperation === "string" ? rawMeta.legacyOperation : undefined);
  const insarProjectId =
    (typeof legacy.insarProjectId === "string" ? legacy.insarProjectId : undefined) ??
    (typeof rawProv.insarProjectId === "string" ? rawProv.insarProjectId : undefined);
  const mintpyWorkspaceDir =
    (typeof legacy.mintpyWorkspaceDir === "string" ? legacy.mintpyWorkspaceDir : undefined) ??
    (typeof rawProv.mintpyWorkspaceDir === "string" ? rawProv.mintpyWorkspaceDir : undefined);
  const fileFormat =
    inferFileFormatFromPath(filePath) ??
    (renderKind === "pmtiles_vector"
      ? "pmtiles"
      : origin === "insar_product"
        ? "insar"
        : origin === "xyz_basemap"
          ? "xyz"
          : undefined);

  const provenance: LayerProvenance = {
    ...(filePath ? { filePath } : {}),
    ...(datasetId ? { datasetId } : {}),
    ...(sceneId ? { sceneId } : {}),
    ...(artifactId ? { artifactId } : {}),
    ...(operation ? { operation } : {}),
    ...(insarProjectId ? { insarProjectId } : {}),
    ...(mintpyWorkspaceDir ? { mintpyWorkspaceDir } : {}),
    ...(fileFormat ? { fileFormat } : {}),
    ...(typeof rawProv.agentSessionId === "string" ? { agentSessionId: rawProv.agentSessionId } : {}),
    ...(typeof rawProv.agentRunId === "string" ? { agentRunId: rawProv.agentRunId } : {}),
    ...(agentTurnSeq !== undefined ? { agentTurnSeq } : {}),
    ...(typeof rawProv.toolName === "string" ? { mcpToolName: rawProv.toolName } : {}),
  };

  const createdAt =
    typeof legacy.createdAt === "number" && Number.isFinite(legacy.createdAt)
      ? legacy.createdAt
      : typeof rawProv.createdAt === "number" && Number.isFinite(rawProv.createdAt)
        ? rawProv.createdAt
        : now;
  const updatedAt =
    typeof legacy.updatedAt === "number" && Number.isFinite(legacy.updatedAt)
      ? legacy.updatedAt
      : createdAt;

  const hydrationStatus =
    legacy.status === "error"
      ? "error"
      : legacy.status === "loading"
        ? "loading"
        : "ready";

  const isSystemLocked = origin === "aoi_boundary" || origin === "xyz_basemap";

  return {
    id,
    workspaceId,
    origin,
    renderKind,
    groupId,
    zSlot,
    title: typeof legacy.title === "string" && legacy.title.trim() ? legacy.title : id,
    ...(typeof legacy.subtitle === "string" ? { subtitle: legacy.subtitle } : {}),
    pinned: Boolean(legacy.pinned),
    removable: typeof legacy.removable === "boolean" ? legacy.removable : !isSystemLocked,
    reorderable: typeof legacy.reorderable === "boolean" ? legacy.reorderable : !isSystemLocked,
    swipeEligible:
      typeof legacy.swipeEligible === "boolean"
        ? legacy.swipeEligible
        : isDefaultSwipeEligible(origin, renderKind),
    hydrationStatus,
    ...(legacy.errorMessage || legacy.error
      ? { errorMessage: String(legacy.errorMessage ?? legacy.error) }
      : {}),
    ...(bbox ? { bbox } : {}),
    style,
    provenance,
    payload,
    ...(legacy.metadata && typeof legacy.metadata === "object" && !Array.isArray(legacy.metadata)
      ? { metadata: { ...legacy.metadata } }
      : {}),
    createdAt,
    updatedAt,
  };
}

/**
 * Scores a migrated `UnifiedMapLayer` by completeness so duplicate collisions
 * (e.g. legacy `gee:ndvi-1` vs bare `ndvi-1`) keep the richer record.
 */
function scoreLayerRichness(layer: UnifiedMapLayer): number {
  let score = 0;
  if (layer.provenance.filePath) score += 3;
  if (layer.provenance.datasetId) score += 2;
  if (layer.provenance.artifactId) score += 2;
  if (layer.provenance.agentTurnSeq !== undefined) score += 1;
  if (layer.bbox) score += 2;
  if (layer.style.colormapId) score += 2;
  if (layer.style.legend) score += 2;
  if (layer.subtitle) score += 1;
  if (layer.metadata && Object.keys(layer.metadata).length > 0) score += 1;

  switch (layer.payload.renderKind) {
    case "xyz_tile":
      if (layer.payload.tileUrlTemplate) score += 4;
      break;
    case "cog_image":
      if (layer.payload.imageUrl || layer.payload.tileUrlTemplate) score += 4;
      break;
    case "geojson_vector":
      if (layer.payload.data) score += 4;
      break;
    case "deck_overlay":
      if (Object.keys(layer.payload.deckProps).length > 0) score += 4;
      break;
    case "hillshade_mdow":
      if (layer.payload.imageUrl || layer.payload.tileUrlTemplate) score += 4;
      break;
    case "pmtiles_vector":
      if (layer.payload.pmtilesUrl) score += 4;
      break;
    case "aoi_outline":
      if (layer.payload.geojson || layer.payload.bbox) score += 3;
      break;
    case "terrain_dem":
      if (layer.payload.demUrlTemplate) score += 3;
      break;
  }
  return score;
}

export interface LegacySwipeLike {
  enabled?: boolean;
  active?: boolean;
  leftLayerId?: string | null;
  rightLayerId?: string | null;
  positionPct?: number;
  splitRatio?: number;
}

export interface LegacyWorkspaceMigrationInput {
  workspaceId?: MapWorkspaceId;
  /** Legacy mapLayerStore.ts `orderedLayerIds` OR mapLayerRegistry.ts `order`. */
  orderedLayerIds?: readonly string[];
  order?: readonly string[];
  /** Legacy mapLayerStore.ts / mapLayerRegistry.ts `layersById`. */
  layersById?: Readonly<Record<string, LegacyLayerRecordLike>>;
  /** Legacy geeMapLayerStore `layers` array. */
  layers?: readonly LegacyLayerRecordLike[];
  /** Legacy `groupVisible`: either `{ overlay, vector }` or 6-group record. */
  groupVisible?: Partial<Record<LayerGroupId | "overlay" | "vector", boolean>>;
  groupCollapsed?: Partial<Record<LayerGroupId, boolean>>;
  swipe?: LegacySwipeLike | null;
  inspectedLayerId?: string | null;
  probeLayerId?: string | null;
  viewportCommand?: { nonce?: number; bbox?: unknown; layerId?: string | null } | null;
  zoomCommand?: { nonce?: number; bbox?: unknown; layerId?: string | null } | null;
  zoomTarget?: { nonce?: number; bbox?: unknown } | null;
  revision?: number;
}

/**
 * Pure migration from any legacy workspace state (`mapLayerStore.ts` v1,
 * `mapLayerRegistry.ts`, or `geeMapLayerStore`) into a canonical
 * `UnifiedWorkspaceSnapshot`.
 */
export function migrateLegacyWorkspaceState(
  input: LegacyWorkspaceMigrationInput,
  now = Date.now(),
): UnifiedWorkspaceSnapshot {
  if (!input || typeof input !== "object" || Array.isArray(input)) {
    return {
      workspaceId: "manual",
      orderedLayerIds: [],
      layersById: {},
      groupVisible: createDefaultGroupVisibility(),
      groupCollapsed: createDefaultGroupCollapsed(),
      swipe: createDefaultSwipeState(),
      inspectedLayerId: null,
      probeLayerId: null,
      viewportCommand: null,
      revision: 0,
    };
  }

  const workspaceId: MapWorkspaceId = normalizeUnifiedWorkspaceId(input.workspaceId);
  const layersById: Record<string, UnifiedMapLayer> = {};
  const rawOrder: string[] = [];

  const absorb = (rawRecord: unknown): string | null => {
    if (!rawRecord || typeof rawRecord !== "object" || Array.isArray(rawRecord)) return null;
    const rec = rawRecord as LegacyLayerRecordLike;
    if (typeof rec.id !== "string" || !rec.id.trim()) return null;
    const migrated = migrateLegacyLayerRecord(workspaceId, rec, now);
    const existing = layersById[migrated.id];
    if (!existing) {
      layersById[migrated.id] = migrated;
    } else if (scoreLayerRichness(migrated) > scoreLayerRichness(existing)) {
      layersById[migrated.id] = {
        ...existing,
        ...migrated,
        pinned: existing.pinned || migrated.pinned,
      };
    } else if (migrated.pinned && !existing.pinned) {
      layersById[migrated.id] = {
        ...existing,
        pinned: true,
      };
    }
    return migrated.id;
  };

  const layersByIdMap =
    input.layersById && typeof input.layersById === "object" && !Array.isArray(input.layersById)
      ? input.layersById
      : null;

  // 1. Absorb ordered IDs first so user ordering is preserved.
  const inputOrder = Array.isArray(input.orderedLayerIds)
    ? input.orderedLayerIds
    : Array.isArray(input.order)
      ? input.order
      : [];
  for (const rawId of inputOrder) {
    if (typeof rawId !== "string" || !rawId.trim()) continue;
    const stripped = stripLegacyGeePrefix(rawId);
    if (stripped) rawOrder.push(stripped);
    const rec = layersByIdMap?.[rawId];
    if (rec && typeof rec === "object" && !Array.isArray(rec)) {
      absorb({ ...rec, id: typeof rec.id === "string" && rec.id.trim() ? rec.id : rawId });
    }
  }

  // 2. Absorb any remaining layersById entries.
  if (layersByIdMap) {
    for (const [key, rec] of Object.entries(layersByIdMap)) {
      if (!rec || typeof rec !== "object" || Array.isArray(rec)) continue;
      const effectiveId =
        typeof rec.id === "string" && rec.id.trim()
          ? rec.id
          : typeof key === "string" && key.trim()
            ? key
            : "";
      if (!effectiveId) continue;
      const absorbedId = absorb({ ...rec, id: effectiveId });
      if (absorbedId) rawOrder.push(absorbedId);
    }
  }

  // 3. Absorb legacy geeMapLayerStore `layers[]` array.
  if (Array.isArray(input.layers)) {
    for (const rec of input.layers) {
      if (!rec || typeof rec !== "object" || Array.isArray(rec)) continue;
      const absorbedId = absorb(rec);
      if (absorbedId) rawOrder.push(absorbedId);
    }
  }

  const orderedLayerIds = sortOrderedLayerIdsByStrata(rawOrder, layersById);

  // 4. Map legacy 2-group `{ overlay, vector }` or 6-group visibility cleanly.
  const defaultVis = createDefaultGroupVisibility();
  const gv = asRecord(input.groupVisible);
  const overlayVis = typeof gv.overlay === "boolean" ? gv.overlay : undefined;
  const vectorVis = typeof gv.vector === "boolean" ? gv.vector : undefined;
  const groupVisible: Record<LayerGroupId, boolean> = {
    aoi: typeof gv.aoi === "boolean" ? gv.aoi : defaultVis.aoi,
    vectors_top:
      typeof gv.vectors_top === "boolean"
        ? gv.vectors_top
        : (vectorVis ?? defaultVis.vectors_top),
    search_footprints:
      typeof gv.search_footprints === "boolean"
        ? gv.search_footprints
        : (vectorVis ?? defaultVis.search_footprints),
    rasters:
      typeof gv.rasters === "boolean" ? gv.rasters : (overlayVis ?? defaultVis.rasters),
    terrain_relief:
      typeof gv.terrain_relief === "boolean"
        ? gv.terrain_relief
        : (overlayVis ?? defaultVis.terrain_relief),
    basemap: typeof gv.basemap === "boolean" ? gv.basemap : defaultVis.basemap,
  };

  const defaultCollapsed = createDefaultGroupCollapsed();
  const gc = asRecord(input.groupCollapsed);
  const groupCollapsed: Record<LayerGroupId, boolean> = { ...defaultCollapsed };
  for (const groupId of LAYER_GROUP_IDS) {
    if (typeof gc[groupId] === "boolean") {
      groupCollapsed[groupId] = gc[groupId] as boolean;
    }
  }

  // 5. Migrate swipe state with `gee:` prefix stripping, swipeEligible check & ratio normalization.
  const rawSwipe =
    input.swipe && typeof input.swipe === "object" && !Array.isArray(input.swipe)
      ? input.swipe
      : null;
  let swipe: SwipeState = createDefaultSwipeState();
  if (rawSwipe) {
    const leftRaw =
      typeof rawSwipe.leftLayerId === "string" ? stripLegacyGeePrefix(rawSwipe.leftLayerId) : null;
    const rightRaw =
      typeof rawSwipe.rightLayerId === "string" ? stripLegacyGeePrefix(rawSwipe.rightLayerId) : null;
    const left = leftRaw && layersById[leftRaw]?.swipeEligible ? leftRaw : null;
    const right = rightRaw && layersById[rightRaw]?.swipeEligible ? rightRaw : null;
    const ratio =
      typeof rawSwipe.splitRatio === "number" && Number.isFinite(rawSwipe.splitRatio)
        ? clamp(rawSwipe.splitRatio, 0.02, 0.98)
        : typeof rawSwipe.positionPct === "number" && Number.isFinite(rawSwipe.positionPct)
          ? clamp(rawSwipe.positionPct / 100, 0.02, 0.98)
          : 0.5;
    const activeFlag = Boolean(rawSwipe.active ?? rawSwipe.enabled);
    swipe = {
      active: Boolean(activeFlag && left && right && left !== right),
      leftLayerId: left,
      rightLayerId: right,
      splitRatio: ratio,
    };
  }

  // 6. Migrate inspector / probe / viewport command.
  const inspectedRaw =
    typeof input.inspectedLayerId === "string"
      ? stripLegacyGeePrefix(input.inspectedLayerId)
      : null;
  const probeRaw =
    typeof input.probeLayerId === "string" ? stripLegacyGeePrefix(input.probeLayerId) : null;

  const rawViewport = input.viewportCommand ?? input.zoomCommand ?? input.zoomTarget;
  const viewportObj =
    rawViewport && typeof rawViewport === "object" && !Array.isArray(rawViewport)
      ? rawViewport
      : null;
  const viewportBbox = viewportObj ? normalizeBbox(viewportObj.bbox) : undefined;
  const viewportLayerId =
    viewportObj && "layerId" in viewportObj && typeof viewportObj.layerId === "string"
      ? stripLegacyGeePrefix(viewportObj.layerId)
      : null;

  return {
    workspaceId,
    orderedLayerIds,
    layersById,
    groupVisible,
    groupCollapsed,
    swipe,
    inspectedLayerId: inspectedRaw && layersById[inspectedRaw] ? inspectedRaw : null,
    probeLayerId: probeRaw && layersById[probeRaw] ? probeRaw : null,
    viewportCommand: viewportBbox
      ? {
          nonce:
            typeof viewportObj?.nonce === "number" && Number.isFinite(viewportObj.nonce)
              ? viewportObj.nonce
              : 1,
          bbox: viewportBbox,
          layerId: viewportLayerId && layersById[viewportLayerId] ? viewportLayerId : null,
        }
      : null,
    revision: typeof input.revision === "number" && Number.isFinite(input.revision) ? input.revision : 0,
  };
}

/**
 * Reads persisted state from `storage`. If `eostage.unifiedMapLayers.v2` already
 * exists and is valid, returns it directly. Otherwise probes `legacyKeys`,
 * migrates any discovered v1 snapshot into `eostage.unifiedMapLayers.v2`, and
 * leaves legacy keys untouched so rollback remains safe.
 */
export function migrateLegacyStorage(
  storage: StorageAdapter | null | undefined,
  legacyKeys: readonly string[] = DEFAULT_LEGACY_STORAGE_KEYS,
  targetKey: string = UNIFIED_MAP_LAYERS_STORAGE_KEY,
): UnifiedMapLayerStoreSnapshot | null {
  if (!storage) return null;

  // 1. Prefer existing v2 payload when present and valid.
  try {
    const existingV2 = storage.getItem(targetKey);
    if (existingV2) {
      const hydrated = hydrateStoreFromPersisted(JSON.parse(existingV2));
      if (hydrated) return hydrated;
    }
  } catch {
    // Fall through to legacy migration if v2 is corrupted.
  }

  // 2. Scan ALL legacy keys, merge & deduplicate workspaces/layers into v2 (leaving legacy keys intact).
  const mergedWorkspaces: Record<string, UnifiedWorkspaceSnapshot> = {};

  for (const key of legacyKeys) {
    try {
      const rawText = storage.getItem(key);
      if (!rawText) continue;
      const parsed: unknown = JSON.parse(rawText);
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) continue;

      const obj = parsed as Record<string, unknown>;
      const bucketWorkspaces: Record<string, UnifiedWorkspaceSnapshot> = {};

      if (obj.workspaces && typeof obj.workspaces === "object" && !Array.isArray(obj.workspaces)) {
        for (const [wsId, wsRaw] of Object.entries(obj.workspaces as Record<string, unknown>)) {
          if (!wsRaw || typeof wsRaw !== "object" || Array.isArray(wsRaw)) continue;
          try {
            const normalizedWsId = normalizeUnifiedWorkspaceId(wsId);
            bucketWorkspaces[normalizedWsId] = migrateLegacyWorkspaceState({
              ...(wsRaw as LegacyWorkspaceMigrationInput),
              workspaceId: normalizedWsId,
            });
          } catch {
            // Skip corrupted workspace entry without aborting sibling workspaces.
          }
        }
      } else if (
        Array.isArray(obj.layers) ||
        (obj.layersById && typeof obj.layersById === "object" && !Array.isArray(obj.layersById))
      ) {
        const wsId = normalizeUnifiedWorkspaceId(
          typeof obj.workspaceId === "string" ? obj.workspaceId : "manual",
        );
        bucketWorkspaces[wsId] = migrateLegacyWorkspaceState({
          ...(obj as LegacyWorkspaceMigrationInput),
          workspaceId: wsId,
        });
      } else {
        continue;
      }

      for (const [wsId, incomingWs] of Object.entries(bucketWorkspaces)) {
        // Filter reserved/ephemeral WorkbenchMap layers out of migrated legacy snapshots.
        const filteredIncomingOrder = incomingWs.orderedLayerIds.filter((id) => {
          const layer = incomingWs.layersById[id];
          return Boolean(layer && !isEphemeralUnifiedLayer(layer));
        });
        const filteredIncomingById: Record<string, UnifiedMapLayer> = {};
        for (const id of filteredIncomingOrder) {
          filteredIncomingById[id] = incomingWs.layersById[id];
        }
        const cleanedIncoming: UnifiedWorkspaceSnapshot = {
          ...incomingWs,
          orderedLayerIds: filteredIncomingOrder,
          layersById: filteredIncomingById,
        };

        const existingWs = mergedWorkspaces[wsId];
        if (!existingWs) {
          mergedWorkspaces[wsId] = cleanedIncoming;
          continue;
        }
        // Merge & deduplicate by bare ID using richness/pinned precedence so a richer
        // or pinned record in a later bucket upgrades a sparse stub from an earlier bucket.
        const nextLayersById: Record<string, UnifiedMapLayer> = { ...existingWs.layersById };
        const nextOrder = [...existingWs.orderedLayerIds];
        const seenIds = new Set(nextOrder);
        for (const id of cleanedIncoming.orderedLayerIds) {
          const incomingLayer = cleanedIncoming.layersById[id];
          if (!incomingLayer) continue;
          const existingLayer = nextLayersById[id];
          if (!existingLayer) {
            seenIds.add(id);
            nextLayersById[id] = incomingLayer;
            nextOrder.push(id);
          } else if (scoreLayerRichness(incomingLayer) > scoreLayerRichness(existingLayer)) {
            nextLayersById[id] = {
              ...existingLayer,
              ...incomingLayer,
              pinned: existingLayer.pinned || incomingLayer.pinned,
            };
          } else if (incomingLayer.pinned && !existingLayer.pinned) {
            nextLayersById[id] = {
              ...existingLayer,
              pinned: true,
            };
          }
        }
        const sortedOrder = sortOrderedLayerIdsByStrata(nextOrder, nextLayersById);
        const swipe =
          existingWs.swipe.active
            ? existingWs.swipe
            : cleanedIncoming.swipe.active &&
                cleanedIncoming.swipe.leftLayerId &&
                cleanedIncoming.swipe.rightLayerId &&
                nextLayersById[cleanedIncoming.swipe.leftLayerId]?.swipeEligible &&
                nextLayersById[cleanedIncoming.swipe.rightLayerId]?.swipeEligible
              ? cleanedIncoming.swipe
              : existingWs.swipe;
        mergedWorkspaces[wsId] = {
          ...existingWs,
          orderedLayerIds: sortedOrder,
          layersById: nextLayersById,
          swipe,
        };
      }
    } catch {
      // Corrupted legacy key must never throw or block subsequent legacyKeys.
      continue;
    }
  }

  if (Object.keys(mergedWorkspaces).length === 0) {
    return null;
  }

  const migratedSnapshot: UnifiedMapLayerStoreSnapshot = {
    schemaVersion: 2,
    version: 1,
    workspaces: mergedWorkspaces,
  };

  try {
    const persistedV2 = dehydrateStoreSnapshot(migratedSnapshot);
    storage.setItem(targetKey, JSON.stringify(persistedV2));
  } catch {
    // Storage write failure must never block in-memory migration.
  }
  return migratedSnapshot;
}
