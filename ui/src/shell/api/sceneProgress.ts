import type { StoreTaskPageItem } from "../../lib/generated/v3-contracts.ts";
import type { DemDeliverable, TaskLifecycleStatus, TaskSceneItem } from "./types.ts";

type SceneProgressPageItem = Pick<
  StoreTaskPageItem,
  "status" | "bytes_completed" | "total_bytes" | "source_total_bytes" | "orbit_recheck" | "failure" | "destination"
> & {
  item: Pick<StoreTaskPageItem["item"], "item_id" | "display_name"> & {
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

export function formatReadableSceneId(
  rawId: string | null | undefined,
  metadata?: Record<string, unknown> | null,
  itemId?: string | null,
): string {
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

export function taskPageToSceneItems(
  page: { items: SceneProgressPageItem[] },
): TaskSceneItem[] {
  return page.items.map((entry) => {
    const demDeliverables = extractDemDeliverablesFromMetadata(entry.item.metadata);
    const isNisarSubset = entry.item.metadata?.delivery_kind === "remote_derived_subset_v2";
    const status = sceneItemLifecycleStatus(entry.status);
    const doneBytes = entry.bytes_completed ?? 0;
    const totalBytes =
      isNisarSubset &&
      status === "completed" &&
      typeof entry.bytes_completed === "number" &&
      entry.bytes_completed > 0
        ? entry.bytes_completed
        : (entry.total_bytes ?? (isNisarSubset ? null : (entry.source_total_bytes ?? null)));
    return {
      scene_id: formatReadableSceneId(entry.item.display_name, entry.item.metadata, entry.item.item_id),
      status,
      done_bytes: doneBytes,
      total_bytes: totalBytes,
      ...(entry.orbit_recheck || entry.failure || entry.destination || demDeliverables.length > 0
        ? { item_id: entry.item.item_id }
        : {}),
      ...(entry.orbit_recheck ? { orbit_recheck: entry.orbit_recheck } : {}),
      ...(entry.failure ? { failure: entry.failure } : {}),
      ...(entry.destination ? { destination: entry.destination } : {}),
      ...(demDeliverables.length > 0 ? { dem_deliverables: demDeliverables } : {}),
    };
  });
}
