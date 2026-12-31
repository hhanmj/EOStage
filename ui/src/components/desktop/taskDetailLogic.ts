import type { SnapshotItem } from "../../lib/generated/v3-contracts.ts";
import {
  SENTINEL2_L1C_LOGICAL_DATASET,
  SENTINEL2_L2A_LOGICAL_DATASET,
  SENTINEL2_L2A_PROVIDER_ID,
} from "../../lib/sentinel2Catalog.ts";
import type { ApplicationTask } from "../../shell/api/types.ts";
import { formatTaskTimestamp, isGacosWebformTask } from "../../shell/api/taskLogic.ts";
import { formatReadableSceneId, isBurstPageEntry } from "../../shell/api/sceneProgress.ts";
import { isCanonicalDemDatasetId } from "../../shell/api/taskCardNaming.ts";
import {
  normalizeTaskDisplayName,
  normalizeTaskProviderLabel,
  taskDataChannelLabel,
  taskDataTypeKey,
} from "./downloadFilterLogic.ts";

export interface DemDeliverableEntry {
  role: string;
  path: string;
  size_bytes: number;
}

export function demDeliverableRoleI18nKey(role: string): string | null {
  switch (role) {
    case "raw_dem":
      return "downloads.detail.demRoleRaw";
    case "ellipsoid_dem":
      return "downloads.detail.demRoleEllipsoid";
    case "sarscape_dem":
      return "downloads.detail.demRoleSarscapeDem";
    case "sarscape_hdr":
      return "downloads.detail.demRoleSarscapeHdr";
    case "sarscape_sml":
      return "downloads.detail.demRoleSarscapeSml";
    default:
      return null;
  }
}

export function extractDemDeliverables(
  item: {
    metadata?: Record<string, unknown> | null;
    destination?: string | null;
    bytes_completed?: number | null;
    done_bytes?: number | null;
    dem_deliverables?: DemDeliverableEntry[] | null;
  } | null | undefined,
): DemDeliverableEntry[] {
  if (!item) return [];
  if (Array.isArray(item.dem_deliverables) && item.dem_deliverables.length > 0) {
    return item.dem_deliverables.filter(
      (entry): entry is DemDeliverableEntry =>
        Boolean(entry && typeof entry.role === "string" && typeof entry.path === "string"),
    );
  }
  const metaRaw = item.metadata?.dem_deliverables;
  if (Array.isArray(metaRaw) && metaRaw.length > 0) {
    const parsed: DemDeliverableEntry[] = [];
    for (const entry of metaRaw) {
      if (!entry || typeof entry !== "object") continue;
      const rec = entry as Record<string, unknown>;
      if (typeof rec.role !== "string" || typeof rec.path !== "string") continue;
      parsed.push({
        role: rec.role,
        path: rec.path,
        size_bytes: typeof rec.size_bytes === "number" && Number.isFinite(rec.size_bytes) ? rec.size_bytes : 0,
      });
    }
    if (parsed.length > 0) return parsed;
  }
  if (typeof item.destination === "string" && item.destination.trim().length > 0) {
    const size =
      typeof item.bytes_completed === "number"
        ? item.bytes_completed
        : typeof item.done_bytes === "number"
          ? item.done_bytes
          : 0;
    return [{ role: "raw_dem", path: item.destination, size_bytes: size }];
  }
  return [];
}

export function middleTruncateFilename(name: string, maxLen = 40): string {
  if (name.length <= maxLen || maxLen < 12) return name;
  const keepStart = Math.ceil((maxLen - 1) * 0.55);
  const keepEnd = Math.floor((maxLen - 1) * 0.45);
  return `${name.slice(0, keepStart)}…${name.slice(name.length - keepEnd)}`;
}

export type DetailTaskKind = "gacos" | "orbit" | "dem" | "imagery";

/**
 * Classify a task into one of the 4 detail presentation types so each type
 * renders only relevant metadata, delivery lists, and controls.
 */
