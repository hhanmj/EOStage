/**
 * Shared pure helpers for building `UnifiedMapLayerInput` records with true
 * `LayerOrigin`, reading payload fields cleanly, and mapping origins to UI
 * metadata. Zero React, DOM, or MapLibre imports (Node ESM `.ts` safe).
 */

import { getCurrentLocale, translate } from "../../i18n/index.ts";
import { stripLegacyGeePrefix } from "./migration.ts";
import { unifiedMapLayerStore } from "./unifiedMapLayerStore.ts";
import {
  type BboxTuple,
  type LayerFileFormat,
  type LayerGroupId,
  type LayerLegendSpec,
  type LayerOrigin,
  type LayerProvenance,
  type LayerStyleSpec,
  type MapWorkspaceId,
  type UnifiedMapLayer,
  type UnifiedMapLayerInput,
} from "./unifiedTypes.ts";

export interface BboxLike {
  west: number;
  south: number;
  east: number;
  north: number;
  crs?: string;
}

export const UNIFIED_LAYER_ORIGIN_LABEL_KEYS = {
  local_file: "panels.map.layerOriginLocalFile",
  open_science: "panels.map.layerOriginOpenScience",
  geo_compute: "panels.map.layerOriginGeoCompute",
  gee_cloud: "panels.map.layerOriginGeeCloud",
  insar_product: "panels.map.layerOriginInsarProduct",
  search_footprint: "panels.map.layerOriginSearchFootprint",
  xyz_basemap: "panels.map.layerOriginXyzBasemap",
  aoi_boundary: "panels.map.layerOriginAoiBoundary",
} as const satisfies Record<LayerOrigin, string>;

export const UNIFIED_LAYER_GROUP_LABEL_KEYS = {
  aoi: "panels.map.layerGroupAoi",
  vectors_top: "panels.map.layerGroupVectorsTop",
  search_footprints: "panels.map.layerGroupSearchFootprints",
  rasters: "panels.map.layerGroupRasters",
  terrain_relief: "panels.map.layerGroupTerrainRelief",
  basemap: "panels.map.layerGroupBasemap",
} as const satisfies Record<LayerGroupId, string>;

export function isValidBboxTuple(raw: unknown): raw is BboxTuple {
  return (
    Array.isArray(raw) &&
    raw.length === 4 &&
    raw.every((n) => typeof n === "number" && Number.isFinite(n)) &&
    raw[0] < raw[2] &&
    raw[1] < raw[3]
  );
}

export function isValidBboxLike(raw: BboxLike | null | undefined): raw is BboxLike {
  return Boolean(
    raw &&
      Number.isFinite(raw.west) &&
      Number.isFinite(raw.south) &&
      Number.isFinite(raw.east) &&
      Number.isFinite(raw.north) &&
      raw.west < raw.east &&
      raw.south < raw.north,
  );
}

export function bboxLikeToTuple(bbox: BboxLike | null | undefined): BboxTuple | undefined {
  if (!isValidBboxLike(bbox)) return undefined;
  return [bbox.west, bbox.south, bbox.east, bbox.north];
}

export function bboxTupleToLike(bbox: BboxTuple | null | undefined): BboxLike | null {
  if (!isValidBboxTuple(bbox)) return null;
  return {
    west: bbox[0],
    south: bbox[1],
    east: bbox[2],
    north: bbox[3],
    crs: "EPSG:4326",
  };
}

export function getUnifiedLayerTileUrl(layer: UnifiedMapLayer): string | null {
  const p = layer.payload;
  if (p.renderKind === "xyz_tile" && p.tileUrlTemplate) return p.tileUrlTemplate;
  if ((p.renderKind === "cog_image" || p.renderKind === "hillshade_mdow") && p.tileUrlTemplate) {
    return p.tileUrlTemplate;
  }
  return null;
}

export function getUnifiedLayerImageUrl(layer: UnifiedMapLayer): string | null {
  const p = layer.payload;
  if (p.renderKind === "cog_image" || p.renderKind === "hillshade_mdow") {
    return p.imageUrl ?? null;
  }
  if (p.renderKind === "xyz_tile") {
    return p.previewDataUrl ?? null;
  }
  return null;
}

export function getUnifiedLayerGeoJson(layer: UnifiedMapLayer): Record<string, unknown> | null {
  const p = layer.payload;
  if (p.renderKind === "geojson_vector") return p.data ?? null;
  if (p.renderKind === "aoi_outline") return p.geojson ?? null;
  return null;
}

