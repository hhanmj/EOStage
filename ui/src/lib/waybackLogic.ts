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
  partial: boolean;
  timed_out: boolean;
  cancelled: boolean;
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
 * Resolve an XYZ zoom selection while preserving an explicitly empty array (`[]`).
 * Only falls back to `fallbackSingleZoom` when `rawZooms` is not an array.
 */
export function resolveExplicitXyzZoomList(
  rawZooms: readonly unknown[] | null | undefined,
  fallbackSingleZoom: number | null | undefined,
  maxZoom: number,
): number[] {
  const ceiling = Math.max(1, Math.min(22, Math.round(maxZoom)));
  if (Array.isArray(rawZooms)) {
    const clean = new Set<number>();
    for (const raw of rawZooms) {
      const z = Math.round(Number(raw));
      if (Number.isFinite(z) && z >= 1 && z <= ceiling) {
        clean.add(z);
      }
    }
    return Array.from(clean).sort((a, b) => a - b);
  }
  if (typeof fallbackSingleZoom === "number" && Number.isFinite(fallbackSingleZoom) && fallbackSingleZoom >= 1) {
    return [Math.min(ceiling, Math.max(1, Math.round(fallbackSingleZoom)))];
  }
  return [];
}

function extractSceneWaybackReleaseNum(scene: SceneRow): string {
  const meta = (scene.native_metadata ?? null) as Record<string, unknown> | null;
  if (typeof meta?.wayback_release_num === "string" && meta.wayback_release_num.trim()) {
    return meta.wayback_release_num.trim();
  }
  if (scene.scene_id.startsWith("wayback::")) {
    return scene.scene_id.slice("wayback::".length).trim();
  }
  return "";
}

/**
 * Filter frozen scene rows to the actual selected Wayback release IDs so the
 * confirmation modal never reports all 200 catalog releases for a single-period download.
 */
export function filterWaybackFrozenScenes<T extends SceneRow>(
  scenes: readonly T[],
  waybackPeriods: readonly WaybackPeriodSelection[],
  hasExplicitFrozenScenes = false,
): T[] {
  if (waybackPeriods.length === 0) return [...scenes];
  const periodSet = new Set(
    waybackPeriods
      .map((p) => String(p.releaseNum ?? "").trim())
      .filter((id) => id.length > 0),
  );
  if (periodSet.size === 0) return [...scenes];
  const matched = scenes.filter((sc) => periodSet.has(extractSceneWaybackReleaseNum(sc)));
  if (hasExplicitFrozenScenes && matched.length === 0) {
    return [...scenes];
  }
  return matched;
}

/**
 * Merge Wayback release selections across multiple snapshot groups, preserving
 * first-seen order and deduplicating by trimmed `releaseNum`.
 */
export function mergeWaybackPeriodsUnion(
  groups: readonly (readonly WaybackPeriodSelection[])[],
): WaybackPeriodSelection[] {
  const seen = new Set<string>();
  const union: WaybackPeriodSelection[] = [];
  for (const group of groups) {
    for (const p of group) {
      const id = String(p.releaseNum ?? "").trim();
      if (!id || seen.has(id)) continue;
      seen.add(id);
      union.push(p);
    }
  }
  return union;
}

export interface WaybackRowToolOptionsLike {
  xyzTileSource: string;
  xyzTileCustomUrl: string;
  xyzTileCustomHeadersText?: string;
  xyzTileGibsDate?: string;
  xyzTileCoordSys: string;
  xyzTileZoom: number;
  xyzTileZooms?: number[];
  xyzTileStitchMosaic: boolean;
  xyzTileExportFormat: string;
  xyzTileCompression: string;
  xyzTileBuildPyramids: boolean;
  xyzTileClipToAoi: boolean;
  xyzTileMaxQps: number;
  xyzTileResume: boolean;
  xyzTileOutputCrs: string;
  xyzTileOverlaySource: string;
  xyzTileRectifyGcj02?: boolean;
  xyzTileGridSplitMaxPx?: number | null;
  xyzTileAllowMissingTiles?: boolean;
  xyzWaybackProbedMaxZoom?: number | null;
}

export interface WaybackRowProvenanceSnapshot<TOpts extends WaybackRowToolOptionsLike = WaybackRowToolOptionsLike> {
  resourceId: string;
  aoi: Bbox;
  aoiGeometry?: Json | null;
  endDate: string;
  zoomList: number[];
  isWayback: boolean;
  waybackPeriods: WaybackPeriodSelection[];
  isCustom: boolean;
  customUrl: string;
  srcPart: string;
  modeFlag: string;
  pyrFlag: string;
  toolOptions: TOpts;
}

