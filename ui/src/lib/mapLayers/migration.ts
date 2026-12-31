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
  isDefaultSwipeEligible,
  resolveDefaultGroupAndAnchor,
  sortOrderedLayerIdsByStrata,
} from "./unifiedZOrder.ts";
import {
  UNIFIED_MAP_LAYERS_STORAGE_KEY,
  createDefaultGroupCollapsed,
  createDefaultGroupVisibility,
  createDefaultSwipeState,
  dehydrateStoreSnapshot,
  hydrateStoreFromPersisted,
  type StorageAdapter,
} from "./unifiedPersistence.ts";

const VALID_UNIFIED_ORIGINS = new Set<string>(LAYER_ORIGINS);

/** Known Open Science / Open Geodata dataset prefixes and identifiers. */
const OPEN_SCIENCE_DATASET_PATTERNS: readonly RegExp[] = [
  /^open[_-]?(?:science|geodata)/i,
  /^copernicus[_-]?dem/i,
  /^glo[_-]?(?:30|90)/i,
  /^srtm/i,
  /^nasadem/i,
  /^fabdem/i,
  /^worldcover/i,
  /^esa[_-]?worldcover/i,
  /^overture/i,
  /^hydro(?:basins|rivers|sheds)/i,
  /^gadm/i,
];

export const DEFAULT_LEGACY_STORAGE_KEYS: readonly string[] = [
  "eostage.mapLayers.v1",
  "eostage.mapLayerStore.v1",
  "eostage.geeMapLayers.v1",
];

/**
 * Strips one or more leading legacy `gee:` prefixes from a layer ID.
 * Preserves the original string if stripping would yield an empty ID.
 */
export function stripLegacyGeePrefix(rawId: string): string {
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
  return OPEN_SCIENCE_DATASET_PATTERNS.some((pattern) => pattern.test(trimmed));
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
  const kind = legacy.kind;
  const sourceKind = legacy.sourceKind;
  const origin = legacy.origin;
  const datasetId =
    legacy.datasetId ??
    (typeof legacy.provenance?.datasetId === "string" ? legacy.provenance.datasetId : undefined) ??
    (typeof legacy.metadata?.legacyDatasetId === "string" ? legacy.metadata.legacyDatasetId : undefined);
  const operation =
    legacy.operation ??
    (typeof legacy.provenance?.operation === "string" ? legacy.provenance.operation : undefined);
  const filePath =
    legacy.localPath ??
    legacy.outputPath ??
    (typeof legacy.provenance?.localPath === "string" ? legacy.provenance.localPath : undefined) ??
    (typeof legacy.provenance?.filePath === "string" ? legacy.provenance.filePath : undefined);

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

  // 3. InSAR products
  if (
    sourceKind === "insar_deck" ||
    kind === "insar_deck" ||
    origin === "insar" ||
    origin === "insar_product" ||
    datasetId === "insar_deck" ||
    bareId.startsWith("insar-") ||
    bareId.startsWith("insar_")
  ) {
    return "insar_product";
  }

  // 4. GeoCompute / GeoVector (must precede generic localPath check!)
  if (
    sourceKind === "geo_compute" ||
    origin === "geo_compute" ||
    datasetId === "geo_compute" ||
    datasetId === "geo_vector" ||
    operation === "geo_vector" ||
    bareId.startsWith("geo-vector:") ||
    bareId.startsWith("geo-compute:")
  ) {
    return "geo_compute";
  }

  // 5. Open Science / Open Geodata
  if (
    origin === "open_science" ||
    origin === "geodata" ||
    kind === "dem_geodata" ||
    bareId.startsWith("open-science:") ||
    bareId.startsWith("open-geodata:") ||
    isOpenScienceDataset(datasetId)
  ) {
    return "open_science";
  }

  // 6. Search footprints / Catalog overlays
  if (
    sourceKind === "catalog_overlay" ||
    kind === "scene_footprint" ||
    origin === "search_footprint"
  ) {
    return "search_footprint";
  }

  // 7. Local files (GeoTIFF, SHP, KML, KMZ, GeoJSON, GPKG, PMTiles)
  if (
    sourceKind === "local_file" ||
    sourceKind === "local_raster" ||
    sourceKind === "local_vector" ||
    kind === "local_raster" ||
    kind === "local_vector" ||
    kind === "local_artifact" ||
    origin === "local" ||
    origin === "local_file" ||
    bareId.startsWith("local-gis:") ||
    Boolean(filePath)
  ) {
    return "local_file";
  }

  // 8. Already a valid unified origin
  if (origin && VALID_UNIFIED_ORIGINS.has(origin)) {
    return origin as LayerOrigin;
  }

  return "gee_cloud";
}

