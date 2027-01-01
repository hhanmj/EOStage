import type { Bbox, Json, SceneRow } from "./bridge.ts";
import type { XyzTileEstimate } from "./xyzTileEstimator.ts";

function bboxToGeoJsonPolygon(b: Bbox): Json {
  return {
    type: "Polygon",
    coordinates: [
      [
        [b.west, b.south],
        [b.east, b.south],
        [b.east, b.north],
        [b.west, b.north],
        [b.west, b.south],
      ],
    ],
  };
}

export const WAYBACK_TILE_ORIGIN = "https://wayback-a.maptiles.arcgis.com";

export interface WaybackVersion {
  release_num: string;
  release_date: string;
  label: string;
  item_url: string;
  metadata_layer_url: string;
  layer_identifier: string;
  tile_url_template: string;
}

export interface WaybackCaptureEntry {
  capture_id: string;
  capture_date: string;
  release_num: string;
  release_date: string;
  tile_url_template: string;
  coverage_ratio: number;
  source_info: string;
  resolution_m: number | null;
  accuracy_m: number | null;
  geometry_hash: string;
  layer_id: number;
}

export interface WaybackReleaseSummary {
  release_num: string;
  release_date: string;
  label: string;
  tile_url_template: string;
  has_local_change: boolean;
  coverage_ratio: number;
  capture_count: number;
  capture_dates: string[];
  primary_source: string;
  min_resolution_m: number | null;
  from_dead_service: boolean;
}

export interface WaybackScanResult {
  scan_mode: string;
  zoom: number;
  bbox: [number, number, number, number];
  effective_layer: number;
  used_fallback_layer: boolean;
  total_releases_scanned: number;
  changed_releases_count: number;
  unique_captures_count: number;
  captures: WaybackCaptureEntry[];
  release_summaries: WaybackReleaseSummary[];
}

export interface WaybackVersionsResponse {
  ok: boolean;
  count: number;
  cache_source: string;
  fetched_at_epoch_secs: number;
  versions: WaybackVersion[];
}

export interface WaybackProbeZoomResult {
  ok: boolean;
  version_id: string;
  max_zoom: number;
  probe_point?: [number, number];
  no_imagery_found?: boolean;
}

export interface WaybackScanStatusResponse {
  ok: boolean;
  scan_id: string;
  status: "running" | "completed" | "cancelled" | "failed" | "not_found";
  scan_mode?: string;
  completed: number;
  total: number;
  effective_layer?: number;
  from_cache?: boolean;
  error?: string | null;
  result?: WaybackScanResult | null;
}

export interface WaybackPeriodSelection {
  releaseNum: string;
  dateLabel: string;
  label?: string;
}

export interface WaybackReleaseCaptureInfo {
  release_id: number;
  release_date: string;
  capture_date: string | null;
  capture_date_end?: string | null;
  source_desc?: string | null;
  resolution_m?: number | null;
  accuracy_m?: number | null;
}

export interface WaybackPointInspectResponse {
  items: WaybackReleaseCaptureInfo[];
  inspected_count: number;
  total_count: number;
  failed_count?: number;
  partial: boolean;
  timed_out: boolean;
  cancelled: boolean;
  error?: string | null;
}

export interface AnnotatedWaybackReleaseCaptureInfo extends WaybackReleaseCaptureInfo {
  has_local_change: boolean;
}

/**
 * Compare Esri Wayback release dates against local imagery capture metadata at
 * the AOI centroid, marking releases where the underlying local capture date,
 * sensor description, or resolution actually changed from the chronologically
 * preceding inspected release.
 */
