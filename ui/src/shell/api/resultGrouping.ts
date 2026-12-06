import type { SceneRow } from "../../lib/bridge.ts";
import { describeSceneStack, stackKey } from "./mapLinkLogic.ts";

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
