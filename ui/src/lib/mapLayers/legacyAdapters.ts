/**
 * Backward-compatible adapters bridging legacy GeeMapLayer / mapLayerStore
 * shapes to the v0.2.0 unified MapLayerRegistry without mislabeling local GIS
 * files or geo-compute outputs as `gee_cloud`.
 */

import type {
  BboxTuple,
  GeoComputeLayerRecord,
  GeeCloudLayerRecord,
  LocalFileLayerRecord,
  MapLayerInput,
  MapLayerRecord,
  MapLayerRenderSpec,
  MapLayerSourceKind,
} from "./types.ts";

export interface LegacyCloudLayerLike {
  id: string;
  title: string;
  subtitle?: string;
  datasetId: string;
  operation: string;
  bbox: [number, number, number, number];
  visible: boolean;
  opacity: number;
  pinned: boolean;
  tileUrlTemplate: string | null;
  previewDataUrl?: string | null;
  vectorGeoJson?: Record<string, any> | null;
  aoiGeometry?: Record<string, any> | null;
  aoiGeometryDeferred?: boolean;
  sourceKind?: "gee" | "local_raster" | "local_vector" | "geo_compute" | "insar_deck";
  localPath?: string | null;
  visMin: number;
  visMax: number;
  palette: string[];
  colormapId?: string | null;
  stretchVmin?: number | null;
  stretchVmax?: number | null;
  zeroAnchored?: boolean;
  unit: string;
  stats?: Record<string, any> | null;
  createdAtEventSeq?: number | null;
  artifactId?: string | null;
}

export type LayerSourceBadgeKind = MapLayerSourceKind;

export function resolveSourceKindFromLegacy(layer: {
  id?: string;
  datasetId?: string;
  operation?: string;
  sourceKind?: string;
  localPath?: string | null;
}): MapLayerSourceKind {
  if (layer.sourceKind === "insar_deck" || layer.datasetId === "insar_deck") {
    return "insar_deck";
  }
  if (layer.sourceKind === "local_raster" || layer.sourceKind === "local_vector") {
    return "local_file";
  }
  if (
    layer.sourceKind === "geo_compute" ||
    layer.datasetId === "geo_compute" ||
    layer.datasetId === "geo_vector" ||
    layer.operation === "geo_vector" ||
    layer.id?.startsWith("geo-vector:") ||
    layer.id?.startsWith("geo-compute:")
  ) {
    return "geo_compute";
  }
  if (layer.id?.startsWith("local-gis:") || Boolean(layer.localPath)) {
    return "local_file";
  }
  return "gee_cloud";
}

export function getLayerSourceBadgeKind(
  layer: Pick<LegacyCloudLayerLike, "id" | "datasetId" | "sourceKind" | "localPath"> | MapLayerRecord,
): LayerSourceBadgeKind {
  if (
    "renderSpec" in layer &&
    (layer.sourceKind === "local_file" ||
      layer.sourceKind === "gee_cloud" ||
      layer.sourceKind === "geo_compute" ||
      layer.sourceKind === "catalog_overlay" ||
      layer.sourceKind === "insar_deck")
  ) {
    return layer.sourceKind;
  }
  return resolveSourceKindFromLegacy(layer);
}

export function isLocalOrNonGeeLayer(
  layer: Pick<LegacyCloudLayerLike, "id" | "datasetId" | "sourceKind" | "localPath"> | MapLayerRecord,
): boolean {
  return getLayerSourceBadgeKind(layer) !== "gee_cloud";
}