export function annotateWaybackReleaseChanges(
  entries: readonly WaybackReleaseCaptureInfo[],
): AnnotatedWaybackReleaseCaptureInfo[] {
  if (entries.length === 0) return [];
  const chronological = [...entries].sort((a, b) => {
    const dateCmp = String(a.release_date || "").localeCompare(String(b.release_date || ""));
    if (dateCmp !== 0) return dateCmp;
    return a.release_id - b.release_id;
  });
  let prevSig: string | null = null;
  const changedByReleaseId = new Map<number, boolean>();
  for (const item of chronological) {
    const capDate = (item.capture_date || "").trim();
    const capEnd = (item.capture_date_end || "").trim();
    const desc = (item.source_desc || "").trim();
    const res =
      typeof item.resolution_m === "number" && Number.isFinite(item.resolution_m)
        ? item.resolution_m.toFixed(3)
        : "";
    const sig = `${capDate}|${capEnd}|${desc}|${res}`;
    const hasMetadata = Boolean(capDate || capEnd || desc || res);
    const changed = hasMetadata ? prevSig === null || sig !== prevSig : false;
    if (hasMetadata) {
      prevSig = sig;
    }
    changedByReleaseId.set(item.release_id, changed);
  }
  return entries.map((item) => ({
    ...item,
    has_local_change: changedByReleaseId.get(item.release_id) ?? false,
  }));
}

export function isValidWaybackVersionId(raw: unknown): raw is string {
  const s = String(raw ?? "").trim();
  return /^\d{1,16}$/.test(s);
}

export function isValidWaybackSourceKey(raw: unknown): boolean {
  const s = String(raw ?? "").trim();
  return /^wayback_\d{1,16}$/i.test(s);
}

export function waybackTileUrlTemplate(releaseNum: string): string {
  const clean = String(releaseNum ?? "").trim();
  if (!isValidWaybackVersionId(clean)) {
    throw new Error(`INVALID_WAYBACK_VERSION_ID: ${clean}`);
  }
  return `${WAYBACK_TILE_ORIGIN}/arcgis/rest/services/world_imagery/mapserver/tile/${clean}/{z}/{y}/{x}`;
}

export function formatWaybackSubfolderName(
  releaseNum: string,
  releaseOrCaptureDate?: string | null,
): string {
  const cleanId = String(releaseNum ?? "").trim();
  if (!isValidWaybackVersionId(cleanId)) {
    throw new Error(`INVALID_WAYBACK_VERSION_ID: ${cleanId}`);
  }
  const safeDate = String(releaseOrCaptureDate ?? "")
    .trim()
    .replace(/[^A-Za-z0-9_-]/g, "")
    .slice(0, 16);
  return safeDate ? `wayback_${safeDate}_id${cleanId}` : `wayback_id${cleanId}`;
}

export function joinOutputSubdir(baseDir: string, subdir: string): string {
  const trimmedBase = String(baseDir ?? "").trim().replace(/[\\/]+$/, "");
  const cleanSub = String(subdir ?? "")
    .trim()
    .replace(/^[\\/]+|[\\/]+$/g, "");
  if (!trimmedBase) return cleanSub;
  if (!cleanSub) return trimmedBase;
  const sep = trimmedBase.includes("\\") ? "\\" : "/";
  return `${trimmedBase}${sep}${cleanSub}`;
}

export interface WaybackSyncedResultsPayload {
  versions: readonly WaybackVersion[];
  scanResult: WaybackScanResult | null;
  activeVersionId: string;
  onlyChangedReleases: boolean;
}

