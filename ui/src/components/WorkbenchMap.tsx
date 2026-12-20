import { formatByteSize } from "@/lib/formatByteSize";
import { useDeferredMapResize } from "@/hooks/useDeferredMapResize";
import { metersPerPixel, resolveMetricScale } from "@/lib/mapScale";
import { uniqueAttributionLinks } from "@/lib/mapAttribution";
import { formatSignedLat, formatSignedLon } from "@/lib/geoCoords";
import { defaultMapFitReporter } from "@/shell/api/mapFitReporter";
import {
  initialBaseTileRuntime,
  baseTileOnTileload,
  baseTileOnTileerror,
  baseTileOnLoadEvent,
  type BaseTileRuntime,
} from "@/shell/api/mapTileStatus";
import { Fragment, memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type ReactNode } from "react";
import type {
  LatLng,
  LatLngBoundsExpression,
  LatLngExpression,
  LeafletMouseEvent,
  Map as LeafletMap,
} from "leaflet";
import * as LeafletNs from "leaflet";
const { DomEvent } = LeafletNs;
import {
  AttributionControl,
  MapContainer,
  Pane,
  CircleMarker,
  ImageOverlay,
  Polyline,
  Polygon,
  Rectangle,
  TileLayer,
  useMap,
  useMapEvents,
} from "@/components/map/leafletBindings";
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
  runMixedMapDrop,
} from "@/lib/localGisDrop";
import {
  advanceWorkingAoiMutationEpoch,
  captureWorkingAoiMutationEpoch,
  isCancelledWorkingAoiResult,
  isTauriDesktopHost,
  openExternalUrl,
  setWorkingAoi,
  type AoiPreviewOk,
  type Bbox,
  type Json,
  type SceneRow,
} from "@/lib/bridge";
import { VectorFeaturePickerModal } from "@/components/desktop/VectorFeaturePickerModal";
import {
  ASF_SENTINEL1_GRD_GEOGRAPHIC_PREVIEW_PROFILE,
  type PreviewRuntimeState,
} from "@/lib/catalogPreview";
import {
  MAP_AOI_BOUNDARY_PANE_Z_INDEX,
  MAP_PREVIEW_PANE_Z_INDEX,
  MAP_SCENE_FOOTPRINTS_PANE_Z_INDEX,
  MAP_TILE_Z_INDEX,
  effectiveAnnotationOverlays,
  mapSummaryBbox,
  type AnnotationOverlayPreference,
} from "@/lib/mapLayerOrder";
import {
  DEFAULT_MAP_PROVIDER,
  MAP_PROVIDERS,
  isEnabledMapProvider,
  type MapProviderKey,
} from "@/lib/mapProviders";
import {
  clearUnpinnedGeeMapLayers,
  getGeeLayerStoreSnapshot,
  removeGeeMapLayer,
  setGeeSwipeState,
  subscribeGeeLayerStore,
  updateGeeMapLayer,
  zoomToGeeBbox,
  type GeeMapLayerItem,
} from "@/lib/geeCloudSuiteClient";
import {
  MAP_ANNOTATION_PROVIDERS,
  type MapAnnotationProviderKey,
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
  canonicalLeafletLongitude,
  canonicalizeLeafletPolygonRing,
  canonicalizeLeafletRectangle,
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
import { isUiSmokeMode, markUiSmoke } from "@/lib/uiSmoke";
import { cn } from "@/lib/utils";
import { t as translateNow, useI18n } from "@/i18n";
import { SceneFootprintLayer } from "./SceneFootprintLayer";
import { AoiOverlay } from "./AoiOverlay";
import { applyPreviewPolygonClip, PreviewImageOverlay } from "./PreviewImageOverlay";
import type { PinnedMapPreviewEntry } from "@/hooks/useWorkbenchMapPreview";
import {
  GeeLayerStackHud,
  GeeMapLeafletOverlays,
  type MapSwipeLayerSpec,
} from "./desktop/GeeLayerStackAndSwipe";

import { WorkbenchGlobeMap, type GlobeRuntime, type GlobeMapStatus, type GlobeZoomControls } from "./WorkbenchGlobeMap";
import { buildGlobeLayers, type GlobeRasterOverlay } from "@/lib/spatial/globeLayers";
import { resolveGlobeBasemap, TERRAIN_ATTRIBUTION } from "@/lib/spatial/globeProtocol";
import type { PlaceLabelMode } from "@/lib/mapPlaceLabels";
import {
  isOpticalScene,
  MAP_ASC_COLOR,
  MAP_DESC_COLOR,
  MAP_GENERAL_FOOTPRINT_COLOR,
  orbitDirectionColor,
  sceneFootprintColor,
} from "@/lib/sceneFootprintColor";
import { GisLayerManagerPanel } from "@/components/map/GisLayerManagerPanel";
import {
  getMapLayerStoreSnapshot,
  isLayerEffectivelyVisible,
  selectRenderableLayersBottomUp,
  selectWorkspaceState,
  setLayerVisibility,
  subscribeMapLayerStore,
  syncDerivedMapLayers,
  type DerivedMapLayerInput,
  type MapLayerGroup,
  type MapLayerRecord,
  type MapWorkspaceId,
  nextFocusSequence,
} from "@/lib/mapLayerStore";

export { MAP_ASC_COLOR, MAP_DESC_COLOR, MAP_GENERAL_FOOTPRINT_COLOR };

export type { MapSwipeLayerSpec };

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

function GeoJsonOverlay({
  id,
  geojson,
  opacity,
  paneName,
}: {
  id: string;
  geojson: unknown;
  opacity: number;
  paneName: string;
}) {
  const map = useMap();
  useEffect(() => {
    if (!map || !geojson) return;
    const L = ((LeafletNs as any).default ?? LeafletNs) as any;
    const layer = L.geoJson(geojson, {
      pane: paneName,
      style: { opacity, fillOpacity: opacity * 0.5 },
    });
    layer.addTo(map);
    return () => {
      map.removeLayer(layer);
    };
  }, [map, geojson, opacity, paneName, id]);
  return null;
}

/**
 * Declarative external overlays (e.g. InSAR LOS velocity): rasters render as
 * image/tile overlays, vectors as GeoJSON — both honoring store visibility,
 * opacity and z-order in the live 2D renderer.
 */
function GisExternalOverlayLayers({
  overlays,
  paneZIndex,
}: {
  overlays: readonly MapLayerRecord[];
  paneZIndex: (layerId: string, fallback: number) => number | undefined;
}) {
  return (
    <>
      {overlays.map((layer) => {
        if (layer.kind === "external_vector") {
          if (!layer.source.geojson) return null;
          return (
            <Pane
              key={`gis-external-vector:${layer.id}`}
              name={`gis-external-vector:${layer.id}`}
              style={{
                zIndex: paneZIndex(layer.id, MAP_PREVIEW_PANE_Z_INDEX + 8),
              }}
            >
              <GeoJsonOverlay
                id={layer.id}
                geojson={layer.source.geojson}
                opacity={layer.opacity}
                paneName={`gis-external-vector:${layer.id}`}
              />
            </Pane>
          );
        }
        if (!layer.source.bbox) return null;
        const projectedBbox = isValidBbox(layer.source.bbox)
          ? projectBboxForMapProvider(layer.source.bbox, "EPSG:4326")
          : null;
        if (!isValidBbox(projectedBbox)) return null;
        return (
          <Pane
            key={`gis-external-raster:${layer.id}`}
            name={`gis-external-raster:${layer.id}`}
            style={{
              zIndex: paneZIndex(layer.id, MAP_PREVIEW_PANE_Z_INDEX + 7),
            }}
          >
            {layer.source.tileUrlTemplate ? (
              <TileLayer
                key={`external-tile:${layer.id}`}
                pane={`gis-external-raster:${layer.id}`}
                url={layer.source.tileUrlTemplate}
                bounds={boundsFromBbox(projectedBbox)}
                maxZoom={layer.source.maxZoom ?? 21}
                opacity={layer.opacity}
                updateWhenIdle
                updateWhenZooming={false}
                detectRetina={false}
              />
            ) : null}
            {layer.source.imageUrl ? (
              <ImageOverlay
                key={`external-img:${layer.id}`}
                pane={`gis-external-raster:${layer.id}`}
                url={layer.source.imageUrl}
                bounds={boundsFromBbox(projectedBbox)}
                opacity={layer.opacity}
                interactive={false}
              />
            ) : null}
          </Pane>
        );
      })}
    </>
  );
}

function LocalPmTilesLeafletLayer({
  archive,
  visible,
}: {
  archive: LocalPmTilesInfo | null;
  visible: boolean;
}) {
  const map = useMap();

  useEffect(() => {
    if (!map || !archive || !visible) return;
    const L = ((LeafletNs as any).default ?? LeafletNs) as any;
    if (typeof L?.GridLayer?.extend !== "function") return;

    let bridge: DesktopShellBridge | null = null;
    try {
      bridge = getDesktopShellBridge();
    } catch {
      bridge = null;
    }
    const readTile = bridge?.application?.readLocalPmTilesTile;
    if (typeof readTile !== "function") return;

    let disposed = false;
    const PmTilesLayer = L.GridLayer.extend({
      createTile(
        coords: { x: number; y: number; z: number },
        done: (err?: Error | null, tile?: HTMLElement) => void,
      ) {
        const img = document.createElement("img");
        img.alt = "";
        img.setAttribute("role", "presentation");
        img.style.width = "256px";
        img.style.height = "256px";
        img.style.pointerEvents = "none";
        (img as any)._pmtActive = true;

        const finishWithSrc = (src: string) => {
          if (disposed || !(img as any)._pmtActive) {
            done(null, img);
            return;
          }
          img.onload = () => done(null, img);
          img.onerror = () => {
            img.onload = null;
            img.onerror = null;
            img.src = TRANSPARENT_1X1_PNG_DATA_URL;
            done(null, img);
          };
          img.src = src;
        };

        const z = coords.z;
        const x = coords.x;
        const y = coords.y;
        const maxTile = Math.pow(2, z);
        if (
          z < archive.min_zoom ||
          z > archive.max_zoom ||
          x < 0 ||
          y < 0 ||
          x >= maxTile ||
          y >= maxTile
        ) {
          img.src = TRANSPARENT_1X1_PNG_DATA_URL;
          queueMicrotask(() => done(null, img));
          return img;
        }

        void readTile(archive.archive_id, z, x, y)
          .then((tile) => {
            if (disposed || !(img as any)._pmtActive) {
              done(null, img);
              return;
            }
            if (tile && tile.data_base64) {
              const ct =
                tile.content_type && tile.content_type.startsWith("image/")
                  ? tile.content_type
                  : "image/png";
              finishWithSrc(`data:${ct};base64,${tile.data_base64}`);
            } else {
              finishWithSrc(TRANSPARENT_1X1_PNG_DATA_URL);
            }
          })
          .catch(() => {
            finishWithSrc(TRANSPARENT_1X1_PNG_DATA_URL);
          });

        return img;
      },
    });

    const [w, s, e, n] = archive.bounds;
    const layerOpts: Record<string, unknown> = {
      pane: "local-pmtiles-pane",
      tileSize: 256,
      minNativeZoom: archive.min_zoom,
      maxNativeZoom: archive.max_zoom,
      minZoom: 0,
      maxZoom: 22,
      opacity: 1,
    };
    if (
      [w, s, e, n].every((v) => typeof v === "number" && Number.isFinite(v)) &&
      e > w &&
      n > s
    ) {
      layerOpts.bounds = [
        [s, w],
        [n, e],
      ];
    }

    const gridLayer = new PmTilesLayer(layerOpts);
    gridLayer.on("tileunload", (ev: any) => {
      if (ev?.tile) {
        ev.tile._pmtActive = false;
        ev.tile.onload = null;
        ev.tile.onerror = null;
      }
    });
    gridLayer.addTo(map);

    return () => {
      disposed = true;
      try {
        gridLayer.remove();
      } catch {
        // ignore map teardown races
      }
    };
  }, [map, archive, visible]);

  return null;
}

function GeodataOverlayPaneClipper({
  bbox,
  polygons,
  enabled,
}: {
  bbox: Bbox | null;
  polygons: LatLngExpression[][][];
  enabled: boolean;
}) {
  const map = useMap();
  const clipPathRef = useRef<SVGPathElement | null>(null);
  const clipId = `sp-geodata-overlay-clip-${useId().replace(/:/g, "_")}`;

  useEffect(() => {
    if (
      !map ||
      typeof map.getPane !== "function" ||
      typeof map.latLngToLayerPoint !== "function" ||
      typeof map.on !== "function"
    ) {
      return;
    }
    const pane = map.getPane("geodata-raster-overlay-pane");
    const clearClip = () => {
      if (pane) {
        pane.style.clipPath = "";
        (pane.style as CSSStyleDeclaration & { webkitClipPath?: string }).webkitClipPath = "";
      }
      if (clipPathRef.current) {
        clipPathRef.current.removeAttribute("d");
      }
    };

    const isBounded = Boolean(
      enabled &&
        isValidBbox(bbox) &&
        bbox.east - bbox.west < 350 &&
        bbox.north - bbox.south < 165,
    );
    if (!pane || !isBounded || !bbox) {
      clearClip();
      return;
    }

    const buildRings = (): [number, number][][] => {
      if (polygons.length > 0) {
        const rings: [number, number][][] = [];
        for (const poly of polygons) {
          for (const r of poly) {
            if (Array.isArray(r) && r.length >= 3) {
              rings.push(r as [number, number][]);
            }
          }
        }
        if (rings.length > 0) return rings;
      }
      return [
        [
          [bbox.south, bbox.west],
          [bbox.north, bbox.west],
          [bbox.north, bbox.east],
          [bbox.south, bbox.east],
        ],
      ];
    };

    const rings = buildRings();
    const updateClip = () => {
      const targetPane = map.getPane("geodata-raster-overlay-pane");
      if (!targetPane) return;
      if (rings.length === 1) {
        const pts = rings[0]!.map(([lat, lng]) => {
          const p = map.latLngToLayerPoint([lat, lng]);
          return `${p.x.toFixed(1)}px ${p.y.toFixed(1)}px`;
        });
        const polyCss = `polygon(${pts.join(", ")})`;
        targetPane.style.clipPath = polyCss;
        (targetPane.style as CSSStyleDeclaration & { webkitClipPath?: string }).webkitClipPath = polyCss;
        if (clipPathRef.current) {
          clipPathRef.current.removeAttribute("d");
        }
      } else {
        const dParts: string[] = [];
        for (const r of rings) {
          const coords = r.map(([lat, lng]) => map.latLngToLayerPoint([lat, lng]));
          if (coords.length < 3) continue;
          const cmd = coords
            .map((p, idx) => `${idx === 0 ? "M" : "L"}${p.x.toFixed(1)},${p.y.toFixed(1)}`)
            .join(" ");
          dParts.push(`${cmd} Z`);
        }
        if (dParts.length > 0) {
          if (clipPathRef.current) {
            clipPathRef.current.setAttribute("d", dParts.join(" "));
          }
          const urlCss = `url(#${clipId})`;
          targetPane.style.clipPath = urlCss;
          (targetPane.style as CSSStyleDeclaration & { webkitClipPath?: string }).webkitClipPath = urlCss;
        }
      }
    };

    updateClip();
    const rafId = typeof requestAnimationFrame === "function" ? requestAnimationFrame(updateClip) : 0;
    map.on("viewreset zoomend move moveend resize zoom", updateClip);
    return () => {
      if (rafId && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(rafId);
      }
      map.off("viewreset zoomend move moveend resize zoom", updateClip);
      clearClip();
    };
  }, [map, bbox, polygons, enabled, clipId]);

  if (!enabled) return null;
  return (
    <svg
      width={0}
      height={0}
      aria-hidden="true"
      style={{ position: "absolute", width: 0, height: 0, overflow: "hidden", pointerEvents: "none" }}
    >
      <defs>
        <clipPath id={clipId} clipPathUnits="userSpaceOnUse">
          <path ref={clipPathRef} clipRule="evenodd" />
        </clipPath>
      </defs>
    </svg>
  );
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

const TRANSPARENT_1X1_PNG_DATA_URL =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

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
  nasaBlueMarble: "panels.map.basemapLabelNasaBlueMarble",
};

const ANNOTATION_LABEL_KEYS: Record<MapAnnotationProviderKey, Parameters<typeof translateNow>[0]> = {
  tiandituImageLabels: "panels.map.annotationLabelTiandituImage",
  tiandituVectorLabels: "panels.map.annotationLabelTiandituVector",
  tiandituTerrainLabels: "panels.map.annotationLabelTiandituTerrain",
};

const BASEMAP_CATEGORY_NOTE_KEYS: Partial<Record<MapProviderKey, Parameters<typeof translateNow>[0]>> = {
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

const PROVIDER_TO_XYZ_DOWNLOAD_SOURCE: Record<MapProviderKey, string> = {
  osm: "osm",
  cartoLight: "carto_light",
  cartoDark: "carto_dark",
  arcgisSatellite: "arcgis_satellite",
  arcgisTopo: "arcgis_topo",
  arcgisStreet: "arcgis_street",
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
  nasaBlueMarble: "nasa_blue_marble",
};

function tileUrlWithUserToken(template: string, token: string): string {
  return template.replaceAll("{token}", encodeURIComponent(token.trim()));
}

function fmt(v: number): string {
  return Number.isFinite(v) ? v.toFixed(4) : "-";
}

function sceneIdentity(scene: SceneRow): string {
  return sceneProductKey(scene);
}

function boundsFromBbox(bbox: Bbox): LatLngBoundsExpression {
  return [
    [bbox.south, bbox.west],
    [bbox.north, bbox.east],
  ];
}

function centerFromBbox(bbox: Bbox): [number, number] {
  return [(bbox.south + bbox.north) / 2, (bbox.west + bbox.east) / 2];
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

function ringToLatLngs(value: unknown): LatLngExpression[] | null {
  if (!Array.isArray(value)) return null;
  const ring: LatLngExpression[] = [];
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

function polygonFromCoordinates(value: unknown): LatLngExpression[][] | null {
  if (!Array.isArray(value)) return null;
  const rings = value.map(ringToLatLngs).filter((ring): ring is LatLngExpression[] => !!ring);
  return rings.length ? rings : null;
}

function geometryPolygons(value: unknown): LatLngExpression[][][] {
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
      .filter((polygon): polygon is LatLngExpression[][] => !!polygon);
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
              {t("panels.map.sameTrackStack", { scenes: stackSize })}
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
            <span className="text-muted-foreground">Path</span>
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

const MapSceneFootprintEntry = memo(function MapSceneFootprintEntry({
  scene,
  footprint,
  index,
  selected,
  hovered = false,
  drawActive,
  opacityScale = 1,
  paneName,
  onSceneSelect,
  onTooltipShow,
  onTooltipHide,
}: {
  scene: SceneRow;
  footprint: SceneFootprintRenderModel;
  index: number;
  selected: boolean;
  hovered?: boolean;
  drawActive: boolean;
  opacityScale?: number;
  /** Optional dedicated Leaflet pane so the unified layer store controls z-order. */
  paneName?: string;
  onSceneSelect: (sceneId: string) => void;
  onTooltipShow: (
    scene: SceneRow,
    index: number,
    footprint: SceneFootprintRenderModel,
    event: LeafletMouseEvent,
  ) => void;
  onTooltipHide: () => void;
}) {
  const footprintColor = sceneFootprintColor(scene);
  return (
    <SceneFootprintLayer
      scene={scene}
      footprint={footprint}
      selected={selected}
      drawActive={drawActive}
      onSceneSelect={onSceneSelect}
      renderPart={({ key, positions, className, selected: partSelected, onClick }) => {
        const isHovered = Boolean(hovered && !partSelected);
        const isSelectedAndHovered = Boolean(hovered && partSelected);
        const isGeneralFootprint =
          !isOpticalScene(scene) && footprintColor === MAP_GENERAL_FOOTPRINT_COLOR;
        const options = {
          pane: paneName,
          color: footprintColor,
          weight: partSelected ? 4.8 : isHovered ? 3.2 : isGeneralFootprint ? 2.2 : 1.8,
          opacity: (partSelected ? 1 : isHovered ? 0.95 : isGeneralFootprint ? 0.92 : 0.82) * opacityScale,
          fillColor: footprintColor,
          fillOpacity: (isGeneralFootprint ? (partSelected || isHovered ? 0.14 : 0.08) : 0) * opacityScale,
          className: cn(className, isHovered && "scene-footprint--hovered"),
        };
        const haloOptions = {
          pane: paneName,
          color: "#ffffff",
          weight: 9,
          opacity: 0.92 * opacityScale,
          fillOpacity: 0,
          className: "scene-footprint scene-footprint--selected",
        };
        const hoverHaloOptions = {
          pane: paneName,
          color: "#fde047",
          weight: 7,
          opacity: 0.9 * opacityScale,
          fillOpacity: 0,
          className: "scene-footprint scene-footprint--hover-halo",
        };
        const handleSceneClick = (event: LeafletMouseEvent) => {
          event.originalEvent.preventDefault();
          event.originalEvent.stopPropagation();
          onClick();
        };
        const showSceneTooltip = (event: LeafletMouseEvent) => {
          onTooltipShow(scene, index, footprint, event);
        };
        return (
          <Fragment key={key}>
            {partSelected && <Polygon positions={positions} pathOptions={haloOptions} interactive={false} />}
            {isHovered && <Polygon positions={positions} pathOptions={hoverHaloOptions} interactive={false} />}
            <Polygon
              positions={positions}
              pathOptions={options}
              interactive={!drawActive}
              eventHandlers={{
                click: handleSceneClick,
                mouseover: showSceneTooltip,
                mousemove: showSceneTooltip,
                mouseout: onTooltipHide,
              }}
            />
          </Fragment>
        );
      }}
    />
  );
});

function BoundedSceneTooltip({
  map,
  state,
  heading,
  stackSize,
  popupTitleMode,
  hideDownloadEntry,
}: {
  map: LeafletMap | null;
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
    if (!map) return;
    const container = map.getContainer();
    const updateViewport = () => setViewport({
      width: container.clientWidth,
      height: container.clientHeight,
    });
    updateViewport();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(updateViewport);
    observer.observe(container);
    return () => observer.disconnect();
  }, [map]);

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
  map,
  state,
  name,
  kind,
  areaKm2,
}: {
  map: LeafletMap | null;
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
    if (!map) return;
    const container = map.getContainer();
    const updateViewport = () => setViewport({
      width: container.clientWidth,
      height: container.clientHeight,
    });
    updateViewport();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(updateViewport);
    observer.observe(container);
    return () => observer.disconnect();
  }, [map]);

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

function FitToData({
  bbox,
  aoiFocusBbox,
  lockViewportOnSceneChange = false,
  focusBoundsRequest = null,
}: {
  bbox: Bbox;
  aoiFocusBbox?: Bbox | null;
  lockViewportOnSceneChange?: boolean;
  focusBoundsRequest?: { bbox: Bbox; nonce: number } | null;
}) {
  const map = useMap();
  const prevAoiKeyRef = useRef<string | null>(null);
  const isFirstAoiRenderRef = useRef<boolean>(true);
  const hasInitialFitRef = useRef<boolean>(false);
  const lastFocusRequestRef = useRef<{ bbox: Bbox; nonce: number } | null>(null);

  useEffect(() => {
    if (hasInitialFitRef.current && lockViewportOnSceneChange) {
      return;
    }
    hasInitialFitRef.current = true;
    map.fitBounds(boundsFromBbox(bbox), {
      animate: false,
      maxZoom: 12,
      padding: [36, 36],
    });
    // fitBounds with animate:false does not always emit moveend; the centre readout listens for it.
    // The interaction-test map double has no fire().
    if (typeof (map as { fire?: unknown }).fire === "function") {
      map.fire("moveend");
    }
    const center = map.getCenter();
    defaultMapFitReporter.reportFit({
      center: { lat: center.lat, lng: center.lng },
      zoom: map.getZoom(),
      bbox,
    });
  }, [bbox.east, bbox.north, bbox.south, bbox.west, lockViewportOnSceneChange, map]);

  useEffect(() => {
    const nextKey = aoiFocusBbox
      ? `${aoiFocusBbox.west.toFixed(5)}:${aoiFocusBbox.south.toFixed(5)}:${aoiFocusBbox.east.toFixed(5)}:${aoiFocusBbox.north.toFixed(5)}`
      : null;
    const prevKey = prevAoiKeyRef.current;
    prevAoiKeyRef.current = nextKey;
    if (isFirstAoiRenderRef.current) {
      isFirstAoiRenderRef.current = false;
      return;
    }
    if (!aoiFocusBbox || !nextKey || prevKey === nextKey) return;
    map.fitBounds(boundsFromBbox(aoiFocusBbox), {
      animate: false,
      maxZoom: 12,
      padding: [36, 36],
    });
    if (typeof (map as { fire?: unknown }).fire === "function") {
      map.fire("moveend");
    }
    const center = map.getCenter();
    defaultMapFitReporter.reportFit({
      center: { lat: center.lat, lng: center.lng },
      zoom: map.getZoom(),
      bbox: aoiFocusBbox,
    });
  }, [aoiFocusBbox, map]);

  useEffect(() => {
    if (!focusBoundsRequest || focusBoundsRequest === lastFocusRequestRef.current) return;
    lastFocusRequestRef.current = focusBoundsRequest;
    const targetBbox = focusBoundsRequest.bbox;
    const applyFocusFit = () => {
      try {
        if (typeof map.invalidateSize === "function") {
          map.invalidateSize({ animate: false });
        }
        const size = typeof map.getSize === "function" ? map.getSize() : null;
        if (size && (size.x <= 0 || size.y <= 0)) {
          return false;
        }
        map.fitBounds(boundsFromBbox(targetBbox), {
          padding: [36, 36],
          maxZoom: 13,
          animate: false,
        });
        if (typeof (map as { fire?: unknown }).fire === "function") {
          map.fire("moveend");
        }
        const center = map.getCenter();
        defaultMapFitReporter.reportFit({
          center: { lat: center.lat, lng: center.lng },
          zoom: map.getZoom(),
          bbox: targetBbox,
        });
        return true;
      } catch {
        return true;
      }
    };
    const fittedNow = applyFocusFit();
    if (typeof window === "undefined" || typeof window.requestAnimationFrame !== "function") {
      return;
    }
    let raf2 = 0;
    const raf1 = window.requestAnimationFrame(() => {
      if (!applyFocusFit() || !fittedNow) {
        raf2 = window.requestAnimationFrame(() => {
          applyFocusFit();
        });
      }
    });
    return () => {
      window.cancelAnimationFrame(raf1);
      if (raf2) window.cancelAnimationFrame(raf2);
    };
  }, [focusBoundsRequest, map]);

  return null;
}

function MapApiBridge({ onReady }: { onReady: (map: LeafletMap | null) => void }) {
  const map = useMap();

  useEffect(() => {
    onReady(map);
    markUiSmoke("leaflet_initialized", true);
    const rect = map.getContainer().getBoundingClientRect();
    markUiSmoke("map_width", Math.round(rect.width));
    markUiSmoke("map_height", Math.round(rect.height));
    return () => onReady(null);
  }, [map, onReady]);

  return null;
}

function ResizeMapWithContainer({ suspended = false }: { suspended?: boolean }) {
  const map = useMap();
  const invalidate = useCallback(() => {
    map.invalidateSize({ animate: false, pan: true });
    const rect = map.getContainer().getBoundingClientRect();
    markUiSmoke("map_width", Math.round(rect.width));
    markUiSmoke("map_height", Math.round(rect.height));
    markUiSmoke("map_resized", true);
  }, [map]);
  useDeferredMapResize(map, invalidate, suspended);
  return null;
}

const PREWARM_MAX_TILES_PER_WAVE = 16;
const PREWARM_SEEN_URL_LIMIT = 320;

function lonToTileX(lon: number, zoom: number): number {
  const n = Math.pow(2, zoom);
  const clamped = Math.max(-179.9999, Math.min(179.9999, lon));
  return Math.max(0, Math.min(n - 1, Math.floor(((clamped + 180) / 360) * n)));
}

function latToTileY(lat: number, zoom: number): number {
  const n = Math.pow(2, zoom);
  const clamped = Math.max(-85.05112878, Math.min(85.05112878, lat));
  const rad = (clamped * Math.PI) / 180;
  const val = (1 - Math.log(Math.tan(rad) + 1 / Math.cos(rad)) / Math.PI) / 2;
  return Math.max(0, Math.min(n - 1, Math.floor(val * n)));
}

export function ParentZoomTilePrewarmer({
  urlTemplate,
  subdomains,
  maxNativeZoom,
  skipPrewarm,
}: {
  urlTemplate: string;
  subdomains: readonly string[];
  maxNativeZoom: number;
  skipPrewarm: boolean;
}) {
  const map = useMap();
  const seenUrlsRef = useRef<Set<string>>(new Set());

  useEffect(() => {
    if (
      skipPrewarm ||
      typeof window === "undefined" ||
      typeof Image !== "function" ||
      typeof map.getBounds !== "function" ||
      typeof map.getZoom !== "function" ||
      typeof map.on !== "function" ||
      typeof map.off !== "function"
    ) {
      return;
    }

    let timerId: number | null = null;
    let disposed = false;
    const PREWARM_MAX_CONCURRENT = 8;
    const activeImages = new Set<HTMLImageElement>();
    const cancelActiveImages = () => {
      for (const img of activeImages) {
        img.onload = null;
        img.onerror = null;
        img.src = "";
      }
      activeImages.clear();
    };

    const schedulePrewarm = () => {
      if (timerId !== null) {
        window.clearTimeout(timerId);
      }
      timerId = window.setTimeout(() => {
        timerId = null;
        if (disposed) return;
        const currentZoom = Math.round(map.getZoom());
        if (!Number.isFinite(currentZoom) || currentZoom < 4) return;
        const bounds = map.getBounds();
        if (!bounds || typeof bounds.getWest !== "function") return;
        const west = bounds.getWest();
        const east = bounds.getEast();
        const south = bounds.getSouth();
        const north = bounds.getNorth();
        if (
          ![west, east, south, north].every(Number.isFinite) ||
          west >= east ||
          south >= north
        ) {
          return;
        }

        cancelActiveImages();
        const waveCap = Math.min(PREWARM_MAX_TILES_PER_WAVE, PREWARM_MAX_CONCURRENT);
        const waveSeen = new Set<string>();
        const urls: string[] = [];
        for (const dz of [1, 2]) {
          if (urls.length >= waveCap) break;
          const targetZoom = Math.min(maxNativeZoom, currentZoom - dz);
          if (targetZoom < 1 || targetZoom >= currentZoom) continue;
          const xMin = lonToTileX(west, targetZoom);
          const xMax = lonToTileX(east, targetZoom);
          const yMin = latToTileY(north, targetZoom);
          const yMax = latToTileY(south, targetZoom);
          for (let x = xMin; x <= xMax && urls.length < waveCap; x++) {
            for (let y = yMin; y <= yMax && urls.length < waveCap; y++) {
              let resolved = urlTemplate
                .replaceAll("{z}", String(targetZoom))
                .replaceAll("{x}", String(x))
                .replaceAll("{y}", String(y))
                .replaceAll("{r}", "");
              if (resolved.includes("{s}") && subdomains.length > 0) {
                const sub = subdomains[(Math.abs(x) + Math.abs(y)) % subdomains.length]!;
                resolved = resolved.replaceAll("{s}", sub);
              }
              if (!resolved.startsWith("https://")) continue;
              if (seenUrlsRef.current.has(resolved) || waveSeen.has(resolved)) continue;
              waveSeen.add(resolved);
              urls.push(resolved);
            }
          }
        }

        for (const url of urls) {
          const img = new Image();
          img.referrerPolicy = "no-referrer";
          img.decoding = "async";
          activeImages.add(img);
          const clear = () => {
            activeImages.delete(img);
            img.onload = null;
            img.onerror = null;
          };
          img.onload = () => {
            if (!disposed) {
              if (seenUrlsRef.current.size >= PREWARM_SEEN_URL_LIMIT) {
                const oldest = seenUrlsRef.current.values().next().value;
                if (typeof oldest === "string") seenUrlsRef.current.delete(oldest);
              }
              seenUrlsRef.current.add(url);
            }
            clear();
          };
          img.onerror = clear;
          img.src = url;
        }
      }, 180);
    };

    map.on("moveend", schedulePrewarm);
    map.on("zoomend", schedulePrewarm);
    schedulePrewarm();

    return () => {
      disposed = true;
      if (timerId !== null) {
        window.clearTimeout(timerId);
      }
      cancelActiveImages();
      map.off("moveend", schedulePrewarm);
      map.off("zoomend", schedulePrewarm);
    };
  }, [map, urlTemplate, subdomains, maxNativeZoom, skipPrewarm]);

  return null;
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
  map,
  drawMode,
  drawActive,
  drawDisabled = false,
  globeMode = false,
  globeToggleEnabled = false,
  onToggleGlobe,
  layersOpen,
  onDrawModeChange,
  onDrawActiveChange,
  onClearLayers,
  onToggleLayers,
  onZoomIn,
  onZoomOut,
  declutter = false,
}: {
  declutter?: boolean;
  map: LeafletMap | null;
  drawMode: WorkbenchDrawMode;
  drawActive: boolean;
  drawDisabled?: boolean;
  globeMode?: boolean;
  globeToggleEnabled?: boolean;
  onToggleGlobe?: () => void;
  layersOpen: boolean;
  onDrawModeChange: (mode: WorkbenchDrawMode) => void;
  onDrawActiveChange: (active: boolean) => void;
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

  useEffect(() => {
    if (!toolbarRef.current) return;
    DomEvent.disableClickPropagation(toolbarRef.current);
    DomEvent.disableScrollPropagation(toolbarRef.current);
  }, []);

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
            <MapToolButton title={t("panels.map.switchBasemap")} active={layersOpen} onClick={onToggleLayers}>
              <Layers className="h-4 w-4" />
            </MapToolButton>
          </div>
        </>
      )}
    </div>
  );
}

