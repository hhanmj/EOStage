import { useEffect, useMemo, useRef, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";
import {
  AlertTriangle,
  ArrowRight,
  Check,
  CheckCircle2,
  CloudRain,
  Copy,
  Download,
  FolderOpen,
  Loader2,
  Pin,
  RotateCcw,
  Scale,
  SlidersHorizontal,
  Table2,
  X,
} from "lucide-react";
import {
  MapOverlayPushIcon,
  PhaseCorrectIcon,
  VelocitySeriesIcon,
} from "@/components/icons/InsarIcons";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { revealLocalFile } from "@/lib/bridge";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";
import { formatBytes } from "@/shell/api/rowProjection";
import {
  willShapefileExceedDbfLimit,
  type InsarModeQualityVerdict,
  type InsarTransitWeatherReport,
} from "@/shell/api/insarMintpy";
import {
  STRATIFIED_TROPO_HIGH_FLAG,
  STRATIFIED_TROPO_HIGH_THRESHOLD_MM,
  type WeatherCrosscheckResponse,
} from "@/shell/api/weather";
import {
  PINNED_SERIES_COLORS,
  buildMintpyTimeSeriesGeometry,
  formatPixelSeriesTsv,
  getColormapPolarityInfo,
  normalizeVelocityColormap,
  selectTimeSeriesXAxisLabelIndexes,
  MINTPY_PLOT_COLORS,
  type InsarStretchMode,
  type InsarVelocityColormap,
  type PinnedPixelSeriesInput,
} from "@/lib/insarMintpyPlot";
import { InsarVelocityColorbar } from "./InsarVelocityColorbar";
import { ColormapPickerPopover } from "./ColormapPickerPopover";
import { StretchRangeControl } from "./StretchRangeControl";
import { SpSelect } from "@/components/ui/SpSelect";
import { InsarModeQualityCard } from "./InsarModeQualityCard";
import { InsarMapPreview } from "./InsarMapPreview";
import {
  buildInsarMapOverlayFromResult,
  parseBoundsLatLonToBbox,
  resolveExecutedTroposphere,
} from "@/lib/insarMapOverlay";
import {
  canExportInsarQgisBundle,
  exportInsarQgisBundle,
  type MintpyGeotiffExporter,
} from "@/lib/insarQgisExportActions";
import type { QgisExportResponse, QgisInteropInvoker } from "@/lib/qgisInteropClient";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import type { Hyp3MintpyTropoMethod } from "@/shell/api/hyp3";
import type { InsarTsInvariantFlag } from "@/lib/insarTsBridge";

export interface MintpyOverviewData {
  preview_png_path?: string;
  preview_png_data_url?: string;
  map_overlay_png_path?: string;
  map_overlay_png_data_url?: string;
  map_overlay_bounds_latlon?: number[];
  map_overlay_crs?: string | null;
  map_overlay_shape?: [number, number] | number[];
  map_overlay_alignment_mode?: string | null;
  map_overlay_alignment_error_m?: {
    rms_m: number;
    max_m: number;
    pixel_size_m: number;
    control_point_count: number;
    roundtrip_exact_count: number;
  } | null;
  mode_quality?: InsarModeQualityVerdict | null;
  provenance?: {
    engine?: string;
    engine_version?: string | null;
    gdal_version?: string | null;
    algorithm?: string;
    deramp?: string | null;
    troposphere?: string | null;
    topographic_residual?: string | null;
    active_velocity_file?: string | null;
    timeseries_base_sha256?: string | null;
  } | null;
  shape?: [number, number] | number[];
  unit?: string;
  crs_epsg?: number | null;
  utm_zone?: string | null;
  bounds_latlon?: number[];
  reference_y?: number | null;
  reference_x?: number | null;
  reference_lat?: number | null;
  reference_lon?: number | null;
  reference_date?: string | null;
  dates?: string[];
  bperp_m?: number[];
  colormap?: string | null;
  stats?: {
    min_mm_yr?: number | null;
    max_mm_yr?: number | null;
    mean_mm_yr?: number | null;
    p95_abs_mm_yr?: number | null;
    sigma_mad_mm_yr?: number | null;
    display_vabs_mm_yr?: number | null;
    display_vmin_mm_yr?: number | null;
    display_vmax_mm_yr?: number | null;
    stretch_mode?: "auto" | "symmetric" | "asymmetric" | string | null;
    p98_abs_mm_yr?: number | null;
    vabs_applied_mm_yr?: number | null;
    vabs_override_mm_yr?: number | null;
    full_valid_pixels?: number | null;
    valid_sampled_pixels?: number;
    applied_min_spatial_coh?: number | null;
    applied_max_velocity_std_mm_yr?: number | null;
    filter_relaxed?: boolean;
  };
}

export interface MintpyPixelData {
  status: "ok" | "out_of_bounds" | "masked_nodata" | string;
  row?: number | null;
  col?: number | null;
  lat?: number | null;
  lon?: number | null;
  unit?: string;
  los_sign?: string;
  wavelength_m?: number | null;
  orbit_direction?: string | null;
  reference_date?: string | null;
  reference_y?: number | null;
  reference_x?: number | null;
  reference_lat?: number | null;
  reference_lon?: number | null;
  compare_reference_applied?: boolean;
  velocity_mm_yr?: number | null;
  velocity_std_mm_yr?: number | null;
  fitted_velocity_mm_yr?: number | null;
  seasonal_amplitude_mm?: number | null;
  step_offset_mm?: number | null;
  temporal_coherence?: number | null;
  dem_height_m?: number | null;
  fit_model?: "linear" | "linear_seasonal" | "linear_step" | string;
  fit_rms_mm?: number | null;
  dates?: string[];
  raw_mm?: number[];
  corrected_mm?: number[];
  fitted_mm?: number[];
  residual_mm?: number[];
  invariant_flags?: InsarTsInvariantFlag[];
}

export interface MintpyCorrectionsSummary {
  deramp?: string;
  troposphere?: string;
  topographic_residual?: boolean;
  streaming_mode?: string;
  rms_before_mean_mm?: number;
  rms_after_mean_mm?: number;
  valid_pixel_count?: number;
  velocity_min_mm_yr?: number | null;
  velocity_max_mm_yr?: number | null;
  warnings?: string[];
  mode_quality?: InsarModeQualityVerdict | null;
}

export interface InsarMintpyResultPanelProps {
  workspaceDir: string;
  overview: MintpyOverviewData;
  pixelData: MintpyPixelData | null;
  correctionsReport: MintpyCorrectionsSummary | null;
  weatherReport: InsarTransitWeatherReport | null;
  queryingPixel: boolean;
  applyingCorrections: boolean;
  applyCorrectionsDisabled?: boolean;
  checkingWeather: boolean;
  exportingFormat: string | null;
  deramp: "no" | "linear" | "quadratic";
  troposphere: Hyp3MintpyTropoMethod;
  troposphereLocked?: boolean;
  /** True when a completed run_status.json omitted or stored an unrecognized tropo mode. */
  troposphereUnknown?: boolean;
  topographicResidual: boolean;
  tempCohThreshold: string;
  referenceLalo: string;
  referenceDate: string;
  fitModel: "linear" | "linear_seasonal";
  onChangeDeramp: (val: "no" | "linear" | "quadratic") => void;
  onChangeTroposphere: (val: Hyp3MintpyTropoMethod) => void;
  onChangeTopographicResidual: (val: boolean) => void;
  onChangeTempCohThreshold: (val: string) => void;
  onChangeReferenceLalo: (val: string) => void;
  onChangeReferenceDate: (val: string) => void;
  onChangeFitModel: (val: "linear" | "linear_seasonal") => void;
  onPickPixel: (row: number, col: number) => void;
  onPickLatLon?: (lat: number, lon: number) => void;
  onApplyCorrections: () => void;
  onCheckWeather: () => void;
  onCrosscheckGacosEra5?: () => void;
  onLoadStagedEra5Files?: () => void;
  loadingStagedEra5?: boolean;
  stagedEra5Count?: number;
  crosscheckingGacos?: boolean;
  gacosCrosscheckDisabled?: boolean;
  gacosCrosscheckDisabledHint?: string | null;
  gacosCrosscheckResult?: WeatherCrosscheckResponse | null;
  gacosCrosscheckError?: string | null;
  /** Persistent warnings or refresh errors from listing staged ERA5 files. */
  stagedEra5Notice?: string | null;
  /** Optional verified stratified risk flag or AOI relief (m) for dimensionally valid threshold checks. */
  stratifiedRiskFlag?: string | null;
  aoiReliefM?: number | null;
  onExportFormat: (fmt: "geotiff" | "gpkg" | "shp" | "csv" | "qc_brief") => void;
  lastExportInfo?: { format: string; output_path: string; size_bytes: number } | null;
  onPushToMap?: () => void;
  onPreviewExportOnMap?: (filePath: string) => void | Promise<void>;
  /** Quick jump back to Step 04 when the locked troposphere mode must change. */
  onReturnToStep04?: () => void;
  /** Open the docked InSAR Assistant to interpret velocity/quality results. */
  onInterpretResults?: () => void;
  /** Whether Step 05 is currently visible (unmounts embedded MapLibre when inactive). */
  mapActive?: boolean;
  /** Hide the inline single-pixel time-series card when an external drawer renders it. */
  hideInlinePixelTimeSeries?: boolean;
  /** Optional top slot rendered inside the result panel. */
  topSlot?: ReactNode;
  /** Optional bottom slot (e.g., InsarTimeSeriesDrawer) docked below the velocity map to avoid layout jumps. */
  bottomSlot?: ReactNode;
  /** Optional controlled pinned comparison pixels shared with external drawer. */
  pinnedPoints?: PinnedPixelSeriesInput[];
  onChangePinnedPoints?: Dispatch<SetStateAction<PinnedPixelSeriesInput[]>>;
  /** Crameri v8.0.1 colormap, coherence filter, and zero-anchored stretch controls. */
  velocityColormap?: InsarVelocityColormap;
  velocityMinSpatialCoh?: number;
  velocityVabsOverride?: number | null;
  velocityStretchMode?: InsarStretchMode;
  velocityVminOverride?: number | null;
  velocityVmaxOverride?: number | null;
  onChangeVelocityDisplay?: (patch: {
    colormap?: InsarVelocityColormap;
    minSpatialCoh?: number;
    vabsOverrideMmYr?: number | null;
    stretchMode?: InsarStretchMode;
    vminOverrideMmYr?: number | null;
    vmaxOverrideMmYr?: number | null;
  }) => void;
  /** Optional requested display parameters (latest user intent for QGIS export before worker redraw). */
  requestedVelocityColormap?: InsarVelocityColormap;
  requestedVelocityStretchMode?: InsarStretchMode;
  requestedVelocityVabsOverride?: number | null;
  requestedVelocityVminOverride?: number | null;
  requestedVelocityVmaxOverride?: number | null;
  /** Optional transect endpoints rendered on the Step 05 velocity map. */
  transectStart?: { lat: number; lon: number } | null;
  transectEnd?: { lat: number; lon: number } | null;
  /** Optional QGIS bundle export provenance & dependency hooks. */
  condaEnvPath?: string | null;
  stackId?: string | null;
  stackName?: string | null;
  sourceKind?: string | null;
  deformationTifPath?: string | null;
  coherenceTifPath?: string | null;
  qgisInvoker?: QgisInteropInvoker;
  mintpyExporter?: MintpyGeotiffExporter;
  onRevealExportPath?: (
    path: string,
  ) =>
    | Promise<{ ok: boolean; error?: string | null } | void>
    | { ok: boolean; error?: string | null }
    | void;
}

export function InsarMintpyResultPanel({
  workspaceDir,
  overview,
  pixelData,
  correctionsReport,
  weatherReport,
  queryingPixel,
  applyingCorrections,
  applyCorrectionsDisabled = false,
  checkingWeather,
  exportingFormat,
  deramp,
  troposphere,
  troposphereLocked = false,
  troposphereUnknown = false,
  topographicResidual,
  tempCohThreshold,
  referenceLalo,
  referenceDate,
  fitModel,
  onChangeDeramp,
  onChangeTroposphere,
  onChangeTopographicResidual,
  onChangeTempCohThreshold,
  onChangeReferenceLalo,
  onChangeReferenceDate,
  onChangeFitModel,
  onPickPixel,
  onPickLatLon,
  onApplyCorrections,
  onCheckWeather,
  onCrosscheckGacosEra5,
  onLoadStagedEra5Files,
  loadingStagedEra5 = false,
  stagedEra5Count = 0,
  crosscheckingGacos = false,
  gacosCrosscheckDisabled = false,
  gacosCrosscheckDisabledHint = null,
  gacosCrosscheckResult = null,
  gacosCrosscheckError = null,
  stagedEra5Notice = null,
  stratifiedRiskFlag = null,
  aoiReliefM = null,
  onExportFormat,
  lastExportInfo,
  onPushToMap,
  onPreviewExportOnMap,
  onReturnToStep04,
  onInterpretResults,
  mapActive = true,
  hideInlinePixelTimeSeries = false,
  topSlot,
  bottomSlot,
  pinnedPoints: controlledPinnedPoints,
  onChangePinnedPoints,
  velocityColormap,
  velocityMinSpatialCoh = 0.4,
  velocityVabsOverride = null,
  velocityStretchMode,
  velocityVminOverride = null,
  velocityVmaxOverride = null,
  requestedVelocityColormap,
  requestedVelocityStretchMode,
  requestedVelocityVabsOverride,
  requestedVelocityVminOverride,
  requestedVelocityVmaxOverride,
  onChangeVelocityDisplay,
  transectStart = null,
  transectEnd = null,
  condaEnvPath = null,
  stackId = null,
  stackName = null,
  sourceKind = "hyp3",
  deformationTifPath = null,
  coherenceTifPath = null,
  qgisInvoker,
  mintpyExporter,
  onRevealExportPath,
}: InsarMintpyResultPanelProps) {
  const { t } = useI18n();
  const imgRef = useRef<HTMLImageElement | null>(null);
  const dragOriginRef = useRef<{ x: number; y: number; panX: number; panY: number } | null>(null);
  const suppressClickRef = useRef(false);

  const [clickedFrac, setClickedFrac] = useState<{ fx: number; fy: number } | null>(null);
  const [hoverCoords, setHoverCoords] = useState<{ row: number; col: number } | null>(null);
  const [zoom, setZoom] = useState<1 | 2 | 4>(1);
  const [pan, setPan] = useState<{ x: number; y: number }>({ x: 0, y: 0 });
  const [coordJumpText, setCoordJumpText] = useState("");
  const [coordJumpError, setCoordJumpError] = useState<string | null>(null);
  const [internalPinnedPoints, setInternalPinnedPoints] = useState<PinnedPixelSeriesInput[]>([]);
  const pinnedPoints = controlledPinnedPoints ?? internalPinnedPoints;
  const setPinnedPoints = onChangePinnedPoints ?? setInternalPinnedPoints;
  const [hoveredEpochIdx, setHoveredEpochIdx] = useState<number | null>(null);
  const [showDataTable, setShowDataTable] = useState(false);
  const [qgisPending, setQgisPending] = useState(false);
  const [qgisError, setQgisError] = useState<string | null>(null);
  const [qgisResult, setQgisResult] = useState<QgisExportResponse | null>(null);
  const showQgisSpinner = useDelayedFlag(qgisPending, 300, 300);
  const qgisGenRef = useRef(0);
  useEffect(() => {
    qgisGenRef.current += 1;
    setQgisPending(false);
    setQgisError(null);
    setQgisResult(null);
    return () => {
      qgisGenRef.current += 1;
    };
  }, [workspaceDir]);
  const hasOverlay = Boolean(
    overview.map_overlay_png_data_url &&
      parseBoundsLatLonToBbox(overview.map_overlay_bounds_latlon),
  );
  const hasWebGL = useMemo(() => {
    if (typeof document === "undefined") return false;
    try {
      const c = document.createElement("canvas");
      return Boolean(c.getContext("webgl2") || c.getContext("webgl"));
    } catch {
      return false;
    }
  }, []);
  const [velocityViewMode, setVelocityViewMode] = useState<"map" | "static">(() =>
    hasOverlay && hasWebGL ? "map" : "static",
  );
  const prevOverlayReadyRef = useRef(hasOverlay);

  useEffect(() => {
    if (!hasOverlay) {
      setVelocityViewMode("static");
    } else if (hasWebGL && !prevOverlayReadyRef.current) {
      setVelocityViewMode("map");
    }
    prevOverlayReadyRef.current = hasOverlay;
  }, [hasOverlay, hasWebGL, workspaceDir]);

  const nRows = overview.shape?.[0] ?? 0;
  const nCols = overview.shape?.[1] ?? 0;
  const epochCount = overview.dates?.length ?? pixelData?.dates?.length ?? 0;
  const p98Abs = overview.stats?.display_vabs_mm_yr ?? overview.stats?.p98_abs_mm_yr ?? 20;
  const shpDisabled = willShapefileExceedDbfLimit(epochCount);
  const csvDisabled = !pixelData || pixelData.status !== "ok";
  const validPixelCount =
    overview.stats?.full_valid_pixels ??
    correctionsReport?.valid_pixel_count ??
    overview.stats?.valid_sampled_pixels ??
    null;

  // Reset stale overlays/pins whenever workspace changes or derived corrections change
  useEffect(() => {
    setPinnedPoints([]);
    setHoveredEpochIdx(null);
  }, [workspaceDir, correctionsReport?.rms_after_mean_mm, correctionsReport?.troposphere, correctionsReport?.deramp]);

  useEffect(() => {
    setClickedFrac(null);
    setZoom(1);
    setPan({ x: 0, y: 0 });
    setHoverCoords(null);
    setCoordJumpError(null);
  }, [workspaceDir]);

  const seriesGeo = useMemo(() => {
    if (!pixelData || pixelData.status !== "ok" || !pixelData.dates || !pixelData.corrected_mm) {
      return null;
    }
    return buildMintpyTimeSeriesGeometry(
      {
        dates: pixelData.dates,
        raw_mm: pixelData.raw_mm ?? pixelData.corrected_mm,
        corrected_mm: pixelData.corrected_mm,
        fitted_mm: pixelData.fitted_mm ?? pixelData.corrected_mm,
        residual_mm: pixelData.residual_mm,
      },
      520,
      220,
      {
        flaggedDates: weatherReport?.flagged_dates,
        pinnedSeries: pinnedPoints,
      }
    );
  }, [pixelData, weatherReport?.flagged_dates, pinnedPoints]);

  const xLabelIndexSet = useMemo(
    () => new Set(seriesGeo ? selectTimeSeriesXAxisLabelIndexes(seriesGeo.points) : []),
    [seriesGeo],
  );

  const activeCrosshairFrac = useMemo(() => {
    if (pixelData?.status === "ok" && pixelData.row != null && pixelData.col != null && nRows > 0 && nCols > 0) {
      return {
        fx: Math.min(1, Math.max(0, (pixelData.col + 0.5) / nCols)),
        fy: Math.min(1, Math.max(0, (pixelData.row + 0.5) / nRows)),
      };
    }
    return clickedFrac;
  }, [clickedFrac, nCols, nRows, pixelData]);

  const referenceFrac = useMemo(() => {
    if (
      overview.reference_y != null &&
      overview.reference_x != null &&
      nRows > 0 &&
      nCols > 0
    ) {
      return {
        fx: Math.min(1, Math.max(0, (overview.reference_x + 0.5) / nCols)),
        fy: Math.min(1, Math.max(0, (overview.reference_y + 0.5) / nRows)),
      };
    }
    return null;
  }, [nCols, nRows, overview.reference_x, overview.reference_y]);

  const resolveCoordsFromPointer = (clientX: number, clientY: number) => {
    const el = imgRef.current;
    if (!el || nRows <= 0 || nCols <= 0) return null;
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return null;
    const fx = Math.min(1, Math.max(0, (clientX - rect.left) / rect.width));
    const fy = Math.min(1, Math.max(0, (clientY - rect.top) / rect.height));
    const row = Math.min(nRows - 1, Math.max(0, Math.floor(fy * nRows)));
    const col = Math.min(nCols - 1, Math.max(0, Math.floor(fx * nCols)));
    return { fx, fy, row, col };
  };

  const handleImageClick = (e: React.MouseEvent<HTMLImageElement>) => {
    if (suppressClickRef.current) {
      suppressClickRef.current = false;
      return;
    }
    const resolved = resolveCoordsFromPointer(e.clientX, e.clientY);
    if (!resolved) return;
    setClickedFrac({ fx: resolved.fx, fy: resolved.fy });
    setCoordJumpError(null);
    onPickPixel(resolved.row, resolved.col);
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (zoom === 1 || e.button !== 0) return;
    dragOriginRef.current = { x: e.clientX, y: e.clientY, panX: pan.x, panY: pan.y };
    suppressClickRef.current = false;
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const resolved = resolveCoordsFromPointer(e.clientX, e.clientY);
    if (resolved) {
      setHoverCoords({ row: resolved.row, col: resolved.col });
    }
    if (dragOriginRef.current && zoom > 1) {
      const dx = e.clientX - dragOriginRef.current.x;
      const dy = e.clientY - dragOriginRef.current.y;
      if (Math.hypot(dx, dy) > 4) {
        suppressClickRef.current = true;
      }
      setPan({ x: dragOriginRef.current.panX + dx, y: dragOriginRef.current.panY + dy });
    }
  };

  const handlePointerUp = () => {
    dragOriginRef.current = null;
  };

  const handleZoomChange = (nextZoom: 1 | 2 | 4) => {
    setZoom(nextZoom);
    if (nextZoom === 1) {
      setPan({ x: 0, y: 0 });
    }
  };

  const handleCoordJumpSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const cleaned = coordJumpText.trim();
    if (!cleaned) return;
    const parts = cleaned.split(/[,\s/]+/).map((p) => Number.parseFloat(p));
    if (parts.length < 2 || !Number.isFinite(parts[0]) || !Number.isFinite(parts[1])) {
      setCoordJumpError(t("panels.hyp3.inversionCoordJumpInvalid"));
      return;
    }
    const [a, b] = parts;
    const looksLikeLatLon =
      cleaned.includes(".") || (Math.abs(a) <= 90 && Math.abs(b) <= 180 && (a < 0 || b < 0 || a < 100));
    if (looksLikeLatLon && onPickLatLon && Math.abs(a) <= 90 && Math.abs(b) <= 180 && (nRows === 0 || a < 90)) {
      if (a >= 0 && b >= 0 && Number.isInteger(a) && Number.isInteger(b) && a < nRows && b < nCols && !cleaned.includes(".")) {
        setCoordJumpError(null);
        onPickPixel(a, b);
        return;
      }
      setCoordJumpError(null);
      onPickLatLon(a, b);
      return;
    }
    if (a >= 0 && b >= 0 && a < nRows && b < nCols) {
      setCoordJumpError(null);
      onPickPixel(Math.round(a), Math.round(b));
      return;
    }
    if (onPickLatLon && Math.abs(a) <= 90 && Math.abs(b) <= 180) {
      setCoordJumpError(null);
      onPickLatLon(a, b);
      return;
    }
    setCoordJumpError(t("panels.hyp3.inversionCoordJumpInvalid"));
  };

  const activePinId =
    pixelData?.status === "ok" && pixelData.row != null && pixelData.col != null
      ? `${pixelData.row}:${pixelData.col}`
      : null;
  const isAlreadyPinned = Boolean(activePinId && pinnedPoints.some((p) => p.id === activePinId));

  const handlePinCurrentPixel = () => {
    if (
      !pixelData ||
      pixelData.status !== "ok" ||
      pixelData.row == null ||
      pixelData.col == null ||
      !pixelData.dates ||
      !pixelData.corrected_mm
    ) {
      return;
    }
    const pinId = `${pixelData.row}:${pixelData.col}`;
    if (pinnedPoints.some((p) => p.id === pinId)) {
      setPinnedPoints((prev) => prev.filter((p) => p.id !== pinId));
      return;
    }
    if (pinnedPoints.length >= PINNED_SERIES_COLORS.length) {
      emitTopToast({
        tone: "neutral",
        text: t("panels.hyp3.inversionPinLimitNotice"),
      });
      return;
    }
    const usedColors = new Set(pinnedPoints.map((p) => p.color));
    const nextColor =
      PINNED_SERIES_COLORS.find((c) => !usedColors.has(c)) ??
      PINNED_SERIES_COLORS[pinnedPoints.length % PINNED_SERIES_COLORS.length];
    const indexTag = `P${pinnedPoints.length + 1}`;
    setPinnedPoints((prev) => [
      ...prev,
      {
        id: pinId,
        label: `${indexTag} (${pixelData.row}, ${pixelData.col})`,
        color: nextColor,
        row: pixelData.row!,
        col: pixelData.col!,
        lat: pixelData.lat ?? null,
        lon: pixelData.lon ?? null,
        velocityMmYr: pixelData.velocity_mm_yr ?? null,
        velocityStdMmYr: pixelData.velocity_std_mm_yr ?? null,
        temporalCoherence: pixelData.temporal_coherence ?? null,
        demHeightM: pixelData.dem_height_m ?? null,
        dates: pixelData.dates!,
        correctedMm: pixelData.corrected_mm!,
      },
    ]);
  };

  const handleCopyTsv = async () => {
    if (
      !pixelData ||
      pixelData.status !== "ok" ||
      pixelData.row == null ||
      pixelData.col == null ||
      !pixelData.dates ||
      !pixelData.corrected_mm
    ) {
      return;
    }
    const tsv = formatPixelSeriesTsv({
      row: pixelData.row,
      col: pixelData.col,
      lat: pixelData.lat,
      lon: pixelData.lon,
      dates: pixelData.dates,
      rawMm: pixelData.raw_mm ?? pixelData.corrected_mm,
      correctedMm: pixelData.corrected_mm,
      fittedMm: pixelData.fitted_mm ?? pixelData.corrected_mm,
      residualMm: pixelData.residual_mm,
      flaggedDates: weatherReport?.flagged_dates,
    });
    try {
      await navigator.clipboard?.writeText(tsv);
      emitTopToast({ tone: "success", text: t("panels.hyp3.inversionCopySeriesSuccess") });
    } catch {
      // Clipboard blocked in non-secure context
    }
  };

  const handleCopyExportPath = async () => {
    if (!lastExportInfo?.output_path) return;
    try {
      await navigator.clipboard?.writeText(lastExportInfo.output_path);
      emitTopToast({ tone: "success", text: t("panels.hyp3.inversionCopyPathSuccess") });
    } catch {
      // Clipboard blocked in non-secure context
    }
  };

  const activePoint =
    seriesGeo && seriesGeo.points.length > 0
      ? seriesGeo.points[
          hoveredEpochIdx !== null && hoveredEpochIdx < seriesGeo.points.length
            ? hoveredEpochIdx
            : seriesGeo.points.length - 1
        ]
      : null;

  const activeColormap = normalizeVelocityColormap(velocityColormap ?? overview.colormap);
  const activeStretchMode: InsarStretchMode =
    velocityStretchMode ??
    (velocityVabsOverride !== null
      ? "symmetric"
      : overview.stats?.stretch_mode === "asymmetric"
        ? "asymmetric"
        : overview.stats?.stretch_mode === "symmetric"
          ? "symmetric"
          : "auto");
  const activePolarity = getColormapPolarityInfo(activeColormap);
  const exportColormap = normalizeVelocityColormap(
    requestedVelocityColormap ?? activeColormap,
  );
  const exportStretchMode: InsarStretchMode =
    requestedVelocityStretchMode ?? activeStretchMode;
  const exportVabsOverride =
    exportStretchMode === "symmetric"
      ? (requestedVelocityVabsOverride !== undefined
          ? requestedVelocityVabsOverride
          : velocityVabsOverride)
      : null;
  const exportVminOverride =
    exportStretchMode === "asymmetric"
      ? (requestedVelocityVminOverride !== undefined
          ? requestedVelocityVminOverride
          : velocityVminOverride)
      : null;
  const exportVmaxOverride =
    exportStretchMode === "asymmetric"
      ? (requestedVelocityVmaxOverride !== undefined
          ? requestedVelocityVmaxOverride
          : velocityVmaxOverride)
      : null;
  const exportAutoP98 =
    overview.stats?.p98_abs_mm_yr != null &&
    Number.isFinite(overview.stats.p98_abs_mm_yr) &&
    overview.stats.p98_abs_mm_yr > 0
      ? overview.stats.p98_abs_mm_yr
      : p98Abs;
  const qgisLayer = useMemo(() => {
    const base = buildInsarMapOverlayFromResult({
      overview,
      workspaceDir,
      condaEnvPath,
      stackId,
      stackName,
      sourceKind,
      deramp,
      troposphere: troposphereUnknown ? null : troposphere,
      executedTroposphere: troposphereUnknown
        ? null
        : resolveExecutedTroposphere(
            overview.provenance?.troposphere,
            undefined,
            troposphere,
          ),
      topographicResidual,
      deformationTifPath,
      coherenceTifPath,
    });
    if (base) {
      return {
        ...base,
        colormap: exportColormap,
        stretchMode: exportStretchMode,
        p98AbsMmYr: exportStretchMode === "auto" ? exportAutoP98 : base.p98AbsMmYr,
        vabsOverrideMmYr:
          exportStretchMode === "symmetric"
            ? (exportVabsOverride ?? base.vabsOverrideMmYr)
            : null,
        vminMmYr:
          exportStretchMode === "asymmetric" ? exportVminOverride : null,
        vmaxMmYr:
          exportStretchMode === "asymmetric" ? exportVmaxOverride : null,
        deformationTifPath: deformationTifPath ?? base.deformationTifPath,
        coherenceTifPath: coherenceTifPath ?? base.coherenceTifPath,
      };
    }
    if (!workspaceDir?.trim()) return null;
    return {
      id: `insar-vel:${stackId || stackName || "result"}:step05`,
      stackId,
      title: (stackName || "InSAR LOS Velocity").trim(),
      workspaceDir,
      condaEnvPath,
      deformationTifPath,
      coherenceTifPath,
      pngDataUrl: overview.preview_png_data_url || "",
      boundsWgs84: { west: 0, south: 0, east: 1, north: 1 },
      nativeCrsEpsg: overview.crs_epsg ?? null,
      overlayCrs: "native",
      alignmentMode: "native_bounds",
      alignmentError: null,
      visible: true,
      opacity: 0.85,
      unit: overview.unit || "mm/yr",
      colormap: exportColormap,
      minSpatialCoh: velocityMinSpatialCoh,
      vabsOverrideMmYr: exportStretchMode === "symmetric" ? exportVabsOverride : null,
      stretchMode: exportStretchMode,
      vminMmYr: exportStretchMode === "asymmetric" ? exportVminOverride : null,
      vmaxMmYr: exportStretchMode === "asymmetric" ? exportVmaxOverride : null,
      p98AbsMmYr: exportStretchMode === "auto" ? exportAutoP98 : p98Abs,
      minMmYr: overview.stats?.min_mm_yr ?? null,
      maxMmYr: overview.stats?.max_mm_yr ?? null,
      meanMmYr: overview.stats?.mean_mm_yr ?? null,
      validPixelCount: validPixelCount ?? null,
      referenceLat: overview.reference_lat ?? null,
      referenceLon: overview.reference_lon ?? null,
      referenceDate: overview.reference_date ?? null,
      dates: overview.dates ? [...overview.dates] : [],
      provenance: {
        stackName: (stackName || "InSAR LOS Velocity").trim(),
        sourceKind: sourceKind || "hyp3",
        engine: overview.provenance?.engine || "MintPy",
        engineVersion: overview.provenance?.engine_version ?? null,
        gdalVersion: overview.provenance?.gdal_version ?? null,
        algorithm: overview.provenance?.algorithm || "SBAS",
        deramp: overview.provenance?.deramp ?? deramp,
        troposphere: troposphereUnknown
          ? null
          : resolveExecutedTroposphere(
              overview.provenance?.troposphere,
              undefined,
              troposphere,
            ),
        topographicResidual:
          overview.provenance?.topographic_residual ?? String(topographicResidual),
        activeVelocityFile: overview.provenance?.active_velocity_file ?? null,
        timeseriesBaseSha8: overview.provenance?.timeseries_base_sha256
          ? overview.provenance.timeseries_base_sha256.slice(0, 8)
          : null,
        createdAt: new Date().toISOString(),
      },
    };
  }, [
    coherenceTifPath,
    condaEnvPath,
    deformationTifPath,
    deramp,
    exportAutoP98,
    exportColormap,
    exportStretchMode,
    exportVabsOverride,
    exportVmaxOverride,
    exportVminOverride,
    overview,
    p98Abs,
    sourceKind,
    stackId,
    stackName,
    topographicResidual,
    troposphere,
    troposphereUnknown,
    validPixelCount,
    velocityMinSpatialCoh,
    workspaceDir,
  ]);
  const canExportQgis = Boolean(qgisLayer && canExportInsarQgisBundle(qgisLayer));

  const handleExportQgis = async () => {
    if (!qgisLayer || qgisPending || !canExportQgis) return;
    const gen = ++qgisGenRef.current;
    setQgisError(null);
    setQgisPending(true);
    try {
      const res = await exportInsarQgisBundle({
        layer: qgisLayer,
        invoker: qgisInvoker,
        mintpyExporter,
      });
      if (qgisGenRef.current === gen) {
        setQgisResult(res);
      }
    } catch (err) {
      if (qgisGenRef.current === gen) {
        setQgisError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (qgisGenRef.current === gen) {
        setQgisPending(false);
      }
    }
  };

  const handleRevealQgisExport = async (targetPath: string) => {
    try {
      const res = onRevealExportPath
        ? await onRevealExportPath(targetPath)
        : await revealLocalFile(targetPath);
      if (res && typeof res === "object" && "ok" in res && !res.ok) {
        setQgisError(res.error || t("panels.hyp3.mapQgisExportErrorPrefix"));
      }
    } catch (err) {
      setQgisError(err instanceof Error ? err.message : String(err));
    }
  };

  const flaggedSet = new Set(
    (weatherReport?.flagged_dates ?? []).map((d) => d.replace(/[^0-9]/g, "").slice(0, 8))
  );

  return (
    <section
      data-testid="insar-mintpy-result-panel"
      className="rounded-sp-md border border-sp-line bg-sp-surface p-3 space-y-3"
    >
      {topSlot}
      {/* Header Bar with CRS / Grid / Epochs Telemetry */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-sp-line pb-2">
        <div className="flex items-center gap-2 min-w-0">
          <VelocitySeriesIcon className="h-4 w-4 text-sp-text-secondary shrink-0" strokeWidth={1.75} />
          <h3 className="text-[14px] font-bold text-sp-text truncate">
            {t("panels.hyp3.inversionResultTitle")}
          </h3>
        </div>
        <div className="flex flex-wrap items-center gap-2 text-xs text-sp-text-secondary tabular-nums">
          {overview.crs_epsg && (
            <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 font-mono">
              EPSG:{overview.crs_epsg}
            </span>
          )}
          {nRows > 0 && nCols > 0 && (
            <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 font-mono">
              {nCols}×{nRows}
            </span>
          )}
          <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1">
            {t("panels.hyp3.inversionEpochsBadge", { count: String(epochCount) })}
          </span>
          {overview.reference_date && (
            <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1">
              {t("panels.hyp3.inversionReferenceBadge", {
                date: overview.reference_date,
              })}
            </span>
          )}
          {onPushToMap && (
            <button
              type="button"
              data-testid="insar-push-to-map-btn"
              onClick={onPushToMap}
              className="eo-settings-btn-primary h-7 px-3 whitespace-nowrap"
            >
              <MapOverlayPushIcon className="h-3.5 w-3.5" strokeWidth={1.75} />
              <span>{t("panels.hyp3.pushToMapBtn")}</span>
            </button>
          )}
        </div>
      </div>

      <InsarModeQualityCard
        verdict={overview.mode_quality ?? correctionsReport?.mode_quality ?? null}
        onInterpretResults={onInterpretResults}
      />

      {/* Main Split Analytical Surface */}
      <div className={cn("grid grid-cols-1 gap-4", !hideInlinePixelTimeSeries && "xl:grid-cols-[minmax(0,1fr)_minmax(0,1.08fr)]")}>
        {/* Left: Spatial Velocity Field + Zoom/Pan + Coord Jump */}
        <div className="space-y-3 min-w-0">
          <div className="flex flex-wrap items-center justify-between gap-2">
            {/* Zoom Segmented Control + Phase 3 Map/Static Toggle */}
            <div className="flex items-center gap-2">
              {hasOverlay && (
                <div
                  role="tablist"
                  aria-label={t("panels.hyp3.step05ViewMap")}
                  className="eo-segmented-track"
                >
                  <button
                    type="button"
                    role="tab"
                    aria-selected={velocityViewMode === "map"}
                    data-active={velocityViewMode === "map"}
                    data-testid="insar-step05-view-map-btn"
                    onClick={() => setVelocityViewMode("map")}
                    className="eo-segmented-pill whitespace-nowrap"
                  >
                    {t("panels.hyp3.step05ViewMap")}
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={velocityViewMode === "static"}
                    data-active={velocityViewMode === "static"}
                    data-testid="insar-step05-view-static-btn"
                    onClick={() => setVelocityViewMode("static")}
                    className="eo-segmented-pill whitespace-nowrap"
                  >
                    {t("panels.hyp3.step05ViewStatic")}
                  </button>
                </div>
              )}
              {(velocityViewMode === "static" || !hasOverlay) && (
                <div
                  role="tablist"
                  aria-label={t("panels.hyp3.inversionZoomLabel")}
                  className="eo-segmented-track"
                >
                  {([1, 2, 4] as const).map((z) => (
                    <button
                      key={z}
                      type="button"
                      role="tab"
                      aria-selected={zoom === z}
                      data-active={zoom === z}
                      data-testid={`insar-velocity-zoom-${z}x`}
                      onClick={() => handleZoomChange(z)}
                      className="eo-segmented-pill whitespace-nowrap tabular-nums"
                    >
                      {z}×
                    </button>
                  ))}
                </div>
              )}
              {(velocityViewMode === "static" || !hasOverlay) && zoom > 1 && (
                <button
                  type="button"
                  data-testid="insar-velocity-zoom-reset-btn"
                  onClick={() => handleZoomChange(1)}
                  className="eo-settings-btn-secondary px-2"
                  title={t("panels.hyp3.inversionZoomResetBtn")}
                  aria-label={t("panels.hyp3.inversionZoomResetBtn")}
                >
                  <RotateCcw className="h-3.5 w-3.5" strokeWidth={1.75} />
                </button>
              )}
            </div>

            {/* Coordinate Jump Form */}
            <form onSubmit={handleCoordJumpSubmit} className="flex items-center gap-1 min-w-0">
              <input
                type="text"
                data-testid="insar-coord-jump-input"
                value={coordJumpText}
                onChange={(e) => setCoordJumpText(e.target.value)}
                placeholder={t("panels.hyp3.inversionCoordJumpPlaceholder")}
                aria-label={t("panels.hyp3.inversionCoordJumpPlaceholder")}
                className="eo-settings-input h-8 w-52 sm:w-56 px-2.5 font-mono text-[13px] tabular-nums"
              />
              <button
                type="submit"
                data-testid="insar-coord-jump-btn"
                className="eo-settings-btn-secondary px-3"
              >
                {t("panels.hyp3.inversionCoordJumpBtn")}
              </button>
            </form>
          </div>

          {coordJumpError && (
            <div role="alert" className="text-xs text-sp-danger-text">
              {coordJumpError}
            </div>
          )}

          {/* Velocity Viewport Container */}
          {velocityViewMode === "map" && hasOverlay ? (
            <InsarMapPreview
              active={mapActive}
              testId="insar-step05-map-preview"
              className="h-[340px]"
              overlayDataUrl={overview.map_overlay_png_data_url ?? null}
              overlayBoundsLatLon={overview.map_overlay_bounds_latlon ?? null}
              referenceLat={overview.reference_lat ?? null}
              referenceLon={overview.reference_lon ?? null}
              activePixelLat={pixelData?.status === "ok" ? (pixelData.lat ?? null) : null}
              activePixelLon={pixelData?.status === "ok" ? (pixelData.lon ?? null) : null}
              pinnedPoints={pinnedPoints.map((pin) => ({
                id: pin.id,
                label: pin.label,
                color: pin.color,
                lat: pin.lat,
                lon: pin.lon,
              }))}
              transectStart={transectStart}
              transectEnd={transectEnd}
              onClickLatLon={(lat, lon) => {
                if (onPickLatLon) onPickLatLon(lat, lon);
              }}
            />
          ) : (
          <div
            onPointerDown={handlePointerDown}
            onPointerMove={handlePointerMove}
            onPointerUp={handlePointerUp}
            onPointerLeave={() => {
              handlePointerUp();
              setHoverCoords(null);
            }}
            className="relative overflow-hidden rounded-sp-sm border border-sp-line bg-sp-surface"
          >
            <div
              className="relative origin-center transition-transform duration-150 ease-out"
              style={{
                transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
              }}
            >
              {overview.preview_png_data_url ? (
                <img
                  ref={imgRef}
                  src={overview.preview_png_data_url}
                  alt={t("panels.hyp3.inversionResultImageAlt")}
                  data-testid="insar-velocity-preview-img"
                  draggable={false}
                  onClick={handleImageClick}
                  className={cn(
                    "w-full h-auto block select-none",
                    zoom > 1 ? "cursor-grab active:cursor-grabbing" : "cursor-crosshair"
                  )}
                />
              ) : (
                <div className="p-6 text-center text-xs text-sp-text-muted">
                  {overview.preview_png_path || t("panels.hyp3.inversionVelocityPreviewFallback")}
                </div>
              )}

              {/* MintPy Reference Point Star Marker */}
              {referenceFrac && overview.preview_png_data_url && (
                <div
                  data-testid="insar-velocity-ref-marker"
                  title={
                    overview.reference_lat != null && overview.reference_lon != null
                      ? `Ref ★ (${overview.reference_lat.toFixed(4)}, ${overview.reference_lon.toFixed(4)})`
                      : "Ref ★"
                  }
                  style={{
                    left: `${(referenceFrac.fx * 100).toFixed(2)}%`,
                    top: `${(referenceFrac.fy * 100).toFixed(2)}%`,
                  }}
                  className="pointer-events-none absolute -translate-x-1/2 -translate-y-1/2"
                >
                  <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
                    <polygon
                      points="8,1 10.1,5.6 15,6.2 11.4,9.6 12.3,14.5 8,12 3.7,14.5 4.6,9.6 1,6.2 5.9,5.6"
                      fill={MINTPY_PLOT_COLORS.referenceStar}
                      stroke={MINTPY_PLOT_COLORS.referenceStarStroke}
                      strokeWidth="1.2"
                    />
                  </svg>
                </div>
              )}

              {/* Pinned Comparison Pixel Markers */}
              {overview.preview_png_data_url &&
                nRows > 0 &&
                nCols > 0 &&
                pinnedPoints.map((pin) => {
                  const pFx = Math.min(1, Math.max(0, (pin.col + 0.5) / nCols));
                  const pFy = Math.min(1, Math.max(0, (pin.row + 0.5) / nRows));
                  return (
                    <div
                      key={pin.id}
                      aria-hidden="true"
                      style={{
                        left: `${(pFx * 100).toFixed(2)}%`,
                        top: `${(pFy * 100).toFixed(2)}%`,
                        backgroundColor: pin.color,
                      }}
                      className="pointer-events-none absolute -translate-x-1/2 -translate-y-1/2 h-3 w-3 rounded-full border-2 border-sp-surface shadow-card"
                    />
                  );
                })}

              {/* Active Picked Pixel Crosshair */}
              {activeCrosshairFrac && overview.preview_png_data_url && (
                <div
                  aria-hidden="true"
                  style={{
                    left: `${(activeCrosshairFrac.fx * 100).toFixed(2)}%`,
                    top: `${(activeCrosshairFrac.fy * 100).toFixed(2)}%`,
                  }}
                  className="pointer-events-none absolute -translate-x-1/2 -translate-y-1/2 h-3 w-3 rounded-full border-2 border-sp-text bg-sp-surface shadow-card"
                />
              )}
            </div>

            {/* Live Hover Coordinate HUD */}
            {hoverCoords && (
              <div className="pointer-events-none absolute bottom-2 left-2 rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1 font-mono text-xs text-sp-text tabular-nums">
                {t("panels.hyp3.pixelHoverCoords", {
                  row: String(hoverCoords.row),
                  col: String(hoverCoords.col),
                })}
              </div>
            )}
          </div>
          )}

          {/* Synced velocity colorbar + Spatial Stats */}
          <div className="space-y-2">
            <InsarVelocityColorbar
              vabs={p98Abs}
              colormap={activeColormap}
              stretchMode={activeStretchMode}
              vmin={velocityVminOverride ?? overview.stats?.display_vmin_mm_yr}
              vmax={velocityVmaxOverride ?? overview.stats?.display_vmax_mm_yr}
              data-testid="insar-result-panel-colorbar"
            />

            {onChangeVelocityDisplay && (
              <div
                data-testid="insar-result-display-controls"
                className="space-y-1.5 pt-1 text-xs"
              >
                <div className="flex flex-wrap items-center gap-2">
                  <ColormapPickerPopover
                    value={activeColormap}
                    compact={true}
                    testIdPrefix="insar-result-cmap"
                    onChange={(cmap) => onChangeVelocityDisplay({ colormap: cmap })}
                  />
                  <div
                    role="tablist"
                    aria-label={t("panels.insarWorkbench.denoiseFilterLabel")}
                    className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card p-0.5 gap-0.5"
                  >
                    {(
                      [
                        [0.4, "0.4", "panels.insarWorkbench.denoiseStandard"],
                        [0.55, "0.55", "panels.insarWorkbench.denoiseStrict"],
                        [0.0, "0", "panels.insarWorkbench.denoiseRaw"],
                      ] as const
                    ).map(([val, slug, labelKey]) => {
                      const active = Math.abs(velocityMinSpatialCoh - val) < 0.01;
                      return (
                        <button
                          key={slug}
                          type="button"
                          role="tab"
                          data-testid={`insar-result-filter-${slug}`}
                          aria-selected={active}
                          onClick={() => onChangeVelocityDisplay({ minSpatialCoh: val })}
                          className={cn(
                            "h-6 rounded-sp-sm px-2 cursor-pointer whitespace-nowrap transition-colors",
                            active
                              ? "bg-sp-surface font-medium text-sp-text border border-sp-line"
                              : "text-sp-text-muted hover:text-sp-text",
                          )}
                        >
                          {t(labelKey)}
                        </button>
                      );
                    })}
                  </div>
                </div>
                <StretchRangeControl
                  value={{
                    mode: activeStretchMode,
                    vabs: velocityVabsOverride ?? p98Abs,
                    vmin:
                      velocityVminOverride ??
                      overview.stats?.display_vmin_mm_yr ??
                      -p98Abs,
                    vmax:
                      velocityVmaxOverride ??
                      overview.stats?.display_vmax_mm_yr ??
                      p98Abs,
                  }}
                  autoVabs={p98Abs}
                  unit={overview.unit || "mm/yr"}
                  zeroAnchored={activePolarity.zeroAnchored}
                  testIdPrefix="insar-result-stretch"
                  onChange={(next) => {
                    if (next.mode === "auto") {
                      onChangeVelocityDisplay({
                        stretchMode: "auto",
                        vabsOverrideMmYr: null,
                        vminOverrideMmYr: null,
                        vmaxOverrideMmYr: null,
                      });
                    } else if (next.mode === "symmetric") {
                      onChangeVelocityDisplay({
                        stretchMode: "symmetric",
                        vabsOverrideMmYr: next.vabs ?? null,
                        vminOverrideMmYr: null,
                        vmaxOverrideMmYr: null,
                      });
                    } else {
                      onChangeVelocityDisplay({
                        stretchMode: "asymmetric",
                        vabsOverrideMmYr: null,
                        vminOverrideMmYr: next.vmin ?? null,
                        vmaxOverrideMmYr: next.vmax ?? null,
                      });
                    }
                  }}
                />
              </div>
            )}

            {overview.stats && (
              <div className="grid grid-cols-2 gap-2 text-xs tabular-nums">
                <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.kpiMinLos")}</div>
                  <div className="font-mono font-semibold text-sp-text">
                    {overview.stats.min_mm_yr != null
                      ? `${overview.stats.min_mm_yr.toFixed(2)}`
                      : "--"}
                  </div>
                </div>
                <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.kpiMeanLos")}</div>
                  <div className="font-mono font-semibold text-sp-text">
                    {overview.stats.mean_mm_yr != null
                      ? `${overview.stats.mean_mm_yr.toFixed(2)}`
                      : "--"}
                  </div>
                </div>
                <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.kpiMaxLos")}</div>
                  <div className="font-mono font-semibold text-sp-text">
                    {overview.stats.max_mm_yr != null
                      ? `${overview.stats.max_mm_yr.toFixed(2)}`
                      : "--"}
                  </div>
                </div>
                <div className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.inversionValidPixelsLabel")}</div>
                  <div className="font-mono font-semibold text-sp-text">
                    {validPixelCount != null ? validPixelCount.toLocaleString() : "--"}
                  </div>
                </div>
              </div>
            )}
          </div>
        </div>

        {/* Right: Single-Pixel & Multi-Point Time-Series Inspector */}
        {!hideInlinePixelTimeSeries && (
        <div
          data-testid="insar-pixel-timeseries-card"
          className="rounded-sp-sm border border-sp-line bg-sp-surface p-3 space-y-3 min-w-0"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-[13px] font-bold text-sp-text">
              {t("panels.hyp3.inversionPixelTitle")}
            </span>
            <div className="flex flex-wrap items-center gap-2">
              <div
                role="tablist"
                aria-label={t("panels.hyp3.inversionPixelTitle")}
                className="eo-segmented-track"
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={fitModel === "linear"}
                  data-active={fitModel === "linear"}
                  data-testid="insar-fit-linear-btn"
                  onClick={() => onChangeFitModel("linear")}
                  className="eo-segmented-pill whitespace-nowrap"
                >
                  {t("panels.hyp3.inversionFitLinear")}
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={fitModel === "linear_seasonal"}
                  data-active={fitModel === "linear_seasonal"}
                  data-testid="insar-fit-seasonal-btn"
                  onClick={() => onChangeFitModel("linear_seasonal")}
                  className="eo-segmented-pill whitespace-nowrap"
                >
                  {t("panels.hyp3.inversionFitSeasonal")}
                </button>
              </div>

              <button
                type="button"
                data-testid="insar-pin-pixel-btn"
                disabled={csvDisabled}
                onClick={handlePinCurrentPixel}
                title={t("panels.hyp3.inversionPinPixelBtn")}
                className={cn(
                  "eo-settings-btn-secondary px-2 disabled:opacity-45",
                  isAlreadyPinned && "border-sp-accent text-sp-accent"
                )}
              >
                <Pin className="h-3.5 w-3.5" strokeWidth={1.75} />
                <span>
                  {isAlreadyPinned
                    ? t("panels.hyp3.inversionUnpinPixelBtn")
                    : t("panels.hyp3.inversionPinPixelBtn")}
                </span>
              </button>

              <button
                type="button"
                data-testid="insar-copy-ts-btn"
                disabled={csvDisabled}
                onClick={() => void handleCopyTsv()}
                title={t("panels.hyp3.inversionCopySeriesBtn")}
                aria-label={t("panels.hyp3.inversionCopySeriesBtn")}
                className="eo-settings-btn-secondary px-2 disabled:opacity-45"
              >
                <Copy className="h-3.5 w-3.5" strokeWidth={1.75} />
              </button>

              <button
                type="button"
                data-testid="insar-toggle-ts-table-btn"
                disabled={csvDisabled}
                aria-expanded={showDataTable}
                onClick={() => setShowDataTable((prev) => !prev)}
                title={t("panels.hyp3.inversionToggleDataTableBtn")}
                aria-label={t("panels.hyp3.inversionToggleDataTableBtn")}
                className={cn(
                  "eo-settings-btn-secondary px-2 disabled:opacity-45",
                  showDataTable && "bg-sp-selected"
                )}
              >
                <Table2 className="h-3.5 w-3.5" strokeWidth={1.75} />
              </button>
            </div>
          </div>

          {queryingPixel && (
            <div className="flex items-center gap-2 text-xs text-sp-text-secondary">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              <span>{t("panels.hyp3.inversionQueryingPixel")}</span>
            </div>
          )}

          {!pixelData && !queryingPixel && (
            <div className="py-10 text-center text-xs text-sp-text-muted">
              {t("panels.hyp3.inversionPixelSelectPrompt")}
            </div>
          )}

          {pixelData && pixelData.status === "out_of_bounds" && (
            <div
              data-testid="insar-pixel-oob-alert"
              className="rounded-sp-sm border border-sp-line bg-sp-warning-bg px-3 py-2 text-xs text-sp-warning-text"
            >
              {t("panels.hyp3.inversionPixelOobNotice")}
            </div>
          )}

          {pixelData && pixelData.status === "masked_nodata" && (
            <div
              data-testid="insar-pixel-masked-alert"
              className="rounded-sp-sm border border-sp-line bg-sp-warning-bg px-3 py-2 text-xs text-sp-warning-text"
            >
              {t("panels.hyp3.inversionPixelMaskedNotice")}
            </div>
          )}

          {pixelData && pixelData.status === "ok" && seriesGeo && (
            <div className="space-y-3">
              {/* 4-Metric KPI Strip */}
              <div className="grid grid-cols-2 gap-2 text-xs tabular-nums">
                <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.kpiPixelIndex")}</div>
                  <div className="font-mono font-semibold text-sp-text">
                    {pixelData.row}, {pixelData.col}
                  </div>
                </div>
                <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.kpiLosVelocity")}</div>
                  <div className="font-mono font-semibold text-sp-text">
                    {pixelData.velocity_mm_yr != null
                      ? `${pixelData.velocity_mm_yr.toFixed(2)}${
                          pixelData.velocity_std_mm_yr != null
                            ? ` ± ${pixelData.velocity_std_mm_yr.toFixed(1)}`
                            : ""
                        } mm/yr`
                      : "--"}
                  </div>
                </div>
                <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.kpiTemporalCoherence")}</div>
                  <div
                    className={cn(
                      "font-mono font-semibold",
                      (pixelData.temporal_coherence ?? 0) >= 0.7
                        ? "text-sp-success-text"
                        : "text-sp-warning-text"
                    )}
                  >
                    {pixelData.temporal_coherence != null
                      ? pixelData.temporal_coherence.toFixed(3)
                      : "--"}
                  </div>
                </div>
                <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-2">
                  <div className="text-sp-text-muted">{t("panels.hyp3.kpiFitRms")}</div>
                  <div className="font-mono font-semibold text-sp-text">
                    {pixelData.fit_rms_mm != null
                      ? `${pixelData.fit_rms_mm.toFixed(2)} mm`
                      : "--"}
                  </div>
                </div>
              </div>

              {/* Inline Legend + Pinned Comparison Chips */}
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-sp-text-secondary">
                <div className="flex flex-wrap items-center gap-3">
                  <span className="inline-flex items-center gap-1">
                    <span
                      className="inline-block h-1 w-3 rounded-full"
                      style={{ backgroundColor: MINTPY_PLOT_COLORS.correctedStroke }}
                    />
                    <span>{t("panels.hyp3.inversionLegendCorrected")}</span>
                  </span>
                  <span className="inline-flex items-center gap-1">
                    <span
                      className="inline-block h-1 w-3 rounded-full"
                      style={{ backgroundColor: MINTPY_PLOT_COLORS.rawStroke }}
                    />
                    <span>{t("panels.hyp3.inversionLegendRaw")}</span>
                  </span>
                  <span className="inline-flex items-center gap-1">
                    <span
                      className="inline-block h-1 w-3 rounded-full"
                      style={{ backgroundColor: MINTPY_PLOT_COLORS.fittedStroke }}
                    />
                    <span>{t("panels.hyp3.inversionLegendFitted")}</span>
                  </span>
                </div>

                {pinnedPoints.length > 0 && (
                  <div className="flex flex-wrap items-center gap-1">
                    {pinnedPoints.map((pin, idx) => (
                      <span
                        key={pin.id}
                        data-testid={`insar-pinned-chip-${idx + 1}`}
                        className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1 font-mono text-xs text-sp-text"
                      >
                        <span
                          className="inline-block h-2 w-2 rounded-full"
                          style={{ backgroundColor: pin.color }}
                        />
                        <span>{pin.label}</span>
                        <button
                          type="button"
                          onClick={() =>
                            setPinnedPoints((prev) => prev.filter((p) => p.id !== pin.id))
                          }
                          aria-label={pin.label}
                          className="text-sp-text-muted hover:text-sp-danger-text cursor-pointer"
                        >
                          <X className="h-3 w-3" />
                        </button>
                      </span>
                    ))}
                  </div>
                )}
              </div>

              {/* Time-Series SVG Chart with Hover Crosshair & Weather Risk Highlight */}
              <svg
                data-testid="insar-pixel-timeseries-svg"
                viewBox={`0 0 ${seriesGeo.width} ${seriesGeo.height}`}
                onMouseLeave={() => setHoveredEpochIdx(null)}
                className="w-full h-auto rounded-sp-sm border border-sp-line bg-sp-card"
              >
                <text
                  x={seriesGeo.plotBox.x0 - 6}
                  y={12}
                  textAnchor="end"
                  fontSize={10}
                  fill={MINTPY_PLOT_COLORS.axis}
                >
                  mm
                </text>

                {/* Weather Risk Epoch Bands */}
                {seriesGeo.points.map((pt) =>
                  pt.weatherRisk ? (
                    <rect
                      key={`risk-${pt.date}`}
                      x={pt.x - 10}
                      y={seriesGeo.plotBox.y0}
                      width={20}
                      height={seriesGeo.plotBox.y1 - seriesGeo.plotBox.y0}
                      fill={MINTPY_PLOT_COLORS.weatherRiskBand}
                    />
                  ) : null
                )}

                {seriesGeo.yTicks.map((tick, idx) => (
                  <g key={idx}>
                    <line
                      x1={seriesGeo.plotBox.x0}
                      y1={tick.y}
                      x2={seriesGeo.plotBox.x1}
                      y2={tick.y}
                      stroke={MINTPY_PLOT_COLORS.grid}
                      strokeWidth={1}
                    />
                    <text
                      x={seriesGeo.plotBox.x0 - 8}
                      y={tick.y + 3}
                      textAnchor="end"
                      fontSize={10}
                      fill={MINTPY_PLOT_COLORS.axis}
                    >
                      {tick.label}
                    </text>
                  </g>
                ))}

                {seriesGeo.yZeroY !== null && (
                  <line
                    x1={seriesGeo.plotBox.x0}
                    y1={seriesGeo.yZeroY}
                    x2={seriesGeo.plotBox.x1}
                    y2={seriesGeo.yZeroY}
                    stroke={MINTPY_PLOT_COLORS.zeroLine}
                    strokeDasharray="3 3"
                    strokeWidth={1}
                  />
                )}

                {/* Hover Vertical Crosshair Line */}
                {hoveredEpochIdx !== null && seriesGeo.points[hoveredEpochIdx] && (
                  <line
                    x1={seriesGeo.points[hoveredEpochIdx].x}
                    y1={seriesGeo.plotBox.y0}
                    x2={seriesGeo.points[hoveredEpochIdx].x}
                    y2={seriesGeo.plotBox.y1}
                    stroke={MINTPY_PLOT_COLORS.hoverLine}
                    strokeDasharray="2 2"
                    strokeWidth={1}
                  />
                )}

                {/* Pinned Comparison Polylines */}
                {seriesGeo.pinnedPolylines.map((pin) => (
                  <g key={pin.id}>
                    <polyline
                      fill="none"
                      stroke={pin.color}
                      strokeWidth={1.6}
                      points={pin.polyline}
                    />
                    {pin.points.map((pt) => (
                      <circle
                        key={`${pin.id}-${pt.date}`}
                        cx={pt.x}
                        cy={pt.y}
                        r={2.5}
                        fill={pin.color}
                        stroke={MINTPY_PLOT_COLORS.crosshairRing}
                        strokeWidth={0.8}
                      />
                    ))}
                  </g>
                ))}

                <polyline
                  fill="none"
                  stroke={MINTPY_PLOT_COLORS.rawStroke}
                  strokeWidth={1.2}
                  strokeDasharray="4 3"
                  points={seriesGeo.rawPolyline}
                />
                <polyline
                  fill="none"
                  stroke={MINTPY_PLOT_COLORS.fittedStroke}
                  strokeWidth={1.5}
                  points={seriesGeo.fittedPolyline}
                />
                <polyline
                  fill="none"
                  stroke={MINTPY_PLOT_COLORS.correctedStroke}
                  strokeWidth={2}
                  points={seriesGeo.correctedPolyline}
                />

                {seriesGeo.points.map((pt, idx) => {
                  const isHovered = hoveredEpochIdx === idx;
                  const sliceWidth =
                    seriesGeo.points.length <= 1
                      ? seriesGeo.plotBox.x1 - seriesGeo.plotBox.x0
                      : (seriesGeo.plotBox.x1 - seriesGeo.plotBox.x0) /
                        Math.max(1, seriesGeo.points.length - 1);
                  return (
                    <g key={pt.date}>
                      <circle
                        cx={pt.x}
                        cy={pt.yCorrected}
                        r={isHovered ? 5 : 3.5}
                        fill={
                          pt.weatherRisk
                            ? MINTPY_PLOT_COLORS.weatherRiskStroke
                            : MINTPY_PLOT_COLORS.correctedFill
                        }
                        stroke={MINTPY_PLOT_COLORS.crosshairRing}
                        strokeWidth={isHovered ? 1.5 : 1}
                      />
                      {xLabelIndexSet.has(idx) && (
                        <text
                          x={pt.x}
                          y={seriesGeo.height - 10}
                          textAnchor="middle"
                          fontSize={10}
                          fill={MINTPY_PLOT_COLORS.axis}
                        >
                          {pt.label}
                        </text>
                      )}
                      <rect
                        x={Math.max(seriesGeo.plotBox.x0, pt.x - sliceWidth * 0.5)}
                        y={seriesGeo.plotBox.y0}
                        width={sliceWidth}
                        height={seriesGeo.plotBox.y1 - seriesGeo.plotBox.y0}
                        fill="transparent"
                        className="cursor-crosshair"
                        onMouseEnter={() => setHoveredEpochIdx(idx)}
                      />
                    </g>
                  );
                })}
              </svg>

              {/* Live Epoch Readout Strip */}
              {activePoint && (
                <div
                  data-testid="insar-epoch-readout-bar"
                  className="flex flex-wrap items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-card px-3 py-2 text-xs tabular-nums"
                >
                  <div className="flex flex-wrap items-center gap-2 font-mono">
                    <span className="font-bold text-sp-text">{activePoint.date}</span>
                    <span className="text-sp-text-secondary">
                      {t("panels.hyp3.inversionLegendCorrected")}: {activePoint.correctedMm.toFixed(2)} mm
                    </span>
                    <span className="text-sp-text-muted">
                      {t("panels.hyp3.inversionLegendRaw")}: {activePoint.rawMm.toFixed(2)} mm
                    </span>
                    <span className="text-sp-text-muted">
                      {t("panels.hyp3.inversionEpochReadoutResidual", {
                        value: activePoint.residualMm.toFixed(2),
                      })}
                    </span>
                  </div>
                  {activePoint.weatherRisk && (
                    <span className="rounded-sp-sm bg-sp-warning-bg px-2 py-1 font-semibold text-sp-warning-text">
                      {t("panels.hyp3.inversionWeatherRiskTag")}
                    </span>
                  )}
                </div>
              )}

              {/* Coordinates & DEM Footer */}
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-sp-text-muted tabular-nums">
                <span>
                  Lat {pixelData.lat?.toFixed(5)} · Lon {pixelData.lon?.toFixed(5)}
                  {pixelData.dem_height_m != null ? ` · DEM ${pixelData.dem_height_m} m` : ""}
                </span>
                <span>
                  Ref Date: {pixelData.reference_date || "--"} · mm
                </span>
              </div>

              {/* Collapsible Epoch Data Table */}
              {showDataTable && (
                <div
                  data-testid="insar-pixel-data-table"
                  className="max-h-40 overflow-y-auto rounded-sp-sm border border-sp-line bg-sp-card"
                >
                  <table className="w-full text-left font-mono text-xs tabular-nums">
                    <thead className="border-b border-sp-line bg-sp-surface text-sp-text-secondary">
                      <tr>
                        <th className="px-3 py-2">{t("panels.hyp3.tableColDate")}</th>
                        <th className="px-3 py-2 text-right">{t("panels.hyp3.tableColRaw")}</th>
                        <th className="px-3 py-2 text-right">{t("panels.hyp3.tableColCorr")}</th>
                        <th className="px-3 py-2 text-right">{t("panels.hyp3.tableColFit")}</th>
                        <th className="px-3 py-2 text-right">{t("panels.hyp3.tableColRes")}</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-sp-line">
                      {seriesGeo.points.map((pt) => (
                        <tr key={pt.date} className="hover:bg-sp-hover">
                          <td className="px-3 py-1 text-sp-text">{pt.date}</td>
                          <td className="px-3 py-1 text-right text-sp-text-muted">
                            {pt.rawMm.toFixed(2)}
                          </td>
                          <td className="px-3 py-1 text-right font-semibold text-sp-text">
                            {pt.correctedMm.toFixed(2)}
                          </td>
                          <td className="px-3 py-1 text-right text-sp-text-muted">
                            {pt.fittedMm.toFixed(2)}
                          </td>
                          <td className="px-3 py-1 text-right text-sp-text-secondary">
                            {pt.residualMm.toFixed(2)}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          )}
        </div>
        )}
      </div>

      {bottomSlot}

      {/* Reversible Post-Processing Bar + Transit Weather */}
      <div className="rounded-sp-sm border border-sp-line bg-sp-surface p-3 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <SlidersHorizontal className="h-4 w-4 text-sp-text-secondary" strokeWidth={1.75} />
            <span className="text-[13px] font-bold text-sp-text">
              {t("panels.hyp3.inversionCorrectionsTitle")}
            </span>
          </div>
          {correctionsReport && (
            <span
              data-testid="insar-rms-summary-badge"
              className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1 text-xs font-mono font-semibold tabular-nums text-sp-text-secondary"
            >
              RMS: {(correctionsReport.rms_before_mean_mm ?? 0).toFixed(2)} →{" "}
              {(correctionsReport.rms_after_mean_mm ?? 0).toFixed(2)} mm
            </span>
          )}
        </div>

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-5">
          <div className="space-y-1">
            <label className="block text-[13px] text-sp-text-secondary">
              {t("panels.hyp3.inversionDerampLabel")}
            </label>
            <SpSelect
              data-testid="insar-deramp-select"
              value={deramp}
              onChange={(v) => onChangeDeramp(v as "no" | "linear" | "quadratic")}
              options={[
                { value: "linear", label: t("panels.hyp3.inversionDerampLinear") },
                { value: "no", label: t("panels.hyp3.inversionDerampNo") },
                { value: "quadratic", label: t("panels.hyp3.inversionDerampQuadratic") },
              ]}
            />
          </div>

          <div className="space-y-1">
            <label className="block text-[13px] text-sp-text-secondary">
              {t("panels.hyp3.inversionTropoLabel")}
            </label>
            <SpSelect
              data-testid="insar-tropo-select"
              value={troposphereUnknown ? "__unknown__" : troposphere}
              onChange={(v) => {
                if (v !== "__unknown__") {
                  onChangeTroposphere(v as Hyp3MintpyTropoMethod);
                }
              }}
              disabled={troposphereLocked}
              options={[
                ...(troposphereUnknown
                  ? [
                      {
                        value: "__unknown__",
                        label: t("panels.hyp3.inversionTropoUnknownNotRecorded"),
                      },
                    ]
                  : []),
                { value: "pyaps", label: t("panels.hyp3.inversionTropoPyaps") },
                { value: "opera", label: t("panels.hyp3.inversionTropoOpera") },
                { value: "gacos", label: t("panels.hyp3.inversionTropoGacos") },
                { value: "height_correlation", label: t("panels.hyp3.inversionTropoHeightCorrelation") },
                { value: "no", label: t("panels.hyp3.inversionTropoNo") },
              ]}
            />
            {troposphereLocked && (
              <div className="space-y-1">
                <p data-testid="insar-tropo-locked-hint" className="text-xs text-sp-text-muted leading-snug">
                  {troposphereUnknown
                    ? t("panels.hyp3.inversionTropoUnknownReapplyBlocked")
                    : t("panels.hyp3.inversionTropoLockedHint")}
                </p>
                {onReturnToStep04 && (
                  <button
                    type="button"
                    data-testid="insar-tropo-jump-step04-btn"
                    onClick={onReturnToStep04}
                    className="inline-flex items-center gap-1 text-xs font-medium text-sp-accent hover:underline cursor-pointer"
                  >
                    <span>{t("panels.hyp3.inversionBackToStep04Btn")}</span>
                    <ArrowRight className="h-3 w-3" strokeWidth={1.75} />
                  </button>
                )}
              </div>
            )}
          </div>

          <div className="space-y-1">
            <label
              htmlFor="insar-temp-coh-input"
              className="block text-[13px] text-sp-text-secondary"
            >
              {t("panels.hyp3.inversionTempCohLabel")}
            </label>
            <input
              id="insar-temp-coh-input"
              data-testid="insar-temp-coh-input"
              type="text"
              value={tempCohThreshold}
              onChange={(e) => onChangeTempCohThreshold(e.target.value)}
              className="eo-settings-input h-8 w-full px-3 text-[13px] tabular-nums"
            />
          </div>

          <div className="space-y-1">
            <label
              htmlFor="insar-corr-ref-lalo-input"
              className="block text-[13px] text-sp-text-secondary"
            >
              {t("panels.hyp3.inversionRefLaloLabel")}
            </label>
            <input
              id="insar-corr-ref-lalo-input"
              type="text"
              value={referenceLalo}
              onChange={(e) => onChangeReferenceLalo(e.target.value)}
              placeholder="auto"
              className="eo-settings-input h-8 w-full px-3 text-[13px] tabular-nums"
            />
          </div>

          <div className="space-y-1">
            <label
              htmlFor="insar-corr-ref-date-input"
              className="block text-[13px] text-sp-text-secondary whitespace-nowrap truncate"
            >
              {t("panels.hyp3.inversionRefDateLabel")}
            </label>
            <input
              id="insar-corr-ref-date-input"
              type="text"
              value={referenceDate}
              onChange={(e) => onChangeReferenceDate(e.target.value)}
              placeholder="YYYYMMDD / auto"
              className="eo-settings-input h-8 w-full px-3 text-[13px] tabular-nums"
            />
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3">
          <label className="inline-flex items-center gap-2 text-[13px] text-sp-text-secondary cursor-pointer">
            <input
              type="checkbox"
              checked={topographicResidual}
              onChange={(e) => onChangeTopographicResidual(e.target.checked)}
            />
            <span>{t("panels.hyp3.inversionTopoResidualLabel")}</span>
          </label>

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              data-testid="insar-check-weather-btn"
              disabled={checkingWeather || epochCount === 0}
              onClick={onCheckWeather}
              className="eo-settings-btn-secondary text-[13px] disabled:opacity-45"
            >
              <CloudRain className="h-4 w-4" strokeWidth={1.75} />
              <span>
                {checkingWeather
                  ? t("panels.hyp3.inversionCheckingWeatherBtn")
                  : t("panels.hyp3.inversionCheckWeatherBtn")}
              </span>
            </button>

            {onLoadStagedEra5Files && (
              <button
                type="button"
                data-testid="insar-load-staged-era5-btn"
                disabled={loadingStagedEra5}
                onClick={onLoadStagedEra5Files}
                className="eo-settings-btn-secondary text-[13px] disabled:opacity-45"
              >
                {loadingStagedEra5 ? (
                  <Loader2 className="h-4 w-4 animate-spin" strokeWidth={1.75} />
                ) : (
                  <FolderOpen className="h-4 w-4" strokeWidth={1.75} />
                )}
                <span>
                  {stagedEra5Count > 0
                    ? t("panels.hyp3.weatherLoadStagedEra5BtnCount", { count: stagedEra5Count })
                    : t("panels.hyp3.weatherLoadStagedEra5Btn")}
                </span>
              </button>
            )}

            {troposphere === "gacos" && onCrosscheckGacosEra5 && (
              <div className="inline-flex flex-col items-start gap-1">
                <button
                  type="button"
                  data-testid="insar-gacos-crosscheck-btn"
                  disabled={crosscheckingGacos || epochCount === 0 || gacosCrosscheckDisabled}
                  title={gacosCrosscheckDisabled && gacosCrosscheckDisabledHint ? gacosCrosscheckDisabledHint : undefined}
                  onClick={onCrosscheckGacosEra5}
                  className="eo-settings-btn-secondary text-[13px] disabled:opacity-45"
                >
                  {crosscheckingGacos ? (
                    <Loader2 className="h-4 w-4 animate-spin" strokeWidth={1.75} />
                  ) : (
                    <Scale className="h-4 w-4" strokeWidth={1.75} />
                  )}
                  <span>
                    {crosscheckingGacos
                      ? t("panels.hyp3.weatherGacosCrosscheckingBtn")
                      : t("panels.hyp3.weatherGacosCrosscheckBtn")}
                  </span>
                </button>
                {gacosCrosscheckDisabled && gacosCrosscheckDisabledHint && (
                  <span
                    data-testid="insar-gacos-crosscheck-hint"
                    className="text-xs text-sp-text-muted"
                  >
                    {gacosCrosscheckDisabledHint}
                  </span>
                )}
              </div>
            )}

            <button
              type="button"
              data-testid="insar-apply-corrections-btn"
              disabled={applyingCorrections || applyCorrectionsDisabled}
              onClick={onApplyCorrections}
              className="eo-settings-btn-primary text-[13px] disabled:opacity-45"
            >
              {applyingCorrections ? (
                <Loader2 className="h-4 w-4 animate-spin" strokeWidth={1.75} />
              ) : (
                <PhaseCorrectIcon className="h-4 w-4" strokeWidth={1.75} />
              )}
              <span>
                {applyingCorrections
                  ? t("panels.hyp3.inversionApplyingCorrectionsBtn")
                  : t("panels.hyp3.inversionApplyCorrectionsBtn")}
              </span>
            </button>
          </div>
        </div>

        {correctionsReport?.warnings && correctionsReport.warnings.length > 0 && (
          <div
            data-testid="insar-corrections-warning-banner"
            className="flex items-start gap-2 rounded-sp-sm border border-sp-line bg-sp-warning-bg px-3 py-2 text-xs text-sp-warning-text"
          >
            <AlertTriangle className="h-4 w-4 shrink-0" />
            <div className="space-y-1">
              {correctionsReport.warnings.map((w, idx) => (
                <div key={idx}>{w}</div>
              ))}
            </div>
          </div>
        )}

        {weatherReport && (() => {
          const providerRaw = (weatherReport.provider ?? "").trim();
          const providerLabel =
            providerRaw === "arco_era5"
              ? "ARCO-ERA5"
              : providerRaw === "ecmwf_open_data"
                ? "ECMWF Open Data"
                : providerRaw === "cds_api_v2"
                  ? "CDS API v2"
                  : providerRaw === "open_meteo_fallback"
                    ? "Open-Meteo"
                    : providerRaw
                      ? providerRaw
                      : t("panels.hyp3.weatherUnknownProvider");
          const isNativeProvider =
            providerRaw === "arco_era5" || providerRaw === "ecmwf_open_data";
          const fmtNum = (val: number | null | undefined, digits: number) =>
            typeof val === "number" && Number.isFinite(val) ? val.toFixed(digits) : "--";
          const gradVal = weatherReport.stratified_gradient_mm_km;
          // Dimensionally valid check per tropo_physics.rs: |dZTD/dz| * relief_km > 15 mm
          // OR explicit backend risk flag. Never compare raw mm/km directly to 15 mm.
          const isStratifiedHigh =
            stratifiedRiskFlag === STRATIFIED_TROPO_HIGH_FLAG ||
            (typeof gradVal === "number" &&
              Number.isFinite(gradVal) &&
              typeof aoiReliefM === "number" &&
              Number.isFinite(aoiReliefM) &&
              aoiReliefM >= 0 &&
              Math.abs(gradVal) * (aoiReliefM / 1000) > STRATIFIED_TROPO_HIGH_THRESHOLD_MM);
          const hasTropoMetrics =
            (typeof weatherReport.tcwv_kg_m2 === "number" && Number.isFinite(weatherReport.tcwv_kg_m2)) ||
            (typeof weatherReport.zhd_mm === "number" && Number.isFinite(weatherReport.zhd_mm)) ||
            (typeof weatherReport.zwd_mm === "number" && Number.isFinite(weatherReport.zwd_mm)) ||
            (typeof weatherReport.los_delay_est_mm === "number" && Number.isFinite(weatherReport.los_delay_est_mm)) ||
            (typeof gradVal === "number" && Number.isFinite(gradVal));

          return (
            <div
              data-testid="insar-weather-report-card"
              className="rounded-sp-sm border border-sp-line bg-sp-card px-3 py-2 text-xs space-y-2"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="font-semibold text-sp-text">{weatherReport.summary_note}</div>
                <div className="flex flex-wrap items-center gap-1.5">
                  <span
                    data-testid="insar-weather-provider-badge"
                    className={cn(
                      "rounded-sp-sm border px-2 py-0.5 font-mono text-xs font-medium",
                      isNativeProvider
                        ? "border-transparent bg-sp-success-bg text-sp-success-text"
                        : "border-sp-line bg-sp-surface text-sp-text-secondary",
                    )}
                  >
                    {providerLabel}
                  </span>
                  {weatherReport.native_catalog_tier_available && (
                    <span
                      data-testid="insar-weather-native-tier"
                      className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 font-mono text-xs text-sp-text-muted"
                    >
                      {t("panels.hyp3.weatherNativeTierAvailable", {
                        tier: weatherReport.native_catalog_tier_available,
                      })}
                    </span>
                  )}
                  {isStratifiedHigh && (
                    <span
                      data-testid="insar-weather-stratified-badge"
                      className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-warning-bg px-2 py-0.5 font-mono text-xs font-semibold text-sp-warning-text"
                    >
                      <AlertTriangle className="h-3 w-3 shrink-0" aria-hidden="true" />
                      <span>{STRATIFIED_TROPO_HIGH_FLAG}</span>
                    </span>
                  )}
                </div>
              </div>

              {hasTropoMetrics && (
                <div
                  data-testid="insar-weather-tropo-metrics"
                  className="flex flex-wrap items-center gap-2 font-mono text-xs tabular-nums text-sp-text-secondary"
                >
                  <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5">
                    TCWV: {fmtNum(weatherReport.tcwv_kg_m2, 1)} kg/m²
                  </span>
                  <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5">
                    ZHD: {fmtNum(weatherReport.zhd_mm, 1)} mm
                  </span>
                  <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5">
                    ZWD: {fmtNum(weatherReport.zwd_mm, 1)} mm
                  </span>
                  <span
                    data-testid="insar-weather-los-delay"
                    className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5"
                  >
                    {t("panels.hyp3.weatherLosDelayLabel")}: {fmtNum(weatherReport.los_delay_est_mm, 1)} mm
                  </span>
                  {typeof gradVal === "number" && Number.isFinite(gradVal) && (
                    <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5">
                      {t("panels.hyp3.weatherStratifiedGradientLabel")}: {gradVal.toFixed(1)} mm/km
                    </span>
                  )}
                </div>
              )}

              <div className="flex flex-wrap gap-2 text-sp-text-secondary tabular-nums">
                {weatherReport.samples.slice(0, 12).map((s) => {
                  const dateDigits = s.date.replace(/[^0-9]/g, "").slice(0, 8);
                  const isUnknown =
                    s.atmospheric_risk === "unknown" ||
                    (s.precipitation_mm == null &&
                      s.temperature_mean_c == null &&
                      s.wind_speed_max_kmh == null);
                  const isRisk =
                    !isUnknown &&
                    (flaggedSet.has(dateDigits) ||
                      (s.atmospheric_risk && s.atmospheric_risk !== "clear_or_low_risk"));
                  const precipText =
                    typeof s.precipitation_mm === "number" && Number.isFinite(s.precipitation_mm)
                      ? `${s.precipitation_mm} mm`
                      : "--";
                  const windText =
                    typeof s.wind_speed_max_kmh === "number" && Number.isFinite(s.wind_speed_max_kmh)
                      ? `${s.wind_speed_max_kmh} km/h`
                      : "--";
                  return (
                    <span
                      key={s.date}
                      data-testid={isUnknown ? `insar-weather-unknown-${s.date}` : undefined}
                      className={cn(
                        "rounded-sp-sm border border-sp-line px-2 py-1 font-mono",
                        isUnknown
                          ? "bg-sp-surface text-sp-text-muted"
                          : isRisk
                            ? "bg-sp-warning-bg text-sp-warning-text font-semibold"
                            : "bg-sp-surface text-sp-text-secondary",
                      )}
                    >
                      {isUnknown
                        ? `${s.date}: ${t("panels.hyp3.weatherUnknownStatus")}`
                        : `${s.date}: ${precipText} / ${windText}`}
                    </span>
                  );
                })}
              </div>
            </div>
          );
        })()}

        {stagedEra5Notice && (
          <div
            role="alert"
            data-testid="insar-staged-era5-notice"
            className="flex items-center gap-2 rounded-sp-sm bg-sp-warning-bg px-3 py-2 text-xs text-sp-warning-text"
          >
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span>{stagedEra5Notice}</span>
          </div>
        )}

        {gacosCrosscheckError && (
          <div
            role="alert"
            data-testid="insar-gacos-crosscheck-error"
            className="flex items-center gap-2 rounded-sp-sm bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
          >
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span>{gacosCrosscheckError}</span>
          </div>
        )}

        {gacosCrosscheckResult && (
          <div
            data-testid="insar-gacos-crosscheck-card"
            className="flex flex-wrap items-center gap-2 rounded-sp-sm border border-sp-line bg-sp-card px-3 py-2 font-mono text-xs tabular-nums text-sp-text-secondary"
          >
            <span className="font-sans font-semibold text-sp-text">
              {(() => {
                const rawProv = (gacosCrosscheckResult.provider ?? "").trim();
                const provLabel =
                  rawProv === "arco_era5"
                    ? "ARCO-ERA5"
                    : rawProv === "ecmwf_cds" || rawProv === "cds" || rawProv === "cds_api_v2"
                      ? "ECMWF CDS"
                      : rawProv === "ecmwf_open_data"
                        ? "ECMWF Open Data"
                        : rawProv === "mixed"
                          ? t("panels.hyp3.weatherProviderMixed")
                          : rawProv
                            ? rawProv
                            : t("panels.hyp3.weatherProviderGenericEra5");
                return t("panels.hyp3.weatherGacosCrosscheckResultTitle", {
                  provider: provLabel,
                });
              })()}
            </span>
            <span>RMSE: {gacosCrosscheckResult.stats.rmse_mm.toFixed(1)} mm</span>
            <span>
              r:{" "}
              {typeof gacosCrosscheckResult.stats.pearson_r === "number" &&
              Number.isFinite(gacosCrosscheckResult.stats.pearson_r)
                ? gacosCrosscheckResult.stats.pearson_r.toFixed(3)
                : "--"}
            </span>
            {typeof gacosCrosscheckResult.matched_epochs === "number" &&
              typeof gacosCrosscheckResult.total_requested_epochs === "number" && (
                <span data-testid="insar-gacos-crosscheck-coverage">
                  {gacosCrosscheckResult.matched_epochs}/{gacosCrosscheckResult.total_requested_epochs}
                </span>
              )}
            {typeof gacosCrosscheckResult.sampling_lat === "number" &&
              typeof gacosCrosscheckResult.sampling_lon === "number" && (
                <span data-testid="insar-gacos-crosscheck-coord">
                  ({gacosCrosscheckResult.sampling_lat.toFixed(3)}, {gacosCrosscheckResult.sampling_lon.toFixed(3)})
                </span>
              )}
            <span>
              {t("panels.hyp3.weatherGacosOutliersLabel", {
                count: gacosCrosscheckResult.outlier_epochs.length,
              })}
            </span>
          </div>
        )}
      </div>

      {/* Exports Bar */}
      <div className="rounded-sp-sm border border-sp-line bg-sp-surface p-3 space-y-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="text-[13px] font-bold text-sp-text">
            {t("panels.hyp3.inversionExportTitleBar")}
          </span>
          {lastExportInfo && (
            <div className="flex items-center gap-2 min-w-0">
              <span
                data-testid="insar-last-export-badge"
                title={lastExportInfo.output_path}
                className="inline-flex items-center gap-1 text-xs text-sp-success-text font-mono truncate max-w-[420px]"
              >
                <Check className="h-3.5 w-3.5 shrink-0" />
                <span>
                  {t("panels.hyp3.inversionExportSuccess", {
                    format: lastExportInfo.format,
                    path: lastExportInfo.output_path,
                    size: formatBytes(lastExportInfo.size_bytes),
                  })}
                </span>
              </span>
              <button
                type="button"
                onClick={() => void handleCopyExportPath()}
                title={t("panels.hyp3.inversionCopyPathBtn")}
                aria-label={t("panels.hyp3.inversionCopyPathBtn")}
                className="eo-settings-btn-secondary px-2"
              >
                <Copy className="h-3 w-3" strokeWidth={1.75} />
              </button>
              {onPreviewExportOnMap &&
                /\.(tif|tiff|png|gpkg|shp)$/i.test(lastExportInfo.output_path) && (
                  <button
                    type="button"
                    data-testid="insar-preview-export-on-map-btn"
                    onClick={() => void onPreviewExportOnMap(lastExportInfo.output_path)}
                    title={t("panels.hyp3.inversionPreviewExportOnMapBtn")}
                    className="eo-settings-btn-secondary h-7 px-2 text-xs whitespace-nowrap"
                  >
                    <MapOverlayPushIcon className="h-3 w-3 text-sp-accent" strokeWidth={1.75} />
                    <span>{t("panels.hyp3.inversionPreviewExportOnMapBtn")}</span>
                  </button>
                )}
            </div>
          )}
        </div>

        <div className="flex flex-wrap gap-2">
          <button
            type="button"
            data-testid="insar-result-qgis-export-btn"
            disabled={!canExportQgis || qgisPending}
            onClick={() => void handleExportQgis()}
            className="eo-settings-btn-primary text-[13px] disabled:opacity-45"
          >
            {showQgisSpinner ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" />
            ) : (
              <Download className="h-3.5 w-3.5 shrink-0" />
            )}
            <span>
              {qgisPending
                ? t("panels.hyp3.mapQgisExportingBtn")
                : t("panels.hyp3.mapQgisExportBtn")}
            </span>
          </button>
          {(["gpkg", "geotiff", "shp", "csv", "qc_brief"] as const).map((fmt) => {
            const disabled =
              Boolean(exportingFormat) ||
              (fmt === "shp" && shpDisabled) ||
              (fmt === "csv" && csvDisabled);
            const labelMap = {
              gpkg: "GeoPackage (.gpkg)",
              geotiff: "GeoTIFF (.tif)",
              shp: "Shapefile (.shp)",
              csv: "Pixel CSV (.csv)",
              qc_brief: "QC Brief (.md)",
            };
            return (
              <button
                key={fmt}
                type="button"
                data-testid={`insar-export-${fmt}-btn`}
                disabled={disabled}
                onClick={() => onExportFormat(fmt)}
                className="eo-settings-btn-secondary text-[13px] disabled:opacity-45"
              >
                <Download className="h-3.5 w-3.5" strokeWidth={1.75} />
                <span>{labelMap[fmt]}</span>
              </button>
            );
          })}
        </div>

        {qgisError && (
          <div
            role="alert"
            data-testid="insar-result-qgis-error"
            className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
          >
            <div className="flex items-start gap-1.5 min-w-0">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
              <span className="break-words">
                {t("panels.hyp3.mapQgisExportErrorPrefix")}: {qgisError}
              </span>
            </div>
            <button
              type="button"
              data-testid="insar-result-qgis-retry-btn"
              onClick={() => void handleExportQgis()}
              className="shrink-0 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
            >
              {t("panels.hyp3.mapActionRetryBtn")}
            </button>
          </div>
        )}

        {qgisResult && (
          <div
            data-testid="insar-result-qgis-export-card"
            className="flex flex-wrap items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-1.5 text-xs"
          >
            <div className="flex items-center gap-1.5 min-w-0">
              <CheckCircle2 className="h-3.5 w-3.5 text-sp-accent shrink-0" />
              <span className="font-medium text-sp-text shrink-0">
                {t("panels.hyp3.mapQgisExportTitle")}
              </span>
              <span
                title={qgisResult.qgz_path}
                className="font-mono text-sp-text-muted truncate"
              >
                {qgisResult.qgz_path.split(/[\\/]/).pop() || qgisResult.qgz_path}
              </span>
            </div>
            <button
              type="button"
              data-testid="insar-result-qgis-reveal-btn"
              onClick={() => void handleRevealQgisExport(qgisResult.qgz_path)}
              className="inline-flex h-6 shrink-0 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
            >
              <FolderOpen className="h-3 w-3 shrink-0" />
              <span>{t("panels.hyp3.mapQgisExportRevealBtn")}</span>
            </button>
          </div>
        )}

        {(csvDisabled || shpDisabled) && (
          <div className="text-xs text-sp-text-muted space-y-1">
            {csvDisabled && <div>· {t("panels.hyp3.inversionExportCsvDisabledHint")}</div>}
            {shpDisabled && <div>· {t("panels.hyp3.inversionExportShpLimitHint")}</div>}
          </div>
        )}
      </div>
    </section>
  );
}