export function classifyDetailTaskKind(
  task: Pick<
    ApplicationTask,
    "task_id" | "category" | "source_provider_id" | "provider" | "dataset" | "task_type" | "auxiliary_kind"
  >,
): DetailTaskKind {
  if (
    isGacosWebformTask(task) ||
    task.task_type === "GACOS request"
  ) {
    return "gacos";
  }
  if (
    task.auxiliary_kind === "AUX_POEORB" ||
    task.source_provider_id === "orbit.sentinel-1.poeorb.v1" ||
    task.source_provider_id === "sentinel1.orbit" ||
    task.source_provider_id === "esa.sentinel1_orbit" ||
    task.dataset?.toUpperCase().includes("POEORB") ||
    task.dataset?.toUpperCase().includes("RESORB") ||
    task.task_id.startsWith("orbit-") ||
    task.task_id.endsWith("-orbit")
  ) {
    return "orbit";
  }
  if (
    task.category === "dem_convert" ||
    task.source_provider_id === "compat.dem" ||
    task.source_provider_id?.startsWith("dem.") ||
    isCanonicalDemDatasetId(task.dataset) ||
    task.dataset?.toUpperCase().includes("DEM")
  ) {
    return "dem";
  }
  return "imagery";
}

/**
 * Only imagery tasks backed by a supported catalog source batch should expose
 * the secondary source-batch append/successor panel.
 */
export function hasSupportedCatalogSourceBatch(
  task: Pick<
    ApplicationTask,
    "task_id" | "category" | "source_provider_id" | "provider" | "dataset" | "task_type" | "auxiliary_kind"
  >,
): boolean {
  if (classifyDetailTaskKind(task) !== "imagery") return false;
  if (task.category !== "scene_download") return false;
  const datasetUpper = task.dataset?.trim().toUpperCase() ?? "";
  const normalizedTaskType = task.task_type?.trim().toLowerCase() ?? null;
  const isSupportedS1Type =
    normalizedTaskType === null ||
    normalizedTaskType === "sentinel1_slc" ||
    normalizedTaskType === "sentinel1_grd" ||
    normalizedTaskType === "sentinel1_raw" ||
    normalizedTaskType === "sentinel1_ocn";
  return (
    isSupportedS1Type &&
    task.source_provider_id === "asf.catalog" &&
    (datasetUpper === "SENTINEL-1" || datasetUpper === "SLC-BURST")
  );
}

function safeHttpUrl(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "https:" || parsed.protocol === "http:") {
      return parsed.toString();
    }
  } catch {
    return null;
  }
  return null;
}

/**
 * Return a genuine quicklook/thumbnail URL from a SnapshotItem only when one
 * actually exists, preventing dead preview buttons on items without quicklooks.
 */
export function extractSnapshotItemQuicklookUrl(
  item: {
    metadata?: Record<string, unknown> | null;
    payload?: Record<string, unknown> | null;
    asset_access?: Record<string, unknown> | FrozenAssetAccessLike | null;
  } | null | undefined,
): string | null {
  if (!item) return null;
  const sources = [item.metadata, item.payload];
  for (const source of sources) {
    if (!source || typeof source !== "object") continue;
    for (const key of ["quicklook_url", "browse_url", "thumbnail_url", "preview_url"] as const) {
      const candidate = safeHttpUrl((source as Record<string, unknown>)[key]);
      if (candidate) return candidate;
    }
    const assets = (source as Record<string, unknown>).assets;
    if (Array.isArray(assets)) {
      for (const asset of assets) {
        if (!asset || typeof asset !== "object") continue;
        const assetRecord = asset as Record<string, unknown>;
        const role = String(assetRecord.role ?? "").toLowerCase();
        if (role === "thumbnail" || role === "preview" || role === "browse" || role === "quicklook") {
          const direct = safeHttpUrl(assetRecord.url) ?? safeHttpUrl(assetRecord.href);
          if (direct) return direct;
          if (Array.isArray(assetRecord.routes)) {
            for (const route of assetRecord.routes) {
              if (!route || typeof route !== "object") continue;
              const locator = safeHttpUrl((route as Record<string, unknown>).locator);
              if (locator) return locator;
            }
          }
        }
      }
    }
  }
  const access = item.asset_access as Record<string, unknown> | null | undefined;
  if (access && typeof access === "object") {
    const role = String(access.role ?? "").toLowerCase();
    if (role === "thumbnail" || role === "preview" || role === "browse") {
      const ref = access.reference as Record<string, unknown> | undefined;
      const candidate = safeHttpUrl(ref?.url) ?? safeHttpUrl(ref?.href);
      if (candidate) return candidate;
    }
  }
  return null;
}

type FrozenAssetAccessLike = {
  role?: string;
  reference?: Record<string, unknown>;
};

