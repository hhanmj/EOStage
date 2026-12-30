/**
 * Explicit, isolated two-way handoff model between Manual Map Workbench and Agent Chat/Map.
 *
 * The composer never carries a scene-list attachment. An explicit click asks the
 * backend to clone the complete frozen Manual Workbench batch into the target
 * Agent session; this snapshot only owns the pending chip and reverse-sync data.
 */

import type { Bbox, Json, SceneRow } from "../../lib/bridge.ts";
import { deriveWrappedAoiEnvelope } from "../../lib/antimeridian.ts";
import {
  agentBatchViewKey,
  getMultiSourceBatchColor,
  workbenchBatchViewKey,
} from "../../lib/resultBatchViewStateStore.ts";
import type { RowTaskState } from "./types.ts";

export interface WorkbenchHandoffSnapshot {
  id: string;
  /** Frozen Manual Workbench batch cloned by the explicit backend command. */
  sourceBatchId: string;
  /** Detached Agent-session batch identity, present after backend import. */
  importedBatchId?: string;
  /** All detached Agent-session batch identities when multiple batches are imported together. */
  importedBatchIds?: string[];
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
  /** Context-aware display mode computed for the composer reference button. */
  referenceMode?: SmartWorkbenchReferenceMode;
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

/**
 * Complete left-panel search filter snapshot captured per multi-source batch
 * so switching capsules restores all user-configured parameters cleanly.
 */
export interface WorkbenchBatchFilterSnapshot {
  platforms: string[];
  productType: string;
  nisarProductLevel?: string | null;
  polarizations: string[];
  beamModes: string[];
  lookDirection: string | null;
  orbitDirection: string;
  relativeOrbit: string;
  path: string;
  frame: string;
  startDate: string | null;
  endDate: string | null;
  opticalDraft?: Record<string, unknown> | null;
}

/**
 * A single dataset batch preserved inside Manual Map Workbench's multi-source state
 * (e.g. after syncing 2+ heterogeneous batches from an Agent conversation).
 */
export interface WorkbenchMultiSourceBatch {
  batchId: string;
  resourceId: string;
  sourceLabel: string;
  revision: number;
  scenes: SceneRow[];
  totalCount: number;
  rowStates: Map<string, RowTaskState>;
  visible: boolean;
  color: string;
  searchParams: {
    productType: string | null;
    nisarProductLevel: string | null;
    startDate: string | null;
    endDate: string | null;
  };
  /** Optional full left-panel form draft preserved across capsule switches. */
  filterSnapshot?: WorkbenchBatchFilterSnapshot;
  fromAgentSessionId?: string | null;
  updatedAtMs: number;
}

/**
 * Lightweight batch entry for resolving N-batch reverse sync without losing any
 * non-empty dataset from the Agent session.
 */
export interface AgentReverseSyncBatchCandidate {
  batchId: string;
  resourceId: string | null;
  revision: number;
  scenes: SceneRow[];
  rowStates?: Map<string, RowTaskState>;
  totalCount?: number;
  sourceLabel?: string | null;
  updatedAtMs?: number;
}

/**
 * Resolves ALL effective batches for `Agent -> 同步到地图工作台` handoff.
 * Filters out empty 0-scene placeholder batches whenever at least one non-empty
 * batch exists (matching Agent split-screen counts), normalizes resource IDs,
 * infers per-batch search parameters, and assigns deterministic colors from the
 * shared `MULTI_SOURCE_BATCH_COLORS` SSOT palette.
 */
export function resolveAllAgentReverseSyncBatches(input: {
  sessionId: string | null;
  batches: readonly AgentReverseSyncBatchCandidate[];
  targetBatchId?: string | null;
  activeBatchFilter?: "all" | string | null;
  registeredIds?: ReadonlySet<string>;
  resolveShortLabel?: (batch: AgentReverseSyncBatchCandidate, normalizedResourceId: string) => string;
  fallbackResourceId?: string;
}): {
  batches: WorkbenchMultiSourceBatch[];
  activeBatchId: string | null;
} {
  const {
    sessionId,
    batches,
    targetBatchId,
    activeBatchFilter,
    registeredIds,
    resolveShortLabel,
    fallbackResourceId = "science.sentinel-1.standard.v1",
  } = input;

  const withId = batches.filter((b) => Boolean(b.batchId && b.batchId.trim().length > 0));
  if (withId.length === 0) {
    return { batches: [], activeBatchId: null };
  }

  const nonEmpty = withId.filter((b) => b.scenes.length > 0 || (b.totalCount ?? 0) > 0);
  const effective = nonEmpty.length > 0 ? nonEmpty : withId;

  // Deduplicate by batchId (preserving distinct NISAR product levels, distinct GEE sub-assets,
  // and distinct independent search batches that share a coarse workbench resourceId).
  const deduped = new Map<string, { candidate: AgentReverseSyncBatchCandidate; normalizedResourceId: string }>();
  for (const candidate of effective) {
    const cleanBatchId = candidate.batchId.trim();
    const normalizedResourceId =
      normalizeReverseSyncResourceId(candidate.resourceId, candidate.scenes, registeredIds) ??
      (candidate.resourceId?.trim() || fallbackResourceId);
    const prev = deduped.get(cleanBatchId);
    if (
      !prev ||
      candidate.revision > prev.candidate.revision ||
      (candidate.updatedAtMs ?? 0) >= (prev.candidate.updatedAtMs ?? 0)
    ) {
      deduped.set(cleanBatchId, { candidate, normalizedResourceId });
    }
  }

  const resolved: WorkbenchMultiSourceBatch[] = [];
  let idx = 0;
  for (const { candidate, normalizedResourceId } of deduped.values()) {
    const clonedScenes = candidate.scenes.map(cloneSceneRow);
    const totalCount = Math.max(
      typeof candidate.totalCount === "number" && Number.isFinite(candidate.totalCount)
        ? Math.floor(candidate.totalCount)
        : clonedScenes.length,
      clonedScenes.length
    );
    const sourceLabel =
      resolveShortLabel?.(candidate, normalizedResourceId) ||
      candidate.sourceLabel?.trim() ||
      normalizedResourceId;
    resolved.push({
      batchId: candidate.batchId.trim(),
      resourceId: normalizedResourceId,
      sourceLabel,
      revision:
        typeof candidate.revision === "number" && Number.isFinite(candidate.revision)
          ? candidate.revision
          : 0,
      scenes: clonedScenes,
      totalCount,
      rowStates: new Map<string, RowTaskState>(candidate.rowStates ?? []),
      visible: true,
      color: getMultiSourceBatchColor(idx),
      searchParams: inferSearchParamsFromSyncedScenes(normalizedResourceId, clonedScenes),
      fromAgentSessionId: sessionId,
      updatedAtMs: candidate.updatedAtMs ?? Date.now(),
    });
    idx += 1;
  }

  const preferredId =
    (targetBatchId && resolved.some((b) => b.batchId === targetBatchId) ? targetBatchId : null) ??
    (activeBatchFilter && activeBatchFilter !== "all" && resolved.some((b) => b.batchId === activeBatchFilter)
      ? activeBatchFilter
      : null) ??
    resolved[resolved.length - 1]?.batchId ??
    null;

  return { batches: resolved, activeBatchId: preferredId };
}

/**
 * Resolves surface-isolated `resultBatchViewStateStore` keys for copying view state
 * across Agent <-> Map Workbench boundaries without sharing a raw `batchId` key.
 */
export function resolveReverseSyncViewStateKeys(
  sessionId: string | null | undefined,
  agentBatchId: string | null | undefined,
  workbenchBatchId?: string | null | undefined,
): { agentKey: string; workbenchKey: string } {
  const effectiveWbBatchId = workbenchBatchId ?? agentBatchId;
  return {
    agentKey: agentBatchViewKey(sessionId, agentBatchId),
    workbenchKey: workbenchBatchViewKey(effectiveWbBatchId),
  };
}

function splitAntimeridianBbox(bbox: Bbox | null | undefined): Bbox[] {
  const c = cloneBbox(bbox);
  if (!c) return [];
  if (c.west <= c.east) return [c];
  // Antimeridian-crossing bbox (`west > east`): split into east-of-date-line & west-of-date-line windows.
  return [
    { west: c.west, south: c.south, east: 180, north: c.north, crs: "EPSG:4326" },
    { west: -180, south: c.south, east: c.east, north: c.north, crs: "EPSG:4326" },
  ];
}

function envelopeWindowsForRegion(
  bbox: Bbox | null | undefined,
  geometry: Record<string, unknown> | null | undefined
): readonly Bbox[] {
  const polygon = normalizeReverseSyncPolygonGeometry(geometry, null);
  if (polygon) {
    try {
      const wrapped = deriveWrappedAoiEnvelope(polygon as Json);
      if (wrapped && wrapped.requestWindows.length > 0) {
        return wrapped.requestWindows;
      }
    } catch {
      // Fall through to bbox splitting when geometry cannot be unwrapped.
    }
  }
  return splitAntimeridianBbox(bbox);
}

/** Returns true when two EPSG:4326 bounding boxes overlap or touch (antimeridian-safe). */
export function bboxesIntersect(
  a: Bbox | null | undefined,
  b: Bbox | null | undefined
): boolean {
  const wa = splitAntimeridianBbox(a);
  const wb = splitAntimeridianBbox(b);
  if (wa.length === 0 || wb.length === 0) return false;
  for (const ca of wa) {
    for (const cb of wb) {
      if (!(ca.east < cb.west || ca.west > cb.east || ca.north < cb.south || ca.south > cb.north)) {
        return true;
      }
    }
  }
  return false;
}

type Ring2D = Array<[number, number]>;

function extractOuterRings(geometry: Record<string, unknown> | null | undefined): Ring2D[] {
  const poly = normalizeReverseSyncPolygonGeometry(geometry, null);
  if (!poly) return [];
  const toRing = (raw: unknown): Ring2D | null => {
    if (!Array.isArray(raw) || raw.length < 3) return null;
    const pts: Ring2D = [];
    for (const item of raw) {
      if (
        Array.isArray(item) &&
        item.length >= 2 &&
        typeof item[0] === "number" &&
        typeof item[1] === "number" &&
        Number.isFinite(item[0]) &&
        Number.isFinite(item[1])
      ) {
        pts.push([item[0], item[1]]);
      }
    }
    return pts.length >= 3 ? pts : null;
  };
  const out: Ring2D[] = [];
  if (poly.type === "Polygon" && Array.isArray(poly.coordinates)) {
    const outer = toRing(poly.coordinates[0]);
    if (outer) out.push(outer);
  } else if (poly.type === "MultiPolygon" && Array.isArray(poly.coordinates)) {
    for (const sub of poly.coordinates) {
      if (Array.isArray(sub)) {
        const outer = toRing(sub[0]);
        if (outer) out.push(outer);
      }
    }
  }
  return out;
}

function pointInRing(pt: [number, number], ring: Ring2D): boolean {
  const [x, y] = pt;
  let inside = false;
  for (let i = 0, j = ring.length - 1; i < ring.length; j = i++) {
    const [xi, yi] = ring[i];
    const [xj, yj] = ring[j];
    const intersect =
      yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi || Number.EPSILON) + xi;
    if (intersect) inside = !inside;
  }
  return inside;
}

