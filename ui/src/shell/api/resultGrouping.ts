import type { SceneRow } from "../../lib/bridge.ts";
import {
  describeSceneStack,
  describeSceneTrack,
  extractSceneFrameTag,
  mapIdentityOf,
  stackKey,
  trackKey,
} from "./mapLinkLogic.ts";

export type ResultGroupingMode = "flat" | "frame" | "track";

export interface SceneStackGroup {
  key: string;
  label: string;
  shortTag: string;
  confirmed: boolean;
  items: SceneRow[];
}

export interface GroupScenesOptions {
  sortByStackSize?: boolean;
}

export interface GroupMapVisibilityState {
  hiddenGroupKeys: ReadonlySet<string>;
  soloGroupKey: string | null;
}

export const EMPTY_GROUP_MAP_VISIBILITY: GroupMapVisibilityState = {
  hiddenGroupKeys: new Set<string>(),
  soloGroupKey: null,
};

/**
 * 计算单景影像所属同幅归组键（与 `groupScenesByStack` 完全一致）。
 * 无原生图幅标识时返回单景唯一键 `unconfirmed:<scene_id>`，绝不按展示标签错误聚合。
 */
export function sceneStackGroupKey(scene: SceneRow): string {
  const computed = stackKey(scene);
  if (computed) return computed;
  return `unconfirmed:${scene.scene_id}`;
}

/**
 * 计算单景影像所属同轨归组键（与 `groupScenesByTrack` 完全一致）。
 * 缺失轨道号时返回单景唯一键 `unconfirmed-track:<scene_id>`，绝不错误合并。
 */
export function sceneTrackGroupKey(scene: SceneRow): string {
  const computed = trackKey(scene);
  if (computed) return computed;
  return `unconfirmed-track:${scene.scene_id}`;
}

/**
 * 按当前分组模式（同幅 / 同轨）计算单景影像所属分组键。
 */
export function sceneGroupKeyForMode(
  scene: SceneRow,
  mode: Exclude<ResultGroupingMode, "flat">,
): string {
  return mode === "track" ? sceneTrackGroupKey(scene) : sceneStackGroupKey(scene);
}

/**
 * 按原生同轨同幅（Frame/Burst）、光学 MGRS 图幅或 Landsat WRS 条带将结果聚合成可折叠分组。
 * 无法确认原生同幅的影像各自独立展示，不合并为同幅组。
 */
export function groupScenesByStack(
  scenes: readonly SceneRow[],
  options: GroupScenesOptions = {}
): SceneStackGroup[] {
  const { sortByStackSize = false } = options;
  const groups = new Map<string, SceneStackGroup>();

  for (const scene of scenes) {
    const desc = describeSceneStack(scene);
    const computed = stackKey(scene);
    const confirmed = computed !== null;
    const key = computed ?? `unconfirmed:${scene.scene_id}`;
    const existing = groups.get(key);
    if (existing) {
      existing.items.push(scene);
    } else {
      groups.set(key, {
        key,
        label: desc.groupLabel,
        shortTag: desc.shortTag,
        confirmed,
        items: [scene],
      });
    }
  }

  const list = Array.from(groups.values());
  if (sortByStackSize) {
    list.sort((a, b) => b.items.length - a.items.length);
  }
  return list;
}

/**
 * 按相同轨道几何（Path/Track + Orbit Direction）聚合沿轨相邻图幅（Frames）。
 * 缺失轨道号的影像各自独立展示，不错误合并。
 */
export function groupScenesByTrack(
  scenes: readonly SceneRow[],
  options: GroupScenesOptions = {}
): SceneStackGroup[] {
  const { sortByStackSize = false } = options;
  const groups = new Map<
    string,
    {
      key: string;
      confirmed: boolean;
      representative: SceneRow;
      frameTags: string[];
      items: SceneRow[];
    }
  >();

  for (const scene of scenes) {
    const computed = trackKey(scene);
    const confirmed = computed !== null;
    const key = computed ?? `unconfirmed-track:${scene.scene_id}`;
    const frameTag = extractSceneFrameTag(scene);
    const existing = groups.get(key);
    if (existing) {
      existing.items.push(scene);
      if (frameTag) existing.frameTags.push(frameTag);
    } else {
      groups.set(key, {
        key,
        confirmed,
        representative: scene,
        frameTags: frameTag ? [frameTag] : [],
        items: [scene],
      });
    }
  }

  const list: SceneStackGroup[] = Array.from(groups.values()).map((entry) => {
    const desc = describeSceneTrack(entry.representative, entry.frameTags);
    return {
      key: entry.key,
      label: desc.groupLabel,
      shortTag: desc.shortTag,
      confirmed: entry.confirmed,
      items: entry.items,
    };
  });

  if (sortByStackSize) {
    list.sort((a, b) => b.items.length - a.items.length);
  }
  return list;
}

/**
 * 统一分组入口：`flat` 返回 null，`frame` 走同幅归组，`track` 走同轨归组。
 */
