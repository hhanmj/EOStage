/**
 * mapFrame.ts
 * Agent 右面板「地理特色地图框」的纯函数逻辑：2D/3D 视图裁决、图面状态摘要、
 * 图框顶栏的检索结果/状态联动条数据。
 *
 * 地图本体（Leaflet / MapLibre 地球）与既有地图工作台联动仍由 WorkbenchMap /
 * DesktopAgentWorkbench 承担；这里只做无 DOM 的裁决，便于单测。
 */

import type { AgentSessionBatchEntry } from "./agentSessionWorkspace";

/** 地图框视图：平面（2D Leaflet）或地球（3D MapLibre）。 */
export type MapFrameView = "2d" | "3d";

export const MAP_FRAME_VIEWS: readonly MapFrameView[] = ["2d", "3d"];

export function normalizeMapFrameView(raw: unknown): MapFrameView {
  if (raw === "3d" || raw === "globe" || raw === true) return "3d";
  return "2d";
}

export interface MapFrameDatasetChip {
  batchId: string;
  /** 数据集短名（如 Sentinel-1 SAR / NISAR）。 */
  label: string;
  /** 该批次景数（totalCount 与当前已加载 scenes 取大者）。 */
  count: number;
  /** 当前地图是否只显示该数据集。 */
  active: boolean;
}

export interface MapFrameStatus {
  view: MapFrameView;
  /** 当前显示的总景数（筛选后）。 */
  shownScenes: number;
  /** 会话该批次的原始总数（可能大于已加载景数）。 */
  totalScenes: number | null;
  /** 按数据集拆分的胶囊（单数据集时也返回一条，由调用方决定是否展示）。 */
  datasets: MapFrameDatasetChip[];
  /** 当前是否有可定位的 AOI/研究区。 */
  hasAoi: boolean;
  /** 回传给地图工作台时携带的上下文摘要。 */
  workbenchSync: {
    resourceId: string | null;
    batchId: string | null;
    sceneCount: number;
    datasetCount: number;
  };
}

export interface MapFrameStatusInput {
  view: MapFrameView;
  aoiLabel?: string | null;
  hasAoi: boolean;
  scenesShown: number;
  totalCount?: number | null;
  batches: readonly Pick<AgentSessionBatchEntry, "batchId" | "resourceId" | "scenes" | "totalCount">[];
  activeFilter: "all" | string;
  activeBatchId?: string | null;
  activeResourceId?: string | null;
  shortNameForBatch: (batch: Pick<AgentSessionBatchEntry, "batchId" | "resourceId" | "scenes">) => string;
}

/** 汇总地图框当前状态，供顶栏联动条与可访问性标签使用。 */
export function resolveMapFrameStatus(input: MapFrameStatusInput): MapFrameStatus {
  const shownScenes = Math.max(0, input.scenesShown);
  const totalScenes =
    typeof input.totalCount === "number" && Number.isFinite(input.totalCount)
      ? input.totalCount
      : input.batches.length > 0
        ? input.batches.reduce((sum, b) => sum + Math.max(b.totalCount, b.scenes.length), 0)
        : null;
  const datasets: MapFrameDatasetChip[] = input.batches.map((b) => ({
    batchId: b.batchId,
    label: input.shortNameForBatch(b),
    count: Math.max(b.totalCount, b.scenes.length),
    active: input.activeFilter === b.batchId,
  }));
  return {
    view: input.view,
    shownScenes,
    totalScenes,
    datasets,
    hasAoi: input.hasAoi,
    workbenchSync: {
      resourceId: input.activeResourceId ?? null,
      batchId: input.activeBatchId ?? null,
      sceneCount: shownScenes,
      datasetCount: input.batches.length,
    },
  };
}

/** 景数标签：唯一总数时显示总数，分页/已加载少于总数时显示 shown/total。 */
export function formatMapFrameSceneCount(shown: number, total: number | null): string {
  if (total !== null && total > shown && shown >= 0) return `${shown}/${total}`;
  return String(total !== null ? total : shown);
}