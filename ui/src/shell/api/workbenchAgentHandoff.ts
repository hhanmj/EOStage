/**
 * Explicit, isolated two-way handoff model between Manual Map Workbench and Agent Chat/Map.
 *
 * The composer never carries a scene-list attachment. An explicit click asks the
 * backend to clone the complete frozen Manual Workbench batch into the target
 * Agent session; this snapshot only owns the pending chip and reverse-sync data.
 */

import type { Bbox, SceneRow } from "../../lib/bridge.ts";
import type { RowTaskState } from "./types.ts";

export interface WorkbenchHandoffSnapshot {
  id: string;
  /** Frozen Manual Workbench batch cloned by the explicit backend command. */
  sourceBatchId: string;
  /** Detached Agent-session batch identity, present after backend import. */
  importedBatchId?: string;
  sourceId: string;
  sourceLabel: string;
  totalCount: number;
  scenes: SceneRow[];
  selectedSceneIds: string[];
  workingAoi: Bbox | null;
  workingGeometry: Record<string, unknown> | null;
  aoiLabel: string;
  capturedAtMs: number;
}

export interface ManualWorkbenchHandoffAvailability {
  hasResults: boolean;
  sourceId: string;
  sourceLabel: string;
  loadedCount: number;
  totalCount: number;
  selectedCount: number;
}

export interface CreateWorkbenchHandoffInput {
  sourceBatchId?: string;
  importedBatchId?: string;
  sourceId: string;
  sourceLabel: string;
  scenes: readonly SceneRow[];
  totalCount?: number | null;
  checkedSceneIds?: ReadonlySet<string> | readonly string[] | null;
  workingAoi?: Bbox | null;
  workingGeometry?: Record<string, unknown> | null;
  aoiLabel?: string | null;
  nowMs?: number;
}

function cloneBbox(bbox: Bbox | null | undefined): Bbox | null {
  if (!bbox) return null;
  if (
    !Number.isFinite(bbox.west) ||
    !Number.isFinite(bbox.south) ||
    !Number.isFinite(bbox.east) ||
    !Number.isFinite(bbox.north)
  ) {
    return null;
  }
  return {
    west: bbox.west,
    south: bbox.south,
    east: bbox.east,
    north: bbox.north,
    ...(bbox.crs ? { crs: bbox.crs } : {}),
  };
}

function cloneGeometry(
  geometry: Record<string, unknown> | null | undefined
): Record<string, unknown> | null {
  if (!geometry || typeof geometry !== "object" || Array.isArray(geometry)) return null;
  try {
    return JSON.parse(JSON.stringify(geometry)) as Record<string, unknown>;
  } catch {
    return null;
  }
}

function cloneSceneRow(scene: SceneRow): SceneRow {
  return {
    ...scene,
    footprint_bbox: cloneBbox(scene.footprint_bbox),
    footprint_geojson:
      scene.footprint_geojson && typeof scene.footprint_geojson === "object"
        ? (cloneGeometry(scene.footprint_geojson as Record<string, unknown>) as SceneRow["footprint_geojson"])
        : scene.footprint_geojson,
  };
}

