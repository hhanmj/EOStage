import { useState } from "react";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  ChevronDown,
  Columns2,
  Eraser,
  Eye,
  EyeOff,
  Globe2,
  GripVertical,
  Layers3,
  LocateFixed,
  Map as MapIcon,
  Mountain,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  Tag,
  Trash2,
  X,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { PROTOTYPE_BASEMAP_OPTIONS, type LayerGroup, type PrototypeLayer } from "./model";
import {
  GROUP_META,
  LayerLegendPreview,
  ORIGIN_BADGE_LABEL,
  PERSISTENCE_LABEL,
  type VariantPanelViewProps,
} from "./shared";

/**
 * Variant A ("popover"): Right-anchored floating lightweight stack popover.
 * - Ultra-compact rows with inline accordion-on-demand controls.
 * - Collapsible Overlay / Vector groups + drag-and-drop & button reorder.
 * - Conditional swipe status strip (zero footer bloat when swipe is inactive).
 * - Compact bottom basemap chips + Tianditu labels & 3D terrain toggles.
 */
export function VariantPopoverPanel(props: VariantPanelViewProps) {
  const { state } = props;
  const [collapsedGroups, setCollapsedGroups] = useState<Record<LayerGroup, boolean>>({
    overlay: false,
    vector: false,
  });
  const [dragId, setDragId] = useState<string | null>(null);
  const [dragOverId, setDragOverId] = useState<string | null>(null);

  const swipeLeftLayer = state.leftId ? state.layers.find((l) => l.id === state.leftId) ?? null : null;
  const swipeRightLayer = state.rightId ? state.layers.find((l) => l.id === state.rightId) ?? null : null;
  const hasAnySwipe = Boolean(swipeLeftLayer || swipeRightLayer);

  const toggleGroup = (group: LayerGroup) =>
    setCollapsedGroups((prev) => ({ ...prev, [group]: !prev[group] }));

  const renderRow = (layer: PrototypeLayer) => {
    const globalIndex = state.layers.findIndex((item) => item.id === layer.id);
    const expanded = state.expandedId === layer.id;
    const isLeft = state.leftId === layer.id;
    const isRight = state.rightId === layer.id;
    const canMoveUp =
      layer.reorderable && globalIndex > 0 && Boolean(state.layers[globalIndex - 1]?.reorderable);
    const canMoveDown =
      layer.reorderable &&
      globalIndex >= 0 &&
      globalIndex < state.layers.length - 1 &&
      Boolean(state.layers[globalIndex + 1]?.reorderable);

    return (
      <section
        key={layer.id}
        data-testid={`prototype-layer-${layer.id}`}
        data-origin={layer.origin}
        data-visible={layer.visible}
        data-pinned={layer.pinned}
        data-status={layer.status}
        role="listitem"
        draggable={layer.reorderable}
        onDragStart={(event) => {
          if (!layer.reorderable) return;
          setDragId(layer.id);
          event.dataTransfer.effectAllowed = "move";
          event.dataTransfer.setData("text/plain", layer.id);
        }}
        onDragOver={(event) => {
          if (!dragId || dragId === layer.id || !layer.reorderable) return;
          event.preventDefault();
          event.dataTransfer.dropEffect = "move";
          if (dragOverId !== layer.id) setDragOverId(layer.id);
        }}
        onDragLeave={() => {
          if (dragOverId === layer.id) setDragOverId(null);
        }}
        onDrop={(event) => {
          event.preventDefault();
          const sourceId = dragId || event.dataTransfer.getData("text/plain");
          setDragId(null);
          setDragOverId(null);
          if (sourceId && sourceId !== layer.id) {
            props.onReorder(sourceId, layer.id);
          }
        }}
        onDragEnd={() => {
          setDragId(null);
          setDragOverId(null);
        }}
        className={cn(
          "border-b border-sp-line/70 transition-colors last:border-b-0",
          expanded && "bg-sp-card/80",
          dragOverId === layer.id && "border-t-2 border-t-sp-accent bg-sp-accent/5",
        )}
      >
        <div className="flex min-w-0 items-center gap-1 px-2 py-1.5">
          <span
            className={cn(
              "inline-flex h-5 w-4 shrink-0 items-center justify-center text-sp-text-muted",
              layer.reorderable ? "cursor-grab active:cursor-grabbing" : "opacity-25",
            )}
            title={layer.reorderable ? "拖拽调整叠放顺序" : "固定系统层"}
            aria-hidden="true"
          >
            <GripVertical className="h-3.5 w-3.5" />
          </span>

          <button
            type="button"
            onClick={() => props.onToggleVisible(layer)}
            aria-label={`${layer.visible ? "隐藏" : "显示"} ${layer.title}`}
            aria-pressed={layer.visible}
            className={cn(
              "inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-sp-sm transition-colors hover:bg-sp-hover cursor-pointer",
              layer.visible ? "text-sp-text" : "text-sp-text-muted",
            )}
          >
            {layer.visible ? <Eye className="h-3.5 w-3.5" /> : <EyeOff className="h-3.5 w-3.5" />}
          </button>

          {layer.status === "error" ? (
            <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-sp-danger-text" aria-label="加载失败" />
          ) : (
            <span
              className="h-2.5 w-2.5 shrink-0 rounded-full border border-black/10"
              style={{ background: layer.legend[0]?.color ?? "#94a3b8", opacity: layer.visible ? 1 : 0.35 }}
            />
          )}

          <button
            type="button"
            onClick={() => props.onExpand(expanded ? null : layer.id)}
            aria-expanded={expanded}
            aria-label={`${expanded ? "折叠" : "展开"} ${layer.title}`}
            className="min-w-0 flex-1 text-left cursor-pointer"
          >
            <div className="flex min-w-0 items-center gap-1.5">
              <span
                className={cn(
                  "truncate text-xs font-medium",
                  !layer.visible && "text-sp-text-muted line-through",
                )}
                title={layer.title}
              >
                {layer.title}
              </span>
              <span className="shrink-0 rounded bg-sp-canvas px-1 py-0.5 text-[10px] leading-none text-sp-text-muted">
                {ORIGIN_BADGE_LABEL[layer.origin]}
              </span>
            </div>
          </button>

          <div className="flex shrink-0 items-center gap-0.5">
            {layer.persistence === "ephemeral" && (
              <button
                type="button"
                onClick={() => props.onTogglePin(layer)}
                aria-label={`${layer.pinned ? "取消固定" : "固定"} ${layer.title}`}
                aria-pressed={layer.pinned}
                title={layer.pinned ? "已固定（清空临时图层时保留）" : "固定以防止被清空"}
                className={cn(
                  "inline-flex h-6 w-6 items-center justify-center rounded-sp-sm hover:bg-sp-hover cursor-pointer",
                  layer.pinned ? "text-sp-accent" : "text-sp-text-muted",
                )}
              >
                {layer.pinned ? <Pin className="h-3 w-3" /> : <PinOff className="h-3 w-3" />}
              </button>
            )}
            <button
              type="button"
              onClick={() => props.onFocus(layer)}
              aria-label={`缩放到 ${layer.title}`}
              title="缩放到图层范围"
              className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
            >
              <LocateFixed className="h-3 w-3" />
            </button>
            <button
              type="button"
              onClick={() => props.onExpand(expanded ? null : layer.id)}
              aria-label={`切换 ${layer.title} 详情`}
              className="inline-flex h-6 w-5 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover cursor-pointer"
            >
              <ChevronDown className={cn("h-3.5 w-3.5 transition-transform", !expanded && "-rotate-90")} />
            </button>
          </div>
        </div>

        {expanded && (
          <div className="space-y-2 border-t border-sp-line/50 px-3 pb-2.5 pt-2">
            <div className="flex items-center justify-between gap-2 text-[11px] text-sp-text-muted">
              <span className="truncate" title={layer.subtitle}>
                {layer.subtitle}
              </span>
              <span className="shrink-0 rounded border border-sp-line px-1 py-0.5 text-[10px]">
                {PERSISTENCE_LABEL[layer.persistence]}
              </span>
            </div>

            {layer.status === "error" && (
              <div className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-danger-text/30 bg-sp-danger-bg/60 px-2 py-1.5 text-[11px] text-sp-danger-text">
                <span className="min-w-0 truncate">{layer.errorMessage || "图层加载失败"}</span>
                <button
                  type="button"
                  onClick={() => props.onRetryLayer(layer.id)}
                  className="inline-flex shrink-0 items-center gap-1 rounded-sp-sm border border-sp-danger-text/30 bg-sp-surface px-1.5 py-0.5 text-[11px] text-sp-text hover:bg-sp-hover cursor-pointer"
                >
                  <RefreshCw className="h-3 w-3" /> 重试
                </button>
              </div>
            )}

            <div className="flex items-center gap-2">
              <label htmlFor={`${props.panelId}-opacity-${layer.id}`} className="text-[11px] text-sp-text-secondary">
                透明度
              </label>
              <input
                id={`${props.panelId}-opacity-${layer.id}`}
                type="range"
                min="0"
                max="100"
                value={Math.round(layer.opacity * 100)}
                onChange={(event) => props.onChangeOpacity(layer, Number(event.target.value) / 100)}
                className="min-w-0 flex-1 accent-[var(--sp-accent)]"
              />
              <output className="w-8 text-right text-[11px] tabular-nums text-sp-text-secondary">
                {Math.round(layer.opacity * 100)}%
              </output>
            </div>

            <div className="flex flex-wrap items-center gap-1.5">
              {layer.reorderable && (
                <>
                  <button
                    type="button"
                    disabled={!canMoveUp}
                    onClick={() => props.onMove(layer.id, -1)}
                    aria-label={`上移 ${layer.title}`}
                    className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-[11px] hover:bg-sp-hover disabled:opacity-40 cursor-pointer"
                  >
                    <ArrowUp className="h-3 w-3" /> 上移
                  </button>
                  <button
                    type="button"
                    disabled={!canMoveDown}
                    onClick={() => props.onMove(layer.id, 1)}
                    aria-label={`下移 ${layer.title}`}
                    className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-[11px] hover:bg-sp-hover disabled:opacity-40 cursor-pointer"
                  >
                    <ArrowDown className="h-3 w-3" /> 下移
                  </button>
                </>
              )}

              {layer.swipeEligible && (
                <div className="inline-flex items-center overflow-hidden rounded-sp-sm border border-sp-line bg-sp-surface text-[11px]">
                  <button
                    type="button"
                    aria-label={`${layer.title} 设为卷帘左`}
                    aria-pressed={isLeft}
                    onClick={() => props.onAssignSwipe("left", isLeft ? null : layer.id)}
                    className={cn(
                      "h-6 px-2 font-medium transition-colors cursor-pointer",
                      isLeft ? "bg-sp-accent-fill text-sp-accent-ink" : "text-sp-text-secondary hover:bg-sp-hover",
                    )}
                  >
                    卷帘 L
                  </button>
                  <button
                    type="button"
                    aria-label={`${layer.title} 设为卷帘右`}
                    aria-pressed={isRight}
                    onClick={() => props.onAssignSwipe("right", isRight ? null : layer.id)}
                    className={cn(
                      "h-6 border-l border-sp-line px-2 font-medium transition-colors cursor-pointer",
                      isRight ? "bg-sp-accent-fill text-sp-accent-ink" : "text-sp-text-secondary hover:bg-sp-hover",
                    )}
                  >
                    卷帘 R
                  </button>
                </div>
              )}

              {layer.removable && (
                <button
                  type="button"
                  onClick={() => props.onRemove(layer)}
                  aria-label={`移除 ${layer.title}`}
                  className="ml-auto inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-[11px] text-sp-danger-text hover:bg-sp-hover cursor-pointer"
                >
                  <Trash2 className="h-3 w-3" /> 移除
                </button>
              )}
            </div>

            <div className="flex items-center justify-between text-[10px] text-sp-text-muted">
              <span className="inline-flex items-center gap-1.5">
                <span className="inline-flex items-center gap-0.5">
                  <MapIcon className="h-3 w-3" /> 2D {layer.capabilities.flat ? "支持" : "不支持"}
                </span>
                <span>·</span>
                <span className="inline-flex items-center gap-0.5">
                  <Globe2 className="h-3 w-3" /> 3D {layer.capabilities.globe ? "支持" : "暂不支持"}
                </span>
              </span>
            </div>

            <LayerLegendPreview layer={layer} />
          </div>
        )}
      </section>
    );
  };

  return (
    <aside
      id={props.panelId}
      aria-label="GIS 图层面板（变体 A：右悬浮叠层栈）"
      data-testid="gis-layer-prototype"
      data-variant="popover"
      {...props.stopMapEvents}
      className="pointer-events-auto absolute right-3 top-12 z-[840] flex max-h-[min(72vh,calc(100%-3.75rem))] w-[320px] flex-col overflow-hidden rounded-sp-lg border border-sp-line bg-sp-surface/95 text-sp-text shadow-modal backdrop-blur-md"
    >
      {/* Compact Header */}
      <header className="flex shrink-0 items-center justify-between gap-2 border-b border-sp-line bg-sp-card/90 px-3 py-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <Layers3 className="h-4 w-4 shrink-0 text-sp-accent" />
          <h2 className="truncate text-xs font-semibold">图层栈</h2>
          <span className="rounded-full bg-sp-surface px-1.5 py-0.5 text-[10px] tabular-nums text-sp-text-muted">
            {props.visibleCount}/{state.layers.length}
          </span>
        </div>
        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={props.onClearEphemeral}
            disabled={props.ephemeralUnpinnedCount === 0}
            title="清空未固定的临时图层（保留系统层、持久层与已固定层）"
            aria-label="清空临时图层"
            className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 text-[11px] text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-40 cursor-pointer"
          >
            <Eraser className="h-3 w-3" /> 清空临时
          </button>
          <button
            type="button"
            onClick={() => props.onVariantChange("dock")}
            title="切换至变体 B：左浮分组抽屉 + 检视条"
            aria-label="切换至变体 B"
            className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 text-[11px] text-sp-accent hover:bg-sp-hover cursor-pointer"
          >
            <Columns2 className="h-3 w-3" /> 变体 B
          </button>
          <button
            type="button"
            onClick={props.onCollapse}
            aria-label="收起图层面板"
            title="收起 (Esc)"
            className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover cursor-pointer"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      </header>

      {/* Conditional Active Swipe Banner (only when swipe slots are assigned) */}
      {hasAnySwipe && (
        <div
          data-testid="prototype-swipe-bar"
          className="shrink-0 space-y-1.5 border-b border-sp-line bg-sp-accent/5 px-3 py-2 text-[11px]"
        >
          <div className="flex items-center justify-between gap-2">
            <span className="truncate font-medium text-sp-text">
              卷帘：L {swipeLeftLayer?.title ?? "未选"} / R {swipeRightLayer?.title ?? "未选"}
            </span>
            <button
              type="button"
              onClick={props.onClearSwipe}
              aria-label="清除卷帘对比"
              className="shrink-0 text-sp-text-secondary hover:text-sp-text cursor-pointer"
            >
              清除
            </button>
          </div>
          {state.swipeEnabled && (
            <div className="flex items-center gap-2">
              <input
                type="range"
                aria-label="卷帘位置"
                min="2"
                max="98"
                value={state.swipePosition}
                onChange={(event) => props.onSwipePosition(Number(event.target.value))}
                className="min-w-0 flex-1 accent-[var(--sp-accent)]"
              />
              <output className="w-8 text-right tabular-nums text-sp-text-secondary">
                {state.swipePosition}%
              </output>
            </div>
          )}
        </div>
      )}

      {/* Scrollable Grouped Layer Stack */}
      <div className="min-h-0 flex-1 overflow-y-auto" role="list" aria-label="图层列表">
        {(["overlay", "vector"] as const).map((group) => {
          const groupLayers = state.layers.filter((layer) => layer.group === group);
          const isCollapsed = collapsedGroups[group];
          return (
            <div key={group} data-testid={`layer-group-${group}`} className="border-b border-sp-line last:border-b-0">
              <div className="flex items-center justify-between bg-sp-canvas/60 px-2.5 py-1">
                <button
                  type="button"
                  onClick={() => toggleGroup(group)}
                  aria-expanded={!isCollapsed}
                  className="flex items-center gap-1 text-[11px] font-medium text-sp-text-secondary hover:text-sp-text cursor-pointer"
                >
                  <ChevronDown className={cn("h-3 w-3 transition-transform", isCollapsed && "-rotate-90")} />
                  <span>{GROUP_META[group].title}</span>
                  <span className="tabular-nums text-sp-text-muted">({groupLayers.length})</span>
                </button>
                {group === "overlay" && (
                  <button
                    type="button"
                    onClick={props.onAddMock}
                    aria-label="添加示例叠加图层"
                    className="inline-flex items-center gap-0.5 rounded px-1 py-0.5 text-[10px] text-sp-accent hover:bg-sp-hover cursor-pointer"
                  >
                    <Plus className="h-3 w-3" /> 示例层
                  </button>
                )}
              </div>
              {!isCollapsed && (
                <div>
                  {groupLayers.length === 0 ? (
                    <p className="px-3 py-2.5 text-[11px] leading-4 text-sp-text-muted">
                      {GROUP_META[group].emptyHint}
                    </p>
                  ) : (
                    groupLayers.map(renderRow)
                  )}
                </div>
              )}
            </div>
          );
        })}
      </div>

      {/* Compact Bottom Basemap, Tianditu Labels & 3D Terrain Strip */}
      <footer className="shrink-0 space-y-2 border-t border-sp-line bg-sp-card/90 px-3 py-2">
        <div className="flex flex-wrap gap-1" role="radiogroup" aria-label="底图切换">
          {PROTOTYPE_BASEMAP_OPTIONS.map((opt) => {
            const active = props.basemapKey === opt.key;
            return (
              <button
                key={opt.key}
                type="button"
                role="radio"
                aria-checked={active}
                onClick={() => props.onBasemapChange(opt.key)}
                title={opt.label}
                className={cn(
                  "rounded-sp-sm px-2 py-0.5 text-[11px] transition-colors cursor-pointer",
                  active
                    ? "bg-sp-accent-fill font-medium text-sp-accent-ink"
                    : "border border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                )}
              >
                {opt.shortLabel}
              </button>
            );
          })}
        </div>
        <div className="flex items-center gap-2 text-[11px]">
          <button
            type="button"
            role="switch"
            aria-checked={props.placeLabelsEnabled}
            onClick={props.onTogglePlaceLabels}
            title={props.hasTiandituToken ? "切换天地图地名注记" : "切换地名注记（天地图需配置 Token）"}
            className={cn(
              "inline-flex items-center gap-1 rounded-sp-sm border px-2 py-0.5 transition-colors cursor-pointer",
              props.placeLabelsEnabled
                ? "border-sp-accent/50 bg-sp-accent/10 text-sp-accent"
                : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover",
            )}
          >
            <Tag className="h-3 w-3" /> 天地图注记
          </button>
          <button
            type="button"
            role="switch"
            aria-checked={props.terrainEnabled}
            onClick={props.onToggleTerrain}
            className={cn(
              "inline-flex items-center gap-1 rounded-sp-sm border px-2 py-0.5 transition-colors cursor-pointer",
              props.terrainEnabled
                ? "border-sp-accent/50 bg-sp-accent/10 text-sp-accent"
                : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover",
            )}
          >
            <Mountain className="h-3 w-3" /> 3D 地形
          </button>
        </div>
        {state.notice && (
          <p role="status" data-testid="prototype-layer-notice" className="truncate text-[11px] text-sp-accent">
            {state.notice}
          </p>
        )}
      </footer>
    </aside>
  );
}