export function isUnifiedLayerVector(layer: UnifiedMapLayer): boolean {
  return (
    layer.renderKind === "geojson_vector" ||
    layer.renderKind === "pmtiles_vector" ||
    layer.renderKind === "aoi_outline"
  );
}

export function isUnifiedLayerRaster(layer: UnifiedMapLayer): boolean {
  return (
    layer.renderKind === "xyz_tile" ||
    layer.renderKind === "cog_image" ||
    layer.renderKind === "hillshade_mdow"
  );
}

export function isUnifiedLayerSwipeRenderable(layer: UnifiedMapLayer): boolean {
  if (!layer.swipeEligible) return false;
  const tileUrl = getUnifiedLayerTileUrl(layer);
  if (tileUrl) return true;
  const imgUrl = getUnifiedLayerImageUrl(layer);
  return Boolean(imgUrl && isValidBboxTuple(layer.bbox));
}

export function inferFileFormatFromPath(path: string | null | undefined): LayerFileFormat | undefined {
  if (!path) return undefined;
  const clean = path.trim().split(/[\\/]/).pop() || "";
  const dot = clean.lastIndexOf(".");
  if (dot <= 0 || dot >= clean.length - 1) return undefined;
  const ext = clean.slice(dot + 1).toLowerCase();
  switch (ext) {
    case "tif":
    case "tiff":
    case "vrt":
    case "img":
      return "geotiff";
    case "cog":
      return "cog";
    case "shp":
    case "zip":
      return "shapefile";
    case "kml":
      return "kml";
    case "kmz":
      return "kmz";
    case "geojson":
    case "json":
      return "geojson";
    case "gpkg":
      return "gpkg";
    case "pmtiles":
      return "pmtiles";
    default:
      return undefined;
  }
}

export function formatFileFormatBadge(format: LayerFileFormat | undefined): string | null {
  switch (format) {
    case "geotiff":
      return "GeoTIFF";
    case "cog":
      return "COG";
    case "shapefile":
      return "SHP";
    case "kml":
      return "KML";
    case "kmz":
      return "KMZ";
    case "geojson":
      return "GeoJSON";
    case "gpkg":
      return "GPKG";
    case "pmtiles":
      return "PMTiles";
    case "xyz":
      return "XYZ";
    case "insar":
      return "InSAR";
    default:
      return null;
  }
}

/**
 * Strips internal technical `PROVIDER::...::COLLECTION::...::ITEM::` prefixes and domain slugs
 * so swipe HUD badges and status bars display human-readable sensor/scene/date labels.
 */
