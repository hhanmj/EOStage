import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  ChevronDown,
  Crosshair,
  Eraser,
  Eye,
  EyeOff,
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
  Download,
  FolderOpen,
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
import { formatCleanSwipeLayerTitle } from "@/components/desktop/GeeLayerStackAndSwipe";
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
  updateGeeMapLayer,
  type GeeMapLayerItem,
} from "@/lib/geeCloudSuiteClient";
import type { MapLayerSourceKind } from "@/lib/mapLayers/types";
import { cn } from "@/lib/utils";
import {
  assignSwipeSlot,
  clearEphemeralLayers,
  clearSwipe,
  getMapLayerStoreSnapshot,
  getWorkspaceCloudSnapshot,
  isLayerEffectivelyVisible,
  removeLayer,
  reorderLayer,
  requestZoomToLayer,
  selectOrderedLayers,
  selectWorkspaceState,
  setLayerOpacity,
  setLayerPinned,
  setLayerVisibility,
  setSwipePosition,
  subscribeMapLayerStore,
  type CloudMapLayerItem,
  type MapLayerOrigin,
  type MapLayerPersistence,
  type MapLayerRecord,
  type MapWorkspaceId,
} from "@/lib/mapLayerStore";
import {
  getMapLayerRegistrySnapshot,
  isRegistryRasterLayer,
  removeLayer as removeRegistryLayer,
  reorderLayer as reorderRegistryLayer,
  requestZoomToLayer as requestRegistryZoomToLayer,
  selectRegistryGroupedLayers,
  selectWorkspaceBucket,
  setBlendMode,
  setOpacity as setRegistryOpacity,
  setPinned as setRegistryPinned,
  setSwipeState as setRegistrySwipeState,
  setVisibility as setRegistryVisibility,
  subscribeMapLayerRegistry,
} from "@/lib/mapLayers/mapLayerRegistry";
import type { MapLayerBlendMode, MapLayerRecord as RegistryMapLayerRecord } from "@/lib/mapLayers/types";
import {
  buildContinuousLegendVisual,
  formatColorbarTickValue,
  normalizePaletteColor,
  stripStaticDemReducerSuffix,
} from "./RasterColorbarLegendCard";

export interface GisLayerManagerPanelProps {
  workspaceId: MapWorkspaceId;
  /**
   * Map-level extra controls rendered as the compact footer strip (basemap chips,
   * place labels, 3D terrain, local archive loading, ...).
   */
  footer?: ReactNode;
  /**
   * Compact summary for the collapsed "底图与注记" accordion header, e.g.
   * `{ basemapLabel: "ArcGIS 卫星", labelsLabel: "影像注记" }`. When present the
   * footer is collapsed by default and only revealed by the toggle row.
   */
  footerSummary?: { basemapLabel: string; labelsLabel: string };
  /**
   * True only when the active renderer genuinely supports swipe comparison
   * (swipe-eligible cloud, local, and geo-compute raster layers). Zero dead
   * swipe buttons in 3D or for unsupported layers.
   */
  swipeSupported?: boolean;
  onFocusBounds?: (bbox: Bbox) => void;
  /** Sets a vector/polygon or bounded layer as the active workspace study AOI. */
  onSetLayerAsAoi?: (layer: MapLayerRecord) => void;
  /** Whether pixel/coordinate probe mode is currently active. */
  probeModeActive?: boolean;
  /** Toggles pixel/coordinate probe mode on the map canvas. */
  onToggleProbeMode?: () => void;
  onToggleGeeLayer?: (geeLayerId: string, visible: boolean) => void;
  onOpacityGeeLayer?: (geeLayerId: string, opacity: number) => void;
  onPinGeeLayer?: (geeLayerId: string, pinned: boolean) => void;
  onRemoveGeeLayer?: (geeLayerId: string) => void;
  onClearUnpinnedGeeLayers?: () => void;
  onSwipeGeeChange?: (patch: {
    enabled: boolean;
    leftLayerId: string | null;
    rightLayerId: string | null;
    positionPct: number;
  }) => void;
  onZoomGeeBbox?: (bbox: Bbox) => void;
  onToggleAgentLayer?: (agentLayerId: string) => void;
  onRemoveAgentLayer?: (agentLayerId: string) => void;
  onToggleGeodataVisible?: (visible: boolean) => void;
  onClearGeodataOverlay?: () => void;
  onClearLocalPmTiles?: () => void;
  /** Clears unpinned pinned quicklook previews when the clear-ephemeral sweep removes them. */
  onClearPinnedPreviews?: () => void;
  /** Per-ID removal so a mixed pinned/unpinned clear keeps pinned previews. */
  onRemovePinnedPreview?: (sceneId: string) => void;
  /** Whether the active AOI geometry supports interactive vertex editing. */
  canEditAoi?: boolean;
  /** Whether interactive AOI vertex-edit mode is currently active. */
  editingVertices?: boolean;
  /** Toggles interactive AOI vertex-edit mode from the `aoi:active` layer row. */
  onToggleEditVertices?: () => void;
  /**
   * True when a bottom-left RasterColorbarLegendCard is mounted on the map
   * canvas, tightening the panel's vertical cap so the footer never collides
   * with the colorbar card.
   */
  hasColorbarLegend?: boolean;
  /** Exports an AOI or local/GEE vector layer to GeoJSON / KML / KMZ / Shapefile. */
  onExportVectorLayer?: (
    layer: MapLayerRecord,
    format: SpatialVectorExportFormat,
    features: Record<string, unknown>[],
  ) => Promise<ExportWorkbenchVectorResult>;
  /** Reveals an exported file in Finder / File Explorer. */
  onRevealExportedFile?: (path: string) => Promise<unknown> | void;
  /** Default corner anchor inside the map canvas (defaults to top-left, clear of the left vertical toolbar). */
  defaultAnchor?: FloatingMapCardAnchor;
  /** Safe inset padding (px) from the map canvas edges. */
  insets?: FloatingMapCardInsets;
  /** Directional safe clamping insets inside the map canvas (e.g. clearing left vertical MapToolbar). */
  safeInsets?: Partial<FloatingMapCardInsets>;
  /** Controlled collapsed state for the floating card. */
  collapsed?: boolean;
  /** Initial collapsed state when uncontrolled. */
  defaultCollapsed?: boolean;
  /** Callback when collapsed state changes. */
  onCollapsedChange?: (collapsed: boolean) => void;
  /** Optional ref to the map canvas container used for drag clamping. */
  boundsContainerRef?: RefObject<HTMLElement | null>;
  /** Optional ref forwarded to the floating card surface (used for outside-click detection). */
  surfaceRef?: RefObject<HTMLDivElement | null>;
  /** Optional outer dock className override. */
  floatingClassName?: string;
  /** Optional inline style merged onto the floating wrapper. */
  floatingStyle?: CSSProperties;
}

type LayerManagerGroupKey =
  | "study_area_vector"
  | MapLayerSourceKind
  | "geo_catalog";

const SOURCE_KIND_GROUP_ORDER: readonly LayerManagerGroupKey[] = [
  "study_area_vector",
  "insar_deck",
  "local_file",
  "gee_cloud",
  "geo_catalog",
];

function registrySourceKindToGroupKey(sourceKind: MapLayerSourceKind): LayerManagerGroupKey {
  switch (sourceKind) {
    case "insar_deck":
      return "insar_deck";
    case "local_file":
      return "local_file";
    case "gee_cloud":
      return "gee_cloud";
    case "geo_compute":
    case "catalog_overlay":
      return "geo_catalog";
  }
}

function resolveLayerSourceKindGroup(layer: MapLayerRecord): LayerManagerGroupKey {
  if (layer.origin === "aoi" || layer.kind === "aoi") {
    return "study_area_vector";
  }
  if (layer.origin === "insar" || layer.kind === "insar_deck") {
    return "insar_deck";
  }
  if (layer.origin === "local" || layer.kind === "local_artifact") {
    return "local_file";
  }
  if (layer.origin === "gee") {
    return "gee_cloud";
  }
  // Geo-compute outputs and catalog overlays fold into the canonical merged
  // "GeoCompute & Catalog" group.
  return "geo_catalog";
}

function sourceKindGroupLabelKey(sourceKind: LayerManagerGroupKey) {
  switch (sourceKind) {
    case "local_file":
      return "panels.map.layerManagerGroupLocalFile" as const;
    case "gee_cloud":
      return "panels.map.layerManagerGroupGeeCloud" as const;
    case "geo_compute":
      return "panels.map.layerManagerGroupGeoCompute" as const;
    case "study_area_vector":
      return "panels.map.layerManagerGroupStudyAreaVector" as const;
    case "catalog_overlay":
      return "panels.map.layerManagerGroupCatalogOverlay" as const;
    case "insar_deck":
      return "panels.map.layerManagerGroupInsarDeck" as const;
    case "geo_catalog":
      return "panels.map.layerManagerGroupGeoComputeCatalog" as const;
  }
}

/**
 * Adapts a registry-native record into the legacy unified-stack row shape so
 * the panel renders one consistent row model. Registry rows keep their bare
 * id (never a `gee:` shell). Identity (`kind` / `origin`) is assigned by the
 * record's explicit sourceKind so local, InSAR and compute/catalog layers are
 * NEVER labeled as GEE or as generic external overlays.
 */
