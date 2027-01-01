import { AOI_BOUNDARY_SSOT, AOI_BBOX_FALLBACK_STYLE } from "@/lib/spatial/aoiStyle";
import { formatByteSize } from "@/lib/formatByteSize";
import {
  isContinentalPassSpan,
  isContinentalPassSwotFootprint,
  isSwotSceneRow,
} from "@/lib/asfFullSceneTask";
import { metersPerPixel, resolveMetricScale } from "@/lib/mapScale";
import { uniqueAttributionLinks } from "@/lib/mapAttribution";
import { formatSignedLat, formatSignedLon } from "@/lib/geoCoords";
import {
  initialBaseTileRuntime,
  baseTileOnTileload,
  baseTileOnTileerror,
  baseTileOnLoadEvent,
  type BaseTileRuntime,
} from "@/shell/api/mapTileStatus";
import { Fragment, memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import {
  AlertTriangle,
  ArrowUpRight,
  ChevronDown,
  Eye,
  EyeOff,
  FolderOpen,
  Globe2,
  Info,
  Layers,
  ListTree,
  LocateFixed,
  MapPinned,
  Minus,
  Mountain,
  PencilRuler,
  Pentagon,
  Plus,
  Square,
  SquareDashed,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import {
  getDesktopShellBridge,
  type DesktopShellBridge,
  type LocalPmTilesInfo,
} from "@/lib/desktopShellBridge";
import {
  importVectorPreview,
  previewVectorFromHtml5Files,
  previewVectorFromNativePaths,
  useNativeVectorDropTarget,
  vectorImportErrorMessage,
} from "@/lib/vectorDropImport";
import {
  inspectLocalGisFile,
  partitionDroppedMapPaths,
  pushLocalGisResultToMapLayer,
  requiresDeferredVectorAoiResolution,
  runMixedMapDrop,
} from "@/lib/localGisDrop";
import {
  advanceWorkingAoiMutationEpoch,
  captureWorkingAoiMutationEpoch,
  exportWorkbenchVector,
  isCancelledWorkingAoiResult,
  isTauriDesktopHost,
  normalizeMergedAoiGeometry,
  openExternalUrl,
  previewAoiFile,
  revealLocalFile,
  setWorkingAoi,
  setWorkingAoiGeojsonFeatures,
  type AoiPreviewOk,
  type Bbox,
  type ExportWorkbenchVectorResult,
  type Json,
  type SceneRow,
  type SpatialVectorExportFormat,
} from "@/lib/bridge";
import { VectorFeaturePickerModal } from "@/components/desktop/VectorFeaturePickerModal";
import {
  ASF_SENTINEL1_GRD_GEOGRAPHIC_PREVIEW_PROFILE,
  type PreviewRuntimeState,
} from "@/lib/catalogPreview";
type AnnotationOverlayPreference = {
  image: boolean;
  vector: boolean;
  terrain: boolean;
  boundary?: boolean;
};

function effectiveAnnotationOverlays(
  preference: AnnotationOverlayPreference,
  baseLayerContainsLabels: boolean,
): AnnotationOverlayPreference {
  if (!baseLayerContainsLabels) return { ...preference };
  return {
    image: false,
    vector: false,
    terrain: false,
    ...(preference.boundary !== undefined ? { boundary: preference.boundary } : {}),
  };
}

function mapSummaryBbox<
  T extends { west: number; east: number; south: number; north: number; crs?: string },
>(mapFocus: T, aoiBbox: T | null | undefined): T {
  return aoiBbox &&
    Number.isFinite(aoiBbox.west) &&
    Number.isFinite(aoiBbox.east) &&
    Number.isFinite(aoiBbox.south) &&
    Number.isFinite(aoiBbox.north) &&
    aoiBbox.west < aoiBbox.east &&
    aoiBbox.south < aoiBbox.north
    ? aoiBbox
    : mapFocus;
}

let workbenchFocusSequence = 1;
function nextFocusSequence(): number {
  return workbenchFocusSequence++;
}
import {
  DEFAULT_MAP_PROVIDER,
  MAP_PROVIDERS,
  isEnabledMapProvider,
  type MapProviderKey,
} from "@/lib/mapProviders";
import {
  geeProbePixel,
  resolveSessionIdFromWorkspaceId,
} from "@/lib/geeCloudSuiteClient";
import {
  MAP_ANNOTATION_PROVIDERS,
  type MapAnnotationZIndexRole,
} from "@/lib/mapAnnotationProviders";
import {
  TIANDITU_TOKEN_CONSOLE_URL,
  effectiveTiandituToken,
  hasEffectiveTiandituToken,
} from "@/lib/mapRuntimeCredentials";
import {
  projectBboxForMapProvider,
  projectGeometryForMapProvider,
} from "@/lib/mapProviderGeometry";
import { sceneProductKey } from "@/lib/sarProduct";
import { formatOrbitDirection, sceneListLabel, extractCloudCover } from "@/shell/api/rowProjection";
import { describeSceneStack } from "@/shell/api/mapLinkLogic";
import { sceneFootprintRenderModel, type SceneFootprintRenderModel } from "@/lib/sceneFootprint";
import type { CoreAoiDisplayAuthorityProjection } from "@/lib/coreRestoreProjection";
import {
  continuousDisplayBbox,
  deriveWrappedAoiEnvelope,
  expandedDemDisplayBbox,
  shiftBboxToDisplayDomain,
  shiftPolygonalGeojsonToDisplayDomain,
  shiftPolygonalGeojsonToLongitudeReference,
} from "@/lib/antimeridian";
import { DEM_BBOX_BUFFER_DEGREES } from "@/lib/demSources";
import type { LandsatMapTilePreview } from "@/lib/landsatCatalog";
import type { Sentinel2MapTilePreview } from "@/lib/sentinel2Catalog";
import { constrainMapTooltipPosition } from "@/lib/mapTooltipPosition";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import { geometryAreaKm2 } from "@/lib/geometryArea";
import { GOLDEN_MAP_SCENE_LIMIT } from "@/lib/workbenchMapProjection";
import { SEARCH_RESULT_CEILING } from "@/shell/api/batchDeliveryLogic";
import { isUiSmokeMode } from "@/lib/uiSmoke";
import { cn } from "@/lib/utils";
import { t as translateNow, useI18n } from "@/i18n";
import type { PinnedMapPreviewEntry } from "@/hooks/useWorkbenchMapPreview";
import {
  formatCleanSwipeLayerTitle,
  MapSwipeCompareHud,
  type MapSwipeLayerSpec,
} from "./map/MapSwipeCompareHud";

import { WorkbenchGlobeMap, type GlobeRuntime, type GlobeMapStatus, type GlobeZoomControls } from "./WorkbenchGlobeMap";
import { resolveMapInspectClickRoute } from "@/lib/insarCfGridLayer";
import {
  buildInsarOverlayMarkerGeoJson,
  INSAR_MARKER_LABEL_STYLE,
  INSAR_MARKER_POINT_STYLES,
  InsarMapHudAndInspector,
  type InsarMapOverlayBinding,
} from "./desktop/InsarMapOverlay";
import { GlobeCompassButton } from "./map/GlobeCompassButton";
import {
  buildGlobeLayers,
  DEFAULT_QUICKLOOK_OVERLAY_OPACITY,
  isSafeQuicklookOverlayBbox,
  rasterSourceId,
  unwrapDatelineGeometry,
  type GlobeExternalVectorLayer,
  type GlobeRasterOverlay,
} from "@/lib/spatial/globeLayers";
import { shouldShow3dCompass } from "@/lib/spatial/maplibreGuardrails";
import { useIsSceneHovered, type SceneHoverStore } from "@/lib/sceneHoverStore";
import type {
  DeckOverlayDescriptor,
  DeckOverlaySink,
} from "@/lib/spatial/deckOverlayBridge";
import type { UnifiedRasterStyleMeta } from "@/lib/spatial/unifiedMapLibreRenderer";
import {
  bboxLikeToTuple,
  bboxTupleToLike,
  getUnifiedLayerGeoJson,
  getUnifiedLayerImageUrl,
  getUnifiedLayerTileUrl,
  isValidBboxTuple,
} from "@/lib/mapLayers/layerInputHelpers";
import { computeUnifiedSourceId } from "@/lib/spatial/unifiedMapLibreRenderer";
import { unifiedMapLayerStore } from "@/lib/mapLayers/unifiedMapLayerStore";
import { useUnifiedMapLayerWorkspace } from "@/lib/mapLayers/useUnifiedMapLayerStore";
import { isLayerEffectivelyVisible } from "@/lib/mapLayers/unifiedZOrder";
import type {
  MapWorkspaceId,
  UnifiedMapLayer,
} from "@/lib/mapLayers/unifiedTypes";

function isPointerCoordEqual(
  a: [number, number] | null | undefined,
  b: [number, number] | null | undefined,
): boolean {
  if (a === b) return true;
  if (a === null || b === null || a === undefined || b === undefined) return false;
  return a[0].toFixed(4) === b[0].toFixed(4) && a[1].toFixed(4) === b[1].toFixed(4);
}

function isGlobeStatusUiEqual(prev: GlobeMapStatus | null, next: GlobeMapStatus): boolean {
  if (!prev) return false;
  if ((prev.pitch > 5) !== (next.pitch > 5)) return false;
  if (Math.round(prev.zoom) !== Math.round(next.zoom)) return false;
  if (prev.center[0].toFixed(4) !== next.center[0].toFixed(4)) return false;
  if (prev.center[1].toFixed(4) !== next.center[1].toFixed(4)) return false;
  if (!isPointerCoordEqual(prev.pointer, next.pointer)) return false;
  const prevRes = typeof prev.resolution === "number" && Number.isFinite(prev.resolution) ? prev.resolution : -1;
  const nextRes = typeof next.resolution === "number" && Number.isFinite(next.resolution) ? next.resolution : -1;
  if (prevRes !== nextRes) {
    const denom = Math.max(Math.abs(prevRes), Math.abs(nextRes), 1e-6);
    if (Math.abs(prevRes - nextRes) / denom >= 0.005) return false;
  }
  return true;
}

function extractEditableSingleRingAoi(geometry: Json | null | undefined): [number, number][] | null {
  if (!geometry || typeof geometry !== "object") return null;
  const obj = geometry as Record<string, unknown>;
  if (obj.type === "Feature") return extractEditableSingleRingAoi(obj.geometry as Json | null);
  if (obj.type === "FeatureCollection" && Array.isArray(obj.features)) {
    return extractEditableSingleRingAoi(obj.features[0] as Json | null);
  }
  if (obj.type !== "Polygon" || !Array.isArray(obj.coordinates) || obj.coordinates.length !== 1) {
    return null;
  }
  const ring = obj.coordinates[0];
  if (!Array.isArray(ring) || ring.length < 4) return null;
  const unwrapped = unwrapDatelineGeometry({
    type: "Polygon",
    coordinates: obj.coordinates as number[][][],
  });
  if (
    unwrapped.type !== "Polygon" ||
    !Array.isArray(unwrapped.coordinates) ||
    unwrapped.coordinates.length !== 1
  ) {
    return null;
  }
  const parsed: [number, number][] = [];
  for (const pt of ring as unknown[]) {
    if (!Array.isArray(pt) || pt.length < 2) return null;
    const x = Number(pt[0]);
    const y = Number(pt[1]);
    if (!Number.isFinite(x) || !Number.isFinite(y)) return null;
    parsed.push([x, y]);
  }
  return parsed;
}

function isEditableSingleRingAoiGeometry(geometry: Json | null | undefined): boolean {
  return extractEditableSingleRingAoi(geometry) !== null;
}
import { TERRAIN_ATTRIBUTION } from "@/lib/spatial/globeProtocol";
import {
  recommendedPlaceLabelModeForBasemap,
  type PlaceLabelMode,
} from "@/lib/mapPlaceLabels";
import {
  isOpticalScene,
  MAP_ASC_COLOR,
  MAP_DESC_COLOR,
  MAP_GENERAL_FOOTPRINT_COLOR,
  MAP_OPTICAL_FOOTPRINT_COLOR,
  sceneFootprintColor,
} from "@/lib/sceneFootprintColor";
import {
  deriveVectorExportFilenameStem,
  GisLayerManagerPanel,
} from "@/components/map/GisLayerManagerPanel";
import {
  RasterColorbarLegendCard,
  type RasterColorbarLegendEntry,
} from "@/components/map/RasterColorbarLegendCard";
import {
  formatPropertyValue,
  VectorFeatureInspectorPopover,
  type VectorFeatureInspectorPayload,
} from "@/components/map/VectorFeatureInspectorPopover";

export { MAP_ASC_COLOR, MAP_DESC_COLOR, MAP_GENERAL_FOOTPRINT_COLOR };

export type { MapSwipeLayerSpec, InsarMapOverlayBinding };

export type WorkbenchDrawMode = "rect" | "polygon" | "point";
export type MapLayerKey = MapProviderKey;

export interface GeodataRasterOverlaySpec {
  id: string;
  label?: string;
  previewDataUrl?: string | null;
  tileUrlTemplate?: string | null;
  bbox?: Bbox | null;
  attribution?: string;
  maxZoom?: number;
}

export const MAP_CHIP_BASE_CLASS =
  "h-7 rounded-sp-sm border border-sp-line bg-sp-surface/95 px-2.5 text-xs text-sp-text-secondary shadow-overlay";
export const MAP_CHIP_ICON_CLASS =
  "h-7 w-7 rounded-sp-sm border border-sp-line bg-sp-surface/95 text-xs text-sp-text-secondary shadow-overlay flex items-center justify-center";

export type MapRuntimeStatus =
  | "map_initializing"
  | "external_tiles_loading"
  | "external_tiles_ready"
  | "external_tiles_failed"
  | "csp_or_network_blocked";

const DEFAULT_BBOX: Bbox = {
  west: 73.5,
  east: 135.1,
  south: 18.0,
  north: 53.6,
  crs: "EPSG:4326",
};
const UI_SMOKE_AOI_BBOX: Bbox = {
  west: 116.1,
  east: 116.5,
  south: 39.7,
  north: 40.0,
  crs: "EPSG:4326",
};
const MAP_SCENE_DISPLAY_LIMIT = Math.max(SEARCH_RESULT_CEILING, GOLDEN_MAP_SCENE_LIMIT);

export type PreviewRenderAuthority = {
  region_id: string;
  revision: number;
  render_geometry: Json | null;
  render_bbox: Bbox | null;
};

export interface SyncedAgentMapLayer {
  id: string;
  sessionId: string;
  sessionTitle: string;
  batchId: string | null;
  resourceId: string | null;
  sourceLabel: string;
  aoiBbox: Bbox | null;
  aoiGeometry: Json | null;
  aoiLabel: string;
  scenes: SceneRow[];
  visible: boolean;
  syncedAtMs: number;
}

/** Simultaneous multi-source footprint overlay layer rendered beneath the active batch. */
export interface MultiSourceMapOverlayLayer {
  batchId: string;
  resourceId: string;
  sourceLabel: string;
  color: string;
  scenes: readonly SceneRow[];
  visible: boolean;
}

export interface MultiSourceActiveLegendSpec {
  batchId: string;
  sourceLabel: string;
  color: string;
  sceneCount: number;
  visible: boolean;
}

type MapLayerConfig = {
  label: string;
  desc: string;
  url: string;
  subdomains: string[];
  attribution: string;
  attributionFull?: string;
  maxZoom?: number;
  requiresToken: boolean;
  category: string;
  containsLabels: boolean;
  enabledInPreview: boolean;
  crs: string;
};

const BASEMAP_LABEL_KEYS: Record<MapProviderKey, Parameters<typeof translateNow>[0]> = {
  osm: "panels.map.basemapLabelOsm",
  cartoLight: "panels.map.basemapLabelCartoLight",
  cartoDark: "panels.map.basemapLabelCartoDark",
  arcgisSatellite: "panels.map.basemapLabelArcgisSatellite",
  arcgisTopo: "panels.map.basemapLabelArcgisTopo",
  arcgisStreet: "panels.map.basemapLabelArcgisStreet",
  arcgisHillshade: "panels.map.basemapLabelArcgisHillshade",
  arcgisHillshadeDark: "panels.map.basemapLabelArcgisHillshadeDark",
  arcgisLightGray: "panels.map.basemapLabelArcgisLightGray",
  arcgisDarkGray: "panels.map.basemapLabelArcgisDarkGray",
  arcgisOcean: "panels.map.basemapLabelArcgisOcean",
  openTopoMap: "panels.map.basemapLabelOpenTopoMap",
  googleSatellite: "panels.map.basemapLabelGoogleSatellite",
  googleMap: "panels.map.basemapLabelGoogleMap",
  googleHybrid: "panels.map.basemapLabelGoogleHybrid",
  gaodeMap: "panels.map.basemapLabelGaodeMap",
  gaodeSatellite: "panels.map.basemapLabelGaodeSatellite",
  tiandituSatellite: "panels.map.basemapLabelTiandituSatellite",
  tiandituVector: "panels.map.basemapLabelTiandituVector",
  tiandituTerrain: "panels.map.basemapLabelTiandituTerrain",
  eoxSentinel2: "panels.map.basemapLabelEoxSentinel2",
  eoxBlackMarble: "panels.map.basemapLabelEoxBlackMarble",
  nasaBlueMarble: "panels.map.basemapLabelNasaBlueMarble",
};

const BASEMAP_CATEGORY_NOTE_KEYS: Partial<Record<MapProviderKey, Parameters<typeof translateNow>[0]>> = {
  cartoLight: "panels.map.categoryNoteCartoLightDeprecated",
  cartoDark: "panels.map.categoryNoteCartoDarkDeprecated",
  googleSatellite: "panels.map.categoryNoteProxyRequired",
  googleMap: "panels.map.categoryNoteProxyRequired",
  googleHybrid: "panels.map.categoryNoteProxyRequired",
  gaodeMap: "panels.map.categoryNoteGcj02Reference",
  gaodeSatellite: "panels.map.categoryNoteGcj02Reference",
};

const BASEMAP_SHORT_DESC_KEYS: Record<MapProviderKey, Parameters<typeof translateNow>[0]> = {
  osm: "panels.map.basemapDescOsm",
  cartoLight: "panels.map.basemapDescCartoLight",
  cartoDark: "panels.map.basemapDescCartoDark",
  arcgisSatellite: "panels.map.basemapDescArcgisSatellite",
  arcgisTopo: "panels.map.basemapDescArcgisTopo",
  arcgisStreet: "panels.map.basemapDescArcgisStreet",
  arcgisHillshade: "panels.map.basemapDescArcgisHillshade",
  arcgisHillshadeDark: "panels.map.basemapDescArcgisHillshadeDark",
  arcgisLightGray: "panels.map.basemapDescArcgisLightGray",
  arcgisDarkGray: "panels.map.basemapDescArcgisDarkGray",
  arcgisOcean: "panels.map.basemapDescArcgisOcean",
  openTopoMap: "panels.map.basemapDescOpenTopoMap",
  googleSatellite: "panels.map.basemapDescGoogleSatellite",
  googleMap: "panels.map.basemapDescGoogleMap",
  googleHybrid: "panels.map.basemapDescGoogleHybrid",
  gaodeMap: "panels.map.basemapDescGaodeMap",
  gaodeSatellite: "panels.map.basemapDescGaodeSatellite",
  tiandituSatellite: "panels.map.basemapDescTiandituSatellite",
  tiandituVector: "panels.map.basemapDescTiandituVector",
  tiandituTerrain: "panels.map.basemapDescTiandituTerrain",
  eoxSentinel2: "panels.map.basemapDescEoxSentinel2",
  eoxBlackMarble: "panels.map.basemapDescEoxBlackMarble",
  nasaBlueMarble: "panels.map.basemapDescNasaBlueMarble",
};

const MAP_LAYERS = Object.fromEntries(
  MAP_PROVIDERS.map((provider) => [
    provider.key,
    {
      get label() {
        const key = BASEMAP_LABEL_KEYS[provider.key];
        return key ? translateNow(key) : provider.display_name;
      },
      get desc() {
        const key = BASEMAP_SHORT_DESC_KEYS[provider.key];
        return key ? translateNow(key) : provider.display_name;
      },
      url: provider.tile_url_template,
      subdomains: provider.subdomains,
      attribution: provider.attribution,
      attributionFull: provider.attribution_full,
      maxZoom: provider.max_zoom ?? (provider.key === "openTopoMap" ? 17 : 19),
      requiresToken: provider.requires_token,
      get category() {
        const noteKey = BASEMAP_CATEGORY_NOTE_KEYS[provider.key];
        if (noteKey) return translateNow(noteKey);
        return provider.category_note
          ? provider.category_note
          : translateNow("panels.map.reviewedPreviewSource");
      },
      containsLabels: provider.contains_labels,
      enabledInPreview: provider.enabled_in_preview,
      crs: provider.crs ?? "EPSG:3857",
    } satisfies MapLayerConfig,
  ]),
) as Record<MapLayerKey, MapLayerConfig>;

const ANNOTATION_PREFERENCE_KEY_BY_ROLE: Record<
  MapAnnotationZIndexRole,
  keyof AnnotationOverlayPreference
> = {
  imageAnnotation: "image",
  vectorAnnotation: "vector",
  terrainAnnotation: "terrain",
  boundaryAnnotation: "boundary",
};

const PLACE_LABEL_OPTIONS: ReadonlyArray<{
  mode: PlaceLabelMode;
  labelKey: "panels.map.placeLabelsOff" | "panels.map.placeLabelsImage" | "panels.map.placeLabelsVector" | "panels.map.placeLabelsTerrain";
}> = [
  { mode: "off", labelKey: "panels.map.placeLabelsOff" },
  { mode: "image", labelKey: "panels.map.placeLabelsImage" },
  { mode: "vector", labelKey: "panels.map.placeLabelsVector" },
  { mode: "terrain", labelKey: "panels.map.placeLabelsTerrain" },
];

export const PROVIDER_TO_XYZ_DOWNLOAD_SOURCE: Partial<Record<MapProviderKey, string>> = {
  osm: "osm",
  cartoLight: "carto_light",
  cartoDark: "carto_dark",
  arcgisSatellite: "arcgis_satellite",
  arcgisTopo: "arcgis_topo",
  arcgisStreet: "arcgis_street",
  arcgisHillshade: "arcgis_hillshade",
  arcgisHillshadeDark: "arcgis_hillshade_dark",
  arcgisLightGray: "arcgis_light_gray",
  arcgisDarkGray: "arcgis_dark_gray",
  arcgisOcean: "arcgis_ocean",
  openTopoMap: "opentopomap",
  googleSatellite: "google_satellite",
  googleMap: "google_map",
  googleHybrid: "google_hybrid",
  gaodeMap: "gaode_map",
  gaodeSatellite: "gaode_satellite",
  tiandituSatellite: "tianditu_satellite",
  tiandituVector: "tianditu_vector",
  tiandituTerrain: "tianditu_terrain",
  eoxSentinel2: "eox_sentinel2_2024",
  eoxBlackMarble: "eox_black_marble",
  nasaBlueMarble: "nasa_blue_marble",
};

export function isSarTrackScene(scene: Partial<SceneRow> | null | undefined): boolean {
  if (!scene) return false;
  const sig = [
    scene.product_family,
    scene.dataset,
    scene.platform,
    scene.instrument,
    scene.scene_id,
  ]
    .filter((v): v is string => typeof v === "string" && v.trim().length > 0)
    .join(" ");
  if (!sig) return false;
  if (/sentinel[-_ ]?2|\bs2[a-c]\b|landsat|\blc0[89]\b|\ble07\b|\blt0[45]\b|\bhls\b|modis|viirs|enmap|swot/i.test(sig)) {
    return false;
  }
  return /sentinel[-_ ]?1|\bs1[a-d]\b|nisar|\bsar\b|alos|palsar|terrasar|radarsat|cosmo/i.test(sig);
}

export function extractPolygonGeometryFromGeoJson(
  geojson: unknown,
): { geometry: Record<string, unknown>; bbox: Bbox | null } | null {
  if (!geojson || typeof geojson !== "object") return null;
  const polygons: [number, number][][][] = [];
  const normalizeRing = (ring: unknown): [number, number][] | null => {
    if (!Array.isArray(ring) || ring.length < 3) return null;
    const pts: [number, number][] = [];
    for (const pt of ring) {
      if (
        !Array.isArray(pt) ||
        pt.length < 2 ||
        typeof pt[0] !== "number" ||
        !Number.isFinite(pt[0]) ||
        typeof pt[1] !== "number" ||
        !Number.isFinite(pt[1])
      ) {
        return null;
      }
      pts.push([pt[0], pt[1]]);
    }
    const first = pts[0]!;
    const last = pts[pts.length - 1]!;
    if (first[0] !== last[0] || first[1] !== last[1]) {
      pts.push([first[0], first[1]]);
    }
    if (pts.length < 4) return null;
    let twiceArea = 0;
    for (let i = 0; i < pts.length - 1; i += 1) {
      twiceArea += pts[i]![0] * pts[i + 1]![1] - pts[i + 1]![0] * pts[i]![1];
    }
    if (Math.abs(twiceArea) <= 1e-18) return null;
    return pts;
  };
  const normalizePolygonCoords = (coords: unknown): [number, number][][] | null => {
    if (!Array.isArray(coords) || coords.length === 0) return null;
    const rings: [number, number][][] = [];
    for (const rawRing of coords) {
      const normalized = normalizeRing(rawRing);
      if (!normalized) return null;
      rings.push(normalized);
    }
    return rings.length > 0 ? rings : null;
  };
  const visit = (node: unknown) => {
    if (!node || typeof node !== "object") return;
    const rec = node as Record<string, unknown>;
    const kind = rec.type;
    if (kind === "Polygon") {
      const poly = normalizePolygonCoords(rec.coordinates);
      if (poly) polygons.push(poly);
    } else if (kind === "MultiPolygon" && Array.isArray(rec.coordinates)) {
      for (const rawPoly of rec.coordinates) {
        const poly = normalizePolygonCoords(rawPoly);
        if (poly) polygons.push(poly);
      }
    } else if (kind === "GeometryCollection" && Array.isArray(rec.geometries)) {
      for (const g of rec.geometries) visit(g);
    } else if (kind === "Feature") {
      visit(rec.geometry);
    } else if (kind === "FeatureCollection" && Array.isArray(rec.features)) {
      for (const f of rec.features) visit(f);
    }
  };
  visit(geojson);
  if (polygons.length === 0) return null;
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;
  for (const poly of polygons) {
    for (const ring of poly) {
      for (const pt of ring) {
        if (pt[0] < west) west = pt[0];
        if (pt[0] > east) east = pt[0];
        if (pt[1] < south) south = pt[1];
        if (pt[1] > north) north = pt[1];
      }
    }
  }
  const bbox: Bbox | null =
    Number.isFinite(west) &&
    Number.isFinite(south) &&
    Number.isFinite(east) &&
    Number.isFinite(north) &&
    west < east &&
    south < north
      ? { west, south, east, north, crs: "EPSG:4326" }
      : null;
  const geometry: Record<string, unknown> =
    polygons.length === 1
      ? { type: "Polygon", coordinates: polygons[0] }
      : { type: "MultiPolygon", coordinates: polygons };
  return { geometry, bbox };
}

function tileUrlWithUserToken(template: string, token: string): string {
  return template.replaceAll("{token}", encodeURIComponent(token.trim()));
}

function fmt(v: number): string {
  return Number.isFinite(v) ? v.toFixed(4) : "-";
}

function sceneIdentity(scene: SceneRow): string {
  return sceneProductKey(scene);
}

function isValidBbox(bbox: Bbox | null | undefined): bbox is Bbox {
  return Boolean(
    bbox
    && [bbox.west, bbox.east, bbox.south, bbox.north].every(Number.isFinite)
    && bbox.west < bbox.east
    && bbox.south < bbox.north,
  );
}

function parseTupleOrObjectBbox(raw: unknown): Bbox | null {
  if (Array.isArray(raw) && raw.length >= 4) {
    const west = Number(raw[0]);
    const south = Number(raw[1]);
    const east = Number(raw[2]);
    const north = Number(raw[3]);
    const cand = { west, south, east, north };
    return isValidBbox(cand) ? cand : null;
  }
  if (raw && typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    const cand = {
      west: Number(obj.west),
      south: Number(obj.south),
      east: Number(obj.east),
      north: Number(obj.north),
    };
    return isValidBbox(cand) ? cand : null;
  }
  return null;
}

export function extractGeodataRasterOverlayFromResponse(
  res: any,
  fallbackBbox: Bbox | null | undefined,
  label?: string,
): GeodataRasterOverlaySpec | null {
  if (!res || typeof res !== "object") return null;
  const rawItems = Array.isArray(res.items) ? res.items : [];
  const firstItemWithRaster =
    rawItems.find(
      (it: any) =>
        it &&
        (typeof it.preview_data_url === "string" ||
          typeof it.tile_url_template === "string" ||
          typeof it.url_format === "string"),
    ) ?? rawItems[0];

  const rawPreviewUrl =
    res.preview_data_url ||
    res.mosaic_preview_data_url ||
    firstItemWithRaster?.preview_data_url ||
    null;
  const previewDataUrl =
    typeof rawPreviewUrl === "string" && rawPreviewUrl.trim().length > 0
      ? rawPreviewUrl.trim()
      : null;

  const rawTileTemplate =
    res.tile_url_template ||
    res.url_format ||
    firstItemWithRaster?.tile_url_template ||
    firstItemWithRaster?.url_format ||
    (typeof res.custom_url_template === "string" && res.custom_url_template.includes("{z}")
      ? res.custom_url_template
      : null) ||
    null;
  const tileUrlTemplate =
    typeof rawTileTemplate === "string" &&
    rawTileTemplate.trim().length > 0 &&
    (rawTileTemplate.includes("{z}") ||
      rawTileTemplate.startsWith("http") ||
      rawTileTemplate.startsWith("data:"))
      ? rawTileTemplate.trim()
      : null;

  if (!previewDataUrl && !tileUrlTemplate) return null;

  const resolvedBbox =
    parseTupleOrObjectBbox(res.mosaic_bbox) ||
    parseTupleOrObjectBbox(res.bbox) ||
    parseTupleOrObjectBbox(res.requested_bbox_wgs84) ||
    parseTupleOrObjectBbox(firstItemWithRaster?.mosaic_bbox) ||
    parseTupleOrObjectBbox(firstItemWithRaster?.bbox) ||
    (isValidBbox(fallbackBbox) ? fallbackBbox : null);

  if (!tileUrlTemplate && !resolvedBbox) return null;

  const idSeed = String(
    res.exported_mosaic_path ||
      res.mosaic_geotiff_path ||
      res.mbtiles_path ||
      res.pmtiles_path ||
      res.zip_archive_path ||
      res.downloaded_file ||
      res.downloaded_path ||
      res.asset_id ||
      res.dataset ||
      label ||
      "geodata-raster",
  );

  return {
    id: `${idSeed}:${previewDataUrl ? previewDataUrl.slice(0, 48) : ""}:${tileUrlTemplate || ""}`,
    label: label || String(res.title || res.dataset || translateNow("panels.map.rasterOverlayFallback")),
    previewDataUrl,
    tileUrlTemplate,
    bbox: resolvedBbox,
    attribution: typeof res.attribution === "string" ? res.attribution : undefined,
    maxZoom:
      typeof res.max_zoom === "number"
        ? res.max_zoom
        : typeof res.zoom === "number"
          ? Math.max(19, res.zoom)
          : 20,
  };
}

function isLocalDisplayBbox(bbox: Bbox | null | undefined): bbox is Bbox {
  return isValidBbox(bbox) && bbox.east - bbox.west <= 180;
}

function candidateViewBbox(candidates: Bbox[]): Bbox | null {
  const local = candidates.filter(isLocalDisplayBbox);
  if (local.length === 0) return null;
  if (local.length === 1) return local[0]!;
  const merged = unionBbox(local);
  if (isLocalDisplayBbox(merged) && merged.east - merged.west <= 60 && merged.north - merged.south <= 45) {
    return merged;
  }
  return local[0]!;
}

/**
 * Render-only footprint fallback for legacy/catalog rows that carry only a
 * canonical bbox. This is deliberately kept local to the map: no geometry is
 * persisted and an administrative bbox is never promoted to an AOI geometry.
 */
function sceneFootprintFromBbox(
  bbox: Bbox | null | undefined,
): ReturnType<typeof sceneFootprintRenderModel> {
  if (!isValidBbox(bbox)) return null;
  const geojson: Json = {
    type: "Polygon",
    coordinates: [[
      [bbox.west, bbox.south],
      [bbox.east, bbox.south],
      [bbox.east, bbox.north],
      [bbox.west, bbox.north],
      [bbox.west, bbox.south],
    ]],
  };
  return sceneFootprintRenderModel(geojson);
}

function isFullWorldDisplayEnvelope(envelope: ReturnType<typeof deriveWrappedAoiEnvelope>): boolean {
  return Boolean(
    envelope &&
    !envelope.crossesAntimeridian &&
    envelope.displayWest === -180 &&
    envelope.displayEast === 180,
  );
}

function polarizationLabel(value: string | null | undefined, missing = "-"): string {
  const upper = (value || "").toUpperCase();
  const labels: Record<string, string> = {
    DV: "VV+VH",
    DH: "HH+HV",
    SV: "VV",
    SH: "HH",
  };
  return labels[upper] ? `${labels[upper]} (${upper})` : upper || missing;
}

function unionBbox(boxes: (Bbox | null | undefined)[]): Bbox | null {
  const valid = boxes.filter(isValidBbox);
  if (!valid.length) return null;
  let west = valid[0]!.west;
  let east = valid[0]!.east;
  let south = valid[0]!.south;
  let north = valid[0]!.north;
  for (let index = 1; index < valid.length; index += 1) {
    const box = valid[index]!;
    west = Math.min(west, box.west);
    east = Math.max(east, box.east);
    south = Math.min(south, box.south);
    north = Math.max(north, box.north);
  }
  return {
    west,
    east,
    south,
    north,
    crs: "EPSG:4326",
  };
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function ringToLatLngs(value: unknown): [number, number][] | null {
  if (!Array.isArray(value)) return null;
  const ring: [number, number][] = [];
  for (const item of value) {
    if (
      Array.isArray(item) &&
      item.length >= 2 &&
      typeof item[0] === "number" &&
      typeof item[1] === "number"
    ) {
      ring.push([item[1], item[0]]);
    }
  }
  return ring.length >= 3 ? ring : null;
}

function polygonFromCoordinates(value: unknown): [number, number][][] | null {
  if (!Array.isArray(value)) return null;
  const rings = value.map(ringToLatLngs).filter((ring): ring is [number, number][] => !!ring);
  return rings.length ? rings : null;
}

function geometryPolygons(value: unknown): [number, number][][][] {
  const geometry = asRecord(value);
  if (!geometry) return [];
  const type = String(geometry.type || "");
  const coordinates = geometry.coordinates;
  if (type === "Polygon") {
    const polygon = polygonFromCoordinates(coordinates);
    return polygon ? [polygon] : [];
  }
  if (type === "MultiPolygon" && Array.isArray(coordinates)) {
    return coordinates
      .map(polygonFromCoordinates)
      .filter((polygon): polygon is [number, number][][] => !!polygon);
  }
  if (type === "Feature") {
    return geometryPolygons(geometry.geometry);
  }
  if (type === "FeatureCollection" && Array.isArray(geometry.features)) {
    return geometry.features.flatMap((feature) => geometryPolygons(feature));
  }
  return [];
}

function projectSceneFootprintForMapProvider(
  footprint: NonNullable<ReturnType<typeof sceneFootprintRenderModel>>,
  providerCrs: string,
) {
  if (providerCrs !== "GCJ-02") return footprint;
  const displayGeometry: Json = {
    type: "MultiPolygon",
    coordinates: footprint.polygons.map((polygon) => polygon.map((ring) =>
      ring.map(([latitude, longitude]) => [longitude, latitude]))),
  };
  const projectedGeometry = projectGeometryForMapProvider(displayGeometry, providerCrs);
  return {
    ...footprint,
    geojson: projectedGeometry,
    bbox: projectBboxForMapProvider(footprint.bbox, providerCrs),
    polygons: geometryPolygons(projectedGeometry) as [number, number][][][],
  };
}

function xmlEscape(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

function fmtCoord(value: number): string {
  return Number(value.toFixed(7)).toString();
}

function kmlCoordinateText(ring: unknown): string | null {
  if (!Array.isArray(ring)) return null;
  const points: [number, number][] = [];
  for (const item of ring) {
    if (
      Array.isArray(item) &&
      item.length >= 2 &&
      typeof item[0] === "number" &&
      typeof item[1] === "number" &&
      Number.isFinite(item[0]) &&
      Number.isFinite(item[1])
    ) {
      points.push([item[0], item[1]]);
    }
  }
  if (points.length < 3) return null;
  const first = points[0];
  const last = points[points.length - 1];
  const closed = first[0] === last[0] && first[1] === last[1] ? points : [...points, first];
  return closed.map(([lng, lat]) => `${fmtCoord(lng)},${fmtCoord(lat)},0`).join(" ");
}

function polygonCoordinatesToKml(coordinates: unknown): string | null {
  if (!Array.isArray(coordinates) || coordinates.length === 0) return null;
  const outer = kmlCoordinateText(coordinates[0]);
  if (!outer) return null;
  const inner = coordinates
    .slice(1)
    .map(kmlCoordinateText)
    .filter((value): value is string => !!value)
    .map((value) => `<innerBoundaryIs><LinearRing><coordinates>${value}</coordinates></LinearRing></innerBoundaryIs>`)
    .join("");
  return `<Polygon><outerBoundaryIs><LinearRing><coordinates>${outer}</coordinates></LinearRing></outerBoundaryIs>${inner}</Polygon>`;
}

function geometryToKmlPolygons(value: unknown): string[] {
  const geometry = asRecord(value);
  if (!geometry) return [];
  const type = String(geometry.type || "");
  const coordinates = geometry.coordinates;
  if (type === "Polygon") {
    const polygon = polygonCoordinatesToKml(coordinates);
    return polygon ? [polygon] : [];
  }
  if (type === "MultiPolygon" && Array.isArray(coordinates)) {
    return coordinates
      .map(polygonCoordinatesToKml)
      .filter((polygon): polygon is string => !!polygon);
  }
  if (type === "Feature") return geometryToKmlPolygons(geometry.geometry);
  if (type === "FeatureCollection" && Array.isArray(geometry.features)) {
    return geometry.features.flatMap((feature) => geometryToKmlPolygons(feature));
  }
  if (type === "GeometryCollection" && Array.isArray(geometry.geometries)) {
    return geometry.geometries.flatMap((item) => geometryToKmlPolygons(item));
  }
  return [];
}

function countGeometryVertices(value: unknown): number {
  const geometry = asRecord(value);
  if (!geometry) return 0;
  const type = String(geometry.type || "");
  const coordinates = geometry.coordinates;
  if (type === "Polygon" && Array.isArray(coordinates)) {
    return coordinates.reduce((sum, ring) => {
      if (!Array.isArray(ring)) return sum;
      const closed =
        ring.length > 1 &&
        Array.isArray(ring[0]) &&
        Array.isArray(ring[ring.length - 1]) &&
        ring[0][0] === ring[ring.length - 1][0] &&
        ring[0][1] === ring[ring.length - 1][1];
      return sum + Math.max(0, ring.length - (closed ? 1 : 0));
    }, 0);
  }
  if (type === "MultiPolygon" && Array.isArray(coordinates)) {
    return coordinates.reduce((sum, polygon) => sum + countGeometryVertices({ type: "Polygon", coordinates: polygon }), 0);
  }
  if (type === "Feature") return countGeometryVertices(geometry.geometry);
  if (type === "FeatureCollection" && Array.isArray(geometry.features)) {
    return geometry.features.reduce((sum, feature) => sum + countGeometryVertices(feature), 0);
  }
  if (type === "GeometryCollection" && Array.isArray(geometry.geometries)) {
    return geometry.geometries.reduce((sum, item) => sum + countGeometryVertices(item), 0);
  }
  return 0;
}

function bboxPolygonKml(bbox: Bbox): string {
  const ring = [
    [bbox.west, bbox.south],
    [bbox.east, bbox.south],
    [bbox.east, bbox.north],
    [bbox.west, bbox.north],
    [bbox.west, bbox.south],
  ];
  return polygonCoordinatesToKml([ring]) ?? "";
}

function kmlDocument(name: string, bbox: Bbox, polygons: string[]): string {
  const geometry =
    polygons.length === 1
      ? polygons[0]
      : `<MultiGeometry>${polygons.join("")}</MultiGeometry>`;
  return [
    '<?xml version="1.0" encoding="UTF-8"?>',
    '<kml xmlns="http://www.opengis.net/kml/2.2">',
    "<Document>",
    `<name>${xmlEscape(name)}</name>`,
    "<Placemark>",
    `<name>${xmlEscape(name)}</name>`,
    "<ExtendedData>",
    `<Data name="west"><value>${fmtCoord(bbox.west)}</value></Data>`,
    `<Data name="south"><value>${fmtCoord(bbox.south)}</value></Data>`,
    `<Data name="east"><value>${fmtCoord(bbox.east)}</value></Data>`,
    `<Data name="north"><value>${fmtCoord(bbox.north)}</value></Data>`,
    '<Data name="crs"><value>EPSG:4326</value></Data>',
    "</ExtendedData>",
    geometry,
    "</Placemark>",
    "</Document>",
    "</kml>",
  ].join("\n");
}

function sceneDownloadEntryLabel(scene: SceneRow): string {
  if (scene.has_url && scene.download_url?.trim()) return translateNow("panels.map.downloadEntryFrozen");
  const provider = String(scene.provider ?? "").trim().toLowerCase();
  const dataset = String(scene.dataset ?? "").trim().toLowerCase();
  const productType = String(scene.product_type ?? "").trim().toUpperCase();
  const microsoftSentinel2 = provider === "microsoft.planetary-computer"
    && (dataset.includes("sentinel-2") || productType.startsWith("S2MSI"));
  if (provider === "element84.earth-search") return translateNow("panels.map.downloadEntrySearchOnly");
  if (microsoftSentinel2 || isOpticalScene(scene)) return translateNow("panels.map.downloadEntryOnDemand");
  return scene.has_url ? translateNow("panels.map.downloadEntryProvided") : translateNow("panels.map.downloadEntryNotProvided");
}

function truncateMiddle(str: string, maxLen = 24): string {
  if (str.length <= maxLen) return str;
  const front = Math.ceil((maxLen - 1) / 2);
  const back = Math.floor((maxLen - 1) / 2);
  return `${str.slice(0, front)}…${str.slice(-back)}`;
}

export type ScenePopupTitleMode = "scene_id" | "display_name";

export function ScenePopup({
  scene,
  index,
  heading = translateNow("panels.map.orbitHeading"),
  stackSize,
  titleMode = "scene_id",
  hideDownloadEntry = false,
}: {
  scene: SceneRow;
  index: number;
  heading?: string;
  stackSize?: number;
  /** display_name：标题用文件名（为空时「未命名」），不显示裸 provider ID */
  titleMode?: ScenePopupTitleMode;
  /** 新外壳的行投影不携带下载地址，「下载入口」一行对它没有意义 */
  hideDownloadEntry?: boolean;
}) {
  const { t } = useI18n();
  const shellPresentation = titleMode === "display_name";
  const title = shellPresentation ? sceneListLabel(scene) : scene.scene_id;
  const productParts = [scene.product_type, scene.beam_mode, scene.polarization];
  const showProductLine =
    !shellPresentation || productParts.some((part) => typeof part === "string" && part.trim().length > 0);
  // 新外壳缺失值写「未知」；旧界面保持「-」
  const missing = shellPresentation ? t("panels.map.unknown") : "-";
  return (
    <div className={cn("min-w-[230px] max-w-[300px] text-xs", shellPresentation && "pb-1")}>
      <div className="mb-2 flex items-start gap-2">
        <span className="mt-0.5 rounded-full bg-primary/10 px-2 py-0.5 font-mono text-[11px] text-primary">
          #{index + 1}
        </span>
        <div className="min-w-0">
          <div className="break-all font-mono text-[11px] font-semibold leading-4">
            {title}
          </div>
          {showProductLine && (
            <div className="mt-1 text-muted-foreground">
              {scene.product_type || missing} · {scene.beam_mode || missing} · {polarizationLabel(scene.polarization, missing)}
            </div>
          )}
          {stackSize !== undefined && stackSize >= 2 && (
            <div className="mt-1 font-medium text-sp-accent-strong">
              {t(
                isSarTrackScene(scene)
                  ? "panels.map.sameTrackStack"
                  : "panels.map.overlappingScenesStack",
                { scenes: stackSize },
              )}
            </div>
          )}
        </div>
      </div>
      <div className="grid grid-cols-2 gap-x-3 gap-y-1">
        {scene.orbit_direction?.trim() && (
          <>
            <span className="text-muted-foreground">{heading}</span>
            <span className="text-right">
              {shellPresentation ? formatOrbitDirection(scene.orbit_direction) : scene.orbit_direction}
            </span>
          </>
        )}
        {(scene.path !== null && scene.path !== undefined) || (scene.relative_orbit !== null && scene.relative_orbit !== undefined) ? (
          <>
            <span className="text-muted-foreground">
              {scene.path !== null && scene.path !== undefined
                ? "Path"
                : isSarTrackScene(scene)
                  ? "Track"
                  : t("panels.map.relativeOrbit")}
            </span>
            <span className="text-right">{scene.path ?? scene.relative_orbit}</span>
          </>
        ) : null}
        {scene.frame !== null && scene.frame !== undefined && (
          <>
            <span className="text-muted-foreground">Frame</span>
            <span className="text-right">{scene.frame}</span>
          </>
        )}
        {scene.absolute_orbit !== null && scene.absolute_orbit !== undefined && (
          <>
            <span className="text-muted-foreground">{t("panels.map.absoluteOrbit")}</span>
            <span className="text-right">{scene.absolute_orbit}</span>
          </>
        )}
        <span className="text-muted-foreground">{t("panels.map.time")}</span>
        <span className="text-right">{scene.acquisition_datetime || missing}</span>
        <span className="text-muted-foreground">{t("panels.map.size")}</span>
        <span className="text-right">{formatByteSize(scene.file_size_remote, missing)}</span>
        {!hideDownloadEntry && (
          <>
            <span className="text-muted-foreground">{t("panels.map.downloadEntry")}</span>
            <span
              className="text-right"
              title={t("panels.map.downloadEntryHint")}
            >
              {sceneDownloadEntryLabel(scene)}
            </span>
          </>
        )}
        {scene.footprint_bbox && (
          <>
            <span className="text-muted-foreground">{t("panels.map.footprintBox")}</span>
            <span className="text-right font-mono">
              {formatSignedLon(scene.footprint_bbox.west)} {formatSignedLat(scene.footprint_bbox.south)}
              <br />
              {formatSignedLon(scene.footprint_bbox.east)} {formatSignedLat(scene.footprint_bbox.north)}
            </span>
          </>
        )}
      </div>
    </div>
  );
}

type SceneTooltipState = {
  scene: SceneRow;
  index: number;
  anchor: { x: number; y: number };
};

type AoiTooltipState = {
  anchor: { x: number; y: number };
};

function BoundedSceneTooltip({
  containerRef,
  state,
  heading,
  stackSize,
  popupTitleMode,
  hideDownloadEntry,
}: {
  containerRef: React.RefObject<HTMLDivElement | null>;
  state: SceneTooltipState | null;
  heading?: string;
  stackSize?: number;
  popupTitleMode?: ScenePopupTitleMode;
  hideDownloadEntry?: boolean;
}) {
  const tooltipRef = useRef<HTMLDivElement | null>(null);
  const [viewport, setViewport] = useState({ width: 0, height: 0 });
  const [tooltipSize, setTooltipSize] = useState({ width: 300, height: 220 });

  useLayoutEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const updateViewport = () => {
      const rect = container.getBoundingClientRect();
      setViewport({
        width: container.clientWidth || rect.width,
        height: container.clientHeight || rect.height,
      });
    };
    updateViewport();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(updateViewport);
    observer.observe(container);
    return () => observer.disconnect();
  }, [containerRef, state]);

  useLayoutEffect(() => {
    const element = tooltipRef.current;
    if (!element || !state) return;
    const rect = element.getBoundingClientRect();
    setTooltipSize({ width: rect.width, height: rect.height });
  }, [state]);

  if (!state || viewport.width <= 0 || viewport.height <= 0) return null;
  const position = constrainMapTooltipPosition(state.anchor, viewport, tooltipSize, 10);
  return (
    <div
      ref={tooltipRef}
      role="tooltip"
      className="pointer-events-none absolute z-[700] max-h-[calc(100%-20px)] max-w-[calc(100%-20px)] overflow-auto rounded-lg border border-slate-200 bg-white px-3 py-2 text-slate-900 shadow-xl dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
      style={{ left: position.x, top: position.y }}
    >
      <ScenePopup scene={state.scene} index={state.index} heading={heading} stackSize={stackSize}
        titleMode={popupTitleMode} hideDownloadEntry={hideDownloadEntry} />
    </div>
  );
}

function BoundedAoiTooltip({
  containerRef,
  state,
  name,
  kind,
  areaKm2,
}: {
  containerRef: React.RefObject<HTMLDivElement | null>;
  state: AoiTooltipState | null;
  name: string;
  kind: string;
  areaKm2: number;
}) {
  const { t } = useI18n();
  const tooltipRef = useRef<HTMLDivElement | null>(null);
  const [viewport, setViewport] = useState({ width: 0, height: 0 });
  const [tooltipSize, setTooltipSize] = useState({ width: 220, height: 100 });

  useLayoutEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const updateViewport = () => {
      const rect = container.getBoundingClientRect();
      setViewport({
        width: container.clientWidth || rect.width,
        height: container.clientHeight || rect.height,
      });
    };
    updateViewport();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(updateViewport);
    observer.observe(container);
    return () => observer.disconnect();
  }, [containerRef, state]);

  useLayoutEffect(() => {
    const element = tooltipRef.current;
    if (!element || !state) return;
    const rect = element.getBoundingClientRect();
    setTooltipSize({ width: rect.width, height: rect.height });
  }, [state]);

  if (!state || viewport.width <= 0 || viewport.height <= 0) return null;
  const position = constrainMapTooltipPosition(state.anchor, viewport, tooltipSize, 8);
  return (
    <div
      ref={tooltipRef}
      role="tooltip"
      data-aoi-boundary-tooltip
      className="pointer-events-none absolute z-[690] min-w-[160px] max-w-[240px] rounded-lg border border-teal-200 bg-white/96 px-2.5 py-2 text-xs text-slate-900 shadow-lg dark:border-teal-800 dark:bg-slate-950/96 dark:text-slate-100"
      style={{ left: position.x, top: position.y }}
    >
      <div className="truncate font-semibold" title={name}>{name}</div>
      <div className="mt-0.5 text-muted-foreground">{kind}</div>
      {areaKm2 > 0 && (
        <div className="mt-0.5 font-mono text-[11px]">
          {t("panels.map.areaApprox", { area: areaKm2.toLocaleString(undefined, { maximumFractionDigits: areaKm2 < 100 ? 1 : 0 }) })}
        </div>
      )}
    </div>
  );
}

function MapToolButton({
  active,
  ariaPressed,
  disabled = false,
  children,
  onClick,
  onHover,
  onFocusButton,
  onBlurButton,
  dataTestId,
  ariaDescribedBy,
  title,
  declutter = false,
}: {
  active?: boolean;
  ariaPressed?: boolean;
  disabled?: boolean;
  children: ReactNode;
  onClick?: () => void;
  onHover?: (el: HTMLButtonElement) => void;
  onFocusButton?: (el: HTMLButtonElement) => void;
  onBlurButton?: () => void;
  dataTestId?: string;
  ariaDescribedBy?: string;
  title: string;
  /** Agent 侧栏面板用的简洁样式；经典工作台保持原样 */
  declutter?: boolean;
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      aria-disabled={disabled ? "true" : undefined}
      aria-pressed={ariaPressed}
      data-testid={dataTestId}
      title={declutter ? undefined : title}
      aria-label={title}
      aria-describedby={ariaDescribedBy}
      onMouseEnter={(event) => onHover?.(event.currentTarget)}
      onFocus={(event) => onFocusButton?.(event.currentTarget)}
      onBlur={() => onBlurButton?.()}
      onPointerDown={(event) => event.stopPropagation()}
      onPointerUp={(event) => event.stopPropagation()}
      onMouseDown={(event) => event.stopPropagation()}
      onMouseUp={(event) => event.stopPropagation()}
      onDoubleClick={(event) => {
        event.preventDefault();
        event.stopPropagation();
      }}
      onClick={(event) => {
        event.preventDefault();
        event.stopPropagation();
        if (disabled) return;
        onClick?.();
      }}
      className={
        declutter
          ? cn(
              "w-8 h-8 rounded-sp-sm flex items-center justify-center text-sp-text-secondary transition-colors duration-fast ease-sp",
              disabled
                ? "opacity-40 cursor-not-allowed"
                : "hover:text-sp-text hover:bg-sp-hover cursor-pointer",
              active && !disabled && "bg-sp-selected text-sp-text",
            )
          : cn(
              "flex h-9 w-9 items-center justify-center border-b border-sp-line bg-sp-surface text-sp-text transition-colors duration-fast ease-sp last:border-b-0 dark:bg-sp-card",
              disabled
                ? "opacity-40 cursor-not-allowed"
                : "hover:bg-sp-hover cursor-pointer",
              active && !disabled && "bg-primary text-primary-foreground hover:bg-primary dark:bg-primary",
            )
      }
    >
      {children}
    </button>
  );
}

function MapToolbar({
  drawMode,
  drawActive,
  drawDisabled = false,
  globeMode = false,
  globeToggleEnabled = false,
  onToggleGlobe,
  layersOpen,
  onDrawModeChange,
  onDrawActiveChange,
  onEditingVerticesChange,
  onClearLayers,
  onToggleLayers,
  onZoomIn,
  onZoomOut,
  declutter = false,
}: {
  declutter?: boolean;
  drawMode: WorkbenchDrawMode;
  drawActive: boolean;
  drawDisabled?: boolean;
  globeMode?: boolean;
  globeToggleEnabled?: boolean;
  onToggleGlobe?: () => void;
  layersOpen: boolean;
  onDrawModeChange: (mode: WorkbenchDrawMode) => void;
  onDrawActiveChange: (active: boolean) => void;
  /** Optional callback notifying parent overlays whenever AOI vertex editing activates or ends. */
  onEditingVerticesChange?: (editing: boolean) => void;
  onClearLayers: () => void;
  onToggleLayers: () => void;
  onZoomIn: () => void;
  onZoomOut: () => void;
}) {
  const { t } = useI18n();
  const toolbarRef = useRef<HTMLDivElement | null>(null);
  const tooltipId = useId();
  const [fluidTooltip, setFluidTooltip] = useState<{
    label: string;
    y: number;
    visible: boolean;
    warm: boolean;
    activeIndex: number | null;
  }>({
    label: "",
    y: 4,
    visible: false,
    warm: false,
    activeIndex: null,
  });

  const updateTooltipForButton = (btn: HTMLButtonElement, label: string, fallbackIndex: number) => {
    const rawTop = btn.offsetTop;
    const rawHeight = btn.offsetHeight;
    const y = rawHeight > 0 ? Math.round(rawTop + (rawHeight - 26) / 2) : 4 + fallbackIndex * 36;
    setFluidTooltip((prev) => ({
      label,
      y,
      visible: true,
      warm: prev.visible,
      activeIndex: fallbackIndex,
    }));
  };

  const hideFluidTooltip = () => {
    setFluidTooltip((prev) =>
      prev.visible ? { ...prev, visible: false, warm: false, activeIndex: null } : prev,
    );
  };

  const activate = (mode: WorkbenchDrawMode) => {
    if (drawActive && drawMode === mode) {
      onDrawActiveChange(false);
      return;
    }
    onDrawModeChange(mode);
    onDrawActiveChange(true);
  };

  return (
    <div
      ref={toolbarRef}
      data-testid="map-toolbar"
      className={
        declutter
          ? "pointer-events-auto absolute left-2 top-2 z-[760] flex flex-col gap-1 bg-sp-surface rounded-sp-md shadow-overlay p-1"
          : "pointer-events-auto absolute left-4 top-4 z-[760] flex flex-col gap-3"
      }
      onMouseLeave={hideFluidTooltip}
      onPointerDown={(event) => event.stopPropagation()}
      onPointerUp={(event) => event.stopPropagation()}
      onMouseDown={(event) => event.stopPropagation()}
      onMouseUp={(event) => event.stopPropagation()}
      onMouseMove={(event) => event.stopPropagation()}
      onClick={(event) => event.stopPropagation()}
      onDoubleClick={(event) => {
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      {declutter ? (
        <>
          <MapToolButton
            declutter
            dataTestId="map-tool-btn-zoom-in"
            ariaDescribedBy={fluidTooltip.visible && fluidTooltip.activeIndex === 0 ? tooltipId : undefined}
            title={t("panels.map.zoomIn")}
            onHover={(el) => updateTooltipForButton(el, t("panels.map.zoomIn"), 0)}
            onFocusButton={(el) => updateTooltipForButton(el, t("panels.map.zoomIn"), 0)}
            onBlurButton={hideFluidTooltip}
            onClick={onZoomIn}
          >
            <Plus className="h-4 w-4" />
          </MapToolButton>
          <MapToolButton
            declutter
            dataTestId="map-tool-btn-zoom-out"
            ariaDescribedBy={fluidTooltip.visible && fluidTooltip.activeIndex === 1 ? tooltipId : undefined}
            title={t("panels.map.zoomOut")}
            onHover={(el) => updateTooltipForButton(el, t("panels.map.zoomOut"), 1)}
            onFocusButton={(el) => updateTooltipForButton(el, t("panels.map.zoomOut"), 1)}
            onBlurButton={hideFluidTooltip}
            onClick={onZoomOut}
          >
            <Minus className="h-4 w-4" />
          </MapToolButton>
          <MapToolButton
            declutter
            disabled={drawDisabled}
            dataTestId="map-tool-btn-draw-polygon"
            ariaDescribedBy={fluidTooltip.visible && fluidTooltip.activeIndex === 2 ? tooltipId : undefined}
            title={t("panels.map.drawPolygon")}
            active={!drawDisabled && drawActive && drawMode === "polygon"}
            onHover={(el) => updateTooltipForButton(el, t("panels.map.drawPolygon"), 2)}
            onFocusButton={(el) => updateTooltipForButton(el, t("panels.map.drawPolygon"), 2)}
            onBlurButton={hideFluidTooltip}
            onClick={() => activate("polygon")}
          >
            <Pentagon className="h-4 w-4" />
          </MapToolButton>
          <MapToolButton
            declutter
            disabled={drawDisabled}
            dataTestId="map-tool-btn-draw-rect"
            ariaDescribedBy={fluidTooltip.visible && fluidTooltip.activeIndex === 3 ? tooltipId : undefined}
            title={t("panels.map.drawRectangle")}
            active={!drawDisabled && drawActive && drawMode === "rect"}
            onHover={(el) => updateTooltipForButton(el, t("panels.map.drawRectangle"), 3)}
            onFocusButton={(el) => updateTooltipForButton(el, t("panels.map.drawRectangle"), 3)}
            onBlurButton={hideFluidTooltip}
            onClick={() => activate("rect")}
          >
            <Square className="h-4 w-4" />
          </MapToolButton>
          <MapToolButton
            declutter
            disabled={drawDisabled}
            dataTestId="map-tool-btn-clear"
            ariaDescribedBy={fluidTooltip.visible && fluidTooltip.activeIndex === 4 ? tooltipId : undefined}
            title={t("panels.map.clearLayers")}
            onHover={(el) => updateTooltipForButton(el, t("panels.map.clearLayers"), 4)}
            onFocusButton={(el) => updateTooltipForButton(el, t("panels.map.clearLayers"), 4)}
            onBlurButton={hideFluidTooltip}
            onClick={onClearLayers}
          >
            <Trash2 className="h-4 w-4" />
          </MapToolButton>
          {globeToggleEnabled && (
            <MapToolButton
              declutter
              dataTestId="btn-toggle-map-mode"
              ariaPressed={globeMode}
              title={t(globeMode ? "panels.map.mapView2d" : "panels.map.mapView3d")}
              active={globeMode}
              ariaDescribedBy={fluidTooltip.visible && fluidTooltip.activeIndex === 5 ? tooltipId : undefined}
              onHover={(el) => updateTooltipForButton(el, t(globeMode ? "panels.map.mapView2d" : "panels.map.mapView3d"), 5)}
              onFocusButton={(el) => updateTooltipForButton(el, t(globeMode ? "panels.map.mapView2d" : "panels.map.mapView3d"), 5)}
              onBlurButton={hideFluidTooltip}
              onClick={onToggleGlobe}
            >
              <Globe2 className="h-4 w-4" />
            </MapToolButton>
          )}
          <MapToolButton
            declutter
            dataTestId="map-tool-btn-layers"
            ariaDescribedBy={fluidTooltip.visible && fluidTooltip.activeIndex === 6 ? tooltipId : undefined}
            title={t("panels.map.switchBasemap")}
            active={layersOpen}
            onHover={(el) => updateTooltipForButton(el, t("panels.map.switchBasemap"), 6)}
            onFocusButton={(el) => updateTooltipForButton(el, t("panels.map.switchBasemap"), 6)}
            onBlurButton={hideFluidTooltip}
            onClick={onToggleLayers}
          >
            <Layers className="h-4 w-4" />
          </MapToolButton>
          <div
            id={tooltipId}
            role="tooltip"
            aria-hidden={!fluidTooltip.visible}
            data-testid="map-toolbar-fluid-tooltip"
            data-visible={fluidTooltip.visible ? "true" : "false"}
            data-warm={fluidTooltip.warm ? "true" : "false"}
            data-tooltip-label={fluidTooltip.label}
            className={cn("sp-fluid-tooltip", fluidTooltip.visible && "is-visible")}
            style={{ "--sp-tooltip-y": `${fluidTooltip.y}px` } as CSSProperties}
          >
            {fluidTooltip.label}
          </div>
        </>
      ) : (
        <>
          <div className="overflow-hidden rounded-sp-md border border-sp-line bg-sp-surface shadow-sp-card dark:bg-sp-card">
            <MapToolButton
              title={t("panels.map.zoomIn")}
              onClick={onZoomIn}
            >
              <Plus className="h-4 w-4" />
            </MapToolButton>
            <MapToolButton
              title={t("panels.map.zoomOut")}
              onClick={onZoomOut}
            >
              <Minus className="h-4 w-4" />
            </MapToolButton>
          </div>
          <div className="overflow-hidden rounded-sp-md border border-sp-line bg-sp-surface shadow-sp-card dark:bg-sp-card">
            <MapToolButton
              disabled={drawDisabled}
              title={t("panels.map.drawPolygon")}
              active={!drawDisabled && drawActive && drawMode === "polygon"}
              onClick={() => activate("polygon")}
            >
              <Pentagon className="h-4 w-4" />
            </MapToolButton>
            <MapToolButton
              disabled={drawDisabled}
              title={t("panels.map.drawRectangle")}
              active={!drawDisabled && drawActive && drawMode === "rect"}
              onClick={() => activate("rect")}
            >
              <Square className="h-4 w-4" />
            </MapToolButton>
          </div>
          <div className="overflow-hidden rounded-sp-md border border-sp-line bg-sp-surface shadow-sp-card dark:bg-sp-card">
            <MapToolButton disabled={drawDisabled} title={t("panels.map.clearLayers")} onClick={onClearLayers}>
              <Trash2 className="h-4 w-4" />
            </MapToolButton>
          </div>
          {globeToggleEnabled && (
            <div className="overflow-hidden rounded-sp-md border border-sp-line bg-sp-surface shadow-sp-card dark:bg-sp-card">
              <MapToolButton
                dataTestId="btn-toggle-map-mode"
                ariaPressed={globeMode}
                title={t(globeMode ? "panels.map.mapView2d" : "panels.map.mapView3d")}
                active={globeMode}
                onClick={onToggleGlobe}
              >
                <Globe2 className="h-4 w-4" />
              </MapToolButton>
            </div>
          )}
          <div className="overflow-hidden rounded-sp-md border border-sp-line bg-sp-surface shadow-sp-card dark:bg-sp-card">
            <MapToolButton dataTestId="map-tool-btn-layers" title={t("panels.map.switchBasemap")} active={layersOpen} onClick={onToggleLayers}>
              <Layers className="h-4 w-4" />
            </MapToolButton>
          </div>
        </>
      )}
    </div>
  );
}

type MapContextMenuState = { x: number; y: number; lat: number; lng: number };

function MapContextMenuOverlay({
  menu,
  onClose,
  onCenter,
}: {
  menu: MapContextMenuState;
  onClose: () => void;
  onCenter: (lat: number, lng: number) => void;
}) {
  const { t } = useI18n();
  const menuRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const onPointerDown = (event: PointerEvent | TouchEvent) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) onClose();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [onClose]);
  return (
    <div
      ref={menuRef}
      data-testid="map-context-menu"
      style={{ left: menu.x, top: menu.y, zIndex: 760 }}
      className="pointer-events-auto absolute w-[238px] rounded-sp-md border border-sp-line bg-sp-card/95 p-1.5 text-xs text-sp-text shadow-overlay backdrop-blur-xl select-none"
      onPointerDown={(event) => event.stopPropagation()}
      onMouseDown={(event) => event.stopPropagation()}
      onClick={(event) => event.stopPropagation()}
      onDoubleClick={(event) => event.stopPropagation()}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      <div className="flex items-center justify-between gap-2 px-2 py-1 border-b border-sp-line/70 whitespace-nowrap">
        <span className="text-[11px] text-sp-text-secondary shrink-0">{t("panels.map.contextLonLat")}</span>
        <span data-testid="map-context-coords" className="font-mono tabular-nums text-[11px] font-semibold text-sp-text">
          {fmt(menu.lng)}, {fmt(menu.lat)}
        </span>
      </div>
      <div className="mt-1 flex flex-col gap-0.5">
        <button
          type="button"
          data-testid="map-context-copy-coords"
          onClick={(event) => {
            event.stopPropagation();
            const text = `${fmt(menu.lng)}, ${fmt(menu.lat)}`;
            try {
              if (navigator.clipboard?.writeText) {
                void navigator.clipboard.writeText(text);
              } else {
                const textarea = document.createElement("textarea");
                textarea.value = text;
                textarea.style.position = "fixed";
                textarea.style.opacity = "0";
                document.body.appendChild(textarea);
                textarea.select();
                document.execCommand("copy");
                document.body.removeChild(textarea);
              }
            } catch {
              // Clipboard access can be denied by the WebView.
            }
            emitTopToast({ text: t("panels.map.contextCopied", { text }), tone: "success" });
            onClose();
          }}
          className="w-full rounded-sp-sm px-2 py-1.5 text-left text-xs text-sp-text hover:bg-sp-hover cursor-pointer transition-colors"
        >
          {t("panels.map.contextCopyCoords")}
        </button>
        <button
          type="button"
          data-testid="map-context-center-here"
          onClick={(event) => {
            event.stopPropagation();
            onCenter(menu.lat, menu.lng);
            onClose();
          }}
          className="w-full rounded-sp-sm px-2 py-1.5 text-left text-xs text-sp-text hover:bg-sp-hover cursor-pointer transition-colors"
        >
          {t("panels.map.contextCenterHere")}
        </button>
      </div>
    </div>
  );
}

function GlobeStatusOverlay({ status }: { status: GlobeMapStatus }) {
  const { t } = useI18n();
  const pointer = status.pointer;
  const coordinate = pointer === null
    ? t("panels.map.offGlobeCoordinates")
    : `${(pointer?.[0] ?? status.center[0]).toFixed(4)}, ${(pointer?.[1] ?? status.center[1]).toFixed(4)}`;
  return (
    <div
      data-testid="map-coordinate-overlay"
      data-map-status="external_tiles_ready"
      data-on-globe={pointer === null ? "false" : "true"}
      className={cn(
        MAP_CHIP_BASE_CLASS,
        "pointer-events-none absolute left-3 bottom-3 z-[520] flex max-w-[calc(100%-3rem)] items-center gap-2 select-none",
      )}
    >
      <span className="w-[6px] h-[6px] rounded-full shrink-0 bg-sp-success-text" />
      <span className="shrink-0 text-sp-text-secondary">{t(pointer !== undefined ? "panels.map.coordinatePointer" : "panels.map.coordinateCenter")}</span>
      <span data-testid="map-context-coords" className="min-w-0 truncate font-mono tabular-nums text-sp-text">
        {coordinate} · Z{Math.round(status.zoom)}
      </span>
    </div>
  );
}

function MapProviderStatusOverlay({
  status,
  chrome = "default",
  declutter = false,
  embedded = false,
}: {
  status: MapRuntimeStatus;
  chrome?: "default" | "panel";
  declutter?: boolean;
  embedded?: boolean;
}) {
  const { t } = useI18n();
  // 底图加载完成后立即自动隐藏；异常状态照常醒目提示
  if (status === "external_tiles_ready") {
    return null;
  }
  const messages: Record<MapRuntimeStatus, string> = {
    map_initializing: t("panels.map.statusMapInitializing"),
    external_tiles_loading: t("panels.map.statusTilesLoading"),
    external_tiles_ready: t("panels.map.statusTilesReady"),
    external_tiles_failed: t("panels.map.statusTilesFailed"),
    csp_or_network_blocked: t("panels.map.statusBlocked"),
  };
  const blocked = status === "external_tiles_failed" || status === "csp_or_network_blocked";
  return (
    <div
      data-map-status={status}
      className={cn(
        embedded
          ? "flex max-w-[min(28rem,calc(100vw-1.5rem))] items-center gap-1.5 rounded-sp-sm border border-sp-line/80 bg-sp-surface/85 px-2 py-1 text-[11px] shadow-overlay select-none backdrop-blur-md"
          : cn(
              "absolute left-3 z-[520] max-w-[min(28rem,calc(100%-1.5rem))] rounded-sp-sm border border-sp-line/80 bg-sp-surface/85 backdrop-blur-md px-2 py-1 text-[11px] shadow-overlay select-none transition-opacity",
              declutter || chrome === "panel" ? "bottom-11" : "",
            ),
        blocked
          ? "pointer-events-auto text-sp-text"
          : "pointer-events-none text-sp-text-secondary",
      )}
      style={
        !embedded && !(declutter || chrome === "panel")
          ? { bottom: "max(3.25rem, calc(env(safe-area-inset-bottom) + 3.25rem))" }
          : undefined
      }
      role={blocked ? "alert" : "status"}
      aria-live="polite"
    >
      <div className="flex items-center gap-1.5">
        {blocked ? (
          <LocateFixed className="h-3 w-3 shrink-0 text-amber-600" />
        ) : (
          <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-sp-text-muted animate-pulse" aria-hidden="true" />
        )}
        <span className="whitespace-nowrap">{messages[status]}</span>
      </div>
    </div>
  );
}

function MetricScaleBar({ resolution }: { resolution: number }) {
  const { t } = useI18n();
  const scale = resolveMetricScale(resolution);
  return (
    <div
      data-testid="map-scale-bar"
      aria-label={t("panels.map.scaleBarAria", { label: scale.label })}
      className={cn(
        MAP_CHIP_BASE_CLASS,
        "pointer-events-none flex shrink-0 select-none flex-col items-center justify-center gap-0.5 px-2 text-[10px] leading-none font-medium tabular-nums text-sp-text backdrop-blur-md",
      )}
    >
      <span className="whitespace-nowrap text-sp-text">{scale.label}</span>
      <span className="block border-x border-b border-sp-text" style={{ width: `${scale.widthPx}px`, height: 4 }} />
    </div>
  );
}

function GlobeMetricScaleBar({ status }: { status: GlobeMapStatus }) {
  const resolution = typeof status.resolution === "number" && Number.isFinite(status.resolution) && status.resolution > 0
    ? status.resolution
    : metersPerPixel(status.center[1], status.zoom, 512);
  return <MetricScaleBar resolution={resolution} />;
}

export interface WorkbenchMapProps {
  /** False when a kept-mounted workbench is hidden behind another shell route. */
  isVisible?: boolean;
  bbox?: Bbox | null;
  aoiBbox?: Bbox | null;
  aoiGeometry?: Json | null;
  aoiName?: string;
  aoiKind?: string;
  /** Rectangle-only DEM acquisition extent derived from the authoritative AOI bbox. */
  demEnvelopeBbox?: Bbox | null;
  /** Web Mercator tile-grid envelope covering the active AOI in XYZ/Wayback mode. */
  xyzTileCoverageBbox?: Bbox | null;
  /** Native-derived render-only authority for the persisted AOI, when available. */
  aoiDisplayAuthority?: CoreAoiDisplayAuthorityProjection | null;
  sceneBbox?: Bbox | null;
  /** Search-result extents shown while exact administrative geometry is being resolved. */
  candidateBboxes?: Bbox[];
  scenes?: SceneRow[];
  selectedSceneId?: string | null;
  hoveredSceneId?: string | null;
  hoverStore?: SceneHoverStore | null;
  stackSizeFor?: (sceneId: string) => number;
  stackScenesFor?: (sceneId: string) => SceneRow[];
  preview?: PreviewRuntimeState;
  previewTileLayer?: LandsatMapTilePreview | Sentinel2MapTilePreview | null;
  showTileStatusOverlay?: boolean;
  activePreviewProductKey?: string | null;
  onPreviewTileStatusChange?: (event: {
    productKey: string;
    identity: string;
    status: "loading" | "ready" | "failed";
    loadedCount: number;
    errorCount: number;
  }) => void;
  previewBbox?: Bbox | null;
  previewRenderBbox?: Bbox | null;
  previewGeometry?: Json | null;
  /** Native page render copy; never written back to previewGeometry. */
  previewRenderGeometry?: Json | null;
  /** Explicit multi-scene pinned previews toggled by row `预览` buttons (renders at opacity 1.0 clipped to footprints). */
  pinnedPreviews?: readonly PinnedMapPreviewEntry[];
  /** Invoked when a pinned raster preview fails to load in the map overlay. */
  onPinnedPreviewError?: (sceneId: string) => void;
  /** Undefined is legacy/no authority; an object is an identity-bound native result, including explicit nulls. */
  previewRenderAuthority?: PreviewRenderAuthority;
  layerKey: MapLayerKey;
  tiandituToken?: string;
  drawMode: WorkbenchDrawMode;
  drawActive: boolean;
  drawDisabled?: boolean;
  onLayerChange: (key: MapLayerKey) => void;
  onOpenTileDownloadWorkbench?: (suggestedTileSource: string) => void;
  onSceneSelect?: (sceneId: string) => void;
  onDrawModeChange: (mode: WorkbenchDrawMode) => void;
  onDrawActiveChange: (active: boolean) => void;
  /** Optional callback notifying parent overlays whenever AOI vertex editing activates or ends. */
  onEditingVerticesChange?: (editing: boolean) => void;
  onClearLayers: () => void;
  onRectDraw: (bbox: Bbox) => void;
  onPolygonDraw: (ring: [number, number][]) => void;
  onPointDraw: (lat: number, lng: number) => void;
  strictWorkspaceAoi?: boolean;
  orbitLabels?: { ascending: string; descending: string; unknown: string; heading?: string };
  chrome?: "default" | "panel";
  declutter?: boolean;
  fitScope?: "aoi" | "aoi-and-results";
  /** 足迹弹窗标题；默认 scene_id 保持旧界面不变 */
  popupTitleMode?: ScenePopupTitleMode;
  /** 隐藏足迹弹窗的「下载入口」行；默认显示（旧界面不变） */
  hideDownloadEntry?: boolean;
  /** Suppress built-in declutter legend dock when a specialized unified legend bar is passed in topControls. */
  hideDefaultLegend?: boolean;
  /** Optional commands beside the panel legend; absent in the classic workbench. */
  topControls?: React.ReactNode;
  /** Arrange top-right declutter controls (legend + topControls) in a single right-aligned vertical column. */
  verticalTopRightControls?: boolean;
  /** Indicates an external top-right toolbar (e.g. split-map agent action strip) occupies top-12 right-3, shifting internal overlays down. */
  hasExternalTopRightToolbar?: boolean;
  /** Vertical offset class for top-level map panel overlays (legend dock & stack popover) when a parent floating header occupies top-3. Defaults to "top-3". */
  topOverlayOffsetClass?: string;
  /** Disposable administrative candidate outline; never the working AOI. */
  adminPreviewGeometry?: Json | null;
  /** True when adminPreviewGeometry is only a coarse bounding-box fallback (online resolve unavailable). */
  adminPreviewIsBboxFallback?: boolean;
  /** Real raster overlay (stitched XYZ mosaic PNG/GeoTIFF preview or GEE/XYZ tile layer). */
  geodataRasterOverlay?: GeodataRasterOverlaySpec | null;
  /** Offline local PMTiles archive loaded onto the map. */
  localPmTiles?: LocalPmTilesInfo | null;
  /** Controlled callback when user loads or closes a local PMTiles archive on the map. */
  onLocalPmTilesChange?: (info: LocalPmTilesInfo | null) => void;
  /** Keep current map zoom/center steady when scenes change across data-source switches. */
  lockViewportOnSceneChange?: boolean;
  /** Optional subset workspace candidate footprints. */
  subsetFootprintGeometries?: readonly Json[];
  /** Optional subset workspace highlighted preview scene footprint. */
  subsetPreviewGeometry?: Json | null;
  /** Optional subset workspace highlighted preview scene bbox for quicklook overlay. */
  subsetPreviewImageBbox?: Bbox | null;
  /** Optional subset workspace highlighted preview quicklook URL. */
  subsetPreviewImageUrl?: string | null;
  /** Optional subset workspace authoritative intersection polygons. */
  subsetEffectiveGeometries?: readonly Json[];
  /** Explicit one-shot fitBounds request keyed by nonce. */
  focusBoundsRequest?: { bbox: Bbox; nonce: number } | null;
  /** Controlled multi-temporal split-screen swipe left (Before) layer. */
  swipeLeftLayer?: MapSwipeLayerSpec | null;
  /** Controlled multi-temporal split-screen swipe right (After) layer. */
  swipeRightLayer?: MapSwipeLayerSpec | null;
  /** Controlled split-screen divider position percentage (2..98). */
  swipePosition?: number;
  /** Callback invoked when the split-screen divider moves. */
  onSwipePositionChange?: (position: number) => void;
  /** Optional callback to clear pinned split-screen swipe comparison. */
  onClearSwipe?: () => void;
  /** Hide floating mouseover metadata card over footprints (use result-row info button and stack card instead). */
  disableSceneHoverCard?: boolean;
  /** Optional callback invoked when a vector AOI file/bundle is dropped directly onto the map canvas. */
  onVectorAoiImported?: (geometry: Record<string, unknown>, bbox: Bbox, label: string) => void;
  /** Runtime injection keeps the WebGL boundary replaceable in interaction tests. */
  globeRuntimeLoader?: () => Promise<GlobeRuntime>;
  globeImageLoader?: (url: string) => Promise<HTMLImageElement>;
  /** Enable the 2D/3D globe view switch on workbenches that support 3D mode. */
  globeToggleEnabled?: boolean;
  /** Controlled 2D/3D globe mode (falls back to internal state when omitted). */
  globeMode?: boolean;
  onGlobeModeChange?: (enabled: boolean) => void;
  /** Controlled 3D terrain toggle (falls back to internal state when omitted). */
  terrainEnabled?: boolean;
  onTerrainEnabledChange?: (enabled: boolean) => void;
  /** Controlled Tianditu place-label mode (falls back to internal state when omitted). */
  placeLabelMode?: PlaceLabelMode;
  onPlaceLabelModeChange?: (mode: PlaceLabelMode) => void;
  /** Controlled Tianditu global boundary (`ibo_w`) overlay toggle (falls back to internal state when omitted). */
  worldBoundaryEnabled?: boolean;
  onWorldBoundaryEnabledChange?: (enabled: boolean) => void;
  /** Override top offset class for the declutter same-frame stack popover (e.g. top-14 to clear Agent top toggle bar). */
  stackPopoverTopClass?: string;
  /** Suppresses framebuffer resizing while a splitter or sidebar is moving. */
  resizeSuspended?: boolean;
  /** Read-only extra layers synced one-way from Agent conversations, rendered with provenance tags. */
  extraFootprintLayers?: readonly SyncedAgentMapLayer[];
  /** Non-active visible multi-source batches rendered simultaneously beneath the active batch footprints. */
  multiSourceOverlayLayers?: readonly MultiSourceMapOverlayLayer[];
  /** Active batch legend metadata when Map Workbench holds 2+ multi-source batches. */
  multiSourceActiveLegend?: MultiSourceActiveLegendSpec | null;
  /** Declarative InSAR velocity raster overlay & interactive pixel/reference binding. */
  insarMapBinding?: InsarMapOverlayBinding | null;
  /** True when a mounted CF-1.8 `.nc` cube accepts pixel-click or transect-endpoint clicks. */
  cfGridInspectActive?: boolean;
  /** True when CF-1.8 transect endpoint picking owns map clicks unconditionally. */
  cfGridPickingTransect?: boolean;
  /** Callback fired on map click when CF-1.8 inspection or transect picking is active. */
  onCfGridMapClick?: (lat: number, lon: number) => void;
  /** Optional transient WGS84 GeoJSON displaying the active CF-1.8 transect A->B line & endpoints. */
  cfGridTransectGeoJson?: Record<string, unknown> | null;
  /** Optional extra action buttons injected into the layer manager header. */
  layerManagerExtraHeaderActions?: ReactNode;
  /** Optional floating overlays anchored strictly inside the map canvas viewport. */
  extraMapOverlays?: ReactNode;
  /** Unified layer-store workspace id; strict isolation between manual and agent workbenches. */
  mapWorkspaceId?: MapWorkspaceId;
  /** Optional key that resets ephemeral map state and camera fit lock on Agent session switch. */
  sessionResetKey?: string | number;
  /** Invoked when the layer manager toggles a synced Agent layer's visibility. */
  onToggleAgentLayer?: (agentLayerId: string) => void;
  /** Invoked when the layer manager removes a synced Agent layer. */
  onRemoveAgentLayer?: (agentLayerId: string) => void;
  /** Invoked when the layer manager clears unpinned pinned quicklook previews. */
  onClearPinnedPreviews?: () => void;
  onRemovePinnedPreview?: (sceneId: string) => void;
  /** Invoked when the layer manager clears the DEM / geodata raster overlay. */
  onClearGeodataOverlay?: () => void;
}

function StackPopoverItemRow({
  itemKey,
  isItemSelected,
  fallbackHovered,
  hoverStore,
  onHover,
  onSelect,
  title,
  dateStr,
  hasOrbitDir,
  orbitDir,
  stackShortTag,
  rawCloud,
  displayName,
  cloudLabel,
  selectedBadge,
}: {
  itemKey: string;
  isItemSelected: boolean;
  fallbackHovered: boolean;
  hoverStore: SceneHoverStore | null;
  onHover: (sceneId: string) => void;
  onSelect: () => void;
  title: string;
  dateStr: string;
  hasOrbitDir: boolean;
  orbitDir: string;
  stackShortTag: string;
  rawCloud: number | null;
  displayName: string;
  cloudLabel: string | null;
  selectedBadge: string;
}) {
  const storeHovered = useIsSceneHovered(hoverStore, itemKey);
  const isItemHovered = hoverStore ? storeHovered : fallbackHovered;
  return (
    <button
      type="button"
      onMouseEnter={() => onHover(itemKey)}
      onFocus={() => onHover(itemKey)}
      onClick={onSelect}
      title={title}
      className={cn(
        "w-full text-left px-3 py-1.5 flex items-center justify-between gap-2 border-b last:border-b-0 border-sp-line text-[13px] hover:bg-sp-hover cursor-pointer transition-colors",
        isItemSelected && "bg-sp-selected font-medium",
        isItemHovered && !isItemSelected && "bg-amber-500/10",
      )}
    >
      <div className="flex items-center gap-2 min-w-0">
        <span
          className={cn(
            "w-2 h-2 rounded-full shrink-0 transition-transform",
            isItemSelected
              ? "bg-sp-accent scale-125"
              : isItemHovered
                ? "bg-amber-400 scale-125"
                : "bg-sp-line",
          )}
        />
        <span className="tabular-nums text-sp-text font-medium shrink-0">{dateStr}</span>
        {hasOrbitDir && orbitDir && (
          <span className="text-sp-text-secondary shrink-0">{orbitDir}</span>
        )}
        {stackShortTag && (
          <span className="text-[11px] font-mono text-sp-text-secondary shrink-0">
            {stackShortTag}
          </span>
        )}
        {rawCloud !== null && cloudLabel && (
          <span className="text-[11px] text-sp-text-secondary shrink-0 tabular-nums">
            {cloudLabel}
          </span>
        )}
        <span className="font-mono text-sp-text-muted truncate">
          {displayName}
        </span>
      </div>
      {isItemSelected && (
        <span className="text-[11px] font-semibold text-sp-accent shrink-0">{selectedBadge}</span>
      )}
    </button>
  );
}

/** Newer Zoom-to-Layer request always wins, whether it came from the panel, the parent or the store. */
export function resolveEffectiveFocusRequest(
  requests: { bbox: Bbox; nonce: number }[],
): { bbox: Bbox; nonce: number } | null {
  if (requests.length === 0) return null;
  return requests.reduce((best, candidate) =>
    candidate.nonce >= best.nonce ? candidate : best);
}

/** Formats a pixel probe reading while deduplicating units that repeat the metric/band name (e.g. NDVI + NDVI). */
export function formatPixelProbeMetricValue(
  band: string,
  value: number,
  unit?: string | null,
): string {
  const formatted = Number(value).toFixed(4);
  const cleanUnit = (unit ?? "").trim();
  if (!cleanUnit || cleanUnit.toLowerCase() === band.trim().toLowerCase()) {
    return formatted;
  }
  return `${formatted} ${cleanUnit}`;
}

const EMPTY_BBOX_LIST: Bbox[] = [];
const EMPTY_SCENE_LIST: SceneRow[] = [];
const EMPTY_SUBSET_GEOMETRY_LIST: readonly Json[] = [];
const EMPTY_EXTRA_FOOTPRINT_LAYERS: readonly SyncedAgentMapLayer[] = [];
const EMPTY_MULTISOURCE_OVERLAY_LAYERS: readonly MultiSourceMapOverlayLayer[] = [];

function WorkbenchMapComponent({
  bbox,
  aoiBbox,
  aoiGeometry,
  aoiName = translateNow("panels.map.customAoi"),
  aoiKind = translateNow("panels.map.customAoi"),
  demEnvelopeBbox = null,
  xyzTileCoverageBbox = null,
  aoiDisplayAuthority = null,
  sceneBbox,
  candidateBboxes = EMPTY_BBOX_LIST,
  scenes = EMPTY_SCENE_LIST,
  selectedSceneId = null,
  hoveredSceneId = null,
  hoverStore = null,
  stackSizeFor,
  stackScenesFor,
  preview,
  previewTileLayer = null,
  activePreviewProductKey = null,
  onPreviewTileStatusChange,
  showTileStatusOverlay = true,
  previewBbox = null,
  previewRenderBbox = null,
  previewGeometry = null,
  previewRenderGeometry = null,
  previewRenderAuthority,
  pinnedPreviews,
  onPinnedPreviewError,
  layerKey,
  tiandituToken = "",
  drawMode,
  drawActive,
  onLayerChange,
  onOpenTileDownloadWorkbench,
  onSceneSelect,
  onDrawModeChange,
  onDrawActiveChange,
  onEditingVerticesChange,
  onClearLayers,
  onRectDraw,
  onPolygonDraw,
  onPointDraw,
  strictWorkspaceAoi = false,
  orbitLabels,
  chrome = "default",
  declutter = false,
  fitScope = "aoi",
  popupTitleMode = "scene_id",
  hideDownloadEntry = false,
  hideDefaultLegend = false,
  drawDisabled = false,
  isVisible = true,
  topControls,
  verticalTopRightControls = false,
  hasExternalTopRightToolbar = false,
  topOverlayOffsetClass = "top-3",
  adminPreviewGeometry = null,
  adminPreviewIsBboxFallback = false,
  geodataRasterOverlay = null,
  localPmTiles,
  onLocalPmTilesChange,
  lockViewportOnSceneChange = false,
  subsetFootprintGeometries = EMPTY_SUBSET_GEOMETRY_LIST,
  subsetPreviewGeometry = null,
  subsetPreviewImageBbox = null,
  subsetPreviewImageUrl = null,
  subsetEffectiveGeometries = EMPTY_SUBSET_GEOMETRY_LIST,
  focusBoundsRequest = null,
  swipeLeftLayer = null,
  swipeRightLayer = null,
  swipePosition = 50,
  onSwipePositionChange,
  onClearSwipe,
  disableSceneHoverCard = false,
  onVectorAoiImported,
  globeRuntimeLoader,
  globeImageLoader,
  globeToggleEnabled = false,
  globeMode: globeModeProp,
  onGlobeModeChange,
  terrainEnabled: terrainEnabledProp,
  onTerrainEnabledChange,
  placeLabelMode: placeLabelModeProp,
  onPlaceLabelModeChange,
  worldBoundaryEnabled: worldBoundaryEnabledProp,
  onWorldBoundaryEnabledChange,
  stackPopoverTopClass = "top-2",
  resizeSuspended = false,
  extraFootprintLayers = EMPTY_EXTRA_FOOTPRINT_LAYERS,
  multiSourceOverlayLayers = EMPTY_MULTISOURCE_OVERLAY_LAYERS,
  multiSourceActiveLegend = null,
  insarMapBinding = null,
  cfGridInspectActive = false,
  cfGridPickingTransect = false,
  onCfGridMapClick,
  cfGridTransectGeoJson = null,
  layerManagerExtraHeaderActions,
  extraMapOverlays,
  mapWorkspaceId = "manual",
  sessionResetKey,
  onToggleAgentLayer,
  onRemoveAgentLayer,
  onClearPinnedPreviews,
  onRemovePinnedPreview,
  onClearGeodataOverlay,
}: WorkbenchMapProps) {
  const { t, locale } = useI18n();
  const smokeMode = isUiSmokeMode();
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [htmlVectorDrag, setHtmlVectorDrag] = useState(false);
  const [nativeVectorDrag, setNativeVectorDrag] = useState(false);
  const [vectorImportBusy, setVectorImportBusy] = useState(false);
  const [vectorDropError, setVectorDropError] = useState<string | null>(null);
  const vectorDragDepthRef = useRef(0);
  const [uncontrolledLocalPmTiles, setUncontrolledLocalPmTiles] =
    useState<LocalPmTilesInfo | null>(null);
  const [localPmTilesVisible, setLocalPmTilesVisible] = useState(true);
  const activeLocalPmTiles =
    localPmTiles !== undefined ? localPmTiles : uncontrolledLocalPmTiles;
  const lastControlledPmTilesIdRef = useRef<string | null>(null);
  const pmTilesInspectGenRef = useRef(0);

  useEffect(() => {
    pmTilesInspectGenRef.current += 1;
  }, [localPmTiles]);

  useEffect(() => {
    return () => {
      pmTilesInspectGenRef.current += 1;
    };
  }, []);

  const hasLocalPmTilesSupport = useMemo(() => {
    try {
      return typeof getDesktopShellBridge()?.application?.inspectLocalPmTiles === "function";
    } catch {
      return false;
    }
  }, []);

  const updateActiveLocalPmTiles = useCallback(
    (next: LocalPmTilesInfo | null, bumpGen = true) => {
      if (bumpGen) {
        pmTilesInspectGenRef.current += 1;
      }
      if (localPmTiles === undefined) {
        setUncontrolledLocalPmTiles(next);
      }
      onLocalPmTilesChange?.(next);
      if (next) {
        setLocalPmTilesVisible(true);
      }
    },
    [localPmTiles, onLocalPmTilesChange],
  );



  const inspectAndAttachLocalPmTilesRef = useRef<
    (filePath: string, options?: { suppressErrorState?: boolean }) => Promise<string | null>
  >(async () => null);
  const mixedDropBatchGenRef = useRef(0);

  const applyDroppedVectorResult = useCallback(
    (res: Awaited<ReturnType<typeof importVectorPreview>>) => {
      if (!res.ok) {
        setVectorDropError(res.error);
        return;
      }
      setVectorDropError(null);
      onVectorAoiImported?.(res.geometry, res.bbox, res.label);
    },
    [onVectorAoiImported],
  );

  const [pendingVectorPreview, setPendingVectorPreview] = useState<AoiPreviewOk | null>(null);
  const [vectorFeatureBusy, setVectorFeatureBusy] = useState(false);
  const vectorImportVersionRef = useRef(0);

  const importPreview = useCallback(async (
    preview: AoiPreviewOk,
    name: string,
    featureIds?: string[],
    displayName?: string,
    existingToken?: { version: number; epoch: number },
  ) => {
    const version = existingToken?.version ?? ++vectorImportVersionRef.current;
    const epoch = existingToken?.epoch ?? advanceWorkingAoiMutationEpoch();
    const isCurrent = () =>
      version === vectorImportVersionRef.current &&
      epoch === captureWorkingAoiMutationEpoch();
    const result = await importVectorPreview(preview, name, {
      persistWorkingAoi: mapWorkspaceId === "manual",
      featureIds,
      displayName,
      shouldCommit: isCurrent,
    });
    if (!isCurrent() || isCancelledWorkingAoiResult(result)) return false;
    applyDroppedVectorResult(result);
    return result.ok;
  }, [applyDroppedVectorResult, mapWorkspaceId]);

  const beginVectorPreview = useCallback((
    preview: AoiPreviewOk,
    name: string,
    token?: { version: number; epoch: number },
  ) => {
    if (token && (token.version !== vectorImportVersionRef.current || token.epoch !== captureWorkingAoiMutationEpoch())) {
      return;
    }
    if ((preview.features?.length ?? 0) > 1) {
      setPendingVectorPreview(preview);
      return;
    }
    void importPreview(preview, name, undefined, undefined, token);
  }, [importPreview]);

  const handleSetGisLayerAsAoi = useCallback(
    (layer: UnifiedMapLayer) => {
      if (requiresDeferredVectorAoiResolution(layer)) {
        const localPath = layer.provenance.filePath;
        if (!isTauriDesktopHost() || !localPath) {
          setVectorDropError(t("mapWorkbench.conditions.vectorImportFailed"));
          return;
        }
        const version = ++vectorImportVersionRef.current;
        const epoch = advanceWorkingAoiMutationEpoch();
        const isCurrent = () =>
          version === vectorImportVersionRef.current &&
          epoch === captureWorkingAoiMutationEpoch();
        setVectorImportBusy(true);
        void previewAoiFile(localPath)
          .then((preview) => {
            if (!isCurrent()) return;
            if (!preview.ok) {
              setVectorDropError(preview.error || t("mapWorkbench.conditions.vectorImportFailed"));
              return;
            }
            if ((preview.features?.length ?? 0) > 1) {
              setVectorDropError(null);
              setPendingVectorPreview(preview);
              return;
            }
            if ((preview.features?.length ?? 0) === 0 || !preview.geojson) {
              setVectorDropError(t("mapWorkbench.conditions.vectorImportFailed"));
              return;
            }
            setVectorDropError(null);
            return importPreview(preview, layer.title, undefined, undefined, { version, epoch });
          })
          .catch((err) => {
            if (!isCurrent()) return;
            setVectorDropError(
              vectorImportErrorMessage(err, t("mapWorkbench.conditions.vectorImportFailed")),
            );
          })
          .finally(() => {
            if (isCurrent()) setVectorImportBusy(false);
          });
        return;
      }
      const rawGeoJson = getUnifiedLayerGeoJson(layer);
      const extracted = extractPolygonGeometryFromGeoJson(rawGeoJson);
      const layerBbox = bboxTupleToLike(layer.bbox);
      if (extracted) {
        const effectiveBbox = extracted.bbox ?? layerBbox;
        if (
          effectiveBbox &&
          effectiveBbox.west < effectiveBbox.east &&
          effectiveBbox.south < effectiveBbox.north
        ) {
          const applyExtractedLocally = () => {
            if (onVectorAoiImported) {
              onVectorAoiImported(extracted.geometry, effectiveBbox, layer.title);
              return;
            }
            onRectDraw(effectiveBbox);
          };
          const hasAoiNormalizeBridge =
            isTauriDesktopHost() &&
            typeof getDesktopShellBridge().application.aoiNormalize === "function";
          const buildFeatureCollection = (): Json => {
            const polygonFeatures =
              extracted.geometry.type === "MultiPolygon" &&
              Array.isArray(extracted.geometry.coordinates)
                ? (extracted.geometry.coordinates as unknown[]).map((coords, idx) => ({
                    type: "Feature",
                    properties: { _fid: String(idx) },
                    geometry: { type: "Polygon", coordinates: coords },
                  }))
                : [
                    {
                      type: "Feature",
                      properties: { _fid: "0" },
                      geometry: extracted.geometry,
                    },
                  ];
            return {
              type: "FeatureCollection",
              features: polygonFeatures,
            };
          };
          if (mapWorkspaceId === "manual" && hasAoiNormalizeBridge) {
            const version = ++vectorImportVersionRef.current;
            const epoch = advanceWorkingAoiMutationEpoch();
            const isCurrent = () =>
              version === vectorImportVersionRef.current &&
              epoch === captureWorkingAoiMutationEpoch();
            const featureCollection = buildFeatureCollection();
            void setWorkingAoiGeojsonFeatures(
              featureCollection,
              [],
              "",
              "merge",
              layer.title,
              { shouldCommit: isCurrent },
            )
              .then((res) => {
                if (!isCurrent() || isCancelledWorkingAoiResult(res)) return;
                if (res.ok && res.geometry && typeof res.geometry === "object") {
                  const normalizedBbox =
                    parseTupleOrObjectBbox(res.bbox) ?? effectiveBbox;
                  if (onVectorAoiImported) {
                    onVectorAoiImported(
                      res.geometry as Record<string, unknown>,
                      normalizedBbox,
                      layer.title,
                    );
                    return;
                  }
                  onRectDraw(normalizedBbox);
                  return;
                }
                applyExtractedLocally();
              })
              .catch(() => {
                if (!isCurrent()) return;
                applyExtractedLocally();
              });
            return;
          }
          if (
            mapWorkspaceId !== "manual" &&
            hasAoiNormalizeBridge &&
            extracted.geometry.type === "MultiPolygon"
          ) {
            const version = ++vectorImportVersionRef.current;
            const isCurrent = () => version === vectorImportVersionRef.current;
            const featureCollection = buildFeatureCollection();
            void normalizeMergedAoiGeometry(featureCollection, extracted.geometry)
              .then((res) => {
                if (!isCurrent()) return;
                if (res.ok && res.geometry && typeof res.geometry === "object") {
                  const normalizedBbox =
                    parseTupleOrObjectBbox(res.bbox) ?? effectiveBbox;
                  if (onVectorAoiImported) {
                    onVectorAoiImported(
                      res.geometry as Record<string, unknown>,
                      normalizedBbox,
                      layer.title,
                    );
                    return;
                  }
                  onRectDraw(normalizedBbox);
                  return;
                }
                applyExtractedLocally();
              })
              .catch(() => {
                if (!isCurrent()) return;
                applyExtractedLocally();
              });
            return;
          }
          applyExtractedLocally();
          return;
        }
      }
      const aoiGeomOverride =
        layer.payload.renderKind === "geojson_vector" ? layer.payload.aoiGeometry : null;
      const effectiveBbox = layerBbox;
      if (!effectiveBbox || effectiveBbox.west >= effectiveBbox.east || effectiveBbox.south >= effectiveBbox.north) {
        return;
      }
      const rectGeometry: Record<string, unknown> = {
        type: "Polygon",
        coordinates: [
          [
            [effectiveBbox.west, effectiveBbox.south],
            [effectiveBbox.east, effectiveBbox.south],
            [effectiveBbox.east, effectiveBbox.north],
            [effectiveBbox.west, effectiveBbox.north],
            [effectiveBbox.west, effectiveBbox.south],
          ],
        ],
      };
      const candidateGeometry =
        (aoiGeomOverride && typeof aoiGeomOverride === "object" ? aoiGeomOverride : null) ??
        rectGeometry;
      if (onVectorAoiImported) {
        onVectorAoiImported(candidateGeometry, effectiveBbox, layer.title);
        return;
      }
      if (mapWorkspaceId !== "manual") {
        const singleRing = extractEditableSingleRingAoi(candidateGeometry as Json);
        if (singleRing) {
          onPolygonDraw(singleRing);
        } else {
          onRectDraw(effectiveBbox);
        }
        return;
      }
      if (isTauriDesktopHost()) {
        const version = ++vectorImportVersionRef.current;
        const epoch = advanceWorkingAoiMutationEpoch();
        const isCurrent = () =>
          version === vectorImportVersionRef.current &&
          epoch === captureWorkingAoiMutationEpoch();
        void setWorkingAoi(candidateGeometry as Json, layer.title, "uploaded_geometry", {
          shouldCommit: isCurrent,
        })
          .then((res) => {
            if (!isCurrent() || isCancelledWorkingAoiResult(res)) return;
            if (!res.ok) {
              setVectorDropError(res.error || t("mapWorkbench.conditions.vectorImportFailed"));
            }
          })
          .catch((err) => {
            if (!isCurrent()) return;
            setVectorDropError(
              vectorImportErrorMessage(err, t("mapWorkbench.conditions.vectorImportFailed")),
            );
          });
      }
    },
    [importPreview, mapWorkspaceId, onPolygonDraw, onRectDraw, onVectorAoiImported, t],
  );

  useNativeVectorDropTarget({
    enabled: Boolean(onVectorAoiImported || hasLocalPmTilesSupport || isTauriDesktopHost()),
    priority: 10,
    containerRef,
    onHoverChange: setNativeVectorDrag,
    onPathsDropped: (paths) => {
      const { pmtilesPath, remainingPaths, gisPaths } = partitionDroppedMapPaths(paths);
      const batchGen = (mixedDropBatchGenRef.current += 1);
      const isCurrentBatch = () => mixedDropBatchGenRef.current === batchGen;
      if (pmtilesPath && remainingPaths.length === 0) {
        setVectorImportBusy(true);
        const pmtilesOnlyTask = inspectAndAttachLocalPmTilesRef.current(pmtilesPath, {
          suppressErrorState: true,
        });
        void runMixedMapDrop({
          pmtilesTask: pmtilesOnlyTask,
          otherTask: Promise.resolve([]),
          isCurrent: isCurrentBatch,
          onSettledError: setVectorDropError,
        }).finally(() => {
          if (isCurrentBatch()) setVectorImportBusy(false);
        });
        return;
      }

      const hasInspectBridge =
        typeof getDesktopShellBridge().application.inspectLocalGisFile === "function";
      const pmtilesTask = pmtilesPath
        ? inspectAndAttachLocalPmTilesRef.current(pmtilesPath, { suppressErrorState: true })
        : null;

      if (gisPaths.length > 0 && hasInspectBridge) {
        setVectorImportBusy(true);
        const gisTask = (async (): Promise<string[]> => {
          const errors: string[] = [];
          try {
            for (const targetPath of gisPaths) {
              const inspected = await inspectLocalGisFile(targetPath, { renderPreview: true });
              const pushed = pushLocalGisResultToMapLayer(inspected, mapWorkspaceId);
              if (!pushed.ok) {
                errors.push(pushed.error);
              }
            }
          } catch (err) {
            errors.push(
              vectorImportErrorMessage(err, t("mapWorkbench.conditions.vectorImportFailed")),
            );
          }
          return errors;
        })();
        void runMixedMapDrop({
          pmtilesTask,
          otherTask: gisTask,
          isCurrent: isCurrentBatch,
          onSettledError: setVectorDropError,
        }).finally(() => {
          if (isCurrentBatch()) setVectorImportBusy(false);
        });
        return;
      }

      if (!onVectorAoiImported) {
        if (pmtilesTask) {
          setVectorImportBusy(true);
          void runMixedMapDrop({
            pmtilesTask,
            otherTask: Promise.resolve([]),
            isCurrent: isCurrentBatch,
            onSettledError: setVectorDropError,
          }).finally(() => {
            if (isCurrentBatch()) setVectorImportBusy(false);
          });
        }
        return;
      }

      const version = ++vectorImportVersionRef.current;
      const epoch = advanceWorkingAoiMutationEpoch();
      const isCurrent = () =>
        version === vectorImportVersionRef.current &&
        epoch === captureWorkingAoiMutationEpoch();
      setVectorImportBusy(true);
      const vectorTask = previewVectorFromNativePaths(remainingPaths)
        .then((result): string[] => {
          if (!isCurrent()) return [];
          if (!result.ok) {
            return [result.error];
          }
          beginVectorPreview(result.preview, result.primaryFile, { version, epoch });
          return [];
        })
        .catch((err): string[] => {
          if (!isCurrent()) return [];
          return [vectorImportErrorMessage(err, t("mapWorkbench.conditions.vectorImportFailed"))];
        });
      void runMixedMapDrop({
        pmtilesTask,
        otherTask: vectorTask,
        isCurrent: () => isCurrentBatch() && isCurrent(),
        onSettledError: setVectorDropError,
      }).finally(() => {
        if (isCurrentBatch()) {
          setVectorImportBusy(false);
        }
      });
    },
  });
  const [containerWidth, setContainerWidth] = useState<number>(1000);
  const [containerHeight, setContainerHeight] = useState<number>(600);
  const [legendOpen, setLegendOpen] = useState(false);
  const legendPopoverRef = useRef<HTMLDivElement | null>(null);
  const topRightDockRef = useRef<HTMLDivElement | null>(null);
  const [horizontalDockBottomPx, setHorizontalDockBottomPx] = useState<number>(0);
  const [geeBottomDockOffsetPx, setGeeBottomDockOffsetPx] = useState<number>(44);
  const legendButtonRef = useRef<HTMLButtonElement | null>(null);
  const legendTriggerLeftRef = useRef<HTMLSpanElement | null>(null);
  const legendGridContentRef = useRef<HTMLDivElement | null>(null);
  const [dockMetrics, setDockMetrics] = useState<{
    closedW: number;
    openW: number;
    openH: number;
  }>({ closedW: 112, openW: 192, openH: 82 });
  const [attributionOpen, setAttributionOpen] = useState(false);
  const [attributionHovered, setAttributionHovered] = useState(false);

  // 地图来源展开后 4 秒自动收起；鼠标停留时不收
  useEffect(() => {
    if (!attributionOpen || attributionHovered) return;
    const timer = window.setTimeout(() => setAttributionOpen(false), 4000);
    return () => window.clearTimeout(timer);
  }, [attributionOpen, attributionHovered]);
  const attributionRef = useRef<HTMLDivElement | null>(null);
  const attributionButtonRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    if (!attributionOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setAttributionOpen(false);
    };
    const onPointerDown = (e: MouseEvent | TouchEvent) => {
      if (
        attributionRef.current &&
        !attributionRef.current.contains(e.target as Node) &&
        attributionButtonRef.current &&
        !attributionButtonRef.current.contains(e.target as Node)
      ) {
        setAttributionOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    document.addEventListener("pointerdown", onPointerDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPointerDown);
    };
  }, [attributionOpen]);

  useEffect(() => {
    if (!containerRef.current) return;
    const updateSize = () => {
      if (containerRef.current) {
        setContainerWidth(containerRef.current.clientWidth);
        setContainerHeight(containerRef.current.clientHeight);
      }
    };
    updateSize();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver((entries) => {
      for (const entry of entries) {
        setContainerWidth(entry.contentRect.width);
        setContainerHeight(entry.contentRect.height);
      }
    });
    observer.observe(containerRef.current);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    if (!legendOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setLegendOpen(false);
    };
    const onPointerDown = (e: MouseEvent | TouchEvent) => {
      if (
        legendPopoverRef.current &&
        !legendPopoverRef.current.contains(e.target as Node) &&
        legendButtonRef.current &&
        !legendButtonRef.current.contains(e.target as Node)
      ) {
        setLegendOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    document.addEventListener("pointerdown", onPointerDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPointerDown);
    };
  }, [legendOpen]);
  const effectiveToken = effectiveTiandituToken(tiandituToken);
  const hasTiandituToken = hasEffectiveTiandituToken(tiandituToken);
  const requestedLayerKey = isEnabledMapProvider(layerKey)
    ? layerKey
    : DEFAULT_MAP_PROVIDER.key;
  const requestedLayer = MAP_LAYERS[requestedLayerKey];
  const effectiveLayerKey = requestedLayer.requiresToken && !hasTiandituToken
    ? DEFAULT_MAP_PROVIDER.key
    : requestedLayerKey;
  const layer = MAP_LAYERS[effectiveLayerKey];
  const providerCrs = layer.crs;
  const [uncontrolledPlaceLabelMode, setUncontrolledPlaceLabelMode] = useState<PlaceLabelMode>(
    () => recommendedPlaceLabelModeForBasemap(effectiveLayerKey),
  );
  const placeLabelMode = placeLabelModeProp ?? uncontrolledPlaceLabelMode;
  const setPlaceLabelMode = useCallback(
    (next: PlaceLabelMode) => {
      if (placeLabelModeProp === undefined) setUncontrolledPlaceLabelMode(next);
      onPlaceLabelModeChange?.(next);
    },
    [placeLabelModeProp, onPlaceLabelModeChange],
  );
  const prevEffectiveLayerKeyRef = useRef<MapProviderKey>(effectiveLayerKey);
  useEffect(() => {
    const prevKey = prevEffectiveLayerKeyRef.current;
    if (prevKey === effectiveLayerKey) return;
    prevEffectiveLayerKeyRef.current = effectiveLayerKey;
    if (placeLabelMode === "off") return;
    const prevRec = recommendedPlaceLabelModeForBasemap(prevKey);
    const nextRec = recommendedPlaceLabelModeForBasemap(effectiveLayerKey);
    if (
      nextRec !== prevRec &&
      (placeLabelMode === prevRec || (nextRec !== "image" && placeLabelMode === "image"))
    ) {
      setPlaceLabelMode(nextRec);
    }
  }, [effectiveLayerKey, placeLabelMode, setPlaceLabelMode]);
  const [uncontrolledWorldBoundary, setUncontrolledWorldBoundary] = useState<boolean>(false);
  const worldBoundaryEnabled = worldBoundaryEnabledProp ?? uncontrolledWorldBoundary;
  const setWorldBoundaryEnabled = useCallback(
    (next: boolean) => {
      if (worldBoundaryEnabledProp === undefined) setUncontrolledWorldBoundary(next);
      onWorldBoundaryEnabledChange?.(next);
    },
    [worldBoundaryEnabledProp, onWorldBoundaryEnabledChange],
  );
  const effectiveWorldBoundaryEnabled = Boolean(worldBoundaryEnabled && hasTiandituToken);
  const annotationPreference = useMemo<AnnotationOverlayPreference>(
    () => ({
      image: placeLabelMode === "image",
      vector: placeLabelMode === "vector",
      terrain: placeLabelMode === "terrain",
      boundary: effectiveWorldBoundaryEnabled,
    }),
    [placeLabelMode, effectiveWorldBoundaryEnabled],
  );
  const effectiveAnnotations = useMemo(
    () => effectiveAnnotationOverlays(annotationPreference, effectiveLayerKey === "googleHybrid"),
    [annotationPreference, effectiveLayerKey],
  );
  const effectivePlaceLabelMode: PlaceLabelMode = effectiveAnnotations.image
    ? "image"
    : effectiveAnnotations.vector
      ? "vector"
      : effectiveAnnotations.terrain
        ? "terrain"
        : "off";
  const lastNonOffPlaceLabelModeRef = useRef<Exclude<PlaceLabelMode, "off">>("image");
  useEffect(() => {
    if (placeLabelMode !== "off") {
      lastNonOffPlaceLabelModeRef.current = placeLabelMode;
    }
  }, [placeLabelMode]);
  const handleTogglePlaceLabelsFromPanel = useCallback(
    (visible: boolean) => {
      setPlaceLabelMode(visible ? lastNonOffPlaceLabelModeRef.current : "off");
    },
    [setPlaceLabelMode],
  );
  const aoiEnvelope = useMemo(
    () => aoiDisplayAuthority?.envelope ?? (aoiGeometry ? deriveWrappedAoiEnvelope(aoiGeometry) : null),
    [aoiDisplayAuthority, aoiGeometry],
  );
  const unsupportedAoiProjection = Boolean(aoiGeometry && !aoiEnvelope && !aoiDisplayAuthority);
  const displayAoi = useMemo(
    () => (
      aoiDisplayAuthority?.render_geometry
        ?? (aoiGeometry && aoiEnvelope
          ? isFullWorldDisplayEnvelope(aoiEnvelope)
            ? aoiGeometry
            : shiftPolygonalGeojsonToDisplayDomain(aoiGeometry, aoiEnvelope)
          : null)
    ),
    [aoiDisplayAuthority, aoiEnvelope, aoiGeometry],
  );
  const renderedAoi = useMemo(
    () => displayAoi ? projectGeometryForMapProvider(displayAoi, providerCrs) : null,
    [displayAoi, providerCrs],
  );
  const displayCandidateBboxes = useMemo(
    () => candidateBboxes.flatMap((candidate) => {
      if (!isLocalDisplayBbox(candidate)) return [];
      const projected = aoiEnvelope
        ? shiftBboxToDisplayDomain(candidate, aoiEnvelope)
        : candidate;
      return isLocalDisplayBbox(projected)
        ? [projected]
        : [];
    }),
    [aoiEnvelope, candidateBboxes],
  );
  const renderedCandidateBboxes = useMemo(
    () => displayCandidateBboxes.map((candidate) =>
      projectBboxForMapProvider(candidate, providerCrs)),
    [displayCandidateBboxes, providerCrs],
  );
  const displayDemEnvelopeBbox = useMemo(() => {
    if (!demEnvelopeBbox) return null;
    const projected = aoiEnvelope
      ? shiftBboxToDisplayDomain(demEnvelopeBbox, aoiEnvelope)
      : demEnvelopeBbox;
    if (isLocalDisplayBbox(projected)) return projected;
    if (!aoiEnvelope) return null;
    const continuous = expandedDemDisplayBbox(aoiEnvelope, DEM_BBOX_BUFFER_DEGREES);
    return isLocalDisplayBbox(continuous) ? continuous : null;
  }, [aoiEnvelope, demEnvelopeBbox]);
  const renderedDemEnvelopeBbox = useMemo(
    () => displayDemEnvelopeBbox
      ? projectBboxForMapProvider(displayDemEnvelopeBbox, providerCrs)
      : null,
    [displayDemEnvelopeBbox, providerCrs],
  );
  const displayXyzTileCoverageBbox = useMemo(() => {
    if (!isValidBbox(xyzTileCoverageBbox)) return null;
    const shifted = aoiEnvelope
      ? shiftBboxToDisplayDomain(xyzTileCoverageBbox, aoiEnvelope)
      : xyzTileCoverageBbox;
    return isLocalDisplayBbox(shifted) ? shifted : null;
  }, [aoiEnvelope, xyzTileCoverageBbox]);
  const renderedXyzTileCoverageBbox = useMemo(
    () => displayXyzTileCoverageBbox
      ? projectBboxForMapProvider(displayXyzTileCoverageBbox, providerCrs)
      : null,
    [displayXyzTileCoverageBbox, providerCrs],
  );
  const displayCandidateFocusBbox = useMemo(
    () => candidateViewBbox(displayCandidateBboxes),
    [displayCandidateBboxes],
  );
  const admittedSceneEntries = useMemo(
    () => scenes.flatMap((scene, index) => {
      const bboxFallback = !scene.footprint_geojson
        ? sceneFootprintFromBbox(scene.footprint_bbox)
        : null;
      const authoritativeFootprint = sceneFootprintRenderModel(scene.footprint_geojson) ?? bboxFallback;
      if (!authoritativeFootprint) return [];
      const canonicalGeometry = scene.footprint_geojson ?? bboxFallback?.geojson ?? null;
      const nativeAuthority = aoiDisplayAuthority &&
        scene.render_authority?.region_id === aoiDisplayAuthority.region_id &&
        scene.render_authority.revision === aoiDisplayAuthority.revision;
      const rawGlobalFallback = !aoiDisplayAuthority && isFullWorldDisplayEnvelope(aoiEnvelope);
      const requiresNativeSceneProjection = Boolean(
        aoiDisplayAuthority?.render_geometry
        && aoiDisplayAuthority.envelope.crossesAntimeridian
        && scene.footprint_geojson,
      );
      if (unsupportedAoiProjection) return [];
      const canonicalProjection = rawGlobalFallback
        ? canonicalGeometry
        : aoiEnvelope && canonicalGeometry
          ? shiftPolygonalGeojsonToLongitudeReference(canonicalGeometry, aoiEnvelope)
          : null;
      const renderedGeometry = aoiDisplayAuthority?.render_geometry
        ? nativeAuthority && scene.render_geometry
          ? scene.render_geometry
          : requiresNativeSceneProjection
            ? null
            : canonicalProjection
        : canonicalProjection;
      // Native antimeridian copies are required for authoritative GeoJSON. A
      // bbox-only legacy row has no seam geometry to preserve, so its shifted
      // render-only rectangle remains admissible.
      if (aoiEnvelope && scene.footprint_geojson && !renderedGeometry) return [];
      const footprint = renderedGeometry
        ? sceneFootprintRenderModel(canonicalGeometry, renderedGeometry)
        : (!aoiEnvelope && !aoiDisplayAuthority && !aoiGeometry ? authoritativeFootprint : null);
      return footprint ? [{
        scene,
        displayGeometry: renderedGeometry ?? canonicalGeometry,
        displayFootprint: footprint,
        footprint: projectSceneFootprintForMapProvider(footprint, providerCrs),
        index,
      }] : [];
    }),
    [aoiDisplayAuthority, aoiEnvelope, aoiGeometry, providerCrs, scenes, unsupportedAoiProjection],
  );
  const displaySceneUnion = useMemo(
    () =>
      unionBbox(
        admittedSceneEntries
          .filter((entry) => !isContinentalPassSwotFootprint(entry.scene))
          .map((entry) => entry.displayFootprint.bbox),
      ),
    [admittedSceneEntries],
  );
  const displayAoiFocusBbox = useMemo(() => {
    const projectedExplicitBbox = aoiEnvelope && isValidBbox(bbox)
      ? shiftBboxToDisplayDomain(bbox, aoiEnvelope)
      : bbox;
    return isLocalDisplayBbox(projectedExplicitBbox)
      ? projectedExplicitBbox
      : aoiEnvelope
      ? continuousDisplayBbox(aoiEnvelope)
      : isLocalDisplayBbox(aoiBbox)
      ? aoiBbox
      : displayCandidateFocusBbox ?? null;
  }, [aoiBbox, aoiEnvelope, bbox, displayCandidateFocusBbox]);
  const aoiFocusBbox = useMemo(
    () => displayAoiFocusBbox ? projectBboxForMapProvider(displayAoiFocusBbox, providerCrs) : null,
    [displayAoiFocusBbox, providerCrs],
  );
  const displayFitBbox = useMemo(() => {
    // Precedence is a contract (AOI-REG-003 / UI-REG-003): an explicit focus bbox, shifted into the
    // AOI's world copy, outranks the AOI envelope; only then the envelope, the AOI bbox, candidates.
    const baseAoiBbox = displayAoiFocusBbox;

    if (fitScope === "aoi-and-results") {
      const sceneUnion = isLocalDisplayBbox(displaySceneUnion) ? displaySceneUnion : null;
      if (baseAoiBbox && sceneUnion) {
        return unionBbox([baseAoiBbox, sceneUnion]) ?? baseAoiBbox;
      }
      if (baseAoiBbox) return baseAoiBbox;
      if (sceneUnion) return sceneUnion;
      return DEFAULT_BBOX;
    }

    if (baseAoiBbox) return baseAoiBbox;
    // 当 strictWorkspaceAoi 为真时，范围由 AOI 严格主导，严禁回退到场景脚印导致切源视图跳动
    if (strictWorkspaceAoi) return DEFAULT_BBOX;
    if (isLocalDisplayBbox(sceneBbox)) return sceneBbox;
    if (isLocalDisplayBbox(displaySceneUnion)) return displaySceneUnion;
    return DEFAULT_BBOX;
  }, [displayAoiFocusBbox, displaySceneUnion, fitScope, sceneBbox, strictWorkspaceAoi]);
  const fitBbox = useMemo(
    () => projectBboxForMapProvider(displayFitBbox, providerCrs),
    [displayFitBbox, providerCrs],
  );
  const [mapStatus, setMapStatus] = useState<MapRuntimeStatus>("map_initializing");
  const [uncontrolledGlobeMode, setUncontrolledGlobeMode] = useState(false);
  const globeMode = globeToggleEnabled ? (globeModeProp ?? uncontrolledGlobeMode) : false;
  const setGlobeMode = useCallback(
    (next: boolean | ((prev: boolean) => boolean)) => {
      const resolved = typeof next === "function" ? next(globeMode) : next;
      if (globeModeProp === undefined) setUncontrolledGlobeMode(resolved);
      onGlobeModeChange?.(resolved);
    },
    [globeMode, globeModeProp, onGlobeModeChange],
  );
  const [globeZoomControls, setGlobeZoomControls] = useState<GlobeZoomControls | null>(null);
  const [globeStatus, setGlobeStatus] = useState<GlobeMapStatus | null>(null);
  const globeStatusRef = useRef<GlobeMapStatus | null>(null);
  const globeModeRef = useRef(globeMode);
  globeModeRef.current = globeMode;
  const compassNeedleRef = useRef<SVGSVGElement | null>(null);
  const lastBearingRef = useRef(0);
  const lastPitchRef = useRef(0);
  const show3dCompassRef = useRef(false);
  const [show3dCompass, setShow3dCompass] = useState(false);
  const handleGlobeStatusChange = useCallback((status: GlobeMapStatus | null) => {
    if (!status) {
      lastBearingRef.current = 0;
      lastPitchRef.current = 0;
      if (show3dCompassRef.current) {
        show3dCompassRef.current = false;
        setShow3dCompass(false);
      }
      if (globeStatusRef.current !== null) {
        globeStatusRef.current = null;
        setGlobeStatus(null);
      }
      return;
    }
    lastBearingRef.current = status.bearing;
    lastPitchRef.current = status.pitch;
    if (compassNeedleRef.current) {
      compassNeedleRef.current.style.transform = `rotate(${-status.bearing}deg)`;
    }
    const nextShow = shouldShow3dCompass({
      globeMode: globeModeRef.current,
      bearing: status.bearing,
      pitch: status.pitch,
    });
    if (show3dCompassRef.current !== nextShow) {
      show3dCompassRef.current = nextShow;
      setShow3dCompass(nextShow);
    }
    if (!isGlobeStatusUiEqual(globeStatusRef.current, status)) {
      globeStatusRef.current = status;
      setGlobeStatus(status);
    }
  }, []);
  useEffect(() => {
    const nextShow = shouldShow3dCompass({
      globeMode,
      bearing: lastBearingRef.current,
      pitch: lastPitchRef.current,
    });
    if (show3dCompassRef.current !== nextShow) {
      show3dCompassRef.current = nextShow;
      setShow3dCompass(nextShow);
    }
  }, [globeMode]);
  useEffect(() => {
    if (show3dCompass && compassNeedleRef.current) {
      compassNeedleRef.current.style.transform = `rotate(${-lastBearingRef.current}deg)`;
    }
  }, [show3dCompass]);
  const fallbackGlobeStatus = useMemo<GlobeMapStatus>(() => {
    const centerLng = (displayFitBbox.west + displayFitBbox.east) / 2;
    const centerLat = (displayFitBbox.south + displayFitBbox.north) / 2;
    const lat = Number.isFinite(centerLat) ? centerLat : 0;
    const lng = Number.isFinite(centerLng) ? centerLng : 0;
    const zoom = 4;
    return {
      center: [lng, lat],
      zoom,
      pitch: 0,
      bearing: 0,
      resolution: metersPerPixel(lat, zoom, 512),
    };
  }, [displayFitBbox]);
  const activeGlobeStatus = globeStatus ?? fallbackGlobeStatus;
  const [mapContextMenu, setMapContextMenu] = useState<MapContextMenuState | null>(null);
  const [uncontrolledTerrainEnabled, setUncontrolledTerrainEnabled] = useState(true);
  const terrainEnabled = terrainEnabledProp ?? uncontrolledTerrainEnabled;
  const setTerrainEnabled = useCallback(
    (next: boolean | ((prev: boolean) => boolean)) => {
      const resolved = typeof next === "function" ? next(terrainEnabled) : next;
      if (terrainEnabledProp === undefined) setUncontrolledTerrainEnabled(resolved);
      onTerrainEnabledChange?.(resolved);
    },
    [terrainEnabled, terrainEnabledProp, onTerrainEnabledChange],
  );
  const [mapClearEpoch, setMapClearEpoch] = useState(0);
  const clearMapLayers = useCallback(() => {
    setMapClearEpoch((value) => value + 1);
    onClearLayers();
  }, [onClearLayers]);
  const globeBasemapKey = effectiveLayerKey;
  // PR2 unified MapLibre engine supports all 17 basemaps (including GCJ-02 via gcj02://) in 2D and 3D.
  const globeBasemapFallback = false;
  const [editingVertices, setEditingVertices] = useState(false);
  const onEditingVerticesChangeRef = useRef(onEditingVerticesChange);
  onEditingVerticesChangeRef.current = onEditingVerticesChange;
  const effectiveEditingVertices = editingVertices && !drawDisabled;
  useEffect(() => {
    onEditingVerticesChange?.(effectiveEditingVertices);
  }, [effectiveEditingVertices, onEditingVerticesChange]);
  useEffect(() => {
    return () => {
      onEditingVerticesChangeRef.current?.(false);
    };
  }, []);
  const aoiRingBeforeEditRef = useRef<[number, number][] | null>(null);
  const vertexEditDirtyRef = useRef(false);
  const [layersOpen, setLayersOpen] = useState(false);
  const [layerManagerCollapsed, setLayerManagerCollapsed] = useState(false);
  useEffect(() => {
    if (!layersOpen) setLayerManagerCollapsed(false);
  }, [layersOpen]);
  const [localGeodataRasterOverlay, setLocalGeodataRasterOverlay] =
    useState<GeodataRasterOverlaySpec | null>(null);
  const [geodataOverlayVisible, setGeodataOverlayVisible] = useState<boolean>(true);
  useEffect(() => {
    if (geodataRasterOverlay) {
      setLocalGeodataRasterOverlay(null);
      setGeodataOverlayVisible(true);
    }
  }, [geodataRasterOverlay]);
  useEffect(() => {
    if (drawActive) setEditingVertices(false);
  }, [drawActive]);
  const canEditAoi = useMemo(
    () => (aoiGeometry ? isEditableSingleRingAoiGeometry(aoiGeometry) : isValidBbox(aoiBbox)),
    [aoiBbox, aoiGeometry],
  );
  useEffect(() => {
    if (!canEditAoi) setEditingVertices(false);
  }, [canEditAoi]);
  const captureCurrentEditableRing = useCallback((): [number, number][] | null => {
    const extracted = extractEditableSingleRingAoi(aoiGeometry);
    if (extracted) {
      return extracted;
    }
    if (isValidBbox(aoiBbox)) {
      return [
        [aoiBbox.west, aoiBbox.south],
        [aoiBbox.east, aoiBbox.south],
        [aoiBbox.east, aoiBbox.north],
        [aoiBbox.west, aoiBbox.north],
        [aoiBbox.west, aoiBbox.south],
      ];
    }
    return null;
  }, [aoiBbox, aoiGeometry]);
  const handleToggleEditVertices = useCallback(() => {
    if (drawActive) onDrawActiveChange(false);
    setEditingVertices((prev) => {
      const next = !prev;
      if (next) {
        aoiRingBeforeEditRef.current = captureCurrentEditableRing();
        vertexEditDirtyRef.current = false;
        setLayersOpen(false);
      } else {
        aoiRingBeforeEditRef.current = null;
        vertexEditDirtyRef.current = false;
      }
      return next;
    });
  }, [drawActive, onDrawActiveChange, captureCurrentEditableRing]);
  const handleFinishEditVertices = useCallback(() => {
    aoiRingBeforeEditRef.current = null;
    vertexEditDirtyRef.current = false;
    setEditingVertices(false);
  }, []);
  const handleCancelEditVertices = useCallback(() => {
    const saved = aoiRingBeforeEditRef.current;
    const wasDirty = vertexEditDirtyRef.current;
    aoiRingBeforeEditRef.current = null;
    vertexEditDirtyRef.current = false;
    setEditingVertices(false);
    if (wasDirty && saved) {
      onPolygonDraw(saved);
    }
  }, [onPolygonDraw]);
  const handleCanvasPolygonDraw = useCallback(
    (ring: [number, number][]) => {
      if (editingVertices) {
        vertexEditDirtyRef.current = true;
      }
      onPolygonDraw(ring);
    },
    [editingVertices, onPolygonDraw],
  );
  useEffect(() => {
    if (!editingVertices || drawDisabled) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        handleCancelEditVertices();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [editingVertices, drawDisabled, handleCancelEditVertices]);
  const effectiveGeodataOverlay = localGeodataRasterOverlay ?? geodataRasterOverlay ?? null;

  // ------------------------------------------------------------------
  // Single SSOT Unified Map Layer Store Subscription
  // ------------------------------------------------------------------
  const unifiedWorkspace = useUnifiedMapLayerWorkspace(mapWorkspaceId);
  const lastDeckDescriptorsRef = useRef<DeckOverlayDescriptor[] | null>(null);
  const deckSink = useMemo<DeckOverlaySink>(
    () => ({
      setLayers(layers) {
        if (lastDeckDescriptorsRef.current === layers) return;
        lastDeckDescriptorsRef.current = layers;
      },
      clear() {
        if (lastDeckDescriptorsRef.current === null) return;
        lastDeckDescriptorsRef.current = null;
      },
    }),
    [],
  );
  const lastRasterStyleMetaRef = useRef<UnifiedRasterStyleMeta | null>(null);
  const handleRasterStyleChange = useCallback((meta: UnifiedRasterStyleMeta) => {
    lastRasterStyleMetaRef.current = meta;
  }, []);

  const [geeProbeMode, setGeeProbeMode] = useState(false);
  const geeProbeReqSeqRef = useRef(0);
  const [vectorInspectorFeature, setVectorInspectorFeature] =
    useState<VectorFeatureInspectorPayload | null>(null);
  const [geeProbeState, setGeeProbeState] = useState<{
    loading: boolean;
    artifactId?: string;
    lon: number;
    lat: number;
    result?: {
      values: Record<string, number>;
      unit: string;
      qa_mask_method: string;
      dataset_id: string;
    } | null;
    localLayers?: Array<{
      id: string;
      title: string;
      min?: number;
      max?: number;
      unit?: string;
    }>;
    queriedFeatures?: Array<{
      layerId: string;
      geometryType?: string;
      properties: Record<string, unknown>;
    }>;
    error?: string | null;
  } | null>(null);
  useEffect(() => {
    geeProbeReqSeqRef.current += 1;
    setGeeProbeMode(false);
    setGeeProbeState(null);
    setVectorInspectorFeature(null);
  }, [mapWorkspaceId, sessionResetKey]);
  useEffect(() => {
    if (drawActive || editingVertices) {
      setGeeProbeMode(false);
      setVectorInspectorFeature(null);
    }
  }, [drawActive, editingVertices]);
  const handleToggleProbeMode = useCallback(() => {
    setGeeProbeMode((prev) => {
      const next = !prev;
      if (next) {
        if (drawActive) onDrawActiveChange(false);
        if (editingVertices) handleCancelEditVertices();
        setVectorInspectorFeature(null);
      }
      return next;
    });
  }, [drawActive, editingVertices, onDrawActiveChange, handleCancelEditVertices]);
  useEffect(() => {
    if (!geeProbeState?.artifactId) return;
    const stillVisible = unifiedWorkspace.orderedLayerIds.some((id) => {
      const layer = unifiedWorkspace.layersById[id];
      return (
        layer &&
        layer.provenance.artifactId === geeProbeState.artifactId &&
        isLayerEffectivelyVisible(unifiedWorkspace, layer)
      );
    });
    if (!stillVisible) {
      geeProbeReqSeqRef.current += 1;
      setGeeProbeState(null);
    }
  }, [unifiedWorkspace, geeProbeState?.artifactId]);

  const gisEffectiveVisible = useCallback(
    (layerId: string | null | undefined): boolean => {
      if (!layerId) return true;
      const layer = unifiedWorkspace.layersById[layerId];
      return layer ? isLayerEffectivelyVisible(unifiedWorkspace, layer) : true;
    },
    [unifiedWorkspace],
  );
  const gisLayerOpacity = useCallback(
    (layerId: string | null | undefined, fallback: number): number => {
      const layer = layerId ? unifiedWorkspace.layersById[layerId] : null;
      return layer ? layer.style.opacity : fallback;
    },
    [unifiedWorkspace.layersById],
  );

  const handleGeeMapProbeClick = useCallback(
    (coord: {
      lon: number;
      lat: number;
      point: { x: number; y: number };
      queriedFeatures?: Array<{
        layerId: string;
        geometryType?: string;
        properties: Record<string, unknown>;
      }>;
    }) => {
      const containsPoint = (bboxRaw: [number, number, number, number] | null | undefined) => {
        if (!bboxRaw || bboxRaw.length !== 4) return false;
        const [w, s, e, n] = bboxRaw;
        if (![w, s, e, n].every((v) => typeof v === "number" && Number.isFinite(v))) return false;
        return (
          coord.lon >= Math.min(w, e) &&
          coord.lon <= Math.max(w, e) &&
          coord.lat >= Math.min(s, n) &&
          coord.lat <= Math.max(s, n)
        );
      };

      let visibleProbeable: UnifiedMapLayer | null = null;
      for (const id of unifiedWorkspace.orderedLayerIds) {
        const layer = unifiedWorkspace.layersById[id];
        if (!layer || !isLayerEffectivelyVisible(unifiedWorkspace, layer)) continue;
        const op = layer.provenance.operation;
        if (
          layer.origin === "gee_cloud" &&
          Boolean(layer.provenance.artifactId) &&
          op !== "before" &&
          op !== "after" &&
          containsPoint(layer.bbox)
        ) {
          visibleProbeable = layer;
          break;
        }
      }

      if (!visibleProbeable || !visibleProbeable.provenance.artifactId) {
        geeProbeReqSeqRef.current += 1;
        const localMatches: Array<{
          id: string;
          title: string;
          min?: number;
          max?: number;
          unit?: string;
        }> = [];
        for (const id of unifiedWorkspace.orderedLayerIds) {
          const layer = unifiedWorkspace.layersById[id];
          if (!layer || !isLayerEffectivelyVisible(unifiedWorkspace, layer)) continue;
          if (
            layer.origin !== "aoi_boundary" &&
            layer.origin !== "xyz_basemap" &&
            layer.origin !== "search_footprint" &&
            (layer.renderKind === "cog_image" ||
              layer.renderKind === "xyz_tile" ||
              layer.renderKind === "hillshade_mdow") &&
            containsPoint(layer.bbox)
          ) {
            localMatches.push({
              id: layer.id,
              title: formatCleanSwipeLayerTitle(layer.title),
              min: Number.isFinite(layer.style.stretchVmin) ? layer.style.stretchVmin : undefined,
              max: Number.isFinite(layer.style.stretchVmax) ? layer.style.stretchVmax : undefined,
              unit: layer.style.legend?.unit || undefined,
            });
          }
        }
        setGeeProbeState({
          loading: false,
          lon: coord.lon,
          lat: coord.lat,
          result: null,
          localLayers: localMatches,
          queriedFeatures: coord.queriedFeatures ?? [],
          error:
            localMatches.length === 0 && (coord.queriedFeatures?.length ?? 0) === 0
              ? t("mapWorkbench.gee.probeNoVisibleLayer")
              : null,
        });
        return;
      }
      const reqSeq = ++geeProbeReqSeqRef.current;
      const targetArtifactId = visibleProbeable.provenance.artifactId;
      setGeeProbeState({
        loading: true,
        artifactId: targetArtifactId,
        lon: coord.lon,
        lat: coord.lat,
        result: null,
        error: null,
      });
      void geeProbePixel({
        artifactId: targetArtifactId,
        sessionId: resolveSessionIdFromWorkspaceId(mapWorkspaceId),
        lon: coord.lon,
        lat: coord.lat,
      })
        .then((res) => {
          if (geeProbeReqSeqRef.current !== reqSeq) return;
          setGeeProbeState({
            loading: false,
            artifactId: targetArtifactId,
            lon: res.lon,
            lat: res.lat,
            result: res,
            error: null,
          });
        })
        .catch((err: unknown) => {
          if (geeProbeReqSeqRef.current !== reqSeq) return;
          const msg = err instanceof Error ? err.message : "";
          setGeeProbeState({
            loading: false,
            artifactId: targetArtifactId,
            lon: coord.lon,
            lat: coord.lat,
            result: null,
            error: msg || t("mapWorkbench.gee.errorCallFailed"),
          });
        });
    },
    [unifiedWorkspace, mapWorkspaceId, t],
  );

  const [gisFocusRequest, setGisFocusRequest] = useState<{ bbox: Bbox; nonce: number } | null>(null);
  const handleGisFocusBounds = useCallback((bbox: Bbox) => {
    setGisFocusRequest(() => ({
      bbox,
      nonce: nextFocusSequence(),
    }));
  }, []);
  const flyToLocalPmTilesBounds = useCallback(
    (archive: LocalPmTilesInfo | null) => {
      if (!archive) return;
      const [w, s, e, n] = archive.bounds;
      if (![w, s, e, n].every((v) => typeof v === "number" && Number.isFinite(v)) || e <= w || n <= s) {
        return;
      }
      handleGisFocusBounds({ west: w, south: s, east: e, north: n, crs: "EPSG:4326" });
    },
    [handleGisFocusBounds],
  );
  const [cameraFitResetEpoch, setCameraFitResetEpoch] = useState(0);
  const prevSessionIdentityRef = useRef<string>(`${mapWorkspaceId}::${sessionResetKey ?? ""}`);
  useEffect(() => {
    const nextIdentity = `${mapWorkspaceId}::${sessionResetKey ?? ""}`;
    if (nextIdentity === prevSessionIdentityRef.current) return;
    prevSessionIdentityRef.current = nextIdentity;
    setUncontrolledLocalPmTiles(null);
    setLocalGeodataRasterOverlay(null);
    setActiveStackScenes(null);
    setMapContextMenu(null);
    setEditingVertices(false);
    setCameraFitResetEpoch((epoch) => epoch + 1);
  }, [mapWorkspaceId, sessionResetKey]);
  // Stamp incoming parent requests with the shared sequence counter on arrival
  // so a newer panel/store request always wins over an older parent nonce.
  const [stampedParentFocus, setStampedParentFocus] = useState<{ bbox: Bbox; nonce: number } | null>(null);
  const lastParentFocusRef = useRef<{ bbox: Bbox; nonce: number } | null>(null);
  useEffect(() => {
    if (!focusBoundsRequest) {
      lastParentFocusRef.current = null;
      setStampedParentFocus(null);
      return;
    }
    if (focusBoundsRequest === lastParentFocusRef.current) return;
    lastParentFocusRef.current = focusBoundsRequest;
    setStampedParentFocus({ bbox: focusBoundsRequest.bbox, nonce: nextFocusSequence() });
  }, [focusBoundsRequest]);
  // Newer Zoom-to-Layer request always wins: merge parent, panel and store
  // requests by the shared sequence counter (ties prefer the later source).
  const gisViewportCommand = useMemo(() => {
    const cmd = unifiedWorkspace.viewportCommand;
    if (!cmd) return null;
    const bboxObj = bboxTupleToLike(cmd.bbox);
    return bboxObj ? { bbox: bboxObj, nonce: cmd.nonce } : null;
  }, [unifiedWorkspace.viewportCommand]);
  const effectiveFocusBoundsRequest = resolveEffectiveFocusRequest(
    [stampedParentFocus, gisFocusRequest, gisViewportCommand].filter(
      (request): request is { bbox: Bbox; nonce: number } => request !== null,
    ),
  );

  const handleSetVectorFeatureAsAoi = useCallback(
    (feature: VectorFeatureInspectorPayload) => {
      const geom = feature.geometry;
      if (!geom || typeof geom !== "object") return;
      const coords: number[][] = [];
      const walk = (node: unknown) => {
        if (!Array.isArray(node)) return;
        if (node.length >= 2 && typeof node[0] === "number" && typeof node[1] === "number") {
          coords.push([node[0], node[1]]);
          return;
        }
        for (const child of node) walk(child);
      };
      walk((geom as { coordinates?: unknown }).coordinates);
      if (coords.length < 3) return;
      let west = Infinity;
      let south = Infinity;
      let east = -Infinity;
      let north = -Infinity;
      for (const [x, y] of coords) {
        if (x < west) west = x;
        if (x > east) east = x;
        if (y < south) south = y;
        if (y > north) north = y;
      }
      if (!Number.isFinite(west) || west >= east || south >= north) return;
      const bbox: Bbox = { west, south, east, north, crs: "EPSG:4326" };
      const label = (feature.layerTitle || "").trim() || t("panels.map.vectorInspectorGeomFeature");
      if (onVectorAoiImported) {
        onVectorAoiImported(geom, bbox, label);
      } else {
        const singleRing = extractEditableSingleRingAoi(geom as Json);
        if (singleRing) {
          onPolygonDraw(singleRing);
        } else {
          onRectDraw(bbox);
        }
      }
      setVectorInspectorFeature(null);
    },
    [onVectorAoiImported, onPolygonDraw, onRectDraw, t],
  );

  const rasterLegendEntries = useMemo<RasterColorbarLegendEntry[]>(() => {
    const entries: RasterColorbarLegendEntry[] = [];
    const isValidPalette = (palette: unknown): palette is string[] =>
      Array.isArray(palette) &&
      palette.length >= 2 &&
      palette.every((c) => typeof c === "string" && c.trim().length > 0);

    for (const id of unifiedWorkspace.orderedLayerIds) {
      const layer = unifiedWorkspace.layersById[id];
      if (!layer || !isLayerEffectivelyVisible(unifiedWorkspace, layer)) continue;
      const legend = layer.style.legend;
      if (
        legend &&
        isValidPalette(legend.palette) &&
        typeof legend.min === "number" &&
        Number.isFinite(legend.min) &&
        typeof legend.max === "number" &&
        Number.isFinite(legend.max)
      ) {
        entries.push({
          id: layer.id,
          title: formatCleanSwipeLayerTitle(layer.title),
          palette: legend.palette,
          min: legend.min,
          max: legend.max,
          unit: legend.unit || undefined,
          colormapId: layer.style.colormapId ?? undefined,
          zeroAnchored: legend.zeroAnchored ?? undefined,
        });
      }
    }
    return entries;
  }, [unifiedWorkspace]);
  const renderedGeodataOverlayBbox = useMemo(() => {
    const rawBbox = effectiveGeodataOverlay?.bbox ?? null;
    if (!isValidBbox(rawBbox)) return null;
    const displayBbox = aoiEnvelope ? shiftBboxToDisplayDomain(rawBbox, aoiEnvelope) : rawBbox;
    return isValidBbox(displayBbox) ? projectBboxForMapProvider(displayBbox, providerCrs) : null;
  }, [aoiEnvelope, effectiveGeodataOverlay?.bbox, providerCrs]);
  const isGeodataOverlayDuplicatedByPinned = useMemo(() => {
    if (!effectiveGeodataOverlay || effectiveGeodataOverlay.tileUrlTemplate) return false;
    if (!pinnedPreviews || pinnedPreviews.length === 0) return false;
    const overlayUrl = effectiveGeodataOverlay.previewDataUrl?.trim() || "";
    return pinnedPreviews.some(
      (entry) =>
        entry.sceneId === effectiveGeodataOverlay.id ||
        (overlayUrl.length > 0 && entry.url?.trim() === overlayUrl),
    );
  }, [effectiveGeodataOverlay, pinnedPreviews]);
  const isGeodataOverlayDuplicatedByGeeTileLayer = useMemo(() => {
    if (!effectiveGeodataOverlay || effectiveGeodataOverlay.tileUrlTemplate) return false;
    if (!effectiveGeodataOverlay.id.startsWith("gee-composite::")) return false;
    const overlayAssetId = effectiveGeodataOverlay.id.slice("gee-composite::".length).trim();
    const overlayUrl = effectiveGeodataOverlay.previewDataUrl?.trim() || "";
    return unifiedWorkspace.orderedLayerIds.some((id) => {
      const layer = unifiedWorkspace.layersById[id];
      if (!layer || layer.origin !== "gee_cloud") return false;
      const tileUrl = getUnifiedLayerTileUrl(layer);
      const previewUrl = getUnifiedLayerImageUrl(layer)?.trim() || "";
      return (
        Boolean(tileUrl) &&
        ((overlayAssetId.length > 0 && layer.provenance.datasetId === overlayAssetId) ||
          (overlayUrl.length > 0 && previewUrl === overlayUrl))
      );
    });
  }, [effectiveGeodataOverlay, unifiedWorkspace]);
  const isGeodataOverlayNonGeoSwotChart = useMemo(() => {
    if (!effectiveGeodataOverlay || effectiveGeodataOverlay.tileUrlTemplate) return false;
    const id = effectiveGeodataOverlay.id || "";
    if (/^SWOT_L2_HR_/i.test(id)) return true;
    const matched = scenes.find((s) => s.scene_id === id || s.product_key === id);
    return Boolean(matched && isSwotSceneRow(matched));
  }, [effectiveGeodataOverlay, scenes]);
  const hasGeodataOverlayAvailable = Boolean(
    effectiveGeodataOverlay &&
      !isGeodataOverlayNonGeoSwotChart &&
      !isGeodataOverlayDuplicatedByPinned &&
      !isGeodataOverlayDuplicatedByGeeTileLayer &&
      (effectiveGeodataOverlay.tileUrlTemplate ||
        (effectiveGeodataOverlay.previewDataUrl && isValidBbox(renderedGeodataOverlayBbox))),
  );

  const handleExportGisLayerVector = useCallback(
    async (
      layer: { title: string },
      format: SpatialVectorExportFormat,
      features: Record<string, unknown>[],
    ): Promise<ExportWorkbenchVectorResult> => {
      if (!isTauriDesktopHost()) {
        return { ok: false, error: t("panels.map.layerManagerExportDesktopOnly"), code: "GUI003" };
      }
      return exportWorkbenchVector({
        format,
        filename: deriveVectorExportFilenameStem(layer.title),
        features,
      });
    },
    [t],
  );

  const handleRevealExportedFile = useCallback((path: string) => {
    void revealLocalFile(path);
  }, []);

  const prevDerivedIdsRef = useRef<{
    workspaceId: MapWorkspaceId;
    ids: Set<string>;
    sigs: Map<string, string>;
  }>({
    workspaceId: mapWorkspaceId,
    ids: new Set(),
    sigs: new Map(),
  });

  const prevControlledVisibilityRef = useRef<{
    workspaceId: MapWorkspaceId;
    values: Map<string, boolean>;
  }>({
    workspaceId: mapWorkspaceId,
    values: new Map(),
  });

  useEffect(() => {
    const nextIds = new Set<string>();
    const nextSigs = new Map<string, string>();
    const sameWorkspace = prevDerivedIdsRef.current.workspaceId === mapWorkspaceId;
    const prevSigs = sameWorkspace ? prevDerivedIdsRef.current.sigs : new Map<string, string>();
    const sameControlledWs = prevControlledVisibilityRef.current.workspaceId === mapWorkspaceId;
    const prevControlled = sameControlledWs
      ? prevControlledVisibilityRef.current.values
      : new Map<string, boolean>();
    const nextControlled = new Map<string, boolean>();
    const currentLayersById =
      unifiedMapLayerStore.getWorkspaceSnapshot(mapWorkspaceId).layersById;
    const isControlledVisibilityId = (id: string): boolean =>
      id === "geodata:active" ||
      id === "local:pmtiles" ||
      id === "system:place-labels" ||
      id === "system:terrain" ||
      id.startsWith("agent:");
    const upsertDerived = (input: Parameters<typeof unifiedMapLayerStore.upsertLayer>[1]) => {
      const taggedInput: typeof input = {
        ...input,
        metadata: {
          ...(input.metadata ?? {}),
          derivedByWorkbenchMap: true,
          ephemeral: true,
        },
      };
      nextIds.add(taggedInput.id);
      const controlledVis =
        isControlledVisibilityId(taggedInput.id) &&
        typeof taggedInput.style?.visible === "boolean"
          ? taggedInput.style.visible
          : undefined;
      if (controlledVis !== undefined) {
        nextControlled.set(taggedInput.id, controlledVis);
      }
      let sig: string;
      try {
        sig = JSON.stringify(taggedInput);
      } catch {
        sig = `${taggedInput.id}:${taggedInput.title}:${Date.now()}`;
      }
      nextSigs.set(taggedInput.id, sig);
      const existingLayer = currentLayersById[taggedInput.id];
      if (!existingLayer || prevSigs.get(taggedInput.id) !== sig) {
        unifiedMapLayerStore.upsertLayer(mapWorkspaceId, taggedInput, {
          autoZoom: false,
          placeOnTop: false,
          preserveExistingStyle: true,
        });
      }
      if (
        controlledVis !== undefined &&
        existingLayer &&
        prevControlled.has(taggedInput.id) &&
        prevControlled.get(taggedInput.id) !== controlledVis
      ) {
        unifiedMapLayerStore.setLayerVisibility(mapWorkspaceId, taggedInput.id, controlledVis);
      }
    };

    if (isValidBbox(xyzTileCoverageBbox)) {
      const covTuple = bboxLikeToTuple(xyzTileCoverageBbox)!;
      const [w, s, e, n] = covTuple;
      upsertDerived({
        id: "xyz:tile-coverage-extent",
        origin: "search_footprint",
        renderKind: "geojson_vector",
        groupId: "vectors_top",
        zSlot: "eostage-anchor-vector-top",
        title: t("panels.map.legendXyzTileCoverageExtent"),
        bbox: covTuple,
        pinned: true,
        removable: false,
        reorderable: false,
        swipeEligible: false,
        style: {
          visible: true,
          opacity: 1,
          blendMode: "normal",
          strokeColor: MAP_GENERAL_FOOTPRINT_COLOR,
          strokeWidth: 2,
          fillOpacity: 0,
          legend: {
            entries: [{ label: t("panels.map.legendXyzTileCoverageExtent"), color: MAP_GENERAL_FOOTPRINT_COLOR }],
          },
        },
        payload: {
          renderKind: "geojson_vector",
          data: {
            type: "FeatureCollection",
            features: [
              {
                type: "Feature",
                properties: { id: "xyz-tile-coverage-extent", name: t("panels.map.legendXyzTileCoverageExtent") },
                geometry: {
                  type: "Polygon",
                  coordinates: [[[w, s], [e, s], [e, n], [w, n], [w, s]]],
                },
              },
            ],
          },
        },
      });
    }

    // Transient overlays lifted into the unified rendering pipeline (hidden from Layer Stack panel).
    for (const overlay of multiSourceOverlayLayers) {
      if (!overlay.visible || overlay.scenes.length === 0) continue;
      const msFeatures: Array<{ type: "Feature"; properties: Record<string, unknown>; geometry: unknown }> = [];
      for (const sc of overlay.scenes.slice(0, MAP_SCENE_DISPLAY_LIMIT)) {
        const geom =
          sc.footprint_geojson ??
          (isValidBbox(sc.footprint_bbox)
            ? {
                type: "Polygon",
                coordinates: [
                  [
                    [sc.footprint_bbox.west, sc.footprint_bbox.south],
                    [sc.footprint_bbox.east, sc.footprint_bbox.south],
                    [sc.footprint_bbox.east, sc.footprint_bbox.north],
                    [sc.footprint_bbox.west, sc.footprint_bbox.north],
                    [sc.footprint_bbox.west, sc.footprint_bbox.south],
                  ],
                ],
              }
            : null);
        if (geom) {
          msFeatures.push({
            type: "Feature",
            properties: { kind: "multisource-scene", batchId: overlay.batchId },
            geometry: geom,
          });
        }
      }
      if (msFeatures.length > 0) {
        upsertDerived({
          id: `multisource-overlay:${overlay.batchId}`,
          origin: "search_footprint",
          renderKind: "geojson_vector",
          title: overlay.sourceLabel,
          pinned: true,
          removable: false,
          reorderable: true,
          swipeEligible: false,
          style: {
            visible: true,
            opacity: 0.88,
            blendMode: "normal",
            strokeColor: overlay.color,
            fillColor: overlay.color,
            fillOpacity: 0,
            strokeWidth: 1.4,
          },
          metadata: {
            panelHidden: true,
            dashArray: [3, 2],
          },
          payload: {
            renderKind: "geojson_vector",
            data: { type: "FeatureCollection", features: msFeatures },
            featureCount: msFeatures.length,
          },
        });
      }
    }

    if (renderedCandidateBboxes.length > 0) {
      const candFeatures = renderedCandidateBboxes
        .filter((b) => isValidBbox(b))
        .map((b, idx) => ({
          type: "Feature" as const,
          properties: { kind: "admin-candidate", index: idx },
          geometry: {
            type: "Polygon",
            coordinates: [[[b.west, b.south], [b.east, b.south], [b.east, b.north], [b.west, b.north], [b.west, b.south]]],
          },
        }));
      if (candFeatures.length > 0) {
        upsertDerived({
          id: "transient:admin-candidates",
          origin: "search_footprint",
          renderKind: "geojson_vector",
          title: "admin-candidates",
          pinned: true,
          removable: false,
          reorderable: false,
          swipeEligible: false,
          style: {
            visible: true,
            opacity: 1,
            blendMode: "normal",
            strokeColor: MAP_GENERAL_FOOTPRINT_COLOR,
            fillColor: MAP_GENERAL_FOOTPRINT_COLOR,
            fillOpacity: 0.05,
            strokeWidth: 1.5,
          },
          metadata: { panelHidden: true, dashArray: [4, 4] },
          payload: {
            renderKind: "geojson_vector",
            data: { type: "FeatureCollection", features: candFeatures },
            featureCount: candFeatures.length,
          },
        });
      }
    }

    if (renderedDemEnvelopeBbox && isValidBbox(renderedDemEnvelopeBbox)) {
      const d = renderedDemEnvelopeBbox;
      upsertDerived({
        id: "transient:dem-envelope",
        origin: "search_footprint",
        renderKind: "geojson_vector",
        title: "dem-envelope",
        bbox: [d.west, d.south, d.east, d.north],
        pinned: true,
        removable: false,
        reorderable: false,
        swipeEligible: false,
        style: {
          visible: true,
          opacity: 1,
          blendMode: "normal",
          strokeColor: MAP_GENERAL_FOOTPRINT_COLOR,
          fillColor: MAP_GENERAL_FOOTPRINT_COLOR,
          fillOpacity: 0.03,
          strokeWidth: 1.5,
        },
        metadata: { panelHidden: true, dashArray: [5, 5] },
        payload: {
          renderKind: "geojson_vector",
          data: {
            type: "FeatureCollection",
            features: [
              {
                type: "Feature",
                properties: { kind: "dem-envelope" },
                geometry: {
                  type: "Polygon",
                  coordinates: [[[d.west, d.south], [d.east, d.south], [d.east, d.north], [d.west, d.north], [d.west, d.south]]],
                },
              },
            ],
          },
          featureCount: 1,
        },
      });
    }

    if (pinnedPreviews !== undefined) {
      for (const entry of pinnedPreviews) {
        const entryTuple = bboxLikeToTuple(entry.bbox);
        if (!entryTuple) continue;
        const tileUrl = entry.tileLayer?.urlTemplate?.trim() || "";
        upsertDerived({
          id: `preview:${entry.identity}`,
          origin: "search_footprint",
          renderKind: tileUrl ? "xyz_tile" : "cog_image",
          groupId: "rasters",
          zSlot: "eostage-anchor-raster-top",
          title: entry.productKey || entry.sceneId,
          subtitle: entry.sceneId,
          bbox: entryTuple,
          pinned: false,
          removable: true,
          reorderable: true,
          swipeEligible: true,
          style: {
            visible: true,
            opacity: DEFAULT_QUICKLOOK_OVERLAY_OPACITY,
            blendMode: "normal",
          },
          provenance: { sceneId: entry.sceneId },
          payload: tileUrl
            ? { renderKind: "xyz_tile", tileUrlTemplate: tileUrl, bounds: entryTuple, previewDataUrl: entry.url || undefined }
            : { renderKind: "cog_image", imageUrl: entry.url || undefined, bounds: entryTuple },
        });
      }
    }

    for (const agentLayer of extraFootprintLayers) {
      const agentTuple = bboxLikeToTuple(agentLayer.aoiBbox ?? null);
      const agentFeatures: Array<{ type: "Feature"; properties: Record<string, unknown>; geometry: unknown }> = [];
      if (agentLayer.aoiGeometry && typeof agentLayer.aoiGeometry === "object") {
        agentFeatures.push({
          type: "Feature",
          properties: { id: agentLayer.id, kind: "agent-aoi", name: agentLayer.sourceLabel || agentLayer.aoiLabel },
          geometry: agentLayer.aoiGeometry,
        });
      } else if (agentTuple) {
        agentFeatures.push({
          type: "Feature",
          properties: { id: agentLayer.id, kind: "agent-aoi", name: agentLayer.sourceLabel || agentLayer.aoiLabel },
          geometry: {
            type: "Polygon",
            coordinates: [
              [
                [agentTuple[0], agentTuple[1]],
                [agentTuple[2], agentTuple[1]],
                [agentTuple[2], agentTuple[3]],
                [agentTuple[0], agentTuple[3]],
                [agentTuple[0], agentTuple[1]],
              ],
            ],
          },
        });
      }
      for (const sc of agentLayer.scenes.slice(0, MAP_SCENE_DISPLAY_LIMIT)) {
        const geom =
          sc.footprint_geojson ??
          (isValidBbox(sc.footprint_bbox)
            ? {
                type: "Polygon",
                coordinates: [
                  [
                    [sc.footprint_bbox.west, sc.footprint_bbox.south],
                    [sc.footprint_bbox.east, sc.footprint_bbox.south],
                    [sc.footprint_bbox.east, sc.footprint_bbox.north],
                    [sc.footprint_bbox.west, sc.footprint_bbox.north],
                    [sc.footprint_bbox.west, sc.footprint_bbox.south],
                  ],
                ],
              }
            : null);
        if (geom) {
          agentFeatures.push({ type: "Feature", properties: { kind: "agent-scene" }, geometry: geom });
        }
      }
      const agentGeom =
        agentFeatures.length > 0 ? { type: "FeatureCollection", features: agentFeatures } : null;
      upsertDerived({
        id: `agent:${agentLayer.id}`,
        origin: "search_footprint",
        renderKind: "geojson_vector",
        groupId: "vectors_top",
        zSlot: "eostage-anchor-vector-top",
        title: agentLayer.sourceLabel || agentLayer.aoiLabel,
        subtitle: agentLayer.sessionTitle ?? undefined,
        bbox: agentTuple,
        pinned: true,
        removable: true,
        reorderable: true,
        swipeEligible: false,
        style: {
          visible: agentLayer.visible,
          opacity: 1,
          blendMode: "normal",
          strokeColor: MAP_OPTICAL_FOOTPRINT_COLOR,
          fillColor: MAP_OPTICAL_FOOTPRINT_COLOR,
          fillOpacity: 0,
          strokeWidth: 1.8,
        },
        metadata: {
          dashArray: [4, 3],
        },
        payload: {
          renderKind: "geojson_vector",
          data: agentGeom,
          featureCount: agentFeatures.length,
        },
      });
    }

    if (adminPreviewGeometry && typeof adminPreviewGeometry === "object") {
      const raw = adminPreviewGeometry as Record<string, unknown>;
      const adminFeatures =
        raw.type === "FeatureCollection" && Array.isArray(raw.features)
          ? (raw.features as Array<{ type: "Feature"; properties: Record<string, unknown>; geometry: unknown }>)
          : raw.type === "Feature" && raw.geometry && typeof raw.geometry === "object"
            ? [{ type: "Feature", properties: { kind: "admin-boundary-preview" }, geometry: raw.geometry }]
            : [{ type: "Feature", properties: { kind: "admin-boundary-preview" }, geometry: raw }];
      if (adminFeatures.length > 0) {
        upsertDerived({
          id: "transient:admin-boundary-preview",
          origin: "aoi_boundary",
          renderKind: "geojson_vector",
          groupId: "aoi",
          zSlot: "eostage-anchor-aoi-top",
          title: "admin-boundary-preview",
          pinned: true,
          removable: false,
          reorderable: false,
          swipeEligible: false,
          style: adminPreviewIsBboxFallback
            ? {
                visible: true,
                opacity: 1,
                blendMode: "normal",
                strokeColor: AOI_BBOX_FALLBACK_STYLE.strokeColor,
                fillColor: AOI_BBOX_FALLBACK_STYLE.fillColor,
                fillOpacity: AOI_BBOX_FALLBACK_STYLE.fillOpacity,
                strokeWidth: AOI_BBOX_FALLBACK_STYLE.lineWidth,
              }
            : {
                visible: true,
                opacity: 1,
                blendMode: "normal",
                strokeColor: AOI_BOUNDARY_SSOT.outlineColor,
                fillColor: AOI_BOUNDARY_SSOT.fillColor,
                fillOpacity: AOI_BOUNDARY_SSOT.fillOpacity,
                strokeWidth: AOI_BOUNDARY_SSOT.outlineWidth,
              },
          metadata: adminPreviewIsBboxFallback
            ? {
                panelHidden: true,
                dashArray: [...AOI_BBOX_FALLBACK_STYLE.dashArray],
              }
            : {
                panelHidden: true,
                casingColor: AOI_BOUNDARY_SSOT.casingColor,
                casingWidth: AOI_BOUNDARY_SSOT.casingWidth,
                casingOpacity: AOI_BOUNDARY_SSOT.casingOpacity,
              },
          payload: {
            renderKind: "geojson_vector",
            data: { type: "FeatureCollection", features: adminFeatures },
            featureCount: adminFeatures.length,
          },
        });
      }
    }

    if (subsetFootprintGeometries.length > 0) {
      const features = subsetFootprintGeometries
        .filter((geom): geom is Record<string, unknown> => Boolean(geom && typeof geom === "object"))
        .map((geometry, idx) => ({
          type: "Feature" as const,
          properties: { kind: "subset-footprint", index: idx },
          geometry,
        }));
      if (features.length > 0) {
        upsertDerived({
          id: "transient:subset-footprints",
          origin: "search_footprint",
          renderKind: "geojson_vector",
          title: "subset-footprints",
          pinned: true,
          removable: false,
          reorderable: false,
          swipeEligible: false,
          style: {
            visible: true,
            opacity: 1,
            blendMode: "normal",
            strokeColor: MAP_OPTICAL_FOOTPRINT_COLOR,
            fillColor: MAP_OPTICAL_FOOTPRINT_COLOR,
            fillOpacity: 0.06,
            strokeWidth: 1.5,
          },
          metadata: { panelHidden: true, dashArray: [4, 3] },
          payload: {
            renderKind: "geojson_vector",
            data: { type: "FeatureCollection", features },
            featureCount: features.length,
          },
        });
      }
    }

    if (subsetPreviewGeometry && typeof subsetPreviewGeometry === "object") {
      upsertDerived({
        id: "transient:subset-preview-footprint",
        origin: "search_footprint",
        renderKind: "geojson_vector",
        title: "subset-preview-footprint",
        pinned: true,
        removable: false,
        reorderable: false,
        swipeEligible: false,
        style: {
          visible: true,
          opacity: 1,
          blendMode: "normal",
          strokeColor: MAP_GENERAL_FOOTPRINT_COLOR,
          fillColor: MAP_GENERAL_FOOTPRINT_COLOR,
          fillOpacity: 0.1,
          strokeWidth: 2.5,
        },
        metadata: { panelHidden: true },
        payload: {
          renderKind: "geojson_vector",
          data: {
            type: "FeatureCollection",
            features: [{ type: "Feature", properties: { kind: "subset-preview" }, geometry: subsetPreviewGeometry }],
          },
          featureCount: 1,
        },
      });
    }

    if (subsetEffectiveGeometries.length > 0) {
      const features = subsetEffectiveGeometries
        .filter((geom): geom is Record<string, unknown> => Boolean(geom && typeof geom === "object"))
        .map((geometry, idx) => ({
          type: "Feature" as const,
          properties: { kind: "subset-effective", index: idx },
          geometry,
        }));
      if (features.length > 0) {
        upsertDerived({
          id: "transient:subset-effective-geometries",
          origin: "search_footprint",
          renderKind: "geojson_vector",
          title: "subset-effective-geometries",
          pinned: true,
          removable: false,
          reorderable: false,
          swipeEligible: false,
          style: {
            visible: true,
            opacity: 1,
            blendMode: "normal",
            strokeColor: MAP_ASC_COLOR,
            fillColor: MAP_ASC_COLOR,
            fillOpacity: 0.18,
            strokeWidth: 2.5,
          },
          metadata: { panelHidden: true },
          payload: {
            renderKind: "geojson_vector",
            data: { type: "FeatureCollection", features },
            featureCount: features.length,
          },
        });
      }
    }

    if (subsetPreviewImageUrl && isValidBbox(subsetPreviewImageBbox)) {
      const imgTuple = bboxLikeToTuple(subsetPreviewImageBbox);
      if (imgTuple) {
        upsertDerived({
          id: "transient:subset-preview-image",
          origin: "search_footprint",
          renderKind: "cog_image",
          groupId: "rasters",
          zSlot: "eostage-anchor-raster-top",
          title: "subset-preview-image",
          bbox: imgTuple,
          pinned: true,
          removable: false,
          reorderable: false,
          swipeEligible: false,
          style: { visible: true, opacity: 0.92, blendMode: "normal" },
          metadata: { panelHidden: true },
          payload: { renderKind: "cog_image", imageUrl: subsetPreviewImageUrl, bounds: imgTuple },
        });
      }
    }

    if (hasGeodataOverlayAvailable && effectiveGeodataOverlay) {
      const geoTuple = bboxLikeToTuple(effectiveGeodataOverlay.bbox ?? null);
      const tileUrl = effectiveGeodataOverlay.tileUrlTemplate?.trim() || "";
      if (tileUrl || geoTuple) {
        upsertDerived({
          id: "geodata:active",
          origin: "open_science",
          renderKind: tileUrl ? "xyz_tile" : "cog_image",
          title: effectiveGeodataOverlay.label || t("panels.map.layerManagerDefaultGeodataTitle"),
          subtitle: tileUrl
            ? t("panels.map.layerManagerGeodataMosaic")
            : t("panels.map.rasterOverlayFallback"),
          bbox: geoTuple,
          pinned: false,
          removable: true,
          reorderable: true,
          swipeEligible: true,
          style: {
            visible: geodataOverlayVisible,
            opacity: 0.88,
            blendMode: "normal",
          },
          payload: tileUrl
            ? {
                renderKind: "xyz_tile",
                tileUrlTemplate: tileUrl,
                ...(geoTuple ? { bounds: geoTuple } : {}),
                ...(effectiveGeodataOverlay.previewDataUrl
                  ? { previewDataUrl: effectiveGeodataOverlay.previewDataUrl }
                  : {}),
              }
            : {
                renderKind: "cog_image",
                imageUrl: effectiveGeodataOverlay.previewDataUrl ?? undefined,
                bounds: geoTuple!,
              },
        });
      }
    }

    if (activeLocalPmTiles) {
      const [w, s, e, n] = activeLocalPmTiles.bounds;
      if ([w, s, e, n].every(Number.isFinite) && w < e && s < n) {
        const archiveId = activeLocalPmTiles.archive_id || activeLocalPmTiles.path;
        const protocolUrl = `eostage-pmtiles://tile?archiveId=${encodeURIComponent(archiveId)}&z={z}&x={x}&y={y}`;
        upsertDerived({
          id: "local:pmtiles",
          origin: "local_file",
          renderKind: "pmtiles_vector",
          title: activeLocalPmTiles.name,
          subtitle: activeLocalPmTiles.path,
          bbox: [w, s, e, n],
          pinned: false,
          removable: true,
          reorderable: true,
          swipeEligible: false,
          style: {
            visible: localPmTilesVisible,
            opacity: 1,
            blendMode: "normal",
          },
          provenance: {
            filePath: activeLocalPmTiles.path,
            fileFormat: "pmtiles",
          },
          payload: {
            renderKind: "pmtiles_vector",
            pmtilesUrl: protocolUrl,
            bounds: [w, s, e, n],
            minZoom: activeLocalPmTiles.min_zoom,
            maxZoom: activeLocalPmTiles.max_zoom,
          },
        });
      }
    }

    upsertDerived({
      id: "system:basemap",
      origin: "xyz_basemap",
      renderKind: "xyz_tile",
      title: t("panels.map.basemap"),
      subtitle: MAP_LAYERS[effectiveLayerKey]?.label ?? undefined,
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      style: { visible: true, opacity: 1, blendMode: "normal" },
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "" },
    });

    const labelsOn = MAP_ANNOTATION_PROVIDERS.some((annotation) => {
      const prefKey = ANNOTATION_PREFERENCE_KEY_BY_ROLE[annotation.z_index_role];
      return Boolean(prefKey && effectiveAnnotations[prefKey]);
    });
    upsertDerived({
      id: "system:place-labels",
      origin: "xyz_basemap",
      renderKind: "xyz_tile",
      title: t("panels.map.annotation"),
      subtitle: labelsOn
        ? translateNow("panels.map.annotationShown")
        : translateNow("panels.map.annotationHidden"),
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      style: {
        visible: labelsOn && hasTiandituToken && effectiveLayerKey !== "googleHybrid",
        opacity: 1,
        blendMode: "normal",
      },
      payload: { renderKind: "xyz_tile", tileUrlTemplate: "", isPlaceLabels: true },
    });

    upsertDerived({
      id: "system:terrain",
      origin: "xyz_basemap",
      renderKind: "terrain_dem",
      title: t("panels.map.terrain3d"),
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      style: { visible: terrainEnabled, opacity: 1, blendMode: "normal" },
      payload: { renderKind: "terrain_dem", demUrlTemplate: "" },
    });

    // Remove derived layers that are no longer present in the same workspace.
    if (prevDerivedIdsRef.current.workspaceId === mapWorkspaceId) {
      for (const oldId of prevDerivedIdsRef.current.ids) {
        if (nextIds.has(oldId)) continue;
        const current = unifiedMapLayerStore.getWorkspaceSnapshot(mapWorkspaceId).layersById[oldId];
        if (!current) continue;
        if (!current.removable) {
          unifiedMapLayerStore.updateLayerMeta(mapWorkspaceId, oldId, { removable: true });
        }
        unifiedMapLayerStore.removeLayer(mapWorkspaceId, oldId);
      }
    }
    prevDerivedIdsRef.current = { workspaceId: mapWorkspaceId, ids: nextIds, sigs: nextSigs };
    prevControlledVisibilityRef.current = { workspaceId: mapWorkspaceId, values: nextControlled };
  }, [
    mapWorkspaceId,
    renderedCandidateBboxes,
    renderedDemEnvelopeBbox,
    xyzTileCoverageBbox,
    pinnedPreviews,
    extraFootprintLayers,
    multiSourceOverlayLayers,
    adminPreviewGeometry,
    adminPreviewIsBboxFallback,
    subsetFootprintGeometries,
    subsetPreviewGeometry,
    subsetEffectiveGeometries,
    subsetPreviewImageUrl,
    subsetPreviewImageBbox,
    hasGeodataOverlayAvailable,
    effectiveGeodataOverlay,
    geodataOverlayVisible,
    activeLocalPmTiles,
    localPmTilesVisible,
    effectiveLayerKey,
    effectiveAnnotations,
    hasTiandituToken,
    terrainEnabled,
    t,
  ]);

  // Sweep derived layers in the prior workspace on switch/unmount without touching the new workspace.
  useEffect(() => {
    const ownedWs = mapWorkspaceId;
    return () => {
      const ref = prevDerivedIdsRef.current;
      if (ref.workspaceId !== ownedWs) return;
      const wsSnap = unifiedMapLayerStore.getWorkspaceSnapshot(ownedWs);
      for (const oldId of ref.ids) {
        const cur = wsSnap.layersById[oldId];
        if (!cur || cur.metadata?.derivedByWorkbenchMap !== true) continue;
        if (!cur.removable) {
          unifiedMapLayerStore.updateLayerMeta(ownedWs, oldId, { removable: true });
        }
        unifiedMapLayerStore.removeLayer(ownedWs, oldId);
      }
      if (prevDerivedIdsRef.current.workspaceId === ownedWs) {
        prevDerivedIdsRef.current = { workspaceId: ownedWs, ids: new Set(), sigs: new Map() };
      }
    };
  }, [mapWorkspaceId]);

  // Panel-driven toggles feed local chip/globe state (store -> chip, keyed on visibility value only).
  const gisTerrainLayer = unifiedWorkspace.layersById["system:terrain"];
  const gisTerrainVisible = gisTerrainLayer?.style.visible;
  const gisTerrainEffectiveVisible = gisTerrainLayer
    ? isLayerEffectivelyVisible(unifiedWorkspace, gisTerrainLayer)
    : true;
  useEffect(() => {
    if (gisTerrainVisible === undefined) return;
    setTerrainEnabled((current) => (current === gisTerrainVisible ? current : gisTerrainVisible));
  }, [gisTerrainVisible]);

  const gisPlaceLabelsLayer = unifiedWorkspace.layersById["system:place-labels"];
  const gisPlaceLabelsEffectiveVisible = gisPlaceLabelsLayer
    ? isLayerEffectivelyVisible(unifiedWorkspace, gisPlaceLabelsLayer)
    : true;

  const gisGeodataVisible = unifiedWorkspace.layersById["geodata:active"]?.style.visible;
  useEffect(() => {
    if (gisGeodataVisible === undefined) return;
    setGeodataOverlayVisible((current) => (current === gisGeodataVisible ? current : gisGeodataVisible));
  }, [gisGeodataVisible]);

  const gisLocalPmTilesVisible = unifiedWorkspace.layersById["local:pmtiles"]?.style.visible;
  useEffect(() => {
    if (gisLocalPmTilesVisible === undefined) return;
    setLocalPmTilesVisible((current) => (current === gisLocalPmTilesVisible ? current : gisLocalPmTilesVisible));
  }, [gisLocalPmTilesVisible]);

  const geodataOverlayToggleChip = hasGeodataOverlayAvailable ? (
    <button
      type="button"
      data-testid="btn-toggle-geodata-raster-overlay"
      aria-pressed={geodataOverlayVisible}
      onClick={(e) => {
        e.stopPropagation();
        const next = !geodataOverlayVisible;
        setGeodataOverlayVisible(next);
        unifiedMapLayerStore.setLayerVisibility(mapWorkspaceId, "geodata:active", next);
      }}
      title={
        t(geodataOverlayVisible ? "panels.map.hideRasterOverlayTitle" : "panels.map.showRasterOverlayTitle", {
          label: effectiveGeodataOverlay?.label || t("panels.map.rasterLayerDefault"),
        })
      }
      className={cn(
        "pointer-events-auto h-7 px-2.5 rounded-full text-xs font-medium inline-flex items-center gap-1.5 shadow-overlay transition-colors cursor-pointer shrink-0",
        geodataOverlayVisible
          ? "bg-sp-accent-fill text-sp-accent-ink"
          : "bg-sp-surface/90 text-sp-text-secondary hover:text-sp-text",
      )}
    >
      {geodataOverlayVisible ? <Eye className="h-3.5 w-3.5" /> : <EyeOff className="h-3.5 w-3.5" />}
      <span>{t(geodataOverlayVisible ? "panels.map.rasterLayerOn" : "panels.map.rasterLayerOff")}</span>
    </button>
  ) : null;
  const [sceneTooltip, setSceneTooltip] = useState<SceneTooltipState | null>(null);
  const [mapHoveredSceneId, setMapHoveredSceneId] = useState<string | null>(null);
  const setLocalHoveredSceneId = useCallback(
    (next: string | null) => {
      if (hoverStore) {
        hoverStore.setHoveredSceneId(next);
      } else {
        setMapHoveredSceneId(next);
      }
    },
    [hoverStore],
  );
  const effectiveHoveredSceneId = hoverStore ? null : (mapHoveredSceneId ?? hoveredSceneId ?? null);
  const [aoiTooltip, setAoiTooltip] = useState<AoiTooltipState | null>(null);
  const sceneTooltipFrameRef = useRef<number | null>(null);
  const pendingSceneTooltipRef = useRef<SceneTooltipState | null>(null);
  const aoiTooltipFrameRef = useRef<number | null>(null);
  const pendingAoiTooltipRef = useRef<AoiTooltipState | null>(null);
  const scheduleSceneTooltip = useCallback((next: SceneTooltipState) => {
    pendingSceneTooltipRef.current = next;
    if (sceneTooltipFrameRef.current !== null) return;
    const flush = () => {
      sceneTooltipFrameRef.current = null;
      const pending = pendingSceneTooltipRef.current;
      pendingSceneTooltipRef.current = null;
      if (pending) setSceneTooltip(pending);
    };
    sceneTooltipFrameRef.current = typeof window.requestAnimationFrame === "function"
      ? window.requestAnimationFrame(flush)
      : window.setTimeout(flush, 0);
  }, []);
  const scheduleAoiTooltip = useCallback((next: AoiTooltipState) => {
    pendingAoiTooltipRef.current = next;
    if (aoiTooltipFrameRef.current !== null) return;
    const flush = () => {
      aoiTooltipFrameRef.current = null;
      const pending = pendingAoiTooltipRef.current;
      pendingAoiTooltipRef.current = null;
      if (pending) setAoiTooltip(pending);
    };
    aoiTooltipFrameRef.current = typeof window.requestAnimationFrame === "function"
      ? window.requestAnimationFrame(flush)
      : window.setTimeout(flush, 0);
  }, []);
  const hideSceneTooltip = useCallback(() => {
    pendingSceneTooltipRef.current = null;
    if (sceneTooltipFrameRef.current !== null) {
      if (typeof window.cancelAnimationFrame === "function") window.cancelAnimationFrame(sceneTooltipFrameRef.current);
      else window.clearTimeout(sceneTooltipFrameRef.current);
      sceneTooltipFrameRef.current = null;
    }
    setSceneTooltip(null);
  }, []);
  const hideAoiTooltip = useCallback(() => {
    pendingAoiTooltipRef.current = null;
    if (aoiTooltipFrameRef.current !== null) {
      if (typeof window.cancelAnimationFrame === "function") window.cancelAnimationFrame(aoiTooltipFrameRef.current);
      else window.clearTimeout(aoiTooltipFrameRef.current);
      aoiTooltipFrameRef.current = null;
    }
    setAoiTooltip(null);
  }, []);
  useEffect(() => () => {
    if (sceneTooltipFrameRef.current !== null) {
      if (typeof window.cancelAnimationFrame === "function") window.cancelAnimationFrame(sceneTooltipFrameRef.current);
      else window.clearTimeout(sceneTooltipFrameRef.current);
    }
    if (aoiTooltipFrameRef.current !== null) {
      if (typeof window.cancelAnimationFrame === "function") window.cancelAnimationFrame(aoiTooltipFrameRef.current);
      else window.clearTimeout(aoiTooltipFrameRef.current);
    }
  }, []);
  const onSceneSelectRef = useRef(onSceneSelect);
  useEffect(() => {
    onSceneSelectRef.current = onSceneSelect;
  }, [onSceneSelect]);

  const renderedSceneIdentitySet = useMemo(
    () => new Set(scenes.map((s) => sceneIdentity(s))),
    [scenes]
  );
  const visibleStackScenesFor = useCallback(
    (sceneId: string): SceneRow[] => {
      if (!stackScenesFor) return [];
      const stack = stackScenesFor(sceneId);
      if (!stack || stack.length < 2) return [];
      const visible = stack.filter((s) => renderedSceneIdentitySet.has(sceneIdentity(s)));
      return visible.length >= 2 ? visible : [];
    },
    [renderedSceneIdentitySet, stackScenesFor]
  );

  const [activeStackScenes, setActiveStackScenes] = useState<SceneRow[] | null>(null);
  useEffect(() => {
    if (scenes.length === 0) {
      setActiveStackScenes(null);
      setLocalHoveredSceneId(null);
      hideSceneTooltip();
      return;
    }
    setActiveStackScenes((prev) => {
      if (!prev) return prev;
      const filtered = prev.filter((s) => renderedSceneIdentitySet.has(sceneIdentity(s)));
      return filtered.length >= 2 ? filtered : null;
    });
  }, [hideSceneTooltip, renderedSceneIdentitySet, scenes, setLocalHoveredSceneId]);
  const stackPopoverRef = useRef<HTMLDivElement | null>(null);
  const layersOpenRef = useRef(layersOpen);
  layersOpenRef.current = layersOpen;
  const legendOpenRef = useRef(legendOpen);
  legendOpenRef.current = legendOpen;
  const toggleLayers = useCallback(() => {
    const next = !layersOpenRef.current;
    setLayersOpen(next);
    if (next) {
      setActiveStackScenes(null);
      setLocalHoveredSceneId(null);
      setLegendOpen(false);
    }
  }, [setLocalHoveredSceneId]);
  const toggleLegend = useCallback(() => {
    const next = !legendOpenRef.current;
    setLegendOpen(next);
    if (next) {
      setActiveStackScenes(null);
      setLocalHoveredSceneId(null);
      setLayersOpen(false);
    }
  }, [setLocalHoveredSceneId]);

  useEffect(() => {
    if (!layersOpen) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented) {
        setLayersOpen(false);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [layersOpen]);

  useEffect(() => {
    if (!activeStackScenes) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setLocalHoveredSceneId(null);
        setActiveStackScenes(null);
      }
    };
    const handlePointerDown = (e: PointerEvent) => {
      const target = e.target as (Node & { closest?: (selector: string) => Element | null }) | null;
      if (target && stackPopoverRef.current?.contains(target)) {
        return;
      }
      if (typeof target?.closest === "function" && target.closest(".scene-footprint")) {
        return;
      }
      setLocalHoveredSceneId(null);
      setActiveStackScenes(null);
    };
    window.addEventListener("keydown", handleKeyDown);
    document.addEventListener("pointerdown", handlePointerDown, true);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
      document.removeEventListener("pointerdown", handlePointerDown, true);
    };
  }, [activeStackScenes, setLocalHoveredSceneId]);

  const handleSceneSelect = useCallback(
    (sceneId: string) => {
      const stack = visibleStackScenesFor(sceneId);
      if (stack.length >= 2) {
        setLayersOpen(false);
        setLegendOpen(false);
        setActiveStackScenes(stack);
        return;
      }
      setActiveStackScenes(null);
      onSceneSelectRef.current?.(sceneId);
    },
    [visibleStackScenesFor]
  );
  const handleSceneDoubleClick = useCallback(
    (sceneId: string) => {
      setActiveStackScenes(null);
      setLocalHoveredSceneId(null);
      hideSceneTooltip();
      onSceneSelectRef.current?.(sceneId);
    },
    [hideSceneTooltip, setLocalHoveredSceneId],
  );
  const layerBackdropRef = useRef<HTMLDivElement | null>(null);
  const layerPanelRef = useRef<HTMLDivElement | null>(null);
  const activeHoveredSceneKey = effectiveHoveredSceneId ?? hoveredSceneId;
  const hasContinentalSwot = useMemo(
    () => admittedSceneEntries.some((entry) => isContinentalPassSwotFootprint(entry.scene)),
    [admittedSceneEntries],
  );
  const swotSelectedSceneId = hasContinentalSwot ? selectedSceneId : null;
  const swotHoveredSceneId = hasContinentalSwot ? activeHoveredSceneKey : null;
  const visibleScenes = useMemo(() => {
    const nonContinental = admittedSceneEntries.filter(
      (entry) => !isContinentalPassSwotFootprint(entry.scene),
    );
    const baseScenes = nonContinental.slice(0, MAP_SCENE_DISPLAY_LIMIT);
    const keepIds = new Set<string>();
    if (selectedSceneId) keepIds.add(selectedSceneId);
    if (activeHoveredSceneKey) keepIds.add(activeHoveredSceneKey);
    if (keepIds.size === 0) return baseScenes;
    const extras = admittedSceneEntries.filter((entry) => {
      const id = sceneIdentity(entry.scene);
      return keepIds.has(id) && !baseScenes.some((b) => sceneIdentity(b.scene) === id);
    });
    if (extras.length === 0) return baseScenes;
    return [
      ...baseScenes.slice(0, Math.max(0, MAP_SCENE_DISPLAY_LIMIT - extras.length)),
      ...extras,
    ];
  }, [activeHoveredSceneKey, admittedSceneEntries, selectedSceneId]);
  // O(1) lookup table for map hover tooltips without 3x array filtering on hover/select.
  const visibleSceneByIdMap = useMemo(() => {
    const lookup = new Map<string, (typeof visibleScenes)[number]>();
    for (const entry of visibleScenes) {
      lookup.set(sceneIdentity(entry.scene), entry);
    }
    return lookup;
  }, [visibleScenes]);
  const aoiPolygons = useMemo(() => geometryPolygons(renderedAoi), [renderedAoi]);
  const aoiOverlayBbox = aoiGeometry && !renderedAoi
    ? null
    : isValidBbox(aoiBbox)
      ? projectBboxForMapProvider(aoiBbox, providerCrs)
      : aoiBbox;
  const smokeAoiBbox = smokeMode && aoiPolygons.length === 0 && !isValidBbox(aoiBbox)
    ? projectBboxForMapProvider(UI_SMOKE_AOI_BBOX, providerCrs)
    : null;
  const aoiOverlayRendered = aoiPolygons.length > 0 || isValidBbox(aoiOverlayBbox) || smokeAoiBbox !== null;
  const aoiKmlPolygons = useMemo(() => geometryToKmlPolygons(aoiGeometry), [aoiGeometry]);
  const aoiVertexCount = useMemo(() => countGeometryVertices(aoiGeometry), [aoiGeometry]);
  const aoiAreaKm2 = useMemo(() => geometryAreaKm2(aoiGeometry), [aoiGeometry]);
  const footprintCount = visibleScenes.length;
  const hasOrbitDirection = visibleScenes.some(({ scene }) => Boolean(scene.orbit_direction?.trim()));
  const summaryBbox = mapSummaryBbox(displayFitBbox, aoiBbox);
  const bboxLabel = `W${fmt(summaryBbox.west)} S${fmt(summaryBbox.south)} E${fmt(summaryBbox.east)} N${fmt(summaryBbox.north)}`;
  const antimeridianLabel = aoiEnvelope?.crossesAntimeridian
    ? t("panels.map.crossesAntimeridian", { windows: aoiEnvelope.requestWindows.length })
    : null;
  const copyLabel =
    antimeridianLabel
    ?? (aoiKmlPolygons.length > 0 && aoiVertexCount > 0
      ? aoiKmlPolygons.length > 1
        ? t("panels.map.aoiCopyLabelMulti", { polygons: aoiKmlPolygons.length, vertices: aoiVertexCount, bbox: bboxLabel })
        : t("panels.map.aoiCopyLabel", { vertices: aoiVertexCount, bbox: bboxLabel })
      : bboxLabel);
  const kmlCopyText = useMemo(() => {
    const polygons = aoiKmlPolygons.length > 0 ? aoiKmlPolygons : [bboxPolygonKml(summaryBbox)];
    return kmlDocument(aoiKmlPolygons.length > 0 ? "EOStage AOI" : "EOStage AOI bbox", summaryBbox, polygons);
  }, [aoiKmlPolygons, summaryBbox]);

  const hasAuthoritativeAoi = isValidBbox(aoiBbox);
  const displaySummaryLabel = strictWorkspaceAoi && !hasAuthoritativeAoi
    ? t("panels.map.globalViewUnrestricted")
    : copyLabel;
  const isKmlCopyDisabled = strictWorkspaceAoi && !hasAuthoritativeAoi;
  const effectiveKmlCopyText = isKmlCopyDisabled ? "" : kmlCopyText;
  const hasResolvedAdminPreview = Boolean(
    adminPreviewGeometry && typeof adminPreviewGeometry === "object" && !adminPreviewIsBboxFallback
  );
  const hasBboxFallbackPreview = Boolean(
    adminPreviewGeometry && typeof adminPreviewGeometry === "object" && adminPreviewIsBboxFallback
  );
  const declutterLegendItems = useMemo(() => {
    if (!declutter) return [];
    const items: { key: string; dot: ReactNode; label: string; section: "primary" | "multisource" }[] = [];

    if (aoiOverlayRendered || hasResolvedAdminPreview) {
      items.push({
        key: "aoi",
        section: "primary",
        dot: <span className="w-2.5 h-2.5 rounded-full bg-white ring-[1.5px] ring-[#0f172a] shrink-0" />,
        label: t("panels.map.legendAoiBoundary"),
      });
    } else if (hasBboxFallbackPreview) {
      items.push({
        key: "aoi-fallback",
        section: "primary",
        dot: <span className="w-2.5 h-2.5 rounded-full border border-dashed border-slate-500 shrink-0" />,
        label: t("panels.map.legendBoundaryBboxFallback"),
      });
    }

    if (renderedDemEnvelopeBbox) {
      items.push({
        key: "dem",
        section: "primary",
        dot: (
          <span className="w-2 h-2 rounded-full bg-amber-500 ring-1 ring-amber-700/60 shrink-0" />
        ),
        label: t("panels.map.legendDemExtent"),
      });
    }

    if (renderedXyzTileCoverageBbox && gisEffectiveVisible("xyz:tile-coverage-extent")) {
      items.push({
        key: "xyz-tile-coverage",
        section: "primary",
        dot: (
          <span
            className="w-2 h-2 rounded-full shrink-0"
            style={{ background: MAP_GENERAL_FOOTPRINT_COLOR }}
          />
        ),
        label: t("panels.map.legendXyzTileCoverageExtent"),
      });
    }

    if (footprintCount > 0) {
      let hasAsc = false;
      let hasDesc = false;
      let hasUnknown = false;
      let hasOpt = false;

      for (const { scene } of visibleScenes) {
        if (isOpticalScene(scene)) {
          hasOpt = true;
        } else {
          const dir = (scene.orbit_direction ?? "").toUpperCase();
          if (dir === "ASCENDING" || dir === "A") {
            hasAsc = true;
          } else if (dir === "DESCENDING" || dir === "D") {
            hasDesc = true;
          } else {
            hasUnknown = true;
          }
        }
      }

      if (hasAsc) {
        items.push({
          key: "asc",
          section: "primary",
          dot: (
            <span
              data-testid="legend-orbit-asc-swatch"
              className="w-3.5 h-0 border-t-[2px] border-solid shrink-0"
              style={{ borderColor: MAP_ASC_COLOR }}
            />
          ),
          label: orbitLabels?.ascending ?? t("panels.map.ascending"),
        });
      }
      if (hasDesc) {
        items.push({
          key: "desc",
          section: "primary",
          dot: (
            <span
              data-testid="legend-orbit-desc-swatch"
              className="w-3.5 h-0 border-t-[2px] border-solid shrink-0"
              style={{ borderColor: MAP_DESC_COLOR }}
            />
          ),
          label: orbitLabels?.descending ?? t("panels.map.descending"),
        });
      }
      if (hasUnknown) {
        items.push({
          key: "unknown",
          section: "primary",
          dot: (
            <span
              data-testid="legend-orbit-unknown-swatch"
              className="w-3.5 h-0 border-t-[2px] border-solid shrink-0"
              style={{ borderColor: MAP_GENERAL_FOOTPRINT_COLOR }}
            />
          ),
          label: hasOrbitDirection
            ? (orbitLabels?.unknown ?? t("panels.map.unknown"))
            : t("panels.map.otherData"),
        });
      }
      if (hasOpt) {
        items.push({
          key: "optical",
          section: "primary",
          dot: (
            <span
              data-testid="legend-optical-swatch"
              className="w-3.5 h-0 border-t-[2px] border-solid shrink-0"
              style={{ borderColor: "#8b5cf6" }}
            />
          ),
          label: t("panels.map.optical"),
        });
      }
    }

    if (footprintCount > 0 && multiSourceActiveLegend && multiSourceActiveLegend.visible && multiSourceActiveLegend.sceneCount > 0) {
      items.push({
        key: `ms-active-${multiSourceActiveLegend.batchId}`,
        section: "multisource",
        dot: (
          <span
            data-testid="legend-ms-active-swatch"
            className="w-3.5 h-0 border-t-[2px] border-solid border-sp-text shrink-0"
          />
        ),
        label: `${multiSourceActiveLegend.sourceLabel} (${multiSourceActiveLegend.sceneCount})`,
      });
    }
    for (const overlay of multiSourceOverlayLayers) {
      if (!overlay.visible || overlay.scenes.length === 0) continue;
      items.push({
        key: `ms-overlay-${overlay.batchId}`,
        section: "multisource",
        dot: (
          <span
            data-testid={`legend-ms-overlay-swatch-${overlay.batchId}`}
            className="w-3.5 h-0 border-t-[2px] border-dashed shrink-0"
            style={{ borderColor: overlay.color }}
          />
        ),
        label: `${overlay.sourceLabel} (${overlay.scenes.length})`,
      });
    }

    return items;
  }, [
    declutter,
    aoiOverlayRendered,
    renderedDemEnvelopeBbox,
    renderedXyzTileCoverageBbox,
    gisEffectiveVisible,
    footprintCount,
    visibleScenes,
    hasOrbitDirection,
    orbitLabels,
    multiSourceActiveLegend,
    multiSourceOverlayLayers,
    t,
  ]);

  const hasActiveStack = Boolean(activeStackScenes);
  useEffect(() => {
    if (declutterLegendItems.length === 0) return;
    const measureDock = () => {
      const leftEl = legendTriggerLeftRef.current;
      const gridEl = legendGridContentRef.current;
      const narrowShortVerticalDockActive = Boolean(
        declutter &&
          verticalTopRightControls &&
          containerHeight > 0 &&
          containerHeight < 340 &&
          containerWidth > 0 &&
          containerWidth < 420 &&
          (layersOpen || hasActiveStack),
      );
      const maxDockW = narrowShortVerticalDockActive
        ? 116
        : containerWidth > 0
          ? Math.min(448, Math.max(88, containerWidth - 68))
          : 320;
      const leftW = leftEl && leftEl.scrollWidth > 0
        ? Math.ceil(leftEl.scrollWidth)
        : 44 + declutterLegendItems.length * 12;
      const closedW = Math.min(maxDockW, Math.max(88, leftW + 38));
      const measuredGridW = gridEl
        ? Math.max(gridEl.scrollWidth, Math.ceil(gridEl.getBoundingClientRect().width))
        : 0;
      const measuredGridH = gridEl
        ? Math.max(gridEl.scrollHeight, Math.ceil(gridEl.getBoundingClientRect().height))
        : 0;
      const gridW = measuredGridW > 0 ? Math.ceil(measuredGridW) + 4 : 176;
      const gridH = measuredGridH > 0 ? Math.ceil(measuredGridH) : 52;
      const openW = Math.min(maxDockW, Math.max(closedW + 12, gridW));
      const openH = 28 + gridH + 2;
      setDockMetrics((prev) =>
        prev.closedW === closedW && prev.openW === openW && prev.openH === openH
          ? prev
          : { closedW, openW, openH }
      );
    };
    measureDock();
    let rafId: number | null = null;
    if (typeof window !== "undefined" && typeof window.requestAnimationFrame === "function") {
      rafId = window.requestAnimationFrame(measureDock);
    }
    return () => {
      if (rafId !== null && typeof window !== "undefined" && typeof window.cancelAnimationFrame === "function") {
        window.cancelAnimationFrame(rafId);
      }
    };
  }, [
    declutterLegendItems,
    legendOpen,
    containerWidth,
    containerHeight,
    declutter,
    verticalTopRightControls,
    layersOpen,
    hasActiveStack,
  ]);

  useEffect(() => {
    if (!declutter || hideDefaultLegend || declutterLegendItems.length === 0) {
      setLegendOpen(false);
    }
  }, [declutter, hideDefaultLegend, declutterLegendItems.length]);

  const [bboxCopied, setBboxCopied] = useState(false);
  const copyFitBbox = useCallback(() => {
    const done = () => {
      setBboxCopied(true);
      window.setTimeout(() => setBboxCopied(false), 1200);
    };
    if (isKmlCopyDisabled) return;
    const writer = navigator.clipboard?.writeText?.(effectiveKmlCopyText);
    if (writer) {
      void writer.then(done).catch(done);
    } else {
      done();
    }
  }, [kmlCopyText]);
  const previewAuthorityState = previewRenderAuthority === undefined
    ? aoiDisplayAuthority ? "mismatch" : "legacy"
    : aoiDisplayAuthority &&
      previewRenderAuthority.region_id === aoiDisplayAuthority.region_id &&
      previewRenderAuthority.revision === aoiDisplayAuthority.revision
      ? "native"
      : "mismatch";
  const nativePreviewRenderAuthority = previewAuthorityState === "native" && previewRenderAuthority !== undefined
    ? previewRenderAuthority
    : null;
  const strictPreviewAuthorityMismatch = previewAuthorityState === "mismatch"
    && Boolean(aoiDisplayAuthority?.envelope.crossesAntimeridian);
  const displayPreviewGeometry = nativePreviewRenderAuthority
    ? nativePreviewRenderAuthority.render_geometry
    : strictPreviewAuthorityMismatch
      ? null
      : previewRenderGeometry
        ?? (aoiEnvelope && previewGeometry
          ? isFullWorldDisplayEnvelope(aoiEnvelope)
            ? previewGeometry
            : shiftPolygonalGeojsonToDisplayDomain(previewGeometry, aoiEnvelope)
          : previewGeometry);
  const displayPreviewBbox = nativePreviewRenderAuthority
    ? nativePreviewRenderAuthority.render_bbox
    : strictPreviewAuthorityMismatch
      ? null
      : aoiEnvelope
        ? (
            displayPreviewGeometry
              ? sceneFootprintRenderModel(previewGeometry, displayPreviewGeometry)?.bbox
                ?? (previewRenderGeometry ? previewRenderBbox ?? previewBbox : null)
              : shiftBboxToDisplayDomain(previewRenderBbox ?? previewBbox, aoiEnvelope)
          )
        : previewRenderBbox ?? previewBbox;
  const renderedPreviewGeometry = displayPreviewGeometry
    ? projectGeometryForMapProvider(displayPreviewGeometry, providerCrs)
    : null;
  const renderedPreviewBbox = isValidBbox(displayPreviewBbox)
    ? projectBboxForMapProvider(displayPreviewBbox, providerCrs)
    : displayPreviewBbox;
  const previewTileLayerVisible = Boolean(
    previewTileLayer
    && preview
    && ["loading", "available", "failed"].includes(preview.status)
    && preview.product_key === previewTileLayer.productKey
    && activePreviewProductKey === previewTileLayer.productKey,
  );
  const [previewTileRuntime, setPreviewTileRuntime] = useState<{
    identity: string;
    status: "loading" | "ready" | "failed";
    loadedCount: number;
    errorCount: number;
  } | null>(null);
  useEffect(() => {
    setPreviewTileRuntime(
      previewTileLayerVisible && previewTileLayer
        ? { identity: previewTileLayer.identity, status: "loading", loadedCount: 0, errorCount: 0 }
        : null,
    );
  }, [previewTileLayer?.identity, previewTileLayerVisible]);

  const inspectAndAttachLocalPmTiles = useCallback(
    async (
      filePath: string,
      options?: { suppressErrorState?: boolean },
    ): Promise<string | null> => {
      const trimmed = filePath.trim();
      if (!trimmed) return null;
      let bridge: DesktopShellBridge | null = null;
      try {
        bridge = getDesktopShellBridge();
      } catch {
        bridge = null;
      }
      const inspectFn = bridge?.application?.inspectLocalPmTiles;
      if (typeof inspectFn !== "function") return null;
      const myGen = (pmTilesInspectGenRef.current += 1);
      const suppressErrorState = Boolean(options?.suppressErrorState);
      if (!suppressErrorState) {
        setVectorImportBusy(true);
      }
      try {
        const info = await inspectFn(trimmed);
        if (pmTilesInspectGenRef.current !== myGen) return null;
        if (info && info.archive_id) {
          if (!suppressErrorState) {
            setVectorDropError(null);
          }
          updateActiveLocalPmTiles(info, false);
          flyToLocalPmTilesBounds(info);
          return null;
        }
        return null;
      } catch (err) {
        if (pmTilesInspectGenRef.current !== myGen) return null;
        const msg = err instanceof Error ? err.message : String(err);
        const formatted = t("panels.map.localPmTilesLoadFailed", { error: msg });
        if (!suppressErrorState) {
          setVectorDropError(formatted);
        }
        return formatted;
      } finally {
        if (!suppressErrorState && pmTilesInspectGenRef.current === myGen) {
          setVectorImportBusy(false);
        }
      }
    },
    [flyToLocalPmTilesBounds, t, updateActiveLocalPmTiles],
  );
  inspectAndAttachLocalPmTilesRef.current = inspectAndAttachLocalPmTiles;

  const handlePickLocalPmTiles = useCallback(async () => {
    let bridge: DesktopShellBridge | null = null;
    try {
      bridge = getDesktopShellBridge();
    } catch {
      bridge = null;
    }
    const pickFile = bridge?.dialog?.pickOpenFile;
    if (typeof pickFile !== "function") return;
    try {
      const picked = await pickFile(t("panels.map.loadLocalPmTiles"), [
        t("panels.map.pmtilesFilterLabel"),
      ]);
      if (picked && picked.ok && picked.path && picked.path.trim()) {
        setLayersOpen(false);
        await inspectAndAttachLocalPmTiles(picked.path.trim());
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setVectorDropError(t("panels.map.localPmTilesLoadFailed", { error: msg }));
    }
  }, [inspectAndAttachLocalPmTiles, t]);

  useEffect(() => {
    const nextId = activeLocalPmTiles?.archive_id ?? null;
    if (nextId && nextId !== lastControlledPmTilesIdRef.current) {
      lastControlledPmTilesIdRef.current = nextId;
      setLocalPmTilesVisible(true);
      flyToLocalPmTilesBounds(activeLocalPmTiles);
    } else if (!nextId) {
      lastControlledPmTilesIdRef.current = null;
    }
  }, [activeLocalPmTiles, flyToLocalPmTilesBounds]);
  useEffect(() => {
    if (
      preview?.status !== "loading"
      || !previewTileLayerVisible
      || !previewTileLayer
    ) return;
    setPreviewTileRuntime((current) => (
      current?.identity === previewTileLayer.identity && current.status === "loading"
        ? current
        : { identity: previewTileLayer.identity, status: "loading", loadedCount: 0, errorCount: 0 }
    ));
  }, [preview?.status, previewTileLayer?.identity, previewTileLayerVisible]);
  const previewTileStatus = previewTileLayerVisible && previewTileLayer
    ? previewTileRuntime?.identity === previewTileLayer.identity
      ? previewTileRuntime.status
      : "loading"
    : null;
  useEffect(() => {
    if (
      !onPreviewTileStatusChange
      || !previewTileLayerVisible
      || !previewTileLayer
      || previewTileRuntime?.identity !== previewTileLayer.identity
    ) return;
    onPreviewTileStatusChange({
      productKey: previewTileLayer.productKey,
      identity: previewTileLayer.identity,
      status: previewTileRuntime.status,
      loadedCount: previewTileRuntime.loadedCount,
      errorCount: previewTileRuntime.errorCount,
    });
  }, [
    onPreviewTileStatusChange,
    previewTileLayer?.identity,
    previewTileLayer?.productKey,
    previewTileLayerVisible,
    previewTileRuntime?.identity,
    previewTileRuntime?.status,
    previewTileRuntime?.loadedCount,
    previewTileRuntime?.errorCount,
  ]);
  const previewMapVisible = Boolean(
    !previewTileLayerVisible
    && !unsupportedAoiProjection
    && !strictPreviewAuthorityMismatch
    && (previewAuthorityState !== "native" || renderedPreviewGeometry !== null)
    && (previewAuthorityState !== "native" ||
      renderedPreviewBbox !== null && renderedPreviewBbox.east - renderedPreviewBbox.west <= 180)
    &&
    preview?.status === "available"
    && preview.url
    && preview.product_key
    && preview.product_key === activePreviewProductKey
    && (!preview.descriptor?.render_profile_id || preview.descriptor.render_profile_id === ASF_SENTINEL1_GRD_GEOGRAPHIC_PREVIEW_PROFILE)
    && isValidBbox(renderedPreviewBbox),
  );
  const prevCatalogPreviewRef = useRef<{ workspaceId: MapWorkspaceId; sig: string; id: string | null }>({
    workspaceId: mapWorkspaceId,
    sig: "",
    id: null,
  });
  useEffect(() => {
    const id = previewTileLayerVisible && previewTileLayer?.identity
      ? `transient:catalog-preview:${previewTileLayer.identity}`
      : "transient:catalog-preview";
    let nextInput: Parameters<typeof unifiedMapLayerStore.upsertLayer>[1] | null = null;
    if (pinnedPreviews === undefined) {
      if (previewTileLayerVisible && previewTileLayer?.urlTemplate?.trim() && isValidBbox(renderedPreviewBbox)) {
        const pTuple = bboxLikeToTuple(renderedPreviewBbox);
        if (pTuple) {
          nextInput = {
            id,
            origin: "search_footprint",
            renderKind: "xyz_tile",
            groupId: "rasters",
            zSlot: "eostage-anchor-raster-top",
            title: "catalog-preview",
            bbox: pTuple,
            pinned: true,
            removable: false,
            reorderable: false,
            swipeEligible: false,
            style: {
              visible: true,
              opacity: DEFAULT_QUICKLOOK_OVERLAY_OPACITY,
              blendMode: "normal",
            },
            metadata: { panelHidden: true, derivedByWorkbenchMap: true, ephemeral: true },
            payload: {
              renderKind: "xyz_tile",
              tileUrlTemplate: previewTileLayer.urlTemplate.trim(),
              bounds: pTuple,
              maxZoom: ("maxZoom" in previewTileLayer && typeof previewTileLayer.maxZoom === "number" ? previewTileLayer.maxZoom : 22),
            },
          };
        }
      } else if (previewMapVisible && preview?.url && isSafeQuicklookOverlayBbox(renderedPreviewBbox)) {
        const pTuple = bboxLikeToTuple(renderedPreviewBbox);
        if (pTuple) {
          nextInput = {
            id,
            origin: "search_footprint",
            renderKind: "cog_image",
            groupId: "rasters",
            zSlot: "eostage-anchor-raster-top",
            title: "catalog-preview",
            bbox: pTuple,
            pinned: true,
            removable: false,
            reorderable: false,
            swipeEligible: false,
            style: {
              visible: true,
              opacity: DEFAULT_QUICKLOOK_OVERLAY_OPACITY,
              blendMode: "normal",
            },
            metadata: { panelHidden: true, derivedByWorkbenchMap: true, ephemeral: true },
            payload: {
              renderKind: "cog_image",
              imageUrl: preview.url,
              bounds: pTuple,
            },
          };
        }
      }
    }
    const prevWs = prevCatalogPreviewRef.current.workspaceId;
    const prevId = prevCatalogPreviewRef.current.id;
    if (prevId && (prevWs !== mapWorkspaceId || prevId !== (nextInput?.id ?? null))) {
      const cur = unifiedMapLayerStore.getWorkspaceSnapshot(prevWs).layersById[prevId];
      if (cur && cur.metadata?.derivedByWorkbenchMap === true) {
        if (!cur.removable) unifiedMapLayerStore.updateLayerMeta(prevWs, prevId, { removable: true });
        unifiedMapLayerStore.removeLayer(prevWs, prevId);
      }
    }
    const sig = nextInput ? `${mapWorkspaceId}:${JSON.stringify(nextInput)}` : "";
    if (!nextInput) {
      prevCatalogPreviewRef.current = { workspaceId: mapWorkspaceId, sig: "", id: null };
      return;
    }
    const exists = Boolean(unifiedMapLayerStore.getWorkspaceSnapshot(mapWorkspaceId).layersById[id]);
    if (exists && prevWs === mapWorkspaceId && prevCatalogPreviewRef.current.sig === sig && prevId === id) return;
    prevCatalogPreviewRef.current = { workspaceId: mapWorkspaceId, sig, id };
    unifiedMapLayerStore.upsertLayer(mapWorkspaceId, nextInput, {
      autoZoom: false,
      placeOnTop: false,
      preserveExistingStyle: true,
    });
  }, [mapWorkspaceId, pinnedPreviews, previewTileLayerVisible, previewTileLayer, previewMapVisible, preview?.url, renderedPreviewBbox]);
  useEffect(() => {
    const ownedWs = mapWorkspaceId;
    return () => {
      const ref = prevCatalogPreviewRef.current;
      if (ref.workspaceId !== ownedWs || !ref.id) return;
      const cur = unifiedMapLayerStore.getWorkspaceSnapshot(ownedWs).layersById[ref.id];
      if (cur && cur.metadata?.derivedByWorkbenchMap === true) {
        if (!cur.removable) unifiedMapLayerStore.updateLayerMeta(ownedWs, ref.id, { removable: true });
        unifiedMapLayerStore.removeLayer(ownedWs, ref.id);
      }
    };
  }, [mapWorkspaceId]);
  const displaySceneBbox = unsupportedAoiProjection
    ? null
    : aoiEnvelope
    ? shiftBboxToDisplayDomain(sceneBbox, aoiEnvelope)
    : sceneBbox;
  const renderedSceneBbox = isValidBbox(displaySceneBbox)
    ? projectBboxForMapProvider(displaySceneBbox, providerCrs)
    : displaySceneBbox;

  const [baseTileRuntime, setBaseTileRuntime] = useState<BaseTileRuntime>(() =>
    initialBaseTileRuntime(),
  );
  const isCartoLayer = effectiveLayerKey === "cartoDark" || effectiveLayerKey === "cartoLight";
  // CARTO requires an API key since August 2026 and returns HTTP 200 "API KEY REQUIRED"
  // watermark tiles for keyless requests; route keyless Carto layers directly to Esri Gray Canvas.
  const [cartoFallbackActive, setCartoFallbackActive] = useState(isCartoLayer);

  useEffect(() => {
    setCartoFallbackActive(isCartoLayer);
    setBaseTileRuntime(initialBaseTileRuntime());
  }, [effectiveLayerKey, isCartoLayer]);
  const effectiveBaseTileUrl = isCartoLayer && cartoFallbackActive
    ? effectiveLayerKey === "cartoDark"
      ? "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Dark_Gray_Base/MapServer/tile/{z}/{y}/{x}"
      : "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Light_Gray_Base/MapServer/tile/{z}/{y}/{x}"
    : tileUrlWithUserToken(layer.url, effectiveToken);
  const effectiveBaseSubdomains = isCartoLayer && cartoFallbackActive ? [] : layer.subdomains;
  const effectiveBaseAttribution =
    isCartoLayer && cartoFallbackActive ? "&copy; Esri" : layer.attribution;
  const effectiveBaseAttributionFull =
    isCartoLayer && cartoFallbackActive
      ? "Esri, HERE, Garmin, © OpenStreetMap contributors"
      : layer.attributionFull || effectiveBaseAttribution;

  const attributionLayerCredits = useMemo(() => {
    const credits: string[] = [];
    const clean = (text: string) =>
      text
        .replaceAll("&copy;", "©")
        .replaceAll("&amp;", "&")
        .replaceAll("天地图", t("panels.mapAttribution.tianditu"))
        .replaceAll("高德地图", t("panels.mapAttribution.amap"))
        .trim();

    if (effectiveBaseAttribution) {
      const cleaned = clean(effectiveBaseAttribution);
      if (cleaned && !credits.includes(cleaned)) credits.push(cleaned);
    }
    for (const annotation of MAP_ANNOTATION_PROVIDERS) {
      const prefKey = ANNOTATION_PREFERENCE_KEY_BY_ROLE[annotation.z_index_role];
      const enabled = Boolean(prefKey && effectiveAnnotations[prefKey]);
      if (enabled && hasTiandituToken && annotation.attribution) {
        const cleaned = clean(annotation.attribution);
        if (cleaned && !credits.includes(cleaned)) credits.push(cleaned);
      }
    }
    if (globeMode && terrainEnabled && !credits.includes(TERRAIN_ATTRIBUTION)) {
      credits.push(TERRAIN_ATTRIBUTION);
    }
    if (
      previewTileLayerVisible &&
      previewTileLayer &&
      previewTileStatus !== "failed" &&
      isValidBbox(renderedPreviewBbox) &&
      previewTileLayer.attribution
    ) {
      const cleaned = clean(previewTileLayer.attribution);
      if (cleaned && !credits.includes(cleaned)) credits.push(cleaned);
    }
    return credits;
  }, [
    effectiveBaseAttribution,
    globeMode,
    terrainEnabled,
    effectiveLayerKey,
    effectiveAnnotations,
    hasTiandituToken,
    previewTileLayerVisible,
    previewTileLayer,
    previewTileStatus,
    renderedPreviewBbox,
    locale,
    t,
  ]);

  const attributionCreditsText = useMemo(() => {
    const fullBase = effectiveBaseAttributionFull
      .replaceAll("&copy;", "©")
      .replaceAll("&amp;", "&")
      .replaceAll("天地图", t("panels.mapAttribution.tianditu"))
      .replaceAll("高德地图", t("panels.mapAttribution.amap"))
      .trim();
    const extraCredits = attributionLayerCredits.slice(1);
    const parts = ["MapLibre", ...(fullBase ? [fullBase] : []), ...extraCredits];
    return parts.join(" · ");
  }, [effectiveBaseAttributionFull, attributionLayerCredits, t]);

  const attributionLinks = useMemo(() => uniqueAttributionLinks([
    effectiveBaseAttributionFull,
    ...attributionLayerCredits,
  ]), [effectiveBaseAttributionFull, attributionLayerCredits]);

  useEffect(() => {
    if (baseTileRuntime.status === "loading") {
      setMapStatus("external_tiles_loading");
    }
  }, [baseTileRuntime.status, effectiveLayerKey]);

  useEffect(() => {
    const onSecurityPolicyViolation = (event: SecurityPolicyViolationEvent) => {
      if (baseTileRuntime.loadedCount > 0) {
        return;
      }
      if (event.effectiveDirective === "img-src" || event.violatedDirective === "img-src") {
        const blockedUri = event.blockedURI || "";
        let matchesBaseLayer = false;
        try {
          const tileTemplate = layer?.url?.replace("{s}", "a") || "";
          const tileHost = tileTemplate ? new URL(tileTemplate).hostname : "";
          const blockedHost = blockedUri ? new URL(blockedUri).hostname : "";
          matchesBaseLayer = Boolean(tileHost && blockedHost && tileHost === blockedHost);
        } catch {
          matchesBaseLayer = false;
        }
        if (matchesBaseLayer) {
          setMapStatus("csp_or_network_blocked");
        }
      }
    };
    window.addEventListener("securitypolicyviolation", onSecurityPolicyViolation);
    return () => window.removeEventListener("securitypolicyviolation", onSecurityPolicyViolation);
  }, [effectiveLayerKey, baseTileRuntime.loadedCount, layer?.url]);

  useEffect(() => {
    if (isCartoLayer && !cartoFallbackActive) {
      return;
    }
    if (baseTileRuntime.status !== "loading" || baseTileRuntime.errorCount > 0) {
      return;
    }
    const timer = window.setTimeout(() => {
      setBaseTileRuntime((rt) =>
        rt.status === "loading" && rt.errorCount === 0
          ? { ...rt, status: "ready" }
          : rt,
      );
    }, 2800);
    return () => window.clearTimeout(timer);
  }, [effectiveLayerKey, isCartoLayer, cartoFallbackActive, baseTileRuntime.status, baseTileRuntime.errorCount]);

  useEffect(() => {
    if (!isCartoLayer || cartoFallbackActive || baseTileRuntime.loadedCount > 0) {
      return;
    }
    const timer = window.setTimeout(() => {
      setCartoFallbackActive(true);
      setBaseTileRuntime(initialBaseTileRuntime());
    }, 2500);
    return () => window.clearTimeout(timer);
  }, [effectiveLayerKey, isCartoLayer, cartoFallbackActive, baseTileRuntime.loadedCount]);

  useEffect(() => {
    if (baseTileRuntime.status === "ready" || baseTileRuntime.loadedCount > 0) {
      setMapStatus("external_tiles_ready");
    } else if (baseTileRuntime.status === "failed") {
      setMapStatus("external_tiles_failed");
    }
  }, [baseTileRuntime.status, baseTileRuntime.loadedCount]);

  const hasDeclutterTopRightDock =
    declutter &&
    ((!hideDefaultLegend && declutterLegendItems.length > 0) ||
      Boolean(topControls) ||
      Boolean(geodataOverlayToggleChip));

  const suppressHorizontalDockForPopoverRef = useRef(false);

  useEffect(() => {
    // The former top-right dock now lives above the coordinate HUD; keep the
    // layer popover anchored below the top-left toolbar instead of measuring it.
    setHorizontalDockBottomPx(0);
  }, [hasDeclutterTopRightDock, verticalTopRightControls, legendOpen, containerWidth, topOverlayOffsetClass]);

  useEffect(() => {
    if (!declutter) {
      setGeeBottomDockOffsetPx(44);
      return;
    }
    const dockEl = topRightDockRef.current;
    if (!dockEl) {
      setGeeBottomDockOffsetPx(44);
      return;
    }
    const updateOffset = () => {
      const h = Math.ceil(dockEl.getBoundingClientRect().height || dockEl.offsetHeight || 0);
      setGeeBottomDockOffsetPx(h > 0 ? 44 + h + 8 : 44);
    };
    updateOffset();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(updateOffset);
    ro.observe(dockEl);
    return () => ro.disconnect();
  }, [declutter, topControls, geodataOverlayToggleChip, mapStatus, globeMode, globeBasemapFallback, hideDefaultLegend, declutterLegendItems.length]);

  const isShortHeight = containerHeight > 0 && containerHeight < 340;
  const isNarrowMap = containerWidth > 0 && containerWidth < 420;
  const compactVerticalDockForShortNarrow = Boolean(
    declutter &&
      hasDeclutterTopRightDock &&
      verticalTopRightControls &&
      isShortHeight &&
      isNarrowMap &&
      (layersOpen || hasActiveStack),
  );
  const shiftedTopOverlay = /\btop-(?:1[0-9]|2[0-9]|3[0-9]|\[)/.test(topOverlayOffsetClass);
  const declutterPopoverTopClass = !hasDeclutterTopRightDock
    ? "top-2"
    : verticalTopRightControls
      ? isShortHeight
        ? "top-2"
        : shiftedTopOverlay
          ? "top-[12.25rem]"
          : "top-[9.5rem]"
      : shiftedTopOverlay
        ? "top-24"
        : "top-14";
  const declutterPopoverMaxHClass = !hasDeclutterTopRightDock
    ? "max-h-[calc(100%-10rem)]"
    : verticalTopRightControls
      ? isShortHeight
        ? "max-h-[calc(100%-10rem)]"
        : shiftedTopOverlay
          ? "max-h-[calc(100%-15.75rem)]"
          : "max-h-[calc(100%-13rem)]"
      : shiftedTopOverlay
        ? "max-h-[calc(100%-9.5rem)]"
        : "max-h-[calc(100%-10rem)]";
  const declutterStackWidthClass =
    hasDeclutterTopRightDock && verticalTopRightControls && isShortHeight
      ? isNarrowMap
        ? "w-[min(360px,calc(100%-12rem))]"
        : "w-[min(360px,calc(100%-14rem))]"
      : "w-[min(360px,calc(100%-4.25rem))]";
  const declutterLayersWidthClass =
    hasDeclutterTopRightDock && verticalTopRightControls && isShortHeight
      ? isNarrowMap
        ? "w-[min(348px,calc(100%-12rem))]"
        : "w-[min(348px,calc(100%-14rem))]"
      : "w-[min(348px,calc(100%-4.25rem))]";
  const baselineHorizontalTopPx = shiftedTopOverlay ? 96 : 56;
  const rawWrappedDockTopPx =
    declutter &&
    hasDeclutterTopRightDock &&
    !verticalTopRightControls &&
    horizontalDockBottomPx + 8 > baselineHorizontalTopPx
      ? horizontalDockBottomPx + 8
      : null;
  const suppressHorizontalDockForPopover = Boolean(
    rawWrappedDockTopPx !== null &&
      containerHeight > 0 &&
      rawWrappedDockTopPx > containerHeight - 64 &&
      (layersOpen || Boolean(activeStackScenes)),
  );
  suppressHorizontalDockForPopoverRef.current = suppressHorizontalDockForPopover;
  const wrappedDockTopPx = suppressHorizontalDockForPopover ? null : rawWrappedDockTopPx;
  const unifiedSwipeState = useMemo(() => {
    const hasControlledPair = Boolean(
      swipeLeftLayer && swipeRightLayer && swipeLeftLayer.id !== swipeRightLayer.id,
    );
    if (hasControlledPair && swipeLeftLayer && swipeRightLayer) {
      return {
        isControlled: true,
        active: true,
        leftSpec: swipeLeftLayer,
        rightSpec: swipeRightLayer,
        positionPct: typeof swipePosition === "number" ? swipePosition : 50,
        swipedIds: new Set<string>([swipeLeftLayer.id, swipeRightLayer.id]),
      };
    }

    const fallbackSwipeBbox: Bbox | [number, number, number, number] = bbox ?? [-180, -85, 180, 85];
    const resolveSlot = (layerId: string | null | undefined): MapSwipeLayerSpec | null => {
      if (!layerId) return null;
      const layer = unifiedWorkspace.layersById[layerId];
      if (!layer || !layer.swipeEligible || !isLayerEffectivelyVisible(unifiedWorkspace, layer)) {
        return null;
      }
      const tileUrl = getUnifiedLayerTileUrl(layer) ?? undefined;
      const imgUrl = getUnifiedLayerImageUrl(layer) ?? undefined;
      const layerBbox = bboxTupleToLike(layer.bbox);
      if (!tileUrl && !(imgUrl && layerBbox)) return null;
      return {
        id: layer.id,
        title: layer.title,
        origin: layer.origin,
        tileUrlTemplate: tileUrl,
        previewDataUrl: imgUrl,
        bbox: layerBbox ?? fallbackSwipeBbox,
        opacity: layer.style.opacity,
      };
    };

    const resolvedLeft = unifiedWorkspace.swipe.active
      ? resolveSlot(unifiedWorkspace.swipe.leftLayerId)
      : null;
    const resolvedRight = unifiedWorkspace.swipe.active
      ? resolveSlot(unifiedWorkspace.swipe.rightLayerId)
      : null;
    const active = Boolean(
      resolvedLeft && resolvedRight && resolvedLeft.id !== resolvedRight.id,
    );
    const swipedIds = new Set<string>();
    if (active && resolvedLeft && resolvedRight) {
      swipedIds.add(resolvedLeft.id);
      swipedIds.add(resolvedRight.id);
    }
    const positionPct = Math.min(98, Math.max(2, Math.round(unifiedWorkspace.swipe.splitRatio * 100)));

    return {
      isControlled: false,
      active,
      leftSpec: active ? resolvedLeft : null,
      rightSpec: active ? resolvedRight : null,
      positionPct,
      swipedIds,
    };
  }, [unifiedWorkspace, swipeLeftLayer, swipeRightLayer, swipePosition, bbox]);

  const handleUnifiedSwipePositionChange = useCallback(
    (nextPct: number) => {
      if (unifiedSwipeState.isControlled && onSwipePositionChange) {
        onSwipePositionChange(nextPct);
        return;
      }
      const clamped = Math.min(98, Math.max(2, nextPct));
      unifiedMapLayerStore.setSwipeState(mapWorkspaceId, { splitRatio: clamped / 100 });
    },
    [unifiedSwipeState.isControlled, onSwipePositionChange, mapWorkspaceId],
  );

  const handleUnifiedClearSwipe = useCallback(() => {
    if (onClearSwipe && (unifiedSwipeState.isControlled || Boolean(swipeLeftLayer || swipeRightLayer))) {
      onClearSwipe();
      return;
    }
    unifiedMapLayerStore.clearSwipe(mapWorkspaceId);
  }, [unifiedSwipeState.isControlled, onClearSwipe, swipeLeftLayer, swipeRightLayer, mapWorkspaceId]);

  const globeLayers = useMemo(() => {
    const swipedLayerIds = unifiedSwipeState.swipedIds;
    const effectiveSwipeLeft = unifiedSwipeState.leftSpec;
    const effectiveSwipeRight = unifiedSwipeState.rightSpec;
    const activeSwipeEnabled = unifiedSwipeState.active;

    // Store-ordered overlays derived from `unifiedWorkspace` (no legacy registry/gee duplication).
    const images: GlobeRasterOverlay[] = [];
    const externalVectors: GlobeExternalVectorLayer[] = [];
    const storeOverlayIds = new Set<string>();
    for (let i = unifiedWorkspace.orderedLayerIds.length - 1; i >= 0; i -= 1) {
      const layer = unifiedWorkspace.layersById[unifiedWorkspace.orderedLayerIds[i]];
      if (!layer || !isLayerEffectivelyVisible(unifiedWorkspace, layer)) continue;
      if (layer.id.startsWith("preview:") && layer.bbox) {
        const previewBbox = bboxTupleToLike(layer.bbox);
        const tileUrl = getUnifiedLayerTileUrl(layer) ?? undefined;
        const imgUrl = getUnifiedLayerImageUrl(layer) ?? undefined;
        if (!previewBbox || (!tileUrl && !isSafeQuicklookOverlayBbox(previewBbox))) continue;
        storeOverlayIds.add(layer.id);
        if (swipedLayerIds.has(layer.id)) continue;
        const matchingPinned = pinnedPreviews?.find((entry) => `preview:${entry.identity}` === layer.id);
        images.push({
          id: layer.id,
          bbox: previewBbox,
          url: imgUrl,
          tileUrlTemplate: tileUrl,
          maxZoom: tileUrl ? 15 : undefined,
          attribution: matchingPinned?.tileLayer?.attribution,
          opacity: layer.style.opacity,
        });
      } else if (layer.id === "geodata:active" && hasGeodataOverlayAvailable && effectiveGeodataOverlay?.bbox) {
        storeOverlayIds.add("geodata:active");
        if (swipedLayerIds.has("geodata:active") || swipedLayerIds.has(effectiveGeodataOverlay.id)) {
          continue;
        }
        images.push({
          id: effectiveGeodataOverlay.id,
          bbox: effectiveGeodataOverlay.bbox,
          url: effectiveGeodataOverlay.previewDataUrl,
          tileUrlTemplate: effectiveGeodataOverlay.tileUrlTemplate,
          maxZoom: effectiveGeodataOverlay.maxZoom,
          attribution: effectiveGeodataOverlay.attribution,
          opacity: gisLayerOpacity("geodata:active", 0.88),
        });
      }
    }
    if (pinnedPreviews !== undefined) {
      for (const entry of pinnedPreviews) {
        const storeId = `preview:${entry.identity}`;
        if (storeOverlayIds.has(storeId)) continue;
        if (swipedLayerIds.has(storeId)) continue;
        if (!gisEffectiveVisible(storeId)) continue;
        if (!entry.tileLayer && !isSafeQuicklookOverlayBbox(entry.bbox)) continue;
        images.push({
          id: storeId,
          bbox: entry.bbox,
          url: entry.tileLayer ? null : entry.url,
          tileUrlTemplate: entry.tileLayer?.urlTemplate,
          maxZoom: 15,
          attribution: entry.tileLayer?.attribution,
          opacity: gisLayerOpacity(storeId, DEFAULT_QUICKLOOK_OVERLAY_OPACITY),
        });
      }
    } else {
      if (previewTileLayerVisible && previewTileStatus !== "failed" && previewTileLayer && isSafeQuicklookOverlayBbox(displayPreviewBbox)) {
        images.push({
          id: `catalog-${previewTileLayer.identity}`,
          bbox: displayPreviewBbox,
          tileUrlTemplate: previewTileLayer.urlTemplate,
          maxZoom: 15,
          attribution: previewTileLayer.attribution,
          opacity: DEFAULT_QUICKLOOK_OVERLAY_OPACITY,
        });
      } else if (previewMapVisible && preview?.url && isSafeQuicklookOverlayBbox(displayPreviewBbox)) {
        images.push({
          id: "catalog-preview",
          bbox: displayPreviewBbox,
          url: preview.url,
          opacity: DEFAULT_QUICKLOOK_OVERLAY_OPACITY,
        });
      }
    }
    const insarLayer = insarMapBinding?.layer ?? null;
    if (insarLayer && insarLayer.visible && insarLayer.pngDataUrl && isValidBbox(insarLayer.boundsWgs84)) {
      images.push({
        id: `insar-velocity-${insarLayer.id}`,
        bbox: insarLayer.boundsWgs84,
        url: insarLayer.pngDataUrl,
        opacity: insarLayer.opacity,
      });
      const insarMarkers = buildInsarOverlayMarkerGeoJson(
        insarLayer,
        insarMapBinding?.pixelData ?? null,
        insarMapBinding?.dinsarPixelData ?? null,
      );
      if (insarMarkers) {
        externalVectors.push({
          id: `insar-markers-${insarLayer.id}`,
          geojson: insarMarkers,
          opacity: 1,
          points: INSAR_MARKER_POINT_STYLES,
          label: INSAR_MARKER_LABEL_STYLE,
        });
      }
    }

    const geeRasterLayers: Array<{ id: string; urlTemplate: string; opacity: number; maxZoom?: number }> = [];
    const geeVectorLayers: Array<{ id: string; title?: string; geojson: unknown; opacity: number }> = [];

    const extraVectorLayers: Array<{
      id: string;
      geojson: { type: "FeatureCollection"; features: Array<{ type: "Feature"; properties: Record<string, unknown>; geometry: any }> };
      strokeColor: string;
      fillColor: string;
      fillOpacity: number;
      lineWidth?: number;
      dashArray?: number[];
      casingColor?: string;
      casingWidth?: number;
      casingOpacity?: number;
      opacity?: number;
      beforeAnchor?: string;
    }> = [];
    const bboxToGeom = (b: Bbox) => ({
      type: "Polygon" as const,
      coordinates: [[[b.west, b.south], [b.east, b.south], [b.east, b.north], [b.west, b.north], [b.west, b.south]]],
    });
    if (renderedDemEnvelopeBbox) {
      extraVectorLayers.push({
        id: "dem-envelope",
        geojson: {
          type: "FeatureCollection",
          features: [{ type: "Feature", properties: {}, geometry: bboxToGeom(renderedDemEnvelopeBbox) }],
        },
        strokeColor: "#d97706",
        fillColor: "#f59e0b",
        fillOpacity: 0.08,
        lineWidth: 3,
        dashArray: [6, 4],
      });
    }
    if (renderedXyzTileCoverageBbox && gisEffectiveVisible("xyz:tile-coverage-extent")) {
      extraVectorLayers.push({
        id: "xyz-tile-coverage-extent",
        geojson: {
          type: "FeatureCollection",
          features: [{
            type: "Feature",
            properties: { kind: "xyz-tile-coverage-extent" },
            geometry: bboxToGeom(renderedXyzTileCoverageBbox),
          }],
        },
        strokeColor: MAP_GENERAL_FOOTPRINT_COLOR,
        fillColor: MAP_GENERAL_FOOTPRINT_COLOR,
        fillOpacity: 0,
        lineWidth: 2,
        opacity: gisLayerOpacity("xyz:tile-coverage-extent", 1),
      });
    }
    if (renderedCandidateBboxes.length > 0) {
      extraVectorLayers.push({
        id: "admin-candidates",
        geojson: {
          type: "FeatureCollection",
          features: renderedCandidateBboxes.map((c) => ({
            type: "Feature" as const,
            properties: {},
            geometry: bboxToGeom(c),
          })),
        },
        strokeColor: "#0891b2",
        fillColor: "#0891b2",
        fillOpacity: 0.03,
        lineWidth: 1.5,
        dashArray: [5, 5],
      });
    }
    if (adminPreviewGeometry && typeof adminPreviewGeometry === "object") {
      const raw = adminPreviewGeometry as Record<string, unknown>;
      const features: Array<{ type: "Feature"; properties: Record<string, unknown>; geometry: any }> =
        raw.type === "FeatureCollection" && Array.isArray(raw.features)
          ? (raw.features as Array<{ type: "Feature"; properties: Record<string, unknown>; geometry: any }>)
          : raw.type === "Feature" && raw.geometry && typeof raw.geometry === "object"
            ? [{ type: "Feature", properties: { kind: "admin-boundary-preview" }, geometry: raw.geometry }]
            : [{ type: "Feature", properties: { kind: "admin-boundary-preview" }, geometry: raw }];
      if (features.length > 0) {
        if (adminPreviewIsBboxFallback) {
          extraVectorLayers.push({
            id: "admin-boundary-preview",
            geojson: { type: "FeatureCollection", features },
            strokeColor: AOI_BBOX_FALLBACK_STYLE.strokeColor,
            fillColor: AOI_BBOX_FALLBACK_STYLE.fillColor,
            fillOpacity: AOI_BBOX_FALLBACK_STYLE.fillOpacity,
            lineWidth: AOI_BBOX_FALLBACK_STYLE.lineWidth,
            dashArray: [...AOI_BBOX_FALLBACK_STYLE.dashArray],
          });
        } else {
          extraVectorLayers.push({
            id: "admin-boundary-preview",
            geojson: { type: "FeatureCollection", features },
            strokeColor: AOI_BOUNDARY_SSOT.outlineColor,
            fillColor: AOI_BOUNDARY_SSOT.fillColor,
            fillOpacity: AOI_BOUNDARY_SSOT.fillOpacity,
            lineWidth: AOI_BOUNDARY_SSOT.outlineWidth,
            casingColor: AOI_BOUNDARY_SSOT.casingColor,
            casingWidth: AOI_BOUNDARY_SSOT.casingWidth,
            casingOpacity: AOI_BOUNDARY_SSOT.casingOpacity,
          });
        }
      }
    }
    for (const extra of extraFootprintLayers) {
      if (!extra.visible || !gisEffectiveVisible(`agent:${extra.id}`)) continue;
      const agentOpacity = gisLayerOpacity(`agent:${extra.id}`, 1);
      const features: Array<{ type: "Feature"; properties: Record<string, unknown>; geometry: any }> = [];
      if (extra.aoiGeometry && typeof extra.aoiGeometry === "object") {
        features.push({ type: "Feature", properties: { kind: "agent-aoi" }, geometry: extra.aoiGeometry });
      } else if (extra.aoiBbox && isValidBbox(extra.aoiBbox)) {
        features.push({ type: "Feature", properties: { kind: "agent-aoi" }, geometry: bboxToGeom(extra.aoiBbox) });
      }
      for (const sc of extra.scenes.slice(0, MAP_SCENE_DISPLAY_LIMIT)) {
        const geom = sc.footprint_geojson ?? (isValidBbox(sc.footprint_bbox) ? bboxToGeom(sc.footprint_bbox) : null);
        if (geom) features.push({ type: "Feature", properties: { kind: "agent-scene" }, geometry: geom });
      }
      if (features.length > 0) {
        extraVectorLayers.push({
          id: `synced-agent-${extra.id}`,
          geojson: { type: "FeatureCollection", features },
          strokeColor: "#8b5cf6",
          fillColor: "#8b5cf6",
          // Hollow stroked outlines only: overlapping SAR footprints must never
          // alpha-stack into opaque solid purple blocks over the basemap.
          fillOpacity: 0,
          lineWidth: 1.8,
          dashArray: [4, 3],
          opacity: agentOpacity,
        });
      }
    }

    // Simultaneous non-active visible multi-source batches render subtly underneath
    // the active batch's prominent footprints (no purple ghost provenance badge).
    for (const overlay of multiSourceOverlayLayers) {
      if (!overlay.visible || overlay.scenes.length === 0) continue;
      const features: Array<{ type: "Feature"; properties: Record<string, unknown>; geometry: any }> = [];
      for (const sc of overlay.scenes.slice(0, MAP_SCENE_DISPLAY_LIMIT)) {
        const geom = sc.footprint_geojson ?? (isValidBbox(sc.footprint_bbox) ? bboxToGeom(sc.footprint_bbox) : null);
        if (geom) {
          features.push({
            type: "Feature",
            properties: { kind: "multisource-scene", batchId: overlay.batchId },
            geometry: geom,
          });
        }
      }
      if (features.length > 0) {
        extraVectorLayers.push({
          id: `multisource-overlay-${overlay.batchId}`,
          geojson: { type: "FeatureCollection", features },
          strokeColor: overlay.color,
          fillColor: overlay.color,
          // Subtle hollow/near-hollow outlines strictly beneath active footprints & selected highlights.
          fillOpacity: 0,
          lineWidth: 1.4,
          dashArray: [3, 2],
          opacity: 0.88,
          beforeAnchor: "globe-hovered-halo",
        });
      }
    }

    if (subsetFootprintGeometries.length > 0) {
      const features = subsetFootprintGeometries
        .filter((geom): geom is Record<string, unknown> => Boolean(geom && typeof geom === "object"))
        .map((geometry, idx) => ({
          type: "Feature" as const,
          properties: { kind: "subset-footprint", index: idx },
          geometry,
        }));
      if (features.length > 0) {
        extraVectorLayers.push({
          id: "subset-footprints",
          geojson: { type: "FeatureCollection", features },
          strokeColor: "#6366f1",
          fillColor: "#6366f1",
          fillOpacity: 0.06,
          lineWidth: 1.5,
          dashArray: [4, 3],
        });
      }
    }
    if (subsetPreviewGeometry && typeof subsetPreviewGeometry === "object") {
      extraVectorLayers.push({
        id: "subset-preview-footprint",
        geojson: {
          type: "FeatureCollection",
          features: [{
            type: "Feature",
            properties: { kind: "subset-preview" },
            geometry: subsetPreviewGeometry,
          }],
        },
        strokeColor: "#0ea5e9",
        fillColor: "#0ea5e9",
        fillOpacity: 0.1,
        lineWidth: 2.5,
      });
    }
    if (subsetEffectiveGeometries.length > 0) {
      const features = subsetEffectiveGeometries
        .filter((geom): geom is Record<string, unknown> => Boolean(geom && typeof geom === "object"))
        .map((geometry, idx) => ({
          type: "Feature" as const,
          properties: { kind: "subset-effective", index: idx },
          geometry,
        }));
      if (features.length > 0) {
        extraVectorLayers.push({
          id: "subset-effective-geometries",
          geojson: { type: "FeatureCollection", features },
          strokeColor: "#10b981",
          fillColor: "#10b981",
          fillOpacity: 0.18,
          lineWidth: 2.5,
        });
      }
    }
    if (subsetPreviewImageUrl && isValidBbox(subsetPreviewImageBbox)) {
      images.push({
        id: "subset-preview-image",
        bbox: subsetPreviewImageBbox,
        url: subsetPreviewImageUrl,
        opacity: 0.92,
      });
    }

    const normalizeSwipeBbox = (raw: Bbox | [number, number, number, number] | null | undefined): Bbox | null => {
      if (!raw) return null;
      if (Array.isArray(raw) && raw.length === 4) {
        return { west: raw[0], south: raw[1], east: raw[2], north: raw[3], crs: "EPSG:4326" };
      }
      return raw as Bbox;
    };
    const resolvedSwipeLeft = effectiveSwipeLeft
      ? {
          id: effectiveSwipeLeft.id,
          label: effectiveSwipeLeft.title,
          url: effectiveSwipeLeft.tileUrlTemplate ?? effectiveSwipeLeft.previewDataUrl ?? "",
          bbox: normalizeSwipeBbox(effectiveSwipeLeft.bbox),
          opacity: effectiveSwipeLeft.opacity ?? 1,
        }
      : null;
    const resolvedSwipeRight = effectiveSwipeRight
      ? {
          id: effectiveSwipeRight.id,
          label: effectiveSwipeRight.title,
          url: effectiveSwipeRight.tileUrlTemplate ?? effectiveSwipeRight.previewDataUrl ?? "",
          bbox: normalizeSwipeBbox(effectiveSwipeRight.bbox),
          opacity: effectiveSwipeRight.opacity ?? 1,
        }
      : null;

    const footprintsVisible = gisEffectiveVisible("workbench:scene-footprints");
    const aoiVisible = gisEffectiveVisible("aoi:active");
    return buildGlobeLayers({
      // Gaode is corrected by the tile protocol. Keep overlays in WGS84
      // and preserve native page copies instead of splitting them again.
      preserveWorldCopy: !globeMode,
      aoiGeometry: aoiVisible ? (globeMode ? aoiGeometry : displayAoi) : null,
      aoiBbox: aoiVisible && (globeMode || !aoiGeometry) ? (aoiBbox ?? smokeAoiBbox) : null,
      scenes: !footprintsVisible
        ? []
        : globeMode
          ? scenes.filter((scene) => {
              if (!isContinentalPassSwotFootprint(scene)) return true;
              const id = sceneIdentity(scene);
              return (
                (selectedSceneId !== null && id === selectedSceneId) ||
                (activeHoveredSceneKey !== null && id === activeHoveredSceneKey)
              );
            })
          : visibleScenes.map(
              ({ scene, displayGeometry, displayFootprint }) => ({
                ...scene, footprint_geojson: displayGeometry, footprint_bbox: displayFootprint.bbox,
              }),
            ),
      // Hover/select/swipe interaction states are decoupled from GeoJSON rebuilds
      // and applied in O(1) via MapLibre setFeatureState + isolated swipe effect.
      selectedSceneId: null,
      hoveredSceneId: null,
      images,
      externalVectors,
      geeRasterLayers,
      geeVectorLayers,
      extraVectorLayers,
      localPmTiles: activeLocalPmTiles
        ? {
            id: activeLocalPmTiles.archive_id || activeLocalPmTiles.path,
            archiveId: activeLocalPmTiles.archive_id,
            path: activeLocalPmTiles.path,
            bounds: activeLocalPmTiles.bounds,
            minZoom: activeLocalPmTiles.min_zoom,
            maxZoom: activeLocalPmTiles.max_zoom,
            opacity: gisLayerOpacity("local:pmtiles", 0.95),
            visible: localPmTilesVisible && gisEffectiveVisible("local:pmtiles"),
          }
        : null,
      swipe: activeSwipeEnabled
        ? {
            enabled: true,
            leftLayer: resolvedSwipeLeft,
            rightLayer: resolvedSwipeRight,
            positionPct: unifiedSwipeState.positionPct,
          }
        : null,
      aoiVisible,
      scenesVisible: footprintsVisible,
      aoiOpacity: gisLayerOpacity("aoi:active", 1),
      scenesOpacity: gisLayerOpacity("workbench:scene-footprints", 1),
    });
  }, [unifiedWorkspace, gisEffectiveVisible, gisLayerOpacity,
    hasGeodataOverlayAvailable, effectiveGeodataOverlay, pinnedPreviews,
    previewTileLayerVisible, previewTileStatus, previewTileLayer, displayPreviewBbox, previewMapVisible, preview?.url,
    globeMode, displayAoi, admittedSceneEntries, visibleScenes,
    swotSelectedSceneId, swotHoveredSceneId,
    aoiGeometry, aoiBbox, smokeAoiBbox, bbox, scenes,
    adminPreviewGeometry, adminPreviewIsBboxFallback, mapWorkspaceId,
    unifiedSwipeState,
    renderedDemEnvelopeBbox, renderedXyzTileCoverageBbox, renderedCandidateBboxes, extraFootprintLayers, multiSourceOverlayLayers,
    subsetFootprintGeometries, subsetPreviewGeometry, subsetPreviewImageBbox, subsetPreviewImageUrl, subsetEffectiveGeometries,
    activeLocalPmTiles, localPmTilesVisible,
    insarMapBinding?.layer,
    insarMapBinding?.pixelData,
    insarMapBinding?.dinsarPixelData,
  ]);

  // Single authoritative projected producer for `aoi:active` and `workbench:scene-footprints`
  // so locale/title updates never overwrite projected 3D/antimeridian/GCJ-02 geometry with raw features.
  const prevProjectedGeoSigRef = useRef<{
    ws: MapWorkspaceId;
    aoi: string;
    scenes: string;
    ownedIds: Set<string>;
  }>({
    ws: mapWorkspaceId,
    aoi: "",
    scenes: "",
    ownedIds: new Set(),
  });
  useEffect(() => {
    const preserveWorldCopy = !globeMode;
    const prevRef = prevProjectedGeoSigRef.current;
    const sameWs = prevRef.ws === mapWorkspaceId;
    const nextOwnedIds = new Set<string>();
    const snap = unifiedMapLayerStore.getWorkspaceSnapshot(mapWorkspaceId);

    const aoiEffectiveBbox = isValidBbox(aoiBbox)
      ? aoiBbox
      : smokeMode
        ? projectBboxForMapProvider(UI_SMOKE_AOI_BBOX, providerCrs)
        : null;
    if (isValidBbox(aoiEffectiveBbox)) {
      const aoiTuple = bboxLikeToTuple(aoiEffectiveBbox);
      const aoiLegendLabel = translateNow("panels.map.customAoi");
      const aoiSig = `${preserveWorldCopy}|${aoiName}|${aoiKind}|${aoiTuple?.join(",") ?? ""}|${aoiLegendLabel}|${JSON.stringify(globeLayers.aoi)}`;
      nextOwnedIds.add("aoi:active");
      if (!snap.layersById["aoi:active"] || !sameWs || prevRef.aoi !== aoiSig) {
        prevRef.aoi = aoiSig;
        unifiedMapLayerStore.upsertLayer(
          mapWorkspaceId,
          {
            id: "aoi:active",
            origin: "aoi_boundary",
            renderKind: "aoi_outline",
            title: aoiName,
            subtitle: aoiKind,
            bbox: aoiTuple,
            pinned: true,
            removable: false,
            reorderable: false,
            swipeEligible: false,
            style: {
              visible: true,
              opacity: 1,
              blendMode: "normal",
              fillOpacity: 0,
              legend: {
                items: undefined,
                entries: [{ label: aoiLegendLabel, color: MAP_GENERAL_FOOTPRINT_COLOR }],
              } as never,
            },
            metadata: {
              preserveWorldCopy,
              derivedByWorkbenchMap: true,
              ephemeral: true,
            },
            payload: {
              renderKind: "aoi_outline",
              geojson: globeLayers.aoi as unknown as Record<string, unknown>,
              bbox: aoiTuple,
            },
          },
          { autoZoom: false, placeOnTop: false, preserveExistingStyle: true },
        );
      }
    } else if (sameWs && prevRef.ownedIds.has("aoi:active")) {
      const cur = snap.layersById["aoi:active"];
      if (cur && cur.metadata?.derivedByWorkbenchMap === true) {
        if (!cur.removable) unifiedMapLayerStore.updateLayerMeta(mapWorkspaceId, "aoi:active", { removable: true });
        unifiedMapLayerStore.removeLayer(mapWorkspaceId, "aoi:active");
      }
      prevRef.aoi = "";
    }

    if (scenes.length > 0) {
      const footprintBboxes = scenes
        .map((scene) => scene.footprint_bbox)
        .filter((value): value is NonNullable<SceneRow["footprint_bbox"]> => isValidBbox(value));
      const unionBbox =
        footprintBboxes.length > 0
          ? footprintBboxes.reduce(
              (acc, b) => ({
                west: Math.min(acc.west, b.west),
                south: Math.min(acc.south, b.south),
                east: Math.max(acc.east, b.east),
                north: Math.max(acc.north, b.north),
                crs: b.crs ?? "EPSG:4326",
              }),
              { west: Infinity, south: Infinity, east: -Infinity, north: -Infinity, crs: "EPSG:4326" } as Bbox,
            )
          : null;
      const fpTuple = bboxLikeToTuple(unionBbox ?? sceneBbox ?? null);
      const fpTitle = t("panels.map.layerManagerDefaultFootprintsTitle");
      const ascLabel = orbitLabels?.ascending ?? t("panels.map.layerManagerLegendAscending");
      const descLabel = orbitLabels?.descending ?? t("panels.map.layerManagerLegendDescending");
      const scenesSig = `${preserveWorldCopy}|${scenes.length}|${fpTitle}|${ascLabel}|${descLabel}|${fpTuple?.join(",") ?? ""}|${JSON.stringify(globeLayers.scenes)}`;
      nextOwnedIds.add("workbench:scene-footprints");
      if (!snap.layersById["workbench:scene-footprints"] || !sameWs || prevRef.scenes !== scenesSig) {
        prevRef.scenes = scenesSig;
        unifiedMapLayerStore.upsertLayer(
          mapWorkspaceId,
          {
            id: "workbench:scene-footprints",
            origin: "search_footprint",
            renderKind: "geojson_vector",
            title: fpTitle,
            subtitle: `${scenes.length}`,
            bbox: fpTuple,
            pinned: true,
            removable: false,
            reorderable: true,
            swipeEligible: false,
            style: {
              visible: true,
              opacity: 1,
              blendMode: "normal",
              legend: {
                entries: [
                  { label: ascLabel, color: MAP_ASC_COLOR },
                  { label: descLabel, color: MAP_DESC_COLOR },
                ],
              },
            },
            metadata: {
              preserveWorldCopy,
              derivedByWorkbenchMap: true,
              ephemeral: true,
            },
            payload: {
              renderKind: "geojson_vector",
              data: globeLayers.scenes as unknown as Record<string, unknown>,
              featureCount: globeLayers.scenes.features.length,
            },
          },
          { autoZoom: false, placeOnTop: false, preserveExistingStyle: true },
        );
        // Ensure active scene footprints stay strictly above background dashed multisource overlays.
        const wsAfter = unifiedMapLayerStore.getWorkspaceSnapshot(mapWorkspaceId);
        const fpIdx = wsAfter.orderedLayerIds.indexOf("workbench:scene-footprints");
        const firstOverlayIdx = wsAfter.orderedLayerIds.findIndex((id) =>
          id.startsWith("multisource-overlay:"),
        );
        if (firstOverlayIdx >= 0 && fpIdx > firstOverlayIdx) {
          unifiedMapLayerStore.reorderLayer(
            mapWorkspaceId,
            "workbench:scene-footprints",
            firstOverlayIdx,
          );
        }
      }
    } else if (sameWs && prevRef.ownedIds.has("workbench:scene-footprints")) {
      const cur = snap.layersById["workbench:scene-footprints"];
      if (cur && cur.metadata?.derivedByWorkbenchMap === true) {
        if (!cur.removable) unifiedMapLayerStore.updateLayerMeta(mapWorkspaceId, "workbench:scene-footprints", { removable: true });
        unifiedMapLayerStore.removeLayer(mapWorkspaceId, "workbench:scene-footprints");
      }
      prevRef.scenes = "";
    }

    prevRef.ws = mapWorkspaceId;
    prevRef.ownedIds = nextOwnedIds;
  }, [
    mapWorkspaceId,
    globeMode,
    aoiBbox,
    smokeMode,
    providerCrs,
    aoiName,
    aoiKind,
    scenes,
    sceneBbox,
    orbitLabels,
    globeLayers.aoi,
    globeLayers.scenes,
    t,
  ]);
  useEffect(() => {
    const ownedWs = mapWorkspaceId;
    return () => {
      const ref = prevProjectedGeoSigRef.current;
      if (ref.ws !== ownedWs) return;
      const wsSnap = unifiedMapLayerStore.getWorkspaceSnapshot(ownedWs);
      for (const oldId of ref.ownedIds) {
        const cur = wsSnap.layersById[oldId];
        if (!cur || cur.metadata?.derivedByWorkbenchMap !== true) continue;
        if (!cur.removable) unifiedMapLayerStore.updateLayerMeta(ownedWs, oldId, { removable: true });
        unifiedMapLayerStore.removeLayer(ownedWs, oldId);
      }
      if (prevProjectedGeoSigRef.current.ws === ownedWs) {
        prevProjectedGeoSigRef.current = { ws: ownedWs, aoi: "", scenes: "", ownedIds: new Set() };
      }
    };
  }, [mapWorkspaceId]);

  // Sync InSAR reference & pixel markers into the unified pipeline so markers render in unified mode.
  const prevInsarMarkersSigRef = useRef<{ workspaceId: MapWorkspaceId; sig: string; owned: boolean }>({
    workspaceId: mapWorkspaceId,
    sig: "",
    owned: false,
  });
  useEffect(() => {
    const insarLayer = insarMapBinding?.layer ?? null;
    const id = "transient:insar-markers";
    const geojson =
      insarLayer && insarLayer.visible
        ? buildInsarOverlayMarkerGeoJson(
            insarLayer,
            insarMapBinding?.pixelData ?? null,
            insarMapBinding?.dinsarPixelData ?? null,
          )
        : null;
    const prevRef = prevInsarMarkersSigRef.current;
    if (prevRef.workspaceId !== mapWorkspaceId && prevRef.owned) {
      const prevCur = unifiedMapLayerStore.getWorkspaceSnapshot(prevRef.workspaceId).layersById[id];
      if (prevCur && prevCur.metadata?.derivedByWorkbenchMap === true) {
        if (!prevCur.removable) unifiedMapLayerStore.updateLayerMeta(prevRef.workspaceId, id, { removable: true });
        unifiedMapLayerStore.removeLayer(prevRef.workspaceId, id);
      }
      prevInsarMarkersSigRef.current = { workspaceId: mapWorkspaceId, sig: "", owned: false };
    }
    if (!geojson) {
      if (prevInsarMarkersSigRef.current.workspaceId === mapWorkspaceId && prevInsarMarkersSigRef.current.owned) {
        const cur = unifiedMapLayerStore.getWorkspaceSnapshot(mapWorkspaceId).layersById[id];
        if (cur && cur.metadata?.derivedByWorkbenchMap === true) {
          if (!cur.removable) unifiedMapLayerStore.updateLayerMeta(mapWorkspaceId, id, { removable: true });
          unifiedMapLayerStore.removeLayer(mapWorkspaceId, id);
        }
      }
      prevInsarMarkersSigRef.current = { workspaceId: mapWorkspaceId, sig: "", owned: false };
      return;
    }
    const sig = `${mapWorkspaceId}:${JSON.stringify(geojson)}`;
    const exists = Boolean(unifiedMapLayerStore.getWorkspaceSnapshot(mapWorkspaceId).layersById[id]);
    if (
      exists &&
      prevInsarMarkersSigRef.current.workspaceId === mapWorkspaceId &&
      prevInsarMarkersSigRef.current.owned &&
      prevInsarMarkersSigRef.current.sig === sig
    ) {
      return;
    }
    prevInsarMarkersSigRef.current = { workspaceId: mapWorkspaceId, sig, owned: true };
    unifiedMapLayerStore.upsertLayer(
      mapWorkspaceId,
      {
        id,
        origin: "insar_product",
        renderKind: "geojson_vector",
        groupId: "vectors_top",
        zSlot: "eostage-anchor-vector-top",
        title: "insar-markers",
        pinned: true,
        removable: false,
        reorderable: false,
        swipeEligible: false,
        style: { visible: true, opacity: 1, blendMode: "normal" },
        metadata: {
          panelHidden: true,
          derivedByWorkbenchMap: true,
          ephemeral: true,
          pointStyles: INSAR_MARKER_POINT_STYLES,
          labelStyle: INSAR_MARKER_LABEL_STYLE,
        },
        payload: {
          renderKind: "geojson_vector",
          data: geojson as unknown as Record<string, unknown>,
          featureCount: Array.isArray((geojson as { features?: unknown[] }).features)
            ? (geojson as { features: unknown[] }).features.length
            : 0,
        },
      },
      { autoZoom: false, placeOnTop: false, preserveExistingStyle: true },
    );
  }, [mapWorkspaceId, insarMapBinding?.layer, insarMapBinding?.pixelData, insarMapBinding?.dinsarPixelData]);
  useEffect(() => {
    const ownedWs = mapWorkspaceId;
    return () => {
      const ref = prevInsarMarkersSigRef.current;
      if (ref.workspaceId !== ownedWs || !ref.owned) return;
      const id = "transient:insar-markers";
      const cur = unifiedMapLayerStore.getWorkspaceSnapshot(ownedWs).layersById[id];
      if (cur && cur.metadata?.derivedByWorkbenchMap === true) {
        if (!cur.removable) unifiedMapLayerStore.updateLayerMeta(ownedWs, id, { removable: true });
        unifiedMapLayerStore.removeLayer(ownedWs, id);
      }
      if (prevInsarMarkersSigRef.current.workspaceId === ownedWs) {
        prevInsarMarkersSigRef.current = { workspaceId: ownedWs, sig: "", owned: false };
      }
    };
  }, [mapWorkspaceId]);

  // Sync optional CF-1.8 transect A->B endpoints & line as a transient MapLibre vector layer.
  useEffect(() => {
    const id = "transient:cf-grid-transect";
    if (!cfGridTransectGeoJson) {
      const cur = unifiedMapLayerStore.getWorkspaceSnapshot(mapWorkspaceId).layersById[id];
      if (cur && cur.metadata?.derivedByWorkbenchMap === true) {
        if (!cur.removable) unifiedMapLayerStore.updateLayerMeta(mapWorkspaceId, id, { removable: true });
        unifiedMapLayerStore.removeLayer(mapWorkspaceId, id);
      }
      return;
    }
    unifiedMapLayerStore.upsertLayer(
      mapWorkspaceId,
      {
        id,
        origin: "insar_product",
        renderKind: "geojson_vector",
        groupId: "vectors_top",
        zSlot: "eostage-anchor-vector-top",
        title: "cf-grid-transect",
        pinned: true,
        removable: false,
        reorderable: false,
        swipeEligible: false,
        style: {
          visible: true,
          opacity: 1,
          blendMode: "normal",
          strokeColor: "#0f766e",
          strokeWidth: 2.5,
          fillColor: "#0f766e",
        },
        metadata: {
          panelHidden: true,
          derivedByWorkbenchMap: true,
          ephemeral: true,
          pointStyles: [
            {
              kind: "transect_start",
              color: "#0284c7",
              radius: 6,
              strokeColor: "#ffffff",
              strokeWidth: 2,
            },
            {
              kind: "transect_end",
              color: "#ea580c",
              radius: 6,
              strokeColor: "#ffffff",
              strokeWidth: 2,
            },
          ],
          labelStyle: {
            field: "label",
            color: "#0f172a",
            haloColor: "#ffffff",
            kinds: ["transect_start", "transect_end"],
            size: 12,
            offset: [0, -1.4],
          },
        },
        payload: {
          renderKind: "geojson_vector",
          data: cfGridTransectGeoJson,
          featureCount: Array.isArray((cfGridTransectGeoJson as { features?: unknown[] }).features)
            ? (cfGridTransectGeoJson as { features: unknown[] }).features.length
            : 0,
        },
      },
      { autoZoom: false, placeOnTop: false, preserveExistingStyle: true },
    );
    return () => {
      const cur = unifiedMapLayerStore.getWorkspaceSnapshot(mapWorkspaceId).layersById[id];
      if (cur && cur.metadata?.derivedByWorkbenchMap === true) {
        if (!cur.removable) unifiedMapLayerStore.updateLayerMeta(mapWorkspaceId, id, { removable: true });
        unifiedMapLayerStore.removeLayer(mapWorkspaceId, id);
      }
    };
  }, [cfGridTransectGeoJson, mapWorkspaceId]);

  // Forward controlled `swipeLeftLayer` / `swipeRightLayer` props into the unified
  // snapshot handed to `WorkbenchGlobeMap` so controlled swipe mounts identically.
  const unifiedWorkspaceForGlobe = useMemo(() => {
    if (!unifiedSwipeState.isControlled || !unifiedSwipeState.leftSpec || !unifiedSwipeState.rightSpec) {
      return unifiedWorkspace;
    }
    const leftSpec = unifiedSwipeState.leftSpec;
    const rightSpec = unifiedSwipeState.rightSpec;
    const nextLayersById = { ...unifiedWorkspace.layersById };
    const nextOrdered = [...unifiedWorkspace.orderedLayerIds];
    const injectControlled = (spec: typeof leftSpec) => {
      if (nextLayersById[spec.id]) return;
      const bTuple = Array.isArray(spec.bbox) && spec.bbox.length === 4
        ? (spec.bbox as [number, number, number, number])
        : bboxLikeToTuple(spec.bbox as Parameters<typeof bboxLikeToTuple>[0]);
      const tileUrl = spec.tileUrlTemplate?.trim() || "";
      if (!tileUrl && !bTuple) return;
      nextLayersById[spec.id] = {
        id: spec.id,
        workspaceId: unifiedWorkspace.workspaceId,
        origin: spec.origin ?? "search_footprint",
        renderKind: tileUrl ? "xyz_tile" : "cog_image",
        groupId: "rasters",
        zSlot: "eostage-anchor-raster-top",
        title: spec.title,
        pinned: true,
        removable: false,
        reorderable: false,
        swipeEligible: true,
        hydrationStatus: "ready",
        ...(bTuple ? { bbox: bTuple } : {}),
        style: { visible: true, opacity: spec.opacity ?? 1, blendMode: "normal" },
        provenance: {},
        payload: tileUrl
          ? { renderKind: "xyz_tile", tileUrlTemplate: tileUrl, ...(bTuple ? { bounds: bTuple } : {}) }
          : { renderKind: "cog_image", imageUrl: spec.previewDataUrl ?? undefined, bounds: bTuple! },
        createdAt: 0,
        updatedAt: 0,
      };
      nextOrdered.unshift(spec.id);
    };
    injectControlled(leftSpec);
    injectControlled(rightSpec);
    return {
      ...unifiedWorkspace,
      layersById: nextLayersById,
      orderedLayerIds: nextOrdered,
      swipe: {
        active: true,
        leftLayerId: leftSpec.id,
        rightLayerId: rightSpec.id,
        splitRatio: Math.min(0.98, Math.max(0.02, unifiedSwipeState.positionPct / 100)),
      },
    };
  }, [unifiedWorkspace, unifiedSwipeState]);

  useEffect(() => {
    if (!geeProbeState || !isVisible) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        event.key !== "Escape" ||
        event.defaultPrevented ||
        event.isComposing ||
        event.keyCode === 229
      ) {
        return;
      }
      if (layersOpen || legendOpen || Boolean(activeStackScenes) || Boolean(mapContextMenu)) return;
      if (typeof document !== "undefined" && document.querySelector('[aria-modal="true"]')) return;
      setGeeProbeState(null);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [geeProbeState, isVisible, layersOpen, legendOpen, activeStackScenes, mapContextMenu]);

  useEffect(() => {
    if (!vectorInspectorFeature) return;
    const targetId = vectorInspectorFeature.layerId;
    const storeRecord = unifiedWorkspace.layersById[targetId];
    if (!storeRecord || !isLayerEffectivelyVisible(unifiedWorkspace, storeRecord)) {
      setVectorInspectorFeature(null);
    }
  }, [vectorInspectorFeature, unifiedWorkspace]);

  return (
    <div
      ref={containerRef}
      data-base-layer={effectiveLayerKey}
      data-map-mode={globeMode ? "3d" : "2d"}
      data-carto-fallback={isCartoLayer && cartoFallbackActive ? "true" : "false"}
      data-aoi-present={globeLayers.aoi.features.length > 0 ? "true" : "false"}
      data-scene-count={String(globeLayers.scenes.features.length)}
      data-geodata-overlay-active={
        Boolean(effectiveGeodataOverlay && geodataOverlayVisible) ? "true" : "false"
      }
      className="relative h-full w-full overflow-hidden bg-[#d9e6e2]"
      onDragEnter={(e) => {
        if (!onVectorAoiImported && !hasLocalPmTilesSupport) return;
        const hasFiles = Array.from(e.dataTransfer?.types ?? []).includes("Files");
        if (!hasFiles && (!e.dataTransfer?.files || e.dataTransfer.files.length === 0)) return;
        vectorDragDepthRef.current += 1;
        e.preventDefault();
        setHtmlVectorDrag(true);
      }}
      onDragOver={(e) => {
        if (!onVectorAoiImported && !hasLocalPmTilesSupport) return;
        const hasFiles = Array.from(e.dataTransfer?.types ?? []).includes("Files");
        if (!hasFiles && (!e.dataTransfer?.files || e.dataTransfer.files.length === 0)) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = "copy";
      }}
      onDragLeave={() => {
        if (!onVectorAoiImported && !hasLocalPmTilesSupport) return;
        vectorDragDepthRef.current = Math.max(0, vectorDragDepthRef.current - 1);
        if (vectorDragDepthRef.current === 0) {
          setHtmlVectorDrag(false);
        }
      }}
      onDrop={(e) => {
        if (!onVectorAoiImported && !hasLocalPmTilesSupport) return;
        vectorDragDepthRef.current = 0;
        setHtmlVectorDrag(false);
        const files = e.dataTransfer?.files;
        if (!files || files.length === 0) return;
        e.preventDefault();
        e.stopPropagation();
        const droppedList = Array.from(files);
        if (droppedList.some((f) => f.name.toLowerCase().endsWith(".pmtiles"))) {
          setVectorDropError(t("panels.map.localPmTilesDropUsePicker"));
          return;
        }
        if (!onVectorAoiImported) return;
        const version = ++vectorImportVersionRef.current;
        const epoch = advanceWorkingAoiMutationEpoch();
        const isCurrent = () =>
          version === vectorImportVersionRef.current &&
          epoch === captureWorkingAoiMutationEpoch();
        setVectorImportBusy(true);
        void previewVectorFromHtml5Files(files)
          .then((result) => {
            if (!isCurrent()) return;
            if (!result.ok) {
              setVectorDropError(result.error);
              return;
            }
            beginVectorPreview(result.preview, result.primaryFile, { version, epoch });
          })
          .catch((err) => {
            if (isCurrent()) {
              setVectorDropError(vectorImportErrorMessage(err, t("mapWorkbench.conditions.vectorImportFailed")));
            }
          })
          .finally(() => {
            if (version === vectorImportVersionRef.current) setVectorImportBusy(false);
          });
      }}
    >
      <WorkbenchGlobeMap
        projection={globeMode ? "globe" : "mercator"}
        basemapKey={globeBasemapKey}
        cartoFallbackActive={isCartoLayer && cartoFallbackActive}
        basemapVisible={gisEffectiveVisible("system:basemap")}
        tiandituToken={effectiveToken}
        allowGcj02Protocol={true}
        fitBbox={displayFitBbox}
        fitResetEpoch={cameraFitResetEpoch}
        layers={globeLayers}
        unifiedWorkspace={unifiedWorkspaceForGlobe}
        deckSink={deckSink}
        onRasterStyleChange={handleRasterStyleChange}
        selectedSceneId={selectedSceneId}
        hoveredSceneId={effectiveHoveredSceneId}
        hoverStore={hoverStore}
        swipePosition={unifiedSwipeState.positionPct}
        onSceneSelect={handleSceneSelect}
        onMapClick={(() => {
          const route = resolveMapInspectClickRoute({
            drawActive,
            cfGridInspectActive,
            cfGridPickingTransect,
            legacyOverlayVisible: Boolean(insarMapBinding?.layer.visible),
            legacyInspectMode: insarMapBinding?.inspectMode ?? "off",
          });
          if (route === "cf_grid" && onCfGridMapClick) return onCfGridMapClick;
          if (route === "legacy_insar" && insarMapBinding?.onMapInspectClick) {
            return insarMapBinding.onMapInspectClick;
          }
          return undefined;
        })()}
        onSceneDoubleClick={handleSceneDoubleClick}
        onSceneHover={(sceneId, point) => {
          setLocalHoveredSceneId(sceneId);
          if (!sceneId || !point || disableSceneHoverCard) {
            hideSceneTooltip();
            return;
          }
          const found = visibleSceneByIdMap.get(sceneId) ?? null;
          if (found) {
            hideAoiTooltip();
            scheduleSceneTooltip({ scene: found.scene, index: found.index, anchor: point });
          }
        }}
        onAoiHover={(point) => {
          if (!point) {
            hideAoiTooltip();
            return;
          }
          hideSceneTooltip();
          scheduleAoiTooltip({ anchor: point });
        }}
        onZoomControlsChange={setGlobeZoomControls}
        onStatusChange={handleGlobeStatusChange}
        onContextMenuChange={setMapContextMenu}
        onPreviewTileEvent={(sourceId, kind) => {
          if (!previewTileLayer) return;
          const legacyId = rasterSourceId({
            id: `catalog-${previewTileLayer.identity}`,
            tileUrlTemplate: previewTileLayer.urlTemplate,
          });
          const unifiedId = computeUnifiedSourceId(`transient:catalog-preview:${previewTileLayer.identity}`);
          if (sourceId !== legacyId && sourceId !== unifiedId) return;
          setPreviewTileRuntime(current => {
            if (!current || current.identity !== previewTileLayer.identity || current.status === "failed") return current;
            if (kind === "load" && (current.loadedCount || !current.errorCount)) return current;
            const loadedCount = current.loadedCount + Number(kind === "tileload");
            const errorCount = current.errorCount + Number(kind === "tileerror");
            // Source completion alone is not evidence of a rendered tile.
            const failed = errorCount >= 4 || (kind === "load" && errorCount > 0);
            return {
              ...current, loadedCount, errorCount,
              status: loadedCount > 0 ? "ready" : failed ? "failed" : "loading",
            };
          });
        }}
        onBaseTileEvent={(kind) => {
          if (kind === "tileload") setBaseTileRuntime((rt) => baseTileOnTileload(rt));
          else if (kind === "load") setBaseTileRuntime((rt) => baseTileOnLoadEvent(rt));
          else if (isCartoLayer && !cartoFallbackActive) {
            setCartoFallbackActive(true);
            setBaseTileRuntime(initialBaseTileRuntime());
          } else {
            setBaseTileRuntime((rt) => baseTileOnTileerror(rt));
          }
        }}
        onImageOverlayError={(overlayId) => {
          if (!onPinnedPreviewError || !pinnedPreviews?.length) return;
          const matched = pinnedPreviews.find((entry) => `preview:${entry.identity}` === overlayId);
          if (matched) {
            onPinnedPreviewError(matched.sceneId);
          }
        }}
        terrainEnabled={terrainEnabled && gisTerrainEffectiveVisible}
        placeLabelMode={gisPlaceLabelsEffectiveVisible ? effectivePlaceLabelMode : "off"}
        worldBoundaryEnabled={effectiveAnnotations.boundary}
        drawMode={editingVertices ? "edit" : drawMode}
        drawActive={drawDisabled ? false : (editingVertices || drawActive)}
        isVisible={isVisible}
        clearEpoch={mapClearEpoch}
        onRectDraw={onRectDraw}
        onPolygonDraw={handleCanvasPolygonDraw}
        onPointDraw={onPointDraw}
        onDrawActiveChange={(next) => {
          if (!next && editingVertices) {
            handleCancelEditVertices();
          } else if (!next) {
            setEditingVertices(false);
          }
          onDrawActiveChange(next);
        }}
        probeModeActive={geeProbeMode}
        onMapProbeClick={handleGeeMapProbeClick}
        onVectorFeatureClick={setVectorInspectorFeature}
        loadRuntime={globeRuntimeLoader}
        loadImage={globeImageLoader}
        resizeSuspended={resizeSuspended}
        focusBoundsRequest={effectiveFocusBoundsRequest}
        focusPadding={
          insarMapBinding
            ? { top: 200, bottom: 72, left: 96, right: 96 }
            : undefined
        }
        focusMaxZoom={insarMapBinding ? 11 : undefined}
        focusDurationMs={insarMapBinding ? 500 : undefined}
      />


      {(chrome !== "panel" || declutter) && <GlobeStatusOverlay status={activeGlobeStatus} />}
      {mapContextMenu && (
        <MapContextMenuOverlay
          menu={mapContextMenu}
          onClose={() => setMapContextMenu(null)}
          onCenter={(lat, lng) => {
            globeZoomControls?.centerAt(lng, lat);
          }}
        />
      )}

      {globeToggleEnabled && globeMode && globeBasemapFallback && !declutter && (
        <div role="status" data-testid="globe-basemap-fallback-hint" className="pointer-events-none absolute left-14 top-2 z-[700] max-w-[min(26rem,calc(100%-1rem))] rounded-sp-md border border-sp-line bg-sp-surface/95 px-2.5 py-1.5 text-[11px] text-sp-text-secondary shadow-overlay">
          {t("panels.map.globeGcj02FallbackHint")}
        </div>
      )}

      <MapSwipeCompareHud
        workspaceId={mapWorkspaceId}
        swipeLeftLayer={
          unifiedSwipeState.isControlled
            ? swipeLeftLayer
            : unifiedSwipeState.active && unifiedSwipeState.leftSpec && unifiedSwipeState.rightSpec
              ? unifiedSwipeState.leftSpec
              : swipeLeftLayer
        }
        swipeRightLayer={
          unifiedSwipeState.isControlled
            ? swipeRightLayer
            : unifiedSwipeState.active && unifiedSwipeState.leftSpec && unifiedSwipeState.rightSpec
              ? unifiedSwipeState.rightSpec
              : swipeRightLayer
        }
        swipePosition={unifiedSwipeState.positionPct}
        onSwipePositionChange={handleUnifiedSwipePositionChange}
        onClearSwipe={handleUnifiedClearSwipe}
        suppressExpandedStack={layersOpen && !layerManagerCollapsed}
        hasExternalTopRightToolbar={hasExternalTopRightToolbar}
      />

      {insarMapBinding && (
        <InsarMapHudAndInspector
          layer={insarMapBinding.layer}
          providerCrs={providerCrs}
          inspectMode={insarMapBinding.inspectMode}
          pixelData={insarMapBinding.pixelData}
          dinsarPixelData={insarMapBinding.dinsarPixelData}
          queryingPixel={insarMapBinding.queryingPixel}
          inspectError={insarMapBinding.inspectError}
          compareReferenceLalo={insarMapBinding.compareReferenceLalo}
          fitModel={insarMapBinding.fitModel}
          applyingFullRef={insarMapBinding.applyingFullRef}
          boundsContainerRef={containerRef}
          safeInsets={{ top: 8, right: 8, bottom: 36, left: 56 }}
          onLocateLayer={insarMapBinding.onLocateLayer}
          onToggleVisibility={insarMapBinding.onToggleVisibility}
          onChangeOpacity={insarMapBinding.onChangeOpacity}
          onChangeInspectMode={insarMapBinding.onChangeInspectMode}
          onRemoveLayer={insarMapBinding.onRemoveLayer}
          onChangeFitModel={insarMapBinding.onChangeFitModel}
          onChangeDisplayOptions={insarMapBinding.onChangeDisplayOptions}
          onSetCompareReference={insarMapBinding.onSetCompareReference}
          onApplyReferenceToFullMap={insarMapBinding.onApplyReferenceToFullMap}
          onResetReference={insarMapBinding.onResetReference}
          onCloseInspector={insarMapBinding.onCloseInspector}
        />
      )}

      {rasterLegendEntries.length > 0 && (
        <RasterColorbarLegendCard
          entries={rasterLegendEntries}
          bottomOffsetPx={Math.max(
            geeBottomDockOffsetPx,
            declutter
              ? (geodataOverlayToggleChip || topControls ? 120 : 84)
              : chrome === "panel"
                ? 136
                : 44,
          )}
        />
      )}

      {geeProbeState && (
        <div
          data-testid="gee-pixel-probe-popup"
          className={cn(
            "pointer-events-auto absolute right-3 z-[640] w-[264px] rounded-sp-card border border-sp-line bg-sp-surface/95 p-2.5 text-xs text-sp-text shadow-overlay backdrop-blur-xl flex flex-col gap-1.5",
            hasExternalTopRightToolbar ? "top-24" : "top-14"
          )}
          onPointerDown={(e) => e.stopPropagation()}
          onClick={(e) => e.stopPropagation()}
        >
          <div className="flex items-center justify-between gap-2 border-b border-sp-divider pb-1">
            <span className="font-semibold">
              {geeProbeState.result || geeProbeState.loading
                ? t("mapWorkbench.gee.probeHeading")
                : t("panels.map.probeCoordinateHeading")}
            </span>
            <button
              type="button"
              aria-label={t("mapWorkbench.gee.probeCloseAria")}
              onClick={() => setGeeProbeState(null)}
              className="h-5 w-5 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
            >
              <X className="h-3 w-3" />
            </button>
          </div>
          {Number.isFinite(geeProbeState.lon) && Number.isFinite(geeProbeState.lat) && (
            <div className="font-mono tabular-nums text-xs text-sp-text-secondary">
              {geeProbeState.lon.toFixed(5)}, {geeProbeState.lat.toFixed(5)}
            </div>
          )}
          {geeProbeState.loading && (
            <div className="text-sp-text-muted">{t("mapWorkbench.gee.probeLoading")}</div>
          )}
          {geeProbeState.error && (
            <div role="alert" className="text-sp-danger-text">{geeProbeState.error}</div>
          )}
          {geeProbeState.result && (
            <div className="flex flex-col gap-1">
              {Object.keys(geeProbeState.result.values).length === 0 ? (
                <div className="text-sp-text-muted">{t("mapWorkbench.gee.probeEmptyValues")}</div>
              ) : (
                Object.entries(geeProbeState.result.values).map(([band, val]) => (
                  <div key={band} className="flex items-center justify-between font-mono tabular-nums">
                    <span className="text-sp-text-secondary">{band}</span>
                    <span className="font-semibold text-sp-text">
                      {formatPixelProbeMetricValue(band, val, geeProbeState.result?.unit)}
                    </span>
                  </div>
                ))
              )}
              <div className="flex flex-col gap-0.5 pt-1 border-t border-sp-divider text-xs text-sp-text-muted">
                <span className="font-mono truncate" title={geeProbeState.result.dataset_id}>
                  {geeProbeState.result.dataset_id}
                </span>
                {geeProbeState.result.qa_mask_method && (
                  <span
                    data-testid="gee-pixel-probe-mask"
                    className="truncate"
                    title={geeProbeState.result.qa_mask_method}
                  >
                    {t("mapWorkbench.gee.probeMaskLabel")}: {geeProbeState.result.qa_mask_method}
                  </span>
                )}
              </div>
            </div>
          )}
          {!geeProbeState.result && !geeProbeState.loading && (geeProbeState.localLayers?.length ?? 0) > 0 && (
            <div data-testid="probe-local-layers" className="flex flex-col gap-1 border-t border-sp-divider pt-1">
              <span className="text-xs font-medium text-sp-text-muted">
                {t("panels.map.probeActiveLayersLabel")}
              </span>
              {geeProbeState.localLayers!.slice(0, 4).map((item) => (
                <div key={item.id} className="flex items-center justify-between gap-2 text-xs">
                  <span className="truncate text-sp-text" title={item.title}>{item.title}</span>
                  {item.min !== undefined && item.max !== undefined && (
                    <span className="shrink-0 font-mono tabular-nums text-sp-text-muted">
                      {item.min.toFixed(1)}–{item.max.toFixed(1)}
                      {item.unit ? ` ${item.unit}` : ""}
                    </span>
                  )}
                </div>
              ))}
            </div>
          )}
          {!geeProbeState.result && !geeProbeState.loading && (geeProbeState.queriedFeatures?.length ?? 0) > 0 && (
            <div data-testid="probe-queried-features" className="flex flex-col gap-0.5 border-t border-sp-divider pt-1 max-h-[120px] overflow-y-auto">
              {Object.entries(geeProbeState.queriedFeatures![0].properties ?? {})
                .filter(([k]) => !k.startsWith("__"))
                .slice(0, 6)
                .map(([k, v]) => (
                  <div key={k} className="flex items-center justify-between gap-2 text-xs">
                    <span className="truncate text-sp-text-secondary">{k}</span>
                    <span className="truncate font-mono tabular-nums text-sp-text">{formatPropertyValue(v)}</span>
                  </div>
                ))}
            </div>
          )}
        </div>
      )}

      {!geeProbeState && vectorInspectorFeature && (
        <VectorFeatureInspectorPopover
          feature={vectorInspectorFeature}
          onClose={() => setVectorInspectorFeature(null)}
          onSetFeatureAsAoi={drawDisabled ? undefined : handleSetVectorFeatureAsAoi}
          escapeDisabled={!isVisible || layersOpen || legendOpen || Boolean(activeStackScenes) || Boolean(mapContextMenu)}
        />
      )}

      <BoundedSceneTooltip
        containerRef={containerRef}
        state={disableSceneHoverCard || drawActive ? null : sceneTooltip}
        heading={orbitLabels?.heading}
        popupTitleMode={popupTitleMode}
        hideDownloadEntry={hideDownloadEntry}
        stackSize={
          sceneTooltip
            ? (stackSizeFor?.(sceneTooltip.scene.scene_id) ??
               (() => {
                 const count = visibleStackScenesFor(sceneTooltip.scene.scene_id).length;
                 return count >= 2 ? count : undefined;
               })())
            : undefined
        }
      />
      <BoundedAoiTooltip
        containerRef={containerRef}
        state={drawActive || editingVertices || sceneTooltip ? null : aoiTooltip}
        name={aoiName}
        kind={aoiKind}
        areaKm2={aoiAreaKm2}
      />

      {!declutter && chrome !== "panel" && !globeMode && <MapProviderStatusOverlay status={mapStatus} chrome={chrome} declutter={declutter} />}

      {((chrome === "panel" && footprintCount > 0 && !declutter) || Boolean(activeStackScenes)) && (
        <div
          data-testid="map-stack-overlay-container"
          className={cn(
            "pointer-events-none absolute bottom-3 overflow-hidden z-[550] flex flex-col items-start gap-2",
            declutter
              ? cn("left-14", hasExternalTopRightToolbar ? "top-24" : stackPopoverTopClass, declutterStackWidthClass)
              : chrome === "panel"
                ? cn(
                    "left-3 w-[min(360px,calc(100%-4.75rem))]",
                    geodataOverlayToggleChip ? "top-14" : topOverlayOffsetClass,
                  )
                : "left-16 top-[4.25rem] w-[min(360px,calc(100%-4.75rem))]",
          )}
          style={wrappedDockTopPx !== null ? { top: `${wrappedDockTopPx}px` } : undefined}
        >
          {chrome === "panel" && footprintCount > 0 && !declutter && (
            <div className="pointer-events-auto shrink-0 max-w-full rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-1 text-[12px] text-sp-text-muted shadow-overlay select-none">
              {t("panels.map.footprintHoverHint")}
            </div>
          )}
          {activeStackScenes && (() => {
            const isSarStack = activeStackScenes.every((s) => isSarTrackScene(s));
            return (
            <div
              ref={stackPopoverRef}
              role="dialog"
              aria-label={t(isSarStack ? "panels.map.sameTrackList" : "panels.map.overlappingScenesList")}
              className="pointer-events-auto flex flex-col min-h-0 max-h-full rounded-sp-md border border-sp-line bg-sp-surface shadow-overlay overflow-hidden w-full max-w-full min-w-0"
            >
              <div className="flex shrink-0 items-center justify-between px-3 py-2 border-b border-sp-line bg-sp-surface-muted select-none">
                <span className="text-[13px] font-semibold text-sp-text">
                  {t(
                    isSarStack ? "panels.map.sameTrackStack" : "panels.map.overlappingScenesStack",
                    { scenes: activeStackScenes.length },
                  )}
                </span>
                <button
                  type="button"
                  onClick={() => {
                    setLocalHoveredSceneId(null);
                    setActiveStackScenes(null);
                  }}
                  aria-label={t("panels.map.close")}
                  title={t("panels.map.close")}
                  className="w-5 h-5 flex items-center justify-center rounded-sp-sm text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover transition-colors cursor-pointer"
                >
                  <X className="w-3.5 h-3.5" />
                </button>
              </div>
              <div
                className="min-h-0 flex-1 max-h-[220px] overflow-y-auto"
                onMouseLeave={() => setLocalHoveredSceneId(null)}
              >
                {activeStackScenes.map((item) => {
                  const itemKey = sceneIdentity(item);
                  const isItemSelected = itemKey === selectedSceneId;
                  const fallbackHovered = itemKey === effectiveHoveredSceneId;
                  const dateStr = item.acquisition_datetime?.slice(0, 10) || "-";
                  const hasOrbitDir = Boolean(item.orbit_direction?.trim());
                  const orbitDir = hasOrbitDir ? formatOrbitDirection(item.orbit_direction) : "";
                  const stackShortTag = describeSceneStack(item).shortTag;
                  const rawCloud = extractCloudCover(item);
                  return (
                    <StackPopoverItemRow
                      key={item.scene_id}
                      itemKey={itemKey}
                      isItemSelected={isItemSelected}
                      fallbackHovered={fallbackHovered}
                      hoverStore={hoverStore}
                      onHover={setLocalHoveredSceneId}
                      onSelect={() => {
                        setLocalHoveredSceneId(null);
                        onSceneSelectRef.current?.(itemKey);
                      }}
                      title={sceneListLabel(item)}
                      dateStr={dateStr}
                      hasOrbitDir={hasOrbitDir}
                      orbitDir={orbitDir}
                      stackShortTag={stackShortTag}
                      rawCloud={rawCloud}
                      displayName={truncateMiddle(sceneListLabel(item), 24)}
                      cloudLabel={rawCloud !== null ? t("panels.map.cloudPctShort", { cloud: rawCloud.toFixed(0) }) : null}
                      selectedBadge={t("panels.map.selectedBadge")}
                    />
                  );
                })}
              </div>
            </div>
            );
          })()}
        </div>
      )}

      {!declutter && showTileStatusOverlay && previewTileStatus && (
        <div
          data-catalog-tile-preview-status={previewTileStatus}
          role={previewTileStatus === "failed" ? "alert" : "status"}
          className={cn(
            "pointer-events-none absolute bottom-[6.75rem] left-3 z-[530] max-w-[min(28rem,calc(100%-1.5rem))] rounded-lg border px-3 py-2 text-xs shadow-lg backdrop-blur-xl",
            previewTileStatus === "failed"
              ? "border-destructive/40 bg-background/92 text-destructive"
              : "border-border/70 bg-background/86 text-foreground",
          )}
        >
          {previewTileStatus === "ready"
            ? t("panels.map.previewTilesReady", { layer: previewTileLayer?.statusLabel ?? t("panels.map.trueColorTiles") })
            : previewTileStatus === "failed"
              ? t("panels.map.previewTilesFailed", { layer: previewTileLayer?.statusLabel ?? t("panels.map.trueColorTiles") })
              : t("panels.map.previewTilesLoading", { layer: previewTileLayer?.statusLabel ?? t("panels.map.trueColorTiles") })}
        </div>
      )}

      {(chrome === "default" || declutter) && (
        <MapToolbar
          drawMode={drawMode}
          drawActive={!drawDisabled && drawActive}
          drawDisabled={drawDisabled}
          globeMode={globeMode}
          globeToggleEnabled={globeToggleEnabled}
          onToggleGlobe={() => {
            if (drawActive) onDrawActiveChange(false);
            aoiRingBeforeEditRef.current = null;
            vertexEditDirtyRef.current = false;
            setEditingVertices(false);
            setMapContextMenu(null);
            setGlobeMode((current) => !current);
          }}
          layersOpen={layersOpen}
          onDrawModeChange={onDrawModeChange}
          onDrawActiveChange={onDrawActiveChange}
          onClearLayers={clearMapLayers}
          onToggleLayers={toggleLayers}
          onZoomIn={() => globeZoomControls?.zoomIn()}
          onZoomOut={() => globeZoomControls?.zoomOut()}
          declutter={declutter}
        />
      )}

      {editingVertices && !drawDisabled && (
        <div
          role="toolbar"
          data-testid="aoi-vertex-edit-bar"
          aria-label={t("panels.map.editAoiVertices")}
          className="pointer-events-auto absolute bottom-12 left-1/2 z-[760] flex max-w-[calc(100%-1.5rem)] -translate-x-1/2 items-center gap-2 rounded-full border border-sp-line bg-sp-surface/95 px-3 py-1.5 text-xs text-sp-text shadow-overlay backdrop-blur-xl"
        >
          <PencilRuler className="h-3.5 w-3.5 shrink-0 text-sp-accent" />
          <span className="min-w-0 truncate font-medium text-sp-text-secondary">
            {t("panels.map.editingAoiVerticesHint")}
          </span>
          <button
            type="button"
            data-testid="aoi-vertex-edit-done-btn"
            onClick={handleFinishEditVertices}
            className="inline-flex h-6 shrink-0 items-center rounded-full bg-sp-accent-fill px-2.5 text-xs font-semibold text-sp-accent-ink hover:opacity-90 cursor-pointer"
          >
            {t("panels.map.finishEditVertices")}
          </button>
          <button
            type="button"
            data-testid="aoi-vertex-edit-cancel-btn"
            onClick={handleCancelEditVertices}
            className="inline-flex h-6 shrink-0 items-center rounded-full border border-sp-line bg-sp-surface px-2.5 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            {t("panels.map.cancelEditVertices")}
          </button>
        </div>
      )}

      {chrome === "panel" && !declutter && geodataOverlayToggleChip && (
        <div className="pointer-events-auto absolute left-14 top-3 z-[500] flex max-w-[calc(100%-4.75rem)] items-center gap-1.5 overflow-hidden">
          {geodataOverlayToggleChip}
        </div>
      )}

      {chrome === "panel" && !declutter && (
        <div
          className="pointer-events-auto absolute left-3 top-3 z-[760] flex flex-col gap-1 bg-sp-surface rounded-sp-md shadow-overlay border border-sp-line p-1"
          onPointerDown={(event) => event.stopPropagation()}
          onClick={(event) => event.stopPropagation()}
        >
          <button
            type="button"
            title={t("panels.map.zoomIn")}
            aria-label={t("panels.map.zoomIn")}
            disabled={!globeZoomControls}
            onClick={() => globeZoomControls?.zoomIn()}
            className="w-8 h-8 rounded-sp-sm flex items-center justify-center text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover cursor-pointer transition-colors"
          >
            <Plus className="w-4 h-4" />
          </button>
          <button
            type="button"
            title={t("panels.map.zoomOut")}
            aria-label={t("panels.map.zoomOut")}
            disabled={!globeZoomControls}
            onClick={() => globeZoomControls?.zoomOut()}
            className="w-8 h-8 rounded-sp-sm flex items-center justify-center text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover cursor-pointer transition-colors"
          >
            <Minus className="w-4 h-4" />
          </button>
          <button
            type="button"
            title={t("panels.map.switchBasemap")}
            aria-label={t("panels.map.switchBasemap")}
            aria-pressed={layersOpen}
            onClick={toggleLayers}
            className={cn(
              "w-8 h-8 rounded-sp-sm flex items-center justify-center text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover cursor-pointer transition-colors",
              layersOpen && "bg-sp-hover text-sp-text"
            )}
          >
            <Layers className="w-4 h-4" />
          </button>
        </div>
      )}

      {chrome === "panel" && !declutter && (
        <div
          data-testid="map-bottom-left-dock"
          className="pointer-events-none absolute bottom-11 left-3 z-[500] flex max-w-[calc(100%-1.5rem)] flex-col items-start gap-1.5 rounded-sp-md border border-sp-line bg-sp-surface px-3 py-1 text-xs text-sp-text-secondary shadow-overlay select-none"
        >
          {!globeMode && <MapProviderStatusOverlay status={mapStatus} chrome={chrome} declutter={declutter} embedded />}
          <span className="inline-flex items-center gap-1.5 shrink-0">
            <span className="w-2 h-2 rounded-full" style={{ background: MAP_ASC_COLOR }} />
            <span>{t("panels.map.ascending")}</span>
          </span>
          <span className="inline-flex items-center gap-1.5 shrink-0">
            <span className="w-2 h-2 rounded-full" style={{ background: MAP_DESC_COLOR }} />
            <span>{t("panels.map.descending")}</span>
          </span>
          {Boolean((aoiBbox || aoiGeometry) && aoiName) && (
            <span className="inline-flex items-center gap-1 shrink-0 truncate max-w-[12rem]" title={aoiName}>
              <SquareDashed className="w-3.5 h-3.5 text-sp-text shrink-0" />
              <span className="truncate">{aoiName}</span>
            </span>
          )}
        </div>
      )}

      {declutter ? (
        (!hideDefaultLegend && declutterLegendItems.length > 0) || topControls || geodataOverlayToggleChip || mapStatus !== "external_tiles_ready" || (globeMode && globeBasemapFallback) ? (
          <div
            ref={topRightDockRef}
            data-testid="map-bottom-left-dock"
            className={cn(
              "pointer-events-auto absolute bottom-11 left-3 z-[760] flex max-w-[calc(100%-4.25rem)] flex-col-reverse items-start gap-1.5",
            )}
          >
            {!hideDefaultLegend && declutterLegendItems.length > 0 && (
              <div
                ref={legendPopoverRef}
                data-testid="map-dock-legend"
                data-legend-state={legendOpen ? "open" : "closed"}
                onPointerDown={(e) => e.stopPropagation()}
                onClick={(e) => e.stopPropagation()}
                style={
                  {
                    "--sp-dock-closed-w": `${dockMetrics.closedW}px`,
                    "--sp-dock-open-w": `${dockMetrics.openW}px`,
                    "--sp-dock-open-h": `${dockMetrics.openH}px`,
                  } as React.CSSProperties
                }
                className={cn(
                  "sp-dock-legend sp-dock-legend--up select-none pointer-events-auto",
                  legendOpen && "is-open",
                )}
              >
                <button
                  ref={legendButtonRef}
                  type="button"
                  data-testid="map-dock-legend-toggle"
                  title={t("panels.map.legend")}
                  aria-label={t("panels.map.legend")}
                  aria-expanded={legendOpen}
                  onClick={(e) => {
                    e.stopPropagation();
                    toggleLegend();
                  }}
                  className={cn(
                    "sp-dock-trigger flex h-7 shrink-0 w-full items-center justify-between gap-2.5 px-2.5 text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer select-none outline-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                    legendOpen && "text-sp-text font-medium",
                  )}
                >
                  <span ref={legendTriggerLeftRef} className="flex items-center gap-1.5 min-w-0">
                    <ListTree className="w-3.5 h-3.5 shrink-0" />
                    <span className="whitespace-nowrap">{t("panels.map.legend")}</span>
                    <span className="sp-dock-dots mr-1" aria-hidden="true">
                      {declutterLegendItems.map((item) => (
                        <Fragment key={`dot-${item.key}`}>{item.dot}</Fragment>
                      ))}
                    </span>
                  </span>
                  <span className="sp-dock-toggle-wrap shrink-0" aria-hidden="true">
                    <span className="sp-dock-toggle-bg" />
                    <ChevronDown className="sp-dock-chevron w-3.5 h-3.5" />
                  </span>
                </button>

                <div
                  className="sp-dock-grid-wrap"
                  aria-hidden={!legendOpen}
                >
                  <div className="sp-dock-grid-inner">
                    {(() => {
                      const primaryItems = declutterLegendItems.filter((item) => item.section === "primary");
                      const multiSourceItems = declutterLegendItems.filter((item) => item.section === "multisource");
                      const hasSplitSections = primaryItems.length > 0 && multiSourceItems.length > 0;
                      if (!hasSplitSections) {
                        return (
                          <div
                            ref={legendGridContentRef}
                            data-testid="map-dock-legend-grid"
                            className={cn(
                              "grid gap-x-3 gap-y-1 px-2.5 pb-2 pt-1.5 text-xs w-max border-t border-sp-divider",
                              declutterLegendItems.length === 1
                                ? "grid-cols-[max-content]"
                                : "grid-cols-[max-content_max-content]"
                            )}
                          >
                            {declutterLegendItems.map((item, idx) => (
                              <div
                                key={item.key}
                                className="sp-dock-item"
                                style={{ "--sp-dock-idx": idx } as React.CSSProperties}
                                title={item.label}
                              >
                                <span className="sp-dock-item-bg" />
                                <span className="relative z-10 flex items-center gap-2 min-w-0">
                                  {item.dot}
                                  <span className="whitespace-nowrap text-sp-text">{item.label}</span>
                                </span>
                              </div>
                            ))}
                          </div>
                        );
                      }
                      return (
                        <div
                          ref={legendGridContentRef}
                          data-testid="map-dock-legend-grid"
                          className="flex flex-col gap-1.5 px-2.5 pb-2 pt-1.5 text-xs w-max border-t border-sp-divider"
                        >
                          <div
                            data-testid="map-dock-legend-primary-section"
                            className={cn(
                              "grid gap-x-3 gap-y-1",
                              primaryItems.length === 1
                                ? "grid-cols-[max-content]"
                                : "grid-cols-[max-content_max-content]"
                            )}
                          >
                            {primaryItems.map((item, idx) => (
                              <div
                                key={item.key}
                                className="sp-dock-item"
                                style={{ "--sp-dock-idx": idx } as React.CSSProperties}
                                title={item.label}
                              >
                                <span className="sp-dock-item-bg" />
                                <span className="relative z-10 flex items-center gap-2 min-w-0">
                                  {item.dot}
                                  <span className="whitespace-nowrap text-sp-text">{item.label}</span>
                                </span>
                              </div>
                            ))}
                          </div>
                          <div
                            data-testid="map-dock-legend-multisource-divider"
                            className="border-t border-sp-divider"
                            aria-hidden="true"
                          />
                          <div
                            data-testid="map-dock-legend-multisource-section"
                            className="grid grid-cols-[max-content] gap-y-1"
                          >
                            {multiSourceItems.map((item, idx) => (
                              <div
                                key={item.key}
                                className="sp-dock-item"
                                style={{ "--sp-dock-idx": primaryItems.length + idx } as React.CSSProperties}
                                title={item.label}
                              >
                                <span className="sp-dock-item-bg" />
                                <span className="relative z-10 flex items-center gap-2 min-w-0">
                                  {item.dot}
                                  <span className="whitespace-nowrap text-sp-text">{item.label}</span>
                                </span>
                              </div>
                            ))}
                          </div>
                        </div>
                      );
                    })()}
                  </div>
                </div>
              </div>
            )}
            {!globeMode && <MapProviderStatusOverlay status={mapStatus} chrome={chrome} declutter={declutter} embedded />}
            {globeMode && globeBasemapFallback && (
              <div role="status" data-testid="globe-basemap-fallback-hint" className="pointer-events-none max-w-[min(26rem,calc(100vw-1.5rem))] rounded-sp-md border border-sp-line bg-sp-surface/95 px-2.5 py-1.5 text-[11px] text-sp-text-secondary shadow-overlay">
                {t("panels.map.globeGcj02FallbackHint")}
              </div>
            )}
            {geodataOverlayToggleChip}
            {topControls}
          </div>
        ) : null
      ) : chrome === "default" ? (
        <div className="pointer-events-none absolute left-1/2 top-3 z-[500] w-max max-w-[calc(100%-5rem)] -translate-x-1/2 overflow-hidden rounded-sp-sm border border-sp-line bg-sp-surface/95 px-2.5 py-1.5 text-[11px] text-sp-text shadow-overlay">
          <div className="flex min-w-0 flex-nowrap items-center justify-start gap-2 whitespace-nowrap">
            <span className="inline-flex shrink-0 items-center gap-1.5 font-medium">
              <MapPinned className="h-4 w-4 text-primary" />
              <span className="shrink-0">{drawActive ? t("panels.map.drawingAoi") : t("panels.map.mapWorkspace")}</span>
            </span>
            {geodataOverlayToggleChip}
            {aoiOverlayRendered && (
              <span className="hidden shrink-0 items-center gap-1 text-sp-text md:inline-flex">
                <span className="h-2.5 w-2.5 rounded-full bg-white ring-[1.5px] ring-[#0f172a] shrink-0" />
                {t("panels.map.legendAoiBoundary")}
              </span>
            )}
            {renderedDemEnvelopeBbox && (
              <span className="hidden shrink-0 items-center gap-1 text-amber-700 md:inline-flex dark:text-amber-300">
                <span className="h-2.5 w-2.5 rounded-full bg-amber-500 ring-1 ring-amber-700/60" />
                {t("panels.map.legendDemExtent")}
              </span>
            )}
            {renderedXyzTileCoverageBbox && gisEffectiveVisible("xyz:tile-coverage-extent") && (
              <span
                data-testid="legend-xyz-tile-coverage-extent"
                className="hidden shrink-0 items-center gap-1 text-cyan-600 md:inline-flex dark:text-cyan-300"
              >
                <span
                  className="h-2 w-2 rounded-full shrink-0"
                  style={{ background: MAP_GENERAL_FOOTPRINT_COLOR }}
                />
                {t("panels.map.legendXyzTileCoverageExtent")}
              </span>
            )}
            <button
              type="button"
              disabled={isKmlCopyDisabled}
              className={cn(
                "pointer-events-auto min-w-0 max-w-[14rem] sm:max-w-none flex-1 truncate rounded-md px-3 py-1.5 text-left font-mono text-[12px] text-foreground tabular-nums transition-colors",
                !isKmlCopyDisabled
                  ? "hover:bg-white/70 hover:text-primary dark:hover:bg-white/10 cursor-pointer"
                  : "opacity-60 cursor-default",
              )}
              onClick={copyFitBbox}
              title={
                isKmlCopyDisabled
                  ? t("panels.map.noWorkspaceAoi")
                  : aoiKmlPolygons.length > 0
                  ? t("panels.map.copyAoiKml")
                  : t("panels.map.copyAoiBboxKml")
              }
            >
              {bboxCopied ? t("panels.map.kmlCopied") : displaySummaryLabel}
            </button>
            {footprintCount > 0 && hasOrbitDirection && (
              <>
                <span className="hidden shrink-0 items-center gap-1 md:inline-flex">
                  <span className="h-2 w-2 rounded-full" style={{ background: MAP_ASC_COLOR }} />
                  {orbitLabels?.ascending ?? t("panels.map.ascending")}
                </span>
                <span className="hidden shrink-0 items-center gap-1 md:inline-flex">
                  <span className="h-2 w-2 rounded-full" style={{ background: MAP_DESC_COLOR }} />
                  {orbitLabels?.descending ?? t("panels.map.descending")}
                </span>
                <span className="hidden shrink-0 items-center gap-1 md:inline-flex">
                  <span
                    className="h-2 w-2 rounded-full"
                    style={{ background: MAP_GENERAL_FOOTPRINT_COLOR }}
                  />
                  {orbitLabels?.unknown ?? t("panels.map.unknown")}
                </span>
              </>
            )}
          </div>
        </div>
      ) : null}

      {globeMode && (
        <div data-testid="globe-camera-dock" className="pointer-events-auto absolute right-3 bottom-16 z-[530] flex flex-col items-center gap-2">
          {show3dCompass && (
            <GlobeCompassButton
              needleRef={compassNeedleRef}
              initialBearing={lastBearingRef.current}
              onResetNorth={() => globeZoomControls?.resetNorth()}
              testId="camera-dock-compass"
            />
          )}
          <div className="flex flex-col items-center rounded-full border border-sp-line bg-sp-surface p-0.5 shadow-overlay">
            <button
              type="button"
              data-testid="camera-dock-tilt"
              title={t((globeStatus?.pitch ?? 0) > 5 ? "panels.map.topDownView" : "panels.map.toggle3dView")}
              aria-label={t((globeStatus?.pitch ?? 0) > 5 ? "panels.map.topDownView" : "panels.map.toggle3dView")}
              aria-pressed={(globeStatus?.pitch ?? 0) > 5}
              onClick={() => globeZoomControls?.togglePitch()}
              className={cn(
                "flex h-8 w-8 items-center justify-center rounded-full text-[11px] font-semibold transition-colors cursor-pointer",
                (globeStatus?.pitch ?? 0) > 5 ? "bg-sp-selected text-sp-text" : "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
              )}
            >
              <svg data-testid="tilt-perspective-icon" viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <path d="m3 9 9-5 9 5-9 5-9-5Z" />
                <path d="m3 14 9 5 9-5" />
                <path d="M12 14v5" />
              </svg>
            </button>
            <div className="mx-1 h-px w-5 bg-sp-line" role="separator" />
            <button
              type="button"
              data-testid="camera-dock-terrain"
              title={t("panels.map.terrain3d")}
              aria-label={t("panels.map.terrain3d")}
              aria-pressed={terrainEnabled}
              onClick={() => {
                const next = !terrainEnabled;
                setTerrainEnabled(next);
                unifiedMapLayerStore.setLayerVisibility(mapWorkspaceId, "system:terrain", next);
              }}
              className={cn(
                "flex h-8 w-8 items-center justify-center rounded-full transition-colors cursor-pointer",
                terrainEnabled ? "bg-sp-selected text-sp-text" : "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
              )}
            >
              <Mountain className="h-4 w-4" />
            </button>
          </div>
        </div>
      )}

      <div
        ref={attributionRef}
        onMouseEnter={() => setAttributionHovered(true)}
        onMouseLeave={() => setAttributionHovered(false)}
        className="pointer-events-auto absolute right-3 bottom-3 z-[520] flex max-w-[calc(100%-1.5rem)] items-center justify-end gap-2 select-none"
      >
        <div className="pointer-events-auto flex min-w-0 items-center gap-2">
          <GlobeMetricScaleBar status={activeGlobeStatus} />
          {attributionOpen && (
            <div
              className={cn(
                MAP_CHIP_BASE_CLASS,
                "sp-popover-blur-in origin-right flex min-w-0 max-w-[28rem] flex-wrap items-center gap-x-1 gap-y-0.5 text-[11px] select-none",
              )}
              title={attributionCreditsText}
            >
              <a
                href="https://maplibre.org/"
                target="_blank"
                rel="noopener noreferrer"
                className="shrink-0 text-sp-text hover:underline cursor-pointer"
                onClick={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  void openExternalUrl("https://maplibre.org/");
                }}
              >
                MapLibre
              </a>
                {attributionLinks.map((link) => (
                  <Fragment key={link.url}>
                    <span aria-hidden="true">·</span>
                    <a
                      href={link.url}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="whitespace-nowrap text-sp-text-secondary hover:text-sp-text hover:underline cursor-pointer"
                      onClick={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        void openExternalUrl(link.url);
                      }}
                    >
                      {link.label}
                    </a>
                  </Fragment>
                ))}
              </div>
            )}
          </div>
          <button
            ref={attributionButtonRef}
            type="button"
            title={t("panels.map.mapAttribution")}
            aria-label={t("panels.map.mapAttribution")}
            aria-expanded={attributionOpen}
            onClick={(e) => {
              e.stopPropagation();
              setAttributionOpen((prev) => !prev);
            }}
            className={cn(
              MAP_CHIP_ICON_CLASS,
              "pointer-events-auto cursor-pointer transition-colors duration-fast ease-sp hover:text-sp-text hover:bg-sp-surface",
              attributionOpen && "bg-sp-surface text-sp-text",
            )}
          >
            <Info className="w-4 h-4" />
          </button>
        </div>

      {layersOpen && !layerManagerCollapsed && !geeProbeMode && !editingVertices && (
        <div
          ref={layerBackdropRef}
          data-testid="map-layers-backdrop"
          className="pointer-events-auto absolute inset-0 z-[640]"
          style={{ zIndex: 640 }}
          onPointerDown={(event) => {
            event.preventDefault();
            event.stopPropagation();
          }}
          onPointerUp={(event) => event.stopPropagation()}
          onMouseDown={(event) => event.stopPropagation()}
          onMouseUp={(event) => event.stopPropagation()}
          onMouseMove={(event) => event.stopPropagation()}
          onWheel={(event) => event.stopPropagation()}
          onClick={(event) => {
            event.preventDefault();
            event.stopPropagation();
            setLayersOpen(false);
          }}
          onDoubleClick={(event) => event.stopPropagation()}
          onContextMenu={(event) => event.stopPropagation()}
        />
      )}

      {layersOpen && (
        <div
          data-testid="map-layers-popover"
          className="pointer-events-none absolute inset-0 z-[790]"
        >
          <GisLayerManagerPanel
            workspaceId={mapWorkspaceId}
            extraHeaderActions={layerManagerExtraHeaderActions}
            swipeSupported={true}
            hasColorbarLegend={rasterLegendEntries.length > 0}
            canEditAoi={canEditAoi && !drawDisabled}
            editingVertices={editingVertices}
            onToggleEditVertices={handleToggleEditVertices}
            collapsed={layerManagerCollapsed}
            onCollapsedChange={setLayerManagerCollapsed}
            boundsContainerRef={containerRef}
            safeInsets={{ top: 8, right: 8, bottom: 36, left: 56 }}
            surfaceRef={layerPanelRef}
            defaultAnchor={chrome === "panel" && !declutter ? "top-right" : "top-left"}
            insets={
              chrome === "panel" && !declutter
                ? isShortHeight
                  ? { top: 56, right: 64, bottom: 12, left: 12 }
                  : { top: 132, right: 12, bottom: 12, left: 12 }
                : {
                    top: wrappedDockTopPx ?? (declutter ? 56 : 68),
                    left: declutter ? 56 : 64,
                    right: 12,
                    bottom: 12,
                  }
            }
            floatingClassName="sp-popover-blur-in"
            floatingStyle={
              wrappedDockTopPx !== null
                ? {
                    maxHeight:
                      rasterLegendEntries.length > 0
                        ? `min(56vh, calc(100% - ${Math.max(wrappedDockTopPx + 56, 216)}px))`
                        : `calc(100% - ${wrappedDockTopPx + 56}px)`,
                  }
                : undefined
            }
            footerSummary={{
              basemapLabel: MAP_LAYERS[effectiveLayerKey]?.label ?? effectiveLayerKey,
              labelsLabel: t(
                effectivePlaceLabelMode === "off"
                  ? "panels.map.basemapLabelsNone"
                  : effectivePlaceLabelMode === "image"
                    ? "panels.map.basemapLabelsImage"
                    : effectivePlaceLabelMode === "vector"
                      ? "panels.map.basemapLabelsVector"
                      : "panels.map.basemapLabelsTerrain",
              ),
            }}
            footer={
          <div className="space-y-2 px-2.5 py-2">
            <div className="space-y-1">
              <span className="block text-[10px] font-medium uppercase tracking-wide text-sp-text-muted">
                {t("panels.map.basemap")}
              </span>
              <div className="grid grid-cols-2 gap-1" role="radiogroup" aria-label={t("panels.map.basemap")}>
              {MAP_PROVIDERS.map((provider) => {
                const item = MAP_LAYERS[provider.key];
                const active = provider.key === effectiveLayerKey;
                const locked =
                  provider.production_available !== true
                  || !provider.enabled_in_preview
                  || (provider.requires_token && !hasTiandituToken);
                const description = provider.requires_token && !hasTiandituToken
                  ? t("panels.map.tokenRequired")
                  : !provider.enabled_in_preview
                    ? t("panels.map.previewDisabled")
                    : item.desc;
                const tooltipText = item.category
                  ? `${item.label} · ${description}（${item.category}）`
                  : `${item.label} · ${description}`;
                return (
                  <button
                    key={provider.key}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    title={tooltipText}
                    disabled={locked}
                    onClick={(event) => {
                      event.preventDefault();
                      event.stopPropagation();
                      if (locked || active) return;
                      if (placeLabelMode !== "off") {
                        const prevRecommended = recommendedPlaceLabelModeForBasemap(effectiveLayerKey);
                        const nextRecommended = recommendedPlaceLabelModeForBasemap(provider.key);
                        if (
                          nextRecommended !== prevRecommended &&
                          (placeLabelMode === prevRecommended ||
                            (nextRecommended !== "image" && placeLabelMode === "image"))
                        ) {
                          setPlaceLabelMode(nextRecommended);
                        }
                      }
                      window.requestAnimationFrame(() => onLayerChange(provider.key));
                    }}
                    className={cn(
                      "flex h-7 w-full min-w-0 items-center justify-center rounded-sp-sm px-1.5 text-xs transition-colors cursor-pointer",
                      active
                        ? "bg-sp-accent-fill font-medium text-sp-accent-ink"
                        : "border border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                      locked && "opacity-50",
                    )}
                  >
                    <span className="truncate">{item.label}</span>
                  </button>
                );
              })}
            </div>
            </div>
            <div className="space-y-1">
              <span className="block text-[10px] font-medium uppercase tracking-wide text-sp-text-muted">
                {t("panels.map.placeLabels")}
              </span>
              <div
                data-testid="gis-place-labels-control"
                role="radiogroup"
                aria-label={t("panels.map.placeLabels")}
                className={cn(
                  "eo-segmented-track !flex w-full gap-0.5",
                  effectiveLayerKey === "googleHybrid" && "opacity-60",
                )}
              >
                {PLACE_LABEL_OPTIONS.map(({ mode, labelKey }) => {
                  const selected = placeLabelMode === mode;
                  const active = selected && effectiveLayerKey !== "googleHybrid" && hasTiandituToken;
                  return (
                    <button
                      key={mode}
                      type="button"
                      role="radio"
                      aria-checked={selected}
                      data-testid={`gis-place-labels-option-${mode}`}
                      data-active={active ? "true" : "false"}
                      aria-label={t(labelKey)}
                      disabled={effectiveLayerKey === "googleHybrid" || !hasTiandituToken}
                      title={t(labelKey)}
                      onClick={() => setPlaceLabelMode(mode)}
                      className={cn(
                        "eo-segmented-pill flex-1 min-w-0 justify-center !h-6 !px-1 text-[11px] disabled:cursor-default",
                        active && "eo-segmented-pill-active",
                      )}
                    >
                      {t(labelKey)}
                    </button>
                  );
                })}
              </div>
              {hasTiandituToken && (
                <button
                  type="button"
                  role="switch"
                  disabled={effectiveLayerKey === "googleHybrid"}
                  aria-checked={effectiveAnnotations.boundary}
                  data-testid="gis-world-boundary-toggle"
                  data-active={effectiveAnnotations.boundary ? "true" : "false"}
                  onClick={() => setWorldBoundaryEnabled(!worldBoundaryEnabled)}
                  className={cn(
                    "mt-1.5 flex h-7 w-full items-center justify-between gap-2 rounded-sp-sm border px-2 text-xs transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-default",
                    effectiveAnnotations.boundary
                      ? "border-sp-accent-fill bg-sp-accent-fill font-medium text-sp-accent-ink"
                      : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                  )}
                >
                  <span className="truncate">{t("panels.map.annotationLabelTiandituWorldBoundary")}</span>
                  <span className="shrink-0 text-[11px] opacity-85">
                    {effectiveAnnotations.boundary
                      ? t("panels.map.annotationShown")
                      : t("panels.map.annotationHidden")}
                  </span>
                </button>
              )}
            </div>
            <div className="border-t border-sp-line/70" aria-hidden="true" />
            <div className="flex flex-col gap-1">
              {hasLocalPmTilesSupport && (
                <button
                  type="button"
                  data-testid="map-load-local-pmtiles-btn"
                  onClick={(event) => {
                    event.preventDefault();
                    event.stopPropagation();
                    void handlePickLocalPmTiles();
                  }}
                  className="flex w-full items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2 py-1.5 text-left text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer transition-colors"
                >
                  <span>{t("panels.map.loadLocalPmTiles")}</span>
                  <FolderOpen className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" />
                </button>
              )}
              <button
                type="button"
                data-testid="map-open-tile-download-workbench-btn"
                onClick={(event) => {
                  event.preventDefault();
                  event.stopPropagation();
                  const resolvedCurrentKey =
                    PROVIDER_TO_XYZ_DOWNLOAD_SOURCE[effectiveLayerKey] ?? "arcgis_satellite";
                  setLayersOpen(false);
                  onOpenTileDownloadWorkbench?.(resolvedCurrentKey);
                }}
                className="flex w-full items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2 py-1.5 text-left text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer transition-colors"
              >
                <span>{t("panels.map.openTileDownloadWorkbench")}</span>
                <ArrowUpRight className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" />
              </button>
            </div>
            {effectiveLayerKey.startsWith("tianditu") && (
              <div className="text-[10.5px] leading-4 text-sp-text-muted">
                {t("panels.map.tiandituNote")}
              </div>
            )}
            {tiandituToken.trim().length === 0 &&
              (effectiveLayerKey.startsWith("tianditu") ||
                (placeLabelMode !== "off" && effectiveLayerKey !== "googleHybrid")) && (
              <div className="flex items-start gap-2 rounded-sp-sm border border-sp-line bg-sp-warning-bg px-2 py-1.5 text-[10.5px] leading-relaxed text-sp-warning-text">
                <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                <div className="min-w-0 flex-1">
                  <span>{t("panels.map.tiandituSharedKeyNotice")} </span>
                  <a
                    href={TIANDITU_TOKEN_CONSOLE_URL}
                    target="_blank"
                    rel="noopener noreferrer"
                    onClick={(event) => {
                      event.preventDefault();
                      event.stopPropagation();
                      void openExternalUrl(TIANDITU_TOKEN_CONSOLE_URL).then((res) => {
                        if (!res?.ok && typeof window !== "undefined") {
                          window.open(TIANDITU_TOKEN_CONSOLE_URL, "_blank", "noopener,noreferrer");
                        }
                      }).catch(() => {
                        if (typeof window !== "undefined") {
                          window.open(TIANDITU_TOKEN_CONSOLE_URL, "_blank", "noopener,noreferrer");
                        }
                      });
                    }}
                    className="inline-flex items-center gap-0.5 underline hover:opacity-80 cursor-pointer"
                  >
                    <span>{t("panels.map.tiandituApplyTokenLink")}</span>
                    <ArrowUpRight className="h-3 w-3 shrink-0" />
                  </a>
                </div>
              </div>
            )}
          </div>
            }
            onFocusBounds={handleGisFocusBounds}
            onSetLayerAsAoi={drawDisabled ? undefined : handleSetGisLayerAsAoi}
            probeModeActive={geeProbeMode}
            onToggleProbeMode={handleToggleProbeMode}
            onToggleAgentLayer={onToggleAgentLayer}
            onRemoveAgentLayer={onRemoveAgentLayer}
            onToggleGeodataVisible={(visible) => {
              setGeodataOverlayVisible(visible);
              unifiedMapLayerStore.setLayerVisibility(mapWorkspaceId, "geodata:active", visible);
            }}
            onTogglePlaceLabels={handleTogglePlaceLabelsFromPanel}
            onClearGeodataOverlay={onClearGeodataOverlay}
            onClearLocalPmTiles={() => updateActiveLocalPmTiles(null)}
            onRemovePinnedPreview={onRemovePinnedPreview}
            onExportVectorLayer={handleExportGisLayerVector}
            onRevealExportedFile={handleRevealExportedFile}
          />
        </div>
      )}

      {activeLocalPmTiles && (
        <div
          data-testid="local-pmtiles-hud"
          className="pointer-events-auto absolute bottom-3 left-1/2 z-[520] flex -translate-x-1/2 flex-col items-center gap-1 max-w-[calc(100%-2rem)]"
          onPointerDown={(event) => event.stopPropagation()}
          onClick={(event) => event.stopPropagation()}
        >
          <div className="inline-flex items-center gap-1.5 rounded-full border border-sp-line bg-sp-surface/95 px-2.5 py-1 text-xs text-sp-text shadow-overlay backdrop-blur-md">
            <Layers className="h-3.5 w-3.5 shrink-0 text-sp-accent" />
            <span
              className="max-w-[14rem] truncate font-medium"
              title={activeLocalPmTiles.path}
            >
              {activeLocalPmTiles.name}
            </span>
            <span className="font-mono text-[11px] text-sp-text-muted shrink-0">
              Z{activeLocalPmTiles.min_zoom}–Z{activeLocalPmTiles.max_zoom}
            </span>
            <button
              type="button"
              data-testid="local-pmtiles-toggle-visibility"
              aria-pressed={localPmTilesVisible}
              title={localPmTilesVisible ? t("panels.map.localPmTilesHide") : t("panels.map.localPmTilesShow")}
              aria-label={localPmTilesVisible ? t("panels.map.localPmTilesHide") : t("panels.map.localPmTilesShow")}
              onClick={() => {
                const next = !localPmTilesVisible;
                setLocalPmTilesVisible(next);
                unifiedMapLayerStore.setLayerVisibility(mapWorkspaceId, "local:pmtiles", next);
              }}
              className="inline-flex h-6 w-6 items-center justify-center rounded-full text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              {localPmTilesVisible ? <Eye className="h-3.5 w-3.5" /> : <EyeOff className="h-3.5 w-3.5" />}
            </button>
            <button
              type="button"
              data-testid="local-pmtiles-fly-to"
              title={t("panels.map.localPmTilesFlyTo")}
              aria-label={t("panels.map.localPmTilesFlyTo")}
              onClick={() =>
                flyToLocalPmTilesBounds(activeLocalPmTiles)
              }
              className="inline-flex h-6 w-6 items-center justify-center rounded-full text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              <LocateFixed className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              data-testid="local-pmtiles-close"
              title={t("panels.map.localPmTilesClose")}
              aria-label={t("panels.map.localPmTilesClose")}
              onClick={() => updateActiveLocalPmTiles(null)}
              className="inline-flex h-6 w-6 items-center justify-center rounded-full text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
          {providerCrs === "GCJ-02" && (
            <div
              data-testid="local-pmtiles-gcj02-hint"
              className="rounded-full border border-sp-line bg-sp-surface/90 px-2.5 py-0.5 text-[11px] text-sp-text-muted shadow-overlay backdrop-blur-md"
            >
              {t("panels.map.localPmTilesGcj02Hint")}
            </div>
          )}
        </div>
      )}

      {(htmlVectorDrag || nativeVectorDrag || vectorImportBusy) && (
        <div
          data-testid="workbench-map-vector-drop-overlay"
          className="pointer-events-none absolute inset-0 z-[1200] flex items-center justify-center bg-sp-surface/75 backdrop-blur-xs border-2 border-dashed border-sp-accent p-6 text-center"
        >
          <div className="flex flex-col items-center gap-2 rounded-xl border border-sp-line bg-sp-surface/95 px-5 py-3.5 shadow-card text-xs font-medium text-sp-text">
            <Upload className="h-5 w-5 text-sp-accent" />
            <span>
              {vectorImportBusy
                ? t("panels.map.parsingVectorAoi")
                : t("panels.map.dropVectorAoiHint")}
            </span>
          </div>
        </div>
      )}

      {vectorDropError && !htmlVectorDrag && !nativeVectorDrag && (
        <div className="pointer-events-auto absolute top-14 left-1/2 -translate-x-1/2 z-[1200] flex items-center gap-2 rounded-lg border border-sp-danger-text/30 bg-sp-surface/95 px-3 py-1.5 text-xs text-sp-danger-text shadow-card max-w-[90%]">
          <span className="truncate">{vectorDropError}</span>
          <button
            type="button"
            onClick={() => setVectorDropError(null)}
            className="shrink-0 text-sp-text-muted hover:text-sp-text cursor-pointer"
          >
            {t("panels.map.close")}
          </button>
        </div>
      )}

      {extraMapOverlays}

      <VectorFeaturePickerModal
        open={Boolean(pendingVectorPreview)}
        preview={pendingVectorPreview}
        busy={vectorFeatureBusy}
        onCancel={() => setPendingVectorPreview(null)}
        onConfirm={async ({ featureIds, displayField, displayName }) => {
          if (!pendingVectorPreview) return;
          setVectorFeatureBusy(true);
          try {
            const imported = await importPreview(pendingVectorPreview, pendingVectorPreview.file_name, featureIds, displayName);
            if (imported) setPendingVectorPreview(null);
          } finally {
            setVectorFeatureBusy(false);
          }
        }}
      />
    </div>
  );
}

export const WorkbenchMap = memo(WorkbenchMapComponent);