export function buildWaybackSceneRows(input: {
  versions: readonly WaybackVersion[];
  scanResult: WaybackScanResult | null;
  workingAoi: Bbox | null;
  workingGeometry: Json | null;
  estimatedPerPeriodBytes?: number | null;
}): SceneRow[] {
  const { versions, scanResult, workingAoi, workingGeometry, estimatedPerPeriodBytes = null } = input;
  const fallbackGeom = workingGeometry ?? (workingAoi ? bboxToGeoJsonPolygon(workingAoi) : null);
  const estBytes =
    typeof estimatedPerPeriodBytes === "number" &&
    Number.isFinite(estimatedPerPeriodBytes) &&
    estimatedPerPeriodBytes > 0
      ? Math.round(estimatedPerPeriodBytes)
      : null;

  const summaryByRelease = new Map<string, WaybackReleaseSummary>();
  if (scanResult && Array.isArray(scanResult.release_summaries)) {
    for (const rel of scanResult.release_summaries) {
      summaryByRelease.set(rel.release_num, rel);
    }
  }
  const captureByRelease = new Map<string, WaybackCaptureEntry>();
  if (scanResult && Array.isArray(scanResult.captures)) {
    for (const cap of scanResult.captures) {
      if (!captureByRelease.has(cap.release_num)) {
        captureByRelease.set(cap.release_num, cap);
      }
    }
  }

  const rows: SceneRow[] = [];
  const seen = new Set<string>();

  const pushRelease = (
    releaseNum: string,
    releaseDate: string,
    label: string,
    summary?: WaybackReleaseSummary,
    capture?: WaybackCaptureEntry,
  ) => {
    const cleanId = String(releaseNum ?? "").trim();
    if (!isValidWaybackVersionId(cleanId) || seen.has(cleanId)) return;
    seen.add(cleanId);

    const captureDates = summary?.capture_dates ?? (capture?.capture_date ? [capture.capture_date] : []);
    const primaryCaptureDate = captureDates[0] || capture?.capture_date || "";
    const effectiveDate = releaseDate || primaryCaptureDate || "";
    const sourceInfo = summary?.primary_source || capture?.source_info || "Esri World Imagery";
    const resolutionM = summary?.min_resolution_m ?? capture?.resolution_m ?? null;
    const coverageRatio = summary?.coverage_ratio ?? capture?.coverage_ratio ?? null;
    const hasLocalChange = Boolean(summary?.has_local_change || capture);
    const displayLabel = label || (effectiveDate ? `Wayback ${effectiveDate}` : `Wayback #${cleanId}`);
    const fileName =
      primaryCaptureDate && primaryCaptureDate !== effectiveDate
        ? `${effectiveDate || cleanId} (${primaryCaptureDate}) · #${cleanId}`
        : `${effectiveDate || displayLabel} · #${cleanId}`;
    const rowId = `wayback::${cleanId}`;

    rows.push({
      product_key: rowId,
      product_id: rowId,
      scene_id: rowId,
      provider: "Esri Wayback",
      dataset: "auxiliary.xyz-tiles.v1",
      file_name: fileName,
      platform: sourceInfo,
      product_type:
        resolutionM !== null && Number.isFinite(resolutionM)
          ? `${resolutionM.toFixed(2)}m`
          : "Wayback",
      beam_mode: "",
      polarization: "",
      acquisition_datetime: effectiveDate,
      absolute_orbit: null,
      relative_orbit: null,
      path: null,
      frame: null,
      orbit_direction: "",
      file_size_remote: estBytes,
      footprint_bbox: workingAoi ?? null,
      footprint_geojson: fallbackGeom,
      has_url: true,
      download_url: "",
      assets: [],
      native_metadata: {
        wayback_release_num: cleanId,
        wayback_release_date: effectiveDate,
        wayback_label: displayLabel,
        has_local_change: hasLocalChange,
        capture_dates: captureDates,
        source_info: sourceInfo,
        resolution_m: resolutionM,
        coverage_ratio: coverageRatio,
        tile_url_template: waybackTileUrlTemplate(cleanId),
        downloadable: true,
      },
    });
  };

  for (const ver of versions) {
    pushRelease(
      ver.release_num,
      ver.release_date,
      ver.label,
      summaryByRelease.get(ver.release_num),
      captureByRelease.get(ver.release_num),
    );
  }
  if (scanResult?.release_summaries) {
    for (const rel of scanResult.release_summaries) {
      pushRelease(
        rel.release_num,
        rel.release_date,
        rel.label,
        rel,
        captureByRelease.get(rel.release_num),
      );
    }
  }
  return rows;
}