/**
 * Determine whether a frozen SnapshotItem supports previewing, covering direct
 * quicklook URLs, NISAR asset routes[].locator, and lazy desktop preview plans
 * (CDSE Sentinel-2 / Landsat C2 L2).
 */
export function hasPreviewableQuicklook(
  item: {
    provider_id?: string | null;
    metadata?: Record<string, unknown> | null;
    payload?: Record<string, unknown> | null;
    asset_access?: Record<string, unknown> | FrozenAssetAccessLike | null;
  } | null | undefined,
): boolean {
  if (!item) return false;
  if (extractSnapshotItemQuicklookUrl(item) !== null) return true;
  const meta = (item.metadata ?? {}) as Record<string, unknown>;
  const props = (meta.properties ?? {}) as Record<string, unknown>;
  if (props.browse_available === true || props.quicklook_available === true) {
    return true;
  }
  const providerId = (item.provider_id ?? "").trim().toLowerCase();
  const logicalDataset = String(meta.logical_dataset ?? "").trim().toLowerCase();
  if (
    providerId === SENTINEL2_L2A_PROVIDER_ID ||
    logicalDataset === SENTINEL2_L2A_LOGICAL_DATASET ||
    logicalDataset === SENTINEL2_L1C_LOGICAL_DATASET
  ) {
    return true;
  }
  return false;
}

export function formatTaskDuration(createdAt?: string | null, updatedAt?: string | null): string | null {
  if (!createdAt || !updatedAt) return null;
  const start = Date.parse(createdAt);
  const end = Date.parse(updatedAt);
  if (!Number.isFinite(start) || !Number.isFinite(end) || end < start) return null;
  const totalSec = Math.floor((end - start) / 1000);
  if (totalSec < 60) return `${totalSec}s`;
  const hours = Math.floor(totalSec / 3600);
  const minutes = Math.floor((totalSec % 3600) / 60);
  const seconds = totalSec % 60;
  if (hours > 0) return `${hours}h ${minutes}m ${seconds}s`;
  return `${minutes}m ${seconds}s`;
}

export function formatTaskBbox(bbox?: [number, number, number, number] | null): string | null {
  if (!Array.isArray(bbox) || bbox.length !== 4) return null;
  if (!bbox.every((n) => typeof n === "number" && Number.isFinite(n))) return null;
  const [west, south, east, north] = bbox;
  return `${west.toFixed(4)}° ~ ${east.toFixed(4)}°, ${south.toFixed(4)}° ~ ${north.toFixed(4)}°`;
}

export function extractPathBasename(pathOrName?: string | null): string | null {
  if (!pathOrName) return null;
  const trimmed = pathOrName.trim();
  if (!trimmed) return null;
  const parts = trimmed.split(/[\\/]/);
  return parts[parts.length - 1]?.trim() || trimmed;
}

const DELIVERED_ITEM_STATUSES = new Set(["completed", "succeeded", "skipped"]);

function normalizePathForCompare(raw: string): string {
  let norm = raw.trim().replace(/\\/g, "/");
  if (norm.length > 1 && !/^[A-Za-z]:\/?$/.test(norm)) {
    norm = norm.replace(/\/+$/, "");
  }
  if (/^[A-Za-z]:/.test(norm)) {
    norm = norm[0].toLowerCase() + norm.slice(1);
  }
  return norm;
}

/**
 * Return `entry.destination` only when it refers to a genuinely delivered
 * concrete file path rather than the task's parent save directory or an
 * undelivered/partial path.
 */
export function resolveDeliveredFilePath(
  entry: { destination?: string | null; status?: string | null } | null | undefined,
  taskDestinationRoot?: string | null,
): string | null {
  if (!entry || typeof entry.destination !== "string") return null;
  const trimmed = entry.destination.trim();
  if (!trimmed) return null;
  if (/[\\/]$/.test(trimmed) || /^[A-Za-z]:$/.test(trimmed)) return null;

  const status = typeof entry.status === "string" ? entry.status.trim().toLowerCase() : "";
  if (status && !DELIVERED_ITEM_STATUSES.has(status)) {
    return null;
  }

  if (typeof taskDestinationRoot === "string" && taskDestinationRoot.trim().length > 0) {
    if (normalizePathForCompare(trimmed) === normalizePathForCompare(taskDestinationRoot)) {
      return null;
    }
  }

  const base = extractPathBasename(trimmed);
  if (!base || base === "." || base === "..") return null;
  if (base.toLowerCase().endsWith(".part")) return null;

  if (!status && !/\.[A-Za-z0-9]{1,12}$/.test(base)) {
    return null;
  }

  return trimmed;
}