function buildWaybackDownloadOptionsSignature(
  estBytes: number | null,
  zoomList: readonly number[],
  modeFlag: string,
  pyrFlag: string,
  aoi: Bbox | null,
  aoiGeometry: Json | null,
  toolOpts: WaybackRowToolOptionsLike,
): string {
  return JSON.stringify({
    estBytes,
    zoomList,
    modeFlag,
    pyrFlag,
    aoi: aoi ? [aoi.west, aoi.south, aoi.east, aoi.north] : null,
    aoiGeometry: aoiGeometry ?? null,
    xyzTileSource: toolOpts.xyzTileSource,
    xyzTileCustomUrl: toolOpts.xyzTileCustomUrl,
    xyzTileCustomHeadersText: toolOpts.xyzTileCustomHeadersText ?? "",
    xyzTileGibsDate: toolOpts.xyzTileGibsDate ?? "",
    xyzTileCoordSys: toolOpts.xyzTileCoordSys,
    xyzTileZoom: toolOpts.xyzTileZoom,
    xyzTileZooms: Array.isArray(toolOpts.xyzTileZooms) ? toolOpts.xyzTileZooms : null,
    xyzTileStitchMosaic: toolOpts.xyzTileStitchMosaic,
    xyzTileExportFormat: toolOpts.xyzTileExportFormat,
    xyzTileCompression: toolOpts.xyzTileCompression,
    xyzTileBuildPyramids: toolOpts.xyzTileBuildPyramids,
    xyzTileClipToAoi: toolOpts.xyzTileClipToAoi,
    xyzTileMaxQps: toolOpts.xyzTileMaxQps,
    xyzTileResume: toolOpts.xyzTileResume,
    xyzTileOutputCrs: toolOpts.xyzTileOutputCrs,
    xyzTileOverlaySource: toolOpts.xyzTileOverlaySource,
    xyzTileRectifyGcj02: Boolean(toolOpts.xyzTileRectifyGcj02),
    xyzTileGridSplitMaxPx: toolOpts.xyzTileGridSplitMaxPx ?? null,
    xyzTileAllowMissingTiles: Boolean(toolOpts.xyzTileAllowMissingTiles),
    xyzWaybackProbedMaxZoom: toolOpts.xyzWaybackProbedMaxZoom ?? null,
  });
}

/**
 * Synchronize existing right-hand Wayback scene rows with updated zoom, estimated size,
 * geometry, and download-relevant `tool_options` (including `max_qps`, `allowMissingTiles`,
 * and empty `zoomList: []`).
 * Returns `{ rows, changed }` so callers can skip React state updates when unchanged.
 */
export function syncWaybackSceneRowsOptions<TOpts extends WaybackRowToolOptionsLike>(
  scenes: readonly SceneRow[],
  input: {
    workingAoi: Bbox | null;
    workingGeometry: Json | null;
    estimatedPerPeriodBytes: number | null;
    zoomList: readonly number[];
    modeFlag: string;
    pyrFlag: string;
    toolOptions: TOpts;
    extractPeriod: (scene: SceneRow) => WaybackPeriodSelection | null;
  },
): { rows: SceneRow[]; changed: boolean } {
  const estBytes =
    input.zoomList.length > 0 &&
    typeof input.estimatedPerPeriodBytes === "number" &&
    Number.isFinite(input.estimatedPerPeriodBytes) &&
    input.estimatedPerPeriodBytes > 0
      ? Math.round(input.estimatedPerPeriodBytes)
      : null;
  const nextSig = buildWaybackDownloadOptionsSignature(
    estBytes,
    input.zoomList,
    input.modeFlag,
    input.pyrFlag,
    input.workingAoi,
    input.workingGeometry ?? null,
    input.toolOptions,
  );
  let changed = false;
  const rows = scenes.map((sc) => {
    if (!sc.scene_id.startsWith("wayback::")) return sc;
    const meta = (sc.native_metadata && typeof sc.native_metadata === "object"
      ? sc.native_metadata
      : {}) as Record<string, unknown>;
    const existingProv = meta.xyz_row_provenance as WaybackRowProvenanceSnapshot<TOpts> | undefined;
    const existingSig = existingProv
      ? buildWaybackDownloadOptionsSignature(
          typeof sc.file_size_remote === "number" ? sc.file_size_remote : null,
          Array.isArray(existingProv.zoomList) ? existingProv.zoomList : [],
          existingProv.modeFlag ?? "",
          existingProv.pyrFlag ?? "",
          existingProv.aoi ?? null,
          existingProv.aoiGeometry ?? null,
          existingProv.toolOptions,
        )
      : buildWaybackDownloadOptionsSignature(
          typeof sc.file_size_remote === "number" ? sc.file_size_remote : null,
          [],
          "",
          "",
          null,
          null,
          input.toolOptions,
        );
    if (!input.workingAoi) {
      if (sc.file_size_remote === null && !existingProv) return sc;
      changed = true;
      const { xyz_row_provenance: _drop, ...restMeta } = meta;
      return {
        ...sc,
        file_size_remote: null,
        native_metadata: restMeta,
      };
    }
    if (existingProv && existingSig === nextSig) {
      return sc;
    }
    changed = true;
    const period = input.extractPeriod(sc);
    const nextProv: WaybackRowProvenanceSnapshot<TOpts> = {
      resourceId: "auxiliary.xyz-tiles.v1",
      aoi: { ...input.workingAoi },
      aoiGeometry: input.workingGeometry ? structuredClone(input.workingGeometry) : null,
      endDate: "",
      zoomList: [...input.zoomList],
      isWayback: true,
      waybackPeriods: period ? [{ ...period }] : [],
      isCustom: false,
      customUrl: input.toolOptions.xyzTileCustomUrl.trim(),
      srcPart: "esri_wayback",
      modeFlag: input.modeFlag,
      pyrFlag: input.pyrFlag,
      toolOptions: { ...input.toolOptions },
    };
    return {
      ...sc,
      file_size_remote: estBytes,
      native_metadata: {
        ...meta,
        xyz_row_provenance: nextProv,
      },
    };
  });
  return { rows, changed };
}