export function scaleWaybackEstimateForPeriods(
  estimate: XyzTileEstimate,
  periodCount: number,
): {
  periodCount: number;
  totalTiles: number;
  totalNetworkDownloadBytes: number;
  totalEstimatedOutputBytes: number;
  exceedsHardLimit: boolean;
} {
  const n = Math.max(1, Math.round(periodCount));
  return {
    periodCount: n,
    totalTiles: estimate.totalTiles * n,
    totalNetworkDownloadBytes: estimate.totalNetworkDownloadBytes * n,
    totalEstimatedOutputBytes: estimate.totalEstimatedOutputBytes * n,
    exceedsHardLimit: estimate.exceedsHardLimit,
  };
}

/**
 * Resolve the effective XYZ zoom list from the optical draft and workbench tool
 * options using the same precedence order as ManualConditionsPanel.
 */
export function resolveEffectiveXyzZooms(input: {
  draft?: Record<string, unknown> | null;
  toolZooms?: readonly number[] | null;
  toolZoom?: number | null;
  maxZoom: number;
}): number[] {
  const maxZ = Math.max(1, Math.round(input.maxZoom));
  const rawDraftZooms = input.draft?.xyz_zooms;
  const rawDraftSingle = Number(input.draft?.xyz_zoom);
  const sanitize = (values: readonly unknown[]): number[] =>
    Array.from(
      new Set(
        values
          .map((z) => Math.round(Number(z)))
          .filter((z) => Number.isFinite(z) && z >= 1 && z <= maxZ),
      ),
    ).sort((a, b) => a - b);

  if (Array.isArray(rawDraftZooms)) {
    return sanitize(rawDraftZooms);
  }
  if (Number.isFinite(rawDraftSingle) && rawDraftSingle >= 1) {
    return sanitize([rawDraftSingle]);
  }
  if (Array.isArray(input.toolZooms)) {
    return sanitize(input.toolZooms);
  }
  if (typeof input.toolZoom === "number" && Number.isFinite(input.toolZoom)) {
    return sanitize([input.toolZoom]);
  }
  return [];
}

function stableOptionsSignature(value: unknown): string {
  if (value === null || value === undefined) return String(value);
  if (typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) {
    return `[${value.map(stableOptionsSignature).join(",")}]`;
  }
  const rec = value as Record<string, unknown>;
  const keys = Object.keys(rec).sort();
  return `{${keys.map((k) => `${JSON.stringify(k)}:${stableOptionsSignature(rec[k])}`).join(",")}}`;
}

/**
 * Filter a scene list down to the rows matching the explicitly selected Wayback
 * release periods so confirmation dialogs display the selected count rather than
 * all loaded releases.
 */
export function filterWaybackScenesForPeriods(
  scenes: readonly SceneRow[],
  periods: readonly WaybackPeriodSelection[],
): SceneRow[] {
  const selectedIds = new Set(periods.map((p) => `wayback::${p.releaseNum}`));
  return scenes.filter(
    (s) =>
      selectedIds.has(s.scene_id) ||
      (s.product_key ? selectedIds.has(s.product_key) : false),
  );
}

/**
 * Union Wayback release periods across multiple snapshot groups, deduplicating
 * by `releaseNum` so visible counts and filters reflect all selected releases.
 */
export function aggregateWaybackGroupPeriods(
  groups: readonly { isWayback: boolean; waybackPeriods: readonly WaybackPeriodSelection[] }[],
): WaybackPeriodSelection[] {
  const seen = new Set<string>();
  const out: WaybackPeriodSelection[] = [];
  for (const g of groups) {
    if (!g.isWayback) continue;
    for (const p of g.waybackPeriods) {
      if (seen.has(p.releaseNum)) continue;
      seen.add(p.releaseNum);
      out.push(p);
    }
  }
  return out;
}

/**
 * Return false when a row's frozen XYZ provenance explicitly records an empty
 * zoom selection (`[]`), preventing download submission with zero zooms.
 */
export function canStartWaybackRowDownload(
  rowProvenance: { zoomList?: readonly number[] } | null | undefined,
): boolean {
  if (!rowProvenance || !Array.isArray(rowProvenance.zoomList)) return true;
  return rowProvenance.zoomList.length > 0;
}

