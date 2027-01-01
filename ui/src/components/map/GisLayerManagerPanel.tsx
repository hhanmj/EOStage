import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  ChevronDown,
  Crosshair,
  Download,
  Eraser,
  Eye,
  EyeOff,
  FolderOpen,
  Globe2,
  GripVertical,
  Layers,
  Layers3,
  Loader2,
  LocateFixed,
  Map as MapIcon,
  MapPinned,
  Maximize2,
  Palette,
  PencilRuler,
  Pin,
  PinOff,
  Trash2,
  X,
} from "lucide-react";
import {
  FloatingMapCard,
  type FloatingMapCardAnchor,
  type FloatingMapCardInsets,
} from "@/components/desktop/FloatingMapCard";
import type {
  Bbox,
  ExportWorkbenchVectorResult,
  SpatialVectorExportFormat,
} from "@/lib/bridge";
import { useI18n } from "@/i18n";
import { splitFilenameMiddle } from "@/lib/filenameTruncate";
import {
  GEE_PALETTE_PRESETS,
  geeRestyleLayer,
  resolveSessionIdFromWorkspaceId,
} from "@/lib/geeCloudSuiteClient";
import {
  bboxTupleToLike,
  formatCleanSwipeLayerTitle,
  formatFileFormatBadge,
  getUnifiedLayerGeoJson,
  isUnifiedLayerRaster,
  isUnifiedLayerSwipeRenderable,
  isValidBboxTuple,
  UNIFIED_LAYER_GROUP_LABEL_KEYS,
  UNIFIED_LAYER_ORIGIN_LABEL_KEYS,
} from "@/lib/mapLayers/layerInputHelpers";
import { unifiedMapLayerStore } from "@/lib/mapLayers/unifiedMapLayerStore";
import { useUnifiedMapLayerWorkspace } from "@/lib/mapLayers/useUnifiedMapLayerStore";
import {
  canReorderLayers,
  groupLayersForPanel,
  isLayerEffectivelyVisible,
} from "@/lib/mapLayers/unifiedZOrder";
import type {
  LayerGroupId,
  LayerOrigin,
  MapWorkspaceId,
  UnifiedMapLayer,
} from "@/lib/mapLayers/unifiedTypes";
import { cn } from "@/lib/utils";
import {
  buildContinuousLegendVisual,
  formatColorbarTickValue,
  normalizePaletteColor,
  stripStaticDemReducerSuffix,
} from "./RasterColorbarLegendCard";

export interface GisLayerManagerPanelProps {
  workspaceId: MapWorkspaceId;
  footer?: ReactNode;
  extraHeaderActions?: ReactNode;
  footerSummary?: { basemapLabel: string; labelsLabel: string };
  swipeSupported?: boolean;
  onFocusBounds?: (bbox: Bbox) => void;
  onSetLayerAsAoi?: (layer: UnifiedMapLayer) => void;
  probeModeActive?: boolean;
  onToggleProbeMode?: () => void;
  onToggleAgentLayer?: (agentLayerId: string) => void;
  onRemoveAgentLayer?: (agentLayerId: string) => void;
  onToggleGeodataVisible?: (visible: boolean) => void;
  onTogglePlaceLabels?: (visible: boolean) => void;
  onClearGeodataOverlay?: () => void;
  onClearLocalPmTiles?: () => void;
  onRemovePinnedPreview?: (sceneId: string) => void;
  canEditAoi?: boolean;
  editingVertices?: boolean;
  onToggleEditVertices?: () => void;
  hasColorbarLegend?: boolean;
  onExportVectorLayer?: (
    layer: UnifiedMapLayer,
    format: SpatialVectorExportFormat,
    features: Record<string, unknown>[],
  ) => Promise<ExportWorkbenchVectorResult>;
  onRevealExportedFile?: (path: string) => Promise<unknown> | void;
  defaultAnchor?: FloatingMapCardAnchor;
  insets?: FloatingMapCardInsets;
  safeInsets?: Partial<FloatingMapCardInsets>;
  collapsed?: boolean;
  defaultCollapsed?: boolean;
  onCollapsedChange?: (collapsed: boolean) => void;
  boundsContainerRef?: RefObject<HTMLElement | null>;
  surfaceRef?: RefObject<HTMLDivElement | null>;
  floatingClassName?: string;
  floatingStyle?: CSSProperties;
}

const SPATIAL_VECTOR_EXPORT_FORMATS = [
  { format: "geojson", labelKey: "panels.map.layerManagerExportFormatGeojson", ext: ".geojson" },
  { format: "kml", labelKey: "panels.map.layerManagerExportFormatKml", ext: ".kml" },
  { format: "kmz", labelKey: "panels.map.layerManagerExportFormatKmz", ext: ".kmz" },
  { format: "shp", labelKey: "panels.map.layerManagerExportFormatShp", ext: ".shp" },
] as const;

const BASE_GEOJSON_GEOMETRY_DEPTH: Record<string, number> = {
  Point: 0,
  MultiPoint: 1,
  LineString: 1,
  MultiLineString: 2,
  Polygon: 2,
  MultiPolygon: 3,
};

const MAX_EXPORT_FILENAME_STEM_BYTES = 96;

function truncateUtf8ByCodePoints(input: string, maxBytes: number): string {
  const encoder = new TextEncoder();
  let out = "";
  let byteCount = 0;
  for (const ch of Array.from(input)) {
    const chBytes = encoder.encode(ch).length;
    if (byteCount + chBytes > maxBytes) break;
    out += ch;
    byteCount += chBytes;
  }
  return out;
}