function registryRecordToPanelRow(record: RegistryMapLayerRecord): MapLayerRecord {
  const spec = record.renderSpec;
  const isVector = spec.renderKind === "vector_geojson";
  const isRaster =
    spec.renderKind === "raster_tiles" ||
    spec.renderKind === "raster_image" ||
    spec.renderKind === "hillshade_mdow";
  const bbox = record.bbox
    ? {
        west: record.bbox[0],
        south: record.bbox[1],
        east: record.bbox[2],
        north: record.bbox[3],
        crs: "EPSG:4326",
      }
    : null;
  let kind: MapLayerRecord["kind"];
  let origin: MapLayerOrigin;
  switch (record.sourceKind) {
    case "local_file":
      kind = isVector ? "local_vector" : "local_raster";
      origin = "local";
      break;
    case "insar_deck":
      kind = "insar_deck";
      origin = "insar";
      break;
    case "geo_compute":
      kind = isVector ? "external_vector" : "external_raster";
      origin = "geo_compute";
      break;
    case "catalog_overlay":
      kind = isVector ? "external_vector" : "external_raster";
      origin = "external";
      break;
    default:
      kind = isVector ? "gee_vector" : "gee_raster";
      origin = "gee";
  }
  return {
    id: record.id,
    workspaceId: record.workspaceId,
    kind,
    group: isVector ? "vector" : "overlay",
    origin,
    title: record.title,
    subtitle: record.subtitle ?? record.sourceKind,
    persistence: "ephemeral",
    visible: record.visible,
    opacity: record.opacity,
    pinned: record.pinned,
    removable: record.removable,
    reorderable: record.reorderable,
    swipeEligible: isRaster,
    status: record.status,
    errorMessage: record.error ?? null,
    capabilities: { flat: true, globe: true },
    legend: record.legend,
    source: {
      bbox,
      imageUrl:
        spec.renderKind === "raster_image" || spec.renderKind === "hillshade_mdow"
          ? spec.imageUrl
          : spec.renderKind === "raster_tiles"
            ? (spec.previewDataUrl ?? null)
            : null,
      tileUrlTemplate: spec.renderKind === "raster_tiles" ? spec.tileUrlTemplate : null,
      geojson: isVector ? (spec.data as Record<string, unknown>) : null,
    },
    external: false,
  };
}

/** Resolves the registry record backing a unified-stack row (bare cloud id). */
function resolveRegistryBackingId(layer: MapLayerRecord): string | null {
  if (layer.source.geeLayerId) return layer.source.geeLayerId;
  if (layer.id.startsWith("gee:")) return layer.id.slice("gee:".length);
  return null;
}

function resolveLayerSwatchColor(layer: MapLayerRecord): string {
  const itemColor = layer.legend.items?.[0]?.color;
  if (typeof itemColor === "string" && itemColor.trim().length > 0) {
    return normalizePaletteColor(itemColor);
  }
  const palette = layer.legend.continuous?.palette;
  if (Array.isArray(palette) && palette.length > 0) {
    const lastValid = [...palette]
      .reverse()
      .find((entry) => typeof entry === "string" && entry.trim().length > 0);
    if (lastValid) {
      return normalizePaletteColor(lastValid);
    }
  }
  return "#94a3b8";
}

const DEM_GEODATA_LABEL_RE =
  /(?:^|[:_\s-])dem(?:$|[:_\s-])|\b(?:cop30|cop90|fabdem|srtm|nasadem|aw3d30|aster[\s_-]*gdem|gem[-_]?15|nisar_dem|elevation)\b|高程/i;

function originLabelKey(origin: MapLayerOrigin, layer?: Pick<MapLayerRecord, "id" | "title"> | null) {
  switch (origin) {
    case "aoi":
      return "panels.map.layerManagerOriginAoi" as const;
    case "workbench":
      return "panels.map.layerManagerOriginWorkbench" as const;
    case "preview":
      return "panels.map.layerManagerOriginPreview" as const;
    case "geodata": {
      const hint = `${layer?.id ?? ""} ${layer?.title ?? ""}`.trim();
      if (hint && !DEM_GEODATA_LABEL_RE.test(hint)) {
        return "panels.map.layerManagerOriginRaster" as const;
      }
      return "panels.map.layerManagerOriginGeodata" as const;
    }
    case "local":
      return "panels.map.layerManagerOriginLocal" as const;
    case "agent":
      return "panels.map.layerManagerOriginAgent" as const;
    case "gee":
      return "panels.map.layerManagerOriginGee" as const;
    case "geo_compute":
      return "panels.map.layerManagerOriginGeoCompute" as const;
    case "external":
      return "panels.map.layerManagerOriginExternal" as const;
    case "insar":
      return "panels.map.layerManagerOriginInsar" as const;
  }
}

function originBadgeToneClass(origin: MapLayerOrigin): string {
  switch (origin) {
    case "local":
      return "border-sp-token-aoi-border bg-sp-token-aoi-bg text-sp-token-aoi-ink";
    case "geo_compute":
      return "border-sp-token-skill-border bg-sp-token-skill-bg text-sp-token-skill-ink";
    case "insar":
      return "border-sp-accent/35 bg-sp-accent/15 text-sp-accent";
    case "gee":
      return "border-sp-accent/35 bg-sp-accent/15 text-sp-accent";
    case "preview":
    case "geodata":
    case "external":
      return "border-sp-token-dataset-border bg-sp-token-dataset-bg text-sp-token-dataset-ink";
    case "aoi":
    case "workbench":
    case "agent":
      return "border-sp-line bg-sp-canvas text-sp-text-muted";
  }
}

const LAYER_KIND_LABEL_KEYS = {
  local_vector: "panels.map.layerManagerKindLocalVector",
  local_raster: "panels.map.layerManagerKindLocalRaster",
  local_file: "panels.map.layerManagerKindLocalFile",
  local_artifact: "panels.map.layerManagerKindLocalFile",
  geo_compute: "panels.map.layerManagerKindGeoCompute",
  geo_vector: "panels.map.layerManagerKindGeoVector",
  gee_cloud: "panels.map.layerManagerKindGeeCloud",
  gee: "panels.map.layerManagerKindGeeCloud",
  gee_raster: "panels.map.layerManagerKindGeeRaster",
  gee_vector: "panels.map.layerManagerKindGeeVector",
  catalog_overlay: "panels.map.layerManagerKindCatalogOverlay",
  insar_deck: "panels.map.layerManagerKindInsarDeck",
  dem_geodata: "panels.map.layerManagerKindDemGeodata",
  external_raster: "panels.map.layerManagerKindExternalRaster",
  external_vector: "panels.map.layerManagerKindExternalVector",
  scene_footprint: "panels.map.layerManagerKindSceneFootprint",
  agent_synced: "panels.map.layerManagerKindAgentSynced",
} as const;

type LayerKindLabelKey = (typeof LAYER_KIND_LABEL_KEYS)[keyof typeof LAYER_KIND_LABEL_KEYS];

const RAW_SNAKE_ENUM_RE = /^[a-z][a-z0-9]*(?:_[a-z0-9]+)+$/;

function resolveLayerKindLabelKey(value: string): LayerKindLabelKey | null {
  const normalized = value.trim().toLowerCase();
  if (normalized in LAYER_KIND_LABEL_KEYS) {
    return LAYER_KIND_LABEL_KEYS[normalized as keyof typeof LAYER_KIND_LABEL_KEYS];
  }
  return null;
}

function formatLayerSubtitle(
  layer: MapLayerRecord,
  t: ReturnType<typeof useI18n>["t"],
): string {
  const raw = (layer.subtitle ?? "").trim();
  if (!raw) {
    return layer.title;
  }
  const directKey = resolveLayerKindLabelKey(raw);
  if (directKey) {
    return t(directKey);
  }
  if (RAW_SNAKE_ENUM_RE.test(raw)) {
    const kindKey = resolveLayerKindLabelKey(layer.kind);
    return t(kindKey ?? originLabelKey(layer.origin, layer));
  }
  return raw;
}

function persistenceLabelKey(persistence: MapLayerPersistence) {
  switch (persistence) {
    case "system":
      return "panels.map.layerManagerPersistenceSystem" as const;
    case "ephemeral":
      return "panels.map.layerManagerPersistenceEphemeral" as const;
    case "persistent":
      return "panels.map.layerManagerPersistencePersistent" as const;
  }
}

function hasValidLayerBbox(bbox: Bbox | null | undefined): bbox is Bbox {
  if (!bbox) return false;
  return (
    Number.isFinite(bbox.west) &&
    Number.isFinite(bbox.south) &&
    Number.isFinite(bbox.east) &&
    Number.isFinite(bbox.north) &&
    bbox.west < bbox.east &&
    bbox.south < bbox.north
  );
}