function orient2d(a: [number, number], b: [number, number], c: [number, number]): number {
  return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
}

function onSegment(a: [number, number], b: [number, number], p: [number, number]): boolean {
  return (
    Math.min(a[0], b[0]) - 1e-12 <= p[0] &&
    p[0] <= Math.max(a[0], b[0]) + 1e-12 &&
    Math.min(a[1], b[1]) - 1e-12 <= p[1] &&
    p[1] <= Math.max(a[1], b[1]) + 1e-12
  );
}

function segmentsIntersect(
  a: [number, number],
  b: [number, number],
  c: [number, number],
  d: [number, number]
): boolean {
  const o1 = orient2d(a, b, c);
  const o2 = orient2d(a, b, d);
  const o3 = orient2d(c, d, a);
  const o4 = orient2d(c, d, b);
  if ((o1 > 0 && o2 < 0 || o1 < 0 && o2 > 0) && (o3 > 0 && o4 < 0 || o3 < 0 && o4 > 0)) {
    return true;
  }
  if (Math.abs(o1) <= 1e-12 && onSegment(a, b, c)) return true;
  if (Math.abs(o2) <= 1e-12 && onSegment(a, b, d)) return true;
  if (Math.abs(o3) <= 1e-12 && onSegment(c, d, a)) return true;
  if (Math.abs(o4) <= 1e-12 && onSegment(c, d, b)) return true;
  return false;
}

