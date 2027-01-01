import { useEffect, useRef, useState, type RefObject } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  Crosshair,
  Download,
  Eye,
  EyeOff,
  FolderOpen,
  Loader2,
  LocateFixed,
  Maximize2,
  RotateCcw,
  Trash2,
  X,
} from "lucide-react";
import {
  GeodeticRefLockIcon,
  GeodeticRefTempIcon,
} from "@/components/icons/InsarIcons";
import {
  FloatingMapCard,
  type FloatingMapCardInsets,
} from "./FloatingMapCard";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { revealLocalFile } from "@/lib/bridge";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";
import type { MapProviderCrs } from "@/lib/mapProviderGeometry";
import {
  formatInsarMetricNumber,
  getInsarOverlayCapabilities,
  type InsarMapInspectMode,
  type InsarMapOverlayLayer,
} from "@/lib/insarMapOverlay";
import type {
  Hyp3DinsarLayerKind,
  Hyp3DinsarPixelQueryResult,
} from "@/shell/api/insarDinsar";
import { SpSelect } from "@/components/ui/SpSelect";
import {
  canExportInsarQgisBundle,
  exportInsarQgisBundle,
  isNonDeformationAuxiliaryLayer,
  type MintpyGeotiffExporter,
} from "@/lib/insarQgisExportActions";
import type { QgisExportResponse, QgisInteropInvoker } from "@/lib/qgisInteropClient";
import {
  buildMintpyTimeSeriesGeometry,
  computeAsymmetricZeroPct,
  getColormapPolarityInfo,
  getDinsarColormapGradient,
  getVelocityColormapGradient,
  isValidAsymmetricRange,
  MINTPY_PLOT_COLORS,
  normalizeVelocityColormap,
  OSLO_LEGEND_GRADIENT,
  ROMAO_LEGEND_GRADIENT,
  type InsarStretchMode,
  type InsarVelocityColormap,
} from "@/lib/insarMintpyPlot";
import { ColormapPickerPopover } from "./ColormapPickerPopover";
import { StretchRangeControl } from "./StretchRangeControl";
import type { MintpyPixelData } from "./InsarMintpyResultPanel";
import type {
  GlobeExternalVectorLabelStyle,
  GlobeExternalVectorPointStyle,
} from "@/lib/spatial/globeLayers";

/**
 * MapLibre point styles for the InSAR reference and queried pixel markers.
 *
 * The reference star keeps its amber fill, larger radius and white ring; the
 * queried pixel keeps the dark crosshair tone so the two never blur together.
 */
export const INSAR_MARKER_POINT_STYLES: readonly GlobeExternalVectorPointStyle[] = [
  {
    kind: "insar_reference",
    color: MINTPY_PLOT_COLORS.referenceStar,
    radius: 6,
    strokeColor: MINTPY_PLOT_COLORS.referenceStarStroke,
    strokeWidth: 2,
  },
  {
    kind: "insar_pixel",
    color: MINTPY_PLOT_COLORS.crosshair,
    radius: 5,
    strokeColor: MINTPY_PLOT_COLORS.crosshairRing,
    strokeWidth: 2,
  },
  {
    color: MINTPY_PLOT_COLORS.crosshair,
    radius: 5,
    strokeColor: MINTPY_PLOT_COLORS.crosshairRing,
    strokeWidth: 2,
  },
];

/**
 * Persistent `Ref ★` label for the reference star only, mirroring the former
 * Leaflet tooltip that stayed visible while comparing pixels.
 */
export const INSAR_MARKER_LABEL_STYLE: GlobeExternalVectorLabelStyle = {
  field: "label",
  color: MINTPY_PLOT_COLORS.referenceStar,
  haloColor: MINTPY_PLOT_COLORS.referenceStarStroke,
  kinds: ["insar_reference"],
  size: 12,
  offset: [0, -1.4],
};

/**
 * Clean declarative overlay binding passed into `WorkbenchMap` so InSAR state
 * stays self-contained across MapLibre 2D flat and 3D globe projections.
 */
export interface InsarMapOverlayDisplayPatch {
  colormap?: InsarVelocityColormap;
  minSpatialCoh?: number;
  vabsOverrideMmYr?: number | null;
  stretchMode?: InsarStretchMode;
  vminOverrideMmYr?: number | null;
  vmaxOverrideMmYr?: number | null;
  layerKind?: Hyp3DinsarLayerKind;
  applyWaterMask?: boolean;
  fringeScale?: number;
}

export interface InsarMapOverlayBinding {
  layer: InsarMapOverlayLayer;
  inspectMode: InsarMapInspectMode;
  pixelData: MintpyPixelData | null;
  dinsarPixelData?: Hyp3DinsarPixelQueryResult | null;
  queryingPixel: boolean;
  inspectError: string | null;
  compareReferenceLalo: string | null;
  fitModel: "linear" | "linear_seasonal";
  applyingFullRef: boolean;
  onMapInspectClick?: (wgsLat: number, wgsLon: number) => void;
  onLocateLayer?: () => void;
  onToggleVisibility?: () => void;
  onChangeOpacity?: (opacity: number) => void;
  onChangeInspectMode?: (mode: InsarMapInspectMode) => void;
  onRemoveLayer?: () => void;
  onChangeFitModel?: (model: "linear" | "linear_seasonal") => void;
  onChangeDisplayOptions?: (patch: InsarMapOverlayDisplayPatch) => void;
  onSetCompareReference?: (lat: number, lon: number) => void;
  onApplyReferenceToFullMap?: (lat: number, lon: number) => void;
  onResetReference?: () => void;
  onCloseInspector?: () => void;
}

/**
 * Builds a WGS84 GeoJSON FeatureCollection for the active InSAR reference star
 * and queried pixel crosshair so MapLibre GL JS renders them natively in 2D & 3D.
 */
export function buildInsarOverlayMarkerGeoJson(
  layer: InsarMapOverlayLayer | null,
  pixelData: MintpyPixelData | null,
  dinsarPixelData?: Hyp3DinsarPixelQueryResult | null,
): Record<string, unknown> | null {
  if (!layer || !layer.visible) return null;
  const features: Array<Record<string, unknown>> = [];

  const activeRefLat =
    pixelData?.status === "ok" && pixelData.compare_reference_applied && pixelData.reference_lat != null
      ? pixelData.reference_lat
      : dinsarPixelData?.status === "ok" && dinsarPixelData.reference_lat != null
        ? dinsarPixelData.reference_lat
        : layer.referenceLat;
  const activeRefLon =
    pixelData?.status === "ok" && pixelData.compare_reference_applied && pixelData.reference_lon != null
      ? pixelData.reference_lon
      : dinsarPixelData?.status === "ok" && dinsarPixelData.reference_lon != null
        ? dinsarPixelData.reference_lon
        : layer.referenceLon;
  if (
    activeRefLat != null &&
    activeRefLon != null &&
    Number.isFinite(activeRefLat) &&
    Number.isFinite(activeRefLon)
  ) {
    features.push({
      type: "Feature",
      geometry: { type: "Point", coordinates: [activeRefLon, activeRefLat] },
      properties: { kind: "insar_reference", label: "Ref ★" },
    });
  }

  const activePixelLat =
    pixelData && pixelData.status !== "out_of_bounds"
      ? pixelData.lat
      : dinsarPixelData && dinsarPixelData.status !== "out_of_bounds"
        ? dinsarPixelData.lat
        : null;
  const activePixelLon =
    pixelData && pixelData.status !== "out_of_bounds"
      ? pixelData.lon
      : dinsarPixelData && dinsarPixelData.status !== "out_of_bounds"
        ? dinsarPixelData.lon
        : null;

  if (
    activePixelLat != null &&
    activePixelLon != null &&
    Number.isFinite(activePixelLat) &&
    Number.isFinite(activePixelLon)
  ) {
    features.push({
      type: "Feature",
      geometry: { type: "Point", coordinates: [activePixelLon, activePixelLat] },
      properties: { kind: "insar_pixel", label: "Pixel" },
    });
  }

  if (features.length === 0) return null;
  return { type: "FeatureCollection", features };
}