/**
 * Format NASA/CMR/STAC ISO-8601 acquisition timestamps cleanly without
 * trailing `.000000` fractional-second noise or raw `T` separators.
 */
export function formatAcquisitionTimestamp(raw: string | null | undefined): string {
  if (typeof raw !== "string") return "";
  const trimmed = raw.trim();
  if (!trimmed) return "";
  const isoMatch = /^(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2}:\d{2})(?:\.(\d+))?(Z|[+-]\d{2}:\d{2})?$/i.exec(
    trimmed,
  );
  if (!isoMatch) return trimmed;
  const [, datePart, timePart, fracRaw, tzRaw] = isoMatch;
  const trimmedFrac = fracRaw ? fracRaw.replace(/0+$/, "") : "";
  const fracSuffix = trimmedFrac ? `.${trimmedFrac}` : "";
  const tzSuffix = !tzRaw
    ? ""
    : tzRaw.toUpperCase() === "Z" || tzRaw === "+00:00" || tzRaw === "-00:00"
      ? " UTC"
      : ` ${tzRaw}`;
  return `${datePart} ${timePart}${fracSuffix}${tzSuffix}`;
}

export interface ManifestCsvItemLike {
  status: string;
  bytes_completed: number;
  total_bytes: number | null;
  destination: string | null;
  started_at?: string | null;
  finished_at?: string | null;
  failure?: { reason_zh?: string | null } | null;
  item: {
    item_id: string;
    display_name: string;
    acquisition_datetime?: string | null;
    metadata?: Record<string, unknown> | null;
  };
}

const CSV_FORMULA_DIRECT_TRIGGER = /^[\t\r=+\-@]/;
const CSV_FORMULA_LEADING_SPACE_TRIGGER = /^[\s\u0000-\u001f]+[=+\-@]/;

/**
 * RFC 4180 CSV cell serializer with spreadsheet formula injection neutralization.
 * Prefixes `'` whenever a cell starts with `=`, `+`, `-`, `@`, `\t`, `\r` (or
 * leading whitespace/control characters followed by a formula operator).
 */
export function escapeCsvCell(value: string): string {
  const neutralized =
    CSV_FORMULA_DIRECT_TRIGGER.test(value) || CSV_FORMULA_LEADING_SPACE_TRIGGER.test(value)
      ? `'${value}`
      : value;
  return `"${neutralized.replace(/"/g, '""')}"`;
}

export function collectDeliveredFilePaths(
  items: ReadonlyArray<{ destination?: string | null; status?: string | null }>,
  taskDestinationRoot?: string | null,
): string[] {
  const seen = new Set<string>();
  const paths: string[] = [];
  for (const entry of items) {
    const resolved = resolveDeliveredFilePath(entry, taskDestinationRoot);
    if (resolved && !seen.has(resolved)) {
      seen.add(resolved);
      paths.push(resolved);
    }
  }
  return paths;
}

export function buildTaskManifestCsvFileName(taskId: string): string {
  const stem = taskId.replace(/[^A-Za-z0-9_-]/gu, "_") || "task";
  return `${stem}-manifest.csv`;
}

export function resolveDetailItemDisplayLabel(
  entry: {
    destination?: string | null;
    item: {
      item_id: string;
      display_name?: string | null;
      metadata?: Record<string, unknown> | null;
    };
  },
  deliveredFilePath: string | null,
): { readableSceneName: string; fileLabel: string; assetBasename: string | null } {
  const effectivePath = deliveredFilePath ?? entry.destination ?? null;
  const readableSceneName = formatReadableSceneId(
    entry.item.display_name,
    entry.item.metadata,
    entry.item.item_id,
    effectivePath,
  );
  const pathBasename = extractPathBasename(deliveredFilePath);
  if (isBurstPageEntry(entry.item.display_name, entry.item.metadata, effectivePath)) {
    const assetBasename =
      (typeof entry.item.metadata?.asset_basename === "string" && entry.item.metadata.asset_basename.trim()) ||
      pathBasename ||
      extractPathBasename(effectivePath) ||
      null;
    return {
      readableSceneName,
      fileLabel: readableSceneName,
      assetBasename,
    };
  }
  return {
    readableSceneName,
    fileLabel: pathBasename ?? readableSceneName,
    assetBasename: null,
  };
}

