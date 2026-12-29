import type { ComposerAttachment } from "@/components/desktop/agent/composerAttachments";
import type { MapWorkspaceId } from "@/lib/mapLayerStore.ts";
import { t } from "@/i18n";
import {
  getDesktopShellBridge,
  type DesktopLocalGisInspectResult,
} from "@/lib/desktopShellBridge";
import {
  CRAMERI_BASE_STOPS,
  CRAMERI_CANONICAL_BASES,
  CRAMERI_LEGACY_ALIASES,
  isCrameriZeroAnchored,
} from "./crameriColormaps.ts";
import { pushGeeMapLayer, type GeeMapLayerItem } from "@/lib/geeCloudSuiteClient";

export const LOCAL_RASTER_EXTENSIONS: ReadonlySet<string> = new Set([
  ".tif",
  ".tiff",
  ".vrt",
  ".img",
  ".jp2",
  ".nc",
  ".h5",
  ".he5",
  ".hdf",
]);

export const LOCAL_VECTOR_EXTENSIONS: ReadonlySet<string> = new Set([
  ".shp",
  ".zip",
  ".geojson",
  ".json",
  ".kml",
  ".kmz",
  ".gpkg",
]);

export const SHAPEFILE_SIDECAR_EXTENSIONS: ReadonlySet<string> = new Set([
  ".dbf",
  ".shx",
  ".prj",
  ".cpg",
  ".sbn",
  ".sbx",
]);

export const GIS_REF_MIME_TYPE = "application/vnd.eostage.gis-ref+json";

function fileExtLower(nameOrPath: string): string {
  const clean = nameOrPath.trim().split(/[\\/]/).pop() || "";
  const dot = clean.lastIndexOf(".");
  return dot > 0 && dot < clean.length - 1 ? clean.slice(dot).toLowerCase() : "";
}

export function isLocalPmTilesPath(nameOrPath: string): boolean {
  return fileExtLower(nameOrPath) === ".pmtiles";
}

export function isLocalRasterPath(nameOrPath: string): boolean {
  return LOCAL_RASTER_EXTENSIONS.has(fileExtLower(nameOrPath));
}

export function isLocalVectorPath(nameOrPath: string): boolean {
  return LOCAL_VECTOR_EXTENSIONS.has(fileExtLower(nameOrPath));
}

export function isLocalGisPath(nameOrPath: string): boolean {
  return isLocalRasterPath(nameOrPath) || isLocalVectorPath(nameOrPath);
}

export function isLocalGisOrSidecarPath(nameOrPath: string): boolean {
  return isLocalGisPath(nameOrPath) || SHAPEFILE_SIDECAR_EXTENSIONS.has(fileExtLower(nameOrPath));
}

/**
 * Deduplicates dropped local paths and drops Shapefile sidecar files
 * (`.dbf`, `.shx`, `.prj`, etc.) so dropping `.shp + .dbf + .prj` produces
 * a single primary entry instead of duplicate cards or sidecar errors.
 */
export function normalizeDroppedGisPaths(paths: readonly string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of paths) {
    const trimmed = String(raw ?? "").trim();
    if (!trimmed) continue;
    const ext = fileExtLower(trimmed);
    if (SHAPEFILE_SIDECAR_EXTENSIONS.has(ext)) continue;
    if (!LOCAL_RASTER_EXTENSIONS.has(ext) && !LOCAL_VECTOR_EXTENSIONS.has(ext)) continue;
    const key = trimmed.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(trimmed);
  }
  return out;
}

export function partitionDroppedMapPaths(paths: readonly string[]): {
  pmtilesPath: string | null;
  remainingPaths: string[];
  gisPaths: string[];
} {
  const pmtilesPath = paths.find((p) => isLocalPmTilesPath(p)) ?? null;
  const remainingPaths = pmtilesPath
    ? paths.filter((p) => !isLocalPmTilesPath(p))
    : Array.from(paths);
  return {
    pmtilesPath,
    remainingPaths,
    gisPaths: normalizeDroppedGisPaths(remainingPaths),
  };
}

/**
 * Aggregates error messages from both halves of a mixed map drop (`.pmtiles` +
 * local raster/vector files) so a success in one half never erases an error
 * reported by the other half.
 */
