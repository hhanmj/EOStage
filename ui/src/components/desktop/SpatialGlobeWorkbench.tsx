import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Compass,
  Crosshair,
  Eye,
  Film,
  Globe,
  Layers,
  Map as MapIcon,
  MapPin,
  Minus,
  Moon,
  Mountain,
  Move,
  Navigation,
  Orbit,
  PanelRightClose,
  PanelRightOpen,
  Pause,
  Play,
  Plus,
  Radar,
  RefreshCw,
  RotateCcw,
  Satellite,
  ScanLine,
  Search,
  Send,
  Bot,
  Sun,
  X,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { SpSelect, type SpSelectOption } from "@/components/ui/SpSelect";
import {
  getDesktopShellBridge,
  type DesktopShellBridge,
  type SarDistortionAnalysisResult,
  type SarDistortionStats,
  type SpatialOmmSatellite,
} from "@/lib/desktopShellBridge";
import {
  cacheSpatialOverlay,
  getCachedSpatialOverlay,
  getLatestStageAnnotations,
  hasLatestStageAnnotations,
  subscribeSpatialGlobeCommands,
  type SpatialGlobeCommand,
  type StageAnnotation,
} from "@/lib/spatial/spatialGlobeBus";
import {
  buildFullOrbitTrackSegments,
  predictAoiPasses,
  propagateLiveSatellites,
  satrecFromOmm,
  type AoiPassEvent,
  type LiveSatellitePoint,
} from "@/lib/spatial/passPredictor";
import {
  isCatalogEquivalent,
  OFFLINE_EO_ORBIT_SNAPSHOT,
  validateOnlineOrbitCatalog,
} from "@/lib/spatial/offlineOrbitSnapshot";
import { createOrbitPropagatorClient, type OrbitPropagatorClient } from "@/lib/spatial/orbitWorkerClient";
import { buildDayNightTerminatorGeoJson } from "@/lib/spatial/solarTerminator";
import type { SatelliteSensorCategory } from "@/lib/spatial/satelliteProfiles";
import {
  buildSpatialMapStyle,
  fetchSpatialOrbitCatalogWithDevFallback,
  isMapPointerOnGlobeSurface,
  isWebGlAvailable,
  loadMapLibreRuntime,
  normalizeSpatialBasemapKey,
  SPATIAL_BASEMAP_OPTIONS,
  type SpatialBasemapKey,
} from "@/lib/spatial/maplibreProtocol";
import {
  extractSceneQuicklookOverlay,
  getLocalizedScenarioAnnotations,
  sceneRowToGeoJsonFeature,
  STAGE_SCENARIOS,
  type StageScenario,
} from "@/lib/spatial/stageScenarios";
import type { Bbox, SceneRow } from "@/shell/api/types";
import type { GeodataRasterOverlaySpec } from "../WorkbenchMap";

export type SpatialGlobeWorkbenchProps = {
  workingAoi: Bbox | null;
  workingGeometry?: Record<string, unknown> | null;
  aoiLabel?: string | null;
  scenes?: SceneRow[];
  selectedSceneId?: string | null;
  agentSessionId?: string | null;
  onSelectScene?: (sceneId: string | null) => void;
  geodataRasterOverlay?: GeodataRasterOverlaySpec | null;
  dark?: boolean;
  mapLayerKey?: string;
  onMapLayerChange?: (key: string) => void;
  tiandituToken?: string | null;
  onApplyPresetAoi?: (bbox: Bbox, label: string) => void;
  onLocateAdminBoundary?: () => void;
  onOpenWorkbenchSearch?: (orbitDirection?: "ascending" | "descending" | null) => void;
  onAskAgent?: (
    prompt: string,
    options?: {
      autoSend?: boolean;
      context?: { label: string; geometry: Record<string, unknown>; aoi: Bbox };
    }
  ) => void;
};

type GlobeInspectorTab = "layers" | "passes" | "distortion";
type PointerNavMode = "pan" | "orbit";
type CameraView = {
  center: [number, number];
  zoom: number;
  pitch: number;
  bearing: number;
};
type OverlayRequestIdentity = {
  generation: number;
  sessionId: string | null;
  aoiKey: string;
};

type QuadCoords = [[number, number], [number, number], [number, number], [number, number]];

const TIMELINE_SPEEDS = [1, 60, 600, 3600] as const;
const TRANSPARENT_1PX_PNG =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVQI12NgAAIAAAUAAeImBZsAAAAASUVORK5CYII=";

function resolveBridgeSafe(): DesktopShellBridge | null {
  try {
    return getDesktopShellBridge();
  } catch {
    return null;
  }
}

function bboxToArray(b: Bbox): [number, number, number, number] {
  return [b.west, b.south, b.east, b.north];
}

function arrayToBbox(arr: [number, number, number, number]): Bbox {
  return {
    west: arr[0],
    south: arr[1],
    east: arr[2],
    north: arr[3],
    crs: "EPSG:4326",
  };
}

function normalizeBboxTuple(raw: unknown): [number, number, number, number] | null {
  let w: number | undefined;
  let s: number | undefined;
  let e: number | undefined;
  let n: number | undefined;
  if (Array.isArray(raw) && raw.length >= 4) {
    [w, s, e, n] = raw.slice(0, 4).map(Number);
  } else if (raw && typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    w = Number(obj.west);
    s = Number(obj.south);
    e = Number(obj.east);
    n = Number(obj.north);
  }
  if (
    typeof w === "number" &&
    typeof s === "number" &&
    typeof e === "number" &&
    typeof n === "number" &&
    Number.isFinite(w) &&
    Number.isFinite(s) &&
    Number.isFinite(e) &&
    Number.isFinite(n) &&
    w >= -180 &&
    e <= 180 &&
    s >= -90 &&
    n <= 90 &&
    w < e &&
    s < n
  ) {
    return [w, s, e, n];
  }
  return null;
}

function bboxTupleToQuadCoords(tuple: [number, number, number, number]): QuadCoords {
  const [w, s, e, n] = tuple;
  return [
    [w, n],
    [e, n],
    [e, s],
    [w, s],
  ];
}

function buildClippedCanvas(img: HTMLImageElement, swipeRatio: number | null): HTMLCanvasElement | null {
  if (typeof document === "undefined") return null;
  const srcW = img.naturalWidth || img.width;
  const srcH = img.naturalHeight || img.height;
  if (!srcW || !srcH) return null;
  const scale = Math.min(1, 1024 / Math.max(srcW, srcH));
  const w = Math.max(1, Math.round(srcW * scale));
  const h = Math.max(1, Math.round(srcH * scale));
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d");
  if (!ctx) return null;
  if (swipeRatio !== null && Number.isFinite(swipeRatio)) {
    const splitPx = Math.max(1, Math.min(w, Math.round(w * swipeRatio)));
    ctx.drawImage(img, 0, 0, srcW, srcH, 0, 0, w, h);
    ctx.clearRect(splitPx, 0, Math.max(0, w - splitPx), h);
  } else {
    ctx.drawImage(img, 0, 0, w, h);
  }
  return canvas;
}

function formatPassTime(ms: number): string {
  try {
    const d = new Date(ms);
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  } catch {
    return String(ms);
  }
}

function formatIsoClock(ms: number): string {
  try {
    return new Date(ms).toISOString().replace("T", " ").slice(0, 19) + " UTC";
  } catch {
    return String(ms);
  }
}