function buildRenderSpecFromLegacy(layer: LegacyCloudLayerLike): MapLayerRenderSpec {
  if (layer.vectorGeoJson && !layer.tileUrlTemplate && !layer.previewDataUrl) {
    return {
      renderKind: "vector_geojson",
      data: layer.vectorGeoJson,
      aoiGeometry: layer.aoiGeometry ?? null,
      aoiGeometryDeferred: Boolean(layer.aoiGeometryDeferred),
    };
  }
  if (layer.tileUrlTemplate) {
    return {
      renderKind: "raster_tiles",
      tileUrlTemplate: layer.tileUrlTemplate,
      previewDataUrl: layer.previewDataUrl ?? null,
      bounds: layer.bbox,
    };
  }
  if (layer.previewDataUrl) {
    return {
      renderKind: "raster_image",
      imageUrl: layer.previewDataUrl,
      bounds: layer.bbox,
    };
  }
  if (layer.vectorGeoJson) {
    return {
      renderKind: "vector_geojson",
      data: layer.vectorGeoJson,
      aoiGeometry: layer.aoiGeometry ?? null,
      aoiGeometryDeferred: Boolean(layer.aoiGeometryDeferred),
    };
  }
  return {
    renderKind: "raster_tiles",
    tileUrlTemplate: "",
    previewDataUrl: null,
    bounds: layer.bbox,
  };
}

export function legacyCloudLayerToRegistryInput(layer: LegacyCloudLayerLike): MapLayerInput {
  const sourceKind = resolveSourceKindFromLegacy(layer);
  const renderSpec = buildRenderSpecFromLegacy(layer);
  const renderKind = renderSpec.renderKind;
  const palette = Array.isArray(layer.palette) ? [...layer.palette] : [];
  const bbox: BboxTuple =
    Array.isArray(layer.bbox) && layer.bbox.length === 4
      ? [layer.bbox[0], layer.bbox[1], layer.bbox[2], layer.bbox[3]]
      : [0, 0, 0, 0];
  // Registry ids are bare: strip the legacy store-side `gee:` shell so local,
  // compute and InSAR layers are never keyed behind a GEE prefix.
  const registryId = layer.id.startsWith("gee:") ? layer.id.slice("gee:".length) : layer.id;
  const legend =
    palette.length > 0
      ? {
          continuous: {
            min: layer.visMin ?? 0,
            max: layer.visMax ?? 1,
            unit: layer.unit || undefined,
            palette,
            ...(layer.colormapId ? { colormapId: layer.colormapId } : {}),
            ...(layer.zeroAnchored !== undefined ? { zeroAnchored: layer.zeroAnchored } : {}),
          },
        }
      : {};

  const shared = {
    id: registryId,
    title: layer.title,
    subtitle: layer.subtitle,
    renderKind,
    renderSpec,
    bbox,
    visible: layer.visible ?? true,
    opacity: layer.opacity ?? 0.88,
    pinned: layer.pinned ?? false,
    removable: true,
    reorderable: true,
    swipeEligible: renderKind === "raster_tiles" || renderKind === "raster_image",
    legend,
    provenance: {
      agentTurnSeq: layer.createdAtEventSeq ?? null,
      artifactId: layer.artifactId ?? null,
      localPath: layer.localPath ?? null,
      datasetId: layer.datasetId,
      operation: layer.operation,
      createdAt: Date.now(),
    },
    style: {
      opacity: layer.opacity ?? 0.88,
      visible: layer.visible ?? true,
      visMin: layer.visMin ?? 0,
      visMax: layer.visMax ?? 1,
      palette,
    },
    metadata: {
      legacyCloudFacade: true,
      legacyDatasetId: layer.datasetId,
      legacyOperation: layer.operation,
      legacyUnit: layer.unit,
      legacyStats: layer.stats ?? null,
      legacyPreviewDataUrl: layer.previewDataUrl ?? null,
      legacyTileUrlTemplate: layer.tileUrlTemplate ?? null,
      legacyVectorGeoJson: layer.vectorGeoJson ?? null,
      legacyAoiGeometry: layer.aoiGeometry ?? null,
      legacyAoiGeometryDeferred: Boolean(layer.aoiGeometryDeferred),
      legacySourceKind: layer.sourceKind ?? null,
      ...(layer.colormapId !== undefined ? { colormapId: layer.colormapId } : {}),
      ...(layer.stretchVmin !== undefined ? { stretchVmin: layer.stretchVmin } : {}),
      ...(layer.stretchVmax !== undefined ? { stretchVmax: layer.stretchVmax } : {}),
      ...(layer.zeroAnchored !== undefined ? { zeroAnchored: layer.zeroAnchored } : {}),
    },
  };

  if (sourceKind === "local_file") {
    const localSubkind: "local_raster" | "local_vector" =
      layer.sourceKind === "local_vector" || renderKind === "vector_geojson"
        ? "local_vector"
        : "local_raster";
    return {
      ...shared,
      sourceKind: "local_file",
      localSubkind,
      localPath: layer.localPath ?? null,
      ...(layer.colormapId !== undefined ? { colormapId: layer.colormapId } : {}),
      ...(layer.stretchVmin !== undefined ? { stretchVmin: layer.stretchVmin } : {}),
      ...(layer.stretchVmax !== undefined ? { stretchVmax: layer.stretchVmax } : {}),
      ...(layer.zeroAnchored !== undefined ? { zeroAnchored: layer.zeroAnchored } : {}),
    };
  }

  if (sourceKind === "geo_compute") {
    return {
      ...shared,
      sourceKind: "geo_compute",
      operation: layer.operation,
      outputPath: layer.localPath ?? null,
      stats: layer.stats ?? null,
      ...(layer.colormapId !== undefined ? { colormapId: layer.colormapId } : {}),
      ...(layer.stretchVmin !== undefined ? { stretchVmin: layer.stretchVmin } : {}),
      ...(layer.stretchVmax !== undefined ? { stretchVmax: layer.stretchVmax } : {}),
      ...(layer.zeroAnchored !== undefined ? { zeroAnchored: layer.zeroAnchored } : {}),
    };
  }

  if (sourceKind === "insar_deck") {
    return {
      ...shared,
      sourceKind: "insar_deck",
      insarProjectId: layer.datasetId || "default",
    };
  }

  return {
    ...shared,
    sourceKind: "gee_cloud",
    datasetId: layer.datasetId,
    operation: layer.operation,
    unit: layer.unit,
    stats: layer.stats ?? null,
  };
}