function ringsIntersect(ra: Ring2D, rb: Ring2D): boolean {
  for (let i = 0; i < ra.length; i++) {
    const a1 = ra[i];
    const a2 = ra[(i + 1) % ra.length];
    for (let j = 0; j < rb.length; j++) {
      const b1 = rb[j];
      const b2 = rb[(j + 1) % rb.length];
      if (segmentsIntersect(a1, a2, b1, b2)) return true;
    }
  }
  if (pointInRing(ra[0], rb) || pointInRing(rb[0], ra)) return true;
  return false;
}

/**
 * Antimeridian-safe spatial overlap check between two regions using wrapped
 * envelope windows and (for non-wrapping polygons) 2D polygon intersection.
 */
export function geometriesOrBboxesIntersect(
  aBbox: Bbox | null | undefined,
  aGeometry: Record<string, unknown> | null | undefined,
  bBbox: Bbox | null | undefined,
  bGeometry: Record<string, unknown> | null | undefined
): boolean {
  const wa = envelopeWindowsForRegion(aBbox, aGeometry);
  const wb = envelopeWindowsForRegion(bBbox, bGeometry);
  if (wa.length === 0 || wb.length === 0) return false;
  let windowOverlap = false;
  for (const ca of wa) {
    for (const cb of wb) {
      if (!(ca.east < cb.west || ca.west > cb.east || ca.north < cb.south || ca.south > cb.north)) {
        windowOverlap = true;
        break;
      }
    }
    if (windowOverlap) break;
  }
  if (!windowOverlap) return false;
  // Refine diagonal bbox corner false-positives when both polygons are non-wrapping.
  if (wa.length === 1 && wb.length === 1 && aGeometry && bGeometry) {
    const ringsA = extractOuterRings(aGeometry);
    const ringsB = extractOuterRings(bGeometry);
    if (ringsA.length > 0 && ringsB.length > 0) {
      for (const ra of ringsA) {
        for (const rb of ringsB) {
          if (ringsIntersect(ra, rb)) return true;
        }
      }
      return false;
    }
  }
  return true;
}

