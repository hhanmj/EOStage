import { useEffect, useId, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  FolderOpen,
  Info,
  Layers,
  Loader2,
  Radar,
  X,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  pickDirectory,
  queryOpenGeodata,
  type Bbox,
  type Json,
} from "@/lib/bridge";
import { AoiDrawMap } from "@/components/AoiDrawMap";
import { SpSelect } from "@/components/ui/SpSelect";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import {
  computeUnifiedNisarSceneTransferEstimate,
  recordSubsetSizeEstimate,
} from "@/lib/subsetSizeEstimateRegistry";
import { formatBytes } from "@/shell/api/rowProjection";
import { SubsetScissorsIcon } from "./SubsetScissorsIcon";
import { formatBridgeErrorValue } from "@/lib/bridgeErrorFormat";
import { formatSignedLat, formatSignedLon } from "@/lib/geoCoords";
import {
  formatHumanSceneLabel,
  isTemporarySystemDownloadPath,
  TEMPORARY_DOWNLOAD_PATH_ERROR_ZH,
} from "@/lib/storagePathValidation";
import { shouldShowResetToDefaultDir } from "@/lib/lastDownloadDir";
import {
  extractValidatedCanonicalNisarId,
  groupSamePassAdjacentFramesWithAmbiguities,
  resolveCanonicalNisarGranuleId,
} from "@/lib/nisarMultiframe";
import type { SceneRow } from "@/shell/api/types";

export interface NisarBackgroundSubsetRequest {
  scene: SceneRow;
  /** Validated canonical NISAR granule stem (query/fragment stripped, separate from opaque Store `scene.scene_id`). */
  canonicalSceneId?: string;
  url: string;
  productLevel: string;
  band: "L" | "S";
  bbox: Bbox;
  outputDir: string;
  frequencies: ("frequencyA" | "frequencyB")[];
  datasets: string[];
  estimatedSubsetBytes: number;
}

export interface NisarMultiLevelSubsetModalProps {
  productLevel: string;
  band: "L" | "S";
  scenes: readonly SceneRow[];
  aoiBbox: Bbox | null;
  aoiLabel: string;
  initialOutputRoot: string;
  defaultOutputRoot?: string | null;
  batchId?: string | null;
  batchRevision?: number;
  rslcSelections?: ReadonlyArray<{ frequency: "A" | "B"; polarizations: string[] }>;
  commonRslcSelections?: ReadonlyArray<{ frequency: "A" | "B"; polarizations: string[] }>;
  onPreflightRslcBatch?: (opts: {
    aoiGeometry: Json;
    targetSceneIds: string[];
  }) => Promise<{
    eligibleCount: number;
    excludedCount: number;
    commonFrequencies: string[];
    commonPolarizations: string[];
  }>;
  onSubmitRslcBatch?: (opts: {
    frequency?: "A" | "B";
    frequencies?: ("A" | "B")[];
    polarizations: string[];
    aoiBbox: Bbox;
    aoiGeometry: Json;
    outputRoot: string;
    estimatedSubsetBytes: number;
    targetSceneIds: string[];
    concatAdjacentFrames?: boolean;
  }) => Promise<void>;
  /**
   * Non-RSLC levels (GSLC/GCOV/...) have no V2 Store task path: submit each
   * scene's remote HDF5 HTTP Range subset as a background job and return
   * immediately. Must NEVER execute the download inline.
   */
  onSubmitBackgroundSubset?: (req: NisarBackgroundSubsetRequest) => Promise<{ ok: boolean; queued?: boolean; error?: string }>;
  onSubmitBackgroundBatchSubset?: (req: {
    requests: NisarBackgroundSubsetRequest[];
    mosaicAdjacentFrames?: boolean;
  }) => Promise<{ ok: boolean; queued?: boolean; error?: string }>;
  onClose: () => void;
  onSubmitted: () => Promise<void> | void;
}

const DEFAULT_LEVEL_FULL_BYTES: Record<string, number> = {
  GSLC: 4_500_000_000,
  GCOV: 1_800_000_000,
  GUNW: 1_200_000_000,
  GOFF: 650_000_000,
  RIFG: 1_600_000_000,
  RUNW: 1_600_000_000,
  ROFF: 900_000_000,
  RSLC: 2_800_000_000,
};

const LEVEL_DATASET_CHOICES: Record<
  string,
  Array<{ id: string; label: string; defaultChecked: boolean }>
> = {
  RSLC: [
    { id: "HH", label: "HH 同极化单视复影像 (SLC)", defaultChecked: true },
    { id: "HV", label: "HV 交叉极化复影像 (SLC)", defaultChecked: true },
    { id: "VH", label: "VH 交叉极化复影像 (SLC)", defaultChecked: false },
    { id: "VV", label: "VV 同极化单视复影像 (SLC)", defaultChecked: false },
  ],
  GSLC: [
    { id: "HH", label: "HH 复影像 (Complex SLC)", defaultChecked: true },
    { id: "HV", label: "HV 交叉极化", defaultChecked: true },
    { id: "VH", label: "VH 交叉极化", defaultChecked: true },
    { id: "VV", label: "VV 同极化", defaultChecked: true },
    { id: "rtcGammaToSigmaFactor", label: "RTC Gamma/Sigma 系数", defaultChecked: false },
    { id: "mask", label: "有效掩膜 (Mask)", defaultChecked: false },
  ],
  GCOV: [
    { id: "HHHH", label: "HHHH 后向散射强度", defaultChecked: true },
    { id: "VVVV", label: "VVVV 后向散射强度", defaultChecked: true },
    { id: "HVHV", label: "HVHV 交叉极化强度", defaultChecked: true },
    { id: "VHVH", label: "VHVH 交叉极化强度", defaultChecked: true },
    { id: "HHHV", label: "HHHV 协方差交叉项", defaultChecked: false },
    { id: "HHVV", label: "HHVV 协方差交叉项", defaultChecked: false },
    { id: "numberOfLooks", label: "视数图 (Number of Looks)", defaultChecked: false },
  ],
  GUNW: [
    { id: "unwrappedPhase", label: "解缠相位 (unwrappedPhase)", defaultChecked: true },
    { id: "coherenceMagnitude", label: "相干性幅度 (coherenceMagnitude)", defaultChecked: true },
    { id: "connectedComponents", label: "连通域编号 (connectedComponents)", defaultChecked: true },
    { id: "ionospherePhaseScreen", label: "电离层相位屏", defaultChecked: false },
  ],
  RUNW: [
    { id: "unwrappedPhase", label: "雷达网格解缠相位", defaultChecked: true },
    { id: "coherenceMagnitude", label: "相干性幅度", defaultChecked: true },
    { id: "connectedComponents", label: "连通域编号", defaultChecked: true },
  ],
  RIFG: [
    { id: "wrappedInterferogram", label: "缠绕复干涉图", defaultChecked: true },
    { id: "coherenceMagnitude", label: "相干性幅度", defaultChecked: true },
  ],
  GOFF: [
    { id: "alongTrackOffset", label: "方位向偏移量 (Along-Track)", defaultChecked: true },
    { id: "slantRangeOffset", label: "斜距向偏移量 (Slant-Range)", defaultChecked: true },
    { id: "correlationSurfacePeak", label: "相关峰置信度", defaultChecked: true },
  ],
  ROFF: [
    { id: "alongTrackOffset", label: "雷达网格方位向偏移", defaultChecked: true },
    { id: "slantRangeOffset", label: "雷达网格斜距向偏移", defaultChecked: true },
    { id: "correlationSurfacePeak", label: "相关峰置信度", defaultChecked: true },
  ],
};