export function formatCleanSwipeLayerTitle(
  rawTitle: string,
  acquisitionDate?: string | null,
  fallbackLabel?: string,
): string {
  let cleaned = (rawTitle ?? "").trim();
  if (!cleaned) {
    return acquisitionDate ? String(acquisitionDate) : "";
  }

  const lowerRaw = cleaned.toLowerCase();
  const fallbackSensor =
    lowerRaw.includes("sentinel-2") || /\bs2[abc]_/i.test(cleaned)
      ? "Sentinel-2"
      : lowerRaw.includes("sentinel-1") || /\bs1[ab]_/i.test(cleaned)
        ? "Sentinel-1"
        : lowerRaw.includes("landsat") || /\bl[ce]0[89]_/i.test(cleaned)
          ? "Landsat"
          : lowerRaw.includes("nisar")
            ? "NISAR"
            : lowerRaw.includes("copernicus")
              ? "Sentinel"
              : fallbackLabel ?? translate(getCurrentLocale(), "mapWorkbench.gee.fallbackLayerTitle");

  if (cleaned.includes("::ITEM::")) {
    cleaned = cleaned.split("::ITEM::").pop()?.trim() ?? cleaned;
  }

  cleaned = cleaned
    .replace(
      /(?:PROVIDER|COLLECTION)::[A-Za-z0-9._-]+(?:::(?:PROVIDER|COLLECTION|ITEM)::[A-Za-z0-9._-]+)*(?:::|\.\.\.|…|\s+|-|\/|:)?/gi,
      "",
    )
    .replace(/(?:PROVIDER|COLLECTION)::[A-Za-z0-9._-]*(?:\.\.\.|…)?/gi, "")
    .replace(
      /\b(?:copernicus\.dataspace(?:\.[a-z0-9_-]+)*|microsoft\.planetary-computer(?:\.[a-z0-9_-]+)*|usgs\.eros(?:\.[a-z0-9_-]+)*|asf\.nasa(?:\.[a-z0-9_-]+)*|asf\.catalog(?:\.[a-z0-9_-]+)*|element84\.earth-search(?:\.[a-z0-9_-]+)*|science\.[a-z0-9._-]+)\b(?:\.\.\.|…)?[:/\s-]*/gi,
      "",
    )
    .replace(/^[:/\s._-]+|[:/\s._-]+$/g, "")
    .trim();

  const s2Match = cleaned.match(
    /^(S2[ABC])_MSIL(1C|2A)_(\d{4})(\d{2})(\d{2})T\d+_N\d+_R\d+_(T[0-9A-Z]{5})_/i,
  );
  if (s2Match) {
    const [, sat, level, yyyy, mm, dd, tile] = s2Match;
    const dateStr = acquisitionDate || `${yyyy}-${mm}-${dd}`;
    return `${sat.toUpperCase()} L${level.toUpperCase()} ${tile.toUpperCase()} (${dateStr})`;
  }

  const s1Match = cleaned.match(
    /^(S1[AB])_([A-Z0-9]+)_([A-Z0-9]+)(?:_[A-Z0-9]+)?_(\d{4})(\d{2})(\d{2})T\d+/i,
  );
  if (s1Match) {
    const [, sat, mode, prod, yyyy, mm, dd] = s1Match;
    const dateStr = acquisitionDate || `${yyyy}-${mm}-${dd}`;
    return `${sat.toUpperCase()} ${mode.toUpperCase()} ${prod.toUpperCase()} (${dateStr})`;
  }

  const licsarMatch = cleaned.match(
    /^LiCSAR_(\d{3}[AD]_\d{5}_\d{6})(?:_[0-9a-f]{12,})?_(\d{4})(\d{2})(\d{2})_(\d{4})(\d{2})(\d{2})(?:[._-](?:geo\.)?([a-z0-9]+))?/i,
  );
  if (licsarMatch) {
    const [, frameId, y1, m1, d1, y2, m2, d2, subtype] = licsarMatch;
    const shortFrame = frameId.split("_").slice(0, 2).join("_");
    const pairStr = `${y1}-${m1}-${d1}→${y2 === y1 ? `${m2}-${d2}` : `${y2}-${m2}-${d2}`}`;
    return subtype
      ? `${shortFrame} ${pairStr} (${subtype.toLowerCase()})`
      : `${shortFrame} ${pairStr}`;
  }

  const landsatMatch = cleaned.match(
    /^(L[CE]0[89])_(L[12][A-Z]+)_(\d{6})_(\d{4})(\d{2})(\d{2})_/i,
  );
  if (landsatMatch) {
    const [, sat, level, pathRow, yyyy, mm, dd] = landsatMatch;
    const dateStr = acquisitionDate || `${yyyy}-${mm}-${dd}`;
    return `${sat.toUpperCase()} ${level.toUpperCase()} ${pathRow} (${dateStr})`;
  }

  if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(cleaned)) {
    cleaned = cleaned.slice(0, 8);
  }

  if (!cleaned || cleaned === "..." || cleaned === "…") {
    cleaned = fallbackSensor;
  }

  if (
    /\b(?:dem|dsm|dtm|glo[-_]?30|glo[-_]?90|srtm|nasadem|fabdem|aw3d30|aster[\s_-]*gdem|merit[\s_-]*dem|elevation)\b|哥白尼.*高程|数字高程|高程模型/i.test(
      cleaned,
    )
  ) {
    cleaned = cleaned
      .replace(/\s*[（(]([^()（）]+)[）)]/g, (_full, inner: string) => {
        const parts = inner
          .split(/\s*[·•,，/]\s*/)
          .map((part) => part.trim())
          .filter(
            (part) =>
              part.length > 0 &&
              !/^(?:median|mean|mosaic|min|max|first|mode|sum|中值|均值|镶嵌)$/i.test(part),
          );
        return parts.length === 0 ? "" : ` (${parts.join(" · ")})`;
      })
      .replace(/\s{2,}/g, " ")
      .trim();
  }

  if (acquisitionDate && !cleaned.includes(acquisitionDate)) {
    return `${cleaned} (${acquisitionDate})`;
  }
  return cleaned;
}

export interface InsarOverlayUpsertParams {
  id: string;
  title: string;
  subtitle?: string;
  insarProjectId: string;
  productKind: string;
  workspaceDir?: string | null;
  boundsWgs84: BboxTuple;
  unit?: string;
  visible?: boolean;
  opacity?: number;
  sourceKind?: string;
  referenceLat?: number | null;
  referenceLon?: number | null;
  operation?: string;
  colormap?: string;
  stretchMode?: "auto" | "symmetric" | "asymmetric";
  vabsOverrideMmYr?: number | null;
  p98AbsMmYr?: number | null;
  vminMmYr?: number | null;
  vmaxMmYr?: number | null;
  managedByInsarMapBinding?: boolean;
  previewDataUrl?: string | null;
  tileUrlTemplate?: string | null;
  deformationTifPath?: string | null;
  coherenceTifPath?: string | null;
  legend?: LayerLegendSpec;
  metadata?: Record<string, unknown>;
}