export function deriveVectorExportFilenameStem(title: string): string {
  const stripped = title
    .trim()
    .replace(/\.(geojson|json|kml|kmz|shp|zip)$/i, "")
    .replace(/[\\/:*?"<>|\s]+/g, "_")
    .replace(/^[_.-]+|[_.-]+$/g, "");
  const bounded = truncateUtf8ByCodePoints(stripped, MAX_EXPORT_FILENAME_STEM_BYTES).replace(
    /[_.-]+$/g,
    "",
  );
  return bounded.length > 0 ? bounded : "layer_export";
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function hasValidCoordinatesAtDepth(value: unknown, depth: number): boolean {
  if (!Array.isArray(value) || value.length === 0) return false;
  if (depth === 0) {
    return (
      value.length >= 2 &&
      typeof value[0] === "number" &&
      Number.isFinite(value[0]) &&
      typeof value[1] === "number" &&
      Number.isFinite(value[1])
    );
  }
  return value.every((child) => hasValidCoordinatesAtDepth(child, depth - 1));
}

function flattenExportableBaseGeometries(
  geometry: unknown,
  nestingDepth = 0,
): Record<string, unknown>[] {
  if (nestingDepth > 16 || !isPlainRecord(geometry)) return [];
  const geomType = typeof geometry.type === "string" ? geometry.type : "";
  if (geomType === "GeometryCollection") {
    if (!Array.isArray(geometry.geometries)) return [];
    const flattened: Record<string, unknown>[] = [];
    for (const child of geometry.geometries) {
      flattened.push(...flattenExportableBaseGeometries(child, nestingDepth + 1));
    }
    return flattened;
  }
  const coordDepth = BASE_GEOJSON_GEOMETRY_DEPTH[geomType];
  if (coordDepth === undefined) return [];
  if (!hasValidCoordinatesAtDepth(geometry.coordinates, coordDepth)) return [];
  return [geometry];
}

export function buildExportableVectorFeatures(
  layer: UnifiedMapLayer,
): Record<string, unknown>[] {
  const rawGeojson = getUnifiedLayerGeoJson(layer);
  const baseProps: Record<string, unknown> = { name: layer.title };
  if (layer.subtitle) baseProps.subtitle = layer.subtitle;
  if (layer.origin === "aoi_boundary") baseProps.source = "working_aoi";

  if (isPlainRecord(rawGeojson)) {
    const rawType = typeof rawGeojson.type === "string" ? rawGeojson.type : "";
    if (rawType === "FeatureCollection" && Array.isArray(rawGeojson.features)) {
      const features: Record<string, unknown>[] = [];
      for (const item of rawGeojson.features) {
        if (!isPlainRecord(item) || !isPlainRecord(item.geometry)) continue;
        const existingProps = isPlainRecord(item.properties) ? item.properties : {};
        const mergedProps = existingProps.name
          ? existingProps
          : { ...baseProps, ...existingProps };
        for (const baseGeom of flattenExportableBaseGeometries(item.geometry)) {
          features.push({
            type: "Feature",
            properties: mergedProps,
            geometry: baseGeom,
          });
        }
      }
      if (features.length > 0) return features;
    } else if (rawType === "Feature" && isPlainRecord(rawGeojson.geometry)) {
      const existingProps = isPlainRecord(rawGeojson.properties) ? rawGeojson.properties : {};
      const mergedProps = existingProps.name
        ? existingProps
        : { ...baseProps, ...existingProps };
      const flattened = flattenExportableBaseGeometries(rawGeojson.geometry).map((baseGeom) => ({
        type: "Feature",
        properties: mergedProps,
        geometry: baseGeom,
      }));
      if (flattened.length > 0) return flattened;
    } else {
      const flattened = flattenExportableBaseGeometries(rawGeojson).map((baseGeom) => ({
        type: "Feature",
        properties: baseProps,
        geometry: baseGeom,
      }));
      if (flattened.length > 0) return flattened;
    }
  }

  if (layer.origin === "aoi_boundary" && isValidBboxTuple(layer.bbox)) {
    const [west, south, east, north] = layer.bbox;
    return [
      {
        type: "Feature",
        properties: {
          ...baseProps,
          bbox: [west, south, east, north],
        },
        geometry: {
          type: "Polygon",
          coordinates: [
            [
              [west, south],
              [east, south],
              [east, north],
              [west, north],
              [west, south],
            ],
          ],
        },
      },
    ];
  }

  return [];
}

export function isVectorLayerExportable(layer: UnifiedMapLayer): boolean {
  if (layer.origin === "search_footprint" || layer.origin === "xyz_basemap") return false;
  if (layer.renderKind !== "geojson_vector" && layer.renderKind !== "aoi_outline") return false;
  return buildExportableVectorFeatures(layer).length > 0;
}

function localizeLayerSubtitle(
  layer: UnifiedMapLayer,
  t: (key: import("@/i18n").MessageKey) => string,
): string {
  const raw = (layer.subtitle ?? "").trim();
  if (!raw) {
    if (layer.origin === "local_file") {
      if (layer.renderKind === "geojson_vector") {
        return t("panels.map.layerManagerKindLocalVector");
      }
      if (layer.renderKind === "cog_image" || layer.renderKind === "xyz_tile") {
        return t("panels.map.layerManagerKindLocalRaster");
      }
    }
    return t(UNIFIED_LAYER_ORIGIN_LABEL_KEYS[layer.origin]);
  }
  switch (raw) {
    case "local_vector":
      return t("panels.map.layerManagerKindLocalVector");
    case "local_raster":
      return t("panels.map.layerManagerKindLocalRaster");
    case "local_file":
      return t("panels.map.layerManagerKindLocalFile");
    case "geo_compute":
      return t("panels.map.layerManagerKindGeoCompute");
    case "geo_vector":
      return t("panels.map.layerManagerKindGeoVector");
    case "gee_cloud":
      return t("panels.map.layerManagerKindGeeCloud");
    case "gee_raster":
      return t("panels.map.layerManagerKindGeeRaster");
    case "gee_vector":
      return t("panels.map.layerManagerKindGeeVector");
    case "catalog_overlay":
      return t("panels.map.layerManagerKindCatalogOverlay");
    case "insar_deck":
    case "insar_product":
      return t("panels.map.layerManagerKindInsarDeck");
    case "dem_geodata":
    case "dem_elevation":
      return t("panels.map.layerManagerKindDemGeodata");
    case "external_raster":
      return t("panels.map.layerManagerKindExternalRaster");
    case "external_vector":
      return t("panels.map.layerManagerKindExternalVector");
    case "scene_footprint":
      return t("panels.map.layerManagerKindSceneFootprint");
    case "agent_synced":
      return t("panels.map.layerManagerKindAgentSynced");
    default:
      if (/^[a-z0-9]+(_[a-z0-9]+)+$/.test(raw)) {
        return t(UNIFIED_LAYER_ORIGIN_LABEL_KEYS[layer.origin]);
      }
      return raw;
  }
}

function originBadgeToneClass(origin: LayerOrigin): string {
  switch (origin) {
    case "local_file":
      return "border-sp-token-aoi-border bg-sp-token-aoi-bg text-sp-token-aoi-ink";
    case "geo_compute":
      return "border-sp-token-skill-border bg-sp-token-skill-bg text-sp-token-skill-ink";
    case "open_science":
    case "search_footprint":
      return "border-sp-token-dataset-border bg-sp-token-dataset-bg text-sp-token-dataset-ink";
    case "gee_cloud":
    case "insar_product":
      return "border-sp-accent/35 bg-sp-accent/15 text-sp-accent";
    case "aoi_boundary":
    case "xyz_basemap":
      return "border-sp-line bg-sp-canvas text-sp-text-muted";
  }
}

function resolveLayerSwatchColor(layer: UnifiedMapLayer): string | null {
  if (layer.style.strokeColor) return layer.style.strokeColor;
  if (layer.style.fillColor) return layer.style.fillColor;
  const entryColor = layer.style.legend?.entries?.[0]?.color;
  if (typeof entryColor === "string" && entryColor.trim().length > 0) {
    return normalizePaletteColor(entryColor);
  }
  const palette = layer.style.legend?.palette;
  if (Array.isArray(palette) && palette.length > 0) {
    const lastValid = [...palette]
      .reverse()
      .find((entry) => typeof entry === "string" && entry.trim().length > 0);
    if (lastValid) return normalizePaletteColor(lastValid);
  }
  return null;
}

function LayerLegendStrip({
  layer,
  legendLabel,
  continuousLabel,
  suppressContinuous,
}: {
  layer: UnifiedMapLayer;
  legendLabel: string;
  continuousLabel: string;
  suppressContinuous?: boolean;
}) {
  const legend = layer.style.legend;
  if (!legend) return null;

  const hasContinuous =
    !suppressContinuous &&
    Array.isArray(legend.palette) &&
    legend.palette.length >= 2 &&
    legend.palette.every((c) => typeof c === "string" && c.trim().length > 0) &&
    typeof legend.min === "number" &&
    Number.isFinite(legend.min) &&
    typeof legend.max === "number" &&
    Number.isFinite(legend.max);

  if (hasContinuous) {
    const visual = buildContinuousLegendVisual({
      palette: legend.palette!.map((c) => normalizePaletteColor(c)),
      min: legend.min!,
      max: legend.max!,
      colormapId: layer.style.colormapId ?? null,
      zeroAnchored: legend.zeroAnchored,
    });
    return (
      <div
        data-testid="gis-layer-legend"
        className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1.5"
      >
        <div className="mb-1 flex items-center justify-between text-xs text-sp-text-secondary">
          <span>
            {legend.title || continuousLabel}
            {legend.unit ? ` · ${legend.unit}` : ""}
          </span>
          <span className="tabular-nums text-sp-text-muted">
            {Math.round(layer.style.opacity * 100)}%
          </span>
        </div>
        <div
          data-testid="gis-layer-legend-gradient"
          data-zero-pct={visual.zeroPct !== null ? visual.zeroPct.toFixed(2) : undefined}
          className="relative h-2 w-full rounded-full border border-sp-line/60"
          style={{
            background: visual.gradientCss,
            opacity: Math.max(0.15, layer.style.opacity),
          }}
        >
          {visual.isZeroAnchored && visual.zeroPct !== null && (
            <span
              data-testid="gis-layer-legend-zero-marker"
              className="pointer-events-none absolute top-0 bottom-0 w-px bg-sp-text/75"
              style={{ left: `${visual.zeroPct}%` }}
            />
          )}
        </div>
        <div className="relative mt-1 flex items-center justify-between text-xs tabular-nums text-sp-text-muted">
          <span>{legend.minLabel ?? formatColorbarTickValue(legend.min!)}</span>
          {visual.isZeroAnchored &&
            visual.zeroPct !== null &&
            visual.zeroPct >= 10 &&
            visual.zeroPct <= 90 && (
              <span
                data-testid="gis-layer-legend-zero-tick"
                className="absolute top-0 -translate-x-1/2"
                style={{ left: `${visual.zeroPct}%` }}
              >
                0
              </span>
            )}
          <span>{legend.maxLabel ?? formatColorbarTickValue(legend.max!)}</span>
        </div>
      </div>
    );
  }

  if (!legend.entries || legend.entries.length === 0) return null;
  return (
    <div
      data-testid="gis-layer-legend"
      className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1.5"
    >
      <div className="mb-1 flex items-center justify-between text-xs text-sp-text-secondary">
        <span>{legend.title || legendLabel}</span>
        <span className="tabular-nums text-sp-text-muted">
          {Math.round(layer.style.opacity * 100)}%
        </span>
      </div>
      <div className="flex flex-wrap gap-x-3 gap-y-1">
        {legend.entries.map((item) => (
          <span
            key={`${item.label}-${item.color}`}
            className="inline-flex items-center gap-1 text-xs text-sp-text"
          >
            <span
              className="h-2.5 w-2.5 shrink-0 rounded-full border border-sp-line/70"
              style={{
                background: item.color,
                opacity: Math.max(0.2, layer.style.opacity),
              }}
            />
            {item.label}
          </span>
        ))}
      </div>
    </div>
  );
}

/**
 * Unified workspace-scoped GIS Layer Manager subscribed exclusively to
 * `unifiedMapLayerStore`. Renders the canonical 6-group stack with distinct
 * origin badges for all 8 `LayerOrigin` types, unified style/opacity/blend/
 * colormap/stretch controls, drag & accessible keyboard reorder within legal
 * anchor slots, cross-origin swipe assignment, and pending-reattach hints.
 */
export function GisLayerManagerPanel(props: GisLayerManagerPanelProps) {
  const { t } = useI18n();
  const panelId = useId();
  const workspace = useUnifiedMapLayerWorkspace(props.workspaceId);

  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [dragId, setDragId] = useState<string | null>(null);
  const [dragOverId, setDragOverId] = useState<string | null>(null);
  const [basemapOpen, setBasemapOpen] = useState(false);

  const [restyleOpenId, setRestyleOpenId] = useState<string | null>(null);
  const [restyleMin, setRestyleMin] = useState("");
  const [restyleMax, setRestyleMax] = useState("");
  const [restylePalette, setRestylePalette] = useState<string[]>([]);
  const [restyleBusyId, setRestyleBusyId] = useState<string | null>(null);
  const [restyleError, setRestyleError] = useState<string | null>(null);
  const restyleReqSeqRef = useRef(0);
  const restyleOpenIdRef = useRef<string | null>(null);
  restyleOpenIdRef.current = restyleOpenId;
  const sessionId = resolveSessionIdFromWorkspaceId(props.workspaceId);

  const [exportMenuLayerId, setExportMenuLayerId] = useState<string | null>(null);
  const [exportMenuPosition, setExportMenuPosition] = useState<{
    top?: number;
    bottom?: number;
    left: number;
    placement: "down" | "up";
  } | null>(null);
  const [exportBusyByLayerId, setExportBusyByLayerId] = useState<Record<string, boolean>>({});
  const [exportFeedbackByLayerId, setExportFeedbackByLayerId] = useState<
    Record<string, { ok: boolean; message: string; outputPath?: string }>
  >({});
  const exportMenuTriggerRef = useRef<HTMLButtonElement | null>(null);
  const exportMenuPortalRef = useRef<HTMLDivElement | null>(null);
  const exportBusyRef = useRef<Record<string, boolean>>({});
  const exportEpochRef = useRef(0);

  useEffect(() => {
    restyleReqSeqRef.current += 1;
    exportEpochRef.current += 1;
    exportBusyRef.current = {};
    setRestyleOpenId(null);
    setRestyleBusyId(null);
    setRestyleError(null);
    setExportMenuLayerId(null);
    setExportMenuPosition(null);
    setExportBusyByLayerId({});
    setExportFeedbackByLayerId({});
  }, [props.workspaceId]);

  const prevExportSigByLayerIdRef = useRef<Record<string, string>>({});
  useEffect(() => {
    const feedbackIds = Object.keys(exportFeedbackByLayerId);
    if (feedbackIds.length === 0) {
      prevExportSigByLayerIdRef.current = {};
      return;
    }
    const staleIds: string[] = [];
    const nextSigs: Record<string, string> = {};
    for (const id of feedbackIds) {
      const layer = workspace.layersById[id];
      if (!layer) {
        staleIds.push(id);
        continue;
      }
      let sig: string;
      try {
        sig = JSON.stringify({
          title: layer.title,
          subtitle: layer.subtitle ?? null,
          payload: layer.payload,
          bbox: layer.bbox ?? null,
        });
      } catch {
        sig = `${layer.updatedAt}`;
      }
      nextSigs[id] = sig;
      const prev = prevExportSigByLayerIdRef.current[id];
      if (prev !== undefined && prev !== sig) {
        staleIds.push(id);
      }
    }
    prevExportSigByLayerIdRef.current = nextSigs;
    if (staleIds.length > 0) {
      setExportFeedbackByLayerId((prev) => {
        const next = { ...prev };
        let changed = false;
        for (const id of staleIds) {
          if (id in next) {
            delete next[id];
            changed = true;
          }
        }
        return changed ? next : prev;
      });
    }
  }, [workspace.layersById, exportFeedbackByLayerId]);

  const orderedLayers = useMemo(() => {
    const out: UnifiedMapLayer[] = [];
    for (const id of workspace.orderedLayerIds) {
      const layer = workspace.layersById[id];
      if (!layer) continue;
      if (layer.metadata?.panelHidden === true) continue;
      if (layer.groupId === "basemap" && props.footer) continue;
      out.push(layer);
    }
    return out;
  }, [workspace.orderedLayerIds, workspace.layersById, props.footer]);

  const groupSections = useMemo(() => {
    return groupLayersForPanel(workspace, { includeEmpty: false })
      .map((section) => {
        const visibleLayers = section.layers.filter((l) => l.metadata?.panelHidden !== true);
        return { ...section, layers: visibleLayers };
      })
      .filter(
        (section) =>
          section.layers.length > 0 && !(section.groupId === "basemap" && props.footer),
      );
  }, [workspace, props.footer]);

  const hasMdowHillshade = useMemo(() => {
    return workspace.orderedLayerIds.some((id) => {
      const layer = workspace.layersById[id];
      return (
        layer?.renderKind === "hillshade_mdow" &&
        isLayerEffectivelyVisible(workspace, layer)
      );
    });
  }, [workspace]);

  const visibleCount = useMemo(
    () => orderedLayers.filter((layer) => isLayerEffectivelyVisible(workspace, layer)).length,
    [orderedLayers, workspace],
  );

  const removableUnpinnedCount = useMemo(
    () => orderedLayers.filter((layer) => layer.removable && !layer.pinned).length,
    [orderedLayers],
  );

  const swipeLeftLayer = workspace.swipe.leftLayerId
    ? workspace.layersById[workspace.swipe.leftLayerId] ?? null
    : null;
  const swipeRightLayer = workspace.swipe.rightLayerId
    ? workspace.layersById[workspace.swipe.rightLayerId] ?? null
    : null;
  const hasAnySwipe = Boolean(swipeLeftLayer || swipeRightLayer);
  const swipePct = Math.round(workspace.swipe.splitRatio * 100);

  const handleToggleVisible = useCallback(
    (layer: UnifiedMapLayer) => {
      const next = !layer.style.visible;
      unifiedMapLayerStore.setLayerVisibility(props.workspaceId, layer.id, next);
      if (layer.origin === "search_footprint" && layer.id.startsWith("agent:")) {
        props.onToggleAgentLayer?.(layer.id.slice("agent:".length));
      }
      if (layer.id === "geodata:active") {
        props.onToggleGeodataVisible?.(next);
      }
      if (layer.id === "system:place-labels") {
        props.onTogglePlaceLabels?.(next);
      }
    },
    [props],
  );

  const handleToggleGroupVisible = useCallback(
    (groupId: LayerGroupId, nextVisible: boolean) => {
      unifiedMapLayerStore.setGroupVisibility(props.workspaceId, groupId, nextVisible);
    },
    [props.workspaceId],
  );

  const handleToggleGroupCollapsed = useCallback(
    (groupId: LayerGroupId) => {
      unifiedMapLayerStore.toggleGroupCollapsed(props.workspaceId, groupId);
    },
    [props.workspaceId],
  );

  const handleOpacityChange = useCallback(
    (layer: UnifiedMapLayer, nextOpacity: number) => {
      unifiedMapLayerStore.setLayerOpacity(props.workspaceId, layer.id, nextOpacity);
    },
    [props.workspaceId],
  );

  const handleTogglePin = useCallback(
    (layer: UnifiedMapLayer) => {
      unifiedMapLayerStore.updateLayerMeta(props.workspaceId, layer.id, {
        pinned: !layer.pinned,
      });
    },
    [props.workspaceId],
  );

  const handleFocusLayer = useCallback(
    (layer: UnifiedMapLayer) => {
      const bbox = bboxTupleToLike(layer.bbox);
      if (!bbox) return;
      unifiedMapLayerStore.requestZoomToLayer(props.workspaceId, layer.id);
      props.onFocusBounds?.(bbox);
    },
    [props],
  );

  const handleRemoveLayer = useCallback(
    (layer: UnifiedMapLayer) => {
      unifiedMapLayerStore.removeLayer(props.workspaceId, layer.id);
      if (layer.id.startsWith("agent:")) {
        props.onRemoveAgentLayer?.(layer.id.slice("agent:".length));
      }
      if (layer.id === "geodata:active") {
        props.onClearGeodataOverlay?.();
      }
      if (layer.id === "local:pmtiles") {
        props.onClearLocalPmTiles?.();
      }
      if (layer.id.startsWith("preview:")) {
        const sceneId = layer.id.slice("preview:".length).split(":")[0] ?? "";
        if (sceneId) props.onRemovePinnedPreview?.(sceneId);
      }
      if (expandedId === layer.id) setExpandedId(null);
    },
    [expandedId, props],
  );

  const handleClearUnpinned = useCallback(() => {
    const removed = unifiedMapLayerStore.clearUnpinnedLayers(props.workspaceId);
    if (removed.includes("geodata:active")) {
      props.onClearGeodataOverlay?.();
    }
    if (removed.includes("local:pmtiles")) {
      props.onClearLocalPmTiles?.();
    }
    for (const id of removed) {
      if (!id.startsWith("preview:")) continue;
      const sceneId = id.slice("preview:".length).split(":")[0] ?? "";
      if (sceneId) props.onRemovePinnedPreview?.(sceneId);
    }
  }, [props]);

  const handleAssignSwipe = useCallback(
    (side: "left" | "right", layerId: string | null) => {
      const currentLeft = workspace.swipe.leftLayerId;
      const currentRight = workspace.swipe.rightLayerId;
      const nextLeft =
        side === "left"
          ? layerId
          : layerId && currentLeft === layerId
            ? null
            : currentLeft;
      const nextRight =
        side === "right"
          ? layerId
          : layerId && currentRight === layerId
            ? null
            : currentRight;
      unifiedMapLayerStore.setSwipeState(props.workspaceId, {
        leftLayerId: nextLeft,
        rightLayerId: nextRight,
        active: Boolean(nextLeft && nextRight && nextLeft !== nextRight),
      });
    },
    [props.workspaceId, workspace.swipe.leftLayerId, workspace.swipe.rightLayerId],
  );

  const handleMoveByDelta = useCallback(
    (layer: UnifiedMapLayer, delta: -1 | 1) => {
      unifiedMapLayerStore.moveLayerByDelta(props.workspaceId, layer.id, delta);
    },
    [props.workspaceId],
  );

  const handleDropOnLayer = useCallback(
    (sourceId: string, targetLayer: UnifiedMapLayer) => {
      const sourceLayer = workspace.layersById[sourceId];
      if (!sourceLayer || !canReorderLayers(sourceLayer, targetLayer)) return;
      const targetIndex = workspace.orderedLayerIds.indexOf(targetLayer.id);
      if (targetIndex < 0) return;
      unifiedMapLayerStore.reorderLayer(props.workspaceId, sourceId, targetIndex);
    },
    [props.workspaceId, workspace.layersById, workspace.orderedLayerIds],
  );

  const openRestyleFor = (layer: UnifiedMapLayer) => {
    const op = layer.provenance.operation;
    if (op === "before" || op === "after") return;
    if (restyleOpenId === layer.id) {
      setRestyleOpenId(null);
      setRestyleError(null);
      return;
    }
    setRestyleOpenId(layer.id);
    setRestyleMin(String(Number(layer.style.stretchVmin ?? 0).toFixed(2)));
    setRestyleMax(String(Number(layer.style.stretchVmax ?? 1).toFixed(2)));
    const existingPalette = layer.style.legend?.palette;
    setRestylePalette(
      Array.isArray(existingPalette) && existingPalette.length >= 2 ? [...existingPalette] : [],
    );
    setRestyleError(null);
  };

  const applyRestyle = async (layer: UnifiedMapLayer, paletteOverride?: string[]) => {
    const artifactId = layer.provenance.artifactId;
    if (!artifactId) return;
    const nextMin = Number.parseFloat(restyleMin.trim());
    const nextMax = Number.parseFloat(restyleMax.trim());
    if (!Number.isFinite(nextMin) || !Number.isFinite(nextMax) || nextMin >= nextMax) {
      setRestyleError(t("mapWorkbench.gee.restyleInvalidRange"));
      return;
    }
    const existingPalette = layer.style.legend?.palette;
    const isRgbComposite = !Array.isArray(existingPalette) || existingPalette.length < 2;
    const nextPalette = isRgbComposite ? [] : (paletteOverride ?? restylePalette);
    const reqSeq = ++restyleReqSeqRef.current;
    setRestyleBusyId(layer.id);
    setRestyleError(null);
    try {
      const res = await geeRestyleLayer({
        artifactId,
        sessionId,
        visMin: nextMin,
        visMax: nextMax,
        palette: nextPalette.length >= 2 ? nextPalette : undefined,
      });
      unifiedMapLayerStore.setLayerColormap(props.workspaceId, layer.id, {
        stretchVmin: res.vis_min,
        stretchVmax: res.vis_max,
      });
      unifiedMapLayerStore.updateLayerStyle(props.workspaceId, layer.id, {
        legend: {
          ...(layer.style.legend ?? {}),
          min: res.vis_min,
          max: res.vis_max,
          palette: res.palette,
        },
      });
      if (res.tile_url_template) {
        unifiedMapLayerStore.updateLayerMeta(props.workspaceId, layer.id, {
          payload: {
            renderKind: "xyz_tile",
            tileUrlTemplate: res.tile_url_template,
            ...(layer.bbox ? { bounds: layer.bbox } : {}),
          },
        });
      }
      if (restyleReqSeqRef.current === reqSeq && restyleOpenIdRef.current === layer.id) {
        setRestylePalette(res.palette);
        setRestyleMin(String(res.vis_min));
        setRestyleMax(String(res.vis_max));
      }
    } catch (err: unknown) {
      if (restyleReqSeqRef.current === reqSeq && restyleOpenIdRef.current === layer.id) {
        const msg = err instanceof Error ? err.message : "";
        setRestyleError(msg || t("mapWorkbench.gee.errorCallFailed"));
      }
    } finally {
      if (restyleReqSeqRef.current === reqSeq) {
        setRestyleBusyId(null);
      }
    }
  };

  const handleExportVectorFormat = async (
    layer: UnifiedMapLayer,
    format: SpatialVectorExportFormat,
  ) => {
    setExportMenuLayerId(null);
    if (exportBusyRef.current[layer.id]) return;
    const features = buildExportableVectorFeatures(layer);
    if (features.length === 0) {
      setExportFeedbackByLayerId((prev) => ({
        ...prev,
        [layer.id]: { ok: false, message: t("panels.map.layerManagerExportNoGeometry") },
      }));
      return;
    }
    if (!props.onExportVectorLayer) {
      setExportFeedbackByLayerId((prev) => ({
        ...prev,
        [layer.id]: { ok: false, message: t("panels.map.layerManagerExportDesktopOnly") },
      }));
      return;
    }
    const reqEpoch = exportEpochRef.current;
    exportBusyRef.current[layer.id] = true;
    setExportBusyByLayerId((prev) => ({ ...prev, [layer.id]: true }));
    try {
      const result = await props.onExportVectorLayer(layer, format, features);
      if (exportEpochRef.current !== reqEpoch) return;
      if (result.ok) {
        const outputPath = typeof result.path === "string" ? result.path : undefined;
        setExportFeedbackByLayerId((prev) => ({
          ...prev,
          [layer.id]: {
            ok: true,
            message: t("panels.map.layerManagerExportSuccess", { path: outputPath ?? "" }),
            outputPath,
          },
        }));
      } else {
        const detail =
          typeof result.error === "string" && result.error.trim().length > 0
            ? result.error.trim()
            : "Unknown error";
        setExportFeedbackByLayerId((prev) => ({
          ...prev,
          [layer.id]: { ok: false, message: t("panels.map.layerManagerExportFailed", { error: detail }) },
        }));
      }
    } catch (error) {
      if (exportEpochRef.current !== reqEpoch) return;
      const detail =
        error instanceof Error && error.message.trim().length > 0
          ? error.message.trim()
          : "Unknown error";
      setExportFeedbackByLayerId((prev) => ({
        ...prev,
        [layer.id]: { ok: false, message: t("panels.map.layerManagerExportFailed", { error: detail }) },
      }));
    } finally {
      if (exportEpochRef.current === reqEpoch) {
        delete exportBusyRef.current[layer.id];
        setExportBusyByLayerId((prev) => {
          if (!prev[layer.id]) return prev;
          const next = { ...prev };
          delete next[layer.id];
          return next;
        });
      }
    }
  };

  const activeExportMenuLayer = useMemo(() => {
    if (exportMenuLayerId === null || expandedId !== exportMenuLayerId) return null;
    const targetLayer = workspace.layersById[exportMenuLayerId];
    if (!targetLayer || workspace.groupCollapsed[targetLayer.groupId]) return null;
    if (!props.onExportVectorLayer || !isVectorLayerExportable(targetLayer)) return null;
    return targetLayer;
  }, [expandedId, exportMenuLayerId, props.onExportVectorLayer, workspace]);

  const effectiveExportMenuLayerId = activeExportMenuLayer?.id ?? null;

  useEffect(() => {
    if (exportMenuLayerId !== null && effectiveExportMenuLayerId === null) {
      setExportMenuLayerId(null);
      setExportMenuPosition(null);
    }
  }, [effectiveExportMenuLayerId, exportMenuLayerId]);

  useLayoutEffect(() => {
    if (effectiveExportMenuLayerId === null) {
      setExportMenuPosition(null);
      return;
    }
    const computePosition = () => {
      const trigger = exportMenuTriggerRef.current;
      if (!trigger) {
        setExportMenuPosition(null);
        return;
      }
      const rect = trigger.getBoundingClientRect();
      const menuWidth = 160;
      const menuEstHeight = 136;
      const pad = 8;
      const viewportWidth = typeof window !== "undefined" ? window.innerWidth : 1280;
      const viewportHeight = typeof window !== "undefined" ? window.innerHeight : 800;
      const spaceBelow = viewportHeight - rect.bottom;
      const flipUp = spaceBelow < menuEstHeight + pad && rect.top > spaceBelow;
      const left = Math.max(pad, Math.min(rect.left, viewportWidth - menuWidth - pad));
      if (flipUp) {
        setExportMenuPosition({
          bottom: Math.max(pad, viewportHeight - rect.top + 4),
          left,
          placement: "up",
        });
      } else {
        setExportMenuPosition({
          top: Math.max(pad, rect.bottom + 4),
          left,
          placement: "down",
        });
      }
    };
    computePosition();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setExportMenuLayerId(null);
      }
    };
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (target instanceof Node) {
        if (exportMenuTriggerRef.current?.contains(target)) return;
        if (exportMenuPortalRef.current?.contains(target)) return;
      }
      setExportMenuLayerId(null);
    };
    window.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("resize", computePosition);
    window.addEventListener("scroll", computePosition, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("resize", computePosition);
      window.removeEventListener("scroll", computePosition, true);
    };
  }, [effectiveExportMenuLayerId]);

  const renderLayerRow = (layer: UnifiedMapLayer) => {
    const idxGlobal = workspace.orderedLayerIds.indexOf(layer.id);
    const prevGlobal = idxGlobal > 0 ? workspace.layersById[workspace.orderedLayerIds[idxGlobal - 1]] : undefined;
    const nextGlobal =
      idxGlobal >= 0 && idxGlobal < workspace.orderedLayerIds.length - 1
        ? workspace.layersById[workspace.orderedLayerIds[idxGlobal + 1]]
        : undefined;
    const canMoveUp = Boolean(prevGlobal && canReorderLayers(layer, prevGlobal));
    const canMoveDown = Boolean(nextGlobal && canReorderLayers(layer, nextGlobal));

    const expanded = expandedId === layer.id;
    const effectivelyVisible = isLayerEffectivelyVisible(workspace, layer);
    const isLeft = workspace.swipe.leftLayerId === layer.id;
    const isRight = workspace.swipe.rightLayerId === layer.id;
    const isPendingReattach = layer.hydrationStatus === "pending_reattach";
    const swatchColor = resolveLayerSwatchColor(layer);
    const displayTitle = stripStaticDemReducerSuffix(layer.title, layer.subtitle);
    const formatChip =
      layer.origin === "local_file" ? formatFileFormatBadge(layer.provenance.fileFormat) : null;
    const hasFileExtension = /\.[A-Za-z0-9]{1,8}$/.test(displayTitle.trim());
    const [titleHead, titleTail] = hasFileExtension
      ? splitFilenameMiddle(displayTitle)
      : [displayTitle, ""];
    const canSetAsAoi =
      Boolean(props.onSetLayerAsAoi) &&
      layer.origin !== "aoi_boundary" &&
      layer.origin !== "xyz_basemap" &&
      layer.id !== "xyz:tile-coverage-extent" &&
      isValidBboxTuple(layer.bbox);
    const canRestyleCloud = Boolean(
      layer.origin === "gee_cloud" &&
        layer.provenance.artifactId &&
        layer.payload.renderKind === "xyz_tile" &&
        layer.provenance.operation !== "before" &&
        layer.provenance.operation !== "after",
    );
    const isRaster = isUnifiedLayerRaster(layer);
    const isSwipeCandidate = Boolean(props.swipeSupported && isUnifiedLayerSwipeRenderable(layer));
    const refPoint = layer.style.referenceLatLon;
    const hasFilePathTooltip = layer.provenance.filePath || displayTitle;

    return (
      <section
        key={layer.id}
        data-testid={`gis-layer-row-${layer.id}`}
        data-origin={layer.origin}
        data-group={layer.groupId}
        data-z-slot={layer.zSlot}
        data-visible={effectivelyVisible}
        data-pinned={layer.pinned}
        data-hydration-status={layer.hydrationStatus}
        role="listitem"
        draggable={layer.reorderable}
        onKeyDown={(event) => {
          if (!layer.reorderable || !event.altKey) return;
          if (event.key === "ArrowUp" && canMoveUp) {
            event.preventDefault();
            handleMoveByDelta(layer, -1);
          } else if (event.key === "ArrowDown" && canMoveDown) {
            event.preventDefault();
            handleMoveByDelta(layer, 1);
          }
        }}
        onDragStart={(event) => {
          if (!layer.reorderable) return;
          const target =
            event.target && typeof (event.target as Element).closest === "function"
              ? (event.target as Element)
              : null;
          if (target?.closest("input, textarea, select, [data-no-drag='true']")) {
            event.preventDefault();
            return;
          }
          setDragId(layer.id);
          event.dataTransfer.effectAllowed = "move";
          event.dataTransfer.setData("text/plain", layer.id);
        }}
        onDragOver={(event) => {
          if (!dragId || dragId === layer.id || !layer.reorderable) return;
          const sourceLayer = workspace.layersById[dragId];
          if (!sourceLayer || !canReorderLayers(sourceLayer, layer)) return;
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
          if (sourceId && sourceId !== layer.id && layer.reorderable) {
            handleDropOnLayer(sourceId, layer);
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
        <div className="px-2 py-1.5">
          <div
            data-testid={`gis-layer-row-primary-${layer.id}`}
            className="flex min-w-0 items-center gap-1.5"
          >
            {layer.reorderable ? (
              <button
                type="button"
                data-testid={`gis-layer-drag-${layer.id}`}
                aria-label={t("panels.map.layerManagerReorderKeyboardHint")}
                title={t("panels.map.layerManagerReorderKeyboardHint")}
                onKeyDown={(event) => {
                  if (event.key === "ArrowUp" && canMoveUp) {
                    event.preventDefault();
                    event.stopPropagation();
                    handleMoveByDelta(layer, -1);
                  } else if (event.key === "ArrowDown" && canMoveDown) {
                    event.preventDefault();
                    event.stopPropagation();
                    handleMoveByDelta(layer, 1);
                  }
                }}
                className="inline-flex h-5 w-4 shrink-0 items-center justify-center rounded-sp-xs text-sp-text-muted cursor-grab active:cursor-grabbing hover:text-sp-text outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
              >
                <GripVertical className="h-3.5 w-3.5" />
              </button>
            ) : (
              <span
                className="inline-flex h-5 w-4 shrink-0 items-center justify-center text-sp-text-muted opacity-25"
                title={t("panels.map.layerManagerFixedLayerHint")}
                aria-hidden="true"
              >
                <GripVertical className="h-3.5 w-3.5" />
              </span>
            )}

            <button
              type="button"
              onClick={() => handleToggleVisible(layer)}
              aria-label={t(
                layer.style.visible
                  ? "panels.map.layerManagerHideLayer"
                  : "panels.map.layerManagerShowLayer",
                { title: displayTitle },
              )}
              aria-pressed={layer.style.visible}
              className={cn(
                "inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-sp-sm transition-colors hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                effectivelyVisible ? "text-sp-text" : "text-sp-text-muted",
              )}
            >
              {effectivelyVisible ? (
                <Eye className="h-3.5 w-3.5" />
              ) : (
                <EyeOff className="h-3.5 w-3.5" />
              )}
            </button>

            {layer.hydrationStatus === "error" ? (
              <AlertTriangle
                className="h-3.5 w-3.5 shrink-0 text-sp-danger-text"
                aria-label={t("panels.map.layerManagerLoadError")}
              />
            ) : (
              <span
                data-testid={`gis-layer-swatch-${layer.id}`}
                data-swatch-color={swatchColor || undefined}
                className={cn(
                  "h-2.5 w-2.5 shrink-0 rounded-full",
                  layer.origin === "aoi_boundary"
                    ? "bg-transparent ring-2 ring-sp-accent"
                    : "border border-sp-line/70 bg-sp-text-muted",
                )}
                style={{
                  ...(layer.origin !== "aoi_boundary" && swatchColor
                    ? { background: swatchColor }
                    : null),
                  opacity: effectivelyVisible ? 1 : 0.35,
                }}
              />
            )}

            <button
              type="button"
              onClick={() => setExpandedId(expanded ? null : layer.id)}
              aria-expanded={expanded}
              aria-label={t(
                expanded
                  ? "panels.map.layerManagerCollapseLayer"
                  : "panels.map.layerManagerExpandLayer",
                { title: displayTitle },
              )}
              className="min-w-0 flex-1 text-left cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary rounded-sp-sm"
            >
              <span
                data-testid={`gis-layer-title-${layer.id}`}
                className={cn(
                  "flex min-w-0 w-full overflow-hidden items-baseline text-xs font-medium text-sp-text",
                  !effectivelyVisible && "text-sp-text-muted line-through",
                )}
                title={hasFilePathTooltip}
              >
                <span className="min-w-0 truncate">{titleHead}</span>
                {titleTail && (
                  <span className="min-w-0 shrink-0 max-w-full truncate whitespace-nowrap">
                    {titleTail}
                  </span>
                )}
              </span>
            </button>

            <button
              type="button"
              onClick={() => setExpandedId(expanded ? null : layer.id)}
              aria-hidden="true"
              tabIndex={-1}
              className="inline-flex h-6 w-5 shrink-0 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
            >
              <ChevronDown
                className={cn("h-3.5 w-3.5 transition-transform", !expanded && "-rotate-90")}
              />
            </button>
          </div>

          <div
            data-testid={`gis-layer-row-meta-${layer.id}`}
            className="mt-1 flex min-w-0 items-center justify-between gap-1.5 pl-[48px] pr-1.5"
          >
            <div className="flex min-w-0 items-center gap-1 overflow-hidden">
              <span
                data-testid={`gis-layer-origin-badge-${layer.id}`}
                data-origin={layer.origin}
                className={cn(
                  "inline-flex shrink-0 items-center whitespace-nowrap rounded-full border px-1.5 py-0.5 text-xs font-medium leading-[1.35]",
                  originBadgeToneClass(layer.origin),
                )}
              >
                {t(UNIFIED_LAYER_ORIGIN_LABEL_KEYS[layer.origin])}
              </span>
              {formatChip && (
                <span
                  data-testid={`gis-layer-format-badge-${layer.id}`}
                  className="inline-flex shrink-0 items-center whitespace-nowrap rounded-sp-xs border border-sp-line bg-sp-canvas px-1 py-0.5 font-mono text-xs leading-none text-sp-text-secondary"
                >
                  {formatChip}
                </span>
              )}
              {isPendingReattach && (
                <span
                  data-testid={`gis-layer-reattach-badge-${layer.id}`}
                  title={t("panels.map.layerManagerPendingReattachHint")}
                  className="inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-full border border-sp-warning-text/30 bg-sp-warning-bg px-1.5 py-0.5 text-xs font-medium leading-[1.35] text-sp-warning-text"
                >
                  <AlertTriangle className="h-3 w-3 shrink-0" />
                  <span>{t("panels.map.layerManagerPendingReattach")}</span>
                </span>
              )}
            </div>

            <div className="flex shrink-0 items-center gap-1">
              {layer.origin === "aoi_boundary" && props.canEditAoi && props.onToggleEditVertices && (
                <button
                  type="button"
                  data-testid="gis-layer-aoi-edit-vertices-btn"
                  aria-label={t("panels.map.editAoiVertices")}
                  aria-pressed={Boolean(props.editingVertices)}
                  title={t("panels.map.editAoiVertices")}
                  onClick={(event) => {
                    event.stopPropagation();
                    props.onToggleEditVertices?.();
                  }}
                  className={cn(
                    "inline-flex h-5 w-5 items-center justify-center rounded-sp-sm hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                    props.editingVertices
                      ? "bg-sp-accent/15 text-sp-accent"
                      : "text-sp-text-secondary hover:text-sp-text",
                  )}
                >
                  <PencilRuler className="h-3 w-3" />
                </button>
              )}
              {canSetAsAoi && (
                <button
                  type="button"
                  data-testid={`gis-layer-set-aoi-${layer.id}`}
                  onClick={() => props.onSetLayerAsAoi?.(layer)}
                  aria-label={`${t("panels.map.layerManagerSetAsAoi")} ${displayTitle}`}
                  title={t("panels.map.layerManagerSetAsAoi")}
                  className="inline-flex h-5 w-5 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                >
                  <MapPinned className="h-3 w-3" />
                </button>
              )}
              {layer.removable && (
                <button
                  type="button"
                  onClick={() => handleTogglePin(layer)}
                  aria-label={`${t(
                    layer.pinned ? "panels.map.layerManagerUnpin" : "panels.map.layerManagerPin",
                  )} ${displayTitle}`}
                  aria-pressed={layer.pinned}
                  title={t(
                    layer.pinned ? "panels.map.layerManagerUnpin" : "panels.map.layerManagerPin",
                  )}
                  className={cn(
                    "inline-flex h-5 w-5 items-center justify-center rounded-sp-sm hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                    layer.pinned ? "text-sp-accent" : "text-sp-text-muted",
                  )}
                >
                  {layer.pinned ? <Pin className="h-3 w-3" /> : <PinOff className="h-3 w-3" />}
                </button>
              )}
              {isValidBboxTuple(layer.bbox) && (
                <button
                  type="button"
                  data-testid={`gis-layer-zoom-${layer.id}`}
                  onClick={() => handleFocusLayer(layer)}
                  aria-label={`${t("panels.map.layerManagerZoomTo")} ${displayTitle}`}
                  title={t("panels.map.layerManagerZoomTo")}
                  className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                >
                  <LocateFixed className="h-3 w-3" />
                </button>
              )}
            </div>
          </div>
        </div>

        {expanded && (
          <div
            draggable={false}
            data-no-drag="true"
            onDragStart={(event) => {
              event.preventDefault();
              event.stopPropagation();
            }}
            className="space-y-2 border-t border-sp-line/50 px-2.5 pb-2.5 pt-2"
          >
            <div className="flex items-center justify-between gap-2 text-xs text-sp-text-muted">
              <span
                data-testid={`gis-layer-subtitle-${layer.id}`}
                className="truncate"
                title={localizeLayerSubtitle(layer, t)}
              >
                {localizeLayerSubtitle(layer, t)}
              </span>
              <span className="shrink-0 rounded-sp-xs border border-sp-line px-1.5 py-0.5 text-xs">
                {t(
                  layer.removable
                    ? layer.pinned
                      ? "panels.map.layerManagerPersistencePersistent"
                      : "panels.map.layerManagerPersistenceEphemeral"
                    : "panels.map.layerManagerPersistenceSystem",
                )}
              </span>
            </div>

            {isPendingReattach && (
              <div
                data-testid={`gis-layer-reattach-hint-${layer.id}`}
                className="rounded-sp-sm border border-sp-warning-text/30 bg-sp-warning-bg px-2 py-1 text-xs text-sp-warning-text"
              >
                {t("panels.map.layerManagerPendingReattachHint")}
              </div>
            )}

            {layer.hydrationStatus === "error" && (
              <div className="rounded-sp-sm border border-sp-danger-text/30 bg-sp-danger-bg/60 px-2 py-1 text-xs text-sp-danger-text">
                {layer.errorMessage || t("panels.map.layerManagerLoadError")}
              </div>
            )}

            <div className="flex items-center gap-2">
              <label
                htmlFor={`${panelId}-opacity-${layer.id}`}
                className="shrink-0 text-xs text-sp-text-secondary"
              >
                {t("panels.map.layerManagerOpacity")}
              </label>
              <input
                id={`${panelId}-opacity-${layer.id}`}
                data-testid={`gis-layer-opacity-${layer.id}`}
                type="range"
                min="0"
                max="100"
                draggable={false}
                onPointerDown={(event) => event.stopPropagation()}
                onDragStart={(event) => {
                  event.preventDefault();
                  event.stopPropagation();
                }}
                value={Math.round(layer.style.opacity * 100)}
                onChange={(event) => handleOpacityChange(layer, Number(event.target.value) / 100)}
                className="sp-range-slider min-w-0 flex-1"
              />
              <output className="w-9 text-right text-xs font-mono tabular-nums text-sp-text-secondary">
                {Math.round(layer.style.opacity * 100)}%
              </output>
            </div>

            {isRaster && (
              <div className="flex items-center gap-1.5">
                <span className="shrink-0 text-xs text-sp-text-secondary">
                  {t("panels.map.layerManagerBlendLabel")}
                </span>
                <button
                  type="button"
                  data-testid={`gis-layer-blend-${layer.id}`}
                  aria-pressed={layer.style.blendMode === "multiply"}
                  aria-label={t("panels.map.layerManagerBlendToggleAria", { title: displayTitle })}
                  title={t("panels.map.layerManagerBlendMultiply")}
                  onClick={() =>
                    unifiedMapLayerStore.setLayerBlendMode(
                      props.workspaceId,
                      layer.id,
                      layer.style.blendMode === "multiply" ? "normal" : "multiply",
                    )
                  }
                  className={cn(
                    "inline-flex h-6 items-center gap-1 rounded-sp-sm border px-2 text-xs transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                    layer.style.blendMode === "multiply"
                      ? "border-sp-accent-fill bg-sp-accent-fill text-sp-accent-ink font-medium"
                      : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                  )}
                >
                  <Layers className="h-3 w-3" />
                  {layer.style.blendMode === "multiply"
                    ? t("panels.map.layerManagerBlendMultiply")
                    : t("panels.map.layerManagerBlendNormal")}
                </button>
                {layer.style.blendMode === "multiply" && (
                  <span
                    className="text-xs text-sp-text-muted"
                    title={
                      hasMdowHillshade
                        ? undefined
                        : t("panels.map.layerManagerBlendReadyHint")
                    }
                  >
                    {hasMdowHillshade
                      ? t("panels.map.layerManagerBlendActive")
                      : t("panels.map.layerManagerBlendReady")}
                  </span>
                )}
              </div>
            )}

            {(layer.style.colormapId ||
              (layer.style.stretchVmin !== undefined && layer.style.stretchVmax !== undefined) ||
              refPoint) && (
              <div className="flex flex-wrap items-center gap-2 text-xs text-sp-text-secondary">
                {layer.style.colormapId && (
                  <span className="inline-flex items-center gap-1">
                    <span className="text-sp-text-muted">
                      {t("panels.map.layerManagerColormapLabel")}:
                    </span>
                    <span className="font-mono">{layer.style.colormapId}</span>
                  </span>
                )}
                {layer.style.stretchVmin !== undefined &&
                  layer.style.stretchVmax !== undefined && (
                    <span className="inline-flex items-center gap-1 tabular-nums">
                      <span className="text-sp-text-muted">
                        {t("panels.map.layerManagerStretchLabel")}:
                      </span>
                      <span className="font-mono">
                        {formatColorbarTickValue(layer.style.stretchVmin)}..
                        {formatColorbarTickValue(layer.style.stretchVmax)}
                      </span>
                    </span>
                  )}
                {refPoint && (
                  <span className="inline-flex items-center gap-1 tabular-nums">
                    <span className="text-sp-text-muted">
                      {t("panels.map.layerManagerReferencePointLabel")}:
                    </span>
                    <span className="font-mono">
                      {refPoint[0].toFixed(3)}, {refPoint[1].toFixed(3)}
                    </span>
                  </span>
                )}
              </div>
            )}

            <div className="flex flex-wrap items-center gap-1.5">
              {layer.reorderable && (
                <>
                  <button
                    type="button"
                    data-testid={`gis-layer-up-${layer.id}`}
                    disabled={!canMoveUp}
                    onClick={() => handleMoveByDelta(layer, -1)}
                    aria-label={`${t("panels.map.layerManagerMoveUp")} ${displayTitle}`}
                    className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs hover:bg-sp-hover disabled:opacity-40 cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                  >
                    <ArrowUp className="h-3 w-3" /> {t("panels.map.layerManagerMoveUp")}
                  </button>
                  <button
                    type="button"
                    data-testid={`gis-layer-down-${layer.id}`}
                    disabled={!canMoveDown}
                    onClick={() => handleMoveByDelta(layer, 1)}
                    aria-label={`${t("panels.map.layerManagerMoveDown")} ${displayTitle}`}
                    className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs hover:bg-sp-hover disabled:opacity-40 cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                  >
                    <ArrowDown className="h-3 w-3" /> {t("panels.map.layerManagerMoveDown")}
                  </button>
                </>
              )}

              {isSwipeCandidate && (
                <div className="inline-flex items-center overflow-hidden rounded-sp-sm border border-sp-line bg-sp-surface text-xs">
                  <button
                    type="button"
                    data-testid={`gis-layer-swipe-left-${layer.id}`}
                    aria-label={`${displayTitle} ${t("panels.map.layerManagerSwipeLeft")}`}
                    aria-pressed={isLeft}
                    onClick={() => handleAssignSwipe("left", isLeft ? null : layer.id)}
                    className={cn(
                      "h-6 px-2 font-medium transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                      isLeft
                        ? "bg-sp-accent-fill text-sp-accent-ink"
                        : "text-sp-text-secondary hover:bg-sp-hover",
                    )}
                  >
                    {t("panels.map.layerManagerSwipeLeft")}
                  </button>
                  <button
                    type="button"
                    data-testid={`gis-layer-swipe-right-${layer.id}`}
                    aria-label={`${displayTitle} ${t("panels.map.layerManagerSwipeRight")}`}
                    aria-pressed={isRight}
                    onClick={() => handleAssignSwipe("right", isRight ? null : layer.id)}
                    className={cn(
                      "h-6 border-l border-sp-line px-2 font-medium transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                      isRight
                        ? "bg-sp-accent-fill text-sp-accent-ink"
                        : "text-sp-text-secondary hover:bg-sp-hover",
                    )}
                  >
                    {t("panels.map.layerManagerSwipeRight")}
                  </button>
                </div>
              )}

              {canRestyleCloud && (
                <button
                  type="button"
                  data-testid={`layer-restyle-toggle-${layer.id}`}
                  aria-pressed={restyleOpenId === layer.id}
                  aria-label={t("mapWorkbench.gee.restyleToggleAria", { title: displayTitle })}
                  title={t("mapWorkbench.gee.restyleToggleTitle")}
                  onClick={() => openRestyleFor(layer)}
                  className={cn(
                    "inline-flex h-6 items-center gap-1 rounded-sp-sm border px-2 text-xs transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                    restyleOpenId === layer.id
                      ? "border-sp-accent bg-sp-accent/15 text-sp-accent font-medium"
                      : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                  )}
                >
                  <Palette className="h-3 w-3" /> {t("mapWorkbench.gee.restyleToggleTitle")}
                </button>
              )}

              {Boolean(props.onExportVectorLayer) && isVectorLayerExportable(layer) && (
                <div className="relative">
                  <button
                    ref={effectiveExportMenuLayerId === layer.id ? exportMenuTriggerRef : undefined}
                    type="button"
                    data-testid={`gis-layer-export-trigger-${layer.id}`}
                    disabled={Boolean(exportBusyByLayerId[layer.id])}
                    aria-haspopup="menu"
                    aria-expanded={effectiveExportMenuLayerId === layer.id}
                    aria-label={t("panels.map.layerManagerExportAria", { title: displayTitle })}
                    onClick={() => {
                      setExportMenuPosition(null);
                      setExportMenuLayerId((current) => (current === layer.id ? null : layer.id));
                    }}
                    className={cn(
                      "inline-flex h-6 items-center gap-1 rounded-sp-sm border px-2 text-xs cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary disabled:opacity-50",
                      effectiveExportMenuLayerId === layer.id
                        ? "border-sp-accent-line bg-sp-accent-bg text-sp-accent-text"
                        : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                    )}
                  >
                    <Download className="h-3 w-3 shrink-0" />
                    <span>
                      {exportBusyByLayerId[layer.id]
                        ? t("panels.map.layerManagerExportBusy")
                        : t("panels.map.layerManagerExport")}
                    </span>
                    <ChevronDown className="h-3 w-3 shrink-0 opacity-75" />
                  </button>
                  {effectiveExportMenuLayerId === layer.id &&
                    exportMenuPosition !== null &&
                    (() => {
                      const menuNode = (
                        <div
                          ref={exportMenuPortalRef}
                          role="menu"
                          data-testid={`gis-layer-export-menu-${layer.id}`}
                          data-placement={exportMenuPosition.placement}
                          style={{
                            position: "fixed",
                            left: `${exportMenuPosition.left}px`,
                            top:
                              exportMenuPosition.top !== undefined
                                ? `${exportMenuPosition.top}px`
                                : undefined,
                            bottom:
                              exportMenuPosition.bottom !== undefined
                                ? `${exportMenuPosition.bottom}px`
                                : undefined,
                            zIndex: 1600,
                          }}
                          className="min-w-[152px] rounded-sp-md border border-sp-line bg-sp-surface py-1 shadow-lg"
                        >
                          {SPATIAL_VECTOR_EXPORT_FORMATS.map((entry) => (
                            <button
                              key={entry.format}
                              type="button"
                              role="menuitem"
                              data-testid={`gis-layer-export-format-${layer.id}-${entry.format}`}
                              onClick={() => {
                                void handleExportVectorFormat(layer, entry.format);
                              }}
                              className="flex w-full items-center justify-between gap-2 px-2.5 py-1.5 text-left text-xs text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:bg-sp-hover"
                            >
                              <span>{t(entry.labelKey)}</span>
                              <span className="font-mono text-xs text-sp-text-tertiary">
                                {entry.ext}
                              </span>
                            </button>
                          ))}
                        </div>
                      );
                      return typeof document !== "undefined"
                        ? createPortal(menuNode, document.body)
                        : menuNode;
                    })()}
                </div>
              )}

              {layer.removable && (
                <button
                  type="button"
                  onClick={() => handleRemoveLayer(layer)}
                  aria-label={`${t("panels.map.layerManagerRemove")} ${displayTitle}`}
                  className="ml-auto inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs text-sp-danger-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                >
                  <Trash2 className="h-3 w-3" /> {t("panels.map.layerManagerRemove")}
                </button>
              )}
            </div>

            {exportFeedbackByLayerId[layer.id] && (
              <div
                role={exportFeedbackByLayerId[layer.id].ok ? "status" : "alert"}
                data-testid={`gis-layer-export-feedback-${layer.id}`}
                className={cn(
                  "flex items-start justify-between gap-1.5 rounded-sp-sm border px-2 py-1.5 text-xs leading-snug",
                  exportFeedbackByLayerId[layer.id].ok
                    ? "border-sp-accent-line bg-sp-accent-bg/60 text-sp-text"
                    : "border-sp-danger-text/30 bg-sp-surface text-sp-danger-text",
                )}
              >
                <div className="min-w-0 flex-1 space-y-1">
                  <p className="break-all">{exportFeedbackByLayerId[layer.id].message}</p>
                  {exportFeedbackByLayerId[layer.id].ok &&
                    exportFeedbackByLayerId[layer.id].outputPath &&
                    props.onRevealExportedFile && (
                      <button
                        type="button"
                        data-testid={`gis-layer-export-reveal-${layer.id}`}
                        onClick={() => {
                          const targetPath = exportFeedbackByLayerId[layer.id]?.outputPath;
                          if (targetPath) void props.onRevealExportedFile?.(targetPath);
                        }}
                        className="inline-flex items-center gap-1 font-medium text-sp-accent-text hover:underline cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                      >
                        <FolderOpen className="h-3 w-3 shrink-0" />
                        <span>{t("panels.map.layerManagerExportReveal")}</span>
                      </button>
                    )}
                </div>
                <button
                  type="button"
                  aria-label={t("panels.map.layerManagerExportDismiss")}
                  onClick={() =>
                    setExportFeedbackByLayerId((prev) => {
                      const next = { ...prev };
                      delete next[layer.id];
                      return next;
                    })
                  }
                  className="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded text-sp-text-tertiary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                >
                  <X className="h-3 w-3" />
                </button>
              </div>
            )}

            {canRestyleCloud && restyleOpenId === layer.id && (
              <div
                data-testid={`layer-restyle-panel-${layer.id}`}
                className="space-y-1.5 rounded-sp-sm border border-sp-line bg-sp-surface p-2 text-xs"
              >
                {Array.isArray(layer.style.legend?.palette) &&
                  layer.style.legend!.palette!.length >= 2 && (
                    <div className="space-y-1">
                      <span className="block text-xs text-sp-text-muted">
                        {t("mapWorkbench.gee.restylePaletteLabel")}
                      </span>
                      <div className="flex flex-wrap gap-1">
                        {GEE_PALETTE_PRESETS.map((preset) => (
                          <button
                            key={preset.id}
                            type="button"
                            data-testid={`layer-restyle-preset-${preset.id}`}
                            disabled={restyleBusyId === layer.id}
                            onClick={() => {
                              setRestylePalette([...preset.colors]);
                              void applyRestyle(layer, [...preset.colors]);
                            }}
                            className="inline-flex items-center gap-1 rounded-sp-xs border border-sp-line bg-sp-card px-1.5 py-0.5 text-xs text-sp-text hover:bg-sp-hover disabled:opacity-50 cursor-pointer"
                          >
                            <span
                              className="inline-block h-2 w-5 rounded-full"
                              style={{
                                background: `linear-gradient(90deg, ${preset.colors.join(", ")})`,
                              }}
                            />
                            <span>{preset.label}</span>
                          </button>
                        ))}
                      </div>
                    </div>
                  )}
                <div className="flex items-end gap-1.5">
                  <label className="flex min-w-0 flex-1 flex-col gap-0.5 text-xs text-sp-text-muted">
                    <span>{t("mapWorkbench.gee.restyleMinLabel")}</span>
                    <input
                      type="number"
                      step="any"
                      data-testid={`layer-restyle-min-${layer.id}`}
                      value={restyleMin}
                      onChange={(event) => setRestyleMin(event.target.value)}
                      className="h-6 w-full rounded-sp-xs border border-sp-line bg-sp-card px-1.5 font-mono text-xs tabular-nums text-sp-text outline-none focus:border-sp-accent"
                    />
                  </label>
                  <label className="flex min-w-0 flex-1 flex-col gap-0.5 text-xs text-sp-text-muted">
                    <span>{t("mapWorkbench.gee.restyleMaxLabel")}</span>
                    <input
                      type="number"
                      step="any"
                      data-testid={`layer-restyle-max-${layer.id}`}
                      value={restyleMax}
                      onChange={(event) => setRestyleMax(event.target.value)}
                      className="h-6 w-full rounded-sp-xs border border-sp-line bg-sp-card px-1.5 font-mono text-xs tabular-nums text-sp-text outline-none focus:border-sp-accent"
                    />
                  </label>
                  <button
                    type="button"
                    data-testid={`layer-restyle-apply-${layer.id}`}
                    disabled={restyleBusyId === layer.id}
                    onClick={() => void applyRestyle(layer)}
                    className="inline-flex h-6 shrink-0 items-center gap-1 rounded-sp-xs bg-sp-accent-fill px-2 text-xs font-medium text-sp-accent-ink hover:opacity-90 disabled:opacity-50 cursor-pointer"
                  >
                    {restyleBusyId === layer.id && <Loader2 className="h-3 w-3 animate-spin" />}
                    <span>{t("mapWorkbench.gee.restyleApplyBtn")}</span>
                  </button>
                </div>
                {restyleError && (
                  <div role="alert" className="text-xs text-sp-danger-text">
                    {restyleError}
                  </div>
                )}
              </div>
            )}

            <div className="flex items-center gap-2 text-xs text-sp-text-muted">
              <span className="inline-flex items-center gap-1">
                <MapIcon className="h-3 w-3" />
                {t("panels.map.layerManagerSupported2d")}
              </span>
              <span>·</span>
              <span className="inline-flex items-center gap-1">
                <Globe2 className="h-3 w-3" />
                {t("panels.map.layerManagerSupported3d")}
              </span>
            </div>

            <LayerLegendStrip
              layer={layer}
              legendLabel={t("panels.map.layerManagerLegend")}
              continuousLabel={t("panels.map.layerManagerContinuousLegend")}
              suppressContinuous={Boolean(props.hasColorbarLegend)}
            />
          </div>
        )}
      </section>
    );
  };

  return (
    <FloatingMapCard
      storageKey={`eostage.floatingCard.gisLayerManager.${props.workspaceId}.v1`}
      defaultAnchor={props.defaultAnchor ?? "top-left"}
      insets={props.insets ?? { top: 60, left: 60, right: 12, bottom: 12 }}
      safeInsets={props.safeInsets ?? { top: 8, right: 8, bottom: 36, left: 56 }}
      collapsed={props.collapsed}
      defaultCollapsed={props.defaultCollapsed}
      onCollapsedChange={props.onCollapsedChange}
      boundsContainerRef={props.boundsContainerRef}
      surfaceRef={props.surfaceRef}
      testId="gis-layer-manager-dock"
      cardTestId="gis-layer-manager"
      collapseButtonTestId="gis-layer-manager-collapse-btn"
      collapseLabel={t("mapWorkbench.floatingCard.collapseLayerStack")}
      expandLabel={t("mapWorkbench.floatingCard.expandLayerStack")}
      ariaLabel={t("panels.map.layerManagerTitle")}
      zIndex={790}
      surfaceClassName={props.floatingClassName}
      expandedWrapperClassName={cn(
        "w-[min(348px,calc(100%-4.5rem))]",
        props.hasColorbarLegend
          ? "max-h-[min(56vh,calc(100%-13.5rem))]"
          : "max-h-[min(58vh,calc(100%-12.5rem))]",
      )}
      style={props.floatingStyle}
      expandedClassName="w-full min-h-0 flex-1 max-h-full"
      headerLeading={
        <div className="flex shrink-0 items-center gap-1.5">
          <Layers3 className="h-3.5 w-3.5 shrink-0 text-sp-accent" />
          <span
            data-testid="gis-layer-manager-title"
            className="shrink-0 whitespace-nowrap text-xs font-semibold text-sp-text"
          >
            {t("panels.map.layerManagerTitle")}
          </span>
          <span
            data-testid="gis-layer-manager-count"
            className="shrink-0 whitespace-nowrap rounded-full bg-black/[0.06] px-1.5 py-0.5 text-xs font-mono tabular-nums text-sp-text-muted dark:bg-white/[0.08]"
          >
            {visibleCount}/{orderedLayers.length}
          </span>
        </div>
      }
      headerActions={
        <div className="flex shrink-0 items-center gap-1">
          {props.onToggleProbeMode && visibleCount > 0 && (
            <button
              type="button"
              data-testid="gis-layer-probe-toggle"
              aria-pressed={Boolean(props.probeModeActive)}
              aria-label={t("panels.map.layerManagerProbeToggle")}
              title={
                props.probeModeActive
                  ? t("panels.map.layerManagerProbeActive")
                  : t("panels.map.layerManagerProbeToggle")
              }
              onClick={props.onToggleProbeMode}
              className={cn(
                "inline-flex h-6 shrink-0 items-center gap-1 whitespace-nowrap rounded-sp-sm border px-1.5 text-xs transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                props.probeModeActive
                  ? "border-sp-accent bg-sp-accent/15 text-sp-accent font-medium"
                  : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
              )}
            >
              <Crosshair className="h-3 w-3 shrink-0" />
              <span>{t("panels.map.layerManagerProbeToggle")}</span>
            </button>
          )}
          <button
            type="button"
            onClick={handleClearUnpinned}
            disabled={removableUnpinnedCount === 0}
            title={t("panels.map.layerManagerClearEphemeralTitle")}
            aria-label={t("panels.map.layerManagerClearEphemeral")}
            className="inline-flex h-6 shrink-0 items-center gap-1 whitespace-nowrap rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-40 cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
          >
            <Eraser className="h-3 w-3 shrink-0" /> {t("panels.map.layerManagerClearEphemeral")}
          </button>
        </div>
      }
      renderCollapsed={({ toggleCollapse }) => (
        <div className="flex items-center gap-1.5 min-w-0">
          <Layers3 className="h-3.5 w-3.5 shrink-0 text-sp-accent" />
          <span
            data-testid="gis-layer-manager-title"
            className="shrink-0 whitespace-nowrap text-xs font-semibold text-sp-text"
          >
            {t("panels.map.layerManagerTitle")}
          </span>
          <span
            data-testid="gis-layer-manager-count"
            className="shrink-0 whitespace-nowrap rounded-full bg-black/[0.06] px-1.5 py-0.5 text-xs font-mono tabular-nums text-sp-text-muted dark:bg-white/[0.08]"
          >
            {visibleCount}/{orderedLayers.length}
          </span>
          <button
            type="button"
            data-testid="gis-layer-manager-collapse-btn"
            data-no-drag="true"
            onClick={toggleCollapse}
            aria-expanded={false}
            aria-label={t("mapWorkbench.floatingCard.expandLayerStack")}
            title={t("mapWorkbench.floatingCard.expandLayerStack")}
            className="ml-0.5 inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-sp-text-muted hover:bg-black/[0.06] hover:text-sp-text dark:hover:bg-white/[0.08] cursor-pointer"
          >
            <Maximize2 className="h-3.5 w-3.5" />
          </button>
        </div>
      )}
    >
      {props.extraHeaderActions && (
        <div
          data-testid="gis-layer-manager-extra-actions"
          className="shrink-0 flex flex-wrap items-center gap-1.5 border-b border-sp-line bg-sp-surface/60 px-2.5 py-1.5"
        >
          {props.extraHeaderActions}
        </div>
      )}
      {hasAnySwipe && (
        <div
          data-testid="gis-layer-swipe-bar"
          className="shrink-0 space-y-1.5 border-b border-sp-line bg-sp-accent/5 px-2.5 py-2 text-xs"
        >
          <div className="flex items-center justify-between gap-2">
            {(() => {
              const summaryText = t("panels.map.layerManagerSwipeSummary", {
                left: swipeLeftLayer
                  ? formatCleanSwipeLayerTitle(swipeLeftLayer.title)
                  : t("panels.map.layerManagerSwipeUnset"),
                right: swipeRightLayer
                  ? formatCleanSwipeLayerTitle(swipeRightLayer.title)
                  : t("panels.map.layerManagerSwipeUnset"),
              });
              return (
                <span className="truncate font-medium text-sp-text" title={summaryText}>
                  {summaryText}
                </span>
              );
            })()}
            <button
              type="button"
              onClick={() => unifiedMapLayerStore.clearSwipe(props.workspaceId)}
              aria-label={t("panels.map.layerManagerSwipeClear")}
              className="shrink-0 text-sp-text-secondary hover:text-sp-text cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary rounded-sp-xs"
            >
              {t("panels.map.layerManagerSwipeClear")}
            </button>
          </div>
          {workspace.swipe.active && (
            <div className="flex items-center gap-2">
              <input
                type="range"
                aria-label={t("panels.map.layerManagerSwipePosition")}
                min="2"
                max="98"
                value={swipePct}
                onChange={(event) =>
                  unifiedMapLayerStore.setSwipeState(props.workspaceId, {
                    splitRatio: Number(event.target.value) / 100,
                  })
                }
                className="sp-range-slider min-w-0 flex-1"
              />
              <output className="w-9 text-right font-mono tabular-nums text-sp-text-secondary">
                {swipePct}%
              </output>
            </div>
          )}
        </div>
      )}

      <div
        role="list"
        aria-label={t("panels.map.layerManagerTitle")}
        className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto pb-1.5"
      >
        {groupSections.length === 0 ? (
          <p
            data-testid="gis-layer-empty-state"
            className="px-3 py-4 text-xs leading-5 text-sp-text-muted"
          >
            {t("panels.map.layerManagerEmptyAll")}
          </p>
        ) : (
          groupSections.map((section) => {
            const groupTitle = t(UNIFIED_LAYER_GROUP_LABEL_KEYS[section.groupId]);
            const groupVisible = workspace.groupVisible[section.groupId] ?? true;
            const isCollapsed = workspace.groupCollapsed[section.groupId] ?? false;
            return (
              <div
                key={section.groupId}
                data-testid={`gis-layer-group-${section.groupId}`}
                className="border-b border-sp-line last:border-b-0"
              >
                <div className="flex items-center justify-between bg-sp-canvas/60 px-2 py-1">
                  <button
                    type="button"
                    onClick={() => handleToggleGroupCollapsed(section.groupId)}
                    aria-expanded={!isCollapsed}
                    className="flex items-center gap-1 text-xs font-medium text-sp-text-secondary hover:text-sp-text cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary rounded-sp-xs"
                  >
                    <ChevronDown
                      className={cn("h-3 w-3 transition-transform", isCollapsed && "-rotate-90")}
                    />
                    <span>{groupTitle}</span>
                    <span
                      data-testid={`gis-layer-group-count-${section.groupId}`}
                      className="font-mono tabular-nums text-sp-text-muted"
                    >
                      ({section.layers.length})
                    </span>
                  </button>
                  <button
                    type="button"
                    onClick={() => handleToggleGroupVisible(section.groupId, !groupVisible)}
                    aria-label={t(
                      groupVisible
                        ? "panels.map.layerManagerGroupHide"
                        : "panels.map.layerManagerGroupShow",
                      { group: groupTitle },
                    )}
                    aria-pressed={groupVisible}
                    className={cn(
                      "inline-flex h-6 w-6 items-center justify-center rounded-sp-sm hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                      groupVisible ? "text-sp-text-secondary" : "text-sp-text-muted",
                    )}
                  >
                    {groupVisible ? <Eye className="h-3.5 w-3.5" /> : <EyeOff className="h-3.5 w-3.5" />}
                  </button>
                </div>
                {!isCollapsed && <div>{section.layers.map((layer) => renderLayerRow(layer))}</div>}
              </div>
            );
          })
        )}
      </div>

      {props.footer && (
        <div
          data-testid="gis-basemap-tiles-section"
          data-expanded={basemapOpen}
          className="shrink-0 border-t border-sp-line bg-sp-card/90"
        >
          <button
            type="button"
            data-testid="gis-basemap-tiles-toggle"
            aria-expanded={basemapOpen}
            aria-controls={`${panelId}-basemap-body`}
            aria-label={t("panels.map.basemapSectionTitle")}
            onClick={() => setBasemapOpen((prev) => !prev)}
            className="flex w-full items-center justify-between gap-2 px-2.5 py-1.5 text-left hover:bg-sp-hover cursor-pointer transition-colors outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
          >
            <span className="flex min-w-0 items-center gap-1.5">
              <MapIcon className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" />
              <span className="shrink-0 text-xs font-medium text-sp-text">
                {t("panels.map.basemapSectionTitle")}
              </span>
              {props.footerSummary && (
                <span
                  data-testid="gis-basemap-tiles-summary"
                  className="min-w-0 truncate rounded-full border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs leading-none text-sp-text-muted"
                  title={`${props.footerSummary.basemapLabel} · ${props.footerSummary.labelsLabel}`}
                >
                  {props.footerSummary.basemapLabel} · {props.footerSummary.labelsLabel}
                </span>
              )}
            </span>
            <ChevronDown
              className={cn(
                "h-3.5 w-3.5 shrink-0 text-sp-text-muted transition-transform",
                !basemapOpen && "-rotate-90",
              )}
            />
          </button>
          {basemapOpen && (
            <div
              id={`${panelId}-basemap-body`}
              data-testid="gis-basemap-tiles-body"
              className="max-h-[min(32vh,14rem)] overflow-y-auto border-t border-sp-line/70"
            >
              {props.footer}
            </div>
          )}
        </div>
      )}
    </FloatingMapCard>
  );
}