export function registryRecordToLegacyCloudLayer(record: MapLayerRecord): LegacyCloudLayerLike {
  const meta = record.metadata ?? {};
  const bbox: [number, number, number, number] = record.bbox
    ? [record.bbox[0], record.bbox[1], record.bbox[2], record.bbox[3]]
    : [0, 0, 0, 0];

  const tileUrlTemplate =
    record.renderSpec.renderKind === "raster_tiles"
      ? record.renderSpec.tileUrlTemplate || null
      : ((meta.legacyTileUrlTemplate as string | null | undefined) ?? null);
  const previewDataUrl =
    record.renderSpec.renderKind === "raster_image"
      ? record.renderSpec.imageUrl
      : record.renderSpec.renderKind === "raster_tiles"
        ? (record.renderSpec.previewDataUrl ?? (meta.legacyPreviewDataUrl as string | null | undefined) ?? null)
        : ((meta.legacyPreviewDataUrl as string | null | undefined) ?? null);
  const vectorGeoJson =
    record.renderSpec.renderKind === "vector_geojson"
      ? (record.renderSpec.data as Record<string, any>)
      : ((meta.legacyVectorGeoJson as Record<string, any> | null | undefined) ?? null);
  const aoiGeometry =
    record.renderSpec.renderKind === "vector_geojson"
      ? ((record.renderSpec.aoiGeometry as Record<string, any> | null | undefined) ?? null)
      : ((meta.legacyAoiGeometry as Record<string, any> | null | undefined) ?? null);
  const aoiGeometryDeferred =
    record.renderSpec.renderKind === "vector_geojson"
      ? Boolean(record.renderSpec.aoiGeometryDeferred)
      : Boolean(meta.legacyAoiGeometryDeferred);

  let legacySourceKind: LegacyCloudLayerLike["sourceKind"] = "gee";
  if (record.sourceKind === "local_file") {
    legacySourceKind = (record as LocalFileLayerRecord).localSubkind;
  } else if (record.sourceKind === "geo_compute") {
    const orig = meta.legacySourceKind as LegacyCloudLayerLike["sourceKind"] | null | undefined;
    legacySourceKind = orig ?? "geo_compute";
  } else if (record.sourceKind === "insar_deck") {
    legacySourceKind = "insar_deck";
  }

  const datasetId =
    record.sourceKind === "gee_cloud"
      ? (record as GeeCloudLayerRecord).datasetId
      : ((meta.legacyDatasetId as string | undefined) ?? record.provenance.datasetId ?? record.sourceKind);
  const operation =
    record.sourceKind === "gee_cloud"
      ? (record as GeeCloudLayerRecord).operation
      : record.sourceKind === "geo_compute"
        ? (record as GeoComputeLayerRecord).operation
        : ((meta.legacyOperation as string | undefined) ?? record.provenance.operation ?? "overlay");
  const unit =
    record.sourceKind === "gee_cloud"
      ? (record as GeeCloudLayerRecord).unit
      : ((meta.legacyUnit as string | undefined) ?? record.legend.continuous?.unit ?? "");
  const stats =
    record.sourceKind === "gee_cloud"
      ? ((record as GeeCloudLayerRecord).stats as Record<string, any> | null | undefined) ?? null
      : record.sourceKind === "geo_compute"
        ? ((record as GeoComputeLayerRecord).stats as Record<string, any> | null | undefined) ?? null
        : ((meta.legacyStats as Record<string, any> | null | undefined) ?? null);

  return {
    id: record.id,
    title: record.title,
    subtitle: record.subtitle,
    datasetId,
    operation,
    bbox,
    visible: record.visible,
    opacity: record.opacity,
    pinned: record.pinned,
    tileUrlTemplate,
    previewDataUrl,
    vectorGeoJson,
    aoiGeometry,
    aoiGeometryDeferred,
    sourceKind: legacySourceKind,
    localPath:
      record.sourceKind === "local_file"
        ? (record as LocalFileLayerRecord).localPath
        : record.provenance.localPath ?? null,
    visMin: record.style.visMin ?? record.legend.continuous?.min ?? 0,
    visMax: record.style.visMax ?? record.legend.continuous?.max ?? 1,
    palette: record.style.palette ?? record.legend.continuous?.palette ?? [],
    colormapId:
      (record.sourceKind === "local_file" ||
      record.sourceKind === "geo_compute" ||
      record.sourceKind === "insar_deck"
        ? record.colormapId
        : undefined) ??
      (meta.colormapId as string | null | undefined) ??
      null,
    stretchVmin:
      (record.sourceKind === "local_file" ||
      record.sourceKind === "geo_compute" ||
      record.sourceKind === "insar_deck"
        ? record.stretchVmin
        : undefined) ??
      (meta.stretchVmin as number | null | undefined) ??
      null,
    stretchVmax:
      (record.sourceKind === "local_file" ||
      record.sourceKind === "geo_compute" ||
      record.sourceKind === "insar_deck"
        ? record.stretchVmax
        : undefined) ??
      (meta.stretchVmax as number | null | undefined) ??
      null,
    zeroAnchored:
      (record.sourceKind === "local_file" || record.sourceKind === "geo_compute"
        ? record.zeroAnchored
        : undefined) ??
      record.legend.continuous?.zeroAnchored ??
      (meta.zeroAnchored as boolean | undefined),
    unit,
    stats,
    createdAtEventSeq: record.provenance.agentTurnSeq ?? null,
    artifactId: record.provenance.artifactId ?? null,
  };
}
