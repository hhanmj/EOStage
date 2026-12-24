/**
 * SceneResultGrouping.tsx
 * Single-Source-of-Truth (SSOT) UI components shared between Map Workbench (`ManualWorkbench`)
 * and Agent result drawer / split dock (`AgentUnifiedResultsDeck`):
 * - `SceneSortButtons`: unified sort selector with zero-jitter arrow slot
 * - `SceneGroupingDock`: fixed 3-way segmented control (`平铺 | 同幅 | 同轨`) + pinned collapse-all button
 * - `SceneMapHiddenGroupsBanner`: map visibility status banner (`范围` hidden / solo) + restore action
 * - `SceneResultGroupHeader`: sticky collapsible group header with tri-state checkbox, badge, Eye & Solo
 * - `SceneGroupedResultsList`: flat vs grouped rendering wrapper
 */

import React from "react";
import {
  ArrowDown,
  ArrowUp,
  Check,
  ChevronDown,
  ChevronRight,
  ChevronsDownUp,
  ChevronsUpDown,
  Eye,
  EyeOff,
  Focus,
  Layers,
  Minus,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import type { SceneRow } from "@/lib/bridge";
import type { VirtualListResult } from "@/lib/useVirtualList";
import {
  isUnconfirmedStackLabel,
  isUnconfirmedTrackLabel,
} from "@/shell/api/mapLinkLogic";
import {
  isGroupHiddenOnMap,
  type GroupMapVisibilityState,
  type ResultGroupingMode,
  type SceneStackGroup,
} from "@/shell/api/resultGrouping";
import {
  nextSort,
  selectableIds,
  type SortKey,
  type SortState,
} from "@/shell/api/resultListLogic";
import type { RowTaskState } from "@/shell/api/types";

export interface SceneSortKeyOption {
  key: SortKey;
  label: string;
}

export interface SceneSortButtonsProps {
  availableSortKeys: readonly SceneSortKeyOption[];
  effectiveSort: SortState;
  onChangeSort: (next: SortState) => void;
  showLabel?: boolean;
  className?: string;
}

export function SceneSortButtons({
  availableSortKeys,
  effectiveSort,
  onChangeSort,
  showLabel = false,
  className,
}: SceneSortButtonsProps) {
  const { t } = useI18n();
  if (availableSortKeys.length === 0) return null;

  return (
    <>
      {showLabel && (
        <span className="text-xs text-sp-text-secondary shrink-0">
          {t("mapWorkbench.results.sort")}
        </span>
      )}
      <div className={cn("flex flex-wrap items-center gap-0.5 min-w-0", className)}>
        {availableSortKeys.map((item) => {
          const isActive = effectiveSort.key === item.key;
          return (
            <button
              key={item.key}
              type="button"
              onClick={() => onChangeSort(nextSort(effectiveSort, item.key))}
              className={cn(
                "h-6 px-1.5 inline-flex items-center gap-0.5 rounded-sp-sm text-xs whitespace-nowrap transition-colors duration-fast ease-sp cursor-pointer shrink-0 select-none",
                isActive
                  ? "bg-sp-surface text-sp-text font-semibold shadow-card ring-1 ring-sp-line"
                  : "text-sp-text-secondary hover:text-sp-text hover:bg-sp-surface"
              )}
            >
              <span className="eo-bold-reserve" data-label={item.label}>
                <span>{item.label}</span>
              </span>
              {isActive ? (
                effectiveSort.dir === "desc" ? (
                  <ArrowDown
                    className="w-3.5 h-3.5 shrink-0 text-sp-text"
                    aria-label={t("mapWorkbench.results.descending")}
                  />
                ) : (
                  <ArrowUp
                    className="w-3.5 h-3.5 shrink-0 text-sp-text"
                    aria-label={t("mapWorkbench.results.ascending")}
                  />
                )
              ) : (
                <ArrowDown className="w-3.5 h-3.5 shrink-0 opacity-0" aria-hidden="true" />
              )}
            </button>
          );
        })}
      </div>
    </>
  );
}

export interface SceneGroupingDockProps {
  effectiveGroupingMode: ResultGroupingMode;
  supportsTrackGrouping: boolean;
  onChangeMode: (mode: ResultGroupingMode) => void;
  canToggleAll: boolean;
  allCollapsed: boolean;
  onToggleAll: () => void;
  toggleAllTitle?: string;
  className?: string;
}

export function SceneGroupingDock({
  effectiveGroupingMode,
  supportsTrackGrouping,
  onChangeMode,
  canToggleAll,
  allCollapsed,
  onToggleAll,
  toggleAllTitle,
  className,
}: SceneGroupingDockProps) {
  const { t } = useI18n();
  const resolvedToggleTitle =
    toggleAllTitle ??
    (!canToggleAll
      ? t("mapWorkbench.results.collapseAllDisabledTitle")
      : allCollapsed
        ? t("mapWorkbench.results.expandAllGroups")
        : t("mapWorkbench.results.collapseAllGroups"));

  return (
    <div
      data-testid="result-grouping-dock"
      className={cn("ml-auto shrink-0 inline-flex items-center gap-1", className)}
    >
      <div
        role="group"
        data-testid="result-grouping-segmented"
        aria-label={t("mapWorkbench.results.groupingModeAria")}
        className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-surface p-0.5"
      >
        <button
          type="button"
          data-testid="grouping-mode-flat"
          aria-pressed={effectiveGroupingMode === "flat"}
          title={t("mapWorkbench.results.groupModeFlatTitle")}
          onClick={() => onChangeMode("flat")}
          className={cn(
            "h-5 px-2 rounded-[3px] text-xs whitespace-nowrap transition-colors duration-fast ease-sp cursor-pointer",
            effectiveGroupingMode === "flat"
              ? "bg-sp-selected text-sp-text font-semibold shadow-2xs"
              : "text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover"
          )}
        >
          <span className="eo-bold-reserve" data-label={t("mapWorkbench.results.groupModeFlat")}>
            <span>{t("mapWorkbench.results.groupModeFlat")}</span>
          </span>
        </button>
        <button
          type="button"
          data-testid="grouping-mode-frame"
          aria-pressed={effectiveGroupingMode === "frame"}
          title={t("mapWorkbench.results.groupModeFrameTitle")}
          onClick={() => onChangeMode("frame")}
          className={cn(
            "h-5 px-2 rounded-[3px] text-xs whitespace-nowrap transition-colors duration-fast ease-sp cursor-pointer",
            effectiveGroupingMode === "frame"
              ? "bg-sp-selected text-sp-text font-semibold shadow-2xs"
              : "text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover"
          )}
        >
          <span className="eo-bold-reserve" data-label={t("mapWorkbench.results.groupModeFrame")}>
            <span>{t("mapWorkbench.results.groupModeFrame")}</span>
          </span>
        </button>
        {supportsTrackGrouping && (
          <button
            type="button"
            data-testid="grouping-mode-track"
            aria-pressed={effectiveGroupingMode === "track"}
            title={t("mapWorkbench.results.groupModeTrackTitle")}
            onClick={() => onChangeMode("track")}
            className={cn(
              "h-5 px-2 rounded-[3px] text-xs whitespace-nowrap transition-colors duration-fast ease-sp cursor-pointer",
              effectiveGroupingMode === "track"
                ? "bg-sp-selected text-sp-text font-semibold shadow-2xs"
                : "text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover"
            )}
          >
            <span className="eo-bold-reserve" data-label={t("mapWorkbench.results.groupModeTrack")}>
              <span>{t("mapWorkbench.results.groupModeTrack")}</span>
            </span>
          </button>
        )}
      </div>
      <button
        type="button"
        data-testid="toggle-all-stack-groups-btn"
        disabled={!canToggleAll}
        onClick={onToggleAll}
        title={resolvedToggleTitle}
        aria-label={resolvedToggleTitle}
        className="h-6 w-6 inline-flex items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text hover:bg-sp-card disabled:opacity-40 disabled:cursor-not-allowed disabled:hover:bg-sp-surface disabled:hover:text-sp-text-secondary cursor-pointer transition-colors duration-fast ease-sp shrink-0"
      >
        {!canToggleAll || allCollapsed ? (
          <ChevronsUpDown className="w-3.5 h-3.5 shrink-0" />
        ) : (
          <ChevronsDownUp className="w-3.5 h-3.5 shrink-0" />
        )}
      </button>
    </div>
  );
}

export interface SceneMapHiddenGroupsBannerProps {
  hiddenCount: number;
  isSolo: boolean;
  onRestoreAll: () => void;
  className?: string;
}

export function SceneMapHiddenGroupsBanner({
  hiddenCount,
  isSolo,
  onRestoreAll,
  className,
}: SceneMapHiddenGroupsBannerProps) {
  const { t } = useI18n();
  if (hiddenCount <= 0) return null;

  return (
    <div
      data-testid="map-hidden-groups-banner"
      role="status"
      className={cn(
        "shrink-0 flex items-center justify-between gap-2 px-3 py-1.5 bg-sp-surface-muted border-b border-sp-line text-xs text-sp-text-secondary",
        className
      )}
    >
      <div className="flex items-center gap-1.5 min-w-0">
        {isSolo ? (
          <Focus className="h-3.5 w-3.5 shrink-0 text-sp-accent" />
        ) : (
          <EyeOff className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
        )}
        <span className="truncate">
          {isSolo
            ? t("mapWorkbench.results.mapSoloGroupBanner", { count: hiddenCount })
            : t("mapWorkbench.results.mapHiddenGroupsBanner", { count: hiddenCount })}
        </span>
      </div>
      <button
        type="button"
        data-testid="btn-restore-all-map-groups"
        onClick={onRestoreAll}
        className="shrink-0 h-5 px-2 rounded-sp-sm border border-sp-line bg-sp-surface text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer transition-colors"
      >
        {t("mapWorkbench.results.restoreAllMapGroups")}
      </button>
    </div>
  );
}

export type GroupCheckState = "none" | "some" | "all";

export interface SceneResultGroupHeaderProps {
  group: SceneStackGroup;
  groupingMode: ResultGroupingMode;
  isCollapsed: boolean;
  isHiddenOnMap: boolean;
  isSoloOnMap: boolean;
  checkState: GroupCheckState;
  showCheckbox?: boolean;
  checkboxDisabled?: boolean;
  onToggleCollapse: () => void;
  onToggleCheck?: () => void;
  onToggleMapVisibility?: () => void;
  onToggleMapSolo?: () => void;
  className?: string;
}

export function SceneResultGroupHeader({
  group,
  groupingMode,
  isCollapsed,
  isHiddenOnMap,
  isSoloOnMap,
  checkState,
  showCheckbox = true,
  checkboxDisabled = false,
  onToggleCollapse,
  onToggleCheck,
  onToggleMapVisibility,
  onToggleMapSolo,
  className,
}: SceneResultGroupHeaderProps) {
  const { t } = useI18n();
  const allChecked = checkState === "all";
  const countBadgeText = group.confirmed
    ? groupingMode === "track"
      ? t("mapWorkbench.results.trackGroupCount", { count: group.items.length })
      : t("mapWorkbench.results.frameGroupCount", { count: group.items.length })
    : groupingMode === "track"
      ? isUnconfirmedTrackLabel(group.label)
        ? ""
        : t("mapWorkbench.results.unconfirmedTrack")
      : isUnconfirmedStackLabel(group.label)
        ? ""
        : t("mapWorkbench.results.unconfirmedStack");

  return (
    <div
      data-testid={`sar-stack-group-${group.key}`}
      data-map-hidden={isHiddenOnMap ? "true" : "false"}
      data-map-solo={isSoloOnMap ? "true" : "false"}
      className={cn(
        "sticky top-0 z-10 flex items-center justify-between gap-1.5 backdrop-blur-xs px-2.5 xl:px-3 py-1.5 border-b text-xs",
        isHiddenOnMap
          ? "bg-sp-surface-muted/80 border-dashed border-sp-line"
          : "bg-sp-surface-muted/95 border-sp-line",
        className
      )}
    >
      {showCheckbox && (onToggleCheck || checkboxDisabled) && (
        <button
          type="button"
          role="checkbox"
          data-testid={`group-select-checkbox-${group.key}`}
          disabled={checkboxDisabled}
          aria-disabled={checkboxDisabled ? "true" : undefined}
          aria-checked={
            checkState === "some" ? "mixed" : checkState === "all" ? "true" : "false"
          }
          aria-label={
            allChecked
              ? t("mapWorkbench.results.unselectGroup")
              : t("mapWorkbench.results.selectGroup")
          }
          title={
            allChecked
              ? t("mapWorkbench.results.unselectGroup")
              : t("mapWorkbench.results.selectGroup")
          }
          onClick={(e) => {
            e.stopPropagation();
            if (!checkboxDisabled) {
              onToggleCheck?.();
            }
          }}
          className={cn(
            "w-4 h-4 rounded-[3px] flex items-center justify-center transition-colors duration-fast ease-sp shrink-0",
            checkboxDisabled
              ? "bg-sp-surface-muted text-transparent ring-1 ring-sp-line opacity-45 cursor-not-allowed"
              : checkState !== "none"
                ? "bg-sp-accent-strong text-sp-accent-ink cursor-pointer"
                : "bg-sp-surface text-transparent ring-1 ring-sp-line hover:ring-sp-accent cursor-pointer"
          )}
        >
          {checkState === "all" && <Check className="w-3 h-3 stroke-[2.5]" />}
          {checkState === "some" && <Minus className="w-3 h-3 stroke-[2.5]" />}
        </button>
      )}
      <button
        type="button"
        onClick={onToggleCollapse}
        aria-expanded={!isCollapsed}
        className="flex items-center gap-1.5 min-w-0 flex-1 text-left cursor-pointer select-none hover:opacity-85"
      >
        {isCollapsed ? (
          <ChevronRight className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
        ) : (
          <ChevronDown className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
        )}
        <Layers className="h-3.5 w-3.5 shrink-0 text-sp-accent" />
        <span
          className={cn(
            "truncate font-semibold",
            isHiddenOnMap ? "text-sp-text-muted line-through" : "text-sp-text"
          )}
          title={group.label}
        >
          {group.label}
        </span>
        {countBadgeText && (
          <span className="shrink-0 rounded-sp-sm bg-sp-surface px-1.5 py-0.5 font-mono text-xs text-sp-text-secondary border border-sp-line tabular-nums">
            {countBadgeText}
          </span>
        )}
      </button>
      {(onToggleMapVisibility || onToggleMapSolo) && (
        <div className="flex items-center gap-1 shrink-0">
          {onToggleMapVisibility && (
            <button
              type="button"
              data-testid={`group-map-eye-${group.key}`}
              aria-pressed={isHiddenOnMap}
              aria-label={
                isHiddenOnMap
                  ? t("mapWorkbench.results.showGroupOnMap")
                  : t("mapWorkbench.results.hideGroupOnMap")
              }
              title={
                isHiddenOnMap
                  ? t("mapWorkbench.results.showGroupOnMap")
                  : t("mapWorkbench.results.hideGroupOnMap")
              }
              onClick={(e) => {
                e.stopPropagation();
                onToggleMapVisibility();
              }}
              className={cn(
                "h-6 w-6 inline-flex items-center justify-center rounded-sp-sm border transition-colors duration-fast ease-sp cursor-pointer",
                isHiddenOnMap
                  ? "border-sp-line bg-sp-surface text-sp-text-muted hover:text-sp-text hover:bg-sp-hover"
                  : "border-transparent text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover"
              )}
            >
              {isHiddenOnMap ? (
                <EyeOff className="h-3.5 w-3.5 shrink-0" />
              ) : (
                <Eye className="h-3.5 w-3.5 shrink-0" />
              )}
            </button>
          )}
          {onToggleMapSolo && (
            <button
              type="button"
              data-testid={`group-map-solo-${group.key}`}
              aria-pressed={isSoloOnMap}
              aria-label={
                isSoloOnMap
                  ? t("mapWorkbench.results.exitSoloGroupOnMap")
                  : t("mapWorkbench.results.soloGroupOnMap")
              }
              title={
                isSoloOnMap
                  ? t("mapWorkbench.results.exitSoloGroupOnMap")
                  : t("mapWorkbench.results.soloGroupOnMap")
              }
              onClick={(e) => {
                e.stopPropagation();
                onToggleMapSolo();
              }}
              className={cn(
                "h-6 w-6 inline-flex items-center justify-center rounded-sp-sm border transition-colors duration-fast ease-sp cursor-pointer",
                isSoloOnMap
                  ? "border-sp-accent/60 bg-sp-selected text-sp-accent"
                  : "border-transparent text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover"
              )}
            >
              <Focus className="h-3.5 w-3.5 shrink-0" />
            </button>
          )}
        </div>
      )}
    </div>
  );
}

export type VirtualSceneResultRow =
  | {
      kind: "stack-header";
      key: string;
      stack: SceneStackGroup;
    }
  | {
      kind: "stack-scene";
      key: string;
      stackKey: string;
      groupHiddenOnMap: boolean;
      scene: SceneRow;
      sIdx: number;
    }
  | {
      kind: "scene";
      key: string;
      scene: SceneRow;
      idx: number;
    };

export interface SceneGroupedResultsListProps {
  scenes: readonly SceneRow[];
  groups: readonly SceneStackGroup[] | null;
  groupingMode: ResultGroupingMode;
  collapsedKeys: ReadonlySet<string>;
  groupMapVisibility: GroupMapVisibilityState;
  rowStates?: ReadonlyMap<string, RowTaskState>;
  getGroupCheckState: (selectableSceneIds: string[]) => GroupCheckState;
  onToggleCollapse: (groupKey: string) => void;
  onToggleGroupCheck?: (selectableSceneIds: string[], currentCheckState: GroupCheckState) => void;
  onToggleMapVisibility?: (groupKey: string) => void;
  onToggleMapSolo?: (groupKey: string) => void;
  renderRow: (scene: SceneRow, index: number, meta?: { isStackScene: boolean }) => React.ReactNode;
  groupItemsClassName?: string;
  /** Optional windowing mode used by Map Workbench for large flat/grouped result sets. */
  virtualization?: {
    virtualList: VirtualListResult;
    rows: readonly VirtualSceneResultRow[];
  };
}

export function SceneGroupedResultsList({
  scenes,
  groups,
  groupingMode,
  collapsedKeys,
  groupMapVisibility,
  rowStates,
  getGroupCheckState,
  onToggleCollapse,
  onToggleGroupCheck,
  onToggleMapVisibility,
  onToggleMapSolo,
  renderRow,
  groupItemsClassName,
  virtualization,
}: SceneGroupedResultsListProps) {
  if (virtualization) {
    const { virtualList, rows } = virtualization;
    return (
      <div
        style={{
          height: virtualList.totalSize,
          position: "relative",
          width: "100%",
        }}
      >
        {virtualList.virtualItems.map((vItem) => {
          const item = rows[vItem.index];
          if (!item) return null;
          if (item.kind === "stack-header") {
            const { stack } = item;
            const selectableGroupIds = selectableIds(
              stack.items,
              (rowStates ?? new Map()) as Map<string, RowTaskState>
            );
            const groupCollapsed = collapsedKeys.has(stack.key);
            const groupHiddenOnMap = isGroupHiddenOnMap(groupMapVisibility, stack.key);
            const groupIsSolo = groupMapVisibility.soloGroupKey === stack.key;
            const checkboxDisabled = selectableGroupIds.length === 0;
            const checkState = getGroupCheckState(selectableGroupIds);
            return (
              <div
                key={item.key}
                ref={(el) => virtualList.measureElement(vItem.index, el)}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  transform: `translateY(${vItem.start}px)`,
                }}
                data-map-hidden={groupHiddenOnMap ? "true" : "false"}
                className={cn(
                  "transition-opacity duration-fast",
                  groupHiddenOnMap ? "opacity-65" : ""
                )}
              >
                <SceneResultGroupHeader
                  group={stack}
                  groupingMode={groupingMode}
                  isCollapsed={groupCollapsed}
                  isHiddenOnMap={groupHiddenOnMap}
                  isSoloOnMap={groupIsSolo}
                  checkState={checkState}
                  showCheckbox={Boolean(onToggleGroupCheck)}
                  checkboxDisabled={checkboxDisabled}
                  onToggleCollapse={() => onToggleCollapse(stack.key)}
                  onToggleCheck={
                    onToggleGroupCheck && !checkboxDisabled
                      ? () => onToggleGroupCheck(selectableGroupIds, checkState)
                      : undefined
                  }
                  onToggleMapVisibility={
                    onToggleMapVisibility ? () => onToggleMapVisibility(stack.key) : undefined
                  }
                  onToggleMapSolo={
                    onToggleMapSolo ? () => onToggleMapSolo(stack.key) : undefined
                  }
                />
              </div>
            );
          }
          const isStackScene = item.kind === "stack-scene";
          const rowIdx = isStackScene ? item.sIdx : item.idx;
          return (
            <div
              key={item.key}
              ref={(el) => virtualList.measureElement(vItem.index, el)}
              style={{
                position: "absolute",
                top: 0,
                left: 0,
                width: "100%",
                transform: `translateY(${vItem.start}px)`,
              }}
              className={cn(isStackScene && item.groupHiddenOnMap && "opacity-65")}
            >
              {renderRow(item.scene, rowIdx, { isStackScene })}
            </div>
          );
        })}
      </div>
    );
  }

  if (!groups) {
    return <>{scenes.map((scene, idx) => renderRow(scene, idx, { isStackScene: false }))}</>;
  }

  return (
    <>
      {groups.map((group) => {
        const selectableGroupIds = selectableIds(
          group.items,
          (rowStates ?? new Map()) as Map<string, RowTaskState>
        );
        const groupCollapsed = collapsedKeys.has(group.key);
        const groupHiddenOnMap = isGroupHiddenOnMap(groupMapVisibility, group.key);
        const groupIsSolo = groupMapVisibility.soloGroupKey === group.key;
        const checkboxDisabled = selectableGroupIds.length === 0;
        const checkState = getGroupCheckState(selectableGroupIds);
        return (
          <div
            key={group.key}
            data-map-hidden={groupHiddenOnMap ? "true" : "false"}
            className={cn(
              "shrink-0 border-b transition-opacity duration-fast",
              groupHiddenOnMap
                ? "border-dashed border-sp-line opacity-65"
                : "border-sp-line/60"
            )}
          >
            <SceneResultGroupHeader
              group={group}
              groupingMode={groupingMode}
              isCollapsed={groupCollapsed}
              isHiddenOnMap={groupHiddenOnMap}
              isSoloOnMap={groupIsSolo}
              checkState={checkState}
              showCheckbox={Boolean(onToggleGroupCheck)}
              checkboxDisabled={checkboxDisabled}
              onToggleCollapse={() => onToggleCollapse(group.key)}
              onToggleCheck={
                onToggleGroupCheck && !checkboxDisabled
                  ? () => onToggleGroupCheck(selectableGroupIds, checkState)
                  : undefined
              }
              onToggleMapVisibility={
                onToggleMapVisibility ? () => onToggleMapVisibility(group.key) : undefined
              }
              onToggleMapSolo={
                onToggleMapSolo ? () => onToggleMapSolo(group.key) : undefined
              }
            />
            {!groupCollapsed && (
              groupItemsClassName ? (
                <div className={groupItemsClassName}>
                  {group.items.map((scene, sIdx) => renderRow(scene, sIdx))}
                </div>
              ) : (
                group.items.map((scene, sIdx) => renderRow(scene, sIdx))
              )
            )}
          </div>
        );
      })}
    </>
  );
}