export function buildTaskManifestCsvContent(
  items: readonly ManifestCsvItemLike[],
  taskDestinationRoot?: string | null,
): string {
  const header = [
    "filename",
    "scene_id",
    "status",
    "bytes_completed",
    "total_bytes",
    "acquisition_time",
    "started_at",
    "finished_at",
    "file_path",
    "error_message",
  ].join(",");
  const rows = items.map((entry) => {
    const deliveredPath = resolveDeliveredFilePath(entry, taskDestinationRoot);
    const readableSceneName = formatReadableSceneId(
      entry.item.display_name,
      entry.item.metadata,
      entry.item.item_id,
      deliveredPath,
    );
    const filename = extractPathBasename(deliveredPath) ?? readableSceneName;
    const startedAt = formatTaskTimestamp(entry.started_at) ?? "";
    const finishedAt = formatTaskTimestamp(entry.finished_at) ?? "";
    return [
      escapeCsvCell(filename),
      escapeCsvCell(entry.item.item_id),
      escapeCsvCell(entry.status),
      String(entry.bytes_completed ?? 0),
      entry.total_bytes != null ? String(entry.total_bytes) : "",
      escapeCsvCell(formatAcquisitionTimestamp(entry.item.acquisition_datetime)),
      escapeCsvCell(startedAt),
      escapeCsvCell(finishedAt),
      escapeCsvCell(deliveredPath ?? ""),
      escapeCsvCell(entry.failure?.reason_zh ?? ""),
    ].join(",");
  });
  return [header, ...rows].join("\n");
}

function isNonEmptyKnownProvider(
  label: string,
  unknownChannelLabel: string,
): boolean {
  const trimmed = label.trim();
  return Boolean(trimmed) && trimmed !== unknownChannelLabel && trimmed.toLowerCase() !== "compat.dem";
}

/**
 * Resolve the human-readable provider/source label for TaskDetailView.
 * Never surfaces routing aliases (`compat.dem`) or `"未知渠道"` for DEM tasks.
 */
export function resolveTaskDetailProviderLabel(
  task: Pick<
    ApplicationTask,
    "provider" | "source_provider_id" | "data_channel" | "dataset" | "category" | "name"
  >,
  detailKind: DetailTaskKind,
  unknownLabel: string,
  unknownChannelLabel: string,
): string {
  if (typeof task.data_channel === "string" && task.data_channel.trim().length > 0) {
    const channelLabel = taskDataChannelLabel(task.data_channel);
    if (isNonEmptyKnownProvider(channelLabel, unknownChannelLabel)) {
      return channelLabel;
    }
  }

  if (taskDataTypeKey(task) === "SWOT") {
    return "NASA PO.DAAC";
  }

  const providerLabel = normalizeTaskProviderLabel(task.provider, task);
  if (isNonEmptyKnownProvider(providerLabel, unknownChannelLabel)) {
    return providerLabel;
  }

  const sourceProviderLabel = normalizeTaskProviderLabel(task.source_provider_id);
  if (isNonEmptyKnownProvider(sourceProviderLabel, unknownChannelLabel)) {
    return sourceProviderLabel;
  }

  if (detailKind === "dem") {
    const dataset = task.dataset?.trim();
    if (dataset) {
      const normalizedDataset = normalizeTaskDisplayName({ dataset, category: task.category });
      if (normalizedDataset && normalizedDataset !== "DEM 高程" && normalizedDataset !== "未命名任务") {
        return normalizedDataset;
      }
      return dataset;
    }
    const nameLabel = normalizeTaskDisplayName({ name: task.name, dataset: task.dataset, category: task.category });
    if (nameLabel && nameLabel !== "DEM 高程" && nameLabel !== "未命名任务") {
      return nameLabel;
    }
    return unknownLabel;
  }

  if (
    task.source_provider_id &&
    !task.source_provider_id.trim().toLowerCase().startsWith("open_geodata.") &&
    task.source_provider_id.trim().toLowerCase() !== "open_geodata.xyz_tiles"
  ) {
    return task.source_provider_id;
  }
  return unknownLabel;
}