export function buildInsarProductLayerInput(
  params: InsarOverlayUpsertParams,
): UnifiedMapLayerInput {
  const id = stripLegacyGeePrefix(params.id);
  const referenceLatLon: [number, number] | undefined =
    params.referenceLat != null &&
    params.referenceLon != null &&
    Number.isFinite(params.referenceLat) &&
    Number.isFinite(params.referenceLon)
      ? [params.referenceLat, params.referenceLon]
      : undefined;
  const style: Partial<LayerStyleSpec> = {
    visible: params.visible ?? true,
    opacity: params.opacity ?? 0.9,
    blendMode: "normal",
    ...(params.colormap ? { colormapId: params.colormap } : {}),
    ...(params.stretchMode ? { stretchMode: params.stretchMode } : {}),
    ...(params.vminMmYr != null && Number.isFinite(params.vminMmYr)
      ? { stretchVmin: params.vminMmYr }
      : {}),
    ...(params.vmaxMmYr != null && Number.isFinite(params.vmaxMmYr)
      ? { stretchVmax: params.vmaxMmYr }
      : {}),
    ...(referenceLatLon ? { referenceLatLon } : {}),
    ...(params.legend ? { legend: params.legend } : {}),
  };
  const provenance: Partial<LayerProvenance> = {
    insarProjectId: params.insarProjectId,
    ...(params.workspaceDir ? { mintpyWorkspaceDir: params.workspaceDir } : {}),
    ...(params.deformationTifPath ? { filePath: params.deformationTifPath } : {}),
    ...(params.operation ? { operation: params.operation } : {}),
    fileFormat: "insar",
  };
  const payload =
    params.tileUrlTemplate && !params.previewDataUrl
      ? {
          renderKind: "xyz_tile" as const,
          tileUrlTemplate: params.tileUrlTemplate,
          bounds: params.boundsWgs84,
        }
      : {
          renderKind: "cog_image" as const,
          ...(params.previewDataUrl ? { imageUrl: params.previewDataUrl } : {}),
          ...(params.tileUrlTemplate ? { tileUrlTemplate: params.tileUrlTemplate } : {}),
          bounds: params.boundsWgs84,
        };

  return {
    id,
    origin: "insar_product",
    renderKind: payload.renderKind,
    title: params.title,
    ...(params.subtitle ? { subtitle: params.subtitle } : {}),
    bbox: params.boundsWgs84,
    pinned: true,
    removable: true,
    reorderable: true,
    style,
    provenance,
    payload,
    metadata: {
      ...(params.metadata ?? {}),
      productKind: params.productKind,
      unit: params.unit ?? "",
      ...(params.sourceKind ? { sourceKind: params.sourceKind } : {}),
      ...(params.deformationTifPath ? { deformationTifPath: params.deformationTifPath } : {}),
      ...(params.coherenceTifPath ? { coherenceTifPath: params.coherenceTifPath } : {}),
    },
  };
}

export function upsertInsarOverlayInUnifiedStore(
  workspaceId: MapWorkspaceId,
  params: InsarOverlayUpsertParams,
  options?: { autoZoom?: boolean },
): UnifiedMapLayer {
  return unifiedMapLayerStore.upsertLayer(
    workspaceId,
    buildInsarProductLayerInput(params),
    {
      autoZoom: options?.autoZoom ?? true,
      placeOnTop: true,
      preserveExistingStyle: false,
    },
  );
}

