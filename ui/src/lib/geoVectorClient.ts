import { getDesktopShellBridge } from "@/lib/desktopShellBridge";
import { unifiedMapLayerStore } from "./mapLayers/unifiedMapLayerStore.ts";
import type { MapWorkspaceId } from "./mapLayers/unifiedTypes.ts";

/**
 * Leaflet non-filled vector styling constants kept outside `.tsx` view files
 * so UI components stay 100% free of literal hex codes (Settings Token Rule C).
 */
export const GEO_VECTOR_OVERLAY_STYLES = {
  polygonExteriorStroke: "#ef4444",
  polygonHoleStroke: "#f97316",
  lineStroke: "#facc15",
  pointStroke: "#22d3ee",
} as const;

export interface GeoVectorFeatureCounts {
  polygons: number;
  lines: number;
  points: number;
  total: number;
}

export interface GeoVectorDroppedCounts {
  invalid_geometry?: number;
  out_of_bounds?: number;
  dedup_polygons?: number;
  dedup_lines?: number;
  dedup_points?: number;
  filtered_min_area?: number;
  filtered_max_area?: number;
  filtered_circularity?: number;
}

export interface GeoVectorGeoJsonFeature {
  type: "Feature";
  geometry: {
    type: string;
    coordinates: any;
  };
  properties?: Record<string, any> | null;
}

export interface GeoVectorGeoJsonCollection {
  type: "FeatureCollection";
  name?: string;
  crs_label?: string;
  features: GeoVectorGeoJsonFeature[];
}

export interface GeoVectorArtifactRecord {
  ok: boolean;
  job_id: string;
  prepare_revision?: string | null;
  artifact_revision?: string | null;
  status: "prepared" | "confirm_required" | "candidate_unverified" | string;
  target_profile?: string;
  recommended_geometry?: string;
  crs?: string;
  metric_crs?: string;
  wgs84_bbox: [number, number, number, number];
  bbox?: [number, number, number, number];
  width?: number;
  height?: number;
  native_gsd_m?: number;
  effective_preview_gsd_m?: number;
  valid_pixel_fraction?: number;
  tile_count?: number;
  auto_tile_cap?: number;
  confirm_required?: boolean;
  known_limitations?: string[];
  overview_data_url?: string | null;
  qa_overlay_data_url?: string | null;
  boundaries_geojson?: GeoVectorGeoJsonCollection | null;
  features_geojson_4326?: GeoVectorGeoJsonCollection | null;
  manifest?: {
    feature_counts?: GeoVectorFeatureCounts;
    dropped_counts?: GeoVectorDroppedCounts;
    stitched_seam_merges?: number;
    output_files?: string[];
    review_notice_zh?: string;
    coordinate_space?: string;
  } | null;
  output_files?: string[];
}

export interface LeafletVectorPrimitives {
  polygons: Array<{
    key: string;
    positions: Array<Array<[number, number]>>;
    label: string;
    tooltipText: string;
  }>;
  lines: Array<{
    key: string;
    positions: Array<[number, number]>;
    label: string;
    tooltipText: string;
  }>;
  points: Array<{
    key: string;
    center: [number, number];
    label: string;
    tooltipText: string;
  }>;
}

function swapLngLatPair(pair: unknown): [number, number] | null {
  if (!Array.isArray(pair) || pair.length < 2) return null;
  const lng = Number(pair[0]);
  const lat = Number(pair[1]);
  if (!Number.isFinite(lng) || !Number.isFinite(lat)) return null;
  return [lat, lng];
}

function swapRing(ring: unknown): Array<[number, number]> {
  if (!Array.isArray(ring)) return [];
  const out: Array<[number, number]> = [];
  for (const pt of ring) {
    const swapped = swapLngLatPair(pt);
    if (swapped) out.push(swapped);
  }
  return out;
}

function buildFeatureTooltip(props: Record<string, any> | null | undefined, idx: number): {
  label: string;
  tooltipText: string;
} {
  const label =
    typeof props?.label === "string" && props.label.trim().length > 0
      ? props.label.trim()
      : `Feature #${idx + 1}`;
  const parts: string[] = [label];
  if (typeof props?.area_m2 === "number" && Number.isFinite(props.area_m2)) {
    parts.push(`${props.area_m2.toFixed(1)} m²`);
  } else if (typeof props?.length_m === "number" && Number.isFinite(props.length_m)) {
    parts.push(`${props.length_m.toFixed(1)} m`);
  }
  if (typeof props?.confidence === "number" && Number.isFinite(props.confidence)) {
    parts.push(`${Math.round(props.confidence * 100)}%`);
  }
  return { label, tooltipText: parts.join(" · ") };
}

/**
 * Converts a WGS84 (`EPSG:4326`) GeoJSON FeatureCollection into Leaflet `[lat, lng]`
 * primitives preserving exterior rings + interior holes for non-filled rendering.
 */
