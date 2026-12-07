import { useState } from "react";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Check,
  Eraser,
  Eye,
  EyeOff,
  Globe2,
  GripVertical,
  Layers3,
  LocateFixed,
  Map as MapIcon,
  Mountain,
  PanelRight,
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

type DockTab = "all" | "overlay" | "vector" | "basemap";

/**
 * Variant B ("dock"): Left-anchored floating grouped drawer with a dedicated bottom inspector.
 * - Top scope tabs (All / Overlays / Vectors / Basemap) prevent hunting through mixed lists.
 * - Clicking a row selects it without jumping list height; controls live in the fixed bottom inspector.
 * - Dedicated Basemap tab shows a 2-column basemap grid + Tianditu labels & 3D terrain switches.
 */
export function VariantDockPanel(props: VariantPanelViewProps) {
  const { state } = props;
  const [activeTab, setActiveTab] = useState<DockTab>("all");
  const [dragId, setDragId] = useState<string | null>(null);
  const [dragOverId, setDragOverId] = useState<string | null>(null);

  const selectedLayer =
    state.layers.find((layer) => layer.id === state.selectedId) ?? state.layers[0] ?? null;

  const visibleGroups: LayerGroup[] =
    activeTab === "overlay" ? ["overlay"] : activeTab === "vector" ? ["vector"] : ["overlay", "vector"];

  const selectedGlobalIndex = selectedLayer
    ? state.layers.findIndex((item) => item.id === selectedLayer.id)
    : -1;
  const canSelectedMoveUp = Boolean(
    selectedLayer?.reorderable &&
      selectedGlobalIndex > 0 &&
      state.layers[selectedGlobalIndex - 1]?.reorderable,
  );
  const canSelectedMoveDown = Boolean(
    selectedLayer?.reorderable &&
      selectedGlobalIndex >= 0 &&
      selectedGlobalIndex < state.layers.length - 1 &&
      state.layers[selectedGlobalIndex + 1]?.reorderable,
  );

  const swipeLeftLayer = state.leftId ? state.layers.find((l) => l.id === state.leftId) ?? null : null;
  const swipeRightLayer = state.rightId ? state.layers.find((l) => l.id === state.rightId) ?? null : null;
  const hasAnySwipe = Boolean(swipeLeftLayer || swipeRightLayer);

  const renderScannableRow = (layer: PrototypeLayer) => {
    const selected = selectedLayer?.id === layer.id;
    const isLeft = state.leftId === layer.id;
    const isRight = state.rightId === layer.id;

    return (
      <div
        key={layer.id}
        data-testid={`prototype-layer-${layer.id}`}
        data-origin={layer.origin}
        data-visible={layer.visible}
        data-pinned={layer.pinned}
        data-selected={selected}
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
          "group flex min-w-0 items-center gap-1.5 rounded-sp-sm border px-2 py-1.5 transition-colors",
          selected
            ? "border-sp-accent/50 bg-sp-card shadow-sm"
            : "border-transparent hover:border-sp-line/70 hover:bg-sp-hover/50",
          dragOverId === layer.id && "border-t-2 border-t-sp-accent bg-sp-accent/5",
        )}
      >
        <span
          className={cn(
            "inline-flex h-5 w-3.5 shrink-0 items-center justify-center text-sp-text-muted",
            layer.reorderable ? "cursor-grab active:cursor-grabbing" : "opacity-25",
          )}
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
            "inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-sp-sm hover:bg-sp-hover cursor-pointer",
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
          onClick={() => props.onSelect(layer.id)}
          aria-label={`选中 ${layer.title}`}
          aria-current={selected ? "true" : undefined}
          className="min-w-0 flex-1 text-left cursor-pointer"
        >
          <div className="flex items-center gap-1">
            <span
              className={cn(
                "truncate text-xs font-medium",
                !layer.visible && "text-sp-text-muted line-through",
              )}
              title={layer.title}
            >
              {layer.title}
            </span>
          </div>
          <div className="mt-0.5 flex items-center gap-1 text-[10px] text-sp-text-muted">
            <span>{ORIGIN_BADGE_LABEL[layer.origin]}</span>
            <span>·</span>
            <span className="tabular-nums">{Math.round(layer.opacity * 100)}%</span>
            {isLeft && <span className="rounded bg-sp-accent-fill px-1 text-sp-accent-ink">L</span>}
            {isRight && <span className="rounded bg-sp-accent-fill px-1 text-sp-accent-ink">R</span>}
            {layer.persistence === "ephemeral" && layer.pinned && (
              <Pin className="h-2.5 w-2.5 text-sp-accent" aria-label="已固定" />
            )}
          </div>
        </button>

        <button
          type="button"
          onClick={() => props.onFocus(layer)}
          aria-label={`缩放到 ${layer.title}`}
          title="缩放到图层范围"
          className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer"
        >
          <LocateFixed className="h-3 w-3" />
        </button>
      </div>
    );
  };

  return (
    <aside
      id={props.panelId}
      aria-label="GIS 图层面板（变体 B：左浮分组抽屉）"
      data-testid="gis-layer-prototype"
      data-variant="dock"
      {...props.stopMapEvents}
      className="pointer-events-auto absolute bottom-3 left-3 top-3 z-[840] flex max-h-[calc(100%-1.5rem)] w-[340px] flex-col overflow-hidden rounded-sp-lg border border-sp-line bg-sp-surface/95 text-sp-text shadow-modal backdrop-blur-md"
    >
      {/* Header */}
      <header className="shrink-0 border-b border-sp-line bg-sp-card/90 px-3 py-2">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-1.5">
            <Layers3 className="h-4 w-4 shrink-0 text-sp-accent" />
            <h2 className="truncate text-xs font-semibold">图层管理</h2>
            <span className="rounded-full bg-sp-surface px-1.5 py-0.5 text-[10px] tabular-nums text-sp-text-muted">
              {props.visibleCount}/{state.layers.length}
            </span>
          </div>
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={props.onClearEphemeral}
              disabled={props.ephemeralUnpinnedCount === 0}
              aria-label="清空临时图层"
              title="清空未固定的临时图层"
              className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 text-[11px] text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-40 cursor-pointer"
            >
              <Eraser className="h-3 w-3" /> 清空
            </button>
            <button
              type="button"
              onClick={() => props.onVariantChange("popover")}
              aria-label="切换至变体 A"
              title="切换至变体 A：右悬浮叠层栈"
              className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 text-[11px] text-sp-accent hover:bg-sp-hover cursor-pointer"
            >
              <PanelRight className="h-3 w-3" /> 变体 A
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
        </div>

        {/* Scope Filter Tabs */}
        <div className="mt-2 grid grid-cols-4 gap-1 rounded-sp-sm bg-sp-canvas p-0.5 text-[11px]" role="tablist" aria-label="图层分组筛选">
          {(
            [
              { id: "all", label: "全部" },
              { id: "overlay", label: "叠加层" },
              { id: "vector", label: "矢量" },
              { id: "basemap", label: "底图" },
            ] as const
          ).map((tab) => (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={activeTab === tab.id}
              onClick={() => setActiveTab(tab.id)}
              className={cn(
                "rounded-sp-sm py-1 text-center font-medium transition-colors cursor-pointer",
                activeTab === tab.id
                  ? "bg-sp-surface text-sp-text shadow-sm"
                  : "text-sp-text-secondary hover:text-sp-text",
              )}
            >
              {tab.label}
            </button>
          ))}
        </div>
      </header>

      {/* Main Content: Either Grouped Layer List OR Basemap Grid */}
      {activeTab === "basemap" ? (
        <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-3" data-testid="dock-basemap-panel">
          <div>
            <p className="mb-2 text-[11px] font-medium text-sp-text-secondary">底图源</p>
            <div className="grid grid-cols-2 gap-1.5" role="radiogroup" aria-label="底图切换">
              {PROTOTYPE_BASEMAP_OPTIONS.map((opt) => {
                const active = props.basemapKey === opt.key;
                return (
                  <button
                    key={opt.key}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    onClick={() => props.onBasemapChange(opt.key)}
                    className={cn(
                      "flex items-center justify-between gap-1.5 rounded-sp-md border px-2.5 py-2 text-left text-xs transition-colors cursor-pointer",
                      active
                        ? "border-sp-accent bg-sp-accent/10 font-medium text-sp-text"
                        : "border-sp-line bg-sp-card text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                    )}
                  >
                    <span className="truncate">{opt.label}</span>
                    {active && <Check className="h-3.5 w-3.5 shrink-0 text-sp-accent" />}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="space-y-2 border-t border-sp-line pt-3">
            <p className="text-[11px] font-medium text-sp-text-secondary">注记与三维地形</p>
            <div className="flex items-center justify-between rounded-sp-md border border-sp-line bg-sp-card px-2.5 py-2">
              <div className="min-w-0">
                <p className="flex items-center gap-1.5 text-xs font-medium text-sp-text">
                  <Tag className="h-3.5 w-3.5 text-sp-text-secondary" /> 天地图地名注记
                </p>
                <p className="mt-0.5 text-[10px] text-sp-text-muted">
                  {props.hasTiandituToken ? "已配置天地图 Token" : "未配置 Token 时仅作偏好记录"}
                </p>
              </div>
              <button
                type="button"
                role="switch"
                aria-label="天地图地名注记"
                aria-checked={props.placeLabelsEnabled}
                onClick={props.onTogglePlaceLabels}
                className={cn(
                  "rounded-full border px-2.5 py-0.5 text-[11px] font-medium transition-colors cursor-pointer",
                  props.placeLabelsEnabled
                    ? "border-sp-accent bg-sp-accent-fill text-sp-accent-ink"
                    : "border-sp-line bg-sp-surface text-sp-text-secondary",
                )}
              >
                {props.placeLabelsEnabled ? "开启" : "关闭"}
              </button>
            </div>

            <div className="flex items-center justify-between rounded-sp-md border border-sp-line bg-sp-card px-2.5 py-2">
              <div className="min-w-0">
                <p className="flex items-center gap-1.5 text-xs font-medium text-sp-text">
                  <Mountain className="h-3.5 w-3.5 text-sp-text-secondary" /> 3D 球面地形起伏
                </p>
                <p className="mt-0.5 text-[10px] text-sp-text-muted">切换至 3D 球面模式时生效</p>
              </div>
              <button
                type="button"
                role="switch"
                aria-label="3D 地形"
                aria-checked={props.terrainEnabled}
                onClick={props.onToggleTerrain}
                className={cn(
                  "rounded-full border px-2.5 py-0.5 text-[11px] font-medium transition-colors cursor-pointer",
                  props.terrainEnabled
                    ? "border-sp-accent bg-sp-accent-fill text-sp-accent-ink"
                    : "border-sp-line bg-sp-surface text-sp-text-secondary",
                )}
              >
                {props.terrainEnabled ? "开启" : "关闭"}
              </button>
            </div>
          </div>
        </div>
      ) : (
        <>
          <div className="min-h-0 flex-1 space-y-2.5 overflow-y-auto p-2.5" role="list" aria-label="图层列表">
            {visibleGroups.map((group) => {
              const groupLayers = state.layers.filter((layer) => layer.group === group);
              return (
                <section key={group} data-testid={`layer-group-${group}`} className="space-y-1">
                  <div className="flex items-center justify-between px-1">
                    <span className="text-[11px] font-medium text-sp-text-secondary">
                      {GROUP_META[group].title} ({groupLayers.length})
                    </span>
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
                  {groupLayers.length === 0 ? (
                    <p className="rounded-sp-sm border border-dashed border-sp-line px-2.5 py-2 text-[11px] leading-4 text-sp-text-muted">
                      {GROUP_META[group].emptyHint}
                    </p>
                  ) : (
                    <div className="space-y-1">{groupLayers.map(renderScannableRow)}</div>
                  )}
                </section>
              );
            })}
          </div>

          {/* Dedicated Fixed Bottom Active-Layer Inspector */}
          <footer
            data-testid="dock-layer-inspector"
            className="shrink-0 space-y-2 border-t border-sp-line bg-sp-card/95 p-3"
          >
            {selectedLayer ? (
              <>
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0">
                    <div className="flex items-center gap-1.5">
                      <span className="truncate text-xs font-semibold text-sp-text" title={selectedLayer.title}>
                        {selectedLayer.title}
                      </span>
                      <span className="shrink-0 rounded border border-sp-line bg-sp-surface px-1 py-0.5 text-[10px] text-sp-text-muted">
                        {PERSISTENCE_LABEL[selectedLayer.persistence]}
                      </span>
                    </div>
                    <p className="mt-0.5 truncate text-[11px] text-sp-text-muted" title={selectedLayer.subtitle}>
                      {selectedLayer.subtitle}
                    </p>
                  </div>
                  <div className="flex shrink-0 items-center gap-1 text-[10px] text-sp-text-muted">
                    <span className="inline-flex items-center gap-0.5 rounded bg-sp-surface px-1 py-0.5">
                      <MapIcon className="h-2.5 w-2.5" /> 2D
                    </span>
                    <span
                      className={cn(
                        "inline-flex items-center gap-0.5 rounded bg-sp-surface px-1 py-0.5",
                        !selectedLayer.capabilities.globe && "opacity-40 line-through",
                      )}
                    >
                      <Globe2 className="h-2.5 w-2.5" /> 3D
                    </span>
                  </div>
                </div>

                {selectedLayer.status === "error" && (
                  <div className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-danger-text/30 bg-sp-danger-bg/60 px-2 py-1 text-[11px] text-sp-danger-text">
                    <span className="min-w-0 truncate">{selectedLayer.errorMessage || "图层加载失败"}</span>
                    <button
                      type="button"
                      onClick={() => props.onRetryLayer(selectedLayer.id)}
                      className="inline-flex shrink-0 items-center gap-1 rounded-sp-sm border border-sp-danger-text/30 bg-sp-surface px-1.5 py-0.5 text-[11px] text-sp-text hover:bg-sp-hover cursor-pointer"
                    >
                      <RefreshCw className="h-3 w-3" /> 重试
                    </button>
                  </div>
                )}

                <div className="flex items-center gap-2">
                  <label htmlFor={`${props.panelId}-inspector-opacity`} className="text-[11px] text-sp-text-secondary">
                    透明度
                  </label>
                  <input
                    id={`${props.panelId}-inspector-opacity`}
                    type="range"
                    min="0"
                    max="100"
                    value={Math.round(selectedLayer.opacity * 100)}
                    onChange={(event) =>
                      props.onChangeOpacity(selectedLayer, Number(event.target.value) / 100)
                    }
                    className="min-w-0 flex-1 accent-[var(--sp-accent)]"
                  />
                  <output className="w-8 text-right text-[11px] tabular-nums text-sp-text-secondary">
                    {Math.round(selectedLayer.opacity * 100)}%
                  </output>
                </div>

                <div className="flex flex-wrap items-center gap-1.5">
                  {selectedLayer.reorderable && (
                    <>
                      <button
                        type="button"
                        disabled={!canSelectedMoveUp}
                        onClick={() => props.onMove(selectedLayer.id, -1)}
                        aria-label={`上移 ${selectedLayer.title}`}
                        className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-[11px] hover:bg-sp-hover disabled:opacity-40 cursor-pointer"
                      >
                        <ArrowUp className="h-3 w-3" /> 上移
                      </button>
                      <button
                        type="button"
                        disabled={!canSelectedMoveDown}
                        onClick={() => props.onMove(selectedLayer.id, 1)}
                        aria-label={`下移 ${selectedLayer.title}`}
                        className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-[11px] hover:bg-sp-hover disabled:opacity-40 cursor-pointer"
                      >
                        <ArrowDown className="h-3 w-3" /> 下移
                      </button>
                    </>
                  )}

                  {selectedLayer.persistence === "ephemeral" && (
                    <button
                      type="button"
                      onClick={() => props.onTogglePin(selectedLayer)}
                      aria-label={`${selectedLayer.pinned ? "取消固定" : "固定"} ${selectedLayer.title}`}
                      aria-pressed={selectedLayer.pinned}
                      className={cn(
                        "inline-flex h-6 items-center gap-1 rounded-sp-sm border px-2 text-[11px] cursor-pointer",
                        selectedLayer.pinned
                          ? "border-sp-accent/50 bg-sp-accent/10 text-sp-accent"
                          : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover",
                      )}
                    >
                      {selectedLayer.pinned ? <Pin className="h-3 w-3" /> : <PinOff className="h-3 w-3" />}
                      {selectedLayer.pinned ? "已固定" : "固定"}
                    </button>
                  )}

                  {selectedLayer.swipeEligible && (
                    <div className="inline-flex items-center overflow-hidden rounded-sp-sm border border-sp-line bg-sp-surface text-[11px]">
                      <button
                        type="button"
                        aria-label={`${selectedLayer.title} 设为卷帘左`}
                        aria-pressed={state.leftId === selectedLayer.id}
                        onClick={() =>
                          props.onAssignSwipe("left", state.leftId === selectedLayer.id ? null : selectedLayer.id)
                        }
                        className={cn(
                          "h-6 px-2 font-medium cursor-pointer",
                          state.leftId === selectedLayer.id
                            ? "bg-sp-accent-fill text-sp-accent-ink"
                            : "text-sp-text-secondary hover:bg-sp-hover",
                        )}
                      >
                        L
                      </button>
                      <button
                        type="button"
                        aria-label={`${selectedLayer.title} 设为卷帘右`}
                        aria-pressed={state.rightId === selectedLayer.id}
                        onClick={() =>
                          props.onAssignSwipe("right", state.rightId === selectedLayer.id ? null : selectedLayer.id)
                        }
                        className={cn(
                          "h-6 border-l border-sp-line px-2 font-medium cursor-pointer",
                          state.rightId === selectedLayer.id
                            ? "bg-sp-accent-fill text-sp-accent-ink"
                            : "text-sp-text-secondary hover:bg-sp-hover",
                        )}
                      >
                        R
                      </button>
                    </div>
                  )}

                  {selectedLayer.removable && (
                    <button
                      type="button"
                      onClick={() => props.onRemove(selectedLayer)}
                      aria-label={`移除 ${selectedLayer.title}`}
                      className="ml-auto inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-[11px] text-sp-danger-text hover:bg-sp-hover cursor-pointer"
                    >
                      <Trash2 className="h-3 w-3" /> 移除
                    </button>
                  )}
                </div>

                {hasAnySwipe && (
                  <div
                    data-testid="prototype-swipe-bar"
                    className="space-y-1 rounded-sp-sm border border-sp-accent/30 bg-sp-accent/5 px-2 py-1.5 text-[11px]"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="truncate text-sp-text">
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

                <LayerLegendPreview layer={selectedLayer} />
              </>
            ) : (
              <p className="text-xs text-sp-text-muted">选择一个图层以调整透明度、排序或卷帘。</p>
            )}

            {state.notice && (
              <p role="status" data-testid="prototype-layer-notice" className="truncate text-[11px] text-sp-accent">
                {state.notice}
              </p>
            )}
          </footer>
        </>
      )}
    </aside>
  );
}