export interface WaybackMultiGroupSummary {
  /** Sum of estimated output bytes across all groups when every group has a positive finite estimate; otherwise null. */
  estimatedTotalBytes: number | null;
  /** True when at least one group estimate was missing, non-finite, or <= 0. */
  hasUnknownSize: boolean;
  /** Shared uppercase export format across all groups, or null when mixed. */
  sharedExportFormat: string | null;
  exportFormatMixed: boolean;
  /** Shared clip-to-AOI flag across all groups, or null when mixed. */
  sharedClipToAoi: boolean | null;
  clipToAoiMixed: boolean;
  /** Shared normalized max QPS (> 0 or 0 for unlimited) across all groups, or null when mixed. */
  sharedMaxQps: number | null;
  maxQpsMixed: boolean;
}

/**
 * Aggregate estimated bytes and summarize format / clip-to-AOI / max-QPS settings
 * across multiple XYZ/Wayback submission snapshots for confirmation UI display.
 */
export function summarizeWaybackMultiGroupConfirmation<
  TSnap extends {
    isWayback: boolean;
    waybackPeriods: readonly WaybackPeriodSelection[];
    zoomList: readonly number[];
    toolOptions: {
      xyzTileExportFormat: string;
      xyzTileClipToAoi: boolean;
      xyzTileMaxQps: number;
    };
  },
>(
  snapshots: readonly TSnap[],
  estimateBytesForSnapshot: (snap: TSnap) => number | null | undefined,
): WaybackMultiGroupSummary {
  if (snapshots.length === 0) {
    return {
      estimatedTotalBytes: null,
      hasUnknownSize: false,
      sharedExportFormat: null,
      exportFormatMixed: false,
      sharedClipToAoi: null,
      clipToAoiMixed: false,
      sharedMaxQps: null,
      maxQpsMixed: false,
    };
  }

  let knownBytes = 0;
  let hasUnknownSize = false;
  let knownCount = 0;

  const formats = new Set<string>();
  const clips = new Set<boolean>();
  const qpsValues = new Set<number>();

  for (const snap of snapshots) {
    const est = estimateBytesForSnapshot(snap);
    if (typeof est === "number" && Number.isFinite(est) && est > 0) {
      knownBytes += Math.round(est);
      knownCount += 1;
    } else {
      hasUnknownSize = true;
    }

    formats.add(String(snap.toolOptions.xyzTileExportFormat ?? "").trim().toUpperCase());
    clips.add(Boolean(snap.toolOptions.xyzTileClipToAoi));
    const rawQps = snap.toolOptions.xyzTileMaxQps;
    qpsValues.add(typeof rawQps === "number" && Number.isFinite(rawQps) && rawQps > 0 ? rawQps : 0);
  }

  const exportFormatMixed = formats.size > 1;
  const clipToAoiMixed = clips.size > 1;
  const maxQpsMixed = qpsValues.size > 1;

  return {
    estimatedTotalBytes: knownCount > 0 && !hasUnknownSize ? knownBytes : null,
    hasUnknownSize,
    sharedExportFormat: exportFormatMixed ? null : (Array.from(formats)[0] ?? null),
    exportFormatMixed,
    sharedClipToAoi: clipToAoiMixed ? null : (Array.from(clips)[0] ?? null),
    clipToAoiMixed,
    sharedMaxQps: maxQpsMixed ? null : (Array.from(qpsValues)[0] ?? null),
    maxQpsMixed,
  };
}