export interface InsarMapHudAndInspectorProps {
  layer: InsarMapOverlayLayer | null;
  providerCrs: MapProviderCrs;
  qgisInvoker?: QgisInteropInvoker;
  mintpyExporter?: MintpyGeotiffExporter;
  onRevealExportPath?: (
    path: string,
  ) =>
    | Promise<{ ok: boolean; error?: string | null } | void>
    | { ok: boolean; error?: string | null }
    | void;
  inspectMode: InsarMapInspectMode;
  pixelData: MintpyPixelData | null;
  dinsarPixelData?: Hyp3DinsarPixelQueryResult | null;
  queryingPixel: boolean;
  inspectError: string | null;
  compareReferenceLalo: string | null;
  fitModel: "linear" | "linear_seasonal";
  applyingFullRef: boolean;
  /** Optional safe insets from the map container edges (defaults to top-right corner). */
  insets?: FloatingMapCardInsets;
  /** Optional directional safe clamping insets inside the map canvas (e.g. clearing left toolbar/bottom bar). */
  safeInsets?: Partial<FloatingMapCardInsets>;
  /** Optional ref to the map canvas container used as the drag/clamp boundary. */
  boundsContainerRef?: RefObject<HTMLElement | null>;
  onLocateLayer?: () => void;
  onToggleVisibility?: () => void;
  onChangeOpacity?: (opacity: number) => void;
  onChangeInspectMode?: (mode: InsarMapInspectMode) => void;
  onRemoveLayer?: () => void;
  onChangeFitModel?: (model: "linear" | "linear_seasonal") => void;
  onChangeDisplayOptions?: (patch: InsarMapOverlayDisplayPatch) => void;
  onSetCompareReference?: (lat: number, lon: number) => void;
  onApplyReferenceToFullMap?: (lat: number, lon: number) => void;
  onResetReference?: () => void;
  onCloseInspector?: () => void;
}

function sourceDisplayLabel(kind: string, t: (key: any) => string): string {
  switch (kind) {
    case "hyp3":
      return t("panels.hyp3.manifestSourceHyp3");
    case "hyp3_dinsar":
      return t("panels.hyp3.manifestSourceHyp3Dinsar");
    case "local_dir":
      return t("panels.hyp3.manifestSourceLocal");
    case "licsar":
      return t("panels.hyp3.manifestSourceLicsar");
    case "aria_gunw":
      return t("panels.hyp3.manifestSourceAriaGunw");
    case "nisar_gunw":
      return t("panels.hyp3.manifestSourceNisarGunw");
    case "opera":
      return t("panels.hyp3.manifestSourceOpera");
    case "egms":
      return t("panels.hyp3.manifestSourceEgms");
    case "local_isce":
      return t("panels.hyp3.manifestSourceIsce");
    case "rust_local":
    case "local_burst_dinsar":
    case "local_rust_sbas":
      return t("panels.hyp3.manifestSourceRustLocal");
    default:
      return kind;
  }
}

/**
 * Corner-anchored (`top-right`), draggable, collapsible InSAR deformation HUD
 * built on the shared `FloatingMapCard` base so the center deformation field
 * stays unobstructed.
 */