function DrawLayer({
  mode,
  active,
  onRect,
  onPolygon,
  onPoint,
}: {
  mode: WorkbenchDrawMode;
  active: boolean;
  onRect: (bbox: Bbox) => void;
  onPolygon: (ring: [number, number][]) => void;
  onPoint: (lat: number, lng: number) => void;
}) {
  const map = useMap();
  const [start, setStart] = useState<LatLng | null>(null);
  const [current, setCurrent] = useState<LatLng | null>(null);
  const [sketch, setSketch] = useState<LatLng[]>([]);
  const [hover, setHover] = useState<LatLng | null>(null);
  const [lastPoint, setLastPoint] = useState<LatLng | null>(null);

  const isFinishedRef = useRef(false);
  const startRef = useRef<LatLng | null>(null);
  const currentRef = useRef<LatLng | null>(null);
  startRef.current = start;
  currentRef.current = current;

  const appendUniquePoint = useCallback((points: LatLng[], point: LatLng) => {
    const last = points[points.length - 1];
    if (last && last.distanceTo(point) < 0.5) return points;
    return [...points, point];
  }, []);

  const finishPolygon = useCallback(
    (extra?: LatLng) => {
      const points = extra ? appendUniquePoint(sketch, extra) : sketch;
      if (points.length < 3) {
        setSketch([]);
        setHover(null);
        return;
      }
      const ring = canonicalizeLeafletPolygonRing(points.map((point) => [point.lng, point.lat]));
      if (!ring) {
        setSketch([]);
        setHover(null);
        return;
      }
      onPolygon(ring);
      setSketch([]);
      setHover(null);
    },
    [appendUniquePoint, onPolygon, sketch],
  );

  useEffect(() => {
    if (!active) return;
    const dragWasEnabled = map.dragging.enabled();
    const dblClickWasEnabled = map.doubleClickZoom.enabled();
    if (mode === "rect" || mode === "polygon") map.dragging.disable();
    if (mode === "polygon") map.doubleClickZoom.disable();
    return () => {
      if (dragWasEnabled) map.dragging.enable();
      else map.dragging.disable();
      if (dblClickWasEnabled) map.doubleClickZoom.enable();
      else map.doubleClickZoom.disable();
    };
  }, [active, map, mode]);

  const finishRect = useCallback(
    (lastPos?: LatLng | null) => {
      if (isFinishedRef.current) return;
      isFinishedRef.current = true;
      const s = startRef.current;
      const c = lastPos ?? currentRef.current;
      if (s && c) {
        const authoritative = canonicalizeLeafletRectangle(
          [s.lng, s.lat],
          [c.lng, c.lat],
        );
        if (authoritative?.kind === "bbox") onRect(authoritative.bbox);
        if (authoritative?.kind === "polygon") onPolygon(authoritative.ring);
      }
      setStart(null);
      setCurrent(null);
    },
    [onPolygon, onRect],
  );

  useEffect(() => {
    isFinishedRef.current = false;
    setStart(null);
    setCurrent(null);
    setSketch([]);
    setHover(null);
  }, [mode]);

  useEffect(() => {
    if (!active || mode !== "polygon") return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Enter") finishPolygon();
      if (event.key === "Escape") {
        setSketch([]);
        setHover(null);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [active, finishPolygon, mode]);

  useEffect(() => {
    if (!active || mode !== "rect" || !start) return;

    const handleWindowPointerUp = () => {
      finishRect(currentRef.current);
    };

    const handleWindowKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        isFinishedRef.current = true;
        setStart(null);
        setCurrent(null);
      }
    };

    window.addEventListener("pointerup", handleWindowPointerUp);
    window.addEventListener("mouseup", handleWindowPointerUp);
    window.addEventListener("keydown", handleWindowKeyDown);

    return () => {
      window.removeEventListener("pointerup", handleWindowPointerUp);
      window.removeEventListener("mouseup", handleWindowPointerUp);
      window.removeEventListener("keydown", handleWindowKeyDown);
    };
  }, [active, finishRect, mode, start]);

  useMapEvents({
    mousedown(e) {
      if (!active || mode !== "rect") return;
      e.originalEvent.preventDefault();
      isFinishedRef.current = false;
      setStart(e.latlng);
      setCurrent(e.latlng);
    },
    mousemove(e) {
      if (!active) return;
      if (mode === "rect" && start) setCurrent(e.latlng);
      if (mode === "polygon" && sketch.length) setHover(e.latlng);
    },
    mouseup() {
      if (!active || mode !== "rect") return;
      finishRect(currentRef.current);
    },
    click(e: LeafletMouseEvent) {
      if (!active) return;
      if (mode === "point") {
        setLastPoint(e.latlng);
        const longitude = canonicalLeafletLongitude(e.latlng.lng);
        if (longitude !== null) onPoint(e.latlng.lat, longitude);
      }
      if (mode === "polygon") {
        setSketch((prev) => appendUniquePoint(prev, e.latlng));
        setHover(null);
      }
    },
    dblclick(e: LeafletMouseEvent) {
      if (!active || mode !== "polygon") return;
      e.originalEvent.preventDefault();
      finishPolygon(e.latlng);
    },
  });

  if (mode === "rect" && start && current) {
    const south = Math.min(start.lat, current.lat);
    const north = Math.max(start.lat, current.lat);
    const west = Math.min(start.lng, current.lng);
    const east = Math.max(start.lng, current.lng);
    return (
      <Rectangle
        bounds={[
          [south, west],
          [north, east],
        ]}
        pathOptions={{ color: "#22c55e", weight: 2, dashArray: "6 4", fillOpacity: 0.12 }}
      />
    );
  }

  const polygonPreview = hover ? [...sketch, hover] : sketch;
  return (
    <>
      {mode === "polygon" && polygonPreview.length > 1 && (
        <Polyline
          positions={polygonPreview.map((p) => [p.lat, p.lng])}
          pathOptions={{ color: "#22c55e", weight: 2.5 }}
        />
      )}
      {lastPoint && (
        <CircleMarker
          center={[lastPoint.lat, lastPoint.lng]}
          radius={6}
          pathOptions={{ color: "#22c55e", fillColor: "#22c55e", fillOpacity: 0.85 }}
        />
      )}
    </>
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

function MapStatusOverlay({
  chrome = "default",
  declutter = false,
  mapStatus = "external_tiles_ready",
  containerWidth = 1000,
  onContextMenuChange,
}: {
  chrome?: "default" | "panel";
  declutter?: boolean;
  mapStatus?: MapRuntimeStatus;
  containerWidth?: number;
  onContextMenuChange: (menu: MapContextMenuState | null) => void;
}) {
  const { t } = useI18n();
  if (chrome === "panel" && !declutter) return null;
  const isNarrow = typeof containerWidth === "number" && containerWidth > 0 && containerWidth < 420;
  if (declutter && isNarrow) return null;
  const map = useMap();
  const [status, setStatus] = useState(() => {
    const center = map.getCenter();
    return { lat: center.lat, lng: center.lng, zoom: map.getZoom(), label: t("panels.map.coordinateCenter") };
  });
  const pointerFrameRef = useRef<number | null>(null);
  const pendingPointerStatusRef = useRef<{ lat: number; lng: number; zoom: number; label: string } | null>(null);

  const cancelPendingPointerStatus = useCallback(() => {
    pendingPointerStatusRef.current = null;
    if (pointerFrameRef.current !== null) {
      window.cancelAnimationFrame(pointerFrameRef.current);
      pointerFrameRef.current = null;
    }
  }, []);
  const schedulePointerStatus = useCallback((lat: number, lng: number) => {
    pendingPointerStatusRef.current = { lat, lng, zoom: map.getZoom(), label: t("panels.map.coordinatePointer") };
    if (pointerFrameRef.current !== null) return;
    pointerFrameRef.current = window.requestAnimationFrame(() => {
      pointerFrameRef.current = null;
      const pending = pendingPointerStatusRef.current;
      pendingPointerStatusRef.current = null;
      if (pending) setStatus(pending);
    });
  }, [map, t]);
  const updateFromCenter = useCallback(
    (label = t("panels.map.coordinateCenter")) => {
      cancelPendingPointerStatus();
      const center = map.getCenter();
      setStatus({ lat: center.lat, lng: center.lng, zoom: map.getZoom(), label });
    },
    [cancelPendingPointerStatus, map, t],
  );

  useEffect(() => {
    updateFromCenter();
    return cancelPendingPointerStatus;
  }, [cancelPendingPointerStatus, updateFromCenter]);

  useEffect(() => {
    const unsubscribe = defaultMapFitReporter.subscribe((fitView) => {
      cancelPendingPointerStatus();
      setStatus({
        lat: fitView.center.lat,
        lng: fitView.center.lng,
        zoom: fitView.zoom,
        label: t("panels.map.coordinateCenter"),
      });
    });
    const latest = defaultMapFitReporter.getLatest();
    if (latest) {
      cancelPendingPointerStatus();
      setStatus({
        lat: latest.center.lat,
        lng: latest.center.lng,
        zoom: latest.zoom,
        label: t("panels.map.coordinateCenter"),
      });
    }
    return () => {
      unsubscribe();
    };
  }, [cancelPendingPointerStatus, t]);

  useMapEvents({
    mousemove(e) {
      schedulePointerStatus(e.latlng.lat, e.latlng.lng);
    },
    mouseout() {
      updateFromCenter();
    },
    movestart() {
      onContextMenuChange(null);
    },
    zoomstart() {
      onContextMenuChange(null);
    },
    contextmenu(e) {
      e.originalEvent?.preventDefault?.();
      const lng = canonicalLeafletLongitude(e.latlng.lng) ?? e.latlng.lng;
      const size = map.getSize();
      const menuW = 242;
      const menuH = 112;
      const x = Math.max(8, Math.min(e.containerPoint.x, Math.max(8, size.x - menuW - 8)));
      const y = Math.max(8, Math.min(e.containerPoint.y, Math.max(8, size.y - menuH - 8)));
      onContextMenuChange({ x, y, lat: e.latlng.lat, lng });
    },
    moveend() {
      updateFromCenter(status.label === t("panels.map.coordinatePointer") ? t("panels.map.coordinateCenter") : status.label);
    },
    zoomend() {
      updateFromCenter(status.label === t("panels.map.coordinatePointer") ? t("panels.map.coordinateCenter") : status.label);
    },
    viewreset() {
      updateFromCenter(status.label === t("panels.map.coordinatePointer") ? t("panels.map.coordinateCenter") : status.label);
    },
  });

  const statusMessages: Record<MapRuntimeStatus, string> = {
    map_initializing: t("panels.map.statusMapInitializing"),
    external_tiles_loading: t("panels.map.statusTilesLoading"),
    external_tiles_ready: t("panels.map.statusTilesReady"),
    external_tiles_failed: t("panels.map.statusTilesFailed"),
    csp_or_network_blocked: t("panels.map.statusBlocked"),
  };

  const dotColor =
    mapStatus === "external_tiles_ready"
      ? "bg-sp-success-text"
      : mapStatus === "external_tiles_failed" || mapStatus === "csp_or_network_blocked"
      ? "bg-sp-danger-text"
      : "bg-sp-accent animate-pulse";


  if (declutter) {
    return (
      <>
        <div
          data-testid="map-coordinate-overlay"
          data-map-status={mapStatus}
          className={cn(
            MAP_CHIP_BASE_CLASS,
            "pointer-events-none absolute left-3 bottom-3 z-[520] flex max-w-[calc(100%-3rem)] items-center gap-2 select-none",
          )}
        >
          <span
            className={cn("w-[6px] h-[6px] rounded-full shrink-0", dotColor)}
            title={statusMessages[mapStatus] || t("panels.map.basemapStatus")}
          />
          <span className="shrink-0 text-sp-text-secondary">{status.label}</span>
          <span className="min-w-0 truncate font-mono tabular-nums text-sp-text">
            {fmt(canonicalLeafletLongitude(status.lng) ?? status.lng)}, {fmt(status.lat)} · Z{status.zoom}
          </span>
        </div>
      </>
    );
  }

  return (
    <>
      <div
        data-testid="map-coordinate-overlay"
        className="pointer-events-none absolute left-3 z-[520] max-w-[calc(100%-3rem)] truncate rounded-sp-sm border border-sp-line bg-sp-surface/95 px-2.5 py-1 text-[11px] text-sp-text shadow-overlay"
        style={{
          bottom: "max(1rem, calc(env(safe-area-inset-bottom) + 1rem))",
        }}
      >
        <span className="text-sp-text-secondary">{status.label}</span>
        <span className="ml-1.5 font-mono tabular-nums">
          {fmt(canonicalLeafletLongitude(status.lng) ?? status.lng)}, {fmt(status.lat)} · Z{status.zoom}
        </span>
      </div>
    </>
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

function LeafletMetricScaleBar({ onResolutionChange }: { onResolutionChange?: (resolution: number) => void }) {
  const map = useMap();
  const readResolution = useCallback(() => {
    if (typeof map.getCenter !== "function" || typeof map.getZoom !== "function") return 0;
    const center = map.getCenter();
    return metersPerPixel(center.lat, map.getZoom());
  }, [map]);
  useEffect(() => {
    const update = () => {
      const next = readResolution();
      if (next > 0) onResolutionChange?.(next);
    };
    if (typeof map.on !== "function") {
      update();
      return;
    }
    map.on("move zoom moveend zoomend resize", update);
    update();
    return () => {
      if (typeof map.off === "function") map.off("move zoom moveend zoomend resize", update);
    };
  }, [map, readResolution, onResolutionChange]);
  return null;
}

function GlobeMetricScaleBar({ status }: { status: GlobeMapStatus }) {
  const resolution = typeof status.resolution === "number" && Number.isFinite(status.resolution) && status.resolution > 0
    ? status.resolution
    : metersPerPixel(status.center[1], status.zoom, 512);
  return <MetricScaleBar resolution={resolution} />;
}

function UiSmokeMapChecks({ aoiOverlayRendered }: { aoiOverlayRendered: boolean }) {
  const map = useMap();

  useEffect(() => {
    if (!isUiSmokeMode()) return;
    const rect = map.getContainer().getBoundingClientRect();
    markUiSmoke("map_width", Math.round(rect.width));
    markUiSmoke("map_height", Math.round(rect.height));
    markUiSmoke("aoi_overlay_rendered", aoiOverlayRendered);
  }, [aoiOverlayRendered, map]);

  if (!isUiSmokeMode()) return null;
  return (
    <TileLayer
      key="ui-smoke-local-tile-error"
      url="./__insar_studio_ui_smoke_missing_tile__.svg"
      opacity={0}
      eventHandlers={{ tileerror: () => markUiSmoke("tile_error_handled", true) }}
    />
  );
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
  /** Native-derived render-only authority for the persisted AOI, when available. */
  aoiDisplayAuthority?: CoreAoiDisplayAuthorityProjection | null;
  sceneBbox?: Bbox | null;
  /** Search-result extents shown while exact administrative geometry is being resolved. */
  candidateBboxes?: Bbox[];
  scenes?: SceneRow[];
  selectedSceneId?: string | null;
  hoveredSceneId?: string | null;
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
  /** Vertical offset class for top-level map panel overlays (legend dock & stack popover) when a parent floating header occupies top-3. Defaults to "top-3". */
  topOverlayOffsetClass?: string;
  /** Disposable administrative candidate outline; never the working AOI. */
  adminPreviewGeometry?: Json | null;
  /** Real raster overlay (stitched XYZ mosaic PNG/GeoTIFF preview or GEE/XYZ tile layer). */
  geodataRasterOverlay?: GeodataRasterOverlaySpec | null;
  /** Offline local PMTiles archive loaded into 2D Leaflet. */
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
  /** Override top offset class for the declutter same-frame stack popover (e.g. top-14 to clear Agent top toggle bar). */
  stackPopoverTopClass?: string;
  /** Suppresses framebuffer resizing while a splitter or sidebar is moving. */
  resizeSuspended?: boolean;
  /** Read-only extra layers synced one-way from Agent conversations, rendered with provenance tags. */
  extraFootprintLayers?: readonly SyncedAgentMapLayer[];
  /** Unified layer-store workspace id; strict isolation between manual and agent workbenches. */
  mapWorkspaceId?: MapWorkspaceId;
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

/** Newer Zoom-to-Layer request always wins, whether it came from the panel, the parent or the store. */
export function resolveEffectiveFocusRequest(
  requests: { bbox: Bbox; nonce: number }[],
): { bbox: Bbox; nonce: number } | null {
  if (requests.length === 0) return null;
  return requests.reduce((best, candidate) =>
    candidate.nonce >= best.nonce ? candidate : best);
}

function WorkbenchMapComponent({
  bbox,
  aoiBbox,
  aoiGeometry,
  aoiName = translateNow("panels.map.customAoi"),
  aoiKind = translateNow("panels.map.customAoi"),
  demEnvelopeBbox = null,
  aoiDisplayAuthority = null,
  sceneBbox,
  candidateBboxes = [],
  scenes = [],
  selectedSceneId = null,
  hoveredSceneId = null,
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
  topOverlayOffsetClass = "top-3",
  adminPreviewGeometry = null,
  geodataRasterOverlay = null,
  localPmTiles,
  onLocalPmTilesChange,
  lockViewportOnSceneChange = false,
  subsetFootprintGeometries = [],
  subsetPreviewGeometry = null,
  subsetPreviewImageBbox = null,
  subsetPreviewImageUrl = null,
  subsetEffectiveGeometries = [],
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
  stackPopoverTopClass = "top-2",
  resizeSuspended = false,
  extraFootprintLayers = [],
  mapWorkspaceId = "manual",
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

  const flyToLocalPmTilesBounds = useCallback(
    (archive: LocalPmTilesInfo | null, targetMap: LeafletMap | null, crs: string) => {
      if (!archive || !targetMap) return;
      const [w, s, e, n] = archive.bounds;
      if (![w, s, e, n].every((v) => typeof v === "number" && Number.isFinite(v)) || e <= w || n <= s) {
        return;
      }
      const rawBbox: Bbox = { west: w, south: s, east: e, north: n };
      const projected = projectBboxForMapProvider(rawBbox, crs);
      targetMap.fitBounds(boundsFromBbox(projected), {
        padding: [24, 24],
        maxZoom: Math.max(archive.min_zoom, Math.min(18, archive.max_zoom)),
      });
    },
    [],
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
      persistWorkingAoi: true,
      featureIds,
      displayName,
      shouldCommit: isCurrent,
    });
    if (!isCurrent() || isCancelledWorkingAoiResult(result)) return false;
    applyDroppedVectorResult(result);
    return result.ok;
  }, [applyDroppedVectorResult]);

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

  const handleSetLayerAsAoi = useCallback(
    (layer: GeeMapLayerItem) => {
      const [west, south, east, north] = layer.bbox;
      const bbox: Bbox = { west, south, east, north, crs: "EPSG:4326" };
      const rectGeometry: Record<string, unknown> = {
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
      };
      const candidateGeometry =
        layer.aoiGeometry && typeof layer.aoiGeometry === "object"
          ? layer.aoiGeometry
          : rectGeometry;
      if (onVectorAoiImported) {
        onVectorAoiImported(candidateGeometry, bbox, layer.title);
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
    [onVectorAoiImported, t],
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
              const pushed = pushLocalGisResultToMapLayer(inspected);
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
  const [uncontrolledPlaceLabelMode, setUncontrolledPlaceLabelMode] = useState<PlaceLabelMode>("image");
  const placeLabelMode = placeLabelModeProp ?? uncontrolledPlaceLabelMode;
  const setPlaceLabelMode = useCallback(
    (next: PlaceLabelMode) => {
      if (placeLabelModeProp === undefined) setUncontrolledPlaceLabelMode(next);
      onPlaceLabelModeChange?.(next);
    },
    [placeLabelModeProp, onPlaceLabelModeChange],
  );
  const annotationPreference = useMemo<AnnotationOverlayPreference>(
    () => ({
      image: placeLabelMode === "image",
      vector: placeLabelMode === "vector",
      terrain: placeLabelMode === "terrain",
    }),
    [placeLabelMode],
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
        displayFootprint: footprint,
        footprint: projectSceneFootprintForMapProvider(footprint, providerCrs),
        index,
      }] : [];
    }),
    [aoiDisplayAuthority, aoiEnvelope, aoiGeometry, providerCrs, scenes, unsupportedAoiProjection],
  );
  const displaySceneUnion = useMemo(
    () => unionBbox(admittedSceneEntries.map((entry) => entry.displayFootprint.bbox)),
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
  const [leafletScaleResolution, setLeafletScaleResolution] = useState(0);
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
  const globeBasemapFallback = resolveGlobeBasemap(globeBasemapKey) !== globeBasemapKey;
  const [layersOpen, setLayersOpen] = useState(false);
  const [localGeodataRasterOverlay, setLocalGeodataRasterOverlay] =
    useState<GeodataRasterOverlaySpec | null>(null);
  const [geodataOverlayVisible, setGeodataOverlayVisible] = useState<boolean>(true);
  useEffect(() => {
    if (geodataRasterOverlay) {
      setLocalGeodataRasterOverlay(null);
      setGeodataOverlayVisible(true);
    }
  }, [geodataRasterOverlay]);
  const effectiveGeodataOverlay = localGeodataRasterOverlay ?? geodataRasterOverlay ?? null;
  const geeLayerSnap = useSyncExternalStore(
    subscribeGeeLayerStore,
    getGeeLayerStoreSnapshot,
    getGeeLayerStoreSnapshot,
  );
  const hasVisibleGeeRasterOverlay = geeLayerSnap.layers.some((layer) => layer.visible);
  const hasGlobeGeeConflict = globeMode && (
    hasVisibleGeeRasterOverlay || Boolean(swipeLeftLayer || swipeRightLayer)
  );

  // ------------------------------------------------------------------
  // Unified GIS Layer Store (production Variant A backing model)
  // ------------------------------------------------------------------
  const layerStoreSnapshot = useSyncExternalStore(
    subscribeMapLayerStore,
    getMapLayerStoreSnapshot,
    getMapLayerStoreSnapshot,
  );
  const gisWorkspace = selectWorkspaceState(layerStoreSnapshot, mapWorkspaceId);
  const gisRenderable = useMemo(
    () => selectRenderableLayersBottomUp(layerStoreSnapshot, mapWorkspaceId),
    [layerStoreSnapshot, mapWorkspaceId],
  );
  const gisRenderZIndexById = useMemo(() => {
    const byId: Record<string, number> = {};
    for (const layer of gisRenderable) byId[layer.id] = layer.renderZIndex;
    return byId;
  }, [gisRenderable]);
  const gisLayerById = useMemo(() => {
    const byId: Record<string, MapLayerRecord> = {};
    for (const id of gisWorkspace.orderedLayerIds) {
      const layer = gisWorkspace.layersById[id];
      if (layer) byId[id] = layer;
    }
    return byId;
  }, [gisWorkspace.orderedLayerIds, gisWorkspace.layersById]);
  const gisEffectiveVisible = useCallback(
    (layerId: string | null | undefined): boolean => {
      if (!layerId) return true;
      const layer = gisLayerById[layerId];
      return layer ? isLayerEffectivelyVisible(gisWorkspace, layer) : true;
    },
    [gisLayerById, gisWorkspace],
  );
  const gisLayerOpacity = useCallback(
    (layerId: string | null | undefined, fallback: number): number => {
      const layer = layerId ? gisLayerById[layerId] : null;
      return layer ? layer.opacity : fallback;
    },
    [gisLayerById],
  );
  const gisPaneZIndex = useCallback(
    (layerId: string | null | undefined, fallback: number): number | undefined => {
      if (!layerId) return undefined;
      const z = gisRenderZIndexById[layerId];
      return z === undefined ? fallback : z;
    },
    [gisRenderZIndexById],
  );
  // Declarative external overlays (e.g. InSAR velocity) rendered by both engines.
  const gisExternalOverlays = useMemo(
    () =>
      selectRenderableLayersBottomUp(layerStoreSnapshot, mapWorkspaceId).filter(
        (layer) => layer.external,
      ),
    [layerStoreSnapshot, mapWorkspaceId],
  );
  // Store-driven overrides handed to the GEE Leaflet renderer (visibility,
  // opacity, z-order and group hide), plus strict workspace isolation.
  // Built from ALL workspace GEE layers (including hidden groups/layers) so
  // hidden GEE groups explicitly pass visible=false / groupHidden=true.
  const geeStoreBridge = useMemo(() => {
    const layers: Record<string, { visible: boolean; opacity: number; zIndex: number | null; group?: MapLayerGroup }> = {};
    for (const id of gisWorkspace.orderedLayerIds) {
      const layer = gisWorkspace.layersById[id];
      if (!layer || !layer.id.startsWith("gee:")) continue;
      layers[layer.source.geeLayerId ?? layer.id] = {
        visible: isLayerEffectivelyVisible(gisWorkspace, layer),
        opacity: layer.opacity,
        zIndex: gisRenderZIndexById[layer.id] ?? null,
        group: layer.group,
      };
    }
    return {
      enabled: mapWorkspaceId === "manual",
      layers,
      groupHidden: {
        overlay: !gisWorkspace.groupVisible.overlay,
        vector: !gisWorkspace.groupVisible.vector,
      },
    };
  }, [gisWorkspace, gisRenderZIndexById, mapWorkspaceId]);

  const [gisFocusRequest, setGisFocusRequest] = useState<{ bbox: Bbox; nonce: number } | null>(null);
  const handleGisFocusBounds = useCallback((bbox: Bbox) => {
    setGisFocusRequest((current) => ({
      bbox,
      nonce: nextFocusSequence(),
    }));
  }, []);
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
  const gisViewportCommand = gisWorkspace.viewportCommand;
  const effectiveFocusBoundsRequest = resolveEffectiveFocusRequest([
    stampedParentFocus,
    gisFocusRequest,
    gisViewportCommand,
  ].filter((request): request is { bbox: Bbox; nonce: number } => request !== null));

  const handleGisToggleGeeLayer = useCallback((geeLayerId: string, visible: boolean) => {
    updateGeeMapLayer(geeLayerId, { visible });
  }, []);
  const handleGisOpacityGeeLayer = useCallback((geeLayerId: string, opacity: number) => {
    updateGeeMapLayer(geeLayerId, { opacity });
  }, []);
  const handleGisPinGeeLayer = useCallback((geeLayerId: string, pinned: boolean) => {
    updateGeeMapLayer(geeLayerId, { pinned });
  }, []);
  const handleGisRemoveGeeLayer = useCallback((geeLayerId: string) => {
    removeGeeMapLayer(geeLayerId);
  }, []);
  const handleGisClearUnpinnedGeeLayers = useCallback(() => {
    clearUnpinnedGeeMapLayers();
  }, []);
  const handleGisSwipeGeeChange = useCallback((patch: {
    enabled: boolean;
    leftLayerId: string | null;
    rightLayerId: string | null;
    positionPct: number;
  }) => {
    setGeeSwipeState(patch);
  }, []);
  const handleGisZoomGeeBbox = useCallback((bbox: Bbox) => {
    zoomToGeeBbox([bbox.west, bbox.south, bbox.east, bbox.north]);
  }, []);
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
  const hasGeodataOverlayAvailable = Boolean(
    effectiveGeodataOverlay &&
      !isGeodataOverlayDuplicatedByPinned &&
      (effectiveGeodataOverlay.tileUrlTemplate ||
        (effectiveGeodataOverlay.previewDataUrl && isValidBbox(renderedGeodataOverlayBbox))),
  );

  const derivedMapLayerInputs = useMemo<DerivedMapLayerInput[]>(() => {
    const inputs: DerivedMapLayerInput[] = [];
    if (isValidBbox(aoiBbox)) {
      inputs.push({
        id: "aoi:active",
        kind: "aoi",
        group: "vector",
        origin: "aoi",
        title: aoiName,
        subtitle: aoiKind,
        persistence: "system",
        visible: true,
        opacity: 1,
        pinned: true,
        removable: false,
        reorderable: false,
        swipeEligible: false,
        status: "ready",
        capabilities: { flat: true, globe: true },
        legend: { items: [{ label: translateNow("panels.map.customAoi"), color: "#facc15" }] },
        source: { bbox: aoiBbox },
      });
    }
    if (scenes.length > 0) {
      const footprintBboxes = scenes
        .map((scene) => scene.footprint_bbox)
        .filter((value): value is NonNullable<SceneRow["footprint_bbox"]> => isValidBbox(value));
      const unionBbox = footprintBboxes.length > 0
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
      inputs.push({
        id: "workbench:scene-footprints",
        kind: "scene_footprint",
        group: "vector",
        origin: "workbench",
        title: t("panels.map.layerManagerDefaultFootprintsTitle"),
        subtitle: `${scenes.length}`,
        persistence: "system",
        visible: true,
        opacity: 1,
        pinned: true,
        removable: false,
        reorderable: true,
        swipeEligible: false,
        status: "ready",
        capabilities: { flat: true, globe: true },
        legend: {
          items: [
            { label: orbitLabels?.ascending ?? t("panels.map.layerManagerLegendAscending"), color: MAP_ASC_COLOR },
            { label: orbitLabels?.descending ?? t("panels.map.layerManagerLegendDescending"), color: MAP_DESC_COLOR },
          ],
        },
        source: { bbox: unionBbox ?? sceneBbox ?? null },
      });
    }
    if (pinnedPreviews !== undefined) {
      for (const entry of pinnedPreviews) {
        inputs.push({
          id: `preview:${entry.identity}`,
          kind: "preview",
          group: "overlay",
          origin: "preview",
          title: entry.productKey || entry.sceneId,
          subtitle: entry.sceneId,
          persistence: "ephemeral",
          visible: true,
          opacity: 1,
          pinned: false,
          removable: false,
          reorderable: true,
          swipeEligible: true,
          status: "ready",
          capabilities: { flat: true, globe: true },
          legend: { items: [{ label: translateNow("panels.map.rasterLayerDefault"), color: "#0284c7" }] },
          source: {
            bbox: entry.bbox,
            imageUrl: entry.url,
            tileUrlTemplate: entry.tileLayer?.urlTemplate ?? null,
            sceneId: entry.sceneId,
          },
        });
      }
    }
    // Strict Manual vs Agent isolation: global GEE layers must never leak into
    // an isolated Agent workspace.
    if (mapWorkspaceId === "manual") {
      for (const geeLayer of geeLayerSnap.layers) {
        const isVector = Boolean(geeLayer.vectorGeoJson);
        inputs.push({
          id: `gee:${geeLayer.id}`,
          kind: isVector ? "gee_vector" : "gee_raster",
          group: isVector ? "vector" : "overlay",
          origin: "gee",
          title: geeLayer.title,
          subtitle: geeLayer.datasetId,
          persistence: "ephemeral",
          visible: geeLayer.visible,
          opacity: geeLayer.opacity,
          pinned: geeLayer.pinned,
          removable: true,
          reorderable: true,
          swipeEligible: !isVector,
          status: "ready",
          capabilities: { flat: true, globe: true },
          legend: {
            continuous: {
              min: geeLayer.visMin,
              max: geeLayer.visMax,
              unit: geeLayer.unit,
              palette: geeLayer.palette,
            },
          },
          source: {
            bbox: {
              west: geeLayer.bbox[0],
              south: geeLayer.bbox[1],
              east: geeLayer.bbox[2],
              north: geeLayer.bbox[3],
              crs: "EPSG:4326",
            } as Bbox,
            imageUrl: geeLayer.previewDataUrl,
            tileUrlTemplate: geeLayer.tileUrlTemplate,
            geeLayerId: geeLayer.id,
          },
        });
      }
    }
    for (const agentLayer of extraFootprintLayers) {
      inputs.push({
        id: `agent:${agentLayer.id}`,
        kind: "agent_synced",
        group: "vector",
        origin: "agent",
        title: agentLayer.sourceLabel || agentLayer.aoiLabel,
        subtitle: agentLayer.sessionTitle ?? undefined,
        persistence: "persistent",
        visible: agentLayer.visible,
        opacity: 1,
        pinned: true,
        removable: true,
        reorderable: true,
        swipeEligible: false,
        status: "ready",
        capabilities: { flat: true, globe: false },
        legend: { items: [{ label: t("panels.map.layerManagerLegendAgentSynced"), color: "#8b5cf6" }] },
        source: { bbox: agentLayer.aoiBbox ?? null, agentLayerId: agentLayer.id },
      });
    }
    if (hasGeodataOverlayAvailable && effectiveGeodataOverlay) {
      inputs.push({
        id: "geodata:active",
        kind: "dem_geodata",
        group: "overlay",
        origin: "geodata",
        title: effectiveGeodataOverlay.label || t("panels.map.layerManagerDefaultGeodataTitle"),
        subtitle: effectiveGeodataOverlay.tileUrlTemplate ? t("panels.map.layerManagerGeodataMosaic") : t("panels.map.rasterOverlayFallback"),
        persistence: "ephemeral",
        visible: geodataOverlayVisible,
        opacity: 0.88,
        pinned: false,
        removable: true,
        reorderable: true,
        swipeEligible: true,
        status: "ready",
        capabilities: { flat: true, globe: true },
        legend: { items: [{ label: effectiveGeodataOverlay.label || translateNow("panels.map.rasterLayerDefault"), color: "#d97706" }] },
        source: {
          bbox: effectiveGeodataOverlay.bbox ?? null,
          imageUrl: effectiveGeodataOverlay.previewDataUrl,
          tileUrlTemplate: effectiveGeodataOverlay.tileUrlTemplate,
        },
      });
    }
    if (activeLocalPmTiles) {
      const [w, s, e, n] = activeLocalPmTiles.bounds;
      inputs.push({
        id: "local:pmtiles",
        kind: "local_artifact",
        group: "overlay",
        origin: "local",
        title: activeLocalPmTiles.name,
        subtitle: activeLocalPmTiles.path,
        persistence: "ephemeral",
        visible: localPmTilesVisible,
        opacity: 1,
        pinned: false,
        removable: true,
        reorderable: true,
        swipeEligible: false,
        status: "ready",
        capabilities: { flat: true, globe: false },
        legend: { items: [{ label: t("panels.map.loadLocalPmTiles"), color: "#64748b" }] },
        source: {
          bbox: {
            west: w,
            south: s,
            east: e,
            north: n,
            crs: "EPSG:4326",
          } as Bbox,
        },
      });
    }
    inputs.push({
      id: "system:basemap",
      kind: "basemap",
      group: "overlay",
      origin: "workbench",
      title: t("panels.map.basemap"),
      subtitle: MAP_LAYERS[effectiveLayerKey]?.label ?? undefined,
      persistence: "system",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: {},
    });
    const labelsOn = MAP_ANNOTATION_PROVIDERS.some((annotation) =>
      effectiveAnnotations[ANNOTATION_PREFERENCE_KEY_BY_ROLE[annotation.z_index_role]],
    );
    inputs.push({
      id: "system:place-labels",
      kind: "place_labels",
      group: "vector",
      origin: "workbench",
      title: t("panels.map.annotation"),
      subtitle: labelsOn ? translateNow("panels.map.annotationShown") : translateNow("panels.map.annotationHidden"),
      persistence: "system",
      visible: labelsOn && hasTiandituToken && effectiveLayerKey !== "googleHybrid",
      authoritativeVisible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: false },
      legend: {},
      source: {},
    });
    inputs.push({
      id: "system:terrain",
      kind: "terrain",
      group: "overlay",
      origin: "workbench",
      title: t("panels.map.terrain3d"),
      subtitle: undefined,
      persistence: "system",
      visible: terrainEnabled,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: false, globe: true },
      legend: {},
      source: {},
    });
    return inputs;
  }, [
    mapWorkspaceId,
    aoiBbox, aoiName, aoiKind, scenes, sceneBbox, orbitLabels, pinnedPreviews,
    geeLayerSnap.layers, extraFootprintLayers, hasGeodataOverlayAvailable,
    effectiveGeodataOverlay, geodataOverlayVisible, activeLocalPmTiles, localPmTilesVisible,
    effectiveLayerKey, effectiveAnnotations, hasTiandituToken, terrainEnabled, t,
  ]);

  useEffect(() => {
    syncDerivedMapLayers(mapWorkspaceId, derivedMapLayerInputs);
  }, [mapWorkspaceId, derivedMapLayerInputs]);

  // Panel-driven terrain toggle feeds the globe terrain state (store -> renderer).
  const gisTerrainRecord = gisLayerById["system:terrain"];
  useEffect(() => {
    if (!gisTerrainRecord) return;
    setTerrainEnabled((current) => (current === gisTerrainRecord.visible ? current : gisTerrainRecord.visible));
  }, [gisTerrainRecord]);

  const geodataOverlayToggleChip = hasGeodataOverlayAvailable ? (
    <button
      type="button"
      data-testid="btn-toggle-geodata-raster-overlay"
      aria-pressed={geodataOverlayVisible}
      onClick={(e) => {
        e.stopPropagation();
        setGeodataOverlayVisible((prev) => !prev);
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
  const [mapApi, setMapApi] = useState<LeafletMap | null>(null);
  const [sceneTooltip, setSceneTooltip] = useState<SceneTooltipState | null>(null);
  const [mapHoveredSceneId, setMapHoveredSceneId] = useState<string | null>(null);
  const effectiveHoveredSceneId = mapHoveredSceneId ?? hoveredSceneId ?? null;
  const [aoiTooltip, setAoiTooltip] = useState<AoiTooltipState | null>(null);
  const sceneTooltipFrameRef = useRef<number | null>(null);
  const pendingSceneTooltipRef = useRef<SceneTooltipState | null>(null);
  const aoiTooltipFrameRef = useRef<number | null>(null);
  const pendingAoiTooltipRef = useRef<AoiTooltipState | null>(null);
  const scheduleSceneTooltip = useCallback((next: SceneTooltipState) => {
    pendingSceneTooltipRef.current = next;
    if (sceneTooltipFrameRef.current !== null) return;
    sceneTooltipFrameRef.current = window.requestAnimationFrame(() => {
      sceneTooltipFrameRef.current = null;
      const pending = pendingSceneTooltipRef.current;
      pendingSceneTooltipRef.current = null;
      if (pending) setSceneTooltip(pending);
    });
  }, []);
  const scheduleAoiTooltip = useCallback((next: AoiTooltipState) => {
    pendingAoiTooltipRef.current = next;
    if (aoiTooltipFrameRef.current !== null) return;
    aoiTooltipFrameRef.current = window.requestAnimationFrame(() => {
      aoiTooltipFrameRef.current = null;
      const pending = pendingAoiTooltipRef.current;
      pendingAoiTooltipRef.current = null;
      if (pending) setAoiTooltip(pending);
    });
  }, []);
  const hideSceneTooltip = useCallback(() => {
    pendingSceneTooltipRef.current = null;
    if (sceneTooltipFrameRef.current !== null) {
      window.cancelAnimationFrame(sceneTooltipFrameRef.current);
      sceneTooltipFrameRef.current = null;
    }
    setSceneTooltip(null);
  }, []);
  const hideAoiTooltip = useCallback(() => {
    pendingAoiTooltipRef.current = null;
    if (aoiTooltipFrameRef.current !== null) {
      window.cancelAnimationFrame(aoiTooltipFrameRef.current);
      aoiTooltipFrameRef.current = null;
    }
    setAoiTooltip(null);
  }, []);
  useEffect(() => () => {
    if (sceneTooltipFrameRef.current !== null) window.cancelAnimationFrame(sceneTooltipFrameRef.current);
    if (aoiTooltipFrameRef.current !== null) window.cancelAnimationFrame(aoiTooltipFrameRef.current);
  }, []);
  const onSceneSelectRef = useRef(onSceneSelect);
  useEffect(() => {
    onSceneSelectRef.current = onSceneSelect;
  }, [onSceneSelect]);

  const [activeStackScenes, setActiveStackScenes] = useState<SceneRow[] | null>(null);
  useEffect(() => {
    if (scenes.length === 0) {
      setActiveStackScenes(null);
      setMapHoveredSceneId(null);
      hideSceneTooltip();
      return;
    }
    setActiveStackScenes((prev) => {
      if (!prev) return prev;
      const visibleIds = new Set(scenes.map((s) => s.scene_id));
      const filtered = prev.filter((s) => visibleIds.has(s.scene_id));
      return filtered.length >= 2 ? filtered : null;
    });
  }, [hideSceneTooltip, scenes]);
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
      setMapHoveredSceneId(null);
      setLegendOpen(false);
    }
  }, []);
  const toggleLegend = useCallback(() => {
    const next = !legendOpenRef.current;
    setLegendOpen(next);
    if (next) {
      setActiveStackScenes(null);
      setMapHoveredSceneId(null);
      setLayersOpen(false);
    }
  }, []);

  useEffect(() => {
    if (!layersOpen) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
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
        setMapHoveredSceneId(null);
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
      setMapHoveredSceneId(null);
      setActiveStackScenes(null);
    };
    window.addEventListener("keydown", handleKeyDown);
    document.addEventListener("pointerdown", handlePointerDown, true);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
      document.removeEventListener("pointerdown", handlePointerDown, true);
    };
  }, [activeStackScenes]);

  const handleSceneSelect = useCallback(
    (sceneId: string) => {
      if (stackScenesFor) {
        const stack = stackScenesFor(sceneId);
        if (stack && stack.length >= 2) {
          setLayersOpen(false);
          setLegendOpen(false);
          setActiveStackScenes(stack);
          return;
        }
      }
      setActiveStackScenes(null);
      onSceneSelectRef.current?.(sceneId);
    },
    [stackScenesFor]
  );
  const handleSceneTooltipShow = useCallback((
    scene: SceneRow,
    index: number,
    footprint: SceneFootprintRenderModel,
    event: LeafletMouseEvent,
  ) => {
    hideAoiTooltip();
    setMapHoveredSceneId(sceneIdentity(scene));
    if (disableSceneHoverCard) {
      hideSceneTooltip();
      return;
    }
    scheduleSceneTooltip({
      scene: providerCrs === "GCJ-02"
        ? { ...scene, footprint_bbox: footprint.bbox }
        : scene,
      index,
      anchor: { x: event.containerPoint.x, y: event.containerPoint.y },
    });
  }, [disableSceneHoverCard, hideAoiTooltip, hideSceneTooltip, providerCrs, scheduleSceneTooltip]);
  const handleSceneTooltipHide = useCallback(() => {
    setMapHoveredSceneId(null);
    hideSceneTooltip();
  }, [hideSceneTooltip]);
  const handleAoiTooltipShow = useCallback((event: LeafletMouseEvent) => {
    hideSceneTooltip();
    scheduleAoiTooltip({ anchor: { x: event.containerPoint.x, y: event.containerPoint.y } });
  }, [hideSceneTooltip, scheduleAoiTooltip]);
  const handleAoiTooltipHide = hideAoiTooltip;
  const layerBackdropRef = useRef<HTMLDivElement | null>(null);
  const layerPanelRef = useRef<HTMLDivElement | null>(null);
  const visibleScenes = useMemo(() => {
    const baseScenes = admittedSceneEntries.slice(0, MAP_SCENE_DISPLAY_LIMIT);
    if (!selectedSceneId || baseScenes.some((entry) => sceneIdentity(entry.scene) === selectedSceneId)) {
      return baseScenes;
    }
    const selectedScene = admittedSceneEntries.find(
      (entry) => sceneIdentity(entry.scene) === selectedSceneId,
    );
    if (!selectedScene) return baseScenes;
    return [...baseScenes.slice(0, MAP_SCENE_DISPLAY_LIMIT - 1), selectedScene];
  }, [admittedSceneEntries, selectedSceneId]);
  const orderedSceneEntries = useMemo(() => {
    const entries = visibleScenes;
    const activeHover = effectiveHoveredSceneId ?? hoveredSceneId;
    if (!selectedSceneId && !activeHover) return entries;
    return [
      ...entries.filter(
        (entry) =>
          sceneIdentity(entry.scene) !== selectedSceneId &&
          sceneIdentity(entry.scene) !== activeHover
      ),
      ...entries.filter(
        (entry) =>
          activeHover &&
          sceneIdentity(entry.scene) === activeHover &&
          sceneIdentity(entry.scene) !== selectedSceneId
      ),
      ...entries.filter((entry) => sceneIdentity(entry.scene) === selectedSceneId),
    ];
  }, [effectiveHoveredSceneId, hoveredSceneId, selectedSceneId, visibleScenes]);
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
  const declutterLegendItems = useMemo(() => {
    if (!declutter) return [];
    const items: { key: string; dot: ReactNode; label: string }[] = [];

    if (aoiOverlayRendered) {
      items.push({
        key: "aoi",
        dot: <span className="w-2 h-2 rounded-full bg-[#eab308] ring-1 ring-amber-700/60 shrink-0" />,
        label: t("panels.map.legendAoiBoundary"),
      });
    }

    if (renderedDemEnvelopeBbox) {
      items.push({
        key: "dem",
        dot: (
          <span className="w-2 h-2 rounded-full bg-amber-500 ring-1 ring-amber-700/60 shrink-0" />
        ),
        label: t("panels.map.legendDemExtent"),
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
          dot: (
            <span
              className="w-2 h-2 rounded-full shrink-0"
              style={{ background: MAP_ASC_COLOR }}
            />
          ),
          label: orbitLabels?.ascending ?? t("panels.map.ascending"),
        });
      }
      if (hasDesc) {
        items.push({
          key: "desc",
          dot: (
            <span
              className="w-2 h-2 rounded-full shrink-0"
              style={{ background: MAP_DESC_COLOR }}
            />
          ),
          label: orbitLabels?.descending ?? t("panels.map.descending"),
        });
      }
      if (hasUnknown) {
        items.push({
          key: "unknown",
          dot: (
            <span
              className="w-2 h-2 rounded-full shrink-0"
              style={{ background: MAP_GENERAL_FOOTPRINT_COLOR }}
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
          dot: <span className="w-2 h-2 rounded-full shrink-0" style={{ background: "#8b5cf6" }} />,
          label: t("panels.map.optical"),
        });
      }
    }

    return items;
  }, [
    declutter,
    aoiOverlayRendered,
    renderedDemEnvelopeBbox,
    footprintCount,
    visibleScenes,
    hasOrbitDirection,
    orbitLabels,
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
          flyToLocalPmTilesBounds(info, mapApi, providerCrs);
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
    [flyToLocalPmTilesBounds, mapApi, providerCrs, t, updateActiveLocalPmTiles],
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
      flyToLocalPmTilesBounds(activeLocalPmTiles, mapApi, providerCrs);
    } else if (!nextId) {
      lastControlledPmTilesIdRef.current = null;
    }
  }, [activeLocalPmTiles, flyToLocalPmTilesBounds, mapApi, providerCrs]);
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
  const globeAttributionLayer = MAP_LAYERS[resolveGlobeBasemap(effectiveLayerKey)];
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
      const cleaned = clean(globeMode ? globeAttributionLayer.attribution : effectiveBaseAttribution);
      if (cleaned && !credits.includes(cleaned)) credits.push(cleaned);
    }
    if (globeMode) {
      for (const annotation of MAP_ANNOTATION_PROVIDERS) {
        const enabled = effectiveAnnotations[ANNOTATION_PREFERENCE_KEY_BY_ROLE[annotation.z_index_role]];
        if (enabled && hasTiandituToken && annotation.attribution) {
          const cleaned = clean(annotation.attribution);
          if (cleaned && !credits.includes(cleaned)) credits.push(cleaned);
        }
      }
      if (terrainEnabled && !credits.includes(TERRAIN_ATTRIBUTION)) credits.push(TERRAIN_ATTRIBUTION);
      return credits;
    }
    for (const annotation of MAP_ANNOTATION_PROVIDERS) {
      const enabled = effectiveAnnotations[ANNOTATION_PREFERENCE_KEY_BY_ROLE[annotation.z_index_role]];
      if (enabled && hasTiandituToken && annotation.attribution) {
        const cleaned = clean(annotation.attribution);
        if (cleaned && !credits.includes(cleaned)) credits.push(cleaned);
      }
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
    globeAttributionLayer,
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
    const fullBase = (globeMode ? globeAttributionLayer.attributionFull || globeAttributionLayer.attribution : effectiveBaseAttributionFull)
      .replaceAll("&copy;", "©")
      .replaceAll("&amp;", "&")
      .replaceAll("天地图", t("panels.mapAttribution.tianditu"))
      .replaceAll("高德地图", t("panels.mapAttribution.amap"))
      .trim();
    const extraCredits = attributionLayerCredits.slice(1);
    const parts = [globeMode ? "MapLibre" : "Leaflet", ...(fullBase ? [fullBase] : []), ...extraCredits];
    return parts.join(" · ");
  }, [globeMode, globeAttributionLayer, effectiveBaseAttributionFull, attributionLayerCredits, t]);

  const attributionLinks = useMemo(() => uniqueAttributionLinks([
    globeMode
      ? globeAttributionLayer.attributionFull || globeAttributionLayer.attribution
      : effectiveBaseAttributionFull,
    ...attributionLayerCredits,
  ]), [globeMode, globeAttributionLayer, effectiveBaseAttributionFull, attributionLayerCredits]);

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

  useEffect(() => {
    if (!layersOpen) return;
    for (const element of [layerBackdropRef.current, layerPanelRef.current]) {
      if (!element) continue;
      DomEvent.disableClickPropagation(element);
      DomEvent.disableScrollPropagation(element);
    }
  }, [layersOpen]);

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
        ? "w-[min(290px,calc(100%-12rem))]"
        : "w-[min(290px,calc(100%-14rem))]"
      : "w-[min(290px,calc(100%-4.25rem))]";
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
  const globeLayers = useMemo(() => {
    // Store-ordered 3D overlays: external rasters, geodata and previews follow
    // the live mapLayerStore z-order instead of a hardcoded array.
    const images: GlobeRasterOverlay[] = [];
    const externalVectors: { id: string; geojson: unknown; opacity: number }[] = [];
    const storeOverlayIds = new Set<string>();
    for (const layer of gisRenderable) {
      if (layer.kind === "external_raster") {
        if (!layer.source.bbox) continue;
        images.push({
          id: layer.id,
          bbox: layer.source.bbox,
          url: layer.source.imageUrl ?? undefined,
          tileUrlTemplate: layer.source.tileUrlTemplate ?? undefined,
          maxZoom: layer.source.maxZoom,
          opacity: layer.opacity,
        });
      } else if (layer.kind === "external_vector" && layer.source.geojson) {
        externalVectors.push({
          id: layer.id,
          geojson: layer.source.geojson,
          opacity: layer.opacity,
        });
      } else if (layer.kind === "preview" && layer.source.bbox) {
        storeOverlayIds.add(layer.id);
        images.push({
          id: layer.id,
          bbox: layer.source.bbox,
          url: layer.source.imageUrl ?? undefined,
          tileUrlTemplate: layer.source.tileUrlTemplate ?? undefined,
          opacity: layer.opacity,
        });
      } else if (layer.kind === "dem_geodata" && layer.id === "geodata:active" && hasGeodataOverlayAvailable && effectiveGeodataOverlay?.bbox) {
        storeOverlayIds.add("geodata:active");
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
        if (!gisEffectiveVisible(storeId)) continue;
        images.push({
          id: `preview-${entry.identity}`,
          bbox: entry.bbox,
          url: entry.tileLayer ? null : entry.url,
          tileUrlTemplate: entry.tileLayer?.urlTemplate,
          maxZoom: 15,
          attribution: entry.tileLayer?.attribution,
          opacity: gisLayerOpacity(storeId, 1),
        });
      }
    } else {
      if (previewTileLayerVisible && previewTileLayer && isValidBbox(previewBbox)) {
        images.push({
          id: `catalog-${previewTileLayer.identity}`,
          bbox: previewBbox,
          tileUrlTemplate: previewTileLayer.urlTemplate,
          maxZoom: 15,
          attribution: previewTileLayer.attribution,
        });
      } else if (previewMapVisible && preview?.url && isValidBbox(previewBbox)) {
        images.push({ id: "catalog-preview", bbox: previewBbox, url: preview.url });
      }
    }
    if (adminPreviewGeometry) {
      externalVectors.push({
        id: "admin-boundary-preview",
        geojson: adminPreviewGeometry,
        opacity: 0.9,
      });
    }
    const footprintsVisible = gisEffectiveVisible("workbench:scene-footprints");
    return buildGlobeLayers({
      aoiGeometry: gisEffectiveVisible("aoi:active") ? aoiGeometry : null,
      aoiBbox: gisEffectiveVisible("aoi:active") ? aoiBbox : null,
      scenes: footprintsVisible ? scenes : [],
      selectedSceneId,
      hoveredSceneId,
      images,
      externalVectors,
      aoiOpacity: gisLayerOpacity("aoi:active", 1),
      scenesOpacity: gisLayerOpacity("workbench:scene-footprints", 1),
    });
  }, [gisRenderable, gisEffectiveVisible, gisLayerOpacity, gisWorkspace.revision,
    hasGeodataOverlayAvailable, effectiveGeodataOverlay, pinnedPreviews,
    previewTileLayerVisible, previewTileLayer, previewBbox, previewMapVisible, preview?.url,
    aoiGeometry, aoiBbox, bbox, scenes, selectedSceneId, hoveredSceneId, adminPreviewGeometry]);

  return (
    <div
      ref={containerRef}
      data-base-layer={effectiveLayerKey}
      data-map-mode={globeMode ? "3d" : "2d"}
      data-carto-fallback={isCartoLayer && cartoFallbackActive ? "true" : "false"}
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
      {globeMode ? (
        <WorkbenchGlobeMap
          basemapKey={globeBasemapKey}
          tiandituToken={effectiveToken}
          fitBbox={displayFitBbox}
          layers={globeLayers}
          onSceneSelect={handleSceneSelect}
          onZoomControlsChange={setGlobeZoomControls}
          onStatusChange={setGlobeStatus}
          onContextMenuChange={setMapContextMenu}
          terrainEnabled={terrainEnabled}
          placeLabelMode={effectivePlaceLabelMode}
          drawMode={drawMode}
          drawActive={!isVisible || drawDisabled ? false : drawActive}
          clearEpoch={mapClearEpoch}
          onRectDraw={onRectDraw}
          onPolygonDraw={onPolygonDraw}
          onDrawActiveChange={onDrawActiveChange}
          loadRuntime={globeRuntimeLoader}
          loadImage={globeImageLoader}
          resizeSuspended={resizeSuspended}
          focusBoundsRequest={effectiveFocusBoundsRequest}
        />
      ) : (
      <MapContainer
        center={centerFromBbox(fitBbox)}
        zoom={10}
        maxZoom={21}
        scrollWheelZoom
        zoomControl={false}
        attributionControl={false}
        trackResize={false}
        className={cn("relative z-0 isolate h-full w-full", drawActive && "cursor-crosshair")}
      >
        {!declutter && <AttributionControl />}
        {gisEffectiveVisible("system:basemap") && (
        <>
        <TileLayer
          key={`base:${effectiveLayerKey}:${cartoFallbackActive ? "fallback" : "primary"}`}
          zIndex={MAP_TILE_Z_INDEX.base}
          url={effectiveBaseTileUrl}
          subdomains={effectiveBaseSubdomains}
          attribution={effectiveBaseAttribution}
          maxZoom={21}
          maxNativeZoom={isCartoLayer && cartoFallbackActive ? 16 : layer.maxZoom}
          bounds={[
            [-85.05112878, -540],
            [85.05112878, 540],
          ]}
          updateWhenIdle={false}
          updateWhenZooming={true}
          keepBuffer={4}
          detectRetina={false}
          eventHandlers={{
            load: () => setBaseTileRuntime((rt) => baseTileOnLoadEvent(rt)),
            tileload: () => setBaseTileRuntime((rt) => baseTileOnTileload(rt)),
            tileerror: () => {
              if (isCartoLayer && !cartoFallbackActive) {
                setBaseTileRuntime((rt) => {
                  if (rt.loadedCount === 0) {
                    setCartoFallbackActive(true);
                    return initialBaseTileRuntime();
                  }
                  return baseTileOnTileerror(rt);
                });
                return;
              }
              setBaseTileRuntime((rt) => baseTileOnTileerror(rt));
            },
          }}
        />
        <ParentZoomTilePrewarmer
          urlTemplate={effectiveBaseTileUrl}
          subdomains={effectiveBaseSubdomains}
          maxNativeZoom={isCartoLayer && cartoFallbackActive ? 16 : (layer.maxZoom ?? 18)}
          skipPrewarm={layer.requiresToken && tiandituToken.trim().length === 0}
        />
        {isCartoLayer && cartoFallbackActive && (
          <TileLayer
            key={`base-ref:${effectiveLayerKey}`}
            zIndex={MAP_TILE_Z_INDEX.base + 1}
            url={
              effectiveLayerKey === "cartoDark"
                ? "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Dark_Gray_Reference/MapServer/tile/{z}/{y}/{x}"
                : "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Light_Gray_Reference/MapServer/tile/{z}/{y}/{x}"
            }
            maxZoom={21}
            maxNativeZoom={16}
            bounds={[
              [-85.05112878, -540],
              [85.05112878, 540],
            ]}
            updateWhenIdle={false}
            updateWhenZooming={true}
            keepBuffer={4}
            detectRetina={false}
          />
        )}
        </>
        )}
        {pinnedPreviews !== undefined ? (
          !unsupportedAoiProjection &&
          pinnedPreviews.length > 0 && (
            <>
              {pinnedPreviews.map((entry) => {
                const previewLayerId = `preview:${entry.identity}`;
                if (!gisEffectiveVisible(previewLayerId)) return null;
                const displayEntryBbox = aoiEnvelope
                  ? shiftBboxToDisplayDomain(entry.bbox, aoiEnvelope)
                  : entry.bbox;
                const projectedEntryBbox = isValidBbox(displayEntryBbox)
                  ? projectBboxForMapProvider(displayEntryBbox, providerCrs)
                  : null;
                if (!isValidBbox(projectedEntryBbox)) return null;
                const entryOpacity = gisLayerOpacity(previewLayerId, 1);
                return (
                  <Pane
                    key={`gis-preview:${entry.identity}`}
                    name={`gis-preview:${entry.identity}`}
                    style={{
                      zIndex: gisPaneZIndex(previewLayerId, MAP_PREVIEW_PANE_Z_INDEX),
                      pointerEvents: "none",
                    }}
                  >
                    {entry.tileLayer ? (
                      <TileLayer
                        key={`pinned-tile:${entry.identity}`}
                        pane={`gis-preview:${entry.identity}`}
                        url={entry.tileLayer.urlTemplate}
                        bounds={boundsFromBbox(projectedEntryBbox)}
                        attribution={entry.tileLayer.attribution}
                        maxNativeZoom={
                          entry.tileLayer.urlTemplate.includes("landsat") || entry.tileLayer.urlTemplate.includes("hls")
                            ? 13
                            : 15
                        }
                        maxZoom={21}
                        opacity={entryOpacity}
                        updateWhenIdle
                        updateWhenZooming={false}
                        keepBuffer={2}
                        detectRetina={false}
                        referrerPolicy="no-referrer"
                      />
                    ) : null}
                    {entry.url ? (
                      <PreviewImageOverlay
                        key={`pinned-img:${entry.identity}`}
                        identity={entry.identity}
                        url={entry.url}
                        bounds={boundsFromBbox(projectedEntryBbox)}
                        footprintGeojson={
                          entry.footprintGeojson
                            ? projectGeometryForMapProvider(
                                (aoiEnvelope && !isFullWorldDisplayEnvelope(aoiEnvelope)
                                  ? shiftPolygonalGeojsonToLongitudeReference(entry.footprintGeojson as Json, aoiEnvelope) ??
                                    (entry.footprintGeojson as Json)
                                  : (entry.footprintGeojson as Json)) as any,
                                providerCrs,
                              )
                            : null
                        }
                        opacity={entryOpacity}
                        renderImage={({ url, bounds, opacity, className, clipPath, onLoad, onError }) => (
                          <ImageOverlay
                            pane={`gis-preview:${entry.identity}`}
                            url={url}
                            bounds={bounds}
                            opacity={opacity}
                            className={className}
                            clipPath={clipPath}
                            zIndex={MAP_TILE_Z_INDEX.preview}
                            interactive={false}
                            eventHandlers={{
                              add: (ev) => applyPreviewPolygonClip(ev.target, clipPath),
                              load: (ev) => {
                                applyPreviewPolygonClip(ev.target, clipPath);
                                onLoad();
                              },
                              error: () => {
                                onError();
                                onPinnedPreviewError?.(entry.sceneId);
                              },
                            }}
                          />
                        )}
                      />
                    ) : null}
                  </Pane>
                );
              })}
            </>
          )
        ) : (
          <>
            {previewTileLayerVisible && previewTileLayer && previewTileStatus !== "failed" && isValidBbox(renderedPreviewBbox) && (
              <Pane
                name="catalog-preview-tile-pane"
                style={{ zIndex: MAP_PREVIEW_PANE_Z_INDEX, pointerEvents: "none" }}
              >
                <TileLayer
                  key={`catalog-preview:${previewTileLayer.identity}`}
                  url={previewTileLayer.urlTemplate}
                  bounds={boundsFromBbox(renderedPreviewBbox!)}
                  attribution={previewTileLayer.attribution}
                  maxNativeZoom={
                    previewTileLayer.urlTemplate.includes("landsat") || previewTileLayer.urlTemplate.includes("hls")
                      ? 13
                      : 15
                  }
                  maxZoom={21}
                  opacity={1}
                  updateWhenIdle
                  updateWhenZooming={false}
                  keepBuffer={2}
                  detectRetina={false}
                  referrerPolicy="no-referrer"
                  eventHandlers={{
                    load: () => setPreviewTileRuntime((current) => current?.identity === previewTileLayer.identity
                      ? current.loadedCount > 0
                        ? { ...current, status: "ready" }
                        : current.errorCount > 0
                          ? { ...current, status: "failed" }
                          : current
                      : current),
                    tileload: () => setPreviewTileRuntime((current) => current?.identity === previewTileLayer.identity
                      ? {
                          ...current,
                          status: "ready",
                          loadedCount: current.loadedCount + 1,
                        }
                      : current),
                    tileerror: () => setPreviewTileRuntime((current) => {
                      if (current?.identity !== previewTileLayer.identity) return current;
                      if (current.status === "ready" || current.loadedCount > 0) return current;
                      const errorCount = current.errorCount + 1;
                      return {
                        ...current,
                        errorCount,
                        status: errorCount >= 4 ? "failed" : "loading",
                      };
                    }),
                  }}
                />
              </Pane>
            )}
            {previewMapVisible && preview?.url && isValidBbox(renderedPreviewBbox) && (
              <Pane
                name="catalog-preview-image-pane"
                style={{ zIndex: MAP_PREVIEW_PANE_Z_INDEX, pointerEvents: "none" }}
              >
                <PreviewImageOverlay
                  identity={`${preview.product_key}:${preview.url}`}
                  url={preview.url}
                  bounds={boundsFromBbox(renderedPreviewBbox)}
                  footprintGeojson={renderedPreviewGeometry}
                  renderImage={({ url, bounds, opacity, className, clipPath, onLoad, onError }) => (
                    <ImageOverlay
                      pane="catalog-preview-image-pane"
                      url={url}
                      bounds={bounds}
                      opacity={opacity}
                      className={className}
                      clipPath={clipPath}
                      zIndex={MAP_TILE_Z_INDEX.preview}
                      interactive={false}
                      eventHandlers={{
                        add: (ev) => applyPreviewPolygonClip(ev.target, clipPath),
                        load: (ev) => {
                          applyPreviewPolygonClip(ev.target, clipPath);
                          onLoad();
                        },
                        error: onError,
                      }}
                    />
                  )}
                />
              </Pane>
            )}
          </>
        )}
        {gisEffectiveVisible("geodata:active") &&
          geodataOverlayVisible &&
          hasGeodataOverlayAvailable &&
          effectiveGeodataOverlay && (
          <Pane
            name="geodata-raster-overlay-pane"
            style={{
              zIndex: gisPaneZIndex("geodata:active", MAP_PREVIEW_PANE_Z_INDEX + 1),
              pointerEvents: "none",
            }}
          >
            {effectiveGeodataOverlay.tileUrlTemplate && (
              <TileLayer
                key={`geodata-tile:${effectiveGeodataOverlay.id}`}
                pane="geodata-raster-overlay-pane"
                zIndex={MAP_TILE_Z_INDEX.preview + 1}
                url={effectiveGeodataOverlay.tileUrlTemplate}
                attribution={effectiveGeodataOverlay.attribution}
                bounds={
                  isValidBbox(renderedGeodataOverlayBbox)
                    ? boundsFromBbox(renderedGeodataOverlayBbox)
                    : [[-85, -180], [85, 180]]
                }
                {...({
                  noWrap: !(
                    isValidBbox(renderedGeodataOverlayBbox) &&
                    (renderedGeodataOverlayBbox.west < -180 ||
                      renderedGeodataOverlayBbox.east > 180)
                  ),
                } as Pick<L.TileLayerOptions, "noWrap">)}
                maxNativeZoom={effectiveGeodataOverlay.maxZoom ?? 20}
                maxZoom={21}
                opacity={gisLayerOpacity("geodata:active", 0.88)}
                updateWhenIdle
                updateWhenZooming={false}
                keepBuffer={0}
                detectRetina={false}
              />
            )}
            {effectiveGeodataOverlay.previewDataUrl &&
              isValidBbox(renderedGeodataOverlayBbox) && (
                <ImageOverlay
                  key={`geodata-img:${effectiveGeodataOverlay.id}`}
                  pane="geodata-raster-overlay-pane"
                  url={effectiveGeodataOverlay.previewDataUrl}
                  bounds={boundsFromBbox(renderedGeodataOverlayBbox)}
                  opacity={gisLayerOpacity("geodata:active", 0.88)}
                  zIndex={MAP_TILE_Z_INDEX.preview + 2}
                  interactive={false}
                  className="geodata-raster-image-overlay"
                />
              )}
          </Pane>
        )}
        <GeodataOverlayPaneClipper
          bbox={renderedGeodataOverlayBbox}
          polygons={aoiPolygons}
          enabled={Boolean(
            gisEffectiveVisible("geodata:active") &&
            geodataOverlayVisible &&
            hasGeodataOverlayAvailable &&
            effectiveGeodataOverlay,
          )}
        />
        {gisEffectiveVisible("geodata:active") &&
          geodataOverlayVisible &&
          hasGeodataOverlayAvailable &&
          effectiveGeodataOverlay &&
          isValidBbox(renderedGeodataOverlayBbox) &&
          renderedGeodataOverlayBbox.east - renderedGeodataOverlayBbox.west < 350 &&
          renderedGeodataOverlayBbox.north - renderedGeodataOverlayBbox.south < 165 && (
            <Pane
              name="geodata-overlay-boundary-pane"
              style={{ zIndex: MAP_PREVIEW_PANE_Z_INDEX + 3, pointerEvents: "none" }}
            >
              <AoiOverlay
                geometry={aoiGeometry}
                renderGeometry={renderedAoi}
                bbox={renderedGeodataOverlayBbox}
                suppressInteriorFill={true}
                renderPolygon={({ key, positions }) => (
                  <Polygon
                    key={`geodata-boundary:${key}`}
                    positions={positions!}
                    pathOptions={{
                      color: "#f59e0b",
                      weight: 2.5,
                      opacity: 0.95,
                      fill: false,
                      className: "geodata-preview-boundary-frame",
                    }}
                    interactive={false}
                  />
                )}
                renderRectangle={({ key, bounds }) => (
                  <Rectangle
                    key={`geodata-boundary:${key}`}
                    bounds={bounds!}
                    pathOptions={{
                      color: "#f59e0b",
                      weight: 2.5,
                      opacity: 0.95,
                      fill: false,
                      className: "geodata-preview-boundary-frame",
                    }}
                    interactive={false}
                  />
                )}
              />
            </Pane>
          )}
        {activeLocalPmTiles &&
          gisEffectiveVisible("local:pmtiles") &&
          localPmTilesVisible && (
            <Pane
              name="local-pmtiles-pane"
              style={{
                zIndex: gisPaneZIndex("local:pmtiles", MAP_PREVIEW_PANE_Z_INDEX + 2),
                pointerEvents: "none",
              }}
            >
            <LocalPmTilesLeafletLayer
              archive={activeLocalPmTiles}
              visible={localPmTilesVisible}
            />
          </Pane>
        )}
        {MAP_ANNOTATION_PROVIDERS.map((annotation) => {
          const enabled = effectiveAnnotations[ANNOTATION_PREFERENCE_KEY_BY_ROLE[annotation.z_index_role]];
          if (!enabled || !hasTiandituToken || !gisEffectiveVisible("system:place-labels")) return null;
          return (
          <TileLayer
            key={`annotation:${annotation.key}`}
            zIndex={MAP_TILE_Z_INDEX[annotation.z_index_role]}
            url={tileUrlWithUserToken(annotation.tile_url_template, effectiveToken)}
            subdomains={annotation.subdomains}
            attribution={annotation.attribution}
            maxZoom={21}
            maxNativeZoom={annotation.max_zoom ?? 18}
            updateWhenIdle={false}
            updateWhenZooming={true}
            keepBuffer={4}
            detectRetina={false}
          />
          );
        })}
        <MapApiBridge onReady={setMapApi} />
        <ResizeMapWithContainer suspended={resizeSuspended} />
        <FitToData
          bbox={fitBbox}
          aoiFocusBbox={aoiFocusBbox}
          lockViewportOnSceneChange={lockViewportOnSceneChange}
          focusBoundsRequest={effectiveFocusBoundsRequest}
        />
        {subsetFootprintGeometries.map((itemGeometry, index) => (
          <AoiOverlay
            key={`subset-footprint:${index}`}
            geometry={projectGeometryForMapProvider(itemGeometry, providerCrs)}
            bbox={null}
            renderPolygon={({ key, positions }) => (
              <Polygon
                key={key}
                positions={positions!}
                pathOptions={{
                  color: "#475569",
                  weight: 1.5,
                  dashArray: "5 4",
                  fillColor: "#64748b",
                  fillOpacity: 0.06,
                  className: "subset-scene-footprint",
                }}
                interactive={false}
              />
            )}
            renderRectangle={({ key, bounds }) => (
              <Rectangle
                key={key}
                bounds={bounds!}
                pathOptions={{
                  color: "#475569",
                  weight: 1.5,
                  dashArray: "5 4",
                  fillColor: "#64748b",
                  fillOpacity: 0.06,
                  className: "subset-scene-footprint",
                }}
                interactive={false}
              />
            )}
          />
        ))}
        {subsetPreviewImageUrl && isValidBbox(subsetPreviewImageBbox) && (
          <Pane
            name="subset-preview-image-pane"
            style={{ zIndex: MAP_PREVIEW_PANE_Z_INDEX, pointerEvents: "none" }}
          >
            <PreviewImageOverlay
              identity={`subset-preview:${subsetPreviewImageUrl}`}
              url={subsetPreviewImageUrl}
              bounds={boundsFromBbox(projectBboxForMapProvider(subsetPreviewImageBbox, providerCrs))}
              footprintGeojson={
                subsetPreviewGeometry
                  ? projectGeometryForMapProvider(subsetPreviewGeometry, providerCrs)
                  : null
              }
              renderImage={({ url, bounds, opacity, className, clipPath, onLoad, onError }) => (
                <ImageOverlay
                  pane="subset-preview-image-pane"
                  url={url}
                  bounds={bounds}
                  opacity={opacity}
                  className={className}
                  clipPath={clipPath}
                  zIndex={MAP_TILE_Z_INDEX.preview}
                  interactive={false}
                  eventHandlers={{
                    add: (ev) => applyPreviewPolygonClip(ev.target, clipPath),
                    load: (ev) => {
                      applyPreviewPolygonClip(ev.target, clipPath);
                      onLoad();
                    },
                    error: onError,
                  }}
                />
              )}
            />
          </Pane>
        )}
        {subsetPreviewGeometry && (
          <AoiOverlay
            geometry={projectGeometryForMapProvider(subsetPreviewGeometry, providerCrs)}
            bbox={null}
            renderPolygon={({ key, positions }) => (
              <Polygon
                key={`subset-preview:${key}`}
                positions={positions!}
                pathOptions={{
                  color: "#d97706",
                  weight: 2.2,
                  fillColor: "#f59e0b",
                  fillOpacity: 0.06,
                  className: "subset-preview-footprint",
                }}
                interactive={false}
              />
            )}
            renderRectangle={({ key, bounds }) => (
              <Rectangle
                key={`subset-preview:${key}`}
                bounds={bounds!}
                pathOptions={{
                  color: "#d97706",
                  weight: 2.2,
                  fillColor: "#f59e0b",
                  fillOpacity: 0.06,
                  className: "subset-preview-footprint",
                }}
                interactive={false}
              />
            )}
          />
        )}
        {subsetEffectiveGeometries.map((itemGeometry, index) => (
          <Pane
            key={`subset-effective-pane:${index}`}
            name={`subset-effective-pane-${index}`}
            style={{ zIndex: MAP_PREVIEW_PANE_Z_INDEX + 10, pointerEvents: "none" }}
          >
            <AoiOverlay
              geometry={projectGeometryForMapProvider(itemGeometry, providerCrs)}
              bbox={null}
              renderPolygon={({ key, positions }) => (
                <Polygon
                  key={`subset-effective:${index}:${key}`}
                  positions={positions!}
                  pathOptions={{
                    color: "#059669",
                    weight: 2.2,
                    fillColor: "#10b981",
                    fillOpacity: 0.2,
                    className: "subset-effective-intersection",
                  }}
                  interactive={false}
                />
              )}
              renderRectangle={({ key, bounds }) => (
                <Rectangle
                  key={`subset-effective:${index}:${key}`}
                  bounds={bounds!}
                  pathOptions={{
                    color: "#059669",
                    weight: 2.2,
                    fillColor: "#10b981",
                    fillOpacity: 0.2,
                    className: "subset-effective-intersection",
                  }}
                  interactive={false}
                />
              )}
            />
          </Pane>
        ))}
        {renderedCandidateBboxes.map((candidate, index) => (
          <Rectangle
            key={"admin-boundary-candidate:" + index + ":" + candidate.west + ":" + candidate.south + ":" + candidate.east + ":" + candidate.north}
            bounds={boundsFromBbox(candidate)}
            pathOptions={{
              color: "#0891b2",
              weight: 1.5,
              dashArray: "5 5",
              fillOpacity: 0.03,
              className: "admin-boundary-candidate",
            }}
            interactive={false}
          />
        ))}
        {isLocalDisplayBbox(renderedSceneBbox) && (
          <Rectangle
            bounds={boundsFromBbox(renderedSceneBbox)}
            pathOptions={{ color: "#f59e0b", weight: 2, dashArray: "8 5", fillOpacity: 0.08 }}
            interactive={false}
          />
        )}
        {renderedDemEnvelopeBbox && (
          <Rectangle
            bounds={boundsFromBbox(renderedDemEnvelopeBbox)}
            pathOptions={{
              color: "#d97706",
              weight: 3,
              dashArray: "9 6",
              fillColor: "#f59e0b",
              fillOpacity: 0.08,
              className: "dem-download-envelope",
            }}
            interactive={false}
          />
        )}
        <Pane
          name="aoi-boundary-pane"
          style={{
            zIndex: MAP_AOI_BOUNDARY_PANE_Z_INDEX,
            pointerEvents: "none",
            opacity: gisLayerOpacity("aoi:active", 1),
          }}
        >
          {(() => {
            const hasActiveRasterOverlay = Boolean(
              (previewMapVisible && preview?.url) ||
              (previewTileLayer?.urlTemplate && renderedPreviewBbox) ||
              (pinnedPreviews && pinnedPreviews.length > 0) ||
              (hasGeodataOverlayAvailable && geodataOverlayVisible) ||
              hasVisibleGeeRasterOverlay ||
              swipeLeftLayer ||
              swipeRightLayer,
            );
            return (
              <>
                {adminPreviewGeometry && (
                  <AoiOverlay
                    geometry={adminPreviewGeometry}
                    bbox={null}
                    suppressInteriorFill={hasActiveRasterOverlay}
                    renderPolygon={({ key, positions }) => (
                      <Polygon
                        key={`admin-preview:${key}`}
                        positions={positions!}
                        pathOptions={{
                          color: "#2563eb",
                          weight: 2.5,
                          dashArray: "6 5",
                          fill: !hasActiveRasterOverlay,
                          fillColor: "#2563eb",
                          fillOpacity: 0.12,
                          className: "admin-boundary-preview",
                        }}
                        interactive={false}
                      />
                    )}
                    renderRectangle={() => null}
                  />
                )}
                {gisEffectiveVisible("aoi:active") && (
                  <AoiOverlay
                    geometry={aoiGeometry}
                    renderGeometry={renderedAoi}
                    bbox={aoiOverlayBbox}
                    suppressInteriorFill={hasActiveRasterOverlay}
                    renderPolygon={({ key, positions, pathOptions }) => (
                    <Fragment key={key}>
                      <Polygon
                        positions={positions!}
                        pathOptions={{
                          color: "#ffffff",
                          weight: 5.5,
                          opacity: 0.85,
                          fill: false,
                          className: "aoi-overlay-halo",
                        }}
                        interactive={false}
                      />
                      <Polygon positions={positions!} pathOptions={pathOptions} interactive={false} />
                    </Fragment>
                  )}
                  renderRectangle={({ key, bounds, pathOptions }) => (
                    <Fragment key={key}>
                      <Rectangle
                        bounds={bounds!}
                        pathOptions={{
                          color: "#ffffff",
                          weight: 5,
                          opacity: 0.85,
                          fill: false,
                          className: "aoi-overlay-halo",
                        }}
                        interactive={false}
                      />
                      <Rectangle bounds={bounds!} pathOptions={pathOptions} interactive={false} />
                    </Fragment>
                  )}
                />
                )}
                {smokeAoiBbox && (
                  <AoiOverlay
                    geometry={null}
                    bbox={smokeAoiBbox}
                    variant="smoke"
                    suppressInteriorFill={hasActiveRasterOverlay}
                    renderPolygon={() => null}
                    renderRectangle={({ key, bounds, pathOptions }) => (
                      <Rectangle key={key} bounds={bounds!} pathOptions={pathOptions} interactive={false} />
                    )}
                  />
                )}
              </>
            );
          })()}
        </Pane>
        {!drawActive && aoiOverlayRendered && (
          <AoiOverlay
            geometry={aoiGeometry}
            renderGeometry={renderedAoi}
            bbox={aoiOverlayBbox}
            renderPolygon={({ key, positions, pathOptions }) => (
              <Polygon
                key={`aoi-hover:${key}`}
                positions={positions!}
                pathOptions={{
                  ...pathOptions,
                  color: "#0f766e",
                  opacity: 0.01,
                  weight: 14,
                  fill: false,
                  fillOpacity: 0,
                  className: "aoi-outline-hit-layer",
                }}
                bubblingMouseEvents={false}
                eventHandlers={{
                  mouseover: handleAoiTooltipShow,
                  mousemove: handleAoiTooltipShow,
                  mouseout: handleAoiTooltipHide,
                }}
              />
            )}
            renderRectangle={({ key, bounds, pathOptions }) => (
              <Rectangle
                key={`aoi-hover:${key}`}
                bounds={bounds!}
                pathOptions={{
                  ...pathOptions,
                  color: "#0f766e",
                  opacity: 0.01,
                  weight: 14,
                  fill: false,
                  fillOpacity: 0,
                  className: "aoi-outline-hit-layer",
                }}
                bubblingMouseEvents={false}
                eventHandlers={{
                  mouseover: handleAoiTooltipShow,
                  mousemove: handleAoiTooltipShow,
                  mouseout: handleAoiTooltipHide,
                }}
              />
            )}
          />
        )}
        {gisEffectiveVisible("workbench:scene-footprints") && (
          <Pane
            name="gis-scene-footprints"
            style={{
              zIndex: gisPaneZIndex("workbench:scene-footprints", MAP_SCENE_FOOTPRINTS_PANE_Z_INDEX),
            }}
          >
            {orderedSceneEntries.map(({ scene, footprint, index }) => {
              const identity = sceneIdentity(scene);
              return (
                <MapSceneFootprintEntry
                  key={identity}
                  scene={scene}
                  footprint={footprint}
                  index={index}
                  selected={identity === selectedSceneId}
                  hovered={identity === effectiveHoveredSceneId || identity === hoveredSceneId}
                  drawActive={drawActive}
                  paneName="gis-scene-footprints"
                  opacityScale={gisLayerOpacity("workbench:scene-footprints", 1)}
                  onSceneSelect={handleSceneSelect}
                  onTooltipShow={handleSceneTooltipShow}
                  onTooltipHide={handleSceneTooltipHide}
                />
              );
            })}
          </Pane>
        )}
        {extraFootprintLayers
          .filter((layer) => layer.visible && gisEffectiveVisible(`agent:${layer.id}`))
          .map((layer) => {
            const agentPaneName = `gis-agent:${layer.id}`;
            const agentOpacity = gisLayerOpacity(`agent:${layer.id}`, 1);
            return (
            <Fragment key={`synced-layer:${layer.id}`}>
              <Pane
                name={agentPaneName}
                style={{ zIndex: gisPaneZIndex(`agent:${layer.id}`, MAP_PREVIEW_PANE_Z_INDEX + 6) }}
              >
              {(layer.aoiGeometry || layer.aoiBbox) && (
                <AoiOverlay
                  geometry={layer.aoiGeometry ?? null}
                  bbox={layer.aoiBbox ?? undefined}
                  variant="normal"
                  renderPolygon={({ key, positions, pathOptions }) => (
                    <Polygon
                      key={`synced-aoi-${layer.id}:${key}`}
                      positions={positions!}
                      pathOptions={{
                        ...pathOptions,
                        pane: agentPaneName,
                        color: "#7c3aed",
                        weight: 2,
                        dashArray: "6 4",
                        fillColor: "#8b5cf6",
                        fillOpacity: 0.04 * agentOpacity,
                      }}
                      interactive={false}
                    />
                  )}
                  renderRectangle={({ key, bounds, pathOptions }) => (
                    <Rectangle
                      key={`synced-aoi-${layer.id}:${key}`}
                      bounds={bounds!}
                      pathOptions={{
                        ...pathOptions,
                        pane: agentPaneName,
                        color: "#7c3aed",
                        weight: 2,
                        dashArray: "6 4",
                        fillColor: "#8b5cf6",
                        fillOpacity: 0.04 * agentOpacity,
                      }}
                      interactive={false}
                    />
                  )}
                />
              )}
              {layer.scenes.slice(0, MAP_SCENE_DISPLAY_LIMIT).map((sc) => (
                <SceneFootprintLayer
                  key={`synced-scene-${layer.id}:${sceneProductKey(sc)}`}
                  scene={sc}
                  selected={false}
                  drawActive={drawActive}
                  renderPart={({ key, positions, className }) => (
                    <Polygon
                      key={`synced-${layer.id}:${key}`}
                      positions={positions}
                      pathOptions={{
                        pane: agentPaneName,
                        color: "#8b5cf6",
                        weight: 1.8,
                        opacity: 0.85 * agentOpacity,
                        dashArray: "4 3",
                        fillColor: "#8b5cf6",
                        fillOpacity: 0.06 * agentOpacity,
                        className: cn(className, "synced-agent-footprint"),
                      }}
                      interactive={false}
                    />
                  )}
                />
              ))}
            </Pane>
            </Fragment>
            );
          })}
        <GisExternalOverlayLayers
          overlays={gisExternalOverlays}
          paneZIndex={gisPaneZIndex}
        />
        <DrawLayer
          mode={drawMode}
          active={isVisible && !drawDisabled && drawActive}
          onRect={onRectDraw}
          onPolygon={onPolygonDraw}
          onPoint={onPointDraw}
        />
        <GeeMapLeafletOverlays
          swipeLeftLayer={swipeLeftLayer}
          swipeRightLayer={swipeRightLayer}
          swipePosition={swipePosition}
          storeBridge={geeStoreBridge}
        />
        <UiSmokeMapChecks aoiOverlayRendered={aoiOverlayRendered} />
        <MapStatusOverlay chrome={chrome} declutter={declutter} mapStatus={mapStatus} containerWidth={containerWidth} onContextMenuChange={setMapContextMenu} />
        <LeafletMetricScaleBar onResolutionChange={setLeafletScaleResolution} />
      </MapContainer>
      )}

      {globeMode && globeStatus && <GlobeStatusOverlay status={globeStatus} />}
      {mapContextMenu && (
        <MapContextMenuOverlay
          menu={mapContextMenu}
          onClose={() => setMapContextMenu(null)}
          onCenter={(lat, lng) => {
            if (globeMode) globeZoomControls?.centerAt(lng, lat);
            else mapApi?.setView([lat, lng], mapApi.getZoom(), { animate: true });
          }}
        />
      )}

      {globeToggleEnabled && globeMode && globeBasemapFallback && !declutter && (
        <div role="status" data-testid="globe-basemap-fallback-hint" className="pointer-events-none absolute left-14 top-2 z-[700] max-w-[min(26rem,calc(100%-1rem))] rounded-sp-md border border-sp-line bg-sp-surface/95 px-2.5 py-1.5 text-[11px] text-sp-text-secondary shadow-overlay">
          {t("panels.map.globeGcj02FallbackHint")}
        </div>
      )}

      {hasGlobeGeeConflict && !declutter && (
        <div role="status" data-testid="globe-gee-2d-hint" className="pointer-events-none absolute bottom-[8.5rem] left-3 z-[700] max-w-[min(26rem,calc(100%-1.5rem))] rounded-sp-md border border-sp-line bg-sp-surface/95 px-2.5 py-1.5 text-[11px] text-sp-text-secondary shadow-overlay">
          {t("panels.map.globeGee2dOnlyHint")}
        </div>
      )}

      {!hasGlobeGeeConflict && (
      <GeeLayerStackHud
        swipeLeftLayer={swipeLeftLayer}
        swipeRightLayer={swipeRightLayer}
        swipePosition={swipePosition}
        onSwipePositionChange={onSwipePositionChange}
        onClearSwipe={onClearSwipe}
        onSetLayerAsAoi={handleSetLayerAsAoi}
      />
      )}

      <BoundedSceneTooltip
        map={mapApi}
        state={disableSceneHoverCard || drawActive ? null : sceneTooltip}
        heading={orbitLabels?.heading}
        popupTitleMode={popupTitleMode}
        hideDownloadEntry={hideDownloadEntry}
        stackSize={
          sceneTooltip
            ? (stackSizeFor?.(sceneTooltip.scene.scene_id) ??
               stackScenesFor?.(sceneTooltip.scene.scene_id)?.length)
            : undefined
        }
      />
      <BoundedAoiTooltip
        map={mapApi}
        state={drawActive || sceneTooltip ? null : aoiTooltip}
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
              ? cn("left-14", stackPopoverTopClass, declutterStackWidthClass)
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
          {activeStackScenes && (
            <div
              ref={stackPopoverRef}
              role="dialog"
              aria-label={t("panels.map.sameTrackList")}
              className="pointer-events-auto flex flex-col min-h-0 max-h-full rounded-sp-md border border-sp-line bg-sp-surface shadow-overlay overflow-hidden w-full max-w-full min-w-0"
            >
              <div className="flex shrink-0 items-center justify-between px-3 py-2 border-b border-sp-line bg-sp-surface-muted select-none">
                <span className="text-[13px] font-semibold text-sp-text">
                  {t("panels.map.sameTrackStack", { scenes: activeStackScenes.length })}
                </span>
                <button
                  type="button"
                  onClick={() => {
                    setMapHoveredSceneId(null);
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
                onMouseLeave={() => setMapHoveredSceneId(null)}
              >
                {activeStackScenes.map((item) => {
                  const itemKey = sceneIdentity(item);
                  const isItemSelected = itemKey === selectedSceneId;
                  const isItemHovered = itemKey === effectiveHoveredSceneId;
                  const dateStr = item.acquisition_datetime?.slice(0, 10) || "-";
                  const hasOrbitDir = Boolean(item.orbit_direction?.trim());
                  const orbitDir = hasOrbitDir ? formatOrbitDirection(item.orbit_direction) : "";
                  const stackShortTag = describeSceneStack(item).shortTag;
                  const rawCloud = extractCloudCover(item);
                  return (
                    <button
                      key={item.scene_id}
                      type="button"
                      onMouseEnter={() => setMapHoveredSceneId(itemKey)}
                      onFocus={() => setMapHoveredSceneId(itemKey)}
                      onClick={() => {
                        setMapHoveredSceneId(null);
                        onSceneSelectRef.current?.(itemKey);
                      }}
                      title={sceneListLabel(item)}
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
                        {rawCloud !== null && (
                          <span className="text-[11px] text-sp-text-secondary shrink-0 tabular-nums">
                            {t("panels.map.cloudPctShort", { cloud: rawCloud.toFixed(0) })}
                          </span>
                        )}
                        <span className="font-mono text-sp-text-muted truncate">
                          {truncateMiddle(sceneListLabel(item), 24)}
                        </span>
                      </div>
                      {isItemSelected && (
                        <span className="text-[11px] font-semibold text-sp-accent shrink-0">{t("panels.map.selectedBadge")}</span>
                      )}
                    </button>
                  );
                })}
              </div>
            </div>
          )}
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
          map={mapApi}
          drawMode={drawMode}
          drawActive={!drawDisabled && drawActive}
          drawDisabled={drawDisabled}
          globeMode={globeMode}
          globeToggleEnabled={globeToggleEnabled}
          onToggleGlobe={() => {
            if (drawActive) onDrawActiveChange(false);
            setMapContextMenu(null);
            if (!globeMode) setGlobeStatus(null);
            setGlobeMode((current) => !current);
          }}
          layersOpen={layersOpen}
          onDrawModeChange={onDrawModeChange}
          onDrawActiveChange={onDrawActiveChange}
          onClearLayers={clearMapLayers}
          onToggleLayers={toggleLayers}
          onZoomIn={() => globeMode ? globeZoomControls?.zoomIn() : mapApi?.zoomIn()}
          onZoomOut={() => globeMode ? globeZoomControls?.zoomOut() : mapApi?.zoomOut()}
          declutter={declutter}
        />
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
            disabled={globeMode ? !globeZoomControls : !mapApi}
            onClick={() => (globeMode ? globeZoomControls?.zoomIn() : mapApi?.zoomIn())}
            className="w-8 h-8 rounded-sp-sm flex items-center justify-center text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover cursor-pointer transition-colors"
          >
            <Plus className="w-4 h-4" />
          </button>
          <button
            type="button"
            title={t("panels.map.zoomOut")}
            aria-label={t("panels.map.zoomOut")}
            disabled={globeMode ? !globeZoomControls : !mapApi}
            onClick={() => (globeMode ? globeZoomControls?.zoomOut() : mapApi?.zoomOut())}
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
        (!hideDefaultLegend && declutterLegendItems.length > 0) || topControls || geodataOverlayToggleChip || mapStatus !== "external_tiles_ready" || (globeMode && globeBasemapFallback) || hasGlobeGeeConflict ? (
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
                    "sp-dock-trigger flex h-7 shrink-0 w-full items-center justify-between gap-2 px-2.5 text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer select-none outline-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                    legendOpen && "text-sp-text font-medium",
                  )}
                >
                  <span ref={legendTriggerLeftRef} className="flex items-center gap-1.5 min-w-0">
                    <ListTree className="w-3.5 h-3.5 shrink-0" />
                    <span className="whitespace-nowrap">{t("panels.map.legend")}</span>
                    <span className="sp-dock-dots" aria-hidden="true">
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
                    <div
                      ref={legendGridContentRef}
                      data-testid="map-dock-legend-grid"
                      className={cn(
                        "grid gap-x-2 gap-y-0.5 px-2 pb-1.5 pt-1 text-xs w-max min-w-full border-t border-sp-divider",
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
            {hasGlobeGeeConflict && (
              <div role="status" data-testid="globe-gee-2d-hint" className="pointer-events-none max-w-[min(26rem,calc(100vw-1.5rem))] rounded-sp-md border border-sp-line bg-sp-surface/95 px-2.5 py-1.5 text-[11px] text-sp-text-secondary shadow-overlay">
                {t("panels.map.globeGee2dOnlyHint")}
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
              <span className="hidden shrink-0 items-center gap-1 text-amber-700 md:inline-flex dark:text-amber-300">
                <span className="h-2 w-2 rounded-full bg-[#eab308]" />
                {t("panels.map.legendAoiBoundary")}
              </span>
            )}
            {renderedDemEnvelopeBbox && (
              <span className="hidden shrink-0 items-center gap-1 text-amber-700 md:inline-flex dark:text-amber-300">
                <span className="h-2.5 w-2.5 rounded-full bg-amber-500 ring-1 ring-amber-700/60" />
                {t("panels.map.legendDemExtent")}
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
          <div className="flex items-center justify-center rounded-full border border-sp-line bg-sp-surface p-0.5 shadow-overlay">
            <button
              type="button"
              data-testid="camera-dock-compass"
              title={t("panels.map.resetNorthPitch")}
              aria-label={t("panels.map.resetNorthPitch")}
              onClick={() => globeZoomControls?.resetNorth()}
              className="flex h-8 w-8 select-none items-center justify-center rounded-full bg-sp-surface text-sp-text-secondary transition-colors hover:bg-sp-surface-muted hover:text-sp-text active:bg-sp-surface active:text-sp-text-secondary focus:bg-sp-surface focus-visible:bg-sp-surface focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sp-accent/40 cursor-pointer"
            >
              <svg viewBox="0 0 24 24" className="pointer-events-none h-[18px] w-[18px]" style={{ transform: `rotate(${-(globeStatus?.bearing ?? 0)}deg)` }} aria-hidden="true">
                <path d="M12 2.75 15.25 12 12 10.25 8.75 12Z" fill="#ef4444" style={{ fill: "#ef4444", fillOpacity: 1, stroke: "none" }} />
                <path d="M12 21.25 8.75 12 12 13.75 15.25 12Z" fill="#94a3b8" style={{ fill: "#94a3b8", fillOpacity: 1, stroke: "none" }} />
                <circle cx="12" cy="12" r="1.4" fill="#0f172a" style={{ fill: "#0f172a", fillOpacity: 1, stroke: "none" }} />
              </svg>
            </button>
          </div>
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
                setLayerVisibility(mapWorkspaceId, "system:terrain", next);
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

      {(declutter || globeMode) && (
        <div
          ref={attributionRef}
          onMouseEnter={() => setAttributionHovered(true)}
          onMouseLeave={() => setAttributionHovered(false)}
          className="pointer-events-auto absolute right-3 bottom-3 z-[520] flex max-w-[calc(100%-1.5rem)] items-center justify-end gap-2 select-none"
        >
          <div className="pointer-events-auto flex min-w-0 items-center gap-2">
            {globeMode && globeStatus ? (
              <GlobeMetricScaleBar status={globeStatus} />
            ) : !globeMode && leafletScaleResolution > 0 ? (
              <MetricScaleBar resolution={leafletScaleResolution} />
            ) : null}
            {attributionOpen && (
              <div
                className={cn(
                  MAP_CHIP_BASE_CLASS,
                  "sp-popover-blur-in origin-right flex min-w-0 max-w-[28rem] flex-wrap items-center gap-x-1 gap-y-0.5 text-[11px] select-none",
                )}
                title={attributionCreditsText}
              >
                <a
                  href={globeMode ? "https://maplibre.org/" : "https://leafletjs.com"}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="shrink-0 text-sp-text hover:underline cursor-pointer"
                  onClick={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    void openExternalUrl(globeMode ? "https://maplibre.org/" : "https://leafletjs.com");
                  }}
                >
                  {globeMode ? "MapLibre" : "Leaflet"}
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
      )}

      {layersOpen && (
        <div
          ref={layerBackdropRef}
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
          ref={layerPanelRef}
          data-testid="map-layers-popover"
          className={cn(
            "sp-popover-blur-in pointer-events-auto absolute z-[790] flex max-h-[calc(100%-64px)] flex-col",
            chrome === "panel" && !declutter
              ? isShortHeight
                ? "right-16 top-14 w-[min(290px,calc(100%-4.75rem))] max-h-[calc(100%-7rem)] origin-top-right"
                : "right-3 top-[8.25rem] w-[min(290px,calc(100%-1.5rem))] max-h-[calc(100%-11.75rem)] origin-top-right"
              : declutter
                ? cn("left-14 origin-top-left", declutterLayersWidthClass, declutterPopoverTopClass, declutterPopoverMaxHClass)
                : "left-16 top-[4.25rem] w-[min(290px,calc(100%-4.75rem))] max-h-[calc(100%-7.75rem)] origin-top-left",
          )}
          style={
            wrappedDockTopPx !== null
              ? { zIndex: 790, top: `${wrappedDockTopPx}px`, maxHeight: `calc(100% - ${wrappedDockTopPx + 56}px)` }
              : { zIndex: 790 }
          }
          onPointerDown={(event) => event.stopPropagation()}
          onPointerUp={(event) => event.stopPropagation()}
          onMouseDown={(event) => event.stopPropagation()}
          onMouseUp={(event) => event.stopPropagation()}
          onMouseMove={(event) => event.stopPropagation()}
          onWheel={(event) => event.stopPropagation()}
          onClick={(event) => event.stopPropagation()}
          onDoubleClick={(event) => event.stopPropagation()}
          onContextMenu={(event) => event.stopPropagation()}
        >
          <GisLayerManagerPanel
            workspaceId={mapWorkspaceId}
            swipeSupported={!globeMode && mapWorkspaceId === "manual"}
            footerSummary={{
              basemapLabel: MAP_LAYERS[effectiveLayerKey]?.label ?? effectiveLayerKey,
              labelsLabel: t(
                placeLabelMode === "off"
                  ? "panels.map.basemapLabelsNone"
                  : placeLabelMode === "image"
                    ? "panels.map.basemapLabelsImage"
                    : placeLabelMode === "vector"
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
            onToggleGeeLayer={handleGisToggleGeeLayer}
            onOpacityGeeLayer={handleGisOpacityGeeLayer}
            onPinGeeLayer={handleGisPinGeeLayer}
            onRemoveGeeLayer={handleGisRemoveGeeLayer}
            onClearUnpinnedGeeLayers={handleGisClearUnpinnedGeeLayers}
            onSwipeGeeChange={handleGisSwipeGeeChange}
            onZoomGeeBbox={handleGisZoomGeeBbox}
            onToggleAgentLayer={onToggleAgentLayer}
            onRemoveAgentLayer={onRemoveAgentLayer}
            onToggleGeodataVisible={(visible) => setGeodataOverlayVisible(visible)}
            onClearGeodataOverlay={onClearGeodataOverlay}
            onClearLocalPmTiles={() => updateActiveLocalPmTiles(null)}
            onClearPinnedPreviews={onClearPinnedPreviews}
            onRemovePinnedPreview={onRemovePinnedPreview}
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
              onClick={() => setLocalPmTilesVisible((prev) => !prev)}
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
                flyToLocalPmTilesBounds(activeLocalPmTiles, mapApi, providerCrs)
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