export interface TaskDetailPageEntryLike {
  bytes_completed?: number | null;
  destination?: string | null;
  item: {
    metadata?: Record<string, unknown> | null;
    dem_deliverables?: DemDeliverableEntry[] | null;
  };
}

function hasPersistedDemDeliverables(entry: TaskDetailPageEntryLike): boolean {
  if (Array.isArray(entry.item.dem_deliverables) && entry.item.dem_deliverables.length > 0) {
    return true;
  }
  const metaRaw = entry.item.metadata?.dem_deliverables;
  return Array.isArray(metaRaw) && metaRaw.length > 0;
}

/**
 * Compute total delivered bytes for TaskDetailView.
 * For DEM tasks with persisted `dem_deliverables`, sums all delivered file sizes
 * rather than reporting only the raw GeoTIFF byte count.
 */
export function computeTaskDetailDeliveredBytes(
  task: Pick<ApplicationTask, "bytes_reported" | "done_bytes">,
  detailKind: DetailTaskKind,
  pageItems: TaskDetailPageEntryLike[],
): number | null {
  if (detailKind === "dem" && pageItems.length > 0) {
    let demSum = 0;
    let foundPersisted = false;
    const seenPaths = new Set<string>();
    for (const entry of pageItems) {
      if (!hasPersistedDemDeliverables(entry)) continue;
      foundPersisted = true;
      const deliverables = extractDemDeliverables({
        metadata: entry.item.metadata,
        dem_deliverables: entry.item.dem_deliverables,
        destination: entry.destination,
        bytes_completed: entry.bytes_completed,
      });
      for (const d of deliverables) {
        const normPath = d.path.trim().replace(/\\/g, "/");
        if (normPath) {
          if (seenPaths.has(normPath)) continue;
          seenPaths.add(normPath);
        }
        if (typeof d.size_bytes === "number" && Number.isFinite(d.size_bytes) && d.size_bytes > 0) {
          demSum += d.size_bytes;
        }
      }
    }
    if (foundPersisted && demSum > 0) {
      return demSum;
    }
  }

  if (task.bytes_reported !== false && task.done_bytes > 0) {
    return task.done_bytes;
  }
  if (pageItems.length > 0) {
    const sum = pageItems.reduce((acc, entry) => acc + (entry.bytes_completed ?? 0), 0);
    if (sum > 0) return sum;
  }
  return task.bytes_reported === false ? null : task.done_bytes;
}

/**
 * Returns true when a DEM task has neither WGS84 ellipsoid conversion nor
 * SARscape export enabled (raw GeoTIFF download only).
 */
export function isDemRawDownloadOnly(
  task: Pick<ApplicationTask, "frozen_search_params">,
  pageItems: TaskDetailPageEntryLike[],
): boolean {
  const frozen = (task.frozen_search_params ?? null) as Record<string, unknown> | null;
  if (frozen) {
    if (frozen.auto_convert_ellipsoid === false && frozen.export_sarscape === false) {
      return true;
    }
    if (frozen.dem_convert_to_wgs84_ellipsoid === false && frozen.dem_export_sarscape === false) {
      return true;
    }
    if (frozen.convert_to_wgs84_ellipsoid === false && frozen.export_sarscape === false) {
      return true;
    }
    const snap = frozen.frozen_dem_snapshot as Record<string, unknown> | null | undefined;
    if (snap && snap.convertToWgs84Ellipsoid === false && snap.exportSarscape === false) {
      return true;
    }
  }

  let sawPersistedDeliverables = false;
  let allRawOnly = true;
  for (const entry of pageItems) {
    const meta = entry.item.metadata ?? null;
    if (meta && meta.convert_to_wgs84_ellipsoid === false && meta.export_sarscape === false) {
      return true;
    }
    if (hasPersistedDemDeliverables(entry)) {
      sawPersistedDeliverables = true;
      const deliverables = extractDemDeliverables({
        metadata: entry.item.metadata,
        dem_deliverables: entry.item.dem_deliverables,
        destination: entry.destination,
        bytes_completed: entry.bytes_completed,
      });
      if (deliverables.length === 0 || deliverables.some((d) => d.role !== "raw_dem")) {
        allRawOnly = false;
      }
    }
  }

  return sawPersistedDeliverables && allRawOnly;
}