function bboxFromGeometryOrMeta(scene: SceneRow): Bbox | null {
  const meta = (scene.native_metadata || {}) as Record<string, unknown>;
  const rawBbox = meta.bbox;
  if (
    Array.isArray(rawBbox) &&
    rawBbox.length === 4 &&
    rawBbox.every((n) => typeof n === "number" && Number.isFinite(n))
  ) {
    return {
      west: Math.min(rawBbox[0], rawBbox[2]),
      south: Math.min(rawBbox[1], rawBbox[3]),
      east: Math.max(rawBbox[0], rawBbox[2]),
      north: Math.max(rawBbox[1], rawBbox[3]),
      crs: "EPSG:4326",
    };
  }
  const geom = scene.footprint_geojson as { type?: string; coordinates?: unknown } | null;
  // Scan EVERY ring of EVERY polygon (Polygon / MultiPolygon / nested
  // FeatureCollection rings), not just coordinates[0]: a MultiPolygon
  // footprint whose second polygon lies west/south of the first would
  // otherwise produce a too-small bbox and under-estimate the AOI overlap.
  const rings: number[][][] = [];
  if (geom?.type === "Polygon" && Array.isArray(geom.coordinates)) {
    for (const ring of geom.coordinates) if (Array.isArray(ring)) rings.push(ring as number[][]);
  } else if (geom?.type === "MultiPolygon" && Array.isArray(geom.coordinates)) {
    for (const poly of geom.coordinates) {
      if (Array.isArray(poly)) for (const ring of poly) if (Array.isArray(ring)) rings.push(ring as number[][]);
    }
  }
  let w = Infinity;
  let s = Infinity;
  let e = -Infinity;
  let n = -Infinity;
  for (const ring of rings) {
    for (const pt of ring) {
      if (Array.isArray(pt) && pt.length >= 2) {
        const lon = Number(pt[0]);
        const lat = Number(pt[1]);
        if (Number.isFinite(lon) && Number.isFinite(lat)) {
          w = Math.min(w, lon);
          s = Math.min(s, lat);
          e = Math.max(e, lon);
          n = Math.max(n, lat);
        }
      }
    }
  }
  if (Number.isFinite(w) && Number.isFinite(s) && e > w && n > s) {
    return { west: w, south: s, east: e, north: n, crs: "EPSG:4326" };
  }
  return null;
}

const DEFAULT_SSAR_RSLC_FULL_BYTES = 37_500_000_000;

function footprintPolygonAreaDeg2(scene: SceneRow): number | null {
  const geom = scene.footprint_geojson as { type?: string; coordinates?: unknown } | null;
  const ringArea = (ring: unknown): number => {
    if (!Array.isArray(ring) || ring.length < 3) return 0;
    let sum = 0;
    for (let i = 0; i < ring.length; i += 1) {
      const a = ring[i];
      const b = ring[(i + 1) % ring.length];
      if (Array.isArray(a) && Array.isArray(b) && a.length >= 2 && b.length >= 2) {
        sum += Number(a[0]) * Number(b[1]) - Number(b[0]) * Number(a[1]);
      }
    }
    return Math.abs(sum) / 2;
  };
  if (geom?.type === "Polygon" && Array.isArray(geom.coordinates) && geom.coordinates.length > 0) {
    const outer = ringArea(geom.coordinates[0]);
    return Number.isFinite(outer) && outer > 1e-9 ? outer : null;
  }
  if (geom?.type === "MultiPolygon" && Array.isArray(geom.coordinates)) {
    let total = 0;
    for (const poly of geom.coordinates) {
      if (Array.isArray(poly) && poly.length > 0) total += ringArea(poly[0]);
    }
    return Number.isFinite(total) && total > 1e-9 ? total : null;
  }
  return null;
}

function intersectionAreaRatio(
  aoi: Bbox,
  footprint: Bbox | null,
  polygonAreaDeg2: number | null = null,
): number {
  if (!footprint) {
    return 0.25;
  }
  const bboxArea = Math.max(
    1e-9,
    (footprint.east - footprint.west) * (footprint.north - footprint.south),
  );
  // Tilted SAR swaths cover less area than their axis-aligned bbox; use actual
  // footprint polygon area when available so corner whitespace does not dilute the ratio.
  const fpArea =
    polygonAreaDeg2 !== null && polygonAreaDeg2 > 0
      ? Math.min(bboxArea, polygonAreaDeg2)
      : bboxArea;
  const iw = Math.max(0, Math.min(aoi.east, footprint.east) - Math.max(aoi.west, footprint.west));
  const ih = Math.max(0, Math.min(aoi.north, footprint.north) - Math.max(aoi.south, footprint.south));
  const inter = iw * ih;
  if (inter <= 0) {
    return 0;
  }
  return Math.max(0.01, Math.min(1.0, inter / fpArea));
}

function isImageOrPreviewLocator(url: string, role?: string | null, mediaType?: string | null): boolean {
  const normRole = (role || "").trim().toLowerCase();
  if (
    normRole === "thumbnail" ||
    normRole === "overview" ||
    normRole === "preview" ||
    normRole === "rendered_preview"
  ) {
    return true;
  }
  const normMedia = (mediaType || "").trim().toLowerCase();
  if (normMedia.startsWith("image/")) {
    return true;
  }
  const pathOnly = url.trim().toLowerCase().split("?")[0].split("#")[0];
  return /\.(jpe?g|png|webp|gif|bmp|svg)$/.test(pathOnly);
}

export function extractNisarSubsetDownloadUrl(scene: SceneRow): string {
  const meta = (scene.native_metadata || {}) as Record<string, unknown>;
  const candidates = [scene.download_url, meta.data_url, meta.href, meta.download_url];
  for (const c of candidates) {
    if (
      typeof c === "string" &&
      c.trim().startsWith("http") &&
      !isImageOrPreviewLocator(c)
    ) {
      return c.trim();
    }
  }
  if (Array.isArray(scene.assets)) {
    const h5Asset = scene.assets.find(
      (a) =>
        typeof a?.url === "string" &&
        a.url.trim().startsWith("http") &&
        !isImageOrPreviewLocator(a.url, a.role, a.media_type),
    );
    if (h5Asset?.url) {
      return h5Asset.url.trim();
    }
  }
  return "";
}

function MultiframeInfoTooltip({
  ariaLabel,
  content,
  testId,
  open,
  onOpenChange,
}: {
  ariaLabel: string;
  content: string;
  testId: string;
  open: boolean;
  onOpenChange: (next: boolean) => void;
}) {
  const tooltipId = useId();

  return (
    <span
      className="relative inline-flex shrink-0 items-center"
      onMouseEnter={() => onOpenChange(true)}
      onMouseLeave={() => onOpenChange(false)}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
          onOpenChange(false);
        }
      }}
    >
      <button
        type="button"
        aria-label={ariaLabel}
        aria-describedby={open ? tooltipId : undefined}
        aria-expanded={open}
        data-testid={testId}
        onClick={(e) => {
          e.preventDefault();
          e.stopPropagation();
          onOpenChange(!open);
        }}
        onFocus={() => onOpenChange(true)}
        onKeyDown={(e) => {
          if (e.key === "Escape" && open) {
            e.preventDefault();
            e.stopPropagation();
            onOpenChange(false);
          }
        }}
        className="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full text-sp-text-muted hover:text-sp-text focus:outline-none focus-visible:ring-1 focus-visible:ring-sp-accent cursor-help"
      >
        <Info className="h-3.5 w-3.5" />
      </button>
      {open && (
        <span
          id={tooltipId}
          role="tooltip"
          className="pointer-events-none absolute left-1/2 bottom-full z-50 mb-1.5 w-64 -translate-x-1/2 rounded-lg border border-sp-line bg-sp-card px-2.5 py-2 text-xs font-normal leading-relaxed text-sp-text-secondary shadow-overlay"
        >
          {content}
        </span>
      )}
    </span>
  );
}