function buildUnifiedPayload(
  legacy: LegacyLayerRecordLike,
  origin: LayerOrigin,
  bbox?: BboxTuple,
): { renderKind: LayerRenderKind; payload: LayerRenderPayload; isPlaceLabels: boolean } {
  const isPlaceLabels = legacy.kind === "place_labels";
  const spec = legacy.renderSpec;

  if (origin === "aoi_boundary") {
    const geojson =
      (legacy.source?.geojson && typeof legacy.source.geojson === "object"
        ? (legacy.source.geojson as Record<string, unknown>)
        : null) ??
      (spec?.renderKind === "vector_geojson" && spec.data && typeof spec.data === "object"
        ? (spec.data as Record<string, unknown>)
        : null) ??
      legacy.vectorGeoJson ??
      null;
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
        demUrlTemplate: legacy.source?.tileUrlTemplate ?? legacy.tileUrlTemplate ?? "",
      },
      isPlaceLabels: false,
    };
  }

  // Map legacy MapLayerRegistry renderSpec kinds
  if (spec && typeof spec.renderKind === "string") {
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
                : stripLegacyGeePrefix(legacy.id),
            deckLayerType:
              typeof spec.deckLayerType === "string" ? spec.deckLayerType : "ScatterplotLayer",
            deckProps:
              spec.deckProps && typeof spec.deckProps === "object"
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
  const tileUrl = legacy.tileUrlTemplate ?? legacy.source?.tileUrlTemplate ?? null;
  const imageUrl = legacy.previewDataUrl ?? legacy.source?.imageUrl ?? null;
  const geojson =
    legacy.vectorGeoJson ??
    (legacy.source?.geojson && typeof legacy.source.geojson === "object"
      ? (legacy.source.geojson as Record<string, unknown>)
      : null);

  const filePath = legacy.localPath ?? legacy.outputPath;
  if (filePath && filePath.toLowerCase().endsWith(".pmtiles")) {
    return {
      renderKind: "pmtiles_vector",
      payload: {
        renderKind: "pmtiles_vector",
        pmtilesUrl: filePath,
        ...(bbox ? { bounds: bbox } : {}),
      },
      isPlaceLabels: false,
    };
  }

  if (
    geojson &&
    !tileUrl &&
    !imageUrl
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

  if (tileUrl) {
    return {
      renderKind: "xyz_tile",
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: tileUrl,
        ...(imageUrl ? { previewDataUrl: imageUrl } : {}),
        ...(legacy.source?.maxZoom !== undefined ? { maxZoom: legacy.source.maxZoom } : {}),
        ...(legacy.source?.attribution ? { attribution: legacy.source.attribution } : {}),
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
  const rawLegend = legacy.legend;
  const continuous =
    rawLegend && typeof rawLegend.continuous === "object" && rawLegend.continuous
      ? (rawLegend.continuous as Record<string, unknown>)
      : null;
  const items = Array.isArray(rawLegend?.items) ? rawLegend.items : null;
  const palette =
    (Array.isArray(continuous?.palette) ? (continuous.palette as string[]) : undefined) ??
    (Array.isArray(legacy.palette) && legacy.palette.length > 0 ? [...legacy.palette] : undefined) ??
    (Array.isArray(legacy.style?.palette) ? (legacy.style.palette as string[]) : undefined);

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
  if (typeof rawLegend?.note === "string") {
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
  const bbox = normalizeBbox(legacy.bbox) ?? normalizeBbox(legacy.source?.bbox);
  const { renderKind, payload, isPlaceLabels } = buildUnifiedPayload(legacy, origin, bbox);
  const { groupId, zSlot } = resolveDefaultGroupAndAnchor(origin, renderKind, { isPlaceLabels });

  const legacyStyle = legacy.style ?? {};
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
    legacy.colormapId ??
    (typeof legacy.metadata?.colormapId === "string" ? legacy.metadata.colormapId : undefined) ??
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
    ...(Array.isArray(legacy.referenceLatLon) && legacy.referenceLatLon.length === 2
      ? { referenceLatLon: [legacy.referenceLatLon[0], legacy.referenceLatLon[1]] as [number, number] }
      : {}),
    ...(typeof legacyStyle.vectorStrokeColor === "string"
      ? { strokeColor: legacyStyle.vectorStrokeColor }
      : {}),
    ...(typeof legacyStyle.vectorStrokeWidth === "number"
      ? { strokeWidth: legacyStyle.vectorStrokeWidth }
      : {}),
    ...(typeof legacyStyle.vectorFillColor === "string"
      ? { fillColor: legacyStyle.vectorFillColor }
      : {}),
    ...(typeof legacyStyle.vectorFillOpacity === "number"
      ? { fillOpacity: clamp(legacyStyle.vectorFillOpacity, 0, 1) }
      : {}),
    ...(typeof legacyStyle.vectorPointRadius === "number"
      ? { pointRadius: legacyStyle.vectorPointRadius }
      : {}),
    ...(legend ? { legend } : {}),
  };

  const rawProv = legacy.provenance ?? {};
  const filePath =
    legacy.localPath ??
    legacy.outputPath ??
    (typeof rawProv.localPath === "string" ? rawProv.localPath : undefined) ??
    (typeof rawProv.filePath === "string" ? rawProv.filePath : undefined);
  const agentTurnSeq =
    typeof rawProv.agentTurnSeq === "number" && Number.isFinite(rawProv.agentTurnSeq)
      ? rawProv.agentTurnSeq
      : typeof legacy.createdAtEventSeq === "number" && Number.isFinite(legacy.createdAtEventSeq)
        ? legacy.createdAtEventSeq
        : undefined;
  const datasetId =
    legacy.datasetId ??
    (typeof rawProv.datasetId === "string" ? rawProv.datasetId : undefined);
  const sceneId =
    legacy.sceneId ??
    legacy.source?.sceneId ??
    (typeof rawProv.sceneId === "string" ? rawProv.sceneId : undefined) ??
    undefined;
  const artifactId =
    legacy.artifactId ??
    (typeof rawProv.artifactId === "string" ? rawProv.artifactId : undefined);
  const operation =
    legacy.operation ??
    (typeof rawProv.operation === "string" ? rawProv.operation : undefined);
  const insarProjectId =
    legacy.insarProjectId ??
    (typeof rawProv.insarProjectId === "string" ? rawProv.insarProjectId : undefined);
  const fileFormat =
    inferFileFormatFromPath(filePath) ??
    (origin === "insar_product" ? "insar" : origin === "xyz_basemap" ? "xyz" : undefined);

  const provenance: LayerProvenance = {
    ...(filePath ? { filePath } : {}),
    ...(datasetId ? { datasetId } : {}),
    ...(sceneId ? { sceneId } : {}),
    ...(artifactId ? { artifactId } : {}),
    ...(operation ? { operation } : {}),
    ...(insarProjectId ? { insarProjectId } : {}),
    ...(legacy.mintpyWorkspaceDir ? { mintpyWorkspaceDir: legacy.mintpyWorkspaceDir } : {}),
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
    ...(legacy.subtitle !== undefined ? { subtitle: legacy.subtitle } : {}),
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
    ...(legacy.metadata ? { metadata: { ...legacy.metadata } } : {}),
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
  const workspaceId: MapWorkspaceId = input.workspaceId ?? "manual";
  const layersById: Record<string, UnifiedMapLayer> = {};
  const rawOrder: string[] = [];

  const absorb = (rawRecord: LegacyLayerRecordLike): void => {
    if (!rawRecord || typeof rawRecord.id !== "string" || !rawRecord.id.trim()) return;
    const migrated = migrateLegacyLayerRecord(workspaceId, rawRecord, now);
    const existing = layersById[migrated.id];
    if (!existing) {
      layersById[migrated.id] = migrated;
    } else if (scoreLayerRichness(migrated) > scoreLayerRichness(existing)) {
      layersById[migrated.id] = {
        ...existing,
        ...migrated,
        pinned: existing.pinned || migrated.pinned,
      };
    }
  };

  // 1. Absorb ordered IDs first so user ordering is preserved.
  const inputOrder = input.orderedLayerIds ?? input.order ?? [];
  for (const rawId of inputOrder) {
    if (typeof rawId !== "string" || !rawId.trim()) continue;
    rawOrder.push(stripLegacyGeePrefix(rawId));
    const rec = input.layersById?.[rawId];
    if (rec) absorb(rec);
  }

  // 2. Absorb any remaining layersById entries.
  if (input.layersById) {
    for (const [key, rec] of Object.entries(input.layersById)) {
      if (!rec) continue;
      absorb({ ...rec, id: rec.id || key });
      rawOrder.push(stripLegacyGeePrefix(rec.id || key));
    }
  }

  // 3. Absorb legacy geeMapLayerStore `layers[]` array.
  if (Array.isArray(input.layers)) {
    for (const rec of input.layers) {
      if (!rec) continue;
      absorb(rec);
      rawOrder.push(stripLegacyGeePrefix(rec.id));
    }
  }

  const orderedLayerIds = sortOrderedLayerIdsByStrata(rawOrder, layersById);

  // 4. Map legacy 2-group `{ overlay, vector }` or 6-group visibility cleanly.
  const defaultVis = createDefaultGroupVisibility();
  const gv = input.groupVisible ?? {};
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

  const groupCollapsed: Record<LayerGroupId, boolean> = {
    ...createDefaultGroupCollapsed(),
    ...(input.groupCollapsed ?? {}),
  };

  // 5. Migrate swipe state with `gee:` prefix stripping & ratio normalization.
  const rawSwipe = input.swipe;
  let swipe: SwipeState = createDefaultSwipeState();
  if (rawSwipe) {
    const leftRaw =
      typeof rawSwipe.leftLayerId === "string" ? stripLegacyGeePrefix(rawSwipe.leftLayerId) : null;
    const rightRaw =
      typeof rawSwipe.rightLayerId === "string" ? stripLegacyGeePrefix(rawSwipe.rightLayerId) : null;
    const left = leftRaw && layersById[leftRaw] ? leftRaw : null;
    const right = rightRaw && layersById[rightRaw] ? rightRaw : null;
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
  const viewportBbox = rawViewport ? normalizeBbox(rawViewport.bbox) : undefined;
  const viewportLayerId =
    rawViewport && "layerId" in rawViewport && typeof rawViewport.layerId === "string"
      ? stripLegacyGeePrefix(rawViewport.layerId)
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
            typeof rawViewport?.nonce === "number" && Number.isFinite(rawViewport.nonce)
              ? rawViewport.nonce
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

  // 2. Scan legacy keys and migrate into v2 (leaving legacy keys intact).
  for (const key of legacyKeys) {
    let parsed: unknown;
    try {
      const rawText = storage.getItem(key);
      if (!rawText) continue;
      parsed = JSON.parse(rawText);
    } catch {
      continue;
    }
    if (!parsed || typeof parsed !== "object") continue;

    const obj = parsed as Record<string, unknown>;
    const workspaces: Record<string, UnifiedWorkspaceSnapshot> = {};

    if (obj.workspaces && typeof obj.workspaces === "object" && !Array.isArray(obj.workspaces)) {
      for (const [wsId, wsRaw] of Object.entries(obj.workspaces as Record<string, unknown>)) {
        if (!wsRaw || typeof wsRaw !== "object") continue;
        workspaces[wsId] = migrateLegacyWorkspaceState({
          ...(wsRaw as LegacyWorkspaceMigrationInput),
          workspaceId: wsId as MapWorkspaceId,
        });
      }
    } else if (Array.isArray(obj.layers) || (obj.layersById && typeof obj.layersById === "object")) {
      const wsId =
        typeof obj.workspaceId === "string" && obj.workspaceId.trim()
          ? (obj.workspaceId.trim() as MapWorkspaceId)
          : "manual";
      workspaces[wsId] = migrateLegacyWorkspaceState({
        ...(obj as LegacyWorkspaceMigrationInput),
        workspaceId: wsId,
      });
    } else {
      continue;
    }

    const migratedSnapshot: UnifiedMapLayerStoreSnapshot = {
      schemaVersion: 2,
      version: 1,
      workspaces,
    };

    try {
      const persistedV2 = dehydrateStoreSnapshot(migratedSnapshot);
      storage.setItem(targetKey, JSON.stringify(persistedV2));
    } catch {
      // Storage write failure must never block in-memory migration.
    }
    return migratedSnapshot;
  }

  return null;
}
