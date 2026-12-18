/**
 * MapFrameStatusBar.tsx
 * Agent 右侧地图框的顶部联动条：2D 平面 / 3D 地球视图切换、当前数据集胶囊、
 * 景数与研究区摘要、适配范围。它只呈现地图框状态并回调到既有地图工作台联动
 * （数据集筛选、AOI/结果适配、globeMode），不持有地图实例。
 */

import React from "react";
import { Globe2, Layers, Map as MapIcon } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import {
  formatMapFrameSceneCount,
  type MapFrameStatus,
  type MapFrameView,
} from "@/shell/api/mapFrame";

export interface MapFrameStatusBarProps {
  status: MapFrameStatus;
  aoiLabel: string | null;
  onViewChange: (view: MapFrameView) => void;
  onSelectDataset: (filter: "all" | string) => void;
}

export function MapFrameStatusBar({
  status,
  aoiLabel,
  onViewChange,
  onSelectDataset,
}: MapFrameStatusBarProps) {
  const { t } = useI18n();
  const sceneLabel = formatMapFrameSceneCount(status.shownScenes, status.totalScenes);
  const hasDatasets = status.datasets.length > 1;
  return (
    <div
      data-testid="agent-map-frame-status"
      data-map-frame-view={status.view}
      className="pointer-events-auto absolute left-1/2 top-14 z-[755] flex w-max max-w-[calc(100%-1.5rem)] -translate-x-1/2 items-center gap-1 rounded-full border border-black/10 dark:border-white/15 bg-white/85 dark:bg-zinc-900/80 px-1 py-0.5 text-xs text-sp-text shadow-sm backdrop-blur-md select-none"
    >
      <div
        role="group"
        aria-label={t("agent.mapFrame.viewSwitchAria")}
        className="flex shrink-0 items-center gap-0.5 rounded-full bg-black/[0.04] dark:bg-white/[0.06] p-0.5"
      >
        <button
          type="button"
          data-testid="agent-map-frame-view-2d"
          aria-pressed={status.view === "2d"}
          title={t("agent.mapFrame.switchTo2d")}
          onClick={() => onViewChange("2d")}
          className={cn(
            "inline-flex h-6 items-center gap-1 rounded-full px-2 font-medium transition-colors cursor-pointer",
            status.view === "2d"
              ? "bg-sp-surface text-sp-text shadow-sm"
              : "text-sp-text-secondary hover:text-sp-text",
          )}
        >
          <MapIcon className="h-3 w-3" aria-hidden="true" />
          <span>{t("agent.mapFrame.view2d")}</span>
        </button>
        <button
          type="button"
          data-testid="agent-map-frame-view-3d"
          aria-pressed={status.view === "3d"}
          title={t("agent.mapFrame.switchTo3d")}
          onClick={() => onViewChange("3d")}
          className={cn(
            "inline-flex h-6 items-center gap-1 rounded-full px-2 font-medium transition-colors cursor-pointer",
            status.view === "3d"
              ? "bg-sp-surface text-sp-text shadow-sm"
              : "text-sp-text-secondary hover:text-sp-text",
          )}
        >
          <Globe2 className="h-3 w-3" aria-hidden="true" />
          <span>{t("agent.mapFrame.view3d")}</span>
        </button>
      </div>

      <span className="mx-0.5 h-4 w-px shrink-0 bg-sp-line" aria-hidden="true" />

      <span
        data-testid="agent-map-frame-scene-count"
        className="inline-flex shrink-0 items-center gap-1 rounded-full bg-sp-accent/10 px-2 py-0.5 font-medium tabular-nums text-sp-text"
      >
        <Layers className="h-3 w-3 text-sp-text-secondary" aria-hidden="true" />
        {t("agent.mapFrame.scenes", { count: sceneLabel })}
      </span>

      {hasDatasets && (
        <div
          data-testid="agent-map-frame-datasets"
          className="flex min-w-0 shrink items-center gap-0.5 overflow-x-auto"
        >
          <button
            type="button"
            data-testid="agent-map-frame-dataset-all"
            aria-pressed={status.datasets.every((d) => !d.active)}
            onClick={() => onSelectDataset("all")}
            className={cn(
              "h-6 shrink-0 rounded-full px-2 text-xs transition-colors cursor-pointer",
              status.datasets.every((d) => !d.active)
                ? "bg-sp-accent/15 font-medium text-sp-text"
                : "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
            )}
          >
            {t("agent.mapFrame.allDatasets")}
          </button>
          {status.datasets.map((dataset) => (
            <button
              key={dataset.batchId}
              type="button"
              data-testid={`agent-map-frame-dataset-${dataset.batchId}`}
              aria-pressed={dataset.active}
              title={dataset.label}
              onClick={() => onSelectDataset(dataset.active ? "all" : dataset.batchId)}
              className={cn(
                "inline-flex h-6 max-w-[9rem] shrink-0 items-center gap-1 rounded-full px-2 transition-colors cursor-pointer",
                dataset.active
                  ? "bg-sp-accent/15 font-medium text-sp-text"
                  : "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
              )}
            >
              <span className="truncate">{dataset.label}</span>
              <span className="shrink-0 tabular-nums text-sp-text-muted">{dataset.count}</span>
            </button>
          ))}
        </div>
      )}

      {aoiLabel && aoiLabel.trim() && (
        <span
          data-testid="agent-map-frame-aoi"
          title={aoiLabel}
          className="hidden max-w-[10rem] shrink-0 truncate rounded-full px-2 py-0.5 text-sp-text-secondary sm:inline-block"
        >
          {t("agent.mapFrame.aoi", { name: aoiLabel })}
        </span>
      )}

      </div>
  );
}