export function NisarMultiLevelSubsetModal({
  productLevel,
  band,
  scenes,
  aoiBbox,
  aoiLabel,
  initialOutputRoot,
  defaultOutputRoot,
  rslcSelections,
  commonRslcSelections,
  onPreflightRslcBatch,
  onSubmitRslcBatch,
  onSubmitBackgroundSubset,
  onSubmitBackgroundBatchSubset,
  onClose,
  onSubmitted,
}: NisarMultiLevelSubsetModalProps) {
  const { t } = useI18n();
  const level = productLevel.toUpperCase();
  const baseChoices = LEVEL_DATASET_CHOICES[level] || LEVEL_DATASET_CHOICES.GSLC;

  const fallbackBbox = useMemo<Bbox>(() => {
    if (aoiBbox) return aoiBbox;
    const firstFp = scenes.length > 0 ? bboxFromGeometryOrMeta(scenes[0]) : null;
    if (firstFp) return firstFp;
    return { west: 117.15, south: 31.78, east: 117.35, north: 31.95, crs: "EPSG:4326" };
  }, [aoiBbox, scenes]);

  const availableFreqOptions = useMemo(
    () => (band === "S" ? (["frequencyA"] as const) : (["frequencyA", "frequencyB"] as const)),
    [band],
  );
  const initialRslcFreqs: ("frequencyA" | "frequencyB")[] = (() => {
    // S-Band (ISRO Bhoonidhi SSAR) only provides frequencyA.
    if (band === "S") return ["frequencyA"];
    // Owner-approved L-Band RSLC default: both frequency groups are selected. The
    // backend treats a missing per-scene frequencyB as unavailable and skips
    // it without rejecting the rest of the multi-scene task.
    if (level === "RSLC") return ["frequencyA", "frequencyB"];
    if (!rslcSelections || rslcSelections.length === 0) return ["frequencyA"];
    const codes = new Set(
      rslcSelections
        .filter((sel) => sel && sel.polarizations && sel.polarizations.length > 0)
        .map((sel) => sel.frequency),
    );
    const both: ("frequencyA" | "frequencyB")[] = [];
    if (codes.has("A")) both.push("frequencyA");
    if (codes.has("B")) both.push("frequencyB");
    return both.length > 0 ? both : ["frequencyA"];
  })();
  const [editBbox, setEditBbox] = useState<Bbox>(fallbackBbox);
  const [selectedFrequencies, setSelectedFrequencies] = useState<("frequencyA" | "frequencyB")[]>(
    initialRslcFreqs,
  );

  // Polarization choices: union across ALL selected frequencies (multi-select
  // frequencyA + frequencyB), with smart HH default (fall back to the first
  // available co-pol when a granule has no HH so users never submit an empty
  // channel).
  const layerChoices = useMemo(() => {
    if (level !== "RSLC" || !rslcSelections || rslcSelections.length === 0) {
      return baseChoices;
    }
    const freqCodes = selectedFrequencies.map((f) => (f === "frequencyB" ? "B" : "A"));
    const matches = rslcSelections.filter((sel) => freqCodes.includes(sel.frequency));
    const allPols: string[] = [];
    for (const match of matches) {
      for (const pol of match.polarizations) {
        if (!allPols.includes(pol)) allPols.push(pol);
      }
    }
    if (allPols.length === 0) return baseChoices;
    const baseById = new Map(baseChoices.map((c) => [c.id, c]));
    const commonPolarizations = new Set(
      (commonRslcSelections ?? [])
        .filter((selection) => freqCodes.includes(selection.frequency))
        .flatMap((selection) => selection.polarizations),
    );
    const defaultPolId =
      ["HH", "VV"].find((polarization) =>
        allPols.includes(polarization)
        && (commonPolarizations.size === 0 || commonPolarizations.has(polarization)))
      || (allPols.includes("HH") || allPols.includes("VV")
        ? allPols.includes("HH")
          ? "HH"
          : "VV"
        : allPols[0]);
    return allPols.map((pol) => {
      const known = baseById.get(pol);
      return known
        ? { ...known, defaultChecked: pol === defaultPolId }
        : { id: pol, label: `${pol} 极化复影像 (SLC)`, defaultChecked: pol === defaultPolId };
    });
  }, [baseChoices, commonRslcSelections, level, rslcSelections, selectedFrequencies]);

  const [selectedLayers, setSelectedLayers] = useState<string[]>(() =>
    layerChoices.filter((c) => c.defaultChecked).map((c) => c.id),
  );
  useEffect(() => {
    setSelectedLayers((prev) => {
      const validSet = new Set(layerChoices.map((c) => c.id));
      const kept = prev.filter((id) => validSet.has(id));
      if (kept.length > 0) return kept;
      const defaults = layerChoices.filter((c) => c.defaultChecked).map((c) => c.id);
      return defaults.length > 0 ? defaults : layerChoices.slice(0, 1).map((c) => c.id);
    });
  }, [layerChoices]);
  const [outputDir, setOutputDir] = useState<string>(initialOutputRoot);
  const prevInitialOutputRootRef = useRef<string>(initialOutputRoot);
  useEffect(() => {
    const prevInitial = prevInitialOutputRootRef.current;
    prevInitialOutputRootRef.current = initialOutputRoot;
    if (prevInitial !== initialOutputRoot) {
      setOutputDir((current) => (current === prevInitial ? initialOutputRoot : current));
    }
  }, [initialOutputRoot]);
  const [preflightBusy, setPreflightBusy] = useState(false);
  const [preflightInfo, setPreflightInfo] = useState<{
    sceneId: string;
    requestKey: string;
    gridKind: string;
    epsg: number | null;
    sourceDims: [number, number];
    subsetDims: [number, number];
    estimatedBytes: number;
    availableDatasets: string[];
  } | null>(null);
  const [rslcPreflightSummary, setRslcPreflightSummary] = useState<{
    requestKey: string;
    eligibleCount: number;
    excludedCount: number;
    commonFrequencies: string[];
    commonPolarizations: string[];
  } | null>(null);
  const submitInFlightRef = useRef(false);
  const [submitBusy, setSubmitBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [resultNote, setResultNote] = useState<string | null>(null);
  const [mosaicAdjacentFrames, setMosaicAdjacentFrames] = useState(true);
  const [openMultiframeTooltip, setOpenMultiframeTooltip] = useState<"l2" | "rslc" | null>(null);

  const { groups: adjacentFrameGroups, ambiguousSlots: ambiguousFrameSlots } = useMemo(() => {
    const candidateIds = scenes
      .map((sc) => resolveCanonicalNisarGranuleId(sc))
      .filter((id) => id.length > 0);
    return groupSamePassAdjacentFramesWithAmbiguities(candidateIds);
  }, [scenes]);
  const ambiguousFrameSummaryLabel = useMemo(() => {
    return ambiguousFrameSlots
      .map((slot) => `T${String(slot.track).padStart(3, "0")}_${slot.direction}_F${String(slot.frame).padStart(3, "0")}`)
      .join(" / ");
  }, [ambiguousFrameSlots]);
  const hasAdjacentGroups = adjacentFrameGroups.length > 0;
  const hasL2MosaicGroups = useMemo(
    () => adjacentFrameGroups.some((group) => group.canSeamlessMosaic),
    [adjacentFrameGroups],
  );
  const hasRslcConcatGroups = useMemo(
    () => adjacentFrameGroups.some((group) => group.canAlongTrackConcat),
    [adjacentFrameGroups],
  );
  const isL1Level = useMemo(
    () => ["RSLC", "RIFG", "RUNW", "ROFF"].includes(level),
    [level],
  );
  const adjacentGroupSummaryLabel = useMemo(() => {
    return adjacentFrameGroups
      .map((g) => g.frames.map((f) => `F${String(f).padStart(3, "0")}`).join("+"))
      .join(" / ");
  }, [adjacentFrameGroups]);

  const firstH5Url = useMemo(
    () => (scenes.length > 0 ? extractNisarSubsetDownloadUrl(scenes[0]) : ""),
    [scenes],
  );
  const canPreflightRslc = level === "RSLC" && Boolean(onPreflightRslcBatch);
  const canPreflightRemoteH5 = level !== "RSLC" && Boolean(firstH5Url);

  useEffect(() => {
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape") return;
      if (openMultiframeTooltip !== null) {
        ev.preventDefault();
        ev.stopPropagation();
        setOpenMultiframeTooltip(null);
        return;
      }
      if (!submitBusy) {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose, submitBusy, openMultiframeTooltip]);

  // Instant (<50 ms) client-side AOI proportional volume & intersection estimate
  const instantEstimate = useMemo(() => {
    const defaultFull = DEFAULT_LEVEL_FULL_BYTES[level] || 2_000_000_000;
    let fullBytesSum = 0;
    let estScienceSum = 0;
    let estMetadataOverheadSum = 0;
    let estSubsetSum = 0;
    let overlappingCount = 0;
    const ratios: number[] = [];
    const perSceneEstimates: Record<string, number> = {};
    const perSceneRatios: Record<string, number> = {};
    const sceneFullBytesMap: Record<string, number> = {};

    for (const sc of scenes) {
      const meta = (sc.native_metadata || {}) as Record<string, unknown>;
      const rawSize = Number(meta.size_bytes ?? meta.file_size ?? sc.file_size_remote ?? 0);
      const canonicalId = resolveCanonicalNisarGranuleId(sc);
      const isSsarScene =
        band === "S" ||
        String(meta.product_family ?? "").toUpperCase().includes("SSAR") ||
        String(sc.dataset ?? "").toLowerCase().includes("ssar") ||
        canonicalId.toUpperCase().includes("NISAR_S");
      const sceneDefaultFull =
        level === "RSLC" && isSsarScene ? DEFAULT_SSAR_RSLC_FULL_BYTES : defaultFull;
      const sceneFull = Number.isFinite(rawSize) && rawSize > 1_000_000 ? rawSize : sceneDefaultFull;
      const fp = bboxFromGeometryOrMeta(sc);
      const ratio = intersectionAreaRatio(editBbox, fp, footprintPolygonAreaDeg2(sc));
      if (ratio > 0) overlappingCount += 1;
      // Frequency-aware layer factor: polarizations under frequencyA weigh 1,
      // those under frequencyB weigh ~1/8 (5 MHz vs 20/40 MHz). HH-only = 1 pol
      // instead of 2. Multi-frequency (A+B) is the union of both groups.
      const layerFactor =
        level === "RSLC" && rslcSelections && rslcSelections.length > 0 && selectedFrequencies.length > 0
          ? (() => {
              let weighted = 0;
              for (const f of selectedFrequencies) {
                const code = f === "frequencyB" ? "B" : "A";
                const match = rslcSelections.find((sel) => sel.frequency === code);
                if (!match || match.polarizations.length === 0) continue;
                const freqPols = match.polarizations;
                const selectedInFreq = freqPols.filter((p) => selectedLayers.includes(p)).length;
                const weight = f === "frequencyB" ? 1 / 8 : 1;
                weighted += (selectedInFreq / freqPols.length) * weight;
              }
              return Math.max(0.05, Math.min(1.0, weighted));
            })()
          : layerChoices.length > 0
            ? Math.max(0.25, Math.min(1.0, selectedLayers.length / Math.max(1, layerChoices.length)))
            : 1.0;
      const effRatio = ratio > 0 ? ratio : 0;
      ratios.push(effRatio);
      fullBytesSum += sceneFull;
      const sceneScienceEst = Math.max(64 * 1024, Math.round(sceneFull * effRatio * layerFactor * 1.1));
      const sceneUnified =
        effRatio > 0
          ? computeUnifiedNisarSceneTransferEstimate({
              scienceBytes: sceneScienceEst,
              sceneFullBytes: sceneFull,
            })
          : { scienceBytes: 0, metadataOverheadBytes: 0, totalTransferBytes: 0 };
      estScienceSum += sceneUnified.scienceBytes;
      estMetadataOverheadSum += sceneUnified.metadataOverheadBytes;
      estSubsetSum += sceneUnified.totalTransferBytes;
      if (sc.scene_id) {
        perSceneRatios[sc.scene_id] = effRatio;
        sceneFullBytesMap[sc.scene_id] = sceneFull;
        perSceneEstimates[sc.scene_id] =
          effRatio > 0 ? sceneUnified.totalTransferBytes : 0;
      }
    }

    const avgRatio =
      ratios.length > 0 ? ratios.reduce((a, b) => a + b, 0) / ratios.length : 0;
    return {
      fullBytesSum,
      estScienceSum,
      estMetadataOverheadSum,
      estSubsetSum,
      overlappingCount,
      avgRatioPct: Math.round(avgRatio * 1000) / 10,
      hasNoOverlap: overlappingCount === 0 && scenes.length > 0,
      perSceneEstimates,
      perSceneRatios,
      sceneFullBytesMap,
    };
  }, [editBbox, layerChoices.length, level, rslcSelections, scenes, selectedFrequencies, selectedLayers.length]);

  const currentPreflightKey = useMemo(
    () =>
      JSON.stringify({
        sceneIds: scenes.map((sc) => sc.scene_id),
        level,
        band,
        bbox: [editBbox.west, editBbox.south, editBbox.east, editBbox.north],
        frequencies: selectedFrequencies,
        layers: selectedLayers,
      }),
    [
      band,
      editBbox.east,
      editBbox.north,
      editBbox.south,
      editBbox.west,
      level,
      scenes,
      selectedFrequencies,
      selectedLayers,
    ],
  );
  const latestPreflightKeyRef = useRef(currentPreflightKey);
  latestPreflightKeyRef.current = currentPreflightKey;

  useEffect(() => {
    setPreflightInfo(null);
    setRslcPreflightSummary(null);
  }, [currentPreflightKey]);

  const activePreflight = useMemo(() => {
    if (!preflightInfo || preflightInfo.requestKey !== currentPreflightKey) {
      return null;
    }
    return preflightInfo;
  }, [currentPreflightKey, preflightInfo]);

  const activeRslcPreflightSummary = useMemo(() => {
    if (!rslcPreflightSummary || rslcPreflightSummary.requestKey !== currentPreflightKey) {
      return null;
    }
    return rslcPreflightSummary;
  }, [currentPreflightKey, rslcPreflightSummary]);

  const resolvedEstimate = useMemo(() => {
    const perSceneEstimates: Record<string, number> = { ...instantEstimate.perSceneEstimates };
    const firstSceneId = scenes[0]?.scene_id ?? "";
    if (activePreflight && activePreflight.estimatedBytes > 0 && firstSceneId) {
      const firstSceneFull =
        instantEstimate.sceneFullBytesMap[firstSceneId] ?? instantEstimate.fullBytesSum;
      const firstUnified = computeUnifiedNisarSceneTransferEstimate({
        scienceBytes: activePreflight.estimatedBytes,
        sceneFullBytes: firstSceneFull,
      });
      perSceneEstimates[firstSceneId] = firstUnified.totalTransferBytes;
      const sumAcrossScenes = scenes.reduce(
        (sum, sc) => sum + (sc.scene_id ? (perSceneEstimates[sc.scene_id] ?? 0) : 0),
        0,
      );
      return {
        totalTransferBytes: Math.min(
          instantEstimate.fullBytesSum,
          sumAcrossScenes > 0 ? sumAcrossScenes : firstUnified.totalTransferBytes,
        ),
        perSceneEstimates,
      };
    }
    return {
      totalTransferBytes: instantEstimate.estSubsetSum,
      perSceneEstimates,
    };
  }, [activePreflight, instantEstimate, scenes]);

  const footprintGeometries = useMemo<Json[]>(() => {
    return scenes
      .map((s) => s.footprint_geojson)
      .filter((g): g is Json => Boolean(g && typeof g === "object"));
  }, [scenes]);

  const requestedGeometry = useMemo<Json>(
    () => ({
      type: "Polygon",
      coordinates: [
        [
          [editBbox.west, editBbox.south],
          [editBbox.east, editBbox.south],
          [editBbox.east, editBbox.north],
          [editBbox.west, editBbox.north],
          [editBbox.west, editBbox.south],
        ],
      ],
    }),
    [editBbox],
  );

  const handlePreflightRemote = async () => {
    const first = scenes[0];
    if (!first) return;
    const probeKey = currentPreflightKey;
    setPreflightBusy(true);
    setErrorMsg(null);
    try {
      if (canPreflightRslc && onPreflightRslcBatch) {
        const summary = await onPreflightRslcBatch({
          aoiGeometry: requestedGeometry,
          targetSceneIds: scenes.map((sc) => sc.scene_id),
        });
        if (latestPreflightKeyRef.current !== probeKey) {
          return;
        }
        setRslcPreflightSummary({
          ...summary,
          requestKey: probeKey,
        });
        setPreflightInfo(null);
        return;
      }
      if (!firstH5Url) {
        setErrorMsg("当前所选产品缺少直接 HDF5 下载链接，将按覆盖面积比例估算并在队列执行时自动解析分片。");
        return;
      }
      const res = (await queryOpenGeodata({
        dataset: "nisar_hdf5_subset",
        tool_name: "preflight",
        bbox: [editBbox.west, editBbox.south, editBbox.east, editBbox.north],
        code: first.scene_id,
        osm_tag: firstH5Url,
        gee_params: {
          url: firstH5Url,
          granule_id: first.scene_id,
          product_level: level,
          band,
          frequency: selectedFrequencies[0] === "frequencyB" ? "frequencyB" : "frequencyA",
          frequencies: selectedFrequencies,
          datasets: selectedLayers,
        },
      })) as Record<string, any> | null;
      if (latestPreflightKeyRef.current !== probeKey) {
        return;
      }
      if (!res || !res.ok) {
        throw new Error(formatBridgeErrorValue(res) || "远端 HDF5 探测未返回有效结构");
      }
      setPreflightInfo({
        sceneId: first.scene_id,
        requestKey: probeKey,
        gridKind: String(res.grid_kind || "geocoded_grid"),
        epsg: typeof res.projection_epsg === "number" ? res.projection_epsg : null,
        sourceDims: (res.source_dims as [number, number]) || [0, 0],
        subsetDims: (res.subset_dims as [number, number]) || [0, 0],
        estimatedBytes: Number(res.estimated_subset_bytes || 0),
        availableDatasets: Array.isArray(res.available_datasets) ? res.available_datasets : [],
      });
    } catch (err) {
      setErrorMsg(formatBridgeErrorValue(err));
    } finally {
      setPreflightBusy(false);
    }
  };

  const handleSubmitSubset = async () => {
    if (submitInFlightRef.current || submitBusy) {
      return;
    }
    if (scenes.length === 0) {
      setErrorMsg("请先在结果列表中勾选至少 1 景 NISAR 产品。");
      return;
    }
    if (selectedLayers.length === 0) {
      setErrorMsg("请至少选择 1 个极化通道或干涉图层。");
      return;
    }
    const cleanOut = outputDir.trim();
    if (!cleanOut) {
      setErrorMsg("请先选择或填写裁剪成果保存目录。");
      return;
    }
    if (isTemporarySystemDownloadPath(cleanOut)) {
      setErrorMsg(TEMPORARY_DOWNLOAD_PATH_ERROR_ZH);
      return;
    }

    submitInFlightRef.current = true;
    setSubmitBusy(true);
    setErrorMsg(null);
    setResultNote(null);

    // RSLC must always go through the Store-backed V2 task path (prepare →
    // confirm → start): task creation returns in milliseconds and all
    // progress/waiting lives in the Download Center. NEVER fall back to an
    // inline remote HDF5 download here — that would block the modal for the
    // whole transfer (the subset-size-proportional stall).
    //
    // Dual-frequency (frequencyA + frequencyB, the Owner-Option-A default)
    // ALSO runs through the V2 lifecycle: the prepared intent freezes BOTH
    // frequency groups and the V2 subsetter writes both into the single
    // *_SUBSET.h5 (gracefully skipping a granule's missing frequencyB).
    if (level === "RSLC") {
      if (!onSubmitRslcBatch) {
        setErrorMsg(
          "当前批次缺少可用的 V2 裁剪任务通道（批次或版本缺失），请重新检索 NISAR RSLC 后再试。",
        );
        submitInFlightRef.current = false;
        setSubmitBusy(false);
        return;
      }
      try {
        const totalEst = resolvedEstimate.totalTransferBytes;
        recordSubsetSizeEstimate({
          totalEstimatedBytes: totalEst,
          sceneEstimates: resolvedEstimate.perSceneEstimates,
        });
        await onSubmitRslcBatch({
          frequencies: selectedFrequencies.map((f) => (f === "frequencyB" ? "B" : "A")),
          polarizations: selectedLayers,
          aoiBbox: editBbox,
          aoiGeometry: requestedGeometry,
          outputRoot: cleanOut,
          estimatedSubsetBytes: totalEst,
          targetSceneIds: scenes.map((sc) => sc.scene_id),
          concatAdjacentFrames: hasRslcConcatGroups && mosaicAdjacentFrames,
        });
        await Promise.resolve(onSubmitted());
        onClose();
      } catch (err) {
        setErrorMsg(formatBridgeErrorValue(err));
        submitInFlightRef.current = false;
        setSubmitBusy(false);
      }
      return;
    }

    // Non-RSLC levels (GSLC/GCOV/GUNW/GOFF/ROFF/RIFG) have no V2 Store task
    // path yet: submit each scene's remote HDF5 HTTP Range subset as a
    // BACKGROUND job and return immediately. The modal closes; the download
    // runs off-thread and lands in the Download Center.
    const requests: NisarBackgroundSubsetRequest[] = [];
    const failures: string[] = [];
    for (const sc of scenes) {
      const url = extractNisarSubsetDownloadUrl(sc);
      if (!url) {
        failures.push(`${formatHumanSceneLabel(sc)}: 缺少远程 HDF5 链接`);
        continue;
      }
      const hasExplicitSceneEst =
        Boolean(sc.scene_id) &&
        Object.prototype.hasOwnProperty.call(
          resolvedEstimate.perSceneEstimates,
          sc.scene_id,
        );
      const estSceneBytes = hasExplicitSceneEst
        ? resolvedEstimate.perSceneEstimates[sc.scene_id]
        : scenes.length > 0 && resolvedEstimate.totalTransferBytes > 0
          ? Math.round(resolvedEstimate.totalTransferBytes / scenes.length)
          : 0;
      if (estSceneBytes > 0) {
        recordSubsetSizeEstimate({
          totalEstimatedBytes: estSceneBytes,
          sceneEstimates: { [sc.scene_id]: estSceneBytes },
        });
      }
      const canonicalSceneId = extractValidatedCanonicalNisarId(sc) ?? undefined;
      requests.push({
        scene: sc,
        canonicalSceneId,
        url,
        productLevel: level,
        band,
        bbox: editBbox,
        outputDir: cleanOut,
        frequencies: selectedFrequencies,
        datasets: selectedLayers,
        estimatedSubsetBytes: estSceneBytes,
      });
    }
    let queued: string[] = [];
    if (onSubmitBackgroundBatchSubset) {
      try {
        const res = await onSubmitBackgroundBatchSubset({
          requests,
          mosaicAdjacentFrames: hasL2MosaicGroups && mosaicAdjacentFrames,
        });
        if (!res || res.ok !== true || res.queued !== true) {
          throw new Error(res?.error || "AOI 裁剪任务提交失败");
        }
        queued = requests.map((request) => request.scene.scene_id);
      } catch (err) {
        failures.push(formatBridgeErrorValue(err));
      }
    } else {
      for (const request of requests) {
        try {
          const res = await onSubmitBackgroundSubset?.(request);
          if (!res || res.ok !== true || res.queued !== true) {
            throw new Error(res?.error || "AOI 裁剪任务提交失败");
          }
          queued.push(request.scene.scene_id);
        } catch (err) {
          failures.push(`${formatHumanSceneLabel(request.scene)}: ${formatBridgeErrorValue(err)}`);
        }
      }
    }

    if (queued.length > 0) {
      const summaryMsg = `已创建 ${queued.length}/${scenes.length} 景 NISAR ${band}-Band ${level} AOI 裁剪下载任务（后台执行），请在下载中心查看进度。`;
      setResultNote(summaryMsg);
      emitTopToast({ tone: "success", text: summaryMsg });
      onClose();
    }
    if (failures.length > 0) {
      setErrorMsg(failures.slice(0, 2).join("；"));
    }
    submitInFlightRef.current = false;
    setSubmitBusy(false);
  };

  return (
    <div
      data-testid="nisar-multilevel-subset-modal"
      className="fixed inset-0 z-[1200] flex items-center justify-center bg-black/45 backdrop-blur-xs p-4"
      role="dialog"
      aria-modal="true"
      aria-label={`NISAR ${band}-Band ${level} AOI 在线裁剪下载`}
    >
      <div className="w-full max-w-4xl max-h-[90vh] overflow-hidden rounded-2xl border border-sp-line bg-sp-surface shadow-2xl flex flex-col">
        {/* Header */}
        <div className="flex items-center justify-between px-5 py-3.5 border-b border-sp-line bg-sp-canvas shrink-0">
          <div className="flex items-center gap-2.5 min-w-0">
            <div className="w-8 h-8 rounded-lg bg-sp-hover flex items-center justify-center shrink-0">
              <SubsetScissorsIcon className="w-4 h-4 text-sp-text" />
            </div>
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <h2 className="text-sm font-semibold text-sp-text truncate">
                  NISAR {band} 波段 {level} 在线 AOI 裁剪下载
                </h2>
                <span className="px-1.5 py-0.5 rounded bg-sp-hover border border-sp-line font-mono text-xs font-semibold text-sp-text">
                  HDF5 HTTP Range
                </span>
              </div>
              <p className="text-xs text-sp-text-muted truncate">
                研究区：{aoiLabel || "自定义矩形"} · 已选 {scenes.length} 景（按 AOI 范围仅拉取交集科学分片）
              </p>
            </div>
          </div>
          <button
            type="button"
            data-testid="nisar-multilevel-close-btn"
            onClick={onClose}
            disabled={submitBusy}
            aria-label="关闭窗口"
            className="p-1.5 rounded-lg text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer disabled:opacity-50"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* Body */}
        <div className="flex-1 min-h-0 overflow-y-auto p-5 grid grid-cols-1 lg:grid-cols-[1.15fr_1fr] gap-4">
          {/* Left: Map Preview & Coordinate Summary */}
          <div className="flex flex-col gap-3 min-w-0">
            <div className="rounded-xl overflow-hidden border border-sp-line h-[320px] relative">
              <AoiDrawMap
                bbox={editBbox}
                mode="rect"
                drawActive
                minHeight={320}
                footprintGeometries={footprintGeometries}
                requestedGeometry={requestedGeometry}
                onRectDraw={(next) => setEditBbox(next)}
                onGeometryImport={({ bbox }) => setEditBbox(bbox)}
              />
            </div>

            <div className="rounded-xl border border-sp-line bg-sp-card px-3.5 py-2.5 flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2 text-xs">
                <span className="font-semibold text-sp-text">裁剪范围（可在左侧地图重绘框选）</span>
                <span className="font-mono text-sp-text-muted whitespace-nowrap tabular-nums">
                  覆盖景比例 {instantEstimate.avgRatioPct.toFixed(1)}%
                </span>
              </div>
              <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 font-mono text-xs tabular-nums text-sp-text-secondary">
                <span className="whitespace-nowrap">{formatSignedLon(editBbox.west)}</span>
                <span className="whitespace-nowrap">{formatSignedLon(editBbox.east)}</span>
                <span className="whitespace-nowrap">{formatSignedLat(editBbox.south)}</span>
                <span className="whitespace-nowrap">{formatSignedLat(editBbox.north)}</span>
              </div>
            </div>

            {/* Volume & Pre-flight Box */}
            <div
              data-testid="nisar-multilevel-estimate-card"
              className="rounded-xl border border-sp-line bg-sp-card px-3.5 py-2.5 flex flex-col gap-2"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold text-sp-text">按 AOI 占比实时体积预估</span>
                {canPreflightRslc || canPreflightRemoteH5 ? (
                  <button
                    type="button"
                    data-testid="nisar-multilevel-preflight-btn"
                    onClick={() => void handlePreflightRemote()}
                    disabled={preflightBusy || submitBusy || scenes.length === 0}
                    title={
                      canPreflightRslc
                        ? "向后台核验当前研究区下已选景的有效相交数量，以及共有的科学频段和极化通道"
                        : "仅读取远端 HDF5 文件头元数据（不下载完整影像），获取精确的像元行列尺寸与投影参数"
                    }
                    className="h-7 px-2.5 rounded-sp-sm border border-sp-line bg-sp-surface text-xs text-sp-text hover:bg-sp-hover inline-flex items-center gap-1 cursor-pointer disabled:opacity-50"
                  >
                    {preflightBusy ? (
                      <Loader2 className="w-3 h-3 animate-spin" />
                    ) : (
                      <Radar className="w-3 h-3" />
                    )}
                    <span>
                      {canPreflightRslc ? "校验研究区与波段可用性" : "读取远端精确行列数（可选）"}
                    </span>
                  </button>
                ) : (
                  <span className="text-xs text-sp-text-muted whitespace-nowrap">
                    已按面积比例估算 · 入队自动解析
                  </span>
                )}
              </div>
              <div className="grid grid-cols-2 gap-2 text-xs">
                <div className="rounded-lg bg-sp-surface border border-sp-line px-2.5 py-1.5">
                  <div className="text-sp-text-muted">原始完整产品总计</div>
                  <div className="font-mono font-semibold text-sp-text tabular-nums">
                    {formatBytes(instantEstimate.fullBytesSum)}
                  </div>
                </div>
                <div className="rounded-lg bg-sp-surface border border-sp-line px-2.5 py-1.5">
                  <div className="text-sp-text-muted">预计总传输量（含元数据）</div>
                  <div
                    data-testid="nisar-multilevel-unified-estimate"
                    className="font-mono font-semibold text-sp-text tabular-nums"
                  >
                    {`~${formatBytes(resolvedEstimate.totalTransferBytes)}`}
                  </div>
                </div>
              </div>
              {instantEstimate.hasNoOverlap && (
                <div className="flex items-start gap-1.5 text-xs text-sp-warning-text">
                  <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                  <span>当前 AOI 与景边界足迹未检测到重叠，请在地图上重绘覆盖该景影像的区域。</span>
                </div>
              )}
              {activeRslcPreflightSummary && (
                <div
                  data-testid="nisar-multilevel-rslc-preflight-info"
                  className="text-xs font-mono text-sp-text-secondary bg-sp-surface border border-sp-line rounded-lg px-2.5 py-1.5 space-y-0.5"
                >
                  <div>
                    有效相交：{activeRslcPreflightSummary.eligibleCount}/{scenes.length} 景
                    {activeRslcPreflightSummary.excludedCount > 0
                      ? `（已过滤不相交 ${activeRslcPreflightSummary.excludedCount} 景）`
                      : ""}
                  </div>
                  {activeRslcPreflightSummary.commonFrequencies.length > 0 && (
                    <div>
                      共同可用频段：{activeRslcPreflightSummary.commonFrequencies.join(" / ")} · 极化：
                      {activeRslcPreflightSummary.commonPolarizations.join(" / ") || "按默认"}
                    </div>
                  )}
                </div>
              )}
              {activePreflight && (
                <div className="text-xs font-mono text-sp-text-muted bg-sp-surface border border-sp-line rounded-lg px-2.5 py-1.5 space-y-0.5">
                  <div>
                    网格：{activePreflight.gridKind}
                    {activePreflight.epsg ? ` · EPSG:${activePreflight.epsg}` : ""}
                  </div>
                  <div>
                    全幅维度：{activePreflight.sourceDims[0]} × {activePreflight.sourceDims[1]} → 裁剪维度：
                    {activePreflight.subsetDims[0]} × {activePreflight.subsetDims[1]}
                  </div>
                </div>
              )}
            </div>
          </div>

          {/* Right: Frequency, Polarizations/Layers & Output Dir */}
          <div className="flex flex-col gap-3 min-w-0">
            <div className="rounded-xl border border-sp-line bg-sp-card p-3.5 flex flex-col gap-2">
              <div className="flex items-center gap-1.5 text-xs font-semibold text-sp-text">
                <Layers className="w-3.5 h-3.5" />
                <span>频段与科学图层选择</span>
              </div>
              <div className="flex flex-col gap-1">
                <span className="text-xs text-sp-text-secondary">
                  {band === "S"
                    ? "Frequency 频段（S 波段仅支持 frequencyA）"
                    : "Frequency 频段（可多选 · 默认双频段）"}
                </span>
                <div className="flex flex-col gap-1">
                  {availableFreqOptions.map((freq) => {
                    const checked = selectedFrequencies.includes(freq);
                    return (
                      <label
                        key={freq}
                        className="flex items-center gap-2 rounded-lg border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs cursor-pointer hover:bg-sp-hover"
                      >
                        <input
                          type="checkbox"
                          data-testid={`nisar-multilevel-frequency-${freq}`}
                          checked={checked}
                          onChange={(e) => {
                          if (!e.target.checked) {
                            // m1: never let the user uncheck the LAST remaining
                            // frequency — at least one must stay selected so the
                            // submit never silently degrades to a default.
                            if (selectedFrequencies.length <= 1) return;
                          }
                          setSelectedFrequencies((prev) =>
                            e.target.checked
                              ? prev.includes(freq)
                                ? prev
                                : [...prev, freq]
                              : prev.filter((f) => f !== freq),
                          );
                        }}
                      />
                        <span className="font-mono font-semibold text-sp-text">{freq}</span>
                        <span className="text-sp-text-muted">
                          {freq === "frequencyA"
                            ? "（主科学频段 · 20/40 MHz）"
                            : "（次频段 · 5 MHz · 约为 A 的 1/8）"}
                        </span>
                      </label>
                    );
                  })}
                </div>
              </div>

              <div className="flex flex-col gap-1.5 mt-1">
                <span className="text-xs text-sp-text-secondary">
                  待裁剪通道 / 图层（{selectedLayers.length}/{layerChoices.length}）
                </span>
                <div className="flex flex-col gap-1 max-h-[210px] overflow-y-auto pr-1">
                  {layerChoices.map((choice) => {
                    const checked = selectedLayers.includes(choice.id);
                    return (
                      <label
                        key={choice.id}
                        className="flex items-center gap-2 rounded-lg border border-sp-line bg-sp-surface px-2.5 py-1.5 text-xs cursor-pointer hover:bg-sp-hover"
                      >
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={(e) => {
                            if (e.target.checked) {
                              setSelectedLayers((prev) =>
                                prev.includes(choice.id) ? prev : [...prev, choice.id],
                              );
                            } else {
                              setSelectedLayers((prev) => prev.filter((k) => k !== choice.id));
                            }
                          }}
                        />
                        <span className="font-mono font-semibold text-sp-text">{choice.id}</span>
                        <span className="text-sp-text-muted truncate">{choice.label}</span>
                      </label>
                    );
                  })}
                </div>
              </div>
            </div>

            {/* Granules preview list */}
            <div className="rounded-xl border border-sp-line bg-sp-card p-3.5 flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2 text-xs">
                <span className="font-semibold text-sp-text">已选中景清单（{scenes.length}）</span>
                <span className="text-sp-text-muted tabular-nums">
                  有效覆盖 {instantEstimate.overlappingCount}/{scenes.length} 景
                </span>
              </div>
              <div
                data-testid="nisar-multilevel-scene-list"
                className="max-h-[144px] overflow-y-auto space-y-1 pr-1"
              >
                {scenes.map((sc) => {
                  const humanLabel = formatHumanSceneLabel(sc) || sc.product_id || sc.scene_id;
                  const ratio = instantEstimate.perSceneRatios[sc.scene_id] ?? 0;
                  return (
                    <div
                      key={sc.scene_id}
                      className="flex items-center justify-between gap-2 min-h-[26px] text-xs font-mono text-sp-text-secondary bg-sp-surface border border-sp-line rounded px-2 py-1"
                      title={humanLabel}
                    >
                      <span className="min-w-0 flex-1 truncate text-sp-text">{humanLabel}</span>
                      <span
                        className={cn(
                          "shrink-0 tabular-nums text-xs",
                          ratio > 0 ? "text-sp-text-muted" : "text-sp-danger-text",
                        )}
                      >
                        {ratio > 0 ? `${(ratio * 100).toFixed(1)}%` : "不相交"}
                      </span>
                    </div>
                  );
                })}
              </div>
            </div>

            {/* Same-pass adjacent-frame grouping / L2 seamless mosaic option (compact 2-line card) */}
            {hasAdjacentGroups && hasL2MosaicGroups && (
              <div
                data-testid="nisar-multiframe-l2-card"
                className="rounded-xl border border-sp-line bg-sp-card px-3 py-2"
              >
                <label className="flex items-start gap-2 text-xs cursor-pointer">
                  <input
                    type="checkbox"
                    data-testid="nisar-multiframe-mosaic-toggle"
                    checked={mosaicAdjacentFrames}
                    onChange={(e) => setMosaicAdjacentFrames(e.target.checked)}
                    className="mt-0.5 shrink-0"
                  />
                  <span className="flex flex-col gap-0.5 min-w-0 flex-1">
                    <span className="flex items-center gap-1.5 min-w-0">
                      <span className="font-semibold text-sp-text truncate">
                        {t("panels.nisarMultiframe.l2Title")}
                      </span>
                      <MultiframeInfoTooltip
                        ariaLabel={t("panels.nisarMultiframe.infoAria")}
                        content={t("panels.nisarMultiframe.l2Tooltip")}
                        testId="nisar-multiframe-l2-tooltip"
                        open={openMultiframeTooltip === "l2"}
                        onOpenChange={(next) =>
                          setOpenMultiframeTooltip((prev) => (next ? "l2" : prev === "l2" ? null : prev))
                        }
                      />
                    </span>
                    <span
                      className="text-sp-text-muted truncate"
                      title={
                        mosaicAdjacentFrames
                          ? t("panels.nisarMultiframe.detectedEnabled", {
                              count: adjacentFrameGroups.length,
                              summary: adjacentGroupSummaryLabel,
                              filename: "*_MOSAIC_SUBSET.h5",
                            })
                          : t("panels.nisarMultiframe.detectedDisabled", {
                              count: adjacentFrameGroups.length,
                              summary: adjacentGroupSummaryLabel,
                            })
                      }
                    >
                      {mosaicAdjacentFrames
                        ? t("panels.nisarMultiframe.detectedEnabled", {
                            count: adjacentFrameGroups.length,
                            summary: adjacentGroupSummaryLabel,
                            filename: "*_MOSAIC_SUBSET.h5",
                          })
                        : t("panels.nisarMultiframe.detectedDisabled", {
                            count: adjacentFrameGroups.length,
                            summary: adjacentGroupSummaryLabel,
                          })}
                    </span>
                  </span>
                </label>
              </div>
            )}
            {ambiguousFrameSlots.length > 0 && (
              <div
                data-testid="nisar-multiframe-ambiguous-warning"
                className="rounded-xl border border-amber-500/40 bg-amber-500/10 px-3 py-2 flex items-start gap-2 text-xs text-sp-text"
              >
                <AlertTriangle className="w-3.5 h-3.5 text-amber-500 shrink-0 mt-0.5" />
                <span className="min-w-0 flex-1">
                  {t("panels.nisarMultiframe.ambiguousDuplicateWarning", {
                    frames: ambiguousFrameSummaryLabel,
                  })}
                </span>
              </div>
            )}
            {hasAdjacentGroups && !hasL2MosaicGroups && hasRslcConcatGroups && (
              <div
                data-testid="nisar-multiframe-rslc-card"
                className="rounded-xl border border-sp-line bg-sp-card px-3 py-2"
              >
                <label className="flex items-start gap-2 text-xs cursor-pointer">
                  <input
                    type="checkbox"
                    data-testid="nisar-multiframe-rslc-concat-toggle"
                    checked={mosaicAdjacentFrames}
                    onChange={(e) => setMosaicAdjacentFrames(e.target.checked)}
                    className="mt-0.5 shrink-0"
                  />
                  <span className="flex flex-col gap-0.5 min-w-0 flex-1">
                    <span className="flex items-center gap-1.5 min-w-0">
                      <span className="font-semibold text-sp-text truncate">
                        {t("panels.nisarMultiframe.rslcTitle")}
                      </span>
                      <MultiframeInfoTooltip
                        ariaLabel={t("panels.nisarMultiframe.infoAria")}
                        content={t("panels.nisarMultiframe.rslcTooltip")}
                        testId="nisar-multiframe-rslc-tooltip"
                        open={openMultiframeTooltip === "rslc"}
                        onOpenChange={(next) =>
                          setOpenMultiframeTooltip((prev) => (next ? "rslc" : prev === "rslc" ? null : prev))
                        }
                      />
                    </span>
                    <span
                      className="text-sp-text-muted truncate"
                      title={
                        mosaicAdjacentFrames
                          ? t("panels.nisarMultiframe.detectedEnabled", {
                              count: adjacentFrameGroups.length,
                              summary: adjacentGroupSummaryLabel,
                              filename: "*_CONCAT_SUBSET.h5",
                            })
                          : t("panels.nisarMultiframe.detectedDisabled", {
                              count: adjacentFrameGroups.length,
                              summary: adjacentGroupSummaryLabel,
                            })
                      }
                    >
                      {mosaicAdjacentFrames
                        ? t("panels.nisarMultiframe.detectedEnabled", {
                            count: adjacentFrameGroups.length,
                            summary: adjacentGroupSummaryLabel,
                            filename: "*_CONCAT_SUBSET.h5",
                          })
                        : t("panels.nisarMultiframe.detectedDisabled", {
                            count: adjacentFrameGroups.length,
                            summary: adjacentGroupSummaryLabel,
                          })}
                    </span>
                  </span>
                </label>
              </div>
            )}
            {hasAdjacentGroups && !hasL2MosaicGroups && !hasRslcConcatGroups && isL1Level && (
              <div
                data-testid="nisar-multiframe-l1-banner"
                className="rounded-xl border border-sp-line bg-sp-card px-3 py-2 flex items-center gap-2 text-xs min-w-0"
              >
                <Layers className="w-3.5 h-3.5 text-sp-text-secondary shrink-0" />
                <span
                  className="text-sp-text-secondary truncate min-w-0 flex-1"
                  title={t("panels.nisarMultiframe.l1Banner", {
                    summary: adjacentGroupSummaryLabel,
                  })}
                >
                  {t("panels.nisarMultiframe.l1Banner", {
                    summary: adjacentGroupSummaryLabel,
                  })}
                </span>
              </div>
            )}

            {/* Output folder */}
            <div className="rounded-xl border border-sp-line bg-sp-card p-3.5 flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold text-sp-text">成果保存目录 (_SUBSET.h5)</span>
                {shouldShowResetToDefaultDir(outputDir, defaultOutputRoot) && defaultOutputRoot && (
                  <button
                    type="button"
                    data-testid="nisar-reset-default-download-dir"
                    title={t("panels.downloadDestination.resetToDefaultTitle", { path: defaultOutputRoot.trim() })}
                    onClick={() => {
                      setErrorMsg(null);
                      setOutputDir(defaultOutputRoot.trim());
                    }}
                    className="text-xs text-sp-text-secondary hover:text-sp-text underline-offset-2 hover:underline cursor-pointer"
                  >
                    {t("panels.downloadDestination.resetToDefault")}
                  </button>
                )}
              </div>
              <div className="flex items-center gap-1.5">
                <input
                  type="text"
                  data-testid="nisar-multilevel-output-input"
                  value={outputDir}
                  onChange={(e) => {
                    setOutputDir(e.target.value);
                    setErrorMsg(null);
                  }}
                  placeholder="请选择或输入输出文件夹路径"
                  className="h-8 flex-1 min-w-0 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 text-xs font-mono text-sp-text outline-none"
                />
                <button
                  type="button"
                  onClick={async () => {
                    const picked = await pickDirectory("选择 NISAR 裁剪成果保存目录", outputDir).catch(() => null);
                    if (picked && picked.ok && picked.path) {
                      if (isTemporarySystemDownloadPath(picked.path)) {
                        setErrorMsg(TEMPORARY_DOWNLOAD_PATH_ERROR_ZH);
                        return;
                      }
                      setErrorMsg(null);
                      setOutputDir(picked.path);
                    }
                  }}
                  className="h-8 px-2.5 rounded-sp-sm border border-sp-line bg-sp-surface text-xs text-sp-text hover:bg-sp-hover inline-flex items-center gap-1 cursor-pointer shrink-0"
                >
                  <FolderOpen className="w-3.5 h-3.5" />
                  <span>浏览</span>
                </button>
              </div>
            </div>

            {errorMsg && (
              <div className="rounded-xl border border-sp-danger-text/30 bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text flex items-start gap-1.5">
                <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                <span>{errorMsg}</span>
              </div>
            )}
            {resultNote && (
              <div className="rounded-xl border border-sp-success-text/30 bg-sp-success-bg px-3 py-2 text-xs text-sp-success-text flex items-start gap-1.5">
                <CheckCircle2 className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                <span>{resultNote}</span>
              </div>
            )}
          </div>
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between gap-3 px-5 py-3.5 border-t border-sp-line bg-sp-canvas shrink-0">
          <div className="text-xs text-sp-text-muted">
            {hasL2MosaicGroups && mosaicAdjacentFrames ? (
              <>
                输出独立自包含 <span className="font-mono text-sp-text">*_MOSAIC_SUBSET.h5</span>，完整保留轨道、Identification 与合并坐标维度。
              </>
            ) : hasRslcConcatGroups && mosaicAdjacentFrames ? (
              <>
                输出独立自包含 <span className="font-mono text-sp-text">*_CONCAT_SUBSET.h5</span>，完整保留复数相位、轨道、姿态、多普勒与地理查找表。
              </>
            ) : (
              <>
                输出独立自包含 <span className="font-mono text-sp-text">*_SUBSET.h5</span>，完整保留轨道、Identification 与裁剪坐标维度。
              </>
            )}
          </div>
          <div className="flex items-center gap-2 shrink-0">
            <button
              type="button"
              onClick={onClose}
              disabled={submitBusy}
              className="h-8 px-3 rounded-sp-sm border border-sp-line bg-sp-surface text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer disabled:opacity-50"
            >
              取消
            </button>
            <button
              type="button"
              data-testid="nisar-multilevel-submit-btn"
              onClick={() => void handleSubmitSubset()}
              disabled={submitBusy || scenes.length === 0}
              className="h-8 px-3.5 rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink text-xs font-semibold hover:opacity-90 disabled:opacity-50 cursor-pointer inline-flex items-center gap-1.5"
            >
              {submitBusy ? (
                <Loader2 className="w-3.5 h-3.5 animate-spin" />
              ) : (
                <SubsetScissorsIcon className="w-3.5 h-3.5" />
              )}
              <span>创建 AOI 裁剪下载任务</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
