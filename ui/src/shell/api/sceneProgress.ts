import type { StoreTaskPageItem } from "../../lib/generated/v3-contracts.ts";
import type { DemDeliverable, TaskLifecycleStatus, TaskSceneItem } from "./types.ts";

type SceneProgressPageItem = Pick<
  StoreTaskPageItem,
  "status" | "bytes_completed" | "total_bytes" | "source_total_bytes" | "orbit_recheck" | "failure" | "destination"
> & {
  item: Pick<StoreTaskPageItem["item"], "item_id" | "display_name"> & {
    provider_id?: string;
    metadata?: Record<string, unknown> | null;
  };
};

export function extractDemDeliverablesFromMetadata(
  metadata: Record<string, unknown> | null | undefined,
): DemDeliverable[] {
  if (!metadata || typeof metadata !== "object") return [];
  const raw = metadata.dem_deliverables;
  if (!Array.isArray(raw)) return [];
  const result: DemDeliverable[] = [];
  for (const entry of raw) {
    if (!entry || typeof entry !== "object") continue;
    const record = entry as Record<string, unknown>;
    if (typeof record.role !== "string" || typeof record.path !== "string") continue;
    result.push({
      role: record.role,
      path: record.path,
      size_bytes: typeof record.size_bytes === "number" && Number.isFinite(record.size_bytes) ? record.size_bytes : 0,
    });
  }
  return result;
}

export function sceneItemLifecycleStatus(status: string): TaskLifecycleStatus {
  switch (status) {
    case "active":
      return "running";
    case "paused":
      return "paused";
    case "completed":
    case "skipped":
      return "completed";
    case "failed":
      return "failed";
    case "cancelled":
      return "cancelled";
    case "interrupted":
      return "interrupted";
    case "queued":
    default:
      return "queued";
  }
}

const NUMERIC_SCENE_IDENTIFIER_RE = /^\d+_\d+_\d+$/;
const BARE_BURST_ASSET_FILENAME_RE = /^[a-z0-9_-]{1,16}\.(?:tiff?|xml)$/i;
const BURST_FOLDER_SEGMENT_RE = /^(S1[ABC]_[A-Z0-9_]+-BURST|[A-Z0-9_]+-BURST)$/i;

export function isBareBurstAssetFilename(value: string | null | undefined): boolean {
  const trimmed = (value ?? "").trim();
  return Boolean(trimmed && BARE_BURST_ASSET_FILENAME_RE.test(trimmed));
}

function burstFolderFromDestination(destination: string | null | undefined): string {
  const raw = (destination ?? "").trim();
  if (!raw) return "";
  const parts = raw.split(/[\\/]+/).filter(Boolean);
  for (let i = parts.length - 2; i >= 0; i -= 1) {
    const seg = parts[i]!.trim();
    if (BURST_FOLDER_SEGMENT_RE.test(seg) || seg.toUpperCase().endsWith("-BURST")) {
      return seg;
    }
  }
  return "";
}

function stringMetaField(
  metadata: Record<string, unknown> | null | undefined,
  key: string,
): string {
  const raw = metadata?.[key];
  return typeof raw === "string" ? raw.trim() : "";
}

export function isBurstPageEntry(
  rawId: string | null | undefined,
  metadata?: Record<string, unknown> | null,
  destination?: string | null,
): boolean {
  const ds = stringMetaField(metadata, "dataset").toUpperCase();
  const family = stringMetaField(metadata, "product_family").toUpperCase();
  const sourceItemId = stringMetaField(metadata, "source_item_id").toUpperCase();
  if (
    ds === "SLC-BURST" ||
    family === "BURST" ||
    sourceItemId.startsWith("ASF::SLC-BURST::") ||
    Boolean(stringMetaField(metadata, "burst_asset_policy"))
  ) {
    return true;
  }
  const destFolder = burstFolderFromDestination(destination);
  if (destFolder && isBareBurstAssetFilename(rawId)) {
    return true;
  }
  return false;
}

/**
 * Derive the canonical Sentinel-1 Burst scene identifier (never bare `3.tiff` / `3.xml`).
 * Supports both new tasks with full frozen metadata and legacy Store history rows
 * where only `destination` parent `*-BURST` folder or `source_item_id` survives.
 */
export function resolveCanonicalBurstSceneId(
  rawId: string | null | undefined,
  metadata?: Record<string, unknown> | null,
  itemId?: string | null,
  destination?: string | null,
): string {
  const productId = stringMetaField(metadata, "product_id");
  if (productId && !isBareBurstAssetFilename(productId)) {
    return productId;
  }
  const sceneId = stringMetaField(metadata, "scene_id");
  if (sceneId && !isBareBurstAssetFilename(sceneId)) {
    return sceneId;
  }
  const sourceItemId = stringMetaField(metadata, "source_item_id");
  if (sourceItemId.toUpperCase().startsWith("ASF::SLC-BURST::")) {
    const tail = sourceItemId.slice("ASF::SLC-BURST::".length).trim();
    if (tail && !isBareBurstAssetFilename(tail)) {
      return tail;
    }
  }
  const folderFromDest = burstFolderFromDestination(destination);
  if (folderFromDest) {
    return folderFromDest;
  }
  const providerProductId = stringMetaField(metadata, "provider_product_id");
  if (providerProductId && !isBareBurstAssetFilename(providerProductId)) {
    return providerProductId;
  }
  const trimmed = (rawId ?? "").trim();
  if (trimmed && !isBareBurstAssetFilename(trimmed) && !NUMERIC_SCENE_IDENTIFIER_RE.test(trimmed)) {
    return trimmed;
  }
  return (itemId ?? trimmed).trim();
}