/** Builds a deterministic sorted signature for a set/list of checked scene IDs. */
export function buildWorkbenchSelectionSignature(
  selectedSceneIds: ReadonlySet<string> | readonly string[] | null | undefined
): string {
  const normalized = normalizeSelectedIds(selectedSceneIds);
  if (normalized.length === 0) return "";
  normalized.sort();
  return normalized.join("\0");
}

export type SmartWorkbenchReferenceMode =
  | "hidden"
  | "recent"
  | "new_batch"
  | "new_selection";

export interface SmartWorkbenchReferenceInput {
  availability: ManualWorkbenchHandoffAvailability | null | undefined;
  /** All batch IDs currently loaded in Manual Workbench (single or multi-source). */
  workbenchBatchIds: readonly string[];
  /** Canonical sorted signature of checked scene IDs currently selected in Manual Workbench. */
  workbenchSelectionSignature: string;
  /** Active AOI bbox (or geometry/scene bbox fallback) in Manual Workbench. */
  workbenchAoi: Bbox | null;
  /** Optional active AOI polygon geometry in Manual Workbench. */
  workbenchGeometry?: Record<string, unknown> | null;
  /** True when the Agent conversation is still a new empty draft (before first message / bound AOI). */
  isNewEmptyConversation: boolean;
  /** Active Agent conversation's bound working AOI bbox (`null` if global / unbound). */
  conversationAoi: Bbox | null;
  /** Optional active Agent conversation's bound working AOI polygon geometry. */
  conversationGeometry?: Record<string, unknown> | null;
  /** False when the current workbench results have no importable backend batch snapshot. */
  hasImportableBatch?: boolean;
  /** Batch IDs already present in this conversation (originated here, synced from here, or attached earlier). */
  conversationKnownBatchIds: ReadonlySet<string>;
  /** Full reference keys (`batchKey::selectionSig`) already attached/sent in this conversation. */
  conversationKnownReferenceKeys: ReadonlySet<string>;
  /** Whether a workbench handoff chip is currently attached in the composer. */
  hasActiveHandoffChip: boolean;
}

export interface SmartWorkbenchReferenceResult {
  visible: boolean;
  mode: SmartWorkbenchReferenceMode;
  referenceKey: string;
}

/**
 * Computes context-aware visibility for `引用工作台最近检索` in AgentComposer.
 * Eliminates noise when the workbench is empty, already in the current chat,
 * already attached, or belongs to a disjoint study area.
 */