export function convertGeoJsonToLeafletPrimitives(
  fc: GeoVectorGeoJsonCollection | Record<string, any> | null | undefined,
  layerKeyPrefix = "gv"
): LeafletVectorPrimitives {
  const result: LeafletVectorPrimitives = { polygons: [], lines: [], points: [] };
  if (!fc || !Array.isArray(fc.features)) {
    return result;
  }
  fc.features.forEach((feat: GeoVectorGeoJsonFeature, idx: number) => {
    const geom = feat?.geometry;
    if (!geom || typeof geom.type !== "string") return;
    const { label, tooltipText } = buildFeatureTooltip(feat.properties, idx);
    const idSeed = typeof feat.properties?.id === "string" ? feat.properties.id : String(idx);

    switch (geom.type) {
      case "Polygon": {
        if (!Array.isArray(geom.coordinates)) break;
        const rings = geom.coordinates.map(swapRing).filter((r: Array<[number, number]>) => r.length >= 3);
        if (rings.length > 0) {
          result.polygons.push({
            key: `${layerKeyPrefix}:poly:${idSeed}:${idx}`,
            positions: rings,
            label,
            tooltipText,
          });
        }
        break;
      }
      case "MultiPolygon": {
        if (!Array.isArray(geom.coordinates)) break;
        geom.coordinates.forEach((polyCoords: unknown, pIdx: number) => {
          if (!Array.isArray(polyCoords)) return;
          const rings = polyCoords.map(swapRing).filter((r: Array<[number, number]>) => r.length >= 3);
          if (rings.length > 0) {
            result.polygons.push({
              key: `${layerKeyPrefix}:mpoly:${idSeed}:${idx}:${pIdx}`,
              positions: rings,
              label,
              tooltipText,
            });
          }
        });
        break;
      }
      case "LineString": {
        const pts = swapRing(geom.coordinates);
        if (pts.length >= 2) {
          result.lines.push({
            key: `${layerKeyPrefix}:line:${idSeed}:${idx}`,
            positions: pts,
            label,
            tooltipText,
          });
        }
        break;
      }
      case "MultiLineString": {
        if (!Array.isArray(geom.coordinates)) break;
        geom.coordinates.forEach((lineCoords: unknown, lIdx: number) => {
          const pts = swapRing(lineCoords);
          if (pts.length >= 2) {
            result.lines.push({
              key: `${layerKeyPrefix}:mline:${idSeed}:${idx}:${lIdx}`,
              positions: pts,
              label,
              tooltipText,
            });
          }
        });
        break;
      }
      case "Point": {
        const pt = swapLngLatPair(geom.coordinates);
        if (pt) {
          result.points.push({
            key: `${layerKeyPrefix}:pt:${idSeed}:${idx}`,
            center: pt,
            label,
            tooltipText,
          });
        }
        break;
      }
      case "MultiPoint": {
        if (!Array.isArray(geom.coordinates)) break;
        geom.coordinates.forEach((ptCoords: unknown, mIdx: number) => {
          const pt = swapLngLatPair(ptCoords);
          if (pt) {
            result.points.push({
              key: `${layerKeyPrefix}:mpt:${idSeed}:${idx}:${mIdx}`,
              center: pt,
              label,
              tooltipText,
            });
          }
        });
        break;
      }
      default:
        break;
    }
  });
  return result;
}

export async function geoVectorArtifactGet(
  jobId: string,
  expectedPrepareRevision?: string | null
): Promise<GeoVectorArtifactRecord> {
  const bridge = getDesktopShellBridge();
  const fn = bridge?.application?.openGeodataQuery;
  if (typeof fn !== "function") {
    throw new Error("DESKTOP_BRIDGE_UNAVAILABLE");
  }
  const geeParams: Record<string, unknown> = { job_id: jobId };
  const expectedRev =
    typeof expectedPrepareRevision === "string" ? expectedPrepareRevision.trim() : "";
  if (expectedRev) {
    geeParams.expected_prepare_revision = expectedRev;
  }
  const resp = await fn({
    dataset: "geo_vector_artifact_get",
    keyword: jobId,
    gee_params: geeParams,
  });
  if (!resp || typeof resp !== "object") {
    throw new Error("GEO_VECTOR_ARTIFACT_EMPTY_RESPONSE");
  }
  if ((resp as Record<string, unknown>).ok === false) {
    throw new Error(String((resp as Record<string, unknown>).error ?? "GEO_VECTOR_ARTIFACT_ERROR"));
  }
  return resp as unknown as GeoVectorArtifactRecord;
}

export function pushGeoVectorLayerToMap(
  artifact: GeoVectorArtifactRecord,
  title?: string,
  workspaceId: MapWorkspaceId = "manual",
  options?: { createdAtEventSeq?: number | null }
): boolean {
  const geojson = artifact.features_geojson_4326 ?? artifact.boundaries_geojson ?? null;
  if (!geojson || !Array.isArray(geojson.features) || geojson.features.length === 0) {
    return false;
  }
  const bbox =
    Array.isArray(artifact.wgs84_bbox) && artifact.wgs84_bbox.length === 4
      ? artifact.wgs84_bbox
      : artifact.bbox;
  if (!Array.isArray(bbox) || bbox.length !== 4) {
    return false;
  }
  unifiedMapLayerStore.upsertLayer(
    workspaceId,
    {
      id: `geo-vector:${artifact.job_id}`,
      origin: "geo_compute",
      renderKind: "geojson_vector",
      title: title || `Geo-Vector · ${artifact.job_id}`,
      subtitle: artifact.target_profile || "geo_vector",
      bbox: [Number(bbox[0]), Number(bbox[1]), Number(bbox[2]), Number(bbox[3])],
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      style: {
        visible: true,
        opacity: 0.95,
        blendMode: "normal",
      },
      provenance: {
        jobId: artifact.job_id,
        datasetId: artifact.target_profile || "geo_vector",
        operation: "geo_vector",
        ...(options?.createdAtEventSeq != null && Number.isFinite(options.createdAtEventSeq)
          ? { agentTurnSeq: options.createdAtEventSeq }
          : {}),
      },
      payload: {
        renderKind: "geojson_vector",
        data: geojson as unknown as Record<string, unknown>,
      },
    },
    { autoZoom: true, placeOnTop: true },
  );
  return true;
}