export function aggregateMixedDropErrors(
  errors: readonly (string | null | undefined)[],
): string | null {
  const unique: string[] = [];
  for (const raw of errors) {
    const trimmed = typeof raw === "string" ? raw.trim() : "";
    if (!trimmed || unique.includes(trimmed)) continue;
    unique.push(trimmed);
  }
  return unique.length > 0 ? unique.join(" | ") : null;
}

export async function runMixedMapDrop(options: {
  pmtilesTask: Promise<string | null> | null;
  otherTask: Promise<readonly string[]>;
  isCurrent: () => boolean;
  onSettledError: (error: string | null) => void;
}): Promise<string | null> {
  const [pmtilesError, otherErrors] = await Promise.all([
    options.pmtilesTask ?? Promise.resolve(null),
    options.otherTask,
  ]);
  const combined = aggregateMixedDropErrors([pmtilesError, ...otherErrors]);
  if (options.isCurrent()) {
    options.onSettledError(combined);
  }
  return combined;
}

export async function inspectLocalGisFile(
  path: string,
  options?: { renderPreview?: boolean; maxPreviewDim?: number },
): Promise<DesktopLocalGisInspectResult> {
  const trimmed = path.trim();
  if (!trimmed) {
    return { ok: false, error: t("errors.bridgeText.localGisInvalidPath") };
  }
  const runner = getDesktopShellBridge().application.inspectLocalGisFile;
  if (typeof runner !== "function") {
    return {
      ok: false,
      error: t("errors.bridgeText.localGisBridgeUnavailable"),
      code: "GUI003",
    };
  }
  try {
    const result = await runner({
      path: trimmed,
      render_preview: Boolean(options?.renderPreview),
      ...(typeof options?.maxPreviewDim === "number"
        ? { max_preview_dim: options.maxPreviewDim }
        : {}),
    });
    if (!result || typeof result !== "object") {
      return { ok: false, error: t("errors.bridgeText.localGisInvalidResponse") };
    }
    return result;
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err ?? "");
    return {
      ok: false,
      error: message.trim() || t("errors.bridgeText.localGisReadFailed"),
    };
  }
}

function isValidBbox4(value: unknown): value is [number, number, number, number] {
  return (
    Array.isArray(value) &&
    value.length === 4 &&
    value.every((n) => typeof n === "number" && Number.isFinite(n)) &&
    value[0] < value[2] &&
    value[1] < value[3]
  );
}

function isPolygonalGeoJsonNode(node: unknown): boolean {
  if (!node || typeof node !== "object") return false;
  const rec = node as Record<string, unknown>;
  const type = typeof rec.type === "string" ? rec.type : "";
  if (type === "Polygon" || type === "MultiPolygon") return true;
  if (type === "Feature") return isPolygonalGeoJsonNode(rec.geometry);
  if (type === "FeatureCollection" && Array.isArray(rec.features)) {
    return rec.features.some(isPolygonalGeoJsonNode);
  }
  if (type === "GeometryCollection" && Array.isArray(rec.geometries)) {
    return rec.geometries.some(isPolygonalGeoJsonNode);
  }
  return false;
}

export function hasPolygonalVectorFeatures(geojson: unknown): boolean {
  return isPolygonalGeoJsonNode(geojson);
}

/**
 * Returns true when a local vector map layer contains polygonal features whose
 * authoritative AOI geometry was deferred (or missing). Callers must resolve
 * exact polygon geometry via backend `aoi_import` / `aoi_normalize` (or fail
 * closed with a user error) instead of silently substituting `layer.bbox`.
 */
export function requiresDeferredVectorAoiResolution(
  layer: Pick<GeeMapLayerItem, "sourceKind" | "aoiGeometry" | "aoiGeometryDeferred" | "vectorGeoJson">,
): boolean {
  if (layer.sourceKind !== "local_vector") return false;
  if (layer.aoiGeometry && typeof layer.aoiGeometry === "object") return false;
  return Boolean(layer.aoiGeometryDeferred || hasPolygonalVectorFeatures(layer.vectorGeoJson));
}

export function resolveCrameriPaletteStops(colormapId: string | null | undefined): string[] {
  const raw = typeof colormapId === "string" ? colormapId.trim() : "";
  if (!raw || raw.toLowerCase() === "gdal_palette") return [];
  const aliased = CRAMERI_LEGACY_ALIASES[raw.toLowerCase()] ?? raw;
  const isReversed = aliased.endsWith("_r") || aliased.endsWith("_R");
  const candidate = isReversed ? aliased.slice(0, -2) : aliased;
  const base = CRAMERI_CANONICAL_BASES[candidate.toLowerCase()];
  if (!base) return [];
  const stops = CRAMERI_BASE_STOPS[base];
  return isReversed ? [...stops].reverse() : [...stops];
}