export function syncInsarOverlayToUnifiedStore(
  workspaceId: MapWorkspaceId,
  params: {
    id: string;
    colormap?: string;
    stretchMode?: "auto" | "symmetric" | "asymmetric";
    vminMmYr?: number | null;
    vmaxMmYr?: number | null;
    referenceLat?: number | null;
    referenceLon?: number | null;
    previewDataUrl?: string | null;
    boundsWgs84?: BboxTuple | BboxLike;
    visible?: boolean;
    opacity?: number;
    unit?: string;
    legend?: LayerLegendSpec;
  },
): boolean {
  const id = stripLegacyGeePrefix(params.id);
  const existing = unifiedMapLayerStore.getWorkspaceSnapshot(workspaceId).layersById[id];
  if (!existing) return false;
  unifiedMapLayerStore.updateLayerStyle(workspaceId, id, {
    ...(params.visible !== undefined ? { visible: params.visible } : {}),
    ...(params.opacity !== undefined ? { opacity: params.opacity } : {}),
    ...(params.colormap !== undefined ? { colormapId: params.colormap } : {}),
    ...(params.stretchMode !== undefined ? { stretchMode: params.stretchMode } : {}),
    ...(params.vminMmYr != null && Number.isFinite(params.vminMmYr)
      ? { stretchVmin: params.vminMmYr }
      : {}),
    ...(params.vmaxMmYr != null && Number.isFinite(params.vmaxMmYr)
      ? { stretchVmax: params.vmaxMmYr }
      : {}),
    ...(params.referenceLat != null &&
    params.referenceLon != null &&
    Number.isFinite(params.referenceLat) &&
    Number.isFinite(params.referenceLon)
      ? { referenceLatLon: [params.referenceLat, params.referenceLon] as [number, number] }
      : {}),
    ...(params.legend ? { legend: params.legend } : {}),
  });
  const boundsTuple = Array.isArray(params.boundsWgs84)
    ? (isValidBboxTuple(params.boundsWgs84) ? params.boundsWgs84 : undefined)
    : bboxLikeToTuple(params.boundsWgs84);
  if (params.previewDataUrl && boundsTuple) {
    unifiedMapLayerStore.updateLayerMeta(workspaceId, id, {
      bbox: boundsTuple,
      payload: {
        renderKind: "cog_image",
        imageUrl: params.previewDataUrl,
        bounds: boundsTuple,
      },
    });
  }
  return true;
}

export function buildLocalFileLayerInput(params: {
  id: string;
  title: string;
  subtitle?: string;
  filePath: string;
  kind: "raster" | "vector";
  bbox: BboxTuple;
  previewDataUrl?: string | null;
  vectorGeoJson?: Record<string, unknown> | null;
  aoiGeometry?: Record<string, unknown> | null;
  aoiGeometryDeferred?: boolean;
  opacity?: number;
  colormapId?: string | null;
  stretchVmin?: number | null;
  stretchVmax?: number | null;
  palette?: string[];
  zeroAnchored?: boolean;
  unit?: string;
  pinned?: boolean;
  createdAtEventSeq?: number | null;
}): UnifiedMapLayerInput {
  const id = stripLegacyGeePrefix(params.id);
  const fileFormat = inferFileFormatFromPath(params.filePath);
  const isVector = params.kind === "vector";
  const hasRange =
    !isVector &&
    params.stretchVmin != null &&
    params.stretchVmax != null &&
    Number.isFinite(params.stretchVmin) &&
    Number.isFinite(params.stretchVmax);
  const legend: LayerLegendSpec | undefined =
    !isVector && hasRange
      ? {
          min: params.stretchVmin as number,
          max: params.stretchVmax as number,
          unit: params.unit || undefined,
          palette: params.palette && params.palette.length >= 2 ? [...params.palette] : undefined,
          zeroAnchored: params.zeroAnchored,
        }
      : undefined;

  return {
    id,
    origin: "local_file",
    renderKind: isVector ? "geojson_vector" : "cog_image",
    title: params.title,
    subtitle: params.subtitle ?? (formatFileFormatBadge(fileFormat) ?? undefined),
    bbox: params.bbox,
    pinned: params.pinned ?? false,
    removable: true,
    reorderable: true,
    style: {
      visible: true,
      opacity: params.opacity ?? (isVector ? 0.95 : 0.9),
      blendMode: "normal",
      ...(params.colormapId ? { colormapId: params.colormapId } : {}),
      ...(hasRange
        ? {
            stretchVmin: params.stretchVmin as number,
            stretchVmax: params.stretchVmax as number,
          }
        : {}),
      ...(legend ? { legend } : {}),
    },
    provenance: {
      filePath: params.filePath,
      fileFormat,
      operation: params.kind,
      ...(params.createdAtEventSeq != null && Number.isFinite(params.createdAtEventSeq)
        ? { agentTurnSeq: params.createdAtEventSeq }
        : {}),
    },
    payload: isVector
      ? {
          renderKind: "geojson_vector",
          data: params.vectorGeoJson ?? null,
          aoiGeometry: params.aoiGeometry ?? null,
          aoiGeometryDeferred: Boolean(params.aoiGeometryDeferred),
        }
      : {
          renderKind: "cog_image",
          imageUrl: params.previewDataUrl ?? undefined,
          bounds: params.bbox,
        },
    metadata: {
      zeroAnchored: Boolean(params.zeroAnchored),
      colormapId: params.colormapId ?? null,
    },
  };
}
