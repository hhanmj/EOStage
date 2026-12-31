/**
 * Test-only adapter translating legacy test fixtures directly into
 * `unifiedMapLayerStore` operations using the canonical migration engine.
 * Never imported by production code.
 */

import {
  migrateLegacyLayerRecord,
  stripLegacyGeePrefix,
  type LegacyLayerRecordLike,
} from "../lib/mapLayers/migration.ts";
import { unifiedMapLayerStore } from "../lib/mapLayers/unifiedMapLayerStore.ts";
import type {
  BboxTuple,
  LayerGroupId,
  MapWorkspaceId,
  UnifiedMapLayer,
  UnifiedWorkspaceSnapshot,
} from "../lib/mapLayers/unifiedTypes.ts";

export type LegacyGroupArg = LayerGroupId | "overlay" | "vector";

function mapLegacyGroup(group: LegacyGroupArg): LayerGroupId {
  if (group === "overlay") return "rasters";
  if (group === "vector") return "vectors_top";
  return group;
}

export function resetUnifiedTestStore(): void {
  unifiedMapLayerStore.resetForTest();
}

export function upsertTestLayerFromLegacy(
  workspaceId: MapWorkspaceId,
  raw: Record<string, unknown>,
  options?: { autoZoom?: boolean; placeOnTop?: boolean },
): UnifiedMapLayer | null {
  const migrated = migrateLegacyLayerRecord(
    workspaceId,
    raw as unknown as LegacyLayerRecordLike,
  );
  if (!migrated) return null;
  return unifiedMapLayerStore.upsertLayer(workspaceId, migrated, {
    autoZoom: options?.autoZoom ?? false,
    placeOnTop: options?.placeOnTop ?? true,
  });
}

export function syncTestDerivedLayers(
  workspaceId: MapWorkspaceId,
  inputs: readonly Record<string, unknown>[],
): void {
  for (const input of inputs) {
    upsertTestLayerFromLegacy(workspaceId, input, {
      autoZoom: false,
      placeOnTop: false,
    });
  }
}

export function setTestGroupVisible(
  workspaceId: MapWorkspaceId,
  group: LegacyGroupArg,
  visible: boolean,
): void {
  unifiedMapLayerStore.setGroupVisibility(workspaceId, mapLegacyGroup(group), visible);
}

export function setTestLayerOpacity(
  workspaceId: MapWorkspaceId,
  layerId: string,
  opacity: number,
): void {
  unifiedMapLayerStore.setLayerOpacity(workspaceId, stripLegacyGeePrefix(layerId), opacity);
}

export function setTestLayerVisibility(
  workspaceId: MapWorkspaceId,
  layerId: string,
  visible: boolean,
): void {
  unifiedMapLayerStore.setLayerVisibility(workspaceId, stripLegacyGeePrefix(layerId), visible);
}

export function setTestSwipeState(
  patch: {
    enabled?: boolean;
    active?: boolean;
    leftLayerId?: string | null;
    rightLayerId?: string | null;
    positionPct?: number;
    splitRatio?: number;
  },
  workspaceId: MapWorkspaceId = "manual",
): void {
  const active = patch.active ?? patch.enabled;
  const splitRatio =
    patch.splitRatio ??
    (patch.positionPct !== undefined ? patch.positionPct / 100 : undefined);
  unifiedMapLayerStore.setSwipeState(workspaceId, {
    ...(active !== undefined ? { active } : {}),
    ...(patch.leftLayerId !== undefined
      ? { leftLayerId: patch.leftLayerId ? stripLegacyGeePrefix(patch.leftLayerId) : null }
      : {}),
    ...(patch.rightLayerId !== undefined
      ? { rightLayerId: patch.rightLayerId ? stripLegacyGeePrefix(patch.rightLayerId) : null }
      : {}),
    ...(splitRatio !== undefined ? { splitRatio } : {}),
  });
}

export function requestTestZoomToLayer(
  workspaceId: MapWorkspaceId,
  layerId: string,
): boolean {
  return unifiedMapLayerStore.requestZoomToLayer(workspaceId, stripLegacyGeePrefix(layerId));
}

export function requestTestZoomToBbox(
  workspaceId: MapWorkspaceId,
  bbox: BboxTuple | { west: number; south: number; east: number; north: number },
): boolean {
  const tuple: BboxTuple = Array.isArray(bbox)
    ? bbox
    : [bbox.west, bbox.south, bbox.east, bbox.north];
  return unifiedMapLayerStore.requestZoomToBbox(workspaceId, tuple);
}

export function getTestWorkspace(workspaceId: MapWorkspaceId = "manual"): UnifiedWorkspaceSnapshot {
  return unifiedMapLayerStore.getWorkspaceSnapshot(workspaceId);
}

export function getUnifiedTestSnapshot() {
  return unifiedMapLayerStore.getSnapshot();
}

export function setUnifiedTestGroupVisibility(
  workspaceId: MapWorkspaceId,
  group: LegacyGroupArg,
  visible: boolean,
): void {
  setTestGroupVisible(workspaceId, group, visible);
}

export function registerExternalUnifiedTestLayer(
  workspaceId: MapWorkspaceId,
  raw: Record<string, unknown>,
): UnifiedMapLayer | null {
  return upsertTestLayerFromLegacy(workspaceId, {
    origin: "open_science",
    ...raw,
  });
}

export function moveTestLayerByDelta(
  workspaceId: MapWorkspaceId,
  layerId: string,
  delta: -1 | 1,
): boolean {
  return unifiedMapLayerStore.moveLayerByDelta(workspaceId, stripLegacyGeePrefix(layerId), delta);
}

export function reorderTestLayer(
  workspaceId: MapWorkspaceId,
  sourceId: string,
  targetId: string,
): boolean {
  const ws = unifiedMapLayerStore.getWorkspaceSnapshot(workspaceId);
  const targetIdx = ws.orderedLayerIds.indexOf(stripLegacyGeePrefix(targetId));
  if (targetIdx < 0) return false;
  return unifiedMapLayerStore.reorderLayer(workspaceId, stripLegacyGeePrefix(sourceId), targetIdx);
}