export function computeSmartWorkbenchReferenceState(
  input: SmartWorkbenchReferenceInput
): SmartWorkbenchReferenceResult {
  const {
    availability,
    workbenchBatchIds,
    workbenchSelectionSignature,
    workbenchAoi,
    workbenchGeometry,
    isNewEmptyConversation,
    conversationAoi,
    conversationGeometry,
    hasImportableBatch = true,
    conversationKnownBatchIds,
    conversationKnownReferenceKeys,
    hasActiveHandoffChip,
  } = input;

  if (!availability?.hasResults || !hasImportableBatch) {
    return { visible: false, mode: "hidden", referenceKey: "" };
  }

  const cleanBatchIds = normalizeSelectedIds(workbenchBatchIds).sort();
  const batchKey = cleanBatchIds.length > 0 ? cleanBatchIds.join(",") : (availability.sourceId || "").trim();
  const referenceKey = `${batchKey}::${workbenchSelectionSignature}`;

  // Hide once attached in the composer until another genuinely new batch/selection appears.
  if (hasActiveHandoffChip) {
    return { visible: false, mode: "hidden", referenceKey };
  }

  // Prevent cross-region context contamination when both conversation & workbench have AOIs/extents.
  const hasConvRegion = Boolean(conversationAoi || conversationGeometry);
  const hasWbRegion = Boolean(workbenchAoi || workbenchGeometry);
  if (
    hasConvRegion &&
    hasWbRegion &&
    !geometriesOrBboxesIntersect(conversationAoi, conversationGeometry, workbenchAoi, workbenchGeometry)
  ) {
    return { visible: false, mode: "hidden", referenceKey };
  }

  const hasNewBatch =
    cleanBatchIds.length > 0
      ? cleanBatchIds.some((id) => !conversationKnownBatchIds.has(id))
      : false;
  const hasSelection = workbenchSelectionSignature.length > 0;
  const alreadyReferencedExact = conversationKnownReferenceKeys.has(referenceKey);

  // If every workbench batch is already present in this conversation:
  if (cleanBatchIds.length > 0 && !hasNewBatch) {
    if (!hasSelection || alreadyReferencedExact) {
      return { visible: false, mode: "hidden", referenceKey };
    }
    return { visible: true, mode: "new_selection", referenceKey };
  }

  // Avoid re-showing the exact same batch+selection that was already attached/sent.
  if (alreadyReferencedExact) {
    return { visible: false, mode: "hidden", referenceKey };
  }

  // New / empty conversation with recent workbench results.
  if (isNewEmptyConversation) {
    return { visible: true, mode: "recent", referenceKey };
  }

  // Mid-conversation: same/overlapping AOI with a new search batch or updated selection.
  if (hasNewBatch) {
    return { visible: true, mode: "new_batch", referenceKey };
  }
  if (hasSelection) {
    return { visible: true, mode: "new_selection", referenceKey };
  }

  return { visible: false, mode: "hidden", referenceKey };
}

/**
 * Resolves the multi-source capsule index to update or activate for a batch page.
 * Always prefers an exact `batchId` match first so coexisting capsules sharing a
 * coarse `resourceId` (e.g. separate NISAR product-level searches A and B) never
 * overwrite an earlier capsule or create duplicate batch IDs. Falls back to the
 * active capsule on the same `resourceId`, and only then to the first capsule
 * sharing `resourceId`.
 */
export function findMatchingMultiSourceBatchIndex(
  batches: readonly WorkbenchMultiSourceBatch[],
  batchId: string | null | undefined,
  resourceId: string | null | undefined,
  activeBatchId?: string | null,
): number {
  const cleanBatchId = typeof batchId === "string" ? batchId.trim() : "";
  if (cleanBatchId) {
    const exactIdx = batches.findIndex((b) => b.batchId === cleanBatchId);
    if (exactIdx >= 0) return exactIdx;
  }
  const cleanResourceId = typeof resourceId === "string" ? resourceId.trim() : "";
  if (cleanResourceId) {
    const cleanActiveId = typeof activeBatchId === "string" ? activeBatchId.trim() : "";
    if (cleanActiveId) {
      const activeSameResourceIdx = batches.findIndex(
        (b) => b.batchId === cleanActiveId && b.resourceId === cleanResourceId,
      );
      if (activeSameResourceIdx >= 0) return activeSameResourceIdx;
    }
    return batches.findIndex((b) => b.resourceId === cleanResourceId);
  }
  return -1;
}