export function SpatialGlobeWorkbench({
  workingAoi,
  workingGeometry = null,
  aoiLabel,
  scenes = [],
  selectedSceneId = null,
  agentSessionId = null,
  onSelectScene,
  geodataRasterOverlay = null,
  dark = false,
  mapLayerKey,
  onMapLayerChange,
  tiandituToken = null,
  onApplyPresetAoi,
  onLocateAdminBoundary,
  onOpenWorkbenchSearch,
  onAskAgent,
}: SpatialGlobeWorkbenchProps) {
  const { locale, t } = useI18n();
  const webglSupported = useMemo(() => isWebGlAvailable(), []);
  const reducedMotion = useMemo(
    () =>
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches,
    [],
  );

  // ── Showcase Stage Layout & Dock ──
  const [dockOpen, setDockOpen] = useState<boolean>(true);
  const [cinemaMode, setCinemaMode] = useState<boolean>(false);
  const [activeTab, setActiveTab] = useState<GlobeInspectorTab>("distortion");
  const [activeScenarioId, setActiveScenarioId] = useState<string>("diexi");

  // ── Camera & MapLibre State (never fights user drag!) ──
  const [projection, setProjection] = useState<"globe" | "mercator">("globe");
  const [terrain3d, setTerrain3d] = useState<boolean>(true);
  const [hillshade, setHillshade] = useState<boolean>(true);
  const [terrainExaggeration, setTerrainExaggeration] = useState<number>(1.5);
  const [basemapKey, setBasemapKey] = useState<SpatialBasemapKey>(() =>
    normalizeSpatialBasemapKey(mapLayerKey ?? (dark ? "cartoDark" : "arcgisSatellite")),
  );
  const [pointerMode, setPointerMode] = useState<PointerNavMode>("pan");
  const [orbitTour, setOrbitTour] = useState<boolean>(false);
  const [addPinMode, setAddPinMode] = useState<boolean>(false);

  const [telemetry, setTelemetry] = useState<{
    lng: number | null;
    lat: number | null;
    zoom: number;
    pitch: number;
    bearing: number;
    elevM: number | null;
  }>(() => ({
    lng: workingAoi ? (workingAoi.west + workingAoi.east) / 2 : 103.68,
    lat: workingAoi ? (workingAoi.south + workingAoi.north) / 2 : 32.07,
    zoom: workingAoi ? 10.6 : 11.4,
    pitch: 56,
    bearing: -20,
    elevM: null,
  }));

  // ── Preset AOI fallback when no workbench AOI is active ──
  const [localAoiOverride, setLocalAoiOverride] = useState<{ bbox: Bbox; label: string } | null>(null);
  const workingAoiKey = workingAoi ? bboxToArray(workingAoi).join(",") : "";
  useEffect(() => {
    setLocalAoiOverride(null);
  }, [workingAoiKey]);
  const effectiveAoi = localAoiOverride?.bbox ?? workingAoi ?? STAGE_SCENARIOS[0].bbox;
  const defaultScenarioTitle =
    locale === "en"
      ? STAGE_SCENARIOS[0].titleEn
      : locale === "ja"
        ? STAGE_SCENARIOS[0].titleJa
        : STAGE_SCENARIOS[0].titleZh;
  const effectiveAoiLabel = localAoiOverride?.label ?? (workingAoi
    ? aoiLabel || `${workingAoi.west.toFixed(2)}, ${workingAoi.south.toFixed(2)}`
    : defaultScenarioTitle);

  // ── Stage Multi-Layer Visibility Controls ──
  const [showAoiLayer, setShowAoiLayer] = useState<boolean>(true);
  const [showFootprintsLayer, setShowFootprintsLayer] = useState<boolean>(true);
  const [showQuicklookLayer, setShowQuicklookLayer] = useState<boolean>(true);
  const [showThematicLayer, setShowThematicLayer] = useState<boolean>(true);
  const [showDistortionLayer, setShowDistortionLayer] = useState<boolean>(true);
  const [satellitesLive, setSatellitesLive] = useState<boolean>(true);
  const [showDayNight, setShowDayNight] = useState<boolean>(true);
  const [showAnnotationsLayer, setShowAnnotationsLayer] = useState<boolean>(true);
  const [pushbroomActive, setPushbroomActive] = useState<boolean>(false);
  const [swipePct, setSwipePct] = useState<number>(54);

  // ── SAR Distortion State ──
  const [orbitMode, setOrbitMode] = useState<"both" | "ascending" | "descending">("both");
  const [lookSide, setLookSide] = useState<"right" | "left">("right");
  const [incidenceDeg, setIncidenceDeg] = useState<number>(39);
  const [distortionBusy, setDistortionBusy] = useState<boolean>(false);
  const [distortionError, setDistortionError] = useState<string | null>(null);
  const [analysisResult, setAnalysisResult] = useState<SarDistortionAnalysisResult | null>(null);
  const [displayedOrbit, setDisplayedOrbit] = useState<"ascending" | "descending">("descending");
  const [overlayOpacity, setOverlayOpacity] = useState<number>(0.78);

  // ── Ephemeris & Orbital Timeline State (instant offline snapshot + silent background sync) ──
  const [catalogSats, setCatalogSats] = useState<SpatialOmmSatellite[]>(() => [
    ...OFFLINE_EO_ORBIT_SNAPSHOT,
  ]);
  const [catalogSource, setCatalogSource] = useState<string | null>(() =>
    t("shell.globe.catalogSourceSnapshot"),
  );
  const [catalogWarning, setCatalogWarning] = useState<string | null>(null);
  const [catalogBusy, setCatalogBusy] = useState<boolean>(false);
  const [catalogError, setCatalogError] = useState<string | null>(null);
  const [sensorFilter, setSensorFilter] = useState<"all" | SatelliteSensorCategory>("all");
  const [passWindowDir, setPassWindowDir] = useState<"future" | "past">("future");
  const [liveSats, setLiveSats] = useState<LiveSatellitePoint[]>([]);
  const [selectedPassId, setSelectedPassId] = useState<string | null>(null);
  const [selectedLiveNorad, setSelectedLiveNorad] = useState<number | null>(null);
  const [followSelectedSat, setFollowSelectedSat] = useState<boolean>(false);
  const [hoveredSatTip, setHoveredSatTip] = useState<{
    name: string;
    sensorLabel: string;
    altKm: number;
    velKmS: number;
    x: number;
    y: number;
  } | null>(null);

  const [timelinePlaying, setTimelinePlaying] = useState<boolean>(false);
  const [timelineSpeedIdx, setTimelineSpeedIdx] = useState<number>(2); // 600x default for visible orbital glide
  const [simOffsetMin, setSimOffsetMin] = useState<number>(0);
  const [timelineEpochMs, setTimelineEpochMs] = useState<number>(() => Date.now());
  const simTimeMs = timelineEpochMs + simOffsetMin * 60_000;
  const catalogSatsRef = useRef(catalogSats);
  catalogSatsRef.current = catalogSats;
  const orbitClientRef = useRef<OrbitPropagatorClient | null>(null);

  // ── Annotations & Stage Co-Pilot Command Bar ──
  const [stageAnnotations, setStageAnnotations] = useState<StageAnnotation[]>(() => {
    const busAnns = getLatestStageAnnotations(agentSessionId);
    return hasLatestStageAnnotations(agentSessionId)
      ? busAnns
      : getLocalizedScenarioAnnotations(STAGE_SCENARIOS[0], locale);
  });
  const [stagePromptText, setStagePromptText] = useState<string>("");

  // ── MapLibre Refs ──
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const mapContainerRef = useRef<HTMLDivElement | null>(null);
  const mapInstanceRef = useRef<import("maplibre-gl").Map | null>(null);
  const mapLibModuleRef = useRef<typeof import("maplibre-gl") | null>(null);
  const annotationMarkersRef = useRef<import("maplibre-gl").Marker[]>([]);
  const overlayRequestGenerationRef = useRef(0);
  const overlayRequestRef = useRef<OverlayRequestIdentity | null>(null);
  const sarRequestGenerationRef = useRef(0);
  const effectiveAoiKey = bboxToArray(effectiveAoi).join(",");
  const effectiveAoiKeyRef = useRef(effectiveAoiKey);
  effectiveAoiKeyRef.current = effectiveAoiKey;
  const agentSessionIdRef = useRef(agentSessionId);
  agentSessionIdRef.current = agentSessionId;
  const analysisKey = `${effectiveAoiKey}|${orbitMode}|${lookSide}|${incidenceDeg}`;
  const analysisKeyRef = useRef(analysisKey);
  analysisKeyRef.current = analysisKey;
  const invalidateOverlayRequest = useCallback(() => {
    overlayRequestGenerationRef.current += 1;
    overlayRequestRef.current = null;
    return overlayRequestGenerationRef.current;
  }, []);
  useEffect(() => {
    sarRequestGenerationRef.current += 1;
    const overlayRequest = overlayRequestRef.current;
    if (overlayRequest && overlayRequest.aoiKey !== effectiveAoiKey) {
      overlayRequestGenerationRef.current += 1;
      overlayRequestRef.current = null;
    }
    setAnalysisResult((current) =>
      current && current.bbox.join(",") !== effectiveAoiKey ? null : current
    );
    setDistortionError(null);
    setDistortionBusy(false);
  }, [effectiveAoiKey]);
  useEffect(() => {
    sarRequestGenerationRef.current += 1;
    setAnalysisResult(null);
    setDistortionError(null);
    setDistortionBusy(false);
  }, [orbitMode, lookSide, incidenceDeg]);
  useEffect(() => {
    overlayRequestGenerationRef.current += 1;
    overlayRequestRef.current = null;
    sarRequestGenerationRef.current += 1;
    const busAnnotations = getLatestStageAnnotations(agentSessionId);
    const nextAnnotations = hasLatestStageAnnotations(agentSessionId)
      ? busAnnotations
      : getLocalizedScenarioAnnotations(STAGE_SCENARIOS[0], locale);
    setStageAnnotations(nextAnnotations);
    setShowAnnotationsLayer(nextAnnotations.length > 0);
    setAnalysisResult(null);
    setDistortionError(null);
    setDistortionBusy(false);
    setShowDistortionLayer(false);
    setLocalAoiOverride(null);
  }, [agentSessionId, locale]);
  const styleBasemapRef = useRef<SpatialBasemapKey>(basemapKey);
  const styleTiandituTokenRef = useRef(tiandituToken);
  const tiandituTokenRef = useRef(tiandituToken);
  tiandituTokenRef.current = tiandituToken;
  const cameraInitializedRef = useRef<boolean>(false);
  const pendingCameraRef = useRef<
    | { kind: "fit"; bbox: Bbox; pitch?: number; bearing?: number; instant?: boolean }
    | { kind: "fly"; cam: Partial<CameraView>; instant?: boolean }
    | null
  >(null);
  const decodedImgCacheRef = useRef<Map<string, HTMLImageElement | "pending" | "error">>(new Map());
  const [imageDecodeTick, setImageDecodeTick] = useState<number>(0);
  const [mapReady, setMapReady] = useState<boolean>(false);
  const orbitDragStateRef = useRef<{
    active: boolean;
    startX: number;
    startY: number;
    startBearing: number;
    startPitch: number;
  } | null>(null);
  const lastTelemetryTsRef = useRef<number>(0);
  const followIntroUntilRef = useRef<number>(0);

  const flyCameraTo = useCallback(
    (cam: Partial<CameraView>, instant = false, opts?: { keepFollow?: boolean }) => {
      if (!opts?.keepFollow) {
        setFollowSelectedSat(false);
      }
      const map = mapInstanceRef.current;
      if (!map) {
        pendingCameraRef.current = { kind: "fly", cam, instant };
        return;
      }
      pendingCameraRef.current = null;
      const center = map.getCenter();
      const target = {
        center: cam.center ?? ([center.lng, center.lat] as [number, number]),
        zoom: cam.zoom ?? map.getZoom(),
        pitch: cam.pitch ?? map.getPitch(),
        bearing: cam.bearing ?? map.getBearing(),
      };
      if (instant || reducedMotion) {
        map.jumpTo(target);
      } else {
        map.easeTo({ ...target, duration: 900 });
      }
    },
    [reducedMotion],
  );

  const fitMapToBbox = useCallback(
    (b: Bbox, extra?: { pitch?: number; bearing?: number; instant?: boolean }) => {
      setFollowSelectedSat(false);
      const map = mapInstanceRef.current;
      if (!map) {
        pendingCameraRef.current = {
          kind: "fit",
          bbox: b,
          pitch: extra?.pitch,
          bearing: extra?.bearing,
          instant: extra?.instant,
        };
        return;
      }
      pendingCameraRef.current = null;
      map.fitBounds(
        [
          [b.west, b.south],
          [b.east, b.north],
        ],
        {
          padding: dockOpen && !cinemaMode ? { top: 76, bottom: 118, left: 48, right: 360 } : 56,
          pitch: extra?.pitch ?? (projection === "globe" && terrain3d ? 54 : 0),
          bearing: extra?.bearing ?? map.getBearing(),
          duration: extra?.instant || reducedMotion ? 0 : 850,
          maxZoom: 13.5,
        },
      );
    },
    [cinemaMode, dockOpen, projection, reducedMotion, terrain3d],
  );

  // Keep local basemap synced if parent explicitly changes mapLayerKey
  useEffect(() => {
    if (mapLayerKey) {
      setBasemapKey(normalizeSpatialBasemapKey(mapLayerKey));
    }
  }, [mapLayerKey]);

  // ── Apply Stage Scenario ──
  const handleSelectScenario = useCallback(
    (scenario: StageScenario) => {
      const localizedTitle =
        locale === "en" ? scenario.titleEn : locale === "ja" ? scenario.titleJa : scenario.titleZh;
      setActiveScenarioId(scenario.id);
      setOrbitTour(false);
      setFollowSelectedSat(false);
      invalidateOverlayRequest();
      effectiveAoiKeyRef.current = bboxToArray(scenario.bbox).join(",");
      setLocalAoiOverride({ bbox: scenario.bbox, label: localizedTitle });
      setStageAnnotations(getLocalizedScenarioAnnotations(scenario, locale));
      if (scenario.id !== "global_overview") {
        onApplyPresetAoi?.(scenario.bbox, localizedTitle);
      }
      if (scenario.id === "global_overview") {
        setProjection("globe");
      }
      flyCameraTo({
        center: scenario.center,
        zoom: scenario.zoom,
        pitch: projection === "globe" ? scenario.pitch : 0,
        bearing: scenario.bearing,
      });
    },
    [flyCameraTo, invalidateOverlayRequest, locale, onApplyPresetAoi, projection],
  );

  const applyOverlayResult = useCallback(
    (res: SarDistortionAnalysisResult, preferredOrbit?: "ascending" | "descending" | "both" | null) => {
      cacheSpatialOverlay(res);
      setAnalysisResult(res);
      setShowDistortionLayer(true);
      setDistortionError(null);
      if (preferredOrbit === "ascending" && res.ascending) {
        setDisplayedOrbit("ascending");
      } else if (preferredOrbit === "descending" && res.descending) {
        setDisplayedOrbit("descending");
      } else if (res.recommended_orbit === "ascending" && res.ascending) {
        setDisplayedOrbit("ascending");
      } else if (res.descending) {
        setDisplayedOrbit("descending");
      } else if (res.ascending) {
        setDisplayedOrbit("ascending");
      }
      if (!workingAoi && res.bbox?.length === 4) {
        const b = arrayToBbox(res.bbox);
        effectiveAoiKeyRef.current = bboxToArray(b).join(",");
        setLocalAoiOverride({
          bbox: b,
          label: `${b.west.toFixed(2)}, ${b.south.toFixed(2)}`,
        });
      }
    },
    [workingAoi],
  );

  // ── Subscribe to Agent Stage Direction & SAR Overlay Bus ──
  const handleSpatialCommand = useCallback(
    (cmd: SpatialGlobeCommand) => {
      if (cmd.type === "set_view") {
        if (cmd.projection) setProjection(cmd.projection);
        if (typeof cmd.terrain3d === "boolean") setTerrain3d(cmd.terrain3d);
        if (typeof cmd.satellitesLive === "boolean") setSatellitesLive(cmd.satellitesLive);
        if (typeof cmd.orbitTour === "boolean") setOrbitTour(cmd.orbitTour);
        if (typeof cmd.simTimeMs === "number" && Number.isFinite(cmd.simTimeMs)) {
          setTimelineEpochMs(cmd.simTimeMs);
          setSimOffsetMin(0);
          setTimelinePlaying(false);
        }
        if (cmd.orbitDirection) {
          setOrbitMode(cmd.orbitDirection);
          if (cmd.orbitDirection !== "both") {
            setDisplayedOrbit(cmd.orbitDirection);
          }
        }
        if (Array.isArray(cmd.annotations)) {
          setStageAnnotations(cmd.annotations);
          setShowAnnotationsLayer(cmd.annotations.length > 0);
        }
        if (cmd.bbox && cmd.bbox.length === 4) {
          const b = arrayToBbox(cmd.bbox);
          const nextAoiKey = bboxToArray(b).join(",");
          if (nextAoiKey !== effectiveAoiKeyRef.current) {
            invalidateOverlayRequest();
            effectiveAoiKeyRef.current = nextAoiKey;
            setAnalysisResult((current) =>
              current && current.bbox.join(",") !== nextAoiKey ? null : current
            );
          }
          setLocalAoiOverride({ bbox: b, label: `${b.west.toFixed(2)}, ${b.south.toFixed(2)}` });
          fitMapToBbox(b, {
            pitch: typeof cmd.pitchDeg === "number" ? cmd.pitchDeg : undefined,
            bearing: typeof cmd.bearingDeg === "number" ? cmd.bearingDeg : undefined,
          });
        } else if (
          typeof cmd.zoom === "number" ||
          typeof cmd.pitchDeg === "number" ||
          typeof cmd.bearingDeg === "number"
        ) {
          flyCameraTo({
            zoom: cmd.zoom,
            pitch: cmd.pitchDeg,
            bearing: cmd.bearingDeg,
          });
        }
        return;
      }

      if (cmd.type === "attach_overlay") {
        const requestGeneration = invalidateOverlayRequest();
        const requestBbox = cmd.bbox && cmd.bbox.length === 4 ? arrayToBbox(cmd.bbox) : null;
        const requestAoiKey = requestBbox
          ? bboxToArray(requestBbox).join(",")
          : effectiveAoiKeyRef.current;
        if (requestBbox) {
          effectiveAoiKeyRef.current = requestAoiKey;
        }
        const request: OverlayRequestIdentity = {
          generation: requestGeneration,
          sessionId: agentSessionId,
          aoiKey: requestAoiKey,
        };
        overlayRequestRef.current = request;
        const requestIsCurrent = () =>
          overlayRequestRef.current === request &&
          overlayRequestGenerationRef.current === request.generation &&
          request.aoiKey === effectiveAoiKeyRef.current &&
          request.sessionId === agentSessionIdRef.current;

        setActiveTab("distortion");
        setShowDistortionLayer(true);
        if (requestBbox) {
          setLocalAoiOverride({
            bbox: requestBbox,
            label: `${requestBbox.west.toFixed(2)}, ${requestBbox.south.toFixed(2)}`,
          });
          fitMapToBbox(requestBbox);
        }
        if (cmd.result) {
          overlayRequestRef.current = null;
          if (requestBbox && cmd.result.bbox.join(",") !== request.aoiKey) {
            setAnalysisResult(null);
            setShowDistortionLayer(false);
            setDistortionError(t("shell.globe.overlayUnavailable"));
            return;
          }
          applyOverlayResult(cmd.result, cmd.orbitDirection ?? cmd.recommendedOrbit ?? null);
          return;
        }
        const cached = getCachedSpatialOverlay(cmd.overlayId);
        if (cached) {
          overlayRequestRef.current = null;
          if (requestBbox && cached.bbox.join(",") !== request.aoiKey) {
            setAnalysisResult(null);
            setShowDistortionLayer(false);
            setDistortionError(t("shell.globe.overlayUnavailable"));
            return;
          }
          applyOverlayResult(cached, cmd.orbitDirection ?? cmd.recommendedOrbit ?? null);
          return;
        }
        const bridge = resolveBridgeSafe();
        const spatial = bridge?.application?.spatial;
        if (!spatial) {
          overlayRequestRef.current = null;
          setAnalysisResult(null);
          setShowDistortionLayer(false);
          setDistortionError(t("shell.globe.overlayUnavailable"));
          return;
        }
        void spatial
          .getOverlay(cmd.overlayId)
          .then((fetched) => {
            if (!requestIsCurrent()) return;
            overlayRequestRef.current = null;
            if (fetched) {
              if (requestBbox && fetched.bbox.join(",") !== request.aoiKey) {
                setAnalysisResult(null);
                setShowDistortionLayer(false);
                setDistortionError(t("shell.globe.overlayUnavailable"));
                return;
              }
              applyOverlayResult(fetched, cmd.orbitDirection ?? cmd.recommendedOrbit ?? null);
            } else {
              setAnalysisResult(null);
              setShowDistortionLayer(false);
              setDistortionError(t("shell.globe.overlayUnavailable"));
            }
          })
          .catch(() => {
            if (!requestIsCurrent()) return;
            overlayRequestRef.current = null;
            setAnalysisResult(null);
            setShowDistortionLayer(false);
            setDistortionError(t("shell.globe.overlayUnavailable"));
          });
      }
    },
    [agentSessionId, applyOverlayResult, fitMapToBbox, flyCameraTo, invalidateOverlayRequest, t],
  );

  useEffect(() => {
    const unsubscribe = subscribeSpatialGlobeCommands(handleSpatialCommand, {
      sessionId: agentSessionId,
    });
    return () => {
      unsubscribe();
      overlayRequestGenerationRef.current += 1;
      overlayRequestRef.current = null;
      sarRequestGenerationRef.current += 1;
    };
  }, [handleSpatialCommand, agentSessionId]);

  // ── Live Catalog & Pass Calculation (offline snapshot instant-start + validated silent sync) ──
  const syncOrbitCatalog = useCallback(
    async (forceRefresh = false, opts?: { silent?: boolean }) => {
      const bridge = resolveBridgeSafe();
      const silent = Boolean(opts?.silent);
      if (!silent) {
        setCatalogBusy(true);
        setCatalogError(null);
      }
      try {
        const resp = await fetchSpatialOrbitCatalogWithDevFallback(bridge, forceRefresh);
        const check = validateOnlineOrbitCatalog(
          resp.satellites ?? [],
          OFFLINE_EO_ORBIT_SNAPSHOT,
          { requireCompleteness: silent },
        );
        if (!check.ok) {
          if (!silent) {
            setCatalogError(check.reason ?? "Empty orbit catalog");
          }
          return;
        }
        if (!isCatalogEquivalent(catalogSatsRef.current, check.validSatellites)) {
          setCatalogSats(check.validSatellites);
        }
        setCatalogSource(resp.source || "CelesTrak GP");
        setCatalogWarning(resp.warning_zh ?? null);
        setSatellitesLive(true);
      } catch (err) {
        if (!silent) {
          setCatalogError(err instanceof Error ? err.message : String(err));
        }
      } finally {
        if (!silent) {
          setCatalogBusy(false);
        }
      }
    },
    [],
  );

  // Silent background refresh after initial snapshot paint
  useEffect(() => {
    const timer = window.setTimeout(() => {
      void syncOrbitCatalog(false, { silent: true });
    }, 150);
    return () => window.clearTimeout(timer);
  }, [syncOrbitCatalog]);

  // Off-main-thread Web Worker lifecycle (coalesced propagation + synchronous test fallback)
  useEffect(() => {
    const client = createOrbitPropagatorClient();
    orbitClientRef.current = client;
    client.setCatalog(catalogSatsRef.current);
    return () => {
      client.dispose();
      if (orbitClientRef.current === client) {
        orbitClientRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    orbitClientRef.current?.setCatalog(catalogSats);
  }, [catalogSats]);

  // Timeline playback ticker (respects reducedMotion cleanly)
  useEffect(() => {
    if (!timelinePlaying || reducedMotion) return;
    const speed = TIMELINE_SPEEDS[timelineSpeedIdx] ?? 600;
    const tickMs = 200;
    const deltaMin = (speed * tickMs) / 60_000;
    const timer = window.setInterval(() => {
      setSimOffsetMin((prev) => Math.max(-7 * 1440, Math.min(7 * 1440, prev + deltaMin)));
    }, tickMs);
    return () => window.clearInterval(timer);
  }, [timelinePlaying, timelineSpeedIdx, reducedMotion]);

  // Propagate live satellites via Web Worker at simulated clock `simTimeMs`
  useEffect(() => {
    if (!satellitesLive || catalogSats.length === 0) {
      setLiveSats([]);
      return;
    }
    let cancelled = false;
    const client = orbitClientRef.current;
    if (client) {
      client.propagate(simTimeMs, 260, (points) => {
        if (!cancelled) {
          setLiveSats(points);
        }
      });
    } else {
      setLiveSats(propagateLiveSatellites(catalogSats, simTimeMs, 260));
    }
    return () => {
      cancelled = true;
    };
  }, [satellitesLive, catalogSats, simTimeMs]);

  const simMinuteBucket = Math.floor(simTimeMs / 60_000);

  const solarTerminatorGeo = useMemo<GeoJSON.FeatureCollection>(() => {
    if (!showDayNight) {
      return { type: "FeatureCollection", features: [] };
    }
    return buildDayNightTerminatorGeoJson(simMinuteBucket * 60_000);
  }, [showDayNight, simMinuteBucket]);

  const selectedLiveSat = useMemo(
    () =>
      selectedLiveNorad !== null
        ? liveSats.find((s) => s.noradId === selectedLiveNorad) ?? null
        : null,
    [liveSats, selectedLiveNorad],
  );

  const selectedOrbitSegments = useMemo<Array<Array<[number, number]>>>(() => {
    if (!satellitesLive || selectedLiveNorad === null) return [];
    const omm = catalogSats.find((s) => Number(s.NORAD_CAT_ID) === selectedLiveNorad);
    if (!omm) return [];
    const rec = satrecFromOmm(omm);
    if (!rec) return [];
    const revs = Number(omm.MEAN_MOTION ?? 14.5);
    const periodMin = Number.isFinite(revs) && revs > 0 ? 1440 / revs : 98;
    return buildFullOrbitTrackSegments(rec, simMinuteBucket * 60_000, periodMin);
  }, [satellitesLive, selectedLiveNorad, catalogSats, simMinuteBucket]);

  // Camera tracking when "Follow Sat" is active (automatically yields to user drag/zoom)
  useEffect(() => {
    if (!followSelectedSat || !selectedLiveSat) return;
    if (performance.now() < followIntroUntilRef.current) return;
    const map = mapInstanceRef.current;
    if (!map) return;
    if (reducedMotion) {
      map.jumpTo({ center: [selectedLiveSat.lon, selectedLiveSat.lat] });
    } else {
      map.easeTo({ center: [selectedLiveSat.lon, selectedLiveSat.lat], duration: 220 });
    }
  }, [followSelectedSat, selectedLiveSat, reducedMotion]);

  const aoiCenter = useMemo(
    () => ({
      lat: (effectiveAoi.south + effectiveAoi.north) / 2,
      lon: (effectiveAoi.west + effectiveAoi.east) / 2,
    }),
    [effectiveAoi],
  );

  const computedPasses = useMemo<AoiPassEvent[]>(() => {
    if (catalogSats.length === 0) return [];
    const base = timelineEpochMs;
    const sevenDaysMs = 7 * 86_400_000;
    const t0 = passWindowDir === "past" ? base - sevenDaysMs : base;
    const t1 = passWindowDir === "past" ? base : base + sevenDaysMs;
    const list = predictAoiPasses(catalogSats, aoiCenter, t0, t1, sensorFilter);
    return passWindowDir === "past" ? [...list].reverse().slice(0, 40) : list.slice(0, 40);
  }, [catalogSats, aoiCenter, passWindowDir, sensorFilter, timelineEpochMs]);

  const selectedPass = useMemo(
    () => computedPasses.find((p) => p.id === selectedPassId) ?? computedPasses[0] ?? null,
    [computedPasses, selectedPassId],
  );

  const selectedScene = useMemo(
    () => scenes.find((s) => s.scene_id === selectedSceneId) ?? scenes[0] ?? null,
    [scenes, selectedSceneId],
  );

  const activeQuicklook = useMemo(
    () => (showQuicklookLayer ? extractSceneQuicklookOverlay(selectedScene) : null),
    [selectedScene, showQuicklookLayer],
  );

  // ── SAR Distortion Action ──
  const handleRunSarDistortion = useCallback(async () => {
    const bridge = resolveBridgeSafe();
    const spatial = bridge?.application?.spatial;
    if (!spatial) {
      setDistortionError(t("shell.globe.desktopOnlyDistortionError"));
      return;
    }
    setDistortionBusy(true);
    setDistortionError(null);
    const requestGeneration = ++sarRequestGenerationRef.current;
    const requestAnalysisKey = analysisKey;
    try {
      const res = await spatial.analyzeSarDistortion({
        bbox: bboxToArray(effectiveAoi),
        orbit_direction: orbitMode,
        look_side: lookSide,
        incidence_angle_deg: incidenceDeg,
        foreshortening_slope_deg: 12.0,
      });
      if (
        requestGeneration === sarRequestGenerationRef.current &&
        requestAnalysisKey === analysisKeyRef.current
      ) {
        applyOverlayResult(res, orbitMode === "both" ? null : orbitMode);
      }
    } catch (err) {
      if (requestGeneration === sarRequestGenerationRef.current) {
        setDistortionError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (requestGeneration === sarRequestGenerationRef.current) {
        setDistortionBusy(false);
      }
    }
  }, [effectiveAoi, analysisKey, orbitMode, lookSide, incidenceDeg, applyOverlayResult, t]);

  const activeOrbitOverlay = useMemo(() => {
    if (!analysisResult) return null;
    if (displayedOrbit === "ascending") {
      return analysisResult.ascending ?? analysisResult.descending ?? null;
    }
    return analysisResult.descending ?? analysisResult.ascending ?? null;
  }, [analysisResult, displayedOrbit]);

  const lastRasterSigRef = useRef<Record<string, string>>({});

  const ensureDecodedImage = useCallback((url: string): HTMLImageElement | null => {
    const cached = decodedImgCacheRef.current.get(url);
    if (cached && cached !== "pending" && cached !== "error") return cached;
    if (cached === "pending" || cached === "error") return null;
    if (typeof Image === "undefined") return null;
    decodedImgCacheRef.current.set(url, "pending");
    const img = new Image();
    if (/^https?:/i.test(url)) {
      img.crossOrigin = "anonymous";
    }
    img.onload = () => {
      decodedImgCacheRef.current.set(url, img);
      setImageDecodeTick((v) => v + 1);
    };
    img.onerror = () => {
      decodedImgCacheRef.current.set(url, "error");
    };
    img.src = url;
    return null;
  }, []);

  // ── Static / Draped Stage Layers & 3D Markers (decoupled from 200ms satellite ticks) ──
  const syncStaticLayers = useCallback(
    (map: import("maplibre-gl").Map) => {
      if (!map.isStyleLoaded()) return;

      // Hillshade visibility (in style layers)
      if (map.getLayer("spatial-hillshade")) {
        map.setLayoutProperty("spatial-hillshade", "visibility", hillshade ? "visible" : "none");
      }

      // 0. Solar Day/Night Terminator Overlay (zoom-adaptive fade into canyon view)
      const existingSolar = map.getSource("solar-terminator-src") as
        | import("maplibre-gl").GeoJSONSource
        | undefined;
      if (existingSolar) {
        existingSolar.setData(solarTerminatorGeo);
      } else {
        map.addSource("solar-terminator-src", { type: "geojson", data: solarTerminatorGeo });
        map.addLayer({
          id: "solar-night-fill",
          type: "fill",
          source: "solar-terminator-src",
          filter: ["==", ["get", "kind"], "night"],
          paint: {
            "fill-color": "#020617",
            "fill-opacity": ["interpolate", ["linear"], ["zoom"], 0, 0.44, 5.5, 0.34, 9, 0],
          },
        });
        map.addLayer({
          id: "solar-terminator-line",
          type: "line",
          source: "solar-terminator-src",
          filter: ["==", ["get", "kind"], "terminator"],
          paint: {
            "line-color": "#f59e0b",
            "line-width": 1.6,
            "line-opacity": ["interpolate", ["linear"], ["zoom"], 0, 0.65, 6, 0.35, 9, 0],
          },
        });
      }

      // 1. AOI boundary (prefer real GeoJSON polygon over bbox)
      let aoiFeatures: GeoJSON.Feature[] = [];
      if (showAoiLayer) {
        if (
          workingGeometry &&
          typeof workingGeometry === "object" &&
          (workingGeometry.type === "Polygon" || workingGeometry.type === "MultiPolygon")
        ) {
          aoiFeatures = [
            {
              type: "Feature",
              properties: { label: effectiveAoiLabel },
              geometry: workingGeometry as unknown as GeoJSON.Polygon | GeoJSON.MultiPolygon,
            },
          ];
        } else {
          aoiFeatures = [
            {
              type: "Feature",
              properties: { label: effectiveAoiLabel },
              geometry: {
                type: "Polygon",
                coordinates: [
                  [
                    [effectiveAoi.west, effectiveAoi.south],
                    [effectiveAoi.east, effectiveAoi.south],
                    [effectiveAoi.east, effectiveAoi.north],
                    [effectiveAoi.west, effectiveAoi.north],
                    [effectiveAoi.west, effectiveAoi.south],
                  ],
                ],
              },
            },
          ];
        }
      }
      const aoiFc: GeoJSON.FeatureCollection = { type: "FeatureCollection", features: aoiFeatures };
      const existingAoi = map.getSource("eostage-aoi-src") as import("maplibre-gl").GeoJSONSource | undefined;
      if (existingAoi) {
        existingAoi.setData(aoiFc);
      } else {
        map.addSource("eostage-aoi-src", { type: "geojson", data: aoiFc });
        map.addLayer({
          id: "eostage-aoi-fill",
          type: "fill",
          source: "eostage-aoi-src",
          paint: { "fill-color": "#38bdf8", "fill-opacity": 0.08 },
        });
        map.addLayer({
          id: "eostage-aoi-line",
          type: "line",
          source: "eostage-aoi-src",
          paint: { "line-color": "#38bdf8", "line-width": 2.4 },
        });
      }

      // 2. Workbench / Agent Scene Footprints
      const footprintFeatures: GeoJSON.Feature[] = showFootprintsLayer
        ? scenes
            .slice(0, 60)
            .map((sc) => sceneRowToGeoJsonFeature(sc, sc.scene_id === selectedSceneId))
            .filter((f): f is GeoJSON.Feature => f !== null)
        : [];
      const footprintsFc: GeoJSON.FeatureCollection = {
        type: "FeatureCollection",
        features: footprintFeatures,
      };
      const existingFootprints = map.getSource("stage-footprints-src") as
        | import("maplibre-gl").GeoJSONSource
        | undefined;
      if (existingFootprints) {
        existingFootprints.setData(footprintsFc);
      } else {
        map.addSource("stage-footprints-src", { type: "geojson", data: footprintsFc });
        map.addLayer({
          id: "stage-footprints-fill",
          type: "fill",
          source: "stage-footprints-src",
          paint: {
            "fill-color": ["case", ["==", ["get", "selected"], 1], "#f59e0b", "#60a5fa"],
            "fill-opacity": ["case", ["==", ["get", "selected"], 1], 0.22, 0.06],
          },
        });
        map.addLayer({
          id: "stage-footprints-line",
          type: "line",
          source: "stage-footprints-src",
          paint: {
            "line-color": ["case", ["==", ["get", "selected"], 1], "#f59e0b", "#93c5fd"],
            "line-width": ["case", ["==", ["get", "selected"], 1], 2.5, 1.2],
          },
        });
      }

      // Helper for non-destructive ImageSource updates + curtain swipe clipping + CSP-safe decode
      const swipeRatio = pushbroomActive ? Math.max(0.05, Math.min(0.95, swipePct / 100)) : null;
      const syncRasterOverlay = (
        sourceId: string,
        layerId: string,
        visible: boolean,
        url: string | null | undefined,
        coords: QuadCoords | null,
        nearest: boolean,
      ) => {
        if (!visible || !url || !coords) {
          if (map.getLayer(layerId)) {
            map.setLayoutProperty(layerId, "visibility", "none");
          }
          return;
        }
        const img = ensureDecodedImage(url);
        if (!map.getSource(sourceId)) {
          map.addSource(sourceId, {
            type: "image",
            url: TRANSPARENT_1PX_PNG,
            coordinates: coords,
          });
          map.addLayer({
            id: layerId,
            type: "raster",
            source: sourceId,
            paint: {
              "raster-opacity": overlayOpacity,
              "raster-fade-duration": 0,
              ...(nearest ? { "raster-resampling": "nearest" } : {}),
            },
          });
          delete lastRasterSigRef.current[sourceId];
        } else if (map.getLayer(layerId)) {
          map.setLayoutProperty(layerId, "visibility", "visible");
          map.setPaintProperty(layerId, "raster-opacity", overlayOpacity);
        }
        const sig = `${url}|${coords.flat().join(",")}|${swipeRatio ?? "full"}`;
        if (img && lastRasterSigRef.current[sourceId] !== sig) {
          const src = map.getSource(sourceId) as import("maplibre-gl").ImageSource | undefined;
          if (src && typeof src.updateImage === "function") {
            const clipped = swipeRatio !== null ? buildClippedCanvas(img, swipeRatio) : null;
            src.updateImage({
              image: clipped ?? img,
              coordinates: coords,
            });
            lastRasterSigRef.current[sourceId] = sig;
          }
        }
      };

      // 3. Selected Scene Quicklook Draped on 3D Terrain
      syncRasterOverlay(
        "stage-quicklook-src",
        "stage-quicklook-layer",
        Boolean(activeQuicklook && showQuicklookLayer),
        activeQuicklook?.url ?? null,
        activeQuicklook?.coordinates ?? null,
        false,
      );

      // 4. Thematic / GEE Raster Overlay Draped on 3D Terrain (validated bounds)
      const thematicTuple = normalizeBboxTuple(geodataRasterOverlay?.bbox);
      syncRasterOverlay(
        "stage-thematic-src",
        "stage-thematic-layer",
        Boolean(showThematicLayer && geodataRasterOverlay?.previewDataUrl && thematicTuple),
        geodataRasterOverlay?.previewDataUrl ?? null,
        thematicTuple ? bboxTupleToQuadCoords(thematicTuple) : null,
        false,
      );

      // 5. SAR Geometric Distortion Image Overlay Draped on 3D Terrain (validated bounds)
      const distortionTuple = normalizeBboxTuple(analysisResult?.bbox);
      syncRasterOverlay(
        "sar-distortion-src",
        "sar-distortion-layer",
        Boolean(showDistortionLayer && analysisResult && activeOrbitOverlay?.overlay_png_data_url && distortionTuple),
        activeOrbitOverlay?.overlay_png_data_url ?? null,
        distortionTuple ? bboxTupleToQuadCoords(distortionTuple) : null,
        true,
      );

      // 8. Stage 3D DOM Marker Annotations (zero external PBF glyphs needed)
      for (const oldMarker of annotationMarkersRef.current) {
        oldMarker.remove();
      }
      annotationMarkersRef.current = [];
      const maplibregl = mapLibModuleRef.current;
      if (showAnnotationsLayer && maplibregl) {
        for (const ann of stageAnnotations) {
          const el = document.createElement("div");
          el.className = "pointer-events-auto select-none";
          const dotColor =
            ann.category === "epicenter"
              ? "#ef4444"
              : ann.category === "hazard"
                ? "#f59e0b"
                : ann.category === "station"
                  ? "#10b981"
                  : "#38bdf8";
          const wrap = document.createElement("div");
          wrap.style.display = "flex";
          wrap.style.alignItems = "center";
          wrap.style.gap = "6px";
          wrap.style.background = "rgba(15, 23, 42, 0.86)";
          wrap.style.color = "#f8fafc";
          wrap.style.border = `1px solid ${dotColor}`;
          wrap.style.borderRadius = "9999px";
          wrap.style.padding = "3px 9px";
          wrap.style.fontSize = "12px";
          wrap.style.fontWeight = "500";
          wrap.style.boxShadow = "0 4px 12px rgba(0,0,0,0.35)";
          wrap.style.whiteSpace = "nowrap";

          const dot = document.createElement("span");
          dot.style.width = "8px";
          dot.style.height = "8px";
          dot.style.borderRadius = "9999px";
          dot.style.background = dotColor;
          dot.style.flexShrink = "0";
          wrap.appendChild(dot);

          const label = document.createElement("span");
          label.textContent = ann.title;
          wrap.appendChild(label);
          if (ann.detail) {
            wrap.title = ann.detail;
          }
          el.appendChild(wrap);

          const marker = new maplibregl.Marker({ element: el, anchor: "bottom" })
            .setLngLat([ann.lng, ann.lat])
            .addTo(map);
          annotationMarkersRef.current.push(marker);
        }
      }
    },
    [
      hillshade,
      solarTerminatorGeo,
      showAoiLayer,
      workingGeometry,
      effectiveAoi,
      effectiveAoiLabel,
      showFootprintsLayer,
      scenes,
      selectedSceneId,
      activeQuicklook,
      showQuicklookLayer,
      showThematicLayer,
      geodataRasterOverlay,
      overlayOpacity,
      pushbroomActive,
      swipePct,
      showDistortionLayer,
      analysisResult,
      activeOrbitOverlay,
      showAnnotationsLayer,
      stageAnnotations,
      ensureDecodedImage,
      imageDecodeTick,
    ],
  );

  // ── Fast Dynamic Orbit GeoJSON Synchronization (no raster/terrain churn) ──
  const syncOrbitLayers = useCallback(
    (map: import("maplibre-gl").Map) => {
      if (!map.isStyleLoaded()) return;

      // Selected satellite full 1-orbit track (split cleanly at antimeridian)
      const fullOrbitFc: GeoJSON.FeatureCollection = {
        type: "FeatureCollection",
        features:
          satellitesLive && selectedOrbitSegments.length > 0
            ? selectedOrbitSegments.map((coords, idx) => ({
                type: "Feature",
                properties: { seg: idx },
                geometry: { type: "LineString", coordinates: coords },
              }))
            : [],
      };
      const existingFullOrbit = map.getSource("selected-sat-orbit-src") as
        | import("maplibre-gl").GeoJSONSource
        | undefined;
      if (existingFullOrbit) {
        existingFullOrbit.setData(fullOrbitFc);
      } else {
        map.addSource("selected-sat-orbit-src", { type: "geojson", data: fullOrbitFc });
        map.addLayer({
          id: "selected-sat-orbit-line",
          type: "line",
          source: "selected-sat-orbit-src",
          paint: {
            "line-color": "#38bdf8",
            "line-width": 2.2,
            "line-opacity": 0.78,
            "line-dasharray": [3, 2],
          },
        });
      }

      const swathFeatures: GeoJSON.Feature[] = [];
      if (satellitesLive && selectedPass && selectedPass.swathRing.length >= 4) {
        swathFeatures.push({
          type: "Feature",
          properties: { kind: "swath", name: selectedPass.name },
          geometry: { type: "Polygon", coordinates: [selectedPass.swathRing] },
        });
      }
      if (satellitesLive && selectedPass && selectedPass.trackCoords.length >= 2) {
        swathFeatures.push({
          type: "Feature",
          properties: { kind: "track", name: selectedPass.name },
          geometry: { type: "LineString", coordinates: selectedPass.trackCoords },
        });
      }
      const passFc: GeoJSON.FeatureCollection = { type: "FeatureCollection", features: swathFeatures };
      const existingPass = map.getSource("orbit-pass-src") as import("maplibre-gl").GeoJSONSource | undefined;
      if (existingPass) {
        existingPass.setData(passFc);
      } else {
        map.addSource("orbit-pass-src", { type: "geojson", data: passFc });
        map.addLayer({
          id: "orbit-swath-fill",
          type: "fill",
          source: "orbit-pass-src",
          filter: ["==", ["get", "kind"], "swath"],
          paint: { "fill-color": "#a855f7", "fill-opacity": 0.16 },
        });
        map.addLayer({
          id: "orbit-track-line",
          type: "line",
          source: "orbit-pass-src",
          filter: ["==", ["get", "kind"], "track"],
          paint: { "line-color": "#c084fc", "line-width": 2.4, "line-dasharray": [2, 1.5] },
        });
      }

      const liveFc: GeoJSON.FeatureCollection = {
        type: "FeatureCollection",
        features: satellitesLive
          ? liveSats.map((sat) => ({
              type: "Feature",
              properties: {
                noradId: sat.noradId,
                name: sat.name,
                category: sat.category,
                sensorLabel: sat.sensorLabel,
                altKm: sat.altKm,
                velKmS: sat.velKmS,
                selected: sat.noradId === selectedLiveNorad ? 1 : 0,
              },
              geometry: { type: "Point", coordinates: [sat.lon, sat.lat] },
            }))
          : [],
      };
      const existingLive = map.getSource("live-sats-src") as import("maplibre-gl").GeoJSONSource | undefined;
      if (existingLive) {
        existingLive.setData(liveFc);
      } else {
        map.addSource("live-sats-src", { type: "geojson", data: liveFc });
        map.addLayer({
          id: "live-sats-selected-ring",
          type: "circle",
          source: "live-sats-src",
          filter: ["==", ["get", "selected"], 1],
          paint: {
            "circle-radius": 12,
            "circle-color": "rgba(56, 189, 248, 0.12)",
            "circle-stroke-width": 2,
            "circle-stroke-color": "#38bdf8",
          },
        });
        map.addLayer({
          id: "live-sats-dots",
          type: "circle",
          source: "live-sats-src",
          paint: {
            "circle-radius": ["case", ["==", ["get", "selected"], 1], 8, 5.5],
            "circle-color": [
              "match",
              ["get", "category"],
              "radar",
              "#f97316",
              "open-optical",
              "#38bdf8",
              "weather-leo",
              "#22c55e",
              "#e2e8f0",
            ],
            "circle-stroke-width": 1.8,
            "circle-stroke-color": "#0f172a",
          },
        });
      }
    },
    [satellitesLive, selectedOrbitSegments, selectedPass, liveSats, selectedLiveNorad],
  );

  const syncStaticLayersRef = useRef(syncStaticLayers);
  syncStaticLayersRef.current = syncStaticLayers;

  const syncOrbitLayersRef = useRef(syncOrbitLayers);
  syncOrbitLayersRef.current = syncOrbitLayers;

  const addPinModeRef = useRef(addPinMode);
  addPinModeRef.current = addPinMode;

  const pointerModeRef = useRef(pointerMode);
  pointerModeRef.current = pointerMode;

  const tRef = useRef(t);
  tRef.current = t;

  const onSelectSceneRef = useRef(onSelectScene);
  onSelectSceneRef.current = onSelectScene;

  const styleRuntimeRef = useRef({ terrain3d, terrainExaggeration, projection });
  styleRuntimeRef.current = { terrain3d, terrainExaggeration, projection };

  // ── Mount MapLibre once with full interactive navigation controls ──
  useEffect(() => {
    if (!webglSupported || !mapContainerRef.current) return;
    let cancelled = false;
    const bridge = resolveBridgeSafe();

    void loadMapLibreRuntime(bridge).then((maplibregl) => {
      if (cancelled || !mapContainerRef.current) return;
      mapLibModuleRef.current = maplibregl;
      if (!mapInstanceRef.current) {
        const initStyle = buildSpatialMapStyle({
          basemapKey,
          terrain3d,
          hillshade,
          terrainExaggeration,
          projection,
          tiandituToken: tiandituTokenRef.current,
        });
        styleBasemapRef.current = basemapKey;
        styleTiandituTokenRef.current = tiandituTokenRef.current;
        const queued = pendingCameraRef.current;
        const initCenter: [number, number] =
          queued?.kind === "fly" && queued.cam.center
            ? queued.cam.center
            : queued?.kind === "fit"
              ? [(queued.bbox.west + queued.bbox.east) / 2, (queued.bbox.south + queued.bbox.north) / 2]
              : workingAoi
                ? [(workingAoi.west + workingAoi.east) / 2, (workingAoi.south + workingAoi.north) / 2]
                : STAGE_SCENARIOS[0].center;
        const initZoom =
          queued?.kind === "fly" && typeof queued.cam.zoom === "number"
            ? queued.cam.zoom
            : workingAoi
              ? 10.6
              : STAGE_SCENARIOS[0].zoom;
        const initPitch =
          queued?.kind === "fly" && typeof queued.cam.pitch === "number"
            ? queued.cam.pitch
            : queued?.kind === "fit" && typeof queued.pitch === "number"
              ? queued.pitch
              : projection === "globe" && terrain3d
                ? 56
                : 0;
        const initBearing =
          queued?.kind === "fly" && typeof queued.cam.bearing === "number"
            ? queued.cam.bearing
            : queued?.kind === "fit" && typeof queued.bearing === "number"
              ? queued.bearing
              : -20;

        const map = new maplibregl.Map({
          container: mapContainerRef.current,
          style: initStyle,
          center: initCenter,
          zoom: initZoom,
          pitch: initPitch,
          bearing: initBearing,
          maxPitch: 85,
          interactive: true,
          dragPan: true,
          dragRotate: true,
          pitchWithRotate: true,
          touchPitch: true,
          touchZoomRotate: true,
          scrollZoom: true,
          doubleClickZoom: true,
          keyboard: true,
        });

        // Native compass + pitch + zoom + scale HUD
        if (typeof maplibregl.NavigationControl === "function") {
          map.addControl(
            new maplibregl.NavigationControl({
              showCompass: true,
              showZoom: true,
              visualizePitch: true,
            }),
            "bottom-left",
          );
        }
        if (typeof maplibregl.ScaleControl === "function") {
          map.addControl(new maplibregl.ScaleControl({ unit: "metric" }), "bottom-left");
        }

        const flushPendingCamera = (m: import("maplibre-gl").Map) => {
          const pending = pendingCameraRef.current;
          if (!pending) return;
          pendingCameraRef.current = null;
          if (pending.kind === "fit") {
            m.fitBounds(
              [
                [pending.bbox.west, pending.bbox.south],
                [pending.bbox.east, pending.bbox.north],
              ],
              {
                padding: 56,
                pitch: pending.pitch ?? initPitch,
                bearing: pending.bearing ?? initBearing,
                duration: 0,
                maxZoom: 13.5,
              },
            );
          } else {
            const c = m.getCenter();
            m.jumpTo({
              center: pending.cam.center ?? [c.lng, c.lat],
              zoom: pending.cam.zoom ?? m.getZoom(),
              pitch: pending.cam.pitch ?? m.getPitch(),
              bearing: pending.cam.bearing ?? m.getBearing(),
            });
          }
        };

        const updateTelemetry = (
          lngLat: { lng: number; lat: number } | null,
          force = false,
        ) => {
          const now = performance.now();
          if (!force && now - lastTelemetryTsRef.current < 50) return;
          lastTelemetryTsRef.current = now;
          let elevM: number | null = null;
          if (lngLat) {
            try {
              const queried = map.queryTerrainElevation(lngLat);
              if (typeof queried === "number" && Number.isFinite(queried)) {
                elevM = Math.round(queried);
              }
            } catch {
              // terrain not ready yet
            }
          }
          setTelemetry({
            lng: lngLat ? Number(lngLat.lng.toFixed(4)) : null,
            lat: lngLat ? Number(lngLat.lat.toFixed(4)) : null,
            zoom: Number(map.getZoom().toFixed(2)),
            pitch: Math.round(map.getPitch()),
            bearing: Math.round(map.getBearing()),
            elevM,
          });
        };

        flushPendingCamera(map);

        let lastHoverTs = 0;
        let lastHoveredNorad: number | null = null;
        let lastPointerOnGlobe: boolean | null = null;

        map.on("load", () => {
          if (cancelled) return;
          cameraInitializedRef.current = true;
          flushPendingCamera(map);
          if (mapContainerRef.current) {
            mapContainerRef.current.style.cursor = addPinModeRef.current
              ? "crosshair"
              : pointerModeRef.current === "orbit"
                ? "all-scroll"
                : "grab";
          }
          syncStaticLayersRef.current(map);
          syncOrbitLayersRef.current(map);
          updateTelemetry(map.getCenter(), true);
        });
        map.on("style.load", () => {
          if (cancelled) return;
          lastRasterSigRef.current = {};
          const rt = styleRuntimeRef.current;
          if (typeof map.setProjection === "function") {
            map.setProjection({ type: rt.projection });
          }
          if (rt.terrain3d) {
            map.setTerrain({ source: "terrarium", exaggeration: rt.terrainExaggeration });
          } else {
            map.setTerrain(null);
          }
          syncStaticLayersRef.current(map);
          syncOrbitLayersRef.current(map);
        });
        map.on("move", () => {
          updateTelemetry(map.getCenter(), false);
        });
        map.on("moveend", () => {
          updateTelemetry(map.getCenter(), true);
        });
        map.on("mousemove", (ev) => {
          const pointerOnGlobe = isMapPointerOnGlobeSurface(map, ev.point);
          const pointerLngLat = pointerOnGlobe ? ev.lngLat : null;
          updateTelemetry(pointerLngLat, pointerOnGlobe !== lastPointerOnGlobe);
          lastPointerOnGlobe = pointerOnGlobe;
          if (orbitDragStateRef.current?.active || !map.getLayer("live-sats-dots")) {
            if (lastHoveredNorad !== null) {
              lastHoveredNorad = null;
              setHoveredSatTip(null);
            }
            return;
          }
          const now = performance.now();
          if (now - lastHoverTs < 45) return;
          lastHoverTs = now;
          const hits = map.queryRenderedFeatures(ev.point, { layers: ["live-sats-dots"] });
          if (hits.length > 0) {
            const p = hits[0].properties ?? {};
            lastHoveredNorad = Number(p.noradId ?? 0);
            if (mapContainerRef.current && !addPinModeRef.current) {
              mapContainerRef.current.style.cursor = "pointer";
            }
            setHoveredSatTip({
              name: String(p.name ?? ""),
              sensorLabel: String(p.sensorLabel ?? ""),
              altKm: Number(p.altKm ?? 0),
              velKmS: Number(p.velKmS ?? 7.5),
              x: Math.round(ev.point.x),
              y: Math.round(ev.point.y),
            });
          } else if (lastHoveredNorad !== null) {
            lastHoveredNorad = null;
            setHoveredSatTip(null);
            if (mapContainerRef.current) {
              mapContainerRef.current.style.cursor = addPinModeRef.current
                ? "crosshair"
                : pointerModeRef.current === "orbit"
                  ? "all-scroll"
                  : "grab";
            }
          }
        });
        map.on("mouseout", () => {
          updateTelemetry(null, true);
          if (lastHoveredNorad !== null) {
            lastHoveredNorad = null;
            setHoveredSatTip(null);
          }
        });
        map.on("dragstart", () => {
          setOrbitTour(false);
          setFollowSelectedSat(false);
          if (lastHoveredNorad !== null) {
            lastHoveredNorad = null;
            setHoveredSatTip(null);
          }
        });
        map.on("wheel", () => {
          setOrbitTour(false);
          setFollowSelectedSat(false);
        });
        map.on("touchstart", () => {
          setOrbitTour(false);
          setFollowSelectedSat(false);
        });

        map.on("click", (ev) => {
          if (addPinModeRef.current) {
            if (!isMapPointerOnGlobeSurface(map, ev.point)) {
              updateTelemetry(null, true);
              return;
            }
            const lng = Number(ev.lngLat.lng.toFixed(4));
            const lat = Number(ev.lngLat.lat.toFixed(4));
            let elevTag = "";
            try {
              const eVal = map.queryTerrainElevation(ev.lngLat);
              if (typeof eVal === "number" && Number.isFinite(eVal)) {
                elevTag = ` · ${tRef.current("shell.globe.elevShort")} ${Math.round(eVal)}m`;
              }
            } catch {
              // ignore
            }
            setStageAnnotations((prev) => [
              ...prev.slice(-11),
              {
                id: `pin-${Date.now()}`,
                lng,
                lat,
                title: tRef.current("shell.globe.pinTitleCoords", {
                  lat: lat.toFixed(2),
                  lng: lng.toFixed(2),
                  elevTag,
                }),
                category: "info",
              },
            ]);
            setShowAnnotationsLayer(true);
            setAddPinMode(false);
            return;
          }

          // Click satellite dot or scene footprint on 3D globe
          const satHits = map.getLayer("live-sats-dots")
            ? map.queryRenderedFeatures(ev.point, { layers: ["live-sats-dots"] })
            : [];
          if (satHits.length > 0) {
            const norad = Number(satHits[0].properties?.noradId ?? 0);
            if (norad > 0) {
              setSelectedLiveNorad(norad);
              return;
            }
          }
          const fpHits = map.getLayer("stage-footprints-fill")
            ? map.queryRenderedFeatures(ev.point, { layers: ["stage-footprints-fill"] })
            : [];
          if (fpHits.length > 0) {
            const sid = String(fpHits[0].properties?.scene_id ?? "");
            if (sid) onSelectSceneRef.current?.(sid);
          }
        });

        mapInstanceRef.current = map;
        setMapReady(true);
      }
    });

    return () => {
      cancelled = true;
    };
  }, [webglSupported]);

  useEffect(() => {
    const el = viewportRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => {
      mapInstanceRef.current?.resize();
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    return () => {
      for (const m of annotationMarkersRef.current) m.remove();
      annotationMarkersRef.current = [];
      if (mapInstanceRef.current) {
        mapInstanceRef.current.remove();
        mapInstanceRef.current = null;
      }
    };
  }, []);

  // Non-destructive updates for basemap / projection / terrain
  useEffect(() => {
    const map = mapInstanceRef.current;
    if (!map) return;

    if (
      styleBasemapRef.current !== basemapKey ||
      styleTiandituTokenRef.current !== tiandituToken
    ) {
      styleBasemapRef.current = basemapKey;
      styleTiandituTokenRef.current = tiandituToken;
      lastRasterSigRef.current = {};
      map.setStyle(
        buildSpatialMapStyle({
          basemapKey,
          terrain3d,
          hillshade,
          terrainExaggeration,
          projection,
          tiandituToken,
        }),
      );
      return;
    }

    if (typeof map.setProjection === "function") {
      map.setProjection({ type: projection });
    }
    if (map.isStyleLoaded()) {
      if (terrain3d) {
        map.setTerrain({ source: "terrarium", exaggeration: terrainExaggeration });
      } else {
        map.setTerrain(null);
      }
      syncStaticLayersRef.current(map);
      syncOrbitLayersRef.current(map);
    }
  }, [basemapKey, terrain3d, terrainExaggeration, projection, tiandituToken]);

  // Static overlays, swipe curtain, hillshade, footprints, markers
  useEffect(() => {
    const map = mapInstanceRef.current;
    if (!map || !map.isStyleLoaded()) return;
    syncStaticLayers(map);
  }, [syncStaticLayers]);

  // High-frequency satellite/swath GeoJSON updates (zero raster or terrain churn)
  useEffect(() => {
    const map = mapInstanceRef.current;
    if (!map || !map.isStyleLoaded()) return;
    syncOrbitLayers(map);
  }, [syncOrbitLayers]);

  // Dual pointer navigation: Pan vs Orbit-Drag (left-drag rotates bearing + tilts 3D pitch)
  useEffect(() => {
    const map = mapInstanceRef.current;
    const canvas = mapContainerRef.current;
    orbitDragStateRef.current = null;
    if (canvas) {
      canvas.style.cursor = addPinMode ? "crosshair" : pointerMode === "orbit" ? "all-scroll" : "grab";
    }
    if (!map || !canvas) return;

    if (pointerMode === "pan") {
      map.dragPan?.enable();
      return () => {
        orbitDragStateRef.current = null;
      };
    }

    map.dragPan?.disable();

    const onPointerDown = (ev: PointerEvent) => {
      if (ev.button !== 0 || addPinModeRef.current) return;
      setOrbitTour(false);
      setFollowSelectedSat(false);
      orbitDragStateRef.current = {
        active: true,
        startX: ev.clientX,
        startY: ev.clientY,
        startBearing: map.getBearing(),
        startPitch: map.getPitch(),
      };
    };

    const onPointerMove = (ev: PointerEvent) => {
      const st = orbitDragStateRef.current;
      if (!st?.active) return;
      const dx = ev.clientX - st.startX;
      const dy = ev.clientY - st.startY;
      const nextBearing = st.startBearing + dx * 0.42;
      const nextPitch = Math.max(0, Math.min(85, st.startPitch - dy * 0.35));
      map.jumpTo({ bearing: nextBearing, pitch: nextPitch });
    };

    const onPointerUp = () => {
      orbitDragStateRef.current = null;
    };

    canvas.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", onPointerUp);
    window.addEventListener("pointercancel", onPointerUp);
    return () => {
      orbitDragStateRef.current = null;
      canvas.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("pointerup", onPointerUp);
      window.removeEventListener("pointercancel", onPointerUp);
      map.dragPan?.enable();
    };
  }, [pointerMode, addPinMode, mapReady]);

  // 360° Auto-Orbit Flyaround (disabled under reducedMotion; stops automatically on user grab)
  useEffect(() => {
    if (!orbitTour || reducedMotion || typeof window.requestAnimationFrame !== "function") return;
    let rafId = 0;
    let active = true;
    let lastTs = performance.now();
    const step = (now: number) => {
      if (!active) return;
      const dt = Math.min(100, now - lastTs) / 1000;
      lastTs = now;
      const map = mapInstanceRef.current;
      if (map) {
        map.setBearing((map.getBearing() + dt * 10) % 360);
      }
      rafId = window.requestAnimationFrame(step);
    };
    rafId = window.requestAnimationFrame(step);
    return () => {
      active = false;
      if (typeof window.cancelAnimationFrame === "function") {
        window.cancelAnimationFrame(rafId);
      }
    };
  }, [orbitTour, reducedMotion]);

  // ── Option Lists for SpSelect ──
  const scenarioOptions: SpSelectOption[] = useMemo(
    () =>
      STAGE_SCENARIOS.map((s) => ({
        value: s.id,
        label: locale === "en" ? s.titleEn : locale === "ja" ? s.titleJa : s.titleZh,
      })),
    [locale],
  );

  const basemapOptions: SpSelectOption[] = useMemo(
    () =>
      SPATIAL_BASEMAP_OPTIONS.map((item) => ({
        value: item.key,
        label: locale === "en" ? item.labelEn : locale === "ja" ? item.labelJa : item.labelZh,
      })),
    [locale],
  );

  const orbitModeOptions: SpSelectOption[] = useMemo(
    () => [
      { value: "both", label: t("shell.globe.orbitBoth") },
      { value: "ascending", label: t("shell.globe.orbitAscending") },
      { value: "descending", label: t("shell.globe.orbitDescending") },
    ],
    [t],
  );

  const lookSideOptions: SpSelectOption[] = useMemo(
    () => [
      { value: "right", label: t("shell.globe.lookRight") },
      { value: "left", label: t("shell.globe.lookLeft") },
    ],
    [t],
  );

  const sensorFilterOptions: SpSelectOption[] = useMemo(
    () => [
      { value: "all", label: t("shell.globe.sensorFilterAll") },
      { value: "radar", label: t("shell.globe.sensorFilterSar") },
      { value: "open-optical", label: t("shell.globe.sensorFilterOptical") },
      { value: "weather-leo", label: t("shell.globe.sensorFilterThermal") },
    ],
    [t],
  );

  const handleBasemapSelect = (val: string) => {
    const normalized = normalizeSpatialBasemapKey(val);
    setBasemapKey(normalized);
    onMapLayerChange?.(normalized);
  };

  // Interactive Draggable Curtain Swipe Pointer Handlers
  const startSwipeDrag = (ev: React.PointerEvent<HTMLDivElement>) => {
    ev.stopPropagation();
    ev.preventDefault();
    const container = viewportRef.current;
    if (!container) return;
    const updateFromClientX = (clientX: number) => {
      const rect = container.getBoundingClientRect();
      if (rect.width <= 0) return;
      const pct = Math.max(5, Math.min(95, ((clientX - rect.left) / rect.width) * 100));
      setSwipePct(Math.round(pct));
    };
    updateFromClientX(ev.clientX);
    const onMove = (mEv: PointerEvent) => updateFromClientX(mEv.clientX);
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
  };

  const renderOrbitCard = (title: string, stats: SarDistortionStats, isRec: boolean) => (
    <div
      className={cn(
        "rounded-lg border p-2.5 text-xs transition-colors",
        isRec
          ? "border-emerald-500/40 bg-emerald-500/5"
          : "border-sp-line bg-sp-card/60",
      )}
    >
      <div className="mb-1.5 flex items-center justify-between gap-2">
        <span className="font-semibold text-sp-text">{title}</span>
        {isRec && (
          <span className="rounded bg-emerald-600/15 px-1.5 py-0.5 text-xs font-medium text-emerald-700 dark:text-emerald-300">
            {t("shell.globe.recommendedBadge")}
          </span>
        )}
      </div>
      <div className="grid grid-cols-2 gap-x-2 gap-y-1 text-xs text-sp-text-secondary">
        <span>{t("shell.globe.usableStat", { val: stats.usable_pct.toFixed(1) })}</span>
        <span>{t("shell.globe.normalStat", { val: stats.normal_pct.toFixed(1) })}</span>
        <span className="text-red-600 dark:text-red-400">
          {t("shell.globe.layoverStat", { val: stats.layover_pct.toFixed(1) })}
        </span>
        <span className="text-slate-600 dark:text-slate-300">
          {t("shell.globe.shadowStat", { val: stats.shadow_pct.toFixed(1) })}
        </span>
        <span className="text-amber-600 dark:text-amber-400">
          {t("shell.globe.foreshorteningStat", { val: stats.foreshortening_pct.toFixed(1) })}
        </span>
        <span>
          {t("shell.globe.demStat", {
            min: Math.round(stats.dem_min_m),
            max: Math.round(stats.dem_max_m),
          })}
        </span>
      </div>
    </div>
  );

  const verdictLabel = (v: AoiPassEvent["verdict"]) => {
    if (v === "direct") return t("shell.globe.verdictDirect");
    if (v === "swath") return t("shell.globe.verdictSwath");
    if (v === "visible") return t("shell.globe.verdictVisible");
    return t("shell.globe.verdictNone");
  };

  const handleSubmitStagePrompt = (promptOverride?: string, autoSend = true) => {
    const finalPrompt = (promptOverride ?? stagePromptText).trim();
    if (!finalPrompt || !onAskAgent) return;
    if (!promptOverride) setStagePromptText("");
    const contextGeometry =
      workingAoi && !localAoiOverride && workingGeometry && typeof workingGeometry === "object"
        ? workingGeometry
        : {
            type: "Polygon",
            coordinates: [
              [
                [effectiveAoi.west, effectiveAoi.south],
                [effectiveAoi.east, effectiveAoi.south],
                [effectiveAoi.east, effectiveAoi.north],
                [effectiveAoi.west, effectiveAoi.north],
                [effectiveAoi.west, effectiveAoi.south],
              ],
            ],
          };
    onAskAgent(finalPrompt, {
      autoSend,
      context: { label: effectiveAoiLabel, geometry: contextGeometry, aoi: effectiveAoi },
    });
  };

  return (
    <div
      ref={viewportRef}
      data-testid="spatial-globe-workbench"
      className="relative h-full min-h-0 w-full overflow-hidden bg-slate-950 text-sp-text select-none"
    >
      {/* ── FULL-BLEED 100% INTERACTIVE 2D/3D CANVAS ── */}
      {webglSupported ? (
        <div
          ref={mapContainerRef}
          data-testid="spatial-globe-canvas"
          className="absolute inset-0 h-full w-full"
        />
      ) : (
        <div
          data-testid="spatial-globe-fallback"
          className="absolute inset-0 flex flex-col items-center justify-center gap-4 bg-gradient-to-b from-slate-900 to-slate-950 p-6 text-center text-slate-100"
        >
          <div className="flex h-12 w-12 items-center justify-center rounded-full border border-sky-500/30 bg-sky-500/10 text-sky-400">
            <Globe className="h-6 w-6" />
          </div>
          <div className="max-w-md space-y-1.5">
            <div className="text-sm font-semibold">{t("shell.globe.webglFallbackTitle")}</div>
            <p className="text-xs leading-relaxed text-slate-400">
              {t("shell.globe.webglFallbackDesc")}
            </p>
          </div>
          <div className="grid w-full max-w-lg grid-cols-2 gap-2 text-left text-xs">
            <div className="rounded-lg border border-slate-800 bg-slate-900/80 p-3">
              <div className="text-xs text-slate-400">{t("shell.globe.aoiLabel")}</div>
              <div className="mt-1 font-medium text-slate-100">{effectiveAoiLabel}</div>
              <div className="mt-0.5 font-mono text-xs text-sky-400">
                [{effectiveAoi.west.toFixed(2)}, {effectiveAoi.south.toFixed(2)},{" "}
                {effectiveAoi.east.toFixed(2)}, {effectiveAoi.north.toFixed(2)}]
              </div>
            </div>
            <div className="rounded-lg border border-slate-800 bg-slate-900/80 p-3">
              <div className="text-xs text-slate-400">
                {t("shell.globe.projectionGlobe")} / {t("shell.globe.terrain3d")}
              </div>
              <div className="mt-1 font-medium text-slate-100">
                {projection === "globe" ? "Globe 3D" : "Mercator 2D"} ·{" "}
                {terrain3d ? `Terrarium DEM (${terrainExaggeration}x)` : "Flat"}
              </div>
              <div className="mt-0.5 text-xs text-slate-400">
                {t("shell.globe.fallbackMetricsSummary", {
                  scenes: scenes.length,
                  pins: stageAnnotations.length,
                  sats: liveSats.length,
                })}
              </div>
            </div>
          </div>
          {activeOrbitOverlay?.overlay_png_data_url && (
            <div className="flex flex-col items-center gap-1.5 rounded-lg border border-slate-800 bg-slate-900/90 p-2">
              <img
                src={activeOrbitOverlay.overlay_png_data_url}
                alt="SAR distortion overlay"
                className="h-32 w-32 rounded border border-slate-700 object-contain"
              />
              <span className="text-xs text-emerald-400">{analysisResult?.summary_zh}</span>
            </div>
          )}
        </div>
      )}

      {/* ── INTERACTIVE DRAGGABLE CURTAIN SWIPE ── */}
      {pushbroomActive && (
        <div
          data-testid="globe-pushbroom-line"
          role="slider"
          aria-label={t("shell.globe.swipeCompare")}
          aria-valuemin={5}
          aria-valuemax={95}
          aria-valuenow={swipePct}
          onPointerDown={startSwipeDrag}
          className="absolute inset-y-0 z-20 w-5 -translate-x-1/2 cursor-ew-resize"
          style={{ left: `${swipePct}%` }}
        >
          <div className="mx-auto h-full w-0.5 bg-cyan-400 shadow-[0_0_16px_rgba(34,211,238,0.8)]" />
          <div className="absolute top-1/2 left-1/2 -translate-x-1/2 -translate-y-1/2 rounded-full border border-cyan-300 bg-slate-900/95 px-2 py-1 text-xs font-medium text-cyan-200 shadow-overlay whitespace-nowrap">
            {swipePct}%
          </div>
        </div>
      )}

      {hoveredSatTip && (
        <div
          data-testid="globe-sat-hover-tip"
          className="pointer-events-none fixed z-50 -translate-y-full rounded-lg border border-sky-400/40 bg-slate-950/92 px-2.5 py-1.5 text-xs text-slate-100 shadow-overlay whitespace-nowrap"
          style={{ left: hoveredSatTip.x + 14, top: hoveredSatTip.y - 6 }}
        >
          <div className="font-semibold text-sky-300">{hoveredSatTip.name}</div>
          <div className="font-mono text-xs text-slate-300">
            {hoveredSatTip.sensorLabel} · {hoveredSatTip.altKm} km · {hoveredSatTip.velKmS.toFixed(2)} km/s
          </div>
        </div>
      )}

      {/* ── RESPONSIVE NON-OVERLAPPING FLOATING STAGE HUD ── */}
      <div className="pointer-events-none absolute inset-0 z-20 flex flex-col justify-between gap-2 p-3">
        {/* Top Row: Stage Controls & Actions */}
        <div className="relative z-40 flex flex-wrap items-start justify-between gap-2">
          <div className="pointer-events-auto relative z-20 flex flex-wrap items-center gap-1.5 rounded-xl border border-sp-line bg-sp-surface/90 px-2.5 py-1.5 backdrop-blur-md shadow-overlay">
          <div className="flex items-center gap-1.5 pr-1 text-xs font-semibold text-sp-text">
            <Globe className="h-4 w-4 text-sp-accent" />
            <span data-testid="globe-active-aoi-label" className="max-w-[130px] truncate">
              {effectiveAoiLabel}
            </span>
          </div>

          <div className="w-[152px]">
            <SpSelect
              value={activeScenarioId}
              onChange={(id) => {
                const found = STAGE_SCENARIOS.find((s) => s.id === id);
                if (found) handleSelectScenario(found);
              }}
              options={scenarioOptions}
              aria-label={t("shell.globe.stageScenariosLabel")}
              data-testid="globe-scenario-select"
              size="sm"
            />
          </div>

          {/* 3D Globe / 2D Flat */}
          <div className="inline-flex rounded-lg border border-sp-line bg-sp-card/80 p-0.5">
            <button
              type="button"
              data-testid="globe-proj-globe-btn"
              onClick={() => setProjection("globe")}
              className={cn(
                "flex items-center gap-1 rounded px-2 py-1 text-xs font-medium cursor-pointer transition-colors",
                projection === "globe"
                  ? "bg-sp-surface text-sp-text shadow-xs"
                  : "text-sp-text-secondary hover:text-sp-text",
              )}
            >
              <Globe className="h-3.5 w-3.5" />
              <span>{t("shell.globe.projectionGlobe")}</span>
            </button>
            <button
              type="button"
              data-testid="globe-proj-mercator-btn"
              onClick={() => setProjection("mercator")}
              className={cn(
                "flex items-center gap-1 rounded px-2 py-1 text-xs font-medium cursor-pointer transition-colors",
                projection === "mercator"
                  ? "bg-sp-surface text-sp-text shadow-xs"
                  : "text-sp-text-secondary hover:text-sp-text",
              )}
            >
              <MapIcon className="h-3.5 w-3.5" />
              <span>{t("shell.globe.projectionMercator")}</span>
            </button>
          </div>

          {/* Pointer Interaction Mode: Pan vs Orbit Drag */}
          <div className="inline-flex rounded-lg border border-sp-line bg-sp-card/80 p-0.5">
            <button
              type="button"
              data-testid="globe-pan-mode-btn"
              aria-pressed={pointerMode === "pan"}
              onClick={() => setPointerMode("pan")}
              className={cn(
                "flex items-center gap-1 rounded px-2 py-1 text-xs font-medium cursor-pointer transition-colors",
                pointerMode === "pan"
                  ? "bg-sp-surface text-sp-text shadow-xs"
                  : "text-sp-text-secondary hover:text-sp-text",
              )}
            >
              <Move className="h-3.5 w-3.5" />
              <span>{t("shell.globe.panMode")}</span>
            </button>
            <button
              type="button"
              data-testid="globe-orbit-drag-btn"
              aria-pressed={pointerMode === "orbit"}
              onClick={() => setPointerMode("orbit")}
              className={cn(
                "flex items-center gap-1 rounded px-2 py-1 text-xs font-medium cursor-pointer transition-colors",
                pointerMode === "orbit"
                  ? "bg-sp-accent/15 text-sp-accent shadow-xs"
                  : "text-sp-text-secondary hover:text-sp-text",
              )}
            >
              <Orbit className="h-3.5 w-3.5" />
              <span>{t("shell.globe.freeOrbitDrag")}</span>
            </button>
          </div>

          <button
            type="button"
            data-testid="globe-orbit-tour-btn"
            aria-pressed={orbitTour}
            onClick={() =>
              setOrbitTour((prev) => {
                const next = !prev;
                if (next) setFollowSelectedSat(false);
                return next;
              })
            }
            className={cn(
              "flex items-center gap-1 rounded-lg border px-2 py-1 text-xs font-medium cursor-pointer transition-colors",
              orbitTour
                ? "border-sp-accent/50 bg-sp-accent/15 text-sp-accent"
                : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text",
            )}
          >
            <Compass className={cn("h-3.5 w-3.5", orbitTour && "animate-spin")} />
            <span>{orbitTour ? t("shell.globe.stopOrbitTour") : t("shell.globe.orbitTour")}</span>
          </button>

          <button
            type="button"
            data-testid="globe-terrain-toggle-btn"
            aria-pressed={terrain3d}
            onClick={() => setTerrain3d((prev) => !prev)}
            className={cn(
              "flex items-center gap-1 rounded-lg border px-2 py-1 text-xs font-medium cursor-pointer transition-colors",
              terrain3d
                ? "border-sp-accent/40 bg-sp-accent/10 text-sp-accent"
                : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text",
            )}
          >
            <Mountain className="h-3.5 w-3.5" />
            <span>{t("shell.globe.terrain3d")}</span>
          </button>

          <button
            type="button"
            data-testid="globe-hillshade-toggle-btn"
            aria-pressed={hillshade}
            onClick={() => setHillshade((prev) => !prev)}
            className={cn(
              "flex items-center gap-1 rounded-lg border px-2 py-1 text-xs font-medium cursor-pointer transition-colors",
              hillshade
                ? "border-sp-accent/40 bg-sp-accent/10 text-sp-accent"
                : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text",
            )}
          >
            <Sun className="h-3.5 w-3.5" />
            <span>{t("shell.globe.hillshade")}</span>
          </button>

          <button
            type="button"
            data-testid="globe-satellites-toggle-btn"
            aria-pressed={satellitesLive}
            onClick={() => {
              const next = !satellitesLive;
              setSatellitesLive(next);
              if (next && catalogSats.length === 0) {
                void syncOrbitCatalog(false, { silent: false });
              }
            }}
            className={cn(
              "flex items-center gap-1 rounded-lg border px-2 py-1 text-xs font-medium cursor-pointer transition-colors",
              satellitesLive
                ? "border-sp-accent/40 bg-sp-accent/10 text-sp-accent"
                : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text",
            )}
          >
            <Satellite className="h-3.5 w-3.5" />
            <span>{t("shell.globe.satellitesLive")}</span>
          </button>

          <button
            type="button"
            data-testid="globe-daynight-toggle-btn"
            aria-pressed={showDayNight}
            onClick={() => setShowDayNight((prev) => !prev)}
            className={cn(
              "flex items-center gap-1 rounded-lg border px-2 py-1 text-xs font-medium cursor-pointer transition-colors",
              showDayNight
                ? "border-amber-500/40 bg-amber-500/10 text-amber-600 dark:text-amber-300"
                : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text",
            )}
          >
            <Moon className="h-3.5 w-3.5" />
            <span>{t("shell.globe.dayNightToggle")}</span>
          </button>

          <button
            type="button"
            data-testid="globe-pushbroom-toggle-btn"
            aria-pressed={pushbroomActive}
            onClick={() => setPushbroomActive((prev) => !prev)}
            className={cn(
              "flex items-center gap-1 rounded-lg border px-2 py-1 text-xs font-medium cursor-pointer transition-colors",
              pushbroomActive
                ? "border-sp-accent/40 bg-sp-accent/10 text-sp-accent"
                : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text",
            )}
          >
            <ScanLine className="h-3.5 w-3.5" />
            <span>{t("shell.globe.swipeCompare")}</span>
          </button>
        </div>

        {/* Right Quick Actions & Basemap & Cinema Mode */}
        <div className="pointer-events-auto relative z-10 flex flex-wrap items-center gap-1.5 rounded-xl border border-sp-line bg-sp-surface/90 px-2 py-1.5 backdrop-blur-md shadow-overlay">
          <button
            type="button"
            data-testid="globe-locate-aoi-btn"
            onClick={() => fitMapToBbox(effectiveAoi)}
            title={t("shell.globe.locateAoi")}
            className="flex items-center gap-1 rounded-lg border border-sp-line bg-sp-card px-2 py-1 text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer"
          >
            <Crosshair className="h-3.5 w-3.5" />
            <span>{t("shell.globe.locateAoi")}</span>
          </button>

          <button
            type="button"
            data-testid="globe-reset-north-btn"
            onClick={() => flyCameraTo({ bearing: 0, pitch: projection === "globe" ? 48 : 0 })}
            title={t("shell.globe.resetNorth")}
            className="flex items-center gap-1 rounded-lg border border-sp-line bg-sp-card px-2 py-1 text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer"
          >
            <RotateCcw className="h-3.5 w-3.5" />
            <span>{t("shell.globe.resetNorth")}</span>
          </button>

          {onLocateAdminBoundary && (
            <button
              type="button"
              onClick={onLocateAdminBoundary}
              className="flex items-center gap-1 rounded-lg border border-sp-line bg-sp-card px-2 py-1 text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer"
            >
              <Search className="h-3.5 w-3.5" />
              <span>{t("shell.globe.adminBtn")}</span>
            </button>
          )}

          <div className="w-[144px]">
            <SpSelect
              value={basemapKey}
              onChange={handleBasemapSelect}
              options={basemapOptions}
              aria-label={t("shell.globe.basemapLabel")}
              data-testid="globe-basemap-select"
              size="sm"
            />
          </div>

          <button
            type="button"
            data-testid="globe-cinema-toggle-btn"
            onClick={() => setCinemaMode((prev) => !prev)}
            className={cn(
              "flex items-center gap-1 rounded-lg border px-2 py-1 text-xs font-medium cursor-pointer",
              cinemaMode
                ? "border-sp-accent/50 bg-sp-accent/15 text-sp-accent"
                : "border-sp-line bg-sp-card text-sp-text-secondary hover:text-sp-text",
            )}
          >
            <Film className="h-3.5 w-3.5" />
            <span>{cinemaMode ? t("shell.globe.showDock") : t("shell.globe.cinemaMode")}</span>
          </button>

          {!cinemaMode && (
            <button
              type="button"
              data-testid="globe-dock-toggle-btn"
              aria-label={dockOpen ? t("shell.globe.collapseDock") : t("shell.globe.expandDock")}
              onClick={() => setDockOpen((prev) => !prev)}
              className="flex h-7 w-7 items-center justify-center rounded-lg border border-sp-line bg-sp-card text-sp-text-secondary hover:text-sp-text cursor-pointer"
            >
              {dockOpen ? <PanelRightClose className="h-3.5 w-3.5" /> : <PanelRightOpen className="h-3.5 w-3.5" />}
            </button>
          )}
        </div>
      </div>

      {/* ── MIDDLE STAGE ROW: LEFT SATELLITE DETAIL CARD + RIGHT INSPECTOR DOCK ── */}
      <div className="relative z-10 flex min-h-0 flex-1 items-stretch justify-between gap-2">
        <div className="pointer-events-none flex min-w-0 items-start">
          {!cinemaMode && selectedLiveSat && (
            <div
              data-testid="globe-sat-detail-card"
              className="pointer-events-auto max-h-full w-[288px] max-w-[82vw] overflow-y-auto rounded-xl border border-sp-line bg-sp-surface/94 p-3 text-xs backdrop-blur-md shadow-modal space-y-2.5"
            >
              <div className="flex items-start justify-between gap-2">
                <div className="min-w-0 space-y-0.5">
                  <div className="flex items-center gap-1.5">
                    <span
                      className={cn(
                        "h-2.5 w-2.5 shrink-0 rounded-full",
                        selectedLiveSat.category === "radar"
                          ? "bg-orange-500"
                          : selectedLiveSat.category === "open-optical"
                            ? "bg-sky-400"
                            : selectedLiveSat.category === "weather-leo"
                              ? "bg-emerald-500"
                              : "bg-slate-400",
                      )}
                    />
                    <span className="truncate text-sm font-semibold text-sp-text">
                      {selectedLiveSat.name}
                    </span>
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5 text-xs text-sp-text-secondary">
                    <span className="font-mono">NORAD {selectedLiveSat.noradId}</span>
                    <span>·</span>
                    <span className="truncate">{selectedLiveSat.operator}</span>
                  </div>
                  <div className="inline-block rounded border border-sp-accent/30 bg-sp-accent/10 px-1.5 py-0.5 text-xs font-medium text-sp-accent">
                    {selectedLiveSat.sensorLabel}
                  </div>
                </div>
                <button
                  type="button"
                  aria-label={t("shell.globe.closeLabel")}
                  onClick={() => {
                    setSelectedLiveNorad(null);
                    setFollowSelectedSat(false);
                  }}
                  className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md border border-sp-line bg-sp-card text-sp-text-secondary hover:text-sp-text cursor-pointer"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              </div>

              <div className="grid grid-cols-2 gap-x-3 gap-y-1.5 rounded-lg border border-sp-line bg-sp-card/50 p-2 text-xs">
                <div>
                  <div className="text-sp-text-muted">{t("shell.globe.satDetailAlt")}</div>
                  <div className="font-mono font-medium text-sp-text">{selectedLiveSat.altKm} km</div>
                </div>
                <div>
                  <div className="text-sp-text-muted">{t("shell.globe.satDetailVel")}</div>
                  <div className="font-mono font-medium text-sp-text">
                    {selectedLiveSat.velKmS.toFixed(2)} km/s
                  </div>
                </div>
                <div>
                  <div className="text-sp-text-muted">{t("shell.globe.satDetailLatLon")}</div>
                  <div className="font-mono font-medium text-sp-text">
                    {selectedLiveSat.lat.toFixed(2)}°, {selectedLiveSat.lon.toFixed(2)}°
                  </div>
                </div>
                <div>
                  <div className="text-sp-text-muted">{t("shell.globe.satDetailInc")}</div>
                  <div className="font-mono font-medium text-sp-text">
                    {selectedLiveSat.inclinationDeg.toFixed(1)}°
                  </div>
                </div>
                <div>
                  <div className="text-sp-text-muted">{t("shell.globe.satDetailPeriod")}</div>
                  <div className="font-mono font-medium text-sp-text">
                    {selectedLiveSat.periodMin} min
                  </div>
                </div>
                <div>
                  <div className="text-sp-text-muted">{t("shell.globe.satDetailRevs")}</div>
                  <div className="font-mono font-medium text-sp-text">
                    {selectedLiveSat.revsPerDay}/d
                  </div>
                </div>
                <div>
                  <div className="text-sp-text-muted">{t("shell.globe.satDetailSwath")}</div>
                  <div className="font-mono font-medium text-sp-text">
                    {selectedLiveSat.swathKm} km
                  </div>
                </div>
                <div>
                  <div className="text-sp-text-muted">{t("shell.globe.satDetailSource")}</div>
                  <div className="truncate font-mono font-medium text-sp-text">
                    {selectedLiveSat.eostageSourceId ?? selectedLiveSat.category}
                  </div>
                </div>
              </div>

              <div className="grid grid-cols-2 gap-1.5">
                <button
                  type="button"
                  data-testid="globe-sat-follow-btn"
                  aria-pressed={followSelectedSat}
                  onClick={() => {
                    const next = !followSelectedSat;
                    setFollowSelectedSat(next);
                    if (next) {
                      setOrbitTour(false);
                      followIntroUntilRef.current = reducedMotion ? 0 : performance.now() + 920;
                      flyCameraTo(
                        {
                          center: [selectedLiveSat.lon, selectedLiveSat.lat],
                          zoom: Math.min(telemetry.zoom, 4.6),
                          pitch: projection === "globe" ? 32 : 0,
                        },
                        false,
                        { keepFollow: true },
                      );
                    }
                  }}
                  className={cn(
                    "flex items-center justify-center gap-1 rounded-lg border px-2 py-1.5 text-xs font-medium cursor-pointer transition-colors",
                    followSelectedSat
                      ? "border-sp-accent bg-sp-accent/15 text-sp-accent"
                      : "border-sp-line bg-sp-card text-sp-text hover:bg-sp-hover",
                  )}
                >
                  <Navigation className="h-3.5 w-3.5" />
                  <span>
                    {followSelectedSat
                      ? t("shell.globe.satStopFollowBtn")
                      : t("shell.globe.satFollowBtn")}
                  </span>
                </button>
                <button
                  type="button"
                  data-testid="globe-sat-fly-btn"
                  onClick={() => {
                    setFollowSelectedSat(false);
                    setOrbitTour(false);
                    flyCameraTo({
                      center: [selectedLiveSat.lon, selectedLiveSat.lat],
                      zoom: 4.5,
                      pitch: projection === "globe" ? 28 : 0,
                    });
                  }}
                  className="flex items-center justify-center gap-1 rounded-lg border border-sp-line bg-sp-card px-2 py-1.5 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
                >
                  <Crosshair className="h-3.5 w-3.5" />
                  <span>{t("shell.globe.satFlyToBtn")}</span>
                </button>
              </div>

              {onAskAgent && (
                <button
                  type="button"
                  data-testid="globe-sat-ask-agent-btn"
                  onClick={() =>
                    handleSubmitStagePrompt(
                      t("shell.globe.satAskAgentPrompt", {
                        name: selectedLiveSat.name,
                        norad: selectedLiveSat.noradId,
                        sensor: selectedLiveSat.sensorLabel,
                        alt: selectedLiveSat.altKm,
                        aoi: effectiveAoiLabel,
                      }),
                      true,
                    )
                  }
                  className="flex w-full items-center justify-center gap-1.5 rounded-lg border border-sp-accent/35 bg-sp-accent/10 px-2.5 py-1.5 text-xs font-medium text-sp-accent hover:bg-sp-accent/15 cursor-pointer"
                >
                  <Bot className="h-3.5 w-3.5" />
                  <span>{t("shell.globe.satAskAgentBtn")}</span>
                </button>
              )}
            </div>
          )}
        </div>

        {!cinemaMode && dockOpen && (
          <aside
            data-testid="globe-floating-dock"
            className="pointer-events-auto flex w-[332px] max-w-[92vw] flex-col overflow-hidden rounded-xl border border-sp-line bg-sp-surface/92 backdrop-blur-md shadow-modal"
          >
          <div className="grid grid-cols-3 gap-1 border-b border-sp-line bg-sp-card/60 p-1">
            <button
              type="button"
              data-testid="globe-tab-layers"
              onClick={() => setActiveTab("layers")}
              className={cn(
                "flex items-center justify-center gap-1 rounded-lg py-1.5 text-xs font-medium cursor-pointer transition-colors",
                activeTab === "layers"
                  ? "bg-sp-surface text-sp-text shadow-xs"
                  : "text-sp-text-secondary hover:text-sp-text",
              )}
            >
              <Layers className="h-3.5 w-3.5" />
              <span>{t("shell.globe.tabStageLayers")}</span>
            </button>
            <button
              type="button"
              data-testid="globe-tab-passes"
              onClick={() => setActiveTab("passes")}
              className={cn(
                "flex items-center justify-center gap-1 rounded-lg py-1.5 text-xs font-medium cursor-pointer transition-colors",
                activeTab === "passes"
                  ? "bg-sp-surface text-sp-text shadow-xs"
                  : "text-sp-text-secondary hover:text-sp-text",
              )}
            >
              <Satellite className="h-3.5 w-3.5" />
              <span>{t("shell.globe.tabOrbits")}</span>
            </button>
            <button
              type="button"
              data-testid="globe-tab-distortion"
              onClick={() => setActiveTab("distortion")}
              className={cn(
                "flex items-center justify-center gap-1 rounded-lg py-1.5 text-xs font-medium cursor-pointer transition-colors",
                activeTab === "distortion"
                  ? "bg-sp-surface text-sp-text shadow-xs"
                  : "text-sp-text-secondary hover:text-sp-text",
              )}
            >
              <Radar className="h-3.5 w-3.5" />
              <span>{t("shell.globe.tabAnalysis")}</span>
            </button>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto p-3 space-y-3">
            {/* ── TAB 1: MULTI-LAYER STAGE STACK ── */}
            {activeTab === "layers" && (
              <div className="space-y-3 text-xs">
                <div className="space-y-1.5 rounded-lg border border-sp-line bg-sp-card/40 p-2.5">
                  <div className="font-semibold text-sp-text">{t("shell.globe.layerStackHeading")}</div>

                  <label className="flex items-center justify-between gap-2 py-1 cursor-pointer">
                    <span className="text-sp-text-secondary">{t("shell.globe.layerAoi")}</span>
                    <input
                      type="checkbox"
                      checked={showAoiLayer}
                      onChange={(e) => setShowAoiLayer(e.target.checked)}
                      className="accent-sp-accent"
                    />
                  </label>

                  <label className="flex items-center justify-between gap-2 py-1 cursor-pointer">
                    <span className="text-sp-text-secondary">
                      {t("shell.globe.layerFootprints")} ({scenes.length})
                    </span>
                    <input
                      type="checkbox"
                      data-testid="globe-layer-footprints-toggle"
                      checked={showFootprintsLayer}
                      onChange={(e) => setShowFootprintsLayer(e.target.checked)}
                      className="accent-sp-accent"
                    />
                  </label>

                  <label className="flex items-center justify-between gap-2 py-1 cursor-pointer">
                    <span className="text-sp-text-secondary">
                      {t("shell.globe.layerQuicklook")} {activeQuicklook ? t("shell.globe.readyTag") : ""}
                    </span>
                    <input
                      type="checkbox"
                      checked={showQuicklookLayer}
                      onChange={(e) => setShowQuicklookLayer(e.target.checked)}
                      className="accent-sp-accent"
                    />
                  </label>

                  <label className="flex items-center justify-between gap-2 py-1 cursor-pointer">
                    <span className="text-sp-text-secondary">
                      {t("shell.globe.layerThematic")}
                      {geodataRasterOverlay?.label ? ` (${geodataRasterOverlay.label})` : ""}
                    </span>
                    <input
                      type="checkbox"
                      checked={showThematicLayer}
                      onChange={(e) => setShowThematicLayer(e.target.checked)}
                      className="accent-sp-accent"
                    />
                  </label>

                  <label className="flex items-center justify-between gap-2 py-1 cursor-pointer">
                    <span className="text-sp-text-secondary">{t("shell.globe.layerDistortion")}</span>
                    <input
                      type="checkbox"
                      checked={showDistortionLayer}
                      onChange={(e) => setShowDistortionLayer(e.target.checked)}
                      className="accent-sp-accent"
                    />
                  </label>

                  <label className="flex items-center justify-between gap-2 py-1 cursor-pointer">
                    <span className="text-sp-text-secondary">
                      {t("shell.globe.layerSatellites")} ({liveSats.length})
                    </span>
                    <input
                      type="checkbox"
                      checked={satellitesLive}
                      onChange={(e) => {
                        const next = e.target.checked;
                        setSatellitesLive(next);
                        if (next && catalogSats.length === 0) {
                          void syncOrbitCatalog(false, { silent: false });
                        }
                      }}
                      className="accent-sp-accent"
                    />
                  </label>

                  <label className="flex items-center justify-between gap-2 py-1 cursor-pointer">
                    <span className="text-sp-text-secondary">{t("shell.globe.layerDayNight")}</span>
                    <input
                      type="checkbox"
                      checked={showDayNight}
                      onChange={(e) => setShowDayNight(e.target.checked)}
                      className="accent-sp-accent"
                    />
                  </label>

                  <label className="flex items-center justify-between gap-2 py-1 cursor-pointer">
                    <span className="text-sp-text-secondary">
                      {t("shell.globe.layerAnnotations")} ({stageAnnotations.length})
                    </span>
                    <input
                      type="checkbox"
                      checked={showAnnotationsLayer}
                      onChange={(e) => setShowAnnotationsLayer(e.target.checked)}
                      className="accent-sp-accent"
                    />
                  </label>
                </div>

                {/* Scene footprints picker */}
                <div className="space-y-1.5 rounded-lg border border-sp-line bg-sp-card/40 p-2.5">
                  <div className="flex items-center justify-between">
                    <span className="font-semibold text-sp-text">{t("shell.globe.footprintsCardHeading")}</span>
                    <span className="text-xs text-sp-text-muted">
                      {t("shell.globe.scenesCountTag", { count: scenes.length })}
                    </span>
                  </div>
                  {scenes.length === 0 ? (
                    <p className="text-xs leading-relaxed text-sp-text-secondary">
                      {t("shell.globe.scenesEmpty")}
                    </p>
                  ) : (
                    <div data-testid="globe-stage-scenes-list" className="max-h-40 space-y-1 overflow-y-auto pr-0.5">
                      {scenes.slice(0, 15).map((sc) => {
                        const active = sc.scene_id === selectedSceneId;
                        return (
                          <button
                            key={sc.scene_id}
                            type="button"
                            onClick={() => {
                              onSelectScene?.(sc.scene_id);
                              if (sc.footprint_bbox) {
                                fitMapToBbox(sc.footprint_bbox);
                              }
                            }}
                            className={cn(
                              "flex w-full flex-col items-start rounded-md border px-2 py-1.5 text-left text-xs cursor-pointer transition-colors",
                              active
                                ? "border-sp-accent/50 bg-sp-accent/10 text-sp-text"
                                : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover",
                            )}
                          >
                            <span className="w-full truncate font-medium text-sp-text">
                              {sc.scene_id}
                            </span>
                            <span className="text-xs text-sp-text-muted">
                              {sc.platform} · {sc.orbit_direction} · {sc.acquisition_datetime?.slice(0, 10)}
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>

                {/* Stage Annotations & Drop Pin Tool */}
                <div className="space-y-1.5 rounded-lg border border-sp-line bg-sp-card/40 p-2.5">
                  <div className="flex items-center justify-between">
                    <span className="font-semibold text-sp-text">{t("shell.globe.layerAnnotations")}</span>
                    <button
                      type="button"
                      data-testid="globe-add-pin-mode-btn"
                      onClick={() => setAddPinMode((prev) => !prev)}
                      className={cn(
                        "flex items-center gap-1 rounded border px-2 py-0.5 text-xs cursor-pointer",
                        addPinMode
                          ? "border-sp-accent bg-sp-accent/15 text-sp-accent font-medium"
                          : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text",
                      )}
                    >
                      <MapPin className="h-3 w-3" />
                      <span>{t("shell.globe.addPinMode")}</span>
                    </button>
                  </div>
                  <div data-testid="globe-annotations-list" className="space-y-1">
                    {stageAnnotations.map((ann, idx) => (
                      <button
                        key={ann.id ?? `${ann.lng}-${ann.lat}-${idx}`}
                        type="button"
                        onClick={() =>
                          flyCameraTo({ center: [ann.lng, ann.lat], zoom: 12.2, pitch: 58 })
                        }
                        className="flex w-full items-center justify-between gap-2 rounded border border-sp-line bg-sp-surface px-2 py-1 text-left text-xs hover:bg-sp-hover cursor-pointer"
                      >
                        <span className="truncate font-medium text-sp-text">{ann.title}</span>
                        <span className="shrink-0 font-mono text-xs text-sp-text-muted">
                          {ann.lat.toFixed(2)}°
                        </span>
                      </button>
                    ))}
                  </div>
                </div>

                {/* Terrain Exaggeration & Camera Pitch Presets */}
                <div className="space-y-2 rounded-lg border border-sp-line bg-sp-card/40 p-2.5">
                  <label className="flex items-center justify-between text-xs font-medium text-sp-text-secondary">
                    <span>{t("shell.globe.terrainExaggeration")}</span>
                    <span className="font-mono text-sp-text">{terrainExaggeration.toFixed(1)}x</span>
                  </label>
                  <input
                    type="range"
                    min={10}
                    max={28}
                    step={1}
                    value={Math.round(terrainExaggeration * 10)}
                    onChange={(e) => setTerrainExaggeration(Number(e.target.value) / 10)}
                    className="w-full accent-sp-accent cursor-pointer"
                  />
                  <div className="grid grid-cols-3 gap-1.5">
                    <button
                      type="button"
                      onClick={() => flyCameraTo({ pitch: 0, bearing: 0 })}
                      className="rounded border border-sp-line bg-sp-surface py-1 text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer"
                    >
                      {t("shell.globe.viewPresetTop")}
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        setProjection("globe");
                        setTerrain3d(true);
                        flyCameraTo({ pitch: 52, bearing: -18 });
                      }}
                      className="rounded border border-sp-line bg-sp-surface py-1 text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer"
                    >
                      {t("shell.globe.viewPresetOblique")}
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        setProjection("globe");
                        setTerrain3d(true);
                        flyCameraTo({ pitch: 68, bearing: 35 });
                      }}
                      className="rounded border border-sp-line bg-sp-surface py-1 text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer"
                    >
                      {t("shell.globe.viewPresetValley")}
                    </button>
                  </div>
                </div>

                <div className="text-xs leading-relaxed text-sp-text-muted">
                  {t("shell.globe.attributions")}
                </div>
              </div>
            )}

            {/* ── TAB 2: CONSTELLATION & OVERPASS TIMELINE ── */}
            {activeTab === "passes" && (
              <div className="space-y-2.5">
                <button
                  type="button"
                  data-testid="globe-sync-catalog-btn"
                  disabled={catalogBusy}
                  onClick={() => void syncOrbitCatalog(false)}
                  className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-sp-accent-fill px-3 py-2 text-xs font-medium text-sp-accent-ink hover:opacity-90 disabled:opacity-50 cursor-pointer"
                >
                  <RefreshCw className={cn("h-3.5 w-3.5", catalogBusy && "animate-spin")} />
                  <span>
                    {catalogBusy ? t("shell.globe.loadingCatalogBtn") : t("shell.globe.loadCatalogBtn")}
                  </span>
                </button>

                <div className="grid grid-cols-2 gap-1.5">
                  <button
                    type="button"
                    onClick={() => setPassWindowDir("future")}
                    className={cn(
                      "rounded-md border px-2 py-1 text-xs cursor-pointer",
                      passWindowDir === "future"
                        ? "border-sp-accent/40 bg-sp-accent/10 font-medium text-sp-accent"
                        : "border-sp-line bg-sp-card text-sp-text-secondary",
                    )}
                  >
                    {t("shell.globe.passFutureTab")}
                  </button>
                  <button
                    type="button"
                    onClick={() => setPassWindowDir("past")}
                    className={cn(
                      "rounded-md border px-2 py-1 text-xs cursor-pointer",
                      passWindowDir === "past"
                        ? "border-sp-accent/40 bg-sp-accent/10 font-medium text-sp-accent"
                        : "border-sp-line bg-sp-card text-sp-text-secondary",
                    )}
                  >
                    {t("shell.globe.passPastTab")}
                  </button>
                </div>

                <SpSelect
                  value={sensorFilter}
                  onChange={(v) => setSensorFilter(v as "all" | SatelliteSensorCategory)}
                  options={sensorFilterOptions}
                  aria-label={t("shell.globe.sensorFilterLabel")}
                  data-testid="globe-sensor-filter-select"
                  size="sm"
                />

                {catalogSource && (
                  <div className="text-xs text-sp-text-secondary">
                    {catalogSource} · {t("shell.globe.catalogCountTag", { count: catalogSats.length })}
                  </div>
                )}
                {catalogWarning && (
                  <div className="rounded border border-sp-warning-text/30 bg-sp-warning-bg px-2 py-1 text-xs text-sp-warning-text">
                    {catalogWarning}
                  </div>
                )}
                {catalogError && (
                  <div className="rounded border border-sp-danger-text/30 bg-sp-danger-bg px-2 py-1 text-xs text-sp-danger-text">
                    {catalogError}
                  </div>
                )}

                {catalogSats.length === 0 ? (
                  <div className="rounded-lg border border-sp-line bg-sp-card/40 p-3 text-xs leading-relaxed text-sp-text-secondary">
                    {t("shell.globe.noPassesHint")}
                  </div>
                ) : (
                  <div data-testid="globe-passes-list" className="space-y-1.5">
                    {computedPasses.map((pass) => {
                      const active = selectedPass?.id === pass.id;
                      return (
                        <div
                          key={pass.id}
                          onClick={() => {
                            setSelectedPassId(pass.id);
                            setSelectedLiveNorad(pass.noradId);
                            setFollowSelectedSat(false);
                            setSatellitesLive(true);
                            setTimelinePlaying(false);
                            setSimOffsetMin(
                              Math.round((pass.tClosestMs - timelineEpochMs) / 60_000),
                            );
                          }}
                          className={cn(
                            "rounded-lg border p-2 text-xs cursor-pointer transition-colors",
                            active
                              ? "border-sp-accent/50 bg-sp-accent/5"
                              : "border-sp-line bg-sp-card/40 hover:bg-sp-hover",
                          )}
                        >
                          <div className="flex items-center justify-between gap-1.5">
                            <span className="font-semibold text-sp-text">{pass.name}</span>
                            <span
                              className={cn(
                                "rounded px-1.5 py-0.5 text-xs font-medium",
                                pass.verdict === "direct"
                                  ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                                  : pass.verdict === "swath"
                                    ? "bg-sky-500/15 text-sky-700 dark:text-sky-300"
                                    : "bg-slate-500/15 text-sp-text-secondary",
                              )}
                            >
                              {verdictLabel(pass.verdict)}
                            </span>
                          </div>
                          <div className="mt-1 flex items-center justify-between text-xs text-sp-text-secondary">
                            <span>{formatPassTime(pass.tClosestMs)}</span>
                            <span>
                              {pass.node === "ascending"
                                ? t("shell.globe.ascShort")
                                : t("shell.globe.descShort")}{" "}
                              · {t("shell.globe.elevAngleLabel", { deg: pass.maxElevationDeg })}
                            </span>
                          </div>
                          <div className="mt-0.5 text-xs text-sp-text-muted">
                            {pass.sensorLabel} ·{" "}
                            {t("shell.globe.nadirDistLabel", { km: pass.groundDistanceKm })}
                          </div>
                          {active && onAskAgent && (
                            <button
                              type="button"
                              data-testid="globe-pass-ask-agent-btn"
                              onClick={(e) => {
                                e.stopPropagation();
                                const dir = pass.node === "ascending" ? "ASCENDING" : "DESCENDING";
                                handleSubmitStagePrompt(
                                  t("shell.globe.askAgentPassPrompt", {
                                    name: pass.name,
                                    sensor: pass.sensorLabel,
                                    dir,
                                    time: formatPassTime(pass.tClosestMs),
                                  }),
                                  true,
                                );
                              }}
                              className="mt-1.5 flex w-full items-center justify-center gap-1 rounded border border-sp-accent/35 bg-sp-accent/10 px-2 py-1 text-xs font-medium text-sp-accent hover:bg-sp-accent/15 cursor-pointer"
                            >
                              <Bot className="h-3 w-3" />
                              <span>{t("shell.globe.askAgentPassBtn")}</span>
                            </button>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            )}

            {/* ── TAB 3: SAR GEOMETRIC DISTORTION ── */}
            {activeTab === "distortion" && (
              <>
                <div className="space-y-2.5 rounded-lg border border-sp-line bg-sp-card/40 p-3">
                  <div className="space-y-1">
                    <label className="text-xs font-medium text-sp-text-secondary">
                      {t("shell.globe.orbitMode")}
                    </label>
                    <SpSelect
                      value={orbitMode}
                      onChange={(v) => setOrbitMode(v as "both" | "ascending" | "descending")}
                      options={orbitModeOptions}
                      aria-label={t("shell.globe.orbitMode")}
                      data-testid="globe-orbit-mode-select"
                      size="sm"
                    />
                  </div>

                  <div className="grid grid-cols-2 gap-2">
                    <div className="space-y-1">
                      <label className="text-xs font-medium text-sp-text-secondary">
                        {t("shell.globe.lookSide")}
                      </label>
                      <SpSelect
                        value={lookSide}
                        onChange={(v) => setLookSide(v as "right" | "left")}
                        options={lookSideOptions}
                        aria-label={t("shell.globe.lookSide")}
                        data-testid="globe-look-side-select"
                        size="sm"
                      />
                    </div>
                    <div className="space-y-1">
                      <label className="flex items-center justify-between text-xs font-medium text-sp-text-secondary">
                        <span>{t("shell.globe.incidenceLabel")}</span>
                        <span className="font-mono text-sp-text">{incidenceDeg}°</span>
                      </label>
                      <input
                        type="range"
                        min={20}
                        max={58}
                        step={1}
                        value={incidenceDeg}
                        onChange={(e) => setIncidenceDeg(Number(e.target.value))}
                        className="mt-1.5 w-full accent-sp-accent cursor-pointer"
                      />
                    </div>
                  </div>

                  <button
                    type="button"
                    data-testid="globe-run-distortion-btn"
                    disabled={distortionBusy}
                    onClick={() => void handleRunSarDistortion()}
                    className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-sp-accent-fill px-3 py-2 text-xs font-medium text-sp-accent-ink hover:opacity-90 disabled:opacity-50 cursor-pointer"
                  >
                    <Radar className="h-3.5 w-3.5" />
                    <span>
                      {distortionBusy ? t("shell.globe.analyzingBtn") : t("shell.globe.analyzeBtn")}
                    </span>
                  </button>

                  {distortionError && (
                    <div className="rounded-md border border-sp-danger-text/30 bg-sp-danger-bg px-2.5 py-2 text-xs text-sp-danger-text">
                      {distortionError}
                    </div>
                  )}
                </div>

                {/* Color Legend */}
                <div className="grid grid-cols-2 gap-1.5 rounded-lg border border-sp-line bg-sp-card/30 px-2.5 py-2 text-xs text-sp-text-secondary">
                  <div className="flex items-center gap-1.5">
                    <span className="h-2.5 w-2.5 rounded-xs bg-emerald-500" />
                    <span>{t("shell.globe.legendNormal")}</span>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <span className="h-2.5 w-2.5 rounded-xs bg-amber-500" />
                    <span>{t("shell.globe.legendForeshortening")}</span>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <span className="h-2.5 w-2.5 rounded-xs bg-red-500" />
                    <span>{t("shell.globe.legendLayover")}</span>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <span className="h-2.5 w-2.5 rounded-xs border border-slate-500 bg-slate-800" />
                    <span>{t("shell.globe.legendShadow")}</span>
                  </div>
                </div>

                {analysisResult && (
                  <div data-testid="globe-distortion-results" className="space-y-2.5">
                    <div className="rounded-lg border border-emerald-500/30 bg-emerald-500/5 px-3 py-2 text-xs text-sp-text">
                      <div className="font-medium text-emerald-700 dark:text-emerald-300">
                        {analysisResult.summary_zh}
                      </div>
                      <div className="mt-1 text-xs text-sp-text-secondary">
                        {analysisResult.dem_source} · {analysisResult.grid_width}×{analysisResult.grid_height} (~{analysisResult.pixel_size_m} m/px)
                      </div>
                    </div>

                    {analysisResult.ascending && analysisResult.descending && (
                      <div className="flex items-center justify-between gap-2 text-xs">
                        <span className="text-sp-text-secondary">{t("shell.globe.overlayOrbitSwitch")}</span>
                        <div className="inline-flex rounded border border-sp-line bg-sp-card p-0.5">
                          <button
                            type="button"
                            onClick={() => setDisplayedOrbit("ascending")}
                            className={cn(
                              "rounded px-2 py-0.5 text-xs cursor-pointer",
                              displayedOrbit === "ascending"
                                ? "bg-sp-surface font-medium text-sp-text shadow-xs"
                                : "text-sp-text-secondary",
                            )}
                          >
                            {t("shell.globe.ascShort")}
                          </button>
                          <button
                            type="button"
                            onClick={() => setDisplayedOrbit("descending")}
                            className={cn(
                              "rounded px-2 py-0.5 text-xs cursor-pointer",
                              displayedOrbit === "descending"
                                ? "bg-sp-surface font-medium text-sp-text shadow-xs"
                                : "text-sp-text-secondary",
                            )}
                          >
                            {t("shell.globe.descShort")}
                          </button>
                        </div>
                      </div>
                    )}

                    <div className="flex items-center gap-2 text-xs">
                      <Eye className="h-3.5 w-3.5 text-sp-text-secondary" />
                      <span className="text-sp-text-secondary">{t("shell.globe.overlayOpacity")}</span>
                      <input
                        type="range"
                        min={15}
                        max={100}
                        value={Math.round(overlayOpacity * 100)}
                        onChange={(e) => setOverlayOpacity(Number(e.target.value) / 100)}
                        className="flex-1 accent-sp-accent cursor-pointer"
                      />
                      <span className="w-9 text-right font-mono text-xs">
                        {Math.round(overlayOpacity * 100)}%
                      </span>
                    </div>

                    <div className="grid grid-cols-1 gap-2">
                      {analysisResult.ascending &&
                        renderOrbitCard(
                          t("shell.globe.ascLabel"),
                          analysisResult.ascending.stats,
                          analysisResult.recommended_orbit === "ascending",
                        )}
                      {analysisResult.descending &&
                        renderOrbitCard(
                          t("shell.globe.descLabel"),
                          analysisResult.descending.stats,
                          analysisResult.recommended_orbit === "descending",
                        )}
                    </div>

                    <div className="grid grid-cols-1 gap-1.5 pt-1">
                      {onOpenWorkbenchSearch && (
                        <button
                          type="button"
                          data-testid="globe-search-orbit-btn"
                          onClick={() =>
                            onOpenWorkbenchSearch(analysisResult.recommended_orbit ?? displayedOrbit)
                          }
                          className="flex items-center justify-center gap-1.5 rounded-lg border border-sp-line bg-sp-card px-3 py-1.5 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
                        >
                          <Search className="h-3.5 w-3.5" />
                          <span>{t("shell.globe.sendToSearchBtn")}</span>
                        </button>
                      )}
                      {onAskAgent && (
                        <button
                          type="button"
                          data-testid="globe-ask-agent-distortion-btn"
                          onClick={() => {
                            const rec =
                              analysisResult.recommended_orbit === "ascending"
                                ? `${t("shell.globe.ascShort")} (ASCENDING)`
                                : `${t("shell.globe.descShort")} (DESCENDING)`;
                            const b = analysisResult.bbox.map((v) => v.toFixed(3)).join(", ");
                            handleSubmitStagePrompt(
                              t("shell.globe.askAgentDistortionPrompt", {
                                bbox: b,
                                overlayId: analysisResult.overlay_id,
                                summary: analysisResult.summary_zh,
                                orbit: rec,
                              }),
                              false,
                            );
                          }}
                          className="flex items-center justify-center gap-1.5 rounded-lg border border-sp-accent/35 bg-sp-accent/10 px-3 py-1.5 text-xs font-medium text-sp-accent hover:bg-sp-accent/15 cursor-pointer"
                        >
                          <Bot className="h-3.5 w-3.5" />
                          <span>{t("shell.globe.sendToAgentBtn")}</span>
                        </button>
                      )}
                    </div>
                  </div>
                )}
              </>
            )}
          </div>
        </aside>
        )}
      </div>

      {/* ── FLOATING BOTTOM HUD: TELEMETRY + TIMELINE + STAGE CO-PILOT BAR ── */}
      <div className="relative z-30 flex flex-col gap-1.5 pl-[116px]">
        {/* Telemetry & Orbit Timeline Row */}
        <div className="pointer-events-auto flex flex-wrap items-center justify-between gap-2 rounded-xl border border-sp-line bg-sp-surface/90 px-3 py-1.5 text-xs backdrop-blur-md shadow-overlay">
          <div
            data-testid="globe-telemetry-bar"
            className="flex flex-wrap items-center gap-2 font-mono text-xs text-sp-text-secondary"
          >
            {telemetry.lat !== null && telemetry.lng !== null ? (
              <span>
                {telemetry.lat.toFixed(3)}°, {telemetry.lng.toFixed(3)}°
              </span>
            ) : (
              <span data-testid="globe-coordinates-unavailable">
                {t("shell.globe.coordinatesUnavailable")}
              </span>
            )}
            {telemetry.elevM !== null && (
              <span className="text-emerald-600 dark:text-emerald-400">
                Alt {telemetry.elevM}m
              </span>
            )}
            <span>Z {telemetry.zoom.toFixed(1)}</span>
            <span>Pitch {telemetry.pitch}°</span>
            <span>Brg {telemetry.bearing}°</span>
            <button
              type="button"
              onClick={() =>
                flyCameraTo({ center: [104.5, 30.5], zoom: 2.35, pitch: 12, bearing: 0 })
              }
              className="inline-flex items-center gap-1 rounded border border-sp-line bg-sp-card px-1.5 py-0.5 font-sans text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer"
            >
              <Minus className="h-3 w-3" />
              <span>{t("shell.globe.zoomOutBtn")}</span>
            </button>
            <button
              type="button"
              onClick={() => flyCameraTo({ zoom: Math.min(18, telemetry.zoom + 1.4) })}
              aria-label={t("shell.globe.zoomInAria")}
              className="inline-flex items-center justify-center rounded border border-sp-line bg-sp-card p-0.5 text-sp-text-secondary hover:text-sp-text cursor-pointer"
            >
              <Plus className="h-3 w-3" />
            </button>
          </div>

          <div
            data-testid="globe-timeline-bar"
            className="flex flex-wrap items-center gap-2 text-xs"
          >
            <button
              type="button"
              data-testid="globe-timeline-play-btn"
              aria-pressed={timelinePlaying}
              onClick={() => {
                if (!satellitesLive && catalogSats.length === 0) {
                  void syncOrbitCatalog(false);
                }
                setTimelinePlaying((prev) => !prev);
              }}
              className="flex items-center gap-1 rounded border border-sp-line bg-sp-card px-2 py-0.5 font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
            >
              {timelinePlaying ? <Pause className="h-3 w-3" /> : <Play className="h-3 w-3" />}
              <span>{timelinePlaying ? t("shell.globe.pauseTimeline") : t("shell.globe.playTimeline")}</span>
            </button>

            <button
              type="button"
              data-testid="globe-timeline-live-btn"
              onClick={() => {
                setTimelineEpochMs(Date.now());
                setSimOffsetMin(0);
                setTimelinePlaying(false);
              }}
              className={cn(
                "rounded border px-2 py-0.5 text-xs font-medium cursor-pointer",
                simOffsetMin === 0 && !timelinePlaying
                  ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                  : "border-sp-line bg-sp-card text-sp-text-secondary hover:text-sp-text",
              )}
            >
              {t("shell.globe.liveNow")}
            </button>

            <button
              type="button"
              data-testid="globe-timeline-speed-btn"
              onClick={() => setTimelineSpeedIdx((i) => (i + 1) % TIMELINE_SPEEDS.length)}
              className="rounded border border-sp-line bg-sp-card px-1.5 py-0.5 font-mono text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer"
            >
              {TIMELINE_SPEEDS[timelineSpeedIdx]}x
            </button>

            <input
              type="range"
              data-testid="globe-timeline-slider"
              aria-label={t("shell.globe.timelineSliderAria")}
              min={-7 * 1440}
              max={7 * 1440}
              step={15}
              value={Math.round(simOffsetMin)}
              onChange={(e) => {
                setTimelinePlaying(false);
                setSimOffsetMin(Number(e.target.value));
              }}
              className="w-28 accent-sp-accent cursor-pointer"
            />
            <span className="font-mono text-xs text-sp-text-secondary">
              {formatIsoClock(simTimeMs)}
            </span>
          </div>
        </div>

        {/* Bottom Stage Co-Pilot Command Bar */}
        {!cinemaMode && onAskAgent && (
          <div className="pointer-events-auto flex flex-wrap items-center gap-2 rounded-xl border border-sp-line bg-sp-surface/94 px-3 py-1.5 backdrop-blur-md shadow-modal">
            <Bot className="h-4 w-4 shrink-0 text-sp-accent" />
            <input
              type="text"
              data-testid="globe-agent-command-input"
              value={stagePromptText}
              onChange={(e) => setStagePromptText(e.target.value)}
              onKeyDown={(e) => {
                if (
                  e.key === "Enter" &&
                  !e.shiftKey &&
                  !e.nativeEvent.isComposing &&
                  e.keyCode !== 229 &&
                  stagePromptText.trim()
                ) {
                  e.preventDefault();
                  handleSubmitStagePrompt(undefined, true);
                }
              }}
              placeholder={t("shell.globe.commandPlaceholder")}
              className="min-w-[180px] flex-1 bg-transparent text-xs text-sp-text placeholder:text-sp-text-muted outline-none"
            />
            <div className="flex items-center gap-1">
              <button
                type="button"
                onClick={() =>
                  handleSubmitStagePrompt(
                    t("shell.globe.quickComparePrompt", { aoi: effectiveAoiLabel }),
                    true,
                  )
                }
                className="rounded-md border border-sp-line bg-sp-card px-2 py-1 text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer"
              >
                {t("shell.globe.quickCompareBtn")}
              </button>
              <button
                type="button"
                onClick={() =>
                  handleSubmitStagePrompt(
                    t("shell.globe.quickOpticsPrompt", { aoi: effectiveAoiLabel }),
                    true,
                  )
                }
                className="rounded-md border border-sp-line bg-sp-card px-2 py-1 text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer"
              >
                {t("shell.globe.quickOpticsBtn")}
              </button>
              <button
                type="button"
                data-testid="globe-agent-command-send"
                disabled={!stagePromptText.trim()}
                onClick={() => handleSubmitStagePrompt(undefined, true)}
                className="inline-flex items-center gap-1 rounded-lg bg-sp-accent-fill px-2.5 py-1 text-xs font-medium text-sp-accent-ink hover:opacity-90 disabled:opacity-45 cursor-pointer"
              >
                <Send className="h-3 w-3" />
                <span>{t("shell.globe.commandSend")}</span>
              </button>
            </div>
          </div>
        )}
      </div>
      </div>
    </div>
  );
}