export function pushLocalGisResultToMapLayer(
  result: DesktopLocalGisInspectResult,
  workspaceId: MapWorkspaceId = "manual",
): { ok: true; layer: GeeMapLayerItem } | { ok: false; error: string } {
  if (!result.ok) {
    return { ok: false, error: result.error || t("errors.bridgeText.localGisReadFailed") };
  }
  if (!result.can_map_preview) {
    return {
      ok: false,
      error: result.map_preview_reason || t("errors.bridgeText.localGisMapPreviewUnsupported"),
    };
  }
  if (!isValidBbox4(result.wgs84_bbox)) {
    return {
      ok: false,
      error: result.map_preview_reason || t("errors.bridgeText.localGisMissingWgs84Bbox"),
    };
  }
  if (result.kind === "raster" && !result.preview_data_url) {
    return {
      ok: false,
      error: result.map_preview_reason || t("errors.bridgeText.localGisRasterPreviewMissing"),
    };
  }
  if (result.kind === "vector" && !result.vector_geojson) {
    return {
      ok: false,
      error: result.map_preview_reason || t("errors.bridgeText.localGisVectorGeometryMissing"),
    };
  }
  const colormapId =
    result.kind === "raster" && typeof result.colormap_id === "string" && result.colormap_id.trim()
      ? result.colormap_id.trim()
      : null;
  const stretchVmin =
    result.kind === "raster" &&
    typeof result.stretch_vmin === "number" &&
    Number.isFinite(result.stretch_vmin)
      ? result.stretch_vmin
      : null;
  const stretchVmax =
    result.kind === "raster" &&
    typeof result.stretch_vmax === "number" &&
    Number.isFinite(result.stretch_vmax)
      ? result.stretch_vmax
      : null;
  const palette =
    stretchVmin !== null && stretchVmax !== null ? resolveCrameriPaletteStops(colormapId) : [];
  const zeroAnchored =
    result.kind === "raster" &&
    stretchVmin !== null &&
    stretchVmax !== null &&
    stretchVmin < 0 &&
    stretchVmax > 0
      ? typeof result.zero_anchored === "boolean"
        ? result.zero_anchored
        : Boolean(colormapId && palette.length >= 2 && isCrameriZeroAnchored(colormapId))
      : false;
  const layer = pushGeeMapLayer(
    {
      id: `local-gis:${result.path}`,
      title: result.file_name,
      datasetId: result.kind === "raster" ? "local_raster" : "local_vector",
      operation: result.kind,
      sourceKind: result.kind === "raster" ? "local_raster" : "local_vector",
      localPath: result.path,
      bbox: result.wgs84_bbox,
      tileUrlTemplate: null,
      previewDataUrl: result.kind === "raster" ? result.preview_data_url ?? null : null,
      vectorGeoJson: result.kind === "vector" ? (result.vector_geojson as Record<string, any>) ?? null : null,
      aoiGeometry: result.aoi_geometry ?? null,
      aoiGeometryDeferred:
        result.kind === "vector" &&
        !result.aoi_geometry &&
        Boolean(result.aoi_geometry_deferred || hasPolygonalVectorFeatures(result.vector_geojson)),
      visMin: stretchVmin ?? 0,
      visMax: stretchVmax ?? 1,
      palette,
      colormapId,
      stretchVmin,
      stretchVmax,
      zeroAnchored,
      unit: "",
      opacity: result.kind === "raster" ? 0.9 : 0.95,
      pinned: false,
    },
    true,
    workspaceId,
  );
  return { ok: true, layer };
}

export async function loadLocalGisPathToMapLayer(
  path: string,
  options?: { maxPreviewDim?: number; workspaceId?: MapWorkspaceId },
): Promise<{ ok: true; layer: GeeMapLayerItem } | { ok: false; error: string }> {
  const inspected = await inspectLocalGisFile(path, {
    renderPreview: true,
    ...(typeof options?.maxPreviewDim === "number"
      ? { maxPreviewDim: options.maxPreviewDim }
      : {}),
  });
  // The layer lands in the map workspace the user is actually looking at
  // (manual workbench or the active agent split-pane map), never a hidden one.
  return pushLocalGisResultToMapLayer(inspected, options?.workspaceId ?? "manual");
}