function normalizeSelectedIds(
  checkedSceneIds: ReadonlySet<string> | readonly string[] | null | undefined
): string[] {
  if (!checkedSceneIds) return [];
  const raw = Array.isArray(checkedSceneIds)
    ? checkedSceneIds
    : Array.from(checkedSceneIds);
  const seen = new Set<string>();
  const out: string[] = [];
  for (const id of raw) {
    const trimmed = typeof id === "string" ? id.trim() : "";
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}

let handoffSeq = 0;

/** Captures a detached snapshot for the pending chip and reverse sync. */
export function createWorkbenchHandoffSnapshot(
  input: CreateWorkbenchHandoffInput
): WorkbenchHandoffSnapshot | null {
  if (!input.scenes || input.scenes.length === 0) return null;
  const nowMs = typeof input.nowMs === "number" && Number.isFinite(input.nowMs) ? input.nowMs : Date.now();
  handoffSeq += 1;
  const clonedScenes = input.scenes.map(cloneSceneRow);
  const loadedCount = clonedScenes.length;
  const rawTotal =
    typeof input.totalCount === "number" && Number.isFinite(input.totalCount) && input.totalCount > 0
      ? Math.floor(input.totalCount)
      : loadedCount;
  const totalCount = Math.max(loadedCount, rawTotal);
  const selectedSceneIds = normalizeSelectedIds(input.checkedSceneIds);

  return {
    id: `wb-handoff-${nowMs.toString(36)}-${handoffSeq}`,
    sourceBatchId: (input.sourceBatchId || "").trim(),
    ...(input.importedBatchId ? { importedBatchId: input.importedBatchId.trim() } : {}),
    sourceId: (input.sourceId || "").trim(),
    sourceLabel: (input.sourceLabel || input.sourceId || "").trim(),
    totalCount,
    scenes: clonedScenes,
    selectedSceneIds,
    workingAoi: cloneBbox(input.workingAoi),
    workingGeometry: cloneGeometry(input.workingGeometry),
    aoiLabel: (input.aoiLabel || "").trim(),
    capturedAtMs: nowMs,
  };
}

/** Lightweight metadata for Entry A/B without leaking scene payloads. */
export function computeManualWorkbenchHandoffAvailability(input: {
  sourceId: string;
  sourceLabel: string;
  loadedCount: number;
  totalCount?: number | null;
  selectedCount?: number | null;
}): ManualWorkbenchHandoffAvailability {
  const loaded = Math.max(0, Math.floor(input.loadedCount || 0));
  const rawTotal =
    typeof input.totalCount === "number" && Number.isFinite(input.totalCount) && input.totalCount > 0
      ? Math.floor(input.totalCount)
      : loaded;
  const totalCount = loaded > 0 ? Math.max(loaded, rawTotal) : 0;
  const selectedCount = loaded > 0 ? Math.max(0, Math.floor(input.selectedCount || 0)) : 0;
  return {
    hasResults: loaded > 0,
    sourceId: (input.sourceId || "").trim(),
    sourceLabel: (input.sourceLabel || input.sourceId || "").trim(),
    loadedCount: loaded,
    totalCount,
    selectedCount,
  };
}

/** Resolves explicit and all-matching Manual Workbench selections to scene IDs. */
export function resolveManualWorkbenchHandoffSelectedSceneIds(input: {
  scenes: readonly SceneRow[];
  checkedSceneIds: ReadonlySet<string> | readonly string[];
  allMatchingSelected: boolean;
  excludedSceneIds: ReadonlySet<string>;
}): string[] {
  if (!input.allMatchingSelected) return normalizeSelectedIds(input.checkedSceneIds);
  return input.scenes
    .filter(
      (scene) =>
        !input.excludedSceneIds.has(scene.scene_id) &&
        !input.excludedSceneIds.has(scene.product_key ?? "")
    )
    .map((scene) => scene.scene_id)
    .filter((id) => id.trim().length > 0);
}

/** Keeps the composer chip aligned with the backend pagination total. */
export function resolveAgentComposerTotalSceneCount(input: {
  effectiveBatchTotalCount?: number | null;
  effectiveScenesLength: number;
}): number {
  const loaded = Math.max(0, Math.floor(input.effectiveScenesLength || 0));
  const total =
    typeof input.effectiveBatchTotalCount === "number" &&
    Number.isFinite(input.effectiveBatchTotalCount) &&
    input.effectiveBatchTotalCount > 0
      ? Math.floor(input.effectiveBatchTotalCount)
      : 0;
  if (loaded === 0 && total === 0) return 0;
  return Math.max(total, loaded);
}

/** Pre-handoff Agent workspace AOI/filter snapshot so Toggle OFF restores prior state cleanly. */
export interface HandoffPreStateSnapshot {
  workingAoi: Bbox | null;
  workingGeometry: Record<string, unknown> | null;
  aoiLabel: string;
  activeBatchFilter?: "all" | string;
}

/** `null` scope is a brand-new draft; otherwise the owning Agent session. */
export interface ScopedWorkbenchHandoff {
  scopeSessionId: string | null;
  snapshot: WorkbenchHandoffSnapshot;
  preState?: HandoffPreStateSnapshot;
}

export function resolvePendingWorkbenchHandoffForSession(
  scoped: ScopedWorkbenchHandoff | null,
  activeSessionId: string | null
): WorkbenchHandoffSnapshot | null {
  if (!scoped) return null;
  return scoped.scopeSessionId === activeSessionId ? scoped.snapshot : null;
}

export function dismissScopedWorkbenchHandoff(
  scoped: ScopedWorkbenchHandoff | null,
  expectedSnapshotId?: string
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  if (expectedSnapshotId && scoped.snapshot.id !== expectedSnapshotId) {
    return scoped;
  }
  return null;
}

export function reconcileScopedWorkbenchHandoffOnSessionChange(
  scoped: ScopedWorkbenchHandoff | null,
  nextSessionId: string | null
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  return scoped.scopeSessionId === nextSessionId ? scoped : null;
}

export function rebindScopedWorkbenchHandoffOnSessionCreated(
  scoped: ScopedWorkbenchHandoff | null,
  newSessionId: string
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  if (scoped.scopeSessionId === null) {
    return {
      scopeSessionId: newSessionId,
      snapshot: scoped.snapshot,
      ...(scoped.preState ? { preState: scoped.preState } : {}),
    };
  }
  return scoped;
}

export function clearScopedWorkbenchHandoffForSession(
  scoped: ScopedWorkbenchHandoff | null,
  sessionId: string | null
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  return scoped.scopeSessionId === sessionId ? null : scoped;
}

/** Restores a failed queued/steering handoff without replacing a newer one. */
export function restoreScopedWorkbenchHandoffIfEmpty(
  current: ScopedWorkbenchHandoff | null,
  snapshot: WorkbenchHandoffSnapshot,
  activeSessionId: string | null
): ScopedWorkbenchHandoff {
  if (current && current.scopeSessionId === activeSessionId) {
    return current;
  }
  return { scopeSessionId: activeSessionId, snapshot };
}

/**
 * Production-owned lifecycle orchestration for explicit handoffs. All callers
 * use the same semantic operations so generation invalidation and backend
 * mutation ordering cannot drift between New Chat, session switches, clears,
 * and imports.
 */
export interface WorkbenchHandoffOrchestrator {
  newChat(): void;
  switchSession(): void;
  clear<T>(persist: () => Promise<T>): Promise<T>;
  initializeSession<T>(initialize: () => Promise<T>): Promise<T | undefined>;
  activateBatch<T>(activate: () => Promise<T>): Promise<T | undefined>;
  importBatch<T, R>(
    execute: () => Promise<T>,
    commit: (value: T) => R
  ): Promise<R | undefined>;
}

export function createWorkbenchHandoffOrchestrator(): WorkbenchHandoffOrchestrator {
  let generation = 0;
  let queue: Promise<unknown> = Promise.resolve();
  const invalidate = () => {
    generation += 1;
  };
  const enqueue = <T>(task: () => Promise<T>): Promise<T> => {
    const next = queue.then(task, task);
    queue = next.catch(() => {});
    return next;
  };
  const runCurrent = <T>(execute: () => Promise<T>): Promise<T | undefined> => {
    const operationGeneration = ++generation;
    return enqueue(async () => {
      if (generation !== operationGeneration) return undefined;
      const value = await execute();
      return generation === operationGeneration ? value : undefined;
    });
  };
  return {
    newChat: invalidate,
    switchSession: invalidate,
    clear: (persist) => {
      invalidate();
      return enqueue(persist);
    },
    initializeSession: runCurrent,
    activateBatch: runCurrent,
    importBatch: (execute, commit) => {
      const importGeneration = ++generation;
      return enqueue(async () => {
        if (generation !== importGeneration) return undefined;
        const value = await execute();
        if (generation !== importGeneration) return undefined;
        return commit(value);
      });
    },
  };
}

export interface AgentDraftWorkspaceLike {
  workingAoi: Bbox | null;
  workingGeometry: Record<string, unknown> | null;
  aoiLabel: string;
  scenes?: SceneRow[];
  batchTotalCount?: number;
  resourceId?: string | null;
  sourceBatchId?: string | null;
}

/** Resolves reverse sync ("同步到地图工作台") from the active session or draft. */
export function resolveAgentReverseSyncFromWorkspace(input: {
  sessionId: string | null;
  sessionWorkspace: {
    workingAoi: Bbox | null;
    workingGeometry: Record<string, unknown> | null;
    aoiLabel: string;
    resourceId: string | null;
    batchId: string | null;
    scenes?: SceneRow[];
    rowStates?: Map<string, RowTaskState>;
    batchTotalCount?: number;
    batches?: Array<{
      batchId: string;
      resourceId: string | null;
      revision: number;
      scenes: SceneRow[];
      rowStates?: Map<string, RowTaskState>;
      totalCount?: number;
    }>;
  } | null;
  draftWorkspace: AgentDraftWorkspaceLike;
  targetResourceId?: string | null;
  targetBatchId?: string | null;
}): {
  targetAoi: Bbox | null;
  targetGeo: Record<string, unknown> | null;
  targetLabel: string;
  resolvedBatchEntry: {
    batchId: string;
    resourceId: string | null;
    revision: number;
    scenes: SceneRow[];
    rowStates?: Map<string, RowTaskState>;
    totalCount?: number;
  } | null;
  resolvedResourceId: string | null;
  resolvedBatchId: string | null;
  resolvedBatchRevision: number;
  resolvedBatchTotalCount: number;
  resolvedRowStates: Map<string, RowTaskState>;
  syncedScenes: SceneRow[];
} {
  const { sessionId: sid, sessionWorkspace: ws, draftWorkspace: draft, targetResourceId, targetBatchId } = input;
  const targetAoi = sid ? (ws?.workingAoi ?? null) : draft.workingAoi;
  const targetGeo = sid ? (ws?.workingGeometry ?? null) : draft.workingGeometry;
  const targetLabel = sid ? (ws?.aoiLabel ?? "") : draft.aoiLabel;
  const resolvedBatchEntry = targetBatchId
    ? ws?.batches?.find((b) => b.batchId === targetBatchId) ?? null
    : (ws?.batches?.find((b) => b.batchId === ws?.batchId) ?? null);
  const resolvedResourceId =
    targetResourceId ??
    resolvedBatchEntry?.resourceId ??
    (sid ? ws?.resourceId : draft.resourceId) ??
    null;
  const resolvedBatchId =
    targetBatchId ??
    resolvedBatchEntry?.batchId ??
    (sid ? ws?.batchId : draft.sourceBatchId?.trim() || null) ??
    null;
  const syncedScenes =
    resolvedBatchEntry?.scenes ?? (sid ? (ws?.scenes ?? []) : (draft.scenes ?? []));
  const rawTotal =
    resolvedBatchEntry?.totalCount ??
    (sid ? ws?.batchTotalCount : draft.batchTotalCount) ??
    syncedScenes.length;
  const resolvedBatchTotalCount =
    typeof rawTotal === "number" && Number.isFinite(rawTotal) && rawTotal >= syncedScenes.length
      ? Math.floor(rawTotal)
      : syncedScenes.length;
  const resolvedBatchRevision =
    typeof resolvedBatchEntry?.revision === "number" && Number.isFinite(resolvedBatchEntry.revision)
      ? resolvedBatchEntry.revision
      : 0;
  const resolvedRowStates = new Map<string, RowTaskState>(
    resolvedBatchEntry?.rowStates ?? (sid ? ws?.rowStates : undefined) ?? []
  );
  return {
    targetAoi,
    targetGeo,
    targetLabel,
    resolvedBatchEntry,
    resolvedResourceId,
    resolvedBatchId,
    resolvedBatchRevision,
    resolvedBatchTotalCount,
    resolvedRowStates,
    syncedScenes,
  };
}

/**
 * Unwraps Feature/FeatureCollection payloads to a Polygon/MultiPolygon suitable
 * for authoritative `setWorkingAoi` persistence, falling back to a rectangular
 * Polygon derived from `bbox`.
 */
export function normalizeReverseSyncPolygonGeometry(
  geometry: Record<string, unknown> | null | undefined,
  bbox: Bbox | null | undefined
): Record<string, unknown> | null {
  const unwrap = (raw: unknown): Record<string, unknown> | null => {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
    const obj = raw as Record<string, unknown>;
    if (obj.type === "Polygon" || obj.type === "MultiPolygon") {
      return cloneGeometry(obj);
    }
    if (obj.type === "Feature") {
      return unwrap(obj.geometry);
    }
    if (obj.type === "FeatureCollection" && Array.isArray(obj.features) && obj.features.length > 0) {
      return unwrap((obj.features[0] as Record<string, unknown> | undefined)?.geometry ?? obj.features[0]);
    }
    return null;
  };
  const unwrapped = unwrap(geometry);
  if (unwrapped) return unwrapped;
  const validBbox = cloneBbox(bbox);
  if (!validBbox || validBbox.east <= validBbox.west || validBbox.north <= validBbox.south) {
    return null;
  }
  return {
    type: "Polygon",
    coordinates: [[
      [validBbox.west, validBbox.south],
      [validBbox.east, validBbox.south],
      [validBbox.east, validBbox.north],
      [validBbox.west, validBbox.north],
      [validBbox.west, validBbox.south],
    ]],
  };
}

/** Computes an EPSG:4326 bounding box directly from Polygon/MultiPolygon coordinate rings. */
export function computeBboxFromPolygonGeometry(
  geometry: Record<string, unknown> | null | undefined
): Bbox | null {
  const unwrapped = normalizeReverseSyncPolygonGeometry(geometry, null);
  if (!unwrapped) return null;
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;
  const visit = (node: unknown) => {
    if (!Array.isArray(node)) return;
    if (
      node.length >= 2 &&
      typeof node[0] === "number" &&
      typeof node[1] === "number" &&
      Number.isFinite(node[0]) &&
      Number.isFinite(node[1])
    ) {
      const lng = node[0];
      const lat = node[1];
      if (lng < west) west = lng;
      if (lat < south) south = lat;
      if (lng > east) east = lng;
      if (lat > north) north = lat;
      return;
    }
    for (const child of node) visit(child);
  };
  visit(unwrapped.coordinates);
  if (![west, south, east, north].every(Number.isFinite)) return null;
  if (east <= west || north <= south) return null;
  return { west, south, east, north, crs: "EPSG:4326" };
}

/** Computes a valid EPSG:4326 union bbox covering the synced AOI and scene extents. */
export function computeBboxUnionForSync(
  aoi: Bbox | null | undefined,
  scenes: readonly SceneRow[]
): Bbox | null {
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;
  const include = (candidate: Bbox | null | undefined) => {
    const b = cloneBbox(candidate);
    if (!b || b.east < b.west || b.north < b.south) return;
    if (b.west < west) west = b.west;
    if (b.south < south) south = b.south;
    if (b.east > east) east = b.east;
    if (b.north > north) north = b.north;
  };
  include(aoi);
  for (const scene of scenes) {
    include(scene.footprint_bbox);
  }
  if (![west, south, east, north].every(Number.isFinite)) return null;
  return { west, south, east, north, crs: "EPSG:4326" };
}

const NISAR_PRODUCT_LEVEL_TOKENS = new Set([
  "RSLC",
  "GSLC",
  "GCOV",
  "GUNW",
  "GOFF",
  "RIFG",
  "RUNW",
  "ROFF",
  "SME2",
]);

const WORKBENCH_LEGACY_RESOURCE_ALIASES: Readonly<Record<string, string>> = {
  // Sentinel-1
  "sar.sentinel1.slc.v1": "science.sentinel-1.standard.v1",
  "sar.sentinel-1.slc.v1": "science.sentinel-1.standard.v1",
  "sar.sentinel-1.standard.v1": "science.sentinel-1.standard.v1",
  "asf.sentinel1": "science.sentinel-1.standard.v1",
  // Optical contract logical_dataset & legacy aliases
  "optical.copernicus.s2.sr.v1": "science.sentinel-2.l2a.v1",
  "optical.copernicus.s2.l2a.v1": "science.sentinel-2.l2a.v1",
  "optical.sentinel2.l2a.v1": "science.sentinel-2.l2a.v1",
  "optical.sentinel-2.l2a": "science.sentinel-2.l2a.v1",
  "optical.sentinel-2.l2a.v1": "science.sentinel-2.l2a.v1",
  "optical.copernicus.s2.l1c.v1": "science.sentinel-2.l1c.v1",
  "optical.sentinel2.l1c.v1": "science.sentinel-2.l1c.v1",
  "optical.sentinel-2.l1c": "science.sentinel-2.l1c.v1",
  "optical.sentinel-2.l1c.v1": "science.sentinel-2.l1c.v1",
  "optical.sentinel-3.standard": "science.sentinel-3.standard.v1",
  "optical.landsat.c2-l2.v1": "science.landsat.c2-l2.v1",
  "optical.landsat.c2.l2": "science.landsat.c2-l2.v1",
  "science.landsat.c2.l2.v1": "science.landsat.c2-l2.v1",
  "science.landsat.c2l2.v1": "science.landsat.c2-l2.v1",
  "science.hls.l30.v1": "science.hls.l30.v2",
  "optical.hls.l30.v2": "science.hls.l30.v2",
  "optical.hls-l30": "science.hls.l30.v2",
  "science.hls.s30.v1": "science.hls.s30.v2",
  "optical.hls.s30.v2": "science.hls.s30.v2",
  "optical.hls-s30": "science.hls.s30.v2",
  // SAR / InSAR derived contract logical_dataset & legacy aliases
  "sar.opera.s1.disp.v1": "science.opera.disp-s1.v1",
  "sar.alos-2.palsar-2.scansar.l1.1.v1": "science.alos-2.palsar-2.scansar-l1.1.v1",
  "science.alos-2.scansar.v1": "science.alos-2.palsar-2.scansar-l1.1.v1",
  "science.alos.palsar.l1.0-1.5.v1": "science.alos.palsar.v1",
  "sar.comet.licsar.interferogram.v1": "science.comet.licsar.v1",
  // Orbit / atmospheric / DEM aliases
  "orbit.sentinel1.poeorb.v1": "orbit.sentinel-1.poeorb.v1",
  "auxiliary.gacos.ztd.v1": "atmospheric.gacos.ztd.v1",
  "dem.copernicus.glo30.v1": "dem.cop30.v1",
  "dem.copernicus.glo90.v1": "dem.cop90.v1",
  // Reverse keys from OPEN_GEODATA_RESOURCE_TO_DATASET
  "esa_worldcover": "science.esa.worldcover.v1",
  "jrc_gsw": "science.jrc.gsw.v1",
  "alos_palsar_mosaic": "science.alos.palsar-mosaic.v1",
  "modis_ndvi": "science.modis.ndvi.v1",
  "sentinel_5p": "atmospheric.sentinel-5p.l2.v1",
  "opera_disp_s1": "science.opera.disp-s1.v1",
  "opera_rtc_s1": "science.opera.rtc-s1.v1",
  "mpc_s1_rtc": "science.mpc.sentinel-1-rtc.v1",
  "aria_s1_gunw": "science.aria.s1-gunw.v1",
  "comet_licsar": "science.comet.licsar.v1",
  "usgs_earthquake": "event.usgs.earthquake.v1",
  "ngl_gnss": "geodesy.ngl.gnss.v1",
  "gem_active_faults": "geodesy.gem.active-faults.v1",
  "nisar_orbit_oe": "orbit.nisar.oe.v1",
  "copernicus_pod_orbit": "orbit.copernicus.pod.v1",
  "open_meteo_era5": "atmospheric.era5.reanalysis.v1",
  "ionospheric_ionex": "ionospheric.igs.gim.v1",
  "gee_catalog": "science.gee.catalog.v1",
  "whu_clcd": "science.whu.clcd.v1",
  "tum_eot20": "science.tum.eot20.v1",
  "gebco_2026": "science.gebco.bathymetry-2026.v1",
  "noaa_etopo_2022": "science.noaa.etopo-2022.v1",
  "nasa_black_marble": "science.nasa.black-marble.v1",
  "nasa_emit": "science.nasa.emit.l2a.v1",
  "nasa_ecostress": "science.nasa.ecostress.l2t.v1",
  "swot_l2_hydrology": "science.swot.l2-hr.hydrology.v1",
  "dlr_enmap": "science.dlr.enmap.l2a.v1",
  "aws_sentinel1_grd": "science.aws.sentinel-1-grd.v1",
  "noaa_aws_weather": "science.noaa.aws-weather.v1",
  "overture_maps": "science.overture.maps.v1",
  "usgs_declass": "science.usgs.declass.v1",
  "bhoonidhi_eos04_mrs_l2b": "science.isro.eos04.mrs-l2b.v1",
  "bhoonidhi_resourcesat_liss4": "science.isro.resourcesat.liss4.v1",
  "bhoonidhi_irs1a_liss": "science.isro.irs1a.liss.v1",
  "bhoonidhi_eos04_sm": "science.isro.eos04.sm.v1",
};

const RAW_PROVIDER_ONLY_TOKENS = new Set([
  "asf.catalog",
  "asf.nasa.earthdata",
  "asf.sentinel-1-orbits",
  "bhoonidhi",
  "cdse.copernicus",
  "comet.licsar.portal",
  "copernicus.aws",
  "copernicus.dataspace.odata",
  "copernicus.dataspace.stac",
  "dlr.geoservice.stac",
  "ecmwf.era5.arco",
  "element84.earth-search",
  "fabdem.public",
  "gacos.webform",
  "gebco.bodc",
  "gem15.public",
  "geodata.xyz-tiles",
  "google.earth-engine",
  "google.earth.engine",
  "isro.nrsc.bhoonidhi",
  "local.file",
  "microsoft.planetary-computer",
  "microsoft.planetary.computer",
  "mpc.stac",
  "nasa.cmr.laads",
  "nasa.cmr.lpcloud",
  "nasa.cmr.pocloud",
  "nasa.laads.earthdata",
  "nasa.lpdaac.earthdata",
  "nasa.podaac.earthdata",
  "nisar-dem.asf.earthdata",
  "noaa.ncei",
  "opentopography",
  "planetary-computer",
  "seanoe.dgfi.tum",
  "unr.ngl.geodesy",
  "usgs.earthquake.fdsn",
  "usgs.eros.m2m",
  "zenodo.whu.clcd",
]);

/** Canonical registered workbench resource IDs aligned with dataSourceCatalogRegistry.json. */
export const KNOWN_WORKBENCH_RESOURCE_IDS: ReadonlySet<string> = new Set([
  "atmospheric.era5.reanalysis.v1",
  "atmospheric.gacos.ztd.v1",
  "atmospheric.sentinel-5p.l2.v1",
  "auxiliary.xyz-tiles.v1",
  "dem.aster-gdem.v3",
  "dem.aw3d30-ellipsoidal.v1",
  "dem.aw3d30.v1",
  "dem.cop30.v1",
  "dem.cop90.v1",
  "dem.fabdem.v1",
  "dem.gem15-dsm.v1",
  "dem.gem15-dtm.v1",
  "dem.nasadem.v1",
  "dem.nisar-dem.v1",
  "dem.srtm-gl1-ellipsoidal.v1",
  "dem.srtm-gl1.v1",
  "dem.srtm-gl3.v1",
  "event.usgs.earthquake.v1",
  "geodesy.gem.active-faults.v1",
  "geodesy.ngl.gnss.v1",
  "ionospheric.igs.gim.v1",
  "orbit.copernicus.pod.v1",
  "orbit.nisar.oe.v1",
  "orbit.sentinel-1.poeorb.v1",
  "science.alos-2.palsar-2.scansar-l1.1.v1",
  "science.alos.palsar-mosaic.v1",
  "science.alos.palsar.v1",
  "science.aria.s1-gunw.v1",
  "science.aws.sentinel-1-grd.v1",
  "science.comet.licsar.v1",
  "science.dlr.enmap.l2a.v1",
  "science.esa.worldcover.v1",
  "science.gebco.bathymetry-2026.v1",
  "science.gee.catalog.v1",
  "science.gee.dem-glo30.v1",
  "science.gee.dynamic-world.v1",
  "science.gee.era5-land.v1",
  "science.gee.gem-15.v1",
  "science.gee.gsw.v1",
  "science.gee.landsat8.v1",
  "science.gee.landsat9.v1",
  "science.gee.modis-ndvi.v1",
  "science.gee.nasadem.v1",
  "science.gee.s1-grd.v1",
  "science.gee.s2-sr.v1",
  "science.gee.s5p-no2.v1",
  "science.gee.worldcover.v1",
  "science.hls.l30.v2",
  "science.hls.s30.v2",
  "science.isro.eos04.mrs-l2b.v1",
  "science.isro.eos04.sm.v1",
  "science.isro.irs1a.liss.v1",
  "science.isro.resourcesat.liss4.v1",
  "science.jrc.gsw.v1",
  "science.landsat.c2-l2.v1",
  "science.modis.ndvi.v1",
  "science.mpc.sentinel-1-rtc.v1",
  "science.nasa.black-marble.v1",
  "science.nasa.ecostress.l2t.v1",
  "science.nasa.emit.l2a.v1",
  "science.nisar.l.rslc.provisional.v1",
  "science.nisar.s.ssar.rslc.v1",
  "science.noaa.aws-weather.v1",
  "science.noaa.etopo-2022.v1",
  "science.opera.disp-s1.v1",
  "science.opera.rtc-s1.v1",
  "science.overture.maps.v1",
  "science.seasat.sar.v1",
  "science.sentinel-1.slc-burst.v1",
  "science.sentinel-1.standard.v1",
  "science.sentinel-2.l1c.v1",
  "science.sentinel-2.l2a.v1",
  "science.sentinel-3.standard.v1",
  "science.swot.l2-hr.hydrology.v1",
  "science.tum.eot20.v1",
  "science.usgs.declass.v1",
  "science.whu.clcd.v1",
]);

function normalizeNisarResourceTokenToWorkbenchId(raw: string): string | null {
  const lower = raw.trim().toLowerCase();
  if (
    !lower.startsWith("science.nisar.") &&
    !lower.startsWith("sar.nisar.") &&
    !lower.startsWith("asf.nisar.")
  ) {
    return null;
  }
  if (lower.includes(".s.") || lower.includes(".ssar.")) {
    return "science.nisar.s.ssar.rslc.v1";
  }
  return "science.nisar.l.rslc.provisional.v1";
}

function sceneMetadataString(scene: SceneRow, key: string): string {
  const meta = scene.native_metadata as Record<string, unknown> | null | undefined;
  if (meta && typeof meta === "object" && typeof meta[key] === "string") {
    return (meta[key] as string).trim();
  }
  const props =
    meta && typeof meta === "object" && meta.properties && typeof meta.properties === "object"
      ? (meta.properties as Record<string, unknown>)
      : null;
  if (props && typeof props[key] === "string") {
    return (props[key] as string).trim();
  }
  return "";
}

function resolveKnownAliasOrNisarToken(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const lower = trimmed.toLowerCase();
  if (RAW_PROVIDER_ONLY_TOKENS.has(lower)) return null;
  const nisarCanonical = normalizeNisarResourceTokenToWorkbenchId(trimmed);
  if (nisarCanonical) return nisarCanonical;
  const alias = WORKBENCH_LEGACY_RESOURCE_ALIASES[lower];
  if (alias) return alias;
  if (KNOWN_WORKBENCH_RESOURCE_IDS.has(trimmed)) return trimmed;
  return null;
}

/**
 * Returns true when a SceneRow represents a NASA/ISRO NISAR product (L-band or S-band),
 * regardless of whether the owning workbench resource ID has settled yet.
 */
export function isNisarSceneRow(scene: SceneRow | null | undefined): boolean {
  if (!scene) return false;
  const sarDataset =
    typeof scene.sar_product?.dataset === "string"
      ? scene.sar_product.dataset.trim().toLowerCase()
      : "";
  if (
    sarDataset.startsWith("sar.nisar.") ||
    sarDataset.startsWith("science.nisar.") ||
    sarDataset.startsWith("asf.nisar.")
  ) {
    return true;
  }
  const logical = sceneMetadataString(scene, "logical_dataset").toLowerCase();
  if (
    logical.startsWith("sar.nisar.") ||
    logical.startsWith("science.nisar.") ||
    logical.startsWith("asf.nisar.")
  ) {
    return true;
  }
  const dataset = sceneMetadataString(scene, "dataset").toLowerCase();
  if (
    dataset.startsWith("sar.nisar.") ||
    dataset.startsWith("science.nisar.") ||
    dataset.startsWith("asf.nisar.")
  ) {
    return true;
  }
  const rawDataset =
    typeof (scene as unknown as Record<string, unknown>).dataset === "string"
      ? String((scene as unknown as Record<string, unknown>).dataset).trim().toLowerCase()
      : "";
  if (
    rawDataset.startsWith("sar.nisar.") ||
    rawDataset.startsWith("science.nisar.") ||
    rawDataset.startsWith("asf.nisar.")
  ) {
    return true;
  }
  const collectionShortName = (
    sceneMetadataString(scene, "collection_short_name") ||
    sceneMetadataString(scene, "short_name")
  ).toUpperCase();
  if (collectionShortName.startsWith("NISAR_") || collectionShortName.includes("NISAR")) {
    return true;
  }
  const platform = (scene.platform || "").trim().toUpperCase();
  if (platform.includes("NISAR")) return true;
  const idUpper = [scene.scene_id || "", scene.file_name || "", scene.product_key || ""]
    .join(" ")
    .toUpperCase();
  return /\bNISAR_[LS]\d?_/.test(idUpper) || /\bNISAR_S_/.test(idUpper);
}

function inferWorkbenchResourceIdFromScenes(scenes: readonly SceneRow[]): string | null {
  for (const s of scenes) {
    const sarDataset =
      typeof s.sar_product?.dataset === "string" ? s.sar_product.dataset.trim() : "";
    const rawDataset =
      typeof (s as unknown as Record<string, unknown>).dataset === "string"
        ? String((s as unknown as Record<string, unknown>).dataset).trim()
        : "";
    const logicalDataset =
      sceneMetadataString(s, "logical_dataset") || sceneMetadataString(s, "dataset");
    for (const candidate of [sarDataset, rawDataset, logicalDataset]) {
      const resolved = resolveKnownAliasOrNisarToken(candidate);
      if (resolved) return resolved;
    }

    const combinedUpper = [
      s.scene_id || "",
      s.product_key || "",
      s.file_name || "",
      s.platform || "",
      rawDataset,
      logicalDataset,
      sceneMetadataString(s, "collection_short_name"),
      sceneMetadataString(s, "short_name"),
    ]
      .join(" ")
      .toUpperCase();
    if (
      /(?:^|[^A-Z0-9])NISAR_S\d?_/.test(combinedUpper) ||
      /(?:^|[^A-Z0-9])NISAR[-_\s]S(?:[^A-Z0-9]|$)/.test(combinedUpper) ||
      (combinedUpper.includes("NISAR") && /(?:^|[^A-Z0-9])S[-_\s]?BAND(?:[^A-Z0-9]|$)/.test(combinedUpper)) ||
      (combinedUpper.includes("NISAR") && combinedUpper.includes("SSAR"))
    ) {
      return "science.nisar.s.ssar.rslc.v1";
    }
    if (isNisarSceneRow(s)) {
      return "science.nisar.l.rslc.provisional.v1";
    }
    if (combinedUpper.includes("SWOT_L2_HR_") || combinedUpper.includes("SCIENCE.SWOT.") || /\bSWOT\b/.test(combinedUpper)) {
      return "science.swot.l2-hr.hydrology.v1";
    }
    if (combinedUpper.includes("LICSAR") || combinedUpper.includes("COMET.LICSAR")) {
      return "science.comet.licsar.v1";
    }
    if (combinedUpper.includes("SENTINEL-3") || /\bS3[AB]_(OL|SL|SR|SY)_/.test(combinedUpper)) {
      return "science.sentinel-3.standard.v1";
    }
    if (combinedUpper.includes("SENTINEL-2-L1C") || /\bS2[ABC]_MSIL1C_/.test(combinedUpper)) {
      return "science.sentinel-2.l1c.v1";
    }
    if (combinedUpper.includes("SENTINEL-2-L2A") || /\bS2[ABC]_MSIL2A_/.test(combinedUpper)) {
      return "science.sentinel-2.l2a.v1";
    }
    if (combinedUpper.includes("LANDSAT-C2-L2") || /\bL[CETM]0[45789]_L2/.test(combinedUpper)) {
      return "science.landsat.c2-l2.v1";
    }
    if (combinedUpper.includes("HLS.L30.") || combinedUpper.includes("HLS-L30")) {
      return "science.hls.l30.v2";
    }
    if (combinedUpper.includes("HLS.S30.") || combinedUpper.includes("HLS-S30")) {
      return "science.hls.s30.v2";
    }
    if (combinedUpper.includes("ENMAP") || combinedUpper.includes("DLR.ENMAP")) {
      return "science.dlr.enmap.l2a.v1";
    }
    if (combinedUpper.includes("EMIT_L2A") || combinedUpper.includes("NASA.EMIT")) {
      return "science.nasa.emit.l2a.v1";
    }
    if (combinedUpper.includes("ECOSTRESS") || combinedUpper.includes("ECO_L2T") || combinedUpper.includes("ECOV")) {
      return "science.nasa.ecostress.l2t.v1";
    }
    if (combinedUpper.includes("VNP46A") || combinedUpper.includes("BLACK_MARBLE") || combinedUpper.includes("BLACK-MARBLE")) {
      return "science.nasa.black-marble.v1";
    }
    if (combinedUpper.includes("IRS1A") || combinedUpper.includes("IRS-1A")) {
      return "science.isro.irs1a.liss.v1";
    }
    if (combinedUpper.includes("RESOURCESAT") || combinedUpper.includes("LISS4")) {
      return "science.isro.resourcesat.liss4.v1";
    }
    if (combinedUpper.includes("EOS04") || combinedUpper.includes("EOS-04")) {
      return combinedUpper.includes("SM") ? "science.isro.eos04.sm.v1" : "science.isro.eos04.mrs-l2b.v1";
    }
    if (combinedUpper.includes("ALOS2") || combinedUpper.includes("PALSAR-2")) {
      return "science.alos-2.palsar-2.scansar-l1.1.v1";
    }
    if (combinedUpper.includes("ALPSRP") || combinedUpper.includes("ALOS PALSAR")) {
      return "science.alos.palsar.v1";
    }
    if (combinedUpper.includes("OPERA_L2_RTC")) {
      return "science.opera.rtc-s1.v1";
    }
    if (combinedUpper.includes("OPERA_L")) {
      return "science.opera.disp-s1.v1";
    }
    if (combinedUpper.includes("S1-GUNW")) {
      return "science.aria.s1-gunw.v1";
    }
    if (combinedUpper.includes("MPC_S1_RTC") || combinedUpper.includes("SENTINEL-1-RTC")) {
      return "science.mpc.sentinel-1-rtc.v1";
    }
    if (combinedUpper.includes("GEM_ACTIVE_FAULTS")) {
      return "geodesy.gem.active-faults.v1";
    }
    if (combinedUpper.includes("USGS_EQ") || combinedUpper.includes("EARTHQUAKE")) {
      return "event.usgs.earthquake.v1";
    }
    if (/\bS1_.*_BURST\b/.test(combinedUpper) || combinedUpper.includes("SLC-BURST")) {
      return "science.sentinel-1.slc-burst.v1";
    }
    if (/\bS1[ABCD]_(IW|EW|SM)_/.test(combinedUpper) || combinedUpper.includes("SENTINEL-1")) {
      return "science.sentinel-1.standard.v1";
    }
  }
  return null;
}

/**
 * Normalizes an Agent-emitted resource ID (e.g. `science.nisar.l.rslc.validated.v1`,
 * `science.nisar.l.rslc.v1`, `sar.nisar.l.rslc.provisional.v1`, `asf.nisar.l.rslc.provisional.v1`,
 * `optical.sentinel-2.l2a`, `sar.opera.s1.disp.v1`, `swot_l2_hydrology`, legacy aliases,
 * or raw provider-only tokens) to the Map Workbench's canonical registered resource ID.
 * When an incoming token is unknown/unregistered, falls through to scene inspection before
 * returning null or the caller's registered fallback.
 */
export function normalizeReverseSyncResourceId(
  resourceId: string | null | undefined,
  scenes: readonly SceneRow[] = [],
  registeredIds?: ReadonlySet<string>
): string | null {
  const trimmed = typeof resourceId === "string" ? resourceId.trim() : "";
  if (trimmed) {
    const known = resolveKnownAliasOrNisarToken(trimmed);
    if (known) return known;
    if (registeredIds?.has(trimmed)) return trimmed;
  }
  const inferred = inferWorkbenchResourceIdFromScenes(scenes);
  if (inferred) return inferred;
  return null;
}

function extractNisarLevelFromProductType(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const upper = raw.trim().toUpperCase();
  if (NISAR_PRODUCT_LEVEL_TOKENS.has(upper)) return upper;
  for (const token of NISAR_PRODUCT_LEVEL_TOKENS) {
    if (
      upper.endsWith(`_${token}`) ||
      upper.endsWith(`-${token}`) ||
      upper.includes(`_${token}_`)
    ) {
      return token;
    }
  }
  return null;
}

/** Infers consistent search parameters (product level/type and date span) from synced scenes. */
export function inferSearchParamsFromSyncedScenes(
  resourceId: string | null | undefined,
  scenes: readonly SceneRow[]
): {
  productType: string | null;
  nisarProductLevel: string | null;
  startDate: string | null;
  endDate: string | null;
} {
  if (!scenes.length) {
    return { productType: null, nisarProductLevel: null, startDate: null, endDate: null };
  }
  const isNisar =
    typeof resourceId === "string" && resourceId.startsWith("science.nisar.");
  let minDate: string | null = null;
  let maxDate: string | null = null;
  const rawProductTypes = new Set<string>();
  const nisarLevels = new Set<string>();

  for (const scene of scenes) {
    const dt = typeof scene.acquisition_datetime === "string" ? scene.acquisition_datetime.trim() : "";
    const isoDayMatch = dt.match(/^(\d{4}-\d{2}-\d{2})/);
    if (isoDayMatch) {
      const day = isoDayMatch[1];
      if (!minDate || day < minDate) minDate = day;
      if (!maxDate || day > maxDate) maxDate = day;
    }
    const pt = typeof scene.product_type === "string" ? scene.product_type.trim() : "";
    if (pt) {
      rawProductTypes.add(pt);
      if (isNisar) {
        const lvl = extractNisarLevelFromProductType(pt);
        if (lvl) nisarLevels.add(lvl);
      }
    }
  }

  const nisarProductLevel =
    isNisar && nisarLevels.size === 1 ? Array.from(nisarLevels)[0] : null;
  const productType =
    nisarProductLevel ??
    (rawProductTypes.size === 1 ? Array.from(rawProductTypes)[0] : null);

  return {
    productType,
    nisarProductLevel,
    startDate: minDate,
    endDate: maxDate,
  };
}