function LayerLegendStrip({
  layer,
  legendLabel,
  continuousLabel,
  suppressContinuous,
}: {
  layer: MapLayerRecord;
  legendLabel: string;
  continuousLabel: string;
  suppressContinuous?: boolean;
}) {
  const { continuous, items } = layer.legend;
  if (
    !suppressContinuous &&
    continuous &&
    Array.isArray(continuous.palette) &&
    continuous.palette.length >= 2 &&
    continuous.palette.every((c) => typeof c === "string" && c.trim().length > 0) &&
    Number.isFinite(continuous.min) &&
    Number.isFinite(continuous.max)
  ) {
    const layerMeta = layer as {
      colormapId?: string | null;
      zeroAnchored?: boolean;
    };
    const visual = buildContinuousLegendVisual({
      palette: continuous.palette.map((c) => normalizePaletteColor(c)),
      min: continuous.min,
      max: continuous.max,
      colormapId: continuous.colormapId ?? layerMeta.colormapId ?? null,
      zeroAnchored: continuous.zeroAnchored ?? layerMeta.zeroAnchored,
    });
    return (
      <div
        data-testid="gis-layer-legend"
        className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1.5"
      >
        <div className="mb-1 flex items-center justify-between text-xs text-sp-text-secondary">
          <span>
            {continuousLabel}
            {continuous.unit ? ` · ${continuous.unit}` : ""}
          </span>
          <span className="tabular-nums text-sp-text-muted">{Math.round(layer.opacity * 100)}%</span>
        </div>
        <div
          data-testid="gis-layer-legend-gradient"
          data-zero-pct={visual.zeroPct !== null ? visual.zeroPct.toFixed(2) : undefined}
          className="relative h-2 w-full rounded-full border border-sp-line/60"
          style={{ background: visual.gradientCss, opacity: Math.max(0.15, layer.opacity) }}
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
          <span>{formatColorbarTickValue(continuous.min)}</span>
          {visual.isZeroAnchored && visual.zeroPct !== null && visual.zeroPct >= 10 && visual.zeroPct <= 90 && (
            <span
              data-testid="gis-layer-legend-zero-tick"
              className="absolute top-0 -translate-x-1/2"
              style={{ left: `${visual.zeroPct}%` }}
            >
              0
            </span>
          )}
          <span>{formatColorbarTickValue(continuous.max)}</span>
        </div>
      </div>
    );
  }
  if (!items || items.length === 0) return null;
  return (
    <div
      data-testid="gis-layer-legend"
      className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1.5"
    >
      <div className="mb-1 flex items-center justify-between text-xs text-sp-text-secondary">
        <span>{legendLabel}</span>
        <span className="tabular-nums text-sp-text-muted">{Math.round(layer.opacity * 100)}%</span>
      </div>
      <div className="flex flex-wrap gap-x-3 gap-y-1">
        {items.map((item) => {
          const ringColor =
            item.ringColor ?? (item.color.trim().toLowerCase() === "#ffffff" ? "#0f172a" : undefined);
          return (
            <span key={`${item.label}-${item.color}`} className="inline-flex items-center gap-1 text-xs text-sp-text">
              <span
                className="h-2.5 w-2.5 shrink-0 rounded-full"
                style={{
                  background: item.color,
                  opacity: Math.max(0.2, layer.opacity),
                  ...(ringColor ? { boxShadow: `0 0 0 1.5px ${ringColor}` } : null),
                }}
              />
              {item.label}
            </span>
          );
        })}
      </div>
    </div>
  );
}

/** Kinds managed by the panel footer strip instead of stack rows. */
const FOOTER_MANAGED_KINDS = new Set<MapLayerRecord["kind"]>(["basemap", "place_labels", "terrain"]);

/**
 * Unified workspace-scoped GIS Layer Manager:
 * Groups layers cleanly by `sourceKind` (`local_file`, `gee_cloud`, `geo_compute`,
 * `catalog_overlay`, `insar_deck`) with middle-ellipsis filename truncation,
 * drag-and-drop + keyboard Z-order reordering, polished 14px circular-thumb
 * opacity slider, one-click Zoom to Layer & Set as AOI actions, conditional L/R
 * swipe slots, pixel probe toggle, and collapsible basemap footer.
 */

const SPATIAL_VECTOR_EXPORT_FORMATS = [
  { format: "geojson", labelKey: "panels.map.layerManagerExportFormatGeojson", ext: ".geojson" },
  { format: "kml", labelKey: "panels.map.layerManagerExportFormatKml", ext: ".kml" },
  { format: "kmz", labelKey: "panels.map.layerManagerExportFormatKmz", ext: ".kmz" },
  { format: "shp", labelKey: "panels.map.layerManagerExportFormatShp", ext: ".shp" },
] as const;

const NON_EXPORTABLE_VECTOR_KINDS = new Set<string>([
  "gee_raster",
  "local_raster",
  "insar_deck",
  "preview",
  "dem_geodata",
  "local_pmtiles",
  "basemap",
  "terrain",
  "scene_footprint",
  "agent_synced",
  "place_labels",
]);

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
  layer: MapLayerRecord,
  geeLayer?: GeeMapLayerItem | null,
): Record<string, unknown>[] {
  const rawGeojson = layer.source?.geojson ?? geeLayer?.vectorGeoJson ?? null;
  const baseProps: Record<string, unknown> = { name: layer.title };
  if (layer.subtitle) baseProps.subtitle = layer.subtitle;
  if (layer.kind === "aoi" || layer.origin === "aoi") baseProps.source = "working_aoi";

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

  const bbox = layer.source?.bbox;
  if (
    (layer.kind === "aoi" || layer.origin === "aoi") &&
    bbox &&
    Number.isFinite(bbox.west) &&
    Number.isFinite(bbox.south) &&
    Number.isFinite(bbox.east) &&
    Number.isFinite(bbox.north) &&
    bbox.west < bbox.east &&
    bbox.south < bbox.north
  ) {
    return [
      {
        type: "Feature",
        properties: {
          ...baseProps,
          bbox: [bbox.west, bbox.south, bbox.east, bbox.north],
        },
        geometry: {
          type: "Polygon",
          coordinates: [
            [
              [bbox.west, bbox.south],
              [bbox.east, bbox.south],
              [bbox.east, bbox.north],
              [bbox.west, bbox.north],
              [bbox.west, bbox.south],
            ],
          ],
        },
      },
    ];
  }

  return [];
}

export function isVectorLayerExportable(
  layer: MapLayerRecord,
  geeLayer?: GeeMapLayerItem | null,
): boolean {
  if (NON_EXPORTABLE_VECTOR_KINDS.has(layer.kind)) return false;
  const isCandidate =
    layer.kind === "aoi" ||
    layer.origin === "aoi" ||
    layer.kind === "gee_vector" ||
    layer.kind === "external_vector" ||
    layer.group === "vector";
  if (!isCandidate) return false;
  return buildExportableVectorFeatures(layer, geeLayer).length > 0;
}