/**
 * Synchronize existing `wayback::*` result rows with updated per-period byte
 * estimates, zoom provenance (including explicit empty `[]`), and ALL
 * download-relevant `toolOptions` (e.g. `max_qps`, compression, CRS, format).
 * Returns the original array reference when nothing actually changed.
 */
export function syncWaybackRowsWithZoomEstimate(
  rows: readonly SceneRow[],
  estimatedPerPeriodBytes: number | null,
  zoomList: readonly number[],
  extra?: {
    modeFlag?: string;
    pyrFlag?: string;
    toolOptions?: Record<string, unknown>;
    aoiGeometry?: Json | null;
  },
): readonly SceneRow[] {
  const normalizedEst =
    typeof estimatedPerPeriodBytes === "number" &&
    Number.isFinite(estimatedPerPeriodBytes) &&
    estimatedPerPeriodBytes > 0
      ? Math.round(estimatedPerPeriodBytes)
      : null;
  const normalizedZooms = Array.from(
    new Set(
      zoomList
        .map((z) => Math.round(Number(z)))
        .filter((z) => Number.isFinite(z) && z >= 1),
    ),
  ).sort((a, b) => a - b);
  const zoomSig = normalizedZooms.join(",");
  const nextToolOptsSig =
    extra?.toolOptions !== undefined ? stableOptionsSignature(extra.toolOptions) : null;
  const nextAoiGeomSig =
    extra?.aoiGeometry !== undefined ? stableOptionsSignature(extra.aoiGeometry) : null;

  let changed = false;
  const nextRows = rows.map((row) => {
    if (!row.scene_id.startsWith("wayback::")) return row;
    const prevMeta =
      row.native_metadata && typeof row.native_metadata === "object"
        ? (row.native_metadata as Record<string, unknown>)
        : null;
    const prevProv =
      prevMeta?.xyz_row_provenance && typeof prevMeta.xyz_row_provenance === "object"
        ? (prevMeta.xyz_row_provenance as Record<string, unknown>)
        : null;
    const prevZoomSig = Array.isArray(prevProv?.zoomList)
      ? prevProv.zoomList.join(",")
      : "";
    const prevToolOptsSig =
      nextToolOptsSig !== null
        ? stableOptionsSignature(prevProv?.toolOptions ?? null)
        : null;
    const prevAoiGeomSig =
      nextAoiGeomSig !== null
        ? stableOptionsSignature(prevProv?.aoiGeometry ?? null)
        : null;
    const sizeChanged = row.file_size_remote !== normalizedEst;
    const provChanged =
      prevProv !== null &&
      (prevZoomSig !== zoomSig ||
        (extra?.modeFlag !== undefined && prevProv.modeFlag !== extra.modeFlag) ||
        (extra?.pyrFlag !== undefined && prevProv.pyrFlag !== extra.pyrFlag) ||
        (nextToolOptsSig !== null && prevToolOptsSig !== nextToolOptsSig) ||
        (nextAoiGeomSig !== null && prevAoiGeomSig !== nextAoiGeomSig));
    if (!sizeChanged && !provChanged) {
      return row;
    }
    changed = true;
    const updatedMeta =
      prevProv !== null
        ? {
            ...prevMeta,
            xyz_row_provenance: {
              ...prevProv,
              zoomList: [...normalizedZooms],
              ...(extra?.modeFlag !== undefined ? { modeFlag: extra.modeFlag } : {}),
              ...(extra?.pyrFlag !== undefined ? { pyrFlag: extra.pyrFlag } : {}),
              ...(extra?.toolOptions !== undefined ? { toolOptions: { ...extra.toolOptions } } : {}),
              ...(extra?.aoiGeometry !== undefined
                ? {
                    aoiGeometry: extra.aoiGeometry
                      ? structuredClone(extra.aoiGeometry)
                      : null,
                  }
                : {}),
            },
          }
        : row.native_metadata;
    return {
      ...row,
      file_size_remote: normalizedEst,
      native_metadata: updatedMeta,
    };
  });

  return changed ? nextRows : rows;
}