export function InsarMapHudAndInspector({
  layer,
  providerCrs,
  qgisInvoker,
  mintpyExporter,
  onRevealExportPath,
  inspectMode,
  pixelData,
  dinsarPixelData = null,
  queryingPixel,
  inspectError,
  compareReferenceLalo,
  fitModel,
  applyingFullRef,
  insets,
  safeInsets,
  boundsContainerRef,
  onLocateLayer,
  onToggleVisibility,
  onChangeOpacity,
  onChangeInspectMode,
  onRemoveLayer,
  onChangeFitModel,
  onChangeDisplayOptions,
  onSetCompareReference,
  onApplyReferenceToFullMap,
  onResetReference,
  onCloseInspector,
}: InsarMapHudAndInspectorProps) {
  const { t } = useI18n();
  const [cardCollapsed, setCardCollapsed] = useState(false);
  const [qgisPending, setQgisPending] = useState(false);
  const [qgisError, setQgisError] = useState<string | null>(null);
  const [qgisResult, setQgisResult] = useState<QgisExportResponse | null>(null);

  const showQgisSpinner = useDelayedFlag(qgisPending, 300, 300);

  const layerId = layer?.id ?? null;
  const qgisGenRef = useRef(0);
  const activeLayerIdRef = useRef<string | null>(layerId);

  useEffect(() => {
    qgisGenRef.current += 1;
    activeLayerIdRef.current = layerId;
    setQgisPending(false);
    setQgisError(null);
    setQgisResult(null);
    return () => {
      qgisGenRef.current += 1;
    };
  }, [layerId]);

  if (!layer) return null;

  const isAuxLayer = isNonDeformationAuxiliaryLayer(layer);
  const canExportQgis = canExportInsarQgisBundle(layer);

  const handleExportQgis = async () => {
    if (qgisPending) return;
    const gen = ++qgisGenRef.current;
    const targetLayerId = layer.id;
    const isCurrent = () =>
      qgisGenRef.current === gen && activeLayerIdRef.current === targetLayerId;
    setQgisError(null);
    setQgisPending(true);
    try {
      const res = await exportInsarQgisBundle({
        layer,
        invoker: qgisInvoker,
        mintpyExporter,
      });
      if (isCurrent()) {
        setQgisResult(res);
      }
    } catch (err) {
      if (isCurrent()) {
        setQgisError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (qgisGenRef.current === gen) {
        setQgisPending(false);
      }
    }
  };

  const handleRevealExport = async (targetPath: string) => {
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

  const p98 = layer.p98AbsMmYr;
  const prov = layer.provenance;
  const caps = getInsarOverlayCapabilities(layer);
  const isHyp3Dinsar = caps.isHyp3Dinsar;
  const isLocalBurst = caps.isLocalBurstDinsar;
  const activeDinsarLayerKind: Hyp3DinsarLayerKind =
    layer.dinsarActiveLayerKind === "wrapped_phase" ||
    layer.dinsarActiveLayerKind === "coherence"
      ? layer.dinsarActiveLayerKind
      : layer.layerKind === "wrapped_phase" || layer.layerKind === "coherence"
        ? layer.layerKind
        : "los_displacement";
  const showInspector =
    caps.supportsPixelQuery &&
    Boolean(
      queryingPixel ||
        inspectError ||
        (caps.supportsTimeSeriesChart ? pixelData : dinsarPixelData),
    );
  const seriesGeo =
    caps.supportsTimeSeriesChart &&
    pixelData &&
    pixelData.status === "ok" &&
    pixelData.dates &&
    pixelData.corrected_mm
      ? buildMintpyTimeSeriesGeometry(
          {
            dates: pixelData.dates,
            raw_mm: pixelData.raw_mm ?? pixelData.corrected_mm,
            corrected_mm: pixelData.corrected_mm,
            fitted_mm: pixelData.fitted_mm ?? pixelData.corrected_mm,
            residual_mm: pixelData.residual_mm,
          },
          420,
          176,
        )
      : null;

  const srcCrsLabel = layer.nativeCrsEpsg ? `EPSG:${layer.nativeCrsEpsg}` : "Native";
  const dstCrsLabel = providerCrs === "GCJ-02" ? "EPSG:3857/GCJ-02" : layer.overlayCrs;
  const cleanTitle = layer.title.replace(/\s*·\s*$/, "");

  const rawDinsarColormap =
    layer.colormap?.trim() ||
    (activeDinsarLayerKind === "wrapped_phase"
      ? "romaO"
      : activeDinsarLayerKind === "coherence"
        ? "grayC"
        : "vik");
  const resolvedColormap = isHyp3Dinsar
    ? rawDinsarColormap
    : normalizeVelocityColormap(layer.colormap);
  const polarityInfo = getColormapPolarityInfo(
    rawDinsarColormap === "grayC" || rawDinsarColormap === "classic_fringe"
      ? "roma"
      : resolvedColormap,
  );
  const useAsymmetric =
    !isHyp3Dinsar &&
    layer.stretchMode === "asymmetric" &&
    isValidAsymmetricRange(layer.vminMmYr, layer.vmaxMmYr);
  const zeroPct = useAsymmetric
    ? computeAsymmetricZeroPct(layer.vminMmYr, layer.vmaxMmYr)
    : null;
  const colorbarGradient = isHyp3Dinsar
    ? getDinsarColormapGradient(
        rawDinsarColormap,
        activeDinsarLayerKind,
        useAsymmetric
          ? { mode: "asymmetric", vmin: layer.vminMmYr, vmax: layer.vmaxMmYr }
          : undefined,
      )
    : layer.layerKind === "wrapped_phase"
      ? ROMAO_LEGEND_GRADIENT
      : layer.layerKind === "coherence"
        ? OSLO_LEGEND_GRADIENT
        : getVelocityColormapGradient(
            resolvedColormap,
            useAsymmetric
              ? { mode: "asymmetric", vmin: layer.vminMmYr, vmax: layer.vmaxMmYr }
              : undefined,
          );

  const dinsarFringeMm =
    typeof layer.fringeMm === "number" && Number.isFinite(layer.fringeMm) && layer.fringeMm > 0
      ? layer.fringeMm
      : 27.73288 / (layer.fringeScale && layer.fringeScale > 0 ? layer.fringeScale : 1.0);
  const dinsarFringeScale =
    typeof layer.fringeScale === "number" && Number.isFinite(layer.fringeScale)
      ? layer.fringeScale
      : 1.0;
  const dinsarMinCoh =
    typeof layer.dinsarMinCoherence === "number" && Number.isFinite(layer.dinsarMinCoherence)
      ? layer.dinsarMinCoherence
      : typeof layer.minSpatialCoh === "number" && Number.isFinite(layer.minSpatialCoh)
        ? layer.minSpatialCoh
        : 0.25;
  const dinsarWaterMask = layer.dinsarApplyWaterMask ?? true;

  const dinsarColormapOptions = [
    { value: "vik", label: "vik" },
    { value: "roma", label: "roma" },
    { value: "romaO", label: "romaO" },
    { value: "bamO", label: "bamO" },
    { value: "grayC", label: "grayC" },
    { value: "batlow", label: "batlow" },
    { value: "classic_fringe", label: t("panels.hyp3.dinsarColormapClassicFringe") },
  ];

  const miniTickMin =
    layer.layerKind === "wrapped_phase"
      ? "-π"
      : layer.layerKind === "coherence"
        ? "0"
        : useAsymmetric
          ? String(Number((layer.vminMmYr as number).toFixed(1)))
          : `-${p98.toFixed(0)}`;
  const miniTickMax =
    layer.layerKind === "wrapped_phase"
      ? "+π"
      : layer.layerKind === "coherence"
        ? "1"
        : useAsymmetric
          ? String(Number((layer.vmaxMmYr as number).toFixed(1)))
          : `+${p98.toFixed(0)}`;

  const inspectorNode = showInspector ? (
    <div
      data-testid="insar-map-pixel-inspector"
      onPointerDown={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      onWheel={(e) => e.stopPropagation()}
      className="pointer-events-auto w-[360px] max-w-full min-h-0 flex-1 overflow-y-auto overscroll-contain rounded-xl bg-white/92 backdrop-blur-md ring-1 ring-black/[0.08] shadow-[0_8px_24px_-4px_rgba(0,0,0,0.10),0_2px_6px_-1px_rgba(0,0,0,0.05)] p-3 space-y-2 text-xs text-[#18181b] dark:bg-[#232323]/92 dark:ring-white/[0.08] dark:shadow-[0_10px_28px_-4px_rgba(0,0,0,0.45)] dark:text-white"
    >
      <div className="flex items-center justify-between gap-2 border-b border-sp-line pb-2">
        <div className="flex items-center gap-1.5 font-semibold text-sp-text min-w-0">
          <Crosshair className="h-3.5 w-3.5 text-sp-accent shrink-0" />
          <span className="truncate">
            {isHyp3Dinsar
              ? t("panels.hyp3.dinsarInspectorTitle")
              : t("panels.hyp3.mapInspectorTitle")}
          </span>
        </div>
        <div className="flex items-center gap-1 shrink-0">
          {caps.supportsTimeSeriesChart && pixelData?.status === "ok" && (
            <div
              role="tablist"
              aria-label={t("panels.hyp3.mapInspectorTitle")}
              className="eo-segmented-track"
            >
              <button
                type="button"
                role="tab"
                aria-selected={fitModel === "linear"}
                data-active={fitModel === "linear"}
                data-testid="insar-map-fit-linear-btn"
                onClick={() => onChangeFitModel?.("linear")}
                className="eo-segmented-pill text-xs px-2 py-0.5 whitespace-nowrap"
              >
                {t("panels.hyp3.inversionFitLinear")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={fitModel === "linear_seasonal"}
                data-active={fitModel === "linear_seasonal"}
                data-testid="insar-map-fit-seasonal-btn"
                onClick={() => onChangeFitModel?.("linear_seasonal")}
                className="eo-segmented-pill text-xs px-2 py-0.5 whitespace-nowrap"
              >
                {t("panels.hyp3.inversionFitSeasonal")}
              </button>
            </div>
          )}
          {onCloseInspector && (
            <button
              type="button"
              data-testid="insar-map-inspector-close-btn"
              onClick={onCloseInspector}
              aria-label={t("panels.map.close")}
              className="h-6 w-6 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
      </div>

      {queryingPixel && (
        <div
          data-testid="insar-map-query-loading"
          className="flex items-center gap-2 py-2 text-sp-text-secondary"
        >
          <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" />
          <span>{t("panels.hyp3.inversionQueryingPixel")}</span>
        </div>
      )}

      {inspectError && (
        <div
          role="alert"
          data-testid="insar-map-query-error"
          className="flex items-start gap-2 rounded-sp-sm border border-sp-line bg-sp-danger-bg px-2.5 py-2 text-sp-danger-text"
        >
          <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
          <span>{inspectError}</span>
        </div>
      )}

      {!queryingPixel &&
        ((caps.supportsTimeSeriesChart && pixelData?.status === "out_of_bounds") ||
          (isHyp3Dinsar && dinsarPixelData?.status === "out_of_bounds")) && (
        <div
          data-testid="insar-map-query-oob"
          className="rounded-sp-sm border border-sp-line bg-sp-warning-bg px-2.5 py-2 text-sp-warning-text"
        >
          {t("panels.hyp3.mapOobNotice")}
        </div>
      )}

      {!queryingPixel &&
        ((caps.supportsTimeSeriesChart && pixelData?.status === "masked_nodata") ||
          (isHyp3Dinsar && dinsarPixelData?.status === "masked_nodata")) && (
        <div
          data-testid="insar-map-query-masked"
          className="rounded-sp-sm border border-sp-line bg-sp-warning-bg px-2.5 py-2 text-sp-warning-text"
        >
          {t("panels.hyp3.mapMaskedNotice")}
          {(() => {
            const row = isHyp3Dinsar ? dinsarPixelData?.row : pixelData?.row;
            const col = isHyp3Dinsar ? dinsarPixelData?.col : pixelData?.col;
            return row != null && col != null ? ` (${row}, ${col})` : "";
          })()}
        </div>
      )}

      {isHyp3Dinsar && dinsarPixelData && dinsarPixelData.status === "ok" && (
        <div data-testid="insar-dinsar-pixel-card" className="space-y-2">
          <div className="grid grid-cols-2 gap-1.5 tabular-nums">
            <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5">
              <div className="text-xs text-sp-text-muted">{t("panels.hyp3.dinsarPixelLos")}</div>
              <div
                data-testid="insar-dinsar-pixel-los"
                className="font-mono font-semibold text-sp-text"
              >
                {formatInsarMetricNumber(dinsarPixelData.los_displacement_mm, 2)} mm
              </div>
            </div>
            <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5">
              <div className="text-xs text-sp-text-muted">
                {t("panels.hyp3.dinsarPixelUnwrapped")}
              </div>
              <div
                data-testid="insar-dinsar-pixel-unw"
                className="font-mono font-semibold text-sp-text"
              >
                {formatInsarMetricNumber(dinsarPixelData.unwrapped_phase_rad, 2)} rad
              </div>
            </div>
            <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5">
              <div className="text-xs text-sp-text-muted">
                {t("panels.hyp3.dinsarPixelWrapped")}
              </div>
              <div
                data-testid="insar-dinsar-pixel-wrap"
                className="font-mono font-semibold text-sp-text"
              >
                {formatInsarMetricNumber(dinsarPixelData.wrapped_phase_rad, 2)} rad
              </div>
            </div>
            <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5">
              <div className="text-xs text-sp-text-muted">
                {t("panels.hyp3.dinsarPixelCoherence")}
              </div>
              <div
                data-testid="insar-dinsar-pixel-coh"
                className="font-mono font-semibold text-sp-text"
              >
                {formatInsarMetricNumber(dinsarPixelData.coherence, 3)}
              </div>
            </div>
            <div className="col-span-2 flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5">
              <div className="text-xs text-sp-text-muted shrink-0">
                {t("panels.hyp3.dinsarPixelDem")}
              </div>
              <div
                data-testid="insar-dinsar-pixel-dem"
                className="font-mono font-semibold text-sp-text whitespace-nowrap"
              >
                {dinsarPixelData.dem_m != null && Number.isFinite(dinsarPixelData.dem_m)
                  ? `${formatInsarMetricNumber(dinsarPixelData.dem_m, 1)} m`
                  : "—"}
              </div>
            </div>
            <div className="col-span-2 rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5 space-y-0.5">
              <div className="text-xs text-sp-text-muted">
                {t("panels.hyp3.dinsarPixelLatLon")}
              </div>
              <div
                data-testid="insar-dinsar-pixel-latlon"
                className="font-mono font-semibold text-sp-text break-words leading-snug"
              >
                {dinsarPixelData.lat.toFixed(4)}, {dinsarPixelData.lon.toFixed(4)}
                {dinsarPixelData.row != null && dinsarPixelData.col != null
                  ? ` · ${dinsarPixelData.row},${dinsarPixelData.col}`
                  : ""}
              </div>
            </div>
          </div>

          {onApplyReferenceToFullMap && (
            <div className="flex flex-wrap items-center gap-1.5 pt-1">
              <button
                type="button"
                data-testid="insar-dinsar-apply-ref-btn"
                disabled={applyingFullRef}
                onClick={() =>
                  onApplyReferenceToFullMap(dinsarPixelData.lat, dinsarPixelData.lon)
                }
                className="eo-settings-btn-primary h-7 px-2.5 text-xs whitespace-nowrap disabled:opacity-45"
              >
                {applyingFullRef ? (
                  <Loader2 className="h-3 w-3 animate-spin" />
                ) : (
                  <GeodeticRefLockIcon className="h-3 w-3" />
                )}
                <span>
                  {applyingFullRef
                    ? t("panels.hyp3.mapApplyingFullRefBtn")
                    : t("panels.hyp3.dinsarApplyRefBtn")}
                </span>
              </button>
            </div>
          )}
        </div>
      )}

      {caps.supportsTimeSeriesChart && pixelData && pixelData.status === "ok" && (
        <div className="space-y-2">
          {pixelData.compare_reference_applied && (
            <div
              data-testid="insar-map-compare-ref-badge"
              className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 text-xs text-sp-text-secondary"
            >
              <span>{t("panels.hyp3.mapCompareRefBadge")}</span>
              {onResetReference && (
                <button
                  type="button"
                  data-testid="insar-map-reset-ref-btn"
                  onClick={onResetReference}
                  className="inline-flex items-center gap-1 text-sp-accent hover:underline cursor-pointer shrink-0"
                >
                  <RotateCcw className="h-3 w-3" />
                  <span>{t("panels.hyp3.mapResetRefBtn")}</span>
                </button>
              )}
            </div>
          )}

          <div className="grid grid-cols-2 gap-1.5 tabular-nums">
            <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5">
              <div className="text-xs text-sp-text-muted">{t("panels.hyp3.kpiLosVelocity")}</div>
              <div
                data-testid="insar-map-pixel-velocity"
                className="font-mono font-semibold text-sp-text"
              >
                {formatInsarMetricNumber(pixelData.velocity_mm_yr, 2)}
                {pixelData.velocity_std_mm_yr != null &&
                Number.isFinite(pixelData.velocity_std_mm_yr)
                  ? ` ± ${formatInsarMetricNumber(pixelData.velocity_std_mm_yr, 1)}`
                  : ""}{" "}
                mm/yr
              </div>
            </div>
            <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5">
              <div className="text-xs text-sp-text-muted">{t("panels.hyp3.kpiLatLonPixel")}</div>
              <div className="font-mono font-semibold text-sp-text truncate">
                {pixelData.lat != null && pixelData.lon != null
                  ? `${pixelData.lat.toFixed(4)}, ${pixelData.lon.toFixed(4)}`
                  : `${pixelData.row}, ${pixelData.col}`}
              </div>
            </div>
            <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5">
              <div className="text-xs text-sp-text-muted">{t("panels.hyp3.kpiTempCohRms")}</div>
              <div className="font-mono font-semibold text-sp-text">
                {formatInsarMetricNumber(pixelData.temporal_coherence, 3)} ·{" "}
                {formatInsarMetricNumber(pixelData.fit_rms_mm, 2)} mm
              </div>
            </div>
            <div className="rounded-sp-sm border border-sp-line bg-sp-card px-2 py-1.5">
              <div className="text-xs text-sp-text-muted">
                {t("panels.hyp3.kpiDemHeightRowCol")}
              </div>
              <div className="font-mono font-semibold text-sp-text">
                {pixelData.dem_height_m != null && Number.isFinite(pixelData.dem_height_m)
                  ? `${formatInsarMetricNumber(pixelData.dem_height_m, 1)}m`
                  : "--"}{" "}
                · {pixelData.row},{pixelData.col}
              </div>
            </div>
          </div>

          {seriesGeo && (
            <svg
              data-testid="insar-map-pixel-timeseries-svg"
              viewBox={`0 0 ${seriesGeo.width} ${seriesGeo.height}`}
              className="w-full h-auto rounded-sp-sm border border-sp-line bg-sp-card"
            >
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
                    x={seriesGeo.plotBox.x0 - 6}
                    y={tick.y + 3}
                    textAnchor="end"
                    fontSize={9}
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
              <polyline
                fill="none"
                stroke={MINTPY_PLOT_COLORS.rawStroke}
                strokeWidth={1.25}
                strokeDasharray="3 2"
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
              {seriesGeo.points.map((pt) => (
                <circle
                  key={pt.date}
                  cx={pt.x}
                  cy={pt.yCorrected}
                  r={3}
                  fill={MINTPY_PLOT_COLORS.correctedFill}
                />
              ))}
            </svg>
          )}

          {pixelData.lat != null && pixelData.lon != null && (
            <div className="flex flex-wrap items-center gap-1.5 pt-1">
              {onSetCompareReference && (
                <button
                  type="button"
                  data-testid="insar-map-set-ref-btn"
                  onClick={() => onSetCompareReference(pixelData.lat!, pixelData.lon!)}
                  className="eo-settings-btn-secondary h-7 px-2 text-xs whitespace-nowrap"
                >
                  <GeodeticRefTempIcon className="h-3 w-3" />
                  <span>{t("panels.hyp3.mapSetCompareRefBtn")}</span>
                </button>
              )}
              {onApplyReferenceToFullMap && (
                <button
                  type="button"
                  data-testid="insar-map-apply-ref-full-btn"
                  disabled={applyingFullRef}
                  onClick={() => onApplyReferenceToFullMap(pixelData.lat!, pixelData.lon!)}
                  className="eo-settings-btn-primary h-7 px-2.5 text-xs whitespace-nowrap disabled:opacity-45"
                >
                  {applyingFullRef ? (
                    <Loader2 className="h-3 w-3 animate-spin" />
                  ) : (
                    <GeodeticRefLockIcon className="h-3 w-3" />
                  )}
                  <span>
                    {applyingFullRef
                      ? t("panels.hyp3.mapApplyingFullRefBtn")
                      : t("panels.hyp3.mapApplyFullRefBtn")}
                  </span>
                </button>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  ) : null;

  const headingLabel = t("panels.hyp3.mapLayerHeading");
  const isGenericVelocityTitle =
    layer.title.trim().length === 0 ||
    layer.title.trim().toLowerCase() === "insar los velocity" ||
    layer.title.trim() === headingLabel.trim();
  const displayCollapsedTitle = isGenericVelocityTitle ? headingLabel : cleanTitle;

  return (
    <FloatingMapCard
      storageKey="eostage.floatingCard.insarOverlay.v1"
      defaultAnchor="top-right"
      insets={insets ?? { top: 16, right: 16, bottom: 12, left: 12 }}
      safeInsets={safeInsets ?? { top: 8, right: 8, bottom: 36, left: 56 }}
      boundsContainerRef={boundsContainerRef}
      collapsed={cardCollapsed}
      onCollapsedChange={setCardCollapsed}
      testId="insar-map-hud-dock"
      cardTestId="insar-map-layer-card"
      collapseButtonTestId="insar-map-collapse-btn"
      collapseLabel={t("mapWorkbench.floatingCard.collapseLegend")}
      expandLabel={t("mapWorkbench.floatingCard.expandLegend")}
      ariaLabel={t("panels.hyp3.mapLayerHeading")}
      zIndex={625}
      className="max-w-[min(420px,calc(100%-2rem))] max-h-[calc(100%-4.5rem)]"
      expandedClassName={cn(
        "w-[400px] max-w-full shrink-0 overflow-y-auto overscroll-contain text-xs",
        showInspector && "max-h-[55%]",
      )}
      collapsedClassName="w-auto max-w-full text-xs"
      belowCard={cardCollapsed ? null : inspectorNode}
      headerLeading={
        isLocalBurst || isHyp3Dinsar ? (
          <div className="flex flex-col gap-0.5 min-w-0">
            <span className="text-xs font-semibold tracking-wide text-sp-accent shrink-0">
              {isHyp3Dinsar
                ? t("panels.hyp3.mapLayerHeadingDinsar")
                : t("panels.hyp3.mapLayerHeadingLocal")}
            </span>
            <span className="font-semibold text-sp-text leading-snug break-words" title={layer.title}>
              {cleanTitle}
            </span>
          </div>
        ) : (
          <div className="flex items-center gap-1.5 min-w-0">
            <span className="text-xs font-semibold tracking-wide text-sp-accent shrink-0">
              {headingLabel}
            </span>
            {!isGenericVelocityTitle && (
              <span className="font-semibold text-sp-text truncate" title={layer.title}>
                {layer.title}
              </span>
            )}
          </div>
        )
      }
      headerActions={
        <>
          {onLocateLayer && (
            <button
              type="button"
              data-testid="insar-map-locate-btn"
              onClick={onLocateLayer}
              title={t("panels.hyp3.mapLocateBtn")}
              aria-label={t("panels.hyp3.mapLocateBtn")}
              className="h-6 w-6 rounded-md inline-flex items-center justify-center text-sp-text-secondary hover:text-sp-text hover:bg-black/[0.06] dark:hover:bg-white/[0.08] cursor-pointer"
            >
              <LocateFixed className="h-3.5 w-3.5" />
            </button>
          )}
          {onToggleVisibility && (
            <button
              type="button"
              data-testid="insar-map-visibility-btn"
              onClick={onToggleVisibility}
              title={
                layer.visible
                  ? t("panels.hyp3.mapHideLayerBtn")
                  : t("panels.hyp3.mapShowLayerBtn")
              }
              aria-label={
                layer.visible
                  ? t("panels.hyp3.mapHideLayerBtn")
                  : t("panels.hyp3.mapShowLayerBtn")
              }
              className="h-6 w-6 rounded-md inline-flex items-center justify-center text-sp-text-secondary hover:text-sp-text hover:bg-black/[0.06] dark:hover:bg-white/[0.08] cursor-pointer"
            >
              {layer.visible ? (
                <Eye className="h-3.5 w-3.5" />
              ) : (
                <EyeOff className="h-3.5 w-3.5" />
              )}
            </button>
          )}
          {onRemoveLayer && (
            <button
              type="button"
              data-testid="insar-map-remove-btn"
              onClick={onRemoveLayer}
              title={t("panels.hyp3.mapRemoveLayerBtn")}
              aria-label={t("panels.hyp3.mapRemoveLayerBtn")}
              className="h-6 w-6 rounded-md inline-flex items-center justify-center text-sp-text-muted hover:text-sp-danger-text hover:bg-black/[0.06] dark:hover:bg-white/[0.08] cursor-pointer"
            >
              <Trash2 className="h-3.5 w-3.5" />
            </button>
          )}
        </>
      }
      renderCollapsed={({ toggleCollapse }) => (
        <div className="flex items-center gap-2 min-w-0">
          <span
            className="max-w-[132px] truncate text-xs font-semibold text-sp-text"
            title={displayCollapsedTitle}
          >
            {displayCollapsedTitle}
          </span>
          <div
            data-testid="insar-map-mini-colorbar"
            className="flex items-center gap-1 shrink-0"
            title={`${miniTickMin} .. ${miniTickMax} ${layer.unit}`}
          >
            <span className="font-mono text-xs tabular-nums text-sp-text-muted">
              {miniTickMin}
            </span>
            <span
              className="inline-block h-2 w-12 rounded-full border border-black/10 dark:border-white/15"
              style={{ background: colorbarGradient }}
            />
            <span className="font-mono text-xs tabular-nums text-sp-text-muted">
              {miniTickMax}
            </span>
          </div>
          <div data-no-drag="true" className="flex items-center gap-0.5 shrink-0">
            {onToggleVisibility && (
              <button
                type="button"
                data-testid="insar-map-visibility-btn"
                onClick={onToggleVisibility}
                title={
                  layer.visible
                    ? t("panels.hyp3.mapHideLayerBtn")
                    : t("panels.hyp3.mapShowLayerBtn")
                }
                aria-label={
                  layer.visible
                    ? t("panels.hyp3.mapHideLayerBtn")
                    : t("panels.hyp3.mapShowLayerBtn")
                }
                className="h-6 w-6 rounded-full inline-flex items-center justify-center text-sp-text-secondary hover:text-sp-text hover:bg-black/[0.06] dark:hover:bg-white/[0.08] cursor-pointer"
              >
                {layer.visible ? (
                  <Eye className="h-3.5 w-3.5" />
                ) : (
                  <EyeOff className="h-3.5 w-3.5" />
                )}
              </button>
            )}
            <button
              type="button"
              data-testid="insar-map-collapse-btn"
              onClick={toggleCollapse}
              aria-expanded={false}
              aria-label={t("mapWorkbench.floatingCard.expandLegend")}
              title={t("mapWorkbench.floatingCard.expandLegend")}
              className="h-6 w-6 rounded-full inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-black/[0.06] dark:hover:bg-white/[0.08] cursor-pointer"
            >
              <Maximize2 className="h-3.5 w-3.5" />
            </button>
          </div>
        </div>
      )}
    >
      <div className="p-3 space-y-2 overflow-y-auto">
        <div className="flex flex-wrap items-center gap-1 text-xs text-sp-text-secondary">
          {!isHyp3Dinsar && (
            <span className="rounded-sp-sm border border-sp-line bg-sp-card px-1.5 py-0.5 whitespace-nowrap shrink-0">
              {sourceDisplayLabel(prov.sourceKind, t)}
            </span>
          )}
          <span
            data-testid="insar-map-engine-badge"
            className="rounded-sp-sm border border-sp-line bg-sp-card px-1.5 py-0.5 font-mono whitespace-nowrap truncate max-w-full"
            title={[
              isLocalBurst || isHyp3Dinsar
                ? `${sourceDisplayLabel(prov.sourceKind, t)} · ${prov.engine} · ${prov.algorithm}`
                : `${prov.engine}${prov.engineVersion ? ` ${prov.engineVersion}` : ""} · ${prov.algorithm}`,
              prov.timeseriesBaseSha8 ? `base ${prov.timeseriesBaseSha8}` : null,
            ]
              .filter(Boolean)
              .join(" · ")}
          >
            {isLocalBurst
              ? "Rust L2 · TOPS D-InSAR"
              : isHyp3Dinsar
                ? "HyP3 · D-InSAR"
                : `${prov.engine}${prov.engineVersion ? ` ${prov.engineVersion}` : ""} · ${prov.algorithm}`}
          </span>
        </div>

        {/* Alignment & GCJ-02 Diagnostic */}
        {layer.alignmentError && (() => {
          const alignText = t("panels.hyp3.mapAlignmentBadge", {
            src: srcCrsLabel,
            dst: dstCrsLabel,
            rms: formatInsarMetricNumber(layer.alignmentError.rms_m, 2),
            max: formatInsarMetricNumber(layer.alignmentError.max_m, 2),
          });
          const parenIdx = alignText.search(/[（(]/);
          return (
            <div
              data-testid="insar-map-alignment-badge"
              className="text-xs font-mono tabular-nums leading-relaxed text-sp-text-secondary"
            >
              {parenIdx >= 0 ? (
                <>
                  <span>{alignText.slice(0, parenIdx)}</span>
                  <span className="whitespace-nowrap">{alignText.slice(parenIdx)}</span>
                </>
              ) : (
                alignText
              )}
            </div>
          );
        })()}

        {providerCrs === "GCJ-02" && (
          <div
            data-testid="insar-map-gcj-notice"
            className="rounded-sp-sm border border-sp-line bg-sp-warning-bg px-2 py-1 text-xs text-sp-warning-text leading-snug"
          >
            {t("panels.hyp3.mapGcjNotice")}
          </div>
        )}

        {/* HyP3 Single-Pair D-InSAR Sub-Layer Switcher */}
        {isHyp3Dinsar && onChangeDisplayOptions && (
          <div
            role="tablist"
            data-testid="insar-dinsar-layer-switcher"
            aria-label={t("panels.hyp3.mapLayerHeadingDinsar")}
            className="eo-segmented-track w-full"
          >
            <button
              type="button"
              role="tab"
              aria-selected={activeDinsarLayerKind === "los_displacement"}
              data-active={activeDinsarLayerKind === "los_displacement"}
              data-testid="insar-dinsar-layer-los_displacement"
              onClick={() => onChangeDisplayOptions({ layerKind: "los_displacement" })}
              className="eo-segmented-pill flex-1 text-xs whitespace-nowrap"
            >
              {t("panels.hyp3.dinsarLayerLos")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={activeDinsarLayerKind === "wrapped_phase"}
              data-active={activeDinsarLayerKind === "wrapped_phase"}
              data-testid="insar-dinsar-layer-wrapped_phase"
              onClick={() => onChangeDisplayOptions({ layerKind: "wrapped_phase" })}
              className="eo-segmented-pill flex-1 text-xs whitespace-nowrap"
            >
              {t("panels.hyp3.dinsarLayerWrapped", {
                fringe: dinsarFringeMm.toFixed(1),
              })}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={activeDinsarLayerKind === "coherence"}
              data-active={activeDinsarLayerKind === "coherence"}
              data-testid="insar-dinsar-layer-coherence"
              onClick={() => onChangeDisplayOptions({ layerKind: "coherence" })}
              className="eo-segmented-pill flex-1 text-xs whitespace-nowrap"
            >
              {t("panels.hyp3.dinsarLayerCoherence")}
            </button>
          </div>
        )}

        {/* Opacity Slider */}
        <div className="flex items-center gap-2">
          <span className="text-xs text-sp-text-secondary shrink-0">
            {t("panels.hyp3.mapOpacityLabel")}
          </span>
          <input
            type="range"
            data-testid="insar-map-opacity-slider"
            min={0}
            max={100}
            value={Math.round(layer.opacity * 100)}
            onChange={(e) => onChangeOpacity?.(Number(e.target.value) / 100)}
            aria-label={t("panels.hyp3.mapOpacityLabel")}
            className="flex-1 h-1.5 accent-sp-accent cursor-pointer"
          />
          <span className="w-9 text-right font-mono tabular-nums text-xs text-sp-text">
            {Math.round(layer.opacity * 100)}%
          </span>
        </div>

        {/* Colorbar Legend (honest per physical layerKind) */}
        <div className="space-y-1">
          <div
            data-testid="insar-map-colorbar"
            data-layer-kind={layer.layerKind ?? "los_displacement"}
            data-colormap={resolvedColormap}
            data-stretch-mode={useAsymmetric ? "asymmetric" : (layer.stretchMode ?? "auto")}
            data-zero-pct={zeroPct !== null ? zeroPct.toFixed(2) : undefined}
            className="relative h-2 w-full rounded-sp-sm border border-sp-line"
            style={{ background: colorbarGradient }}
          >
            {useAsymmetric && zeroPct !== null && polarityInfo.zeroAnchored && (
              <span
                aria-hidden="true"
                data-testid="insar-map-colorbar-zero-marker"
                className="absolute top-0 bottom-0 w-px bg-sp-text/70"
                style={{ left: `${zeroPct}%` }}
              />
            )}
          </div>
          {layer.layerKind === "wrapped_phase" ? (
            <div className="flex items-center justify-between text-xs font-mono tabular-nums text-sp-text-muted">
              <span>-π</span>
              <span>0 rad</span>
              <span>+π</span>
            </div>
          ) : layer.layerKind === "coherence" ? (
            <div className="flex items-center justify-between text-xs font-mono tabular-nums text-sp-text-muted">
              <span>0.0</span>
              <span>0.5</span>
              <span>1.0</span>
            </div>
          ) : (
            <>
              {useAsymmetric ? (
                <div className="relative flex items-center justify-between text-xs font-mono tabular-nums text-sp-text-muted">
                  <span>{(layer.vminMmYr as number).toFixed(1)}</span>
                  {zeroPct !== null &&
                    polarityInfo.zeroAnchored &&
                    zeroPct >= 10 &&
                    zeroPct <= 90 && (
                      <span
                        data-testid="insar-map-colorbar-zero-tick"
                        className="absolute top-0 -translate-x-1/2"
                        style={{ left: `${zeroPct}%` }}
                      >
                        0
                      </span>
                    )}
                  <span>{(layer.vmaxMmYr as number).toFixed(1)}</span>
                </div>
              ) : (
                <div className="flex items-center justify-between text-xs font-mono tabular-nums text-sp-text-muted">
                  <span>-{p98.toFixed(1)}</span>
                  <span>0 {layer.unit}</span>
                  <span>+{p98.toFixed(1)}</span>
                </div>
              )}
              {!caps.isSinglePair && (() => {
                const negKey = polarityInfo.negativeColorKey;
                const posKey = polarityInfo.positiveColorKey;
                const negLabel =
                  negKey === "blue"
                    ? "panels.insarWorkbench.colorbarSubsidenceBlue"
                    : negKey === "magenta"
                      ? "panels.insarWorkbench.colorbarSubsidenceMagenta"
                      : negKey === "green"
                        ? "panels.insarWorkbench.colorbarSubsidenceGreen"
                        : negKey === "olive_brown"
                          ? "panels.insarWorkbench.colorbarSubsidenceOlive"
                          : "panels.insarWorkbench.colorbarSubsidenceClassic";
                const posLabel =
                  posKey === "red"
                    ? "panels.insarWorkbench.colorbarUpliftRed"
                    : posKey === "green"
                      ? "panels.insarWorkbench.colorbarUpliftGreen"
                      : posKey === "magenta"
                        ? "panels.insarWorkbench.colorbarUpliftMagenta"
                        : posKey === "olive_brown"
                          ? "panels.insarWorkbench.colorbarUpliftOlive"
                          : "panels.insarWorkbench.colorbarUpliftClassic";
                const showNeutralMid = resolvedColormap === "roma" && !useAsymmetric;
                const straddlesZero = !useAsymmetric || zeroPct !== null;
                if (negKey && posKey) {
                  if (!straddlesZero) return null;
                  return (
                    <div
                      data-testid="insar-map-colorbar-polarity-caption"
                      className="flex items-center justify-between text-xs text-sp-text-muted leading-tight"
                    >
                      <span className="truncate">{t(negLabel)}</span>
                      {showNeutralMid && (
                        <span className="truncate text-center">
                          {t("panels.insarWorkbench.colorbarStableClassic")}
                        </span>
                      )}
                      <span className="truncate text-right">{t(posLabel)}</span>
                    </div>
                  );
                }
                return (
                  <div className="flex items-center justify-between text-xs text-sp-text-muted leading-tight">
                    <span className="truncate font-mono text-xs text-sp-text-muted">
                      {resolvedColormap} · {t("panels.insarWorkbench.cmapAttribution")}
                    </span>
                  </div>
                );
              })()}
            </>
          )}
          {isHyp3Dinsar && onChangeDisplayOptions && (
            <div
              data-testid="insar-map-display-controls"
              className="space-y-2 pt-1 text-xs"
            >
              <div className="flex flex-wrap items-center gap-1.5">
                <div className="min-w-[130px] flex-1">
                  <SpSelect
                    data-testid="insar-dinsar-colormap-select"
                    value={rawDinsarColormap}
                    options={dinsarColormapOptions}
                    onChange={(val) => onChangeDisplayOptions({ colormap: val })}
                  />
                </div>
                <div
                  className="flex items-center gap-1 shrink-0"
                  title={t("panels.hyp3.dinsarCoherenceThresholdTooltip")}
                >
                  <span className="text-xs text-sp-text-muted whitespace-nowrap">
                    {t("panels.hyp3.dinsarCoherenceThresholdLabel")}
                  </span>
                  <div
                    role="tablist"
                    aria-label={t("panels.hyp3.dinsarCoherenceMaskLabel")}
                    className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card p-0.5 gap-0.5"
                  >
                    {(
                      [
                        [0.0, "0", "0.0"],
                        [0.25, "0.25", "0.25"],
                        [0.4, "0.4", "0.40"],
                      ] as const
                    ).map(([val, slug, label]) => {
                      const active = Math.abs(dinsarMinCoh - val) < 0.01;
                      return (
                        <button
                          key={slug}
                          type="button"
                          role="tab"
                          data-testid={`insar-dinsar-coh-${slug}`}
                          aria-selected={active}
                          onClick={() => onChangeDisplayOptions({ minSpatialCoh: val })}
                          className={cn(
                            "h-6 rounded-sp-sm px-1.5 font-mono tabular-nums cursor-pointer whitespace-nowrap",
                            active
                              ? "bg-sp-surface font-medium text-sp-text border border-sp-line"
                              : "text-sp-text-muted hover:text-sp-text",
                          )}
                        >
                          {label}
                        </button>
                      );
                    })}
                  </div>
                </div>
              </div>

              <div className="flex flex-wrap items-center justify-between gap-2">
                <label className="inline-flex items-center gap-1.5 text-xs text-sp-text-secondary cursor-pointer">
                  <input
                    type="checkbox"
                    data-testid="insar-dinsar-water-mask-toggle"
                    checked={dinsarWaterMask}
                    onChange={(e) =>
                      onChangeDisplayOptions({ applyWaterMask: e.target.checked })
                    }
                  />
                  <span>{t("panels.hyp3.dinsarWaterMaskLabel")}</span>
                </label>

                {activeDinsarLayerKind === "wrapped_phase" && (
                  <div className="flex items-center gap-1">
                    <span className="text-xs text-sp-text-muted whitespace-nowrap">
                      {t("panels.hyp3.dinsarFringeScaleLabel")}
                    </span>
                    <div
                      role="tablist"
                      aria-label={t("panels.hyp3.dinsarFringeScaleLabel")}
                      className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-card p-0.5 gap-0.5"
                    >
                      {(
                        [
                          [1.0, "1", "1×"],
                          [0.5, "0.5", "0.5×"],
                          [0.25, "0.25", "0.25×"],
                        ] as const
                      ).map(([val, slug, label]) => {
                        const active = Math.abs(dinsarFringeScale - val) < 0.01;
                        return (
                          <button
                            key={slug}
                            type="button"
                            role="tab"
                            data-testid={`insar-dinsar-fringe-scale-${slug}`}
                            aria-selected={active}
                            onClick={() => onChangeDisplayOptions({ fringeScale: val })}
                            className={cn(
                              "h-6 rounded-sp-sm px-1.5 font-mono tabular-nums cursor-pointer whitespace-nowrap",
                              active
                                ? "bg-sp-surface font-medium text-sp-text border border-sp-line"
                                : "text-sp-text-muted hover:text-sp-text",
                            )}
                          >
                            {label}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}
              </div>

              {activeDinsarLayerKind === "los_displacement" && (
                <StretchRangeControl
                  value={{
                    mode:
                      layer.vabsOverrideMmYr != null && layer.vabsOverrideMmYr > 0
                        ? "symmetric"
                        : "auto",
                    vabs: layer.vabsOverrideMmYr ?? p98,
                    vmin: -p98,
                    vmax: p98,
                  }}
                  autoVabs={p98}
                  unit={layer.unit || "mm"}
                  zeroAnchored={true}
                  testIdPrefix="insar-map-stretch"
                  onChange={(next) => {
                    if (next.mode === "auto") {
                      onChangeDisplayOptions({
                        stretchMode: "auto",
                        vabsOverrideMmYr: null,
                      });
                    } else {
                      const vabs =
                        next.mode === "symmetric"
                          ? (next.vabs ?? null)
                          : Math.max(Math.abs(next.vmin ?? 0), Math.abs(next.vmax ?? 0)) || null;
                      onChangeDisplayOptions({
                        stretchMode: "symmetric",
                        vabsOverrideMmYr: vabs,
                      });
                    }
                  }}
                />
              )}
            </div>
          )}

          {!caps.isSinglePair && onChangeDisplayOptions && (
            <div
              data-testid="insar-map-display-controls"
              className="space-y-1.5 pt-1 text-xs"
            >
              <div className="flex flex-wrap items-center gap-1.5">
                <ColormapPickerPopover
                  value={resolvedColormap}
                  compact={true}
                  testIdPrefix="insar-map-cmap"
                  onChange={(cmap) => onChangeDisplayOptions({ colormap: cmap })}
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
                    const cur = layer.minSpatialCoh ?? 0.4;
                    const active = Math.abs(cur - val) < 0.01;
                    return (
                      <button
                        key={slug}
                        type="button"
                        role="tab"
                        data-testid={`insar-map-filter-${slug}`}
                        aria-selected={active}
                        onClick={() => onChangeDisplayOptions({ minSpatialCoh: val })}
                        className={cn(
                          "h-6 rounded-sp-sm px-1.5 cursor-pointer whitespace-nowrap",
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
                  mode:
                    layer.stretchMode ??
                    (layer.vabsOverrideMmYr != null && layer.vabsOverrideMmYr > 0
                      ? "symmetric"
                      : "auto"),
                  vabs: layer.vabsOverrideMmYr ?? p98,
                  vmin: layer.vminMmYr ?? -p98,
                  vmax: layer.vmaxMmYr ?? p98,
                }}
                autoVabs={p98}
                unit={layer.unit || "mm/yr"}
                zeroAnchored={polarityInfo.zeroAnchored}
                testIdPrefix="insar-map-stretch"
                onChange={(next) => {
                  if (next.mode === "auto") {
                    onChangeDisplayOptions({
                      stretchMode: "auto",
                      vabsOverrideMmYr: null,
                      vminOverrideMmYr: null,
                      vmaxOverrideMmYr: null,
                    });
                  } else if (next.mode === "symmetric") {
                    onChangeDisplayOptions({
                      stretchMode: "symmetric",
                      vabsOverrideMmYr: next.vabs ?? null,
                      vminOverrideMmYr: null,
                      vmaxOverrideMmYr: null,
                    });
                  } else {
                    onChangeDisplayOptions({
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
        </div>

        {/* Single-pair local D-InSAR has no multi-epoch timeseries.h5; show honest caption */}
        {!caps.supportsPixelQuery ? (
          <div
            data-testid="insar-map-single-pair-caption"
            title={
              layer.layerKind === "wrapped_phase"
                ? t("panels.hyp3.mapWrappedPhaseCaption")
                : layer.layerKind === "coherence"
                  ? t("panels.hyp3.mapCoherenceCaption")
                  : t("panels.hyp3.mapSinglePairCaption")
            }
            className="text-xs text-sp-text-muted leading-snug whitespace-nowrap truncate"
          >
            {layer.layerKind === "wrapped_phase"
              ? t("panels.hyp3.mapWrappedPhaseCaption")
              : layer.layerKind === "coherence"
                ? t("panels.hyp3.mapCoherenceCaption")
                : t("panels.hyp3.mapSinglePairCaption")}
          </div>
        ) : (
          <>
            {/* Inspect Mode Selector (No native <select>) */}
            <div className="flex items-center justify-between gap-2">
              <div
                role="tablist"
                aria-label={t("panels.hyp3.mapInspectQueryBtn")}
                className="eo-segmented-track w-full"
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={inspectMode === "query"}
                  data-active={inspectMode === "query"}
                  data-testid="insar-map-inspect-toggle"
                  onClick={() =>
                    onChangeInspectMode?.(inspectMode === "query" ? "off" : "query")
                  }
                  className="eo-segmented-pill flex-1 text-xs whitespace-nowrap"
                >
                  {t("panels.hyp3.mapInspectQueryBtn")}
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={inspectMode === "pick_reference"}
                  data-active={inspectMode === "pick_reference"}
                  data-testid="insar-map-pick-ref-btn"
                  onClick={() =>
                    onChangeInspectMode?.(
                      inspectMode === "pick_reference" ? "query" : "pick_reference",
                    )
                  }
                  className="eo-segmented-pill flex-1 text-xs whitespace-nowrap"
                >
                  {isHyp3Dinsar ? "Ref ★" : t("panels.hyp3.mapPickRefBtn")}
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={inspectMode === "off"}
                  data-active={inspectMode === "off"}
                  data-testid="insar-map-inspect-off-btn"
                  onClick={() => onChangeInspectMode?.("off")}
                  className="eo-segmented-pill flex-1 text-xs whitespace-nowrap"
                >
                  {t("panels.hyp3.mapInspectIdleBtn")}
                </button>
              </div>
            </div>

            {inspectMode !== "off" && (
              <div className="text-xs text-sp-text-muted leading-snug">
                {inspectMode === "pick_reference"
                  ? isHyp3Dinsar
                    ? t("panels.hyp3.dinsarInspectHintPickRef")
                    : t("panels.hyp3.mapInspectHintPickRef")
                  : isHyp3Dinsar
                    ? t("panels.hyp3.dinsarInspectHintQuery")
                    : t("panels.hyp3.mapInspectHintQuery")}
                {compareReferenceLalo ? ` · Ref: ${compareReferenceLalo}` : ""}
              </div>
            )}
          </>
        )}

        {/* One-Click QGIS (.qgz/.qml) Project Bundle Export */}
        <div
          data-testid="insar-map-qgis-export-actions"
          className="space-y-1.5 border-t border-sp-line pt-2"
        >
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              data-testid="insar-map-qgis-export-btn"
              disabled={!canExportQgis || qgisPending}
              title={
                !canExportQgis && isAuxLayer
                  ? t("panels.hyp3.mapQgisNonDeformationTooltip")
                  : undefined
              }
              onClick={() => void handleExportQgis()}
              className={cn(
                "inline-flex h-7 items-center gap-1.5 rounded-sp-sm border px-2.5 text-xs font-medium whitespace-nowrap transition-colors",
                !canExportQgis || qgisPending
                  ? "cursor-not-allowed opacity-45 border-sp-line bg-sp-card text-sp-text-muted"
                  : "cursor-pointer border-sp-accent-fill bg-sp-accent-fill text-sp-accent-ink hover:opacity-90",
              )}
            >
              {showQgisSpinner ? (
                <Loader2
                  data-testid="insar-map-qgis-spinner"
                  className="h-3.5 w-3.5 animate-spin shrink-0"
                />
              ) : (
                <Download className="h-3.5 w-3.5 shrink-0" />
              )}
              <span>
                {qgisPending
                  ? t("panels.hyp3.mapQgisExportingBtn")
                  : t("panels.hyp3.mapQgisExportBtn")}
              </span>
            </button>
          </div>

          {qgisError && (
            <div
              role="alert"
              data-testid="insar-map-qgis-error"
              className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-danger-bg px-2 py-1.5 text-xs text-sp-danger-text"
            >
              <div className="flex items-start gap-1.5 min-w-0">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
                <span className="break-words">
                  {t("panels.hyp3.mapQgisExportErrorPrefix")}: {qgisError}
                </span>
              </div>
              <button
                type="button"
                data-testid="insar-map-qgis-retry-btn"
                onClick={() => void handleExportQgis()}
                className="shrink-0 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
              >
                {t("panels.hyp3.mapActionRetryBtn")}
              </button>
            </div>
          )}

          {qgisResult && (
            <div
              data-testid="insar-map-qgis-export-card"
              className="rounded-sp-sm border border-sp-line bg-sp-card px-2.5 py-1.5 space-y-1 text-xs"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-1.5 font-medium text-sp-text min-w-0">
                  <CheckCircle2 className="h-3.5 w-3.5 text-sp-accent shrink-0" />
                  <span className="truncate">{t("panels.hyp3.mapQgisExportTitle")}</span>
                </div>
                <button
                  type="button"
                  data-testid="insar-map-qgis-card-dismiss-btn"
                  onClick={() => setQgisResult(null)}
                  aria-label={t("panels.map.close")}
                  className="h-5 w-5 rounded-sp-sm inline-flex items-center justify-center text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer shrink-0"
                >
                  <X className="h-3 w-3" />
                </button>
              </div>
              <div
                data-testid="insar-map-qgis-export-meta"
                className="text-xs text-sp-text-secondary"
              >
                {(() => {
                  const hasFiniteMin = Number.isFinite(qgisResult.deformation_v_min);
                  const hasFiniteMax = Number.isFinite(qgisResult.deformation_v_max);
                  const isAsymmetricExport =
                    hasFiniteMin &&
                    hasFiniteMax &&
                    Math.abs(qgisResult.deformation_v_min + qgisResult.deformation_v_max) > 1e-6;
                  const qgisDeformationUnit = caps.isSinglePair
                    ? "mm"
                    : layer.unit || "mm/yr";
                  return isAsymmetricExport
                    ? t("panels.hyp3.mapQgisExportMetaRange", {
                        count: qgisResult.included_layers.length,
                        colormap: qgisResult.colormap_id || resolvedColormap,
                        vmin: qgisResult.deformation_v_min.toFixed(1),
                        vmax: qgisResult.deformation_v_max.toFixed(1),
                        unit: qgisDeformationUnit,
                      })
                    : t("panels.hyp3.mapQgisExportMeta", {
                        count: qgisResult.included_layers.length,
                        vmax: qgisResult.deformation_v_max.toFixed(1),
                        unit: qgisDeformationUnit,
                      });
                })()}
              </div>
              {(() => {
                const qgzName =
                  qgisResult.qgz_path.split(/[\\/]/).pop() || qgisResult.qgz_path;
                const fullPathTitle = qgisResult.deformation_qml_rel
                  ? `${qgisResult.qgz_path} · ${qgisResult.deformation_qml_rel}`
                  : qgisResult.qgz_path;
                return (
                  <div className="flex items-center justify-between gap-2 pt-0.5">
                    <span
                      data-testid="insar-map-qgis-export-path"
                      title={fullPathTitle}
                      className="font-mono text-xs text-sp-text-muted truncate min-w-0"
                    >
                      {qgzName}
                    </span>
                    <button
                      type="button"
                      data-testid="insar-map-qgis-reveal-btn"
                      onClick={() => void handleRevealExport(qgisResult.qgz_path)}
                      className="inline-flex h-6 shrink-0 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
                    >
                      <FolderOpen className="h-3 w-3 shrink-0" />
                      <span>{t("panels.hyp3.mapQgisExportRevealBtn")}</span>
                    </button>
                  </div>
                );
              })()}
            </div>
          )}
        </div>
      </div>
    </FloatingMapCard>
  );
}