export function GisLayerManagerPanel(props: GisLayerManagerPanelProps) {
  const { t } = useI18n();
  const panelId = useId();
  const snapshot = useSyncExternalStore(
    subscribeMapLayerStore,
    getMapLayerStoreSnapshot,
    getMapLayerStoreSnapshot,
  );
  const workspace = selectWorkspaceState(snapshot, props.workspaceId);
  // Registry subscription: the MapLayerRegistry is the single source of truth
  // for cloud / local / compute / InSAR deck layers, so the panel re-renders
  // when registry-only mutations (restyle, blend mode, direct registrations)
  // land even though the legacy unified-stack state object is unchanged.
  const registrySnapshot = useSyncExternalStore(
    subscribeMapLayerRegistry,
    getMapLayerRegistrySnapshot,
    getMapLayerRegistrySnapshot,
  );
  // Legacy-compatible cloud view derived straight from the registry (no dual
  // storage): used for restyle editing and registry-backed row metadata.
  const cloudLayersById = useMemo(() => {
    const byId = new Map<string, CloudMapLayerItem>();
    for (const item of getWorkspaceCloudSnapshot(props.workspaceId).layers) {
      byId.set(item.id, item);
    }
    return byId;
  }, [registrySnapshot, props.workspaceId]);
  const orderedLayers = selectOrderedLayers(snapshot, props.workspaceId).filter(
    (layer) => !FOOTER_MANAGED_KINDS.has(layer.kind),
  );

  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [collapsedGroups, setCollapsedGroups] = useState<Record<LayerManagerGroupKey, boolean>>({
    local_file: false,
    gee_cloud: false,
    geo_compute: false,
    study_area_vector: false,
    catalog_overlay: false,
    insar_deck: false,
    geo_catalog: false,
  });
  const [dragId, setDragId] = useState<string | null>(null);
  const [dragOverId, setDragOverId] = useState<string | null>(null);
  // Basemap / tiles / workbench / token controls stay collapsed by default so the
  // popover opens laser-focused on the active map-layer stack.
  const [basemapOpen, setBasemapOpen] = useState(false);

  const registryBucket = useMemo(
    () => selectWorkspaceBucket(registrySnapshot, props.workspaceId),
    [registrySnapshot, props.workspaceId],
  );
  const normalizeSwipeSlotId = (id: string | null | undefined): string | null => {
    if (!id) return null;
    if (workspace.layersById[id]) return id;
    if (registryBucket.layersById[id]) return id;
    if (id.startsWith("gee:")) {
      const bare = id.slice("gee:".length);
      if (bare && registryBucket.layersById[bare]) return bare;
    }
    return null;
  };
  const resolveSwipeSlotRow = (id: string | null | undefined): { id: string; title: string } | null => {
    const normalized = normalizeSwipeSlotId(id);
    if (!normalized) return null;
    const storeRow = workspace.layersById[normalized];
    if (storeRow) return storeRow;
    const regRow = registryBucket.layersById[normalized];
    if (regRow) return { id: regRow.id, title: regRow.title };
    return null;
  };
  const resolveEffectiveSwipeSlot = (
    storeSlotId: string | null | undefined,
    registrySlotId: string | null | undefined,
  ): string | null => {
    const fromStore = normalizeSwipeSlotId(storeSlotId);
    if (fromStore) return fromStore;
    if (!registrySlotId) return null;
    if (workspace.layersById[`gee:${registrySlotId}`]) return `gee:${registrySlotId}`;
    if (registryBucket.layersById[registrySlotId]) return registrySlotId;
    return null;
  };
  const effectiveSwipeLeftId = resolveEffectiveSwipeSlot(
    workspace.swipe.leftLayerId,
    registryBucket.swipe.leftLayerId,
  );
  const effectiveSwipeRightId = resolveEffectiveSwipeSlot(
    workspace.swipe.rightLayerId,
    registryBucket.swipe.rightLayerId,
  );
  const effectiveSwipeEnabled = Boolean(
    effectiveSwipeLeftId && effectiveSwipeRightId && effectiveSwipeLeftId !== effectiveSwipeRightId,
  );
  const effectiveSwipePos =
    workspace.swipe.leftLayerId || workspace.swipe.rightLayerId
      ? workspace.swipe.positionPct
      : registryBucket.swipe.positionPct;
  const swipeLeftLayer = resolveSwipeSlotRow(effectiveSwipeLeftId);
  const swipeRightLayer = resolveSwipeSlotRow(effectiveSwipeRightId);
  const hasAnySwipe = Boolean(swipeLeftLayer || swipeRightLayer);

  const syncGeeSwipeIfApplicable = (nextLeftId: string | null, nextRightId: string | null, nextPos: number) => {
    const resolveBackendSwipeId = (id: string | null): string | null => {
      const normalized = normalizeSwipeSlotId(id);
      if (!normalized) return null;
      const storeRow = workspace.layersById[normalized];
      if (storeRow?.source.geeLayerId) return storeRow.source.geeLayerId;
      if (!storeRow && registryBucket.layersById[normalized]) return normalized;
      return null;
    };
    const leftId = resolveBackendSwipeId(nextLeftId);
    const rightId = resolveBackendSwipeId(nextRightId);
    // Never call onSwipeGeeChange with a nullified non-GEE slot (e.g. preview:*
    // or geodata:active), because setGeeSwipeState writes back into workspace.swipe
    // and would clobber the non-GEE slot.
    if ((nextLeftId && !leftId) || (nextRightId && !rightId)) {
      return;
    }
    props.onSwipeGeeChange?.({
      enabled: Boolean(leftId && rightId && leftId !== rightId),
      leftLayerId: leftId,
      rightLayerId: rightId,
      positionPct: nextPos,
    });
  };

  const applyLayerVisibility = (layer: MapLayerRecord, nextVisible: boolean) => {
    if (layer.visible === nextVisible) return;
    if (isRegistryNativeRow(layer)) {
      // Registry-native rows mutate MapLayerRegistry directly.
      setRegistryVisibility(props.workspaceId, layer.id, nextVisible);
    } else {
      setLayerVisibility(props.workspaceId, layer.id, nextVisible);
    }
    if (layer.source.geeLayerId) {
      props.onToggleGeeLayer?.(layer.source.geeLayerId, nextVisible);
    }
    if (layer.source.agentLayerId) {
      props.onToggleAgentLayer?.(layer.source.agentLayerId);
    }
    if (layer.kind === "dem_geodata") {
      props.onToggleGeodataVisible?.(nextVisible);
    }
  };

  const handleToggleVisible = (layer: MapLayerRecord) => {
    applyLayerVisibility(layer, !layer.visible);
  };

  const handleToggleSourceKindGroupVisible = (groupLayers: MapLayerRecord[], nextVisible: boolean) => {
    for (const layer of groupLayers) {
      applyLayerVisibility(layer, nextVisible);
    }
  };

  const handleOpacityChange = (layer: MapLayerRecord, nextOpacity: number) => {
    if (isRegistryNativeRow(layer)) {
      setRegistryOpacity(props.workspaceId, layer.id, nextOpacity);
    } else {
      setLayerOpacity(props.workspaceId, layer.id, nextOpacity);
    }
    if (layer.source.geeLayerId) {
      props.onOpacityGeeLayer?.(layer.source.geeLayerId, nextOpacity);
    }
  };

  const handleTogglePin = (layer: MapLayerRecord) => {
    const nextPinned = !layer.pinned;
    if (isRegistryNativeRow(layer)) {
      setRegistryPinned(props.workspaceId, layer.id, nextPinned);
    } else {
      setLayerPinned(props.workspaceId, layer.id, nextPinned);
    }
    if (layer.source.geeLayerId) {
      props.onPinGeeLayer?.(layer.source.geeLayerId, nextPinned);
    }
  };

  const handleFocusLayer = (layer: MapLayerRecord) => {
    if (!layer.source.bbox) return;
    if (isRegistryNativeRow(layer)) {
      requestRegistryZoomToLayer(props.workspaceId, layer.id);
    } else {
      requestZoomToLayer(props.workspaceId, layer.id);
    }
    props.onFocusBounds?.(layer.source.bbox);
    if (layer.source.geeLayerId) {
      props.onZoomGeeBbox?.(layer.source.bbox);
    }
  };

  const handleRemoveLayer = (layer: MapLayerRecord) => {
    if (isRegistryNativeRow(layer)) {
      // Registry-native rows are removed from MapLayerRegistry directly.
      removeRegistryLayer(props.workspaceId, layer.id);
    } else {
      removeLayer(props.workspaceId, layer.id);
    }
    if (layer.source.geeLayerId) {
      props.onRemoveGeeLayer?.(layer.source.geeLayerId);
    }
    if (layer.source.agentLayerId) {
      props.onRemoveAgentLayer?.(layer.source.agentLayerId);
    }
    if (layer.kind === "dem_geodata") {
      props.onClearGeodataOverlay?.();
    }
    // PMTiles teardown is strictly id-bound: removing an InSAR / registry
    // layer must NEVER unload the user's loaded local .pmtiles package.
    if (layer.id === "local:pmtiles") {
      props.onClearLocalPmTiles?.();
    }
    if (expandedId === layer.id) setExpandedId(null);
  };

  const handleClearEphemeral = () => {
    const cleared = clearEphemeralLayers(props.workspaceId);
    if (cleared.some((id) => id.startsWith("gee:"))) {
      props.onClearUnpinnedGeeLayers?.();
    }
    if (cleared.includes("geodata:active")) {
      props.onClearGeodataOverlay?.();
    }
    for (const id of cleared) {
      if (!id.startsWith("preview:")) continue;
      const sceneId = id.slice("preview:".length).split(":")[0] ?? "";
      if (sceneId) props.onRemovePinnedPreview?.(sceneId);
    }
  };

  const handleAssignSwipe = (side: "left" | "right", layerId: string | null) => {
    const nextLeft =
      side === "left"
        ? layerId
        : layerId && effectiveSwipeLeftId === layerId
          ? null
          : effectiveSwipeLeftId;
    const nextRight =
      side === "right"
        ? layerId
        : layerId && effectiveSwipeRightId === layerId
          ? null
          : effectiveSwipeRightId;
    const isRegistryNativeId = (id: string | null): boolean =>
      Boolean(id && !workspace.layersById[id] && registryBucket.layersById[id]);
    const isRegistryNativeTarget = isRegistryNativeId(layerId);
    const toRegSlot = (id: string | null): string | null => {
      if (!id) return null;
      if (id.startsWith("gee:")) return id.slice("gee:".length);
      if (registryBucket.layersById[id]) return id;
      return null;
    };
    if (
      isRegistryNativeTarget ||
      (!layerId && !workspace.swipe.leftLayerId && !workspace.swipe.rightLayerId)
    ) {
      // Clear any store-side slot on the side being replaced so workspace.swipe
      // never shadows the newly selected registry-native layer.
      if (side === "left" && workspace.swipe.leftLayerId) {
        assignSwipeSlot(props.workspaceId, "left", null);
      } else if (side === "right" && workspace.swipe.rightLayerId) {
        assignSwipeSlot(props.workspaceId, "right", null);
      }
      const regLeft = toRegSlot(nextLeft);
      const regRight = toRegSlot(nextRight);
      setRegistrySwipeState(props.workspaceId, {
        enabled: Boolean(regLeft && regRight && regLeft !== regRight),
        leftLayerId: regLeft,
        rightLayerId: regRight,
        positionPct: effectiveSwipePos,
      });
    } else {
      assignSwipeSlot(props.workspaceId, side, layerId);
      // Preserve an opposite registry-native slot that mirrorSwipeToRegistry
      // cannot see inside workspace.swipe.
      if (
        isRegistryNativeId(nextLeft) ||
        isRegistryNativeId(nextRight) ||
        (layerId === null && (registryBucket.swipe.leftLayerId || registryBucket.swipe.rightLayerId))
      ) {
        const regLeft = toRegSlot(nextLeft);
        const regRight = toRegSlot(nextRight);
        setRegistrySwipeState(props.workspaceId, {
          enabled: Boolean(regLeft && regRight && regLeft !== regRight),
          leftLayerId: regLeft,
          rightLayerId: regRight,
          positionPct: effectiveSwipePos,
        });
      }
    }
    syncGeeSwipeIfApplicable(nextLeft, nextRight, effectiveSwipePos);
  };

  const handleSwipePos = (positionPct: number) => {
    const prevRegSwipe = registryBucket.swipe;
    setSwipePosition(props.workspaceId, positionPct);
    if (prevRegSwipe.leftLayerId || prevRegSwipe.rightLayerId) {
      setRegistrySwipeState(props.workspaceId, {
        ...prevRegSwipe,
        positionPct,
      });
    }
    syncGeeSwipeIfApplicable(effectiveSwipeLeftId, effectiveSwipeRightId, positionPct);
  };

  const handleClearSwipe = () => {
    clearSwipe(props.workspaceId);
    setRegistrySwipeState(props.workspaceId, {
      enabled: false,
      leftLayerId: null,
      rightLayerId: null,
      positionPct: 50,
    });
    props.onSwipeGeeChange?.({
      enabled: false,
      leftLayerId: null,
      rightLayerId: null,
      positionPct: 50,
    });
  };

  const [restyleOpenId, setRestyleOpenId] = useState<string | null>(null);
  const [restyleMin, setRestyleMin] = useState<string>("");
  const [restyleMax, setRestyleMax] = useState<string>("");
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

  const activeAoiLayer = workspace.layersById["aoi:active"];
  const activeAoiFingerprint = useMemo(() => {
    if (!activeAoiLayer) return "";
    const bbox = activeAoiLayer.source?.bbox;
    const bboxKey = bbox ? `${bbox.west},${bbox.south},${bbox.east},${bbox.north}` : "";
    const geojson = activeAoiLayer.source?.geojson;
    let geomKey = "";
    if (isPlainRecord(geojson)) {
      const rawType = typeof geojson.type === "string" ? geojson.type : "";
      const serialized = JSON.stringify(geojson);
      let hash = 2166136261;
      for (let i = 0; i < serialized.length; i += 1) {
        hash ^= serialized.charCodeAt(i);
        hash = Math.imul(hash, 16777619);
      }
      geomKey = `${rawType}:${serialized.length}:${(hash >>> 0).toString(16)}`;
    }
    return `${activeAoiLayer.title}|${activeAoiLayer.subtitle ?? ""}|${bboxKey}|${geomKey}`;
  }, [activeAoiLayer]);
  const activeAoiFingerprintRef = useRef(activeAoiFingerprint);

  useEffect(() => {
    const prev = activeAoiFingerprintRef.current;
    activeAoiFingerprintRef.current = activeAoiFingerprint;
    if (prev !== activeAoiFingerprint) {
      setExportFeedbackByLayerId((current) => {
        if (!current["aoi:active"]) return current;
        const next = { ...current };
        delete next["aoi:active"];
        return next;
      });
    }
  }, [activeAoiFingerprint]);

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

  const handleExportVectorFormat = async (
    layer: MapLayerRecord,
    geeLayer: GeeMapLayerItem | null,
    format: SpatialVectorExportFormat,
  ) => {
    setExportMenuLayerId(null);
    if (exportBusyRef.current[layer.id]) {
      return;
    }
    const features = buildExportableVectorFeatures(layer, geeLayer);
    if (features.length === 0) {
      setExportFeedbackByLayerId((prev) => ({
        ...prev,
        [layer.id]: {
          ok: false,
          message: t("panels.map.layerManagerExportNoGeometry"),
        },
      }));
      return;
    }
    if (!props.onExportVectorLayer) {
      setExportFeedbackByLayerId((prev) => ({
        ...prev,
        [layer.id]: {
          ok: false,
          message: t("panels.map.layerManagerExportDesktopOnly"),
        },
      }));
      return;
    }
    const reqEpoch = exportEpochRef.current;
    const reqAoiFingerprint = layer.id === "aoi:active" ? activeAoiFingerprintRef.current : null;
    exportBusyRef.current[layer.id] = true;
    setExportBusyByLayerId((prev) => ({ ...prev, [layer.id]: true }));
    try {
      const result = await props.onExportVectorLayer(layer, format, features);
      if (exportEpochRef.current !== reqEpoch) return;
      if (reqAoiFingerprint !== null && activeAoiFingerprintRef.current !== reqAoiFingerprint) {
        return;
      }
      if (result.ok) {
        const outputPath = typeof result.path === "string" ? result.path : undefined;
        setExportFeedbackByLayerId((prev) => ({
          ...prev,
          [layer.id]: {
            ok: true,
            message: t("panels.map.layerManagerExportSuccess", {
              path: outputPath ?? "",
            }),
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
          [layer.id]: {
            ok: false,
            message: t("panels.map.layerManagerExportFailed", { error: detail }),
          },
        }));
      }
    } catch (error) {
      if (exportEpochRef.current !== reqEpoch) return;
      if (reqAoiFingerprint !== null && activeAoiFingerprintRef.current !== reqAoiFingerprint) {
        return;
      }
      const detail =
        error instanceof Error && error.message.trim().length > 0
          ? error.message.trim()
          : "Unknown error";
      setExportFeedbackByLayerId((prev) => ({
        ...prev,
        [layer.id]: {
          ok: false,
          message: t("panels.map.layerManagerExportFailed", { error: detail }),
        },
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

  const openRestyleFor = (geeLayer: GeeMapLayerItem) => {
    if (geeLayer.operation === "before" || geeLayer.operation === "after") return;
    if (restyleOpenId === geeLayer.id) {
      setRestyleOpenId(null);
      setRestyleError(null);
      return;
    }
    setRestyleOpenId(geeLayer.id);
    setRestyleMin(String(Number(geeLayer.visMin ?? 0).toFixed(2)));
    setRestyleMax(String(Number(geeLayer.visMax ?? 1).toFixed(2)));
    // Preserve empty palette on multi-band RGB composites so stretch-only restyle
    // never injects single-band paletteColors.
    setRestylePalette(
      Array.isArray(geeLayer.palette) && geeLayer.palette.length >= 2 ? [...geeLayer.palette] : [],
    );
    setRestyleError(null);
  };

  const applyRestyle = async (geeLayer: GeeMapLayerItem, paletteOverride?: string[]) => {
    if (!geeLayer.artifactId || geeLayer.operation === "before" || geeLayer.operation === "after") return;
    const nextMin = Number.parseFloat(restyleMin.trim());
    const nextMax = Number.parseFloat(restyleMax.trim());
    if (!Number.isFinite(nextMin) || !Number.isFinite(nextMax) || nextMin >= nextMax) {
      setRestyleError(t("mapWorkbench.gee.restyleInvalidRange"));
      return;
    }
    const isRgbComposite = !Array.isArray(geeLayer.palette) || geeLayer.palette.length < 2;
    const nextPalette = isRgbComposite ? [] : paletteOverride ?? restylePalette;
    const reqSeq = ++restyleReqSeqRef.current;
    setRestyleBusyId(geeLayer.id);
    setRestyleError(null);
    try {
      const res = await geeRestyleLayer({
        artifactId: geeLayer.artifactId,
        sessionId,
        visMin: nextMin,
        visMax: nextMax,
        palette: nextPalette.length >= 2 ? nextPalette : undefined,
      });
      updateGeeMapLayer(
        geeLayer.id,
        {
          tileUrlTemplate: res.tile_url_template,
          visMin: res.vis_min,
          visMax: res.vis_max,
          palette: res.palette,
        },
        props.workspaceId,
      );
      if (restyleReqSeqRef.current === reqSeq && restyleOpenIdRef.current === geeLayer.id) {
        setRestylePalette(res.palette);
        setRestyleMin(String(res.vis_min));
        setRestyleMax(String(res.vis_max));
      }
    } catch (err: unknown) {
      if (restyleReqSeqRef.current === reqSeq && restyleOpenIdRef.current === geeLayer.id) {
        const msg = err instanceof Error ? err.message : "";
        setRestyleError(msg || t("mapWorkbench.gee.errorCallFailed"));
      }
    } finally {
      if (restyleReqSeqRef.current === reqSeq) {
        setRestyleBusyId(null);
      }
    }
  };

  // Registry-native rows (directly registered local / GEE / compute / InSAR deck
  // layers without a legacy unified-stack counterpart) are grouped via the
  // canonical selector and merged into the matching sections. Geo-compute and
  // catalog rows fold into the merged "GeoCompute & Catalog" section.
  const registryGroups = useMemo(
    () => selectRegistryGroupedLayers(registrySnapshot, props.workspaceId),
    [registrySnapshot, props.workspaceId],
  );
  // Enrich store rows backed by a Registry record so canonical group, badge,
  // kind, and subtitle always reflect the authoritative Registry truth.
  const enrichedOrderedLayers = useMemo(() => {
    return orderedLayers.map((layer) => {
      const regId = resolveRegistryBackingId(layer);
      const regRec = regId ? registryBucket.layersById[regId] : undefined;
      if (!regRec) return layer;
      const adapted = registryRecordToPanelRow(regRec);
      return {
        ...layer,
        kind: adapted.kind,
        origin: adapted.origin,
        subtitle: regRec.subtitle ?? layer.subtitle,
      };
    });
  }, [orderedLayers, registryBucket.layersById]);

  const registryAdaptedRows = useMemo(() => {
    // Store rows that already render a cloud-backed registry record (via
    // source.geeLayerId) must not be duplicated by their native twin.
    const backingRowByRegistryId = new Map<string, string>();
    const groupByRowId = new Map<string, LayerManagerGroupKey>();
    for (const layer of enrichedOrderedLayers) {
      const registryId = resolveRegistryBackingId(layer);
      if (registryId) {
        backingRowByRegistryId.set(registryId, layer.id);
        const regRec = registryBucket.layersById[registryId];
        if (regRec) {
          groupByRowId.set(layer.id, registrySourceKindToGroupKey(regRec.sourceKind));
        }
      }
    }
    const rows: MapLayerRecord[] = [];
    for (const group of registryGroups) {
      for (const record of group.layers) {
        if (backingRowByRegistryId.has(record.id)) continue;
        rows.push(registryRecordToPanelRow(record));
        // Canonical selector groups drive placement: geo-compute + catalog
        // rows fold into the merged GeoCompute & Catalog section.
        groupByRowId.set(record.id, group.key);
      }
    }
    return { rows, groupByRowId };
  }, [registryGroups, enrichedOrderedLayers, registryBucket.layersById]);

  /** True when the row lives natively in MapLayerRegistry (no store row). */
  const isRegistryNativeRow = useCallback(
    (layer: MapLayerRecord) => !workspace.layersById[layer.id],
    [workspace.layersById],
  );

  /** Resolves the Registry record ID for either a native row or a store-backed row. */
  const getRegistryIdForRow = useCallback(
    (layer: MapLayerRecord): string | null => {
      const backing = resolveRegistryBackingId(layer);
      if (backing && registryBucket.layersById[backing]) return backing;
      if (registryBucket.layersById[layer.id]) return layer.id;
      return null;
    },
    [registryBucket.layersById],
  );

  /** Authoritative section key for any rendered row. */
  const sectionKeyOfRow = useCallback(
    (layer: MapLayerRecord): LayerManagerGroupKey =>
      registryAdaptedRows.groupByRowId.get(layer.id) ?? resolveLayerSourceKindGroup(layer),
    [registryAdaptedRows.groupByRowId],
  );

  // Merged full stack in real z-order: registry truth where a row has a
  // registry counterpart (including native rows), unified-store order otherwise.
  const mergedRows = useMemo(() => {
    const registryOrder = registryBucket.order;
    const storeIndexById = new Map(enrichedOrderedLayers.map((item, idx) => [item.id, idx]));
    const rankOf = (layer: MapLayerRecord): number => {
      const registryId = getRegistryIdForRow(layer);
      if (registryId) {
        const idx = registryOrder.indexOf(registryId);
        if (idx >= 0) return idx;
      }
      const storeIdx = storeIndexById.get(layer.id);
      return registryOrder.length + (storeIdx !== undefined ? storeIdx : registryOrder.length);
    };
    return [...enrichedOrderedLayers, ...registryAdaptedRows.rows].slice().sort(
      (a, b) => rankOf(a) - rankOf(b),
    );
  }, [enrichedOrderedLayers, registryAdaptedRows.rows, registryBucket.order, getRegistryIdForRow]);

  const mergedRowsById = useMemo(
    () => new Map(mergedRows.map((r) => [r.id, r])),
    [mergedRows],
  );

  // Multiply blend mode is registry-owned: eligible raster / InSAR deck rows
  // resolve to a registry raster record; the toggle writes setBlendMode there.
  const blendState = useMemo(() => {
    const modes = new Map<string, MapLayerBlendMode>();
    const eligibleIds = new Set<string>();
    const consider = (record: RegistryMapLayerRecord, rowId: string) => {
      if (!isRegistryRasterLayer(record)) return;
      eligibleIds.add(rowId);
      modes.set(rowId, record.style.blendMode ?? "normal");
    };
    for (const id of registryBucket.order) {
      const record = registryBucket.layersById[id];
      if (!record) continue;
      consider(record, id);
    }
    for (const layer of orderedLayers) {
      const registryId = resolveRegistryBackingId(layer);
      if (!registryId) continue;
      const record = registryBucket.layersById[registryId];
      if (record) consider(record, layer.id);
    }
    // Honest label support: only claim terrain hillshade blending when an
    // MDOW hillshade basemap is actually mounted in this workspace.
    const hasMdowBasemap = registryBucket.order.some((id) => {
      const record = registryBucket.layersById[id];
      return record?.renderSpec.renderKind === "hillshade_mdow" && record.visible;
    });
    return { modes, eligibleIds, hasMdowBasemap };
  }, [registryBucket, orderedLayers]);

  const activeExportMenuLayer = useMemo(() => {
    if (exportMenuLayerId === null) return null;
    if (expandedId !== exportMenuLayerId) return null;
    // Search the MERGED full stack so registry-native vector rows open the menu.
    const targetLayer = mergedRows.find((item) => item.id === exportMenuLayerId);
    if (!targetLayer) return null;
    const groupKey = sectionKeyOfRow(targetLayer);
    if (collapsedGroups[groupKey]) return null;
    const targetGeeLayer = targetLayer.source.geeLayerId
      ? cloudLayersById.get(targetLayer.source.geeLayerId) ?? null
      : null;
    if (!props.onExportVectorLayer || !isVectorLayerExportable(targetLayer, targetGeeLayer)) {
      return null;
    }
    return targetLayer;
  }, [
    collapsedGroups,
    expandedId,
    exportMenuLayerId,
    mergedRows,
    sectionKeyOfRow,
    props.onExportVectorLayer,
    cloudLayersById,
  ]);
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

  const groupedEntries = SOURCE_KIND_GROUP_ORDER.map((sourceKind) => ({
    sourceKind,
    layers: mergedRows.filter((layer) => sectionKeyOfRow(layer) === sourceKind),
  })).filter((entry) => entry.layers.length > 0);

  // Header stats + gating are computed over the MERGED full stack (including
  // native MapLayerRegistry rows) so a registry-only workspace never shows
  // 0/0 or hides the probe / clear-ephemeral controls.
  const visibleCount = mergedRows.filter((layer) =>
    isRegistryNativeRow(layer)
      ? layer.visible
      : isLayerEffectivelyVisible(workspace, layer),
  ).length;
  const ephemeralUnpinnedCount = mergedRows.filter(
    (layer) => layer.persistence === "ephemeral" && !layer.pinned,
  ).length;

  const canReorderRows = useCallback(
    (src: MapLayerRecord | undefined, dst: MapLayerRecord | undefined): boolean => {
      if (!src || !dst || src.id === dst.id) return false;
      if (!src.reorderable || !dst.reorderable) return false;
      if (sectionKeyOfRow(src) !== sectionKeyOfRow(dst)) return false;
      const srcRegId = getRegistryIdForRow(src);
      const dstRegId = getRegistryIdForRow(dst);
      if (srcRegId && dstRegId) return true;
      if (!srcRegId && !dstRegId && workspace.layersById[src.id] && workspace.layersById[dst.id]) {
        return true;
      }
      return false;
    },
    [sectionKeyOfRow, getRegistryIdForRow, workspace.layersById],
  );

  const executeReorderRows = useCallback(
    (src: MapLayerRecord, dst: MapLayerRecord) => {
      if (!canReorderRows(src, dst)) return;
      const srcRegId = getRegistryIdForRow(src);
      const dstRegId = getRegistryIdForRow(dst);
      if (srcRegId && dstRegId) {
        if (workspace.layersById[src.id] && workspace.layersById[dst.id]) {
          reorderLayer(props.workspaceId, src.id, dst.id);
        } else {
          reorderRegistryLayer(props.workspaceId, srcRegId, dstRegId);
        }
        return;
      }
      if (workspace.layersById[src.id] && workspace.layersById[dst.id]) {
        reorderLayer(props.workspaceId, src.id, dst.id);
      }
    },
    [canReorderRows, getRegistryIdForRow, workspace.layersById, props.workspaceId],
  );

  const handleMoveLayer = (
    layer: MapLayerRecord,
    groupLayers: MapLayerRecord[],
    delta: -1 | 1,
  ) => {
    if (!layer.reorderable) return;
    const idxInGroup = groupLayers.findIndex((item) => item.id === layer.id);
    const neighborInGroup =
      idxInGroup >= 0 ? groupLayers[idxInGroup + delta] : undefined;
    if (neighborInGroup && canReorderRows(layer, neighborInGroup)) {
      executeReorderRows(layer, neighborInGroup);
    }
  };

  const renderLayerRow = (
    layer: MapLayerRecord,
    groupLayers: MapLayerRecord[],
    sectionSourceKind: LayerManagerGroupKey,
  ) => {
    const idxInGroup = groupLayers.findIndex((item) => item.id === layer.id);
    const expanded = expandedId === layer.id;
    const effectivelyVisible = isLayerEffectivelyVisible(workspace, layer);
    const isLeft = effectiveSwipeLeftId === layer.id;
    const isRight = effectiveSwipeRightId === layer.id;
    const canMoveUp =
      idxInGroup > 0 && canReorderRows(layer, groupLayers[idxInGroup - 1]);
    const canMoveDown =
      idxInGroup >= 0 &&
      idxInGroup < groupLayers.length - 1 &&
      canReorderRows(layer, groupLayers[idxInGroup + 1]);
    const rowSourceKind = sectionSourceKind;
    const geeLayer = layer.source.geeLayerId
      ? cloudLayersById.get(layer.source.geeLayerId) ?? null
      : null;
    const canRestyleGeeLayer = Boolean(
      geeLayer?.artifactId &&
      geeLayer?.tileUrlTemplate &&
      geeLayer.operation !== "before" &&
      geeLayer.operation !== "after",
    );
    const blendMode = blendState.modes.get(layer.id);
    const swatchColor = resolveLayerSwatchColor(layer);
    const displayTitle = stripStaticDemReducerSuffix(layer.title, layer.subtitle);
    const subtitleLabel = formatLayerSubtitle(layer, t);
    const hasFileExtension = /\.[A-Za-z0-9]{1,8}$/.test(displayTitle.trim());
    const [titleHead, titleTail] = hasFileExtension
      ? splitFilenameMiddle(displayTitle)
      : [displayTitle, ""];
    const canSetAsAoi =
      Boolean(props.onSetLayerAsAoi) &&
      layer.kind !== "aoi" &&
      layer.persistence !== "system" &&
      layer.id !== "xyz:tile-coverage-extent" &&
      hasValidLayerBbox(layer.source.bbox);

    return (
      <section
        key={layer.id}
        data-testid={`gis-layer-row-${layer.id}`}
        data-origin={layer.origin}
        data-source-kind={rowSourceKind}
        data-visible={effectivelyVisible}
        data-pinned={layer.pinned}
        data-status={layer.status}
        role="listitem"
        draggable={layer.reorderable}
        onKeyDown={(event) => {
          if (!layer.reorderable || !event.altKey) return;
          if (event.key === "ArrowUp" && canMoveUp) {
            event.preventDefault();
            handleMoveLayer(layer, groupLayers, -1);
          } else if (event.key === "ArrowDown" && canMoveDown) {
            event.preventDefault();
            handleMoveLayer(layer, groupLayers, 1);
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
          const draggedLayer = mergedRowsById.get(dragId);
          if (!canReorderRows(draggedLayer, layer)) {
            return;
          }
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
            const sourceLayer = mergedRowsById.get(sourceId);
            if (sourceLayer && canReorderRows(sourceLayer, layer)) {
              executeReorderRows(sourceLayer, layer);
            }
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
                    handleMoveLayer(layer, groupLayers, -1);
                  } else if (event.key === "ArrowDown" && canMoveDown) {
                    event.preventDefault();
                    event.stopPropagation();
                    handleMoveLayer(layer, groupLayers, 1);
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
                layer.visible ? "panels.map.layerManagerHideLayer" : "panels.map.layerManagerShowLayer",
                { title: displayTitle },
              )}
              aria-pressed={layer.visible}
              className={cn(
                "inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-sp-sm transition-colors hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                effectivelyVisible ? "text-sp-text" : "text-sp-text-muted",
              )}
            >
              {effectivelyVisible ? <Eye className="h-3.5 w-3.5" /> : <EyeOff className="h-3.5 w-3.5" />}
            </button>

            {layer.status === "error" ? (
              <AlertTriangle
                className="h-3.5 w-3.5 shrink-0 text-sp-danger-text"
                aria-label={t("panels.map.layerManagerLoadError")}
              />
            ) : (
              <span
                data-testid={`gis-layer-swatch-${layer.id}`}
                data-swatch-color={swatchColor}
                className={cn(
                  "h-2.5 w-2.5 shrink-0 rounded-full",
                  layer.kind === "aoi" || swatchColor.trim().toLowerCase() === "#ffffff"
                    ? "ring-[1.5px] ring-[#0f172a]"
                    : "border border-sp-line/70",
                )}
                style={{
                  background: swatchColor,
                  opacity: effectivelyVisible ? 1 : 0.35,
                  ...(layer.legend?.items?.[0]?.ringColor
                    ? { boxShadow: `0 0 0 1.5px ${layer.legend.items[0].ringColor}` }
                    : null),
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
                title={displayTitle}
              >
                <span className="min-w-0 truncate">{titleHead}</span>
                {titleTail && (
                  <span className="min-w-0 shrink-0 max-w-full truncate whitespace-nowrap">{titleTail}</span>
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
              <ChevronDown className={cn("h-3.5 w-3.5 transition-transform", !expanded && "-rotate-90")} />
            </button>
          </div>

          <div
            data-testid={`gis-layer-row-meta-${layer.id}`}
            className="mt-1 flex min-w-0 items-center justify-between gap-1.5 pl-[48px] pr-1.5"
          >
            <span
              data-testid={`gis-layer-origin-badge-${layer.id}`}
              className={cn(
                "inline-flex shrink-0 items-center whitespace-nowrap rounded-full border px-1.5 py-0.5 text-xs font-medium leading-[1.35]",
                originBadgeToneClass(layer.origin),
              )}
            >
              {t(originLabelKey(layer.origin, layer))}
            </span>

            <div className="flex shrink-0 items-center gap-1">
              {layer.kind === "aoi" && props.canEditAoi && props.onToggleEditVertices && (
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
                    props.editingVertices ? "bg-sp-accent/15 text-sp-accent" : "text-sp-text-secondary hover:text-sp-text",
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
                  aria-label={`${t("panels.map.layerManagerSetAsAoi")} ${layer.title}`}
                  title={t("panels.map.layerManagerSetAsAoi")}
                  className="inline-flex h-5 w-5 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                >
                  <MapPinned className="h-3 w-3" />
                </button>
              )}
              {layer.persistence === "ephemeral" && (
                <button
                  type="button"
                  onClick={() => handleTogglePin(layer)}
                  aria-label={`${t(layer.pinned ? "panels.map.layerManagerUnpin" : "panels.map.layerManagerPin")} ${layer.title}`}
                  aria-pressed={layer.pinned}
                  title={t(layer.pinned ? "panels.map.layerManagerUnpin" : "panels.map.layerManagerPin")}
                  className={cn(
                    "inline-flex h-5 w-5 items-center justify-center rounded-sp-sm hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                    layer.pinned ? "text-sp-accent" : "text-sp-text-muted",
                  )}
                >
                  {layer.pinned ? <Pin className="h-3 w-3" /> : <PinOff className="h-3 w-3" />}
                </button>
              )}
              {layer.source.bbox && (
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
                title={subtitleLabel}
              >
                {subtitleLabel}
              </span>
              <span className="shrink-0 rounded-sp-xs border border-sp-line px-1.5 py-0.5 text-xs">
                {t(persistenceLabelKey(layer.persistence))}
              </span>
            </div>

            {layer.status === "error" && (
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
                value={Math.round(layer.opacity * 100)}
                onChange={(event) => handleOpacityChange(layer, Number(event.target.value) / 100)}
                className="sp-range-slider min-w-0 flex-1"
              />
              <output className="w-9 text-right text-xs font-mono tabular-nums text-sp-text-secondary">
                {Math.round(layer.opacity * 100)}%
              </output>
            </div>

            {blendState.eligibleIds.has(layer.id) && (
              <div className="flex items-center gap-1.5">
                <span className="shrink-0 text-xs text-sp-text-secondary">
                  {t("panels.map.layerManagerBlendLabel")}
                </span>
                <button
                  type="button"
                  data-testid={`gis-layer-blend-${layer.id}`}
                  aria-pressed={blendMode === "multiply"}
                  aria-label={t("panels.map.layerManagerBlendToggleAria", { title: displayTitle })}
                  title={t("panels.map.layerManagerBlendMultiply")}
                  onClick={() => {
                    const registryId = resolveRegistryBackingId(layer) ?? layer.id;
                    setBlendMode(
                      props.workspaceId,
                      registryId,
                      blendMode === "multiply" ? "normal" : "multiply",
                    );
                  }}
                  className={cn(
                    "inline-flex h-6 items-center gap-1 rounded-sp-sm border px-2 text-xs transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                    blendMode === "multiply"
                      ? // WCAG AA: solid accent fill + accent ink matches the L/R swipe
                        // active buttons (>= 5.5:1 light & dark) instead of the
                        // low-contrast 15% tint (< 4.5:1 in light themes).
                        "border-sp-accent-fill bg-sp-accent-fill text-sp-accent-ink font-medium"
                      : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                  )}
                >
                  <Layers className="h-3 w-3" />
                  {t("panels.map.layerManagerBlendMultiply")}
                </button>
                {blendMode === "multiply" && (
                  <span
                    className="text-xs text-sp-text-muted"
                    title={
                      blendState.hasMdowBasemap
                        ? undefined
                        : t("panels.map.layerManagerBlendReadyHint")
                    }
                  >
                    {blendState.hasMdowBasemap
                      ? t("panels.map.layerManagerBlendActive")
                      : t("panels.map.layerManagerBlendReady")}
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
                    onClick={() => handleMoveLayer(layer, groupLayers, -1)}
                    aria-label={`${t("panels.map.layerManagerMoveUp")} ${layer.title}`}
                    className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs hover:bg-sp-hover disabled:opacity-40 cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                  >
                    <ArrowUp className="h-3 w-3" /> {t("panels.map.layerManagerMoveUp")}
                  </button>
                  <button
                    type="button"
                    data-testid={`gis-layer-down-${layer.id}`}
                    disabled={!canMoveDown}
                    onClick={() => handleMoveLayer(layer, groupLayers, 1)}
                    aria-label={`${t("panels.map.layerManagerMoveDown")} ${layer.title}`}
                    className="inline-flex h-6 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs hover:bg-sp-hover disabled:opacity-40 cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                  >
                    <ArrowDown className="h-3 w-3" /> {t("panels.map.layerManagerMoveDown")}
                  </button>
                </>
              )}

              {layer.swipeEligible &&
                props.swipeSupported &&
                Boolean(
                  layer.source.tileUrlTemplate ||
                    (layer.source.imageUrl && layer.source.bbox) ||
                    layer.source.geeLayerId,
                ) &&
                layer.capabilities.flat && (
                <div className="inline-flex items-center overflow-hidden rounded-sp-sm border border-sp-line bg-sp-surface text-xs">
                  <button
                    type="button"
                    aria-label={`${layer.title} ${t("panels.map.layerManagerSwipeLeft")}`}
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
                    aria-label={`${layer.title} ${t("panels.map.layerManagerSwipeRight")}`}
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

              {canRestyleGeeLayer && geeLayer && (
                <button
                  type="button"
                  data-testid={`gee-restyle-toggle-${geeLayer.id}`}
                  aria-pressed={restyleOpenId === geeLayer.id}
                  aria-label={t("mapWorkbench.gee.restyleToggleAria", { title: layer.title })}
                  title={t("mapWorkbench.gee.restyleToggleTitle")}
                  onClick={() => openRestyleFor(geeLayer)}
                  className={cn(
                    "inline-flex h-6 items-center gap-1 rounded-sp-sm border px-2 text-xs transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                    restyleOpenId === geeLayer.id
                      ? "border-sp-accent bg-sp-accent/15 text-sp-accent font-medium"
                      : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                  )}
                >
                  <Palette className="h-3 w-3" /> {t("mapWorkbench.gee.restyleToggleTitle")}
                </button>
              )}

              {Boolean(props.onExportVectorLayer) && isVectorLayerExportable(layer, geeLayer) && (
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
                                void handleExportVectorFormat(layer, geeLayer ?? null, entry.format);
                              }}
                              className="flex w-full items-center justify-between gap-2 px-2.5 py-1.5 text-left text-xs text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:bg-sp-hover"
                            >
                              <span>{t(entry.labelKey)}</span>
                              <span className="font-mono text-[11px] text-sp-text-tertiary">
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
                  aria-label={`${t("panels.map.layerManagerRemove")} ${layer.title}`}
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
                  "flex items-start justify-between gap-1.5 rounded-sp-sm border px-2 py-1.5 text-[11px] leading-snug",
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

            {canRestyleGeeLayer && geeLayer && restyleOpenId === geeLayer.id && (
              <div
                data-testid={`gee-restyle-panel-${geeLayer.id}`}
                className="space-y-1.5 rounded-sp-sm border border-sp-line bg-sp-surface p-2 text-xs"
              >
                {Array.isArray(geeLayer.palette) && geeLayer.palette.length >= 2 && (
                  <div className="space-y-1">
                    <span className="block text-xs text-sp-text-muted">
                      {t("mapWorkbench.gee.restylePaletteLabel")}
                    </span>
                    <div className="flex flex-wrap gap-1">
                      {GEE_PALETTE_PRESETS.map((preset) => (
                        <button
                          key={preset.id}
                          type="button"
                          data-testid={`gee-restyle-preset-${preset.id}`}
                          disabled={restyleBusyId === geeLayer.id}
                          onClick={() => {
                            setRestylePalette([...preset.colors]);
                            void applyRestyle(geeLayer, [...preset.colors]);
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
                      data-testid={`gee-restyle-min-${geeLayer.id}`}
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
                      data-testid={`gee-restyle-max-${geeLayer.id}`}
                      value={restyleMax}
                      onChange={(event) => setRestyleMax(event.target.value)}
                      className="h-6 w-full rounded-sp-xs border border-sp-line bg-sp-card px-1.5 font-mono text-xs tabular-nums text-sp-text outline-none focus:border-sp-accent"
                    />
                  </label>
                  <button
                    type="button"
                    data-testid={`gee-restyle-apply-${geeLayer.id}`}
                    disabled={restyleBusyId === geeLayer.id}
                    onClick={() => void applyRestyle(geeLayer)}
                    className="inline-flex h-6 shrink-0 items-center gap-1 rounded-sp-xs bg-sp-accent-fill px-2 text-xs font-medium text-sp-accent-ink hover:opacity-90 disabled:opacity-50 cursor-pointer"
                  >
                    {restyleBusyId === geeLayer.id && <Loader2 className="h-3 w-3 animate-spin" />}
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
                {t(
                  layer.capabilities.flat
                    ? "panels.map.layerManagerSupported2d"
                    : "panels.map.layerManagerUnsupported2d",
                )}
              </span>
              <span>·</span>
              <span className="inline-flex items-center gap-1">
                <Globe2 className="h-3 w-3" />
                {t(
                  layer.capabilities.globe
                    ? "panels.map.layerManagerSupported3d"
                    : "panels.map.layerManagerUnsupported3d",
                )}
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
            {visibleCount}/{mergedRows.length}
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
            onClick={handleClearEphemeral}
            disabled={ephemeralUnpinnedCount === 0}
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
            {visibleCount}/{mergedRows.length}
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
              onClick={handleClearSwipe}
              aria-label={t("panels.map.layerManagerSwipeClear")}
              className="shrink-0 text-sp-text-secondary hover:text-sp-text cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary rounded-sp-xs"
            >
              {t("panels.map.layerManagerSwipeClear")}
            </button>
          </div>
          {effectiveSwipeEnabled && (
            <div className="flex items-center gap-2">
              <input
                type="range"
                aria-label={t("panels.map.layerManagerSwipePosition")}
                min="2"
                max="98"
                value={effectiveSwipePos}
                onChange={(event) => handleSwipePos(Number(event.target.value))}
                className="sp-range-slider min-w-0 flex-1"
              />
              <output className="w-9 text-right font-mono tabular-nums text-sp-text-secondary">
                {effectiveSwipePos}%
              </output>
            </div>
          )}
        </div>
      )}

      <div role="list" aria-label={t("panels.map.layerManagerTitle")} className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto pb-1.5">
        {groupedEntries.length === 0 ? (
          <p
            data-testid="gis-layer-empty-state"
            className="px-3 py-4 text-xs leading-5 text-sp-text-muted"
          >
            {t("panels.map.layerManagerEmptyAll")}
          </p>
        ) : (
          groupedEntries.map(({ sourceKind, layers: groupLayers }) => {
            const groupTitle = t(sourceKindGroupLabelKey(sourceKind));
            const anyVisible = groupLayers.some((layer) =>
              isLayerEffectivelyVisible(workspace, layer),
            );
            const isCollapsed = collapsedGroups[sourceKind];
            return (
              <div
                key={sourceKind}
                data-testid={`gis-layer-group-${sourceKind}`}
                className="border-b border-sp-line last:border-b-0"
              >
                <div className="flex items-center justify-between bg-sp-canvas/60 px-2 py-1">
                  <button
                    type="button"
                    onClick={() =>
                      setCollapsedGroups((prev) => ({
                        ...prev,
                        [sourceKind]: !prev[sourceKind],
                      }))
                    }
                    aria-expanded={!isCollapsed}
                    className="flex items-center gap-1 text-xs font-medium text-sp-text-secondary hover:text-sp-text cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary rounded-sp-xs"
                  >
                    <ChevronDown
                      className={cn("h-3 w-3 transition-transform", isCollapsed && "-rotate-90")}
                    />
                    <span>{groupTitle}</span>
                    <span className="font-mono tabular-nums text-sp-text-muted">({groupLayers.length})</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => handleToggleSourceKindGroupVisible(groupLayers, !anyVisible)}
                    aria-label={t(
                      anyVisible
                        ? "panels.map.layerManagerGroupHide"
                        : "panels.map.layerManagerGroupShow",
                      { group: groupTitle },
                    )}
                    aria-pressed={anyVisible}
                    className={cn(
                      "inline-flex h-6 w-6 items-center justify-center rounded-sp-sm hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                      anyVisible ? "text-sp-text-secondary" : "text-sp-text-muted",
                    )}
                  >
                    {anyVisible ? <Eye className="h-3.5 w-3.5" /> : <EyeOff className="h-3.5 w-3.5" />}
                  </button>
                </div>
                {!isCollapsed && (
                  <div>
                    {groupLayers.map((layer) => renderLayerRow(layer, groupLayers, sourceKind))}
                  </div>
                )}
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