export function formatReadableSceneId(
  rawId: string | null | undefined,
  metadata?: Record<string, unknown> | null,
  itemId?: string | null,
  destination?: string | null,
): string {
  // Legacy orbit summaries may contain the parent TIFF/XML asset key.
  if (rawId?.includes("::ASSET::")) rawId = rawId.split("::ASSET::")[0];
  if (isBurstPageEntry(rawId, metadata, destination)) {
    const canonical = resolveCanonicalBurstSceneId(rawId, metadata, itemId, destination);
    if (canonical) return canonical.split("::ASSET::")[0];
  }
  const productFromMeta =
    metadata && typeof metadata.provider_product_id === "string"
      ? metadata.provider_product_id.trim()
      : "";
  const normalizedItemTail = (() => {
    const candidate = (itemId ?? rawId ?? "").trim();
    const marker = "::ITEM::";
    const idx = candidate.lastIndexOf(marker);
    return idx >= 0 ? candidate.slice(idx + marker.length).trim() : "";
  })();
  const trimmed = (rawId ?? "").trim();
  if (trimmed && !NUMERIC_SCENE_IDENTIFIER_RE.test(trimmed) && !trimmed.includes("::ITEM::")) {
    return trimmed;
  }
  if (productFromMeta) return productFromMeta;
  if (normalizedItemTail) return normalizedItemTail;
  return trimmed || (itemId ?? "").trim();
}

function assetBasenameForBurstEntry(
  rawName: string | null | undefined,
  metadata?: Record<string, unknown> | null,
  destination?: string | null,
): string | null {
  const fromMeta = stringMetaField(metadata, "asset_basename");
  if (fromMeta) return fromMeta;
  const fromName = (rawName ?? "").trim();
  if (isBareBurstAssetFilename(fromName)) return fromName;
  const dest = (destination ?? "").trim();
  if (dest) {
    const base = dest.split(/[\\/]+/).pop()?.trim() ?? "";
    if (isBareBurstAssetFilename(base)) return base;
  }
  return null;
}

export function taskPageToSceneItems(
  page: { items: SceneProgressPageItem[] },
): TaskSceneItem[] {
  return page.items.map((entry) => {
    const demDeliverables = extractDemDeliverablesFromMetadata(entry.item.metadata);
    const isNisarSubset = entry.item.metadata?.delivery_kind === "remote_derived_subset_v2";
    const isOrbit = Boolean(entry.orbit_recheck) || entry.item.provider_id === "sentinel1.orbit" ||
      entry.destination?.toUpperCase().endsWith(".EOF");
    const isBurst = !isOrbit && isBurstPageEntry(
      entry.item.display_name,
      entry.item.metadata,
      entry.destination,
    );
    const status = sceneItemLifecycleStatus(entry.status);
    const doneBytes = entry.bytes_completed ?? 0;
    const totalBytes =
      isNisarSubset &&
      status === "completed" &&
      typeof entry.bytes_completed === "number" &&
      entry.bytes_completed > 0
        ? entry.bytes_completed
        : (entry.total_bytes ?? (isNisarSubset ? null : (entry.source_total_bytes ?? null)));
    const readableId = formatReadableSceneId(
      entry.item.display_name,
      entry.item.metadata,
      entry.item.item_id,
      entry.destination,
    );
    const burstBasename = isBurst
      ? assetBasenameForBurstEntry(entry.item.display_name, entry.item.metadata, entry.destination)
      : null;
    return {
      scene_id: readableId,
      status,
      done_bytes: doneBytes,
      total_bytes: totalBytes,
      ...(isBurst || isOrbit || entry.failure || entry.destination || demDeliverables.length > 0
        ? { item_id: entry.item.item_id }
        : {}),
      ...(entry.orbit_recheck ? { orbit_recheck: entry.orbit_recheck } : {}),
      ...(entry.failure ? { failure: entry.failure } : {}),
      ...(entry.destination ? { destination: entry.destination } : {}),
      ...(demDeliverables.length > 0 ? { dem_deliverables: demDeliverables } : {}),
      ...(isBurst
        ? {
            is_burst_asset: true,
            burst_group_key: readableId,
            ...(burstBasename ? { asset_basenames: [burstBasename] } : {}),
          }
        : {}),
    };
  });
}
