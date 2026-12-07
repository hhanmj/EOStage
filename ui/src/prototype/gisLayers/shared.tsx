import type React from "react";
import type { MapLayerKey } from "@/components/WorkbenchMap";
import type {
  LayerGroup,
  LayerOrigin,
  LayerPersistence,
  PrototypeLayer,
  PrototypeLayerState,
  PrototypeVariant,
} from "./model";

export const ORIGIN_BADGE_LABEL: Record<LayerOrigin, string> = {
  workbench: "工作台",
  aoi: "AOI",
  preview: "快视",
  geodata: "DEM",
  local: "本地",
  agent: "对话同步",
  gee: "GEE",
  mock: "示例",
};

export const PERSISTENCE_LABEL: Record<LayerPersistence, string> = {
  system: "系统",
  ephemeral: "临时",
  persistent: "持久",
};

export const GROUP_META: Record<LayerGroup, { title: string; emptyHint: string }> = {
  overlay: {
    title: "分析与影像叠加",
    emptyHint: "暂无叠加图层，可在左侧检索预览、导入本地成果或运行 GEE 分析后查看",
  },
  vector: {
    title: "矢量与工作区范围",
    emptyHint: "当前工作区暂无 AOI 或场景足迹",
  },
};

export interface VariantPanelViewProps {
  panelId: string;
  variant: PrototypeVariant;
  state: PrototypeLayerState;
  visibleCount: number;
  ephemeralUnpinnedCount: number;
  basemapKey: MapLayerKey;
  onBasemapChange: (key: MapLayerKey) => void;
  placeLabelsEnabled: boolean;
  onTogglePlaceLabels: () => void;
  terrainEnabled: boolean;
  onToggleTerrain: () => void;
  hasTiandituToken: boolean;
  onCollapse: () => void;
  onVariantChange: (variant: PrototypeVariant) => void;
  onSelect: (id: string) => void;
  onExpand: (id: string | null) => void;
  onToggleVisible: (layer: PrototypeLayer) => void;
  onChangeOpacity: (layer: PrototypeLayer, opacity: number) => void;
  onTogglePin: (layer: PrototypeLayer) => void;
  onMove: (id: string, direction: -1 | 1) => void;
  onReorder: (fromId: string, toId: string) => void;
  onFocus: (layer: PrototypeLayer) => void;
  onRemove: (layer: PrototypeLayer) => void;
  onClearEphemeral: () => void;
  onRetryLayer: (id: string) => void;
  onAssignSwipe: (side: "left" | "right", id: string | null) => void;
  onSwipePosition: (position: number) => void;
  onClearSwipe: () => void;
  onAddMock: () => void;
  stopMapEvents: Record<string, (event: React.SyntheticEvent) => void>;
}

export function LayerLegendPreview({ layer }: { layer: PrototypeLayer }) {
  if (layer.continuousLegend) {
    const { min, max, unit, palette } = layer.continuousLegend;
    const gradient = `linear-gradient(90deg, ${palette.join(", ")})`;
    return (
      <div data-testid="prototype-legend" className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1.5">
        <div className="mb-1 flex items-center justify-between text-[11px] text-sp-text-secondary">
          <span>连续色带{unit ? ` · ${unit}` : ""}</span>
          <span className="tabular-nums text-sp-text-muted">{Math.round(layer.opacity * 100)}%</span>
        </div>
        <div
          className="h-2 w-full rounded-full border border-sp-line/60"
          style={{ background: gradient, opacity: Math.max(0.15, layer.opacity) }}
        />
        <div className="mt-1 flex items-center justify-between text-[10px] tabular-nums text-sp-text-muted">
          <span>{min}</span>
          <span>{max}</span>
        </div>
      </div>
    );
  }

  return (
    <div data-testid="prototype-legend" className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1.5">
      <div className="mb-1 flex items-center justify-between text-[11px] text-sp-text-secondary">
        <span>图例</span>
        <span className="tabular-nums text-sp-text-muted">{Math.round(layer.opacity * 100)}%</span>
      </div>
      <div className="flex flex-wrap gap-x-3 gap-y-1">
        {layer.legend.map((item) => (
          <span key={`${item.label}-${item.color}`} className="inline-flex items-center gap-1 text-[11px] text-sp-text">
            <span
              className="h-2 w-2 rounded-full"
              style={{ background: item.color, opacity: Math.max(0.2, layer.opacity) }}
            />
            {item.label}
          </span>
        ))}
      </div>
    </div>
  );
}