function summarizeGisMetadata(result: Extract<DesktopLocalGisInspectResult, { ok: true }>): string {
  const parts: string[] = [];
  const meta = result.metadata;
  if (result.kind === "raster") {
    if (meta?.width && meta?.height) {
      parts.push(`${meta.width}×${meta.height}`);
    }
    if (meta?.band_count) {
      parts.push(`${meta.band_count}B`);
    }
  } else if (typeof meta?.feature_count === "number") {
    parts.push(`${meta.feature_count} feat`);
  }
  if (result.crs) {
    const crs = result.crs.trim();
    const shortCrs = crs.length > 24 ? `${crs.slice(0, 24)}…` : crs;
    parts.push(shortCrs);
  }
  return parts.join(" · ");
}

function shortCrsForWire(crs: string | null | undefined): string | null {
  if (!crs) return null;
  const trimmed = crs.trim();
  if (!trimmed) return null;
  return trimmed.length > 160 ? trimmed.slice(0, 160) : trimmed;
}

const MAX_GIS_REF_WIRE_CHARS = 3900;

function fitJsonStringLength(raw: string, maxChars: number): string {
  if (JSON.stringify(raw).length - 2 <= maxChars) return raw;
  let lo = 0;
  let hi = raw.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    if (JSON.stringify(raw.slice(0, mid)).length - 2 <= maxChars) {
      lo = mid;
    } else {
      hi = mid - 1;
    }
  }
  let end = lo;
  if (end > 0) {
    const lastCode = raw.charCodeAt(end - 1);
    if (lastCode >= 0xd800 && lastCode <= 0xdbff) {
      end -= 1;
    }
  }
  return raw.slice(0, end);
}

export function createComposerGisRefAttachment(
  result: Extract<DesktopLocalGisInspectResult, { ok: true }>,
): ComposerAttachment {
  const summary = summarizeGisMetadata(result);
  const wirePayload = {
    kind: result.kind,
    path: result.path,
    file_name: result.file_name,
    extension: result.extension,
    size_bytes: result.size_bytes,
    crs: shortCrsForWire(result.crs),
    wgs84_bbox: result.wgs84_bbox ?? null,
    summary: summary || undefined,
    metadata: {
      driver: result.metadata?.driver ?? null,
      width: result.metadata?.width ?? null,
      height: result.metadata?.height ?? null,
      band_count: result.metadata?.band_count ?? null,
      feature_count: result.metadata?.feature_count ?? null,
      fields: Array.isArray(result.metadata?.fields)
        ? result.metadata.fields.slice(0, 16)
        : [],
    },
  };
  let textContent = JSON.stringify(wirePayload);
  if (textContent.length > 1800) {
    textContent = JSON.stringify({
      kind: result.kind,
      path: result.path,
      file_name: result.file_name,
      size_bytes: result.size_bytes,
      crs: shortCrsForWire(result.crs)?.slice(0, 64) ?? null,
      wgs84_bbox: result.wgs84_bbox ?? null,
    });
  }
  if (textContent.length > MAX_GIS_REF_WIRE_CHARS) {
    const safeFileName = fitJsonStringLength(result.file_name, 256);
    const minimalNoPath = JSON.stringify({
      kind: result.kind,
      path: "",
      file_name: safeFileName,
      size_bytes: result.size_bytes,
      path_truncated: true,
    });
    const pathBudget = Math.max(0, MAX_GIS_REF_WIRE_CHARS - minimalNoPath.length);
    const safePath = fitJsonStringLength(result.path, pathBudget);
    textContent = JSON.stringify({
      kind: result.kind,
      path: safePath,
      file_name: safeFileName,
      size_bytes: result.size_bytes,
      path_truncated: true,
    });
  }
  return {
    id: `gis-ref-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`,
    kind: "file",
    name: result.file_name,
    mimeType: GIS_REF_MIME_TYPE,
    sizeBytes: result.size_bytes,
    textContent,
    localPath: result.path,
    gisKind: result.kind,
    gisSummary: summary || undefined,
    canMapPreview: result.can_map_preview,
    mapPreviewReason: result.map_preview_reason ?? undefined,
  };
}