export function groupScenesByMode(
  scenes: readonly SceneRow[],
  mode: ResultGroupingMode,
  options: GroupScenesOptions = {}
): SceneStackGroup[] | null {
  if (mode === "flat") return null;
  if (mode === "track") return groupScenesByTrack(scenes, options);
  return groupScenesByStack(scenes, options);
}

/**
 * 判断某个分组在地图上当前是否被隐藏（由 Eye 单独隐藏或由另一组的 Solo 隔离导致）。
 */
export function isGroupHiddenOnMap(
  state: GroupMapVisibilityState,
  groupKey: string,
): boolean {
  if (state.soloGroupKey !== null) {
    return state.soloGroupKey !== groupKey;
  }
  return state.hiddenGroupKeys.has(groupKey);
}

/**
 * 统计当前活跃分组列表中有多少组在地图上被隐藏。
 */
export function countHiddenGroupsOnMap(
  state: GroupMapVisibilityState,
  allGroupKeys: readonly string[],
): number {
  let hidden = 0;
  for (const key of allGroupKeys) {
    if (isGroupHiddenOnMap(state, key)) hidden += 1;
  }
  return hidden;
}

/**
 * 切换指定分组的地图范围显示/隐藏状态（Eye 按钮）。
 * 若当前处于 Solo 隔离模式，点击任意分组的 Eye 会平滑退出 Solo 并仅反转该组的显隐。
 */
export function toggleGroupMapVisibility(
  state: GroupMapVisibilityState,
  groupKey: string,
  allGroupKeys: readonly string[],
): GroupMapVisibilityState {
  if (state.soloGroupKey !== null) {
    const nextHidden = new Set<string>(
      allGroupKeys.filter((k) => k !== state.soloGroupKey)
    );
    if (nextHidden.has(groupKey)) {
      nextHidden.delete(groupKey);
    } else {
      nextHidden.add(groupKey);
    }
    return {
      hiddenGroupKeys: nextHidden,
      soloGroupKey: null,
    };
  }

  const nextHidden = new Set<string>(state.hiddenGroupKeys);
  if (nextHidden.has(groupKey)) {
    nextHidden.delete(groupKey);
  } else {
    nextHidden.add(groupKey);
  }
  return {
    hiddenGroupKeys: nextHidden,
    soloGroupKey: null,
  };
}

/**
 * 切换指定分组的地图范围 Solo（仅显示此组）状态。
 * 再次点击同一分组的 Solo 恢复全部显示；点击另一分组则直接切换 Solo 目标。
 */
export function toggleGroupMapSolo(
  state: GroupMapVisibilityState,
  groupKey: string,
): GroupMapVisibilityState {
  if (state.soloGroupKey === groupKey) {
    return EMPTY_GROUP_MAP_VISIBILITY;
  }
  return {
    hiddenGroupKeys: new Set<string>(),
    soloGroupKey: groupKey,
  };
}

/**
 * 按当前分组模式与 Eye/Solo 显隐状态过滤要在 MapLibre 地图上展示范围的影像集合。
 * 仅过滤地图范围，绝不影响结果列表展示或用户勾选集合。
 */
export function filterVisibleScenesForMap(
  scenes: readonly SceneRow[],
  mode: ResultGroupingMode,
  state: GroupMapVisibilityState,
): SceneRow[] {
  if (mode === "flat") return [...scenes];
  if (state.soloGroupKey === null && state.hiddenGroupKeys.size === 0) {
    return [...scenes];
  }
  return scenes.filter((scene) => {
    const key = sceneGroupKeyForMode(scene, mode);
    return !isGroupHiddenOnMap(state, key);
  });
}

/**
 * 计算用于地图范围显隐与分堆过滤的稳定标识。
 * 完整行（或携带 `sar_product` 的行）直接委托 `mapIdentityOf`；
 * 缺少历史字符串字段的轻量行安全回退至 `product_key` 或 `scene_id`。
 */
export function resolveSceneMapIdentity(scene: SceneRow): string {
  if (
    scene.sar_product ||
    (typeof scene.product_type === "string" &&
      typeof scene.platform === "string" &&
      typeof scene.beam_mode === "string" &&
      typeof scene.polarization === "string" &&
      typeof scene.orbit_direction === "string")
  ) {
    return mapIdentityOf(scene);
  }
  return scene.product_key?.trim() || scene.scene_id;
}

/**
 * 从同幅/同轨堆叠列表中剔除已被地图组级显隐（Eye / Solo）隐藏的影像。
 * 当可见成员少于 2 景时返回空数组，避免地图上弹出单景分堆气泡。
 */
export function filterStackScenesByVisibleMap(
  stack: readonly SceneRow[],
  visibleMapSceneIds: ReadonlySet<string>,
): SceneRow[] {
  if (stack.length < 2) return [];
  const visible = stack.filter((scene) => visibleMapSceneIds.has(resolveSceneMapIdentity(scene)));
  return visible.length >= 2 ? visible : [];
}
